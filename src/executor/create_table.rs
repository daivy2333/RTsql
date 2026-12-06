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

        // MS65 Iter001（D5）：FK 父表 TOCTOU 执行期复检 + 列序号解析（计划
        // 期经 builder 通道判定的同名矩阵在语句与执行之间仍可能漂移；父表
        // 在本臂取不到即计划期「父表存在」前提失效，点名拒绝零副作用——
        // 此刻尚未写任何目录页/数据页）。自引用声明的父列按本新表列清单
        // 解析（父表即本语句正在建的表）；列名失配点名 Internal（计划期
        // 类型/存在矩阵已验证，漂移属内部一致性破坏）。解析产物为列序号
        // 形态（CatalogForeignKey），随目录 FK 尾段持久。
        let mut foreign_keys = Vec::with_capacity(node.foreign_keys.len());
        for fk in &node.foreign_keys {
            let mut child_columns = Vec::with_capacity(fk.columns.len());
            for name in &fk.columns {
                let idx = columns
                    .iter()
                    .position(|(col, ..)| col == name)
                    .ok_or_else(|| {
                        StorageError::Internal(format!(
                            "create_table: foreign key '{}' column '{}' not in table '{}'",
                            fk.name, name, node.table_name
                        ))
                    })?;
                child_columns.push(idx as u32);
            }
            let parent_columns_resolved: Vec<u32> = if fk.parent_table == node.table_name {
                let mut resolved = Vec::with_capacity(fk.parent_columns.len());
                for name in &fk.parent_columns {
                    let idx = columns
                        .iter()
                        .position(|(col, ..)| col == name)
                        .ok_or_else(|| {
                            StorageError::Internal(format!(
                                "create_table: foreign key '{}' parent column '{}' not in self-referenced table '{}'",
                                fk.name, name, node.table_name
                            ))
                        })?;
                    resolved.push(idx as u32);
                }
                resolved
            } else {
                let parent_meta = self
                    .database
                    .table_manager
                    .get_table(&fk.parent_table)
                    .await
                    .map_err(|_| StorageError::TableNotFound(fk.parent_table.clone()))?;
                let mut resolved = Vec::with_capacity(fk.parent_columns.len());
                for name in &fk.parent_columns {
                    let idx = parent_meta
                        .columns
                        .iter()
                        .position(|(col, _)| col == name)
                        .ok_or_else(|| {
                            StorageError::Internal(format!(
                                "create_table: foreign key '{}' parent column '{}' not in table '{}'",
                                fk.name, name, fk.parent_table
                            ))
                        })?;
                    resolved.push(idx as u32);
                }
                resolved
            };
            foreign_keys.push(crate::storage::catalog::CatalogForeignKey {
                name: fk.name.clone(),
                columns: child_columns,
                parent_table: fk.parent_table.clone(),
                parent_columns: parent_columns_resolved,
                on_delete: fk.on_delete,
                on_update: fk.on_update,
            });
        }

        // 调用 TableManager::create_table_with_constraints。MS63（D8）：建表
        // 声明提取的 CHECK 约束文本清单随第六参数透传 TableMeta.checks。
        // MS66（D5/D6）：组合 UNIQUE 约束列名清单随第七参数透传，承载面
        // 登记进 catalog 扩展唯一约束节。MS65（D4）：外键清单（列序号形态）
        // 随第八参数透传，承载面随 catalog FK 尾段持久。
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
                foreign_keys,
            )
            .await?;

        Ok(Some(ExecResult::AffectedRows(0)))
    }
}
