# Iteration 001 / Cycle 000: 跨文件中止闭合与收尾全量验证

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T5, T6
- Inherited scope: proposal 的 R8（S7）以及 R1–R7、R9、R10 的回归保护；design 的 D1–D12（重点 D3、D8、D9、D12）；Iteration 000（`000-initial` + `001-rework`）已 accepted 的单文件 Serializable 合同、验证结论与既有代码行为。
- Excluded scope: 跨文件快照一致性（MS20 边界之外）、附加库独立写者 epoch、默认 RepeatableRead/ReadCommitted 行为变化、进程内并行多写者、DDL 串行化、既有 Issue 候选（ISS85/ISS86/ISS109）与父 Review 的 40001 常量重复 Minor 修复、新增功能/入口/CLI 参数。

**Objective**

主库 Serializable 显式事务写主库与附加库后经组提交成功；在它提交前 begin 的后到事务首次写附加表返回 SQLSTATE `40001` 并毒化，`COMMIT` 返回 40001 并沿既有回滚路径中止，两文件均无后到事务的部分写，先提交者在两文件的写入保留，重开可见，整笔重试成功。收尾完成受影响跨文件回归与 M19 分批全量验证：每批退出码 0、failed 0，覆盖对账无缺口，全量全程持仓库级排他锁。

**Investigation Facts**

- Starting point: worktree 分支 `changes/2026-12-14-ms68-serializable-isolation`，HEAD `52aba27`（Iteration 000 最终 accepted 的 Cycle 001 Act 提交；工作区干净）。Iteration 000 已 accepted 的验证结论沿用：`serializable_isolation_test` 17 passed / 0 failed / 0 ignored；`result_consumption_test` 16 passed / 0 failed / 0 ignored；更早受影响回归 `--lib` 625/0/1、`isolation_level_test` 9/0、`single_writer_guard_test` 18/0、`concurrent_test` 10/0、`tx_statement_test` 21/0、`cli_session_test` 47/0（来源：Iteration 000 / Cycle 000 Act Response；覆盖代码未变化）。本 change 尚未运行跨文件回归与全量。
- Current-State Evidence:
  - 首写冲突校验（已实现，T5 验证对象）：`src/pipeline.rs::execute_stage_in_tx_routed_gated`（`:1754-1793`）入口第一行对 Serializable 毒化事务返回 40001；写形状语句在未持主库写闸门时于 `:1776-1792` 取得主库独占闸门后、登记 guard 前校验 `database.transaction_manager.first_write_permitted(tx_id)`，失败即 drop guard → `poison(tx_id)` → 返回 `serialization_conflict_error`（SQLSTATE 40001）；该点位于附加目标参与开启（`:1808-1820`）与参与库写闸门取得之前，故失败事务不开启参与事务、不触碰附加文件（design D9 锁序主库 → 参与库）。
  - 组提交与写者 epoch（已实现）：`src/database.rs::commit_with_participants`（`:1216-1264`）经 `GroupCoordinator::commit_group` 两阶段提交，随后 `wait_group_members_resolved(&roster)`；Serializable（`defer_release`）在收敛等待后、`maybe_auto_checkpoint` 前释放 roster 全员写闸门。`src/transaction/group.rs::commit_member`（`:185-222`）逐成员 `commit_mark_versions` → `commit_by_id`；`src/transaction/manager.rs::commit_by_id`（`:400-414`）移出活跃集/清账面/清毒化，并在该事务记录过版本时 `write_epoch += 1`；`TransactionManager::begin`（`:104-131`）在单写锁内读取 epoch 与活跃集并登记 begin 账面。
  - 毒化 COMMIT 路径（已实现）：`src/database.rs::commit_dispatch`（`:1177-1186`）对 Serializable 毒化事务直接 `self.rollback(tx)` 并返回 `StorageError::SerializationFailure("transaction <id> was aborted by a serialization conflict")`（`sqlstate() == Some("40001")`）；`Database::rollback`（`:1450-1483`）取出参与清单、释放主库与全员写闸门、逐参与文件 `abort_member`（`src/transaction/group.rs:145-169`：本地 `AbortTxn` + 版本还原 + 出活跃集）、再中止主库，不写 `GroupDecision(abort)`。
  - lib 多文件路由入口（既有测试夹具先例）：`rtsql::pipeline::{AttachRoute, RoutedTables, plan_stage_routed, execute_stage_in_tx_routed}` 与 `rtsql::parser::parse_sql`；构造 `AttachRoute::new(HashMap<String, Arc<Database>>)`，每语句 `let mut routed = RoutedTables::new(); let plan = plan_stage_routed(&main, sql, stmt, Some(&route), &mut routed).await?; execute_stage_in_tx_routed(&main, plan, tx.id(), &routed).await`（先例 `tests/cross_db_dml_test.rs:1448-1460`、`:1058-1135`；主库 `commit` 组提交与 WAL `GroupDecision(Commit)` 断言先例 `tests/group_statement_matrix_test.rs:428-477`）。主库用 `Database::open_with_isolation(path, IsolationLevel::Serializable)`；附加库用 `Database::open(path)`（默认 RR，MS20 边界不改）；重开前释放 route/`Arc<Database>` 并 `close().await`（文件锁释放先例）。
  - 既有用例：`tests/serializable_isolation_test.rs` 17 个用例均单文件；无 R8/S7 多文件覆盖。
  - 收尾全量配方：`.agents/runbooks/m19-batched-full-regression.md`（目标清单 = 执行时实际 `ls tests/*.rs | sort` 文件集合 + `--lib --bins` 单独一批；等分规则每批 11–12 目标；每批独立调用、`--test-threads=1`、批间严格串行；循环调用须 stdin 重定向 `< /dev/null`；只从 `^test result: `（冒号后一个空格）摘要行记录 passed/failed/ignored；覆盖对账 missing/extra/duplicate 全 0）。仓库级全量锁位于 `<git-common-dir>/full-test.lock`（本 worktree 为 `/home/daivy/projects/RTsql/.git/full-test.lock`）；仓库 Runbook 未声明专门加锁命令或等待策略，按公共规则 › 验证回退：平台原生排他锁（如 `flock`），第一批前取得并持至最后一批结束，批间不释放；锁被占用时等待至锁释放或用户取消；无法加锁按 Gate 5 停止，不启动第二个全量；锁文件存在不代表被持有。
- 已确认约束：R8 只要求组中止合同与两文件无部分写，不要求跨文件快照一致性或附加库独立 epoch；毒化事务在当前规则下不可能先登记参与事务又在之后被毒化（持主库写闸门期间无写者提交可递增 epoch），测试不构造不可能的夹具形态。

**Implementation Guidance**

1. T5 走 lib 真实文件与路由入口：主库 `Database::open_with_isolation(..., Serializable)`、附加库 `Database::open(...)`；`begin` 两事务后再由 tx1 写主库/附加库并 `commit`；tx2 首次写附加表触发主库 epoch 校验失败；`commit(tx2)` 返回 40001；关闭重开两文件断言无 tx2 行、WAL 无 abort 决议；新事务重试写两文件并提交成功。
2. 为防文件锁残留：种子/测试/重开分段使用作用域，重开前 drop `route` 与附加库 `Arc`，重开用 `close().await`。
3. T5 若第一跑直接通过，记录为 Iteration 000 继承实现已满足 R8 的 GREEN，不为制造 RED 修改产品代码；若失败，先排除夹具/锁作用域问题，再仅在 design D9 责任路径（`execute_stage_in_tx_routed_gated`、`commit_dispatch`、`commit_with_participants`、`rollback`、`abort_member`）修正并重跑，不扩大范围。
4. T6 只运行与记录，不改产品/测试代码；失败按 Runbook 失败处理（单用例复核、整批复核），真实失败保留现场并回报，不重跑整轮全量、不改无关模块。
5. 不新增 Evidence 文件、判定脚本、身份标记或第二种全量判定层。

**Task Definitions**

### T5: 多文件显式事务冲突中止沿 MS60 组合同

- Requirement/Scenario: R8（S7）；design D9、D3、D8。
- Depends on: None（沿用 Iteration 000 已交付实现）。
- Targets: `tests/serializable_isolation_test.rs`（新增 `serializable_multifile_conflict_aborts_whole_group` 及所需局部 helper）；仅当测试暴露 D9 偏差时触及 design D9 责任路径 `src/pipeline.rs::execute_stage_in_tx_routed_gated`、`src/database.rs::{commit_dispatch, commit_with_participants, rollback}`、`src/transaction/group.rs::abort_member`。
- Current behavior: 首写校验、组提交 epoch 递增、毒化 COMMIT 组回滚路径已存在（见 Investigation Facts）；`tests/serializable_isolation_test.rs` 无多文件 Serializable 用例，R8/S7 无测试见证。
- Required behavior:
  - 主库 Serializable + 附加库；tx1 与 tx2 均在 tx1 提交前 `begin`；tx1 经路由显式事务写主库与附加库并 `Database::commit` 成功（两文件均有 tx1 行，WAL 有 `GroupDecision(Commit)`）。
  - tx2 首次写附加表返回 `SqlError`：`sqlstate == Some("40001")`、消息以 `serialization failure: ` 开头并点名 tx2 id；主库 poison 标记置位；该失败不触碰附加文件、不开启参与事务（附加库无活跃事务）。
  - tx2 的 `Database::commit` 返回 `StorageError::SerializationFailure`（`sqlstate() == Some("40001")`，Display 以 `serialization failure: ` 开头），经既有回滚路径清理主库/毒化/活跃集；两文件 WAL 无 `GroupDecision` 且 `verdict == GroupVerdict::Abort` 的记录。
  - 重开两文件：只见 tx1 写入的行（无 tx2 部分写）。整笔重试：新事务经路由写两文件并提交成功；重开后终态同时包含 tx1 与重试结果。
  - 失败含义：组提交未递增主库 epoch、首写校验晚于参与开启/附加库触碰、毒化 COMMIT 未回滚清理、组提交在 Serializable 下漏释放/提前释放写闸门，或出现部分写。
- Preserve: 单文件 Serializable 合同（A1–A10）；MS60 组提交两阶段协议、`GroupPrepare`/`GroupDecision` 记录与恢复分类、`wait_group_members_resolved`；MS62 写闸门锁序与释放纪律；默认 RR/RC 行为、`DatabaseLocked` 文案与无 SQLSTATE；跨文件快照沿用 MS20 边界（附加库自身快照）。
- Forbidden: 改 MS60 组协议/组窗口/WAL 格式、改 `Snapshot` 可见性公式、附加库独立 epoch、承诺跨文件快照一致性、改默认隔离级别/CLI、修复范围外 Issue（ISS85/ISS86/ISS109）或 40001 常量重复 Minor、新增测试专用协议/判定层/身份标记。
- Test: `tests/serializable_isolation_test.rs` 新增 `serializable_multifile_conflict_aborts_whole_group`，断言面如上（真实入口返回值、SQLSTATE、错误前缀、两库活跃集/毒化、WAL 记录、关闭重开后行集）。
  - RED/GREEN：先写测试并执行 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test serializable_isolation_test serializable_multifile_conflict_aborts_whole_group -- --test-threads=1`；失败则按 D9 责任路径修正后同命令通过，直接通过则记录继承实现满足 R8。随后整目标 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test serializable_isolation_test -- --test-threads=1` 通过（预期 18 passed / 0 failed / 0 ignored）。
  - 失败含义：R8/S7 行为偏差或扩展到跨文件快照承诺。
- Additional verification: 无。

### T6: 收尾验证（受影响跨文件回归 + M19 分批全量）

- Requirement/Scenario: 全部 requirement 的收尾判据（R1–R10）；R8 跨文件回归与默认级别/单文件合同回归保护。
- Depends on: T5。
- Targets: 无产品代码修改；验证面为受影响跨文件回归目标与执行时实际全量测试目标（`tests/*.rs` + `--lib`/`--bins`），结果写入 Act Response「验证」。
- Current behavior: Iteration 000 只运行单文件受影响回归；跨文件回归与全量尚未在本 change 运行。
- Required behavior:
  - 受影响跨文件回归集（默认档，非全量，不取 `full-test.lock`；每批独立调用、`-- --test-threads=1`、批间严格串行）：`group_tx_session_test`、`group_statement_matrix_test`、`cross_db_dml_test`、`cross_db_query_test`、`caller_operation_tx_test`、`insert_select_test`、`attach_session_test`、`serializable_isolation_test`；每批记录 passed/failed/ignored，全部 0 failed。
  - 收尾全量按 M19 与 `.agents/runbooks/m19-batched-full-regression.md`：执行前按实际 `ls tests/*.rs | sort` 生成目标清单，等分规则每批 11–12 目标，`--lib --bins` 单独成批；每批一次独立调用 `cargo test --test <f1> ... --test <fk> -- --test-threads=1 < /dev/null`（循环调用必须重定向 stdin），批间严格串行；每批记录退出码与 `^test result: `（带空格）摘要的 passed/failed/ignored；全量结论等价于每批退出码 0 且 failed 0；记录目标数与 `test result:` 行数两项口径、覆盖对账 missing 0 / extra 0 / duplicate 0；若有有效基线，按实际新增/改动用例归因差额，不以旧基线作为通过判据。
  - 全量前取得仓库级排他锁 `<git-common-dir>/full-test.lock`（`/home/daivy/projects/RTsql/.git/full-test.lock`）并持有至最后一个批次结束，批间不释放：项目 Runbook 未声明专门加锁命令/等待策略，使用平台原生排他锁（如 `flock`）；锁被占用时等待至锁释放或用户取消；无法加锁按停止条件停止并回报，不启动第二个全量。Act Response 验证节写一行「全量验证：直接获得锁 / 等待后获得锁；结果……」。
  - 失败按 Runbook 失败处理：单用例复核、整批复核；真实失败保留现场并回报，不改无关模块、不重跑整轮全量掩盖。
- Preserve: 全部已交付行为与既有测试预期；不修改产品/测试代码；不新增 Evidence/判定脚本/身份标记。
- Forbidden: 修改 `src/**` 或既有测试迁就全量；跳过批次、把未执行目标记为通过、并行启动多批；用无目标过滤的 `cargo test` 充当全量；用旧基线或降低判据通过；修复范围外 Issue。
- Test:
  - 受影响跨文件回归：上述 8 目标逐一独立调用，每批记录计数，全批 0 failed。
  - M19 全量：按 Runbook 生成批次表并串行执行，全批退出码 0 / failed 0，覆盖对账 missing/extra/duplicate 全 0；批次表、passed/failed/ignored 合计、目标数 vs `test result:` 行数、差额归因与锁获取情况写入 Act Response。
  - 失败含义：T5 或既有跨文件/单文件路径回归，或收尾未覆盖实际测试目标。
- Additional verification: 无。

**Invariants**

- 默认 RepeatableRead 与 ReadCommitted 全部可观察行为不变（快照、闸门类别、错误文案、SQLSTATE、退出码）。
- 锁序全局唯一：主库写闸门 → 附加库写闸门，且 `write_gate → session_gate`；MS60 组提交两阶段协议、成员收敛等待、WAL 记录格式与恢复分类不变。
- 跨文件快照沿用 MS20 边界；不承诺跨文件可串行化；R8 只承诺组中止合同。
- 40001 只由串行化冲突/毒化产生；`DatabaseLocked` 无 SQLSTATE；非毒化/auto-commit/RR/RC 路径不新增 40001。
- 不引入身份证明机制、判定层或测试专用协议。
- 全量按 M19 与仓库级锁串行，不并行多批、不跳批。

**Acceptance**

- A11（R8、S7）：多文件显式事务冲突沿 MS60 组合同——tx1 写主库与附加库并组提交成功；tx2 首次写附加表返回 40001 并毒化；tx2 COMMIT 返回 40001 并回滚清理，两文件无 tx2 部分写且 WAL 无 `GroupDecision` abort；重开只含 tx1 行；整笔重试成功；Iteration 000 的 A1–A10 不回归。
- A12（T6 收尾）：受影响跨文件回归 8 批全部 0 failed；M19 全量每批退出码 0 / failed 0、覆盖对账 missing/extra/duplicate 全 0；批次表与 passed/failed/ignored 计数、两口径、差额归因、锁获取记录完整写入 Act Response。

**Verification**

- 跨任务/端到端判定：T5 经 lib 真实文件与路由入口（`open_with_isolation(Serializable)` + `plan_stage_routed`/`execute_stage_in_tx_routed` + `Database::{begin,commit,rollback}` + 关闭重开 + WAL 直读）断言返回值、SQLSTATE、行集与持久状态，不建判定层。
- 收尾判定：T6 每批独立命令的退出码与 cargo 原生摘要行是唯一通过依据；受影响回归与全量批次通过一次即为通过，不重复运行已通过批次。
- 档位边界：受影响跨文件回归不取仓库级锁；M19 全量按上述规则持有 `<git-common-dir>/full-test.lock` 至末批结束；全量预算理由 = 改动触及并发与生命周期原语且到达里程碑交付门槛（design D12 / tasks.md Iteration 001）。
- Persisted Evidence 省略（none）：命令、批次表与结果写入 Act Response，不建 Evidence 目录。

**Gate 2 Readiness**

PASS（无 BLOCKED，无 SKIPPED）。用户批准来源：本次派发 goal 注入覆盖 MS68「可串行化隔离」范围内的计划/返工批准；无方案分叉（design D9 已定冲突域与组中止形态）。Iteration Plan 与 tasks.md 一致，Iteration 000 已 accepted，T5 → T6 依赖满足。RTM：

| Requirement | Task | Test |
|---|---|---|
| R1 | T1（Iteration 000 已交付） | `serializable_level_opens_and_commits`、`repeatable_read_keeps_latest_commit_visibility`；T6 全量回归 |
| R2 | T1（已交付） | `serializable_tx_reads_its_begin_snapshot`、`serializable_tx_reads_its_own_writes`、`serializable_commits_before_begin_are_visible`；T6 全量回归 |
| R3 | T2（已交付） | `serializable_lost_update_aborts_later_writer`、`serializable_write_skew_aborts_later_writer`、`serializable_sequential_writers_both_commit`；T6 全量回归 |
| R4 | T2、T4（已交付）；T2-R1（Cycle 001 已 accepted） | `serializable_conflicted_tx_poisons_until_rollback`、`serializable_conflicted_tx_poisoned_open_rows_returns_40001`、`commit_of_conflicted_tx_reports_sqlstate_40001`（lib 单测）；T6 全量回归 |
| R5 | T2（已交付） | `serializable_read_only_tx_survives_concurrent_commit`；T6 全量回归 |
| R6 | T3（已交付） | `serializable_auto_commit_increments_are_serial`；T6 全量回归 |
| R7 | T2、T3（已交付） | `serializable_gate_timeout_stays_database_locked_then_conflict`、`serializable_auto_commit_write_times_out_to_database_locked`；T6 全量回归 |
| R8 | T5 | `serializable_multifile_conflict_aborts_whole_group`；T6 跨文件回归（`group_tx_session_test`、`group_statement_matrix_test`、`cross_db_dml_test`、`cross_db_query_test`、`caller_operation_tx_test`、`insert_select_test`、`attach_session_test`、`serializable_isolation_test`） |
| R9 | T1、T2（已交付） | `repeatable_read_never_reports_serialization_failure`、`repeatable_read_keeps_latest_commit_visibility`、`isolation_level_test`（T6 全量回归） |
| R10 | T4（已交付） | 人工核对 README 两版已完成（Iteration 000 accepted）；T6 全量回归 |

**Risks and Notes**

- T5 预期由 Iteration 000 的实现直接满足（首写校验在参与开启前、组提交 epoch 递增、毒化 COMMIT 复用 rollback）；若失败先排除夹具锁/作用域问题，再在 D9 责任边界内修正，不扩大到跨文件快照一致性或附加库独立 epoch。
- T5 的 WAL 断言复用既有 `rtsql::wal::WalReader` 直读（先例 `tests/group_statement_matrix_test.rs::wal_records`）；不新增判定脚本。
- T6 全量耗时长：按 Runbook 等分批次，批间严格串行；循环调用 stdin 重定向 `< /dev/null`；Runbook 未声明专用加锁命令/等待策略，使用平台原生排他锁并等待至锁释放或用户取消；锁文件存在不代表被持有。失败时不重复跑整轮全量，只按 Runbook 复核并回报。
- 非实质未知项：T6 实际目标总数与用例总数随执行时 `tests/` 文件集合确定，按实际结果记录，不以旧基线作通过判据。
