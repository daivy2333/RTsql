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

- Status: reported

### 实际改动

**T10-a: 非聚合 GROUP BY 计划期守卫 + 孤儿清理**

- `src/parser/planner/query.rs::build_query`（聚合分支前守卫块，004 HAVING 守卫同点增项）：
  - 新增 `has_group_by` 判定：`match &select.group_by`——`GroupByExpr::All` → true、`Expressions(exprs)` → 非空（空 `Expressions` 等于无 GROUP BY，既有行为零变化）；guard 条件 `!has_aggregates && has_group_by` → `PlanError::ParseError("GROUP BY clause is not supported without aggregate functions")`（42601）。
  - 守卫位置：`has_aggregates` 分类（:1857）与 ORDER BY 聚合键预扫描之后、`:2509` 聚合分支之前、004 HAVING 守卫紧前方——同一 `!has_aggregates` 块内 GROUP BY 先于 HAVING（并存形态报 GROUP BY 文案，块内顺序由 Task Definition 固定）；`has_aggregates` 注册面（SELECT 项分类 + ORDER BY 预扫描）零触碰。
  - 守卫注释记裁定要点（ISS56 缺陷主体、design D11、All/空 Expressions 语义、块内先序、句式沿无 FROM 先例 `"GROUP BY clause is not supported without …"`）。
- `src/parser/planner/query.rs::validate_group_by_qualifiers`：整函数连同 doc 注释（:1099-1117，含「既有静默语义保持」自述——design D11 推翻处置对象）删除；grep 全仓（src/ + tests/）零残余引用。
- `src/parser/planner/query.rs` 非聚合臂（原 :2872-2877）：删除孤儿调用及其注释，收拢为直接返回 `plan_with_where`。
- `tests/aggregate_test.rs`：新增 `group_by_without_aggregates_is_named_rejected`——8 个拒绝形态断言（①裸键 `GROUP BY b`、②限定键 `GROUP BY t.b`、③`GROUP BY ALL`、④`GROUP BY b HAVING COUNT(*) > 0` 并存形态断言 GROUP BY 文案且 `!contains("HAVING")` 锁定块内先序、⑤表达式键 `GROUP BY b + 0`、⑥子查询消费、⑦CTAS 源、⑧视图声明消费；①附 42601 sqlstate 断言）+ 2 个聚合对照（`SELECT b, COUNT(*) FROM t GROUP BY b` → `[[10,3]]` 精确行断言；`GROUP BY ALL` → `[[10,3]]` 既有全列键面）。
- `tests/table_alias_resolution_test.rs::unknown_qualifier_in_group_by_and_aggregate_args_is_named`：①单表非聚合形态与③JOIN 非聚合半臂的断言从限定符通道（42P01 携 `x`）改设守卫文案（42601 携 GROUP BY + aggregate）；③聚合半臂与②④聚合参数形态的原限定符断言逐字节保留（限定符通道在聚合查询的见证）；doc 注释增补 006 通道变更记叙（Cycle 001 RED 历史原文保留）。

### 与计划的偏差

1. **（Starting point 指针陈旧，非实质）**：Plan Context 记 `HEAD c47d5ed`；实际执行 HEAD 为 `bfc10cb`（`c47d5ed` 为其祖先——其间 004/005 落地，005 改动面 `ddl_dml.rs::extract_column_constraints` 与本 Cycle 目标 `query.rs` 聚合臂无交集）。目标代码全部行号（:1099-1117 孤儿函数、:1857 分类、:2498-2507 HAVING 守卫、:2509 分支、:2872-2877 非聚合臂）与本 Cycle Plan Context 记载逐一吻合、无漂移；缺陷现场 RED 由 Act 首跑复核（见验证 1，形态①未分组全行与 Plan CLI 实测①逐值一致）。
2. **（First test 形态清单按 A1 枚举补齐两形态，非实质扩覆盖）**：First test 列①–⑥，A1 枚举含「表达式/视图声明消费」且映射写明 A1→本测试——按①–⑥字面实施会使 A1 两枚举形态无直接断言（映射不可满足）。按 Requirements Integrity（不完整覆盖需求不实现）补形态⑤表达式键与⑧视图声明（最终编号①–⑧），同守卫同面同文案，无行为分叉、无范围扩大。
3. **（既有断言两处机械更新，非静默——交 Plan Review 独立确认）**：
   - `aggregate_test.rs` 004 用例 S25 form 3（并存形态 `GROUP BY a HAVING COUNT(*) > 0`）：HAVING 文案断言 → GROUP BY 文案断言。Required behavior 明文固定「同查非聚合两子句时报 GROUP BY 文案（块内顺序固定）」，First test 形态④对同一形态断言新文案——新旧断言不可同真，行为裁定权在执行依据，本更新是其机械后果。该用例断言的是具名拒绝（非静默全行），Stop-when 字面触发条件（「依赖静默忽略、断言未分组全行」）不成立。
   - `table_alias_resolution_test.rs` ①/③非聚合半臂：限定符 42P01 断言 → 守卫 42601 断言。两断言依赖的唯一实现即本 task 按令删除的孤儿函数（A3）；删除后非聚合非空 group_by 的可达行为由 Required behavior 唯一裁定（含限定键→42601），无 Plan 决策悬置。聚合形态（②③聚合臂④）的限定符通道断言原样保留为通道见证。
4. **（回归批构成，非实质）**：GREEN 条目 6 点名目标全部经 `ls tests/` 实测存在（无缺名替换），另并入 `table_alias_resolution_test`（本 change 修改的测试，公共规则›验证 默认档受影响回归集义务）＝ 7 目标一批一次调用。4 个 grep 额外命中 `group_*` 文件按 004 同域核实先例不纳入（事务组域、0 处 SQL GROUP BY 断言）；`select_distinct_test` 不纳入（其 3 处 GROUP BY 用法均含聚合，与本改动无交互）。
5. **（RED 直接观察形态①，非实质覆盖方式）**：新用例首跑在形态① panic，单次 cargo RED 运行直接观察到形态①的未分组全行返回；其余形态改前 RED 由结构事实承载（改前非聚合臂对 group_by 整体丢弃、无按形态分支——②③⑤⑥⑦⑧同路径成功、④命中 004 HAVING 守卫报 HAVING 文案同样背离④断言），改后 GREEN 逐形态独立断言成立（验证 2）。

### 自检发现（Gate 3）

- 需求符合：守卫条件、文案、通道（ParseError→42601）、落点（聚合分支前单点、块内先序）与 Task Definition 逐项一致；Invariants 逐项核对——聚合臂分组装配（含 `GroupByExpr::All` 全列键、`resolve_group_by_item`）在 diff 中零改动；无 GROUP BY 非聚合查询路径逐字节不变（守卫仅非空 group_by 触发）；`has_aggregates` 注册面零触碰；42601 以外错误通道未新增；测试串行（`--test-threads=1`）；无身份证明机制、无判定层。
- Code quality：全量 diff 3 文件 +129/−31（query.rs 41、aggregate_test 99、table_alias_resolution_test 20），无计划外修改；`cargo build --bin rtsql` 无代码警告（唯一 warning 为环境级 `~/.cargo/config` 弃用提示，非项目代码）；测试不以错误原因通过（形态④ `!contains("HAVING")` 锁定先序、各形态断言具名文案非任意错误、对照断言精确行值；编译期警告复查仅编译不运行，无重复验证）。
- Critical/Important 发现：无。遗留 Minor：无。

### 验证命令与实际结果（全部真实运行，串行）

1. **T10-a RED**：`cargo test --test aggregate_test -- --test-threads=1`（First test 命令原样）→ FAILED 1：`group_by_without_aggregates_is_named_rejected` 形态① panic——`QueryResult { rows: [[Number(10)], [Number(10)], [Number(10)]] }` 未分组全行（ISS56 缺陷主体，与 Plan CLI 实测①一致）；既有 20 例全绿。
2. **T10-a GREEN 批（一批一次调用，7 目标全串行）**：`cargo test --test aggregate_test --test aggregate_extension_test --test aggregate_output_shape_test --test group_by_expr_test --test no_from_select_test --test planner_test --test table_alias_resolution_test -- --test-threads=1` → 全部目标 0 failed：实测 planner_test **113 passed 0 failed**、table_alias_resolution_test **19 passed 0 failed**（含更新后的限定符通道用例与未触碰的 in_scope 护栏）；前五目标（aggregate/aggregate_extension/aggregate_output_shape/group_by_expr/no_from_select）在批次内完成且 clean——cargo 多目标串行遇首个失败目标即中止，末两目标（按命令行顺序最后执行）实测完成即证明七目标全过；批次输出过滤截断前五目标的计数行，未重跑已通过的验证（公共规则›验证）。
3. **A3 grep**：`grep -rn validate_group_by_qualifiers src/ tests/` → 零匹配；`grep -rn "既有静默语义保持" src/ tests/` → 零匹配（该短语仅存于本 Cycle 文件 Plan Context 的推翻处置记录正文，属权威记录非产品面残留）；src 内其余 GROUP BY 命中均为文档注释/错误文案/执行器内部，无 crate 内测试受影响。
4. **构建**：`cargo build --bin rtsql` → Finished dev profile，无代码警告；`cargo test --test aggregate_test --test table_alias_resolution_test --no-run` → 编译期无代码警告。
5. **CLI 端到端（真实入口，重建后 `target/debug/rtsql`，`:memory:` one-shot 多语句，`--format json`，退出码与输出实测）**：
   - S29 裸键：CREATE + 3 INSERT + `SELECT b FROM t GROUP BY b` → `{"error":"…Parse error: GROUP BY clause is not supported without aggregate functions; …","sqlstate":"42601"}`、EXIT=3、不返回行。
   - S29 `GROUP BY ALL`：同 set-up → 同文案同 sqlstate、EXIT=3、不返回行（同面）。
   - 聚合对照：同 set-up + `SELECT b, COUNT(*) FROM t GROUP BY b` → `{"columns":["b","count_star"],"rows":[[10,3]]}`、EXIT=0（零误伤）。

### Persisted Evidence

Mode: none（Plan Context 设定），未创建 Evidence 目录。

### Experience Candidates

- Runbook 候选：None（串行测试配方沿用既有 Runbook，无新可重复操作路径）。
- Issue 候选：None（本 Cycle 未新发现 change 范围外实质缺陷；ISS56 本体即本 Cycle 修复对象，004 Response 记录的该相邻缺陷候选随之闭合）。已知非阻塞记录 F10/F11/F12/F13 维持既定处置（不修复），未产生新证据。

### 未解决问题

None。

### change 结构自检

`tasks.md` T10 条目与本 Cycle 实现一致（无任务级状态字段，状态以 Iteration/Cycle 文件表达）；design D11 拒绝裁定与已实现行为一致（守卫条件、文案、All 形态语义、孤儿函数与注释删除均落地）；Iteration/Cycle 文件齐全；本文件 `Review Result` 保持 `pending`、Plan Context 未改动，与流程状态一致。

## Plan Review

- Review Result: accepted

**Findings**

独立检查六项重点（独立阅读完整 diff `36aab42`，4 文件 +186/−33，merge-base `bfc10cb` 为唯一父；不重复运行已沿用的验证，沿用结论注明来源）：

1. **守卫判定与单点——成立**：`has_group_by` = `GroupByExpr::All → true` / `Expressions(exprs) → !exprs.is_empty()`（空 `Expressions` 既有行为零变化）；guard `!has_aggregates && has_group_by` → `PlanError::ParseError("GROUP BY clause is not supported without aggregate functions")`（42601）。插入位置在聚合分支（:2509）之前、004 HAVING 守卫紧前方——同一 `!has_aggregates` 块内 GROUP BY 先于 HAVING（代码顺序核实，形态④ `!contains("HAVING")` 断言与之对应）；`has_aggregates` 注册面（SELECT 项分类 + ORDER BY 预扫描）在 diff 中零触碰。
2. **孤儿删除完整性——成立**：`validate_group_by_qualifiers` 整函数连同 doc 注释（含「既有静默语义保持」自述）删除；非聚合臂收拢为直接返回 `plan_with_where`。本 Review 独立 grep 复核：`validate_group_by_qualifiers` 与「既有静默语义保持」在 src/ 与 tests/ 均零匹配。行为等价：守卫使 else 臂仅在 group_by 为空/None 时可达，被删调用对空 `Expressions` 本为 no-op（`if let Expressions` 循环空集、`All` 被 `if let` 跳过）——无 GROUP BY 的 where 路径字节不变成立；非聚合非空 GROUP BY 从静默/42P01 限定符通道收敛为 42601 点名，即 ISS56 修复本体（D11 裁定）。
3. **两处既有断言更新——独立确认成立，非静默放行**：
   - `aggregate_test` form 3：旧断言要求 `contains("HAVING")`、新断言要求 `!contains("HAVING")`——新旧断言机械不可同真（一者含一者不含同一消息）；Required behavior 明文固定「并存形态报 GROUP BY 文案（块内顺序固定）」、First test 形态④对同一形态断言新文案，本更新是执行依据的机械后果，且新断言严格更强（`!contains` 锁定块内先序）。该用例断言的是具名拒绝（非静默全行），Stop-when 字面条件（「断言未分组全行」）不触发。
   - `table_alias_resolution_test` ①/③非聚合半臂：旧断言（42P01 携限定符 `x`）依赖的唯一实现即被删孤儿函数（grep 零匹配确认无第二实现通道），新断言设守卫文案（42601 含 GROUP BY + aggregate）——Required behavior 对「非聚合限定键」唯一裁定，无 Plan 决策悬置。聚合形态 ②/③聚合半臂/④ 的 `contains('x')` 断言经当前文件读核**逐字节保留**（限定符通道在聚合查询的见证）。全仓无依赖静默忽略语义（断言未分组全行）的合同测试被放行——本 Review 独立排除组复核：4 个 `group_*` 事务域文件 0 处 GROUP BY、`select_distinct_test` 3 处用法均含聚合，与 Act 声明一致。
4. **A1 断言面 ①–⑥ 扩为 ①–⑧——成立，属 Requirements Integrity 补齐而非扩面**：A1 枚举含「表达式/视图声明消费」且映射明写 A1→本测试；按 First test ①–⑥ 字面实施会使两枚举形态无直接断言（映射不可满足）。补齐两形态同守卫同面同文案、无行为分叉，范围仍在 S29/A1 枚举内；执行约束 3（不完整覆盖需求不实现）支持补齐方向。
5. **回归批构成——成立**：GREEN 条目 6 点名目标经 `ls tests/` 实测在位（本 Review 复核 7 个批次成员文件全部存在，无缺名替换）；并入 `table_alias_resolution_test` 是公共规则›验证 默认档「本 change 新增或修改的测试」义务；4 个 `group_*` 事务域文件排除经本 Review 独立 `grep -c` 复核（0 处 GROUP BY）沿 004 同域先例；`select_distinct_test` 排除成立（3 处 GROUP BY 均包裹聚合）。
6. **CLI 三形态结论与代码一致**：守卫 → ParseError 42601（既有映射未动）与 CLI 文案/sqlstate/EXIT=3/不返回行一致；聚合对照 `[[10,3]]` EXIT=0 与聚合臂分组装配零改动一致。验证结论沿用 Act Response（`36aab42` 验证段：RED 形态①未分组全行 → GREEN 7 目标批全 0 failed（planner 113/0、table_alias 19/0 实测计数，前五目标由 cargo 多目标遇败即中止语义经末两目标完成成立）、CLI 三形态、构建无警告——覆盖未变化）。

**偏差分类（五项，全部非阻塞）**：

1. Starting point 指针陈旧（Plan Context 记 `c47d5ed`、实际执行 `bfc10cb`）——**现状变化**；目标代码全部行号零漂移，RED 形态①与 Plan CLI 实测逐值一致。
2. First test ①–⑥ → ①–⑧——**Plan 遗漏**（清单窄于 A1 枚举），Act 按 Requirements Integrity 补齐，有利方向、非实质。
3. 两处既有断言更新——**Plan 遗漏**（Task Definition 未列被删实现的依赖断言）+ **Act 偏离执行方式**（以 Response 记录交 Plan Review 独立确认替代中途返回 Plan；Risks 预案「发现即报告、不静默改写」以非静默方式满足）——经本 Review 第 3 项独立确认后闭合，非阻塞。
4. 回归批 7 目标（6 点名 + 被改测试）——**Act 偏离（有利方向）**：默认档受影响回归集义务，执行依据 GREEN 条目本身允许实测调整并记录。
5. RED 单次运行直接观察形态①（其余形态由结构事实承载）——**Act 偏离执行方式、非实质**：改前非聚合臂对 group_by 整体丢弃、无按形态分支（②③⑤⑥⑦⑧同路径成功、④命中 004 守卫同样背离断言）；与 004/005 Review 先例同判。

新增 Minor finding：无。F10/F11/F12/F13 维持既定非阻塞处置（不修复）。范围外 Issue 候选：无（ISS56 本体随本 Cycle 闭合，004 记录的相邻缺陷候选随之关闭）。

**Evidence**

- diff 独立阅读：`git show 36aab42`（代码 3 文件 +129/−31，与 Act Response 自检计数一致；Cycle 文件 +57/−2）。
- 本 Review 独立运行的定向命令：`grep -rn validate_group_by_qualifiers src/ tests/` → 零匹配；`grep -rn "既有静默语义保持" src/ tests/` → 零匹配；`ls tests/`（批次 7 成员在位）；`grep -c "GROUP BY"`（group_commit_protocol/group_recovery/group_statement_matrix/group_tx_session 四文件全 0；group_by_expr_test 22 处且在批内）；`grep -rn "GROUP BY" tests/select_distinct_test.rs` → 3 处均含聚合；`tests/table_alias_resolution_test.rs` 当前文件读核（②③聚合半臂④ `contains('x')` 逐字节保留）。
- 沿用（来源注明，未重跑）：RED/GREEN 批与 CLI 三形态——Act Response `36aab42` 验证段，覆盖未变化。

**Follow-up Decision**

A1（R15/S29 全形态 42601 点名拒绝）、A2（聚合 GROUP BY 零回归 + 004 守卫共存先序）、A3（孤儿函数与注释删除 grep 零残余）全部成立：映射测试在 diff 内且 GREEN、grep 独立复核零残余、聚合对照精确行断言 `[[10,3]]` 见证聚合通路。六项重点独立检查全部成立；五项偏差分类齐全且全非阻塞；两处既有断言更新独立确认为执行依据机械后果，无静默依赖合同测试被放行。既有 Acceptance 无 gap、无当前 Cycle 修复需要——按 references/iteration-planning.md Review 分类记 `accepted`，Iteration 006 完成，Map 不变，无 rework/replan。

**Next Cycle**

None

**Next Iteration**

iterations/003-final-regression/000-initial.md（本 Review 同时展开：全量档收尾，Gate 2 PASS，Status ready）
