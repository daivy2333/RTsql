# I106 窗口函数

- **方向**：`OVER` 子句：分区、排序、帧（ROWS / RANGE），以及排名类窗口函数；`QUALIFY` 是否纳入未定。工作量大，独立立项。
- **依据**：`ROW_NUMBER`、`RANK` 现在被点名拒绝（2026-11-29 实测）；sqlparser 0.44 已有 `WindowSpec` 与 `WindowFrame`（`sqlparser-0.44.0/src/ast/mod.rs`，`WindowSpec` 在 1220 行），不需要改解析器。来源分析把它列为功能缺口里价值最高的一项。
- **影响**：planner 的聚合解析与表达式求值、新增的分区与帧执行器、每语句查询内存预算的计费、`EXPLAIN` 输出。聚合函数带 `OVER` 时子句被静默丢弃，这属于错误面缺陷，登记为 ISS50，不在本条范围。
- **状态**：promoted（2026-12-04 经 MS64 窗口函数交付——change `2026-12-04-ms64-window-functions` 已收尾，收尾合并 ccb7655；`QUALIFY` 未纳入，按范围外点名拒绝。原登记：2026-11-29 用户确认；来源分析 `.agents/analysis/2026-11-29-engineering-directions-and-user-defined-semantics.md`「点名拒绝的放开评估」节；未参与 2026-10-19 逐项排序）
