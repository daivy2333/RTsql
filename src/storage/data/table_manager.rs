use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{oneshot, RwLock};

use crate::executor::Value;
use crate::storage::btree::{CatalogRootSlot, IndexManager, LEAF_NODE};
use crate::storage::catalog::{
    Catalog, CatalogColumnRow, CatalogForeignKey, CatalogKind, CatalogRow, CatalogSecondaryIndex,
    CatalogUniqueConstraint, StoredCheck, COLUMNS_PAGE_ID, COLUMNS_SYSTEM_NAME, TABLES_PAGE_ID,
    TABLES_SYSTEM_NAME,
};
use crate::storage::data_page::{
    corrupted_data_page_slot_count_error, corrupted_data_page_slot_error,
    update_version_header_in_data_page, write_tuple_to_data_page,
};
use crate::storage::free_page_rebuild::take_free_page_rebuild_fault;
use crate::storage::integrity::{check_data_page, check_tree_page, violation_summary};
use crate::storage::page_format::{
    deserialize_row, overflow, ColumnType, Key, SlottedPage, SlottedPageRef,
};
use crate::storage::page_id::PageId;
use crate::storage::{
    read_tuple_from_data_page, AsyncStorage, BufferPool, Result, RowId, StorageError,
};
use crate::transaction::VersionHeader;

/// Column schema with constraints
#[derive(Debug, Clone)]
pub struct ColumnSchema {
    /// Column name
    pub name: String,
    /// Column data type
    pub data_type: ColumnType,
    /// NOT NULL constraint
    pub not_null: bool,
    /// UNIQUE constraint
    pub unique: bool,
    /// Default value (if any)
    pub default_value: Option<Value>,
}

impl ColumnSchema {
    /// Create a new column schema with just name and type
    pub fn new(name: String, data_type: ColumnType) -> Self {
        Self {
            name,
            data_type,
            not_null: false,
            unique: false,
            default_value: None,
        }
    }

    /// Convert to tuple format for TableManager::create_table
    pub fn to_tuple(&self) -> (String, ColumnType) {
        (self.name.clone(), self.data_type.clone())
    }
}

/// MS21 Iteration 002 (D4): one user-created secondary index bound to its
/// column ordinal and live B-Tree. `name` is library-level unique; the
/// registration is persisted in the `__tables` row's secondary section
/// (creation order) and rebuilt on open via `from_root`.
#[derive(Clone)]
pub struct SecondaryIndexMeta {
    pub name: String,
    pub column_index: usize,
    pub generation: u8,
    pub extra_column_indexes: Vec<usize>,
    pub index: Arc<IndexManager>,
}

impl SecondaryIndexMeta {
    /// 用这个索引记录的世代和完整列序派生键。放不下、NULL 或列缺失时返回 `None`。
    pub(crate) fn derive_key(&self, schema: &[ColumnType], values: &[Value]) -> Option<Key> {
        Self::derive_row_key(
            schema,
            values,
            self.column_index,
            &self.extra_column_indexes,
            self.generation,
        )
    }

    pub(crate) fn derive_row_key(
        schema: &[ColumnType],
        values: &[Value],
        column_index: usize,
        extra_column_indexes: &[usize],
        generation: u8,
    ) -> Option<Key> {
        let mut columns = Vec::with_capacity(1 + extra_column_indexes.len());
        let mut picked = Vec::with_capacity(1 + extra_column_indexes.len());
        for index in std::iter::once(column_index).chain(extra_column_indexes.iter().copied()) {
            columns.push(schema.get(index)?.clone());
            picked.push(values.get(index)?.clone());
        }
        Value::derive_secondary_index_key(&columns, &picked, generation)
    }
}

/// Iter 002 T9 (change 2026-09-30-catalog-durability-and-cli-surface):
/// read-only data-page chain integrity status for the dump precheck.
/// `terminal` is the page whose `next_page_id` is 0 (`None` when a cyclic
/// `next` was detected — the walk stops there instead of hanging); `tail`
/// is the catalog-persisted chain tail. A healthy chain ends exactly at
/// `tail`: `write_tuple` advances it on every new page, `truncate` resets
/// it in place, empty tables keep `head == tail`.
pub struct DataChainStatus {
    /// Chain terminal page (`next_page_id == 0`); `None` if a cycle was hit.
    pub terminal: Option<PageId>,
    /// `next_page_id` loop detected (chain does not terminate at 0).
    pub cyclic: bool,
    /// Catalog-persisted data page tail.
    pub tail: PageId,
}

impl DataChainStatus {
    /// The chain terminates exactly at the catalog-persisted tail.
    pub fn is_complete(&self) -> bool {
        self.terminal == Some(self.tail)
    }
}

/// change 2026-10-24-open-defect-batch-storage-ddl-legacy-evidence
/// Iteration 003（design D7 / ISS25）：每表共享的「在途窄化」状态单元。
///
/// 状态与**表**绑定，不与某个 `TableMeta` 版本绑定——同一张表的任何活布局
/// 版本都指向**同一**单元（见 `TableMeta::narrowing`）。读者持有的是计划期
/// 快照（旧 `TableMeta`），因此单元必须随活布局一起被读者观察到，否则窗口
/// 内的拒绝对计划期快照失效。
///
/// change 2026-10-25-ms37-defect-ledger-closure
/// Iteration 006 / Cycle 000（T8 / ISS29）：在途状态不再由「单表一个布尔量」
/// 承载，而是由**带所有者令牌**的每表状态承载：
///
/// - `owner` = 持有者令牌（0 = 无持有者）；`try_acquire` 用 CAS 把「无持有者」
///   换成自己的令牌 ⇒ 同表的第二个窄化 DDL **取不到**令牌 ⇒ 被显式拒绝
///   （不是排队，也不是互相清除对方的在途状态）。
/// - `published` = **读者拒绝条件本身**（与既有语义一致：改写开始 ⇒ 拒绝；
///   目录窄化生效 ⇒ 恢复）。令牌只决定「谁有权改变这个状态」，**不改拒绝
///   条件本身**（拒绝窗口与既有行为逐点一致）。
/// - 清除**只**由令牌持有者执行 ⇒ 非持有者的路径不会清掉别人窗口内的读拒绝。
///
/// 纯内存状态：不持久化、不进 WAL / 目录 ⇒ 磁盘格式不变（MS36 的 G1/G2/G3
/// 兼容面不受影响）。单元不携带任何运行身份（无 hash / 指纹 / revision /
/// run-id / 时间戳）——令牌只是每表单调递增的**互斥所有权标记**。
#[derive(Debug)]
pub struct NarrowingState {
    /// 该单元所属的表名——拒绝信息据此点名表。
    table: String,
    /// 在途窄化的所有者令牌（0 = 无持有者）。
    owner: AtomicU64,
    /// 每表单调递增的令牌分配器——只作互斥所有权标记，不承载身份语义。
    next_token: AtomicU64,
    /// 是否正处于「改写已开始、目录窄化尚未生效」的窗口内（读者拒绝条件）。
    published: AtomicBool,
}

impl NarrowingState {
    /// 新建一个未发布在途状态的单元。
    pub fn new(table: impl Into<String>) -> Self {
        Self {
            table: table.into(),
            owner: AtomicU64::new(0),
            next_token: AtomicU64::new(1),
            published: AtomicBool::new(false),
        }
    }

    /// 在途窄化中——读者据此拒绝解码。
    fn is_in_flight(&self) -> bool {
        self.published.load(Ordering::SeqCst)
    }

    /// 同表加列要等这一轮窄化结束。只读：`owner != 0` 或 `published` 为真。
    /// 不改原子量，不返回令牌，不调用 `try_acquire`。
    fn add_column_must_wait(&self) -> bool {
        self.owner.load(Ordering::SeqCst) != 0 || self.published.load(Ordering::SeqCst)
    }

    /// 取得在途窄化的**所有权**：成功返回本句的令牌；该表已有持有者 ⇒ 返回
    /// `None`（调用方据此**拒绝**并发的窄化 DDL，而不是排队等待）。
    pub fn try_acquire(&self) -> Option<u64> {
        let token = self.next_token.fetch_add(1, Ordering::SeqCst);
        self.owner
            .compare_exchange(0, token, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| token)
    }

    /// 发布在途窄化（改写开始处）——**只有令牌持有者**能发布。
    pub fn publish_narrowing(&self, token: u64) -> bool {
        if self.owner.load(Ordering::SeqCst) != token {
            return false;
        }
        self.published.store(true, Ordering::SeqCst);
        true
    }

    /// 清除在途窄化（目录窄化生效后）——**只有令牌持有者**能清除 ⇒ 非持有者
    /// 的路径不会清掉别人窗口内的读拒绝（ISS29 的「重叠清除」缺陷）。
    pub fn clear_narrowing(&self, token: u64) -> bool {
        if self.owner.load(Ordering::SeqCst) != token {
            return false;
        }
        self.published.store(false, Ordering::SeqCst);
        self.owner
            .compare_exchange(token, 0, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    /// 放弃在途窄化（语句异常 / 被放弃路径）——**只有令牌持有者**能放弃。
    pub fn release(&self, token: u64) -> bool {
        self.clear_narrowing(token)
    }

    /// 读者侧检查：窗口内拒绝解码，点名该表正在被修改。
    ///
    /// 拒绝面按**表**（不是按库 / 全局）：未改写的表不受影响。
    pub fn ensure_readable(&self) -> Result<()> {
        if self.is_in_flight() {
            return Err(StorageError::ExecutionError(format!(
                "table '{}' is being modified by an in-flight ALTER TABLE DROP COLUMN; read refused",
                self.table
            )));
        }
        Ok(())
    }
}

/// change 2026-10-24-open-defect-batch-storage-ddl-legacy-evidence
/// Iteration 003（design D7 / ISS25）：`ALTER TABLE DROP COLUMN` 的语句作用域
/// 守卫——语句异常或被放弃（语句 future 被丢弃）时清除该表的「在途窄化」状态。
///
/// 守卫在改写开始处（发布点）创建，随 [`PendingColumnDrop`] 一路活到语句结束：
/// 正常路径由 `apply_column_drop` 在目录窄化生效后清除；异常 / 放弃路径由守卫
/// 析构兜底清除 ⇒ 该表不会因失败的 DDL 而永久不可读（那比 ISS25 原缺陷更
/// 严重）。守卫不携带任何运行身份。
///
/// change 2026-10-25-ms37-defect-ledger-closure
/// Iteration 006 / Cycle 000（T8 / ISS29）：守卫持有**令牌**——只有令牌持有者
/// 能改变该表的在途窄化状态（发布 / 清除 / 放弃）。
pub struct NarrowingGuard {
    state: Arc<NarrowingState>,
    /// 本句持有的令牌——只有它能清除该表的在途窄化状态。
    token: u64,
    /// 析构时的处置（`RELEASE` / `KEEP` / `CLEARED`）。
    disposition: AtomicU8,
}

/// 析构时清除在途窄化状态（语句异常 / 被放弃路径）⇒ 读者恢复正常。
const DISPOSITION_RELEASE: u8 = 0;
/// 析构时**保留**在途窄化状态（发布失败路径）⇒ 读者继续被拒绝，不得退化为
/// 「按旧布局错读」（D2 M2 的已知代价）。
const DISPOSITION_KEEP: u8 = 1;
/// 析构时不做任何事（目录窄化已生效，状态已清除）。
const DISPOSITION_CLEARED: u8 = 2;

impl NarrowingGuard {
    fn new(state: Arc<NarrowingState>, token: u64) -> Self {
        Self {
            state,
            token,
            disposition: AtomicU8::new(DISPOSITION_RELEASE),
        }
    }

    /// 目录窄化已生效 ⇒ 清除在途窄化状态（读者恢复正常）。
    ///
    /// 只有令牌持有者能清除——非持有者的清除无效，窗口内的读拒绝保持。
    pub fn clear_narrowing(&self) -> bool {
        let cleared = self.state.clear_narrowing(self.token);
        if cleared {
            self.disposition
                .store(DISPOSITION_CLEARED, Ordering::SeqCst);
        }
        cleared
    }

    /// 发布失败 ⇒ 保留在途窄化状态（读者继续被拒绝）。
    ///
    /// 已提交的数据面不回滚、已提交的语句不改判为失败 ⇒ 目录窄化留待下次
    /// 恢复期发布（意图记录留在 WAL 中）。
    pub fn keep_narrowing(&self) {
        self.disposition.store(DISPOSITION_KEEP, Ordering::SeqCst);
    }
}

impl Drop for NarrowingGuard {
    fn drop(&mut self) {
        // 语句异常 / 被放弃时的兜底清除——正常路径已由 `apply_column_drop`
        // 清除（幂等）。发布失败（`KEEP`）⇒ 保留在途窄化状态（读者继续被
        // 拒绝）；已清除（`CLEARED`）⇒ 析构无事可做。
        if self.disposition.load(Ordering::SeqCst) == DISPOSITION_RELEASE {
            self.state.release(self.token);
        }
    }
}

/// change 2026-10-25-ms37-defect-ledger-closure
/// Iteration 006 / Cycle 000（T6）：从旧 `TableMeta` 推出**窄化后**的
/// `TableMeta`——正常路径（`alter_drop_column` 的数据面改写）与恢复期发布
/// （`publish_column_narrowing`）共用的**单一**实现。
///
/// 只做**布局推导**（列序 / NOT NULL / DEFAULT / 索引序位），不动数据页：
/// 键树是按值组织的，内容不动，只有序位记账移动。
///
/// `data_page_tail` 取调用时刻的活尾部——改写路径在改写**之后**另行同步
/// （改写期间活尾部会前进）；恢复期发布在改写已落盘之后调用，取到的即是
/// 真实链尾。
/// `checks` 参数（MS63 Iter003 / D13）：窄化后布局携带的 CHECK 约束清单——
/// 正常路径传计划臂算出的存活清单，恢复期发布传意图记录携带的清单（未
/// 携带时传旧布局清单保持原样）。清单由调用方全链同步，本函数只装入。
fn narrowed_meta(old: &Arc<TableMeta>, removed: usize, checks: Vec<StoredCheck>) -> Arc<TableMeta> {
    let new_columns: Vec<(String, ColumnType)> = old
        .columns
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != removed)
        .map(|(_, c)| c.clone())
        .collect();
    let new_not_null: Vec<bool> = old
        .not_null
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != removed)
        .map(|(_, v)| *v)
        .collect();
    let new_defaults: Vec<Option<Value>> = old
        .defaults
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != removed)
        .map(|(_, v)| v.clone())
        .collect();
    let new_pk_index = if old.pk_index > removed {
        old.pk_index - 1
    } else {
        old.pk_index
    };
    let new_unique_indexes: Vec<UniqueIndexMeta> = old
        .unique_indexes
        .iter()
        // MS66（D5）：多列承载——键列引用被删列的条目整体剔除；其余条目
        // 逐列平移（positional 单列条目同面）。
        .filter(|entry| !entry.columns.contains(&removed))
        .map(|entry| UniqueIndexMeta {
            columns: entry
                .columns
                .iter()
                .map(|idx| if *idx > removed { idx - 1 } else { *idx })
                .collect(),
            index: entry.index.clone(),
            slot: entry.slot.clone(),
        })
        .collect();
    let new_secondary_indexes: Vec<SecondaryIndexMeta> = old
        .secondary_indexes
        .iter()
        .filter(|s| s.column_index != removed && !s.extra_column_indexes.contains(&removed))
        .map(|s| SecondaryIndexMeta {
            name: s.name.clone(),
            column_index: if s.column_index > removed {
                s.column_index - 1
            } else {
                s.column_index
            },
            generation: s.generation,
            extra_column_indexes: s
                .extra_column_indexes
                .iter()
                .map(|index| if *index > removed { index - 1 } else { *index })
                .collect(),
            index: s.index.clone(),
        })
        .collect();
    // MS65 Iter001（D4）：FK 子列序号随列清单平移（被删列本身是 FK 列的
    // 形态由计划臂/执行臂点名拒绝，此处不达；自引用声明的父列序号是同一
    // 张表的列位，同面平移）。
    let new_foreign_keys: Vec<ForeignKeyMeta> = old
        .foreign_keys
        .iter()
        .map(|fk| {
            let shift = |idx: usize| if idx > removed { idx - 1 } else { idx };
            ForeignKeyMeta {
                name: fk.name.clone(),
                columns: fk.columns.iter().copied().map(shift).collect(),
                parent_table: fk.parent_table.clone(),
                parent_columns: if fk.parent_table == old.name {
                    fk.parent_columns.iter().copied().map(shift).collect()
                } else {
                    fk.parent_columns.clone()
                },
                on_delete: fk.on_delete,
                on_update: fk.on_update,
            }
        })
        .collect();
    Arc::new(TableMeta {
        name: old.name.clone(),
        columns: new_columns,
        not_null: new_not_null,
        defaults: new_defaults,
        pk_column: old.pk_column.clone(),
        pk_index: new_pk_index,
        explicit_primary_key: old.explicit_primary_key,
        index_manager: old.index_manager.clone(),
        unique_indexes: new_unique_indexes,
        secondary_indexes: new_secondary_indexes,
        data_page_head: old.data_page_head,
        data_page_tail: Mutex::new(*old.data_page_tail.lock().unwrap()),
        // Iteration 003（D7）：同一张表的活布局版本共享同一状态单元。
        narrowing: old.narrowing.clone(),
        // MS61 Iteration 001（T5-b/T5-c）：自增标记与计数器单元同表共享。
        auto_increment: old.auto_increment,
        auto_increment_counter: old.auto_increment_counter.clone(),
        // MS63：窄化布局的 CHECK 约束文本清单由调用方传入——正常路径为
        // 存活清单（被引用约束已连带移除，R10），恢复期发布为意图携带清单。
        checks,
        // MS65 Iter001（D4）：FK 子列序位随列清单平移（自引用父列同面）。
        foreign_keys: new_foreign_keys,
    })
}

/// fix-batch-call-arg-and-drop-rewrite Iter001（D4 活布局推导）：从改写返回
/// 的**收敛列定义**推导窄化后的 `TableMeta`——重跑入口
/// （`publish_column_narrowing`）的统一安装臂。
///
/// columns/not_null/defaults 取收敛定义（`converged` 按最终序号升序，改写
/// 保证）；pk 按列名在收敛定义中定位；UNIQUE / 二级索引序位以列名重算
/// （列已不在收敛定义中的条目按 [`narrowed_meta`] 的「引用被删列即剔除」
/// 同型剔除）；树/根/页链/narrowing/自增等身份资源从既有 meta 携带。
///
/// 干净态下推导结果与 `narrowed_meta(old, removed, checks)` 逐字段一致
/// （列向量/序位同位、身份资源同一批 Arc）⇒ 既有恢复回归可观察行为不变；
/// 部分中间态（跨页部分平移、洞/重复序位）下本臂以收敛定义为准——
/// `open_or_init` 重建的按位布局不可信（D4 step 5 自己的推导理由），统一
/// 推导是该理由的最小完备落实。
fn converged_meta(
    old: &Arc<TableMeta>,
    converged: &[CatalogColumnRow],
    checks: Vec<StoredCheck>,
) -> Arc<TableMeta> {
    let position_of = |name: &str| {
        converged
            .iter()
            .position(|c| c.column_name == name)
    };
    let columns: Vec<(String, ColumnType)> = converged
        .iter()
        .map(|c| (c.column_name.clone(), c.column_type.clone()))
        .collect();
    let not_null: Vec<bool> = converged.iter().map(|c| c.not_null).collect();
    let defaults: Vec<Option<Value>> = converged.iter().map(|c| c.default_value.clone()).collect();
    // pk 按列名定位；名字意外缺失（陈旧意图收敛的防御臂，收敛门通过时
    // 不可达）保持旧序位界内截断，不 panic。
    let pk_index = position_of(&old.pk_column).unwrap_or_else(|| {
        old.pk_index.min(columns.len().saturating_sub(1))
    });
    // UNIQUE：按列名重算序位——positional 单列条目升序重排（与 catalog 行
    // unique_roots 的「升序合格列」序一致）；扩展多列条目保持相对序（与
    // catalog 扩展节登记序一致），键列任一列不在收敛定义中即剔除。
    let mut positional: Vec<(usize, UniqueIndexMeta)> = old
        .unique_indexes
        .iter()
        .filter_map(|entry| {
            if !matches!(entry.slot, CatalogRootSlot::Unique { .. }) {
                return None;
            }
            let name = old.columns.get(entry.columns[0])?.0.clone();
            let new_idx = position_of(&name)?;
            Some((
                new_idx,
                UniqueIndexMeta {
                    columns: vec![new_idx],
                    index: entry.index.clone(),
                    slot: entry.slot.clone(),
                },
            ))
        })
        .collect();
    positional.sort_by_key(|(idx, _)| *idx);
    let mut unique_indexes: Vec<UniqueIndexMeta> =
        positional.into_iter().map(|(_, entry)| entry).collect();
    let extended = old.unique_indexes.iter().filter_map(|entry| {
        if !matches!(entry.slot, CatalogRootSlot::UniqueConstraint { .. }) {
            return None;
        }
        let mut columns = Vec::with_capacity(entry.columns.len());
        for &idx in &entry.columns {
            let name = old.columns.get(idx)?.0.clone();
            columns.push(position_of(&name)?);
        }
        Some(UniqueIndexMeta {
            columns,
            index: entry.index.clone(),
            slot: entry.slot.clone(),
        })
    });
    unique_indexes.extend(extended);
    // 二级索引：保持创建序，主列与额外列序位按名重算；引用了已不在收敛
    // 定义中的列的条目剔除（narrowed_meta 同型）。
    let secondary_indexes: Vec<SecondaryIndexMeta> = old
        .secondary_indexes
        .iter()
        .filter_map(|s| {
            let column_index = position_of(&old.columns.get(s.column_index)?.0)?;
            let mut extra_column_indexes = Vec::with_capacity(s.extra_column_indexes.len());
            for &index in &s.extra_column_indexes {
                extra_column_indexes.push(position_of(&old.columns.get(index)?.0)?);
            }
            Some(SecondaryIndexMeta {
                name: s.name.clone(),
                column_index,
                generation: s.generation,
                extra_column_indexes,
                index: s.index.clone(),
            })
        })
        .collect();
    // MS65 Iter001（D4）：FK 子列序位按名重算（收敛定义序）；子列任一列
    // 不在收敛定义中的条目剔除（unique/secondary「引用被删列即剔除」同型
    // ——FK 列被删的形态在正常路径被点名拒绝，此处只收敛恢复中间态）。
    // 自引用声明的父列序位同面重算；他表父列序位不受本表窄化影响。
    let foreign_keys: Vec<ForeignKeyMeta> = old
        .foreign_keys
        .iter()
        .filter_map(|fk| {
            let mut columns = Vec::with_capacity(fk.columns.len());
            for &idx in &fk.columns {
                let name = old.columns.get(idx)?.0.clone();
                columns.push(position_of(&name)?);
            }
            let parent_columns = if fk.parent_table == old.name {
                let mut remapped = Vec::with_capacity(fk.parent_columns.len());
                for &idx in &fk.parent_columns {
                    let name = old.columns.get(idx)?.0.clone();
                    remapped.push(position_of(&name)?);
                }
                remapped
            } else {
                fk.parent_columns.clone()
            };
            Some(ForeignKeyMeta {
                name: fk.name.clone(),
                columns,
                parent_table: fk.parent_table.clone(),
                parent_columns,
                on_delete: fk.on_delete,
                on_update: fk.on_update,
            })
        })
        .collect();
    Arc::new(TableMeta {
        name: old.name.clone(),
        columns,
        not_null,
        defaults,
        pk_column: old.pk_column.clone(),
        pk_index,
        explicit_primary_key: old.explicit_primary_key,
        index_manager: old.index_manager.clone(),
        unique_indexes,
        secondary_indexes,
        data_page_head: old.data_page_head,
        data_page_tail: Mutex::new(*old.data_page_tail.lock().unwrap()),
        // 迭代 003（D7）：同一张表的活布局版本共享同一状态单元。
        narrowing: old.narrowing.clone(),
        // MS61 Iteration 001（T5-b/T5-c）：自增标记与计数器单元同表共享。
        auto_increment: old.auto_increment,
        auto_increment_counter: old.auto_increment_counter.clone(),
        checks,
        foreign_keys,
    })
}

/// MS61 Iteration 001（T5-c/D7）：AUTOINCREMENT 计数器状态。计数器不写入
/// 任何持久结构（D7）——重启后从已提交表内容惰性推导（首次分配/推进时）。
#[derive(Debug, Clone, Copy)]
pub enum AutoIncrementCounter {
    /// 未推导：本会话尚未对该表做过任何分配或推进；首次需要时从 PK 索引
    /// 已提交键值推导。
    Unseeded,
    /// 就绪：下一次自动分配值。
    Ready(i64),
    /// 耗尽：越过 i64::MAX；后续分配尝试点名 `AutoIncrementOverflow`。
    Exhausted,
}

/// 就绪值 `value` 的后继：`value + 1`（checked；溢出即耗尽）。
fn auto_increment_advance_from(value: i64) -> AutoIncrementCounter {
    match value.checked_add(1) {
        Some(n) => AutoIncrementCounter::Ready(n),
        None => AutoIncrementCounter::Exhausted,
    }
}

/// MS66 Iteration 002 (D5/D6): one registered UNIQUE constraint — the unified
/// multi-column carrying form. Positional INT single-column uniques carry a
/// single-element `columns` list bound to `CatalogRootSlot::Unique`; extended
/// registrations (non-INT single-column and composite `UNIQUE(a, b)`) carry
/// their full key-column list bound to `CatalogRootSlot::UniqueConstraint`.
/// Every consumer derives and verifies through `columns` — one code path, no
/// INT-specific second loop.
#[derive(Clone)]
pub struct UniqueIndexMeta {
    /// Key columns (ascending ordinals; single element for positional
    /// uniques).
    pub columns: Vec<usize>,
    pub index: Arc<IndexManager>,
    /// Catalog slot this tree's root persists to — positional registrations
    /// write `unique_roots[ordinal]`, extended registrations write the
    /// extended-constraints section `[ordinal]` (two independent ordinal
    /// spaces, both aligned with the catalog row sections).
    pub slot: CatalogRootSlot,
}

/// MS65 Iteration 001（D4）：一条外键声明的内存投影——列以序号承载（子列
/// 序号相对本表 `columns`，父列序号相对父表 `columns`；声明序）。目录 FK
/// 节是其唯一权威（`__tables` 行尾段），本结构随建表写入、open 读回；无
/// FK 表与旧行读空。列序号在写入/open 两侧按列清单守卫（越界 Internal
/// 点名——ext 唯一节先例同型）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForeignKeyMeta {
    /// 约束名（用户名或自动名，建表期已消歧；与 CHECK 共享命名空间）。
    pub name: String,
    /// 子表 FK 列序号（本表 `columns` 下标，声明序）。
    pub columns: Vec<usize>,
    /// 被引用父表名（小写归一；自引用 = 本表名）。
    pub parent_table: String,
    /// 父表被引用列序号（父表 `columns` 下标，声明序）。
    pub parent_columns: Vec<usize>,
    pub on_delete: crate::storage::catalog::StoredReferentialAction,
    pub on_update: crate::storage::catalog::StoredReferentialAction,
}

/// MS65 Iter003（T11/T12）：带约束 ADD COLUMN 的语句前目录面快照——unique
/// 双轨节、FK 尾段与 pk 身份的 catalog 行原文。提交点失败补偿与放弃回退按
/// 原文整体回写（`restore_pk`/`restore_fk` 标记本语句写入了对应面；未写入
/// 时不做同值重写，补偿序列保持最小触碰）。
struct AddColumnSectionSnapshot {
    unique_constraints: Vec<CatalogUniqueConstraint>,
    unique_roots: Vec<u32>,
    foreign_keys: Vec<CatalogForeignKey>,
    pk_column: String,
    pk_index: u32,
    index_root_page_id: u32,
    explicit_primary_key: bool,
    restore_pk: bool,
    restore_fk: bool,
}

/// Table metadata: schema, primary key, per-table index, data page chain.
pub struct TableMeta {
    pub name: String,
    pub columns: Vec<(String, ColumnType)>,
    /// MS23: per-column NOT NULL flags, index-aligned with `columns`.
    /// Catalog-persisted; enforced by the INSERT/UPDATE write paths.
    pub not_null: Vec<bool>,
    pub pk_column: String,
    pub pk_index: usize,
    /// True only when CREATE TABLE wrote `PRIMARY KEY`. Implicit first-column
    /// keys and legacy catalog rows stay false.
    pub explicit_primary_key: bool,
    pub index_manager: Arc<IndexManager>,
    /// MS23 Iteration 001 (2.3/D5) + MS66 Iteration 002 (D5): registered
    /// UNIQUE constraints in the unified multi-column form — positional
    /// entries first (ascending column order, the `unique_roots` section
    /// order), extended entries after (section order). PK-declared UNIQUE
    /// consumes the PK index's existing uniqueness and never appears here.
    /// Empty for tables without registered constraints and for legacy rows
    /// (no trailing catalog sections) — flag-only semantics, no enforcement.
    pub unique_indexes: Vec<UniqueIndexMeta>,
    /// MS21 Iteration 002 (D4): user-created secondary indexes in creation
    /// order — the same order the catalog row persists the secondary
    /// section in. Empty for tables without secondary indexes and for
    /// legacy rows (no trailing catalog section).
    pub secondary_indexes: Vec<SecondaryIndexMeta>,
    /// MS24 Iteration 000 (D1): per-column declared DEFAULT literals,
    /// index-aligned with `columns` (`None` = no default). Catalog-persisted
    /// via the column row's DEFAULT tail section; consumed by the planner's
    /// subset-INSERT fill channel. Empty-`Option` for legacy rows.
    pub defaults: Vec<Option<Value>>,
    pub data_page_head: PageId,
    pub data_page_tail: Mutex<PageId>,
    /// change 2026-10-24-open-defect-batch-storage-ddl-legacy-evidence
    /// Iteration 003（design D7 / ISS25）：该表的「在途窄化」状态单元。
    ///
    /// 同一张表的任何活布局版本共享**同一**单元——包括 `ALTER TABLE DROP
    /// COLUMN` 产出的窄化副本（`new_meta`）与目录窄化生效后接管活布局的新
    /// 版本 ⇒ 计划期快照（旧 `TableMeta`）也能观察到窗口内状态。
    pub narrowing: Arc<NarrowingState>,
    /// MS61 Iteration 001（T5-b）：AUTOINCREMENT 主键标记（catalog 尾段
    /// 持久，compat 读缺段 false）。false 时分配臂整体不可达。
    pub auto_increment: bool,
    /// MS61 Iteration 001（T5-c/D7）：AUTOINCREMENT 计数器共享单元。同一张
    /// 表的所有活布局版本共享同一单元（narrowing 先例同型）；新建路径
    /// （create / open_or_init）给全新未推导单元。
    pub auto_increment_counter: Arc<Mutex<AutoIncrementCounter>>,
    /// MS63（design D5/D6）：声明式 CHECK 约束文本清单（声明序）。纯数据
    /// （M21 层向：编译产物只活在 plan 节点）；catalog 尾段持久，open 重建；
    /// 无约束表与旧行读空。
    pub checks: Vec<StoredCheck>,
    /// MS65 Iteration 001（D4）：外键声明清单（声明序，列序号形态）。
    /// catalog FK 尾段持久，open 读回；无 FK 表与旧行读空。
    pub foreign_keys: Vec<ForeignKeyMeta>,
}

impl TableMeta {
    /// MS61 Iteration 001（T5-c）：AUTOINCREMENT 主键位分派（InsertExecutor /
    /// UpsertExecutor 同位分配臂调用，仅 `auto_increment == true` 的表）。
    /// 返回 `Some(v)` 时调用方把主键位值替换为 `Value::Int(v)`（NULL 分配）；
    /// 返回 `None` 时主键位值不变——显式 Int 已推进计数器；其他变体不触碰，
    /// 后续 INT 键位门照旧拒绝。
    pub(crate) async fn auto_increment_assign(&self, pk_value: &Value) -> Result<Option<i64>> {
        match pk_value {
            Value::Null => Ok(Some(self.auto_increment_allocate().await?)),
            Value::Int(v) => {
                self.auto_increment_advance(*v).await?;
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    /// 分配下一自增值。单元未推导时先从 PK 索引推导（本会话已插入的键也在
    /// 索引内——推导同时覆盖已提交值与会话内未提交值）；分配值越过
    /// i64::MAX（含耗尽态分配尝试）点名 `AutoIncrementOverflow`。分配先于
    /// 该行任何写入，错误即语句零副作用。
    async fn auto_increment_allocate(&self) -> Result<i64> {
        {
            let mut unit = self.auto_increment_counter.lock().unwrap();
            match *unit {
                AutoIncrementCounter::Ready(next) => {
                    *unit = auto_increment_advance_from(next);
                    return Ok(next);
                }
                AutoIncrementCounter::Exhausted => {
                    return Err(StorageError::AutoIncrementOverflow {
                        table: self.name.clone(),
                    });
                }
                AutoIncrementCounter::Unseeded => {}
            }
        }
        let derived = self.auto_increment_derive().await?;
        let mut unit = self.auto_increment_counter.lock().unwrap();
        // 二次检查：推导期间另一路径可能已安装就绪值——按就绪值分配。
        let next = match *unit {
            AutoIncrementCounter::Ready(installed) => installed,
            _ => match derived {
                Some(n) => n,
                None => {
                    *unit = AutoIncrementCounter::Exhausted;
                    return Err(StorageError::AutoIncrementOverflow {
                        table: self.name.clone(),
                    });
                }
            },
        };
        *unit = auto_increment_advance_from(next);
        Ok(next)
    }

    /// 显式 Int 主键值推进计数器：`next = max(next, explicit + 1)`；
    /// `explicit + 1` 溢出即耗尽（语句本身成功——显式 i64::MAX 可插入）。
    /// 未推导时先推导——不推导的会话内小显式值会把计数器锁在已提交大值
    /// 之下，后续分配撞已提交值（违反「已提交值不再分配」硬约束）。
    async fn auto_increment_advance(&self, explicit: i64) -> Result<()> {
        {
            let mut unit = self.auto_increment_counter.lock().unwrap();
            if let AutoIncrementCounter::Ready(next) = *unit {
                if let Some(candidate) = explicit.checked_add(1) {
                    if candidate > next {
                        *unit = AutoIncrementCounter::Ready(candidate);
                    }
                } else {
                    *unit = AutoIncrementCounter::Exhausted;
                }
                return Ok(());
            }
            if matches!(*unit, AutoIncrementCounter::Exhausted) {
                return Ok(());
            }
        }
        let derived = self.auto_increment_derive().await?;
        let mut unit = self.auto_increment_counter.lock().unwrap();
        if let AutoIncrementCounter::Ready(next) = *unit {
            // 推导期间已被另一路径安装：按就绪值推进。
            if let Some(candidate) = explicit.checked_add(1) {
                if candidate > next {
                    *unit = AutoIncrementCounter::Ready(candidate);
                }
            } else {
                *unit = AutoIncrementCounter::Exhausted;
            }
            return Ok(());
        }
        let next = match derived {
            Some(n) => n,
            None => {
                // 树内最大值已是 i64::MAX：耗尽（显式值可插入，分配必点名）。
                *unit = AutoIncrementCounter::Exhausted;
                return Ok(());
            }
        };
        let next = match explicit.checked_add(1) {
            Some(candidate) => candidate.max(next),
            None => {
                // 显式值 i64::MAX：耗尽（显式值可插入，分配必点名）。
                *unit = AutoIncrementCounter::Exhausted;
                return Ok(());
            }
        };
        *unit = AutoIncrementCounter::Ready(next);
        Ok(())
    }

    /// 推导下一分配基值：PK 索引逐键解码前 8 字节大端 i64 取数值最大，
    /// `next = max + 1`（空树 = 1）；max 为 i64::MAX 时返回 `None`（耗尽）。
    /// 负值键的字节序与数值序不一致，必须逐键解码取数值最大，不能依赖
    /// `scan_all` 的键升序取末位（D7）。
    async fn auto_increment_derive(&self) -> Result<Option<i64>> {
        let mut max: Option<i64> = None;
        for (key, _) in self.index_manager.scan_all().await? {
            if key.len() < 8 {
                continue;
            }
            let value = i64::from_be_bytes(key[..8].try_into().expect("8-byte key prefix"));
            if max.map_or(true, |m| value > m) {
                max = Some(value);
            }
        }
        // 空树（无已提交键）⇒ next = 1；max = i64::MAX ⇒ checked_add 为
        // None（耗尽）。两种 None 语义在此分岔，不得合并。
        Ok(match max {
            None => Some(1),
            Some(m) => m.checked_add(1),
        })
    }
}

/// change 2026-10-24-ms34-issue-fix-index-atomicity-and-ddl-catalog /
/// Iteration 001 (D5, ISS21): a completed `ALTER TABLE DROP COLUMN`'s catalog
/// change, produced by [`TableManager::alter_drop_column`] and applied at the
/// statement's commit point by [`TableManager::apply_column_drop`].
///
/// The narrowing is deliberately NOT part of the statement's transactional
/// body: an abandoned or failed DDL must leave no catalog-side change. The
/// pending change carries everything the application step needs — the table,
/// the dropped column's full catalog definition (with its original ordinal)
/// and the column count the table must advertise afterwards.
pub struct PendingColumnDrop {
    /// The table the drop applies to.
    pub table: String,
    /// The dropped column's catalog definition; `column_index` holds its
    /// original ordinal.
    pub removed_column: CatalogColumnRow,
    /// The column count the table must advertise once the drop is applied.
    pub new_column_count: u32,
    /// change 2026-10-24-open-defect-batch-storage-ddl-legacy-evidence
    /// Iteration 003（design D7 / ISS25）：语句作用域守卫——本 pending 值被
    /// 丢弃（语句异常 / 被放弃）时清除在途窄化状态。
    ///
    /// change 2026-10-25-ms37-defect-ledger-closure
    /// Iteration 006 / Cycle 000（T8）：守卫持有**令牌**——只有令牌持有者能
    /// 改变该表的在途窄化状态。
    _narrowing_guard: NarrowingGuard,
    /// 取得令牌时算出、并在返回前同步过 `data_page_tail` 的那一份布局。
    /// 正常路径发布安装这一份，不再按发布当时的活布局重算。
    narrowed_layout: Arc<TableMeta>,
}

impl PendingColumnDrop {
    /// 目录窄化已生效 ⇒ 清除该表在途窄化状态（**只有令牌持有者**能清除）。
    fn clear_narrowing(&self) -> bool {
        self._narrowing_guard.clear_narrowing()
    }

    /// 发布失败 ⇒ **保留**该表在途窄化状态（读者继续被拒绝）。
    fn keep_narrowing(&self) {
        self._narrowing_guard.keep_narrowing();
    }
}

impl TableMeta {
    /// Garbage collect old committed versions (M10 GC).
    ///
    /// The primary-key index still supplies one chain per indexed head. A
    /// second pass finds chain heads that are not indexed because their
    /// primary-key value has no key, and collects those chains with the same
    /// committed-and-not-head rule. An indexed head reached from a keyless
    /// chain is left in place and ends that chain.
    ///
    /// Returns the number of versions cleaned up.
    pub async fn gc_table(&self, buffer_pool: &BufferPool) -> Result<usize> {
        let mut cleaned_count = 0;

        let all_entries = self.index_manager.scan_all().await?;
        let index_heads: HashSet<RowId> = all_entries.iter().map(|(_, row_id)| *row_id).collect();

        for (_key, row_id) in all_entries {
            cleaned_count += delete_committed_old_versions(buffer_pool, row_id, None).await?;
        }

        for head in self.keyless_chain_heads(buffer_pool, &index_heads).await? {
            cleaned_count +=
                delete_committed_old_versions(buffer_pool, head, Some(&index_heads)).await?;
        }

        Ok(cleaned_count)
    }

    /// Chain heads on the data-page list whose primary-key value has no index
    /// key. A slot pointed to by a live `next_version`, an index head, an
    /// aborted version, or a tombstone is not a head.
    async fn keyless_chain_heads(
        &self,
        buffer_pool: &BufferPool,
        index_heads: &HashSet<RowId>,
    ) -> Result<Vec<RowId>> {
        let schema: Vec<ColumnType> = self
            .columns
            .iter()
            .map(|(_, column_type)| column_type.clone())
            .collect();

        struct SeenSlot {
            row_id: RowId,
            create_tx_id: u64,
            deleted: bool,
            pointed_target: Option<RowId>,
        }

        let mut seen = Vec::new();
        let mut page_id = Some(self.data_page_head);
        while let Some(pid) = page_id {
            let (next_page, page_slots) = buffer_pool
                .with_page_data(pid, |data| -> Result<(u32, Vec<SeenSlot>)> {
                    let slotted = SlottedPageRef::new(data);
                    if slotted.slot_count_exceeds_capacity() {
                        return Err(corrupted_data_page_slot_count_error(
                            pid.0,
                            slotted.slot_count(),
                        ));
                    }
                    let mut page_slots = Vec::new();
                    for index in 0..slotted.slot_count() {
                        let Some(slot) = slotted.get_slot(index) else {
                            continue;
                        };
                        let slot_data = slotted
                            .get_slot_data_checked(&slot)
                            .ok_or_else(|| corrupted_data_page_slot_error(pid.0, index, &slot))?;
                        if slot_data.len() < VersionHeader::SIZE {
                            continue;
                        }
                        let Some(header) =
                            VersionHeader::from_bytes(&slot_data[..VersionHeader::SIZE])
                        else {
                            continue;
                        };
                        let pointed_target = if header.create_tx_id() != 0 {
                            header.next_version()
                        } else {
                            None
                        };
                        page_slots.push(SeenSlot {
                            row_id: RowId::new(pid.0 as u32, slot.logical_id),
                            create_tx_id: header.create_tx_id(),
                            deleted: header.is_deleted(),
                            pointed_target,
                        });
                    }
                    Ok((slotted.header().next_page_id, page_slots))
                })
                .await?;
            seen.extend(page_slots);
            page_id = if next_page == 0 {
                None
            } else {
                Some(PageId(next_page as u64))
            };
        }

        let mut pointed = HashSet::new();
        for slot in &seen {
            if let Some(target) = slot.pointed_target {
                pointed.insert(target);
            }
        }

        let mut heads = Vec::new();
        for slot in &seen {
            if pointed.contains(&slot.row_id)
                || index_heads.contains(&slot.row_id)
                || slot.create_tx_id == 0
                || slot.deleted
            {
                continue;
            }
            let bytes = read_tuple_from_data_page(buffer_pool, slot.row_id, |_header, bytes| {
                Ok(bytes.to_vec())
            })
            .await?;
            let values = deserialize_row(&bytes, &schema, &self.defaults)?;
            // MS66（T5）：键控判定按显式性分支——显式主键（含非 INT 类型）经
            // 统一派生入口派生，可派生即为键控链头（回收走索引链语义，既有多
            // 版本回收对其成立）；隐式首列主键通道保持 `to_key`（A1/S17）。
            // NULL 键位 / NaN 不可派生 → 无键链头，语义不变。
            let pk_value = &values[self.pk_index];
            let keyed = if self.explicit_primary_key {
                crate::executor::Value::derive_index_key(
                    std::slice::from_ref(&self.columns[self.pk_index].1),
                    std::slice::from_ref(pk_value),
                )
                .is_some()
            } else {
                pk_value.to_key().is_some()
            };
            if !keyed {
                heads.push(slot.row_id);
            }
        }
        Ok(heads)
    }
}

/// Delete committed versions on the chain that starts at `row_id`, excluding
/// `row_id` itself. `stop_at_index_heads` ends a keyless chain when it reaches
/// a primary-key index head: that slot is not deleted, and neither is anything
/// further down the chain. The indexed pass passes `None` and keeps the
/// original rule `commit_tx_id().is_some() && current_id != row_id`.
async fn delete_committed_old_versions(
    buffer_pool: &BufferPool,
    row_id: RowId,
    stop_at_index_heads: Option<&HashSet<RowId>>,
) -> Result<usize> {
    let mut current = Some(row_id);
    let mut old_versions = Vec::new();

    while let Some(current_id) = current {
        if current_id != row_id
            && stop_at_index_heads.is_some_and(|heads| heads.contains(&current_id))
        {
            break;
        }

        let header = buffer_pool.read_version_header(current_id).await?;
        if header.commit_tx_id().is_some() && current_id != row_id {
            old_versions.push(current_id);
        }
        current = header.next_version();
    }

    let mut cleaned_count = 0;
    for old_id in old_versions {
        crate::storage::delete_tuple_from_data_page(buffer_pool, old_id).await?;
        cleaned_count += 1;
    }
    Ok(cleaned_count)
}

/// Manages table schemas and per-table metadata.
///
/// MS07-T01: schemas are now persisted to disk via `Catalog`; an
/// in-memory `RwLock<HashMap<...>>` cache shadows the catalog for
/// read-heavy paths. On `Database::open`, the cache is rebuilt by
/// `open_or_init`.
pub struct TableManager {
    tables: RwLock<HashMap<String, Arc<TableMeta>>>,
    buffer_pool: Arc<BufferPool>,
    catalog: Arc<Catalog>,
    /// MS35 (`free-page-lifecycle` R2): the persisted directory as read at
    /// open time (before crash recovery). Empty until `open_or_init` runs.
    persisted_catalog_rows: RwLock<Vec<CatalogRow>>,
    /// change 2026-10-25-ms37-defect-ledger-closure
    /// Iteration 006 / Cycle 000（T6 / M5）：**已提交但尚未发布**的窄化意图
    /// 登记面（按表登记一项）。
    ///
    /// 登记时机 = 该窄化 DDL 的事务**提交成功**之后、目录窄化发布之前。
    /// 登记用途 = checkpoint 判定：存在登记时 checkpoint **不得**让该意图
    /// 随 WAL 截断丢失（先发布在途窄化，再让 checkpoint 截断）。
    ///
    /// 纯内存登记面：不持久化、不进 WAL / 目录 ⇒ 磁盘格式不变。
    committed_narrowings: Mutex<HashMap<String, CommittedNarrowing>>,
    /// MS65 Iter002（T10/R11）：已提交未收敛的表改名意图登记——checkpoint
    /// 截断 WAL 前先收敛并撤回（`committed_narrowings` 先例同型）。键 = 旧
    /// 表名。
    committed_renames: Mutex<HashMap<String, CommittedRename>>,
}

/// change 2026-10-25-ms37-defect-ledger-closure
/// Iteration 006 / Cycle 000（T6 / M5）：一条**已提交但尚未发布**的窄化意图。
#[derive(Debug, Clone)]
pub struct CommittedNarrowing {
    /// 被窄化的表。
    pub table: String,
    /// 被删列的序号（窄化**前**的布局序位）。
    pub removed_column_index: u32,
    /// 窄化**后**的列数。
    pub new_column_count: u32,
    /// MS63 Iter003（D13）：DROP 后存活的 CHECK 约束清单（声明序，纯文本）
    /// ——发布时经 `update_table_checks` 写入目录约束节（清单未变化时与
    /// 目录相等，调用门不触发写）。
    pub surviving_checks: Vec<StoredCheck>,
    /// fix-batch-call-arg-and-drop-rewrite Iter001（D2/D4）：被删列的完整
    /// 目录定义（含原始序位）——登记携带列名，发布按名改写（与 WAL V2
    /// 意图同源：`PendingColumnDrop.removed_column`）。
    pub dropped_column: CatalogColumnRow,
}

/// MS65 Iteration 002（T10/R11）：一条**已提交但 checkpoint 尚未收敛确认**的
/// 表改名意图——checkpoint 在**截断 WAL 之前**先收敛（幂等、目录已新名时为
/// 零写确认）并撤回登记；登记与提交之间无让出点（窄化先例 `register_
/// committed_narrowing` 同型同步纪律）。键 = 旧表名（收敛以载荷 old/new 为准，
/// 「意图期间表名已变」的键语义由此承载）。
#[derive(Debug, Clone)]
pub struct CommittedRename {
    pub old_name: String,
    pub new_name: String,
}

impl TableManager {
    /// Create a new `TableManager` backed by the given buffer pool and
    /// storage. Bootstraps a fresh `Catalog` if the storage file is
    /// empty; otherwise opens the existing catalog.
    pub async fn new(
        buffer_pool: Arc<BufferPool>,
        storage: Arc<dyn AsyncStorage>,
    ) -> Result<Arc<Self>> {
        // If the file is empty (no pages), bootstrap the catalog pages.
        // Otherwise open the existing catalog.
        let catalog = if storage.page_count() == 0 {
            Catalog::bootstrap(buffer_pool.clone(), storage.clone()).await?
        } else {
            Catalog::open(buffer_pool.clone(), storage.clone()).await?
        };

        Ok(Arc::new(Self {
            tables: RwLock::new(HashMap::new()),
            buffer_pool,
            catalog,
            persisted_catalog_rows: RwLock::new(Vec::new()),
            committed_narrowings: Mutex::new(HashMap::new()),
            committed_renames: Mutex::new(HashMap::new()),
        }))
    }

    /// Access the underlying `Catalog` (for callers that need to read or
    /// persist schema-level data outside the in-memory cache).
    pub fn catalog(&self) -> &Arc<Catalog> {
        &self.catalog
    }

    /// MS10-T02 Iter000 003-rework (R-T0b-R5): attach the catalog root-sync
    /// context to every restored table's index manager. Called by
    /// `Database::open` AFTER `full_recover` — replay runs context-free so
    /// recovery-time root changes are never persisted (load-point
    /// invariance across re-recoveries), while runtime DML after open
    /// persists root changes for the next restart.
    pub async fn attach_index_catalog_contexts(&self) {
        let tables = self.tables.read().await;
        for (name, meta) in tables.iter() {
            meta.index_manager.set_catalog_context(
                self.catalog.clone(),
                CatalogRootSlot::PrimaryKey {
                    table: name.clone(),
                },
            );
            // MS23 Iteration 001 (2.2/D5) + MS66 Iteration 002 (D5): restored
            // UNIQUE trees get their slot contexts too, so root splits persist
            // to their catalog registration — positional entries to
            // `unique_roots[ordinal]`, extended entries to the extended
            // constraints section. Each entry carries its own slot.
            for entry in meta.unique_indexes.iter() {
                entry
                    .index
                    .set_catalog_context(self.catalog.clone(), entry.slot.clone());
            }
            // MS21 Iteration 002 (D4): restored secondary trees get their slot
            // contexts too — `ordinal` is the tree's position in
            // `secondary_indexes` (creation order, the catalog section order).
            for (ordinal, sindex) in meta.secondary_indexes.iter().enumerate() {
                sindex.index.set_catalog_context(
                    self.catalog.clone(),
                    CatalogRootSlot::Secondary {
                        table: name.clone(),
                        ordinal,
                    },
                );
            }
        }
    }

    /// Rebuild the in-memory `tables` cache by scanning the catalog.
    ///
    /// For a freshly-bootstrapped database this is a no-op (the catalog
    /// is empty). For a database opened from an existing file, this
    /// restores every persisted `TableMeta` so subsequent DML works.
    pub async fn open_or_init(&self) -> Result<()> {
        let rows = self.catalog.scan_tables().await?;
        // MS35 (`free-page-lifecycle` R2): keep the persisted directory as
        // read at open time (before crash recovery runs). Recovery may
        // re-root an index tree and persist the new root into the in-memory
        // catalog row — the persisted directory still registers the old
        // tree, whose pages must stay non-allocatable (they are the load
        // point of the next recovery).
        *self.persisted_catalog_rows.write().await = rows.clone();
        if rows.is_empty() {
            return Ok(());
        }

        let mut tables = self.tables.write().await;
        for row in rows {
            // MS21 Iter005 (T5-a/D12): view-definition rows have no data
            // pages and no index trees — building a TableMeta from one would
            // wire zero-page heads into the table domain. Views live in the
            // Database-level registry (see `Database::open_with_key`).
            if row.kind == CatalogKind::View {
                continue;
            }
            let mut cols = self.catalog.scan_columns(&row.table_name).await?;
            // MS21 Iter003 (T3-c/D10): chain-order independence hardening —
            // schema order is the persisted `column_index` order, not the
            // physical chain order (lifecycle `schema`/`dump` sort the same
            // way). ALTER rewrites keep the chain ordered, this closes the
            // dependency for good.
            cols.sort_by_key(|c| c.column_index);
            // change 2026-10-13 T3 (D5): bound by the table row's declared
            // count. An orphan column row (ALTER ADD COLUMN crash window
            // between its flush and the table-row commit flush) must not
            // materialize as a phantom column on reopen.
            cols.truncate(row.column_count as usize);
            let columns: Vec<(String, ColumnType)> = cols
                .iter()
                .map(|c| (c.column_name.clone(), c.column_type.clone()))
                .collect();
            let pk = row.pk_column.clone();
            let pk_index = row.pk_index as usize;
            let data_page_head = PageId(row.data_page_head as u64);
            let data_page_tail = PageId(row.data_page_tail as u64);
            let root_index_page = PageId(row.index_root_page_id as u64);
            // R-T0b-R5: no catalog context here — restored tables get it
            // attached AFTER crash recovery (`attach_index_catalog_contexts`).
            // Replay-time root changes must not be persisted: the recovery
            // load point stays fixed across re-recoveries (a rebuilt tree's
            // pages are not durably coordinated with the catalog row, and a
            // partial tree base would break the next replay).
            let index_manager = Arc::new(IndexManager::from_root(
                self.buffer_pool.clone(),
                root_index_page,
            )?);

            // MS23 Iteration 001 (2.3/D4) + MS66 Iteration 002 (D5): rebuild
            // the registered UNIQUE constraints from the catalog row — the
            // positional section (`unique_roots`, ascending qualifying INT
            // column) first, then the extended-constraints section (each
            // entry carries its own key-column list). A legacy row (no
            // trailing sections → empty) keeps flag-only semantics: no unique
            // indexes, no enforcement — directly opening an old file works
            // (R5-S4). A non-empty roots section must match the qualifying
            // column count (rows written by the create path always do); a
            // mismatch or an out-of-range column ordinal is a data anomaly
            // surfaced as an internal error.
            let mut unique_indexes: Vec<UniqueIndexMeta> = Vec::new();
            if !row.unique_roots.is_empty() {
                let qualifying: Vec<usize> = cols
                    .iter()
                    .enumerate()
                    .filter(|(idx, c)| {
                        c.unique && matches!(c.column_type, ColumnType::Int) && *idx != pk_index
                    })
                    .map(|(idx, _)| idx)
                    .collect();
                if qualifying.len() != row.unique_roots.len() {
                    return Err(StorageError::Internal(format!(
                        "table '{}': catalog row has {} unique roots but {} qualifying UNIQUE columns",
                        row.table_name,
                        row.unique_roots.len(),
                        qualifying.len()
                    )));
                }
                for (ordinal, col_idx) in qualifying.into_iter().enumerate() {
                    let root = PageId(row.unique_roots[ordinal] as u64);
                    let uindex = Arc::new(IndexManager::from_root(self.buffer_pool.clone(), root)?);
                    unique_indexes.push(UniqueIndexMeta {
                        columns: vec![col_idx],
                        index: uindex,
                        slot: CatalogRootSlot::Unique {
                            table: row.table_name.clone(),
                            ordinal,
                        },
                    });
                }
            }
            for (ordinal, constraint) in row.unique_constraints.iter().enumerate() {
                if constraint
                    .columns
                    .iter()
                    .any(|col| *col as usize >= cols.len())
                {
                    return Err(StorageError::Internal(format!(
                        "table '{}': extended unique constraint {} references column ordinal out of range ({} columns)",
                        row.table_name, ordinal, cols.len()
                    )));
                }
                let root = PageId(constraint.root as u64);
                let uindex = Arc::new(IndexManager::from_root(self.buffer_pool.clone(), root)?);
                unique_indexes.push(UniqueIndexMeta {
                    columns: constraint.columns.iter().map(|col| *col as usize).collect(),
                    index: uindex,
                    slot: CatalogRootSlot::UniqueConstraint {
                        table: row.table_name.clone(),
                        ordinal,
                    },
                });
                }

            // MS21 Iteration 002 (D4/T2-a): rebuild the user-created secondary
            // indexes from the catalog row's secondary section (order:
            // creation). A legacy row (no trailing section → empty) opens
            // with no secondary indexes.
            let mut secondary_indexes = Vec::with_capacity(row.secondary_indexes.len());
            for entry in &row.secondary_indexes {
                let root = PageId(entry.root as u64);
                let index = Arc::new(IndexManager::from_root(self.buffer_pool.clone(), root)?);
                secondary_indexes.push(SecondaryIndexMeta {
                    name: entry.name.clone(),
                    column_index: entry.column_index as usize,
                    generation: entry.generation,
                    extra_column_indexes: entry
                        .extra_column_indexes
                        .iter()
                        .map(|index| *index as usize)
                        .collect(),
                    index,
                });
            }

            // MS65 Iteration 001（D4）：FK 声明自 catalog FK 尾段读回（声明
            // 序）。子列号按本表列数守卫；父列号按父表列行数守卫（父表列行
            // 缺失 = 写者面不可达的异常，同臂 Internal 点名——ext 唯一节越
            // 界先例同型）。解析层损坏已在 deserialize 兜底整节读空，此处
            // 只守序号范围。旧行（缺节）读空。父表列行按名缓存（同父多子表
            // / 自引用只扫一次）。
            let mut parent_column_cache: std::collections::HashMap<String, usize> =
                std::collections::HashMap::new();
            let mut foreign_keys = Vec::with_capacity(row.foreign_keys.len());
            for (ordinal, fk) in row.foreign_keys.iter().enumerate() {
                if fk
                    .columns
                    .iter()
                    .any(|col| *col as usize >= cols.len())
                {
                    return Err(StorageError::Internal(format!(
                        "table '{}': foreign key {} references child column ordinal out of range ({} columns)",
                        row.table_name,
                        ordinal,
                        cols.len()
                    )));
                }
                let parent_len = if fk.parent_table == row.table_name {
                    cols.len()
                } else {
                    match parent_column_cache.get(&fk.parent_table) {
                        Some(len) => *len,
                        None => {
                            let parent_cols = self
                                .catalog
                                .scan_columns(&fk.parent_table)
                                .await?
                                .len();
                            parent_column_cache.insert(fk.parent_table.clone(), parent_cols);
                            parent_cols
                        }
                    }
                };
                if fk.parent_columns.iter().any(|col| *col as usize >= parent_len) {
                    return Err(StorageError::Internal(format!(
                        "table '{}': foreign key {} references parent column ordinal out of range on table '{}' ({} columns)",
                        row.table_name, ordinal, fk.parent_table, parent_len
                    )));
                }
                foreign_keys.push(ForeignKeyMeta {
                    name: fk.name.clone(),
                    columns: fk.columns.iter().map(|col| *col as usize).collect(),
                    parent_table: fk.parent_table.clone(),
                    parent_columns: fk.parent_columns.iter().map(|col| *col as usize).collect(),
                    on_delete: fk.on_delete,
                    on_update: fk.on_update,
                });
            }

            let table_meta = Arc::new(TableMeta {
                name: row.table_name.clone(),
                not_null: cols.iter().map(|c| c.not_null).collect(),
                // MS24 Iteration 000 (D1): declared DEFAULT literals read back
                // from the column rows (legacy rows → None).
                defaults: cols.iter().map(|c| c.default_value.clone()).collect(),
                columns,
                pk_column: pk,
                pk_index,
                explicit_primary_key: row.explicit_primary_key,
                index_manager,
                unique_indexes,
                secondary_indexes,
                data_page_head,
                data_page_tail: Mutex::new(data_page_tail),
                // Iteration 003（D7）：新建表 ⇒ 全新状态单元。
                narrowing: Arc::new(NarrowingState::new(row.table_name.clone())),
                // MS61 Iteration 001（T5-b）：catalog 尾段读回标记；全新未推导
                // 单元——首次分配时惰性推导。
                auto_increment: row.auto_increment,
                auto_increment_counter: Arc::new(Mutex::new(AutoIncrementCounter::Unseeded)),
                // MS63（D5）：CHECK 约束文本自 catalog 表行约束节读回（声明
                // 序）；旧行（缺节）读空——flag-only 语义，直接打开旧文件可用。
                checks: row.checks.clone(),
                // MS65 Iter001（D4）：FK 声明自 catalog FK 节读回（声明序）；
                // 旧行（缺节）读空。
                foreign_keys,
            });
            tables.insert(row.table_name, table_meta);
        }
        Ok(())
    }

    /// Register a new table.
    ///
    /// # Errors
    /// - `DuplicateTable` when a table with `name` already exists.
    /// - `ColumnNotFound` when the primary-key column name is not present in
    ///   `columns`.
    /// - `ReservedTableName` when `name` is a system table name
    ///   (`__tables` / `__columns`).
    pub async fn create_table(
        &self,
        name: &str,
        columns: Vec<(String, ColumnType)>,
        pk: &str,
    ) -> Result<()> {
        let columns = columns
            .into_iter()
            .map(|(col_name, col_type)| (col_name, col_type, false, false, None))
            .collect();
        self.create_table_with_constraints(
            name,
            columns,
            pk,
            false,
            false,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        )
        .await
    }

    /// Register a new table, persisting per-column NOT NULL / UNIQUE flags to
    /// the catalog (MS10-T05 Iter000 001-rework, T5-R1). MS23: the NOT NULL
    /// flag is carried into `TableMeta` and enforced by the INSERT/UPDATE
    /// write paths; UNIQUE is enforced by dedicated per-column B-Trees
    /// (Iteration 001) that are allocated here for qualifying columns
    /// (INT ∧ unique ∧ non-PK), persisted via the catalog row's
    /// `unique_roots`, and rebuilt on open. `create_table` delegates here
    /// with both flags false, keeping legacy call sites' observable behavior
    /// identical.
    ///
    /// MS24 Iteration 000 (D1): the tuple gains a fifth element — the column's
    /// declared DEFAULT literal (`None` = no default), persisted in the
    /// catalog column row's DEFAULT tail section and carried into
    /// `TableMeta.defaults`.
    ///
    /// MS63 Iteration 000 (D8): the signature gains a trailing `checks`
    /// argument — the CREATE statement's extracted CHECK constraint texts,
    /// carried into `TableMeta.checks`（catalog 尾段持久化与 open 重建见
    /// MS63 T3）. `create_table` 及其余既有调用点传空清单，可观察行为不变。
    ///
    /// MS66 Iteration 002（D5/D6）：签名再增一个尾参 `unique_constraints` —
    /// 建表声明的组合 UNIQUE 约束列名清单（声明序；单列表级 UNIQUE 已由
    /// 计划期折叠为列标志，不经本参数）。每个约束为其键列建专属树并随
    /// catalog 行扩展唯一约束节持久化；列级非 INT UNIQUE 标志同样进入扩展
    /// 节。positional 单列（INT ∧ unique ∧ 非 PK）保持旧段。
    ///
    /// MS65 Iteration 001（D4）：签名再增一个尾参 `foreign_keys` — 建表声明
    /// 的外键清单（列序号已由执行器侧解析，声明序），随 catalog 行 FK 尾段
    /// 持久并装入 `TableMeta.foreign_keys`。仅非空写出（无 FK 表字节面与
    /// 旧版逐字节一致）。
    /// # Errors
    /// Same as [`TableManager::create_table`].
    #[allow(clippy::too_many_arguments)]
    pub async fn create_table_with_constraints(
        &self,
        name: &str,
        columns: Vec<(String, ColumnType, bool, bool, Option<Value>)>,
        pk: &str,
        explicit_primary_key: bool,
        // MS61 Iteration 001（T5-b）：AUTOINCREMENT 主键标记（参数序在
        // `explicit_primary_key` 之后）。
        auto_increment: bool,
        // MS63（D8）：建表声明的 CHECK 约束文本清单（声明序）。
        checks: Vec<StoredCheck>,
        // MS66（D5/D6）：建表声明的组合 UNIQUE 约束（列名清单，声明序）。
        unique_constraints: Vec<Vec<String>>,
        // MS65（D4）：建表声明的外键清单（列序号形态，声明序）。
        foreign_keys: Vec<CatalogForeignKey>,
    ) -> Result<()> {
        // --- reserved name guard (BEFORE duplicate check) ---
        if name == TABLES_SYSTEM_NAME || name == COLUMNS_SYSTEM_NAME {
            return Err(StorageError::ReservedTableName(name.to_string()));
        }

        // --- duplicate check (read lock) ---
        {
            let tables = self.tables.read().await;
            if tables.contains_key(name) {
                return Err(StorageError::DuplicateTable(name.to_string()));
            }
        }

        // --- MS65 Iter002 rework（T10-R1/D18）：pending 改名名守卫（重复名
        // --- 检查臂同位）---
        // 已提交改名意图存续期内（checkpoint 收敛撤回前），登记键（旧名）
        // 的归属未定：同名重建会让恢复收敛 / checkpoint 发布按名解析错改写
        // 重建对象（D18）。只读守卫在任何目录写之前拒绝，零副作用；登记为
        // 空或不含目标名时行为逐字节不变。
        if self.name_is_pending_rename(name) {
            return Err(StorageError::PendingRenameName(name.to_string()));
        }

        // --- validate PK column ---
        let pk_index = columns
            .iter()
            .position(|(col_name, _, _, _, _)| col_name == pk)
            .ok_or_else(|| StorageError::ColumnNotFound(pk.to_string()))?;

        // --- allocate data page head ---
        let page_id = self.buffer_pool.storage().allocate_page().await?;

        // change 2026-10-03-practical-core-gaps T1 (R1/D1): initialize the
        // head as a legal empty data page. Previously the freshly allocated
        // page was left all-zero (page type 0x00), so a brand-new zero-row
        // table failed `rtsql check` until the first write lazily init'd the
        // page. Mirrors the truncate_table head-reset precedent below
        // (:1512-1517): init dirties the page and persists on close.
        {
            let guard = self.buffer_pool.get_page(page_id).await?;
            guard.modify_page(|page| {
                let _ = SlottedPage::init(page, 0x03);
            });
            drop(guard);
        }

        // --- create per-table index ---
        // IndexManager::new is sync but internally calls block_on, so we
        // offload it to spawn_blocking to avoid blocking the async runtime.
        // R-T0b-R5: attach the catalog context so root splits during later
        // inserts persist to the catalog row for crash recovery.
        let bp = self.buffer_pool.clone();
        let catalog = self.catalog.clone();
        let table_name = name.to_string();
        let index_manager = Arc::new(
            tokio::task::spawn_blocking(move || IndexManager::new(bp))
                .await??
                .with_catalog_context(catalog, CatalogRootSlot::PrimaryKey { table: table_name }),
        );
        let index_root_page_id = index_manager.root_page_id().0 as u32;

        // --- MS23 Iteration 001 (2.3/D6) + MS66 Iteration 002 (D5): UNIQUE
        // --- constraint trees ---
        // Positional entries: one dedicated B-Tree per qualifying column
        // (INT ∧ unique ∧ non-PK), ascending column order, roots into the
        // legacy `unique_roots` section. PK-declared UNIQUE consumes the PK
        // index's existing uniqueness (no second tree).
        // Extended entries: column-level non-INT non-PK UNIQUE flags and the
        // declared composite constraints, each with its own tree and its
        // `CatalogRootSlot::UniqueConstraint` slot, roots into the extended
        // catalog section.
        let mut unique_indexes: Vec<UniqueIndexMeta> = Vec::new();
        let mut unique_roots = Vec::new();
        for (idx, (_, col_type, _, unique, _)) in columns.iter().enumerate() {
            if *unique && idx != pk_index && matches!(col_type, ColumnType::Int) {
                let bp = self.buffer_pool.clone();
                let catalog = self.catalog.clone();
                let table_name = name.to_string();
                let ordinal = unique_roots.len();
                let uindex = Arc::new(
                    tokio::task::spawn_blocking(move || IndexManager::new(bp))
                        .await??
                        .with_catalog_context(
                            catalog,
                            CatalogRootSlot::Unique {
                                table: table_name,
                                ordinal,
                            },
                        ),
                );
                unique_roots.push(uindex.root_page_id().0 as u32);
                unique_indexes.push(UniqueIndexMeta {
                    columns: vec![idx],
                    index: uindex,
                    slot: CatalogRootSlot::Unique {
                        table: name.to_string(),
                        ordinal,
                    },
                });
            }
        }
        // MS66（D5）：扩展登记 = 列级非 INT UNIQUE 标志（升序列序）
        // + 组合约束（声明序）；键列逐项升序。列名解析失败点名
        // ColumnNotFound（零副作用，建树之前的守卫）。
        // MS65 Iter003（T16/D17）：显式主键列的 UNIQUE 消费 PK 树既有唯一性
        // （免冗余树，仍跳过）；无显式主键表的隐式首列没有 PK 树承载，声明
        // UNIQUE 必须登记专属扩展条目——否则旗标进 TableMeta 但无索引，写口
        // 失明（S29 缺陷）。INT 位置段守卫与本谓词有意不联动（存量库
        // unique_roots 计数一致性校验，A13 不追溯）。
        let mut extended_registrations: Vec<Vec<usize>> = Vec::new();
        for (idx, (_, col_type, _, unique, _)) in columns.iter().enumerate() {
            if *unique
                && (idx != pk_index || !explicit_primary_key)
                && !matches!(col_type, ColumnType::Int)
                && !extended_registrations.iter().any(|cols| cols == &[idx])
            {
                extended_registrations.push(vec![idx]);
            }
        }
        for constraint in &unique_constraints {
            let mut cols = Vec::with_capacity(constraint.len());
            for col_name in constraint {
                let idx = columns
                    .iter()
                    .position(|(col, _, _, _, _)| col == col_name)
                    .ok_or_else(|| StorageError::ColumnNotFound(col_name.clone()))?;
                cols.push(idx);
            }
            cols.sort_unstable();
            extended_registrations.push(cols);
        }
        let mut unique_constraint_registrations =
            Vec::<CatalogUniqueConstraint>::with_capacity(extended_registrations.len());
        for (ordinal, cols) in extended_registrations.iter().enumerate() {
            let bp = self.buffer_pool.clone();
            let catalog = self.catalog.clone();
            let table_name = name.to_string();
            let uindex = Arc::new(
                tokio::task::spawn_blocking(move || IndexManager::new(bp))
                    .await??
                    .with_catalog_context(
                        catalog,
                        CatalogRootSlot::UniqueConstraint {
                            table: table_name,
                            ordinal,
                        },
                    ),
            );
            unique_constraint_registrations.push(CatalogUniqueConstraint {
                root: uindex.root_page_id().0 as u32,
                generation: 0,
                columns: cols.iter().map(|idx| *idx as u32).collect(),
            });
            unique_indexes.push(UniqueIndexMeta {
                columns: cols.clone(),
                index: uindex,
                slot: CatalogRootSlot::UniqueConstraint {
                    table: name.to_string(),
                    ordinal,
                },
            });
        }

        // --- build TableMeta ---
        // MS23: TableMeta 携带 per-column NOT NULL 标志（与 columns 列序对
        // 齐），执行器写路径据此强制；UNIQUE 经 unique_indexes 在写路径强制。
        let schema_cols: Vec<(String, ColumnType)> = columns
            .iter()
            .map(|(col_name, col_type, _, _, _)| (col_name.clone(), col_type.clone()))
            .collect();
        let not_null_flags: Vec<bool> = columns
            .iter()
            .map(|(_, _, not_null, _, _)| *not_null)
            .collect();
        // MS24 Iteration 000 (D1): per-column declared DEFAULT literals.
        let defaults: Vec<Option<Value>> = columns
            .iter()
            .map(|(_, _, _, _, default)| default.clone())
            .collect();
        let table_meta = Arc::new(TableMeta {
            name: name.to_string(),
            columns: schema_cols,
            not_null: not_null_flags,
            defaults,
            pk_column: pk.to_string(),
            pk_index,
            explicit_primary_key,
            index_manager,
            unique_indexes,
            // MS21 Iteration 002 (D4): a brand-new table has no user-created
            // secondary indexes.
            secondary_indexes: Vec::new(),
            data_page_head: page_id,
            data_page_tail: Mutex::new(page_id),
            // Iteration 003（D7）：新建表 ⇒ 全新状态单元。
            narrowing: Arc::new(NarrowingState::new(name.to_string())),
            // MS61 Iteration 001（T5-b）：create 路径从新参数写入标记；全新
            // 未推导单元。
            auto_increment,
            auto_increment_counter: Arc::new(Mutex::new(AutoIncrementCounter::Unseeded)),
            // MS63（D8）：建表声明的 CHECK 约束文本清单（声明序）。
            checks: checks.clone(),
            // MS65（D4）：建表声明的外键清单（声明序，列序号形态）。
            foreign_keys: foreign_keys
                .iter()
                .map(|fk| ForeignKeyMeta {
                    name: fk.name.clone(),
                    columns: fk.columns.iter().map(|col| *col as usize).collect(),
                    parent_table: fk.parent_table.clone(),
                    parent_columns: fk.parent_columns.iter().map(|col| *col as usize).collect(),
                    on_delete: fk.on_delete,
                    on_update: fk.on_update,
                })
                .collect(),
        });

        // --- atomically insert under write lock (TOCTOU-safe double-check) ---
        {
            let mut tables = self.tables.write().await;
            if tables.contains_key(name) {
                return Err(StorageError::DuplicateTable(name.to_string()));
            }
            tables.insert(name.to_string(), table_meta.clone());
        }

        // --- persist to catalog (after in-memory insert) ---
        let catalog_row = CatalogRow {
            table_name: name.to_string(),
            data_page_head: page_id.0 as u32,
            index_root_page_id,
            pk_index: pk_index as u32,
            pk_column: pk.to_string(),
            column_count: columns.len() as u32,
            data_page_tail: page_id.0 as u32,
            // MS23 Iteration 001 (2.1/2.3): roots of the per-column UNIQUE
            // indexes created above, in ascending qualifying-column order.
            unique_roots,
            // MS21 Iteration 002 (D4): a brand-new table carries no secondary
            // registrations.
            secondary_indexes: Vec::new(),
            // MS21 Iteration 005 (T5-a/D12): the create path writes base
            // tables only (views go through `Catalog::insert_view_row`).
            kind: CatalogKind::Table,
            view_sql: None,
            explicit_primary_key,
            // MS61 Iteration 001（T5-b）：自增标记随 catalog 尾段持久（仅
            // true 写行末字节）。
            auto_increment,
            // MS63（D5）：建表声明的 CHECK 约束清单随表行约束节持久（仅非空
            // 写出；无约束表字节面不变）。
            checks: checks.clone(),
            // MS66（D5）：扩展唯一约束登记随表行扩展节持久（仅非空写出；
            // 无扩展登记表字节面不变）。
            unique_constraints: unique_constraint_registrations,
            // MS65（D4）：外键声明随表行 FK 尾段持久（仅非空写出；无 FK 表
            // 字节面不变）。
            foreign_keys,
        };
        let catalog_cols: Vec<CatalogColumnRow> = columns
            .iter()
            .enumerate()
            .map(
                |(idx, (col_name, col_type, not_null, unique, default))| CatalogColumnRow {
                    table_name: name.to_string(),
                    column_index: idx as u32,
                    column_name: col_name.clone(),
                    column_type: col_type.clone(),
                    not_null: *not_null,
                    unique: *unique,
                    // MS24 Iteration 000 (D1): declared DEFAULT literal.
                    default_value: default.clone(),
                },
            )
            .collect();
        if let Err(e) = self.catalog.insert_table(&catalog_row, &catalog_cols).await {
            // change 2026-10-13 T3 (D5): failure cleanup — the CREATE leaves
            // zero usable residue and the same name is retryable:
            // 1. roll back the in-memory registration;
            // 2. remove the column rows already appended (the `__tables`
            //    row is written last inside `insert_table`, so on a column
            //    failure none exists — `delete_table`'s TABLES arm is a
            //    no-op and its COLUMNS arm removes exactly our rows);
            // 3. release the pages allocated for this attempt (data head +
            //    fresh index roots — create_index.rs backfill-failure
            //    precedent, best-effort).
            {
                let mut tables = self.tables.write().await;
                tables.remove(name);
            }
            let _ = self.catalog.delete_table(name).await;
            let mut released: Vec<PageId> = Vec::new();
            let root = table_meta.index_manager.root_page_id();
            for page in [page_id, root].into_iter().chain(
                table_meta
                    .unique_indexes
                    .iter()
                    .map(|entry| entry.index.root_page_id()),
            ) {
                if self.buffer_pool.free_page(page).await.is_ok() {
                    released.push(page);
                }
            }
            // MS35（`free-page-lifecycle` R3）：释放完成标记——本次释放没有
            // 锚点写（该表从未登记进目录），按保守方向等下一次成功刷盘。
            self.buffer_pool.complete_free_release(&released, &[]);
            return Err(e);
        }

        Ok(())
    }

    /// Look up a table by name.
    pub async fn get_table(&self, name: &str) -> Result<Arc<TableMeta>> {
        let tables = self.tables.read().await;
        tables
            .get(name)
            .cloned()
            .ok_or_else(|| StorageError::TableNotFound(name.to_string()))
    }

    /// MS65 Iter001（D7）：按 parent_table 名反查全部基表的 FK 声明——
    /// 父侧 DELETE/UPDATE 语句级一次的反查辅助（`tables` 读锁单次扫描）。
    /// 返回 (子表 meta, FK 声明) 对，按 (子表名, 约束名) 排序保证确定性
    ///（处置与错误面不随 HashMap 遍历序漂移）。
    pub async fn referencing_foreign_keys(
        &self,
        parent_table: &str,
    ) -> Vec<(Arc<TableMeta>, ForeignKeyMeta)> {
        let tables = self.tables.read().await;
        let mut out: Vec<(Arc<TableMeta>, ForeignKeyMeta)> = Vec::new();
        for meta in tables.values() {
            for fk in &meta.foreign_keys {
                if fk.parent_table == parent_table {
                    out.push((meta.clone(), fk.clone()));
                }
            }
        }
        out.sort_by(|(a, fa), (b, fb)| (&a.name, &fa.name).cmp(&(&b.name, &fb.name)));
        out
    }

    /// MS21 Iter003 (T3-b/D9): ALTER TABLE ADD COLUMN metadata evolution —
    /// persist the new column row and the incremented `column_count`, then
    /// swap in a rebuilt `TableMeta` whose index-aligned vectors (`columns`,
    /// `not_null`, `defaults`) gain the trailing entry. Trees, roots and
    /// page pointers are untouched (key semantics are value-based, and the
    /// column is appended, so every existing ordinal stays put).
    ///
    /// Catalog-first ordering: a failed catalog write leaves the in-memory
    /// meta unchanged (zero side effects, retryable — CTAS/CREATE INDEX
    /// precedent); the in-memory swap itself cannot fail.
    #[allow(clippy::too_many_arguments)]
    pub async fn alter_add_column(
        &self,
        table: &str,
        column_name: &str,
        column_type: ColumnType,
        not_null: bool,
        unique: bool,
        primary_key: bool,
        default_value: Option<Value>,
        new_foreign_keys: &[CatalogForeignKey],
        new_checks: &[StoredCheck],
        db_path: &Path,
        outcome: oneshot::Sender<Result<()>>,
    ) -> Result<()> {
        // 写锁在等待之后才取得，并持有到提交或回退决定完成。语句 future 被丢弃时，
        // 锁在这个任务里，不随那次丢弃放开。等待期间不持有 `tables` 的读锁或写锁，
        // 也不看接收端是否已关闭。
        loop {
            if let Ok(existing) = self.get_table(table).await {
                let narrowing = Arc::clone(&existing.narrowing);
                drop(existing);
                self.wait_out_same_table_narrowing(&narrowing, db_path)
                    .await;
            }

            let mut tables = self.tables.write().await;
            if tables
                .get(table)
                .is_some_and(|meta| meta.narrowing.add_column_must_wait())
            {
                drop(tables);
                continue;
            }
            let old = tables
                .get(table)
                .ok_or_else(|| StorageError::TableNotFound(table.to_string()))?;

            let count_before = old.columns.len() as u32;
            // MS63 Iter002（D9）：带 CHECK 时的约束追加面——目标清单 = 既有 +
            // 新增（声明序）。无 CHECK 时 `checks_changed` 为假，约束节更新、
            // 补偿恢复与活布局扩展全部不触发（路径与现状逐字节一致）。
            let checks_changed = !new_checks.is_empty();
            let mut target_checks = old.checks.clone();
            target_checks.extend(new_checks.iter().cloned());
            // MS65 Iter003（T11）：UNIQUE 旗标随列行持久（PRIMARY KEY 不经列行
            // 旗标——create_table 先例，pk 独立持久化于 catalog pk_column）。
            let col_row = CatalogColumnRow {
                table_name: old.name.clone(),
                column_index: count_before,
                column_name: column_name.to_string(),
                column_type: column_type.clone(),
                not_null,
                unique,
                default_value: default_value.clone(),
            };
            // MS65 Iter003（T11）：语句前目录面快照——带约束语句的提交点失败
            // 补偿与放弃回退按原文整体恢复 unique 双轨节与 pk 身份（catalog
            // 行读与表锁无交互；无约束语句为 `None`，补偿面与现状逐字节一致）。
            let section_snapshot = if unique || primary_key || !new_foreign_keys.is_empty() {
                let row = self
                    .catalog
                    .scan_tables()
                    .await?
                    .into_iter()
                    .find(|r| r.table_name == table)
                    .ok_or_else(|| StorageError::TableNotFound(table.to_string()))?;
                Some(AddColumnSectionSnapshot {
                    unique_constraints: row.unique_constraints,
                    unique_roots: row.unique_roots,
                    foreign_keys: row.foreign_keys,
                    pk_column: row.pk_column,
                    pk_index: row.pk_index,
                    index_root_page_id: row.index_root_page_id,
                    explicit_primary_key: row.explicit_primary_key,
                    restore_pk: primary_key,
                    restore_fk: !new_foreign_keys.is_empty(),
                })
            } else {
                None
            };
            // MS65 Iter003（T11）：树分配 + 全量回填（CREATE INDEX 契约：先建
            // 后登记；此刻未触任何目录面，失败零副作用可重试）。回填在写锁内
            // 执行——登记与回填之间无并发写窗口（较 CREATE INDEX 无锁回填的
            // 登记间隙更紧）；positional（INT 新列）与扩展（非 INT 新列）双轨
            // 段落按 open 一致性谓词落段（ Investigations Facts 接口语义）。
            let mut built_trees: Vec<Arc<IndexManager>> = Vec::new();
            let mut unique_registration: Option<(Arc<IndexManager>, CatalogRootSlot)> = None;
            let mut unique_entry: Option<CatalogUniqueConstraint> = None;
            let mut unique_root_entry: Option<u32> = None;
            if unique {
                let bp = self.buffer_pool.clone();
                let tree = match tokio::task::spawn_blocking(move || IndexManager::new(bp)).await {
                    Ok(Ok(manager)) => Arc::new(manager),
                    Ok(Err(e)) => {
                        return self.abort_add_column_trees(&built_trees, outcome, e).await;
                    }
                    Err(e) => {
                        return self
                            .abort_add_column_trees(
                                &built_trees,
                                outcome,
                                StorageError::Internal(format!("unique tree spawn failed: {e}")),
                            )
                            .await;
                    }
                };
                built_trees.push(tree.clone());
                if let Err(e) = Self::backfill_added_column_tree(
                    &self.buffer_pool,
                    &old,
                    &tree,
                    count_before as usize,
                    column_type.clone(),
                    default_value.as_ref(),
                )
                .await
                {
                    return self.abort_add_column_trees(&built_trees, outcome, e).await;
                }
                let root = tree.root_page_id().0 as u32;
                if matches!(column_type, ColumnType::Int) {
                    // INT 新列（idx = count_before ≠ pk_index）：positional 段
                    // 追加根，open 一致性计数同步 +1。
                    let ordinal = old
                        .unique_indexes
                        .iter()
                        .filter(|entry| matches!(entry.slot, CatalogRootSlot::Unique { .. }))
                        .count();
                    unique_root_entry = Some(root);
                    unique_registration = Some((
                        tree.clone(),
                        CatalogRootSlot::Unique {
                            table: table.to_string(),
                            ordinal,
                        },
                    ));
                } else {
                    // 非 INT 新列：扩展节追加条目（单列键清单升序）。
                    let ordinal = old
                        .unique_indexes
                        .iter()
                        .filter(|entry| {
                            matches!(entry.slot, CatalogRootSlot::UniqueConstraint { .. })
                        })
                        .count();
                    unique_entry = Some(CatalogUniqueConstraint {
                        root,
                        generation: 0,
                        columns: vec![count_before],
                    });
                    unique_registration = Some((
                        tree.clone(),
                        CatalogRootSlot::UniqueConstraint {
                            table: table.to_string(),
                            ordinal,
                        },
                    ));
                }
            }
            let mut new_pk_tree: Option<Arc<IndexManager>> = None;
            if primary_key {
                let bp = self.buffer_pool.clone();
                let tree = match tokio::task::spawn_blocking(move || IndexManager::new(bp)).await {
                    Ok(Ok(manager)) => Arc::new(manager),
                    Ok(Err(e)) => {
                        return self.abort_add_column_trees(&built_trees, outcome, e).await;
                    }
                    Err(e) => {
                        return self
                            .abort_add_column_trees(
                                &built_trees,
                                outcome,
                                StorageError::Internal(format!("pk tree spawn failed: {e}")),
                            )
                            .await;
                    }
                };
                built_trees.push(tree.clone());
                if let Err(e) = Self::backfill_added_column_tree(
                    &self.buffer_pool,
                    &old,
                    &tree,
                    count_before as usize,
                    column_type.clone(),
                    default_value.as_ref(),
                )
                .await
                {
                    return self.abort_add_column_trees(&built_trees, outcome, e).await;
                }
                new_pk_tree = Some(tree);
            }
            // change 2026-10-25-ms37-defect-ledger-closure
            // Iteration 006 / Cycle 000（T7 / ISS28）：列行写入失败 ⇒ 同样补偿
            // （行可能已部分写入；补偿是幂等的——找不到该行即无操作）。此刻
            // 约束节尚未被本语句触及，无需恢复（MS63 Iter002）。
            if let Err(e) = self.catalog.insert_column_row(&col_row).await {
                self.compensate_column_add(table, col_row.column_index, count_before, None, None)
                    .await;
                if !outcome.is_closed() {
                    let _ = outcome.send(Err(e));
                }
                return Ok(());
            }
            // MS63 Iter002（D9/T7 序）：约束节更新置于列行写入之后、列数刷盘
            // 提交点之前——提交点 `flush_commit_point` 一并发布两变更（单发布
            // 点纪律）。纯缓冲池页变更、不刷盘。
            if checks_changed {
                if let Err(e) = self
                    .catalog
                    .update_table_checks(table, target_checks.clone())
                    .await
                {
                    // 约束节写入可能部分生效 ⇒ 补偿先恢复旧清单，再沿既有序
                    // 回退列数与列行。
                    self.compensate_column_add(
                        table,
                        col_row.column_index,
                        count_before,
                        Some(&old.checks),
                        None,
                    )
                    .await;
                    if !outcome.is_closed() {
                        let _ = outcome.send(Err(e));
                    }
                    return Ok(());
                }
            }
            // change 2026-10-13 T3 (D4): the column-count rewrite is the ALTER
            // ADD COLUMN commit point — flushed last so a reopened catalog never
            // advertises a column whose row never reached disk (orphan rows left
            // by an earlier crash stay invisible: open bounds columns by the
            // table row's `column_count`, D5).
            //
            // change 2026-10-25-ms37-defect-ledger-closure
            // Iteration 006 / Cycle 000（T7 / ISS28）：提交前失败 ⇒ **补偿**已发出的
            // 目录面变更（列定义 + 列数同时回退）——否则失败语句留下的抬高端列数
            // 与新增列行会在**下一次成功刷盘**时落盘 ⇒ 重开库可见该列（ISS28）。
            //
            // MS65 Iter003（T11）：带 UNIQUE/PK 语句的提交点走
            // `add_column_commit_ddl`——新目录面（unique 双轨节 / pk 身份）与
            // 列数在同一次行改写里原子承载（无「新面 + 旧列数」中间行副本：
            // 经 eviction/checkpoint 提前落盘时重开命中越界节 / 失配计数 /
            // 越界 pk_index 砖化面），其余脏页由提交点一并发布（单发布点纪律
            // 不变）。无约束语句走既有通道，路径与现状逐字节一致。
            let commit_result = if unique || primary_key || !new_foreign_keys.is_empty() {
                self.catalog
                    .add_column_commit_ddl(
                        table,
                        count_before + 1,
                        unique_entry,
                        unique_root_entry,
                        new_pk_tree.as_ref().map(|tree| {
                            (
                                column_name.to_string(),
                                count_before,
                                tree.root_page_id().0 as u32,
                                true,
                            )
                        }),
                        new_foreign_keys.to_vec(),
                    )
                    .await
            } else {
                self.catalog
                    .update_table_column_count_ddl(table, count_before + 1)
                    .await
            };
            if let Err(e) = commit_result {
                self.compensate_column_add(
                    table,
                    col_row.column_index,
                    count_before,
                    checks_changed.then_some(&old.checks),
                    section_snapshot.as_ref(),
                )
                .await;
                if !outcome.is_closed() {
                    let _ = outcome.send(Err(e));
                }
                return Ok(());
            }

            // 列数刷盘已经成功，活布局尚未换入。未布防时立即返回。
            crate::storage::add_column_count_flush_window::pause_at_add_column_count_flush_window(
                db_path,
            )
            .await;

            if outcome.is_closed() {
                // 接收端已关闭：不换入活布局，不交回成功。回退刷盘失败时也不再补偿。
                // MS63 Iter002：提交点已把新约束随列数一并发布到盘 ⇒ 回退同样
                // 先恢复约束节旧清单（None 时回退面与现状逐字节一致）。
                // MS65 Iter003（T11）：unique 双轨节与 pk 身份恢复同序前置。
                let _ = self
                    .catalog
                    .rollback_abandoned_add_column(
                        table,
                        col_row.column_index,
                        count_before,
                        checks_changed.then(|| old.checks.clone()),
                        section_snapshot
                            .as_ref()
                            .map(|s| s.unique_constraints.clone()),
                        section_snapshot.as_ref().map(|s| s.unique_roots.clone()),
                        section_snapshot.as_ref().filter(|s| s.restore_pk).map(|s| {
                            (
                                s.pk_column.clone(),
                                s.pk_index,
                                s.index_root_page_id,
                                s.explicit_primary_key,
                            )
                        }),
                        section_snapshot
                            .as_ref()
                            .filter(|s| s.restore_fk)
                            .map(|s| s.foreign_keys.clone()),
                    )
                    .await;
                return Ok(());
            }

            // MS65 Iter003（T11）：登记树挂接 catalog 根上下文（根分裂随
            // checkpoint 持久——register_secondary_index 先例同位；新 PK 树
            // 挂 PrimaryKey 槽，create_table 先例同款）。
            if let Some((tree, slot)) = &unique_registration {
                tree.set_catalog_context(self.catalog.clone(), slot.clone());
            }
            if let Some(tree) = &new_pk_tree {
                tree.set_catalog_context(
                    self.catalog.clone(),
                    CatalogRootSlot::PrimaryKey {
                        table: table.to_string(),
                    },
                );
            }
            // MS65 Iter003（T11）：旧 PK 树页释放（PK 身份迁移；提交点已发布
            // 新身份，旧树无目录引用——释放 best-effort，失败仅泄漏；放弃路径
            // 不释放：回退仍引用旧树）。drop_table 释放先例同型。
            if let Some(old_index) = primary_key.then(|| old.index_manager.clone()) {
                let mut released: Vec<PageId> = Vec::new();
                for page in old_index.collect_all_pages_tolerant().await {
                    if self.buffer_pool.free_page(page).await.is_ok() {
                        released.push(page);
                    }
                }
                self.buffer_pool.complete_free_release(&released, &[]);
            }

            let mut columns = old.columns.clone();
            columns.push((column_name.to_string(), column_type));
            let mut not_nulls = old.not_null.clone();
            not_nulls.push(not_null);
            let mut defaults = old.defaults.clone();
            defaults.push(default_value);

            // MS65 Iter003（T11）：PK 身份迁移换入（新列即显式主键，新树为
            // PK 树）；UNIQUE 条目换入（写口唯一预检与 UPSERT 冲突目标自动
            // 拾取——消费面零改动）。
            let mut unique_indexes = old.unique_indexes.clone();
            if let Some((tree, slot)) = &unique_registration {
                unique_indexes.push(UniqueIndexMeta {
                    columns: vec![count_before as usize],
                    index: tree.clone(),
                    slot: slot.clone(),
                });
            }
            // MS65 Iter003（T12）：FK 声明随布局换入（列序号形态已由执行器
            // TOCTOU 复检点解析；写口 FK 门与父侧处置自动拾取——消费面零改动）。
            let mut foreign_keys = old.foreign_keys.clone();
            for fk in new_foreign_keys {
                foreign_keys.push(ForeignKeyMeta {
                    name: fk.name.clone(),
                    columns: fk.columns.iter().map(|&i| i as usize).collect(),
                    parent_table: fk.parent_table.clone(),
                    parent_columns: fk.parent_columns.iter().map(|&i| i as usize).collect(),
                    on_delete: fk.on_delete,
                    on_update: fk.on_update,
                });
            }
            let (pk_column, pk_index, explicit_primary_key, index_manager) =
                if let Some(tree) = &new_pk_tree {
                    (
                        column_name.to_string(),
                        count_before as usize,
                        true,
                        tree.clone(),
                    )
                } else {
                    (
                        old.pk_column.clone(),
                        old.pk_index,
                        old.explicit_primary_key,
                        old.index_manager.clone(),
                    )
                };

            let meta = Arc::new(TableMeta {
                name: old.name.clone(),
                columns,
                not_null: not_nulls,
                defaults,
                pk_column,
                pk_index,
                explicit_primary_key,
                index_manager,
                unique_indexes,
                secondary_indexes: old.secondary_indexes.clone(),
                data_page_head: old.data_page_head,
                data_page_tail: Mutex::new(*old.data_page_tail.lock().unwrap()),
                // Iteration 003（D7）：同一张表的活布局版本共享同一状态单元。
                narrowing: old.narrowing.clone(),
                // MS61 Iteration 001（T5-b/T5-c）：自增标记与计数器单元同表共享。
                auto_increment: old.auto_increment,
                auto_increment_counter: old.auto_increment_counter.clone(),
                // MS63 Iter002：换入布局的 CHECK 清单 = 既有 + 新增（声明序）；
                // 无 CHECK 时 `target_checks` 即既有清单克隆（行为与现状一致）。
                checks: target_checks,
                // MS65 Iter001（D4）：FK 声明随布局换入逐字段保持（机械字段
                // 补行，行为零变化）；MS65 Iter003（T12）：新 FK 声明并入。
                foreign_keys,
            });
            tables.insert(table.to_string(), meta);
            // 发送失败说明接收端刚关闭。活布局已经换入，不再回退。
            let _ = outcome.send(Ok(()));
            return Ok(());
        }
    }

    /// MS65 Iter003（T11）：树阶段失败零副作用出口——此刻未触任何目录面
    ///（先建后登记，CREATE INDEX 契约）；未登记树页 best-effort 释放
    ///（CREATE INDEX 失败臂先例同型），错误经结果通道传播。
    async fn abort_add_column_trees(
        &self,
        trees: &[Arc<IndexManager>],
        outcome: oneshot::Sender<Result<()>>,
        error: StorageError,
    ) -> Result<()> {
        let mut released: Vec<PageId> = Vec::new();
        for tree in trees {
            for page in tree.collect_all_pages_tolerant().await {
                if self.buffer_pool.free_page(page).await.is_ok() {
                    released.push(page);
                }
            }
        }
        self.buffer_pool.complete_free_release(&released, &[]);
        if !outcome.is_closed() {
            let _ = outcome.send(Err(error));
        }
        Ok(())
    }

    /// MS65 Iter003（T11）：加列唯一树 / PK 树全量回填——链尾 live 行扫描
    /// （窄化改写扫描同型：指向者抑制 + 墓碑排除），宽 schema DEFAULT
    /// overlay 读回（CREATE INDEX T3-a 契约同源：窄行按声明 DEFAULT 入树），
    /// MS66 统一派生入口按键列清单派生（单列 INT 与 `to_key` 逐字节一致）。
    /// NULL 与不可容纳值不入树（CREATE INDEX 回填同款；NULL 豁免与键位门
    /// 由写口持续承载）。存量行校验已在执行臂 spawn 之前完成——本回填只做
    /// 树装载。
    async fn backfill_added_column_tree(
        buffer_pool: &Arc<BufferPool>,
        old: &TableMeta,
        tree: &Arc<IndexManager>,
        column_index: usize,
        column_type: ColumnType,
        default_value: Option<&Value>,
    ) -> Result<()> {
        let mut live_rows: Vec<RowId> = Vec::new();
        let mut pointed: HashSet<RowId> = HashSet::new();
        let mut page_id = Some(old.data_page_head);
        while let Some(pid) = page_id {
            let (next_page, rids) = buffer_pool
                .with_page_data(pid, |data| -> Result<(u32, Vec<RowId>)> {
                    let slotted = SlottedPageRef::new(data);
                    // MS37 T17: 页头槽数越界 ⇒ 明确错误（取槽**之前**判；否则
                    // 槽目录定位下溢 ⇒ 越界切片 panic ⇒ 进程 abort）。
                    if slotted.slot_count_exceeds_capacity() {
                        return Err(corrupted_data_page_slot_count_error(
                            pid.0,
                            slotted.slot_count(),
                        ));
                    }
                    let mut rids = Vec::new();
                    for index in 0..slotted.slot_count() {
                        let Some(slot) = slotted.get_slot(index) else {
                            continue;
                        };
                        // MS37 T3: 越界槽 ⇒ 明确错误（不得跳过——跳过 = 静默错读）。
                        let slot_data = slotted
                            .get_slot_data_checked(&slot)
                            .ok_or_else(|| corrupted_data_page_slot_error(pid.0, index, &slot))?;
                        if slot_data.len() < VersionHeader::SIZE {
                            continue;
                        }
                        let Some(vh) = VersionHeader::from_bytes(&slot_data[..VersionHeader::SIZE])
                        else {
                            continue;
                        };
                        // Iteration 003（MTV R1 / ISS24 的 M2）：抑制集合只承认
                        // 「指向者未被回滚」的链接——已回滚（`create_tx_id == 0`）
                        // 的指向者不抑制其前驱版本（窄化改写扫描同源）。
                        if vh.create_tx_id() != 0 {
                            if let Some(target) = vh.next_version() {
                                pointed.insert(target);
                            }
                        }
                        if !vh.is_deleted() {
                            rids.push(RowId::new(pid.0 as u32, slot.logical_id));
                        }
                    }
                    Ok((slotted.header().next_page_id, rids))
                })
                .await?;
            live_rows.extend(rids);
            page_id = if next_page == 0 {
                None
            } else {
                Some(PageId(next_page as u64))
            };
        }
        live_rows.retain(|rid| !pointed.contains(rid));
        if live_rows.is_empty() {
            return Ok(());
        }

        let mut wide_schema: Vec<ColumnType> =
            old.columns.iter().map(|(_, ct)| ct.clone()).collect();
        wide_schema.push(column_type);
        let mut wide_defaults = old.defaults.clone();
        wide_defaults.push(default_value.cloned());

        for rid in &live_rows {
            let bytes = read_tuple_from_data_page(buffer_pool, *rid, |_, b| Ok(b.to_vec())).await?;
            let values =
                crate::storage::page_format::deserialize_row(&bytes, &wide_schema, &wide_defaults)?;
            if let Some(key) = Value::derive_index_key(
                std::slice::from_ref(&wide_schema[column_index]),
                std::slice::from_ref(&values[column_index]),
            ) {
                tree.insert(key.as_bytes(), *rid).await?;
            }
        }
        Ok(())
    }

    /// MS65 Iter000（T1）：ALTER TABLE ADD CONSTRAINT … CHECK 的目录与内存
    /// 换入面——catalog-first 约束节追加 + 失败补偿 + TableMeta 换入。
    ///
    /// `alter_add_column` 骨架同型（窄化等待 → 写锁 → `add_column_must_wait`
    /// 重查 → 换入），差别只有变更面：无列行、无列数面，目录写只有一次
    /// `update_table_checks_ddl`（变长跨页更新 + 语句提交点有序刷盘，T3-R1 /
    /// D19——先例族：create_table / update_table_column_count_ddl）。失败补偿
    /// = 恢复旧约束清单（缓冲池页变更，无存储 IO，幂等——
    /// `compensate_column_add` 约束恢复段同款纪律）；接收端已关闭（语句
    /// future 被丢弃）时同样回退目录页变更，不换入活布局。纯约束节变更：
    /// 树、根与页指针不动；成功返回即提交点页已落盘（语句边界持久纪律，
    /// checkpoint 前崩溃保持）。
    pub async fn alter_add_check(
        &self,
        table: &str,
        new_checks: &[StoredCheck],
        db_path: &Path,
        outcome: oneshot::Sender<Result<()>>,
    ) -> Result<()> {
        loop {
            if let Ok(existing) = self.get_table(table).await {
                let narrowing = Arc::clone(&existing.narrowing);
                drop(existing);
                self.wait_out_same_table_narrowing(&narrowing, db_path)
                    .await;
            }

            let mut tables = self.tables.write().await;
            if tables
                .get(table)
                .is_some_and(|meta| meta.narrowing.add_column_must_wait())
            {
                drop(tables);
                continue;
            }
            let old = tables
                .get(table)
                .ok_or_else(|| StorageError::TableNotFound(table.to_string()))?;

            let mut target_checks = old.checks.clone();
            target_checks.extend(new_checks.iter().cloned());
            if let Err(e) = self
                .catalog
                .update_table_checks_ddl(table, target_checks.clone())
                .await
            {
                // 约束节写入可能部分生效 ⇒ 补偿恢复旧清单（不把补偿失败变成
                // 新的失败源，保留语句原始失败）。
                let _ = self
                    .catalog
                    .update_table_checks(table, old.checks.clone())
                    .await;
                if !outcome.is_closed() {
                    let _ = outcome.send(Err(e));
                }
                return Ok(());
            }

            if outcome.is_closed() {
                // 接收端已关闭：不换入活布局，不交回成功；目录页变更同样回退。
                let _ = self
                    .catalog
                    .update_table_checks(table, old.checks.clone())
                    .await;
                return Ok(());
            }

            let meta = Arc::new(TableMeta {
                name: old.name.clone(),
                columns: old.columns.clone(),
                not_null: old.not_null.clone(),
                defaults: old.defaults.clone(),
                pk_column: old.pk_column.clone(),
                pk_index: old.pk_index,
                explicit_primary_key: old.explicit_primary_key,
                index_manager: old.index_manager.clone(),
                unique_indexes: old.unique_indexes.clone(),
                secondary_indexes: old.secondary_indexes.clone(),
                data_page_head: old.data_page_head,
                data_page_tail: Mutex::new(*old.data_page_tail.lock().unwrap()),
                // 同一张表的活布局版本共享同一状态单元（AddColumn 先例同型）。
                narrowing: old.narrowing.clone(),
                auto_increment: old.auto_increment,
                auto_increment_counter: old.auto_increment_counter.clone(),
                // MS65 Iter000（T1）：换入布局的 CHECK 清单 = 既有 + 新增（声明
                // 序尾部）；列布局、键与索引面逐字段保持。
                checks: target_checks,
                // MS65 Iter001（D4）：FK 声明随布局换入逐字段保持（机械字段
                // 补行，行为零变化）。
                foreign_keys: old.foreign_keys.clone(),
            });
            tables.insert(table.to_string(), meta);
            // 发送失败说明接收端刚关闭。活布局已经换入，不再回退。
            let _ = outcome.send(Ok(()));
            return Ok(());
        }
    }

    /// MS65 Iter000（T2）：ALTER TABLE DROP CONSTRAINT 的目录与内存换入面
    /// ——catalog-first 约束节移除 + 失败补偿 + TableMeta 换入。
    ///
    /// `alter_add_check` 骨架同型（窄化等待 → 写锁 → `add_column_must_wait`
    /// 重查 → 换入），差别只有变更方向：目标清单 = 既有清单剔除目标名（其余
    /// 约束保留、声明序不变）。计划臂已按 builder 通道拒绝未知名，此处为直
    /// 呼构造的防御臂。零数据面改动：树、根、页指针与行数据全部不动；目录
    /// 写经 `update_table_checks_ddl` 语句提交点刷盘（T3-R1 / D19），成功
    /// 返回即移除持久（checkpoint 前崩溃保持）。
    pub async fn alter_drop_check(
        &self,
        table: &str,
        name: &str,
        db_path: &Path,
        outcome: oneshot::Sender<Result<()>>,
    ) -> Result<()> {
        loop {
            if let Ok(existing) = self.get_table(table).await {
                let narrowing = Arc::clone(&existing.narrowing);
                drop(existing);
                self.wait_out_same_table_narrowing(&narrowing, db_path)
                    .await;
            }

            let mut tables = self.tables.write().await;
            if tables
                .get(table)
                .is_some_and(|meta| meta.narrowing.add_column_must_wait())
            {
                drop(tables);
                continue;
            }
            let old = tables
                .get(table)
                .ok_or_else(|| StorageError::TableNotFound(table.to_string()))?;

            let mut target_checks = old.checks.clone();
            target_checks.retain(|check| check.name != name);
            if target_checks.len() == old.checks.len() {
                // 防御臂（计划期已拒绝未知名）：目标不在清单，零副作用返回。
                if !outcome.is_closed() {
                    let _ = outcome.send(Err(StorageError::Internal(format!(
                        "alter_drop_check: check '{name}' not found on table '{table}'"
                    ))));
                }
                return Ok(());
            }
            if let Err(e) = self
                .catalog
                .update_table_checks_ddl(table, target_checks.clone())
                .await
            {
                // 约束节写入可能部分生效 ⇒ 补偿恢复旧清单（不把补偿失败变成
                // 新的失败源，保留语句原始失败）。
                let _ = self
                    .catalog
                    .update_table_checks(table, old.checks.clone())
                    .await;
                if !outcome.is_closed() {
                    let _ = outcome.send(Err(e));
                }
                return Ok(());
            }

            if outcome.is_closed() {
                // 接收端已关闭：不换入活布局，不交回成功；目录页变更同样回退。
                let _ = self
                    .catalog
                    .update_table_checks(table, old.checks.clone())
                    .await;
                return Ok(());
            }

            let meta = Arc::new(TableMeta {
                name: old.name.clone(),
                columns: old.columns.clone(),
                not_null: old.not_null.clone(),
                defaults: old.defaults.clone(),
                pk_column: old.pk_column.clone(),
                pk_index: old.pk_index,
                explicit_primary_key: old.explicit_primary_key,
                index_manager: old.index_manager.clone(),
                unique_indexes: old.unique_indexes.clone(),
                secondary_indexes: old.secondary_indexes.clone(),
                data_page_head: old.data_page_head,
                data_page_tail: Mutex::new(*old.data_page_tail.lock().unwrap()),
                // 同一张表的活布局版本共享同一状态单元（AddColumn 先例同型）。
                narrowing: old.narrowing.clone(),
                auto_increment: old.auto_increment,
                auto_increment_counter: old.auto_increment_counter.clone(),
                // MS65 Iter000（T2）：换入布局的 CHECK 清单 = 既有剔除目标名
                // （其余保留、声明序不变）；列布局、键与索引面逐字段保持。
                checks: target_checks,
                // MS65 Iter001（D4）：FK 声明随布局换入逐字段保持（机械字段
                // 补行，行为零变化）。
                foreign_keys: old.foreign_keys.clone(),
            });
            tables.insert(table.to_string(), meta);
            // 发送失败说明接收端刚关闭。活布局已经换入，不再回退。
            let _ = outcome.send(Ok(()));
            return Ok(());
        }
    }

    /// 同表窄化令牌还在，或在途窄化已发布时，加列停在写目录之前。
    ///
    /// 暂停点真正停住过后立刻再判断，中间不做这次让出。未布防或已经摘掉时，
    /// 条件仍为真才 `yield_now` 一次再回到开头。条件变为假之后，这次让出结束，
    /// 下一次判断离开循环。
    async fn wait_out_same_table_narrowing(&self, narrowing: &NarrowingState, db_path: &Path) {
        loop {
            if !narrowing.add_column_must_wait() {
                return;
            }
            let paused =
                crate::storage::add_column_narrowing_wait::pause_at_add_column_narrowing_wait(
                    db_path,
                )
                .await;
            if !narrowing.add_column_must_wait() {
                return;
            }
            if paused {
                continue;
            }
            tokio::task::yield_now().await;
        }
    }

    /// MS65 Iter002（T8/R9）：`ALTER TABLE … RENAME TO` 的目录与内存换入面
    /// ——零数据搬移（数据页、树根、页链、索引条目全部不动），六步目录改写
    /// 序（design D10）：
    ///
    /// 1. **意图记录**（T10 接入；本 Iteration 内 T8/T9 交付期间为挂点桩位
    ///    ——中间态崩溃窗口由 T10 在本 Iteration 内闭合，Iteration Acceptance
    ///    在 T10 后统一判定，Iter001 T4→T7 同型）。
    /// 2. 子表 FK 父名改写（T9）。
    /// 3. 本表 CHECK 限定引用改写（T9）。
    /// 4. 视图行 `view_sql` 扫描改写（T9）。
    /// 5. `__columns` 行 `table_name` 改写（每列一行，先行于表行）。
    /// 6. `__tables` 行改名（**提交点**——表行先行会产生「新名表行 + 旧名列
    ///    行」中间态，open `open_or_init` 按名找不到列行即表损坏；列行先行 +
    ///    表行收尾 ⇒ 任何目录写错误按已完成步骤逆序回退，旧名保留零半状态）。
    /// 7. 内存换入（新名 insert / 旧名 remove / `meta.name` 更新，机械字段
    ///    保持先例 `alter_add_check` swap-in 同型）。
    ///
    /// 补偿回退幂等：执行中目录写错误 → 按已完成步骤逆序回退（字段已旧名
    /// 则跳过），不把补偿失败变成新的失败源（保留语句原始失败）。计划臂已拒
    /// 绝同名与冲突，此处 old==new 与目标占用为直呼构造的防御臂（执行器侧
    /// TOCTOU 复检先行）。
    pub async fn rename_table(
        &self,
        old: &str,
        new: &str,
        tx_id: u64,
        wal: Option<Arc<crate::wal::WALBuffer>>,
        db_path: &Path,
        outcome: oneshot::Sender<Result<Vec<(String, String)>>>,
    ) -> Result<()> {
        loop {
            if let Ok(existing) = self.get_table(old).await {
                let narrowing = Arc::clone(&existing.narrowing);
                drop(existing);
                self.wait_out_same_table_narrowing(&narrowing, db_path)
                    .await;
            }

            // 消费面快照（写锁**之前**——`referencing_foreign_keys` 走读锁，
            // 不可在本方法持有的写锁内重入）。写闸门串行下快照到写锁之间无
            // 并发 ALTER。
            let children: Vec<String> = self
                .referencing_foreign_keys(old)
                .await
                .into_iter()
                .map(|(meta, _fk)| meta.name.clone())
                .collect();

            let mut tables = self.tables.write().await;
            if tables
                .get(old)
                .is_some_and(|meta| meta.narrowing.add_column_must_wait())
            {
                drop(tables);
                continue;
            }
            let old_meta = tables
                .get(old)
                .ok_or_else(|| StorageError::TableNotFound(old.to_string()))?;

            // 直呼构造防御臂（计划期已拒绝同名与冲突）：同名 = 零目录触碰。
            if old == new {
                if !outcome.is_closed() {
                    let _ = outcome.send(Ok(Vec::new()));
                }
                return Ok(());
            }
            let old_meta = old_meta.clone();

            // 步 1（T10/R11）：**意图记录**——语句的首个持久动作，先于步骤 2
            // 任何目录改写并**等待写盘**（`append_and_wait_checked`：记录入队
            // 与等待登记同闸门，按实际写入结果返回，不假 `Ok`）。与该语句的
            // `CommitTxn` 在同一次持久化中落地 ⇒ 恢复期只有已提交意图发布收敛；
            // 提交点未达（中止 / 被放弃）的意图随事务未决自然失效（不发布，
            // 目录改写仅存脏页——崩溃后旧名保留零半状态，S23 态 A）。写失败 ⇒
            // 零目录触碰直接报错（意图先行 ⇒ 不存在「改写已落盘而意图丢失」
            // 窗口）。
            if let Some(wal) = &wal {
                if let Err(e) = wal
                    .append_and_wait_checked(
                        crate::wal::WalRecord::TableRename {
                            tx_id,
                            old_name: old.to_string(),
                            new_name: new.to_string(),
                        },
                        tx_id,
                    )
                    .await
                {
                    if !outcome.is_closed() {
                        let _ = outcome.send(Err(StorageError::WalError(e.to_string())));
                    }
                    return Ok(());
                }
            }

            // MS65 Iter002（T10/S23）：意图窗口暂停点（测试支撑，路径限定 +
            // 一次消费 + 默认不生效）——「意图已持久、提交点未达」的中间态
            // 注入点（崩溃夹具态 A 停在这里；未布防零行为变化）。
            crate::executor::ddl_commit_window::pause_at_rename_intent_window(db_path).await;

            // 补偿记录：步 2–4 的已改写面（逆序回退输入；字段已旧名跳过，
            // 幂等）。
            let mut changed_children: Vec<String> = Vec::new();
            let mut checks_changed = false;
            let mut changed_views: Vec<(String, String)> = Vec::new();
            // 逆序补偿闭包：视图行 → CHECK → 子表 FK 父名（已完成步骤逆序）。
            macro_rules! compensate_refs {
                () => {{
                    for (view, old_sql) in changed_views.iter().rev() {
                        let _ = self.catalog.update_view_row_sql(view, old_sql).await;
                    }
                    if checks_changed {
                        let _ = self
                            .catalog
                            .update_table_checks(old, old_meta.checks.clone())
                            .await;
                    }
                    for child in changed_children.iter().rev() {
                        let _ = self
                            .catalog
                            .update_table_foreign_keys_parent(child, new, old)
                            .await;
                    }
                }};
            }

            // 步 2：子表 FK 父名改写（目录尾段结构化字段直接改值，D11 无文本
            // 解析）。消费面定位 = 写锁前快照的 `referencing_foreign_keys(旧名)`
            // 反查通道。失败 ⇒ 此前零目录触碰，直接报错。
            for child in &children {
                if let Err(e) = self
                    .catalog
                    .update_table_foreign_keys_parent(child, old, new)
                    .await
                {
                    if !outcome.is_closed() {
                        let _ = outcome.send(Err(e));
                    }
                    return Ok(());
                }
                changed_children.push(child.clone());
            }

            // 步 3：本表 CHECK 限定引用改写（重解析 → 复合标识符第一段 == 旧名
            // → 重渲染回写；不引用旧名零字节改动）。重解析失败 = 损坏文本，
            // 按 CheckConstraintBroken 同族诚实化点名（SQL 层不可达，仅防御）。
            let mut target_checks = Vec::with_capacity(old_meta.checks.len());
            for check in &old_meta.checks {
                match crate::parser::rewrite::rewrite_check_qualifier(&check.expr, old, new) {
                    Ok(Some(expr)) => {
                        target_checks.push(StoredCheck {
                            name: check.name.clone(),
                            expr,
                        });
                        checks_changed = true;
                    }
                    Ok(None) => target_checks.push(check.clone()),
                    Err(reason) => {
                        compensate_refs!();
                        if !outcome.is_closed() {
                            let _ = outcome.send(Err(StorageError::Internal(format!(
                                "RENAME TO: check '{}' on table '{}' carries a broken expression ({reason})",
                                check.name, old
                            ))));
                        }
                        return Ok(());
                    }
                }
            }
            if checks_changed {
                if let Err(e) = self
                    .catalog
                    .update_table_checks(old, target_checks.clone())
                    .await
                {
                    compensate_refs!();
                    if !outcome.is_closed() {
                        let _ = outcome.send(Err(e));
                    }
                    return Ok(());
                }
            }

            // 步 4：视图行 `view_sql` 扫描改写（kind=View 行逐行重解析，表引用
            // 名 == 旧名 → 回写新名；不引用旧名的视图行零字节改动）。内存
            // `Database.views` 同步由执行器臂协调（TableManager 不持有 views）
            // ——成功值携带 (视图名, 新文本) 清单。
            let mut renamed_views: Vec<(String, String)> = Vec::new();
            for row in self.catalog.scan_views().await? {
                let Some(sql) = &row.view_sql else {
                    continue;
                };
                match crate::parser::rewrite::rewrite_view_table_refs(sql, old, new) {
                    Ok(Some(new_sql)) => {
                        if let Err(e) = self
                            .catalog
                            .update_view_row_sql(&row.table_name, &new_sql)
                            .await
                        {
                            compensate_refs!();
                            if !outcome.is_closed() {
                                let _ = outcome.send(Err(e));
                            }
                            return Ok(());
                        }
                        changed_views.push((row.table_name.clone(), sql.clone()));
                        renamed_views.push((row.table_name, new_sql));
                    }
                    Ok(None) => {}
                    Err(reason) => {
                        compensate_refs!();
                        if !outcome.is_closed() {
                            let _ = outcome.send(Err(StorageError::Internal(format!(
                                "RENAME TO: view '{}' carries a broken definition ({reason})",
                                row.table_name
                            ))));
                        }
                        return Ok(());
                    }
                }
            }

            // 步 5：列行表名改写（先行）。失败 ⇒ 逆序回退步 2–4，旧名保留零
            // 半状态。
            if let Err(e) = self.catalog.rename_column_rows(old, new).await {
                compensate_refs!();
                if !outcome.is_closed() {
                    let _ = outcome.send(Err(e));
                }
                return Ok(());
            }
            // 步 6：表行改名（提交点）。失败 ⇒ 逆序回退步 5 → 2–4（列行新名 →
            // 旧名，已旧名跳过），旧名保留零半状态。
            if let Err(e) = self.catalog.rename_table_row(old, new).await {
                let _ = self.catalog.rename_column_rows(new, old).await;
                compensate_refs!();
                if !outcome.is_closed() {
                    let _ = outcome.send(Err(e));
                }
                return Ok(());
            }

            if outcome.is_closed() {
                // 接收端已关闭：不换入活布局，不交回成功；目录面变更同样回退
                //（逆序：表行 → 列行 → 视图行 → CHECK → 子表 FK，幂等）。
                let _ = self.catalog.rename_table_row(new, old).await;
                let _ = self.catalog.rename_column_rows(new, old).await;
                compensate_refs!();
                return Ok(());
            }

            // 步 7：内存换入——新名 insert / 旧名 remove / `meta.name` 更新；
            // 机械字段逐字段保持（alter_add_check swap-in 先例同型：树、根、
            // 页指针、索引实例、窄化单元、自增单元全部携带）。子表 FK 内存
            // 投影同步换入（消费表投影重建——目录尾段已在步 2 改写）。数据面
            // 零触碰。
            let fk_fixed: std::collections::HashSet<&str> =
                changed_children.iter().map(|s| s.as_str()).collect();
            let fix_parent = |mut meta: crate::storage::data::TableMeta,
                              is_child: bool|
             -> crate::storage::data::TableMeta {
                if is_child {
                    for fk in meta.foreign_keys.iter_mut() {
                        if fk.parent_table == old {
                            fk.parent_table = new.to_string();
                        }
                    }
                }
                meta
            };
            // 消费表投影换入（除被改表自身——它在下方携带修复后的 FK 一并换入）。
            for child in &changed_children {
                if child == old {
                    continue;
                }
                if let Some(meta) = tables.get(child) {
                    let swapped = Arc::new(fix_parent(
                        crate::storage::data::TableMeta {
                            name: meta.name.clone(),
                            columns: meta.columns.clone(),
                            not_null: meta.not_null.clone(),
                            defaults: meta.defaults.clone(),
                            pk_column: meta.pk_column.clone(),
                            pk_index: meta.pk_index,
                            explicit_primary_key: meta.explicit_primary_key,
                            index_manager: meta.index_manager.clone(),
                            unique_indexes: meta.unique_indexes.clone(),
                            secondary_indexes: meta.secondary_indexes.clone(),
                            data_page_head: meta.data_page_head,
                            data_page_tail: Mutex::new(*meta.data_page_tail.lock().unwrap()),
                            narrowing: meta.narrowing.clone(),
                            auto_increment: meta.auto_increment,
                            auto_increment_counter: meta.auto_increment_counter.clone(),
                            checks: meta.checks.clone(),
                            foreign_keys: meta.foreign_keys.clone(),
                        },
                        true,
                    ));
                    tables.insert(child.clone(), swapped);
                }
            }
            let renamed = fix_parent(
                crate::storage::data::TableMeta {
                    name: new.to_string(),
                    columns: old_meta.columns.clone(),
                    not_null: old_meta.not_null.clone(),
                    defaults: old_meta.defaults.clone(),
                    pk_column: old_meta.pk_column.clone(),
                    pk_index: old_meta.pk_index,
                    explicit_primary_key: old_meta.explicit_primary_key,
                    index_manager: old_meta.index_manager.clone(),
                    unique_indexes: old_meta.unique_indexes.clone(),
                    secondary_indexes: old_meta.secondary_indexes.clone(),
                    data_page_head: old_meta.data_page_head,
                    data_page_tail: Mutex::new(*old_meta.data_page_tail.lock().unwrap()),
                    narrowing: old_meta.narrowing.clone(),
                    auto_increment: old_meta.auto_increment,
                    auto_increment_counter: old_meta.auto_increment_counter.clone(),
                    // CHECK 内存投影与目录文本清单同源——步 3 已改写的清单换入
                    //（无命中时保持原清单）。
                    checks: if checks_changed { target_checks } else { old_meta.checks.clone() },
                    foreign_keys: old_meta.foreign_keys.clone(),
                },
                fk_fixed.contains(old),
            );
            tables.insert(new.to_string(), Arc::new(renamed));
            tables.remove(old);
            // 发送失败说明接收端刚关闭。活布局已经换入，不再回退。
            let _ = outcome.send(Ok(renamed_views));
            return Ok(());
        }
    }

    /// change 2026-10-25-ms37-defect-ledger-closure
    /// Iteration 006 / Cycle 000（T7 / ISS28）：回退一次「已发出但未提交」的
    /// `ALTER TABLE ADD COLUMN` 目录面变更。
    ///
    /// **列定义**（移除本次新增的列行）与**列数**（恢复为语句前的值）**同时**
    /// 回退；顺序 = **先**降列数、**再**移除列行——列数是目录广告的唯一权威，
    /// 先降列数 ⇒ 中途崩溃留下的孤儿列行不可见（`open_or_init` 按列数截断列
    /// 定义），与「ADD COLUMN 的提交点顺序」相反。
    ///
    /// MS63 Iter002（D9）：带 CHECK 时追加**先恢复约束节旧清单**为第一步——
    /// 陈旧约束驻留表行与列数无关、重开即生效（砖化面），先恢复 ⇒ 恢复完成
    /// 后只剩上述 ISS28 已处置的列可见性窗口；`restore_checks` 为 `None` 时
    /// 补偿序列与现状逐字节一致。
    ///
    /// 回退**不做存储 IO**（只改缓冲池页）⇒ 在存储正在失败时也能完成 ⇒ 补偿
    /// 本身不成为新的失败源：补偿失败时**保留**语句的原始失败（不把补偿失败
    /// 变成新的失败源）。
    async fn compensate_column_add(
        &self,
        table: &str,
        column_index: u32,
        count_before: u32,
        restore_checks: Option<&[StoredCheck]>,
        restore_sections: Option<&AddColumnSectionSnapshot>,
    ) {
        // MS63 Iter002（D9/T7 序）：补偿序扩展——**先**恢复约束节旧清单、
        // **再**降列数、**再**移除列行。陈旧约束驻留表行与列数无关、重开即
        // 生效，引用不存在列的约束使该表写入计划期 42703 点名失败（砖化面）
        // ——与 ISS28 同理（失败语句目录面变更不得随下一次成功刷盘泄漏）；
        // 先恢复约束节 ⇒ 恢复完成后只剩既有 ISS28 已处置的列可见性窗口。
        // 恢复仍只改缓冲池页、无存储 IO、幂等、不成为新失败源（纪律不变）。
        // `None` 时跳过（无 CHECK 路径补偿序列与现状逐字节一致）。
        //
        // MS65 Iter003（T11）：unique 双轨节与 pk 身份恢复同序前置（越界节 /
        // 失配计数 / 越界 pk_index 的重开砖化面同理）——提交点失败时提交
        // 闭包可能已部分生效（变长副本 + 旧副本删除的脏页）。
        if let Some(old_checks) = restore_checks {
            let _ = self
                .catalog
                .update_table_checks(table, old_checks.to_vec())
                .await;
        }
        if let Some(snapshot) = restore_sections {
            let _ = self
                .catalog
                .restore_table_unique_constraints_no_flush(
                    table,
                    snapshot.unique_constraints.clone(),
                )
                .await;
            let _ = self
                .catalog
                .restore_table_unique_roots_no_flush(table, snapshot.unique_roots.clone())
                .await;
            if snapshot.restore_pk {
                let _ = self
                    .catalog
                    .restore_table_pk_identity_no_flush(
                        table,
                        &snapshot.pk_column,
                        snapshot.pk_index,
                        snapshot.index_root_page_id,
                        snapshot.explicit_primary_key,
                    )
                    .await;
            }
            if snapshot.restore_fk {
                let _ = self
                    .catalog
                    .restore_table_foreign_keys_no_flush(table, snapshot.foreign_keys.clone())
                    .await;
            }
        }
        if self
            .catalog
            .restore_table_column_count_no_flush(table, count_before)
            .await
            .is_ok()
        {
            // 列数已降回 ⇒ 移除本次新增的列行（找不到即无操作）。
            let _ = self.catalog.remove_column_row_at(table, column_index).await;
        }
    }

    /// change 2026-10-24-ms34-issue-fix-index-atomicity-and-ddl-catalog /
    /// Iteration 001 (D5, ISS21): ALTER TABLE DROP COLUMN — remove a
    /// non-key column.
    ///
    /// The catalog narrowing is NOT part of this statement's transactional
    /// body. The body does the guard checks, computes the narrowed layout and
    /// rewrites every live row DELETE+INSERT inside the caller's transaction;
    /// the catalog change is handed back as a [`PendingColumnDrop`] and
    /// applied at the statement's commit point by
    /// [`TableManager::apply_column_drop`].
    ///
    /// Rationale (ISS21): narrowing the catalog *before* the data-plane
    /// rewrite left an abandoned or failed DDL with a narrowed catalog and
    /// unwritten rows — the directory advertised 2 columns while the rows
    /// still carried 3. Deferring the narrowing to the commit point makes the
    /// directory change and the data-plane rewrite live and die together: an
    /// abandoned or failed statement leaves neither.
    ///
    /// Guard matrix (defense arm — the planner rejects these earlier):
    /// last column / PK / UNIQUE-declared / secondary-indexed column.
    pub async fn alter_drop_column(
        &self,
        table: &str,
        column_name: &str,
        tx_id: u64,
        tx_manager: Arc<crate::transaction::TransactionManager>,
        wal: Option<Arc<crate::wal::WALBuffer>>,
        // MS63 Iter003（R10/D13）：DROP 后存活的 CHECK 约束清单（计划臂按
        // 持久化文本的列引用集合算出，声明序）。
        surviving_checks: &[StoredCheck],
    ) -> Result<PendingColumnDrop> {
        let old = self.get_table(table).await?;

        // Defense guards (planner rejects earlier; direct construction only)
        let removed = old
            .columns
            .iter()
            .position(|(name, _)| name == column_name)
            .ok_or_else(|| {
                StorageError::Internal(format!(
                    "alter_drop_column: column '{}' not found on table '{}'",
                    column_name, table
                ))
            })?;
        if old.columns.len() == 1 {
            return Err(StorageError::Internal(
                "cannot drop the last column of a table".into(),
            ));
        }
        if old.pk_index == removed {
            return Err(StorageError::Internal(format!(
                "column '{}' is the PRIMARY KEY and cannot be dropped",
                column_name
            )));
        }
        if old
            .unique_indexes
            .iter()
            .any(|entry| entry.columns.contains(&removed))
        {
            return Err(StorageError::Internal(format!(
                "column '{}' is UNIQUE-declared and cannot be dropped",
                column_name
            )));
        }
        if old
            .secondary_indexes
            .iter()
            .any(|s| s.column_index == removed || s.extra_column_indexes.contains(&removed))
        {
            return Err(StorageError::Internal(format!(
                "column '{}' is referenced by a secondary index and cannot be dropped (drop the index first)",
                column_name
            )));
        }

        // change 2026-10-25-ms37-defect-ledger-closure
        // Iteration 006 / Cycle 000（T8 / ISS29）：**在途窄化的所有权令牌**——
        // 在数据面改写开始**之前**取得。取不到 ⇒ 该表已有在途窄化 ⇒ 显式
        // 拒绝并发的窄化 DDL（不排队、不改写数据面、不产生任何目录面变更）。
        let Some(narrowing_token) = old.narrowing.try_acquire() else {
            return Err(StorageError::ExecutionError(format!(
                "table '{}' already has an in-flight ALTER TABLE DROP COLUMN; \
                 concurrent narrowing DDL refused",
                old.name
            )));
        };
        // 守卫随本句活到语句结束——异常 / 放弃路径由它兜底释放令牌与在途状态，
        // 避免该表永久不可读。守卫在取到令牌的**紧后**创建 ⇒ 此后任何提前
        // 返回都会释放令牌。
        let narrowing_guard = NarrowingGuard::new(old.narrowing.clone(), narrowing_token);

        // 1. The dropped column's catalog definition, with its original
        // ordinal. Read while the catalog still describes the old layout —
        // the narrowing itself is deferred to the commit point.
        let removed_column = self
            .catalog
            .scan_columns(&old.name)
            .await?
            .into_iter()
            .find(|c| c.column_index == removed as u32)
            .ok_or_else(|| {
                StorageError::Internal(format!(
                    "alter_drop_column: no catalog column row at ordinal {} for table '{}'",
                    removed, old.name
                ))
            })?;
        let new_column_count = old.columns.len() as u32 - 1;

        // 2. The narrowed in-memory layout — the rewrite writes the narrowed
        // tuples and their index keys against it. The live table mapping is
        // switched only at the commit point (`apply_column_drop`).
        // MS63 Iter003（D13）：窄化布局携带存活清单，提交点安装与 WAL 意图
        // 记录同源。
        let new_meta = narrowed_meta(&old, removed, surviving_checks.to_vec());

        // 3. Implicit-transaction row rewrite: every live (chain-tail,
        // non-tombstone) row is deleted (tombstone + index cleanup + WAL)
        // and re-inserted as the narrowed row (fresh tuple + index rebuild
        // + WAL). All through the same WAL records / version chain /
        // index paths the DML executors use.
        //
        // change 2026-10-24-open-defect-batch-storage-ddl-legacy-evidence
        // Iteration 003（design D7 / ISS25）：**改写开始处发布在途窄化状态**
        // ——发布后到目录窄化生效前，读路径对该表给出明确拒绝，绝不返回按位置
        // 错位的值。清除点：`apply_column_drop`（目录窄化生效后）与语句作用域
        // 守卫（异常 / 放弃路径）。
        //
        // change 2026-10-25-ms37-defect-ledger-closure
        // Iteration 006 / Cycle 000（T8 / ISS29）：发布由**令牌持有者**执行。
        old.narrowing.publish_narrowing(narrowing_token);
        let old_schema: Vec<ColumnType> = old.columns.iter().map(|(_, ct)| ct.clone()).collect();
        let new_schema: Vec<ColumnType> =
            new_meta.columns.iter().map(|(_, ct)| ct.clone()).collect();

        let mut live_rows: Vec<RowId> = Vec::new();
        let mut pointed: HashSet<RowId> = HashSet::new();
        let mut page_id = Some(old.data_page_head);
        while let Some(pid) = page_id {
            let (next_page, rids) = self
                .buffer_pool
                .with_page_data(pid, |data| -> Result<(u32, Vec<RowId>)> {
                    let slotted = SlottedPageRef::new(data);
                    // MS37 T17: 页头槽数越界 ⇒ 明确错误（取槽**之前**判；否则
                    // 槽目录定位下溢 ⇒ 越界切片 panic ⇒ 进程 abort）。
                    if slotted.slot_count_exceeds_capacity() {
                        return Err(corrupted_data_page_slot_count_error(
                            pid.0,
                            slotted.slot_count(),
                        ));
                    }
                    let mut rids = Vec::new();
                    for index in 0..slotted.slot_count() {
                        let Some(slot) = slotted.get_slot(index) else {
                            continue;
                        };
                        // MS37 T3: 越界槽 ⇒ 明确错误（不得跳过——跳过 = 静默错读）。
                        let slot_data = slotted
                            .get_slot_data_checked(&slot)
                            .ok_or_else(|| corrupted_data_page_slot_error(pid.0, index, &slot))?;
                        if slot_data.len() < VersionHeader::SIZE {
                            continue;
                        }
                        let Some(vh) = VersionHeader::from_bytes(&slot_data[..VersionHeader::SIZE])
                        else {
                            continue;
                        };
                        // change 2026-10-24-open-defect-batch-storage-ddl-legacy-evidence
                        // Iteration 001（MTV R1 / ISS24 的 M2）：抑制集合只承认
                        // 「指向者未被回滚」的链接——已回滚（`create_tx_id == 0`）
                        // 的指向者不抑制其前驱版本，与
                        // `DataScanExecutor::superseder_suppresses` 同源。
                        if vh.create_tx_id() != 0 {
                            if let Some(target) = vh.next_version() {
                                pointed.insert(target);
                            }
                        }
                        if !vh.is_deleted() {
                            rids.push(RowId::new(pid.0 as u32, slot.logical_id));
                        }
                    }
                    Ok((slotted.header().next_page_id, rids))
                })
                .await?;
            live_rows.extend(rids);
            page_id = if next_page == 0 {
                None
            } else {
                Some(PageId(next_page as u64))
            };
        }
        live_rows.retain(|rid| !pointed.contains(rid));

        for rid in &live_rows {
            // Read the old row (width-aware: narrow pre-ADD rows are legal).
            let old_bytes =
                read_tuple_from_data_page(&self.buffer_pool, *rid, |_, b| Ok(b.to_vec())).await?;
            let old_values = crate::storage::page_format::deserialize_row(
                &old_bytes,
                &old_schema,
                &old.defaults,
            )?;
            // MS66（T3）：显式主键按统一派生入口派生（非 INT 主键为哈希派生
            // 键，修复前 `to_key` 对非 Int 值为 None，窄化重写丢失条目维护）；
            // 隐式首列主键通道保持 `to_key` 语义（A1/S17）。
            let old_pk_key = if old.explicit_primary_key {
                crate::executor::Value::derive_index_key(
                    std::slice::from_ref(&old.columns[old.pk_index].1),
                    std::slice::from_ref(&old_values[old.pk_index]),
                )
            } else {
                old_values[old.pk_index].to_key()
            };
            let old_unique_keys: Vec<(Arc<IndexManager>, Vec<u8>)> = old
                .unique_indexes
                .iter()
                // MS66（D5）：多列承载——按条目键列清单统一派生（单列 INT
                // 与 to_key 逐字节一致，既有字节面不变）。
                .filter_map(|entry| {
                    let types: Vec<ColumnType> = entry
                        .columns
                        .iter()
                        .map(|idx| old.columns[*idx].1.clone())
                        .collect();
                    let values: Vec<Value> =
                        entry.columns.iter().map(|idx| old_values[*idx].clone()).collect();
                    Value::derive_index_key(&types, &values)
                        .map(|k| (entry.index.clone(), k.as_bytes().to_vec()))
                })
                .collect();
            let old_secondary_keys: Vec<(Arc<IndexManager>, Vec<u8>)> = old
                .secondary_indexes
                .iter()
                .filter_map(|s| {
                    s.derive_key(&old_schema, &old_values)
                        .map(|k| (s.index.clone(), k.as_bytes().to_vec()))
                })
                .collect();

            // DELETE leg: independent tombstone slot (DeleteExecutor shape).
            //
            // change 2026-10-24-open-defect-batch-storage-ddl-legacy-evidence
            // Iteration 001 (ISS22): both legs append through the LIVE table
            // meta (`old`), so the rewrite owns exactly one tail pointer and
            // one chain-advance path. Two independent tails (`old` for the
            // DELETE leg, `new_meta` for the INSERT leg) each allocate a new
            // page when the tail page fills and each overwrite the chain's
            // `next` pointer — the page allocated first falls out of the
            // chain and the rows written there become unreachable.
            //
            // Iteration 001 (ISS24): the tombstone is written **without** its
            // chain pointer, registered with the transaction manager, and only
            // then linked to the old row. The abandon window (the statement
            // future is dropped) may land between "the version slot is
            // written" and "the version is registered" — a tombstone that
            // already carries its chain pointer suppresses its predecessor by
            // the deleter's transaction state, and the reclaim cannot see the
            // unregistered version ⇒ the abandoned rewrite hides the row it
            // started rewriting. A tombstone without a chain pointer
            // suppresses nothing, so that window is harmless. The slot's final
            // content (create_tx / delete sentinel / chain pointer) is
            // byte-identical to the DeleteExecutor shape.
            let tombstone = VersionHeader::new(tx_id, None).mark_deleted();
            let tombstone_rid = self.write_tuple(&old, &tombstone, &[]).await?;
            self.buffer_pool
                .clear_all_visible(PageId(tombstone_rid.page_id as u64));
            self.buffer_pool
                .clear_all_visible(PageId(rid.page_id as u64));

            // 登记在链指针之前——登记之后回收才看得见这个版本（放弃窗口内的
            // 墓碑必须能被中和）。
            tx_manager
                .record_version(tx_id, &old.name, tombstone_rid)
                .await;

            // 补链指针：墓碑指向被删的旧行。
            update_version_header_in_data_page(
                &self.buffer_pool,
                tombstone_rid,
                VersionHeader::new(tx_id, None)
                    .with_next_version(*rid)
                    .mark_deleted(),
                &[],
            )
            .await?;

            // 索引条目清理在链指针之后——放弃窗口落在链指针之前时，条目仍在位。
            if let Some(key) = &old_pk_key {
                // MS66（D7）：delete_exact 只删本行条目（哈希派生键下同键可有
                // 多行，歧义 delete 原语禁用，镜像 DeleteExecutor 升级）。
                // MS66 rework（D12）：PK 通道走重平衡变体。
                old.index_manager
                    .delete_exact_rebalancing(key.as_bytes(), *rid)
                    .await?;
            }
            for (uindex, key) in &old_unique_keys {
                uindex.delete(key).await?;
            }
            for (sindex, key) in &old_secondary_keys {
                sindex.delete_exact(key, *rid).await?;
            }

            if let Some(wal) = &wal {
                wal.append(crate::wal::WalRecord::Delete {
                    tx_id,
                    table_name: old.name.clone(),
                    row_id: *rid,
                })
                .await;
            }

            // INSERT leg: narrowed row (shifted column order), fresh tuple.
            let new_values: Vec<Value> = old_values
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != removed)
                .map(|(_, v)| v.clone())
                .collect();
            let size = crate::storage::page_format::compute_tuple_size(&new_values, &new_schema);
            let mut buf = vec![0u8; size];
            let written =
                crate::storage::page_format::serialize_tuple(&new_values, &new_schema, &mut buf)?;
            buf.truncate(written);

            let vh = VersionHeader::new(tx_id, None);
            // ISS22: same live-table append path as the DELETE leg — one
            // tail pointer, one chain-advance path for the whole rewrite.
            let new_rid = self.write_tuple(&old, &vh, &buf).await?;
            self.buffer_pool
                .clear_all_visible(PageId(new_rid.page_id as u64));

            // MS66（T3）：新条目按显式性分支派生（显式主键统一派生入口；
            // 隐式首列主键 `to_key`，A1/S17）。
            let new_pk_key = if new_meta.explicit_primary_key {
                crate::executor::Value::derive_index_key(
                    std::slice::from_ref(&new_meta.columns[new_meta.pk_index].1),
                    std::slice::from_ref(&new_values[new_meta.pk_index]),
                )
            } else {
                new_values[new_meta.pk_index].to_key()
            };
            if let Some(key) = &new_pk_key {
                new_meta
                    .index_manager
                    .insert(key.as_bytes(), new_rid)
                    .await?;
            }
            for entry in &new_meta.unique_indexes {
                let types: Vec<ColumnType> = entry
                    .columns
                    .iter()
                    .map(|idx| new_meta.columns[*idx].1.clone())
                    .collect();
                let values: Vec<Value> = entry
                    .columns
                    .iter()
                    .map(|idx| new_values[*idx].clone())
                    .collect();
                if let Some(key) = Value::derive_index_key(&types, &values) {
                    entry.index.insert(key.as_bytes(), new_rid).await?;
                }
            }
            for sindex in &new_meta.secondary_indexes {
                if let Some(key) = sindex.derive_key(&new_schema, &new_values) {
                    sindex.index.insert(key.as_bytes(), new_rid).await?;
                }
            }

            tx_manager
                .record_version(tx_id, &new_meta.name, new_rid)
                .await;
            if let Some(wal) = &wal {
                wal.append(crate::wal::WalRecord::Insert {
                    tx_id,
                    table_name: new_meta.name.clone(),
                    row_id: new_rid,
                    tuple_data: buf,
                })
                .await;
            }
        }

        // ISS22: the rewrite appended through the live table meta, so the
        // narrowed meta's own tail pointer never advanced. The commit point
        // installs the narrowed layout as the live mapping — it must carry the
        // real chain terminal, otherwise the next append would start from a
        // stale page and fork the chain again.
        *new_meta.data_page_tail.lock().unwrap() = *old.data_page_tail.lock().unwrap();

        // change 2026-10-25-ms37-defect-ledger-closure
        // Iteration 006 / Cycle 000（T6）：**窄化意图记录**——数据面改写成功
        // **之后**、事务提交**之前**写入。与该事务的数据面记录、`CommitTxn`
        // 在**同一次持久化**中落地（`WALBuffer::append` + 提交时的组提交）
        // ⇒ 不出现「意图已持久但数据面未提交」或「数据面已提交但意图不存在」。
        //
        // 改写失败 / 语句中止 ⇒ 本行不可达 ⇒ **不产生**意图记录。
        //
        // MS63 Iter003（D13）：存活清单 ≠ 原清单（子集关系下长度相等即内容
        // 相等）时载荷尾段携带存活清单；相等（无 CHECK 表、未删到任何约束
        // 的 DROP）不写——WAL 字节面与现状逐字节一致（S13）。
        if let Some(wal) = &wal {
            let checks_changed = surviving_checks.len() != old.checks.len();
            // fix-batch-call-arg-and-drop-rewrite Iter001（D3）：意图写入改发
            // V2（0x0E）——载荷携带被删列名，恢复期按名发布；0x0A 写入点
            // 退役（既有记录仍由 v1 fallback 臂承载）。
            wal.append(crate::wal::WalRecord::ColumnNarrowingV2 {
                tx_id,
                table_name: old.name.clone(),
                removed_column_index: removed as u32,
                new_column_count,
                dropped_column_name: removed_column.column_name.clone(),
                surviving_checks: if checks_changed {
                    Some(surviving_checks.to_vec())
                } else {
                    None
                },
            })
            .await;
        }

        Ok(PendingColumnDrop {
            table: old.name.clone(),
            removed_column,
            new_column_count,
            _narrowing_guard: narrowing_guard,
            narrowed_layout: Arc::clone(&new_meta),
        })
    }

    /// Apply a completed `ALTER TABLE DROP COLUMN`'s catalog change and switch
    /// the live table mapping to the narrowed layout.
    ///
    /// This is the statement's commit point (ISS21 / design D5): it runs
    /// **after** the statement's transaction has committed, never inside the
    /// transactional body. An abandoned or failed DDL therefore applies
    /// nothing — the catalog keeps the pre-statement column definition and
    /// count, and the live layout stays the old one.
    ///
    /// The catalog change is applied in the ADD COLUMN commit-point order:
    /// the column rows first, the advertising column count last.
    /// `update_table_column_count_ddl` flushes every dirty page except the
    /// count page first and the count page last, so a crash can never leave a
    /// durable count that the column rows do not back.
    ///
    /// 正常路径安装 [`PendingColumnDrop`] 里捕获的布局。目录列数已经等于目标时
    /// 不改页，也不替换活布局。列数还不等时先改写列行、再下调列数，成功后插入
    /// 捕获的那一份 `Arc`。目录步骤失败时不插入，保留在途窄化，语句仍返回成功。
    ///
    /// 恢复期和 [`TableManager::publish_committed_narrowings`] 仍走
    /// [`TableManager::publish_column_narrowing`] 的推导安装。
    pub async fn apply_column_drop(&self, pending: &PendingColumnDrop) -> Result<()> {
        let install = match self.catalog_column_count(&pending.table).await {
            Ok(Some(count)) if count == pending.new_column_count => false,
            Ok(_) => true,
            Err(_) => {
                pending.keep_narrowing();
                return Ok(());
            }
        };
        if install {
            // 按名入口（fix-batch-call-arg-and-drop-rewrite Iter001）：语句
            // 提交点的目录是干净状态，按名删除与按位删除同效；携带名使任何
            // 意外部分态重入同样收敛。
            if self
                .catalog
                .rewrite_column_rows_drop(
                    &pending.table,
                    pending.removed_column.column_index,
                    Some(&pending.removed_column.column_name),
                )
                .await
                .is_err()
            {
                pending.keep_narrowing();
                return Ok(());
            }
            // MS63 Iter003（D13）：约束节更新置于列数刷盘**之前**——列数刷盘
            // 的 flush_all_except 把约束节页一并落盘（单发布点纪律不变）。调用
            // 门 = 目录行现清单 ≠ 存活清单（相等不调——无 CHECK 表与未删到
            // 约束的 DROP 对 catalog 零触碰）。
            match self.catalog_table_checks(&pending.table).await {
                Ok(current) if current != pending.narrowed_layout.checks => {
                    if self
                        .catalog
                        .update_table_checks(
                            &pending.table,
                            pending.narrowed_layout.checks.clone(),
                        )
                        .await
                        .is_err()
                    {
                        pending.keep_narrowing();
                        return Ok(());
                    }
                }
                Ok(_) => {}
                Err(_) => {
                    pending.keep_narrowing();
                    return Ok(());
                }
            }
            if self
                .catalog
                .publish_narrowed_table_row(
                    &pending.table,
                    pending.removed_column.column_index,
                    pending.new_column_count,
                )
                .await
                .is_err()
            {
                pending.keep_narrowing();
                return Ok(());
            }
            self.tables
                .write()
                .await
                .insert(pending.table.clone(), Arc::clone(&pending.narrowed_layout));
        }
        // 目录列数已经等于目标，或这次安装已经把捕获布局写入 `tables`。
        // 之后才清除令牌。列数已相等时不替换活布局。
        pending.clear_narrowing();
        self.forget_committed_narrowing(&pending.table);
        Ok(())
    }

    /// change 2026-10-25-ms37-defect-ledger-closure
    /// Iteration 006 / Cycle 000（T6）：**幂等**的窄化发布入口。
    ///
    /// fix-batch-call-arg-and-drop-rewrite Iter001（D4 决策序落实）：
    ///
    /// ① 列数相等门——`__tables` 行广告的 `column_count`（列数的**唯一权威**）
    ///   已等于 `new_column_count` ⇒ 直接返回成功且不改任何页（S2.4 早退）。
    /// ② 按名幂等改写——`rewrite_column_rows_drop` 携带被删列名（V2 意图），
    ///   对任意部分中间态收敛；`dropped_column_name == None`（v1 历史意图）
    ///   由改写本体的 fallback 臂承载。
    /// ③ **收敛门**——改写返回的幸存列行数 ≠ 目标列数 ⇒ 直接 `Ok(())`：不下调
    ///   列数、不动约束节、不换活布局、不触 `get_table`（陈旧意图 × 目录已
    ///   前进 / × 整表 DROP 两形态在此收敛——ISS62/ISS63）。判数以改写返回值
    ///   为准，不二次扫描。
    /// ④–⑥ 约束节更新（MS63 D13，先于列数刷盘）→ 列数下调刷盘 → 活布局
    ///   **从收敛列定义推导**（方案选择：不按 design D4 step 5 字面的
    ///   「本次是否删行」二分——通道 B 的部分态下按位推导会从含洞/重复序位
    ///   的布局得错误布局；干净态下推导结果与 `narrowed_meta` 逐字段一致，
    ///   既有恢复回归可观察行为不变）。
    ///
    /// 在途窄化状态的**清除**由令牌持有者完成（见 [`NarrowingGuard`]）——本入口
    /// 不持有令牌，不代为清除。
    /// MS63 Iter003 / D13：`surviving_checks` = 意图携带的存活 CHECK 清单。
    /// `Some` = 载荷尾段携带的清单——在列数刷盘**之前**经 `update_table_checks`
    /// 应用（目录行现清单 ≠ 存活清单时才调用，相等不调）；`None` = 清单未
    /// 变化——不触碰目录约束节，布局继承旧清单。
    pub async fn publish_column_narrowing(
        &self,
        table: &str,
        removed_column_index: u32,
        new_column_count: u32,
        surviving_checks: Option<&[StoredCheck]>,
        dropped_column_name: Option<&str>,
    ) -> Result<()> {
        // ① 幂等判据：目录行广告的列数。
        let current_count = self.catalog_column_count(table).await?;
        if current_count == Some(new_column_count) {
            // 已发布 ⇒ 不改任何页。
            return Ok(());
        }
        // ② 按名幂等改写（收敛列定义随改写返回）。
        let converged = self
            .catalog
            .rewrite_column_rows_drop(table, removed_column_index, dropped_column_name)
            .await?;
        // ③ 收敛门：幸存列行数 ≠ 目标列数 ⇒ 目录已前进或表已消失——不改写、
        // 不降列数、不触 `get_table`（陈旧意图收敛）。
        if converged.len() as u32 != new_column_count {
            return Ok(());
        }
        // ④ 约束节更新（MS63 D13，先于列数刷盘）。
        if let Some(surviving) = surviving_checks {
            let current = self.catalog_table_checks(table).await?;
            if current != surviving {
                self.catalog
                    .update_table_checks(table, surviving.to_vec())
                    .await?;
            }
        }
        // ⑤ 列数下调 + 刷盘（ADD COLUMN 的提交点顺序：列定义先、广告列数后）。
        self.catalog
            .publish_narrowed_table_row(table, removed_column_index, new_column_count)
            .await?;
        // ⑥ 活布局切换：一律从收敛列定义推导（身份资源从既有 meta 携带）。
        // 布局清单取意图携带值（Some）；未携带（None）继承旧清单。
        let old = self.get_table(table).await?;
        let layout_checks = surviving_checks
            .map(|checks| checks.to_vec())
            .unwrap_or_else(|| old.checks.clone());
        let new_meta = converged_meta(&old, &converged, layout_checks);
        self.tables
            .write()
            .await
            .insert(table.to_string(), new_meta);
        Ok(())
    }

    /// MS63 Iter003（D13）：目录行当前的 CHECK 约束清单（约束节更新调用门的
    /// 读取面；该表无目录行时为空清单——调用方此前已定位表行）。
    async fn catalog_table_checks(&self, table: &str) -> Result<Vec<StoredCheck>> {
        let rows = self.catalog.scan_tables().await?;
        Ok(rows
            .into_iter()
            .find(|row| row.table_name == table)
            .map(|row| row.checks)
            .unwrap_or_default())
    }

    /// 目录行广告的列数（列数的唯一权威）——`None` = 该表没有目录行。
    async fn catalog_column_count(&self, table: &str) -> Result<Option<u32>> {
        let rows = self.catalog.scan_tables().await?;
        Ok(rows
            .into_iter()
            .find(|row| row.table_name == table)
            .map(|row| row.column_count))
    }

    /// change 2026-10-25-ms37-defect-ledger-closure
    /// Iteration 006 / Cycle 000（T6 / M5）：登记一条**已提交但尚未发布**的
    /// 窄化意图。
    ///
    /// 登记时机 = 该窄化 DDL 的事务**提交成功**之后、目录窄化发布之前。登记
    /// 是**同步**的 ⇒ 与提交之间没有让出点 ⇒ 不出现「已提交但未登记」的窗口。
    pub fn register_committed_narrowing(&self, pending: &PendingColumnDrop) {
        self.committed_narrowings.lock().unwrap().insert(
            pending.table.clone(),
            CommittedNarrowing {
                table: pending.table.clone(),
                removed_column_index: pending.removed_column.column_index,
                new_column_count: pending.new_column_count,
                // MS63 Iter003（D13）：存活清单取窄化布局携带的清单——与
                // WAL 意图记录同源。
                surviving_checks: pending.narrowed_layout.checks.clone(),
                // fix-batch-call-arg-and-drop-rewrite Iter001（D2/D4）：被删
                // 列定义与 WAL V2 意图同源（语句期读得的目录定义）。
                dropped_column: pending.removed_column.clone(),
            },
        );
    }

    /// 撤回「已提交但未发布」的登记（发布成功后）。
    fn forget_committed_narrowing(&self, table: &str) {
        self.committed_narrowings.lock().unwrap().remove(table);
    }

    /// change 2026-10-25-ms37-defect-ledger-closure
    /// Iteration 006 / Cycle 000（T6 / M5）：发布所有**已提交但尚未发布**的
    /// 窄化意图。
    ///
    /// checkpoint 在**截断 WAL 之前**调用本入口：未发布的意图随 WAL 截断会
    /// **永久丢失**（崩溃重开将无法发布该窄化 ⇒ 目录旧列数 + 数据面窄行 ⇒
    /// 按位置错读）。发布成功 ⇒ 意图已落进目录面 ⇒ 截断不再丢失它。
    pub async fn publish_committed_narrowings(&self) -> Result<()> {
        let pending: Vec<CommittedNarrowing> = self
            .committed_narrowings
            .lock()
            .unwrap()
            .values()
            .cloned()
            .collect();
        for intent in pending {
            self.publish_column_narrowing(
                &intent.table,
                intent.removed_column_index,
                intent.new_column_count,
                // MS63 Iter003（D13）：登记携带的存活清单——清单未变化时与
                // 目录相等，调用门不触发写。
                Some(&intent.surviving_checks),
                // fix-batch-call-arg-and-drop-rewrite Iter001（D2/D4）：登记
                // 携带被删列名——发布按名改写。
                Some(&intent.dropped_column.column_name),
            )
            .await?;
            self.forget_committed_narrowing(&intent.table);
        }
        Ok(())
    }

    /// MS65 Iteration 002（T10/R11）：登记一条**已提交但 checkpoint 尚未收敛
    /// 确认**的表改名意图。登记时机 = rename 语句事务**提交成功**之后、语句
    /// 返回之前。登记是**同步**的 ⇒ 与提交之间没有让出点 ⇒ 不出现「已提交
    /// 但未登记」的窗口（窄化先例 `register_committed_narrowing` 同型）。
    pub fn register_committed_rename(&self, old: &str, new: &str) {
        self.committed_renames.lock().unwrap().insert(
            old.to_string(),
            CommittedRename {
                old_name: old.to_string(),
                new_name: new.to_string(),
            },
        );
    }

    /// 撤回「已提交未收敛」的改名登记（收敛成功后）。
    fn forget_committed_rename(&self, old: &str) {
        self.committed_renames.lock().unwrap().remove(old);
    }

    /// MS65 Iter002 rework（T10-R1/D18）：pending 改名名守卫——只读查询登记
    /// 键集合（旧名）。命中即该名「已提交未收敛」：同名复用会让恢复收敛 /
    /// checkpoint 发布按名解析错改写重建对象（D18），消费入口（建表重复名
    /// 检查臂同位、CREATE VIEW 与 RENAME TO 的 TOCTOU 同位）拒绝。守卫是纯
    /// 消费面：不改意图写入、收敛、发布、截断任何行为；checkpoint 发布收敛
    /// 后撤回登记（`forget_committed_rename`），名字释放。
    pub fn name_is_pending_rename(&self, name: &str) -> bool {
        self.committed_renames.lock().unwrap().contains_key(name)
    }

    /// MS65 Iteration 002（T10/R11）：发布所有**已提交但尚未收敛确认**的改名
    /// 意图。checkpoint 在**截断 WAL 之前**调用本入口：未收敛确认的意图随
    /// WAL 截断会**永久丢失**（崩溃重开将无法收敛 ⇒ 目录旧名 + 意图消失 ⇒
    /// 改名持久性破口）。收敛是幂等的：目录已新名 = 零写确认；截断不再丢失
    /// 它（发布失败 ⇒ 不截断，意图仍在 WAL）。
    pub async fn publish_committed_renames(&self) -> Result<()> {
        let pending: Vec<CommittedRename> = self
            .committed_renames
            .lock()
            .unwrap()
            .values()
            .cloned()
            .collect();
        for intent in pending {
            self.converge_rename(&intent.old_name, &intent.new_name)
                .await?;
            self.forget_committed_rename(&intent.old_name);
        }
        Ok(())
    }

    /// MS65 Iteration 002（T10/R11/D10）：按当前 catalog 状态**幂等收敛**一次
    /// 改名意图——恢复发布（重放读到的已提交意图）与 checkpoint 发布共用。
    /// 每面独立幂等（已新名跳过、仍旧名重做）：
    ///
    /// 2. 子表 FK 父名（目录尾段结构化字段）；
    /// 3. 本表 CHECK 限定引用（行可能仍旧名或已新名——按在场者定位）；
    /// 4. 视图行 `view_sql`（扫描匹配改写；改写清单返回给调用方同步内存面）；
    /// 5. `__columns` 行表名；
    /// 6. `__tables` 行改名（提交点面——已新名即其余面校验性收敛）。
    ///
    /// 内存换入：表键迁移 + 子表 FK 投影修复（`get_table(旧名)` 失败 = 活
    /// 布局已换入，跳过）。目录既无旧名也无新名 = 表已消失/已前进（陈旧意图
    /// ——窄化发布先例「不改写」同型），零触碰返回。零数据面触碰（R9）。
    ///
    /// 返回：本次收敛实际改写文本的视图清单 `(视图名, 新文本)`（内存
    /// `Database.views` 同步输入；checkpoint 发布路径的执行器侧已同步，清单
    /// 为空）。
    pub async fn converge_rename(&self, old: &str, new: &str) -> Result<Vec<(String, String)>> {
        // 目录现状：行在旧名还是新名（or 缺席）。
        let row = self
            .catalog
            .scan_tables()
            .await?
            .into_iter()
            .find(|r| r.table_name == old || r.table_name == new);
        let Some(row) = row else {
            // 陈旧意图：表已消失（后续 DDL）或目录已前进——零触碰收敛。
            return Ok(Vec::new());
        };
        let row_name = row.table_name.clone();

        // 步 2：子表 FK 父名（消费面 = 内存投影反查；目录侧逐子表幂等改写）。
        let children: Vec<String> = self
            .referencing_foreign_keys(old)
            .await
            .into_iter()
            .map(|(meta, _fk)| meta.name.clone())
            .collect();
        for child in &children {
            self.catalog
                .update_table_foreign_keys_parent(child, old, new)
                .await?;
        }

        // 步 3：本表 CHECK 限定引用（按在场行名定位；损坏文本诚实化——
        // 恢复期不可静默跳过，跳过 = 收敛不完整 + 意图保留也无从再收敛）。
        let mut checks_changed = false;
        let mut target_checks = Vec::with_capacity(row.checks.len());
        for check in &row.checks {
            match crate::parser::rewrite::rewrite_check_qualifier(&check.expr, old, new) {
                Ok(Some(expr)) => {
                    target_checks.push(StoredCheck {
                        name: check.name.clone(),
                        expr,
                    });
                    checks_changed = true;
                }
                Ok(None) => target_checks.push(check.clone()),
                Err(reason) => {
                    return Err(StorageError::Internal(format!(
                        "rename recovery: check '{}' on table '{}' carries a broken expression ({reason})",
                        check.name, row_name
                    )));
                }
            }
        }
        if checks_changed {
            self.catalog
                .update_table_checks(&row_name, target_checks.clone())
                .await?;
        }

        // 步 4：视图行 view_sql 扫描改写。
        let mut renamed_views: Vec<(String, String)> = Vec::new();
        for view in self.catalog.scan_views().await? {
            let Some(sql) = &view.view_sql else {
                continue;
            };
            match crate::parser::rewrite::rewrite_view_table_refs(sql, old, new) {
                Ok(Some(new_sql)) => {
                    self.catalog
                        .update_view_row_sql(&view.table_name, &new_sql)
                        .await?;
                    renamed_views.push((view.table_name, new_sql));
                }
                Ok(None) => {}
                Err(reason) => {
                    return Err(StorageError::Internal(format!(
                        "rename recovery: view '{}' carries a broken definition ({reason})",
                        view.table_name
                    )));
                }
            }
        }

        // 步 5：列行表名（已新名 = 空集零触碰）。
        self.catalog.rename_column_rows(old, new).await?;
        // 步 6：表行改名提交点（已新名 = no-op 防御）。
        self.catalog.rename_table_row(old, new).await?;

        // 内存换入：子表 FK 投影修复 + 表键迁移（活布局已换入 = get_table
        // 失败，跳过）。机械字段逐字段保持（rename_table 步 7 同型）。
        let mut tables = self.tables.write().await;
        let fix_parent = |mut meta: TableMeta| -> TableMeta {
            for fk in meta.foreign_keys.iter_mut() {
                if fk.parent_table == old {
                    fk.parent_table = new.to_string();
                }
            }
            meta
        };
        for child in &children {
            if child == old {
                continue;
            }
            if let Some(meta) = tables.get(child) {
                let swapped = Arc::new(fix_parent(TableMeta {
                    name: meta.name.clone(),
                    columns: meta.columns.clone(),
                    not_null: meta.not_null.clone(),
                    defaults: meta.defaults.clone(),
                    pk_column: meta.pk_column.clone(),
                    pk_index: meta.pk_index,
                    explicit_primary_key: meta.explicit_primary_key,
                    index_manager: meta.index_manager.clone(),
                    unique_indexes: meta.unique_indexes.clone(),
                    secondary_indexes: meta.secondary_indexes.clone(),
                    data_page_head: meta.data_page_head,
                    data_page_tail: Mutex::new(*meta.data_page_tail.lock().unwrap()),
                    narrowing: meta.narrowing.clone(),
                    auto_increment: meta.auto_increment,
                    auto_increment_counter: meta.auto_increment_counter.clone(),
                    checks: meta.checks.clone(),
                    foreign_keys: meta.foreign_keys.clone(),
                }));
                tables.insert(child.clone(), swapped);
            }
        }
        // 活布局已换入 = 旧键不存在，跳过换入（幂等）。
        if let Some(old_meta) = tables.get(old).cloned() {
            let renamed = fix_parent(TableMeta {
                name: new.to_string(),
                columns: old_meta.columns.clone(),
                not_null: old_meta.not_null.clone(),
                defaults: old_meta.defaults.clone(),
                pk_column: old_meta.pk_column.clone(),
                pk_index: old_meta.pk_index,
                explicit_primary_key: old_meta.explicit_primary_key,
                index_manager: old_meta.index_manager.clone(),
                unique_indexes: old_meta.unique_indexes.clone(),
                secondary_indexes: old_meta.secondary_indexes.clone(),
                data_page_head: old_meta.data_page_head,
                data_page_tail: Mutex::new(*old_meta.data_page_tail.lock().unwrap()),
                narrowing: old_meta.narrowing.clone(),
                auto_increment: old_meta.auto_increment,
                auto_increment_counter: old_meta.auto_increment_counter.clone(),
                checks: if checks_changed { target_checks } else { old_meta.checks.clone() },
                foreign_keys: old_meta.foreign_keys.clone(),
            });
            tables.insert(new.to_string(), Arc::new(renamed));
            tables.remove(old);
        }
        Ok(renamed_views)
    }

    /// MS21 Iter003 (T3-b/D9): whether the table holds any live row — the
    /// plan-stage input for the `NOT NULL`-without-DEFAULT rejection. Chain
    /// scan (CREATE INDEX backfill shape): a slot is live when it is a chain
    /// tail (not pointed at by any `next_version`) and not a tombstone,
    /// including active uncommitted versions (rollback cleanup makes those
    /// consistent either way).
    pub async fn table_has_live_rows(&self, table: &str) -> Result<bool> {
        let meta = self.get_table(table).await?;
        let mut pointed: HashSet<RowId> = HashSet::new();
        let mut candidates: Vec<RowId> = Vec::new();
        let mut page_id = Some(meta.data_page_head);
        while let Some(pid) = page_id {
            let (next_page, slots) = self
                .buffer_pool
                .with_page_data(pid, |data| -> Result<(u32, Vec<RowId>)> {
                    let slotted = SlottedPageRef::new(data);
                    // MS37 T17: 页头槽数越界 ⇒ 明确错误（取槽**之前**判；否则
                    // 槽目录定位下溢 ⇒ 越界切片 panic ⇒ 进程 abort）。
                    if slotted.slot_count_exceeds_capacity() {
                        return Err(corrupted_data_page_slot_count_error(
                            pid.0,
                            slotted.slot_count(),
                        ));
                    }
                    let mut slots = Vec::new();
                    for index in 0..slotted.slot_count() {
                        let Some(slot) = slotted.get_slot(index) else {
                            continue;
                        };
                        // MS37 T3: 越界槽 ⇒ 明确错误（不得跳过——跳过 = 静默错读）。
                        let slot_data = slotted
                            .get_slot_data_checked(&slot)
                            .ok_or_else(|| corrupted_data_page_slot_error(pid.0, index, &slot))?;
                        if slot_data.len() < VersionHeader::SIZE {
                            continue;
                        }
                        let Some(vh) = VersionHeader::from_bytes(&slot_data[..VersionHeader::SIZE])
                        else {
                            continue;
                        };
                        // change 2026-10-24-open-defect-batch-storage-ddl-legacy-evidence
                        // Iteration 001（MTV R1 / ISS24 的 M2）：抑制集合只承认
                        // 「指向者未被回滚」的链接——已回滚（`create_tx_id == 0`）
                        // 的指向者不抑制其前驱版本，与
                        // `DataScanExecutor::superseder_suppresses` 同源。
                        if vh.create_tx_id() != 0 {
                            if let Some(target) = vh.next_version() {
                                pointed.insert(target);
                            }
                        }
                        if !vh.is_deleted() {
                            slots.push(RowId::new(pid.0 as u32, slot.logical_id));
                        }
                    }
                    Ok((slotted.header().next_page_id, slots))
                })
                .await?;
            candidates.extend(slots);
            page_id = if next_page == 0 {
                None
            } else {
                Some(PageId(next_page as u64))
            };
        }
        for rid in candidates {
            if !pointed.contains(&rid) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// ISS110：打开期缺水位（无站点/WAL、站点水位 0、16B/撕裂站点）时的
    /// 只读兜底扫描——遍历当前活基表（视图不入 `tables`）沿 `data_page_head`
    /// 数据页链读取每页槽的版本头，返回可安全推进分配器的最大事务 id。
    /// 只读：不修改页、不写盘；槽结构损坏（槽数越界/非法或短槽）按不贡献
    /// id 跳过，页面 I/O 与认证错误照常传播。
    pub(crate) async fn max_data_page_tx_id(&self) -> Result<u64> {
        // 先收集链头并释放表映射锁，页读取 await 不持锁（M13）。
        let heads: Vec<PageId> = {
            let tables = self.tables.read().await;
            tables.values().map(|meta| meta.data_page_head).collect()
        };
        let mut max_tx_id = 0u64;
        for head in heads {
            let mut visited: HashSet<PageId> = HashSet::new();
            let mut current = head;
            while current.0 != 0 && visited.insert(current) {
                let (next_page, page_max) = self
                    .buffer_pool
                    .with_page_data(current, |data| -> Result<(u32, u64)> {
                        let slotted = SlottedPageRef::new(data);
                        if slotted.slot_count_exceeds_capacity() {
                            // 页头槽数越界：结构损坏不贡献、停止该链，避免
                            // 跟随后续可疑页指针把打开变为失败。
                            return Ok((0, 0));
                        }
                        let mut page_max = 0u64;
                        for index in 0..slotted.slot_count() {
                            let Some(slot) = slotted.get_slot(index) else {
                                continue;
                            };
                            let Some(slot_data) = slotted.get_slot_data_checked(&slot) else {
                                continue;
                            };
                            if slot_data.len() < VersionHeader::SIZE {
                                continue;
                            }
                            let Some(vh) =
                                VersionHeader::from_bytes(&slot_data[..VersionHeader::SIZE])
                            else {
                                continue;
                            };
                            page_max = page_max.max(vh.watermark_tx_id());
                        }
                        Ok((slotted.header().next_page_id, page_max))
                    })
                    .await?;
                max_tx_id = max_tx_id.max(page_max);
                current = if next_page == 0 {
                    PageId(0)
                } else {
                    PageId(next_page as u64)
                };
            }
        }
        Ok(max_tx_id)
    }

    /// Iter 002 T9 (change 2026-09-30-catalog-durability-and-cli-surface):
    /// walk the table's data page chain from `data_page_head` and report the
    /// terminal page against the catalog-persisted `data_page_tail`. Read-only
    /// (buffer pool page reads only, no locks or WAL); the `visited` guard
    /// bounds the walk so a cyclic `next_page_id` cannot hang the caller — a
    /// cycle is reported via `cyclic` instead.
    pub async fn data_chain_status(&self, table: &str) -> Result<DataChainStatus> {
        let meta = self.get_table(table).await?;
        let tail = *meta.data_page_tail.lock().unwrap();
        let mut visited: HashSet<PageId> = HashSet::new();
        let mut current = Some(meta.data_page_head);
        let mut terminal = None;
        let mut cyclic = false;
        while let Some(pid) = current {
            if !visited.insert(pid) {
                cyclic = true;
                break;
            }
            let next_page = self
                .buffer_pool
                .with_page_data(pid, |data| -> Result<u32> {
                    Ok(SlottedPageRef::new(data).header().next_page_id)
                })
                .await?;
            current = if next_page == 0 {
                terminal = Some(pid);
                None
            } else {
                Some(PageId(next_page as u64))
            };
        }
        Ok(DataChainStatus {
            terminal,
            cyclic,
            tail,
        })
    }

    /// MS10-T02 Iter000 004-rework (R-T0b-R8, D10): swap in the
    /// recovery-rebuilt index manager for a restored table, returning the
    /// pre-rebuild instance so the caller can release its (possibly torn)
    /// pages. The rebuilt `TableMeta` inherits every other field, including
    /// the current in-memory `data_page_tail`. Must run BEFORE
    /// `attach_index_catalog_contexts` (called from `Database::open` after
    /// `full_recover` returns), so the rebuilt instance receives the catalog
    /// root-sync context.
    pub async fn replace_index_manager(
        &self,
        name: &str,
        new_index: Arc<IndexManager>,
    ) -> Result<Arc<IndexManager>> {
        let mut tables = self.tables.write().await;
        let old = tables
            .get(name)
            .ok_or_else(|| StorageError::TableNotFound(name.to_string()))?;
        let old_index = old.index_manager.clone();
        let data_page_tail = *old.data_page_tail.lock().unwrap();
        let meta = Arc::new(TableMeta {
            name: old.name.clone(),
            columns: old.columns.clone(),
            not_null: old.not_null.clone(),
            // MS24 Iteration 000 (D1): DEFAULT literals ride the TableMeta
            // rebuild channel (inherited; opened tables read them from the
            // catalog rows).
            defaults: old.defaults.clone(),
            pk_column: old.pk_column.clone(),
            pk_index: old.pk_index,
            explicit_primary_key: old.explicit_primary_key,
            index_manager: new_index,
            // MS23 Iteration 001 (2.3): UNIQUE trees are untouched by a PK
            // swap (recovery swaps them through `replace_recovery_indexes`).
            unique_indexes: old.unique_indexes.clone(),
            // MS21 Iteration 002 (D4): secondary trees untouched by a PK swap
            // (same swap channel as above).
            secondary_indexes: old.secondary_indexes.clone(),
            data_page_head: old.data_page_head,
            data_page_tail: Mutex::new(data_page_tail),
            // Iteration 003（D7）：同一张表的活布局版本共享同一状态单元。
            narrowing: old.narrowing.clone(),
            // MS61 Iteration 001（T5-b/T5-c）：自增标记与计数器单元同表共享。
            auto_increment: old.auto_increment,
            auto_increment_counter: old.auto_increment_counter.clone(),
            // MS63：继承原布局的 CHECK 约束文本清单（窄化/换根不改约束面；
            // DROP COLUMN 连带处置属 Iteration 003 范围）。
            checks: old.checks.clone(),
            // MS65 Iter001（D4）：FK 声明随布局换入逐字段保持（机械字段补行，
            // 行为零变化）。
            foreign_keys: old.foreign_keys.clone(),

        });
        tables.insert(name.to_string(), meta);
        Ok(old_index)
    }

    /// MS23 Iteration 001 (2.8/D9): recovery-time whole-table index swap —
    /// replaces the PK index AND every UNIQUE index in one step, returning
    /// the previous instances so the caller can hole-tolerantly release
    /// their (possibly torn) pages. The rebuilt `TableMeta` inherits every
    /// other field, including the current in-memory `data_page_tail`. Must
    /// run BEFORE `attach_index_catalog_contexts` (same precondition as
    /// `replace_index_manager`), so the rebuilt instances receive the
    /// catalog root-sync contexts.
    pub async fn replace_recovery_indexes(
        &self,
        name: &str,
        new_index: Arc<IndexManager>,
        new_uniques: Vec<UniqueIndexMeta>,
        new_secondaries: Vec<SecondaryIndexMeta>,
    ) -> Result<(
        Arc<IndexManager>,
        Vec<UniqueIndexMeta>,
        Vec<SecondaryIndexMeta>,
    )> {
        let mut tables = self.tables.write().await;
        let old = tables
            .get(name)
            .ok_or_else(|| StorageError::TableNotFound(name.to_string()))?;
        let old_index = old.index_manager.clone();
        let old_uniques = old.unique_indexes.clone();
        let old_secondaries = old.secondary_indexes.clone();
        let data_page_tail = *old.data_page_tail.lock().unwrap();
        let meta = Arc::new(TableMeta {
            name: old.name.clone(),
            columns: old.columns.clone(),
            not_null: old.not_null.clone(),
            // MS24 Iteration 000 (D1): inherited (same channel as above).
            defaults: old.defaults.clone(),
            pk_column: old.pk_column.clone(),
            pk_index: old.pk_index,
            explicit_primary_key: old.explicit_primary_key,
            index_manager: new_index,
            unique_indexes: new_uniques,
            secondary_indexes: new_secondaries,
            data_page_head: old.data_page_head,
            data_page_tail: Mutex::new(data_page_tail),
            // Iteration 003（D7）：同一张表的活布局版本共享同一状态单元。
            narrowing: old.narrowing.clone(),
            // MS61 Iteration 001（T5-b/T5-c）：自增标记与计数器单元同表共享。
            auto_increment: old.auto_increment,
            auto_increment_counter: old.auto_increment_counter.clone(),
            // MS63：继承原布局的 CHECK 约束文本清单（窄化/换根不改约束面；
            // DROP COLUMN 连带处置属 Iteration 003 范围）。
            checks: old.checks.clone(),
            // MS65 Iter001（D4）：FK 声明随布局换入逐字段保持（机械字段补行，
            // 行为零变化）。
            foreign_keys: old.foreign_keys.clone(),

        });
        tables.insert(name.to_string(), meta);
        Ok((old_index, old_uniques, old_secondaries))
    }

    /// MS21 Iteration 002 (D4/D5, T2-c): register a freshly built and
    /// backfilled secondary index on `table`. Persists the catalog section
    /// entry (name / column / root) and swaps the index into the in-memory
    /// `TableMeta` with its `CatalogRootSlot::Secondary` context attached
    /// (ordinal = position in the registration list). Caller ordering
    /// contract (D5): the tree is created and backfilled FIRST, registration
    /// happens once — a failure before this call leaves zero side effects
    /// and the operation is retryable.
    pub async fn register_secondary_index(
        &self,
        table: &str,
        index_name: &str,
        column_index: usize,
        generation: u8,
        extra_column_indexes: Vec<usize>,
        index: Arc<IndexManager>,
    ) -> Result<()> {
        let root = index.root_page_id().0 as u32;
        self.catalog
            .append_secondary_index(
                table,
                &CatalogSecondaryIndex {
                    name: index_name.to_string(),
                    column_index: column_index as u32,
                    root,
                    generation,
                    extra_column_indexes: extra_column_indexes
                        .iter()
                        .map(|index| *index as u32)
                        .collect(),
                },
            )
            .await?;

        let mut tables = self.tables.write().await;
        let old = tables
            .get(table)
            .ok_or_else(|| StorageError::TableNotFound(table.to_string()))?;
        let ordinal = old.secondary_indexes.len();
        index.set_catalog_context(
            self.catalog.clone(),
            CatalogRootSlot::Secondary {
                table: table.to_string(),
                ordinal,
            },
        );
        let mut secondary_indexes = old.secondary_indexes.clone();
        secondary_indexes.push(SecondaryIndexMeta {
            name: index_name.to_string(),
            column_index,
            generation,
            extra_column_indexes,
            index,
        });
        let meta = Arc::new(TableMeta {
            name: old.name.clone(),
            columns: old.columns.clone(),
            not_null: old.not_null.clone(),
            defaults: old.defaults.clone(),
            pk_column: old.pk_column.clone(),
            pk_index: old.pk_index,
            explicit_primary_key: old.explicit_primary_key,
            index_manager: old.index_manager.clone(),
            unique_indexes: old.unique_indexes.clone(),
            secondary_indexes,
            data_page_head: old.data_page_head,
            data_page_tail: Mutex::new(*old.data_page_tail.lock().unwrap()),
            // Iteration 003（D7）：同一张表的活布局版本共享同一状态单元。
            narrowing: old.narrowing.clone(),
            // MS61 Iteration 001（T5-b/T5-c）：自增标记与计数器单元同表共享。
            auto_increment: old.auto_increment,
            auto_increment_counter: old.auto_increment_counter.clone(),
            // MS63：继承原布局的 CHECK 约束文本清单（窄化/换根不改约束面；
            // DROP COLUMN 连带处置属 Iteration 003 范围）。
            checks: old.checks.clone(),
            // MS65 Iter001（D4）：FK 声明随布局换入逐字段保持（机械字段补行，
            // 行为零变化）。
            foreign_keys: old.foreign_keys.clone(),

        });
        tables.insert(table.to_string(), meta);
        Ok(())
    }

    /// MS21 Iteration 002 (D4, T2-f): remove the named secondary index from
    /// its table — catalog section entry and in-memory registration — and
    /// return `(table_name, column_index, previous tree)` so the caller can
    /// release the tree pages. `Ok(None)` when no index carries that name.
    /// Ordinals of the table's remaining secondary indexes shift down and
    /// their catalog contexts are re-attached accordingly.
    pub async fn take_secondary_index(
        &self,
        index_name: &str,
    ) -> Result<Option<(String, usize, Arc<IndexManager>, Option<PageId>)>> {
        let holder = {
            let tables = self.tables.read().await;
            tables
                .values()
                .find(|meta| meta.secondary_indexes.iter().any(|s| s.name == index_name))
                .map(|meta| meta.name.clone())
        };
        let Some(table) = holder else {
            return Ok(None);
        };

        let anchor = self
            .catalog
            .remove_secondary_index(&table, index_name)
            .await?;

        let mut tables = self.tables.write().await;
        let old = tables
            .get(&table)
            .ok_or_else(|| StorageError::TableNotFound(table.clone()))?;
        let pos = old
            .secondary_indexes
            .iter()
            .position(|s| s.name == index_name)
            .ok_or_else(|| {
                StorageError::Internal(format!(
                    "take_secondary_index: '{}' vanished from table '{}'",
                    index_name, table
                ))
            })?;
        let removed = old.secondary_indexes[pos].clone();
        let mut secondary_indexes = old.secondary_indexes.clone();
        secondary_indexes.remove(pos);
        let meta = Arc::new(TableMeta {
            name: old.name.clone(),
            columns: old.columns.clone(),
            not_null: old.not_null.clone(),
            defaults: old.defaults.clone(),
            pk_column: old.pk_column.clone(),
            pk_index: old.pk_index,
            explicit_primary_key: old.explicit_primary_key,
            index_manager: old.index_manager.clone(),
            unique_indexes: old.unique_indexes.clone(),
            data_page_head: old.data_page_head,
            data_page_tail: Mutex::new(*old.data_page_tail.lock().unwrap()),
            secondary_indexes,
            // Iteration 003（D7）：同一张表的活布局版本共享同一状态单元。
            narrowing: old.narrowing.clone(),
            // MS61 Iteration 001（T5-b/T5-c）：自增标记与计数器单元同表共享。
            auto_increment: old.auto_increment,
            auto_increment_counter: old.auto_increment_counter.clone(),
            // MS63：继承原布局的 CHECK 约束文本清单（窄化/换根不改约束面；
            // DROP COLUMN 连带处置属 Iteration 003 范围）。
            checks: old.checks.clone(),
            // MS65 Iter001（D4）：FK 声明随布局换入逐字段保持（机械字段补行，
            // 行为零变化）。
            foreign_keys: old.foreign_keys.clone(),

        });
        tables.insert(table.clone(), meta.clone());

        // Ordinals after the removed entry shifted down — re-attach their
        // catalog contexts so later root splits persist to the right slot.
        for (ordinal, sindex) in meta.secondary_indexes.iter().enumerate() {
            sindex.index.set_catalog_context(
                self.catalog.clone(),
                CatalogRootSlot::Secondary {
                    table: table.clone(),
                    ordinal,
                },
            );
        }

        Ok(Some((table, removed.column_index, removed.index, anchor)))
    }

    /// MS21 Iteration 002 (D14 plan-time wiring): every registered secondary
    /// index name in the library (unsorted). Consumed by the planner's
    /// CREATE INDEX duplicate-name and DROP INDEX existence checks.
    pub async fn all_secondary_index_names(&self) -> Vec<String> {
        let tables = self.tables.read().await;
        tables
            .values()
            .flat_map(|meta| meta.secondary_indexes.iter().map(|s| s.name.clone()))
            .collect()
    }

    /// Check whether a table with the given name exists.
    pub fn table_exists(&self, name: &str) -> bool {
        match self.tables.try_read() {
            Ok(tables) => tables.contains_key(name),
            Err(_) => false,
        }
    }

    /// Drop a table by name.
    ///
    /// Removes the in-memory cache entry and the catalog rows, then frees
    /// the table's data pages and BTree index pages to the storage
    /// free-list (`FileStorage::free_pages`). Same-process `allocate_page`
    /// prefers popping from the free-list, so `file_len` no longer grows
    /// monotonically. The free-list itself is not persisted (MS07-T02):
    /// after a restart the freed pages are scattered on disk but
    /// unreachable — their catalog rows were erased first.
    pub async fn drop_table(&self, name: &str) -> Result<()> {
        // Reserved-name guard: never allow dropping system tables.
        if name == TABLES_SYSTEM_NAME || name == COLUMNS_SYSTEM_NAME {
            return Err(StorageError::ReservedTableName(name.to_string()));
        }

        // Take TableMeta now (clone Arc under read lock); we need its data
        // page head + index manager after the in-memory entry is removed.
        let table_meta = self.get_table(name).await?;

        // MS65 Iter001（T7/R8/S17/A7）：被引用父表依赖拒绝——引用子表集合
        // 非空时在 catalog 删除**之前**点名拒绝（零副作用：catalog 与内存
        // 均未动，同表名可重试）。子表 DROP 不经本臂拒绝（本表 FK 声明随
        // 表行删除消失，A7——无引用残留）。
        let mut consumers = self.referencing_foreign_keys(name).await;
        if !consumers.is_empty() {
            let mut dependents: Vec<String> =
                consumers.drain(..).map(|(meta, _)| meta.name.clone()).collect();
            dependents.sort();
            dependents.dedup();
            return Err(StorageError::DependentObjectsExist {
                object: name.to_string(),
                dependents: dependents.join(", "),
            });
        }

        // First delete from catalog (idempotent — silently succeeds if absent).
        // The pages this delete actually rewrites are the anchor of the
        // release below.
        let anchors = self.catalog.delete_table(name).await?;

        // Then remove from in-memory cache.
        {
            let mut tables = self.tables.write().await;
            tables
                .remove(name)
                .ok_or_else(|| StorageError::TableNotFound(name.to_string()))?;
        }

        // Physical free (best effort): reduce the table's pages to the
        // storage free-list so subsequent allocate_page can reuse them.
        let mut index_pages = match table_meta.index_manager.collect_all_pages().await {
            Ok(pages) => pages,
            Err(e) => {
                eprintln!("[drop_table] collect_all_pages({}) failed: {}", name, e);
                Vec::new()
            }
        };
        // MS23 Iteration 001 (D10): release the per-column UNIQUE index
        // trees too — same best-effort policy as the PK tree (collect
        // failure warns and gives up, free failures warn per page).
        for entry in &table_meta.unique_indexes {
            match entry.index.collect_all_pages().await {
                Ok(pages) => index_pages.extend(pages),
                Err(e) => {
                    eprintln!(
                        "[drop_table] unique index collect_all_pages({}) failed: {}",
                        name, e
                    );
                }
            }
        }
        // MS21 Iteration 002 (D4): release the user-created secondary index
        // trees with the same best-effort policy.
        for sindex in &table_meta.secondary_indexes {
            match sindex.index.collect_all_pages().await {
                Ok(pages) => index_pages.extend(pages),
                Err(e) => {
                    eprintln!(
                        "[drop_table] secondary index collect_all_pages({}) failed: {}",
                        name, e
                    );
                }
            }
        }
        let data_pages = self.collect_data_pages(table_meta.data_page_head).await;

        // MS27 T6 (design D5): overflow chain pages referenced by slot
        // locators die with the table — collect them from the data pages
        // (header-only slot reads; chains never join the data chain) and
        // free them with everything else, best-effort.
        let overflow_pages = self.collect_overflow_chain_pages(&data_pages).await;

        let mut released: Vec<PageId> = Vec::new();
        for page in index_pages
            .into_iter()
            .chain(overflow_pages)
            .chain(data_pages)
        {
            match self.buffer_pool.free_page(page).await {
                Ok(()) => released.push(page),
                Err(e) => eprintln!("[drop_table] free_page({}) failed: {}", page.0, e),
            }
        }

        // MS35（`free-page-lifecycle` R3）：释放完成标记——本次释放的锚点写
        // （目录删除）已经发出。标记之前，这些页不得可分配。
        self.buffer_pool.complete_free_release(&released, &anchors);

        Ok(())
    }

    /// Walk the table's data-page chain starting at `head`, collecting every
    /// `PageId` reachable via the SlottedPage `next_page_id` header.
    ///
    /// Best effort: a read error stops the walk and returns what was
    /// collected so far (callers treat physical free as best effort).
    async fn collect_data_pages(&self, head: PageId) -> Vec<PageId> {
        let mut pages = Vec::new();
        let mut visited = std::collections::HashSet::new();
        let mut current = head;

        while current.0 != 0 && visited.insert(current.0) {
            pages.push(current);
            current = match self
                .buffer_pool
                .with_page_data(current, |data| {
                    let slotted = SlottedPageRef::new(data);
                    Ok(slotted.header().next_page_id)
                })
                .await
            {
                Ok(next) => PageId(next as u64),
                Err(e) => {
                    eprintln!("[drop_table] read data page {:?} failed: {}", current, e);
                    break;
                }
            };
        }

        pages
    }

    /// MS27 T6 (design D5): scan the given data pages' slots for overflow
    /// locators and collect every referenced chain page id (chains are
    /// independent pages, never in `next_page_id` links).
    ///
    /// change 2026-10-24-open-defect-batch-storage-ddl-legacy-evidence
    /// Iteration 002 (B-4): the slot payloads are read through the integrity
    /// module's bounded reader (`check_data_page`) — the production accessor
    /// (`SlottedPageRef::get_slot_data`) slices the page unchecked and panics
    /// on a damaged slot offset, and this scan runs on the release path.
    ///
    /// Best-effort, same policy as `collect_data_pages`: a data page read or
    /// a chain walk error warns and skips that page/chain, returning what was
    /// collected so far. A damaged page is additionally counted and reported
    /// (its locators are not used, so its chains stay unreleased).
    async fn collect_overflow_chain_pages(&self, data_pages: &[PageId]) -> Vec<PageId> {
        let mut chain_heads: Vec<u32> = Vec::new();
        for &pid in data_pages {
            let heads: Vec<u32> = match self
                .buffer_pool
                .with_page_data(pid, |data| {
                    // change 2026-10-24-open-defect-batch-storage-ddl-legacy-evidence
                    // Iteration 002 (B-4): bounded read — the integrity
                    // module's data-page check yields the slot locators only
                    // for in-bounds slots. The previous unchecked
                    // `get_slot_data` slice panicked on an out-of-bounds slot
                    // offset (release path ⇒ process abort). A damaged page
                    // is counted, reported and skipped: its locators are not
                    // used, so its overflow chains stay unreleased.
                    let step = check_data_page(data);
                    if !step.violations.is_empty() {
                        eprintln!(
                            "[overflow-release] data page {} is damaged: {}",
                            pid.0,
                            violation_summary(&step.violations)
                        );
                        return Ok(Vec::new());
                    }
                    let mut heads = Vec::new();
                    for (_total_len, first) in step.locators {
                        if first != 0 {
                            heads.push(first);
                        }
                    }
                    Ok(heads)
                })
                .await
            {
                Ok(heads) => heads,
                Err(e) => {
                    eprintln!(
                        "[overflow-release] scan data page {:?} for locators failed: {}",
                        pid, e
                    );
                    continue;
                }
            };
            chain_heads.extend(heads);
        }

        let mut pages = Vec::new();
        for first in chain_heads {
            match overflow::collect_overflow_pages(&self.buffer_pool, first).await {
                Ok(chain) => {
                    pages.extend(chain.into_iter().map(|raw| PageId(raw as u64)));
                }
                Err(e) => {
                    eprintln!(
                        "[overflow-release] collect chain from page {first} failed: {}",
                        e
                    );
                }
            }
        }
        pages
    }

    /// MS35 (`free-page-lifecycle` R2): rebuild this session's allocatable
    /// page set from the persisted directory.
    ///
    /// The live-page set covers every page owner (the exhaustive set of
    /// `allocate_page` call sites):
    ///
    /// - both catalog chains (`__tables` page 0, `__columns` page 1, walked
    ///   along `next_page_id` until 0);
    /// - each base table's data-page chain (from the row's `data_page_head`);
    /// - the overflow-chain pages the data pages' slot locators point to;
    /// - each table's PK tree (`index_root_page_id`), UNIQUE trees
    ///   (`unique_roots`) and secondary trees (`secondary_indexes[].root`).
    ///
    /// The registered tree pages and the in-memory index managers' tree pages
    /// are unioned: a recovery that re-rooted an index tree leaves the
    /// persisted directory registering the old tree while memory holds the
    /// new one — both page sets are live.
    ///
    /// The allocatable set is the page-count bound minus the live-page set.
    /// View rows own no pages.
    ///
    /// Failure safety (R3): any traversal error abandons the whole rebuild —
    /// nothing is injected, and the caller keeps the open successful.
    pub async fn rebuild_free_page_set(&self, db_path: &Path) -> Result<()> {
        // The bound is taken BEFORE the traversal: the recovery may have
        // allocated pages while opening, and pages allocated after the
        // snapshot must not be judged free.
        let page_bound = self.buffer_pool.storage().page_count();
        let live = self.collect_live_pages(db_path).await?;
        let free: Vec<u64> = (0..page_bound)
            .filter(|page| !live.contains(page))
            .collect();
        self.buffer_pool.storage().inject_free_pages(free);
        Ok(())
    }

    /// The live-page set behind [`Self::rebuild_free_page_set`].
    ///
    /// Strict by construction: a read error propagates so the caller can
    /// abandon the whole rebuild (R3) instead of judging a partially walked
    /// ownership graph.
    async fn collect_live_pages(&self, db_path: &Path) -> Result<HashSet<u64>> {
        // MS35 (`free-page-lifecycle` R3): a controlled page-read failure
        // aborts the traversal — the rebuild is abandoned whole, nothing is
        // injected and the open stays successful. The injection stands in
        // for the page read that fails; it fires before the first read of
        // the traversal.
        if take_free_page_rebuild_fault(db_path) {
            return Err(StorageError::Io(std::io::Error::other(
                "injected page read failure (free-page rebuild)",
            )));
        }

        let mut live: HashSet<u64> = HashSet::new();

        // Catalog chains (both). A chain only ever grows (rows are deleted
        // in place, pages are appended), so the current chain covers the
        // persisted one — walking it covers both.
        for root in [PageId(TABLES_PAGE_ID), PageId(COLUMNS_PAGE_ID)] {
            for page in self.catalog.collect_chain_pages(root).await? {
                live.insert(page.0);
            }
        }

        // Catalog rows: the persisted directory (read at open) and the
        // current one (after recovery). Both register pages that must stay
        // non-allocatable.
        let persisted_rows = self.persisted_catalog_rows.read().await.clone();
        let current_rows = self.catalog.scan_tables().await?;
        for row in persisted_rows.iter().chain(current_rows.iter()) {
            if row.kind != CatalogKind::Table {
                // View rows own no pages.
                continue;
            }
            let (data_pages, chain_heads) = self
                .collect_data_chain_strict(PageId(row.data_page_head as u64))
                .await?;
            live.extend(data_pages.iter().map(|page| page.0));
            for page in self
                .collect_overflow_chain_pages_strict(&chain_heads)
                .await?
            {
                live.insert(page.0);
            }
            // The trees the directory registers.
            for page in self
                .collect_tree_pages(PageId(row.index_root_page_id as u64))
                .await?
            {
                live.insert(page);
            }
            for root in &row.unique_roots {
                for page in self.collect_tree_pages(PageId(*root as u64)).await? {
                    live.insert(page);
                }
            }
            for entry in &row.secondary_indexes {
                for page in self.collect_tree_pages(PageId(entry.root as u64)).await? {
                    live.insert(page);
                }
            }
        }

        // The trees the in-memory index managers hold (recovery re-rooting
        // ⇒ union with the registered trees).
        {
            let tables = self.tables.read().await;
            for meta in tables.values() {
                for page in self
                    .collect_tree_pages(meta.index_manager.root_page_id())
                    .await?
                {
                    live.insert(page);
                }
                for entry in &meta.unique_indexes {
                    for page in self.collect_tree_pages(entry.index.root_page_id()).await? {
                        live.insert(page);
                    }
                }
                for sindex in &meta.secondary_indexes {
                    for page in self.collect_tree_pages(sindex.index.root_page_id()).await? {
                        live.insert(page);
                    }
                }
            }
        }

        // MS35 (`free-page-lifecycle` R3): a controlled page-read failure
        // aborts the traversal — the rebuild is abandoned whole, nothing is
        // injected and the open stays successful.
        Ok(live)
    }

    /// Strict data-page chain walk.
    ///
    /// The page image is parsed through the integrity module's bounds-checked
    /// reader (`check_data_page`): the production accessors index unchecked
    /// into a page and would panic on a damaged page, while the rebuild runs
    /// on every open and must never crash the open. A damaged page is an
    /// error (R3) — the rebuild is abandoned rather than judged on a
    /// half-read ownership graph.
    async fn collect_data_chain_strict(&self, head: PageId) -> Result<(Vec<PageId>, Vec<u32>)> {
        let mut pages = Vec::new();
        let mut chain_heads: Vec<u32> = Vec::new();
        let mut visited: HashSet<u64> = HashSet::new();
        let mut current = head;
        while current.0 != 0 && visited.insert(current.0) {
            let step = self
                .buffer_pool
                .with_page_data(current, |data| Ok(check_data_page(data)))
                .await?;
            if !step.violations.is_empty() {
                return Err(StorageError::Internal(format!(
                    "data page {} of the persisted directory is damaged: {}",
                    current.0,
                    step.violations.join("; ")
                )));
            }
            pages.push(current);
            for (_, first) in step.locators {
                if first != 0 {
                    chain_heads.push(first);
                }
            }
            current = PageId(step.next_page_id as u64);
        }
        Ok((pages, chain_heads))
    }

    /// Strict overflow-chain collection: the locators found in the data pages
    /// are followed to their chain pages; a read error or a malformed chain is
    /// an error (R3).
    async fn collect_overflow_chain_pages_strict(
        &self,
        chain_heads: &[u32],
    ) -> Result<Vec<PageId>> {
        let mut pages = Vec::new();
        for first in chain_heads {
            for raw in overflow::collect_overflow_pages(&self.buffer_pool, *first).await? {
                pages.push(PageId(raw as u64));
            }
        }
        Ok(pages)
    }

    /// The pages of the tree rooted at `root`.
    ///
    /// The tree is walked from the directory's registered root through the
    /// integrity module's bounds-checked reader (`check_tree_page`) — a
    /// damaged tree page is an error (R3), never a panic.
    async fn collect_tree_pages(&self, root: PageId) -> Result<Vec<u64>> {
        if root.0 == 0 {
            // No tree registered (legacy row / no index) — page 0 is the
            // catalog page and is never a tree root.
            return Ok(Vec::new());
        }
        let mut pages = Vec::new();
        let mut visited: HashSet<u64> = HashSet::new();
        let mut stack = vec![root.0];
        while let Some(raw) = stack.pop() {
            if !visited.insert(raw) {
                continue;
            }
            let step = self
                .buffer_pool
                .with_page_data(PageId(raw), |data| Ok(check_tree_page(data)))
                .await?;
            if let Some(actual) = step.invalid_type {
                return Err(StorageError::InvalidPageType {
                    expected: LEAF_NODE,
                    actual,
                });
            }
            if !step.violations.is_empty() {
                return Err(StorageError::Internal(format!(
                    "index tree page {raw} is damaged: {}",
                    step.violations.join("; ")
                )));
            }
            pages.push(raw);
            for child in step.children {
                if child != 0 {
                    stack.push(child as u64);
                }
            }
        }
        Ok(pages)
    }

    /// TRUNCATE a table: physically free all data pages, keep the definition.
    ///
    /// MS21 Iteration 004 (T4-a, design D11): the caller (TruncateExecutor)
    /// runs `Database::checkpoint()` FIRST, so the WAL holds no pre-TRUNCATE
    /// DML replay records when the physical clearing starts — replayed rows
    /// cannot resurrect into the cleared pages.
    ///
    /// Ordering (crash-window analysis, D11):
    /// 1. tail data pages are freed to the storage free-list (zeroed on disk
    ///    immediately by `FileStorage::free_page`), the head page is reset in
    ///    place as an empty SlottedPage;
    /// 2. the in-memory tail and the catalog `data_page_tail` return to the
    ///    head page;
    /// 3. fresh empty trees replace the PK / UNIQUE / secondary indexes and
    ///    their roots are written back to the catalog row;
    /// 4. old index trees are released best-effort (drop_table policy);
    /// 5. `flush_all()` persists everything — the statement returns durable.
    ///
    /// A crash between step 1 and step 5 leaves the documented "partially
    /// cleared" DDL state (some tail rows gone, head rows still visible,
    /// index roots still pointing at entries on zeroed pages) — the same
    /// honest class as drop_table's window; after step 5 the full TRUNCATE
    /// state is durable. No "resurrected cleared rows" form exists (the WAL
    /// was truncated by the checkpoint before any page was touched).
    ///
    /// TRUNCATE never writes row-level traces: no tombstones, no row-level
    /// WAL records, no version-chain touches — DELETE's MVCC semantics do
    /// not apply (physical semantics).
    pub async fn truncate_table(&self, name: &str) -> Result<()> {
        // Reserved-name guard: never allow truncating system tables.
        if name == TABLES_SYSTEM_NAME || name == COLUMNS_SYSTEM_NAME {
            return Err(StorageError::ReservedTableName(name.to_string()));
        }
        let table_meta = self.get_table(name).await?;

        // MS65 Iter001（T7/R8/S17/A7）：被引用父表 TRUNCATE 依赖拒绝——
        // 挂点与 `drop_table` 同位（get_table 之后、任何页触碰之前，零副
        // 作用）。
        let mut consumers = self.referencing_foreign_keys(name).await;
        if !consumers.is_empty() {
            let mut dependents: Vec<String> =
                consumers.drain(..).map(|(meta, _)| meta.name.clone()).collect();
            dependents.sort();
            dependents.dedup();
            return Err(StorageError::DependentObjectsExist {
                object: name.to_string(),
                dependents: dependents.join(", "),
            });
        }
        let head = table_meta.data_page_head;

        // 1. Free every data page after the head; reset the head in place.
        //    MS27 T6 (design D5): overflow chain pages referenced by any
        //    slot (head included) are collected first and freed before the
        //    data pages go — best-effort, same policy as the page frees.
        let data_pages = self.collect_data_pages(head).await;
        let mut released: Vec<PageId> = Vec::new();
        for page in self.collect_overflow_chain_pages(&data_pages).await {
            match self.buffer_pool.free_page(page).await {
                Ok(()) => released.push(page),
                Err(e) => eprintln!(
                    "[truncate_table] free overflow page({}) failed: {}",
                    page.0, e
                ),
            }
        }
        for page in data_pages.into_iter().skip(1) {
            match self.buffer_pool.free_page(page).await {
                Ok(()) => released.push(page),
                Err(e) => eprintln!("[truncate_table] free_page({}) failed: {}", page.0, e),
            }
        }
        let guard = self.buffer_pool.get_page(head).await?;
        guard.modify_page(|page| {
            let _ = SlottedPage::init(page, 0x03);
        });
        drop(guard);

        // 2. Tail returns to the head page — in-memory first (the swap below
        //    inherits it into the rebuilt TableMeta), then the catalog row.
        *table_meta.data_page_tail.lock().unwrap() = head;
        let mut anchors = vec![head];
        if let Some(page) = self.catalog.update_table_tail(name, head.0 as u32).await? {
            anchors.push(page);
        }

        // MS35（`free-page-lifecycle` R3）：步骤 1 的释放（溢出链页 + 尾数据
        // 页）的锚点写 = 表头原地重置 + 目录尾指针更新，两者此刻都已发出 ⇒
        // 释放完成标记。标记之前这些页不得可分配。
        self.buffer_pool.complete_free_release(&released, &anchors);

        // 3. Empty trees for all three index classes; catalog-first root
        //    write-back, then the whole-table swap (a failed catalog write
        //    leaves the in-memory meta unchanged — CTAS/CREATE INDEX
        //    zero-side-effect discipline). On any failure the freshly built
        //    trees are released best-effort before propagating.
        let new_pk = self
            .new_empty_tree(CatalogRootSlot::PrimaryKey {
                table: name.to_string(),
            })
            .await?;
        let mut new_uniques: Vec<UniqueIndexMeta> = Vec::new();
        let mut new_secondaries: Vec<SecondaryIndexMeta> = Vec::new();
        let build_result: Result<Vec<PageId>> = async {
            // MS66（D5）：逐条目按其登记槽位重建空树——positional 与扩展
            // 条目各自写回自己的 catalog 段。
            for entry in table_meta.unique_indexes.iter() {
                let tree = self.new_empty_tree(entry.slot.clone()).await?;
                new_uniques.push(UniqueIndexMeta {
                    columns: entry.columns.clone(),
                    index: tree,
                    slot: entry.slot.clone(),
                });
            }
            for (ordinal, s) in table_meta.secondary_indexes.iter().enumerate() {
                let tree = self
                    .new_empty_tree(CatalogRootSlot::Secondary {
                        table: name.to_string(),
                        ordinal,
                    })
                    .await?;
                new_secondaries.push(SecondaryIndexMeta {
                    name: s.name.clone(),
                    column_index: s.column_index,
                    generation: s.generation,
                    extra_column_indexes: s.extra_column_indexes.clone(),
                    index: tree,
                });
            }
            // Roots to the catalog row (PK + per-registration UNIQUE/
            // secondary). MS66（D5）：唯一条目按各自槽位写回——positional
            // 走 `unique_roots[ordinal]`，扩展条目走扩展节 `[ordinal]`。
            let mut anchors = Vec::new();
            if let Some(page) = self
                .catalog
                .update_table_root(name, new_pk.root_page_id().0 as u32)
                .await?
            {
                anchors.push(page);
            }
            for entry in new_uniques.iter() {
                let page = match &entry.slot {
                    CatalogRootSlot::Unique { ordinal, .. } => {
                        self.catalog
                            .update_unique_index_root(name, *ordinal, entry.index.root_page_id().0 as u32)
                    .await?
                    }
                    CatalogRootSlot::UniqueConstraint { ordinal, .. } => {
                        self.catalog
                            .update_unique_constraint_root(name, *ordinal, entry.index.root_page_id().0 as u32)
                            .await?
                    }
                    _ => None,
                };
                if let Some(page) = page {
                    anchors.push(page);
                }
            }
            for (ordinal, s) in new_secondaries.iter().enumerate() {
                if let Some(page) = self
                    .catalog
                    .update_secondary_index_root(name, ordinal, s.index.root_page_id().0 as u32)
                    .await?
                {
                    anchors.push(page);
                }
            }
            Ok(anchors)
        }
        .await;
        let root_anchors = match build_result {
            Ok(anchors) => anchors,
            Err(e) => {
                let mut released: Vec<PageId> = Vec::new();
                for tree in std::iter::once(&new_pk)
                    .chain(new_uniques.iter().map(|entry| &entry.index))
                    .chain(new_secondaries.iter().map(|s| &s.index))
                {
                    for page in tree.collect_all_pages_tolerant().await {
                        if self.buffer_pool.free_page(page).await.is_ok() {
                            released.push(page);
                        }
                    }
                }
                // MS35（`free-page-lifecycle` R3）：释放完成标记——新建的树从未
                // 登记进目录（无锚点写），按保守方向等下一次成功刷盘。
                self.buffer_pool.complete_free_release(&released, &[]);
                return Err(e);
            }
        };
        let (old_pk, old_uniques, old_secondaries) = self
            .replace_recovery_indexes(name, new_pk, new_uniques, new_secondaries)
            .await?;

        // 4. Old trees best-effort release (drop_table policy: collect
        //    failure warns and gives up, free failures warn per page).
        let mut released: Vec<PageId> = Vec::new();
        for tree in std::iter::once(old_pk)
            .chain(old_uniques.into_iter().map(|entry| entry.index))
            .chain(old_secondaries.into_iter().map(|s| s.index))
        {
            match tree.collect_all_pages().await {
                Ok(pages) => {
                    for page in pages {
                        match self.buffer_pool.free_page(page).await {
                            Ok(()) => released.push(page),
                            Err(e) => {
                                eprintln!("[truncate_table] free_page({}) failed: {}", page.0, e)
                            }
                        }
                    }
                }
                Err(e) => {
                    eprintln!("[truncate_table] collect_all_pages({}) failed: {}", name, e);
                }
            }
        }

        // MS35（`free-page-lifecycle` R3）：旧树的释放完成标记——本次释放的
        // 锚点写 = 步骤 3 的目录 root 更新（PK / 唯一 / 二级），已发出。
        self.buffer_pool
            .complete_free_release(&released, &root_anchors);

        // 5. Statement-return-is-durable: persist the head reset and every
        //    catalog rewrite (alter_drop_column precedent).
        self.buffer_pool.flush_all().await?;

        Ok(())
    }

    /// Build a fresh empty B-Tree index bound to a catalog root slot
    /// (`spawn_blocking`: `IndexManager::new` blocks internally).
    async fn new_empty_tree(&self, slot: CatalogRootSlot) -> Result<Arc<IndexManager>> {
        let bp = self.buffer_pool.clone();
        let catalog = self.catalog.clone();
        Ok(Arc::new(
            tokio::task::spawn_blocking(move || IndexManager::new(bp))
                .await??
                .with_catalog_context(catalog, slot),
        ))
    }

    /// Write a tuple to a table's data pages, transparently updating the
    /// persisted `data_page_tail` in the catalog when a new page is
    /// auto-allocated.
    ///
    /// MS07-T01: this is the canonical write path for DML. The existing
    /// `write_tuple_to_data_page` (in `data_page.rs`) updates the
    /// in-memory `data_page_tail`; we additionally persist the new tail
    /// to the catalog so that restart-after-write still sees a correct
    /// tail pointer.
    pub async fn write_tuple(
        &self,
        table_meta: &Arc<TableMeta>,
        version_header: &VersionHeader,
        tuple_bytes: &[u8],
    ) -> Result<crate::storage::page_format::RowId> {
        let tail = *table_meta.data_page_tail.lock().unwrap();
        // change 2026-10-03-recovery-tail-persistence T2：内存 tail 陈旧
        // （落后链 terminal）时先自愈再追加。
        let old_tail = self.heal_stale_tail(table_meta, tail).await?;
        let row_id =
            write_tuple_to_data_page(&self.buffer_pool, table_meta, version_header, tuple_bytes)
                .await?;
        let new_page_id = PageId(row_id.page_id as u64);
        if new_page_id != old_tail {
            // A new page was auto-allocated; persist the new tail.
            self.catalog
                .update_table_tail(&table_meta.name, new_page_id.0 as u32)
                .await?;
        }
        Ok(row_id)
    }

    /// change 2026-10-03-recovery-tail-persistence (T2/R2)：写路径陈旧 tail
    /// 自愈。tail 页 `next != 0` = tail 落后链 terminal（存量库恢复期形态）：
    /// 沿链前进到 terminal，同步内存与持久 tail 后以 terminal 为追加目标——
    /// 链中既有 `next` 指针不被覆写，已恢复页行保持可达。健康库（`next == 0`）
    /// 单次 header 探测即返回，无链行走查；异常（页越界、环）按既有
    /// `StorageError` 面显式传播，不静默。不得进入恢复面复用的
    /// `write_tuple_to_data_page`（重放期 `next != 0` 是链重建中间态）。
    async fn heal_stale_tail(&self, table_meta: &Arc<TableMeta>, tail: PageId) -> Result<PageId> {
        let page_count = self.buffer_pool.storage().page_count();
        let mut visited: HashSet<PageId> = HashSet::new();
        let mut current = tail;
        let terminal = loop {
            if current.0 >= page_count {
                return Err(StorageError::InvalidPageId(current.0));
            }
            if !visited.insert(current) {
                return Err(StorageError::Internal(format!(
                    "data page chain cycle while healing stale tail of table '{}'",
                    table_meta.name
                )));
            }
            let next = self
                .buffer_pool
                .with_page_data(current, |data| {
                    Ok(SlottedPageRef::new(data).header().next_page_id)
                })
                .await?;
            if next == 0 {
                break current;
            }
            current = PageId(next as u64);
        };
        if terminal == tail {
            return Ok(tail);
        }
        *table_meta.data_page_tail.lock().unwrap() = terminal;
        self.catalog
            .update_table_tail(&table_meta.name, terminal.0 as u32)
            .await?;
        Ok(terminal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::FileStorage;
    use tempfile::tempdir;

    /// MS10-T05 Iter000 001-rework (T5-R1): 约束经 SQL 建库链写入 catalog 既有
    /// not_null/unique 字段并经 scan_columns 读回；旧签名委托路径显式 false。
    #[tokio::test]
    async fn create_table_with_constraints_persists_flags() {
        let dir = tempdir().unwrap();
        let storage = Arc::new(FileStorage::open(&dir.path().join("test.db")).unwrap());
        let pool = Arc::new(BufferPool::new(10, storage.clone()).unwrap());
        let tm = TableManager::new(pool, storage).await.unwrap();

        tm
            .create_table_with_constraints(
            "t",
            vec![
                ("id".to_string(), ColumnType::Int, false, false, None),
                (
                    "name".to_string(),
                    ColumnType::String(255),
                    true,
                    true,
                    None,
                ),
            ],
            "id",
            false,
            false,
            Vec::new(),
            Vec::new(),
            Vec::new(),)
        .await
        .unwrap();

        let mut cols = tm.catalog().scan_columns("t").await.unwrap();
        cols.sort_by_key(|c| c.column_index);
        assert_eq!(cols.len(), 2, "both columns persisted: {cols:?}");
        assert!(
            !cols[0].not_null && !cols[0].unique,
            "flagless column must stay false: {cols:?}"
        );
        assert!(cols[1].not_null, "NOT NULL must persist: {cols:?}");
        assert!(cols[1].unique, "UNIQUE must persist: {cols:?}");

        // 旧签名委托：行为与改造前逐字一致（flags 恒 false）
        tm.create_table("plain", vec![("a".to_string(), ColumnType::Int)], "a")
            .await
            .unwrap();
        let cols = tm.catalog().scan_columns("plain").await.unwrap();
        assert!(
            !cols[0].not_null && !cols[0].unique,
            "legacy create_table must keep flags false: {cols:?}"
        );
    }

    /// MS63 T2（D8 / R4 前半）：建表声明的 CHECK 约束文本清单经
    /// `create_table_with_constraints` 第六参数抵达 `TableMeta.checks`——
    /// 非空且文本往返等价（本 Iteration 同会话内存面；catalog 尾段持久化与
    /// open 重建属 T3）。空清单路径（旧签名委托）维持空 `checks`。
    #[tokio::test]
    async fn create_table_carries_checks_into_table_meta() {
        let dir = tempdir().unwrap();
        let storage = Arc::new(FileStorage::open(&dir.path().join("test.db")).unwrap());
        let pool = Arc::new(BufferPool::new(10, storage.clone()).unwrap());
        let tm = TableManager::new(pool, storage).await.unwrap();

        let declared = vec![StoredCheck {
            name: "t_age_check".to_string(),
            expr: "age > 0".to_string(),
        }];
        tm.create_table_with_constraints(
            "t",
            vec![("age".to_string(), ColumnType::Int, false, false, None)],
            "age",
            false,
            false,
            declared.clone(),
            Vec::new(),
            Vec::new(),)
        .await
        .unwrap();

        let meta = tm.get_table("t").await.unwrap();
        assert_eq!(
            meta.checks, declared,
            "checks must round-trip into TableMeta"
        );

        tm.create_table("plain", vec![("a".to_string(), ColumnType::Int)], "a")
            .await
            .unwrap();
        let plain = tm.get_table("plain").await.unwrap();
        assert!(
            plain.checks.is_empty(),
            "checkless table must carry empty checks"
        );
    }

    /// MS23-T02 (1.3): NOT NULL 标志经 TableMeta 抵达运行时——create 面直接
    /// 携带，open_or_init 面自 catalog 读回，两构造路径标志一致。
    #[tokio::test]
    async fn table_meta_carries_not_null_flags_across_reopen() {
        let dir = tempdir().unwrap();
        let storage = Arc::new(FileStorage::open(&dir.path().join("test.db")).unwrap());
        let pool = Arc::new(BufferPool::new(10, storage.clone()).unwrap());
        let tm = TableManager::new(pool.clone(), storage.clone())
            .await
            .unwrap();

        tm
            .create_table_with_constraints(
            "t",
            vec![
                ("id".to_string(), ColumnType::Int, false, false, None),
                (
                    "name".to_string(),
                    ColumnType::String(255),
                    true,
                    false,
                    None,
                ),
            ],
            "id",
            false,
            false,
            Vec::new(),
            Vec::new(),
            Vec::new(),)
        .await
        .unwrap();

        // 创建面：TableMeta 按列序直接携带标志
        let meta = tm.get_table("t").await.unwrap();
        assert_eq!(
            meta.not_null,
            vec![false, true],
            "create path must carry flags"
        );

        // 恢复面：新 TableManager 经 open_or_init 自 catalog 读回
        let tm2 = TableManager::new(pool, storage).await.unwrap();
        tm2.open_or_init().await.unwrap();
        let meta2 = tm2.get_table("t").await.unwrap();
        assert_eq!(
            meta2.not_null,
            vec![false, true],
            "reopen path must read back flags"
        );
    }

    // ===========================================================================
    // MS23 Iteration 001 (2.3): TableMeta 唯一索引承载与生命周期
    // ===========================================================================

    /// (a) create 面：INT UNIQUE 非 PK 列获得专属唯一索引，绑定列序号正确。
    #[tokio::test]
    async fn create_table_builds_unique_index_for_int_unique_column() {
        let dir = tempdir().unwrap();
        let storage = Arc::new(FileStorage::open(&dir.path().join("test.db")).unwrap());
        let pool = Arc::new(BufferPool::new(10, storage.clone()).unwrap());
        let tm = TableManager::new(pool, storage).await.unwrap();

        tm
            .create_table_with_constraints(
            "t",
            vec![
                ("id".to_string(), ColumnType::Int, false, false, None),
                ("code".to_string(), ColumnType::Int, false, true, None),
                (
                    "name".to_string(),
                    ColumnType::String(255),
                    false,
                    false,
                    None,
                ),
            ],
            "id",
            false,
            false,
            Vec::new(),
            Vec::new(),
            Vec::new(),)
        .await
        .unwrap();

        let meta = tm.get_table("t").await.unwrap();
        assert_eq!(
            meta.unique_indexes.len(),
            1,
            "exactly one UNIQUE index for column 'code': {:?}",
            meta.unique_indexes
                .iter()
                .map(|entry| entry.columns.as_slice())
                .collect::<Vec<_>>()
        );
        assert_eq!(
            meta.unique_indexes[0].columns,
            vec![1],
            "unique index must bind to column ordinal 1 ('code')"
        );
        // PK 列即便声明 unique 也不建第二索引（D6 消费裁定）
        tm
            .create_table_with_constraints(
            "pk_unique",
            vec![
                ("id".to_string(), ColumnType::Int, false, true, None),
                ("v".to_string(), ColumnType::Int, false, false, None),
            ],
            "id",
            false,
            false,
            Vec::new(),
            Vec::new(),
            Vec::new(),)
        .await
        .unwrap();
        let meta = tm.get_table("pk_unique").await.unwrap();
        assert!(
            meta.unique_indexes.is_empty(),
            "PK column UNIQUE must consume PK uniqueness, no second index"
        );
    }

    /// (b) 重开面：新 TableManager 经 open_or_init 自 catalog 根 from_root
    /// 重建唯一索引，根页与创建面一致。
    #[tokio::test]
    async fn reopen_rebuilds_unique_indexes_from_catalog_roots() {
        let dir = tempdir().unwrap();
        let storage = Arc::new(FileStorage::open(&dir.path().join("test.db")).unwrap());
        let pool = Arc::new(BufferPool::new(10, storage.clone()).unwrap());
        let tm = TableManager::new(pool.clone(), storage.clone())
            .await
            .unwrap();

        tm
            .create_table_with_constraints(
            "t",
            vec![
                ("id".to_string(), ColumnType::Int, false, false, None),
                ("code".to_string(), ColumnType::Int, false, true, None),
            ],
            "id",
            false,
            false,
            Vec::new(),
            Vec::new(),
            Vec::new(),)
        .await
        .unwrap();
        let meta1 = tm.get_table("t").await.unwrap();
        assert_eq!(meta1.unique_indexes.len(), 1);
        let created_root = meta1.unique_indexes[0].index.root_page_id();

        let tm2 = TableManager::new(pool, storage).await.unwrap();
        tm2.open_or_init().await.unwrap();
        let meta2 = tm2.get_table("t").await.unwrap();
        assert_eq!(meta2.unique_indexes.len(), 1);
        assert_eq!(
            meta2.unique_indexes[0].columns,
            vec![1],
            "rebuild must bind to the same column ordinal"
        );
        assert_eq!(
            meta2.unique_indexes[0].index.root_page_id(),
            created_root,
            "rebuild must load the catalog-persisted root"
        );
    }

    /// (c) 非 INT unique 标志列（经 create_table_with_constraints 直呼构造）
    /// 获得扩展节登记（MS66 D5：positional 只收 INT 标志列，非 INT 单列
    /// 走扩展节单元素清单）；重开路径按同一节重建。
    #[tokio::test]
    async fn non_int_unique_flag_column_gets_extended_registration() {
        let dir = tempdir().unwrap();
        let storage = Arc::new(FileStorage::open(&dir.path().join("test.db")).unwrap());
        let pool = Arc::new(BufferPool::new(10, storage.clone()).unwrap());
        let tm = TableManager::new(pool.clone(), storage.clone())
            .await
            .unwrap();

        tm
            .create_table_with_constraints(
            "t",
            vec![
                ("id".to_string(), ColumnType::Int, false, false, None),
                (
                    "name".to_string(),
                    ColumnType::String(255),
                    false,
                    true,
                    None,
                ),
            ],
            "id",
            false,
            false,
            Vec::new(),
            Vec::new(),
            Vec::new(),)
        .await
        .unwrap();

        let meta = tm.get_table("t").await.unwrap();
        assert_eq!(
            meta.unique_indexes.len(),
            1,
            "non-INT unique flag column must get an extended registration on create"
        );
        assert_eq!(meta.unique_indexes[0].columns, vec![1]);

        let tm2 = TableManager::new(pool, storage).await.unwrap();
        tm2.open_or_init().await.unwrap();
        let meta2 = tm2.get_table("t").await.unwrap();
        assert_eq!(
            meta2.unique_indexes.len(),
            1,
            "non-INT unique registration must rebuild on reopen"
        );
        assert_eq!(meta2.unique_indexes[0].columns, vec![1]);
    }

    /// (d) 旧格式 catalog 行（空 unique_roots）+ INT unique 标志：打开成功、
    /// 行为＝无唯一索引（R5-S4：直接打开旧文件可用）。
    #[tokio::test]
    async fn legacy_row_with_int_unique_flag_opens_without_unique_index() {
        use crate::storage::catalog::CatalogColumnRow;
        let dir = tempdir().unwrap();
        let storage = Arc::new(FileStorage::open(&dir.path().join("test.db")).unwrap());
        let pool = Arc::new(BufferPool::new(10, storage.clone()).unwrap());
        let tm = TableManager::new(pool.clone(), storage.clone())
            .await
            .unwrap();

        // 手工插入旧版形态的 catalog 行：INT unique 标志列、无尾随唯一根段
        let head = pool.storage().allocate_page().await.unwrap();
        let row = CatalogRow {
            table_name: "legacy".to_string(),
            data_page_head: head.0 as u32,
            index_root_page_id: 0,
            pk_index: 0,
            pk_column: "id".to_string(),
            column_count: 2,
            data_page_tail: head.0 as u32,
            unique_roots: Vec::new(),
            secondary_indexes: Vec::new(),
            kind: CatalogKind::Table,
            view_sql: None,
            explicit_primary_key: false,
            auto_increment: false,
            checks: Vec::new(),
            unique_constraints: Vec::new(),
            foreign_keys: Vec::new(),
        };
        let cols = vec![
            CatalogColumnRow {
                table_name: "legacy".to_string(),
                column_index: 0,
                column_name: "id".to_string(),
                column_type: ColumnType::Int,
                not_null: false,
                unique: false,
                default_value: None,
            },
            CatalogColumnRow {
                table_name: "legacy".to_string(),
                column_index: 1,
                column_name: "code".to_string(),
                column_type: ColumnType::Int,
                not_null: false,
                unique: true,
                default_value: None,
            },
        ];
        tm.catalog().insert_table(&row, &cols).await.unwrap();

        tm.open_or_init().await.unwrap();
        let meta = tm.get_table("legacy").await.unwrap();
        assert_eq!(meta.columns.len(), 2);
        assert!(
            meta.unique_indexes.is_empty(),
            "legacy row (empty roots) must open without unique indexes, got {:?}",
            meta.unique_indexes
                .iter()
                .map(|entry| entry.columns.as_slice())
                .collect::<Vec<_>>()
        );
        // MS63（R11）：旧行缺约束节读空。
        assert!(
            meta.checks.is_empty(),
            "legacy row must open with empty checks"
        );
    }

    /// MS63 T3（D5 / R4-S6）：`open_or_init` 自 catalog 行约束节重建
    /// `TableMeta.checks`（直构 catalog 行先例同型）——文本逐条复原。
    #[tokio::test]
    async fn open_or_init_rebuilds_checks_from_catalog_row() {
        let dir = tempdir().unwrap();
        let storage = Arc::new(FileStorage::open(&dir.path().join("test.db")).unwrap());
        let pool = Arc::new(BufferPool::new(10, storage.clone()).unwrap());
        let tm = TableManager::new(pool.clone(), storage.clone())
            .await
            .unwrap();

        // 直构含约束 catalog 行 + 列行（既有直构先例同面）。
        let head = pool.storage().allocate_page().await.unwrap();
        let declared = vec![StoredCheck {
            name: "t_age_check".to_string(),
            expr: "age > 0".to_string(),
        }];
        let row = CatalogRow {
            table_name: "t".to_string(),
            data_page_head: head.0 as u32,
            index_root_page_id: 0,
            pk_index: 0,
            pk_column: "age".to_string(),
            column_count: 1,
            data_page_tail: head.0 as u32,
            unique_roots: Vec::new(),
            secondary_indexes: Vec::new(),
            kind: CatalogKind::Table,
            view_sql: None,
            explicit_primary_key: false,
            auto_increment: false,
            checks: declared.clone(),
            unique_constraints: Vec::new(),
            foreign_keys: Vec::new(),
        };
        let cols = vec![CatalogColumnRow {
            table_name: "t".to_string(),
            column_index: 0,
            column_name: "age".to_string(),
            column_type: ColumnType::Int,
            not_null: false,
            unique: false,
            default_value: None,
        }];
        tm.catalog().insert_table(&row, &cols).await.unwrap();

        tm.open_or_init().await.unwrap();
        let meta = tm.get_table("t").await.unwrap();
        assert_eq!(
            meta.checks, declared,
            "checks must be rebuilt from the catalog row tail section"
        );
    }

    // ===========================================================================
    // MS24 Iteration 000 (1.4/D1): DEFAULT 持久化承载与重开读回
    // ===========================================================================

    /// create 面：TableMeta.defaults 按列序携带声明 DEFAULT（含 DEFAULT NULL
    /// 保真与无 DEFAULT 的 None）；重开面：新 TableManager 经 open_or_init 自
    /// catalog 列行 DEFAULT 尾段读回，两构造路径一致。
    #[tokio::test]
    async fn table_meta_carries_defaults_across_reopen() {
        let dir = tempdir().unwrap();
        let storage = Arc::new(FileStorage::open(&dir.path().join("test.db")).unwrap());
        let pool = Arc::new(BufferPool::new(10, storage.clone()).unwrap());
        let tm = TableManager::new(pool.clone(), storage.clone())
            .await
            .unwrap();

        tm
            .create_table_with_constraints(
            "t",
            vec![
                ("id".to_string(), ColumnType::Int, false, false, None),
                (
                    "score".to_string(),
                    ColumnType::Int,
                    false,
                    false,
                    Some(Value::Int(90)),
                ),
                (
                    "note".to_string(),
                    ColumnType::String(255),
                    false,
                    false,
                    Some(Value::Null),
                ),
            ],
            "id",
            false,
            false,
            Vec::new(),
            Vec::new(),
            Vec::new(),)
        .await
        .unwrap();

        // 创建面：defaults 与列序对齐
        let meta = tm.get_table("t").await.unwrap();
        assert_eq!(
            meta.defaults,
            vec![None, Some(Value::Int(90)), Some(Value::Null)],
            "create path must carry declared defaults"
        );

        // 恢复面：重开读回（DEFAULT NULL 保真为 Some(Null)，非 None）
        let tm2 = TableManager::new(pool, storage).await.unwrap();
        tm2.open_or_init().await.unwrap();
        let meta2 = tm2.get_table("t").await.unwrap();
        assert_eq!(
            meta2.defaults,
            vec![None, Some(Value::Int(90)), Some(Value::Null)],
            "reopen path must read defaults back from catalog rows"
        );
    }

    // ===========================================================================
    // MS21 Iteration 002 (T2-a/D4): TableMeta 二级索引承载与生命周期
    // ===========================================================================

    /// create 面：新表无二级索引；register 面：登记后 TableMeta 携带（名称/
    /// 列位/树），catalog 段同步；重开面：from_root 重建，根页与登记一致；
    /// take 面：按名移除后余者 ordinal 平移，再移除不存在的名返回 None。
    #[tokio::test]
    async fn secondary_index_registration_survives_reopen_and_take() {
        let dir = tempdir().unwrap();
        let storage = Arc::new(FileStorage::open(&dir.path().join("test.db")).unwrap());
        let pool = Arc::new(BufferPool::new(10, storage.clone()).unwrap());
        let tm = TableManager::new(pool.clone(), storage.clone())
            .await
            .unwrap();

        tm.create_table(
            "t",
            vec![
                ("id".to_string(), ColumnType::Int),
                ("age".to_string(), ColumnType::Int),
            ],
            "id",
        )
        .await
        .unwrap();
        let meta = tm.get_table("t").await.unwrap();
        assert!(
            meta.secondary_indexes.is_empty(),
            "new table: no secondaries"
        );

        // 登记两个二级索引（模拟 CREATE INDEX 执行器的建树+登记序）
        let bp = pool.clone();
        let tree1 = Arc::new(
            tokio::task::spawn_blocking(move || IndexManager::new(bp))
                .await
                .unwrap()
                .unwrap(),
        );
        let root1 = tree1.root_page_id();
        tm.register_secondary_index("t", "idx_age", 1, 0, Vec::new(), tree1.clone())
            .await
            .unwrap();

        let bp = pool.clone();
        let tree2 = Arc::new(
            tokio::task::spawn_blocking(move || IndexManager::new(bp))
                .await
                .unwrap()
                .unwrap(),
        );
        let root2 = tree2.root_page_id();
        tm.register_secondary_index("t", "idx_city", 1, 0, Vec::new(), tree2.clone())
            .await
            .unwrap();

        let meta = tm.get_table("t").await.unwrap();
        assert_eq!(meta.secondary_indexes.len(), 2);
        assert_eq!(meta.secondary_indexes[0].name, "idx_age");
        assert_eq!(meta.secondary_indexes[0].column_index, 1);
        assert_eq!(meta.secondary_indexes[0].index.root_page_id(), root1);

        // 库名清单
        let mut names = tm.all_secondary_index_names().await;
        names.sort();
        assert_eq!(names, vec!["idx_age".to_string(), "idx_city".to_string()]);

        // 重开面：from_root 重建，根页与创建面一致
        let tm2 = TableManager::new(pool.clone(), storage.clone())
            .await
            .unwrap();
        tm2.open_or_init().await.unwrap();
        let meta2 = tm2.get_table("t").await.unwrap();
        assert_eq!(meta2.secondary_indexes.len(), 2);
        assert_eq!(meta2.secondary_indexes[0].name, "idx_age");
        assert_eq!(
            meta2.secondary_indexes[0].index.root_page_id(),
            root1,
            "rebuild must load the catalog-persisted root"
        );
        assert_eq!(meta2.secondary_indexes[1].index.root_page_id(), root2);

        // take 面：按名移除，返回被移除树；余者保留
        let (table, col, old_tree, _anchor) =
            tm.take_secondary_index("idx_age").await.unwrap().unwrap();
        assert_eq!(table, "t");
        assert_eq!(col, 1);
        assert_eq!(old_tree.root_page_id(), root1);
        let meta = tm.get_table("t").await.unwrap();
        assert_eq!(meta.secondary_indexes.len(), 1);
        assert_eq!(meta.secondary_indexes[0].name, "idx_city");

        assert!(
            tm.take_secondary_index("idx_age").await.unwrap().is_none(),
            "removing a taken index again must be Ok(None)"
        );

        // 删除跨重启持久：catalog 段只剩 idx_city
        let tm3 = TableManager::new(pool, storage).await.unwrap();
        tm3.open_or_init().await.unwrap();
        let meta3 = tm3.get_table("t").await.unwrap();
        assert_eq!(meta3.secondary_indexes.len(), 1);
        assert_eq!(meta3.secondary_indexes[0].name, "idx_city");
    }

    // ===========================================================================
    // change 2026-10-03-recovery-tail-persistence (T2/R2): 写路径陈旧 tail 自愈
    // ===========================================================================

    /// 沿链统计存活行（VersionHeader 未携带删除标记），用于全链可达断言。
    async fn count_live_rows(tm: &TableManager, meta: &Arc<TableMeta>) -> usize {
        let mut visited: HashSet<PageId> = HashSet::new();
        let mut current = Some(meta.data_page_head);
        let mut count = 0usize;
        while let Some(pid) = current {
            assert!(visited.insert(pid), "chain cycle during row count");
            let (next, live) = tm
                .buffer_pool
                .with_page_data(pid, |data| {
                    let sp = SlottedPageRef::new(data);
                    let mut live = 0usize;
                    for i in 0..sp.slot_count() {
                        if let Some(slot) = sp.get_slot(i) {
                            if let Some(vh) = VersionHeader::from_bytes(sp.get_slot_data(&slot)) {
                                if !vh.is_deleted() {
                                    live += 1;
                                }
                            }
                        }
                    }
                    Ok((sp.header().next_page_id, live))
                })
                .await
                .unwrap();
            count += live;
            current = if next == 0 {
                None
            } else {
                Some(PageId(next as u64))
            };
        }
        count
    }

    /// (T2/R2)：内存/持久 tail 陈旧（落后链 terminal）时，write_tuple 先沿链
    /// 自愈到 terminal 并持久化修正值再照常追加——存量库首次写入不再覆写链中
    /// next 指针，陈旧 tail 与 terminal 之间已恢复页的行保持可达。
    #[tokio::test]
    async fn stale_tail_heals_on_write() {
        let dir = tempdir().unwrap();
        let storage = Arc::new(FileStorage::open(&dir.path().join("test.db")).unwrap());
        let pool = Arc::new(BufferPool::new(10, storage.clone()).unwrap());
        let tm = TableManager::new(pool, storage).await.unwrap();

        tm.create_table("t", vec![("id".to_string(), ColumnType::Int)], "id")
            .await
            .unwrap();
        let meta = tm.get_table("t").await.unwrap();

        // 跨页写入：tuple = 9B INT + 4033B STRING = 4042B、slot_data = 22 +
        // 4042 = 4064B → 每页恰一行（数据区 4080B），3 行后链跨 3 页。
        let vh = VersionHeader::new(1, None);
        let payload = vec![0x61u8; 4030];
        for _ in 0..3 {
            tm.write_tuple(&meta, &vh, &payload).await.unwrap();
        }
        let head = meta.data_page_head;
        assert!(
            meta.data_page_tail.lock().unwrap().0 >= head.0 + 2,
            "fixture must span >= 3 data pages"
        );

        // 模拟存量陈旧形态：内存与 catalog tail 一并回拨到 head（head.next ≠ 0）。
        *meta.data_page_tail.lock().unwrap() = head;
        tm.catalog()
            .update_table_tail("t", head.0 as u32)
            .await
            .unwrap();

        // 单次 write_tuple：自愈至 terminal 后照常追加，已恢复页行不丢失。
        tm.write_tuple(&meta, &vh, &payload).await.unwrap();

        let status = tm.data_chain_status("t").await.unwrap();
        let mem_tail = *meta.data_page_tail.lock().unwrap();
        assert_eq!(
            mem_tail,
            status.terminal.unwrap(),
            "memory tail must equal the chain terminal after heal"
        );
        let catalog_tail = tm.catalog().scan_tables().await.unwrap()[0].data_page_tail;
        assert_eq!(
            mem_tail.0 as u32, catalog_tail,
            "catalog tail must be healed to the chain terminal"
        );
        assert_eq!(
            count_live_rows(&tm, &meta).await,
            4,
            "rows on healed pages plus the new row must all be reachable"
        );
    }

    /// ISS110：打开期水位扫描读取活基表数据页版本头——纳入普通已提交、未提交、
    /// 墓碑 deleter id，排除中止槽哨兵；短槽与越界槽跳过且不报错。
    #[tokio::test]
    async fn data_page_tx_watermark_scans_headers_and_skips_corrupt_slots() {
        use crate::storage::MemoryStorage;

        let storage = Arc::new(MemoryStorage::new());
        let pool = Arc::new(BufferPool::new(16, storage.clone()).unwrap());
        let tm = TableManager::new(pool.clone(), storage).await.unwrap();
        tm.create_table("t", vec![("id".to_string(), ColumnType::Int)], "id")
            .await
            .unwrap();
        let meta = tm.get_table("t").await.unwrap();
        let payload = [0u8; 8];
        tm.write_tuple(&meta, &VersionHeader::new(3, Some(7)), &payload)
            .await
            .unwrap();
        tm.write_tuple(&meta, &VersionHeader::new(9, None), &payload)
            .await
            .unwrap();
        tm.write_tuple(
            &meta,
            &VersionHeader::new(11, None).mark_deleted(),
            &payload,
        )
        .await
        .unwrap();
        tm.write_tuple(
            &meta,
            &VersionHeader::new(5, None).mark_aborted(),
            &payload,
        )
        .await
        .unwrap();
        // 高 id 槽若被误解析会抬高水位：短槽（长度 5）与越界槽（长度 0xFFFF）
        // 都必须按不贡献 id 跳过，不把扫描变成打开失败。
        tm.write_tuple(&meta, &VersionHeader::new(2, Some(88)), &payload)
            .await
            .unwrap();
        tm.write_tuple(&meta, &VersionHeader::new(2, Some(99)), &payload)
            .await
            .unwrap();

        let head = meta.data_page_head;
        let guard = pool.get_page(head).await.unwrap();
        guard.modify_page(|page| {
            let slot_count = u16::from_le_bytes([page.data[1], page.data[2]]);
            assert_eq!(slot_count, 6, "fixture: all slots live on one page");
            let short_dir =
                crate::storage::Page::PAGE_SIZE - 5 * crate::storage::page_format::Slot::SIZE;
            page.data[short_dir + 4..short_dir + 6].copy_from_slice(&5u16.to_le_bytes());
            let oob_dir =
                crate::storage::Page::PAGE_SIZE - 6 * crate::storage::page_format::Slot::SIZE;
            page.data[oob_dir + 4..oob_dir + 6].copy_from_slice(&0xFFFFu16.to_le_bytes());
        });
        drop(guard);

        assert_eq!(
            tm.max_data_page_tx_id().await.unwrap(),
            11,
            "watermark must include tombstone deleter and exclude sentinels/corrupt slots"
        );
    }

    /// ISS110：扫描的页链环保护与槽数越界损坏页——环终止不挂起；槽数越界页
    /// 跳过不报错且健康表仍贡献水位。
    #[tokio::test]
    async fn data_page_tx_watermark_handles_cycle_and_slot_count_overflow() {
        use crate::storage::MemoryStorage;

        let storage = Arc::new(MemoryStorage::new());
        let pool = Arc::new(BufferPool::new(16, storage.clone()).unwrap());
        let tm = TableManager::new(pool.clone(), storage).await.unwrap();
        for table in ["healthy", "cyclic"] {
            tm.create_table(table, vec![("id".to_string(), ColumnType::Int)], "id")
                .await
                .unwrap();
        }
        let healthy = tm.get_table("healthy").await.unwrap();
        tm.write_tuple(&healthy, &VersionHeader::new(4, Some(23)), &[0u8; 8])
            .await
            .unwrap();
        let cyclic = tm.get_table("cyclic").await.unwrap();
        tm.write_tuple(&cyclic, &VersionHeader::new(5, Some(99)), &[0u8; 8])
            .await
            .unwrap();

        let page = cyclic.data_page_head;
        {
            let guard = pool.get_page(page).await.unwrap();
            guard.modify_page(|data| {
                let next = page.0 as u32;
                data.data[5..9].copy_from_slice(&next.to_le_bytes());
            });
        }
        assert_eq!(
            tm.max_data_page_tx_id().await.unwrap(),
            99,
            "cyclic chain must terminate and still count the visited page"
        );

        {
            let guard = pool.get_page(page).await.unwrap();
            guard.modify_page(|data| {
                let overflow = (crate::storage::page_format::MAX_PAGE_SLOTS + 1) as u16;
                data.data[1..3].copy_from_slice(&overflow.to_le_bytes());
            });
        }
        assert_eq!(
            tm.max_data_page_tx_id().await.unwrap(),
            23,
            "slot-count overflow page must be skipped without failing the scan"
        );
    }
}
