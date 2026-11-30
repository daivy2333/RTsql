# 旧三段计时出口仍与统一诊断并存

- Status: closed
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

fixed → ms58-cli-long-session 交付（2026-11-28，提交 `0887ee3` ms58 T1 / Cycle 000：整删 `src/profiling.rs` 与 lib/pipeline/执行器/database/cli/diagnostics 全部调用点，`cli_main_profiling_test` 6 用例与 `diagnostics_statement_test` 三个 legacy_* 翻转改名；条目原「关闭须改规格」所指 `openspec/` 两份规格已随 init 升级退出工作区，全文在 git 历史）。2026-11-30 MS62 change `ms62-quiesced-backup-and-single-writer-guard` Iteration 003 T10 验证收口（用户 goal 指令「遗留的几个问题全部在这轮工作进行解决」）：受影响批 `cli_main_profiling_test` + `diagnostics_statement_test` 当轮重跑 0 failed（10+14），真实 CLI 两态探针（`RTSQL_PROFILING` 未设置 vs `=1`，覆盖主命令 SQL 会话与 import 子命令两条条目指名的旧出口消费面，错误与成功路径各一轮）9 通道（stdout/stderr/退出码）逐字节一致，闭环三要素（修复提交祖先关系、批结果、探针两轮结果）入该轮 Act Response；后续由同 change Iteration 004 收尾全量 17 批 2844/0/3 覆盖。Status: open → closed（2026-11-30，用户 goal 指令授权关闭）。

## 证据

- `openspec/specs/unified-diagnostics/spec.md`
- `openspec/specs/pipeline-stage-decomposition/spec.md`
- `src/profiling.rs`
- 任务台账 MS44、MS45、MS49 均为 completed。MS45 修的是主命令在该变量下不再因索引扫描中止，并保留这张旧表。MS49 把五个旧子指标送进阶段树，同时要求该变量已设置时旧表仍在。
- revision `9b94cbf`。本次没有新跑测试。
