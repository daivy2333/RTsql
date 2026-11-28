# MS46 无键行版本链进入 GC

- Status: completed（2026-11-10。change `ms46-keyless-row-gc` 已归档，全文在 git 历史中。Iteration 000 的 Review Result 为 accepted。`gc_table` 回收无键链上已提交且不是链头的旧版本，链头与未提交版本仍可读；带键行的既有 GC 合同不变。收尾全量按 Iteration Plan 跳过）
- Outcome: 键位不可入索引的行，其旧版本链能被 GC 回收。可见性判断和释放规则与已有 GC 相同。带键行的既有 GC 合同不变。
- Rationale: 这条链今天走不到 GC，长更新下旧版本空间不回收。补的是覆盖面。速度、锁和分配器不在同一验收里。
- Dependencies: None
- Scope: 让 GC 到达无键行的版本链，并按既有可见性判断与释放规则回收。仍可见的版本不回收。
- Non-goals: 提高 GC 速度；改变 MVCC 可见性；改索引格式、空闲页生命周期或刷盘策略；节点级锁、分配器、clone 消除。
- Stable result: 无键行的旧版本不再因为不在索引里而永远留在表上。后续空间和性能测量可以假定这条链会被 GC 看见。
- Related changes: ms46-keyless-row-gc（已完成收尾并归档，全文在 git 历史中）
- Consumes: I038
- Split signals: 若回收必须改可见性语义或空闲页合同，退回范围审议。
