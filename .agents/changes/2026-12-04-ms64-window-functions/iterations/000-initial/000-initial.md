# Iteration 000 / Cycle 000-initial: 窗口基座与排名函数

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T1, T2, T3, T4, T5, T6
- Inherited scope: MS64 Scope 全部（`.agents/docs/milestones/MS64-window-functions.md`）；本 Iteration 只落地排名函数与基座面，聚合带 OVER / LAG-LEAD / ROWS 帧在 001/002，顶层 ORDER BY NULLS 在 003。
- Excluded scope: 产品级全局文档（tasks/milestones/SNAPSHOT/M/I/analysis/Issue/Runbook）不由本 change 写入；存储/事务/WAL 层；`QueryBudget` 计费口径函数；差分网既有白名单条目；MS61 既有拒绝文案（S3/S26/S25/scalar）改写。

**Objective**

排名函数（ROW_NUMBER/RANK/DENSE_RANK）带 `OVER ([PARTITION BY …] [ORDER BY …])` 经 `Database::execute_sql` 真实入口端到端生效（每输入行恰一行输出，含派生表/CTE/CTAS/INSERT SELECT 通道与 JOIN 基座）；Window 算子进入 EXPLAIN 输出与查询内存预算覆盖；范围外形态（清单外窗口函数、QUALIFY、WINDOW 子句、显式帧子句、窗口 ORDER BY NULLS、真子查询上下文、no-FROM SELECT、聚合与窗口混排、窗口调用嵌套）全部计划期点名拒绝；`tests/e2e_test.rs` ROW_NUMBER 拒绝断言翻转为生效断言；差分网窗口排名组通过。

**Investigation Facts**

- Starting point: 分支 `changes/2026-12-04-ms64-window-functions`（基点 master = d42a1a9）。当前无任何窗口支持：排名函数带 OVER → `UnsupportedExpression` 0A000；聚合带 OVER → `ParseError` 42601 点名拒绝（MS61/ISS50）；QUALIFY、WINDOW 子句、顶层 ORDER BY NULLS FIRST/LAST 静默忽略。变更前基线 = 已提交测试集合（MS61–MS63 收尾验证通过，覆盖本 Cycle 要保持的全部既有拒绝文案），无需重跑。
- Current-State Evidence（均为当次代码阅读，行号按基点 revision）:
  - SELECT 项分类循环 `src/parser/planner/query.rs:1746–1835`：`is_aggregate_expr`（`aggregate.rs:478`，名单 COUNT/SUM/AVG/MIN/MAX/GROUP_CONCAT）→ `extract_aggregate_func`（:755，OVER 拒绝在 :761）→ 聚合注册；`contains_aggregate_expr` → 聚合嵌入表达式项；非纯列 → `has_expression_items`；角色枚举 `SelectItemRole`（:1734）。
  - FROM 基座全形状条件 `query.rs:1672–1680`（`select.selection.is_some() || projection_has_aggregates || !query.order_by.is_empty()`；预扫描样例 :1660）——窗口子句可引用 SELECT 清单外列，条件须追加 `has_window` 预扫描（分类循环在基座构建之后，预扫描须在 :1672 前）。
  - 聚合守卫 `query.rs:2487–2503`：`!has_aggregates && has_group_by` / `!has_aggregates && having.is_some()` → 「GROUP BY/HAVING clause is not supported without aggregate functions」（文案被 `tests/aggregate_test.rs` S25/S26 锁定）。
  - 聚合计划生成点 `query.rs:2831`（`AggregateNode`）→ HAVING 包装（:2843）→ `wrap_projection`/`deferred_wrap`（:2853–2869）；窗口装配插在同位（`plan_with_aggregate` 变量赋值处新增窗口分支）。
  - ORDER BY 装配 `query.rs:2875–3119`（Sort 键校验 :3029、别名键表达式编译 :3072 仅在 `projection_items.is_some()` 时触发——窗口分支不设 `projection_items`，别名键自然落为列名键在窗口 Projection 输出行上解析）；DISTINCT :3128；LIMIT + `scan_cap` 下推 :3152–3193（仅裸 `DataScan` 顶形状——窗口查询顶形状为 Projection，下推自然不触发，验证即可）；顶层 Projection 包装 :3235。
  - no-FROM 分派 `query.rs:1537` → `build_no_from_select` :3250（拒绝面 :3285 起既有 GROUP BY/HAVING 拒绝）。
  - 真子查询抑制：`inner_suppressed`（`query.rs:1482`）= building_subquery && !building_from_derived；DISTINCT 量化词消费规则（:1519–1527）为顶层/派生同权的先例。
  - 标量 OVER 拒绝 `src/parser/planner/expression.rs:611`；`is_scalar_function` 注册表 `src/executor/function.rs:21`（20 函数，无窗口名）。
  - 计划节点样例 `src/executor/plan.rs:810` `AggregateNode`；`PhysicalPlan` 枚举 :24。执行器样例 `src/executor/aggregate.rs:336`（consume/物化/`SharedBudget` 计费 :432/:462/`with_budget` :396）；`AggregateState`（:49）为 pub，001 复用。预算 API `src/executor/query_budget.rs`（`charge/release`、`row_bytes/value_bytes`；超限 `QueryMemoryExceeded` → pipeline 漏斗 53200）。
  - EXPLAIN `src/executor/plan_format.rs:20`（`render_plan_tree`；Aggregate 渲染臂 :324；穷尽 match 强制新变体补臂）；`ExplainNode` 只渲染不执行内层。
  - pipeline 辅助臂：`plan_type_slots` :2616、`collect_scan_tables` :2712、`create_executor_from_plan` :3202（Aggregate 臂 :3479；兜底臂 :4416）、`plan_output_names` :4115、`extract_column_indices` :4292。planner 输出面 `get_plan_output_columns` `query.rs:145`（Projection 臂 :257 已存在）。
  - 差分网 `tests/sql_differential_test.rs`：固定种子 :209、`build_engines` :332、`rows_rt/rows_sq` :359/:371、`diff_one/diff_group` :398/:421、查询组常量 Q1–Q7 :432–542、组测试函数 :565–601、白名单 `KNOWN_DIVERGENCES` :169（仅 ORD-NULL-ORDERING）。窗口组新增按同构：新常量 + 新 `#[tokio::test]`。
  - 待翻转测试：`tests/e2e_test.rs:1698–1705`（`ROW_NUMBER() OVER ()` 断言 0A000——本 Cycle 翻转为生效断言）；`tests/aggregate_extension_test.rs:961–1026`（S1–S3——本 Cycle 不动、跑绿复核，001 翻转 S1/S2）。
  - sqlparser AST：`WindowSpec { partition_by: Vec<Expr>, order_by: Vec<OrderByExpr>, window_frame: Option<WindowFrame> }`（ast/mod.rs:1220）；`WindowFrame { units: Rows|Range|Groups, start_bound, end_bound: Option<WindowFrameBound> }`（:1269）；`WindowFrameBound::{CurrentRow, Preceding(Option<Box<Expr>>), Following(Option<Box<Expr>>)}`（:1335）；`Function.over: Option<WindowType>`（`WindowType::{WindowSpec, NamedWindow}` :1202）；`Select.named_window`（ast/query.rs）；`OrderByExpr.nulls_first`（query.rs:1153）。解析器零改动。
- Code and Critical Path: 数据流 = SQL 文本 → sqlparser parse → `PlanBuilder::build_query`（分类/装配）→ `PhysicalPlan::Window(WindowNode)` → pipeline `create_executor_from_plan` 窗口臂构造 `WindowExecutor`（物化输入 → 分区 → 分区内排序 → 排名 → 扩展行输出）→ 其上 `ProjectionExecutor` 逐项求值 → Sort/Limit → 渲染。状态 = WindowExecutor 内部分区桶与输出游标（语句生命周期，与 AggregateExecutor 同型）；错误路径 = 计划期 `PlanError`（42601/0A000 族）与执行期 `QueryMemoryExceeded`（53200）；并发边界 = 语句内单执行器消费，无跨语句状态。

**Implementation Guidance**

- 窗口调用判定顺序：SELECT 项分类循环内，先于 `is_aggregate_expr` 判定 `over.is_some()`。000 的窗口名单 = {ROW_NUMBER, RANK, DENSE_RANK}；名单外 OVER 调用（聚合名 / 标量名 / LAG / LEAD / 清单外名）全部落入既有通道（聚合文案 / 标量文案 / `UnsupportedExpression`）——000 对这些形态零行为变化。
- WindowExecutor 产出行序 = 输入行序（分区/排序仅内部计算用）；分区键 NULL 归并单组；分区内稳定排序（Rust `sort_by` 稳定 + 输入序 tie-break），peer 组 = 排序键元组相等。
- 窗口结果列默认显示名 = 小写函数名（`row_number`/`rank`/`dense_rank`），别名覆盖；内部引用一律按注册序号（base_width + reg_idx），显示名不参与解析（多同名列头允许重复，与聚合 T12 教训同源——按注册序号解析）。
- `WindowNode.output_columns` = 输入形状列名 ++ 窗口内部名（显示名同源），供 `extract_column_indices`/`plan_output_names` 臂直出。
- 预算计费（D10）：物化输入行逐行 `row_bytes` 入账；新分区键入账键字节；输出构建时窗口结果列按 `value_bytes` 入账；`limit == 0` 全部短路。

**Task Definitions**

### T1: 窗口调用检测与 SELECT 项分类

- Requirement/Scenario: R1（S1/S2）；R7（E1/E3 名单外与命名窗口点名拒绝的判定基础）。
- Depends on: None
- Targets: `src/parser/planner/window.rs`（新模块，在 `src/parser/planner/mod.rs` 模块表登记）；`src/parser/planner/query.rs::build_query` 分类循环（:1746–1835）。
- Current behavior: `Expr::Function` 且 `over.is_some()`：聚合名 → 42601 拒绝；标量名 → 42601 拒绝；排名/偏移/清单外名 → `UnsupportedExpression(name)` 0A000。`Select.named_window`、`Query.qualify` 无消费（静默忽略）。
- Required behavior: 新增 `is_window_function_call(expr) -> bool`（`over.is_some()` 且名 ∈ {ROW_NUMBER, RANK, DENSE_RANK}）与 `extract_window_call(expr) -> Result<WindowCall, PlanError>`（000：校验 `over` 为 `WindowType::WindowSpec`（`NamedWindow` → 点名拒绝「named window references are not supported; use OVER (…)」）、拒绝 `window_frame.is_some()`（「a frame clause is not supported for the window function '<name>'; frames apply to aggregate window functions」）、拒绝 partition_by/order_by 表达式内嵌窗口调用（嵌套点名拒绝）、order_by 的 `nulls_first.is_some()` → 点名拒绝；返回分区键表达式、排序键（expr + asc）与函数标识）。分类循环对命中项注册窗口调用（`Vec<WindowCall>` + 显示名）并置 `has_window`；项角色新增 `SelectItemRole::Window(name, reg_idx)`。名单外 OVER 形态行为逐字节不变。`has_window` 项与 `has_aggregates` 同时为真 → 点名拒绝「window functions cannot be combined with aggregate functions in the same query」（E8 混排形态，`inner_suppressed` 上下文 → 点名拒绝「window functions are not supported in subqueries of this form」；文案入测试断言即可，前缀措辞可微调但必须点名 window 与上下文）。
- Preserve: MS61 拒绝文案（`aggregate.rs:150/:211/:761`、`expression.rs:611`）逐字节不变；`is_aggregate_expr`/`extract_aggregate_func`/`register_aggregate_calls` 行为不变；既有 `SelectItemRole` 三形态语义不变。
- Forbidden: 不修改 sqlparser 调用面与 `parser/placeholder.rs`；不在此任务触碰执行器与 pipeline。
- First test: `tests/window_function_test.rs::window_ranking_returns_one_row_per_input_row`（RED：当前 `ROW_NUMBER() OVER (ORDER BY id)` 报 0A000；命令 `cargo test --test window_function_test -- --test-threads=1`）。
- GREEN condition: 该测试与 S1/S2 排名场景（分区序列、并列名次）通过；`tests/aggregate_extension_test.rs`、`tests/scalar_function_test.rs` 跑绿（拒绝面未动）。
- Verification: 先行测试 RED → 实现 → GREEN 串行运行；`cargo test --test aggregate_extension_test -- --test-threads=1` 与 `--test scalar_function_test` 复核绿。
- Stop when: sqlparser 对某形态的解析与假设不符（如 `OVER w` 不落入 `WindowType::NamedWindow`）——记录实际形态并返回 Plan。

### T2: WindowNode 计划节点与 WindowExecutor

- Requirement/Scenario: R1（S1/S2/S13）；R6（E11）。
- Depends on: T1
- Targets: `src/executor/window.rs`（新执行器）、`src/executor/plan.rs`（`PhysicalPlan::Window(WindowNode)` + 节点字段）、`src/executor/mod.rs`（导出）。
- Current behavior: 无窗口节点/执行器；`PhysicalPlan` 无 Window 变体。
- Required behavior: `WindowNode { input: Box<PhysicalPlan>, partition_exprs: Vec<ExpressionRef>, order_keys: Vec<(ExpressionRef, bool /*asc*/)>, functions: Vec<WindowFuncKind>, output_columns: Vec<String>, table_name: String }`；`WindowFuncKind` 000 = RowNumber | Rank | DenseRank（001 扩展聚合/偏移、002 帧参数——枚举留扩展位但不实现）。`WindowExecutor`：`next()` 首拉物化全部输入行 → 按分区键求值分桶（HashMap<Vec<Value>, Vec<Vec<Value>>>）→ 桶内按排序键稳定排序 → 计算 `WindowFuncKind` 结果 → 按输入行序产出 `input_row ++ window_values`。`SharedBudget` 计费按 Implementation Guidance（D10）；`with_budget` 同 AggregateExecutor 签名。空输入 → 0 行。
- Preserve: 火山 `next_batch`/`next()` 契约（`executor_trait.rs`）；预算超限错误变体与既有语义（`QueryMemoryExceeded`，不新增错误类型）；不改变任何既有执行器。
- Forbidden: 不触碰存储/事务层；不修改 `QueryBudget` 计费口径函数。
- First test: `tests/window_function_test.rs::window_ranking_returns_one_row_per_input_row` 的执行面通过即本任务 GREEN 的组成部分（与 T3 共享先行测试——T1 RED 后本任务实现使该测试转绿；执行器单测 `#[cfg(test)]` 补分区/peer 纯逻辑断言：`rank_and_dense_rank_peers` 单元形态）。
- GREEN condition: 排名结果正确（分区序列、RANK 跳跃、DENSE_RANK 无跳跃、无 ORDER BY 整分区 peer）；预算用例 `tests/query_memory_test.rs::window_operator_respects_query_memory_budget` 红→绿（该测试文件本 Cycle 新增用例：设小预算 → 53200 点名；默认不限制行为不变）。
- Verification: `cargo test --test window_function_test -- --test-threads=1`、`cargo test --test query_memory_test -- --test-threads=1`、`cargo test --lib -- --test-threads=1` 全绿。
- Stop when: 物化行序或 peer 语义需要与 SQLite 逐项裁定（Split signals）——停止回报。

### T3: build_query 窗口装配与扩展行投影

- Requirement/Scenario: R1（S1–S3、S8–S11、S13 空表）；R8（S11）；R7（E7/E8 守卫次序）。
- Depends on: T1, T2
- Targets: `src/parser/planner/query.rs`（分类循环接线、全形状预扫描与基座条件 :1660–1680、窗口分支于 :2831 同位、no-FROM 拒绝面 :3250、`get_plan_output_columns` 窗口臂）。
- Current behavior: 窗口项在分类循环落 `UnsupportedExpression`；基座全形状条件不含窗口；无窗口分支。
- Required behavior: ① :1660 处预扫描 `projection_has_window`（同 `projection_has_aggregates` 样式，用 T1 判定函数）；:1672 全形状条件追加 `|| projection_has_window`。② 分类循环：窗口项 → `Window` 角色 + 注册（显示名 = 别名或小写函数名）；`has_window && has_aggregates` → 点名拒绝（T1 文案）。③ 窗口分支（`has_window && !inner_suppressed`）：窗口子句表达式经 `build_expression` 在输入形状编译（JOIN 基座沿用组合布局列解析与既有 `AmbiguousColumn` 点名）→ 构造 `WindowNode`（input = plan_with_where）→ 其上永远包 `ProjectionNode`（项 = 纯列 → 输入列 `ColumnExpression`；窗口项 → `base_width + reg_idx` 列引用；表达式项 → T3 的窗口行编译器：`compile_window_row_expr`，臂集合 = `compile_aggregate_row_expr`（aggregate.rs:117）现有臂——Identifier（输入形状解析）/Function（标量注册表 + 窗口调用 → 扩展列）/Value/TypedString/负数字面量/BinaryOp 算术/Nested/Cast/TryCast 拒绝/Case/Trim/Ceil/Floor；窗口行上嵌套聚合调用 → 点名拒绝）；`agg_row_expr_items` 与聚合分支对窗口查询不可达（`has_window && has_aggregates` 已拒）。④ 真子查询上下文（`inner_suppressed`）窗口项 → 点名拒绝；no-FROM SELECT 窗口项 → `build_no_from_select` 拒绝面点名拒绝。⑤ 守卫次序复核：S25 form 2（`SELECT a FROM t HAVING COUNT(*) OVER () > 0`）保持「HAVING … without aggregate functions」文案——COUNT(*) OVER () 在 000 落聚合名 OVER 通道（has_aggregates=false、has_window=false），守卫文案不变，跑绿断言即可。⑥ GROUP BY + 窗口项（`has_window && has_group_by`）→ 既有 GROUP BY 守卫文案自然先行（has_aggregates=false），跑绿断言。⑦ e2e 翻转：`tests/e2e_test.rs:1698–1705` ROW_NUMBER 断言改为生效断言（exit 0、行数正确）。
- Preserve: 非 window 查询的装配路径逐字节不变（无窗口项时预扫描为 false、分支不进入）；DISTINCT/LIMIT/`scan_cap`/Sort 机制不修改（顶形状验证即可）；守卫文案不变。
- Forbidden: 不修改聚合分支与 HAVING 编译；不把窗口项标为 `has_expression_items`。
- First test: `tests/window_function_test.rs::mixed_projection_plain_column_and_aliased_window_item`（RED：0A000）与 `derived_table_top_n_per_group`（RED）。
- GREEN condition: 两个先行测试 + 表达式嵌窗（`window_call_in_expression_item`）+ JOIN 基座（`window_over_join_base`）+ 空表 0 行 + `ORDER BY <窗口别名> LIMIT` + CTAS/INSERT SELECT 源各用例全部通过；`tests/aggregate_test.rs`、`tests/cte_test.rs`、`tests/ctas_test.rs`、`tests/derived_scan_alias_test.rs` 复核跑绿。
- Verification: `cargo test --test window_function_test -- --test-threads=1`；复核 `--test aggregate_test`、`--test cte_test`、`--test ctas_test`、`--test derived_scan_alias_test`（均 `-- --test-threads=1`）。
- Stop when: 窗口分支与既有 DISTINCT/deferred_wrap 形状的交互出现计划未覆盖的计划形状冲突——记录形状并返回 Plan。

### T4: EXPLAIN 渲染臂与 pipeline 辅助臂

- Requirement/Scenario: R5（S12）。
- Depends on: T2, T3
- Targets: `src/executor/plan_format.rs`（Window 渲染臂）、`src/pipeline.rs`（`create_executor_from_plan` Window 臂 :3202 构造 `WindowExecutor::new(...).with_budget(...)`；`plan_type_slots` :2616、`collect_scan_tables` :2712、`plan_output_names` :4115、`extract_column_indices` :4292 各补 Window 臂；兜底臂 :4416 文案按需补列名）。
- Current behavior: 无 Window 变体——新增变体后编译器强制补臂。
- Required behavior: 渲染 `Window (partition_by=[…], order_by=[… ASC], functions=[row_number(), …])`（确定性直出，排序键 ASC/DESC 按节点字段，函数名小写逗号分隔；000 无帧参数）。pipeline 各臂：类型 Unknown × output_columns.len()；扫描表收集下探 input；输出名直出 output_columns；列索引直出 output_columns 小写映射 + table_name；执行器臂按 T2 签名构造。
- Preserve: 既有渲染逐字节不变（Aggregate/Sort 等臂不动）；`ExplainNode` 只渲染不执行内层的契约不变。
- Forbidden: 不新增判定层或身份机制（公共规则 › 行为约束）。
- First test: `tests/window_function_test.rs::explain_shows_window_operator`（RED：EXPLAIN 窗口查询当前 0A000）。
- GREEN condition: EXPLAIN 输出含 Window 行与分区/排序/函数参数，两次渲染逐字节一致；`cargo test --lib -- --test-threads=1`（plan_format 单测）绿。
- Verification: `cargo test --test window_function_test -- --test-threads=1` + `cargo test --lib -- --test-threads=1`。
- Stop when: None（机械臂补齐；穷尽 match 保证无漏）。

### T5: 范围外形态点名拒绝矩阵（000 部分）

- Requirement/Scenario: R7（E1–E5、E8 全形态）。
- Depends on: T1, T3
- Targets: `src/parser/planner/window.rs`（T1 判定函数内的形态校验）、`src/parser/planner/query.rs`（QUALIFY/named_window/上下文拒绝点）、`tests/window_function_test.rs` 矩阵用例。
- Current behavior: NTILE/FIRST_VALUE/CUME_DIST 带 OVER → `UnsupportedExpression` 0A000（保持）；QUALIFY 与 WINDOW 子句静默忽略（缺陷面）；显式帧子句随 `over` 进入既有通道（聚合名 42601 / 其余 0A000）。
- Required behavior: ① QUALIFY：`build_query` 读 `query.qualify`（sqlparser `Query.qualify`）——`Some(_)` → 计划期点名拒绝「QUALIFY clause is not supported」（RED 先行：当前静默忽略返回行）。② WINDOW 子句：`select.named_window` 非空 → 「WINDOW clause (named windows) is not supported」。③ 清单外窗口名保持既有 0A000 点名（断言锁定，含函数名出现）。④ 排名函数显式帧 → T1 的帧拒绝文案。⑤ 窗口 ORDER BY NULLS FIRST/LAST → 点名拒绝（T1 校验）。⑥ 窗口调用嵌套（窗口子句参数内含窗口调用）→ 点名拒绝。⑦ 上下文拒绝：WHERE/GROUP BY 键/HAVING/顶层 ORDER BY 键内的窗口调用沿既有编译通道保持点名（`build_expression`/键校验拒绝——断言锁定不静默放行）；真子查询与 no-FROM 见 T3④。
- Preserve: 清单外名与标量/聚合 OVER 的既有文案逐字节不变；非 QUALIFY/WINDOW 查询零行为变化。
- Forbidden: 不修改 `parser/placeholder.rs` 占位符遍历；不实现任何拒绝形态的语义。
- First test: `tests/window_function_test.rs::qualify_is_named_rejected`（RED：当前返回行不拒绝——观察静默忽略缺陷）。
- GREEN condition: 矩阵用例 `out_of_scope_window_forms_are_named_rejected`（E1/E3/E4 帧面/E5 标量保持/E6 聚合行上下文保持/E7 守卫次序保持/E8 混排与嵌套）与 `qualify_is_named_rejected`、WINDOW 子句用例全绿。
- Verification: `cargo test --test window_function_test -- --test-threads=1` + `cargo test --test aggregate_test -- --test-threads=1` + `--test scalar_function_test`（S25/S26/E5/E6 断言跑绿）。
- Stop when: 某形态的既有拒绝通道无法点名形态本身（如 WHERE 内窗口调用报错不含 window/函数名）——记录实际文案并返回 Plan（属接口语义，不得留给 Act）。

### T6: 差分网窗口排名组

- Requirement/Scenario: R1（S14）；R8（差分派生包裹形态）。
- Depends on: T3
- Targets: `tests/sql_differential_test.rs`（新窗口查询组常量 + 新 `#[tokio::test]`，按 Q1–Q7 同构）。
- Current behavior: 差分网无窗口查询。
- Required behavior: 新增排名组（建议 Q8）：`ROW_NUMBER() OVER (ORDER BY id)`、`ROW_NUMBER() OVER (PARTITION BY g ORDER BY v)`、`RANK()/DENSE_RANK() OVER (ORDER BY v)`（并列 peer，用种子数据既有重复值）、`RANK() OVER ()`（全 peer = 1）、派生表包裹形态（`wrap_derived` 既有变换函数复用）。子集纪律沿文件头既有边界：窗口 ORDER BY 键全部非空列（可空键 NULL 位置为既有已知分歧 `ORD-NULL-ORDERING`，不进子集、不新增白名单条目）；排名函数不与显式帧组合（D7 点名拒绝形态，两引擎差异面，子集排除）。
- Preserve: `KNOWN_DIVERGENCES` 白名单既有条目与文件头子集边界描述不动（如需追加子集说明按文件既有注释风格追加一行，不改变既有结论）。
- Forbidden: 不为差分新增判定层；不放宽归一化比较。
- First test: 新 `#[tokio::test]` 窗口排名组（RED：RTsql 侧查询报 0A000 → diff 失败）。
- GREEN condition: 窗口排名组全查询 RTsql 与 SQLite 归一化行集相等；既有 Q1–Q7 与等价变换组复核绿。
- Verification: `cargo test --test sql_differential_test -- --test-threads=1`。
- Stop when: 任何白名单外分歧出现（含需逐项裁定的与 SQLite 结果分歧）——按 MS64 Split signals 停止并回报，不自行裁定（公共规则 › 三次失败 与 goal 授权边界）。

**Invariants**

- 除 proposal E12 点名的翻转（e2e ROW_NUMBER 一处，001 再翻转 aggregate_extension S1/S2）外，一切既有 SQL 面（错误文案、SQLSTATE、行结果、输出形状）逐字节不变；无窗口项的查询计划形状与执行路径零变化。
- 每输入行恰一行窗口输出；窗口不改变行集基数（DISTINCT/Sort/Limit 语义由既有节点承担）。
- 诊断只观察：Window 算子不改变 SQL 结果、错误文本与 SQLSTATE（M22）。
- 不新增身份证明机制、判定层、专用 CLI 或审计器（公共规则 › 行为约束）；验证判定走既有 `cargo test` 集合。
- 六层依赖方向不破坏（M21）：parser → executor 单向（WindowNode 定义在 executor 层，planner 构造）；新增模块无跨层环边。
- 测试全部串行（M19）：所有 `cargo test` 调用带 `--test-threads=1`；新测试自带独立 TempDir/`:memory:` 现场，不依赖执行顺序。

**Acceptance**

- A1（R1）：`row_number_orders_within_partition`、`rank_and_dense_rank_with_ties`、`window_ranking_returns_one_row_per_input_row`、`window_over_empty_table_returns_zero_rows` 通过——分区/排序/并列语义与 proposal S1/S2/S13 一致。
- A2（R7-000）：`out_of_scope_window_forms_are_named_rejected`、`qualify_is_named_rejected`、WINDOW 子句用例通过；`tests/aggregate_extension_test.rs`、`tests/aggregate_test.rs`、`tests/scalar_function_test.rs` 全绿（既有拒绝面未动）。
- A3（R5）：`explain_shows_window_operator` 通过，含参数直出与渲染确定性。
- A4（R6）：`window_operator_respects_query_memory_budget` 通过（超限 53200 点名；默认不限制不变）。
- A5（R8）：`derived_table_top_n_per_group` 与 CTE/CTAS/INSERT SELECT 源用例通过。
- A6（S14/R1 差分）：`sql_differential_test` 窗口排名组与既有组全绿。
- A7（翻转）：`tests/e2e_test.rs` ROW_NUMBER 生效断言通过；`cargo test --lib -- --test-threads=1` 绿。
- 映射：A1→R1/T1-T3；A2→R7/T5；A3→R5/T4；A4→R6/T2；A5→R8/T3；A6→R1/T6；A7→R1 端到端面/T3。

**Verification**

- S1/S2（排名）：`cargo test --test window_function_test -- --test-threads=1` 真实入口（`Database::execute_sql`），断言行集与名次值。
- S8–S11（组合）：同上文件混排/别名/派生表/JOIN 用例。
- S12（EXPLAIN）：`explain_shows_window_operator` 断言 Window 行与参数子串 + 两次渲染一致性。
- S13（空表）：空表用例 0 行。
- S14（差分）：`cargo test --test sql_differential_test -- --test-threads=1`——真实双引擎入口（RTsql lib `:memory:` + rusqlite），归一化行集相等即通过。
- E1–E8（拒绝面）：`out_of_scope_window_forms_are_named_rejected` 逐形态断言错误文案关键词与 SQLSTATE、零行返回；既有守卫面跑绿复核（`aggregate_test`/`aggregate_extension_test`/`scalar_function_test`）。
- E11（预算）：`query_memory_test` 新用例（小预算 → 53200；默认不限 → 正常结果）。
- 翻转面：`cargo test --test e2e_test -- --test-threads=1`（CLI 真实进程入口）。
- 回归面（本 Iteration 内）：`cargo test --lib -- --test-threads=1`、`--test cte_test`、`--test ctas_test`、`--test derived_scan_alias_test`。
- 全部命令串行执行（M19）；验证失败保留当前任务，不执行下游任务。

**Gate 2 Readiness**

PASS——Step 5 审查 11 项全部通过（无 TBD；无未批准裁剪；tasks/design/Cycle 一致；Current-State Evidence 来自当次代码阅读与已提交测试基线；任务执行依据完整；调用者/影响面/测试入口已定位；无无关范围；Iteration Plan 覆盖 T1–T16 且收尾分级在 003；Act 只读本 Cycle 与公共规则即可建立先行测试；非实质未知项仅存于 Risks；验证全部走真实入口且无身份机制）。批准依据：goal 授权声明（Gate 1 需求/场景/change 获批 + 计划获批与 Gate 2 通过后的 ready 置位，批准不降低检查标准）；RTM 无 Missing、无 Simplified。

**Risks and Notes**

- 窗口 ORDER BY 可空键的 NULL 位置（ASC 尾部 vs SQLite 头部）为已知分歧，差分子集排除；不进白名单。
- 无 ORDER BY 时 ROW_NUMBER 的行间分配序依赖输入序（SQLite 同为扫描序）；差分子集的 ROW_NUMBER 查询全部带 ORDER BY，规避分配序差异（RANK/DENSE_RANK 全 peer 形态两引擎恒等，安全）。
- 顶层 ORDER BY NULLS FIRST/LAST 静默忽略缺陷在 003 修复；000–002 期间窗口查询不带顶层 NULLS 限定词即无观察影响（窗口侧已拒绝）。
- JOIN 基座同名列歧义沿用既有 `AmbiguousColumn` 点名；若窗口子句表达式编译出现未覆盖限定形态，按 T3 Stop when 返回 Plan。
- `WindowFuncKind` 枚举 001/002 扩展属加性变更，不留 TBD；000 不实现帧/聚合臂（编译穷尽性由枚举当前变体保证）。

## Act Response

- Status: reported

### 实际改动

产品代码（分支 `changes/2026-12-04-ms64-window-functions`，基点 54d6038）：

- `src/executor/plan.rs`：`PhysicalPlan::Window(WindowNode)` 变体；`WindowNode { input, partition_exprs, order_keys, functions, output_columns, table_name }`；`WindowFuncKind { RowNumber, Rank, DenseRank }` + `name()` 小写函数名（显示名默认值与 EXPLAIN 渲染共用）。
- `src/executor/window.rs`（新模块）：`WindowExecutor`——`next()` 首拉物化全部输入行（逐行 `row_bytes` 入账）→ 分区键求值分桶（`HashMap<Vec<Value>, Vec<usize>>`，NULL 归并单组，新分区键入账键字节）→ 桶内 `sort_by` 稳定排序（复用 `sort::compare_values`，NULL 位置与跨类型序同源；输入序 tie-break）→ 排名计算（peer = 排序键元组相等；无 ORDER BY 整分区一 peer 组；RANK 跳跃 / DENSE_RANK 无跳跃 / ROW_NUMBER 连续）→ 按输入行序产出 `input_row ++ window_values`（逐值 `value_bytes` 入账）；`limit == 0` 由 `charge` 内部短路；超限 `QueryMemoryExceeded` 漏斗 53200；空输入 0 行。`#[cfg(test)]` 5 个纯逻辑单测（peer 语义、分区隔离与行序、无 ORDER BY、空输入、小预算超限）。
- `src/executor/mod.rs`：window 模块注册；导出 `WindowExecutor` / `WindowFuncKind` / `WindowNode`。
- `src/executor/sort.rs`：`compare_values` 收窄可见性 `fn` → `pub(crate)`（窗口执行器复用，零行为变化）。
- `src/executor/correlated.rs`：`inject_correlated_values` Window 臂（下探 input；穷尽 + 防御面）。
- `src/executor/plan_format.rs`：`render_node` Window 下探臂 + `describe` Window 行——`Window <table> (partition_by=[…], order_by=[… ASC/DESC], functions=[row_number(), …])`，节点字段确定性直出；既有臂未动。
- `src/pipeline.rs`：`plan_type_slots`（`Unknown × output_columns.len()`）、`collect_scan_tables`（下探 input）、`create_executor_from_plan` Window 臂（`WindowExecutor::new(...).with_budget(budget.clone())`）、`plan_output_names`（直出 `output_columns`）、`extract_column_indices`（`output_columns` 小写映射 + `table_name`）、兜底臂错误文案补 Window；`WindowExecutor` 导入。
- `src/parser/planner/window.rs`（新模块）：`is_window_function_call`（`over.is_some()` 且名 ∈ {ROW_NUMBER, RANK, DENSE_RANK}）；`contains_window_call`（递归嵌套检测）；`extract_window_call`——范围外形态计划期点名拒绝：命名窗口引用（"named window references are not supported; use OVER (…)"）、显式帧（"a frame clause is not supported for the window function '<name>'; frames apply to aggregate window functions"）、窗口 ORDER BY NULLS FIRST/LAST、窗口子句内嵌套窗口调用、带参排名调用；返回 `WindowCall { kind, source, partition_exprs, order_keys }`（AST 形态，窗口分支在输入形状编译）；`register_window_calls`（表达式项嵌窗提取-注册，按 `source` AST 相等去重）；`PlanBuilder::compile_window_row_expr`——窗口输出行编译器，臂集合镜像 `compile_aggregate_row_expr` 既有臂（Identifier / Function / Value / TypedString / 负数字面量 / 算术 BinaryOp / Nested / Cast / TryCast 拒绝 / Case / Trim / Ceil / Floor），差异只在引用解析：标识符在输入形状解析（查无 `ColumnNotFound`）、窗口调用按 `source` 回查注册序号的扩展列引用（`base_width + reg_idx`）、聚合调用防御拒绝、标量 OVER 既有文案逐字节保持。
- `src/parser/planner/mod.rs`：window 模块注册（`pub(crate)`——`parser::ast` 复用名单判定，不复制名单）。
- `src/parser/ast.rs`：`extract_columns` 与 `extract_qualified_columns` 的 `Expr::Function` 臂前置 000 名单放行门（`is_window_function_call(expr)` → Display 惰性文本）；名单外 OVER 名维持既有 `UnsupportedStatement(name)` 0A000 逐字节不变（NTILE/FIRST_VALUE/CUME_DIST 断言锁定）。
- `src/parser/planner/query.rs`：
  - QUALIFY 与 WINDOW 子句计划期点名拒绝（`extract_select_body` 后、DISTINCT 门前——no-FROM 与普通 SELECT 两路覆盖；此前 `select.qualify` / `select.named_window` 全无消费、静默忽略）。
  - `projection_has_window` 预扫描（`projection_has_aggregates` 同样式）+ 基座全形状条件追加 `|| projection_has_window`（窗口子句可引用清单外列 → JOIN 组合行承载）。
  - 分类循环：窗口项判定先于聚合面（UnnamedExpr 显示名 = 小写函数名、ExprWithAlias = 别名）；真子查询上下文（`inner_suppressed`）点名拒绝（"window functions are not supported in subqueries of this form"）；`SelectItemRole::Window(String, usize)`；两个表达式项分支内嵌窗调用经 `register_window_calls` 注册；`has_window && has_aggregates` → 混排点名拒绝（"window functions cannot be combined with aggregate functions in the same query"）。
  - `alias_reroutable` 排除窗口查询；`projection_items` 构建条件排除窗口查询（窗口分支独占投影装配）；`projection_indices` 窗口查询恒 `None`（恒等承载，裁剪归窗口 Projection）。
  - 窗口装配分支（`plan_with_aggregate` 装配点 `else if has_window`）：同查询窗口规格一致性校验（混合 PARTITION BY / ORDER BY 点名拒绝）→ 窗口子句表达式经 `build_expression(&table_name, …)` 在输入形状编译（JOIN 基座 `join_column_layout` 置位，既有 `AmbiguousColumn` 点名沿用）→ 构造 `PhysicalPlan::Projection(ProjectionNode { input: Window(WindowNode { input: plan_with_where, … }) })`；投影项 = 纯列（JOIN 按组合布局 `resolve_layout_index`、单表按列索引映射；显示名 = 别名或列名）/ 窗口项（`base_width + reg_idx` 扩展列）/ 表达式项（`compile_window_row_expr`）/ 普通 Wildcard 展开输入形状全列 / 子查询项跳过（SubqueryEval 顶层插列）；`WindowNode.output_columns` = 输入形状列名 ++ 窗口显示名（与执行器行布局严格对齐）。
  - `get_plan_output_columns` Window 臂（`node.output_columns` 直出）。
  - `build_no_from_select` 拒绝面：窗口项点名拒绝（"Window function … is not supported without FROM"），聚合项既有臂不动。
- 测试（先行 RED 全部实现前实测，见下）：
  - `tests/window_function_test.rs`（新，14 用例）：生效面 8（每输入行恰一行、分区内序列、RANK 跳跃 / DENSE_RANK 无跳跃 / 全 peer、空表 0 行、混排+别名排序+LIMIT、派生表 top-N、表达式嵌窗、JOIN 基座、CTE/CTAS/INSERT SELECT 通道）+ EXPLAIN 1（Window 行、参数直出、两次渲染逐字节一致）+ 拒绝面 5（QUALIFY、WINDOW 子句与 OVER 命名引用、E1–E8 矩阵 17 断言、no-FROM）。
  - `tests/query_memory_test.rs`：新增 `window_operator_respects_query_memory_budget`（16B 上限 → 53200 + 固定消息；默认不限制 → 4 行）。
  - `tests/e2e_test.rs::e12_error_surface`：ROW_NUMBER 断言翻转为生效断言（CLI 真实进程入口，exit 0、表头 `rn`、行集 [[1],[2],[3]]）；0A000 能力点名断言改用 NTILE（清单外窗口名）保持该测试错误面覆盖。
  - `tests/sql_differential_test.rs`：新增 Q8 窗口排名组（6 查询：全局/分区 ROW_NUMBER、并列 RANK/DENSE_RANK、`RANK() OVER ()` 全 peer、派生表包裹 top-N）+ `q8_window_ranking` + 子集纪律注释（窗口 ORDER BY 键全非空列、不与显式帧组合、ROW_NUMBER 排序键含唯一列消除 peer 组内分配序自由度）；白名单既有条目不动。

### 与计划的偏差

1. **`parser/ast.rs` 投影列名提取器放行门**（Plan 遗漏，非阻塞）：Investigation Facts 未点名 `extract_columns` / `extract_qualified_columns`——UnnamedExpr 窗口项在分类循环之前被其 `UnsupportedStatement("ROW_NUMBER")` 0A000 拦截（RED 实测：别名形态经 `ExprWithAlias` 臂放行故先绿，裸形态失败）。修复在两臂前置 000 名单放行门，判定复用 T1 的 `is_window_function_call`（window 模块 `pub(crate)`），不复制名单；名单外名行为逐字节不变（矩阵断言锁定）。
2. **带参排名调用点名拒绝**（计划未点名该形态，非实质）：`ROW_NUMBER(v) OVER (…)` → "window function 'ROW_NUMBER' takes no arguments"。静默忽略实参即静默错误结果，按范围外形态点名拒绝面处理（T1 校验函数内）。
3. **同查询混合窗口规格点名拒绝**（计划场景无此形态，非实质）：`WindowNode` 为单规格节点（Plan Context 字段形态决定）；不同 PARTITION BY / ORDER BY 的多窗口调用 → "window functions in the same query must share the same PARTITION BY and ORDER BY specification"（42601）。SQLite 支持混合——000 点名拒绝，多节点链属后续任务面。
4. **通配项 + 窗口项形态**（计划未点名，非实质）：普通 Wildcard 展开输入形状全列（SQLite 对齐）；QualifiedWildcard（`t.*`）点名拒绝（"Qualified wildcard is not supported in window function queries"）。
5. **T5⑦ GROUP BY 键内窗口调用的"既有编译通道"实测两层**：无聚合查询既有 GROUP BY 守卫先行（文案点名子句，非函数名）；带聚合查询到达键校验 → `NonAggregatedColumn('ROW_NUMBER() OVER ()')` 点名表达式文本。两通道均不静默放行，无新增守卫；矩阵断言按实测文案锁定（含两层各一条）。同面确认：顶层 ORDER BY 键内窗口调用 → "ORDER BY only supports column names"（键校验点名子句）；WHERE / HAVING 内 → `UnsupportedExpression("ROW_NUMBER")` 点名函数。
6. **e2e 翻转面覆盖调整**：翻转断言后该测试块的 0A000"不支持语句"面改用 NTILE（清单外窗口名保持既有 0A000 通道）承载，能力点名语义不变。
7. **测试期望修正两处**（Gate 3 自检）：`rank_and_dense_rank_with_ties` 首版在同一查询混用两种窗口规格，与偏差 3 的单规格拒绝冲突——改为两函数共用 `ORDER BY v` 规格（并列语义更直接，RANK 1,2,2,4,5 / DENSE 1,2,2,3,4）；`window_call_in_expression_item` 首版期望值排序推算有误（实测引擎值正确：v,id 全序下 id1→104、id2→102、id3→101、id4→103、id5→105），修正期望。

### 自检发现

- Gate 3（T1–T5 逐任务）：名单外 OVER 形态（NTILE/FIRST_VALUE/CUME_DIST 0A000 点名含函数名、聚合/标量 OVER 42601 既有文案逐字节）复核绿；`aggregate.rs` / `expression.rs` 既有拒绝文案未触碰；执行器单测 5 项绿；守卫次序保持（S25 form 2 "HAVING clause is not supported without aggregate functions"、GROUP BY 守卫文案）绿；渲染确定性绿。
- `cargo build --lib` 无本改动引入警告（实现过程中两处 `Option` 初值未读警告已重构消除）。
- `rustfmt --check`：本 Cycle 改动引入的漂移已清（window.rs 两新文件、executor/mod.rs 导出位、query.rs 一处换行）；pipeline.rs 首部 import 块与 crate 其余存量漂移先于本 Cycle（stash 对照基线确认同 diff），未触碰。
- 遗留 Minor 问题（不在 000 场景集，均为诚实拒绝、无静默面）：
  a. 窗口查询顶层 ORDER BY 键只在窗口 Projection 输出列集上校验——基表非输出列作排序键 → 计划期 `ColumnNotFound`（SQLite 支持；扩展需 Sort 落窗口输出行以下，后续任务面）。
  b. 表达式项内限定列引用（JOIN 基座 `l.id + 0` 形态）经 `compile_window_row_expr` 不解析 `CompoundIdentifier` → `UnsupportedExpression("EXPRESSION")`（镜像聚合行编译器既有臂限制）。
- 未解决问题：无。范围外实质缺陷：无。

### 验证

全部串行（`--test-threads=1`），完成声明基于最终代码状态实跑：

- 先行测试 RED 基准（实现前实测）：
  - `cargo test --test window_function_test -- --test-threads=1` → **14 failed / 0 passed**：生效面失败于 0A000（"Unsupported statement type: ROW_NUMBER" / "Unsupported expression type: ROW_NUMBER"）；`qualify_is_named_rejected` 与 `window_clause_is_named_rejected` 失败于静默忽略返回全行（缺陷面实证）；no-FROM 文案未点名。
  - `cargo test --test query_memory_test window_operator_respects_query_memory_budget -- --test-threads=1` → 失败（SQLSTATE 0A000 ≠ 53200）。
  - `cargo test --test e2e_test e12_error_surface -- --test-threads=1` → 失败（翻转断言）。
  - `cargo test --test sql_differential_test q8_window_ranking -- --test-threads=1` → 失败（RTsql 侧 0A000 → diff panic）。
- GREEN（实现后）：
  - `cargo test --test window_function_test -- --test-threads=1` → **14 passed / 0 failed**。
  - `cargo test --test query_memory_test -- --test-threads=1` → **13 passed / 0 failed**（新预算用例在内）。
  - `cargo test --test e2e_test -- --test-threads=1` → **27 passed / 0 failed**（含翻转后的 `e12_error_surface`）。
  - `cargo test --test sql_differential_test -- --test-threads=1` → **11 passed / 0 failed**（Q1–Q8 + 白名单自检 + 等价变换组；窗口排名组与 SQLite 归一化行集相等）。
  - `cargo test --lib -- --test-threads=1` → **596 passed / 0 failed / 1 ignored**（含 `executor::window` 5 个新单测）。
  - 受影响回归批（各目标串行，全部 0 failed）：`aggregate_test` 21、`aggregate_extension_test` 40（S1–S3 拒绝面保持绿）、`scalar_function_test` 32、`cte_test` 14、`ctas_test` 17、`derived_scan_alias_test` 26、`explain_test` 10、`no_from_select_test` 9、`insert_select_test` 12、`pipeline_test` 17、`planner_test` 122、`parser_test` 6、`projection_expression_test` 16、`group_by_expr_test` 12。
- Persisted Evidence：Mode none（按 Plan 设定，未创建 evidence 目录）。
- Experience Candidates：None。
- Issue 候选：None（QUALIFY 与 WINDOW 子句静默忽略两个缺陷面已由本 Cycle 点名拒绝承载修复；顶层 ORDER BY NULLS 静默忽略由 Iteration 003 承载，均在计划期已登记，不重复报告）。

## Plan Review

- Review Result: accepted

**Findings**

独立检查范围：完整 diff `54d6038..55f4b2a`（16 文件，+2238/-12）逐文件阅读——`src/executor/{plan,window,plan_format,sort,correlated,mod}.rs`、`src/parser/{ast.rs,planner/window.rs,planner/query.rs,planner/mod.rs}`、`src/pipeline.rs`、`tests/{window_function,query_memory,e2e,sql_differential}_test.rs`；并对照未改动代码核验引用面（`aggregate.rs` 聚合行编译器臂集合与 :761/:150 拒绝、`query_budget.rs::charge` limit==0 短路、`sort.rs::compare_rows` 方向处理、`sql_differential_test.rs` 种子生成、`aggregate_extension_test.rs::aggregate_over_is_named_rejected` 现状、标量注册表）。核对结果：Act Response 声明与代码一致；Gate 3 留下的表面质量无实质问题；TDD 先行 RED 与 GREEN 声明与测试文件现状吻合（沿用 Act 验证结论，来源：Act Response › 验证节，未复跑）。

逐项核验要点：

- 执行语义（T2）：分区桶 `HashMap<Vec<Value>, Vec<usize>>` NULL 归并、`sort_by` 稳定 + 输入序 tie-break、peer 组边界提交 rank/dense、ROW_NUMBER 连续、空输入 0 行——与 proposal S1/S2/S13 一致；DESC 处理（`compare_values` 后 `reverse()`）与 `SortExecutor::compare_rows` 逐字节同源，NULL 位置同源声明成立。
- 装配（T3）：QUALIFY/WINDOW 拒绝在 DISTINCT 门前（no-FROM 与普通两路覆盖）；`projection_has_window` 预扫描先于基座条件；窗口分支产 `Projection(Window(...))`、`output_columns` 与执行器行布局对齐；`alias_reroutable`/`projection_items`/`projection_indices` 三处窗口排除均以 `has_window` 门控——非窗口查询全部新路径不可达，零行为变化不变式成立。
- 拒绝矩阵（T5）：E1–E8、QUALIFY、WINDOW、no-FROM、混排、嵌套、带参、帧、窗口 NULLS 断言齐备；`aggregate.rs`/`expression.rs` 未入 diff——既有拒绝文案逐字节不变的声明由 diff 范围直接证实。
- 预算（R6）：`charge` limit==0 短路（`query_budget.rs:101`）+ 三段计费（输入行/新分区键/输出值）与 D10 一致；query_memory 新用例 16B → 53200 + 默认不限 4 行。
- 差分子集（T6）：Q8 六查询的排序键 `id`/`amount` 在种子中恒非 NULL（`sql_differential_test.rs:283-291`，amount 恒取值域内随机数；user_id 可 NULL 但对应查询 `IS NOT NULL` 过滤）、排序键含唯一列消除 peer 组内分配序自由度——子集纪律声明成立。
- 翻转面（E12/A7）：e2e ROW_NUMBER 生效断言 + NTILE 承载 0A000 面覆盖，意图保持。

偏差分类（全部非阻塞）：

| # | 偏差 | 分类 | 阻塞性 |
|---|---|---|---|
| 1 | `parser/ast.rs` 投影列名提取器放行门（Act 偏差 1） | Plan 遗漏 | 非阻塞——修复复用 `is_window_function_call` 单一名单源，名单外名 0A000 逐字节不变（矩阵断言锁定） |
| 2 | `executor/correlated.rs::inject_correlated_values` Window 臂（Review 新发现；T4 目标清单未点名该穷尽 match 位点） | Plan 遗漏 | 非阻塞——新增变体的编译器强制臂，与 Aggregate 臂同型（下探 input），Act 已在「实际改动」披露 |
| 3 | 带参排名调用点名拒绝（Act 偏差 2） | Plan 未点名该形态 | 非阻塞——静默忽略实参即静默错误结果，点名拒绝方向正确 |
| 4 | 同查询混合窗口规格点名拒绝（Act 偏差 3） | Plan 未点名该形态 | 非阻塞——窗口节点单规格形态为计划既定（WindowNode 字段），SQLite 支持面为点名拒绝边界、差分子集不含多规格查询；后续任务面 |
| 5 | 通配项形态（Act 偏差 4） | Plan 未点名该形态 | 非阻塞——Wildcard 展开 SQLite 对齐、QualifiedWildcard 点名 |
| 6 | 上下文拒绝两层实测文案（Act 偏差 5） | Plan 未点名该形态 | 非阻塞——两通道均点名不静默，矩阵按实测锁定 |
| 7 | e2e 0A000 面改用 NTILE 承载（Act 偏差 6） | Plan 遗漏的连带 | 非阻塞——错误面覆盖意图保持 |
| 8 | 两处测试期望修正（Act 偏差 7） | Act 自检修正 | 非阻塞——Review 独立重算 `v,id` 全序名次（id3→1、id2→2、id4→3、id1→4、id5→5）与修正后期望一致；混规格改同规格与偏差 4 拒绝一致 |

非阻塞 Minor finding（Review 补充）：

- Act Response 文案计数漂移：「E1–E8 矩阵 17 断言」实际为 19 个 `reject` 断言（覆盖只多不少）；生效面/拒绝面小标题计数与列表项数不符（总数 14 正确）。记录性偏差，不影响声明有效性。
- Act Response 章节序与模板略有出入（自检发现先于验证、Experience Candidates 显式写 None 而模板为省略——后者与公共规则「没有则写 None」一致），内容完整，不处理。

Act 报告 2 项遗留 Minor 的定性（均为诚实点名拒绝、非静默面，不在 000 场景集，不阻塞）：

- a. 窗口查询顶层 ORDER BY 非输出键 → 计划期 `ColumnNotFound`：与 SQLite 的能力差异面，Sort 需落窗口输出行以下（后续任务面）。当前为点名拒绝、零行返回，符合「范围外形态点名拒绝」的 change 边界；不规划默认修复，用户需要时并入 change 增补 Iteration。
- b. 表达式项内限定列引用（`l.id + 0`）→ `UnsupportedExpression("EXPRESSION")`：经查 `compile_aggregate_row_expr` 同样无 `CompoundIdentifier` 臂——镜像既有聚合行编译器限制的声明成立；同名态、同文案通道，不构成新缺陷面。

身份证明机制 / 判定层检查：无新增；验证全部走既有 `cargo test` 集合与真实入口。守卫次序（S25/S26）与 M19/M21/M22 不变式核验通过。

**Evidence**

- diff：`git diff 54d6038..55f4b2a`（merge-base 即 54d6038，无分叉）；上节逐文件清单。
- 沿用 Act 验证结论（未复跑，覆盖未失效）：window_function_test 14 passed、query_memory_test 13、e2e_test 27、sql_differential_test 11、lib 596 passed/1 ignored、回归批 14 目标 0 failed（Act Response › 验证）。
- 独立代码核验：`compile_aggregate_row_expr`（aggregate.rs:117 起）臂集合与 `compile_window_row_expr` 逐臂对照（差异仅引用解析与防御拒绝通道，与 Act 声明一致）；`charge` limit==0 短路（query_budget.rs:100-111）；`SortExecutor::compare_rows` DESC reverse（sort.rs:231-247）；差分种子 amount 恒非 NULL（sql_differential_test.rs:283-291）。

**Follow-up Decision**

接受（accepted）：A1–A7 全部由在库测试与 Act 实跑结论支撑，独立代码阅读无矛盾；8 项偏差全部非阻塞且处置方向正确（不静默、名单单源、复用先例）；2 项遗留 Minor 为诚实点名拒绝、不属当前 Iteration 场景集。不要求当前 Cycle 修复；不需要 rework/replan。

**Next Cycle**

None

**Next Iteration**

.agents/changes/2026-12-04-ms64-window-functions/iterations/001-aggregate-over-offset/000-initial.md
