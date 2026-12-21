# 默认 RepeatableRead 路径不返回快照：未提交写可见、跨语句可见新提交、同事务可见新旧两版

- Status: closed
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

2026-12-21 关闭：已修复 → change `2026-12-21-ms69-default-isolation-concurrency`，合并提交 `1bcb203`。

- 修复提交与改动面：`966a071`（Iteration 000 T1/T2）修改 `src/database.rs::statement_snapshot`（master `:1059-1067`），默认 RR 显式事务返回 `tx_snapshot`、auto-commit 返回 `statement_view`；`src/transaction/snapshot.rs` 增加 `statement_view` 构造/标志（`:47`,`:68`）区分 RC 语句视图与事务 begin 快照；`src/executor/{data_scan,insert,update,delete,upsert}.rs` 与 `src/pipeline.rs` 将快照穿线到扫描/索引/DML 读路径并实现过期写 40001/毒化，`src/storage/buffer_pool.rs:458-470` 移除 `all_visible` 跨快照快速跳过；`436b174`（Iteration 000 Cycle 001 T2-R1）在 `src/pipeline.rs` 将路由参与库 40001 传播毒化主事务；`1979fbe`（Iteration 002 T7，ISS110）与 `46d7476`（Iteration 004 T11，ISS112）分别补齐打开期 tx-id 水位与恢复期提交头回填，闭合默认 RR 快照的可见性边界。
- 复现/回归用例与结果：`tests/default_isolation_test.rs` 14 用例（begin 快照跨提交 `:107`、同事务仅新版本 `:166`、点查/扫描一致 `:200`、begin 后新插入行不可见 `:248`、auto-commit 排除未提交/见已提交 `:289`/`:312`、过期写 40001 与毒化/游标/COMMIT `:373-634`、直接回滚后排队 `:735`、路由参与库毒化 `:903`）：T1 RED 0/6 → GREEN 6/0；T2 RED 8/5 → GREEN 13/0；T2-R1 RED 0/1 → GREEN 1/0，整目标 14/0/0。基线改写：`tests/mvcc_tombstone_visibility_test.rs::default_path_uncommitted_insert_is_invisible`（`:415`）、`tests/tx_statement_test.rs::in_tx_select_after_update_yields_new_version_only`（`:333`）、`tests/serializable_isolation_test.rs::repeatable_read_keeps_begin_snapshot`（`:272`）/`repeatable_read_reports_serialization_failure_for_stale_write`（`:755`）、`tests/single_writer_guard_test.rs::concurrent_begin_write_observation`（`:98`）/`second_write_tx_times_out_to_database_locked`（`:182`）/`second_write_tx_queues_until_first_commits`（`:242`）。
- 相关验证记录：T1 GREEN `default_isolation_test` 6、`mvcc_tombstone_visibility_test` 11、`tx_statement_test` 21、`serializable_isolation_test` 18；T2 GREEN `default_isolation_test` 13、`serializable_isolation_test` 18、`single_writer_guard_test` 18（T9 后 master `serializable_isolation_test` 为 19 用例）；最终树 T8 M19 18 批全量 3186 passed / 0 failed / 3 ignored、覆盖对账 0/0/0；相关批次 B05（`default_isolation_test` 等）123/0/0、B14（`serializable_isolation_test`/`single_writer_guard_test`）174/0/0、B16（`tx_statement_test`/`version_chain_test`）168/0/0、B09（`mvcc_tombstone_visibility_test`/`mvcc_*`）83/0/0、B02（`caller_operation_test` 等）107/0/0。

## 证据

- 合入后关闭证据（master `1bcb203`，代码/测试/README/benches 树与 Review accepted 的 `79db1c8` 无差异）：`src/database.rs:1059-1078`；`src/transaction/snapshot.rs:47,68`；`src/executor/insert.rs:160,232`、`src/executor/data_scan.rs:358,467-471`；`src/storage/buffer_pool.rs:458-470`；`tests/default_isolation_test.rs`（14 用例）；`tests/tx_statement_test.rs:333`、`tests/mvcc_tombstone_visibility_test.rs:415`、`tests/serializable_isolation_test.rs:272,755`、`tests/single_writer_guard_test.rs:98,182,242`；change 产物：`git show 1bcb203^2^:.agents/changes/2026-12-21-ms69-default-isolation-concurrency/iterations/000-default-rr-contract/000-initial.md`「Act Response」「Plan Review」、`iterations/000-default-rr-contract/001-rework.md`「Act Response」「Plan Review」、`iterations/004-iss112-committed-tombstone-recovery/000-initial.md`「验证」「Plan Review」（`1322cb0` 判 accepted）。

- `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`「隔离与并发」「边界与失败路径」「测试、验证入口与影响面」。
- 源码：`src/database.rs:1015-1030`、`:1441-1447`；`src/transaction/manager.rs:87-103`；`src/executor/data_scan.rs:534-554`；`src/executor/scan.rs:110-145`；`README.md:326`。
- 锁定旧行为的测试：`tests/mvcc_tombstone_visibility_test.rs:409-433`、`tests/tx_statement_test.rs:329-367`、`tests/single_writer_guard_test.rs:82-130,202-255`。
- 查重：现有 Issue 无默认 RR 无快照条目；`ISS70` 记录缺少 Serializable 级别，`ISS85` 记录默认级别并发 auto-commit 写缺陷。
