# M22 模块向统一诊断报告信息的接口约定

- **分类**：architecture
- **范围**：诊断信息的产生、采集与交付边界
- **不变量**：
  - 统一门面：诊断经单一门面模块（`rtsql::diagnostics`）收发；各模块不得新增 `eprintln!`/`println!` 直写出口
  - 数据模型：`Record` / `StageSample` / `StageStat` / `TraceSample` / `Summary` / `WaitTotals`，分事件记录与性能统计两类；`Severity`（Info / Warn / Error）与 `Category`（Compute / Lock / Queue / Io / Schedule）
  - 采集接线：语句阶段树走 task-local 阶段栈（`with_statement_stages` / `open_stage` / `close_stage` / `record_stage`），等待走等待槽（`WaitSlot` / `FlushWait` / `record_wait` / `record_page_read`，文件页读经 `PageReadTimer` 的 Drop 记账）；会话槽 `Diagnostics` 独占配置下发与摘要环形保留，`StatementScope` 在语句结束时按成功 / 失败 / 取消三种结局收口；渲染单点 `render(summary, detail)`
  - 职责边界：模块产生自身事件与统计（模块自己持有阶段语义）；门面独占配置（详细程度 / 观察类别 / 采集内容三项独立配置）、跨异步上下文关联与输出限量；诊断只观察，不改变 SQL 结果、错误文本与 SQLSTATE
  - 「用户可见 stderr 告警」的有无变化属行为变化，SHALL 由承载 change 的 proposal 与 design 明示，不得借诊断名义静默吸收
  - 错误继续走 `Result` 返回值（错误不是诊断事件）；SQLSTATE 三源分类不变
- **证据**：接口约定原出自归档 change `2026-10-28-ms42-module-boundaries` 的 `design.md` §6（全文经 git 历史取回）；2026-12-06 按现行实现改写——MS42 时期草案名（`DiagnosticRecord`、`diagnostics::report`、`diagnostics::scope`、`ScopeGuard`、`with_profiling_scope`）未进入最终实现（全源码 0 命中），实际交付面是统一分级诊断门面 `src/diagnostics.rs`（模块描述见 SNAPSHOT），改写后的符号逐一对源码核验
- **状态**：active
