# 单文件提交 WAL 写盘失败对普通等待者返回成功并按已提交处理

- Status: open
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

## 证据

- `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`「事务生命周期、提交持久化与 DDL」「调用链或数据流」「边界与失败路径」。
- 源码：`src/wal/buffer.rs:149-204`、`:495-535`、`:774-799`；`.agents/docs/SNAPSHOT.md:102`。
- 相邻：MS68 设计若依赖 WAL 等待语义，需以本条合同修复为前置。
