# MS64 窗口函数

- Status: completed（2026-12-04。change `2026-12-04-ms64-window-functions` 已收尾归档，全文在 git 历史中（收尾合并 ccb7655）。Iteration 000–003 的 Review Result 均为 accepted，无 rework/replan Cycle。窗口函数交付：排名函数 `ROW_NUMBER`/`RANK`/`DENSE_RANK` 与聚合函数（`COUNT(*)`/`COUNT`/`SUM`/`AVG`/`MIN`/`MAX`/`GROUP_CONCAT`）带 `OVER` 生效，支持 `PARTITION BY` 与 `ORDER BY`；默认帧为无 `ORDER BY` 整分区、有 `ORDER BY` 的 `RANGE UNBOUNDED PRECEDING..CURRENT ROW`（含 peer 运行累加），显式 `RANGE UNBOUNDED PRECEDING AND CURRENT ROW` 与 `ROWS BETWEEN` 全边界形态生效；`LAG`/`LEAD` 带非负整数字面量偏移与缺省值；经派生表、CTE、CTAS、INSERT SELECT 通道与 JOIN 基座可用；WindowExecutor 分区物化纳入每语句查询内存预算，`EXPLAIN` 输出窗口算子；MS61 的「聚合函数带 OVER 点名拒绝」翻为生效语义。范围外形态全部点名拒绝不静默：`QUALIFY`、命名窗口（`WINDOW` 子句）、`GROUPS` 帧、带偏移 `RANGE` 帧、清单外函数（`NTILE`/`FIRST_VALUE`/`CUME_DIST`）、排名函数带显式帧、窗口与顶层 `ORDER BY` 的 `NULLS FIRST/LAST`（顶层缺陷面 ISS66 由 Iteration 003 闭合）。验证依据是与 SQLite 的差分测试（排名、聚合累计、ROWS 帧各组）与真实入口端到端；收尾验证按 Iteration Plan 默认档 11 目标分批串行全部 0 failed）
- Outcome: 窗口函数可用：带 `OVER` 的函数调用有标准语义，分区、排序与帧决定结果；排名函数不再点名拒绝，聚合函数带 `OVER` 不再拒绝。
- Rationale: 窗口函数是读面分析能力的缺口，2026-11-29 分析把它列为功能缺口里价值最高的一项。改动面在计划层的聚合解析、表达式求值、新的窗口执行器、每语句查询内存预算与 `EXPLAIN` 输出；验证依据是与 SQLite 的差分测试和查询结果。工作量在本批最大。分析第二次修订把它的档位标为未定，纳入本批是用户 2026-12-01 的裁定。与 MS63 没有代码依赖，故障域不同。
- Dependencies: None
- Scope: `OVER` 子句的 `PARTITION BY` 与 `ORDER BY`；聚合函数带 `OVER`；排名函数 `ROW_NUMBER`、`RANK`、`DENSE_RANK`；偏移函数 `LAG`、`LEAD`；`ROWS` 帧；`RANGE` 从 `UNBOUNDED PRECEDING` 到 `CURRENT ROW`，它是带 `ORDER BY` 不写帧时的默认帧；`EXPLAIN` 输出反映窗口算子；窗口算子受每语句查询内存预算约束。函数清单的最终范围在需求阶段确认，默认即上面的清单。MS61 为 ISS50 加的「聚合函数带 OVER 点名拒绝」及其测试随本阶段改为生效语义。
- Non-goals: `QUALIFY`；`WINDOW` 子句（命名窗口）；`GROUPS` 帧；带偏移的 `RANGE` 帧；清单之外的窗口函数，例如 `NTILE`、`FIRST_VALUE`、`CUME_DIST`。这些形态点名拒绝，不静默忽略。
- Stable result: 带帧语法的函数调用有确定结果，不再有子句被静默丢弃或整体点名拒绝的形态；窗口算子进入查询内存预算与 `EXPLAIN` 的覆盖面。`QUALIFY`、命名窗口与更多函数以此为落点。
- Related changes: `2026-12-04-ms64-window-functions`（已完成收尾并归档，全文在 git 历史中，收尾合并 ccb7655）
- Consumes: I106
- Split signals: 帧的求值与内存形态需要独立的需求裁定，或分区物化在内存预算下的行为需要单独设计时，把帧拆为独立里程碑，分区、排名与偏移函数先成立；差分测试显示本批范围内与 SQLite 的结果存在需要逐项裁定的分歧时，停止并回报，不扩大范围。
