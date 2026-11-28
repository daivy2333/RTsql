# MS55 索引页空间与锁

- Status: completed（2026-11-24。两份归档见 Related changes，全文在 git 历史中。索引页可移除字节为 0，内部节点槽保持 36 字节分隔条目，数据槽保持 22 字节版本头紧贴 tuple。写争用没有独立于现有 write_gate 的加锁门槛。每个 IndexManager 仍是一把 `Arc<Mutex<()>>`。不加节点锁）
- Outcome: 索引页的空间和锁粒度有测量。瘦内部节点或 Tag 合并只有在空间收益盖过格式兼容成本时才改格式。节点锁只有在写争用被测量证实后才加，并保留写单元原子性、根发布、取消和回滚。未过门槛的保持原格式和现有锁。
- Rationale: 三者都作用在已经稳定的定长键布局上。格式和锁要分开验收，但不值得各占一个里程碑。
- Dependencies: None。建议在 MS52 之后，避免格式与驱逐策略同时变。不硬依赖 MS54。
- Scope: I025、I029、I030。不沿用变长键假设。
- Non-goals: 脏页批量写、io_uring、代价模型。
- Stable result: 索引页格式和锁粒度有可依赖的结论。
- Related changes: ms55-index-page-space、ms55-index-node-lock（已完成收尾并归档，全文在 git 历史中）
- Consumes: I025、I029、I030
- Split signals: 格式变更与节点锁若不能用同一次恢复和并发测试判断，分成两个 change，不新编号。格式变更若使旧库打不开且没有已写明的兼容路径，退回范围审议。
