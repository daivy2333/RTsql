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

- Status: <reported | blocked>

### 实际改动

<实际完成内容；含修改的文件、符号和作用>

### 与计划的偏差

<偏差、原因和影响；没有则整节省略>

### 阻塞交接

<正常完成整节省略；blocked 时填写：>

- Discovered at: <task / repair item / step / Gate>
- Expected vs Actual: <Plan 预期与实际情况>
- Impact: <为何不能按当前 Cycle 继续>
- Remaining work: <已完成与未开始任务、工作区状态一行>
- Resume condition: <当前 Cycle 可恢复的条件；需 Review 时说明>

### 阻塞恢复

<常规出路是 Plan Review（rework/replan）。仅当用户直接给出事实、办法或接受风险并明确要求继续当前 Cycle 时追加：记录用户指令、恢复点和需重跑的验证；保留原阻塞交接>

### 自检

<自检发现、已修复内容和遗留 Minor 问题；没有发现则整节省略>

### 验证

<命令或操作、实际结果、支持的 Acceptance 和结论；沿用既有结论时注明来源>

### Persisted Evidence

<默认整节省略；设为 required 时写 `../../evidence/000-committed-delete-classification/000-initial/README.md` 及所列文件>

### Experience Candidates

<没有候选时整节省略，不写 None；有候选时记录类型、主题、证据和满足产物门槛的原因>

### 未解决问题

<未解决问题；没有则整节省略>

## Plan Review

- Review Result: pending

**Findings**

<基于代码、diff 和验证证据的发现；区分阻塞 Acceptance 与非阻塞 Minor finding，偏差原因（Plan 遗漏、Plan 错误、Act 偏离、现状变化或新证据）并入本节>

**Acceptance Gaps**

<未满足的既有 Acceptance 及证据；没有则整节删除，不写"无">

**Evidence**

<文件、符号、命令和输出；沿用 Act Response 未失效结论时注明来源>

**Follow-up Decision**

<为何接受、为何留在当前 Cycle 修复、为何创建 rework Cycle，或为何必须重新规划>

**Iteration Plan Update**

<仅 `replan-required` 填写目标、范围、依赖、验证方式或验收边界变化；没有则整节省略>

**Next Cycle**

<`rework-required` 或 `replan-required` 创建的同一 Iteration 后继 Cycle；当前 Cycle 修复或没有后继时写 None>

**Next Iteration**

<仅在当前 Iteration 被接受后记录下一逻辑 Iteration 路径；没有则写 None>
