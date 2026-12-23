# 单文件提交 WAL 写盘失败对普通等待者返回成功并按已提交处理

- Status: closed
- Filed: 2026-12-18
- Source: `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`（只读静态审计，采集 revision `6b983a2`；当前 master `f18c6bb` 代码面一致）
- Environment: Linux x86_64（WSL2）。源码与既有测试已核对；未运行动态复现。

## 缺陷描述

预期：`Database::commit` 的持久化承诺要求提交写盘失败被调用方观察到，不得以成功返回并把版本标为已提交。

实际：`WALBuffer::append_commit_and_wait` 对普通等待者恒返回 `Ok(())`（`src/wal/buffer.rs:149-204`）；`flush_locked` 只向检查等待者回写 `write_batch` 实际结果（`:495-535`），普通 waiter 无结果槽；既有测试 `src/wal/buffer.rs:774-799` 锁定该行为，`SNAPSHOT.md:102` 也记载普通等待者恒成功。单文件提交沿用普通等待，与 `Database::commit` 的持久化承诺不一致。组提交已使用 `append_and_wait_checked`。

根因：Confirmed（源码与既有测试）。

## 影响

磁盘满、I/O 失败或写入错误时，单文件显式事务提交可向调用方返回成功并标记 committed，但 WAL 记录未持久化；重开后该事务可能丢失或与运行期观察不一致。调用方无法按错误结果重试或回滚。

## 事件记录

None。只读审计发现，未引发已记录故障。

## 处置

同类排查：Not yet（登记时）。规划提案中归属事务终局与持久化合同阶段（待用户批准后更新为 scheduled → MSxx）。

2026-12-18 用户批准新路线：scheduled → MS70（待实施）。

2026-12-23 关闭（按用户指令；fixed → 提交 `68d4662`，随 MS70 合入 master 的合并提交 `41f4935`，里程碑 `.agents/docs/milestones/MS70-transaction-durability-cancellation.md` Status: completed/Exit criteria）。单文件提交 WAL 写盘失败不再伪装成功：引入失败分类、批回滚与粘性失败（fail-stop），`TransactionManager::commit` 改用 checked 等待与提交确认，仅在 WAL 确认持久后标记提交（Iteration 000 T1）。回归：`tests/commit_failure_test.rs`（8 用例）、`src/wal/buffer.rs` 内联单测与 `tests/wal_buffer_test.rs`。最终树验证：持仓库级排他锁完成 M19 分批全量 19 批 / 208 目标，逐批退出 0、0 failed，合计 3252 passed / 0 failed / 3 ignored，覆盖对账 missing/extra/duplicate 全 0（批次表见 `git show 41f4935^2^:.agents/changes/2026-12-21-ms70-transaction-durability-cancellation/iterations/006-diagnostics-wait-attribution/000-initial.md` Act Response「验证」节）。

## 证据

- `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`「事务生命周期、提交持久化与 DDL」「调用链或数据流」「边界与失败路径」。
- 源码：`src/wal/buffer.rs:149-204`、`:495-535`、`:774-799`；`.agents/docs/SNAPSHOT.md:102`。
- 相邻：MS68 设计若依赖 WAL 等待语义，需以本条合同修复为前置。
