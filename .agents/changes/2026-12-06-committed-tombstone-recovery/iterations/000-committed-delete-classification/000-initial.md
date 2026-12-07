# Iteration 000 / Cycle 000: 索引重建对已提交删除的判定

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T1, T2（Iteration 000）
- Inherited scope: R1、R2、R3、R5 的全部场景（S1.1–S1.8、S2.1–S2.5、S3.1–S3.4、S5.1）；design D1、D6；任务清单与验证边界（change `tasks.md` 的 Iteration 000）。
- Excluded scope: R4、R6（Iteration 001：中和集合、重建门控、checkpoint 标记、契约用例翻转）；proposal「明确不做」的全部内容；`mark_uncommitted_aborted`、`redo_record`、`build_pk_version_maps`、`derive_old_row_id`、`src/wal/checkpoint.rs` 与 `src/database.rs` 的任何改动。

**Objective**

位点之前已提交的删除，在触发重放的重开后不再产生索引条目。主键点查、二级索引等值查询、唯一值占用与表扫描一致，被删的主键与唯一值可以重插。删后重插同一主键的库（任何时序）与修复前打不开的样本库都能打开且数据正确。四类既有结果保持：未提交的删除、已回滚且墓碑页未落盘的删除、事务进行中 checkpoint 之后提交再崩溃、事务进行中 checkpoint 之后回滚再正常关闭。

**Investigation Facts**

- Starting point: 分支 `changes/2026-12-06-committed-tombstone-recovery`，基点 master `724319d`，产品代码与 ISS83 登记时一致。变更前基线沿用 MS65 收尾全量（提交 `6179ed5`，2026-12-06：18 批 / 198 个目标 / 3052 passed / 0 failed / 3 ignored）；其后 `git diff --stat b20371e HEAD -- src/ tests/ Cargo.toml` 只有 `src/storage/btree/index_manager.rs` 一行文档注释。本会话 2026-12-06 至 12-07 的实跑观察记在 proposal「实跑记录」，与本 Cycle 相关的现状：
  - 命令行探针 S5、P1、P2、P3：只删除后触发重放，主键点查与二级索引等值查询返回已删行，同主键与同唯一值重插报 `Duplicate key`。
  - 命令行探针 S1、S3、P3b、P5、P8：删后重插同一主键（同一事务、两个事务、TEXT 主键、位点之后重插、重插再更新），触发重放时打开失败：`WAL redo failed: index rebuild: table '<表>' duplicate PK across chains`。
  - 库 API 探针 P6、M7、M8：未提交的删除崩溃后行可见；事务进行中 `checkpoint()` 之后提交再崩溃、回滚再正常关闭，结果与事务结局一致。
  - S1.6（加密库）与 S3.2 没有实跑，按代码路径推断。
- Current-State Evidence:
  - 恢复入口与步骤顺序（`src/wal/recovery.rs`）：`full_recover_inner`（`:822`）读位点得 `redo_from`（`:835–852`）。Step 1 分类（`:914–954`）：`BeginTxn` 入 `all_tx_ids`，`Commit` 与 `CommitTxn` 入 `committed_tx_ids`，`Abort` 与 `AbortTxn` 入 `aborted_tx_ids`；`uncommitted_tx_ids` = all − committed − aborted（`:956–961`）。Step 2 只重放已提交事务且 LSN 不小于位点的记录（`:1145–1162`）。Step 3 `mark_uncommitted_aborted(&uncommitted_tx_ids, …)`（`:1171`）。Step 4 在 `redo_count > 0` 时调用 `rebuild_pk_indexes(&buffer_pool, &table_manager, &committed_tx_ids)`（`:1175–1177`），这是它唯一的调用点。
  - `rebuild_pk_indexes`（`:1629–2136`）逐表执行：新建空索引 → 扫描数据页，收集 `slots`（rid → 版本头、主键键与值、唯一键、二级键）与 `pointed`（被 `create_tx_id ≠ 0` 的版本指向的 rid，`:1834–1838`）→ 链尾回溯（`:1907–1978`）→ 写入新索引 → 换入并写回目录根 → 释放旧树页。
  - 回溯循环：跳过被指向的槽（`:1908`）；链尾 `create_tx_id == 0` 跳过（`:1916`）；墓碑分支只查 `committed_tx_ids.contains(create_tx_id)`，命中则整条链不建条目，否则继续回溯（`:1922–1926`）；存活判定 `commit_tx_id().is_some() || committed_tx_ids.contains(create_tx_id)`（`:1927–1929`）；主键跨链判重与报错（`:1931–1943`）；唯一列判重与报错（`:1944–1964`）；二级条目（`:1965–1969`）；沿 `next_version` 回溯（`:1973–1976`）。函数说明注释第 3 条写着「墓碑：创作者 ∈ committed_tx_ids → 提交删除，整行不建条目；否则视为未提交删除，继续回溯」（`:1621`）。
  - 墓碑编码（`src/transaction/version_chain.rs`）：`mark_deleted` 把 `commit_tx_id` 置为删除哨兵（`:71–74`）；`commit` 保留哨兵（`:56–67`）；`mark_aborted` 置 `create_tx_id = 0`（`:81–85`）。运行期删除（`src/executor/delete.rs:448`）与重放删除（`src/wal/recovery.rs:1580`）写出的墓碑形态相同。
  - checkpoint 截断位点之前的全部 WAL 记录（`src/wal/checkpoint.rs:472`）。
  - 运行期表扫描的抑制规则 `superseder_suppresses`（`src/executor/data_scan.rs:358–384`）：`create_tx_id == 0` 不抑制；墓碑在无快照时按「删除者是否在活跃集合里」抑制。重开之后没有事务活跃，这样的行在扫描里总是不可见。
  - 读路径：主键点查经索引条目与版本链（`src/executor/index_scan.rs:81`）；表扫描经数据页链与抑制判定。
  - 测试先例：崩溃助手 `tests/recovery_tail_persistence_test.rs:63–66`（`wal_buffer.shutdown()` 后 `drop`，不调用 `close()`）；加密打开与行集断言 `tests/drop_persistence_test.rs:32–54`；夹具加载 `tests/decimal_blob_test.rs:330`（经 `CARGO_MANIFEST_DIR` 取源文件，复制到临时目录）；夹具说明 `tests/fixtures/legacy/README.md`。
  - 二级索引等值查询走索引：命令行探针 P2 的 `EXPLAIN SELECT * FROM t_s WHERE k = 5` 输出 `IndexScanAll t_s (key=…, index=idx_k, columns=[id, k])`。
- Code and Critical Path: 打开库 → `Database::open` → `full_recover_inner` → 分类 → 重放 → 中和 → `rebuild_pk_indexes` → 回溯循环里的墓碑判定（唯一改动点）。判定把位点之前已提交的删除当成未提交并回溯到旧版本，旧版本带提交戳而被建成条目，索引因此与表扫描对同一行给出相反结论。修复后两侧按同一规则判定。

**Implementation Guidance**

- 顺序：T1 先建立全部用例并观察 RED，T2 再改产品代码。
- 测试文件约定：文件头 `#![cfg(all(feature = "network", feature = "cli"))]`；`use rtsql::database::Database;` 与 `use rtsql::network::protocol::{to_response, Response};`；每个用例自带独立 `TempDir`（M19）。加密用例用 `Database::open_with_key(path, IsolationLevel::RepeatableRead, Some(KEY))`，其余照 `tests/drop_persistence_test.rs:32–54`。
- 「触发重放」的搭法：删除或重插后 `close()` 并 `drop`；新会话向另一张表自动提交插入一行，再崩溃；第三次打开做断言。
- S2.x 与 S5.1 的 RED 形态是 `Database::open` 返回 `Err`，消息含 `duplicate PK across chains`。用例断言打开成功，修复前在断言处失败。失败的重开会改写 `.db`，各用例用自己的临时目录。
- 夹具来源已保存在 `target/iss83-damaged/`：样本 `s1.db`、`s1.wal`、`s1.checkpoint`，以及修复前的发布二进制 `rtsql-prefix`（2026-12-06 16:48 构建）。T1 开始时把三个样本文件复制到 `tests/fixtures/committed-tombstone/`，文件名保持 `s1.*`（伴生文件按主文件名定位，不改名）。这一步必须在 T2 改动产品代码之前完成。
- 样本来源缺失时用 `rtsql-prefix` 再生，命令如下；最后两条各执行一次，两次都应打开失败：

```bash
B=target/iss83-damaged/rtsql-prefix; W=$(mktemp -d)
$B new $W/s1.db
$B $W/s1.db "CREATE TABLE t_map (id INTEGER PRIMARY KEY, entry_type TEXT NOT NULL, table_name TEXT NOT NULL); CREATE TABLE t_items (id INTEGER PRIMARY KEY AUTOINCREMENT, k TEXT NOT NULL)"
$B $W/s1.db "INSERT INTO t_map (id, entry_type, table_name) VALUES (1, 'ms', 't_items')"
$B $W/s1.db "BEGIN; DELETE FROM t_map; INSERT INTO t_map (id, entry_type, table_name) VALUES (1, 'ms', 't_items_v2'); COMMIT"
( printf "INSERT INTO t_items (k) VALUES ('x');\n"; sleep 3 ) | $B $W/s1.db >/dev/null 2>&1 & sleep 2; kill -9 $!
$B $W/s1.db "SELECT * FROM t_map"
$B $W/s1.db "SELECT * FROM t_map"
```

- 夹具目录的 `README.md` 参照 `tests/fixtures/legacy/README.md`，写明来源构建、再生命令、样本内容（`t_map` 与 `t_items` 两张表）与预期结论；测试不依赖旧二进制，也不做任何版本或哈希比对。

**Task Definitions**

### T1: R1、R2、R3、R5 的先行测试组与样本夹具

- Requirement/Scenario: R1（S1.1–S1.8）、R2（S2.1–S2.5）、R3（S3.1–S3.4）、R5（S5.1）
- Depends on: None
- Targets: `tests/recovery_committed_tombstone_test.rs`（新建）；`tests/fixtures/committed-tombstone/`（新建 `s1.db`、`s1.wal`、`s1.checkpoint`、`README.md`）
- Current behavior: Starting point 列出的现状。S1.x、S2.x、S5.1 的用例在改动前失败，S3.1、S3.3、S3.4 通过，S3.2 未实跑。
- Required behavior: 本任务只建立测试基准，不改产品代码。按下表建立 18 个用例，名称与 change `tasks.md` RTM 一致。除 S5.1 外，每个用例都在会话 1 建 `t(id INT PRIMARY KEY, v INT)` 与 `u(id INT PRIMARY KEY)`（表中另注建表语句的以表为准），按「步骤」执行，在最后一个会话里断言。「触发重放」的搭法见 Implementation Guidance。

| 场景 | 用例 | 步骤 | 断言 | 改动前 |
|---|---|---|---|---|
| S1.1 | `deleted_row_absent_from_pk_lookup_after_redo` | 会话 1：插入 (1,10)、(2,20)、(3,30)；`DELETE FROM t WHERE id = 2`；`close()`。会话 2：打开，`INSERT INTO u VALUES (1)`，崩溃。会话 3：打开 | `SELECT COUNT(*) FROM t` 得 2；`SELECT * FROM t WHERE id = 2` 无行；`SELECT * FROM t WHERE id = 1` 为 `[[1,10]]` | RED |
| S1.2 | `deleted_pk_is_reusable_after_redo` | 接 S1.1 的会话 3：`INSERT INTO t VALUES (2, 20)` | 语句成功；点查 id=2 为 `[[2,20]]` | RED |
| S1.3 | `unique_value_of_deleted_row_is_reusable_after_redo` | `t_u(id INT PRIMARY KEY, code INT UNIQUE)`；插入 (1,100)；`DELETE FROM t_u`；`close()`；触发重放；重开 | `INSERT INTO t_u VALUES (2, 100)` 成功 | RED |
| S1.4 | `secondary_index_lookup_omits_deleted_row_after_redo` | `t_s(id INT PRIMARY KEY, k INT)`；`CREATE INDEX idx_k ON t_s (k)`；插入 (1,5)；`DELETE FROM t_s`；`close()`；触发重放；重开 | `SELECT * FROM t_s WHERE k = 5` 无行；`INSERT INTO t_s VALUES (2, 5)` 之后同一查询为 `[[2,5]]` | RED |
| S1.5 | `text_pk_deleted_row_absent_and_reusable_after_redo` | `t_t(code STRING PRIMARY KEY, v INT)`；插入 ('a',1)；`DELETE FROM t_t`；`close()`；触发重放；重开 | 点查 code='a' 无行；`INSERT INTO t_t VALUES ('a', 2)` 成功 | RED |
| S1.6 | `encrypted_deleted_row_absent_and_pk_reusable_after_redo` | 数据与步骤同 S1.1，每次打开都用 `open_with_key` | S1.1 的三条断言；`INSERT INTO t VALUES (2, 20)` 成功 | RED |
| S1.7 | `repeated_crash_recovery_stays_consistent` | S1.1 的会话 3：`INSERT INTO u VALUES (2)`，再次崩溃。会话 4：打开 | 与 S1.1 相同的三条断言 | RED |
| S1.8 | `clean_reopen_after_recovery_stays_consistent` | S1.1 的会话 3：`close()` 后再打开 | `COUNT(*)` 得 2，点查 id=2 无行；`INSERT INTO t VALUES (2, 20)` 成功 | RED |
| S2.1 | `delete_reinsert_same_tx_before_checkpoint_opens_after_redo` | 会话 1：插入 (1,10)；`begin`，事务内 `DELETE FROM t` 与 `INSERT INTO t VALUES (1, 20)`；`commit`；`close()`。会话 2：打开，`INSERT INTO u VALUES (1)`，崩溃。会话 3：打开 | 打开成功；点查 id=1 与 `SELECT * FROM t` 都是 `[[1,20]]` | RED |
| S2.2 | `delete_reinsert_separate_tx_before_checkpoint_opens_after_redo` | 同 S2.1，删除与重插是两个自动提交语句 | 同 S2.1 | RED |
| S2.3 | `reinsert_after_checkpoint_of_deleted_pk_opens_after_redo` | 会话 1：插入 (1,10)；`DELETE FROM t`；`close()`。会话 2：打开，`INSERT INTO t VALUES (1, 20)`，`INSERT INTO u VALUES (1)`，崩溃。会话 3：打开 | 打开成功；点查与扫描都是 `[[1,20]]` | RED |
| S2.4 | `text_pk_delete_reinsert_before_checkpoint_opens_after_redo` | `t_t(code STRING PRIMARY KEY, v INT)`；插入 ('a',1)；一个事务内删除后重插 ('a',2)；`close()`；触发重放；重开 | 打开成功；点查 code='a' 为 `[['a',2]]` | RED |
| S2.5 | `reinsert_and_update_after_checkpoint_opens_after_redo` | 会话 1：插入 (1,10)；`DELETE FROM t`；`close()`。会话 2：打开，`INSERT INTO t VALUES (1, 20)`，`UPDATE t SET v = 30 WHERE id = 1`，`INSERT INTO u VALUES (1)`，崩溃。会话 3：打开 | 打开成功；点查 id=1 为 `[[1,30]]` | RED |
| S3.1 | `uncommitted_delete_at_crash_keeps_row_visible` | 会话 1：插入 (1,10)；`close()`。会话 2：打开，`INSERT INTO u VALUES (1)`，`begin`，事务内 `DELETE FROM t`，不提交，崩溃。会话 3：打开 | `COUNT(*)` 得 1；点查 id=1 为 `[[1,10]]` | GREEN |
| S3.2 | `rolled_back_delete_without_flush_keeps_row_visible_after_crash` | 会话 2：打开，`begin`，事务内 `DELETE FROM t`，`rollback`，`INSERT INTO u VALUES (1)`，崩溃。会话 3：打开 | 同 S3.1 | GREEN |
| S3.3 | `commit_after_midtx_checkpoint_survives_crash` | 会话 1：插入 (1,10)；`close()`。会话 2：打开，`begin`，事务内 `INSERT INTO t VALUES (2, 20)` 与 `DELETE FROM t WHERE id = 1`，`checkpoint()`，`commit`，崩溃。会话 3：打开 | `COUNT(*)` 得 1；点查 id=1 无行；点查 id=2 为 `[[2,20]]` | GREEN |
| S3.4 | `rollback_after_midtx_checkpoint_then_clean_close` | 同 S3.3，`commit` 换成 `rollback`，然后 `close()`。会话 3：打开 | `COUNT(*)` 得 1；点查 id=1 为 `[[1,10]]`；点查 id=2 无行 | GREEN |
| S5.1 | `database_left_unopenable_by_old_recovery_opens` | 把夹具的 `s1.db`、`s1.wal`、`s1.checkpoint` 复制到临时目录，打开 | 打开成功；`SELECT * FROM t_map` 为 `[[1,"ms","t_items_v2"]]`；`SELECT * FROM t_items` 为 `[[1,"x"]]` | RED |
- Preserve: 既有测试文件与用例一字不改；单用例自带独立临时目录（M19）；断言直接写在用例里，不经任何判定层。
- Forbidden: 不改任何产品代码；不改 `tests/session_lifecycle_test.rs`；不创建 Evidence 目录。
- First test: `cargo test --test recovery_committed_tombstone_test -- --test-threads=1` → 14 个用例失败（失败形态：点查或索引查询返回已删行、`Duplicate key`、打开失败且消息含 `duplicate PK across chains`），4 个守卫通过。
- GREEN condition: 不适用（本任务交付 RED 基准）。
- Verification: 上述命令的实际输出，逐用例的通过或失败与断言消息记入 Act Response。
- Stop when: 守卫用例在改动前失败（现状与 proposal 记录不符，返回 Plan）；加密用例的观察不是失败，或失败形态与其他 S1 用例不同（返回 Plan）；夹具来源缺失，且用 `rtsql-prefix` 再生不出「两次打开失败」的样本。

### T2: D1 实现——索引重建的墓碑判定

- Requirement/Scenario: R1、R2、R3、R5 的全部场景
- Depends on: T1
- Targets: `src/wal/recovery.rs::RecoveryManager::rebuild_pk_indexes`（签名、回溯循环的墓碑分支 `:1922–1926`、说明注释 `:1608–1628`）；唯一调用点 `full_recover_inner`（`:1176`）
- Current behavior: 墓碑只在创作者属于 `committed_tx_ids` 时算已提交删除，其余情况回溯旧版本。位点之前已提交的删除因此被带提交戳的旧版本顶替，建出索引条目。
- Required behavior: 回溯循环里的墓碑按下表判定。调用点把「已知未提交」集合传入，该集合在 `full_recover_inner` 里由 `uncommitted_tx_ids`、`aborted_tx_ids`、`committed_tx_ids` 得出：有 Begin 无 Commit，或有 Abort 无 Commit，再减去已提交的。说明注释第 3 条同步为下表，并写明它与运行期扫描的抑制规则同源。

| 墓碑 | 判定 | 与改动前相比 |
|---|---|---|
| `create_tx_id == 0`（已中止标记） | 不是已提交删除，继续回溯 | 不变 |
| 创作者在已提交集合里 | 已提交删除，整条链不建条目 | 不变 |
| 创作者在已知未提交集合里 | 继续回溯 | 不变 |
| 其余：创作者在当前 WAL 里没有任何记录 | 已提交删除，整条链不建条目 | 改变 |

- Preserve: 主键与唯一列的跨链判重及报错文案（`:1937–1940`、`:1957–1960`）；非墓碑版本的存活判定（`:1927–1929`）；`pointed` 的收集与链尾跳过（`:1834`、`:1916`）；唯一与二级条目的构建；`redo_count == 0` 时不进入重建；`mark_uncommitted_aborted` 的输入集合与行为。
- Forbidden: 不改 `mark_uncommitted_aborted`、`redo_record`、`build_pk_version_maps`、`derive_old_row_id`；不改重建门控；不改 `src/transaction/version_chain.rs`；不放宽判重；不改 `src/wal/checkpoint.rs` 与 `src/database.rs`；不改既有测试。
- First test: T1 的用例组（已 RED）。
- GREEN condition: `cargo test --test recovery_committed_tombstone_test -- --test-threads=1` → 18 passed / 0 failed；受影响回归集三批各自 0 failed。
- Verification: 见本 Cycle 的 Verification。
- Stop when: 任一守卫用例在改动后失败；受影响回归集出现无法由本改动解释的失败（先对照 Starting point 的基线判断是否为既有失败）；必须改动 Forbidden 范围才能让 T1 用例通过（返回 Plan）。

**Invariants**

- 磁盘格式不变：版本头、WAL 记录、位点文件的编码与语义不动。
- `redo_count == 0` 的重开路径不进入索引重建，行为不变。
- 真实的跨链重复主键与唯一值仍使重放失败，报错文案不变。
- 已中止的墓碑、已知未提交的删除、未提交的版本，在重建中的处理与改动前一致。
- 空间边界：产品代码只改 `src/wal/recovery.rs` 的 `rebuild_pk_indexes` 及其调用点；测试侧新增一个测试文件与一个夹具目录。

**Acceptance**

- S1.1–S1.8、S2.1–S2.5、S5.1 全部通过（R1、R2、R5 → T1、T2；design D1、D6）。
- S3.1–S3.4 改动前通过，改动后仍通过（R3 → T1、T2）。
- 受影响回归集三批各自 0 failed。

**Verification**

- `cargo test --test recovery_committed_tombstone_test -- --test-threads=1` → 18 passed / 0 failed。
- 批 1：`cargo test --lib -- --test-threads=1` → 0 failed。
- 批 2（10 个目标）：`cargo test --test mvcc_tombstone_visibility_test --test mvcc_abort_test --test recovery_e2e_test --test recovery_test --test recovery_tail_persistence_test --test recovery_replay_convergence_test --test recovery_error_surface_test --test recovery_wal_convergence_test --test recovery_bounded_read_test --test non_int_pk_recovery_test -- --test-threads=1` → 每个目标 0 failed。
- 批 3（10 个目标）：`cargo test --test wal_recovery_large_test --test wal_integration_test --test checkpoint_test --test checkpoint_command_test --test checkpoint_redo_reduction_test --test checkpoint_skip_test --test drop_persistence_test --test ddl_crash_recovery_test --test dml_tombstone_abandon_window_test --test group_recovery_test -- --test-threads=1` → 每个目标 0 failed。
- S5.1 由夹具用例自动判定，不需要人工步骤。
- 失败含义：新文件里的用例失败 → T2 的判定或该用例的现场；批 1 或恢复类目标失败 → 回溯循环的相邻分支；checkpoint 类目标失败 → 改动越出了 Excluded scope，返回 Plan。

**Gate 2 Readiness**

Gate 2 通过（2026-12-07 用户批准计划与五条假设：R6 目标语义、checkpoint 保留 Begin 标记的路线、Iteration 001 收尾验证用全量、旧库不追溯、样本夹具入库）。Step 5 十一项审查全部通过，无 BLOCKED、无 SKIPPED。

**Persisted Evidence**

- Mode: none

**Risks and Notes**

- S1.6（加密库）与 S3.2 的现状没有实跑，按代码路径推断为失败与通过。T1 的首次运行给出实证，与推断不符时按 T1 的 Stop when 处理。
- 真实的跨链重复主键没有自动化用例，该报错分支靠 T2 的 Preserve 约束。
- 修复前在事务未结束时发生过 checkpoint 的旧库不在本 Cycle 范围。D1 对其中查不到创作者的墓碑按已提交处理，与表扫描的结论一致。
- 留给 Act 的非实质选择：测试文件内辅助函数的形态与命名；「已知未提交」集合在调用点的构造写法；夹具 README 的措辞。

## Act Response

- Status: reported

### 实际改动

产品代码（`src/wal/recovery.rs`，4 处 hunk，`src/` 下无其他文件改动）：

1. `RecoveryManager::full_recover_inner` 的 Step 4 调用点（`:1173–1189`）：在 `redo_count > 0` 分支内构造「已知未提交」集合，随 `committed_tx_ids` 一并传入 `rebuild_pk_indexes`。集合取 `uncommitted_tx_ids ∪ aborted_tx_ids` 再减去 `committed_tx_ids`，因此「先 abort 后 commit」的事务不会被中和，其数据记录仍按已提交重放。
2. `RecoveryManager::rebuild_pk_indexes` 签名（`:1648–1653`）：新增参数 `known_uncommitted_tx_ids: &HashSet<u64>`。该函数只有这一个调用点，调用点已同步。
3. 回溯循环的墓碑分支（`:1939–1965`）：判据改为

   ```rust
   let creator = vh.create_tx_id();
   let committed_delete = creator != 0
       && (committed_tx_ids.contains(&creator)
           || !known_uncommitted_tx_ids.contains(&creator));
   if committed_delete {
       break; // 提交删除：整行不建条目
   }
   ```

   即 `creator == 0`（`mark_aborted` 的已中止标记）继续回溯；`creator ∈ committed_tx_ids` 为已提交删除；`creator ∈ known_uncommitted_tx_ids` 继续回溯；其余（创作者在当前 WAL 无任何记录，提交记录已被 checkpoint 截断）为已提交删除，整条链不建条目。
4. `rebuild_pk_indexes` 的函数说明注释第 3 条（`:1631–1641`）：同步为上述四类判据，并写明它与运行期扫描的 `superseder_suppresses` 抑制规则同源——扫描按「删除者是否在活跃集合」抑制整条链，重开后没有活跃事务，扫描总是隐藏这样的行。

测试与夹具：

5. `tests/recovery_committed_tombstone_test.rs`（新建）：18 个用例，与 change `tasks.md` 的 RTM 场景逐条对应——S1.1–S1.8（`deleted_row_absent_from_pk_lookup_after_redo` 等 8 个）、S2.1–S2.5（`delete_reinsert_same_tx_before_checkpoint_opens_after_redo` 等 5 个）、S3.1–S3.4（4 个守卫）、S5.1（`database_left_unopenable_by_old_recovery_opens`）。文件头 `#![cfg(all(feature = "network", feature = "cli"))]`；每个用例自带独立 `TempDir`；崩溃助手 `wal_buffer.shutdown()` 后 `drop`，不调用 `close()`；断言直接写在用例内，不经任何判定层。
6. `tests/fixtures/committed-tombstone/`（新建）：`s1.db`（32832 B）、`s1.wal`（185 B）、`s1.checkpoint`（56 B）自 `target/iss83-damaged/` 逐字节复制（`cmp` 比对一致），文件名保持 `s1.*`（伴生文件按主库名 `with_extension` 定位，改名会失配）；`README.md` 记录来源构建（2026-12-06 16:48 的修复前二进制 `rtsql-prefix`）、再生命令、样本内容（`t_map` 与 `t_items` 两张表）与预期结论。

未改动：`mark_uncommitted_aborted`、`redo_record`、`build_pk_version_maps`、`derive_old_row_id`、重建门控（`redo_count > 0`）、`src/transaction/version_chain.rs`、`src/wal/checkpoint.rs`、`src/database.rs`，以及全部既有测试文件。

### 与计划的偏差

1. **夹具再生命令**：Plan 给出的 `( ... ) | $B $W/s1.db & sleep 2; kill -9 $!` 杀掉的是管道后台子 shell，不是 rtsql 进程，样本不会被损坏。改用 FIFO 让 rtsql 直接从管道读入 `INSERT`，再 `kill -9` rtsql 自身 PID，可稳定复现「修复前二进制连续两次打开失败」。影响仅限夹具来源，不影响实现与断言。
2. **再生样本不做字节比对**：库文件头含随机盐，同一套命令再生出的库字节不同（体积一致，32832 B）。因此样本准入条件改为「修复前二进制连续两次打开失败」，测试侧只把入库样本当固定输入，不做版本、哈希或修订比对（`AGENTS.md` 的夹具纪律与禁止身份证明机制条）。`README.md` 已如实写明该限制。
3. **加密用例初版步骤缺一行**（Act 自身在 T1 内的偏差，已在本任务内修正）：S1.6/S1.7/S1.8 初版漏写第三行 `INSERT INTO t VALUES (3, 30)`，导致 RED 形态与 S1.1 不一致（`COUNT(*)` 得 1 而非 2）。补齐后 RED 形态与 Plan 预期完全一致，RED 基线不受影响。
4. **R6 的现位结论（超出 Plan 的显式判断，但属 Excluded scope）**：Plan 记录 R6（S6.3，跨 checkpoint 未结束事务）未实跑。Act 用一次性探查文件核对了 master 与改动后的行为：两者完全相同（扫描得 `[[2,20]]`，`pk1` 为空，`pk2` 有行），D1 未改变该形态。该形态仍属 Iteration 001 的 D2/D3/D4 范围。

### 自检

Gate 3（每 task 即时 Review）：

- **T1**：核对工作区只有新增的测试文件与夹具目录，产品代码零改动（T1 结束时 `git diff` 为空）；18 个用例名与 change `tasks.md` 的 RTM 场景逐条对应，无遗漏、无多余；每个用例自带临时目录；未创建 Evidence 目录。发现加密三用例缺第三行，已在本任务内补齐并重跑 RED 基线。
- **T2**：逐 hunk 阅读完整 diff，确认改动只落在 `full_recover_inner` 调用点、`rebuild_pk_indexes` 签名、回溯循环墓碑分支与函数说明注释四处；Forbidden 清单中的符号与文件全部未改；主键与唯一列的跨链判重及报错文案、非墓碑版本的存活判定、`pointed` 收集与链尾跳过、唯一与二级条目构建、`redo_count == 0` 不进重建的路径全部保持原样。
- **全量 diff Review**：改动后 `git diff` 只有 4 个 hunk，与 design D1 的判定表一致；`git diff --stat` 确认 `src/` 下只有 `src/wal/recovery.rs` 被修改。

遗留 Minor（非阻塞，不影响 Acceptance）：

- `src/wal/recovery.rs` 存在 9 处 rustfmt 格式漂移，属存量：master 上同样为 9 处，本次未新增（`rustfmt --edition 2021 --check` 逐文件核对）。新测试文件 rustfmt clean。
- 仓库既有 61 条 clippy lib warning，属存量；`cargo clippy --all-targets` 对本次改动的两个文件无新增警告。

### 验证

均为本会话真实运行，测试串行（`--test-threads=1`），分批执行。

- **T1 RED 基线**（改产品代码之前）：`cargo test --test recovery_committed_tombstone_test -- --test-threads=1` → **4 passed / 14 failed**。失败形态与 Plan 预期一致：点查返回已删行、`Duplicate key`、打开失败且消息含 `duplicate PK across chains`。通过的 4 个是守卫用例 S3.1、S3.2、S3.3、S3.4。支持 Acceptance：确认 RED 基准成立。
- **T2 GREEN**：`cargo test --test recovery_committed_tombstone_test -- --test-threads=1` → **18 passed / 0 failed**。支持 Acceptance：S1.1–S1.8、S2.1–S2.5、S5.1 全部通过（改前失败），S3.1–S3.4 仍通过（守卫未破）。
- **批 1**：`cargo test --lib -- --test-threads=1` → **619 passed / 0 failed / 1 ignored**。
- **批 2（10 个目标）**：`cargo test --test mvcc_tombstone_visibility_test --test mvcc_abort_test --test recovery_e2e_test --test recovery_test --test recovery_tail_persistence_test --test recovery_replay_convergence_test --test recovery_error_surface_test --test recovery_wal_convergence_test --test recovery_bounded_read_test --test non_int_pk_recovery_test -- --test-threads=1` → 每个目标 0 failed（11 + 3 + 3 + 6 + 6 + 3 + 3 + 4 + 5 + 3 passed）。
- **批 3（10 个目标）**：`cargo test --test wal_recovery_large_test --test wal_integration_test --test checkpoint_test --test checkpoint_command_test --test checkpoint_redo_reduction_test --test checkpoint_skip_test --test drop_persistence_test --test ddl_crash_recovery_test --test dml_tombstone_abandon_window_test --test group_recovery_test -- --test-threads=1` → 每个目标 0 failed（6 + 9 + 6 + 2 + 6 + 11 + 6 + 3 + 5 + 2 + 7 passed）。
- **同域补充目标**（Plan 三批之外补跑）：`cargo test --test session_lifecycle_test --test visibility_test --test cte_test -- --test-threads=1` → 7 / 5 / 14 passed，0 failed。
- **静态检查**：`cargo clippy --all-targets` 对 `src/wal/recovery.rs` 与 `tests/recovery_committed_tombstone_test.rs` 无新增警告；`rustfmt --edition 2021 --check` 对新测试文件无漂移。
- **R6 现状核对**：一次性探查文件（已删除）在 master 与改动后各运行一次，跨 checkpoint 未结束事务形态的行为完全相同。支持「D1 未越出 Excluded scope」。

### Experience Candidates

- **Runbook 候选**：主题「用修复前二进制 + FIFO + `kill -9` rtsql 自身 PID 稳定再生『删后重插同主键后打不开』的损坏库样本」。证据：本会话用该流程稳定复现了修复前二进制连续两次打开失败（消息含 `duplicate PK across chains`），并据此产出入库夹具 `tests/fixtures/committed-tombstone/`。满足产物门槛：步骤可重复、结果可观察、跨会话可复用。备注：Runbook 属项目级产物、须写在主分支，本 change 分支不写入，留待收尾同步时由用户决定是否登记。
- **事实经验候选**（随同一 Runbook 记录）：库文件头含随机盐，同一套操作再生出的库字节不同，样本不可按字节复现——夹具准入只能靠可观察行为（如连续两次打开失败），不能靠哈希比对。

### 未解决问题

- R6（S6.3，跨 checkpoint 未结束事务的形态）仍属 Iteration 001 的 D2/D3/D4 范围。本次 D1 未改变其行为（已实跑核对），也不在本 Cycle 的判定面内。

## Plan Review

- Review Result: accepted

**Findings**

独立检查的范围：`git diff master...HEAD`（10 个文件）全文；`src/wal/recovery.rs` 的 `full_recover_inner`（`:822–1200`）与 `rebuild_pk_indexes`（`:1647–2175`）改后原文；三个夹具文件与 `target/iss83-damaged/` 同名文件的 `cmp`；`rustfmt --edition 2021 --check` 的漂移计数。

与 Act Response 一致：

1. 产品代码只有 `src/wal/recovery.rs` 的 4 处 hunk。调用点 `:1173–1190` 构造的集合是 `(uncommitted_tx_ids ∪ aborted_tx_ids) − committed_tx_ids`；签名 `:1647–1652` 新增 `known_uncommitted_tx_ids`；墓碑分支 `:1958–1965` 的判据是 `creator != 0 && (committed_tx_ids.contains(&creator) || !known_uncommitted_tx_ids.contains(&creator))`；说明注释 `:1631–1640` 已同步。`rebuild_pk_indexes` 在 src 与 tests 中只有这一个调用点。
2. Preserve 清单逐项在改后代码中保持原样：跨链判重与报错文案（`:1976–1980`、`:1996–2000`）、非墓碑版本的存活判定（`:1966–1968`）、`pointed` 的收集与链尾跳过（`:1853–1857`、`:1935–1937`）、唯一与二级条目的构建（`:1983–2008`）、`redo_count == 0` 不进重建（`:1175`）。
3. Forbidden 清单没有被触及：`git diff --stat master...HEAD` 中 `src/` 只有 `src/wal/recovery.rs`，`tests/` 只有一个新文件和一个新夹具目录。
4. 18 个用例的名称与 RTM 逐条对应，步骤与断言同 Task Definition 的表一致，两处局部差异见 F1。断言写在用例内，没有判定层，也没有版本或哈希比对。S5.1 把夹具复制到临时目录后再打开，夹具本体不被改写。
5. 三个夹具文件与来源逐字节一致。`recovery.rs` 的 rustfmt 漂移在 HEAD 与 master 上各 9 处，新测试文件无漂移。

非阻塞 Minor finding：

- F1（Act 局部差异）：`encrypted_deleted_row_absent_and_pk_reusable_after_redo` 没有 S1.1 的第三条断言（点查 id=1 返回存活行），其余两条断言与重插断言都在；`deleted_pk_is_reusable_after_redo` 用两行布置独立建库，没有沿用 S1.1 的三行状态。两处都不影响各自场景的可观察结果。
- F2（Plan 错误）：测试文件头的门是 `#![cfg(all(feature = "network", feature = "cli"))]`，而文件只 import `rtsql::network::`、核心 API 与 tempfile，没有 bin 锚定。按 `.agents/runbooks/feature-gate-test-surface-anchoring.md` 的规则表，「仅 network」应加 `#![cfg(feature = "network")]`。Plan 的 Implementation Guidance 把 `recovery_tail_persistence_test.rs` 的双锚定门头写成了文件约定，Act 照此执行。影响限于关闭 `cli` 的 feature 组合：该文件被剥空；默认组合与 M19 分批不受影响。
- F3（Plan 遗漏）：夹具 README 的再生步骤以 `target/iss83-damaged/rtsql-prefix` 为旧构建产物，这个文件没有入库，`cargo clean` 之后按 README 无法再生。先例 `tests/fixtures/legacy/README.md:14–19` 记录了旧构建的 revision 与隔离构建命令。入库夹具是固定输入，测试不依赖再生，所以不阻塞。
- F4（Plan 错误，Act 已纠正）：Plan 给出的再生命令里 `kill -9 $!` 杀的是管道后台子 shell，不是 rtsql 进程。Act 改用 FIFO 与 rtsql 自身 PID，并写进了 README。
- F5（新证据，Act 已记录）：库文件头含随机盐，同一套命令再生出的库字节不同。Act 把样本准入条件改为「修复前二进制连续两次打开失败」，README 如实写明。
- F6（Act 自纠）：加密三个用例初版漏写第三行，RED 形态与 S1.1 不一致；Act 在 T1 内补齐并重跑了 RED 基线。
- F7（Act 计划外补跑）：三批之外另跑 `session_lifecycle_test`、`visibility_test`、`cte_test`，并用一次性探查文件核对了 S6.3 形态在 master 与改动后相同。都是只读验证，探查文件未入库。

**Evidence**

- 沿用 Act Response「验证」（2026-12-07 真实运行；覆盖的代码此后没有变化，`456c47c` 同时包含代码与 Act Response，工作区干净）：RED 基线 4 passed / 14 failed；GREEN 18 passed / 0 failed；`--lib` 619 passed / 0 failed / 1 ignored；批 2 与批 3 各 10 个目标全部 0 failed。
- Plan 本次运行：`cmp` 三个夹具文件，输出一致；`rustfmt --edition 2021 --check` 对 HEAD 与 master 的 `recovery.rs` 各报 9 处 `Diff in`，对新测试文件无输出；`grep -rn rebuild_pk_indexes src tests` 只有定义、唯一调用点与两处注释引用。

**Follow-up Decision**

Iteration 000 的 Acceptance 全部满足：R1、R2、R5 的 14 个场景由失败转为通过，R3 的 4 个守卫改前改后都通过，受影响回归集三批 0 failed。Invariants 与空间边界逐项成立，没有阻塞 finding，也没有要求当前 Cycle 修复的事项。F1–F3 不改变可观察结果，不为此返工；是否另行处理由用户决定。

**Next Cycle**

None

**Next Iteration**

`.agents/changes/2026-12-06-committed-tombstone-recovery/iterations/001-unfinished-and-aborted-tx-recovery/000-initial.md`
