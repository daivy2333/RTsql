# MS45 主命令 profiling 不再因索引扫描中止

- Status: completed（2026-11-03。change `ms45-main-command-profiling` 已归档，全文在 git 历史中。Iteration 000 与 001 的 Review Result 均为 accepted。设置 `RTSQL_PROFILING` 时，主命令的索引扫描返回查询结果或既有 SQL 错误，进入执行阶段的语句向 stderr 输出旧三段计时表；未设置该变量时主命令不输出该表。收尾全量 15 批，每批第一次退出码 0、failed 为 0）
- Outcome: 设置 `RTSQL_PROFILING` 时，主命令执行含索引扫描的语句不再以进程中止结束；调用方得到查询结果或既有 SQL 错误。主命令是否输出旧的三段计时表，在本里程碑需求批准时裁定，裁定后的行为成为稳定结果。未设置该变量时，主命令行为保持。
- Rationale: 这是当前唯一开放缺陷。故障域是旧 profiling 开关在主命令上的作用域，与无键行回收、批量写入无关。并进后两项会让进程中止和资源合同或性能决策共用一个排查范围。
- Dependencies: None
- Scope: 消除该开关下主命令索引扫描路径的进程中止。需求批准时裁定主命令是否输出旧三段计时表，并按裁定交付。未设置该变量的语句、import 路径上已有的三段表、统一诊断门面的观察语义保持。
- Non-goals: 替换或扩展 MS44 的统一诊断；新增取消或 profiling 公共 API；改变未设置该变量时的 SQL 结果、错误文本和 SQLSTATE；顺带做批量写入或 GC。
- Stable result: 该开关下主命令不再因索引扫描中止。三段表是否出现在主命令上有已批准的行为，后续测量可以依赖这一行为。
- Related changes: ms45-main-command-profiling（已完成收尾并归档，全文在 git 历史中）
- Consumes: ISS42
- Split signals: 若三段表的裁定演变成改写统一诊断的输出口径，退回范围审议，不夹进本里程碑。
