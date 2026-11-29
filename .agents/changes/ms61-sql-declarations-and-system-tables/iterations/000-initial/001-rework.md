# Iteration 000 / Cycle 001: 聚合 OVER 拒绝补齐 HAVING 引用臂（rework），T2–T4 拒绝面完成

## Plan Context

- Status: ready
- Cycle Type: rework

**Cycle Scope**

- Change tasks: T1, T2, T3, T4（change `tasks.md` Iteration 000；Iteration Map 不变）
- Acceptance gaps: A1 的 S3 缺口（HAVING 两形态聚合带 OVER 未报 42601 点名拒绝——形态 1 静默消费返回行、形态 2 走 58000 错通道）；A2–A6 尚未执行（T2–T4 未开始，属本 Iteration 既有任务携带执行）
- Repair items: T1-R1（S3 修复：聚合输出行表达式编译器的聚合引用臂 OVER 点名检查）
- Inherited scope: MS61 Scope 与 Non-goals（`proposal.md`）；design D1–D4 决定（D1 的拒绝通道与文案决定不变，机制覆盖按 2026-11-29 修正注记延伸到聚合引用臂）；既有错误通道词表与 SQLSTATE 映射保持；父 Cycle（`000-initial.md`）已落地的 T1 入口检查与其测试断言保留、不回退、不改写。
- Excluded scope: 自增生效（Iteration 001）、系统表（002）、全量回归（003）；窗口函数/键编码/CHECK/临时表实现/ADD COLUMN 约束（MS61 Non-goals）；非聚合查询 HAVING 静默忽略（范围外既有缺陷，父 Cycle Plan Review 已报 Issue 候选，本 Cycle 不修复）；无关代码清理。

**Objective**

A1 全形态达成：SELECT 直取项、混排项、HAVING 两形态（规范名已注册/未注册）的聚合带 OVER 全部计划期报 42601、文案含 `OVER` 与 `aggregate`、零行返回；随后完成 T2–T4，使 Iteration 000 全部既有 Acceptance（A1–A6，即 proposal S1–S10 的计划级与 CLI 级判定）达成。rework 仍服务于原 Iteration Acceptance，不引入新成果。

**Background**

- 需求来源：R1（ISS50）——聚合带 OVER 曾被静默降级为普通聚合。父 Cycle（`000-initial.md` Cycle 000）按 T1 执行依据在 `extract_aggregate_func` 入口落地 OVER 检查，S1/S2 达成；S3 无法经该目标符号达成并 Gate 5 阻塞交接。
- 本 Cycle 原因：父 Cycle Plan Review 独立核实确认 Plan 错误——Plan Context 的调查事实把 HAVING 聚合通路定位在 `register_aggregate_calls` 注册预扫描，实际 HAVING 内容不注册、不预扫描，经 `build_having` → `compile_aggregate_row_expr` 聚合引用臂按规范名解析为已注册输出列引用，OVER 字段全程无人消费。T1 原目标符号对 S3 结构性不可达，需新执行依据（repair item + Forbidden 调整 + Gate 2）。A1 目标行为、Iteration Map、design 拒绝通道决定均不变，故为 rework 而非 replan；此为本 Acceptance gap 的第一次计划修正。

**Investigation Facts**

- Starting point: 分支 `changes/ms61-sql-declarations-and-system-tables`，HEAD `b3de310`，工作区干净。T1 已落地：`extract_aggregate_func` 入口（`src/parser/planner/aggregate.rs:746-754`）`f.over.is_some()` → `PlanError::ParseError("OVER (window function) is not supported for aggregate function '{NAME}'", 42601)`（NAME 大写）。测试 `tests/aggregate_extension_test.rs::aggregate_over_is_named_rejected` 已存在：S1 断言（出错 + 文案含 OVER/aggregate + SQLSTATE 42601）与 S2 断言（混排项同型）GREEN；S3 断言（形态 1：`SELECT COUNT(*) FROM t HAVING COUNT(*) OVER (PARTITION BY v) > 0`，期望同文案）RED——现场为收到 `QueryResult { rows: [[Number(3)]] }`。沿用验证结论（来源：父 Cycle Act Response 阻塞交接，`b3de310` 本会话真实运行，此后代码未变化、覆盖未失效）：先行测试 RED（实现前 S1 返回 rows [[3]]）；实现后整文件批 `cargo test --test aggregate_extension_test -- --test-threads=1` → `39 passed; 1 failed`（唯一 failed 即 S3 断言，既有用例零回归）；`cargo test --test scalar_function_test -- --test-threads=1` → `32 passed; 0 failed`；CLI 实测 proposal S3 原形 → 退出码 3、`"HAVING references non-aggregated column: count_star"`、`"sqlstate":"58000"`。变更前行为（ISS50 实测与父 Cycle 先行测试 RED 一致）：聚合带 OVER 静默降级。构建/测试串行配方按 `.agents/runbooks/m19-batched-full-regression.md`。
- Current-State Evidence:
  - S3 的实际通路（两形态同走聚合引用臂，`f.over` 无人消费）：HAVING 表达式在 `src/parser/planner/query.rs:2725-2733` 直接进 `build_having`（`aggregate.rs:48-95`，对 BinaryOp/Nested 递归、比较腿经 `build_having_expression` :37-44）→ `compile_aggregate_row_expr`（`aggregate.rs:117`，`AggRowExprMode::Having`）。`Expr::Function` 臂（`aggregate.rs:144-168`）：`is_aggregate_expr(expr)` 为真（:468-473，按大写名匹配 COUNT/SUM/AVG/MIN/MAX/GROUP_CONCAT）→ `aggregate_ref_result_column(f)`（:490-534，`COUNT(*)` → `"count_star"` 等规范名）→ 在 `canonical` 清单中查找：命中 → 返回 `ColumnExpression`（OVER 静默消费——S3 形态 1：`SELECT COUNT(*) FROM t HAVING COUNT(*) OVER (PARTITION BY v) > 0` 返回行）；未命中 → `PlanError::HavingNonAggregatedReference(result_col_name)`（Having 模式，:160-163；`error.rs:119` 渲染、`sqlstate()` 兜底 58000——S3 形态 2 = proposal S3 原形 `SELECT SUM(a) FROM t HAVING COUNT(*) OVER () > 0`，`COUNT(*)` 未注册故 count_star 不在 canonical）。
  - 修复点（本 repair item 的唯一插入位置）：`compile_aggregate_row_expr` 的 `Expr::Function` 臂内、`if is_aggregate_expr(expr) {` 分支体开头（`aggregate.rs:145-151`，`aggregate_ref_result_column` 调用之前）插入 `f.over.is_some()` 检查 → 与入口检查同文案同通道的 `ParseError`。选择理由：(a) 该分支是 Having 与 OutputRow 两种模式共享的聚合引用解析点，单点覆盖 S3 两形态与算术嵌套（`HAVING COUNT(*) OVER () + 1 > 0` 经同臂递归）；(b) `aggregate_ref_result_column` 全仓唯一调用者即 :151（grep 核实），臂内检查与「函数内检查」等价，臂内先检查后命名更清晰、不牵连命名 helper 的既有错误通道（`InvalidAggregateArgument` 等）；(c) OutputRow 模式（SELECT 表达式项 query.rs:2680-2689 / ORDER BY 表达式键 :2850-2859）的聚合带 OVER 引用在 T1 入口检查后不可达——SELECT 表达式项经 `register_aggregate_calls`（`aggregate.rs:617-660`，递归遍历、遇聚合调用即 `extract_aggregate_func`，消费点 query.rs:1790/1830）、ORDER BY 键经预扫描（query.rs:1863-1874）注册时已被入口检查拒绝——臂内检查对 OutputRow 为同语义防御，无可观察行为面变化。
  - 聚合注册面（父 Cycle T1 入口检查已覆盖，本 Cycle 不动）：SELECT 直取 query.rs:1774/:1816、嵌入表达式与 ORDER BY 预扫描经 `register_aggregate_calls`。标量函数 OVER 拒绝同型先例：`compile_aggregate_row_expr` 标量分支 `aggregate.rs:201-206` 与 `expression.rs:609-611`。
  - 错误通道映射（`src/parser/error.rs:153-172`，本 Cycle 不修改）：`ParseError`→42601；`UnsupportedConstraint`/`UnsupportedStatement`→0A000；`TableNotFound`→42P01；`HavingNonAggregatedReference`/`NonAggregatedColumn`→兜底 58000。
  - T2 事实：`convert_data_type`（`ddl_dml.rs:1040-1113`）无 `DataType::Custom` 分支；SERIAL 经 sqlparser 0.44 GenericDialect 解析为 `DataType::Custom(ObjectName([Ident("SERIAL")]), [])`（SERIAL 非关键词），落 `_ => Ok(ColumnType::String)`。`extract_column_constraints`（`ddl_dml.rs:1116-1156`）逐 option 匹配 NotNull/Unique/Default、点名拒绝 Check/ForeignKey/DialectSpecific（:1144-1148，AUTOINCREMENT = `DialectSpecific`，Iteration 001 才改消费，本 Cycle 不动），`ColumnOption::Generated` 落 `_ => {}` 被忽略。测试入口 `tests/planner_test.rs`（计划级先例：:884 方言项拒绝断言、:178-198 五类型 PK 拒绝矩阵；`parse_sql` + `PlanBuilder::build_plan` 用法见文件头）。
  - T3 事实：`build_plan` 的 `Statement::CreateTable` 解构（`src/parser/planner/mod.rs:522-537`）用 `..` 未取 `temporary` 字段，直呼 `build_create_table`（`ddl_dml.rs:1255`）不带该字段；`TEMPORARY VIEW` 先例 `ddl_dml.rs:1833-1835` `UnsupportedStatement("TEMPORARY VIEW")`。sqlparser GenericDialect 把 TEMP/TEMPORARY 折叠为 `CreateTable.temporary: bool`。
  - T4 事实：PK 类型门 `ddl_dml.rs:1388-1398`——`pk_def.data_type != ColumnType::Int && !matches!(pk_def.data_type, ColumnType::Decimal { .. } | ColumnType::Blob)` 时 `UnsupportedConstraint("NON-INTEGER PRIMARY KEY")`；例外即 :1390-1394 待删。合同测试 `tests/decimal_blob_test.rs`：:276 `decimal_primary_key_is_reachable_without_index_key`、:454 `blob_primary_key_is_reachable`。五类型拒绝矩阵 `tests/planner_test.rs:178-198`；`tests/constraint_enforcement_test.rs:746` 附近有既有断言。
- Code and Critical Path: 建表路径 = parse（sqlparser）→ `pipeline::plan_stage` → `PlanBuilder::build_plan`（`mod.rs:483`）→ `Statement::CreateTable` 臂（`mod.rs:522`）→ `build_create_table`（类型转换 → 约束提取 → DEFAULT 校验 → PK 提取 → 类型门 :1388 → 表级约束拒绝 → UNIQUE 策略 → `PhysicalPlan::CreateTable`）。聚合查询路径 = `build_query` → SELECT 项角色分类（query.rs:1766-1855）→ `extract_aggregate_func`/`register_aggregate_calls` → 聚合计划装配（:2468 起）→ HAVING 编译（:2725-2733）→ ORDER BY 编译（:2840 起）。DDL 与查询拒绝均发生在计划期 ⇒ 零执行器副作用、零目录写入；错误经 pipeline 漏斗携带 SQLSTATE 到 CLI 渲染（行尾 `[SQLSTATE xxxx]`）。测试命令：`cargo test --test <name> -- --test-threads=1`；CLI 端到端：`cargo build --bin rtsql` 后 `target/debug/rtsql :memory: "<SQL>"`，断言退出码与输出文本。

**Implementation Guidance**

- T1-R1 插入点唯一指定：`compile_aggregate_row_expr` 的 `Expr::Function` 臂内 `if is_aggregate_expr(expr) {` 分支体第一行（`aggregate_ref_result_column` 调用之前）。文案与入口检查逐字一致（`OVER (window function) is not supported for aggregate function '{}'`，name 大写）。不改 Having/OutputRow 模式分派、不改 `aggregate_ref_result_column`、不新增模式分支或检查点。
- 执行顺序：先 T1-R1（关闭 A1 缺口），再 T2、T3、T4（三者互不依赖，按编号序执行即可）。
- 测试断言风格沿用 `tests/aggregate_extension_test.rs` 既有 `aggregate_over_is_named_rejected` 与 `error_msg`/`to_response` helper。

**Task Definitions**

### T1-R1: HAVING 聚合引用臂 OVER 点名拒绝（repair item，关闭 A1/S3 缺口）

- Requirement/Scenario: R1；S3（两形态：规范名已注册 / 未注册）
- Depends on: 父 Cycle T1 已落地部分（保留原样，不重做）
- Targets: `src/parser/planner/aggregate.rs::compile_aggregate_row_expr`（`Expr::Function` 臂聚合引用分支开头）
- Current behavior: S3 形态 1（`SELECT COUNT(*) FROM t HAVING COUNT(*) OVER (PARTITION BY v) > 0`）OVER 静默消费、返回行；S3 形态 2（`SELECT SUM(a) FROM t HAVING COUNT(*) OVER () > 0`）报 `HAVING references non-aggregated column: count_star`（58000）
- Required behavior: 两形态均计划期报 `PlanError::ParseError("OVER (window function) is not supported for aggregate function 'COUNT'")`（42601，文案含 `OVER` 与 `aggregate`），零行返回；HAVING 内算术嵌套形态（如 `COUNT(*) OVER () + 1 > 0`）同面
- Preserve: 未带 OVER 的聚合引用解析语义逐字节不变（规范名解析、HavingNonAggregatedReference/NonAggregatedColumn/ColumnNotFound 既有通道与文案）；OutputRow 模式行为不变；父 Cycle 落地的 `extract_aggregate_func` 入口检查保留原样；`is_aggregate_expr`（:468-473）与标量分支（:201-206）不动
- Forbidden: 除本 repair item 的单点插入外不新增计划变体或检查点；不修改 `aggregate_ref_result_column`；不修改 `error.rs`；不改写父 Cycle 已落地代码与既有测试断言（S1/S2 断言保持原样）
- First test: 沿用 `tests/aggregate_extension_test.rs::aggregate_over_is_named_rejected` 现存 S3 断言（形态 1，当前 RED，来源见 Starting point）；在该测试内追加形态 2 断言（`SELECT SUM(a) FROM t HAVING COUNT(*) OVER () > 0` → 出错、文案含 `OVER`+`aggregate`、SQLSTATE 42601），追加后先运行观察 RED（当前报 58000 非聚合列文案）。命令：`cargo test --test aggregate_extension_test aggregate_over_is_named_rejected -- --test-threads=1`
- GREEN condition: S1/S2/两条 S3 断言全绿
- Verification: 上述命令 + 整文件批 `cargo test --test aggregate_extension_test -- --test-threads=1` 全绿；失败含义：断言仍 RED → 核对插入点是否被引用分支之前的路径绕过，或存在未识别第三通路
- Stop when: 引用臂插入点无法覆盖某 S3 形态（说明存在调查事实之外的通路）→ 返回 Plan

### T2: SERIAL 与 GENERATED … AS IDENTITY 计划期点名拒绝

- Requirement/Scenario: R2、R3；S4、S5、S6
- Depends on: None
- Targets: `src/parser/planner/ddl_dml.rs::convert_data_type`（新增 `DataType::Custom` 分支）、`::extract_column_constraints`（新增 `ColumnOption::Generated` 臂）
- Current behavior: `id SERIAL` 建 STRING 列成功；`GENERATED ALWAYS/BY DEFAULT AS IDENTITY` 被忽略、列成普通可空 INT，建表成功
- Required behavior: `convert_data_type` 的 `DataType::Custom(type_name, _)` 分支：名字小写比较等于 `serial` → `PlanError::ParseError("Unsupported column type: SERIAL")`（42601）；其余 Custom 名维持 `Ok(ColumnType::String)` 兜底。`extract_column_constraints` 对 `ColumnOption::Generated` 按 `generated_as` 返回 `PlanError::UnsupportedConstraint("GENERATED ALWAYS AS IDENTITY")` 或 `"GENERATED BY DEFAULT AS IDENTITY"`（0A000）。SERIAL 建表零副作用（表不存在）
- Preserve: 未知 Custom 类型名的 String 兜底（回归断言：`CREATE TABLE u(x FOOBAR)` 仍成功建 STRING 列——如该拼写被 sqlparser 拒绝则实测选一个可达的未知类型名，以实测为准）；NOT NULL/UNIQUE/DEFAULT/CHECK/FK/DialectSpecific 既有臂逐字节不变（含 :1144-1148）
- Forbidden: 不把 SERIAL 映射为任何类型；不实现 IDENTITY 消费；不动 AUTOINCREMENT 的 DialectSpecific 臂（Iteration 001 才改）
- First test: `tests/planner_test.rs` 新增 `serial_column_type_is_named_rejected`（S4：`build_plan` 出错、文案含 `SERIAL`；附 `CREATE TABLE s(id SERIAL, b TEXT)` 后无 `CreateTable` 计划的结构断言，先例 :884 同文件风格）与 `generated_identity_is_named_rejected`（S5/S6 两变体、0A000）。先运行观察 RED（当前两用例建表成功）。命令：`cargo test --test planner_test -- --test-threads=1`
- GREEN condition: 新增用例绿；文件既有用例（含 :884 方言项拒绝、:178-198 五类型矩阵）不回归
- Verification: 上述命令；失败含义：Custom 分支未命中（SERIAL 解析产物与调查事实不符）时打印实际 DataType（`{:?}` 调试断言）并返回 Plan
- Stop when: `SERIAL` 的 sqlparser 解析产物不是 `DataType::Custom`，或 `Generated` 变体字段与 0.44 版本不符——返回 Plan

### T3: TEMP/TEMPORARY TABLE 计划期点名拒绝

- Requirement/Scenario: R4；S7、S8
- Depends on: None
- Targets: `src/parser/planner/mod.rs::build_plan`（`Statement::CreateTable` 解构补 `temporary` 并传参）、`src/parser/planner/ddl_dml.rs::build_create_table`（签名加 `temporary: bool`，参数序在 `clone` 之后；函数开头 CTAS 分支之前拒绝）
- Current behavior: `CREATE TEMP[ORARY] TABLE` 建普通表成功并持久化
- Required behavior: `temporary == true` → `PlanError::UnsupportedStatement("TEMPORARY TABLE")`（0A000）；`temporary == false` 行为逐字节不变（普通 CREATE、CTAS、LIKE、CLONE 各分支不受影响）
- Preserve: `TEMPORARY VIEW` 既有拒绝（:1833-1835）；CTAS/LIKE/CLONE 既有拒绝与消费；`build_create_table` 其余校验顺序不变（TEMP 检查位置不越过 `reject_attached_write`/视图重名即可，两者错误优先级无既有合同）
- Forbidden: 不实现临时表语义；不改视图路径；不新增检查点
- First test: `tests/planner_test.rs` 新增 `create_temp_table_is_named_rejected`：`CREATE TEMP TABLE tmp(a INT)` 与 `CREATE TEMPORARY TABLE` 两变体 → `build_plan` 出错、文案含 `TEMPORARY TABLE`；附无修饰 `CREATE TABLE` 仍成功的对照断言。先运行观察 RED（当前建表成功）。命令：`cargo test --test planner_test -- --test-threads=1`
- GREEN condition: 新增用例绿；`tests/ctas_test.rs`、`tests/cli_session_test.rs` 不回归
- Verification: 上述命令；失败含义：`temporary` 解构未命中（拼写形态与 bool 字段不符）→ 返回 Plan
- Stop when: sqlparser 对 `CREATE TEMP TABLE` 的 `temporary` 字段赋值与调查事实不符——返回 Plan

### T4: BLOB/DECIMAL PRIMARY KEY 拒绝与合同测试改写

- Requirement/Scenario: R5、R6；S9、S10
- Depends on: None
- Targets: `src/parser/planner/ddl_dml.rs::build_create_table`（删除 :1390-1394 的 `Decimal`/`Blob` 例外，:1388-1398 恢复为无条件 `data_type != ColumnType::Int` 拒绝）；`tests/decimal_blob_test.rs::blob_primary_key_is_reachable`（:454，改写）与 `::decimal_primary_key_is_reachable_without_index_key`（:276，改写）
- Current behavior: 两类主键建表成功；BLOB 值 `to_key()` 为 None、重复可插（COUNT=2）；DECIMAL 同
- Required behavior: `CREATE TABLE d(b BLOB PRIMARY KEY)` 与 `CREATE TABLE n(d DECIMAL(10,2) PRIMARY KEY)`（列级与表级 `PRIMARY KEY(b)` 两形态）报 `Unsupported constraint: NON-INTEGER PRIMARY KEY`（0A000）；建表零副作用。改写后的合同测试断言拒绝并保留「BLOB 值无键」的 `to_key()` 单元断言（该事实仍真，只是不可达于显式 PK）
- Preserve: 既有五类型拒绝矩阵（FLOAT/TEXT/BOOLEAN/DATE/TIMESTAMP）与 INTEGER 可达断言逐字节不变；DECIMAL/BLOB 非 PK 声明、写入、比较、读回全部不变（`tests/decimal_blob_test.rs` 其余用例）
- Forbidden: 不动 `to_key`/键编码；不给非 INT 主键开任何新通道；不改 `tests/decimal_blob_test.rs` 的非 PK 用例
- First test: 改写 `blob_primary_key_is_reachable` → `blob_primary_key_is_rejected`（断言 `CREATE TABLE t (b BLOB PRIMARY KEY)` 出错、文案含 `NON-INTEGER PRIMARY KEY`，且后续 `SELECT * FROM t` 报错）；DECIMAL 主键用例同型改写为 `decimal_primary_key_is_rejected`；补表级形态两断言。先运行观察 RED（改断言即 RED，当前建表成功）。命令：`cargo test --test decimal_blob_test -- --test-threads=1`
- GREEN condition: 改写用例绿；`tests/planner_test.rs` 五类型矩阵、`tests/constraint_enforcement_test.rs` 既有断言不回归
- Verification: 上述命令 + `cargo test --test constraint_enforcement_test -- --test-threads=1`；失败含义：拒绝矩阵误伤 INTEGER 形态 → 回看 :1388 附近 diff
- Stop when: 删除例外导致与 `415f0b5` 关联的其他用例失败且原因超出本 Task 范围——返回 Plan

**Invariants**

- 全部拒绝发生在计划期：不产生执行器副作用、不写目录、表不存在（S4/S7 的 42P01 断言）。
- 既有错误通道词表与 SQLSTATE 映射不改变（`src/parser/error.rs` 不修改；新文案使用既有变体）。
- 父 Cycle 已落地的 T1 入口检查与 S1/S2 断言保留原样；已交接 Cycle 文件不改写。
- 非目标的声明形态（AUTOINCREMENT、未知 Custom 类型、TEMP VIEW、五类型 PK 矩阵、UNIQUE 策略面）行为逐字节不变。
- 测试串行执行（`--test-threads=1`），不引入判定层或身份证明机制。
- 发现新的实质缺陷不就地修复：登记候选写入 Act Response（Experience Candidates），按 goal G2 路径处置。

**Acceptance**

- A1（R1/S1–S3）：三组形态——S1 纯聚合项、S2 混排项、S3 HAVING 两形态（规范名已注册/未注册）——聚合带 OVER 均报 42601 且文案含 `OVER`、`aggregate`，零行返回（父 Cycle T1 落地部分 + T1-R1）。
- A2（R2/S4）：SERIAL 报错点名 SERIAL，表不存在（T2）。
- A3（R3/S5–S6）：IDENTITY 两变体报 0A000 `Unsupported constraint: GENERATED …`（T2）。
- A4（R4/S7–S8）：TEMP/TEMPORARY TABLE 报 0A000 `Unsupported statement type: TEMPORARY TABLE`，无持久化（T3 计划级 + 下方 CLI 端到端两进程断言）。
- A5（R5–R6/S9–S10）：BLOB/DECIMAL 主键列级+表级报 `NON-INTEGER PRIMARY KEY`；改写后的合同测试全绿（T4）。
- A6（回归）：Iteration 000 验证边界内全部目标 0 failed（T1-R1、T2–T4 各自命令 + 受影响回归集）。
- 映射：A1→T1-R1/aggregate_extension_test；A2→T2/planner_test；A3→T2/planner_test；A4→T3/planner_test；A5→T4/decimal_blob_test；A6→全部。

**Verification**

- 逐 scenario 最简直接判定（全部自动命令，串行）：
  - S1–S3 → `cargo test --test aggregate_extension_test -- --test-threads=1`（含追加的 S3 形态 2 断言；文案与 SQLSTATE 断言）。
  - S4–S6、S8（计划级）→ `cargo test --test planner_test -- --test-threads=1`。
  - S9–S10 → `cargo test --test decimal_blob_test -- --test-threads=1` 与 `cargo test --test constraint_enforcement_test -- --test-threads=1`。
  - 受影响回归集追加批（一批一次调用）：`cargo test --test scalar_function_test --test aggregate_test --test aggregate_output_shape_test --test aggregate_extension_test --test planner_test --test decimal_blob_test --test constraint_enforcement_test --test executor_test --test ctas_test --test e2e_test -- --test-threads=1`。
  - 端到端（真实入口，完成判据一部分）：`cargo build --bin rtsql` 后以 `target/debug/rtsql` 逐一运行——S1 聚合 OVER、S3 两形态 HAVING（各一次 `:memory:` 调用，断言退出码非 0、文案含点名词与 `[SQLSTATE 42601]`）、S4 SERIAL、S5/S6 IDENTITY、S9/S10 BLOB/DECIMAL PK 各一次；S7 用临时目录文件库两进程：进程 1 `CREATE TEMPORARY TABLE tmp(a INT)` 失败后，进程 2 `SELECT * FROM tmp` 报 42P01。输入由命令行真实产生，断言用户实际所见（退出码、stderr/stdout 文本）。
  - 通过依据：每批 cargo 退出码 0 且 `test result:` 摘要 failed 计数为 0；CLI 各调用退出码与文本符合上列断言；输出长时只保留能判断结果的行。
- 沿用规则：父 Cycle 的 S1/S2 断言 GREEN 与 `scalar_function_test` 32/0 在覆盖未变化时直接沿用并注明来源；本 Cycle 修改 `aggregate.rs` 后，受影响批按本节真实重跑（此为计划内受影响回归集，非重复验证）。

**Gate 2 Readiness**

Gate 2 全部 PASS（2026-11-29）：Step 5 审查 11 项逐项通过（无 TBD/TODO；无未批准裁剪；本 Cycle 与 tasks.md Iteration Map（未改）、design D1（通道决定不变 + 修正注记）一致；Current-State Evidence 出自本轮 Plan Review 独立读码（b3de310）与父 Cycle 未失效实测，关键行号已逐一核对；四个执行依据（repair item + 三 task）完整含 Targets/行为/Preserve/Forbidden/First test/GREEN/Stop when；调用者、影响面与测试入口已定位（引用臂唯一插入点、OutputRow 不可达论证、注册面覆盖链）；无无关范围（A1 机制两点 + T2–T4 既有范围）；Iteration Map 不变且平衡审计不受影响、收尾分级沿用 Iteration 000 验证边界；Act 只读公共规则与本文件即可建立先行测试（T1-R1 First test 已存在可运行）；非实质未知项全部留在 Risks and Notes；验证直接判定且无身份机制/判定层）；RTM 无 Missing、无 Simplified（映射不变，T1 的 First test 承载扩展为既有断言 + 形态 2 追加断言）；设计闭合（修复点、错误通道、文案、SQLSTATE 均已定）；Persisted Evidence none。计划批准依据：goal 派发授权声明（Gate 2 检查点按注入范围视为批准，检查标准未降低）。无 BLOCKED、无 SKIPPED。

**Risks and Notes**

- OutputRow 模式的聚合 OVER 引用在入口检查后不可达，引用臂检查对该模式为防御性同语义守卫，无可观察行为面（非实质，已论证）。
- 非聚合查询 HAVING 静默忽略（`SELECT a FROM t HAVING COUNT(*) OVER () > 0`，SELECT 无聚合时走非聚合路径、HAVING 被忽略）为范围外既有缺陷，本 Cycle 不修复、断言不覆盖该形态；父 Cycle Plan Review 已报 Issue 候选。
- proposal S3 失败边界栏「当前按普通聚合执行」只对规范名匹配形态成立（Minor，父 Cycle Plan Review 已记录）；本 Cycle Investigation Facts 已载修正后现状，Act 以本文件为准。
- `SERIAL` 的 sqlparser 解析产物（`DataType::Custom`）为静态确认，未动态解析核对——First test RED 若矛盾即 Stop（T2 Stop when 已写明）。非阻塞。
- 未知 Custom 类型名的回归断言需实测选型（`FOOBAR` 是否可达兜底分支不确定）；非实质选择，留给 Act 以实测为准（T2 Preserve 已写明判定方式）。
- 本 Cycle 无 `required` Persisted Evidence：命令、结果与符号写入 Act Response 即可（Mode: none）。
- Act Response 的 Experience Candidates 记录发现的实质缺陷候选（G2 路径）；普通测试失败与 Minor finding 不登记。

## Act Response

- Status: （Act 填写）

### 实际改动

（Act 填写）

### 与计划的偏差

（Act 填写；没有则整节省略）

### 阻塞交接

（正常完成整节省略）

### 自检

（Act 填写；没有发现则整节省略）

### 验证

（Act 填写）

### Experience Candidates

（没有候选时整节省略）

### 未解决问题

（没有则整节省略）

## Plan Review

- Review Result: pending

（Plan 填写）
