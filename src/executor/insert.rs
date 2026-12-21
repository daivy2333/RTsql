//! Insert executor - MVCC-aware row insert

use super::datetime::coerce_datetime_write;
use crate::executor::{CompiledCheck, ExecResult, Executor, Ternary, Value};
use crate::storage::data::TableManager;
use crate::storage::page_format::{
    compute_tuple_size, deserialize_row, serialize_tuple, ColumnType, Key,
};
use crate::storage::{
    read_tuple_from_data_page, write_tuple_to_data_page, BufferPool, PageId, Result, RowId,
    StorageError, TableMeta,
};
use crate::transaction::{Snapshot, TransactionManager, VersionHeader};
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
pub(crate) fn column_type_name(ct: &ColumnType) -> &'static str {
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

/// MS66（D1/D7）：单列主键派生键——按 PK 列声明类型走统一派生入口。
/// INT 主键字节与既有编码逐字节一致；非 INT 主键为哈希派生键。
pub(crate) fn derive_pk_key(table_meta: &TableMeta, pk_value: &Value) -> Option<Key> {
    let column = &table_meta.columns[table_meta.pk_index].1;
    Value::derive_index_key(std::slice::from_ref(column), std::slice::from_ref(pk_value))
}

/// MS66（A1/S17）：主键派生的显式性分支——显式声明主键走统一派生入口
/// （全部可键控类型）；隐式首列主键通道保持既有语义（仅 Int 值经 `to_key`
/// 键控并强制唯一，其余一律无键行、重复合法），派生键字节与既有行为逐字节
/// 一致。
pub(crate) fn derive_pk_key_legacy(table_meta: &TableMeta, pk_value: &Value) -> Option<Key> {
    if table_meta.explicit_primary_key {
        derive_pk_key(table_meta, pk_value)
    } else {
        pk_value.to_key()
    }
}

/// MS66（D7）：值变体与列声明类型一致矩阵（键位门与一般类型门同判据；
/// 日期族/DECIMAL/BLOB/FLOAT 升格已由调用方 coerce 前置完成）。
pub(crate) fn value_matches_column(value: &Value, column: &ColumnType) -> bool {
    matches!(
        (value, column),
        (Value::Null, _)
            | (Value::Int(_), ColumnType::Int)
            | (Value::String(_), ColumnType::String(_))
            | (Value::Float(_), ColumnType::Float)
            | (Value::Bool(_), ColumnType::Bool)
            | (Value::Date(_), ColumnType::Date)
            | (Value::Timestamp(_), ColumnType::Timestamp)
            | (Value::Decimal(_), ColumnType::Decimal { .. })
            | (Value::Blob(_), ColumnType::Blob)
    )
}

/// MS66（D7/S9/R8）：键位门——NULL 放行为无键行；值变体与列声明类型不符
/// 以 `KeyTypeMismatch` 点名拒绝（`expected` 为列声明类型名，不再硬编码
/// `INT`）；类型一致但派生不出键（当前唯一来源是 Float NaN）以
/// `InvalidKeyValue` 点名拒绝。返回 `Some(key)` 表示该行可派生键。
pub(crate) fn gate_pk_value(
    table_meta: &TableMeta,
    declared: &ColumnType,
    pk_value: &Value,
) -> Result<Option<Key>> {
    if pk_value.is_null() {
        return Ok(None);
    }
    let column_name = table_meta.pk_column.clone();
    if !value_matches_column(pk_value, declared) {
        return Err(StorageError::KeyTypeMismatch {
            column: column_name,
            expected: column_type_name(declared).to_string(),
            actual: key_value_type_name(pk_value).to_string(),
        });
    }
    match derive_pk_key(table_meta, pk_value) {
        Some(key) => Ok(Some(key)),
        None => Err(StorageError::InvalidKeyValue {
            column: column_name,
            reason: "NaN is not a valid key value".to_string(),
        }),
    }
}

/// MS66（D4）：键位值核验——单列主键按 `key_columns_match` 原语比对
/// （组合唯一约束在 Iteration 002 直接消费多列切片形态）。
pub(crate) fn pk_value_matches(stored: &Value, probe: &Value) -> bool {
    super::value::key_columns_match(std::slice::from_ref(stored), std::slice::from_ref(probe))
}

/// MS66（D4）：读回候选 RowId 的可见行全宽值——墓碑（deleted 标记）与不可
/// 读槽（`SlotNotFound`，取消/回收窗口的悬空条目）返回 `None`；其余读取
/// 错误上抛。
pub(crate) async fn read_visible_row_values(
    buffer_pool: &BufferPool,
    row_id: RowId,
    schema: &[ColumnType],
    defaults: &[Option<Value>],
) -> Result<Option<Vec<Value>>> {
    let deleted = match read_tuple_from_data_page(buffer_pool, row_id, |vh, bytes| {
        Ok((vh.is_deleted(), bytes.to_vec()))
    })
    .await
    {
        Ok((deleted, bytes)) => {
            if deleted {
                return Ok(None);
            }
            bytes
        }
        Err(StorageError::SlotNotFound(_)) => return Ok(None),
        Err(e) => return Err(e),
    };
    deserialize_row(&deleted, schema, defaults).map(Some)
}

/// MS69 T1/T2：DML 写前行解析结局（Update/Delete/Upsert 共用）。
///
/// - `Visible`：快照可见版本及其行值（`row_id` 为该可见版本的 rid）。
/// - `Absent`：快照中该行不存在（begin 之后插入、已删除或槽不可读）。
/// - `Stale`：行链上存在较新的快照不可见版本，同时存在快照可见旧版本
///   （过期 begin 快照写已提交变化；`head` 为索引指向的链头 rid）。
pub(crate) enum RowLookup {
    Visible { row_id: RowId, values: Vec<Value> },
    Absent,
    Stale { head: RowId, visible_row_id: RowId },
}

/// MS69 T1：按版本链解析 DML 写前候选行（`snapshot: None` 保持既有最新槽
/// 语义；`Some` 沿 `next_version` 回溯并跳过中止版本）。
pub(crate) async fn lookup_row_for_write(
    buffer_pool: &BufferPool,
    row_id: RowId,
    schema: &[ColumnType],
    defaults: &[Option<Value>],
    snapshot: Option<&Snapshot>,
) -> Result<RowLookup> {
    let Some(snapshot) = snapshot else {
        return Ok(
            match read_visible_row_values(buffer_pool, row_id, schema, defaults).await? {
                Some(values) => RowLookup::Visible { row_id, values },
                None => RowLookup::Absent,
            },
        );
    };
    let mut current = Some(row_id);
    let mut saw_invisible_newer = false;
    while let Some(rid) = current {
        let (vh, bytes) = match read_tuple_from_data_page(buffer_pool, rid, |vh, bytes| {
            Ok((vh, bytes.to_vec()))
        })
        .await
        {
            Ok(pair) => pair,
            Err(StorageError::SlotNotFound(_)) => return Ok(RowLookup::Absent),
            Err(e) => return Err(e),
        };
        let create = vh.create_tx_id();
        if create == 0 {
            // 中止版本（MS09 中和标记）不压制也不可见——跳过。
            current = vh.next_version();
            continue;
        }
        if vh.is_deleted() {
            if create == snapshot.tx_id() {
                // 自身删除：对本事务视为行已删。
                return Ok(RowLookup::Absent);
            }
            if snapshot.is_visible(create, vh.commit_tx_id()) {
                // 删除者在快照前已提交——快照中该行已删。
                return Ok(RowLookup::Absent);
            }
            saw_invisible_newer = true;
            current = vh.next_version();
            continue;
        }
        if snapshot.is_visible(create, vh.commit_tx_id())
            || snapshot.is_visible_self(create, vh.commit_tx_id())
        {
            if saw_invisible_newer {
                return Ok(RowLookup::Stale {
                    head: row_id,
                    visible_row_id: rid,
                });
            }
            let values = deserialize_row(&bytes, schema, defaults)?;
            return Ok(RowLookup::Visible {
                row_id: rid,
                values,
            });
        }
        saw_invisible_newer = true;
        current = vh.next_version();
    }
    Ok(RowLookup::Absent)
}

/// MS69 T1/T2：把行解析结局收敛为写路径的「(写基础 rid, 旧行值) 或不存在」。
///
/// 过期 begin 快照（`Stale`）：毒化事务并返回 `SerializationFailure`（pipeline
/// 映射 SQLSTATE 40001，整笔零提交效果）；RC 语句视图（`is_statement_view`）
/// 不引入 40001，回退链头最新版本以保持 RC 无 40001 与索引/版本链一致。
pub(crate) async fn resolve_row_lookup(
    lookup: RowLookup,
    snapshot: Option<&Snapshot>,
    buffer_pool: &BufferPool,
    tx_manager: &TransactionManager,
    tx_id: u64,
    schema: &[ColumnType],
    defaults: &[Option<Value>],
) -> Result<Option<(RowId, Vec<Value>)>> {
    match lookup {
        RowLookup::Visible { row_id, values } => Ok(Some((row_id, values))),
        RowLookup::Absent => Ok(None),
        RowLookup::Stale {
            head,
            visible_row_id: _,
        } => {
            if snapshot.is_some_and(|s| s.is_statement_view()) {
                let values = read_visible_row_values(buffer_pool, head, schema, defaults).await?;
                return Ok(values.map(|values| (head, values)));
            }
            tx_manager.poison(tx_id).await;
            Err(StorageError::SerializationFailure(format!(
                "transaction {tx_id} conflicts with a transaction committed after it began; retry the transaction"
            )))
        }
    }
}

/// MS66 Iter002（D4/D7/R8/S9）：唯一约束键位门——按条目键列清单逐列裁决：
/// 任一键列 NULL → 豁免（返回 `None`，A2）；键列值变体与声明类型不符 →
/// `KeyTypeMismatch` 点名该列（`expected` = 列声明类型名，D7）；类型一致但
/// 派生不出键（NaN）→ `InvalidKeyValue` 点名该列（R8）。返回 `Some(key)`
/// 表示该条目可派生键、须做重复预检。
pub(crate) fn gate_unique_values(
    table_meta: &TableMeta,
    columns: &[usize],
    values: &[Value],
) -> Result<Option<Key>> {
    let mut types = Vec::with_capacity(columns.len());
    let mut key_values = Vec::with_capacity(columns.len());
    for &idx in columns {
        let value = &values[idx];
        if value.is_null() {
            return Ok(None);
        }
        let declared = &table_meta.columns[idx].1;
        if !value_matches_column(value, declared) {
            return Err(StorageError::KeyTypeMismatch {
                column: table_meta.columns[idx].0.clone(),
                expected: column_type_name(declared).to_string(),
                actual: key_value_type_name(value).to_string(),
            });
        }
        if matches!((value, declared), (Value::Float(f), ColumnType::Float) if f.is_nan()) {
            return Err(StorageError::InvalidKeyValue {
                column: table_meta.columns[idx].0.clone(),
                reason: "NaN is not a valid key value".to_string(),
            });
        }
        types.push(declared.clone());
        key_values.push(value.clone());
    }
    Ok(Value::derive_index_key(&types, &key_values))
}

/// MS66 Iter002（D4）：唯一条目键派生（维护通道）——键列清单经统一派生入口
/// 派生；任一分量 NULL 返回 `None`（不入索引）。仅用于已过键位门的行
/// （预检通道失败在先，维护点不再重复报错）。
pub(crate) fn derive_unique_key(
    table_meta: &TableMeta,
    columns: &[usize],
    values: &[Value],
) -> Option<Key> {
    let types: Vec<ColumnType> = columns
        .iter()
        .map(|&i| table_meta.columns[i].1.clone())
        .collect();
    let key_values: Vec<Value> = columns.iter().map(|&i| values[i].clone()).collect();
    Value::derive_index_key(&types, &key_values)
}

/// MS66 Iter002（D4）：唯一约束重复预检——`search_all(派生键)` 取全部候选
/// RowId，逐个读回可见行并按键列值清单 `key_columns_match` 比对；命中即
/// 重复。哈希碰撞下不同值共享派生键，键命中不判重复，行值比对才是唯一性
/// 裁决。不可读/墓碑候选保持 PK 预检同款命中语义（判重复）。
pub(crate) async fn unique_duplicate_exists(
    table_meta: &TableMeta,
    buffer_pool: &BufferPool,
    entry: &crate::storage::data::UniqueIndexMeta,
    key: &Key,
    probe_values: &[Value],
) -> Result<bool> {
    let schema: Vec<ColumnType> = table_meta
        .columns
        .iter()
        .map(|(_, ct)| ct.clone())
        .collect();
    for row_id in entry.index.search_all(key.as_bytes()).await? {
        let Some(values) =
            read_visible_row_values(buffer_pool, row_id, &schema, &table_meta.defaults).await?
        else {
            return Ok(true);
        };
        let stored: Vec<Value> = entry.columns.iter().map(|&i| values[i].clone()).collect();
        if super::value::key_columns_match(&stored, probe_values) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// MS66（D4）：主键重复预检——`search_all(派生键)` 取全部候选 RowId，逐个
/// 读回可见行并按 `Value::equals` 比对键位值；命中即重复。哈希碰撞下不同
/// 值共享派生键，键命中不判重复，行值比对才是唯一性裁决。
///
/// 不可读/墓碑候选保持修复前 `search` 命中语义（判重复）：条目在位而行不可
/// 读本身是取消/回收窗口或悬空条目态，按值放行会让同一键积累多个条目；
/// 该语义由 REPLACE 的容忍臂清理契约（MS21 2.6）与取消回收测试锁定。
pub(crate) async fn pk_duplicate_exists(
    table_meta: &TableMeta,
    buffer_pool: &BufferPool,
    key: &Key,
    pk_value: &Value,
) -> Result<bool> {
    let schema: Vec<ColumnType> = table_meta
        .columns
        .iter()
        .map(|(_, ct)| ct.clone())
        .collect();
    for row_id in table_meta.index_manager.search_all(key.as_bytes()).await? {
        let Some(values) =
            read_visible_row_values(buffer_pool, row_id, &schema, &table_meta.defaults).await?
        else {
            return Ok(true);
        };
        let Some(stored) = values.get(table_meta.pk_index) else {
            continue;
        };
        if pk_value_matches(stored, pk_value) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub struct InsertExecutor {
    table_meta: Arc<TableMeta>,
    /// MS07-T01: When set, the executor routes writes through
    /// `TableManager::write_tuple` so the catalog's `data_page_tail`
    /// is kept in sync on cross-page allocation. When `None` (legacy
    /// test paths), falls back to the standalone `write_tuple_to_data_page`
    /// function which only updates the in-memory `TableMeta`.
    table_manager: Option<Arc<TableManager>>,
    buffer_pool: Arc<BufferPool>,
    tx_manager: Arc<TransactionManager>,
    values: Vec<Vec<Value>>,
    schema: Vec<ColumnType>,
    pk_index: usize,
    tx_id: u64,
    executed: bool,
    wal_buffer: Option<Arc<WALBuffer>>,
    /// MS63（D7）：目标表 CHECK 约束编译产物。空清单（无 CHECK 表/直呼
    /// 构造）求值门零开销直通，行为不变。
    checks: Vec<CompiledCheck>,
    /// MS65 Iter001（D8）：FK 门——子表每条 `TableMeta.foreign_keys` 声明
    /// 对齐一条父表 meta 快照（pipeline 计划臂构造期解析；直呼构造缺省空
    /// 清单）。空清单对无 FK 表零开销直通。
    fk_gate: super::foreign_key::ForeignKeyGate,
}

impl InsertExecutor {
    pub fn new(
        table_meta: Arc<TableMeta>,
        buffer_pool: Arc<BufferPool>,
        tx_manager: Arc<TransactionManager>,
        values: Vec<Vec<Value>>,
        tx_id: u64,
        wal_buffer: Option<Arc<WALBuffer>>,
    ) -> Self {
        Self::with_table_manager(
            table_meta,
            None,
            buffer_pool,
            tx_manager,
            values,
            tx_id,
            wal_buffer,
        )
    }

    /// MS07-T01: constructor variant that wires the executor to a
    /// `TableManager` so writes can keep the catalog in sync.
    pub fn with_table_manager(
        table_meta: Arc<TableMeta>,
        table_manager: Option<Arc<TableManager>>,
        buffer_pool: Arc<BufferPool>,
        tx_manager: Arc<TransactionManager>,
        values: Vec<Vec<Value>>,
        tx_id: u64,
        wal_buffer: Option<Arc<WALBuffer>>,
    ) -> Self {
        let schema: Vec<ColumnType> = table_meta
            .columns
            .iter()
            .map(|(_, ct)| ct.clone())
            .collect();
        let pk_index = table_meta.pk_index;
        Self {
            table_meta,
            table_manager,
            buffer_pool,
            tx_manager,
            values,
            schema,
            pk_index,
            tx_id,
            executed: false,
            wal_buffer,
            checks: Vec::new(),
            fk_gate: super::foreign_key::ForeignKeyGate::default(),
        }
    }

    /// MS63（D7）：装配目标表 CHECK 约束编译产物（pipeline 计划臂调用；
    /// 既有构造点缺省空清单，行为不变）。
    pub fn with_checks(mut self, checks: Vec<CompiledCheck>) -> Self {
        self.checks = checks;
        self
    }

    /// MS65 Iter001（D8）：装配 FK 门父表 meta 快照清单（与
    /// `TableMeta.foreign_keys` 声明序对齐；pipeline 计划臂构造期解析注入，
    /// 直呼构造缺省空清单——FK 表直呼写入在该门点名 Internal，不静默放行）。
    pub fn with_foreign_key_parents(
        mut self,
        parents: Vec<Arc<TableMeta>>,
    ) -> Self {
        self.fk_gate = super::foreign_key::ForeignKeyGate::new(parents);
        self
    }

    /// MS63（design D7/D4）：CHECK 求值门（`UpsertExecutor` 两臂共用）。
    /// 逐条约束对类型完整、coerce 后的全宽行求值 `evaluate_ternary` 三态：
    /// `True` 继续、`Unknown` 满足（milestone 语义——不得经 `fold` 折为
    /// 二值）、`False` → `CheckViolation`（detail = 引用列违反值渲染）、
    /// 求值 `Err` → `CheckViolation`（detail = 求值失败原因，不静默放行）。
    /// 空清单零开销直通。调用方（InsertExecutor 一般类型门之后、
    /// UpsertExecutor 两臂既有预检之后）保证本门先于任何写入——违反经既有
    /// DML 事务臂回滚整语句（零副作用）。
    ///
    /// MS63 Iter002：违反值渲染列清单参数化（表名 + 列清单取代 `TableMeta`）
    /// ——ALTER ADD COLUMN 存量行校验按「旧宽行 + 新列初值」组装新宽行，
    /// 渲染须覆盖新宽列位（新列违反值不得从 detail 丢失）；DML 调用方传
    /// `table_meta.name` / `table_meta.columns`，三态语义与错误面不变。
    pub(crate) fn evaluate_check_gate(
        checks: &[CompiledCheck],
        row: &[Value],
        table_name: &str,
        columns: &[(String, ColumnType)],
    ) -> Result<()> {
        for check in checks {
            match check.predicate.evaluate_ternary(row) {
                Ok(Ternary::True) | Ok(Ternary::Unknown) => {}
                Ok(Ternary::False) => {
                    return Err(StorageError::CheckViolation {
                        table: table_name.to_string(),
                        constraint: check.name.clone(),
                        detail: render_check_violation_values(check, row, columns),
                    });
                }
                Err(e) => {
                    return Err(StorageError::CheckViolation {
                        table: table_name.to_string(),
                        constraint: check.name.clone(),
                        detail: format!("evaluation failed: {e}"),
                    });
                }
            }
        }
        Ok(())
    }
}

/// MS63（D4）：违反值渲染——约束引用列逐列 `name = value`（Value Display
/// 原样渲染），逗号连接；零引用约束（常量谓词）退化为固定说明。
/// MS63 Iter002：列清单参数化（`TableMeta.columns` 或执行器组装的新宽列
/// 清单同形消费）。
fn render_check_violation_values(
    check: &CompiledCheck,
    row: &[Value],
    columns: &[(String, ColumnType)],
) -> String {
    if check.referenced_columns.is_empty() {
        return "check evaluated to false".to_string();
    }
    check
        .referenced_columns
        .iter()
        .filter_map(|&idx| columns.get(idx).map(|(name, _)| (idx, name)))
        .map(|(idx, name)| {
            let value = row.get(idx).map(Value::to_string).unwrap_or_default();
            format!("{name} = {value}")
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[async_trait::async_trait]
impl Executor for InsertExecutor {
    async fn next(&mut self) -> Result<Option<ExecResult>> {
        if self.executed {
            return Ok(None);
        }

        self.executed = true;

        let mut count = 0u64;
        for row_values in &self.values {
            // MS13 T4（决策 2）：日期族目标列写入强制解析——逐列先于 MS16
            // 键位预检与任何索引访问，非法值零副作用拒绝（同族值/Null 原样，
            // String 强制解析，其余 InvalidDateTime）。
            let mut coerced: Vec<Value> = row_values
                .iter()
                .zip(self.schema.iter())
                .map(|(v, ct)| coerce_datetime_write(v, ct))
                .collect::<Result<Vec<_>>>()?;

            // MS24 Iteration 000 (1.2/D3)：FLOAT 列整数值无损升格——静默
            // 就地改写（无错误面），先于键位派生，保证 Float 键列收 Int 值
            // 时键位与索引语义派生自升格后值（Float 无 B-Tree 键 → 无键行，
            // 与恢复期自 tuple 重建的键位两态一致）。键位门/唯一门覆盖的
            // INT 声明列不受升格影响，既有错误面输入不变。
            for (v, ct) in coerced.iter_mut().zip(self.schema.iter()) {
                if matches!(ct, ColumnType::Float) {
                    if let Value::Int(n) = *v {
                        *v = Value::Float(n as f64);
                    }
                }
            }
            for (i, v) in coerced.iter_mut().enumerate() {
                *v = super::value::coerce_decimal_blob_write(
                    v,
                    &self.schema[i],
                    &self.table_meta.columns[i].0,
                )?;
            }

            // MS61 Iteration 001（T5-c/S11–S17、S23）：AUTOINCREMENT 分配臂
            // （与 UpsertExecutor 同位）——DECIMAL/BLOB coerce 之后、NOT NULL
            // 门之前。NULL 主键位分配下一值（主键位不再落无键行）；显式 Int
            // 推进计数器（next = max(next, v+1)）；其他变体不触碰（后续 INT
            // 键位门照旧拒绝）。分配先于该行任何写入，溢出即语句零副作用。
            if self.table_meta.auto_increment {
                if let Some(assigned) = self
                    .table_meta
                    .auto_increment_assign(&coerced[self.pk_index])
                    .await?
                {
                    coerced[self.pk_index] = Value::Int(assigned);
                }
            }

            // MS23-T02: NOT NULL 强制——coerce 之后、键位预检/索引访问/任何
            // 写入之前逐列校验，违反零副作用拒绝。
            for (i, v) in coerced.iter().enumerate() {
                if self.table_meta.not_null[i] && v.is_null() {
                    return Err(StorageError::NullConstraintViolation {
                        column: self.table_meta.columns[i].0.clone(),
                    });
                }
            }

            let pk_value = &coerced[self.pk_index];

            // MS66（D1/D7/S9/R8）：显式主键键位门——NULL 放行；值变体与列
            // 声明类型不符以 KeyTypeMismatch 点名（expected = 声明类型名）；
            // Float NaN 以 InvalidKeyValue 点名。INT 主键的既有错误面逐字节
            // 保持（expected 仍为 `INT`）。先于 DuplicateKey 预检，非法类型
            // 无需访问索引。
            //
            // A1/S17：隐式首列主键通道保持既有语义——Int 首列只接受 Int/NULL
            // （既有门逐字节），非 INT 首列一律无键行（重复合法，无 NaN 门）。
            let pk_key = if self.table_meta.explicit_primary_key {
                gate_pk_value(&self.table_meta, &self.schema[self.pk_index], pk_value)?
            } else {
                if matches!(self.schema[self.pk_index], ColumnType::Int)
                    && !matches!(pk_value, Value::Int(_) | Value::Null)
                {
                    return Err(StorageError::KeyTypeMismatch {
                        column: self.table_meta.pk_column.clone(),
                        expected: "INT".to_string(),
                        actual: key_value_type_name(pk_value).to_string(),
                    });
                }
                pk_value.to_key()
            };

            // MS10-T05 001-rework (T8-R1): rows whose key-position value has
            // no B-Tree key (NULL) are stored but not indexed — no duplicate
            // check and no index entry (documented semantics, SQLite NULL-PK
            // precedent). Keyed rows keep the exact path below.
            //
            // MS66（D4）：重复预检改为派生键 search_all + 逐候选回表核验——
            // 哈希碰撞下键命中不再直接判重复，行值比对才是唯一性裁决。
            if let Some(key) = pk_key.as_ref() {
                if pk_duplicate_exists(&self.table_meta, &self.buffer_pool, key, pk_value).await? {
                    return Err(StorageError::DuplicateKey);
                }
            }

            // MS23 Iteration 001 (2.5/D7) + MS66 Iter002（D4/D7/R8）：UNIQUE
            // 预检——PK 预检之后、serialize 之前，逐登记条目按键列清单经
            // 统一派生入口派生 + `search_all` 全候选 + 回表 `key_columns_match`
            // 核验，命中即 DuplicateKey（零副作用拒绝，未触任何写入）。
            // 任一键列 NULL 豁免（不入唯一索引、互不冲突，A2）；键位类型不
            // 符 `KeyTypeMismatch`（expected = 声明类型，D7）；NaN
            // `InvalidKeyValue`（R8）。
            for entry in &self.table_meta.unique_indexes {
                let Some(key) = gate_unique_values(&self.table_meta, &entry.columns, &coerced)?
                else {
                    continue;
                };
                let probe: Vec<Value> = entry.columns.iter().map(|&i| coerced[i].clone()).collect();
                if unique_duplicate_exists(&self.table_meta, &self.buffer_pool, entry, &key, &probe)
                    .await?
                {
                    return Err(StorageError::DuplicateKey);
                }
            }

            // MS24 Iteration 000 (1.2/D3)：一般写入类型门（拒绝趟）——既有
            // NOT NULL / PK 键位 / UNIQUE F1 / DuplicateKey 门之后、serialize
            // 之前逐列校验值变体与列声明类型一致：NULL 豁免（NOT NULL 门已
            // 裁决 NULL 性）、日期族经 coerce 已同族、FLOAT 列 Int 值已在升
            // 格趟改写；其余跨类型组合零副作用点名拒绝（未触任何写入）。
            // 既有门的触发优先级与文本由此结构性保持（其在本门之前）。
            for (i, v) in coerced.iter().enumerate() {
                let ok = matches!(
                    (v, &self.schema[i]),
                    (Value::Null, _)
                        | (Value::Int(_), ColumnType::Int)
                        | (Value::String(_), ColumnType::String(_))
                        | (Value::Float(_), ColumnType::Float)
                        | (Value::Bool(_), ColumnType::Bool)
                        | (Value::Date(_), ColumnType::Date)
                        | (Value::Timestamp(_), ColumnType::Timestamp)
                        | (Value::Decimal(_), ColumnType::Decimal { .. })
                        | (Value::Blob(_), ColumnType::Blob)
                );
                if !ok {
                    return Err(StorageError::ColumnTypeMismatch {
                        column: self.table_meta.columns[i].0.clone(),
                        expected: column_type_name(&self.schema[i]).to_string(),
                        actual: key_value_type_name(v).to_string(),
                    });
                }
            }

            // MS63（D7）：CHECK 求值门——一般类型门之后、serialize 之前，
            // 逐行对全宽行求值（Unknown 满足；违反零副作用拒绝，批量行经
            // 既有事务臂回滚全无）。空清单零开销直通。
            Self::evaluate_check_gate(
                &self.checks,
                &coerced,
                self.table_meta.name.as_str(),
                &self.table_meta.columns,
            )?;

            // MS65 Iter001（D8）：FK 门——CHECK 门之后、serialize 之前（同位
            // 或其后，先于任何写入）。逐条 FK：任一列 NULL 豁免（A3）；全非
            // NULL 派生键 + 父索引 search_all + 回表核验，全部不匹配 →
            // ForeignKeyViolation 23503 点名约束与违反值（违反零副作用，
            // 批量行经既有事务臂回滚全无）。空清单零开销直通。
            self.fk_gate
                .gate_row(&self.table_meta, &self.buffer_pool, &coerced)
                .await?;

            let row_values = &coerced;
            let size = compute_tuple_size(row_values, &self.schema);
            let mut buf = vec![0u8; size];
            serialize_tuple(row_values, &self.schema, &mut buf)?;

            let version_header = VersionHeader::new(self.tx_id, None);

            // MS07-T01: write via TableManager when available so the
            // catalog's `data_page_tail` is updated on cross-page
            // allocation. Falls back to the standalone function for
            // legacy test paths that don't construct a TableManager.
            let row_id = if let Some(tm) = &self.table_manager {
                tm.write_tuple(&self.table_meta, &version_header, &buf)
                    .await?
            } else {
                write_tuple_to_data_page(&self.buffer_pool, &self.table_meta, &version_header, &buf)
                    .await?
            };

            // M21: Update page visibility summary after INSERT
            let page_id = PageId(row_id.page_id as u64);
            self.buffer_pool.clear_all_visible(page_id);
            self.buffer_pool
                .update_visibility_on_insert(page_id, self.tx_id);

            // WAL: Insert record. BeginTxn/CommitTxn are written by
            // TransactionManager::begin()/commit() (the single source of truth).
            if let Some(wal) = &self.wal_buffer {
                wal.append(WalRecord::Insert {
                    tx_id: self.tx_id,
                    table_name: self.table_meta.name.clone(),
                    row_id,
                    tuple_data: buf.clone(),
                })
                .await;
            }

            // Record version in tx_versions (M10)
            self.tx_manager
                .record_version(self.tx_id, &self.table_meta.name, row_id)
                .await;

            // T8-R1: keyless rows skip the index insert (stored, not indexed)
            if let Some(key) = pk_key.as_ref() {
                self.table_meta
                    .index_manager
                    .insert(key.as_bytes(), row_id)
                    .await?;
            }

            // MS23 Iteration 001 (2.5/D7): UNIQUE 条目在数据落位与 PK 索引
            // 插入之后写入（镜像 PK 顺序——数据写失败不留索引条目）。NULL
            // 不入索引（to_key None 自然跳过）。
            for entry in &self.table_meta.unique_indexes {
                // MS66 Iter002（D4）：唯一条目按键列清单派生维护（NULL 不入
                // 索引自然跳过；INT 单列派生与 to_key 逐字节一致）。
                if let Some(key) = derive_unique_key(&self.table_meta, &entry.columns, row_values) {
                    entry.index.insert(key.as_bytes(), row_id).await?;
                }
            }

            // 二级索引条目在数据落位后写入。NULL 与不可容纳的值不入树。
            for sindex in &self.table_meta.secondary_indexes {
                if let Some(key) = sindex.derive_key(&self.schema, row_values) {
                    sindex.index.insert(key.as_bytes(), row_id).await?;
                }
            }

            count += 1;
        }

        Ok(Some(ExecResult::AffectedRows(count)))
    }
}
