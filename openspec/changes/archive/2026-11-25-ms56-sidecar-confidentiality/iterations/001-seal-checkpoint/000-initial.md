# Iteration 001 / Cycle 000: 密封 checkpoint 位点并改文档

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T4, T5
- Inherited scope: `database-encryption` 的「加密库 checkpoint 位点密封」，以及「明文库伴生文件保持明文」里位点仍是 24 字节这一条。密钥仍是打开主文件时已经派生的那一把 AES-256。读取和失败规则沿用 `design.md` D5、D7。
- Excluded scope: 不再改 WAL 信封。不实现第二次 Argon2id、新的文件头 flag、打开时重写旧 WAL、密钥缓存、密钥轮换、`--password-file`、性能基线、dump 加密、MS57。不改 `.agents/docs/SNAPSHOT.md`、`.agents/docs/tasks.md`、`.agents/memory/improvements.md`。

**Objective**

加密库新写入的 `.checkpoint` 是 56 字节密封位点。16 字节和 24 字节的旧明文位点仍能用于恢复。以 `RTs1` 开头但长度不是 56 的文件不当成位点。完整密封位点认证失败则打开失败，错误不是 `InvalidKey`，CLI 退出码是 1。明文库的位点仍是 24 字节。用户文档里 T5 点名的句子与这个结果一致。

**Investigation Facts**

- Starting point: Iteration 000 的 Cycle `iterations/000-seal-wal/000-initial.md` 已经收尾。Plan Context 为 `ready`。Act Response 为 `reported`。Review Result 为 `accepted`。该 Review 的 Next Cycle 与 Next Iteration 都是 None，并写明那次审查不展开本 Iteration。工作区在 `50ba8f30de36e734d56632bc06184959c6b4f57b`，干净。000 的代码在 `0f1408d752d4111e7a812acf0263a8730930377d`。本 Cycle 不改那份 Plan Context，也不改那份 Review 正文。
- 000 的最终改动，直接沿用其 Act Response「实际改动」和 accepted Review 的核对结论：`PageCipher::seal` / `unseal` 可用，输出是 `12 字节 nonce || 密文 || 16 字节 tag`。带 cipher 的 WAL 帧是 `0xE1` 信封。`open_internal` 在存储收成 trait 对象之前取出 `FileStorage::page_cipher`，读写打开仍先 `open_or_init`，再把这把密钥交给 writer 和 `full_recover_with_cipher`。`full_recover` 的原签名转调且不带 cipher。`CheckpointManager::new` 不接收 cipher。位点仍调用 `read_site_file`。`WalError::AuthFailed` 的 Display 是 `authentication failed`。`StorageError::WalError` 的 Display 是 `WAL error: {0}`。CLI 的 `open_error_status` 把 `InvalidKey` 映射为退出码 5，其他打开错误映射为退出码 1。
- 000 的验证，沿用该 Act Response「验证」一节对最终代码的报告，Review 未重跑：`storage::crypto::tests` 9 passed；`wal::` 21 passed，含 `test_site_roundtrip_carries_watermark`；`encryption_test` 12 passed，其中 `companion_files_stay_in_existing_plaintext_format` 和 `encrypted_wal_hides_row_and_replays` 仍断言位点长度为 24；`readonly_session_test` 15 passed；`key_wrong_key_exit_5` 1 passed；`key_tampered_sealed_wal_exit_1` 1 passed；`cargo check --offline --tests --no-default-features` 退出码 0。这些命令覆盖的是 WAL 密封，不覆盖 56 字节位点。
- Current-State Evidence:
  - `read_site_file` 只向一个 24 字节栈缓冲读一次。短于 16 字节返回 `Ok(None)`。16 至 23 字节没有事务水位。不少于 24 字节就取前 24 字节。因此一个 56 字节文件今天会被当成 24 字节明文位点。文件长度必须另取，不能靠这次读取的字节数。
  - `write_checkpoint_site` 以截断方式写 24 字节：`lsn`、`timestamp`、`tx_watermark` 三个小端 u64，然后 `sync_all`。`CheckpointManager::checkpoint` 的步骤 5 和步骤 8 都调用它。零工作早退不写位点。`rewrite_truncate` 不碰位点文件。
  - `full_recover_inner` 在打开 WAL reader 之前调用 `read_site_file`。`redo_from` 只有在 `site.lsn <= wal_len` 时才用该 LSN，否则为 0。`checkpoint_tx_watermark` 取位点里的水位，代际失效的 LSN 也不丢掉水位。分类扫描全部记录；只有 redo 按 `redo_from` 跳过前缀。
  - `open_internal` 里 `wal_cipher` 先 `clone` 给 writer，再被移进 `full_recover_with_cipher`。`CheckpointManager::new` 发生在恢复之后，拿不到这把密钥。只读打开不构造 `CheckpointManager`，也不读 `.checkpoint`。
  - `PageCipher::seal` / `unseal` 已经按调用方 AAD 处理任意字节。本 Iteration 不改这两个方法。`derive_key` 与 `PageCipher::new` 仍是 `pub(crate)`。
  - `tests/encryption_test.rs` 里断言 `site.len() == 24` 的只有 `companion_files_stay_in_existing_plaintext_format` 和 `encrypted_wal_hides_row_and_replays`。`plaintext_frames_appended_to_sealed_wal_replay` 已经用无 cipher 的 `WalWriter::open` 把明文库里的 `BeginTxn`、`Insert`、`CommitTxn` 追加到加密库 WAL 末尾。`tests/cli_test.rs` 的 `key_tampered_sealed_wal_exit_1` 用 `run_cli`，库文件在 `db/<name>.wal`。
  - 仍把伴生文件写成按设计明文的句子：`README.md` 与 `README.zh-CN.md` 的第 109、299、366 行，`rtsql-docs/SKILL.md` 第 197 行。第 109 行和技能文档第 197 行是同一句崩溃窗口，后半把加密库 DDL 的 WAL 与 checkpoint 写成按设计明文。第 299 行写这两份文件保持明文，并且 dump 不加密。第 366 行写只加密主文件，WAL、checkpoint 和 dump 仍为明文。`rtsql-docs/SKILL.md` 第 386 行也写 `.wal`、`.checkpoint` 和 dump 仍为明文；T5 的句子清单没有这一行。
- Code and Critical Path:
  - 写入：`Database::close` / `Database::checkpoint` → `CheckpointManager::checkpoint` 步骤 5 与步骤 8 → `write_checkpoint_site`。
  - 读取：`RecoveryManager::full_recover_inner` → 位点读取 → 现有的 `redo_from` 与 `checkpoint_tx_watermark`。只读打开不经过这里。
  - 密钥：与 writer、recovery 相同的那份 `Option<Arc<PageCipher>>`。没有 cipher 时写入字节保持 24 字节。
  - 错误：`WalError::AuthFailed` 经现有 `StorageError::WalError` 到 CLI 的 `ExitStatus::General`。不新增退出码，也不把 `AuthFailed` 转成 `InvalidKey`。

**Task Definitions**

### T4: 加密库的新 checkpoint 位点是 56 字节

- Requirement/Scenario: `database-encryption`「加密库 checkpoint 位点密封」的四个场景；「明文库伴生文件保持明文」的「明文库位点仍是 24 字节」。
- Depends on: T3，已由 Iteration 000 完成。
- Targets: `src/wal/checkpoint.rs` 的 `read_site_file`、`CheckpointManager::read_checkpoint_site`、`write_checkpoint_site`、`CheckpointManager::new`；`src/wal/recovery.rs` 的 `full_recover_inner` 里那次位点读取；`src/database.rs` 的 `open_internal` 里构造 `CheckpointManager` 的位置。测试：`src/wal/checkpoint.rs` 的位点测试，`tests/encryption_test.rs`，`tests/cli_test.rs`。
- Current behavior: 任何位点文件都按最多 24 字节明文解析。加密库 `close` 后的 `.checkpoint` 长度是 24。完整的 56 字节 `RTs1` 文件会被当成明文 LSN。半截魔数文件在长度不少于 16 时也会被解析成位点。
- Required behavior:
  - 带 cipher 的 `write_checkpoint_site` 仍以截断方式写整个文件并 `sync_all`。字节是 `RTs1` 接 `PageCipher::seal` 的输出。被密封的明文仍是现在这 24 字节：`lsn`、`timestamp`、`tx_watermark` 三个小端 u64。AAD 是常量 `rtsql.checkpoint.site.v1`，不含 LSN。nonce 只用 `seal` 内部的 `OsRng`，每次写入新生成。`seal` 的输出是 `12 字节 nonce || 24 字节密文 || 16 字节 tag`，加上 4 字节魔数共 56 字节。步骤 5 和步骤 8 都走这一个写入函数，不在 `checkpoint` 里另写一套字节。
  - 不带 cipher 的 `write_checkpoint_site` 仍写现在这 24 字节。
  - 读取先看文件的实际长度，再看前 4 字节是不是 `RTs1`。不存在或短于 16 字节：`Ok(None)`，即使前几个字节是魔数。以 `RTs1` 开头、长度不少于 16 且不是 56：`Ok(None)`，不返回由前 24 字节解出的 `CheckpointSite`。恰好 56 字节且以 `RTs1` 开头：没有 cipher，或 `unseal` 失败，或解出的明文不是 24 字节，都是 `Err(WalError::AuthFailed)`，不是 `Ok(None)`。有 cipher 且明文是 24 字节时，按现有三个小端 u64 组成位点。其余不少于 16 字节的文件保持现在的明文规则：16 至 23 字节没有水位，不少于 24 字节只用前 24 字节。I/O 失败仍是 `WalError::IoError`。
  - `read_site_file`、`CheckpointManager::new`、`write_checkpoint_site`、`read_checkpoint_site`、`full_recover`、`full_recover_with_cipher` 的现有签名不变。新增一个带 `Option<Arc<PageCipher>>` 的读取入口，和一个只在 crypto feature 下存在、比 `new` 多这一参数的构造入口。名字可以自选。`read_site_file` 等价于不带 cipher 的读取。`read_checkpoint_site` 使用该管理器持有的 cipher。`full_recover_inner` 把已经收到的 cipher 交给读取入口，不再在有密钥时仍调用不带密钥的 `read_site_file`。`redo_from` 与水位提取的现有匹配不改。
  - `CheckpointManager` 只在 crypto feature 下保存 `Option<Arc<PageCipher>>`。`new` 写入 `None`。`open_internal` 在把 `wal_cipher` 移进恢复之前先 `clone` 一份，恢复成功后再用这份 clone 构造管理器。不新派生密钥。只读打开仍不构造管理器，也不读位点文件。未启用 crypto feature 时管理器没有 cipher 字段；56 字节且以 `RTs1` 开头的文件在这条编译路径上直接 `AuthFailed`，不引用 `PageCipher`。
  - 打开顺序不变：页认证成功之后，恢复才读位点。错钥仍到不了位点认证。
- Preserve: `test_site_roundtrip_carries_watermark`、`test_legacy_16b_site_reads_without_watermark`、`test_short_site_is_invalid`、`zero_work_checkpoint_returns_zero_without_site`。明文库 `close` 后的位点仍是 24 字节。`readonly_sealed_checkpoint_reads_committed_row`、`key_wrong_key_exit_5`、WAL 帧密封和 `rewrite_truncate`。`checkpoint` 的九步次序和零工作早退。
- Forbidden: 不改 WAL 信封、`PageCipher::seal` / `unseal`、页记录和主文件头。不把 `AuthFailed` 转成 `InvalidKey`。不在认证失败或半截魔数时从头重放一条完整的 56 字节文件。不用「长度等于 56」单独决定解密。不让只读打开去读位点。不改 `tests/checkpoint_test.rs` 和 `tests/checkpoint_skip_test.rs` 的调用签名。不把 dump、密钥缓存、密钥轮换或性能基线卷进来。
- First test: 先改测试，再改产品代码。在 `src/wal/checkpoint.rs` 的测试模块增加 `sealed_site_roundtrip_and_torn_magic_is_none` 与 `sealed_site_auth_failure_is_auth_failed`。引用 `PageCipher` 或 `derive_key` 的测试放在 `cfg(feature = "crypto")` 里；cipher 用 `crypto.rs` 测试里已有的参数构造即可。不引用 cipher 的撕裂、短文件和全 0 断言可以留在同一个测试函数里。默认 feature 含 crypto，`cargo test --lib wal::checkpoint` 会编译到它们。然后把两个加密库测试的位点断言改成 56 字节且以 `RTs1` 开头，并加上下面三个打开测试和 CLI 测试。先跑，确认该失败的失败了，再实现。`legacy_plaintext_site_filters_wal_and_carries_watermark` 用的是今天已经能读的 16/24 字节明文，修改读取器之前就应该通过；那时若失败，停止并回到 Plan。它不是 RED 见证。
  - `sealed_site_roundtrip_and_torn_magic_is_none`：用带 cipher 的管理器写入 `lsn = 1024`、`timestamp = 1234567890`、`watermark = 42` 后，文件长 56、前 4 字节是 `RTs1`，`read_checkpoint_site` 读回同一组字段。16 字节、24 字节和 64 字节且都以 `RTs1` 开头的文件，`read_site_file` 返回 `Ok(None)`。10 字节且以 `RTs1` 开头仍是 `Ok(None)`。56 字节全 0 仍按明文读成 `lsn = 0`、`timestamp = 0`、`tx_watermark = Some(0)`。
  - `sealed_site_auth_failure_is_auth_failed`：用 `PageCipher::seal` 做出合法的 56 字节文件，翻转最后 1 字节。带同一把 cipher 的读取入口返回 `Err(WalError::AuthFailed)`。`read_site_file` 对同一文件也返回 `Err(WalError::AuthFailed)`，不是 `Ok(None)`，也不是 `Ok(Some(_))`。
  - `tests/encryption_test.rs` 的 `legacy_plaintext_site_filters_wal_and_carries_watermark`：正确密钥建表并插入 `kept-row`，`close`。按 `plaintext_frames_appended_to_sealed_wal_replay` 的方式，用无 cipher 的 `WalWriter::open` 把一行 `legacy-site-row` 的 `BeginTxn`、`Insert`、`CommitTxn` 追加到 WAL 末尾。24 字节位点那一次：LSN 取追加后的 WAL 长度，时间戳取 1，水位取 424242；重开后 `kept-row` 仍在，`legacy-site-row` 不在，`transaction_manager.current_tx_id() >= 424242`。16 字节位点那一次：只有同样的 LSN 和时间戳；重开后同样只有 `kept-row`，且 `current_tx_id() < 424242`。两次用各自的临时库。
  - `torn_magic_site_does_not_advance_watermark`：加密库 `close` 后把 `.checkpoint` 换成 24 字节，前 4 字节是 `RTs1`，偏移 16 的小端 u64 是 424242。正确密钥打开成功，已提交行仍在，`current_tx_id() < 424242`。
  - `tampered_sealed_checkpoint_open_is_not_invalid_key`：`close` 后的位点长 56 且以 `RTs1` 开头，翻转最后 1 字节，`open_with_key` 失败。错误不是 `InvalidKey`，Display 含 `authentication failed`。
  - `tests/cli_test.rs` 的 `key_tampered_sealed_checkpoint_exit_1`：沿用 `key_tampered_sealed_wal_exit_1` 的 `run_cli` 和 `db/<name>` 路径。正确密钥插入并因此 `close` 之后，翻转 `.checkpoint` 的最后 1 字节，再执行查询。退出码 1，stderr 含 `authentication failed`。不要翻前 4 字节；翻掉魔数会离开本场景。
  - 期望的当前失败：两个长度断言仍看到 24 字节；`RTs1` 开头且长度不少于 16 的文件仍被读成 `Some`；56 字节魔数文件在无 cipher 时也被读成 `Some`。编译失败也算这次 RED，把实际输出记入 Act Response。不要为了让编译先过改掉断言。
- GREEN condition: 上列测试通过。`cargo test --lib wal::checkpoint -- --test-threads=1` 里原有的 24 字节往返、16 字节旧位点和短文件测试仍通过。`encrypted_wal_hides_row_and_replays` 在断言改为 56 字节和 `RTs1` 之后，重开仍能查到 `sidecar-secret-row`。
- Verification:
  1. `cargo test --lib wal::checkpoint -- --test-threads=1`。通过是退出码 0，且包含新测试和原有三个位点测试。失败表示 56 字节布局、半截魔数或无 cipher 的 24 字节路径不对。
  2. `cargo test --test encryption_test -- --test-threads=1`。通过是退出码 0。其中两个旧断言已改为 56 字节和 `RTs1`，遗留位点、撕裂水位和篡改打开都按上面的结果。失败表示 `close` 没有写出密封位点，或恢复没有按 D5 使用它。
  3. `cargo test --test cli_test key_tampered_sealed_checkpoint_exit_1 -- --test-threads=1`。通过是退出码 0。失败表示认证失败没有以退出码 1 从真实 CLI 入口出来。
  4. `cargo check --offline --tests --no-default-features`。通过是退出码 0。失败表示 checkpoint 在关闭 crypto feature 时引用了 cipher 类型。
- Stop when: 追加的明文帧无法被现有 redo 接受，或必须改 WAL 信封、页加密或只读打开才能让位点断言通过。这两种情况停止并回到 Plan，不要另写元组格式，也不要让只读路径读取 `.checkpoint`。

### T5: 用户文档不再把伴生文件写成按设计明文

- Requirement/Scenario: 不单列要求。它让 T4 的结果和 T5 点名的用户句子一致。
- Depends on: T4 的密封写入和读取已经通过上面的测试。
- Targets: `README.md` 第 109、299、366 行附近；`README.zh-CN.md` 的同三处；`rtsql-docs/SKILL.md` 第 197 行附近。
- Current behavior: 这七处仍写加密库的 WAL 与 checkpoint 按设计或按现状保持明文。第 109 行和技能文档第 197 行同时保留 `DROP` 的崩溃窗口。
- Required behavior:
  - 第 299 行和中文同位置、第 366 行和中文同位置改完后要同时说清三件事：加密库新写的 WAL 帧和 checkpoint 位点已密封；明文库的 `.wal` 与 `.checkpoint` 仍是现有明文；dump 输出仍是明文。
  - 第 109 行、中文同位置和 `rtsql-docs/SKILL.md` 第 197 行：schema 语句在语句边界落盘的前半句保留。`DROP` 的崩溃窗口保留，页释放仍是 checkpoint 基准，之后仍用 `rtsql check` 校验或优先 `dump` / `restore`。删掉「加密库 DDL 的伴生文件按设计为明文」。不要留下指向两个窗口的「两类」或 “either”。不要把加密库 DDL 再写成一条新的崩溃窗口。
  - 两份 README 的中英对应句子表达同一组事实。
- Preserve: 两份 README 第 89 行附近「dump 是明文导出」的句子。第 366 行旁边关于原地转换、密钥轮换、密钥缓存和 `--password-file` 的限制条目。
- Forbidden: 不改 `rtsql-docs/SKILL.md` 第 386 行。不改 `.agents/docs/SNAPSHOT.md`、`.agents/docs/tasks.md`、`.agents/memory/improvements.md`。不把 dump 写成已加密。不把明文库的伴生文件写成已密封。不改产品代码来凑文档句子。
- First test: 文档句子没有先行测试。T4 的测试已经 GREEN 之后再改句子。
- GREEN condition: 读这七处，三件事实都在第 299 与第 366 行附近的中英句子里；三处崩溃窗口只保留 `DROP`，并且不再写伴生文件按设计明文。
- Verification: 打开这七处阅读。通过条件就是上一行的 GREEN condition。不单设测试命令。读到第 386 行的旧句子时不要改它。
- Stop when: 要让文档成立就必须改 T5 清单以外的产品行为或第 386 行。停止并回到 Plan。

**Invariants**

- 页记录、Argon2id、主文件头 flag 和 WAL 信封不变。
- 明文库的 `.wal` 帧和 `.checkpoint` 的 24 字节布局不变。
- 执行器、`AsyncStorage` 的方法签名和 BufferPool 不解析位点密文。
- 错钥仍是退出码 5。完整密封位点认证失败仍是退出码 1。
- 半截魔数文件和短于 16 字节的文件仍从头重放，依据是读取结果为 `None` 后现有的 `redo_from = 0`。
- 只读打开不重放，也不读 `.checkpoint`。

**Acceptance**

- `sealed_site_roundtrip_and_torn_magic_is_none` 证明 56 字节往返、魔数，以及 16/24/64 字节魔数文件和短魔数文件不产生位点。56 字节但不是魔数的文件仍走明文前 24 字节。对应「新位点不是 24 字节明文」的布局半边和「半截密封位点从头重放」的读取半边。
- `sealed_site_auth_failure_is_auth_failed` 证明完整文件在有 cipher 和无 cipher 时都是 `AuthFailed`，不退成 `None`。
- `companion_files_stay_in_existing_plaintext_format` 与 `encrypted_wal_hides_row_and_replays` 证明加密库 `close` 后的文件长 56 且以 `RTs1` 开头，重开后已提交行仍在。
- `legacy_plaintext_site_filters_wal_and_carries_watermark` 证明加密库上的 16 字节和 24 字节旧位点仍过滤 WAL 前缀，且只有 24 字节位点推进事务号。对应「旧 16 字节和 24 字节位点仍可读」。
- `torn_magic_site_does_not_advance_watermark` 证明 24 字节魔数文件没有把其中的水位交给 `advance_past`。这是打开入口上能分开「返回 None」和「把前 24 字节当位点」的结果：误解析出的 LSN 会大于测试库的 WAL 长度，现有代际失效规则本来就会从头重放，只有水位还会露出差异。
- `tampered_sealed_checkpoint_open_is_not_invalid_key` 与 `key_tampered_sealed_checkpoint_exit_1` 证明完整位点被改 1 字节后打开失败，不是 `InvalidKey`，CLI 退出码 1。对应「完整密封位点认证失败」。
- 无 cipher 的三个旧位点测试仍通过。明文库路径没有 56 字节写入。
- T5 的七处句子满足该任务的 GREEN condition。`DROP` 窗口还在。
- `cargo check --offline --tests --no-default-features` 退出码 0。分批全量每一批退出码 0，摘要行 failed 为 0。

**Verification**

按下面的顺序串行执行。前三条 `cargo test` 带 `--test-threads=1`。`cargo check` 不带这个参数。T4 的前四条先在实现后的代码上通过。T5 只改文档，不改 Rust 时，这四条的通过结果继续有效，不为此再跑一遍。全量只在 T5 的句子改完后跑一次。

1. `cargo test --lib wal::checkpoint -- --test-threads=1`
2. `cargo test --test encryption_test -- --test-threads=1`
3. `cargo test --test cli_test key_tampered_sealed_checkpoint_exit_1 -- --test-threads=1`
4. `cargo check --offline --tests --no-default-features`
5. 文档七处按 T5 的 GREEN condition 阅读。
6. 分批全量，按 `.agents/runbooks/m19-batched-full-regression.md` 的等分规则现场计算，不新写脚本，也不用一次不带目标的 `cargo test` 充当全量结论。先执行 `cargo test --lib --bins -- --test-threads=1`。再取执行当时 `ls tests/*.rs | sort` 的文件数 `N`，文件批数 `B = ceil(N / 12)`，按字典序前 `B × 12 - N` 批各 11 个文件，其余各 12 个。每一批一次 `cargo test --test <文件名去掉 tests/ 和 .rs> ... -- --test-threads=1`。批内和批间都顺序执行。成功看该批退出码 0，以及冒号后带一个空格的 `^test result: ` 行里 failed 为 0。没有空格的 `test result::` 是测试名，不计入。执行当时的文件集合与批次对照，missing、extra、duplicate 都要是 0。批次表写入 Act Response：批号、目标、退出码、passed / failed / ignored。某一批失败时，先看该失败，再把该批整批复核一次；复核通过要注明首跑失败。与位点格式无关的失败把测试名写入 Act Response 并停止，不改其他模块去迁就。

全量的理由是 WAL 帧和 checkpoint 位点都属于跨模块落盘格式，这是本 change 的最后一轮。000 没有跑全量。

**Gate 2 Readiness**

PASS。审查计划的 11 项都通过，RTM 没有 Missing 或 Simplified。这是本次 goal 对计划的批准，不是跳过。没有 BLOCKED，没有 SKIPPED。

**Risks and Notes**

- 所选入口：保留 `read_site_file` 和 `CheckpointManager::new` 的签名，另加带 cipher 的读取入口和构造入口。理由是 D7 要求现有明文调用不改签名，000 对 WAL 也是这样拆的。被替代的做法是给这两个既有符号直接加 cipher 参数。未采用，因为 `full_recover`、`tests/checkpoint_test.rs` 和无 cipher 的单测都要跟着改签名。新入口的函数名可以自选，签名和上面的错误结果不能另选。
- 所选文档范围：只改 T5 点名的七处。理由是任务结果已经把句子清单写死。被替代的做法是连 `rtsql-docs/SKILL.md` 第 386 行一起改掉。未采用，因为那一行不在本 Iteration 的任务结果里，改它会扩大验收边界。Act 不要改它，Review 也不要把它当成 Acceptance 缺口。
- 撕裂文件若被误当成明文，前 8 字节解出的 LSN 会大于测试库的 WAL。打开后「行还在」分不出 `None` 和这次误解析。所以撕裂场景在打开入口上用水位不被推进来判断，在读取器上用 `Ok(None)` 判断。
- 遗留明文 WAL 会留到下一次截断。本 Cycle 不在打开时重写它。
- 56 字节位点被改 1 字节后库打不开。数据仍在页和 WAL 里。不为此加修复命令。
- Persisted Evidence 为 none。测试命令、批次表和文档阅读结论写入 Act Response 即可。

## Act Response

- Status: reported

### 实际改动

- `src/wal/checkpoint.rs`：`read_site_file` 签名不变，按文件实际长度和前 4 字节分类。不存在或短于 16 字节，以及以 `RTs1` 开头但不是 56 字节，返回 `Ok(None)`。恰好 56 字节且以 `RTs1` 开头、又没有 cipher 时返回 `WalError::AuthFailed`。其余不少于 16 字节仍按明文：16 至 23 字节没有水位，不少于 24 字节只用前 24 字节。crypto feature 下新增 `read_site_file_with_cipher` 和 `CheckpointManager::new_with_cipher`。有 cipher 时 `write_checkpoint_site` 仍截断写整个文件并 `sync_all`，字节是 `RTs1` 接 `PageCipher::seal` 对原来 24 字节的输出，AAD 是 `rtsql.checkpoint.site.v1`。`read_checkpoint_site` 使用管理器持有的 cipher。`new` 写入 `None`。未启用 crypto feature 时管理器没有 cipher 字段，56 字节 `RTs1` 文件直接 `AuthFailed`，不引用 `PageCipher`。
- `src/wal/recovery.rs`：`full_recover` 与 `full_recover_with_cipher` 的签名不变。`full_recover_inner` 把已经收到的 cipher 交给 `read_site_file_with_cipher`。`redo_from` 与水位提取的匹配未改。
- `src/database.rs`：`open_internal` 在把 `wal_cipher` 移进恢复之前先 `clone` 一份。恢复成功后用这份 clone 调用 `new_with_cipher`。不新派生密钥。只读打开仍不构造管理器，也不读位点文件。
- 测试：`sealed_site_roundtrip_and_torn_magic_is_none`、`sealed_site_auth_failure_is_auth_failed`、`legacy_plaintext_site_filters_wal_and_carries_watermark`、`torn_magic_site_does_not_advance_watermark`、`tampered_sealed_checkpoint_open_is_not_invalid_key`、`key_tampered_sealed_checkpoint_exit_1`。`companion_files_stay_in_existing_plaintext_format` 与 `encrypted_wal_hides_row_and_replays` 的位点断言改为 56 字节且以 `RTs1` 开头。
- 文档：`README.md` 与 `README.zh-CN.md` 的第 109、299、366 行，`rtsql-docs/SKILL.md` 第 197 行。第 299 与第 366 行的中英句子写明加密库新 WAL 帧和 checkpoint 位点已密封、明文库这两份文件仍是现有明文、dump 仍是明文。三处崩溃窗口只保留 `DROP`，页释放仍是 checkpoint 基准，之后仍用 `rtsql check` 或优先 `dump` / `restore`。`rtsql-docs/SKILL.md` 第 386 行未改。

### 与计划的偏差

- 入口名选 `read_site_file_with_cipher` 与 `CheckpointManager::new_with_cipher`。理由是本 crate 已经用 `full_recover_with_cipher`、`open_with_cipher` 表示「原签名不变，多一把已派生的密钥」。被替代的名字是另起一个不带 `with_cipher` 的读取函数。未采用，因为恢复和打开路径已经用这个后缀。给 `read_site_file` 和 `new` 直接加 cipher 参数的做法，计划已经排除，本次没有重开。

### 自检

- 发现：crypto feature 的非测试构建里，`read_site_file` 最初只转调 `read_site_file_with_cipher`，而生产路径不再调用它，`cargo test --test encryption_test` 编译出 `dead_code` 警告。已改成 `read_site_file` 自己实现无 cipher 分类，`read_site_file_with_cipher(None)` 调用它；有 cipher 时仍只走 `unseal`，不回退明文。随后按 Verification 前四条重跑，加密测试编译不再有 rustc 警告。
- 遗留 Minor：无。

### 验证

先行测试。`legacy_plaintext_site_filters_wal_and_carries_watermark` 在修改读取器之前运行，不是 RED 见证：

- `cargo test --test encryption_test legacy_plaintext_site_filters_wal_and_carries_watermark -- --test-threads=1`。1 passed，0 failed，退出码 0。

RED，产品代码尚未改：

- `cargo test --test encryption_test companion_files_stay_in_existing_plaintext_format -- --test-threads=1 --exact`。退出码 101。0 passed，1 failed。断言左值 24、右值 56。
- `cargo test --test encryption_test encrypted_wal_hides_row_and_replays -- --test-threads=1 --exact`。退出码 101。0 passed，1 failed。断言左值 24、右值 56。
- `cargo test --test encryption_test torn_magic_site_does_not_advance_watermark -- --test-threads=1 --exact`。退出码 101。0 passed，1 failed。`current_tx_id` 为 424242。
- `cargo test --test encryption_test tampered_sealed_checkpoint_open_is_not_invalid_key -- --test-threads=1 --exact`。退出码 101。0 passed，1 failed。断言左值 24、右值 56。
- `cargo test --test cli_test key_tampered_sealed_checkpoint_exit_1 -- --test-threads=1`。退出码 101。0 passed，1 failed。断言左值 24、右值 56。
- `cargo test --lib wal::checkpoint -- --test-threads=1`。退出码 101。`new_with_cipher` 与 `read_site_file_with_cipher` 不存在，测试未运行。

最终代码上的 Verification。前三条带 `--test-threads=1`。警告修复后按这个顺序重跑，T5 只改文档，这四条没有再跑：

1. `cargo test --lib wal::checkpoint -- --test-threads=1`。7 passed，0 failed，退出码 0。含两个新测试，以及 `test_site_roundtrip_carries_watermark`、`test_legacy_16b_site_reads_without_watermark`、`test_short_site_is_invalid`。
2. `cargo test --test encryption_test -- --test-threads=1`。15 passed，0 failed，退出码 0。编译无 rustc 警告。
3. `cargo test --test cli_test key_tampered_sealed_checkpoint_exit_1 -- --test-threads=1`。1 passed，0 failed，退出码 0。
4. `cargo check --offline --tests --no-default-features`。退出码 0。

T5 阅读：`README.md` 与 `README.zh-CN.md` 的第 109、299、366 行，以及 `rtsql-docs/SKILL.md` 第 197 行，满足该任务的 GREEN condition。第 109 行和技能文档第 197 行只保留 `DROP` 窗口，没有「两类」或 “either”，也没有把加密库 DDL 写成新的崩溃窗口。第 299 与第 366 行的中英句子都写了密封、明文库伴生文件、明文 dump 这三件事。第 89 行附近的 dump 明文导出，以及第 366 行旁边的原地转换、密钥轮换、密钥缓存和 `--password-file`，都还在。`rtsql-docs/SKILL.md` 第 386 行仍是旧句。

分批全量在文档改完后跑了一次。执行当时 `ls tests/*.rs | sort` 得 N = 171，B = ceil(171 / 12) = 15。前 9 批各 11 个文件，后 6 批各 12 个。加上单独的 `--lib --bins`，共 16 批。批内和批间顺序执行。结束后 `consumed=171`，文件集合 diff 为 0，missing / extra / duplicate 都是 0。每一批退出码 0，摘要行 failed 为 0。命令本身退出码 0。

| 批 | 目标 | 退出码 | passed / failed / ignored |
|---|---|---:|---|
| B00 | `--lib --bins` | 0 | 472 / 0 / 1 |
| B01 | aggregate_extension_test, aggregate_output_shape_test, aggregate_test, alter_table_test, attach_session_test, btree_merge_test, btree_scale_test, btree_split_test, btree_test, busy_timeout_test, cache_perf_test | 0 | 149 / 0 / 0 |
| B02 | catalog_bounded_read_test, catalog_durability_test, chain_join_test, check_command_test, checkpoint_command_test, checkpoint_redo_reduction_test, checkpoint_skip_test, checkpoint_test, cli_main_profiling_test, cli_test, composite_index_lifecycle_test | 0 | 197 / 0 / 2 |
| B03 | composite_index_runtime_test, concurrent_test, connection_limit_test, constraint_enforcement_test, cross_db_dml_test, cross_db_query_test, crypto_off_build_test, ctas_test, cte_test, data_page_bounded_read_test, database_file_lock_test | 0 | 130 / 0 / 0 |
| B04 | datetime_function_test, datetime_type_test, ddl_catalog_transactional_test, ddl_crash_recovery_test, ddl_layout_publication_test, ddl_rewrite_consistency_test, decimal_blob_test, default_declaration_test, default_precheck_test, derived_scan_alias_test, diagnostics_comparison_test | 0 | 125 / 0 / 0 |
| B05 | diagnostics_facade_test, diagnostics_statement_test, diagnostics_wait_test, dml_tombstone_abandon_window_test, dml_tx_id_test, drop_persistence_test, drop_table_free_test, e2e_test, encryption_test, executor_test, explain_test | 0 | 147 / 0 / 0 |
| B06 | explicit_tx_test, expression_e2e_test, file_header_test, file_storage_io_test, free_page_lifecycle_test, full_table_dml_test, gc_test, group_by_expr_test, hash_join_build_side_test, import_input_surface_test, index_key_encoding_evaluation_test | 0 | 133 / 0 / 0 |
| B07 | index_manager_test, index_page_ownership_stack_overflow_test, index_page_ownership_test, index_range_routing_test, index_read_bounded_read_test, index_write_atomicity_test, insert_column_list_test, insert_select_test, isolation_level_test, join_output_resolution_test, join_reorder_test | 0 | 81 / 0 / 0 |
| B08 | join_test, key_type_conformance_test, keyless_eq_routing_test, keyless_row_test, legacy_compat_test, limit_test, memory_db_test, ms53_allocator_measure, ms53_copy_measure, mvcc_abort_test, mvcc_commit_test | 0 | 80 / 0 / 0 |
| B09 | mvcc_record_test, mvcc_tombstone_visibility_test, nested_loop_join_test, network_protocol_test, network_server_test, no_from_select_test, order_by_alias_sort_test, outer_join_test, overflow_page_test, param_binding_test, parser_test | 0 | 123 / 0 / 0 |
| B10 | pg_integration_test, pg_messages_test, pg_protocol_test, pipeline_test, plan_cache_test, plan_exec_test, planner_test, predicate_test, prefetch_test, prepared_statement_test, projection_expression_test, projection_test | 0 | 223 / 0 / 0 |
| B11 | pushdown_test, query_memory_test, readonly_session_test, recovery_bounded_read_test, recovery_e2e_test, recovery_error_surface_test, recovery_replay_convergence_test, recovery_tail_persistence_test, recovery_test, recovery_wal_convergence_test, release_durability_precondition_test, release_path_bounded_read_test | 0 | 84 / 0 / 0 |
| B12 | result_consumption_test, runtime_test, scalar_function_test, scalar_subquery_comparison_test, schema_persistence_test, secondary_index_equality_test, secondary_index_test, select_distinct_test, self_join_test, session_lifecycle_test, set_operations_test, sort_merge_join_test | 0 | 166 / 0 / 0 |
| B13 | sort_test, sql_differential_test, statement_cancellation_test, storage_test, string_index_runtime_test, string_index_sql_test, string_secondary_index_test, structural_property_test, subquery_alias_binding_test, subquery_test, subset_insert_test, sync_loader_test | 0 | 158 / 0 / 0 |
| B14 | table_alias_resolution_test, table_manager_test, table_statistics_test, truncate_test, tx_statement_test, typed_api_test, typed_batch_write_test, update_expression_test, update_index_maintenance_test, upsert_test, value_test, version_chain_test | 0 | 162 / 0 / 0 |
| B15 | view_test, visibility_test, wal_auto_checkpoint_test, wal_buffer_test, wal_handle_test, wal_integration_test, wal_record_test, wal_recovery_large_test, wal_writer_test, write_failure_state_test, write_path_slot_bounds_test, write_type_conformance_test | 0 | 98 / 0 / 0 |

B00 的 472 / 0 / 1 来自 lib 一行加 bin 的 0 / 0 / 0。B02 的 2 ignored 在 `cli_test` 那一行。没有一批需要复核。

### Experience Candidates

None

### 未解决问题

无。未展开下一 Iteration。

## Plan Review

- Review Result: accepted

**Findings**

独立阅读 `366383f..122aad0` 的代码和 diff 后，Act Response 与实现一致。没有阻塞 Acceptance 的发现，也没有 Minor。偏差分类里没有 Plan 遗漏、Plan 错误、Act 偏离、现状变化或新证据。入口名 `read_site_file_with_cipher` 与 `CheckpointManager::new_with_cipher` 是 Plan Context 允许的自选，并已写在 Act Response。

**Evidence**

- Diff 范围是本 Cycle 计划提交 `366383f` 到 `122aad0f95d839c494548227f49ecb27f88c3bb0`。工作区干净。产品改动只在 `src/wal/checkpoint.rs`、`src/wal/recovery.rs`、`src/database.rs`、`tests/encryption_test.rs`、`tests/cli_test.rs`，以及 T5 点名的三份文档。`PageCipher::seal` / `unseal`、WAL 信封、`tests/checkpoint_test.rs`、`tests/checkpoint_skip_test.rs` 和 Iteration 000 的 Cycle 文件都不在这份 diff 里。
- 带 cipher 的 `write_checkpoint_site` 仍以 `truncate(true)` 写整个文件并 `sync_all`。字节是 `RTs1` 接 `PageCipher::seal` 对原来 24 字节的输出。AAD 是 `rtsql.checkpoint.site.v1`，不含 LSN。`seal` 每次调用用 `OsRng` 生成 12 字节 nonce，输出是 nonce、密文和 16 字节 tag。步骤 5 与步骤 8 都调用这一个函数。没有 cipher 时写入仍是那 24 字节。明文库的 `FileStorage::page_cipher` 为 `None`，`open_internal` 把这份 `None` clone 交给 `new_with_cipher`，打开路径不再调用 `derive_key`。
- `load_site` 用文件实际长度分类。不存在或短于 16 字节返回 `Ok(None)`。以 `RTs1` 开头且长度不是 56 返回 `Ok(None)`。恰好 56 字节且以 `RTs1` 开头时，无 cipher、`unseal` 失败或明文不是 24 字节都是 `WalError::AuthFailed`。有 cipher 时不回退明文。其余不少于 16 字节仍按明文：16 至 23 字节没有水位，不少于 24 字节只用前 24 字节。I/O 失败是 `WalError::IoError`。未启用 crypto feature 时管理器没有 cipher 字段，56 字节 `RTs1` 文件走 `reject_sealed_site`，不引用 `PageCipher`。
- `read_site_file`、`CheckpointManager::new`、`write_checkpoint_site`、`read_checkpoint_site`、`full_recover`、`full_recover_with_cipher` 的签名未改。`read_checkpoint_site` 使用管理器持有的 cipher。`full_recover_inner` 把已经收到的 cipher 交给 `read_site_file_with_cipher`。`redo_from` 与 `checkpoint_tx_watermark` 的匹配未改。`.wal` 不存在时的早退也未改。
- `open_internal` 在 `wal_cipher` 移进恢复之前 clone 出 `checkpoint_cipher`，恢复成功后再 `new_with_cipher`。只读打开仍不构造管理器。恢复仍在 `open_or_init` 之后。`StorageError::WalError` 的 Display 是 `WAL error: {0}`，`WalError::AuthFailed` 的 Display 是 `authentication failed`。`open_error_status` 仍只把 `InvalidKey` 映射为退出码 5，其余打开错误映射为退出码 1。本 Cycle 没有改 `src/cli/mod.rs`。
- 测试对准 Acceptance。`sealed_site_roundtrip_and_torn_magic_is_none` 断言 56 字节、`RTs1` 和三个字段往返，并对 16/24/64 字节魔数、10 字节魔数断言 `Ok(None)`，对 56 字节全 0 断言明文前 24 字节。`sealed_site_auth_failure_is_auth_failed` 翻转最后 1 字节后，有 cipher 和无 cipher 的读取都是 `AuthFailed`。`legacy_plaintext_site_filters_wal_and_carries_watermark` 两次各自建临时加密库，用无 cipher 的 `WalWriter::open` 追加 `BeginTxn`、`Insert`、`CommitTxn`；24 字节位点要求 `current_tx_id() >= 424242`，16 字节位点要求小于 424242，两次都只留下 `kept-row`。`torn_magic_site_does_not_advance_watermark` 把 24 字节 `RTs1` 文件的水位写成 424242，打开成功且事务号小于 424242。`tampered_sealed_checkpoint_open_is_not_invalid_key` 与 `key_tampered_sealed_checkpoint_exit_1` 都先确认 56 字节和 `RTs1`，再翻转最后 1 字节；前者断言错误不是 `InvalidKey` 且 Display 含 `authentication failed`，后者走 `run_cli`，断言退出码 1 且 stderr 含同一句。`companion_files_stay_in_existing_plaintext_format` 与 `encrypted_wal_hides_row_and_replays` 断言 close 后的位点长 56 且以 `RTs1` 开头，后者重开仍能查到 `sidecar-secret-row`。三个旧位点测试仍在。
- T5 七处已阅读。`README.md` 与 `README.zh-CN.md` 的第 109、299、366 行，以及 `rtsql-docs/SKILL.md` 第 197 行，满足 GREEN condition。第 299 与第 366 行的中英句子都写了密封、明文库伴生文件和明文 dump。三处崩溃窗口只保留 `DROP`，页释放仍是 checkpoint 基准，之后仍是 `rtsql check` 或优先 `dump` / `restore`。第 89 行附近的 dump 明文导出，以及第 366 行旁边的原地转换、密钥轮换、密钥缓存和 `--password-file`，都还在。`rtsql-docs/SKILL.md` 第 386 行仍是旧句，按计划不构成 Acceptance 缺口。
- Persisted Evidence 为 none，不要求 `evidence/` 目录。
- 验证沿用 Act Response「验证」一节对最终代码的报告，本次没有重跑。`wal::checkpoint` 7 passed 与该模块 7 个测试一致。`encryption_test` 15 passed 与文件中 15 个测试一致。`key_tampered_sealed_checkpoint_exit_1` 1 passed。`cargo check --offline --tests --no-default-features` 退出码 0。分批全量表有 16 批，每批退出码 0，摘要行 failed 为 0。对照当前 `tests/*.rs`：N = 171，前 9 批各 11 个文件，后 6 批各 12 个，171 个名字各出现一次，missing、extra、duplicate 都是 0。代码与这些结论没有矛盾。

**Follow-up Decision**

既有 Acceptance 已满足。不需要当前 Cycle 修复，也不需要新的执行依据。Iteration Plan 保持不变。没有 Issue 候选。本 Iteration 是 Map 中的最后一个。

**Next Cycle**

None

**Next Iteration**

None
