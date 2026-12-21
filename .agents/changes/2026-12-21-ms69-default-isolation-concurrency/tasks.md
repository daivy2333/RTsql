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
| T8 | 修复后 M19 分批全量重跑与收尾（承接 T6 全量门） | R7 | Iteration 002 |

执行依据（Task Definition）只写在当前 Iteration 的 Cycle；本文件只保留任务编号、标题、requirement 映射与 Iteration 规划。

## Iteration Plan

### Iteration 000: default-rr-contract

- Tasks: T1, T2, T3
- Depends on: None
- Stable result: 默认 RepeatableRead 的显式事务合同成立——begin 快照贯穿扫描/索引/DML 读路径，无脏读、无不可重复读、同事务不出现新旧两版（ISS87）；过期快照写已提交变化以 SQLSTATE `40001` 中止并毒化整笔、可整笔重试，互不相交写不被全局中止；显式事务写闸门在提交/中止可见性更新完成后交接；组提交成员 `commit_by_id` 清理 `tx_versions`（ISS86）；ReadCommitted 语句视图与 Serializable 保守判据保持。
- Verification boundary: 受影响回归集（默认档）——`--lib`、`--bins`、`default_isolation_test`、`mvcc_tombstone_visibility_test`、`tx_statement_test`、`serializable_isolation_test`、`single_writer_guard_test`、`isolation_level_test`、`explicit_tx_test`、`concurrent_test`、`statement_cancellation_test`、`group_tx_session_test`、`group_commit_protocol_test`、`cross_db_dml_test`、`full_table_dml_test`、`upsert_test`。按 M19 每批 8–12 目标、独立 `cargo test … -- --test-threads=1` 调用、批间串行；不取仓库级全量锁（非全量档）。全量收尾留 Iteration 002 / T8（原计划留 Iteration 001 T6，后因 ISS110 阻塞移交）。
- Diagnostic boundary: `src/transaction/manager.rs` 的 `TxRegistry`/`commit_by_id`/poison 与快照访问；`src/transaction/group.rs` 的成员提交/中止；`src/database.rs` 的 `statement_snapshot`、`commit_dispatch`/`commit_with_participants`/`rollback`/`reclaim_implicit_tx` 闸门释放；`src/pipeline.rs` 的毒化检查、DML 快照穿线与错误映射；`src/executor/{data_scan,update,delete,upsert,insert}.rs` 的可见性与行解析；受影响测试目标。
- Non-goals: T4 的 auto-commit 独占闸门与 ISS85 并发写数据损坏修复（Iteration 001）；T5 基准；T6 文档与全量回归；并行多写者/跨进程多写；DDL 回滚/DDL 冲突判据；索引条目多版本化或删除/改键旧快照行重建；server 协议；Lean change；文件/WAL/格式变更。

### Iteration 001: concurrent-write-and-delivery

- Tasks: T4, T5, T6
- Depends on: Iteration 000
- Stable result: 默认 RR（与 RC）auto-commit 写语句独占串行，并发同行自增与同主键插入结果串行等价、无丢失更新/重复可见行/`Key not found`（ISS85）；并发写/冲突率基准更新并可运行；锁定旧默认语义的基线在受控范围内收口；中英文 README 与实际合同一致；模块边界同步清单交付后续收尾。原 T6 的 M19 分批全量收尾门因只读会话回归阻塞，按 M23 移交新 Iteration 002 / T8 在修复后重跑（修复前 B01 失败不构成全量通过）。
- Verification boundary: 受影响目标（`default_concurrency_test` 等新增/改写目标、`--lib`、`--bins`、`serializable_isolation_test`、`single_writer_guard_test`、`isolation_level_test`、`statement_cancellation_test`、`group_*`、`cross_db_dml_test` 等）；基准 `cargo bench --bench concurrent_bench -- --test` 冒烟；README 中英文人工逐条核对；模块边界同步清单。M19 分批全量门移交 Iteration 002 / T8（修复后持 `<git-common-dir>/full-test.lock` 完整重跑）。
- Diagnostic boundary: `src/pipeline.rs` 的 `AutoCommitWriteGate`/附加目标闸门与提交路径；`src/database.rs` 的写闸门获取与终结释放；`benches/concurrent_bench.rs`；`README.md`/`README.zh-CN.md`；全量批次失败目标与旧语义测试残留移交 T8。
- Non-goals: 新增隔离级别或语句级入口；并行多写者/跨进程多写；DDL 回滚/server/协议/性能套件（MS75+/MS78）；索引多版本化；Lean change；ISS110 缺水位修复与全量重跑（Iteration 002）。

### Iteration 002: iss110-missing-watermark

- Tasks: T7, T8
- Depends on: Iteration 000（accepted 默认 RR 合同）；Iteration 001（T4/T5 的独占 auto-commit 写闸门/基准与 T6 的中英文 README/模块边界同步清单已由 Cycle 000 交付，T6 剩余的 M19 全量门移交 T8；本 Iteration 不返工 T4/T5/T6 已交付结果）
- Stable result: 打开期 tx-id 水位在只读与缺水位读写打开上正确建立：只读会话（auto-commit 查询、显式事务 begin 快照、`RowCursor`、`ANALYZE TABLE`、CLI `--readonly`、只读 ATTACH、`rtsql backup` 副本验证）看到全部存量已提交行并保持零写入；无站点/无 WAL 的备份副本 `.db` 与 legacy 固定样本在只读/读写打开下可见存量行且新事务 id 严格大于可观察历史 id、不复用旧 id；删除墓碑不复活；默认 RR 的 `Snapshot::is_visible` 可见性规则、`statement_snapshot`/`statement_view` 映射与 RC/Serializable/40001/毒化/写闸门合同保持；修复后 M19 分批全量持仓库级排他锁完整重跑全部批次 0 failed（含修复前未执行的 B02–B18）。
- Verification boundary: T7 定向 RED/GREEN 与受影响回归（M19 分 3 批，每批 8–12 目标、一次独立 `cargo test … -- --test-threads=1`、批间串行、stdin `/dev/null`；不取全量锁）；收尾全量 T8：按执行时实际 `ls tests/*.rs | sort` 计算 N（当前 N=204 ⇒ B=ceil(204/12)=17，17 批 × 12 文件 + `--lib --bins` 单独一批 = 18 批），每批独立调用、批间串行，开始前获取 `<git-common-dir>/full-test.lock`（`/home/daivy/projects/RTsql/.git/full-test.lock`）并持至末批结束、记录锁获取结果（直接/等待），全部批次退出码 0 且 failed 0、覆盖对账 missing/extra/duplicate 0。全量预算理由：修复触及打开/水位与生命周期/存储读路径并到达里程碑交付门槛，且修复前 B01 失败必须完整重跑而非补批。
- Diagnostic boundary: `src/database.rs::assemble` 的只读/读写水位解析、站点水位读取、页扫描兜底与 `advance_past`；`src/storage/data/table_manager.rs` 的活基表数据页版本头扫描 helper；`src/transaction/version_chain.rs` 的哨兵/水位取值 helper；`src/transaction/manager.rs`/`tx_id.rs` allocator；`src/cli/lifecycle.rs` 备份验证；相关测试目标（`readonly_session_test`、`backup_cli_test`、`backup_test`、`table_statistics_test`、`legacy_compat_test`、`diagnostics_wait_test`、`encryption_test` 等）与 M19 批次失败目标。
- Non-goals: 修改 `Snapshot::is_visible` 可见性规则、`statement_snapshot`/`statement_view` 映射或引入只读专用冻结快照；把读写会话默认 RR 降级回无快照；改页格式/文件头/WAL 记录/恢复协议/checkpoint 行为/`backup_to` 单 `.db` 产物形态或数据迁移；新增依赖/身份证明机制/判定层/专用脚本/Evidence；编辑项目级文档（milestones、全局 tasks、模块条目、M/I/R、SNAPSHOT、Issue、README）；返工 T4/T5 行为或弱化/改写既有产品合同测试；并行多写者/跨进程写/DDL/性能套件/Lean change。

## 平衡审计

- Iteration 000 承载 T1–T3：T1（快照读路径）与 T2（同一快照下的过期写判据与毒化/闸门交接）共享 `Snapshot`/版本链/DML 读路径，拆开会让“读 begin 快照但写过旧值无判定”或“有 40001 但读仍无快照”成为不可独立验收的中间态；T3 与 T1/T2 同属 `TransactionManager` 事务终结账目（MS68 已建立“全部退出路径清理每事务账目”不变量），是对同一账目收尾规则的闭合，不是无关能力；三者共同形成“默认 RR 合同 + 事务账目闭合”的稳定结果，诊断范围同源。
- Iteration 001 承载 T4–T6：T4 是默认并发写正确性（ISS85）的独立故障域，必须在 Iteration 000 的闸门交接与快照语义稳定后按独占串行收口；T5 基准/基线残留与 T6 README/模块边界同步清单是交付闭合验证，依赖 T4 行为定稿（T6 原含的 M19 全量门因 ISS110 阻塞移交 Iteration 002 / T8）。合并为一个 Iteration 是因为 T5/T6 不引入新成果、只为 T4 与全 change 交付提供可核对基准、文档与回归门槛；若拆成更小 Iteration 会形成只做基准或文档的局部步骤，不符合稳定结果。
- 首个 Iteration 不承载整个 change：T4–T6 明确留给 Iteration 001；两 Iteration 均有独立验证边界与诊断范围，且依赖顺序单向（001 依赖 000）。未按固定任务数/文件数/代码行切割。
- Iteration 002 承载 T7–T8：T7 是 ISS110 及其同根因（打开期缺少可恢复 tx-id 水位）的修复，只读会话与无站点/无 WAL 的读写打开（备份副本、legacy 固定样本）共用打开期水位建立机制，修复可见性回归与 tx id 复用隐患；T8 承接 T6 被阻塞的 M19 分批全量门，在修复后持锁完整重跑。二者形成一个稳定结果（缺水位缺陷闭合 + 全量验收），不并入 Iteration 001（其 Excluded scope 与 T5/T6 Forbidden 禁止修改已 accepted 的 Iteration 000 行为，且 T7 需要新 Task Definition/Gate 2），也不拆开（缺陷修复必须由修复后完整全量门闭合，符合 M23/ISS110 承载要求）；按 M23 就地追加 Iteration，不另建 change、不推回路线重排。
- 任务归属：T1–T3 只属 Iteration 000，T4–T6 只属 Iteration 001，T7–T8 只属 Iteration 002；Iteration 按依赖顺序编号（000 → 001 → 002，依赖只指向更早 Iteration）。
- 拆分信号：若 T2 的行级快照写冲突实现超出单阶段或需索引多版本/谓词集，按 MS69 Split signals 停下走 replan/拆出，不在本 Iteration 内扩成索引格式或 SSI；若 Iteration 001 的 T4 闸门改动与 T2 冲突面无法单 Cycle 收口，可把 T4 独立为后继 Iteration，保持验收边界不变；若 T7 的水位恢复需要改变页/文件头/WAL/恢复协议或可见性公式，停止并回报 Plan/用户，不在本 Iteration 内扩成格式或语义变更。
