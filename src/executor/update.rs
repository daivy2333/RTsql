//! Update executor - MVCC-aware row update

use super::insert::InsertExecutor;
use crate::executor::{CompiledCheck, ExecResult, Executor, UpdateAssignment, UpdateValue, Value};
use crate::storage::page_format::{
    compute_tuple_size, deserialize_row, serialize_tuple, ColumnType,
};
use crate::storage::{
    read_tuple_from_data_page, write_tuple_to_data_page, BufferPool, PageId, Result, RowId,
    StorageError, TableMeta,
};
use crate::transaction::{TransactionManager, VersionHeader};
use crate::wal::{WALBuffer, WalRecord};
use std::sync::Arc;

/// MS16 Iteration 000 (design D3): 键位越界值的类型名（`KeyTypeMismatch`
/// 错误文案用；调用点已保证值非 Int/Null，Int/Null 臂仅为穷尽性）。
/// MS24 Iteration 000 (D3)：一般写入类型门的实际类型名复用同一命名。
fn key_value_type_name(v: &Value) -> &'static str {
    match v {
        Value::Int(_) => "Int",
        Value::String(_) => "String",
        Value::Null => "Null",
        Value::Float(_) => "Float",
        Value::Bool(_) => "Bool",
        Value::Date(_) => "Date",
        Value::Timestamp(_) => "Timestamp",
        Value::Decimal(_) => "Decimal",
        Value::Blob(_) => "Blob",
    }
}

/// MS24 Iteration 000 (D3): 列声明类型的点名名（`ColumnTypeMismatch` 期望
/// 类型文案用，与 `KeyTypeMismatch` 的 `INT` 大写形态一致）。
fn column_type_name(ct: &ColumnType) -> &'static str {
    match ct {
        ColumnType::Int => "INT",
        ColumnType::String(_) => "STRING",
        ColumnType::Float => "FLOAT",
        ColumnType::Bool => "BOOL",
        ColumnType::Date => "DATE",
        ColumnType::Timestamp => "TIMESTAMP",
        ColumnType::Decimal { .. } => "DECIMAL",
        ColumnType::Blob => "BLOB",
    }
}

pub struct UpdateExecutor {
    table_meta: Arc<TableMeta>,
    buffer_pool: Arc<BufferPool>,
    tx_manager: Arc<TransactionManager>,
    /// 定位键；`None` ＝ 无 WHERE 全表形态（change 2026-10-04-external-review-gaps
    /// T6——`scan_all` 枚举 + 逐行复用既有单行逻辑）
    key: Option<Vec<u8>>,
    /// MS66（T15/D4）：键位等值探测值。`Some` 时定位走 `search_all` 全候选 +
    /// 回表按键位值核验，只作用值匹配行；`None` ＝ 直呼构造的旧形态（首候选
    /// 定位，行为不变）。
    pk_probe: Option<Value>,
    /// 赋值清单（change 2026-10-03-practical-core-gaps T9：多列化——语句序，
    /// 字面量臂与表达式臂按同一旧行快照消费）
    assignments: Vec<UpdateAssignment>,
    tx_id: u64,
    schema: Vec<ColumnType>,
    executed: bool,
    wal_buffer: Option<Arc<WALBuffer>>,
    /// MS63（D7）：目标表 CHECK 约束编译产物。空清单（无 CHECK 表/直呼
    /// 构造）求值门零开销直通，行为不变。
    checks: Vec<CompiledCheck>,
}

impl UpdateExecutor {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        table_meta: Arc<TableMeta>,
        buffer_pool: Arc<BufferPool>,
        tx_manager: Arc<TransactionManager>,
        key: Option<Vec<u8>>,
        assignments: Vec<UpdateAssignment>,
        tx_id: u64,
        wal_buffer: Option<Arc<WALBuffer>>,
    ) -> Self {
        let schema: Vec<ColumnType> = table_meta
            .columns
            .iter()
            .map(|(_, ct)| ct.clone())
            .collect();
        Self {
            table_meta,
            buffer_pool,
            tx_manager,
            key,
            pk_probe: None,
            assignments,
            tx_id,
            schema,
            executed: false,
            wal_buffer,
            checks: Vec::new(),
        }
    }

    /// MS66（T15/D4）：装配键位等值探测值（pipeline 计划臂从
    /// `UpdateNode.pk_probe` 注入；直呼构造缺省 `None`，行为不变）。
    pub fn with_pk_probe(mut self, probe: Option<Value>) -> Self {
        self.pk_probe = probe;
        self
    }

    /// MS63（D7）：装配目标表 CHECK 约束编译产物（pipeline 计划臂调用；
    /// 既有构造点缺省空清单，行为不变）。
    pub fn with_checks(mut self, checks: Vec<CompiledCheck>) -> Self {
        self.checks = checks;
        self
    }
}

#[async_trait::async_trait]
impl Executor for UpdateExecutor {
    async fn next(&mut self) -> Result<Option<ExecResult>> {
        if self.executed {
            return Ok(None);
        }

        self.executed = true;

        // change 2026-10-04-external-review-gaps T6：单行形态（Some）走定位
        // 路径（MS66 T15：探测值在位时定位核验只作用值匹配行）；全表形态
        // （None）以 `scan_all()` 枚举**语句开始时点**的全部索引条目（与单行
        // 同源的可见性快照），按**条目自身 rid** 逐行应用——不按键重查（碰撞
        // 键的第二个条目按键重查会重复定位首候选行，同行重复处理、他行漏处
        // 理），行数汇总为 affected_rows。语句中途失败沿 DML 根事务包裹整体
        // 回滚。
        match self.key.take() {
            Some(key) => {
                let probe = self.pk_probe.take();
                let affected = self.update_row(&key, probe.as_ref()).await?;
                Ok(Some(ExecResult::AffectedRows(affected)))
            }
            None => {
                let entries = self.table_meta.index_manager.scan_all().await?;
                let mut affected = 0u64;
                for (key, rid) in entries {
                    affected += self.update_row_at(&key, rid, true).await?;
                }
                Ok(Some(ExecResult::AffectedRows(affected)))
            }
        }
    }
}

impl UpdateExecutor {
    /// 单行定位（MS66 T15）：探测值在位——`search_all` 全候选 + 回表按键位
    /// 值核验（`pk_value_matches`），只接受值匹配行，无匹配维持 `KeyNotFound`
    /// （既有定位未命中错误面）；探测值缺席——既有 `search` 首候选定位逐字节
    /// （直呼构造行为不变）。
    async fn update_row(&mut self, key: &[u8], probe: Option<&Value>) -> Result<u64> {
        let old_row_id = match probe {
            Some(probe) => {
                let mut located = None;
                for row_id in self.table_meta.index_manager.search_all(key).await? {
                    let Some(values) = super::insert::read_visible_row_values(
                        &self.buffer_pool,
                        row_id,
                        &self.schema,
                        &self.table_meta.defaults,
                    )
                    .await?
                    else {
                        continue; // 墓碑 / 不可读槽
                    };
                    let Some(stored) = values.get(self.table_meta.pk_index) else {
                        continue;
                    };
                    if super::insert::pk_value_matches(stored, probe) {
                        located = Some(row_id);
                        break;
                    }
                }
                located.ok_or(StorageError::KeyNotFound)?
            }
            None => match self.table_meta.index_manager.search(key).await? {
                Some(id) => id,
                None => return Err(StorageError::KeyNotFound),
            },
        };
        // 定位核验在位时条目维护按核验后的行身份执行（`delete_exact` 精确
        // 删本行条目，歧义 `update`/`delete` 原语在共享派生键下可能作用他行）。
        self.update_row_at(key, old_row_id, probe.is_some()).await
    }

    /// MS66（T15）：PK 条目维护单点——`exact`（定位核验在位 / 全表枚举自身
    /// rid）走 `delete_exact_rebalancing(key, old_row_id)`（MS66 rework D12：
    /// 重平衡变体，欠载叶恢复合并释放）+ `insert(new_key, new_row_id)`，
    /// 只作用本行条目；直呼构造旧形态保持既有歧义原语逐字节：同键 `update`
    /// 换指、异键 `delete` + `insert`（delete 先于 insert 的反向映射次序约束
    /// 不变）。
    async fn reindex_pk_entry(
        &self,
        key: &[u8],
        old_row_id: RowId,
        new_key: &[u8],
        new_row_id: RowId,
        exact: bool,
    ) -> Result<()> {
        if exact {
            self.table_meta
                .index_manager
                .delete_exact_rebalancing(key, old_row_id)
                .await?;
            self.table_meta
                .index_manager
                .insert(new_key, new_row_id)
                .await?;
        } else if new_key == key {
            self.table_meta
                .index_manager
                .update(key, new_row_id)
                .await?;
        } else {
            self.table_meta.index_manager.delete(key).await?;
            self.table_meta
                .index_manager
                .insert(new_key, new_row_id)
                .await?;
        }
        Ok(())
    }

    /// 既有单行更新路径逐字节承载（T6 提取共享——禁止复制门序）：旧行快照
    /// 求值、per 赋值门序、版本写与唯一/二级索引维护、键位分支。成功恒影响
    /// 1 行。MS66（T15）：`exact` 为真时 PK 条目维护按本行 rid 精确执行——
    /// 全表形态按枚举条目自身 rid 处理，每行恰一次；诚实输入（键值一一对应）
    /// 下精确维护与歧义原语的终态条目一致，受影响行数与错误面不变。
    async fn update_row_at(&mut self, key: &[u8], old_row_id: RowId, exact: bool) -> Result<u64> {

        // Step 2 (T9 前移): Read old tuple from data page (M20 closure form,
        // .to_vec() for WAL ownership)。表达式右值对旧行快照求值的输入——
        // 读取前移到求值之前；既有门序的相对顺序（NOT NULL → 键列门 →
        // coerce → 唯一碰撞预检 → 类型门）逐字节保持。
        // MS21 Iter003 (T3-a/D9): width-aware read-back + DEFAULT overlay —
        // ADD COLUMN 前的窄行读回全宽后自愈（写新版本恒全宽）。
        //
        // change 2026-10-24-open-defect-batch-storage-ddl-legacy-evidence
        // Iteration 003（design D7 / ISS25）：在途窄化的表被读 ⇒ **明确拒绝**
        // ——DML 的旧行读取不得按位置解码出错位的值。
        self.table_meta.narrowing.ensure_readable()?;
        let (_version_header, old_tuple_bytes) =
            read_tuple_from_data_page(&self.buffer_pool, old_row_id, |vh, bytes| {
                Ok((vh, bytes.to_vec()))
            })
            .await?;
        let mut values =
            deserialize_row(&old_tuple_bytes, &self.schema, &self.table_meta.defaults)?;

        // Step 3 (T9): 解析赋值列位并求值全部右值（语句序，同一旧行快照——
        // S14 标准 SQL 语义）。字面量臂直取；表达式臂逐行求值（求值错误
        // 沿 ProjectionExecutor 同款 `ExecutionError` 映射）。
        let mut resolved: Vec<(usize, Value)> = Vec::with_capacity(self.assignments.len());
        for assignment in &self.assignments {
            let col_idx = self
                .table_meta
                .columns
                .iter()
                .position(|(name, _)| name == &assignment.column)
                .ok_or_else(|| StorageError::ColumnNotFound(assignment.column.clone()))?;
            let raw = match &assignment.value {
                UpdateValue::Literal(v) => v.clone(),
                UpdateValue::Expression(e) => e.evaluate(&values).map_err(|err| {
                    StorageError::ExecutionError(format!("Expression evaluation error: {err}"))
                })?,
            };
            resolved.push((col_idx, raw));
        }

        // Step 4 (T9): per-assignment 门序（语句序）——NOT NULL → coerce
        // （日期族/DECIMAL/BLOB/FLOAT 键位升格，键位门按对齐后值裁决）→
        // 键列类型门（含 rekey 碰撞预检）。既有单列门序与错误面文本承载；
        // INT 主键的 coerce 为恒等、门序可观察行为不变（MS66 注：键位门从
        // coerce 前移到 coerce 后，是统一派生按声明类型裁决值变体的前提）；
        // 任何写入前（预检类失败零副作用）。
        for (col_idx, raw) in resolved.iter_mut() {
            let column_name = self.table_meta.columns[*col_idx].0.clone();

            // MS23-T02: SET 目标列为 NOT NULL 时拒绝置 NULL——先于 coerce 与
            // 键列门；表达式臂对求值结果强制。
            if matches!(*raw, Value::Null) && self.table_meta.not_null[*col_idx] {
                return Err(StorageError::NullConstraintViolation {
                    column: column_name,
                });
            }

            // MS13 T4（决策 2）：SET 目标列为日期族时强制解析/拒绝（同族值/
            // Null 原样、String 强制解析、其余 InvalidDateTime）。MS66：先于
            // 键位门——键位门按 coerce 对齐后的值裁决。
            *raw = crate::executor::datetime::coerce_datetime_write(
                raw,
                &self.table_meta.columns[*col_idx].1,
            )?;
            *raw = super::value::coerce_decimal_blob_write(
                raw,
                &self.table_meta.columns[*col_idx].1,
                &self.table_meta.columns[*col_idx].0,
            )?;
            // MS24 Iteration 000 (1.3/D3)：FLOAT 列整数值无损升格（键位门
            // 按升格后值裁决；下方 assigned_cols 一般类型门的升格对已升格值
            // 恒等）。
            if matches!(self.table_meta.columns[*col_idx].1, ColumnType::Float) {
                if let Value::Int(n) = *raw {
                    *raw = Value::Float(n as f64);
                }
            }

            // MS66（D7/S9/R8）：SET 目标列为键列时按声明类型裁决——NULL 放行
            // （走既有 I037 删旧键分支）；值变体不符 KeyTypeMismatch（expected
            // = 声明类型名，INT 主键文案逐字节保持）；NaN 以 InvalidKeyValue
            // 点名。派生成功且新键与定位键字节不同时，任何写入之前 search_all
            // + 回表核验（MS16 Iteration 001 D4 的碰撞核验升级，拒绝零副作用）；
            // 同键字节相等走既有 update 路径，不做预检。
            //
            // A1/S17：隐式首列主键通道保持既有语义——Int 首列既有门逐字节，
            // 非 INT 首列无键行（重复合法），派生一律 `to_key`。
            if column_name == self.table_meta.pk_column {
                let declared = self.table_meta.columns[*col_idx].1.clone();
                let new_key = if self.table_meta.explicit_primary_key {
                    super::insert::gate_pk_value(&self.table_meta, &declared, raw)?
                } else {
                    if matches!(declared, ColumnType::Int)
                        && !matches!(*raw, Value::Int(_) | Value::Null)
                    {
                        return Err(StorageError::KeyTypeMismatch {
                            column: self.table_meta.pk_column.clone(),
                            expected: "INT".to_string(),
                            actual: key_value_type_name(raw).to_string(),
                        });
                    }
                    raw.to_key()
                };
                if let Some(new_key) = new_key {
                    if new_key.as_bytes() != key
                        && super::insert::pk_duplicate_exists(
                            &self.table_meta,
                            &self.buffer_pool,
                            &new_key,
                            raw,
                        )
                        .await?
                    {
                        return Err(StorageError::DuplicateKey);
                    }
                }
            }
        }

        // MS23 Iteration 001 (2.6/D7) + MS66 Iter002（D4）：赋值前旧行快照
        // ——唯一条目的旧键派生（与四分支维护）都从该全行快照按键列清单
        // 取值（Step 5 就地改写 `values`，快照即旧键唯一来源）。
        let old_row_snapshot: Vec<Value> = values.clone();

        // 二级索引旧键在赋值前派生。没有二级索引时不读行。
        let old_secondary_keys: Vec<Option<crate::storage::page_format::Key>> = self
            .table_meta
            .secondary_indexes
            .iter()
            .map(|sindex| sindex.derive_key(&self.schema, &values))
            .collect();

        // Step 5 (T9): 赋值落位（语句序；同列重复赋值后写胜出）。
        let mut assigned_cols: Vec<usize> = Vec::with_capacity(resolved.len());
        for (col_idx, raw) in resolved {
            values[col_idx] = raw;
            if !assigned_cols.contains(&col_idx) {
                assigned_cols.push(col_idx);
            }
        }

        // MS23 Iteration 001 (2.6/D7): UNIQUE 碰撞预检——改值分支（新值非
        // NULL 且异于旧值）以新键查专属索引，命中即 DuplicateKey。位于任何
        // 写入（Step 6 数据页/WAL/版本链/索引）之前，原行保持零副作用；
        // 旧值读取是本预检的输入，故校验点在 Step 2 之后（仍满足契约
        // 「任何写入前」）。同值分支不预检——条目在本行名下，search 会
        // 误报自碰撞。非 NULL 新值无 B-Tree 键（声明 INT 唯一列的运行时
        // 非 Int 值——2.4 INT 门只约束声明面，Plan Review F1）以
        // KeyTypeMismatch 点名拒绝，先于 Step 4-6 写入（修复前该形态
        // 写入损坏值后维护区 unwrap panic）。
        // MS23 Iteration 001 (2.6/D7) + MS66 Iter002（D4/D7/R8）：唯一条目
        // 碰撞预检——改值分支（新键非豁免且异于旧键）派生新键 + `search_all`
        // 全候选 + 回表核验，命中即 DuplicateKey。位于任何写入（Step 6 数据
        // 页/WAL/版本链/索引）之前，原行保持零副作用；同键分支不预检——条目
        // 在本行名下，search_all 会误报自碰撞。键位类型不符 `KeyTypeMismatch`
        // （expected = 声明类型，D7）、NaN `InvalidKeyValue`（R8）先于写入
        // 点名拒绝。
        for entry in self.table_meta.unique_indexes.iter() {
            let new_key =
                super::insert::gate_unique_values(&self.table_meta, &entry.columns, &values)?;
            let old_key = super::insert::derive_unique_key(
                &self.table_meta,
                &entry.columns,
                &old_row_snapshot,
            );
            match (old_key, new_key) {
                (Some(old_k), Some(new_k)) if old_k.as_bytes() == new_k.as_bytes() => {
                continue;
            }
                (_, None) => continue,
                (_, Some(new_k)) => {
                    let probe: Vec<Value> =
                        entry.columns.iter().map(|&i| values[i].clone()).collect();
                    if super::insert::unique_duplicate_exists(
                        &self.table_meta,
                        &self.buffer_pool,
                        entry,
                        &new_k,
                        &probe,
                    )
                    .await?
                    {
                return Err(StorageError::DuplicateKey);
            }
        }
            }
        }

        // MS24 Iteration 000 (1.3/D3)：SET 赋值列一般类型门——UNIQUE 碰撞
        // 预检之后、serialize 之前（既有 NOT NULL / PK 键位 / F1 守卫 /
        // 碰撞预检门先行，文本与优先级保持）。FLOAT 列整数值无损升格（就地
        // 改写赋值行，Step 7 键位维护派生自升格后值）；其余跨类型组合零副
        // 作用点名拒绝（原行保持）。T9：多列按语句序逐列消费同一门序。
        for &col_idx in &assigned_cols {
            match (&values[col_idx], &self.schema[col_idx]) {
                (Value::Int(n), ColumnType::Float) => {
                    let upgraded = Value::Float(*n as f64);
                    values[col_idx] = upgraded;
                }
                (Value::Null, _)
                | (Value::Int(_), ColumnType::Int)
                | (Value::String(_), ColumnType::String(_))
                | (Value::Float(_), ColumnType::Float)
                | (Value::Bool(_), ColumnType::Bool)
                | (Value::Date(_), ColumnType::Date)
                | (Value::Timestamp(_), ColumnType::Timestamp)
                | (Value::Decimal(_), ColumnType::Decimal { .. })
                | (Value::Blob(_), ColumnType::Blob) => {}
                (v, ct) => {
                    return Err(StorageError::ColumnTypeMismatch {
                        column: self.table_meta.columns[col_idx].0.clone(),
                        expected: column_type_name(ct).to_string(),
                        actual: key_value_type_name(v).to_string(),
                    });
                }
            }
        }

        // MS63（D7）：CHECK 求值门——此刻 `values` 即「赋值落位、coerce、
        // FLOAT 升格后」的类型完整全宽行（D7 求值输入合同），先于 serialize
        // 与任何写入。三态门与违反错误面复用 `InsertExecutor` 共享实现
        // （True/Unknown 通过、False → 点名 `CheckViolation`、Err → 求值失败
        // detail）；违反经既有 DML 事务臂回滚整语句（单行原行保持、全表形态
        // 含语句内先行已写行一并回滚，零副作用）。空清单零开销直通。
        InsertExecutor::evaluate_check_gate(
            &self.checks,
            &values,
            self.table_meta.name.as_str(),
            &self.table_meta.columns,
        )?;

        // Step 4: Serialize new tuple
        let size = compute_tuple_size(&values, &self.schema);
        let mut buf = vec![0u8; size];
        serialize_tuple(&values, &self.schema, &mut buf)?;

        // Step 5: Create new VersionHeader with next_version → old RowId
        let version_header = VersionHeader::new(self.tx_id, None).with_next_version(old_row_id);

        // Step 6: Write new tuple to data page
        let new_row_id =
            write_tuple_to_data_page(&self.buffer_pool, &self.table_meta, &version_header, &buf)
                .await?;

        // M21: Clear page visibility summary after UPDATE (new version page + old version page)
        let new_page_id = PageId(new_row_id.page_id as u64);
        self.buffer_pool.clear_all_visible(new_page_id);
        let old_page_id = PageId(old_row_id.page_id as u64);
        self.buffer_pool.clear_all_visible(old_page_id);

        // WAL: Update record only. BeginTxn/CommitTxn are written by
        // TransactionManager::begin()/commit() (the single source of truth).
        if let Some(wal) = &self.wal_buffer {
            wal.append(WalRecord::Update {
                tx_id: self.tx_id,
                table_name: self.table_meta.name.clone(),
                row_id: new_row_id,
                old_tuple: old_tuple_bytes.clone(),
                new_tuple: buf.clone(),
            })
            .await;
        }

        // Step 6.1: Record version in tx_versions (M10)
        self.tx_manager
            .record_version(self.tx_id, &self.table_meta.name, new_row_id)
            .await;

        // Step 7: Maintain the PK index (MS16 Iteration 001, design D4, three
        // branches; T9: 新键派生自落位后值数组——PK 列未被赋值时条目随行指向
        // 新版本，被赋值时按升格/coerce 后终值走三分支):
        // - non-key column: the entry stays under the old key (unchanged);
        // - key column set to a value with no B-Tree key (NULL / non-Int):
        //   delete the old entry so runtime state matches the recovery-side
        //   rebuild (keyless versions are never indexed) — I037, unchanged;
        // - key column set to the same key: update the entry in place
        //   (unchanged);
        // - key column rekeyed to a different keyable value: delete the old
        //   entry first, then insert the new key. delete() resolves the
        //   row_to_key reverse mapping via search, so updating the old entry
        //   first would make that delete clear the new row's mapping.
        let pk_col_idx = self
            .table_meta
            .columns
            .iter()
            .position(|(name, _)| name == &self.table_meta.pk_column);
        let pk_assigned = pk_col_idx.is_some_and(|idx| assigned_cols.contains(&idx));
        if !pk_assigned {
            // 条目随行指向新版本。MS66（T15）：定位核验在位（exact）——按
            // 本行 rid 精确维护（`delete_exact` + `insert`，共享派生键下他行
            // 条目不受扰）；直呼构造旧形态（`update` 快路径）逐字节保持。
            if exact {
                self.reindex_pk_entry(key, old_row_id, key, new_row_id, true)
                    .await?;
            } else {
                self.table_meta
                    .index_manager
                    .update(key, new_row_id)
                    .await?;
            }
        } else {
            // MS66（D1）：新键按统一派生入口派生（INT 主键字节不变，非 INT
            // 主键为哈希派生键；隐式首列主键通道保持 `to_key` 语义，A1/S17）。
            let new_key = super::insert::derive_pk_key_legacy(
                &self.table_meta,
                &values[pk_col_idx.unwrap()],
            );
            match new_key {
                // 键位置 NULL：删旧条目（无键版本不入索引，恢复重建两态一致
                // ——I037，unchanged）。
                None => {
                    if exact {
                        // MS66 rework（D12）：PK 通道走重平衡变体，欠载叶恢复
                        // 既有合并释放（T14-R3 第五调用点补齐）。
                        self.table_meta
                            .index_manager
                            .delete_exact_rebalancing(key, old_row_id)
                            .await?;
                    } else {
                        self.table_meta.index_manager.delete(key).await?;
                    }
                }
                Some(k) => {
                    // 同键换指 / rekey：exact 走精确维护；旧形态按既有歧义
                    // 原语逐字节（delete 先于 insert 的反向映射次序约束不变）。
                    self.reindex_pk_entry(key, old_row_id, k.as_bytes(), new_row_id, exact)
                        .await?;
                }
            }
        }

        // MS23 Iteration 001 (2.6/D7) + MS66 Iter002（D4）：唯一条目四分支
        // 维护（数据写入后，与 PK 维护同区）——按键列清单派生新旧键：
        // 1/2. 键值不变（逐列相等 → 派生键逐字节相等）：条目随行指向新版本
        //      （NULL 无条目自然跳过）；
        // 3.   键值变更为非 NULL 新键：delete 旧条目 + insert 新条目
        //      （delete 先于 insert——row_to_key 反向映射次序约束与 PK
        //      rekey 同型；碰撞与键控性已在写入前预检拒绝，新键此处必有
        //      键，if-let 为防御形态——Plan Review F1 修复移除 unwrap）；
        // 4.   新键豁免（任一键列 NULL）：删旧条目（NULL 不入索引，镜像
        //      I037 PK 分支）。
        for entry in self.table_meta.unique_indexes.iter() {
            let old_key = super::insert::derive_unique_key(
                &self.table_meta,
                &entry.columns,
                &old_row_snapshot,
            );
            let new_key =
                super::insert::derive_unique_key(&self.table_meta, &entry.columns, &values);
            let unchanged = matches!(
                (&old_key, &new_key),
                (Some(o), Some(n)) if o.as_bytes() == n.as_bytes()
            );
            if unchanged {
                if let Some(k) = new_key {
                    entry.index.update(k.as_bytes(), new_row_id).await?;
                }
            } else if new_key.is_none() {
                if let Some(k) = old_key {
                    entry.index.delete(k.as_bytes()).await?;
                }
            } else {
                if let Some(k) = old_key {
                    entry.index.delete(k.as_bytes()).await?;
                }
                if let Some(k) = new_key {
                    entry.index.insert(k.as_bytes(), new_row_id).await?;
                }
            }
        }

        // MS21 Iter002 (T2-d/D7)：二级索引条目维护——UPDATE 为该行写入新
        // 版本（新 rid），条目必须从 (旧键, 旧 rid) 迁移到 (新键, 新 rid)。
        // 写入一律 `delete_exact` + `insert`（D3：二级索引重复键并存，
        // `update`/`delete` 歧义原语禁用）。三支形态：
        // 1. 值不变：条目按同键换指新 rid；
        // 2. 置 NULL：删旧条目（NULL 不入索引）；
        // 3. 改值：删旧键旧条目、插新键新条目。NULL 与不可容纳的值不入树。
        for (sindex, old_key) in self
            .table_meta
            .secondary_indexes
            .iter()
            .zip(old_secondary_keys)
        {
            let new_key = sindex.derive_key(&self.schema, &values);
            if old_key == new_key {
                if let Some(k) = new_key {
                    sindex.index.delete_exact(k.as_bytes(), old_row_id).await?;
                    sindex.index.insert(k.as_bytes(), new_row_id).await?;
                }
            } else {
                if let Some(k) = old_key {
                    sindex.index.delete_exact(k.as_bytes(), old_row_id).await?;
                }
                if let Some(k) = new_key {
                    sindex.index.insert(k.as_bytes(), new_row_id).await?;
                }
            }
        }

        Ok(1)
    }
}
