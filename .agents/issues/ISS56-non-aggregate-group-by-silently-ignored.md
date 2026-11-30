# 非聚合查询的 GROUP BY 子句被静默忽略

- Status: closed
- Filed: 2026-11-29
- Source: plan Review 于 MS61 change 执行中发现（2026-11-29，design D9 相邻观察 / Iteration 004 Risks and Notes，实测代码 revision `3cce00b`，只报告未登记）；本条按用户 goal 指令授权登记（M23）
- Environment: Linux x86_64（WSL2）。证据两处：① MS61 change 分支 `changes/ms61-sql-declarations-and-system-tables` 提交 `3cce00b` 的代码——plan Review 定向 CLI 实测，记录于该分支提交 `2c6b892`；② master 复核用 release 二进制 `target/release/rtsql`（构建于 2026-11-29 14:52，早于 16:27 的 `e1663c0`——该提交为 ms60 CALL 面，GROUP BY 面所在分支条件 `query.rs:2468` 与非聚合臂 `:2834` 在 master HEAD `8a5d0fd` 读码复核未变）

## 缺陷描述

预期：GROUP BY 按分组键把行聚成组——`SELECT b FROM t GROUP BY b` 应每组返回一行（正确分组执行），或点名拒绝给出错误；不得静默丢弃子句（公共规则 › Plan 调查 实质问题口径：影响行为与结果正确性）。

实际：SELECT 项不含聚合时，GROUP BY 子句被整体忽略，查询按无 GROUP BY 的普通投影执行并返回全部行，无错误无告警。

复现（两处一致）：

| 语句 | 实际 | 应有 |
|---|---|---|
| `SELECT b FROM t GROUP BY b`（b 三行同值） | 全部 3 行 `[[10],[10],[10]]`，退出码 0 | 分组后 1 行 `[[10]]`，或点名拒绝 |
| `SELECT b, COUNT(*) FROM t GROUP BY b`（对照，含聚合） | `[[10,3]]`，分组正常 | 同左 |

- plan Review 实测（2026-11-29，`3cce00b`，CLI，表 3 行）：`SELECT a FROM t GROUP BY a` 返回全部 3 行未分组、退出 0。
- master 复核（2026-11-29，`target/release/rtsql :memory:`，表 `t(a INT, b INT)` 含 `(1,10),(2,10),(3,10)`）：非聚合句返回 3 行 `[[10],[10],[10]]`、退出码 0；聚合对照 `[[10,3]]` 正常。

对照与关联：聚合 + GROUP BY 通路正常（聚合臂装配分组键）。本条与 ISS54 同成因面——`has_aggregates` 划分的非聚合臂不消费相应子句（ISS54 为 `select.having`，本条为 `select.group_by`），缺陷对象不同，独立登记。

位置：聚合/非聚合分支由 `src/parser/planner/query.rs:2468` `let plan_with_aggregate = if has_aggregates` 划分；聚合臂消费 `select.group_by` 装配分组键（`:2486` → `resolve_group_by_item` `:2490`）；非聚合臂仅做限定符作用域检查 `validate_group_by_qualifiers`（`:2834`），无分组装配，直接返回 `plan_with_where`。聚合清单仅由 SELECT 项分类（`:1680-1856`）与 ORDER BY 键预扫描（`:1862-1872`）注册，`has_aggregates` 判定在 `:1857`——GROUP BY 存在不参与注册、不改变分支走向。根因 Confirmed（plan Review 独立读码 + 两处实测；master HEAD `8a5d0fd` 读码行号逐一复核）。

注：`query.rs:1100-1101` 函数注释自述「无聚合时 GROUP BY 不经分组解析（既有静默语义保持）」——静默系代码注释标注沿用的既有语义（Cycle 001（replan）design D4），不默认其属有意产品语义；处置时需按 MS61「声明要么生效要么点名拒绝」方向重新裁定。

## 影响

带 GROUP BY 意图的非聚合查询返回未分组的全量行且无提示：分组/去重语义静默失效，用户以为结果已按组收敛，实际拿到原始行，属于静默错误结果。当前无故障爆发（MS61 Plan Review 相邻观察发现），但任何不含聚合却带 GROUP BY 的查询都会静默出错。

## 事件记录

None。没有故障现场，缺陷由 MS61 Plan Review 调查 ISS54 增补 Iteration 时的相邻面定向探测发现。

2026-11-30 修复收尾：缺陷经 change `ms61-sql-declarations-and-system-tables` 增补 Iteration 006 T10 修复（经用户中途 ISS 规则：goal 指令 + M23）——非聚合查询带 `GROUP BY` 计划期点名拒绝（42601，聚合 GROUP BY 既有面零回归，守卫与 Iteration 004 同点共存）；交付提交 `36aab42`，Review Result accepted（`9735bd6`）。

## 处置

scheduled → 活跃 change ms61-sql-declarations-and-system-tables 增补 Iteration 解决（用户 goal 指令授权「中途发现的 iss 登记后在当前 change 增补 iter 解决」，M23 常设规则；2026-11-29）。预期行为口径：正确分组执行或点名拒绝，不得静默忽略；与 ISS54（Iteration 004）同成因面，是否并轮实施由 change 计划裁量。

2026-11-30 关闭（用户 goal 指令，autopilot 派发 experience-recorder 执行）：修复由 change `ms61-sql-declarations-and-system-tables` 经用户中途 ISS 规则（goal 指令 + M23）以增补 Iteration 006 交付并收尾——Review Result accepted（`9735bd6`），First Test `tests/aggregate_test.rs::group_by_without_aggregates_is_named_rejected` 在收尾全量回归（Iteration 003：17 批 2800/0/3 + one-shot CLI 端到端 S1–S29）GREEN，MS61 Status: completed（2026-11-30），change 已归档，全文在合并提交 `5713803` 第二父血统（`5713803^2^` = `27bf8df`）。处置指针：fixed → ms61-sql-declarations-and-system-tables（Iteration 006）。

## 证据

- design.md D9「相邻观察」与 Iteration 004 `000-initial.md` Risks and Notes：MS61 change worktree `.agents/changes/ms61-sql-declarations-and-system-tables/`，分支 `changes/ms61-sql-declarations-and-system-tables` 提交 `2c6b892`（实测代码 revision `3cce00b`，2026-11-29）。
- master 复核命令与输出见上文复现段（2026-11-29，本条登记时真实运行）。
- 关联条目：ISS54（非聚合查询 HAVING 静默忽略——同成因面、缺陷对象不同）。
