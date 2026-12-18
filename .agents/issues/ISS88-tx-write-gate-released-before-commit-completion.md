# 显式事务写闸门在提交/回滚真正完成前释放，其他写者可进入提交窗口

- Status: open
- Filed: 2026-12-18
- Source: `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`（只读静态审计，采集 revision `6b983a2`；当前 master `f18c6bb` 代码面一致）
- Environment: Linux x86_64（WSL2）。源码路径已核对；运行时窗口故障形态与频率未动态复现。

## 缺陷描述

预期：显式事务独占写闸门应持至提交或回滚的可见性/持久化结果确定后被释放，或至少在释放前完成版本提交标记与活跃集移除；其他写者不得在事务终结前进入。

实际（源码路径，Confirmed）：`commit_dispatch` 在进入任何可失败操作前先 `take_in_tx_participants` 并 `release_tx_write_guards_for`（`src/database.rs:1145-1160`）；`rollback` 也在入口释放 guard（`src/database.rs:1395-1408`）。真正的单文件提交发生在 `TransactionManager::commit`（`src/transaction/manager.rs:110-149`）：写 `CommitTxn`、等待持久化、标 committed、移出活跃集、清 `tx_versions`。显式事务首写取独占并在 `src/database.rs:1930-1940` 登记，但释放发生在这些步骤之前。

根因：Confirmed（源码实读：guard 生命周期与提交流程顺序解耦）。实际运行时另一写者插入窗口后的故障形态与频率为 Inferred，审计未动态复现。

## 影响

等待中的写者可能在旧事务提交/回滚的持久化与可见性更新完成前取得写权限，依赖提交顺序的隔离、恢复与冲突判定可能基于未完成的账面；与 `ISS85`（默认 auto-commit 共享闸门）、MS68 Serializable 的延迟释放设计相邻但独立。

## 事件记录

None。只读审计发现，未引发已记录故障。

## 处置

同类排查：Not yet（登记时）。规划提案中归属事务终局与持久化合同阶段（待用户批准后更新为 scheduled → MSxx）。

2026-12-18 用户批准新路线：scheduled → MS70（待实施）。

## 证据

- `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`「隔离与并发」「调用链或数据流」「边界与失败路径」。
- 源码：`src/database.rs:1145-1160`、`:1395-1408`、`:1930-1940`；`src/transaction/manager.rs:110-149`；`src/pipeline.rs:1710-1744`。
- 相关已登记项：`ISS85`、`ISS86`；MS68 设计中的 Serializable 闸门延迟释放约定。
