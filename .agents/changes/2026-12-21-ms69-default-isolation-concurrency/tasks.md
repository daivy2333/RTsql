# 任务：MS69 默认隔离与并发写正确性

## 任务清单

| 任务 | 标题 | Requirement | Iteration |
|---|---|---|---|
| T1 | 默认 RepeatableRead 快照接入与读路径可见性 | R1, R2, R7 | Iteration 000 |
| T2 | 过期快照写冲突 40001/毒化与写闸门可见性交接 | R3, R4, R7 | Iteration 000 |
| T3 | 组提交成员 `commit_by_id` 账目清理 | R6, R7 | Iteration 000 |
| T4 | 默认/RC auto-commit 写独占串行与并发写回归 | R5, R7 | Iteration 001 |
| T5 | 并发写/冲突率基准更新与基线残留收口 | R7 | Iteration 001 |
| T6 | 中英文 README 与模块边界同步清单收尾（原 M19 全量门移交 T8） | R7 | Iteration 001 |
| T7 | 修复 ISS110：打开期 tx-id 水位建立与缺水位默认 RR 可见性（只读与读写） | R1, R2, R7 | Iteration 002 |
| T8 | 修复后 M19 分批全量重跑与收尾（承接 T6 全量门） | R7 | Iteration 004 |
| T9 | 修复 ISS111：默认 RR/RC auto-commit DDL 恢复共享写闸门（保持 DML/CALL 独占与并发边界） | R5, R7 | Iteration 003 |
| T10 | 中英文 README 写闸门适用面同步与模块边界核对 | R7 | Iteration 003 |
| T11 | 修复 ISS112：事务内 checkpoint 后提交的已提交版本在崩溃恢复后存活 | R1, R2, R3, R7 | Iteration 004 |

执行依据（Task Definition）只写在当前 Iteration 的 Cycle；本文件只保留任务编号、标题、requirement 映射与 Iteration 规划。

## Iteration Plan

### Iteration 000: default-rr-contract

- Tasks: T1, T2, T3
- Depends on: None
- Stable result: 默认 RepeatableRead 的显式事务合同成立——begin 快照贯穿扫描/索引/DML 读路径，无脏读、无不可重复读、同事务不出现新旧两版（ISS87）；过期快照写已提交变化以 SQLSTATE `40001` 中止并毒化整笔、可整笔重试，互不相交写不被全局中止；显式事务写闸门在提交/中止可见性更新完成后交接；组提交成员 `commit_by_id` 清理 `tx_versions`（ISS86）；ReadCommitted 语句视图与 Serializable 保守判据保持。
- Verification boundary: 受影响回归集（默认档）——`--lib`、`--bins`、`default_isolation_test`、`mvcc_tombstone_visibility_test`、`tx_statement_test`、`serializable_isolation_test`、`single_writer_guard_test`、`isolation_level_test`、`explicit_tx_test`、`concurrent_test`、`statement_cancellation_test`、`group_tx_session_test`、`group_commit_protocol_test`、`cross_db_dml_test`、`full_table_dml_test`、`upsert_test`。按 M19 每批 8–12 目标、独立 `cargo test … -- --test-threads=1` 调用、批间串行；不取仓库级全量锁（非全量档）。全量收尾留 Iteration 004 / T8（原计划留 Iteration 001 T6，后因 ISS110 移交 Iteration 002，再因 ISS111 移交 Iteration 003，再因 ISS112 移交 Iteration 004）。
- Diagnostic boundary: `src/transaction/manager.rs` 的 `TxRegistry`/`commit_by_id`/poison 与快照访问；`src/transaction/group.rs` 的成员提交/中止；`src/database.rs` 的 `statement_snapshot`、`commit_dispatch`/`commit_with_participants`/`rollback`/`reclaim_implicit_tx` 闸门释放；`src/pipeline.rs` 的毒化检查、DML 快照穿线与错误映射；`src/executor/{data_scan,update,delete,upsert,insert}.rs` 的可见性与行解析；受影响测试目标。
- Non-goals: T4 的 auto-commit 独占闸门与 ISS85 并发写数据损坏修复（Iteration 001）；T5 基准；T6 文档与全量回归；并行多写者/跨进程多写；DDL 回滚/DDL 冲突判据；索引条目多版本化或删除/改键旧快照行重建；server 协议；Lean change；文件/WAL/格式变更。

### Iteration 001: concurrent-write-and-delivery

- Tasks: T4, T5, T6
- Depends on: Iteration 000
- Stable result: 默认 RR（与 RC）auto-commit 写语句独占串行，并发同行自增与同主键插入结果串行等价、无丢失更新/重复可见行/`Key not found`（ISS85）；并发写/冲突率基准更新并可运行；锁定旧默认语义的基线在受控范围内收口；中英文 README 与实际合同一致；模块边界同步清单交付后续收尾。原 T6 的 M19 分批全量收尾门因只读会话回归阻塞，按 M23 移交 T8 在修复后重跑（先因 ISS110 移交 Iteration 002，ISS110 修复后因 ISS111 移交 Iteration 003，ISS111 修复后因 ISS112 移交 Iteration 004；修复前 B01 失败不构成全量通过）。
- Verification boundary: 受影响目标（`default_concurrency_test` 等新增/改写目标、`--lib`、`--bins`、`serializable_isolation_test`、`single_writer_guard_test`、`isolation_level_test`、`statement_cancellation_test`、`group_*`、`cross_db_dml_test` 等）；基准 `cargo bench --bench concurrent_bench -- --test` 冒烟；README 中英文人工逐条核对；模块边界同步清单。M19 分批全量门移交 Iteration 004 / T8（修复后持 `<git-common-dir>/full-test.lock` 完整重跑）。
- Diagnostic boundary: `src/pipeline.rs` 的 `AutoCommitWriteGate`/附加目标闸门与提交路径；`src/database.rs` 的写闸门获取与终结释放；`benches/concurrent_bench.rs`；`README.md`/`README.zh-CN.md`；全量批次失败目标与旧语义测试残留移交 T8。
- Non-goals: 新增隔离级别或语句级入口；并行多写者/跨进程多写；DDL 回滚/server/协议/性能套件（MS75+/MS78）；索引多版本化；Lean change；ISS110 缺水位修复（Iteration 002）、ISS111 修复（Iteration 003）与修复后全量重跑（Iteration 004 / T8）。

### Iteration 002: iss110-missing-watermark

- Tasks: T7
- Depends on: Iteration 000（accepted 默认 RR 合同）；Iteration 001（T4/T5 的独占 auto-commit 写闸门/基准与 T6 的中英文 README/模块边界同步清单已由 Cycle 000 交付；本 Iteration 不返工 T4/T5/T6 已交付结果）
- Stable result: 打开期 tx-id 水位在只读与缺水位读写打开上正确建立：只读会话（auto-commit 查询、显式事务 begin 快照、`RowCursor`、`ANALYZE TABLE`、CLI `--readonly`、只读 ATTACH、`rtsql backup` 副本验证）看到全部存量已提交行并保持零写入；无站点/无 WAL 的备份副本 `.db` 与 legacy 固定样本在只读/读写打开下可见存量行且新事务 id 严格大于可观察历史 id、不复用旧 id；删除墓碑不复活；默认 RR 的 `Snapshot::is_visible` 可见性规则、`statement_snapshot`/`statement_view` 映射与 RC/Serializable/40001/毒化/写闸门合同保持。（T7 已由 Cycle 000 交付并验证满足；原本轮 T8 的修复后 M19 全量门因 ISS111 阻塞移交 Iteration 003，又因 ISS112 移交 Iteration 004 / T8，修复前 B01–B03 通过不构成修复后全量通过。）
- Verification boundary: T7 定向 RED/GREEN 与受影响回归（M19 分 3 批，每批 8–12 目标、一次独立 `cargo test … -- --test-threads=1`、批间串行、stdin `/dev/null`；不取全量锁）；修复后 M19 分批全量门移交 Iteration 004 / T8（按实际 N 计算批次并持仓库级排他锁完整重跑，当前 N=204 ⇒ 18 批）。
- Diagnostic boundary: `src/database.rs::assemble` 的只读/读写水位解析、站点水位读取、页扫描兜底与 `advance_past`；`src/storage/data/table_manager.rs` 的活基表数据页版本头扫描 helper；`src/transaction/version_chain.rs` 的哨兵/水位取值 helper；`src/transaction/manager.rs`/`tx_id.rs` allocator；`src/cli/lifecycle.rs` 备份验证；T7 相关测试目标（`readonly_session_test`、`backup_cli_test`、`backup_test`、`table_statistics_test`、`legacy_compat_test`、`diagnostics_wait_test`、`encryption_test` 等）。全量批次失败目标移交 Iteration 004 / T8。
- Non-goals: 修改 `Snapshot::is_visible` 可见性规则、`statement_snapshot`/`statement_view` 映射或引入只读专用冻结快照；把读写会话默认 RR 降级回无快照；改页格式/文件头/WAL 记录/恢复协议/checkpoint 行为/`backup_to` 单 `.db` 产物形态或数据迁移；新增依赖/身份证明机制/判定层/专用脚本/Evidence；编辑项目级文档（milestones、全局 tasks、模块条目、M/I/R、SNAPSHOT、Issue、README）；返工 T4/T5 行为或弱化/改写既有产品合同测试；并行多写者/跨进程写/DDL/性能套件/Lean change；ISS111 修复、DDL 写闸门分类与修复后全量门（移交 Iteration 003，后因 ISS112 再移交 Iteration 004）。

### Iteration 003: iss111-ddl-shared-gate

- Tasks: T9, T10
- Depends on: Iteration 000（accepted 默认 RR 合同）；Iteration 001（T4/T5/T6 已交付结果：写闸门模型、并发写基准、README/模块边界同步清单）；Iteration 002（T7 已交付并满足的 ISS110 缺水位修复；T8 的修复后 M19 全量门因 ISS111 阻塞移交本 Iteration，又因 ISS112 移交 Iteration 004）
- Stable result: ISS111 修复——默认 RR/RC auto-commit DDL 恢复共享写闸门（DML/CALL 仍独占串行，Serializable 全写形状仍独占，显式事务首写、路由附加 DML 目标、只读 25006 边界保持，备份停写窗口与共享 DDL 互斥），既有 MS37/MS40 DDL 在途窄化并发合同恢复（同表点名拒绝/在途读拒绝保持/ADD COLUMN 等待/跨表不受影响/重开一致，既有两 RED 用例不改断言全绿），同源待确认项（CREATE INDEX、ADD/DROP CONSTRAINT、RENAME）经共享 guard 恢复既有语义并有测试/回归覆盖；中英文 README 写闸门适用面同步；形成 ISS111 关闭证据（T9/T10 已由 Cycle 000 交付并验证满足）。原并入的 T8 修复后 M19 全量门因 ISS112 阻塞按 M23 移交 Iteration 004 / T8。
- Verification boundary: T9 先行测试 RED→GREEN（既有 `ddl_layout_publication_test` 两用例不改断言 + 新增同源/闸门边界/备份/Serializable 用例）+ 3 批受影响回归（每批 8–12 目标、一次独立 `cargo test … -- --test-threads=1`、批间串行、stdin `/dev/null`；不取全量锁）；T10 README 中英文人工核对 + 模块边界同步清单核对。修复后 M19 分批全量门移交 Iteration 004 / T8（按执行时实际 N 计算批次并持仓库级排他锁完整重跑，当前 N=204 ⇒ 18 批；修复前 T8 主轮 B01–B18 与 B06/B12 复核结果不构成修复后全量通过）。
- Diagnostic boundary: `src/pipeline.rs` 的 `AutoCommitWriteGate`/`write_plan_kind`/`readonly_rejection`/主库叶与路由附加目标/显式事务叶/`WriteGatePolicy::Held`；`src/database.rs` 的 `write_gate`/`acquire_write_gate`/`acquire_write_gate_shared`/持有注册表与 `backup_to` 停写窗口；`src/storage/data/table_manager.rs` 的 `NarrowingState`/令牌/`wait_out_same_table_narrowing`；DDL 执行器与相关测试目标（`ddl_layout_publication_test`、`ddl_rewrite_consistency_test`、`default_concurrency_test`、`backup_test`、`serializable_isolation_test` 等）；`README.md`/`README.zh-CN.md`。
- Non-goals: 改写/弱化既有 DDL 并发产品合同测试断言；让 DDL 完全不取写闸门；改变显式事务内 DDL 语义（MS71）；把 `DROP TABLE`/`TRUNCATE`/CTAS/视图等无窄化检查 DDL 与在途窄化并发、`rename_table` FK 快照竞态或 detached spawn 取消窗口纳入本次修复；按表/分资源闸门或并行多写者（I103）；改 Serializable 判据或让 Serializable DDL 共享；改页格式/文件头/WAL/恢复/checkpoint/`backup_to` 产物或数据迁移；返工 T7/ISS110 或弱化其测试；新增依赖/身份证明机制/判定层/专用脚本/`evidence/`；编辑项目级产物（milestones、全局 tasks、模块条目、M/I/R、SNAPSHOT、Issue）——README 同步属 T10 本分支交付，项目级条目由后续收尾同步；ISS112 修复与修复后全量门移交 Iteration 004。

### Iteration 004: iss112-committed-tombstone-recovery

- Tasks: T11, T8
- Depends on: Iteration 000（accepted 默认 RR 合同）；Iteration 001（T4/T5/T6 已交付结果）；Iteration 002（T7 已交付并满足的 ISS110 缺水位修复）；Iteration 003（T9/T10 已交付的 ISS111 修复与 README 同步；T8 的修复后 M19 全量门因 ISS112 阻塞移交本 Iteration）
- Stable result: ISS112 修复——显式事务在事务内 checkpoint 后提交并崩溃（脏页丢失、WAL 已持久化提交记录）时，重开恢复后已提交的新版本与墓碑在默认 RR 快照读下完整存活（`recovery_committed_tombstone_test::commit_after_midtx_checkpoint_survives_crash` 不改断言转 GREEN）；未提交/已中止事务语义（未提交行不可见、中止删除不复活、索引重建一致）、已提交删除不复活、tx-id 水位与版本链编码、默认 RR 快照/40001 合同与页/WAL/文件格式兼容保持；精确引入提交经 `git bisect` 定位并记录；修复后持仓库级排他锁完整重跑 M19 分批全量全部批次 0 failed、覆盖对账 0，形成 ISS112 修复与 ISS110/ISS111/ISS112 关闭证据。
- Verification boundary: T11 先导 RED（既有失败用例 + 同根因形态新增用例；新增测试优先放既有文件保持 `tests/*.rs` N=204）→ 修复后 GREEN + 受影响恢复/事务/快照/水位回归（M19 分 5 批 B01–B05，每批 8–12 目标、一次独立 `cargo test … -- --test-threads=1`、批间串行、stdin `/dev/null`；不取全量锁）；T8 修复后持 `<git-common-dir>/full-test.lock` 完整重跑 M19 分批全量：执行时实际 `ls tests/*.rs | sort` 计算 N（当前 N=204；若实际 N 变化按规则重算），B=ceil(N/12)，当前 17 批 × 12 文件 + `--lib --bins` 单独一批 = 18 批，每批一次独立调用、`--test-threads=1`、批间串行，开始前取锁（占用时按 Runbook 等待至释放或用户取消，等待期间不启动测试）、持锁至末批结束、记录锁获取结果，全部批次退出码 0 且 failed 0、覆盖对账 missing/extra/duplicate 0。全量预算理由：修复触及崩溃恢复与版本链核心路径并影响全部数据面/恢复目标；修复前 B01–B18 与 B06/B12 复核结果（含已通过批次）不构成修复后全量通过，必须完整重跑 18 批而非补批。
- Diagnostic boundary: `src/wal/recovery.rs::full_recover_inner`（事务分类、`will_redo`/`redo_count`、`mark_uncommitted_aborted`、`rebuild_pk_indexes` 门控与提交标记对账/回填）；`src/wal/checkpoint.rs::checkpoint` 九步（未提交页刷盘、`BeginTxn` 标记、位点与截断）；`src/transaction/manager.rs::commit`/`commit_mark_versions`/`commit_by_id`；`src/transaction/version_chain.rs` 的 `VersionHeader` 提交/墓碑/哨兵编码；`src/transaction/snapshot.rs::is_visible` 与 `src/executor/data_scan.rs`（只读核对，不改可见性公式）；`src/database.rs::assemble` 的恢复/水位/`advance_past`；`src/storage/data/table_manager.rs::max_data_page_tx_id`；相关恢复/事务/快照/checkpoint 测试目标（`recovery_committed_tombstone_test`、`recovery_unfinished_transaction_test`、`recovery_wal_convergence_test`、`recovery_e2e_test`、`recovery_error_surface_test`、`recovery_replay_convergence_test`、`recovery_tail_persistence_test`、`recovery_test`、`checkpoint_test`、`checkpoint_skip_test`、`wal_recovery_large_test`、`mvcc_tombstone_visibility_test`、`default_isolation_test`、`legacy_compat_test`、`backup_test` 等）。
- Non-goals: 改写/弱化 `tests/recovery_committed_tombstone_test.rs` 或 `tests/recovery_unfinished_transaction_test.rs` 既有断言；跳过恢复阶段、放宽 `Snapshot::is_visible` 可见性规则或把默认 RR 降级回无快照；改页格式/文件头/WAL 记录格式/站点格式/`backup_to` 产物或数据迁移（若修复方向需要改变格式，先返回 Plan 重排）；改 DDL/写闸门/隔离级别/显式事务语义；改 `tests/*.rs` 数量（新增测试优先放入既有文件，保持 N=204）；新增依赖/身份证明机制/判定层/专用脚本/`evidence/`；编辑项目级产物（milestones、全局 tasks、模块条目、M/I/R、SNAPSHOT、Issue、README）；返工 T7/T9/T10 或弱化其测试；并行多写者/跨进程写/Lean change。

## 平衡审计

- Iteration 000 承载 T1–T3：T1（快照读路径）与 T2（同一快照下的过期写判据与毒化/闸门交接）共享 `Snapshot`/版本链/DML 读路径，拆开会让“读 begin 快照但写过旧值无判定”或“有 40001 但读仍无快照”成为不可独立验收的中间态；T3 与 T1/T2 同属 `TransactionManager` 事务终结账目（MS68 已建立“全部退出路径清理每事务账目”不变量），是对同一账目收尾规则的闭合，不是无关能力；三者共同形成“默认 RR 合同 + 事务账目闭合”的稳定结果，诊断范围同源。
- Iteration 001 承载 T4–T6：T4 是默认并发写正确性（ISS85）的独立故障域，必须在 Iteration 000 的闸门交接与快照语义稳定后按独占串行收口；T5 基准/基线残留与 T6 README/模块边界同步清单是交付闭合验证，依赖 T4 行为定稿（T6 原含的 M19 全量门因 ISS110 阻塞移交 Iteration 002，后因 ISS111 再移交 Iteration 003 / T8）。合并为一个 Iteration 是因为 T5/T6 不引入新成果、只为 T4 与全 change 交付提供可核对基准、文档与回归门槛；若拆成更小 Iteration 会形成只做基准或文档的局部步骤，不符合稳定结果。
- 首个 Iteration 不承载整个 change：T4–T6 明确留给 Iteration 001；两 Iteration 均有独立验证边界与诊断范围，且依赖顺序单向（001 依赖 000）。未按固定任务数/文件数/代码行切割。
- Iteration 002 承载 T7：T7 是 ISS110 及其同根因（打开期缺少可恢复 tx-id 水位）的修复，只读会话与无站点/无 WAL 的读写打开（备份副本、legacy 固定样本）共用打开期水位建立机制，修复可见性回归与 tx id 复用隐患；T7 已由 Cycle 000 交付并验证满足，本 Review 仅因原 Acceptance 含 T8 全量门而判 replan-required。原并入的 T8 全量门因 ISS111 阻塞移交 Iteration 003，不把无关 DDL 写闸门语义修复并入 ISS110 的 Iteration，也不改 T7 已交付范围。
- Iteration 003 承载 T9、T10：T9 修复 ISS111（恢复 RR/RC auto-commit DDL 共享写闸门、保持 DML/CALL 独占与显式事务/路由/备份/只读边界），T10 同步中英文 README 写闸门适用面与模块边界核对（依赖 T9 行为定稿）；两者同属 ISS111 故障域：产品合同回归由 T9 修复、文档闭合由 T10 同步。T9/T10 已由 Cycle 000 交付并验证满足；原并入的 T8 修复后 M19 全量门因 ISS112 产品回归阻塞，按 M23 就地追加新 Iteration 承载修复与全量门，不另建 change、不推回路线重排，也不把无关的恢复缺陷修复并入 ISS111 的 Iteration。
- Iteration 004 承载 T11、T8：T11 修复 ISS112（事务内 checkpoint 后提交的已提交版本/墓碑在崩溃恢复后存活，保留默认 RR 快照/40001 合同与未提交/中止语义，不改既有测试断言与可见性公式），T8 在修复后持锁完整重跑 M19 分批全量（依赖 T11 最终树）并形成 ISS110/ISS111/ISS112 关闭与全量验收证据。两者同属 ISS112 故障域：修复先于全量门，拆开会使修复无完整验收或全量门在未修复树上失效；T11 需要新的根因定位（`git bisect`）、新 Task Definition、design D10 与 Gate 2，按 M23 就地追加 Iteration 004。
- 任务归属：T1–T3 只属 Iteration 000，T4–T6 只属 Iteration 001，T7 只属 Iteration 002，T9/T10 只属 Iteration 003，T11/T8 只属 Iteration 004；Iteration 按依赖顺序编号（000 → 001 → 002 → 003 → 004，依赖只指向更早 Iteration）。
- 拆分信号：若 T2 的行级快照写冲突实现超出单阶段或需索引多版本/谓词集，按 MS69 Split signals 停下走 replan/拆出，不在本 Iteration 内扩成索引格式或 SSI；若 Iteration 001 的 T4 闸门改动与 T2 冲突面无法单 Cycle 收口，可把 T4 独立为后继 Iteration，保持验收边界不变；若 T7 的水位恢复需要改变页/文件头/WAL/恢复协议或可见性公式，停止并回报 Plan/用户，不在本 Iteration 内扩成格式或语义变更；若 T9 发现共享 guard 导致现有路径嵌套取闸门死锁、需改 DDL 执行器或显式事务 DDL 语义，停止并回报 Plan；若 M19 全量暴露 B05–B18 其它同源 DDL 并发断言回归，须先返回 Plan 扩 Task Definition/测试（不得以改断言替代，除非明确属 R7 旧默认语义残留且经批准，目前无已知项）；若 ISS111 修复需要按表闸门或改变备份产物，停止并回报 Plan 重排；若 ISS112 修复需要改变页格式/文件头/WAL 记录格式/站点格式、放宽 `Snapshot::is_visible` 可见性公式或改写既有恢复测试断言，停止并回报 Plan/用户，不在本 Iteration 内扩成格式或语义变更。
