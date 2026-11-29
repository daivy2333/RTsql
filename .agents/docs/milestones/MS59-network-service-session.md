# MS59 网络服务会话

- Status: ready
- Outcome: `rtsql serve` 提供常驻的网络入口。PG 协议在 Simple Protocol 之外支持 Extended Query，依赖参数绑定和预编译语句的客户端与驱动（含 psql）可以连接并持续使用。
- Rationale: PG 层只有 Simple Protocol，server 保留为库能力、没有 `rtsql serve` 入口。入口子命令和协议扩展共同构成「客户端连得上并持续使用」这一个成果，分开任何一半都不可用。它与命令行会话分属不同入口和故障域（网络协议与连接生命周期），单独验收。建议序在 MS58 之后：性能观察出口先收口，服务进程沿用统一诊断。
- Dependencies: None
- Scope: I071、ISS45。`rtsql serve` 子命令（监听地址、沿用现有打开选项、信号触发的优雅停机）；PG Extended Query（参数绑定、预编译语句与 portal 的生命周期）；错误响应与 SQLSTATE 沿用现有分类；ISS45 修复（Simple Query 路径 Bool 经 JSON 往返保真）。连接间调度沿用现有 Server：每个连接一个任务、共用一个库句柄、按最大连接数限流。
- Non-goals: 以真实 `psql` 客户端做验收（2026-11-27 用户裁定只用 TCP 测试验收）；连接间 FIFO 公平与并发扩容；认证与多用户；服务连接上的附加库会话与跨库查询；跨文件一次提交（I098，MS60）；除 ISS45 Bool 修复外，更换 Simple Protocol 与 JSON 协议的现有行为；REPL 交互。
- Stable result: 有一套已验收的 Extended Query 协议行为和一个常驻入口；Simple Query 的 Bool 保真（ISS45）一并验收。后续服务形态的能力（认证、附加库会话、并发扩容）以它为落点。
- Related changes: None
- Consumes: I071、ISS45
- Split signals: `rtsql serve` 入口与 Extended Query 不能用同一批真实 TCP 连接验收时，分成两个 change，不新编号。连接间调度若要改变引擎的单写者合同，退回范围审议。
