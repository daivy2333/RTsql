use crate::database::{CommitOutcome, Database, ImplicitTxGuard, OperationContext};
use crate::diagnostics::{
    close_stage, finish_delivered_rows, note_first_delivered_row, open_stage, record_stage,
    stage_instant, Module, Summary,
};
use crate::executor::query_budget::{row_bytes, QueryBudget, SharedBudget};
use crate::executor::{
    inject_correlated_values, AggregateExecutor, AggregateNode, AlterTableExecutor, AnalyzeNode,
    AntiJoinExecutor, CompiledCheck, ConflictAction, CreateIndexExecutor,
    CreateTableAsSelectNode, CreateTableExecutor, CreateViewExecutor, DataScanExecutor,
    DataScanNode, DeleteExecutor, DerivedScanExecutor, DistinctExecutor, DropIndexExecutor,
    DropTableExecutor, DropViewExecutor, ExecResult, Executor, ExplainExecutor, FilterExecutor,
    HavingExecutor, IndexRangeScanExecutor, IndexScanAllExecutor, IndexScanExecutor,
    InsertExecutor, InsertNode, InsertSelectNode, JoinConfig, JoinExecutor, JoinRelatedConfig,
    LimitExecutor, NestedLoopJoinExecutor, OutputColumn, PhysicalPlan, ProjectionExecutor,
    RecursiveCteExecutor, ScalarSubqueryFilterExecutor, ScanExecutor, SemiJoinExecutorV2,
    SetOperationExecutor, SingleRowExecutor, SortExecutor, SortMergeJoinExecutor,
    SubqueryEvalExecutor, SystemScanExecutor, TruncateExecutor, UpdateExecutor, UpsertExecutor,
    UpsertNode, UpsertValueExpr, Value, ValueParamSlot, WindowExecutor,
};
use crate::parser::placeholder::{assign_placeholder_indices, count_placeholders, PARAM_PREFIX};
use crate::parser::planner::ViewDef;
use crate::parser::{parse_sql, PlanBuilder, PlanError};
use crate::result::{ColumnMeta, RowCursor, SqlError, SqlOutcome};
use crate::storage::page_format::ColumnType as StorageColumnType;
use crate::storage::{Result, StorageError, SERIALIZATION_FAILURE_SQLSTATE};
use crate::transaction::{IsolationLevel, Snapshot};
use sqlparser::ast::{Expr, ObjectType, Query, SetExpr, Statement, TableFactor, TableWithJoins};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

/// create_executor_from_plan 返回类型别名
///
/// 用于解决 type_complexity warning，简化 async 函数返回类型签名
type CreateExecutorFuture<'a> = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<Box<dyn Executor + Send>>> + Send + 'a>,
>;

/// MS20 T2（`cross-db-namespace-query`）：语句级路由结果——**计划期实际判定
/// 为附加库引用**的限定扁平名 → 附加库实例。
///
/// 执行面据此取库，而不是重新从计划节点的 `table_name` 推导：计划节点只
/// 带扁平名（`"o.u"`），对扁平串 split 会与主库字面表名 `"o.u"` 混淆
/// （R1/S4 的零回归守护约束）。键即 `register_table` 路由分支写入的键，
/// 计划与执行两侧对同一 key 的判定天然一致。
pub type RoutedTables = HashMap<String, RoutedTable>;

/// MS20 T2：一条已路由的附加库引用。`local_name` 是该库 catalog 内的真实表名
///（`"o.u"` → `"u"`）——catalog 以本地名索引，限定名只在会话路由层存在。
#[derive(Clone)]
pub struct RoutedTable {
    pub db: Arc<Database>,
    pub local_name: String,
}

/// MS20 T2：会话级附加库别名注册表（别名小写 → 打开的附加库实例）。
///
/// 由 CLI `AttachSession` 构造后随语句穿线；lib 缺省入口（`execute`/
/// `execute_stage`）不带路由，行为逐字节零变化。MS20-T02 起：别名表参与
/// 读面与写面路由（附加 DML 目标归附加库），DDL/CTAS 附加目标维持拒绝。
#[derive(Clone, Default)]
pub struct AttachRoute {
    dbs: HashMap<String, Arc<Database>>,
}

impl AttachRoute {
    pub fn new(dbs: HashMap<String, Arc<Database>>) -> Self {
        Self { dbs }
    }

    /// 首段是否命中已注册别名（别名键为小写，调用方传入的段已小写归一）。
    pub fn is_registered(&self, alias: &str) -> bool {
        self.dbs.contains_key(alias)
    }

    pub fn db_for_alias(&self, alias: &str) -> Option<&Arc<Database>> {
        self.dbs.get(alias)
    }

    /// MS60 Iter004（T12）：别名 → 附加库句柄的只读快照（pub(crate)）——CALL
    /// 计划臂经此把路由别名表克隆进 `CallNode.route_dbs`（操作上下文的附加
    /// 解析面）。克隆全 `Arc`，无深拷贝。
    pub(crate) fn dbs_snapshot(&self) -> HashMap<String, Arc<Database>> {
        self.dbs.clone()
    }
}

/// MS20 T2：表名提取的保留形态——既有扁平名（全部消费点的键，逐字节不变）
/// 加拍平前的分段（路由判定的唯一依据）。
#[derive(Clone)]
struct TableRef {
    /// `object_name_to_table_name` 结果——PlanBuilder / 计划节点 / 错误文案键
    flat: String,
    /// 逐段小写标识符；`len() == 1` 即裸名或字面含点表名
    parts: Vec<String>,
}

impl TableRef {
    fn new(name: &sqlparser::ast::ObjectName) -> Self {
        let parts = crate::parser::ast::object_name_parts(name);
        Self {
            flat: parts.join("."),
            parts,
        }
    }
}

/// MS31-T01：库公共执行入口（`Database::execute_sql` 的实现体）——返回类型化
/// 结果与类型化错误，不再以协议词表 `Response` 承载。
pub async fn execute(database: &Database, sql: &str) -> std::result::Result<SqlOutcome, SqlError> {
    // MS31 Iteration 001：无参路径等价 `params = &[]`——含占位符语句报参数
    // 个数错误（期望 N 实际 0），与参数化路径同一个错。
    execute_with_params(database, sql, &[]).await
}

/// MS31 Iteration 001（T7）：参数化执行入口——`sql` 内的裸 `?` 按 SQL 文本序
/// 绑定 `params` 中的原生值。
///
/// 流程：parse → 占位符编号（形态拒绝面）→ 个数校验 → plan → 参数物化
/// （表达式位注入 + DML 值位槽位）→ 执行。参数化语句不读写 plan cache
/// （cache key 只含 SQL 文本，不含参数值）。
pub async fn execute_with_params(
    database: &Database,
    sql: &str,
    params: &[Value],
) -> std::result::Result<SqlOutcome, SqlError> {
    // MS44 Iter001（T2）：会话采集打开时建立语句阶段绑定（task-local 机制；
    // 绑定点单一——无参与参数化入口都经过这里）。采集全关不建立——默认配置
    // 零成本。
    let diagnostics = database.diagnostics_collecting();

    if diagnostics {
        return crate::diagnostics::with_statement_stages(execute_inner(database, sql, params))
            .await;
    }

    execute_inner(database, sql, params).await
}

/// Pipeline 阶段 1：SQL 文本 → AST。
///
/// `parse_sql` 失败时返回类型化 [`PlanFailure`]：真解析错误 message =
/// `Parse error: <sqlparser 文本>`（单层前缀，ISS11），SQLSTATE 42601；
/// FK MATCH 族点名（MS67）message = `Plan error: Unsupported constraint:
/// FOREIGN KEY MATCH <拼写>`，SQLSTATE 0A000。解析后语句集为空时返回
/// `Parse error: Empty SQL`（42601）。编排器将 Err 包成 `Response::Error`。
pub async fn parse_stage(sql: &str) -> std::result::Result<Vec<Statement>, PlanFailure> {
    let statements = parse_sql(sql).map_err(PlanFailure::from)?;
    if statements.is_empty() {
        return Err(PlanFailure {
            message: "Parse error: Empty SQL".to_string(),
            sqlstate: PARSE_SQLSTATE,
        });
    }
    Ok(statements)
}

/// 解析阶段失败的 SQLSTATE（MS19-T02：语法错误统一 42601，含 "Empty SQL"
/// 退化形态——类型化通道由 `parse_stage` 直接赋予，漏斗点改用
/// `PlanFailure.sqlstate`；`parameter_count_mismatch` 沿用本常量）。
pub(crate) const PARSE_SQLSTATE: &str = "42601";

/// Pipeline 阶段 2 的类型化失败（MS19-T02）：`Display` 与既有 `String` 错误
/// 逐字节等价（`Plan error: ` 前缀在此引入；ISS11：解析类错误以
/// `PlanError::ParseError` Display 的单层 `Parse error: ` 为唯一前缀，此处
/// 不再叠加），额外携带 PG SQLSTATE 分类。
#[derive(Debug, Clone)]
pub struct PlanFailure {
    pub message: String,
    pub sqlstate: &'static str,
}

impl fmt::Display for PlanFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for PlanFailure {}

impl From<PlanError> for PlanFailure {
    fn from(e: PlanError) -> Self {
        let message = match &e {
            PlanError::ParseError(_) => e.to_string(),
            _ => format!("Plan error: {}", e),
        };
        Self {
            message,
            sqlstate: e.sqlstate(),
        }
    }
}

/// Pipeline 阶段 2：AST → PhysicalPlan。
///
/// DDL 变体走 `PlanBuilder::new().build_plan`（不注册表，不做 table_metadata_lookup）。
/// 其余变体走 `register_table` → `build_plan` → 对可缓存语句（仅 SELECT）`put`。
///
/// 语句阶段绑定存在时，`table_metadata_lookup` 用同一次测量记录 `record_stage`。
pub async fn plan_stage(
    database: &Database,
    sql: &str,
    stmt: &Statement,
) -> std::result::Result<PhysicalPlan, PlanFailure> {
    plan_stage_impl(database, sql, stmt, None, &mut RoutedTables::new(), true).await
}

/// MS31 Iteration 002（T10）：预编译语句的计划面——与 [`plan_stage`] 同序
/// （同一计划构建路径），但**不写 plan cache**。
///
/// 预编译语句自持计划（缓存 key 只含 SQL 文本、不含参数值，预编译路径与
/// 参数化执行通道同款不入缓存）——prepare 与执行都不经缓存，计划复用由
/// 语句对象自身承担。
pub async fn plan_stage_uncached(
    database: &Database,
    sql: &str,
    stmt: &Statement,
) -> std::result::Result<PhysicalPlan, PlanFailure> {
    plan_stage_impl(database, sql, stmt, None, &mut RoutedTables::new(), false).await
}

/// MS20 T2：带跨库路由上下文的 `plan_stage`（既有签名为委托壳，lib 路径恒
/// `route = None` → 行为逐字节不变）。
///
/// `route` 决定哪些限定名解析到附加库；`routed` 输出本语句实际路由的
/// 限定名 → 附加库，供同语句的执行面取库。含附加库引用的语句跳过 plan
/// cache 写——cache key 只含 SQL 文本，不含 attach 身份。
pub async fn plan_stage_routed(
    database: &Database,
    sql: &str,
    stmt: &Statement,
    route: Option<&AttachRoute>,
    routed: &mut RoutedTables,
) -> std::result::Result<PhysicalPlan, PlanFailure> {
    plan_stage_impl(database, sql, stmt, route, routed, true).await
}

/// 子指标的唯一起点。语句阶段绑定的起点；绑定不在时为 `None`，调用点不记录。
fn submetric_start() -> Option<Instant> {
    stage_instant()
}

/// 把已经取到的时长写入当前语句阶段树。不再另取 `Instant`。
fn record_measured_submetric(module: Module, name: &'static str, start: Instant) {
    let elapsed = start.elapsed();
    record_stage(module, name, elapsed);
}

/// 计划构建实现——`cache_put` 决定本次计划是否写入 plan cache（既有路径恒
/// `true`；预编译语句面为 `false`）。
async fn plan_stage_impl(
    database: &Database,
    sql: &str,
    stmt: &Statement,
    route: Option<&AttachRoute>,
    routed: &mut RoutedTables,
    cache_put: bool,
) -> std::result::Result<PhysicalPlan, PlanFailure> {
    match stmt {
        // MS20 T4: CTAS 两侧都要判定——写目标沿用 DDL 标记（附加库目标计划期
        // 拒绝），物化源经 `register_table` 走跨库路由（可读附加库）。`CTAS`
        // 不是 `Statement::Query`，不进 plan cache（DDL/DML 既有纪律）。
        Statement::CreateTable { query: Some(_), .. } => {
            let table_lookup_start = submetric_start();
            let mut plan_builder = PlanBuilder::new();
            if let Some(route) = route {
                mark_attached_ddl_targets(&mut plan_builder, stmt, route);
            }
            register_table(database, &mut plan_builder, stmt, route, routed).await?;
            if let Some(start) = table_lookup_start {
                record_measured_submetric(Module::Pipeline, "table_metadata_lookup", start);
            }
            plan_builder.build_plan(stmt).map_err(PlanFailure::from)
        }
        Statement::CreateTable { .. }
        | Statement::Drop {
            object_type: ObjectType::Table,
            ..
        } => {
            let mut plan_builder = PlanBuilder::new();
            // MS20 T3: DDL 走此分支（不经 `register_table`），写目标的附加库
            // 引用判定在此独立完成——只需「首段命中别名」，不查 catalog。
            // MS21 Iter002：CREATE INDEX / DROP INDEX 不落此分支（前者需要
            // register_table 的表 schema 通道，后者无表名可标记）——附加库
            // 目标各自在其计划臂点名拒绝。
            if let Some(route) = route {
                mark_attached_ddl_targets(&mut plan_builder, stmt, route);
            }
            // MS65 Iter001（D5/T4）：纯 CREATE TABLE 的 FK 父表 schema 语句级
            // 注入——从 AST 收集全部 FK 父表名（列级 + 表级；去重、排除本表
            // 自引用），`get_table` 成功即 `register_table_schema` 注入
            // （ALTER `table_has_live_rows` 先例同型：语句级直查，不经
            // `register_table`——后者对纯 CREATE TABLE 无表通道可用）。失败
            // （父表不存在）保留拒绝判定在 `build_create_table` 声明矩阵内
            // 点名（零副作用）。
            if let Statement::CreateTable {
                name,
                columns,
                constraints,
                ..
            } = stmt
            {
                let self_name = crate::parser::ast::object_name_to_table_name(name);
                let mut parent_names: Vec<String> = Vec::new();
                for col in columns {
                    for option in &col.options {
                        if let sqlparser::ast::ColumnOption::ForeignKey { foreign_table, .. } =
                            &option.option
                        {
                            parent_names
                                .push(crate::parser::ast::object_name_to_table_name(foreign_table));
                        }
                    }
                }
                for constraint in constraints {
                    if let sqlparser::ast::TableConstraint::ForeignKey { foreign_table, .. } =
                        constraint
                    {
                        parent_names
                            .push(crate::parser::ast::object_name_to_table_name(foreign_table));
                    }
                }
                for parent in parent_names {
                    if parent == self_name || plan_builder.tables.contains_key(&parent) {
                        continue;
                    }
                    if let Ok(parent_meta) = database.table_manager.get_table(&parent).await {
                        register_table_schema(&mut plan_builder, &parent, &parent_meta);
                    }
                }
            }
            plan_builder.build_plan(stmt).map_err(PlanFailure::from)
        }
        // MS21 Iter005 (T5-b/D12)：CREATE VIEW 专用臂——视图通道注入（重名
        // 检查与 T5-c 展开钩子消费）+ 定义表名视图感知注册（附加库引用点名
        // 拒绝、既有视图引用合法）。DDL 不进 plan cache。
        Statement::CreateView { .. } => {
            let table_lookup_start = submetric_start();
            let mut plan_builder = PlanBuilder::new();
            plan_builder.set_views(current_view_defs(database).await);
            register_view_definition_tables(database, &mut plan_builder, stmt, route).await?;
            if let Some(start) = table_lookup_start {
                record_measured_submetric(Module::Pipeline, "table_metadata_lookup", start);
            }
            plan_builder.build_plan(stmt).map_err(PlanFailure::from)
        }
        Statement::Analyze { table_name, .. } => {
            let table_lookup_start = submetric_start();
            let mut plan_builder = PlanBuilder::new();
            plan_builder.set_views(current_view_defs(database).await);
            let parts = crate::parser::ast::object_name_parts(table_name);
            let flat = parts.join(".");
            let attached = match route {
                Some(route) if parts.len() >= 2 && route.is_registered(&parts[0]) => true,
                _ => false,
            };
            if attached {
                plan_builder.mark_attached_table(&flat);
            } else if !plan_builder.views.contains_key(&flat) {
                if let Ok(table_meta) = database.table_manager.get_table(&flat).await {
                    register_table_schema(&mut plan_builder, &flat, &table_meta);
                }
            }
            if let Some(start) = table_lookup_start {
                record_measured_submetric(Module::Pipeline, "table_metadata_lookup", start);
            }
            plan_builder.build_plan(stmt).map_err(PlanFailure::from)
        }
        // MS60 Iter004（T12/D12）：CALL 专用臂——操作注册表快照注入（计划期
        // 名字/arity 检查）+ 路由别名表快照回填（操作上下文的附加解析面）。
        // CALL 恒不进 plan cache（非 `Statement::Query`，且本臂不经通用臂的
        // cache put 路径）。
        Statement::Call(_) => {
            let mut plan_builder = PlanBuilder::new();
            plan_builder.set_operations(database.operations_snapshot());
            let mut plan = plan_builder.build_plan(stmt).map_err(PlanFailure::from)?;
            if let PhysicalPlan::Call(node) = &mut plan {
                node.route_dbs = route.map(|route| route.dbs_snapshot());
            }
            Ok(plan)
        }
        _ => {
            let table_lookup_start = submetric_start();
            let mut plan_builder = PlanBuilder::new();
            // MS21 Iter005 (T5-c/D12)：语句级视图通道注入——FROM/JOIN 展开钩子
            // 与 register_table 视图豁免的共同消费面（`Database.views` 快照；
            // 无视图库为空表 → 全路径逐字节不变）。
            plan_builder.set_views(current_view_defs(database).await);
            // MS21 Iter002 (T2-c/T2-f/D14)：CREATE INDEX / DROP INDEX 的计划期
            // 名单——全库二级索引名一次性注入（重名 / 不存在检查）。
            if matches!(stmt, Statement::CreateIndex { .. } | Statement::Drop { .. }) {
                let names: HashSet<String> = database
                    .table_manager
                    .all_secondary_index_names()
                    .await
                    .into_iter()
                    .collect();
                plan_builder.set_existing_index_names(names);
            }
            // MS21 Iter003 (T3-b/D9)：ALTER TABLE 目标表的行存在性注入
            // （NOT NULL 无 DEFAULT × 非空的计划期判定输入）。
            if let Statement::AlterTable { name, .. } = stmt {
                // MS65 Iter002（T8/R9）：RENAME TO 计划期目标冲突检查的全库基
                // 表名清单（`set_existing_index_names` 先例同型——builder 无
                // catalog 通道，plan 阶段收集一次性置换）。
                let table_names: std::collections::HashSet<String> = match database
                    .table_manager
                    .catalog()
                    .scan_tables()
                    .await
                {
                    Ok(rows) => rows
                        .into_iter()
                        .filter(|row| {
                            !matches!(row.kind, crate::storage::catalog::CatalogKind::View)
                        })
                        .map(|row| row.table_name)
                        .collect(),
                    // 目录扫描失败诚实化上抛（页损坏不得吞成「无冲突」放行——
                    // MS37 T3（A3）同名纪律）。
                    Err(e) => {
                        return Err(PlanFailure {
                            message: format!("failed to scan catalog: {e}"),
                            sqlstate: "58000",
                        })
                    }
                };
                plan_builder.set_existing_table_names(table_names);
                let table_name = crate::parser::ast::object_name_to_table_name(name);
                // MS37 T3（A3）：**页损坏错误必须到达使用者**——吞成 `false`
                // 会让「该表为空」的失真判断放行 ALTER TABLE 的计划期判定
                // （`ADD COLUMN NOT NULL` 无 DEFAULT 时按「表非空」拒绝）。
                // 其余错误（含「表不存在」）保留既有 `false` 兜底。
                let has_rows = match database
                    .table_manager
                    .table_has_live_rows(&table_name)
                    .await
                {
                    Ok(has_rows) => has_rows,
                    Err(crate::storage::StorageError::CorruptedDataPage { page_id, detail }) => {
                        return Err(PlanFailure {
                            message: format!("corrupted data page {page_id}: {detail}"),
                            sqlstate: "58000",
                        });
                    }
                    Err(_) => false,
                };
                plan_builder.set_table_has_live_rows(&table_name, has_rows);
                // MS65 Iter001（T7）：DROP COLUMN 的消费 FK 反查注入（父列面
                // 计划期拒绝输入；其余 ALTER 形态零消费）。
                let consumed_by = database
                    .table_manager
                    .referencing_foreign_keys(&table_name)
                    .await
                    .into_iter()
                    .map(|(meta, fk)| (meta.name.clone(), fk))
                    .collect();
                plan_builder.set_table_consumed_by(consumed_by);
                // MS65 Iter003（T12/R13）：ADD COLUMN 列级 FK 的父表 schema
                // 语句级注入——CREATE TABLE 纯建表分支的 FK 父表注入先例同型
                //（从 AST 收集 FK 父表名，`get_table` 成功即
                // `register_table_schema` 注入；失败保留拒绝判定在计划臂矩阵
                // 内点名，零副作用）。自引用排除——本表由下方 `register_table`
                // 注册。
                if let sqlparser::ast::Statement::AlterTable { operations, .. } = stmt {
                    let mut fk_parent_names: Vec<String> = Vec::new();
                    for op in operations {
                        if let sqlparser::ast::AlterTableOperation::AddColumn {
                            column_def, ..
                        } = op
                        {
                            for option in &column_def.options {
                                if let sqlparser::ast::ColumnOption::ForeignKey {
                                    foreign_table,
                                    ..
                                } = &option.option
                                {
                                    fk_parent_names.push(
                                        crate::parser::ast::object_name_to_table_name(
                                            foreign_table,
                                        ),
                                    );
                                }
                            }
                        }
                    }
                    for parent in fk_parent_names {
                        if parent == table_name || plan_builder.tables.contains_key(&parent) {
                            continue;
                        }
                        if let Ok(parent_meta) = database.table_manager.get_table(&parent).await {
                            register_table_schema(&mut plan_builder, &parent, &parent_meta);
                        }
                    }
                }
                // MS65 Iter002（T8/R9）：RENAME TO 目标名的附加库引用标记——
                // 限定段命中注册别名时标记（CREATE TABLE/DROP TABLE 的
                // mark_attached_ddl_targets 先例同型），计划臂
                // reject_attached_write 点名（附加库一期只读）。目标不是
                // ALTER 的表引用，register_table 路由不覆盖，须独立标记。
                if let Some(route) = route {
                    if let sqlparser::ast::Statement::AlterTable { operations, .. } = stmt {
                        for op in operations {
                            if let sqlparser::ast::AlterTableOperation::RenameTable {
                                table_name,
                            } = op
                            {
                                let parts =
                                    crate::parser::ast::object_name_parts(table_name);
                                if parts.len() >= 2 && route.is_registered(&parts[0]) {
                                    plan_builder
                                        .mark_attached_table(&parts.join("."));
                                }
                            }
                        }
                    }
                }
            }
            register_table(database, &mut plan_builder, stmt, route, routed).await?;
            if let Some(start) = table_lookup_start {
                record_measured_submetric(Module::Pipeline, "table_metadata_lookup", start);
            }
            // 查询和 EXPLAIN 在书写装配成功后可能按这份快照更换左深叶序。
            // ANALYZE 的计划臂不读取它。
            plan_builder.set_table_stats(database.session_stats.snapshot());
            let plan = plan_builder.build_plan(stmt).map_err(PlanFailure::from)?;
            // MS20 T2: attach 身份不在 cache key 内——含附加库引用的语句不得
            // 进缓存，否则同文本语句在「有/无该别名」的会话间互相污染。
            // MS31 Iteration 001：含占位符语句同样不进缓存——cache key 只含
            // SQL 文本，不含参数值；参数化语句的计划在参数值下才成立。
            // MS31 Iteration 002：预编译语句面不写缓存（自持计划）。
            if cache_put && is_cacheable(stmt) && routed.is_empty() && count_placeholders(stmt) == 0
            {
                database.plan_cache.put(sql.to_string(), plan.clone());
            }
            Ok(plan)
        }
    }
}

/// MS31 Iteration 002（T9）：plan cache 失效与 schema 版本戳的**同源单点**。
///
/// 全部生产侧 schema 变更站点（DDL 八臂 + CTAS）经本函数收敛——缓存清空与
/// 版本递增发生在同一点、同一顺序（先清后增），各臂「成功后与失败后都清」
/// 的既有时序逐字节保持。
///
/// 版本戳只增不减；它与缓存失效同源，因此「缓存已清空」蕴含「版本已递增」，
/// 预编译语句不会持有比缓存更旧的失效判据。
pub(crate) fn bump_schema_version(database: &Database) {
    let mut tables = database.session_stats.lock();
    database.plan_cache.clear();
    database
        .schema_version
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    tables.clear();
}

/// 保存一张表的统计，然后清计划缓存并增加版本戳。其他表的统计保留。
///
/// 看到的版本戳与当前不一致时不写、不增加版本戳。成功路径不调用
/// [`bump_schema_version`]：那一步会使全部已保存统计失效。
pub(crate) fn commit_table_stats(
    database: &Database,
    table: &str,
    columns: Vec<crate::table_stats::ColumnStat>,
    seen_version: u64,
) -> std::result::Result<(), SqlError> {
    let mut tables = database.session_stats.lock();
    if database.schema_version() != seen_version {
        return Err(SqlError {
            message: "ANALYZE aborted because the schema changed".to_string(),
            sqlstate: Some("58000".to_string()),
        });
    }
    tables.insert(table.to_string(), columns);
    database.plan_cache.clear();
    database
        .schema_version
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    Ok(())
}

/// Pipeline 阶段 3：PhysicalPlan → Response。
///
/// 路由：
/// - DDL（CreateTable / DropTable）：直包对应 Executor，执行后 `plan_cache.clear()`
/// - DML（Insert / Update / Delete）：`begin → prefetch abort meta → create_executor(tx_id) → execute → commit/abort`
/// - 其余（Query 路径）：`create_executor(None) → execute`
///
/// 语句阶段绑定存在时，`executor_creation` 与 `executor_execution`
/// 各用同一次测量记录 `record_stage`。
pub async fn execute_stage(
    database: &Database,
    plan: PhysicalPlan,
) -> std::result::Result<SqlOutcome, SqlError> {
    execute_stage_routed(database, plan, &RoutedTables::new()).await
}

/// MS20 T2：带路由上下文的 `execute_stage`（既有签名为委托壳，lib 路径恒空
/// 路由表 → 行为逐字节不变）。扫描臂按计划期判定的 `RoutedTables` 取库。
pub async fn execute_stage_routed(
    database: &Database,
    plan: PhysicalPlan,
    routed: &RoutedTables,
) -> std::result::Result<SqlOutcome, SqlError> {
    execute_stage_routed_gated(database, plan, routed, WriteGatePolicy::Acquire, None).await
}

/// MS62 T5：写闸门获取策略——`Acquire` 为入口默认（写形状计划取闸门，
/// 持至语句完成）；`Held` 为 InsertSelect 归一递归专用（外层调用已持闸门，
/// tokio Mutex 非重入，递归不得重取）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum WriteGatePolicy {
    Acquire,
    Held,
}

/// MS69（T4/D4；Iteration 003 T9/D9）：auto-commit 写形状语句的语句级写闸门。
/// 持有类别按「写形状类别 + 会话隔离级别」分派：默认 RR/RC 的 6 个 DML/CALL
/// 形状取独占（ISS85/R5 串行保持），9 个 DDL 形状取共享（DDL 之间按既有
/// 按表窄化合同并发）；Serializable 全部 15 个写形状仍取独占。两类 guard
/// 都持至语句事务提交/回滚完成、随本语句作用域释放。
pub(crate) enum AutoCommitWriteGate {
    Shared {
        _guard: tokio::sync::OwnedRwLockReadGuard<()>,
    },
    Exclusive {
        _guard: tokio::sync::OwnedRwLockWriteGuard<()>,
    },
}

impl AutoCommitWriteGate {
    /// 按写形状类别与会话隔离级别取共享或独占 guard（共享/独占同一预算与
    /// `DatabaseLocked` 错误面）。
    async fn acquire(
        db: &Database,
        isolation: IsolationLevel,
        kind: WritePlanKind,
    ) -> std::result::Result<Self, SqlError> {
        if kind.takes_exclusive_gate(isolation) {
            Ok(Self::Exclusive {
                _guard: db.acquire_write_gate().await?,
            })
        } else {
            Ok(Self::Shared {
                _guard: db.acquire_write_gate_shared().await?,
            })
        }
    }
}

/// `execute_stage_routed` 的闸门感知实现体（公开签名不变）。
async fn execute_stage_routed_gated(
    database: &Database,
    plan: PhysicalPlan,
    routed: &RoutedTables,
    policy: WriteGatePolicy,
    carried_gate: Option<AutoCommitWriteGate>,
) -> std::result::Result<SqlOutcome, SqlError> {
    // MS26 T2：只读拒绝面——6 个执行入口（`execute` / `execute_stage` /
    // `execute_stage_routed` / `execute_in_tx` / `execute_stage_in_tx` /
    // `execute_stage_in_tx_routed`）的委托链都收敛到本函数与
    // `execute_stage_in_tx_routed` 两个叶子，故在此与该叶子各挂一次即
    // 覆盖全部入口。
    if let Some(rejection) = readonly_rejection(database, &plan) {
        return Err(rejection);
    }
    // MS70 T1（ISS90）：WAL 粘性失败（fail-stop）后写语句入口拒绝；
    // 读语句可继续。
    if write_plan_kind(&plan).is_some() {
        if let Err(e) = database.ensure_wal_writable() {
            return Err(SqlError {
                message: e.to_string(),
                sqlstate: e.sqlstate().map(str::to_string),
            });
        }
        // MS70 T4：回收触发点必须在取得写闸门之前——否则被放弃的显式事务
        // 可能正持有写闸门，回收被自身残闸挡在等待上。
        if let Err(reclaim_err) = database.reclaim_abandoned_implicit_transactions().await {
            return Err(SqlError {
                message: format!("Reclaim failed: {}", reclaim_err),
                sqlstate: None,
            });
        }
    }
    // MS62 T5：写闸门——写形状计划在两叶入口（`readonly_rejection` 消费点
    // 之后同点）取得，持至本语句执行完成（guard 随函数作用域释放）。备份
    // 持锁期间写语句在入口等待、不产生脏页（S5）；锁序 write_gate →
    // session_gate 与 `backup_to` 一致（窗口内在途语句先提交，S6 无死锁）。
    // 读计划与 `open_rows`（`prepare_cursor_plan`）不取闸门。
    //
    // MS62 T9（Iteration 002）：取得改预算等待（打开时 `lock_wait` 存入
    // `lock_wait_budget`；`None` → 5000ms 默认、`Some(0)` 即时判定）——
    // auto-commit 每语句即完整事务，持至语句完成（语义同型）；超预算
    // `DatabaseLocked` 族点名（既有语句错误漏斗，CLI 语句面 exit 3）。
    //
    // MS62 Iteration 004（T12-R4/design D15）：语句级持有曾为共享类（语句
    // 之间不互斥）；MS69 T4（D4）曾全部隔离级别统一取独占类。MS69
    // Iteration 003（T9/D9）：按写形状类别 + 会话隔离级别分派——默认 RR/RC
    // 的 DML/CALL 独占（ISS85）、DDL 共享（既有按表窄化并发合同），
    // Serializable 全部 15 写形状独占。
    // MS70 T6：写闸门 guard 在隐式事务开始时转交登记表（按事务 id 持有至
    // 终局），语句 future 取消不提前释放；InsertSelect 递归把已持有闸门随
    // `carried_gate` 交接给内层 DML 隐式事务。
    let mut write_gate = if policy == WriteGatePolicy::Acquire {
        match write_plan_kind(&plan) {
            Some(kind) => Some(
                AutoCommitWriteGate::acquire(database, database.isolation, kind).await?,
            ),
            None => None,
        }
    } else {
        carried_gate
    };
    // MS32 Iter003（design D4）：语句级预算——语句入口取上限快照构造，语句
    // 结束随执行器树丢弃（计数不跨语句）。limit 0（默认）时 charge/release
    // 全部短路。InsertSelect 归一臂的递归会为新计划重建预算：归一后的
    // Insert/Upsert 值是计划字面量，无算子驻留计费点。
    let budget: SharedBudget = Arc::new(QueryBudget::new(database.query_memory_limit()));
    // MS31-T01：查询结果的列元数据在执行面装配——列名单源为既有计划输出列
    // （`get_plan_output_columns`，与 CLI 表头同源同序）；列类型经计划 walk
    // 取声明类型（不可得者由结果行值推导兜底）。
    let output_columns = PlanBuilder::new().get_plan_output_columns(&plan);
    let output_types = resolve_type_slots(database, routed, plan_type_slots(&plan)).await;
    match &plan {
        PhysicalPlan::CreateTable(_) | PhysicalPlan::DropTable(_) => {
            let executor: Box<dyn Executor + Send> = match &plan {
                PhysicalPlan::CreateTable(_) => Box::new(CreateTableExecutor::new(
                    plan.clone(),
                    Arc::new(database.clone()),
                )),
                PhysicalPlan::DropTable(_) => Box::new(DropTableExecutor::new(
                    plan.clone(),
                    Arc::new(database.clone()),
                )),
                _ => unreachable!("DDL match already filtered"),
            };
            let response = execute_executor(executor).await;
            // 时序保持：DDL 执行后清缓存（与原 execute_inner 行为等价——成功后与失败后都清）。
            bump_schema_version(database);
            response
        }
        // MS21 Iter002 (T2-c/T2-f)：CREATE/DROP INDEX 直包对应执行器（DDL 臂
        // 同型；执行后清缓存——引用该索引的 SELECT 计划若曾被缓存，全清封死
        // 复活窗口）。
        PhysicalPlan::CreateIndex(_) | PhysicalPlan::DropIndex(_) => {
            let executor: Box<dyn Executor + Send> = match &plan {
                PhysicalPlan::CreateIndex(_) => Box::new(CreateIndexExecutor::new(
                    plan.clone(),
                    Arc::new(database.clone()),
                )),
                PhysicalPlan::DropIndex(_) => Box::new(DropIndexExecutor::new(
                    plan.clone(),
                    Arc::new(database.clone()),
                )),
                _ => unreachable!("DDL match already filtered"),
            };
            let response = execute_executor(executor).await;
            bump_schema_version(database);
            response
        }
        // MS21 Iter003 (T3-b/c)：ALTER TABLE 直包执行器（DDL 臂同型；执行后
        // 清缓存——引用该表的 SELECT 计划若曾被缓存，全清封死复活窗口）。
        PhysicalPlan::AlterTable(_) => {
            let executor: Box<dyn Executor + Send> = Box::new(
                AlterTableExecutor::new(plan.clone(), Arc::new(database.clone()))
                    .with_statement_gate(write_gate.take()),
            );
            let response = execute_executor(executor).await;
            bump_schema_version(database);
            response
        }
        // MS21 Iter004 (T4-a)：TRUNCATE 直包执行器（DDL 臂同型；执行后清缓存
        // ——引用该表的 SELECT 计划若曾被缓存，全清封死复活窗口）。
        PhysicalPlan::Truncate(_) => {
            let executor: Box<dyn Executor + Send> = Box::new(TruncateExecutor::new(
                plan.clone(),
                Arc::new(database.clone()),
            ));
            let response = execute_executor(executor).await;
            bump_schema_version(database);
            response
        }
        // MS21 Iter005 (T5-b/T5-d)：CREATE/DROP VIEW 直包执行器（DDL 臂同型
        //；执行后清缓存——引用视图的 SELECT 计划内嵌展开子树，全清封死定义
        // 变更后旧计划复活窗口，spec R3）。
        PhysicalPlan::CreateView(_) | PhysicalPlan::DropView(_) => {
            let executor: Box<dyn Executor + Send> = match &plan {
                PhysicalPlan::CreateView(_) => Box::new(CreateViewExecutor::new(
                    plan.clone(),
                    Arc::new(database.clone()),
                )),
                PhysicalPlan::DropView(_) => Box::new(DropViewExecutor::new(
                    plan.clone(),
                    Arc::new(database.clone()),
                )),
                _ => unreachable!("DDL match already filtered"),
            };
            let response = execute_executor(executor).await;
            bump_schema_version(database);
            response
        }
        PhysicalPlan::CreateTableAsSelect(node) => {
            // MS20 T4：CTAS 是混合面（SELECT 物化 + 建表 + 落行），没有单一
            // executor —— 走 `execute_ctas_routed`。缓存清理与 DDL 臂同款。
            let response = execute_ctas_routed(database, node, routed, &budget, write_gate.take())
                .await;
            bump_schema_version(database);
            response
        }
        PhysicalPlan::InsertSelect(node) => {
            // MS20-T02 Iter001（design D4）：只读守卫已在函数顶部以 INSERT
            // 形态拒绝（先于源求值）。源**完整物化**成功后才经递归进入 DML
            // 臂——begin/abort_tables/abort/commit 与执行器接线不在此复制；
            // 同表写回只消费物化前行（物化先于 begin，结构性保证）。
            let snapshot = database.statement_snapshot(None).await;
            let rows = match materialize_insert_select_source(
                database,
                &node.source,
                None,
                snapshot,
                routed,
                &budget,
            )
            .await
            {
                Ok(rows) => rows,
                Err(e) => return Err(executor_creation_error(e)),
            };
            // MS63（D6/D7）：目标表 CHECK 编译装配（构造点归属——计划臂
            // `build_insert_select` 不装配）。空清单直通；编译失败经本臂错误
            // 面携带 `sqlstate()` 点名拒绝语句（损坏文本 0A000，与行宽门
            // String 形态同通道）。
            let checks = match compile_pipeline_checks(routed, database, &node.table_name).await {
                Ok(checks) => checks,
                Err(e) => return Err(e),
            };
            let normalized = match normalize_insert_select(node, rows, checks) {
                Ok(plan) => plan,
                Err(message) => {
                    return Err(SqlError {
                        message,
                        sqlstate: None,
                    })
                }
            };
            Box::pin(execute_stage_routed_gated(
                database,
                normalized,
                routed,
                WriteGatePolicy::Held,
                write_gate.take(),
            ))
            .await
        }
        // MS60 Iter004（T12/D12）：auto-commit CALL 编排臂——回收 → begin 主库
        // → 主库守卫（DML 臂同型）→ 操作注册表取出 handler → 构造上下文运行
        // → 成功 `database.commit`（单文件既有路径；多文件写入时
        // `commit_dispatch` 按参与注册表现状分流组提交——T13 验收面）+
        // 全守卫解除 + AffectedRows(写行计数)；失败 `database.rollback`
        //（组回滚现状分流自动生效）+ 守卫解除（回滚失败保持登记）+ 原错误
        // 返回。CALL future 在 await 点被丢弃 → 守卫析构登记 → 下一触发点
        // 既有回收路径中止（R9 放弃回收沿既有机制）。
        PhysicalPlan::Call(node) => {
            // 回收先于本语句的隐式事务（DML 臂同序——被放弃的上一条隐式
            // 语句必须在下一条写语句之前完成回滚）。
            if let Err(reclaim_err) = database.reclaim_abandoned_implicit_transactions().await {
                return Err(SqlError {
                    message: format!("Reclaim failed: {}", reclaim_err),
                    sqlstate: None,
                });
            }
            let tx = database.transaction_manager.begin().await;
            let tx_id = tx.id();
            let _gate_lease = write_gate.take().map(|gate| {
                database.register_auto_commit_write_gates(tx_id, vec![gate], None)
            });
            let mut guard = database.implicit_tx_guard(tx_id);
            let handler = match database.operation_handler(&node.name) {
                Some(entry) => entry.handler,
                None => {
                    // 计划与执行之间注册表不可达（防御性兜底——同一次打开
                    // 无删除面，正常流不可达）：语句失败收口。
                    let aborted = database
                        .transaction_manager
                        .abort(tx, &database.buffer_pool, &HashMap::new())
                        .await
                        .is_ok();
                    if aborted {
                        database.release_terminal_write_gates(tx_id);
                        guard.disarm();
                    }
                    return Err(SqlError {
                        message: format!("operation '{}' is not registered", node.name),
                        sqlstate: Some(
                            crate::parser::PlanError::UndefinedOperation(String::new())
                                .sqlstate()
                                .to_string(),
                        ),
                    });
                }
            };
            let write_count = Arc::new(std::sync::atomic::AtomicU64::new(0));
            let guards: Arc<std::sync::Mutex<Vec<ImplicitTxGuard>>> =
                Arc::new(std::sync::Mutex::new(Vec::new()));
            let armed_participants: Arc<std::sync::Mutex<Vec<Arc<Database>>>> =
                Arc::new(std::sync::Mutex::new(Vec::new()));
            let context = OperationContext {
                database: Arc::new(database.clone()),
                route_dbs: node.route_dbs.clone(),
                main_tx_id: tx_id,
                budget: budget.clone(),
                guards: guards.clone(),
                armed_participants,
                arm_participants: true,
                write_count: write_count.clone(),
            };
            let run_result = (handler)(context, node.args.clone()).await;
            match run_result {
                Ok(()) => match database.commit(tx).await {
                    Ok(CommitOutcome::Committed) => {
                        guard.disarm();
                        for participant_guard in guards.lock().unwrap().iter_mut() {
                            participant_guard.disarm();
                        }
                        Ok(SqlOutcome::AffectedRows(
                            write_count.load(std::sync::atomic::Ordering::SeqCst),
                        ))
                    }
                    Ok(CommitOutcome::CommittedLocalPending { unresolved_tx_ids }) => {
                        guard.disarm();
                        for participant_guard in guards.lock().unwrap().iter_mut() {
                            participant_guard.disarm();
                        }
                        Err(SqlError {
                            message: format!(
                                "commit committed; local convergence pending: {:?}",
                                unresolved_tx_ids
                            ),
                            sqlstate: None,
                        })
                    }
                    Err(commit_err) => Err(SqlError {
                        message: format!("Commit failed: {}", commit_err),
                        sqlstate: None,
                    }),
                },
                Err(operation_err) => {
                    // 失败收口：主库 rollback（组回滚经参与注册表现状分流
                    // 自动生效）+ 守卫解除（回滚失败保持登记——下一触发点
                    // 重试回收）+ 原错误返回。
                    if database.rollback(tx).await.is_ok() {
                        guard.disarm();
                        for participant_guard in guards.lock().unwrap().iter_mut() {
                            participant_guard.disarm();
                        }
                    }
                    Err(operation_err)
                }
            }
        }
        PhysicalPlan::Insert(_)
        | PhysicalPlan::Upsert(_)
        | PhysicalPlan::Update(_)
        | PhysicalPlan::Delete(_) => {
            // 目标名取自有 String（`plan` 随后被移入执行器构造，借自 `plan`
            // 的 `&str` 不能跨越该 move）。
            let target_name = match &plan {
                PhysicalPlan::Insert(n) => n.table_name.clone(),
                PhysicalPlan::Upsert(n) => n.table_name.clone(),
                PhysicalPlan::Update(n) => n.table_name.clone(),
                PhysicalPlan::Delete(n) => n.table_name.clone(),
                _ => unreachable!("is_dml guarantees a DML plan"),
            };
            // MS20-T02（design D1/D2）：DML 目标经计划期路由表选定目标库；
            // 非显式根在 begin 前同时检查实际目标只读（主库只读已在上方拦截，
            // 此处覆盖目标库判定）。abort 表键用 catalog 本地名——与
            // record_version / WAL 记录的表名一致。
            let (target_db, local_name) = routed_db(routed, database, &target_name);
            if let Some(rejection) = readonly_rejection(target_db, &plan) {
                return Err(rejection);
            }
            if let Err(e) = target_db.ensure_wal_writable() {
                return Err(SqlError {
                    message: e.to_string(),
                    sqlstate: e.sqlstate().map(str::to_string),
                });
            }

            // MS34 Iter000（T01）：回收先于本语句的隐式事务——被放弃的上一条
            // 隐式语句必须在下一条写语句之前完成回滚（活跃集清空、索引条目
            // 还原、同一个键可以再次插入）。
            if let Err(reclaim_err) = target_db.reclaim_abandoned_implicit_transactions().await {
                return Err(SqlError {
                    message: format!("Reclaim failed: {}", reclaim_err),
                    sqlstate: None,
                });
            }

            // MS62 Iter006（T14/D14，ISS59）：附加目标写闸门——路由 DML 命中
            // 附加目标时在目标库自身闸门上预算等待取得（排队 + busy-timeout
            // 预算，超预算 `DatabaseLocked` 族经既有语句错误漏斗），语句级作
            // 用域持至本语句事务终结（auto-commit 语句即完整事务，与叶主库
            // 闸门纪律同源；叶 `:504` 持有的是主库闸门，本点持有目标库闸门，
            // 锁序「自身主库闸门 → 参与库闸门」单向不变）。主库目标零改动：
            // 回落分支即同一 `Database`，叶已持其独占闸门（MS69 T4/D4），
            // 无条件再取将自锁——写优先 RwLock 下待决写者卡死后续读者，而
            // 写者等本语句先放的读持有。不进持有注册表（D14 裁定）：注册表
            // 服务跨语句事务，本路径事务生灭于单语句且两条 abort 直连路径不
            // 经 `Database::rollback` 释放单点——guard 随臂作用域终结释放（
            // 臂内全部终结路径之后），语句 future 被放弃时随析构释放、零残
            // 闸。次序强制：回收（上）→ 闸门 → begin（下）——被放弃语句的
            // 残闸先自愈再排队；闸门失败返回时无已开启事务残留。
            //
            // 同一性判定用 `std::ptr::eq`：`routed_db` 返回 `&Database`（未
            // 命中路由即原样返回 `database` 引用），地址相等 ⇔ 主库回落分支，
            // 与 `Arc::ptr_eq` 语义逐点等价（附带目标经 `Arc` 解引用取
            // `&Database`，同一堆分配同址）。
            // MS69（T4/D4）：附加目标与主库叶同取独占写闸门（全部隔离级别）——
            // 并发写同一附加表同样串行等价。MS69 Iteration 003（T9/D9）：本臂
            // 只服务 DML 形状（始终独占）；按写形状类别 + 会话主库隔离级别经
            // 同一构造点取 guard。
            let cross_db = !std::ptr::eq(target_db, database);
            let mut target_write_gate = if cross_db {
                let kind = write_plan_kind(&plan)
                    .expect("the DML arm plan must be classified as a write shape");
                Some(AutoCommitWriteGate::acquire(target_db, database.isolation, kind).await?)
            } else {
                None
            };

            // DML must run inside a real transaction (MS06-T01 spec) — the
            // transaction, buffer pool and WAL all belong to the target db.
            let tx = target_db.transaction_manager.begin().await;
            let tx_id = tx.id();
            // MS70 T6：主库/附加目标语句级闸门随隐式事务登记并持至终局；
            // 语句作用域租约保留到本语句臂返回/取消。
            // MS70 T6 修复（F3）：附加目标把主库闸门一并寄存到目标库终局表
            // 时，主库登记该关联库（弱引用），使主库常规回收触发点可驱动
            // 目标库回收并释放寄存在目标库的主库闸门；语句取消时同时唤醒
            // 主库写闸门等待者触发回收。
            let cross_db_main_gate = cross_db && write_gate.is_some();
            if cross_db_main_gate {
                if let Some(entry) = routed.get(&target_name) {
                    database.register_reclaim_peer(&entry.db);
                }
            }
            let mut statement_gates = Vec::new();
            if let Some(gate) = target_write_gate.take() {
                statement_gates.push(gate);
            }
            if let Some(gate) = write_gate.take() {
                statement_gates.push(gate);
            }
            let peer_notify =
                cross_db_main_gate.then(|| database.transaction_manager.abandoned_notify());
            let _gate_lease = if statement_gates.is_empty() {
                None
            } else {
                Some(target_db.register_auto_commit_write_gates(
                    tx_id,
                    statement_gates,
                    peer_notify,
                ))
            };
            // MS69（T1/D1）：auto-commit DML 以隐式事务 begin 快照解析行
            //（目标库自身事务管理器/隔离级别）。
            let statement_snapshot = target_db.statement_snapshot(Some(tx_id)).await;
            // MS34 Iter000（T01）：语句作用域守卫——语句 future 被放弃时守卫
            // 析构，tx id 记入登记表，由下一个触发点回收；仍在并发执行中的
            // 语句不产生登记项，另一条语句的回收不会中止它。正常提交或中止
            // 成功后显式解除。
            let mut guard = target_db.implicit_tx_guard(tx_id);

            let abort_tables = target_db
                .table_manager
                .get_table(local_name)
                .await
                .ok()
                .map(|tm| HashMap::from([(local_name.to_string(), tm)]));

            let executor_creation_start = submetric_start();
            let executor = match create_executor_from_plan(
                plan,
                database,
                Some(tx_id),
                statement_snapshot,
                routed,
                &budget,
            )
            .await
            {
                    Ok(e) => e,
                    Err(e) => {
                        // 中止失败时保留登记项——下一个触发点重试回收。
                        let aborted = match &abort_tables {
                            Some(abort_tables) => target_db
                                .transaction_manager
                                .abort(tx, &target_db.buffer_pool, abort_tables)
                                .await
                                .is_ok(),
                            None => false,
                        };
                        if aborted || !target_db.transaction_manager.has_live_phase(tx_id) {
                            target_db.release_terminal_write_gates(tx_id);
                        }
                        if aborted {
                            guard.disarm();
                        }
                        return Err(executor_creation_error(e));
                    }
                };
            if let Some(start) = executor_creation_start {
                record_measured_submetric(Module::Pipeline, "executor_creation", start);
            }

            let exec_start = submetric_start();
            let response = execute_executor(executor).await;
            if let Some(start) = exec_start {
                record_measured_submetric(Module::Pipeline, "executor_execution", start);
            }

            match &response {
                Err(SqlError { .. }) => {
                    if let Some(abort_tables) = &abort_tables {
                        if let Err(abort_err) = target_db
                            .transaction_manager
                            .abort(tx, &target_db.buffer_pool, abort_tables)
                            .await
                        {
                            // 中止失败：登记项保留——下一个触发点重试回收。
                            return Err(SqlError {
                                message: format!("Abort failed: {}", abort_err),
                                sqlstate: None,
                            });
                        }
                        target_db.release_terminal_write_gates(tx_id);
                        guard.disarm();
                    }
                }
                _ => {
                    // MS26 T5：收敛到目标库的 `Database::commit`（水位检查单点
                    // ——每个提交库按自身阈值检查，design D3）。既有文案形态
                    // 不变——内层错误已点名 `checkpoint failed`
                    // （`wal-auto-checkpoint` R4）；本臂不做破坏性清理。
                    match target_db.commit(tx).await {
                        Ok(CommitOutcome::Committed) => {
                            guard.disarm();
                        }
                        Ok(CommitOutcome::CommittedLocalPending { unresolved_tx_ids }) => {
                            guard.disarm();
                            return Err(SqlError {
                                message: format!(
                                    "commit committed; local convergence pending: {:?}",
                                    unresolved_tx_ids
                                ),
                                sqlstate: None,
                            });
                        }
                        Err(commit_err) => {
                            return Err(SqlError {
                                message: format!("Commit failed: {}", commit_err),
                                sqlstate: None,
                            });
                        }
                    }
                }
            }
            response
        }
        PhysicalPlan::Analyze(node) => {
            execute_analyze(database, node, &budget, output_columns, output_types).await
        }
        _ => {
            // Query path (and any non-DML/non-DDL).
            // MS09 Iter000 (D4): under Read Committed, the statement
            // evaluates against a snapshot taken at statement start; MS69
            // (D1) makes default RepeatableRead auto-commit queries use the
            // same statement view.
            let statement_snapshot = database.statement_snapshot(None).await;
            let executor_creation_start = submetric_start();
            let executor = match create_executor_from_plan(
                plan,
                database,
                None,
                statement_snapshot,
                routed,
                &budget,
            )
            .await
            {
                Ok(e) => e,
                Err(e) => return Err(executor_creation_error(e)),
            };
            if let Some(start) = executor_creation_start {
                record_measured_submetric(Module::Pipeline, "executor_creation", start);
            }

            let exec_start = submetric_start();
            let response = execute_executor(executor).await;
            if let Some(start) = exec_start {
                record_measured_submetric(Module::Pipeline, "executor_execution", start);
            }
            // MS31-T01：查询臂装配列元数据（列名单源同 CLI 表头）。
            Ok(attach_column_metadata(
                response?,
                output_columns,
                output_types,
            ))
        }
    }
}

/// MS26 T2：只读会话的写计划拒绝（`readonly-open-mode` R4，design D3）——
///
/// 计划形状是语句语义的权威判据：写变体在只读会话中于执行入口顶部
/// （解析后、任何写入生效前）点名拒绝，SQLSTATE `25006`
/// （read_only_sql_transaction）。`is_readonly()` 为假时零成本直通。
/// 变体清单单源为 [`write_plan_kind`]（MS62 T5：写闸门消费同一判定）。
pub(crate) fn readonly_rejection(db: &Database, plan: &PhysicalPlan) -> Option<SqlError> {
    if !db.is_readonly() {
        return None;
    }
    let kind = write_plan_kind(plan)?;
    Some(SqlError {
        message: format!("cannot execute {} in a read-only session", kind.name),
        sqlstate: Some(READ_ONLY_SQLSTATE.to_string()),
    })
}

/// MS69 Iteration 003（T9/D9）：写形状类别——6 个 DML/CALL 形状（`Data`）
/// 与 9 个 DDL 形状（`Ddl`）。类别与名字同由 [`write_plan_kind`] 的 15 变体
/// 清单派生，不另建第二份形状清单。
#[derive(Clone, Copy, PartialEq, Eq)]
enum WritePlanClass {
    /// 数据面写：全部隔离级别取独占写闸门（ISS85/R5）。
    Data,
    /// DDL 写：默认 RR/RC 取共享写闸门（既有按表窄化合同）；Serializable
    /// 仍取独占写闸门。
    Ddl,
}

/// 写形状描述符：名字服务只读 25006 拒绝文案，类别服务写闸门分派。
#[derive(Clone, Copy)]
struct WritePlanKind {
    name: &'static str,
    class: WritePlanClass,
}

impl WritePlanKind {
    /// 是否取独占写闸门：数据面写全部隔离级别独占；DDL 仅 Serializable 独占，
    /// 默认 RR 与 RC 取共享。
    fn takes_exclusive_gate(self, isolation: IsolationLevel) -> bool {
        match self.class {
            WritePlanClass::Data => true,
            WritePlanClass::Ddl => isolation == IsolationLevel::Serializable,
        }
    }
}

/// MS62 T5：写形状分类单源——15 写变体清单（实测以 `readonly_rejection`
/// 现持臂为准）。`readonly_rejection`（25006 面）与两叶写闸门消费同一判定；
/// 新增写变体必须加臂，读形状落 `None` 不误伤（契约测试在 Plan Review 侧
/// 核对枚举完备性）。
fn write_plan_kind(plan: &PhysicalPlan) -> Option<WritePlanKind> {
    let (name, class) = match plan {
        PhysicalPlan::Insert(_) => ("INSERT", WritePlanClass::Data),
        PhysicalPlan::Upsert(_) => ("UPSERT", WritePlanClass::Data),
        // MS20-T02 Iter001：INSERT SELECT 是 INSERT 形态，同一只读拒绝面
        //（新变体显式加臂——守卫先于源求值与目标写入）。
        PhysicalPlan::InsertSelect(_) => ("INSERT", WritePlanClass::Data),
        PhysicalPlan::Update(_) => ("UPDATE", WritePlanClass::Data),
        PhysicalPlan::Delete(_) => ("DELETE", WritePlanClass::Data),
        PhysicalPlan::CreateTable(_) => ("CREATE TABLE", WritePlanClass::Ddl),
        PhysicalPlan::CreateTableAsSelect(_) => ("CREATE TABLE AS SELECT", WritePlanClass::Ddl),
        PhysicalPlan::CreateIndex(_) => ("CREATE INDEX", WritePlanClass::Ddl),
        PhysicalPlan::AlterTable(_) => ("ALTER TABLE", WritePlanClass::Ddl),
        PhysicalPlan::DropIndex(_) => ("DROP INDEX", WritePlanClass::Ddl),
        PhysicalPlan::Truncate(_) => ("TRUNCATE", WritePlanClass::Ddl),
        PhysicalPlan::CreateView(_) => ("CREATE VIEW", WritePlanClass::Ddl),
        PhysicalPlan::DropView(_) => ("DROP VIEW", WritePlanClass::Ddl),
        // MS60 Iter004（T12）：CALL 写形状——可达面为 lib 调用方在只读打开的
        // `Database` 上注册操作后 CALL（CLI/serve 注册表恒空 → 计划期 42883
        // 先于本点）。
        PhysicalPlan::Call(_) => ("CALL", WritePlanClass::Data),
        PhysicalPlan::DropTable(_) => ("DROP TABLE", WritePlanClass::Ddl),
        // 防御臂：新增写变体未纳入枚举时不得误拒读形状（由契约测试在
        // Plan Review 侧核对枚举完备性）。
        _ => return None,
    };
    Some(WritePlanKind { name, class })
}

/// 只读写拒绝的 SQLSTATE 分类（PG `read_only_sql_transaction`，MS19 R2 通道）。
const READ_ONLY_SQLSTATE: &str = "25006";

/// MS68（D2/D4）：首写校验失败——begin 之后有写者提交，事务的 begin 快照
/// 已过期。语句零写入，事务毒化，调用方整笔重试。
fn serialization_conflict_error(tx_id: u64) -> SqlError {
    SqlError {
        message: format!(
            "serialization failure: transaction {tx_id} conflicts with a transaction \
             committed after it began; retry the transaction"
        ),
        sqlstate: Some(SERIALIZATION_FAILURE_SQLSTATE.to_string()),
    }
}

/// MS68（D3/R4）：毒化事务的任何语句——事务已被串行化冲突中止，回滚后
/// 整笔重试。
fn serialization_poisoned_error(tx_id: u64) -> SqlError {
    SqlError {
        message: format!(
            "serialization failure: transaction {tx_id} was aborted by a serialization \
             conflict; roll back and retry the transaction"
        ),
        sqlstate: Some(SERIALIZATION_FAILURE_SQLSTATE.to_string()),
    }
}

const STREAMING_REQUIRES_ROWS: &str = "streaming consumption requires a row-producing statement";

/// 隐式执行路径里落入查询臂的计划。写计划与 DDL 在打开游标时拒绝。
fn is_row_producing(plan: &PhysicalPlan) -> bool {
    !matches!(
        plan,
        PhysicalPlan::Insert(_)
            | PhysicalPlan::Upsert(_)
            | PhysicalPlan::InsertSelect(_)
            | PhysicalPlan::Update(_)
            | PhysicalPlan::Delete(_)
            | PhysicalPlan::CreateTable(_)
            | PhysicalPlan::CreateTableAsSelect(_)
            | PhysicalPlan::CreateIndex(_)
            | PhysicalPlan::DropIndex(_)
            | PhysicalPlan::AlterTable(_)
            | PhysicalPlan::Truncate(_)
            | PhysicalPlan::CreateView(_)
            | PhysicalPlan::DropView(_)
            // MS60 Iter004（T12）：CALL 非行产语句——显式加入白名单，否则
            // `open_rows` 会把 CALL 当行产语句放行（违反「非行语句在副作用
            // 之前拒绝」）。
            | PhysicalPlan::Call(_)
            | PhysicalPlan::DropTable(_)
    )
}

/// MS60 Iter003（T8）：DML 写节点目标提取——Insert/Upsert/InsertSelect/
/// Update/Delete 的目标表名。原显式事务附加写拒绝面（0A000，design D2）的
/// 目标判定 match 复用为此助手：MS60 R3 行为变更本体解除该拒绝面，参与
/// 开启点（`execute_stage_in_tx_routed`）消费同一判定，新写变体不得逃逸。
fn dml_write_target(plan: &PhysicalPlan) -> Option<&str> {
    match plan {
        PhysicalPlan::Insert(n) => Some(&n.table_name),
        PhysicalPlan::Upsert(n) => Some(&n.table_name),
        // MS20-T02 Iter001：INSERT SELECT 同为写面——守卫清单显式加臂，
        // 新变体不得逃逸。
        PhysicalPlan::InsertSelect(n) => Some(&n.table_name),
        PhysicalPlan::Update(n) => Some(&n.table_name),
        PhysicalPlan::Delete(n) => Some(&n.table_name),
        _ => None,
    }
}

/// MS10-T04：单结果执行路径（网络 / 显式事务）的多语句显式拒绝——
/// 两条路径共用同一文案；拒绝必须发生在 plan_stage / cache put 之前。
/// MS10-T04：多语句拒绝——单结果执行路径只支持单语句。
fn multi_statement_rejected(count: usize) -> SqlError {
    SqlError {
        message: format!(
            "only a single statement is supported on this path (got {count} statements); use the CLI (rtsql) to run multi-statement scripts"
        ),
        sqlstate: None,
    }
}

/// MS20-T02 Iter001（design D4）：把 `InsertSelect` 源完整物化为原生 Value
/// 行——CTAS 同款消费模式（不经 JSON/SQL 文本往返，不流式）。任何错误都在
/// 目标 begin / 写入之前返回。MS32 Iter003：返回 `StorageError`（原 String
/// 通道丢失变体信息，超限的 53200 分类穿不过去）；非超限错误的 Display
/// 与既有文案逐字节一致。
async fn materialize_insert_select_source(
    database: &Database,
    source: &PhysicalPlan,
    // MS60 Iter003（T8）：显式事务调用方传入主事务 id——参与文件的源扫描臂
    // 据此查参与注册表并按参与库自身解析快照（D10）；auto-commit 调用方传
    // `None`（注册表恒空，行为不变）。
    reader_tx_id: Option<u64>,
    snapshot: Option<Snapshot>,
    routed: &RoutedTables,
    budget: &SharedBudget,
) -> std::result::Result<Vec<Vec<Value>>, StorageError> {
    let mut select = match create_executor_from_plan(
        source.clone(),
        database,
        reader_tx_id,
        snapshot,
        routed,
        budget,
    )
    .await
    {
        Ok(executor) => executor,
        Err(e) => return Err(e),
    };
    let mut rows: Vec<Vec<Value>> = Vec::new();
    // MS32 Iter003（design D5）：源行在写入前整段驻留——逐行入账，峰值即
    // 全部源行；物化完成（函数返回前）整段出账：归一后的值成为计划字面
    // 量，不属算子驻留。
    let mut charged = 0u64;
    loop {
        match select.next().await {
            Ok(Some(ExecResult::Row(values))) => {
                let bytes = row_bytes(&values);
                budget.charge(bytes)?;
                charged += bytes;
                rows.push(values);
            }
            // 源计划恒为 SELECT（`build_insert_select` 产出），只有行输出；
            // RowId / AffectedRows 是写面信号，视为物化结束。
            Ok(Some(_)) | Ok(None) => break,
            Err(e) => return Err(e),
        }
    }
    budget.release(charged);
    Ok(rows)
}

/// MS20-T02 Iter001（design D4）：物化行按预编译位置拼装全宽目标行，并把
/// 计划归一为既有 `Insert`/`Upsert`——类型/NOT NULL/PK/UNIQUE/二级索引/
/// 冲突动作语义全部沿用既有写面，不复制提交/回滚逻辑。运行期行宽不符点名
/// 错误，不静默 zip 截断。MS63（D6/D7）：CHECK 编译产物由调用臂装配后
/// 传入（本函数保持纯函数），归一 `Insert`/`Upsert` 节点携带产物进既有
/// 求值门。
fn normalize_insert_select(
    node: &InsertSelectNode,
    rows: Vec<Vec<Value>>,
    checks: Vec<CompiledCheck>,
) -> std::result::Result<PhysicalPlan, String> {
    let mut values: Vec<Vec<Value>> = Vec::with_capacity(rows.len());
    for row in rows {
        if row.len() != node.source_width {
            return Err(format!(
                "INSERT ... SELECT source row width {} does not match planned width {}",
                row.len(),
                node.source_width
            ));
        }
        let mut full = node.fill.clone();
        for (requested, &target) in node.target_positions.iter().enumerate() {
            full[target] = row[requested].clone();
        }
        values.push(full);
    }
    match &node.upsert {
        Some((arbiter, action)) => Ok(PhysicalPlan::Upsert(UpsertNode {
            table_name: node.table_name.clone(),
            values,
            // INSERT SELECT 的源行在执行期物化——无计划期参数槽位。
            param_slots: Vec::new(),
            arbiter: arbiter.clone(),
            action: action.clone(),
            checks,
        })),
        None => Ok(PhysicalPlan::Insert(InsertNode {
            table_name: node.table_name.clone(),
            columns: node.columns.clone(),
            values,
            param_slots: Vec::new(),
            checks,
        })),
    }
}

/// MS20 T4：CTAS 物化执行（`execute_stage_routed` 混合臂的实现体）。
///
/// 顺序固定（design D5）：物化 SELECT → 类型推导 → 建表 → `flush_all` →
/// 隐式事务落行。`flush_all` 必须在建表之后、任何数据 WAL 记录之前：catalog
/// 不写 WAL，redo 按表名查 catalog 缺表即 `RedoFailed` 变砖；先 flush 让
/// 「残留 schema 完整的空表」成为崩溃后唯一可达形态。
///
/// 零副作用：物化/类型推导/建表三处失败都在写入之前（既有表零变化）；落行失败
/// 走 abort + 尽力 drop_table，同名可重试。
async fn execute_ctas_routed(
    database: &Database,
    node: &CreateTableAsSelectNode,
    routed: &RoutedTables,
    budget: &SharedBudget,
    statement_gate: Option<AutoCommitWriteGate>,
) -> std::result::Result<SqlOutcome, SqlError> {
    // MS34 Iter000（T01）：回收先于本语句的隐式事务——被放弃的上一条隐式
    // 语句必须在下一条写语句之前完成回滚。放在建表之前：回收失败不留半张
    // 表（既有表零变化）。
    if let Err(reclaim_err) = database.reclaim_abandoned_implicit_transactions().await {
        return Err(SqlError {
            message: format!("Reclaim failed: {}", reclaim_err),
            sqlstate: None,
        });
    }

    // 0. 目标已存在 → 与建表通道同型（`DuplicateTable`）拒绝。提前于物化，
    //    免去为注定失败的语句跑完整个源结果集；错误面与「物化后建表被拒」
    //    一致，既有表零变化。
    if database.table_manager.table_exists(&node.table_name) {
        return Err(SqlError {
            message: StorageError::DuplicateTable(node.table_name.clone()).to_string(),
            sqlstate: None,
        });
    }

    // 1. 物化源 SELECT（语句级快照，与查询路径同款；源可指向附加库）。
    let statement_snapshot = database.statement_snapshot(None).await;
    let create_start = submetric_start();
    let mut select = match create_executor_from_plan(
        *node.select.clone(),
        database,
        None,
        statement_snapshot,
        routed,
        budget,
    )
    .await
    {
        Ok(executor) => executor,
        Err(e) => return Err(executor_creation_error(e)),
    };
    if let Some(start) = create_start {
        record_measured_submetric(Module::Pipeline, "executor_creation", start);
    }

    let exec_start = submetric_start();
    let mut rows: Vec<Vec<Value>> = Vec::new();
    // MS32 Iter003（design D5）：CTAS 源行在写入前整段驻留——逐行入账，
    // 物化完成后整段出账（与 `materialize_insert_select_source` 同型）。
    let mut charged = 0u64;
    loop {
        match select.next().await {
            Ok(Some(ExecResult::Row(values))) => {
                let bytes = row_bytes(&values);
                if let Err(e) = budget.charge(bytes) {
                    return Err(executor_creation_error(e));
                }
                charged += bytes;
                rows.push(values);
            }
            // 源计划恒为 SELECT（`build_create_table_as_select` 产出），只有行
            // 输出；RowId / AffectedRows 是写面信号，视为物化结束。
            Ok(Some(_)) | Ok(None) => break,
            Err(e) => {
                return Err(SqlError {
                    message: e.to_string(),
                    sqlstate: None,
                })
            }
        }
    }
    budget.release(charged);
    if let Some(start) = exec_start {
        record_measured_submetric(Module::Pipeline, "executor_execution", start);
    }

    // 2. 类型推导（数据依赖）——不可行混合在此点名拒绝，catalog 仍零副作用。
    let schema = match infer_ctas_column_types(&node.columns, &rows) {
        Ok(schema) => schema,
        Err(failure) => {
            return Err(SqlError {
                message: failure.to_string(),
                sqlstate: Some(failure.sqlstate().to_string()),
            })
        }
    };

    // 3. 建表：首列沿用「未声明主键时首列为隐式主键」既有语义。
    let pk = node
        .columns
        .first()
        .cloned()
        .unwrap_or_else(|| "id".to_string());
    let columns: Vec<(String, StorageColumnType, bool, bool, Option<Value>)> = node
        .columns
        .iter()
        .cloned()
        .zip(schema)
        .map(|(name, column_type)| (name, column_type, false, false, None))
        .collect();
    if let Err(e) = database
        .table_manager
        // MS61 Iteration 001：CTAS 无 AUTOINCREMENT 声明面（列清单 + query
        // 混合形态已计划期拒绝）——恒 false。MS63：CTAS 表约束维持既有
        // 拒绝（design D8），无 CHECK 声明面——空清单。MS66：无组合 UNIQUE
        // 声明面——空清单。MS65 Iter001：无 FK 声明面——空清单。
        .create_table_with_constraints(
            &node.table_name,
            columns,
            &pk,
            false,
            false,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        )
        .await
    {
        return Err(SqlError {
            message: e.to_string(),
            sqlstate: None,
        });
    }

    // 5. catalog 落盘（先于任何数据 WAL 记录——见函数文档的崩溃一致性约束）。
    if let Err(e) = database.buffer_pool.flush_all().await {
        let _ = database.table_manager.drop_table(&node.table_name).await;
        return Err(SqlError {
            message: format!("Flush failed after CTAS create: {e}"),
            sqlstate: None,
        });
    }

    // 6. 隐式事务落行。
    let tx = database.transaction_manager.begin().await;
    let tx_id = tx.id();
    let _gate_lease = statement_gate.map(|gate| {
        database.register_auto_commit_write_gates(tx_id, vec![gate], None)
    });
    // MS34 Iter000（T01）：语句作用域守卫——语句 future 被放弃时守卫析构，
    // tx id 记入登记表，由下一个触发点回收；正常提交或中止成功后显式解除。
    let mut guard = database.implicit_tx_guard(tx_id);
    let table_meta = match database.table_manager.get_table(&node.table_name).await {
        Ok(table_meta) => table_meta,
        Err(e) => {
            let aborted = database
                .transaction_manager
                .abort(tx, &database.buffer_pool, &HashMap::new())
                .await
                .is_ok();
            // 中止失败时保留登记项——下一个触发点重试回收。
            if aborted {
                database.release_terminal_write_gates(tx_id);
                guard.disarm();
            }
            let _ = database.table_manager.drop_table(&node.table_name).await;
            return Err(SqlError {
                message: e.to_string(),
                sqlstate: None,
            });
        }
    };
    let count = rows.len() as u64;
    let mut insert = InsertExecutor::with_table_manager(
        table_meta.clone(),
        Some(database.table_manager.clone()),
        database.buffer_pool.clone(),
        database.transaction_manager.clone(),
        rows,
        tx_id,
        database.wal_buffer.clone(),
    );
    let mut insert_failure: Option<String> = None;
    loop {
        match insert.next().await {
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(e) => {
                insert_failure = Some(e.to_string());
                break;
            }
        }
    }

    // 7. 收口：失败 → abort + 尽力 drop_table（零副作用：同名可重试）。
    if let Some(message) = insert_failure {
        let abort_tables = HashMap::from([(node.table_name.clone(), table_meta)]);
        let aborted = database
            .transaction_manager
            .abort(tx, &database.buffer_pool, &abort_tables)
            .await
            .is_ok();
        // 中止失败时保留登记项——下一个触发点重试回收。
        if aborted {
            database.release_terminal_write_gates(tx_id);
            guard.disarm();
        }
        let _ = database.table_manager.drop_table(&node.table_name).await;
        return Err(SqlError {
            message,
            sqlstate: None,
        });
    }
    // 8. 收口：事务提交失败 → 尽力 drop_table（零副作用：同名可重试）。
    //    MS26 T5：水位检查**不在**本段内——它失败时事务已提交（WAL 已
    //    fsync、版本已标 committed），沿用上面的 drop_table 会删掉已提交
    //    数据的表，违反 `wal-auto-checkpoint` R4。故拆两段：事务提交本身
    //    失败才清理，提交成功后的 checkpoint 失败只点名传播（表存活）。
    let tx_tables = database.resolve_tx_tables(tx_id).await;
    if let Err(e) = database.commit_tx_terminal(tx, tx_tables).await {
        // 提交失败：确定失败已由提交入口清理；未知/本地最终化失败保持
        // fail-stop（不删表——已可能提交）。
        if !matches!(
            e,
            StorageError::CommitOutcomeUnknown { .. }
                | StorageError::CommittedLocalFinalizationFailed { .. }
        ) {
            let _ = database.table_manager.drop_table(&node.table_name).await;
        }
        return Err(SqlError {
            message: format!("Commit failed: {e}"),
            sqlstate: None,
        });
    }
    // MS34 Iter000（T01）：库属隐式事务已提交 → 解除语句作用域守卫（守卫
    // 析构时不再记入登记表）。
    guard.disarm();
    if let Err(e) = database.maybe_auto_checkpoint().await {
        return Err(SqlError {
            message: e.to_string(),
            sqlstate: None,
        });
    }
    Ok(SqlOutcome::AffectedRows(count))
}

/// MS20 T4：CTAS 输出列类型推导（design D5 step 3）。
///
/// 全 NULL → `STRING(255)`（沿用 DDL 路径 VARCHAR 默认长度，见
/// `ColumnDef::to_schema_column`）；同型保留；`Int∪Float` → `FLOAT`
/// （无损提升，与 MS24 FLOAT 列写面同语义）；其余混合点名拒绝。
///
/// MS29 T2：`pub(crate)` 供 CLI import 免建表导入复用同一推导矩阵
/// （逻辑零改动）。
pub(crate) fn infer_ctas_column_types(
    columns: &[String],
    rows: &[Vec<Value>],
) -> std::result::Result<Vec<StorageColumnType>, PlanError> {
    let mut inferred: Vec<StorageColumnType> = Vec::with_capacity(columns.len());
    for (index, name) in columns.iter().enumerate() {
        let mut current: Option<StorageColumnType> = None;
        for row in rows {
            // 行宽不足的槽位按 NULL 参与推导（缺列不制造类型冲突）。
            let Some(observed) = row.get(index).and_then(ctas_value_type) else {
                continue;
            };
            current = Some(match (current, observed) {
                (None, column_type) => column_type,
                (Some(previous), column_type) if previous == column_type => previous,
                // Int∪Float → FLOAT（无损提升，与 MS24 FLOAT 列写面同语义）
                (Some(StorageColumnType::Int), StorageColumnType::Float)
                | (Some(StorageColumnType::Float), StorageColumnType::Int) => {
                    StorageColumnType::Float
                }
                (Some(previous), column_type) => {
                    return Err(PlanError::CtasColumnTypeConflict(format!(
                        "{name} ({}, {})",
                        ctas_type_name(&previous),
                        ctas_type_name(&column_type)
                    )));
                }
            });
        }
        inferred.push(current.unwrap_or(StorageColumnType::String(255)));
    }
    Ok(inferred)
}

/// MS20 T4：单个 `Value` 的存储列类型；`NULL` 返回 `None`（参与任意类型）。
fn ctas_value_type(value: &Value) -> Option<StorageColumnType> {
    match value {
        Value::Null => None,
        Value::Int(_) => Some(StorageColumnType::Int),
        Value::Float(_) => Some(StorageColumnType::Float),
        Value::Bool(_) => Some(StorageColumnType::Bool),
        Value::String(_) => Some(StorageColumnType::String(255)),
        Value::Date(_) => Some(StorageColumnType::Date),
        Value::Timestamp(_) => Some(StorageColumnType::Timestamp),
        Value::Decimal(_) => {
            let scale = value.decimal_parts().map(|(_, scale)| scale).unwrap_or(0);
            Some(StorageColumnType::Decimal {
                precision: scale.max(38),
                scale,
            })
        }
        Value::Blob(_) => Some(StorageColumnType::Blob),
    }
}

/// MS20 T4：类型点名文案（与 `insert.rs::column_type_name` 同款大写形态）。
fn ctas_type_name(column_type: &StorageColumnType) -> &'static str {
    match column_type {
        StorageColumnType::Int => "INT",
        StorageColumnType::String(_) => "STRING",
        StorageColumnType::Float => "FLOAT",
        StorageColumnType::Bool => "BOOL",
        StorageColumnType::Date => "DATE",
        StorageColumnType::Timestamp => "TIMESTAMP",
        StorageColumnType::Decimal { .. } => "DECIMAL",
        StorageColumnType::Blob => "BLOB",
    }
}

/// Execute one SQL statement inside an existing user transaction (MS07-T04).
///
/// Reuses the same parse/plan stages as the implicit pipeline; execution
/// goes through `execute_stage_in_tx`, which threads the user's `tx_id`
/// into DML executors and skips the implicit begin/commit/abort wrapping.
pub async fn execute_in_tx(
    database: &Database,
    sql: &str,
    tx_id: u64,
) -> std::result::Result<SqlOutcome, SqlError> {
    // MS31 Iteration 001：无参路径等价 `params = &[]`。
    execute_in_tx_with_params(database, sql, &[], tx_id).await
}

/// MS31 Iteration 001（T7）：显式事务内的参数化执行入口。
///
/// 与隐式路径同流程（parse → 编号 → 个数校验 → plan → 物化 → 执行），
/// DML 消费调用方的 `tx_id`——事务语义与既有 `execute_in_tx` 一致。
pub async fn execute_in_tx_with_params(
    database: &Database,
    sql: &str,
    params: &[Value],
    tx_id: u64,
) -> std::result::Result<SqlOutcome, SqlError> {
    let mut statements = match parse_stage(sql).await {
        Ok(s) => s,
        Err(failure) => {
            return Err(SqlError {
                message: failure.message,
                sqlstate: Some(failure.sqlstate.to_string()),
            })
        }
    };
    if statements.len() > 1 {
        return Err(multi_statement_rejected(statements.len()));
    }
    let stmt = match statements.first_mut() {
        Some(s) => s,
        None => {
            return Err(SqlError {
                message: "No statement executed".to_string(),
                sqlstate: None,
            })
        }
    };
    // 占位符编号（形态拒绝面）与个数校验——计划前、零副作用。
    let placeholder_count = match assign_placeholder_indices(stmt) {
        Ok(count) => count,
        Err(error) => {
            let failure = PlanFailure::from(error);
            return Err(SqlError {
                message: failure.to_string(),
                sqlstate: Some(failure.sqlstate.to_string()),
            });
        }
    };
    if placeholder_count != params.len() {
        return Err(parameter_count_mismatch(placeholder_count, params.len()));
    }
    let mut plan = match plan_stage(database, sql, stmt).await {
        Ok(p) => p,
        Err(failure) => {
            return Err(SqlError {
                message: failure.to_string(),
                sqlstate: Some(failure.sqlstate.to_string()),
            })
        }
    };
    if !params.is_empty() {
        materialize_params(&mut plan, params);
    }
    execute_stage_in_tx(database, plan, tx_id).await
}

/// Stage-3 execution for a user transaction (MS07-T04).
///
/// DML nodes consume the caller's `tx_id` (`create_executor_from_plan`
/// contract from MS06-T01) and run without any implicit transaction
/// wrapping. Query and other nodes receive `Some(tx_id)` as well but ignore
/// it for visibility (scans consume the transaction's statement snapshot).
/// DDL executes immediately and clears the plan cache, mirroring the
/// implicit path. A failed statement returns an error response and leaves
/// the transaction alive for the caller to commit or roll back.
pub async fn execute_stage_in_tx(
    database: &Database,
    plan: PhysicalPlan,
    tx_id: u64,
) -> std::result::Result<SqlOutcome, SqlError> {
    execute_stage_in_tx_routed(database, plan, tx_id, &RoutedTables::new()).await
}

/// MS20 T2：带路由上下文的 `execute_stage_in_tx`（显式事务内跨库 SELECT 走此
/// 路径——主库部分用会话事务，附加库部分各用自身快照，design 假设 4）。
pub async fn execute_stage_in_tx_routed(
    database: &Database,
    plan: PhysicalPlan,
    tx_id: u64,
    routed: &RoutedTables,
) -> std::result::Result<SqlOutcome, SqlError> {
    execute_stage_in_tx_routed_gated(database, plan, tx_id, routed, WriteGatePolicy::Acquire).await
}

/// `execute_stage_in_tx_routed` 的闸门感知实现体（公开签名不变）。
async fn execute_stage_in_tx_routed_gated(
    database: &Database,
    plan: PhysicalPlan,
    tx_id: u64,
    routed: &RoutedTables,
    policy: WriteGatePolicy,
) -> std::result::Result<SqlOutcome, SqlError> {
    // MS68（T2/D3/R4）/ MS69（T2/D3）：串行化冲突毒化的事务不排队、不产生
    // 任何副作用——RR 与 Serializable 的任何语句（含读）在本叶第一行即返回
    // 40001，先于只读拒绝与写闸门。
    if matches!(
        database.isolation,
        IsolationLevel::RepeatableRead | IsolationLevel::Serializable
    ) && database.transaction_manager.is_poisoned(tx_id).await
    {
        return Err(serialization_poisoned_error(tx_id));
    }
    // MS26 T2：只读拒绝面（与 `execute_stage_routed` 同点，理由见该处）。
    // 优先级高于既有的「显式事务内不支持」0A000 拒绝——只读会话的写语句
    // 先按只读状态点名，事务保持活跃（沿既有语句级失败语义）。
    if let Some(rejection) = readonly_rejection(database, &plan) {
        return Err(rejection);
    }
    // MS70 T1（ISS90）：WAL 粘性失败（fail-stop）后显式事务写语句入口
    // 拒绝；读语句可继续。
    if write_plan_kind(&plan).is_some() {
        if let Err(e) = database.ensure_wal_writable() {
            return Err(SqlError {
                message: e.to_string(),
                sqlstate: e.sqlstate().map(str::to_string),
            });
        }
        // MS70 T4：回收触发点在取得写闸门之前（避免被放弃事务的残闸挡住）。
        if let Err(reclaim_err) = database.reclaim_abandoned_implicit_transactions().await {
            return Err(SqlError {
                message: format!("Reclaim failed: {}", reclaim_err),
                sqlstate: None,
            });
        }
    }
    // MS62 T5：写闸门（与 `execute_stage_routed_gated` 同点同理由——两叶
    // 入口各挂一次；写形状持至本语句执行完成，读计划不取）。
    //
    // MS62 T9（Iteration 002）：显式事务写形状语句改守卫语义——首个写形状
    // 语句预算等待取得闸门 guard 后登记进持有注册表（脱离语句作用域，持
    // 至事务终结：`commit_dispatch` / `rollback` 入口单点释放）；本事务
    // 后续写语句登记命中即直接进入（防重入，`Held` 同型）；取得超预算 →
    // `DatabaseLocked` 族点名（语句级失败不中止事务——重试即再走预算等待）。
    if policy == WriteGatePolicy::Acquire
        && write_plan_kind(&plan).is_some()
        && !database.tx_write_gate_held(tx_id)
    {
        let guard = database.acquire_write_gate().await?;
        // MS68（T2/D1/D2）：Serializable 首写校验——取得独占闸门之后、登记
        // 之前。begin 之后有任何写者提交 ⇒ begin 快照已过期：guard 直接
        // drop（不登记、不留残闸），事务毒化，语句零写入。校验通过即意味
        // 着 begin 以来没有提交，事务持闸门至提交期间也不会有提交。
        if database.isolation == IsolationLevel::Serializable
            && !database.transaction_manager.first_write_permitted(tx_id).await
        {
            drop(guard);
            database.transaction_manager.poison(tx_id).await;
            return Err(serialization_conflict_error(tx_id));
        }
        database.register_tx_write_gate(tx_id, guard);
    }
    // MS60 Iter003（T8）：附加写目标 → 参与事务开启点（原 0A000 拒绝面随
    // R3 行为变更解除）。写目标命中路由即在该文件开启本逻辑事务的参与事务
    // （每逻辑事务每文件一个：已登记即复用同一参与 tx id，跨语句存活）；
    // 开启先于源求值 / 执行器构造（InsertSelect 臂的附加参与源扫描依赖本
    // 登记解析参与快照）。语句失败不中止参与事务（镜像主库语句级失败语义
    // ——`explicit_tx_survives_failed_statement` 合同）；只读拒绝（上）仍
    // 先于本点。
    //
    // MS62 T9（Iteration 002）：附加写目标另在参与库自身闸门上预算等待取得
    // 并登记进参与库注册表（键 = 参与事务 id，持至事务终结；组路径释放遍历
    // roster 全员——漏释放任一成员 = 实质缺陷，跨文件用例锁定）。锁序主库
    // → 参与库全局一致（同语句先主库叶、后参与库）。幂等：同事务后续附加
    // 写语句登记命中即直接进入。
    let attached_participant: Option<(Arc<Database>, u64)> = match dml_write_target(&plan) {
        Some(target) => match routed.get(target) {
            Some(entry) => {
                let participant_tx_id = open_or_reuse_participant(database, tx_id, entry).await;
                Some((entry.db.clone(), participant_tx_id))
            }
            None => None,
        },
        None => None,
    };
    if let Some((participant_db, participant_tx_id)) = &attached_participant {
        if !participant_db.tx_write_gate_held(*participant_tx_id) {
            let guard = participant_db.acquire_write_gate().await?;
            participant_db.register_tx_write_gate(*participant_tx_id, guard);
        }
    }
    // MS32 Iter003（design D4）：语句级预算（与 `execute_stage_routed` 同点
    // 构造——两叶子覆盖全部执行入口）。
    let budget: SharedBudget = Arc::new(QueryBudget::new(database.query_memory_limit()));
    // MS31-T01：列元数据装配（与 `execute_stage_routed` 同点、同单源）。
    let output_columns = PlanBuilder::new().get_plan_output_columns(&plan);
    let output_types = resolve_type_slots(database, routed, plan_type_slots(&plan)).await;
    match &plan {
        PhysicalPlan::CreateTable(_)
        | PhysicalPlan::DropTable(_)
        // MS21 Iter005 (T5-b/T5-d/D13)：CREATE/DROP VIEW 沿 CREATE TABLE
        // 现状——catalog-only，立即生效、不随回滚撤销。
        | PhysicalPlan::CreateView(_)
        | PhysicalPlan::DropView(_) => {
            let executor: Box<dyn Executor + Send> = match &plan {
                PhysicalPlan::CreateTable(_) => Box::new(CreateTableExecutor::new(
                    plan.clone(),
                    Arc::new(database.clone()),
                )),
                PhysicalPlan::DropTable(_) => Box::new(DropTableExecutor::new(
                    plan.clone(),
                    Arc::new(database.clone()),
                )),
                PhysicalPlan::CreateView(_) => Box::new(CreateViewExecutor::new(
                    plan.clone(),
                    Arc::new(database.clone()),
                )),
                PhysicalPlan::DropView(_) => Box::new(DropViewExecutor::new(
                    plan.clone(),
                    Arc::new(database.clone()),
                )),
                _ => unreachable!("DDL match already filtered"),
            };
            let response = execute_executor(executor).await;
            bump_schema_version(database);
            response
        }
        PhysicalPlan::CreateTableAsSelect(_) => {
            // MS20 T4：CTAS 的物化面要求「建表 + 一次独立隐式事务」整体原子，
            // 显式事务内的会话态（含用户已执行的写）不能被中途 abort /
            // drop_table 破坏 —— 点名拒绝。拒绝点在 execute 之前、会话事务
            // 之外，CLI 与 lib 两条在途路径共用同一文案。
            Err(SqlError {
                message: "CREATE TABLE AS SELECT is not supported inside a transaction".to_string(),
                sqlstate: Some("0A000".to_string()),
            })
        }
        // MS21 Iter002 (D13/T2-c)：显式事务内 CREATE/DROP INDEX 点名拒绝
        // （0A000，CTAS 先例同型——回填与登记一致性依赖无并发未提交写窗口）。
        PhysicalPlan::CreateIndex(_) => Err(SqlError {
            message: "CREATE INDEX is not supported inside a transaction".to_string(),
            sqlstate: Some("0A000".to_string()),
        }),
        PhysicalPlan::Analyze(_) => Err(SqlError {
            message: "ANALYZE is not supported inside a transaction".to_string(),
            sqlstate: Some("0A000".to_string()),
        }),
        PhysicalPlan::DropIndex(_) => Err(SqlError {
            message: "DROP INDEX is not supported inside a transaction".to_string(),
            sqlstate: Some("0A000".to_string()),
        }),
        // MS21 Iter003 (T3-b/D13)：显式事务内 ALTER 执行期点名拒绝（0A000，
        // D13——ADD/DROP 的重写一致性依赖无并发未提交写窗口）。
        PhysicalPlan::AlterTable(_) => Err(SqlError {
            message: "ALTER TABLE is not supported inside a transaction".to_string(),
            sqlstate: Some("0A000".to_string()),
        }),
        // MS21 Iter004 (T4-a/D13)：显式事务内 TRUNCATE 执行期点名拒绝（0A000，
        // 物理页释放不可回滚；拒绝先于执行器产生任何副作用）。
        PhysicalPlan::Truncate(_) => Err(SqlError {
            message: "TRUNCATE TABLE is not supported inside a transaction".to_string(),
            sqlstate: Some("0A000".to_string()),
        }),
        PhysicalPlan::InsertSelect(node) => {
            // MS20-T02 Iter001（design D4）：显式事务内的 INSERT SELECT——主库
            // 与附加目标共用本臂（MS60 Iter003 T8：附加写目标已在顶部参与开
            // 启点开启/复用参与事务，0A000 拒绝面已随 R3 解除；只读（25006）
            // 拒绝仍在顶部、先于源求值）。物化沿用会话事务的语句级快照（自身
            // 未提交写可见），插入复用该 tx_id，不另开提交点。
            let snapshot = database.statement_snapshot(Some(tx_id)).await;
            let rows = match materialize_insert_select_source(
                database,
                &node.source,
                Some(tx_id),
                snapshot,
                routed,
                &budget,
            )
            .await
            {
                Ok(rows) => rows,
                Err(e) => return Err(executor_creation_error(e)),
            };
            // MS63（D6/D7）：目标表 CHECK 编译装配（auto-commit 臂同型）——
            // 空清单直通；编译失败携带 `sqlstate()` 点名拒绝语句，事务保持
            // 活跃（错误经本臂返回，不另开提交点）。
            let checks = match compile_pipeline_checks(routed, database, &node.table_name).await {
                Ok(checks) => checks,
                Err(e) => return Err(e),
            };
            let normalized = match normalize_insert_select(node, rows, checks) {
                Ok(plan) => plan,
                Err(message) => {
                    return Err(SqlError {
                        message,
                        sqlstate: None,
                    })
                }
            };
            // 归一后的 Insert/Upsert 落 `_` 通用臂：会话事务保持活跃，提交/
            // 回滚由调用方收口。
            Box::pin(execute_stage_in_tx_routed_gated(
                database,
                normalized,
                tx_id,
                routed,
                WriteGatePolicy::Held,
            ))
            .await
        }
        // MS60 Iter004（T13/D10/D12）：显式事务内 CALL 编排臂——handler +
        // 会话主 tx id + 主库语句快照上下文；无 begin/commit（会话事务拥有
        // 生命周期——提交/回滚由调用方收口）。附加写目标由上下文 write_row
        // 逐个开启参与事务（`open_or_reuse_participant`，键 = 会话 tx id——
        // 会话 COMMIT/ROLLBACK 的组分流现状通道）；执行器只收目标库自身
        // tx id（D10）。语句失败 → 原错误返回、事务保持活跃（S1 语义镜像
        // ——参与注册表不清册，随会话收口）；不武装守卫（显式事务无「语句
        // 放弃回收」语义——与两叶子 DML 臂无守卫同判，S5 取消形态的写入
        // 随会话事务存活）。
        PhysicalPlan::Call(node) => {
            let handler = match database.operation_handler(&node.name) {
                Some(entry) => entry.handler,
                None => {
                    return Err(SqlError {
                        message: format!("operation '{}' is not registered", node.name),
                        sqlstate: Some(
                            crate::parser::PlanError::UndefinedOperation(String::new())
                                .sqlstate()
                                .to_string(),
                        ),
                    })
                }
            };
            let write_count = Arc::new(std::sync::atomic::AtomicU64::new(0));
            let context = OperationContext {
                database: Arc::new(database.clone()),
                route_dbs: node.route_dbs.clone(),
                main_tx_id: tx_id,
                budget: budget.clone(),
                guards: Arc::new(std::sync::Mutex::new(Vec::new())),
                armed_participants: Arc::new(std::sync::Mutex::new(Vec::new())),
                arm_participants: false,
                write_count: write_count.clone(),
            };
            (handler)(context, node.args.clone()).await?;
            Ok(SqlOutcome::AffectedRows(
                write_count.load(std::sync::atomic::Ordering::SeqCst),
            ))
        }
        _ => {
            // MS09 Iter000 (D4): in-transaction statements take their
            // statement-start snapshot with the transaction's own id as the
            // reader (self writes stay visible via `is_visible_self`); MS69
            // (D1) extends the same snapshot threading to default
            // RepeatableRead begin snapshots.
            //
            // MS60 Iter003（T8）：附加写目标 → 执行器以参与事务 id 构造（版本
            // 头 / WAL / record_version 落在附加文件自身，D10）；主库目标与
            // 纯读语句维持主事务 id。MS69（T1/D1）：快照按有效事务所属库
            //（主库或参与库）自身 `statement_snapshot(Some(effective_tx_id))`
            // 解析——参与库快照不借用主库派生对象。
            let (effective_tx_id, statement_snapshot) = match &attached_participant {
                Some((participant_db, participant_tx_id)) => (
                    *participant_tx_id,
                    participant_db
                        .statement_snapshot(Some(*participant_tx_id))
                        .await,
                ),
                None => (tx_id, database.statement_snapshot(Some(tx_id)).await),
            };
            match create_executor_from_plan(
                plan,
                database,
                Some(effective_tx_id),
                statement_snapshot,
                routed,
                &budget,
            )
            .await
            {
                Ok(executor) => {
                    let response = execute_executor(executor).await;
                    // MS69 T2-R1：路由参与库执行器命中过期 begin 快照写时只毒化
                    // 参与库事务并返回 40001；返回调用方之前同步毒化主库逻辑
                    // 事务，后续主库语句/游标/COMMIT 沿既有毒化检查点拒绝或
                    // 整笔回滚。该错误码仅由 begin 快照过期写产生（RC 语句视图
                    // 回退、约束失败与 DatabaseLocked 不产生 40001），主库自身
                    // 冲突已由主库执行器毒化。
                    if attached_participant.is_some()
                        && matches!(
                            &response,
                            Err(err)
                                if err.sqlstate.as_deref() == Some(SERIALIZATION_FAILURE_SQLSTATE)
                        )
                    {
                        database.transaction_manager.poison(tx_id).await;
                    }
                    // MS31-T01：列元数据装配（与隐式事务路径同点、同单源）。
                    Ok(attach_column_metadata(response?, output_columns, output_types))
                }
                Err(e) => Err(executor_creation_error(e)),
            }
        }
    }
}

/// 统一诊断的统一 stderr 出口（ms58 T8 / design D9 / M22）：按会话 Detail
/// 渲染一条摘要，非空写一次 stderr。库入口 `execute_inner` 与会话包装
/// `with_statement_summary` 共用这一份——`pipeline.rs` 不新增第二个出口，
/// `cli` 不直接写诊断。
fn render_statement_summary(database: &Database, summary: &Summary) {
    let text = database
        .diagnostics_session()
        .render_with_session_detail(summary);
    if !text.is_empty() {
        eprintln!("{text}");
    }
}

/// 会话路径的语句摘要包装（ms58 T8 / design D9）：采集关闭时直接运行
/// `run`，原样返回。采集打开时绑定语句阶段并先开根作用域，所以语句总耗时
/// 包含解析。`run` 返回 `Ok(false)` 表示这条文本没有经过语句管道（ATTACH、
/// 事务语句、元命令），丢弃摘要；`Ok(true)` 与 `Err` 各按成败形成摘要并写
/// 一次 stderr。one-shot 不进入本函数（A13）。只供会话路径（cli）使用。
#[cfg(feature = "cli")]
pub(crate) async fn with_statement_summary<F, E>(
    database: &Database,
    sql: &str,
    run: F,
) -> std::result::Result<bool, E>
where
    F: std::future::Future<Output = std::result::Result<bool, E>>,
{
    if !database.diagnostics_collecting() {
        return run.await;
    }
    crate::diagnostics::with_statement_stages(async {
        let scope = database.diagnostics_session().enter_statement(sql);
        let result = run.await;
        if let Some(scope) = scope {
            match &result {
                Ok(false) => scope.discard(),
                Ok(true) => {
                    if let Some(summary) = scope.end_ok() {
                        render_statement_summary(database, &summary);
                    }
                }
                Err(_) => {
                    if let Some(summary) = scope.end_err() {
                        render_statement_summary(database, &summary);
                    }
                }
            }
        }
        result
    })
    .await
}

async fn execute_inner(
    database: &Database,
    sql: &str,
    params: &[Value],
) -> std::result::Result<SqlOutcome, SqlError> {
    // MS44 Iter001（T2）：任务内阶段绑定存在时开根作用域（含 SQL 文本）——
    // Ok / Err 显式结束（end_ok / end_err），语句 future 被放弃时随 future
    // 析构按 Dropped 记录。
    let statement_scope = database.diagnostics_session().enter_statement(sql);

    let response = execute_staged(database, sql, params, statement_scope.is_some()).await;

    // MS44 Iter001（T2）：Result 确定后结束根作用域形成摘要；按会话 Detail
    // 渲染本语句摘要，非空写一次 stderr（design D2）。默认配置（采集全关）
    // 无摘要、`Detail::Off` 渲染为空——结构性不写；诊断投递在语句执行过程
    // 中不写 stderr。渲染与 stderr 写入经 D9 的统一出口。
    if let Some(scope) = statement_scope {
        let summary = match &response {
            Ok(_) => scope.end_ok(),
            Err(_) => scope.end_err(),
        };
        if let Some(summary) = summary {
            render_statement_summary(database, &summary);
        }
    }

    response
}

/// 语句的缓存查找与 parse / plan / execute 分段（原 `execute_inner` 主体）。
///
/// MS44 Iter001（T2）：`stage_timers`（会话采集打开）为真时每段取一次测量，
/// 上报诊断阶段（绑定不存在时 no-op）：每个阶段只测一次。
async fn execute_staged(
    database: &Database,
    sql: &str,
    params: &[Value],
    stage_timers: bool,
) -> std::result::Result<SqlOutcome, SqlError> {
    // Step 1: cache lookup (cache_hit_check 子指标保持)
    let cache_hit_check_start = if stage_timers {
        Some(Instant::now())
    } else {
        None
    };
    // MS31 Iteration 001：参数化通道不消费 plan cache——cache key 只含 SQL
    // 文本，不含参数值；同一文本在不同参数值下的计划不成立。
    let cached_plan = if params.is_empty() {
        database.plan_cache.get(sql)
    } else {
        None
    };
    if let Some(start) = cache_hit_check_start {
        let elapsed = start.elapsed();
        // 命中路径 cache_hit_check 同时是诊断阶段；未命中路径不作为诊断阶段
        //（design D4）。
        if cached_plan.is_some() {
            record_stage(Module::Pipeline, "cache_hit_check", elapsed);
        }
    }

    if let Some(plan) = cached_plan {
        // Cache hit — skip parse + plan, directly execute.
        let execute_start = if stage_timers {
            Some(Instant::now())
        } else {
            None
        };
        // MS44 Iter001（T2）：execute 开为 open 阶段——`Database::commit` 在此
        // 期间把 commit 记为其子阶段。诊断照记 execute 阶段。
        open_stage(Module::Pipeline, "execute");
        let response = execute_stage(database, plan).await;
        if let Some(start) = execute_start {
            close_stage("execute", start.elapsed());
        }
        return response;
    }

    // Cache miss — three-stage pipeline.

    // Stage 1: parse
    let parse_start = if stage_timers {
        Some(Instant::now())
    } else {
        None
    };
    // MS44 Iter002（T3）：parse 开为 open 阶段——等待归属「当时最内层 open
    // 阶段」，闭合后的结构与 Iteration 001 等价（parse 仍是根的直接子阶段）。
    if parse_start.is_some() {
        open_stage(Module::Pipeline, "parse");
    }
    let parse_outcome = parse_stage(sql).await;
    if let Some(start) = parse_start {
        close_stage("parse", start.elapsed());
    }
    let mut statements = match parse_outcome {
        Ok(s) => s,
        Err(failure) => {
            return Err(SqlError {
                message: failure.message,
                sqlstate: Some(failure.sqlstate.to_string()),
            });
        }
    };
    // MS10-T04：单结果执行路径仅支持单语句——多语句从静默截断改为显式拒绝，
    // 拒绝发生在 plan_stage / cache put 之前（完整串键污染随之消失）。
    if statements.len() > 1 {
        return Err(multi_statement_rejected(statements.len()));
    }
    let stmt = match statements.first_mut() {
        Some(s) => s,
        None => {
            return Err(SqlError {
                message: "No statement executed".to_string(),
                sqlstate: None,
            });
        }
    };

    // MS31 Iteration 001（T5/T7）：占位符编号（SQL 文本序）与形态拒绝面——
    // 非裸占位符形态 / DDL 内占位符在此点名拒绝（计划前、零副作用）。
    let placeholder_count = match assign_placeholder_indices(stmt) {
        Ok(count) => count,
        Err(error) => {
            let failure = PlanFailure::from(error);
            return Err(SqlError {
                message: failure.to_string(),
                sqlstate: Some(failure.sqlstate.to_string()),
            });
        }
    };
    // 个数校验：期望 N 实际 M——计划前拒绝（零副作用）。
    if placeholder_count != params.len() {
        return Err(parameter_count_mismatch(placeholder_count, params.len()));
    }

    // Stage 2: plan
    let plan_start = if stage_timers {
        Some(Instant::now())
    } else {
        None
    };
    // MS44 Iter002（T3）：plan 同 parse 开为 open 阶段（闭合后仍是根的
    // 直接子阶段）。
    if plan_start.is_some() {
        open_stage(Module::Pipeline, "plan");
    }
    let plan_outcome = plan_stage(database, sql, stmt).await;
    if let Some(start) = plan_start {
        close_stage("plan", start.elapsed());
    }
    let mut plan = match plan_outcome {
        Ok(p) => p,
        Err(failure) => {
            return Err(SqlError {
                message: failure.to_string(),
                sqlstate: Some(failure.sqlstate.to_string()),
            });
        }
    };

    // MS31 Iteration 001（T7）：参数物化——表达式位注入（谓词 / 投影 / UPDATE
    // 赋值右值）+ DML 值位槽位物化（INSERT / UPSERT 待插值位）。
    if !params.is_empty() {
        materialize_params(&mut plan, params);
    }

    // Stage 3: execute
    let execute_start = if stage_timers {
        Some(Instant::now())
    } else {
        None
    };
    // MS44 Iter001（T2）：execute 开为 open 阶段（隐式 DML 提交的 commit 挂
    // 其下）。
    open_stage(Module::Pipeline, "execute");
    let response = execute_stage(database, plan).await;
    if let Some(start) = execute_start {
        close_stage("execute", start.elapsed());
    }
    response
}

/// MS31 Iteration 002（T10）：预编译语句的计划构建——与 `execute_with_params`
/// 同序（parse → 单语句 → 占位符编号 → plan），但**不写 plan cache**
/// （预编译语句自持计划）。
///
/// 返回 `(计划, 占位符个数)`：占位符个数在 prepare 期确定，执行期据此校验
/// 参数个数（错误面与参数化执行通道同源）。
pub(crate) async fn plan_prepared(
    database: &Database,
    sql: &str,
) -> std::result::Result<(PhysicalPlan, usize), SqlError> {
    let mut statements = match parse_stage(sql).await {
        Ok(s) => s,
        Err(failure) => {
            return Err(SqlError {
                message: failure.message,
                sqlstate: Some(failure.sqlstate.to_string()),
            })
        }
    };
    if statements.len() > 1 {
        return Err(multi_statement_rejected(statements.len()));
    }
    let stmt = match statements.first_mut() {
        Some(s) => s,
        None => {
            return Err(SqlError {
                message: "No statement executed".to_string(),
                sqlstate: None,
            })
        }
    };
    // 占位符编号（形态拒绝面）——与参数化执行通道同源同序。
    let placeholder_count = match assign_placeholder_indices(stmt) {
        Ok(count) => count,
        Err(error) => {
            let failure = PlanFailure::from(error);
            return Err(SqlError {
                message: failure.to_string(),
                sqlstate: Some(failure.sqlstate.to_string()),
            });
        }
    };
    let plan = match plan_stage_uncached(database, sql, stmt).await {
        Ok(p) => p,
        Err(failure) => {
            return Err(SqlError {
                message: failure.to_string(),
                sqlstate: Some(failure.sqlstate.to_string()),
            })
        }
    };
    Ok((plan, placeholder_count))
}

/// MS31 Iteration 001（T7）：参数个数不符——点名「期望 N 实际 M」。
///
/// 拒绝发生在计划前（零副作用）；SQLSTATE 用解析类 42601（语句级拒绝）。
pub(crate) fn parameter_count_mismatch(expected: usize, actual: usize) -> SqlError {
    SqlError {
        message: format!(
            "Parameter count mismatch: expected {expected} placeholder(s), got {actual} parameter(s)"
        ),
        sqlstate: Some(PARSE_SQLSTATE.to_string()),
    }
}

/// MS31 Iteration 001（T7）：参数物化。
///
/// - 表达式位（谓词 / 投影 / UPDATE 赋值右值）：同款 walk 注入
///   `__param_{i}` → 参数值；
/// - DML 值位（INSERT / UPSERT 待插值位）：按槽位把 `Value::Null` 占位换成
///   真实参数值——类型门 / NOT NULL / 键列门 / 索引维护全部沿用执行器既有
///   语义（在真实值上跑，与字面量语句同源）。
pub(crate) fn materialize_params(plan: &mut PhysicalPlan, params: &[Value]) {
    match plan {
        PhysicalPlan::Insert(node) => {
            materialize_value_slots(&mut node.values, &node.param_slots, params);
        }
        PhysicalPlan::Upsert(node) => {
            materialize_value_slots(&mut node.values, &node.param_slots, params);
            // DO UPDATE 赋值右值：参数槽位物化为字面量（执行器只见既有形态）。
            if let ConflictAction::DoUpdate(assignments) = &mut node.action {
                for assignment in assignments.iter_mut() {
                    if let UpsertValueExpr::Param(index) = assignment.expr {
                        if let Some(value) = params.get(index) {
                            assignment.expr = UpsertValueExpr::Literal(value.clone());
                        }
                    }
                }
            }
        }
        // MS60 Iter004（T12/D12）：CALL 实参槽位物化——计划期占位 NULL 位
        // 按槽位换成参数值（语义臂：位置 → 参数序号映射）。
        PhysicalPlan::Call(node) => {
            for slot in &node.param_slots {
                if let (Some(value), Some(arg)) = (
                    params.get(slot.param_index),
                    node.args.get_mut(slot.position),
                ) {
                    *arg = value.clone();
                }
            }
        }
        _ => {}
    }
    let param_values: Vec<(String, Value)> = params
        .iter()
        .enumerate()
        .map(|(index, value)| (format!("{PARAM_PREFIX}{index}"), value.clone()))
        .collect();
    inject_correlated_values(plan, &param_values);
}

/// 值位槽位物化——`values[row][col] = params[param_index]`。
fn materialize_value_slots(values: &mut [Vec<Value>], slots: &[ValueParamSlot], params: &[Value]) {
    for slot in slots {
        let Some(value) = params.get(slot.param_index) else {
            continue;
        };
        let Some(row) = values.get_mut(slot.row) else {
            continue;
        };
        let Some(cell) = row.get_mut(slot.col) else {
            continue;
        };
        *cell = value.clone();
    }
}

/// MS32 Iter003（design D4）：执行错误的 SQLSTATE 分类——查询内存超限
/// 53200，CHECK 约束违反 23514（integrity_constraint_violation，MS63 D4
/// 单点追加），其余错误维持无分类（`sqlstate: None`）既有面。
fn storage_error_sqlstate(e: &StorageError) -> Option<String> {
    match e {
        StorageError::QueryMemoryExceeded { .. } => Some("53200".to_string()),
        StorageError::CheckViolation { .. } => Some("23514".to_string()),
        // MS65 Iter001（D13）：外键违反 → 23503（foreign_key_violation，
        // 单点新增映射）；依赖对象在位（DROP/TRUNCATE/DROP COLUMN 依赖拒
        // 绝）→ 2BP01（dependent_objects_still_exist，单点新增映射）。
        StorageError::ForeignKeyViolation { .. } => Some("23503".to_string()),
        StorageError::DependentObjectsExist { .. } => Some("2BP01".to_string()),
        // MS68 Iter000（D4）：串行化冲突 → 40001（serialization_failure）。
        StorageError::SerializationFailure(_) => {
            Some(SERIALIZATION_FAILURE_SQLSTATE.to_string())
        }
        _ => None,
    }
}

/// MS32 Iter003（design D4）：执行器创建 / 物化期错误转换——超限获得与
/// 漏斗出口相同的 `Execution error: ` 前缀与 53200（三公共入口同面），
/// 其余错误维持既有裸文案与无分类，逐字节不变。
fn executor_creation_error(e: StorageError) -> SqlError {
    match e {
        StorageError::QueryMemoryExceeded { .. } => SqlError {
            message: format!("Execution error: {e}"),
            sqlstate: storage_error_sqlstate(&e),
        },
        _ => SqlError {
            message: e.to_string(),
            sqlstate: None,
        },
    }
}

/// MS63（D4/D7 Review follow-up）/ MS65 Iter001（T5 Targets）：write_row
/// 执行循环错误映射——CHECK 违反（23514）与 FK 违反（23503）经
/// `storage_error_sqlstate` 单点分类（裸文案为 CALL 写面既有约定；SQL DML
/// 臂为 `Execution error: ` 前缀 + 分类，`execute_executor` 同面）。其余
/// 全部错误原样经 `executor_creation_error`（QueryMemoryExceeded 保持既有
/// 前缀 + 53200，其余裸文案无分类），既有错误合同逐字节不变。
fn write_row_execution_error(e: StorageError) -> SqlError {
    match &e {
        StorageError::CheckViolation { .. } | StorageError::ForeignKeyViolation { .. } => SqlError {
            message: e.to_string(),
            sqlstate: storage_error_sqlstate(&e),
        },
        _ => executor_creation_error(e),
    }
}

/// 四个打开入口共用的计划准备：解析、占位符、个数、计划和参数物化。
/// 错误文本与整段入口相同。成功返回的计划尚未执行。
async fn prepare_cursor_plan(
    database: &Database,
    sql: &str,
    params: &[Value],
) -> std::result::Result<PhysicalPlan, SqlError> {
    let mut statements = match parse_stage(sql).await {
        Ok(statements) => statements,
        Err(failure) => {
            return Err(SqlError {
                message: failure.message,
                sqlstate: Some(failure.sqlstate.to_string()),
            })
        }
    };
    if statements.len() > 1 {
        return Err(multi_statement_rejected(statements.len()));
    }
    let stmt = match statements.first_mut() {
        Some(stmt) => stmt,
        None => {
            return Err(SqlError {
                message: "No statement executed".to_string(),
                sqlstate: None,
            })
        }
    };
    let placeholder_count = match assign_placeholder_indices(stmt) {
        Ok(count) => count,
        Err(error) => {
            let failure = PlanFailure::from(error);
            return Err(SqlError {
                message: failure.to_string(),
                sqlstate: Some(failure.sqlstate.to_string()),
            });
        }
    };
    if placeholder_count != params.len() {
        return Err(parameter_count_mismatch(placeholder_count, params.len()));
    }
    let mut plan = match plan_stage(database, sql, stmt).await {
        Ok(plan) => plan,
        Err(failure) => {
            return Err(SqlError {
                message: failure.to_string(),
                sqlstate: Some(failure.sqlstate.to_string()),
            })
        }
    };
    if !params.is_empty() {
        materialize_params(&mut plan, params);
    }
    Ok(plan)
}

/// 打开查询游标。计划成功后先做只读拒绝，再判断是不是查询臂。
/// `tx_id` 为 `None` 时按自动提交查询建执行器；`Some` 时把调用方事务
/// 传进执行器，快照用该事务的语句快照。
pub(crate) async fn open_rows(
    database: &Database,
    sql: &str,
    params: &[Value],
    tx_id: Option<u64>,
) -> std::result::Result<RowCursor, SqlError> {
    let plan = prepare_cursor_plan(database, sql, params).await?;
    // MS68（T2-R1/D3/R4）/ MS69（T2/D3）：毒化的 RR/Serializable 事务在游标
    // 打开入口同样返回 40001——先于只读拒绝与行产判定，解析/计划错误优先级
    // 不变。
    if let Some(tx_id) = tx_id {
        if matches!(
            database.isolation,
            IsolationLevel::RepeatableRead | IsolationLevel::Serializable
        ) && database.transaction_manager.is_poisoned(tx_id).await
        {
            return Err(serialization_poisoned_error(tx_id));
        }
    }
    if let Some(rejection) = readonly_rejection(database, &plan) {
        return Err(rejection);
    }
    if !is_row_producing(&plan) {
        return Err(SqlError {
            message: STREAMING_REQUIRES_ROWS.to_string(),
            sqlstate: None,
        });
    }
    let names = PlanBuilder::new().get_plan_output_columns(&plan);
    let types = resolve_type_slots(database, &RoutedTables::new(), plan_type_slots(&plan)).await;
    let columns = declared_column_metadata(names, types);
    let budget: SharedBudget = Arc::new(QueryBudget::new(database.query_memory_limit()));
    let snapshot = database.statement_snapshot(tx_id).await;
    let routed = RoutedTables::new();
    let executor =
        match create_executor_from_plan(plan, database, tx_id, snapshot, &routed, &budget).await {
            Ok(executor) => executor,
            Err(error) => return Err(executor_creation_error(error)),
        };
    Ok(RowCursor::new(executor, columns))
}

impl RowCursor {
    /// 向根执行器拉取至多 `max` 行。`max == 0` 不调用 `next`。
    /// 执行错误被记住，之后的拉取返回同一个错误。
    pub async fn next_batch(
        &mut self,
        max: usize,
    ) -> std::result::Result<Vec<Vec<Value>>, SqlError> {
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        if max == 0 {
            return Ok(Vec::new());
        }
        let batch = match self.executor.next_batch(max).await {
            Ok(batch) => batch,
            Err(error) => {
                let message = match &error {
                    crate::storage::StorageError::SerializationFailure(_) => error.to_string(),
                    _ => format!("Execution error: {error}"),
                };
                let error = SqlError {
                    message,
                    sqlstate: storage_error_sqlstate(&error),
                };
                self.error = Some(error.clone());
                return Err(error);
            }
        };
        let mut rows = Vec::with_capacity(batch.len());
        for item in batch {
            match item {
                ExecResult::Row(values) => rows.push(values),
                ExecResult::AffectedRows(_) | ExecResult::RowId(_) => {
                    let error = SqlError {
                        message: "streaming consumption received a non-row result".to_string(),
                        sqlstate: None,
                    };
                    self.error = Some(error.clone());
                    return Err(error);
                }
            }
        }
        Ok(rows)
    }
}

/// Execute an executor and return the response
async fn execute_executor(
    mut executor: Box<dyn Executor + Send>,
) -> std::result::Result<SqlOutcome, SqlError> {
    // MS31-T01：执行面收集原生 `Value` 行——JSON 转换退到 CLI / 协议边界。
    let mut rows: Vec<Vec<Value>> = Vec::new();
    let mut affected_rows: Option<u64> = None;

    loop {
        match executor.next().await {
            Ok(Some(ExecResult::Row(values))) => {
                if rows.is_empty() {
                    note_first_delivered_row();
                }
                rows.push(values);
            }
            Ok(Some(ExecResult::AffectedRows(count))) => {
                affected_rows = Some(count);
            }
            Ok(Some(ExecResult::RowId(_))) => {}
            Ok(None) => break,
            Err(e) => {
                finish_delivered_rows(0);
                // MS69（T2）：过期快照写的 SerializationFailure 与 Serializable
                // 冲突错误共用固定文案前缀 `serialization failure: `；其余执行
                // 错误保持既有 `Execution error: ` 前缀。
                let message = match &e {
                    crate::storage::StorageError::SerializationFailure(_) => e.to_string(),
                    _ => format!("Execution error: {}", e),
                };
                return Err(SqlError {
                    message,
                    sqlstate: storage_error_sqlstate(&e),
                });
            }
        }
    }

    if let Some(count) = affected_rows {
        finish_delivered_rows(0);
        Ok(SqlOutcome::AffectedRows(count))
    } else if rows.is_empty() {
        finish_delivered_rows(0);
        Ok(SqlOutcome::Rows {
            columns: Vec::new(),
            rows,
        })
    } else {
        finish_delivered_rows(rows.len() as u64);
        Ok(SqlOutcome::Rows {
            columns: Vec::new(),
            rows,
        })
    }
}

/// MS59 T2（design D5）：预编译语句 describe 的计划级列描述助手。
///
/// `open_rows` 同一条 plan 级列描述链（`is_row_producing` →
/// `get_plan_output_columns` → `plan_type_slots` → `resolve_type_slots` →
/// `declared_column_metadata`），不构造执行器、不执行语句。非行语句返回
/// `None`（协议面产 NoData），不透传 `STREAMING_REQUIRES_ROWS` 拒绝。
pub(crate) async fn describe_plan_columns(
    database: &Database,
    plan: &PhysicalPlan,
) -> Option<Vec<ColumnMeta>> {
    if !is_row_producing(plan) {
        return None;
    }
    let names = PlanBuilder::new().get_plan_output_columns(plan);
    let types = resolve_type_slots(database, &RoutedTables::new(), plan_type_slots(plan)).await;
    Some(declared_column_metadata(names, types))
}

/// 游标列元数据只保留声明类型。未知槽保持 `None`，不按结果行推导。
fn declared_column_metadata(names: Vec<String>, types: Vec<ResolvedType>) -> Vec<ColumnMeta> {
    names
        .into_iter()
        .enumerate()
        .map(|(index, name)| ColumnMeta {
            name,
            column_type: match types.get(index) {
                Some(ResolvedType::Declared(column_type)) => Some(column_type.clone()),
                _ => None,
            },
        })
        .collect()
}

/// MS31-T01：查询结果装配逐列元数据。
///
/// 列名单源为既有计划输出列（`get_plan_output_columns`——与 CLI 表头同源同序）；
/// 列类型经 `plan_type_slots` + `resolve_type_slots` 取得（声明类型），仍不可得者
/// 由结果行值推导兜底（`derive_types_from_rows`）。
fn attach_column_metadata(
    outcome: SqlOutcome,
    names: Vec<String>,
    types: Vec<ResolvedType>,
) -> SqlOutcome {
    match outcome {
        SqlOutcome::Rows { rows, .. } => {
            let mut columns: Vec<ColumnMeta> = names
                .into_iter()
                .enumerate()
                .map(|(index, name)| ColumnMeta {
                    name,
                    column_type: match types.get(index) {
                        Some(ResolvedType::Declared(column_type)) => Some(column_type.clone()),
                        _ => None,
                    },
                })
                .collect();
            // 值推导兜底只作用于「类型不可推导」的槽；声明候选冲突的槽保持未知
            // ——不以值形状冒充声明类型。
            let derivable: Vec<bool> = types
                .iter()
                .map(|resolved| matches!(resolved, ResolvedType::Unknown))
                .collect();
            derive_types_from_rows(&mut columns, &rows, &derivable);
            SqlOutcome::Rows { columns, rows }
        }
        other => other,
    }
}

/// MS31-T01：不可推导槽的值推导兜底（`ctas_value_type` 矩阵）。
///
/// 同列取值一致 → 该类型；`Int` 与 `Float` 混列 → `Float`；无行 / 全 NULL /
/// 类型冲突 → 保持 `None`（诚实表示，不虚构类型）。
///
/// `derivable` 掩码标出参与推导的槽——声明候选冲突的槽（`ResolvedType::Conflicted`）
/// 不参与：冲突意味着该列的声明来源不唯一，以值形状反推会给出「看似确定」的
/// 错误类型。
///
/// 与 `infer_ctas_column_types` 的差异：后者产出**建表 schema**（带
/// `String(255)` 兜底与冲突报错），此处产出**列元数据**——冲突保持未知。
fn derive_types_from_rows(columns: &mut [ColumnMeta], rows: &[Vec<Value>], derivable: &[bool]) {
    for (index, column) in columns.iter_mut().enumerate() {
        if column.column_type.is_some() {
            continue;
        }
        // 声明候选冲突的槽不参与值推导——冲突意味着该列的声明来源不唯一，
        // 以值形状反推会给出「看似确定」的错误类型。
        if !derivable.get(index).copied().unwrap_or(true) {
            continue;
        }
        let mut derived: Option<StorageColumnType> = None;
        let mut conflict = false;
        for row in rows {
            let Some(value) = row.get(index) else {
                continue;
            };
            // NULL 不参与推导——全 NULL 列的类型不可得。
            let Some(value_type) = ctas_value_type(value) else {
                continue;
            };
            match derived.clone() {
                None => derived = Some(value_type),
                Some(existing) if existing == value_type => {}
                Some(existing)
                    if existing == StorageColumnType::Int
                        && value_type == StorageColumnType::Float =>
                {
                    derived = Some(StorageColumnType::Float)
                }
                Some(existing)
                    if existing == StorageColumnType::Float
                        && value_type == StorageColumnType::Int => {}
                Some(_) => {
                    conflict = true;
                    break;
                }
            }
        }
        if !conflict {
            column.column_type = derived;
        }
    }
}

/// MS31-T01：列类型的来源槽位。
///
/// `Table` —— 表名 + 列名，解析期查 `TableMeta` 声明类型；`fallback` 是限定符
/// 不可解析（表别名）时的候选表集合（按列名匹配兜底）。
/// `Unknown` —— 类型不由声明承载（聚合 / 表达式 / 派生表 / 子查询求值）。
#[derive(Debug, Clone)]
enum TypeSlot {
    Table {
        table: String,
        column: String,
        fallback: Vec<String>,
    },
    Unknown,
}

/// MS31-T01：声明类型解析的结论。
///
/// `Declared` —— 取到声明类型（限定符直查，或候选表同名列类型一致）。
/// `Unknown` —— 类型不可得（表达式列 / 无声明来源）——参与结果行值推导兜底。
/// `Conflicted` —— 限定符不可解析且候选表的同名列**声明类型不一致**——声明
/// 来源不唯一，保持未知且**不参与值推导**（不以值形状冒充声明类型）。
#[derive(Debug, Clone)]
enum ResolvedType {
    Declared(StorageColumnType),
    Unknown,
    Conflicted,
}

/// MS31-T01：计划输出列的类型来源 walk（与 `get_plan_output_columns` 臂结构
/// 对称，纯同步——不触库）。
///
/// 扫描族臂按表名 + 列名取槽（projection 裁剪跟随列名）；Join 族按
/// `output_columns` 逐 (table, column) 取槽；透传臂递归输入；聚合 / 派生表
/// / 子查询求值 / 表达式列 → 未知槽。
fn plan_type_slots(plan: &PhysicalPlan) -> Vec<TypeSlot> {
    match plan {
        PhysicalPlan::Scan(node) => table_slots(
            &node.table_name,
            &projected_column_names(&node.columns, &node.projection),
        ),
        PhysicalPlan::DataScan(node) => table_slots(
            &node.table_name,
            &projected_column_names(&node.columns, &node.projection),
        ),
        PhysicalPlan::IndexScan(node) => {
            // IndexScan 的 `columns` 已是投影后形状（构造期收窄）——不二次裁剪。
            table_slots(&node.table_name, &node.columns)
        }
        PhysicalPlan::IndexScanAll(node) => table_slots(
            &node.table_name,
            &projected_column_names(&node.columns, &node.projection),
        ),
        PhysicalPlan::IndexRangeScan(node) => table_slots(
            &node.table_name,
            &projected_column_names(&node.columns, &node.projection),
        ),
        PhysicalPlan::ScalarSubqueryFilter(node) => {
            // `columns` 即裁剪后实际输出形状（与 IndexScan 同型）。
            table_slots(&node.table_name, &node.columns)
        }
        PhysicalPlan::Filter(node) => {
            let mut slots = plan_type_slots(&node.input);
            if !node.projection.is_empty() {
                slots = node
                    .projection
                    .iter()
                    .filter_map(|&i| slots.get(i).cloned())
                    .collect();
            }
            slots
        }
        PhysicalPlan::Sort(node) => {
            let mut slots = plan_type_slots(&node.input);
            if !node.projection.is_empty() {
                slots = node
                    .projection
                    .iter()
                    .filter_map(|&i| slots.get(i).cloned())
                    .collect();
            }
            slots
        }
        PhysicalPlan::Limit(node) => plan_type_slots(&node.input),
        PhysicalPlan::Having(node) => plan_type_slots(&node.input),
        PhysicalPlan::Distinct(node) => plan_type_slots(&node.input),
        PhysicalPlan::SetOperation(node) => {
            // 复合输出列名 = 左侧列名——类型取左输入（列数由计划期校验相等）。
            let slots = plan_type_slots(&node.left);
            if slots.len() == node.columns.len() {
                slots
            } else {
                vec![TypeSlot::Unknown; node.columns.len()]
            }
        }
        PhysicalPlan::Join(node) | PhysicalPlan::SortMergeJoin(node) => {
            join_type_slots(&node.left, &node.right, &node.output_columns, &[])
        }
        PhysicalPlan::NestedLoopJoin(node) => {
            join_type_slots(&node.left, &node.right, &node.output_columns, &[])
        }
        PhysicalPlan::SemiJoin(node) => join_type_slots(
            &node.left,
            &node.right,
            &node.output_columns,
            &node.projection,
        ),
        PhysicalPlan::AntiJoin(node) => join_type_slots(
            &node.left,
            &node.right,
            &node.output_columns,
            &node.projection,
        ),
        // 聚合 / 投影 / 派生表 / 子查询求值：类型不由声明承载——保持未知，
        // 由结果行值推导兜底。
        PhysicalPlan::Aggregate(node) => vec![TypeSlot::Unknown; node.output_columns.len()],
        // MS64：窗口输出行 = 输入形状 ++ 窗口结果列——类型同样不由声明承载。
        PhysicalPlan::Window(node) => vec![TypeSlot::Unknown; node.output_columns.len()],
        PhysicalPlan::Projection(node) => vec![TypeSlot::Unknown; node.columns.len()],
        // MS67：递归 CTE / 自引用标记——列类型不做计划期推断（裁定 3），
        // 声明列全部未知槽，值类型由执行承载。
        PhysicalPlan::RecursiveCte(node) => vec![TypeSlot::Unknown; node.columns.len()],
        PhysicalPlan::RecurseRef(node) => vec![TypeSlot::Unknown; node.columns.len()],
        PhysicalPlan::DerivedScan(node) => {
            vec![TypeSlot::Unknown; projected_column_names(&node.columns, &node.projection).len()]
        }
        PhysicalPlan::SubqueryEval(node) => {
            let mut count = plan_type_slots(&node.input).len();
            if node.output_width > 0 {
                count = count.min(node.output_width);
            }
            vec![TypeSlot::Unknown; count + 1]
        }
        PhysicalPlan::Explain(_) => vec![TypeSlot::Unknown; 1],
        PhysicalPlan::Analyze(_) => vec![TypeSlot::Unknown; 4],
        PhysicalPlan::CreateTableAsSelect(node) => vec![TypeSlot::Unknown; node.columns.len()],
        PhysicalPlan::SingleRow => Vec::new(),
        // 写面与 DDL：无输出列。MS60 Iter004：CALL 同为非行产语句。
        PhysicalPlan::Insert(_)
        | PhysicalPlan::Upsert(_)
        | PhysicalPlan::InsertSelect(_)
        | PhysicalPlan::Update(_)
        | PhysicalPlan::Delete(_)
        | PhysicalPlan::CreateTable(_)
        | PhysicalPlan::CreateIndex(_)
        | PhysicalPlan::DropIndex(_)
        | PhysicalPlan::AlterTable(_)
        | PhysicalPlan::Truncate(_)
        | PhysicalPlan::CreateView(_)
        | PhysicalPlan::DropView(_)
        | PhysicalPlan::Call(_)
        | PhysicalPlan::DropTable(_) => Vec::new(),
    }
}

/// 扫描族臂的槽：表名 + 每个输出列名。
fn table_slots(table: &str, names: &[String]) -> Vec<TypeSlot> {
    names
        .iter()
        .map(|name| TypeSlot::Table {
            table: table.to_string(),
            column: name.clone(),
            fallback: Vec::new(),
        })
        .collect()
}

/// Join 族臂的槽：按 `output_columns` 逐 (table, column) 取槽。
///
/// `OutputColumn.table` 是声明限定符——无别名形态即真实表名，直接命中；
/// 别名形态不可直接查表，此时按列名在左右输入的表集合中匹配兜底。
fn join_type_slots(
    left: &PhysicalPlan,
    right: &PhysicalPlan,
    output_columns: &[OutputColumn],
    projection: &[usize],
) -> Vec<TypeSlot> {
    let selected: Vec<&OutputColumn> = if projection.is_empty() {
        output_columns.iter().collect()
    } else {
        projection
            .iter()
            .filter_map(|&i| output_columns.get(i))
            .collect()
    };
    if selected.is_empty() {
        return Vec::new();
    }
    let mut candidates = Vec::new();
    collect_scan_tables(left, &mut candidates);
    collect_scan_tables(right, &mut candidates);
    selected
        .iter()
        .map(|column| TypeSlot::Table {
            table: column.table.clone().unwrap_or_default(),
            column: column.column.clone(),
            fallback: candidates.clone(),
        })
        .collect()
}

/// 收集计划子树中的扫描族表名（去重，保持首次出现序）——Join 限定符别名
/// 形态的列名兜底候选。
fn collect_scan_tables(plan: &PhysicalPlan, out: &mut Vec<String>) {
    let mut push = |table: &str| {
        if !table.is_empty() && !out.iter().any(|existing| existing == table) {
            out.push(table.to_string());
        }
    };
    match plan {
        PhysicalPlan::Scan(node) => push(&node.table_name),
        PhysicalPlan::DataScan(node) => push(&node.table_name),
        PhysicalPlan::IndexScan(node) => push(&node.table_name),
        PhysicalPlan::IndexScanAll(node) => push(&node.table_name),
        PhysicalPlan::IndexRangeScan(node) => push(&node.table_name),
        PhysicalPlan::ScalarSubqueryFilter(node) => push(&node.table_name),
        PhysicalPlan::Filter(node) => collect_scan_tables(&node.input, out),
        PhysicalPlan::Sort(node) => collect_scan_tables(&node.input, out),
        PhysicalPlan::Limit(node) => collect_scan_tables(&node.input, out),
        PhysicalPlan::Having(node) => collect_scan_tables(&node.input, out),
        PhysicalPlan::Distinct(node) => collect_scan_tables(&node.input, out),
        PhysicalPlan::Window(node) => collect_scan_tables(&node.input, out),
        PhysicalPlan::Projection(node) => collect_scan_tables(&node.input, out),
        PhysicalPlan::SubqueryEval(node) => collect_scan_tables(&node.input, out),
        PhysicalPlan::SetOperation(node) => {
            collect_scan_tables(&node.left, out);
            collect_scan_tables(&node.right, out);
        }
        PhysicalPlan::Join(node) | PhysicalPlan::SortMergeJoin(node) => {
            collect_scan_tables(&node.left, out);
            collect_scan_tables(&node.right, out);
        }
        PhysicalPlan::NestedLoopJoin(node) => {
            collect_scan_tables(&node.left, out);
            collect_scan_tables(&node.right, out);
        }
        PhysicalPlan::SemiJoin(node) => {
            collect_scan_tables(&node.left, out);
            collect_scan_tables(&node.right, out);
        }
        PhysicalPlan::AntiJoin(node) => {
            collect_scan_tables(&node.left, out);
            collect_scan_tables(&node.right, out);
        }
        // MS67（防御臂）：递归定义下探两子树；RecurseRef 叶无表名——外层
        // 查询路径上 RecursiveCte 恒处 DerivedScan 之下（本函数不下探
        // DerivedScan 子树），直接形态不会到达此处。
        PhysicalPlan::RecursiveCte(node) => {
            collect_scan_tables(&node.anchor, out);
            collect_scan_tables(&node.step, out);
        }
        PhysicalPlan::RecurseRef(_) => {}
        _ => {}
    }
}

/// MS31-T01：类型槽解析——按表名查 `TableMeta` 声明类型（同一表只查一次）。
///
/// 限定符可解析（无别名形态）→ 直取该表声明类型。
/// 限定符不可解析（表别名 / 无限定）→ 按列名在候选表集合匹配：**含该列的
/// 全部候选表声明类型一致**才取该类型；类型不一致 → 冲突（保持未知，不以
/// 首个候选冒充声明来源）。
async fn resolve_type_slots(
    database: &Database,
    routed: &RoutedTables,
    slots: Vec<TypeSlot>,
) -> Vec<ResolvedType> {
    let mut meta_cache: HashMap<String, Option<std::sync::Arc<crate::storage::data::TableMeta>>> =
        HashMap::new();
    let mut resolved = Vec::with_capacity(slots.len());
    for slot in slots {
        let TypeSlot::Table {
            table,
            column,
            fallback,
        } = slot
        else {
            resolved.push(ResolvedType::Unknown);
            continue;
        };
        // 限定符可解析 → 直取声明类型。
        if !table.is_empty() {
            if let Some(meta) = load_cached_meta(&mut meta_cache, database, routed, &table).await {
                let declared = meta
                    .columns
                    .iter()
                    .find(|(name, _)| name == &column)
                    .map(|(_, column_type)| column_type.clone());
                resolved.push(match declared {
                    Some(column_type) => ResolvedType::Declared(column_type),
                    None => ResolvedType::Unknown,
                });
                continue;
            }
        }
        // 限定符不可解析（别名 / 无限定）→ 按列名在候选表集合匹配。
        let mut agreed: Option<StorageColumnType> = None;
        let mut conflicted = false;
        for candidate in fallback.iter() {
            if candidate.is_empty() {
                continue;
            }
            let Some(meta) = load_cached_meta(&mut meta_cache, database, routed, candidate).await
            else {
                continue;
            };
            let Some(found) = meta
                .columns
                .iter()
                .find(|(name, _)| name == &column)
                .map(|(_, column_type)| column_type.clone())
            else {
                continue;
            };
            match &agreed {
                None => agreed = Some(found),
                Some(existing) if *existing == found => {}
                Some(_) => {
                    conflicted = true;
                    break;
                }
            }
        }
        resolved.push(if conflicted {
            ResolvedType::Conflicted
        } else {
            match agreed {
                Some(column_type) => ResolvedType::Declared(column_type),
                None => ResolvedType::Unknown,
            }
        });
    }
    resolved
}

/// 取表元数据并按表名缓存（同一表只查一次）。
async fn load_cached_meta(
    cache: &mut HashMap<String, Option<std::sync::Arc<crate::storage::data::TableMeta>>>,
    database: &Database,
    routed: &RoutedTables,
    table: &str,
) -> Option<std::sync::Arc<crate::storage::data::TableMeta>> {
    if !cache.contains_key(table) {
        let loaded = load_table_meta(routed, database, table).await.ok();
        cache.insert(table.to_string(), loaded);
    }
    cache.get(table).and_then(|entry| entry.clone())
}

/// 按投影裁剪列名（与 `planner::query::projected_columns` 同语义：空投影 =
/// 恒等全列）。
fn projected_column_names(columns: &[String], projection: &[usize]) -> Vec<String> {
    if projection.is_empty() {
        columns.to_vec()
    } else {
        projection
            .iter()
            .filter_map(|&i| columns.get(i).cloned())
            .collect()
    }
}

/// MS20 T2：计划节点的 `table_name` 若在本语句的路由表内则取该附加库实例，
/// 否则取主库。键来自计划期判定（限定扁平名），不重新解析分段。
fn routed_db<'a>(
    routed: &'a RoutedTables,
    database: &'a Database,
    table_name: &'a str,
) -> (&'a Database, &'a str) {
    match routed.get(table_name) {
        Some(entry) => (entry.db.as_ref(), entry.local_name.as_str()),
        None => (database, table_name),
    }
}

/// MS60 Iter003（T8）：附加写目标的参与事务开启/复用——未登记即在目标文件
/// 自身事务管理器开启参与事务并登记（主库注册表）；已登记即复用同一参与
/// tx id（每逻辑事务每文件一个，跨语句存活）。执行器资源经既有 `routed_db`
/// 合同解析，版本头 / WAL / `record_version` 落在附加文件自身（D10）。
async fn open_or_reuse_participant(
    database: &Database,
    main_tx_id: u64,
    entry: &RoutedTable,
) -> u64 {
    if let Some(existing) = database.in_tx_participant_tx_id(main_tx_id, &entry.db) {
        return existing;
    }
    let mut participant_tx = entry.db.transaction_manager.begin().await;
    // MS70 T4：参与事务归主逻辑事务的参与注册表所有，不归任何调用方句柄；
    // 句柄立即 disarm，避免 Drop 把活跃参与事务登记成 abandoned。
    participant_tx.disarm();
    database.register_in_tx_participant(main_tx_id, entry.db.clone(), participant_tx.id());
    participant_tx.id()
}

/// MS60 Iter003（T8）/ MS69（T1）：路由表的扫描快照解析——命中路由时取
/// 目标库自身快照：
/// - 已登记参与事务（显式事务写入过该附加文件）：参与库
///   `statement_snapshot(Some(参与 tx id))`（RC 下读者为参与 tx id，读己之
///   写成立且主库 tx id 不进入附加文件可见性判定——D10；MS69 起 RR 返回
///   参与库 begin 快照）；
/// - 未登记参与事务（auto-commit 读或显式事务只读附加表）：参与库自身
///   `statement_snapshot(None)` 语句视图（各文件事务 id 空间独立，主库
///   high_water/活跃集不得跨文件误判附加表可见性）。
///
/// 未命中路由（主库扫描）返回 `None`，调用方维持主库穿线快照。
async fn participant_scan_snapshot(
    database: &Database,
    routed: &RoutedTables,
    table_name: &str,
    main_tx_id: Option<u64>,
) -> Option<Snapshot> {
    let entry = routed.get(table_name)?;
    if let Some(main_tx_id) = main_tx_id {
        if let Some(participant_tx_id) = database.in_tx_participant_tx_id(main_tx_id, &entry.db) {
            return entry
                .db
                .statement_snapshot(Some(participant_tx_id))
                .await;
        }
    }
    entry.db.statement_snapshot(None).await
}

/// MS60 Iter004（T12/D12/D13）：操作上下文的工具集实现（A10 最小面——按当前
/// 快照读行、经引擎写路径写行）。类型定义在 `database.rs`（lib API 导出），
/// 实现落在本文件（写行/读行通道与执行器构造同址）。
///
/// 表名解析规则（事实 16）：String 形态按 `.` 分段——首段命中 `route_dbs`
/// → 附加库（余段 join 为 local_name）；否则主库 + 全 flat 名。未路由路径
/// （`route_dbs: None`，lib 直调）全部按主库 flat 名——带点字面主表名与
/// `alias.table` 在运行时 String 上不可区分，首段命中别名即按附加解析
/// （Plan Risks 在案边界）。
impl OperationContext {
    /// 解析 String 表名 →（库, catalog 本地名, routed 键 = flat 名）。
    fn resolve_table(&self, table: &str) -> (Arc<Database>, String, String) {
        let flat = table.to_lowercase();
        if let Some(route_dbs) = &self.route_dbs {
            let segments: Vec<&str> = flat.split('.').collect();
            if segments.len() >= 2 {
                if let Some(db) = route_dbs.get(segments[0]) {
                    return (db.clone(), segments[1..].join("."), flat);
                }
            }
        }
        (self.database.clone(), flat.clone(), flat)
    }

    /// 附加目标 → 单项路由表条目（主库目标 `None`——`routed_db` 未命中回落
    /// 同型，既有合同解析资源）。
    fn routed_entry_for(&self, db: &Arc<Database>, local_name: String) -> Option<RoutedTable> {
        if Arc::ptr_eq(db, &self.database) {
            None
        } else {
            Some(RoutedTable {
                db: db.clone(),
                local_name,
            })
        }
    }

    /// 参与守卫武装（每文件一守卫——`Arc::ptr_eq` 去重）。仅 auto-commit
    /// 语境调用（`arm_participants` 门控）：守卫析构 → 该文件隐式事务登记
    /// → 下一触发点既有回收路径中止。
    fn arm_participant_guard(&self, db: Arc<Database>, participant_tx_id: u64) {
        let mut armed = self.armed_participants.lock().unwrap();
        if armed.iter().any(|existing| Arc::ptr_eq(existing, &db)) {
            return;
        }
        armed.push(db.clone());
        self.guards
            .lock()
            .unwrap()
            .push(db.implicit_tx_guard(participant_tx_id));
    }

    /// 经引擎写路径写一行——`InsertExecutor` 全门在线（日期 coerce、FLOAT
    /// 升格、NOT NULL、键位类型门、PK 重复、UNIQUE、一般类型门照常上抛，
    /// 零副作用拒绝语义不变）。
    ///
    /// 列数门在本层（事实 19）：`InsertExecutor` 逐行 zip schema（宽度不足
    /// 截断）且 `pk_index` 直索引（越界）——先取表元数据校验行宽，不符点名
    /// 拒绝（文案镜像 `insert_count_error` 形态）。
    pub async fn write_row(
        &self,
        table: &str,
        row: Vec<Value>,
    ) -> std::result::Result<(), SqlError> {
        let (db, local_name, routed_key) = self.resolve_table(table);
        let table_meta = db
            .table_manager
            .get_table(&local_name)
            .await
            .map_err(|_| SqlError {
                message: format!("Table '{}' not found", local_name),
                sqlstate: Some(
                    crate::parser::PlanError::TableNotFound(local_name.clone())
                        .sqlstate()
                        .to_string(),
                ),
            })?;
        let expected = table_meta.columns.len();
        if row.len() != expected {
            return Err(SqlError {
                message: format!(
                    "CALL write to '{}' expects {} values, got {}",
                    local_name,
                    expected,
                    row.len()
                ),
                sqlstate: None,
            });
        }
        // 附加写目标：参与开启/复用（键 = 语句主 tx id，T8 机制）+ auto-commit
        // 语境的参与守卫；执行器只收目标库自身的 tx id（D10——主库派生对象
        // 不进入附加文件执行器构造）。
        let mut routed = RoutedTables::new();
        let effective_tx_id = if Arc::ptr_eq(&db, &self.database) {
            self.main_tx_id
        } else {
            // MS62 Iter005（T13-b/D13/ISS58 S24c）：参与路径回收触发点——回收
            // 先于本写（镜像 DML 臂 target_db reclaim 先于执行）：CALL 放弃在
            // 该文件残留的登记参与事务（守卫析构登记）与其闸门 guard 在
            // CALL-only 路径无既有触发点可达，先回收再开启参与/取闸门（F1
            // 释放点随回收释放残闸，避免新获取等自己的泄漏；空登记 drain 空
            // 即零成本直通）。
            if let Err(reclaim_err) = db.reclaim_abandoned_implicit_transactions().await {
                return Err(SqlError {
                    message: format!("Reclaim failed: {}", reclaim_err),
                    sqlstate: None,
                });
            }
            let entry = RoutedTable {
                db: db.clone(),
                local_name: local_name.clone(),
            };
            let participant_tx_id =
                open_or_reuse_participant(&self.database, self.main_tx_id, &entry).await;
            // MS62 Iter005（T13/D13/ISS58）：参与库写闸门——与路由参与写目标点
            // （`execute_stage_in_tx_routed` 附加写目标臂）同型：预算等待取得、
            // 按参与事务 id 登记进参与库注册表（防重入命中即直进，同事务后续
            // 写与路由语句互认）、持至事务终结（组提交/组回滚 roster 释放遍历
            // 覆盖本登记点）。锁序「自身主库闸门 → 参与库闸门」不变（CALL 经
            // 语句叶已持主库闸门）。
            if !db.tx_write_gate_held(participant_tx_id) {
                let guard = db.acquire_write_gate().await?;
                db.register_tx_write_gate(participant_tx_id, guard);
            }
            if self.arm_participants {
                self.arm_participant_guard(db.clone(), participant_tx_id);
            }
            routed.insert(routed_key.clone(), entry);
            participant_tx_id
        };
        // MS63（D6/D7）：目标表 CHECK 编译装配（构造点归属，normalize 调用
        // 臂同一路径；`table_meta` 已在作用域，不重复取表）。空清单直通；
        // 编译失败携带 `sqlstate()` 点名拒绝语句（与下方
        // `executor_creation_error` 映射同型）。
        let checks = compile_checks_from_meta(&table_meta, &routed_key).map_err(|e| SqlError {
            message: e.to_string(),
            sqlstate: Some(e.sqlstate().to_string()),
        })?;
        let plan = PhysicalPlan::Insert(InsertNode {
            table_name: routed_key,
            columns: Vec::new(),
            values: vec![row],
            param_slots: Vec::new(),
            checks,
        });
        let mut executor = create_executor_from_plan(
            plan,
            &self.database,
            Some(effective_tx_id),
            None,
            &routed,
            &self.budget,
        )
        .await
        .map_err(executor_creation_error)?;
        let mut written = 0u64;
        loop {
            match executor.next().await {
                Ok(Some(ExecResult::AffectedRows(count))) => written += count,
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(e) => return Err(write_row_execution_error(e)),
            }
        }
        self.write_count.fetch_add(written, Ordering::SeqCst);
        Ok(())
    }

    /// 按当前语句快照读一个表的全部可见行——DataScan 臂 + 既有扫描臂快照
    /// 穿线：路由表按目标库自身快照解析（`participant_scan_snapshot`：参与
    /// 事务读己之写；未登记参与事务取目标库自身语句视图），主库按语句主
    /// tx id 解析（RR begin 快照 / auto-commit 语句视图与两叶子同源）。
    pub async fn read_rows(&self, table: &str) -> std::result::Result<Vec<Vec<Value>>, SqlError> {
        let (db, local_name, routed_key) = self.resolve_table(table);
        let mut routed = RoutedTables::new();
        if let Some(entry) = self.routed_entry_for(&db, local_name.clone()) {
            routed.insert(routed_key.clone(), entry);
        }
        let table_meta = load_table_meta(&routed, &self.database, &routed_key)
            .await
            .map_err(|_| SqlError {
                message: format!("Table '{}' not found", routed_key),
                sqlstate: Some(
                    crate::parser::PlanError::TableNotFound(routed_key.clone())
                        .sqlstate()
                        .to_string(),
                ),
            })?;
        let columns = table_meta
            .columns
            .iter()
            .map(|(name, _)| name.clone())
            .collect();
        let plan = PhysicalPlan::DataScan(DataScanNode {
            table_name: routed_key,
            columns,
            predicate: None,
            scan_cap: None,
            projection: Vec::new(),
        });
        let snapshot = self
            .database
            .statement_snapshot(Some(self.main_tx_id))
            .await;
        let mut executor = create_executor_from_plan(
            plan,
            &self.database,
            Some(self.main_tx_id),
            snapshot,
            &routed,
            &self.budget,
        )
        .await
        .map_err(executor_creation_error)?;
        let mut rows = Vec::new();
        loop {
            match executor.next().await {
                Ok(Some(ExecResult::Row(row))) => rows.push(row),
                Ok(Some(_)) | Ok(None) => break,
                Err(e) => return Err(executor_creation_error(e)),
            }
        }
        Ok(rows)
    }
}

/// MS20 T2：按路由取附加库（或主库）的表元数据——catalog 以本地名索引，故
/// 命中路由时以 `local_name` 取表。
///
/// 限定扁平名留在计划节点（`node.table_name`）与列引用上，不改写
/// `TableMeta.name`：写执行器的目标资源经 `routed_db` 取目标库，WAL/版本
/// 记录使用目标 catalog 本地名（MS20-T02）。
async fn load_table_meta(
    routed: &RoutedTables,
    database: &Database,
    table_name: &str,
) -> crate::storage::Result<std::sync::Arc<crate::storage::data::TableMeta>> {
    let (db, local_name) = routed_db(routed, database, table_name);
    db.table_manager.get_table(local_name).await
}

/// MS63（D6/D7）：从目标 `TableMeta` 编译 CHECK 约束产物——pipeline 直构
/// 计划点（normalize 调用臂与 `write_row`）共用的装配路径：空清单直通空
/// 产物（零 builder 构造、无 CHECK 表行为不变）；非空经临时 `PlanBuilder`
/// + `register_table_schema` 注入 + `compile_table_checks` 编译（与写臂
/// 执行器消费通道同源，walker/编译逻辑零复制）。编译失败 = 语句计划期
/// 点名拒绝（`PlanError`；损坏文本 `CheckConstraintBroken` 0A000）。
fn compile_checks_from_meta(
    table_meta: &crate::storage::data::TableMeta,
    key: &str,
) -> std::result::Result<Vec<CompiledCheck>, PlanError> {
    if table_meta.checks.is_empty() {
        return Ok(Vec::new());
    }
    let mut builder = PlanBuilder::new();
    register_table_schema(&mut builder, key, table_meta);
    builder.compile_table_checks(key)
}

/// MS63（D6/D7）：normalize 调用臂的装配入口——按路由取目标 `TableMeta`
/// 后走 `compile_checks_from_meta` 同一路径（routed 感知，与执行器臂取
/// meta 同一 helper）。取表失败镜像 `write_row` 既有 42P01 形态；编译失败
/// 携带 `PlanError::sqlstate()`。
async fn compile_pipeline_checks(
    routed: &RoutedTables,
    database: &Database,
    table_name: &str,
) -> std::result::Result<Vec<CompiledCheck>, SqlError> {
    let table_meta = match load_table_meta(routed, database, table_name).await {
        Ok(meta) => meta,
        Err(_) => {
            return Err(SqlError {
                message: format!("Table '{}' not found", table_name),
                sqlstate: Some(
                    PlanError::TableNotFound(table_name.to_string())
                        .sqlstate()
                        .to_string(),
                ),
            })
        }
    };
    compile_checks_from_meta(&table_meta, table_name).map_err(|e| SqlError {
        message: e.to_string(),
        sqlstate: Some(e.sqlstate().to_string()),
    })
}

/// Create executor from physical plan (recursive for Filter)
///
/// `tx_id` is `Some(real_tx_id)` for DML nodes (Insert/Update/Delete) and `None`
/// for SELECT-side nodes (Scan/Filter/Join/Aggregate/...). Callers must wrap DML
/// in a real `Transaction` from `TransactionManager::begin()`; see `execute_inner`.
///
/// `snapshot` is the statement snapshot (MS09 Iter000 D4; MS69 D1 default
/// RepeatableRead begin snapshot / auto-commit statement view, RC statement
/// view, Serializable begin snapshot / statement view). `None` remains the
/// legacy direct-construction path. It threads to all scan nodes, DML
/// executors and subquery/derived-table rebuilds.
///
/// `routed` 是本语句计划期判定的跨库路由表（MS20 T2）：键为限定扁平名
/// （`"o.u"`），值是该限定名所属的附加库实例。扫描臂据此取 schema、缓冲池与
/// 事务管理器——**附加库必须用自己的 `transaction_manager`**：tx-id 空间按库
/// 独立，串用主库实例会错误抑制墓碑（design D6）。写执行器臂同样经
/// `routed_db` 取目标库资源（MS20-T02）。
///
/// `budget` 是本语句的查询内存预算（MS32 Iter003，design D4/D5）：语句入口
/// 构造的同一实例穿线到全部子树与子查询重建臂；驻留算子经 `with_budget`
/// 持有并在驻留点 charge/release。
pub(crate) fn create_executor_from_plan<'a>(
    plan: PhysicalPlan,
    database: &'a Database,
    tx_id: Option<u64>,
    snapshot: Option<Snapshot>,
    routed: &'a RoutedTables,
    budget: &SharedBudget,
) -> CreateExecutorFuture<'a> {
    // 预算按 Arc 克隆进 future：返回 future 只捕获 'a 借用（database/routed）。
    let budget = budget.clone();
    Box::pin(async move {
        match plan {
            PhysicalPlan::Filter(node) => {
                // Recursively create input executor
                let input = create_executor_from_plan(
                    *node.input,
                    database,
                    tx_id,
                    snapshot.clone(),
                    routed,
                    &budget,
                )
                .await?;
                Ok(Box::new(
                    FilterExecutor::new(input, node.predicate).with_projection(node.projection),
                ) as Box<dyn Executor + Send>)
            }

            PhysicalPlan::Scan(node) => {
                // MS61 Iteration 002 (T6-c/D8)：系统目录名执行期单点拦截——
                // 在 `load_table_meta` 之前换 `SystemScanExecutor`，经 catalog
                // 在执行期取当前行（S20 新鲜度）。精确匹配系统名才进新分支，
                // 非系统名逐字节走既有通道；附加库路由在计划期已把系统限定名
                // 点名拒绝（flat 串含点不命中系统名），routed 不可能含系统名。
                if node.table_name == crate::storage::TABLES_SYSTEM_NAME
                    || node.table_name == crate::storage::COLUMNS_SYSTEM_NAME
                {
                    let catalog = database.table_manager.catalog().clone();
                    let executor = SystemScanExecutor::scan(&catalog, &node.table_name)
                        .await?
                        .with_projection(node.projection);
                    return Ok(Box::new(executor) as Box<dyn Executor + Send>);
                }
                let db = routed_db(routed, database, &node.table_name).0;
                let table_meta = load_table_meta(routed, database, &node.table_name).await?;
                // MS60 Iter003（T8）：参与文件的快照按参与库自身解析（RR 下
                // `None` 与现状一致；RC 下读者为参与 tx id——D10）；未命中
                // 维持穿线现状。下同：全部扫描臂。
                let snapshot = participant_scan_snapshot(database, routed, &node.table_name, tx_id)
                    .await
                    .or(snapshot);
                Ok(Box::new(
                    ScanExecutor::new(table_meta, db.buffer_pool.clone(), snapshot)
                        .with_projection(node.projection)
                        // T03-D1: 无键表回退数据页走查时与单表 DataScan 通道
                        // 同一可见性语义（I033 墓碑删除者提交态抑制）。
                        .with_tx_manager(Some(db.transaction_manager.clone())),
                ) as Box<dyn Executor + Send>)
            }

            PhysicalPlan::DataScan(node) => {
                let db = routed_db(routed, database, &node.table_name).0;
                let table_meta = load_table_meta(routed, database, &node.table_name).await?;
                let snapshot = participant_scan_snapshot(database, routed, &node.table_name, tx_id)
                    .await
                    .or(snapshot);
                Ok(Box::new(
                    DataScanExecutor::new(
                        table_meta,
                        db.buffer_pool.clone(),
                        snapshot,
                        node.predicate,
                        node.scan_cap,
                        Some(db.transaction_manager.clone()),
                    )
                    .with_projection(node.projection),
                ) as Box<dyn Executor + Send>)
            }

            PhysicalPlan::IndexScan(node) => {
                let db = routed_db(routed, database, &node.table_name).0;
                let table_meta = load_table_meta(routed, database, &node.table_name).await?;
                let snapshot = participant_scan_snapshot(database, routed, &node.table_name, tx_id)
                    .await
                    .or(snapshot);
                Ok(Box::new(
                    IndexScanExecutor::new(
                        table_meta,
                        db.buffer_pool.clone(),
                        node.key.as_bytes().to_vec(),
                        snapshot,
                    )
                    .with_pk_probe(node.pk_probe)
                    .with_projection(node.projection),
                ) as Box<dyn Executor + Send>)
            }

            PhysicalPlan::IndexScanAll(node) => {
                let db = routed_db(routed, database, &node.table_name).0;
                let table_meta = load_table_meta(routed, database, &node.table_name).await?;
                let snapshot = participant_scan_snapshot(database, routed, &node.table_name, tx_id)
                    .await
                    .or(snapshot);
                // MS21 Iter002 (T2-g/D6)：二级索引路由命中时按登记名取该树；
                // None（既有路径）保持 PK 树搜索，构造逐字节不变。
                let mut executor = IndexScanAllExecutor::new(
                    table_meta.clone(),
                    db.buffer_pool.clone(),
                    node.key.as_bytes().to_vec(),
                    snapshot,
                );
                if let Some(index_name) = &node.index_name {
                    let index = table_meta
                        .secondary_indexes
                        .iter()
                        .find(|s| &s.name == index_name)
                        .map(|s| s.index.clone())
                        .ok_or_else(|| {
                            StorageError::Internal(format!(
                                "plan routes to unregistered secondary index '{}'",
                                index_name
                            ))
                        })?;
                    executor = executor.with_index_manager(index);
                }
                // MS66 Iter003（D4）：二级索引等值核验探针随计划臂注入；
                // `None`（PK 树既有构造路径）保持不核验行为。
                let probe = node.secondary_probe;
                executor = executor.with_secondary_probe(probe);
                Ok(Box::new(executor.with_projection(node.projection)) as Box<dyn Executor + Send>)
            }

            PhysicalPlan::IndexRangeScan(node) => {
                let db = routed_db(routed, database, &node.table_name).0;
                let table_meta = load_table_meta(routed, database, &node.table_name).await?;
                let snapshot = participant_scan_snapshot(database, routed, &node.table_name, tx_id)
                    .await
                    .or(snapshot);
                let index = table_meta
                    .secondary_indexes
                    .iter()
                    .find(|secondary| secondary.name == node.index_name)
                    .map(|secondary| secondary.index.clone())
                    .ok_or_else(|| {
                        StorageError::Internal(format!(
                            "plan routes to unregistered secondary index '{}'",
                            node.index_name
                        ))
                    })?;
                let lower = node
                    .lower
                    .as_ref()
                    .map(|sentinel| (sentinel.key.clone(), sentinel.inclusive));
                let upper = node
                    .upper
                    .as_ref()
                    .map(|sentinel| (sentinel.key.clone(), sentinel.inclusive));
                let executor = IndexRangeScanExecutor::new(
                    table_meta,
                    db.buffer_pool.clone(),
                    index,
                    lower,
                    upper,
                    node.omitted_scan,
                    node.predicate.clone(),
                    node.index_column_indexes.clone(),
                    node.index_column_types.clone(),
                    node.generation,
                    snapshot,
                );
                Ok(Box::new(executor.with_projection(node.projection)) as Box<dyn Executor + Send>)
            }

            // MS20-T02（design D1）：四个写构造臂经既有路由取目标库——附加库
            // 目标使用其自身 TableManager/BufferPool/TransactionManager/WAL 与
            // catalog 本地表名；主库目标沿 `routed_db` 未命中回落，逐字节不变。
            PhysicalPlan::Insert(node) => {
                let db = routed_db(routed, database, &node.table_name).0;
                let table_meta = load_table_meta(routed, database, &node.table_name).await?;
                // MS65 Iter001（D8）：FK 门父表 meta 执行器构造期解析（每语句
                // 一次；无 FK 表空清单零开销直通）。
                let fk_parents =
                    crate::executor::foreign_key::resolve_fk_parents(&db.table_manager, &table_meta)
                        .await?;
                Ok(Box::new(
                    InsertExecutor::with_table_manager(
                        table_meta,
                        Some(db.table_manager.clone()),
                        db.buffer_pool.clone(),
                        db.transaction_manager.clone(),
                        node.values,
                        tx_id.expect("DML Insert requires a transaction id"),
                        db.wal_buffer.clone(),
                    )
                    // MS63（D7）：计划期编译的 CHECK 约束产物装配进求值门。
                    .with_checks(node.checks)
                    .with_foreign_key_parents(fk_parents),
                ) as Box<dyn Executor + Send>)
            }

            PhysicalPlan::Upsert(node) => {
                let db = routed_db(routed, database, &node.table_name).0;
                let table_meta = load_table_meta(routed, database, &node.table_name).await?;
                // MS65 Iter001（D8）：FK 门父表 meta 执行器构造期解析。
                let fk_parents =
                    crate::executor::foreign_key::resolve_fk_parents(&db.table_manager, &table_meta)
                        .await?;
                Ok(Box::new(
                    UpsertExecutor::with_table_manager(
                        table_meta,
                        Some(db.table_manager.clone()),
                        db.buffer_pool.clone(),
                        db.transaction_manager.clone(),
                        node.arbiter.clone(),
                        node.action.clone(),
                        node.values,
                        tx_id.expect("DML Upsert requires a transaction id"),
                        db.wal_buffer.clone(),
                    )
                    // MS63（D7）：计划期编译的 CHECK 约束产物装配进两臂求值门。
                    .with_checks(node.checks)
                    .with_foreign_key_parents(fk_parents)
                    // MS69（T1/D1）：DML 写前读路径消费语句快照。
                    .with_snapshot(snapshot),
                ) as Box<dyn Executor + Send>)
            }

            PhysicalPlan::Update(node) => {
                let db = routed_db(routed, database, &node.table_name).0;
                let table_meta = load_table_meta(routed, database, &node.table_name).await?;
                // MS65 Iter001（D8）：FK 门父表 meta 执行器构造期解析。
                let fk_parents =
                    crate::executor::foreign_key::resolve_fk_parents(&db.table_manager, &table_meta)
                        .await?;
                Ok(Box::new(
                    UpdateExecutor::new(
                        table_meta,
                        db.buffer_pool.clone(),
                        db.transaction_manager.clone(),
                        // T6：`None` ＝ 无 WHERE 全表形态。
                        node.key.as_ref().map(|k| k.as_bytes().to_vec()),
                        node.assignments,
                        tx_id.expect("DML Update requires a transaction id"),
                        db.wal_buffer.clone(),
                    )
                    // MS66（T15/D4）：键位等值探测值注入——定位核验只作用值
                    // 匹配行（直呼构造缺省 `None`，行为不变）。
                    .with_pk_probe(node.pk_probe)
                    // MS63（D7）：计划期编译的 CHECK 约束产物装配进求值门。
                    .with_checks(node.checks)
                    .with_foreign_key_parents(fk_parents)
                    // MS65 Iter001（T6）：语句级 TableManager 注入（FK 消费者
                    // 反查与处置段）。
                    .with_table_manager(db.table_manager.clone())
                    // MS69（T1/D1）：DML 写前读路径消费语句快照。
                    .with_snapshot(snapshot),
                ) as Box<dyn Executor + Send>)
            }

            PhysicalPlan::Delete(node) => {
                let db = routed_db(routed, database, &node.table_name).0;
                let table_meta = load_table_meta(routed, database, &node.table_name).await?;
                Ok(Box::new(
                    DeleteExecutor::new(
                        table_meta,
                        db.buffer_pool.clone(),
                        db.transaction_manager.clone(),
                        // T6：`None` ＝ 无 WHERE 全表形态。
                        node.key.as_ref().map(|k| k.as_bytes().to_vec()),
                        tx_id.expect("DML Delete requires a transaction id"),
                        db.wal_buffer.clone(),
                    )
                    // MS66（T15/D4）：键位等值探测值注入（同 UPDATE 臂）。
                    .with_pk_probe(node.pk_probe)
                    // MS65 Iter001（T6）：语句级 TableManager 注入（FK 消费者
                    // 反查与处置段）。
                    .with_table_manager(db.table_manager.clone())
                    // MS69（T1/D1）：DML 写前读路径消费语句快照。
                    .with_snapshot(snapshot),
                ) as Box<dyn Executor + Send>)
            }

            PhysicalPlan::CreateTable(_) | PhysicalPlan::DropTable(_) => {
                panic!("DDL should be handled separately in execute()")
            }

            // MS21 Iter002 (T2-c/T2-f)：索引 DDL 由 execute_stage 的 DDL 直包
            // 臂执行，无单一执行器构造臂。MS21 Iter003：ALTER TABLE 同型。
            // MS21 Iter004：TRUNCATE 同型。MS21 Iter005：CREATE/DROP VIEW 同型。
            PhysicalPlan::CreateIndex(_)
            | PhysicalPlan::DropIndex(_)
            | PhysicalPlan::AlterTable(_)
            | PhysicalPlan::Truncate(_)
            | PhysicalPlan::CreateView(_)
            | PhysicalPlan::DropView(_) => {
                panic!("DDL should be handled separately in execute()")
            }

            // MS20 T4: CTAS 是混合面，由 `execute_ctas_routed` 物化，不存在
            // 单一 executor。
            PhysicalPlan::CreateTableAsSelect(_) => {
                panic!("CTAS should be handled by execute_ctas_routed()")
            }

            // MS20-T02 Iter001：INSERT SELECT 由两个 execute 叶子先物化归一为
            // Insert/Upsert 再进入写路径，本函数只见归一后的计划。
            PhysicalPlan::InsertSelect(_) => {
                panic!("INSERT SELECT should be materialized by the execute leaves")
            }

            // MS60 Iter004（T12/D12）：CALL 由语句编排臂执行——正确流中编排臂
            // 驱动的是操作上下文内部构造的 Insert/Scan 子计划，CALL 计划本体
            // 不达执行器构造（显式事务叶子误落此臂即防御性点名错误）。
            PhysicalPlan::Call(_) => Err(StorageError::Internal(
                "CALL should be executed by the statement orchestration arms".into(),
            )),

            PhysicalPlan::Aggregate(node) => {
                let AggregateNode {
                    input,
                    group_by,
                    group_key_exprs,
                    aggregates,
                    aggregate_arg_indices,
                    output_columns,
                    table_name: _,
                    column_indices,
                } = node;
                let input_executor = create_executor_from_plan(
                    *input,
                    database,
                    tx_id,
                    snapshot.clone(),
                    routed,
                    &budget,
                )
                .await?;
                Ok(Box::new(
                    AggregateExecutor::new(
                        input_executor,
                        group_by,
                        group_key_exprs,
                        aggregates,
                        aggregate_arg_indices,
                        output_columns,
                        column_indices,
                    )
                    .with_budget(budget.clone()),
                ) as Box<dyn Executor + Send>)
            }

            PhysicalPlan::Having(node) => {
                let input = create_executor_from_plan(
                    *node.input,
                    database,
                    tx_id,
                    snapshot.clone(),
                    routed,
                    &budget,
                )
                .await?;
                Ok(Box::new(HavingExecutor::new(input, node.predicate))
                    as Box<dyn Executor + Send>)
            }

            // MS64 Iteration 000：窗口臂——构造 WindowExecutor 并注入语句级
            // 预算（输入物化行/分区键/结果列入账）。
            PhysicalPlan::Window(node) => {
                let crate::executor::WindowNode {
                    input,
                    partition_exprs,
                    order_keys,
                    functions,
                    output_columns,
                    table_name: _,
                } = node;
                let input_executor = create_executor_from_plan(
                    *input,
                    database,
                    tx_id,
                    snapshot.clone(),
                    routed,
                    &budget,
                )
                .await?;
                Ok(Box::new(
                    WindowExecutor::new(
                        input_executor,
                        partition_exprs,
                        order_keys,
                        functions,
                        output_columns,
                    )
                    .with_budget(budget.clone()),
                ) as Box<dyn Executor + Send>)
            }

            PhysicalPlan::Sort(node) => {
                // Recursively create input executor
                let input = create_executor_from_plan(
                    *node.input,
                    database,
                    tx_id,
                    snapshot.clone(),
                    routed,
                    &budget,
                )
                .await?;
                Ok(Box::new(
                    SortExecutor::new(input, node.order_by, node.columns)
                        .with_projection(node.projection)
                        .with_bounded(node.bounded)
                        .with_budget(budget.clone()),
                ) as Box<dyn Executor + Send>)
            }

            PhysicalPlan::Limit(node) => {
                // Recursively create input executor
                let input = create_executor_from_plan(
                    *node.input,
                    database,
                    tx_id,
                    snapshot.clone(),
                    routed,
                    &budget,
                )
                .await?;
                Ok(Box::new(LimitExecutor::new(input, node.limit, node.offset))
                    as Box<dyn Executor + Send>)
            }

            PhysicalPlan::Join(join_node) => {
                // Build column index mappings from ScanNodes (must do before moving)
                // T9 replan：链首表名不再参与归属（output_sides 侧标志取代），
                // 名字结果弃置；对左输入的调用保留——嵌套链形态既有错误传播面。
                let (mut left_column_indices, _) = extract_column_indices(&join_node.left)?;
                let (mut right_column_indices, right_table_name) =
                    extract_column_indices(&join_node.right)?;
                // T11（change 2026-10-04-external-review-gaps）：注册
                // `(真实表, 列)` 限定键——链上同名列条件键按限定解析不串列
                //（执行器限定优先、裸名回退；限定键唯一命中才注册）。
                register_join_qualified_keys(&mut left_column_indices, &join_node.left);
                register_join_qualified_keys(&mut right_column_indices, &join_node.right);

                // Build left executor recursively
                let left_executor = create_executor_from_plan(
                    *join_node.left,
                    database,
                    tx_id,
                    snapshot.clone(),
                    routed,
                    &budget,
                )
                .await?;

                // Build right executor recursively
                let right_executor = create_executor_from_plan(
                    *join_node.right,
                    database,
                    tx_id,
                    snapshot.clone(),
                    routed,
                    &budget,
                )
                .await?;

                Ok(Box::new(
                    JoinExecutor::new(JoinConfig {
                        left_executor,
                        right_executor,
                        conditions: join_node.conditions.clone(),
                        output_columns: join_node.output_columns.clone(),
                        output_sides: join_node.output_sides.clone(),
                        left_column_indices,
                        right_column_indices,
                        right_table_name,
                    })
                    .with_budget(budget.clone()),
                ) as Box<dyn Executor + Send>)
            }

            PhysicalPlan::SortMergeJoin(join_node) => {
                let (mut left_column_indices, _) = extract_column_indices(&join_node.left)?;
                let (mut right_column_indices, right_table_name) =
                    extract_column_indices(&join_node.right)?;
                register_join_qualified_keys(&mut left_column_indices, &join_node.left);
                register_join_qualified_keys(&mut right_column_indices, &join_node.right);

                let left_executor = create_executor_from_plan(
                    *join_node.left,
                    database,
                    tx_id,
                    snapshot.clone(),
                    routed,
                    &budget,
                )
                .await?;
                let right_executor = create_executor_from_plan(
                    *join_node.right,
                    database,
                    tx_id,
                    snapshot.clone(),
                    routed,
                    &budget,
                )
                .await?;

                Ok(Box::new(
                    SortMergeJoinExecutor::new(JoinConfig {
                        left_executor,
                        right_executor,
                        conditions: join_node.conditions.clone(),
                        output_columns: join_node.output_columns.clone(),
                        output_sides: join_node.output_sides.clone(),
                        left_column_indices,
                        right_column_indices,
                        right_table_name,
                    })
                    .with_budget(budget.clone()),
                ) as Box<dyn Executor + Send>)
            }

            PhysicalPlan::NestedLoopJoin(node) => {
                // T9 replan：链首表名不再参与归属（output_sides 侧标志取代）。
                // 保留对左输入的列索引解析调用——嵌套链形态既有错误传播面，
                // 结果弃置。
                extract_column_indices(&node.left)?;

                // Build left and right executors recursively
                let left_executor = create_executor_from_plan(
                    *node.left,
                    database,
                    tx_id,
                    snapshot.clone(),
                    routed,
                    &budget,
                )
                .await?;
                let right_executor = create_executor_from_plan(
                    *node.right,
                    database,
                    tx_id,
                    snapshot.clone(),
                    routed,
                    &budget,
                )
                .await?;

                Ok(Box::new(
                    NestedLoopJoinExecutor::new(
                        left_executor,
                        right_executor,
                        node.predicate.clone(),
                        node.output_columns.clone(),
                        node.output_sides.clone(),
                        node.join_type,
                    )
                    .with_budget(budget.clone()),
                ) as Box<dyn Executor + Send>)
            }

            PhysicalPlan::SemiJoin(node) => {
                // Build column index mapping for right table (like JoinExecutor does)
                let (right_column_indices, _) = extract_column_indices(&node.right)?;

                // Build column index mapping for left table (need all columns for condition lookup)
                let (left_column_indices, _) = extract_column_indices(&node.left)?;

                // For correlated subqueries, clone the right plan before consuming
                let right_plan = if !node.correlated_params.is_empty() {
                    Some((*node.right).clone())
                } else {
                    None
                };

                // Build left and right executors recursively
                let left_executor = create_executor_from_plan(
                    *node.left,
                    database,
                    tx_id,
                    snapshot.clone(),
                    routed,
                    &budget,
                )
                .await?;
                let right_executor = create_executor_from_plan(
                    *node.right,
                    database,
                    tx_id,
                    snapshot.clone(),
                    routed,
                    &budget,
                )
                .await?;

                Ok(Box::new(
                    SemiJoinExecutorV2::new(JoinRelatedConfig {
                        left: left_executor,
                        right: right_executor,
                        conditions: node.conditions,
                        projection: node.projection,
                        correlated_params: node.correlated_params,
                        left_column_indices,
                        right_column_indices,
                        right_plan,
                        database: Some(Arc::new(database.clone())),
                        snapshot,
                        routed_tables: Arc::new(routed.clone()),
                    })
                    .with_budget(budget.clone()),
                ) as Box<dyn Executor + Send>)
            }

            PhysicalPlan::AntiJoin(node) => {
                // Build column index mapping for right table (like SemiJoin does)
                let (right_column_indices, _) = extract_column_indices(&node.right)?;

                // Build column index mapping for left table (need all columns for condition lookup)
                let (left_column_indices, _) = extract_column_indices(&node.left)?;

                // Save right plan clone for correlated per-row rebuild before consuming node.right
                let right_plan = if !node.correlated_params.is_empty() {
                    Some((*node.right).clone())
                } else {
                    None
                };
                // Build left and right executors recursively
                let left_executor = create_executor_from_plan(
                    *node.left,
                    database,
                    tx_id,
                    snapshot.clone(),
                    routed,
                    &budget,
                )
                .await?;
                let right_executor = create_executor_from_plan(
                    *node.right,
                    database,
                    tx_id,
                    snapshot.clone(),
                    routed,
                    &budget,
                )
                .await?;

                Ok(Box::new(
                    AntiJoinExecutor::new(JoinRelatedConfig {
                        left: left_executor,
                        right: right_executor,
                        conditions: node.conditions,
                        projection: node.projection,
                        correlated_params: node.correlated_params,
                        left_column_indices,
                        right_column_indices,
                        right_plan,
                        database: Some(Arc::new(database.clone())),
                        snapshot,
                        routed_tables: Arc::new(routed.clone()),
                    })
                    .with_budget(budget.clone()),
                ) as Box<dyn Executor + Send>)
            }

            PhysicalPlan::SubqueryEval(node) => {
                // T4（change 2026-10-04-external-review-gaps）：外层列位映射
                // 按输入链的收窄后行形状解析（相关参数按行取值；SELECT 投影
                // ∪ 相关参数列补充）。扫描类/链式形状列名序可得，其余形状
                // 回落既有 name→pos 映射（恒等行，行为与引入前一致）。
                let outer_column_indices = match plan_output_names(&node.input) {
                    Some(names) => names
                        .into_iter()
                        .enumerate()
                        .map(|(idx, col)| (col.to_lowercase(), idx))
                        .collect(),
                    None => extract_column_indices(&node.input)?.0,
                };
                let input_executor = create_executor_from_plan(
                    *node.input,
                    database,
                    tx_id,
                    snapshot.clone(),
                    routed,
                    &budget,
                )
                .await?;
                Ok(Box::new(
                    SubqueryEvalExecutor::with_output_width(
                        input_executor,
                        *node.subquery,
                        node.output_column.clone(),
                        node.result_column_index,
                        node.correlated_params.clone(),
                        outer_column_indices,
                        Arc::new(database.clone()),
                        snapshot,
                        Arc::new(routed.clone()),
                        node.output_width,
                    )
                    .with_budget(budget.clone()),
                ) as Box<dyn Executor + Send>)
            }

            PhysicalPlan::ScalarSubqueryFilter(node) => {
                // T4（change 2026-10-04-external-review-gaps）：外层列位映射按
                // 输入链全形状解析（谓词与相关参数在裁剪前的全行上求值）。
                let (outer_column_indices, _) = extract_column_indices(&node.input)?;
                let input_executor = create_executor_from_plan(
                    *node.input,
                    database,
                    tx_id,
                    snapshot.clone(),
                    routed,
                    &budget,
                )
                .await?;
                Ok(Box::new(
                    ScalarSubqueryFilterExecutor::new(
                        input_executor,
                        node.predicate.clone(),
                        node.bindings.clone(),
                        outer_column_indices,
                        Arc::new(database.clone()),
                        snapshot,
                        Arc::new(routed.clone()),
                        node.projection.clone(),
                    )
                    .with_budget(budget.clone()),
                ) as Box<dyn Executor + Send>)
            }

            PhysicalPlan::DerivedScan(node) => {
                // Materialize subquery results into memory
                let mut subquery_executor = create_executor_from_plan(
                    *node.subquery,
                    database,
                    tx_id,
                    snapshot.clone(),
                    routed,
                    &budget,
                )
                .await?;
                let mut rows = Vec::new();
                // MS32 Iter003（design D5）：派生表源行在继续执行前整段驻留
                // ——逐行入账（峰值即全部源行），物化完成即整段出账：执行器
                // 后续产出行按「最终结果行不计」豁免。
                let mut charged = 0u64;
                loop {
                    match subquery_executor.next().await? {
                        Some(ExecResult::Row(row)) => {
                            let bytes = row_bytes(&row);
                            budget.charge(bytes)?;
                            charged += bytes;
                            rows.push(row);
                        }
                        Some(_) => {} // skip non-row results
                        None => break,
                    }
                }
                budget.release(charged);
                Ok(
                    Box::new(DerivedScanExecutor::new(rows, node.projection.clone()))
                        as Box<dyn Executor + Send>,
                )
            }

            PhysicalPlan::Projection(node) => {
                // MS11-T01 Iter001: 逐项求值走 owned `Expression::evaluate`
                // 路径（新值表达式的 evaluate_ref 对 String 结果报错，禁用）
                let input = create_executor_from_plan(
                    *node.input,
                    database,
                    tx_id,
                    snapshot.clone(),
                    routed,
                    &budget,
                )
                .await?;
                let items = node.items.into_iter().map(|item| item.expr).collect();
                Ok(Box::new(ProjectionExecutor::new(input, items)) as Box<dyn Executor + Send>)
            }

            PhysicalPlan::Distinct(node) => {
                // MS25 T2: materialize the (already output-shaped) input row
                // stream, then hand the rows to the de-duplicating executor
                // (same construction-time materialization shape as DerivedScan).
                let input = create_executor_from_plan(
                    *node.input,
                    database,
                    tx_id,
                    snapshot.clone(),
                    routed,
                    &budget,
                )
                .await?;
                Ok(
                    Box::new(DistinctExecutor::new(input).with_budget(budget.clone()))
                        as Box<dyn Executor + Send>,
                )
            }

            PhysicalPlan::SetOperation(node) => {
                // MS25 T3: both branches are full SELECT plans — build each
                // executor and let the set-operation executor materialize them.
                let left = create_executor_from_plan(
                    *node.left,
                    database,
                    tx_id,
                    snapshot.clone(),
                    routed,
                    &budget,
                )
                .await?;
                let right = create_executor_from_plan(
                    *node.right,
                    database,
                    tx_id,
                    snapshot.clone(),
                    routed,
                    &budget,
                )
                .await?;
                Ok(Box::new(
                    SetOperationExecutor::new(left, right, node.op, node.all)
                        .with_budget(budget.clone()),
                ) as Box<dyn Executor + Send>)
            }

            PhysicalPlan::RecurseRef(node) => match node.rows {
                // 执行期注入的本轮行集按步进行形状直出（列序 = RecursiveCte
                // 声明列序，无二次投影）。
                Some(rows) => Ok(Box::new(DerivedScanExecutor::new(
                    (*rows).clone(),
                    Vec::new(),
                )) as Box<dyn Executor + Send>),
                // 计划期 RecurseRef 恒 None——行集只由 RecursiveCteExecutor
                // 每轮替换注入（防御臂）。
                None => Err(StorageError::Internal(
                    "RecurseRef node reached execution without injected rows".into(),
                )),
            },

            PhysicalPlan::RecursiveCte(node) => Ok(Box::new(
                RecursiveCteExecutor::new(
                    node.name,
                    node.all,
                    *node.anchor,
                    *node.step,
                    Arc::new(database.clone()),
                    snapshot,
                    Arc::new(routed.clone()),
                    tx_id,
                )
                .with_budget(budget.clone()),
            ) as Box<dyn Executor + Send>),

            PhysicalPlan::SingleRow => {
                // MS13 T9: no-FORM 虚拟单行输入（恰产出一行空行）
                Ok(Box::new(SingleRowExecutor::new()) as Box<dyn Executor + Send>)
            }

            PhysicalPlan::Explain(node) => {
                // MS25 T6: EXPLAIN 是只读观测面——渲染被观测计划，**不构造
                // 内层执行器**（派生表急切物化与任何执行器副作用都不触发）。
                Ok(Box::new(ExplainExecutor::new(
                    &node.input,
                    node.join_order.as_deref(),
                )) as Box<dyn Executor + Send>)
            }

            PhysicalPlan::Analyze(_) => Err(StorageError::Internal(
                "ANALYZE is executed by the statement pipeline".into(),
            )),
        }
    })
}

async fn execute_analyze(
    database: &Database,
    node: &AnalyzeNode,
    budget: &SharedBudget,
    output_columns: Vec<String>,
    output_types: Vec<ResolvedType>,
) -> std::result::Result<SqlOutcome, SqlError> {
    let seen_version = database.schema_version();
    let rows = scan_analyze_rows(database, &node.table_name, &node.columns, budget).await?;
    let stats = crate::table_stats::summarize(&node.columns, &rows);
    commit_table_stats(database, &node.table_name, stats.clone(), seen_version)?;
    let rows = stats
        .into_iter()
        .map(|column| {
            vec![
                Value::String(column.name),
                Value::Int(column.row_count as i64),
                Value::Int(column.null_count as i64),
                Value::Int(column.ndv as i64),
            ]
        })
        .collect();
    Ok(attach_column_metadata(
        SqlOutcome::Rows {
            columns: Vec::new(),
            rows,
        },
        output_columns,
        output_types,
    ))
}

async fn scan_analyze_rows(
    database: &Database,
    table_name: &str,
    columns: &[String],
    budget: &SharedBudget,
) -> std::result::Result<Vec<Vec<Value>>, SqlError> {
    let scan = PhysicalPlan::DataScan(DataScanNode {
        table_name: table_name.to_string(),
        columns: columns.to_vec(),
        predicate: None,
        scan_cap: None,
        projection: Vec::new(),
    });
    let snapshot = database.statement_snapshot(None).await;
    let mut executor =
        create_executor_from_plan(scan, database, None, snapshot, &RoutedTables::new(), budget)
            .await
            .map_err(executor_creation_error)?;
    let mut rows = Vec::new();
    let mut charged = 0u64;
    loop {
        match executor.next().await {
            Ok(Some(ExecResult::Row(values))) => {
                let bytes = row_bytes(&values);
                if let Err(error) = budget.charge(bytes) {
                    budget.release(charged);
                    return Err(SqlError {
                        message: format!("Execution error: {error}"),
                        sqlstate: storage_error_sqlstate(&error),
                    });
                }
                charged += bytes;
                rows.push(values);
            }
            Ok(Some(_)) | Ok(None) => break,
            Err(error) => {
                budget.release(charged);
                return Err(SqlError {
                    message: format!("Execution error: {error}"),
                    sqlstate: storage_error_sqlstate(&error),
                });
            }
        }
    }
    budget.release(charged);
    Ok(rows)
}

// MS31-T01：`value_to_json` 已迁入 `crate::result`（核心/协议解耦的载体
// 模块）——本文件不再持有值转换实现。

/// T4（change 2026-10-04-external-review-gaps）：计划的输出列名序（仅覆盖
/// SubqueryEval 消费面可达的形状——扫描类/聚合/排序/链式标量节点；其余形状
/// 返回 `None` 交回调用方既有 name→pos 映射）。投影裁剪语义与
/// `get_plan_output_columns` 同款：空投影 = 恒等，非空 = 按索引裁剪。
fn plan_output_names(plan: &PhysicalPlan) -> Option<Vec<String>> {
    match plan {
        PhysicalPlan::Scan(n) => Some(if n.projection.is_empty() {
            n.columns.clone()
        } else {
            n.projection.iter().map(|&i| n.columns[i].clone()).collect()
        }),
        PhysicalPlan::DataScan(n) => Some(if n.projection.is_empty() {
            n.columns.clone()
        } else {
            n.projection.iter().map(|&i| n.columns[i].clone()).collect()
        }),
        PhysicalPlan::DerivedScan(n) => Some(if n.projection.is_empty() {
            n.columns.clone()
        } else {
            n.projection.iter().map(|&i| n.columns[i].clone()).collect()
        }),
        PhysicalPlan::IndexScan(n) => Some(n.columns.clone()),
        PhysicalPlan::IndexScanAll(n) => Some(if n.projection.is_empty() {
            n.columns.clone()
        } else {
            n.projection.iter().map(|&i| n.columns[i].clone()).collect()
        }),
        PhysicalPlan::IndexRangeScan(n) => Some(if n.projection.is_empty() {
            n.columns.clone()
        } else {
            n.projection.iter().map(|&i| n.columns[i].clone()).collect()
        }),
        PhysicalPlan::ScalarSubqueryFilter(n) => Some(n.columns.clone()),
        // T5（change 2026-10-13-e2e-verification-and-defect-closure D8）：
        // SemiJoin/AntiJoin 全宽承载 + 节点投影裁剪——与 Scan 臂同款（空投影 =
        // 恒等全宽，非空 = 按索引裁剪），SubqueryEval 外层列位映射按真实行形状
        // 解析。
        PhysicalPlan::SemiJoin(n) => Some(if n.projection.is_empty() {
            n.output_columns.iter().map(|c| c.column.clone()).collect()
        } else {
            n.projection
                .iter()
                .map(|&i| n.output_columns[i].column.clone())
                .collect()
        }),
        PhysicalPlan::AntiJoin(n) => Some(if n.projection.is_empty() {
            n.output_columns.iter().map(|c| c.column.clone()).collect()
        } else {
            n.projection
                .iter()
                .map(|&i| n.output_columns[i].column.clone())
                .collect()
        }),
        PhysicalPlan::Aggregate(n) => Some(n.output_columns.clone()),
        PhysicalPlan::Window(n) => Some(n.output_columns.clone()),
        PhysicalPlan::Sort(n) => Some(if n.projection.is_empty() {
            n.columns.clone()
        } else {
            n.projection.iter().map(|&i| n.columns[i].clone()).collect()
        }),
        // MS67（防御臂）：声明列直出（外层路径恒经 DerivedScan 包裹不直达）。
        PhysicalPlan::RecursiveCte(n) => Some(n.columns.clone()),
        PhysicalPlan::RecurseRef(n) => Some(n.columns.clone()),
        PhysicalPlan::Limit(n) => plan_output_names(&n.input),
        PhysicalPlan::SubqueryEval(n) => {
            let mut names = plan_output_names(&n.input)?;
            if n.output_width > 0 {
                names.truncate(n.output_width);
            }
            let idx = n.result_column_index.min(names.len());
            names.insert(idx, n.output_column.clone());
            Some(names)
        }
        _ => None,
    }
}

/// T11（change 2026-10-04-external-review-gaps）：为 Join 条件键查表注册
/// `(真实表, 列)` 限定键——限定键在该输入内唯一命中时才注册（自连接同表
/// 两侧限定键歧义时不注册，执行器回落裸名查表既有语义）。基位映射沿用
/// `extract_column_indices` 的裸名语义，本函数只做加性补充（`or_insert`，
/// 不覆盖既有条目）。
fn register_join_qualified_keys(map: &mut HashMap<String, usize>, plan: &PhysicalPlan) {
    let mut pairs: Vec<(String, String, usize)> = Vec::new();
    collect_join_key_pairs(plan, &mut pairs);
    let mut candidates: HashMap<String, usize> = HashMap::new();
    let mut ambiguous: HashSet<String> = HashSet::new();
    for (table, column, pos) in pairs {
        let key = format!("{}.{}", table.to_lowercase(), column.to_lowercase());
        if candidates.remove(&key).is_some() {
            ambiguous.insert(key);
        } else {
            candidates.insert(key, pos);
        }
    }
    for (key, pos) in candidates {
        if ambiguous.contains(&key) {
            continue;
        }
        map.entry(key).or_insert(pos);
    }
}

/// 收集条件键限定对 `(真实表, 列, 输出行绝对位)`——覆盖链输入可达的形状
///（Scan / DerivedScan / IndexScan / Join / NLJ / Semi / Anti 的输出列）；
/// 其余形状不产生限定键（执行器裸名回退）。
fn collect_join_key_pairs(plan: &PhysicalPlan, out: &mut Vec<(String, String, usize)>) {
    match plan {
        PhysicalPlan::Scan(n) => {
            for (i, col) in n.columns.iter().enumerate() {
                out.push((n.table_name.clone(), col.clone(), i));
            }
        }
        PhysicalPlan::DerivedScan(n) => {
            for (i, col) in n.columns.iter().enumerate() {
                out.push((n.alias.clone(), col.clone(), i));
            }
        }
        PhysicalPlan::IndexScan(n) => {
            for (i, col) in n.columns.iter().enumerate() {
                out.push((n.table_name.clone(), col.clone(), i));
            }
        }
        PhysicalPlan::Join(n) | PhysicalPlan::SortMergeJoin(n) => {
            collect_output_column_pairs(&n.output_columns, out)
        }
        PhysicalPlan::NestedLoopJoin(n) => collect_output_column_pairs(&n.output_columns, out),
        PhysicalPlan::SemiJoin(n) => collect_output_column_pairs(&n.output_columns, out),
        PhysicalPlan::AntiJoin(n) => collect_output_column_pairs(&n.output_columns, out),
        _ => {}
    }
}

fn collect_output_column_pairs(
    columns: &[crate::executor::OutputColumn],
    out: &mut Vec<(String, String, usize)>,
) {
    for (i, col) in columns.iter().enumerate() {
        if let Some(table) = &col.table {
            out.push((table.clone(), col.column.clone(), i));
        }
    }
}

fn extract_column_indices(plan: &PhysicalPlan) -> Result<(HashMap<String, usize>, String)> {
    match plan {
        PhysicalPlan::Scan(scan_node) => {
            let indices: HashMap<String, usize> = scan_node
                .columns
                .iter()
                .enumerate()
                .map(|(idx, col)| (col.to_lowercase(), idx))
                .collect();
            Ok((indices, scan_node.table_name.clone()))
        }
        PhysicalPlan::DataScan(scan_node) => {
            // M19: same column index layout as Scan.
            let indices: HashMap<String, usize> = scan_node
                .columns
                .iter()
                .enumerate()
                .map(|(idx, col)| (col.to_lowercase(), idx))
                .collect();
            Ok((indices, scan_node.table_name.clone()))
        }
        PhysicalPlan::Join(join_node) | PhysicalPlan::SortMergeJoin(join_node) => {
            // For nested joins, use output_columns to build indices
            let indices: HashMap<String, usize> = join_node
                .output_columns
                .iter()
                .enumerate()
                .map(|(idx, col)| (col.column.to_lowercase(), idx))
                .collect();
            // Use first condition's left table as "table name"
            let table_name = join_node
                .conditions
                .first()
                .map(|c| c.left_column.table.clone().unwrap_or_default())
                .unwrap_or_default();
            Ok((indices, table_name))
        }
        PhysicalPlan::NestedLoopJoin(node) => {
            // MS09-T02: same output_columns mapping as the Join arm; NLJ has
            // no equi conditions, so the chain-head table name comes from the
            // first output column's table_alias.
            let indices: HashMap<String, usize> = node
                .output_columns
                .iter()
                .enumerate()
                .map(|(idx, col)| (col.column.to_lowercase(), idx))
                .collect();
            let table_name = node
                .output_columns
                .first()
                .map(|c| c.table_alias.clone())
                .unwrap_or_default();
            Ok((indices, table_name))
        }
        PhysicalPlan::SemiJoin(semi_join_node) => {
            // SemiJoin outputs only left table columns
            let indices: HashMap<String, usize> = semi_join_node
                .output_columns
                .iter()
                .enumerate()
                .map(|(idx, col)| (col.column.to_lowercase(), idx))
                .collect();
            // Use first condition's left table as "table name"
            let table_name = semi_join_node
                .conditions
                .first()
                .map(|c| c.left_column.table.clone().unwrap_or_default())
                .unwrap_or_default();
            Ok((indices, table_name))
        }
        PhysicalPlan::AntiJoin(anti_join_node) => {
            // AntiJoin outputs only left table columns
            let indices: HashMap<String, usize> = anti_join_node
                .output_columns
                .iter()
                .enumerate()
                .map(|(idx, col)| (col.column.to_lowercase(), idx))
                .collect();
            // Use first condition's left table as "table name"
            let table_name = anti_join_node
                .conditions
                .first()
                .map(|c| c.left_column.table.clone().unwrap_or_default())
                .unwrap_or_default();
            Ok((indices, table_name))
        }
        PhysicalPlan::Filter(filter_node) => {
            // For Filter, extract from input
            extract_column_indices(&filter_node.input)
        }
        PhysicalPlan::Aggregate(agg_node) => {
            // For Aggregate, use output_columns
            let indices: HashMap<String, usize> = agg_node
                .output_columns
                .iter()
                .enumerate()
                .map(|(idx, col)| (col.to_lowercase(), idx))
                .collect();
            Ok((indices, agg_node.table_name.clone()))
        }
        PhysicalPlan::Window(window_node) => {
            // MS64：窗口输出行 = 输入形状 ++ 窗口结果列——映射与行布局同源。
            let indices: HashMap<String, usize> = window_node
                .output_columns
                .iter()
                .enumerate()
                .map(|(idx, col)| (col.to_lowercase(), idx))
                .collect();
            Ok((indices, window_node.table_name.clone()))
        }
        PhysicalPlan::SubqueryEval(node) => {
            // T4（change 2026-10-04-external-review-gaps）：扫描类/链式形状的
            // 输出列名序可得——按 output_width 截断 + 插列后的最终输出重建
            // 列位映射；其余形状回落既有 name→pos 映射 + 插列（恒等行）。
            if let Some(mut names) = plan_output_names(&node.input) {
                if node.output_width > 0 {
                    names.truncate(node.output_width);
                }
                let idx = node.result_column_index.min(names.len());
                names.insert(idx, node.output_column.clone());
                let indices: HashMap<String, usize> = names
                    .into_iter()
                    .enumerate()
                    .map(|(idx, col)| (col.to_lowercase(), idx))
                    .collect();
                let table_name = extract_column_indices(&node.input)?.1;
                return Ok((indices, table_name));
            }
            let (mut indices, table_name) = extract_column_indices(&node.input)?;
            let next_idx = indices.len();
            indices.insert(node.output_column.to_lowercase(), next_idx);
            Ok((indices, table_name))
        }
        PhysicalPlan::ScalarSubqueryFilter(node) => {
            // T4: `columns` 即裁剪后实际输出形状（IndexScan「已收窄」契约
            // 同型——表头与执行器行的唯一真源）。
            let indices: HashMap<String, usize> = node
                .columns
                .iter()
                .enumerate()
                .map(|(idx, col)| (col.to_lowercase(), idx))
                .collect();
            Ok((indices, node.table_name.clone()))
        }
        PhysicalPlan::Sort(sort_node) => {
            // T4: ORDER BY + 标量子查询项形态下 SubqueryEval 落在 Sort 之上
            // ——`columns` 是其输入行的真实列序，`projection` 非空时行已
            // 按其收窄（列名随投影裁剪，与 get_plan_output_columns 的 Sort
            // 臂同款）。
            let names: Vec<String> = if sort_node.projection.is_empty() {
                sort_node.columns.clone()
            } else {
                sort_node
                    .projection
                    .iter()
                    .map(|&i| sort_node.columns[i].clone())
                    .collect()
            };
            let indices: HashMap<String, usize> = names
                .into_iter()
                .enumerate()
                .map(|(idx, col)| (col.to_lowercase(), idx))
                .collect();
            Ok((indices, sort_node.table_name.clone()))
        }
        PhysicalPlan::Limit(limit_node) => {
            // T4: Limit 不改列——透传输入映射（SubqueryEval 可经 LIMIT 之上
            // 包裹到达）。
            extract_column_indices(&limit_node.input)
        }
        PhysicalPlan::DerivedScan(node) => {
            let indices: HashMap<String, usize> = node
                .columns
                .iter()
                .enumerate()
                .map(|(idx, col)| (col.to_lowercase(), idx))
                .collect();
            Ok((indices, String::new()))
        }
        // MS67（防御臂，DerivedScan 臂同型）：声明列 → 索引映射 + 空表名
        //（外层路径恒经 DerivedScan 包裹不直达）。
        PhysicalPlan::RecursiveCte(node) => {
            let indices: HashMap<String, usize> = node
                .columns
                .iter()
                .enumerate()
                .map(|(idx, col)| (col.to_lowercase(), idx))
                .collect();
            Ok((indices, String::new()))
        }
        PhysicalPlan::RecurseRef(node) => {
            let indices: HashMap<String, usize> = node
                .columns
                .iter()
                .enumerate()
                .map(|(idx, col)| (col.to_lowercase(), idx))
                .collect();
            Ok((indices, String::new()))
        }
        PhysicalPlan::IndexScan(node) => {
            let indices: HashMap<String, usize> = node
                .columns
                .iter()
                .enumerate()
                .map(|(idx, col)| (col.to_lowercase(), idx))
                .collect();
            Ok((indices, node.table_name.clone()))
        }
        PhysicalPlan::IndexScanAll(node) => {
            // `columns` 是基表全列，输出形状由 `projection` 决定。
            let projected: Vec<String> = if node.projection.is_empty() {
                node.columns.clone()
            } else {
                node.projection
                    .iter()
                    .map(|&i| node.columns[i].clone())
                    .collect()
            };
            let indices: HashMap<String, usize> = projected
                .iter()
                .enumerate()
                .map(|(idx, col)| (col.to_lowercase(), idx))
                .collect();
            Ok((indices, node.table_name.clone()))
        }
        PhysicalPlan::IndexRangeScan(node) => {
            let projected: Vec<String> = if node.projection.is_empty() {
                node.columns.clone()
            } else {
                node.projection
                    .iter()
                    .map(|&i| node.columns[i].clone())
                    .collect()
            };
            let indices: HashMap<String, usize> = projected
                .iter()
                .enumerate()
                .map(|(idx, col)| (col.to_lowercase(), idx))
                .collect();
            Ok((indices, node.table_name.clone()))
        }
        // MS13 T9: no-FORM 输入节点不可达此处（无列消费方）；空臂防御。
        PhysicalPlan::SingleRow => Ok((HashMap::new(), String::new())),
        _ => Err(crate::storage::StorageError::ExecutionError(
            "Expected Scan, Join, SemiJoin, AntiJoin, Filter, Aggregate, Window, SubqueryEval, ScalarSubqueryFilter, Sort, Limit, DerivedScan, IndexScan, or IndexScanAll".into(),
        )),
    }
}

/// Extract all table names from a statement (including JOIN tables)
fn extract_all_table_names(stmt: &Statement) -> Vec<TableRef> {
    match stmt {
        Statement::Query(query) => extract_all_query_table_names(query),
        // MS25 T6: `EXPLAIN <SELECT>` 的被观测语句贡献其表名（`EXPLAIN` 走
        // plan_stage 的非 DDL 分支，目录注册为其内层语句服务）。
        Statement::Explain { statement, .. } => extract_all_table_names(statement),
        // MS20-T02 Iter001 (design D4)：INSERT 保留写目标，SELECT 源贡献其
        // 完整表面（CTE 感知提取）——源表经 `register_table` 注册 schema/
        // 路由/视图豁免。VALUES 源提取结果为空，行为与此前逐字节一致。
        Statement::Insert {
            table_name, source, ..
        } => {
            let mut tables = vec![TableRef::new(table_name)];
            if let Some(q) = source {
                tables.extend(extract_all_query_table_names(q));
            }
            tables
        }
        Statement::Update { table, .. } => extract_all_from_table_with_joins_item(table),
        // MS20 T4: CTAS 的物化源是完整 SELECT（含 CTEs / JOIN / 子查询），
        // 目录注册为该 SELECT 服务；写目标名不参与提取（目标由 DDL 标记与
        // 写库面检查负责，MS20 T3 既有语义）。
        Statement::CreateTable { query: Some(q), .. } => extract_all_query_table_names(q),
        Statement::Delete { from, .. } => {
            let tables = match from {
                sqlparser::ast::FromTable::WithFromKeyword(t) => t.clone(),
                sqlparser::ast::FromTable::WithoutKeyword(t) => t.clone(),
            };
            tables
                .iter()
                .flat_map(extract_all_from_table_with_joins_item)
                .collect()
        }
        // MS21 Iter002 (T2-c)：CREATE INDEX 的目标表经 register_table 注册
        // （builder 需要其 schema 通道做列存在性 / INT 声明检查）。
        Statement::CreateIndex { table_name, .. } => vec![TableRef::new(table_name)],
        // MS21 Iter003 (T3-b)：ALTER TABLE 的目标表经 register_table 注册
        // （缺失表 42P01；builder 需要其 schema 通道做列校验）。
        Statement::AlterTable { name, .. } => vec![TableRef::new(name)],
        // MS21 Iter004 (T4-a)：TRUNCATE 的目标表经 register_table 注册
        // （缺失表/系统保留名 42P01、附加库引用标记只读拒绝）。
        Statement::Truncate { table_name, .. } => vec![TableRef::new(table_name)],
        // MS21 Iter005 (T5-b/D12)：CREATE VIEW 的定义查询贡献其表名（CTAS
        // 物化源语义同型——CTE 名已按可见性过滤）。引用合法性由视图感知
        // 注册消费（附加库引用拒绝、既有视图引用合法、基表注入 schema）。
        Statement::CreateView { query, .. } => extract_all_query_table_names(query),
        _ => Vec::new(),
    }
}

/// Extract all table names from a query (including JOIN tables, derived subqueries, and WHERE/SELECT subqueries)
///
/// MS25 T5: `WITH`-defined names are statement-scoped and shadow same-named base
/// tables, so they never reach the catalog (the planner's CTE registry resolves
/// them). Definition bodies contribute their own tables, each filtered by the
/// names visible at that point — a name defined *later* still resolves to the
/// base table inside an earlier definition.
fn extract_all_query_table_names(query: &Query) -> Vec<TableRef> {
    let Some(with) = &query.with else {
        return extract_query_body_table_names(query);
    };
    let mut tables = Vec::new();
    let mut visible: Vec<String> = Vec::new();
    for cte in &with.cte_tables {
        // MS67：定义名先于定义体提取入 `visible`——递归定义体内的自引用是
        // CTE 引用而非基表，不得进入预注册基表面（否则递归定义在计划前被
        // 本预注册以 42P01 拒绝）。非递归定义体内自引用由 planner 既有
        // `pending_cte_names` 通道点名拒绝，本处不改变其拒绝归属；后续定义
        // 可见先前定义的次序不变。
        visible.push(cte.alias.name.value.to_lowercase());
        let mut definition_tables = extract_all_query_table_names(&cte.query);
        definition_tables.retain(|t| !visible.contains(&t.flat));
        tables.extend(definition_tables);
    }
    let mut body_tables = extract_query_body_table_names(query);
    body_tables.retain(|t| !visible.contains(&t.flat));
    tables.extend(body_tables);
    tables
}

/// Table names of a query body (dispatching over its set expression).
fn extract_query_body_table_names(query: &Query) -> Vec<TableRef> {
    match query.body.as_ref() {
        SetExpr::Select(select) => extract_select_table_names(select),
        // MS25 T3: compound bodies contribute both branches' tables (each
        // branch is a full SELECT, so the Select arm handles it as usual).
        SetExpr::SetOperation { left, right, .. } => {
            let mut tables = extract_all_table_names_from_set_expr(left);
            tables.extend(extract_all_table_names_from_set_expr(right));
            tables
        }
        SetExpr::Query(inner) => extract_all_query_table_names(inner),
        _ => Vec::new(),
    }
}

/// MS25 T3: 分支表名提取——复合分支本身可能是嵌套复合。
fn extract_all_table_names_from_set_expr(expr: &SetExpr) -> Vec<TableRef> {
    match expr {
        SetExpr::Select(select) => extract_select_table_names(select),
        SetExpr::SetOperation { left, right, .. } => {
            let mut tables = extract_all_table_names_from_set_expr(left);
            tables.extend(extract_all_table_names_from_set_expr(right));
            tables
        }
        SetExpr::Query(inner) => extract_all_query_table_names(inner),
        _ => Vec::new(),
    }
}

/// Table names of a single SELECT: FROM/JOIN plus WHERE and projection
/// subqueries.
fn extract_select_table_names(select: &sqlparser::ast::Select) -> Vec<TableRef> {
    let from_tables: Vec<TableRef> = select
        .from
        .iter()
        .flat_map(extract_all_from_table_with_joins_item)
        .collect();

    // Extract tables from WHERE clause subqueries
    let where_tables = select
        .selection
        .as_ref()
        .map(extract_subquery_tables_from_expr)
        .unwrap_or_default();

    // Extract tables from SELECT projection subqueries
    let projection_tables: Vec<TableRef> = select
        .projection
        .iter()
        .flat_map(|item| match item {
            sqlparser::ast::SelectItem::UnnamedExpr(expr)
            | sqlparser::ast::SelectItem::ExprWithAlias { expr, .. } => {
                extract_subquery_tables_from_expr(expr)
            }
            _ => Vec::new(),
        })
        .collect();

    // Combine FROM, WHERE, and projection tables
    from_tables
        .into_iter()
        .chain(where_tables)
        .chain(projection_tables)
        .collect()
}

/// Extract table names from subqueries inside an expression
fn extract_subquery_tables_from_expr(expr: &Expr) -> Vec<TableRef> {
    match expr {
        Expr::InSubquery { subquery, .. } | Expr::Exists { subquery, .. } => {
            extract_all_query_table_names(subquery)
        }
        Expr::Subquery(subquery) => extract_all_query_table_names(subquery),
        // Recurse into nested expressions
        Expr::BinaryOp { left, right, .. } => extract_subquery_tables_from_expr(left)
            .into_iter()
            .chain(extract_subquery_tables_from_expr(right))
            .collect(),
        Expr::UnaryOp { expr, .. } => extract_subquery_tables_from_expr(expr),
        Expr::Nested(expr) => extract_subquery_tables_from_expr(expr),
        Expr::Between {
            expr, low, high, ..
        } => extract_subquery_tables_from_expr(expr)
            .into_iter()
            .chain(extract_subquery_tables_from_expr(low))
            .chain(extract_subquery_tables_from_expr(high))
            .collect(),
        Expr::InList { expr, .. } => extract_subquery_tables_from_expr(expr),
        Expr::Case { .. } => Vec::new(), // Case expressions don't typically contain subqueries
        _ => Vec::new(),
    }
}

/// Extract all table names from a TableWithJoins (including JOIN tables and derived subqueries)
fn extract_all_from_table_with_joins_item(twj: &TableWithJoins) -> Vec<TableRef> {
    let mut tables = Vec::new();

    // Main table
    match &twj.relation {
        TableFactor::Table { name, .. } => {
            tables.push(TableRef::new(name));
        }
        TableFactor::Derived { subquery, .. } => {
            // Recursively extract table names from the derived subquery
            tables.extend(extract_all_query_table_names(subquery));
        }
        _ => {}
    }

    // JOIN tables
    for join in &twj.joins {
        match &join.relation {
            TableFactor::Table { name, .. } => {
                tables.push(TableRef::new(name));
            }
            TableFactor::Derived { subquery, .. } => {
                tables.extend(extract_all_query_table_names(subquery));
            }
            _ => {}
        }
    }

    tables
}

/// MS20 T2：把一条表 schema 灌进 `PlanBuilder`——列/键类型/DEFAULT/唯一列
/// 四条加性通道，`register_table` 主库路径与附加库路由分支共用（MS16 D2 /
/// MS24 D1+D4 的既有行为逐字节不变）。
fn register_table_schema(
    builder: &mut PlanBuilder,
    key: &str,
    table_meta: &crate::storage::data::TableMeta,
) {
    let columns: Vec<String> = table_meta
        .columns
        .iter()
        .map(|(name, _)| name.clone())
        .collect();
    builder.register_table(key, columns, &table_meta.pk_column);
    // MS16 Iteration 000 (I046, design D2): 传递键列声明类型，键位
    // 等值路由按类型分流。键列不在列清单（pk_column 为空）不注册
    // ——类型未知 = 既有路由。
    if let Some((_, pk_type)) = table_meta
        .columns
        .iter()
        .find(|(name, _)| name == &table_meta.pk_column)
    {
        builder.set_pk_column_type(key, pk_type.clone());
    }
    // MS24 Iteration 000 (D1): 传递 per-column 声明 DEFAULT，
    // 子集 INSERT / DEFAULT 关键字填充在计划期消费。
    builder.set_table_defaults(key, table_meta.defaults.clone());
    // MS24 Iteration 001 (D4) + MS66（D6）：传递承载唯一约束的键列清单
    //（positional 单列 = 单元素清单），ON CONFLICT 冲突目标只仲裁声明 PK
    // 或单列条目（组合组件列不自动合格）。
    let unique_columns: Vec<Vec<usize>> = table_meta
        .unique_indexes
        .iter()
        .map(|entry| entry.columns.clone())
        .collect();
    builder.set_table_unique_columns(key, unique_columns);
    // MS21 Iter002 (T2-c/D14)：传递逐列声明类型，CREATE INDEX 的 INT-only
    // 门在计划期消费。
    builder.set_table_column_types(
        key,
        table_meta
            .columns
            .iter()
            .map(|(_, ct)| ct.clone())
            .collect(),
    );
    // I080 一期（T02-C1）：传递逐列 NOT NULL 标志，绑定作用域段登记时
    // 经 `table_binding_meta` 消费。
    builder.set_table_not_null(key, table_meta.not_null.clone());
    // MS63（D6）：传递 CHECK 约束文本清单（声明序），写臂计划期编译装配；
    // 只读臂不消费（零行为变化）。
    builder.set_table_checks(key, table_meta.checks.clone());
    // MS65 Iter001（T7）：传递本表 FK 声明（列序号形态），DROP COLUMN 的
    // FK 键列计划期拒绝消费（子列面）；其余语句零消费（零行为变化）。
    builder.set_table_foreign_keys(key, table_meta.foreign_keys.clone());
    builder.set_table_secondary_indexes(
        key,
        table_meta
            .secondary_indexes
            .iter()
            .map(|index| {
                let mut columns = Vec::with_capacity(1 + index.extra_column_indexes.len());
                columns.push(table_meta.columns[index.column_index].0.clone());
                for extra in &index.extra_column_indexes {
                    columns.push(table_meta.columns[*extra].0.clone());
                }
                crate::parser::planner::SecondaryIndexRegistration {
                    name: index.name.clone(),
                    generation: index.generation,
                    columns,
                }
            })
            .collect(),
    );
    if table_meta.explicit_primary_key {
        builder.set_explicit_primary_key(key);
    }
}

/// MS20 T3：DDL 写目标（CREATE TABLE / DROP TABLE）的附加库引用标记。这两个
/// 语句走 `plan_stage` 的 DDL 分支，不经 `register_table`，判定只依赖「首段
/// 命中注册别名」——不查 catalog，因此 `CREATE TABLE o.newt`（表尚不存在）
/// 同样被点名拒绝。
fn mark_attached_ddl_targets(builder: &mut PlanBuilder, stmt: &Statement, route: &AttachRoute) {
    let names: Vec<&sqlparser::ast::ObjectName> = match stmt {
        Statement::CreateTable { name, .. } => vec![name],
        Statement::Drop { names, .. } => names.iter().collect(),
        _ => Vec::new(),
    };
    for name in names {
        let parts = crate::parser::ast::object_name_parts(name);
        if parts.len() >= 2 && route.is_registered(&parts[0]) {
            builder.mark_attached_table(&parts.join("."));
        }
    }
}

/// MS21 Iter005 (T5-b/D12)：`Database.views` → builder 视图通道快照
/// （`ViewMeta` → planner 层 `ViewDef` 的纯映射）。
async fn current_view_defs(database: &Database) -> std::collections::HashMap<String, ViewDef> {
    let views = database.views.read().await;
    views
        .iter()
        .map(|(name, meta)| {
            (
                name.clone(),
                ViewDef {
                    sql: meta.sql.clone(),
                    columns: meta.columns.clone(),
                },
            )
        })
        .collect()
}

/// MS21 Iter005 (T5-b/D12)：CREATE VIEW 定义表名的视图感知注册——
/// 附加库引用计划期点名拒绝（可持久对象不得携带会话限定名，spec R1）；
/// 既有视图引用合法（递归注册其定义的基表面）；基表引用注入
/// register_table 通道（缺失 42P01 自然上抛，为定义验证的列解析服务）。
async fn register_view_definition_tables(
    database: &Database,
    builder: &mut PlanBuilder,
    stmt: &Statement,
    route: Option<&AttachRoute>,
) -> std::result::Result<(), PlanFailure> {
    for table_ref in extract_all_table_names(stmt) {
        if let Some(route) = route {
            if table_ref.parts.len() >= 2 && route.is_registered(&table_ref.parts[0]) {
                return Err(PlanFailure {
                    message: format!(
                        "CREATE VIEW definition references attached database table '{}' (persistable objects cannot reference session-scoped attached databases)",
                        table_ref.flat
                    ),
                    sqlstate: PlanError::UnsupportedStatement(String::new()).sqlstate(),
                });
            }
        }
        if builder.views.contains_key(&table_ref.flat) {
            register_view_base_tables_recursive(database, builder, &table_ref.flat).await?;
            continue;
        }
        match database.table_manager.get_table(&table_ref.flat).await {
            Ok(table_meta) => register_table_schema(builder, &table_meta.name, &table_meta),
            Err(e) => {
                let message = format!("Table '{}' not found: {}", table_ref.flat, e);
                let sqlstate = PlanError::TableNotFound(table_ref.flat).sqlstate();
                return Err(PlanFailure { message, sqlstate });
            }
        }
    }
    Ok(())
}

/// MS21 Iter005 (T5-c/D12)：递归注册一个视图定义所引用的基表面（嵌套视图
/// 深入其定义）。展开钩子在 build_query 期消费这些 schema 通道做列解析；
/// 循环引用结构性不可能（创建期「引用尚不存在的视图即拒」→ 引用图按
/// 创建序成 DAG），无需环检测。
async fn register_view_base_tables_recursive(
    database: &Database,
    builder: &mut PlanBuilder,
    view_name: &str,
) -> std::result::Result<(), PlanFailure> {
    let Some(def) = builder.views.get(view_name) else {
        return Ok(());
    };
    let sql = def.sql.clone();
    let statements = parse_sql(&sql).map_err(PlanFailure::from)?;
    let refs = match statements.first() {
        Some(Statement::Query(q)) => extract_all_query_table_names(q),
        _ => Vec::new(),
    };
    for table_ref in refs {
        if builder.views.contains_key(&table_ref.flat) {
            Box::pin(register_view_base_tables_recursive(
                database,
                builder,
                &table_ref.flat,
            ))
            .await?;
            continue;
        }
        match database.table_manager.get_table(&table_ref.flat).await {
            Ok(table_meta) => register_table_schema(builder, &table_meta.name, &table_meta),
            Err(e) => {
                let message = format!("Table '{}' not found: {}", table_ref.flat, e);
                let sqlstate = PlanError::TableNotFound(table_ref.flat).sqlstate();
                return Err(PlanFailure { message, sqlstate });
            }
        }
    }
    Ok(())
}

async fn register_table(
    database: &Database,
    builder: &mut PlanBuilder,
    stmt: &Statement,
    route: Option<&AttachRoute>,
    routed: &mut RoutedTables,
) -> std::result::Result<(), PlanFailure> {
    let table_names = extract_all_table_names(stmt);
    if table_names.is_empty() {
        return Ok(());
    }

    // MS61 Iteration 002 (T6-b/D8)：写目标豁免——INSERT 的首个 ref 是写目标、
    // UPDATE/DELETE/CREATE INDEX/ALTER TABLE/TRUNCATE 的全部 ref 是写目标
    // （`extract_all_table_names` 的既有次序契约；三 DDL 形态各臂产物为
    // `vec![单写目标 ref]`，无读源）；系统名拦截只对读源 ref 生效，写目标
    // 维持计划期 TableNotFound 逐字节不变。
    let write_target_refs = match stmt {
        Statement::Insert { .. } => 1,
        Statement::Update { .. }
        | Statement::Delete { .. }
        | Statement::CreateIndex { .. }
        | Statement::AlterTable { .. }
        | Statement::Truncate { .. } => usize::MAX,
        // MS62 Iteration 003 (T11/D9/F10)：顶层 `EXPLAIN` 改判内层语句——
        // 包裹写语句的系统名写目标与未包裹同面（计划期 42P01），不再经
        // planner 0A000 守卫改写错误面。嵌套 `EXPLAIN EXPLAIN` 被 planner
        // 点名拒绝（explain_test 既有锁定），单层改判即完备；内层其余语句
        // （含 CREATE TABLE）落 0，维持既有面。
        Statement::Explain { statement, .. } => match statement.as_ref() {
            Statement::Insert { .. } => 1,
            Statement::Update { .. }
            | Statement::Delete { .. }
            | Statement::CreateIndex { .. }
            | Statement::AlterTable { .. }
            | Statement::Truncate { .. } => usize::MAX,
            _ => 0,
        },
        _ => 0,
    };

    for (ref_pos, table_ref) in table_names.into_iter().enumerate() {
        // MS20 T2：路由判定只在 `ObjectName` 分段尚存处进行。三段及以上且首段
        // 命中别名 → 点名拒绝（无 schema 层级概念）。
        let attached = match (route, table_ref.parts.len()) {
            (Some(route), len) if len >= 2 && route.is_registered(&table_ref.parts[0]) => {
                if len >= 3 {
                    return Err(PlanFailure::from(PlanError::UnsupportedStatement(
                        "QUALIFIED NAME DEEPER THAN alias.table (no schema hierarchy)".into(),
                    )));
                }
                route.db_for_alias(&table_ref.parts[0])
            }
            _ => None,
        };

        if let Some(attached_db) = attached {
            // 附加库表不存在 → 按「该限定名在附加库中不存在」点名，SQLSTATE 与
            // 主库 `TableNotFound` 同类（42P01）；不静默回落主库同名表。
            let table_meta = attached_db
                .table_manager
                .get_table(&table_ref.parts[1])
                .await
                .map_err(|_| {
                    let message = format!(
                        "Table '{}' not found in attached database '{}'",
                        table_ref.flat, table_ref.parts[0]
                    );
                    PlanFailure {
                        message,
                        sqlstate: PlanError::TableNotFound(table_ref.flat.clone()).sqlstate(),
                    }
                })?;
            register_table_schema(builder, &table_ref.flat, &table_meta);
            // MS20 T3：写消费点据此点名拒绝（附加库只读）。
            builder.mark_attached_table(&table_ref.flat);
            routed.insert(
                table_ref.flat.clone(),
                RoutedTable {
                    db: attached_db.clone(),
                    local_name: table_ref.parts[1].clone(),
                },
            );
            continue;
        }

        // MS61 Iteration 002 (T6-b/D8)：读源命中系统目录名 → 跳过 flat
        // get_table，虚拟注册后 continue。限定名 `att.__tables` 的 flat 串
        // 含点不等于系统名，天然不命中（附加限定名有别名时已被上方路由
        // 处理 → 42P01，S22 零改动）。
        if ref_pos >= write_target_refs
            && (table_ref.flat == crate::storage::TABLES_SYSTEM_NAME
                || table_ref.flat == crate::storage::COLUMNS_SYSTEM_NAME)
        {
            register_system_catalog(builder, &table_ref.flat);
            continue;
        }

        match database.table_manager.get_table(&table_ref.flat).await {
            Ok(table_meta) => {
                register_table_schema(builder, &table_meta.name, &table_meta);
            }
            // MS21 Iter005 (T5-c/D12)：视图名豁免——statement 级引用合法化
            // 并递归注册其定义的基表面（42P01 判定推迟到 FROM/JOIN 展开钩子
            // 与定义基表注册；视图是主库对象，两段限定名路由先于此分支处理
            // ——豁免只对 flat 名）。
            Err(_) if builder.views.contains_key(&table_ref.flat) => {
                register_view_base_tables_recursive(database, builder, &table_ref.flat).await?;
            }
            // 表缺失文案保持不变，SQLSTATE 取 `PlanError` 映射表的同名分类。
            Err(e) => {
                let message = format!("Table '{}' not found: {}", table_ref.flat, e);
                let sqlstate = PlanError::TableNotFound(table_ref.flat).sqlstate();
                return Err(PlanFailure { message, sqlstate });
            }
        }
    }

    Ok(())
}

/// MS61 Iteration 002 (T6-b/D8)：系统目录表的计划期虚拟注册电池——外部列
/// 清单与逐列声明类型（design D8 含本 Cycle 修正增补的 `auto_increment`
/// 列）。pk 传空串（`has_pk_equality` 取 `""`，无 Identifier 等于空串 →
/// 恒 false → 无 PK 等值索引路由）、not_null 全 false；不注册 defaults/
/// unique/secondary/explicit pk → 无二级索引路由、无
/// `extract_pk_probe_from_where_gated` IndexScan。行值构建在执行器侧
/// `SystemScanExecutor`（列序以本清单为准）。
fn register_system_catalog(builder: &mut PlanBuilder, name: &str) {
    use crate::storage::page_format::ColumnType as CatalogColumnType;

    let (columns, types): (Vec<&'static str>, Vec<CatalogColumnType>) =
        if name == crate::storage::TABLES_SYSTEM_NAME {
            (
                vec![
                    "name",
                    "kind",
                    "pk_column",
                    "column_count",
                    "explicit_primary_key",
                    "auto_increment",
                    "view_sql",
                ],
                vec![
                    CatalogColumnType::String(255),
                    CatalogColumnType::String(255),
                    CatalogColumnType::String(255),
                    CatalogColumnType::Int,
                    CatalogColumnType::Bool,
                    CatalogColumnType::Bool,
                    CatalogColumnType::String(255),
                ],
            )
        } else {
            (
                vec![
                    "table_name",
                    "column_index",
                    "column_name",
                    "column_type",
                    "not_null",
                    "unique",
                    "default_value",
                ],
                vec![
                    CatalogColumnType::String(255),
                    CatalogColumnType::Int,
                    CatalogColumnType::String(255),
                    CatalogColumnType::String(255),
                    CatalogColumnType::Bool,
                    CatalogColumnType::Bool,
                    CatalogColumnType::String(255),
                ],
            )
        };

    let width = columns.len();
    builder.register_table(name, columns.into_iter().map(String::from).collect(), "");
    builder.set_table_column_types(name, types);
    builder.set_table_not_null(name, vec![false; width]);
}

/// Check if a statement is cacheable
/// Only SELECT queries are cacheable, DDL and DML statements are not
fn is_cacheable(stmt: &Statement) -> bool {
    matches!(stmt, Statement::Query(_))
}

#[cfg(test)]
mod tests {
    //! Per-stage unit tests for MS06-T04: verify each stage can be invoked
    //! independently of the full pipeline orchestrator and produces the
    //! expected error / output / cache side-effect.

    use super::*;
    use crate::executor::PhysicalPlan;
    use tempfile::tempdir;

    async fn open_db_with_table(create_sql: &str) -> (Database, tempfile::TempDir) {
        let dir = tempdir().unwrap();
        let db = Database::open(&dir.path().join("test.db")).await.unwrap();
        let resp = db.execute_sql(create_sql).await;
        assert!(
            !matches!(resp, Err(SqlError { .. })),
            "setup CREATE TABLE failed: {:?}",
            resp
        );
        (db, dir)
    }

    // ---- parse_stage ----

    #[tokio::test]
    async fn parse_stage_valid_sql_yields_statements() {
        let stmts = parse_stage("SELECT 1").await.expect("parse should succeed");
        assert_eq!(stmts.len(), 1);
    }

    #[tokio::test]
    async fn parse_stage_invalid_sql_returns_typed_parse_failure() {
        // Unmatched parenthesis is unambiguously rejected by sqlparser.
        // MS67：parse_stage 返回类型化 PlanFailure——message 与漏斗点旧拼装
        //（`Parse error: ` + 裸解析器文本）逐字节一致，分类随错误携带。
        let err = parse_stage("SELECT (1 FROM t")
            .await
            .expect_err("parse should fail");
        assert!(
            err.message.starts_with("Parse error: "),
            "single Parse error prefix expected, got: {}",
            err.message
        );
        assert!(
            err.message.contains("sql parser error"),
            "raw sqlparser text expected, got: {}",
            err.message
        );
        assert_eq!(
            err.sqlstate, "42601",
            "parse-class SQLSTATE, got: {}",
            err.message
        );
    }

    #[tokio::test]
    async fn parse_stage_empty_sql_returns_empty_error() {
        let err = parse_stage("").await.expect_err("empty should fail");
        assert_eq!(err.message, "Parse error: Empty SQL");
        assert_eq!(err.sqlstate, "42601");

        let err_ws = parse_stage("   \n\t  ")
            .await
            .expect_err("whitespace should fail");
        assert_eq!(err_ws.message, "Parse error: Empty SQL");
        assert_eq!(err_ws.sqlstate, "42601");
    }

    // ---- plan_stage ----

    #[tokio::test]
    async fn plan_stage_select_on_known_table_yields_scan_plan() {
        let (db, _dir) =
            open_db_with_table("CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)").await;
        let stmts = parse_stage("SELECT * FROM t").await.unwrap();
        let stmt = stmts.first().unwrap();
        let plan = plan_stage(&db, "SELECT * FROM t", stmt)
            .await
            .expect("plan should succeed for known table");
        // SELECT on a simple table is built as either Scan or DataScan depending
        // on planner routing — both are valid "scan-class" plans.
        assert!(
            matches!(plan, PhysicalPlan::Scan(_) | PhysicalPlan::DataScan(_)),
            "expected Scan / DataScan plan, got: {:?}",
            std::mem::discriminant(&plan)
        );
    }

    #[tokio::test]
    async fn plan_stage_unknown_table_returns_not_found_error() {
        let (db, _dir) = open_db_with_table("CREATE TABLE t (id INT PRIMARY KEY)").await;
        let stmts = parse_stage("SELECT * FROM missing").await.unwrap();
        let stmt = stmts.first().unwrap();
        let err = plan_stage(&db, "SELECT * FROM missing", stmt)
            .await
            .expect_err("plan should fail for unknown table");
        assert!(
            err.to_string().contains("not found"),
            "expected 'not found' in error, got: {}",
            err
        );
    }

    #[tokio::test]
    async fn plan_stage_select_writes_to_cache_but_dml_does_not() {
        let (db, _dir) =
            open_db_with_table("CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)").await;
        let select_sql = "SELECT * FROM t";
        let stmts = parse_stage(select_sql).await.unwrap();
        let stmt = stmts.first().unwrap();
        let _ = plan_stage(&db, select_sql, stmt).await.unwrap();
        assert_eq!(
            db.plan_cache_len(),
            1,
            "SELECT plan should be cached after plan_stage"
        );

        // INSERT must not be cached: invoke plan_stage with a fresh DML.
        let insert_sql = "INSERT INTO t (id, name) VALUES (1, 'a')";
        let stmts = parse_stage(insert_sql).await.unwrap();
        let stmt = stmts.first().unwrap();
        let _ = plan_stage(&db, insert_sql, stmt).await.unwrap();
        assert_eq!(
            db.plan_cache_len(),
            1,
            "DML plan must not enlarge the plan cache"
        );
    }

    /// MS20 T2: 含附加库引用的语句不进 plan cache——cache key 只含 SQL 文本，
    /// 不含 attach 身份；同文本语句在「有/无该别名」的会话间会互相污染。
    #[tokio::test]
    async fn plan_stage_with_attached_reference_skips_plan_cache() {
        let (db, _dir) =
            open_db_with_table("CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)").await;
        let attached_dir = tempdir().unwrap();
        let attached = Database::open(&attached_dir.path().join("attached.db"))
            .await
            .unwrap();
        let resp = attached
            .execute_sql("CREATE TABLE u (id INT PRIMARY KEY)")
            .await;
        assert!(
            !matches!(resp, Err(SqlError { .. })),
            "setup failed: {resp:?}"
        );

        let route = AttachRoute::new(HashMap::from([(
            "o".to_string(),
            std::sync::Arc::new(attached),
        )]));
        let select_sql = "SELECT * FROM o.u";
        let stmts = parse_stage(select_sql).await.unwrap();
        let stmt = stmts.first().unwrap();

        // 命中附加库：路由表非空 -> 跳过 cache 写
        let mut routed = RoutedTables::new();
        let plan = plan_stage_routed(&db, select_sql, stmt, Some(&route), &mut routed)
            .await
            .unwrap();
        assert_eq!(
            routed.len(),
            1,
            "the statement must route to the attached db"
        );
        assert_eq!(
            db.plan_cache_len(),
            0,
            "attached-ref plan must not be cached"
        );

        // 同一 SQL 文本在无注册表会话：按既有路径写 cache
        db.plan_cache.clear();
        let mut no_route = RoutedTables::new();
        let _plan = plan_stage_routed(&db, select_sql, stmt, None, &mut no_route).await;
        assert_eq!(
            db.plan_cache_len(),
            0,
            "unrouted statement fails at catalog lookup before caching"
        );
        let planned_table = match &plan {
            PhysicalPlan::Scan(node) => node.table_name.clone(),
            PhysicalPlan::DataScan(node) => node.table_name.clone(),
            other => panic!("unexpected plan shape: {other:?}"),
        };
        assert_eq!(
            planned_table, "o.u",
            "the routed table must be planned under its qualified flat name"
        );

        // 对照组：不含附加库引用的 SELECT 照常进 cache
        let plain_sql = "SELECT * FROM t";
        let stmts = parse_stage(plain_sql).await.unwrap();
        let stmt = stmts.first().unwrap();
        let mut plain = RoutedTables::new();
        plan_stage_routed(&db, plain_sql, stmt, Some(&route), &mut plain)
            .await
            .unwrap();
        assert!(plain.is_empty(), "main-db table must not route");
        assert_eq!(
            db.plan_cache_len(),
            1,
            "plain SELECT must still be cached in an attach session"
        );
    }

    // ---- 列类型装配：声明来源解析（MS31-T01 R-b） ----

    /// 限定符不可解析时的候选表匹配：**含该列的全部候选表声明类型一致**才取
    /// 该类型；类型不一致 → 冲突（保持未知），不取首个候选冒充声明来源。
    #[tokio::test]
    async fn type_slot_resolution_requires_candidate_agreement() {
        let (db, _dir) = open_db_with_table("CREATE TABLE t1 (k INTEGER)").await;
        let _ = db.execute_sql("CREATE TABLE t2 (k TEXT)").await;
        let _ = db.execute_sql("CREATE TABLE t3 (k INTEGER)").await;

        // 候选表同名列声明类型不一致 → 冲突。
        let conflicting = vec![TypeSlot::Table {
            table: "alias_x".to_string(),
            column: "k".to_string(),
            fallback: vec!["t1".to_string(), "t2".to_string()],
        }];
        let resolved = resolve_type_slots(&db, &RoutedTables::new(), conflicting).await;
        assert!(
            matches!(resolved.as_slice(), [ResolvedType::Conflicted]),
            "conflicting candidate types must not resolve to a declared type: {resolved:?}"
        );

        // 候选表同名列声明类型一致 → 取该类型。
        let agreeing = vec![TypeSlot::Table {
            table: "alias_x".to_string(),
            column: "k".to_string(),
            fallback: vec!["t1".to_string(), "t3".to_string()],
        }];
        let resolved = resolve_type_slots(&db, &RoutedTables::new(), agreeing).await;
        assert!(
            matches!(
                resolved.as_slice(),
                [ResolvedType::Declared(StorageColumnType::Int)]
            ),
            "agreeing candidate types must resolve to the declared type: {resolved:?}"
        );

        // 限定符可解析 → 直取该表声明类型（不走候选集）。
        let direct = vec![TypeSlot::Table {
            table: "t2".to_string(),
            column: "k".to_string(),
            fallback: vec!["t1".to_string()],
        }];
        let resolved = resolve_type_slots(&db, &RoutedTables::new(), direct).await;
        assert!(
            matches!(
                resolved.as_slice(),
                [ResolvedType::Declared(StorageColumnType::String(_))]
            ),
            "resolvable qualifier must resolve directly: {resolved:?}"
        );
    }

    /// 冲突槽保持未知且不参与结果行值推导——不以值形状冒充声明类型；
    /// 不可推导槽仍由值推导兜底。
    #[tokio::test]
    async fn conflicted_column_type_is_not_derived_from_values() {
        let rows = vec![vec![Value::Int(7)]];

        let conflicted = attach_column_metadata(
            SqlOutcome::Rows {
                columns: Vec::new(),
                rows: rows.clone(),
            },
            vec!["k".to_string()],
            vec![ResolvedType::Conflicted],
        );
        match conflicted {
            SqlOutcome::Rows { columns, .. } => assert_eq!(
                columns[0].column_type, None,
                "conflicted declaration source must stay unknown"
            ),
            other => panic!("expected Rows, got {other:?}"),
        }

        let unknown = attach_column_metadata(
            SqlOutcome::Rows {
                columns: Vec::new(),
                rows,
            },
            vec!["k".to_string()],
            vec![ResolvedType::Unknown],
        );
        match unknown {
            SqlOutcome::Rows { columns, .. } => assert_eq!(
                columns[0].column_type,
                Some(StorageColumnType::Int),
                "undeducible slot must fall back to value derivation"
            ),
            other => panic!("expected Rows, got {other:?}"),
        }
    }

    // ---- execute_stage ----

    #[tokio::test]
    async fn execute_stage_simple_query_plan_returns_rows() {
        let (db, _dir) =
            open_db_with_table("CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)").await;
        let _ = db
            .execute_sql("INSERT INTO t (id, name) VALUES (1, 'a')")
            .await;
        let stmts = parse_stage("SELECT * FROM t").await.unwrap();
        let stmt = stmts.first().unwrap();
        let plan = plan_stage(&db, "SELECT * FROM t", stmt).await.unwrap();

        // Drain cache to ensure execute_stage alone, not the orchestrator, is tested.
        db.plan_cache.clear();
        assert_eq!(db.plan_cache_len(), 0);

        let resp = execute_stage(&db, plan).await;
        match resp {
            Ok(SqlOutcome::Rows { rows, .. }) => assert_eq!(rows.len(), 1),
            other => panic!("Expected Rows, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn execute_stage_ddl_plan_clears_cache_on_success() {
        let (db, _dir) = open_db_with_table("CREATE TABLE t (id INT PRIMARY KEY)").await;
        // Prime the cache with a SELECT plan so we can observe clearing.
        let _ = db.execute_sql("SELECT * FROM t").await;
        assert!(
            db.plan_cache_len() > 0,
            "Cache should have an entry after SELECT"
        );

        // Build a DDL plan directly and route through execute_stage.
        let stmts = parse_stage("CREATE TABLE t2 (id INT PRIMARY KEY)")
            .await
            .unwrap();
        let stmt = stmts.first().unwrap();
        let plan = plan_stage(&db, "CREATE TABLE t2 (id INT PRIMARY KEY)", stmt)
            .await
            .unwrap();
        let resp = execute_stage(&db, plan).await;
        assert!(
            !matches!(resp, Err(SqlError { .. })),
            "DDL execution should succeed: {:?}",
            resp
        );
        assert_eq!(
            db.plan_cache_len(),
            0,
            "DDL execute_stage should clear the plan cache"
        );
    }

    // ---- multi-statement explicit rejection (MS10-T04 S6) ----

    /// S6：网络路径（`execute` → `execute_inner`）遇多语句必须显式报错，
    /// 不得静默截断执行第一条；拒绝发生在 plan_stage / cache put 之前
    /// （cache 长度为 0 证明无键污染、无执行）。
    #[tokio::test]
    async fn execute_sql_multi_statement_returns_error() {
        let (db, _dir) = open_db_with_table("CREATE TABLE t (id INT PRIMARY KEY)").await;
        let resp = db.execute_sql("SELECT 1; SELECT 2").await;
        match resp {
            Err(SqlError { message, .. }) => {
                assert!(
                    message.contains("single statement"),
                    "error must state the single-statement policy: {}",
                    message
                );
            }
            other => panic!("expected Response::Error, got {:?}", other),
        }
        assert_eq!(
            db.plan_cache_len(),
            0,
            "rejection must happen before plan_stage puts a cache entry"
        );
    }

    /// S6：显式事务路径遇多语句必须显式报错，且事务保持存活——
    /// 随后单语句 `execute_in_tx` 正常执行、commit 成功。
    #[tokio::test]
    async fn execute_in_tx_multi_statement_returns_error() {
        let (db, _dir) = open_db_with_table("CREATE TABLE t (id INT PRIMARY KEY)").await;
        let tx = db.begin().await.unwrap();
        let resp = db
            .execute_in_tx("INSERT INTO t VALUES (1); INSERT INTO t VALUES (2)", &tx)
            .await;
        match resp {
            Err(SqlError { message, .. }) => {
                assert!(
                    message.contains("single statement"),
                    "error must state the single-statement policy: {}",
                    message
                );
            }
            other => panic!("expected Response::Error, got {:?}", other),
        }

        // 事务未终结：单语句继续可用并成功提交
        let resp = db.execute_in_tx("INSERT INTO t VALUES (1)", &tx).await;
        assert!(
            !matches!(resp, Err(SqlError { .. })),
            "tx must remain usable after multi-statement rejection: {:?}",
            resp
        );
        db.commit(tx).await.unwrap();
    }

    // ---- write_row 执行循环错误映射（MS63 Review follow-up）----

    /// write_row 执行循环错误合同：仅 CHECK 违反分类 23514（裸文案，CALL
    /// 写面既有约定；SQL DML 臂为前缀 + 23514，`execute_executor` 同面）；
    /// QueryMemoryExceeded 保持 `executor_creation_error` 既有
    /// `Execution error: ` 前缀 + 53200；其余错误裸文案无分类。
    #[test]
    fn write_row_execution_error_preserves_existing_contract() {
        // CHECK 违反：裸文案 + 23514。
        let err = write_row_execution_error(StorageError::CheckViolation {
            table: "t".to_string(),
            constraint: "t_v_nonneg".to_string(),
            detail: "v = -1".to_string(),
        });
        assert_eq!(
            err.message,
            "CHECK constraint 't_v_nonneg' violated for table 't': v = -1",
            "CHECK 违反 SHALL 保持裸文案"
        );
        assert_eq!(err.sqlstate.as_deref(), Some("23514"), "CHECK 违反 SHALL 23514");

        // QueryMemoryExceeded：`Execution error: ` 前缀 + 53200（既有错误
        // 合同，`executor_creation_error` 同面；改前丢失前缀，本断言锁恢复面）。
        let err = write_row_execution_error(StorageError::QueryMemoryExceeded { limit: 100 });
        assert_eq!(
            err.message,
            "Execution error: query memory limit exceeded (limit 100 bytes)",
            "超限 SHALL 保持既有前缀"
        );
        assert_eq!(err.sqlstate.as_deref(), Some("53200"), "超限 SHALL 53200");

        // 其余错误：裸文案 + 无分类（`executor_creation_error` 既有面）。
        let err = write_row_execution_error(StorageError::TableNotFound("t".to_string()));
        assert_eq!(err.message, "table not found: t", "其余错误 SHALL 裸文案");
        assert_eq!(err.sqlstate, None, "其余错误 SHALL 无分类");
    }
}
