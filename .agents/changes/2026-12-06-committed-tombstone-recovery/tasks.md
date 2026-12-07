# tasks — 2026-12-06-committed-tombstone-recovery

需求与场景见 `proposal.md`，方案决定见 `design.md`。本文承载任务分配、Iteration Map、RTM 与验证分级。

## 任务清单

| Task | 内容 | Iteration |
|---|---|---|
| T1 | R1、R2、R3、R5 先行测试组：新文件 `tests/recovery_committed_tombstone_test.rs`（S1.1–S1.8、S2.1–S2.5 观察 RED；S3.1–S3.4 为改前改后都 GREEN 的守卫），修复前样本库入夹具并加 S5.1 用例 | 000 |
| T2 | D1 实现：`rebuild_pk_indexes` 的墓碑判定与调用点，注释同步；T1 全部用例 GREEN，受影响回归集通过 | 000 |
| T3 | R4、R6 先行测试组：新文件 `tests/recovery_unfinished_transaction_test.rs`（S4.1–S4.3、S6.1–S6.4），翻转 `session_lifecycle_test.rs` 的契约用例（S6.5）；观察 RED | 001 |
| T4 | D2、D3 实现：中和集合扩为「已知未提交」，重建门控加入该集合非空；S4.1–S4.3、S6.4 GREEN，守卫保持 | 001 |
| T5 | D4 实现：checkpoint 为「Begin 已落盘且没有终结记录落盘」的事务在位点之后保留 Begin 标记；S6.1–S6.3、S6.5 GREEN | 001 |
| T6 | 收尾验证：M19 分批串行全量与基线对账 | 001 |

## Iteration Plan

### Iteration 000: 索引重建对已提交删除的判定

- Tasks: T1, T2
- Depends on: None
- Stable result: 位点之前已提交的删除在触发重放的重开后不再产生索引条目。主键点查、二级索引等值查询、唯一值占用与表扫描一致，被删的主键与唯一值可以重插。删后重插同一主键的库（任何时序）能打开，修复前打不开的样本库能打开且数据正确。未提交与已回滚的删除、事务进行中 checkpoint 后提交或回滚，这四类既有结果保持。
- Verification boundary（受影响回归集，默认档）: 新测试文件全绿，加 `src/wal/recovery.rs` 所在的 `--lib` 与 20 个恢复、checkpoint、墓碑相关的集成测试目标，分三批串行，每批 `--test-threads=1`。命令见 Cycle 000 的 Verification。
- Diagnostic boundary: 失败排查限于 `src/wal/recovery.rs::rebuild_pk_indexes` 的回溯循环（`:1896–1978`）与调用点（`:1176`）、新测试文件与夹具。对照组先跑 `mvcc_tombstone_visibility_test` 与 `recovery_replay_convergence_test`。
- Non-goals: R4、R6 的中和集合、重建门控与 checkpoint 标记（Iteration 001）；proposal「明确不做」的全部内容。

### Iteration 001: 未结束与已回滚事务的恢复一致性

- Tasks: T3, T4, T5, T6
- Depends on: Iteration 000（分支序。D1 引入的「已知未提交」集合在本 Iteration 复用于 D2、D3；T3 的测试先于改动建立）
- Stable result: 已回滚删除的墓碑页落盘后崩溃不再丢行。显式事务未结束时发生 checkpoint（显式 `checkpoint()`、`close()` 或页驱逐），之后重开，该事务的插入不可见、删除被撤销，索引与扫描一致。同一进程内随后提交的事务照常生效。`close()`、`checkpoint()` 的运行期行为不变。
- Verification boundary（收尾验证分级：全量分批串行）: 判定依据是改动触及两个跨模块的生命周期原语。D4 在 checkpoint 九步里新增一个 WAL 写入点，checkpoint 被 CLI、serve、库 API 与备份共用；D2、D3 改变恢复的中和集合与索引重建的触发条件，影响每一次崩溃后的重开。按 `.agents/runbooks/m19-batched-full-regression.md` 执行，基线为 MS65 收尾全量（2026-12-06，提交 `6179ed5`：18 批 / 198 个目标 / 3052 passed / 0 failed / 3 ignored），其后 `src/` 只有一处文档注释改动。
- Diagnostic boundary: 失败排查限于 `src/wal/recovery.rs`（Step 1 分类 `:914–961`、Step 3 `:1171` 与 `mark_uncommitted_aborted` `:2188`、重建门控 `:1175`）、`src/wal/checkpoint.rs::checkpoint`（`:402–491`）、`src/wal/writer.rs::WalWriter`（`write_record` `:152–190`、`write_batch` `:345–393`）；调用面（`src/database.rs:1623`、`:1738`）只读核对；另有新测试文件与 `session_lifecycle_test.rs` 的翻转用例。全量批次失败先按失败用例所属文件归入上述边界，归不进的按 runbook「失败测试与本次改动无关」处理并停止。
- Non-goals: 修复前旧库的追溯修复；proposal「明确不做」的全部内容。

## 平衡审计

- 两个 Iteration 按故障域划分。000 只改索引重建里的一个判定，独立可交付，关闭 ISS83 的两个主要表现；001 改恢复的中和与重建门控、checkpoint 的 WAL 写入，合起来才是「未结束事务在重开后不生效」，缺一项都有场景失败（S6.1 依赖 D3 与 D4，S6.3 依赖 D4，S4.1 依赖 D2 与 D3）。两者验证分级不同（受影响回归集与全量），排障范围不同，不合并。
- 000 体量小（一个判定加一组测试与夹具），但形成完整可验证的结果，不因编号 `000` 而承载整个变更。
- 001 内 T4 与 T5 分立：两者改不同文件、关闭不同场景（S4.x 与 S6.4 对 S6.1–S6.3），可分别观察 RED→GREEN。T3 把 001 的先行测试一次建立，避免两次 RED 基准。T6 是全量执行本身，独立成任务。
- 没有可再合并的碎任务，也没有需要再拆的过重任务。

## Requirements Traceability Matrix

| Requirement | Task | First Test |
|---|---|---|
| R1（S1.1、S1.2） | T1→T2 | `tests/recovery_committed_tombstone_test.rs`：`deleted_row_absent_from_pk_lookup_after_redo`、`deleted_pk_is_reusable_after_redo`（RED：点查返回已删行、`Duplicate key`） |
| R1（S1.3） | T1→T2 | `unique_value_of_deleted_row_is_reusable_after_redo`（RED：`Duplicate key`） |
| R1（S1.4） | T1→T2 | `secondary_index_lookup_omits_deleted_row_after_redo`（RED：返回已删行） |
| R1（S1.5） | T1→T2 | `text_pk_deleted_row_absent_and_reusable_after_redo`（RED） |
| R1（S1.6） | T1→T2 | `encrypted_deleted_row_absent_and_pk_reusable_after_redo`（预期 RED，未实跑） |
| R1（S1.7、S1.8） | T1→T2 | `repeated_crash_recovery_stays_consistent`、`clean_reopen_after_recovery_stays_consistent`（RED） |
| R2（S2.1–S2.5） | T1→T2 | 五个 `…_opens_after_redo` 用例（RED：打开失败，`duplicate PK across chains`） |
| R3（S3.1–S3.4） | T1 | `uncommitted_delete_at_crash_keeps_row_visible`、`rolled_back_delete_without_flush_keeps_row_visible_after_crash`、`commit_after_midtx_checkpoint_survives_crash`、`rollback_after_midtx_checkpoint_then_clean_close`（守卫，改前改后 GREEN） |
| R4（S4.1–S4.3） | T3→T4 | `tests/recovery_unfinished_transaction_test.rs`：`aborted_delete_with_flushed_tombstone_keeps_row_visible_without_redo`、`aborted_delete_with_flushed_tombstone_consistent_with_redo`、`aborted_delete_after_midtx_checkpoint_keeps_row_visible`（RED：行消失或扫描与点查不一致） |
| R5（S5.1） | T1→T2 | `database_left_unopenable_by_old_recovery_opens`（RED：打开失败） |
| R6（S6.1–S6.3、S6.5） | T3→T5 | `inflight_insert_then_close_is_invisible_after_reopen`、`inflight_delete_then_close_is_undone_after_reopen`、`inflight_transaction_at_midtx_checkpoint_has_no_effect_after_crash`，以及翻转后的 `tests/session_lifecycle_test.rs::uncommitted_row_absent_after_reopen`（RED） |
| R6（S6.4） | T3→T4 | `inflight_transaction_with_flushed_pages_has_no_effect_and_index_matches`（RED：点查原行无行、点查插入行有行） |

无 Simplified 行：R1–R6 全部映射到任务与先行测试，没有需求裁剪。

## 交付与收尾

- 两个 Iteration 都被接受后，由 `docs-maintainer` 在主分支同步：ISS83 处置改为 fixed → 本变更；`.agents/docs/SNAPSHOT.md` 的 `src/database.rs` 条目中「显式事务已 `begin` 且未 `commit` 就 `close` 时……重开后该行仍被查到」改为新结果；已回滚删除丢行与未结束事务生效这两项候选随本变更处置，不另登记。不在本变更分支上执行。
- 变更收尾（Review Result `accepted`）后合并回主分支，产物入第二父。
