# 未决组提交的等待超时被丢弃，checkpoint/close 静默跳过并返回成功，shutdown 不传播刷盘失败

- Status: open
- Filed: 2026-12-18
- Source: `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`（只读静态审计，采集 revision `6b983a2`；当前 master `f18c6bb` 代码面一致）
- Environment: Linux x86_64（WSL2）。源码与既有测试核对；未运行动态复现。

## 缺陷描述

预期：组提交未决或刷盘失败时，调用方能够区分已完成与未完成/未知，并按明确错误或状态处理；`checkpoint`/`close` 的成功返回应代表真正完成（或显式报告跳过与原因）。

实际：
- `wait_group_members_resolved` 最多轮询 5 秒并丢弃超时结果（`src/database.rs:522-545`）；调用点 `:1191-1196` 仍返回 `Ok` 并尝试自动 checkpoint。
- `checkpoint_under_session_gate` 在存在未决组时返回 `Ok(())` 并跳过九步（`src/database.rs:1616-1618`），测试已锁定；`backup_to` 对未决组显式拒绝。跳过本身是保护组恢复证据的安全门控，但返回值无法区分完成与跳过。
- `shutdown` 不传播 WAL flush 失败（审计「边界与失败路径」记录）。

根因：Confirmed（源码与既有测试）。结果类型/处理路径未区分未完成的持久化状态。

## 影响

调用方可能认为多文件事务已提交或 checkpoint/close 已持久化，但成员事务未收敛或刷盘失败；后续备份、重开或恢复可能与调用方观察不一致。服务端优雅停机与备份管理依赖明确的终局语义。

## 事件记录

None。只读审计发现，未引发已记录故障。

## 处置

同类排查：Not yet（登记时）。规划提案中归属事务终局与持久化合同阶段（待用户批准后更新为 scheduled → MSxx）。

2026-12-18 用户批准新路线：scheduled → MS70（待实施）。

## 证据

- `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`「隔离与并发」「事务生命周期、提交持久化与 DDL」「调用链或数据流」「边界与失败路径」。
- 源码：`src/database.rs:522-545`、`:1191-1196`、`:1616-1618`；`src/transaction/group.rs:185-229`。
- 相邻：MS60 组提交协议合同；`ISS86`（组提交成员账目残留）。
