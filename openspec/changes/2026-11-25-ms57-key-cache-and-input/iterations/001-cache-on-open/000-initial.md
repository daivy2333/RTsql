# Iteration 001 / Cycle 000: 把派生密钥缓存接到打开路径

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T2、T3
- Inherited scope: Iteration 000 已交付的口令优先级。`--key` 高于 `--password-file`，高于 `RTSQL_KEY`。空口令仍是退出码 2，不落到下一条。`:memory:` 仍拒绝已提供的口令通道。crypto 缺钥字符串仍是 `database is encrypted, supply --key, --password-file, or RTSQL_KEY: {path}`。公开 `open_with_key` 仍只接受密码或 `None`。
- Excluded scope: T4、T5、T6。不增加 `key set`、`key remove`、`key status`。不改 `delete`。不改 README、`README.zh-CN.md`、`rtsql-docs/SKILL.md`。不改页记录、WAL 帧、checkpoint 位点、伴生文件密封、算法。不做密钥轮换，不做加密性能基线，不消费 I057。

**Objective**

口令打开加密库成功之后，CLI 把该次派生的 32 字节 AES-256 密钥按固定 77 字节布局写入限期缓存。900 秒内，同一规范路径可以不带口令打开，到期时间不顺延。过期、盐不一致、复制到新路径、库 API 无密钥打开，都有确定结果。页记录仍是 4124 字节。

**Investigation Facts**

- Starting point: Iteration 000 的 `iterations/000-password-file/000-initial.md` 已核对。Plan Context 为 `ready`，Act Response 为 `reported`，Review Result 为 `accepted`。该审查的 Next Cycle 与 Next Iteration 都是 None，因为那次审查不展开 001。本次只新增本目录，不改写 000 的 Plan Context，也不改写那份已接受的 Review。
  - 000 的实际改动：`src/cli/mod.rs` 去掉 `CliArgs.key` 的 `env = "RTSQL_KEY"`，增加全局 `--password-file`（`allow_hyphen_values`）。只有 `resolve_password` 读取密码文件和 `RTSQL_KEY`。分派前由 `rtsql_key_env_is_empty` 拒绝没有更高通道时的空 `RTSQL_KEY`。主命令和 `import :memory:` 共用 `memory_key_channel_present` 与 `memory_key_usage`。会开库的命令在 `new` 建目录和任何 `open` 之前拿到 `Option<String>`，主命令和 ATTACH 捕获同一份。`FileStorage::validate_header` 的 crypto 缺钥字符串改为 `database is encrypted, supply --key, --password-file, or RTSQL_KEY: {path}`。没有 `keys/`，没有派生密钥打开。
  - 000 的验证，沿用 Act Response「验证」和 accepted Review 的 Evidence，本次不重跑：实现前 `cargo test --test cli_test key_password_file_opens_encrypted_database -- --test-threads=1` 退出码 101，失败点是 `unexpected argument '--password-file'`。实现后 `cargo test --test cli_test -- --test-threads=1` 退出码 0，132 passed，0 failed，2 ignored；`cargo test --test import_input_surface_test -- --test-threads=1` 退出码 0，12 passed，0 failed。Review 另记一条非阻塞 Minor：密码文件去掉换行后不是 UTF-8，以及 `RTSQL_KEY` 已设置但不是 Unicode，都返回 `General`。本 Cycle 不处理这条 Minor。
  - 产品代码在 `46c2aa6aec086b42c7d057c5b056b0670ad60ad0`。规划时分支 HEAD 是 `5b6f3bf87f24f6412689218f036a0d557b7db698`，工作区干净。000 的审查范围之后没有新的产品改动。
- Current-State Evidence: 下面是本 Cycle 新读到的、T2 与 T3 要改的代码。口令解析沿用上一段，不再展开。
  - `src/storage/crypto.rs`：`PageCipher` 只有字段 `cipher: Aes256Gcm`。`PageCipher::new` 把 `[u8; 32]` 交给 `Aes256Gcm` 后不再保留。`encrypt_page` 写出 `12` 字节 nonce、`4096` 字节密文和 `16` 字节 tag，`ENCRYPTED_PAGE_RECORD_SIZE` 为 4124。`derive_key` 是唯一的 Argon2id。`page_roundtrip` 已经断言记录长度是 4124。没有 `key_bytes`。
  - `src/storage/file_storage.rs`：`open_with_key` 委托 `open_with_lock`，再委托 `open_with_lock_io_failpoint`。顺序是创建或打开文件、`try_lock_with_backoff`、然后按文件长度初始化或校验头。crypto 下，0 字节加密码会写加密头并 `derive_key`；0 字节加 `None` 会写明文头。已有加密库缺密码返回 `InvalidKey`，消息是 000 改过的缺钥字符串。密码正确时 `validate_header` 调用 `derive_key` 并装上 `PageCipher`。错误密码时 `open` 仍然成功，第一次 `read_page` 才返回 `InvalidKey`，消息含 `decryption failed (wrong key or corrupted page)`。`page_cipher()` 在存储收成 trait 对象之前克隆 `Option<Arc<PageCipher>>`。只读打开走 `open_readonly_with_lock`：不创建文件，0 字节是 `NotADatabase`。没有派生密钥入口，没有 `DerivedOpenError`。
  - `src/database.rs`：公开 `open_with_key(path, isolation, key: Option<&str>)`、`open_with_lock_wait`、`open_readonly_with_lock_wait` 都进入 `open_internal`。`construct_file_storage` 在专用线程里调用上面的 `FileStorage` 构造。`open_internal` 在收成 `Arc<dyn AsyncStorage>` 之前取走 `page_cipher()`，随后把这把 `Arc` 移进恢复；checkpoint 用的是此前的 clone。`Database` 自己不保存 32 字节。`open_in_memory` 不构造 `FileStorage`。没有 `encryption_key()`。
  - `src/storage/file_header.rs`：头 64 字节。盐在偏移 20、长度 32。`FLAG_ENCRYPTED` 是 1。`FileHeader::decode` 是 `pub(crate)`。`FileHeader` 由 `src/storage/mod.rs` 再导出。`crypto` 与 `file_storage` 模块本身是私有的。
  - `src/storage/error.rs`：已有 `StorageError::InvalidKey(String)` 与 `DatabaseLocked`。不新增公开变体。
  - `src/cli/mod.rs`：`execute_command_inner_mode` 是主命令和全部会开库的生命周期子命令的打开点。`in_memory` 走 `Database::open_in_memory`；`readonly` 走 `open_readonly_with_lock_wait`；否则走 `open_with_lock_wait`。三处都把已经解析的 `Option<&str>` 传下去。`attach_database` 用同一份口令和 `db.is_readonly()` 再走只读或读写打开。`open_error_status` 与 `attach_open_failure` 把 `DatabaseLocked` 映射为退出码 4，把 `InvalidKey(detail)` 映射为 `invalid key: {detail}`、退出码 5。`emit_error_status` 在非 TTY 时把最终错误打成一行 JSON；`emit_stderr` 写原始行。成功状态没有消息，因此打开过程中的警告必须当时写到 stderr，不能塞进 `ExitStatus::Success`。
  - `src/cli/resolve.rs`：`rtsql_home()` 使用 `RTSQL_HOME`，否则 `$HOME/.rtsql`，两者都没有时返回 `neither RTSQL_HOME nor HOME is set`。`resolve_db_path` 在参数含 `/` 时按路径使用，否则是 `<home>/db/<name>.db`。
  - `src/network/` 不调用 `Database::open*`。缓存不能放进库打开函数。
  - 测试入口：`tests/cli_test.rs` 的 `run_cli` 把 `RTSQL_HOME` 指到临时目录并清掉 `RTSQL_KEY`，stdout 不是 TTY。`key_missing_exit_5_names_flag` 先 `new --key pw`，再不带口令 `SELECT`，期望退出码 5，且 stderr 含 `--key` 与 `--password-file`。现有 `key_` 测试里只有这一条会在加密库建成后不带口令打开。`tests/encryption_test.rs` 是外部 crate（`#![cfg(feature = "network")]`），看不见 `pub(crate)`。`tests/e2e_test.rs` 的 `e7_encryption_journey` 每次都带 `--key`。锁冲突的现成做法是测试进程 `try_lock`，并设 `RTSQL_BUSY_TIMEOUT=0`。`src/storage/integrity.rs` 的测试已经 `use crate::database::Database`，所以 `file_storage` 的测试可以调用 `Database`。
- Code and Critical Path:
  - 口令打开：`execute_command` → `resolve_password` → `execute_command_inner_mode` 或 `attach_database` → `Database::open_with_lock_wait` / `open_readonly_with_lock_wait` → `construct_file_storage` → `FileStorage::validate_header` → `derive_key` → `PageCipher::new`。
  - 密钥交还点：`open_internal` 在 `page_cipher()` 被移进 WAL 之前。
  - 无口令打开今天直接把 `None` 交给上述打开，加密库在头校验处 `InvalidKey`。本 Cycle 在这两个 CLI 打开点插入缓存，不改 `network/`，也不改公开 `open_with_key` 的签名。

**Implementation Guidance**

本段只记录方案和顺序。与下面 Task Definition 冲突时以 Task Definition 为准。

选定：

- 缓存的读和写只在 CLI。`execute_command_inner_mode` 与 `attach_database` 调用同一个函数。`:memory:` 不进入该函数。
- 过期后的缺钥消息仍用 `StorageError::InvalidKey` 的 detail，由现有 `open_error_status` / `attach_open_failure` 加上一次 `invalid key:` 前缀。
- 派生密钥打开同时有读写和只读。读写继续把现有的 `IoFailPointSlot` 传进 `FileStorage` 构造。
- `Database::encryption_key` 与派生打开的测试放在 `src/storage/file_storage.rs` 的 `mod tests`。`key_library_open_ignores_cache` 放在 `src/cli/key_cache.rs` 的测试里。
- 缓存文件名使用路径的操作系统字节。Unix 上用 `std::os::unix::ffi::OsStrExt`。
- 写入失败、名字过长、基目录解析失败、缓存无法读取、时钟读不出来，都在打开过程中用 stderr 警告。成功打开的退出码保持 0。
- 无口令时先在锁外读头。解不出或盐已不同，就一次 `None` 打开，不先返回密钥错误。盐预检一致才调用派生密钥打开。该打开返回 `SaltMismatch` 时再 `None` 打开一次，只这一次。`DatabaseLocked` 和页认证失败的 `InvalidKey` 不退回 `None`。

被替代的做法：

- 把缓存放进 `Database::open_with_key`。嵌入调用方会写用户目录，D7 已经否决。
- 主打开和 ATTACH 各写一套缓存判断。盐和过期会分叉。
- 新增公开 `StorageError` 或 `ExitStatus` 变体来表示过期。退出码仍然是 5，现有映射已经会加 `invalid key:`。
- 只做读写派生打开。`--readonly` 和只读 ATTACH 会忽略仍然有效的缓存。
- 为了跑到 `encryption_key` 的测试，把本 Iteration 的验证改成包含 `database::`，或把该方法改成公开。Map 里的受影响回归不改；库 API 不交出这 32 字节。
- 在 `encryption_test` 里放一份随机密钥的缓存来证明库不读缓存。库若真的读了，错误密钥仍是 `InvalidKey`，证明不了。
- 用 lossy UTF-8 做文件名。非 UTF-8 路径会变成另一个身份。
- 用 `ExitStatus::General` 报告缓存写失败。这会把已经成功的打开改成退出码 1。
- 任何派生打开失败都改用 `None` 再开一次。锁冲突会被再试，页认证失败也可能被改写成过期。
- 总是先拿派生密钥去打开，靠 `SaltMismatch` 再退回。结果与锁外预检相同，但盐已经不同时会多拿一次锁。D7 要求锁外不得先返回密钥错误，所以用预检。

顺序：先完成 T2 的先行测试和实现，再做 T3。T2 不创建 `keys/`。T3 不改 `encrypt_page` 的记录布局。

**Task Definitions**

### T2: 打开路径能交还并接受派生密钥

- Requirement/Scenario: 「派生密钥限期缓存」里 CLI 要能拿到派生密钥；「密钥派生与打开面」的公开口令打开、缺钥、错钥和页布局保持不变。不包含缓存文件
- Depends on: Iteration 000 已完成
- Targets: `src/storage/crypto.rs::PageCipher`；`src/storage/file_storage.rs` 的 crypto 打开路径与 `DerivedOpenError`；`src/database.rs` 的 `encryption_key` 与 `pub(crate)` 派生密钥打开；`src/storage/mod.rs` 再导出 `DerivedOpenError`
- Current behavior: `PageCipher` 不保留构造时的 32 字节。`Database` 在把 cipher 交给 WAL 之后也没有这 32 字节。打开只接受密码字符串或 `None`。0 字节文件配密码会写成新的加密库。
- Required behavior:
  - `PageCipher` 增加私有字段保存 `new` 收到的 `[u8; 32]`。`key_bytes()` 返回这 32 字节的副本。`encrypt_page`、`decrypt_page`、`seal`、`unseal` 的输出布局不变。`ENCRYPTED_PAGE_RECORD_SIZE` 仍是 4124。
  - crypto feature 下，`Database` 增加私有 `encryption_key: Option<[u8; 32]>`。在 `page_cipher()` 被移进恢复之前，从那把 `PageCipher` 复制 `key_bytes()`。明文库和 `:memory:` 是 `None`。只读加密库同样是 `Some`。`pub(crate) fn encryption_key(&self) -> Option<[u8; 32]>` 交出这个副本。
  - 增加 `pub(crate)` 的 `DerivedOpenError`：`SaltMismatch`，以及 `Storage(StorageError)`。由 `src/storage/mod.rs` 以 `pub(crate)` 再导出。不新增公开的 `StorageError` 变体。
  - `FileStorage` 与 `Database` 增加 `pub(crate)` 派生密钥打开，接受 32 字节密钥、32 字节盐，以及现有的 `lock_wait`。读写那条继续接受现有的 `IoFailPointSlot`。只读那条与今天的只读打开一样不接收 failpoint。公开 `open_with_key`、`open_with_lock_wait`、`open_readonly_with_lock_wait` 的签名和口令行为不变。
  - crypto feature 下用一个内部枚举区分口令和派生密钥。现有口令匹配仍留在口令变体里，继续调用 `derive_key`。派生变体不接收密码，也不调用 `derive_key`。
  - 派生打开的顺序仍是锁、再解头。持锁并解出头之后：盐不同，返回 `SaltMismatch`，不读页记录，也不调用 `decrypt_page`。头未置加密位，也返回 `SaltMismatch`，不读页。加密库的盐不会是全零，因此明文替换件在盐比较时就已经是 `SaltMismatch`；「未加密也返回 `SaltMismatch`」只覆盖缓存盐恰好也是全零的情况，让 CLI 能退回 `None` 打开，而不是装上一把密钥。盐相同且已加密时，用调用方给的 32 字节构造 `PageCipher`。0 字节文件不调用 `initialize_header`，不写任何头字节，返回 `DerivedOpenError::Storage(StorageError::InvalidKey(...))`。其余错误包在 `Storage` 里。页认证失败仍是 `InvalidKey`，消息含 `decryption failed`，与错误密码相同。
  - `no-crypto` 构建不编译 `PageCipher`、`DerivedOpenError` 和这些新函数。
- Preserve: 公开口令打开的缺钥、错钥、明密互斥、锁优先于密钥错误、4124 字节记录。`no-crypto` 的 `encryption is not available in this build` 不改。密码打开的 `IoFailPointSlot` 仍传到读写构造。
- Forbidden: 不创建 `keys/`。不改公开签名。不把派生密钥打开放进公开 API。不改页、WAL、checkpoint。不调用第二次 KDF。不在盐不同时读页来凑一个 `InvalidKey`。
- First test: 在 `src/storage/crypto.rs` 的 `mod tests` 增加 `page_cipher_retains_key_bytes`。构造 `PageCipher::new` 时传入一组已知的 32 字节，`key_bytes()` 必须等于这组字节；再用它 `encrypt_page`，记录长度仍是 4124，并且 `decrypt_page` 还原原文。实现前 `key_bytes` 不存在，编译失败就是 RED。
- GREEN condition: 实现前 `cargo test --lib storage::crypto::tests::page_cipher_retains_key_bytes -- --test-threads=1` 失败。实现后本任务的验证命令通过。同时增加这些测试，每条都先看到失败再让它通过：
  - `src/storage/file_storage.rs` 的 `derived_open_same_salt_reads_without_password`：密码打开并写入一页后取出 `key_bytes()` 和头里的盐，丢弃该存储，再用派生密钥打开。读回的页与写入的相同。
  - `derived_open_wrong_salt_skips_tampered_page`：加密库写过一页后把最后一字节翻转，再用错误的盐做派生打开。结果是 `SaltMismatch`，不是 `Storage(InvalidKey)`。
  - `derived_open_zero_length_does_not_write_header`：预先放一个 0 字节文件，派生打开返回 `Storage(InvalidKey)`，文件长度仍是 0。
  - `derived_open_plaintext_is_salt_mismatch`：明文库配上全零盐做派生打开，返回 `SaltMismatch`，文件仍是明文头。
  - `database_encryption_key_matches_page_cipher`：`Database::open_with_key` 用密码打开后，`encryption_key()` 等于同一文件上 `FileStorage::page_cipher().key_bytes()`。明文 `open_with_key(..., None)` 和 `open_in_memory` 都是 `None`。
  - `derived_readonly_open_reads_existing_page`：同一把密钥和盐用只读派生打开，能读回已提交页。
- Verification: 按顺序各跑一次：`cargo test --lib storage::crypto::tests -- --test-threads=1`，然后 `cargo test --lib storage::file_storage:: -- --test-threads=1`。`page_cipher_retains_key_bytes` 失败表示 32 字节没留下或页记录长度变了。`derived_open_wrong_salt_skips_tampered_page` 失败表示盐不同仍去读了页。`derived_open_zero_length_does_not_write_header` 失败表示 0 字节文件被写成了新库。`database_encryption_key_matches_page_cipher` 失败表示打开后的会话交不出构造时的密钥。既有 `encrypted_db_on_disk_shape` 与 `wrong_key_fails_on_first_read` 失败表示口令打开或 4124 布局被带偏。
- Stop when: 不改 `encrypt_page` 的 4124 字节布局、或不改公开 `open_with_key` 的签名，就无法把 32 字节交还给 CLI；或者必须先写缓存，派生打开才能核对盐。

### T3: CLI 在打开和 ATTACH 上使用限期缓存

- Requirement/Scenario: 「派生密钥限期缓存」除 `delete` 与 `key status` 以外的场景；「密钥通道与 CLI 映射」的「错误密码文件不改用缓存」；「密钥派生与打开面」的「库 API 不读取 CLI 缓存」。不包含 `key` 子命令
- Depends on: T2
- Targets: 新文件 `src/cli/key_cache.rs`；`src/cli/mod.rs` 的 `execute_command_inner_mode` 与 `attach_database`；`tests/cli_test.rs` 的 `key_missing_exit_5_names_flag` 与新增的 `key_cache_*` 测试
- Current behavior: 口令打开成功后密钥只留在进程里。没有 `keys/`。不带口令打开加密库是退出码 5。`key_missing_exit_5_names_flag` 在 `new --key` 之后立刻不带口令打开，目前能走到缺钥，是因为还没有缓存。
- Required behavior:
  - 模块 `src/cli/key_cache.rs` 只在 `cli` 与 `crypto` 同时启用时编译。`no-crypto` 不编译它。缓存文件固定 77 字节，小端：
    - `0..4` 为 `b"RTk1"`
    - 偏移 4 的版本是 `1`
    - `5..37` 是盐
    - `37..69` 是 AES-256 派生密钥
    - `69..77` 是 `expires_at`，`u64` 秒
  - 文件里没有密码。目录是 `rtsql_home()?.join("keys")`。文件名是身份路径的操作系统字节的小写十六进制，没有截断。身份路径在文件存在时用 `std::fs::canonicalize`，否则用 `resolve_db_path` 的结果。十六进制长度大于 255 时不能为该库写缓存；路径字节数至少 128 时长度至少 256，这是第一条会被拒绝的长度。255 本身是奇数，成对的十六进制到不了它。
  - Unix 上创建或写入时把目录设为 `0o700`，文件设为 `0o600`，用 `std::os::unix::fs::PermissionsExt` 显式设置。写入是同目录临时文件、`sync_all`、再 `rename` 覆盖。临时文件的名字不影响验收。
  - `expires_at = now_unix + 900`。`now_unix` 来自 `SystemTime::now().duration_since(UNIX_EPOCH)` 的秒。`expires_at > now_unix` 才有效，相等视为过期。只靠缓存打开不改最后 8 字节。时钟这个 `Result` 失败时，当作没有缓存并警告。
  - 有口令时不读缓存。读写和只读都走今天的口令打开。打开成功且 `encryption_key()` 为 `Some` 时写入缓存：密钥用这 32 字节，盐用该数据库文件头偏移 20 的 32 字节。打开失败不写。明文库 `encryption_key()` 为 `None`，不创建 `keys/`。`:memory:` 不进入该函数。写入、读头取盐、`canonicalize` 或 `rtsql_home` 失败时，命令原退出码不变，stderr 含 `key cache`。含 `/` 的路径在基目录解析失败时口令打开仍然成功。
  - 无口令时才读缓存。没有条目、魔数或版本或长度不对、已过期、时钟读不出来、十六进制名字不能使用：用 `None` 打开。无法读取、时钟失败和名字过长时 stderr 含 `key cache`。过期且这次 `None` 打开得到 `InvalidKey` 时，detail 是 `key cache expired, supply --key, --password-file, or RTSQL_KEY: {path}`，`path` 是这次打开使用的路径。最终 stderr 经现有映射后含 `invalid key: key cache expired, supply --key, --password-file, or RTSQL_KEY:`，并且只出现一次 `invalid key:`。过期但打开得到 `DatabaseLocked` 时保持退出码 4，不改写成过期。
  - 条目未过期时，锁外读取 64 字节头并 `FileHeader::decode`。解码失败或盐不同：丢弃这把密钥，用 `None` 打开一次，不先返回密钥错误，也不调用派生密钥打开。0 字节文件解不出头，就走这一条；它和没有缓存一样，由现有的 `None` 打开处理。不把 T2「派生打开不创建新库」挪到 CLI 上来改掉这个结果。盐相同：调用 T2 的派生密钥打开，读写和只读按这次打开的模式选择。`SaltMismatch` 再用 `None` 打开一次，不再重试。`Storage(DatabaseLocked)` 原样映射为退出码 4。`Storage(InvalidKey)` 原样映射，消息含 `decryption failed` 时不改写成过期。
  - 主库和 ATTACH 各用自己的规范路径。不得把主库的派生密钥拿去开另一个库。只给一个全局口令时，两个库都用这一个口令，与现在相同。
  - 公开 `Database::open_with_key(..., None)` 不读不写 `keys/`。即使磁盘上已有仍在有效期内、盐和密钥都正确的缓存，结果仍是 `InvalidKey`，缓存字节不变。
  - `key_missing_exit_5_names_flag` 在无口令打开前删除本次运行的 `keys/` 目录。删除发生在 `new --key` 之后。断言仍是退出码 5，stderr 含 `--key` 和 `--password-file`。
- Preserve: 000 的优先级、空口令退出码 2、`:memory:` 拒绝、缺钥字符串、错钥的 `decryption failed`、锁的退出码 4。`list`、`delete`、`completions` 不读缓存，也不调用 `resolve_password`。`e7_encryption_journey` 继续带 `--key` 走完全程。
- Forbidden: 不实现 `key` 子命令，不改 `delete`，不改用户文档。不把缓存放进 `open_with_key` 或 `network/`。不在已提供口令时改读缓存。不在命中时改 `expires_at`。不把密码写入缓存。不改页、WAL、checkpoint。不为 900 秒等待真实时间，过期用改最后 8 字节来制造。
- First test: 在 `tests/cli_test.rs` 增加 `key_cache_second_open_without_password`。用长于 32 字节的密码 `cache-marker-password-0123456789abcdef` 执行 `new --key`，再插入一行可识别文本。插入命令开始前记下 Unix 秒 `t0`，命令退出后记下 `t1`，并读缓存。然后不带任何口令，从这张表 SELECT。实现前这次 SELECT 退出码是 5。实现后退出码 0，stdout 含该文本；`keys/` 里那个文件长度为 77，开头是 `RTk1`，版本字节是 1，`5..37` 等于数据库头的 `20..52`，文件字节不含该密码；目录权限 `mode & 0o777 == 0o700`，文件权限 `mode & 0o777 == 0o600`；`t0 + 900 <= expires_at <= t1 + 900`。这个区间已经包含命令耗时，不要再收成固定的加减秒窗口。
- GREEN condition: 实现前 `cargo test --test cli_test key_cache_second_open_without_password -- --test-threads=1` 失败，第二次打开不是退出码 0。实现后本任务的验证命令通过。下面每条新行为都先有测试并看到失败，再改产品代码：
  - `key_cache_hit_does_not_extend_expiry`：无口令打开成功后，缓存最后 8 字节与打开前相同。
  - `key_cache_expired_exit_5`：把最后 8 字节改成不在未来的值后，无口令打开退出码 5，stderr 含 `key cache expired`、`--key`、`--password-file`、`RTSQL_KEY`。随后正确的 `--key` 打开成功，并把到期时间重新写成未来。
  - `key_cache_copy_is_new_path`：源命令已经退出后，只把主文件复制到一个没有 `.wal`、`.checkpoint` 和缓存的新路径。新路径无口令是退出码 5，stderr 含 `invalid key` 且不含 `decryption failed`。原路径无口令是退出码 0。
  - `key_cache_salt_mismatch_same_as_missing`：两个库都已干净关闭。替换主文件前删掉原路径的 `.wal` 和 `.checkpoint`，再把另一个盐不同的加密库主文件放到原路径。无口令打开退出码 5，stderr 含 `invalid key` 和 `database is encrypted`，不含 `decryption failed`，也不含 `key cache expired`。
  - `key_cache_auth_failure_not_rewritten_as_expired`：保持盐和魔数，换掉缓存里的 32 字节密钥。无口令打开退出码 5，stderr 含 `decryption failed`，不含 `key cache expired`。
  - `key_cache_wrong_password_file_keeps_expiry`：已有有效缓存时只给内容为 `wrong` 的 `--password-file`。退出码 5，最后 8 字节不变。
  - `key_cache_write_failure_keeps_open`：`keys` 路径被一个普通文件占住。`--key` 的 SELECT 退出码 0，stdout 仍有结果，stderr 含 `key cache`，那个占位文件还在。
  - `key_cache_plaintext_and_memory_create_none`：无密钥的明文库 SELECT 成功，且不产生缓存文件。`rtsql :memory: "SELECT 1"` 成功，也不产生 `keys/`。`SELECT 1` 在没有口令时退出码是 0，这与 `tests/memory_db_test.rs` 的 `t4_cli_memory_rejects_key_channels` 相同。
  - `key_cache_lock_is_exit_4`：另一进程持有文件锁，`RTSQL_BUSY_TIMEOUT=0`。缓存有效和已经过期两种情况下，无口令打开都是退出码 4，stderr 含 `database is locked`，不含 `key cache expired`，缓存文件仍在。
  - `key_cache_readonly_open_without_password`：有效缓存存在、前一条命令已经退出并放开锁之后，`--readonly` 从表里 SELECT，退出码 0，stdout 含那一行。
  - `key_cache_attach_uses_own_cache`：两个盐不同的加密库各自有表和可识别文本，也各自有有效缓存。一条不带口令的命令执行 `SELECT note FROM t; ATTACH 'aux' AS aux; SELECT note FROM aux.t` 这种从表查询的语句，不使用没有 FROM 的 `SELECT 1`。两个文本都出现，退出码 0。删掉附加库的缓存后再执行，退出码 5，stderr 含 `invalid key`，不含 `decryption failed`。
  - `key_cache_symlink_shares_canonical_entry`：先用规范路径 `--key` 写入缓存，再通过指向该库的符号链接、不带口令打开，退出码 0。`keys/` 里仍然只有那一个文件。
  - `key_cache_long_name_warns_and_opens`：数据库文件的规范路径超过 127 个操作系统字节。`--key` 打开退出码 0，stderr 含 `key cache`，`keys/` 里没有文件。
  - `key_cache_home_missing_warns_on_path_open`：库文件已经存在且含有可识别文本。测试子进程去掉 `RTSQL_HOME` 和 `HOME`，用含 `/` 的绝对路径和 `--key` 执行从表里的 SELECT。退出码 0，stdout 含该文本，stderr 含 `key cache`。
  - `key_cache_unreadable_warns`：缓存路径上的文件不是 77 字节的 `RTk1` 布局。无口令打开退出码 5，stderr 含 `key cache` 和 `invalid key`，不含 `decryption failed`，也不含 `key cache expired`。
  - `src/cli/key_cache.rs` 的单元测试覆盖：77 字节往返；魔数、版本或长度不对就是无法读取；`expires_at == now` 过期，`now + 1` 有效；时钟 `Result` 失败时当作没有缓存；十六进制为小写；128 字节身份不能缓存，127 字节可以。
  - `key_library_open_ignores_cache`：用 `encryption_key()` 写出一份盐正确、未过期的缓存，再调用公开 `Database::open_with_key(..., None)`。结果是 `InvalidKey`，缓存文件字节不变。
  - `key_missing_exit_5_names_flag` 按上面的方式删除 `keys/`。这一改在缓存写入之前仍然通过，它不是新行为的 RED。
- Verification: 按顺序各跑一次：`cargo test --lib cli::key_cache -- --test-threads=1`，`cargo test --test cli_test key_ -- --test-threads=1`，`cargo test --test encryption_test -- --test-threads=1`，`cargo test --test e2e_test e7_encryption_journey -- --test-threads=1`，然后 `cargo check --offline --tests --no-default-features`。`key_cache_second_open_without_password` 失败表示免口令打开或缓存布局不对。`key_cache_expired_exit_5` 失败表示过期仍能打开，或消息没有点名口令通道。`key_cache_wrong_password_file_keeps_expiry` 失败表示错误口令改用了缓存或刷新了期限。`key_library_open_ignores_cache` 失败表示公开打开读了 CLI 缓存。`key_missing_exit_5_names_flag` 失败表示无口令回归被刚写下的缓存放行。`encryption_test` 或 `e7_encryption_journey` 失败表示公开口令路径或页布局被带偏。`no-default-features` 失败表示新代码没有放进 crypto 条件编译。
- Stop when: 不让公开 `open_with_key` 读取 `keys/` 就无法免口令打开；或者必须先做 `key` 子命令、改 `delete`、或改页格式，缓存才能接上打开路径。

**Invariants**

- 密码字符串进入存储层之后，口令变体仍然调用原来的 `derive_key`。派生变体不调用它。
- 页记录仍是 `12 + 4096 + 16`。新 WAL 帧仍是 `0xE1` 信封，新 checkpoint 仍是 56 字节 `RTs1`。
- 公开 `open_with_key` 的签名不变，并且不读不写缓存。
- 已提供的口令通道失败时不改读缓存。空口令仍是退出码 2。
- 锁冲突仍是退出码 4，先于缺钥和过期文案。
- 本 Cycle 不产生 `key` 子命令，也不改变没有缓存时的 `delete` 输出。

**Acceptance**

- `page_cipher_retains_key_bytes` 证明构造时的 32 字节还在，并且 `encrypt_page` 仍是 4124 字节。
- `derived_open_same_salt_reads_without_password` 与 `derived_readonly_open_reads_existing_page` 证明盐相同的派生密钥能读页，而且这条路径没有密码参数。
- `derived_open_wrong_salt_skips_tampered_page` 证明盐不同返回 `SaltMismatch`，不把被篡改的页读成 `InvalidKey`。
- `derived_open_zero_length_does_not_write_header` 证明派生打开不会把 0 字节文件写成新库。
- `derived_open_plaintext_is_salt_mismatch` 证明未加密的头不会被装上派生密钥。
- `database_encryption_key_matches_page_cipher` 证明口令打开后的会话交得出这 32 字节，明文和内存是 `None`。
- `key_cache_second_open_without_password` 证明 900 秒内同一规范路径可以不带口令打开，缓存不含密码，权限是 `0700` / `0600`，盐来自文件头。
- `key_cache_hit_does_not_extend_expiry` 证明命中不改到期时间。
- `key_cache_expired_exit_5` 证明过期是退出码 5，并点名三条口令通道；正确口令随后仍能打开。
- `key_cache_copy_is_new_path`、`key_cache_salt_mismatch_same_as_missing`、`key_cache_symlink_shares_canonical_entry` 证明缓存按规范路径和盐识别。
- `key_cache_auth_failure_not_rewritten_as_expired` 证明盐一致但密钥不对时仍是 `decryption failed`。
- `key_cache_wrong_password_file_keeps_expiry` 证明已经给出的错误密码文件不改用缓存。
- `key_cache_write_failure_keeps_open`、`key_cache_long_name_warns_and_opens`、`key_cache_home_missing_warns_on_path_open`、`key_cache_unreadable_warns` 证明这些缓存故障不改变打开结果，stderr 含 `key cache`。
- `key_cache_plaintext_and_memory_create_none` 证明明文库和 `:memory:` 不产生缓存。
- `key_cache_lock_is_exit_4` 证明有效缓存和过期缓存遇到锁都是退出码 4。
- `key_cache_readonly_open_without_password` 与 `key_cache_attach_uses_own_cache` 证明只读打开和 ATTACH 使用各自路径上的缓存，不用主库的密钥去开另一个盐。
- `key_library_open_ignores_cache` 证明公开 `open_with_key(..., None)` 在有效缓存存在时仍是 `InvalidKey`。
- `key_missing_exit_5_names_flag` 在删掉本次 `keys/` 后仍是退出码 5。
- `encryption_test` 与 `e7_encryption_journey` 通过，说明公开口令路径和既有加密行程还在。`cargo check --offline --tests --no-default-features` 通过，说明新路径没有进无 crypto 的构建。

**Verification**

本 Cycle 的判定就是下面这些命令，串行，每条 `--test-threads=1`，按这个顺序各跑一次。T2 完成时跑前两条。T3 完成时跑后五条。前两条所覆盖的文件若在 T3 中没有再改，就沿用 T2 那次结果，不重跑。

1. `cargo test --lib storage::crypto::tests -- --test-threads=1`
2. `cargo test --lib storage::file_storage:: -- --test-threads=1`
3. `cargo test --lib cli::key_cache -- --test-threads=1`
4. `cargo test --test cli_test key_ -- --test-threads=1`
5. `cargo test --test encryption_test -- --test-threads=1`
6. `cargo test --test e2e_test e7_encryption_journey -- --test-threads=1`
7. `cargo check --offline --tests --no-default-features`

跨进程的场景走 `CARGO_BIN_EXE_rtsql`。库打开场景直接调用 `FileStorage` 或公开的 `Database::open_with_key`。不新增测试外壳，也不为这次运行编号。不把验证改成全量：本 Cycle 不改页记录、WAL 帧、checkpoint 位点、锁等待和恢复生命周期，也不到发布或迁移门槛。缓存文件只由 CLI 读写。

**Gate 2 Readiness**

PASS。检查项没有 BLOCKED，没有 SKIPPED。批准来自本次 goal，不是跳过。Persisted Evidence: none。

**Risks and Notes**

- `key_missing_exit_5_names_flag` 若不删除 `keys/`，`new --key` 留下的有效缓存会让它从退出码 5 变成 0。这是本 Cycle 要改的那一条，不是权限去改其他 `key_` 测试。
- 其余 `key_` 测试和 `e7_encryption_journey` 都带着口令。成功的缓存写入不产生 stderr。不要为了警告去改它们的成功断言。
- 非 TTY 的错误终态是一行 JSON，警告是额外的 stderr 行。测试用子串断言。
- 锁外读头和持锁后的盐可能不一致。只退回 `None` 一次。不要循环。
- 警告文本除 `key cache` 以外的措辞、以及同目录临时文件的名字，不改变验收。
- 十六进制长度总是偶数。拒绝条件是大于 255，因此 128 字节路径是第一条失败，不需要构造 255 个字符的名字。
- 000 留下的非 Unicode 口令 Minor 不属于本 Cycle。
- Iteration 002 仍不展开。

**Requirements Traceability Matrix**

| Requirement | Task | First Test |
|---|---|---|
| database-encryption「派生密钥限期缓存」 | T2 | `page_cipher_retains_key_bytes` |
| database-encryption「派生密钥限期缓存」 | T3 | `key_cache_second_open_without_password` |
| database-encryption「密钥通道与 CLI 映射」 | T3 | `key_cache_wrong_password_file_keeps_expiry` |
| database-encryption「密钥派生与打开面」 | T3 | `key_library_open_ignores_cache` |

没有 Simplified 行。T1 的行已在 Iteration 000 验收。`delete` 与「密钥缓存子命令」属于 T4、T5，不在本 Cycle。T6 不在本 Cycle。

## Act Response

- Status: reported

### 实际改动

T2 让打开路径能交出并接受 32 字节派生密钥。

- `PageCipher` 保存 `new` 收到的 32 字节，`key_bytes()` 返回副本。`encrypt_page` 仍是 4124 字节。
- `DerivedOpenError` 有 `SaltMismatch` 和 `Storage(StorageError)`，由 `src/storage/mod.rs` 以 `pub(crate)` 再导出。不新增公开 `StorageError` 变体。
- crypto 构建用内部 `OpenSecret` 区分口令和派生密钥。口令变体仍调用 `derive_key`。派生变体不接收密码，也不调用 `derive_key`。
- `FileStorage::open_derived_with_lock_io_failpoint` 接受密钥、盐、`lock_wait` 和现有 `IoFailPointSlot`。`open_readonly_derived_with_lock` 不接收 failpoint。顺序仍是锁，再解头。盐不同或头未加密返回 `SaltMismatch`，不读页。盐相同则用调用方的 32 字节构造 `PageCipher`。0 字节文件不写头，返回 `Storage(InvalidKey)`。
- `Database` 增加私有 `encryption_key`。`open_internal` 的后半段抽出 `assemble`，在 `page_cipher()` 移入恢复之前复制 `key_bytes()`。明文库和 `:memory:` 是 `None`。`encryption_key()` 交出这个副本。`open_with_derived_key` 与 `open_readonly_with_derived_key` 走同一条组装。公开 `open_with_key`、`open_with_lock_wait`、`open_readonly_with_lock_wait` 的签名不变。
- `no-crypto` 构建不编译 `PageCipher`、`DerivedOpenError` 和这些新函数。

T3 让 CLI 在打开和 ATTACH 上使用 77 字节限期缓存。

- 新文件 `src/cli/key_cache.rs` 只在 `cli` 与 `crypto` 同时启用时编译。布局是 `RTk1`、版本 1、盐、AES-256 密钥、`expires_at`。文件名是规范路径操作系统字节的小写十六进制，长度大于 255 则不写。目录 `keys/` 设为 `0700`，文件设为 `0600`。写入是同目录临时文件、`sync_all`、再 `rename`。
- `open_database` 是主库和 ATTACH 的同一个打开函数。`:memory:` 不进入。有口令时不读缓存；打开成功且 `encryption_key()` 为 `Some` 才写缓存，失败只写 stderr 里的 `key cache`，不改退出码。无口令时才读缓存。过期且 `None` 打开得到 `InvalidKey` 时，detail 换成点名三条口令通道的过期句子，现有映射只加一次 `invalid key:`。盐预检在锁外进行；不一致或解不出头就 `None` 打开一次，不调用派生打开。盐一致才派生打开。`SaltMismatch` 再 `None` 打开一次。`DatabaseLocked` 和含 `decryption failed` 的 `InvalidKey` 原样返回。命中不改 `expires_at`。
- `src/cli/mod.rs` 的 `open_main_or_attach` 把 `execute_command_inner_mode` 和 `attach_database` 接到这个函数。无 crypto 构建仍走原来的口令打开。
- `key_missing_exit_5_names_flag` 在 `new --key` 之后、无口令打开之前删除本次 `keys/`。

### 与计划的偏差

`database_encryption_key_matches_page_cipher` 在核对口令打开的 `encryption_key()` 之后，又用同一把密钥和盐调用 `Database::open_with_derived_key` 与 `open_readonly_with_derived_key`。计划点名的断言仍在。加这两次打开，是因为 T2 要求这两条 `pub(crate)` 函数，而指定测试原先只比较 `FileStorage`；不调用它们时，集成测试构建会把它们当成未使用代码。影响是这条测试多一次读写恢复和一次只读打开，并锁住库会话的派生打开。

### 自检

crypto 构建里，`IsolationLevel` 只出现在被条件编译去掉的无 crypto 打开分支，集成测试编译因此警告未使用导入。导入已改成只在无 crypto 时编译。之后的验证编译没有新警告。没有遗留 Minor。

### 验证

T2 先行失败：

- `cargo test --lib storage::crypto::tests::page_cipher_retains_key_bytes -- --test-threads=1` 退出码 101。`key_bytes` 不存在，编译失败。
- 补上 `key_bytes` 后同一命令退出码 0，1 passed，0 failed。
- `cargo test --lib storage::file_storage::tests::derived_open_same_salt_reads_without_password -- --test-threads=1` 退出码 101。派生打开、`DerivedOpenError` 和 `encryption_key` 都不存在，编译失败。

T2 完成命令，各一次：

- `cargo test --lib storage::crypto::tests -- --test-threads=1` 退出码 0。10 passed，0 failed。`page_cipher_retains_key_bytes` 通过，4124 字节记录还在。
- `cargo test --lib storage::file_storage:: -- --test-threads=1` 退出码 0。18 passed，0 failed，1 ignored。派生打开、`encryption_key`、`encrypted_db_on_disk_shape` 和 `wrong_key_fails_on_first_read` 都通过。

T3 没有再改这两条命令覆盖的文件，沿用上面的结果，不重跑。

T3 先行失败：

- `cargo test --test cli_test key_cache_second_open_without_password -- --test-threads=1` 退出码 101。1 failed。不带口令的 SELECT 是退出码 5，不是 0。
- `cargo test --test cli_test key_cache_ -- --test-threads=1` 退出码 101。2 passed，14 failed。当时还没有缓存，免口令打开、过期、权限和警告都达不到。`key_cache_plaintext_and_memory_create_none` 与 `key_cache_salt_mismatch_same_as_missing` 在没有缓存时已经是要求的结果，所以先通过。

T3 完成命令，各一次：

- `cargo test --lib cli::key_cache -- --test-threads=1` 退出码 0。7 passed，0 failed。77 字节往返、坏布局、过期边界、时钟失败、小写十六进制、128/127 字节文件名，以及 `key_library_open_ignores_cache` 通过。
- `cargo test --test cli_test key_ -- --test-threads=1` 退出码 0。32 passed，0 failed。免口令打开、过期、复制、盐、认证失败、错误密码文件、写失败、明文和内存、锁、只读、ATTACH、符号链接、长路径、缺 HOME、坏缓存，以及删掉 `keys/` 后的 `key_missing_exit_5_names_flag` 都通过。
- `cargo test --test encryption_test -- --test-threads=1` 退出码 0。15 passed，0 failed。公开口令路径和页布局还在。
- `cargo test --test e2e_test e7_encryption_journey -- --test-threads=1` 退出码 0。1 passed，0 failed。
- `cargo check --offline --tests --no-default-features` 退出码 0。新路径没有进无 crypto 的构建。

## Plan Review

- Review Result: accepted

**Findings**

- 非阻塞 Minor，Act 偏离：`database_encryption_key_matches_page_cipher` 在核对口令打开的 `encryption_key()` 与 `FileStorage::page_cipher().key_bytes()` 之后，又调用 `Database::open_with_derived_key` 和 `open_readonly_with_derived_key`。计划点名的断言都在，明文和内存仍是 `None`。Act Response「与计划的偏差」写的原因与代码一致：T2 要求这两条 `pub(crate)` 函数，而指定测试原先只比较 `FileStorage`。这不使既有 Acceptance 失败。
- 其余实现与 Act Response、Task Definition 一致。`PageCipher` 留下构造时的 32 字节，`encrypt_page` 仍写出 4124 字节。`DerivedOpenError` 只有 `SaltMismatch` 和 `Storage`，由 `src/storage/mod.rs` 以 `pub(crate)` 再导出。口令变体仍调用 `derive_key`；派生变体用调用方的 32 字节构造 `PageCipher`，盐不同或头未加密时在读页之前返回 `SaltMismatch`。0 字节文件不写头。`encryption_key()` 在 `page_cipher()` 移入恢复之前复制。公开 `open_with_key`、`open_with_lock_wait`、`open_readonly_with_lock_wait` 的签名未改。
- `open_database` 是主库和 ATTACH 的同一个打开函数，`:memory:` 不进入。有口令时不读缓存；成功且 `encryption_key()` 为 `Some` 才写 77 字节缓存。无口令时才读。过期且 `None` 打开得到 `InvalidKey` 时换成点名三条通道的句子，映射只加一次 `invalid key:`。盐预检在锁外；不一致或解不出头就 `None` 打开一次。`SaltMismatch` 再 `None` 打开一次。`DatabaseLocked` 和页认证失败的 `InvalidKey` 原样返回。命中不改最后 8 字节。`list`、`delete`、`completions` 仍不调用 `resolve_password`，也不进入这个打开函数。`no-crypto` 不编译 `key_cache`、`DerivedOpenError` 和 `encryption_key`。
- 没有构成阻塞的 Plan 遗漏、Plan 错误、Act 偏离、现状变化或新证据。

**Evidence**

- 本 Cycle 的产品 diff 是 `2fe0185..ce50210`。工作区干净，HEAD 就是 Act 提交 `ce5021014b72c852d0b2fbb70fca4bf98d86df75`。Iteration 000 的正文和它已接受的产品结论没有被这次提交改写。
- `src/storage/crypto.rs` 的 `PageCipher` 增加私有 `key`，`key_bytes()` 返回副本。`page_cipher_retains_key_bytes` 断言这 32 字节，并且 `encrypt_page` 的长度仍是 `ENCRYPTED_PAGE_RECORD_SIZE`。
- `src/storage/file_storage.rs` 的 `open_with_secret` 先锁再解头。`OpenSecret::Password` 的缺钥、明文带钥和 `derive_key` 字符串与 000 相同。`OpenSecret::Derived` 在 `!encrypted` 或盐不同时返回 `SaltMismatch`，不调用 `decrypt_page`。`file_len == 0` 的派生打开返回 `Storage(InvalidKey)`，测试断言长度仍是 0。读写派生打开接收 `IoFailPointSlot`，只读派生打开不接收。`no-crypto` 的 `encryption is not available in this build` 未改。
- `src/database.rs` 的 `assemble` 在恢复移走 `wal_cipher` 之前执行 `encryption_key = wal_cipher.as_ref().map(|cipher| cipher.key_bytes())`。明文和 `:memory:` 因此是 `None`。`open_with_derived_key` 与 `open_readonly_with_derived_key` 走同一条组装，失败包进 `DerivedOpenError::Storage`。
- `src/cli/key_cache.rs` 的布局是 `RTk1`、版本 1、盐、密钥、小端 `expires_at`，共 77 字节。文件名是规范路径操作系统字节的小写十六进制，长度大于 255 则不写。目录 `0700`，文件 `0600`，写入是同目录临时文件、`sync_all`、再 `rename`。`expires_at > now` 才有效。`open_database` 按上面的口令、过期、盐和错误分支分派。`key_library_open_ignores_cache` 调用公开 `Database::open_with_key(..., None)`，断言 `InvalidKey` 且缓存字节不变。
- `src/cli/mod.rs` 的 `open_main_or_attach` 把 `execute_command_inner_mode` 和 `attach_database` 接到 `open_database`。`:memory:` 仍走 `open_in_memory`。无 crypto 仍走原来的口令打开。`open_error_status` 与 `attach_open_failure` 仍把 `DatabaseLocked` 映射为退出码 4，把 `InvalidKey(detail)` 映射为 `invalid key: {detail}`。
- `tests/cli_test.rs` 的 `key_missing_exit_5_names_flag` 在 `new --key` 之后删除本次 `keys/`。`key_cache_second_open_without_password` 覆盖免口令打开、77 字节、盐、不含密码、`0700` / `0600` 和 `t0 + 900 <= expires_at <= t1 + 900`。过期、复制、盐替换、认证失败、错误密码文件、写失败、明文和内存、锁、只读、ATTACH、符号链接、长路径、缺 `HOME`、坏缓存都有对应断言。
- Persisted Evidence 为 none，不要求 `evidence/` 目录。
- 验证沿用 Act Response「验证」一节，本次没有重跑。覆盖这些结论的代码在报告之后没有变化：T2 先行 `page_cipher_retains_key_bytes` 与 `derived_open_same_salt_reads_without_password` 退出码 101。完成后 `cargo test --lib storage::crypto::tests -- --test-threads=1` 退出码 0，10 passed，0 failed；`cargo test --lib storage::file_storage:: -- --test-threads=1` 退出码 0，18 passed，0 failed，1 ignored。T3 先行 `key_cache_second_open_without_password` 退出码 101，不带口令的 SELECT 是退出码 5。完成后 `cargo test --lib cli::key_cache -- --test-threads=1` 退出码 0，7 passed，0 failed；`cargo test --test cli_test key_ -- --test-threads=1` 退出码 0，32 passed，0 failed；`cargo test --test encryption_test -- --test-threads=1` 退出码 0，15 passed，0 failed；`cargo test --test e2e_test e7_encryption_journey -- --test-threads=1` 退出码 0，1 passed，0 failed；`cargo check --offline --tests --no-default-features` 退出码 0。代码与这些结论没有矛盾。

**Follow-up Decision**

既有 Acceptance 已满足。上面的 Minor 不需要当前 Cycle 修复，也不需要新的执行依据。Iteration Plan 保持不变。没有 Issue 候选。本次审查不展开 Iteration 002；T4、T5、T6 仍只在 change `tasks.md` 的 Map 中。

**Next Cycle**

None

**Next Iteration**

None
