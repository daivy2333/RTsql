# MS75 自研 Server 协议、会话事务与旧协议退役

- Status: planned
- Outcome: 回环地址可运行自研 RTsql server v1：HTTPS + HTTP/JSON，查询结果 NDJSON 流式返回；显式会话/事务句柄、TTL/空闲超时、断连不自动提交、超时回滚、当前语句取消、提交/回滚幂等与提交完成但响应丢失按已提交处理；CLI 远程模式和 curl/Python/JS 示例可驱动；旧 PG/JSON 网络入口与协议测试退出。
- Rationale: 2026-12-15 方向确定放弃 PG/MySQL 兼容，自研 HTTP/JSON server 为第一版；现有 PG 服务无认证/TLS/会话且帧长与队列无界（ISS103），需要退役；协议与会话事务语义必须先于多用户权限和多库管理。
- Dependencies: MS70, MS71, MS72
- Scope: I115（协议规范单一来源、版本协商、数据库名、列类型元数据与 JSON/NDJSON 特殊值编码 NULL、NaN/±Inf、DECIMAL、BLOB、DATE/TIMESTAMP、64 位整数；会话与事务句柄、TTL、取消、幂等与结果保留；HTTP 长连接、流式背压；CLI 远程模式与示例；一致性测试）；ISS103（退役旧 PG/JSON serve、旧协议与旧测试，不补 PG 认证/TLS/会话）；基本请求与连接资源上限；真实回环协议测试入口。
- Non-goals: 用户、角色、权限、TLS 强制与审计（MS76）；多库注册表与运行管理面（MS77）；服务端性能基准与传输层选择（MS78）；行级安全；需要外部 SDK 的二进制协议。
- Stable result: 新 server 协议与会话事务合同可运行、可回归，旧不安全网络入口退出；后续身份权限与多库管理只做增量。
- Exit criteria: 真实回环 HTTPS/JSON+NDJSON 垂直切片通过协议、类型、错误、流式、取消、断连与幂等用例；事务结果与引擎终局合同一致；CLI 远程与示例真实调用成功；旧 PG/JSON 入口与测试删除；I115 与 ISS103 处置关闭；受影响回归集按 M19 通过。
- Related changes: None
- Consumes: I115、ISS103
- Split signals: 若协议/类型规范与会话事务句柄无法在单阶段稳定，可拆为协议与类型、会话事务与幂等两阶段；若验收需要非回环网络或 TLS，先完成 MS76 的认证与 TLS；旧协议测试清理若牵涉大量历史夹具可单独收尾。
