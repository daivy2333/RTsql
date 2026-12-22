//! AlterTableExecutor — 执行 `ALTER TABLE`（MS21 Iter003 T3-b/c，design D9/D10）
//!
//! **ADD COLUMN**（D9）：catalog-first（`insert_column_row` + `column_count`
//! 递增，失败零副作用可重试）→ 内存 TableMeta 换入（index-aligned 向量尾部
//! 追加，树与页指针不动）。存量窄行由 T3-a 宽度感知读回层按声明 DEFAULT/NULL
//! 填充——无需数据重写。
//!
//! **DROP COLUMN**（D10）：单隐式事务逐行 DELETE+INSERT 重写（见 T3-c 实施
//! 记录）。
//!
//! 显式事务内调用在 pipeline 执行期拒绝（D13，0A000），不达此执行器。

use crate::database::Database;
use crate::pipeline::AutoCommitWriteGate;
use crate::executor::{DataScanExecutor, ExecResult, Executor, InsertExecutor, PhysicalPlan};
use crate::storage::page_format::ColumnType as StorageColumnType;
use crate::storage::Result;
use std::sync::Arc;

/// ALTER TABLE 执行器
pub struct AlterTableExecutor {
    plan: PhysicalPlan,
    database: Arc<Database>,
    executed: bool,
    /// MS70 T6：auto-commit 语句级写闸门（RENAME/DROP COLUMN 隐式事务开启时
    /// 转交数据库按事务 id 持有至终局；未开启隐式事务的臂随执行器释放）。
    statement_gate: Option<AutoCommitWriteGate>,
}

impl AlterTableExecutor {
    /// 创建新的 AlterTableExecutor
    pub fn new(plan: PhysicalPlan, database: Arc<Database>) -> Self {
        Self {
            plan,
            database,
            executed: false,
            statement_gate: None,
        }
    }

    /// MS70 T6：携带外层 auto-commit 写闸门 guard。
    pub(crate) fn with_statement_gate(mut self, gate: Option<AutoCommitWriteGate>) -> Self {
        self.statement_gate = gate;
        self
    }
}

#[async_trait::async_trait]
impl Executor for AlterTableExecutor {
    async fn next(&mut self) -> Result<Option<ExecResult>> {
        if self.executed {
            return Ok(None);
        }

        self.executed = true;

        let node = match &self.plan {
            PhysicalPlan::AlterTable(node) => node,
            _ => panic!("AlterTableExecutor requires AlterTableNode"),
        };

        match &node.operation {
            crate::executor::AlterTableOp::AddColumn {
                column_name,
                column_type,
                not_null,
                default_value,
                unique,
                primary_key,
                foreign_keys,
                checks,
                compiled_checks,
            } => {
                // planner ColumnType → storage ColumnType（to_schema_column
                // 同款映射：String 无宽度参数 → String(255)）
                let storage_type = match column_type {
                    crate::executor::ColumnType::Int => StorageColumnType::Int,
                    crate::executor::ColumnType::String => StorageColumnType::String(255),
                    crate::executor::ColumnType::Float => StorageColumnType::Float,
                    crate::executor::ColumnType::Bool => StorageColumnType::Bool,
                    crate::executor::ColumnType::Date => StorageColumnType::Date,
                    crate::executor::ColumnType::Timestamp => StorageColumnType::Timestamp,
                    crate::executor::ColumnType::Decimal { precision, scale } => {
                        StorageColumnType::Decimal {
                            precision: *precision,
                            scale: *scale,
                        }
                    }
                    crate::executor::ColumnType::Blob => StorageColumnType::Blob,
                };
                // MS63 Iter002（R8/S11）：存量行校验——spawn 之前（此刻未写
                // 任何目录页/数据页，违反 = 零副作用点名错误）。旧 meta 的语句
                // 快照取全部可见行（窄化在途时扫描 `ensure_readable` 明确拒绝
                // ——零副作用失败，用户重试）；逐行补新列初值（声明 DEFAULT
                // 或 NULL，不 coerce——与 ALTER 后任何读者经 DEFAULT overlay
                // 读回的值形态一致）后只求值新约束三值门（既有约束由三写口
                // 门持续维护，不重评）。违反值渲染按新宽列位传入（新列违反值
                // 不得从 detail 丢失）。空表零行自然通过。
                if !compiled_checks.is_empty() {
                    let old_meta = self.database.table_manager.get_table(&node.table_name).await?;
                    let mut wide_columns = old_meta.columns.clone();
                    wide_columns.push((column_name.clone(), storage_type.clone()));
                    let new_column_initial = default_value
                        .clone()
                        .unwrap_or(crate::executor::Value::Null);
                    let mut scan = DataScanExecutor::new(
                        old_meta.clone(),
                        self.database.buffer_pool.clone(),
                        None,
                        None,
                        None,
                        Some(self.database.transaction_manager.clone()),
                    );
                    while let Some(item) = scan.next().await? {
                        let ExecResult::Row(values) = item else {
                            continue;
                        };
                        let mut full_row = values;
                        full_row.push(new_column_initial.clone());
                        InsertExecutor::evaluate_check_gate(
                            compiled_checks,
                            &full_row,
                            old_meta.name.as_str(),
                            &wide_columns,
                        )?;
                    }
                }
                // MS65 Iter003（T11/R12/S25）：存量行唯一性 / PK 校验——spawn
                // 之前（此刻未写任何目录页/数据页，违反 = 零副作用点名错误）。
                // 新列初值 = 声明 DEFAULT 或 NULL；所有存量行初值相同 ⇒ 校验
                // 判据 = live 行数与初值空性：UNIQUE 非 NULL 初值 × ≥2 行必然
                // 重复（A11 按校验判定，不特判 DEFAULT 语义）、PRIMARY KEY
                // NULL 初值违反主键（既有 NullConstraintViolation 族）、非
                // NULL × ≥2 行必然重复（既有 DuplicateKey 族）。键类型非法由
                // 计划期 DEFAULT 校验前置排除；回填残余不可容纳值不入树
                // （CREATE INDEX 回填同款）。空表零行自然通过。键位类型/NaN
                // 门由写口统一入口持续承载，不在此重复。
                if *unique || *primary_key {
                    let old_meta = self.database.table_manager.get_table(&node.table_name).await?;
                    let new_column_initial = default_value
                        .clone()
                        .unwrap_or(crate::executor::Value::Null);
                    let mut live_rows = 0usize;
                    let mut scan = DataScanExecutor::new(
                        old_meta.clone(),
                        self.database.buffer_pool.clone(),
                        None,
                        None,
                        None,
                        Some(self.database.transaction_manager.clone()),
                    );
                    while let Some(item) = scan.next().await? {
                        let ExecResult::Row(_) = item else {
                            continue;
                        };
                        live_rows += 1;
                    }
                    if *primary_key && new_column_initial.is_null() && live_rows >= 1 {
                        return Err(crate::storage::StorageError::NullConstraintViolation {
                            column: column_name.clone(),
                        });
                    }
                    if !new_column_initial.is_null() && live_rows >= 2 {
                        return Err(crate::storage::StorageError::DuplicateKey);
                    }
                }
                // MS65 Iter003（T12/R13/S26）：FK 存量行引用存在性校验——父表
                // TOCTOU 复检 + 父列序号解析（create_table 建表臂先例同型：
                // 此刻未写任何目录页，父表漂移 = 计划期「父表存在」前提失效，
                // 点名拒绝零副作用）。存量初值 = DEFAULT 或 NULL，全部行同值
                // ⇒ 判据 = live 行数与初值：NULL 豁免（A3 既有 FK 门语义）；
                // 非 NULL × ≥1 行 → 初值经父表被引用索引存在性核验（键派生
                // 入口与写口门同源——键字节只含类型族标签与规范字节，子列
                // 长度注记不入键）。
                let mut resolved_foreign_keys: Vec<crate::storage::catalog::CatalogForeignKey> =
                    Vec::with_capacity(foreign_keys.len());
                if !foreign_keys.is_empty() {
                    let old_meta = self
                        .database
                        .table_manager
                        .get_table(&node.table_name)
                        .await?;
                    let new_column_initial = default_value
                        .clone()
                        .unwrap_or(crate::executor::Value::Null);
                    let mut live_rows = 0usize;
                    let mut scan = DataScanExecutor::new(
                        old_meta.clone(),
                        self.database.buffer_pool.clone(),
                        None,
                        None,
                        None,
                        Some(self.database.transaction_manager.clone()),
                    );
                    while let Some(item) = scan.next().await? {
                        let ExecResult::Row(_) = item else {
                            continue;
                        };
                        live_rows += 1;
                    }
                    for fk in foreign_keys {
                        let parent_meta = self
                            .database
                            .table_manager
                            .get_table(&fk.parent_table)
                            .await
                            .map_err(|_| {
                                crate::storage::StorageError::TableNotFound(fk.parent_table.clone())
                            })?;
                        let mut parent_columns = Vec::with_capacity(fk.parent_columns.len());
                        for parent_col in &fk.parent_columns {
                            let idx = parent_meta
                                .columns
                                .iter()
                                .position(|(col, _)| col == parent_col)
                                .ok_or_else(|| {
                                    crate::storage::StorageError::Internal(format!(
                                        "alter add column: foreign key '{}' parent column '{}' not in table '{}'",
                                        fk.name, parent_col, fk.parent_table
                                    ))
                                })?;
                            parent_columns.push(idx as u32);
                        }
                        let parent_ordinals: Vec<usize> =
                            parent_columns.iter().map(|&i| i as usize).collect();
                        let index =
                            super::foreign_key::fk_parent_index(&parent_meta, &parent_ordinals)?;
                        if !new_column_initial.is_null() && live_rows >= 1 {
                            let Some(key) = crate::executor::Value::derive_index_key(
                                std::slice::from_ref(&storage_type),
                                std::slice::from_ref(&new_column_initial),
                            ) else {
                                return Err(crate::storage::StorageError::InvalidKeyValue {
                                    column: column_name.clone(),
                                    reason: "NaN is not a valid key value".to_string(),
                                });
                            };
                            let exists = super::foreign_key::parent_row_exists(
                                &parent_meta,
                                &index,
                                &parent_ordinals,
                                &self.database.buffer_pool,
                                &key,
                                std::slice::from_ref(&new_column_initial),
                            )
                            .await?;
                            if !exists {
                                return Err(crate::storage::StorageError::ForeignKeyViolation {
                                    table: node.table_name.clone(),
                                    constraint: fk.name.clone(),
                                    detail: format!("{column_name} = {new_column_initial}"),
                                });
                            }
                        }
                        resolved_foreign_keys.push(crate::storage::catalog::CatalogForeignKey {
                            name: fk.name.clone(),
                            columns: vec![old_meta.columns.len() as u32],
                            parent_table: fk.parent_table.clone(),
                            parent_columns,
                            on_delete: fk.on_delete,
                            on_update: fk.on_update,
                        });
                    }
                }
                // 加列放进独立任务。语句 future 只等结果通道；丢弃它会关掉接收端，
                // 任务继续做提交或回退，不随这次丢弃取消。
                let table_manager = std::sync::Arc::clone(&self.database.table_manager);
                let table_name = node.table_name.clone();
                let column_name = column_name.clone();
                let not_null = *not_null;
                let unique = *unique;
                let primary_key = *primary_key;
                let default_value = default_value.clone();
                let checks = checks.clone();
                let path = self.database.path().to_path_buf();
                let (tx, rx) = tokio::sync::oneshot::channel();
                std::mem::drop(tokio::spawn(async move {
                    let _ = table_manager
                        .alter_add_column(
                            &table_name,
                            &column_name,
                            storage_type,
                            not_null,
                            unique,
                            primary_key,
                            default_value,
                            &resolved_foreign_keys,
                            &checks,
                            &path,
                            tx,
                        )
                        .await;
                }));
                match rx.await {
                    Ok(Ok(())) => Ok(Some(ExecResult::AffectedRows(0))),
                    Ok(Err(error)) => Err(error),
                    Err(_closed) => Err(crate::storage::StorageError::Internal(
                        "ADD COLUMN ended before reporting a result".to_string(),
                    )),
                }
            }
            // MS65 Iter000（T1/R1）：ADD CONSTRAINT … CHECK——存量行校验内联
            // 在本语句执行器（先例 AddColumn 臂 `:85-113` 同型：此刻未写任何
            // 目录页/数据页，违反 = 零副作用点名错误；旧 meta 的语句快照取
            // 全部可见行——窄化在途时扫描 `ensure_readable` 明确拒绝；行宽即
            // 旧宽行，无新列补位）。编译拒绝已在计划期发生，这里只对存量行
            // 求值新约束三值门（既有约束由三写口门持续维护，不重评）。
            crate::executor::AlterTableOp::AddCheck {
                checks,
                compiled_checks,
            } => {
                if !compiled_checks.is_empty() {
                    let old_meta = self.database.table_manager.get_table(&node.table_name).await?;
                    let columns = old_meta.columns.clone();
                    let mut scan = DataScanExecutor::new(
                        old_meta.clone(),
                        self.database.buffer_pool.clone(),
                        None,
                        None,
                        None,
                        Some(self.database.transaction_manager.clone()),
                    );
                    while let Some(item) = scan.next().await? {
                        let ExecResult::Row(values) = item else {
                            continue;
                        };
                        InsertExecutor::evaluate_check_gate(
                            compiled_checks,
                            &values,
                            old_meta.name.as_str(),
                            &columns,
                        )?;
                    }
                }
                // 目录写段入 spawn 任务（AddColumn 先例：语句 future 只等结果
                // 通道；丢弃它不取消目录写任务——提交或补偿由任务完成）。
                let table_manager = std::sync::Arc::clone(&self.database.table_manager);
                let table_name = node.table_name.clone();
                let checks = checks.clone();
                let path = self.database.path().to_path_buf();
                let (tx, rx) = tokio::sync::oneshot::channel();
                std::mem::drop(tokio::spawn(async move {
                    let _ = table_manager
                        .alter_add_check(&table_name, &checks, &path, tx)
                        .await;
                }));
                match rx.await {
                    Ok(Ok(())) => Ok(Some(ExecResult::AffectedRows(0))),
                    Ok(Err(error)) => Err(error),
                    Err(_closed) => Err(crate::storage::StorageError::Internal(
                        "ADD CONSTRAINT ended before reporting a result".to_string(),
                    )),
                }
            }
            // MS65 Iter002（T8–T10/R9–R11）：RENAME TO——零数据面目录改名（数
            // 据页、树根、页链、索引条目全部不动），目录改写段入 spawn 任务（
            // DropConstraint 臂同型纪律：语句 future 丢弃不取消目录写任务——
            // 提交或补偿由任务完成）。T10：隐式事务承载意图记录——意图与
            // `CommitTxn` 在同一次持久化中落地（恢复期只有已提交意图发布收敛，
            // 提交点未达的意图自然失效——S23 两态的判定基础）。
            crate::executor::AlterTableOp::RenameTable { new_name } => {
                let old = node.table_name.clone();
                let new_name = new_name.clone();
                let new_name_copy = new_name.clone();
                // 同名 no-op（A8）：计划期 old==new 判定成立的执行臂直接成功
                // 返回——零目录触碰、零副作用；`bump_schema_version` 由直包臂
                // 照常执行（缓存失效面与普通 ALTER 一致）。
                if new_name == old {
                    return Ok(Some(ExecResult::AffectedRows(0)));
                }
                // MS65 Iter002 rework（T10-R2/D18）：pending 改名名守卫（加性
                // 前置，既有同名 no-op 与 DuplicateTable 面零改动）。目标名
                // 命中「已提交未收敛」改名登记的旧名集合 ⇒ 拒绝——同名复用
                // 会让恢复收敛 / checkpoint 发布按名解析歧义（D18；多意图链
                // 窗口内新名回用旧名同面）。
                if self
                    .database
                    .table_manager
                    .name_is_pending_rename(&new_name)
                {
                    return Err(crate::storage::StorageError::PendingRenameName(
                        new_name.clone(),
                    ));
                }

                // TOCTOU 复检（create_view.rs:61 先例同型）：plan 后、执行前
                // 注册表/视图集合可能变化。跨基表与视图的名称唯一性在此双向
                // 闭合（名称空间共享 A8）——目标名被占用即零副作用点名拒绝。
                if self
                    .database
                    .table_manager
                    .get_table(&new_name)
                    .await
                    .is_ok()
                    || self.database.views.read().await.contains_key(&new_name)
                {
                    return Err(crate::storage::StorageError::DuplicateTable(new_name));
                }

                // 隐式事务（DropColumn 臂先例）：意图记录的 tx 归属 + 提交点
                // 后的「已提交未收敛」登记输入。被放弃的上一条隐式语句先回收
                //（MS34 Iter000 T01 纪律同型）。
                self.database
                    .reclaim_abandoned_implicit_transactions()
                    .await
                    .map_err(|e| {
                        crate::storage::StorageError::ExecutionError(format!(
                            "Reclaim failed: {}",
                            e
                        ))
                    })?;
                let tx = self.database.transaction_manager.begin().await;
                let tx_id = tx.id();
                let _gate_lease = self
                    .statement_gate
                    .take()
                    .map(|gate| {
                        self.database
                            .register_auto_commit_write_gates(tx_id, vec![gate], None)
                    });
                let mut guard = self.database.implicit_tx_guard(tx_id);

                let table_manager = std::sync::Arc::clone(&self.database.table_manager);
                let wal = self.database.wal_buffer.clone();
                let path = self.database.path().to_path_buf();
                let (tx_ch, rx) = tokio::sync::oneshot::channel();
                std::mem::drop(tokio::spawn(async move {
                    let _ = table_manager
                        .rename_table(&old, &new_name, tx_id, wal, &path, tx_ch)
                        .await;
                }));
                match rx.await {
                    // 目录改写成功：提交隐式事务（意图随 CommitTxn 同批持久化
                    // 落地——恢复期据此判定已提交并收敛），解除语句守卫，同步
                    // 登记「已提交未收敛确认」意图（checkpoint 截断前先收敛
                    // ——登记与提交之间无让出点，窄化先例 :318-324 同型），
                    // 最后同步步 4 的内存面（引用旧名的视图 `ViewMeta.sql`
                    // 就地更新；TableManager 不持有 views，执行器臂协调）。
                    Ok(Ok(renamed_views)) => {
                        let tx_tables = self.database.resolve_tx_tables(tx_id).await;
                        self.database.commit_tx_terminal(tx, tx_tables).await?;
                        guard.disarm();
                        self.database
                            .table_manager
                            .register_committed_rename(&node.table_name, &new_name_copy);
                        if !renamed_views.is_empty() {
                            let mut views = self.database.views.write().await;
                            for (name, sql) in renamed_views {
                                if let Some(meta) = views.get_mut(&name) {
                                    meta.sql = sql;
                                }
                            }
                        }
                        Ok(Some(ExecResult::AffectedRows(0)))
                    }
                    Ok(Err(error)) => {
                        let aborted = self
                            .database
                            .transaction_manager
                            .abort(
                                tx,
                                &self.database.buffer_pool,
                                &std::collections::HashMap::new(),
                            )
                            .await
                            .is_ok();
                        // 中止失败时保留登记项——下一个触发点重试回收。
                        if aborted {
                            self.database.release_terminal_write_gates(tx_id);
                            guard.disarm();
                        }
                        Err(error)
                    }
                    Err(_closed) => Err(crate::storage::StorageError::Internal(
                        "RENAME TO ended before reporting a result".to_string(),
                    )),
                }
            }
            // MS65 Iter000（T2/R2）：DROP CONSTRAINT——零数据面改动（无行重写、
            // 无索引改动、无隐式事务），目录写段入 spawn 任务（AddCheck 臂同型
            // 纪律：语句 future 丢弃不取消目录写任务）。
            crate::executor::AlterTableOp::DropConstraint { name } => {
                let table_manager = std::sync::Arc::clone(&self.database.table_manager);
                let table_name = node.table_name.clone();
                let name = name.clone();
                let path = self.database.path().to_path_buf();
                let (tx, rx) = tokio::sync::oneshot::channel();
                std::mem::drop(tokio::spawn(async move {
                    let _ = table_manager
                        .alter_drop_check(&table_name, &name, &path, tx)
                        .await;
                }));
                match rx.await {
                    Ok(Ok(())) => Ok(Some(ExecResult::AffectedRows(0))),
                    Ok(Err(error)) => Err(error),
                    Err(_closed) => Err(crate::storage::StorageError::Internal(
                        "DROP CONSTRAINT ended before reporting a result".to_string(),
                    )),
                }
            }
            crate::executor::AlterTableOp::DropColumn {
                column_name,
                surviving_checks,
            } => {
                // MS65 Iter001（T7）：FK 键列执行臂防御复检——计划臂已经
                // builder 通道拒绝；直呼/漂移防御在此（窄化事务开启之前，
                // 零副作用）。子列面查本表 FK 声明，父列面查消费 FK 反查；
                // 错误面走 `DependentObjectsExist` 2BP01（D13）。
                {
                    let meta = self
                        .database
                        .table_manager
                        .get_table(&node.table_name)
                        .await?;
                    let col_index = meta
                        .columns
                        .iter()
                        .position(|(name, _)| name == column_name);
                    if let Some(idx) = col_index {
                        if let Some(fk) = meta
                            .foreign_keys
                            .iter()
                            .find(|fk| fk.columns.contains(&idx))
                        {
                            return Err(crate::storage::StorageError::DependentObjectsExist {
                                object: format!("{}.{}", meta.name, column_name),
                                dependents: fk.name.clone(),
                            });
                        }
                        let consumers = self
                            .database
                            .table_manager
                            .referencing_foreign_keys(&meta.name)
                            .await;
                        if let Some((child, _fk)) = consumers
                            .iter()
                            .find(|(_, fk)| fk.parent_columns.contains(&idx))
                        {
                            return Err(crate::storage::StorageError::DependentObjectsExist {
                                object: format!("{}.{}", meta.name, column_name),
                                dependents: child.name.clone(),
                            });
                        }
                    }
                }

                // 隐式事务（D10）：重写 DELETE/INSERT 全在一个事务内提交，
                // 崩溃恢复全有或全无。
                //
                // MS34 Iter000（T01）：回收先于本语句的隐式事务——被放弃的
                // 上一条隐式语句必须在下一条隐式写语句开始之前完成回滚。
                self.database
                    .reclaim_abandoned_implicit_transactions()
                    .await
                    .map_err(|e| {
                        crate::storage::StorageError::ExecutionError(format!(
                            "Reclaim failed: {}",
                            e
                        ))
                    })?;
                let tx = self.database.transaction_manager.begin().await;
                let tx_id = tx.id();
                let _gate_lease = self
                    .statement_gate
                    .take()
                    .map(|gate| {
                        self.database
                            .register_auto_commit_write_gates(tx_id, vec![gate], None)
                    });
                // MS34 Iter000（T01）：语句作用域守卫——语句 future 被放弃时
                // 守卫析构，tx id 记入登记表，由下一个触发点回收；正常提交或
                // 中止成功后显式解除。
                let mut guard = self.database.implicit_tx_guard(tx_id);
                let result = self
                    .database
                    .table_manager
                    .alter_drop_column(
                        &node.table_name,
                        column_name,
                        tx_id,
                        self.database.transaction_manager.clone(),
                        self.database.wal_buffer.clone(),
                        // MS63 Iter003（D13）：存活清单原样透传——窄化布局与
                        // WAL 意图记录经它携带，提交点安装与恢复发布据此更新
                        // 目录约束节。
                        surviving_checks,
                    )
                    .await;
                match result {
                    Ok(pending) => {
                        let tx_tables = self.database.resolve_tx_tables(tx_id).await;
                        self.database.commit_tx_terminal(tx, tx_tables).await?;
                        // 库属隐式事务已提交 → 解除语句作用域守卫。
                        guard.disarm();
                        // change 2026-10-25-ms37-defect-ledger-closure
                        // Iteration 006 / Cycle 000（T6 / M5）：登记「已提交但
                        // 未发布」的窄化意图——checkpoint 据此**不得**让该意图
                        // 随 WAL 截断丢失（截断前先发布在途窄化）。
                        //
                        // 登记是**同步**的：与提交之间没有让出点 ⇒ 不出现「已
                        // 提交但未登记」的窗口。
                        self.database
                            .table_manager
                            .register_committed_narrowing(&pending);
                        // change 2026-10-24-open-defect-batch-storage-ddl-legacy-evidence
                        // Iteration 003（T10）：测试支撑注入点——布防时把语句停在
                        // 「提交完成 → 目录应用」窗口内（未布防 ⇒ 立即返回，零
                        // 行为变化）。窄化行此时已提交可见而目录仍是旧布局，
                        // ISS25 的错读窗口由此可被测试真实观测。
                        crate::executor::ddl_commit_window::pause_at_ddl_commit_window(
                            self.database.path(),
                        )
                        .await;
                        // ISS21 / D5：目录窄化在提交点之后生效——提交完成前
                        // 目录仍是旧布局，被放弃/失败的语句不留目录面变更。
                        self.database
                            .table_manager
                            .apply_column_drop(&pending)
                            .await?;
                        Ok(Some(ExecResult::AffectedRows(0)))
                    }
                    Err(e) => {
                        let aborted = self
                            .database
                            .transaction_manager
                            .abort(
                                tx,
                                &self.database.buffer_pool,
                                &std::collections::HashMap::new(),
                            )
                            .await
                            .is_ok();
                        // 中止失败时保留登记项——下一个触发点重试回收。
                        if aborted {
                            self.database.release_terminal_write_gates(tx_id);
                            guard.disarm();
                        }
                        Err(e)
                    }
                }
            }
        }
    }
}
