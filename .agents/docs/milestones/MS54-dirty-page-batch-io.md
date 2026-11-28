# MS54 脏页批量写与 I/O 后端

- Status: completed（2026-11-24。change `ms54-dirty-page-batch-io` 已归档，全文在 git 历史中。Iteration 000、001、002 与 003 的 Review Result 均为 accepted。连续 64 个脏页的五次测量后裁定值得交付，`flush_all` 与 `flush_all_except` 把连续页号合成一次 `pwritev`，失败重试、释放提升和恢复门控保持。io_uring 五次比较后裁定值得采用，增加默认关闭的 `io-uring` feature，默认 features 仍是 `cli`、`network`、`crypto`。收尾全量在 Iteration 003，默认 features：15 个文件批和库测试批退出码都是 0，failed 都是 0）
- Outcome: 连续脏页写入有测量。批量写值得做则交付，并保留失败重试、释放耐久性和恢复约定。其后才比较 io_uring。不值得或平台不适合则保留现有后端。
- Rationale: I028 需要 I026 先给出批量 I/O 基线。两者都在页写入路径上。撕裂树的去留会决定刷盘和驱逐，所以排在 MS52 之后。
- Dependencies: MS52
- Scope: I026、I028。先完成批量写的去留，再比较后端。
- Non-goals: 索引页格式、节点锁、分配器、组提交评估。
- Stable result: 页写入要么走已交付的批量路径，要么仍是逐页写。I/O 后端有采用或保留现状的结论。
- Related changes: ms54-dirty-page-batch-io（已完成收尾并归档，全文在 git 历史中）
- Consumes: I026、I028
- Split signals: io_uring 若要替换默认跨平台后端，退回范围审议。批量写若要改恢复不变量，退回范围审议。
