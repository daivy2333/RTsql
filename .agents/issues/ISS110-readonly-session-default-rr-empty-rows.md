# 只读会话默认 RepeatableRead 语句视图返回空行集（存量行全部不可见）

- Status: closed
- Filed: 2026-12-21
- Source: MS69 change worktree `/home/daivy/projects/RTsql-changes/2026-12-21-ms69-default-isolation-concurrency` 的 `.agents/changes/2026-12-21-ms69-default-isolation-concurrency/iterations/001-concurrent-write-and-delivery/000-initial.md`「Act Response」（Status: blocked，提交 `97d45ad`）「阻塞交接」「验证」「Experience Candidates」；由用户 goal 2026-12-21「以agent派发的形式继续规划处理，要求遵守各种规范，处理中途发现的iss」按 M20/M23 派发 `experience-recorder` 登记。
- Environment: Linux x86_64（WSL2），cargo/rustc 1.99.1。证据现场为 MS69 change worktree `/home/daivy/projects/RTsql-changes/2026-12-21-ms69-default-isolation-concurrency`（分支 `changes/2026-12-21-ms69-default-isolation-concurrency`，基点 master `9a4bcdd`，提交 `97d45ad`）。主仓库 master `9a4bcdd` 不含 MS69 改动，本缺陷仅存在于未合并的 MS69 分支；只读打开形态包括 `Database::open_readonly*`、CLI `--readonly`、只读 ATTACH 与 `rtsql backup` 副本验证。

## 缺陷描述

预期：以只读模式打开的库（`OpenMode::ReadOnly`，隔离级别固定为 `RepeatableRead`）在默认隔离级别下查询存量已提交行应返回完整行集（全表扫描、索引点查/范围、聚合、视图、显式事务 SELECT、附加只读库查询均同）；备份/复制的行数校验应与源库一致，`rtsql backup` 的副本验证应通过。

实际（Confirmed）：只读会话的默认 RR 查询返回空行集，存量行全部不可见；备份副本的逐表 `SELECT COUNT(*)` 返回 0，导致行数校验失败。

位置与根因（源码坐标，Confirmed）：
- `src/database.rs::open_internal`（`:686`）委托 `assemble`（`:769`）构造会话；只有 `OpenMode::ReadWrite` 分支（`:826`、`:856-904`）执行恢复并在 `:902` 调用 `transaction_manager.advance_past(std::cmp::max(wal_observed_max, site_watermark))`。`OpenMode::ReadOnly`（`:700` 选择文件存储，经 `:749`/`:758` 或 `:627` 进入同一 `assemble`）跳过 WAL/恢复/allocator 推进（`:856` 分支不进入），因此 `transaction_manager.current_tx_id()`（`src/transaction/manager.rs:386`）恒为 0。
- MS69 Iteration 000 T1（提交 `966a071`，分支 `changes/2026-12-21-ms69-default-isolation-concurrency`）修改 `Database::statement_snapshot`（`src/database.rs:1029-1037`）：`RepeatableRead | Serializable` 在 `reader_tx_id == None`（auto-commit 语句）时返回 `Some(self.statement_view(None).await)`；`statement_view`（`src/database.rs:1041-1048`）把 `self.transaction_manager.current_tx_id()` 作为 `high_water` 传入 `Snapshot::statement_view`。只读会话下该值为 0，于是默认 RR auto-commit 语句视图为 `high_water == 0`。
- `Snapshot::is_visible`（`src/transaction/snapshot.rs:78-95`）规则 2 在 `:86` 判断 `if create_tx_id > self.high_water { return false; }`；库中存量行版本的 `create_tx_id` 均 ≥ 1，全部被过滤。页级/缓冲区快速路径同样消费该 `high_water`（`src/storage/buffer_pool.rs:459-470,627-670`、`src/storage/page_visibility.rs:18`）。
- 同一缺失 `advance_past` 还使只读会话内显式事务的 begin 快照水位偏低（静态推导，见处置）：`TransactionManager::begin`（`src/transaction/manager.rs:110-125`）从 allocator 分配 tx id（只读会话从 1 起），`Snapshot::new(tx_id, active)` 以该 id 为 `high_water`，存量版本 `create_tx_id` 大于该值时同样被过滤。

引入来源：MS69 change `2026-12-21-ms69-default-isolation-concurrency` 的 Iteration 000 / T1（提交 `966a071`，分支 `changes/2026-12-21-ms69-default-isolation-concurrency`）。该 change 尚未合并进 master；master `9a4bcdd` 的 `statement_snapshot` 对 `RepeatableRead` 返回 `None`（无快照扫描路径，`git show 9a4bcdd:src/database.rs` `:1030-1031`），因此本回归由 T1 引入，不是既有 master 行为。

## 影响

- 所有以 `OpenMode::ReadOnly` 打开的库（lib `Database::open_readonly*`、CLI `--readonly`、只读会话的只读 ATTACH、`rtsql backup` 副本验证）在默认 RR 查询下静默返回空行集或漏行（非报错），调用方与用户无法从结果本身察觉；依赖只读查询的行数/内容导出、校验、诊断均失真。
- `rtsql backup` 的副本验证（`verify_backup_copy` → `copy_row_count`）`SELECT COUNT(*)` 返回 0，行数比对报 `backup verification failed: table ... row count mismatch: backup 3/4, copy 0`，导致本应成功的备份命令退出 1；副本字节本身完整，属校验失真而非数据损坏。
- 阻断 MS69 的全量验收门：M19 分批全量在 B01 失败后停止，B02–B18 未运行，无法声明全部批次 0 failed。
- 只读会话写路径本就被 `readonly_rejection`（SQLSTATE 25006）拒绝且不写任何文件，无数据损坏或迁移影响；`ANALYZE TABLE` 在只读会话可达且走 `statement_snapshot(None)`，同样受影响（见处置）。

## 事件记录

- 2026-12-21 MS69 Iteration 001 T6 M19 分批全量 B01 首跑（持有 `<git-common-dir>/full-test.lock`）：退出 101；`backup_cli_test` 3 passed / 3 failed（`backup_dest_exists_exits_1_and_rerun_is_refused`、`backup_encrypted_source_and_wrong_key_matrix`、`backup_verifies_integrity_and_row_counts`，均报 `backup verification failed: table ... row count mismatch: backup 3/4, copy 0`）；已执行部分合计 126 passed / 3 failed / 0 ignored。单用例复核 `backup_cli_test backup_verifies_integrity_and_row_counts` → 0 passed / 1 failed；B01 整批复核（重新直接获得锁）→ 仍 126 passed / 3 failed / 0 ignored；失败后锁随 shell 退出释放，B02–B18 未启动。
- 2026-12-21 定向根因证据：`cargo test --test readonly_session_test -- --test-threads=1` → 7 passed / 8 failed / 0 ignored；失败用例 `r1_two_readonly_sessions_open_and_query`（期望 `[[1,10]]` 实得 `[]`）、`r1_encrypted_database_readonly`、`r2_checkpoint_clean_database_opens_readonly`、`r2_readonly_available_after_read_write_recovery`、`r4_readonly_session_rejects_every_write_plan_shape`、`r4_readonly_statements_are_not_restricted`、`r5_readonly_session_attaches_readonly`、`cli_readonly_open_modes`。
- 触发与根因：Confirmed（源码坐标与失败断言相互印证；非偶发，单用例与整批复核均失败）。检测：M19 分批全量 B01。恢复：只读查询/校验读取不写文件，无需数据恢复；停止当前全量并登记 Issue，待 `plan` 追加修复 Iteration 后重跑 `readonly_session_test`、`backup_cli_test` 与完整 M19 批次表。

## 处置

同类排查（根因模式：`OpenMode::ReadOnly` 下 allocator 未推进导致 `current_tx_id() == 0`，任何依赖 `statement_view`/`Snapshot::high_water` 的读路径都会过滤全部存量行；以及其它以只读模式打开库的入口）：

- `src/database.rs` `open_readonly` / `open_readonly_with_key` / `open_readonly_with_lock_wait`（`:608`、`:614`、`:621`，固定 `RepeatableRead`，经 `:627` 进入 `open_internal` → `assemble`）——**已复现**（`readonly_session_test` 8 用例失败，含行集、索引/视图、只读拒绝后读取复查；`r1_two_readonly_sessions_open_and_query` 期望 `[[1,10]]` 实得 `[]`）。
- `src/database.rs` `open_readonly_with_derived_key`（`:741-759`，crypto 派生只读臂，经同一 `assemble(OpenMode::ReadOnly, RepeatableRead)`）——**待确认**（静态同源；与上项共享 ReadOnly 分支，未单独动态复现）。
- CLI `--readonly` 主命令与只读 ATTACH：`src/cli/mod.rs:768` 经 `execute_command_inner_mode` → `open_main_or_attach`（`:919-936`；crypto 经 `src/cli/key_cache.rs:229,244`）→ `Database::open_readonly_with_lock_wait`；`attach_database`（`src/cli/mod.rs:1181-1210`）在 `ctx.db.is_readonly()` 时以只读打开附加库——**已复现**（`cli_readonly_open_modes` 与 `r5_readonly_session_attaches_readonly` 失败；跨库 `SELECT id FROM b.t2` 无期望值）。
- 备份副本验证：`src/cli/lifecycle.rs:460` 以 `readonly=true` 打开副本进入 `verify_backup_copy`（`:478`）→ `copy_row_count`（`:548-560`）执行 `SELECT COUNT(*)`——**已复现**（`backup_cli_test` 3 用例 `row count mismatch: backup 3/4, copy 0`）。`Database::backup_to` 源库取样（`src/database.rs:1807` `sample_table_rows` / `:1820` `table_row_count`）运行于读写打开会话（`advance_past` 已执行）——**不适用**（摘要为 3/4 而非 0）。`tests/backup_test.rs` 中 `Database::open_readonly` 后 `count_rows` 断言行数的用例（`:106`、`:170`、`:338`）——**待确认**（同一只读路径；B01 在 `backup_cli_test` 失败后中止，未执行到 `backup_test`）。
- `rtsql check`：`src/cli/lifecycle.rs:327` 以 `readonly=true` 打开，但仅执行 `check_integrity`（`src/storage/integrity.rs:87`，物理页扫描 + catalog `scan_tables`）并输出报告，不经 `statement_snapshot`/行可见性查询——**不适用**。
- `rtsql dump` / `schema` / `stats` / `sample` / `profile` / `restore` / `import`：`src/cli/lifecycle.rs` 走 `execute_command_inner` 默认读写打开（`advance_past` 执行），且 `--readonly` 与生命周期子命令在 `src/cli/mod.rs:428-435` 直接 Usage 拒绝——**不适用**。
- lib 查询主路径：`src/pipeline.rs:1053-1060`（`execute_stage` 查询 fallback，`statement_snapshot(None)`）——**已复现**（`readonly_session_test` 的 SELECT/视图/索引断言均经此路径）。`RowCursor` 打开路径 `src/pipeline.rs:2542`（`statement_snapshot(tx_id)`，auto-commit 传 `None`）——**待确认**（静态同源：auto-commit 语句视图 `high_water == 0`；未见只读游标行集单独动态断言）。
- 附加库扫描：`participant_scan_snapshot`（`src/pipeline.rs:3180-3196`）对未登记参与事务的 auto-commit 读/只读附加表取 `entry.db.statement_snapshot(None)`；附加库为只读打开时同源——**已复现**（`r5_readonly_session_attaches_readonly`）。附加库为读写打开时 `advance_past` 已执行——**不适用**。
- 显式事务读路径：`execute_stage_in_tx_routed_gated` 的 in-tx 语句快照（`src/pipeline.rs:1987-2002`，`statement_snapshot(Some(tx_id))`；游标路径 `:2542` 同）经 `tx_snapshot` → `Snapshot::new(tx_id, active)`；只读会话 allocator 从 0 起，首个 `begin` 分配 1，而存量版本 `create_tx_id` 通常 > 1，静态推导同样漏行（同一缺失 `advance_past` 根因，非独立缺陷）——**待确认**（`r4_readonly_statements_are_not_restricted` 的 `execute_in_tx SELECT` 仅断言 `Ok` 不断言行集；未单独复现）。写形状（`CALL`、`INSERT...SELECT`、CTAS、DML）在只读会话入口由 `readonly_rejection`（`src/pipeline.rs:1099-1112`，SQLSTATE 25006）先拒绝，不进入快照读——**不适用**。
- `ANALYZE TABLE`：`scan_analyze_rows`（`src/pipeline.rs:4415-4435`）调用 `statement_snapshot(None)`，且 `Analyze` 不在 `write_plan_kind`（`src/pipeline.rs:1114-1148`）的只读拒绝清单内，只读会话可达——**待确认**（静态同源；`tests/table_statistics_test.rs:174-176` 期望只读 `ANALYZE TABLE` 行数正确，因 B02–B18 未运行尚未观测失败）。
- 页级/缓冲区可见性快速路径：`src/storage/buffer_pool.rs:459-470,627-670` 与 `src/storage/page_visibility.rs:18` 的 `all_invisible_for(high_water)`——**不适用**（同一 `Snapshot` 的下游消费者，非独立出现点，随主根因修复覆盖）。
- `OpenMode::Memory`（`Database::open_in_memory`，`src/database.rs:645-656`；`assemble` 同样不执行 `advance_past`，allocator 初始 0）——**不适用**（内存库从空存储起步，无 `create_tx_id >= 1` 的存量版本；写入分配 tx id 后 `high_water` 随之增大，`analyze_memory_database_counts_visible_rows` 既有行为）。
- 其它测试中的只读打开查询：`tests/composite_index_runtime_test.rs:238`（查询/EXPLAIN 断言行集）、`tests/diagnostics_wait_test.rs:187`（`SELECT id ...` 期望 1 行）、`tests/encryption_test.rs:392`（只读扫描期望行）、`tests/free_page_lifecycle_test.rs:675`（只读读回行）、`tests/overflow_page_test.rs:879`（只读超页行）、`tests/string_index_runtime_test.rs:601`（只读索引查询行）——**待确认**（静态同源；B02–B18 未执行，未观测）。不依赖存量行可见性的只读打开用例：`tests/caller_operation_test.rs:501`（只读 CALL 拒绝 25006）、`tests/cross_db_dml_test.rs:1017`（只读路由写拒绝 25006）、`tests/library_dump_restore_test.rs:650`（restore 写拒绝）、`tests/result_consumption_test.rs:147`（流式写拒绝与缺表错）、`tests/string_index_sql_test.rs:717`（建索引拒绝 25006）、`tests/encryption_test.rs:355`（错钥拒绝）、`tests/busy_timeout_test.rs` 与 `tests/database_file_lock_test.rs`（FileStorage 锁面）——**不适用**（写形状入口先拒绝或不读行）。

承载与状态：
- 由 MS69 change `2026-12-21-ms69-default-isolation-concurrency` 承载修复：由 `plan` 在该 change 的 Iteration Map 追加新 Iteration 修复（不另建 change、不推回路线重排，符合项目模型 M23）；修复需同时覆盖只读打开的事务水位/allocator 推进及由此产生的 auto-commit 语句视图与显式事务 begin 快照可见性，具体方案由该 Iteration 的设计决定。
- Issue 仅登记（`Status: open`），本单元未修改产品代码、测试或 change 产物；修复后需重跑 `readonly_session_test`、`backup_cli_test` 及 M19 分批全量（含 B02–B18 未执行批次）并复核本 Issue。

2026-12-21 关闭：已修复 → change `2026-12-21-ms69-default-isolation-concurrency`，合并提交 `1bcb203`。

- 修复提交与改动面：`1979fbe`（Iteration 002 T7/D8）修改 `src/database.rs::assemble`：只读分支（master `:831-846`）读取站点 `tx_watermark`，`observed == 0` 时回退 `TableManager::max_data_page_tx_id()` 后 `advance_past`；读写分支（`:923-932`）在 `max(wal_observed_max, site_watermark) == 0` 时同样回退页扫描后 `advance_past`；新增 `src/storage/data/table_manager.rs::max_data_page_tx_id`（`:4031`，只读扫描活基表数据页链、环保护/坏槽跳过）与 `src/transaction/version_chain.rs::watermark_candidate`/`watermark_tx_id`（`:11`/`:122`，纳入 create/有效 commit、排除 `DELETED_TX_ID`/`UNSET_TX_ID` 哨兵），并覆盖 crypto 派生只读打开（`src/storage/file_storage.rs`）。
- 复现/回归用例与结果：既有失败目标 `tests/readonly_session_test.rs` 7 passed / 8 failed、`tests/backup_cli_test.rs` 3 passed / 3 failed（`row count mismatch: backup 3/4, copy 0`）、`tests/backup_test.rs::backup_after_crash_tail_matches_reopened_truth`、`tests/table_statistics_test.rs::analyze_readonly_does_not_create_or_grow_files`、`tests/legacy_compat_test.rs::legacy_db_opens_queries_and_writes` 各 0/1；新增先行用例 `readonly_session_test` 5 个（`r4_readonly_explicit_tx_and_cursor_read_committed_rows` `:906`、`r1_readonly_missing_site_copy_sees_rows_without_writes` `:992`、`r3_readonly_sentinel_site_falls_back_to_pages` `:1084`、`r4_readonly_tombstone_not_resurrected_without_site` `:1127`、`missing_wal_uses_site_watermark_ro_and_rw` `:1228`）+ `tests/backup_test.rs::backup_copy_reopens_read_write_with_watermark`（`:382`）+ `tests/legacy_compat_test.rs::legacy_open_advances_watermark_without_site`（`:1419`）+ 库内单测（`VersionHeader::watermark_tx_id`、`TableManager::max_data_page_tx_id` 扫描/环保护、crypto 只读）修复前 RED → 修复后 GREEN；`readonly_session_test` 20/0/0、`backup_cli_test` 6/0/0、`backup_test` 6/0/0（T7 时；T9 新增 1 用例后 master 为 7 用例，T8 B01 151/0/0）、`legacy_compat_test` 17/0/0、`--lib watermark` 6/0/0。
- 相关验证记录：T7 三批受影响回归 T7-B01 697/0/1、T7-B02 255/0/2、T7-B03 129/0/0；最终树 T8 M19 18 批全量 3186 passed / 0 failed / 3 ignored、覆盖对账 0/0/0；相关批次 B01（`backup_cli_test`/`backup_test`）151/0/0、B12（`readonly_session_test`）116/0/0、B16（`table_statistics_test`/`version_chain_test`）168/0/0、B09（`legacy_compat_test`）83/0/0、B06（`encryption_test`）195/0/0、B03（`cli_test`）321/0/2、B18（`--lib --bins`）631/0/1。

## 证据

- 合入后关闭证据（master `1bcb203`，代码/测试/README/benches 树与 Review accepted 的 `79db1c8` 无差异）：`src/database.rs:828-847,915-932`；`src/storage/data/table_manager.rs:4031`；`src/transaction/version_chain.rs:11,122`；`tests/readonly_session_test.rs:906,992,1084,1127,1228`；`tests/backup_test.rs:382`；`tests/legacy_compat_test.rs:1419`；change 产物：`git show 1bcb203^2^:.agents/changes/2026-12-21-ms69-default-isolation-concurrency/iterations/002-iss110-missing-watermark/000-initial.md`「Act Response」「Plan Review」与 `iterations/004-iss112-committed-tombstone-recovery/000-initial.md`「验证」「Plan Review」（`1322cb0` 判 accepted）。

- Act Response：`/home/daivy/projects/RTsql-changes/2026-12-21-ms69-default-isolation-concurrency/.agents/changes/2026-12-21-ms69-default-isolation-concurrency/iterations/001-concurrent-write-and-delivery/000-initial.md`「Act Response」的「阻塞交接」「验证」「Experience Candidates」（Status: blocked；提交 `97d45ad`）。记录的命令与结果：M19 B01 首跑 `backup_cli_test` 3 passed / 3 failed（`row count mismatch: backup 3/4, copy 0`）、已执行部分 126 passed / 3 failed / 0 ignored、退出 101；单用例复核 0 passed / 1 failed；B01 整批复核 126 passed / 3 failed / 0 ignored；`readonly_session_test` 7 passed / 8 failed；锁随失败退出释放，B02–B18 未运行。
- 失败测试现场：`tests/readonly_session_test.rs`（失败用例 `:97`、`:195`、`:236`、`:286`、`:391`、`:457`、`:510`、`:581`）、`tests/backup_cli_test.rs`（`:165`、`:217`、`:331`）。
- 源码坐标（MS69 change worktree，提交 `97d45ad`）：`src/database.rs:608,614,621,627,686,741-759,769,856-904,1029-1048`；`src/transaction/snapshot.rs:47-54,78-95`；`src/transaction/manager.rs:110-125,386,395-397`；`src/pipeline.rs:1059,2542,1099-1148,3180-3196,4415-4435`；`src/cli/mod.rs:428-435,768,919-936,1181-1210`；`src/cli/key_cache.rs:229,244`；`src/cli/lifecycle.rs:327,460,478,548-560`；`src/storage/integrity.rs:87`；`src/storage/buffer_pool.rs:459-470,627-670`；`src/storage/page_visibility.rs:18`。
- 引入提交与 master 基线：MS69 change 分支 `changes/2026-12-21-ms69-default-isolation-concurrency` 的 `966a071`（Iteration 000 T1）修改 `statement_snapshot` 默认 RR 映射；主仓库 master `9a4bcdd` 的 `src/database.rs:1029-1036` 仍为 `RepeatableRead => None`（`git show 9a4bcdd:src/database.rs`），change 未合并。
- 查重：现有 Issue 无只读会话默认 RR 空行集条目；登记时 `.agents/issues/` 最大编号 ISS109，本条为 ISS110。
- 未确认项：`open_readonly_with_derived_key` 独立动态复现；只读游标（`RowCursor`）行集；只读会话显式事务 `begin` 快照行集；只读 `ANALYZE TABLE` 动态失败；`tests/backup_test.rs` 与其它只读查询测试的完整执行结果（B02–B18 未运行）。
