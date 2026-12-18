# I115 自研 RTsql HTTP/JSON Server 协议与客户端

- **方向**：放弃 PostgreSQL/MySQL 协议兼容与现有 PG 协议入口，建立 RTsql 自有 server。第一版使用 HTTPS + HTTP/JSON，查询结果用 NDJSON 流式返回；协议显式定义会话/事务句柄、TTL/空闲超时、断连不自动提交、超时回滚、当前语句取消、提交/回滚幂等及提交完成但响应丢失按已提交处理的语义。协议 v1 携带数据库名、版本协商和列类型元数据及特殊值编码（含 `NaN`/`Inf`、`DECIMAL`/`BLOB`、日期时间）。CLI 增加远程连接模式作为首个客户端，并配套 `curl`/Python/JS 示例。先使用 HTTP/1.1 长连接，批量接口、HTTP/2 或二进制传输仅在测量证明 HTTP/JSON 是主要瓶颈后考虑，认证、事务、错误和会话模型不随之重写。
- **依据**：2026-12-15 用户确认开源通用数据库与三入口方向，决定不做 PostgreSQL/MySQL 兼容、做 RTsql 自己的 server，并接受自研协议意见；分析 `.agents/analysis/2026-12-15-product-direction-and-server-protocol.md` 决策记录 3、4、8 与“判断与建议”。现状 `src/network/handler.rs` 每请求调用 `execute_sql`、无会话事务，`src/network/server.rs` 共享单个 `Arc<Database>`，`src/cli/serve.rs` 单库；PG 协议服务无条件 `AuthenticationOk`、不支持 TLS（`src/network/pg_protocol.rs`），按用户决定退出产品方向。`src/result.rs` 已有 `RowCursor` 可逐批拉取结果；`value_to_json` 当前把 `NaN`/`Inf` 转 `null`、`DECIMAL`/`BLOB` 转字符串。
- **影响**：网络协议模块与连接处理、CLI 远程模式、会话/事务状态服务端化、协议规范与一致性测试、错误/SQLSTATE 映射、流式输出与取消；现有 PG 协议代码及测试在自研协议落地时退出正式入口并清理。协议字段和数据库名选择影响后续多库与服务端配置。
- **状态**：promoted（2026-12-15 用户确认方向，来源分析 `.agents/analysis/2026-12-15-product-direction-and-server-protocol.md`；2026-12-18 用户批准路线，纳入 MS75）
