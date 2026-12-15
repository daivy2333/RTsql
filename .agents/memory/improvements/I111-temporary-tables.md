# I111 临时表

- **方向**：会话级临时表：会话结束即清理，不写入目录。
- **依据**：未实现。现状是 `TEMP` 与 `TEMPORARY` 被静默忽略：表按普通表持久化，新进程能读到其中的行（2026-11-29 实测）。交互会话与网络服务会话已随 MS58、MS59 交付，临时表在这两种形态下才有使用场景。
- **影响**：会话级表空间、与目录和缓冲池的隔离、checkpoint 与恢复不涉及临时表。`TEMP` 被静默忽略属于错误面缺陷，登记为 ISS52，不在本条范围。优先级低。
- **状态**：proposed（2026-11-29 用户确认登记；未承诺实施、未排期；来源分析 `.agents/analysis/2026-11-29-engineering-directions-and-user-defined-semantics.md`「点名拒绝的放开评估」节；未参与 2026-10-19 逐项排序；2026-12-15 用户确认功能最终全量，临时表排在触发器之前，见 `.agents/analysis/2026-12-15-product-direction-and-server-protocol.md`）
