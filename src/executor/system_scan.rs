//! MS61 Iteration 002 (T6-c/D8): system catalog scan executor.
//!
//! `SELECT … FROM __tables / __columns` 的执行臂：系统行在**执行期**从当前
//! catalog 取（S20 新鲜度——非快照、非物化），转换为本 Cycle 虚拟注册清单
//! （`pipeline.rs::register_system_catalog`）定义的列序。两表只读：本执行器
//! 只产出 `ExecResult::Row`，无写通道。

use std::collections::HashSet;
use std::sync::Arc;

use crate::executor::value::Value;
use crate::executor::{apply_projection, ExecResult, Executor};
use crate::storage::catalog::{Catalog, CatalogKind};
use crate::storage::Result;

/// 系统目录扫描执行器——一次性物化行集后逐行产出（目录行集小且需多次
/// 异步 catalog 读，构造期取齐使 `next` 无 IO）。
pub struct SystemScanExecutor {
    rows: std::vec::IntoIter<Vec<Value>>,
    projection: Vec<usize>,
}

/// 扫描一个系统目录表。`table_name` 是计划期虚拟注册的系统名（调用点的
/// Scan 臂拦截保证精确匹配；其余名字不可达此处）。
impl SystemScanExecutor {
    pub async fn scan(catalog: &Arc<Catalog>, table_name: &str) -> Result<Self> {
        let rows = if table_name == crate::storage::TABLES_SYSTEM_NAME {
            Self::tables_rows(catalog).await?
        } else {
            Self::columns_rows(catalog).await?
        };
        Ok(Self {
            rows: rows.into_iter(),
            projection: Vec::new(),
        })
    }

    /// 输出投影（全 schema 列 index，按 SELECT 列表顺序）。空 = 恒等，
    /// 与 `ScanExecutor::with_projection` 同语义（内联裁剪）。
    pub fn with_projection(mut self, projection: Vec<usize>) -> Self {
        self.projection = projection;
        self
    }

    /// `__tables` 行集：基表/视图每目录行一行。同名去重沿用
    /// `scan_tables` 既有收敛（最高 logical id 胜出）；名称空间共享使
    /// 同名表/视图不可共存，本处的「基表优先于视图」是该语义的防御性
    /// 表达（与 `rtsql schema` 列表语义一致）。列序以
    /// `register_system_catalog` 清单为准：
    /// `name, kind, pk_column, column_count, explicit_primary_key,
    /// auto_increment, view_sql`。
    async fn tables_rows(catalog: &Arc<Catalog>) -> Result<Vec<Vec<Value>>> {
        let all = catalog.scan_tables().await?;
        let views = catalog.scan_views().await?;

        let mut rows = Vec::new();
        let mut emitted: HashSet<&str> = HashSet::new();
        for row in all.iter().filter(|r| r.kind == CatalogKind::Table) {
            emitted.insert(row.table_name.as_str());
            // 基表 column_count 逐表取 `scan_columns` 长度——catalog 是
            // 唯一事实源（目录页小，O(n²) 是 v1 已接受成本，design D8）。
            let column_count = catalog.scan_columns(&row.table_name).await?.len() as i64;
            rows.push(vec![
                Value::String(row.table_name.clone()),
                Value::String("table".to_string()),
                Value::String(row.pk_column.clone()),
                Value::Int(column_count),
                Value::Bool(row.explicit_primary_key),
                Value::Bool(row.auto_increment),
                Value::Null,
            ]);
        }
        // 视图行：pk_column/column_count 为 NULL（视图无列行——诚实于
        // 「不存在声明」）、explicit_primary_key/auto_increment 恒 false、
        // view_sql 非空。
        for view in &views {
            if !emitted.insert(view.table_name.as_str()) {
                continue;
            }
            rows.push(vec![
                Value::String(view.table_name.clone()),
                Value::String("view".to_string()),
                Value::Null,
                Value::Null,
                Value::Bool(view.explicit_primary_key),
                Value::Bool(view.auto_increment),
                match &view.view_sql {
                    Some(sql) => Value::String(sql.clone()),
                    None => Value::Null,
                },
            ]);
        }
        Ok(rows)
    }

    /// `__columns` 行集：每个基表的列行按声明序展开。列序以
    /// `register_system_catalog` 清单为准：
    /// `table_name, column_index, column_name, column_type, not_null,
    /// unique, default_value`。
    async fn columns_rows(catalog: &Arc<Catalog>) -> Result<Vec<Vec<Value>>> {
        let all = catalog.scan_tables().await?;
        let mut rows = Vec::new();
        for table in all.iter().filter(|r| r.kind == CatalogKind::Table) {
            for col in catalog.scan_columns(&table.table_name).await? {
                rows.push(vec![
                    Value::String(col.table_name),
                    Value::Int(col.column_index as i64),
                    Value::String(col.column_name),
                    // T6-a 单源：类型名唯一权威在 `page_format::ColumnType`
                    Value::String(col.column_type.sql_name()),
                    Value::Bool(col.not_null),
                    Value::Bool(col.unique),
                    match col.default_value {
                        None => Value::Null,
                        Some(v) => Value::String(default_literal_text(&v)),
                    },
                ]);
            }
        }
        Ok(rows)
    }
}

#[async_trait::async_trait]
impl Executor for SystemScanExecutor {
    async fn next(&mut self) -> Result<Option<ExecResult>> {
        match self.rows.next() {
            None => Ok(None),
            Some(row) => Ok(Some(ExecResult::Row(apply_projection(&self.projection, row)))),
        }
    }
}

/// MS61 Iteration 002 (T6-c/D8)：声明 DEFAULT 字面量的文本渲染——镜像
/// `cli::lifecycle::sql_literal` 的语义（Null→NULL、Bool→TRUE/FALSE、数值
/// 原样、String→单引号 + `''` 转义、Blob→`X'hex'`、日期族→值文本单引号
/// 包裹），不依赖 cli 模块。
fn default_literal_text(v: &Value) -> String {
    match v {
        Value::Null => "NULL".to_string(),
        Value::Bool(true) => "TRUE".to_string(),
        Value::Bool(false) => "FALSE".to_string(),
        Value::Int(n) => n.to_string(),
        Value::Float(f) => f.to_string(),
        Value::Decimal(bytes) => {
            let (coefficient, scale) = crate::executor::value::unpack_decimal(bytes);
            crate::executor::value::format_decimal(coefficient, scale)
        }
        Value::String(s) => format!("'{}'", s.replace('\'', "''")),
        Value::Blob(bytes) => {
            format!("X'{}'", crate::executor::value::format_blob_hex(bytes))
        }
        // 日期族：DA5 值文本单引号包裹（与 dump 的 TypedString 往返同族）
        Value::Date(d) => {
            format!("'{}'", crate::executor::datetime::format_date(*d))
        }
        Value::Timestamp(t) => {
            format!("'{}'", crate::executor::datetime::format_timestamp(*t))
        }
    }
}
