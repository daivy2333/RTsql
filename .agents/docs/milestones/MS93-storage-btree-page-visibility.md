# MS93 存储 BTree 与页可见性

- Status: planned
- Outcome: MOD05 storage 的 BTree 抽象有序多重映射与页可见性快速路径具有 Lean 模型与定理：插入/精确删除/按键查询/全扫描与 `Key ↦ RowId` 多重集模型一致，分裂/合并/再分配保持多重集、全序与容量界，页可见性摘要快速路径判定与事务可见性等价且未知最小值回退逐行；与属性测试和 BTree/可见性测试对齐。
- Rationale: BTree 与页可见性是存储模块的第二组独立成果，依赖 MS88 的 Key/格式契约与 MS90 的事务可见性契约；其故障域是抽象数据结构与可见性快速路径，区别于字节编解码。
- Dependencies: MS82, MS88, MS90
- Scope: `Formal.Storage` 高级部分：`btree_ordered_multimap_model`（`insert`/`delete_exact`/`search_all`/`scan_all` 与多重集模型、同键顺序、`delete_exact` 不存在错误且状态不变、split/merge/redistribute 保持条目多重集与有序性、最小占用以 `MIN_KEYS = 46` 为权威常量且不引入不成立的全局节点最小占用声明）、`page_visibility_fast_path_soundness`（`min_create_tx_id` 为页内最小创建 id 时 `all_invisible_for` 与逐行可见性判定一致，未知时返回 false 回退）；覆盖与 MS90 快照可见性规则、MS88 Key 序的交互。对齐 `tests/structural_property_test.rs` 的 BTreeMap 模型、`tests/btree_test.rs`、`tests/btree_split_test.rs`、`tests/btree_merge_test.rs` 与页可见性相关场景测试。
- Non-goals: 物理页分裂/合并实现细节与 BufferPool/I/O、并发锁与调度、目录/元组编解码（MS88）、事务快照/会话状态机本身（MS90）、实际索引键派生评估材料作为生产 oracle；Rust 产品行为修改（对齐发现的缺陷按 M20 流程另行登记与承载）。
- Stable result: BTree 抽象语义与页可见性快速路径契约稳定可验证，索引与扫描路径后续变更拥有独立模型回归落点。
- Exit criteria: 两组定理全部证明，无 `sorry`/`admit`/未批准 `axiom`；BTree 模型对空树、重复键、不存在删除、分裂/合并边界与容量界有反例/见证；页可见性快速路径对未知最小 id、空页/全不可见/部分可见边界有验证；属性测试与对应 Rust 测试通过；README 记录最小占用常量权威来源、不声称每步删除后所有节点最小占用、索引键评估测试不作 oracle。验证：受影响目标局部构建 `lake build Formal.Storage`（完整模块目标）；完整 `lake build` 属全量验证，执行前取仓库级锁 `<git-common-dir>/full-test.lock` 并按项目 Runbook 等待策略执行；Rust 侧差分/属性对齐测试按 M19 分批、每批 `--test-threads=1`、批间串行。
- Related changes: None
- Consumes: None
- Split signals: 若 BTree 模型与页可见性形成两个独立工作量或验证面，拆分；若 MS90 的可见性契约变化，重定快速路径前提；若索引键模型需要超出 Key 全序的编码性质，回到 MS88 契约评估。
