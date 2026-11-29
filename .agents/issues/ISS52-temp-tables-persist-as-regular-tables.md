# TEMP 与 TEMPORARY 被忽略，临时表按普通表持久化

- Status: open
- Filed: 2026-11-29
- Source: 外部证据：2026-11-29 用户指令（「iss也可以建立」）。证据来自同日登记 I101–I113 时核对依据的命令行实测
- Environment: Linux x86_64（WSL2），master，revision `7678ad8`；one-shot CLI 的 release 二进制 `target/release/rtsql`（构建于 2026-11-29 14:52，源码介于 `ede3304` 与 `7678ad8` 之间；`src/parser/planner/ddl_dml.rs` 此后未变）；`/tmp` 下的一次性文件库，实验后已删除

## 缺陷描述

预期：引擎不支持的临时表在计划期点名拒绝，不静默降级。`TEMPORARY VIEW` 现在就是这样处理的。

实际：`CREATE TEMP TABLE` 与 `CREATE TEMPORARY TABLE` 建表成功，没有临时语义。表按普通表持久化，跨进程可见。

复现（2026-11-29 实测）：

1. `rtsql new /tmp/<dir>/y.db`
2. `rtsql /tmp/<dir>/y.db "CREATE TEMPORARY TABLE tmp(a INT); INSERT INTO tmp VALUES (1)"`，两条语句都成功。
3. 新进程执行 `rtsql /tmp/<dir>/y.db "SELECT * FROM tmp"`，输出 `{"columns":["a"],"rows":[[1]]}`。

对照：`rtsql /tmp/<dir>/x.db "CREATE TEMP TABLE tmp(a INT)"` 之后，`rtsql schema /tmp/<dir>/x.db` 输出 `CREATE TABLE "tmp" ("a" INTEGER PRIMARY KEY);`。

位置：`src/parser/planner/ddl_dml.rs` 只在视图路径上引用 `temporary`，并拒绝 `TEMPORARY VIEW`（`:1833-1834`）。建表路径 `build_create_table`（`:1255` 起）不读 `CreateTable` 的 `temporary` 字段。根因 Confirmed（静态读码加实测）。

## 影响

用户以为会随会话消失的数据被写进库文件，并跨进程保留。临时表本身未实现，登记为 I111。

## 事件记录

None。没有故障现场，缺陷由命令行探测发现。

## 处置

未处置。在临时表实现（I111）之前，`TEMP` 与 `TEMPORARY` 应点名拒绝，与 `TEMPORARY VIEW` 的现行处理一致。

## 证据

- 来源分析：`.agents/analysis/2026-11-29-engineering-directions-and-user-defined-semantics.md`「功能缺口清单」缺口表的「临时表」行。
- 方向条目：`.agents/memory/improvements/I111-temporary-tables.md`。
