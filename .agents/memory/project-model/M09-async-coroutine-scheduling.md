# M09 异步协程驱动调度核心

- **分类**：runtime
- **范围**：整个 I/O 与执行模型
- **不变量**：
  - Tokio 多线程 scheduler 作为无栈协程运行时
  - 阻塞 I/O 通过 `spawn_blocking` 隔离（如 BTree 写操作）
  - async 路径不持 `std::sync::Mutex` 跨 `.await`
- **证据**：`Cargo.toml`（tokio features）, `src/storage/btree/btree.rs`
- **状态**：active
