# Design — MS64 窗口函数

## 背景

窗口函数是读面分析能力的缺口（I106，2026-11-29 分析列为价值最高功能项）。现状：`ROW_NUMBER` 等排名函数带 `OVER` 落入 `UnsupportedExpression`（0A000 点名）；聚合函数带 `OVER` 被 MS61/ISS50 改为点名拒绝（防静默降级为普通聚合）；`QUALIFY` 与 `WINDOW` 子句、顶层 `ORDER BY … NULLS FIRST/LAST` 被静默忽略。sqlparser-rs 0.44 已提供完整 AST（`WindowSpec { partition_by: Vec<Expr>, order_by: Vec<OrderByExpr>, window_frame: Option<WindowFrame> }`、`WindowFrame { units: Rows|Range|Groups, start_bound/end_bound: WindowFrameBound::{CurrentRow, Preceding(Option<Expr>), Following(Option<Expr>)} }`、`Select.named_window`、`Query.qualify`），解析器零改动。

## 目标与非目标

目标见 proposal 需求清单 R1–R9；非目标见 proposal「明确不做」。语义基准：与 SQLite（rusqlite 差分网）对齐语义一致子集；已知分歧边界（NULL 排序位置、浮点聚合序）沿用差分网既有子集纪律。

## 当前行为（Current-State Evidence，全部来自当次代码阅读）

**拒绝面**

- 聚合带 OVER：`src/parser/planner/aggregate.rs:761`（`extract_aggregate_func`，SELECT 项分类路径）、`:150`（`compile_aggregate_row_expr` 聚合输出行/HAVING 路径）、`:211`（同函数标量臂）。文案 `OVER (window function) is not supported for aggregate function '{}'`（`PlanError::ParseError` → 42601）。
- 标量带 OVER：`src/parser/planner/expression.rs:611`（`build_expression` 标量函数臂）。
- 排名函数带 OVER：无识别——`is_aggregate_expr`（aggregate.rs:478，名单 COUNT/SUM/AVG/MIN/MAX/GROUP_CONCAT）不命中、`is_scalar_function`（executor/function.rs:47 注册表）不命中 → `UnsupportedExpression(name)` 0A000（`tests/e2e_test.rs:1698` 锁定）。
- `Select.named_window`、`Query.qualify`：全仓库无消费点（`src/parser/placeholder.rs:436` 仅占位符遍历）→ 静默忽略。
- `OrderByExpr.nulls_first`（sqlparser query.rs:1153）：全仓库 grep 无消费点（query.rs:2894/2936 只读 `asc`）→ 顶层与窗口 ORDER BY 均静默忽略 NULLS FIRST/LAST。

**SELECT 装配流程（`src/parser/planner/query.rs:1474` `build_query`）**

1. WITH 消费 → body 分派 → DISTINCT 量化词 → no-FROM 分派（:1537）→ 标量子查询项预扫描（:1550，`inner_suppressed`）。
2. FROM/JOIN 基座（:1672）：有 WHERE / 有聚合 / 有 ORDER BY 时 JOIN 节点承载全组合列；`join_layout`（:1693）记录声明限定符段。
3. SELECT 项分类循环（:1746–1835）：`is_aggregate_expr` → 聚合注册（`extract_aggregate_func`）；`contains_aggregate_expr` → 聚合嵌入表达式项注册（`register_aggregate_calls`）+ `agg_row_expr_items`；非纯列 → 表达式项 `has_expression_items`；纯列 → `Column` 角色。角色枚举 `SelectItemRole`（:1734）。
4. 聚合守卫（:2487–2503）：`!has_aggregates && has_group_by` → 「GROUP BY clause is not supported without aggregate functions」；`!has_aggregates && having.is_some()` → 「HAVING clause is not supported without aggregate functions」（先行于聚合装配，文案被 `tests/aggregate_test.rs` S25/S26 锁定）。
5. 聚合计划（:2831 `AggregateNode`）→ HAVING 包装（:2843）→ 混合投影 `wrap_projection` / `deferred_wrap`（:2853–2869）。
6. ORDER BY（:2875–3119）：Sort 键计划期校验（:3029）、别名键表达式编译（:3072）、`SortNode`（:3097）。
7. DISTINCT（:3128–3149）→ LIMIT + `scan_cap` 下推（:3152–3193，仅裸 `DataScan` 顶形状）→ SubqueryEval 包装 → 顶层 Projection 包装（:3235）。

**执行面**

- `PhysicalPlan` 变体与节点：`src/executor/plan.rs:24`（`Aggregate(AggregateNode)` 在 :810，节点携 input/group_by/group_key_exprs/aggregates/aggregate_arg_indices/output_columns/table_name/column_indices）。
- `AggregateExecutor`：`src/executor/aggregate.rs:336`——consume 全输入物化、`AggregateState` 累加器（`new/update/finalize`，NULL 语义齐备）、`SharedBudget` 计费（组键 `row_bytes` 入账 :432、状态差量入账 :462）、`build_output_rows`。
- 预算：`src/executor/query_budget.rs`——`QueryBudget::charge/release`（超限回退 + `QueryMemoryExceeded`）、`row_bytes/value_bytes/string_bytes` 口径；pipeline 语句入口构造 `SharedBudget` 穿线全部子树，执行器臂 `with_budget`（`src/pipeline.rs:3479` Aggregate 臂、:3527 Sort 臂等）。
- EXPLAIN：`src/executor/plan_format.rs:20` `render_plan_tree` 纯函数，逐变体渲染臂（Aggregate :324）；编译器强制新增变体补齐渲染臂。
- pipeline 辅助臂：`plan_output_names`（:4115 Aggregate 臂）、`plan_type_slots`（:2616）、`extract_column_indices`（:4292）、`collect_scan_tables`（:2712）、`create_executor_from_plan` 变体臂（:3202，兜底臂在 :4416）。
- planner 输出面：`get_plan_output_columns`（query.rs:145，Projection 臂 :257）。

**差分网**

`tests/sql_differential_test.rs`（915 行）：固定种子数据集（:209）、`diff_group` 归一化双向对比（:421）、`KNOWN_DIVERGENCES` 白名单（:169，仅 `ORD-NULL-ORDERING`）、查询组 Q1–Q7（:432–542）、等价变换（:651）与有序比较（:763）。窗口查询组按同构新增。

**既有验证结论（沿用）**

MS61 收尾时 `tests/aggregate_extension_test.rs` S1–S3、`tests/aggregate_test.rs` S25/S26、`tests/scalar_function_test.rs` R1/S2、`tests/e2e_test.rs` ROW_NUMBER 拒绝面全部提交且随 MS61–MS63 收尾验证通过；本 change 000 期间这些断言保持绿（000 不改变这些路径的行为），001/000 翻转对应测试。变更前基线 = 上述已提交测试集合，无需重跑。

## 目标行为

带 `OVER` 的窗口调用（名单内）在 SELECT 项（裸调/别名/表达式嵌入）上按分区、排序、帧求值，逐输入行产出一行；窗口查询走真实入口端到端可用；EXPLAIN 与查询内存预算覆盖窗口算子；范围外形态点名拒绝。接口/错误语义：新增拒绝文案均为计划期 `ParseError`（42601）或 `UnsupportedExpression`（0A000）族，点名形态；超限失败沿既有 `QueryMemoryExceeded`（53200）；既有拒绝文案除 MS64 点名翻转的 S1/S2/e2e 三处外逐字节不变。

## 决定（Dn）

- **D1 计划形态：新 `WindowNode` + `WindowExecutor`，输出行 = 输入行 ++ 每窗口调用一列**。
  计划树装配：`WHERE 后基座 → Window → Projection（SELECT 项在扩展行上求值）→ Sort → Distinct → Limit`——窗口节点插在 `build_query` 聚合分支同位（`plan_with_aggregate` 生成点），其上永远包一层 `ProjectionNode`（输出形状就此定型，后续 Sort/DISTINCT/LIMIT 全部沿用既有机制不动）。`build_from_clause_with_projection` 的全形状承载条件追加 `has_window`（窗口子句引用的列可以不在 SELECT 清单，如按未选列排序）。
  备选：窗口作为表达式节点逐行求值（`FunctionExpression` 带帧上下文）——拒绝：表达式节点无分区/排序上下文与物化时点，无法实现帧语义，也无法接入预算与 EXPLAIN。选择理由：复用 Aggregate 的「计划节点 + 物化 + 预算 + EXPLAIN」成熟形态，装配点/计费点/渲染点全部有先例。
- **D2 分区与排序语义**：分区键表达式在输入行形状上编译（`build_expression`，JOIN 基座沿用组合布局列解析——与 WHERE 谓词同编译面）；分区键 NULL 归并单组（HashMap `Vec<Value>` 键，与 Aggregate 分桶同构）；分区内排序 = 按窗口 ORDER BY 键（`asc` 缺省 ASC）稳定排序，输入行序为并列 tie-break；peer 组 = 排序键相等。窗口 ORDER BY 的 `NULLS FIRST/LAST`（`nulls_first.is_some()`）计划期点名拒绝；NULL 位置沿 `sort.rs` 既有比较（ASC 尾部）——差分子集排除可空窗口排序键（不新增白名单条目）。
- **D3 帧语义与求值策略**：
  - 默认帧：无 ORDER BY = 整分区；有 ORDER BY = `RANGE UNBOUNDED PRECEDING` 到 `CURRENT ROW`，帧尾含当前 peer 组（累计形态）。
  - 显式 `RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW` = 默认帧同语义；其余 RANGE 形态（带偏移、UNBOUNDED FOLLOWING 尾等）与 `GROUPS` 帧点名拒绝。
  - `ROWS BETWEEN` 全边界形态支持；边界合法性计划期校验（start 不得在 end 之后、`<n>` 须非负整数字面量）。
  - 求值：默认帧（RANGE 形）沿分区单趟运行累加（每行交出累计值，O(n)）；`ROWS` 帧逐行在帧行集上重建 `AggregateState`（O(n·k)，k 为帧宽）——备选滑动增量维护——拒绝：无当前需求（差分数据量小），按 Scope Control 不为未发生需求扩大实现。排名/偏移函数与帧无关（标准语义：不消费帧）。
  - 排名/偏移函数调用带显式帧子句：点名拒绝（见 D7）。
- **D4 LAG/LEAD**：`LAG(expr[, offset[, default]])`；offset 非负整数字面量（0 = 当前行；负数/非整数字面量点名拒绝）；越界取 default（缺省 NULL）；default 为字面量或列引用（输入行求值）；无 ORDER BY 时按输入行序。SQLite 对齐（差分覆盖 offset/default 两参数形态）。
- **D5 MS61 拒绝面翻转路径**：SELECT 项分类循环在 `is_aggregate_expr` 判定之前先判「窗口调用」（`over.is_some()` 且名字 ∈ 窗口名单：排名/偏移/聚合名单）→ 走窗口注册；不在名单的 OVER 调用维持既有通道（聚合文案 / 标量文案 / `UnsupportedExpression`）。`compile_aggregate_row_expr` 与 `extract_aggregate_func` 里的 OVER 拒绝保留——前者继续服务聚合输出行上下文（HAVING，S3/S26 文案不变），后者在 001 后成为「名单外 OVER 形态」的守卫通道。`tests/aggregate_extension_test.rs` S1/S2 与 `tests/e2e_test.rs` ROW_NUMBER 断言翻转为生效语义；S3、S26 control 2、S25 form 2、scalar R1/S2 断言不动。
- **D6 上下文边界**：
  - 窗口查询 + GROUP BY/HAVING：`has_window` 不计入 `has_aggregates`，既有「without aggregate functions」守卫文案自然先行（E7/E8 零新代码）。
  - 真子查询（IN/EXISTS/标量，`inner_suppressed`）上下文：窗口调用点名拒绝（与 DISTINCT 量化词的顶层/派生消费规则同型；SemiJoin/SubqueryEval/ScalarSubqueryFilter 的计划形状契约不被窗口列扩展破坏）。
  - no-FROM SELECT：窗口调用点名拒绝（`build_no_from_select` 拒绝面追加）。
  - FROM 派生表/CTE/视图/CTAS/INSERT SELECT 源：顶层同权生效（D1 的装配在 `build_query` 内，派生通道共用；DerivedScan 物化后外层 WHERE 过滤窗口列，经典 top-N 形态可达）。
- **D7 形态裁定（SQLite 接受而本实现点名拒绝的形态）**：排名/偏移函数带显式帧子句（SQLite 接受并忽略——帧对排名无观察差异）。选点名拒绝：差分子集排除该形态；拒绝面诚实且与「帧只作用于聚合窗口」的 Scope 文本一致；接受-忽略会引入第二条静默忽略路径。备选（接受并忽略，SQLite 逐字节对齐）被否决的理由：本项目新面子不许出现静默丢弃形态（MS61 同类教训）。
- **D8 顶层 ORDER BY NULLS FIRST/LAST 点名拒绝（R9，缺陷承载）**：`build_query` ORDER BY 键装配处读取 `ob.nulls_first`，`Some(_)` → 计划期点名拒绝。先行测试 RED（当前静默忽略返回按默认 NULL 位置的排序结果）。窗口 ORDER BY 的同形态拒绝随 000 落地（新面不留静默点）。该缺陷为调查中发现，按 goal 用户指令并入本 change 增补 Iteration 承载，Issue 文件由 experience-recorder 按调度登记（候选记录见 Cycle 交付）。
- **D9 EXPLAIN 渲染**：`Window (partition_by=[…], order_by=[… ASC/DESC], functions=[…])`，函数项含帧参数（默认帧不显出、显式帧直出 `ROWS BETWEEN … AND …`）；确定性直出，同计划两次渲染逐字节一致；编译器穷尽性强制补臂。
- **D10 预算计费口径**：物化输入行 `row_bytes` 逐行入账（驻留至语句结束，与 AggregateExecutor 同型）；新分区键入账键字节；窗口结果列在输出构建时按 `value_bytes` 入账。limit 0 全部短路零差异。不做逐点 release（与 AggregateExecutor 同理由：预算随语句丢弃）。

## 责任边界

- 修改：`src/parser/planner/`（新 `window.rs` 模块 + `query.rs` 装配/分类/守卫接线 + `aggregate.rs` 分类前置钩子）、`src/executor/`（新 `window.rs` 执行器 + `plan.rs` 节点 + `plan_format.rs` 渲染臂 + `mod.rs` 导出）、`src/pipeline.rs`（执行器构造臂与四个辅助臂）、`tests/`（新 `window_function_test.rs`；改写 `aggregate_extension_test.rs` S1/S2、`e2e_test.rs` ROW_NUMBER；`sql_differential_test.rs` 窗口组；`query_memory_test.rs` 窗口预算面；顶层 NULLS 拒绝测试）。
- 保持：WHERE 下推、扫描选择、JOIN 算法、聚合执行器、Sort/Distinct/Limit 机制、`scan_cap` 下推条件（窗口查询顶形状非裸 DataScan，自然不触发；不修改下推逻辑本身）、既有拒绝文案（除 D5 点名的两处翻转）。
- 禁止修改：存储/事务/WAL 层、`QueryBudget` 计费口径函数、差分网白名单既有条目、`AGENTS.md` 与项目级文档（本次派发不写项目级产物）。

## 实现顺序与依赖

Iteration 000（基座 + 排名）→ 001（聚合 OVER + 偏移，依赖 000 的节点/装配/差分基座）→ 002（ROWS 帧，依赖 001 的聚合窗口求值面）→ 003（顶层 NULLS 拒绝 + 收尾验证，依赖 000–002 全部落地面做受影响回归集）。顺序理由：帧语义分层引入（默认帧 → 显式 RANGE → ROWS），每轮的稳定结果可独立差分验证；拒绝矩阵先于能力放开（000 起 QUALIFY/命名窗口/清单外函数不再静默）。

## 风险与回滚

- 风险：peer 组与帧边界语义与 SQLite 细节分歧 → 差分网抓出；MS64 Split signals：需逐项裁定的分歧停止并回报（写入各差分任务 Stop when）。可空排序键 NULL 位置为已知分歧，子集排除。
- 风险：`has_window` 与既有 `has_aggregates`/`has_expression_items`/`inner_suppressed` 判定耦合 → E7/E8 守卫次序由既有测试锁定（S25/S26 跑绿），000 内补窗口 × 守卫组合断言。
- 风险：窗口 JOIN 基座同名列歧义 → 窗口子句表达式编译沿用 WHERE 的组合布局解析与既有 `AmbiguousColumn` 点名。
- 回滚：单一 change 分支，Iteration 粒度提交；任一 Iteration 失败可回退到前一 Iteration 提交点，不触碰主分支与项目级产物。
