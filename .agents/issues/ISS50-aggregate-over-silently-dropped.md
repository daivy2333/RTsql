# 聚合函数带 OVER 子句时子句被静默丢弃

- Status: closed
- Filed: 2026-11-29
- Source: 外部证据：2026-11-29 用户指令（「iss也可以建立」）。证据来自同日登记 I101–I113 时核对依据的命令行实测
- Environment: Linux x86_64（WSL2），master，revision `7678ad8`；one-shot CLI 的 release 二进制 `target/release/rtsql`（构建于 2026-11-29 14:52，源码介于 `ede3304` 与 `7678ad8` 之间；`src/parser/planner/aggregate.rs`、`expression.rs` 此后未变）；库为 `:memory:`

## 缺陷描述

预期：窗口形式按名字拒绝，不静默降级。`src/parser/planner/aggregate.rs:198-199` 的注释写明这是标量函数的既有约定，排名类函数现在也是这样处理的。

实际：聚合函数（`COUNT`、`SUM` 等）带 `OVER` 子句时，子句被丢弃，查询按普通聚合执行，返回整表一行的结果，没有报错。

复现（2026-11-29 实测，表 `t(a INT, b INT)` 含 `(1,10),(2,10),(3,20)`；窗口函数对每一行输入返回一行）：

| 语句 | 实际 | 应有 |
|---|---|---|
| `SELECT COUNT(*) OVER (PARTITION BY b) FROM t` | 1 行 `[3]` | 3 行 `[2]`、`[2]`、`[1]` |
| `SELECT SUM(a) OVER (PARTITION BY b) FROM t` | 1 行 `[6]` | 3 行 `[3]`、`[3]`、`[3]` |
| `SELECT COUNT(*) OVER () FROM t` | 1 行 `[3]` | 3 行 `[3]`、`[3]`、`[3]` |

对照：

- `SELECT UPPER(b) OVER () FROM t` 报 `OVER (window function) is not supported for scalar function 'UPPER'`（42601）。
- `SELECT ROW_NUMBER() OVER (ORDER BY a) FROM t` 报 `Unsupported statement type: ROW_NUMBER`；`RANK()` 报 `Unsupported expression type: RANK`。
- `SELECT a, COUNT(*) OVER () FROM t` 报 `Non-aggregated column 'a' must appear in GROUP BY clause`，说明 `OVER` 没有参与计划。

位置：标量函数带 `OVER` 的拒绝在 `src/parser/planner/expression.rs:609-611` 与 `src/parser/planner/aggregate.rs:199-205`（检查 `f.over.is_some()`）。聚合函数按名字识别（`src/parser/planner/aggregate.rs:467-473` `is_aggregate_expr`），聚合路径上没有对应的 `over` 检查。根因 Confirmed（静态读码加实测）；应该在哪个函数补检查未调查。

## 影响

带 `OVER` 的聚合查询返回的行数和语义都错，没有任何报错：本应逐行输出的窗口结果，变成整表一行的聚合值。窗口函数本身未实现，登记为 I106。

## 事件记录

None。没有故障现场，缺陷由命令行探测发现。

2026-11-30 修复收尾：缺陷经 change `ms61-sql-declarations-and-system-tables` Iteration 000 T1 修复——聚合函数带 `OVER` 计划期点名拒绝（42601，覆盖 SELECT 项、别名项、嵌入表达式、HAVING、ORDER BY 全部注册入口）；交付提交 `3cce00b`（含 rework 轮），Review Result 终态 accepted（`2c6b892`）。

## 处置

未处置。最小修法是在聚合路径对 `over` 点名拒绝，恢复「按名拒绝、不静默降级」的约定。窗口函数的实现属于 I106，不在本条范围。

2026-11-30 关闭（用户 goal 指令，autopilot 派发 experience-recorder 执行）：修复由 change `ms61-sql-declarations-and-system-tables` 交付并收尾——Iteration 000（含 001-rework 返工轮）Review Result 终态 accepted（`2c6b892`），First Test 在收尾全量回归（Iteration 003：17 批 2800/0/3 + one-shot CLI 端到端 S1–S29）GREEN，MS61 Status: completed（2026-11-30），change 已归档，全文在合并提交 `5713803` 第二父血统（`5713803^2^` = `27bf8df`）。处置指针：fixed → ms61-sql-declarations-and-system-tables（Iteration 000）。

## 证据

- 复现命令：`rtsql :memory: "CREATE TABLE t(a INT, b INT); INSERT INTO t VALUES (1,10),(2,10),(3,20); SELECT COUNT(*) OVER (PARTITION BY b) FROM t"`，输出 `{"columns":["count_star"],"rows":[[3]]}`。
- 来源分析：`.agents/analysis/2026-11-29-engineering-directions-and-user-defined-semantics.md`「功能缺口清单」缺口表的「窗口函数 `OVER`」行。
- 方向条目：`.agents/memory/improvements/I106-window-functions.md`。
