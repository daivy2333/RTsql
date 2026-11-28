# MS50 结果消费与值类型

- Status: completed（2026-11-14。结果消费 change `ms50-result-consumption` 已归档，交付 I065 的最小结果接口；类型 change `ms50-decimal-and-blob` 已归档，交付 I069（全文均在 git 历史中）。Iteration 000 的返工 Review Result 为 accepted。Iteration 001 的补齐 Review Result 为 accepted。只跑过一次分批全量。B08 第一次和一次整批复核失败，原因是中止夹具首字节 0x0A 与新的 BLOB 标签相撞。夹具改为 0x0C 后，那条测试通过。B08 里当时没跑到的 10 个目标后来逐个通过）
- Outcome: 大结果可以增量消费，并有背压边界。DECIMAL 与 BLOB 可以声明、写入、比较和读回。旧库打开有明确结果。
- Rationale: 两项都先定结果和值的接口，避免后面的性能工作反复改这两处。它们不是彼此的实现步骤。
- Dependencies: None
- Scope: I065 的最小结果接口，以及 I069 的两种类型。两种类型可以分 change。流式只做最小接口。
- Non-goals: 代价模型与 JOIN 重排；导入攒批；为流式改诊断口径。
- Stable result: 结果如何被消费，以及值类型集合，有后续性能工作可以依赖的边界。
- Related changes: ms50-result-consumption、ms50-decimal-and-blob（已完成收尾并归档，全文在 git 历史中）
- Consumes: I065 的最小结果接口已由结果消费变更交付；I069 已由类型变更交付
- Split signals: 流式接口与新类型若不能用同一组查询验收，分成两个 change，不新编号。新类型若要改页格式代际，先写明兼容，不夹进流式 change。
