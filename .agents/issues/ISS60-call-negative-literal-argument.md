# CALL 实参白名单不接受负数字面量——build_call 只收裸 Expr::Value，UnaryOp{Minus, Value} 落 0A000 点名拒绝臂，与 MS60 A9「字面量」合同及四处折叠先例不一致（lib 注册操作 CALL 面可达，低严重度）

- Status: closed
- Filed: 2026-12-03
- Source: ms63 change Iteration 001 Act Response Issue 候选（候选原文：`git show 8822fbb^2^:.agents/changes/ms63-declarative-check-constraint/iterations/001-full-write-gates/000-initial.md` :194/:221，act 按「只报告不登记」规则报告）+ 定向微观调查 `.agents/analysis/2026-12-03-call-negative-literal-argument.md`；登记依据用户裁定（2026-12-03）原话：「可以合做一个change然后规划解决掉吧」——两项确证缺陷并入一个 fix-batch change
- Environment: Linux x86_64（WSL2）。证据代码 revision：master `b51d6b9`（登记时 HEAD；产品代码自 ms63 收尾合并 `8822fbb` 起未变化——`git diff 8822fbb HEAD -- src/ tests/` 为空，登记时复核）；sqlparser 0.44.0

## 缺陷描述

预期（MS60 绑定决策 A9 与 design D12、MS60 milestone Status、SNAPSHOT 一致措辞）：`CALL name(字面量 | 占位符, …)`，点名拒绝面仅列引用/聚合/子查询三类；项目词汇自 I040/MS11 起把 `-<number>` 定性为「负数字面量」，并在四个字面量消费面折叠（`build_expression`、`extract_insert_values`、`extract_default_value`、`literal_for_column`）。

实际：`src/parser/planner/mod.rs::build_call`（实参匹配臂 :741-764）白名单只接受裸 `Expr::Value`；sqlparser 0.44 前缀负号不折叠（AST 为 `Expr::UnaryOp{op: Minus, expr: Value}`），`CALL op(-1)` 落 `_ =>` 拒绝臂 → `UnsupportedStatement("CALL ARGUMENT (only literal values and placeholders are supported)")` → SQLSTATE 0A000。`build_call` 是唯一没有 `UnaryOp::Minus` 折叠臂的字面量消费面——MS11 以来形成的折叠先例未同步到该面，承诺接受集（「字面量与占位符」）与实现接受集（裸 Value）错位，拒绝消息对 `-1` 的事实定性失真（它按项目词汇是字面量）。

可达性：lib 调用方经 `register_operation`（`src/database.rs:1933`）注册操作后 `CALL op(-1)` 确定可达；CLI/serve 注册表恒空（A11 裁定），现场不可达（42883）。实证：ms63 001 Cycle 撰写 S8c 用例时 `CALL add_row(1, -3)` 被拒、改用 `0`；同一轮同日 `UPDATE ... SET age = -1` 合法——同一形态在相邻字面量面的待遇差异被直接对照实证。既有见证测试 `non_literal_argument_forms_are_rejected_0a000` 只含列引用与子查询两形态，无负数形态。

根因：Confirmed（代码链 F1/F2 + 合同措辞 F7 + 四先例 F4，见分析文档；拒绝现场未独立实跑，见证据节未确认项）。严重度：低——拒绝点名、计划期零副作用、0A000 自洽，有可操作替代（占位符参数通道 `execute_with_params` 或 handler 侧取反），无数据正确性风险。

## 影响

当前：None——未爆发故障。潜在（Inferred）：lib 调用方无法以 SQL 文本向注册操作传负字面量实参；同一输入形态在 INSERT VALUES / UPDATE SET / DEFAULT 位合法、CALL 位拒绝，「已承诺能力未兑现 + 同类面不一致」型错误语义。

## 事件记录

None。缺陷在 ms63 Iteration 001 实施中被发现拦截（S8c 用例撰写时），未引发故障。

## 处置

scheduled → 已批准并入 fix-batch change（待规划）（用户裁定 2026-12-03 原话：「可以合做一个change然后规划解决掉吧」；与 ISS61 同批）。分析文档处置建议：最小修复为 `build_call` 拒绝臂前增 `UnaryOp{Minus, 数值 Value}` 折叠臂（四先例同形，非数值/`-?`/`+1` 形态维持拒绝），单文件单符号；最终方案由 fix-batch change 规划裁定。change 立项并交付后由后续登记更新本栏为 fixed → change。

fixed → fix-batch-call-arg-and-drop-rewrite Iteration 000 交付（2026-12-03，act `2dc6a3d`：`build_call` 拒绝臂前增 `Expr::UnaryOp{op: Minus, expr: SqlValue::Number}` 计划期折叠臂——先 i64 后 f64 转换取负直入 `CallNode.args`，非数值/`-?`/`+1` 形态维持既有 0A000 `CALL ARGUMENT` 拒绝且错误文本逐字节不变，与分析文档最小修复建议同形；Iteration 000 Review Result accepted `0be2469`，登记面覆盖核对通过——折叠臂精确覆盖登记缺陷面、单文件单符号逐项兑现；登记未确认项「`CALL op(-1)` 的 0A000 拒绝现场未独立实测」由 T1 先行测试 RED 实跑补证：两接受用例失败于 `Plan error: Unsupported statement type: CALL ARGUMENT (only literal values and placeholders are supported)`（0A000）现场；验证串行全绿：caller_operation_test 15 passed、caller_operation_tx_test 7 passed、`--lib` 581 passed / 0 failed / 1 ignored）。change 已收尾合回主分支（merge `86fc6d6`），change 目录退出主分支、全文在 merge 第二父血统（`86fc6d6^2^` = `d7eda31`）。Status: open → closed（2026-12-03，用户 goal 指令，autopilot 派发 experience-recorder 执行；登记与修复授权同源——原话「可以合做一个change然后规划解决掉吧」）。未确认项按登记保留：「`CALL op(+1)` 维持拒绝是否合意未裁定」属 change proposal 明确不做清单，关闭针对登记缺陷面，不拔高为已解决。

## 证据

- 调查正文：`.agents/analysis/2026-12-03-call-negative-literal-argument.md`（事实链 F1–F10、判定、波及面与修复方向；行号按 `b51d6b9`）。
- 候选原文：`git show 8822fbb^2^:.agents/changes/ms63-declarative-check-constraint/iterations/001-full-write-gates/000-initial.md`（:194 Issue 候选段、:221 维持只报告不登记）。
- MS60 合同原文：`git show adf2b00^:.agents/changes/ms60-cross-file-commit/proposal.md`（A9 :49）、同路径 `design.md`（D12 :76）。
- 实跑见证：`cargo test --test caller_operation_test -- --test-threads=1` → 12 passed, 0 failed（2026-12-03，HEAD `b51d6b9`；见证面不含负数形态）。
- 交叉核对：`.agents/issues/` 与 `.agents/memory/improvements/` grep `ARGUMENT|负数|UnaryOp` 及 `CALL|negative|literal` 无同主题在册条目（ISS58 为 CALL `write_row` 写闸门主题，已关闭，不同缺陷），无重复登记。
- 未确认项：`CALL op(-1)` 的 0A000 拒绝现场未独立实测（CLI/serve 注册表恒空不可达；实证依据为 ms63 Cycle 撰写时的当次观察 + 代码链——修复轮先行测试 RED 即该现场）；`CALL op(+1)` 维持拒绝是否合意未裁定（与四先例一致按现状边界处理，修复方案不触及）。
