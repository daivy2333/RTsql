# 旧 PG/JSON 网络服务无认证、TLS 与会话，且帧长与连接队列无界（按方向退役）

- Status: open
- Filed: 2026-12-18
- Source: `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`（只读静态审计，采集 revision `6b983a2`；当前 master `f18c6bb` 代码面一致）；方向来源 `.agents/analysis/2026-12-15-product-direction-and-server-protocol.md`
- Environment: Linux x86_64（WSL2）。源码核对；未运行动态复现。

## 缺陷描述

预期：对外网络入口应具备认证、传输安全与会话管理，并在解析客户端长度/连接请求时有资源上限；旧入口不满足时应关闭而不是暴露。

实际（源码）：
- PG 协议服务无条件 `AuthenticationOk`，对 SSLRequest/GSSENCRequest 回 `'N'`，`CancelRequest` 直接关闭（`src/network/pg_protocol.rs`）；无每连接事务会话与用户身份（`src/network/handler.rs`、`src/network/server.rs`）。
- PG 帧长/负长度直接决定分配，连接队列无界（审计「资源、编码与网络」「边界与失败路径」）。
- 旧 JSON 协议与旧 PG 专属测试仍存在；当前没有认证/TLS/会话。

根因：Confirmed（源码实读）；触发后的运行时消耗未测量。

## 影响

旧 `rtsql serve` 当前仍默认构建且可暴露远程入口；无认证/TLS 加无界解析使远程客户端可未授权访问或耗尽资源。2026-12-15 用户方向决定放弃 PostgreSQL/MySQL 兼容、旧 PG 入口退出并清理，因此本条按“退役删除旧入口与测试”处置，不补 PG 认证/TLS/会话；在新 server 建立前不应作为可用远程入口。

## 事件记录

None。只读审计发现，未引发已记录故障。

## 处置

同类排查：Not yet（登记时）。规划提案中归属自研 Server 协议与旧协议退役阶段（待用户批准后更新为 scheduled → MSxx）；不补 PG 认证/TLS/会话。

2026-12-18 用户批准新路线：scheduled → MS75（按退役删除旧入口处置）。

## 证据

- `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`「资源、编码与网络」「复核后的处置分级与阶段建议」「边界与失败路径」。
- `.agents/analysis/2026-12-15-product-direction-and-server-protocol.md` 决策记录 3、4；`I115`。
- 源码：`src/network/pg_protocol.rs`、`src/network/pg_extended.rs`、`src/network/handler.rs`、`src/network/server.rs`、`src/network/protocol.rs`。
