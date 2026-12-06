//! Catalog: persistent system tables `__tables` and `__columns`.
//!
//! MS07-T01: `TableManager` previously kept table definitions in an
//! in-memory `RwLock<HashMap<...>>` that disappeared on restart. This
//! module persists those definitions as two `SlottedPage` chains:
//!
//! - `__tables` — one row per user table (head pointer, index root,
//!   primary key, column count, tail pointer).
//! - `__columns` — one row per column of each user table (name, type,
//!   not-null / unique flags).
//!
//! Both chains live in user-page-id 0 (`__tables`) and 1 (`__columns`).
//! The convention is established by `Catalog::bootstrap` (new file) and
//! preserved by `Catalog::open` (existing file). `Database::open` invokes
//! `open` after `FileStorage::open` so the first `allocate_page` returns
//! the next free page beyond the catalog pages.
//!
//! Concurrency: every public mutating method takes `self.lock` (a Tokio
//! async mutex) so catalog reads see a consistent snapshot of a write.
//! Read-only `scan_*` callers can use the returned `Vec` after the lock
//! is released, since the data is owned.

use std::sync::Arc;

use tokio::sync::Mutex;

use crate::storage::data_page::page_write_error_to_storage_error;
use crate::storage::page_format::{
    ColumnType, PageWriteError, Slot, SlottedPage, SlottedPageRef, MAX_PAGE_SLOTS, TAG_BLOB,
    TAG_BOOL, TAG_DATE, TAG_DECIMAL, TAG_FLOAT, TAG_INT, TAG_LONG_BLOB, TAG_LONG_STRING, TAG_NULL,
    TAG_STRING, TAG_TIMESTAMP,
};
use crate::storage::{AsyncStorage, BufferPool, Page, PageId, Result, StorageError};

/// System table name for the table-of-tables.
pub const TABLES_SYSTEM_NAME: &str = "__tables";
/// System table name for the table-of-columns.
pub const COLUMNS_SYSTEM_NAME: &str = "__columns";
/// Page-id reserved for the `__tables` SlottedPage.
pub const TABLES_PAGE_ID: u64 = 0;
/// Page-id reserved for the `__columns` SlottedPage.
pub const COLUMNS_PAGE_ID: u64 = 1;

/// Tag byte for `ColumnType::Int` in the catalog serialized form.
const COL_TAG_INT: u8 = 0x01;
/// Tag byte for `ColumnType::String(u16)` in the catalog serialized form.
const COL_TAG_STRING: u8 = 0x02;
/// Tag byte for `ColumnType::Float` in the catalog serialized form.
const COL_TAG_FLOAT: u8 = 0x03;
/// Tag byte for `ColumnType::Bool` in the catalog serialized form.
const COL_TAG_BOOL: u8 = 0x04;
/// Tag byte for `ColumnType::Date` in the catalog serialized form (MS13).
const COL_TAG_DATE: u8 = 0x05;
/// Tag byte for `ColumnType::Timestamp` in the catalog serialized form (MS13).
const COL_TAG_TIMESTAMP: u8 = 0x06;
/// DECIMAL column tag. The next two bytes are precision and scale.
const COL_TAG_DECIMAL: u8 = 0x07;
/// BLOB column tag. No length bytes follow the tag.
const COL_TAG_BLOB: u8 = 0x08;

/// One secondary-index registration in a `__tables` row's trailing
/// section (MS21 Iteration 002, design D4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogSecondaryIndex {
    /// Index name (library-level unique).
    pub name: String,
    /// First indexed column ordinal within the table's column list.
    pub column_index: u32,
    /// B-Tree root page of this index tree.
    pub root: u32,
    /// Key encoding generation. 0 keeps the single-column layout.
    pub generation: u8,
    /// Column ordinals after `column_index`, in index order.
    pub extra_column_indexes: Vec<u32>,
}

/// Kind tag byte for a base-table row in the `__tables` trailing kind
/// section (MS21 Iteration 005, design D12).
const ROW_KIND_TABLE: u8 = 0x01;
/// Kind tag byte for a view-definition row (MS21 Iteration 005, D12).
const ROW_KIND_VIEW: u8 = 0x02;

/// MS21 Iteration 005 (T5-a/D12): what a `__tables` row defines. Legacy
/// rows (written before the trailing kind section existed) deserialize as
/// [`CatalogKind::Table`] — base-table semantics are unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogKind {
    /// A base table (data pages, index trees, rows).
    Table,
    /// A persisted read-only view definition (no data pages, no index
    /// trees — the row carries the definition SQL text tail instead).
    View,
}

/// MS63（design D1/D6）：一条持久化的具名 CHECK 约束——纯文本数据单元。
/// storage 层（`TableMeta` / `CatalogRow`）只持有文本，编译产物
/// （`CompiledCheck`）只活在 plan 节点（M21 层向：不新增跨层环边）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCheck {
    /// 约束名（用户名或 D1 自动名，建表期已消歧，小写归一）。
    pub name: String,
    /// 约束表达式原文（`Expr::to_string()`，视图先例同源）。
    pub expr: String,
}

/// MS65 Iteration 001（D4/D5）：FK referential action——声明矩阵只接受
/// RESTRICT / NO ACTION / CASCADE / SET NULL（A2；SET DEFAULT 计划期点名
/// 拒绝，不入库）。目录尾段 u8 编码：0=Restrict / 1=NoAction / 2=Cascade /
/// 3=SetNull；缺省声明（未写 ON DELETE / ON UPDATE）归一 NoAction。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoredReferentialAction {
    Restrict,
    NoAction,
    Cascade,
    SetNull,
}

impl StoredReferentialAction {
    /// u8 解码；越界编码（写者面不可达）返回 `None`，调用方按损坏条目处置。
    pub(crate) fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(StoredReferentialAction::Restrict),
            1 => Some(StoredReferentialAction::NoAction),
            2 => Some(StoredReferentialAction::Cascade),
            3 => Some(StoredReferentialAction::SetNull),
            _ => None,
        }
    }

    /// u8 编码（D4 布局）。
    pub(crate) fn code(self) -> u8 {
        match self {
            StoredReferentialAction::Restrict => 0,
            StoredReferentialAction::NoAction => 1,
            StoredReferentialAction::Cascade => 2,
            StoredReferentialAction::SetNull => 3,
        }
    }
}

/// MS65 Iteration 001（D5）：一条外键声明——纯文本数据单元（plan 节点
/// 载荷，`StoredCheck` 同型纪律：storage/plan 节点只持文本，列序号解析在
/// 执行器侧完成）。列名小写归一，声明序。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredForeignKey {
    /// 约束名（用户名或 D5 自动名，建表期已消歧；与 CHECK 共享命名空间）。
    pub name: String,
    /// 子表 FK 列名清单（声明序）。
    pub columns: Vec<String>,
    /// 被引用父表名（小写归一；自引用 = 本表名）。
    pub parent_table: String,
    /// 父表被引用列名清单（声明序；与 `columns` 等长、类型逐一一致）。
    pub parent_columns: Vec<String>,
    pub on_delete: StoredReferentialAction,
    pub on_update: StoredReferentialAction,
}

/// MS65 Iteration 001（D4）：FK 目录尾段条目——列以序号编码（子列序号相对
/// 子表列清单，父列序号相对父表列清单；声明序）。列名 → 序号解析在建表
/// 执行器侧完成（父表 meta 的 TOCTOU 复检臂同点）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogForeignKey {
    pub name: String,
    pub columns: Vec<u32>,
    pub parent_table: String,
    pub parent_columns: Vec<u32>,
    pub on_delete: StoredReferentialAction,
    pub on_update: StoredReferentialAction,
}

/// One row in the `__tables` SlottedPage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogRow {
    pub table_name: String,
    pub data_page_head: u32,
    pub index_root_page_id: u32,
    pub pk_index: u32,
    pub pk_column: String,
    pub column_count: u32,
    pub data_page_tail: u32,
    /// MS23 Iteration 001 (D4): roots of the per-column UNIQUE indexes, in
    /// ascending qualifying-column order (INT ∧ unique ∧ non-PK). Appended
    /// to the row tail; a legacy row without the trailing section
    /// deserializes as empty (compat read — no unique indexes).
    pub unique_roots: Vec<u32>,
    /// MS21 Iteration 002 (D4): registered secondary (user CREATE INDEX)
    /// indexes, in creation order. Appended after the unique-roots section;
    /// a row without that trailing section deserializes as empty (compat
    /// read — no secondary indexes).
    pub secondary_indexes: Vec<CatalogSecondaryIndex>,
    /// MS21 Iteration 005 (T5-a/D12): row kind, carried in the trailing
    /// kind section. A legacy row (no kind byte) reads as `Table`.
    pub kind: CatalogKind,
    /// MS21 Iteration 005 (T5-a/D12): view definition SQL text (kind=View
    /// rows only, `u16 len | text` tail). `None` for base tables.
    pub view_sql: Option<String>,
    /// True only when the creating statement wrote `PRIMARY KEY`.
    /// A missing trailing byte, including every legacy row, reads as false.
    pub explicit_primary_key: bool,
    /// MS61 Iteration 001（T5-b/D7）：AUTOINCREMENT 主键标记。行末 1 字节
    /// 尾段（世代尾段**之后**）写出，仅 true 写字节（false 不写，旧行字节
    /// 面不变）。缺失尾段——包括每一行旧行——读 false。字节不能插在
    /// explicit_primary_key 与世代尾段之间：旧行该位置是世代尾段 count 的
    /// 低位，插入会误读。
    pub auto_increment: bool,
    /// MS63（design D5）：声明式 CHECK 约束清单（声明序）。约束节插在世代
    /// 尾段之后、自增标记之前，仅非空写出——无约束表字节面与旧版逐字节
    /// 一致；缺段（旧行）读空，截断/损坏条目整节读空（不 reject 行）。
    pub checks: Vec<StoredCheck>,
    /// MS66 Iteration 002（D5）：扩展唯一约束登记清单（声明序）——非 INT
    /// 单列 UNIQUE 与组合 UNIQUE 逐项携带自己的键列清单。节追加在自增标记
    /// 之后成为新末节，仅非空写出；缺段（旧行）读空，截断/损坏条目整节
    /// 读空（不 reject 行，自增标记不误读——非空节至少 `4 + n×11` 字节，
    /// 与旧 1 字节自增尾不歧义）。
    pub unique_constraints: Vec<CatalogUniqueConstraint>,
    /// MS65 Iteration 001（D4）：外键声明清单（声明序）。节追加在扩展唯一
    /// 约束节之后成为新末节，仅非空写出；缺段（旧行）读空，截断/损坏条目
    /// 整节读空（不 reject 行）。列序号范围守卫在 open 侧（ext 唯一节先例
    /// 同型：越界 Internal 点名）。
    pub foreign_keys: Vec<CatalogForeignKey>,
}

/// MS66 Iteration 002（D5）：一条扩展唯一约束登记——树根、世代与键列清单
/// （升序列号）。positional 单列唯一不走本节（`unique_roots` 旧段），本节
/// 只承载非 INT 单列与组合登记。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogUniqueConstraint {
    pub root: u32,
    pub generation: u8,
    /// 键列序号（升序）。单列项 = 单元素清单。
    pub columns: Vec<u32>,
}

/// One row in the `__columns` SlottedPage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogColumnRow {
    pub table_name: String,
    pub column_index: u32,
    pub column_name: String,
    pub column_type: ColumnType,
    pub not_null: bool,
    pub unique: bool,
    /// MS24 Iteration 000 (D1): declared DEFAULT literal, persisted in the
    /// row tail (`u8 has_default | tag | payload` when present). A legacy row
    /// without the trailing block (or a `has_default = 0` block) reads as
    /// `None` — flag-only semantics, no default application.
    pub default_value: Option<crate::executor::Value>,
}

/// Persistent catalog for user tables. Holds the two system-table
/// `SlottedPage` chains (one per system table) and a write lock so
/// `insert_table` / `delete_table` / `update_table_tail` serialize
/// against each other.
pub struct Catalog {
    buffer_pool: Arc<BufferPool>,
    storage: Arc<dyn AsyncStorage>,
    /// Head page-id of the `__tables` SlottedPage chain.
    tables_root: Mutex<PageId>,
    /// Head page-id of the `__columns` SlottedPage chain.
    columns_root: Mutex<PageId>,
    /// Serializes all mutating operations on either chain.
    lock: Mutex<()>,
}

impl Catalog {
    /// Bootstrap a brand-new catalog for a freshly-opened empty file.
    ///
    /// Allocates page 0 and page 1 as empty `SlottedPage`s (page_type
    /// `0x03`, slot_count 0). The next `BufferPool::storage.allocate_page`
    /// returns `PageId(2)`, the first user-data page.
    pub async fn bootstrap(
        buffer_pool: Arc<BufferPool>,
        storage: Arc<dyn AsyncStorage>,
    ) -> Result<Arc<Self>> {
        // Allocate the two reserved pages.
        let tables_id = storage.allocate_page().await?;
        if tables_id.0 != TABLES_PAGE_ID {
            return Err(StorageError::Internal(format!(
                "Catalog::bootstrap: expected page 0 for __tables, got {}",
                tables_id.0
            )));
        }
        let columns_id = storage.allocate_page().await?;
        if columns_id.0 != COLUMNS_PAGE_ID {
            return Err(StorageError::Internal(format!(
                "Catalog::bootstrap: expected page 1 for __columns, got {}",
                columns_id.0
            )));
        }

        // Init each page as an empty SlottedPage (page_type 0x03).
        init_empty_slotted_page(&buffer_pool, tables_id).await?;
        init_empty_slotted_page(&buffer_pool, columns_id).await?;

        // Flush dirty pages so the on-disk file contains the initialized
        // headers. (Do NOT use `BufferPool::free_page` here — that would
        // push the page to the storage free list and zero it.)
        buffer_pool.flush_all().await?;

        Ok(Arc::new(Self {
            buffer_pool,
            storage,
            tables_root: Mutex::new(tables_id),
            columns_root: Mutex::new(columns_id),
            lock: Mutex::new(()),
        }))
    }

    /// Open an existing catalog from a file that already has page 0 and
    /// page 1 allocated. Does not allocate; just binds to those pages.
    pub async fn open(
        buffer_pool: Arc<BufferPool>,
        storage: Arc<dyn AsyncStorage>,
    ) -> Result<Arc<Self>> {
        let tables_id = PageId(TABLES_PAGE_ID);
        let columns_id = PageId(COLUMNS_PAGE_ID);

        // Sanity: touch each page so the BufferPool caches a freshly-read
        // copy. We don't validate page_type here — caller decides what to
        // do if the file is not a catalog.
        let _ = buffer_pool.get_page(tables_id).await?;
        let _ = buffer_pool.get_page(columns_id).await?;

        Ok(Arc::new(Self {
            buffer_pool,
            storage,
            tables_root: Mutex::new(tables_id),
            columns_root: Mutex::new(columns_id),
            lock: Mutex::new(()),
        }))
    }

    /// Insert a new table row + its column rows.
    ///
    /// `meta` carries the fields needed for `__tables`; `columns` carries
    /// one `CatalogColumnRow` per column. The `data_page_head` /
    /// `data_page_tail` are equal at create time (the new head page is
    /// the tail until first auto-allocation).
    ///
    /// change 2026-10-13 T3 (D4/D5): column rows are written FIRST and the
    /// `__tables` row LAST — the table row is the create-statement commit
    /// point: a reopened catalog that can see the table row is guaranteed
    /// to also see every column row it references. On success the ordered
    /// statement-boundary flush runs (referenced pages first, commit page
    /// last) so "DDL succeeded" implies "definition durable" even if the
    /// process dies before any checkpoint.
    pub async fn insert_table(
        &self,
        meta: &CatalogRow,
        columns: &[CatalogColumnRow],
    ) -> Result<()> {
        let _guard = self.lock.lock().await;

        // Column rows first, in declaration order.
        for col in columns {
            let payload = serialize_catalog_column_row(col);
            let columns_root = *self.columns_root.lock().await;
            append_to_chain(&self.buffer_pool, &self.storage, columns_root, &payload).await?;
            *self.columns_root.lock().await = chain_head(&self.buffer_pool, columns_root).await?;
        }

        // The table row last: its existence on disk is the commit point.
        let payload = serialize_catalog_row(meta);
        let tables_root = *self.tables_root.lock().await;
        let prev_tail = chain_head(&self.buffer_pool, tables_root).await?;
        let (table_page, _lid) =
            append_to_chain(&self.buffer_pool, &self.storage, tables_root, &payload).await?;
        // Note: the new head page is recorded by `append_to_chain` in the
        // root if a fresh page had to be allocated. Re-read in that case.
        *self.tables_root.lock().await = chain_head(&self.buffer_pool, tables_root).await?;

        // Ordered flush: everything else first, then the commit page(s). If
        // the table row landed on a freshly-linked page, the previous tail
        // page's link bytes are part of the commit point too — without them
        // a reopened chain walk would stop one page short of the new row.
        let mut commit_pages = vec![table_page];
        if table_page != prev_tail {
            commit_pages.push(prev_tail);
        }
        self.flush_commit_point(&commit_pages).await?;

        Ok(())
    }

    /// change 2026-10-13 T3 (D4): DDL statement-boundary ordered flush. Every
    /// dirty page EXCEPT the commit page(s) is written first, then the commit
    /// page(s) in order. A crash mid-sequence then never leaves a durable
    /// catalog row pointing at pages that never reached disk: the commit row
    /// is either absent (statement视同未发生) or fully consistent.
    ///
    /// MS65 Iter004（T17/D20）：变长目录更新的提交点调用位把删除旧副本的
    /// 修改页殿后追加进同一序列（`assemble_commit_flush_sequence` 组装，
    /// 本体签名与两相语义零改动）——两相之间崩溃 ⇒ 删除与新副本均未落盘
    /// （旧态完整 = 语句视同未发生）；相 2 内提交页已落、删除页未落 ⇒ 磁盘
    /// 双副本由 `collapse_newest_same_name` 收敛为语句前/后某一完整态。表
    /// 定义不再因变长更新的两相刷盘中途崩溃丢失。
    async fn flush_commit_point(&self, commit_pages: &[PageId]) -> Result<()> {
        let exclude: std::collections::HashSet<PageId> = commit_pages.iter().copied().collect();
        self.buffer_pool.flush_all_except(&exclude).await?;
        // MS65 Iter004（T17/D20）测试支撑：两相之间的受控暂停点（一次消费、
        // 默认不生效——未布防时立即返回，产品行为零变化）。
        crate::storage::catalog_commit_flush_window::pause_at_catalog_commit_flush_window().await;
        self.buffer_pool.flush_pages(commit_pages).await?;
        Ok(())
    }

    /// MS65 Iter004（T17/D20）：提交点有序刷盘序列组装——提交页前置（既有
    /// prev_tail 判据与顺序原样保持），删除页殿后；删除页与提交页求交时交集
    /// 页归提交段（同页新副本与旧副本删除在同一次落盘里原子生效）。就地形态
    /// `delete_pages` 为空 ⇒ 序列与既有形态逐字节同形。
    fn assemble_commit_flush_sequence(
        commit_pages: Vec<PageId>,
        delete_pages: &[PageId],
    ) -> Vec<PageId> {
        let mut sequence = commit_pages;
        for page in delete_pages {
            if !sequence.contains(page) {
                sequence.push(*page);
            }
        }
        sequence
    }

    /// Delete all rows for `table_name` from both chains. Returns the pages
    /// that were actually modified (empty when the table does not exist).
    /// Idempotent; physical page free is out of scope.
    pub async fn delete_table(&self, name: &str) -> Result<Vec<PageId>> {
        let _guard = self.lock.lock().await;
        let mut changed = delete_from_chain(
            &self.buffer_pool,
            &self.storage,
            PageId(TABLES_PAGE_ID),
            |data| matches_catalog_row_name(data, name),
        )
        .await?;
        changed.extend(
            delete_from_chain(
                &self.buffer_pool,
                &self.storage,
                PageId(COLUMNS_PAGE_ID),
                |data| matches_catalog_column_row_table_name(data, name),
            )
            .await?,
        );
        Ok(changed)
    }

    /// Scan all `__tables` rows.
    ///
    /// Same-name copies collapse to the newest one (an append always allocates
    /// a greater logical_id), which closes the crash window of the
    /// variable-length catalog update — appending the new copy and removing the
    /// stale one are two steps. Chain order is otherwise preserved.
    pub async fn scan_tables(&self) -> Result<Vec<CatalogRow>> {
        let _guard = self.lock.lock().await;
        let rows = scan_chain(&self.buffer_pool, PageId(TABLES_PAGE_ID), |data| {
            deserialize_catalog_row(data)
        })
        .await?;
        Ok(collapse_newest_same_name(rows))
    }

    /// Scan all `__columns` rows for `table_name`.
    pub async fn scan_columns(&self, table_name: &str) -> Result<Vec<CatalogColumnRow>> {
        let _guard = self.lock.lock().await;
        let all = scan_chain(&self.buffer_pool, PageId(COLUMNS_PAGE_ID), |data| {
            deserialize_catalog_column_row(data)
        })
        .await?;
        Ok(all
            .into_iter()
            .map(|(_, col)| col)
            .filter(|c| c.table_name == table_name)
            .collect())
    }

    /// MS35 (`free-page-lifecycle` R2): collect every page the chain
    /// starting at `root` occupies (walk `next_page_id` until 0).
    ///
    /// Read-only. A page read failure is returned as an error — the free-page
    /// rebuild treats any traversal error as "abandon the whole rebuild"
    /// (R3), so this helper must not degrade to a partial result.
    pub async fn collect_chain_pages(&self, root: PageId) -> Result<Vec<PageId>> {
        let _guard = self.lock.lock().await;
        let mut pages = Vec::new();
        let mut visited = std::collections::HashSet::new();
        let mut current = Some(root);
        while let Some(page_id) = current {
            if !visited.insert(page_id.0) {
                // Defensive: `next_page_id` cycle — stop instead of looping.
                break;
            }
            pages.push(page_id);
            let next = self
                .buffer_pool
                .with_page_data(page_id, |data| {
                    let slotted = SlottedPageRef::new(data);
                    Ok(slotted.header().next_page_id)
                })
                .await?;
            current = if next == 0 {
                None
            } else {
                Some(PageId(next as u64))
            };
        }
        Ok(pages)
    }

    /// MS21 Iter003 (T3-b/D9): append one column row to `__columns` for the
    /// ALTER TABLE ADD COLUMN write. The row carries its own table name and
    /// trailing `column_index` (chain append preserves the chain-order
    /// invariant: a tail-added column is the last in the chain).
    pub async fn insert_column_row(&self, row: &CatalogColumnRow) -> Result<()> {
        let _guard = self.lock.lock().await;
        let payload = serialize_catalog_column_row(row);
        let columns_root = *self.columns_root.lock().await;
        append_to_chain(&self.buffer_pool, &self.storage, columns_root, &payload).await?;
        *self.columns_root.lock().await = chain_head(&self.buffer_pool, columns_root).await?;
        Ok(())
    }

    /// MS21 Iter005 (T5-a/D12): insert a view-definition row (a `__tables`
    /// row with kind=View carrying the SQL text tail) plus its column-name
    /// rows. The row follows the view-row field conventions: zero page
    /// pointers and empty PK (views are non-materialized — no data pages,
    /// no index trees); `column_count` = declared column count.
    pub async fn insert_view_row(
        &self,
        name: &str,
        sql: &str,
        columns: &[CatalogColumnRow],
    ) -> Result<()> {
        let meta = CatalogRow {
            table_name: name.to_string(),
            data_page_head: 0,
            index_root_page_id: 0,
            pk_index: 0,
            pk_column: String::new(),
            column_count: columns.len() as u32,
            data_page_tail: 0,
            unique_roots: Vec::new(),
            secondary_indexes: Vec::new(),
            kind: CatalogKind::View,
            view_sql: Some(sql.to_string()),
            explicit_primary_key: false,
            // 视图行不是基表——无自增面、无约束面、无唯一约束登记、无 FK 面。
            auto_increment: false,
            checks: Vec::new(),
            unique_constraints: Vec::new(),
            foreign_keys: Vec::new(),
        };
        self.insert_table(&meta, columns).await
    }

    /// MS21 Iter005 (T5-a/D12): scan all view-definition rows.
    pub async fn scan_views(&self) -> Result<Vec<CatalogRow>> {
        Ok(self
            .scan_tables()
            .await?
            .into_iter()
            .filter(|r| r.kind == CatalogKind::View)
            .collect())
    }

    /// change 2026-10-13 T3 (D4/D5): the ALTER TABLE column-count rewrite on
    /// the `__tables` row is the statement commit point: the column rows must
    /// be durable BEFORE the count that advertises them, so the updated row's
    /// page is flushed last (referenced pages first).
    ///
    /// change 2026-10-24-ms34-issue-fix-index-atomicity-and-ddl-catalog /
    /// Iteration 001 (D5): ALTER TABLE DROP COLUMN uses this method too — its
    /// catalog narrowing moved to the statement's commit point (ISS21), so the
    /// drop applies the column rows first and the count last, the same order
    /// as ADD COLUMN. The intermediate state of a crash inside the drop's
    /// commit point is the narrowed column rows with the not-yet-lowered
    /// count: the reopen path derives the live layout from the column rows
    /// (`open_or_init` truncates to the count), so the narrowed layout stays
    /// readable.
    pub async fn update_table_column_count_ddl(&self, name: &str, new_count: u32) -> Result<()> {
        let _guard = self.lock.lock().await;
        // MS65 Iter004（T17/D20）：载体随 tracked 签名——列数为定长字段，
        // 更新走就地形态、删除页恒空，组装序列与既有 `[page]` 逐字节同形
        // （实际刷盘行为零变化）。
        let update = update_field_in_chain_tracked(
            &self.buffer_pool,
            &self.storage,
            PageId(TABLES_PAGE_ID),
            name,
            |data| {
                let mut row = deserialize_catalog_row(data)?;
                if row.table_name != name {
                    return Ok(None);
                }
                row.column_count = new_count;
                Ok(Some(serialize_catalog_row(&row)))
            },
        )
        .await?;
        if let Some(page) = update.commit_page {
            let sequence =
                Self::assemble_commit_flush_sequence(vec![page], &update.delete_pages);
            self.flush_commit_point(&sequence).await?;
        }
        Ok(())
    }

    /// MS65 Iter003（T11）：ADD COLUMN 带约束的提交点——列数与新增目录面
    ///（扩展唯一约束条目 / positional 唯一根 / pk 身份）在**同一次行改写**
    /// 里原子承载。单行版本化消除中间行副本：独立先写唯一节或 pk 身份会在
    /// 「新面 + 旧列数」行副本经常规刷盘路径（eviction/checkpoint）提前落盘
    /// 时，重开命中新砖化面（扩展节越界 Internal、unique_roots 计数失配
    /// Internal、pk_index 越界）——折叠进提交闭包后面与列数同生同灭。
    ///
    /// 刷盘序沿 `update_table_checks_ddl` 的 T3-R1 判据：本通道可能变长
    /// （节追加）落链尾新副本，新副本落新分配页时前尾页链接字节属提交点；
    /// 其余脏页（列行、树页）经 `flush_commit_point` 先于提交页发布。无
    /// 任何附加面的调用不得走本通道（走 `update_table_column_count_ddl`，
    /// 既有路径字节面不变）。表不存在时 no-op（先例族同款）。
    #[allow(clippy::too_many_arguments)]
    pub async fn add_column_commit_ddl(
        &self,
        name: &str,
        new_count: u32,
        append_unique_constraint: Option<CatalogUniqueConstraint>,
        append_unique_root: Option<u32>,
        set_pk_identity: Option<(String, u32, u32, bool)>,
        append_foreign_keys: Vec<CatalogForeignKey>,
    ) -> Result<()> {
        let _guard = self.lock.lock().await;
        let prev_tail = chain_head(&self.buffer_pool, PageId(TABLES_PAGE_ID)).await?;
        // MS65 Iter004（T17/D20）：tracked 取完整页集——变长形态删除旧副本的
        // 修改页殿后追加进提交序列（交集页归提交段）；就地形态删除页空、
        // 序列与既有逐字节同形。
        let update = update_field_in_chain_tracked(
            &self.buffer_pool,
            &self.storage,
            PageId(TABLES_PAGE_ID),
            name,
            |data| {
                let mut row = deserialize_catalog_row(data)?;
                if row.table_name != name {
                    return Ok(None);
                }
                row.column_count = new_count;
                if let Some(entry) = &append_unique_constraint {
                    row.unique_constraints.push(entry.clone());
                }
                if let Some(root) = append_unique_root {
                    row.unique_roots.push(root);
                }
                if let Some((pk_column, pk_index, root, explicit)) = &set_pk_identity {
                    row.pk_column = pk_column.clone();
                    row.pk_index = *pk_index;
                    row.index_root_page_id = *root;
                    row.explicit_primary_key = *explicit;
                }
                row.foreign_keys.extend(append_foreign_keys.iter().cloned());
                Ok(Some(serialize_catalog_row(&row)))
            },
        )
        .await?;
        if let Some(page) = update.commit_page {
            let mut commit_pages = vec![page];
            if page != prev_tail {
                commit_pages.push(prev_tail);
            }
            let sequence =
                Self::assemble_commit_flush_sequence(commit_pages, &update.delete_pages);
            self.flush_commit_point(&sequence).await?;
        }
        Ok(())
    }

    /// MS65 Iter003（T12）：**非刷盘**恢复 FK 尾段为语句前清单——带 FK 的
    /// ADD COLUMN 提交点失败补偿 / 放弃回退用（补偿纪律同族）。表不存在时
    /// no-op（先例族同款）。
    pub async fn restore_table_foreign_keys_no_flush(
        &self,
        name: &str,
        foreign_keys: Vec<CatalogForeignKey>,
    ) -> Result<()> {
        let _guard = self.lock.lock().await;
        update_field_in_chain(
            &self.buffer_pool,
            &self.storage,
            PageId(TABLES_PAGE_ID),
            name,
            |data| {
                let mut row = deserialize_catalog_row(data)?;
                if row.table_name != name {
                    return Ok(None);
                }
                row.foreign_keys = foreign_keys.clone();
                Ok(Some(serialize_catalog_row(&row)))
            },
        )
        .await
        .map(|_| ())
    }

    /// MS65 Iter003（T11）：**非刷盘**恢复扩展唯一约束节为语句前清单——
    /// 带约束 ADD COLUMN 提交点失败补偿 / 放弃回退用（补偿纪律：只改缓冲
    /// 池页、幂等、不成为新失败源）。表不存在时 no-op（先例族同款）。
    pub async fn restore_table_unique_constraints_no_flush(
        &self,
        name: &str,
        constraints: Vec<CatalogUniqueConstraint>,
    ) -> Result<()> {
        let _guard = self.lock.lock().await;
        update_field_in_chain(
            &self.buffer_pool,
            &self.storage,
            PageId(TABLES_PAGE_ID),
            name,
            |data| {
                let mut row = deserialize_catalog_row(data)?;
                if row.table_name != name {
                    return Ok(None);
                }
                row.unique_constraints = constraints.clone();
                Ok(Some(serialize_catalog_row(&row)))
            },
        )
        .await
        .map(|_| ())
    }

    /// MS65 Iter003（T11）：**非刷盘**恢复 positional 唯一根节为语句前清单
    /// ——语义与消费面同 `restore_table_unique_constraints_no_flush`。
    pub async fn restore_table_unique_roots_no_flush(
        &self,
        name: &str,
        roots: Vec<u32>,
    ) -> Result<()> {
        let _guard = self.lock.lock().await;
        update_field_in_chain(
            &self.buffer_pool,
            &self.storage,
            PageId(TABLES_PAGE_ID),
            name,
            |data| {
                let mut row = deserialize_catalog_row(data)?;
                if row.table_name != name {
                    return Ok(None);
                }
                row.unique_roots = roots.clone();
                Ok(Some(serialize_catalog_row(&row)))
            },
        )
        .await
        .map(|_| ())
    }

    /// MS65 Iter003（T11）：**非刷盘**恢复表行 pk 身份四字段为语句前值
    /// ——PK 身份迁移提交点失败补偿 / 放弃回退用。表不存在时 no-op。
    #[allow(clippy::too_many_arguments)]
    pub async fn restore_table_pk_identity_no_flush(
        &self,
        name: &str,
        pk_column: &str,
        pk_index: u32,
        index_root_page_id: u32,
        explicit_primary_key: bool,
    ) -> Result<()> {
        let _guard = self.lock.lock().await;
        update_field_in_chain(
            &self.buffer_pool,
            &self.storage,
            PageId(TABLES_PAGE_ID),
            name,
            |data| {
                let mut row = deserialize_catalog_row(data)?;
                if row.table_name != name {
                    return Ok(None);
                }
                row.pk_column = pk_column.to_string();
                row.pk_index = pk_index;
                row.index_root_page_id = index_root_page_id;
                row.explicit_primary_key = explicit_primary_key;
                Ok(Some(serialize_catalog_row(&row)))
            },
        )
        .await
        .map(|_| ())
    }

    /// 在同一次表行序列化里下调列数，并把大于被删位置的二级列号减一。
    ///
    /// 第一列和额外列使用同一规则。列数已经是目标值时调用方不得再进入这里，
    /// 否则会把列号再减一次。`ADD COLUMN` 仍只改列数。
    pub async fn publish_narrowed_table_row(
        &self,
        name: &str,
        removed: u32,
        new_count: u32,
    ) -> Result<()> {
        let _guard = self.lock.lock().await;
        // MS65 Iter004（T17/D20）：tracked 取完整页集——类型变化使行变长时
        // 走变长形态，删除旧副本的修改页殿后追加进提交序列（交集页归提交
        // 段）；就地形态删除页空、序列与既有逐字节同形。
        let update = update_field_in_chain_tracked(
            &self.buffer_pool,
            &self.storage,
            PageId(TABLES_PAGE_ID),
            name,
            |data| {
                let mut row = deserialize_catalog_row(data)?;
                if row.table_name != name {
                    return Ok(None);
                }
                row.column_count = new_count;
                // MS66（D5）：扩展唯一约束节的键列序号随目录窄化平移——删列
                // 后其后的键列序号递减；引用被删列的条目整体剔除（DDL 门已
                // 拒绝删键列，此处为防御形态）。不平移会留下越界序号：重开
                // 时该节被整节读空，约束静默失效。
                row.unique_constraints
                    .retain(|entry| !entry.columns.contains(&removed));
                for entry in &mut row.unique_constraints {
                    for column in &mut entry.columns {
                        if *column > removed {
                            *column -= 1;
                        }
                    }
                }
                for entry in &mut row.secondary_indexes {
                    if entry.column_index > removed {
                        entry.column_index -= 1;
                    }
                    for column in &mut entry.extra_column_indexes {
                        if *column > removed {
                            *column -= 1;
                        }
                    }
                }
                Ok(Some(serialize_catalog_row(&row)))
            },
        )
        .await?;
        if let Some(page) = update.commit_page {
            let sequence =
                Self::assemble_commit_flush_sequence(vec![page], &update.delete_pages);
            self.flush_commit_point(&sequence).await?;
        }
        Ok(())
    }

    /// change 2026-10-25-ms37-defect-ledger-closure
    /// Iteration 006 / Cycle 000（T7 / ISS28）：**非刷盘**的列数恢复入口——
    /// 把 `__tables` 行的 `column_count` 恢复为语句执行前的值。
    ///
    /// 回退**不做存储 IO**（只改缓冲池页）⇒ 在存储正在失败时也能完成 ⇒ 补偿
    /// 本身不成为新的失败源。与 `update_table_column_count_ddl` 的差别**只有**
    /// 「不刷盘」——既有方法的刷盘语义零改动。
    pub async fn restore_table_column_count_no_flush(&self, name: &str, count: u32) -> Result<()> {
        let _guard = self.lock.lock().await;
        update_field_in_chain(
            &self.buffer_pool,
            &self.storage,
            PageId(TABLES_PAGE_ID),
            name,
            |data| {
                let mut row = deserialize_catalog_row(data)?;
                if row.table_name != name {
                    return Ok(None);
                }
                row.column_count = count;
                Ok(Some(serialize_catalog_row(&row)))
            },
        )
        .await
        .map(|_| ())
    }

    /// change 2026-10-25-ms37-defect-ledger-closure
    /// Iteration 006 / Cycle 000（T7 / ISS28）：移除 `__columns` 链上**指定
    /// 序号**的列行（非刷盘）——回退「本次新增的列」用。
    ///
    /// 语义 = `rewrite_column_rows_drop` 的「删除指定序号列行」那一步，**不含**
    /// 其后的序号平移（新增的列是末列，其后没有列行）。`rewrite_column_rows_drop`
    /// 本身**零改动**。
    pub async fn remove_column_row_at(&self, table: &str, column_index: u32) -> Result<()> {
        let _guard = self.lock.lock().await;
        delete_from_chain(
            &self.buffer_pool,
            &self.storage,
            PageId(COLUMNS_PAGE_ID),
            |data| {
                matches_column_row_of_table(data, table)
                    && matches_column_row_index(data, column_index)
            },
        )
        .await
        .map(|_| ())
    }

    /// 放弃一次已经刷盘成功的 `ADD COLUMN`：在同一把目录锁里先恢复列数、再移除
    /// 本次列行，然后只刷列数页，再刷列行改过的页。
    ///
    /// 列数页是 `update_field_in_chain` 返回的那一页，列行页是 `delete_from_chain`
    /// 返回的列表。两次 `flush_pages` 都返回后才释放锁。失败补偿仍走各自不刷盘的入口。
    pub(crate) async fn rollback_abandoned_add_column(
        &self,
        name: &str,
        column_index: u32,
        count_before: u32,
        restore_checks: Option<Vec<StoredCheck>>,
        restore_unique_constraints: Option<Vec<CatalogUniqueConstraint>>,
        restore_unique_roots: Option<Vec<u32>>,
        restore_pk_identity: Option<(String, u32, u32, bool)>,
        restore_foreign_keys: Option<Vec<CatalogForeignKey>>,
    ) -> Result<()> {
        let _guard = self.lock.lock().await;
        // MS63 Iter002（D9/T7 序）：约束节**先**恢复——提交点已把新约束随列数
        // 一并发布到盘 ⇒ 本回退必须同样先恢复约束节（与列数无关、重开即生效，
        // 引用不存在列的陈旧约束使该表写入计划期 42703 点名失败——砖化面），
        // 再降列数、移除列行，并把恢复写随回退一并刷盘。`None` 时跳过（无
        // CHECK 路径回退面与现状逐字节一致）。
        //
        // MS65 Iter003（T11/T12）：unique 双轨节、pk 身份与 FK 尾段恢复同序
        // 前置——提交点已把新面随列数一并发布 ⇒ 回退同样先恢复（越界节/
        // 失配计数/越界 pk_index/越界 FK 子列的重开砖化面同理），再降列数、
        // 移除列行。`None` 时跳过（无约束路径回退面与现状逐字节一致）。
        let mut sections_pages: Vec<PageId> = Vec::new();
        let checks_pages: Vec<PageId> = match restore_checks {
            Some(checks) => update_field_in_chain(
                &self.buffer_pool,
                &self.storage,
                PageId(TABLES_PAGE_ID),
                name,
                |data| {
                    let mut row = deserialize_catalog_row(data)?;
                    if row.table_name != name {
                        return Ok(None);
                    }
                    row.checks = checks.clone();
                    Ok(Some(serialize_catalog_row(&row)))
                },
            )
            .await?
            .into_iter()
            .collect(),
            None => Vec::new(),
        };
        sections_pages.extend(checks_pages);
        if let Some(constraints) = restore_unique_constraints {
            let page = update_field_in_chain(
                &self.buffer_pool,
                &self.storage,
                PageId(TABLES_PAGE_ID),
                name,
                |data| {
                    let mut row = deserialize_catalog_row(data)?;
                    if row.table_name != name {
                        return Ok(None);
                    }
                    row.unique_constraints = constraints.clone();
                    Ok(Some(serialize_catalog_row(&row)))
                },
            )
            .await?;
            sections_pages.extend(page);
        }
        if let Some(roots) = restore_unique_roots {
            let page = update_field_in_chain(
                &self.buffer_pool,
                &self.storage,
                PageId(TABLES_PAGE_ID),
                name,
                |data| {
                    let mut row = deserialize_catalog_row(data)?;
                    if row.table_name != name {
                        return Ok(None);
                    }
                    row.unique_roots = roots.clone();
                    Ok(Some(serialize_catalog_row(&row)))
                },
            )
            .await?;
            sections_pages.extend(page);
        }
        if let Some((pk_column, pk_index, root, explicit)) = restore_pk_identity {
            let page = update_field_in_chain(
                &self.buffer_pool,
                &self.storage,
                PageId(TABLES_PAGE_ID),
                name,
                |data| {
                    let mut row = deserialize_catalog_row(data)?;
                    if row.table_name != name {
                        return Ok(None);
                    }
                    row.pk_column = pk_column.clone();
                    row.pk_index = pk_index;
                    row.index_root_page_id = root;
                    row.explicit_primary_key = explicit;
                    Ok(Some(serialize_catalog_row(&row)))
                },
            )
            .await?;
            sections_pages.extend(page);
        }
        if let Some(foreign_keys) = restore_foreign_keys {
            let page = update_field_in_chain(
                &self.buffer_pool,
                &self.storage,
                PageId(TABLES_PAGE_ID),
                name,
                |data| {
                    let mut row = deserialize_catalog_row(data)?;
                    if row.table_name != name {
                        return Ok(None);
                    }
                    row.foreign_keys = foreign_keys.clone();
                    Ok(Some(serialize_catalog_row(&row)))
                },
            )
            .await?;
            sections_pages.extend(page);
        }
        let count_page = update_field_in_chain(
            &self.buffer_pool,
            &self.storage,
            PageId(TABLES_PAGE_ID),
            name,
            |data| {
                let mut row = deserialize_catalog_row(data)?;
                if row.table_name != name {
                    return Ok(None);
                }
                row.column_count = count_before;
                Ok(Some(serialize_catalog_row(&row)))
            },
        )
        .await?;
        let column_pages = delete_from_chain(
            &self.buffer_pool,
            &self.storage,
            PageId(COLUMNS_PAGE_ID),
            |data| {
                matches_column_row_of_table(data, name)
                    && matches_column_row_index(data, column_index)
            },
        )
        .await?;
        let count_pages: Vec<PageId> = count_page.into_iter().collect();
        self.buffer_pool.flush_pages(&sections_pages).await?;
        self.buffer_pool.flush_pages(&count_pages).await?;
        self.buffer_pool.flush_pages(&column_pages).await?;
        Ok(())
    }

    /// Update the `data_page_tail` field of an existing row in `__tables`.
    ///
    /// No-op if the table does not exist.
    pub async fn update_table_tail(&self, name: &str, new_tail: u32) -> Result<Option<PageId>> {
        let _guard = self.lock.lock().await;
        update_field_in_chain(
            &self.buffer_pool,
            &self.storage,
            PageId(TABLES_PAGE_ID),
            name,
            |data| {
                let mut row = deserialize_catalog_row(data)?;
                if row.table_name != name {
                    return Ok(None);
                }
                row.data_page_tail = new_tail;
                Ok(Some(serialize_catalog_row(&row)))
            },
        )
        .await
    }

    /// Update the `index_root_page_id` field of an existing row in `__tables`.
    ///
    /// MS10-T02 Iter000 003-rework (R-T0b-R5): the in-memory B-Tree root
    /// moves on root splits (insert) and root shrink (delete merge); the
    /// catalog row must follow so a restart loads a root that reaches every
    /// entry persisted up to the last checkpoint site. Persistence of the
    /// updated row is guaranteed by the existing flush paths (checkpoint
    /// full flush / page eviction).
    ///
    /// No-op if the table does not exist.
    pub async fn update_table_root(&self, name: &str, new_root: u32) -> Result<Option<PageId>> {
        let _guard = self.lock.lock().await;
        update_field_in_chain(
            &self.buffer_pool,
            &self.storage,
            PageId(TABLES_PAGE_ID),
            name,
            |data| {
                let mut row = deserialize_catalog_row(data)?;
                if row.table_name != name {
                    return Ok(None);
                }
                row.index_root_page_id = new_root;
                Ok(Some(serialize_catalog_row(&row)))
            },
        )
        .await
    }

    /// MS23 Iteration 001 (2.1/D4): update the Nth UNIQUE index root of an
    /// existing row in `__tables` (`ordinal` = position among the table's
    /// qualifying UNIQUE columns in ascending column order — the same order
    /// `unique_roots` is serialized in). The deserialize→mutate→serialize
    /// round-trip preserves every other field, including sibling unique
    /// roots. Errors if the ordinal is out of range (internal inconsistency:
    /// a unique index only exists when the row carries its root).
    ///
    /// No-op if the table does not exist.
    pub async fn update_unique_index_root(
        &self,
        name: &str,
        ordinal: usize,
        new_root: u32,
    ) -> Result<Option<PageId>> {
        let _guard = self.lock.lock().await;
        update_field_in_chain(
            &self.buffer_pool,
            &self.storage,
            PageId(TABLES_PAGE_ID),
            name,
            |data| {
                let mut row = deserialize_catalog_row(data)?;
                if row.table_name != name {
                    return Ok(None);
                }
                if ordinal >= row.unique_roots.len() {
                    return Err(StorageError::Internal(format!(
                        "update_unique_index_root: ordinal {} out of range for table '{}' ({})",
                        ordinal,
                        name,
                        row.unique_roots.len()
                    )));
                }
                row.unique_roots[ordinal] = new_root;
                Ok(Some(serialize_catalog_row(&row)))
            },
        )
        .await
    }

    /// MS66 Iteration 002 (D5): update the Nth extended UNIQUE constraint
    /// root of an existing row in `__tables` (`ordinal` = position in the
    /// row's extended-constraints section, the same order the section is
    /// serialized in). Same deserialize→mutate→serialize shape as
    /// [`Self::update_unique_index_root`]. Errors if the ordinal is out of
    /// range (internal inconsistency: a constraint only exists when the row
    /// carries its registration).
    ///
    /// No-op if the table does not exist.
    pub async fn update_unique_constraint_root(
        &self,
        name: &str,
        ordinal: usize,
        new_root: u32,
    ) -> Result<Option<PageId>> {
        let _guard = self.lock.lock().await;
        update_field_in_chain(
            &self.buffer_pool,
            &self.storage,
            PageId(TABLES_PAGE_ID),
            name,
            |data| {
                let mut row = deserialize_catalog_row(data)?;
                if row.table_name != name {
                    return Ok(None);
                }
                if ordinal >= row.unique_constraints.len() {
                    return Err(StorageError::Internal(format!(
                        "update_unique_constraint_root: ordinal {} out of range for table '{}' ({})",
                        ordinal,
                        name,
                        row.unique_constraints.len()
                    )));
                }
                row.unique_constraints[ordinal].root = new_root;
                Ok(Some(serialize_catalog_row(&row)))
            },
        )
        .await
    }

    /// MS21 Iteration 002 (D4): update the Nth secondary index root of an
    /// existing row in `__tables` (`ordinal` = position in the row's
    /// `secondary_indexes` section, the same order the roots are serialized
    /// in). Same deserialize→mutate→serialize shape as
    /// [`Self::update_unique_index_root`].
    ///
    /// No-op if the table does not exist.
    pub async fn update_secondary_index_root(
        &self,
        name: &str,
        ordinal: usize,
        new_root: u32,
    ) -> Result<Option<PageId>> {
        let _guard = self.lock.lock().await;
        update_field_in_chain(
            &self.buffer_pool,
            &self.storage,
            PageId(TABLES_PAGE_ID),
            name,
            |data| {
                let mut row = deserialize_catalog_row(data)?;
                if row.table_name != name {
                    return Ok(None);
                }
                if ordinal >= row.secondary_indexes.len() {
                    return Err(StorageError::Internal(format!(
                        "update_secondary_index_root: ordinal {} out of range for table '{}' ({})",
                        ordinal,
                        name,
                        row.secondary_indexes.len()
                    )));
                }
                row.secondary_indexes[ordinal].root = new_root;
                Ok(Some(serialize_catalog_row(&row)))
            },
        )
        .await
    }

    /// MS21 Iteration 002 (D4/D5): append one secondary-index registration to
    /// an existing row in `__tables` (the CREATE INDEX catalog write, performed
    /// only after the tree was built and backfilled — CTAS
    /// 「建表→物化→登记」 ordering precedent).
    ///
    /// change 2026-10-13 T3 (D4): the updated `__tables` copy is the CREATE
    /// INDEX commit point — its page is flushed last (the built tree's pages
    /// first), so a reopen either sees the registration with a durable tree
    /// or no registration at all.
    ///
    /// No-op if the table does not exist.
    pub async fn append_secondary_index(
        &self,
        name: &str,
        entry: &CatalogSecondaryIndex,
    ) -> Result<()> {
        let _guard = self.lock.lock().await;
        // MS65 Iter004（T17/D20）：tracked 取完整页集——目录节追加使行变长
        // 时走变长形态，删除旧副本的修改页殿后追加进提交序列（交集页归提交
        // 段）；就地形态删除页空、序列与既有逐字节同形。
        let update = update_field_in_chain_tracked(
            &self.buffer_pool,
            &self.storage,
            PageId(TABLES_PAGE_ID),
            name,
            |data| {
                let mut row = deserialize_catalog_row(data)?;
                if row.table_name != name {
                    return Ok(None);
                }
                row.secondary_indexes.push(entry.clone());
                Ok(Some(serialize_catalog_row(&row)))
            },
        )
        .await?;
        if let Some(page) = update.commit_page {
            let sequence =
                Self::assemble_commit_flush_sequence(vec![page], &update.delete_pages);
            self.flush_commit_point(&sequence).await?;
        }
        Ok(())
    }

    /// MS63（design D5）：整体替换既有表行的 CHECK 约束清单（声明序）。
    /// ADD COLUMN 带 CHECK（Iteration 002）与 DROP COLUMN 连带删除
    ///（Iteration 003）经此复用。deserialize→mutate→serialize 既有模式
    /// 同型（`update_unique_index_root`）——其余字段（含兄弟尾段节）逐字
    /// 保留。
    ///
    /// No-op if the table does not exist.
    pub async fn update_table_checks(
        &self,
        name: &str,
        checks: Vec<StoredCheck>,
    ) -> Result<Option<PageId>> {
        let _guard = self.lock.lock().await;
        update_field_in_chain(
            &self.buffer_pool,
            &self.storage,
            PageId(TABLES_PAGE_ID),
            name,
            |data| {
                let mut row = deserialize_catalog_row(data)?;
                if row.table_name != name {
                    return Ok(None);
                }
                row.checks = checks.clone();
                Ok(Some(serialize_catalog_row(&row)))
            },
        )
        .await
    }

    /// MS65 Iter000 rework（T3-R1 / D19）：整体替换既有表行的 CHECK 约束清单，
    /// 并在语句提交点有序刷盘——`ALTER TABLE ADD/DROP CONSTRAINT … CHECK` 的
    /// 语句边界持久（create_table / `update_table_column_count_ddl` /
    /// `append_secondary_index` 先例族同型：其余脏页先、提交页最后，成功返回
    /// 即约束增删已落盘，checkpoint 前崩溃保持）。
    ///
    /// 更新通道与 `update_table_checks` 同型（`update_field_in_chain`）：就地
    /// 更新返回变更页；变长更新落链尾新副本——新副本落在新分配页时，前尾页
    /// 的链接字节属提交点（`insert_table` 同判据），漏刷会让重开的链走停在
    /// 旧尾、新副本不可见。`update_table_checks` 的既有签名与其余消费面零
    /// 改动（ADD COLUMN 带 CHECK / DROP COLUMN 连带删约束由同语句列数提交点
    /// 覆盖；rename 由意图通道承载）。表不存在时 no-op（先例族同款）。
    pub async fn update_table_checks_ddl(
        &self,
        name: &str,
        checks: Vec<StoredCheck>,
    ) -> Result<()> {
        let _guard = self.lock.lock().await;
        let prev_tail = chain_head(&self.buffer_pool, PageId(TABLES_PAGE_ID)).await?;
        // MS65 Iter004（T17/D20）：tracked 取完整页集——CHECK 文本增删使行
        // 变长时走变长形态，删除旧副本的修改页殿后追加进提交序列（交集页归
        // 提交段）；就地形态删除页空、序列与既有逐字节同形。两相之间崩溃 ⇒
        // 删除与新副本均未落盘（旧态完整）；表定义不再因中途崩溃丢失（S30）。
        let update = update_field_in_chain_tracked(
            &self.buffer_pool,
            &self.storage,
            PageId(TABLES_PAGE_ID),
            name,
            |data| {
                let mut row = deserialize_catalog_row(data)?;
                if row.table_name != name {
                    return Ok(None);
                }
                row.checks = checks.clone();
                Ok(Some(serialize_catalog_row(&row)))
            },
        )
        .await?;
        if let Some(page) = update.commit_page {
            let mut commit_pages = vec![page];
            if page != prev_tail {
                commit_pages.push(prev_tail);
            }
            let sequence =
                Self::assemble_commit_flush_sequence(commit_pages, &update.delete_pages);
            self.flush_commit_point(&sequence).await?;
        }
        Ok(())
    }

    /// MS21 Iteration 002 (D4): remove the named secondary-index registration
    /// from an existing row in `__tables` (DROP INDEX). The remaining entries
    /// keep their relative order; positions after the removed one shift down
    /// by one (callers re-attach `CatalogRootSlot::Secondary` ordinals).
    ///
    /// No-op if the table or index does not exist.
    pub async fn remove_secondary_index(
        &self,
        name: &str,
        index_name: &str,
    ) -> Result<Option<PageId>> {
        let _guard = self.lock.lock().await;
        update_field_in_chain(
            &self.buffer_pool,
            &self.storage,
            PageId(TABLES_PAGE_ID),
            name,
            |data| {
                let mut row = deserialize_catalog_row(data)?;
                if row.table_name != name {
                    return Ok(None);
                }
                row.secondary_indexes.retain(|e| e.name != index_name);
                Ok(Some(serialize_catalog_row(&row)))
            },
        )
        .await
    }

    /// MS65 Iter002（T8/R9）：`ALTER TABLE … RENAME TO` 的表行改名——`__tables`
    /// 链上按旧名定位的单行变长更新（`update_field_in_chain` 通道；行名即行
    /// 身份，改名后新副本落链尾、旧名残余副本由既有 `delete_named_copies_except`
    /// 清除）。本行是 rename 语句的**提交点**（D10 六步序第 6 步）：此前每一步
    /// 的目录改写都以本行为收尾顺序。
    ///
    /// No-op if the row does not exist (defensive pass-through — the statement
    /// path has located the table beforehand).
    pub async fn rename_table_row(&self, old: &str, new: &str) -> Result<Option<PageId>> {
        let _guard = self.lock.lock().await;
        update_field_in_chain(
            &self.buffer_pool,
            &self.storage,
            PageId(TABLES_PAGE_ID),
            old,
            |data| {
                let mut row = deserialize_catalog_row(data)?;
                if row.table_name != old {
                    return Ok(None);
                }
                // 幂等：已新名（恢复收敛重跑）零字节回写。
                if row.table_name == new {
                    return Ok(None);
                }
                row.table_name = new.to_string();
                Ok(Some(serialize_catalog_row(&row)))
            },
        )
        .await
    }

    /// MS65 Iter002（T8/R9）：`ALTER TABLE … RENAME TO` 的列行改名——`__columns`
    /// 链上全部 `table_name == old` 的行批量改写为新名（D10 六步序第 5 步，
    /// 先于表行提交点；多行共享同一表名首字段，按名定位的单行通道不适用，
    /// 须整链收集后逐行改写）。其他表的列行零字节改动；已新名的行零改动
    ///（恢复收敛重跑幂等）。
    ///
    /// 变长改写形态沿 bulk 重写先例（`rewrite_column_rows_drop`）：删除旧槽 +
    /// 新负载落链尾（scan/open 全部按名过滤 + column_index 排序消费，物理位
    /// 置无消费者）；链头缓存随追加推进。
    pub async fn rename_column_rows(&self, old: &str, new: &str) -> Result<Vec<PageId>> {
        let _guard = self.lock.lock().await;
        // 单遍收集：旧名的全部列行（页、logical_id、原负载字节）。
        let mut rows: Vec<(PageId, u16, Vec<u8>)> = Vec::new();
        let mut current = Some(PageId(COLUMNS_PAGE_ID));
        let mut visited = std::collections::HashSet::new();
        while let Some(page_id) = current {
            if !visited.insert(page_id.0) {
                break;
            }
            let found: Vec<(u16, Vec<u8>)> = self
                .buffer_pool
                .with_page_data(page_id, |data| -> Result<Vec<(u16, Vec<u8>)>> {
                    let slotted = SlottedPageRef::new(data);
                    check_catalog_page_slot_count(&slotted, page_id.0)?;
                    let mut out = Vec::new();
                    for i in 0..slotted.slot_count() {
                        let Some(slot) = slotted.get_slot(i) else {
                            continue;
                        };
                        let bytes = catalog_slot_payload(&slotted, page_id.0, i, &slot)?;
                        if matches_catalog_column_row_table_name(bytes, old) {
                            out.push((slot.logical_id, bytes.to_vec()));
                        }
                    }
                    Ok(out)
                })
                .await?;
            for (lid, bytes) in found {
                rows.push((page_id, lid, bytes));
            }
            let next = self
                .buffer_pool
                .with_page_data(page_id, |data| -> Result<u32> {
                    let slotted = SlottedPageRef::new(data);
                    Ok(slotted.header().next_page_id)
                })
                .await?;
            current = if next == 0 {
                None
            } else {
                Some(PageId(next as u64))
            };
        }

        // 逐行：旧槽删除 + 新负载落链尾（变长改写；同长度情形也走同一路径，
        // bulk 重写先例同型——列行无 (页,logical_id) 稳定消费者）。
        let mut changed: Vec<PageId> = Vec::new();
        for (page_id, lid, bytes) in &rows {
            let row = deserialize_catalog_column_row(bytes)?;
            let mut renamed = row.clone();
            renamed.table_name = new.to_string();
            let new_bytes = serialize_catalog_column_row(&renamed);
            {
                let guard = self.buffer_pool.get_page(*page_id).await?;
                let failed: Option<String> = guard.modify_page(|page| {
                    let mut slotted = SlottedPage::new(page);
                    if let Err(e) = slotted.delete_slot_by_logical_id(*lid) {
                        return Some(format!("logical_id {lid}: {e}"));
                    }
                    None
                });
                if let Some(e) = failed {
                    return Err(StorageError::Internal(format!(
                        "catalog column-row rename of table '{old}' failed to remove old copy ({e})"
                    )));
                }
            }
            changed.push(*page_id);
            let columns_root = *self.columns_root.lock().await;
            let (appended_page, _lid) =
                append_to_chain(&self.buffer_pool, &self.storage, columns_root, &new_bytes)
                    .await
                    .map_err(|e| {
                        StorageError::Internal(format!(
                            "catalog column-row rename of table '{old}' failed to append renamed copy: {e}"
                        ))
                    })?;
            *self.columns_root.lock().await =
                chain_head(&self.buffer_pool, columns_root).await?;
            changed.push(appended_page);
        }
        Ok(changed)
    }

    /// MS65 Iter002（T9/R10）：子表 FK 尾段父名改写——按子表名定位 `__tables`
    /// 行，全部 `parent_table == old` 的 FK 条目改写为新名（结构化字段直接改
    /// 值，D11 无文本解析）。无命中（子表不引用旧名，或恢复收敛重跑已新名）
    /// 返回 `None` 零字节回写（幂等）。
    pub async fn update_table_foreign_keys_parent(
        &self,
        child: &str,
        old: &str,
        new: &str,
    ) -> Result<Option<PageId>> {
        let _guard = self.lock.lock().await;
        update_field_in_chain(
            &self.buffer_pool,
            &self.storage,
            PageId(TABLES_PAGE_ID),
            child,
            |data| {
                let mut row = deserialize_catalog_row(data)?;
                if row.table_name != child {
                    return Ok(None);
                }
                let mut changed = false;
                for fk in row.foreign_keys.iter_mut() {
                    if fk.parent_table == old {
                        fk.parent_table = new.to_string();
                        changed = true;
                    }
                }
                if !changed {
                    return Ok(None);
                }
                Ok(Some(serialize_catalog_row(&row)))
            },
        )
        .await
    }

    /// MS65 Iter002（T9/R10）：视图行 `view_sql` 改写——按视图名定位 kind=View
    /// 行，整体替换定义文本（扫描匹配在调用方完成：引用旧名的判定在行内容
    /// `view_sql` 上，`update_field_in_chain` 按名定位不适用于该面，调用方先
    /// `scan_views` + 文本改写单元命中后逐视图调用本通道回写）。
    pub async fn update_view_row_sql(&self, view: &str, new_sql: &str) -> Result<Option<PageId>> {
        let _guard = self.lock.lock().await;
        update_field_in_chain(
            &self.buffer_pool,
            &self.storage,
            PageId(TABLES_PAGE_ID),
            view,
            |data| {
                let mut row = deserialize_catalog_row(data)?;
                if row.table_name != view {
                    return Ok(None);
                }
                if row.kind != CatalogKind::View {
                    return Ok(None);
                }
                row.view_sql = Some(new_sql.to_string());
                Ok(Some(serialize_catalog_row(&row)))
            },
        )
        .await
    }
}

// ---------------------------------------------------------------------------
// Initialization helpers
// ---------------------------------------------------------------------------

async fn init_empty_slotted_page(bp: &BufferPool, page_id: PageId) -> Result<()> {
    let guard = bp.get_page(page_id).await?;
    guard.modify_page(|page: &mut Page| {
        let _ = SlottedPage::init(page, 0x03);
    });
    Ok(())
}

/// After `append_to_chain` may have allocated a new page, walk forward
/// from the original root until `next_page_id == 0` and return the last
/// page-id in the chain. This becomes the new "head" for subsequent
/// appends so we always grow the tail.
async fn chain_head(bp: &BufferPool, start: PageId) -> Result<PageId> {
    let mut current = start;
    loop {
        let next = bp
            .with_page_data(current, |data| -> Result<u32> {
                let slotted = SlottedPageRef::new(data);
                Ok(slotted.header().next_page_id)
            })
            .await?;
        if next == 0 {
            return Ok(current);
        }
        current = PageId(next as u64);
    }
}

// ---------------------------------------------------------------------------
// Chain operations
// ---------------------------------------------------------------------------

/// Raw rows of one page as `(logical_id, row bytes)`, paired with the next
/// page-id in the chain.
type PageRows = (Vec<(u16, Vec<u8>)>, u32);

/// A located catalog row to update: `(logical_id, current length, new bytes)`.
type LocatedUpdate = Option<(u16, usize, Vec<u8>)>;

/// Append `payload` as a new slot in the chain starting at `root`. If the
/// last page is full, allocate a new page, init it, link it from the
/// previous page, and write into the new page. Returns the `(page, logical_id)`
/// the payload landed on.
async fn append_to_chain(
    bp: &BufferPool,
    storage: &Arc<dyn AsyncStorage>,
    root: PageId,
    payload: &[u8],
) -> Result<(PageId, u16)> {
    let last = chain_head(bp, root).await?;

    // Try to append to the last page first.
    let add_result: std::result::Result<(u16, usize), PageWriteError> = {
        let guard = bp.get_page(last).await?;
        guard.modify_page(|page| {
            let mut slotted = SlottedPage::new(page);
            slotted.add_slot(payload)
        })
    };

    match add_result {
        Ok((lid, _)) => Ok((last, lid)),
        // 页满 —— allocate a fresh page, init, link, write.
        Err(PageWriteError::PageFull) => {
            let new_id = storage.allocate_page().await?;
            let new_guard = bp.get_page(new_id).await?;
            new_guard.modify_page(|page| {
                let _ = SlottedPage::init(page, 0x03);
            });
            // Link previous page's next_page_id (header offset 5..9) to new_id.
            let prev_guard = bp.get_page(last).await?;
            prev_guard.modify_page(|page: &mut Page| {
                let new_id_u32 = new_id.0 as u32;
                page.data[5..9].copy_from_slice(&new_id_u32.to_le_bytes());
            });

            // Write into the new page.
            let new_guard = bp.get_page(new_id).await?;
            let write_result: std::result::Result<(u16, usize), PageWriteError> = new_guard
                .modify_page(|page| {
                    let mut slotted = SlottedPage::new(page);
                    slotted.add_slot(payload)
                });
            let (lid, _) = match write_result {
                Ok(v) => v,
                Err(e) => return Err(page_write_error_to_storage_error(new_id.0, e)),
            };
            // The freshly written page stays cached and dirty: evicting it
            // here would drop the row before it reaches disk (and push the
            // page-id onto the storage free list, where a later allocation
            // could hand the same id to an unrelated chain). The normal flush
            // paths (checkpoint full flush / eviction) persist it.
            Ok((new_id, lid))
        }
        // 页损坏 —— **不换页继续**：以点名该页的错误结束写入（损坏页被
        // 跳过继续写会让目录行静默丢失）。
        Err(e) => Err(page_write_error_to_storage_error(last.0, e)),
    }
}

/// Walk a chain starting at `root`, calling `parse` on each row's bytes and
/// collecting `(logical_id, parsed)` in chain order.
async fn scan_chain<P, T>(bp: &BufferPool, root: PageId, parse: P) -> Result<Vec<(u16, T)>>
where
    P: Fn(&[u8]) -> Result<T>,
{
    let mut out = Vec::new();
    let mut current = Some(root);
    let mut visited = std::collections::HashSet::new();
    while let Some(page_id) = current {
        if !visited.insert(page_id.0) {
            // Defensive: cycle in next_page_id. Break to avoid infinite loop.
            break;
        }
        let (rows, next) = bp
            .with_page_data(page_id, |data| -> Result<PageRows> {
                let slotted = SlottedPageRef::new(data);
                check_catalog_page_slot_count(&slotted, page_id.0)?;
                let mut rows = Vec::with_capacity(slotted.slot_count());
                for i in 0..slotted.slot_count() {
                    if let Some(slot) = slotted.get_slot(i) {
                        let bytes = catalog_slot_payload(&slotted, page_id.0, i, &slot)?;
                        rows.push((slot.logical_id, bytes.to_vec()));
                    }
                }
                Ok((rows, slotted.header().next_page_id))
            })
            .await?;
        for (lid, row_bytes) in rows {
            out.push((lid, parse(&row_bytes)?));
        }
        current = if next == 0 {
            None
        } else {
            Some(PageId(next as u64))
        };
    }
    Ok(out)
}

/// 目录页的**页级**损坏错误——点名该页、页头声称的槽数与槽目录容量上限。
///
/// 页头声称的槽数超出槽目录容量时，槽目录定位
/// `PAGE_SIZE - (index + 1) * Slot::SIZE` 会整数下溢 ⇒ 取槽即越界切片 panic
/// ⇒ 进程 abort。故读点必须在**取槽之前**问该判据。
fn corrupted_catalog_page_slot_count_error(page_id: u64, slot_count: usize) -> StorageError {
    StorageError::CorruptedCatalogPage {
        page_id,
        detail: format!(
            "slot count {slot_count} exceeds the page slot directory capacity of {MAX_PAGE_SLOTS} slots"
        ),
    }
}

/// 目录页的**槽级**损坏错误——点名该页与该槽（含越界区间）。
///
/// 损坏的目录页**绝不**被跳过：跳过会让确实存在的表得到「表不存在」的答案
/// （静默错读）⇒ 目录损坏 ⇒ 该库 SHALL NOT 打开。负载读不出来 ⇒ 只点名该页
/// 与该槽，**不臆造表名**。
fn corrupted_catalog_page_slot_error(page_id: u64, slot_index: usize, slot: &Slot) -> StorageError {
    let start = slot.offset as usize;
    let end = start.saturating_add(slot.length as usize);
    StorageError::CorruptedCatalogPage {
        page_id,
        detail: format!("slot {slot_index} range [{start}, {end}) lies outside the page data area"),
    }
}

/// 目录页的**页级判据**——取槽**之前**问：页头声称的槽数是否超出该页的槽
/// 目录容量。
///
/// 判据取页格式层冻结的**唯一**实现（`SlottedPageRef::slot_count_exceeds_
/// capacity`，与 `integrity::validate_slots` 同源）⇒ 目录路径不另造阈值。
fn check_catalog_page_slot_count(slotted: &SlottedPageRef<'_>, page_id: u64) -> Result<()> {
    if slotted.slot_count_exceeds_capacity() {
        return Err(corrupted_catalog_page_slot_count_error(
            page_id,
            slotted.slot_count(),
        ));
    }
    Ok(())
}

/// 目录页的**有界槽负载**——经 `get_slot_data_checked` 取得（与索引树 / 数据
/// 页读侧同形）；越界 ⇒ 点名该页与该槽的错误。
///
/// 负载越界时**不得**跳过该目录行（会让该表静默消失），**不得**臆造表名。
fn catalog_slot_payload<'a>(
    slotted: &SlottedPageRef<'a>,
    page_id: u64,
    slot_index: usize,
    slot: &Slot,
) -> Result<&'a [u8]> {
    match slotted.get_slot_data_checked(slot) {
        Some(bytes) => Ok(bytes),
        None => Err(corrupted_catalog_page_slot_error(page_id, slot_index, slot)),
    }
}

/// Delete every row in the chain whose bytes satisfy `matcher`. Rewrites
/// each affected page in place (without compaction, since SlottedPage
/// `delete_slot` already compacts within the page).
async fn delete_from_chain<F>(
    bp: &BufferPool,
    storage: &Arc<dyn AsyncStorage>,
    root: PageId,
    matcher: F,
) -> Result<Vec<PageId>>
where
    F: Fn(&[u8]) -> bool,
{
    let mut changed = Vec::new();
    let mut current = Some(root);
    let mut visited = std::collections::HashSet::new();
    while let Some(page_id) = current {
        if !visited.insert(page_id.0) {
            break;
        }
        // Walk the page, collect logical_ids to delete.
        let to_delete: Vec<u16> = bp
            .with_page_data(page_id, |data| -> Result<Vec<u16>> {
                let slotted = SlottedPageRef::new(data);
                check_catalog_page_slot_count(&slotted, page_id.0)?;
                let mut del = Vec::new();
                for i in 0..slotted.slot_count() {
                    if let Some(slot) = slotted.get_slot(i) {
                        let bytes = catalog_slot_payload(&slotted, page_id.0, i, &slot)?;
                        if matcher(bytes) {
                            del.push(slot.logical_id);
                        }
                    }
                }
                Ok(del)
            })
            .await?;

        if !to_delete.is_empty() {
            let guard = bp.get_page(page_id).await?;
            guard.modify_page(|page| {
                let mut slotted = SlottedPage::new(page);
                for lid in &to_delete {
                    let _ = slotted.delete_slot_by_logical_id(*lid);
                }
            });
            changed.push(page_id);
        }

        let next = bp
            .with_page_data(page_id, |data| -> Result<u32> {
                let slotted = SlottedPageRef::new(data);
                Ok(slotted.header().next_page_id)
            })
            .await?;
        current = if next == 0 {
            None
        } else {
            Some(PageId(next as u64))
        };
        // `storage` is currently unused; kept for future physical free
        // by MS07-T02.
        let _ = storage;
    }
    Ok(changed)
}

/// MS65 Iter004（T17/D20）：`update_field_in_chain` 的扩载返回——提交点调用
/// 位组装「提交页前置、删除页殿后」有序刷盘序列所需的全部页集。
///
/// - `commit_page`：更新落点页（就地形态 = 改写页；变长形态 = 新副本页；
///   行不存在的 no-op = `None`，既有 no-op 契约不变）。
/// - `delete_pages`：变长形态删除同名旧副本时实际改写的页（就地形态恒空）。
struct CatalogFieldUpdate {
    commit_page: Option<PageId>,
    delete_pages: Vec<PageId>,
}

/// Update the bytes of a row whose name matches `target_name`, using
/// `updater` to produce the new payload from the current bytes.
///
/// The write strategy follows the payload length:
///
/// - **Equal length** — overwrite the live slot in place
///   ([`SlottedPage::update_slot_in_place`]). Every fixed-width field update
///   takes this path (tail / root / ordinal root / column count): no page
///   space is consumed, no slot is allocated, and the write still lands on a
///   page whose data area is already exhausted.
/// - **Different length** — append the new copy at the chain tail, then delete
///   every same-name copy left on the chain, so exactly one copy (the new one)
///   remains when the call returns. Appending first keeps a failure
///   non-destructive. The two steps are not atomic; a crash between them leaves
///   two copies, which [`Catalog::scan_tables`] collapses deterministically.
///
/// No-op if the row does not exist (`Ok(None)`); on a write, returns the
/// page the updated bytes landed on (`Some`) — the in-place page for an
/// equal-length rewrite, the freshly-appended copy page otherwise. An
/// update that cannot be persisted never reports success.
///
/// MS65 Iter004（T17/D20）：提交点调用位走 [`update_field_in_chain_tracked`]
/// 取完整页集组装 D20 有序刷盘序列；本 wrapper 保留原签名，非提交点消费面
/// （恢复通道、RENAME 改写、窄化等）只取落点页、零适配改动。
async fn update_field_in_chain<F>(
    bp: &BufferPool,
    storage: &Arc<dyn AsyncStorage>,
    root: PageId,
    target_name: &str,
    updater: F,
) -> Result<Option<PageId>>
where
    F: Fn(&[u8]) -> Result<Option<Vec<u8>>>,
{
    Ok(update_field_in_chain_tracked(bp, storage, root, target_name, updater)
        .await?
        .commit_page)
}

/// [`update_field_in_chain`] 的扩载形态（T17/D20）：同时返回变长形态删除
/// 旧副本所改写的页，供提交点调用位把删除页殿后追加进有序刷盘序列。其余
/// 行为与 wrapper 逐字节一致（同一实现体）。
async fn update_field_in_chain_tracked<F>(
    bp: &BufferPool,
    storage: &Arc<dyn AsyncStorage>,
    root: PageId,
    target_name: &str,
    updater: F,
) -> Result<CatalogFieldUpdate>
where
    F: Fn(&[u8]) -> Result<Option<Vec<u8>>>,
{
    // Pass 1: locate the first same-name row and compute its new payload.
    let mut current = Some(root);
    let mut visited = std::collections::HashSet::new();
    let mut target: Option<(PageId, u16, usize, Vec<u8>)> = None;
    while let Some(page_id) = current {
        if !visited.insert(page_id.0) {
            break;
        }
        let (next, found) = bp
            .with_page_data(page_id, |data| -> Result<(u32, LocatedUpdate)> {
                let slotted = SlottedPageRef::new(data);
                check_catalog_page_slot_count(&slotted, page_id.0)?;
                let mut found = None;
                for i in 0..slotted.slot_count() {
                    let Some(slot) = slotted.get_slot(i) else {
                        continue;
                    };
                    let bytes = catalog_slot_payload(&slotted, page_id.0, i, &slot)?;
                    if matches_catalog_row_name(bytes, target_name) {
                        if let Some(new_bytes) = updater(bytes)? {
                            found = Some((slot.logical_id, bytes.len(), new_bytes));
                            break;
                        }
                    }
                }
                Ok((slotted.header().next_page_id, found))
            })
            .await?;
        if let Some((lid, old_len, new_bytes)) = found {
            target = Some((page_id, lid, old_len, new_bytes));
            break;
        }
        current = if next == 0 {
            None
        } else {
            Some(PageId(next as u64))
        };
    }

    // Row absent: existing no-op contract.
    let Some((page_id, lid, old_len, new_bytes)) = target else {
        return Ok(CatalogFieldUpdate {
            commit_page: None,
            delete_pages: Vec::new(),
        });
    };

    if new_bytes.len() == old_len {
        let guard = bp.get_page(page_id).await?;
        let updated: std::result::Result<(), PageWriteError> = guard.modify_page(|page| {
            let mut slotted = SlottedPage::new(page);
            slotted.update_slot_in_place(lid, &new_bytes)
        });
        match updated {
            Ok(()) => {}
            // 页损坏 ⇒ 点名该页的错误（**不得**被折叠成「表不存在」或无细节
            // 的泛化错误）。
            Err(
                e @ (PageWriteError::SlotCountExceedsCapacity { .. }
                | PageWriteError::SlotPayloadOutOfBounds { .. }),
            ) => {
                return Err(page_write_error_to_storage_error(page_id.0, e));
            }
            Err(e) => {
                return Err(StorageError::Internal(format!(
                    "catalog update of table '{target_name}' failed: {e}"
                )));
            }
        }
        return Ok(CatalogFieldUpdate {
            commit_page: Some(page_id),
            delete_pages: Vec::new(),
        });
    }

    let (new_page, new_lid) = append_to_chain(bp, storage, root, &new_bytes)
        .await
        .map_err(|e| {
            StorageError::Internal(format!(
                "catalog update of table '{target_name}' failed: {e}"
            ))
        })?;
    let delete_pages = delete_named_copies_except(bp, root, target_name, (new_page.0, new_lid))
        .await?;
    Ok(CatalogFieldUpdate {
        commit_page: Some(new_page),
        delete_pages,
    })
}

/// Delete every same-name row in the chain except the copy identified by
/// `keep (page_id, logical_id)`. Collect-then-delete per page keeps the delete
/// targets valid while the page is being mutated.
///
/// MS65 Iter004（T17/D20）：返回本次实际删除过同名副本的页（`to_delete` 非空
/// 的修改页，链序）——提交点调用位把这些页殿后追加进「提交页前置、删除页
/// 殿后」的有序刷盘序列；其余消费面忽略返回值即可。
async fn delete_named_copies_except(
    bp: &BufferPool,
    root: PageId,
    target_name: &str,
    keep: (u64, u16),
) -> Result<Vec<PageId>> {
    let mut modified: Vec<PageId> = Vec::new();
    let mut current = Some(root);
    let mut visited = std::collections::HashSet::new();
    while let Some(page_id) = current {
        if !visited.insert(page_id.0) {
            break;
        }
        let (next, to_delete) = bp
            .with_page_data(page_id, |data| -> Result<(u32, Vec<u16>)> {
                let slotted = SlottedPageRef::new(data);
                check_catalog_page_slot_count(&slotted, page_id.0)?;
                let mut del = Vec::new();
                for i in 0..slotted.slot_count() {
                    let Some(slot) = slotted.get_slot(i) else {
                        continue;
                    };
                    // Keep exactly the copy just appended — the stale copies
                    // sit before it in slot order and share its page whenever
                    // the row still had room to grow.
                    if page_id.0 == keep.0 && slot.logical_id == keep.1 {
                        continue;
                    }
                    let bytes = catalog_slot_payload(&slotted, page_id.0, i, &slot)?;
                    if matches_catalog_row_name(bytes, target_name) {
                        del.push(slot.logical_id);
                    }
                }
                Ok((slotted.header().next_page_id, del))
            })
            .await?;

        if !to_delete.is_empty() {
            let guard = bp.get_page(page_id).await?;
            let failed: Option<String> = guard.modify_page(|page| {
                let mut slotted = SlottedPage::new(page);
                for lid in &to_delete {
                    if let Err(e) = slotted.delete_slot_by_logical_id(*lid) {
                        return Some(format!("logical_id {lid}: {e}"));
                    }
                }
                None
            });
            if let Some(e) = failed {
                return Err(StorageError::Internal(format!(
                    "catalog update of table '{target_name}' failed to remove stale copy ({e})"
                )));
            }
            modified.push(page_id);
        }

        current = if next == 0 {
            None
        } else {
            Some(PageId(next as u64))
        };
    }
    Ok(modified)
}

/// Collapse same-name `__tables` rows, keeping the copy with the greatest
/// logical_id (an append always allocates a greater id) while preserving the
/// first-appearance order of the surviving names.
fn collapse_newest_same_name(rows: Vec<(u16, CatalogRow)>) -> Vec<CatalogRow> {
    let mut order: Vec<String> = Vec::new();
    let mut newest: std::collections::HashMap<String, (u16, CatalogRow)> =
        std::collections::HashMap::new();
    for (lid, row) in rows {
        let name = row.table_name.clone();
        match newest.get(&name) {
            Some((best_lid, _)) if *best_lid >= lid => {}
            Some(_) => {
                newest.insert(name, (lid, row));
            }
            None => {
                order.push(name.clone());
                newest.insert(name, (lid, row));
            }
        }
    }
    order
        .into_iter()
        .filter_map(|name| newest.remove(&name).map(|(_, row)| row))
        .collect()
}

// ---------------------------------------------------------------------------
// Row serialization
// ---------------------------------------------------------------------------

/// Layout: u16 name_len | name_bytes | u32 head | u32 idx_root |
///         u32 pk_index | u16 pk_col_len | pk_col_bytes |
///         u32 column_count | u32 tail
///         [ MS23 Iter001 appended: u32 unique_count | unique_count × u32 root ]
///         [ MS21 Iter002 appended: u32 sec_count |
///           sec_count × (u16 name_len | name | u32 col_index | u32 root) ]
///         [ MS21 Iter005 appended: u8 kind; kind=View carries
///           u16 sql_len | sql_bytes ]
///         [ trailing u8 explicit_primary_key: 1 written, 0 not; absent reads 0 ]
///         [ only when some secondary index has generation != 0 or extra
///           columns: u32 count | count × (u8 generation | u16 extra_count |
///           extra_count × u32 column). Otherwise the row ends at
///           explicit_primary_key. ]
///         [ MS63 Iter000 appended, only when checks is non-empty:
///           u32 count | count × (u16 name_len | name | u16 expr_len | expr) ]
///         [ MS61 trailing u8 auto_increment: 1 written, 0 not ]
///         [ MS66 Iter002 appended, only when unique_constraints is non-empty:
///           u32 count | count × (u32 root | u8 generation | u16 col_count |
///           col_count × u32 column) ]
///         [ MS65 Iter001 appended, only when foreign_keys is non-empty:
///           u32 count | count × (u16 name_len | name | u16 col_count |
///           col_count × u32 col | u16 parent_len | parent |
///           u16 pcol_count | pcol_count × u32 pcol | u8 on_delete |
///           u8 on_update) ]
pub(crate) fn serialize_catalog_row(row: &CatalogRow) -> Vec<u8> {
    let name_bytes = row.table_name.as_bytes();
    let pk_bytes = row.pk_column.as_bytes();
    let sec_bytes: usize = row
        .secondary_indexes
        .iter()
        .map(|e| 2 + e.name.len() + 4 + 4)
        .sum();
    let view_bytes = match (&row.kind, &row.view_sql) {
        (CatalogKind::View, Some(sql)) => 2 + sql.len(),
        _ => 0,
    };
    // MS63（D5）：约束节仅非空写出——无约束表字节面与旧版逐字节一致。
    let checks_bytes: usize = if row.checks.is_empty() {
        0
    } else {
        4 + row
            .checks
            .iter()
            .map(|c| 2 + c.name.len() + 2 + c.expr.len())
            .sum::<usize>()
    };
    // MS66（D5）：扩展唯一约束节仅非空写出，每项 4 + 1 + 2 + 4×col_count。
    let unique_constraints_bytes: usize = if row.unique_constraints.is_empty() {
        0
    } else {
        4 + row
            .unique_constraints
            .iter()
            .map(|c| 4 + 1 + 2 + 4 * c.columns.len())
            .sum::<usize>()
    };
    // MS65（D4）：FK 节仅非空写出，每项
    // 2+name+2+4×cols+2+parent+2+4×pcols+2（无 FK 表字节面与旧版逐字节一致）。
    let foreign_keys_bytes: usize = if row.foreign_keys.is_empty() {
        0
    } else {
        4 + row
            .foreign_keys
            .iter()
            .map(|fk| {
                2 + fk.name.len()
                    + 2
                    + 4 * fk.columns.len()
                    + 2
                    + fk.parent_table.len()
                    + 2
                    + 4 * fk.parent_columns.len()
                    + 2
            })
            .sum::<usize>()
    };
    let total = 2
        + name_bytes.len()
        + 4
        + 4
        + 4
        + 2
        + pk_bytes.len()
        + 4
        + 4
        + 4
        + 4 * row.unique_roots.len()
        + 4
        + sec_bytes
        + 1
        + view_bytes
        + 1
        + secondary_generation_tail_len(&row.secondary_indexes)
        + checks_bytes
        + usize::from(row.auto_increment)
        + unique_constraints_bytes
        + foreign_keys_bytes;
    let mut buf = Vec::with_capacity(total);
    buf.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
    buf.extend_from_slice(name_bytes);
    buf.extend_from_slice(&row.data_page_head.to_le_bytes());
    buf.extend_from_slice(&row.index_root_page_id.to_le_bytes());
    buf.extend_from_slice(&row.pk_index.to_le_bytes());
    buf.extend_from_slice(&(pk_bytes.len() as u16).to_le_bytes());
    buf.extend_from_slice(pk_bytes);
    buf.extend_from_slice(&row.column_count.to_le_bytes());
    buf.extend_from_slice(&row.data_page_tail.to_le_bytes());
    buf.extend_from_slice(&(row.unique_roots.len() as u32).to_le_bytes());
    for root in &row.unique_roots {
        buf.extend_from_slice(&root.to_le_bytes());
    }
    buf.extend_from_slice(&(row.secondary_indexes.len() as u32).to_le_bytes());
    for entry in &row.secondary_indexes {
        let idx_bytes = entry.name.as_bytes();
        buf.extend_from_slice(&(idx_bytes.len() as u16).to_le_bytes());
        buf.extend_from_slice(idx_bytes);
        buf.extend_from_slice(&entry.column_index.to_le_bytes());
        buf.extend_from_slice(&entry.root.to_le_bytes());
    }
    buf.push(match row.kind {
        CatalogKind::Table => ROW_KIND_TABLE,
        CatalogKind::View => ROW_KIND_VIEW,
    });
    if row.kind == CatalogKind::View {
        let sql_bytes = row.view_sql.as_deref().unwrap_or("").as_bytes();
        buf.extend_from_slice(&(sql_bytes.len() as u16).to_le_bytes());
        buf.extend_from_slice(sql_bytes);
    }
    buf.push(if row.explicit_primary_key { 1 } else { 0 });
    write_secondary_generation_tail(&mut buf, &row.secondary_indexes);
    // MS63（D5）：约束节在世代尾段之后、自增标记之前写出（仅非空）。
    if !row.checks.is_empty() {
        buf.extend_from_slice(&(row.checks.len() as u32).to_le_bytes());
        for check in &row.checks {
            let name_bytes = check.name.as_bytes();
            buf.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            buf.extend_from_slice(name_bytes);
            let expr_bytes = check.expr.as_bytes();
            buf.extend_from_slice(&(expr_bytes.len() as u16).to_le_bytes());
            buf.extend_from_slice(expr_bytes);
        }
    }
    // MS61 Iteration 001（T5-b）：自增标记在世代尾段之后行末写出——仅 true
    // 写字节（false 不写，非自增表字节面与旧版完全一致）。位置不能插在
    // explicit_primary_key 与世代尾段之间：旧行该位置是世代尾段 count 的
    // 低位，插入会误读。
    if row.auto_increment {
        buf.push(1);
    }
    // MS66（D5）：扩展唯一约束节在自增标记之后行末写出（仅非空）。
    if !row.unique_constraints.is_empty() {
        buf.extend_from_slice(&(row.unique_constraints.len() as u32).to_le_bytes());
        for constraint in &row.unique_constraints {
            buf.extend_from_slice(&constraint.root.to_le_bytes());
            buf.push(constraint.generation);
            buf.extend_from_slice(&(constraint.columns.len() as u16).to_le_bytes());
            for column in &constraint.columns {
                buf.extend_from_slice(&column.to_le_bytes());
            }
        }
    }
    // MS65（D4）：FK 节在扩展唯一约束节之后行末写出（仅非空——新末节）。
    // 布局：u16 name_len | name | u16 col_count | col_count × u32 col |
    //       u16 parent_len | parent | u16 pcol_count | pcol_count × u32 pcol |
    //       u8 on_delete | u8 on_update
    if !row.foreign_keys.is_empty() {
        buf.extend_from_slice(&(row.foreign_keys.len() as u32).to_le_bytes());
        for fk in &row.foreign_keys {
            let name_bytes = fk.name.as_bytes();
            buf.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            buf.extend_from_slice(name_bytes);
            buf.extend_from_slice(&(fk.columns.len() as u16).to_le_bytes());
            for column in &fk.columns {
                buf.extend_from_slice(&column.to_le_bytes());
            }
            let parent_bytes = fk.parent_table.as_bytes();
            buf.extend_from_slice(&(parent_bytes.len() as u16).to_le_bytes());
            buf.extend_from_slice(parent_bytes);
            buf.extend_from_slice(&(fk.parent_columns.len() as u16).to_le_bytes());
            for column in &fk.parent_columns {
                buf.extend_from_slice(&column.to_le_bytes());
            }
            buf.push(fk.on_delete.code());
            buf.push(fk.on_update.code());
        }
    }
    debug_assert_eq!(buf.len(), total);
    buf
}

fn secondary_generation_tail_len(indexes: &[CatalogSecondaryIndex]) -> usize {
    if !generation_tail_needed(indexes) {
        return 0;
    }
    4 + indexes
        .iter()
        .map(|entry| 1 + 2 + 4 * entry.extra_column_indexes.len())
        .sum::<usize>()
}

fn generation_tail_needed(indexes: &[CatalogSecondaryIndex]) -> bool {
    indexes
        .iter()
        .any(|entry| entry.generation != 0 || !entry.extra_column_indexes.is_empty())
}

fn write_secondary_generation_tail(buf: &mut Vec<u8>, indexes: &[CatalogSecondaryIndex]) {
    if !generation_tail_needed(indexes) {
        return;
    }
    buf.extend_from_slice(&(indexes.len() as u32).to_le_bytes());
    for entry in indexes {
        buf.push(entry.generation);
        buf.extend_from_slice(&(entry.extra_column_indexes.len() as u16).to_le_bytes());
        for column in &entry.extra_column_indexes {
            buf.extend_from_slice(&column.to_le_bytes());
        }
    }
}

/// 尾段缺失、`count` 与索引个数不符或条目被截断时保持调用方已填的世代 0，
/// 返回消费字节数 0。成功时返回完整消费的偏移——MS61 Iteration 001（T5-b）
/// 起调用方据此定位尾段之后剩余的字节（自增标记段）。
fn read_secondary_generation_tail(indexes: &mut [CatalogSecondaryIndex], tail: &[u8]) -> usize {
    if tail.len() < 4 {
        return 0;
    }
    let count = u32::from_le_bytes([tail[0], tail[1], tail[2], tail[3]]) as usize;
    if count != indexes.len() {
        return 0;
    }
    let mut off = 4usize;
    let mut parsed = Vec::with_capacity(count);
    for _ in 0..count {
        if tail.len() < off + 3 {
            return 0;
        }
        let generation = tail[off];
        let extra_count = u16::from_le_bytes([tail[off + 1], tail[off + 2]]) as usize;
        off += 3;
        if tail.len() < off + extra_count * 4 {
            return 0;
        }
        let mut extras = Vec::with_capacity(extra_count);
        for _ in 0..extra_count {
            extras.push(u32::from_le_bytes([
                tail[off],
                tail[off + 1],
                tail[off + 2],
                tail[off + 3],
            ]));
            off += 4;
        }
        parsed.push((generation, extras));
    }
    for (entry, (generation, extras)) in indexes.iter_mut().zip(parsed) {
        entry.generation = generation;
        entry.extra_column_indexes = extras;
    }
    off
}

/// MS63（D5）：约束节解析——`u32 count | count × (u16 name_len | name |
/// u16 expr_len | expr_bytes)`。任何条目越界或非法 UTF-8 即整节判失败
///（返回 `None`，调用方整节读空，不 reject 行）；成功返回（清单，消费
/// 字节数）。count 不预分配容量（不可信输入，`unique_roots` 读取同纪律）。
fn parse_check_section(data: &[u8]) -> Option<(Vec<StoredCheck>, usize)> {
    if data.len() < 4 {
        return None;
    }
    let count = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
    let mut off = 4usize;
    let mut parsed = Vec::new();
    for _ in 0..count {
        if data.len() < off + 2 {
            return None;
        }
        let name_len = u16::from_le_bytes([data[off], data[off + 1]]) as usize;
        off += 2;
        if data.len() < off + name_len + 2 {
            return None;
        }
        let name = std::str::from_utf8(&data[off..off + name_len])
            .ok()?
            .to_string();
        off += name_len;
        if data.len() < off + 2 {
            return None;
        }
        let expr_len = u16::from_le_bytes([data[off], data[off + 1]]) as usize;
        off += 2;
        if data.len() < off + expr_len {
            return None;
        }
        let expr = std::str::from_utf8(&data[off..off + expr_len])
            .ok()?
            .to_string();
        off += expr_len;
        parsed.push(StoredCheck { name, expr });
    }
    Some((parsed, off))
}

/// MS66 Iteration 002（D5）：扩展唯一约束节解析——`u32 count | count ×
/// (u32 root | u8 generation | u16 col_count | col_count × u32 column)`。
/// 返回 `(条目清单, 消费字节数)`；任一条目越界或任一列号 ≥ `column_count`
/// 返回 `None`（调用方整节读空/回退约束节判别——写者只写合法列号，文本
/// 字节冒充的条目几乎必然越界，判别据此闭合）。count 与 col_count 均不预
/// 分配容量（不可信输入，`unique_roots`/约束节读取同纪律）。
fn parse_unique_constraint_section(
    data: &[u8],
    column_count: u32,
) -> Option<(Vec<CatalogUniqueConstraint>, usize)> {
    if data.len() < 4 {
        return None;
    }
    let count = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
    let mut off = 4usize;
    let mut parsed = Vec::new();
    for _ in 0..count {
        if data.len() < off + 7 {
            return None;
        }
        let root = u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]);
        off += 4;
        let generation = data[off];
        off += 1;
        let col_count = u16::from_le_bytes([data[off], data[off + 1]]) as usize;
        off += 2;
        if data.len() < off + col_count * 4 {
            return None;
        }
        let mut columns = Vec::new();
        for _ in 0..col_count {
            let column = u32::from_le_bytes([
                data[off],
                data[off + 1],
                data[off + 2],
                data[off + 3],
            ]);
            if column >= column_count {
                return None;
            }
            columns.push(column);
            off += 4;
        }
        parsed.push(CatalogUniqueConstraint {
            root,
            generation,
            columns,
        });
    }
    Some((parsed, off))
}

/// MS65 Iteration 001（D4）：FK 节解析——`u32 count | count × (u16 name_len |
/// name | u16 col_count | col_count × u32 col | u16 parent_len | parent |
/// u16 pcol_count | pcol_count × u32 pcol | u8 on_delete | u8 on_update)`。
/// 返回 `(条目清单, 消费字节数)`；任一条目越界、文本非 UTF-8 或 action 编码
/// 越界返回 `None`（调用方整节读空）。count/col_count 均不预分配容量（不可信
/// 输入，`unique_roots`/扩展节读取同纪律）。父列号相对父表列清单，本行解析
/// 无父列数可用——范围守卫在 open 侧（越界 Internal 点名，ext 唯一节先例）。
fn parse_foreign_key_section(data: &[u8]) -> Option<(Vec<CatalogForeignKey>, usize)> {
    if data.len() < 4 {
        return None;
    }
    let count = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
    let mut off = 4usize;
    let mut parsed = Vec::new();
    for _ in 0..count {
        if data.len() < off + 2 {
            return None;
        }
        let name_len = u16::from_le_bytes([data[off], data[off + 1]]) as usize;
        off += 2;
        if data.len() < off + name_len {
            return None;
        }
        let name = std::str::from_utf8(&data[off..off + name_len])
            .ok()?
            .to_string();
        off += name_len;
        if data.len() < off + 2 {
            return None;
        }
        let col_count = u16::from_le_bytes([data[off], data[off + 1]]) as usize;
        off += 2;
        if data.len() < off + col_count * 4 {
            return None;
        }
        let mut columns = Vec::new();
        for _ in 0..col_count {
            columns.push(u32::from_le_bytes([
                data[off],
                data[off + 1],
                data[off + 2],
                data[off + 3],
            ]));
            off += 4;
        }
        if data.len() < off + 2 {
            return None;
        }
        let parent_len = u16::from_le_bytes([data[off], data[off + 1]]) as usize;
        off += 2;
        if data.len() < off + parent_len {
            return None;
        }
        let parent_table = std::str::from_utf8(&data[off..off + parent_len])
            .ok()?
            .to_string();
        off += parent_len;
        if data.len() < off + 2 {
            return None;
        }
        let pcol_count = u16::from_le_bytes([data[off], data[off + 1]]) as usize;
        off += 2;
        if data.len() < off + pcol_count * 4 {
            return None;
        }
        let mut parent_columns = Vec::new();
        for _ in 0..pcol_count {
            parent_columns.push(u32::from_le_bytes([
                data[off],
                data[off + 1],
                data[off + 2],
                data[off + 3],
            ]));
            off += 4;
        }
        if data.len() < off + 2 {
            return None;
        }
        let on_delete = StoredReferentialAction::from_code(data[off])?;
        let on_update = StoredReferentialAction::from_code(data[off + 1])?;
        off += 2;
        parsed.push(CatalogForeignKey {
            name,
            columns,
            parent_table,
            parent_columns,
            on_delete,
            on_update,
        });
    }
    Some((parsed, off))
}

/// MS65 Iteration 001（D4）：「[自增标记?][扩展唯一约束节?][FK 节?]」字段
/// 形态判别——写者按 checks → 自增 → 扩展节 → FK 节固定序追加，读取按同
/// 序从左向右匹配，每个成功形态都要求恰好耗尽（`unique_roots` 以来三代尾
/// 段的既有纪律）。返回 `(自增标记, 扩展节, FK 节)`；全形态不成立返回
/// `None`（调用方按约束节/缺省继续判别）。自增前缀候选 = 首字节恰为 1（与
/// 旧 MS66 判别同款「计数低位歧义由恰好耗尽校验消解」纪律）。
fn parse_ext_auto_fk_forms(
    data: &[u8],
    column_count: u32,
) -> Option<(bool, Vec<CatalogUniqueConstraint>, Vec<CatalogForeignKey>)> {
    // 自增前缀候选 = 首字节恰为 1 且总长 ≥ 5（标记 + 至少一个 4 字节小节
    // 头）；不满足时只试无前缀形态。候选序：无前缀在前（MS66 判别既有
    // 优先序——扩展节行不被「自增 + 扩展节」形态误认）。
    let mut candidate_bodies: [Option<(bool, &[u8])>; 2] = [Some((false, data)), None];
    if data.first() == Some(&1) && data.len() >= 5 {
        candidate_bodies[1] = Some((true, &data[1..]));
    }
    for candidate in candidate_bodies.into_iter().flatten() {
        let (auto, body) = candidate;
        if let Some((ext, consumed)) = parse_unique_constraint_section(body, column_count) {
            if consumed == body.len() {
                return Some((auto, ext, Vec::new()));
            }
            // 扩展节前缀 + FK 节恰好耗尽（写者固定序：扩展节之后只可能是
            // FK 节）。
            if let Some((fk, fk_consumed)) = parse_foreign_key_section(&body[consumed..]) {
                if consumed + fk_consumed == body.len() {
                    return Some((auto, ext, fk));
                }
            }
        }
        if let Some((fk, consumed)) = parse_foreign_key_section(body) {
            if consumed == body.len() {
                return Some((auto, Vec::new(), fk));
            }
        }
    }
    None
}

pub(crate) fn deserialize_catalog_row(data: &[u8]) -> Result<CatalogRow> {
    let mut p = 0usize;
    if data.len() < 2 {
        return Err(StorageError::Internal(
            "catalog row too short (name_len)".into(),
        ));
    }
    let name_len = u16::from_le_bytes([data[p], data[p + 1]]) as usize;
    p += 2;
    if data.len() < p + name_len {
        return Err(StorageError::Internal(
            "catalog row truncated (table_name)".into(),
        ));
    }
    let table_name = std::str::from_utf8(&data[p..p + name_len])
        .map_err(|e| StorageError::Internal(format!("invalid utf8 table_name: {e}")))?
        .to_string();
    p += name_len;
    if data.len() < p + 4 * 4 {
        return Err(StorageError::Internal(
            "catalog row truncated (u32s)".into(),
        ));
    }
    let data_page_head = u32::from_le_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]);
    p += 4;
    let index_root_page_id = u32::from_le_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]);
    p += 4;
    let pk_index = u32::from_le_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]);
    p += 4;
    if data.len() < p + 2 {
        return Err(StorageError::Internal(
            "catalog row truncated (pk_col_len)".into(),
        ));
    }
    let pk_len = u16::from_le_bytes([data[p], data[p + 1]]) as usize;
    p += 2;
    if data.len() < p + pk_len {
        return Err(StorageError::Internal(
            "catalog row truncated (pk_col)".into(),
        ));
    }
    let pk_column = std::str::from_utf8(&data[p..p + pk_len])
        .map_err(|e| StorageError::Internal(format!("invalid utf8 pk_column: {e}")))?
        .to_string();
    p += pk_len;
    if data.len() < p + 8 {
        return Err(StorageError::Internal(
            "catalog row truncated (count/tail)".into(),
        ));
    }
    let column_count = u32::from_le_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]);
    p += 4;
    let data_page_tail = u32::from_le_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]);
    // MS23 Iter001 (D4) compat read: the trailing unique-roots section
    // (`u32 count | count × u32 roots`) is optional. A legacy row ends at
    // `tail` — an absent or incomplete trailing section deserializes as an
    // empty `unique_roots` (behavior = no unique indexes). Same shape as the
    // 24B checkpoint-site three-branch compat read (MS17-T02).
    let mut unique_roots = Vec::new();
    let rest = &data[p + 4..];
    let mut unique_consumed = 0usize;
    if rest.len() >= 4 {
        let count = u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
        if rest.len() >= 4 + count * 4 {
            for i in 0..count {
                let off = 4 + i * 4;
                unique_roots.push(u32::from_le_bytes([
                    rest[off],
                    rest[off + 1],
                    rest[off + 2],
                    rest[off + 3],
                ]));
            }
            unique_consumed = 4 + count * 4;
        }
    }
    // MS21 Iter002 (D4) compat read: the secondary-index section
    // (`u32 sec_count | N × (u16 name_len | name | u32 col_index | u32 root)`)
    // follows the unique-roots section. A row written before MS21 (or an
    // incomplete trailing section) deserializes as empty — behavior = no
    // secondary indexes.
    let mut secondary_indexes = Vec::new();
    let sec_rest = &rest[unique_consumed..];
    let mut sec_consumed = 0usize;
    if sec_rest.len() >= 4 {
        let sec_count =
            u32::from_le_bytes([sec_rest[0], sec_rest[1], sec_rest[2], sec_rest[3]]) as usize;
        let mut off = 4usize;
        let mut ok = true;
        for _ in 0..sec_count {
            if sec_rest.len() < off + 2 {
                ok = false;
                break;
            }
            let idx_len = u16::from_le_bytes([sec_rest[off], sec_rest[off + 1]]) as usize;
            off += 2;
            if sec_rest.len() < off + idx_len + 8 {
                ok = false;
                break;
            }
            let idx_name = match std::str::from_utf8(&sec_rest[off..off + idx_len]) {
                Ok(s) => s.to_string(),
                Err(_) => {
                    ok = false;
                    break;
                }
            };
            off += idx_len;
            let col_index = u32::from_le_bytes([
                sec_rest[off],
                sec_rest[off + 1],
                sec_rest[off + 2],
                sec_rest[off + 3],
            ]);
            off += 4;
            let root = u32::from_le_bytes([
                sec_rest[off],
                sec_rest[off + 1],
                sec_rest[off + 2],
                sec_rest[off + 3],
            ]);
            off += 4;
            secondary_indexes.push(CatalogSecondaryIndex {
                name: idx_name,
                column_index: col_index,
                root,
                generation: 0,
                extra_column_indexes: Vec::new(),
            });
        }
        if !ok {
            secondary_indexes.clear();
        } else {
            sec_consumed = off;
        }
    }
    // Kind byte, then view SQL when kind is View. After both are consumed,
    // one trailing u8 is explicit_primary_key (1 true, 0 false). A missing
    // byte reads as false and does not reject the row. An incomplete kind
    // section still reads as Table with no SQL.
    let kind_rest = &sec_rest[sec_consumed..];
    let (kind, view_sql, kind_consumed) = match kind_rest.first().copied() {
        Some(ROW_KIND_VIEW) => {
            if kind_rest.len() >= 3 {
                let sql_len = u16::from_le_bytes([kind_rest[1], kind_rest[2]]) as usize;
                if kind_rest.len() >= 3 + sql_len {
                    match std::str::from_utf8(&kind_rest[3..3 + sql_len]) {
                        Ok(s) => (CatalogKind::View, Some(s.to_string()), 3 + sql_len),
                        Err(_) => (CatalogKind::Table, None, 0usize),
                    }
                } else {
                    (CatalogKind::Table, None, 0usize)
                }
            } else {
                (CatalogKind::Table, None, 0usize)
            }
        }
        Some(ROW_KIND_TABLE) => (CatalogKind::Table, None, 1usize),
        _ => (CatalogKind::Table, None, 0usize),
    };
    let explicit_primary_key = if kind_consumed > 0 {
        matches!(kind_rest.get(kind_consumed).copied(), Some(1))
    } else {
        false
    };
    // MS61 Iteration 001（T5-b）/ MS63（D5）/ MS66 Iter002（D5）/ MS65
    // Iter001（D4）：读取顺序 = kind → explicit_primary_key（既有）→ 世代尾段
    // （既有推断逻辑，返回消费偏移）→ 剩余 ≥4 字节的判别（优先序保护新末
    // 节）：先按「[自增标记?][扩展唯一约束节?][FK 节?]」形态判别（`parse_
    // ext_auto_fk_forms`，各成功形态恰好耗尽——扩展节行不被约束节的贪婪
    // 解析吞掉，FK 节行不被前序形态吞掉），不成立再按约束节解析（条目解析
    // 失败整节读空、不读自增——R11/S13 兼容语义）；约束节解析成功后剩余
    // 字节读为「自增标记 + 扩展节 + FK 节」（同一形态判别入口）；恰 1 字节
    // → 旧自增标记（旧行）；仍失败或剩余 2–3 字节 → 皆读空/false（损坏不
    // reject 行）。各写者形态互不歧义：旧行尾段至多 1 字节；非空扩展节至少
    // 4 + n×11 字节；约束节/FK 节条目含文本长度字段，与扩展节的全量程小
    // 整数条目形态在实际数据面上不相交。
    let mut auto_increment = false;
    let mut checks: Vec<StoredCheck> = Vec::new();
    let mut unique_constraints: Vec<CatalogUniqueConstraint> = Vec::new();
    let mut foreign_keys: Vec<CatalogForeignKey> = Vec::new();
    if kind_consumed > 0 {
        let tail_start = kind_consumed + 1;
        if kind_rest.len() > tail_start {
            let tail_rest = &kind_rest[tail_start..];
            let consumed = read_secondary_generation_tail(&mut secondary_indexes, tail_rest);
            let after_tail = &tail_rest[consumed..];
            if after_tail.len() >= 4 {
                if let Some((auto, ext, fk)) = parse_ext_auto_fk_forms(after_tail, column_count) {
                    auto_increment = auto;
                    unique_constraints = ext;
                    foreign_keys = fk;
                } else if let Some((parsed, section_consumed)) = parse_check_section(after_tail) {
                    checks = parsed;
                    let rest = &after_tail[section_consumed..];
                    if rest.len() == 1 {
                        auto_increment = rest[0] == 1;
                    } else if rest.len() >= 4 {
                        // 自增标记 + 扩展节 + FK 节（写者固定序的余下全形态）。
                        if let Some((auto, ext, fk)) =
                            parse_ext_auto_fk_forms(rest, column_count)
                        {
                            auto_increment = auto;
                            unique_constraints = ext;
                            foreign_keys = fk;
                        }
                    }
                    // 剩余 2–3 字节 / 解析失败：扩展节、FK 节与自增标记皆
                    // 缺省（不 reject 行）。
                }
                // 两级判别都不成立：截断/损坏——整节读空、自增标记不读（不
                // reject 行）。
            } else if after_tail.len() == 1 {
                auto_increment = after_tail[0] == 1;
            }
        }
    }
    Ok(CatalogRow {
        table_name,
        data_page_head,
        index_root_page_id,
        pk_index,
        pk_column,
        column_count,
        data_page_tail,
        unique_roots,
        secondary_indexes,
        kind,
        view_sql,
        explicit_primary_key,
        auto_increment,
        checks,
        unique_constraints,
        foreign_keys,
    })
}

pub(crate) fn matches_catalog_row_name(data: &[u8], name: &str) -> bool {
    if data.len() < 2 {
        return false;
    }
    let name_len = u16::from_le_bytes([data[0], data[1]]) as usize;
    if data.len() < 2 + name_len {
        return false;
    }
    &data[2..2 + name_len] == name.as_bytes()
}

/// Layout: u16 table_name_len | table_name_bytes | u32 column_index |
///         u16 column_name_len | column_name_bytes | u8 col_type_tag |
///         (optional u16 string_max_len) | u8 not_null | u8 unique
///         [ MS24 Iter000 appended when a DEFAULT is declared:
///           u8 has_default=1 | u8 value_tag (tuple TAG_* domain) | payload ]
pub(crate) fn serialize_catalog_column_row(row: &CatalogColumnRow) -> Vec<u8> {
    let table_name_bytes = row.table_name.as_bytes();
    let column_name_bytes = row.column_name.as_bytes();
    enum Extra {
        None,
        StrLen(u16),
        Decimal(u8, u8),
    }
    let (col_tag, extra) = match row.column_type {
        ColumnType::Int => (COL_TAG_INT, Extra::None),
        ColumnType::Float => (COL_TAG_FLOAT, Extra::None),
        ColumnType::Bool => (COL_TAG_BOOL, Extra::None),
        ColumnType::Date => (COL_TAG_DATE, Extra::None),
        ColumnType::Timestamp => (COL_TAG_TIMESTAMP, Extra::None),
        ColumnType::String(max_len) => (COL_TAG_STRING, Extra::StrLen(max_len)),
        ColumnType::Decimal { precision, scale } => {
            (COL_TAG_DECIMAL, Extra::Decimal(precision, scale))
        }
        ColumnType::Blob => (COL_TAG_BLOB, Extra::None),
    };
    let mut buf = Vec::new();
    buf.extend_from_slice(&(table_name_bytes.len() as u16).to_le_bytes());
    buf.extend_from_slice(table_name_bytes);
    buf.extend_from_slice(&row.column_index.to_le_bytes());
    buf.extend_from_slice(&(column_name_bytes.len() as u16).to_le_bytes());
    buf.extend_from_slice(column_name_bytes);
    buf.push(col_tag);
    match extra {
        Extra::None => {}
        Extra::StrLen(max_len) => buf.extend_from_slice(&max_len.to_le_bytes()),
        Extra::Decimal(precision, scale) => {
            buf.push(precision);
            buf.push(scale);
        }
    }
    buf.push(if row.not_null { 1 } else { 0 });
    buf.push(if row.unique { 1 } else { 0 });
    // MS24 Iter000 (D1): the DEFAULT tail section is appended only when a
    // default is declared, so rows without one stay byte-identical to the
    // legacy layout. Payload widths mirror the tuple format (Int i64 LE /
    // Float f64 LE / Bool 1B / Date i32 LE / Timestamp i64 LE / String
    // u16-len + bytes / Null none).
    if let Some(value) = &row.default_value {
        buf.push(1);
        match value {
            crate::executor::Value::Int(n) => {
                buf.push(TAG_INT);
                buf.extend_from_slice(&n.to_le_bytes());
            }
            crate::executor::Value::String(s) => {
                // MS27 Iter001 (T12/D11): >65535B literals switch to the tuple
                // format's long-string tag (`[0x08][u32 len]`) — the legacy
                // `u16` prefix silently wrapped above 65535. Byte layout at
                // ≤65535 is untouched (existing files open with zero migration).
                if s.len() > u16::MAX as usize {
                    buf.push(TAG_LONG_STRING);
                    buf.extend_from_slice(&(s.len() as u32).to_le_bytes());
                } else {
                    buf.push(TAG_STRING);
                    buf.extend_from_slice(&(s.len() as u16).to_le_bytes());
                }
                buf.extend_from_slice(s.as_bytes());
            }
            crate::executor::Value::Null => {
                buf.push(TAG_NULL);
            }
            crate::executor::Value::Float(f) => {
                buf.push(TAG_FLOAT);
                buf.extend_from_slice(&f.to_le_bytes());
            }
            crate::executor::Value::Bool(b) => {
                buf.push(TAG_BOOL);
                buf.push(if *b { 1 } else { 0 });
            }
            crate::executor::Value::Date(d) => {
                buf.push(TAG_DATE);
                buf.extend_from_slice(&d.to_le_bytes());
            }
            crate::executor::Value::Timestamp(t) => {
                buf.push(TAG_TIMESTAMP);
                buf.extend_from_slice(&t.to_le_bytes());
            }
            crate::executor::Value::Decimal(bytes) => {
                buf.push(TAG_DECIMAL);
                buf.extend_from_slice(bytes);
            }
            crate::executor::Value::Blob(bytes) => {
                if bytes.len() > u16::MAX as usize {
                    buf.push(TAG_LONG_BLOB);
                    buf.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
                } else {
                    buf.push(TAG_BLOB);
                    buf.extend_from_slice(&(bytes.len() as u16).to_le_bytes());
                }
                buf.extend_from_slice(bytes);
            }
        }
    }
    buf
}

/// change 2026-10-13 T3 (design D6): plan-time capacity probe for a catalog
/// column row. Serializes the row and attempts the same slot placement
/// `append_to_chain` performs on a freshly-initialized empty chain page. A
/// row that cannot fit an empty page can never be appended, so the planner
/// rejects it (named, zero side effects) instead of failing mid-CREATE with
/// "Page full" after a half-built table. The threshold is derived from the
/// real page format — no hardcoded byte constant.
pub(crate) fn catalog_column_row_fits(row: &CatalogColumnRow) -> bool {
    let payload = serialize_catalog_column_row(row);
    let mut page = Page::new(PageId(0));
    let _ = SlottedPage::init(&mut page, 0x03);
    let mut slotted = SlottedPage::new(&mut page);
    slotted.add_slot(&payload).is_ok()
}

pub(crate) fn deserialize_catalog_column_row(data: &[u8]) -> Result<CatalogColumnRow> {
    let mut p = 0usize;
    if data.len() < 2 {
        return Err(StorageError::Internal(
            "catalog column row too short (table_name_len)".into(),
        ));
    }
    let tn_len = u16::from_le_bytes([data[p], data[p + 1]]) as usize;
    p += 2;
    if data.len() < p + tn_len {
        return Err(StorageError::Internal(
            "catalog column row truncated (table_name)".into(),
        ));
    }
    let table_name = std::str::from_utf8(&data[p..p + tn_len])
        .map_err(|e| StorageError::Internal(format!("invalid utf8 table_name: {e}")))?
        .to_string();
    p += tn_len;
    if data.len() < p + 4 {
        return Err(StorageError::Internal(
            "catalog column row truncated (column_index)".into(),
        ));
    }
    let column_index = u32::from_le_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]);
    p += 4;
    if data.len() < p + 2 {
        return Err(StorageError::Internal(
            "catalog column row truncated (column_name_len)".into(),
        ));
    }
    let cn_len = u16::from_le_bytes([data[p], data[p + 1]]) as usize;
    p += 2;
    if data.len() < p + cn_len {
        return Err(StorageError::Internal(
            "catalog column row truncated (column_name)".into(),
        ));
    }
    let column_name = std::str::from_utf8(&data[p..p + cn_len])
        .map_err(|e| StorageError::Internal(format!("invalid utf8 column_name: {e}")))?
        .to_string();
    p += cn_len;
    if data.len() < p + 1 {
        return Err(StorageError::Internal(
            "catalog column row truncated (tag)".into(),
        ));
    }
    let tag = data[p];
    p += 1;
    let column_type = match tag {
        COL_TAG_INT => ColumnType::Int,
        COL_TAG_FLOAT => ColumnType::Float,
        COL_TAG_BOOL => ColumnType::Bool,
        COL_TAG_DATE => ColumnType::Date,
        COL_TAG_TIMESTAMP => ColumnType::Timestamp,
        COL_TAG_DECIMAL => {
            if data.len() < p + 2 {
                return Err(StorageError::Internal(
                    "catalog column row truncated (decimal precision)".into(),
                ));
            }
            let precision = data[p];
            let scale = data[p + 1];
            p += 2;
            ColumnType::Decimal { precision, scale }
        }
        COL_TAG_BLOB => ColumnType::Blob,
        COL_TAG_STRING => {
            if data.len() < p + 2 {
                return Err(StorageError::Internal(
                    "catalog column row truncated (string max_len)".into(),
                ));
            }
            let max_len = u16::from_le_bytes([data[p], data[p + 1]]);
            p += 2;
            ColumnType::String(max_len)
        }
        other => {
            return Err(StorageError::Internal(format!(
                "unknown column type tag {other:#x}"
            )))
        }
    };
    if data.len() < p + 2 {
        return Err(StorageError::Internal(
            "catalog column row truncated (flags)".into(),
        ));
    }
    let not_null = data[p] != 0;
    let unique = data[p + 1] != 0;
    p += 2;
    // MS24 Iter000 (D1) compat read: the trailing DEFAULT section
    // (`u8 has_default | [tag | payload]`) is optional. A legacy row (or a
    // `has_default = 0` block) reads as `None` — same shape as the unique-
    // roots tail read and the 24B checkpoint-site compat read.
    let mut default_value = None;
    if p < data.len() {
        let has_default = data[p];
        p += 1;
        if has_default == 1 {
            if data.len() < p + 1 {
                return Err(StorageError::Internal(
                    "catalog column row truncated (default tag)".into(),
                ));
            }
            let tag = data[p];
            p += 1;
            let read_i64 = |data: &[u8], p: usize| -> Result<i64> {
                if data.len() < p + 8 {
                    return Err(StorageError::Internal(
                        "catalog column row truncated (default payload)".into(),
                    ));
                }
                Ok(i64::from_le_bytes([
                    data[p],
                    data[p + 1],
                    data[p + 2],
                    data[p + 3],
                    data[p + 4],
                    data[p + 5],
                    data[p + 6],
                    data[p + 7],
                ]))
            };
            default_value = Some(match tag {
                TAG_INT => crate::executor::Value::Int(read_i64(data, p)?),
                TAG_STRING => {
                    if data.len() < p + 2 {
                        return Err(StorageError::Internal(
                            "catalog column row truncated (default payload)".into(),
                        ));
                    }
                    let len = u16::from_le_bytes([data[p], data[p + 1]]) as usize;
                    p += 2;
                    if data.len() < p + len {
                        return Err(StorageError::Internal(
                            "catalog column row truncated (default payload)".into(),
                        ));
                    }
                    let s = std::str::from_utf8(&data[p..p + len])
                        .map_err(|e| {
                            StorageError::Internal(format!("invalid utf8 default value: {e}"))
                        })?
                        .to_string();
                    crate::executor::Value::String(s)
                }
                TAG_LONG_STRING => {
                    // MS27 Iter001 (T12/D11): long-string arm mirroring the
                    // tuple format's 0x08 representation — truncated payloads
                    // and invalid UTF-8 are named errors, never silent cuts.
                    if data.len() < p + 4 {
                        return Err(StorageError::Internal(
                            "catalog column row truncated (default payload)".into(),
                        ));
                    }
                    let len = u32::from_le_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]])
                        as usize;
                    p += 4;
                    if data.len() < p + len {
                        return Err(StorageError::Internal(
                            "catalog column row truncated (default payload)".into(),
                        ));
                    }
                    let s = std::str::from_utf8(&data[p..p + len])
                        .map_err(|e| {
                            StorageError::Internal(format!("invalid utf8 default value: {e}"))
                        })?
                        .to_string();
                    crate::executor::Value::String(s)
                }
                TAG_NULL => crate::executor::Value::Null,
                TAG_FLOAT => {
                    crate::executor::Value::Float(f64::from_bits(read_i64(data, p)? as u64))
                }
                TAG_BOOL => {
                    if data.len() < p + 1 {
                        return Err(StorageError::Internal(
                            "catalog column row truncated (default payload)".into(),
                        ));
                    }
                    crate::executor::Value::Bool(data[p] != 0)
                }
                TAG_DATE => {
                    if data.len() < p + 4 {
                        return Err(StorageError::Internal(
                            "catalog column row truncated (default payload)".into(),
                        ));
                    }
                    crate::executor::Value::Date(i32::from_le_bytes([
                        data[p],
                        data[p + 1],
                        data[p + 2],
                        data[p + 3],
                    ]))
                }
                TAG_TIMESTAMP => crate::executor::Value::Timestamp(read_i64(data, p)?),
                TAG_DECIMAL => {
                    if data.len() < p + 17 {
                        return Err(StorageError::Internal(
                            "catalog column row truncated (default payload)".into(),
                        ));
                    }
                    let mut packed = [0u8; 17];
                    packed.copy_from_slice(&data[p..p + 17]);
                    crate::executor::Value::Decimal(packed)
                }
                TAG_BLOB => {
                    if data.len() < p + 2 {
                        return Err(StorageError::Internal(
                            "catalog column row truncated (default payload)".into(),
                        ));
                    }
                    let len = u16::from_le_bytes([data[p], data[p + 1]]) as usize;
                    p += 2;
                    if data.len() < p + len {
                        return Err(StorageError::Internal(
                            "catalog column row truncated (default payload)".into(),
                        ));
                    }
                    crate::executor::Value::Blob(data[p..p + len].to_vec())
                }
                TAG_LONG_BLOB => {
                    if data.len() < p + 4 {
                        return Err(StorageError::Internal(
                            "catalog column row truncated (default payload)".into(),
                        ));
                    }
                    let len = u32::from_le_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]])
                        as usize;
                    p += 4;
                    if data.len() < p + len {
                        return Err(StorageError::Internal(
                            "catalog column row truncated (default payload)".into(),
                        ));
                    }
                    crate::executor::Value::Blob(data[p..p + len].to_vec())
                }
                other => {
                    return Err(StorageError::Internal(format!(
                        "unknown default value tag {other:#x}"
                    )))
                }
            });
        }
    }
    Ok(CatalogColumnRow {
        table_name,
        column_index,
        column_name,
        column_type,
        not_null,
        unique,
        default_value,
    })
}

pub(crate) fn matches_catalog_column_row_table_name(data: &[u8], name: &str) -> bool {
    if data.len() < 2 {
        return false;
    }
    let tn_len = u16::from_le_bytes([data[0], data[1]]) as usize;
    if data.len() < 2 + tn_len {
        return false;
    }
    &data[2..2 + tn_len] == name.as_bytes()
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

impl Catalog {
    /// DROP COLUMN 的 `__columns` 链改写——**幂等化**本体（D2 落实，
    /// fix-batch-call-arg-and-drop-rewrite Iter001）。
    ///
    /// 删除目标 = 「`column_index` == `removed_index` 且（携带名时）列名 ==
    /// 携带名」的行：携带名（V2 意图）时按名过滤，重跑对任意部分中间态
    /// （双副本残留/序号有洞/跨页部分平移）收敛同一终态。幸存行按列名去重
    /// 保**序号最小**副本，再按现行序号排序规范连续化 0..n-1；字节已符合
    /// 目标的行跳过写。返回收敛列定义（归一化后的 [`CatalogColumnRow`] 集，
    /// 按最终序号升序）——发布层以其行数作收敛门判数、以其定义推导活布局。
    ///
    /// `removed_column_name == None`（v1 历史意图，无名载荷）走 fallback
    /// （D5）：干净态按位定位删除（见下），其余一切状态只去重 + 规范重排
    /// （不删行）。
    ///
    /// 页内改写沿用既有形态：同页 add 新副本（按新序号升序）+ delete 旧副本
    /// ——`column_index` 定宽，替换等长字节。干净态单次执行的落盘字节与旧
    /// 实现逐字节一致（S2.1：删同一行、平移同批行、序号未变的行不触页）。
    pub async fn rewrite_column_rows_drop(
        &self,
        table: &str,
        removed_index: u32,
        removed_column_name: Option<&str>,
    ) -> Result<Vec<CatalogColumnRow>> {
        let _guard = self.lock.lock().await;

        // 单遍收集：该表的全部列行（页、logical_id、解析结果）。解析失败
        // 诚实报错——读侧（`scan_columns`）对同一字节同样报错，不静默跳过。
        let mut rows: Vec<(PageId, u16, CatalogColumnRow)> = Vec::new();
        let mut current = Some(PageId(COLUMNS_PAGE_ID));
        let mut visited = std::collections::HashSet::new();
        while let Some(page_id) = current {
            if !visited.insert(page_id.0) {
                break;
            }
            let found: Vec<(u16, CatalogColumnRow)> = self
                .buffer_pool
                .with_page_data(page_id, |data| -> Result<Vec<(u16, CatalogColumnRow)>> {
                    let slotted = SlottedPageRef::new(data);
                    check_catalog_page_slot_count(&slotted, page_id.0)?;
                    let mut out = Vec::new();
                    for i in 0..slotted.slot_count() {
                        let Some(slot) = slotted.get_slot(i) else {
                            continue;
                        };
                        let bytes = catalog_slot_payload(&slotted, page_id.0, i, &slot)?;
                        let row = deserialize_catalog_column_row(bytes)?;
                        if row.table_name == table {
                            out.push((slot.logical_id, row));
                        }
                    }
                    Ok(out)
                })
                .await?;
            for (lid, row) in found {
                rows.push((page_id, lid, row));
            }
            let next = self
                .buffer_pool
                .with_page_data(page_id, |data| -> Result<u32> {
                    let slotted = SlottedPageRef::new(data);
                    Ok(slotted.header().next_page_id)
                })
                .await?;
            current = if next == 0 {
                None
            } else {
                Some(PageId(next as u64))
            };
        }

        // v1 fallback 臂（D5）：无名载荷 + 干净态（该表列行序号恰 0..n-1
        // 连续且 removed_index < n）⇒ 序位行即被删列、按位定位删除；其余
        // 一切状态不删行，只规范化。
        let positional_delete = removed_column_name.is_none()
            && rows_are_clean_for_positional_delete(&rows, removed_index);

        // 删除集合 = 目标行（序号一致且（携带名一致，或无名干净态按位））
        // ∪ 去重输家（同名列保序号最小副本）。
        let mut to_delete: std::collections::HashSet<(u64, u16)> =
            std::collections::HashSet::new();
        for (page_id, lid, row) in &rows {
            let is_target = row.column_index == removed_index
                && match removed_column_name {
                    Some(name) => row.column_name == name,
                    None => positional_delete,
                };
            if is_target {
                to_delete.insert((page_id.0, *lid));
            }
        }
        let survivors: Vec<&(PageId, u16, CatalogColumnRow)> = rows
            .iter()
            .filter(|(page_id, lid, _)| !to_delete.contains(&(page_id.0, *lid)))
            .collect();
        let mut min_index_by_name: std::collections::HashMap<&str, u32> =
            std::collections::HashMap::new();
        for (_, _, row) in &survivors {
            let entry = min_index_by_name.entry(row.column_name.as_str());
            entry
                .and_modify(|current| *current = (*current).min(row.column_index))
                .or_insert(row.column_index);
        }
        let mut dedup_losers: Vec<(u64, u16)> = Vec::new();
        for (page_id, lid, row) in &survivors {
            if min_index_by_name.get(row.column_name.as_str()).copied()
                != Some(row.column_index)
            {
                dedup_losers.push((page_id.0, *lid));
            }
        }
        for loser in dedup_losers {
            to_delete.insert(loser);
        }

        // 规范化终态：幸存行按现行序号排序（同序号按列名定序），序号规范
        // 连续化 0..n-1。
        let mut final_rows: Vec<(PageId, u16, CatalogColumnRow)> = rows
            .iter()
            .filter(|(page_id, lid, _)| !to_delete.contains(&(page_id.0, *lid)))
            .cloned()
            .collect();
        final_rows.sort_by(|a, b| {
            (a.2.column_index, a.2.column_name.as_str()).cmp(&(
                b.2.column_index,
                b.2.column_name.as_str(),
            ))
        });
        let mut converged: Vec<CatalogColumnRow> = Vec::with_capacity(final_rows.len());
        for (position, (_, _, row)) in final_rows.iter().enumerate() {
            let mut normalized = row.clone();
            normalized.column_index = position as u32;
            converged.push(normalized);
        }

        // 页面执行计划（链序）：第一步删除目标行与去重输家（对齐旧实现
        // Pass 1 的整链删除序）；第二步逐页 add 需改序号的行的新副本（按
        // 新序号升序）+ delete 旧副本——序号已符合目标的行跳过写（S2.1：
        // 干净态下被删列之前的行不触页）。
        let mut deletes_by_page: Vec<(PageId, Vec<u16>)> = Vec::new();
        for (page_id, lid, _) in rows.iter().filter(|(p, l, _)| to_delete.contains(&(p.0, *l))) {
            match deletes_by_page.iter_mut().find(|(p, _)| p == page_id) {
                Some((_, lids)) => lids.push(*lid),
                None => deletes_by_page.push((*page_id, vec![*lid])),
            }
        }
        // 需要改写序号的行（新序号 ≠ 现行序号），按页分组、页内按新序号
        // 升序——对齐旧实现 Pass 2 的页内操作序。
        let mut rewrites_by_page: Vec<(PageId, Vec<(u16, Vec<u8>)>)> = Vec::new();
        for (position, (page_id, lid, row)) in final_rows.iter().enumerate() {
            if row.column_index == position as u32 {
                continue;
            }
            let mut normalized = row.clone();
            normalized.column_index = position as u32;
            let bytes = serialize_catalog_column_row(&normalized);
            match rewrites_by_page.iter_mut().find(|(p, _)| p == page_id) {
                Some((_, entries)) => entries.push((*lid, bytes)),
                None => rewrites_by_page.push((*page_id, vec![(*lid, bytes)])),
            }
        }
        for entries in rewrites_by_page.iter_mut() {
            entries.1.sort_by_key(|(lid, bytes)| {
                (column_row_index(bytes), *lid)
            });
        }

        // 第一步：删除（目标行 + 去重输家）。
        for (page_id, lids) in deletes_by_page {
            let guard = self.buffer_pool.get_page(page_id).await?;
            guard.modify_page(|page| {
                let mut slotted = SlottedPage::new(page);
                for lid in &lids {
                    let _ = slotted.delete_slot_by_logical_id(*lid);
                }
            });
        }
        // 第二步：序号改写（同页 add 新副本 + delete 旧副本）。
        for (page_id, entries) in rewrites_by_page {
            let guard = self.buffer_pool.get_page(page_id).await?;
            let add_error: Option<String> = guard.modify_page(|page| {
                let mut slotted = SlottedPage::new(page);
                for (_lid, new_bytes) in &entries {
                    if let Err(e) = slotted.add_slot(new_bytes) {
                        return Some(format!("add_slot failed: {e}"));
                    }
                }
                for (lid, _) in &entries {
                    let _ = slotted.delete_slot_by_logical_id(*lid);
                }
                None
            });
            if let Some(e) = add_error {
                let _ = self.storage;
                return Err(StorageError::Internal(format!(
                    "rewrite_column_rows_drop: {e}"
                )));
            }
        }
        Ok(converged)
    }
}

/// v1 fallback 的干净态判定：该表列行序号恰为 0..n-1 连续且 `removed_index`
/// 落在行集内——此时序位行即被删列，按位定位删除安全；其余一切状态（有洞/
/// 有双副本/序号越界）不满足，按位删除会误删（无名不可分辨），只规范化。
fn rows_are_clean_for_positional_delete(
    rows: &[(PageId, u16, CatalogColumnRow)],
    removed_index: u32,
) -> bool {
    let mut indexes: Vec<u32> = rows.iter().map(|(_, _, row)| row.column_index).collect();
    indexes.sort_unstable();
    indexes.iter().enumerate().all(|(position, index)| position as u32 == *index)
        && (removed_index as usize) < indexes.len()
}

/// MS21 Iter003 (T3-c): whether the bytes encode a `__columns` row of the
/// given table (first field is the table name — same prefix layout as
/// `__tables` rows).
fn matches_column_row_of_table(data: &[u8], table: &str) -> bool {
    matches_catalog_row_name(data, table)
}

/// MS21 Iter003 (T3-c): the `column_index` (u32 LE after the table-name
/// field) of a `__columns` row.
fn column_row_index(data: &[u8]) -> u32 {
    let name_len = u16::from_le_bytes([data[0], data[1]]) as usize;
    let after = 2 + name_len;
    if data.len() < after + 4 {
        return u32::MAX; // malformed: never matches a shift target
    }
    u32::from_le_bytes([
        data[after],
        data[after + 1],
        data[after + 2],
        data[after + 3],
    ])
}

/// MS21 Iter003 (T3-c): whether the bytes encode a `__columns` row with the
/// given `column_index`.
fn matches_column_row_index(data: &[u8], column_index: u32) -> bool {
    column_row_index(data) == column_index
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::page_format::Slot;
    use crate::storage::FileStorage;
    use tempfile::tempdir;

    fn sample_row() -> CatalogRow {
        CatalogRow {
            table_name: "users".to_string(),
            data_page_head: 7,
            index_root_page_id: 9,
            pk_index: 0,
            pk_column: "id".to_string(),
            column_count: 2,
            data_page_tail: 7,
            unique_roots: Vec::new(),
            secondary_indexes: Vec::new(),
            kind: CatalogKind::Table,
            view_sql: None,
            explicit_primary_key: false,
            auto_increment: false,
            checks: Vec::new(),
            unique_constraints: Vec::new(),
            foreign_keys: Vec::new(),
        }
    }

    fn sample_col(name: &str, idx: u32, ty: ColumnType) -> CatalogColumnRow {
        CatalogColumnRow {
            table_name: "users".to_string(),
            column_index: idx,
            column_name: name.to_string(),
            column_type: ty,
            not_null: false,
            unique: false,
            default_value: None,
        }
    }

    #[test]
    fn row_serde_roundtrip() {
        let row = sample_row();
        let bytes = serialize_catalog_row(&row);
        let back = deserialize_catalog_row(&bytes).unwrap();
        assert_eq!(row, back);
    }

    #[test]
    fn column_row_serde_roundtrip_int() {
        let col = sample_col("id", 0, ColumnType::Int);
        let bytes = serialize_catalog_column_row(&col);
        let back = deserialize_catalog_column_row(&bytes).unwrap();
        assert_eq!(col, back);
    }

    #[test]
    fn column_row_serde_roundtrip_datetime() {
        for ty in [ColumnType::Date, ColumnType::Timestamp] {
            let col = sample_col("d", 1, ty);
            let bytes = serialize_catalog_column_row(&col);
            let back = deserialize_catalog_column_row(&bytes).unwrap();
            assert_eq!(col, back);
        }
    }

    #[test]
    fn column_row_serde_roundtrip_string() {
        let col = sample_col("name", 1, ColumnType::String(255));
        let bytes = serialize_catalog_column_row(&col);
        let back = deserialize_catalog_column_row(&bytes).unwrap();
        assert_eq!(col, back);
    }

    #[test]
    fn column_row_serde_roundtrip_float_bool() {
        let c1 = sample_col("score", 0, ColumnType::Float);
        let c2 = sample_col("active", 1, ColumnType::Bool);
        assert_eq!(
            c1,
            deserialize_catalog_column_row(&serialize_catalog_column_row(&c1)).unwrap()
        );
        assert_eq!(
            c2,
            deserialize_catalog_column_row(&serialize_catalog_column_row(&c2)).unwrap()
        );
    }

    #[test]
    fn matches_row_name() {
        let row = sample_row();
        let bytes = serialize_catalog_row(&row);
        assert!(matches_catalog_row_name(&bytes, "users"));
        assert!(!matches_catalog_row_name(&bytes, "other"));
    }

    /// MS63 T3（D5 / R4-S6、R11）：约束节序列化往返 + 五形态歧义矩阵 +
    /// 仅非空写出（无约束表字节面与旧版逐字节一致）。
    #[test]
    fn catalog_row_check_section_roundtrip() {
        // (1) 含约束行：序列化 → 反序列化逐字段等值。
        let mut row = sample_row();
        row.checks = vec![
            StoredCheck {
                name: "t_age_check".to_string(),
                expr: "age > 0".to_string(),
            },
            StoredCheck {
                name: "chk".to_string(),
                expr: "price >= 0 AND price < 100".to_string(),
            },
        ];
        let bytes = serialize_catalog_row(&row);
        assert_eq!(deserialize_catalog_row(&bytes).unwrap(), row);

        // (2) 五形态互不歧义：读取链（世代尾段 → 约束节 → 自增标记）对每
        // 种布局各得唯一解。
        let shape = |checks: Vec<StoredCheck>, auto: bool, gen_tail: bool| {
            let mut r = sample_row();
            r.checks = checks;
            r.auto_increment = auto;
            if gen_tail {
                r.secondary_indexes = vec![CatalogSecondaryIndex {
                    name: "idx".to_string(),
                    column_index: 0,
                    root: 11,
                    generation: 1,
                    extra_column_indexes: Vec::new(),
                }];
            }
            deserialize_catalog_row(&serialize_catalog_row(&r)).unwrap()
        };
        let parsed = shape(Vec::new(), false, false);
        assert!(parsed.checks.is_empty() && !parsed.auto_increment, "旧行");
        let parsed = shape(Vec::new(), true, false);
        assert!(parsed.checks.is_empty() && parsed.auto_increment, "旧行+自增");
        let parsed = shape(Vec::new(), false, false);
        assert!(parsed.checks.is_empty() && !parsed.auto_increment, "新行无约束");
        let checks = vec![StoredCheck {
            name: "t_a_check".to_string(),
            expr: "a > 0".to_string(),
        }];
        let parsed = shape(checks.clone(), false, false);
        assert_eq!(parsed.checks, checks, "新行有约束");
        assert!(!parsed.auto_increment);
        let parsed = shape(checks.clone(), true, false);
        assert_eq!(parsed.checks, checks, "新行有约束+自增");
        assert!(parsed.auto_increment);
        // 组合形态：世代尾段在场时约束节仍插在世代尾段之后、自增标记之前。
        let parsed = shape(checks.clone(), true, true);
        assert_eq!(parsed.checks, checks, "世代尾段+约束+自增");
        assert!(parsed.auto_increment);
        assert_eq!(parsed.secondary_indexes.len(), 1);
        assert_eq!(parsed.secondary_indexes[0].generation, 1);

        // (3) 仅非空写出：无约束行不含约束节字节；有约束行恰好多出
        // `u32 count | u16 name_len | name | u16 expr_len | expr`。
        let plain = serialize_catalog_row(&sample_row());
        assert!(deserialize_catalog_row(&plain).unwrap().checks.is_empty());
        let mut one = sample_row();
        one.checks = vec![StoredCheck {
            name: "a".to_string(),
            expr: "a > 0".to_string(),
        }];
        let with = serialize_catalog_row(&one);
        let expected_extra = 4 + 2 + "a".len() + 2 + "a > 0".len();
        assert_eq!(with.len(), plain.len() + expected_extra);

        // (4) 缺段读空（R11）：截断的约束节不 reject 行，整节读空、自增
        // 标记不误读。
        let truncated = &with[..with.len() - 1];
        let parsed = deserialize_catalog_row(truncated).unwrap();
        assert!(parsed.checks.is_empty());
        assert!(!parsed.auto_increment);
    }

    #[tokio::test]
    async fn bootstrap_and_open_round_trip() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");
        let storage = Arc::new(FileStorage::open(&path).unwrap());
        let bp = Arc::new(BufferPool::new(10, storage.clone()).unwrap());

        let cat = Catalog::bootstrap(bp.clone(), storage.clone())
            .await
            .unwrap();
        let rows = cat.scan_tables().await.unwrap();
        assert_eq!(rows.len(), 0);
    }

    #[tokio::test]
    async fn insert_and_scan_one_table() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");
        let storage = Arc::new(FileStorage::open(&path).unwrap());
        let bp = Arc::new(BufferPool::new(10, storage.clone()).unwrap());

        let cat = Catalog::bootstrap(bp.clone(), storage.clone())
            .await
            .unwrap();
        let row = sample_row();
        let cols = vec![
            sample_col("id", 0, ColumnType::Int),
            sample_col("name", 1, ColumnType::String(255)),
        ];
        cat.insert_table(&row, &cols).await.unwrap();

        let scanned = cat.scan_tables().await.unwrap();
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0], row);

        let scanned_cols = cat.scan_columns("users").await.unwrap();
        assert_eq!(scanned_cols, cols);
    }

    #[tokio::test]
    async fn insert_and_delete() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");
        let storage = Arc::new(FileStorage::open(&path).unwrap());
        let bp = Arc::new(BufferPool::new(10, storage.clone()).unwrap());

        let cat = Catalog::bootstrap(bp.clone(), storage.clone())
            .await
            .unwrap();
        let row = sample_row();
        let cols = vec![sample_col("id", 0, ColumnType::Int)];
        cat.insert_table(&row, &cols).await.unwrap();
        assert_eq!(cat.scan_tables().await.unwrap().len(), 1);

        cat.delete_table("users").await.unwrap();
        assert_eq!(cat.scan_tables().await.unwrap().len(), 0);
        assert_eq!(cat.scan_columns("users").await.unwrap().len(), 0);
    }

    #[tokio::test]
    async fn update_table_tail() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");
        let storage = Arc::new(FileStorage::open(&path).unwrap());
        let bp = Arc::new(BufferPool::new(10, storage.clone()).unwrap());

        let cat = Catalog::bootstrap(bp.clone(), storage.clone())
            .await
            .unwrap();
        let mut row = sample_row();
        cat.insert_table(&row, &[]).await.unwrap();

        cat.update_table_tail("users", 42).await.unwrap();
        row.data_page_tail = 42;
        let scanned = cat.scan_tables().await.unwrap();
        assert_eq!(scanned[0], row);
    }

    // ===========================================================================
    // Catalog durability (T2): equal-length in-place update, variable-length
    // relocation, same-name dedup, honest error propagation
    // ===========================================================================

    /// `(slot_count, free_space_offset, free_space)` of a catalog page.
    async fn page_space(bp: &BufferPool, page: PageId) -> (u16, u16, usize) {
        bp.with_page_data(page, |data| {
            let page_ref = SlottedPageRef::new(data);
            let h = page_ref.header();
            let free =
                Page::PAGE_SIZE - h.slot_count as usize * Slot::SIZE - h.free_space_offset as usize;
            Ok((h.slot_count, h.free_space_offset, free))
        })
        .await
        .unwrap()
    }

    /// Fill `page` with well-formed `__tables` rows of a filler table until no
    /// further slot fits — the same page-space exhaustion a long-lived
    /// database reaches through repeated row updates.
    async fn suffocate_page(bp: &BufferPool, page: PageId) {
        let bytes = serialize_catalog_row(&filler_row());
        let guard = bp.get_page(page).await.unwrap();
        guard.modify_page(|p| {
            let mut slotted = SlottedPage::new(p);
            while slotted.free_space() >= Slot::SIZE + bytes.len() {
                slotted.add_slot(&bytes).unwrap();
            }
        });
    }

    fn filler_row() -> CatalogRow {
        let mut row = sample_row();
        row.table_name = "filler".to_string();
        row
    }

    /// The one live `__tables` row named `name` (asserts it is unique).
    fn live_row<'a>(rows: &'a [CatalogRow], name: &str) -> &'a CatalogRow {
        let mut hits = rows.iter().filter(|r| r.table_name == name);
        let row = hits.next().expect("row must exist");
        assert!(hits.next().is_none(), "exactly one row named {name}");
        row
    }

    /// Re-open the catalog from `path` with a fresh storage + buffer pool. The
    /// first session's advisory lock must already be released.
    async fn reopen_tables(path: &std::path::Path) -> Vec<CatalogRow> {
        let storage = Arc::new(FileStorage::open(path).unwrap());
        let bp = Arc::new(BufferPool::new(10, storage.clone()).unwrap());
        let cat = Catalog::open(bp.clone(), storage.clone()).await.unwrap();
        let rows = cat.scan_tables().await.unwrap();
        bp.flush_all().await.unwrap();
        drop(cat);
        drop(bp);
        drop(storage);
        rows
    }

    /// 200 fixed-width `update_table_tail` calls must not consume page space and
    /// the last value must survive a flush + re-open.
    #[tokio::test]
    async fn update_table_tail_200_cycles_zero_leak_and_persists() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");
        {
            let storage = Arc::new(FileStorage::open(&path).unwrap());
            let bp = Arc::new(BufferPool::new(10, storage.clone()).unwrap());
            let cat = Catalog::bootstrap(bp.clone(), storage.clone())
                .await
                .unwrap();
            cat.insert_table(&sample_row(), &[]).await.unwrap();

            let before = page_space(&bp, PageId(TABLES_PAGE_ID)).await;
            for i in 0..200u32 {
                cat.update_table_tail("users", 1_000 + i).await.unwrap();
            }
            let after = page_space(&bp, PageId(TABLES_PAGE_ID)).await;
            assert_eq!(
                (after.0, after.1),
                (before.0, before.1),
                "fixed-width updates must not grow slot_count / free_space_offset"
            );

            bp.flush_all().await.unwrap();
            drop(cat);
            drop(bp);
            drop(storage);
        }
        let rows = reopen_tables(&path).await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].data_page_tail, 1_199);
    }

    /// An equal-length update on a page whose data area is exhausted still
    /// lands and survives a re-open (the old append-then-delete path dropped it
    /// silently).
    #[tokio::test]
    async fn update_table_tail_on_suffocated_page_persists() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");
        {
            let storage = Arc::new(FileStorage::open(&path).unwrap());
            let bp = Arc::new(BufferPool::new(10, storage.clone()).unwrap());
            let cat = Catalog::bootstrap(bp.clone(), storage.clone())
                .await
                .unwrap();
            cat.insert_table(&sample_row(), &[]).await.unwrap();

            suffocate_page(&bp, PageId(TABLES_PAGE_ID)).await;
            let (_, _, free) = page_space(&bp, PageId(TABLES_PAGE_ID)).await;
            assert!(
                free < serialize_catalog_row(&filler_row()).len() + Slot::SIZE,
                "fixture must leave no room for another catalog row (free={free})"
            );

            cat.update_table_tail("users", 777).await.unwrap();
            let rows = cat.scan_tables().await.unwrap();
            assert_eq!(live_row(&rows, "users").data_page_tail, 777);

            bp.flush_all().await.unwrap();
            drop(cat);
            drop(bp);
            drop(storage);
        }
        let rows = reopen_tables(&path).await;
        assert_eq!(live_row(&rows, "users").data_page_tail, 777);
    }

    /// A variable-length update on a full page relocates to a fresh chain page,
    /// leaves exactly one copy behind, and survives a re-open.
    #[tokio::test]
    async fn append_secondary_index_on_full_page_relocates_and_persists() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");
        let entry = CatalogSecondaryIndex {
            name: "idx_payload".to_string(),
            column_index: 1,
            root: 42,
            generation: 0,
            extra_column_indexes: Vec::new(),
        };
        {
            let storage = Arc::new(FileStorage::open(&path).unwrap());
            let bp = Arc::new(BufferPool::new(10, storage.clone()).unwrap());
            let cat = Catalog::bootstrap(bp.clone(), storage.clone())
                .await
                .unwrap();
            cat.insert_table(&sample_row(), &[]).await.unwrap();
            suffocate_page(&bp, PageId(TABLES_PAGE_ID)).await;

            cat.append_secondary_index("users", &entry).await.unwrap();

            let rows = cat.scan_tables().await.unwrap();
            assert_eq!(
                live_row(&rows, "users").secondary_indexes,
                vec![entry.clone()],
                "relocation must leave one copy carrying the registration"
            );

            bp.flush_all().await.unwrap();
            drop(cat);
            drop(bp);
            drop(storage);
        }
        let rows = reopen_tables(&path).await;
        assert_eq!(live_row(&rows, "users").secondary_indexes, vec![entry]);
    }

    /// `scan_tables` collapses same-name copies and keeps the newest one (the
    /// greatest logical_id, which an append always allocates).
    #[tokio::test]
    async fn scan_tables_keeps_highest_logical_id_copy() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");
        let storage = Arc::new(FileStorage::open(&path).unwrap());
        let bp = Arc::new(BufferPool::new(10, storage.clone()).unwrap());
        let cat = Catalog::bootstrap(bp.clone(), storage.clone())
            .await
            .unwrap();
        cat.insert_table(&sample_row(), &[]).await.unwrap();

        // Manually add a second copy of the same row carrying a newer payload,
        // as a crashed variable-length update would leave behind.
        let mut newer = sample_row();
        newer.data_page_tail = 999;
        let bytes = serialize_catalog_row(&newer);
        {
            let guard = bp.get_page(PageId(TABLES_PAGE_ID)).await.unwrap();
            guard.modify_page(|page| {
                let mut slotted = SlottedPage::new(page);
                slotted.add_slot(&bytes).unwrap();
            });
        }

        let rows = cat.scan_tables().await.unwrap();
        assert_eq!(rows.len(), 1, "same-name copies must collapse to one row");
        assert_eq!(rows[0].data_page_tail, 999);
    }

    /// A variable-length update that cannot land anywhere fails loudly, names
    /// the table, and leaves the live row untouched.
    #[tokio::test]
    async fn append_secondary_index_failure_names_table_and_keeps_row() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");
        let storage = Arc::new(FileStorage::open(&path).unwrap());
        let bp = Arc::new(BufferPool::new(10, storage.clone()).unwrap());
        let cat = Catalog::bootstrap(bp.clone(), storage.clone())
            .await
            .unwrap();
        cat.insert_table(&sample_row(), &[]).await.unwrap();
        suffocate_page(&bp, PageId(TABLES_PAGE_ID)).await;

        // A registration whose serialized row exceeds a whole page: neither the
        // exhausted page nor the fresh page `append_to_chain` allocates can
        // hold it.
        let entry = CatalogSecondaryIndex {
            name: "x".repeat(5000),
            column_index: 1,
            root: 7,
            generation: 0,
            extra_column_indexes: Vec::new(),
        };
        let err = cat
            .append_secondary_index("users", &entry)
            .await
            .expect_err("variable-length update must not report success");
        assert!(
            err.to_string().contains("users"),
            "error must name the table, got: {err}"
        );

        let rows = cat.scan_tables().await.unwrap();
        assert!(
            live_row(&rows, "users").secondary_indexes.is_empty(),
            "failed update must not leave a registration behind"
        );
    }

    // ===========================================================================
    // MS23 Iteration 001 (2.1): catalog 表行尾随追加唯一索引根页
    // ===========================================================================

    /// 新格式往返：尾随 `u32 count | N × u32 roots` 段随行序列化并读回。
    #[test]
    fn catalog_row_with_unique_roots_roundtrip() {
        let mut row = sample_row();
        row.unique_roots = vec![41, 42];
        let bytes = serialize_catalog_row(&row);
        let back = deserialize_catalog_row(&bytes).unwrap();
        assert_eq!(row, back);
        assert_eq!(back.unique_roots, vec![41, 42]);
    }

    // ===========================================================================
    // MS66 Iteration 002 (D5): 扩展唯一约束节
    // ===========================================================================

    /// 非空扩展节往返：root / generation / 逐列清单逐字段读回（单列与组合
    /// 形态），且与 checks、自增标记共存时互不串位。
    #[test]
    fn extended_unique_constraints_roundtrip_all_fields() {
        let mut row = sample_row();
        row.auto_increment = true;
        row.checks = vec![StoredCheck {
            name: "c".to_string(),
            expr: "a > 0".to_string(),
        }];
        row.unique_constraints = vec![
            CatalogUniqueConstraint {
                root: 101,
                generation: 0,
                columns: vec![1],
            },
            CatalogUniqueConstraint {
                root: 202,
                generation: 3,
                columns: vec![0, 1],
            },
        ];
        let bytes = serialize_catalog_row(&row);
        let back = deserialize_catalog_row(&bytes).unwrap();
        assert_eq!(back.unique_constraints, row.unique_constraints);
        assert!(back.auto_increment, "auto marker must survive the section");
        assert_eq!(back.checks.len(), 1, "checks must survive the section");
        assert_eq!(back, row);
    }

    /// 缺段降级：无扩展节的行（含自增标记、含约束节的形态）读空——旧行
    /// 兼容读不 reject。
    #[test]
    fn row_without_extended_section_reads_empty() {
        let mut row = sample_row();
        row.auto_increment = true;
        let bytes = serialize_catalog_row(&row);
        let back = deserialize_catalog_row(&bytes).unwrap();
        assert!(back.unique_constraints.is_empty());
        assert!(back.auto_increment);

        let mut legacy = sample_row();
        legacy.unique_constraints = Vec::new();
        let bytes = serialize_catalog_row(&legacy);
        let back = deserialize_catalog_row(&bytes).unwrap();
        assert!(back.unique_constraints.is_empty());
        assert!(!back.auto_increment);
    }

    /// 截断条目：整节读空且自增标记不误读（首字节 1 不再被当成标记——
    /// 损坏形态不 reject 行，自增面不假真）。
    #[test]
    fn truncated_extended_section_reads_empty_and_auto_not_misread() {
        let mut row = sample_row();
        row.unique_constraints = vec![CatalogUniqueConstraint {
            root: 101,
            generation: 0,
            columns: vec![1],
        }];
        let mut bytes = serialize_catalog_row(&row);
        // 截掉节内条目的一部分（保住 u32 count 头）。
        bytes.truncate(bytes.len() - 4);
        let back = deserialize_catalog_row(&bytes).unwrap();
        assert!(
            back.unique_constraints.is_empty(),
            "truncated entry must degrade the whole section to empty"
        );
        assert!(!back.auto_increment, "auto marker must not be misread");
    }

    /// 自增标记 + 扩展节共存形态往返：标记在前、节在后，读回两者各自
    /// 正确（写序判别的核心形态）。
    #[test]
    fn auto_increment_and_extended_section_coexist_roundtrip() {
        let mut row = sample_row();
        row.auto_increment = true;
        row.unique_constraints = vec![CatalogUniqueConstraint {
            root: 55,
            generation: 0,
            columns: vec![0, 1],
        }];
        let bytes = serialize_catalog_row(&row);
        let back = deserialize_catalog_row(&bytes).unwrap();
        assert_eq!(back, row, "both marker and section must roundtrip");
        assert!(back.auto_increment);
        assert_eq!(back.unique_constraints.len(), 1);
        assert_eq!(back.unique_constraints[0].columns, vec![0, 1]);
    }

    /// 旧格式兼容：无尾随段的行（旧版写入）读为空 unique_roots。
    #[test]
    fn legacy_layout_row_deserializes_with_empty_unique_roots() {
        // 按旧版固定布局手工拼字节：u16 name_len | name | u32 head |
        // u32 idx_root | u32 pk_index | u16 pk_len | pk | u32 count | u32 tail
        let name = b"users";
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&(name.len() as u16).to_le_bytes());
        bytes.extend_from_slice(name);
        bytes.extend_from_slice(&7u32.to_le_bytes());
        bytes.extend_from_slice(&9u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(b"id");
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&7u32.to_le_bytes());

        let row = deserialize_catalog_row(&bytes).unwrap();
        assert_eq!(row.table_name, "users");
        assert_eq!(row.index_root_page_id, 9);
        assert!(
            row.unique_roots.is_empty(),
            "legacy row must deserialize with empty unique_roots, got {:?}",
            row.unique_roots
        );
    }

    // ===========================================================================
    // MS21 Iter005 (T5-a/D12): catalog kind 段与视图行
    // ===========================================================================

    /// 视图行编解码往返：kind=View + SQL 文本尾段随行序列化并读回。
    #[test]
    fn catalog_view_row_roundtrip() {
        let mut row = sample_row();
        row.kind = CatalogKind::View;
        row.view_sql = Some("SELECT id, v FROM users WHERE v > 100".to_string());
        let bytes = serialize_catalog_row(&row);
        let back = deserialize_catalog_row(&bytes).unwrap();
        assert_eq!(row, back);
    }

    /// 旧格式兼容：无 kind 尾段的行读为 Table、无 SQL，且没写出 PRIMARY KEY。
    /// 当前布局末尾是 kind 字节再加 explicit_primary_key 字节，两字节都要截掉。
    #[test]
    fn legacy_row_without_kind_section_reads_as_table() {
        let row = sample_row();
        let mut bytes = serialize_catalog_row(&row);
        bytes.pop();
        bytes.pop();
        let back = deserialize_catalog_row(&bytes).unwrap();
        assert_eq!(back.kind, CatalogKind::Table);
        assert_eq!(back.view_sql, None);
        assert!(!back.explicit_primary_key);
    }

    /// 写出 PRIMARY KEY 的表行往返后仍为真。
    #[test]
    fn catalog_row_explicit_primary_key_roundtrip() {
        let mut row = sample_row();
        row.explicit_primary_key = true;
        let bytes = serialize_catalog_row(&row);
        let back = deserialize_catalog_row(&bytes).unwrap();
        assert_eq!(back, row);
        assert!(back.explicit_primary_key);
    }

    /// 当前 kind 布局缺尾字节时读回为没写出 PRIMARY KEY，kind 仍是 Table。
    #[test]
    fn legacy_row_without_explicit_primary_key_byte_reads_false() {
        let row = sample_row();
        let mut bytes = serialize_catalog_row(&row);
        bytes.pop();
        let back = deserialize_catalog_row(&bytes).unwrap();
        assert!(!back.explicit_primary_key);
        assert_eq!(back.kind, CatalogKind::Table);
    }

    // ===========================================================================
    // MS61 Iteration 001 (T5-b/D7): catalog 自增尾段（世代尾段之后行末 1 字节）
    // ===========================================================================

    /// 自增标记写出与读回：`auto_increment = true` 在行末追加 1 字节，往返后
    /// 仍为真。世代尾段 + 自增字节混合形（有二级索引且世代 ≠ 0 的自增表）
    /// 两者互不串扰——世代尾段先按推断消费，剩余恰 1 字节读为标记。
    #[test]
    fn catalog_row_auto_increment_roundtrip() {
        let mut row = sample_row();
        row.auto_increment = true;
        let bytes = serialize_catalog_row(&row);
        let back = deserialize_catalog_row(&bytes).unwrap();
        assert_eq!(row, back);
        assert!(back.auto_increment);

        let mut with_gen = sample_row();
        with_gen.auto_increment = true;
        with_gen.secondary_indexes = vec![CatalogSecondaryIndex {
            name: "by_name".to_string(),
            column_index: 1,
            root: 12,
            generation: 1,
            extra_column_indexes: vec![2],
        }];
        let bytes = serialize_catalog_row(&with_gen);
        let back = deserialize_catalog_row(&bytes).unwrap();
        assert_eq!(with_gen, back);
        assert!(back.auto_increment);
        assert_eq!(back.secondary_indexes[0].generation, 1);
        assert_eq!(back.secondary_indexes[0].extra_column_indexes, vec![2]);
    }

    /// 旧行兼容读：`auto_increment = false` 的行不写自增字节（字节面与旧版
    /// 完全一致），读 false；截断旧行（去掉 kind 与 explicit_primary_key
    /// 字节的旧布局）读 false；「世代尾段 + 无自增字节」混合形（旧行形态）
    /// 世代数据照常读回、标记读 false。
    #[test]
    fn legacy_row_without_auto_increment_reads_false() {
        // false 不写尾段：读回 false。
        let row = sample_row();
        let bytes = serialize_catalog_row(&row);
        let back = deserialize_catalog_row(&bytes).unwrap();
        assert!(!back.auto_increment);

        // 截断旧行：kind + explicit_primary_key 两字节都不存在，读 false。
        let mut truncated = bytes.clone();
        truncated.pop();
        truncated.pop();
        let back = deserialize_catalog_row(&truncated).unwrap();
        assert!(!back.auto_increment);
        assert!(!back.explicit_primary_key);

        // 混合形：世代尾段存在且无自增字节——旧行形态。世代尾段先被完整
        // 消费，剩余 0 字节读 false；世代数据不受影响。
        let mut with_gen = sample_row();
        with_gen.secondary_indexes = vec![CatalogSecondaryIndex {
            name: "by_name".to_string(),
            column_index: 1,
            root: 12,
            generation: 1,
            extra_column_indexes: vec![2],
        }];
        let gen_bytes = serialize_catalog_row(&with_gen);
        let back = deserialize_catalog_row(&gen_bytes).unwrap();
        assert!(!back.auto_increment);
        assert_eq!(back.secondary_indexes[0].generation, 1);
        assert_eq!(back.secondary_indexes[0].extra_column_indexes, vec![2]);
    }

    /// kind=View 但 SQL 文本段截断：截进 SQL 正文后仍读为 Table。
    /// 只去掉写出主键的尾字节不会进入正文。
    #[test]
    fn view_row_with_truncated_sql_section_tolerates_as_table() {
        let mut row = sample_row();
        row.kind = CatalogKind::View;
        row.view_sql = Some("SELECT 1".to_string());
        let mut bytes = serialize_catalog_row(&row);
        bytes.truncate(bytes.len() - 2);
        let back = deserialize_catalog_row(&bytes).unwrap();
        assert_eq!(back.kind, CatalogKind::Table);
        assert_eq!(back.view_sql, None);
    }

    /// 视图行 + 列行经 catalog 持久往返：`insert_view_row` → scan_views/
    /// scan_tables/scan_columns 读回，与基表行共存互不串扰；`delete_table`
    /// 复用既有删除机制删除视图行与列行。
    #[tokio::test]
    async fn view_row_persist_roundtrip_and_delete() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");
        let storage = Arc::new(FileStorage::open(&path).unwrap());
        let bp = Arc::new(BufferPool::new(10, storage.clone()).unwrap());
        let cat = Catalog::bootstrap(bp.clone(), storage.clone())
            .await
            .unwrap();

        let sql = "SELECT id, v FROM users WHERE v > 100";
        let cols = vec![
            CatalogColumnRow {
                table_name: "big".to_string(),
                column_index: 0,
                column_name: "id".to_string(),
                column_type: ColumnType::Int,
                not_null: false,
                unique: false,
                default_value: None,
            },
            CatalogColumnRow {
                table_name: "big".to_string(),
                column_index: 1,
                column_name: "v".to_string(),
                column_type: ColumnType::Int,
                not_null: false,
                unique: false,
                default_value: None,
            },
        ];
        cat.insert_view_row("big", sql, &cols).await.unwrap();
        cat.insert_table(&sample_row(), &[]).await.unwrap();

        let views = cat.scan_views().await.unwrap();
        assert_eq!(views.len(), 1, "scan_views must return only view rows");
        assert_eq!(views[0].table_name, "big");
        assert_eq!(views[0].kind, CatalogKind::View);
        assert_eq!(views[0].view_sql.as_deref(), Some(sql));
        assert_eq!(views[0].column_count, 2);
        // 视图行字段约定：零页指针、空 PK（无数据页/索引树）
        assert_eq!(views[0].data_page_head, 0);
        assert_eq!(views[0].data_page_tail, 0);
        assert_eq!(views[0].index_root_page_id, 0);
        assert_eq!(views[0].pk_column, "");

        let all = cat.scan_tables().await.unwrap();
        assert_eq!(all.len(), 2);
        let base: Vec<_> = all
            .iter()
            .filter(|r| r.kind == CatalogKind::Table)
            .collect();
        assert_eq!(base.len(), 1);
        assert_eq!(base[0].table_name, "users");
        assert_eq!(base[0].view_sql, None);

        let scanned_cols = cat.scan_columns("big").await.unwrap();
        assert_eq!(scanned_cols, cols);

        cat.delete_table("big").await.unwrap();
        assert!(cat.scan_views().await.unwrap().is_empty());
        assert!(cat.scan_columns("big").await.unwrap().is_empty());
        assert_eq!(cat.scan_tables().await.unwrap().len(), 1);
    }

    /// `update_table_root` 的 deserialize→mutate→serialize 往返必须保住
    /// 尾随追加字段（写回根不丢唯一根）。
    #[tokio::test]
    async fn update_table_root_preserves_unique_roots() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");
        let storage = Arc::new(FileStorage::open(&path).unwrap());
        let bp = Arc::new(BufferPool::new(10, storage.clone()).unwrap());

        let cat = Catalog::bootstrap(bp.clone(), storage.clone())
            .await
            .unwrap();
        let mut row = sample_row();
        row.unique_roots = vec![7, 8];
        cat.insert_table(&row, &[]).await.unwrap();

        cat.update_table_root("users", 99).await.unwrap();
        let scanned = cat.scan_tables().await.unwrap();
        assert_eq!(scanned[0].index_root_page_id, 99);
        assert_eq!(
            scanned[0].unique_roots,
            vec![7, 8],
            "root write-back must preserve appended unique roots"
        );
    }

    /// `update_unique_index_root` 只改目标 ordinal 位，其余字段（含其他唯一根）不变。
    #[tokio::test]
    async fn update_unique_index_root_changes_only_target_ordinal() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");
        let storage = Arc::new(FileStorage::open(&path).unwrap());
        let bp = Arc::new(BufferPool::new(10, storage.clone()).unwrap());

        let cat = Catalog::bootstrap(bp.clone(), storage.clone())
            .await
            .unwrap();
        let mut row = sample_row();
        row.unique_roots = vec![7, 8];
        cat.insert_table(&row, &[]).await.unwrap();

        cat.update_unique_index_root("users", 1, 99).await.unwrap();
        let scanned = cat.scan_tables().await.unwrap();
        assert_eq!(scanned[0].unique_roots, vec![7, 99]);
        assert_eq!(scanned[0].index_root_page_id, 9, "PK root untouched");
        assert_eq!(scanned[0].data_page_tail, 7, "other fields untouched");
    }

    // ===========================================================================
    // MS21 Iteration 002 (T2-a/D4): catalog 表行二级索引登记尾段
    // ===========================================================================

    /// 新格式往返：二级索引登记段（名称/列位/根页）随行序列化并读回，唯一根
    /// 段不受影响。
    #[test]
    fn catalog_row_with_secondary_indexes_roundtrip() {
        let mut row = sample_row();
        row.unique_roots = vec![41];
        row.secondary_indexes = vec![
            CatalogSecondaryIndex {
                name: "idx_age".to_string(),
                column_index: 1,
                root: 51,
                generation: 0,
                extra_column_indexes: Vec::new(),
            },
            CatalogSecondaryIndex {
                name: "idx_city".to_string(),
                column_index: 2,
                root: 52,
                generation: 0,
                extra_column_indexes: Vec::new(),
            },
        ];
        let bytes = serialize_catalog_row(&row);
        let back = deserialize_catalog_row(&bytes).unwrap();
        assert_eq!(row, back);
        assert_eq!(back.secondary_indexes.len(), 2);
        assert_eq!(back.secondary_indexes[0].name, "idx_age");
        assert_eq!(back.secondary_indexes[1].root, 52);
    }

    /// 世代 0 且没有额外列时，行在 `explicit_primary_key` 结束，不写世代尾段。
    /// 尾段缺失、`count` 不符或被截断时仍读成世代 0，且不返回错误。
    #[test]
    fn legacy_secondary_index_row_has_no_generation_tail() {
        let mut row = sample_row();
        row.secondary_indexes = vec![CatalogSecondaryIndex {
            name: "idx_age".to_string(),
            column_index: 1,
            root: 51,
            generation: 0,
            extra_column_indexes: Vec::new(),
        }];
        let bytes = serialize_catalog_row(&row);
        let mut expected = Vec::new();
        expected.extend_from_slice(&5u16.to_le_bytes());
        expected.extend_from_slice(b"users");
        expected.extend_from_slice(&7u32.to_le_bytes());
        expected.extend_from_slice(&9u32.to_le_bytes());
        expected.extend_from_slice(&0u32.to_le_bytes());
        expected.extend_from_slice(&2u16.to_le_bytes());
        expected.extend_from_slice(b"id");
        expected.extend_from_slice(&2u32.to_le_bytes());
        expected.extend_from_slice(&7u32.to_le_bytes());
        expected.extend_from_slice(&0u32.to_le_bytes());
        expected.extend_from_slice(&1u32.to_le_bytes());
        expected.extend_from_slice(&7u16.to_le_bytes());
        expected.extend_from_slice(b"idx_age");
        expected.extend_from_slice(&1u32.to_le_bytes());
        expected.extend_from_slice(&51u32.to_le_bytes());
        expected.push(0x01);
        expected.push(0);
        assert_eq!(bytes, expected);

        let back = deserialize_catalog_row(&bytes).unwrap();
        assert_eq!(back, row);
        assert_eq!(back.secondary_indexes[0].column_index, 1);
        assert_eq!(back.secondary_indexes[0].generation, 0);
        assert!(back.secondary_indexes[0].extra_column_indexes.is_empty());

        let mut missing_explicit = bytes.clone();
        missing_explicit.pop();
        let missing = deserialize_catalog_row(&missing_explicit).unwrap();
        assert!(!missing.explicit_primary_key);
        assert_eq!(missing.secondary_indexes[0].generation, 0);
        assert!(missing.secondary_indexes[0].extra_column_indexes.is_empty());

        let mut truncated = bytes.clone();
        truncated.extend_from_slice(&1u32.to_le_bytes());
        truncated.push(1);
        truncated.extend_from_slice(&1u16.to_le_bytes());
        let truncated_row = deserialize_catalog_row(&truncated).unwrap();
        assert_eq!(truncated_row.secondary_indexes[0].generation, 0);
        assert!(truncated_row.secondary_indexes[0]
            .extra_column_indexes
            .is_empty());
        assert_eq!(truncated_row.secondary_indexes[0].column_index, 1);

        let mut mismatched = bytes.clone();
        mismatched.extend_from_slice(&2u32.to_le_bytes());
        mismatched.push(1);
        mismatched.extend_from_slice(&0u16.to_le_bytes());
        mismatched.push(0);
        mismatched.extend_from_slice(&0u16.to_le_bytes());
        let mismatched_row = deserialize_catalog_row(&mismatched).unwrap();
        assert_eq!(mismatched_row.secondary_indexes[0].generation, 0);
        assert!(mismatched_row.secondary_indexes[0]
            .extra_column_indexes
            .is_empty());
    }

    /// 任一索引世代非 0 或带额外列时，尾段随行往返；`column_index` 仍是第一列。
    #[test]
    fn composite_secondary_index_row_roundtrips_generation_and_columns() {
        let mut row = sample_row();
        row.explicit_primary_key = true;
        row.secondary_indexes = vec![
            CatalogSecondaryIndex {
                name: "idx_ab".to_string(),
                column_index: 1,
                root: 51,
                generation: 1,
                extra_column_indexes: vec![2, 3],
            },
            CatalogSecondaryIndex {
                name: "idx_c".to_string(),
                column_index: 4,
                root: 52,
                generation: 0,
                extra_column_indexes: Vec::new(),
            },
        ];
        let bytes = serialize_catalog_row(&row);
        let mut legacy_shape = row.clone();
        for entry in &mut legacy_shape.secondary_indexes {
            entry.generation = 0;
            entry.extra_column_indexes.clear();
        }
        let legacy_bytes = serialize_catalog_row(&legacy_shape);
        assert_eq!(bytes.len(), legacy_bytes.len() + 4 + 11 + 3);
        let back = deserialize_catalog_row(&bytes).unwrap();
        assert_eq!(back, row);
        assert_eq!(back.secondary_indexes[0].column_index, 1);
        assert_eq!(back.secondary_indexes[0].extra_column_indexes, vec![2, 3]);
        assert_eq!(back.secondary_indexes[1].generation, 0);
        assert!(back.secondary_indexes[1].extra_column_indexes.is_empty());

        let mut extras_only = sample_row();
        extras_only.secondary_indexes = vec![CatalogSecondaryIndex {
            name: "idx_extra".to_string(),
            column_index: 0,
            root: 9,
            generation: 0,
            extra_column_indexes: vec![5],
        }];
        let extra_bytes = serialize_catalog_row(&extras_only);
        let extra_back = deserialize_catalog_row(&extra_bytes).unwrap();
        assert_eq!(extra_back, extras_only);
        assert_eq!(extra_back.secondary_indexes[0].column_index, 0);
        assert_eq!(
            extra_back.secondary_indexes[0].extra_column_indexes,
            vec![5]
        );
    }

    /// 旧格式兼容：MS23 时代行（唯一根段之后无二级段）读为空二级登记。
    #[test]
    fn ms23_era_row_without_secondary_section_reads_empty() {
        // MS23 固定布局：基础字段 + 唯一根段（count=1），其后结束。
        let name = b"users";
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&(name.len() as u16).to_le_bytes());
        bytes.extend_from_slice(name);
        bytes.extend_from_slice(&7u32.to_le_bytes());
        bytes.extend_from_slice(&9u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(b"id");
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&7u32.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&41u32.to_le_bytes());

        let row = deserialize_catalog_row(&bytes).unwrap();
        assert_eq!(row.unique_roots, vec![41]);
        assert!(
            row.secondary_indexes.is_empty(),
            "row without secondary section must read empty, got {:?}",
            row.secondary_indexes
        );
    }

    /// `append_secondary_index` / `remove_secondary_index` /
    /// `update_secondary_index_root` 的链上读写往返：其余字段（含唯一根）不丢。
    #[tokio::test]
    async fn secondary_index_registration_lifecycle_roundtrip() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");
        let storage = Arc::new(FileStorage::open(&path).unwrap());
        let bp = Arc::new(BufferPool::new(10, storage.clone()).unwrap());

        let cat = Catalog::bootstrap(bp.clone(), storage.clone())
            .await
            .unwrap();
        let mut row = sample_row();
        row.unique_roots = vec![7];
        cat.insert_table(&row, &[]).await.unwrap();

        cat.append_secondary_index(
            "users",
            &CatalogSecondaryIndex {
                name: "idx_age".to_string(),
                column_index: 1,
                root: 51,
                generation: 0,
                extra_column_indexes: Vec::new(),
            },
        )
        .await
        .unwrap();
        cat.append_secondary_index(
            "users",
            &CatalogSecondaryIndex {
                name: "idx_city".to_string(),
                column_index: 2,
                root: 52,
                generation: 0,
                extra_column_indexes: Vec::new(),
            },
        )
        .await
        .unwrap();

        let scanned = cat.scan_tables().await.unwrap();
        assert_eq!(scanned[0].unique_roots, vec![7], "unique roots preserved");
        assert_eq!(scanned[0].secondary_indexes.len(), 2);

        // ordinal 定位根写回只改目标位
        cat.update_secondary_index_root("users", 1, 99)
            .await
            .unwrap();
        let scanned = cat.scan_tables().await.unwrap();
        assert_eq!(scanned[0].secondary_indexes[0].root, 51);
        assert_eq!(scanned[0].secondary_indexes[1].root, 99);

        // 删除首个登记：余者保持相对次序
        cat.remove_secondary_index("users", "idx_age")
            .await
            .unwrap();
        let scanned = cat.scan_tables().await.unwrap();
        assert_eq!(scanned[0].secondary_indexes.len(), 1);
        assert_eq!(scanned[0].secondary_indexes[0].name, "idx_city");
        assert_eq!(scanned[0].secondary_indexes[0].root, 99);
        assert_eq!(scanned[0].unique_roots, vec![7]);
    }

    #[tokio::test]
    async fn reserved_table_name_check() {
        // Direct check: the names __tables / __columns should match the
        // public constants. (Exposed here so the assertion is in the
        // catalog module's own test suite.)
        assert_eq!(TABLES_SYSTEM_NAME, "__tables");
        assert_eq!(COLUMNS_SYSTEM_NAME, "__columns");
    }

    // ===========================================================================
    // MS24 Iteration 000 (1.4/D1): catalog 列行 DEFAULT 尾段序列化
    // ===========================================================================

    /// 新格式往返：七变体 DEFAULT 值（含 DEFAULT NULL 保真）随行序列化并读回。
    #[test]
    fn column_row_with_default_roundtrip_all_variants() {
        let cases = [
            (ColumnType::Int, crate::executor::Value::Int(-42)),
            (
                ColumnType::String(255),
                crate::executor::Value::String("anon".to_string()),
            ),
            (ColumnType::Int, crate::executor::Value::Null),
            (ColumnType::Float, crate::executor::Value::Float(2.5)),
            (ColumnType::Bool, crate::executor::Value::Bool(true)),
            (ColumnType::Date, crate::executor::Value::Date(739_000)),
            (
                ColumnType::Timestamp,
                crate::executor::Value::Timestamp(1_758_739_200_000_000),
            ),
        ];
        for (ty, value) in cases {
            let mut col = sample_col("c", 1, ty);
            col.default_value = Some(value.clone());
            let bytes = serialize_catalog_column_row(&col);
            let back = deserialize_catalog_column_row(&bytes).unwrap();
            assert_eq!(col, back, "roundtrip failed for {value:?}");
            assert_eq!(back.default_value, Some(value));
        }
    }

    /// 无 DEFAULT 行输出与旧格式逐字节一致（Preserve：兼容读 + 字节面不变）。
    #[test]
    fn no_default_row_output_is_byte_identical_to_legacy() {
        let col = sample_col("c", 1, ColumnType::String(255));
        let bytes = serialize_catalog_column_row(&col);
        // 手工拼旧版固定布局字节流并比较
        let mut legacy = Vec::new();
        legacy.extend_from_slice(&("users".len() as u16).to_le_bytes());
        legacy.extend_from_slice(b"users");
        legacy.extend_from_slice(&1u32.to_le_bytes());
        legacy.extend_from_slice(&("c".len() as u16).to_le_bytes());
        legacy.extend_from_slice(b"c");
        legacy.push(COL_TAG_STRING);
        legacy.extend_from_slice(&255u16.to_le_bytes());
        legacy.push(0); // not_null
        legacy.push(0); // unique
        assert_eq!(
            bytes, legacy,
            "no-default row must not carry a tail section"
        );
    }

    /// 旧格式兼容：无尾随段（及 has_default=0 形态）读为 None。
    #[test]
    fn legacy_column_row_without_default_reads_none() {
        // 旧版固定布局：… u8 not_null | u8 unique（无尾随段）
        let mut legacy = Vec::new();
        legacy.extend_from_slice(&(5u16).to_le_bytes());
        legacy.extend_from_slice(b"users");
        legacy.extend_from_slice(&0u32.to_le_bytes());
        legacy.extend_from_slice(&(2u16).to_le_bytes());
        legacy.extend_from_slice(b"id");
        legacy.push(COL_TAG_INT);
        legacy.push(0);
        legacy.push(0);
        let row = deserialize_catalog_column_row(&legacy).unwrap();
        assert_eq!(row.default_value, None, "legacy row must read default None");

        // 防御形态：has_default=0 → None
        let mut zero_flag = legacy.clone();
        zero_flag.push(0);
        let row = deserialize_catalog_column_row(&zero_flag).unwrap();
        assert_eq!(
            row.default_value, None,
            "has_default=0 must read default None"
        );
    }

    // ===========================================================================
    // MS27 Iteration 001 (T12/D11): DEFAULT 段长字符串表示（0x08）
    // ===========================================================================

    /// DEFAULT 段 String 臂的 value-tag 起始偏移（sample_col 形态：表 users、
    /// 列名 1 字节、String 类型带 u16 max_len、双 flag 关、has_default=1）。
    fn default_string_tag_offset() -> usize {
        2 + 5 + 4 + 2 + 1 + 1 + 2 + 1 + 1 + 1
    }

    /// 切换点内侧 65535：段字节布局与既有完全一致（首 tag 0x02 + u16 长度）。
    #[test]
    fn default_string_65535_keeps_legacy_layout() {
        let mut col = sample_col("c", 1, ColumnType::String(65535));
        col.default_value = Some(crate::executor::Value::String("x".repeat(65535)));
        let bytes = serialize_catalog_column_row(&col);

        let tag_pos = default_string_tag_offset();
        assert_eq!(bytes[tag_pos], TAG_STRING, "65535 stays TAG_STRING (0x02)");
        let len = u16::from_le_bytes([bytes[tag_pos + 1], bytes[tag_pos + 2]]);
        assert_eq!(len, 65535, "u16 length prefix unchanged at the boundary");

        let back = deserialize_catalog_column_row(&bytes).unwrap();
        assert_eq!(back.default_value, col.default_value);
    }

    /// 切换点外侧 65536：段切换为 `[0x08][u32 len]`（既有 u16 布局对
    /// >65535B 值长度前缀回绕——修复面）。
    #[test]
    fn default_string_65536_switches_to_long_tag() {
        let mut col = sample_col("c", 1, ColumnType::String(65535));
        col.default_value = Some(crate::executor::Value::String("y".repeat(65536)));
        let bytes = serialize_catalog_column_row(&col);

        let tag_pos = default_string_tag_offset();
        assert_eq!(
            bytes[tag_pos], TAG_LONG_STRING,
            "65536 must switch to TAG_LONG_STRING (0x08)"
        );
        let len = u32::from_le_bytes([
            bytes[tag_pos + 1],
            bytes[tag_pos + 2],
            bytes[tag_pos + 3],
            bytes[tag_pos + 4],
        ]);
        assert_eq!(len, 65536, "u32 length prefix carries the true value");

        let back = deserialize_catalog_column_row(&bytes).unwrap();
        assert_eq!(
            back.default_value, col.default_value,
            "long default must roundtrip without truncation"
        );
    }

    /// 远超切换点的长 DEFAULT 行级往返等价（仿
    /// `column_row_with_default_roundtrip_all_variants` 形态）。
    #[test]
    fn long_default_row_roundtrip() {
        let mut col = sample_col("c", 2, ColumnType::String(65535));
        col.default_value = Some(crate::executor::Value::String("z".repeat(70_000)));
        let bytes = serialize_catalog_column_row(&col);
        let back = deserialize_catalog_column_row(&bytes).unwrap();
        assert_eq!(col, back, "full row roundtrip must be equivalent");
        assert_eq!(back.default_value, col.default_value);
    }

    /// 0x08 段诚实拒绝：payload 截断与坏 UTF-8 均点名错误（不静默截断）。
    #[test]
    fn long_default_rejects_truncated_and_bad_utf8() {
        // 截断：u32 声明 100 字节 payload，实际只给 4 字节
        let mut truncated = Vec::new();
        truncated.extend_from_slice(&(5u16).to_le_bytes());
        truncated.extend_from_slice(b"users");
        truncated.extend_from_slice(&0u32.to_le_bytes());
        truncated.extend_from_slice(&(1u16).to_le_bytes());
        truncated.extend_from_slice(b"c");
        truncated.push(COL_TAG_INT);
        truncated.push(0);
        truncated.push(0);
        truncated.push(1); // has_default
        truncated.push(TAG_LONG_STRING);
        truncated.extend_from_slice(&100u32.to_le_bytes());
        truncated.extend_from_slice(b"ab12");
        let err = deserialize_catalog_column_row(&truncated).unwrap_err();
        assert!(
            err.to_string().contains("default payload"),
            "truncated long default must name the default payload, got {err}"
        );

        // 坏 UTF-8：长度声明与字节数一致但内容非法
        let mut bad_utf8 = truncated[..truncated.len() - 4 - 4].to_vec();
        bad_utf8.extend_from_slice(&4u32.to_le_bytes());
        bad_utf8.extend_from_slice(&[0xFF, 0xFE, 0xFD, 0xFC]);
        let err = deserialize_catalog_column_row(&bad_utf8).unwrap_err();
        assert!(
            err.to_string().contains("utf8"),
            "bad utf8 long default must be named, got {err}"
        );
    }

    // ===========================================================================
    // fix-batch-call-arg-and-drop-rewrite Iter001（T4 / S2.5）：改写本体
    // 对部分中间态的重跑收敛。目标行为 = 幸存列全部在位、去重保最小序号、
    // 序号规范连续、重跑收敛同一终态、他表行不受影响。现状按序号盲删的
    // 形态以 RED 落点记录（Act Response 逐例归档）。
    // ===========================================================================

    /// `t` 表的列行（INT、无约束，测试夹具用）。
    fn t_col(name: &str, idx: u32) -> CatalogColumnRow {
        CatalogColumnRow {
            table_name: "t".to_string(),
            column_index: idx,
            column_name: name.to_string(),
            column_type: ColumnType::Int,
            not_null: false,
            unique: false,
            default_value: None,
        }
    }

    /// `t` 的列状态快照（按 `column_index` 排序的 `(列名, 序号)`）。
    async fn column_state(cat: &Catalog, table: &str) -> Vec<(String, u32)> {
        let mut cols = cat.scan_columns(table).await.unwrap();
        cols.sort_by_key(|c| c.column_index);
        cols.into_iter()
            .map(|c| (c.column_name, c.column_index))
            .collect()
    }

    /// 用填充列行灌满 `__columns` 链首页（后续 append 由此溢出到新页）。
    async fn suffocate_columns_page(bp: &BufferPool) {
        let bytes = serialize_catalog_column_row(&CatalogColumnRow {
            table_name: "col_filler".to_string(),
            column_index: 0,
            column_name: "pad".to_string(),
            column_type: ColumnType::Int,
            not_null: false,
            unique: false,
            default_value: None,
        });
        let guard = bp.get_page(PageId(COLUMNS_PAGE_ID)).await.unwrap();
        guard.modify_page(|p| {
            let mut slotted = SlottedPage::new(p);
            while slotted.free_space() >= Slot::SIZE + bytes.len() {
                slotted.add_slot(&bytes).unwrap();
            }
        });
    }

    async fn bootstrap_catalog() -> (tempfile::TempDir, Arc<BufferPool>, Arc<Catalog>) {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("rewrite_partial.db");
        let storage = Arc::new(FileStorage::open(&path).unwrap());
        let bp = Arc::new(BufferPool::new(10, storage.clone()).unwrap());
        let cat = Catalog::bootstrap(bp.clone(), storage.clone()).await.unwrap();
        (dir, bp, cat)
    }

    /// 形态 a——页内双副本残留：平移副本已加、旧副本未删。目标：去重保
    /// 最小序号、重跑收敛同一终态、他表行不受影响。
    #[tokio::test]
    async fn rewrite_converges_duplicate_copies_and_stays_stable_on_rerun() {
        let (_dir, bp, cat) = bootstrap_catalog().await;
        for (name, idx) in [("id", 0u32), ("v", 1), ("w", 2)] {
            cat.insert_column_row(&t_col(name, idx)).await.unwrap();
        }
        // 手工加 `w@1` 平移副本（旧 `w@2` 保留）——页满早退的页内残留形态。
        // 他表行先行在位，断言改写不波及。
        cat.insert_column_row(&CatalogColumnRow {
            table_name: "other".to_string(),
            ..t_col("keep", 0)
        })
        .await
        .unwrap();
        let shifted = serialize_catalog_column_row(&t_col("w", 1));
        {
            let guard = bp.get_page(PageId(COLUMNS_PAGE_ID)).await.unwrap();
            guard.modify_page(|p| {
                let mut slotted = SlottedPage::new(p);
                slotted.add_slot(&shifted).unwrap();
            });
        }
        assert_eq!(
            sort_by_index(column_state(&cat, "t").await),
            vec![
                ("id".to_string(), 0),
                ("v".to_string(), 1),
                ("w".to_string(), 1),
                ("w".to_string(), 2),
            ],
            "fixture must hold the double-copy residue"
        );

        cat.rewrite_column_rows_drop("t", 1, Some("v")).await.unwrap();
        let after_first = sort_by_index(column_state(&cat, "t").await);
        assert_eq!(
            after_first,
            vec![("id".to_string(), 0), ("w".to_string(), 1)],
            "the rerun must converge to one minimal-ordinal copy per survivor, got {after_first:?}"
        );
        assert_eq!(
            sort_by_index(column_state(&cat, "other").await),
            vec![("keep".to_string(), 0)],
            "the rewrite must not touch another table's column rows"
        );

        cat.rewrite_column_rows_drop("t", 1, Some("v")).await.unwrap();
        let after_rerun = sort_by_index(column_state(&cat, "t").await);
        assert_eq!(
            after_rerun, after_first,
            "the rerun must converge to the same terminal state, got {after_rerun:?}"
        );
    }

    /// 形态 b——序号有洞（被删列行已删、幸存列未平移）。目标：规范连续化
    /// 后收敛同一终态。
    #[tokio::test]
    async fn rewrite_converges_ordinal_hole_and_stays_stable_on_rerun() {
        let (_dir, _bp, cat) = bootstrap_catalog().await;
        // v 的行已被第一次尝试删除，平移未发生：id(0)、w(2)。
        for (name, idx) in [("id", 0u32), ("w", 2)] {
            cat.insert_column_row(&t_col(name, idx)).await.unwrap();
        }

        cat.rewrite_column_rows_drop("t", 1, Some("v")).await.unwrap();
        let after_first = sort_by_index(column_state(&cat, "t").await);
        assert_eq!(
            after_first,
            vec![("id".to_string(), 0), ("w".to_string(), 1)],
            "the hole must be normalized to consecutive ordinals, got {after_first:?}"
        );

        cat.rewrite_column_rows_drop("t", 1, Some("v")).await.unwrap();
        let after_rerun = sort_by_index(column_state(&cat, "t").await);
        assert_eq!(
            after_rerun, after_first,
            "the rerun must converge to the same terminal state, got {after_rerun:?}"
        );
    }

    /// 形态 c——跨页部分平移：链首页已平移（c2 行已删、c3 移到 2），溢出页
    /// 未平移（c4@4、c5@5）。现状按序号盲删把平移到位的幸存列 c3 误删
    /// （RED 现场）；目标：幸存列全部在位、序号规范连续、重跑稳定。
    #[tokio::test]
    async fn rewrite_cross_page_partial_shift_converges_without_losing_survivors() {
        let (_dir, bp, cat) = bootstrap_catalog().await;
        for (name, idx) in [("c0", 0u32), ("c1", 1), ("c2", 2), ("c3", 3)] {
            cat.insert_column_row(&t_col(name, idx)).await.unwrap();
        }
        suffocate_columns_page(&bp).await;
        // 链首页已满 ⇒ c4、c5 落到溢出页。
        cat.insert_column_row(&t_col("c4", 4)).await.unwrap();
        cat.insert_column_row(&t_col("c5", 5)).await.unwrap();

        // 构造部分态：链首页删除 c2、把 c3 平移到序位 2；溢出页不动。
        let (c2_lid, c3_lid) = bp
            .with_page_data(PageId(COLUMNS_PAGE_ID), |data| {
                let slotted = SlottedPageRef::new(data);
                let mut c2 = None;
                let mut c3 = None;
                for i in 0..slotted.slot_count() {
                    let Some(slot) = slotted.get_slot(i) else {
                        continue;
                    };
                    let bytes = slotted.get_slot_data_checked(&slot).unwrap();
                    let row = deserialize_catalog_column_row(bytes).unwrap();
                    if row.table_name != "t" {
                        continue;
                    }
                    match row.column_name.as_str() {
                        "c2" => c2 = Some(slot.logical_id),
                        "c3" => c3 = Some(slot.logical_id),
                        _ => {}
                    }
                }
                Ok((c2.expect("c2 row must be on the chain head page"), c3.expect("c3 row must be on the chain head page")))
            })
            .await
            .unwrap();
        let shifted_c3 = serialize_catalog_column_row(&t_col("c3", 2));
        {
            let guard = bp.get_page(PageId(COLUMNS_PAGE_ID)).await.unwrap();
            guard.modify_page(|p| {
                let mut slotted = SlottedPage::new(p);
                slotted.delete_slot_by_logical_id(c2_lid).unwrap();
                slotted.delete_slot_by_logical_id(c3_lid).unwrap();
                slotted.add_slot(&shifted_c3).unwrap();
            });
        }

        cat.rewrite_column_rows_drop("t", 2, Some("c2")).await.unwrap();
        let after_first = sort_by_index(column_state(&cat, "t").await);
        assert_eq!(
            after_first,
            vec![
                ("c0".to_string(), 0),
                ("c1".to_string(), 1),
                ("c3".to_string(), 2),
                ("c4".to_string(), 3),
                ("c5".to_string(), 4),
            ],
            "every survivor must survive the partial-shift rerun with normalized ordinals, got {after_first:?}"
        );

        cat.rewrite_column_rows_drop("t", 2, Some("c2")).await.unwrap();
        let after_rerun = sort_by_index(column_state(&cat, "t").await);
        assert_eq!(
            after_rerun, after_first,
            "the rerun must converge to the same terminal state, got {after_rerun:?}"
        );
    }

    /// 干净态单次执行：删除被删列行、平移其余列、终态即目标态；单调用
    /// 即完成（现状与目标同型——S2.1 的行为锚，重跑稳定性由形态 a–c
    /// 用例承载）。
    #[tokio::test]
    async fn rewrite_clean_state_single_pass_lands_the_expected_terminal_state() {
        let (_dir, _bp, cat) = bootstrap_catalog().await;
        for (name, idx) in [("id", 0u32), ("v", 1), ("w", 2)] {
            cat.insert_column_row(&t_col(name, idx)).await.unwrap();
        }

        cat.rewrite_column_rows_drop("t", 1, Some("v")).await.unwrap();
        let state = sort_by_index(column_state(&cat, "t").await);
        assert_eq!(
            state,
            vec![("id".to_string(), 0), ("w".to_string(), 1)],
            "the clean-state single pass must delete v and shift w, got {state:?}"
        );
    }

    /// 按序号排序的列状态（等值断言前归一化比较序）。
    fn sort_by_index(mut state: Vec<(String, u32)>) -> Vec<(String, u32)> {
        state.sort_by_key(|(_, idx)| *idx);
        state
    }

    // ===========================================================================
    // fix-batch-call-arg-and-drop-rewrite Iter001（T5 slice 4 / S2.8 / D5）：
    // v1 fallback（`removed_column_name: None`）双分支 publish 层单元见证。
    // 分支一（干净态按位定位删除）承载旧行为的保持——旧签名对干净态本就
    // 按位删除，本分支是其在新签名下的保形锚；分支二（部分态不删只收敛）
    // 是行为变更，其 RED 现场由上节 T4 单元组承载（旧实现重跑误删幸存列）。
    // ===========================================================================

    /// 分支一——干净态定位删除：无名载荷 + 序号 0..n-1 连续 ⇒ 序位行即被删
    /// 列，删除并把幸存列规范平移（与旧按位实现同效）。
    #[tokio::test]
    async fn fallback_none_clean_state_locates_by_position_and_deletes() {
        let (_dir, _bp, cat) = bootstrap_catalog().await;
        for (name, idx) in [("id", 0u32), ("v", 1), ("w", 2)] {
            cat.insert_column_row(&t_col(name, idx)).await.unwrap();
        }

        let converged = cat
            .rewrite_column_rows_drop("t", 1, None)
            .await
            .unwrap();
        let names: Vec<&str> = converged.iter().map(|c| c.column_name.as_str()).collect();
        assert_eq!(
            names,
            vec!["id", "w"],
            "the clean-state fallback must delete the position row"
        );
        assert_eq!(
            sort_by_index(column_state(&cat, "t").await),
            vec![("id".to_string(), 0), ("w".to_string(), 1)],
            "the clean-state fallback must shift the survivors"
        );
    }

    /// 分支二——部分态不删只收敛：无名载荷 + 序号有洞/双副本 ⇒ 不删任何
    /// 行，只去重 + 规范重排（按位误删会删掉幸存列——T4 单元组 RED 现场）。
    #[tokio::test]
    async fn fallback_none_partial_state_normalizes_without_deleting() {
        let (_dir, _bp, cat) = bootstrap_catalog().await;
        // 洞形态：v 的行已删、平移未发生（id(0)、w(2)）⇒ 不删行、w 归位 1。
        for (name, idx) in [("id", 0u32), ("w", 2)] {
            cat.insert_column_row(&t_col(name, idx)).await.unwrap();
        }
        let converged = cat
            .rewrite_column_rows_drop("t", 1, None)
            .await
            .unwrap();
        assert_eq!(
            sort_by_index(column_state(&cat, "t").await),
            vec![("id".to_string(), 0), ("w".to_string(), 1)],
            "the hole must be normalized without deleting a survivor"
        );
        let hole_names: Vec<&str> = converged.iter().map(|c| c.column_name.as_str()).collect();
        assert_eq!(hole_names, vec!["id", "w"]);

        // 双副本形态：平移副本 + 旧副本 + 未删的被删列行——无名不可分辨，
        // 被删列行必须保留（不删行），双副本去重保最小序号。
        let (_dir2, bp2, cat2) = bootstrap_catalog().await;
        for (name, idx) in [("id", 0u32), ("v", 1), ("w", 2)] {
            cat2.insert_column_row(&t_col(name, idx)).await.unwrap();
        }
        let shifted = serialize_catalog_column_row(&t_col("w", 1));
        {
            let guard = bp2.get_page(PageId(COLUMNS_PAGE_ID)).await.unwrap();
            guard.modify_page(|p| {
                let mut slotted = SlottedPage::new(p);
                slotted.add_slot(&shifted).unwrap();
            });
        }
        let converged = cat2
            .rewrite_column_rows_drop("t", 1, None)
            .await
            .unwrap();
        let names: Vec<&str> = converged.iter().map(|c| c.column_name.as_str()).collect();
        assert_eq!(
            names,
            vec!["id", "v", "w"],
            "the unnamed fallback must not delete the possibly-dropped column row"
        );
        assert_eq!(
            sort_by_index(column_state(&cat2, "t").await),
            vec![
                ("id".to_string(), 0),
                ("v".to_string(), 1),
                ("w".to_string(), 2),
            ],
            "the duplicate w copies must collapse to one with normalized ordinals"
        );
    }
}
