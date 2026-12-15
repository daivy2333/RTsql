# I102 WAL 分段化

- **方向**：预写日志改为固定大小的分段文件加归档目录。它是两件事的前提：真增量备份（只传新段）；不停写的在线备份（备份模式、起点标记、备份期间的 WAL 尾巴）。排在停写备份（I101）之后。
- **依据**：WAL 现在是单个持续增长的文件，checkpoint 时 `rewrite_truncate` 原地截断（`src/wal/writer.rs:207`、`src/wal/checkpoint.rs:366`），`src/wal/` 没有 segment、rotate 或 archive 概念。
- **影响**：WAL 写入与刷盘、checkpoint 的九步重写与截断、恢复的位点过滤、加密库的密封帧与位点、`.checkpoint` 位点文件的语义。跨文件一次提交的恢复决议判定按主库路径直读主库 WAL 查找 `GroupDecision`，分段后查找范围要重新定义。两条后续路径的工作量都没有估算。
- **状态**：proposed（2026-11-29 用户确认登记；未承诺实施、未排期；来源分析 `.agents/analysis/2026-11-29-engineering-directions-and-user-defined-semantics.md`「增量热备」节；未参与 2026-10-19 逐项排序；2026-12-15 用户确认先以服务端进程内停写备份提供基础备份，WAL 分段仅在增量备份、时间点恢复或连续归档需求成立时启动，见 `.agents/analysis/2026-12-15-product-direction-and-server-protocol.md`）
