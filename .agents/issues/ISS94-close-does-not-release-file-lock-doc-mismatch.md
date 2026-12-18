# close() 不显式释放文件锁，README 的释放锁描述与实现不符

- Status: open
- Filed: 2026-12-18
- Source: `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`（只读静态审计，采集 revision `6b983a2`；当前 master `f18c6bb` 代码面一致）
- Environment: Linux x86_64（WSL2）。源码与 README 核对；未运行动态复现。

## 缺陷描述

预期：README 描述 `close()` 释放文件锁；调用方在 `close().await` 完成后应能按文档获得锁已释放的保证。

实际：`close()`（`src/database.rs:1528-1534`）只执行 checkpoint 与 WAL shutdown，不显式释放文件锁；锁随文件句柄引用释放，`README.md:382` 的 "release the file lock" 与实现不符。

根因：Confirmed（源码与文档）。

## 影响

调用方按 README 依赖 `close()` 作为锁释放点，实际依赖内部引用计数 drop；句柄未完全释放时可能误判锁已释放。影响 CLI/服务停机与并发访问文档合同。

## 事件记录

None。只读审计发现，未引发已记录故障。

## 处置

同类排查：Not yet（登记时）。规划提案中归属事务终局与持久化合同阶段（待用户批准后更新为 scheduled → MSxx）。

2026-12-18 用户批准新路线：scheduled → MS70（待实施）。

## 证据

- `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`「事务生命周期、提交持久化与 DDL」「边界与失败路径」。
- 源码：`src/database.rs:1528-1534`；`README.md:382`。
