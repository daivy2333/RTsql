# Tasks — MS64 窗口函数

任务全集与 Iteration Map。任务编号在 change 内唯一；每个任务只归属一个 Iteration。Task Definition 的任务级执行依据在当前展开 Cycle 的 Plan Context（Iteration 000）；后续 Iteration 展开时由对应 Cycle 携带。

## 全部任务

| ID | 任务 | Requirement | Iteration |
|---|---|---|---|
| T1 | 窗口调用检测与 SELECT 项分类（planner/window.rs 新模块：名单 = 排名/偏移/聚合窗口名；`over.is_some()` + 名单命中 → 窗口注册；000 仅放开排名名，聚合/偏移名维持既有拒绝通道） | R1 | 000 |
| T2 | WindowNode 计划节点 + WindowExecutor（分区物化、分区内稳定排序、peer 组、排名计算、输出 = 输入行 ++ 窗口列、预算接线 D10） | R1, R6 | 000 |
| T3 | build_query 窗口装配（分类钩子、全形状基座条件 + has_window、Window → Projection 扩展行装配、表达式嵌窗编译、派生/CTE/CTAS/INSERT SELECT 通道、LIMIT/scan_cap 不干扰验证、GROUP BY/HAVING 守卫次序保持） | R1, R8, R9 | 000 |
| T4 | EXPLAIN 渲染臂 + pipeline 辅助臂（plan_format Window 行；plan_output_names / plan_type_slots / extract_column_indices / collect_scan_tables / create_executor_from_plan 各变体臂与兜底臂） | R5 | 000 |
| T5 | 范围外点名拒绝矩阵 000 部分（清单外函数 NTILE/FIRST_VALUE/CUME_DIST、QUALIFY、WINDOW 子句与 OVER name、显式帧子句（排名函数上）、窗口 ORDER BY NULLS FIRST/LAST、真子查询上下文、no-FROM SELECT；先行 RED 观察 QUALIFY/顶层静默忽略） | R7 | 000 |
| T6 | 差分网窗口排名组（sql_differential_test.rs 新增 Q8：ROW_NUMBER/RANK/DENSE_RANK × PARTITION BY/ORDER BY/并列 peer/空表；子集纪律沿既有——排除可空排序键） | R1, R8 | 000 |
| T7 | 聚合窗口调用注册与默认帧求值（默认帧：无 ORDER BY 整分区、有 ORDER BY RANGE UNBOUNDED PRECEDING..CURRENT ROW 含 peer 运行累加；COUNT(*)/COUNT(c)/SUM/AVG/MIN/MAX/GROUP_CONCAT 复用 AggregateState） | R2 | 001 |
| T8 | 显式 RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW 生效（与默认帧同语义；其余 RANGE 形态点名拒绝文案定型） | R2, R7 | 001 |
| T9 | LAG/LEAD（offset 非负整数字面量校验、default 缺省 NULL、无 ORDER BY 输入行序、点名拒绝 E9） | R3 | 001 |
| T10 | MS61 拒绝面翻转（aggregate.rs SELECT 项路径 OVER→窗口注册；tests/aggregate_extension_test.rs S1/S2 改写为生效断言；S3/S26/S25/scalar 断言保持跑绿复核） | R2, R7 | 001 |
| T11 | 差分网聚合窗口组（累计 SUM/COUNT/AVG、整分区 AVG、peer 形态、LAG/LEAD offset/default；GROUP_CONCAT 定序形态） | R2, R3 | 001 |
| T12 | ROWS 帧解析与校验（全边界形态、边界合法性：start≤end、n 非负整数字面量；GROUPS/带偏移 RANGE/非法参数点名拒绝 E4/E10） | R4, R7 | 002 |
| T13 | ROWS 帧求值（聚合窗口逐行在帧行集上重建累加器 D3；排名函数带显式帧点名拒绝落定 D7） | R4 | 002 |
| T14 | 差分网 ROWS 帧组（滑窗 SUM/COUNT/AVG、UNBOUNDED 两端、单边界缺省 AND 形态） | R4 | 002 |
| T15 | 顶层 ORDER BY NULLS FIRST/LAST 点名拒绝（query.rs ORDER BY 键装配处读 nulls_first；先行 RED：当前静默忽略；窗口侧同形态拒绝与 000 文案一致复核） | R9 | 003 |
| T16 | 收尾验证：受影响回归集分批执行（分级见下方 Iteration 003 的 Verification boundary） | 全部 | 003 |

## Iteration Plan

### Iteration 000: 窗口基座与排名函数

- Tasks: T1, T2, T3, T4, T5, T6
- Depends on: None
- Stable result: 排名函数（ROW_NUMBER/RANK/DENSE_RANK）带 PARTITION BY/ORDER BY 经真实入口端到端生效（含派生表/CTE/CTAS/INSERT SELECT 通道与 JOIN 基座）；范围外形态（清单外函数、QUALIFY、命名窗口、显式帧、窗口 NULLS、真子查询、no-FROM）全部点名拒绝，不再有静默忽略形态；Window 算子进入 EXPLAIN 输出与查询内存预算覆盖；差分网窗口排名组通过。
- Verification boundary: 新增 `tests/window_function_test.rs` 全部用例 + 改写 `tests/e2e_test.rs` ROW_NUMBER 断言 + `tests/sql_differential_test.rs` 窗口排名组，均以 `cargo test --test <name> -- --test-threads=1` 串行通过为判据；`cargo test --lib -- --test-threads=1`（plan_format/predicate 单元目标）通过；既有 aggregate/scalar 守卫测试（aggregate_extension S1–S3、aggregate_test S25/S26、scalar_function R1/S2）跑绿复核。定向运行按 M19 单目标串行规则。
- Diagnostic boundary: 失败排查限于 planner/window.rs、query.rs 装配分支、executor/window.rs、plan_format/pipeline 窗口臂与新测试文件；守卫文案分歧先查分类循环与 :2487 守卫块次序；差分分歧按 Split signals 停止回报，不做逐项裁定。
- Non-goals: 聚合带 OVER 与 LAG/LEAD 生效（001）；ROWS 帧（002）；顶层 ORDER BY NULLS 拒绝（003）。

### Iteration 001: 聚合 OVER 与偏移函数

- Tasks: T7, T8, T9, T10, T11
- Depends on: Iteration 000
- Stable result: 聚合函数带 OVER 默认帧（整分区 / RANGE 累计含 peer）与显式 RANGE UNBOUNDED PRECEDING..CURRENT ROW 生效；LAG/LEAD 生效；MS61 聚合 OVER 拒绝测试翻为生效断言（S1/S2），HAVING/标量 OVER 拒绝文案保持（S3/S26/S25/scalar）；差分网聚合窗口组通过。
- Verification boundary: `tests/window_function_test.rs` 聚合/偏移新用例 + `tests/aggregate_extension_test.rs` 翻转后用例 + 差分聚合窗口组，串行通过；aggregate_test/scalar_function_test/e2e 复核跑绿。
- Diagnostic boundary: 排查限于窗口执行器帧求值路径、aggregate.rs 分类翻转点、差分聚合组；peer/帧值分歧按 Split signals 停止回报。
- Non-goals: ROWS 显式帧（002）。

### Iteration 002: ROWS 显式帧

- Tasks: T12, T13, T14
- Depends on: Iteration 001
- Stable result: `ROWS BETWEEN` 全边界形态对聚合窗口生效（滑窗/累计）；帧参数非法形态与 GROUPS/带偏移 RANGE 点名拒绝文案定型；排名函数带显式帧点名拒绝落定；差分网 ROWS 帧组通过。
- Verification boundary: `tests/window_function_test.rs` 帧用例 + 差分帧组串行通过；001 既有窗口用例复核跑绿。
- Diagnostic boundary: 排查限于帧解析/校验与帧求值路径、差分帧组；帧边界值分歧按 Split signals 停止回报。
- Non-goals: None（窗口能力面就此闭合；003 承载缺陷面与收尾）。

### Iteration 003: 顶层 ORDER BY NULLS 点名拒绝与收尾验证

- Tasks: T15, T16
- Depends on: Iteration 000, 001, 002
- Stable result: 顶层 `ORDER BY … NULLS FIRST/LAST` 计划期点名拒绝（静默忽略缺陷面闭合，与窗口 ORDER BY NULLS 拒绝文案一致）；本 change 全部受影响回归集分批收尾验证通过。
- Verification boundary（收尾验证分级，默认档=受影响回归集）:
  - 本 change 新增与改写的全部测试目标：`window_function_test`、`sql_differential_test`（含窗口三组）、`aggregate_extension_test`（翻转后）、`query_memory_test`（窗口预算新用例）、`e2e_test`（翻转断言所在目标全量）。
  - 改动所在模块与其他模块共享的单元测试目标：`cargo test --lib -- --test-threads=1`。
  - 经过改动模块真实入口的端到端测试：`aggregate_test`（守卫文案面）、`scalar_function_test`（OVER 拒绝面）、`cte_test`、`ctas_test`、`derived_scan_alias_test`（窗口源通道复核）。
  - 执行方式：按 M19 分批串行（批内 `--test-threads=1`，批间顺序，组按目标名字典序，8–12 目标/批），全量结论 = 各批 passed/failed 计数齐全且 0 failed。
  - 不预算全量套件：改动未触及数据格式、编码、并发与生命周期原语等跨模块公共面，未到发布门槛，用户未显式要求（公共规则 › 验证 分级规则）。
- Diagnostic boundary: 收尾失败定位到具体批次目标后按目标定向排查；不重跑已通过批次。
- Non-goals: None。

## 平衡与拆分审计

- Iteration 000 形成一个内聚结果（窗口算子基座：计划/执行/EXPLAIN/预算/拒绝面/差分基座 + 排名函数首组消费者），单独可验收、可排障；未因编号 000 承载整个 change（聚合 OVER、帧、缺陷承载在后续 Iteration）。
- Iteration 001/002 按帧语义分层拆分（默认帧+偏移 → 显式 ROWS），各自有独立差分组与独立验收；合并会使单 Iteration 同时承载帧求值的三种形态与 MS61 翻转，故障域混叠，故拆分。
- Iteration 003 单独承载跨 Iteration 的收尾验证与调查中发现的缺陷面（顶层 ORDER BY NULLS），与 000–002 的窗口能力面故障域不同，不并入。
- 无过碎 Iteration：每个 Iteration 的稳定结果都需要多个任务共同达成，无法再合并出更小的可独立验收单元。

## Requirements Traceability Matrix

| Requirement | Task | First Test |
|---|---|---|
| R1 | T1, T2, T3 | `tests/window_function_test.rs::row_number_orders_within_partition` |
| R2 | T7, T8, T10 | `tests/window_function_test.rs::aggregate_over_cumulative_default_frame`（S1/S2 翻转断言为同行验证） |
| R3 | T9 | `tests/window_function_test.rs::lag_lead_offset_and_default` |
| R4 | T12, T13 | `tests/window_function_test.rs::rows_frame_sliding_aggregate` |
| R5 | T4 | `tests/window_function_test.rs::explain_shows_window_operator` |
| R6 | T2 | `tests/query_memory_test.rs::window_operator_respects_query_memory_budget` |
| R7 | T5（T8/T12/T13 补帧面文案） | `tests/window_function_test.rs::out_of_scope_window_forms_are_named_rejected` |
| R8 | T3 | `tests/window_function_test.rs::derived_table_top_n_per_group` + 差分派生包裹 |
| R9 | T15 | `tests/window_function_test.rs::top_level_order_by_nulls_qualifier_is_named_rejected` |

无 Simplified 行；无 Missing 行（R5–R9 均有 task 与先行测试映射；R7 的帧面拒绝由 T8/T12 的 First Test 覆盖，矩阵主映射见上）。
