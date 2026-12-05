//! CreateTableExecutor - 执行 CREATE TABLE 物理计划

use crate::database::Database;
use crate::executor::{ExecResult, Executor, PhysicalPlan};
use crate::storage::{Result, StorageError};
use std::sync::Arc;

/// CREATE TABLE 执行器
pub struct CreateTableExecutor {
    plan: PhysicalPlan,
    database: Arc<Database>,
    executed: bool,
}

impl CreateTableExecutor {
    /// 创建新的 CreateTableExecutor
    pub fn new(plan: PhysicalPlan, database: Arc<Database>) -> Self {
        Self {
            plan,
            database,
            executed: false,
        }
    }
}

#[async_trait::async_trait]
impl Executor for CreateTableExecutor {
    async fn next(&mut self) -> Result<Option<ExecResult>> {
        if self.executed {
            return Ok(None);
        }

        self.executed = true;

        // 提取 CreateTableNode
        let node = match &self.plan {
            PhysicalPlan::CreateTable(node) => node,
            _ => panic!("CreateTableExecutor requires CreateTableNode"),
        };

        // 检查表是否已存在
        if self.database.table_manager.table_exists(&node.table_name) {
            return Err(StorageError::TableAlreadyExists(node.table_name.clone()));
        }

        // 转换 ColumnDef -> (name, type, not_null, unique, default)。约束经
        // to_schema_column 既有解析取得；PRIMARY KEY 不在此通道（planner 对
        // PK 列不产出 Unique 约束，pk 独立持久化于 catalog pk_column）。
        // MS24 Iteration 000 (D1)：DEFAULT 字面量经第 5 元素透传
        // create_table_with_constraints，persist 进 catalog 列行尾段。
        let columns: Vec<(
            String,
            crate::storage::page_format::ColumnType,
            bool,
            bool,
            Option<crate::executor::Value>,
        )> = node
            .columns
            .iter()
            .map(|col| {
                let schema_col = col.to_schema_column();
                let (name, col_type) = schema_col.to_tuple();
                (
                    name,
                    col_type,
                    schema_col.not_null,
                    schema_col.unique,
                    schema_col.default_value,
                )
            })
            .collect();

        // 确定主键列
        let pk = match &node.primary_key {
            Some(pk) => pk.clone(),
            None => {
                // 如果没有指定主键，使用第一列作为主键
                columns
                    .first()
                    .map(|(name, _, _, _, _)| name.clone())
                    .unwrap_or_else(|| "id".to_string())
            }
        };

        // MS61 Iteration 001（T5-b/D6）：planner 位置校验保证 auto_increment_
        // column 与 primary_key 相等；不等属内部一致性破坏，防御性点名。
        if let Some(ai_col) = &node.auto_increment_column {
            if node.primary_key.as_deref() != Some(ai_col.as_str()) {
                return Err(StorageError::Internal(format!(
                    "create_table: AUTOINCREMENT column '{}' is not the primary key",
                    ai_col
                )));
            }
        }

        // 调用 TableManager::create_table_with_constraints。MS63（D8）：建表
        // 声明提取的 CHECK 约束文本清单随第六参数透传 TableMeta.checks。
        // MS66（D5/D6）：组合 UNIQUE 约束列名清单随第七参数透传，承载面
        // 登记进 catalog 扩展唯一约束节。
        self.database
            .table_manager
            .create_table_with_constraints(
                &node.table_name,
                columns,
                &pk,
                node.primary_key.is_some(),
                node.auto_increment_column.is_some(),
                node.checks.clone(),
                node.unique_constraints.clone(),
            )
            .await?;

        Ok(Some(ExecResult::AffectedRows(0)))
    }
}
