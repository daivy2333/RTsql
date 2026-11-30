# 非聚合查询的 HAVING 子句被静默忽略

- Status: closed
- Filed: 2026-11-29
- Source: Plan Review：MS61 change Iteration 000 Cycle-1 Review Findings 4（范围外实质缺陷 Issue 候选，只报告不登记）；plan Review 于 MS61 change 执行中发现（2026-11-29，`b3de310` 定向 CLI 实测），本条按用户 goal 指令授权登记（M23）
- Environment: Linux x86_64（WSL2）。证据两处：① MS61 change 分支 `changes/ms61-sql-declarations-and-system-tables` 提交 `b3de310` 的代码，`target/debug/rtsql`（change worktree 内，库 `:memory:`，多语句一次调用）；② master 复核用 release 二进制 `target/release/rtsql`（构建于 2026-11-29 14:52，早于当日 16:27 的 `e1663c0`——该提交只触及 CALL 面，HAVING 面所在分支条件 `query.rs:2468` 与消费点 `:2725-2733` 在 master HEAD `175072c` 读码复核未变）

## 缺陷描述

预期：HAVING 是对分组/聚合结果的过滤条件。SELECT 项不含聚合的查询带 HAVING 时，应按无 GROUP BY 的单组聚合语义处理，或点名拒绝（错误语义面）——不得静默丢弃子句（公共规则 › Plan 调查 实质问题口径：影响行为与错误语义）。

实际：SELECT 项不含聚合时，HAVING 子句被整体忽略，查询按无 HAVING 的普通投影执行并正常返回，无错误无告警。

复现（两处实测一致，表 3 行）：

| 语句 | 实际 | 应有 |
|---|---|---|
| `SELECT a FROM t HAVING COUNT(*) > 0` | 全部 3 行，退出码 0 | 报错点名拒绝，或按单组语义返回过滤结果 |
| `SELECT a FROM t HAVING COUNT(*) OVER () > 0` | 同上，全部 3 行 | 同上 |

- plan Review 实测（2026-11-29，`b3de310`，`./target/debug/rtsql :memory:`，表 `t(a INT, b INT)` 含 3 行）：两条均返回全部 3 行、退出码 0。
- master 复核（2026-11-29，`target/release/rtsql :memory:`，表 `t(a INT)` 含 `(1),(2),(3)`）：`{"columns":["a"],"rows":[[1],[2],[3]]}`，退出码 0。

对照：SELECT 含聚合时 HAVING 通路存在但另有 ISS50 缺陷（聚合带 OVER 静默降级，经引用臂绕过拒绝）。本条与 OVER 无关——无 OVER 的 `HAVING COUNT(*) > 0` 在非聚合查询上同样被忽略。

位置：聚合清单仅由 SELECT 项分类（`src/parser/planner/query.rs:1772-1855`）与 ORDER BY 键预扫描（`:1863-1874`）注册，HAVING 内容不注册、不预扫描；`select.having` 的唯一消费点在聚合臂内（`query.rs:2725-2733` → `build_having`），聚合/非聚合分支由 `:2468` `let plan_with_aggregate = if has_aggregates` 划分，非聚合臂不触及 having。根因 Confirmed（plan Review 独立读码 + 两处实测；master HEAD 读码复核行号未变）。

## 影响

带过滤意图的 HAVING 查询返回未过滤结果且无任何提示：用户以为数据已被约束，实际拿到全量行，属于静默错误结果。当前无故障爆发（MS61 Plan Review 定向探测发现），但任何依赖 HAVING 做结果约束的查询都会静默出错。

## 事件记录

None。没有故障现场，缺陷由 MS61 Plan Review 的定向 CLI 探测发现。

2026-11-30 修复收尾：缺陷经 change `ms61-sql-declarations-and-system-tables` 增补 Iteration 004 T8 修复（经用户中途 ISS 规则：goal 指令 + M23）——非聚合查询带 `HAVING` 计划期点名拒绝（42601，聚合 HAVING 既有面零回归）；交付提交 `3d4f49d`，Review Result accepted（`eddf506`）。

## 处置

scheduled → 活跃 change ms61-sql-declarations-and-system-tables 增补 Iteration 解决（用户 goal 指令授权「中途发现的 iss 登记后在当前 change 增补 iter 解决」，M23 常设规则；2026-11-29）。预期行为口径：点名拒绝或正确执行，不得静默忽略。

2026-11-30 关闭（用户 goal 指令，autopilot 派发 experience-recorder 执行）：修复由 change `ms61-sql-declarations-and-system-tables` 经用户中途 ISS 规则（goal 指令 + M23）以增补 Iteration 004 交付并收尾——Review Result accepted（`eddf506`），First Test `tests/aggregate_test.rs::having_without_aggregates_is_named_rejected` 在收尾全量回归（Iteration 003：17 批 2800/0/3 + one-shot CLI 端到端 S1–S29）GREEN，MS61 Status: completed（2026-11-30），change 已归档，全文在合并提交 `5713803` 第二父血统（`5713803^2^` = `27bf8df`）。处置指针：fixed → ms61-sql-declarations-and-system-tables（Iteration 004）。

## 证据

- plan Review Findings 4 及 Evidence 段：MS61 change worktree `.agents/changes/ms61-sql-declarations-and-system-tables/iterations/000-initial/000-initial.md`（分支 `changes/ms61-sql-declarations-and-system-tables` 提交 `68f21a0`，实测代码 revision `b3de310`，2026-11-29）。
- master 复核命令与输出见上文复现段（2026-11-29，本条登记时真实运行）。
- 关联条目：ISS50（聚合函数带 OVER 被静默丢弃——SELECT 含聚合时 HAVING 引用臂的 OVER 面，与本条非聚合面互补）。
