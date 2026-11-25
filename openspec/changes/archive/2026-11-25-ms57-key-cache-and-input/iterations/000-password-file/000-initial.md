# Iteration 000 / Cycle 000: 用密码文件打开加密库

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T1
- Inherited scope: `database-encryption` 的「密钥通道与 CLI 映射」，以及「密钥派生与打开面」里缺钥消息要同时点名 `--password-file`。`--key` 仍高于 `RTSQL_KEY`。空口令仍是退出码 2。页格式、WAL 和 checkpoint 不在本 Cycle 改变。
- Excluded scope: T2、T3、T4、T5、T6。不创建 `keys/`，不保存派生密钥，不增加 `key` 子命令，不改 `delete`，不改 README。

**Objective**

`--password-file <path>` 像 `--key` 一样打开加密库。同时给出时，`--key` 高于密码文件，密码文件高于 `RTSQL_KEY`。空的通道是退出码 2，并且不落到下一条。`:memory:` 拒绝这条新参数。本 Cycle 结束时还没有密钥缓存。

**Investigation Facts**

- Starting point: 产品代码与 `d825a5cee5691ebe52b6a7c19c46bb85623e0e03` 相同。本分支在该提交之上只有 Gate 1 的 change 文档。变更前不另跑测试；`tests/cli_test.rs` 里 `key_flag_overrides_env`、`key_empty_exit_2`、`key_missing_exit_5_names_flag` 就是当前通道的结果。
- Current-State Evidence:
  - `src/cli/mod.rs` 的 `CliArgs.key` 使用 `#[arg(long, value_name = "KEY", global = true, env = "RTSQL_KEY")]`。`execute_command` 开头若 `args.key == Some("")` 就返回 `Usage("key must not be empty")`。之后各开库臂调用 `args.key.as_deref()`。
  - 这些臂把该 `&str` 传下去：`Command::New`、`Schema`、`Dump`、`Restore`、`Import`、`Checkpoint`、`Check`、`Stats`、`Sample`、`Profile`，以及主命令的 `execute_command_inner_mode`。`List`、`Delete`、`Completions` 不传。
  - `attach_database` 使用 `run_sql` 捕获的同一个 `key`。主命令和 `import` 各有一处 `:memory:` 拒绝，文案是 `:memory: does not support --key / RTSQL_KEY (an in-memory database is never encrypted)`。`tests/import_input_surface_test.rs` 断言该文案含 `does not support --key`。
  - `src/storage/file_storage.rs` 的 crypto 分支在缺钥时写 `database is encrypted, supply --key or RTSQL_KEY`。CLI 的 `open_error_status` 再加成 `invalid key: {detail}`，退出码 5。`no-crypto` 分支的消息是 `encryption is not available in this build`，本 Cycle 不改它。
  - `tests/cli_test.rs` 的 `run_cli` 设置 `RTSQL_HOME` 为临时目录并 `env_remove("RTSQL_KEY")`。`run_cli_env` 可额外注入环境变量。stdout 不是 TTY。
- Code and Critical Path:
  - 解析：`CliArgs::parse` → `execute_command` → 各命令臂或 `execute_main_command` → `execute_command_inner_mode` → `Database::open_with_lock_wait` / `open_readonly_with_lock_wait`。
  - ATTACH：`run_sql` → `attach_database` → 同上两个打开方法。
  - 缺钥字符串只在 `FileStorage::validate_header` 的 `(true, None)` 臂。口令派生、页布局和锁顺序保持原样。

**Task Definitions**

### T1: `--password-file` 与口令优先级

- Requirement/Scenario: 「密钥通道与 CLI 映射」的密码文件、优先级、空通道、缺失与 `-`、内存库拒绝；「密钥派生与打开面」的明密互斥消息点名 `--password-file`。不包含缓存场景
- Depends on: None
- Targets: `src/cli/mod.rs::CliArgs`、`execute_command`、主命令与 `import` 的 `:memory:` 拒绝、`attach_database` 所收到的口令；`src/storage/file_storage.rs::FileStorage::validate_header` 的缺钥字符串
- Current behavior: 只有 `--key` 与 `RTSQL_KEY`，而且 clap 把二者都放进 `args.key`。没有 `--password-file`。缺钥消息不点名密码文件。
- Required behavior:
  - 去掉 `key` 的 `env = "RTSQL_KEY"`。增加全局 `--password-file <PATH>`。两个字段的文档注释仍说明 `RTSQL_KEY` 与优先级，使 `--help` 能看到这些名字。
  - 只有 `resolve_password(key_flag, password_file) -> Result<Option<String>, ExitStatus>` 读取密码文件和 `RTSQL_KEY`。`key_flag` 为 `Some` 时返回其中的字符串，不读文件；`Some("")` 返回 `Usage("key must not be empty")`。否则 `password_file` 为 `Some` 时读取全部字节：路径是 `"-"` 则返回 `Usage("password file '-' is not supported; stdin is not a password source")`，且不读标准输入；打不开则返回 `General`，消息含 `failed to read password file` 和路径；字节以 `\r\n` 结尾就去掉这 2 字节，否则以 `\n` 结尾就去掉这 1 字节，其他字节保留；结果为空则 `Usage("key must not be empty")`；否则返回剩余字节。否则读取 `RTSQL_KEY`：未设置返回 `Ok(None)`；空字符串返回 `Usage("key must not be empty")`；其他值返回该字符串。
  - `execute_command` 在分派前只拒绝 `--key ""`，以及没有 `--key` 也没有 `--password-file` 时的 `RTSQL_KEY=""`。`list`、`delete`、`completions` 不调用 `resolve_password`。会打开数据库的命令在 `new` 创建父目录和任何 `open` 之前调用它，把得到的 `Option<String>` 传给今天接收 `args.key` 的那些臂，包括 ATTACH 捕获的那份。不在子命令内部再读环境变量或密码文件。
  - `:memory:` 判定在读密码文件之前。`--key`、`--password-file` 或已设置的 `RTSQL_KEY` 任一存在就拒绝。主命令和 `import :memory:` 共用这个判定，文案改为 `:memory: does not support --key / --password-file / RTSQL_KEY (an in-memory database is never encrypted)`。`schema :memory:` 仍走现有生命周期拒绝，不读密码文件。
  - crypto feature 的缺钥字符串改为 `database is encrypted, supply --key, --password-file, or RTSQL_KEY: {path}`。
- Preserve: `--key` 覆盖错误的 `RTSQL_KEY`。`key_empty_exit_2` 对 `--key ""` 和 `RTSQL_KEY=""` 仍是退出码 2。`list` 不读这些通道。错钥仍是退出码 5 且消息含 `decryption failed`。锁仍先于密钥错误。口令仍然只是密码字符串，打开函数签名不变。
- Forbidden: 不创建缓存目录，不调用 `derive_key` 之外的新派生，不增加 `key` 子命令，不改 `delete`，不改页、WAL、checkpoint。不把 `-` 读成标准输入。不在空口令时改用下一条通道。
- First test: 在 `tests/cli_test.rs` 增加 `key_password_file_opens_encrypted_database`。它用 `new --key pw` 建库，密码文件内容为 `pw\n`，然后分别用 `--password-file` 执行 SELECT、`schema` 和 `checkpoint`，三次退出码都是 0；同一测试里 `rtsql --help` 的输出含 `--password-file` 与 `RTSQL_KEY`。实现前打开命令因为未知参数而失败。
- GREEN condition: 实现前 `cargo test --test cli_test key_password_file_opens_encrypted_database -- --test-threads=1` 失败。实现后只跑 Verification 的两条命令，它们包含这些测试，通过即可；不要为了确认再单独重跑。新增和修改的测试都在 `tests/cli_test.rs`：
  - `key_password_file_opens_encrypted_database`：三次命令退出码 0，并且 `rtsql --help` 的输出含 `--password-file` 与 `RTSQL_KEY`
  - `key_password_file_precedence`：`RTSQL_KEY=wrong` 加内容为 `pw` 的密码文件时 SELECT 成功；`--key pw` 加一个不存在的密码文件路径时 SELECT 成功
  - `key_password_file_rejects_empty_missing_and_dash`：空文件和只含换行的文件是退出码 2；`pw\r\n` 成功；`pw \n` 与 `pw\nextra` 是退出码 5；缺失路径是退出码 1；路径 `-` 是退出码 2 且不消费标准输入
  - `key_password_file_memory_rejected`：主命令和 `import :memory:` 在给出 `--password-file`（路径可以不存在）时退出码 2，stderr 含 `:memory:`，临时目录里没有数据库文件和 `keys/`
  - `key_missing_exit_5_names_flag` 增加断言 stderr 含 `--password-file`。本 Cycle 还没有缓存，所以它仍应是退出码 5
- Verification: 按顺序串行执行 `cargo test --test cli_test -- --test-threads=1`，然后 `cargo test --test import_input_surface_test -- --test-threads=1`。新测试失败表示通道或优先级不对；旧的 `key_` 测试失败表示 `--key` 与环境变量被带偏；`import` 目标失败表示内存库文案不再含 `does not support --key`。
- Stop when: 不改 `open_with_key` 的签名或页格式就无法让密码文件打开加密库；或者必须先写缓存，优先级才能确定。

**Invariants**

- 密码字符串进入存储层之后的派生、页校验和锁顺序与现在相同。
- 公开打开 API 仍接收密码或 `None`，不接收文件路径。
- 本 Cycle 不产生 `keys/` 目录。

**Acceptance**

- `key_password_file_opens_encrypted_database` 证明密码文件能完成 SELECT、`schema`、`checkpoint`。
- `key_password_file_precedence` 证明文件高于 `RTSQL_KEY`，`--key` 高于文件且不必读取一个不存在的文件。
- `key_password_file_rejects_empty_missing_and_dash` 证明末尾换行只去掉一个、缺失路径是退出码 1、`-` 是退出码 2。
- `key_password_file_memory_rejected` 证明主命令和 `import` 都不创建文件。
- `key_missing_exit_5_names_flag`、`key_flag_overrides_env`、`key_empty_exit_2` 证明旧通道还在，并且缺钥消息点名新参数。
- 两条完整命令通过，说明共享入口上的其他 CLI 行为没有被解析改动带偏。

**Verification**

上面 Task Definition 的命令就是本 Cycle 的判定。行为都从 `rtsql` 二进制的退出码、stdout 和 stderr 观察。不新增测试外壳或用来给运行编号的工具。

**Gate 2 Readiness**

PASS。检查项没有 BLOCKED，没有 SKIPPED。批准来自本次 goal，不是跳过。Persisted Evidence: none。

**Risks and Notes**

- 去掉 clap 的 `env` 属性后，分派前仍要拒绝没有更高通道时的 `RTSQL_KEY=""`。漏掉时，`key_empty_exit_2` 会从退出码 2 变成缺钥的退出码 5。
- `import :memory:` 若继续只看 `args.key.is_some()`，在环境变量不再填进该字段之后，`RTSQL_KEY=pw` 的内存导入会漏拒。判定函数必须看环境变量是否设置。
- 缓存场景不属于本 Cycle。看到「应该先落盘派生密钥」时停，回到 Plan。

## Act Response

- Status: reported

### 实际改动

- `src/cli/mod.rs::CliArgs`：去掉 `key` 的 `env = "RTSQL_KEY"`。增加全局 `--password-file <PATH>`（`allow_hyphen_values`，使路径 `-` 进入解析而不是被 clap 当成 flag）。两个字段的文档注释都写明 `RTSQL_KEY` 和「`--key` 高于 `--password-file`，高于 `RTSQL_KEY`」。
- `resolve_password`：唯一把通道变成口令字符串的函数，也是唯一读取密码文件的函数。`--key` 有值时不读文件；`Some("")`、空文件、只剩换行、以及没有更高通道时的 `RTSQL_KEY=""` 都是 `Usage("key must not be empty")`，不落到下一条。路径 `-` 返回规定的 Usage，不读标准输入。打不开的文件是 `General`，消息含 `failed to read password file` 和路径。只去掉一处末尾换行：先 `\r\n`，否则 `\n`。
- `execute_command`：分派前拒绝 `--key ""`，以及没有 `--key` 也没有 `--password-file` 时的 `RTSQL_KEY=""`（`rtsql_key_env_is_empty`）。`list`、`delete`、`completions` 不调用 `resolve_password`。会开库的命令在 `new` 创建父目录和任何 `open` 之前调用它，把 `Option<String>` 传给原来接收 `args.key` 的臂。主命令缺 `<db>`/`<sql>` 时不读密码文件。子命令的 `--readonly` 拒绝仍在读文件之前。
- `memory_key_channel_present` / `memory_key_usage`：主命令和 `import :memory:` 共用。`--key`、`--password-file` 或已设置的 `RTSQL_KEY` 任一存在就拒绝，文案为 `:memory: does not support --key / --password-file / RTSQL_KEY (an in-memory database is never encrypted)`。判定在读密码文件之前；环境变量只看是否设置。`schema :memory:` 仍走原生命周期拒绝，不读密码文件。
- `execute_main_command`：接收已经解析的口令。打开和 ATTACH 捕获同一份，不再读环境变量或密码文件。`:memory:` 的 `--readonly` 拒绝仍在打开前。
- `src/storage/file_storage.rs::FileStorage::validate_header`：crypto 缺钥字符串改为 `database is encrypted, supply --key, --password-file, or RTSQL_KEY: {path}`。`no-crypto` 文案未改。没有 `keys/`，没有新的派生，没有 `key` 子命令，`delete` 与页、WAL、checkpoint 未改。打开函数仍接收密码或 `None`。

### 与计划的偏差

所选方案：口令字符串只由 `resolve_password` 产生，密码文件只由它读取。分派前的空 `RTSQL_KEY` 由 `rtsql_key_env_is_empty` 单独判断；`:memory:` 是否带了环境变量由 `memory_key_channel_present` 用 `var_os` 判断，不取口令值。

理由：任务同时要求三件事：口令值从 `resolve_password` 出来；`list`、`delete`、`completions` 不调用它；没有更高通道时的 `RTSQL_KEY=""` 在分派前拒绝。内存库判定还必须在读文件之前知道变量是否设置，否则去掉 clap 的 `env` 后，只设 `RTSQL_KEY` 的 `:memory:` 会漏拒。这样 `key_empty_exit_2` 仍是退出码 2，`delete` 和 `list` 在空环境变量上的退出码也与现在相同。

被替代方案：环境变量只允许 `resolve_password` 读取，三个不开库命令因此忽略 `RTSQL_KEY=""`。这会改变它们今天的退出码 2，也放不下分派前的空值拒绝，以及「判定函数必须看变量是否设置」。

未写进场景的边界，按同一优先序处理：

- 密码文件去掉换行后不是 UTF-8：返回 `General`，消息含 `failed to read password file`、路径和 `password is not valid UTF-8`。打开面接收的是 `&str`，剩余字节必须原样成为 `String`。被替代的 `from_utf8_lossy` 会改掉字节。
- `RTSQL_KEY` 已设置但不是 Unicode：返回 `General("RTSQL_KEY is not valid Unicode")`。`std::env::var` 把这种情况和「未设置」「空字符串」分开；当成未设置会静默变成无钥打开。

### 自检

Gate 3：requirement 覆盖 SELECT、`schema`、`checkpoint`、优先级、空通道、缺失路径、`-`、两处 `:memory:` 和缺钥文案。计划点名的文件和符号都已处理。没有计划外产品改动，没有新警告，没有身份证明或判定层。测试通过是因为退出码和 stderr 文案，不是因为夹具放过。未发现需要再改的 Critical 或 Important 问题。

遗留 Minor：上面两条未写进场景的编码边界没有专门测试。

### 验证

先行测试（实现前）：`cargo test --test cli_test key_password_file_opens_encrypted_database -- --test-threads=1`。退出码 101。1 failed，0 passed。失败点是 `unexpected argument '--password-file'`，断言期望退出码 0，实际 2。

实现后按 Verification 顺序，各跑一次：

- `cargo test --test cli_test -- --test-threads=1`。退出码 0。132 passed，0 failed，2 ignored。其中 `key_password_file_opens_encrypted_database`、`key_password_file_precedence`、`key_password_file_rejects_empty_missing_and_dash`、`key_password_file_memory_rejected`、`key_missing_exit_5_names_flag`、`key_flag_overrides_env`、`key_empty_exit_2` 均为 ok。支持本 Cycle 的 Acceptance：密码文件能打开并完成这三条命令；文件高于 `RTSQL_KEY`，`--key` 高于一个不存在的文件；空文件和只含换行是退出码 2，`pw\r\n` 成功，`pw \n` 与 `pw\nextra` 是退出码 5，缺失路径是退出码 1，`-` 是退出码 2 且进程在 stdin 仍打开时退出；主命令和 `import :memory:` 退出码 2、stderr 含 `:memory:`、没有数据库文件和 `keys/`；旧通道仍在，缺钥消息点名 `--password-file`。
- `cargo test --test import_input_surface_test -- --test-threads=1`。退出码 0。12 passed，0 failed。`memory_import_key_rejected_and_others_still_guarded` 为 ok，内存库文案仍含 `does not support --key`。

两条命令一起说明共享入口上的其他 CLI 行为没有被解析改动带偏。

### Experience Candidates

None

### 未解决问题

None

## Plan Review

- Review Result: accepted

**Findings**

- 非阻塞 Minor：密码文件去掉换行后不是 UTF-8 时，`resolve_password` 返回 `General`，消息含 `failed to read password file`、路径和 `password is not valid UTF-8`。`RTSQL_KEY` 已设置但不是 Unicode 时返回 `General("RTSQL_KEY is not valid Unicode")`。这是 Plan 遗漏的编码边界。打开面仍接收 `&str`，剩余字节要成为 `String`，非 Unicode 环境变量也不能当成未设置。Act Response 已写明这两条，并且没有专门测试。这不使本 Cycle 的既有 Acceptance 失败。
- 其余代码与 Act Response 一致。`rtsql_key_env_is_empty` 和 `memory_key_channel_present` 只判断 `RTSQL_KEY` 是否为空、是否设置。口令字符串仍只由 `resolve_password` 产生，密码文件仍只由它读取。这同时满足分派前的空值拒绝、`:memory:` 在读文件前看变量是否设置，以及 `list`、`delete`、`completions` 不调用 `resolve_password`，与 Risks and Notes 一致。
- 没有构成阻塞的 Plan 遗漏、Plan 错误、Act 偏离、现状变化或新证据。

**Evidence**

- Diff 范围是 merge-base `d825a5cee5691ebe52b6a7c19c46bb85623e0e03` 到 `46c2aa6aec086b42c7d057c5b056b0670ad60ad0`。产品改动只在 `src/cli/mod.rs`、`src/storage/file_storage.rs`、`tests/cli_test.rs`。工作区干净，结论覆盖的代码在 Act 报告之后没有变化。
- `CliArgs.key` 已去掉 `env = "RTSQL_KEY"`。`--password-file` 是全局参数，`allow_hyphen_values` 使路径 `-` 进入 `resolve_password`。两个字段的文档注释都写了 `RTSQL_KEY` 和优先级。
- `resolve_password` 在 `--key` 为 `Some` 时直接返回该字符串，不读文件。`Some("")`、空文件、只剩换行，以及没有更高通道时的空 `RTSQL_KEY`，都是 `Usage("key must not be empty")`。路径 `-` 返回规定的 Usage，不读标准输入。读失败是 `General`，消息含 `failed to read password file` 和路径。只去掉一处末尾换行：先 `\r\n`，否则 `\n`。
- `execute_command` 在分派前拒绝 `--key ""`，以及没有 `--key` 也没有 `--password-file` 时的空 `RTSQL_KEY`。`list`、`delete`、`completions` 不调用 `resolve_password`。主命令缺 `<db>` 或 `<sql>` 时不读文件。子命令的 `--readonly` 拒绝和生命周期子命令的 `:memory:` 拒绝都在读文件之前。`new_db` 在收到口令之后才 `create_dir_all`。
- 主命令和 `import :memory:` 共用 `memory_key_channel_present` 与 `memory_key_usage`。文案是 `:memory: does not support --key / --password-file / RTSQL_KEY (an in-memory database is never encrypted)`。`schema :memory:` 仍由 `lifecycle_db_target` 在读文件前拒绝。`execute_main_command` 把同一份口令交给打开和 ATTACH；`run_sql` 把这份口令传给 `attach_database`。打开函数仍是 `open_with_lock_wait` 与 `open_readonly_with_lock_wait` 的 `Option<&str>`。
- crypto 缺钥字符串是 `database is encrypted, supply --key, --password-file, or RTSQL_KEY: {path}`，经 `open_error_status` 加成 `invalid key: {detail}`，退出码 5。`no-crypto` 的 `encryption is not available in this build` 未改。`try_lock_with_backoff` 仍在 `validate_header` 之前。没有 `keys/`，没有新的派生，没有 `key` 子命令，`delete` 仍不接收口令。
- 测试走 `CARGO_BIN_EXE_rtsql`。`key_password_file_opens_encrypted_database` 断言 SELECT、`schema`、`checkpoint` 退出码 0，且 `--help` 含 `--password-file` 与 `RTSQL_KEY`。`key_password_file_precedence` 断言文件高于错误的 `RTSQL_KEY`，`--key` 高于不存在的文件。`key_password_file_rejects_empty_missing_and_dash` 断言空文件和只含 `\n` 退出码 2，`pw\r\n` 退出码 0，`pw \n` 与 `pw\nextra` 退出码 5，缺失路径退出码 1 且 stderr 含路径，`-` 在 stdin 管道仍打开时退出码 2。`key_password_file_memory_rejected` 用并不存在的密码文件断言主命令和 `import :memory:` 退出码 2、stderr 含 `:memory:`、没有数据库文件和 `keys/`。`key_missing_exit_5_names_flag` 增加了 `--password-file`。`import_input_surface_test` 未改，仍断言 `does not support --key`，新文案包含这句。
- Persisted Evidence 为 none，不要求 `evidence/` 目录。
- 验证沿用 Act Response「验证」一节对最终代码的报告：先行测试退出码 101，失败点是 `unexpected argument '--password-file'`。实现后 `cargo test --test cli_test -- --test-threads=1` 退出码 0，132 passed，0 failed，2 ignored；`cargo test --test import_input_surface_test -- --test-threads=1` 退出码 0，12 passed，0 failed。代码与这些结论没有矛盾，本次没有重跑。

**Follow-up Decision**

既有 Acceptance 已满足。上面的 Minor 不需要当前 Cycle 修复，也不需要新的执行依据。Iteration Plan 保持不变。没有 Issue 候选。本次审查不展开 Iteration 001；T2 与 T3 仍只在 change `tasks.md` 的 Map 中。

**Next Cycle**

None

**Next Iteration**

None
