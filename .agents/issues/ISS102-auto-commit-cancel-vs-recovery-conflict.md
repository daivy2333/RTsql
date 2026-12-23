# auto-commit 提交在 CommitTxn 已持久化后、活跃集移除前取消时，回收写 AbortTxn 与恢复优先 committed_tx_ids 可能结论相反

- Status: closed
- Filed: 2026-12-18
- Source: `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`（只读静态审计，采集 revision `6b983a2`；当前 master `f18c6bb` 代码面一致）
- Environment: Linux x86_64（WSL2）。源码路径已核对；未动态复现取消竞态。

## 缺陷描述

预期：auto-commit 语句 future 被丢弃（取消）时，运行期结论与重开恢复结论一致：`CommitTxn` 持久化前取消不提交；持久化后取消视为已提交，不得再被回收路径回滚。

实际（源码推断，Unconfirmed）：auto-commit 提交在 `CommitTxn` 持久化后、活跃集移除前被取消时，`reclaim_implicit_tx`（`src/database.rs:1225-1235`）可能写 `AbortTxn`，而恢复流程优先 `committed_tx_ids`；运行期与重开结论可能相反。审计将该项标为「源码路径确定但实际运行时故障形态未复现」的推断。

根因：Unconfirmed（源码推断，未动态复现）；位置涉及 `src/database.rs:1225-1235`、`src/transaction/manager.rs:110-149` 与 WAL 恢复 `committed_tx_ids` 判定。

## 影响

被取消的 auto-commit 语句可能在当前进程内被当作未提交/回滚，但重开后 WAL 恢复又把它当作已提交；调用方无法依赖取消语义，数据与索引可见性可能前后不一致。与 SSR/取消合同和 `ISS93` 的终局语义相关。

## 事件记录

None。只读审计发现，未引发已记录故障。

## 处置

同类排查：Not yet（登记时）。规划提案中归属事务终局与持久化合同阶段（待用户批准后更新为 scheduled → MSxx）；修复前先补确定性复现。

2026-12-18 用户批准新路线：scheduled → MS70（待实施，先补确定性复现）。

2026-12-23 关闭（按用户指令；fixed → 提交 `85bb14e`，随 MS70 合入 master 的合并提交 `41f4935`，里程碑 `.agents/docs/milestones/MS70-transaction-durability-cancellation.md` Status: completed/Exit criteria）。auto-commit 取消与恢复判定一致：提交点与 `WALBuffer::enqueue_commit_checked` 原子入队对齐，入队前取消不产生 `CommitTxn` 且句柄 Drop 登记 abandoned，入队后同步切阶段、disarm 并移入独立终局任务（调用方 future 取消只放弃等待、终局不随取消中止），回收只作用于 Active 阶段、不再对已持久提交写 `AbortTxn`，运行期结论与崩溃重开恢复一致（Iteration 002 T5）。回归：`tests/commit_cancellation_test.rs`、`src/transaction/commit_window.rs` 内联取消窗口用例与 `tests/commit_failure_test.rs`。最终树验证：持仓库级排他锁完成 M19 分批全量 19 批 / 208 目标，逐批退出 0、0 failed，合计 3252 passed / 0 failed / 3 ignored，覆盖对账 missing/extra/duplicate 全 0（批次表见 `git show 41f4935^2^:.agents/changes/2026-12-21-ms70-transaction-durability-cancellation/iterations/006-diagnostics-wait-attribution/000-initial.md` Act Response「验证」节）。

## 证据

- `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`「隔离与并发」「边界与失败路径」「推断」。
- 源码线索：`src/database.rs:1225-1235`；`src/transaction/manager.rs:110-149`；恢复判定 `committed_tx_ids`（`src/wal/recovery.rs`）。
- 未确认项：取消竞态的实际可复现条件、频率与持久化结果。
