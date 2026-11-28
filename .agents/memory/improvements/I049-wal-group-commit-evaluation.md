# I049 现有 WAL 组提交收益评估

- **方向**：只在实际存在同一数据库实例内并发提交、且 fsync 是瓶颈时，评估现有 `WALBuffer::append_commit_and_wait`、后台 `do_flush` 与 `WalWriter::write_batch` 的合并率、等待与吞吐；不重复建设已存在的组提交设施。串行 one-shot 场景下不新增入口，ms47-typed-batch-write 已裁定不新增写入口。
- **依据**：2026-10-18 静态核对 `src/wal/buffer.rs`、`src/wal/writer.rs`、`src/transaction/manager.rs`，本次未测量多事务合并率；`TransactionManager::commit` 已等待持久化通知。原登记理由「缺少组提交」与当前代码事实不符，本条改为「已有设施是否值得评估」。
- **影响**：同实例并发提交场景下的 fsync 瓶颈与等待开销；串行 one-shot 形态无收益。
- **状态**：proposed（2026-11-24 用户取消暂缓，纳入候选。未承诺实施、未排期；同实例并发提交出现之前没有可评估的组提交收益）
