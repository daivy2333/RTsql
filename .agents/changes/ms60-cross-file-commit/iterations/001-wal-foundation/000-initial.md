# Iteration 001 / Cycle 000: WAL 基础阶段——组记录、恢复判定、检查通道、checkpoint 门控与协调者骨架

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T3、T4、T5、T6、T7（`tasks.md` 任务清单 Iteration 001 行）
- Inherited scope: 需求 R1、R2、R4、R5、R6、R12 与场景 S1–S5、S8–S11、S17 的协议级面（`proposal.md`）；设计 D2–D4、D7–D9、D11、D15（`design.md`）；change 级约束——验证分级 Iteration 001 分批全量（M19 配方）、测试串行（`-j 2` 构建、`--test-threads=1`）、可归因质量门（clippy all-targets 退出码 0、所涉文件 fmt 0 差异）、`proposal.md`「明确不做」全表；Iteration 000 已交付成果零回退（ISS46 Float 臂 `4a355b3`、ISS47 describe 链侧信道 `fa41856`——全部在 `src/network/` 与 `tests/pg_extended_test.rs`，与本轮零文件交集）。
- Excluded scope: 语句层接线全部（0A000 解除、参与事务、COMMIT/ROLLBACK 组面、CLI 收口——Iteration 002 的 T8–T10）；调用方操作（003 的 T11–T13）；位点格式变更（D4 明确不变）；fsync 成本优化（proposal 明确不做）；旧二进制迁移机制（R4 如实呈现版本门槛）；`cross_db_dml_test` 拒绝用例改写（002 的 R3 行为变更）；网络协议面任何改动。

**Objective**

两阶段协议的持久化与判定面可用（Split signal 第一问交付）：`GroupPrepare 0x0B`/`GroupDecision 0x0C` 追加进入 WAL 格式（既有 `0x01`–`0x0A` 编码与语义零改动）；参与者恢复对已准备未决事务按主库 WAL 决议判定（commit → 重放补提交 / abort 与决议缺席 → 中性化 / 决议查询失败 → 显式失败点名组）；组协议三处持久化等待走检查通道（`write_batch` 失败上抛 `Err`，普通等待者维持 Ok）；未决组存在时该文件 checkpoint 跳过截断（位点格式不变）；语句无关协调者原语（入参 `Arc<Database>` + 事务 id）驱动两真实文件的协议级矩阵——S1 正常组提交、S2 四崩溃窗、S3 参与者单独重开决议查询、S4 主库不可读显式失败、S5 取消两态全绿；单文件行为不变（R12 协议级见证）。

**Investigation Facts**

- Starting point: 分支 `changes/ms60-cross-file-commit` @ `cce1530`（工作树干净）。Iteration 000 已完成并被接受（Cycle 000 T1 ISS46 Float 臂 `4a355b3` + rework Cycle 001 T2-R1 ISS47 describe 链侧信道 `fa41856`，`Review Result: accepted` 见 `iterations/000-initial/001-rework.md` :177）——其改动全部限于 `src/network/`（handler/connection/pg_protocol）与 `tests/pg_extended_test.rs`，与本轮 `src/wal/`、`src/transaction/`、`src/database.rs` 零交集，结论按 Iteration 沿用链直接引用。可沿用的验证基线（Iteration 000 Cycle 001 Act Response 当次真实运行 @ `fa41856`，产品代码与本 Cycle 起点一致——`cce1530` 仅含 change 文档提交）：`cargo test -j 2 --lib --bins -- --test-threads=1` = 540 passed / 0 failed / 1 ignored（lib 单元含 `src/wal/`、`src/transaction/`、`src/database.rs` 全部现有单元测试）；network 批六目标 10/14/11/6/3/5 全 0 failed；clippy all-targets 退出码 0（`pipeline.rs:301` 基线 1 条保留）。全量套件基线按 M19 分批另计（本轮收尾执行，见 Verification）。Linux x86_64（WSL2），cargo/rustc 1.99.1；构建一律 `-j 2`、测试一律 `-- --test-threads=1`（M19）。
- Current-State Evidence（全部 2026-11-29 本 Plan @ `cce1530` 逐文件实读；行号对应 `cce1530`）：

**WAL 记录格式（T3 落点，`src/wal/record.rs`）**

1. `WalRecordType` 枚举 :21-37（`repr(u8)`、Copy）：`Insert 0x01 … ColumnNarrowing 0x0A`（:36）——`ColumnNarrowing` 是最近一次「新类型追加」先例（MS37 Iter006/T6，枚举注释 :33-35 明示「新类型**追加**，既有 `0x01`–`0x09` 的编码与语义零改动」）。`TryFrom<u8>` 白名单 :39-57：`0x0A => ColumnNarrowing`（:53）、`_ => Err(WalError::InvalidRecordType(value))`（:54）——**未知类型显式失败即旧二进制版本门槛语义的载体**。
2. `WalRecord` 枚举 :60-110（derive `Debug, Clone, PartialEq, Eq`——String/Vec 字段兼容 Eq）：`ColumnNarrowing` 变体 :101-109。`record_type()` :114-127、`tx_id()` :130-143（**`Checkpoint` 返回 0** :137——非事务生命周期记录的先例，`GroupDecision` 沿用）。`serialize()` :148-164（`[type:1B][len:4B LE][data]`）、`deserialize()` :169-191、`serialize_with_lsn(lsn)` :198-213（`[lsn:8B LE][type:1B][len:4B LE][body][crc32:4B LE]`，CRC 对 `[lsn+type+len+body]` 计算）、`deserialize_with_lsn` :218-260——**类型检查在 CRC 校验之前**（:230 `try_from(buf[8])?` 先于 :241 CRC 比对）：未知类型帧在任何 CRC 之前即报 `InvalidRecordType`。
3. `serialize_data` :263-335 / `deserialize_data` :338-489 逐类型臂——`ColumnNarrowing` 臂 :321-331 / :457-487；载荷编码助手全部现成：`serialize_string`（2B LE len + UTF-8，:665-669）、`read_string`（:672-682）、`serialize_bytes`（4B LE len，:631-636）、小端 u64 直写（各臂）。`Display` :492-570（`ColumnNarrowing` 臂 :556-567）。
4. `WalError` :574-589：`IncompleteRecord` / `InvalidRecordType(u8)` / `InvalidUtf8` / `IoError(String)` / `ChecksumMismatch` / `AuthFailed` / `RedoFailed(String)`——T4 新变体追加于此。密封帧常量：`SEALED_FRAME_MAGIC 0xE1` :609、`SEALED_FRAME_OVERHEAD 41` :613、`wal_frame_aad` :617-622。
5. 既有守护测试：`record.rs` `#[cfg(test)]` :702-764（5 例）；`tests/wal_record_test.rs`（roundtrip/LSN-CRC/`test_invalid_record_type_error` :121——0xFF 拒绝见证）；`tests/wal_writer_test.rs`（明文帧字节断言 `plaintext_append_frame_bytes_unchanged` :447）。**T3 完成后这些测试不改一行**（字节级见证）。

**Reader 帧嗅探（T3 注释面，`src/wal/reader.rs`）**

6. `WalReader::open` :28-36（pub）；`open_with_cipher` :40-47（`pub(crate)` + `#[cfg(feature = "crypto")]`——T4 决议查询解封主库 WAL 的入口）。`read_next_with_lsn` :67-129 格式判别：歧义判定谓词是 `WalRecordType::try_from(peek_buf[0]).is_ok()`（:93）——**随白名单自动认识 0x0B/0x0C，嗅探逻辑零改动**；歧义偏移先按新格式解析、以 CRC32 为接受判据、失败 seek 回退旧格式（:101-111）。:62-66 注释「合法 type 值域 (0x01-0x09)」已对 0x0A 过期——T3 随表更新（仅注释，非阻塞，design D7 明示）。密封帧 :84-87 + `read_sealed_frame` :162-199（`0xE1` 信封 → `decode_unsealed_frame` :266-280，内层 LSN 与信封不一致 → `AuthFailed`）。`read_all_with_lsn` :213-219（T4 决议查询复用：完整扫描 Ok / 中途错误 Err 的天然判据）。
7. `writer.rs`：`write_batch` :300-338（逐帧 `serialize_with_lsn(lsn)` → 密封（同 key 时 `seal_wal_frame` :344-359，+41B）→ `write_all` → 一次性 `sync_all` :325-326——**当前不消费任何 IoFailPoint**）；`fsync` :163-181（`WalFsync` 当前唯一消费点 :167-169，生产调用仅 checkpoint 步骤 3）；`framed_len` :113-119（密封 +41B 的 LSN 记账，`flush_locked` :384-388 消费）。`IoFailPoint` 枚举 `src/storage/file_storage.rs` :109-115（`DataWrite` / `WalFsync`，「数据页写入与 WAL fsync 各自独立判定」）；`consume_io_failpoint` :126-133（一次消费、同型判定）；`Database::arm_io_failure`（`src/database.rs:1215-1217`，pub，per-Database 独立单元——附加库实例 arm 不波及主库，:1209-1214 注释）。

**提交等待通道（T5 落点，`src/wal/buffer.rs`）**

8. `CommitWaiter` :27-38：`notify: Arc<Notify>` + 诊断归属（`slot`/`stage_id`/`notified_at`/`flush_was_idle`）——**无结果槽**。`append_commit_and_wait(tx_id)` :141-196：flush_gate 下登记（:148-175，keyed by tx_id 入 `commit_waiters: Mutex<HashMap<u64, CommitWaiter>>` :57）→ `flush_notify` 唤醒刷盘循环 → `notified().await` → **恒返回 `Ok(())`**（:195）。
9. `flush_locked` :336-426（调用方持 flush_gate）：取走全部缓冲记录与 pending tx（:342-359，**取走后写失败不回灌**——失败即整批丢弃）→ 取走本批等待者（:362-371）→ 按文件偏移计算 LSN（:377-389）→ `write_batch` 失败仅留注释空臂「Log error but don't panic」(:393-401) → 回写 Io/Schedule（:407-421，先回写后唤醒）→ 逐等待者 `notify_one`（:423-425）。**T5 的失败结果回写点即 :393-421 区间**。`session_gate` :64-67/:109-111（刷盘路径不取会话闸门）；`quiesce_for_checkpoint` :260-269 / `resume_after_checkpoint` :273-279 / `shutdown` :282-300。既有单元测试 :439-664（quiesce/pause/shutdown/并发 do_flush/`commit_id_is_queued_on_the_channel` :625）。

**恢复分类与重放（T4 落点，`src/wal/recovery.rs`）**

10. `RecoveryResult` :22-38（`committed/aborted/uncommitted_tx_ids`、`redo_count`、`checkpoint_tx_watermark`、`wal_had_tx_records`）。`full_recover_inner` :722-902 主序：位点消费与 `redo_from`（:738-754）→ `read_all_with_lsn` 全量读（:756-760）→ `wal_had_tx_records`（:765-767）→ **Step 1 分类循环 :776-807**（match 臂：BeginTxn/Commit|CommitTxn/Abort|AbortTxn/Insert|Update|Delete/ColumnNarrowing，**`GroupPrepare`/`GroupDecision` 落 `_ => {}` 被忽略** :805）→ uncommitted = all − committed − aborted（:809-814）→ **Step 1.5 窄化意图发布 :816-847**（只发布 `committed_tx_ids` 内的意图）→ **Step 2 `will_redo` 判定与重放 :857-877**（`committed ∩ lsn >= redo_from`；D10 门控——有重放时三臂 B-Tree 自由、`old_row_id` 由磁盘版本多映射派生）→ tail 写回 :881-883 → **Step 3 `mark_uncommitted_aborted` :886**（:1723-1847——uncommitted 集内版本的 `mark_aborted()` 修复，未提交中性化的载体）→ **Step 4 `rebuild_pk_indexes` :890-892**（redo_count > 0 时）。**T4 决议判定的插入位：:814 之后、:816（窄化发布）之前**——补提交事务须先入 `committed_tx_ids`，窄化发布、`will_redo`、重放、tail、重建才会覆盖它。
11. 位点与重放门控交互（design D15 首条已记录）：T6 门控保住未决组的准备/决议记录不被截断；补提交事务的数据记录若在位点之后（`lsn >= redo_from`）走重放，位点之前（checkpoint 已刷脏页）天然跳过——`lsn >= redo_from` 门控逐字节沿用，无新机制。
12. 既有守护：`mark_uncommitted_aborted` 无 uncommitted 时直接返回（:1728-1730，clean 打开零变化）；恢复错误显式化（K05——redo 失败 `RedoFailed` 不静默 :967-976）；`tests/recovery_test.rs`、`tests/wal_integration_test.rs`（`Database::open` 夹具先例 :11）、`tests/ddl_crash_recovery_test.rs`（`drop(db)` 不 close 模拟崩溃 → 重开的先例 :61）。

**checkpoint 与门控点（T6 落点，`src/wal/checkpoint.rs` + `src/database.rs`）**

13. `CheckpointManager::checkpoint` 九步 :296-385：零工作守卫三条件（:304-318——`pending_wal_at_open` ∧ `get_write_count()==0` ∧ 无脏页）→ 1 LSN 捕获 :321 → 1b 水位 :324 → 2 `flush_all` :335 → 3 `fsync` :350 → 5 写位点 :359（`write_checkpoint_site` :225-260——**24B 明文 / 56B `RTs1` 密封，格式本轮不变**）→ 6 追加 Checkpoint 记录 :362-363 → 7 `rewrite_truncate(lsn)` :366（`writer.rs:207-246`——位点前记录物理丢弃的机制根源）→ 8 位点置 0 :374 → 9/9b 计数归零 :377-382。
14. `Database::checkpoint_under_session_gate` :1178-1207：manager 缺席早退（:1179-1181）→ 会话闸门（:1182-1186）→ 回收 :1190 → 窄化发布 :1198 → `quiesce` :1199-1201 → 九步 :1202-1206。三个消费点同路：`close()` :1122-1128、显式 `checkpoint()` :1158-1168（`ResumeOnDrop` :1224-1251 守卫取消安全）、`maybe_auto_checkpoint` :929-955（提交边界字节水位触发）——**T6 门控插在 :1198 之后、:1199 quiesce 之前，三个消费点自动同门控**（tasks.md T6「自动水位 checkpoint 同门控」）。`Database::path()` :389（pub——准备记录的 `primary_path` 来源）；`Database` pub 字段 :175-191（`buffer_pool`/`table_manager`/`transaction_manager`/`wal_writer`/`wal_buffer`/`checkpoint_manager` 全 pub——协调者原语的取用面）。`#[cfg(test)]` 模块 :1388（T6 门控单元测试落点）。

**事务面与测试缝（T7 落点，`src/transaction/`）**

15. `TransactionManager`（`src/transaction/manager.rs`）：`begin` :87-103（分配 tx id + `BeginTxn` 追加 + 入活跃集 + 快照）；`commit` :110-150——会话闸门内 `append(CommitTxn)` :133 + `append_commit_and_wait` :134 → `commit_mark_versions` :138（:308-323，逐版本 `write_commit_tx_id` + `clear_all_visible`）→ 出活跃集 :141-144；`abort_by_id` :176-201（`AbortTxn` 追加 :184 + `abort_cleanup_versions` :188 索引还原/墓碑 + 出活跃集 :192-195）——**R2 取消联动「既有中止路径」的落点**；`commit_by_id` :297-305（仅出活跃集）；`tx_version_tables` :258、`active_transactions` :227、`current_tx_id` :283、`advance_past` :292。`Transaction::id()` :41。`src/transaction/mod.rs` 现有子模块清单（error/manager/row_lock/session/snapshot/tx_id/version_chain）——**T7 新组模块并列追加并 `pub` 导出**（`src/lib.rs` :16 `pub mod transaction`，集成测试可达）。
16. 测试缝（design D11 已核实的 pub 面）：任一 `Database` 实例 `begin()`（`database.rs:795`）+ `execute_in_tx(sql, &tx)`（:1035）产生未决写入（版本登记走该实例自身 `TransactionManager::record_version` :236）；`Database::path()` :389 提供准备记录的 `primary_path`；两个真实文件各自 `Database::open`（互不相干的 flock——`FileStorage` advisory 锁随 FD 释放，`tests/ddl_crash_recovery_test.rs` `drop(db)` 重开先例成立）；受控暂停点先例 `src/executor/ddl_commit_window.rs` :1-88（static `ARMED` 按 db 路径索引 :24、`CommitWindowGate{reached, release}` :31-54、`arm_*` 一次布防 :57-67、消费即摘除的一次性语义 :70-88、默认不生效、不携带运行身份；测试侧用法 `tests/ddl_layout_publication_test.rs` :19/:35）。
17. 协议原语可直接组装的既有面：参与者提交 = 该实例 WAL `append(CommitTxn)` + `append_and_wait_checked`（T5 新面）+ `transaction_manager.commit_mark_versions(tx_id, pool)` :308 + `commit_by_id(tx_id)` :297；参与者回滚 = `abort_by_id` :176（R2 点名的既有中止路径）；组记录落册 = T6 的 per-db 未决组集合登记面。会话闸门是否由组协议等待持有为非实质（T6 的未决组门控已保证等待窗口内该文件 checkpoint 整体跳过，:14 条的插入位先于 quiesce）。

**全量回归配方（M19 runbook `.agents/runbooks/m19-batched-full-regression.md`）**

18. 等分批次规则（runbook 定形）：目标清单 = `ls tests/*.rs | sort` 实际输出（**规划时点 174 个文件**）；`--lib --bins` 单独成一批；文件批数 B = ceil(N/12)，前 (B×12−N) 批各 11 个文件、其余各 12 个（每批 8–12 区间内）；规划时点 N=174 → B=15：6 批 × 11 + 9 批 × 12 = 174，加 lib/bins 批共 **16 批**。T4/T7 各新增一个集成测试文件后执行时点 N≈176 → 4 批 × 11 + 11 批 × 12——**批切分以 Act 执行时点的实际 `ls tests/*.rs | sort` 输出为准重算**，不沿用本文件数字。批内 `--test-threads=1`、`-j 2`、批间严格串行、逐批记录退出码与 passed/failed 计数（一步管道只计数不判定）；全量结论 = 每批各自 0 failed。

**Code and Critical Path**

T3：`src/wal/record.rs` 一处追加面（枚举 + 白名单 + 两变体 + serialize_data/deserialize_data 两臂 + record_type/tx_id/Display + 模块文档 :6-15 类型清单）+ `src/wal/reader.rs` :62-66 注释同步。数据流：`serialize_with_lsn` →（密封）→ `read_next_with_lsn` → `deserialize_with_lsn` → 恢复分类。嗅探谓词 :93 随白名单自动认识新类型，零改动。

T4：`src/wal/recovery.rs::full_recover_inner`——分类循环新增 `GroupPrepare`/`GroupDecision` 登记臂；:814 与 :816 之间插入决议判定段（uncommitted ∩ prepared → 逐组决议查询 → 分流）；决议查询 = `WalReader::open[_with_cipher](primary_path.with_extension("wal"))` 全量 `read_all_with_lsn`，按 group_id 找 `GroupDecision`。`WalError` 新变体（record.rs :574-589）承载查询失败。

T5：`src/wal/writer.rs::write_batch` 顶部消费共享失败单元的 `WalFsync`（一次消费、整批失败、零字节落盘——S10 自愈分支要求失败记录真缺席）；`src/wal/buffer.rs` `CommitWaiter` 增结果槽 + `flush_locked` :393-421 区间按本次 `write_batch` 实际结果回写 + 新公开检查等待方法（形如 `append_and_wait_checked(&self, record, wait_key)`——登记/唤醒与 `append_commit_and_wait` 同构，唤醒后回读结果槽）。

T6：`src/database.rs` 增 per-db 未决组集合字段（`Mutex<HashSet<u64>>` 形态，D4）+ `pub(crate)` 登记/注销面（T7 原语消费）+ `checkpoint_under_session_gate` :1198 之后插入门控检查（集合非空 → 跳过 quiesce 与九步、直接 `Ok(())`）。`src/wal/checkpoint.rs` 零改动。

T7：`src/transaction/` 新模块（组注册表、组 id 单调分配 A13、prepare/decide/commit/unwind 原语、未决组集合维护、取消守卫与决议后分离阶段）+ 两枚受控暂停点（组准备持久后/决议前、决议持久后/参与者提交前——`ddl_commit_window.rs` 形态）+ `tests/group_commit_protocol_test.rs` 集成矩阵 + `tests/group_recovery_test.rs`（T4 建，T7 复用夹具）。

**R4/D8 决议缺席语义裁定（Plan 级解释注记，供 Review 对照）**

R4 失败子句「主库 WAL 不可读**或无该组决议** → 打开显式失败」与 D8 失败子句「主库 WAL 不可读/**无该组记录** → 显式错误」的字面读法（干净扫描且无决议 → 显式失败）与同 proposal 的验收场景直接冲突：S2 崩溃窗二「准备已落决议未落 → 全体不生效」与 S3 边界「主库尚无决议（主库自身崩溃更早）→ 中止」都要求**干净扫描且无决议 → 中性化成功打开**——字面读法下这两窗的验收不可实现。按 S2/S3/S4 + A12（失败面 = 「主库 WAL 文件缺失/损坏/认证失败」）与 D8 自身中句「找到 abort 或无决议 → 既有中性化」裁定实施语义：**决议查询完整扫描成功 → 有决议按 verdict（commit → 补提交 / abort → 中性化）、无决议 → 中性化；扫描失败（文件缺失、打开/读取 I/O 错误、帧损坏 `ChecksumMismatch`/`IncompleteRecord`、密封 `AuthFailed`）→ 新显式 `WalError` 变体点名组 id 与主库路径**。这不是设计修订——是 D8 两子句间的消歧，权威 = 同 proposal 的 S2/S3/S4/A12 与 D8 中句。字面读法覆盖的真实风险窗（主库会话内组已全部解决、位点越过决议后被新会话 checkpoint 截断，参与者此后才重开）在本 Iteration 协议级矩阵中不可达（协调者原语在组终局前维持主库未决登记，T6 门控阻止截断），其跨会话残留风险按 D15 语义如实存在，留给语句层 Iteration 002 的会话收口消除。

**D7 载荷字节布局细化（Plan 级细化，供 Review 对照）**

D7 固定了载荷字段但未定清单定界编码。按既有编码约定（`serialize_bytes` 4B 长度前缀 :631-636）细化，`[tx_id: u64]…` 清单前置 **u32 LE 计数前缀**：

- `GroupPrepare = 0x0B`，body = `group_id: u64 LE` + `tx_id: u64 LE` + `primary_path_len: u16 LE` + `primary_path UTF-8`（`serialize_string`/`read_string` 同构）。
- `GroupDecision = 0x0C`，body = `group_id: u64 LE` + `verdict: u8`（1=commit, 2=abort）+ `participant_count: u32 LE` + `participant_count × (tx_id: u64 LE)` + `timestamp: u64 LE`（body 总长 = 21 + 8×count）。

两记录均经既有 `serialize_with_lsn` 帧封装（`[lsn 8B][type 1B][len 4B][body][crc32 4B]`）与所在文件密封帧策略落地。`GroupDecision.tx_id()` 返回 0（`Checkpoint` :137 先例——非事务生命周期记录）。

**Implementation Guidance**

- 实施顺序：T3 → T4 → T5 → T6 → T7（T4/T6 依赖 T3 的变体面；T7 依赖全部前序）。每任务先立 RED 再实现（形态见各 First test）；T5 的 stub-RED 形态（新方法以现状语义空转 → 断言失败即 RED）与 T6/T7 同型。
- T5 失败注入机制：沿用共享 `IoFailPointSlot` 与 `WalFsync` 变体（不新增变体）——`write_batch` 在其 `spawn_blocking` 闭包**任何字节写入之前**消费（一次消费、整批失败、零字节落盘）：失败记录真缺席是 S10「决议后参与者刷盘失败 → 恢复补提交」自愈分支可达的前提（若仅在 `sync_all` 前消费，字节已进页缓存、恢复会看到本地提交，自愈分支被绕过）。`WalWriter::fsync` 的既有消费点 :167-169 不动；S9/S10 按 proposal 原文以 `IoFailPoint::WalFsync` 注入。生产路径无人 arm，注入面默认惰性（MS33 T2.1 先例）。
- T7 协调者流程形态：commit 原语两段——**决议前段**（逐参与者 `GroupPrepare` 追加 + 检查等待 + 主库 `GroupDecision(commit)` 追加 + 检查等待）持取消守卫（`ResumeOnDrop` 先例 database.rs:1224——守卫 Drop 时 spawn unwind：逐参与者 `abort_by_id` + 主库同 + 清册；不写 `GroupDecision(abort)`——R2 机制文「既有中止路径——`AbortTxn` 记录」即全部落盘痕迹，本地 `AbortTxn` 使恢复分类直接判中止、无决议查询）；**决议后段**（逐参与者 `CommitTxn` 追加 + 检查等待 + `commit_mark_versions` + `commit_by_id` + 出册）在决议持久化完成后**分离驱动**（detached task——外部 future 丢弃不取消，S5 决议后丢弃 → 提交完成）。未决组登记先于准备记录追加、注销后于终局记录持久（先落册后落记录，堵住「准备记录已落而门控未生效」的截断窗口）。S2 窗三与 S10 合用同一确定性形态：决议持久后对某参与者 arm `WalFsync` → 其 `CommitTxn` 批失败（字节缺席）→ 丢句柄 → 重开自愈。
- S5 取消测试的同步：unwind/分离段的完成必须可观察（轮询 `active_transactions` 清空、WAL 出现终局记录、或暂停点句柄 + 完成锚点），具体同步原语留给 Act。
- 暂停点模块形态沿 `ddl_commit_window.rs` 逐条对应（按主库 db 路径索引布防、`reached()`/`release()`、一次消费）；两枚点位各自独立命名。
- 加密路径：T4 决议查询用打开密钥（`full_recover_inner` 已持有 `cipher` 参数 :726）→ `WalReader::open_with_cipher`（reader.rs:40）；T3 密封帧 roundtrip 沿 `tests/wal_writer_test.rs::sealed_frame_hides_payload_and_legacy_frame_still_parses` :390 夹具形态（`#[cfg(feature = "crypto")]`）。
- 留给 Act 的非实质选择：新 `WalError` 变体命名（语义钉死：点名组 id + 主库路径）；检查等待方法与 T6 登记面的具体签名；协调者模块与原语的命名拆分（`src/transaction/group.rs` 形态）；测试内同步原语与轮询形态；` WalRecord` 新变体字段命名。

**Task Definitions**

### T3: WAL 组记录类型与 reader 白名单

- Requirement/Scenario: R4 / S2（格式面）
- Depends on: None
- Targets: `src/wal/record.rs`（`WalRecordType` 增 `GroupPrepare = 0x0B`/`GroupDecision = 0x0C`；`TryFrom` 白名单；`WalRecord` 增两变体（字段按 D7 细化布局）；`serialize_data`/`deserialize_data` 两臂；`record_type`/`tx_id`/`Display` 同步；模块文档 :6-15 类型清单追加）；`src/wal/reader.rs`（:62-66 值域注释随表更新，仅注释）；`src/wal/record.rs` `#[cfg(test)]` 新增单元测试；`tests/wal_record_test.rs` 新增 roundtrip 用例
- Current behavior: 类型表 `0x01`–`0x0A`；`0x0B`+ 帧 → `WalError::InvalidRecordType`（:54，try_from 先于 CRC :230/:241）；`ColumnNarrowing 0x0A` 是追加先例。
- Required behavior: 两新类型按「D7 载荷字节布局细化」节编码/解码 roundtrip 正确（明文帧、LSN+CRC 帧、加密密封帧三路径——密封沿 `SEALED_FRAME_MAGIC` 信封 + 内层 LSN 一致性 :266-280）；`GroupDecision.tx_id()` 返回 0；`0x0D`+ 与旧二进制视角的 `0x0B`/`0x0C` 仍 `InvalidRecordType`（版本门槛语义不变）；既有 `0x01`–`0x0A` 编码与语义零改动（字节级见证：既有 `record.rs` 5 例与 `tests/wal_record_test.rs`、`tests/wal_writer_test.rs` 全部不改一行继续 GREEN）；reader 嗅探（:93 谓词）对新类型零改动即正确识别。
- Preserve: `ColumnNarrowing` 编码零改动（枚举 :36、变体 :101-109、两臂 :321-331/:457-487、Display :556-567）；`WalError` 既有七变体语义不变；帧格式（13B 头 + CRC）不变；`deserialize_with_lsn` 的检查次序（type 先于 CRC）不变。
- Forbidden: 修改既有类型任何臂或字节；改 `TryFrom` 对 `0x0D`+ 的拒绝；为嗅探增加特判（谓词 :93 已覆盖）；动 `reader.rs` 嗅探逻辑（仅注释）。
- First test: `src/wal/record.rs` `#[cfg(test)]` 新增字节级 RED 用例（crate 内可构造帧与算 CRC）：按细化布局手工拼 `GroupPrepare`/`GroupDecision` 帧（如 body = `07 00..` + `2A 00..` + `04 00` + `"m.db"`，LSN 取定值、CRC 用 `crc32fast::hash` 现算）→ `WalRecord::deserialize_with_lsn` → 断言成功且 `record_type() as u8 == 0x0B`/`0x0C`、`tx_id()` 为预期值、重序列化与原帧逐字节相等——**不引用新变体名即编译成立**。命令 `cargo test -j 2 --lib -- --test-threads=1`：现状 RED（`Err(InvalidRecordType(0x0B))` → 断言失败），既有 5 例 GREEN。变体级 roundtrip（构造枚举值比对）随实现同批补入。
- GREEN condition: 同命令新增用例全 GREEN、既有单元零回退；`cargo test -j 2 --test wal_record_test --test wal_writer_test -- --test-threads=1` 全 0 failed 且文件零改动；（crypto 特性在位时）密封 roundtrip GREEN。
- Verification: 见下方 Verification 表 T3 行。
- Stop when: 细化布局与 `serialize_string`/`serialize_with_lsn` 实际行为冲突（帧拼不出来或 roundtrip 不等）；reader 嗅探对 0x0B/0x0C 偏移出现误判（:93 谓词调查有误）；需要改既有类型臂才能通过。

### T4: 恢复决议判定

- Requirement/Scenario: R4 / S2、S3、S4
- Depends on: T3
- Targets: `src/wal/recovery.rs::full_recover_inner`（分类循环 :788-807 增两登记臂；:814 与 :816 之间插入决议判定段）；`src/wal/record.rs` `WalError` 新变体（:574-589，语义：点名组 id 与主库路径）；`tests/group_recovery_test.rs` 新集成测试文件（主矩阵）；`src/wal/recovery.rs` `#[cfg(test)]` 为可选单元落位（该文件现无测试模块，tasks.md T4 摘要提及——是否新建由 Act 按用例归属定，非实质）
- Current behavior: `GroupPrepare`/`GroupDecision` 落分类循环 `_ => {}`（:805）被忽略；uncommitted（:809-814）一律 `mark_uncommitted_aborted` 中性化；主库 WAL 不可读时参与者恢复不受影响（无查询）。
- Required behavior: 「D7 细化」+「R4/D8 语义裁定」两节全分支——(a) 分类循环登记 prepared 映射 `tx_id → (group_id, primary_path)`（`GroupDecision` 臂主库自身分类不需动作）；(b) uncommitted ∩ prepared 逐组决议查询：直读主库 WAL 文件全量帧（`read_all_with_lsn`，不打开主库 `Database`、不取其锁），按 group_id 找 `GroupDecision`——verdict commit → 该事务并入 `committed_tx_ids` 且移出 uncommitted（后续窄化发布/will_redo/重放/tail 写回/索引重建按既有机制覆盖它）；verdict abort 或扫描成功无决议 → 既有中性化（留在 uncommitted 走 `mark_uncommitted_aborted`）；(c) 查询失败（主库 WAL 文件缺失、打开/读取 I/O 错误、`ChecksumMismatch`/`IncompleteRecord` 帧损坏、密封 `AuthFailed`）→ 新显式 `WalError` 变体点名组 id 与主库路径，打开失败（不静默单边判定）；(d) 加密库用打开密钥解封主库 WAL（`open_with_cipher`）；(e) 无准备记录的事务行为逐字节不变（不触发决议查询——R12 见证用例）。
- Preserve: `redo_from` 门控、`will_redo` 判定、位置寻址重放、`persist_replayed_tails`、`mark_uncommitted_aborted`（:1723-1847 全语义）、`rebuild_pk_indexes`、窄化发布时序（:816-847）与 MS37 先例不变；`RecoveryResult` 既有字段语义不变（决议补提交的事务计入 `committed_tx_ids`/`redo_count` 属既有字段既有语义）；K05 显式失败语义不变。
- Forbidden: 改重放三臂或索引重建逻辑；给 `RecoveryResult` 加字段；决议查询打开主库 `Database` 实例或取其锁（直读文件——S4 边界）；对无准备记录事务触发查询；静默吞掉扫描错误。
- First test: `tests/group_recovery_test.rs` 新增（T3 已在位，变体可构造）：临时目录建两文件——参与者 db 手写 WAL（`WalWriter::write_batch`：`BeginTxn{tx}` + `Insert{tx, …}` + `GroupPrepare{tx, group 7, primary_path}`，无 `CommitTxn`）+ 主库 db 手写 WAL（`GroupDecision{group 7, commit, [tx]}`）；主库不 open → `Database::open(参与者)` → 查询该行可见 → **现状 RED**（`_ => {}` 忽略 → 行不可见）。同文件补四分支用例：verdict abort → 不可见；主库 WAL 无决议记录 → 不可见（中性化）；主库 WAL 文件缺失 → open 返回 `Err` 且错误串含组 id 与主库路径；无准备记录的普通未提交事务 → 不可见且 open 成功（R12 见证）。
- GREEN condition: 同命令全 GREEN；`cargo test -j 2 --test recovery_test --test wal_integration_test -- --test-threads=1` 既有恢复面零回退；lib 批既有单元零回退。
- Verification: 见下方 Verification 表 T4 行。
- Stop when: 决议判定段无法插在 :814/:816 之间而不破坏窄化发布时序（调查有误）；补提交事务未进入重放/重建（`will_redo`/门控交互与 D15 记载不符）；主库 WAL 密封且密钥不同源时的错误形态无法归入新变体语义。

### T5: 检查等待通道（write_batch 失败上抛，协议专用）

- Requirement/Scenario: R6 / S9、S10
- Depends on: None
- Targets: `src/wal/writer.rs::write_batch`（:300-338 闭包顶部消费共享失败单元 `WalFsync`——任何字节写入前）；`src/wal/buffer.rs`（`CommitWaiter` :27-38 增结果槽；`flush_locked` :393-421 区间按本次 `write_batch` 实际结果回写；新公开检查等待方法，形如 `append_and_wait_checked(&self, record: WalRecord, wait_key: u64) -> Result<(), WalError>`）；`src/wal/buffer.rs` `#[cfg(test)]` 新增单元测试
- Current behavior: `write_batch` 不消费任何 failpoint（armed `WalFsync` 对其无效）；`append_commit_and_wait` 恒 `Ok`（:195）；`flush_locked` 失败空臂 :393-401、等待者无条件唤醒。
- Required behavior: (a) armed `WalFsync` → 该次 `write_batch` 整批失败、零字节落盘（一次消费语义同 :126-133）；(b) 检查等待者按本次 `write_batch` 实际结果得 `Ok`/`Err`（失败含被丢弃整批——等待者拿到 `Err` 而非悬挂或假 Ok）；(c) 既有 `append_commit_and_wait` 与普通等待者行为逐字节不变（失败仍 Ok——R6/SNAPSHOT 既有承诺）；(d) 混合批失败（D15 第三条）：同一刷盘批内普通等待者 `Ok`、检查等待者 `Err`；(e) 检查等待的登记/唤醒时序与诊断回写沿用 `append_commit_and_wait` 既有结构（先回写后唤醒 :407-425 不变）。
- Preserve: `CommitWaiter` 既有诊断字段与 MS44 Iter002 记账语义（Lock/Queue/Io/Schedule）不变；Group Commit 合并行为不变；`flush_gate`/`session_gate` 语义不变；`write_batch` 成功路径字节不变；`WalWriter::fsync` 消费点 :167-169 不动；buffer.rs 既有 9 例单元测试不改一行。
- Forbidden: 普通提交路径任何可观察变化；失败后回灌缓冲（现状整批丢弃是 D9 明示前提）；新增 IoFailPoint 变体（复用 `WalFsync`）；结果槽进 JSON/诊断输出。
- First test: `src/wal/buffer.rs` `#[cfg(test)]` 两段 RED——(RED-a) `WalWriter::open_with_io_failpoint`（pub(crate)，单元测试可达）挂共享单元 + arm `WalFsync` → `append(BeginTxn)` → `append_commit_and_wait` → `Ok`（不变性见证，现状 GREEN）→ `WalReader::read_all` 断言记录**缺席** → 现状 RED（:300 现不消费 → 记录在盘）；(RED-b) 新检查方法以现状语义 stub（登记+唤醒+恒 `Ok`）后：armed `WalFsync` → `append_and_wait_checked` → 断言 `Err` → RED（stub 恒 `Ok`）。命令 `cargo test -j 2 --lib -- --test-threads=1`。
- GREEN condition: 同命令：RED-a 转绿（记录缺席）+ RED-b 转绿（`Err`）+ 混合批用例（普通 Ok + 检查 Err）+ 未 arm 时检查等待 `Ok`（成功路径见证）；既有 9 例零回退；`cargo test -j 2 --test wal_buffer_test -- --test-threads=1` 零回退。
- Verification: 见下方 Verification 表 T5 行。
- Stop when: 结果槽回写与 MS44 诊断记账在 :407-421 无法共存（调查有误）；检查等待与 `flush_gate` 出现死锁形态；失败整批丢弃语义与 D9 记载冲突（需要回灌才能正确）。

### T6: checkpoint 组门控

- Requirement/Scenario: R5 / S8
- Depends on: T3（tasks.md Map 依赖行；实际新面为 per-db 未决组集合与门控检查）
- Targets: `src/database.rs`（`Database` 增 per-db 未决组集合字段——`Mutex<HashSet<u64>>` 形态（D4）+ `pub(crate)` 登记/注销面（T7 原语消费）；`checkpoint_under_session_gate` :1198 之后、:1199 `quiesce` 之前插入门控检查）；`src/database.rs` `#[cfg(test)]`（:1388 模块）新增门控单元测试
- Current behavior: checkpoint 无组概念；九步重写截断位点前记录（`rewrite_truncate` :366/:207-246）；三个消费点（`close` :1122 / `checkpoint` :1158 / `maybe_auto_checkpoint` :929）同走 `checkpoint_under_session_gate`。
- Required behavior: 未决组集合非空 → 跳过 `quiesce` 与九步（整体跳过——S8 判据「位点不动或整体跳过」，WAL 与位点文件字节不动，准备/决议记录物理保留）；集合空 → 既有行为逐字节不变（回收 :1190 与窄化发布 :1198 照常先行）；`maybe_auto_checkpoint` 与 `close()` 经同一点自动同门控；位点文件格式（24B/56B）不变；登记面语义：登记幂等、注销存在即删（T7 按「先落册后落记录、终局持久后出册」消费）。
- Preserve: 零工作守卫三条件（:304-318）、`ResumeOnDrop`（:1224-1251）、回收先于 checkpoint 顺序、窄化发布先于截断（:1191-1198 注释语义）、`checkpoint.rs` 全文件零改动、`rewrite_truncate` 机制不动。
- Forbidden: 动 `src/wal/checkpoint.rs`；动位点格式；给集合落盘或进位点（A4——会话内内存集合）；门控绕过回收/窄化发布的既有前序。
- First test: `src/database.rs` `#[cfg(test)]` RED 用例：`Database::open` 临时库 → 建表插入（产生 WAL 记录与位点前提交）→ 经登记面登记一个组 id → `db.checkpoint()` → 断言 WAL 文件长度不减、位点文件内容不变（记录保留）→ **现状 RED**（无门控 → 九步截断）→ 注销 → 再 `checkpoint()` → 断言截断发生（既有行为见证）。命令 `cargo test -j 2 --lib -- --test-threads=1`。
- GREEN condition: 同命令两段全 GREEN；`cargo test -j 2 --test checkpoint_test --test checkpoint_skip_test --test checkpoint_command_test --test checkpoint_redo_reduction_test --test wal_auto_checkpoint_test -- --test-threads=1` 既有 checkpoint 面零回退（含位点格式与零工作守卫见证）。
- Verification: 见下方 Verification 表 T6 行。
- Stop when: 门控插入点无法同时满足「回收/窄化发布照常先行」与「quiesce 跳过」（:1178-1207 结构调查有误）；`maybe_auto_checkpoint` 的 R3 顺延条件与门控出现交互死锁。

### T7: 协调者骨架与协议级崩溃/取消矩阵

- Requirement/Scenario: R1、R2 / S1–S5、S17（S17 由既有 `index_write_atomicity_test` 随全量批见证）
- Depends on: T3、T4、T5、T6
- Targets: `src/transaction/` 新组模块（`src/transaction/mod.rs` `pub` 导出；组注册表、组 id 会话内单调分配（A13）、`prepare`/`decide`/`commit_group`/`unwind` 原语、per-db 未决组集合维护（消费 T6 登记面）、取消守卫与决议后分离段）；`src/transaction/` 内两枚受控暂停点（组准备持久后/决议前、决议持久后/参与者提交前——`ddl_commit_window.rs` :1-88 形态，按主库 db 路径布防、一次消费、默认不生效）；`tests/group_commit_protocol_test.rs` 新集成测试文件
- Current behavior: 无组概念（`src/transaction/` 现有七子模块均无组面）。
- Required behavior: 原语语句无关（入参 `Arc<Database>` + 已开启事务 id，design D11）；S1 协议级两文件组提交全链——主库+参与者各自 `begin`/`execute_in_tx` 写入 → `commit_group` → 两行重开可见，主库 WAL 含 `GroupDecision(commit)`、两文件各含 `GroupPrepare` 与各自 `CommitTxn`（`WalReader` 直读断言）；S2 四崩溃窗（窗一：准备批失败注入/纯未提交 → 全体不生效；窗二：暂停点一 + 丢弃提交 future → unwind 全员 `AbortTxn` → 丢句柄重开 → 全体不生效；窗三：决议持久后参与者提交批失败注入（S10 形态）→ 丢句柄重开 → 全体生效含补提交；窗四：全提交后 → 全体生效）；S3 决议已落后仅重开参与者（主库不 open）→ 补提交行可见、索引重建完成（`redo_count > 0` 形态）；S4 主库 WAL 缺失/损坏 → 参与者打开显式失败点名组 id 与主库路径；S5 取消两态（决议前丢弃 → 全体回滚、会话继续可用；决议后丢弃 → 分离段完成提交、重开全体生效）；R12 协议级见证（单文件事务 `commit` 不建组不写组记录——既有提交路径逐字节不变见证用例）；暂停点仅在测试布防下生效。
- Preserve: 单文件事务（无注册参与者）不建组、不写组记录；T3–T6 全部成果零回退；tx-id 空间按库独立（原语不跨库传递 tx id——D10 禁令的协议级对应）；暂停点不携带运行身份；既有 abort 路径（`abort_by_id` :176-201）为 unwind 唯一回滚机制。
- Forbidden: 原语触碰语句层（pipeline/parser）；写第三种组记录类型；unwind 写 `GroupDecision(abort)`（R2 机制文=既有中止路径）；跨会话持久组注册表（A13 内存单调）；决议后段可被外部 future 取消（S5 合同违反）；新身份机制或判定层。
- First test: `tests/group_commit_protocol_test.rs` 新增 S1 用例（调用计划 API：协调者 `new` → 两文件 open/begin/`execute_in_tx` INSERT → `commit_group(primary, participants)` → 重开两库断言行可见 + WAL 记录断言）：实现以最小脚手架先立（模块与注册面编译通过、`commit_group` 空转返回 Ok）→ S1 断言失败即 **RED** → 实现两段流程 → GREEN。命令 `cargo test -j 2 --test group_commit_protocol_test -- --test-threads=1`。
- GREEN condition: 同命令 S1–S5 全 GREEN（S2 四窗 + S3 + S4 + S5 两态 + R12 见证）；`cargo test -j 2 --test group_recovery_test --test explicit_tx_test --test statement_cancellation_test --test index_write_atomicity_test -- --test-threads=1` 全 0 failed（T4 面零回退 + 取消/原子性既有面见证）。
- Verification: 见下方 Verification 表 T7 行。
- Stop when: 分离段无法在决议持久后脱离外部 future 存活（tokio 结构与 S5 合同冲突——返回 Plan）；unwind 需要写第三种记录或改既有 abort 路径才能满足 R2；暂停点形态需要运行身份才能路径限定（与先例冲突）。

**Invariants**

- 版本门槛语义不变：`0x0D`+ 与旧二进制视角的新类型一律 `InvalidRecordType` 显式失败（recovery.rs 全量分类对未知类型失败——D15 如实呈现，不建迁移）；新代码不得弱化该拒绝。
- 既有 `0x01`–`0x0A` 编码与语义零改动：`ColumnNarrowing 0x0A` 先例不回退；既有 record/wal 单元与集成测试不改一行继续 GREEN。
- 单文件提交路径字节不变：`append_commit_and_wait` 恒 Ok（含失败）；`TransactionManager::commit` 既有序列不变；普通等待者在任何刷盘失败下维持 Ok（R6/R12）；单文件事务无组记录。
- checkpoint 位点格式（24B 明文 / 56B 密封）不变；零工作守卫、`ResumeOnDrop`、回收与窄化发布先于 checkpoint 的顺序不变。
- 恢复对无准备记录事务的行为逐字节不变（不触发决议查询）；`mark_uncommitted_aborted`/redo/重建既有语义不变。
- tx-id 空间按库独立：协调者原语与组记录不跨库传递或混用 tx id。
- 决议查询直读主库 WAL 文件（不打开主库 `Database`、不取其排他锁——S4 边界）；加密库用打开密钥解封。
- 受控暂停点：路径限定、一次消费、默认不生效、仅测试装载、不携带运行身份（`ddl_commit_window.rs` 验收先例；非身份证明机制）。
- 未决组登记先于准备记录追加、注销后于终局记录持久（堵截断窗口）；未决期间该文件 checkpoint 整体跳过（R5）。
- 测试全程串行（构建 `-j 2`、`--test-threads=1`、批间串行——M19）；不新增身份证明机制或判定层；断言直读文件/查询结果，不建中间判定工具。

**Acceptance**

1. T3 格式面：两新类型按细化布局 roundtrip 正确（明文/LSN+CRC/密封三路径），既有类型字节零改动、未知类型拒绝不变。映射 R4、T3、`record.rs`/`wal_record_test.rs` 新用例。
2. T4 判定面：prepared 映射登记 + 决议 commit 补提交（走既有重放/重建/tail）+ abort/决议缺席中性化 + 查询失败显式点名 + 无准备事务不变。映射 R4、T4、`tests/group_recovery_test.rs` 分支矩阵。
3. T5 通道面：检查等待者按实际结果得 `Ok`/`Err`、普通等待者恒 Ok、混合批不对称（D15 第三条）、`write_batch` 失败整批零字节落盘。映射 R6、T5、buffer.rs 单元矩阵。
4. T6 门控面：未决组存在 → 截断不发生（记录物理保留、位点不动）；组解决后既有行为恢复；自动水位与 close 同门控；位点格式不变。映射 R5、T6、database.rs 单元 + 既有 checkpoint 批。
5. T7 协议面：S1–S5 协议级矩阵全绿 + R12 单文件见证 + 暂停点先例形态。映射 R1、R2、T7、`tests/group_commit_protocol_test.rs`。
6. 全量回归（分批 M19）：`--lib --bins` 批 + 全部文件批各自 0 failed，逐批计数保留；可归因质量门（clippy all-targets 退出码 0、触及文件 fmt 0 差异）通过；无 TODO/FIXME/unimplemented 残留。映射 tasks.md Iteration 001 Verification boundary、Invariants。

**Verification**

全部命令串行执行（`-- --test-threads=1`）；构建一律 `-j 2`（M19）。执行顺序：各任务 RED → 实现 → 任务级 GREEN；全部任务完成后先跑质量门（clippy → fmt，发现差异先修再继续——Iteration 000 Cycle 001 Finding 1 的时序教训），后跑 lib/bins 批与全量文件批，保证全量结论产生于最终代码状态。

| 目的 | 命令 | 通过条件 |
|---|---|---|
| T3 RED / GREEN | `cargo test -j 2 --lib -- --test-threads=1` | RED：字节级用例失败于 `InvalidRecordType(0x0B)`；GREEN：新用例全绿、既有单元零回退 |
| T3 既有见证 | `cargo test -j 2 --test wal_record_test --test wal_writer_test -- --test-threads=1` | 全 0 failed（测试文件零改动） |
| T4 RED / GREEN | `cargo test -j 2 --test group_recovery_test -- --test-threads=1` | RED：决议 commit 分支行不可见；GREEN：五分支矩阵全绿 |
| T4 既有见证 | `cargo test -j 2 --test recovery_test --test wal_integration_test -- --test-threads=1` | 全 0 failed |
| T5 RED / GREEN | `cargo test -j 2 --lib -- --test-threads=1` | RED-a：记录缺席断言失败（记录在盘）；RED-b：`Err` 断言失败（stub 恒 Ok）；GREEN：RED-a/b 转绿 + 混合批 + 成功路径 |
| T6 RED / GREEN | `cargo test -j 2 --lib -- --test-threads=1` | RED：登记后 checkpoint 截断发生（应保留）；GREEN：保留断言 + 注销后截断恢复 |
| T6 既有见证 | `cargo test -j 2 --test checkpoint_test --test checkpoint_skip_test --test checkpoint_command_test --test checkpoint_redo_reduction_test --test wal_auto_checkpoint_test -- --test-threads=1` | 全 0 failed |
| T7 RED / GREEN | `cargo test -j 2 --test group_commit_protocol_test -- --test-threads=1` | RED：S1 断言失败（空转脚手架）；GREEN：S1–S5 + R12 见证全绿 |
| T7 既有见证 | `cargo test -j 2 --test explicit_tx_test --test statement_cancellation_test --test index_write_atomicity_test -- --test-threads=1` | 全 0 failed（9/5 既有取消与原子性面） |
| clippy 门 | `cargo clippy -j 2 --offline --locked --all-targets --message-format=short` | 退出码 0（`pipeline.rs:301` 基线 1 条保留；新触文件 0 告警） |
| fmt 门 | `rustfmt --check --edition 2021 <本次触及的 src/wal src/transaction src/database.rs 文件> tests/group_recovery_test.rs tests/group_commit_protocol_test.rs tests/wal_record_test.rs` | 0 差异（先于测试批执行，修正后复跑触及批） |
| 残留检查 | `grep -rn 'TODO\|FIXME\|unimplemented' src/wal src/transaction src/database.rs tests/group_recovery_test.rs tests/group_commit_protocol_test.rs tests/wal_record_test.rs` | 无输出 |
| lib/bins 批（B0） | `cargo test -j 2 --lib --bins -- --test-threads=1` | 退出码 0，failed 0；passed ≥ 540（基线计数不回退，新增单元使计数上行）、ignored 1 |
| 全量文件批（B1–Bk） | `cargo test -j 2 --test <f1> … --test <fk> -- --test-threads=1`（按 M19 等分规则切分） | 每批退出码 0、failed 0；逐批 passed/failed 计数保留 |

全量文件批切分（M19 等分规则，runbook 权威）：`N = ls tests/*.rs | sort | wc -l`（执行时点实际值；规划时点 174）；`--lib --bins` 单独成批（上表 B0）；文件批数 `B = ceil(N / 12)`；按字典序前 `(B×12 − N)` 批各 11 个文件、其余各 12 个（每批 8–12 内）；批间严格串行。规划时点参考切分：N=174 → 15 个文件批（6×11 + 9×12）+ B0 = 16 批；T4/T7 新增 2 文件后执行时点 N=176 → 15 个文件批（4×11 + 11×12）。**以执行时点实际清单重算，不沿用本段数字**；覆盖对账（missing/extra/duplicate = 0）按 runbook 执行。

**Gate 2 Readiness**

PASS（2026-11-29）。计划审查逐项通过：无 TBD/TODO（载荷布局、失败语义、门控插入位、决议判定插入位、取消/分离形态均已钉死）；无未批准裁剪（RTM 无 Missing、无 Simplified——R4 失败子句按 S2/S3/S4/A12 + D8 中句消歧为解释注记记录在 Plan Context，验收边界以场景为准无裁剪）；tasks/design/Cycle 一致（T3–T7 与 tasks.md 摘要逐条对应，D2–D4/D7–D9/D11/D15 为唯一设计权威，本 Cycle 的两级细化〔D7 布局、R4 语义〕明确标注为细化而非修订）；Investigation Facts 来自 `cce1530` 本日逐文件实读（18 组行号级事实），Iteration 000 已接受结论按沿用链引用（零文件交集，覆盖未变化）；每任务含完整执行依据（Targets/Current/Required/Preserve/Forbidden/First test（RED 形态具体到帧字节与断言）/GREEN condition/Stop when）；调用者、影响范围与测试入口已定位（`append_commit_and_wait` 唯一产品调用者 `TransactionManager::commit` :134；`checkpoint_under_session_gate` 三消费点；`WalReader` 恢复消费者 `full_recover_inner` :760；新测试文件与单元落点）；无关范围未触碰（Iteration 000 交付面、`src/network/`、pipeline、`checkpoint.rs`、位点格式全部列为 Preserve/Forbidden）；Iteration Plan 覆盖 T3–T7 且 Map 已登记（平衡审计在 tasks.md）；新 Act 只读公共规则与本 Cycle 即可建立第一个先行测试（T3 RED 用例的帧字节、CRC 计算方式、命令、守护面齐备，无需回读 Analysis 或父 Iteration）；非实质未知项（变体/方法命名、同步原语形态、模块拆分）留在 Implementation Guidance 且不涉及接口或错误语义；验证直接证明目标行为——崩溃/取消/恢复 scenario 全部走真实文件与真实句柄丢弃（`Database::open` 真实入口、`drop(db)` 先例、`WalReader` 直读断言），无身份证明机制与判定层（暂停点沿 `ddl_commit_window.rs` 验收先例）；全量分批按 M19 等分规则写入 Verification（执行时点重算）；Persisted Evidence 省略（none——全部命令可低成本复现，崩溃矩阵用临时目录随测随建，四问无法回答 required 的项不存在）。批准来源：autopilot goal 注入（用户 goal「继续做下一个ms……」构成 MS60 / change `ms60-cross-file-commit` 范围内阶段推进的显式授权，本展开的 Gate 2 批准检查点视为已批准，检查标准不降低）。SKIPPED：仓库级 `cargo fmt --check` 与 deny clippy（基点既红——ms58/ms59/Iteration 000 已确立的可归因质量门替代并被用户接受，授权来源同前两 Gate）。无 BLOCKED。

**Risks and Notes**

- R4/D8 消歧（见 Plan Context 专节）为本 Cycle 最需要 Review 对照的解释点：若用户裁定「干净扫描无决议也应显式失败」，S2 窗二与 S3 边界的验收形态随之改变——属验收边界变化，届时按 replan 处理，不在本 Cycle 内静默改断言。
- D7 清单计数前缀为 Plan 级细化（设计留白处按编码约定补齐）：帧布局变化将破坏未来旧版本兼容——0x0B/0x0C 一经落盘即受版本门槛约束（design 风险「WAL 新类型一旦有库文件写入即不可简单回退」），T3 GREEN 后本 Iteration 内不再调整布局。
- 混合批失败的不对称（普通 Ok / 检查 Err）是 D15 明示的现状承诺与协议安全的组合，不是缺陷；S10 边界用例固化该见证。
- 补提交事务与 `redo_from` 的交互依赖 T6 门控保住准备记录（位点先于准备记录时 `lsn >= redo_from` 成立走重放；位点已越过时脏页已刷、天然跳过）——S2 窗三/S3 用例同时见证两形态（design D15 首条）。
- 跨会话残留窗（主库组终局后新会话 checkpoint 截断决议、参与者此后才重开）在本 Iteration 不可达且不在验收面；其消除依赖 002 的会话收口（T9），此处仅留档。
- S5 会话继续可用的断言形态：决议前取消后同会话补一条独立单文件语句成功——不引入组面（组面属 002）。
- `GroupDecision` 落于主库 WAL 而主库自身恢复不消费它（D8）——主库重开若残留未决准备（主库兼参与者窗）按参与者逻辑判定，与单一逻辑一致。
- 留给 Act 的非实质选择汇总：`WalError` 新变体与字段命名；`append_and_wait_checked` 签名细节（单记录/记录序列）；T6 登记面方法名；协调者模块文件名与原语拆分；测试轮询/等待原语；密封 roundtrip 用例的密钥夹具复用形态。

## Act Response

- Status: reported

### 实际改动

T3→T7 全部交付，工作树恰好 12 个文件（8 改 + 4 新增），全部在 Task Definition 目标面内：

- **T3（`src/wal/record.rs`、`src/wal/reader.rs`、`src/wal/mod.rs`）**：`WalRecordType` 增 `GroupPrepare = 0x0B`/`GroupDecision = 0x0C`（白名单同步）；`WalRecord` 增两变体（字段按 D7 细化布局）；`GroupVerdict` 枚举（1=commit/2=abort，未知判定字节按版本门槛语义经 `InvalidRecordType` 拒绝）；`serialize_data`/`deserialize_data` 两臂、`record_type`/`tx_id`（`GroupDecision` 返回 0——`Checkpoint` 先例）/`Display` 同步；模块文档类型清单追加。reader.rs 仅 :62-66 值域注释随表更新（0x01-0x09 → 0x01-0x0C），嗅探逻辑零改动（谓词 :93 随白名单自动认识新类型）。
- **T4（`src/wal/recovery.rs`、`record.rs`）**：分类循环增 `GroupPrepare` 登记臂（tx_id → (组 id, 主库路径)）与 `GroupDecision` 空臂；决议判定段插在 uncommitted 计算（原 :814）与 Step 1.5 窄化发布之间——uncommitted ∩ prepared 按 group_id 归组，`query_group_decision` 直读主库 WAL 全量帧（`read_all_with_lsn`，不打开主库 `Database`、不取其锁；加密库用打开密钥 `open_with_cipher`）：verdict commit → 补提交事务并入 `committed_tx_ids`/移出 uncommitted（窄化发布、`will_redo`、重放、tail、重建按既有机制覆盖）；verdict abort 或干净扫描无决议 → 留在 uncommitted 走既有中性化；扫描失败（文件缺失/I/O/帧损坏/密封认证）→ 新 `WalError::GroupDecisionUnavailable { group_id, primary_path, reason }` 显式失败点名组 id 与主库路径。无准备记录事务零查询（R12）。
- **T5（`src/wal/writer.rs`、`buffer.rs`）**：`write_batch` 闭包顶部消费共享失败单元的 `WalFsync`（任何字节写入前，一次消费、整批失败、零字节落盘——S10 自愈分支前提）；`CommitWaiter` 增结果槽（`WaitResultSlot` 类型别名）；`flush_locked` 捕获本次 `write_batch` 实际结果并按先回写后唤醒次序回写检查等待者（普通等待者不带槽恒 `Ok`）；新公开 `append_and_wait_checked(record, wait_key)`。
- **T6（`src/database.rs`）**：`Database` 增 `pending_group_ids: Arc<Mutex<HashSet<u64>>>`（A4 会话内内存集合）+ `pub(crate)` `register_pending_group`/`unregister_pending_group`/`has_pending_groups`（登记幂等、注销存在即删）；`checkpoint_under_session_gate` 在窄化发布之后、`quiesce` 之前插入门控（集合非空 → 整体跳过，回收与窄化发布照常先行）；显式 `checkpoint`/`close`/`maybe_auto_checkpoint` 三消费点经同一点自动同门控。`src/wal/checkpoint.rs` 零改动。
- **T7（`src/transaction/group.rs`、`group_window.rs` 新建，`mod.rs` 导出）**：语句无关原语（入参 owned `GroupMember{db: Arc<Database>, tx_id}`）——组 id 进程内单调分配（A13）；`commit_group` 两段：决议前段持取消守卫（`PreparePhaseGuard`，`ResumeOnDrop` 先例）逐成员 `GroupPrepare` 追加 + 检查等待；暂停点一（准备持久后/决议前）；主库 `GroupDecision(commit)` 追加 + 检查等待；守卫解除；决议后段 `tokio::spawn` 分离驱动（外部 future 丢弃不取消——S5 决议后丢弃 → 提交完成）逐成员 `CommitTxn` 追加 + 检查等待 + `commit_mark_versions` + `commit_by_id` + 出册（成员提交批失败 → 跳过本地提交并**保留**其未决组登记——T6 门控继续保住准备记录供恢复自愈）；暂停点二（决议持久后/参与者提交前）。unwind = 既有 `abort_by_id` 路径（表解析与 `Database::rollback` 同型）+ 清册，不写 `GroupDecision(abort)`。两枚受控暂停点沿 `ddl_commit_window.rs` 形态（按主库路径布防、一次消费、默认不生效、不携带运行身份）。
- **测试**：`tests/group_recovery_test.rs` 新建（T4 五分支矩阵）；`tests/group_commit_protocol_test.rs` 新建（S1、S2 四窗、S3、S4、S5 两态、R12 共 10 例）；`record.rs` 单元 +5（字节级 2 + 变体级 3）；`writer.rs` 单元 +1（密封帧组记录 roundtrip）；`recovery.rs` 新测试模块 +4（决议查询加密三形态 + 主库缺失）；`buffer.rs` 单元 +3（RED-a/RED-b/混合批）；`database.rs` 单元 +1（门控两段）。

### 与计划的偏差

1. **T5 结构细化**：`append_and_wait_checked` 的记录入队与等待者登记在同一 `flush_gate` 临界区内完成（绕过 `append` 的容量触发，闸内同义前置刷盘）——计划写「登记/唤醒与 `append_commit_and_wait` 同构」，但纯同构存在「先到的刷盘带走记录、后到的刷盘带回执」的假 `Ok` 窗口，与 Required behavior (b)「等待者拿到 Err 而非悬挂或假 Ok」冲突；闸内原子化是 (b) 的必要条件。诊断记账（Lock/Queue/Io/Schedule）与先回写后唤醒次序逐条沿用既有结构。已在 doc 注释载明。
2. **T4 一行必要性改动**：`full_recover_inner` 主库 reader 构造点 `open_with_cipher(&wal_path, cipher.clone())`——同一把密钥在决议查询复用，需留出原值；其余行为逐字节一致。
3. **T3 密封 roundtrip 落位**：计划 Targets 写 record.rs 单元 + `tests/wal_record_test.rs` 用例；密封夹具（`WalWriter::open_with_cipher` 为 `cfg(all(feature="crypto", test))` `pub(crate)`）只在 crate 内可达，Implementation Guidance 点名的夹具形态即 `writer.rs` 测试模块——密封用例落位于此（Integration Guidance 优先）。
4. **T4 加密查询单元落位**：`recovery.rs` 新建 `#[cfg(all(test, feature="crypto"))]` 模块（计划明示该落位由 Act 定，非实质）。
5. **T7 签名与命名**（计划留给 Act 的非实质选择）：`commit_group` 入参取所有权（可 `tokio::spawn` 驱动——取消测试经 `JoinHandle::abort` 在暂停点丢弃 future，`ResumeOnDrop` 先例语义）；`GroupVerdict`/`GroupCommitError` 命名；组 id 进程内静态单调计数（A13 会话内单调，跨会话残留窗按计划留档 D15/002）；S2 窗三/S3/S4 的确定性同步用 roster 顺序 + `wait_wal_has` 轮询（Plan 授权的同步原语自选）；S4 的「准备未决 + 主库 WAL 缺失」状态经准备窗定位后 unlink 主库 WAL + 失败成员布防构造（协议级真实状态，无手写记录）。
6. **fmt 门执行工件**：`rustfmt` 对 `mod.rs` 会递归处理子模块——`checkpoint.rs`（非触及文件、Forbidden）被纯格式化，已 `git checkout` 恢复原状；触及文件检查最终以 `--config skip_children=true` 复核（0 差异）。`checkpoint.rs` 的基点 fmt 既红不在本轮范围。
7. **T5 RED-b 测试内含成功路径见证**（未 arm → Ok + 记录在盘），与 GREEN condition 的「未 arm 时检查等待 Ok」合并于同一用例。

### 自检

- clippy 门揪出 4 处 `wait_wal_has` 调用缺 `.await`（真实时序缺陷：等待会被跳过，测试靠时序侥幸通过）——质量门先于测试批的执行顺序（Iteration 000 Finding 1 教训）按计划兑现，修正后矩阵复跑全绿。
- 其余已修复：S1 用例 `drop(&member)` 误丢引用（advisory 锁未释放，`DatabaseLocked`）；混合批用例初版与刷盘循环竞态（布防前循环已消费批次）——改为不启动循环 + 手动 `do_flush` 的确定性形态；`buffer.rs` 复杂类型与 doc 列表缩进告警（类型别名 + 文档格式）。
- 遗留 Minor：无。
- change 结构自检：tasks.md T3–T7 与 Iteration 001 对应且全部交付；design 与已实现行为一致（D7 布局、D8 中句消歧语义、D4 会话内集合、D9 整批丢弃不回灌、D10/D15 门控交互）；Iteration/Cycle 文件齐全；`Review Result` 保持 pending 待 Plan Review。

### 验证

全部当次真实运行（串行：`-j 2` 构建、`--test-threads=1`）：

| 验证 | 结果 |
|---|---|
| T3 RED（`cargo test -j 2 --lib -- --test-threads=1 wal::record`） | 2 failed（`InvalidRecordType(11)`/`(12)`）、5 passed → GREEN 10 passed / 0 failed（含变体级与 0x0D 门槛断言） |
| T3 既有见证（`--test wal_record_test --test wal_writer_test`） | 14 + 4 全 0 failed，`tests/wal_record_test.rs` 零改动 |
| T4 RED（`--test group_recovery_test`） | 2 failed（决议 commit 行不可见；主库 WAL 缺失 open 未失败）、3 passed → GREEN 5 passed / 0 failed |
| T4 加密查询单元（`--lib group_decision`） | 6 passed / 0 failed（含同源密钥解封、异源/缺钥显式失败、干净扫描 None、主库缺失 IoError） |
| T4 既有见证（`--test recovery_test --test wal_integration_test`） | 3 + 2 全 0 failed |
| T5 RED（`--lib wal::buffer`） | 2 failed（记录在盘；stub 恒 Ok）、9 passed → GREEN 12 passed / 0 failed（RED-a/RED-b/混合批） |
| T5 既有见证（`--test wal_buffer_test`） | 5 passed / 0 failed |
| T6 RED→GREEN（`--lib pending_group_blocks`） | RED 1 failed（登记后截断发生）→ GREEN 1 passed（保留 + 注销后截断恢复两段） |
| T6 既有见证（checkpoint 五目标批） | 6 / 9 / 6 / 2 / 11 全 0 failed |
| T7 RED→GREEN（`--test group_commit_protocol_test`） | RED：S1 脚手架空转失败 → GREEN 10 passed / 0 failed（S1、S2 四窗、S3、S4、S5 两态、R12） |
| T7 既有见证（`--test explicit_tx_test --test statement_cancellation_test --test index_write_atomicity_test`） | 21 / 5 / 9 全 0 failed |
| clippy 门（`cargo clippy -j 2 --offline --locked --all-targets --message-format=short`） | 退出码 0；触及文件 0 告警；`pipeline.rs:301` 基线 1 条保留 |
| fmt 门（触及 13 文件，`--config skip_children=true`） | 0 差异（先于测试批执行；修正后复跑触及批） |
| 残留检查（grep TODO/FIXME/unimplemented） | 无输出 |
| **B0 lib/bins** | 退出 0：**554 passed / 0 failed / 1 ignored**（基线 540 + 新增单元 14 = 554，计数不回退） |
| **B1–B8、B10–B15**（14 个文件批，M19 等分 4×11 + 11×12，N=176 执行时点实算） | 各批退出 0、failed 0 |
| **B9**（`param_binding_test` 所在批） | 退出 101：27 passed / **1 failed**——`t5_numbered_placeholder_form_is_rejected_by_name`（`tests/param_binding_test.rs:128`，`$1` 被 `assign_placeholder_indices` 判 `Ok(1)` 而非点名拒绝）。单例复核复跑仍失败（确定性）；**基点归因：`git stash -u` 后在 `3a484f4` 运行同一测试同样失败（同 panic 文案）——先于本 Cycle 的既有缺陷，与本轮改动零文件/语义交集** |

覆盖对账：`ls tests/*.rs | sort` N=176（规划 174 + 本轮新增 2），B=15 文件批（4×11 + 11×12）+ B0，串行执行，逐批退出码与计数如上；批间无遗漏无重复（顺序切分构造性保证）。

Persisted Evidence：none（计划既定，全部命令可低成本复现）。

### Experience Candidates

- Issue 候选（当前 change 范围外、有证据的实质缺陷）：**解析面——编号占位符未按名拒绝**。`assign_placeholder_indices` 对 `$1` 返回 `Ok(1)`（应显式拒绝），`tests/param_binding_test.rs::t5_numbered_placeholder_form_is_rejected_by_name`（:128）确定性失败；同一失败在基点 `3a484f4` 复现（本 Cycle 全量收尾首次执行到该批，Iteration 000 基线仅含 lib/bins 批未覆盖）。证据见上表 B9 行与归因记录。候选类别：Issue（缺陷）。

### 未解决问题

- 全量文件批 B9 的既有缺陷（见 Experience Candidates）导致「每批 failed 0」的字面通过条件对该批不成立；缺陷在 change 范围外（解析/参数绑定面，非 T3–T7 授权面），本 Cycle 不修复、不登记，交由用户/Recorder 处置。其余 15 批 + B0 全绿，本 Cycle 改动面（WAL/事务/database）所在各批全部 0 failed。

## Plan Review

- Review Result: accepted

**Findings**

独立检查（2026-11-29，本 Review）：逐文件阅读 diff `3a484f4..3ee8702` 全部 13 文件（+2306/−43）的产品代码与测试，读核插入点下游消费链与等待/关闭路径，只读 git 复核归因。结论：T3–T7 全部满足 Task Definition、Invariants 与 Acceptance，无阻塞 finding。

*重点解释点裁定——R4/D8 决议缺席语义消歧落地逐场景对照（Plan Context 标注的最需 Review 确认点）*：

- **干净扫描无决议 → 中性化**：`recovery.rs` Step 1.25 决议段 `Ok(Some(Abort)) | Ok(None) => {}`——留在 uncommitted 走既有 `mark_uncommitted_aborted`（:932 Step 3）。场景对照：S2 窗二（`s2_window2_cancel_at_prepare_window_unwinds_all`——重开全体不生效）、S3 边界「主库尚无决议」（`group_recovery_test::clean_scan_without_group_decision_neutralizes_prepared_txn` + S5 态一重开断言）全数达成。与 D8 中句及 S2/S3/A12 权威一致，裁定正确。
- **扫描失败 → 显式点名**：`Err(reason)` → `WalError::GroupDecisionUnavailable { group_id, primary_path, reason }`（Display 含 "group {id}" 与主库路径）。场景对照：S4（`s4_missing_primary_wal_fails_open_naming_group_and_path`——断言错误串含组 id 与主库路径）、单元三形态（`sealed_primary_decision_unreadable_with_wrong_or_missing_key` 异源/缺钥、`missing_primary_wal_is_err`）达成。A12 失败面不静默，裁定正确。
- **commit 补提交流入链**：promoted 先移出 uncommitted、并入 `committed_tx_ids`（:887-890），下游按既有机制全覆盖——Step 1.5 窄化发布检查 `committed_tx_ids.contains`（:907）、`will_redo` 判定与重放（:930/:948）、`redo_count > 0` tail 写回与 `rebuild_pk_indexes`（:940/:955）。S3（参与者单独重开补提交行可见）与 S2 窗三（`s2_window3_..._self_heal`——失败成员行由恢复决议提升）达成；S3 亦覆盖「主库不 open 直读文件」的 S4 边界（测试主库句柄不 open）。
- **分类登记臂**：`GroupPrepare` → `prepared` 映射（不因位点裁剪——与窄化意图同型）；`GroupDecision` 主库自身分类空臂（D8）；`uncommitted ∩ prepared` 才触发查询（无准备事务零查询——`plain_uncommitted_txn_without_prepare_does_not_query_decision` R12 见证）。同组多 prepared tx 经 `decision_groups` 归组、全有全无——协议语义正确。
- 附带核实：abort 决议分支在恢复层可达且有测试（`decision_abort_neutralizes_prepared_txn`，手写 WAL 形态），尽管 T7 协调者按 R2 机制文不产生 abort 决议——两层语义一致，无缺口。

*T5 检查通道机制核实*：`write_batch` 闭包顶部消费 `WalFsync`（任何字节写入前——S10 自愈前提的零字节落盘成立）；`append_and_wait_checked` 的记录入队与等待者登记在同一 `flush_gate` 临界区（偏差 1，见下）；`flush_locked` 按本次 `write_batch` 实际结果**先写结果槽、后唤醒**（:524-528/:540-542），普通等待者 `result: None` 恒 Ok；shutdown 与闸内 shutdown-flush 路径同样经 `flush_locked` 回写——检查等待者在一切唤醒路径上都先拿到结果（`.expect` 不会误触）；混合批不对称（D15 第三条）由 `mixed_batch_failure_is_asymmetric` 固化（不启动刷盘循环 + 手动 `do_flush` 的确定性形态——自检竞态修复已核实）。

*T6 门控插位核实*：`checkpoint_under_session_gate` 门控插在窄化发布（:1198）之后、`quiesce`（:1202）之前——回收与窄化发布照常先行，集合非空整体跳过；三个消费点（`close`/`checkpoint`/`maybe_auto_checkpoint`）经同一点自动同门控；`src/wal/checkpoint.rs` 不在 diff（零改动核实）；单元测试两段（保留 + 注销后截断恢复）与 S8 判据一致。

*T7 协调者骨架核实*：全员先落册后落记录（堵截断窗口）；准备段持取消守卫（`PreparePhaseGuard` Drop → spawn unwind，只写本地 `AbortTxn`、不写 `GroupDecision(abort)`——R2 机制文）；显式失败路径 unwind 已等待完成再返回（`wait_active_empty` + AbortTxn 断言）；决议持久化后 disarm 才派分离段（`tokio::spawn`——外部 future 丢弃不取消）；成员提交批失败 → 跳过本地提交并保留未决登记（T6 门控继续保住准备记录供恢复自愈——S10 闭环）；unwind 的 abort 失败以恢复中性化兜底（注释载明，协议安全）。暂停点形态（`group_window.rs`）：路径限定、一次消费、默认不生效、不携带运行身份——`ddl_commit_window.rs` 先例逐条对应；准备窗双用途（窗二取消定位点 + 窗三 `WalFsync` 一次消费预布防——准备持久后参与者唯一后续写是其 `CommitTxn`，预布防无竞态）与决议窗（S5 态二定位点）的测试接线经两测试文件核实。S1–S5 + R12 十例矩阵断言完整（S2 四窗、S4 真实丢失构造〔unlink + 失败成员布防——协议级真实状态〕、S5 两态 + 会话可用性、roster 序确定性锚点）。

*Act 7 项偏差逐项定性*：

1. **T5 闸内原子化**——Plan 遗漏（Implementation Guidance「同构」措辞不足）：纯同构存在「先到的刷盘带走记录、后到的刷盘带回执」的假 Ok 窗口，与 Required behavior (b)「不悬挂或假 Ok」直接冲突；闸内原子化是 (b) 的必要条件，Act 在执行依据内做结构性细化，机制核实成立（见上）。非阻塞，定性成立。
2. **T4 `cipher.clone()`**——一行必要性改动：`open_with_cipher` 消费密钥，决议查询需复用同一把；`Option<Arc>` clone 廉价，行为逐字节一致。非阻塞。
3. **T3 密封 roundtrip 落位 writer.rs 测试模块**——密封夹具（`open_with_cipher` 为 `cfg(test)` `pub(crate)`）仅 crate 内可达，Implementation Guidance 点名的夹具形态即此落位；Integration Guidance 优先。非实质，成立。
4. **T4 加密查询单元落位 recovery.rs**——Plan 明示落位由 Act 定（非实质）。成立。
5. **T7 签名/命名/组 id/S4 构造/同步原语**——全部属 Plan 明示留给 Act 的非实质选择：`commit_group` 取所有权使取消测试可经 `JoinHandle::abort` 在暂停点丢弃 future（ResumeOnDrop 先例语义）；组 id 进程内静态单调（蕴含会话内单调 + 并发协调者不撞 id，无跨会话持久——满足 A13）；S4 经「准备窗定位 + unlink 主库 WAL + 失败成员布防」构造协议级真实状态（优于手写记录）；roster 序 + `wait_wal_has` 为 Plan 授权的同步原语自选。成立。
6. **fmt 门 rustfmt 递归误格式化 checkpoint.rs → `git checkout` 恢复**——`checkpoint.rs` 不在最终 diff（核实）；触及文件检查以 `--config skip_children=true` 复核 0 差异。处置正确，Minor（过程性）。
7. **T5 RED-b 内含成功路径见证**——与 GREEN condition「未 arm 时检查等待 Ok」合并于同一用例，覆盖等价。非实质，成立。

自检 4 处 `wait_wal_has` 缺 `.await`（真实时序缺陷）由 clippy 门先于测试批捕获并修正——质量门时序（Iteration 000 Finding 1 教训）按计划兑现，核实成立。

*B9 裁定（Findings 记录，非 Acceptance Gap）*：B9 `param_binding_test::t5_numbered_placeholder_form_is_rejected_by_name` 单例确定性失败为**基点既有缺陷（ISS48），非本 Iteration Acceptance gap**。归因独立复核三层（只读 git）：①`git diff b7636ba..3ee8702 -- src/parser/ tests/param_binding_test.rs` 为空——本 Cycle 与整个 change 分支零触碰缺陷面；②`$1` 接受是 MS59 交付意图（合并 `499b293` 第二父血统 design D3 明文 + 模块单元 :877 `dollar_n_rewrites_to_explicit_index` 断言「$1 must be accepted」），过期断言源于 MS59 同步缺口（其调查事实「现有测试没有锚定 `$N` 拒绝文案的断言」漏掉此集成测试）；③基点 `b7636ba` 的 t5 仍锚定旧拒绝面（:127–131 `expect_err`）。与 Act 的 `git stash -u` 基点复现互洽。验证边界处置：全量结论 = B0 554/0/1 + 14 个文件批全绿 + B9 单例失败（基点既有、修复轮已排期——增补 Iteration 002 承载，M23 + goal 常设规则授权，已展开 ready）；确定性失败且归因双重复现，不重跑 B9。ISS48 已由 Recorder 登记（主仓库 master），本 Review 不重复登记。

*Minor（不阻塞）*：fmt 门对触及文件整文件格式化波及 3 处既有非本轮代码行（`database.rs` recovery_result/`CheckpointManager::new` 两 hunk、`buffer.rs` 既有用例尾断言行合并）——rustfmt 触及文件的直接产物，逐处读核语义零变化；既有 9 例 buffer 单元测试断言语义不变（「不改一行」在格式化形式上破例、语义上成立）。记录在案，不要求返工。

**Evidence**

- diff 逐文件读核：`src/wal/{record,reader,recovery,writer,buffer}.rs`、`src/database.rs`、`src/transaction/{group,group_window,mod}.rs`、`src/wal/mod.rs`、`tests/{group_recovery_test,group_commit_protocol_test}.rs`（13 文件全量）；`tests/wal_record_test.rs`/`tests/wal_writer_test.rs` 不在 diff（T3 字节级见证「零改动」核实）。
- 代码读核（worktree @ `3ee8702`）：`recovery.rs` :855-952（promoted 流入链）、:979-1016（`query_group_decision`）、buffer.rs :255-306（checked wait 闸内形态）、:395-427（shutdown/quiesce/wait_until_flush_allowed）、:470-545（flush_locked 取等待者/回写/唤醒次序）；group.rs / group_window.rs 全文；两测试文件全部用例体。
- 只读 git：`git diff --stat 3a484f4..3ee8702`（13 文件面）；`git diff b7636ba..3ee8702 -- src/parser/ tests/param_binding_test.rs`（空）；`git log --format="%h %p %s" -1 499b293`（MS59 合并父）；`git show 499b293^2^:…ms59…/design.md` D3 节；`git show b7636ba:tests/param_binding_test.rs`（基点断言现状）。
- 验证沿用（覆盖未变化，来源注明）：Act Response 验证表全部行（T3–T7 各任务 RED→GREEN、既有见证批、clippy 0、fmt 0、残留 0、B0 554/0/1、B1–B8/B10–B15 全绿）在 `3ee8702` 同代码状态真实运行，本 Review 独立读核未发现矛盾、被覆盖代码结论产生后未变化——按公共规则 › 验证 沿用并在此注明；B9 不重跑（确定性失败 + 归因双重复现 + 修复轮已排期）。
- 沿用 Act 当次结论之外的本 Review 补充检查：上述代码读核与 git 取证（Act 未覆盖的解释点正确性与归因复核）。

**Follow-up Decision**

`accepted`：T3–T7 全部满足既有 Acceptance（格式/判定/通道/门控/协议矩阵五面逐一对照 Task Definition 与场景），无阻塞 finding；7 项偏差全部非实质或属执行依据内必要细化；B9 为基点既有缺陷（ISS48），按「基点既有失败 + 修复轮已排期」如实记录，不构成本 Iteration gap；Minor findings（fmt 波及 3 处既有行、checkpoint.rs 恢复过程）不阻塞不返工。按 M23 + 用户 goal 常设规则（goal 原话「后续在auto模式下发现的iss都直接登记后在当前存活change规划新iter进行解决，这是技能体系内允许的」），ISS48 修复以增补 Iteration 承载：tasks.md Map 已重编号（ISS48 修复 = 002，多文件事务 = 003，调用方操作 = 004——原 002/003 未展开，重编号零成本；003 验证含全量分批，过期断言必须先修复）、proposal 增补 R14/S20 与 Gate 记录增补行、RTM 增 R14 行（无 Missing、无 Simplified）。注意：历史 Cycle 产物中的「Iteration 002/003」字样指重编号前原编号（多文件事务/调用方操作），以 tasks.md 当前行为准。

**Next Cycle**

None

**Next Iteration**

`iterations/002-iss48-fix/000-initial.md`（增补轮 ISS48 修复，T14/R14/S20，Plan Context ready——Gate 2 经 goal 注入 + M23 批准）
