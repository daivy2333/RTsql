# Iteration 001 / Cycle 000: 会话入口与语句循环

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T2, T4, T3, T5, T6（按这个顺序执行）
- Inherited scope: 需求 R1–R8 与场景 S1–S12、S21–S25（`proposal.md`）；设计 D1–D8 与 D14（`design.md`）。
- Excluded scope: 元命令（R9，`.quit` 与 `.help` 也在内）、`.timer`（R10）、`.detach`（R11）、文档与 `--help` 文案（R13）、行编辑与历史；`src/cli/` 之外的任何产品文件。

**Objective**

`rtsql <db>` 有一个可用的非 TTY 会话：从 stdin 逐条读取以 `;` 结尾的语句并执行，显式事务与附加库注册跨语句保持，出错即停并给出带语句序号的定位，结束时回滚未提交事务并关闭全部库，SIGINT 与 SIGTERM 的退出码成立。TTY 分支（提示符、出错继续、Ctrl-C 中断）经四个接缝可做单元验证。one-shot 的输出与错误文案逐字节不变。

**Investigation Facts**

- Starting point: 分支 `changes/ms58-cli-long-session` @ `0887ee3`，等于 `master` @ `6c83ac7` 加上已被接受的 Iteration 000。Iteration 000 的改动（其 Act Response 与 accepted Review，2026-11-28）：`src/profiling.rs` 删除；公共函数 `plan_stage`、`plan_stage_uncached`、`plan_stage_routed`、`execute_stage`、`execute_stage_routed` 少了 `profiling` 形参；`run_sql` 只剩一条不带旧开关的语句循环。
- 这个基点上的验证（Iteration 000 的 Act Response，同一提交）：
  - `cargo test -j 2 --lib --bins -- --test-threads=1`：486 passed / 0 failed / 1 ignored。
  - 五个集成目标批全部 0 failed，其中 `cli_test` 162 passed / 2 ignored，单批约 136 秒。
  - `cargo clippy -j 2 --offline --locked --all-targets --message-format=short` 退出码 0。
  - 可归因质量门的基线（`design.md` D14），本 Iteration 所涉文件：格式差异位置 `src/cli/mod.rs` 1 处（`:528`）、`tests/cli_test.rs` 26 处，其余为 0；clippy 诊断在这些文件上都是 0。`rustfmt --check src/cli/mod.rs` 会连带检查子模块，另外报出 `src/cli/key_cache.rs` 的 3 处既有位置。
- 环境：Linux x86_64（WSL2），rustc 1.99.1，32 逻辑核、7.6 GiB 内存。构建用 `-j 2`，测试一律 `-- --test-threads=1`（M19）。cargo 会打印一行宿主告警 `/home/daivy/.cargo/config is deprecated`，与代码无关。
- Current-State Evidence:

**`src/cli/mod.rs`（行号对应 `0887ee3`）**

- `:100-133` `CliArgs`：位置参数 `db: Option<String>` 与 `sql: Option<String>`，另有 `format`、`key`、`password_file`、`busy_timeout`、`readonly`、`command`。
- `:265-271` `FormatArg`。`:1288-1301` `kind(format) -> OutputKind`：显式 `--format` 优先，否则 stdout 是终端用 `Table`，别的用 `Json`。
- `:273-279` `run()`：解析后调 `execute_command`，再调 `emit_error_status(args.format, &status)`（`:287-309`，经 `emit_stderr` 写 stderr）。
- `:311-442` `execute_command`。`:374` 的分派臂 `None if args.db.is_none() || args.sql.is_none() => None` 在缺 SQL 时跳过口令解析，其上方注释（`:366-369`）写着「主命令缺参时不读密码文件」。`:376-378` 是 `:memory:` 的密钥通道拒绝。`:381-385` 调 `resolve_password`。`:441` 分派到 `execute_main_command`。
- `:630-703` `execute_main_command`：`:635-644` 对 `(db, sql)` 匹配，任一缺失就返回 `Usage("missing <db> and/or <sql>; usage: rtsql <db> <sql> (or `rtsql --help`)")`；`:649-654` `:memory:` 与 `--readonly` 并用时的拒绝；`:655-671` 名称解析与存在性检查，缺失时 `General("database '{db}' does not exist; create it first with: rtsql new {db}")`；`:673-703` 调 `execute_command_inner_mode`。
- `:705-736` `SignalFuture` 类型与 `sigint_future`、`sigterm_future`：每次调用新建一个 `tokio::signal::unix::Signal`，包装成 `Pin<Box<dyn Future<Output = ()> + Send>>`；注册失败时保持 pending。
- `:739-758` `open_main_or_attach(path, key, readonly, lock_wait) -> Result<Database, StorageError>`。`:760-777` `open_error_status(db_path, e) -> ExitStatus`：`DatabaseLocked` → `Locked("database is locked: {路径}")`，`InvalidKey` → `InvalidKey`，其余 → `General("failed to open database {路径}: {e}")`。
- `:815-902` `execute_command_inner_mode`：`:828-829` 建阶段 1 的两个信号 future；`:832-838` 打开；`:839-846` 打开与信号竞争，信号 → `Signaled(2 | 15)`，失败 → `open_error_status`；`:852-861` 应用 `RTSQL_WAL_CHECKPOINT_BYTES` 与 `RTSQL_QUERY_MEMORY_BYTES`；`:867` `AttachSession::default()`；`:869-873` 工作负载与信号竞争；`:878-887` 关闭附加库并映射状态；`:888-901` `db.close()` 并映射状态。
- `:905-917` `close_attached_databases(session) -> Option<String>`：逐个 `close()`，返回首个失败的消息 `close failed: attached database '{别名}': {e}`，后续失败只写 stderr。
- `:927-941` `struct AttachSession { dbs: HashMap<String, Arc<Database>> }`，方法 `contains`、`register`。
- `:944-951` `AttachFailure { Sql, Locked, InvalidKey }`。`:956-996` `attach_database(session, info, key, readonly, lock_wait)`：重复别名先于打开判定，报 `attach alias '{别名}' is already registered in this session`；随后路径解析、存在性检查、打开、应用两个环境通道、注册。
- `:1015-1227` `run_sql(db, sql, format, key, lock_wait, attach_session) -> ExitStatus`：`:1023-1029` 整段 `parse_stage`，失败返回 `Sql(format!("Parse error: {e}"), None)`；`:1037` 建一个 `TransactionSession`；`:1043-1213` 循环体依次是 ATTACH 臂（`:1047-1093`）、事务语句臂（`:1099-1127`）、普通语句臂（`:1129-1210`：`plan_stage_routed` → `get_plan_output_columns` → 按 `tx_id` 选 `execute_stage_in_tx_routed` 或 `execute_stage_routed` → 渲染）；每处失败都先调 `rollback_session` 再包装文案；`:1218-1224` 收尾时若事务仍开着就回滚，并输出 `uncommitted transaction was rolled back at exit` 或 `uncommitted transaction rollback failed: {e}`。
- `:1232-1240` `rollback_session(db, session) -> bool`：事务开着才回滚，失败写 `session rollback failed: {e}`；返回调用前是否在事务里。
- `:1247-1260` `sql_failure_status(k, n, error, statement_text, in_transaction, sqlstate)`；`:1263-1285` `sql_failure_message`：`statement {k} of {n} failed: {error}; statement: {显示}`，显示超过 200 字符截断并加 `...`；`k > 1` 时追加 `; previous statement(s) were not committed (rolled back with the transaction)` 或 `; previous statement(s) were committed`。
- `:1304-1311` `emit_stdout(text) -> Result<(), String>`：写文本、换行、flush，失败文案 `write to stdout failed: {e}`。`:1313-1316` `emit_stderr(message)`：写一行，忽略错误。
- `:1318` 起是单元测试，其中四个经 `execute_command_inner` 或 `execute_command_inner_mode` 运行，用闭包注入信号 future：`phase2_signal_runs_close_and_returns_signaled`、`phase1_signal_during_lock_wait_returns_signaled`、`phase2_signal_closes_attached_databases`、`attached_close_failure_preserves_primary_status`。后者的关闭失败靠「把 `a.checkpoint` 路径换成目录」注入。

**库侧事实**

- `src/transaction/session.rs:19-80` `TransactionSession`：`new`、`is_active`、`tx_id`、`tx`、`begin(db)`、`commit(db)`、`rollback(db)`；失败文案是 `transaction already active` 与 `no active transaction`。
- `src/database.rs`：`is_readonly()`（`:374`）、`path()`（`:389`，内存库返回 `":memory:"`）、`close()`（`:1121-1127`，先 checkpoint 再停刷盘循环，checkpoint 失败也照常停）。
- 显式事务内语句失败后事务仍可用：`tests/explicit_tx_test.rs::explicit_tx_survives_failed_statement`。显式事务内的语句被取消后事务保持活跃，调用方回滚能撤销它的写入：`tests/statement_cancellation_test.rs::abandoned_statement_in_explicit_tx_keeps_tx_open`。
- 同一进程内对同一个文件再开一个 `Database` 会锁冲突，先例是 `tests/attach_session_test.rs::attach_main_database_itself_rejected_with_exit_4`；测试进程持有锁、子进程打开失败的先例是 `tests/busy_timeout_test.rs::test_cli_busy_timeout_timeout_exit_4`。

**实现约束**

- `StdoutLock<'static>` 不是 `Send`（用 rustc 1.99.1 编译一行断言确认）。one-shot 的工作 future 必须是 `Send`（`WorkFuture` 的定义），所以共用的输出汇不能持锁跨 `.await`。
- tokio 1.53.1：`tokio::signal::unix::Signal::recv` 与 `mpsc::UnboundedReceiver::recv` 都可以安全取消。libc 信号处理器一旦注册就不会注销，信号只送到当时存在的 `Signal` 流。
- `async-trait` 已是依赖。`libc` 是普通依赖，集成测试可以直接调 `libc::kill`（先例 `tests/cli_test.rs:800`）。

**sqlparser 0.44.0 分词器**（2026-11-28 用一次性程序逐例运行确认）

- 公开面只有 `Tokenizer::new(&dialect, sql)` 与 `tokenize*`。`tokenize_with_location_into_buf(&mut Vec<TokenWithLocation>)` 出错时返回 `Err(TokenizerError { message, location })`，缓冲里保留出错前的全部记号。
- `TokenWithLocation.location` 是记号起点的 `Location { line, column }`，都从 1 起，按字符计：`\n` 进入下一行第 1 列，其他字符（含 `\r` 与制表符）列号加一。
- 分词器的全部出错都是「某个构造没有闭合」，报错位置多在构造的起点。

| 输入 | 结果 |
|---|---|
| `SELECT 1;` | 无错，分号在 (1,9)，之前有非空白记号 → `Statement { end: 9 }` |
| `SELECT 'a;b';` | 分号在 (1,13) → `Statement { end: 13 }`，字符串里的分号不算 |
| `'only string';` | 分号在 (1,14) → `Statement { end: 14 }` |
| `SELECT '中';` | 分号在 (1,11)，字节偏移 12 → `Statement { end: 13 }` |
| `SELECT\r\n 1;` | 分号在 (2,3) → `Statement { end: 11 }` |
| `SELECT\r\n\t1 ;` | 分号在 (2,4) → `Statement { end: 12 }` |
| `SELECT 1 -- ; comment\n+ 1;` | 分号在 (2,4) → `Statement { end: 26 }`，注释行属于这条语句 |
| `  -- c\n;` | 分号在 (2,1)，之前只有空白 → `Skippable { end: 8 }` |
| `;;` | 分号在 (1,1) → `Skippable { end: 1 }` |
| `  \t ;  ` | 分号在 (1,5) → `Skippable { end: 5 }` |
| `SELECT 1 /* ; */` | 无错、无顶层分号 → `Open` |
| `-- x\n  \n`、空串 | 无错，记号全是空白 → `Blank` |
| `SELECT €;` | 无错，未知字符不报错，按普通语句处理 |
| `SELECT 'abc` | 报 `Unterminated string literal`，位置 (1,8) 是字符串起点；保留 2 个记号，没有分号 → `Open` |
| `SELECT "foo` | 报 `Expected close delimiter '"' before EOF.`，位置 (1,8) → `Open` |
| `E'abc` | 报 `Unterminated encoded string literal`，位置 (1,1) → `Open` |
| `/* comment` | 报 `Unexpected EOF while in a multi-line comment`，位置 (1,11)，没有保留任何记号 → `Open` |
| `$tag$abc$other$` | 报 `Unterminated dollar-quoted string at or near "tag"` → `Open` |
| `SELECT 1; SELECT 'unterminated` | 报错位置 (1,18)；保留的 7 个记号里有分号 (1,9) → `Statement { end: 9 }` |

**测试夹具**

- `tests/cli_test.rs:28-106`：`run_cli(dir, args)`（stdin 是空设备）、`spawn_cli`、`spawn_cli_stdin(dir, args) -> Child`（三个流都是管道）、`run_cli_stdin(dir, args, input)`（写入后关闭 stdin 再等）、`wait_cli(child) -> CliOutput { code, stdout, stderr }`（60 秒 deadline，超时 kill 并 panic）。`:109` `fixture()` 建带 `db/` 子目录的 TempDir。文件门是 `#![cfg(all(feature = "network", feature = "cli"))]`，因为它引用了 network 类型。
- `tests/cli_test.rs:971-982` `test_missing_sql_arg_exit_2`：`run_cli(dir.path(), &["app"])` 断言退出码 2。这是全仓库唯一一个只带库名调用二进制的用例。
- `tests/cli_test.rs:793-879` 是信号用例：`:793-813` 用固定延时后 `kill(SIGINT)`；`:817-858` 用「子进程已持有库文件锁」作确定性锚点（对库文件 `try_lock()` 返回 `WouldBlock`）。
- `tests/attach_session_test.rs:120-140` `two_db_fixture()`：`app` 有表 `t (id INT)` 一行 7，`other` 有表 `u (id INT)` 一行 9。新文件需要同样的数据，自己建，不要引用它。
- `tests/busy_timeout_test.rs:77-140`：带环境注入的 spawn 与 wait；`:272-300` 是预算耗尽 exit 4 的用例。
- 经命令行建加密库的先例：`tests/e2e_test.rs:1096` `run_cli(dir.path(), &["new", "--key", "pw", "enc"])`；带口令执行是 `tests/cross_db_dml_test.rs:1126` 的 `&["--key", "k1", "sec", "SELECT …"]`。
- 非 TTY 下默认输出是 JSON，一行一个文档：行集 `{"columns":[…],"rows":[[…]]}`，DDL 与 DML 是 `{"affected_rows":N}`（`src/cli/render.rs:24-52`）。

- Code and Critical Path:

one-shot 的路径是 `run()` → `execute_command` → `execute_main_command` → `execute_command_inner_mode`（打开、工作负载与信号竞争、关闭）。会话要在同一条分派链上多一个分支，并且不能被 `execute_command_inner_mode` 的阶段 2 竞争包住：那个竞争把任何 SIGINT 都映射成 `Signaled(2)` 并直接丢掉工作负载，会话需要自己区分「TTY 下中断当前语句」和「结束会话」。所以把打开与收尾从 `execute_command_inner_mode` 里拆出来共用，会话用一对持久信号源贯穿打开与循环。

**Implementation Guidance**

- 任务顺序 T2 → T4 → T3 → T5 → T6，每个任务先写先行测试并观察 RED，再实现。T4 是重构，没有新的行为测试，按重构分支执行。
- 新文件 `src/cli/session.rs` 在 `cli/mod.rs` 里用 `mod session;` 声明。它是 `cli` 的子模块，可以直接使用 `cli/mod.rs` 的私有项，不需要放宽任何可见性。
- `tokio::select!` 的分支体在语句 future 仍活着时运行，会与它争借用。分支体只产出枚举值或直接返回，回滚与输出放到 `select!` 之后做。
- one-shot 的输出必须逐字节不变。`CliStreams`、`render_error`、`open_with_env`、`finish`、`execute_statement` 都是把现有代码挪位置，不趁机改文案。
- 新增或修改的测试一律 `--test-threads=1`，并保留未过滤的输出或先把全部输出落盘再取摘要，失败时必须能看到失败的用例名。

**Task Definitions**

### T2: 会话入口、打开与收尾共用

- Requirement/Scenario: R1、R2 / S2；R7 的共用收尾部分
- Depends on: None（Iteration 000 已完成）
- Targets: `src/cli/mod.rs` 的 `execute_command`、`execute_main_command`、`execute_command_inner_mode`、`close_attached_databases`，新增 `CliStreams`、`GlobalStreams`、`render_error`、`resolve_main_db_path`、`open_with_env`、`finish`、`execute_session_command`、`os_signal`；新文件 `src/cli/session.rs`；`tests/cli_test.rs`（只改一个用例）；新文件 `tests/cli_session_test.rs`
- Current behavior: `rtsql <db>` 不带 SQL 时 exit 2，文案 `missing <db> and/or <sql>; …`，这种形态不解析口令。
- Required behavior:
  - `(Some(db), None)` 进入会话。口令照 one-shot 解析：`:374` 的分派臂改成只在 `args.db.is_none()` 时跳过。无参数仍 exit 2，文案改为 `missing <db>; usage: rtsql <db> <sql> (or rtsql <db> for a session; or rtsql --help)`。
  - `resolve_main_db_path(db, readonly) -> Result<(PathBuf, bool), ExitStatus>` 从 `execute_main_command` 提取 `:649-671`：`:memory:` 与 `--readonly` 并用的拒绝、名称解析、存在性检查。one-shot 与会话共用，文案不变。
  - `CliStreams` trait 与 `GlobalStreams`：`stdout(text)` 等价于现在的 `emit_stdout`（文本、换行、flush，失败文案 `write to stdout failed: {e}`）；`stdout_raw(text)` 写文本并 flush，不加换行，供提示符用；`stderr(message)` 等价于 `emit_stderr`。每次调用短暂加锁，不持锁跨 `.await`。
  - `render_error(io, kind, status)` 接管 `emit_error_status` 的正文，`run()` 改调它。JSON 格式写单行对象，否则写文本并在行尾加 ` [SQLSTATE …]`，文案不变。
  - `open_with_env(db_path, key, readonly, in_memory, lock_wait, aborted)` 承担 `:832-861`：打开与 `aborted` 竞争，成功后应用两个环境通道，失败走 `open_error_status`。`finish(db, attach_session, status, io)` 承担 `:878-901`。`execute_command_inner_mode` 改为调用这两个函数，行为不变。
  - `session::InputEvent { Line(String), Eof, ReadFailed(String) }`、`session::spawn_stdin_reader() -> UnboundedReceiver<InputEvent>`（`design.md` D2）、`session::SignalSource`（`design.md` D7）与 `os_signal(kind) -> Box<dyn SignalSource>`（注册失败时返回永不触发的源）。`SignalSource` 对 `tokio::signal::unix::Signal` 的实现是产品代码；对 `UnboundedReceiver<()>` 的实现只给单元测试用，放在 `#[cfg(test)]` 里。
  - `session::run_session` 的骨架：本任务内签名只有 `input`、`sigint`、`sigterm`、`io` 四个参数，`design.md` D6 里的其余参数由 T3 按需要加入，避免出现用不到的参数。循环里只做 `select!`：SIGTERM 返回 `Signaled(15)`，SIGINT 返回 `Signaled(2)`，`Line` 丢弃，`Eof` 或通道关闭返回 `Success`，`ReadFailed(e)` 返回 `General("failed to read stdin: {e}")`。不输出任何内容，不执行语句。
  - `execute_session_command(args, key, lock_wait)`：`resolve_main_db_path` → 创建一对信号源（先于打开）→ 起读线程 → `std::io::stdin().is_terminal()` 判定是否交互 → `open_with_env`（`aborted` 为两个信号源的竞争）→ `run_session` → `finish`。初始输出格式取 `kind(args.format)`。
- Preserve: one-shot 与全部子命令的输出、退出码、文案逐字节不变；既有四个单元测试的断言不变；`:memory:` 的密钥通道拒绝（`:376-378`）位置不变。
- Forbidden: 执行语句；提示符；元命令；改动 `src/cli/` 之外的产品文件；改 clap 的帮助文案（留给 T10）。
- First test: `tests/cli_test.rs` 把 `test_missing_sql_arg_exit_2` 改名为 `db_without_sql_enters_session`，断言改为退出码 1 且 stderr 含 `database 'app' does not exist; create it first with: rtsql new app`。命令 `cargo test -j 2 --test cli_test db_without_sql_enters_session -- --test-threads=1`。预期 RED：退出码是 2。
- GREEN condition: 上面的用例通过，且新建的 `tests/cli_session_test.rs`（文件门 `#![cfg(feature = "cli")]`）里下列用例通过：
  - `existing_db_with_empty_stdin_exits_zero`：先 `rtsql new app`，`rtsql app` 的 stdin 给空输入后关闭 → exit 0，stdout 与 stderr 都为空。
  - `no_arguments_usage_names_the_session`：`rtsql` 不带参数 → exit 2，stderr 含 `rtsql <db> for a session`。
  - `session_resolves_password_channel`：`rtsql --password-file <不存在的路径> app`，stdin 为空 → exit 1，stderr 含 `failed to read password file`。
  - `session_locked_main_exits_4`：`rtsql new app` 后测试进程内 `Database::open` 持有该文件，`rtsql --busy-timeout 0 app` 的 stdin 为空，`RTSQL_BUSY_TIMEOUT` 移除 → exit 4，stderr 含 `database is locked`。
  - `memory_session_with_readonly_is_usage_error`：`rtsql --readonly :memory:`，stdin 为空 → exit 2，stderr 含 `:memory: does not support --readonly`。
  - `memory_session_with_empty_stdin_exits_without_files`：工作目录是 TempDir，`rtsql :memory:` 的 stdin 为空 → exit 0，目录里没有名为 `:memory:` 的文件。
  - `src/cli/session.rs` 的单元测试：`skeleton_reads_to_eof_without_output`（送几行后 `Eof`，返回 `Success`，输出为空）、`skeleton_returns_signaled_for_pending_signal`（预先投入 SIGINT 得 `Signaled(2)`，投入 SIGTERM 得 `Signaled(15)`）、`skeleton_reports_stdin_read_failure`。
- Verification: `cargo test -j 2 --lib -- --test-threads=1`（既有四个单元测试仍通过，新单元测试通过）；`cargo test -j 2 --test cli_session_test -- --test-threads=1`；`cargo test -j 2 --test cli_test -- --test-threads=1`（约 136 秒，只在本任务 GREEN 时跑一次）。
- Stop when: 提取 `open_with_env` 或 `finish` 后既有四个单元测试里任何一个的断言需要改动；发现 `execute_command_inner_mode` 的行为无法在不改文案的前提下保持。

### T4: 逐条语句执行器提取（重构）

- Requirement/Scenario: R5（one-shot 与会话复用同一条语句路径）
- Depends on: T2
- Targets: `src/cli/mod.rs` 的 `StatementContext`、`StatementFailure`、`execute_statement`、`run_sql`、`rollback_session`
- Current behavior: 语句循环只存在于 `run_sql`（`:1015-1227`），ATTACH、事务语句、普通语句三种分派与渲染都写在它的循环体里。
- Required behavior: 按 `design.md` D4 提取 `StatementContext<'a>`、`StatementFailure` 与 `execute_statement(ctx, stmt, tx_session, io) -> Result<bool, StatementFailure>`。`run_sql` 改为整段 `parse_stage` 后对每条语句调用它；任何失败先 `rollback_session(db, &mut session, io)` 再按现状包装：`Sql` 走 `sql_failure_status(k, n, …)`，`Locked` 与 `InvalidKey` 走 `sql_failure_message(k, n, …)`，`Output` 走 `ExitStatus::General`。收尾的未提交事务回滚与两条提示保持原样。`rollback_session` 多一个输出汇参数。`run_sql` 自己创建 `GlobalStreams`，不把它经闭包捕获进工作负载。
- Preserve: one-shot 的 stdout、stderr、退出码逐字节不变；`sql_failure_status` 与 `sql_failure_message` 不改；ATTACH 成功与事务语句成功都渲染 `Affected(0)`；`plan_stage_routed` 的文本实参仍是 `stmt.to_string()`。
- Forbidden: 会话侧的任何调用（留给 T3）；改文案；把回滚或包装放进 `execute_statement`。
- First test: 重构分支。改前的 GREEN 是 T2 完成时的同一组命令结果，不重跑；改后跑同一组。
- GREEN condition: `cargo test -j 2 --lib -- --test-threads=1` 与 `cargo test -j 2 --test cli_test --test attach_session_test --test tx_statement_test --test cross_db_dml_test --test import_input_surface_test -- --test-threads=1` 全部 0 failed，用例数与改前相同。
- Verification: 同 GREEN condition。
- Stop when: 为了让提取成立必须改变某条 one-shot 输出的顺序或文案。

### T3: 输入、语句终止与逐条执行

- Requirement/Scenario: R3、R4 / S1、S3、S4、S5、S25、S6 的提交部分、S7、S22
- Depends on: T2、T4
- Targets: `src/cli/session.rs` 的 `split_statement`、`Boundary`、行列转字节偏移的助手、主循环的输入分支、提示符与语句执行；`tests/cli_session_test.rs` 新增用例
- Current behavior: T2 的骨架把输入全部丢弃，不执行语句。
- Required behavior:
  - `split_statement(buffer: &str) -> Boundary`，四个变体与判定步骤见 `design.md` D3，期望值以上面的分词器事实表为准。
  - 主循环按 `design.md` D6 的表执行，状态有 `buffer`、`eof_seen`、一个 `TransactionSession`、语句序号 `k`。等待输入时 `select!` 用 `biased`，分支顺序为 SIGTERM、SIGINT、输入；本任务内两个信号分支沿用骨架的返回值。
  - 一条文本的执行：`parse_stage(text)`，失败返回 `Sql(format!("Parse error: {e}"), None)`；成功后对每条语句用 `StatementContext { db, kind, key, lock_wait, attach_session }` 调 `execute_statement`。`kind` 是会话当前的输出格式。
  - 交互时在等待输入前写提示符：缓冲是 `Open` 用 `   -> `，否则用 `rtsql> `，经 `stdout_raw`。非交互不写。
  - 行到达时先去掉一个结尾 `\n`、再去掉一个结尾 `\r`，压入缓冲后补一个 `\n`。
  - 本任务内的临时出错策略：`execute_statement` 返回失败时立即返回映射后的 `ExitStatus`（`Sql`、`Locked`、`InvalidKey` 原样，`Output` → `General`），不回滚、不包装文案。T5 会替换这一段。
- Preserve: one-shot 不受影响；`TransactionSession` 与 `AttachSession` 由 `run_session` 的循环在语句之间持有；ATTACH 与事务语句在会话内和 one-shot 走同一个 `execute_statement`。
- Forbidden: 失败文案与回滚策略（T5）；元命令识别（以 `.` 开头的行在本任务里就是普通 SQL 文本）；诊断包装（T8）；改动 `src/cli/` 之外的产品文件。
- First test: `tests/cli_session_test.rs::script_runs_to_eof`。库 `app` 已建，stdin 送入 `CREATE TABLE t (id INT PRIMARY KEY);\nINSERT INTO t VALUES (1);\nSELECT * FROM t;\n` 后关闭 → stdout 依次是三行 `{"affected_rows":0}`、`{"affected_rows":1}`、`{"columns":["id"],"rows":[[1]]}`，stderr 为空，exit 0；随后 `rtsql app "SELECT id FROM t"` 读到 1。命令 `cargo test -j 2 --test cli_session_test script_runs_to_eof -- --test-threads=1`。预期 RED：stdout 为空。
- GREEN condition: 上面的用例，加上：
  - `multiline_statement`（S3）：`SELECT\n  id\nFROM t\n;` → stdout 只有 `{"columns":["id"],"rows":[[7]]}` 一行。
  - `semicolons_in_strings_and_comments`（S4）：按 `proposal.md` 的输入，stdout 依次是 `{"affected_rows":0}`、`{"affected_rows":1}`、`{"columns":["v"],"rows":[["a;b"]]}`，exit 0。
  - `blank_input_produces_no_output`（S5）：`\n;\n   \n-- x\n` → 无输出，exit 0。
  - `pipe_runs_each_statement_on_arrival`（S25）：stdin 与 stdout 都是管道并保持打开。写入 `SELECT id FROM t;\n` 后读一行，得到 `{"columns":["id"],"rows":[[7]]}`；再写一次再读一行；关闭 stdin 后 exit 0。读一行要有 60 秒 deadline。
  - `explicit_transaction_spans_statements`（S6 的提交部分）：`t` 原有 1 行（主键 1）。送入 `BEGIN;\nINSERT INTO t VALUES (2);\nSELECT count(*) FROM t;\nCOMMIT;\nSELECT count(*) FROM t;\n` → 两处 `count` 的行都是 2；重开后仍是 2。
  - `commit_and_rollback_take_effect`（S7）：`BEGIN; INSERT INTO t VALUES (3); COMMIT; BEGIN; INSERT INTO t VALUES (4); ROLLBACK; SELECT count(*) FROM t;` → 最后一行含 `"rows":[[3]]`，重开后仍是 3。
  - `cross_database_read_write_in_session`（S22）：`app` 有 `t (id INT)` 一行 7，`other` 有 `u (id INT)` 一行 9。送入 `ATTACH 'other' AS o;\nINSERT INTO o.u VALUES (8);\nSELECT id FROM o.u ORDER BY id;\n` → `{"affected_rows":0}`、`{"affected_rows":1}`、`{"columns":["id"],"rows":[[8],[9]]}`；之后 `rtsql other "SELECT count(*) FROM u"` 的行是 2。
  - 单元测试：`split_statement_statement`、`split_statement_skippable`、`split_statement_blank_and_open`、`split_statement_unterminated_constructs_are_open`、`split_statement_semicolon_before_tokenizer_error`、`split_statement_multibyte_and_crlf`，逐条对应事实表；`interactive_prompts_are_written`（交互时输入 `SELECT id FROM` 与 `t;` 两行，stdout 以 `rtsql>    -> {` 开头且含 `"rows":[[7]]`；同样的输入在非交互下没有 `rtsql>`）。
- Verification: `cargo test -j 2 --lib -- --test-threads=1`；`cargo test -j 2 --test cli_session_test -- --test-threads=1`。
- Stop when: 事实表里任何一条与实际运行不符；`parse_stage` 对某条本应忽略的输入报出 `Empty SQL` 以外的错误。

### T5: 出错策略与收尾

- Requirement/Scenario: R6、R7、R2 / S6 的 EOF 部分、S8、S9、S10、S21、S23、S24
- Depends on: T3
- Targets: `src/cli/session.rs` 的失败文案、两种模式的失败策略、结束回滚；`tests/cli_session_test.rs` 新增用例
- Current behavior: T3 的临时策略：失败即返回裸的错误状态，不回滚，结束时不处理未提交事务。
- Required behavior:
  - 解析错误保持 `Parse error: …`。其他失败为 `statement {k} failed: {错误}; statement: {语句显示}`，显示超过 200 字符截断并加 `...`。非 TTY 且 `k > 1` 时追加前序语句说明：回滚前事务开着用 `; previous statement(s) were not committed (rolled back with the transaction)`，否则用 `; previous statement(s) were committed`。`Locked` 与 `InvalidKey` 用同样的包装，退出码分类不变。
  - 非 TTY：先 `rollback_session`，再 `render_error`，返回该失败的 `ExitStatus`。
  - TTY：`render_error` 写 stderr 后继续，显式事务保持打开。TTY 里出过错不影响退出码。
  - 结束回滚：EOF 时事务仍开着就回滚，成功输出 `uncommitted transaction was rolled back at exit`，失败输出 `uncommitted transaction rollback failed: {e}`，返回 `Success`。
  - `ReadFailed` 的文案沿用骨架的 `failed to read stdin: {e}`。
- Preserve: one-shot 的 `sql_failure_message` 与 `sql_failure_status` 不改（会话另写自己的构造，200 字符截断与前序语句说明的文案和它相同）；`render_error` 是会话唯一的错误输出通道。
- Forbidden: 信号路径的回滚（T6）；元命令；给 one-shot 增加任何行为。
- First test: `tests/cli_session_test.rs::non_tty_stops_at_first_failure`。`t` 的主键 1 已存在。送入 `INSERT INTO t VALUES (9);\nINSERT INTO t VALUES (1);\nINSERT INTO t VALUES (8);\n` → exit 3；stderr 是一行 JSON，含 `statement 2 failed: Execution error: Duplicate key` 与 `; statement: INSERT INTO t VALUES (1); previous statement(s) were committed`，不含 `sqlstate`；重开后 9 在、8 不在。命令 `cargo test -j 2 --test cli_session_test non_tty_stops_at_first_failure -- --test-threads=1`。预期 RED：stderr 没有语句序号。
- GREEN condition: 上面的用例，加上：
  - `eof_rolls_back_open_transaction`（S6）：`t` 原有 1 行。送入 `BEGIN;\nINSERT INTO t VALUES (2);\nSELECT count(*) FROM t;\n` 后 EOF → stdout 含 `"rows":[[2]]`，stderr 含 `uncommitted transaction was rolled back at exit`，exit 0，重开后的行数是 1。
  - `nested_begin_and_commit_without_transaction_stop_the_session`（S24）：`BEGIN;\nBEGIN;\nINSERT INTO t VALUES (6);\n` → exit 3，stderr 含 `statement 2 failed` 与 `transaction already active`，重开后没有 6；只有 `COMMIT;` → exit 3，含 `no active transaction`。
  - `readonly_session_rejects_writes`（S21）：`rtsql --readonly app`，送入 `INSERT INTO t VALUES (5);\n` → exit 3，stderr 含 `25006`，重开后没有 5。
  - `encrypted_session_with_key`（S21，`#[cfg(feature = "crypto")]`）：`rtsql new --key pw enc` 后，`rtsql --key pw enc` 送入建表与插入语句 → exit 0；`rtsql --key pw enc "SELECT …"` 读回该行。
  - `attach_failures_stop_the_session`（S23）：会话命令带 `--busy-timeout 0`。附加库被测试进程持锁时，`ATTACH '<路径>' AS x;` → exit 4，stderr 含 `database is locked`；同一会话里两次 `ATTACH 'other' AS o;` → exit 3，stderr 含 `attach alias 'o' is already registered in this session`。
  - 单元测试（`src/cli/session.rs`）：`interactive_continues_after_failure`（S9：`BEGIN;`、重复主键的 INSERT、`INSERT … (5)`、`COMMIT;`、`SELECT count(*) FROM t;` → stderr 恰有一条错误，行数多 1，返回 `Success`）；`interactive_keeps_transaction_open_after_failure`（`BEGIN;`、一条引用不存在表的 INSERT、`ROLLBACK;`、`SELECT count(*) FROM t;` → 行数不变，stderr 有那条错误）；`read_failure_returns_general`。
  - S10 由既有单元测试 `attached_close_failure_preserves_primary_status` 经共用的 `finish` 继续覆盖，该测试的断言不变。
- Verification: `cargo test -j 2 --lib -- --test-threads=1`；`cargo test -j 2 --test cli_session_test -- --test-threads=1`。
- Stop when: 某类失败的退出码分类与 one-shot 对同一失败的分类不一致。

### T6: 信号

- Requirement/Scenario: R8 / S11、S12
- Depends on: T5
- Targets: `src/cli/session.rs` 的信号竞争与处理；`tests/cli_session_test.rs` 新增用例
- Current behavior: 骨架只在等待输入时响应信号，一律返回 `Signaled`；语句执行期间不与信号竞争。
- Required behavior: 按 `design.md` D7 的两张表。
  - 语句执行期间与两个信号源竞争，`biased` 且信号分支在前，已经排队的信号让语句在开始前就被取消。分支体只产出枚举值，回滚与输出放到 `select!` 之后。
  - TTY 的 SIGINT：回滚未提交事务，stdout 写一个换行，stderr 写 `statement interrupted; uncommitted transaction was rolled back`；没有事务时只写 `statement interrupted`。回到提示符，会话继续。
  - 非 TTY 的 SIGINT 与两种模式的 SIGTERM：回滚未提交事务后返回 `Signaled(2 | 15)`，回滚失败写 `session rollback failed: {e}`。
  - 等待输入期间：TTY 的 SIGINT 清空缓冲、写一个换行、下一轮重新输出提示符；其余同上。
- Preserve: 打开阶段的信号行为不变（T2 已接好）；one-shot 的信号用例不变；回滚显式事务的能力依据 `abandoned_statement_in_explicit_tx_keeps_tx_open`。
- Forbidden: 让元命令与信号竞争（元命令属于 Iteration 002）；改动 `src/cli/` 之外的产品文件。
- First test: 单元测试 `src/cli/session.rs` 的 `interactive_sigint_interrupts_statement_and_rolls_back`，写法见 GREEN condition。命令 `cargo test -j 2 --lib interactive_sigint_interrupts_statement_and_rolls_back -- --test-threads=1`。预期 RED：语句执行还没有与信号竞争，`ATTACH` 会等到锁等待结束后报错，排队的 SIGINT 在下一次等待输入时才被消费，`run_session` 返回 `Signaled(2)` 而不是 `Success`。
- GREEN condition: 上面的单元测试，加上：
  - `sigint_at_prompt_exits_130`：`rtsql app` 的 stdin 是保持打开的管道；等到子进程持有库文件锁（对库文件 `try_lock()` 返回 `WouldBlock`，10 秒 deadline）后 `libc::kill(SIGINT)` → exit 130。
  - `sigterm_at_prompt_exits_143`：同样的锚点，`SIGTERM` → exit 143。
  - `sigint_during_lock_wait_exits_130`：附加库被测试进程持锁，`RTSQL_BUSY_TIMEOUT=10000`，送入 `ATTACH '<路径>' AS x;\n` 后等 500 毫秒再 `kill(SIGINT)` → exit 130。
  - 单元测试（`src/cli/session.rs`）。需要让语句停在执行中时，用一个被测试进程持锁的文件：`lock_wait` 给 3 秒，输入里的 `ATTACH` 会等锁；另一个任务在 300 毫秒后投入信号。
    - `interactive_sigint_interrupts_statement_and_rolls_back`（S11）：`t` 原有 1 行。输入 `BEGIN;`、`INSERT INTO t VALUES (2);`、`ATTACH '<被锁的文件>' AS x;`，300 毫秒后投入 SIGINT，随后再送 `SELECT count(*) FROM t;` 与 `Eof` → 返回 `Success`，stderr 含 `statement interrupted; uncommitted transaction was rolled back`，stdout 的行数是 1，`AttachSession` 里没有 `x`。
    - `interactive_sigint_clears_pending_input`（S11）：先送 `SELECT` 这一行，100 毫秒后投入 SIGINT，再送 `SELECT id FROM t;` 与 `Eof` → stdout 以 `rtsql> ` 开头，含一个 `   -> ` 和 `"rows":[[7]]`，stderr 为空，返回 `Success`。
    - `non_interactive_sigterm_during_statement_rolls_back`（S12）：与第一个用例相同的输入与持锁文件，改投入 SIGTERM，不交互 → 返回 `Signaled(15)`。会话返回后对主库 `close()` 再重开，`t` 的行数仍是 1。
- Verification: `cargo test -j 2 --lib -- --test-threads=1`；`cargo test -j 2 --test cli_session_test -- --test-threads=1`；`cargo test -j 2 --test busy_timeout_test --test cli_test -- --test-threads=1`（one-shot 的信号用例不变）。
- Stop when: 取消一条显式事务内的语句后回滚失败，或回滚后重开仍能看到被取消语句的行。

**Invariants**

- 本 Iteration 不改 `src/cli/` 之外的任何产品文件，也不改 lib 的公共接口。
- one-shot 主命令与全部子命令的输出、退出码、文案逐字节不变；唯一的例外是 `rtsql <db>` 不带 SQL 这种形态和 `rtsql` 不带参数的文案，两者都是 R1 的目标行为。
- M13：async 路径不持 `std::sync::Mutex` 跨 `.await`。M21：`cli` 是入口层叶子，会话状态（事务、附加库注册）归入口层。M22：不新增诊断出口，命令行自身的输出都经 `CliStreams`，不直接写 `println!` / `eprintln!`。
- 新增测试文件带文件门 `#![cfg(feature = "cli")]`。
- 不做行编辑：TTY 下按终端规范模式逐行读取。
- 不引入身份证明机制或判定层。

**Acceptance**

1. S2：库不存在时 `rtsql app` exit 1 并提示 `rtsql new`，不创建文件；`rtsql` 不带参数 exit 2。映射 R1、T2。
2. S21 的打开部分：`:memory:`、`--readonly` 与 `:memory:` 的互斥、锁等待预算、口令通道在会话形态下与 one-shot 一致。映射 R2、T2、T5。
3. S1、S3、S4、S5、S25：脚本、多行、字符串与注释里的分号、空输入、管道逐条执行。映射 R3、T3。
4. S6、S7、S22：事务跨语句、提交与回滚、跨库读写。映射 R4、T3。
5. one-shot 的输出逐字节不变。映射 R5、T4。
6. S8、S24：非 TTY 遇错即停与带序号的文案；S9：TTY 出错继续且事务保持打开。映射 R6、T5。
7. S6 的 EOF 部分、S10：结束回滚与关闭失败的退出码。映射 R7、T2、T5。
8. S11、S12：非 TTY 的 130 与 143；TTY 的中断、回滚、清空输入。映射 R8、T6。

**Verification**

全部命令串行执行，同一条命令带 `-- --test-threads=1`。逐任务的命令在各 Task Definition 里。Iteration 收尾：

| 目的 | 命令 | 通过条件 |
|---|---|---|
| 库单元测试 | `cargo test -j 2 --lib --bins -- --test-threads=1` | 退出码 0，failed 0 |
| 本 Iteration 的集成目标 | `cargo test -j 2 --test cli_session_test --test cli_test --test attach_session_test --test tx_statement_test --test busy_timeout_test --test readonly_session_test --test import_input_surface_test -- --test-threads=1` | 退出码 0，各目标 failed 0 |
| one-shot 真实入口的其余目标 | 执行时用 `grep -l 'CARGO_BIN_EXE_rtsql' tests/*.rs \| sort` 枚举，去掉上一行已跑的文件，按 M19 每批不超过 11 个目标 | 每批退出码 0，failed 0 |
| 关闭组合 C2 | `cargo check -j 2 --offline --locked --no-default-features --features cli,network --lib --bins` | 退出码 0 |
| 关闭组合 C3 | `cargo check -j 2 --offline --locked --no-default-features --features network,crypto --lib` | 退出码 0。C3 没有 `cli`，`rtsql` 二进制因 `required-features` 不参与构建，所以只查库 |
| 新测试文件的门 | `cargo test -j 2 --offline --locked --no-default-features --features network,crypto --test cli_session_test -- --test-threads=1` | 退出码 0，运行 0 个用例 |
| 调用点与类型检查 | `cargo clippy -j 2 --offline --locked --all-targets --message-format=short` | 退出码 0 |
| clippy 不新增 | 上一条命令的输出接 `grep -E '^(src\|tests\|benches)/'` | `src/cli/session.rs`、`tests/cli_session_test.rs`、`tests/cli_test.rs` 都是 0 条；`src/cli/mod.rs` 不多于 0 条 |
| 格式不新增 | `rustfmt --check --edition 2021 src/cli/session.rs tests/cli_session_test.rs` 与 `rustfmt --check --edition 2021 tests/cli_test.rs`、`rustfmt --check --edition 2021 src/cli/mod.rs` | 新增两个文件无输出；`tests/cli_test.rs` 的 `Diff in` 不多于 26 处；`src/cli/mod.rs` 及其子模块合计不多于 4 处 |

新增文件 `src/cli/session.rs` 与 `tests/cli_session_test.rs` 必须格式干净、clippy 诊断为 0（`design.md` D14）。

**Gate 2 Readiness**

PASS（2026-11-28）。审查项全部通过，没有 BLOCKED 或 SKIPPED。用户已于 2026-11-28 批准本 Cycle 的计划。

**Risks and Notes**

- 依赖延时的只有 T6 的三个单元测试和一个集成用例：单元测试里持锁文件让 `ATTACH` 等待 3 秒，集成用例是 `RTSQL_BUSY_TIMEOUT=10000`；信号在 100 到 500 毫秒后投入，余量充足。先例是 `tests/busy_timeout_test.rs::test_cli_sigint_during_lock_wait_exit_130` 的 500 毫秒锚点。
- `tests/cli_test.rs` 单批约 136 秒，只在 T2 与 T4 的 GREEN 以及收尾时各跑一次。
- `split_statement` 每来一行就对整个缓冲重新分词，很长的多行语句是二次方开销，本变更不处理。
- 留给 Act 的非实质选择：私有函数与类型的名字、`Boundary` 判定是否拆成两个函数、单元测试里的夹具写法、注释措辞。
- 本 Cycle 展开时更正了 `design.md` 的两处（D3 去掉 `Malformed` 分支，D7 更正持久信号源的理由）与 `tasks.md` 的任务依赖，需求、验收边界与收尾验证分级不变。

## Act Response

- Status: reported

### 实际改动

T2 → T4 → T3 → T5 → T6 全部完成，每个任务先观察 RED 再实现 GREEN。

**`src/cli/session.rs`（新文件，约 1100 行）**

- 输入接缝（design D2）：`InputEvent { Line, Eof, ReadFailed }`、`spawn_stdin_reader`（独占 stdin 的读线程，`Interrupted` 重试，EOF / 读错误后结束）。
- 信号接缝（design D7）：`SignalSource` trait（`wait`，流关闭后永久挂起）、`OsSignalSource` / `NeverSignal`、`SignalKind`、`os_signal` 工厂；测试实现 `ReceiverSource` 在 `#[cfg(test)]`。
- 语句终止（design D3）：`Boundary` 四变体、`split_statement`（sqlparser 0.44 分词器，`tokenize_with_location_into_buf`，事实表逐例覆盖）、`location_to_offset`（行列→字节偏移，按字符计）。
- 主循环（design D6/D7）：`run_session`（10 参数，状态 buffer/eof_seen/TransactionSession/k + 会话级 `StatementContext`）；Statement 与 Open+EOF 两臂经 `tokio::select!`（`biased`，信号分支在前）与两信号源竞争，分支体只产出 `SignalOutcome` 枚举，回滚与输出在 select 之后；等待臂同款竞争；TTY/非 TTY 的信号语义按 D7 两张表。
- 失败策略（design D6/R6）：`TextFailure`（Parse / Statement{k, statement_text, failure}）、`session_failure_message`（`statement {k} failed: …` + 200 字符截断 + 非 TTY 前序语句说明）、`apply_failure_policy`（TTY 渲染后继续；非 TTY 回滚后上抛）、`rollback_at_exit`（EOF 回滚提示）。
- 执行（design D6）：`execute_text`（`parse_stage` → 逐条共用 `execute_statement`）。

**`src/cli/mod.rs`**

- 输出汇（design D5）：`CliStreams` trait（`stdout`/`stdout_raw`/`stderr`）+ `GlobalStreams`；`emit_error_status` 正文迁入 `render_error(io, kind, status)`，`run()` 改调它。
- 打开与收尾共用（design D8）：`open_with_env`（打开 + 信号竞争 + 两个环境通道）、`finish`（附加库关闭 + 主库 close + 退出码映射）、`close_attached_databases` 经输出汇；`execute_command_inner_mode` 改为调用两者，既有 4 个单元测试断言不变。
- 路径解析共用：`resolve_main_db_path`（`:memory:`×`--readonly` 互斥、名称解析、存在性检查，文案不变）。
- 会话入口：`execute_session_command`（解析 → 持久信号源对 → 读线程 → 交互判定 → `open_with_env` → `run_session` → `finish`）；口令分派臂改为只在 `args.db.is_none()` 时跳过；`(Some(db), None)` 进入会话，`(None, _)` 用法文案更新。
- 语句执行器（design D4）：`StatementContext`、`StatementFailure`、`execute_statement`（三分派与渲染自 `run_sql` 原样提取）；`run_sql` 改为整段 parse + 逐条调用，失败先 `rollback_session`（多一个输出汇参数）再按现状包装；`sql_failure_status`/`sql_failure_message` 未改。

**`tests/cli_test.rs`**：`test_missing_sql_arg_exit_2` → `db_without_sql_enters_session`（exit 1 + 存在性文案 + 不建文件）。

**`tests/cli_session_test.rs`（新文件，23 用例）**：T2 打开面 6、T3 输入与执行 8、T5 失败策略 6（含 crypto 门 1）、T6 信号 3；夹具含行读取线程、带 deadline 取行/等待、锁持有锚点。

### 与计划的偏差

1. **非 TTY 失败的渲染点**（请 Plan Review 判定）：design D6/D5 字面要求「非 TTY 先回滚、再 `render_error`、后返回状态」，但 `run()` 对返回状态也会调 `render_error`，字面实现会输出两行 stderr，与 S8/T5 的「stderr 是一行 JSON」冲突。实现取：TTY 在会话内 `render_error` 后继续；非 TTY 回滚后上抛状态，由 `run()` 的 `render_error` 单次渲染。两种模式的错误都经同一个 `render_error` 函数，各恰一次；退出码与文案不变。
2. `execute_session_command` 首参多了 `db: &str`（Task Definition 签名为 `(args, key, lock_wait)`）——避免函数内重复解包 `args.db`；行为不变。
3. 质量门驱动的小改：`SignalSource` 加 `#[allow(clippy::double_must_use)]`（async-trait 0.1.89 为每个 async 方法注入无消息 `#[must_use]`，返回的 boxed Future 形态本身已视为 must_use）；`run_session` 加 `#[allow(clippy::too_many_arguments)]`（10 参数为 design D6 签名，沿 `execute_command_inner_mode` 先例）；`execute_text` 由 9 参数改为接收会话级 `StatementContext`（5 参数），上下文在 `run_session` 构建一次贯穿会话——与 D4「会话级上下文」一致。
4. 单元测试命名：T2 清单的 `skeleton_reports_stdin_read_failure` 与 T5 清单的 `read_failure_returns_general` 是同一行为，按后者命名；另两个 `skeleton_*` 测试保留原名（空白/注释输入在完整主循环下仍成立）。T3 的 `k` 过渡期未读警告由 T5 的失败文案消费消除；T2 的 `Line`/`stdout_raw` 过渡期 dead-code 警告由 T3 消费消除——最终状态 0 新增警告。
5. 测试夹具细节（Task Definition 留给 Act 的自由度）：`seed_int_table` 参数化库名/表名；管道用例用行读取线程 + deadline 取行；信号单元测试中后继输入在信号之后发送（否则排队事件会让 EOF 先于信号被消费——`interactive_sigint_clears_pending_input` 首版因此失败后修正）。

### 阻塞交接

（正常完成，整节省略）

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

- clippy 归因门首轮发现新文件 5 条诊断：`session.rs` 3 条（`double_must_use`、`run_session` 与 `execute_text` 的 `too_many_arguments`）、`cli_session_test.rs` 2 条（测试内多余 `mut`）。全部修复（偏差 3），修复触及产品代码后按验证纪律重跑全部受影响验证（lib、集成批、41 目标回归批、`cli_test`、C2/C3、clippy、rustfmt），全部重绿。
- 测试夹具缺陷一次（非产品代码）：`seed_int_table` 库名写死导致 S22 预置串库，测试内修复；`interactive_sigint_clears_pending_input` 首版事件全量预排队使 EOF 先于信号被消费，改为信号后发送后通过。
- `split_statement` 与分词器事实表逐例一致；`location_to_offset` 对多字节/CRLF 的事实表用例通过。
- 不变量核对：改动面只有 `src/cli/mod.rs`、`src/cli/session.rs` 与两个测试文件（git diff 核对）；lib 公共接口未变（Iteration 000 的签名变更之外）；async 路径无跨 `.await` 持锁；会话自身输出全部经 `CliStreams`，无 `println!`/`eprintln!`；无身份证明机制或判定层；one-shot 输出逐字节不变（162 用例 + 41 目标回归全绿）。
- 遗留 Minor 问题：无。

### 验证

全部串行（`--test-threads=1`，`-j 2` 仅构建并行）。最终代码状态下的收尾运行：

| 命令 | 实际结果 | 支持的 Acceptance |
|---|---|---|
| `cargo test -j 2 --lib --bins -- --test-threads=1` | 501 passed / 0 failed / 1 ignored | 会话单元面（split_statement 事实表、提示符、TTY 失败继续、TTY 信号中断与清缓冲、非 TTY SIGTERM 回滚重开）与既有 4 个编排单元测试；S10 经 `attached_close_failure_preserves_primary_status` |
| `cargo test -j 2 --test cli_session_test --test attach_session_test --test tx_statement_test --test busy_timeout_test --test readonly_session_test --test import_input_surface_test -- --test-threads=1` | 6 目标 23/11/21/18/15/12 全部 0 failed | S1–S8、S21–S25 的真实入口面（会话脚本/多行/分号/空输入/管道、事务跨语句与回滚、跨库读写、失败策略、附加失败、信号 130/143） |
| `cargo test -j 2 --test cli_test -- --test-threads=1` | 162 passed / 2 ignored（与基线同量） | one-shot 输出逐字节不变（R5）+ `db_without_sql_enters_session`（R1/S2） |
| 其余真二进制目标 4 批（执行时按 `grep -l 'CARGO_BIN_EXE_rtsql' tests/*.rs \| sort` 枚举，41 目标，每批 ≤11） | 11+11+11+8 目标全部 `test result: ok`，无 FAILED | T4 重构后 one-shot 全回归 |
| `cargo check -j 2 --offline --locked --no-default-features --features cli,network --lib --bins` | 退出码 0 | 组合门 C2 |
| `cargo check -j 2 --offline --locked --no-default-features --features network,crypto --lib` | 退出码 0（5 条警告均为 `database.rs`/`file_storage.rs` 非 cli 构建下的既有 key-cache 死代码） | 组合门 C3 |
| `cargo test -j 2 --offline --locked --no-default-features --features network,crypto --test cli_session_test -- --test-threads=1` | 运行 0 个用例 | 新测试文件门 |
| `cargo clippy -j 2 --offline --locked --all-targets --message-format=short` | 退出码 0；`src/cli/*`、`tests/cli_session_test.rs` 0 条诊断 | 归因质量门 |
| `rustfmt --check --edition 2021 src/cli/session.rs tests/cli_session_test.rs` | 无输出（0 处差异） | 归因质量门 |
| `rustfmt --check --edition 2021 src/cli/mod.rs`（级联子模块） | 3 处，全部为 `key_cache.rs` 既有基线（≤4） | 归因质量门 |
| `rustfmt --check --edition 2021 tests/cli_test.rs` | 26 处（= 基线） | 归因质量门 |

RED 记录：`db_without_sql_enters_session`（改前 exit 2 + 旧文案）、`non_tty_stops_at_first_failure`（改前 stderr 无语句序号）、`interactive_sigint_interrupts_statement_and_rolls_back`（改前 ATTACH 等满 3 秒后报错、SIGINT 在下一次等待输入被消费、返回 `Signaled(2)`）——与 Plan Context 预期一致。

过渡期说明：clippy 收尾运行在 T2→T6 全部落地的最终状态执行；T2/T3 中间态出现过的 dead-code/未读赋值警告均由后续任务消费消除（偏差 4）。

### Persisted Evidence

（默认省略；本 Cycle 未设 required 项）

### Experience Candidates

（无满足门槛的候选：本 Cycle 的操作路径均有仓库先例，未发现 change 范围外的实质缺陷）

### 未解决问题

（无）

## Plan Review

- Review Result: pending

**Findings**

Review 范围是 `git diff ee054ef 0d3f0b7` 的完整 diff：`src/cli/mod.rs` 684 行变动，新文件 `src/cli/session.rs` 与 `tests/cli_session_test.rs`，`tests/cli_test.rs` 一处翻转。Act Response「实际改动」与代码一致，23 个集成用例与 15 个单元测试同各 Task Definition 的清单对应。有一项阻塞 Acceptance，要求 Act 在当前 Cycle 修复。

| # | 发现 | 偏差原因 | 阻塞 |
|---|---|---|---|
| F1 | `run_session` 有两条退出路径在显式事务未提交时直接返回，没有先回滚：(a) 等待输入时 stdin 读失败（`src/cli/session.rs:401-403`）；(b) 交互模式下提示符写入失败（`:369-371`）。其余退出路径都回滚。后果是 `close()` 之后重开，未提交的行可见 | Plan 遗漏：T2 的骨架定义只写了「`ReadFailed` 返回 `General`」，D6 的结束回滚只列了 EOF、信号、失败停止三类；Act 按字面实现 | 是 |
| F2 | 非 TTY 失败不在会话内渲染，改为回滚后返回状态、由 `run()` 渲染一次（Act 报告的偏差 1） | Plan 错误：D6 的字面序列会与 `run()` 的渲染叠加成两行 stderr，与 S8 冲突。Act 的判断正确，Plan 已更正 `design.md` 的 D5 与 D6 | 否 |
| F3 | `SignalSource` 上的 `#[allow(clippy::double_must_use)]` 与 `run_session` 上的 `#[allow(clippy::too_many_arguments)]` | Act 选择。前者是 `async-trait` 给每个 async 方法注入 `#[must_use]` 的宏产物，后者有 `execute_command_inner_mode` 的先例且带说明。接受 | 否 |
| F4 | 过时的文字：`execute_session_command` 的文档仍写「骨架只把 stdin 读到 EOF，不执行语句」；`tests/cli_session_test.rs` 的文件头与两处断言消息仍写骨架与「后续任务追加用例」；`sigint_during_lock_wait_exits_130` 的文档标成 S12，应为 S11；Act Response 里留着一个带模板占位符的「阻塞交接」小节 | Act 遗漏 | 否 |
| F5 | `resolve_password` 里一处基线既有的格式差异被顺手改掉了（`cli/mod.rs`，单行 match 臂改成块） | Act 偏离，与需求无关，没有行为影响 | 否 |

F1 的证据。Plan 在 HEAD `0d3f0b7` 对应的二进制上运行（2026-11-28；库 `app` 的 `t` 原有主键 1 一行）：

- 对照：`printf 'BEGIN;\nINSERT INTO t VALUES (2);\nSELECT count(*) FROM t;\n' | rtsql app` → exit 0，stderr 有 `uncommitted transaction was rolled back at exit`，重开后 `count` 为 1。
- 路径 (a)：同样的脚本在末尾接一个 `0xFF` 字节 → stderr 为 `{"error":"failed to read stdin: stream did not contain valid UTF-8"}`，exit 1；重开后 `SELECT id FROM t ORDER BY id` 得 `[[1],[2]]`。
- 路径 (b)：伪终端作 stdin（`script -qec`），stdout 的读端读完 36 字节后关闭（`head -c 36`）→ stderr 为 `{"error":"write to stdout failed: Broken pipe (os error 32)"}`，exit 1；重开后得 `[[1],[2]]`。

表面质量：语句执行与信号竞争的 `select!` 块在 `Statement` 臂与 `Open` 加 EOF 臂各出现一次，结构相同，是可以接受的小重复。没有死代码。`execute_statement` 的提取与 `run_sql` 原循环体逐臂对应。没有新增诊断出口，也没有身份证明机制。

**Acceptance Gaps**

- R7（会话结束时未提交的显式事务先回滚）在 stdin 读失败与提示符写入失败两条退出路径上不满足，对应 Acceptance 第 7 项。证据见 Findings 的 F1。

**Evidence**

- diff 与代码：逐文件阅读。
- F1 的三次运行见上。
- 其余验证沿用 Act Response「验证」（2026-11-28，同一提交 `0d3f0b7`），覆盖范围未失效：库单元测试 501 passed / 0 failed / 1 ignored；六个集成目标全部 0 failed；`cli_test` 162 passed / 2 ignored；其余 41 个经二进制的目标分四批全部通过；C2、C3 构建门与新测试文件的门退出码 0；clippy 在 `src/cli/*` 与新测试文件上 0 条；新增两个文件格式无差异，`tests/cli_test.rs` 26 处与 `src/cli/key_cache.rs` 3 处同基线。Plan 没有重跑这些验证。
- C3 的 `cargo check` 有 5 条告警，位于 `database.rs` 与 `file_storage.rs`，是没有 `cli` 的构建下既有的死代码，不是本 Iteration 引入的。

**Follow-up Decision**

F1 是实质缺陷：未提交的数据在重开后可见。修复目标明确，仍受当前 Plan Context 的约束（T5 的结束回滚、R7、`design.md` D6），不需要新的执行上下文，所以留在当前 Cycle 修复。`Review Result` 保持 `pending`，不创建后继 Cycle，Iteration Plan 不变。

要求 Act 在当前 Cycle 完成下面这项修复：

1. 让 `run_session` 的每一条退出路径在返回前，只要显式事务还开着就先回滚。推荐把主循环提为内部函数，`run_session` 在它返回后统一调用现有的 `rollback_at_exit`；已经回滚过的路径到这里时事务已关，不会重复输出提示。也可以只在 (a)、(b) 两处返回前补回滚。提示文案与 EOF 相同，退出状态与错误文案不变。
2. 先行测试，先观察 RED：
   - 单元 `read_failure_rolls_back_open_transaction`：文件库，`t` 原有 1 行。输入 `BEGIN;`、`INSERT INTO t VALUES (2);`、`ReadFailed("boom")` → 返回 `General("failed to read stdin: boom")`，stderr 含 `uncommitted transaction was rolled back at exit`；`close()` 后重开，`t` 仍是 1 行。
   - 单元 `prompt_write_failure_rolls_back_open_transaction`：交互模式，输出汇的 `stdout_raw` 从第 3 次调用起返回 `Err`。输入 `BEGIN;`、`INSERT INTO t VALUES (2);` → 返回 `General`，stderr 含回滚提示；重开仍是 1 行。
   - 真实入口 `tests/cli_session_test.rs::stdin_read_failure_rolls_back_open_transaction`：向会话 stdin 写 `BEGIN;\nINSERT INTO t VALUES (2);\n` 再接一个 `0xFF` 字节 → exit 1，stderr 含 `failed to read stdin` 与回滚提示；`SELECT id FROM t ORDER BY id` 只有 `[1]`。需要一个按字节写入的夹具，现有 `run_cli_stdin` 只收 `&str`。
3. 验证：`cargo test -j 2 --lib -- --test-threads=1` 与 `cargo test -j 2 --test cli_session_test -- --test-threads=1` 全部 0 failed；`src/cli/session.rs` 与 `tests/cli_session_test.rs` 保持 rustfmt 无差异、clippy 0 条。one-shot 路径没有改动，不需要重跑它的回归批。
4. F4 的过时文字可以在同一轮顺手更正，也可以留着，不影响结论。

F2、F3、F5 不需要 Act 处理。

**Next Cycle**

None

**Next Iteration**

None。当前 Iteration 尚未被接受。
