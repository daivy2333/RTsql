# 显式事务 UPDATE→DELETE 回滚时按 HashSet 顺序重复还原索引条目导致偶发测试失败

- Status: closed
- Filed: 2026-12-20
- Source: change `2026-12-20-lean-formal-verification` 的 Iteration 018（`iterations/018-iss108-stats-integer-precision/000-initial.md`）Act Response 的完整 M19 分批回归 B06 批失败记录与 Plan Review「范围外实质缺陷 Issue 候选（B06）」静态根因定位；按 M23 goal 注入授权由 experience-recorder 登记。
- Environment: Linux x86_64（WSL2）；Rust 2021 edition / Cargo；change 分支 `changes/2026-12-20-lean-formal-verification`（工作树 `/home/daivy/projects/RTsql-changes/2026-12-20-lean-formal-verification`，登记时 HEAD `cf7ebb9`，Act 提交 `b553d6e`）；`src/transaction/`、`src/storage/btree/`、`src/executor/delete.rs`、`src/executor/update.rs`、`tests/explicit_tx_test.rs` 在 master `b9f460a` 与 change 分支一致（change 分支相对 master 的产品差异仅在 `src/executor/value.rs`、`src/executor/value_ref.rs`、`src/executor/join.rs`）。

## 缺陷描述

预期：显式事务内对同一行先 `UPDATE` 再 `DELETE` 后回滚，应只撤销本次语句产生的索引变更——更新前的存活版本 S 在 PK/唯一/二级索引中各有且仅有一个条目；回滚后主键点查与全表扫描各返回 1 行（`[[1,"a"]]`）。

实际：索引条目的还原顺序依赖 `HashSet` 迭代顺序，导致同一 PK/唯一/二级索引条目被重复还原：
- `src/transaction/manager.rs:63` 的 `tx_versions` 值为 `HashSet<RowId>`（`RwLock<HashMap<u64, HashMap<String, HashSet<RowId>>>>`）；`abort_cleanup_versions`（`:337-547`）合并事务登记版本与 `versions_created_by` 后按 `find_key_by_row_id` 分桶（`:370-381`）。同事务 UPDATE→DELETE 中，U（update 新版本，`src/executor/update.rs:758` 登记，索引先换指到 U）与 T（delete 墓碑，`src/executor/delete.rs:439` 登记，删除时清理 PK 条目与反向映射）均无反向映射，二者都落入 `tombstones` 桶。
- `:529-547` 按 `HashSet` 迭代顺序逐个调用 `restore_tombstone_index_entries`（`:630-694`）；该函数从 `next_version()` 回溯、跳过本事务创建的版本，命中首个非本事务且非删除的版本 S 后无条件 `insert` PK、唯一与二级索引条目（`src/storage/btree/node.rs:195-218` 允许重复 key；`src/storage/btree/index_manager.rs:455-489` 插入无去重）。
- 顺序 T→U：T 先还原一次 `(key, S)`，随后 U 再回溯到 S 并再插一次 → 重复索引条目 → `search_all` 返回两个 S → `IndexScanExecutor` 回表 push 两行（`src/executor/index_scan.rs:115-134`），点查实际返回 `[[1,"a"],[1,"a"]]`。
- 顺序 U→T：先对 U `mark_aborted`（`src/transaction/version_chain.rs:81-90`，`create_tx_id=0` + delete 哨兵），T 回溯首达 U 时因 `is_deleted()` 无 tuple、`create_tx_id != tx_id` 而循环 `break`，只插入一次 → 通过。
- 失败由进程级 `HashSet` 随机种子决定（Plan Review 推断约一半概率），与「B06 首跑与单用例复核失败、整批复核通过、关闭 `serde_json arbitrary_precision` 的对照构建同样复现」一致。
- 根因：Confirmed（Plan Review 独立核对源码的静态定位，与 Act Response 观察到的失败现象一致）。动态失败仅在完整回归 B06 批/单用例复核中出现，未单独做最小化动态复现；失败无持久化日志，记录见 Act Response 与 Plan Review。

可达性与可观察性：
- 既有测试可达：`tests/explicit_tx_test.rs` 的 `rollback_of_update_then_delete_restores_pre_update_version`（断言处 `tests/explicit_tx_test.rs:615-640`）通过真实库 API 显式事务 `UPDATE t SET name='b' WHERE id=1` → `DELETE FROM t WHERE id=1` → `rollback` → `SELECT * FROM t WHERE id=1` 触发，表现为偶发失败（首跑失败、单用例复核失败、整批复核通过）。
- 作为数据一致性问题的潜在影响面：同一根因同时作用于 `restore_tombstone_index_entries` 的 PK、唯一与二级索引三支插入；触发条件是同一显式事务先 UPDATE 后 DELETE 同一行再回滚，且回滚清理顺序取决于进程级 `HashSet` 随机种子。Plan Review 判定为既有范围外实质产品缺陷、非本次改动引入；与 ISS106（固定 sleep/墙钟/固定端口；`tests/explicit_tx_test.rs` 无 sleep/Instant/Duration/固定端口，`open_db` 每用例独立 TempDir）以及 ISS24/ISS83/ISS85/ISS107 均不重叠。

## 影响

已确认的实际影响：完整 M19 分批回归 B06 批的 `explicit_tx_test::rollback_of_update_then_delete_restores_pre_update_version` 偶发失败（首跑失败后单用例复核失败、整批复核通过；关闭 `serde_json arbitrary_precision` 的对照构建仍失败），使既有回归出现与本次改动无关的失败并需要额外复核。

推断（未在测试外动态复现）：回滚后索引中可能残留同一存活版本的重复条目（PK/唯一/二级索引同型）；若在生产路径命中，按索引点查/索引扫描可能返回重复行，唯一/二级索引查询结果与索引状态可能不一致。该潜在影响由静态根因推出；动态观察到的仅是测试中的点查重复行（全表扫描断言因点查断言先失败未执行）。

## 事件记录

- 2026-12-20，change `2026-12-20-lean-formal-verification` Iteration 018 的完整 M19 分批回归（持仓库级排他锁，18 批）中，B06 批首跑退出 101：`tests/explicit_tx_test.rs:615` `rollback_of_update_then_delete_restores_pre_update_version` 失败，点查实际 `[[1,"a"],[1,"a"]]`、期望 1 行；该批此前目标 117 passed / 1 failed，后续 6 目标未执行。
- 复核与隔离：按 M19 Runbook 单用例复核仍退出 101；关闭 `serde_json arbitrary_precision` 的对照构建同样退出 101（排除本 Cycle feature 影响，该路径不经过 CLI/stats）；整批复核 `B06_recheck` 退出 0、12 目标 195 passed / 0 failed（按 Runbook「复核通过按通过处理」计为通过）；剩余 6 目标复核 `B06b_remainder` 退出 0、77 passed / 0 failed。
- 触发与根因：触发为显式事务 UPDATE→DELETE 同一行后回滚；根因 Confirmed（见「缺陷描述」，Plan Review 独立源码核对）；概率性来自 `HashSet` 迭代顺序（Inferred：约一半概率）。检测：测试断言失败；恢复：测试使用每用例独立 TempDir，无需人工恢复；现场无持久化日志，记录于 Act Response 与 Plan Review。

## 处置

同类排查：Not yet（登记时，按 Recorder 职责未自行排查；由修复 Iteration 按根因模式检索全部出现点，逐个标记已复现/待确认/不适用）。

承载位置与关闭：按 M23（autopilot goal 驱动中途发现的实质缺陷就地承载），处置指针 `fixed → change 2026-12-20-lean-formal-verification`；由 `plan` 在该 change 的 Iteration Map 追加一轮新 Iteration 承载修复（不纳入已 accepted 的 Iteration 018，不提前创建 Iteration 019 目录）；修复完成后由 Recorder 关闭本 Issue，本 Issue 现保持 `open`（修复未实施）。

M20 承载落点协调：本缺陷位于事务/存储索引层（`src/transaction/manager.rs`、`src/storage/btree/`），按 M20 承载落点规则属「落在存储/索引层的由存储域后续 change 承载」；M20 的适用边界同时写明 autopilot goal 驱动下同一批实施产出的实质缺陷由 M23 就地承载。按任务要求两个指针均保留：`fixed → change 2026-12-20-lean-formal-verification`（M23 追加 Iteration）与 `scheduled → 存储域后续 change`（M20 落点规则），由 `plan` 在排期时裁定采用哪一个，登记方不自行排除。

修复方向（Plan Review 建议）：按根因覆盖所有索引类型与顺序依赖（B 桶仅对删除墓碑还原，或版本链去重 + 幂等插入 + 排序）；补确定性回归（回滚后 `search_all(key)` 恰 1 条、点查/全扫描各 1 行，覆盖两种清理顺序）。

2026-12-23 关闭（按用户指令；fixed → 提交 `4d57bf9`（Iteration 005 T11，M23 追加 Iteration 承载），随 MS70 合入 master 的合并提交 `41f4935`，里程碑 `.agents/docs/milestones/MS70-transaction-durability-cancellation.md` Status: completed/Exit criteria）。回滚/中止索引还原确定性：`abort_cleanup_versions` 对事务版本按 `(page_id, slot_id)` 排序去重后交 `cleanup_table_versions` 统一处理——解析去重还原目标（`resolve_restore_target`）、逐事务版本按 PK/唯一/二级精确清理（`delete_exact_rebalancing`/`delete_exact`）、幂等目标还原（`ensure_index_entry`，不可解码目标按原删除键回退）、最后统一 `mark_aborted`；移除依赖 `HashSet` 顺序的 `restore_tombstone_index_entries`。同根因出现点分类（已复现/待确认/不适用）见 `git show 41f4935^2^:.agents/changes/2026-12-21-ms70-transaction-durability-cancellation/iterations/005-iss109-rollback-index-restore/000-initial.md` Act Response「自检」。回归：`tests/explicit_tx_test.rs` 新增回滚索引确定性用例（含 `rollback_of_update_then_delete_restores_single_index_entries`，既有 `rollback_of_update_then_delete_restores_pre_update_version` 连续 12 次通过）、`tests/commit_failure_test.rs::commit_failure_local_cleanup_restores_single_update_delete_index_entries` 与 `src/transaction/manager.rs` 内联 `cleanup_table_versions_is_order_independent_for_update_delete_chain`（`[U,T]`/`[T,U]`/`[U,U,T]` 三序终态一致）。最终树验证：持仓库级排他锁完成 M19 分批全量 19 批 / 208 目标，逐批退出 0、0 failed，合计 3252 passed / 0 failed / 3 ignored，覆盖对账 missing/extra/duplicate 全 0（批次表见 `git show 41f4935^2^:.agents/changes/2026-12-21-ms70-transaction-durability-cancellation/iterations/006-diagnostics-wait-attribution/000-initial.md` Act Response「验证」节）。

## 证据

- `.agents/changes/2026-12-20-lean-formal-verification/iterations/018-iss108-stats-integer-precision/000-initial.md`（change 分支 `changes/2026-12-20-lean-formal-verification`，HEAD `cf7ebb9`，Act 提交 `b553d6e`；工作树 `/home/daivy/projects/RTsql-changes/2026-12-20-lean-formal-verification`）：
  - Act Response「验证命令与实际结果 › 完整 M19 分批全量回归 › B06 首跑失败与复核」：首跑失败、单用例复核失败、关闭 `serde_json arbitrary_precision` 对照仍失败、整批复核通过（无持久化日志）。
  - Plan Review「Findings › 范围外实质缺陷 Issue 候选（B06）」：现象、判定（既有范围外实质产品缺陷，非本次改动引入，与 ISS106/ISS24/ISS83/ISS85/ISS107 不重叠）、静态根因定位、影响面与处置建议。
- 代码位置（Plan Review 核对；`src/transaction/`、`src/storage/btree/`、`src/executor/delete.rs`、`src/executor/update.rs`、`tests/explicit_tx_test.rs` 在 master `b9f460a` 与 change 分支一致）：`src/transaction/manager.rs:63,337-547,370-381,529-547,630-694`；`src/transaction/version_chain.rs:81-90`；`src/executor/update.rs:758`；`src/executor/delete.rs:439`（Plan Review Evidence 另列 `:406-470`）；`src/storage/btree/node.rs:195-218`；`src/storage/btree/index_manager.rs:455-489`；`src/executor/index_scan.rs:115-134`；`tests/explicit_tx_test.rs:615-640`。
- 查重与编号：现有 `.agents/issues/` 与 git 历史最大编号 ISS108（本条目为 ISS109，不复用已删除编号）；与 ISS106（固定 sleep/墙钟/固定端口）及 ISS24/ISS83/ISS85/ISS107 不重叠（Plan Review 判定）。
