# 旧三段计时出口仍与统一诊断并存

- Status: open
- Filed: 2026-11-25
- Source: 2026-11-25 用户决定留作后续解决。依据当时已验收的规格与 `src/profiling.rs`，本次没有新跑测试。
- Environment: Linux x86_64，master，revision `9b94cbf`

## 缺陷描述

性能观察应只保留统一诊断这一套。实际仍有第二条出口：环境变量 `RTSQL_PROFILING` 已设置且会话诊断保持默认时，stderr 仍输出 parse、plan、execute 三段计时表。同一次测量在该变量已设置时仍写入这张旧表。

位置：`src/profiling.rs` 的 `record_time` 与 `print_timings`。规格要求见 `openspec/specs/unified-diagnostics/spec.md` 的「既有计时出口和 stderr 告警保持」，以及 `openspec/specs/pipeline-stage-decomposition/spec.md` 的「三段顶层计时观测」。主命令和 import 都在这条出口上。

五个旧子指标已经进入统一诊断的语句阶段树。本条不是缺这些计数，而是旧出口还没去掉。

## 影响

设置该变量时，同一段耗时有两份出口。未设置时旧表关闭，统一诊断的默认采集也关闭。去掉旧表会改变主命令和 import 现在的 stderr。

## 事件记录

None。没有新的故障现场。当前行为是上述规格仍要求保留的结果。

## 处置

2026-11-25 用户决定留作后续解决。尚未纳入里程碑。关闭时须改规格里这两条出口，不能把现在的 stderr 当成实现偏离。

## 证据

- `openspec/specs/unified-diagnostics/spec.md`
- `openspec/specs/pipeline-stage-decomposition/spec.md`
- `src/profiling.rs`
- 任务台账 MS44、MS45、MS49 均为 completed。MS45 修的是主命令在该变量下不再因索引扫描中止，并保留这张旧表。MS49 把五个旧子指标送进阶段树，同时要求该变量已设置时旧表仍在。
- revision `9b94cbf`。本次没有新跑测试。
