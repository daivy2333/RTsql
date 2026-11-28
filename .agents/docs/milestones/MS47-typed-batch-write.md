# MS47 类型化批量写入入口的去留

- Status: completed（2026-11-10。change `ms47-typed-batch-write` 已归档，全文在 git 历史中。Iteration 000 的 Review Result 为 accepted。`total_ns = 332234286`，`execute_exclusive_ns = 9804119`，`9804119 * 10 < 332234286`，不新增入口。Iteration 001 不展开。收尾全量按 Iteration Plan 跳过）
- Outcome: 当前引擎上有逐行插入成本的测量。测量达到本里程碑需求批准时写下的采纳条件，则存在一条类型化批量写入入口，类型检查、约束、索引维护和失败回滚与逐行写入一致。未达到采纳条件，则不新增入口。
- Rationale: 导入攒批和 CSV 去掉逐行 SQL 文本都要复用同一条写入口。先把入口的去留定下来，避免两条后续改进各做一套写路径。2026-10-23 退回的性能批不整包恢复。
- Dependencies: None。建议序在 MS45、MS46 之后。测量使用已交付的统一诊断和现有基准，不把 MS45 写成硬前置。
- Scope: 测量逐行插入在端到端写入中的占比。需求批准时写下采纳条件。达到则交付可复用的类型化批量写入入口；未达到则记录不建入口。
- Non-goals: import 攒批提交和持锁窗口（I077 余项）；CSV 有界读取和去掉逐行 SQL 文本（I083）；分配器、clone 消除、节点锁、io_uring、组提交；完整代价模型与 JOIN 重排。
- Stable result: 批量写入入口要么存在，且是后续导入批次的唯一复用点；要么明确不存在。入口不存在时，I077 余项和 I083 保持未排期，不得另建写路径。
- Related changes: ms47-typed-batch-write（已完成收尾并归档，全文在 git 历史中）
- Consumes: I021
- Split signals: 入口的失败语义若要改成部分成功，先回需求裁定。import 与 CSV 适配即使入口落地，也不并入本里程碑。
