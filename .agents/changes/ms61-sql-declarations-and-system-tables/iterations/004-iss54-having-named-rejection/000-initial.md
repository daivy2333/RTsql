# Iteration 004 / Cycle 000: 非聚合查询 HAVING 点名拒绝（ISS54 增补）

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T8（change `tasks.md` Iteration 004，goal G2 增补路径——ISS54 经 experience-recorder 登记后并入本 change，编号 004，执行顺序在 Iteration 002 之后、003 收尾全量之前）
- Inherited scope: MS61 Scope 与 Non-goals（`proposal.md` R13 增补需求）；design D9 决定；既有错误通道词表与 SQLSTATE 映射保持；Iteration 000 已落地的聚合 OVER 拒绝面（`extract_aggregate_func` 入口检查 + `compile_aggregate_row_expr` 聚合引用臂检查，`src/parser/planner/aggregate.rs`）原样保持、不回退。
- Excluded scope: 聚合查询 GROUP BY/HAVING 语义变更；非聚合查询 GROUP BY 静默忽略（相邻缺陷，本 Cycle 只报告不修复，见 Risks and Notes）；单组聚合语义实现（D9 被替代方案）；系统表（002）、收尾全量（003）、自增（001）；无关代码清理。

**Objective**

SELECT 项不含聚合的查询带 HAVING 子句时，计划期点名拒绝（42601、文案点名 HAVING 与聚合前提），不再静默忽略返回未过滤行——ISS54 的两种复现形态（含/不含 OVER）与经子查询、CTAS、视图声明的消费形态全部关闭；聚合查询的 HAVING 既有面（含 Iteration 000 的 OVER 点名拒绝）零回归。

**Background**

- 需求来源：ISS54（主仓库 `.agents/issues/ISS54-non-aggregate-having-silently-ignored.md`，Status: open）——非聚合查询的 HAVING 被静默忽略。缺陷由本 change Iteration 000 Cycle-000 Plan Review 定向 CLI 探测发现（`b3de310`），经用户 goal 指令「对中途发现的iss登记后在当前change增补iter解决」授权登记并由 recorder 落条目；预期口径：「点名拒绝或正确执行，不得静默忽略」。
- 本 Cycle 原因：goal G2 增补路径（change `tasks.md` › 增补 Iteration 处置路径）——登记完成后的并入执行，按依赖顺序展开增补 Iteration 并通过 Gate 2。

**Investigation Facts**

- Starting point: 分支 `changes/ms61-sql-declarations-and-system-tables`，HEAD `3cce00b`，工作区干净。变更前行为（本 Cycle Plan 于 `3cce00b` 定向 CLI 实测，`target/debug/rtsql :memory:`，表 `t(a INT, b INT)` 含 3 行）：`SELECT a FROM t HAVING COUNT(*) > 0` → 返回全部 3 行、退出码 0；`SELECT a FROM t HAVING COUNT(*) OVER () > 0` → 同上。与 ISS54 登记证据（`b3de310` 实测 + master 复核）一致——两处 revision 间 `query.rs` 无变化（`3cce00b` diff 仅 aggregate.rs/ddl_dml.rs/mod.rs），HEAD 复核成立。聚合对照（同次实测）：`SELECT COUNT(*) FROM t HAVING COUNT(*) > 0` → 1 行 `count_star`（聚合 HAVING 面健康）；`SELECT COUNT(*) FROM t HAVING COUNT(*) OVER (PARTITION BY v) > 0` → 42601 OVER 点名拒绝（Iteration 000 落地面生效）。构建/测试串行配方按 `.agents/runbooks/m19-batched-full-regression.md`。
- Current-State Evidence:
  - **分支与消费点（HEAD 行号复核，与 ISS54 定位一致）**：聚合清单仅由 SELECT 项分类（`src/parser/planner/query.rs:1772-1855`）与 ORDER BY 键预扫描（`:1863-1874`）注册；`let has_aggregates = !aggregates.is_empty()`（`:1857`）；聚合/非聚合分支 `let plan_with_aggregate = if has_aggregates {`（`:2468`）——聚合臂内 HAVING 唯一消费点 `let having_pred = if let Some(having_expr) = &select.having { Some(self.build_having(...)) }`（`:2725-2733` → `build_having`，`src/parser/planner/aggregate.rs:48-95`）；非聚合臂起于 `:2831` `} else {`，臂内只做 `validate_group_by_qualifiers`（`:2833-2834` 附近）等投影/排序装配，**全程不触及 `select.having`**——静默忽略的结构性成因。
  - **无 FROM 拒绝先例（同族通道）**：`SELECT 1 HAVING …` 已被点名拒绝——`query.rs:3257-3260` `if select.having.is_some() { return Err(PlanError::ParseError("HAVING clause is not supported without FROM")) }`（ParseError → 42601）。本 Cycle 的拒绝通道与句式沿同一先例族。
  - **错误通道映射**（`src/parser/error.rs:153-172`，本 Cycle 不修改）：`ParseError`→42601；`HavingNonAggregatedReference`→兜底 58000。
  - **与 Iteration 000 OVER 面的交互**：HAVING 内聚合带 OVER 且 SELECT 含聚合 → 引用臂检查拒绝（42601 OVER 文案，`aggregate.rs:144-156`）；SELECT 不含聚合时 HAVING 整体被忽略（本缺陷面）——修复后该形态落新拒绝通道。新路径只读 `select.having` 与 `has_aggregates`，不改 aggregate.rs，OVER 面结构上不可破坏；回归断言显式覆盖。
  - **测试入口**：`tests/aggregate_test.rs`（文件头自述「End-to-end tests for aggregate functions, GROUP BY, and HAVING」，`Database::open` + `execute_sql` + `to_response` helper，`#![cfg(feature = "network")]`——既有 HAVING 用例 `test_having_count` :308 等；该文件在 Iteration 000 受影响回归批中实跑 19 passed 0 failed，运行面无障碍）。
- Code and Critical Path: 查询计划 = `build_query` → SELECT 项分类注册聚合 → `:2468` 分支。修复点为分支前的单点前置守卫（读 `select.having.is_some()` 与 `has_aggregates`，两值在 `:1857` 后均已定），拒绝发生在计划期 ⇒ 零执行器副作用；视图声明（`CREATE VIEW` 计划期建计划）与子查询/CTAS/INSERT SELECT 复用同一 `build_query` → 同面拒绝。错误经 pipeline 漏斗携带 SQLSTATE 到 CLI 渲染。

**Task Definitions**

### T8: 非聚合查询 HAVING 计划期点名拒绝（R13/S25–S26，ISS54）

- Requirement/Scenario: R13；S25（两复现形态 + 子查询/CTAS 消费形态）、S26（聚合 OVER 面回归）
- Depends on: None（与 Iteration 001 代码面不相交；分支串行前置由 Iteration Map 表达）
- Targets: `src/parser/planner/query.rs::build_query`（`:2468` 分支之前的单点前置守卫）
- Current behavior: SELECT 无聚合时 `select.having` 无人消费——查询按无 HAVING 投影执行并正常返回（ISS54 静默形态）
- Required behavior: `has_aggregates == false && select.having.is_some()` → `PlanError::ParseError("HAVING clause is not supported without aggregate functions")`（42601；句式沿 `:3257`「HAVING clause is not supported without …」同族）。覆盖形态：含/不含 OVER 的 HAVING 聚合、含 GROUP BY 的非聚合查询（同面拒绝——GROUP BY 不改变 has_aggregates）、子查询与 CTAS/INSERT SELECT 源、视图声明（建视图计划期拒绝）。聚合查询（`has_aggregates == true`）不受守卫影响
- Preserve: 聚合臂 HAVING 全部既有行为不变（`build_having` 通道、`HavingNonAggregatedReference` 58000 文案、Iteration 000 两处 OVER 检查）；无 HAVING 的非聚合查询行为逐字节不变；`:3257` 无 FROM 拒绝面不变（无 FROM 形态先于本守卫在既有位置拒绝，或错误优先级无既有合同时以实测为准——两者均为点名拒绝，可接受）；GROUP BY 既有装配（`validate_group_by_qualifiers`、聚合臂 group_keys）不变
- Forbidden: 不实现单组聚合语义（D9 被替代方案）；不修改 `aggregate.rs` 与 `error.rs`；不改 GROUP BY 的非聚合面行为（相邻缺陷另行处置）；不新增第二检查点
- First test: `tests/aggregate_test.rs` 新增 `having_without_aggregates_is_named_rejected`（S25：建表 3 行 → `SELECT a FROM t HAVING COUNT(*) > 0` 断言 `Response::Error`、message 含 `HAVING` 且含 `aggregate`、SQLSTATE 42601、零行；同测试内补 `HAVING COUNT(*) OVER () > 0` 形态与 S26 聚合对照断言——`SELECT COUNT(*) FROM t HAVING COUNT(*) > 0` 仍返回 `count_star` 行、`SELECT COUNT(*) FROM t HAVING COUNT(*) OVER () > 0` 仍 42601 OVER 文案）。变更前 RED 已由 Plan 于 `3cce00b` CLI 实测（两形态返回全行、退出码 0，见 Starting point）；Act 建立测试后先运行观察 in-test RED 再实现。命令：`cargo test --test aggregate_test -- --test-threads=1`
- GREEN condition: 新用例绿；`tests/aggregate_test.rs` 既有 HAVING/GROUP BY 用例（`test_having_count` :308 等）与 `tests/aggregate_extension_test.rs`（40/0，含 S3 两形态断言）、`tests/aggregate_output_shape_test.rs` 零回归
- Verification: 上述命令 + one-shot CLI 端到端（见 Cycle Verification S25 行）；失败含义：守卫误伤聚合查询（S26 断言失败）→ 核对 `has_aggregates` 采集时序（`:1857` 先于守卫）并返回 Plan
- Stop when: 存在 `has_aggregates == false` 但聚合臂仍可达的形态（与调查事实矛盾），或前置守卫位置与 alias reroute 等既有校验产生错误优先级冲突且无既有合同可循——返回 Plan

**Invariants**

- 拒绝发生在计划期：零执行器副作用、零行返回。
- 既有错误通道词表与 SQLSTATE 映射不改变（`src/parser/error.rs` 不修改；新文案使用既有 `ParseError` 变体）。
- Iteration 000 已落地的聚合 OVER 拒绝面（两检查点）原样保持；聚合查询 HAVING 既有行为逐字节不变。
- 测试串行执行（`--test-threads=1`），不引入判定层或身份证明机制。
- 发现新的实质缺陷不就地修复：登记候选写入 Act Response（Experience Candidates），按 goal G2 路径处置。

**Acceptance**

- A1（R13/S25）：非聚合查询带 HAVING（含/不含 OVER、含/不含 GROUP BY）计划期报 42601、文案含 `HAVING` 与 `aggregate`、零行返回；子查询、CTAS 源与视图声明同面点名（T8）。
- A2（R13/S26）：聚合查询 HAVING 既有面零回归——`count_star` 过滤行为、OVER 点名拒绝（42601 OVER 文案）、`HavingNonAggregatedReference`（58000）全部保持（T8 回归断言）。
- A3（回归）：Iteration 004 验证边界内全部目标 0 failed（T8 命令 + 受影响回归批）。
- 映射：A1→T8/aggregate_test `having_without_aggregates_is_named_rejected`；A2→T8 同测试对照断言 + aggregate_extension_test 既有断言；A3→全部。

**Verification**

- 逐 scenario 最简直接判定（自动命令，串行）：
  - S25/S26 → `cargo test --test aggregate_test -- --test-threads=1`（新用例 + 既有用例零回归）。
  - 受影响回归批（一批一次调用）：`cargo test --test aggregate_test --test aggregate_extension_test --test aggregate_output_shape_test --test aggregate_test --test planner_test --test group_by_expr_test --test having 相关目标（以 `tests/` 内实际含 having/group_by 断言的文件为准：`group_by_expr_test`、`no_from_select_test`、`select_distinct_test`、`e2e_test`）-- --test-threads=1`——Act 以文件名实测存在为准（`ls tests/ | grep -E 'group|having|no_from|distinct'`），缺名目标按同域替换，替换记录进 Act Response。
  - CLI 端到端（真实入口，完成判据一部分）：`cargo build --bin rtsql` 后 `target/debug/rtsql :memory:` 一次调用 `CREATE TABLE t(a INT, b INT); INSERT …3 行; SELECT a FROM t HAVING COUNT(*) > 0` → 退出码非 0、错误文本含 `HAVING` 与 `aggregate`、`[SQLSTATE 42601]`；同形 `HAVING COUNT(*) OVER () > 0` → 同面；聚合对照 `SELECT COUNT(*) FROM t HAVING COUNT(*) > 0` → 正常返回 `count_star` 行（S26）。
  - 通过依据：每批 cargo 退出码 0 且 `test result:` 摘要 failed 计数为 0；CLI 退出码与文本符合上列断言；输出长时只保留能判断结果的行。
- 沿用规则：变更前 RED 沿用本 Cycle Starting point 的 Plan 实测（`3cce00b`，两形态返回全行）；`aggregate_extension_test` 40/0 结论来自 Iteration 000（`3cce00b`）——本 Iteration 不改 aggregate.rs，覆盖未变化可直接沿用，受影响批仍按计划重跑（守卫在 query.rs，聚合批是相邻共享面）。

**Gate 2 Readiness**

Gate 2 全部 PASS（2026-11-29）：Step 5 审查 11 项逐项通过（无 TBD/TODO；无未批准裁剪——R13 为 goal G2 授权的 ISS54 并入，proposal/design/tasks 三处同步登记；tasks.md Iteration Map（含 004 插入与 003 Depends 更新）与 design D9 一致；Current-State Evidence 出自本轮 Plan 独立读码（HEAD `3cce00b`）与当次 CLI 定向实测（ISS54 两形态复现 + 聚合对照 + 相邻 GROUP BY 观察），ISS54 行号在 HEAD 逐一复核一致；单一执行依据完整含 Targets/行为/Preserve/Forbidden/First test/GREEN/Stop when；调用者、影响面与测试入口已定位（`:2468` 分支、非聚合臂 :2831 起、无 FROM 先例 :3257、测试文件 aggregate_test）；无无关范围（单点守卫 + 回归断言）；Iteration Map 平衡审计已更新、验证分级默认档 + CLI 端到端入完成判据；Act 只读公共规则与本文件即可建立先行测试；非实质未知项全部留在 Risks and Notes（无 FROM 形态错误优先级）；验证直接判定且无身份机制/判定层）；RTM 无 Missing、无 Simplified（R13 行已登记）；设计闭合（守卫条件、错误通道、文案、覆盖形态均已定）；Persisted Evidence none。计划批准依据：goal 派发授权声明（Gate 2 检查点按注入范围视为批准，检查标准未降低）。无 BLOCKED、无 SKIPPED。

**Risks and Notes**

- **相邻缺陷（范围外，只报告）**：非聚合查询的 GROUP BY 同样被静默忽略——本 Cycle Plan 于 `3cce00b` CLI 实测：`SELECT a FROM t GROUP BY a`（3 行）返回全部 3 行未分组、退出 0（结构性成因同面：非聚合臂只做 `validate_group_by_qualifiers`，无分组装配）。超出 ISS54 登记口径（HAVING），本 Cycle 不修复；是否登记为 Issue 候选由 Act Response/后续 Review 按证据补充报告，经 recorder 按用户指令处置。
- 无 FROM 形态（`SELECT 1 HAVING …`）在 `:3257` 既有拒绝与本守卫之间的错误优先级无既有合同——两形态均为计划期 42601 点名拒绝，可观察差异仅文案；Act 以实测记录，不属实质选择。
- 视图声明行为变化是本修复的直接后果：此前 `CREATE VIEW v AS SELECT a FROM t HAVING …` 建视图成功、查询静默忽略；修复后建视图计划期点名拒绝——声明诚实面（MS61 主题一致），非回归。
- 本 Cycle 无 `required` Persisted Evidence（Mode: none）。
- Act Response 的 Experience Candidates 记录发现的实质缺陷候选（G2 路径）；普通测试失败与 Minor finding 不登记。

## Act Response

- Status: reported

### 实际改动

**T8: 非聚合查询 HAVING 计划期点名拒绝**

- `src/parser/planner/query.rs::build_query`：`let plan_with_aggregate = if has_aggregates {`（实施时 `:2499`）之前的单点前置守卫——`if !has_aggregates && select.having.is_some()` → `PlanError::ParseError("HAVING clause is not supported without aggregate functions")`（42601，句式沿无 FROM 先例同族），附四行成因注释（聚合清单注册面、HAVING 唯一聚合臂消费点、静默忽略成因、先例句式）。无第二检查点；`aggregate.rs` 与 `error.rs` 未触碰（git status 见证：本 Cycle 改动仅 query.rs + aggregate_test.rs 两文件）。
- `tests/aggregate_test.rs`：HAVING 段末新增 `having_without_aggregates_is_named_rejected`（First test 点名用例）。断言面：
  - S25 形态 1：`SELECT a FROM t HAVING COUNT(*) > 0` → `Response::Error`、message 含 `HAVING` 与 `aggregate`、`sqlstate == "42601"`（Error 变体即零行——计划期拒绝无行集）。
  - S25 形态 2：`HAVING COUNT(*) OVER () > 0`（SELECT 仍无聚合）→ 同面文案断言。
  - S25 形态 3：`GROUP BY a HAVING COUNT(*) > 0` → 同面（GROUP BY 不改变 `has_aggregates`）。
  - S25 消费形态：子查询源（`WHERE a IN (SELECT b FROM t HAVING …)`）、CTAS 源（`CREATE TABLE t3 AS SELECT … HAVING …`）、INSERT SELECT 源（`INSERT INTO t2 SELECT … HAVING …`）、视图声明（`CREATE VIEW v AS SELECT … HAVING …`）各一条同面文案断言。
  - S26 对照 1：`SELECT COUNT(*) FROM t HAVING COUNT(*) > 0` → 1 行 `3`（聚合 HAVING 过滤面保持）。
  - S26 对照 2：`SELECT COUNT(*) FROM t HAVING COUNT(*) OVER () > 0` → 42601、文案含 `OVER` 与 `aggregate`（Iteration 000 OVER 拒绝面保持）。

### 与计划的偏差

1. **（行号漂移，非实质）**：Plan Context 行号基于 `3cce00b`；本 Cycle 实施于 `48c8fb3`（其间 F1 修复 `eb3887c` 使 query.rs 移位 87 行）。按符号定位复核：`has_aggregates` 赋值 `:1857`、聚合/非聚合分支 `let plan_with_aggregate` `:2499`、聚合臂 HAVING 消费 `:2756`、非聚合臂 `:2862`（只做 `validate_group_by_qualifiers`）、无 FROM 拒绝 `:3288`——与 Investigation Facts 结构一致，守卫落点为分支前单点。
2. **（回归批构成澄清，非实质）**：Plan Verification 点名目标（`aggregate_test`、`aggregate_extension_test`、`aggregate_output_shape_test`、`planner_test`、`group_by_expr_test`、`no_from_select_test`、`select_distinct_test`、`e2e_test`）经 `ls tests/` 实测全部存在，无需替换；Plan 括注的名称 grep 模式额外命中的 `group_commit_protocol_test`/`group_recovery_test`/`group_statement_matrix_test`/`group_tx_session_test` 经逐文件 grep 各 0 处 HAVING/GROUP BY 断言（事务组域，非查询 GROUP BY 域），按同域替换规则不纳入。
3. **（无 FROM 优先级实测，非实质）**：既有合同成立——`build_query` `:1558` 对无 FROM 形态提前 return 进 `build_no_from_select`，其 `:3288` HAVING 拒绝（"…without FROM"）先于新守卫，新守卫对该形态不可达；`no_from_select_test` 批内 0 failed 见证。Preserve 条款「无 FROM 形态先于本守卫在既有位置拒绝」分支成立。
4. **（First test 断言扩容，非实质）**：First test 最低面为 3 组断言（裸形态 + OVER 形态 + S26 对照）；Required behavior 与 A1 点名的 GROUP BY 形态、子查询/CTAS/INSERT SELECT/视图声明消费形态并入同一用例补足断言（A1 映射点名本用例承载）。全部断言在 GREEN 一轮通过，无放水（每断言对应计划期拒绝或既有行为对照）。

### 自检发现（Gate 3）

- 需求符合：守卫条件、文案、通道（ParseError→42601）、落点（分支前单点）与 Task Definition 逐项一致；Invariants 逐项核对——拒绝发生在计划期（守卫位于任何计划节点装配之前，零执行器副作用、零行返回）；`error.rs` 词表与映射未改；Iteration 000 OVER 两检查点未触碰（`aggregate.rs` 无改动）；聚合 HAVING 与无 HAVING 非聚合查询路径零变化（守卫只在 `!has_aggregates && having.is_some()` 时返回，聚合臂与 having=None 路径不触）；测试串行（`--test-threads=1`）；无身份证明机制、无判定层。
- Code quality：diff 仅守卫块（10 行含注释）+ 测试用例（95 行）；`cargo build --bin rtsql` 无新警告（唯一 warning 为环境级 `~/.cargo/config` 弃用提示，非本仓代码）；错误路径、边界与资源生命周期无新增分支；测试不以错误原因通过（RED 观察到具体漏网行集）。
- Critical/Important 发现：无。遗留 Minor：无。
- `select.having` 消费点全仓复核恰两处（聚合臂 `:2756`、无 FROM `:3288`）——守卫前置后非聚合臂仍不消费 HAVING，静默面关闭且无第二静默通道。

### 验证命令与实际结果（全部真实运行，串行）

1. **T8 RED**：`cargo test --test aggregate_test -- --test-threads=1 having_without_aggregates_is_named_rejected` → FAILED：`non-aggregate HAVING must be named-rejected, got: QueryResult { rows: [[Number(1)], [Number(2)], [Number(3)]] }`——3 行未过滤返回，与 Plan 于 `3cce00b` CLI 实测的静默形态一致（19 filtered）。
2. **T8 GREEN**：`cargo test --test aggregate_test -- --test-threads=1` → **20 passed 0 failed**（既有 19 + 新用例 1；既有 HAVING/GROUP BY 用例含 `test_having_count` 等全绿）。
3. **受影响回归批（一批一次调用，8 目标全串行）**：`cargo test --test aggregate_test --test aggregate_extension_test --test aggregate_output_shape_test --test planner_test --test group_by_expr_test --test no_from_select_test --test select_distinct_test --test e2e_test -- --test-threads=1` → 8 条 `test result: ok` 合计 **240 passed 0 failed**（其中 `aggregate_extension_test` 40/0 与 Iteration 000 沿用结论计数一致、`aggregate_test` 20/0、`planner_test` 112/0 与 `e2e_test` 27/0 与 Iteration 002 批计数一致；其余四目标摘要序列 8/12/9/12 全 0 failed）。
4. **CLI 端到端（真实入口，`cargo build --bin rtsql` 产物 `target/debug/rtsql :memory:`，退出码与 JSON 输出实测）**：
   - S25 形态 1：建表 + 3 行 INSERT + `SELECT a FROM t HAVING COUNT(*) > 0` → `{"error":"statement 5 failed: Parse error: HAVING clause is not supported without aggregate functions; …","sqlstate":"42601"}`，EXIT=3（非 0）。
   - S25 形态 2：同建库 `SELECT a FROM t HAVING COUNT(*) OVER () > 0` → 同文案同 `"sqlstate":"42601"`，EXIT=3（同面拒绝；CLI 首错中止，两形态分次调用）。
   - S26 对照：同建库 `SELECT COUNT(*) FROM t HAVING COUNT(*) > 0` → `{"columns":["count_star"],"rows":[[3]]}`，EXIT=0（聚合 HAVING 正常过滤）。
5. **构建**：`cargo build --bin rtsql` → Finished dev profile，无代码警告。

### Persisted Evidence

Mode: none（Plan Context 设定），未创建 Evidence 目录。

### Experience Candidates

- Runbook 候选：None（串行测试配方沿用既有 `.agents/runbooks/m19-batched-full-regression.md`，无新可重复操作路径）。
- Issue 候选：None（本 Cycle 未新发现 change 范围外实质缺陷）。Cycle Risks and Notes 点名的相邻缺陷（非聚合查询 GROUP BY 静默忽略）已登记为 ISS56 并增补 Iteration 006（T10，见 change `tasks.md` T8/T10 条目），非新候选；act 于当前 HEAD（守卫落地后）one-shot CLI 复核确认该相邻面仍存在——`SELECT a FROM t GROUP BY a` 返回全部 3 行 `[[1],[2],[3]]`、EXIT=0，为 Iteration 006 的 RED 基线提供现行证据。

### 未解决问题

None。（Plan Review 已记录的 F10 为非阻塞 finding，不在本 Cycle 处置范围。）

## Plan Review

- Review Result: accepted

**Findings**

独立检查完成：完整阅读 `3d4f49d` 全量 diff（3 文件 +156/−2：cycle 文件 Act Response 段、`src/parser/planner/query.rs` +10、`tests/aggregate_test.rs` +95），Act Response 声明与代码逐项核对一致；派发四项重点全部核实。HEAD 即 `3d4f49d`、工作区干净，Act 验证结论产生后覆盖代码无变化。

核查①守卫单点性——成立：全 src 恰两处 HAVING 拒绝消息（新守卫 `query.rs:2503-2506` 与既有无 FROM `:3298-3301`）；`aggregate.rs` 与 `error.rs` 零触碰（diff stat 只有 3 文件）；非聚合臂（`:2862` 起）确认不消费 `select.having`——静默忽略的结构性成因与关闭均成立。守卫条件与 Task Definition 逐字一致（`!has_aggregates && select.having.is_some()` → ParseError 42601，句式沿无 FROM 同族）。

核查②覆盖与优先级——成立：`has_aggregates` 赋值 `:1857` 先于守卫 `:2503`，守卫紧贴 `:2509` 聚合分支之前为单点，非聚合臂全覆盖；全部消费形态经同一 `build_query`——子查询 `subquery.rs:53/136/234`、投影标量子查询 `query.rs:564`、CTAS 源 `ddl_dml.rs:439`、INSERT SELECT 源 `ddl_dml.rs:1571`、视图声明 `ddl_dml.rs:1970`（建视图计划期拒绝，A1 语义）、顶层 `mod.rs:504`；无 FROM 形态在 `:1558-1560` 提前 return 进 `build_no_from_select`，其 `:3298-3301`「without FROM」拒绝先于新守卫（新守卫对该形态不可达），Preserve 条款「无 FROM 形态先于本守卫在既有位置拒绝」分支成立。

核查③对照断言与零回归——成立：S26 对照 1（聚合 HAVING 过滤 → 1 行 `3`）与对照 2（聚合 OVER HAVING → 42601、OVER+aggregate 文案）均在 diff 内且与 Iteration 000 拒绝面一致；守卫对聚合查询结构性 no-op（条件含 `!has_aggregates`），聚合臂与 `having=None` 路径代码零变化。验证结论沿用（公共规则›验证，来源 `3d4f49d` Act Response，覆盖未变化）：T8 RED（`rows [[1],[2],[3]]` 三行静默返回）→ GREEN aggregate_test 20/0；受影响回归批 8 目标 240 passed 0 failed（aggregate_extension 40/0 与 Iteration 000 沿用结论计数一致、planner 112/0 与 e2e 27/0 与 002 批一致）；CLI 真实入口两形态 42601 EXIT=3、聚合对照 `[[3]]` EXIT=0；`cargo build --bin rtsql` 无代码警告。本 Review 未重跑任何已通过验证。

核查④偏差分类——四项均正确、全部非实质：

1. 行号漂移——**现状变化**（Plan Context 基于 `3cce00b`，实施于 `48c8fb3`，其间 F1 修复 `eb3887c` 使 query.rs 移位）：Act 按符号重定位，本 Review 实测符号与结构同 Investigation Facts 一致；分类正确。
2. 回归批构成——实为**澄清非偏差**：Plan 原文以「实际含 having/group_by 断言的文件为准」，本 Review 逐文件实测 Plan 括注 grep 额外命中的四 `group_*` 文件（group_commit_protocol/group_recovery/group_statement_matrix/group_tx_session）各 0 处 HAVING/GROUP BY（事务组域），排除正确、构成恰为 Plan 点名的 8 目标。
3. 无 FROM 优先级——**现状变化（既有合同验证）**：读码确认提前 return 先于守卫、拒绝在 `build_no_from_select` 既有位置；两形态均为计划期 42601 点名，非实质。分类正确。
4. First test 断言扩容——**Act 偏离（有利方向）**：First test 最低面 3 组断言，实际 9 组（S25 三形态 + 四消费形态 + S26 两对照）；扩容执行的是 A1 映射（「子查询、CTAS 源与视图声明同面点名（T8）」归本用例承载），无任何断言弱化或移除，非放水。分类正确。

非阻塞 Minor finding（新证据，记录不修复）：

- **F11**：Act Gate 3 自检「`select.having` 消费点全仓复核恰两处」的清点口径欠精确——src 内 `select.having` 触点实为四处：新守卫 `:2503`、聚合臂 `:2766`、无 FROM `:3298`、`src/parser/placeholder.rs:427` 占位符重写 walker。walker 对 having 与 selection/group_by/window/qualify 等子句统一做 `walk_expr` 表达式变换，非语义消费点，不构成第二检查点或第二静默通道；「守卫前置后无第二静默通道」结论在消费点语义下成立。
- **F12**：A2 第三面「`HavingNonAggregatedReference`（58000）保持（T8 回归断言）」的断言面映射过宽——该面在 First test 最低面（Plan 自定）与实际用例中均无直接断言，全测试套件亦无直接触发该拒绝臂的既有用例（最接近的 `aggregate_output_shape_test.rs:110` 是 GROUP BY 键解析面非拒绝面；`pg_messages_test.rs:159` 的 58000 是 Io 映射）。属 Plan 遗漏（A2 措辞）而非 Act 偏离：Act 恰按 First test 执行。行为保持由结构事实保证——唯一产出点 `aggregate.rs:172` 在 `build_having` 聚合臂内（守卫对 `has_aggregates==true` no-op）、`aggregate.rs`/`error.rs` 本 Cycle 零触碰、`build_having` 通道由 aggregate_extension_test 整批（40/0 批内重跑）覆盖、`error.rs:219` 单元映射未变。Acceptance 实质（零回归）满足。R13/S26 需求面（proposal 场景表）仅点名两对照，均已直接断言。

**Acceptance Gaps**

（无——A1 成立：守卫覆盖裸/OVER/GROUP BY 三形态与子查询/CTAS/INSERT SELECT/视图声明四消费形态，计划期 42601 点名、Error 变体即零行，CLI 真实入口同面（沿用 Act 端到端记录）；A2 成立：两对照直接断言 + OVER 面与 `build_having` 通道结构零触碰（F12 第三面按结构事实与批内 GREEN 判满足）；A3 成立：T8 GREEN 20/0 + 受影响回归批 240/0 沿用，计数与前序 Iteration 沿用结论一致；Invariants 逐项核对成立——拒绝在任何计划节点装配之前（守卫位于 `:2503`、分支 `:2509`）、`error.rs` 词表未改（复用 ParseError 变体）、Iteration 000 OVER 两检查点未触碰、串行执行、无身份机制或判定层、ISS56 为既有登记候选非新发现。）

**Evidence**

- 完整 diff：`git diff 48c8fb3..3d4f49d`（3 文件逐一阅读）；关键位置独立取证——守卫块 `query.rs:2503-2506`、`has_aggregates` `:1857`、分支 `:2509`、聚合臂消费 `:2766`、非聚合臂 `:2862` 起、无 FROM 提前 return `:1558-1560` 与拒绝 `:3298-3301`、全 src HAVING 拒绝消息恰两处、`placeholder.rs:427` walker 语义、`ddl_dml.rs:439/1571/1970` 与 `subquery.rs:53/136/234`、`query.rs:564` 消费路径、四 `group_*` 测试文件 0 处 HAVING/GROUP BY、`aggregate_test.rs` helper（open_db/exec/rows/error_msg）存在、既有 `test_group_by_strict_non_aggregated_column`（`:262`，GROUP BY 严格面）与 `test_having_count`/`test_having_filters_all` 未变。
- 验证结论沿用（公共规则›验证）：Act Response 验证段第 1–5 条全部真实运行记录，本 Review 未重跑任何已通过验证；HEAD 与结论产生时同一提交，覆盖未变化。

**Follow-up Decision**

接受：既有 Acceptance 全部满足，四项偏差分类正确且全部非实质，两项新增 Minor finding（F11/F12）不阻塞、无需当前 Cycle 修复、无需 rework/replan（公共规则›迭代 Review 分类：只有不阻塞 Acceptance 的 Minor finding → accepted）。F10（002 Review 记录的 EXPLAIN 包裹写 + 系统名文案族）维持非阻塞不修复，处置由用户决定。

**Iteration Plan Update**

（无——Map 不变：执行序 002→004→005→006→003。）

**Next Cycle**

None

**Next Iteration**

`iterations/005-iss55-generated-computed-column-named-rejection/000-initial.md`（Status: ready，Gate 2 PASS 于 Iteration 002 Review 展开时确立，本 Review 核验文件在位无需再展开；003 的展开归后继 Review。）act 下一执行 Cycle：005
