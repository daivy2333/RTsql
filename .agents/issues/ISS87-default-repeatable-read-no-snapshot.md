# 默认 RepeatableRead 路径不返回快照：未提交写可见、跨语句可见新提交、同事务可见新旧两版

- Status: open
- Filed: 2026-12-18
- Source: `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`（只读静态审计，采集 revision `6b983a2`；当前 master `f18c6bb` 与其代码面一致，其间仅文档提交）
- Environment: Linux x86_64（WSL2）。本条来自只读源码与既有测试核对，未运行动态复现。

## 缺陷描述

预期：README 声明默认隔离级别为 Repeatable Read（`README.md:326`）；默认显式事务应读取一致的 begin 快照，不读到未提交写，也不在同一事务内看到被并发提交改写的新值或同一行新旧两版。

实际（源码与既有测试，Confirmed）：
- `Database::statement_snapshot`（`src/database.rs:1015-1030`）：`RepeatableRead` 返回 `None`，`ReadCommitted` 返回 `Snapshot::statement_view`。
- `DataScanExecutor`/`ScanExecutor` 在无快照时跳过可见性判断或直读当前槽（`src/executor/data_scan.rs:534-554`、`src/executor/scan.rs:110-145`）。
- `TransactionManager::begin` 构造了事务快照（`src/transaction/manager.rs:87-103`），但 `Database::execute_in_tx` 只传 `tx.id()`（`src/database.rs:1441-1447`），执行路径未消费该快照。
- 现有基线测试把该语义锁定为通过条件：`tests/mvcc_tombstone_visibility_test.rs:409-433`（未提交 insert 对默认路径扫描可见）、`tests/tx_statement_test.rs:329-367`（同事务 UPDATE 后 SELECT 同时返回旧值 `a` 和新值 `b`）、`tests/single_writer_guard_test.rs:82-130,202-255`（先 begin 的 tx2 在 tx1 提交后仍写成功并累计至终值 20/30）。

根因：Confirmed（源码与测试，见上）。默认 RR 的快照被创建但未接入执行路径；README 的隔离级别声明与实现矛盾。

## 影响

默认隔离级别下，所有经 `Database::execute_sql`/`execute_in_tx` 的读路径可能读到未提交数据、跨语句看到不同提交状态，或同一事务看到同一行的新旧两个版本；依赖默认隔离保证的调用方得不到隔离承诺。默认级别的并发写并发问题另见 `ISS85`，真实 RR 冲突检测与 MS68 Serializable 合同分开。

## 事件记录

None。2026-12-17 只读审计发现，未引发已记录的用户或数据故障。

## 处置

同类排查：Not yet（登记时）。规划提案中归属默认隔离与并发写正确性阶段（待用户批准后更新为 scheduled → MSxx）。

2026-12-18 用户批准新路线：scheduled → MS69（待实施）。

## 证据

- `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`「隔离与并发」「边界与失败路径」「测试、验证入口与影响面」。
- 源码：`src/database.rs:1015-1030`、`:1441-1447`；`src/transaction/manager.rs:87-103`；`src/executor/data_scan.rs:534-554`；`src/executor/scan.rs:110-145`；`README.md:326`。
- 锁定旧行为的测试：`tests/mvcc_tombstone_visibility_test.rs:409-433`、`tests/tx_statement_test.rs:329-367`、`tests/single_writer_guard_test.rs:82-130,202-255`。
- 查重：现有 Issue 无默认 RR 无快照条目；`ISS70` 记录缺少 Serializable 级别，`ISS85` 记录默认级别并发 auto-commit 写缺陷。
