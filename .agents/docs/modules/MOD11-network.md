# MOD11 网络服务

- **状态**：active
- **路径**：`src/network/`
- **职责**：在 TCP 上提供数据库网络服务端、连接处理与协议编解码。
- **行为**：`Server` 限制并发连接并提供优雅停机令牌；连接处理器按协议解析请求并调用库入口执行 SQL，错误响应按类别携带 SQLSTATE。当前 PostgreSQL 3.0 线协议支持 Simple Query 与 Extended Query（Parse/Bind/Describe/Execute/Sync/Close/Flush、`$N` 参数、预编译语句与 portal 生命周期），同时保留 JSON 协议入口；启动协商 SSL/GSSENC 回 `N`，CancelRequest 关闭连接。当前不执行客户端认证、不支持 TLS。
- **边界**：不实现 SQL 执行、存储或会话事务状态机；协议之外的数据库能力由 MOD01 与 MOD08 提供。
- **关联**：MOD01、MOD08、MOD10
