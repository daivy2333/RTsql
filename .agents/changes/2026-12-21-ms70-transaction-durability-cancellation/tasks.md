# 任务：MS70 事务终局、持久化与取消合同

## 任务清单

| 任务 | 标题 | Requirement | Iteration |
|---|---|---|---|
| T1 | WAL 提交写盘结果、粘性失败与单文件提交确认（ISS90） | R1 | Iteration 000 |
| T2 | shutdown / checkpoint / 组等待结果合同与消费端收口（ISS93） | R5, R1 | Iteration 000 |
| T3 | BufferPool 写盘取消安全（ISS89） | R3 | Iteration 001 |
| T4 | 事务句柄不可伪造、Drop/RAII 回收与死状态清理（ISS92） | R4 | Iteration 002 |
| T5 | 提交点、取消与失败终局状态机（ISS102，先确定性复现） | R4 | Iteration 002 |
| T6 | 写闸门终局交接与零泄漏（ISS88） | R2 | Iteration 002 |
| T7 | ISS113 确定性复现与测试支撑 | R7 | Iteration 003 |
| T8 | ISS113 根因修复：提交-检查点 / 组决议 / 中止序列化 | R7 | Iteration 003 |
| T9 | `close` 文件锁合同与文档对齐（ISS94） | R6 | Iteration 004 |
| T10 | 收尾 M19 分批全量、文档核对与同步清单 | R8 | Iteration 004 |
| T11 | 修复 ISS109：UPDATE→DELETE 回滚按无序集合重复还原索引条目（确定性还原与同根因排查回归） | R9, R8 | Iteration 005 |
| T12 | 提交终局跨任务诊断等待归属回归修复、确定性回归与最终树 M19 全量（含收尾清单） | R10, R8 | Iteration 006 |

执行依据（Task Definition）只写在当前 Iteration 的 Cycle；本文件只保留任务编号、标题、requirement 映射与 Iteration 规划。当前状态：Iteration 000（`iterations/000-durable-outcome-contract/000-initial.md`）最终 **accepted**（A3 缺口由 Iteration 005 / T11 修复后的 B02 整批 12 目标 0 failed 关闭，关闭证据追加在其 Plan Review）；按 M23 追加的 Iteration 005（`iterations/005-iss109-rollback-index-restore/000-initial.md`，承载 ISS109/T11，提交 `4d57bf9`）Plan Review **accepted**；Iteration 001（`iterations/001-buffer-pool-cancel-safety/000-initial.md`，T3/ISS89，提交 `40500a1`）Plan Review **accepted**（定向取消内联 10/0/0、B00 lib 648/0/1 + bins 0/0/0、B01 11 目标 91/0/0；`tests/*.rs` N=205）；Iteration 002（`iterations/002-tx-handle-and-cancel-terminality/000-initial.md`，T4/T5/T6，修复提交 `49bcc8e`，复审提交 `437d15da65`）Plan Review **accepted**（F1/F2/F3 关闭；B00 lib 663/0/1 + bins 0/0/0、B01 12 目标 148/0/0、B02 8 目标 123/0/0、内联 `commit_window::tests` 7/0/0；`tests/*.rs` N=206）；Iteration 003（`iterations/003-commit-checkpoint-race/000-initial.md`，T7/T8/ISS113，实现提交 `63930b5`）Plan Review **accepted**（T7 三类确定性用例在修复前代码真实 RED（退出 101）→ T8 后 GREEN；生产 `nm` 无测试暂停点符号；B00 lib 666/0/1 + bins 0/0/0、B01 12 目标 91/0/0、B02 9 目标 117/0/0、B03 补充 10 目标 131/0/0；基线/当前树各 10 次时序用例对比 0 失败，归属 ISS106/MS72；`tests/*.rs` N=206）；下一可执行 Iteration 004（`iterations/004-close-lock-and-delivery/000-initial.md`，T9/T10）已按 accepted 结果展开并置 **ready**（Gate 2 PASS；T9 → T10 顺序，T10 最终树全量等待 T9/README 同步与树冻结后持 `<git-common-dir>/full-test.lock` 执行；当前 N=206 ⇒ 19 批）。Review（2026-12-22）：Iteration 004 T9 合格并保留；T10 在 B06 因本 change 引入的诊断等待归属回归（`85bb14e` 将提交终局移入 `tokio::spawn`，task-local 语句阶段绑定不跨任务传播，`diagnostics_wait_test::commit_wait_classes_present` Queue=0ns）阻塞、A2 未满足，判 **replan-required**；按 M23 追加 Iteration 006 / T12（`iterations/006-diagnostics-wait-attribution/000-initial.md`，ready）承载修复、确定性回归、修复后最终树仓库级锁 M19 全量（含收尾清单）；**T10 的完成以 Iteration 006 的最终全量结果为准**，不得沿用修复前 B00–B05 部分结果。

## Iteration Plan

### Iteration 000: durable-outcome-contract

- Tasks: T1, T2
- Depends on: None
- Stable result: 持久化失败与关闭/组终局具有明确可观察合同——WAL `write_batch` 失败按确定未提交/结果未知分类并进入粘性失败，普通与检查等待统一返回真实结果；单文件提交只在确认持久后标提交/移出活跃；`WALBuffer::shutdown` 与 `close()` 传播刷盘失败；显式 `checkpoint`/`close` 遇未决组返回错误且不截断；组提交决议已持久但成员未收敛通过 `CommitOutcome::CommittedLocalPending` 暴露；`GroupDecision` 写盘未知不 unwind；旧锁定行为的测试完成迁移。
- Verification boundary: 受影响回归集（默认档，不取仓库级全量锁；按 M19 每批 8–12 目标、每批一次独立 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test … -- --test-threads=1 < /dev/null` 调用、批间严格串行）：
 - B00（1 目标）：`--lib --bins`；
 - B01（12 目标）：`wal_buffer_test`、`wal_auto_checkpoint_test`、`wal_writer_test`、`wal_handle_test`、`wal_integration_test`、`wal_record_test`、`checkpoint_test`、`checkpoint_command_test`、`checkpoint_skip_test`、`checkpoint_redo_reduction_test`、`write_failure_state_test`、`commit_failure_test`（新增）；
 - B02（12 目标）：`group_commit_protocol_test`、`group_recovery_test`、`group_statement_matrix_test`、`group_tx_session_test`、`caller_operation_tx_test`、`statement_cancellation_test`、`explicit_tx_test`、`default_isolation_test`、`single_writer_guard_test`、`cross_db_dml_test`、`truncate_test`、`insert_select_test`；
 - B03（8 目标）：`recovery_test`、`recovery_e2e_test`、`recovery_wal_convergence_test`、`recovery_committed_tombstone_test`、`recovery_unfinished_transaction_test`、`recovery_error_surface_test`、`wal_recovery_large_test`、`recovery_tail_persistence_test`；
 - 本 Iteration 结束时实际目标集合与批内目标数按执行时 `tests/*.rs` 重新核对（每批 8–12 目标，不重不漏）。
 - 既有 B02 偶发失败由 ISS109 承载（Iteration 005 / T11）；Iteration 000 的最终接受判定依赖 Iteration 005 落地后在最终代码重跑 B02 整批（12 目标）确认退出 0 / 0 failed。
- Diagnostic boundary: `src/wal/{record,writer,buffer}.rs`（失败分类、批回滚、等待结果、粘性失败、shutdown）、`src/storage/error.rs`（结果/错误变体与 sqlstate 保持）、`src/transaction/manager.rs::commit`（持久确认与失败清理）、`src/database.rs`（commit/close/checkpoint/maybe_auto_checkpoint/group wait/backup）、`src/transaction/group.rs`（决议错误分类/等待结果）、`src/executor/truncate.rs`、`src/cli/lifecycle.rs` 与 `src/cli/mod.rs`（checkpoint/close 错误呈现）、受影响测试目标。
- Non-goals: BufferPool 取消（T3/Iteration 001）；事务句柄归属/Drop（T4）、提交取消终局与 ISS102（T5）、写闸门终局释放（T6/Iteration 002）；ISS113 复现与修复（T7/T8/Iteration 003）；`close` 文件锁合同文档对齐（T9/Iteration 004）；页/WAL/文件格式与恢复协议更改；显式事务内 DDL（MS71）；公开门面收窄（MS72）；server 会话（MS75）；并行多写者；Lean 路线/`formal/`；项目级产物编辑。

### Iteration 001: buffer-pool-cancel-safety

- Tasks: T3
- Depends on: None（与 Iteration 000 无共享代码/无依赖；按计划顺序执行）
- Stable result: BufferPool 写盘 future 取消安全：`flush_all`、`flush_pages`、`flush_all_except`、`evict_one` 的取消不丢脏状态/驱逐候选、不让在途旧写与后续新写并发覆盖、不卡驱逐；`clock_hand` 不跨 await；写失败与取消恢复一致；取消后后续 flush 写出最新字节。
- Verification boundary: 受影响回归集（默认档，不取全量锁；M19 分批、批间串行、每批一次独立 `--test-threads=1 < /dev/null` 调用）：
  - B00（1 目标）：`--lib --bins`（含 BufferPool 内联取消测试）；
  - B01（11 目标）：`storage_test`、`file_storage_io_test`、`write_failure_state_test`、`concurrent_test`、`checkpoint_test`、`checkpoint_redo_reduction_test`、`drop_persistence_test`、`free_page_lifecycle_test`、`backup_test`、`btree_test`、`release_durability_precondition_test`。
- Diagnostic boundary: `src/storage/buffer_pool.rs` 的 `claim_dirty_for_write` / `flush_all` / `flush_pages` / `flush_all_except` / `flush_claimed` / `evict_one` / 帧状态与 `clock_hand` 同步化；测试夹具 `GatedWriteStorage`/`PrefixThenFail`/`RunThenFail`/`frame_state`。
- Non-goals: 事务提交/取消/WAL 协议（Iteration 000/002）；BufferPool 接口重设计或页格式变更；异步存储 trait 语义变更；驱逐策略/性能优化；其余 MS70 范围外项。

### Iteration 002: tx-handle-and-cancel-terminality

- Tasks: T4, T5, T6
- Depends on: Iteration 000（WAL 结果/错误分类、`CommitOutcome`/`PendingTransactionGroups` 等合同与 fail-stop 状态）；T4 → T5 → T6 顺序（T5 使用 T4 的 owner/内部状态/回收，T6 使用 T5 的终局状态与失败清理）。
- Stable result: 事务句柄只能由当前库活动事务持有（伪造/跨库/已终结拒绝）；Drop/RAII 与失败/取消回收清空活跃集、`tx_versions`、参与库与写闸门；死 `TransactionState` 清理；`CommitTxn` 入队前取消不提交、入队/持久确认后取消由终局任务完成且运行期与重开一致（ISS102 确定性测试 RED→GREEN）；写闸门在成功/失败/超时/取消各终局路径不提前释放、不泄漏，auto-commit 语句闸门随隐式事务终局（ISS88）。
- Verification boundary: 受影响回归集（默认档，不取全量锁；M19 分批、批间串行、每批一次独立 `--test-threads=1 < /dev/null` 调用）：
  - B00（1 目标）：`--lib --bins`；
  - B01（12 目标）：`commit_cancellation_test`（新）、`commit_failure_test`、`explicit_tx_test`、`statement_cancellation_test`、`default_isolation_test`、`default_concurrency_test`、`serializable_isolation_test`、`single_writer_guard_test`、`group_commit_protocol_test`、`group_statement_matrix_test`、`group_tx_session_test`、`caller_operation_tx_test`；
  - B02（8 目标）：`cross_db_dml_test`、`ctas_test`、`alter_table_test`、`tx_statement_test`、`session_lifecycle_test`、`recovery_unfinished_transaction_test`、`recovery_committed_tombstone_test`、`wal_buffer_test`。
- Diagnostic boundary: `src/transaction/manager.rs`（owner/状态、commit/abort 终局、回收跳过、`Transaction` 构造/Drop）、`src/transaction/session.rs`、`src/database.rs`（`begin`/`execute_in_tx`/`commit_dispatch`/`rollback`/reclaim/写闸门注册与释放）、`src/pipeline.rs`（auto-commit 隐式事务/闸门所有权/校验/错误呈现）、`src/executor/alter_table.rs` 与 CTAS 直调点、`src/transaction/group.rs`（成员/组闸门）、`src/transaction/commit_window.rs`（测试支撑）；受影响测试目标。
- Non-goals: ISS113 提交-检查点/组决议/中止并发根因修复（T7/T8/Iteration 003；T5/T6 不扩大 `session_gate` 覆盖，仅保持提交点取消语义）；BufferPool 取消（T3/Iteration 001）；`close` 锁文档（T9/Iteration 004）；页/WAL/文件格式或恢复协议变更；显式事务 DDL 语义（MS71）；公开门面收窄（MS72）；并行多写者；Lean 路线；项目级产物编辑。

### Iteration 003: commit-checkpoint-race

- Tasks: T7, T8
- Depends on: Iteration 002（T5 终局任务/状态机、T6 写闸门终局释放）；Iteration 000（组等待结果、pending 组错误合同、WAL 未知错误分类）。T7 → T8 顺序。
- Stable result: ISS113 从待确认静态推断转为确定性可判定用例并修复——单文件提交/并发 checkpoint、组提交主库 `GroupDecision`/参与者失败/主库 checkpoint、中止/检查点三类交错均有确定性暂停点 RED→GREEN；修复后并发 checkpoint 不截断未完成终局的恢复依据、崩溃重开保留已提交写入/未提交与中止语义正确；`session_gate` 覆盖终局段、主库未决组保留至全员确认、中止清理序列化；锁序 `write_gate → session_gate` 保持。
- Verification boundary: 受影响回归集（默认档，不取全量锁；M19 分批、批间串行、每批一次独立 `--test-threads=1 < /dev/null` 调用）：
  - B00（1 目标）：`--lib --bins`；
  - B01（12 目标）：`commit_cancellation_test`、`commit_failure_test`、`group_commit_protocol_test`、`group_statement_matrix_test`、`group_recovery_test`、`group_tx_session_test`、`recovery_committed_tombstone_test`、`recovery_unfinished_transaction_test`、`recovery_test`、`recovery_e2e_test`、`recovery_wal_convergence_test`、`checkpoint_test`；
  - B02（9 目标）：`checkpoint_skip_test`、`checkpoint_command_test`、`checkpoint_redo_reduction_test`、`wal_buffer_test`、`wal_auto_checkpoint_test`、`explicit_tx_test`、`statement_cancellation_test`、`default_isolation_test`、`single_writer_guard_test`；
  - B03（10 目标，Plan Review 补列，T8 `session_gate` 覆盖/组 pending/中止序列化受影响面）：`serializable_isolation_test`、`default_concurrency_test`、`caller_operation_tx_test`、`cross_db_dml_test`、`tx_statement_test`、`ctas_test`、`alter_table_test`、`session_lifecycle_test`、`wal_pair_integrity_test`、`backup_test`（Review 独立复跑合计 131/0/0，全部退出 0）。
- Diagnostic boundary: 测试支撑窗（优先扩展 `src/transaction/commit_window.rs` 的 `#[cfg(test)] pub(crate)` 最小路径限定门；必要时同型 `#[cfg(test)]` 模块，生产构建不可达）；`src/transaction/manager.rs::commit/abort_by_id` 与 `abort_cleanup_versions`；`src/transaction/group.rs::commit_group/commit_member/abort_member`；`src/database.rs`（`commit_with_participants`、`checkpoint_under_session_gate`、`close`、`checkpoint`、`reclaim_*`、`maybe_auto_checkpoint`、`Wait/RestoreOnDrop` 语义）；`src/wal/checkpoint.rs`；相关测试目标。
- Non-goals: 改 WAL 帧/记录格式、checkpoint 位点格式或恢复分类优先规则（不通过让 `AbortTxn` 覆盖 `CommitTxn` 修问题）；改 `Snapshot::is_visible`/隔离语义；`session_gate` 之外引入并行写者/按表锁重设计；性能优化（保持正确性优先，持锁变长记入风险）；BufferPool/close 文档/其他 MS70 范围外项。

### Iteration 004: close-lock-and-delivery

- Tasks: T9, T10
- Depends on: Iteration 000、Iteration 001、Iteration 002、Iteration 003（全部实现与测试结果稳定，T10 全量开始后不再改代码）；T10 的最终树必须包含按 M23 追加的 Iteration 005 / T11 修复，Iteration 005 未完成时 T10 不得开始（全量开始后任何代码改动作废重跑）。
- Stable result: `close` 文件锁合同与中英文 README、RustDoc、锁回归测试一致（文档对齐：锁随最后一个 `Database` 句柄/进程退出释放）；README 与模块边界同步清单与实现一致；最终树在仓库级排他锁下完整通过 M19 分批全量（覆盖对账 0，各批 0 failed）；ISS 处置与验证记录齐备，change 具备收尾条件。
- Verification boundary: T9 受影响目标（`database_file_lock_test`、`readonly_session_test`、`session_lifecycle_test`、`cli_test`、`cli_session_test`、`backup_test`、`backup_cli_test`、`checkpoint_command_test`、`checkpoint_skip_test`，M19 分批、批间串行、`--test-threads=1`）；T10 收尾全量档：在最终树冻结后、持有 `<git-common-dir>/full-test.lock` 期间按 M19 对执行时实际 `ls tests/*.rs | sort` 的全部测试目标分批（每批 8–12 目标、一次独立 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test … -- --test-threads=1 < /dev/null` 调用、批间严格串行；`--lib --bins` 单独一批）。当前 N=206（原 204 + Iteration 000 新增 `commit_failure_test.rs` + Iteration 002 新增 `commit_cancellation_test.rs`）⇒ B=ceil(206/12)=18 个文件批（前 10 批各 11 个、后 8 批各 12 个）+ 1 批 `--lib --bins` = 19 批；实施若新增测试文件，按 `B=ceil(N/12)`、前 `B×12−N` 批 11 个、其余 12 个重算（Iteration 002 当前 Cycle 修复后实测 `ls tests/*.rs | wc -l` = 206：7 个依赖 `commit_window` 的取消用例迁为 `#[cfg(test)]` 内联用例计入 `--lib`，`tests/commit_cancellation_test.rs` 保留 1 个 `group_window` 用例，`--lib` 内联单独计数 7/0/0；文件数与批数/分配不变）。取锁时机与等待策略：在 T9、Iteration 005 的 T11（ISS109 修复）与所有代码/测试/文档修改完成、最终树冻结后，执行 `exec 9>"$(git rev-parse --git-common-dir)/full-test.lock"; flock 9`（阻塞等待至锁释放或用户取消；记录直接获得/等待后获得；从第一批前持有到末批结束，成功/失败/取消/中断释放；无法加锁或用户取消按停止条件停止，不启动第二个全量；不在全量开始后改代码，否则作废重跑）。覆盖对账 missing/extra/duplicate 全 0，逐批保留退出码与 `^test result: ` 计数。
- Diagnostic boundary: `README.md`、`README.zh-CN.md`、`src/database.rs::close` 文档与 `tests/database_file_lock_test.rs`；收尾全量中任何失败目标按 M19 Runbook 单用例复核一次并记录；范围外产品缺陷按 M20/M23 报告，不在收尾扩范围。
- Non-goals: 显式 `File::unlock`/`close(self)` 驱动的锁释放与 closed 状态（D7 已拒绝，留 MS75 owned shutdown 候选）；任何新功能或行为变更（除 T9 文档/回归）；改写项目级产物（由主分支收尾单元处理）；页/WAL/文件格式/恢复协议变更；Lean 路线/`formal/`。
- Review/状态（2026-12-22）：Review 判 `replan-required`——T9 合格并保留（A1 满足）；T10 在 B06 因本 change 引入的诊断等待归属回归阻塞、A2 未满足；按 M23 追加 Iteration 006 / T12 承载修复、确定性回归、修复后最终树仓库级锁 M19 全量（含收尾清单）。**T10 的完成以 Iteration 006 的最终全量结果为准**（不得沿用修复前 B00–B05 结果）；不创建 Iteration 004 同目录 replan Cycle。

### Iteration 005: iss109-rollback-index-restore

- Tasks: T11
- Depends on: Iteration 000（T1/T2 实现已落地于 `68d4662`，`TransactionManager::abort_local_cleanup` 使 `abort_cleanup_versions` 在提交失败本地清理路径新增可达性）；与 Iteration 001–004 无实现依赖；T11 只改事务回滚/中止清理的索引还原路径与测试。
- Stable result: ISS109 修复——显式事务对同一行 UPDATE→DELETE（含多次 UPDATE、UPSERT DO UPDATE、rekey 交换、PK→NULL/keyless、INSERT→UPDATE→DELETE、多行/跨表等版本链形态）回滚时，PK、唯一与二级索引按版本链确定性还原为每个存活版本各恰 1 条，不再依赖 `HashSet` 迭代顺序、不重复插入、不残留指向已中止或中间版本的条目；`search_all(key)` 恰 1 条，点查与全表扫描各 1 行；U→T 与 T→U 两种清理顺序均由确定性测试覆盖且终态一致；同根因出现点已分类并闭环；修复后在最终代码上重跑 MS70 Iteration 000 的 B02 整批（12 目标）退出 0 / 0 failed。
- Verification boundary: 受影响回归集（默认档，不取仓库级全量锁；M19 分批、`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`、每批 8–12 目标、一次独立 `cargo test … -- --test-threads=1 < /dev/null` 调用、批间严格串行；按执行时实际 `tests/*.rs` 核对目标不重不漏）：
  - B00（1 目标）：`--lib --bins`（含 `src/transaction/manager.rs` 内联确定性清理顺序测试，如适用）；
  - B01（12 目标，原样重跑 Iteration 000 的 B02 恢复条件）：`group_commit_protocol_test`、`group_recovery_test`、`group_statement_matrix_test`、`group_tx_session_test`、`caller_operation_tx_test`、`statement_cancellation_test`、`explicit_tx_test`、`default_isolation_test`、`single_writer_guard_test`、`cross_db_dml_test`、`truncate_test`、`insert_select_test`；
  - B02（12 目标，索引/回滚/事务受影响面，含 T1 提交失败本地清理路径与 keyless 回归）：`update_index_maintenance_test`、`upsert_test`、`mvcc_abort_test`、`mvcc_tombstone_visibility_test`、`dml_tombstone_abandon_window_test`、`index_manager_test`、`secondary_index_test`、`non_int_primary_key_test`、`non_int_unique_constraint_test`、`composite_index_lifecycle_test`、`commit_failure_test`、`keyless_row_test`；
  - B03（9 目标，页所有权/键编码/二级索引/恢复受影响面）：`index_page_ownership_test`、`key_type_conformance_test`、`non_int_secondary_index_test`、`string_secondary_index_test`、`recovery_committed_tombstone_test`、`recovery_unfinished_transaction_test`、`mvcc_commit_test`、`tx_statement_test`、`keyless_eq_routing_test`；
  - 若 T11 新增测试文件或发现其它受影响目标，按同一 M19 规则重算批次并记录覆盖对账；本 Iteration 不运行无过滤全量、不取仓库级全量锁（WHOLE-SUITE 档留 Iteration 004 / T10 在最终树冻结后执行）。
- Diagnostic boundary: `src/transaction/manager.rs` 的 `abort_cleanup_versions` / `restore_tombstone_index_entries` / `versions_created_by` / `read_prev_index_keys` 与 `commit_with_tables`/`abort_local_cleanup` 对清理的调用；`src/executor/update.rs`/`upsert.rs`/`delete.rs`/`insert.rs` 的索引换指与反向映射（只读核对，如需同根因修正由 T11 Task Definition 界定）；`src/storage/btree/index_manager.rs` 的 `search_all`/`insert`/`update`/`delete_exact`/`delete_exact_rebalancing`/`find_key_by_row_id`（核对幂等与重复键语义，不修改其全局语义）；`tests/explicit_tx_test.rs`、`tests/mvcc_abort_test.rs` 与 `src/transaction/manager.rs` 内联测试；同根因出现点（`src/wal/recovery.rs::rebuild_pk_indexes`、`src/storage/data/table_manager.rs` 索引重建/列重写、`src/executor/create_index.rs::backfill_tree` 等）只读核对与分类。
- Non-goals: 重设计索引多版本化或改变索引树允许同键多条目的既有语义/格式；改 WAL/页/文件/恢复协议/隔离语义/写闸门分派；修改或弱化既有 `explicit_tx_test` 断言；返工 T1/T2 已交付实现或改写 Iteration 000/其它已交接 Cycle；BufferPool/事务句柄/Drop/取消终局/ISS113/close 文档（Iteration 001–004）；项目级产物/README/`formal/`；最终 M19 全量（Iteration 004 T10）；新增依赖/身份证明机制/判定层/专用脚本/`evidence/`。

### Iteration 006: diagnostics-wait-attribution

- Tasks: T12
- Depends on: Iteration 002（引入回归的提交终局 spawn 路径 `85bb14e`）与 Iteration 003（终局 `session_gate` 覆盖 `63930b5`）；Iteration 004 T9 与 README 同步（`82780b2`/`b92e4b2`）及 Iteration 005 T11（`4d57bf9`）已落地保留；T12 最终树必须包含全部已 accepted 实现，**T10 的完成以本 Iteration 最终全量结果为准**。
- Stable result: 诊断等待归属回归修复——单文件提交终局（及同根因组提交成员终局）在 `tokio::spawn` 子任务中的 WAL flush 等待（及子任务内页读/清理等待）仍归属发起该语句的 `Wal` `commit` 阶段并计入该语句摘要（`Category::Queue > 0`），不泄漏到其它语句摘要；既有 `tests/diagnostics_wait_test.rs::commit_wait_classes_present` 断言不改并转 GREEN，新增确定性回归在修复前 RED（`Queue=0ns`）、修复后 GREEN；M22 诊断观察语义/SQL 结果/错误文本/SQLSTATE 不变，`record_wait` 容错策略与公开诊断模型不改；修复后最终树冻结并在仓库级排他锁 `<git-common-dir>/full-test.lock` 下完成 M19 分批全量（覆盖对账 missing/extra/duplicate 全 0、逐批退出 0 / 0 failed），并产出以最终全量通过的树为准的收尾同步清单（模块条目 MOD01/02/05/06/07/08、MS70 状态建议、README 中英文项、Issue 指针；本次回归 Issue 由 Recorder 登记/关闭）。
- Verification boundary: 修复验证（受影响回归集，默认档、不取全量锁；`--test-threads=1 < /dev/null` 逐目标独立/单用例串行）：`diagnostics_wait_test`（新增确定性回归 RED→GREEN + 既有 6 用例断言不动）、`diagnostics_facade_test`、`diagnostics_statement_test`、`diagnostics_comparison_test`、`commit_cancellation_test`、`commit_failure_test`、`group_commit_protocol_test`、`group_statement_matrix_test`、`group_tx_session_test`、`caller_operation_tx_test`、`explicit_tx_test`、`wal_buffer_test`、`checkpoint_command_test`、`checkpoint_skip_test`（按最终修复面在 Task Definition 核对）；`cargo check --all-targets` 退出 0 无新增告警。全量档（WHOLE-SUITE，收尾验证分级）：修复后最终树冻结后持 `<git-common-dir>/full-test.lock`，按执行时实际 `ls tests/*.rs | sort` 做 M19 分批全量（当前 N=206 ⇒ 18 文件批 + `--lib --bins` = 19 批；若新增测试文件按 `B=ceil(N/12)` 重算），每批一次独立 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test … -- --test-threads=1 < /dev/null`，批间严格串行、逐批退出 0 / 0 failed、覆盖对账 missing/extra/duplicate 全 0；不得沿用修复前 B00–B05 结果。
- Diagnostic boundary: `src/diagnostics.rs`（`STATEMENT_STAGES` 不透明捕获/作用域恢复 helper、`WaitSlot`/`wait_timing_start`/`record_wait`/`PageReadTimer` 语义保持）、`src/wal/buffer.rs`（`enqueue_commit_checked`/`PreparedCommit::wait` 起点捕获与 Queue 记账）、`src/transaction/manager.rs`（`commit_terminal_owned` spawn 与 `finish_commit_terminal`/失败清理）、`src/transaction/group.rs`（`commit_group` 决议后 spawn 内 `commit_member`）、`src/database.rs`（`commit` 的 `Wal` `commit` 阶段与 `commit_tx_terminal`/`commit_with_participants`）、`tests/diagnostics_wait_test.rs`；全量中任何失败目标按 M19 Runbook 单用例复核一次并记录，不跳过批次。
- Non-goals: 改 SQL 结果/错误文本/SQLSTATE、隔离/恢复/写闸门/ISS113/提交终局取消安全与状态机；改 WAL/页/文件/恢复协议/公开 API；把 `record_wait` 的 `try_with` 静默丢弃改成掩盖或弱化/删除既有断言；新增诊断字段/配置/直写出口（M22）、新依赖、身份证明机制、判定层、专用脚本、`evidence/`；重做 Iteration 004 T9 文档/锁回归或改写已交接 Cycle；修改项目级产物/README/Issue 条目（收尾由 docs-maintainer/Recorder 执行）、`formal/`/Lean/主仓库工作区；返回同步等待破坏 T5/T6 取消安全。

## 平衡审计

- **Iteration 000** 承载 T1、T2：T1（WAL 写盘失败分类、批回滚、粘性 fail-stop、统一 checked 等待与提交确认）与 T2（shutdown 结果、显式 checkpoint/close 未决组错误、组等待 `CommittedLocalPending`、`GroupDecision` 未知不 unwind 与消费端）共同形成“持久化失败与关闭/组终局可观察”的稳定结果：T2 依赖 T1 的错误分类与 WAL 粘性状态，拆开会让 shutdown/close 的失败分类无来源或提交仍吞错；两者故障域同属持久化失败结果的产生与传播，验证面共用 WAL/checkpoint/group/恢复回归。T1 只改 WAL/提交/Early error surface 与 fail-stop，不引入事务句柄/取消终局大改（留 Iteration 002）；T2 不把 BufferPool/ISS113/close 文档混入。
- **Iteration 001** 承载 T3：ISS89 与事务协议不共享代码（MS70 拆分信号明确可按故障域拆分），作为独立故障域形成 BufferPool 取消安全稳定结果；`--lib --bins` 内联测试加存储/检查点/并发回归即可独立验证与诊断。与 Iteration 000 无依赖，编号在后仅为计划执行顺序。**状态：accepted（2026-12-22，提交 `40500a1`，Plan Review accepted；定向 10/0/0、B00 648/0/1 + bins 0/0/0、B01 91/0/0；基线敏感性 5 failed/5 passed 后还原 diff 为空）。**
- **Iteration 002** 承载 T4、T5、T6：T4（句柄归属/Drop/死状态）是 T5/T6 的句柄与回收基础；T5（提交点、不可取消终局任务、取消/失败/未知状态机，ISS102 确定性复现）决定终局分类；T6（写闸门在成功/失败/超时/取消各终局路径的释放与零泄漏，ISS88）依赖 T4/T5 的终局与清理结果，三者共同形成“句柄不可伪造、取消与恢复一致、闸门不泄漏”的稳定事务生命周期结果，诊断范围同源（manager/database/pipeline/group）。拆分审计：T5 明确不扩大 `session_gate` 覆盖以保留 ISS113 的独立复现窗口，因此不与 Iteration 003 合并；T6 的闸门故障域独立于提交-检查点竞态但仍共享终局状态，拆到别处会让取消路径的闸门语义悬空。**状态：accepted（2026-12-22，修复提交 `49bcc8e`，复审提交 `437d15da65`，Plan Review accepted；F1/F2/F3 关闭，B00 lib 663/0/1 + bins 0/0/0、B01 12 目标 148/0/0、B02 8 目标 123/0/0、内联 `commit_window::tests` 7/0/0；敏感性 RED 后还原 diff 空；N=206）**。
- **Iteration 003** 承载 T7、T8：T7（测试支撑与三类确定性 RED）满足 MS70 拆分信号“新增提交暂停点先做独立验证”，并与 T8 形成同一 ISS113 根因的复现→修复闭环；T8 修复单文件/组决议/中止三类同根因路径，需 T5/T6 终局状态与闸门结果稳定后实施；两者分任务保持 RED 证据独立，但属同一 Iteration（同一提交-检查点并发故障域、同一验证边界与诊断范围）。**状态：accepted（2026-12-22，实现提交 `63930b5`，Plan Review accepted；ISS113 三类确定性 RED→GREEN，生产不可达，B00 666/0/1 + bins 0/0/0、B01 91/0/0、B02 117/0/0、B03 补充 131/0/0；时序用例基线与当前树各 10 次对比 0 失败归 ISS106/MS72；N=206）**。
- **Iteration 004** 承载 T9、T10：T9（ISS94 文档对齐+锁回归）是轻量交付闭合但会改 README/测试，必须与全量门同 Iteration 且排在 T10 前；T10 冻结最终树后执行仓库级锁下的 M19 全量，形成整个 change 的交付稳定结果。T9 不拆为单独 Iteration 因单个文档/小回归不构成足够阶段成果；T10 不拆到独立 Iteration 因全量验证必须在最后一次代码/文档/测试修改之后、且无后续改动才有效（MS69 先例将收尾全量并入最后修复 Iteration）。**状态：T9 合格保留、T10 阻塞（2026-12-22 Plan Review 判 `replan-required`：本 change 引入的诊断等待归属回归使 B06 `diagnostics_wait_test::commit_wait_classes_present` 确定性失败（Queue=0ns），T10/A2 未满足；按 M23 追加 Iteration 006 / T12；T10 的完成以 Iteration 006 的最终全量结果为准，不得沿用修复前 B00–B05 结果）**。
- **Iteration 005** 承载 T11：T11 修复 ISS109（`abort_cleanup_versions` B 趟按 `HashSet` 顺序重复还原索引条目，MS70 T1 的 `abort_local_cleanup` 也到达该函数），补齐确定性回归并关闭 Iteration 000 A3 的 B02 缺口；单独成 Iteration 是因为它需要新的根因调查、设计选择（design D10）、Task Definition、Gate 2 与 B02 重跑，且不并入已交接的 Iteration 000；同根因的 `abort_cleanup_versions` A/B 桶与三类索引分支一并覆盖，不扩到索引多版本化或无关优化。**状态：accepted（2026-12-22，提交 `4d57bf9`，Plan Review accepted；B02 整批 12 目标 154/0/0，目标用例连续 32/32 通过）**。
- **Iteration 006** 承载 T12：诊断等待归属回归修复（`commit_terminal_owned` 与同根因 `group.rs` 决议后 spawn 的语句阶段作用域恢复）、确定性回归（新增 `tests/diagnostics_wait_test.rs` 用例，RED 修复前 Queue=0ns → GREEN 修复后 Queue>0；既有断言不动）、修复后最终树仓库级锁 M19 分批全量与收尾同步清单。T12 合并为一个 Iteration：修复与最终全量必须同 Iteration（全量只能在修复后最终树冻结后运行，T10 不能沿用修复前 B00–B05），修复需要新的 Current-State Evidence、design D11、Task Definition 与 Gate 2，不能并入已交接的 Iteration 004（其 Forbidden 禁止产品代码/行为改动）；按 M23 追加而非预建/另建 change。**状态：ready（2026-12-22，Cycle `iterations/006-diagnostics-wait-attribution/000-initial.md` 已展开，Gate 2 PASS；当前 N=206 ⇒ 19 批，若新增测试文件按 `B=ceil(N/12)` 重算）**。
- **任务归属与依赖**：T1–T2 → Iteration 000；T3 → Iteration 001；T4–T6 → Iteration 002；T7–T8 → Iteration 003；T9–T10 → Iteration 004；T11 → Iteration 005；T12 → Iteration 006。每个任务只属于一个 Iteration；除下面注明的最终接受依赖外，Iteration 依赖只指向更早 Iteration（000 无；001 无；002 依赖 000；003 依赖 002 与 000；004 依赖 000–003；005 依赖 000 的实现，不依赖 001–004；006 依赖 002/003 的实现与 004 T9/README 同步、并包含 005 accepted 实现）。依赖方向：**Iteration 005 依赖 Iteration 000 的实现**（`abort_cleanup_versions` 与 `abort_local_cleanup` 已在 `68d4662` 落地）；**Iteration 000 的最终接受判定依赖 Iteration 005 落地后在最终代码重跑 B02 整批（12 目标）退出 0 / 0 failed**；Iteration 004 的 T10 最终树全量必须包含 Iteration 005 的修复并在其完成后执行。首个 Iteration 仅覆盖持久化/关闭/组终局合同，不承载整个 change。**当前依赖前沿（2026-12-22 Plan Review）：Iteration 000 accepted、Iteration 001 accepted、Iteration 002 accepted、Iteration 003 accepted、Iteration 005 accepted；Iteration 004 阻塞（T9 合格保留、T10 待最终树全量）；按 M23 追加的 Iteration 006 / T12（`iterations/006-diagnostics-wait-attribution/000-initial.md`，ready）为下一可执行 Iteration；T12 修复并完成最终树仓库级锁 M19 全量后，T10 的完成与 Iteration 004 最终接受以该全量结果为准（不得沿用修复前 B00–B05），随后全部 change 任务完成，进入收尾同步（docs-maintainer / Recorder）。**
- **Iteration 005 平衡与拆分信号**：ISS109 修复与其确定性回归是一个内聚结果（根因同属 `abort_cleanup_versions` 的版本链/索引还原），不拆为多个 Iteration；若修复需要改变 `IndexManager::insert` 的跨模块公共语义、索引树格式或超出事务回滚域，按 M24 记录专家结论并停下回报用户拍板；若同根因出现点跨模块且修复范围明显变大，停止并回报 Plan。
- **拆分信号**：若 T1 的 `write_batch` 批回滚/失败分类因 OS/文件语义不可在现有范围验证，或需要改变 WAL 帧/记录格式，停止回报 Plan（按 MS70 拆分信号“改变 WAL 帧语义先做独立验证”）；若 T3 需要改 `AsyncStorage` trait 必需语义或无法在取消安全下避免旧写覆盖，停止回报 Plan 拆分；若 T2 的显式 checkpoint/close 错误合同导致大量非测试调用方行为分叉或需要改 CLI 退出码矩阵，停回报 Plan 确认；若 T5/T6 需要改变事务隔离/提交协议或引入新身份机制，停止回报；若 T7 RED 不出现、或 T8 修复需要改恢复协议/WAL 帧/checkpoint 位点格式，停止回报 Plan；若 T9 选择显式 unlock/closed 状态扩大范围，停回报由用户决定；若 M19 全量暴露范围外产品缺陷，按 M20/M23 报告而不扩范围修补；若 T12 修复需改 `record_wait` 容错策略掩盖、弱化既有断言、改 SQL 结果/错误文本/SQLSTATE/公开 API/诊断默认行为，或扩展跨模块公共面/依赖/格式，停止并回报 Plan（M24/M20/M23）；若诊断归属同根因出现点跨模块且范围明显变大，停止并回报 Plan；若 Iteration 006 最终全量在任何批次失败，按停止条件记录复核并不启动第二轮未修复全量，T10/Iteration 004 不得以修复前结果替代。
