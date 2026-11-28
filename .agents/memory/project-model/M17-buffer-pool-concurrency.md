# M17 BufferPool 并发模型（DashMap + Miss Semaphore + Per-Page Loading Locks）

- **分类**：architecture
- **范围**：缓存并发与页加载路径
- **不变量**：
  - `pages: DashMap<PageId, Arc<Mutex<PageFrame>>>`——cache hit 路径 lock-free
  - miss Semaphore（16 permits）约束并发页加载总量，防突发 IO 风暴
  - per-page `loading_locks: DashMap<PageId, Arc<tokio::sync::Mutex<()>>>`——同页并发 miss 仅一次 read_page（miss Sem 只限总量，不保证同页 double-check 正确性）
  - 锁顺序约定：`miss_sem.acquire() → loading_lock.lock() → pages.get() → clock_hand.read() → frame.lock()`；同序获取无环，异序可死锁
  - `flush_all` 采用 collect-then-write（不得持分片读锁跨 await 写页）
  - 淘汰保持 clock_hand `RwLock<Vec<PageId>>` 串行淘汰；公开 API 签名不变
- **证据**：`src/storage/buffer_pool.rs`（pages/vis_map/loading_locks 字段与 get_page）
- **状态**：active
