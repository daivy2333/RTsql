# MS51 查询代价与 JOIN 重排

- Status: completed（2026-11-17。change `ms51-query-cost-and-join-reorder` 已归档，全文在 git 历史中。Iteration 000、001、002 的 Review Result 均为 accepted。会话内 `ANALYZE` 保存基表行数和列不同值；合格查询按估计更换左深叶序，结果多重集合与书写顺序一致，估算不足时保持书写叶序。收尾全量 16 批，每批退出码 0，合计 2504 passed、0 failed、2 ignored）
- Outcome: 有可用的统计与估算。JOIN 重排要么按估算生效且结果与重排前一致，要么记录估算不足以支持重排并保持现有选择。
- Rationale: 索引访问路径已经交付。完整代价模型与已做完的构建侧选择不是同一项。
- Dependencies: None
- Scope: I016 的余项。不重开已收尾的构建侧评估。
- Non-goals: 节点锁、I/O 后端、新类型、流式结果。
- Stable result: 后续查询改动可以知道 JOIN 顺序是估算决定的，还是仍由现有规则决定。
- Related changes: ms51-query-cost-and-join-reorder（已完成收尾并归档，全文在 git 历史中）
- Consumes: I016 的完整代价模型余项已由该变更交付
- Split signals: 若重排会改变结果语义而不只是计划选择，退回范围审议。
