//! Upsert executor — `INSERT ... ON CONFLICT DO NOTHING/DO UPDATE` 与
//! `REPLACE INTO`（MS24 Iteration 001，design D5）
//!
//! 三个动作共享同一条逐行路径：前置门（coerce → FLOAT 升格 → NOT NULL →
//! PK 键位门，与 `InsertExecutor` 同序同文本）→ 冲突仲裁搜索 → 动作分派。
//! 无冲突行走既有 INSERT 序列、`src/executor/insert.rs` 文件不动（零回归
//! 锚点）；DO UPDATE 镜像 `update.rs` 的写形状；REPLACE 镜像 `delete.rs` 的
//! 删除语义后接插入序列。

use super::datetime::coerce_datetime_write;
use super::insert::InsertExecutor;
use crate::executor::{
    CompiledCheck, ConflictAction, ConflictArbiter, ExecResult, Executor, UpsertAssignment,
    UpsertValueExpr, Value,
};
use crate::storage::data::TableManager;
use crate::storage::page_format::{
    compute_tuple_size, deserialize_row, serialize_tuple, ColumnType,
};
use crate::storage::{
    read_tuple_from_data_page, update_version_header_in_data_page, write_tuple_to_data_page,
    BufferPool, PageId, Result, RowId, StorageError, TableMeta,
};
use crate::transaction::{Snapshot, TransactionManager, VersionHeader};
use crate::wal::{WALBuffer, WalRecord};
use std::sync::Arc;

/// 键位越界值的类型名（`KeyTypeMismatch` 文案用，镜像 `insert.rs`/`update.rs`）。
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

/// 列声明类型的点名名（`ColumnTypeMismatch` 文案用，镜像 `insert.rs`）。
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

pub struct UpsertExecutor {
    table_meta: Arc<TableMeta>,
    /// 与 `InsertExecutor` 同型：`Some` 时写入经 `TableManager::write_tuple`
    /// 保持 catalog `data_page_tail` 同步。
    table_manager: Option<Arc<TableManager>>,
    buffer_pool: Arc<BufferPool>,
    tx_manager: Arc<TransactionManager>,
    arbiter: ConflictArbiter,
    action: ConflictAction,
    values: Vec<Vec<Value>>,
    schema: Vec<ColumnType>,
    pk_index: usize,
    tx_id: u64,
    executed: bool,
    wal_buffer: Option<Arc<WALBuffer>>,
    /// MS63（D7）：目标表 CHECK 约束编译产物——插入臂（`insert_row`）与
    /// DO UPDATE 合并行（`apply_do_update`）既有预检之后、写之前求值；
    /// DO NOTHING 不求值。空清单零开销直通。
    checks: Vec<CompiledCheck>,
    /// MS65 Iter001（D8）：FK 门——子表每条 `TableMeta.foreign_keys` 声明
    /// 对齐一条父表 meta 快照（pipeline 计划臂构造期解析；直呼构造缺省空
    /// 清单）。插入臂恒门；DO UPDATE 臂仅 SET 清单触及 FK 列时对合并行门。
    fk_gate: super::foreign_key::ForeignKeyGate,
    /// MS69 T1：语句快照（pipeline 计划臂注入；直呼构造缺省 `None` 保持既有
    /// 最新槽语义——`Some` 时按版本链解析快照可见版本）。
    snapshot: Option<Snapshot>,
}

impl UpsertExecutor {
    #[allow(clippy::too_many_arguments)]
    pub fn with_table_manager(
        table_meta: Arc<TableMeta>,
        table_manager: Option<Arc<TableManager>>,
        buffer_pool: Arc<BufferPool>,
        tx_manager: Arc<TransactionManager>,
        arbiter: ConflictArbiter,
        action: ConflictAction,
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
            arbiter,
            action,
            values,
            schema,
            pk_index,
            tx_id,
            executed: false,
            wal_buffer,
            checks: Vec::new(),
            fk_gate: super::foreign_key::ForeignKeyGate::default(),
            snapshot: None,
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
    pub fn with_foreign_key_parents(mut self, parents: Vec<Arc<TableMeta>>) -> Self {
        self.fk_gate = super::foreign_key::ForeignKeyGate::new(parents);
        self
    }

    /// MS69 T1：装配语句快照（pipeline 计划臂注入；直呼构造缺省 `None`
    /// 保持既有最新槽行为）。
    pub fn with_snapshot(mut self, snapshot: Option<Snapshot>) -> Self {
        self.snapshot = snapshot;
        self
    }

    /// MS69 T1：冲突仲裁候选的快照解析与值核验——`snapshot: None` 保持既有
    /// `read_visible_row_values` 命中/容忍语义；`Some` 时按版本链解析快照
    /// 可见版本，无可见版本（`Absent`）不构成冲突，`Stale` 在与探测值匹配
    /// 后经 `resolve_row_lookup` 收敛。
    async fn match_conflict_candidate<F>(&self, rid: RowId, matches: F) -> Result<Option<RowId>>
    where
        F: FnOnce(&[Value]) -> bool,
    {
        if self.snapshot.is_none() {
            let Some(values) = super::insert::read_visible_row_values(
                &self.buffer_pool,
                rid,
                &self.schema,
                &self.table_meta.defaults,
            )
            .await?
            else {
                // 不可读/墓碑候选保持既有命中语义（冲突处理/容忍臂）。
                return Ok(Some(rid));
            };
            return Ok(matches(&values).then_some(rid));
        }
        // 悬空索引条目容忍（夹具/损坏态）：起点槽不可读仍按既有冲突候选交
        // REPLACE 容忍臂按键清理，不得被快照解析误判为「快照外不存在」。
        match self.buffer_pool.read_version_header(rid).await {
            Ok(_) => {}
            Err(StorageError::SlotNotFound(_)) => return Ok(Some(rid)),
            Err(e) => return Err(e),
        }
        let lookup = super::insert::lookup_row_for_write(
            &self.buffer_pool,
            rid,
            &self.schema,
            &self.table_meta.defaults,
            self.snapshot.as_ref(),
        )
        .await?;
        let values = match &lookup {
            super::insert::RowLookup::Visible { values, .. } => values.clone(),
            super::insert::RowLookup::Absent => return Ok(None),
            super::insert::RowLookup::Stale {
                visible_row_id, ..
            } => {
                match super::insert::read_visible_row_values(
                    &self.buffer_pool,
                    *visible_row_id,
                    &self.schema,
                    &self.table_meta.defaults,
                )
                .await?
                {
                    Some(values) => values,
                    None => return Ok(None),
                }
            }
        };
        if !matches(&values) {
            return Ok(None);
        }
        match &lookup {
            super::insert::RowLookup::Visible { row_id, .. } => Ok(Some(*row_id)),
            super::insert::RowLookup::Absent => Ok(None),
            super::insert::RowLookup::Stale { .. } => {
                let resolved = super::insert::resolve_row_lookup(
                    lookup,
                    self.snapshot.as_ref(),
                    &self.buffer_pool,
                    &self.tx_manager,
                    self.tx_id,
                    &self.schema,
                    &self.table_meta.defaults,
                )
                .await?;
                Ok(resolved.map(|(row_id, _)| row_id))
            }
        }
    }

    /// MS69 T1：按快照解析写前冲突行（`apply_do_update` 写基础 rid 来自
    /// 仲裁结果，已由 `match_conflict_candidate` 解析）。

    /// FK 检查段的 DO UPDATE 合并行预演（只读，T6 检查段输入）：镜像
    /// `apply_do_update` 的赋值解析面——Literal / `excluded`（取自插入行）/
    /// `Old`（取自冲突行旧值快照），逐赋值日期族强制解析，touched 列 NOT
    /// NULL 与 FLOAT 列 Int 升格。写路径权威实现仍在 `apply_do_update`
    ///（PK 键位门/碰撞预检/类型门/CHECK 门不复制——检查段只做取值预演）。
    fn preview_do_update_row(&self, old_values: &[Value], inserted: &[Value]) -> Vec<Value> {
        let mut values = old_values.to_vec();
        let ConflictAction::DoUpdate(assignments) = &self.action else {
            return values;
        };
        let mut touched: Vec<usize> = Vec::with_capacity(assignments.len());
        for assignment in assignments {
            let col_idx = assignment.column;
            let raw = match &assignment.expr {
                UpsertValueExpr::Literal(v) => v.clone(),
                UpsertValueExpr::Excluded(idx) => inserted[*idx].clone(),
                UpsertValueExpr::Old(idx) => old_values[*idx].clone(),
                // 参数槽位在 pipeline 物化后才构造执行器（apply 臂同款防御）。
                UpsertValueExpr::Param(_) => continue,
            };
            let coerced = match crate::executor::datetime::coerce_datetime_write(
                &raw,
                &self.schema[col_idx],
            ) {
                Ok(v) => v,
                Err(_) => raw,
            };
            values[col_idx] = coerced;
            if !touched.contains(&col_idx) {
                touched.push(col_idx);
            }
        }
        for col_idx in &touched {
            if matches!(self.schema[*col_idx], ColumnType::Float) {
                if let Value::Int(n) = values[*col_idx] {
                    values[*col_idx] = Value::Float(n as f64);
                }
            }
        }
        values
    }

    /// 前置门：日期族强制解析 → FLOAT 列整数值无损升格 → AUTOINCREMENT 分配
    /// 臂 → NOT NULL → PK 键位类型门。顺序与文本与 `InsertExecutor` 逐项一致
    /// （既有错误面优先级由此结构性保持）。分配臂（MS61 Iteration 001 T5-c）
    /// 在 DECIMAL/BLOB coerce 之后、NOT NULL 门之前——分配先于仲裁与任何
    /// 写入，NULL 主键位按分配值替换，显式 Int 推进计数器。
    async fn prepare_row(&self, row_values: &[Value]) -> Result<Vec<Value>> {
        let mut coerced: Vec<Value> = row_values
            .iter()
            .zip(self.schema.iter())
            .map(|(v, ct)| coerce_datetime_write(v, ct))
            .collect::<Result<Vec<_>>>()?;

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

        // MS61 Iteration 001（T5-c/S17）：AUTOINCREMENT 分配臂（与
        // InsertExecutor 同位）——NULL 主键位分配后走既有仲裁；溢出先于
        // 该行任何写入与仲裁访问。
        if self.table_meta.auto_increment {
            if let Some(assigned) = self
                .table_meta
                .auto_increment_assign(&coerced[self.pk_index])
                .await?
            {
                coerced[self.pk_index] = Value::Int(assigned);
            }
        }

        for (i, v) in coerced.iter().enumerate() {
            if self.table_meta.not_null[i] && v.is_null() {
                return Err(StorageError::NullConstraintViolation {
                    column: self.table_meta.columns[i].0.clone(),
                });
            }
        }

        // MS66（D7/S9/R8）：显式主键键位门按声明类型裁决——NULL 放行；值
        // 变体不符 KeyTypeMismatch（expected = 声明类型名，INT 主键文案逐
        // 字节保持）；Float NaN 以 InvalidKeyValue 点名。先于仲裁与任何写入。
        //
        // A1/S17：隐式首列主键通道保持既有语义——Int 首列既有门逐字节，
        // 非 INT 首列无键行（重复合法）。
        if self.table_meta.explicit_primary_key {
            super::insert::gate_pk_value(
                &self.table_meta,
                &self.schema[self.pk_index],
                &coerced[self.pk_index],
            )?;
        } else if matches!(self.schema[self.pk_index], ColumnType::Int)
            && !matches!(coerced[self.pk_index], Value::Int(_) | Value::Null)
        {
            return Err(StorageError::KeyTypeMismatch {
                column: self.table_meta.pk_column.clone(),
                expected: "INT".to_string(),
                actual: key_value_type_name(&coerced[self.pk_index]).to_string(),
            });
        }

        Ok(coerced)
    }

    /// 冲突仲裁搜索（design D5 步骤 2）：`All` 仲裁 PK（先）与逐唯一索引列
    /// （按序），`Column(idx)` 只仲裁该列。无键值（NULL）不参与仲裁，与
    /// INSERT 的无键行语义一致；唯一列的非 NULL 无键值以 `KeyTypeMismatch`
    /// 点名拒绝（MS23 F1 守卫同型）。
    ///
    /// MS66（D4）：PK 仲裁改 `search_all` + 逐候选回表核验（`Value::equals`
    /// 比对键位值）——哈希碰撞下同键不同值不构成冲突。调用方 `prepare_row`
    /// 键位门已裁决变体与 NaN，此处的派生键必为 `Some`。
    async fn arbitrate(&self, row: &[Value]) -> Result<Vec<RowId>> {
        match &self.arbiter {
            ConflictArbiter::All => {
                let mut hits = Vec::new();
                if let Some(key) =
                    super::insert::derive_pk_key_legacy(&self.table_meta, &row[self.pk_index])
                {
                    for rid in self
                        .table_meta
                        .index_manager
                        .search_all(key.as_bytes())
                        .await?
                    {
                        if let Some(resolved) = self
                            .match_conflict_candidate(rid, |values| {
                                values.get(self.pk_index).is_some_and(|stored| {
                                    super::insert::pk_value_matches(stored, &row[self.pk_index])
                                })
                            })
                            .await?
                        {
                            hits.push(resolved);
                        }
                    }
                }
                for entry in &self.table_meta.unique_indexes {
                    // MS66 Iter002（D4/D7/R8）：按键列清单派生 + search_all
                    // 全候选 + 回表核验仲裁（NULL 豁免；键位类型不符/NaN 由
                    // 键位门点名拒绝）。
                    let Some(key) =
                        super::insert::gate_unique_values(&self.table_meta, &entry.columns, row)?
                    else {
                        continue;
                    };
                    let probe: Vec<Value> = entry.columns.iter().map(|&i| row[i].clone()).collect();
                    for rid in entry.index.search_all(key.as_bytes()).await? {
                        let columns = &entry.columns;
                        if let Some(resolved) = self
                            .match_conflict_candidate(rid, |values| {
                                let stored: Vec<Value> =
                                    columns.iter().map(|&i| values[i].clone()).collect();
                                crate::executor::key_columns_match(&stored, &probe)
                            })
                            .await?
                        {
                            hits.push(resolved);
                        }
                    }
                }
                Ok(hits)
            }
            ConflictArbiter::Column(idx) => {
                let idx = *idx;
                // MS65 T16（D17）：单列唯一条目存在时优先经该条目仲裁
                //（复用 MS66 既有实现）——隐式主键表首列 UNIQUE（本 Cycle
                // 收窄后新登记面）产生 `[pk_index]` 单列条目，该列唯一性由
                // 自有树承载而非（空的）legacy PK 树；无条目时维持原路由
                //（pk 列 → PK 臂；非 pk 列 → Internal error 原样）。收窄前
                // 任何表不可能有 `[pk_index]` 单列条目，条目优先分支只影响
                // 本 Cycle 新登记面。
                if let Some(entry) = self
                    .table_meta
                    .unique_indexes
                    .iter()
                    .find(|entry| entry.columns.as_slice() == [idx])
                {
                    // MS66 Iter002（D4/D7/R8）：单列唯一目标按声明类型派生 +
                    // search_all 全候选 + 回表核验（PK Column 臂同款仲裁面）。
                    let Some(key) =
                        super::insert::gate_unique_values(&self.table_meta, &entry.columns, row)?
                    else {
                        return Ok(Vec::new());
                    };
                    let probe: Vec<Value> = entry.columns.iter().map(|&i| row[i].clone()).collect();
                    let mut hits = Vec::new();
                    for rid in entry.index.search_all(key.as_bytes()).await? {
                        let columns = &entry.columns;
                        if let Some(resolved) = self
                            .match_conflict_candidate(rid, |values| {
                                let stored: Vec<Value> =
                                    columns.iter().map(|&i| values[i].clone()).collect();
                                crate::executor::key_columns_match(&stored, &probe)
                            })
                            .await?
                        {
                            hits.push(resolved);
                        }
                    }
                    return Ok(hits);
                }
                if idx == self.pk_index {
                    if let Some(key) =
                        super::insert::derive_pk_key_legacy(&self.table_meta, &row[idx])
                    {
                        let mut hits = Vec::new();
                        for rid in self
                            .table_meta
                            .index_manager
                            .search_all(key.as_bytes())
                            .await?
                        {
                            if let Some(resolved) = self
                                .match_conflict_candidate(rid, |values| {
                                    values.get(idx).is_some_and(|stored| {
                                        super::insert::pk_value_matches(stored, &row[idx])
                                    })
                                })
                                .await?
                            {
                                hits.push(resolved);
                            }
                        }
                        return Ok(hits);
                    }
                    return Ok(Vec::new());
                }
                Err(StorageError::Internal(format!(
                    "ON CONFLICT target column '{}' carries no UNIQUE index",
                    self.table_meta.columns[idx].0
                )))
            }
        }
    }

    /// 无冲突路径 / REPLACE 冲突行删除后的插入序列——镜像
    /// `InsertExecutor` 的 PK 重复预检 → UNIQUE 预检 → 类型门 → serialize
    /// → 数据页 → visibility → WAL Insert → record_version → PK 条目 →
    /// 唯一条目。
    ///
    /// PK 预检（MS24 Iteration 001 replan 2.7）在此而非仅在 `arbitrate`：
    /// 显式唯一列目标下 `arbitrate` 不查 PK，无冲突路径若缺该预检会静默
    /// 写入重复主键行并覆盖既有 PK 条目（delta spec R3「仲裁外约束 SHALL
    /// 以既有 DuplicateKey 拒绝」）。REPLACE 恒 `All` 仲裁，冲突行已删、
    /// 条目已清，预检自然放行。无键行（`to_key()` 为 `None`）跳过。
    async fn insert_row(&self, row_values: &[Value]) -> Result<()> {
        // MS66（D4）：PK 预检 search_all + 回表核验（与 INSERT 同一辅助函数；
        // prepare_row 键位门已裁决变体与 NaN）。
        if let Some(key) =
            super::insert::derive_pk_key_legacy(&self.table_meta, &row_values[self.pk_index])
        {
            if super::insert::pk_duplicate_exists(
                &self.table_meta,
                &self.buffer_pool,
                &key,
                &row_values[self.pk_index],
            )
            .await?
            {
                return Err(StorageError::DuplicateKey);
            }
        }

        for entry in &self.table_meta.unique_indexes {
            // MS66 Iter002（D4/D7/R8）：按键列清单派生 + search_all + 回表
            // 核验预检（NULL 豁免；类型不符/NaN 键位门点名拒绝）。
            let Some(key) =
                super::insert::gate_unique_values(&self.table_meta, &entry.columns, row_values)?
            else {
                continue;
            };
            let probe: Vec<Value> = entry
                .columns
                .iter()
                .map(|&i| row_values[i].clone())
                .collect();
            if super::insert::unique_duplicate_exists(
                &self.table_meta,
                &self.buffer_pool,
                entry,
                &key,
                &probe,
            )
            .await?
            {
                return Err(StorageError::DuplicateKey);
            }
        }

        for (i, v) in row_values.iter().enumerate() {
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

        // MS63（D7）：CHECK 求值门——类型门之后、serialize 之前（与
        // `InsertExecutor` 同位门序，`evaluate_check_gate` 共享实现）。
        InsertExecutor::evaluate_check_gate(
            &self.checks,
            row_values,
            self.table_meta.name.as_str(),
            &self.table_meta.columns,
        )?;

        // MS65 Iter001（D8）：FK 门——CHECK 门之后、serialize 之前（无冲突
        // 路径与 REPLACE 冲突行删除后的插入序列共用本臂，一门覆盖两个写口
        // 形态；DO NOTHING 不经本臂）。违反零副作用拒绝（REPLACE 已删除的
        // 冲突行随整语句事务臂回滚）。
        self.fk_gate
            .gate_row(&self.table_meta, &self.buffer_pool, row_values)
            .await?;

        let size = compute_tuple_size(row_values, &self.schema);
        let mut buf = vec![0u8; size];
        serialize_tuple(row_values, &self.schema, &mut buf)?;

        let version_header = VersionHeader::new(self.tx_id, None);
        let row_id = if let Some(tm) = &self.table_manager {
            tm.write_tuple(&self.table_meta, &version_header, &buf)
                .await?
        } else {
            write_tuple_to_data_page(&self.buffer_pool, &self.table_meta, &version_header, &buf)
                .await?
        };

        let page_id = PageId(row_id.page_id as u64);
        self.buffer_pool.clear_all_visible(page_id);
        self.buffer_pool
            .update_visibility_on_insert(page_id, self.tx_id);

        if let Some(wal) = &self.wal_buffer {
            wal.append(WalRecord::Insert {
                tx_id: self.tx_id,
                table_name: self.table_meta.name.clone(),
                row_id,
                tuple_data: buf.clone(),
            })
            .await;
        }

        self.tx_manager
            .record_version(self.tx_id, &self.table_meta.name, row_id)
            .await;

        if let Some(key) =
            super::insert::derive_pk_key_legacy(&self.table_meta, &row_values[self.pk_index])
        {
            self.table_meta
                .index_manager
                .insert(key.as_bytes(), row_id)
                .await?;
        }

        for entry in &self.table_meta.unique_indexes {
            // MS66 Iter002（D4）：按键列清单派生维护（NULL 不入索引）。
            if let Some(key) =
                super::insert::derive_unique_key(&self.table_meta, &entry.columns, row_values)
            {
                entry.index.insert(key.as_bytes(), row_id).await?;
            }
        }

        // 二级索引条目与插入路径同源。NULL 与不可容纳的值不入树。
        for sindex in &self.table_meta.secondary_indexes {
            if let Some(key) = sindex.derive_key(&self.schema, row_values) {
                sindex.index.insert(key.as_bytes(), row_id).await?;
            }
        }

        Ok(())
    }

    /// DO UPDATE 臂（design D5 步骤 5）——写形状镜像 `UpdateExecutor`：
    /// 读冲突行旧值 → 逐赋值求值（`Old` 取自赋值前的旧行快照）→ 日期族
    /// 强制解析 → 赋值列 NOT NULL → 键位门 + rekey 碰撞预检 → 唯一碰撞
    /// 预检 → 赋值列类型门（含 FLOAT 升格）→ serialize → 新版本
    /// `with_next_version(冲突行)` → visibility → WAL Update → record_version
    /// → PK 四分支 + 唯一四分支维护。
    async fn apply_do_update(
        &self,
        inserted: &[Value],
        assignments: &[UpsertAssignment],
        conflict_rid: RowId,
    ) -> Result<()> {
        let (_version_header, old_tuple_bytes) =
            read_tuple_from_data_page(&self.buffer_pool, conflict_rid, |vh, bytes| {
                Ok((vh, bytes.to_vec()))
            })
            .await?;
        // MS21 Iter003 (T3-a/D9): width-aware read-back + DEFAULT overlay（窄行
        // 读回全宽；写新版本恒全宽，行自愈）。
        //
        // change 2026-10-24-open-defect-batch-storage-ddl-legacy-evidence
        // Iteration 003（design D7 / ISS25）：在途窄化的表被读 ⇒ **明确拒绝**
        // ——DML 的旧行读取不得按位置解码出错位的值。
        self.table_meta.narrowing.ensure_readable()?;
        let mut values =
            deserialize_row(&old_tuple_bytes, &self.schema, &self.table_meta.defaults)?;

        // 旧行快照：`Old` 右值与唯一列旧值均取自赋值前状态（SQLite 同型——
        // 全部右值对原行求值）。
        let old_values = values.clone();
        // 二级索引旧键在赋值前派生。没有二级索引时不读行。
        let old_secondary_keys: Vec<Option<crate::storage::page_format::Key>> = self
            .table_meta
            .secondary_indexes
            .iter()
            .map(|sindex| sindex.derive_key(&self.schema, &values))
            .collect();

        let mut touched_columns: Vec<usize> = Vec::with_capacity(assignments.len());
        for assignment in assignments {
            let col_idx = assignment.column;
            let raw = match &assignment.expr {
                UpsertValueExpr::Literal(v) => v.clone(),
                UpsertValueExpr::Excluded(idx) => inserted[*idx].clone(),
                UpsertValueExpr::Old(idx) => old_values[*idx].clone(),
                // MS31 Iteration 001：参数槽位在 pipeline 物化（改写为
                // Literal）后才构造执行器——执行器见到该形态说明物化漏做。
                UpsertValueExpr::Param(index) => {
                    return Err(StorageError::Internal(format!(
                        "unmaterialized parameter slot in DO UPDATE assignment: param {index}"
                    )))
                }
            };
            let coerced = coerce_datetime_write(&raw, &self.schema[col_idx])?;
            values[col_idx] = coerced;
            if !touched_columns.contains(&col_idx) {
                touched_columns.push(col_idx);
            }
        }

        // 赋值列 NOT NULL（仅赋值列可能新增违反；原行既有违反不由 upsert 放大）。
        for col_idx in &touched_columns {
            if self.table_meta.not_null[*col_idx] && values[*col_idx].is_null() {
                return Err(StorageError::NullConstraintViolation {
                    column: self.table_meta.columns[*col_idx].0.clone(),
                });
            }
        }

        // 键位门 + rekey 碰撞预检（赋值触及键列时；旧键派生自冲突行自身）。
        // MS66：FLOAT 列 Int 值先升格（键位门按升格后值裁决，与 INSERT 同型）；
        // 门按声明类型裁决（NULL 放行、变体不符 KeyTypeMismatch、NaN
        // InvalidKeyValue）；碰撞预检 search_all + 回表核验（D4）。
        let old_key =
            super::insert::derive_pk_key_legacy(&self.table_meta, &old_values[self.pk_index]);
        if touched_columns.contains(&self.pk_index) {
            if matches!(self.schema[self.pk_index], ColumnType::Float) {
                if let Value::Int(n) = values[self.pk_index] {
                    values[self.pk_index] = Value::Float(n as f64);
                }
            }
            if self.table_meta.explicit_primary_key {
                super::insert::gate_pk_value(
                    &self.table_meta,
                    &self.schema[self.pk_index],
                    &values[self.pk_index],
                )?;
            } else if matches!(self.schema[self.pk_index], ColumnType::Int)
                && !matches!(values[self.pk_index], Value::Int(_) | Value::Null)
            {
                return Err(StorageError::KeyTypeMismatch {
                    column: self.table_meta.pk_column.clone(),
                    expected: "INT".to_string(),
                    actual: key_value_type_name(&values[self.pk_index]).to_string(),
                });
            }
            if let Some(new_key) =
                super::insert::derive_pk_key_legacy(&self.table_meta, &values[self.pk_index])
            {
                let unchanged = old_key
                    .as_ref()
                    .is_some_and(|k| k.as_bytes() == new_key.as_bytes());
                if !unchanged
                    && super::insert::pk_duplicate_exists(
                        &self.table_meta,
                        &self.buffer_pool,
                        &new_key,
                        &values[self.pk_index],
                    )
                    .await?
                {
                    return Err(StorageError::DuplicateKey);
                }
            }
        }

        // 唯一列碰撞预检（改值分支；镜像 `update.rs`）。MS66 Iter002
        // （D4/D7/R8）：按键列清单派生 + search_all + 回表核验。MS66
        // Iter002 Review F1：FLOAT 键列（单列与组合分量）Int 值先就地
        // 升格——键位门、碰撞预检与后续 CHECK/序列化都按升格后值裁决
        //（镜像上方 PK 位；旧行存量值已是 Float，升格只触及赋值改写列）。
        for entry in self.table_meta.unique_indexes.iter() {
            for &col_idx in &entry.columns {
                if matches!(self.schema[col_idx], ColumnType::Float) {
                    if let Value::Int(n) = values[col_idx] {
                        values[col_idx] = Value::Float(n as f64);
                    }
                }
            }
            let old_key =
                super::insert::derive_unique_key(&self.table_meta, &entry.columns, &old_values);
            let new_key =
                super::insert::gate_unique_values(&self.table_meta, &entry.columns, &values)?;
            match (&old_key, &new_key) {
                (Some(o), Some(n)) if o.as_bytes() == n.as_bytes() => continue,
                (_, None) => continue,
                (_, Some(new_k)) => {
                    let probe: Vec<Value> =
                        entry.columns.iter().map(|&i| values[i].clone()).collect();
                    if super::insert::unique_duplicate_exists(
                        &self.table_meta,
                        &self.buffer_pool,
                        entry,
                        new_k,
                        &probe,
                    )
                    .await?
                    {
                return Err(StorageError::DuplicateKey);
            }
        }
            }
        }

        // 赋值列一般类型门（FLOAT 列整数值无损升格，就地改写；镜像 `update.rs`）。
        for col_idx in &touched_columns {
            match (&values[*col_idx], &self.schema[*col_idx]) {
                (Value::Int(n), ColumnType::Float) => {
                    values[*col_idx] = Value::Float(*n as f64);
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
                        column: self.table_meta.columns[*col_idx].0.clone(),
                        expected: column_type_name(ct).to_string(),
                        actual: key_value_type_name(v).to_string(),
                    });
                }
            }
        }

        // MS63（D7）：CHECK 求值门——DO UPDATE 合并行既有预检（NOT NULL/
        // 键位 rekey/UNIQUE 碰撞/类型门）之后、写之前，对合并后全行求值
        //（`evaluate_check_gate` 共享实现）。
        InsertExecutor::evaluate_check_gate(
            &self.checks,
            &values,
            self.table_meta.name.as_str(),
            &self.table_meta.columns,
        )?;

        // MS65 Iter001（D8）：FK 门——仅 SET 清单触及 FK 列时对合并行门
        // （未触及列保持原值——子行既有值已过门，不重查）。CHECK 门之后、
        // serialize 之前，违反零副作用拒绝。
        if self
            .fk_gate
            .touches_columns(&self.table_meta, &touched_columns)
        {
            self.fk_gate
                .gate_row(&self.table_meta, &self.buffer_pool, &values)
                .await?;
        }

        let size = compute_tuple_size(&values, &self.schema);
        let mut buf = vec![0u8; size];
        serialize_tuple(&values, &self.schema, &mut buf)?;

        let version_header = VersionHeader::new(self.tx_id, None).with_next_version(conflict_rid);
        let new_row_id =
            write_tuple_to_data_page(&self.buffer_pool, &self.table_meta, &version_header, &buf)
                .await?;

        self.buffer_pool
            .clear_all_visible(PageId(new_row_id.page_id as u64));
        self.buffer_pool
            .clear_all_visible(PageId(conflict_rid.page_id as u64));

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

        self.tx_manager
            .record_version(self.tx_id, &self.table_meta.name, new_row_id)
            .await;

        // PK 索引维护（镜像 `update.rs` Step 7 四分支）。
        if !touched_columns.contains(&self.pk_index) {
            if let Some(old_key) = old_key.as_ref() {
                self.table_meta
                    .index_manager
                    .update(old_key.as_bytes(), new_row_id)
                    .await?;
            }
        } else {
            // MS66（D1）：新键按统一派生入口派生。
            match super::insert::derive_pk_key_legacy(&self.table_meta, &values[self.pk_index]) {
                None => {
                    if let Some(old_key) = old_key.as_ref() {
                        self.table_meta
                            .index_manager
                            .delete(old_key.as_bytes())
                            .await?;
                    }
                }
                Some(new_key) => {
                    let unchanged = old_key
                        .as_ref()
                        .is_some_and(|k| k.as_bytes() == new_key.as_bytes());
                    if unchanged {
                        self.table_meta
                            .index_manager
                            .update(new_key.as_bytes(), new_row_id)
                            .await?;
                    } else {
                        if let Some(old_key) = old_key.as_ref() {
                            self.table_meta
                                .index_manager
                                .delete(old_key.as_bytes())
                                .await?;
                        }
                        self.table_meta
                            .index_manager
                            .insert(new_key.as_bytes(), new_row_id)
                            .await?;
                    }
                }
            }
        }

        // 唯一索引四分支维护（镜像 `update.rs`）。MS66 Iter002（D4）：按键
        // 列清单派生新旧键维护（同键换指 / 新键豁免仅删 / 改值删旧插新）。
        for entry in self.table_meta.unique_indexes.iter() {
            let old_key =
                super::insert::derive_unique_key(&self.table_meta, &entry.columns, &old_values);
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

        // MS21 Iter002 (T2-d/D7)：二级索引条目维护——镜像 `update.rs` 三支
        // 形态（同值换指 / 置 NULL 仅删 / 改值删旧插新），写入一律
        // `delete_exact` + `insert`（D3 禁用歧义原语）。
        for (sindex, old_key) in self
            .table_meta
            .secondary_indexes
            .iter()
            .zip(old_secondary_keys)
        {
            let new_key = sindex.derive_key(&self.schema, &values);
            if old_key == new_key {
                if let Some(k) = new_key {
                    sindex
                        .index
                        .delete_exact(k.as_bytes(), conflict_rid)
                        .await?;
                    sindex.index.insert(k.as_bytes(), new_row_id).await?;
                }
            } else {
                if let Some(k) = old_key {
                    sindex
                        .index
                        .delete_exact(k.as_bytes(), conflict_rid)
                        .await?;
                }
                if let Some(k) = new_key {
                    sindex.index.insert(k.as_bytes(), new_row_id).await?;
                }
            }
        }

        Ok(())
    }

    /// REPLACE 冲突行删除（design D5 步骤 6）——镜像 `DeleteExecutor`：
    /// 唯一列键值提取 → 墓碑版本（`mark_deleted`，链指针后补）→ visibility →
    /// record_version（墓碑槽位）→ 链指针补写 → PK 条目删除 → 唯一条目删除
    /// → WAL Delete。
    ///
    /// MS21 Iter000 (design D2)：`hit_pk_key` 为仲裁命中的 PK 搜索键——slot
    /// 不可读容忍臂下 PK 条目删除按该键执行（`DeleteExecutor` 同形态，不留
    /// 悬空条目），且悬空 rid 不入 `record_version`（不可读 slot 入
    /// `tx_versions` 会让事务终结路径对它读 slot 报错）。
    async fn delete_conflict_row(&self, rid: RowId, hit_pk_key: Option<Vec<u8>>) -> Result<()> {
        let (old_values, unique_keys, secondary_keys) =
            match read_tuple_from_data_page(&self.buffer_pool, rid, |_, bytes| Ok(bytes.to_vec()))
                .await
            {
                Ok(tuple) => {
                    // MS21 Iter003 (T3-a/D9): width-aware + DEFAULT overlay。
                    //
                    // change 2026-10-24-open-defect-batch-storage-ddl-legacy-evidence
                    // Iteration 003（design D7 / ISS25）：在途窄化的表被读 ⇒
                    // **明确拒绝**——DML 的旧行读取不得按位置解码出错位的值。
                    self.table_meta.narrowing.ensure_readable()?;
                    let values = deserialize_row(&tuple, &self.schema, &self.table_meta.defaults)?;
                    let mut keys = Vec::new();
                    for entry in &self.table_meta.unique_indexes {
                        // MS66 Iter002（D4）：按键列清单派生提取（NULL 无条
                        // 目自然跳过）。
                        if let Some(key) = super::insert::derive_unique_key(
                            &self.table_meta,
                            &entry.columns,
                            &values,
                        ) {
                            keys.push((entry.index.clone(), key.as_bytes().to_vec()));
                        }
                    }
                    // MS21 Iter002 (T2-d/D7)：同趟兼提二级列键（调用方以
                    // `delete_exact` 清理）。
                    let mut secondary = Vec::new();
                    for sindex in &self.table_meta.secondary_indexes {
                        if let Some(key) = sindex.derive_key(&self.schema, &values) {
                            secondary.push((sindex.index.clone(), key.as_bytes().to_vec()));
                        }
                    }
                    (Some(values), keys, secondary)
                }
                // 与 `DeleteExecutor` 的 SlotNotFound 容忍同型：无元组可读则跳过
                // 唯一条目删除，仍移除索引条目。
                Err(StorageError::SlotNotFound(_)) => (None, Vec::new(), Vec::new()),
                Err(e) => return Err(e),
            };

        let mut tombstone_rid: Option<RowId> = None;
        match self.buffer_pool.read_version_header(rid).await {
            Ok(_) => {
                // change 2026-10-24-open-defect-batch-storage-ddl-legacy-evidence
                // Iteration 005（ISS24，DML 同形面）：墓碑**不带链指针**写入
                // ——与 `DeleteExecutor` 及 DDL 改写路径同形。放弃窗口落在
                // 「写出版本槽」与「登记版本」之间时，带链指针的墓碑按删除者的
                // 事务状态压制其前驱版本，而回收看不到未登记的版本 ⇒ 被放弃的
                // REPLACE 隐藏了它的冲突行。不带链指针的墓碑不压制任何前驱版本。
                let tombstone = VersionHeader::new(self.tx_id, None).mark_deleted();
                let written =
                    write_tuple_to_data_page(&self.buffer_pool, &self.table_meta, &tombstone, &[])
                        .await?;
                self.buffer_pool
                    .clear_all_visible(PageId(written.page_id as u64));
                self.buffer_pool
                    .clear_all_visible(PageId(rid.page_id as u64));
                tombstone_rid = Some(written);
            }
            Err(StorageError::SlotNotFound(_)) => {}
            Err(e) => return Err(e),
        }

        // MS21 Iter000 (design D2): 容忍臂（墓碑写入被 SlotNotFound 跳过且
        // 无元组可读）不记录悬空 rid——不可读 slot 入 `tx_versions` 会让
        // `commit_mark_versions` / abort 对它读 slot 报错，事务无法终结。
        // WAL Delete 记录仍携带原 rid（形态不变）。
        //
        // 登记在链指针之前——登记之后回收才看得见这个版本（放弃窗口内的墓碑
        // 必须能被中和）。
        let recorded = tombstone_rid.or_else(|| old_values.is_some().then_some(rid));
        if let Some(recorded) = recorded {
            self.tx_manager
                .record_version(self.tx_id, &self.table_meta.name, recorded)
                .await;
        }

        // 补链指针：墓碑指向被删的冲突行（终态与修复前逐字节相同）。
        if let Some(tombstone) = tombstone_rid {
            update_version_header_in_data_page(
                &self.buffer_pool,
                tombstone,
                VersionHeader::new(self.tx_id, None)
                    .with_next_version(rid)
                    .mark_deleted(),
                &[],
            )
            .await?;
        }

        // 索引条目清理在链指针之后——放弃窗口落在链指针之前时，条目仍在位。
        // MS66（D7）：PK 条目按统一派生入口派生键，并以 delete_exact 只删
        // 本冲突行条目（哈希碰撞下同键多行，歧义 delete 原语禁用，镜像
        // `DeleteExecutor` 升级）。MS66 rework（D12）：走重平衡变体。
        if let Some(values) = &old_values {
            if let Some(key) =
                super::insert::derive_pk_key_legacy(&self.table_meta, &values[self.pk_index])
            {
                self.table_meta
                    .index_manager
                    .delete_exact_rebalancing(key.as_bytes(), rid)
                    .await?;
            }
        } else if let Some(key) = &hit_pk_key {
            // MS21 Iter000 (design D2)：容忍臂对齐 `DeleteExecutor`——slot
            // 不可读无元组可派生键，仍按仲裁命中的搜索键清理 PK 条目。删除
            // 前按在位守卫确认该键在索引中确实指向本冲突行：`delete` 对缺
            // 失键会误删首个 ≥ 的邻近条目（歧义删除原语），且经唯一索引命
            // 中的冲突行其 PK 键与仲裁键无关。
            if self.table_meta.index_manager.search(key.as_slice()).await? == Some(rid) {
                self.table_meta.index_manager.delete(key.as_slice()).await?;
            }
        }

        for (uindex, key) in &unique_keys {
            uindex.delete(key).await?;
        }

        // MS21 Iter002 (T2-d/D7)：逐二级索引 `delete_exact` 清理冲突行条目
        // （tuple 派生键精确定位；容忍臂无元组可派生，与唯一键同型跳过）。
        for (sindex, key) in &secondary_keys {
            sindex.delete_exact(key, rid).await?;
        }

        if let Some(wal) = &self.wal_buffer {
            wal.append(WalRecord::Delete {
                tx_id: self.tx_id,
                table_name: self.table_meta.name.clone(),
                row_id: rid,
            })
            .await;
        }

        Ok(())
    }
}

#[async_trait::async_trait]
impl Executor for UpsertExecutor {
    async fn next(&mut self) -> Result<Option<ExecResult>> {
        if self.executed {
            return Ok(None);
        }

        self.executed = true;

        let mut count = 0u64;

        // MS65 Iter001（T6，design D7/D9）：本表是被引用父表且动作会突变
        // 父行（REPLACE 冲突删除 / DO UPDATE 改被引用键）→ 同一两段机制
        // 覆盖第三/第四父突变入口——检查段（phase 1：冲突定位 + 受影响行
        // 值物化，零写）先于冲突删除/合并写；处置段（CASCADE / SET NULL）
        // 在检查段全部通过后执行。DO NOTHING 不突变父行、无消费者表零新增
        // 开销——两者逐字节既有逐行路径。
        let consumers = match (&self.table_manager, &self.action) {
            (Some(tm), ConflictAction::Replace | ConflictAction::DoUpdate(_)) => {
                tm.referencing_foreign_keys(&self.table_meta.name).await
            }
            _ => Vec::new(),
        };
        if consumers.is_empty() {
            for row_values in &self.values {
                let prepared = self.prepare_row(row_values).await?;
                let conflicts = self.arbitrate(&prepared).await?;

                if !conflicts.is_empty() {
                    match &self.action {
                        ConflictAction::DoNothing => continue,
                        ConflictAction::DoUpdate(assignments) => {
                            self.apply_do_update(&prepared, assignments, conflicts[0])
                                .await?;
                            count += 1;
                            continue;
                        }
                        ConflictAction::Replace => {
                            // 全部约束上的冲突行去重后逐行删除（同一行可能同时被
                            // PK 与唯一索引命中）。
                            let mut deleted: Vec<RowId> = Vec::new();
                            for rid in conflicts {
                                if !deleted.contains(&rid) {
                                    deleted.push(rid);
                                }
                            }
                            // MS21 Iter000 (design D2)：仲裁命中的 PK 键穿入冲突
                            // 删除——slot 不可读容忍臂据此按键清理条目。
                            // MS66（D1）：按统一派生入口派生。
                            let hit_pk_key = super::insert::derive_pk_key_legacy(
                                &self.table_meta,
                                &prepared[self.pk_index],
                            )
                            .map(|k| k.as_bytes().to_vec());
                            for rid in deleted {
                                self.delete_conflict_row(rid, hit_pk_key.clone()).await?;
                            }
                        }
                    }
                }

                self.insert_row(&prepared).await?;
                count += 1;
            }

            return Ok(Some(ExecResult::AffectedRows(count)));
        }

        // —— FK 消费者在场：两段纪律（T6）——
        // Phase 1（检查段，零写）：逐行 prepare + 仲裁；REPLACE 物化全部
        // 冲突行值（受影响集合）；DO UPDATE 物化冲突行旧值 + 赋值预演
        //（旧→新对——D9 改键判定的检查段输入）。
        let mut plans = Vec::with_capacity(self.values.len());
        let mut affected_rows: Vec<Vec<Value>> = Vec::new();
        let mut replacement_rows: Vec<Vec<Value>> = Vec::new();
        let mut seen_conflicts: std::collections::HashSet<RowId> =
            std::collections::HashSet::new();
        for row_values in &self.values {
            let prepared = self.prepare_row(row_values).await?;
            let conflicts = self.arbitrate(&prepared).await?;
            match &self.action {
                ConflictAction::Replace => {
                    for rid in &conflicts {
                        if seen_conflicts.insert(*rid) {
                            if let Some(values) = super::insert::read_visible_row_values(
                                &self.buffer_pool,
                                *rid,
                                &self.schema,
                                &self.table_meta.defaults,
                            )
                            .await?
                            {
                                affected_rows.push(values);
                            }
                        }
                    }
                }
                ConflictAction::DoUpdate(_) => {
                    if let Some(&rid) = conflicts.first() {
                        // 不可读槽：合并臂稍后按同一读取面报错（语句失败），
                        // 检查段不重复裁决。
                        if let Some(old_values) = super::insert::read_visible_row_values(
                            &self.buffer_pool,
                            rid,
                            &self.schema,
                            &self.table_meta.defaults,
                        )
                        .await?
                        {
                            let new_values = self.preview_do_update_row(&old_values, &prepared);
                            affected_rows.push(old_values);
                            replacement_rows.push(new_values);
                        }
                    }
                }
                ConflictAction::DoNothing => {}
            }
            plans.push((prepared, conflicts));
        }
        let kind = match &self.action {
            ConflictAction::Replace => super::foreign_key::ParentMutationKind::Delete,
            _ => super::foreign_key::ParentMutationKind::UpdateKey,
        };
        let references = super::foreign_key::check_parent_mutation(
            &self.table_meta,
            &consumers,
            kind,
            &self.buffer_pool,
            &self.tx_manager,
            &affected_rows,
            if matches!(self.action, ConflictAction::DoUpdate(_)) {
                Some(&replacement_rows)
            } else {
                None
            },
        )
        .await?;

        match &self.action {
            ConflictAction::Replace => {
                // 处置段先于冲突删除与新行插入（检查段已通过；CASCADE/SET
                // NULL 对冲突行的引用子行处置后，冲突行删除与新行插入照常
                // 推进——处置目标是子表行，与本表删除/插入无序约束）。
                let mut processed: std::collections::HashSet<(String, RowId)> =
                    seen_conflicts
                        .into_iter()
                        .map(|rid| (self.table_meta.name.clone(), rid))
                        .collect();
                if let Some(tm) = self.table_manager.as_ref() {
                    super::foreign_key::dispose_parent_mutation(
                        tm,
                        &self.buffer_pool,
                        &self.tx_manager,
                        self.wal_buffer.as_ref(),
                        self.tx_id,
                        super::foreign_key::ParentMutationKind::Delete,
                        references,
                        &mut processed,
                    )
                    .await?;
                }
                for (prepared, conflicts) in plans {
                    if !conflicts.is_empty() {
                        let mut deleted: Vec<RowId> = Vec::new();
                        for rid in conflicts {
                            if !deleted.contains(&rid) {
                                deleted.push(rid);
                            }
                        }
                        let hit_pk_key = super::insert::derive_pk_key_legacy(
                            &self.table_meta,
                            &prepared[self.pk_index],
                        )
                        .map(|k| k.as_bytes().to_vec());
                        for rid in deleted {
                            self.delete_conflict_row(rid, hit_pk_key.clone()).await?;
                        }
                    }
                    self.insert_row(&prepared).await?;
                    count += 1;
                }
            }
            ConflictAction::DoUpdate(_) => {
                for (prepared, conflicts) in plans {
                    if !conflicts.is_empty() {
                        let ConflictAction::DoUpdate(assignments) = &self.action else {
                            unreachable!("matched DoUpdate arm");
                        };
                        self.apply_do_update(&prepared, assignments, conflicts[0])
                            .await?;
                        count += 1;
                        continue;
                    }
                    self.insert_row(&prepared).await?;
                    count += 1;
                }
                // 处置段在全部父行改键写之后——CASCADE 子值改写走 D8 门，
                // 新值须在父索引可见后方可过闸。
                let mut processed = std::collections::HashSet::new();
                if let Some(tm) = self.table_manager.as_ref() {
                    super::foreign_key::dispose_parent_mutation(
                        tm,
                        &self.buffer_pool,
                        &self.tx_manager,
                        self.wal_buffer.as_ref(),
                        self.tx_id,
                        super::foreign_key::ParentMutationKind::UpdateKey,
                        references,
                        &mut processed,
                    )
                    .await?;
                }
            }
            ConflictAction::DoNothing => {
                // 不突变父行——消费者判定已排除（不可达防御臂）。
            }
        }

        Ok(Some(ExecResult::AffectedRows(count)))
    }
}
