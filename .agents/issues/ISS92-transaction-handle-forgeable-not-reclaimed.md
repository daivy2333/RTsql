# Transaction 句柄可伪造、按值消费且无 Drop，失败或取消后活跃事务与写闸门残留

- Status: closed
- Filed: 2026-12-18
- Source: `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`（只读静态审计，采集 revision `6b983a2`；当前 master `f18c6bb` 代码面一致）
- Environment: Linux x86_64（WSL2）。源码与 API 形态核对；未运行动态复现。

## 缺陷描述

预期：事务句柄只能由当前库的活动事务持有；事务在失败、取消或句柄被丢弃时有明确回收路径，不留下活跃集条目或写闸门。

实际（源码）：
- `Transaction::new`（`src/transaction/manager.rs:33`）与 `Snapshot::new`（`src/transaction/snapshot.rs:27`）公开；`execute_in_tx`、`commit`、`rollback` 只取 `tx.id()`（`src/database.rs:1441-1447`），不校验事务是否活跃、属于当前库或未被消费。
- `commit(tx)`/`rollback(tx)` 按值消费句柄且 `Transaction` 无 `Drop`；失败或取消后句柄丢失，活跃事务、`tx_versions` 账面与写闸门可能残留。
- `begin()` 恒返回 `Ok`（无失败分支）；`TransactionState::Committed/Aborted` 无赋值点（死状态）。

根因：Confirmed（公开构造入口与缺少校验/回收路径）；失败或取消后的具体残留行为未动态复现（Inferred）。

## 影响

调用方可用任意 id 伪造事务或误用其他事务句柄；持有事务的 future 被取消或提交/回滚返回错误后，调用方无法再回收事务资源，后续写者可能被写闸门或活跃事务账面阻塞。库 API 稳定性与 server 会话生命周期依赖该合同。

## 事件记录

None。只读审计发现，未引发已记录故障。

## 处置

同类排查：Not yet（登记时）。规划提案中归属事务终局与持久化合同阶段（待用户批准后更新为 scheduled → MSxx）。

2026-12-18 用户批准新路线：scheduled → MS70（待实施）。

2026-12-23 关闭（按用户指令；fixed → 提交 `85bb14e`，随 MS70 合入 master 的合并提交 `41f4935`，里程碑 `.agents/docs/milestones/MS70-transaction-durability-cancellation.md` Status: completed/Exit criteria）。`Transaction` 改为私有构造不可伪造，借用与消费入口校验 owner 与活跃阶段（`InvalidHandle`/`ForeignTransaction`/`NotActive`），拒绝伪造、跨库与失效句柄且零副作用；失败与取消路径经 Drop/RAII 登记 abandoned，由下一触发点回收活跃集、`tx_versions` 与写闸门；移除无赋值点的 `TransactionState` 死状态（Iteration 002 T4）。回归：`tests/explicit_tx_test.rs`（`foreign_and_cross_db_handle_rejected_without_side_effects` 与 dropped explicit tx 回收用例）及 `src/database.rs` 内联单测。最终树验证：持仓库级排他锁完成 M19 分批全量 19 批 / 208 目标，逐批退出 0、0 failed，合计 3252 passed / 0 failed / 3 ignored，覆盖对账 missing/extra/duplicate 全 0（批次表见 `git show 41f4935^2^:.agents/changes/2026-12-21-ms70-transaction-durability-cancellation/iterations/006-diagnostics-wait-attribution/000-initial.md` Act Response「验证」节）。

## 证据

- `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`「事务生命周期、提交持久化与 DDL」「边界与失败路径」。
- 源码：`src/transaction/manager.rs:33`；`src/transaction/snapshot.rs:27`；`src/database.rs:1441-1447`。
- 查重：现有 Issue 无 Transaction 句柄生命周期条目。
