# M13 异步执行原则

- **分类**：runtime
- **范围**：async 代码风格
- **不变量**：
  - async 路径不持 `std::sync::Mutex` 跨 `.await`
  - 闭包内禁止 `.await`（FnOnce 非 async 编译期强制）
  - BufferPool 闭包内禁止递归调用其他 BufferPool 方法
  - BTree 写操作通过 `BTree::from_root()` + `spawn_blocking` 隔离
- **证据**：`src/storage/buffer_pool.rs`, `src/storage/btree/btree.rs`
- **状态**：active
