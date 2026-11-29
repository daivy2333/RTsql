# Iteration 000 / Cycle 000: 四种静默声明计划期点名拒绝

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T1, T2, T3, T4（change `tasks.md` Iteration 000）
- Inherited scope: MS61 Scope 与 Non-goals（`proposal.md`）；design D1–D4 四项拒绝决定；既有错误通道词表与 SQLSTATE 映射保持。
- Excluded scope: 自增生效（Iteration 001）、系统表（002）、全量回归（003）；窗口函数/键编码/CHECK/临时表实现/ADD COLUMN 约束（MS61 Non-goals）；无关代码清理。

**Objective**

五组声明（聚合带 OVER、SERIAL、GENERATED … AS IDENTITY 两变体、TEMP/TEMPORARY TABLE、BLOB/DECIMAL 主键）全部在计划期点名拒绝，零副作用；BLOB/DECIMAL 主键的「接受但从不执行」路径关闭，固定现状的合同测试改写为目标行为。验收即 proposal S1–S10 的计划级与 CLI 级判定。

**Investigation Facts**

- Starting point: change 分支基点 master `6e7884e`（与 ISS50–ISS53 复现所用的 `7678ad8` 之间只有文档提交，`src/` 无变化；issues 内 2026-11-29 的命令行实测结论可沿用为本 Cycle 的变更前行为证据，覆盖范围未变化）。变更前行为：聚合带 OVER 静默降级为普通聚合（`SELECT COUNT(*) OVER (PARTITION BY b) FROM t` 返回 1 行 `[3]`）；SERIAL 建成 STRING 列；IDENTITY 被忽略成普通可空 INT；TEMP 表按普通表持久化；BLOB/DECIMAL 主键接受但值无键、重复可插。构建/测试命令按 `.agents/runbooks/m19-batched-full-regression.md`（串行、批内 `--test-threads=1`）。
- Current-State Evidence:
  - 聚合注册全部入口经 `extract_aggregate_func`（`src/parser/planner/aggregate.rs:745`）：`query.rs:1774`（UnnamedExpr 直取）、`query.rs:1816`（ExprWithAlias 直取）、`aggregate.rs:620`（`register_aggregate_calls`；消费点 `query.rs:1790/1830/1866` = 嵌入表达式 / SELECT 项 / ORDER BY 预扫描）。聚合按名识别 `is_aggregate_expr`（`aggregate.rs:468-473`，COUNT/SUM/AVG/MIN/MAX/GROUP_CONCAT）。标量函数 OVER 拒绝先例：`aggregate.rs:201-206`（`PlanError::ParseError`，文案 `OVER (window function) is not supported for scalar function '{}'`，42601）与 `expression.rs:609-611`。错误通道映射：`src/parser/error.rs:153-172`（ParseError→42601、UnsupportedConstraint→0A000、UnsupportedStatement→0A000、TableNotFound→42P01）。
  - SERIAL：`convert_data_type`（`ddl_dml.rs:1040-1113`）无 Custom 分支，`SERIAL` 经 sqlparser 0.44 GenericDialect 解析为 `DataType::Custom(ObjectName([Ident("SERIAL")]), [])`（sqlparser `parser/mod.rs:6249-6257` 兜底；SERIAL 非关键词，`keywords.rs` 无该词），落入 `_ => Ok(ColumnType::String)`。
  - IDENTITY：`GENERATED [ALWAYS|BY DEFAULT] AS IDENTITY` 解析为 `ColumnOption::Generated { generated_as: GeneratedAs::Always | ByDefault, .. }`（sqlparser `parser/mod.rs:4907-4960`）；`extract_column_constraints`（`ddl_dml.rs:1116-1156`）逐 option 匹配 NotNull/Unique/Default、点名拒绝 Check/ForeignKey/DialectSpecific，`Generated` 落 `_ => {}` 被忽略。AUTOINCREMENT = `ColumnOption::DialectSpecific(vec![AUTOINCREMENT])`（现行拒绝臂 :1144-1148，Iteration 001 改为消费，本 Cycle 不动它）。
  - TEMP：`build_plan` 的 `Statement::CreateTable` 解构（`src/parser/planner/mod.rs:522-537`）未取 `temporary` 字段；`build_create_table`（`ddl_dml.rs:1255` 起）不读它。`TEMPORARY VIEW` 先例：`build_create_view` :1833-1835 `UnsupportedStatement("TEMPORARY VIEW")`。sqlparser GenericDialect 将 TEMP/TEMPORARY 折叠为 `CreateTable.temporary: bool`。
  - BLOB/DECIMAL PK：`build_create_table` :1388-1399 显式 PK 非 INT 拒绝，例外 `!matches!(pk_def.data_type, ColumnType::Decimal { .. } | ColumnType::Blob)`；例外由 `415f0b5` 引入，`tests/decimal_blob_test.rs:453-476` `blob_primary_key_is_reachable` 把「BLOB PK 值无键」固定为合同，:279 附近有 DECIMAL PK 用例。既有五类型拒绝矩阵：`tests/planner_test.rs:178-198`（`NON-INTEGER PRIMARY KEY` 文案断言）；AUTOINCREMENT 拒绝断言 `tests/planner_test.rs:884`；标量 OVER 拒绝测试先例 `tests/scalar_function_test.rs:96-105`。
  - 测试入口：`cargo test --test <name> -- --test-threads=1`（定向）；集成测试为 `tests/*.rs` 独立二进制；`parse_sql(&stmts)` + `PlanBuilder::build_plan` 计划级测试先例见 `tests/planner_test.rs` 文件头用法。
- Code and Critical Path: 一条语句的建表路径 = `parse`（sqlparser）→ `pipeline::plan_stage` 通用臂（DDL 不进 plan cache、不注册表）→ `PlanBuilder::build_plan`（`mod.rs:483`）→ `Statement::CreateTable` 臂 → `build_create_table`（类型转换 → 约束提取 → DEFAULT 校验 → PK 提取 → 类型门 :1388 → 表级约束拒绝 :1403 → UNIQUE 策略 :1421 → `PhysicalPlan::CreateTable`）。查询聚合路径 = `build_query` → SELECT 项角色分类（`query.rs:1766-1855`）→ `extract_aggregate_func`/`register_aggregate_calls` → Aggregate 计划。DDL 拒绝发生在计划期 ⇒ 零执行器副作用、零目录写入，错误经 pipeline 漏斗携带 SQLSTATE 到 CLI 渲染（` [SQLSTATE xxxx]`）。

**Task Definitions**

### T1: 聚合函数带 OVER 计划期点名拒绝

- Requirement/Scenario: R1；S1、S2、S3
- Depends on: None
- Targets: `src/parser/planner/aggregate.rs::extract_aggregate_func`（入口处）
- Current behavior: 聚合带 OVER 注册成功，查询按普通聚合执行（S1 返回 1 行；S2 走 `Non-aggregated column` 通道；S3 HAVING 正常消费）
- Required behavior: `extract_aggregate_func` 对 `f.over.is_some()` 返回 `PlanError::ParseError(format!("OVER (window function) is not supported for aggregate function '{}'", name))`（`{NAME}` 为大写聚合名）；SQLSTATE 42601；零行返回。标量函数路径 :201-206 不变。
- Preserve: 五聚合与 GROUP_CONCAT 的既有解析（DISTINCT、参数校验）逐字节不变；`is_aggregate_expr` 分类函数不改（多处消费其布尔语义）；HAVING/ORDER BY 既有错误通道文案不变。
- Forbidden: 不新增计划变体或检查点；不改执行器；不改 GROUP_CONCAT 参数解析。
- First test: `tests/aggregate_extension_test.rs` 新增 `aggregate_over_is_named_rejected`（S1 形态：建表插数后 `SELECT COUNT(*) OVER (PARTITION BY b) FROM t`，断言 `execute_sql` 出错、`err.message` 含 `OVER` 且含 `aggregate`、SQLSTATE 42601）；同文件补 S2（SELECT 混排项）与 S3（HAVING）两断言。先运行观察 RED（当前 S1 返回行、S2 报 Non-aggregated column）。命令：`cargo test --test aggregate_extension_test -- --test-threads=1`。
- GREEN condition: 新增三断言全绿；`tests/scalar_function_test.rs`、`tests/aggregate_test.rs`、`tests/aggregate_output_shape_test.rs` 既有用例不回归。
- Verification: 上述命令 + `cargo test --test scalar_function_test -- --test-threads=1`；失败含义：断言失败即拒绝面未覆盖到对应注册入口，回到 Current-State Evidence 核对该入口是否绕过 `extract_aggregate_func`。
- Stop when: 出现「某注册入口不经过 `extract_aggregate_func`」（与调查事实矛盾）或错误通道与既有测试断言冲突——返回 Plan。

### T2: SERIAL 与 GENERATED … AS IDENTITY 计划期点名拒绝

- Requirement/Scenario: R2、R3；S4、S5、S6
- Depends on: None
- Targets: `src/parser/planner/ddl_dml.rs::convert_data_type`（新增 `DataType::Custom` 分支）、`::extract_column_constraints`（新增 `ColumnOption::Generated` 臂）
- Current behavior: `id SERIAL` 建 STRING 列成功；`GENERATED ALWAYS/BY DEFAULT AS IDENTITY` 被忽略、列成普通可空 INT，建表成功
- Required behavior: `convert_data_type` 的 `DataType::Custom(type_name, _)` 分支：名字小写比较等于 `serial` → `PlanError::ParseError("Unsupported column type: SERIAL")`；其余 Custom 名维持 `Ok(ColumnType::String)` 兜底。`extract_column_constraints` 对 `ColumnOption::Generated` 按 `generated_as` 返回 `PlanError::UnsupportedConstraint("GENERATED ALWAYS AS IDENTITY")` 或 `"GENERATED BY DEFAULT AS IDENTITY"`（0A000）。SQLSTATE 断言可用 `err.sqlstate`（CLI 输出行尾 `[SQLSTATE 0A000]` 或 SqlError 面）。
- Preserve: 未知 Custom 类型名的 String 兜底（回归断言：`CREATE TABLE u(x FOOBAR)` 仍成功建 STRING 列——如该拼写被 sqlparser 拒绝则选一个实际可达的未知类型名，以实测为准）；NOT NULL/UNIQUE/DEFAULT/CHECK/FK/方言项既有臂逐字节不变；`Int(_) | Int4(_) | ...` 既有分支不变。
- Forbidden: 不把 SERIAL 映射为任何类型；不实现 IDENTITY 消费；不动 AUTOINCREMENT 的 DialectSpecific 臂（Iteration 001 才改）。
- First test: `tests/planner_test.rs` 新增 `serial_column_type_is_named_rejected`（S4：`build_plan` 出错、文案含 `SERIAL`；附 `CREATE TABLE s(id SERIAL, b TEXT)` 后无 `CreateTable` 计划的结构断言，先例 :884 同文件风格）与 `generated_identity_is_named_rejected`（S5/S6 两变体、0A000）。先运行观察 RED（当前两用例建表成功）。命令：`cargo test --test planner_test -- --test-threads=1`。
- GREEN condition: 新增用例绿；文件既有用例（含 :884 方言项拒绝、五类型 PK 矩阵）不回归。
- Verification: 上述命令；失败含义：Custom 分支未命中（SERIAL 解析产物与调查事实不符）时打印实际 DataType（`{:?}` 调试断言或 `err.message`）并返回 Plan。
- Stop when: `SERIAL` 的 sqlparser 解析产物不是 `DataType::Custom`，或 `Generated` 变体字段与 0.44 版本不符——返回 Plan。

### T3: TEMP/TEMPORARY TABLE 计划期点名拒绝

- Requirement/Scenario: R4；S7、S8
- Depends on: None
- Targets: `src/parser/planner/mod.rs::build_plan`（`Statement::CreateTable` 解构补 `temporary` 并传参）、`src/parser/planner/ddl_dml.rs::build_create_table`（签名加 `temporary: bool`，参数序在 `clone` 之后；函数开头 CTAS 分支之前拒绝）
- Current behavior: `CREATE TEMP[ORARY] TABLE` 建普通表成功并持久化
- Required behavior: `temporary == true` → `PlanError::UnsupportedStatement("TEMPORARY TABLE")`（0A000）；`temporary == false` 行为逐字节不变（普通 CREATE、CTAS、LIKE、CLONE 各分支不受影响）。
- Preserve: `TEMPORARY VIEW` 既有拒绝（:1833）；CTAS/LIKE/CLONE 既有拒绝与消费；`build_create_table` 其余校验顺序不变（附加写拒绝、视图重名在 TEMP 检查之前或之后不影响可观察结果——按最小 diff 放在函数体第一行检查之前不越过 `reject_attached_write`/视图重名即可，两者错误优先级无既有合同）。
- Forbidden: 不实现临时表语义；不改视图路径；不新增检查点。
- First test: `tests/planner_test.rs` 新增 `create_temp_table_is_named_rejected`：`parse_sql("CREATE TEMP TABLE tmp(a INT)")` 与 `CREATE TEMPORARY TABLE` 两变体 → `build_plan` 出错、文案含 `TEMPORARY TABLE`；附 `CREATE TEMP TABLE` 计划为 `Err` 且 `CREATE TABLE`（无修饰）仍成功的对照断言。先运行观察 RED（当前建表成功）。命令：`cargo test --test planner_test -- --test-threads=1`。
- GREEN condition: 新增用例绿；`tests/ctas_test.rs`、`tests/cli_session_test.rs`（`.schema` DDL 复用 `create_table_sql`，不走本臂）不回归。
- Verification: 上述命令；失败含义：`temporary` 解构未命中（拼写形态与 bool 字段不符）→ 返回 Plan。
- Stop when: sqlparser 对 `CREATE TEMP TABLE` 的 `temporary` 字段赋值与调查事实不符——返回 Plan。

### T4: BLOB/DECIMAL PRIMARY KEY 拒绝与合同测试改写

- Requirement/Scenario: R5、R6；S9、S10
- Depends on: None
- Targets: `src/parser/planner/ddl_dml.rs::build_create_table`（删除 :1390-1394 的 `Decimal`/`Blob` 例外，:1388-1399 恢复为无条件 `data_type != ColumnType::Int` 拒绝）；`tests/decimal_blob_test.rs::blob_primary_key_is_reachable`（改写）与 :279 附近 DECIMAL PK 用例（改写）
- Current behavior: 两类主键建表成功；BLOB 值 `to_key()` 为 None、重复可插（COUNT=2）；DECIMAL 同
- Required behavior: `CREATE TABLE d(b BLOB PRIMARY KEY)` 与 `CREATE TABLE n(d DECIMAL(10,2) PRIMARY KEY)`（列级与表级 `PRIMARY KEY(b)` 两形态）报 `Unsupported constraint: NON-INTEGER PRIMARY KEY`（0A000）；建表零副作用。改写后的合同测试断言拒绝并保留「BLOB 值无键」的 `to_key()` 单元断言（该事实仍真，只是不可达于显式 PK）。
- Preserve: 既有五类型拒绝矩阵（FLOAT/TEXT/BOOLEAN/DATE/TIMESTAMP）与 INTEGER 可达断言逐字节不变；DECIMAL/BLOB 非 PK 声明、写入、比较、读回全部不变（`tests/decimal_blob_test.rs` 其余用例）。
- Forbidden: 不动 `to_key`/键编码；不给非 INT 主键开任何新通道；不改 tests/decimal_blob_test.rs 的非 PK 用例。
- First test: 改写 `blob_primary_key_is_reachable` → `blob_primary_key_is_rejected`（断言 `CREATE TABLE t (b BLOB PRIMARY KEY)` 出错、文案含 `NON-INTEGER PRIMARY KEY`，且后续 `SELECT * FROM t` 报错）；DECIMAL 主键用例同型改写为 `decimal_primary_key_is_rejected`；补表级形态两断言。先运行观察 RED（当前建表成功）。命令：`cargo test --test decimal_blob_test -- --test-threads=1`。
- GREEN condition: 改写用例绿；`tests/planner_test.rs` 五类型矩阵、`tests/constraint_enforcement_test.rs:746` 既有断言不回归。
- Verification: 上述命令 + `cargo test --test constraint_enforcement_test -- --test-threads=1`；失败含义：拒绝矩阵误伤 INTEGER 形态 → 回看 :1388 附近 diff。
- Stop when: 删除例外导致与 `415f0b5` 关联的其他用例失败且原因超出本 Task 范围——返回 Plan。

**Invariants**

- 全部拒绝发生在计划期：不产生执行器副作用、不写目录、表不存在（S4/S7 的 42P01 断言）。
- 既有错误通道词表与 SQLSTATE 映射不改变（`src/parser/error.rs` 不修改；新文案使用既有变体）。
- 非目标的声明形态（AUTOINCREMENT、未知 Custom 类型、TEMP VIEW、五类型 PK 矩阵、UNIQUE 策略面）行为逐字节不变。
- 测试串行执行（`--test-threads=1`），不引入判定层或身份证明机制。
- 发现新的实质缺陷不就地修复：登记候选写入 Act Response（Experience Candidates），按 goal G2 路径处置。

**Acceptance**

- A1（R1/S1–S3）：三形态聚合 OVER 均报 42601 且文案含 `OVER`、`aggregate`（T1 验证）。
- A2（R2/S4）：SERIAL 报错点名 SERIAL，表不存在（T2）。
- A3（R3/S5–S6）：IDENTITY 两变体报 0A000 `Unsupported constraint: GENERATED …`（T2）。
- A4（R4/S7–S8）：TEMP/TEMPORARY TABLE 报 0A000 `Unsupported statement type: TEMPORARY TABLE`，无持久化（T3 计划级 + 下方 CLI 端到端两进程断言）。
- A5（R5–R6/S9–S10）：BLOB/DECIMAL 主键列级+表级报 `NON-INTEGER PRIMARY KEY`；改写后的合同测试全绿（T4）。
- A6（回归）：Iteration 000 验证边界内全部目标 0 failed（T1–T4 各自命令 + 受影响回归集）。
- 映射：A1→T1/aggregate_extension_test；A2→T2/planner_test；A3→T2/planner_test；A4→T3/planner_test；A5→T4/decimal_blob_test；A6→全部。

**Verification**

- 逐 scenario 最简直接判定（全部自动命令，串行）：
  - S1–S3 → `cargo test --test aggregate_extension_test -- --test-threads=1`（新用例断言错误文案与 SQLSTATE）。
  - S4–S6、S8（计划级）→ `cargo test --test planner_test -- --test-threads=1`。
  - S9–S10 → `cargo test --test decimal_blob_test -- --test-threads=1` 与 `cargo test --test constraint_enforcement_test -- --test-threads=1`。
  - 受影响回归集追加批：`cargo test --test scalar_function_test --test aggregate_test --test aggregate_output_shape_test --test aggregate_extension_test --test planner_test --test decimal_blob_test --test constraint_enforcement_test --test executor_test --test ctas_test --test e2e_test -- --test-threads=1`（一批一次调用）。
  - 端到端（真实入口，完成判据一部分）：`cargo build --bin rtsql` 后以 `target/debug/rtsql` 逐一运行——S1 聚合 OVER、S4 SERIAL、S5/S6 IDENTITY、S9/S10 BLOB/DECIMAL PK 各一次 `:memory:` 调用，断言退出码非 0、错误文本含点名词与 `[SQLSTATE …]`；S7 用临时目录文件库两进程：进程 1 `CREATE TEMPORARY TABLE tmp(a INT)` 失败后，进程 2 `SELECT * FROM tmp` 报 42P01（表不存在）。输入由命令行真实产生，断言用户实际所见（退出码、stderr/stdout 文本）。
  - 通过依据：每批 cargo 退出码 0 且 `test result:` 摘要 failed 计数为 0；CLI 各调用退出码与文本符合上列断言；输出长时只保留能判断结果的行。
- Gate 4 判定基于上述真实运行；沿用 ISS50–ISS53 的变更前实测作为 RED 依据时在 Act Response 注明来源。

**Gate 2 Readiness**

Gate 2 全部 PASS（2026-11-29）：Step 5 审查 11 项逐项通过（无 TBD/TODO、无未批准裁剪、tasks/design/Cycle 三者一致、Current-State Evidence 出自当次读码与 ISS50–ISS53 未失效实测、四任务执行依据完整、调用者/影响面/测试入口已定位、无无关范围、Iteration Map 覆盖 T1–T7 且平衡审计与收尾分级明确、Act 只读公共规则与本文件即可建立先行测试、非实质未知项全部留在 Risks and Notes、验证直接判定且无身份机制/判定层）；RTM 无 Missing、无 Simplified；设计闭合（错误通道、文案、SQLSTATE、校验顺序均已定）；Persisted Evidence none。计划批准依据：goal 派发授权声明（Gate 1/Gate 2 检查点按注入范围视为批准，检查标准未降低）。无 BLOCKED、无 SKIPPED。

**Risks and Notes**

- `SERIAL` 的 sqlparser 解析产物（`DataType::Custom`）与 `Generated` 变体形状依据 sqlparser 0.44.0 源码（`parser/mod.rs:4907-4960`、`:6249-6257`）静态确认，未动态解析核对——First test RED 若与此矛盾即 Stop（Task T2/T3 已写明返回 Plan 条件）。非阻塞。
- `CREATE TEMP TABLE` 是否也被其他语句形态（如 `CREATE GLOBAL TEMPORARY`）触发：`temporary` 布尔位覆盖所有 TEMP 拼写，拒绝文案统一 `TEMPORARY TABLE`，可接受。
- 未知 Custom 类型名的回归断言需要实测选型（`FOOBAR` 是否可达兜底分支不确定）；非实质选择，留给 Act 以实测为准（Preserve 已写明判定方式）。
- 本 Iteration 无 `required` Persisted Evidence：命令、结果与符号写入 Act Response 即可（Mode: none）。
- Act Response 的 Experience Candidates 记录发现的实质缺陷候选（G2 路径）；普通测试失败与 Minor finding 不登记。

## Act Response

- Status: blocked

### 阻塞交接（Gate 5：Task Definition 无法覆盖达成既有 Acceptance 所需的工作）

**发现位置**：T1（聚合带 OVER 计划期点名拒绝）First test 的 S3 断言 → GREEN condition「新增三断言全绿」；Gate 3 自检发现 S3 无法达成，Gate 4 不通过，命中 Gate 5。

**Plan 预期与实际情况对比**

Plan 预期：`extract_aggregate_func` 入口检查即可覆盖 S1–S3 三形态（Investigation Facts 把聚合消费面定位在注册入口 `query.rs:1774/1816` 与 `register_aggregate_calls`（`aggregate.rs:620`，消费点 `query.rs:1790/1830/1866` = 嵌入表达式 / SELECT 项 / ORDER BY 预扫描），三者全部经 `is_aggregate_expr` 门控走 `extract_aggregate_func`）。

实际：HAVING 子句中的聚合带 OVER 走的是**引用解析**路径，不经过 `extract_aggregate_func`：

- `build_having`（`src/parser/planner/aggregate.rs:48-97`）→ `compile_aggregate_row_expr` 的 `Expr::Function` 聚合引用臂（`aggregate.rs:147-170`）：`is_aggregate_expr` 为真时按 `aggregate_ref_result_column`（`aggregate.rs:490`）取规范名，在已注册输出列中查找；OVER 字段被忽略。HAVING 内容不注册、不预扫描。
- 该路径产生两个实测形态（2026-11-29 本 Cycle 实测，命令见下）：
  1. 规范名匹配形态 `SELECT COUNT(*) FROM t HAVING COUNT(*) OVER (PARTITION BY v) > 0`：OVER 被忽略、静默消费，返回 1 行 `[[3]]`——ISS50/R1 缺陷类（静默降级）经 HAVING 仍然可达。
  2. proposal S3 原形 `SELECT SUM(a) FROM t HAVING COUNT(*) OVER () > 0`：报 `HAVING references non-aggregated column: count_star`，SQLSTATE **58000**——是拒绝但通道与文案均不符合 A1（要求 42601、文案含 `OVER` 与 `aggregate`）。
- 另注（现状描述偏差）：proposal S3 的 RED 栏「当前按普通聚合执行」与形态 2 的实测不符；该描述只对形态 1（规范名匹配）成立。

**影响**：Task Definition 为 T1 命名的唯一代码目标 `extract_aggregate_func`（入口处）的检查已实现并使 S1/S2 达成，但结构上无法触及 S3 任一形态；A1 的三形态判定缺 S3，T1 GREEN condition 不满足。达成 A1 需要在 T1 Targets 之外的位置（`compile_aggregate_row_expr` 聚合引用臂或 `aggregate_ref_result_column`，同文件）新增点名拒绝——该符号超出 Task Definition 变更范围，且 T1 Forbidden「不新增计划变体或检查点」涉及边界调整，按派发授权视为未批准；Act 不自行补全 Plan 遗漏的设计。供 Plan 参考：同函数内 `aggregate.rs:201-206` 标量函数 OVER 点名拒绝是同型先例（`ParseError`，文案 `OVER (window function) is not supported for … '{}'`，42601）；`is_aggregate_expr` 分类函数不可改（T1 Preserve）。

**任务状态**：T1 部分完成（先行测试已建立，S1/S2 断言 GREEN、S3 断言 RED 即阻塞现场）；T2、T3、T4 未开始（未触碰任何相关代码与测试）；受影响回归批与 CLI 端到端未执行（阻塞即停）。

**修改文件与工作区状态**（分支 `changes/ms61-sql-declarations-and-system-tables`）：

- `src/parser/planner/aggregate.rs`：`extract_aggregate_func` 入口（`Expr::Function` 臂 name 计算后、GROUP_CONCAT DISTINCT 检查前）新增 `f.over.is_some()` → `PlanError::ParseError("OVER (window function) is not supported for aggregate function '{}'", 42601)`；其余逐字节不变。
- `tests/aggregate_extension_test.rs`：新增 `aggregate_over_is_named_rejected`（S1 断言：出错、文案含 `OVER`+`aggregate`、SQLSTATE 42601；S2 断言同型；S3 断言同型——当前 RED）。

**已通过的 Gate 与验证记录**（真实运行，串行 `--test-threads=1`）：

- 先行测试 RED（实现前）：`cargo test --test aggregate_extension_test aggregate_over_is_named_rejected -- --test-threads=1` → FAILED，S1 返回 `QueryResult { rows: [[Number(3)]] }`（与 Plan 预期 RED 及 ISS50 现状一致）。
- 实现后：同命令 → S1/S2 断言通过，S3 断言 FAILED（`error_msg` 收到 `QueryResult { rows: [[Number(3)]] }`）——阻塞现场。整文件批 `cargo test --test aggregate_extension_test -- --test-threads=1` → `test result: FAILED. 39 passed; 1 failed`（唯一 failed 即本用例 S3 断言，既有用例零回归）。
- `cargo test --test scalar_function_test -- --test-threads=1` → `ok. 32 passed; 0 failed`（标量函数 OVER 拒绝先例与既有面不回归，Preserve 保持）。
- CLI 实测（`target/debug/rtsql :memory:`，多语句一次调用）：`CREATE TABLE t(a INT, b INT); INSERT …; SELECT SUM(a) FROM t HAVING COUNT(*) OVER () > 0` → 退出码 3，第三条报 `"HAVING references non-aggregated column: count_star"`，`"sqlstate":"58000"`。

**Evidence**：`act-added / BLOCKED` Evidence：None required（偏差可由上述命令单步复现，Act Response 已含全部判定性输出）。

**恢复条件**：Plan 对 S3 修复点给出执行依据（目标符号、错误通道、Preserve/Forbidden 相应调整）并创建 rework/replan Cycle 后继续；届时本用例的 S1/S2 断言（已 GREEN）与 S3 断言（RED 判据）覆盖未变化，可作为先行测试直接沿用；T2–T4 依据不变，从其各自 First test 的 RED 观察起步。

**Experience Candidates**：None（S3 缺口属当前 change 范围内的计划问题，按阻塞交接处置，不构成范围外 Issue 候选）。

**未解决问题**：S3 的修复位置与 Preserve/Forbidden 边界调整（返回 Plan 决策）；A1 在 S3 修复前不可判定；A2–A6 未验证。

## Plan Review

- Review Result: rework-required

**Findings**

独立检查（b3de310 完整 diff + 相关代码读码，不以 Act 自检代替）：

1. Act Response 声明与代码一致，无 Act 偏离：
   - diff 仅 `src/parser/planner/aggregate.rs`（+8：`extract_aggregate_func` 入口 `f.over.is_some()` → `ParseError`，文案/通道与 T1 Required behavior 逐字一致，位置在 name 计算后、GROUP_CONCAT DISTINCT 检查前）与 `tests/aggregate_extension_test.rs`（+52：`aggregate_over_is_named_rejected`，S1 断言出错+文案+42601、S2 混排项、S3 规范名匹配形态）；Act Response 同轮入库；T2–T4 相关文件零改动；工作区干净（HEAD = b3de310）。
   - Preserve 保持核实：`is_aggregate_expr`（aggregate.rs:468-473）、标量 OVER 先例（:201-206）未动。
   - S3 缺口核实：HAVING 在 query.rs:2725-2733 直接进 `build_having`（aggregate.rs:48-95）→ `compile_aggregate_row_expr`（:117）聚合引用臂（:144-168）：`is_aggregate_expr` 为真即按 `aggregate_ref_result_column`（:490-534，`COUNT(*)`→`count_star`）在已注册规范名中查找，`f.over` 全程无人消费——规范名命中 → OVER 静默消费返回行（形态 1，测试内 S3 断言 RED 现场）；未命中 → `HavingNonAggregatedReference`（error.rs:119/:219 → 58000，形态 2 = proposal S3 原形）。聚合清单只来自 SELECT 项分类（query.rs:1772-1855）与 ORDER BY 键预扫描（:1863-1874）；HAVING 内容不注册、不预扫描。Act 的阻塞交接、两形态实测、修复方向建议全部成立。
2. 阻塞 A1 的偏差，分类 **Plan 错误**：本 Cycle Plan Context 的调查事实把 HAVING 聚合通路定位在 `register_aggregate_calls` 注册预扫描（称 query.rs 消费点含 HAVING；实际 :1790/:1830 为 UnnamedExpr/ExprWithAlias 嵌入表达式、:1866 为 ORDER BY），导致 T1 为 S3 指定了结构性不可达的目标符号。Act 正确按 Gate 5 停止、未越权补设计——处置符合执行约束。
3. 非阻塞 Minor：proposal S3 失败边界栏「当前按普通聚合执行」只对形态 1（规范名匹配）成立；proposal 原形（`SUM(a)` SELECT + `COUNT(*)` HAVING）实际报 `HAVING references non-aggregated column: count_star`（58000）。A1 目标行为不变，proposal 不改写（Gate 1 已批准产物）；修正后的现状观察已自包含写入后继 Cycle 的 Investigation Facts，Act 以该文件为准。
4. 新证据（范围外实质缺陷 → **Issue 候选，只报告不登记**）：非聚合查询的 HAVING 被静默忽略——本 Review 于 b3de310 定向实测（`./target/debug/rtsql :memory:`）：`SELECT a FROM t HAVING COUNT(*) > 0`（建表 3 行后）返回全部 3 行、退出码 0；`HAVING COUNT(*) OVER () > 0` 同面。与 OVER 无关（无 OVER 同样忽略），成因是聚合清单仅由 SELECT 项/ORDER BY 键注册决定、非聚合分支不消费 `select.having`（query.rs:2468 起 wrap 条件、非聚合臂不触及 having）。超出 A1/R1 场景定义（S1–S3 的 SELECT 均含聚合），不在本 change Iteration 000 修复；建议后续由 experience-recorder 登记。
5. design D1 修正：拒绝通道决定（ParseError 42601、该文案）不受影响并自然延伸到引用臂；其「单点覆盖全部入口」机制描述被本轮实测纠正——已在 design.md D1 追加带日期修正注记（决定字段不动，属事实修正非设计变更）。

**Acceptance Gaps**

- A1（R1/S1–S3）：S3 两形态均未满足「报 42601 且文案含 OVER、aggregate」。证据：`tests/aggregate_extension_test.rs::aggregate_over_is_named_rejected` S3 断言 RED（形态 1 收到 rows [[3]]）；CLI 实测 proposal 原形报 58000 `HAVING references non-aggregated column: count_star`（来源：父 Cycle Act Response 阻塞交接，b3de310 本会话真实运行；覆盖未变化——HEAD 未动、工作区干净）。
- A2–A6：未执行（T2–T4 未开始）。非缺口，属本 Iteration 既有任务，由后继 Cycle 携带完成，执行依据不变。

**Evidence**

- 代码（本 Review 独立读码，行号逐一核对）：aggregate.rs :37-44/:48-95/:117-168/:201-206/:468-473/:490-534/:617-660/:745-754；query.rs :1772-1874/:2468/:2680-2689/:2725-2733/:2840-2870；error.rs :119/:153-172/:219；ddl_dml.rs :1040/:1116/:1144-1148/:1255/:1388-1398/:1833-1835；mod.rs :522-537；tests/decimal_blob_test.rs :276/:454；tests/planner_test.rs :178-198/:884。
- git 只读核对：提交链 6e7884e → 52551ce → b3de310；b3de310 diff 限 3 文件；工作区干净。
- 沿用验证（来源：Act Response 阻塞交接，b3de310）：先行测试 RED（S1 rows [[3]]）；实现后 aggregate_extension_test 39 passed / 1 failed（唯一 failed 即 S3 断言）；scalar_function_test 32 passed / 0 failed；CLI S3 原形退出码 3、58000。
- 新增定向检查（本 Review）：CLI 非聚合 HAVING 忽略探针两次（见 Findings 4）——Act 未覆盖的检查，Plan 补跑。

**Follow-up Decision**

创建 rework Cycle（`iterations/000-initial/001-rework.md`，Status: ready）：

- A1 缺口源于执行依据为 S3 指定了不可达目标符号（Plan 错误），需新的 Current-State Evidence、repair item（T1-R1：`compile_aggregate_row_expr` 聚合引用臂开头 OVER 检查，同文案同 42601）、调整 T1 Forbidden（「不新增检查点」按单点插入放行）并重新 Gate 2——超出当前 Cycle 修复边界（› iteration-planning Review 分类第 2 行）。
- 不走 replan：A1、Iteration Map、需求与验证方式均不变；design 拒绝通道决定不变（仅追加事实修正注记）。本 Acceptance gap 的第一次计划修正，正常创建 rework。
- 沿用安排：父 Cycle 落地的 T1 入口检查保留为 A1 机制第一检查点；S1/S2 断言 GREEN 沿用；现存 S3 断言（RED）即 T1-R1 先行测试；T2–T4 执行依据原样重述于后继 Cycle（自包含），从各自 First test 的 RED 观察起步。

**Iteration Plan Update**

（省略——rework 不修改 Iteration Map）

**Next Cycle**

`.agents/changes/ms61-sql-declarations-and-system-tables/iterations/000-initial/001-rework.md`

**Next Iteration**

None（Iteration 000 未完成，不展开后继 Iteration）
