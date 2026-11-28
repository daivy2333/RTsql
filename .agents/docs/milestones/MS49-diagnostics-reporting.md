# MS49 诊断上报与比较指标

- Status: completed（2026-11-14。change `ms49-diagnostics-reporting` 已归档，全文在 git 历史中。Iteration 000、001、002 的 Review Result 均为 accepted。五个旧子指标进入当前语句阶段树；比较指标从保留摘要读出首行等待、吞吐、P95，进程内存峰值在 Linux 上读 `ru_maxrss`。诊断仍只观察。收尾全量 15 批，每批退出码 0、failed 为 0）
- Outcome: 各模块向已交付的诊断门面上报自身事件与资源统计。比较指标覆盖首行等待、吞吐、较慢请求耗时和内存峰值。诊断仍只观察，不改变 SQL 结果、错误和 SQLSTATE。
- Rationale: 这是分析里和模块化衔接的诊断收口。门面已经存在，缺的是上报和可比口径。它和拆 crate 不是同一个故障域。
- Dependencies: None。建议序在 MS48 之后。不把拆 crate 写成硬前置。
- Scope: I096 尚未交付的两部分。复用现有门面和已有 profiling，不另建计时系统。
- Non-goals: 替换 MS44 的门面；把诊断输出当作正确性判据；WAL 组提交或加密。
- Stable result: 后续性能测量可以引用这组比较指标和模块上报。
- Related changes: ms49-diagnostics-reporting（已完成收尾并归档，全文在 git 历史中）
- Consumes: I096 的余项
- Split signals: 若比较指标必须改 SQL 输出或错误文本，退回范围审议。
