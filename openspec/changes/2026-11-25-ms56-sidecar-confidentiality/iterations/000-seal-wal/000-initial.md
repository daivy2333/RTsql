# Iteration 000 / Cycle 000: 密封加密库的新 WAL 帧

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T1, T2, T3
- Inherited scope: `database-encryption` 里本 Iteration 要落地的「加密库磁盘格式」「明文库伴生文件保持明文」「加密库 WAL 帧密封」「错钥仍先于伴生文件恢复」。算法仍是 AES-256-GCM 与 Argon2id。密钥仍是打开主文件时派生的那一把。
- Excluded scope: T4、T5，以及 checkpoint 文件的 56 字节布局、README 与 `rtsql-docs/SKILL.md`。不实现密钥缓存、密钥轮换、`--password-file`、性能基线、dump 加密、打开时重写旧 WAL、跨文件一次提交。

**Objective**

加密库新追加的 WAL 帧在落盘字节里不再含有新提交的行文本。正确密钥可以重放这些帧，也可以重放升级前留下的明文帧。明文库的帧字节不变。错钥仍是 `InvalidKey` 和 CLI 退出码 5。密封帧认证失败使打开失败，CLI 退出码 1。本 Cycle 结束时 `.checkpoint` 仍是现有明文位点。

**Investigation Facts**

- Starting point: 产品代码起点是 `490989c79e97017f0b4683573908647cc2fc0aa0`。本分支在该提交之上只有 Gate 1 的计划文件，`src/`、`tests/`、`Cargo.toml` 没有差异。变更前不另跑全量；明文 WAL 与加密页的现有测试就是这批代码的当前结果。
- Current-State Evidence:
  - `FileStorage::validate_header` 在 crypto feature 下派生 `Option<Arc<PageCipher>>`。缺钥和明文库带钥在这里返回 `InvalidKey`。错误口令要到 `read_page_blocking` 的 GCM 失败才变成 `InvalidKey`，消息含 `decryption failed`。
  - `PageCipher::encrypt_page` / `decrypt_page` 只处理 4096 字节页。记录是 `nonce || 密文 || tag`，AAD 是 page id 的小端字节。`crypto` 模块目前是 `storage` 私有的。
  - `WALBuffer::flush_locked` 用 `serialize_with_lsn(offset).len()` 推进文件偏移，`WalWriter::write_batch` 写下带 LSN 和 CRC 的帧。`Insert` 与 `Update` 的 body 含行字节。
  - `WalWriter::write_record` 写的是 `serialize()`，没有 LSN 和 CRC。checkpoint 步骤 6 用它写标记。步骤 7 `rewrite_truncate` 把后缀原样拷到文件头。
  - `WalReader::read_next_with_lsn` 用 CRC 区分两种明文帧。`0xE1` 不是 `WalRecordType`。
  - `Database::open_internal` 的读写路径先 `TableManager::open_or_init`，然后才 `WalWriter::open_with_io_failpoint` 和 `RecoveryManager::full_recover`。只读路径先调用同步函数 `assert_no_pending_wal`，它使用不带 cipher 的 `WalReader::open`，并且不重放。
  - `read_site_file` 与 `write_checkpoint_site` 仍是 24 字节明文位点。本 Cycle 不改它们的字节。
  - `tests/encryption_test.rs` 的 `companion_files_stay_in_existing_plaintext_format` 断言位点长度为 24。本 Cycle 要让它继续通过。
  - CLI 的 `open_error_status` 把 `StorageError::InvalidKey` 映射为退出码 5，其他打开错误映射为退出码 1。`tests/cli_test.rs` 的 `key_wrong_key_exit_5` 覆盖错钥。
- Code and Critical Path:
  - 写入：`WALBuffer::flush_locked` → `WalWriter::write_batch`；checkpoint 标记：`CheckpointManager::checkpoint` → `WalWriter::write_record` → `rewrite_truncate`。
  - 读取：`RecoveryManager::full_recover` → `read_site_file` 与 `WalReader::open`；只读：`assert_no_pending_wal` → `WalReader::open`。
  - 密钥：`construct_file_storage` 返回具体的 `FileStorage`，随后被收成 `Arc<dyn AsyncStorage>`。cipher 必须在收成 trait 对象之前取出。
  - 不经过执行器、BufferPool 的页格式或 `AsyncStorage` 的方法签名。

**Task Definitions**

### T1: PageCipher 能按调用方 AAD 密封任意字节

- Requirement/Scenario: database-encryption「加密库磁盘格式」；页往返场景保持
- Depends on: None
- Targets: `src/storage/crypto.rs::PageCipher`，`src/storage/mod.rs` 的 crypto feature 导出
- Current behavior: 只有固定页加密。WAL 模块看不见 `PageCipher`。
- Required behavior: 新增按 AAD 密封和解开任意字节的方法。输出的前 12 字节是 `OsRng` nonce，后面是 AES-GCM 输出（密文加 16 字节 tag）。AAD 不同则解开失败，返回现有 `CryptoError::AuthFailed`。`encrypt_page` 与 `decrypt_page` 的页记录布局和 page id AAD 保持不变。crypto feature 下 `PageCipher` 对本 crate 可见。
- Preserve: 页测试 `page_roundtrip` 以及「换 page id 则认证失败」。不改 KDF 参数和 `derive_key`。
- Forbidden: 不把页加密改成调用一个会改变 4124 字节布局的新格式。不在本任务写 WAL 信封。
- First test: 在 `src/storage/crypto.rs` 的测试里先加 `seal_roundtrip_binds_aad`。它用一份 AAD 密封 `b"sidecar-secret-row"`，同一 AAD 解开得到原字节；另一份 AAD 得到 `AuthFailed`。命令：`cargo test --lib seal_roundtrip_binds_aad -- --test-threads=1`。实现前该测试不能编译或不能通过。
- GREEN condition: 上一条测试通过，并且 `cargo test --lib page_roundtrip -- --test-threads=1` 通过。
- Verification: 这两条 `cargo test --lib` 命令，都带 `--test-threads=1`，前一条先跑。失败表示页密封或 AAD 绑定不对。
- Stop when: 需要新的密码学依赖，或必须改页记录布局才能完成。

### T2: 加密库的新 WAL 帧是信封，明文帧解析保持

- Requirement/Scenario: 「加密库 WAL 帧密封」的新帧、旧明文帧和认证失败；「明文库伴生文件保持明文」
- Depends on: T1
- Targets: `src/wal/writer.rs::WalWriter`，`src/wal/reader.rs::WalReader`，`src/wal/buffer.rs::WALBuffer::flush_locked`，`src/wal/record.rs::WalError`
- Current behavior: writer 直接写两种明文帧。buffer 用明文长度推进偏移。reader 只认明文帧。没有认证失败变体。
- Required behavior:
  - 带 cipher 时，`write_batch` 与 `write_record` 都写信封 `0xE1 | LSN u64 LE | nonce 12 | body_len u32 LE | body`。LSN 是该信封写入时的文件起始偏移。`write_batch` 的内层字节是 `serialize_with_lsn(这个 LSN)`。`write_record` 的内层字节仍是 `serialize()`。`body_len` 是 GCM 输出长度。落盘总长比内层明文多 41。AAD 是字节串 `rtsql.wal.frame.v1` 后面接这 8 字节 LSN。
  - `flush_locked` 用落盘长度推进下一条偏移，并把同一个起始偏移交给 writer。`bytes_appended` 累加落盘长度。
  - 带 cipher 的 reader：首字节 `0xE1` 时只解信封。长度不够返回 `IncompleteRecord`。GCM 失败返回 `WalError::AuthFailed`，Display 为 `authentication failed`，然后结束，不再尝试明文解析。解开后的带 LSN 帧，内层 LSN 必须等于信封 LSN，否则同样是 `AuthFailed`。解开后的旧布局帧，记录 LSN 取信封上的 LSN。首字节不是 `0xE1` 时走现有明文解析。
  - 不带 cipher 的 `open`、`write_batch`、`write_record` 写出的字节与现在相同。`rewrite_truncate` 仍按文件偏移拷贝后缀，不解密。
- Preserve: 明文库帧里能搜到调用方写入的行文本。现有两种明文帧的编码函数不改。checkpoint 的九步顺序不改。
- Forbidden: 不改 `write_checkpoint_site` 的 24 字节。不在认证失败时回退明文解析。不把 AAD 绑成搬移后的新偏移。不把 `AuthFailed` 定义成 `InvalidKey`。
- First test: 在 WAL 的 crate 测试里先加 `sealed_frame_hides_payload_and_legacy_frame_still_parses` 和 `plaintext_append_frame_bytes_unchanged`。前者使用 T1 的 cipher：密封写入含 `sidecar-secret-row` 的记录后，文件字节中没有这段文本，reader 能读回记录；同一 reader 还能读一条由不带 cipher 的 writer 写下的明文帧，并且该明文文件里有这段文本。后者只走不带 cipher 的 `write_batch`，帧字节与 `serialize_with_lsn` 的输出一致。实现前密封测试不能通过。
- GREEN condition: 两条新测试通过；`cargo test --lib wal:: -- --test-threads=1` 里原有测试仍然通过。
- Verification: `cargo test --lib wal:: -- --test-threads=1`。失败表示信封、偏移或明文路径被带偏。
- Stop when: 不改 `rewrite_truncate` 的字节拷贝就无法让搬移后的帧通过认证，或必须改明文帧编码。

### T3: 打开路径把同一把密钥交给 WAL

- Requirement/Scenario: 「错钥仍先于伴生文件恢复」；「加密库 WAL 帧密封」的重放与旧明文帧场景
- Depends on: T2
- Targets: `src/storage/file_storage.rs::FileStorage` 的 cipher 读取，`src/database.rs::open_internal` 与 `assert_no_pending_wal`，`src/wal/recovery.rs::RecoveryManager::full_recover`
- Current behavior: 生产 writer 和 reader 都不带 cipher。读写打开在页初始化之后才碰 WAL。只读检查用无 cipher 的 reader，并且早于页读取。
- Required behavior:
  - `FileStorage` 在 crypto feature 下能返回它已经持有的 `Option<Arc<PageCipher>>`。`open_internal` 在把存储收成 trait 对象之前取出它。
  - 现有 `WalWriter::open`、`open_with_io_failpoint`、`WalReader::open`、`RecoveryManager::full_recover` 保持原签名和明文行为。生产读写路径使用接受 cipher 的对应入口。`full_recover` 的新入口只把 cipher 交给 WAL reader；本 Cycle 的位点读取仍调用现有 `read_site_file`。
  - 读写打开仍先让 `open_or_init` 成功，再创建带 cipher 的 writer 并做恢复。错钥因此仍由页认证返回 `InvalidKey`。
  - 只读打开仍不重放。`assert_no_pending_wal` 使用同一把 cipher 解析 WAL。密封帧认证失败时，用这份 `FileStorage` 再读一页，不把页标脏，也不写回。页失败若是 `InvalidKey`，打开结果就是 `InvalidKey`。页读成功，或文件里没有可用来鉴别的页，结果才是 `AuthFailed`。干净关闭后只含密封 checkpoint 标记的加密库，只读打开成功。含未重放数据帧时，仍按现有未决 WAL 错误拒绝。
  - 不把 cipher 交给 `CheckpointManager`。`close` 之后的 `.checkpoint` 仍是 24 字节。
  - 未启用 crypto feature 时不引用 `PageCipher`。
- Preserve: `key_wrong_key_exit_5`。锁冲突仍是 `DatabaseLocked`。`companion_files_stay_in_existing_plaintext_format` 的 24 字节断言。公开的 `open` / `open_with_key` / `open_readonly_with_key` 参数不变。
- Forbidden: 不在 `open_or_init` 之前对读写库做恢复。不把 `AuthFailed` 映射成 `InvalidKey`。不密封 checkpoint 文件。不改执行器。
- First test: 在 `tests/encryption_test.rs` 先加 `encrypted_wal_hides_row_and_replays` 与 `wrong_key_readonly_sealed_wal_is_invalid_key`。前者用 `open_with_key` 建表并插入 `sidecar-secret-row`，`close` 之前的 `.wal` 不含这段文本，`close` 再重开后查询仍能见到该行，且 `.checkpoint` 长度仍是 24。后者在干净关闭之后用错误密钥 `open_readonly_with_key`，得到 `InvalidKey`。实现前前者不能通过。
- GREEN condition: 这两条通过。再通过下面 Verification 里的其余测试。
- Verification: 串行执行，每条都带 `--test-threads=1`，一条结束后再跑下一条：
  1. `cargo test --lib storage::crypto::tests`
  2. `cargo test --lib wal::`
  3. `cargo test --test encryption_test`
  4. `cargo test --test readonly_session_test`
  5. `cargo test --test cli_test key_wrong_key_exit_5`
  6. `cargo test --test cli_test key_tampered_sealed_wal_exit_1`
  7. `cargo check --offline --tests --no-default-features`
  `encryption_test` 里还要有：正确密钥只读打开干净关闭的加密库并查到该行；翻转密封帧 1 字节后 `open_with_key` 失败且错误不是 `InvalidKey`；用无 cipher 的 `WalWriter::open` 把从明文库 WAL 解析出来的 `BeginTxn`、`Insert`、`CommitTxn` 按加密库当前 WAL 末尾的新偏移追加，再用正确密钥打开能查询到那一行。`cargo test --lib wal::` 包含现有 `test_site_roundtrip_carries_watermark`，它继续证明无 cipher 的位点仍是 24 字节。`key_tampered_sealed_wal_exit_1` 使用 `tests/cli_test.rs` 已有的 `run_cli` 方式：正确密钥插入后，改 `.wal` 里密封帧的 1 个字节，再执行查询，退出码为 1，stderr 含 `authentication failed`。任一失败表示打开顺序、只读仲裁或 CLI 映射不对。
- Stop when: 只读检查不读页就无法保住退出码 5，或必须改 checkpoint 落盘格式才能让 `close` 后的只读打开成功。

**Invariants**

- 页记录布局、Argon2id 参数和主文件头 flag 不变。
- 明文库 WAL 与 checkpoint 的字节规则不变。
- 执行器、`AsyncStorage` 方法签名和 BufferPool 不解析密文。
- `rewrite_truncate` 不解密、不重新加密。
- 错钥不是退出码 1，密封认证失败不是退出码 5。
- 本 Cycle 不写 56 字节位点。

**Acceptance**

- T1 的 `seal_roundtrip_binds_aad` 与既有 `page_roundtrip` 通过。对应页格式要求。
- T2 的密封帧测试看不到 `sidecar-secret-row`，并且能读回记录、能读明文帧。明文追加测试的帧字节等于 `serialize_with_lsn`。对应 WAL 密封和明文库要求。
- T3 的库测试在 `close` 前看不到该文本，重开后看得到；位点文件仍是 24 字节。错钥只读打开是 `InvalidKey`。篡改帧后库打开失败且不是 `InvalidKey`，CLI 退出码 1。从明文库抄出的已提交记录追加到加密库后能查询。`key_wrong_key_exit_5` 与 `readonly_session_test` 通过。`cargo check --offline --tests --no-default-features` 退出码 0。
- `companion_files_stay_in_existing_plaintext_format` 仍断言 24 字节并通过。

**Verification**

按 T3 Verification 的 7 条命令串行执行。库测试看行文本、重开结果和错误类型。CLI 测试看退出码和 stderr。`cargo check` 看未启用 crypto feature 时测试目标能编译。不跑 M19 全量。

**Gate 2 Readiness**

PASS。审查计划的 11 项都通过，RTM 没有 Missing 或 Simplified。这是本次 goal 对计划的批准，不是跳过。没有 BLOCKED，没有 SKIPPED。

**Risks and Notes**

- 新增入口的函数名可以由实现选择，只要本文件点名的旧签名仍服务明文调用方，且生产打开把 cipher 交到 writer、reader 和只读检查。
- `assert_no_pending_wal` 可以改成 async，以便复用现有页读取。它不得写页。
- 断言行文本时只搜索 `.wal`。不要因主文件密文偶然含有同样字节而失败。
- 旧明文记录测试若因元组编码无法被现有 redo 接受，停止并回到 Plan，不要另写一套元组格式。
- Iteration 001 才会改位点和用户文档。

## Act Response

- Status: reported

### 实际改动

- `src/storage/crypto.rs`：`PageCipher::seal` / `unseal`。输出为 `12 字节 OsRng nonce || AES-GCM 密文 || 16 字节 tag`。AAD 不一致返回 `CryptoError::AuthFailed`。`encrypt_page` / `decrypt_page` 未改。
- `src/storage/mod.rs`：crypto feature 下 `crypto` 模块改为 `pub(crate)`，`PageCipher` 对本 crate 可见。
- `src/wal/record.rs`：`WalError::AuthFailed`，Display 为 `authentication failed`。crypto feature 下增加 `SEALED_FRAME_MAGIC`、`SEALED_FRAME_OVERHEAD`、`wal_frame_aad`。
- `src/wal/writer.rs`：`open_with_io_failpoint_and_cipher`、`framed_len`、`seal_wal_frame`。带 cipher 时 `write_batch` 与 `write_record` 写信封 `0xE1 | LSN u64 LE | nonce | body_len | body`。`write_batch` 的内层是 `serialize_with_lsn(调用方给出的 LSN)`，`write_record` 的内层仍是 `serialize()`，其 LSN 取写入时的文件末尾。`bytes_appended` 累加落盘长度。`rewrite_truncate` 未改。单元测试用的 `open_with_cipher` 只在 `cfg(test)` 下存在。
- `src/wal/reader.rs`：`open_with_cipher`。首字节 `0xE1` 时只解信封；长度不够是 `IncompleteRecord`；GCM 失败或带 LSN 内层与信封 LSN 不一致是 `AuthFailed`，不回退明文解析。旧布局内层的记录 LSN 取信封 LSN。其他首字节走原有明文解析。
- `src/wal/buffer.rs`：`flush_locked` 用 `framed_len` 推进下一条偏移，并把该起始偏移交给 writer。
- `src/storage/file_storage.rs`：`page_cipher`，在收成 trait 对象之前交出已持有的 `Option<Arc<PageCipher>>`。
- `src/database.rs`：`open_internal` 取出这把密钥。读写打开仍先 `open_or_init`，再经 `open_with_io_failpoint_and_cipher` 建 writer，并用 `full_recover_with_cipher` 恢复。`assert_no_pending_wal` 改为 async，用同一把密钥解析 WAL；密封认证失败时用这份 `FileStorage` 读页 0，不写回。页失败是 `InvalidKey` 则打开结果是 `InvalidKey`；页读成功或 `page_count == 0` 时结果是 `WalError("authentication failed")`。不把 cipher 交给 `CheckpointManager`。
- `src/wal/recovery.rs`：原 `full_recover` 签名不变，转调 `full_recover_inner` 且不带 cipher。新入口 `full_recover_with_cipher` 只把 cipher 交给 WAL reader。位点仍调用 `read_site_file`。
- 测试：`seal_roundtrip_binds_aad`；`sealed_frame_hides_payload_and_legacy_frame_still_parses`；`plaintext_append_frame_bytes_unchanged`；`encrypted_wal_hides_row_and_replays`；`wrong_key_readonly_sealed_wal_is_invalid_key`；`readonly_sealed_checkpoint_reads_committed_row`；`tampered_sealed_wal_open_is_not_invalid_key`；`plaintext_frames_appended_to_sealed_wal_replay`；`key_tampered_sealed_wal_exit_1`。

### 与计划的偏差

- 方法名选 `seal` / `unseal`。被替代方案是把 `encrypt_page` 改成调用同一密封函数。未采用，因为本任务禁止改变 4124 字节页记录。
- crypto 导出选 `pub(crate) mod crypto`。被替代方案是只再导出 `PageCipher`。模块导出让 WAL 能使用 `PageCipher` 和 `CryptoError`，符合「mod.rs 的 crypto feature 导出」。
- 密封 `write_batch` 把调用方传入的 LSN 写入信封，不在 writer 里重新 seek。`flush_locked` 用落盘长度算出这个偏移并传入，因此它就是该帧写入时的文件起始偏移。`write_record` 没有调用方 LSN，仍在文件末尾读取。被替代方案是 `write_batch` 忽略元组里的 LSN 自行 seek。未采用，因为计划要求把同一个起始偏移交给 writer，且明文 `write_batch` 本来就嵌入调用方 LSN。
- 只读认证仲裁读页 0。`page_count == 0` 视为没有可鉴别的页。页读取若返回 `InvalidKey` 以外的错误，原样传播，不改写成认证失败。被替代方案是把任何非 `InvalidKey` 都当成无法鉴别并返回认证失败。未采用，因为计划只把「页读成功」和「没有可鉴别的页」规定为认证失败。

### 自检

- 发现：`cargo check --offline --tests --no-default-features` 首次退出码 0，但 lib test 有 3 条警告（`WalReader`、`Arc`、`contains_secret` 在关闭 crypto feature 时未使用）。已把这三处收进 `cfg(feature = "crypto")`。复查该 check 退出码 0，且不再有 rustc 警告。随后重跑 `cargo test --lib wal:: -- --test-threads=1`：21 passed，0 failed，退出码 0。
- 遗留 Minor：内层 LSN 与信封 LSN 不一致的 `AuthFailed` 分支已实现，没有单独断言。现有 writer 不会写出这种帧；篡改覆盖的是 GCM 失败。

### 验证

先行测试：

- T1 RED：`cargo test --lib seal_roundtrip_binds_aad -- --test-threads=1`。退出码 101。`PageCipher::seal` / `unseal` 不存在，测试未运行。
- T1 GREEN：`cargo test --lib seal_roundtrip_binds_aad -- --test-threads=1`。1 passed，0 failed，退出码 0。随后 `cargo test --lib page_roundtrip -- --test-threads=1`。1 passed，0 failed，退出码 0。
- T2 RED：`cargo test --lib sealed_frame_hides_payload_and_legacy_frame_still_parses -- --test-threads=1`。退出码 101。`open_with_cipher` 不存在，测试未运行。
- T2 GREEN：见下面第 2 条。两条新测试包含在 21 条里并且通过。
- T3 RED：`cargo test --test encryption_test encrypted_wal_hides_row_and_replays -- --test-threads=1`。退出码 101。0 passed，1 failed。失败断言是 close 前的 `.wal` 仍含 `sidecar-secret-row`。

最终代码上的 Verification，均带 `--test-threads=1`，按顺序执行：

1. `cargo test --lib storage::crypto::tests`。9 passed，0 failed，退出码 0。
2. `cargo test --lib wal::`。警告修复后重跑：21 passed，0 failed，退出码 0。含 `test_site_roundtrip_carries_watermark`。
3. `cargo test --test encryption_test`。12 passed，0 failed，退出码 0。含 `companion_files_stay_in_existing_plaintext_format` 的 24 字节断言、只读查行、篡改后不是 `InvalidKey`、明文帧追加后能查到该行。
4. `cargo test --test readonly_session_test`。15 passed，0 failed，退出码 0。
5. `cargo test --test cli_test key_wrong_key_exit_5`。1 passed，0 failed，退出码 0。
6. `cargo test --test cli_test key_tampered_sealed_wal_exit_1`。1 passed，0 failed，退出码 0。
7. `cargo check --offline --tests --no-default-features`。警告修复后重跑，退出码 0，无 rustc 警告。

第 1、3、4、5、6 条在测试模块警告修复之前已经通过。该修复只给测试导入和辅助函数加了 `cfg(feature = "crypto")`，并改了一条 `cfg(test)` 注释，没有改这些命令编译到的产品代码。

### Experience Candidates

None

### 未解决问题

无。Iteration 001 未展开。

## Plan Review

- Review Result: accepted

**Findings**

- 非阻塞 Minor：`decode_unsealed_frame` 在带 LSN 的内层完整解析、且内层 LSN 与信封 LSN 不一致时返回 `WalError::AuthFailed`。Act Response 自检已写明这条分支没有单独断言。现有 writer 不会写出这种帧；篡改覆盖的是 GCM 失败。这不使本 Cycle 的既有 Acceptance 失败。
- 其余代码与 Act Response 一致。没有构成阻塞的 Plan 遗漏、Plan 错误、Act 偏离、现状变化或新证据。

**Evidence**

- Diff 范围是计划基点 `490989c79e97017f0b4683573908647cc2fc0aa0` 到 `0f1408d752d4111e7a812acf0263a8730930377d`。工作区干净，结论覆盖的代码在 Act 报告之后没有变化。
- `PageCipher::seal` / `unseal` 的输出是 12 字节 nonce、密文和 16 字节 tag；AAD 不一致返回 `CryptoError::AuthFailed`。`encrypt_page` 与 `decrypt_page` 的函数体未改。crypto feature 下 `crypto` 模块为 `pub(crate)`。
- 带 cipher 的 `write_batch` 与 `write_record` 写信封 `0xE1 | LSN u64 LE | nonce 12 | body_len u32 LE | body`。AAD 是 `rtsql.wal.frame.v1` 接信封 LSN 的 8 字节小端。`write_batch` 的内层是 `serialize_with_lsn(调用方 LSN)`，`write_record` 的内层是 `serialize()`，LSN 取写入时的文件末尾。落盘长度比内层多 41。`flush_locked` 用 `framed_len` 推进下一条偏移，并把该偏移交给 writer。`bytes_appended` 累加实际落盘长度。`rewrite_truncate` 的函数体未改，AAD 使用信封里的 LSN。
- 带 cipher 的 reader 在首字节为 `0xE1` 时只解信封。长度不够是 `IncompleteRecord`。GCM 失败是 `AuthFailed`，该路径没有明文回退。旧布局内层的记录 LSN 取信封 LSN。其他首字节走原有明文解析。不带 cipher 的 `open`、`write_batch`、`write_record` 仍写内层明文。
- `open_internal` 在存储收成 trait 对象之前取出 `FileStorage::page_cipher`。读写打开仍先 `open_or_init`，再经 `open_with_io_failpoint_and_cipher` 建 writer，并用 `full_recover_with_cipher` 恢复。`full_recover` 的原签名转调且不带 cipher。位点仍调用 `read_site_file`。`CheckpointManager::new` 不接收 cipher。
- `assert_no_pending_wal` 使用同一把 cipher，只读打开不重放。密封认证失败时用这份 `FileStorage` 读页 0；`page_count()` 保存的是页数，为 0 时返回 `WalError("authentication failed")`。页失败是 `InvalidKey` 时打开结果是 `InvalidKey`；页读成功时结果是同一条认证失败。该读取不经过 BufferPool，也不写页。非 checkpoint 记录仍返回 `WalPendingRecovery`。
- 测试断言对准 Acceptance：`encrypted_wal_hides_row_and_replays` 在 close 前检查 `.wal` 不含 `sidecar-secret-row`，重开后能查到该行，位点长度为 24。`wrong_key_readonly_sealed_wal_is_invalid_key` 断言 `InvalidKey`。`tampered_sealed_wal_open_is_not_invalid_key` 断言读写打开失败且不是 `InvalidKey`。`key_tampered_sealed_wal_exit_1` 断言退出码 1，且 stderr 含 `authentication failed`。`plaintext_frames_appended_to_sealed_wal_replay` 用无 cipher 的 `WalWriter::open` 追加 `BeginTxn`、`Insert`、`CommitTxn`，再以正确密钥打开并查到该行。`companion_files_stay_in_existing_plaintext_format` 仍断言 `site.len() == 24`，本 diff 未改该测试。`seal_roundtrip_binds_aad`、`sealed_frame_hides_payload_and_legacy_frame_still_parses` 和 `plaintext_append_frame_bytes_unchanged` 覆盖 T1 与 T2 的先行断言。
- Persisted Evidence 为 none，不要求 `evidence/` 目录。
- 验证沿用 Act Response「验证」一节对最终代码的报告：7 条命令均退出码 0，分别是 crypto 库测试 9 passed、`wal::` 21 passed、`encryption_test` 12 passed、`readonly_session_test` 15 passed、`key_wrong_key_exit_5` 1 passed、`key_tampered_sealed_wal_exit_1` 1 passed，以及 `cargo check --offline --tests --no-default-features`。代码与这些结论没有矛盾，本次没有重跑。

**Follow-up Decision**

既有 Acceptance 已满足。上面的 Minor 不需要当前 Cycle 修复，也不需要新的执行依据。Iteration Plan 保持不变。没有 Issue 候选。本次审查不展开 Iteration 001；T4 与 T5 仍只在 change `tasks.md` 的 Map 中。

**Next Cycle**

None

**Next Iteration**

None
