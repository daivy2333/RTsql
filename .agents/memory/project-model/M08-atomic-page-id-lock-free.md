# M08 AtomicPageId 无锁访问

- **分类**：architecture
- **范围**：B-Tree 根节点访问
- **不变量**：B-Tree 根页 ID 经 `AtomicU64::load(Acquire)` 异步无锁读取；async 路径 SHALL NOT 用 `std::sync::RwLock` 保护根页指针（避免跨 await 死锁）
- **证据**：`src/storage/btree/index_manager.rs`
- **状态**：active
