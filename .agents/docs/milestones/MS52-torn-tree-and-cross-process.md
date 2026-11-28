# MS52 撕裂树与跨进程访问的去留

- Status: completed（2026-11-17。change `ms52-torn-tree-and-cross-process` 已归档，全文在 git 历史中。Iteration 000 与 001 的 Review Result 均为 accepted。不改刷盘和驱逐，不改「有重放就重建索引」。跨进程一写多读不成立，保持独占锁和共享锁。收尾全量 16 批，每批退出码 0，failed 为 0。产品代码相对 `0019bf1` 没有差异）
- Outcome: 撕裂树的恢复代价有测量，并有刷盘、驱逐或维持现状的结论。跨进程一写多读有场景是否成立的结论。成立则快照、缓存失效和检查点协议被写明；不成立则保持现有文件锁。
- Rationale: 两项都是先测量再决定是否改持久化或共享合同。真正的大改不放在结论之前。
- Dependencies: None
- Scope: I031、I084 的评估和去留。结论为维持现状则该项结束。结论要求改刷盘、驱逐或文件锁时，改动仍属本里程碑，并限在该结论点名的合同内。
- Non-goals: 脏页批量写的实现、io_uring、索引页格式、节点锁。
- Stable result: 后续页 I/O 可以依赖这里的刷盘与共享结论，不必再把撕裂树或跨进程访问当作未决前提。
- Related changes: ms52-torn-tree-and-cross-process（已完成收尾并归档，全文在 git 历史中）
- Consumes: I031、I084 已由该变更消耗。结论是维持刷盘、驱逐、恢复门控和文件锁
- Split signals: 若两项都要从评估进入实现，分成两个 change，不新编号。若改动超出结论点名的合同，退回范围审议。
