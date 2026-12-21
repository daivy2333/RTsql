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

## Act Response

- Status: reported
- 完成的 task：T5、T6

### 实际改动

- T5：`tests/serializable_isolation_test.rs` 新增 `serializable_multifile_conflict_aborts_whole_group`（`:865`）及局部 helper：`wal_records`（`:28`）、`open_serializable_at`（`:37`）、`routed_plan`（`:43`）、`execute_routed_in_tx`（`:57`）、`routed_exec_ok_in_tx`（`:67`）。用例经 lib 真实文件与路由入口覆盖 R8/S7：主库 Serializable + 附加库（默认 RR）；tx1/tx2 均在 tx1 提交前 `begin`；tx1 经路由写主库与附加库并 `Database::commit` 组提交成功（主库 WAL 有 `GroupDecision(Commit)`，两文件行可见）；tx2 首写附加表返回 `SqlError`（SQLSTATE `40001`、`serialization failure: ` 前缀、点名 tx2 id）、主库毒化、附加库无活跃事务且 WAL 长度不变（未触碰附加文件）；tx2 `COMMIT` 返回 `StorageError::SerializationFailure`（SQLSTATE `40001`、前缀一致）并沿组回滚清理毒化与两库活跃集；两文件 WAL 均无 `GroupDecision` 且 `verdict == GroupVerdict::Abort` 的记录；关闭重开只见 tx1 行；新事务整笔重试写两文件提交成功；终态重开同时含 tx1 与重试行。
- 未修改任何产品代码（`src/**` 零 diff）；测试首次运行直接通过，按计划沿用 Iteration 000 继承实现满足 R8 的结论，未为制造 RED 修改产品代码。

### 与计划的偏差

- T5 首次运行即 GREEN（`1 passed; 0 failed; 17 filtered out`），按 Task Definition 记录为 Iteration 000 继承实现已满足 R8，未在 design D9 责任路径做修正。
- 全量批次顺序按实际执行为 B01–B17 文件批次后在 B18 执行 `--lib --bins`（Runbook 操作步骤示例把 lib/bins 列为第 1 批；Cycle 任务定义只要求其单独成批、未强制顺序）；两者结论等价，事实按执行记录。
- 其他无偏差：改动仅在 `tests/serializable_isolation_test.rs`，未触及设计 D9 责任路径、WAL/组协议、默认隔离级别、CLI、README 或范围外 Issue。

### 自检

- T5 任务级短表：需求符合（R8/S7、D9/D3/D8：组提交 epoch 递增、首写校验先于参与开启、毒化 COMMIT 复用 `Database::rollback`/`abort_member` 清理，两文件无部分写）；先行测试为真实 lib 入口（`open_with_isolation(Serializable)` + `plan_stage_routed`/`execute_stage_in_tx_routed` + `Database::{begin,commit}` + 关闭重开 + `WalReader` 直读），断言返回值、SQLSTATE、错误前缀、活跃集/毒化、WAL 记录与重开行集；无身份证明机制或判定层；无新增编译警告。
- T6 自检：仅执行验证并记录结果，未修改产品/测试代码，未新增判定脚本或 Evidence；每批独立调用、`--test-threads=1`、批间严格串行；全量全程持仓库级排他锁，未重复运行已通过批次。
- Gate 3/Gate 4：无 Critical/Important 发现，无已修复项；本 Cycle 未引入 Minor。遗留 Minor 仅为既有范围外项（`StorageError::sqlstate()` 40001 字面量与 `pipeline::SERIALIZATION_FAILURE_SQLSTATE` 重复，excluded scope 未处理）。
- 结构自检：tasks 中 T5/T6 与实际完成一致；design 与实现一致（无新增行为变更）；Iteration 001 / Cycle 000 文件齐全；`Plan Context: ready`、`Review Result: pending`、`Act Response: reported` 状态一致；未填写 Plan Review。

### 验证

- T5 先行测试（直接 GREEN，继承实现）：`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test serializable_isolation_test serializable_multifile_conflict_aborts_whole_group -- --test-threads=1` → `test result: ok. 1 passed; 0 failed; 0 ignored; ... 17 filtered out`。
- T5 整目标：`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test serializable_isolation_test -- --test-threads=1` → `18 passed; 0 failed; 0 ignored`。
- T6 受影响跨文件回归集（默认档，非全量，不取 `full-test.lock`；每批独立调用 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test <target> -- --test-threads=1`、批间严格串行）：

| 目标 | 退出码 | passed | failed | ignored |
|---|---|---|---|---|
| `group_tx_session_test` | 0 | 8 | 0 | 0 |
| `group_statement_matrix_test` | 0 | 7 | 0 | 0 |
| `cross_db_dml_test` | 0 | 19 | 0 | 0 |
| `cross_db_query_test` | 0 | 21 | 0 | 0 |
| `caller_operation_tx_test` | 0 | 7 | 0 | 0 |
| `insert_select_test` | 0 | 12 | 0 | 0 |
| `attach_session_test` | 0 | 11 | 0 | 0 |
| `serializable_isolation_test` | 0 | 18 | 0 | 0 |

  `serializable_isolation_test` 批次沿用上方 T5 整目标同命令通过结果（代码与覆盖未变化，按通过一次即为通过不重复运行）。
- T6 M19 分批全量（目标清单 = 执行时实际 `ls tests/*.rs | sort` 的 202 个文件 + `--lib --bins` 单独一批；`N=202`，`B=ceil(202/12)=17`，`B×12−N=2` ⇒ B01–B02 各 11 个目标、B03–B17 各 12 个目标、B18 `--lib --bins`；每批一次独立调用 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test <f1> ... -- --test-threads=1 < /dev/null`，批间严格串行）：

| 批次 | 目标列表 | 退出码 | passed | failed | ignored |
|---|---|---|---|---|---|
| B01 | add_column_constraint_test, aggregate_extension_test, aggregate_output_shape_test, aggregate_test, alter_constraint_evolution_test, alter_table_test, attach_session_test, auto_increment_test, backup_cli_test, backup_test, btree_merge_test | 0 | 144 | 0 | 0 |
| B02 | btree_scale_test, btree_split_test, btree_test, busy_timeout_test, cache_perf_test, caller_operation_test, caller_operation_tx_test, catalog_bounded_read_test, catalog_durability_test, chain_join_test, check_command_test | 0 | 97 | 0 | 0 |
| B03 | checkpoint_command_test, checkpoint_redo_reduction_test, checkpoint_skip_test, checkpoint_test, cli_main_profiling_test, cli_session_test, cli_test, composite_index_lifecycle_test, composite_index_runtime_test, concurrent_test, connection_limit_test, constraint_enforcement_test | 0 | 296 | 0 | 2 |
| B04 | cross_db_dml_test, cross_db_query_test, crypto_off_build_test, ctas_test, cte_test, data_page_bounded_read_test, database_file_lock_test, datetime_function_test, datetime_type_test, ddl_catalog_transactional_test, ddl_crash_recovery_test, ddl_layout_publication_test | 0 | 150 | 0 | 0 |
| B05 | ddl_rewrite_consistency_test, decimal_blob_test, default_declaration_test, default_precheck_test, derived_scan_alias_test, diagnostics_comparison_test, diagnostics_facade_test, diagnostics_statement_test, diagnostics_wait_test, dml_tombstone_abandon_window_test, dml_tx_id_test, drop_persistence_test | 0 | 120 | 0 | 0 |
| B06 | drop_table_free_test, e2e_test, encryption_test, executor_test, explain_test, explicit_tx_test, expression_e2e_test, file_header_test, file_storage_io_test, foreign_key_test, free_page_lifecycle_test, full_table_dml_test | 0 | 195 | 0 | 0 |
| B07 | gc_test, group_by_expr_test, group_commit_protocol_test, group_recovery_test, group_statement_matrix_test, group_tx_session_test, hash_join_build_side_test, import_input_surface_test, index_key_encoding_evaluation_test, index_manager_test, index_page_ownership_stack_overflow_test, index_page_ownership_test | 0 | 87 | 0 | 0 |
| B08 | index_range_routing_test, index_read_bounded_read_test, index_write_atomicity_test, insert_column_list_test, insert_select_test, isolation_level_test, join_output_resolution_test, join_reorder_test, join_test, key_type_conformance_test, keyless_eq_routing_test, keyless_row_test | 0 | 109 | 0 | 0 |
| B09 | legacy_compat_test, library_dump_restore_test, limit_test, memory_db_test, ms53_allocator_measure, ms53_copy_measure, mvcc_abort_test, mvcc_commit_test, mvcc_record_test, mvcc_tombstone_visibility_test, nested_loop_join_test, network_protocol_test | 0 | 82 | 0 | 0 |
| B10 | network_server_test, no_from_select_test, non_int_pk_persistence_test, non_int_pk_recovery_test, non_int_primary_key_test, non_int_secondary_index_test, non_int_unique_constraint_test, order_by_alias_sort_test, outer_join_test, overflow_page_test, param_binding_test, parser_test | 0 | 134 | 0 | 0 |
| B11 | pg_extended_test, pg_integration_test, pg_messages_test, pg_protocol_test, pipeline_test, plan_cache_test, plan_exec_test, planner_test, predicate_test, prefetch_test, prepared_statement_test, projection_expression_test | 0 | 248 | 0 | 0 |
| B12 | projection_test, pushdown_test, query_memory_test, readonly_session_test, recovery_bounded_read_test, recovery_committed_tombstone_test, recovery_e2e_test, recovery_error_surface_test, recovery_replay_convergence_test, recovery_tail_persistence_test, recovery_test, recovery_unfinished_transaction_test | 0 | 103 | 0 | 0 |
| B13 | recovery_wal_convergence_test, recursive_differential_test, recursive_query_test, release_durability_precondition_test, release_path_bounded_read_test, rename_table_test, result_consumption_test, runtime_test, scalar_function_test, scalar_subquery_comparison_test, schema_persistence_test, secondary_index_equality_test | 0 | 135 | 0 | 0 |
| B14 | secondary_index_test, select_distinct_test, self_join_test, serializable_isolation_test, serve_test, session_lifecycle_test, set_operations_test, single_writer_guard_test, sort_merge_join_test, sort_test, sql_differential_test, statement_cancellation_test | 0 | 173 | 0 | 0 |
| B15 | storage_test, string_index_runtime_test, string_index_sql_test, string_secondary_index_test, structural_property_test, subquery_alias_binding_test, subquery_test, subset_insert_test, sync_loader_test, system_table_test, table_alias_resolution_test, table_manager_test | 0 | 163 | 0 | 0 |
| B16 | table_statistics_test, truncate_test, tx_statement_test, typed_api_test, typed_batch_write_test, update_expression_test, update_index_maintenance_test, upsert_test, value_test, version_chain_test, view_test, visibility_test | 0 | 168 | 0 | 0 |
| B17 | wal_auto_checkpoint_test, wal_buffer_test, wal_handle_test, wal_integration_test, wal_pair_integrity_test, wal_record_test, wal_recovery_large_test, wal_writer_test, window_function_test, write_failure_state_test, write_path_slot_bounds_test, write_type_conformance_test | 0 | 108 | 0 | 0 |
| B18 | `--lib --bins`（产出 2 条 `test result:` 行：lib 625/0/1、bin 0/0/0） | 0 | 625 | 0 | 1 |

  - 全量验证：直接获得锁；结果 18 批各退出码 0，合计 203 目标 / 3137 passed / 0 failed / 3 ignored。
  - 锁：`flock` 直接取得 `/home/daivy/projects/RTsql/.git/full-test.lock`（未等待），持锁进程从 B01 启动前持续持有至 B18 结束后释放，批间未释放；未启动第二个全量。
  - 覆盖对账：实际 `ls tests/*.rs | sort` = 202 个文件，批次表文件目标 202 项、唯一 202 项 ⇒ missing 0 / extra 0 / duplicate 0。
  - 两口径：目标数 203 = 202 个 `tests/*.rs` + `--lib --bins` 单批；`test result:` 摘要行 204 条 = 202 个文件各 1 条 + lib 1 条 + bin 1 条；差额 1 源于 `--lib --bins` 批内 lib 与 bin 各产出一条结果行，不是缺漏或重复。
  - 计数合计：3137 passed / 0 failed / 3 ignored（`cli_test` 2 个既有 ignored + lib 1 个既有 ignored）。
  - 差额归因：Iteration 000 未运行全量，无当前工作区有效全量基线，不以旧基线作通过判据；相对 T5 前 `serializable_isolation_test` 17 个用例，本次新增 1 个用例（`serializable_multifile_conflict_aborts_whole_group`）后为 18。

### Experience Candidates

None

### 未解决问题

无本 Cycle 范围内的阻塞或未完成项。范围外既有项（ISS85、ISS86、ISS109 与父 Review 的 40001 字面量重复 Minor）保持未处理，本 Cycle 无新增 Issue 候选。

## Plan Review

- Review Result: accepted

**Findings**

- 范围与声明一致（偏差原因：无）：本 Cycle 提交 `712da35` 的 diff 为 `0f187a0..712da35`，仅 `tests/serializable_isolation_test.rs`（+254/-3）与 Cycle 文件（Act Response +79）；`src/**` 零改动，与 Act Response「实际改动」逐项一致，无未声明修改。新增 `serializable_multifile_conflict_aborts_whole_group`（`tests/serializable_isolation_test.rs:865`）与 5 个局部 helper（`wal_records`、`open_serializable_at`、`routed_plan`、`execute_routed_in_tx`、`routed_exec_ok_in_tx`）均直接服务 T5，无任务外能力。
- A11 / R8 / S7 闭合且测试有效：用例经 lib 真实文件与路由入口（主库 `open_with_isolation(Serializable)`、附加库 `open`、`plan_stage_routed`/`execute_stage_in_tx_routed`、`Database::{begin,commit}`、`close` 重开、`WalReader` 直读）覆盖合同全部要素——tx1 写两文件并组提交（主库 WAL 有 `GroupDecision(Commit)`，两库行可见）；tx2 在 tx1 提交前 begin，首写附加表返回 `SqlError`（SQLSTATE `40001`、固定前缀、点名 tx2 id），主库毒化，附加库活跃集为空且 WAL 长度不变（未开启参与事务、未触碰附加文件）；tx2 `COMMIT` 返回 `StorageError::SerializationFailure`（`sqlstate() == Some("40001")`、固定前缀），毒化与两库活跃集清理，两文件无 `GroupDecision(Abort)`；关闭重开两库仅有 tx1 行；整笔重试写两文件提交成功，终态重开同时含 tx1 与重试行。断言读返回值、SQLSTATE、WAL 与持久行集，无恒真或自证断言，无判定层或身份证明机制。
- 首次即 GREEN 的判别力成立（只读评估，未改产品代码造 RED）：Iteration 000 继承实现按 design D9 已满足 R8——`execute_stage_in_tx_routed_gated` 在主库写闸门内、附加参与事务开启（`src/pipeline.rs:1809-1812`）之前执行 `first_write_permitted`（`:1788-1792`）；组提交 `commit_member` 逐成员 `commit_mark_versions` → `commit_by_id`（`src/transaction/group.rs:185-222`），后者在事务记录过版本时递增 `write_epoch`（`src/transaction/manager.rs:400-414`）；毒化 `COMMIT` 分流到 `rollback`（`src/database.rs:1177-1186`、`:1450-1483`），经 `abort_member`（`src/transaction/group.rs:145-169`）清理且不写 `GroupDecision(Abort)`。若其中任一环节缺失或错序，测试会在首写未返回 40001、附加库活跃集/WAL 变化、毒化或活跃集残留、`GroupDecision(Abort)` 出现、重开出现部分写或重试失败处失败；首次通过是继承实现满足 R8，非断言失效。
- A12 / T6 记录自洽：受影响跨文件回归 8 批均退出码 0 / 0 failed（合计 103 passed）；M19 批次表 18 批（B01–B17 文件批次覆盖执行时实际 `ls tests/*.rs | sort` 的 202 个文件，B18 为 `--lib --bins`），每批退出码 0、failed 0，合计 3137 passed / 0 failed / 3 ignored。批次切分符合等分规则（B=ceil(202/12)=17，B01–B02 各 11、B03–B17 各 12），覆盖对账 missing/extra/duplicate 全 0；两口径自洽（203 目标 = 202 文件 + lib/bins 批；204 条 `test result:` = 202 文件 + lib + bin，差额 1 由 B18 的 lib/bin 两条结果行解释）；3 个 ignored 与既有标记一致（`cli_test` 2 + lib 1）。Act 记录「全量验证：直接获得锁」及持锁至 B18 结束、批间未释放、未启动第二个全量；无跳批、无未执行目标记通过、无并行多批迹象。批次顺序把 `--lib --bins` 放在末批而非 Runbook 示例的首批，已按「与计划的偏差」记录，与 Runbook 既有 2026-12-07 实例同型，结论等价，不阻塞。
- 非阻塞 Minor（偏差原因：Act 偏离，既有；来源 Iteration 000 Cycle 000 Review）：`StorageError::sqlstate()`（`src/storage/error.rs:236-240`）直接返回 `Some("40001")`，与 `pipeline::SERIALIZATION_FAILURE_SQLSTATE`（`src/pipeline.rs:1153`，`storage_error_sqlstate` 在 `:2398-2401` 使用）重复，未完全落实 design D4 的 pipeline 单点常量；行为与测试一致，不阻塞 Acceptance。判断：无需另立后续 task——无消费者可见风险，属一致性清理，可在后续 storage error 统一整理时顺带处理。
- 整体 Acceptance：A11（R8、S7）与 A12（T6 收尾）满足；父 Iteration 000 已 accepted 的 A1–A10 结论沿用成立——本 Cycle `src/**` 零改动，`src/` 自 `52aba27` 未变化，仅新增测试与 Cycle 记录，不改变已验收行为。范围外既有项 ISS85/ISS86/ISS109 与上述 Minor 保持未处理，无新增 Issue 候选。

**Evidence**

- 评审范围：`git diff --stat 0f187a0..712da35`（2 files：tests + cycle）；`git diff 0f187a0..712da35 -- tests/serializable_isolation_test.rs` 全文；`git diff --stat d73e848..712da35` 整体 change 边界；`git rev-parse HEAD` = `712da357da8741a09a8cf59135a702c0e25ce4d7`，`git status --porcelain` 空。
- A11 代码与测试：`tests/serializable_isolation_test.rs:28,37,43,57,67`（helper）、`:865-1057`（用例）；`src/pipeline.rs:1750-1793`（毒化首检与首写 epoch 校验）、`:1809-1820`（参与开启在首写校验之后）；`src/transaction/group.rs:145-169,185-222`；`src/transaction/manager.rs:110-131,305-323,400-414`；`src/database.rs:1173-1186,1216-1264,1450-1483`。
- A12 独立对账（Plan Review 只读核对）：执行时 `ls tests/*.rs | sort` = 202 文件；对批次表复算：文件目标 202 个、唯一 202、与排序文件清单逐项一致且顺序相同（missing 0 / extra 0 / duplicate 0），批次大小 11,11,12×15，计数合计 3137/0/3；`tests/cli_test.rs:907,928` 2 个 `#[ignore]`、`src/storage/file_storage.rs:2405` 1 个 `#[ignore]` 与 ignored 3 一致。
- 验证沿用（来源：本 Cycle Act Response「验证」节，覆盖未变化，按 act › 验证规则不重复运行）：T5 定向 `serializable_multifile_conflict_aborts_whole_group` 首次直接 GREEN（`1 passed; 0 failed; 17 filtered out`）；`serializable_isolation_test` 整目标 18 passed / 0 failed / 0 ignored；受影响跨文件回归 8 批（`group_tx_session_test` 8、`group_statement_matrix_test` 7、`cross_db_dml_test` 19、`cross_db_query_test` 21、`caller_operation_tx_test` 7、`insert_select_test` 12、`attach_session_test` 11、`serializable_isolation_test` 18）；M19 分批全量 18 批每批退出码 0 / failed 0，合计 3137 passed / 0 failed / 3 ignored，全量验证：直接获得锁。覆盖范围未变化（HEAD `712da35`，`src/**` 零 diff）。
- 父结论沿用：Iteration 000 / Cycle 000 Plan Review（A1–A3、A5–A10 满足）与 Iteration 000 / Cycle 001 Plan Review accepted（A4 闭合，父结论沿用）；`git log --oneline d73e848..HEAD -- src/` 仅 `3616f10`、`52aba27`，本 Cycle 未改 `src/`。
- 身份证明机制检查：本 Cycle diff 无 Hash/指纹、revision pin、run-id、session/execution ID、peer/host pin、worktree freeze、artifact manifest、日志 Hash 链或专用判定层；测试只观察真实入口返回值、SQLSTATE、WAL 与行集。Persisted Evidence 为 `none`，无需 Evidence 目录。

**Follow-up Decision**

- `accepted`：A11、A12 满足且无阻塞项；A1–A10 沿用成立；不需要当前 Cycle 修复，不创建 rework 或 replan Cycle；Iteration Plan 保持不变。
- tasks.md 的 T1–T6 已全部完成（Iteration 000 承载 T1–T4 且已 accepted；Iteration 001 承载 T5/T6 并在本 Review 接受），无剩余 Iteration，记录 `Next Cycle: None` 与 `Next Iteration: None`；不创建新 Iteration 或 Cycle。后续项目级同步（MS68 状态、SNAPSHOT、模块条目、收尾合并）由 docs-maintainer 收尾单元执行，本单元不调用。

**Next Cycle**

None

**Next Iteration**

None
