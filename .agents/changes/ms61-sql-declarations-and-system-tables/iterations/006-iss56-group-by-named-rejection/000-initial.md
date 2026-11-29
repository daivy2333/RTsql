# Iteration 006 / Cycle 000: 非聚合查询 GROUP BY 计划期点名拒绝（ISS56 增补）

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T10（change `tasks.md` Iteration 006）
- Inherited scope: MS61 Scope 与 Non-goals（`proposal.md`）；design D9（ISS54 同成因裁定先例）与本 change 增补裁定 design D11（含 `query.rs:1099-1102`「既有静默语义保持」注释的推翻处置）；Iteration 004（T8 HAVING 守卫）先序落地——本 Iteration 的守卫与其同点共存；聚合 GROUP BY 既有通路（`resolve_group_by_item` 分组装配）原样保持。
- Excluded scope: 非聚合分组语义实现（dedup/键投影，materially 扩面，D11 被替代方案）；系统表（002）、收尾全量回归（003）、非聚合 HAVING（004）、GENERATED 计算列（005）；窗口函数/键编码/CHECK/临时表实现（MS61 Non-goals）；无关代码清理。

**Objective**

SELECT 项与 ORDER BY 键均不含聚合的查询带 GROUP BY 子句（含 `GROUP BY ALL`、限定键、表达式键）时计划期点名拒绝（`ParseError` 42601，文案点名 GROUP BY 与 aggregate），不再静默忽略返回未分组全行；聚合查询的 GROUP BY 既有分组通路零回归；`validate_group_by_qualifiers` 因守卫成为孤儿（唯一调用点不再可达非空 group_by）随修复删除，其 doc 注释（ISS56 记录的「既有静默语义保持」自述）一并删除——推翻处置记入 design D11。

**Investigation Facts**

- Starting point: 分支 `changes/ms61-sql-declarations-and-system-tables`，HEAD `c47d5ed`，工作区干净。缺陷在 HEAD 仍复现（2026-11-29 本 Cycle Plan 以 `target/debug/rtsql :memory:` CLI 实测，单次运行逐条观察）：表 `t(a INT, b INT)` 含 `(1,10),(2,10),(3,10)`——① `SELECT b FROM t GROUP BY b` → `{"columns":["b"],"rows":[[10],[10],[10]]}` 退出 0（未分组全行，ISS56 RED 现场）；② 对照 `SELECT b, COUNT(*) FROM t GROUP BY b` → `[[10,3]]` 分组正常（聚合通路健康）。串行配方按 `.agents/runbooks/m19-batched-full-regression.md`。
- Current-State Evidence:
  - **分支划分**：`src/parser/planner/query.rs:1857` `let has_aggregates = !aggregates.is_empty();`——聚合清单仅由 SELECT 项分类（:1680 起）与 ORDER BY 键预扫描（:1862 附近）注册，GROUP BY 存在不参与注册、不改变分支走向；`:2468` `let plan_with_aggregate = if has_aggregates` 划分两臂。聚合臂消费 `select.group_by` 装配分组键（:2486-2500，`GroupByExpr::All` → 全部非聚合列名键、`Expressions` → 逐项 `resolve_group_by_item`）；非聚合臂（else，:2831-2835）仅调 `validate_group_by_qualifiers(&select.group_by)?` 后直接返回 `plan_with_where`——无分组装配，`select.group_by` 被整体丢弃。
  - **孤儿函数**：`validate_group_by_qualifiers`（query.rs:1103-1115 附近，唯一调用点 :2834——grep 全仓确认单调用点）。其 doc 注释（:1099-1102）自述「无聚合时 GROUP BY 不经分组解析（既有静默语义保持）」——溯源 Cycle 001（replan）design D4，是 ISS56 条目点名需重新裁定的注释；静默系历史沿袭标注，非用户发布的有意产品语义（公共规则›信息路由：用户规范在 project-model，代码注释不是语义权威）。
  - **守卫位置与先序**：Iteration 004（T8）已在 `build_query` 聚合分支（:2468）之前落地单点前置守卫 `has_aggregates == false && select.having.is_some()` → `ParseError("HAVING clause is not supported without aggregate functions")`（42601，执行依据见 `iterations/004-iss54-having-named-rejection/000-initial.md`）。本 Iteration 守卫与其同点共存：同一 `!has_aggregates` 块内、HAVING 检查之前先查 GROUP BY（同查非聚合两子句时 GROUP BY 文案优先——顺序由本 Task Definition 固定）。守卫位置先于 :2468 ⇒ 计划期拒绝，零副作用。
  - **GroupByExpr 形态**（sqlparser 0.44 `src/ast/query.rs:1397`）：`All` | `Expressions(Vec<Expr>)`。「带 GROUP BY」判定 = `All` 或 `Expressions` 非空；空 `Expressions(vec![])` = 无 GROUP BY（既有行为零变化）。非聚合 + `All` 现状：`validate_group_by_qualifiers` 的 `if let Expressions` 跳过 `All`，连限定符检查都没有——完全静默。
  - **消费面**：子查询/CTAS/视图声明的内层 SELECT 经同一 `build_query`（CTAS 源注册走 `extract_all_query_table_names` + 内层计划构建）——守卫单点覆盖全部消费形态；`CREATE VIEW v AS SELECT b FROM t GROUP BY b` 同面拒绝（视图定义验证经 build_query）。
  - **错误通道先例**：同文件无 FROM 先例 `:3257` 「HAVING clause is not supported without …」（ParseError 42601 同族句式）与 Iteration 004 落地的 HAVING 守卫同通道；GROUP BY 文案取同族句式 `"GROUP BY clause is not supported without aggregate functions"`。
  - **测试入口**：`tests/aggregate_test.rs`（Iteration 004 增补用例所在文件，同域）；聚合 GROUP BY 既有覆盖在 aggregate 三目标与 `tests/group_by_expr_test.rs`、`tests/planner_test.rs`。
- Code and Critical Path: SELECT = parse → `build_query` 聚合注册（SELECT 项 + ORDER BY 预扫描）→ `has_aggregates` 判定（:1857）→ **单点守卫（006 新增：`!has_aggregates && group_by 非空` → 42601；004 的 HAVING 检查同块随行）** → 聚合臂（GROUP BY 分组装配，不变）或非聚合臂（此时 group_by 必空，`validate_group_by_qualifiers` 调用与函数一并删除，直接返回 `plan_with_where`）。拒绝即计划失败 → 零副作用。

**Implementation Guidance**

- 守卫判定 helper（`group_by` 非空 = `All` 或非空 `Expressions`）与文案由本 Task Definition 固定；守卫块内部结构（match 形态或布尔 helper）属非实质选择留给 Act。
- `validate_group_by_qualifiers` 删除后，非聚合臂收拢为直接返回 `plan_with_where`（空 group_by 下该调用本为 no-op）——Surgical Changes 孤儿清理；编译器与 grep 双重验证无残余引用。
- 文案 `"GROUP BY clause is not supported without aggregate functions"`（42601）——与 004 HAVING 守卫和无 FROM 先例同族同句式，错误面不分叉。
- 裁定依据（design D11，全局最优条款记录）：选拒绝而非实现非聚合分组语义——与 D9（ISS54 同成因面）裁定一致；实现需为非聚合臂引入分组装配/键投影新执行语义（聚合臂机制以 `has_aggregates` 为门），验收面显著更大，且 MS61 声明可信方向下「写了分组但不生效」的诚实出口是拒绝；被替代方案与理由全文见 design D11。

**Task Definitions**

### T10-a: 非聚合 GROUP BY 计划期守卫 + 孤儿清理（R15/S29）

- Requirement/Scenario: R15；S29 全部形态
- Depends on: Iteration 004（T8 HAVING 守卫已落地——同一守卫块先序存在；若 004 未完成，本 task 的 Depends 即执行顺序约束）
- Targets: `src/parser/planner/query.rs::build_query`（:2468 聚合分支前守卫块内新增 GROUP BY 检查）、`::validate_group_by_qualifiers`（删除 :1103-1115 与其唯一调用点 :2834）
- Current behavior: 非聚合查询带 GROUP BY（Expressions 非空或 All）计划成功，子句被静默忽略，返回未分组全行；`validate_group_by_qualifiers` 仅对两段限定名做作用域检查（Expressions 形态），All 形态完全静默
- Required behavior: `has_aggregates == false` 且 group_by 非空（`All` 或非空 `Expressions`）→ `ParseError("GROUP BY clause is not supported without aggregate functions")`（42601）；同块 HAVING 检查在其后（先序任务已有），非聚合 + GROUP BY + HAVING 并存时报 GROUP BY 文案（块内顺序固定）。聚合查询（`has_aggregates == true`）不受守卫影响，GROUP BY 分组装配与 `GroupByExpr::All` 既有语义零变化。`validate_group_by_qualifiers` 及其 doc 注释（含「既有静默语义保持」自述）删除；非聚合臂收拢为直接返回
- Preserve: 聚合 GROUP BY 全部既有行为零回归（含 All 形态全列键、限定键、表达式键、HAVING+GROUP BY 聚合查询、聚合 ORDER BY 表达式键）；无 GROUP BY 的非聚合查询全部行为逐字节不变；守卫不改变 `has_aggregates` 的注册面（SELECT 项 + ORDER BY 预扫描）
- Forbidden: 不实现非聚合分组/去重语义；不动 `resolve_group_by_item`；不动聚合臂分组装配；不改 42601 以外的错误通道
- First test: `tests/aggregate_test.rs` 新增 `group_by_without_aggregates_is_named_rejected`——形态断言：① `SELECT b FROM t GROUP BY b`（裸键）、② `SELECT t.b FROM t GROUP BY t.b`（限定键）、③ `SELECT b FROM t GROUP BY ALL`、④ `SELECT b FROM t GROUP BY b HAVING COUNT(*) > 0`（并存形态报 GROUP BY 文案）、⑤ 子查询消费 `SELECT * FROM (SELECT b FROM t GROUP BY b) d`、⑥ CTAS 源 `CREATE TABLE x AS SELECT b FROM t GROUP BY b`——全部断言 42601 文案含 `GROUP BY` 与 `aggregate`；聚合对照断言：`SELECT b, COUNT(*) FROM t GROUP BY b` 计划成功且分组正确、`SELECT b, COUNT(*) FROM t GROUP BY ALL` 走既有全列键面。先运行观察 RED：当前①–⑥ 全部计划成功（静默忽略）。命令：`cargo test --test aggregate_test -- --test-threads=1`
- GREEN condition: 新用例绿；aggregate 同域目标零回归（一批 `cargo test --test aggregate_test --test aggregate_extension_test --test aggregate_output_shape_test --test group_by_expr_test --test no_from_select_test --test planner_test -- --test-threads=1`；批次成员以 `ls tests/ | grep -E 'group|having|no_from|distinct'` 实测存在为准，缺名目标按同域替换并记录进 Act Response——与 004 执行依据同一规则）；grep 确认 `validate_group_by_qualifiers` 无残余引用
- Verification: 上述命令 + one-shot CLI 端到端（见 Cycle Verification）；失败含义：守卫位置使某消费形态不可达（CTAS/视图定义不经过该守卫点）→ 打印失败形态的构建路径并返回 Plan
- Stop when: 存在依赖「非聚合 GROUP BY 静默忽略」的既有合同测试（断言未分组全行）需改写且不在 004 同域清单——先报告 Plan 裁定改写范围，不得静默改断言

**Invariants**

- 非聚合 GROUP BY「要么生效要么点名拒绝」：本 Iteration 选拒绝（D11）；分组语义实现属 Non-goal。
- `query.rs:1099-1102`「既有静默语义保持」注释随 `validate_group_by_qualifiers` 删除——推翻处置记入 design D11，不留任何位置的同一自述。
- 聚合查询的 GROUP BY 通路（含 All、表达式键、ORDER BY 聚合键）逐字节不变。
- 测试串行执行（`--test-threads=1`），不引入判定层或身份证明机制。
- 发现新的实质缺陷不就地修复：登记候选写入 Act Response（Experience Candidates），按 goal G2 路径处置。

**Acceptance**

- A1（R15/S29）：非聚合 + GROUP BY 全形态（裸键/限定键/All/表达式/子查询/CTAS/视图声明消费）计划期 42601 点名拒绝，不再返回未分组全行（T10-a）。
- A2（R15 Preserve）：聚合 GROUP BY 既有面零回归；无 GROUP BY 非聚合查询零变化；004 HAVING 守卫共存且并存形态报 GROUP BY 文案（T10-a）。
- A3（注释处置）：`validate_group_by_qualifiers` 与「既有静默语义保持」注释删除，grep 无残余（T10-a）。
- 映射：A1→`group_by_without_aggregates_is_named_rejected`（①–⑥）；A2→同用例聚合对照断言 + GREEN 条目回归批；A3→grep + 编译验证。

**Verification**

- 逐 scenario 最简直接判定（自动命令，串行）：
  - S29 全形态 → `cargo test --test aggregate_test -- --test-threads=1`。
  - 同域回归批 → GREEN 条目所列 aggregate 同域目标一批。
  - CLI 端到端（真实入口，完成判据一部分；`cargo build --bin rtsql` 后 `target/debug/rtsql`，断言退出码与输出文本）：S29——`:memory:` 建表插 3 行后 `SELECT b FROM t GROUP BY b` 报 `GROUP BY clause is not supported without aggregate functions` + `42601`、退出码 3、不返回行；`GROUP BY ALL` 同面；聚合对照 `SELECT b, COUNT(*) FROM t GROUP BY b` 输出 `[[10,3]]` 退出 0（零误伤）。
  - 通过依据：cargo 退出码 0 且 `test result:` 摘要 failed 计数为 0；CLI 各调用退出码与文本符合上列断言。
- RED 沿用规则：缺陷现场已由本 Cycle Plan 于 `c47d5ed` CLI 实测（Starting point 注记①–②），Act 首跑按计划复核；聚合通路既有结论沿用 aggregate 三目标最近一次真实运行（Iteration 004 执行依据核对其覆盖）。

**Gate 2 Readiness**

Gate 2 全部 PASS（2026-11-29）：Step 5 审查逐项通过（无 TBD/TODO；无未批准裁剪——守卫形态清单经 sqlparser 0.44 `GroupByExpr` 枚举与消费臂读码核实；tasks.md T10/Map、design D11（含 ISS56 注释推翻处置）与本文件一致；Current-State Evidence 出自本轮 Plan 独立读码 + 当次 CLI 实测（缺陷在 HEAD `c47d5ed` 仍复现），行号逐一核对；执行依据完整含 Targets/行为/Preserve/Forbidden/First test/GREEN/Stop when；调用者、影响面与测试入口已定位（单调用点 grep 确认、守卫块与 004 共存顺序固定、消费面经同一 build_query）；无无关范围；Map 覆盖完整（006 在 005 后 003 前）、收尾分级沿用 Iteration 006 验证边界（默认档 + CLI 端到端入完成判据）；Act 只读公共规则与本文件即可建立先行测试；非实质未知项留在 Risks and Notes；验证直接判定且无身份机制/判定层）；RTM 增补 R15 行无 Missing、无 Simplified；设计闭合（守卫条件、文案、All 形态语义、孤儿清理均已定）；Persisted Evidence none。计划批准依据：goal 派发授权声明（Gate 2 检查点按注入范围视为批准，检查标准未降低）。无 BLOCKED、无 SKIPPED。

**Risks and Notes**

- 仓库可能存在固定「非聚合 GROUP BY 静默」现状的合同测试（T10-a Stop when 覆盖）：发现即报告 Plan 裁定，不静默改写。
- 004 与 006 守卫共存于同一块：004 先落地时 006 是块内增项；若两 Iteration 同批实施（act 一次接两 Cycle），顺序仍为 004 → 006，先行测试各自独立 RED。
- ISS56 条目（主仓库）处置指针更新、Defect 关闭由 experience-recorder 按用户指令执行，不在本 change 范围。
- 本 Iteration 无 `required` Persisted Evidence（Mode: none）。

## Act Response

- Status: pending

（待 Act 填写）

## Plan Review

- Review Result: pending

（Plan 填写）
