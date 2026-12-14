# 任务：MS68 可串行化隔离

## 任务清单

| 任务 | 标题 | Requirement |
|---|---|---|
| T1 | Serializable 级别、事务快照与原子账面 | R1, R2, R9（默认不变的基础）, R7（账面前提） |
| T2 | 首写冲突校验与 40001 中止/毒化/提交合同 | R3, R4, R5, R7, R9 |
| T3 | auto-commit 形态的串行化与闸门关系 | R6, R7 |
| T4 | SQL/会话面 SQLSTATE 与用户可见文档 | R4, R10 |
| T5 | 多文件显式事务中止沿 MS60 组合同 | R8 |
| T6 | 收尾验证（受影响回归 + M19 分批全量） | 全部（收尾判据） |

执行依据（Task Definition）只写在当前 Cycle；本文件只保留编号、标题、requirement 映射与 Iteration 规划。

## Iteration Plan

### Iteration 000: serializable-core

- Tasks: T1, T2, T3, T4
- Depends on: None
- Stable result: 单文件 Serializable 合同成立——`open_with_isolation` 可请求 Serializable；显式事务读 begin 快照且无不可重复读；begin 之后有写者提交时后写者首写以 SQLSTATE 40001 中止、事务毒化、回滚可重试；auto-commit 写语句按独占闸门串行等价；默认 RR/RC 行为不变；会话提交面携带 40001；README 中英文描述一致。
- Verification boundary: 受影响回归集（默认档）——新 `tests/serializable_isolation_test.rs`、`--lib`（manager/session 单元测试）、`--bins`（CLI 编译与既有行为）、`isolation_level_test`、`explicit_tx_test`、`single_writer_guard_test`、`concurrent_test`、`tx_statement_test`、`cli_session_test`、`statement_cancellation_test`。每目标 `cargo test … -- --test-threads=1`，批间串行；不跑全量。若执行中发现改动波及跨文件或恢复面，按 T6 的档位处理并在 Act Response 记录理由。
- Diagnostic boundary: `src/transaction/manager.rs` 的事务账面与 epoch、`src/database.rs` 的 `statement_snapshot`/`commit_dispatch`、`src/pipeline.rs` 两叶闸门与首写校验、`src/transaction/session.rs` 错误类型、README 两处文本。
- Non-goals: 多文件组中止（T5）、收尾全量（T6）、默认级别 auto-commit 并发写缺陷修复（Issue 候选，另案）、DDL 串行化、跨文件快照一致性。

### Iteration 001: cross-file-and-release

- Tasks: T5, T6
- Depends on: Iteration 000
- Stable result: 多文件显式事务的冲突中止沿 MS60 组合同（主库与全部参与文件一起中止、无部分写、重试成功）；跨文件受影响回归通过；M19 分批全量通过（每批 0 failed）；change 结构与三文档（proposal/design/tasks）一致。
- Verification boundary: 受影响跨文件回归集（`group_tx_session_test`、`group_statement_matrix_test`、`cross_db_dml_test`、`cross_db_query_test`、`caller_operation_tx_test`、`insert_select_test`、`attach_session_test`、`serializable_isolation_test`）+ 收尾全量按 M19 分批（每批 8–12 目标、`--test-threads=1`、批间串行）。全量预算理由：改动触及并发与生命周期原语，且到达里程碑交付/验收门槛；全量前按 `<git-common-dir>/full-test.lock` 取仓库级排他锁并持到最后一个批次结束。
- Diagnostic boundary: `src/database.rs::commit_dispatch` 的毒化提交与组回滚分流、`src/transaction/group.rs` 参与的成员中止、`src/transaction/manager.rs` 组路径账面清理、全量批次失败目标。
- Non-goals: 新增功能、默认级别行为变化、跨文件快照一致性、并行多写者。

## 平衡审计

- Iteration 000 承载 T1–T4，四个任务共同形成一个可独立验收的稳定结果（单文件 Serializable 合同）。它们有真实依赖（T2/T3/T4 依赖 T1 的账面；T4 依赖 T2 的错误类型），不是可按文件数切开的独立观测；拆成多个 Iteration 会让"begin 快照但无冲突检测"或"有 40001 但无会话面"这类中间态成为需要单独验收的阶段，反而增加交接成本。审计结论：保留为单 Iteration，不以编号 000 承载整个 change（多文件与收尾不在内）。
- Iteration 001 承载 T5–T6：T5 是不同故障域（MS60 组提交/中止），T6 是发布门槛验证；两者共同形成"跨文件可用 + 全量回归通过"的交付结果。T6 是全量验证任务，不引入新成果；其预算按 act › 验证规则列明理由。
- 首个 Iteration 不被安排为"整个 change 的施工阶段"：T5/T6 明确留给 001；Non-goals 记录越界项。
- 没有按固定 task 数或代码行数切分；两个 Iteration 各自满足内聚结果、独立验证、诊断范围明确。
