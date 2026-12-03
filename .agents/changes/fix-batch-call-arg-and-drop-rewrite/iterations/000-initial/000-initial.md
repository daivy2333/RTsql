# Iteration 000 / Cycle 000: CALL 实参接受负数字面量（ISS60）

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T1, T2（Iteration 000）
- Inherited scope: R1 全部场景（S1.1–S1.8）；design D1；任务清单与验证边界（change `tasks.md` Iteration 000）
- Excluded scope: R2/R3（Iteration 001）；`+1` 折叠、表达式白名单、ISS61 全部内容；对其他字面量消费面（build_expression / extract_insert_values / extract_default_value / literal_for_column）的任何改动

**Objective**

`CALL name(-<数值字面量>, …)` 计划期折叠为负 `Value` 直传 handler（handler 收到 `Value::Int(-n)` / `Value::Float(-f)`）；边界拒绝面（`-'a'`、`-?`、`+1`、列引用、聚合、子查询、命名参）逐形态维持 0A000 `CALL ARGUMENT` 且消息文本不变；受影响回归集全绿。

**Investigation Facts**

- Starting point: 分支基点 master `b51d6b9`（产品代码自 ms63 收尾合并 8822fbb 起未变化；ISS60/ISS61 登记时已复核 `git diff 8822fbb HEAD -- src/ tests/` 为空）。变更前基线（本会话 2026-12-03 在本 worktree 实跑，串行）：`caller_operation_test` 12 passed / `caller_operation_tx_test` 未单独跑（同域 MS63 收尾全量 0 failed 在档）/ `ddl_catalog_transactional_test` 3 passed / `ddl_layout_publication_test` 13 passed / `drop_persistence_test` 11 passed / `ddl_crash_recovery_test` 6 passed，全部 0 failed。当日全量分批 0 failed（SNAPSHOT/MS63 收尾结论，2026-12-03）。
- Current-State Evidence:
  - `build_call`（`src/parser/planner/mod.rs:719-772`）：名字/arity 检查（42883）后逐实参匹配——`FunctionArg::Unnamed(FunctionArgExpr::Expr(expr))` 之外直接拒绝；`Expr::Value` 且 `is_placeholder_value` → `CallParamSlot`（计划期置 `Value::Null`）；其余 `Expr::Value` → `value_from_sqlparser` 直转；`_ =>` → `PlanError::UnsupportedStatement("CALL ARGUMENT (only literal values and placeholders are supported)")`，经 `PlanError::sqlstate()` 映射 0A000（`src/parser/error.rs:87`，映射测试 `error.rs:185-196`）。**负数字面量（`UnaryOp{Minus, Value}`）现落该拒绝臂**。
  - sqlparser 0.44.0 前缀负号不折叠：`CALL op(-1)` 的 AST 为 `Expr::UnaryOp{op: Minus, expr: Box(Expr::Value(Number("1")))}`（分析文档 F1，行号按 b51d6b9 核实）。
  - 折叠先例同形四处：`build_expression`（`src/parser/planner/expression.rs:702-721`，UPDATE SET 面，`Value::Int(n)→Int(-n)`/`Float(f)→Float(-f)`/其他 `UnsupportedValue`）、`extract_insert_values`（`ddl_dml.rs:1010-1027`，含 I040 注释）、`extract_default_value`（`ddl_dml.rs:1258-1286`）、`literal_for_column`（`ddl_dml.rs:917-953`）。
  - `value_from_sqlparser`（`src/parser/value.rs:8-30`）：`SqlValue::Number` 先 i64 后 f64；`SingleQuotedString`/`Null`/`Boolean` 各有臂；其余 `UnsupportedValue`。**折叠臂的匹配条件必须显式限定 `SqlValue::Number`**——字符串/Null/Bool/占位符操作数若先转换再取负会得到错误负值或 UnsupportedValue 而非 CALL ARGUMENT 拒绝。
  - 占位符 walker 对 CALL 实参位可编号计数且遍历 UnaryOp 内层（`src/parser/placeholder.rs:308-315,658`，分析 F6）：`CALL op(-?)` 内层 `?` 被改写编号后形态拒绝仍在计划臂，观察结果为 0A000（先于参数个数校验）。
  - `CallNode.args: Vec<Value>`（`src/executor/plan.rs:121-135`，字段注释「字面量直传」）；执行臂 `(handler)(context, node.args.clone())`（`src/pipeline.rs:1725-1757`）——折叠后 handler 直接收终值，下游无求值层。
  - 既有见证：`tests/caller_operation_test.rs::non_literal_argument_forms_are_rejected_0a000`（:193-212）只含列引用/子查询两形态，断言 0A000 + 消息含 "argument"（大小写不敏感）+ 零副作用尾断言；`placeholder_arguments_flow_through_param_channel`（:214-236）见证占位符通道。全 tests 目录无负数形态 CALL 用例。
  - CLI/serve 注册表恒空（A11 裁定）：CALL 任何实参 42883，本 change 不触及。
- Code and Critical Path: `SQL 文本 → sqlparser parse（UnaryOp 不折叠）→ placeholder walker（编号，形态不变）→ build_call（白名单执法点，唯一改动点）→ CallNode.args（直传合同）→ pipeline CALL 执行臂（handler 直收）`。错误路径：`PlanError::UnsupportedStatement` → sqlstate 0A000，计划期产生、执行器未构造、零副作用。

**Implementation Guidance**

- 折叠臂内部写法（先 `value_from_sqlparser` 转换后匹配 Int/Float 再取负并对其余值拒绝，与先例同构；或直接匹配 `SqlValue::Number` 文本转换取负）为非实质实现选择，留 Act，以「非数值操作数落 CALL ARGUMENT 拒绝臂、不产 `UnsupportedValue`」为准。
- 新用例的 handler 实参捕获可仿文件内既有 handler 形态（写表后 `rows()` 断言，或共享捕获槽），非实质。
- 顺序：先 T1（RED 基准 + 边界见证），后 T2（实现 GREEN）。

**Task Definitions**

### T1: R1 先行测试组——负数接受 RED + 边界拒绝见证

- Requirement/Scenario: R1；S1.1、S1.2（RED）；S1.3、S1.4、S1.5、S1.6（变更前 GREEN 的边界见证）
- Depends on: None
- Targets: `tests/caller_operation_test.rs`（新增用例组；既有 12 用例不动）
- Current behavior: `CALL op(-1)` / `CALL op(-1.5)` → 0A000 `CALL ARGUMENT`（拒绝臂）；`-'a'` / `-?` / `+1` / 列引用 / 子查询同面 0A000
- Required behavior: 本 task 只建立测试基准——负数接受用例断言 handler 收到 `Value::Int(-1)` / `Value::Float(-1.5)` 且语句成功（实现前必然 RED）；边界用例断言维持 0A000、消息含 "argument"、零副作用（本 task 内 GREEN，T2 后保持 GREEN）
- Preserve: 既有用例与断言纪律（`expect_sqlstate` + 消息包含 + 零副作用尾断言）逐字风格；单用例自带独立现场（M19）
- Forbidden: 不改任何产品代码；不写 `+1` 接受断言；不创建 Evidence 目录
- First test: `cargo test --test caller_operation_test -- --test-threads=1` → 负数接受用例 RED（0A000 现场即 ISS60 登记的未确认项 U1 之实证）、边界用例 GREEN
- GREEN condition: 不适用（本 task 交付 RED 基准）
- Verification: 上述命令实际输出（失败用例名与断言消息）记入 Act Response
- Stop when: 负数接受用例不在计划期失败（现状已接受负数 ⇒ 调查失效，返回 Plan）；或 `-?` 的观察结果不是 0A000 `CALL ARGUMENT`（walker 交互与 F6 不符，返回 Plan）

### T2: R1 实现——build_call 折叠臂与回归 GREEN

- Requirement/Scenario: R1；S1.1–S1.8 全部
- Depends on: T1
- Targets: `src/parser/planner/mod.rs::build_call`（实参匹配段 + 函数 doc comment）
- Current behavior: 两接受臂（占位符槽位 / 裸 `Expr::Value` 直转）+ `_ =>` 拒绝臂；`UnaryOp` 一律拒绝
- Required behavior: 拒绝臂前增一臂——`Expr::UnaryOp{op: Minus, expr: inner}` 且 `inner` 为 `Expr::Value(SqlValue::Number(_))` → 转换后取负（`Value::Int(-n)` / `Value::Float(-f)`）进入 `args`；其余一切 `UnaryOp` 形态（非数值操作数、占位符操作数、`UnaryOp::Plus`）落既有拒绝臂，错误文本逐字节不变；doc comment 补一句折叠说明（与 MS11 先例呼应）
- Preserve: 占位符槽位通道与编号计数；名字/arity 42883 面；`CallNode.args` 直传合同；`UnsupportedStatement` Display 与 0A000 映射；既有 12 用例全绿
- Forbidden: 不改 `placeholder.rs`、`value.rs`、`error.rs`、`expression.rs`、`ddl_dml.rs`；不改其他任何字面量消费面；不放宽白名单到表达式
- First test: T1 用例组（已 RED）
- GREEN condition: T1 全部用例 + 既有 12 用例全绿
- Verification: `cargo test --test caller_operation_test -- --test-threads=1`、`cargo test --test caller_operation_tx_test -- --test-threads=1`、`cargo test --lib -- --test-threads=1` 各自 0 failed；S1.7（折叠+占位符并存）由 T1/T2 用例承载、S1.8 由既有空注册表 42883 见证沿用
- Stop when: 折叠臂引入后占位符计数/编号与折叠交互出现与 F6 矛盾的形态；或 `--lib` 出现本改动无法解释的失败（返回 Plan）

**Invariants**

- 0A000 拒绝面收窄仅限 `UnaryOp{Minus, 数值 Value}` 一种形态；其余形态的 SQLSTATE、错误文本、零副作用语义逐字节不变。
- 折叠发生在计划期字面量转换位，无行依赖、无求值时点变化；`CallNode.args` 直传合同不变。
- CLI/serve 恒空注册表 42883 面不变；占位符参数通道行为不变。
- 空间边界：本 Cycle 只改 `build_call` 及其 doc comment 与 `caller_operation_test.rs` 新用例。

**Acceptance**

- S1.1 handler 收到 `Value::Int(-1)`；S1.2 `Value::Float(-1.5)`；S1.3–S1.6 维持 0A000 + 消息含 argument + 零副作用；S1.7 折叠与占位符槽位并存正确；S1.8 空注册表 42883 不变（既有见证沿用）。
- 验证边界三命令（caller_operation_test / caller_operation_tx_test / --lib，串行）全部 0 failed。

**Verification**

- `cargo test --test caller_operation_test -- --test-threads=1` → 全绿（含 T1 新用例）。
- `cargo test --test caller_operation_tx_test -- --test-threads=1` → 0 failed（实参通道同源回归）。
- `cargo test --lib -- --test-threads=1` → 0 failed（parser 单元含 error 映射与占位符计数）。
- 基线来源：本会话变更前实跑（caller_operation_test 12 passed，2026-12-03，本 worktree b51d6b9）；其余覆盖未变化处沿用 MS63 收尾结论。

**Gate 2 Readiness**

Gate 2 通过：Step 5 审查 11 项逐项通过（无 TBD/未批准裁剪；tasks/design/本 Cycle 一致；Current-State Evidence 来自当次实跑与代码核实；调用者/影响面/测试入口已定位；RTM 无 Missing；验证直接观察目标行为、无身份证明机制与判定层）。用户批准计划项由 goal 授权（autopilot 注入，2026-12-03）覆盖，区别于跳过；无 BLOCKED 项。

**Persisted Evidence**

- Mode: none

**Risks and Notes**

- `-(i64::MIN)` 溢出面：正数字面量文本 `9223372036854775808` 不解析为 i64 先落 Float，该形态经本路径不可达 Int 取负溢出，与四先例同现状，不在本 Cycle 处理。
- `CALL op(-?)` 的占位符已被 walker 编号计数：即使语句在计划臂被拒，计数已发生——观察结果仍是计划期 0A000（先于参数校验），T1 边界用例以此为准。
- 非实质未知项：无。

## Act Response

- Status: reported

### 实际改动

- `src/parser/planner/mod.rs::build_call`（实参匹配段 + doc comment，唯一产品改动点）：
  - 拒绝臂前新增 `Expr::UnaryOp { op: sqlparser::ast::UnaryOperator::Minus, expr: inner }` 臂：`inner` 为 `Expr::Value(SqlValue::Number(n, _))` 时按 `value_from_sqlparser` 同序转换取负（先 i64 → `Value::Int(-n)`，f64 → `Value::Float(-f)`）直入 `args`——`CallNode.args` 直传合同不变；`inner` 其余形态（字符串 / Null / Bool / 占位符）与一切其他 `UnaryOp`（含 `Plus`）落既有 `UnsupportedStatement("CALL ARGUMENT (only literal values and placeholders are supported)")` 拒绝臂，错误文本逐字节不变，不产 `UnsupportedValue`（D1 准则）。0A000 拒绝面收窄仅 `UnaryOp{Minus, 数值 Value}` 一种形态。
  - 函数 doc comment 增补前缀负号折叠说明一条（与 `build_expression` / `extract_insert_values` 的 Minus 折叠先例同构，ISS60）。
  - `-(i64::MIN)` 溢出面与四先例同现状：文本 `9223372036854775808` i64 解析失败落 f64 → `Float(-9.22…e18)`，本 Cycle 不处理（Plan Risks 在档）。
- `tests/caller_operation_test.rs`：新增 `write_one_arg_handler` 助手与三用例——`negative_literal_arguments_fold_and_reach_handler`（S1.1/S1.2，断言 handler 经落表收到 `Value::Int(-1)` / `Value::Float(-1.5)`）、`negative_unary_boundary_forms_stay_rejected_0a000`（S1.3–S1.5，0A000 + 消息含 argument + 零副作用）、`folded_negative_literal_coexists_with_placeholder_slot`（S1.7，`execute_with_params("CALL add_row(-1, ?)", [Int(3)])` → handler 收到 `[Int(-1), Int(3)]`）。既有 12 用例未动；S1.6/S1.8 沿用既有见证。

### 与计划的偏差

1. **S1.4（`CALL op(-?)`）触发方式等价调整**（Investigation Facts F6 的顺序断言有误，实质事实成立）：计划假设「0A000 先于参数个数校验」，实测层序为 walker 编号计数 → 入口参数个数校验（`pipeline.rs::parameter_count_mismatch`，MS31，注释明言计划前，42601）→ 计划期形态拒绝（0A000）。`execute_sql` 零参数下观察结果为 42601「Parameter count mismatch: expected 1 placeholder(s), got 0 parameter(s)」。walker 遍历 UnaryOp 内层并编号计数这一 T2 依赖的实质事实与 F6 一致（上述 42601 消息即 walker 计数直接见证），T1 Stop when 的实质（walker 交互与 F6 不符 ⇒ T2 前提失效）不成立，按非实质偏差处理：边界用例改经 `execute_with_params("CALL op(-?)", &[Value::Int(1)])` 按数供给参数后到达计划拒绝臂，S1.4 验收可观察结果（0A000 + 消息含 argument + 零副作用）不变。建议 Plan Review 将 F6 / S1.4 的顺序断言按此修正（归类：Plan 错误，非阻塞 Minor finding）。
2. **S1.7 用例归入 T1 测试组一次建立**（tasks.md 映射 S1.7→T2）：S1.7 是 T2 改动的目标行为，按 TDD 先行测试原则与 S1.1/S1.2 同组在 T2 实施前建立并实测 RED（现状 0A000），T2 后 GREEN。空间边界不变（仍只新增 `caller_operation_test.rs` 用例）。
3. **折叠臂实现取 Guidance 第二形态**：「直接匹配 `SqlValue::Number` 文本转换取负」（先 i64 后 f64 与 `value_from_sqlparser` 同序、数值域取负），非数值操作数落 CALL ARGUMENT 拒绝臂、不产 `UnsupportedValue`——Implementation Guidance 明示留 Act 的非实质选择。

### 自检发现

- Gate 3（T1）：首轮边界用例 RED 原因为 42601（见偏差 1），修正触发方式后复跑，边界用例变更前 GREEN 实测成立，负数接受两用例 RED 实测成立（0A000 `CALL ARGUMENT` 现场，即 ISS60 缺陷面实证）。
- Gate 3（T2）：折叠臂臂体 rustfmt 换行修正一次（纯格式；修正改变了 tx_test / `--lib` 结论产生后的代码状态，两命令按最终状态补跑各一次）。`rustfmt --check` 下 mod.rs 与新测试代码无漂移；crate 存量 165 处既有漂移（`key_cache.rs`、`check.rs`、测试文件 362 行既有用例等）先于本 Cycle，未触碰。
- `cargo check --all-features` 无本改动引入的警告。
- 遗留 Minor 问题：无。未解决问题：无。范围外实质缺陷：无（计划阶段报告的陈旧窄化意图×发布后 DDL、陈旧意图×整表 DROP 两个 Issue 候选属 Iteration 001 的 D4 范围，本 Cycle 未触碰，不重复报告）。

### 验证

全部串行（`--test-threads=1`），基于最终代码状态实跑：

- `cargo test --test caller_operation_test -- --test-threads=1` → **15 passed / 0 failed**（既有 12 + 新 3）。T1 阶段 RED 基准实测：`negative_literal_arguments_fold_and_reach_handler` 与 `folded_negative_literal_coexists_with_placeholder_slot` 失败于 `Plan error: Unsupported statement type: CALL ARGUMENT (only literal values and placeholders are supported)`（sqlstate 0A000），T2 后转 GREEN；边界用例变更前即 GREEN、改后保持。
- `cargo test --test caller_operation_tx_test -- --test-threads=1` → **7 passed / 0 failed**（实参通道同源回归；`serve_call_is_named_42883` 沿用为 S1.8 serve 面见证）。
- `cargo test --lib -- --test-threads=1` → **581 passed / 0 failed / 1 ignored**（既有忽略项；parser 单元含 error 映射与占位符计数）。
- S1.8 空注册表 42883 由既有 `call_with_empty_registry_is_named_42883`、`cli_call_without_registration_is_named_42883` 及 tx 套件 `serve_call_is_named_42883` GREEN 沿用，本 Cycle 未触及该面。
- Persisted Evidence：Mode none（按 Plan 设定，未创建 evidence 目录）。
- Experience Candidates：None。
- Issue 候选：None。

## Plan Review

- Review Result: accepted

**Findings**

独立检查（代码、diff merge-base b51d6b9 → HEAD 2dc6a3d、验证结论核对）完成，既有 Acceptance 全部满足；发现均为非阻塞 Minor finding：

1. **F6 / S1.4 层序断言有误——Plan 错误（非阻塞，采纳 Act 建议归类）**。Plan Investigation Facts 断言 `CALL op(-?)`「0A000 先于参数个数校验」；实际层序为占位符 walker 编号计数 → 入口参数个数校验（`pipeline.rs::parameter_count_mismatch`，MS31；`execute_in_tx_with_params` :1491-1493 与 `execute_staged` :1975-1977 两处计数门均先于 `plan_stage` 调用，:2081-2083 注释明言「拒绝发生在计划前」）→ 计划期形态拒绝（0A000）。零参 `execute_sql` 路径观察 42601 而非 0A000；Act 将边界用例改经 `execute_with_params("CALL op(-?)", &[Value::Int(1)])` 按数供给后到达计划拒绝臂。独立核实：S1.4 验收可观察结果（0A000 + 消息含 argument + 零副作用）不变且实测 GREEN；walker 遍历 UnaryOp 内层这一 T2 依赖的实质事实与 F6 一致（`placeholder.rs:658` `Expr::UnaryOp { expr, .. } => self.walk_expr(expr)`、:308-315 CALL 实参遍历；42601 消息计得 1 个占位符即计数直接见证）。Plan Context 不可改写，本条为该事实的权威修正，后续引用 F6 层序时以本条为准。
2. **S1.7 用例建立时点——Plan 映射含混，Act 按 TDD 正确方向解决（非阻塞）**。tasks.md RTM 将 S1.7 First Test 映射到 T2，而 Cycle T2 Task Definition 的 First test 引用「T1 用例组（已 RED）」，未钉住用例建立时点。Act 将 S1.7 用例归入 T1 组、在 T2 实施前建立并实测 RED（0A000）、T2 后 GREEN——满足 TDD 先行测试铁律与 T2 的 S1.7 验证职责，空间边界不变。属 Plan 遗漏（映射精度不足），非实现缺口。
3. **折叠臂取 Implementation Guidance 第二形态——Plan 预留的非实质选择，非偏差**。直接匹配 `SqlValue::Number` 文本转换（先 i64 后 f64）与 `value_from_sqlparser`（`src/parser/value.rs:8-16`）逐结构同构，连两段均解析失败的兜底错误 `ParseError("Invalid number: {n}")` 亦同形（实际不可达：sqlparser 词法保证 Number 文本可解析）；Guidance 判据「非数值操作数落 CALL ARGUMENT 拒绝臂、不产 UnsupportedValue」经代码核实满足。
4. **表面检查（Gate 3 遗留面）**：无死代码、无调试残留、命名与文件内先例一致（`write_one_arg_handler` 镜像 `write_two_args_handler` 形态）。一处非问题观察：边界用例对 arity-1 `op` 复用 `write_two_args_handler`——若拒绝面回归误接受，handler 将因 `args[1]` 越界 panic 使测试失败，属意外加固，无行动项。rustfmt 与 crate 存量漂移面沿用 Act 自检结论（本 Cycle 触碰文件无漂移）。

**Evidence**

- 独立阅读 diff（b51d6b9 → 2dc6a3d）：产品改动仅 `src/parser/planner/mod.rs`（`build_call` doc comment + 新折叠臂，位于 `_ =>` 拒绝臂之前，拒绝文本与既有臂逐字节一致）与 `tests/caller_operation_test.rs`（新增 helper + 3 用例，0 删除，既有 12 用例未动），与 Invariants 空间边界一致；工作区干净（0 处未提交改动）。
- 代码核实：`src/parser/value.rs:8-16`（i64→f64→ParseError 序）；`src/pipeline.rs:1489-1506、1974-1991、2081-2091`（计数校验先于 `plan_stage`，42601）；`src/parser/placeholder.rs:300-315、650-660`（CALL 实参遍历 + UnaryOp 内层遍历）；`build_call` 现文（mod.rs:718-800 区域）与新用例断言逐条对照 Act Response 一致。
- 验证结论沿用 Act Response（最终代码状态实跑，串行 `--test-threads=1`）：`caller_operation_test` 15 passed / 0 failed（12 既有 + 3 新）、`caller_operation_tx_test` 7 passed / 0 failed、`--lib` 581 passed / 0 failed / 1 ignored；T1 阶段 RED 基准（两接受用例失败于 0A000 CALL ARGUMENT 现场）实测在档。核对公共规则 › 验证 重跑触发条件：结论与代码/diff 无矛盾、被覆盖代码在结论产生后未变化（HEAD 2dc6a3d 即结论基线）、无可疑输出——不触发定向审计，未重复运行。
- ISS60 登记面覆盖核对（主仓库 `.agents/issues/ISS60-call-negative-literal-argument.md`）：登记缺陷面为「build_call 只收裸 `Expr::Value`，`UnaryOp{Minus, Value}` 落 0A000」——折叠臂精确覆盖该面；登记建议的最小修复形态（拒绝臂前增折叠臂、非数值/`-?`/`+1` 维持拒绝、单文件单符号）逐项兑现；登记未确认项 U1（0A000 拒绝现场未独立实测）由 T1 RED 实跑直接观测补证；悬置项 U2（`+1`）按 proposal「明确不做」维持拒绝并在边界用例见证。登记处置栏更新（open → fixed）属交付后 docs-maintainer 职责（条目在主仓库），不在本 Review 范围。

**Follow-up Decision**

接受（accepted）。Act 报告的三项偏差逐项独立核实：偏差 1 为 Plan 错误（非阻塞，Act 等价调整正确且验收可观察结果不变）；偏差 2 为 Plan 映射含混（Act 按 TDD 方向解决，非阻塞）；偏差 3 为 Plan 明示预留的非实质选择（非偏差）。既有 Acceptance（S1.1–S1.8 + 验证边界三命令串行 0 failed）全部满足，无当前 Cycle 修复项，无 rework/replan 事由；ISS60 修复面完整覆盖登记缺陷。Finding 1 的层序修正以本 Review 为权威记录（Plan Context 冻结不改写），Iteration 001 展开及后续引用 F6 时以此为准。

**Next Cycle**

None

**Next Iteration**

Iteration 001「DROP COLUMN 目录发布重跑幂等收敛（ISS61 关闭）」（change `tasks.md` Iteration Map；目录与首 Cycle 尚未创建）——按本次派发边界由调度器下一批派发展开，本 Review 不展开。
