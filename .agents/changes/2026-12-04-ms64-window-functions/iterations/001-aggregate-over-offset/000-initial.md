# Iteration 001 / Cycle 000-initial: 聚合 OVER 与偏移函数

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T7, T8, T9, T10, T11
- Inherited scope: MS64 Scope 全部（`.agents/docs/milestones/MS64-window-functions.md`）；Iteration 000 全部产物为既有基座（窗口名单判定/提取/窗口行编译器、WindowNode + WindowExecutor、装配分支、EXPLAIN 与 pipeline 各臂、QUALIFY/WINDOW/命名窗口/嵌套/带参拒绝、混排守卫、差分 Q8 基座）。本 Iteration 在该基座上放开聚合名与偏移名的 OVER 通道，并翻转 MS61 拒绝测试。
- Excluded scope: `ROWS BETWEEN` 显式帧（002）；顶层 ORDER BY NULLS FIRST/LAST 拒绝（003）；产品级全局文档、存储/事务/WAL 层、`QueryBudget` 计费口径函数、差分白名单既有条目、`compile_aggregate_row_expr` 与 `extract_aggregate_func` 的既有拒绝文案（D5：后者保留为防御通道）。

**Objective**

聚合函数（COUNT(*)/COUNT(c)/SUM/AVG/MIN/MAX/GROUP_CONCAT）带 `OVER ([PARTITION BY …] [ORDER BY …])` 按默认帧生效（无 ORDER BY = 整分区同值；有 ORDER BY = `RANGE UNBOUNDED PRECEDING` 到 `CURRENT ROW` 含 peer 组累计），显式 `RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW` 与默认帧同语义；`LAG/LEAD(expr[, offset[, default]])` 生效；`tests/aggregate_extension_test.rs` MS61 拒绝断言 S1/S2 翻转为生效断言（S3 保持拒绝）；范围外聚合/偏移形态（非默认帧、DISTINCT 聚合 OVER、GROUP_CONCAT 分隔符形态、非法 offset）计划期点名拒绝；差分网聚合窗口组通过。

**Investigation Facts**

- Starting point: 分支 `changes/2026-12-04-ms64-window-functions`，Iteration 000 已完成（commit 55f4b2a，Review Result accepted——最终 Act Response 的改动、验证结论与 Review 见 `../000-initial/000-initial.md`，以下只列本 Iteration 新涉及的增量事实）。既有验证基线（沿用）：window_function_test 14 passed、query_memory_test 13、e2e_test 27、sql_differential_test 11（Q1–Q8）、lib 596 passed/1 ignored、回归批 14 目标 0 failed（Act Response › 验证，Review 独立阅读 diff 后沿用）。
- Current-State Evidence（行号按 55f4b2a，均为当次代码阅读）:
  - 名单判定 `src/parser/planner/window.rs::is_window_function_call`：名单 = {ROW_NUMBER, RANK, DENSE_RANK}——001 扩展点；扩展后聚合名（COUNT/SUM/AVG/MIN/MAX/GROUP_CONCAT）与 LAG/LEAD 的 OVER 调用在分类循环（`query.rs` UnnamedExpr/ExprWithAlias 两臂首分支，先于 `is_aggregate_expr`）自动脱离 `extract_aggregate_func` 的 OVER 拒绝通道（aggregate.rs:761）。
  - `extract_window_call`（planner/window.rs）：当前无条件拒绝 `f.args` 非空（带参）、`spec.window_frame.is_some()`（帧，排名文案）、`nulls_first`、嵌套——001 需按函数类分派校验（聚合名解析实参与帧形态，排名/偏移保持既有拒绝）。
  - 分类循环表达式项臂次序（`query.rs`）：`contains_aggregate_expr` 分支先于普通表达式分支执行，其内 `register_aggregate_calls` → `extract_aggregate_func` 会对表达式项内的聚合 OVER 调用先命中 :761 拒绝——001 须在表达式项分支先判 `contains_window_call`（T10 路由决定，见 Task Definition）。
  - `compile_window_row_expr`（planner/window.rs）：Function 臂先判 `is_aggregate_expr`（防御拒绝「aggregate functions cannot be nested inside a window function query」）后判 `is_window_function_call`——名单扩展后聚合名 OVER 调用会先落防御拒绝，须交换判定次序（T7 修改点）。
  - `contains_window_call` / `register_window_calls`（planner/window.rs）：递归臂已覆盖聚合实参表达式（Unnamed Expr args 下探）与 BinaryOp/Case/Trim/Ceil/Floor——名单扩展后表达式项内 `SUM(v) OVER (…)` 的注册通道就绪，无需新增递归臂。
  - `WindowNode`（src/executor/plan.rs:846）：`{ input, partition_exprs, order_keys, functions: Vec<WindowFuncKind>, output_columns, table_name }`；`WindowFuncKind` 为 Copy 枚举 {RowNumber, Rank, DenseRank} + `name()`。
  - `WindowExecutor::consume_input`（src/executor/window.rs:60）：物化输入（逐行 `row_bytes`）→ 分桶（`HashMap<Vec<Value>, Vec<usize>>`）→ 逐桶稳定排序（`sort::compare_values` + 方向 reverse；空 order_keys 时比较恒 Equal、稳定序 = 输入序——LAG/LEAD 无 ORDER BY 语义直接复用该序列）→ 排名计算写入 `results[f][input_idx]` → 按输入行序拼接 `input_row ++ window_values`（逐值 `value_bytes`）。聚合帧求值与偏移求值在此结构内扩展。
  - `AggregateState`（src/executor/aggregate.rs:66，pub）：`new(&AggregateFunc)` :118、`update(&Value)` :154、`finalize(&self) -> Value` :249。`update` 对全部变体跳过 NULL（含 GroupConcat 只 push 非 NULL）；`finalize` 空集语义与 SQLite 对齐（Count→0、Sum/Avg/Min/Max/GroupConcat→NULL）。`AggregateFunc` 变体携带的 `col: String` 只影响 `result_column_name`，不影响累计——窗口复用可传占位名构造（`AggregateFunc::Sum("window".into())` 等）。DISTINCT 变体（CountDistinct/SumDistinct/AvgDistinct）在窗口面为点名拒绝形态（见 T7），不进帧求值。
  - LAG/LEAD 不在标量注册表（`src/executor/function.rs` grep 零命中）→ 当前 `LAG(v, 1, 0) OVER (…)` 落 `UnsupportedExpression("LAG")` 0A000；`LAG` 不带 OVER 时 `over.is_none()` 不命中窗口名单，保持该通道不变。
  - MS61 翻转目标 `tests/aggregate_extension_test.rs::aggregate_over_is_named_rejected`（:964，单测试函数四段断言）：S1 `SELECT COUNT(*) OVER (PARTITION BY v) FROM t`（断言 42601+OVER+aggregate）、S2 `SELECT id, COUNT(*) OVER (PARTITION BY v) FROM t`（同上）、S3 `SELECT COUNT(*) FROM t HAVING COUNT(*) OVER (PARTITION BY v) > 0` 与 S3 形态 2 `SELECT SUM(a) FROM t HAVING COUNT(*) OVER () > 0`（HAVING 通道拒绝，001 保持）。夹具 `seed_expr_table`（:412）：t(id, v) 三行 (1,10)(2,20)(3,30)——S1/S2 翻转后期望值：v 全唯一 → 每行 COUNT = 1（S1 = [[1],[1],[1]]，S2 = [(1,1),(2,1),(3,1)]）。
  - HAVING 通道拒绝（`compile_aggregate_row_expr` aggregate.rs:147-157 与 :211 标量臂）服务聚合输出行上下文——S3/S26/S25 文案，001 不动（D5）。
  - 差分网 `tests/sql_differential_test.rs`：Q8 窗口排名组（:606）同构扩展 Q9；种子 orders.user_id 可 NULL（3%）、amount 恒非 NULL（:283-291）、users/coins 键列非 NULL——聚合窗口查询按 Q8 子集纪律注释样式（排序键非 NULL 或 IS NOT NULL 过滤、唯一列收尾消除 peer 组内自由度）。
  - 同规格一致性校验（`query.rs` 窗口分支首段，000 偏差 4 落地）：混合 PARTITION BY / ORDER BY 点名拒绝——001 的聚合/偏移调用同样受其约束，无需改动。
  - 预算：无新计费面——聚合窗口的输入物化/分区键/输出值口径与 000 相同（D10）；聚合实参在输入行上求值，不产生新驻留类别。
- Code and Critical Path: 数据流 = 分类循环（名单扩展）→ `WindowCall` 扩展（聚合实参 / LAG-LEAD 参数 / 帧形态校验结果）→ `build_expression` 在输入形状编译（聚合实参、LAG-LEAD value/default 与分区键同面）→ `WindowNode` per-function 参数承载（见 Implementation Guidance 接口决定）→ pipeline Window 臂构造 `WindowExecutor` → 执行器三族求值（排名 / 聚合帧 / 偏移）→ Projection 窗口行编译（窗口调用 → `base_width + reg_idx` 扩展列）。状态 = 每分区每函数一个 `AggregateState`（语句内生命周期）；LAG/LEAD 为分区内排序位置索引；错误路径 = 计划期 `ParseError`（非默认帧 / DISTINCT 聚合 OVER / 分隔符形态 / 非法 offset / 混合规格）与执行期 `QueryMemoryExceeded`（53200）；并发边界与 000 相同（语句内单执行器消费）。

**Implementation Guidance**

- 通道分派表（名单扩展后的关键取舍，接口语义已闭合）：
  - 聚合名带 OVER → 窗口注册（默认帧 + 显式 `RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW` 两形态，同语义）。
  - 聚合名带其余帧形态（`ROWS` 任意、`GROUPS` 任意、RANGE 带偏移边界、RANGE 尾 `UNBOUNDED FOLLOWING` 等）→ 计划期点名拒绝，文案须点名帧单位与「not supported」（42601；002 实装 ROWS 时按其 Task Definition 收窄）。
  - 排名/偏移名带任意帧 → 既有排名帧文案逐字节不变（D7：「a frame clause is not supported for the window function '<name>'; frames apply to aggregate window functions」）。
  - 聚合名 DISTINCT（`COUNT(DISTINCT v) OVER` 等）→ 计划期点名拒绝，文案须点名函数与 DISTINCT（42601）。
  - 窗口 GROUP_CONCAT 分隔符实参形态（`GROUP_CONCAT(c, sep) OVER`）→ 计划期点名拒绝（R2 清单为单参形态；分隔符形态不在需求面，诚实拒绝优于静默丢弃；差分子集排除）。
  - LAG/LEAD offset：非负整数字面量（`Expr::Value` 整数；sqlparser 负数落 UnaryOp Minus，一并拒绝）；越界值域（负数、浮点、字符串、非字面量表达式）→ 计划期点名拒绝，文案须点名函数与 offset（E9）；offset 缺省 = 1；0 合法 = 当前行。
- `WindowFuncSpec` 接口决定（design D1 增补，D5 序）：`WindowNode.functions` 由 `Vec<WindowFuncKind>` 改为 `Vec<WindowFuncSpec>`，`WindowFuncSpec { kind: WindowFuncKind, args: Vec<ExpressionRef>, offset: Option<u64>, default_expr: Option<ExpressionRef> }`；`WindowFuncKind` 保持无载荷 Copy 枚举，新增 `Count`、`CountStar`、`Sum`、`Avg`、`Min`、`Max`、`GroupConcat`、`Lag`、`Lead`。args 语义：CountStar 空、聚合名恰 1、LAG/LEAD 恰 1（value 表达式）；offset/default_expr 仅 LAG/LEAD 消费（default 缺省 NULL，在当前输入行上求值）。被否替代方案：枚举带载荷（破坏 Copy 与 EXPLAIN `name()` 简单性）；`WindowFuncKind` 原三分量名单继续由排名臂复用。
- EXPLAIN 函数渲染（D9 增补，确定性直出）：函数项 = 排名 `row_number()`；聚合 `count(*)` / `count(<arg-debug>)` / `sum(<arg-debug>)` 等（Debug 形态与分区键同源）；偏移 `lag(<expr-debug>, offset=<n>)`，default 在场时追加 `, default=<debug>`。渲染仍为节点字段直出、两次一致。
- 聚合帧求值（D3）：分区内按稳定排序单趟运行累加（每分区每函数一个 `AggregateState`，按 `update(&Value)` 逐行喂数），帧尾 = 当前 peer 组末行——同 peer 组各行共享同帧值（S4：`SUM(v) OVER (ORDER BY v)` → 10,30,90,90）；无 ORDER BY → 整分区一个帧（单趟累加后统一 finalize）。提交方式（peer 边界提交或两趟）非实质，以可观察结果为准。
- LAG/LEAD 求值：在分区内排序序列上按位置索引（空 order_keys 时该序列即输入序）；LAG 取 `pos - offset`、LEAD 取 `pos + offset`；越界 → `default_expr` 在当前输入行求值（缺省 `Value::Null`）；offset 0 → 当前行 value。
- 显示名：聚合窗口默认名 = 小写函数名（count/sum/avg/min/max/group_concat，COUNT(*) 同为 count），LAG/LEAD = lag/lead；别名覆盖与注册序号解析规则与 000 相同，不参与内部解析。
- `projection_has_window` 预扫描、基座条件、同规格校验、混排守卫、真子查询与 no-FROM 拒绝、EXPLAIN/pipeline 各臂均复用 000 通道，只随签名扩展适配，不改语义。

**Task Definitions**

### T7: 聚合窗口调用注册与默认帧求值

- Requirement/Scenario: R2（S3/S4/S5）；R7（DISTINCT 聚合 OVER / 分隔符形态拒绝面）。
- Depends on: None
- Targets: `src/parser/planner/window.rs`（`is_window_function_call` 名单、`extract_window_call` 聚合臂：实参解析 + 帧形态分派 + DISTINCT/分隔符拒绝、`WindowCall` 字段扩展）、`src/executor/plan.rs`（`WindowFuncSpec`/`WindowFuncKind` 扩展，见 Implementation Guidance 接口决定）、`src/executor/window.rs`（聚合帧求值臂）、`src/parser/planner/query.rs`（分类循环与窗口装配的 per-function 参数承载、`compile_window_row_expr` 判定次序交换）、`src/pipeline.rs` / `src/executor/plan_format.rs`（构造臂与渲染适配）。
- Current behavior: 聚合名带 OVER → 「OVER (window function) is not supported for aggregate function '{}'」42601（aggregate.rs:761）；表达式项内聚合 OVER 同文案；WindowExecutor 只支持排名三函数。
- Required behavior: 聚合名带 OVER 经窗口通道注册与求值——无 ORDER BY 整分区同值（S5：`COUNT(*) OVER (PARTITION BY g)` 每行 2，AVG/MIN/MAX/GROUP_CONCAT/COUNT(v) 同型）；有 ORDER BY 默认帧累计含 peer（S3：`SUM(v) OVER (ORDER BY id)` → 10,30,60,90；S4：`SUM(v) OVER (ORDER BY v)` → 10,30,90,90）；COUNT(*) 计全行、COUNT(c) 跳过 NULL、SUM/AVG/MIN/MAX 的 NULL 与空集语义与 `AggregateState` 一致、GROUP_CONCAT 单参形态按帧行序逗号拼接；表达式项内聚合 OVER 调用（`SUM(v) OVER (ORDER BY id) + 0`）解析为扩展列参与表达式求值；`COUNT(DISTINCT v) OVER ()` 与 `GROUP_CONCAT(v, '-') OVER ()` → 计划期点名拒绝（42601）。窗口调用与聚合防御的判定次序交换后，非窗口聚合表达式在表达式项内的既有拒绝通道不变。
- Preserve: S3/S26/S25/scalar 既有拒绝文案逐字节（`compile_aggregate_row_expr` :147-157/:211、`expression.rs:611`）；排名三函数行为、EXPLAIN 既有窗口断言与渲染确定性；混排守卫（窗口项 + 裸聚合项 → 「window functions cannot be combined…」）与同规格校验；D10 计费口径。
- Forbidden: 不实现 ROWS 帧求值（002）；不修改 `AggregateState` 自身与其余聚合执行器；不改差分白名单既有条目。
- First test: `tests/window_function_test.rs::aggregate_over_cumulative_default_frame`（RED：当前聚合 OVER 落 42601 拒绝——实现前实测观察；命令 `cargo test --test window_function_test -- --test-threads=1`）。
- GREEN condition: S3/S4/S5 场景断言 + 表达式项内聚合 OVER + DISTINCT/分隔符拒绝断言全部通过；排名既有用例保持绿。注意 T7 落地后 `aggregate_extension_test` S1/S2 段（断言拒绝）将转红——其为 T10 翻转的预期中间态，本任务 GREEN 以 T10 同批完成后统一运行为准（执行序 T7 → T10）。
- Verification: `cargo test --test window_function_test -- --test-threads=1`、`cargo test --test aggregate_extension_test -- --test-threads=1`（T10 翻转后）、`cargo test --lib -- --test-threads=1` 全绿。
- Stop when: peer 组帧值或 NULL 语义与 SQLite 出现需逐项裁定的分歧（差分或用例实测）——按 MS64 Split signals 停止回报。

### T8: 显式 RANGE 形态生效与其余帧形态文案定型

- Requirement/Scenario: R2（显式 RANGE 默认帧）；R7（E4 帧面 001 部分）。
- Depends on: T7
- Targets: `src/parser/planner/window.rs`（`extract_window_call` 聚合帧形态校验）。
- Current behavior: 聚合名带任意帧 → 既有聚合 OVER 拒绝文案（42601）；无帧形态区分。
- Required behavior: 聚合名带显式 `RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW` → 与默认帧同语义生效（同查询两种写法结果逐值相等）；聚合名带 `ROWS`/`GROUPS`/带偏移 RANGE/`RANGE … UNBOUNDED FOLLOWING` 尾形态 → 计划期点名拒绝（42601，文案点名帧单位与 not supported——002 实装 ROWS 后按其范围收窄）；排名/偏移名带任意帧 → 既有文案不变。
- Preserve: 排名帧文案逐字节；000 拒绝矩阵既有断言。
- Forbidden: 不实现 ROWS 求值；不为 GROUPS/带偏移 RANGE 实现任何语义。
- First test: `tests/window_function_test.rs::explicit_range_default_frame_equivalence`（RED 阶段与 T7 共享：聚合 OVER 当前 42601；实现前实测一次）。
- GREEN condition: 显式 RANGE = 默认帧等价断言 + 帧形态拒绝断言（聚合 × ROWS/GROUPS/偏移 RANGE/UNBOUNDED FOLLOWING、排名 × 帧保持既有文案）全绿。
- Verification: `cargo test --test window_function_test -- --test-threads=1` 全绿。
- Stop when: sqlparser 对某帧形态的 AST 表示与假设不符（如 end_bound 缺省形态落点）——记录实际形态并返回 Plan。

### T9: LAG/LEAD 偏移函数

- Requirement/Scenario: R3（S6）；R7（E9）。
- Depends on: T7
- Targets: `src/parser/planner/window.rs`（名单 LAG/LEAD、实参解析与 offset 校验）、`src/executor/window.rs`（偏移求值臂）、`src/executor/plan.rs`（`Lag`/`Lead` 变体接入 `WindowFuncSpec`）。
- Current behavior: `LAG/LEAD(…) OVER (…)` → `UnsupportedExpression("LAG"/"LEAD")` 0A000；不带 OVER 保持该通道。
- Required behavior: `LAG(expr[, offset[, default]])` / `LEAD` 同构生效——offset 非负整数字面量（缺省 1；0 = 当前行；负数/浮点/字符串/非字面量 → 计划期点名拒绝，文案点名函数与 offset）；default 缺省 NULL，在场时经 `build_expression` 在输入形状编译、越界行在当前输入行求值；无 ORDER BY 按输入行序取偏移；S6：`LAG(v, 1, 0) OVER (ORDER BY id)` → 0,10,20,30、`LEAD(v) OVER (ORDER BY id)` → 20,30,30,NULL（t 夹具四行形态见 000 Cycle 的 `seed_t`）；表达式项内 LAG/LEAD 可用（窗口行编译器扩展列引用既有通道）。
- Preserve: LAG/LEAD 不带 OVER → `UnsupportedExpression` 0A000 逐字节；标量注册表不动；排名与聚合窗口行为不变。
- Forbidden: 不实现 LAG/LEAD 的帧子句接受（排名/偏移带帧 → 既有文案）；不实现动态 offset 表达式。
- First test: `tests/window_function_test.rs::lag_lead_offset_and_default`（RED：当前 0A000——实现前实测观察）。
- GREEN condition: S6 两查询 + offset 0 形态 + 越界 default/缺省 NULL + E9 拒绝断言全绿。
- Verification: `cargo test --test window_function_test -- --test-threads=1` 全绿。
- Stop when: offset 字面量判定与 sqlparser AST 表示不符（如负数字面量的实际落点非 UnaryOp）——记录实际形态并返回 Plan。

### T10: MS61 拒绝面翻转（S1/S2 生效断言）

- Requirement/Scenario: R2（E12 翻转）；R7（S3/S26/S25 保持）。
- Depends on: T7
- Targets: `tests/aggregate_extension_test.rs::aggregate_over_is_named_rejected`（:964）。
- Current behavior: S1/S2/S3/S3 形态 2 四段全部断言 42601 拒绝（OVER + aggregate 关键词）。
- Required behavior: S1 段改写为生效断言（`SELECT COUNT(*) OVER (PARTITION BY v) FROM t` → [[1],[1],[1]]）；S2 段改写为生效断言（`SELECT id, COUNT(*) OVER (PARTITION BY v) FROM t` → [(1,1),(2,1),(3,1)]）；S3 与 S3 形态 2 两段拒绝断言保持原样（关键词 OVER + aggregate、S3 形态 2 的 42601）；测试函数可改名或拆分以如实表达（命名非实质，断言语义实质）。本任务与 T7 组成同一翻转对：T7 建立语义、本任务翻转断言，两者完成后 aggregate_extension_test 全绿。
- Preserve: S3 两段断言文本与 SQLSTATE 断言不动；`tests/aggregate_test.rs` S25/S26、`tests/scalar_function_test.rs` R1/S2 断言不动；`tests/e2e_test.rs` e12 既有翻转不动。
- Forbidden: 不改 `compile_aggregate_row_expr` / `extract_aggregate_func` 拒绝文案；不改 HAVING 通道行为。
- First test: 翻转断言本身（改前 RED：翻转段在拒绝通道下失败——与 T7 先行 RED 同一观察，实现前实测一次）。
- GREEN condition: 翻转后 `cargo test --test aggregate_extension_test -- --test-threads=1` 全绿；`--test aggregate_test`、`--test scalar_function_test` 复核绿。
- Verification: 上述三目标串行全绿。
- Stop when: 翻转后 S3 段出现文案变化（说明 HAVING 通道被触碰）——返回 Plan。

### T11: 差分网聚合窗口组

- Requirement/Scenario: R2/R3（S14 差分）；R8（差分通道等权延续）。
- Depends on: T7, T8, T9, T10
- Targets: `tests/sql_differential_test.rs`（新 Q9 常量 + 新 `#[tokio::test]`，按 Q8 同构）。
- Current behavior: 差分网无聚合/偏移窗口查询。
- Required behavior: 新增聚合窗口组（建议 Q9，6–8 查询）：累计 `SUM/COUNT/AVG(…) OVER (ORDER BY <唯一键>)`、整分区 `AVG/MIN/MAX(…) OVER (PARTITION BY …)`、peer 形态（amount 重复簇 + 唯一键收尾）、`LAG/LEAD` offset 与 default 两参形态、`GROUP_CONCAT` 定序形态（窗口 ORDER BY 以唯一列收尾，peer 组内拼接序自由度消除）。子集纪律（按文件头既有注释样式追加说明，白名单既有条目不动）：窗口 ORDER BY 键非 NULL（或 IS NOT NULL 过滤）；排除 DISTINCT 聚合 OVER 与 GROUP_CONCAT 分隔符形态（RTsql 计划期点名拒绝面）；排除排名/偏移带帧形态。
- Preserve: `KNOWN_DIVERGENCES` 既有条目与文件头子集边界不动（追加一行说明允许）；Q1–Q8 与等价变换组不改。
- Forbidden: 不为差分新增判定层；不放宽归一化比较。
- First test: 新 `#[tokio::test]` 聚合窗口组（RED：RTsql 侧 42601/0A000 → diff 失败——T7/T9 实现前实测一次）。
- GREEN condition: Q9 全查询 RTsql 与 SQLite 归一化行集相等；Q1–Q8 与等价变换组复核绿。
- Verification: `cargo test --test sql_differential_test -- --test-threads=1` 全绿。
- Stop when: 任何白名单外分歧（含 peer 帧值、GROUP_CONCAT 拼接序、NULL 聚合语义需逐项裁定）——按 MS64 Split signals 停止并回报。

**Invariants**

- 除 T10 点名的翻转（aggregate_extension_test S1/S2 两段）外，一切既有 SQL 面（错误文案、SQLSTATE、行结果、输出形状）逐字节不变；无窗口项查询与 000 排名窗口查询的既有行为零变化。
- S3/S26/S25/scalar 与 HAVING/聚合输出行 OVER 拒绝文案逐字节（D5 边界）。
- 每输入行恰一行窗口输出；行集基数不变；窗口结果值对同 peer 组聚合帧一致。
- 诊断只观察（M22）；六层依赖方向不破坏（M21）；测试全部串行（M19，`--test-threads=1`）。
- 不新增身份证明机制、判定层、专用 CLI 或审计器；验证走既有 `cargo test` 集合。

**Acceptance**

- B1（R2）：`aggregate_over_cumulative_default_frame`（S3/S4/S5）、`explicit_range_default_frame_equivalence`（显式 RANGE = 默认帧）、aggregate_extension_test S1/S2 翻转断言通过——聚合 OVER 默认帧与显式 RANGE 语义与 proposal 一致。
- B2（R3）：`lag_lead_offset_and_default`（S6 + offset 0 + 越界 default）通过。
- B3（R7-001）：新点名拒绝断言（聚合 × 非默认帧形态、DISTINCT 聚合 OVER、GROUP_CONCAT 分隔符、E9 offset 非法）全部通过；既有拒绝面（S3 两段、S25/S26、scalar、排名帧文案）跑绿复核。
- B4（S14/R2/R3 差分）：`q9_window_aggregates` 与既有组全绿。
- B5（回归）：`window_function_test`（000 用例 + 新用例）、`aggregate_extension_test`（翻转后）、`aggregate_test`、`scalar_function_test`、`e2e_test`、`query_memory_test`、`sql_differential_test` 全部串行通过；`cargo test --lib -- --test-threads=1` 绿。
- 映射：B1→R2/T7,T8,T10；B2→R3/T9；B3→R7/T8,T9；B4→R2,R3/T11；B5→回归面（对应 tasks.md Iteration 001 Verification boundary）。

**Verification**

- S3/S4/S5（聚合窗口）：`cargo test --test window_function_test -- --test-threads=1`——真实入口（`Database::execute_sql`），断言累计/peer/整分区值与行集。
- 显式 RANGE 等价：同查询两种写法结果逐值相等断言（同文件）。
- S6/E9（偏移）：同文件 `lag_lead_offset_and_default`。
- E12（翻转）：`cargo test --test aggregate_extension_test -- --test-threads=1`（S1/S2 生效、S3 拒绝）。
- 既有守卫面复核：`--test aggregate_test`、`--test scalar_function_test`（S25/S26/R1/S2 断言不动跑绿）。
- 差分：`cargo test --test sql_differential_test -- --test-threads=1`（真实双引擎入口，归一化行集相等）。
- 翻转与预算回归面：`cargo test --test e2e_test -- --test-threads=1`、`--test query_memory_test`。
- 单元面：`cargo test --lib -- --test-threads=1`（执行器聚合帧/偏移单测，沿 000 的 `#[cfg(test)]` 形态）。
- 全部命令串行执行（M19）；验证失败保留当前任务，不执行下游任务。

**Gate 2 Readiness**

PASS——Step 5 审查 11 项全部通过（无 TBD；无未批准裁剪——GROUP_CONCAT 分隔符与 DISTINCT 聚合 OVER 为 R2 清单外的诚实点名拒绝、非裁剪；tasks/design/Cycle 一致；Current-State Evidence 来自 55f4b2a 当次代码阅读与 000 沿用基线；任务执行依据完整含接口决定；调用者/影响面/测试入口已定位；无无关范围；Iteration Plan 覆盖 T7–T16 不变、收尾分级仍在 003；Act 只读本 Cycle 与公共规则即可建立先行测试；非实质未知项仅存 Risks；验证走真实入口且无身份机制）。批准依据：goal 授权声明（Gate 1 已批；计划获批与 Gate 2 通过后的 ready 置位在授权内，批准不降低检查标准）；RTM R2/R3 行的 task 与 First Test 与本 Cycle 一致，无 Missing、无 Simplified。

**Risks and Notes**

- 同 peer 组的聚合帧值共享由差分唯一键纪律消解自由度；若 Q9 出现白名单外分歧（peer 帧值、拼接序、NULL 语义）→ Split signals 停止回报，不逐项裁定。
- `AggregateFunc` 占位列名构造（窗口复用 `AggregateState`）不进入任何输出列名——窗口结果列名走显示名通道，与 `result_column_name` 无交集；若实现中发现交集，按 T7 Stop when 返回 Plan。
- LAG/LEAD 的 default 表达式若引用窗口扩展列（嵌套窗口）→ 由既有嵌套检测（`contains_window_call` 对 LAG/LEAD 实参下探）计划期点名拒绝，无需新臂。
- `WindowFuncSpec` 扩展为加性接口变更；EXPLAIN 渲染格式变化只影响新增函数项，000 排名项渲染保持 `row_number()` 形态不变（既有断言锁定）。

## Act Response

- Status: reported

### 实际改动

产品代码（分支 `changes/2026-12-04-ms64-window-functions`，基点 ce07c3f）：

- `src/executor/plan.rs`：`WindowFuncKind` 加性扩展 9 变体（`CountStar`/`Count`/`Sum`/`Avg`/`Min`/`Max`/`GroupConcat`/`Lag`/`Lead`，保持无载荷 Copy 枚举）；`name()` 增补小写名（COUNT(*) 与 COUNT(col) 同名 `count`）；新增 `WindowFuncSpec { kind, args: Vec<ExpressionRef>, offset: Option<u64>, default_expr: Option<ExpressionRef> }`（接口决定：args = 聚合实参 / LAG-LEAD value——CountStar 空、其余恰 1，输入形状编译；offset/default 仅偏移族消费，default 缺省 NULL、越界在当前输入行求值）；`WindowNode.functions` 类型 `Vec<WindowFuncKind>` → `Vec<WindowFuncSpec>`。
- `src/executor/mod.rs`：导出 `WindowFuncSpec`。
- `src/parser/planner/window.rs`：
  - `is_window_function_call` 名单 = 排名三函数 ∪ 聚合六名 ∪ {LAG, LEAD}（名单扩展点，Investigation Facts 首条）；名单外 OVER 名通道不变。
  - `WindowCall` 增补 `args` / `offset` / `default_expr` 字段（AST 形态，窗口分支编译）。
  - `extract_window_call` 按函数类分派（通道分派表）：排名臂 000 校验逐字节（无实参文案、命名窗口、帧文案、嵌套、NULLS）；聚合臂——DISTINCT 量化词点名拒绝（"DISTINCT is not supported for aggregate window function '<name>'"）、GROUP_CONCAT 分隔符形态点名拒绝、实参恰 1（COUNT(*) 通配 → CountStar）、帧形态接受「无帧」与显式 `RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW`（同语义默认帧），其余（ROWS/GROUPS 任意、带偏移 RANGE、`UNBOUNDED FOLLOWING` 尾、RANGE 简写）→ "frame clause <UNITS> is not supported for the window function '<name>'; only the default frame or RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW is supported"（42601）；偏移臂——实参 1..=3、offset 须非负整数字面量（`parse_window_offset`：负数/浮点/字符串/非字面量 → "window function '<name>' offset must be a non-negative integer literal"，42601）、帧 → 既有排名帧文案逐字节；嵌套检测下探扩展到函数实参与 default（共享既有嵌套文案）。
  - `compile_window_row_expr` Function 臂判定次序交换：窗口判定先于聚合防御——聚合名 OVER 调用解析为扩展列引用，非窗口聚合维持既有防御文案逐字节（T7 修改点）。
- `src/parser/planner/aggregate.rs`：`register_aggregate_calls` 顶部对 `is_window_function_call` 的调用早退（不再注册为聚合；表达式项臂既有的 `register_window_calls` 承接注册）。HAVING / 聚合输出行上的聚合 OVER 由 `compile_aggregate_row_expr` 既有文案点名拒绝（:147-157/:211 逐字节不动，D5 防御通道保留）。
- `src/parser/planner/query.rs`：窗口装配分支在同一 saved-`join_column_layout` 编译闭包内把函数实参与 default 编译为 `Vec<WindowFuncSpec>`（分区/排序键同面）；`WindowNode.functions = func_specs`。
- `src/executor/window.rs`：`WindowExecutor.functions` → `Vec<WindowFuncSpec>`；三族求值——排名族 000 语义逐字节；聚合族每分区每函数一个 `AggregateState`（`window_aggregate_func` 占位列名构造，列名不进输出——显示名走 `kind.name()` 通道）按稳定序单趟累加、peer 组边界提交帧值（无 ORDER BY 整分区一帧；有 ORDER BY 帧尾 = 组末行，组内共享帧值；COUNT(*) 无实参不消费行值；NULL/空集语义沿 `AggregateState`）；偏移族在分区内排序序列按位置索引（无 ORDER BY = 输入行序；LAG `pos-offset`、LEAD `pos+offset`，`checked_sub/checked_add` + 越界 default 在当前输入行求值、缺省 NULL、offset 0 = 当前行）。预算三段计费口径不变（D10，无新驻留类别）。单测 5 项适配 `spec()` 形态 + 新增 3 项（peer 组帧值共享、无 ORDER BY 整分区帧 + NULL 跳过/全 NULL 帧、LAG/LEAD 位置索引与 default）。
- `src/executor/plan_format.rs`：`window_function_text` 按函数项直出——排名 `row_number()` 形态逐字节不变（000 断言锁定）；聚合 `count(*)` / `name(<实参 Debug>)`；偏移 `lag(<value Debug>, offset=<n>)` + default 在场追加 `, default=<Debug>`。
- `src/pipeline.rs`：零改动（Window 臂按字段名解构，类型随 `WindowFuncSpec` 流转）。
- 测试：
  - `tests/window_function_test.rs`：新增 `aggregate_over_cumulative_default_frame`（T7 先行测试：S3 累计 10,30,60,90 / S4 peer 共享 10,30,90,90 / S5 整分区、全聚合族整分区帧、NULL 跳过与全 NULL 帧 NULL 语义、表达式项内聚合 OVER、EXPLAIN `sum(` 直出、DISTINCT 聚合 OVER 与 GROUP_CONCAT 分隔符拒绝）+ `explicit_range_default_frame_equivalence`（T8 先行测试：显式 RANGE = 默认帧逐值相等 + ROWS/GROUPS/偏移 RANGE/FOLLOWING 尾/简写 ROWS 帧形态拒绝 + 排名帧文案保持）+ `lag_lead_offset_and_default`（T9 先行测试：S6 两查询、offset 0、越界 default 负数字面量、LEAD default 99、无 ORDER BY 输入行序、表达式项、EXPLAIN `offset=`/`default=`、E9 五形态、arity 三形态、no-OVER 0A000 逐字节、偏移帧文案）+ 夹具 `seed_agg_t`（四行 v=10,20,30,30）。
  - `tests/aggregate_extension_test.rs`：T10 翻转——原 `aggregate_over_is_named_rejected` 拆为 `aggregate_over_window_is_effective`（S1 → [[1],[1],[1]]、S2 → [(1,1),(2,1),(3,1)] 生效断言）与 `aggregate_over_in_having_is_named_rejected`（S3 两段拒绝断言文本与 SQLSTATE 逐字节保持）；节注释更新翻转说明。
  - `tests/sql_differential_test.rs`：新增 Q9 聚合/偏移窗口组（8 查询：累计 SUM/AVG/COUNT、amount 重复簇 peer 形态（唯一键收尾）、整分区 AVG/MIN/MAX（IS NOT NULL 过滤）、LAG/LEAD offset+default 两参、GROUP_CONCAT 定序拼接、派生表包裹）+ `q9_window_aggregates` + 子集纪律追加说明；`KNOWN_DIVERGENCES` 与 Q1–Q8 不动。

### 与计划的偏差

1. **夹具形态**（Plan 引用失准，非实质）：T7/T9 引用「000 Cycle 的 `seed_t` 四行形态」——实际 000 `seed_t` 为五行 (id,g,v)。新增专用夹具 `seed_agg_t`（四行 v 按 id 序 = 10,20,30,30），S3/S4/S6 期望值与 proposal 场景数值逐值吻合。
2. **路由机制**（Investigation Facts 处方「表达式项分支先判 `contains_window_call`」的等价替代，非实质）：改为 `register_aggregate_calls` 对窗口调用早退。可观察结果与处方一致（聚合名 OVER 调用脱离 `extract_aggregate_func` :761 通道、由同分支既有的 `register_window_calls` 注册），且额外保住混排守卫文案逐字节——窗口+裸聚合表达式项（`ROW_NUMBER() OVER () + COUNT(*)` 形态）继续命中 "window functions cannot be combined…"，窗口先行分支会把该面移到窗口行防御文案（另一条 42601）。取保面方案（Scope Control 方案优先序：同为可满足时的最小行为面变化）。
3. **000 E5 回归锁换面**（计划翻转清单只点名 aggregate_extension S1/S2，非阻塞）：window_function_test 拒绝矩阵的 `SUM(v) OVER (ORDER BY id)` 锁随 T7 必然翻转——按 000 先例（e2e ROW_NUMBER 面换 NTILE）换成同文案仍拒形态 `SELECT SUM(v) FROM t ORDER BY SUM(v) OVER ()`（ORDER BY 聚合预扫描早退窗口调用后，聚合行编译器 OutputRow 通道以同文案同 SQLSTATE 点名）。首版锁形态 `SELECT id, SUM(v) FROM t ORDER BY …` 被 GROUP BY 校验先行拦截（未达 OVER 面），Gate 3 自检发现后修正。
4. **RANGE 简写形态点名拒绝**（范围外形态处置选择，非实质）：`RANGE UNBOUNDED PRECEDING`（end_bound None 简写，语义与接受形态相同）与 start=CURRENT ROW 形态不接收——T8 只点名显式 BETWEEN 形态；拒绝为计划期点名（42601 帧文案）非静默，差分子集不含简写。002 实装帧时按其范围收窄。
5. **名单扩展的通道迁移连带面**（Investigation Facts「自动脱离既有通道」的连带，全部仍为点名拒绝、无静默面）：no-FROM 上下文聚合 OVER 现命中 no-FROM 窗口守卫（"Window function SUM is not supported without FROM"，42601）；真子查询上下文聚合 OVER 现命中子查询窗口守卫；grep 复核无既有测试锁定上述两处旧文案。
6. **单测期望修正**（Gate 3 自检）：聚合帧单测首版期望用逐行 COUNT（1,2,3,4）——RANGE peer 语义帧尾 = 组末行，正确值为 1,3,3,4（与 SQLite 一致）；修正期望，实现无误。

### 自检发现

- Gate 3（T7–T11 逐任务）：T7 全聚合族 NULL/空集语义（COUNT(*) 计全行、COUNT(v) 跳过 NULL、全 NULL 帧 SUM/AVG/MIN/MAX/GROUP_CONCAT → NULL、GROUP_CONCAT 单参逗号拼接）实跑断言；表达式项内聚合 OVER 与偏移调用扩展列引用绿。T8 显式 RANGE 与默认帧逐值相等 + 五类帧形态拒绝（帧单位点名 + not supported）+ 排名帧文案逐字节绿。T9 S6 两查询、offset 0 当前行、越界 default（负数字面量在当前输入行求值）、无 ORDER BY 输入行序、E9 五形态与 arity 三形态、no-OVER 0A000 逐字节、偏移帧文案绿。T10 S1/S2 生效断言 + S3 两段保持 + aggregate_test/scalar_function_test 复核绿。T11 Q9 八查询与 SQLite 归一化行集逐值相等——零白名单外分歧，Split signals 未触发（peer 帧值 / GROUP_CONCAT 拼接序 / NULL 聚合语义均一致）。
- `cargo build` 无本改动引入警告；rustfmt：本 Cycle 新增代码漂移清零（`executor/window.rs` 整文件 rustfmt——000 版本无存量漂移；`plan_format.rs`/`planner/window.rs` 新增段手工收口）；存量漂移（`planner/query.rs:2551`、`executor/mod.rs:114` 等，先于本 Cycle）未触碰。
- 既有守卫面复核：S3 两段、S25/S26、scalar R1/S2、混排守卫、同规格校验、000 拒绝矩阵 17 用例全部保持绿（invariants 逐项）。
- 遗留 Minor 问题：无新增（偏差 4/5 为范围外形态的诚实点名拒绝，与 000 拒绝矩阵同性质）。
- 未解决问题：无。范围外实质缺陷：无（差分网与定向用例未发现白名单外分歧）。

### 验证

全部串行（`--test-threads=1`），完成声明基于最终代码状态实跑。本 Cycle 执行中途经历一次平台中断（非工作错误）；恢复后对中断前已绿的受影响目标全量重跑（fmt 收口改动覆盖了前轮结论所涉代码），下表 GREEN 列为恢复后最终一轮实测。

- 先行测试 RED 基准（实现前实测，实现写入工作区之前）：
  - `cargo test --test window_function_test aggregate_over_cumulative_default_frame -- --test-threads=1` → 失败：42601 "OVER (window function) is not supported for aggregate function 'SUM'"（T7）。
  - `cargo test --test window_function_test explicit_range_default_frame_equivalence -- --test-threads=1` → 失败（同 42601 面，T8 与 T7 共享 RED）。
  - `cargo test --test window_function_test lag_lead_offset_and_default -- --test-threads=1` → 失败：Expected QueryResult got Error（0A000 面，T9）。
  - `cargo test --test aggregate_extension_test aggregate_over -- --test-threads=1` → `aggregate_over_window_is_effective` 失败（S1 落拒绝面）+ `aggregate_over_in_having_is_named_rejected` 通过（保持锁，T10）。
  - `cargo test --test sql_differential_test q9_window_aggregates -- --test-threads=1` → 失败：[Q9-01] RTsql 42601 → diff panic（T11）。
  - E5 换面锁 `out_of_scope_window_forms_are_named_rejected`（含新形态 `SELECT SUM(v) FROM t ORDER BY SUM(v) OVER ()`）实现前即通过（回归锁换面，改前改后双绿）。
- GREEN（最终代码状态，恢复后全量实跑）：
  - `cargo test --test window_function_test -- --test-threads=1` → **17 passed / 0 failed**（000 14 + 新 3）。
  - `cargo test --test aggregate_extension_test -- --test-threads=1` → **41 passed / 0 failed**（翻转后）。
  - `cargo test --test aggregate_test -- --test-threads=1` → **21 passed / 0 failed**；`cargo test --test scalar_function_test -- --test-threads=1` → **32 passed / 0 failed**（S25/S26/R1/S2 保持）。
  - `cargo test --test sql_differential_test -- --test-threads=1` → **12 passed / 0 failed**（Q1–Q9 + 白名单自检 + 等价变换组 + 固定期望；Q9 与 SQLite 逐值相等）。
  - `cargo test --test e2e_test -- --test-threads=1` → **27 passed / 0 failed**；`cargo test --test query_memory_test -- --test-threads=1` → **13 passed / 0 failed**。
  - `cargo test --lib -- --test-threads=1` → **599 passed / 0 failed / 1 ignored**（含 `executor::window` 8 单测）。
- Acceptance 映射：B1 = window_function_test 新 2 测试 + 翻转断言（S3/S4/S5、显式 RANGE 等价、S1/S2 生效）；B2 = lag_lead_offset_and_default；B3 = 各拒绝断言 + 既有守卫面跑绿；B4 = q9_window_aggregates + 既有组全绿；B5 = 上列八目标全绿。
- Persisted Evidence：Mode none（按默认省略，未创建 evidence 目录）。
- Experience Candidates：None。
- Issue 候选：None（RANGE 简写不接收为范围外形态的点名拒绝选择、非缺陷；差分网无白名单外分歧）。

## Plan Review

- Review Result: accepted

**Findings**

独立检查范围：diff `ce07c3f..661d1cc` 全量阅读（11 文件，1216 insertions / 89 deletions；`git merge-base` 确认 ce07c3f 为基点，边界正确）；声明涉及的关键代码当次阅读核验——`AggregateState::update/finalize`（CountStar 无条件计数、其余跳 NULL、空集语义）、`query.rs` 分类循环两臂与 :1936 混排守卫、`compile_window_row_expr` 判定次序交换、`aggregate_extension_test` S3 两段后像逐字比对、`window_function_text` 与帧分派实现。核对结果：Act Response「实际改动」10 项与 diff 内容逐项吻合，无未声明改动、无声明未落地；新测试期望值独立重算（S3 10,30,60,90 / S4 10,30,90,90 / S5 每分区 2 / S6 偏移序列 / NULL 跳过与全 NULL 帧空集语义 / LAG-LEAD checked 算术与当前行 default）全部与断言一致；`register_aggregate_calls` 早退后聚合 OVER 调用脱离 `extract_aggregate_func` :761 通道、由表达式项臂既有 `register_window_calls` 承接注册的声明与代码路径一致。

配额中断恢复核验（派发指令点名的定向审计疑点）：`git status` 工作树无未提交改动（0 项）；`ce07c3f..661d1cc` 为单 commit，覆盖全部 11 个声明文件，HEAD 即 Act 声明的最终被测代码状态，无代码残留在声明状态之外——「结论产生后代码变化」疑点排除。Act 的 GREEN 结论（恢复后对最终代码状态全量串行重跑，8 目标）按未失效沿用：window_function_test 17、aggregate_extension_test 41、aggregate_test 21、scalar_function_test 32、sql_differential_test 12、e2e_test 27、query_memory_test 13、lib 599/1 ignored。

计数对账（独立 grep 核验）：window_function_test 17 = 14+3（新 3 测试）；aggregate_extension_test 41 = 40 `#[tokio::test]` + 1 `#[test]`（翻转拆分 1 → 2）；sql_differential_test 12 = 11+1（同构成分）；aggregate_test 21、scalar_function_test 32 与文件内测试数逐一相等——声明计数与代码清单一致，无文案计数漂移。

偏差分类（Act Response › 与计划的偏差 6 项，全部非阻塞）：

| # | 偏差 | 分类 | 定级 |
|---|---|---|---|
| 1 | 夹具 `seed_agg_t`（Plan 引用「000 `seed_t` 四行」失准，实为五行） | Plan 遗漏 | 非阻塞 Minor（期望值与 proposal S3–S6 逐值吻合） |
| 2 | 路由改为 `register_aggregate_calls` 窗口调用早退（处方：表达式项臂先判 `contains_window_call`） | Act 偏离（等价控制流替代） | 非阻塞 Minor（可观察结果与处方一致，且额外保住混排守卫文案逐字节——:1936 当次阅读证实；取保面属最小行为面变化） |
| 3 | 000 E5 回归锁换面（`SELECT SUM(v) FROM t ORDER BY SUM(v) OVER ()`，同文案同 SQLSTATE 经聚合行编译器通道） | Plan 遗漏（翻转清单未点名该锁；随 T7 名单扩展必然翻转） | 非阻塞 Minor（换面后仍为同面点名拒绝锁；首版形态缺陷由 Gate 3 自检修复） |
| 4 | RANGE 简写（end_bound None）与 start=CURRENT ROW 形态点名拒绝 | Plan 遗漏 + Act 处置选择（T8 只点名显式 BETWEEN；范围外形态诚实拒绝非静默） | 非阻塞 Minor |
| 5 | no-FROM / 真子查询上下文聚合 OVER 文案随名单扩展迁移至窗口守卫 | 现状变化的连带（Investigation Facts 已预告名单扩展自动脱离既有通道） | 非阻塞 Minor（仍为计划期点名拒绝；grep 复核无既有测试锁定旧文案） |
| 6 | 聚合帧单测期望首版错误（逐行 1,2,3,4 → peer 帧正确值 1,3,3,4） | Act 自检修正（Gate 3 内），非计划偏差 | 非阻塞（修正后值与 SQLite peer 语义一致） |

Review 自查新增 Minor finding：RANGE 简写拒绝路径当前无测试断言锁定（:856 只锁 ROWS 简写）——Iteration 002 的 E4 断言清单已纳入该面，本 Cycle 不要求修复，不阻塞 Acceptance。

**Evidence**

- `git diff --stat ce07c3f..661d1cc`：11 files changed, 1216 insertions(+), 89 deletions(-)，与声明一致。
- `git status --short`：空；`git log ce07c3f..661d1cc --oneline`：单 commit 661d1cc。
- 代码锚点核验：`src/executor/aggregate.rs`（AggregateState update/finalize）、`src/parser/planner/query.rs:1826-1936`（分类循环、混排守卫）、`src/parser/planner/window.rs`（帧分派、offset 解析、判定次序交换）、`src/executor/window.rs:150-252`（三族求值）、`src/executor/plan_format.rs:476`（渲染）、`tests/aggregate_extension_test.rs:1008-1040`（S3 两段后像）。
- 验证结论沿用来源：Act Response › 验证（恢复后最终代码状态全量串行实测）；本 Review 未重跑（无矛盾、无可疑输出、被覆盖代码在结论产生后未变化）。
- 既有守卫面保持核验：S3 两段、S25/S26、scalar R1/S2 断言文本在 diff 中为零改动；排名/偏移帧文案字符串逐字节未变。

**Follow-up Decision**

accepted——B1–B5 全部满足：B1（S3/S4/S5、显式 RANGE 等价、S1/S2 翻转）、B2（S6 + offset 0 + 越界 default）、B3（新拒绝面 + 既有守卫面跑绿）、B4（Q9 八查询与 SQLite 逐值相等、零白名单外分歧）、B5（八目标串行全绿 + lib）。无 Acceptance gap；偏差 6 项全部分类非阻塞，均不要求当前 Cycle 修复；范围外无实质缺陷，Issue 候选 None。Iteration Plan 不变。按 Review 结果展开 Iteration 002（goal 授权）。

**Next Cycle**

None

**Next Iteration**

`iterations/002-rows-frame/000-initial.md`（已展开，Gate 2 PASS，Status: ready——goal 授权）
