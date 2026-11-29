# tasks: ms61-sql-declarations-and-system-tables

MS61 建表声明可信与系统表可查询。需求、场景与目标行为见 `proposal.md`；决定见 `design.md`。Requirement→Task→First Test 映射见本文 RTM 节。

## 任务清单

### T1 聚合函数带 OVER 点名拒绝（R1，design D1）

- Targets: `src/parser/planner/aggregate.rs::extract_aggregate_func`（入口 OVER 检查）。
- 行为：`COUNT/SUM/AVG/MIN/MAX/GROUP_CONCAT` 带 `OVER` 时计划期 `ParseError`（42601，文案含 `OVER` 与 `aggregate`）；全部注册入口（SELECT 项、别名项、嵌入表达式、HAVING、ORDER BY）覆盖。先行测试位置：`tests/aggregate_extension_test.rs`（新增用例；先观察 S1–S3 的 RED——当前静默降级或走错误通道）。
- Iteration: 000

### T2 SERIAL 与 GENERATED … AS IDENTITY 点名拒绝（R2/R3，design D2）

- Targets: `src/parser/planner/ddl_dml.rs::convert_data_type`（Custom 分支点名 SERIAL）、`::extract_column_constraints`（Generated 臂按 Always/ByDefault 点名）。
- 行为：S4/S5/S6 的拒绝面；SERIAL 建表零副作用（表不存在）；Custom 其他类型名维持 String 兜底（回归断言）。先行测试位置：`tests/planner_test.rs`（新增用例）。
- Iteration: 000

### T3 TEMP/TEMPORARY TABLE 点名拒绝（R4，design D3）

- Targets: `src/parser/planner/mod.rs::build_plan`（CreateTable 解构补 `temporary`）、`src/parser/planner/ddl_dml.rs::build_create_table`（新参数 + 拒绝臂）。
- 行为：S7/S8 拒绝且零持久化；`CREATE TEMP VIEW` 既有拒绝不变。先行测试位置：`tests/planner_test.rs`（计划级）；跨进程断言在 Iteration 003 端到端复核。
- Iteration: 000

### T4 BLOB/DECIMAL PRIMARY KEY 拒绝 + 合同测试改写（R5/R6，design D4）

- Targets: `src/parser/planner/ddl_dml.rs::build_create_table`（删除 :1390-1394 例外）、`tests/decimal_blob_test.rs`（`blob_primary_key_is_reachable` 与 DECIMAL 主键用例改为拒绝断言）。
- 行为：S9/S10 落既有 `NON-INTEGER PRIMARY KEY`（0A000）；既有五类型矩阵不变。先行测试 = 改写后的合同测试（改断言即 RED）。
- Iteration: 000

### T5 AUTOINCREMENT 自增主键生效（R7/R8/R9，design D5–D7）

- Targets:
  - 声明面：`src/parser/planner/ddl_dml.rs::extract_column_constraints`（消费 `DialectSpecific[AUTOINCREMENT]` 为新 `ColumnConstraint::AutoIncrement`）、`::build_create_table`（PK 位置/类型校验、装配 `CreateTableNode` 新字段）、`src/executor/plan.rs::CreateTableNode`、`src/executor/create_table.rs`。
  - 持久化面：`src/storage/catalog.rs`（CatalogRow 尾段 auto_increment 字节 + 序列化/反序列化 compat 读）、`src/storage/data/table_manager.rs::create_table_with_constraints`（新参数）与 `::open_or_init`（读回 TableMeta 新字段）、TableMeta 全部构造点补字段（:373 clone helper、:870、:1028、:1256、:1991、:2043、:2117、:2180）。
  - 分配面：`src/executor/insert.rs::InsertExecutor::next` 与 `src/executor/upsert.rs`（主键位 NULL → 分配；显式值推进计数器；位置在 coerce 之后、NOT NULL/键位门之前）；计数器推导（PK 索引 `scan_all()` max + 1，空树 1；i64 溢出点名错误）挂 `TableMeta` 共享单元。
  - InsertSelect 自动获得：归一臂 `pipeline.rs::normalize_insert_select` 产出的 NULL 填充位走同一分配通道（无独立改动，验证覆盖）。
- 行为：S11–S17、S23、S24；dump→restore 自增标记保持。
- Iteration: 001

### T6 `__tables`/`__columns` 可 SELECT（R10/R11/R12，design D8）

- Targets:
  - `src/pipeline.rs::register_table`（系统名虚拟注册分支）与 `::create_executor_from_plan` 的 `PhysicalPlan::Scan` 臂（系统名拦截）。
  - `src/executor/system_scan.rs`（新建 SystemScanExecutor：catalog 行 → Value 行；default_value SQL 字面量渲染）。
  - `src/storage/page_format/`（ColumnType SQL 名渲染函数）与 `src/cli/lifecycle.rs::column_type_sql`（改为转发，行为逐字节不变）。
- 行为：S18–S22；写路径既有拒绝保持；计划缓存二次查询行集新鲜。
- Iteration: 002

### T7 收尾回归（全 Iteration）

- Targets: 无产品代码（纯验证轮；如回归暴露问题按 G2 路径处理）。
- 内容：受影响回归集 + 全量分批套件 + one-shot CLI 端到端（分级理由见 Iteration 003 验证边界）。
- Iteration: 003

### T8 非聚合查询 HAVING 点名拒绝（R13/ISS54，goal G2 增补）

- Targets: `src/parser/planner/query.rs::build_query`（`:2468` 聚合分支前的单点前置守卫——`has_aggregates == false && select.having.is_some()` → ParseError 42601）。
- 行为：S25 非聚合 HAVING（含/不含 OVER、含/不含 GROUP BY、子查询/CTAS/视图声明消费形态）计划期点名拒绝；S26 聚合 HAVING 既有面（含 Iteration 000 OVER 两检查点）零回归。相邻缺陷（非聚合 GROUP BY 静默忽略）不在本 task，已登记 ISS56 并增补 Iteration 006（T10）解决，006 守卫与本 task 同点共存。
- Iteration: 004（执行顺序在 002 之后、003 之前）

### T9 GENERATED 计算列点名拒绝（R14/ISS55，goal G2 增补）

- Targets: `src/parser/planner/ddl_dml.rs::extract_column_constraints` 的 `ColumnOption::Generated` 臂（`:1184-1199` 单点——`generation_expr.is_some()` 判别计算列族 → `UnsupportedConstraint("GENERATED AS (expr) computed column")` 0A000；`generation_expr.is_none()` 维持 IDENTITY 两文案）。
- 行为：S28 计算列四形态（GENERATED+STORED/VIRTUAL/裸 (expr)/`AS (expr)` 简写）计划期点名拒绝（VIRTUAL/裸形态从误标 IDENTITY 文案改为计算列文案）；IDENTITY 两变体既有文案与通道不变；与 AUTOINCREMENT 消费臂共存（组合回归断言）。计算列语义实现不在本 task（design D10 被替代方案）。
- Iteration: 005（执行顺序在 004 之后、006 之前）

### T10 非聚合查询 GROUP BY 点名拒绝（R15/ISS56，goal G2 增补）

- Targets: `src/parser/planner/query.rs::build_query`（004 守卫块内增补 GROUP BY 检查——`has_aggregates == false` 且 group_by 非空（`All` 或非空 `Expressions`）→ ParseError 42601 `"GROUP BY clause is not supported without aggregate functions"`；块内顺序 GROUP BY 先于 HAVING）、`::validate_group_by_qualifiers`（孤儿删除：函数 + `:1099-1102`「既有静默语义保持」doc 注释 + 唯一调用点 `:2834`）。
- 行为：S29 非聚合 GROUP BY 全形态（裸键/限定键/All/子查询/CTAS/视图声明消费、与 HAVING 并存）计划期点名拒绝；聚合 GROUP BY 既有面（含 `All` 全列键）零回归。非聚合分组语义实现不在本 task（design D11 被替代方案）。
- Iteration: 006（执行顺序在 005 之后、003 之前）

### T11 AUTOINCREMENT 显式 MAX 首插耗尽语义修正（R16/ISS57，goal G2 增补）

- Targets: `src/storage/data/table_manager.rs::TableMeta::auto_increment_advance`（Unseeded 回落分支单点——`explicit.checked_add(1)` 为 `None` 时置 `AutoIncrementCounter::Exhausted` 并返回，替换 `:555-557` 的 `map_or` 派生值回退；HEAD `bb025ab` 行号）、`tests/auto_increment_test.rs`（新增「空树首插显式 MAX」用例）。
- 行为：S23 溢出合同全形态成立——显式 i64::MAX 语句本身成功、其后自动分配点名 `AUTOINCREMENT counter overflow` 零副作用、重启前后一致；Ready 既有通路（MAX-1→MAX→再分配报错）与分配成功路径零回归（design D12）。
- Iteration: 007（执行顺序在 006 之后、003 之前）

## Iteration Plan

### Iteration 000: 四种静默声明计划期点名拒绝

- Tasks: T1, T2, T3, T4
- Depends on: None
- Stable result: 聚合带 OVER、SERIAL、IDENTITY、TEMP 表、BLOB/DECIMAL 主键五组声明全部计划期点名拒绝且零副作用；BLOB/DECIMAL 主键的重复插入路径关闭（合同测试改写完成）。
- Verification boundary: 默认档（受影响回归集）——新增/改写的计划级测试 + `tests/planner_test.rs`、`tests/aggregate_extension_test.rs`、`tests/decimal_blob_test.rs`、`tests/scalar_function_test.rs`、`tests/constraint_enforcement_test.rs`、`tests/executor_test.rs` 等受影响目标串行运行（批内 `--test-threads=1`）；真实入口端到端四条负路径（one-shot CLI）纳入本 Iteration 完成判据（成本低、直接断言错误文案与 42P01）。
- Diagnostic boundary: 失败排查限于 planner 计划臂与对应测试文件；涉及 SQLSTATE 映射时查 `src/parser/error.rs`。
- Non-goals: 自增生效（001）；系统表（002）。

### Iteration 001: AUTOINCREMENT 自增主键生效

- Tasks: T5
- Depends on: Iteration 000（同文件 `ddl_dml.rs::extract_column_constraints` 的消费臂改造，先拒绝 SERIAL/IDENTITY、后消费 AUTOINCREMENT，避免同函数两轮返工）
- Stable result: `INTEGER PRIMARY KEY AUTOINCREMENT` 建表、标记持久化、跨重启与显式值共存语义全部生效；分配值在已提交状态永不重复。
- Verification boundary: 默认档——新增自增测试文件（plan/executor 级）+ `tests/ddl_*_test.rs`、`tests/insert*`、`tests/upsert*`、`tests/decimal_blob_test.rs`（自增对 BLOB PK 拒绝无交互，回归确认）等受影响目标串行；跨重启、回滚复用、dump→restore 往返用进程内 close→reopen 与文件级测试断言（`.agents/runbooks/in-process-reopen-testing.md` 配方）；端到端（one-shot CLI 全链路：建表→插入→重启→再插入）纳入完成判据。
- Diagnostic boundary: catalog 序列化失败查 `catalog.rs` 尾段编解码；分配值异常查 Insert/Upsert 分配点与计数器推导；恢复面查 `open_or_init` 读回。
- Non-goals: 计数器持久化、SERIAL/IDENTITY 生效、B-Tree max 下探优化。

### Iteration 002: 系统表 `__tables`/`__columns` 可查询

- Tasks: T6
- Depends on: Iteration 001（分支串行前置，无代码依赖——两功能改动面不相交）
- Stable result: 两系统表可经 SELECT 全读面组合查询，外部列表示定形；类型名渲染与 `rtsql schema` 单源一致；系统名解析优先级与写拒绝面锁定。
- Verification boundary: 默认档——新增系统表测试文件 + `tests/pipeline` 相关与 `tests/e2e_test.rs` 等受影响目标串行；端到端（one-shot CLI 查询两表、组合读面、计划缓存新鲜度）纳入完成判据。
- Diagnostic boundary: 行集异常查 system_scan 行转换；42P01 异常查 register_table 拦截顺序；类型名偏差查渲染单源转发。
- Non-goals: 系统表写入、`__indexes`、附加库限定系统名、`.schema` 元命令迁移。

### Iteration 004: 非聚合查询 HAVING 点名拒绝（ISS54 增补）

- Tasks: T8
- Depends on: Iteration 002（分支串行前置，无代码依赖——改动面单点在 query.rs，与 001/002 不相交）
- Stable result: SELECT 无聚合的查询带 HAVING 时计划期 42601 点名拒绝（含 OVER 形态与 GROUP BY 共存形态），不再静默返回未过滤行；聚合 HAVING 既有面零回归（ISS54 关闭）。
- Verification boundary: 默认档——`tests/aggregate_test.rs` 新增用例 + aggregate 三目标、planner_test、group_by_expr_test、no_from_select_test 等同域目标串行；one-shot CLI 端到端（ISS54 两形态拒绝 + 聚合对照）纳入完成判据。
- Diagnostic boundary: 失败排查限于 query.rs 守卫位置与 aggregate_test；涉及 SQLSTATE 映射时查 `src/parser/error.rs`。
- Non-goals: 单组聚合语义实现（design D9 被替代方案）；非聚合 GROUP BY 静默忽略（相邻缺陷，只报告）。
- 增补依据：ISS54（主仓库 `.agents/issues/ISS54-non-aggregate-having-silently-ignored.md`，goal G2 授权并入）；Cycle 见 `iterations/004-iss54-having-named-rejection/000-initial.md`。

### Iteration 005: GENERATED 计算列点名拒绝（ISS55 增补）

- Tasks: T9
- Depends on: Iteration 004（分支串行前置，无代码依赖——改动面单臂单点在 ddl_dml.rs 的 Generated 臂，与 001 消费臂同文件不同臂、与 002/006 不相交）
- Stable result: GENERATED 计算列族（STORED/VIRTUAL/裸/简写四形态）计划期 0A000 点名拒绝，VIRTUAL/裸形态误标 IDENTITY 文案修正；IDENTITY 两变体与全部已落地拒绝面零回归（ISS55 关闭）。
- Verification boundary: 默认档——`tests/planner_test.rs` 新增用例 + planner_test、auto_increment_test、aggregate_extension_test、decimal_blob_test、constraint_enforcement_test 同域目标串行；one-shot CLI 端到端（四形态拒绝 + AUTOINCREMENT 健康对照 + 零副作用 42P01）纳入完成判据。
- Diagnostic boundary: 失败排查限于 ddl_dml.rs Generated 臂与 planner_test；涉及 SQLSTATE 映射时查 `src/parser/error.rs`。
- Non-goals: 计算列语义实现（design D10 被替代方案）。
- 增补依据：ISS55（主仓库 `.agents/issues/ISS55-generated-stored-column-accepted-without-effect.md`，goal G2 授权并入）；Cycle 见 `iterations/005-iss55-generated-computed-column-named-rejection/000-initial.md`。

### Iteration 006: 非聚合查询 GROUP BY 点名拒绝（ISS56 增补）

- Tasks: T10
- Depends on: Iteration 005（分支串行前置，无代码依赖——改动面单点在 query.rs 守卫块（004 已落地同点）与孤儿函数删除，与 002/005 不相交）
- Stable result: 非聚合 GROUP BY 全形态计划期 42601 点名拒绝（含 All/限定键/子查询/CTAS/视图声明消费与 HAVING 并存形态），不再静默返回未分组全行；聚合 GROUP BY 既有面零回归；`validate_group_by_qualifiers` 及「既有静默语义保持」注释删除（ISS56 关闭，注释推翻处置见 design D11）。
- Verification boundary: 默认档——`tests/aggregate_test.rs` 新增用例 + aggregate 同域目标（004 执行依据已列清单）、group_by_expr_test、planner_test 串行；one-shot CLI 端到端（拒绝形态 + 聚合对照零误伤）纳入完成判据。
- Diagnostic boundary: 失败排查限于 query.rs 守卫块与 aggregate_test；涉及 SQLSTATE 映射时查 `src/parser/error.rs`。
- Non-goals: 非聚合分组/去重语义实现（design D11 被替代方案）。
- 增补依据：ISS56（主仓库 `.agents/issues/ISS56-non-aggregate-group-by-silently-ignored.md`，goal G2 授权并入）；Cycle 见 `iterations/006-iss56-group-by-named-rejection/000-initial.md`。

### Iteration 007: AUTOINCREMENT 显式 MAX 首插耗尽（ISS57 增补）

- Tasks: T11
- Depends on: Iteration 006（分支串行前置，无代码依赖——改动面单函数单分支在 table_manager.rs，与 001 分配通路同域但 001 已 accepted 交接，按增补路径新开、不并入已交接 Iteration）
- Stable result: S23 溢出合同在全部可达显式值形态成立（含「空树首插显式 i64::MAX」）：显式语句成功、其后分配点名溢出零副作用、重启前后一致；ISS57 缺陷面闭合（条目关闭待 recorder 按用户指令执行）。
- Verification boundary: 默认档定向——`tests/auto_increment_test.rs` 新增用例（RED→GREEN）+ 同文件既有 6 用例 + 受影响回归批（`--lib` + auto_increment_test + upsert_test + executor_test，一批一次调用、批内 `--test-threads=1`）；CLI 端到端不纳入本 Iteration 完成判据——S23 行的 CLI 判定由 003 恢复时承担（台账判定列不变），本 Iteration 的 lib 用例与 S23 同语义（点名/零副作用/重启一致），对应关系写入 Cycle 执行依据。
- Diagnostic boundary: 失败排查限于 `auto_increment_advance` Unseeded 分支与 auto_increment_test 新用例；分配侧异常查 `auto_increment_allocate`（Preserve 不改）。
- Non-goals: 分配成功路径与推导函数变更；计数器持久化；003 的全量重跑（恢复范围见 003 Review 后继条件）。
- 增补依据：ISS57（主仓库 `.agents/issues/ISS57-autoincrement-explicit-max-first-insert-not-exhausted.md`，master `4e3b623`，goal G2 授权并入）；Cycle 见 `iterations/007-iss57-autoincrement-max-first-insert-exhaustion/000-initial.md`（2026-11-29 展开：Gate 2 PASS）。

### Iteration 003: 收尾回归

- Tasks: T7
- Depends on: Iteration 001, 002, 004, 005, 006, 007
- Stable result: 全量分批回归 0 failed（M19 配方：批内 `--test-threads=1`、批间串行、逐批计数、覆盖对账），端到端场景表（proposal S1–S29 的 CLI 判定行）全部通过。
- Verification boundary: **全量档**。分级理由：本 change 触及跨模块公共面——catalog 行格式新增尾段（数据格式）与 DDL 计划公共臂（公共规则›验证 预算情形 1），全量套件分批执行按 `.agents/runbooks/m19-batched-full-regression.md`；受影响回归集（新增测试与改动模块共享目标）先行。端到端单独成类：四条拒绝 + 自增重启链 + 系统表查询经 `rtsql` 二进制真实入口，断言退出码与输出文本。
- Diagnostic boundary: 失败按批定位；批内失败先单独复核再整批复核（Runbook 失败处理）；与改动无关的失败不修，按纪律记录并停止。
- Non-goals: bench 对比、真机/网络面验证。
- Cycle 见 `iterations/003-final-regression/000-initial.md`（2026-11-29 展开：全量档配方 + S1–S29 判定台账 + change 结构自检三项 Task Definition，Gate 2 PASS）。

### 增补 Iteration 处置路径（goal G2）

实施或 Review 中发现的实质缺陷：先由 experience-recorder 在主仓库登记（ISS 编号），再以**增补 Iteration**（后继全局编号 004+，主题含 ISS 编号）并入本 change 解决，不新建独立 fix change。增补 Iteration 展开时按依赖顺序插入 Map 并通过 Gate 2；已交接 Cycle 不改写。同域缺陷优先并入当前未完成 Iteration 增补 repair item；是否需要增补 Iteration 以「现有执行依据能否覆盖修复」为准（公共规则›Iteration 与 Cycle 线程）。

## RTM（Requirement → Task → First Test）

| Requirement | Task | First Test |
|---|---|---|
| R1 聚合 OVER 拒绝 | T1 | `tests/aggregate_extension_test.rs::aggregate_over_is_named_rejected`（S1 RED） |
| R2 SERIAL 拒绝 | T2 | `tests/planner_test.rs::serial_column_type_is_named_rejected`（S4 RED） |
| R3 IDENTITY 拒绝 | T2 | `tests/planner_test.rs::generated_identity_is_named_rejected`（S5/S6 RED） |
| R4 TEMP TABLE 拒绝 | T3 | `tests/planner_test.rs::create_temp_table_is_named_rejected`（S7/S8 RED） |
| R5 BLOB PK 拒绝 | T4 | `tests/decimal_blob_test.rs::blob_primary_key_is_rejected`（改写自合同测试，RED） |
| R6 DECIMAL PK 拒绝 | T4 | `tests/decimal_blob_test.rs::decimal_primary_key_is_rejected`（改写，RED） |
| R7 AUTOINCREMENT 生效 | T5 | `tests/auto_increment_test.rs::autoincrement_pk_allocates_distinct_values`（S11 RED） |
| R8 计数器恢复语义 | T5 | `tests/auto_increment_test.rs::counter_derives_from_table_max_after_reopen`（S15/S16） |
| R9 显式值共存 | T5 | `tests/auto_increment_test.rs::explicit_values_advance_counter`（S12/S13） |
| R10 `__tables` 可查 | T6 | `tests/system_table_test.rs::select_from_system_tables_lists_catalog_rows`（S18 RED） |
| R11 `__columns` 可查 | T6 | `tests/system_table_test.rs::select_from_columns_lists_declared_columns`（S19 RED） |
| R12 解析优先级与写拒绝 | T6 | `tests/system_table_test.rs::system_names_resolve_to_system_tables_and_stay_read_only`（S21/S22） |
| R13 非聚合 HAVING 拒绝（ISS54 增补） | T8 | `tests/aggregate_test.rs::having_without_aggregates_is_named_rejected`（S25 RED；变更前 RED 已由 Plan 于 `3cce00b` CLI 实测） |
| R14 GENERATED 计算列拒绝（ISS55 增补） | T9 | `tests/planner_test.rs::generated_computed_column_is_named_rejected`（S28 RED；变更前 RED 已由 Plan 于 `c47d5ed` CLI 实测） |
| R15 非聚合 GROUP BY 拒绝（ISS56 增补） | T10 | `tests/aggregate_test.rs::group_by_without_aggregates_is_named_rejected`（S29 RED；变更前 RED 已由 Plan 于 `c47d5ed` CLI 实测） |
| R16 AUTOINCREMENT 显式 MAX 首插耗尽（ISS57 增补） | T11 | `tests/auto_increment_test.rs::explicit_max_first_insert_exhausts_counter`（S23 Unseeded 形态 RED；变更前 RED 已由 003 CLI 双入口复现承载，`bb025ab`；CLI GREEN 判定由 003 恢复时 S23 行承担） |
| G2 增补处置路径 | （流程） | tasks.md 增补路径 + 各 Cycle 停止条件；无代码先行测试 |

First Test 名称在 Act 建立测试时可按文件内既有命名风格微调，映射关系不变即满足 RTM。

## 平衡审计

- Iteration 000：四个拒绝面共用同一验证形态（计划期负路径 + 零副作用断言）与同一诊断域（planner），合计工作量适中；拆开会各缺稳定结果（「静默声明收口」是一句可验收的话），不拆。
- Iteration 001：单一功能（自增）纵穿 planner→catalog→executor 三层，验证面（持久化、恢复、回滚、共存）内聚；与 000 分开的理由是稳定结果不同（拒绝面 vs 生效面）且存在同文件顺序依赖，合并会形成双结果 Iteration。
- Iteration 002：读面功能，改动面与 001 不相交；单独成 Iteration 保有独立验收（S18–S22）与诊断域。
- Iteration 003：纯验证轮，稳定结果 = 全量回归通过；与 002 合并会让功能 Iteration 背负全量档验证预算，档位切换语义混乱，不合并。
- Iteration 004（增补）：单点守卫 + 同域回归断言，改动面一个函数、验证面 aggregate 同域测试 + 一条 CLI 端到端；与 002 不合并（稳定结果不同——系统表读面 vs 缺陷拒绝面）且满足「现有执行依据不能覆盖」（ISS54 在本 change 计划时不存在，无既有 repair item 可承载）。
- Iteration 005（增补）：单臂单点 + 四形态断言，验证面 planner 同域 + 已落地拒绝面回归批；与 004 不合并（缺陷对象不同——GENERATED 声明面 vs HAVING 子句面，稳定结果各自可验收），不并入 001（AUTOINCREMENT 消费臂已 accepted 交接，同函数不同臂的两轮返工违反「已交接 Cycle 不改写」）。
- Iteration 006（增补）：守卫块增项 + 孤儿清理，验证面 aggregate 同域 + 聚合对照；与 004 同成因面但缺陷对象不同（GROUP BY vs HAVING）、执行顺序在 005 后，不并轮（各自独立 RED 与验收，004 执行依据已交接不得扩写）；与 002 不合并（稳定结果不同）。
- Iteration 007（增补）：单函数单分支语义修正 + 单用例 + 同域回归批，稳定结果一句可验收（S23 合同全形态成立）；与 001 不合并（001 已 accepted 交接，同域缺陷按增补路径处理——「已交接 Cycle 不改写」）；与 003 不合并（003 纯验证轮全量档、007 缺陷修复轮默认档，档位与稳定结果不同）。
- 首个 Iteration 不承载整个 change（Map 七轮）；每 task 只归属一个 Iteration；依赖只指向同或更早 Iteration。执行顺序：000 → 001 → 002 → 004 → 005 → 006 → 007 → 003（003 收尾全量保持最后；编号是依赖顺序，004–007 为增补插入）。
