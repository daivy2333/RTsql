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

- Status:

### 实际改动

### 验证

## Plan Review

- Review Result: pending

**Findings**

**Evidence**

**Follow-up Decision**

**Next Cycle**

**Next Iteration**
