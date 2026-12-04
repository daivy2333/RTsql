# M10 MVCC 可见性语义

- **分类**：domain
- **范围**：事务隔离
- **不变量**：
  - 隔离级别：Repeatable Read（默认，`Database::open` 行为与历史逐字节等价）+ Read Committed（`Database::open_with_isolation` 语句级已提交视图）；Serializable 经用户 2026-12-04 批准立项交付（MS68 可串行化隔离，消耗 ISS70），交付前仍只提供 RR / RC 两级，交付后更新本条
  - 读路径先查页级 `PageVisibilityInfo` 摘要（min_create_tx_id + all_visible），再回退到逐行 VersionHeader 检查
  - 不可见版本沿 `VersionHeader.next_version` 链查找
  - 事务 ID 全局 AtomicU64 单调递增分配，无锁
  - 纯内存优化，崩溃后自动降级为逐行检查（正确性不受影响）
- **证据**：`src/storage/page_visibility.rs`, `src/transaction/snapshot.rs`, `src/transaction/mod.rs`（IsolationLevel）；serializable 立项见 `.agents/docs/milestones/MS68-serializable-isolation.md`
- **状态**：active
