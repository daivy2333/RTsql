//! 库模式 dump/restore 入口的实现下沉（MS66 Iteration 004，D11）。
//!
//! 导出链（catalog 表序 → 链预检告警 → DDL 渲染 → SELECT 行集 → 字面量
//! 渲染）与导入链（空库判定 → 整段解析 → 逐条 plan/execute auto-commit →
//! 失败即停）原来整段活在 `cli::lifecycle` 的 `cli` feature 门控内；本模块
//! 把实现下沉到不受 feature 门控的核心层，CLI 与库入口（[`crate::database::
//! Database::dump_sql`] / [`crate::database::Database::restore_sql`]）转调
//! 同一实现——「与 CLI 一致」由共用同一实现构造成立，不建两套行为对照。
//!
//! 本模块不依赖 `cli` feature 独有依赖（clap/csv/ExitStatus/emit_*）：导出
//! 以文本片段交付调用方，由调用方决定 stdout（CLI）或返回值拼装（库）；
//! 导入以 crate 内分类错误形态交付，`Database::restore_sql`（`database.rs`
//! 委托方法）按 A9 摊平为 `SqlError`，CLI 消费分类形态映射 `ExitStatus`。
//! 渲染词表与转义规则自 `cli::lifecycle` 原样迁移，逐字节不变。

use crate::database::Database;
use crate::pipeline::{execute_stage, parse_stage, plan_stage};
use crate::result::{value_to_json, SqlError, SqlOutcome};
use crate::storage::catalog::{Catalog, CatalogColumnRow, CatalogKind, CatalogRow};
use crate::storage::page_format::ColumnType;
use std::collections::HashMap;

/// 库导出结果（A6）：`sql` 与 `rtsql dump` 标准输出逐字节一致（catalog 表
/// 序、视图不进、CREATE + INSERT 逐条各带行尾换行）；断链告警按表序收集进
/// `warnings`，不进 `sql`。空库 → 空 `sql`、零告警。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DumpOutput {
    /// 导出 SQL 文本：每个片段（CREATE TABLE / INSERT）各带行尾换行，与
    /// CLI `emit_stdout`（文本 + `\n`）逐字节一致。
    pub sql: String,
    /// 断链告警（表序）：文本与 CLI stderr 告警同形同源。
    pub warnings: Vec<String>,
}

/// 导出片段：告警与 SQL 文本按流内顺序交错——告警先于其所属表的 stdout
/// 片段（保持现有 CLI 流内顺序）。库入口折叠为 [`DumpOutput`]，CLI 逐片段
/// 写 stderr/stdout。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DumpFragment {
    /// 断链告警（CLI 写 stderr；库面收进 `warnings`）。
    Warning(String),
    /// 一行导出 SQL（CREATE TABLE 或 INSERT；CLI 经 `emit_stdout` 补行尾
    /// 换行；库面拼装时同样补 `\n`）。
    Sql(String),
}

/// 库导出入口的实现体（A6/A8）：`Database::dump_sql` 委托。库入口本身不
/// 产生 I/O 副作用——告警随返回值交付，不写 stderr。
pub(crate) async fn dump_sql_output(db: &Database) -> Result<DumpOutput, SqlError> {
    let fragments = dump_fragments(db).await?;
    let mut sql = String::new();
    let mut warnings = Vec::new();
    for fragment in fragments {
        match fragment {
            DumpFragment::Warning(warning) => warnings.push(warning),
            DumpFragment::Sql(text) => {
                sql.push_str(&text);
                sql.push('\n');
            }
        }
    }
    Ok(DumpOutput { sql, warnings })
}

/// 导出编排（自 `cli::lifecycle::dump` 原样迁移）：catalog 表序逐基表——
/// 视图行不进 dump（MS21 Iter005 D12/D15）；导出前数据页链完整性预检
/// （Iteration 002 T9），断链不阻断导出：一行告警、继续导出可达部分；
/// `scan_columns` 按 `column_index` 升序 → `create_table_sql` →
/// `select_all_rows` → 逐行 INSERT。错误面（[`SqlError`]，sqlstate 不作
/// 承诺——现状 dump 错误无分类）与 CLI 文案逐字节一致：`failed to scan
/// catalog: {e}`、`failed to inspect table {t}: {e}`、`failed to dump table
/// {t}: ...`。
pub(crate) async fn dump_fragments(db: &Database) -> Result<Vec<DumpFragment>, SqlError> {
    let catalog = db.table_manager.catalog();
    let tables = catalog.scan_tables().await.map_err(|e| SqlError {
        message: format!("failed to scan catalog: {}", e),
        sqlstate: None,
    })?;
    let mut fragments = Vec::new();
    // MS65 Iter001（T7/D12）：FK 渲染的父列名解析表——导出一次构建（无 FK
    // 库为空表零扫描）。
    let parent_columns = fk_parent_column_names(catalog, &tables).await.map_err(|e| SqlError {
        message: format!("failed to scan catalog: {}", e),
        sqlstate: None,
    })?;
    for table in tables.into_iter().filter(|t| t.kind == CatalogKind::Table) {
        // Iter 002 T9（change 2026-09-30-catalog-durability-and-cli-surface）：
        // 导出前数据页链完整性预检（纵深防御——Iteration 000 已根因
        // 修复 catalog 持久化，此处覆盖存量损坏形态）。断链不阻断
        // 导出：一行告警，继续导出可达部分。
        let chain = db
            .table_manager
            .data_chain_status(&table.table_name)
            .await
            .map_err(|e| SqlError {
                message: format!("failed to inspect table {}: {}", table.table_name, e),
                sqlstate: None,
            })?;
        if !chain.is_complete() {
            let warning = match chain.terminal {
                Some(terminal) => format!(
                    "warning: table '{}' data page chain is incomplete (catalog tail page {}, chain ends at page {}); backup may be incomplete, database may be damaged",
                    table.table_name, chain.tail.0, terminal.0
                ),
                None => format!(
                    "warning: table '{}' data page chain does not terminate (catalog tail page {}); backup may be incomplete, database may be damaged",
                    table.table_name, chain.tail.0
                ),
            };
            fragments.push(DumpFragment::Warning(warning));
        }
        let mut columns = catalog
            .scan_columns(&table.table_name)
            .await
            .map_err(|e| SqlError {
                message: format!("failed to scan catalog: {}", e),
                sqlstate: None,
            })?;
        columns.sort_by_key(|col| col.column_index);
        fragments.push(DumpFragment::Sql(create_table_sql(
            &table,
            &columns,
            &parent_columns,
        )));
        let rows = select_all_rows(db, &table.table_name).await?;
        for row in rows {
            // MS13 T5: 日期族列输出类型化字面量（值已经 value_to_json
            // 渲染为 DA5 字符串）；其余列走既有 sql_literal。行序 =
            // SELECT * 恒等投影 = catalog 列序（column_index 升序）。
            let values: Vec<String> = row
                .iter()
                .zip(columns.iter())
                .map(|(v, col)| match col.column_type {
                    ColumnType::Date | ColumnType::Timestamp => {
                        typed_datetime_literal(v, &col.column_type)
                    }
                    ColumnType::Blob => blob_sql_literal(v),
                    _ => sql_literal(v),
                })
                .collect();
            let insert = format!(
                "INSERT INTO {} VALUES ({});",
                quote_ident(&table.table_name),
                values.join(", ")
            );
            fragments.push(DumpFragment::Sql(insert));
        }
    }
    Ok(fragments)
}

/// `SELECT * FROM <t>` 经 pipeline 三 stage 取行集。表名经 quote_ident
/// 转义后写入扫描 SQL（与 dump CREATE/INSERT 输出面同一转义 helper）：
/// 解析归一化后裸名与带引号拼写汇聚同一 catalog 名，quote_ident 对裸名
/// 无害（"items" 解析回 items），对 catalog 名含引号字符的表（历史带引号
/// 表名的 restore 产物）必需——裸插值会被解析为去引号名而查表失败。
/// SELECT * 恒等投影保证行形状 = schema 列序（MS10-T01 R6，projection_test
/// 锁定）。错误面为 [`SqlError`]（CLI 映射 General exit 1，文案与迁移前
/// 逐字节一致）。
async fn select_all_rows(
    db: &Database,
    table: &str,
) -> Result<Vec<Vec<serde_json::Value>>, SqlError> {
    let sql = format!("SELECT * FROM {}", quote_ident(table));
    let statements = parse_stage(&sql).await.map_err(|e| SqlError {
        message: format!("failed to dump table {}: {}", table, e),
        sqlstate: None,
    })?;
    let Some(stmt) = statements.first() else {
        return Err(SqlError {
            message: format!("failed to dump table {}: empty statement list", table),
            sqlstate: None,
        });
    };
    let stmt_text = stmt.to_string();
    let plan = plan_stage(db, &stmt_text, stmt).await.map_err(|e| SqlError {
        message: format!("failed to dump table {}: {}", table, e),
        sqlstate: None,
    })?;
    match execute_stage(db, plan).await {
        // MS31-T01：查询结果携原生 `Value` 行——dump 的 SQL 字面量面消费 JSON
        // 值，边界转换用与既有执行链同源的 `value_to_json`（逐字节一致）。
        Ok(SqlOutcome::Rows { rows, .. }) => Ok(rows
            .into_iter()
            .map(|row| row.into_iter().map(value_to_json).collect())
            .collect()),
        Err(error) => Err(SqlError {
            message: format!("failed to dump table {}: {}", table, error.message),
            sqlstate: None,
        }),
        Ok(other) => Err(SqlError {
            message: format!("unexpected response while dumping table {}: {:?}", table, other),
            sqlstate: None,
        }),
    }
}

/// 引擎 JSON 值 → SQL 字面量（dump 生成 INSERT 用）。与 planner 字面量解析
/// 往返：Number 先 i64 后 f64（f64 Display 为最短往返表示）；Bool→TRUE/FALSE；
/// String 单引号加倍；Null→NULL。引擎值只产生以上形状（value_to_json 已把
/// 非有限 Float 转 Null），其余 JSON 形状不可达，防御性归为 NULL。
pub(crate) fn sql_literal(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Null => "NULL".to_string(),
        serde_json::Value::Bool(b) => {
            if *b {
                "TRUE".to_string()
            } else {
                "FALSE".to_string()
            }
        }
        serde_json::Value::Number(n) => match n.as_i64() {
            Some(i) => i.to_string(),
            None => n.to_string(),
        },
        serde_json::Value::String(s) => format!("'{}'", s.replace('\'', "''")),
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => "NULL".to_string(),
    }
}

/// MS13 T5：日期族列的类型化字面量（dump 往返 plan 期解析通路）。值已经是
/// DA5 字符串（value_to_json 日期族渲染），包裹 `DATE '...'`/`TIMESTAMP '...'`
/// 后与 `build_insert` 的 TypedString 臂往返；Null 值仍输出 NULL。
pub(crate) fn typed_datetime_literal(v: &serde_json::Value, col_type: &ColumnType) -> String {
    match v {
        serde_json::Value::String(s) => {
            let prefix = match col_type {
                ColumnType::Timestamp => "TIMESTAMP",
                _ => "DATE",
            };
            format!("{} '{}'", prefix, s.replace('\'', "''"))
        }
        _ => sql_literal(v),
    }
}

/// 生成一表的单行 CREATE TABLE DDL（含结尾分号；schema 与 dump 共用）。
///
/// 列序由调用方保证为 column_index 升序。类型映射 Int→INT / Float→FLOAT /
/// Bool→BOOL / `String(_)`→STRING（planner `convert_data_type` 四族归一，restore
/// 后恒等；存储长度不表达）。标识符恒双引号（内部 `"` 加倍）。约束序
/// PRIMARY KEY → NOT NULL → UNIQUE → DEFAULT。MS24 Iter000 (D7)：声明
/// DEFAULT 的列渲染 ` DEFAULT <literal>`（日期族经 `typed_datetime_literal`
/// 包裹、其余 `sql_literal`、`DEFAULT NULL` 字面渲染）——与 planner
/// TypedString/字面量解析臂往返，dump→restore 保真。
pub(crate) fn create_table_sql(
    table: &CatalogRow,
    columns: &[CatalogColumnRow],
    // MS65 Iter001（T7/D12）：FK 渲染的父列名解析表（父表名 → column_index
    // 升序列名清单）。无 FK 表零消费——输出逐字节不变。
    parent_columns: &HashMap<String, Vec<String>>,
) -> String {
    let cols: Vec<String> = columns
        .iter()
        .map(|col| {
            let mut part = format!(
                "{} {}",
                quote_ident(&col.column_name),
                column_type_sql(&col.column_type)
            );
            // change 2026-10-03-practical-core-gaps T3 (R5/D3): render
            // PRIMARY KEY only for INTEGER pk columns — a non-INTEGER pk
            // declaration was never enforced (keyless-row semantics), so
            // emitting it would produce DDL that the plan-time honest-
            // constraint face (T2) rejects. INTEGER pk output unchanged.
            // MS61 Iteration 001 (T5-d/S27): AUTOINCREMENT 表在 PK 之后追加
            // 声明——restore 重放该 DDL 经 planner 消费臂重建标记，往返闭合。
            // 非自增表输出逐字节不变。
            // MS66（T6/S10）：渲染门按 catalog `explicit_primary_key` 判据——
            // 显式主键列一律渲染 PRIMARY KEY（含非 INT 类型；T2 已放开计划期
            // 建表面，restore 重放与运行期唯一性由已交付写路径强制）。隐式
            // 通道（explicit=false）保持 INTEGER 形态渲染，输出逐字节不变
            // （AUTOINCREMENT 门序保证非 INT 主键不可能带 AUTOINCREMENT）。
            if col.column_name == table.pk_column
                && (table.explicit_primary_key || matches!(col.column_type, ColumnType::Int))
            {
                part.push_str(" PRIMARY KEY");
                if table.auto_increment {
                    part.push_str(" AUTOINCREMENT");
                }
            }
            if col.not_null {
                part.push_str(" NOT NULL");
            }
            // MS66 Iter002（T9/D10）：UNIQUE 列标志照原样渲染——非 INT 列级
            // UNIQUE 已随扩展唯一约束节声明、持久并在写路径强制，restore 重放
            // 该 DDL 即重建同面约束（不再有「标志为真但从不索引」的形态）。
            // INTEGER UNIQUE 输出逐字节不变。
            if col.unique {
                part.push_str(" UNIQUE");
            }
            if let Some(default) = &col.default_value {
                let json = crate::result::value_to_json(default.clone());
                let literal = match col.column_type {
                    ColumnType::Date | ColumnType::Timestamp => {
                        typed_datetime_literal(&json, &col.column_type)
                    }
                    _ => sql_literal(&json),
                };
                part.push_str(&format!(" DEFAULT {literal}"));
            }
            part
        })
        .collect();
    let column_names: Vec<&str> = columns.iter().map(|col| col.column_name.as_str()).collect();
    format!(
        "CREATE TABLE {} ({});",
        quote_ident(&table.table_name),
        render_table_body(table, &cols, &column_names, parent_columns)
    )
}

/// MS65 Iter001（T7/D12）：FK 渲染的父列名解析表——全部含 FK 表行的被引用
/// 父表列名清单（column_index 升序）。无 FK 库为空表（渲染零消费、零扫描）。
pub(crate) async fn fk_parent_column_names(
    catalog: &Catalog,
    tables: &[CatalogRow],
) -> Result<HashMap<String, Vec<String>>, crate::storage::StorageError> {
    let mut parents: Vec<String> = Vec::new();
    for row in tables {
        for fk in &row.foreign_keys {
            if !parents.contains(&fk.parent_table) {
                parents.push(fk.parent_table.clone());
            }
        }
    }
    let mut map = HashMap::new();
    for parent in parents {
        let mut cols = catalog.scan_columns(&parent).await?;
        cols.sort_by_key(|col| col.column_index);
        map.insert(parent, cols.into_iter().map(|col| col.column_name).collect());
    }
    Ok(map)
}

/// 列清单 join 后的表体：MS63 Iter003（D11/T8）——持久化 CHECK 约束按
/// 声明序渲染为 `CONSTRAINT "<name>" CHECK (<expr 原文>)`（名字经
/// `quote_ident`，expr 不归一化不重排），插在列清单之后、右括号之前。
/// restore 经 plan_stage 重放该 DDL，由建表具名表级提取臂消费——约束随之
/// 重建（往返幂等依赖 `Expr::to_string()` 的 parse→Display 不动点）。空
/// 清单不产出任何字符：无 CHECK 表输出逐字节不变（S13）。
/// MS66 Iter002（T9/D10）：扩展唯一约束节的组合登记项按登记序渲染为
/// `UNIQUE ("a", "b")`（列名经 `quote_ident`，键列升序）——restore 重放
/// 经组合 UNIQUE 计划携带臂重建同一扩展登记；无组合登记的表输出逐字节
/// 不变。单列标志 UNIQUE 走列级渲染，不经本段。
fn render_table_body(
    table: &CatalogRow,
    cols: &[String],
    column_names: &[&str],
    parent_columns: &HashMap<String, Vec<String>>,
) -> String {
    let mut body = cols.join(", ");
    for constraint in &table.unique_constraints {
        if constraint.columns.len() < 2 {
            continue;
        }
        let names: Vec<String> = constraint
            .columns
            .iter()
            .map(|&c| {
                column_names
                    .get(c as usize)
                    .map(|name| quote_ident(name))
                    .unwrap_or_default()
            })
            .collect();
        body.push_str(&format!(", UNIQUE ({})", names.join(", ")));
    }
    for check in &table.checks {
        body.push_str(&format!(
            ", CONSTRAINT {} CHECK ({})",
            quote_ident(&check.name),
            check.expr
        ));
    }
    // MS65 Iter001（T7/D12）：FK 段按声明序渲染 `CONSTRAINT "<name>"
    // FOREIGN KEY ("<col>"…) REFERENCES "<parent>" ("<pcol>"…)`，仅非默认
    // 声明追加 `ON DELETE/UPDATE <action>`（NO ACTION 为默认省略——保形最
    // 小字节面）。无 FK 表零字符产出（输出逐字节不变）。restore 重放经
    // 计划臂表级 FK 提取臂重建同一声明（父列名缺失时按既有 unique 渲染
    // 的防御形态退化空名——写者面不可达）。
    for fk in &table.foreign_keys {
        let child_names: Vec<String> = fk
            .columns
            .iter()
            .map(|&c| {
                column_names
                    .get(c as usize)
                    .map(|name| quote_ident(name))
                    .unwrap_or_default()
            })
            .collect();
        let parent_names: Vec<String> = parent_columns
            .get(&fk.parent_table)
            .map(|names| {
                fk.parent_columns
                    .iter()
                    .map(|&c| names.get(c as usize).map(|n| quote_ident(n)).unwrap_or_default())
                    .collect()
            })
            .unwrap_or_default();
        body.push_str(&format!(
            ", CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {} ({})",
            quote_ident(&fk.name),
            child_names.join(", "),
            quote_ident(&fk.parent_table),
            parent_names.join(", "),
        ));
        let action_sql = |action: crate::storage::catalog::StoredReferentialAction,
                          clause: &str|
         -> String {
            use crate::storage::catalog::StoredReferentialAction as A;
            match action {
                A::NoAction => String::new(),
                A::Restrict => format!(" ON DELETE {clause}").replace("DELETE", "DELETE").replace("DELETE", if clause == "UPDATE" { "UPDATE" } else { "DELETE" }),
                A::Cascade => format!(" {} CASCADE", clause),
                A::SetNull => format!(" {} SET NULL", clause),
            }
        };
        let _ = action_sql;
        if fk.on_delete != crate::storage::catalog::StoredReferentialAction::NoAction {
            body.push_str(&format!(
                " ON DELETE {}",
                match fk.on_delete {
                    crate::storage::catalog::StoredReferentialAction::Restrict => "RESTRICT",
                    crate::storage::catalog::StoredReferentialAction::Cascade => "CASCADE",
                    crate::storage::catalog::StoredReferentialAction::SetNull => "SET NULL",
                    crate::storage::catalog::StoredReferentialAction::NoAction => unreachable!(),
                }
            ));
        }
        if fk.on_update != crate::storage::catalog::StoredReferentialAction::NoAction {
            body.push_str(&format!(
                " ON UPDATE {}",
                match fk.on_update {
                    crate::storage::catalog::StoredReferentialAction::Restrict => "RESTRICT",
                    crate::storage::catalog::StoredReferentialAction::Cascade => "CASCADE",
                    crate::storage::catalog::StoredReferentialAction::SetNull => "SET NULL",
                    crate::storage::catalog::StoredReferentialAction::NoAction => unreachable!(),
                }
            ));
        }
    }
    body
}

pub(crate) fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// schema/dump DDL 与 stats/profile 输出的列类型渲染——SQL 标准长名
/// （ISS12：INT→INTEGER、STRING→TEXT、BOOL→BOOLEAN；FLOAT/DATE/TIMESTAMP
/// 不变）。解析器接受长名，dump→restore 往返与多代幂等保持。
/// MS61 Iteration 002 (T6-a)：词表单源化到 `page_format::ColumnType::sql_name`，
/// 本函数只转发——cli 三消费面输出逐字节不变。
pub(crate) fn column_type_sql(column_type: &ColumnType) -> String {
    column_type.sql_name()
}

pub(crate) fn blob_sql_literal(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => "NULL".to_string(),
        serde_json::Value::String(hex) => format!("X'{hex}'"),
        other => sql_literal(other),
    }
}

/// restore 空库前置的分类失败（crate 内实现细节，不进库 API）：CLI 按变体
/// 映射 `ExitStatus`（NonEmpty/Scan → General exit 1；Parse/Statement →
/// `Sql(_, None)` exit 3），[`crate::database::Database::restore_sql`] 按
/// A9 摊平为 [`SqlError`]。
pub(crate) enum RestoreFailure {
    /// 目标含基表（视图不计）：message 与 CLI 文案同一构造。
    NonEmpty { message: String },
    /// catalog 扫描失败：`failed to scan catalog: {e}`。
    Scan { message: String },
    /// 整段解析失败（零执行）：单层 `Parse error:` 前缀 + 行列定位。
    Parse { message: String },
    /// 第 k 条语句失败：message 由 [`sql_failure_message`] 构造（auto-commit
    /// 语境）；sqlstate 如实转发既有执行面分类——execute 失败转发
    /// `SqlError.sqlstate`（Some/None 如实），plan 失败无分类 → `None`。
    Statement {
        message: String,
        sqlstate: Option<String>,
    },
}

impl RestoreFailure {
    /// A9 摊平：NonEmpty/Scan/Parse 不携带分类；Statement 如实转发。
    pub(crate) fn into_sql_error(self) -> SqlError {
        match self {
            RestoreFailure::NonEmpty { message }
            | RestoreFailure::Scan { message }
            | RestoreFailure::Parse { message } => SqlError {
                message,
                sqlstate: None,
            },
            RestoreFailure::Statement { message, sqlstate } => SqlError {
                message,
                sqlstate,
            },
        }
    }
}

/// restore 空库前置（D8，自 `cli::lifecycle::restore` 原样迁移）：任一基表
/// 行即非空（MS21 Iter005 D12——视图行不构成非空拒绝，restore 通道不消费
/// 视图）。message 的 path 取 db 自身 `path()`，与 CLI 打开时传入的 resolved
/// path 一致（A9）。
pub(crate) async fn ensure_restore_empty(db: &Database) -> Result<(), RestoreFailure> {
    let catalog = db.table_manager.catalog();
    match catalog.scan_tables().await {
        Ok(tables) if tables.iter().any(|t| t.kind == CatalogKind::Table) => {
            Err(RestoreFailure::NonEmpty {
                message: format!(
                    "{} is not empty; restore requires an empty database",
                    db.path().display()
                ),
            })
        }
        Ok(_) => Ok(()),
        Err(e) => Err(RestoreFailure::Scan {
            message: format!("failed to scan catalog: {}", e),
        }),
    }
}

/// restore 重放循环（自 `cli::lifecycle::restore` 原样迁移）：整段
/// `parse_stage`（失败零执行——与主命令同语义，单层 `Parse error:` 前缀 +
/// 行列定位，无 SQLSTATE 分类，ISS11）→ 逐条 `plan_stage` + `execute_stage`
/// auto-commit（restore 不渲染：dump 文本面只有 CREATE/INSERT，其余结果
/// 静默忽略）→ 首个失败即停，此前语句保持已提交。取消合同由「逐条
/// `execute_stage`」构造保证（A10，不设专门检查）；导入入口不另设事务门。
pub(crate) async fn restore_replay(db: &Database, sql_text: &str) -> Result<(), RestoreFailure> {
    let statements = match parse_stage(sql_text).await {
        Ok(statements) => statements,
        Err(e) => {
            return Err(RestoreFailure::Parse {
                message: format!("Parse error: {e}"),
            })
        }
    };
    let total = statements.len();
    for (index, stmt) in statements.iter().enumerate() {
        let statement_text = stmt.to_string();
        let plan = match plan_stage(db, &statement_text, stmt).await {
            Ok(plan) => plan,
            Err(e) => {
                return Err(RestoreFailure::Statement {
                    message: sql_failure_message(index + 1, total, &e.to_string(), &statement_text, false),
                    sqlstate: None,
                })
            }
        };
        if let Err(error) = execute_stage(db, plan).await {
            return Err(RestoreFailure::Statement {
                message: sql_failure_message(index + 1, total, &error.message, &statement_text, false),
                sqlstate: error.sqlstate,
            });
        }
    }
    Ok(())
}

/// 逐条执行的失败文案（自 `cli::mod` 原样迁移——`sql_failure_status` 与
/// ATTACH 的锁/密钥失败类共用同一构造点，退出码语义不同，消息形状逐字节
/// 一致）：语句序号 + 失败语句文本（≤200 字符截断），k > 1 时注明前序语句
/// 生效状态——auto-commit 上下文为已生效（已提交）；会话事务上下文
/// （`in_transaction`，返回前已显式回滚）为未提交并已随事务回滚。parse
/// 错误不套本模板——parse_stage 全串解析、零执行，文本自带行列定位。
pub(crate) fn sql_failure_message(
    k: usize,
    n: usize,
    error: &str,
    statement_text: &str,
    in_transaction: bool,
) -> String {
    let mut display = statement_text.to_string();
    if display.chars().count() > 200 {
        display = format!("{}...", display.chars().take(200).collect::<String>());
    }
    let mut message = format!("statement {k} of {n} failed: {error}; statement: {display}");
    if k > 1 {
        if in_transaction {
            message.push_str(
                "; previous statement(s) were not committed (rolled back with the transaction)",
            );
        } else {
            message.push_str("; previous statement(s) were committed");
        }
    }
    message
}
