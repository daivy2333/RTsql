# Iteration 001 / Cycle 000: 未结束与已回滚事务的恢复一致性

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T3, T4, T5, T6（Iteration 001）
- Inherited scope: R4、R6 的全部场景（S4.1–S4.3、S6.1–S6.5）；design D2、D3、D4（含本次调查后的修订）、D5；Iteration 000 已接受的 D1、D6 与 18 个用例（守卫）；任务清单与验证边界（change `tasks.md` 的 Iteration 001）。
- Excluded scope: `rebuild_pk_indexes` 回溯循环的判定（Iteration 000）；proposal「明确不做」的全部内容；`close()`、`checkpoint()`、`commit()`、`rollback()` 的签名与运行期行为；磁盘格式与帧编码；加密库的专项场景（见 Risks and Notes）。

**Objective**

关闭两类既有缺陷，其余行为不变。

1. 显式事务内删除后、事务结束前墓碑页落盘（页驱逐，或事务进行中的 `checkpoint()`），随后回滚，进程在回滚标记落盘前崩溃：重开后该行在表扫描与主键点查中都可见，可以再次删除。
2. 显式事务未结束时发生 checkpoint（显式 `checkpoint()`、`close()` 或页驱逐），之后重开（`close()` 后重开，或崩溃）：该事务的插入在表扫描、主键点查与随后的重插上都不可见、不占键，它的删除被撤销；索引与数据一致。同一进程内随后提交的事务照常生效（S3.3、S3.4 守卫）。

`close()` 仍不代为回滚，`checkpoint()` 在事务进行中仍可执行，事务之后仍可提交。

**Investigation Facts**

- Starting point: 分支 HEAD `456c47c`（Iteration 000 的 Act 提交，Review accepted），基点 master `724319d`。D1 已生效：重放后的索引重建把「创作者不在已提交集合、也不在已知未提交集合」的墓碑判为已提交删除。
  - 可沿用的验证结论（2026-12-07 真实运行，覆盖的代码此后未变；来源：Iteration 000 Act Response「验证」）：`recovery_committed_tombstone_test` 18 passed；`--lib` 619 passed / 0 failed / 1 ignored；两批各 10 个恢复与 checkpoint 目标 0 failed。
  - R4、R6 的现状沿用 proposal「实跑记录」的库 API 探针（2026-12-06 至 12-07，修复前二进制）：L1、M2（行消失），L6、M3（扫描为空、点查有行），L3（行消失），L2、M5（未提交的插入在扫描中可见，被删的行消失），L9（未提交的插入在点查中可见），M1（点查原行无行，点查插入行有行）。Iteration 000 的 Act 在 D1 之后复核过 L2、M5 的形态，与 master 相同（来源：Iteration 000 Act Response 偏差 4）。其余形态不经过索引重建，只走中和与扫描规则，D1 没有改动这些路径。T3 的首次运行给出实证。
- Current-State Evidence:
  1. 恢复主流程是 `RecoveryManager::full_recover_inner`（`src/wal/recovery.rs:822–1200`）。Step 1 分类（`:914–954`）覆盖全部记录，不因位点裁剪：`BeginTxn` 入 `all_tx_ids`，`Commit` 与 `CommitTxn` 入 `committed_tx_ids`，`Abort` 与 `AbortTxn` 入 `aborted_tx_ids`。`uncommitted_tx_ids` = all − committed − aborted（`:956–961`）。Step 1.25（`:981–1017`）把主库决议为 commit 的准备事务并入 `committed_tx_ids`。Step 2 只重放已提交、且 LSN 不小于位点的数据记录（`:1131–1162`）。
  2. Step 3 调用 `mark_uncommitted_aborted(&uncommitted_tx_ids, …)`（`:1170–1171`）。函数在 `:2188–2312`：集合为空即返回（`:2193–2195`）；逐表逐页扫描，槽的 `create_tx_id` 在集合里、且 `commit_tx_id` 为空或带删除哨兵时，改写为 `mark_aborted()`（`:2266–2271`）。`mark_aborted` 把 `create_tx_id` 置 0、`commit_tx_id` 置删除哨兵（`src/transaction/version_chain.rs:81–85`）。
  3. Step 4 只在 `redo_count > 0` 时调用 `rebuild_pk_indexes`，「已知未提交」集合 `(uncommitted_tx_ids ∪ aborted_tx_ids) − committed_tx_ids` 也只在该分支内构造（`:1173–1190`）。`rebuild_pk_indexes`（`:1647–2175`）只读数据页：`create_tx_id == 0` 的链尾跳过（`:1935–1937`），被它指向的槽不记入 `pointed`（`:1853–1857`）；墓碑按 D1 判定（`:1958–1965`）。
  4. 运行期表扫描的抑制规则 `superseder_suppresses`（`src/executor/data_scan.rs:358–384`）：`create_tx_id == 0` 不抑制；墓碑在没有快照时，删除者不在活跃集合就抑制整条链；`commit_tx_id` 为空的非删除版本不抑制。重开之后没有事务活跃。
  5. 回滚只在内存里标记。`abort_by_id` 写 `AbortTxn` 后不等持久化（`src/transaction/manager.rs:182–185`）；清理时把墓碑与未提交版本改成 `mark_aborted`（`:525`、`:536`）。这些页在之后的 checkpoint 或驱逐时才落盘。
  6. checkpoint 九步是 `CheckpointManager::checkpoint`（`src/wal/checkpoint.rs:402–491`）。
     - 第 0 步零工作早退，条件是 `!pending_wal_at_open`、WAL 无追加、池无脏页（`:410–413`）。
     - 第 1 步取 `lsn`（`:426–427`）。`WalWriter::get_current_lsn` 返回文件长度（`src/wal/writer.rs:324–339`）。1b 取事务水位（`:429–430`）。
     - 第 2 步刷全部脏页（`:432–453`）；第 3 步 fsync WAL（`:455–456`）；第 5 步写位点（`:464–465`）。
     - 第 6 步用 `self.wal_writer.write_record` 直接追加 `Checkpoint` 记录（`:467–469`）。src 里直接调用 `write_record` 的生产代码只有这一处。
     - 第 7 步 `rewrite_truncate(lsn)` 只保留 `[lsn..end)`（`:471–472`；`src/wal/writer.rs:239–291`）。第 8 步位点置 0，第 9 步重置计数。
     - `write_record` 追加在文件末尾，返回写入偏移，不 fsync；加密帧以写入偏移为 AAD（`src/wal/writer.rs:152–190`）。
  7. checkpoint 的调用面。
     - `checkpoint_under_session_gate`（`src/database.rs:1584–1627`）依次持有会话闸门、回收被放弃的隐式事务、发布窄化与改名、有未决组则整体返回、`quiesce_for_checkpoint`、九步。`close()`（`:1528–1534`）、`checkpoint()`（`:1564–1574`）与 `maybe_auto_checkpoint`（`:1316–1339`，其他事务活跃时顺延）共用它。
     - `backup_to` 在自己的停写窗口里调用同一个九步（`:1737–1741`）。
     - `checkpoint(tx_watermark)` 另有 6 处测试调用：`src/wal/checkpoint.rs:518`、`:533`、`:559`，`tests/checkpoint_test.rs:53`，`tests/recovery_test.rs:79`，`tests/checkpoint_skip_test.rs:346`。
  8. quiesce 与事务开始的次序。
     - `quiesce_for_checkpoint`（`src/wal/buffer.rs:369–378`）先置暂停标志，再把通道里的记录一次写盘。暂停期间的 `append` 只把记录放进通道（`:124–138`），恢复后才落盘。
     - `TransactionManager::begin`（`src/transaction/manager.rs:87–103`）不取会话闸门（`src/database.rs:1107–1109`）。次序是分配事务号、`append(BeginTxn)`（`:92`）、登记进活跃集合（`:99`），两步之间没有原子性。
     - 事务号从 1 起（`src/transaction/tx_id.rs:14–15`），`create_tx_id == 0` 只表示已中止。
  9. `WalWriter` 是 WAL 文件的唯一写入者：`write_batch`（`src/wal/writer.rs:345–393`）逐帧 `write_all` 后 `sync_all`，`write_record`（`:152–190`）写单帧。终结记录有四个变体：`Commit`、`CommitTxn`、`Abort`、`AbortTxn`（`WalRecord::tx_id`，`src/wal/record.rs:276–284`）。
  10. `RecoveryResult` 的消费点只有两处：`wal_had_tx_records` 进 `pending_wal_at_open`（`src/database.rs:867`）；三个事务集合取最大值推进分配器（`:882–891`）。
  11. 项目模型 M13：闭包内禁止 `.await`；async 路径不持 `std::sync::Mutex` 跨 `.await`。
  12. 测试先例。
      - 崩溃助手与正常关闭助手同 `tests/recovery_committed_tombstone_test.rs:58–67`。
      - WAL 落盘用 `db.wal_buffer.as_ref().unwrap().do_flush().await`（`tests/caller_operation_tx_test.rs:187`）；页落盘用 `db.buffer_pool.flush_all().await.unwrap()`（`tests/explicit_tx_test.rs:910`）。
      - 查询行集经 `SqlOutcome::Rows`（`tests/session_lifecycle_test.rs:33–38`；`src/result.rs:25–33`）。
      - 翻转目标是 `tests/session_lifecycle_test.rs:122–153`，断言在 `:147–151`。同文件的 `commit_after_close_wait_returns`（`:155–186`）与 `commit_and_close_finish_within_2s`（`:188–213`）在 `close()` 前后提交事务，读 WAL 时只找 `CommitTxn`。
- Code and Critical Path: 打开库 → `full_recover_inner` → Step 1 分类 → Step 1.25 决议判定 → Step 2 重放 → Step 3 中和 → Step 4 索引重建。T4 把 Step 3 的输入集合与 Step 4 的门控改成同一个「已知未提交」集合：带原事务号的已回滚墓碑被改成已中止，扫描不再抑制它，重建时它作为链尾被跳过并回溯到旧版本。checkpoint 路径是 `checkpoint()`、`close()`、自动 checkpoint 或 `backup_to` → quiesce → 九步。T5 在第 2 步与第 3 步之间，为 `WalWriter` 记录的未结束事务追加 Begin 标记。标记的偏移不小于位点，第 7 步截断后保留，重开时被分类为「有 Begin 无 Commit」。

**Implementation Guidance**

- 顺序是 T3 → T4 → T5 → T6。T4 之后 S6.1–S6.3 与 S6.5 仍然失败，这是预期结果：这些场景的 WAL 在 checkpoint 之后只剩 `Checkpoint` 记录，要等 T5 的标记。
- 术语的搭法。
  - 崩溃：`db.wal_buffer.as_ref().unwrap().shutdown().await` 后 drop 句柄，不调用 `close()`。正常关闭：`close()` 后 drop。
  - 页刷盘：先 `do_flush()`，再 `db.buffer_pool.flush_all()`，不截断 WAL。
  - 事务进行中 checkpoint：事务未结束时调用 `db.checkpoint()`。
- 新测试文件的查询断言用 `SqlOutcome::Rows { rows, .. }`。文件不 import `rtsql::network::`，也不取 `CARGO_BIN_EXE_rtsql`，按 `.agents/runbooks/feature-gate-test-surface-anchoring.md` 的规则表不加文件级门。
- 每个用例自带独立 `TempDir`（M19）。

**Task Definitions**

### T3: R4、R6 的先行测试组与契约用例翻转

- Requirement/Scenario: R4（S4.1–S4.3）、R6（S6.1–S6.5）
- Depends on: None
- Targets: `tests/recovery_unfinished_transaction_test.rs`（新建，7 个用例）；`tests/session_lifecycle_test.rs::uncommitted_row_absent_after_reopen`（翻转 `:147–151` 的断言）
- Current behavior: Starting point 列出的现状。7 个新用例与翻转后的用例在改动前都失败。
- Required behavior: 本任务只建立测试基准，不改产品代码。按下表建立 7 个用例，名称与 change `tasks.md` 的 RTM 一致。会话 1 的布置对每个用例相同：建 `t (id INT PRIMARY KEY)` 与 `u (id INT PRIMARY KEY)`，`INSERT INTO t VALUES (1)`，正常关闭。断言在会话 3 做出，写在用例内。翻转用例只改断言与断言消息：重开后的查询返回空行集；用例名、步骤与 `close()` 的 2 秒超时不变。

| 场景 | 用例 | 会话 2 | 会话 3 的断言 | 改动前 |
|---|---|---|---|---|
| S4.1 | `aborted_delete_with_flushed_tombstone_keeps_row_visible_without_redo` | `begin`；事务内 `DELETE FROM t WHERE id = 1`；页刷盘；`rollback`；崩溃 | `COUNT(*)` 得 1；点查 id=1 为 `[[1]]`；`DELETE FROM t WHERE id = 1` 之后 `COUNT(*)` 得 0 | RED：`COUNT(*)` 得 0 |
| S4.2 | `aborted_delete_with_flushed_tombstone_consistent_with_redo` | 同 S4.1，回滚后 `INSERT INTO u VALUES (1)`，再崩溃（有重放） | 同 S4.1 | RED：`COUNT(*)` 得 0，点查有行 |
| S4.3 | `aborted_delete_after_midtx_checkpoint_keeps_row_visible` | `begin`；事务内删除 id=1；`checkpoint()`；`rollback`；崩溃 | 同 S4.1 | RED：行消失 |
| S6.1 | `inflight_insert_then_close_is_invisible_after_reopen` | `begin`；事务内 `INSERT INTO t VALUES (2)`；正常关闭 | `COUNT(*)` 得 1；点查 id=2 无行；`INSERT INTO t VALUES (2)` 之后点查 id=2 为 `[[2]]` | RED：id=2 可见 |
| S6.2 | `inflight_delete_then_close_is_undone_after_reopen` | `begin`；事务内删除 id=1；正常关闭 | 同 S4.1 | RED：行消失 |
| S6.3 | `inflight_transaction_at_midtx_checkpoint_has_no_effect_after_crash` | `begin`；事务内 `INSERT INTO t VALUES (2)` 与删除 id=1；`checkpoint()`；崩溃 | `SELECT * FROM t` 为 `[[1]]`；点查 id=1 为 `[[1]]`；点查 id=2 无行；`INSERT INTO t VALUES (2)` 成功；`DELETE FROM t WHERE id = 1` 之后 `SELECT * FROM t` 为 `[[2]]` | RED：扫描只有 id=2；点查 id=1 无行，点查 id=2 有行 |
| S6.4 | `inflight_transaction_with_flushed_pages_has_no_effect_and_index_matches` | 同 S6.3，`checkpoint()` 换成页刷盘 | 同 S6.3 | RED：扫描只有 id=1；点查 id=1 无行，点查 id=2 有行 |
| S6.5 | `tests/session_lifecycle_test.rs::uncommitted_row_absent_after_reopen` | 步骤不变 | 重开后的查询返回空行集 | RED：仍查到 id=7 |

- Preserve: 除翻转目标外，既有测试文件与用例一字不改；断言不经判定层；不创建 Evidence 目录。
- Forbidden: 不改任何产品代码；不改 `tests/recovery_committed_tombstone_test.rs`。
- First test: `cargo test --test recovery_unfinished_transaction_test -- --test-threads=1` → 7 failed / 0 passed；`cargo test --test session_lifecycle_test -- --test-threads=1` → 1 failed（`uncommitted_row_absent_after_reopen`）/ 6 passed。
- GREEN condition: 不适用（本任务交付 RED 基准）。
- Verification: 上述两条命令的实际输出，逐用例的通过或失败与断言消息记入 Act Response。
- Stop when: 7 个新用例或翻转后的用例中有任何一个在改动前通过。这说明现状与 proposal 的探针记录不符，返回 Plan。

### T4: D2、D3 实现——中和集合与重建门控

- Requirement/Scenario: R4（S4.1–S4.3）、R6 的 S6.4
- Depends on: T3
- Targets: `src/wal/recovery.rs::RecoveryManager::full_recover_inner`（Step 3 `:1170–1171`、Step 4 `:1173–1190`）；`mark_uncommitted_aborted` 的说明注释（`:2177–2187`）；Step 4 的步骤注释（`:1173–1174`）
- Current behavior: Step 3 只中和 `uncommitted_tx_ids`，有 Abort 记录的事务不在其中。它落盘的墓碑带原事务号，重开后扫描抑制整条链，已提交的行消失。「已知未提交」集合只在 Step 4 的 `redo_count > 0` 分支里构造，没有重放时不重建索引，未结束事务留在索引页上的改动不被修复。
- Required behavior:
  1. Step 1.25 之后、Step 3 之前构造一次「已知未提交」集合：`(uncommitted_tx_ids ∪ aborted_tx_ids) − committed_tx_ids`。
  2. Step 3 以该集合调用 `mark_uncommitted_aborted`。
  3. Step 4 的门控改为 `redo_count > 0 || !known_uncommitted_tx_ids.is_empty()`，并把同一个集合传入 `rebuild_pk_indexes`。
  4. `RecoveryResult` 的三个事务集合，以及 `redo_count`、`wal_had_tx_records`、`checkpoint_tx_watermark` 的取值不变。
  5. `mark_uncommitted_aborted` 的说明注释写明输入集合包含有 Abort 记录的事务及原因（回滚标记在内存里，崩溃前可能没有落盘）。Step 4 的注释写明没有重放时的重建条件及原因（未结束事务对索引的改动可能已随驱逐落盘）。
- Preserve: Step 1 分类、Step 1.25 决议判定、Step 2 的重放过滤、`persist_replayed_tails`、`rebuild_pk_indexes` 的函数体（含 D1 判据）、`mark_uncommitted_aborted` 的函数体、全部错误文案。集合为空且 `redo_count == 0` 时不进入中和与重建，与改动前一致。
- Forbidden: 不改 `redo_record`、`build_pk_version_maps`、`derive_old_row_id`；不改 `src/wal/checkpoint.rs`、`src/wal/writer.rs`、`src/wal/buffer.rs`、`src/database.rs`、`src/transaction/`、`src/executor/` 的扫描规则；不改既有测试。
- First test: T3 的用例组（已 RED）。
- GREEN condition: `cargo test --test recovery_unfinished_transaction_test -- --test-threads=1` → 4 passed（S4.1、S4.2、S4.3、S6.4）/ 3 failed（S6.1–S6.3，等 T5）。
- Verification: 见本 Cycle 的 Verification。
- Stop when: S4.1–S4.3 或 S6.4 在 T4 之后仍失败；S6.1–S6.3 在 T4 之后变为通过（没有标记时不应该通过，现状与调查不符，返回 Plan）；守卫用例在改动后失败；`--lib` 出现无法由本改动解释的失败（先对照基线判断是否为既有失败）；必须改动 Forbidden 范围才能通过（返回 Plan）。

### T5: D4 实现——checkpoint 为未结束事务保留 Begin 标记

- Requirement/Scenario: R6（S6.1–S6.3、S6.5）
- Depends on: T4
- Targets: `src/wal/writer.rs::WalWriter`（结构体 `:28–48`、`write_record` `:152–190`、`write_batch` `:345–393`）；`src/wal/checkpoint.rs::CheckpointManager::checkpoint`（`:402–491`）
- Current behavior: checkpoint 截断位点之前的全部 WAL 记录，事务的 Begin 与它的终结记录一起消失。九步刷过页的未结束事务在重开时没有任何记录，不进「已知未提交」集合：它的插入可见，它的删除生效，索引也不重建。
- Required behavior:
  1. `WalWriter` 维护「未结束事务」集合，并提供一个 `&self` 的读取入口，返回事务号列表。规则有两条，都只许让集合多算：
     - 一帧 `BeginTxn` 交给写盘路径时就把事务号记入，不管这一帧最终是否写成功。
     - 一帧终结记录（`Commit`、`CommitTxn`、`Abort`、`AbortTxn`）只有在 `write_all` 成功之后才把事务号移出。`write_batch` 整批返回错误时，批内的终结记录都不移出。
     集合的更新不跨 `.await` 持锁（M13）。
  2. `CheckpointManager::checkpoint` 在第 2 步刷页成功之后、第 3 步 fsync 之前，为集合中的每个事务号用 `self.wal_writer.write_record` 追加一条 `WalRecord::BeginTxn { tx_id }`。写失败按 `?` 返回，与第 6 步同类。零工作早退时不写标记。
  3. 第 1、3–9 步、位点字节、`Checkpoint` 记录与返回值不变。标记的偏移不小于位点，第 7 步截断后保留。
  4. `checkpoint(tx_watermark)` 的签名不变；`src/database.rs` 不改。备份路径（`src/database.rs:1737–1741`）经同一个 `checkpoint` 得到标记。
  5. `checkpoint` 的方法说明补一条：标记的用途（恢复按「有 Begin 无 Commit」识别未结束事务）、写入位置，以及零工作早退不写标记。
- Preserve: 九步的次序与崩溃窗口保证；零工作判定的三个条件；`write_record` 与 `write_batch` 的落盘字节、帧编码、`write_count` 与 `bytes_appended` 的计数口径；`rewrite_truncate`；`TransactionManager::begin` 的次序。
- Forbidden: 不改 `src/database.rs`、`src/transaction/`、`src/wal/buffer.rs`、`src/wal/reader.rs`、`src/wal/record.rs` 的编码、`rewrite_truncate`；不为 `checkpoint` 新增入口或参数；不改 `src/wal/recovery.rs`（T4 已完成）；除 T3 的翻转用例外不改既有测试。
- First test: T3 的用例组（S6.1–S6.3 与 S6.5 已 RED）。
- GREEN condition: `cargo test --test recovery_unfinished_transaction_test -- --test-threads=1` → 7 passed / 0 failed；`cargo test --test session_lifecycle_test -- --test-threads=1` → 7 passed / 0 failed。
- Verification: 见本 Cycle 的 Verification。
- Stop when: S6.1–S6.3 或 S6.5 在 T5 之后仍失败；T4 已通过的用例回退；`session_lifecycle_test` 其余 6 个用例或守卫组在改动后失败；必须改动 Forbidden 范围才能通过（返回 Plan）。

### T6: 收尾验证——M19 分批串行全量

- Requirement/Scenario: R1–R6 的回归面（Iteration Plan 的收尾验证分级）
- Depends on: T5
- Targets: 无产品代码改动。执行 `.agents/runbooks/m19-batched-full-regression.md`。
- Current behavior: 不适用（验证任务）。
- Required behavior:
  - 目标清单以执行时 `ls tests/*.rs | sort` 的实际输出为准，预期 199 个文件：master 的 197 个，加本变更新增的 2 个。
  - 等分规则：文件批数 B = ceil(N / 12)，预期 17 个文件批（5 批各 11 个，12 批各 12 个）；`--lib --bins` 单独成第 18 批。
  - 每批一次独立调用，`--test-threads=1`，批间串行。逐批记录退出码与 passed / failed / ignored。
  - 覆盖对账：missing、extra、duplicate 都是 0。目标数与 `test result:` 行数两个口径都写明。
  - 与基线对账。基线是 MS65 收尾全量（`6179ed5`，2026-12-06：18 批 / 198 个目标 / 3052 passed / 0 failed / 3 ignored），其后 master 的 `tests/` 没有改动。预期差额 +25：`recovery_committed_tombstone_test` 18 个，`recovery_unfinished_transaction_test` 7 个；`session_lifecycle_test` 只翻转断言，用例数不变。预期合计 3077 passed / 0 failed / 3 ignored。实际不符时按 Runbook「总数对账」逐文件归因，不调整判据。
- Preserve: 不为让全量通过而修改其他模块。
- Forbidden: 不改产品代码与测试；不并发启动多批；不跳过缺批。
- First test: 不适用（验证任务）。
- GREEN condition: 每批退出码为 0 且 failed 为 0；覆盖对账三项为 0；差额归因成立。
- Verification: 批次表与对账结果写进 Act Response。
- Stop when: 任一批失败，按 Runbook 复核一次后仍失败。归不进 Diagnostic boundary 的失败，按 Runbook「失败测试与本次改动无关」处理并停止。

**Invariants**

- 磁盘格式不变：版本头、WAL 记录的编码、位点文件的字节都不动。标记是普通的 `BeginTxn` 记录。
- 九步的次序与崩溃窗口保证不变：位点先于截断写入，截断后位点归零。标记在第 3 步 fsync 之后、第 5 步位点写入之前已经持久。
- 零工作早退的条件与行为不变，早退时不写标记。早退要求自上次 checkpoint 以来没有 WAL 追加，上次 checkpoint 写下的标记仍在 WAL 里。
- `checkpoint(tx_watermark)` 的签名、返回值，以及 6 处既有调用的行为不变。
- 真实的跨链重复主键与唯一值仍使重放失败，报错文案不变。
- 集合为空且没有重放的重开路径不进入中和与重建，与改动前一致。
- 空间边界：产品代码只改 `src/wal/recovery.rs` 的 `full_recover_inner`（含两处说明注释）、`src/wal/writer.rs` 的 `WalWriter`、`src/wal/checkpoint.rs` 的 `checkpoint`。测试侧新增一个测试文件，翻转一个既有用例的断言。

**Acceptance**

- S4.1–S4.3、S6.1–S6.4 通过（R4、R6 → T3、T4、T5；design D2、D3、D4）。
- 翻转后的 `tests/session_lifecycle_test.rs::uncommitted_row_absent_after_reopen` 通过（S6.5 → T3、T5；design D5）。
- Iteration 000 的 18 个用例与 `session_lifecycle_test` 其余 6 个用例在改动后仍通过（R3 守卫与既有合同）。
- M19 分批串行全量：每批退出码为 0、failed 为 0，覆盖对账三项为 0，与基线的差额逐项归因成立（T6）。

**Verification**

- T3 RED 基准：`cargo test --test recovery_unfinished_transaction_test -- --test-threads=1` → 7 failed / 0 passed；`cargo test --test session_lifecycle_test -- --test-threads=1` → 1 failed / 6 passed。
- T4：`cargo test --test recovery_unfinished_transaction_test -- --test-threads=1` → 4 passed / 3 failed（S6.1–S6.3）。
- T5：同上 → 7 passed / 0 failed；`cargo test --test session_lifecycle_test -- --test-threads=1` → 7 passed / 0 failed。
- 守卫 A（T4 之后）：`cargo test --test recovery_committed_tombstone_test -- --test-threads=1` → 18 passed；`cargo test --lib -- --test-threads=1` → 0 failed。
- 守卫 B（T5 之后）：`cargo test --test recovery_committed_tombstone_test --test session_lifecycle_test -- --test-threads=1` → 18 与 7 passed；`cargo test --lib -- --test-threads=1` → 0 failed；`cargo test --test backup_test --test checkpoint_test --test checkpoint_skip_test --test checkpoint_redo_reduction_test -- --test-threads=1` → 每个目标 0 failed。
- T6：Runbook 的批次表与三项对账，见 T6。
- 失败含义：
  - 新文件里 T4 负责的用例失败 → Step 3 的集合构造或 Step 4 的门控。
  - T5 负责的用例失败 → 标记的写入位置、集合的维护，或 checkpoint 的调用面。
  - 守卫里 S3.3、S3.4 失败 → 标记影响了「事务进行中 checkpoint 之后提交或回滚」，返回 Plan。
  - `checkpoint*`、`backup_test`、`session_lifecycle_test` 的其他用例失败 → 九步或调用面被改动，返回 Plan。

**Gate 2 Readiness**

Gate 2 通过（2026-12-07 用户批准计划、design D4 的修订，以及计划交付时列出的四条默认假设：加密库不单设场景、重开多一次索引重建的代价、新测试文件不加 feature 门、页刷盘的搭法）。Step 5 十一项审查全部通过，无 BLOCKED、无 SKIPPED。

**Persisted Evidence**

- Mode: none

**Risks and Notes**

- **D4 的修订（用户 2026-12-07 批准）**：Gate 1、Gate 2 批准时，D4 的标记对象是「事务管理器的活跃集合」，在 LSN 捕获之后读取。调查发现 `TransactionManager::begin` 先写 WAL、后登记活跃集合（`src/transaction/manager.rs:92`、`:99`），两步之间没有原子性。事务的 Begin 在 quiesce 时已经落盘、登记却落在读取之后，该事务就拿不到标记，它的 Begin 随第 7 步截断消失。此后该事务的页若经驱逐落盘，进程又在下一次 checkpoint 之前崩溃，重开就回到修复前的结果。本 Cycle 改为按 `WalWriter` 已写出的帧取集合，它描述 WAL 文件自身的内容，与登记进度无关。路线不变（checkpoint 在位点之后保留 Begin 标记），需求、场景与验收边界不变。design D4 与 change `tasks.md` 的 T5 已同步修订。
- **标记对进行中的隐式语句同样写出**：自动提交语句的提交在等会话闸门时，它的事务号在集合里。提交或回滚之后终结记录照常落盘，重开按已提交或已回滚处理。
- **加密库**：标记经 `write_record` 写出，与第 6 步的 `Checkpoint` 记录走同一条路径（密封、截断后保留、读取）。本 Iteration 没有加密场景，这条路径由既有的加密 checkpoint 测试覆盖。
- **重开耗时**（design D3）：WAL 里留有未结束或已回滚事务的 Begin、Abort 记录时，重开多一次全表索引重建。其中有一种正常关闭的形态：事务进行中 checkpoint 之后回滚，再正常关闭，WAL 保留 `AbortTxn`，下一次打开重建一次。
- **留给 Act 的非实质选择**：读取入口与字段的命名；集合用 `HashSet` 还是 `BTreeSet`，以及标记的写出顺序；T4 里集合构造位置的写法；测试文件内辅助函数的形态。

## Act Response

- Status: reported

### 实际改动

**测试侧（T3）**

- 新建 `tests/recovery_unfinished_transaction_test.rs`（7 个用例，无文件级 feature 门，不 import `rtsql::network::`、不取 `CARGO_BIN_EXE_rtsql`）：`aborted_delete_with_flushed_tombstone_keeps_row_visible_without_redo`（S4.1）、`aborted_delete_with_flushed_tombstone_consistent_with_redo`（S4.2）、`aborted_delete_after_midtx_checkpoint_keeps_row_visible`（S4.3）、`inflight_insert_then_close_is_invisible_after_reopen`（S6.1）、`inflight_delete_then_close_is_undone_after_reopen`（S6.2）、`inflight_transaction_at_midtx_checkpoint_has_no_effect_after_crash`（S6.3）、`inflight_transaction_with_flushed_pages_has_no_effect_and_index_matches`（S6.4）。断言写在用例内，无判定层。
- `tests/session_lifecycle_test.rs::uncommitted_row_absent_after_reopen`：按 D5 翻转断言（重开后的查询返回空行集），用例名、步骤与 `close()` 的 2 秒超时不变。

**产品侧（T4）— `src/wal/recovery.rs`**

- `RecoveryManager::full_recover_inner`：Step 1.25 之后构造一次「已知未提交」集合 `(uncommitted ∪ aborted) − committed`，Step 3 的 `mark_uncommitted_aborted` 改用该集合（此前只中和「有 Begin 无 Commit」，有 Abort 记录的事务不在内）。
- Step 4 的索引重建门控由 `redo_count > 0` 放宽为 `redo_count > 0 || !known_uncommitted_tx_ids.is_empty()`。
- `mark_uncommitted_aborted` 的说明注释补写输入集合含 Abort 记录事务的原因（回滚标记只在内存里，崩溃前可能没有落盘）；Step 4 注释补写无重放时仍需重建的原因（未结束事务对索引的改动可能已随驱逐落盘）。

**产品侧（T5）**

- `src/wal/writer.rs::WalWriter`：新增 `unfinished_tx_ids: Mutex<HashSet<u64>>` 与 `&self` 读取入口 `unfinished_tx_ids()`。`write_record` 在帧交给写盘路径时记入 Begin 帧的事务号、写入成功后才移出终结帧的事务号；`write_batch` 在写盘前记入批内 Begin 帧、整批成功后才移出批内终结帧。写失败时集合只许多算。
- `src/wal/checkpoint.rs::CheckpointManager::checkpoint`：新增第 2.5 步——第 2 步刷页之后、第 3 步 fsync 之前，为集合中的每个事务号追加一条 `WalRecord::BeginTxn`（写失败按 `?` 返回，与第 6 步同类）。零工作早退路径不写标记。方法说明补写标记的用途、写入位置与早退不写标记。

### 与计划的偏差

1. `mark_uncommitted_aborted` 的形参由 `uncommitted_tx_ids` 改名为 `known_uncommitted_tx_ids`。输入集合的语义已变（纳入有 Abort 记录的事务），旧名会与说明注释矛盾。行为不变。
2. `write_batch` 的收尾处不能遍历 `records` 取终结事务号——该向量已被移动进 `spawn_blocking` 闭包（E0382 借用冲突）。改为在写盘前先收集 `batch_finish_tx_ids`，整批成功后据此移除。语义与计划一致（整批失败不移出）。
3. rustfmt：本次改动最初在 `src/wal/recovery.rs` 引入 1 处新漂移（`mark_uncommitted_aborted` 调用行超长），已改为 rustfmt 认可的折行。该文件漂移回到 HEAD 基线的 9 处，既有漂移未清理。
4. T6 的批次编排脚本是一次性执行编排，落在 `/tmp`（不入库）：它只负责按计划分批、逐批调用 `cargo test`、从 cargo 原生输出取计数。判定依据仍是 cargo 自身的退出码与原生 `test result:` 摘要行——没有新增判定层、封装命令或判定脚本。
5. `m19-batched-full-regression` 的操作步骤 1 把 `--lib --bins` 排在最前（B00），本 Cycle 的 Task Definition 把它编为第 18 批。实际按第 18 批执行（末批），一次独立调用、批间串行；顺序不影响结论。

### 自检

- 已修复：`write_batch` 的借用冲突（偏差 2）；新引入的 rustfmt 漂移（偏差 3）。
- diff 逐条对照 Task Definition：产品代码只改 `src/wal/recovery.rs`（`full_recover_inner` 与 `mark_uncommitted_aborted` 的说明注释）、`src/wal/writer.rs`（`WalWriter`）、`src/wal/checkpoint.rs`（`checkpoint`）；测试侧只新增一个测试文件与翻转一处断言。`src/database.rs`、`src/transaction/`、`src/wal/buffer.rs`、`src/wal/reader.rs`、`src/wal/record.rs` 零改动。
- `cargo clippy --all-targets` 在本次改动的 5 个文件里零告警（仓库存量告警都在未改动的文件里，含 `src/storage/buffer_pool.rs` 的既有 MutexGuard-across-await 告警）。
- 保留面核对：`RecoveryResult` 的三个事务集合与 `redo_count`、`wal_had_tx_records`、`checkpoint_tx_watermark` 的取值不变；`rebuild_pk_indexes` 的函数体不变；`mark_uncommitted_aborted` 的函数体只换集合来源；`checkpoint` 九步的次序、零工作判定的三个条件、`write_record`/`write_batch` 的落盘字节与计数口径、`rewrite_truncate` 全部不变。
- 遗留 Minor：无。

### 验证

按 Task Definition 的 Verification 逐项实跑（2026-12-07，覆盖的代码此后未变）：

- T3 RED 基准：`cargo test --test recovery_unfinished_transaction_test -- --test-threads=1` → **7 failed / 0 passed**；`cargo test --test session_lifecycle_test -- --test-threads=1` → **1 failed（`uncommitted_row_absent_after_reopen`）/ 6 passed**。失败形态与 Task Definition 的 RED 列一致（S4.x 行消失、S6.1 插入可见、S6.3 扫描只有 id=2、S6.4 点查 id=1 无行）。
- T4：`cargo test --test recovery_unfinished_transaction_test -- --test-threads=1` → **4 passed（S4.1、S4.2、S4.3、S6.4）/ 3 failed（S6.1–S6.3，待 T5）**。
- T5：同上 → **7 passed / 0 failed**；`cargo test --test session_lifecycle_test -- --test-threads=1` → **7 passed / 0 failed**。
- 守卫 A（T4 后）：`cargo test --test recovery_committed_tombstone_test -- --test-threads=1` → **18 passed / 0 failed**；`cargo test --lib -- --test-threads=1` → **619 passed / 0 failed / 1 ignored**。
- 守卫 B（T5 后）：`cargo test --test recovery_committed_tombstone_test --test session_lifecycle_test -- --test-threads=1` → **18 passed / 7 passed**；`cargo test --lib -- --test-threads=1` → **619 passed / 0 failed / 1 ignored**；`cargo test --test backup_test --test checkpoint_test --test checkpoint_skip_test --test checkpoint_redo_reduction_test -- --test-threads=1` → **5 / 2 / 6 / 9 passed，各 0 failed**。
- 格式与 lint：`rustfmt --edition 2021 --check` 对本次改动的文件无新漂移（`src/wal/recovery.rs` 9 处 = HEAD 基线，`src/wal/checkpoint.rs` 5 处 = HEAD 基线，`src/wal/writer.rs` 0 处，新测试文件 0 处，`tests/session_lifecycle_test.rs` 1 处 = HEAD 基线）；`cargo clippy --all-targets` 在改动的 5 个文件里零告警。
- T6（M19 分批串行全量，按 `.agents/runbooks/m19-batched-full-regression.md`）：执行时 `ls tests/*.rs | sort` 为 **199** 个文件 → 文件批数 B = ceil(199/12) = **17**（5 批各 11 个、12 批各 12 个），`--lib --bins` 单独成第 18 批。18 批**逐批 cargo 退出码均为 0**，每批摘要行的 failed 均为 0。汇总：**201 条 `test result:` 行 / 3077 passed / 0 failed / 3 ignored**。
  - 覆盖对账：**missing 0 / extra 0 / duplicate 0**（199 个文件各出现恰好一次；执行前后 `ls tests/*.rs | sort` 一致）。
  - 与基线对账：基线为 MS65 收尾全量（`6179ed5`，2026-12-06：18 批 / 198 个目标 / 3052 passed / 0 failed / 3 ignored）。基线仍有效——`git diff --stat 6179ed5 HEAD -- tests/` 只有本变更自带的 `recovery_committed_tombstone_test.rs` 与 `tests/fixtures/committed-tombstone/`。差额 **+25** = 新增 `recovery_committed_tombstone_test` 的 18 个 + 新增 `recovery_unfinished_transaction_test` 的 7 个；`session_lifecycle_test` 只翻转断言、用例数不变（基线与现在同为 7 个用例）。目标数两个口径：199 个文件 + `--lib --bins` 一批 = **200 个目标**，**201 条 `test result:` 行**（199 个文件目标各一条 + lib 一条 + bin 一条）。

支持的 Acceptance：S4.1–S4.3、S6.1–S6.4 通过（R4、R6 → T3、T4、T5；design D2、D3、D4）；翻转后的 `tests/session_lifecycle_test.rs::uncommitted_row_absent_after_reopen` 通过（S6.5 → T3、T5；design D5）；Iteration 000 的 18 个用例与 `session_lifecycle_test` 其余 6 个用例在改动后仍通过（R3 守卫与既有合同）；M19 分批串行全量每批退出码为 0、failed 为 0，覆盖对账三项为 0，与基线的差额逐项归因成立（T6）。

### Experience Candidates

- Runbook（M19 分批全量的批次编排）：主题——在 `while read` 循环里逐批调用 `cargo test` 时，`cargo` 会继承并消费调用方的 stdin，批次清单会被吃掉（表现为批次目标数翻倍、后续批次为空）；调用处必须把 stdin 重定向到 `/dev/null`（`cargo test ... < /dev/null`）。证据：本次 T6 的前两次编排分别因「`for line in <file>` 迭代的是文件名」与「cargo 消费循环 stdin」被中止，第三次修正后 18 批一次跑完（退出码全 0 / 3077 passed）。该坑在每次收尾全量都会复现并浪费一次全量回归的时间成本，满足可复用操作流程的门槛。既有 `m19-batched-full-regression` 配方本身不变，本候选是执行细节的补充。

### 未解决问题

- 加密库无专门场景：本 Iteration 的 8 个场景都不在加密库上（Gate 2 批准的四条默认假设之一）。标记经 `write_record` 写出，与第 6 步的 `Checkpoint` 记录同路径（密封、截断后保留、读取），该路径由全量里的 `encryption_test` 覆盖，但没有「加密库 + 未结束事务 + 重开」的直接用例。

## Plan Review

- Review Result: accepted

**Findings**

独立检查（Plan Review，2026-12-07）：完整 diff（merge-base `724319d` → HEAD `1fc617b`；迭代 001 的实现为 `537c927..1fc617b` 单提交）逐文件独立阅读，与 Act Response 的声明逐条核对，不以 Act 自检代替。核对结果：

1. T4 与代码一致：「已知未提交」集合在 Step 1.25 之后、Step 3 之前构造一次（`(uncommitted ∪ aborted) − committed`），Step 3 用它调用 `mark_uncommitted_aborted`，Step 4 门控为 `redo_count > 0 || !known_uncommitted_tx_ids.is_empty()` 且同一集合传入 `rebuild_pk_indexes`；`RecoveryResult` 六个字段取值不变；两处说明注释按 Required behavior 写明原因。
2. T5 与代码一致：`WalWriter` 新增 `unfinished_tx_ids` 集合与 `&self` 读入口（排序返回）；`write_record` 的 Begin 帧交写盘路径即记入、终结帧仅在 `write_all` 成功后移出（失败提前返回时留在集合，只许多算）；`write_batch` 在向量 move 前收集批内 Begin 与终结事务号、整批成功后才移除；checkpoint 第 2.5 步位于第 2 步刷页之后、第 3 步 fsync 之前，逐事务追加 `BeginTxn`、写失败按 `?` 返回；零工作早退在第 1 步之前，不写标记。集合更新均不在锁内跨 `.await`（M13 核对成立）。标记偏移不小于第 1 步位点，第 7 步截断保留。
3. T3 与代码一致：新测试文件 7 个用例与 Task Definition 的场景表逐一对应（会话布置、断言内容与 RED 预期一致；断言在用例内，无判定层；导入面无 `rtsql::network::` 与 `CARGO_BIN_EXE_rtsql`，无文件级 feature 门，逐用例独立 TempDir）。翻转用例只动断言区，用例名、步骤与 2 秒超时未变。
4. 空间边界成立：全 diff 范围内产品代码只有 `src/wal/recovery.rs`、`src/wal/writer.rs`、`src/wal/checkpoint.rs`；`src/database.rs`、`src/transaction/`、`src/wal/{buffer,reader,record}.rs` 零改动；测试侧只有新文件与翻转用例。Act 的基线有效性声明（`6179ed5` 之后 `tests/` 只有本变更自带文件）经只读 git 复核成立。
5. Act Response 偏差 1–5 均非实质、已如实记录、核对成立。偏差 2 的语义经代码核对：批内终结号在 `records` move 前收集、整批成功后才移除，与「整批失败不移出」一致。偏差 1 的形参改名与集合新语义相符。

非阻塞 Minor finding：

- F1（Plan 错误，文档级，不需修复）：Plan Context「Risks and Notes」重开耗时一条断言「事务进行中 checkpoint 之后回滚，再正常关闭，WAL 保留 `AbortTxn`，下一次打开重建一次」。按当前代码核对不成立：回滚的 `AbortTxn` 走 WAL 通道（`src/transaction/manager.rs:184`），close 的 checkpoint 在 quiesce（`src/database.rs:1616–1618`）中把它落盘、随后第 1 步才捕获 LSN，midtx 标记同样在 LSN 之前，第 7 步 `rewrite_truncate` 把两者一并截断——重开既无 `AbortTxn` 也无标记，不触发重建。该形态的实际代价低于 Plan 的估计（方向仍与 Gate 2 批准的默认假设一致：崩溃形态才会多一次重建）；Guard S3.4 与全量通过证实行为正确。Plan Context 不可改写，在此记录即可。
- F2（Act 偏离，接受）：翻转用例除断言与断言消息外还加了 3 行 D5 来源注释，超出 Task Definition「只改断言与断言消息」的字面。注释位于翻转目标用例内、无行为影响，与仓库 change 注释惯例一致，接受。
- F3（记录项，无需动作）：Act 报告的 Runbook 候选（M19 分批编排中 cargo 消费调用方 stdin，需 `< /dev/null`）按职责属 experience-recorder，由用户指令处置，本 Review 不创建。

当前 change 范围外的实质缺陷候选：无。

**Evidence**

- 独立阅读（本次 Review，只读）：
  - `src/wal/recovery.rs:1175–1178`（集合构造）、`:1184–1186`（Step 3 输入）、`:1198–1206`（门控与 `rebuild_pk_indexes` 传参）、`:1208–1216`（`RecoveryResult` 不变）。
  - `src/wal/writer.rs:46–58`（字段与锁纪律说明）、`:166–181`（`write_record` 的记入/移出时机）、`:224–243`（`unfinished_tx_ids()` 读入口）、`:399–420` 与 `:463–469`（`write_batch` 的收集与整批成功后移除）。
  - `src/wal/checkpoint.rs:416–430`（零工作早退先于第 1 步）、`:447`（第 2 步刷页）、`:461–474`（第 2.5 步位置与 `?` 传播）、`:477–493`（fsync、位点、Checkpoint 记录、截断次序不变）。
  - `tests/recovery_unfinished_transaction_test.rs:141–301`（7 用例与场景表逐一对应）；`tests/session_lifecycle_test.rs:144–155`（翻转后 `assert!(rows.is_empty())`）。
  - 范围核对：`git diff 724319d..1fc617b --stat`（15 个文件，产品代码仅三个目标文件）；`git diff --stat 6179ed5 1fc617b -- tests/`（仅本变更自带文件）；`git show 537c927 --stat`（迭代 000 修复只触夹具 README 与迭代 000 测试文件，不影响本 Cycle 范围）。
- 沿用 Act Response 的验证结论（2026-12-07 真实运行；覆盖的代码即 HEAD `1fc617b`，工作区干净，此后未变化）：T3 RED（新文件 7 failed / 0 passed；翻转用例 1 failed / 6 passed，失败形态与 RED 列一致）、T4 中间态（4 passed / 3 failed，S6.1–S6.3 留待 T5）、T5 GREEN（两文件 7 + 7 passed）、守卫 A/B（`recovery_committed_tombstone_test` 18 passed；`--lib` 619 passed / 0 failed / 1 ignored；backup/checkpoint 四目标 5/2/6/9 passed）、rustfmt 与 clippy（改动文件零新漂移、零告警）、T6 M19 分批串行全量（18 批逐批退出码 0、failed 均为 0；201 条 `test result:` 行 / 3077 passed / 0 failed / 3 ignored；覆盖对账 missing/extra/duplicate 均 0；与基线 `6179ed5` 差额 +25 逐项归因成立）。无公共规则 › 验证 列出的重跑情形（结论与代码无矛盾、覆盖代码此后未变、无失败、无用户复现要求），不重复运行。
- Acceptance 逐项判定：S4.1–S4.3、S6.1–S6.4 与翻转后的 S6.5 经 T5 GREEN 与 T6 全量证实通过；Iteration 000 的 18 个用例与 `session_lifecycle_test` 其余 6 个用例（含 R3 守卫 S3.3、S3.4）经守卫 A/B 与全量证实保持；M19 全量三项判据（逐批退出码 0 与 failed 0、覆盖对账三项为 0、差额归因成立）经 T6 记录证实。

**Follow-up Decision**

Acceptance 四项全部满足，两道不可默认检查完成（完成声明背后的真实运行为 Act 2026-12-07 实跑，来源见 Evidence；完整 diff 的独立阅读与声明核对由本 Review 完成，见 Findings），全部发现为非阻塞 Minor（F1 为 Plan 侧文档注记失准、实际代价低于估计；F2、F3 接受或转交），无 Acceptance Gap，无需当前 Cycle 修复，也无需新的执行依据。`tasks.md` 的 Iteration Map 中迭代 001 是最后一个 Iteration，故本 Cycle 判 `accepted`、迭代 001 完成，不创建后继 Cycle，Iteration Plan 保持不变。

**Next Cycle**

None

**Next Iteration**

None
