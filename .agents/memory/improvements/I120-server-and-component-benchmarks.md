# I120 服务端与组件并发性能基准基线

- **方向**：建立可复现的服务端/组件性能基准，覆盖长驻进程内并发查询、并发事务与冲突、批量写入/导入、大结果 NDJSON 流式消费、加密开/关、TLS 开/关和客户端断开/取消；对照 `rusqlite` + `spawn_blocking`（及必要的直接库调用）报告延迟、吞吐、内存和负载特征。用测量结果验证 HTTP/JSON 开销是否可接受，并作为批量接口、HTTP/2 或二进制传输的触发依据；README 的性能表述按实际测量限定工作负载。
- **依据**：2026-12-15 用户确认方向；分析 `.agents/analysis/2026-12-15-product-direction-and-server-protocol.md`“HTTP/JSON 性能与二进制协议”条目、假设与验证、补充意见。README 现有基准显示写入与主键点查快于 SQLite，但全表扫描、一次性启动延迟、峰值 RSS 和二进制体积弱于 SQLite；仓库只有 `examples/bench_minimal.rs` 示例；异步优势需要并发负载证明，不能由一次性 CLI 或单线程基准推出。
- **影响**：基准套件与文档、HTTP 协议传输层决策、执行器/网络/事务调优方向、对外性能说明；与 I049（WAL 组提交评估）、I057（加密基准）区分：本条面向服务端/组件并发与协议路径。
- **状态**：promoted（2026-12-15 用户确认方向，来源分析 `.agents/analysis/2026-12-15-product-direction-and-server-protocol.md`；2026-12-18 用户批准路线，纳入 MS78）
