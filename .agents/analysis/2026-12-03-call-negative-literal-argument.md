# CALL 实参白名单不接受负数字面量的判断报告

> Snapshot: [SNAPSHOT](../docs/SNAPSHOT.md)
> Captured revision: b51d6b9（master；产品代码自 ms63 收尾合并 8822fbb 起未变化——`git diff 8822fbb HEAD -- src/ tests/` 为空，本会话核实）
> Captured at: 2026-12-03
> See also: [后续工程方向、用户定义语义与依赖本地化](2026-11-29-engineering-directions-and-user-defined-semantics.md)

2026-12-03 MS63 轮遗留 Issue 候选（候选 1）的定向微观调查。候选出处：ms63 change `iterations/001-full-write-gates/000-initial.md` Act Response「Issue 候选」段与偏差 5（全文在 merge 提交第二父：`git show 8822fbb^2^:.agents/changes/ms63-declarative-check-constraint/iterations/001-full-write-gates/000-initial.md`）——S8c 用例以 `CALL add_row(1, -3)` 撰写被 0A000 点名拒绝，改用违反值 `0`，act 按规则只报告不登记。本报告回答五个问题：事实链（sqlparser AST 形态 / `build_call` 白名单 / INSERT 侧同形处理）、CALL 能力定位与实参合同、缺陷还是边界的判定、处置建议、波及面。全部行号按 HEAD `b51d6b9` 核实；带「实跑」标记的结论来自本会话真实运行。

## 目标与范围

1. 事实链核实：sqlparser 0.44 对函数实参中负数字面量的 AST 形态（是否折叠为负 Value）；`build_call` 白名单现行实现；SQL INSERT VALUES / UPDATE SET 对同形态的处理路径（UnaryOp 在哪一层折叠）。
2. CALL 的能力定位：`register_operation` / 五项内建语义 / `CALL name(args)` 实参合同在 README、rtsql-docs、SNAPSHOT、MS60 产物中的表述；操作体拿到实参后如何消费。
3. 判定：实质缺陷（已承诺能力未兑现 / 同类面不一致造成错误语义）还是能力边界（从未承诺、点名拒绝且错误可操作）。
4. 处置：缺陷路径的最小修复方向与改动面；边界路径的 Improvement 条目要点；各自的不做理由。
5. 波及面：既有 0A000 拒绝见证测试位置；0A000 拒绝面收窄是否破坏既有行为承诺。
6. 交叉核对：`.agents/issues/` 与 `.agents/memory/improvements/` 无同方向重复登记。

范围限于 CALL 实参形态白名单本身；不评估调用方操作机制（I099 方向）的合理性，不评估占位符参数通道与 `write_row` 写路径（ISS58 已关闭，另一主题）。

## 已确认事实、推断与未确认项

**事实**（代码 + 实跑）：

- F1 sqlparser 0.44.0 前缀负号不折叠：`parse_prefix` 对 `Token::Minus` / `Token::Plus` 一律产 `Expr::UnaryOp{op, expr: parse_subexpr(MUL_DIV_MOD_OP_PREC)}`（sqlparser 源码 `src/parser/mod.rs:1035-1047`，本地 registry `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/sqlparser-0.44.0/`），无负 Value 折叠分支。函数实参经 `parse_function_args` → `parse_wildcard_expr`（sqlparser `src/parser/mod.rs:8544-8549`）走同一 `parse_expr` 链，前缀负号同样落入 UnaryOp。故 `CALL op(-1)` 的 AST 为 `FunctionArg::Unnamed(FunctionArgExpr::Expr(Expr::UnaryOp{op: Minus, expr: Box(Expr::Value(Number("1")))}))`。
- F2 `build_call` 白名单现行实现：`src/parser/planner/mod.rs:719-772`。实参逐位匹配两臂（:741-764）：`Expr::Value` 且为占位符 → `CallParamSlot`（计划期置 `Value::Null`）；`Expr::Value` 其余 → `value_from_sqlparser` 直转；**其余一切形态**（含 UnaryOp、列引用、子查询、命名参）→ `PlanError::UnsupportedStatement("CALL ARGUMENT (only literal values and placeholders are supported)")`。该错误经 `PlanError::sqlstate()` 映射 0A000（`src/parser/error.rs:87` Display「Unsupported statement type: {name}」；sqlstate 映射测试 `error.rs:185-196` 显式断言 UnsupportedStatement → 0A000）。
- F3 INSERT VALUES 侧同形折叠：`extract_insert_values`（`src/parser/planner/ddl_dml.rs:1010-1027`）对 `Expr::UnaryOp{op: Minus, expr: Value}` 取内层 `value_from_sqlparser` 后产 `Value::Int(-n)` / `Value::Float(-f)`；注释（:1006-1009）原文「`-<number>` folds into the negative literal; non-numeric operands keep the existing rejection (same shape as `build_expression`'s UnaryOp::Minus arm)」，出处 MS11-T01（I040）。
- F4 折叠先例共四处 + 一处同形：`build_expression`（`src/parser/planner/expression.rs:702-721`，UPDATE SET 等 expression 面）、`extract_insert_values`（ddl_dml.rs:1010）、`extract_default_value`（ddl_dml.rs:1270-1286，DEFAULT 子句）、`literal_for_column`（ddl_dml.rs:929-940，DECIMAL 列负数文本），另有 aggregate.rs:309（聚合/HAVING 面）。全部只折叠 `Minus` + 数值 Value；非数值操作数维持既有拒绝。**`build_call` 是唯一没有该折叠臂的字面量消费面**。
- F5 实参消费链是 Value 直传：`CallNode.args: Vec<Value>`（`src/executor/plan.rs:123-135`，字段注释「字面量直传」）；执行臂 `(handler)(context, node.args.clone()).await?`（`src/pipeline.rs:1725-1757`，:1746 处直传）。操作体收到的是已折叠终值，无表达式求值层。若 `-1` 通过白名单，handler 将直接收到 `Value::Int(-1)`，下游无任何类型/求值问题。
- F6 占位符 walker 对 CALL 实参位可编号计数（`src/parser/placeholder.rs:314`，裸 `?` 改写编号），UnaryOp 内层也在遍历面内（placeholder.rs:658）——`CALL op(-?)` 的内层占位符会被改写编号，但形态拒绝仍在计划臂。形态白名单的执法点只在 `build_call`。
- F7 能力定位与实参合同措辞：
  - README：无 CALL 语句用法文档（仅 :243 提 CALL 的写闸门归属语义）。
  - `rtsql-docs/SKILL.md`：无 CALL 文档（大小写敏感 grep 零命中）。
  - SNAPSHOT :69 与 pipeline 段：**「实参限字面量与占位符」**；MS60 milestone Status 同措辞。
  - MS60 绑定决策 A9（proposal，`git show adf2b00^:.agents/changes/ms60-cross-file-commit/proposal.md` :49）：**「`CALL name(字面量 | 占位符, …)`；实参出现列引用/聚合/子查询点名拒绝」**——点名拒绝面仅列引用/聚合/子查询三类，UnaryOp 形态不在其中。
  - MS60 design D12（同路径 design.md :76）：「实参限字面量与占位符（列引用/聚合/子查询点名拒绝，proposal A9）」。
  - I099（`.agents/memory/improvements/I099-caller-defined-operations.md`）：能力方向条目，status proposed，无实参形态措辞。
  - CLI / serve 注册表恒空（A11 裁定，`database.rs` `operations_snapshot` 注释），CALL 在 CLI/serve 面 42883——本候选只影响 lib 调用方经 `register_operation`（`database.rs:1933`）注册操作后的 CALL 面。
- F8 交叉核对无重复：`.agents/issues/` grep `CALL|ARGUMENT|UnaryOp` 命中的 ISS49/ISS54/ISS56/ISS58/ISS59 均不含实参白名单主题（ISS58 为 CALL `write_row` 附加库写闸门缺失，Status: closed，内容 grep `ARGUMENT|UnaryOp|负数` 零命中）；`.agents/memory/improvements/` grep 同关键词无同方向条目。
- F9 实跑见证面：本会话 `cargo test --test caller_operation_test -- --test-threads=1` → **12 passed, 0 failed**（HEAD b51d6b9，`:memory:` 库）。其中 `non_literal_argument_forms_are_rejected_0a000`（`tests/caller_operation_test.rs:193-212`）只见证列引用 `CALL op(id)` 与子查询 `CALL op((SELECT 1))` 两形态 → 0A000 且消息含 "argument"（大小写不敏感）；无任何测试见证负数/UnaryOp 形态拒绝（全 tests 目录 grep `CALL <name>(-` 零命中）。
- F10 候选出处即实证：ms63 001 Cycle 撰写 S8c 用例时 `CALL add_row(1, -3)` 被拒、改用 `0`（change 文档偏差 5 与 Act Response Issue 候选段，见文档头 git 路径）；同 Iteration 的 UPDATE 先行测试设计用 `UPDATE ... SET age = -1` 合法表达同一负值——同一输入形态在两相邻字面量面的待遇差异在同一天同轮实施中被直接对照实证。

**推断**（有代码与文档依据、未独立实测）：

- I1 `-1` 在 INSERT VALUES / UPDATE SET / DEFAULT 位合法由 F3/F4 的折叠代码路径直接承载，且 MS63 用例设计（`SET age = -1`）与 MS11/I040 交付历史侧面印证；本会话未单独起库复跑 INSERT 负值用例（既有 insert/update 负值用例在 ms63 基线全绿结论内，2026-12-03 当次实跑在档于 ms63 change 文档）。
- I2 判定为缺陷的核心依据是「合同措辞 vs 项目词汇 vs 实现」三者错位：A9/D12/milestone/SNAPSHOT 一致承诺接受集为「字面量与占位符」；项目自身词汇自 I040/MS11 起把 `-<number>` 定性为「负数字面量」（F3 注释原文）；而 `build_call` 的实现把「字面量」窄化为裸 `Expr::Value`，未同步 MS11 以来形成的折叠先例（F4）。承诺面与实现面因此不一致，且错误消息「only literal values … supported」对 `-1` 的事实定性失真——它是项目词汇下的字面量。
- I3 缓解面判断：该缺陷无数据正确性风险。拒绝是点名的（消息含 CALL ARGUMENT 能力名）、确定性的、计划期零副作用（`non_literal_argument_forms_are_rejected_0a000` 尾断言零副作用先例同面）、SQLSTATE 0A000（feature not supported）自洽；存在可操作替代——占位符参数通道（`execute_with_params` 传 `Value::Int(-1)`，caller_operation_test.rs:214-236 先例）或 handler 侧自行取反。严重度低。

**未确认项**：

- U1 未独立实测 `CALL op(-1)` 的 0A000 拒绝现场（需 lib API 注册操作后调用，CLI/serve 注册表恒空不可达；实证依据为 ms63 Cycle 撰写时的当次观察 F10 与 F1/F2 的代码链）。若进入修复轮，先行测试（RED）即该现场。
- U2 `CALL op(+1)`（UnaryOp::Plus）维持拒绝是否合意未裁定——与四个折叠先例一致（都只处理 Minus），本报告按现状边界处理，修复方案不触及。

## 调用链或数据流

CALL 实参链（HEAD b51d6b9）：

```
SQL 文本 "CALL op(-1)"
  └─ sqlparser 0.44 parse_prefix Minus 臂            ← 不折叠（F1, sqlparser parser/mod.rs:1035）
       └─ Expr::UnaryOp{Minus, Value(Number("1"))}
  └─ placeholder walker（placeholder.rs:314→658）     ← 仅占位符面改写，形态不变
  └─ build_call（planner/mod.rs:719）
       ├─ 名字/arity 检查（42883）
       └─ 实参匹配臂 :741-764
            ├─ Expr::Value(占位符) → CallParamSlot    （占位符通道）
            ├─ Expr::Value        → value_from_sqlparser（value.rs:8-30）
            └─ 其余（含 UnaryOp） → UnsupportedStatement("CALL ARGUMENT …") → 0A000
  └─ CallNode.args: Vec<Value>（plan.rs:123）          ← 字面量直传合同
       └─ pipeline.rs:1746 (handler)(context, node.args.clone())
            └─ 操作体收到终值（若折叠存在，直接收到 Value::Int(-1)，F5）
```

对照：同形态 `-1` 在 INSERT VALUES 走 `extract_insert_values` 折叠臂（ddl_dml.rs:1010）→ `Value::Int(-1)` 入行；UPDATE SET 走 `build_expression` 折叠臂（expression.rs:703）→ 负常量表达式；DEFAULT 走 `extract_default_value`（ddl_dml.rs:1270）。

## 边界与失败路径

- 拒绝臂失败路径（现状）：`CALL op(-1)` → `SqlError{message: "Unsupported statement type: CALL ARGUMENT (only literal values and placeholders are supported)", sqlstate: "0A000"}`，计划期产生、执行器未构造、零副作用。
- 折叠臂的边界形态（若修复）应保持的拒绝面：`UnaryOp{Minus, 非数值 Value}`（如 `-'a'`）维持拒绝（四先例同纪律，F3/F4）；`UnaryOp{Minus, 占位符}`（`CALL op(-?)`）维持拒绝——计划期无法折叠占位符，负号语义需调用方在参数值侧表达；`UnaryOp::Plus`（`+1`）维持拒绝（四先例现状）。即修复只把「Minus + 数值 Value」一种形态从拒绝面移入接受面。
- 非目标面：列引用/聚合/子查询/命名参拒绝不变（A9 点名面）；占位符槽位通道不变；CLI/serve 恒空注册表 42883 不变（F7）。
- 失败放大风险：无。折叠发生在计划期字面量转换位，不引入行依赖或求值时点变化；`value_from_sqlparser` 的 Int/Float 判定复用既有（`Number` 文本先 i64 后 f64，value.rs:11-20），`-n` 对 `i64::MIN` 的取负溢出与 expression.rs:710-712 既有臂同风险同现状（`-(i64::MIN)` 溢出 panic 面——四先例均有，属既有共性行为，非本候选新增）。

## 判定

**判断：实质缺陷，低严重度——「已承诺能力未兑现 + 同类面不一致」型，非「能力边界」型。**

理由：

1. 合同措辞（A9/D12/milestone/SNAPSHOT 一致）承诺接受集是「字面量与占位符」，点名拒绝面只有列引用/聚合/子查询三类——负数字面量不在任何被点名的拒绝面内（F7）。
2. 项目词汇自 I040/MS11 起明确把 `-<number>` 定性为负数字面量并在四个字面量消费面折叠（F3/F4）；按项目自身词汇，`-1` 满足「字面量」承诺，`build_call` 是唯一未兑现该词汇的字面量面（F4 末句）。
3. 同一输入形态 `-1` 在相邻写面（INSERT VALUES / UPDATE SET）合法、CALL 位拒绝，且拒绝消息对 `-1` 的事实定性失真（它声称只支持 literal values，而 `-1` 按项目词汇是 literal）——构成「与同类面不一致造成错误语义」的缺陷定义要件（AGENTS.md › Plan 调查的实质问题定义）。
4. 边界说的反驳点是：MS60 无验收场景覆盖负数、拒绝点名可操作。这两点成立但只降严重度、不改性质——它们使缺陷定为低严重度、处置可以低成本，而不能把「字面量」承诺重写为「非负字面量」。

## 测试、验证入口与影响面

- 既有见证（0A000 拒绝面）：`tests/caller_operation_test.rs::non_literal_argument_forms_are_rejected_0a000`（:193-212，列引用 + 子查询两形态，断言 0A000 + 消息含 "argument" + 零副作用）。本会话实跑 12 passed（F9）。
- 占位符通道见证：`placeholder_arguments_flow_through_param_channel`（caller_operation_test.rs:214-236）。
- 事务/守卫共享路径回归见证：`caller_operation_tx_test.rs`、`single_writer_guard_test.rs`（实参通道同源，不触及形态白名单）。
- 若修复，新增先行测试落点：`caller_operation_test.rs` 新用例——handler 捕获实参，`CALL op(-1)` 断言收到 `Value::Int(-1)`（现状 RED：0A000）、`CALL op(-1.5)` 收到 `Value::Float(-1.5)`、`CALL op(-'a')` 维持 0A000（边界见证）。验证命令沿用：`cargo test --test caller_operation_test -- --test-threads=1`。
- 波及面评估：修复不破坏任何既有见证——唯一 0A000 见证测试不含 UnaryOp 形态（F9）；错误消息文本不变（收窄仅移走一种形态，消息断言是包含性而非全等）；SNAPSHOT/milestone 的「实参限字面量与占位符」措辞不变且更自洽，无需文档改动；`build_call` doc comment（planner/mod.rs:709-718）需同步一句折叠说明。0A000 拒绝面收窄仅发生在 UnaryOp{Minus, 数值 Value} 一种形态上，无既有行为承诺依赖该形态被拒。

## 处置建议

**按缺陷路径（推荐）——最小修复**：

- 改动面：仅 `src/parser/planner/mod.rs` `build_call` 实参匹配段（:741-764），在 `_ =>` 拒绝臂前增一臂：`Expr::UnaryOp{op: Minus, expr: inner}` 且内层为 `Expr::Value`（数值）→ `value_from_sqlparser` 后产 `Value::Int(-n)` / `Value::Float(-f)`，非数值维持拒绝。约 12-15 行 + 测试文件一个新用例组；单文件单符号，符合简易缺陷修复条件评估范围（是否走轻量路径由用户裁定——本修复改变可观察行为）。
- 复用优先序符合公共规则：方案是四先例同形（复用既有实现形态与 `value_from_sqlparser`），无新依赖。
- **被替代方案 1**：放宽白名单到复用 `build_expression` 的安全常量子集——不取。CALL 实参合同是「字面量直传」（`CallNode.args: Vec<Value>`，F5），引入表达式编译层改变合同形状（列引用会变成行依赖，A9 已点名列引用拒绝），且无验收需求支撑；折叠为负 Value 保持直传合同不变。
- **被替代方案 2**：不改代码、只改措辞（文档声明「字面量不含负号形态」）——不取为第一选择。需改 SNAPSHOT/milestone 既有措辞并与四先例面持续不一致，成本不低且留下词汇分裂。

**按边界路径（若用户裁定为边界）——Improvement 条目要点**：

- 编号 Ixxx，标题「CALL 实参接受负数字面量」；分类：调用方操作语句面补齐。
- 方向：`build_call` 实参位折叠 `UnaryOp{Minus, 数值 Value}` 为负 Value（与 I040/MS11 先例同形）；替代方向：白名单放宽至常量安全子集（不推荐，理由同上）。
- 依据：ms63 001 Act Response Issue 候选（git `8822fbb^2^` 路径）+ 本分析。
- 影响：`caller_operation_test` 白名单见证面、`build_call` doc comment；handler 收到负 Value。
- 状态 proposed，无依赖（与 I099 同域但独立——I099 是能力方向条目，本条是既有语句面实参形态补齐）。

**交叉核对结论**：issues/ 与 improvements/ 均无重复登记（F8）；本候选只报告不登记，处置（登记 Issue 或 Improvement、走 change 或轻量路径）由用户裁定。

## 关键文件

- `src/parser/planner/mod.rs:709-772` — `build_call` 白名单与 doc comment（修复落点）
- `src/parser/planner/expression.rs:702-721` — `build_expression` UnaryOp::Minus 折叠先例
- `src/parser/planner/ddl_dml.rs:1006-1027` — INSERT VALUES 折叠臂（含 I040 注释）；:917-953 DECIMAL 负字面量；:1258-1286 DEFAULT 折叠
- `src/parser/value.rs:8-30` — `value_from_sqlparser`（Number→Int/Float、字符串、NULL、Bool）
- `src/executor/plan.rs:121-135` — `CallNode`（args 字面量直传合同）
- `src/pipeline.rs:1725-1757` — CALL 执行臂（handler 直收 `Vec<Value>`）
- `src/parser/error.rs:84-90,185-196` — UnsupportedStatement Display 与 0A000 映射（含映射测试）
- `src/parser/placeholder.rs:308-315,658` — CALL 实参占位符遍历
- `tests/caller_operation_test.rs:193-236` — 0A000 形态拒绝见证 + 占位符通道见证
- `src/database.rs:1928-1968` — `register_operation` / `operations_snapshot` / `operation_handler`
- sqlparser 0.44.0 `src/parser/mod.rs:1035-1047,8544-8549`（本地 cargo registry）— 前缀负号 AST 形态与函数实参解析入口
- git 历史：`8822fbb^2^:.agents/changes/ms63-declarative-check-constraint/iterations/001-full-write-gates/000-initial.md`（候选出处）；`adf2b00^:.agents/changes/ms60-cross-file-commit/{proposal.md,design.md}`（A9/D12 合同原文）
