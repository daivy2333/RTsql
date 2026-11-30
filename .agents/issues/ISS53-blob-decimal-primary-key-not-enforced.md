# BLOB 与 DECIMAL 主键不生效，重复值可以插入

- Status: closed
- Filed: 2026-11-29
- Source: 外部证据：2026-11-29 用户指令（「iss也可以建立」）。证据来自同日登记 I101–I113 时核对依据的命令行实测，以及来源分析在先的静态核对
- Environment: Linux x86_64（WSL2），master，revision `7678ad8`；one-shot CLI 的 release 二进制 `target/release/rtsql`（构建于 2026-11-29 14:52，源码介于 `ede3304` 与 `7678ad8` 之间；`src/parser/planner/ddl_dml.rs`、`src/executor/value.rs` 此后未变）；库为 `:memory:`

## 缺陷描述

预期：显式声明的 `PRIMARY KEY` 要么被强制执行，要么在计划期点名拒绝。`src/parser/planner/ddl_dml.rs:1382-1387` 的注释写明，`NON-INTEGER PRIMARY KEY` 这条拒绝就是为了拦住「接受但从不执行」的主键。

实际：拒绝条件对 `Decimal` 与 `Blob` 开了例外（`src/parser/planner/ddl_dml.rs:1390-1394`），这两类主键可以声明，但值不产生键（`src/executor/value.rs:403` `to_key`），唯一性不检查。

复现（2026-11-29 实测）：

- `rtsql :memory: "CREATE TABLE d(b BLOB PRIMARY KEY); INSERT INTO d VALUES (X'01'); INSERT INTO d VALUES (X'01'); SELECT COUNT(*) FROM d"`，输出 `{"columns":["count_star"],"rows":[[2]]}`。
- `CREATE TABLE n(d DECIMAL(10,2) PRIMARY KEY)`，两次插入 `1.5` 之后 `COUNT(*)` 同样是 2。

对照：`CREATE TABLE t(a TEXT PRIMARY KEY)` 报 `Unsupported constraint: NON-INTEGER PRIMARY KEY`（0A000）。

来历：例外由 2026-11-14 的提交 `415f0b5`（「让 NUMERIC、字节别名和 BLOB 主键沿用已有类型规则」）引入。`tests/decimal_blob_test.rs:453-476` `blob_primary_key_is_reachable` 断言声明 BLOB 主键后值不产生键，把现状固定成了合同。根因 Confirmed；例外的原始意图 Unconfirmed，提交标题之外的理由没有记录。

## 影响

声明了主键的表可以存入重复主键。让非 INT 类型可作键需要先做键编码，登记为 I107。

## 事件记录

None。没有故障现场，缺陷由静态核对与命令行探测发现。

2026-11-30 修复收尾：缺陷经 change `ms61-sql-declarations-and-system-tables` Iteration 000 T4 修复——`BLOB` 与 `DECIMAL` 主键并入既有 `NON-INTEGER PRIMARY KEY`（0A000）拒绝（例外分支删除，键编码缺位前保持拒绝），`tests/decimal_blob_test.rs` 合同测试同步改写为拒绝断言；交付提交 `3cce00b`（含 rework 轮），Review Result 终态 accepted（`2c6b892`）。

## 处置

未处置，需要用户决定：像 TEXT 一样拒绝，或把键做出来（I107）。两条路都要改 `tests/decimal_blob_test.rs:453-476`。

2026-11-30 关闭（用户 goal 指令，autopilot 派发 experience-recorder 执行）：修复由 change `ms61-sql-declarations-and-system-tables` 交付并收尾——Iteration 000（含 001-rework 返工轮）Review Result 终态 accepted（`2c6b892`），First Test（改写后的合同测试）在收尾全量回归（Iteration 003：17 批 2800/0/3 + one-shot CLI 端到端 S1–S29）GREEN，MS61 Status: completed（2026-11-30），change 已归档，全文在合并提交 `5713803` 第二父血统（`5713803^2^` = `27bf8df`）。处置指针：fixed → ms61-sql-declarations-and-system-tables（Iteration 000）。

## 证据

- 引入例外的提交：`git log -S"ColumnType::Decimal { .. } | ColumnType::Blob" -- src/parser/planner/ddl_dml.rs`，命中 `415f0b5`。
- 来源分析：`.agents/analysis/2026-11-29-engineering-directions-and-user-defined-semantics.md`「点名拒绝的放开评估」节。
- 方向条目：`.agents/memory/improvements/I107-non-int-key-encoding.md`。
