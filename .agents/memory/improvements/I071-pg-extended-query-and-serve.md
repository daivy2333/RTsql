# I071 PG Extended Query 与 serve 子命令复活

- **方向**：随 `rtsql serve` 子命令复活一并评估 PG Extended Query（prepared statement、portal 生命周期）；协议扩展对 server 库能力独立成立。serve 复活定位为 CLI 串行化并发模型（I077）达吞吐天花板后的扩容路径（FIFO 公平 / psql 生态 / 会话连续性需求触发），与串行模型非对立方案。MS59 已把入口与协议扩展纳入路线。
- **依据**：PG 层仅 Simple Protocol，`psql` 及依赖协议扩展的生态工具不可用；server 保留为库能力，无 `rtsql serve` 入口。[CLI 形态差距分析](../analysis/usability-gap-cli-form.md) 主题 3 差距清单「PG Extended Query：对内置 CLI 形态优先级下降（REPL 不需要）；对 psql 生态工具仍有价值」与主题 4 规划输入 3（2026-09-05 用户形态决策：server 代码停止投入，将来可选 `rtsql serve` 复活；原 MS09-T03 移除）。
- **影响**：仅影响 psql 生态消费者；非交互 CLI 形态与嵌入式库用法不受影响。
- **状态**：proposed（2026-11-24 取消暂缓；已由 MS59 纳入路线，未实施；2026-10-19 用户裁定优先级第 28 位）
