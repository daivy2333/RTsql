# I094 CLI 运行时规格的目标权衡复评

- **方向**：只有实际负载或用户优先目标变化时再评估；先明确时延/RSS/吞吐的接受条件，复用历史对比方法，保留库与网络运行形态的独立要求。本次登记不推翻已验收的多线程选择；即使 current_thread，spawn_blocking 仍可创建阻塞线程，不能承诺整体单线程。
- **依据**：CLI 当前使用多线程 Tokio（`src/main.rs` 的 `#[tokio::main]`）；历史 runtime flavor 评估因 RSS 判据未通过而保留现状，不能把 current_thread 视为尚未试过或已证明全面更优；任务台账 one-shot 阶段记录与 change `ms18-oneshot-fixed-cost` 的设计，均是历史测量，本次未重跑。分配器结论见 change `ms53-system-allocator`，文件 I/O 后端的已交付部分见 change `ms54-dirty-page-batch-io`，未承诺的环复用见 I097（均已收尾，全文在 git 历史中）。
- **影响**：启动时延、常驻内存与长任务吞吐可能需要不同取舍。
- **状态**：proposed（2026-10-18 用户接受复评方向，未承诺实施；2026-10-19 用户裁定优先级第 44 位）
