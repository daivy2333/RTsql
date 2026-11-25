# Iteration 002 / Cycle 000: 管理缓存并改文档

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T4、T5、T6
- Inherited scope: Iteration 001 已交付的派生密钥打开和 77 字节限期缓存。口令打开成功后写入缓存。900 秒内同一规范路径可以不带口令打开，命中不改 `expires_at`。过期、盐不一致、复制到新路径、错误密码文件、库 API 无密钥打开，都保持 001 的结果。`--key` 高于 `--password-file`，高于 `RTSQL_KEY`。空口令仍是退出码 2。页记录仍是 4124 字节。
- Excluded scope: 不改口令优先级、缓存字节布局、派生密钥打开和公开 `open_with_key` 的签名。不改页格式、WAL 帧、checkpoint 位点和伴生文件密封。不做密钥轮换，不做加密性能基线，不消费 I057。不改 `.agents/docs/SNAPSHOT.md`、`.agents/docs/tasks.md`、`.agents/memory/improvements.md`。

**Objective**

`key set`、`key remove`、`key status` 可以写入、删除和查看这条派生密钥缓存。`delete` 去掉已有缓存，没有缓存时输出与现在相同。用户文档与这些结果一致，不再把新通道写成没有或只有两条。

**Investigation Facts**

- Starting point: Iteration 001 的 `iterations/001-cache-on-open/000-initial.md` 已核对。Plan Context 为 `ready`，Act Response 为 `reported`，Review Result 为 `accepted`。该审查的 Next Cycle 与 Next Iteration 都是 None，因为那次审查不展开 002。本次只新增本目录，不改写 000 或 001 的 Plan Context，也不改写已接受的 Review。
  - 001 的实际改动：`PageCipher` 留下构造时的 32 字节，`key_bytes()` 返回副本，`encrypt_page` 仍是 4124 字节。`DerivedOpenError` 只有 `SaltMismatch` 和 `Storage`。crypto 构建用 `OpenSecret` 区分口令和派生密钥；派生变体不调用 `derive_key`。`Database::encryption_key()` 在 cipher 移入恢复之前复制这 32 字节，明文和 `:memory:` 是 `None`。`open_with_derived_key` 与 `open_readonly_with_derived_key` 是 `pub(crate)`。公开 `open_with_key` 的签名未改。`src/cli/key_cache.rs` 只在 `cli` 与 `crypto` 同时启用时编译。缓存是 77 字节 `RTk1`。`open_database` 是主库和 ATTACH 的同一个打开函数。有口令时不读缓存；成功且 `encryption_key()` 为 `Some` 才写缓存，失败只在 stderr 写 `key cache`。无口令时才读。`no-crypto` 不编译这条路径。
  - 001 的验证，沿用 Act Response「验证」和 accepted Review 的 Evidence，本次不重跑：T2 先行 `page_cipher_retains_key_bytes` 与 `derived_open_same_salt_reads_without_password` 退出码 101。完成后 `cargo test --lib storage::crypto::tests -- --test-threads=1` 退出码 0，10 passed，0 failed；`cargo test --lib storage::file_storage:: -- --test-threads=1` 退出码 0，18 passed，0 failed，1 ignored。T3 先行 `key_cache_second_open_without_password` 退出码 101，不带口令的 SELECT 是退出码 5。完成后 `cargo test --lib cli::key_cache -- --test-threads=1` 退出码 0，7 passed，0 failed；`cargo test --test cli_test key_ -- --test-threads=1` 退出码 0，32 passed，0 failed；`cargo test --test encryption_test -- --test-threads=1` 退出码 0，15 passed，0 failed；`cargo test --test e2e_test e7_encryption_journey -- --test-threads=1` 退出码 0，1 passed，0 failed；`cargo check --offline --tests --no-default-features` 退出码 0。
  - 该审查的非阻塞 Minor 是 `database_encryption_key_matches_page_cipher` 额外调用了两条 `pub(crate)` 派生打开。本 Cycle 不处理。000 留下的非 Unicode 口令 Minor 也不处理。
  - 产品实现在 `ce5021014b72c852d0b2fbb70fca4bf98d86df75`。审查提交是 `0275d28c132276cbb4c30cd7976e0a579f907563`，只改了 001 的 Cycle 和 change `tasks.md`。规划时分支 HEAD 就是这个审查提交，工作区干净。
- Current-State Evidence: 下面是本 Cycle 新读到的、T4、T5、T6 要改的代码和句子。001 的打开路径沿用上一段，不再展开。
  - `src/cli/mod.rs` 的 `Command` 没有 `key`。子命令是 `New`、`List`、`Schema`、`Dump`、`Restore`、`Import`、`Delete`、`Checkpoint`、`Check`、`Stats`、`Sample`、`Profile`、`Completions`。全局 `--key` 与 `--password-file` 已是 `global = true`。`--readonly` 在任一子命令上于口令解析之前返回退出码 2。空 `--key`，以及没有更高通道时的空 `RTSQL_KEY`，在分派前对所有命令返回 `key must not be empty`，退出码 2。
  - `execute_command` 只让 `List`、`Delete`、`Completions` 跳过 `resolve_password`。其余命令，包括会打开库的子命令，都解析口令。`lifecycle_db_target` 对 `new`、`schema`、`dump`、`restore`、`delete`、`checkpoint`、`check` 返回库名；`:memory:` 因此在读密码文件之前以退出码 2 拒绝，消息含 `:memory: is only supported by the main command`。`stats`、`sample`、`profile`、`import`、`list`、`completions` 不在这个守卫里。
  - `open_error_status` 把 `DatabaseLocked` 映射为退出码 4，消息含 `database is locked`；把 `InvalidKey(detail)` 映射为 `invalid key: {detail}`，退出码 5。非 TTY 的错误终态由 `emit_error_status` 包成一行 JSON。成功状态没有消息。
  - `src/cli/key_cache.rs` 的 `store_derived_key`、`cache_path_for`、`identity_path`、`read_header` 都是私有的。文件存在时身份路径是 `canonicalize`，否则是调用方给的路径。名字是身份路径操作系统字节的小写十六进制，长度大于 255 则不能形成。目录是 `rtsql_home()?.join("keys")`。`store_derived_key` 用头里的盐和 `now + 900` 调用 `write_atomic`，目录 `0700`，文件 `0600`。它的失败文本里已经有 `cache name is too long`、`system clock is unavailable`，以及 `rtsql_home` 的 `neither RTSQL_HOME nor HOME is set; cannot resolve database name`。`open_database` 在有口令时调用 `Database::open_with_lock_wait` 或只读对应函数；成功且 `encryption_key()` 为 `Some` 才写缓存，写失败只警告。无口令时读缓存。
  - `FileStorage::open_with_key` 对错误口令仍然返回成功，第一次读页才是 `InvalidKey`，消息含 `decryption failed (wrong key or corrupted page)`。`Database::open_with_lock_wait` 会在返回前装入目录并读页，因此错误口令到 CLI 时已经是 `Err(InvalidKey)`，不是一个带错钥的 `Ok`。明文库带口令在头校验处就是 `InvalidKey`，消息含 `database is not encrypted`。加密库不带口令的消息含 `database is encrypted, supply --key, --password-file, or RTSQL_KEY`。明文库不带口令会 `Ok`，`encryption_key()` 为 `None`。
  - `src/cli/lifecycle.rs` 的 `delete_db` 先 `resolve_existing_db`。库不存在是 `ExitStatus::General`，消息是 `{path} does not exist`。`--dry-run` 不取锁，直接 `delete_file_family(..., true)`。实删先 `try_lock`，`WouldBlock` 返回 `ExitStatus::Locked`，消息含 `database is locked`，不进入删除。`delete_file_family` 的顺序是 `.wal`、`.checkpoint`、主文件。存在则 `deleted {path} ({n} bytes)` 或 dry-run 的 `would delete {path} ({n} bytes)`；不存在则 `absent {path}`。这些行用 `\n` 接起来，再经 `emit_stdout` 多一个末尾换行。没有缓存行。`delete` 不调用 `resolve_password`，也不打开库。
  - `render` 的列来自调用方。JSON 是 `{"columns":[...],"rows":[[...]]}`。`serde_json::Value::Null` 在 table、csv、tsv 里是空单元格，在 JSON 里是 `null`。`Number` 显示为数字。table 把超过 64 个字符的单元格截成前 61 个字符加 `...`。`kind` 是 TTY 用 table，非 TTY 用 json，显式 `--format` 覆盖。`tests/cli_test.rs` 的 stdout 不是 TTY。`emit_stdout` 在文本后再写一个 `\n`。
  - `resolve_db_path`：参数含 `/` 时按路径使用，否则是 `<rtsql_home>/db/<name>.db`。`rtsql_home` 使用 `RTSQL_HOME`，否则 `$HOME/.rtsql`。
  - 无 crypto 的既有消息是 `encryption is not available in this build`。`src/cli/mod.rs` 顶部只有 `#[cfg(feature = "crypto")] mod key_cache;`。`open_main_or_attach` 在无 crypto 时仍是口令打开。
  - 测试入口：`run_cli` 把 `RTSQL_HOME` 指到临时目录并清掉 `RTSQL_KEY`。`create_encrypted_note` 用密码 `pw` 建库并插入一行，因此会留下有效缓存。`read_only_cache`、`cache_file_paths`、`cache_name_for`、`run_cli_without_home`、`run_cli_env` 已经在 `tests/cli_test.rs`。`cache_name_for` 对存在的文件做 `canonicalize`。锁的现成做法是测试进程 `try_lock`，并设 `RTSQL_BUSY_TIMEOUT=0`。
  - 文档里仍把新通道写成没有或只有两条的句子，行号是本次读到的位置：
    - `README.md` 与 `README.zh-CN.md` 的约 120 行是 `delete` 只提到 `.db`、`.wal`、`.checkpoint`。约 131 行只写 `RTSQL_KEY` 与 `--key` 的优先级。约 145 行的缺钥说明只讲未提供密钥、明文带钥和错误密钥。约 196 行的加密库句子只点 `--key`。约 203 行的 `:memory:` 句子只点 `--key` 与 `--readonly`。约 368 行写明不包含密钥管理子命令、密钥缓存和 `--password-file`。
    - `rtsql-docs/SKILL.md` 约 26 行只建议用 `RTSQL_KEY` 代替命令行密钥。约 132 行拒绝 `:memory:` 的生命周期子命令、`--key` 和 `--readonly`。约 143 行写 `--key` 与 `RTSQL_KEY` 两条。约 170 行的 `RTSQL_KEY` 只说显式 `--key` 优先。约 337 行只说内存库 import 配 `--key` 是退出码 2。约 368 行只说 `--key` 覆盖 `RTSQL_KEY`。约 372 行的缺钥动作只点 `--key` 或 `RTSQL_KEY`。约 452 行只说只读加密库照常带 `--key`。约 502 行只说通过 `--key` 或 `RTSQL_KEY` 提供密钥。
- Code and Critical Path:
  - 今天没有 `rtsql key`。`rtsql delete` 停在 `delete_db` → `delete_file_family`，不看 `keys/`。
  - `key set` 要在 `open_database` 之外另走口令打开。`open_database` 会在无口令时读缓存，并把写失败降成警告。
  - `delete` 必须在主文件还在时取得规范路径。主文件删除之后，`canonicalize` 会失败，身份会退回未经规范的路径，从而找不到已经按规范路径写下的缓存。

**Implementation Guidance**

本段只记录方案和顺序。与下面 Task Definition 冲突时以 Task Definition 为准。

选定：

- 三个子命令的 crypto 实现放在 `src/cli/key_cache.rs`，由 `src/cli/mod.rs` 分派。缓存布局、路径和写入仍只有这一处。无 crypto 的构建仍解析这三个子命令，但处理函数不引用 `key_cache`，直接返回退出码 1。
- `key set` 使用 `Database::open_with_lock_wait` 和本次命令已经解析的口令，并传入现有的 `lock_wait`。不调用 `open_database`。只有打开 `Ok` 且 `encryption_key()` 为 `Some` 才写入。写入复用现有的 77 字节原子写。写失败是退出码 1，不是警告。
- `key remove` 与 `key status` 不调用 `resolve_password`，因此一个用不到的缺失密码文件不会让它们失败。
- `delete` 向缓存模块查询路径。名字过长、基目录解析失败或规范路径取不到时，家族删除照旧，不加缓存行，也不写额外 stderr。无 crypto 的 `delete` 不引用缓存模块。
- 文档只改 Investigation Facts 里点名的那些句子。

被替代的做法：

- `key set` 复用 `open_database`。无口令时会读缓存，写失败也只会警告。
- 不给口令的 `key set` 另设退出码 2。其他开库命令对缺钥使用退出码 5，空字符串已经是退出码 2。
- 十六进制名字不能形成时，`status` 以退出码 0 报告 `absent` 和空的缓存路径。D4 已把这个身份定为不能使用缓存，状态列也没有这个值。
- 盐不一致优先于过期。打开先看过期，`status` 若相反，下一次打开的消息会对不上。
- `remove` 和 `status` 先解析口令再丢弃。缺失的密码文件会让不读口令的命令失败。
- 无 crypto 构建不注册 `key` 子命令。clap 会把它报成用法错误，退出码是 2，不是 1。
- 无 crypto 的三个子命令在 `:memory:` 守卫之前就返回退出码 1。`:memory:` 的既有用法错误会被盖掉。
- `delete` 在 `lifecycle` 再写一套十六进制文件名。两套规则会分开。基目录解析失败时让 `delete` 失败，也会让不含 HOME 的路径形式删除不再成功。
- 缓存不存在时也印一行 `absent`。现有删除输出都会多一行。
- 为了证明无 crypto 的退出码 1，把本 Iteration 的验证改成 `cargo check` 或全量。Map 写明的受影响回归只有下面 Verification 的两条 `cli_test`。

顺序：先完成 T4 的先行测试和实现，再做 T5，最后改 T6。T5 用现有的口令打开留下缓存，不依赖 `key set`。T6 在子命令和删除的句子都已经确定之后再改。

**Task Definitions**

### T4: `key set`、`key remove`、`key status`

- Requirement/Scenario: 「密钥缓存子命令」的四个场景；「派生密钥限期缓存」里 `key status` 能读到到期时间且命中不改它。不包含 `delete` 的缓存行
- Depends on: Iteration 001 已完成
- Targets: `src/cli/mod.rs` 的 `Command`、口令分派、`lifecycle_db_target` 和命令分派；`src/cli/key_cache.rs` 的三个子命令；`tests/cli_test.rs` 的新增 `key_set_*`、`key_status_*`、`key_commands_*` 测试
- Current behavior: 没有 `rtsql key`。缓存只由口令打开写入，只能等它过期，不能查看或单独删除。`open_database` 在无口令时会使用缓存。
- Required behavior:
  - 命令形状是 `rtsql key set <db>`、`rtsql key remove <db>`、`rtsql key status <db>`。库参数使用 `resolve_db_path`。`:memory:` 走现有的生命周期守卫，退出码 2，消息含 `:memory:`，不创建 `keys/`。`--readonly` 仍由现有守卫拒绝，本任务不改那条守卫。
  - `set` 调用 `resolve_password`。`remove` 和 `status` 不调用。三者都仍受分派前的空口令检查。
  - `set` 先确认数据库文件存在。不存在时退出码 1，消息沿用 `{path} does not exist`，不创建文件，也不创建 `keys/`。存在时用口令调用 `Database::open_with_lock_wait`，传入本次的 `lock_wait`。不调用 `open_database`，因此无口令时不读缓存。
  - 打开返回 `InvalidKey` 时退出码 5，缓存字节不变。这覆盖错误口令、明文库带口令、加密库完全不给口令。打开返回 `DatabaseLocked` 时退出码 4，缓存字节不变。其他打开错误沿用 `open_error_status`。
  - 打开成功且 `encryption_key()` 为 `None`：先 `close`，再退出码 5，消息含 `database is not encrypted`，不写缓存。`close` 的错误不把这个退出码改成 1。
  - 打开成功且 `encryption_key()` 为 `Some`：用现有原子写覆盖缓存，盐来自文件头，`expires_at` 重新计算为现在加 900 秒。然后 `close`。写失败时仍关闭，退出码 1，stderr 保留写入错误里的 `cache name is too long`、`system clock is unavailable` 或 `neither RTSQL_HOME nor HOME is set`。写成功且 `close` 失败时退出码 1，已写上的缓存保留。写和关闭都成功时退出码 0，不调用 `emit_stdout`，stdout 为空。
  - `remove` 不打开数据库，不删除数据库文件。缓存路径能形成且文件存在时删除它，stdout 一行 `removed <cache path>`。文件不存在时 stdout 一行 `absent <cache path>`。两次都是退出码 0。数据库文件不存在时仍按解析后的路径计算缓存身份，不因此失败。
  - `status` 不打开数据库。名称能解析、缓存路径能形成、并且不需要在时钟失败时判断过期时，退出码 0。用 `render` 和 `kind` 输出一行。列名依次是 `database`、`cache`、`state`、`expires_at`、`salt_match`。`database` 是 `resolve_db_path` 的显示文本。`cache` 是缓存文件的显示文本。`state` 只使用 `active`、`expired`、`absent`、`salt-mismatch`、`unreadable`。`salt_match` 只使用 `yes`、`no`、`unknown`。`expires_at` 在 JSON 里是数字或 `null`。任何格式的输出都不含本次口令，也不含缓存里那 32 字节派生密钥。
  - 状态按这个顺序决定。缓存文件不存在：`absent`，`expires_at` 为 `null`，`salt_match` 为 `unknown`。文件存在但魔数、版本或长度不对：`unreadable`，`expires_at` 为 `null`，`salt_match` 为 `unknown`，退出码仍是 0。文件能解码但时钟读不出：退出码 1，消息含 `system clock is unavailable`，不输出行。能解码且 `expires_at <= now`：`expired`，`expires_at` 是文件里的整数。能解码、未过期、头盐与缓存盐不同：`salt-mismatch`。能解码、未过期、头盐相同：`active`。能解码、未过期、数据库文件不存在或头解不出：`active`，`salt_match` 为 `unknown`。能比较盐时，`salt_match` 在相同、不同、不能比较时分别是 `yes`、`no`、`unknown`，包括状态为 `expired` 的时候。
  - 身份路径与打开相同：文件存在时用 `canonicalize`，否则用 `resolve_db_path` 的结果。基目录解析失败时三个子命令都退出码 1，消息含 `neither RTSQL_HOME nor HOME is set`，不创建 `keys/`。十六进制名字不能形成时同样退出码 1，消息含 `cache name is too long`，不创建 `keys/`，不删除数据库。`set` 的这两项发生在口令已经接受之后；口令错误仍先是退出码 5。
  - 无 crypto 构建解析这三个子命令。执行时退出码 1，消息含 `encryption is not available in this build`，不创建 `keys/`。空口令、`--readonly` 和 `:memory:` 的既有守卫仍在这之前。
- Preserve: 001 的免口令打开、过期、盐、权限和 `open_with_key(..., None)` 不读缓存。`list`、`delete`、`completions` 仍不调用 `resolve_password`。公开签名、4124 字节记录和缓存的 77 字节布局不变。
- Forbidden: 不在 `key set` 里读缓存。不把派生密钥或密码写进 `status`。不让 `remove` 删除数据库文件。不把这三个子命令放进公开库 API 或 `network/`。不改 `delete`，不改用户文档。不为无 crypto 的退出码新增验证命令。
- First test: 在 `tests/cli_test.rs` 增加 `key_set_status_remove`。用长于 32 字节的密码 `cache-marker-password-0123456789abcdef` 执行 `new --key` 并插入一行可识别文本。删掉这次留下的缓存文件后执行 `rtsql --key <该密码> key set <db>`。实现前 clap 不认识 `key`，命令不会以退出码 0 结束。实现后这次 `set` 退出码 0，stdout 为空。`set` 开始前记下 Unix 秒 `t0`，命令退出后记下 `t1`。随后 `key status` 退出码 0，JSON 的 `state` 是 `active`，`salt_match` 是 `yes`，`t0 + 900 <= expires_at <= t1 + 900`，stdout 不含该密码，也不含缓存 `37..69` 的 32 字节；不带口令的 SELECT 退出码 0。再 `key remove`，退出码 0，stdout 含 `removed` 和该缓存路径，数据库文件仍在；不带口令的 SELECT 退出码 5。对同一路径再 `key remove`，退出码 0，stdout 含 `absent`。
- GREEN condition: 实现前 `cargo test --test cli_test key_set_status_remove -- --test-threads=1` 失败。实现后本任务的验证命令通过。下面每条新行为都先有测试并看到失败，再改产品代码：
  - `key_set_wrong_or_plaintext_leaves_cache`：加密库已有缓存时 `key set --key wrong` 退出码 5，stderr 含 `decryption failed`，最后 8 字节不变。明文库 `key set --key pw` 退出码 5，stderr 含 `database is not encrypted`，没有该库的缓存文件。明文库不带口令的 `key set` 也是退出码 5，stderr 含 `database is not encrypted`，仍然没有缓存文件。
  - `key_set_ignores_existing_cache`：有效缓存存在时，不带 `--key`、`--password-file` 和 `RTSQL_KEY` 执行 `key set`。退出码 5，stderr 含 `database is encrypted`，最后 8 字节不变。
  - `key_status_expired_absent_and_missing_db`：把最后 8 字节改成不在未来的值后，`key status` 退出码 0，`state` 是 `expired`，`expires_at` 等于改后的整数。另一个没有缓存文件的已有库，`state` 是 `absent`，`expires_at` 是 JSON `null`。再准备一个还不存在的库名，把一份未过期的 77 字节缓存写到该名的缓存路径上；文件名是 `resolve_db_path` 结果的操作系统字节的小写十六进制，不先 `canonicalize`。`key status` 退出码 0，`state` 是 `active`，`salt_match` 是 `unknown`。
  - `key_status_salt_mismatch`：沿用两个盐不同的库，替换主文件前删掉原路径的 `.wal` 和 `.checkpoint`。`key status` 退出码 0，`state` 是 `salt-mismatch`，`salt_match` 是 `no`。stdout 不含密码，也不含那 32 字节密钥。
  - `key_status_unreadable`：缓存路径上的文件不是 77 字节 `RTk1`。`key status` 退出码 0，`state` 是 `unreadable`。
  - `key_set_write_failure_exit_1`：`keys` 路径是一个普通文件。`key set --key pw` 退出码 1，数据库文件仍在，占位文件的字节不变。
  - `key_set_lock_is_exit_4`：另一进程持有文件锁，`RTSQL_BUSY_TIMEOUT=0`。带正确口令的 `key set` 退出码 4，stderr 含 `database is locked`，缓存最后 8 字节不变。
  - `key_commands_home_missing_exit_1`：用 `run_cli_without_home` 对含 `/` 的已有加密库执行 `key status`、`key remove`，以及带正确口令的 `key set`。三次都是退出码 1，stderr 含 `neither RTSQL_HOME nor HOME is set`。同一路径上错误口令的 `key set` 仍是退出码 5。
  - `key_commands_long_name_exit_1`：规范路径超过 127 个操作系统字节。带正确口令的 `key set`、以及 `key status` 和 `key remove`，都是退出码 1，stderr 含 `cache name is too long`，`keys/` 下没有文件，数据库文件仍在。
  - `key_commands_reject_memory`：`key set :memory:`、`key status :memory:` 和 `key remove :memory:` 都是退出码 2，stderr 含 `:memory:`，不创建 `keys/`。
- Verification: `cargo test --test cli_test key_ -- --test-threads=1` 一次。`key_set_status_remove` 失败表示子命令没有写入可打开的缓存，或 `status` 露出了秘密。`key_set_ignores_existing_cache` 失败表示 `set` 把缓存当成了口令。`key_set_wrong_or_plaintext_leaves_cache` 失败表示错误口令或明文库改写了缓存。`key_status_salt_mismatch` 失败表示盐不同仍显示为 `active`。既有 `key_cache_*` 失败表示打开路径被这三个子命令带偏。
- Stop when: 不让 `key set` 读取缓存就无法核对口令；或者必须改 77 字节布局、公开 `open_with_key`，或先改 `delete` 和用户文档，这三个子命令才能工作。

### T5: `delete` 移除已有缓存

- Requirement/Scenario: 「派生密钥限期缓存」的「delete 去掉已有缓存」。不包含 `key` 子命令
- Depends on: Iteration 001 已完成
- Targets: `src/cli/lifecycle.rs` 的 `delete_file_family`；`src/cli/key_cache.rs` 里供删除查询的路径；`tests/cli_test.rs` 的新增 `test_delete_*cache*`
- Current behavior: `delete` 只报告并删除 `.wal`、`.checkpoint` 和主文件。缓存文件会留下。没有缓存时，输出现在就是这三行，缺失伴生文件带 `absent`。
- Required behavior:
  - 主文件还存在时先取规范路径。实删在主文件已经不在，且该缓存文件存在时，删除缓存。dry-run 在缓存文件存在时报告它，不删除。报告句子沿用家族的格式：`deleted {cache path} ({n} bytes)` 或 `would delete {cache path} ({n} bytes)`。这一行加在主文件那一行之后。
  - 缓存文件不存在时不加行，也不写 `absent`。名字过长、基目录解析失败或规范路径取不到时同样不加行、不写 stderr，家族删除的退出码保持原来的结果。
  - 锁拒绝仍在 `delete_file_family` 之前返回。缓存文件和库文件都留着，stdout 没有 `deleted`。
  - 缓存删除本身失败时，沿用 `failed to delete {path}: {error}`，退出码 1。不把已删掉的主文件写回去。
  - 路径查询使用缓存模块里与打开相同的身份和文件名。无 crypto 构建的 `delete_file_family` 不引用 `key_cache`。
- Preserve: 没有缓存时，现有 `test_delete_*` 的输出和退出码不变。`.wal`、`.checkpoint`、主文件的顺序、`absent` 和字节数格式不变。`delete` 仍不打开库，仍不调用 `resolve_password`。
- Forbidden: 不使用 `removed` 或 `absent <cache path>` 作为 `delete` 的缓存句子。不在缓存不存在时加行。不在锁拒绝时删除缓存。不改页、WAL、checkpoint。不把验证改成全量。
- First test: 在 `tests/cli_test.rs` 增加 `test_delete_removes_existing_cache`。用 `create_encrypted_note` 留下缓存。先对一个含 `/` 且带 `..` 的路径执行 `delete --dry-run`，该路径规范后就是这个库。实现前 dry-run 不提到缓存文件，缓存文件还在。实现后退出码 0，stdout 含 `would delete` 和 `read_only_cache` 看到的那条缓存路径，缓存文件和主文件都还在。再执行实删。退出码 0，主文件、`.wal`、`.checkpoint` 和那条缓存文件都不存在，stdout 含 `deleted` 和该缓存路径。
- GREEN condition: 实现前 `cargo test --test cli_test test_delete_removes_existing_cache -- --test-threads=1` 失败，缓存文件仍在。实现后本任务的验证命令通过。下面每条也先看到失败再改产品代码：
  - `test_delete_without_cache_same_lines`：只有主文件、没有 `.wal`、`.checkpoint` 和缓存。stdout 恰好是 `absent` 的 wal 行、`absent` 的 checkpoint 行、`deleted` 的主文件行，再加上 `emit_stdout` 的末尾换行。文本不含 `keys`。
  - `test_delete_locked_keeps_cache`：缓存存在，测试进程持有主文件锁。`delete` 退出码 4，stderr 含 `database is locked`，stdout 不含 `deleted`，主文件和缓存文件都还在。
- Verification: `cargo test --test cli_test test_delete_ -- --test-threads=1` 一次。T4 的 `key_` 结果所覆盖的产品代码若没有再改，沿用 T4 那次结果，不重跑。`test_delete_removes_existing_cache` 失败表示该删的缓存还在，或 dry-run 删掉了它。`test_delete_without_cache_same_lines` 失败表示没有缓存时多出了一行。`test_delete_locked_keeps_cache` 失败表示锁拒绝动了缓存。既有 `test_delete_happy_bare_name_reports_freed` 等失败表示原来的家族报告被改掉。
- Stop when: 不改没有缓存时的现有输出，就无法报告已存在的缓存；或者必须改页格式、缓存布局或 `key` 子命令，`delete` 才能找到缓存文件。

### T6: 用户文档写上新的口令通道和缓存

- Requirement/Scenario: T4 与 T5 的可观察结果需要和用户文档一致。不单独占一条 requirement
- Depends on: T4、T5
- Targets: `README.md`、`README.zh-CN.md`、`rtsql-docs/SKILL.md` 里 Investigation Facts 点名的句子
- Current behavior: 这些句子只承认 `--key` 与 `RTSQL_KEY`，或写明没有密钥缓存、密钥管理子命令和 `--password-file`。`delete` 的句子没有缓存文件。
- Required behavior:
  - 只改那些句子。以句子内容为准，行号只用于定位本次看到的文本。每处只补上它原来漏掉的事实，不必每句重复全部事实。合在一起要能读到：`--password-file` 高于 `RTSQL_KEY`、低于 `--key`；三条口令都没有时，有效缓存可以让同一规范路径在 900 秒内不带口令打开，命中不顺延；`key set`、`key remove`、`key status` 管理的是派生密钥，不是密码；`delete` 会去掉已有缓存，没有缓存时不增加输出；页格式和伴生文件格式不变；不包含密钥轮换和加密性能基线。
  - `delete` 的句子写明：缓存文件存在时用现有逐文件报告删掉或在 dry-run 中列出；不存在时不加行；锁拒绝时缓存也不动。
  - 约 368 行不再把密钥管理子命令、密钥缓存和 `--password-file` 写成未包含。`:memory:` 的句子把 `--password-file` 和 `RTSQL_KEY` 与 `--key` 一起列为用法错误，并且不创建缓存目录。
  - 两种语言的 README 都改对应句子。SKILL 的约 26、132、143、170、337、368、372、452、502 行同样停在「只有两条」或「没有这条通道」的说法上，改成上面的事实，保留原来的安全提醒：命令行参数可能被看见，环境变量也不是秘密仓库。
- Preserve: 这些文件里没有被点名的句子。页格式、WAL 和 checkpoint 的现有描述。SNAPSHOT、tasks、improvements。
- Forbidden: 不新增命令总表行，不改点名范围之外的句子。不把密钥轮换或性能基线写成已包含。不改产品代码。
- First test: 文档没有先行测试。改前先读出点名句子仍是旧说法。这不是要观察 RED 的测试命令。
- GREEN condition: 改完后逐句读，旧的「没有」或「只有两条」不再留在这些句子里，Required behavior 的事实都在。不新增测试。
- Verification: 阅读 `README.md`、`README.zh-CN.md` 和 `rtsql-docs/SKILL.md` 的点名句子。T4 与 T5 的命令所覆盖的代码没有因本任务再改时，沿用那两次结果，不重跑。读不到 `--password-file` 的优先级、900 秒缓存、三个子命令、`delete` 的缓存行，或仍写着不包含 `--password-file`，就是本任务失败。
- Stop when: 不改 SNAPSHOT、tasks 或 improvements，或不再改产品代码，这些句子就无法改正。那时返回 Plan。

**Invariants**

- 口令优先级、空口令退出码 2、`:memory:` 拒绝和缺钥字符串保持 000 与 001 的结果。
- 缓存文件仍是 77 字节，没有密码。只靠缓存打开不改 `expires_at`。
- 公开 `open_with_key` 不读不写缓存。`network/` 不读不写缓存。
- 页记录仍是 `12 + 4096 + 16`。新 WAL 帧仍是 `0xE1` 信封，新 checkpoint 仍是 56 字节 `RTs1`。
- 没有缓存文件时，`delete` 的 stdout 与本 Cycle 开始前相同。
- `key status` 的任何格式都不输出密码或 32 字节派生密钥。

**Acceptance**

- `key_set_status_remove` 证明 `set` 之后可以不带口令打开，`status` 的状态为 `active` 且不含秘密，`remove` 两次都是退出码 0，之后不带口令打开为退出码 5，数据库文件仍在。
- `key_set_wrong_or_plaintext_leaves_cache` 证明错误口令和明文库都不写缓存。
- `key_set_ignores_existing_cache` 证明 `set` 不把已有缓存当作口令。
- `key_status_expired_absent_and_missing_db` 证明过期、缺失，以及库文件不存在时盐为 `unknown`。
- `key_status_salt_mismatch` 证明盐不同的状态是 `salt-mismatch`。
- `key_status_unreadable` 证明坏文件的状态是 `unreadable` 且退出码 0。
- `key_set_write_failure_exit_1` 证明写入失败是退出码 1。
- `key_set_lock_is_exit_4` 证明锁冲突仍是退出码 4，并且不改到期时间。
- `key_commands_home_missing_exit_1` 与 `key_commands_long_name_exit_1` 证明这两类路径错误是退出码 1，且不创建可用缓存。
- `key_commands_reject_memory` 证明 `:memory:` 仍是退出码 2。
- `test_delete_removes_existing_cache` 证明 dry-run 只报告已存在的缓存，实删把它和主文件一起去掉，并且用的是规范路径。
- `test_delete_without_cache_same_lines` 证明没有缓存时输出不多行。
- `test_delete_locked_keeps_cache` 证明锁拒绝时缓存还在。
- 点名的文档句子读起来与上述结果一致，并写明页格式、伴生文件格式不变，不包含密钥轮换和加密性能基线。

**Verification**

本 Cycle 的判定就是下面这些检查，串行，测试命令带 `--test-threads=1`。T4 完成时跑第 1 条。T5 完成时跑第 2 条。第 1 条所覆盖的产品代码若在 T5 中没有再改，就沿用 T4 那次结果，不重跑。T6 读文档，不重跑测试。

1. `cargo test --test cli_test key_ -- --test-threads=1`
2. `cargo test --test cli_test test_delete_ -- --test-threads=1`
3. 阅读 `README.md`、`README.zh-CN.md`、`rtsql-docs/SKILL.md` 里点名的句子。

跨进程的场景走 `CARGO_BIN_EXE_rtsql`。不新增测试外壳。不把验证改成全量：本 Cycle 只增加 CLI 子命令、`delete` 对缓存文件的卸载，以及文档句子。不改页记录、WAL 帧、checkpoint 位点、锁等待和恢复生命周期，也不到发布或迁移门槛。

**Gate 2 Readiness**

PASS。检查项没有 BLOCKED，没有 SKIPPED。批准来自本次 goal，不是跳过。Persisted Evidence: none。

**Risks and Notes**

- 本 Cycle 的两条测试命令使用默认 features，不编译无 crypto 的处理分支。该分支的退出码和消息已在 T4 写死。不另跑 `cargo check` 或 `crypto_off_build_test`。
- `status` 在可读缓存上遇到时钟失败时退出码 1。这两条命令不会让时钟失败，实现时走已有的 `Expiry::NoClock`，不为它新增要单独运行的库测试。
- `create_encrypted_note` 会留下有效缓存。要测「缓存已被删除」时先删掉那个文件。
- 非 TTY 的 `status` 默认是 JSON。table 仍会截断超过 64 个字符的路径；测试用 JSON 看完整路径。
- 警告和错误文本里，除任务点名的子串以外的措辞不改变验收。
- 001 的派生打开测试多调用了两条 `pub(crate)` 函数，以及 000 的非 Unicode 口令，都不属于本 Cycle。
- 这是 Map 的最后一个 Iteration。本 Cycle 不展开后继 Iteration。

**Requirements Traceability Matrix**

| Requirement | Task | First Test |
|---|---|---|
| database-encryption「密钥缓存子命令」 | T4 | `key_set_status_remove` |
| database-encryption「派生密钥限期缓存」 | T5 | `test_delete_removes_existing_cache` |

没有 Simplified 行。T6 不单独占要求。T1、T2、T3 已由 Iteration 000 和 001 验收。

## Act Response

- Status: reported

### 实际改动

实现沿用 Plan Context 选定的方案。三个子命令的 crypto 实现在 `src/cli/key_cache.rs`，由 `src/cli/mod.rs` 分派。`key set` 调用 `Database::open_with_lock_wait`，不调用 `open_database`。`key remove` 和 `key status` 不调用 `resolve_password`。`delete` 向缓存模块查询路径，不另写一套文件名。文档只改点名句子。被替代的做法没有采用：不复用 `open_database`，不把缺钥的 `key set` 改成退出码 2，名字过长不报 `absent`，盐比较不先于过期，无 crypto 构建仍注册 `key` 且在 `:memory:` 守卫之后返回退出码 1，缓存不存在时 `delete` 不加行，验证不升成全量。

T4 增加 `rtsql key set`、`key remove`、`key status`。

- `src/cli/mod.rs` 的 `Command::Key` 和 `KeyCommand` 接纳这三个子命令。`lifecycle_db_target` 把它们的库参数交给既有 `:memory:` 守卫。`key remove` 和 `key status` 与 `list`、`delete`、`completions` 一样跳过 `resolve_password`。`key set` 仍解析口令。空口令、`--readonly` 和 `:memory:` 的守卫仍在分派之前。
- `dispatch_key` 在 crypto 构建调用 `key_cache::run_key_command`。无 crypto 构建不引用 `key_cache`，返回退出码 1，消息是 `encryption is not available in this build`。
- `key_set` 先确认文件存在，再用本次口令和 `lock_wait` 调用 `Database::open_with_lock_wait`。`InvalidKey` 和 `DatabaseLocked` 走 `open_error_status`。`encryption_key()` 为 `None` 时先 `close`，再以退出码 5 返回含 `database is not encrypted` 的消息；`close` 的错误不改变这个退出码。密钥为 `Some` 时调用既有 `store_derived_key`，然后 `close`。写失败仍关闭，退出码 1，stderr 保留写入错误。写成功而关闭失败时退出码 1，缓存保留。两者都成功时退出码 0，不调用 `emit_stdout`。
- `key_remove` 不打开、不删除数据库。缓存文件存在时 stdout 一行 `removed <path>`，不存在时一行 `absent <path>`，都是退出码 0。
- `key_status` 用 `render` 和 `kind` 输出一行。列是 `database`、`cache`、`state`、`expires_at`、`salt_match`。状态顺序是不存在、不可解码、时钟失败、过期、盐不同、其余为 `active`。过期时仍比较盐。输出不含口令和 32 字节派生密钥。
- 基目录解析失败的消息含 `neither RTSQL_HOME nor HOME is set`。十六进制名字不能形成的消息含 `cache name is too long`。这两项对 `key set` 发生在口令打开成功之后。

T5 让 `delete` 去掉已有缓存。

- `key_cache::cache_path_for_delete` 使用与打开相同的 `identity_path` 和 `cache_file_name`。名字过长、基目录失败或规范路径取不到时返回 `None`，不写 stderr。
- `delete_file_family` 在主文件还在时取得这条路径。实删在主文件已经不在且缓存文件存在时，用 `deleted {path} ({n} bytes)` 删掉它。`--dry-run` 在缓存存在时加 `would delete {path} ({n} bytes)`，不删除。缓存不存在不加行，也不写 `absent`。这一行在主文件那一行之后。锁拒绝仍在进入 `delete_file_family` 之前返回。缓存删除失败沿用 `failed to delete {path}: {error}`，退出码 1，不把已删的主文件写回去。无 crypto 构建的 `delete_file_family` 不引用 `key_cache`。

T6 只改点名句子。

- `README.md` 与 `README.zh-CN.md` 的 `delete` 说明、口令优先级、缺钥说明、只读加密库、`:memory:`，以及已知限制里原来写成未包含的那一句。
- `rtsql-docs/SKILL.md` 的操作提醒、`:memory:`、`--key`、`RTSQL_KEY`、内存 import、加密库通道、缺钥动作、只读加密库和完成检查。命令行参数可能被看见、环境变量不是秘密仓库，这两句保留。

### 与计划的偏差

`key_commands_reject_memory` 在子命令存在之前已经通过。当时 clap 不认识 `key`，把 `:memory:` 报成用法错误，退出码是 2，stderr 含这个词，也没有 `keys/`。实现后同一断言由既有生命周期守卫满足：三个子命令都在分派前退出码 2。

`test_delete_without_cache_same_lines` 和 `test_delete_locked_keeps_cache` 在 `delete` 学会缓存之前已经通过。没有缓存时输出本来就是 wal、checkpoint、主文件三行；锁拒绝本来就在 `delete_file_family` 之前返回，不会动缓存。这两条测试锁住的是必须保持的旧结果。

`key status` 的过期判断直接比较 `expires_at <= now`，时钟失败走 `now_unix` 的 `Err`，消息是 `system clock is unavailable`。这与 `classify_expiry` 的 `Expired` 和 `NoClock` 同一边界。被替代的做法是在 `status` 里再包一层 `classify_expiry`。状态行还要比较盐，时间判断留在 `status_row` 里更直接。

### 自检

T4、T5、T6 的 Gate 3 没有发现计划范围内的 Critical 或 Important 问题。`open_database`、77 字节布局、公开 `open_with_key`、页记录、WAL 和 checkpoint 都没有改。`list`、`delete`、`completions` 仍不调用 `resolve_password`。

遗留 Minor：`README.md` 约 180 行和 `rtsql-docs/SKILL.md` 的 `delete` 命令表仍只写 `.wal` 与 `.checkpoint`。这两处不在点名句子里，任务禁止改点名范围之外的句子，也禁止新增命令总表行。点名的 `delete` 段落已经写上缓存行。

### 验证

T4 先行失败，产品代码改动之前：

- `cargo test --test cli_test key_set_status_remove -- --test-threads=1` 退出码 101。0 passed，1 failed。`key set` 退出码 2，clap 报 `unexpected argument 'app'`。
- `cargo test --test cli_test key_set_ -- --test-threads=1` 退出码 101。0 passed，5 failed。
- `cargo test --test cli_test key_status_ -- --test-threads=1` 退出码 101。0 passed，3 failed。
- `cargo test --test cli_test key_commands_ -- --test-threads=1` 退出码 101。1 passed，2 failed。通过的是上面的 `key_commands_reject_memory`。`key_commands_home_missing_exit_1` 与 `key_commands_long_name_exit_1` 都是退出码 2，不是 1。

T4 完成后：

- `cargo test --test cli_test key_set_status_remove -- --test-threads=1` 退出码 0。1 passed，0 failed。
- `cargo test --test cli_test key_ -- --test-threads=1` 退出码 0。43 passed，0 failed。

T5 先行，产品代码改动之前：

- `cargo test --test cli_test test_delete_removes_existing_cache -- --test-threads=1` 退出码 101。0 passed，1 failed。dry-run 只报告 wal、checkpoint 和主文件，没有缓存路径。
- `cargo test --test cli_test test_delete_without_cache_same_lines -- --test-threads=1` 退出码 0。1 passed，0 failed。
- `cargo test --test cli_test test_delete_locked_keeps_cache -- --test-threads=1` 退出码 0。1 passed，0 failed。

T5 完成后：

- `cargo test --test cli_test test_delete_ -- --test-threads=1` 退出码 0。10 passed，0 failed。
- T5 给 `src/cli/key_cache.rs` 增加了 `cache_path_for_delete`，因此重跑 `cargo test --test cli_test key_ -- --test-threads=1`。退出码 0。43 passed，0 failed。

T6 没有先行测试命令。改前读到的点名句子仍是旧说法：`delete` 只写三个家族文件，优先级只写 `--key` 与 `RTSQL_KEY`，缺钥说明不提缓存，`:memory:` 不提 `--password-file` 和 `RTSQL_KEY`，已知限制把密钥管理子命令、密钥缓存和 `--password-file` 写成未包含。改完后逐句读过。这些句子能读到：`--password-file` 高于 `RTSQL_KEY`、低于 `--key`；三条口令都没有时，有效缓存让同一规范路径在 900 秒内不带口令打开，命中不顺延；`key set`、`key remove`、`key status` 管理派生密钥而不是密码；`delete` 在缓存存在时用原有逐文件报告列出或删除，不存在时不加行，锁拒绝时缓存也不动；页格式和伴生文件格式不变；不包含密钥轮换和加密性能基线。没有再把 `--password-file` 写成未包含。T6 没有改产品代码，T4 与 T5 的测试不重跑。

### Experience Candidates

None。

### 未解决问题

无。

## Plan Review

- Review Result: accepted

**Findings**

- 非阻塞 Minor。`README.md` 第 180 行、`README.zh-CN.md` 第 180 行、`rtsql-docs/SKILL.md` 的 `delete` 命令行仍只写 `.wal` 与 `.checkpoint`。这三处不在 T6 点名的句子里。任务禁止改点名范围之外的句子，也禁止新增命令总表行。点名的 `delete` 段落已经写明：缓存文件存在时用原有逐文件报告在 dry-run 中列出或在实删时去掉，不存在时不加行，锁拒绝时缓存不动。Act 自检写了英文 README 和 SKILL，没有写下中文命令表。这不改变产品行为。
- 非阻塞，Plan 错误。`key_commands_reject_memory`、`test_delete_without_cache_same_lines` 和 `test_delete_locked_keeps_cache` 的 GREEN 条件写了「先看到失败」。这三条断言的是改动前已经成立的结果：clap 不认识 `key` 时 `:memory:` 已是退出码 2；没有缓存时删除输出本来就是三行；锁拒绝本来就在 `delete_file_family` 之前返回。Act Response「与计划的偏差」与代码一致。实现后分别由 `:memory:` 守卫、不加缓存行和锁拒绝满足。既有 Acceptance 不因此失败。
- 没有构成阻塞的 Plan 遗漏、Act 偏离、现状变化或新证据。

**Evidence**

- 本 Cycle 的 diff 是 `48a3809..030355c`。审查前工作区干净，HEAD 是 Act 提交 `030355cfbdb349891b310038eab18deee4497e50`。Iteration 000 与 001 的正文没有被这次提交改写。Persisted Evidence 为 none，不要求 `evidence/` 目录。
- `src/cli/mod.rs` 的 `Command::Key` 与 `KeyCommand` 接纳 `set`、`remove`、`status`。`lifecycle_db_target` 把三个库参数交给既有 `:memory:` 守卫，该守卫在 `dispatch_key` 之前。空口令和 `--readonly` 也在分派之前。`key remove` 与 `key status` 和 `list`、`delete`、`completions` 一样不调用 `resolve_password`；`key set` 仍调用。`dispatch_key` 在 crypto 构建调用 `key_cache::run_key_command`；无 crypto 构建不引用 `key_cache`，返回退出码 1，消息是 `encryption is not available in this build`。
- `key_set` 先确认 `resolve_db_path` 的文件存在，再用本次口令和 `lock_wait` 调用 `Database::open_with_lock_wait`，隔离级别与 `password_open` 相同，不调用 `open_database`。`InvalidKey` 与 `DatabaseLocked` 走 `open_error_status`，分别是退出码 5 和 4。`encryption_key()` 为 `None` 时先 `close`，再返回含 `database is not encrypted` 的退出码 5，`close` 的错误不改变这个退出码。密钥为 `Some` 时调用既有 `store_derived_key`（头盐、`now + 900`、77 字节原子写），然后 `close`。写失败仍关闭并返回写入错误；写成功而关闭失败时退出码 1，缓存已留下。两者都成功时 `ExitStatus::Success`，不调用 `emit_stdout`。
- `key_remove` 不打开、不删除数据库。存在时 `removed <path>`，不存在时 `absent <path>`，都是退出码 0。`key_status` 用 `render` 和 `kind` 输出一行，列是 `database`、`cache`、`state`、`expires_at`、`salt_match`。状态顺序是不存在、不可解码、时钟失败、过期、盐不同、其余 `active`。过期时仍比较盐。`expires_at <= now` 与 `classify_expiry` 的过期边界相同；时钟失败是 `system clock is unavailable`，不输出行。行里没有口令，也没有记录里 `37..69` 的 32 字节。基目录失败的消息含 `neither RTSQL_HOME nor HOME is set`。名字不能形成的消息含 `cache name is too long`。这两项对 `key set` 发生在 `open_with_lock_wait` 成功之后。
- `cache_path_for_delete` 使用与打开相同的 `identity_path` 和 `cache_path_for`。失败返回 `None`，不写 stderr。`delete_file_family` 在主文件还在时取得这条路径。实删只在主文件已经不在且缓存文件存在时删除，句子是 `deleted {path} ({n} bytes)`，加在主文件那一行之后。dry-run 只写 `would delete`，不删除。缓存不存在不加行，也不写 `absent`。锁拒绝仍在 `delete_db` 进入 `delete_file_family` 之前返回。缓存删除失败是 `failed to delete {path}: {error}`，退出码 1，不恢复已删的主文件。无 crypto 的 `delete_file_family` 不引用 `key_cache`。
- 点名句子已改，范围外的句子未改。两种 README 的 `delete` 说明、优先级、缺钥、只读加密库、`:memory:` 和已知限制，以及 SKILL 的约 26、132、143、170、337、368、372、452、502 行，合在一起能读到：`--password-file` 高于 `RTSQL_KEY`、低于 `--key`；三条口令都没有时，有效缓存让同一规范路径在 900 秒内不带口令打开，命中不顺延；三个子命令管理派生密钥而不是密码；`delete` 的缓存行、缺行和锁拒绝；页格式和伴生文件格式不变；不包含密钥轮换和加密性能基线。`:memory:` 把三条口令和 `--readonly` 列为用法错误，并且不创建缓存目录。SKILL 仍写着命令行参数可能被看见，环境变量不是秘密仓库。没有把 `--password-file` 写成未包含。
- 新增测试覆盖 Acceptance 点名的断言。`key_set_status_remove` 用长于 32 字节的密码，检查 `set` 的空 stdout、`active`、`salt_match` 为 `yes`、`t0 + 900 <= expires_at <= t1 + 900`、stdout 不含该密码和缓存 `37..69`、免口令 SELECT 退出码 0、两次 `remove` 退出码 0，以及之后 SELECT 退出码 5 且数据库文件仍在。错误口令、明文库、不读缓存、过期、缺失、库文件不存在时盐为 `unknown`、盐不同、坏文件、写入失败、锁、缺 HOME、长名字和 `:memory:` 都有对应断言。`test_delete_removes_existing_cache` 用含 `/` 和 `..` 的路径核对 `read_only_cache` 的那条路径；dry-run 不删，实删去掉主文件、`.wal`、`.checkpoint` 和缓存。没有缓存时 stdout 恰好是三行加末尾换行。锁拒绝时主文件和缓存都还在。
- 验证沿用 Act Response「验证」一节，本次没有重跑。覆盖这些结论的代码在报告之后没有变化：T4 先行 `key_set_status_remove` 退出码 101，`key_set_` 5 failed，`key_status_` 3 failed，`key_commands_` 1 passed、2 failed。完成后 `cargo test --test cli_test key_set_status_remove -- --test-threads=1` 退出码 0，1 passed；`cargo test --test cli_test key_ -- --test-threads=1` 退出码 0，43 passed，0 failed。T5 先行 `test_delete_removes_existing_cache` 退出码 101；另外两条保持性测试退出码 0。完成后 `cargo test --test cli_test test_delete_ -- --test-threads=1` 退出码 0，10 passed，0 failed；因 `key_cache.rs` 增加了 `cache_path_for_delete` 而重跑的 `key_` 仍是 43 passed，0 failed。T6 没有改产品代码。43 等于 Iteration 001 的 32 再加上本 Cycle 的 11 条 `key_` 测试；10 等于原有 7 条 `test_delete_` 再加上 3 条。代码与这些结论没有矛盾。

**Follow-up Decision**

既有 Acceptance 已满足。上面的 Minor 和 Plan 对三条保持性测试的 RED 措辞都不需要当前 Cycle 修复，也不需要新的执行依据。Iteration Plan 保持不变。没有 Issue 候选。这是 Map 的最后一个 Iteration，不展开后继。

**Next Cycle**

None

**Next Iteration**

None
