# Iteration 002 / Cycle 000: 系统表 `__tables`/`__columns` 可查询

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T6（change `tasks.md` Iteration 002）
- Inherited scope: MS61 Scope 与 Non-goals（`proposal.md`）；design D8（含本 Cycle 展开时的修正补记——见 design.md D8 修正注，DataScan 换臂事实与 planner 守卫）；Iteration 001 已落地的 AUTOINCREMENT 全链路（`CatalogRow.auto_increment` 字段在 `__tables` 行转换中消费）与 Iteration 000 拒绝面原样保持；既有错误通道词表与 SQLSTATE 映射保持。
- Excluded scope: 收尾全量回归（003）、非聚合 HAVING（004）、GENERATED 计算列（005）、非聚合 GROUP BY（006）；系统表写入、`__indexes` 等其余目录表、附加库限定系统名、`.schema`/`.tables` 元命令迁移、PG 协议面特殊化（Iteration 002 Non-goals）；窗口函数/键编码/CHECK/临时表实现（MS61 Non-goals）；无关代码清理。

**Objective**

`SELECT ... FROM __tables` 与 `SELECT ... FROM __columns` 经真实入口可查询：每目录表/视图行（含视图并集、同名去重）与每基表列行返回一行，外部列表示按 design D8（含本 Cycle 修正的 `auto_increment` 列增补）；读面组合（WHERE/ORDER BY/LIMIT/JOIN 用户表/派生表/CTAS/INSERT SELECT）可用；两次相同查询之间建表后第二次查询看到新表行（计划缓存命中或失效两路径都不冻结行集）；系统名恒解析为系统表（同名用户对象被保留名守卫阻断，不可能存在）；对系统名的写路径维持既有点名拒绝（CREATE 走保留名守卫、DML 走 TableNotFound，均在计划期，与现状逐字节同面）；`att.__tables` 限定名维持 42P01。

**Investigation Facts**

- Starting point: 分支 `changes/ms61-sql-declarations-and-system-tables`，HEAD `c47d5ed`，工作区干净。Iteration 001 Review Result `accepted`（`iterations/001-autoincrement/000-initial.md` Plan Review）：受影响回归批 17 目标 331 passed 0 failed、auto_increment_test 补跑 6/0、CLI 端到端 S11/S12/S14/S15/S27 全过（来源：该 Cycle Act Response 验证段，本会话 Plan Review 独立核对 diff 后沿用）。与本 Iteration 相关的现状：`SELECT * FROM __tables` 当前计划期 `Table '__tables' not found`（42P01）——proposal S18 标注的 RED 观察点（2026-11-29 本 Cycle Plan 以 `target/debug/rtsql :memory:` CLI 实测确认：建表后查询系统表报 42P01；ISS55/ISS56 探测同会话执行，与本 Iteration 无关）。构建/测试串行配方按 `.agents/runbooks/m19-batched-full-regression.md`。
- Current-State Evidence:
  - **目录数据源**：`TableManager::catalog()` 返回 `&Arc<Catalog>`（`src/storage/data/table_manager.rs:857`）；`Catalog::scan_tables()`（`src/storage/catalog.rs:325`，同名副本按最高 logical id 确定性去重）、`scan_views()`（:425，内部调 scan_tables 过滤 kind）、`scan_columns(table_name)`（:335，按名过滤声明序）。`CatalogRow`（:97）字段：`table_name`、`kind`（`CatalogKind::Table/View` :87）、`pk_column`、`columns`（列数即 `scan_columns` 结果长度）、`explicit_primary_key: bool`、`auto_increment: bool`（Iteration 001 新增）、`view_sql: Option<String>`（仅 View 非空）。`CatalogColumnRow`（:60 附近）字段：`table_name`、`column_index: u32`（声明序原样透传）、`column_name`、`column_type`（**page_format::ColumnType**，`String(u16)` 带长度载荷——注意与 planner/executor 侧无载荷 `ColumnType::String` 是两个枚举）、`not_null: bool`、`unique: bool`、`default_value: Option<crate::executor::Value>`（MS24 D1 声明 DEFAULT 字面量）。
  - **计划期接缝 1（虚拟注册）**：`src/pipeline.rs::register_table`（:4538）逐 `TableRef` 处理——附加库路由（两段名且首段命中别名）在前，随后 `get_table(&table_ref.flat)`（缺表 → `PlanFailure { message: "Table '{flat}' not found: …", sqlstate: 42P01 }`）。系统名拦截插在 flat `get_table` 之前；`table_ref.flat` 对限定名是 `"att.__tables"` 整体（不等于 `"__tables"`，附加限定名天然不命中——S22 零改动）。写目标豁免：`extract_all_table_names`（:4151）对 `Statement::Insert` 首个 ref 是写目标、其余为 SELECT 源；`Statement::Update`/`Statement::Delete` 的全部 ref 是写目标；`Statement::Query`/`Explain`/CTAS（`CreateTable { query }`）的全部 ref 是读源。拦截只对读源 ref 生效（写目标维持计划期 TableNotFound 逐字节不变）。虚拟注册电池（design D8）：`builder.register_table(key, columns, "")`（`PlanBuilder::register_table` 在 `src/parser/planner/mod.rs`，键小写归一；pk 传空串——`has_pk_equality`（query.rs）取 `primary_keys.get` 得 `""`，无 Identifier 等于空串 → 恒 false → 无 PK 等值索引路由）、`builder.set_table_column_types(key, types)`（外部列声明的 executor 侧 ColumnType）、`builder.set_table_not_null(key, 全 false)`。不注册 defaults/unique/secondary/explicit_primary_key → 无二级索引路由（`extract_secondary` 路由分支要求已注册二级索引）、无 `extract_pk_from_where_gated` IndexScan（要求已注册 pk）。
  - **计划期接缝 2（换臂守卫——D8 修正的关键事实）**：design D8 原文「系统表无 PK ⇒ 不会出现 IndexScan/DataScan 计划臂」**不成立**——`build_query` 的三处 Scan→DataScan 换臂均不以 PK 存在为前提：无 WHERE 的 M19 路由无条件换（`src/parser/planner/query.rs:2439` 附近 `// No WHERE clause — M19: route to DataScan (skip index layer)`），OR 形态换 `DataScan(predicate: None)` + Filter（:2396 附近），下推合格形态换 `DataScan(Some(predicate))`（:2419 附近）。裸 `SELECT * FROM __tables` 产出的是 **DataScan** 而非 Scan。修正：三处换臂对系统表名守卫（系统名不换，保持 Scan 基座 / `Filter(Scan)` 形状——谓词留在 FilterExecutor 求值（`src/executor/filter.rs:45` `predicate.evaluate(&values)` 对全列行通用），LIMIT 留在 Limit），执行器拦截保持单点（Scan 臂）。守卫位置与「has_pk_eq 非简单形态保 Filter(Scan)」既有臂同族，是该臂的既有形状复用。IndexScan（:2297）要求 `extract_pk_from_where_gated` 命中（需注册 pk）→ 系统表恒 None；二级索引路由（:2327/:2349）要求已注册二级索引 → 恒不命中；全仓 count(*) 无索引优化路径（grep 无）。守卫后系统名计划中出现的扫描族节点只有 `PhysicalPlan::Scan`。
  - **执行期接缝 3（Scan 臂拦截）**：`create_executor_from_plan` 的 `PhysicalPlan::Scan` 臂（`src/pipeline.rs:2985`）现调 `load_table_meta`（:2957 起，内部 `get_table` → 系统名 42P01）后构造 `ScanExecutor`。系统名拦截插在 `load_table_meta` 之前构造新 `SystemScanExecutor`（新文件 `src/executor/system_scan.rs`），经 `database.table_manager.catalog()` 在执行期取当前 catalog 行转 `Value` 行。`DataScan` 臂不需拦截（接缝 2 守卫后系统名不可达 DataScan）。
  - **类型名渲染单源**：`column_type_sql`（`src/cli/lifecycle.rs`，`create_table_sql` 内部，match page_format::ColumnType → INTEGER/TEXT/FLOAT/BOOLEAN/DATE/TIMESTAMP/DECIMAL(p,s)/BLOB）是 `rtsql schema`/`rtsql dump`/`.schema` 元命令三消费面的唯一类型名渲染。单源化：`src/storage/page_format/tuple.rs` 的 `ColumnType`（:52）新增 SQL 名函数，lifecycle 改转发——cli 输出逐字节不变。DEFAULT 字面量渲染在 executor 侧实现（镜像 `lifecycle.rs:584 sql_literal` 的语义：Null→NULL、Bool→TRUE/FALSE、数值原样、String→单引号+`''` 转义；Blob→`X'hex'`；Date/Timestamp→值文本单引号包裹），不依赖 cli 模块。
  - **plan cache 与 schema_version**：仅 `Statement::Query` 进 plan cache（`pipeline.rs:395`）；DDL 执行后 `bump_schema_version` → `plan_cache.clear()`（:410-412，同源单点）。系统行在执行期从 catalog 取——缓存命中（无 DDL 间隔）行集仍新鲜；建表在两次相同查询之间则缓存已清、计划重建（虚拟注册重跑）。S20 两路径均成立，无需新失效机制。
  - **写路径既有拒绝面（保持不动）**：`CREATE TABLE __tables` → 保留名守卫先于重名检查（`table_manager.rs:1091-1094`，`TABLES_SYSTEM_NAME`/`COLUMNS_SYSTEM_NAME` 常量在 `catalog.rs:36/38`）；`CREATE VIEW __tables` → `ddl_dml.rs:1938-1939` 守卫；INSERT/UPDATE/DELETE 目标 → 接缝 1 写目标豁免下维持计划期 TableNotFound（42P01，文案 `"Table '__tables' not found: …"`）。附加库限定名 `att.__tables`：有别名时路由附加库 `get_table("__tables")` → 42P01；无别名时 flat get_table → 42P01。
- Code and Critical Path: SELECT = parse → `plan_stage`（非 DDL 分支）→ `register_table`（系统名虚拟注册，读源 ref）→ `PlanBuilder::build_query`（基座 `PhysicalPlan::Scan`；WHERE/无 WHERE 换臂对系统名守卫）→ 计划缓存（Query 进；DDL clear）→ `create_executor_from_plan` Scan 臂 → 系统名拦截 → `SystemScanExecutor::next`（catalog `scan_tables`+`scan_views` 并集 / `scan_columns` → Value 行 → 内联投影）→ 上层 Filter/Sort/Limit/Join/Aggregate 走既有通道消费普通行。写目标（INSERT/UPDATE/DELETE 首位 ref）不经虚拟注册，计划期 TableNotFound 照旧。

**Implementation Guidance**

- 执行顺序：T6-a（类型名渲染单源，改前 GREEN 既有渲染面）→ T6-b（计划期接缝：虚拟注册 + 换臂守卫，计划级 RED 起步）→ T6-c（SystemScanExecutor + Scan 臂拦截 + 外部列表示 + 组合读面 + CLI 端到端）。T6-b GREEN（计划成功）时执行仍 42P01，是 T6-c 的 RED 现场。
- 系统名判定复用 `crate::storage::TABLES_SYSTEM_NAME`/`COLUMNS_SYSTEM_NAME` 常量（`catalog.rs:36/38`，storage/mod.rs 再导出），不引入第二处字面量。
- `__tables` 的 `column_count`：对每个 kind=table 行调 `scan_columns(table_name)` 取长度（catalog 是唯一事实源；目录页小，O(n²) 可接受，不做批量新接口）。视图行：`pk_column`/`column_count` 为 NULL（视图无列行——R11 口径的诚实表示），`explicit_primary_key`/`auto_increment` 为 false，`view_sql` 非空；基表行 `view_sql` 为 NULL。
- 两表列清单与顺序（全部小写、Value 形态）：`__tables(name TEXT, kind TEXT, pk_column TEXT, column_count INTEGER, explicit_primary_key BOOLEAN, auto_increment BOOLEAN, view_sql TEXT)`；`__columns(table_name TEXT, column_index INTEGER, column_name TEXT, column_type TEXT, not_null BOOLEAN, unique BOOLEAN, default_value TEXT)`。`auto_increment` 列是本 Cycle 对 D8 列清单的修正增补（001 落地后目录行新增的持久声明，外部表示隐藏它违背 MS61 声明可信方向——修正理由与备选见 design D8 修正注）。
- 执行器投影：`SystemScanExecutor` 产全列行，`ScanNode.projection` 的列索引裁剪内联应用（与 ScanExecutor `.with_projection` 同语义）；上层节点照旧消费。
- 单元内部形态（行构建 helper 拆分、扫描顺序）属非实质选择，留给 Act；可观察语义以下列 Task Definition 为准。

**Task Definitions**

### T6-a: 类型名渲染单源——page_format::ColumnType SQL 名函数（R11 支撑面）

- Requirement/Scenario: R11 支撑（`column_type` 与 `rtsql schema` 渲染一致——S19 判定依赖）；design D8 渲染单源化
- Depends on: None
- Targets: `src/storage/page_format/tuple.rs::ColumnType`（新增 `sql_name()` 或等价关联函数）、`src/cli/lifecycle.rs::column_type_sql`（改为转发）
- Current behavior: 类型名词表只存在于 `lifecycle.rs::column_type_sql`（cli 模块私有），executor 侧无通道
- Required behavior: `page_format::ColumnType` 新增唯一 SQL 名权威（八变体：INTEGER/TEXT/FLOAT/BOOLEAN/DATE/TIMESTAMP/`DECIMAL(p,s)`/BLOB——词表与现 `column_type_sql` 逐字一致）；`column_type_sql` 改为单行转发；`rtsql schema`/`dump`/`.schema` 三消费面输出逐字节不变
- Preserve: 三消费面既有输出逐字节不变（改前 GREEN 为见证）；函数签名不外泄 cli 依赖（存储层函数不引用 cli 项）
- Forbidden: 不改 `create_table_sql` 其余渲染逻辑；不动 `typed_datetime_literal`/`blob_sql_literal`/`sql_literal`
- First test: 重构分支——改前 GREEN：`cargo test --test schema_persistence_test --test cli_session_test --test cli_test -- --test-threads=1` 全绿（既有渲染面见证，3cce00b→c47d5ed 会话已真实运行过同目标，覆盖未变化可沿用，但本 task 改动前需当次 GREEN 确认）。新增单元断言落 `tuple.rs` 测试模块（八变体逐一断言 SQL 名），随实现引入（编译失败形态属 RED 现场，与 Iteration 001 偏差4 同规则）。命令：`cargo test --lib -- column_type_sql_name -- --test-threads=1`（命名可按文件内风格微调）
- GREEN condition: 新单元断言绿；上述三测试目标改后复跑全绿且逐字节不变
- Verification: 上述命令；失败含义：词表与既有文案不一致（某变体断言失败）→ 对照 `column_type_sql` 原文并返回 Plan
- Stop when: page_format 模块存在不允许新增纯函数的结构约束（调查事实之外）——返回 Plan

### T6-b: 计划期接缝——系统名虚拟注册与换臂守卫（R10/R11/R12 计划面）

- Requirement/Scenario: R10/R11（FROM 绑定可行）、R12（解析优先级：系统名恒走系统表；写目标维持既有拒绝）
- Depends on: None（与 T6-a 无代码依赖，先做 T6-a 仅为渲染面先行稳定）
- Targets: `src/pipeline.rs::register_table`（系统名拦截 + 写目标豁免）、`src/parser/planner/query.rs::build_query`（三处 Scan→DataScan 换臂的系统名守卫）
- Current behavior: `__tables`/`__columns` 走 flat `get_table` → 计划期 TableNotFound（42P01）；无 WHERE/带 WHERE 的系统表查询（若可达）会换 DataScan 臂
- Required behavior: 读源 ref 命中 `TABLES_SYSTEM_NAME`/`COLUMNS_SYSTEM_NAME` 时跳过 flat `get_table`，改为虚拟注册（`register_table(key, 外部列名清单, "")` + `set_table_column_types` + `set_table_not_null(全 false)`；不注册 defaults/unique/secondary/explicit pk）后 continue；写目标 ref（INSERT 首位、UPDATE/DELETE 全部）不拦截，维持计划期 TableNotFound 逐字节不变。`build_query` 三处换臂对系统名守卫：系统表基座不换 DataScan——无 WHERE 保持 Scan、OR/下推形态保持 `Filter(Scan)`（谓词在 Filter 求值），与「has_pk_eq 非简单形态」既有保形臂同形状。守卫后系统名计划中扫描族节点只有 `PhysicalPlan::Scan`
- Preserve: 非系统名的全部注册/换臂行为逐字节不变（含附加库路由先于拦截的顺序、视图豁免臂、写目标 TableNotFound 文案与 42P01、`CREATE TABLE/VIEW __tables` 保留名守卫）；`has_pk_equality` 对空串 pk 的既有语义不变（系统表无 PK 等值路由是**未注册 pk** 的结果，非新分支）；EXPLAIN 对普通表输出不变
- Forbidden: 不新增 PhysicalPlan 变体；不改 `extract_all_table_names`；不给系统表注册 pk/unique/defaults/二级索引；不动保留名守卫
- First test: 新建 `tests/system_table_test.rs`，`system_tables_plan_as_virtual_scan`（`SELECT * FROM __tables` 经 `PlanBuilder` 构建计划成功且计划树中含 `PhysicalPlan::Scan`（table_name=`__tables`）、不含 DataScan/IndexScan 族节点；`SELECT * FROM __columns WHERE table_name='t'` 计划成功且形状为 `Filter(Scan)`——两形态先运行观察 RED：当前报 `Table '__tables' not found` 计划失败）。同文件 `write_targets_keep_plan_time_rejection`（`INSERT INTO __tables VALUES (…)` 计划期 TableNotFound；`UPDATE __tables …`/`DELETE FROM __tables` 同面；`CREATE TABLE __tables(x INT)` 保留名拒绝——先运行观察 RED：INSERT 当前同样计划期 TableNotFound 但经的是 get_table 缺表臂而非豁免臂，本用例在 T6-b 后锁定豁免不改变其可观察面）。命令：`cargo test --test system_table_test -- --test-threads=1`
- GREEN condition: 新用例绿；`tests/planner_test.rs`、`tests/pipeline` 相关既有计划级目标零回归（一批：`--test planner_test --test keyless_eq_routing_test --test secondary_index_test --test executor_test -- --test-threads=1`）
- Verification: 上述命令；失败含义：换臂位置或守卫条件与调查事实不符（计划树断言失败）→ 打印计划树 `{:?}` 核对换臂点并返回 Plan
- Stop when: 换臂不止三处（grep 发现调查事实之外的 DataScan/IndexScan 构造点可达系统名）或写目标豁免判定需要语句级角色信息而 `extract_all_table_names` 产物不可判别——返回 Plan

### T6-c: SystemScanExecutor、外部列表示与组合读面（R10/R11/R12 全部）

- Requirement/Scenario: R10（S18/S20/S22）、R11（S19）、R12（S21 写路径面复核）；design D8 外部列表示（含 `auto_increment` 列增补）
- Depends on: T6-a（渲染单源在位）、T6-b（计划可达）
- Targets: `src/executor/system_scan.rs`（新建 `SystemScanExecutor`：catalog 行 → Value 行 + 内联投影 + DEFAULT 字面量渲染）、`src/pipeline.rs::create_executor_from_plan` 的 `PhysicalPlan::Scan` 臂（系统名拦截，置于 `load_table_meta` 之前）、`src/executor/mod.rs`（模块登记）
- Current behavior: 系统名计划若被执行（T6-b 后）在 `load_table_meta` 处 42P01；无系统行通道
- Required behavior: Scan 臂命中系统名 → `SystemScanExecutor`：`__tables` 行 = `scan_tables()` + `scan_views()` 并集（基表/视图同名去重沿用 scan_tables 既有逻辑——视图行经 scan_views 过滤，两者按 table_name 去重、基表优先于视图，与 `rtsql schema` 列表语义一致），列值映射：`name=table_name`、`kind`（CatalogKind 映射 `table`/`view`）、`pk_column`（基表=pk_column、视图=NULL）、`column_count`（基表=`scan_columns` 长度、视图=NULL）、`explicit_primary_key`、`auto_increment`、`view_sql`（视图=Some 文本、基表=NULL）；`__columns` 行 = 对每个基表 `scan_columns` 展开声明序，`column_type` 经 T6-a 单源渲染、`default_value` 经 executor 侧字面量渲染（无 DEFAULT 为 NULL）。行集在执行期取当前 catalog（S20 新鲜度）；投影内联应用。错误路径：执行期 catalog 读失败按既有 StorageError 漏斗
- Preserve: 普通表 Scan 臂行为逐字节不变（拦截以系统名精确匹配为门，非系统名不进新分支）；`rtsql schema`/`.schema` 不迁移（Non-goal）；写路径拒绝面维持 T6-b 锁定的计划期 TableNotFound；两表只读
- Forbidden: 不物化系统表为真实目录行；不给系统表开写通道；不动 `scan_tables`/`scan_columns`/`scan_views` 签名；不改 `bump_schema_version` 失效机制
- First test: `tests/system_table_test.rs` 新增——`select_from_system_tables_lists_catalog_rows`（S18：库含 1 基表 + 1 视图 → `SELECT name, kind FROM __tables ORDER BY name` 两行 kind=`table`/`view`；空库 `SELECT COUNT(*) FROM __tables` = 0；含自增表断言 `auto_increment`=true 行——先运行观察 RED：当前执行期 42P01）；`select_from_columns_lists_declared_columns`（S19：基表 `t(a INT, b TEXT)` → `SELECT table_name, column_index, column_name, column_type FROM __columns WHERE table_name='t' ORDER BY column_index` 两行、类型名 INTEGER/TEXT 与 `rtsql schema` 渲染一致；含 DEFAULT 'x' 列断言 `default_value`='x' 字面量文本、无 DEFAULT 为 NULL）；`system_names_resolve_to_system_tables_and_stay_read_only`（S21/S22：SELECT 恒走系统表；`INSERT INTO __tables` 计划期 TableNotFound 保持；`att.__tables` 42P01）；`read_combinations_and_freshness`（S20：WHERE/ORDER BY/LIMIT/JOIN 用户表/派生表/CTAS/INSERT SELECT 七形态 + 两次相同 SELECT 之间建表 → 第二次看到新表行）。先运行观察 RED。命令：`cargo test --test system_table_test -- --test-threads=1`
- GREEN condition: 新用例绿；受影响回归批一批 `--test system_table_test --test planner_test --test executor_test --test e2e_test --test cli_session_test --test schema_persistence_test --test upsert_test --test auto_increment_test --test aggregate_extension_test -- --test-threads=1` 全 0 failed
- Verification: 上述命令 + one-shot CLI 端到端（见 Cycle Verification 的 S18–S22 行）；失败含义：行集列值或去重语义与 catalog 事实不符 → 对照 `rtsql schema` 输出核对行转换并返回 Plan
- Stop when: catalog 行字段不足以承载外部列表示某列（调查事实之外，如视图缺 pk/columns 事实源）——返回 Plan

**Invariants**

- 系统行 = 执行期当前 catalog 状态（非快照、非物化）；两表只读；写路径计划期拒绝面与现状逐字节同文案同 SQLSTATE。
- 系统名解析优先级：读源恒走系统表；同名用户对象被保留名守卫阻断不可能存在，拦截不遮蔽任何可达对象。
- 普通表计划/执行行为逐字节不变；非系统名的换臂、注册、缓存行为零变化。
- 类型名词表单源（T6-a 后唯一权威在 page_format），cli 转发零漂移。
- 测试串行执行（`--test-threads=1`），不引入判定层或身份证明机制。
- 发现新的实质缺陷不就地修复：登记候选写入 Act Response（Experience Candidates），按 goal G2 路径处置。

**Acceptance**

- A1（R10/S18）：`__tables` 每目录表/视图行返回一行：kind=`table`/`view`；空库 COUNT=0；自增表 `auto_increment`=true（T6-c）。
- A2（R11/S19）：`__columns` 每基表列行声明序返回；类型名与 `rtsql schema` 渲染一致；DEFAULT 字面量文本与无 DEFAULT NULL（T6-c）。
- A3（R12/S21）：SELECT 恒走系统表；INSERT/UPDATE/DELETE 目标计划期 TableNotFound（42P01，文案不变）；CREATE TABLE/VIEW 保留名拒绝保持（T6-b/T6-c）。
- A4（R10/S20）：WHERE/ORDER BY/LIMIT/JOIN 用户表/派生表/CTAS/INSERT SELECT 七形态组合可用；建表后第二次相同查询看到新表行（T6-c）。
- A5（R10/S22）：`att.__tables` 维持 42P01 点名（T6-c）。
- A6（回归）：Iteration 002 验证边界内全部目标 0 failed（T6-a/T6-b/T6-c 各自命令 + 受影响回归批）。
- 映射：A1→`select_from_system_tables_lists_catalog_rows`；A2→`select_from_columns_lists_declared_columns`；A3→`write_targets_keep_plan_time_rejection` + `system_names_resolve_to_system_tables_and_stay_read_only`；A4→`read_combinations_and_freshness`；A5→同 A3 用例的 S22 断言；A6→全部。

**Verification**

- 逐 scenario 最简直接判定（自动命令，串行）：
  - S18/S19/S20/S21/S22 → `cargo test --test system_table_test -- --test-threads=1`。
  - T6-a 渲染单源 → `cargo test --lib -- column_type_sql_name -- --test-threads=1` + `cargo test --test schema_persistence_test --test cli_session_test --test cli_test -- --test-threads=1`（改前 GREEN 与改后复跑）。
  - 受影响回归批（一批一次调用）：T6-c GREEN 条目所列 8 目标。
  - CLI 端到端（真实入口，完成判据一部分；`cargo build --bin rtsql` 后 `target/debug/rtsql`，断言退出码与输出文本）：S18——临时目录文件库：进程 1 建基表 + 建视图退出，进程 2 `SELECT name, kind FROM __tables ORDER BY name` 输出两行 `table`/`view`、退出 0；S19——`SELECT table_name, column_index, column_name, column_type FROM __columns WHERE table_name='t' ORDER BY column_index` 输出声明序两行且类型名与 `rtsql schema <db>` 输出中的类型词一致（同会话对照）；S20——`SELECT name FROM __tables` 与建表交错两次执行第二次多一行；INSERT SELECT 消费（`CREATE TABLE cp AS SELECT * FROM __tables` 或 `INSERT INTO t2 SELECT name FROM __tables`）退出 0。
  - 通过依据：每批 cargo 退出码 0 且 `test result:` 摘要 failed 计数为 0；CLI 各调用退出码与文本符合上列断言；输出长时只保留能判断结果的行。
- 沿用规则：Iteration 001 的回归结论不沿用入本批（本 Iteration 修改 pipeline 注册面与 Scan 执行臂，受影响面重跑是计划内回归）；S18 的 42P01 RED 现场已由本 Cycle Plan 于 `c47d5ed` CLI 实测（Starting point 注记），Act 首跑按计划复核。

**Gate 2 Readiness**

Gate 2 全部 PASS（2026-11-29）：Step 5 审查 11 项逐项通过（无 TBD/TODO；无未批准裁剪——`__tables.auto_increment` 列增补是 D8 修正注记录的方案决定，理由与备选已写入 design；`column_count` 逐表 scan_columns 的成本备注属性能注记非功能 TBD；tasks.md Map 与 design D8 修正注一致；Current-State Evidence 出自本轮 Plan 独立读码（HEAD `c47d5ed`）与当次 CLI 实测（S18 RED 现场），行号逐一核对；三个执行依据完整含 Targets/行为/Preserve/Forbidden/First test/GREEN/Stop when；调用者、影响面与测试入口已定位（register_table 逐 ref 循环、三处换臂坐标、Scan 臂 load_table_meta 前位置、plan cache 失效单点、写目标豁免判别、双 ColumnType 枚举区分）；无无关范围；Iteration Map 覆盖完整、平衡审计增补 005/006 后复核不受影响、收尾分级沿用 Iteration 002 验证边界（默认档 + CLI 端到端入完成判据）；Act 只读公共规则与本文件即可建立先行测试；非实质未知项全部留在 Risks and Notes；验证直接判定且无身份机制/判定层）；RTM 无 Missing、无 Simplified（R10/R11/R12 映射不变，First test 命名落本文件）；设计闭合（三接缝位置、守卫条件、列清单、NULL 语义、去重语义均已定）；Persisted Evidence none。计划批准依据：goal 派发授权声明（Gate 2 检查点按注入范围视为批准，检查标准未降低）。无 BLOCKED、无 SKIPPED。

**Risks and Notes**

- D8 原文「系统表无 PK ⇒ 不会出现 IndexScan/DataScan 计划臂」的事实错误已在本 Cycle 修正（三处换臂守卫 + design 修正注）；守卫遗漏面由 T6-b First test 的计划树断言锁定（断言计划中无 DataScan/IndexScan 族节点）。
- 视图行 `pk_column`/`column_count` 取 NULL 是本 Cycle 记录的表示决定（非 0、非空串）：视图无列行（R11），NULL 诚实于「不存在声明」；若 Act 发现消费面有非 NULL 假设（JOIN 组合等），属非实质表示微调，可留 Act 并在 Response 记录。
- `AS (expr)` 简写等 GENERATED 面行为与本 Iteration 无交互（005 处理）；系统表查询不触发任何 GENERATED/自增分配路径。
- 大目录下 `__tables` 的 `column_count` 逐表扫描是 O(表数×目录页) 的 v1 成本；目录页容量有限（页容量预检在建表路径），可接受，不在本 change 优化。
- 本 Iteration 无 `required` Persisted Evidence（Mode: none）：命令、结果与符号写入 Act Response 即可。
- Experience Candidates 记录发现的实质缺陷候选（G2 路径）；普通测试失败与 Minor finding 不登记。

## Act Response

- Status: reported

### 实际改动

**T6-a 类型名渲染单源**

- `src/storage/page_format/tuple.rs`：`ColumnType` 新增 `impl` 块与 `pub fn sql_name(&self) -> String`——八变体词表（INTEGER/TEXT/FLOAT/BOOLEAN/DATE/TIMESTAMP/`DECIMAL(p,s)`/BLOB）逐字取自原 `column_type_sql`，无 cli 依赖；测试模块新增 `column_type_sql_name_matches_legacy_cli_word_table`（八变体逐一断言）。
- `src/cli/lifecycle.rs`：`column_type_sql` 改为单行转发 `column_type.sql_name()`（函数与 doc 保留，`create_table_sql` 其余渲染、`typed_datetime_literal`/`blob_sql_literal`/`sql_literal` 未动）。

**T6-b 计划期接缝**

- `src/pipeline.rs::register_table`：`extract_all_table_names` 产物循环改 `enumerate`；语句级写目标豁免计数（`Statement::Insert` → 1 个写目标 ref、`Update`/`Delete` → 全部、其余 → 0）；拦截条件 `ref_pos >= write_target_refs && (flat == TABLES_SYSTEM_NAME || flat == COLUMNS_SYSTEM_NAME)`，置于附加库路由分支**之后**、flat `get_table` 之前——限定名 flat 串含点天然不命中，附加路由顺序保持。命中即 `register_system_catalog` 后 `continue`。
- `src/pipeline.rs::register_system_catalog`（新私有函数）：虚拟注册电池——`builder.register_table(name, 外部列名清单, "")`（pk 空串）、`set_table_column_types`（page_format::ColumnType：TEXT → `String(255)` 代码库默认载荷）、`set_table_not_null(全 false)`；不注册 defaults/unique/secondary/explicit pk。两清单列序与 Plan Context 一致（`__tables` 7 列含 `auto_increment`、`__columns` 7 列）。
- `src/parser/planner/query.rs`：新增 `is_system_catalog_name`（复用 `crate::storage::TABLES_SYSTEM_NAME`/`COLUMNS_SYSTEM_NAME` 常量，无第二处字面量）；三处 Scan→DataScan 换臂加模式守卫——无 WHERE M19 臂与 OR 臂、下推臂的 `PhysicalPlan::Scan(scan_node) if !is_system_catalog_name(...)` 模式，系统名分别落入 `other => other`（保持 Scan，外层 Filter 原样包裹）与 `other => Filter(other)`（Filter(Scan)）。
- **守卫臂投影接管**（T6-c GREEN 首轮发现的实现遗漏，见偏差 2）：无 WHERE 臂新增互补守卫臂 `Scan(mut scan_node) if is_system_catalog_name(...)` → `scan_node.projection = proj_or_empty.clone()` 保持 Scan 返回——接管 DataScan 换臂本会携带的 SELECT 列表裁剪；ORDER BY 存在时 `proj_or_empty` 为空、Sort 照旧持有裁剪，与换臂路径同语义。OR/下推两形态无需同改（FilterNode 自带 `projection: proj_or_empty`，Filter 求值后裁剪）。

**T6-c 执行器与拦截**

- `src/executor/system_scan.rs`（新建）：`SystemScanExecutor { rows: IntoIter<Vec<Value>>, projection }`；`scan(catalog, table_name)` 构造期一次性物化行集（`next` 无 IO）；`with_projection` 与 ScanExecutor 同语义内联裁剪；`Executor` 实现逐行产出 `ExecResult::Row`。行构建：`tables_rows`——`scan_tables()` 基表行（`column_count` 逐表 `scan_columns().len()`）+ `scan_views()` 视图行（pk_column/column_count NULL、view_sql 非空），`HashSet` 表达「基表优先于视图」防御性去重；`columns_rows`——每基表 `scan_columns` 声明序展开，`column_type` 经 T6-a `sql_name()`，`default_value` 经 `default_literal_text`（镜像 `sql_literal` 语义：NULL/TRUE/FALSE/数值原样/String 单引号+`''` 转义/Blob `X'hex'`/日期族 DA5 文本单引号包裹，复用 `unpack_decimal`/`format_decimal`/`format_blob_hex`/`format_date`/`format_timestamp` pub(crate) 助手，不依赖 cli 模块）。
- `src/executor/mod.rs`：`mod system_scan;` + `pub use system_scan::SystemScanExecutor;`。
- `src/pipeline.rs::create_executor_from_plan` 的 `PhysicalPlan::Scan` 臂：`load_table_meta` 之前插系统名精确匹配拦截——命中即 `database.table_manager.catalog().clone()` → `SystemScanExecutor::scan(...).with_projection(node.projection)`，提前返回；非系统名逐字节走既有通道（routed/snapshot/ScanExecutor 装配未动）。DataScan 臂不拦截（T6-b 守卫后系统名不可达）。

**测试**

- 新建 `tests/system_table_test.rs`（6 用例）：`system_tables_plan_as_virtual_scan`（计划树断言：`Scan("__tables")` 基座 / `Filter(Scan("__columns"))`，Debug 树无 DataScan/IndexScan 族）、`write_targets_keep_plan_time_rejection`（INSERT/UPDATE/DELETE 计划期 42P01 同文案 + CREATE TABLE 保留名拒绝）、`select_from_system_tables_lists_catalog_rows`（S18：空库 COUNT=0、表+视图两行 kind、视图行 NULL 语义、自增表 true）、`select_from_columns_lists_declared_columns`（S19：声明序 INTEGER/TEXT、DEFAULT `'x'` 字面量文本/无 DEFAULT NULL）、`system_names_resolve_to_system_tables_and_stay_read_only`（S21/S22：SELECT 恒走系统表、INSERT 42P01、`att.__tables` 42P01、CREATE VIEW 保留名拒绝）、`read_combinations_and_freshness`（S20：WHERE/ORDER BY/LIMIT/JOIN 用户表/派生表/CTAS/INSERT SELECT 七形态 + 同文本查询缓存命中一致 + 建表后重建计划看到新表行）。

**F1 修复（Review Follow-up Decision，当前 Cycle 修复，2026-11-29）**

- `src/pipeline.rs::register_table`：`write_target_refs` 分类把 `Statement::CreateIndex`、`Statement::AlterTable`、`Statement::Truncate` 并入 `usize::MAX` 臂（与 Update/Delete 同臂——`extract_all_table_names` 三臂产物各为 `vec![单写目标 ref]`、无读源），注释同步扩充。豁免后三形态 ref 落入既有 flat `get_table` 缺表臂（本 change 之前即存在的 `Err(e)` 分支，本次未触碰）→ 计划期 `Table '__tables' not found: …`（42P01），拒绝点恢复计划期、与 master 现状同臂同文案同 SQLSTATE。`extract_all_table_names` 未触碰（Forbidden 保持）。
- `tests/system_table_test.rs::write_targets_keep_plan_time_rejection`：写目标循环增补三形态断言（`ALTER TABLE __tables ADD COLUMN x INT` / `TRUNCATE __tables` / `CREATE INDEX idx1 ON __tables(name)`），经 `plan_stage` 断言 `Err` + sqlstate 42P01 + message 前缀 `Table '__tables' not found`，与既有 INSERT/UPDATE/DELETE 断言同形；doc 注释同步记录 F1 修复。该用例当前形态为六写目标形态 + CREATE TABLE 保留名拒绝。

### 与计划的偏差

1. **（First test 驱动通道等价调整，非实质）**：T6-b First test 写「经 `PlanBuilder` 构建计划」；虚拟注册实际落在 pipeline 级 `register_table`（`PlanBuilder` 单独不经过该接缝），测试改经公开面 `rtsql::pipeline::plan_stage(&db, sql, &stmt)` 驱动后断言同一计划树。观察面等价（计划形状 + 表名 + 无 DataScan/IndexScan）。
2. **（实现缺陷，先行测试抓到后当轮修复，非实质）无 WHERE 守卫臂丢投影裁剪**：初版三处守卫只做「不换臂」，守卫保持的 Scan 未接管 `proj_or_empty`——`SELECT name, kind FROM __tables`（无 WHERE 无 ORDER）全列 7 列行逃逸（`system_names_resolve...` 与 `read_combinations...` 首轮 RED 暴露）。修正见上「守卫臂投影接管」。Task Definition 预期 `ScanNode.projection` 承载裁剪（T6-c Implementation Guidance「投影内联应用」），属实现遗漏非设计缺口。
3. **（调查事实措辞修正，非实质）`set_table_column_types` 参数类型**：Plan Context 注「executor 侧 ColumnType」；实际签名为 `page_format::ColumnType`（`planner/mod.rs:411` 从 `storage::page_format` 导入）。TEXT 载荷按代码库默认 255（`ColumnDef::to_schema_column` 同值）；该通道全部消费点按变体匹配忽略载荷，行为面无差。
4. **（First test 断言两处按既有契约修正）**：DEFAULT 字面量断言初版写裸值 `x`，按 Implementation Guidance 的渲染语义（String→单引号包裹）修正为 `'x'`；CTAS 断言初版期待 `AffectedRows(0)`，实际 CTAS 收口返回物化行数（`pipeline.rs` CTAS 臂 `Ok(SqlOutcome::AffectedRows(count))` 既有契约），修正为 1（物化时目录仅 t 一表）。两处均为测试作者笔误，产品行为与执行依据一致。
5. **（RED 观察面拆分，符合计划括注）**：`write_targets_keep_plan_time_rejection` 在 T6-b 实现前已绿（写目标 TableNotFound 经 get_table 缺表臂，可观察面与豁免臂相同）——本用例是保形锁定，RED 仅出现在 `system_tables_plan_as_virtual_scan`（`PlanFailure { message: "Table '__tables' not found: table not found: __tables", sqlstate: "42P01" }`），与 First test 预注一致。
6. **（执行环境）行号漂移**：Plan Context 行号基于 `c47d5ed`，实现按符号定位（换臂三处以 `DataScan(` 构造 grep 复核恰三处、Scan 臂与 `load_table_meta` 按符号定位）；非实质。

### 自检发现（Gate 3）

- 已修复：偏差 2（守卫臂投影）、新文件 `use async_trait::async_trait` 未使用警告（属性用全限定路径，删除 import 后 `cargo build --bin rtsql` 无新警告）。
- 遗留 Minor（只记录不处置，均在范围外或属既有语义）：①语句级 CTE 同名遮蔽——`WITH __tables AS (SELECT 1 AS x) SELECT * FROM __tables` 实测返回 CTE 行（exit 0）：MS25 语句作用域 CTE 对一切名字统一先于目录解析，CTE ref 不进 `register_table`；Task Definition 未含该形态，改动将触碰既有 MS25 语义，超本 Cycle 范围。②`__tables.pk_column` 对基表按 catalog 原值透传（无显式 PK 的表为隐式首列名，目录事实如此），与「外部表示诚实于 catalog」一致，无消费面缺口。
- Preserve 逐项核对：非系统名注册/换臂/执行零变化（拦截以精确相等为门；附加库路由先于拦截的顺序、视图豁免臂、写目标 TableNotFound 文案与 42P01、CREATE TABLE/VIEW 保留名守卫、`has_pk_equality` 空串语义、EXPLAIN 普通表输出全部未动——planner/keyless/secondary/executor 四目标 0 failed 见证）；未新增 PhysicalPlan 变体；未改 `extract_all_table_names`；未给系统表注册 pk/unique/defaults/二级索引；`scan_tables`/`scan_columns`/`scan_views` 签名未动；`bump_schema_version` 失效机制未动；无身份证明机制、无判定层；`rtsql schema`/`.schema` 未迁移（Non-goal 保持）。
- F1 修复 Gate 3（2026-11-29）：完整 diff（两文件）仅含 Follow-up Decision 修复面——`write_target_refs` 三臂并入 `usize::MAX` + 注释、测试三断言 + doc 注释；`extract_all_table_names` 与拦截条件 `ref_pos >= write_target_refs` 未触碰；无计划外修改、无新警告；Stop-when 两条件均不触发（豁免扩展未触碰 `extract_all_table_names`；三臂产物各为单写目标 ref、无读源）。

### 验证命令与实际结果（全部真实运行，串行）

1. **T6-a 改前 GREEN**：`cargo test --test schema_persistence_test --test cli_session_test --test cli_test -- --test-threads=1` → cli_test **162 passed 0 failed**（2 ignored）、schema_persistence_test **8 passed 0 failed**；cli_session_test 摘要被 tail 截断未捕获，单独补跑 `cargo test --test cli_session_test -- --test-threads=1` → **46 passed 0 failed**（三目标当次全绿见证）。
2. **T6-a GREEN**：`cargo test --lib -- column_type_sql_name -- --test-threads=1` → **1 passed 0 failed**（560 filtered）；三目标改后复跑 → **46/0、162/0（2 ignored）、8/0**，与改前计数一致（输出逐字节由用例自身断言）。
3. **T6-b RED**：`cargo test --test system_table_test -- --test-threads=1` → `system_tables_plan_as_virtual_scan` FAILED（上引 42P01 PlanFailure）；`write_targets_keep_plan_time_rejection` ok（保形面）。
4. **T6-b GREEN**：同命令 → **2 passed 0 failed**；计划回归批 `cargo test --test planner_test --test keyless_eq_routing_test --test secondary_index_test --test executor_test -- --test-threads=1` → **112/0、14/0、27/0、39/0**。
5. **T6-c RED**：同命令（新增 4 用例后）→ 4 FAILED（`SELECT name FROM __tables WHERE ...`: unexpected error `table not found: __tables`；`__columns` 同面）——计划成功、执行臂无通道的计划内 RED 现场。
6. **T6-c GREEN**：实现后首轮 3 passed 3 FAILED（偏差 2 与偏差 4 暴露）；修复后 `cargo test --test system_table_test -- --test-threads=1` → **6 passed 0 failed**。
7. **受影响回归批（一批一次调用）**：`cargo test --test system_table_test --test planner_test --test executor_test --test e2e_test --test cli_session_test --test schema_persistence_test --test upsert_test --test auto_increment_test --test aggregate_extension_test -- --test-threads=1` → **317 passed 0 failed**（system_table 6、planner 112、executor 39、e2e 27、cli_session 46、schema_persistence 8、upsert 33、auto_increment 6、aggregate_extension 40）。
8. **CLI 端到端（真实入口，`cargo build --bin rtsql` 产物，临时目录文件库 `/tmp/ms61_e2e/app.db`，跨进程）**：
   - S18：进程 1 `rtsql new` + `CREATE TABLE t (a INT, b TEXT DEFAULT 'hi')` + `CREATE VIEW v AS SELECT a FROM t`（各 exit 0）→ 进程 2 `SELECT name, kind FROM __tables ORDER BY name` → `{"rows":[["t","table"],["v","view"]]}` exit 0。
   - S19：`SELECT table_name, column_index, column_name, column_type FROM __columns WHERE table_name='t' ORDER BY column_index` → `[["t",0,"a","INTEGER"],["t",1,"b","TEXT"]]` exit 0；同会话 `rtsql schema` 输出 `"a" INTEGER` / `"b" TEXT`——类型词逐字一致。
   - S20：`SELECT name FROM __tables` 首跑 2 行（t,v）exit 0 → `CREATE TABLE fresh` exit 0 → 同文本查询第二跑 3 行（t,fresh,v）exit 0（第二次多一行）；`CREATE TABLE t2 (n TEXT)` + `INSERT INTO t2 SELECT name FROM __tables` → affected 4 exit 0；`SELECT COUNT(*) FROM t2` → 4。
   - Minor 观察取证：`WITH __tables AS (SELECT 1 AS x) SELECT * FROM __tables` → 返回 CTE 行（自检遗留 Minor ①的现场）。
9. **F1 修复 RED**（增补三断言后、产品代码未动时）：`cargo test --test system_table_test -- --test-threads=1` → `write_targets_keep_plan_time_rejection` FAILED——`ALTER TABLE on __tables must stay plan-time TableNotFound`（5 passed 1 failed）。循环首停：ALTER 臂 `plan_stage` 返回 `Ok(plan)`，断言在 `Ok(_) => panic!` 臂触发，即 Follow-up Decision 预注的虚拟注册漏网形态；TRUNCATE/CREATE INDEX 的同一 `Ok(plan)` 漏网状态由 Plan Review F1 定向审计沿用（c4ff6b1 二进制 CLI 实测三形态均执行期错误即计划成功，该代码状态至此未变化）。
10. **F1 修复 GREEN**（实施 `usize::MAX` 三臂后）：同命令 → **6 passed 0 failed**（三新断言经 `Err` + 42P01 + 前缀断言通过；既有 INSERT/UPDATE/DELETE 断言与其余五用例零回归）。
11. **F1 修复受影响回归批（同批 9 目标，一批一次调用）**：`cargo test --test system_table_test --test planner_test --test executor_test --test e2e_test --test cli_session_test --test schema_persistence_test --test upsert_test --test auto_increment_test --test aggregate_extension_test -- --test-threads=1` → 9/9 摘要行 `test result: ok.`、合计 **317 passed 0 failed**（system_table 6、planner 112、executor 39、e2e 27、cli_session 46、schema_persistence 8、upsert 33、auto_increment 6、aggregate_extension 40，与原实施批计数一致）；`cargo build --bin rtsql` → 无新警告（仅环境性 `~/.cargo/config` 弃用提示，先于本 change 存在）。
12. **master 基线一致性核对（读取 Review 记录，不重跑 master）**：修复后三形态与 master 的计划期拒绝同臂同文案同 SQLSTATE——两者都落入 `register_table` 既有 flat `get_table` 缺表 `Err(e)` 臂（本 change 之前即存在的代码，F1 diff 未触碰），message 构造 `format!("Table '{}' not found: {}", flat, e)` 与 `PlanError::TableNotFound(flat).sqlstate()`=42P01 均为既有映射；Plan Review F1 定向审计记录的 master 基线（三形态计划期 `Table '__tables' not found`，42P01）与之逐项一致。
13. **沿用注记（F1 修复后）**：原实施验证结论中覆盖未变化部分直接沿用——CLI 端到端 S18/S19/S20（F1 diff 仅 `write_target_refs` 分类与测试断言，读路径、执行器、渲染面零改动）；T6-a 改前 GREEN 与改后复跑、T6-b/T6-c RED/GREEN 序列、计划回归批 112/14/27/39 不受影响。

### Acceptance 对照

- A1（S18）✓ `select_from_system_tables_lists_catalog_rows` + CLI S18 两行 table/view、空库 COUNT=0、自增行 true。
- A2（S19）✓ `select_from_columns_lists_declared_columns` + CLI S19 声明序两行、类型名与 `rtsql schema` 一致、DEFAULT `'x'`/NULL。
- A3（S21）✓ `write_targets_keep_plan_time_rejection`（六写目标形态：INSERT/UPDATE/DELETE + F1 修复增补的 ALTER TABLE/TRUNCATE/CREATE INDEX 计划期 42P01 同文案）+ `system_names_resolve...`（CREATE TABLE/VIEW 保留名拒绝、SELECT 恒走系统表）；Invariants「写路径计划期拒绝面与现状逐字节同文案同 SQLSTATE」对全部写目标形态恢复成立（F1 修复闭合 Review Gap-1）。
- A4（S20）✓ `read_combinations_and_freshness` 七形态 + 建表后第二次查询看到新表行 + CLI S20 跨进程新鲜度。
- A5（S22）✓ 同 A3 用例：`att.__tables` 42P01（附加限定名点名保持）。
- A6 ✓ 逐 task 命令 + 受影响回归批（上引第 1–7 条）全部 0 failed。

### Experience Candidates

None（当前 change 范围外未发现带证据的实质缺陷；自检遗留 Minor ①②为既有语义观察，不构成 Issue 候选——普通行为观察与 Minor finding 不登记）。

### 未解决问题

None（Persisted Evidence Mode: none，未创建 Evidence 目录；全量档回归属 Iteration 003，本 Cycle 未执行；Review Gap-1/F1 已在当前 Cycle 修复闭合，见「F1 修复」段与验证段 9–13）。

## Plan Review

- Review Result: pending

**Findings**

独立检查方式：完整阅读 `c4ff6b1` 全量 diff（8 文件：tuple.rs / lifecycle.rs / executor/mod.rs / pipeline.rs / query.rs / system_scan.rs / system_table_test.rs / Cycle 文件），逐一核对 Act Response 声明与代码；Act 已报告且覆盖未失效的验证结论直接沿用（来源：本 Cycle Act Response 验证段——受影响回归批 9 目标 317 passed 0 failed、计划回归批 112/14/27/39、CLI 端到端 S18/S19/S20 真实入口全过），本 Review 未重跑。发现一处测试未覆盖面的行为偏离，按公共规则›验证 的异常定向审计条款补两条 CLI 实测（非重跑既有验证）。

阻塞 finding：

- **F1（阻塞；Plan 遗漏）写目标豁免分类漏列三个 DDL 写形态——Invariants「写路径计划期拒绝面与现状逐字节同文案同 SQLSTATE」被破坏**。根因：Plan Context 调查事实只列了 `extract_all_table_names` 的 Insert/Update/Delete/Query/Explain/CTAS 臂，漏列该函数实际存在的 `CreateIndex`/`AlterTable`/`Truncate` 三臂（产物 `vec![TableRef::new(name)]`，均为写目标 ref）；Task Definition T6-b 豁免清单随之只含 INSERT/UPDATE/DELETE；Act 按执行依据实现 `_ => 0`，**无 Act 偏离**。后果：`ALTER TABLE __tables …`、`TRUNCATE __tables`、`CREATE INDEX … ON __tables` 的表 ref 被当作读源拦截 → 虚拟注册成功 → 计划成功 → 拒绝点从计划期移到执行期。定向审计实测（c4ff6b1 二进制 vs master 二进制（2026-11-28 build，先于本 change 全部代码）临时文件库对照，各 exit 3）：
  - `TRUNCATE __tables`：现状计划期 `Table '__tables' not found`（42P01）→ 现执行期 `Execution error: reserved table name: __tables (cannot be used by user tables)`（`src/storage/error.rs:137`，无 sqlstate）。
  - `ALTER TABLE __tables ADD COLUMN x INT`：现执行期 `internal error: ADD COLUMN ended before reporting a result`（`src/executor/alter_table.rs:101`——`alter_add_column` 对缺表失败后 oneshot 发送端被丢弃，rx 关闭误报 Internal）。无持久化副作用：探针库完好、系统表仍只读（SELECT/COUNT 复核正常）。
  - `CREATE INDEX idx1 ON __tables(name)`：现执行期 `Execution error: table not found: __tables`（无 sqlstate）。
  - 既有 Acceptance A3 的枚举面（INSERT/UPDATE/DELETE + CREATE TABLE/VIEW）不受影响——探针对照 INSERT 计划期 42P01 保持；被破坏的是 Invariants 通用条款与 Objective 的写路径同面声明，构成阻塞。

非阻塞 findings（逐项核实）：

- **F2（偏差 1，非实质，核实通过）**：`register_table` 拦截在 pipeline 层，`PlanBuilder` 单独不可达该接缝；`plan_stage` 公开面驱动的观察面（计划形状、表名、无 DataScan/IndexScan）与 First test 意图等价。
- **F3（偏差 2，已闭合，核实通过）**：守卫臂投影接管正确——无 WHERE 守卫臂 `scan_node.projection = proj_or_empty.clone()`（query.rs:2474）接管换臂本会携带的裁剪；ORDER BY 时 `proj_or_empty` 为空（query.rs:2158 `sort_due` 分支）且 `SortNode` 持 `projection: sort_projection`（query.rs:3092），Sort 求值后按 SELECT 清单裁剪——与 DataScan 换臂路径同语义，act 自检抓到的全列行逃逸确实闭合；OR/下推两形态 `FilterNode` 自带 `projection: proj_or_empty`（query.rs:2392/2420）无需同改，act 判断正确。
- **F4（偏差 3，非实质，核实通过）**：`src/parser/planner/mod.rs:25` `use crate::storage::page_format::ColumnType` 确认 `set_table_column_types` 参数为 page_format 侧；`String(255)` 载荷被全部消费点按变体匹配忽略，行为面无差。
- **F5（偏差 4，核实通过——非测试放水）**：两处断言修正均属既有契约——DEFAULT 字面量渲染语义在 Implementation Guidance 与镜像源 `lifecycle.rs::sql_literal`（String→单引号+`''` 转义）明载；CTAS 收口 `Ok(SqlOutcome::AffectedRows(count))`（pipeline.rs:1261，物化行数）是既有契约。产品行为与执行依据一致，修正的是测试作者笔误。
- **F6（偏差 5/6，核实通过）**：`write_targets_keep_plan_time_rejection` 改前绿与 First test 括注一致（同一可观察面经 get_table 缺表臂）；行号漂移按符号定位，非实质。
- **F7（换臂覆盖完备性，核实通过并强化）**：全仓 grep `PhysicalPlan::DataScan(DataScanNode {` 构造恰**五**处——query.rs 三处（2404/2433/2459）均有 `is_system_catalog_name` 守卫；pipeline.rs 两处对系统名**不可达**：2889（`read_rows`）先经 `load_table_meta` 失败早退才构造计划；3760（`scan_analyze_rows`）仅由 `execute_analyze` 可达，`build_analyze` 要求 `self.tables.get` 命中而 `__tables` 永不被注册（extract 无 Analyze 臂 → 计划期 TableNotFound 保持）。act「恰三处」陈述对可达换臂点成立，本 Review 补齐两处不可达构造点的可达性论证。
- **F8（Minor 遗留①②，分类正确）**：CTE 同名遮蔽是 MS25 语句作用域对一切名字的通用既有语义（非系统表特有、非本 change 引入）；`pk_column` 对无显式 PK 基表透传目录隐式首列名（诚实于 catalog）。按公共规则›记录边界（Minor finding 不登记 Issue）分类正确，记录质量合格（CLI 取证在案）。
- **F9（新鲜度与单源，核实通过）**：执行器每次语句执行在 `create_executor_from_plan` 内构造、`scan()` 构造期物化当前 catalog（计划缓存只缓存计划不缓存执行器）——A4 建表后第二跑多一行确由执行期取行保证（CLI S20 跨进程 2→3 行 + 单元 `read_combinations_and_freshness` 双路径）；类型名词表单源（`sql_name` 唯一权威、cli 转发）；DEFAULT 字面量渲染为 executor 侧**语义镜像**而非共享函数——design D8 明载「字面量渲染在 executor 侧实现，不依赖 cli 模块」，与镜像语义逐项一致（NULL/TRUE/FALSE/数值原样/String 单引号转义/Blob `X'hex'`/日期族单引号包裹）。

**Acceptance Gaps**

- Gap-1（来自 F1，阻塞）：Invariants「写路径计划期拒绝面与现状逐字节同文案同 SQLSTATE」对 `ALTER TABLE __tables`、`TRUNCATE __tables`、`CREATE INDEX … ON __tables` 三形态不成立（证据见 Findings F1 的对照实测）。A1–A6 逐项成立（Act Response 对照 + 本 Review 独立核对代码、测试与探针）；Iteration 的六项 Acceptance 枚举未被破坏，被破坏的是 Invariant 通用条款。

**Evidence**

- 沿用（未重跑）：Act Response 验证段全部结论——T6-a 改前 GREEN 与改后复跑、T6-b/T6-c RED/GREEN 序列、受影响回归批 9 目标 317 passed 0 failed、CLI 端到端 S18/S19/S20。独立阅读完整 diff 后未发现与上述结论矛盾的代码证据。
- 本 Review 定向审计（测试未覆盖面，两条对照实测，非重跑既有验证）：临时文件库 `rtsql new` + 三形态 CLI 调用，c4ff6b1 二进制与 master 二进制（先于本 change）输出对照——现状三形态均计划期 `Table '__tables' not found`（42P01），c4ff6b1 三形态均执行期错误（TRUNCATE → reserved table name、ALTER → internal error、CREATE INDEX → table not found，均无 sqlstate）；探针库完整性复核（SELECT/COUNT 正常、无持久化副作用）。
- 代码证据：`extract_all_table_names` 的 CreateIndex/AlterTable/Truncate 三臂（pipeline.rs）；`build_alter_table`/`build_truncate` 的 `self.tables.get` 防御臂注释「pipeline 通道下缺失在 register_table 即被点名拒绝」；`build_analyze` 的 `self.tables.get…TableNotFound`；query.rs 三守卫臂与 `proj_or_empty`/`SortNode.projection` 路径；system_scan.rs 行构建与投影；tests/system_table_test.rs 六用例断言面。

**Follow-up Decision**

修复仍受当前执行依据约束（Invariant 已规定正确终态、T6-b Targets/Preserve 已含该 seam 与「写目标 TableNotFound 文案与 42P01」、修复是既有测试文件断言增补 + 单函数分类扩展），按公共规则›Iteration 与 Cycle 线程 保持 `pending`，要求 Act 在**当前 Cycle** 修复，不创建后继 Cycle、不修改 Iteration Map：

- **Repair 目标**：`src/pipeline.rs::register_table` 的 `write_target_refs` 分类把 `Statement::CreateIndex {..}`、`Statement::AlterTable {..}`、`Statement::Truncate {..}` 三形态计为写目标（与 Update/Delete 同 `usize::MAX` 臂——三形态产物只含写目标 ref、无读源，豁免后不存在应拦截的读源），恢复三形态计划期 TableNotFound（42P01）与现状逐字节同面。不触碰 `extract_all_table_names`（T6-b Forbidden 保持）。
- **先行测试**：`tests/system_table_test.rs::write_targets_keep_plan_time_rejection` 增补三形态断言（经 `plan_stage` 断言 `Err` 且 sqlstate 42P01、message 前缀 `Table '__tables' not found`，与既有 INSERT/UPDATE/DELETE 断言同形）。先运行观察 RED：现状三形态 `plan_stage` 返回 `Ok(plan)`（计划成功），断言失败即 RED。
- **GREEN condition**：新增断言绿 + `cargo test --test system_table_test -- --test-threads=1` 全绿 + 受影响回归批（同批 9 目标）0 failed + `cargo build --bin rtsql` 无新警告。无需新增 CLI 端到端场景（计划期拒绝面由计划级断言直接锁定，S21 既有 CLI 面不变）。
- **Stop when**：豁免扩展需要改动 `extract_all_table_names`，或三形态中任一被发现携带读源 ref 需要逐 ref 区分——返回 Plan。
- 修复完成后：Act 覆盖 Act Response 为当前 Cycle 最新完整快照（保留已验证结论的沿用注记），Plan 重新 Review 后再定终态。

**Next Cycle**

None

**Next Iteration**

None
