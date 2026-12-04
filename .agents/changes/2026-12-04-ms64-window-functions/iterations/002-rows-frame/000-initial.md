# Iteration 002 / Cycle 000-initial: ROWS 显式帧

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T12, T13, T14
- Inherited scope: MS64 Scope 全部（`.agents/docs/milestones/MS64-window-functions.md`）；Iteration 000/001 全部产物为既有基座（窗口名单判定/提取/窗口行编译器、WindowNode + WindowExecutor 排名/聚合/偏移三族求值、装配分支与同规格校验、EXPLAIN 与 pipeline 各臂、混排守卫、000 拒绝矩阵、001 帧形态分派与文案、差分 Q8/Q9、`seed_agg_t` 四行夹具）。本 Iteration 在该基座上对聚合窗口放开 `ROWS` 显式帧。
- Excluded scope: `GROUPS` 帧与带偏移 `RANGE` 帧（点名拒绝定型，R7 与 Non-goals，本 Cycle 不实现任何语义）；RANGE 简写（`RANGE UNBOUNDED PRECEDING`——001 起点名拒绝，本 Cycle 维持，裁定记录见 Risks and Notes）；排名/偏移函数带任意帧子句（D7 点名拒绝，既有文案不动）；顶层 ORDER BY `NULLS FIRST/LAST` 点名拒绝（003）；收尾验证（003）；产品级全局文档。

**Objective**

聚合窗口函数（COUNT(*)/COUNT(c)/SUM/AVG/MIN/MAX/GROUP_CONCAT）带显式 `ROWS BETWEEN <start> AND <end>`（含 `ROWS <start>` 单边界缺省 AND 简写）按帧逐行求值生效——滑窗与累计两形态，空帧走空集语义；帧参数非法形态（越序边界、结构非法边界、非负整数字面量之外的 `<n>`）与 GROUPS/带偏移 RANGE 点名拒绝文案定型（E4/E10）；排名/偏移带帧拒绝保持；EXPLAIN 显式帧直出（R5）；差分网 ROWS 帧组通过（零白名单外分歧）。

**Investigation Facts**

- Starting point: 分支 `changes/2026-12-04-ms64-window-functions`，HEAD 661d1cc；Iteration 001 已完成——最终 Act Response 的实际改动、验证结论与 accepted Review 见 `../001-aggregate-over-offset/000-initial.md`（Review 独立阅读全量 diff 后沿用其 GREEN 结论），以下只列本 Iteration 新涉及的增量事实。既有验证基线（沿用，661d1cc 最终代码状态全量串行实测）：window_function_test 17、aggregate_extension_test 41、aggregate_test 21、scalar_function_test 32、sql_differential_test 12（Q1–Q9）、e2e_test 27、query_memory_test 13、lib 599 passed / 1 ignored。
- Current-State Evidence（行号按 661d1cc，均为 001 Review 当次代码阅读）:
  - 帧校验现状（本 Iteration 扩展点）：`src/parser/planner/window.rs:237-269`——`extract_window_call` 聚合帧分派：`default_frame_form` = `Range` + `Preceding(None)` + `Some(CurrentRow)`；`aggregate_accepts` = 聚合名且 default_frame_form；不满足时排名/偏移名 → 既有排名帧文案逐字节（"a frame clause is not supported for the window function '{name}'; frames apply to aggregate window functions"），聚合名 → 单位文案（"frame clause {units} is not supported for the window function '{name}'; only the default frame or RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW is supported"，42601）。帧数据校验后即丢弃：`WindowCall`（:28-47）无帧字段、`WindowFuncSpec`（src/executor/plan.rs:884-897）无帧字段——002 需把接受的帧形态存入两者。
  - sqlparser 0.44 AST：`WindowFrame { units: WindowFrameUnits::{Rows, Range, Groups}, start_bound: WindowFrameBound, end_bound: Option<WindowFrameBound> }`；`WindowFrameBound::{CurrentRow, Preceding(Option<Expr>), Following(Option<Expr>)}`——None = UNBOUNDED，Some(expr) = `<n>`；`ROWS <start>` 简写（无 AND）解析为 `end_bound: None`，标准缺省 = CURRENT ROW（001 已实测：ROWS 简写当前命中单位文案拒绝，`:856` 锁定）。
  - 非负整数字面量解析先例：`src/parser/planner/window.rs:314-327` `parse_window_offset`——`Expr::Value` → `value_from_sqlparser` → `Value::Int(n) if n >= 0`；负数字面量落 `UnaryOp` Minus 不入此臂、浮点/字符串/非字面量表达式 reject；帧边界 `<n>` 解析复用同一模式（E10 文案点名函数与 frame bound）。
  - 聚合帧求值现状：`src/executor/window.rs:170-226`——聚合族每分区每函数一个 `AggregateState`（`window_aggregate_func` :274 占位列名构造），按稳定序 peer 组边界单趟累加提交；无 ORDER BY → 比较恒 Equal → 单 peer 组 = 整分区一帧。002 在此旁新增 ROWS 分支：逐行按位置算术取帧行区间、帧行集上重建 `AggregateState`（design D3 O(n·k)；默认帧路径不动）。排名族（:150-168）与偏移族（:228-252）与帧无关——002 不触碰。
  - EXPLAIN 函数项渲染：`src/executor/plan_format.rs:476-497` `window_function_text`——排名 `name()`、聚合 `name(<arg Debug>)`（COUNT(*) 为 `count(*)`）、偏移 `name(<value Debug>, offset=<n>)` + default 追加。002 追加显式帧后缀（R5/D9）；既有 contains 断言（`sum(`、`offset=`、`default=`、`row_number()`）与后缀追加兼容。
  - 装配：`src/parser/planner/query.rs:3041-3086` func_specs 编译闭包（saved `join_column_layout`，实参与 default 同面编译）；:3195 `WindowNode.functions = func_specs`。帧字段随 spec 流转，装配结构零改动。
  - 既有锁与必翻转面：`tests/window_function_test.rs:849-856` 两处 ROWS 拒绝断言（`reject_frame` "ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW" 与 "ROWS UNBOUNDED PRECEDING"）随 002 放开必然翻转——改写为生效断言（000→001 的 E5 换面先例同型，先例见 001 Act Response 偏差 3）；:857-868 GROUPS / 偏移 RANGE / RANGE UNBOUNDED FOLLOWING 尾拒绝保持；:466 排名×ROWS、:1063-1071 偏移×ROWS 拒绝锁保持（D7）；001 新增断言面（DISTINCT 聚合 OVER、GROUP_CONCAT 分隔符、E9、S1/S2 生效）与 002 无交集。
  - 差分网：`tests/sql_differential_test.rs` Q9（:629-654）同构扩展 Q10；orders 种子 id 1..=320 唯一、amount 恒非 NULL 且含重复簇（`100 * rng.gen_range(1..=10)`）、user_id 3% 可 NULL（:283-291）——ROWS 查询按既有子集纪律以唯一键 id 收尾排序，peer 自由度消除。
  - 预算：ROWS 逐行重建 `AggregateState` 为瞬态分配（帧行实参求值、累计、finalize 后即弃），无新驻留类别——D10 三段计费口径（输入物化 / 分区键 / 输出值）不变。
- Code and Critical Path: 数据流 = `extract_window_call` 聚合帧分派（接受矩阵扩 ROWS + 静态校验）→ `WindowCall.frame`（AST 帧形态承载）→ query.rs 编译闭包转 `WindowFuncSpec.frame` → `WindowExecutor` 聚合族按帧分派（缺省帧与显式 RANGE 默认帧 = 既有单趟路径；ROWS = 逐行重建路径）→ `window_function_text` 显式帧直出。状态 = ROWS 路径每行一个瞬态 `AggregateState`（语句内生命周期）；错误路径 = 计划期 `ParseError`（ROWS 越序 / 结构非法 / 非字面量 / GROUPS / 偏移 RANGE / RANGE 简写维持）与执行期 `QueryMemoryExceeded`（53200，口径不变）；并发边界与 000/001 相同（语句内单执行器消费）。

**Implementation Guidance**

- 帧承载（D3 增补）：`WindowFuncSpec` 增帧字段，语义三态——缺省（无帧子句，EXPLAIN 不显出）、显式 `RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW`（求值走缺省帧同路径，EXPLAIN 显出）、`ROWS { start, end }`（逐行重建求值，EXPLAIN 显出），边界含五形态语义 `UNBOUNDED PRECEDING / <n> PRECEDING / CURRENT ROW / <n> FOLLOWING / UNBOUNDED FOLLOWING`；`WindowCall` 同步承载 AST 帧形态。命名非实质。被否替代：不求值区分、帧校验后丢弃（滑窗查询会静默返回缺省帧值——静默错误结果，禁止）；执行层回读 sqlparser AST（执行层不接触 AST，违六层依赖方向）。
- ROWS 接受矩阵（聚合名）：start ∈ {UNBOUNDED PRECEDING, `<n>` PRECEDING, CURRENT ROW, `<n>` FOLLOWING}；end ∈ {`<n>` PRECEDING, CURRENT ROW, `<n>` FOLLOWING, UNBOUNDED FOLLOWING}；`ROWS <start>` 简写 end 缺省 CURRENT ROW。标准结构非法形态点名拒绝：end = UNBOUNDED PRECEDING、start = UNBOUNDED FOLLOWING。
- 静态边界校验（E10，计划期）：边界序 UNBOUNDED PRECEDING < `<n>` PRECEDING < CURRENT ROW < `<n>` FOLLOWING < UNBOUNDED FOLLOWING；同 PRECEDING 类内 start ≤ end 当且仅当 n_start ≥ n_end，同 FOLLOWING 类内当且仅当 n_start ≤ n_end；越序或结构非法 → `"window function '<name>' frame bounds are invalid or misordered"`（42601）。`<n>` 须非负整数字面量（复用 `parse_window_offset` 模式；0 合法 = 当前行；负数落 UnaryOp 一并拒绝；浮点/字符串/非字面量 → `"window function '<name>' frame bound must be a non-negative integer literal"`，42601）。
- 单位文案语义收窄（避免失真）：仍在矩阵外的形态（GROUPS 任意、带偏移 RANGE、RANGE UNBOUNDED FOLLOWING 尾、RANGE 简写）维持单位文案，文本更新为真实支持面——`"frame clause {units} is not supported for the window function '{name}'; only the default frame, RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW, or ROWS frame bounds is supported"`（42601）。001 拒绝断言（contains 单位 + contains "not supported"）仍绿；`window_function_test.rs:849-856` 两处 ROWS 断言翻转为生效断言。
- ROWS 求值算术（T13，先于实现闭合）：分区内稳定序位置 pos（usize）→ i64 符号算术：start_off = UNBOUNDED PRECEDING → 0；`<n>` PRECEDING → pos − n；CURRENT ROW → pos；`<n>` FOLLOWING → pos + n；end_off 同构（UNBOUNDED FOLLOWING → 分区末行索引）。帧 = [max(start_off, 0), min(end_off, 分区末行)]；start_off > end_off、end_off < 0 或 start_off > 分区末行 → 空帧 → 新建 `AggregateState` 直接 `finalize()`（Count/CountStar → 0，Sum/Avg/Min/Max/GroupConcat → NULL——空集语义）。空帧不得退化为单行帧（`2 PRECEDING AND 1 PRECEDING` 首行必须空帧，saturating 两端后再比较会错——须用符号算术）。大 n 超出分区长度自然钳到分区端。
- EXPLAIN 显式帧直出（R5/D9）：聚合项显式帧时实参后追加 `, ROWS BETWEEN <start> AND <end>` 或 `, RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW`；边界文本 `UNBOUNDED PRECEDING` / `<n> PRECEDING` / `CURRENT ROW` / `<n> FOLLOWING` / `UNBOUNDED FOLLOWING`；缺省帧（无子句）不追加（000/001 断言锁定面不变）；确定性直出、同计划两次渲染逐字节一致。
- 执行序：T12 → T13 为同一放开对——T12 落地解析/校验/承载期间 ROWS 接受不得先行生效（求值不存在 = 滑窗静默返回缺省帧错误结果，禁止）；两者完成后按 T13 GREEN 统一运行（001 的 T7→T10 先例）。先行 RED 在任何改动写入工作区之前实测。

**Task Definitions**

### T12: ROWS 帧解析与静态校验

- Requirement/Scenario: R4（S7）；R7（E4/E10-002 部分）；R5（帧承载前提）。
- Depends on: None
- Targets: `src/parser/planner/window.rs`（`extract_window_call` 聚合帧分派、`WindowCall` 帧字段、帧边界字面量解析与静态校验）、`src/executor/plan.rs`（`WindowFuncSpec` 帧字段）、`src/parser/planner/query.rs`（编译闭包帧字段流转）。
- Current behavior: 聚合名带任意 ROWS 形态 → 单位文案 42601 拒绝（`window_function_test.rs:849-856` 锁定）；帧形态校验后丢弃，调用与规格无帧承载。
- Required behavior: ROWS 全接受矩阵（含简写）解析并承载进 `WindowCall`/`WindowFuncSpec`；静态校验生效——越序（`ROWS BETWEEN 1 PRECEDING AND 2 PRECEDING` 等）、结构非法（end UNBOUNDED PRECEDING、start UNBOUNDED FOLLOWING）、`<n>` 非非负整数字面量（`'x'`、`1.5`、`-1`、列引用）各自计划期点名拒绝（两条新文案见 Implementation Guidance）；GROUPS/带偏移 RANGE/RANGE FOLLOWING 尾/RANGE 简写维持单位文案（更新后文本）。ROWS 接受的对外生效与 T13 求值同步放开（执行序见 Implementation Guidance——T12 单独落地期间对外维持拒绝面）。
- Preserve: 排名/偏移带帧既有文案逐字节（`:466`、`:1063` 锁）；缺省帧与显式 RANGE 默认帧行为不变；DISTINCT 聚合 OVER / GROUP_CONCAT 分隔符 / E9 offset 拒绝面不变；同规格校验与嵌套检测覆盖不变（帧不新增表达式下探面——帧边界只有字面量）。
- Forbidden: 不实现 GROUPS 或带偏移 RANGE 的任何语义；不修改 `AggregateState` 与默认帧求值路径；不动差分白名单既有条目。
- First test: `tests/window_function_test.rs::rows_frame_sliding_aggregate`（新测试；RED：当前 ROWS 落 42601 单位文案——实现前实测观察；命令 `cargo test --test window_function_test rows_frame_sliding_aggregate -- --test-threads=1`）。
- GREEN condition: 与 T13 合并判定（执行序 T12 → T13，GREEN 统一运行）——S7 各形态生效断言 + 简写生效 + E10 拒绝断言全绿；`:849-856` 两处翻转为生效断言绿；`:857-868` GROUPS/偏移 RANGE/FOLLOWING 尾既有拒绝绿。
- Verification: `cargo test --test window_function_test -- --test-threads=1` 全绿。
- Stop when: sqlparser 对某 ROWS 形态的 AST 落点与矩阵假设不符（如简写 end 非 None、`0 FOLLOWING` 解析异常）——记录实际形态并返回 Plan。

### T13: ROWS 帧求值与 EXPLAIN 帧直出

- Requirement/Scenario: R4（S7）；R5（EXPLAIN 显式帧直出）。
- Depends on: T12
- Targets: `src/executor/window.rs`（聚合族帧分派 + ROWS 逐行重建路径）、`src/executor/plan_format.rs`（`window_function_text` 帧后缀）、`tests/window_function_test.rs`（`:849-856` 翻转 + 空帧/边界/EXPLAIN 新断言）。
- Current behavior: WindowExecutor 聚合族只走缺省帧单趟 peer 提交路径（:170-226）；EXPLAIN 函数项无帧信息。
- Required behavior: spec 帧为 ROWS 时逐行在帧行集上重建 `AggregateState`（算术与空帧语义见 Implementation Guidance）——S7：`SUM(v) OVER (ORDER BY id ROWS BETWEEN 1 PRECEDING AND CURRENT ROW)` → 10,30,50,60；`ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING` 整分区同值；滑窗 COUNT/AVG 同型、GROUP_CONCAT 帧序拼接；空帧（`2 PRECEDING AND 1 PRECEDING` 首行、`n FOLLOWING` 越界）→ 空集语义；`0 PRECEDING` = 当前行；缺省帧与显式 RANGE 默认帧路径行为逐值不变；EXPLAIN 显式帧直出（格式见 Implementation Guidance）、缺省帧无后缀、两次渲染一致；`:849-856` 两处拒绝断言改写为生效断言（000 E5 换面先例）。
- Preserve: 缺省帧求值结果逐值不变（001 既有窗口用例复核绿）；排名族与偏移族求值不动；预算三段口径不变；000 EXPLAIN 断言（`row_number()` 等）不变。
- Forbidden: 不做滑动增量维护等求值策略替换（D3 重建方案已定）；不改偏移族求值；不触碰 HAVING/聚合输出行 OVER 拒绝通道。
- First test: 与 T12 共享 `rows_frame_sliding_aggregate`（RED 同一观察）+ 新增 `rows_frame_empty_and_edge_bounds`（空帧空集语义 / `0 PRECEDING` / FOLLOWING 越界；RED：实现前这些形态落 42601 拒绝面——实现前实测一次）。
- GREEN condition: S7 值断言 + 空帧/边界断言 + EXPLAIN 帧直出断言 + 翻转断言全绿；001 既有窗口用例（含 `explicit_range_default_frame_equivalence` 其余段）复核绿。
- Verification: `cargo test --test window_function_test -- --test-threads=1`、`cargo test --test aggregate_extension_test -- --test-threads=1`、`cargo test --test e2e_test -- --test-threads=1`、`cargo test --test query_memory_test -- --test-threads=1`、`cargo test --lib -- --test-threads=1` 全部串行全绿。
- Stop when: 重建路径结果与 SQLite 差分或定向用例出现需逐项裁定的帧边界值分歧——按 MS64 Split signals 停止回报。

### T14: 差分网 ROWS 帧组

- Requirement/Scenario: R4（S14 差分）；R8（差分通道等权延续）。
- Depends on: T12, T13
- Targets: `tests/sql_differential_test.rs`（新 Q10 常量 + 新 `#[tokio::test]`，按 Q8/Q9 同构）。
- Current behavior: 差分网无 ROWS 帧查询。
- Required behavior: 新增 ROWS 帧组（建议 Q10，6–8 查询）：滑窗 `SUM/COUNT/AVG`（`ROWS BETWEEN n PRECEDING AND CURRENT ROW`、`ROWS BETWEEN n PRECEDING AND n FOLLOWING`）、UNBOUNDED 两端（`ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING`）、单边界缺省 AND 形态（`ROWS 1 PRECEDING`、`ROWS UNBOUNDED PRECEDING`、`ROWS CURRENT ROW`）；子集纪律追加说明（按文件头既有注释样式，白名单既有条目不动）：窗口 ORDER BY 以唯一列 id 收尾（帧序确定）；排除 GROUPS 帧、带偏移 RANGE 帧、排名/偏移带帧（RTsql 计划期点名拒绝面）。
- Preserve: `KNOWN_DIVERGENCES` 既有条目与文件头子集边界不动（追加一行说明允许）；Q1–Q9 与等价变换组不改。
- Forbidden: 不为差分新增判定层；不放宽归一化比较。
- First test: 新 `#[tokio::test]` ROWS 帧组（RED：RTsql 侧 42601 → diff panic——T12/T13 实现前实测一次）。
- GREEN condition: Q10 全查询 RTsql 与 SQLite 归一化行集相等；Q1–Q9 与等价变换组复核绿。
- Verification: `cargo test --test sql_differential_test -- --test-threads=1` 全绿。
- Stop when: 任何白名单外分歧（帧边界值、空帧语义需逐项裁定）——按 MS64 Split signals 停止并回报。

**Invariants**

- 除 T13 点名的翻转（`window_function_test.rs:849-856` 两处 ROWS 拒绝断言改生效）与 T12 点名的单位文案语义收窄外，一切既有 SQL 面（错误文案、SQLSTATE、行结果、输出形状）逐字节不变；缺省帧查询与 000/001 既有窗口查询行为零变化。
- 排名/偏移带帧拒绝（D7）、HAVING/聚合输出行 OVER 拒绝（S3 两段/S26/S25/scalar）、混排守卫、同规格校验、嵌套/命名窗口/NULLS/QUALIFY/WINDOW 拒绝逐字节。
- 每输入行恰一行窗口输出；行集基数不变；ROWS 帧值只依赖帧区间行集（物理行），与 peer 组无交互。
- 诊断只观察（M22）；六层依赖方向不破坏（M21）；测试全部串行（M19，`--test-threads=1`）。
- 不新增身份证明机制、判定层、专用 CLI 或审计器；验证走既有 `cargo test` 集合。

**Acceptance**

- B1（R4/T12,T13）：`rows_frame_sliding_aggregate`——S7 滑窗 `ROWS BETWEEN 1 PRECEDING AND CURRENT ROW` → 10,30,50,60；`ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING` = 整分区同值；简写 `ROWS 1 PRECEDING` / `ROWS UNBOUNDED PRECEDING` / `ROWS CURRENT ROW` 生效；GROUP_CONCAT 帧形态生效。
- B2（R4/T13）：`rows_frame_empty_and_edge_bounds`——空帧空集语义（首行 `2 PRECEDING AND 1 PRECEDING` → SUM/AVG/MIN/MAX/GROUP_CONCAT NULL、COUNT 0）、`0 PRECEDING` = 当前行、FOLLOWING 越界空帧、大 n 钳制。
- B3（R7/T12）：E4/E10 拒绝——GROUPS 任意、偏移 RANGE、RANGE FOLLOWING 尾、RANGE 简写（单位文案更新后仍拒）、`ROWS BETWEEN 1 PRECEDING AND 2 PRECEDING` 越序、`ROWS BETWEEN 'x' PRECEDING AND …` 非字面量、end UNBOUNDED PRECEDING、start UNBOUNDED FOLLOWING 全部计划期点名拒绝（42601）；排名/偏移×帧既有锁保持。
- B4（R5/T13）：EXPLAIN 显式 ROWS/RANGE 帧直出（`ROWS BETWEEN` 在场、缺省帧无后缀）、两次渲染逐字节一致。
- B5（S14/T14）：`q10_rows_frames` 与既有组全绿，零白名单外分歧。
- B6（回归）：`window_function_test`（翻转后）、`aggregate_extension_test`、`aggregate_test`、`scalar_function_test`、`e2e_test`、`query_memory_test`、`sql_differential_test`、`cargo test --lib` 串行全绿。
- 映射：B1→R4/T12,T13（First Test `rows_frame_sliding_aggregate`，与 tasks.md RTM R4 行一致）；B2→R4/T13；B3→R7/T12；B4→R5/T13；B5→S14/T14；B6→回归面（对应 tasks.md Iteration 002 Verification boundary）。

**Verification**

- S7/E4/E10（ROWS 帧面）：`cargo test --test window_function_test -- --test-threads=1`——真实入口（`Database::execute_sql`），断言滑窗值、整分区同值、简写生效、空帧空集语义、拒绝面与 SQLSTATE。
- EXPLAIN 帧直出：同文件 EXPLAIN 断言（含帧文本在场/缺省帧无后缀、两次渲染一致）。
- 差分：`cargo test --test sql_differential_test -- --test-threads=1`（真实双引擎入口，归一化行集相等）。
- 001/000 既有面复核：`--test aggregate_extension_test`、`--test aggregate_test`、`--test scalar_function_test`、`--test e2e_test`、`--test query_memory_test`。
- 单元面：`cargo test --lib -- --test-threads=1`（executor::window 单测新增 ROWS 帧用例沿既有形态）。
- 全部命令串行执行（M19）；验证失败保留当前任务，不执行下游任务。

**Gate 2 Readiness**

PASS——Step 5 审查 11 项全部通过（无 TBD；无未批准裁剪——GROUPS/偏移 RANGE/RANGE 简写为 Non-goals 与 R7 点名拒绝面、非裁剪；tasks/design/Cycle 一致；Current-State Evidence 来自 661d1cc 当次代码阅读与 001 沿用基线；任务执行依据完整，接口、文案、求值算术、翻转面全部闭合；调用者/影响面/测试入口已定位；无无关范围；Iteration Plan 覆盖 T12–T16 不变、收尾分级仍在 003；Act 只读本 Cycle 与公共规则即可建立先行测试并执行；非实质未知项仅存 Risks；验证走真实入口且无身份机制）。批准依据：goal 授权声明（按 Review 结果展开 Iteration 002 时 Gate 1 与计划获批、ready 置位在授权内，批准不降低检查标准）；RTM R4/R5/R7 行的 task 与 First Test 与本 Cycle 一致，无 Missing、无 Simplified。

**Risks and Notes**

- RANGE 简写裁定记录：`RANGE UNBOUNDED PRECEDING`（end 缺省）与已接受的缺省帧同语义，001 起点名拒绝、002 维持不放开——需求只点名显式 BETWEEN 形态（R2/R4），放开无能力增量且超出 T12–T14 映射范围；拒绝为计划期点名非静默，差分子集不含简写。被否替代方案：按缺省帧别名接受（扩大本 Cycle 范围，无需求映射）。
- 空帧形态与 `<n>` FOLLOWING 起始形态、大 n 钳制不在差分子集——语义由定向用例断言（B2），差分不覆盖。
- ROWS 无 ORDER BY：帧沿稳定序（= 输入行序）物理行计算，SQLite 同语义；差分查询统一带唯一键 ORDER BY 消除自由度，无 ORDER BY 形态仅定向用例覆盖。
- peer 组对 ROWS 无意义（物理行偏移）；重复排序键下的位置确定性由既有稳定排序保证，差分子集以唯一键收尾。
- 001 单位文案在 002 收窄文本：`window_function_test.rs:857-868` 的 contains 断言（单位 + "not supported"）在新文本下仍绿，无需改动该三处断言；若 Act 实测发现措辞变化导致断言失败，属于执行依据失效，按 Stop when 返回 Plan。

## Act Response

- Status: reported

### 实际改动

产品代码（分支 `changes/2026-12-04-ms64-window-functions`，基点 225cc89）：

- `src/executor/plan.rs`：新增 `WindowFrameBoundSpec` 五变体枚举（`UnboundedPreceding`/`Preceding(u64)`/`CurrentRow`/`Following(u64)`/`UnboundedFollowing`）与 `WindowFrameSpec` 三态枚举（`Default`/`RangeDefault`/`Rows { start, end }`，design D3 增补）；`WindowFrameBoundSpec` 两个 `pub(crate)` 算术方法——`relative_offset()`（相对当前行符号偏移，计划期静态校验用；UNBOUNDED 两端饱和 i64::MIN/MAX）与 `offset_at(pos)`（执行期绝对偏移；Preceding 差值不溢出、Following `saturating_add`）；`WindowFuncSpec` 增补 `frame: WindowFrameSpec` 字段（Default 与 RangeDefault 同走缺省帧求值路径，Rows 逐行重建）。
- `src/executor/mod.rs`：导出 `WindowFrameBoundSpec`、`WindowFrameSpec`。
- `src/parser/planner/window.rs`：
  - `WindowCall` 增补 `frame: WindowFrameSpec` 字段（extract 期把 AST 帧形态解析为承载形态；去重键仍为 `source` 全调用 AST，相等语义不变）。
  - `extract_window_call` 帧分派重写（T12）：帧在场时先判排名/偏移名 → 既有排名帧文案逐字节（"a frame clause is not supported for the window function '{name}'; frames apply to aggregate window functions"）；聚合名三分派——default 形态（Range + UNBOUNDED PRECEDING + CURRENT ROW）→ `RangeDefault`，Rows 单位 → `parse_rows_frame`，其余（GROUPS 任意、带偏移 RANGE、FOLLOWING 尾、RANGE 简写）→ 单位文案语义收窄："frame clause {units} is not supported for the window function '{name}'; only the default frame, RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW, or ROWS frame bounds is supported"（42601）。
  - 新增三个解析函数（T12）：`parse_frame_bound_offset`（`<n>` 非负整数字面量，文案 "window function '{name}' frame bound must be a non-negative integer literal"；负数落 UnaryOp Minus 一并拒）→ `parse_frame_bound`（单边界 AST → 承载形态）→ `parse_rows_frame`（`ROWS <start>` 简写 end 缺省 CURRENT ROW；结构非法 end=UNBOUNDED PRECEDING / start=UNBOUNDED FOLLOWING 与越序边界 → "window function '{name}' frame bounds are invalid or misordered"，42601——越序判定用 `relative_offset()` 符号偏移一次比较，同 PRECEDING 类内 n_start ≥ n_end、同 FOLLOWING 类内 n_start ≤ n_end 由数值序自然覆盖）。
- `src/parser/planner/query.rs`：窗口编译闭包 `WindowFuncSpec` 构造增补 `frame: call.frame.clone()`（帧随 spec 流转，装配结构零改动）。
- `src/executor/window.rs`（T13）：聚合族按帧分派——既有 `agg_slots` 过滤追加 `!matches!(s.frame, WindowFrameSpec::Rows { .. })`（缺省帧与显式 RANGE 默认帧单趟 peer 提交路径逐字节不动）；新增 `rows_slots`（聚合族 × Rows 帧项）与逐行重建路径——分区内每行按 `start.offset_at(pos)` / `end.offset_at(pos)` 符号算术取帧区间 `[max(start_off,0), min(end_off,last)]`，帧空三条件（`start_off > end_off`、`end_off < 0`、`start_off > 末行`）→ 新建 `AggregateState` 直接 `finalize()`（空集语义：COUNT 0、其余 NULL，不退化为单行帧），非空帧在 `sorted[lo..=hi]` 帧行集上重建累计；大 n 经符号算术自然钳制。预算三段口径不变（瞬态分配，无新驻留类别）。单测 5 项适配 `frame` 字段 + 新增 `rows_frame_per_row_rebuild_with_empty_frame`（滑窗 SUM、空帧 COUNT(*) 0、显式 RANGE 默认帧同路径）。
- `src/executor/plan_format.rs`（T13）：`window_function_text` 重构为 base + 帧后缀两段——聚合项（含 CountStar）显式帧追加 `window_frame_suffix`（`, RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW` / `, ROWS BETWEEN <start> AND <end>`），缺省帧空后缀；`window_frame_bound_text` 五边界直出（`UNBOUNDED PRECEDING`/`<n> PRECEDING`/`CURRENT ROW`/`<n> FOLLOWING`/`UNBOUNDED FOLLOWING`）；排名/偏移项无帧（计划期拒绝面）。
- 测试：
  - `tests/window_function_test.rs`：新增 `rows_frame_sliding_aggregate`（T12/T13 共享 First test：S7 滑窗 SUM 10,30,50,60、滑窗 COUNT/AVG、UNBOUNDED 两端整分区同值、简写三形态 `ROWS 1 PRECEDING`/`ROWS UNBOUNDED PRECEDING`/`ROWS CURRENT ROW`、GROUP_CONCAT 帧序拼接、E10 七形态拒绝——越序/结构非法二文案点名、非字面量四形态、矩阵外四形态单位文案收窄文本锁定）+ `rows_frame_empty_and_edge_bounds`（T13 First test：空帧空集语义全聚合族、`0 PRECEDING` = 当前行、FOLLOWING 越界空帧、大 n 钳制、EXPLAIN ROWS/RANGE 帧直出、缺省帧无后缀、两次渲染逐字节一致）。
  - `explicit_range_default_frame_equivalence` 翻转（T13 点名换面）：原 `reject_frame` 两处 ROWS 调用（UP..CURRENT ROW 与 `ROWS UNBOUNDED PRECEDING` 简写）改写为生效断言（累计 10,30,60,90）；GROUPS/偏移 RANGE/FOLLOWING 尾既有拒绝保持；追加 RANGE 简写 `RANGE UNBOUNDED PRECEDING` 拒绝锁（001 Review 遗留 Minor 的 002 承载）。节注释同步。
  - `tests/sql_differential_test.rs`（T14）：新增 Q10 ROWS 帧组（8 查询：滑窗 SUM/COUNT/AVG 三形态、UNBOUNDED 两端、简写三形态、派生表包裹）+ `q10_rows_frames` + Q10 子集纪律追加说明（唯一键 id 收尾、排除 GROUPS/带偏移 RANGE/RANGE 简写/排名偏移带帧、空帧与大 n 不进子集）；`KNOWN_DIVERGENCES` 与 Q1–Q9、等价变换组不动。

### 与计划的偏差

1. **帧分派控制流等价替代**（非实质）：计划 Investigation Facts 处方为「`aggregate_accepts` = 聚合名且 default_frame_form；不满足时排名/偏移 → 排名帧文案，聚合 → 单位文案」的组合判定；实现改为帧在场先早退排名/偏移臂、聚合臂再三分派（default 形态 / Rows / 单位文案）。两条路径对每个（函数类 × 帧形态）组合产出同一文案与 SQLSTATE（排名/偏移帧文案逐字节、单位文案仅按 T12 点名收窄），可观察行为无差异。
2. **`WindowCall.frame` 承载解析形态而非原始 AST**（非实质）：处方「`WindowCall` 同步承载 AST 帧形态」——实现承载 extract 期解析并通过静态校验的 `WindowFrameSpec`（等价的帧形态承载；转换单次发生在 extract，编译闭包零 AST 依赖，执行层仍不接触 sqlparser AST，六层依赖方向不变）。
3. **越序校验实现**（非实质）：处方给出「同 PRECEDING/FOLLOWING 类内分段比较」规则；实现以 `relative_offset()` i64 符号偏移一次比较覆盖同一偏序（`<n>` ≤ i64::MAX 由字面量解析保证、UNBOUNDED 饱和，边界值精确），拒绝文案与覆盖形态一致。

### 自检发现

- Gate 3（T12→T13→T14 逐任务）：T12 接受矩阵全形态解析承载、E10 两文案逐字点名、矩阵外单位文案收窄文本、排名/偏移帧文案逐字节（`:466`/`:873`/`:1063` 既有锁绿）绿。T13 滑窗/累计/整分区/简写值断言、空帧空集语义（COUNT(*) 0、SUM/AVG/MIN/MAX/GROUP_CONCAT NULL，首行不退化为单行帧）、`0 PRECEDING`、FOLLOWING 越界、大 n 钳制、EXPLAIN 帧直出与缺省帧无后缀、两次渲染一致、`:849-856` 翻转断言绿；缺省帧求值路径零改动（001 既有窗口用例复核绿）。T14 Q10 八查询与 SQLite 归一化行集逐值相等——零白名单外分歧，Split signals 未触发（帧边界值、空帧语义均一致），Q1–Q9 与等价变换组复核绿。
- 测试编写自检修正一处（先于 RED 实测）：EXPLAIN 两次渲染一致性断言首版误写为 `assert_eq!(joined, joined)` 自比较恒真——RED 实测前改为两次真实渲染比对。
- `cargo build` 无本 Cycle 引入警告；rustfmt 本 Cycle 新增代码漂移清零（executor/window.rs、planner/window.rs、window_function_test.rs 新增段的 4 处漂移已收口，收口后全量重跑 8 目标，见验证）；存量漂移（`planner/query.rs:2551`、`executor/mod.rs:115`、`cli/key_cache.rs` 等，先于本 Cycle，001 Act Response 已点名）未触碰。
- 既有守卫面复核：S3 两段、S25/S26、scalar R1/S2、混排守卫、同规格校验、000/001 拒绝矩阵全部保持绿（invariants 逐项）；行集基数不变（每输入行恰一行输出，窗口用例与差分网复核）。
- 遗留 Minor 问题：无新增（RANGE 简写拒绝断言锁定已在本 Cycle 落地，001 Review 遗留项闭合）。
- 未解决问题：无。范围外实质缺陷：无（差分网与定向用例未发现白名单外分歧）。

### 验证

全部串行（`--test-threads=1`），完成声明基于最终代码状态实跑（fmt 收口为空白等价改动，覆盖了前轮结论所涉代码，故 8 目标在最终代码状态全量重跑，下表 GREEN 为最终一轮实测）。

- 执行序：T12 编辑先于 T13 编辑落地；两者完成前无任何编译/运行发生（先行 RED 在实现写入工作区之前实测），ROWS 对外接受与求值在首次编译时同时生效——「T12 单独落地期间 ROWS 接受不得先行生效」的禁令以无中间可观察状态满足。
- 先行测试 RED 基准（实现前实测）：
  - `cargo test --test window_function_test rows_frame_sliding_aggregate -- --test-threads=1` → 失败：42601 "frame clause ROWS is not supported for the window function 'SUM'; only the default frame or RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW is supported"（T12/T13）。
  - `cargo test --test window_function_test rows_frame_empty_and_edge_bounds -- --test-threads=1` → 失败：同 ROWS 42601 面（'COUNT' 点名，T13）。
  - `cargo test --test sql_differential_test q10_rows_frames -- --test-threads=1` → 失败：[Q10-01] RTsql 42601 → diff panic（T14）。
- GREEN（最终代码状态实跑）：
  - `cargo test --test window_function_test -- --test-threads=1` → **19 passed / 0 failed**（001 末 17 + 新 2，含翻转）。
  - `cargo test --test sql_differential_test -- --test-threads=1` → **13 passed / 0 failed**（Q1–Q10 + 白名单自检 + 等价变换组 + 固定期望；Q10 与 SQLite 逐值相等）。
  - `cargo test --test aggregate_extension_test -- --test-threads=1` → **41 passed / 0 failed**；`cargo test --test aggregate_test -- --test-threads=1` → **21 passed / 0 failed**；`cargo test --test scalar_function_test -- --test-threads=1` → **32 passed / 0 failed**（S25/S26/R1/S2 保持）。
  - `cargo test --test e2e_test -- --test-threads=1` → **27 passed / 0 failed**；`cargo test --test query_memory_test -- --test-threads=1` → **13 passed / 0 failed**。
  - `cargo test --lib -- --test-threads=1` → **600 passed / 0 failed / 1 ignored**（含 `executor::window` 9 单测，新增 1）。
- Acceptance 映射：B1 = `rows_frame_sliding_aggregate`（S7 滑窗、UNBOUNDED 两端、简写三形态、GROUP_CONCAT 帧拼接）；B2 = `rows_frame_empty_and_edge_bounds`（空帧空集、`0 PRECEDING`、FOLLOWING 越界、大 n 钳制）；B3 = `rows_frame_sliding_aggregate` E10 段 + `explicit_range_default_frame_equivalence` 矩阵外拒绝锁 + `:466`/`:1063` 排名偏移帧锁跑绿；B4 = `rows_frame_empty_and_edge_bounds` EXPLAIN 段；B5 = `q10_rows_frames` + 既有组全绿；B6 = 上列八目标全绿。计数与 tasks.md RTM R4/R5/R7 行 First Test 一致，无 Missing、无 Simplified。
- Persisted Evidence：Mode none（按默认省略，未创建 evidence 目录）。
- Experience Candidates：None。
- Issue 候选：None（差分网零白名单外分歧；范围外未发现实质缺陷）。

## Plan Review

- Review Result: accepted

**Findings**

独立核验范围：全量 diff 225cc89..6fdb980（merge-base 核验即 225cc89；区间内单提交 6fdb980 覆盖全部声明改动，9 文件 910+/57-；worktree 干净，HEAD 即被测状态——「结论产生后代码变化」情形排除）。Act 声明与代码逐项核对结果：

- 帧承载（T12）：`WindowFrameBoundSpec` 五变体 + `relative_offset`/`offset_at`（i64 符号算术；UNBOUNDED 饱和到 i64::MIN/MAX；字面量解析保证 `n` ≤ i64::MAX，取负与差值无溢出）、`WindowFrameSpec` 三态、`WindowCall.frame`、`WindowFuncSpec.frame`、query.rs 编译闭包 `frame: call.frame.clone()` 流转——与声明一致。
- 帧分派：帧在场先早退排名/偏移臂（文案与旧实现同串逐字节），聚合三分派——default 形态 → `RangeDefault`、Rows → `parse_rows_frame`、其余 → 单位文案收窄文本；RANGE 简写落 units=Range 非默认形态臂维持拒绝，新锁 `reject_frame("RANGE UNBOUNDED PRECEDING", …)` 在场（001 Review 遗留 Minor 闭合）。每个（函数类 × 帧形态）组合的可观察行为与计划处方一致。
- E10 静态校验：结构非法（end UNBOUNDED PRECEDING、start UNBOUNDED FOLLOWING）前置拒绝；越序经 `relative_offset` 单次比较——独立推演偏序覆盖成立（`1 PRECEDING AND 2 PRECEDING` → -1 > -2 拒；`2 PRECEDING AND 1 PRECEDING` → 接受；FOLLOWING 类同向；混合类由数值序覆盖），边界值精确。
- 执行器（T13）：`agg_slots` 过滤仅追加 Rows 排除——单趟 peer 循环逐字节未动（diff 对照）；`rows_slots` 逐行重建，空帧三条件（start_off > end_off ∨ end_off < 0 ∨ start_off > 末行）必要且充分——独立核验非空分支恒有 0 ≤ lo ≤ hi ≤ last_i，无非法区间/panic 路径；实参在帧行上求值（`input_rows[src_idx]`，上下文串与单趟路径一致）；COUNT(*) Null 占位约定两路径一致；预算三段口径未触碰。
- EXPLAIN（T13）：`window_function_text` = base + 聚合类帧后缀；Default 空后缀、RangeDefault/Rows 直出；纯函数确定性；两次渲染一致性断言为两次真实渲染（`joined` 与 `joined_again` 来自两次独立 `execute_sql`——Act 自检申报的自比较修正在代码确认）。
- 翻转面：`:849-856` 两处 `reject_frame("ROWS …")` 改写为生效断言（期望 10,30,60,90 独立重算吻合——UP..CURRENT ROW 与 `ROWS UNBOUNDED PRECEDING` 简写在四行 t 上均为累计帧）；GROUPS/偏移 RANGE/FOLLOWING 尾三处拒绝保持；`reject_frame` 为 contains(unit) && contains("not supported") 断言，收窄文本下仍绿（与 Cycle Risks 预判一致）。
- 排名/偏移×帧既有锁：`:466`（ROW_NUMBER × ROWS，contains "frame clause"+点名）与偏移×ROWS 锁（LAG × ROWS，contains "frame clause"+"LAG"）在早退臂文案下绿。
- 差分（T14）：Q10 八查询全部在接受矩阵内、唯一键 id 收尾、子集纪律注释追加；`KNOWN_DIVERGENCES` 与 Q1–Q9、等价变换组未动（diff 核对）。
- 测试期望值独立重算：S7 滑窗 10,30,50,60、滑窗 COUNT/AVG（10.0/15.0/25.0/30.0）、UNBOUNDED 两端 90、简写三形态、GROUP_CONCAT 帧序拼接、空帧全族（首行 0/NULL，pos1–3 逐帧重算吻合）、`0 PRECEDING`、FOLLOWING 越界（末行空帧 0/NULL）、大 n 钳制——全部与断言一致。
- 计数对账：window_function_test 19 个测试函数（= 001 末 17 + 新 2）无漂移；sql_differential 13 = 12 `#[tokio::test]` + 1 whitelist 单测；executor::window 9 单测（新增 1）；其余目标（41/21/32/27/13）所在文件未被本 Cycle 触碰，结论沿用。
- 范围与禁令：diff 无声明外文件；`AggregateState`、默认帧单趟求值语义、差分白名单、HAVING/标量 OVER 通道未触碰；无身份证明机制、判定层或新脚本。

偏差 3 项（Act 已申报，独立复核均非实质、非阻塞）：

| # | 偏差 | 分类 | 判定 |
|---|---|---|---|
| 1 | 帧分派控制流等价替代（处方「aggregate_accepts 组合判定」→ 帧在场先早退排名/偏移臂再三分派） | Act 偏离（等价控制流） | 每组合产出同一文案与 SQLSTATE，可观察行为无差异 |
| 2 | `WindowCall.frame` 承载解析后 `WindowFrameSpec` 而非原始 AST（处方「承载 AST 帧形态」） | Act 偏离（等价承载；处方未定义承载粒度） | 转换单次发生在 extract，执行层仍不接触 sqlparser AST，六层依赖方向保持 |
| 3 | 越序校验以 `relative_offset` 单次比较替代分类型分段比较 | Act 偏离（等价实现） | 覆盖同一偏序，拒绝文案与覆盖形态一致 |

阻塞 Acceptance 的 finding：无。非阻塞 Minor finding：无新增。范围外实质缺陷：无（差分零白名单外分歧，Split signals 未触发）。

**Evidence**

- diff/代码阅读：225cc89..6fdb980 全量（src 5 文件 + tests 2 文件 + Cycle 产物；worktree、HEAD、提交构成核验）；关键符号逐项核对见 Findings。
- 沿用结论（未失效，来源注明）：GREEN 八目标计数与先行 RED 三实测——002 Act Response「验证」节（最终代码状态 = HEAD 6fdb980 全量串行实跑）；001 既有面（aggregate_extension 41 / aggregate 21 / scalar 32 / e2e 27 / query_memory 13）所在文件未被本 Cycle 触碰。
- 本次独立执行（非重跑）：计数对账、期望值重算、行号锁与翻转面核对、空帧区间无 panic 推演；未重跑任何已通过验证（无矛盾、无可疑、被覆盖代码在结论产生后未变化）。

**Follow-up Decision**

既有 Acceptance B1–B6 全部满足，无 Acceptance gap；偏差 3 项均非实质等价实现；无阻塞项。Review Result = accepted——Iteration 002 完成，按 Iteration Map 展开最后一个 Iteration 003（T15 顶层 ORDER BY NULLS 点名拒绝【ISS66 缺陷面承载】+ T16 收尾验证），其 Cycle 000-initial 已创建并通过 Gate 2（goal 授权），见 Next Iteration。

**Next Cycle**

None

**Next Iteration**

.agents/changes/2026-12-04-ms64-window-functions/iterations/003-nulls-rejection-final-verification/000-initial.md
