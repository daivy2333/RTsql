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

- Status: pending

（Act 填写）

## Plan Review

- Review Result: pending

（Plan 填写）
