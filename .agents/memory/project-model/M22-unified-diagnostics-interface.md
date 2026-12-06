# M22 模块向统一诊断报告信息的接口约定

- **分类**：architecture
- **范围**：诊断信息的产生、采集与交付边界
- **不变量**：
  - 统一门面：诊断经单一门面模块（`rtsql::diagnostics`）收发；各模块不得新增 `eprintln!`/`println!` 直写出口
  - 数据模型：`DiagnosticRecord { severity, category, message, data }`；分事件记录与性能统计两类；阶段计时沿用 `with_profiling_scope` 的 scope 语义
  - 交付 API：`diagnostics::report(record)`（同步投递，门面决定丢弃/缓冲/输出）与 `diagnostics::scope(name) -> ScopeGuard`；输出决策不得移回模块
  - 职责边界：模块产生自身事件与统计（模块自己持有阶段语义）；门面独占配置（详细程度/观察模块/采集内容三分离）、跨异步上下文关联与输出限量；诊断只观察，不改变事务结果、不替代行为断言
  - 「用户可见 stderr 告警」的有无变化属行为变化，SHALL 由承载 change 的 proposal 与 design 明示，不得借诊断名义静默吸收
  - 错误继续走 `Result` 返回值（错误不是诊断事件）；SQLSTATE 三源分类不变
- **证据**：归档 change `2026-10-28-ms42-module-boundaries` 的 `design.md` §6（诊断报告接口约定与现状出口清单）；全文经 git 历史取回
- **状态**：active
- ⚠️ STALE [2026-12-06] — 状态无法确认，建议确认、更新或归档（条目写明的 `DiagnosticRecord`、`diagnostics::report`、`diagnostics::scope`、`ScopeGuard`、`with_profiling_scope` 在全部源码中 0 处命中，现行实现为 `Record`、`with_statement_stages`、`with_statement_summary`；统一门面与“诊断只观察”两条原则是否仍然有效待用户确认）
