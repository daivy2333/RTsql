# MS78 服务端与组件性能基准基线

- Status: planned
- Outcome: 建立可复现的服务端/组件性能基准，覆盖长驻进程并发查询、并发事务与冲突、批量写入与导入、大结果 NDJSON 流式消费、加密开/关、TLS 开/关、断连与取消；对照 rusqlite + spawn_blocking 报告延迟、吞吐、内存与负载特征；用测量决定批量接口、HTTP/2 或二进制传输是否必要，并更新 README 性能声明。
- Rationale: 定位强调异步与并发优势，但现有基准只有示例与旧对比，HTTP/JSON 开销是否可接受是待验证假设；审计要求性能声明有可复现基线。
- Dependencies: MS75, MS76
- Scope: I120（基准设计、夹具与负载生成；固定环境与可复现命令；库、CLI、server 入口对照；加密与 TLS 场景；结论与协议传输决策记录）；固定基准结果与 README 表述限定，不建立身份证明或 run-id 机制。
- Non-goals: 据此直接实现二进制协议、HTTP/2 或批量接口；CI 流水线（I051 后置）；无测量目标的调优；WAL 分段或加密 KDF 基准（属 I049/I057 既有条目）。
- Stable result: 可用可复现数据回答 HTTP/JSON 开销与并发扩展问题，为后续传输层决策和性能声明提供依据。
- Exit criteria: 基准套件与运行说明提交，重复运行结果稳定并在文档中记录环境、命令与结果；覆盖 I120 列出的场景与对照；给出是否引入批量、HTTP/2 或二进制的测量结论；I120 处置关闭。
- Related changes: None
- Consumes: I120
- Split signals: 若基准暴露 HTTP/JSON 为主要瓶颈，另立传输优化阶段，不在本阶段扩大实现；若 TLS 或加密基准环境不可复现，拆出小场景先测量。
