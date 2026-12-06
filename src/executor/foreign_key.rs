//! FK 门与父侧处置共享单元（MS65 Iteration 001，design D8/D7）。
//!
//! 子侧：五写口（INSERT / UPSERT 两仲裁臂 / UPDATE 改 FK 列 / INSERT …
//! SELECT / CALL `write_row` 经既有归一通道汇入 `InsertExecutor`）共用的
//! 父存在性门——`gate_unique_values` 同型类型门 + 统一派生入口派生键 +
//! `search_all` 全候选 + 回表 `key_columns_match` 核验（
//! `unique_duplicate_exists` 的存在性反演：命中即通过，全部不匹配 →
//! `ForeignKeyViolation` 23503，零副作用整语句回滚）。
//!
//! 父侧：父行 DELETE / UPDATE 改被引用键（含 `REPLACE INTO` 冲突删除与
//! UPSERT DO UPDATE 改被引用键两个同面入口）的「检查段先于任何写 + 处置
//! 波次」两段机制——受影响键值集合物化 → 反查引用子表 → 子表语句快照扫描
//! （DataScanExecutor，不设 `scan_cap`：截断即漏处置行，正确性不可妥协）
//! → per-FK 处置（RESTRICT/NO ACTION 拒绝；CASCADE 复用 `delete_row_at`
//! 既有单行删除序；SET NULL 走 UPDATE 单行写路径语义）。
//!
//! 层向纪律：plan 节点不携带 storage 对象——父表 meta 快照在执行器构造期
//! （pipeline 计划臂）解析注入；本单元只消费执行器持有的资源。

use crate::executor::delete::DeleteExecutor;
use crate::executor::update::UpdateExecutor;
use crate::executor::{DataScanExecutor, Executor, Value};
use crate::storage::btree::IndexManager;
use crate::storage::data::{TableManager, TableMeta, UniqueIndexMeta};
use crate::storage::{BufferPool, Result, RowId, StorageError};
use crate::transaction::TransactionManager;
use crate::wal::WALBuffer;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

// ---------------------------------------------------------------------------
// 子侧：FK 门（D8）
// ---------------------------------------------------------------------------

/// FK 门输入——子表每条 `TableMeta.foreign_keys` 声明按序对齐一条父表 meta
/// 快照（执行器构造期解析；直呼构造缺省空清单）。
#[derive(Clone, Default)]
pub(crate) struct ForeignKeyGate {
    parents: Vec<Arc<TableMeta>>,
}

impl ForeignKeyGate {
    /// 构造期解析产物装配。空清单（无 FK 表/直呼构造）零开销直通。
    pub(crate) fn new(parents: Vec<Arc<TableMeta>>) -> Self {
        Self { parents }
    }

    /// 无 FK 声明（含解析出空清单）→ 门整体不活跃。
    fn active(&self) -> bool {
        !self.parents.is_empty()
    }

    /// 一行过 FK 门（CHECK 门同位或其后、serialize/写前调用）。FK 声明与
    /// 父 meta 清单长度不等（直呼构造 FK 表而未注入父 meta）→ Internal
    /// 点名，不静默放行。
    pub(crate) async fn gate_row(
        &self,
        table_meta: &TableMeta,
        buffer_pool: &BufferPool,
        row: &[Value],
    ) -> Result<()> {
        if table_meta.foreign_keys.is_empty() {
            return Ok(());
        }
        if self.parents.len() != table_meta.foreign_keys.len() {
            return Err(StorageError::Internal(format!(
                "table '{}': {} foreign key declarations but parent metadata was not resolved at executor construction",
                table_meta.name,
                table_meta.foreign_keys.len()
            )));
        }
        for (fk, parent) in table_meta.foreign_keys.iter().zip(&self.parents) {
            // A3：任一 FK 列 NULL → 豁免整条 FK（复合部分 NULL 同豁免）。
            let probe: Vec<Value> = fk.columns.iter().map(|&i| row[i].clone()).collect();
            if probe.iter().any(Value::is_null) {
                continue;
            }
            // 类型门同 `gate_unique_values`（变体不符 KeyTypeMismatch、NaN
            // InvalidKeyValue 点名——被引用列是父表 PK/登记 UNIQUE，其值域
            // 本身无 NaN，类型门拒绝即诚实面）；派生键字节与父索引一致
            //（声明矩阵已保证键列族一致；哈希派生输入只含族标签与规范
            // 字节，长度注记不入键）。
            let Some(key) = super::insert::gate_unique_values(table_meta, &fk.columns, row)?
            else {
                continue;
            };
            let index = fk_parent_index(parent, &fk.parent_columns)?;
            if !parent_row_exists(parent, &index, &fk.parent_columns, buffer_pool, &key, &probe)
                .await?
            {
                return Err(StorageError::ForeignKeyViolation {
                    table: table_meta.name.clone(),
                    constraint: fk.name.clone(),
                    detail: render_fk_violation_values(table_meta, &fk.columns, row),
                });
            }
        }
        Ok(())
    }

    /// FK 列位集合是否触及给定列清单（UPDATE/DO UPDATE 的「仅 FK 列被赋值
    /// 时门」判定）。
    pub(crate) fn touches_columns(&self, table_meta: &TableMeta, assigned: &[usize]) -> bool {
        if !self.active() {
            return false;
        }
        table_meta
            .foreign_keys
            .iter()
            .any(|fk| fk.columns.iter().any(|col| assigned.contains(col)))
    }
}

/// 父表被引用索引解析：显式单列 PK → PK 树；其余按登记 UNIQUE 条目键列
/// 清单匹配（建表/open 两侧已按列清单守卫，失配属内部一致性破坏 →
/// Internal 点名）。
pub(crate) fn fk_parent_index(
    parent: &TableMeta,
    parent_columns: &[usize],
) -> Result<Arc<IndexManager>> {
    if parent.explicit_primary_key
        && parent_columns.len() == 1
        && parent_columns[0] == parent.pk_index
    {
        return Ok(parent.index_manager.clone());
    }
    parent
        .unique_indexes
        .iter()
        .find(|entry: &&UniqueIndexMeta| entry.columns == parent_columns)
        .map(|entry| entry.index.clone())
        .ok_or_else(|| {
            StorageError::Internal(format!(
                "table '{}': referenced column set has no PRIMARY KEY or registered UNIQUE index",
                parent.name
            ))
        })
}

/// 父存在性核验（`unique_duplicate_exists` 存在性反演）：`search_all` 全
/// 候选 + `read_visible_row_values` 回表 + `key_columns_match` 值比对——
/// 命中即存在；不可读/墓碑候选保持键命中即存在语义（唯一性预检同款宽容
/// 方向：悬空条目是取消/回收窗口态，不据它拒绝写入）；全部不匹配 → 不
/// 存在。
pub(crate) async fn parent_row_exists(
    parent: &TableMeta,
    index: &Arc<IndexManager>,
    parent_columns: &[usize],
    buffer_pool: &BufferPool,
    key: &crate::storage::page_format::Key,
    probe: &[Value],
) -> Result<bool> {
    let schema: Vec<crate::storage::page_format::ColumnType> =
        parent.columns.iter().map(|(_, ct)| ct.clone()).collect();
    for row_id in index.search_all(key.as_bytes()).await? {
        let Some(values) =
            super::insert::read_visible_row_values(buffer_pool, row_id, &schema, &parent.defaults)
                .await?
        else {
            return Ok(true);
        };
        let stored: Vec<Value> = parent_columns.iter().map(|&i| values[i].clone()).collect();
        if crate::executor::key_columns_match(&stored, probe) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// 违反值渲染（`render_check_violation_values` 同型）：FK 列逐列
/// `name = value`（Value Display 原样渲染），逗号连接。
fn render_fk_violation_values(
    table_meta: &TableMeta,
    fk_columns: &[usize],
    row: &[Value],
) -> String {
    fk_columns
        .iter()
        .enumerate()
        .map(|(_i, &idx)| {
            let name = table_meta
                .columns
                .get(idx)
                .map(|(name, _)| name.clone())
                .unwrap_or_else(|| format!("<col {idx}>"));
            let value = row.get(idx).map(Value::to_string).unwrap_or_default();
            format!("{name} = {value}")
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// pipeline 计划臂共用的构造期父 meta 解析（每语句一次；plan 节点不带
/// storage 对象）。子表无 FK 声明 → 空清单零开销直通；父表取不到在依赖
/// 拒绝（T7）交付后为不可达防御态 → Internal 点名（不静默放行）。
pub(crate) async fn resolve_fk_parents(
    table_manager: &Arc<TableManager>,
    table_meta: &TableMeta,
) -> Result<Vec<Arc<TableMeta>>> {
    let mut parents = Vec::with_capacity(table_meta.foreign_keys.len());
    for fk in &table_meta.foreign_keys {
        let parent = table_manager.get_table(&fk.parent_table).await.map_err(|e| {
            StorageError::Internal(format!(
                "table '{}': foreign key '{}' parent '{}' unavailable: {e}",
                table_meta.name, fk.name, fk.parent_table
            ))
        })?;
        parents.push(parent);
    }
    Ok(parents)
}

// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// 父侧：引用检查与处置（D7/D9）
// ---------------------------------------------------------------------------

/// 父突变类别——DELETE 臂（受影响值 = 被删行的被引用列旧值，处置 = 子行
/// 级联删除或置 NULL）与 UPDATE 改键臂（处置 = 子 FK 列同步改新值或置
/// NULL）。检查段的 RESTRICT 裁决面随类别取 `on_delete` / `on_update`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ParentMutationKind {
    Delete,
    UpdateKey,
}

/// 一条引用子行：`RowId`（键控行经子表 PK 索引定位；无键行为 `None`）+
/// 全宽行值。
#[derive(Debug, Clone)]
pub(crate) struct ReferencingRow {
    pub row_id: Option<RowId>,
    pub values: Vec<Value>,
}

/// 一个消费 FK 的引用行集合。UPDATE 改键臂附带「旧键 → 被引用列新值」
/// 映射（CASCADE 同步改子值的取值来源；键为旧值统一派生键字节）。
pub(crate) struct ConsumerReferences {
    pub child: Arc<TableMeta>,
    pub fk: crate::storage::data::ForeignKeyMeta,
    pub rows: Vec<ReferencingRow>,
    pub replacements: HashMap<Vec<u8>, Vec<Value>>,
}

/// 级联波次条目——一条已被删除（顶层或级联）的行，对其消费者重入同一
/// 检查/处置机制。
struct CascadeItem {
    table: Arc<TableMeta>,
    row: ReferencingRow,
}

/// 父突变语句的引用检查段（先于本语句任何写）：物化受影响父行的被引用
/// 列值集合 → 反查消费 FK → 对每张子表 × 每条指向本表的 FK 做**一趟**语句
/// 快照扫描（DataScanExecutor，不设 `scan_cap`——截断即漏处置行，正确性
/// 不可妥协）→ 按 FK 列位统一派生入口派生键做集合成员比对（NULL 豁免，
/// A3）得引用行集合。RESTRICT / NO ACTION（含默认）引用行集合非空 →
/// `ForeignKeyViolation` 23503 点名（父表 + 约束名 + 被引用值）零副作用。
///
/// `affected_rows` = 受影响父行全宽旧值；`replacement_rows` = UPDATE 改键
/// 臂的同行全宽新值（与 `affected_rows` 等长对齐；DELETE 臂 `None`）。
/// 返回非空引用行集合交处置段（`dispose_references`）。
pub(crate) async fn check_parent_mutation(
    parent: &Arc<TableMeta>,
    consumers: &[(Arc<TableMeta>, crate::storage::data::ForeignKeyMeta)],
    kind: ParentMutationKind,
    buffer_pool: &Arc<BufferPool>,
    tx_manager: &Arc<TransactionManager>,
    affected_rows: &[Vec<Value>],
    replacement_rows: Option<&[Vec<Value>]>,
) -> Result<Vec<ConsumerReferences>> {
    let mut out = Vec::with_capacity(consumers.len());
    for (child, fk) in consumers {
        // 受影响键集合（旧值投影）与 UPDATE 臂的「旧键 → 新值」映射。NULL
        // 父值不进集合（无键行不可被非 NULL 子值引用——A3 豁免的镜像）。
        let parent_types: Vec<crate::storage::page_format::ColumnType> = fk
            .parent_columns
            .iter()
            .map(|&i| parent.columns[i].1.clone())
            .collect();
        let mut affected_keys: HashSet<Vec<u8>> = HashSet::new();
        let mut replacements: HashMap<Vec<u8>, Vec<Value>> = HashMap::new();
        for (row_index, row) in affected_rows.iter().enumerate() {
            let values: Vec<Value> = fk.parent_columns.iter().map(|&i| row[i].clone()).collect();
            if values.iter().any(Value::is_null) {
                continue;
            }
            let Some(key) = Value::derive_index_key(&parent_types, &values) else {
                continue;
            };
            // UPDATE 改键臂（replacement_rows 在场）：仅该 FK 被引用列投影
            // **值变化**的行进入受影响集合（D9 改键判定——投影未变化时旧
            // 值仍在父表，引用它的子行不受处置，RESTRICT 不因此拒绝）。
            let mut entry_affected = true;
            if let Some(news) = replacement_rows {
                let new_values: Vec<Value> = fk
                    .parent_columns
                    .iter()
                    .map(|&i| news[row_index][i].clone())
                    .collect();
                if new_values == values {
                    entry_affected = false;
                } else {
                    replacements.insert(key.as_bytes().to_vec(), new_values);
                }
            }
            if entry_affected {
                affected_keys.insert(key.as_bytes().to_vec());
            }
        }
        if affected_keys.is_empty() {
            continue;
        }
        // 一趟语句快照扫描子表（本事务自身未提交写可见——AddCheck 存量行
        // 校验先例同型；窄化在途 `ensure_readable` 明确拒绝），逐行按 FK 列
        // 位派生键做集合成员比对。
        let child_types: Vec<crate::storage::page_format::ColumnType> = fk
            .columns
            .iter()
            .map(|&i| child.columns[i].1.clone())
            .collect();
        let mut scan = DataScanExecutor::new(
            child.clone(),
            buffer_pool.clone(),
            None,
            None,
            None,
            Some(tx_manager.clone()),
        );
        let mut rows = Vec::new();
        while let Some(item) = scan.next().await? {
            let crate::executor::ExecResult::Row(values) = item else {
                continue;
            };
            let probe: Vec<Value> = fk.columns.iter().map(|&i| values[i].clone()).collect();
            if probe.iter().any(Value::is_null) {
                continue;
            }
            let Some(key) = Value::derive_index_key(&child_types, &probe) else {
                continue;
            };
            if affected_keys.contains(key.as_bytes()) {
                let row_id = locate_child_row_id(child, buffer_pool, &values).await?;
                if row_id == LocateOutcome::DeletedThisStatement {
                    continue;
                }
                rows.push(ReferencingRow {
                    row_id: match row_id {
                        LocateOutcome::Found(rid) => Some(rid),
                        LocateOutcome::Keyless => None,
                        LocateOutcome::DeletedThisStatement => unreachable!(),
                    },
                    values,
                });
            }
        }
        // RESTRICT / NO ACTION（含默认）：引用行集合非空 → 点名拒绝
        //（检查段先于任何写，零副作用）。DELETE 臂按 on_delete 裁决，
        // UPDATE 改键臂按 on_update 裁决。
        let action = match kind {
            ParentMutationKind::Delete => fk.on_delete,
            ParentMutationKind::UpdateKey => fk.on_update,
        };
        let restricts = matches!(
            action,
            crate::storage::catalog::StoredReferentialAction::Restrict
                | crate::storage::catalog::StoredReferentialAction::NoAction
        );
        if restricts && !rows.is_empty() {
            let detail = render_parent_violation_values(parent, &fk.parent_columns, affected_rows);
            return Err(StorageError::ForeignKeyViolation {
                table: parent.name.clone(),
                constraint: fk.name.clone(),
                detail,
            });
        }
        if !rows.is_empty() {
            out.push(ConsumerReferences {
                child: child.clone(),
                fk: fk.clone(),
                rows,
                replacements,
            });
        }
    }
    Ok(out)
}

/// 父突变语句的处置段（检查段全部通过后执行；DELETE 臂在父行删除写之后
/// 调用，UPDATE 改键臂在父行改键写之后调用——CASCADE 子行改值走 D8 门，
/// 新值须在父索引可见后方可过闸）。
///
/// 处置逐条按各子表 FK 的声明：CASCADE——DELETE 臂复用 `DeleteExecutor`
/// 既有单行删除序（墓碑、版本登记、链指针、PK/唯一/二级条目清理、WAL，
/// 不复制第二套清理序），被删子行按同一检查/处置机制递归推进（波次
/// worklist；`processed` RowId 去重集合终止自引用/循环——A6）；UPDATE 臂
/// 把子行 FK 值同步改为父行新值（子行更新走 UPDATE 单行写路径语义与 D8
/// 门）。SET NULL——两臂同形，把子行 FK 列置 NULL（UPDATE 单行写路径：
/// 快照求值、NOT NULL 门、rekey、CHECK 门全走既有序；子列 NOT NULL →
/// 既有 `NullConstraintViolation` → 整语句回滚，S13）。RESTRICT /
/// NO ACTION 在检查段已拒绝，处置段不可达（防御臂 Internal 点名）。
///
/// 无键引用行（子表隐式首列非 INT 主键或 NULL 主键值——引擎既有「无键行
/// 不入索引、不可被 DML 寻址」语义）需要处置时 Internal 点名整语句回滚，
/// 不静默跳过（跳过即悬空引用）。
pub(crate) async fn dispose_parent_mutation(
    table_manager: &Arc<TableManager>,
    buffer_pool: &Arc<BufferPool>,
    tx_manager: &Arc<TransactionManager>,
    wal_buffer: Option<&Arc<WALBuffer>>,
    tx_id: u64,
    kind: ParentMutationKind,
    references: Vec<ConsumerReferences>,
    processed: &mut HashSet<(String, RowId)>,
) -> Result<()> {
    // 语句级每张不同表只反查一次消费者（`referencing_foreign_keys` 单次
    // 枚举的波次递归共用缓存）。
    let mut consumer_cache: HashMap<
        String,
        Vec<(Arc<TableMeta>, crate::storage::data::ForeignKeyMeta)>,
    > = HashMap::new();
    let mut cascade_wave: Vec<CascadeItem> = Vec::new();
    dispose_references(
        table_manager,
        buffer_pool,
        tx_manager,
        wal_buffer,
        tx_id,
        kind,
        references,
        &mut cascade_wave,
    )
    .await?;
    // 波次推进：被级联删除的子行作为「被删父行」对其消费者重入同一机制
    //（DELETE 形态——级联只产删除，UPDATE 改键处置不产生新波）。波内按表
    // 分组批量检查（每表 × 每 FK 一趟扫描，保持 D6 的反扫描纪律）。
    while !cascade_wave.is_empty() {
        let wave = std::mem::take(&mut cascade_wave);
        let mut by_table: HashMap<String, (Arc<TableMeta>, Vec<Vec<Value>>)> = HashMap::new();
        for item in wave {
            let CascadeItem { table, row } = item;
            let Some(row_id) = row.row_id else {
                return Err(StorageError::Internal(
                    "foreign key cascade reached a keyless row".to_string(),
                ));
            };
            if !processed.insert((table.name.clone(), row_id)) {
                continue;
            }
            let entry = by_table
                .entry(table.name.clone())
                .or_insert_with(|| (table.clone(), Vec::new()));
            entry.1.push(row.values);
        }
        for (table_name, (table, rows)) in by_table {
            let consumers = load_consumers(table_manager, &mut consumer_cache, &table_name).await;
            if consumers.is_empty() {
                continue;
            }
            let references = check_parent_mutation(
                &table,
                &consumers,
                ParentMutationKind::Delete,
                buffer_pool,
                tx_manager,
                &rows,
                None,
            )
            .await?;
            dispose_references(
                table_manager,
                buffer_pool,
                tx_manager,
                wal_buffer,
                tx_id,
                ParentMutationKind::Delete,
                references,
                &mut cascade_wave,
            )
            .await?;
        }
    }
    Ok(())
}

/// 对一组消费 FK 引用集合执行处置（语句顶层或一个级联波）。
#[allow(clippy::too_many_arguments)]
async fn dispose_references(
    table_manager: &Arc<TableManager>,
    buffer_pool: &Arc<BufferPool>,
    tx_manager: &Arc<TransactionManager>,
    wal_buffer: Option<&Arc<WALBuffer>>,
    tx_id: u64,
    kind: ParentMutationKind,
    references: Vec<ConsumerReferences>,
    cascade_wave: &mut Vec<CascadeItem>,
) -> Result<()> {
    for reference in references {
        let ConsumerReferences {
            child,
            fk,
            rows,
            replacements,
        } = reference;
        match kind {
            ParentMutationKind::Delete => match fk.on_delete {
                crate::storage::catalog::StoredReferentialAction::Restrict
                | crate::storage::catalog::StoredReferentialAction::NoAction => {
                    // 检查段已裁决（顶层拒绝 / 级联波拒绝）；不可达防御臂。
                    return Err(StorageError::Internal(format!(
                        "foreign key '{}' restrict disposition reached the dispose phase",
                        fk.name
                    )));
                }
                crate::storage::catalog::StoredReferentialAction::Cascade => {
                    for row in rows {
                        let row_id = require_row_id(&child, &row)?;
                        // RowId 去重由波次循环的 `processed.insert` 承担
                        //（此处登记会让本行入波后被波次守卫跳过——处置重复
                        // 与循环终止都由波次侧单点裁决）。
                        delete_child_row(
                            &child,
                            row_id,
                            &row.values,
                            buffer_pool,
                            tx_manager,
                            wal_buffer,
                            tx_id,
                        )
                        .await?;
                        cascade_wave.push(CascadeItem {
                            table: child.clone(),
                            row,
                        });
                    }
                }
                crate::storage::catalog::StoredReferentialAction::SetNull => {
                    for row in rows {
                        let row_id = require_row_id(&child, &row)?;
                        let nulls = vec![Value::Null; fk.columns.len()];
                        update_child_row(
                            table_manager,
                            &child,
                            &fk,
                            row_id,
                            &nulls,
                            buffer_pool,
                            tx_manager,
                            wal_buffer,
                            tx_id,
                        )
                        .await?;
                    }
                }
            },
            ParentMutationKind::UpdateKey => match fk.on_update {
                crate::storage::catalog::StoredReferentialAction::Restrict
                | crate::storage::catalog::StoredReferentialAction::NoAction => {
                    return Err(StorageError::Internal(format!(
                        "foreign key '{}' restrict disposition reached the dispose phase",
                        fk.name
                    )));
                }
                crate::storage::catalog::StoredReferentialAction::Cascade => {
                    for row in rows {
                        let row_id = require_row_id(&child, &row)?;
                        // 子行 FK 值（= 旧父值）派生键查映射取父行新值；
                        // 映射缺席属内部一致性破坏（检查段刚物化的集合）。
                        let child_types: Vec<crate::storage::page_format::ColumnType> = fk
                            .columns
                            .iter()
                            .map(|&i| child.columns[i].1.clone())
                            .collect();
                        let old_values: Vec<Value> =
                            fk.columns.iter().map(|&i| row.values[i].clone()).collect();
                        let new_values = Value::derive_index_key(&child_types, &old_values)
                            .and_then(|key| replacements.get(key.as_bytes()))
                            .cloned()
                            .ok_or_else(|| {
                                StorageError::Internal(format!(
                                    "foreign key '{}' cascade map missed a referencing row",
                                    fk.name
                                ))
                            })?;
                        update_child_row(
                            table_manager,
                            &child,
                            &fk,
                            row_id,
                            &new_values,
                            buffer_pool,
                            tx_manager,
                            wal_buffer,
                            tx_id,
                        )
                        .await?;
                    }
                }
                crate::storage::catalog::StoredReferentialAction::SetNull => {
                    for row in rows {
                        let row_id = require_row_id(&child, &row)?;
                        let nulls = vec![Value::Null; fk.columns.len()];
                        update_child_row(
                            table_manager,
                            &child,
                            &fk,
                            row_id,
                            &nulls,
                            buffer_pool,
                            tx_manager,
                            wal_buffer,
                            tx_id,
                        )
                        .await?;
                    }
                }
            },
        }
    }
    Ok(())
}

/// 按父表名反查全部消费 FK（语句级每表一次：缓存未命中才枚举——
/// `TableManager::referencing_foreign_keys` 单次读锁扫描）。
async fn load_consumers(
    table_manager: &Arc<TableManager>,
    cache: &mut HashMap<
        String,
        Vec<(Arc<TableMeta>, crate::storage::data::ForeignKeyMeta)>,
    >,
    parent_table: &str,
) -> Vec<(Arc<TableMeta>, crate::storage::data::ForeignKeyMeta)> {
    if let Some(cached) = cache.get(parent_table) {
        return cached.clone();
    }
    let consumers = table_manager.referencing_foreign_keys(parent_table).await;
    cache.insert(parent_table.to_string(), consumers.clone());
    consumers
}

/// 无键引用行点名（见 `dispose_parent_mutation` 文档——不静默跳过）。
fn require_row_id(child: &TableMeta, row: &ReferencingRow) -> Result<RowId> {
    row.row_id.ok_or_else(|| {
        StorageError::Internal(format!(
            "table '{}': referencing row has no primary key index entry (keyless rows cannot be cascade-disposed)",
            child.name
        ))
    })
}

/// 引用行定位结局。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LocateOutcome {
    /// 键控行：PK 条目在位并经键位值核验。
    Found(RowId),
    /// 无键行（NULL/非 INT 隐式首列主键——不入索引，引擎既有语义）。
    Keyless,
    /// 键控行但其 PK 条目已不在位——本语句先前处置已删除该行（波次重查
    /// 经语句快照看到自身未提交墓碑的前驱版本）。处置已由该行自己的删除
    /// 波次触发，跳过不重复处置。
    DeletedThisStatement,
}

/// 键控引用行的 RowId 定位（子表 PK 索引 search_all + 回表键位值核验——
/// 哈希派生键下值比对才是身份裁决，删除定位纪律同源）。
async fn locate_child_row_id(
    child: &Arc<TableMeta>,
    buffer_pool: &Arc<BufferPool>,
    values: &[Value],
) -> Result<LocateOutcome> {
    let Some(key) = super::insert::derive_pk_key_legacy(child, &values[child.pk_index]) else {
        return Ok(LocateOutcome::Keyless);
    };
    let schema: Vec<crate::storage::page_format::ColumnType> =
        child.columns.iter().map(|(_, ct)| ct.clone()).collect();
    for row_id in child.index_manager.search_all(key.as_bytes()).await? {
        let Some(stored) = super::insert::read_visible_row_values(
            buffer_pool,
            row_id,
            &schema,
            &child.defaults,
        )
        .await?
        else {
            continue;
        };
        if super::insert::pk_value_matches(&stored[child.pk_index], &values[child.pk_index]) {
            return Ok(LocateOutcome::Found(row_id));
        }
    }
    Ok(LocateOutcome::DeletedThisStatement)
}

/// 子行级联删除——复用 `DeleteExecutor::delete_row_at` 既有单行删除序
/// （墓碑、版本登记、链指针、PK/唯一/二级条目清理、WAL）。无键行不达
/// （`require_row_id` 前置点名）。
async fn delete_child_row(
    child: &Arc<TableMeta>,
    row_id: RowId,
    values: &[Value],
    buffer_pool: &Arc<BufferPool>,
    tx_manager: &Arc<TransactionManager>,
    wal_buffer: Option<&Arc<WALBuffer>>,
    tx_id: u64,
) -> Result<()> {
    let key = super::insert::derive_pk_key_legacy(child, &values[child.pk_index]);
    let mut deleter = DeleteExecutor::new(
        child.clone(),
        buffer_pool.clone(),
        tx_manager.clone(),
        None,
        tx_id,
        wal_buffer.cloned(),
    );
    deleter
        .delete_row_at(key.as_ref().map(|key| key.as_bytes()), Some(row_id))
        .await?;
    Ok(())
}

/// 子行单行更新（SET NULL / CASCADE 改值）——走 `UpdateExecutor` 单行写
/// 路径语义（快照求值、NOT NULL 门、rekey/索引维护、CHECK 门、D8 FK 门
/// ——子行自己的 FK 门随构造期父 meta 解析照常生效）。按 rid 直接定位
///（引用行由语句快照扫描发现；PK 键由行值派生，无键行走无键维护分支）。
#[allow(clippy::too_many_arguments)]
async fn update_child_row(
    table_manager: &Arc<TableManager>,
    child: &Arc<TableMeta>,
    fk: &crate::storage::data::ForeignKeyMeta,
    row_id: RowId,
    new_fk_values: &[Value],
    buffer_pool: &Arc<BufferPool>,
    tx_manager: &Arc<TransactionManager>,
    wal_buffer: Option<&Arc<WALBuffer>>,
    tx_id: u64,
) -> Result<()> {
    let assignments: Vec<crate::executor::UpdateAssignment> = fk
        .columns
        .iter()
        .zip(new_fk_values.iter())
        .map(|(&idx, value)| crate::executor::UpdateAssignment {
            column: child.columns[idx].0.clone(),
            value: crate::executor::UpdateValue::Literal(value.clone()),
        })
        .collect();
    let fk_parents = resolve_fk_parents(table_manager, child).await?;
    let mut updater = UpdateExecutor::new(
        child.clone(),
        buffer_pool.clone(),
        tx_manager.clone(),
        None,
        assignments,
        tx_id,
        wal_buffer.cloned(),
    )
    .with_foreign_key_parents(fk_parents);
    updater.update_row_at_by_rid(row_id).await?;
    Ok(())
}

/// 父侧 RESTRICT 违反值渲染（D7 step 4：点名约束、父表与引用值——被引用
/// 列逐列 `name = value`，逗号连接，多受影响行取序首行）。
fn render_parent_violation_values(
    parent: &TableMeta,
    parent_columns: &[usize],
    affected_rows: &[Vec<Value>],
) -> String {
    let row = affected_rows.first();
    parent_columns
        .iter()
        .map(|&idx| {
            let name = parent
                .columns
                .get(idx)
                .map(|(name, _)| name.clone())
                .unwrap_or_else(|| format!("<col {idx}>"));
            let value = row
                .and_then(|values| values.get(idx))
                .map(Value::to_string)
                .unwrap_or_default();
            format!("{name} = {value}")
        })
        .collect::<Vec<_>>()
        .join(", ")
}
