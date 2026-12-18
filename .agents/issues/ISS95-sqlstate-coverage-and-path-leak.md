# SQLSTATE 分类覆盖不全，部分错误文案携带本地路径或页号

- Status: open
- Filed: 2026-12-18
- Source: `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`（只读静态审计，采集 revision `6b983a2`；当前 master `f18c6bb` 代码面一致）
- Environment: Linux x86_64（WSL2）。源码核对；未运行动态复现。

## 缺陷描述

预期：客户端可依据 SQLSTATE 分类处理主要错误类别；面向远程客户端/协议的错误文案不泄露服务器本地文件路径或页号。

实际：
- `storage_error_sqlstate`（`src/pipeline.rs:2310-2322`）只映射 `53200`、`23514`、`23503`、`2BP01`；`DuplicateKey`、`KeyNotFound`、非空、类型门、锁等待、事务、组提交、备份、dump 等错误为 `None`。
- 部分错误文案携带本地路径或页号（审计「资源、编码与网络」）。
- `SqlError` 定义在 `src/result.rs:35-43`，错误分类与客户端消息脱敏未形成统一合同。

根因：Confirmed（源码实读）。

## 影响

调用方与 CLI 只能按错误文本判别唯一性冲突、锁等待、事务失败等常见错误，无法稳定重试或返回协议错误码；错误信息中的本地路径/页号在自研 server 远程访问中构成信息泄露风险，也是新 server 错误合同的直接前置。

## 事件记录

None。只读审计发现，未引发已记录故障。

## 处置

同类排查：Not yet（登记时）。规划提案中归属显式事务 DDL 与错误合同阶段（待用户批准后更新为 scheduled → MSxx）。

2026-12-18 用户批准新路线：scheduled → MS71（待实施）。

## 证据

- `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`「资源、编码与网络」「边界与失败路径」。
- 源码：`src/pipeline.rs:2310-2322`；`src/result.rs:35-43`。
- 关联：`ISS85`（并发的唯一键拒绝无 SQLSTATE）；新 server 协议方向 I115。
