# Iteration 002 / Cycle 000: 元命令、诊断出口、卸下附加库与文档

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T7, T8, T9, T10（按这个顺序执行）
- Inherited scope: 需求 R9–R11、R13 与场景 S13–S19、S26、S27（`proposal.md`）；设计 D9–D14（`design.md`）。
- Excluded scope: 行编辑与历史；`.import`、`.dump`、`.open` 等其余元命令；one-shot 或 import 的诊断开关；SQL 层的 DETACH 语句；「出错继续」开关；改动 `src/cli/session.rs`、`src/cli/mod.rs`、`src/pipeline.rs`、`src/diagnostics.rs`、三个文档与 `tests/cli_session_test.rs` 之外的文件。

**Objective**

会话里可以用首批元命令：`.quit`、`.help`、`.mode`、`.tables`、`.schema`、`.databases`。`.timer on|off` 让后续每条语句在 stderr 输出统一诊断的阶段耗时。`.detach` 能卸下附加库并释放别名与文件锁。`README.md`、`README.zh-CN.md`、`rtsql-docs/SKILL.md` 与 `--help` 反映会话入口。one-shot 的输出逐字节不变。

**Investigation Facts**

- Starting point: 分支 `changes/ms58-cli-long-session` @ `99ca485`，等于 `master` 加上已被接受的 Iteration 000 与 001。
- 这个基点上的验证（Iteration 001 修复轮的 Act Response 与 Plan Review，2026-11-28，同一提交）：
  - `cargo test -j 2 --lib --bins -- --test-threads=1`：503 passed / 0 failed / 1 ignored。
  - `cli_session_test` 24 passed / 0 failed；`cli_test` 162 passed / 2 ignored；其余 41 个经二进制的目标分四批全部通过。
  - C2、C3 构建门退出码 0；`cli_session_test` 在 C3 下运行 0 个用例。
  - 可归因质量门的基线（`design.md` D14）：`src/cli/session.rs`、`src/pipeline.rs`、`src/diagnostics.rs`、`tests/cli_session_test.rs` 的格式差异都是 0；`src/cli/mod.rs` 自身 0 处（对它跑 `rustfmt --check` 会连带报出 `src/cli/key_cache.rs` 的 3 处既有位置）。clippy 诊断：`src/pipeline.rs` 1 条（`match expression looks like matches! macro`），`src/diagnostics.rs` 3 条（`this function has too many arguments (8/7)`、`redundant closure`、`manually reimplementing div_ceil`），其余所涉文件 0 条。
- 环境：Linux x86_64（WSL2），rustc 1.99.1，32 逻辑核、7.6 GiB 内存。构建用 `-j 2`，测试一律 `-- --test-threads=1`（M19）。cargo 会打印一行宿主告警 `/home/daivy/.cargo/config is deprecated`，与代码无关。
- Current-State Evidence:

**`src/cli/session.rs`**（行号对应 `99ca485`）

- `:219-253` `run_session`：构建会话事务与一个会话级 `StatementContext`（`:234`），调用 `session_loop`（`:241`），在它返回后统一执行 `rollback_at_exit`（`:251`）。
- `:259` `session_loop(ctx, interactive, input, sigint, sigterm, tx_session, io) -> ExitStatus`。
- 等待臂在 `:385-431`，对应 `Boundary::Blank | Boundary::Open`。交互时先写提示符（`:388-397`）。随后的 `tokio::select!`（`biased`）有三个分支：SIGTERM 回滚后返回 `Signaled(15)`；SIGINT 在交互时清空缓冲并写一个换行，否则回滚后返回 `Signaled(2)`；`input.recv()`。`Line` 的处理在 `:417-424`：去掉一个结尾 `\n`、再去掉一个结尾 `\r`，压入缓冲后补一个 `\n`；`Eof` 置 `eof_seen`；`ReadFailed` 返回 `General`。这些处理现在都直接写在分支体里。信号与输入两个 future 只借用信号源和输入通道，不借用 `ctx`、`tx_session`、`io`。
- `Boundary::Blank` 表示缓冲为空或只含空白与注释，`Boundary::Open` 表示有语句内容但没有顶层 `;`（`split_statement`，`:139`）。
- `:439` `TextFailure`；`:453` `session_failure_message`；`:485` `apply_failure_policy`（TTY 渲染后返回 `None` 表示继续，非 TTY 先 `rollback_session` 再返回状态）；`:534` `rollback_at_exit`；`:549` `execute_text(ctx, text, k, tx_session, io) -> Result<(), TextFailure>`，先 `parse_stage` 再逐条调 `execute_statement`。

**`src/cli/mod.rs`**

- `:1165` `StatementContext<'a> { db: &'a Database, kind: OutputKind, key, lock_wait, attach_session: &'a mut AttachSession }`。`kind` 在每次渲染时读取，`apply_failure_policy` 的调用点传的是 `ctx.kind`。
- `:1188` `execute_statement(ctx, stmt, tx_session, io) -> Result<bool, StatementFailure>`。普通语句臂在 `:1265` 调 `plan_stage_routed`，在 `:1269-1270` 选 `execute_stage_in_tx_routed` 或 `execute_stage_routed`。现在没有任何阶段计时。
- `:1076` `AttachSession { dbs: HashMap<String, Arc<Database>> }`，方法 `contains` 与 `register`。`session.rs` 是 `cli` 的子模块，可以直接访问字段。
- `:323` `render_error(io, output_kind, status)`。
- `:100-106` clap 的 `about` 是 `One-shot SQL execution against an RTsql database`，两个位置参数的文档注释是「数据库：裸名（集中存储）或含 `/` 的文件路径（主命令用）」与「要执行的单条 SQL 语句（主命令用）」。`rtsql --help` 退出码 0。
- `src/cli/lifecycle.rs:1034` `pub(crate) fn create_table_sql(table: &CatalogRow, columns: &[CatalogColumnRow]) -> String`，输出末尾带分号。`rtsql schema` 的枚举方式在 `:404-412`：`catalog.scan_tables()`，过滤 `kind == CatalogKind::Table`，`scan_columns(&table.table_name)` 后按 `column_index` 排序。类型来自 `crate::storage::catalog::{CatalogColumnRow, CatalogKind, CatalogRow}`。

**`src/pipeline.rs`**

- `:116-131` `execute_with_params`：采集打开时 `with_statement_stages(execute_inner(...))`。
- `:1455-1486` `execute_inner`：`:1463` `enter_statement(sql)` 开根作用域；`:1471-1483` 按成败 `end_ok` 或 `end_err`，用 `render_with_session_detail` 渲染，非空时 `eprintln!`。这是统一诊断在库入口的 stderr 出口。
- `:389` `pub(crate) fn bump_schema_version(database: &Database)`：清计划缓存与会话统计，并递增版本戳。

**`src/diagnostics.rs`**

- `:28-99` `Detail`、`Collect { events, stats, trace }`、`DiagnosticsConfig { detail, modules, collect, event_limit, summary_limit }` 及其 `Default`。`:314` `pub fn render(summary, detail)`。
- `:480` `render_with_session_detail`；`:503` `enter_statement`；`:853` `with_statement_stages`；`:862` `stage_instant`；`:868` `record_stage`；`:879` `open_stage`；`:886` `close_stage`。除 `render` 外都是 `pub(crate)`，没有绑定时后四个是空操作。
- `:990-1064` `StatementScope { session, inner: Option<ScopeInner>, stages }`：`end_ok`（`:1002`）与 `end_err`（`:1007`）都走私有的 `finish`（`:1012`，取走 `inner` 后记录）；`Drop`（`:1056`）在 `inner` 还在时按 Dropped 记录。目前没有「不形成摘要」的方法。

**`src/database.rs`**：`path()`（`:389`，内存库返回 `":memory:"`）、`set_diagnostics(config)`（`:979`）、`diagnostics_session()`（`:989`，`pub(crate)`）、`diagnostics_collecting()`（`:995`，`pub(crate)`）。每个 `Database` 经 `table_manager.catalog()` 取到自己的 catalog。

**`src/storage/catalog.rs`**：`CatalogKind { Table, View }`（`:87`）、`scan_tables()`（`:319`）、`scan_columns(table_name)`（`:329`）。

**输出形状**（2026-11-28 在 `99ca485` 对应的二进制上运行得到）

- `rtsql schema app` 对 `CREATE TABLE t (id INT PRIMARY KEY, name TEXT)` 输出 `CREATE TABLE "t" ("id" INTEGER PRIMARY KEY, "name" TEXT);`。
- `--format csv` 下查询不存在的表：stderr 为 `statement 1 of 1 failed: Table 'nosuch' not found: table not found: nosuch; statement: SELECT id FROM nosuch [SQLSTATE 42P01]`，exit 3。
- `--format json` 下同一个错误：`{"error":"statement 1 of 1 failed: Table 'nosuch' not found: table not found: nosuch; statement: SELECT id FROM nosuch","sqlstate":"42P01"}`。
- CSV 的行集是两行：列名一行，每个值一行。

**测试夹具**（`tests/cli_session_test.rs`，文件门 `#![cfg(feature = "cli")]`）

- `fixture()`（`:178`）：带 `db/` 子目录的 TempDir，子进程的 `RTSQL_HOME` 指向它。`seed_int_table(dir, db, table, values)`（`:163`）：建库、建表 `(id INT PRIMARY KEY)`、插入主键行。
- `run_cli`、`run_cli_stdin(dir, args, &str)`、`run_cli_stdin_bytes`、`spawn_cli_stdin`、`spawn_line_reader`、`recv_line(receiver, deadline)`、`wait_exit(child, deadline)`。
- 关闭失败的注入先例是 `src/cli/mod.rs` 的单元测试 `attached_close_failure_preserves_primary_status`：把附加库的 `.checkpoint` 路径换成目录，并让该库有待落盘的工作。

**文档里要改的位置**

- `README.md` 与 `README.zh-CN.md`：`:173`（命令表里 `rtsql <db> <sql>` 一行）、`:194`（只读会话不受限的语句列表里有 `DETACH`）、`:205` 起的跨库会话一节、`:372`（「没有交互式 REPL」）。
- `rtsql-docs/SKILL.md`：`:14`（「RTsql is a one-shot CLI … It has no interactive REPL」）与 `:247`（「There is no `DETACH`」）。

- Code and Critical Path:

会话主循环的等待臂是元命令唯一的入口：一行以 `.` 开头且缓冲为空时，整行是元命令。元命令要用到会话上下文、会话事务和输出汇，所以先把等待臂的分支体改成只产出枚举值，再在 `select!` 之后分派。诊断出口的改动在库入口那条路径之外另开一条会话路径的绑定，渲染与 stderr 写入复用 `execute_inner` 现有的那一份。

**Implementation Guidance**

- 任务顺序 T7 → T8 → T9 → T10，每个任务先写先行测试并观察 RED，再实现。
- 等待臂重排后行为必须与现在一致：信号分支的处理、`Line` 的换行归一、`Eof` 与 `ReadFailed` 的返回值都不变。既有的 24 个集成用例和单元测试是这一点的守护。
- 元命令涉及的全部退出路径，逐条列出，不要留没有回滚的返回：
  - `.quit`：循环立即返回 `Success`。未提交事务由 `run_session` 的统一收口回滚并提示。
  - 元命令失败，TTY：`render_error(io, ctx.kind, &status)` 后继续，事务保持打开。
  - 元命令失败，非 TTY：先 `rollback_session(ctx.db, tx_session, io)`，再返回该状态。渲染由 `run()` 做一次。
  - 元命令的 stdout 写入失败：按元命令失败处理，状态是 `General`。
- 统一诊断的 stderr 出口只有 `pipeline.rs` 里现有的那一处。T8 把它提为私有函数供两处调用，不新增第二个出口，也不在 `cli` 里直接写诊断。
- `with_statement_summary` 的闭包会可变借用 `ctx`、`tx_session`、`io`。传给它的 `&Database` 要先从 `ctx.db` 复制出来，不要在闭包存活期间再借用 `ctx`。
- one-shot 的输出必须逐字节不变。T8 对 `execute_inner` 的改动只是把渲染那几行提为函数调用。

**Task Definitions**

### T7: 元命令

- Requirement/Scenario: R9 / S13、S14、S15、S26
- Depends on: None（Iteration 001 已完成）
- Targets: `src/cli/session.rs` 的等待臂与新增的元命令分派；`tests/cli_session_test.rs`
- Current behavior: 以 `.` 开头的行被当作 SQL 文本，解析失败。会话只能以 EOF、信号或出错结束。
- Required behavior:
  - 等待臂的三个分支体只产出枚举值，处理放到 `select!` 之后。
  - 到达一行时，若这一轮的 `boundary` 是 `Boundary::Blank`，且该行去掉前导空白后以 `.` 开头，整行是元命令，不进缓冲。其余情况照旧压入缓冲。元命令不与信号竞争。
  - 分派：整行去首尾空白得到 `trimmed`；命令名是第一个空白之前的部分，参数是其余部分按空白切分。
  - 命令与输出：

| 命令 | 合法形态 | 行为 |
|---|---|---|
| `.quit` | 无参数 | 循环立即返回 `Success`，缓冲里剩余的输入不执行 |
| `.help` | 无参数 | stdout 写下面 8 行 |
| `.mode NAME` | NAME 是 `table`、`json`、`csv`、`tsv` 之一 | 把 `ctx.kind` 改成对应格式，不输出确认 |
| `.tables` | 无参数 | 主库的用户表按 catalog 顺序每行一个；然后按别名字典序，每个附加库的用户表写作 `别名.表名`。视图不列 |
| `.schema [NAME]` | 0 或 1 个参数 | 不带参数输出主库与各附加库（按别名字典序）全部用户表的 DDL，每表一行。带参数只输出该表：`别名.表名` 取附加库里的表，否则取主库的表 |
| `.databases` | 无参数 | 第一行 `main <主库路径>`；然后按别名字典序，每行 `<别名> <路径>` |

  - `.help` 的 8 行：

```text
.detach NAME       Detach an attached database
.databases         List the main and attached databases
.help              Show this help
.mode NAME         Set the output format: table, json, csv or tsv
.quit              Leave the session
.schema [NAME]     Show CREATE TABLE statements, for one table if NAME is given
.tables            List tables of the main and attached databases
.timer on|off      Print stage timing of each statement on stderr
```

  - DDL 用 `lifecycle::create_table_sql`，与 `rtsql schema` 的输出逐字相同，末尾带分号。
  - 失败的状态都是 `ExitStatus::General`，文案如下。用法错误（未知命令、参数个数或取值不对）统一为 `unknown command or invalid arguments: '{trimmed}'; enter .help for help`。`.schema NAME` 的表或别名不存在为 `no such table: {NAME}`。catalog 扫描失败为 `failed to scan catalog: {e}`。
  - 失败策略按 Implementation Guidance 列出的四条退出路径。
- Preserve: 语句执行、信号、失败策略与结束回滚的行为不变；one-shot 不受影响；`.mode` 之后的语句失败也按新的格式渲染（`apply_failure_policy` 读的是 `ctx.kind`）。
- Forbidden: `.timer` 与 `.detach`（分别属于 T8、T9；`.help` 里可以先列出它们）；行编辑；改动 `src/cli/` 之外的产品文件。
- First test: `tests/cli_session_test.rs::mode_csv_renders_rows_and_text_errors`。`t` 有主键 7 一行。送入 `.mode csv\nSELECT id FROM t;\nSELECT id FROM nosuch;\n` → stdout 是 `id\n7\n`；stderr 恰好一行 `statement 2 failed: Table 'nosuch' not found: table not found: nosuch; statement: SELECT id FROM nosuch [SQLSTATE 42P01]`；exit 3。命令 `cargo test -j 2 --test cli_session_test mode_csv_renders_rows_and_text_errors -- --test-threads=1`。预期 RED：stdout 为空，stderr 是 `Parse error`。
- GREEN condition: 上面的用例，加上：
  - `mode_json_renders_error_object`：命令行带 `--format csv`，送入 `.mode json\nSELECT id FROM nosuch;\n` → stderr 恰好一行 `{"error":"statement 1 failed: Table 'nosuch' not found: table not found: nosuch; statement: SELECT id FROM nosuch","sqlstate":"42P01"}`，exit 3。
  - `mode_with_unknown_name_is_invalid_arguments`：`.mode xml` → exit 1，stderr 含 `unknown command or invalid arguments: '.mode xml'`。
  - `unknown_meta_command_errors`：`.foo` → exit 1，stderr 含 `unknown command or invalid arguments: '.foo'; enter .help for help`。
  - `help_lists_commands`：`.help` → stdout 恰好是上面 8 行，exit 0。
  - `quit_stops_before_next_statement`：`SELECT id FROM t;\n.quit\nSELECT id FROM t;\n` → stdout 只有一行结果，exit 0。
  - `quit_rolls_back_open_transaction`：`BEGIN;\nINSERT INTO t VALUES (8);\n.quit\n` → exit 0，stderr 含 `uncommitted transaction was rolled back at exit`，重开后没有 8。
  - `tables_list_main_and_attached`：`app` 有表 `t`，`other` 有表 `u`。送入 `ATTACH 'other' AS o;\n.tables\n` → stdout 依次是 `{"affected_rows":0}`、`t`、`o.u`。
  - `schema_prints_ddl_for_main_attached_and_one_table`：同样的两个库。`.schema` 输出 `CREATE TABLE "t" ("id" INTEGER PRIMARY KEY);` 与 `CREATE TABLE "u" ("id" INTEGER PRIMARY KEY);`；`.schema o.u` 只输出后一行；`.schema t` 只输出前一行。
  - `schema_unknown_table_errors`：`.schema nosuch` → exit 1，stderr 含 `no such table: nosuch`。
  - `databases_lists_main_and_attached`：`ATTACH 'other' AS o;\n.databases\n` → stdout 依次是 `{"affected_rows":0}`、`main <RTSQL_HOME>/db/app.db`、`o <RTSQL_HOME>/db/other.db`。
  - 单元测试 `interactive_continues_after_meta_failure`（`src/cli/session.rs`）：交互模式下 `.mode xml` 之后，stderr 恰有一条错误，下一条语句照常执行并返回 `Success`。
- Verification: `cargo test -j 2 --lib -- --test-threads=1`；`cargo test -j 2 --test cli_session_test -- --test-threads=1`。
- Stop when: 等待臂重排后任何既有用例的行为改变；某条退出路径无法在不变更文案的前提下接入统一回滚。

### T8: 诊断元命令 `.timer`

- Requirement/Scenario: R10 / S16
- Depends on: T7
- Targets: `src/pipeline.rs`（`with_statement_summary` 与渲染私有函数）、`src/diagnostics.rs`（`StatementScope::discard`、`StageTimer`）、`src/cli/mod.rs::execute_statement` 的阶段计时、`src/cli/session.rs` 的 `.timer` 与 `execute_text` 的包装；`tests/cli_session_test.rs`
- Current behavior: 会话路径没有语句作用域，没有任何阶段耗时输出。
- Required behavior:
  - `pipeline.rs`：把 `execute_inner` 里「渲染摘要、非空写一次 stderr」的几行提为私有函数。新增 `pub(crate) async fn with_statement_summary<F, E>(database: &Database, sql: &str, run: F) -> Result<bool, E>`，`F: Future<Output = Result<bool, E>>`。采集关闭时直接返回 `run` 的结果。采集打开时 `with_statement_stages` 绑定并先 `enter_statement`；`run` 返回 `Ok(true)` 或 `Err` 时按成败形成摘要并调用渲染私有函数，返回 `Ok(false)` 时丢弃摘要。
  - `diagnostics.rs`：`StatementScope` 新增 `pub(crate) fn discard(self)`，取走内部状态，析构时不记录摘要。新增 `pub(crate) struct StageTimer`，`start(module, name)` 开阶段并取起点，`finish(self, name)` 闭阶段；没有绑定时两者都是空操作。库路径不改用它。
  - `execute_statement` 的普通语句臂：`plan_stage_routed` 与两个 execute 入口外面各用一个 `StageTimer`（`Module::Pipeline` 的 `plan` 与 `execute`）。
  - `execute_text` 整体包进 `with_statement_summary`：闭包里用 `StageTimer` 包住 `parse_stage`（`Module::Pipeline` 的 `parse`），把各语句「是否经过语句管道」的或运算作为闭包结果。
  - `.timer on`：`ctx.db.set_diagnostics(DiagnosticsConfig { collect: Collect { stats: true, ..Default::default() }, ..Default::default() })`。`.timer off`：`ctx.db.set_diagnostics(DiagnosticsConfig::default())`。只配置主库。`.timer` 的参数不是 `on` 或 `off` 时按 T7 的用法错误处理。
  - 输出是 `render_with_session_detail` 的现有文本，写 stderr。ATTACH、事务语句与元命令不产生输出。
- Preserve: one-shot 没有进入 `with_statement_summary`，也没有配置诊断的入口，输出不变；统一诊断在库入口的摘要与渲染不变；`execute_with_params` 的绑定点不变。
- Forbidden: 在 `cli` 里直接写诊断输出；给 one-shot 或 import 增加诊断开关；改动 `src/diagnostics.rs` 的公开 API（只加 `pub(crate)` 项）。
- First test: `tests/cli_session_test.rs::timer_prints_stage_timing`。`t` 有主键 7 一行。送入 `.timer on\nSELECT id FROM t;\n` → stdout 恰好是 `{"columns":["id"],"rows":[[7]]}\n`；stderr 的第一行以 `diagnostics sql=` 开头，并含 `stage parse`、`stage plan`、`stage execute`；exit 0。命令 `cargo test -j 2 --test cli_session_test timer_prints_stage_timing -- --test-threads=1`。预期 RED：`.timer on` 被当作 SQL，stderr 是 `Parse error`，没有 `diagnostics `。
- GREEN condition: 上面的用例，加上：
  - `timer_off_restores_silence`：`.timer on\nSELECT id FROM t;\n.timer off\nSELECT id FROM t;\n` → stderr 里 `diagnostics sql=` 恰好出现一次。
  - `timer_skips_attach_and_transaction_statements`：`BEGIN;\n.timer on\nSELECT id FROM t;\nCOMMIT;\n` → stderr 里 `diagnostics sql=` 恰好出现一次。
  - `timer_reports_parse_failure`：`.timer on\nSELEC 1;\n` → exit 3；stderr 含一行 `diagnostics sql=` 与 `Parse error`。
  - `timer_with_invalid_argument_errors`：`.timer maybe` → exit 1，stderr 含 `unknown command or invalid arguments: '.timer maybe'`。
- Verification: `cargo test -j 2 --lib -- --test-threads=1`；`cargo test -j 2 --test cli_session_test --test diagnostics_statement_test --test diagnostics_wait_test --test diagnostics_facade_test --test diagnostics_comparison_test -- --test-threads=1`。
- Stop when: 库入口的任何诊断用例显示阶段集合或渲染发生变化。

### T9: 卸下附加库 `.detach`

- Requirement/Scenario: R11 / S17、S18、S19
- Depends on: T7
- Targets: `src/cli/session.rs` 的 `.detach`；`tests/cli_session_test.rs`
- Current behavior: 附加库只能在会话结束时关闭。
- Required behavior:
  - `.detach NAME` 恰好一个参数，别名按小写匹配。
  - 会话事务开着时拒绝：`cannot detach '{alias}' while a transaction is in progress; commit or roll back first`。不做别的，事务与注册都不动。
  - 别名未注册：`attach alias '{alias}' is not registered in this session`。
  - 否则从 `AttachSession` 取出该实例并 `close()`。成功时注册、句柄和文件锁随之释放，然后对主库调 `pipeline::bump_schema_version`。失败时把实例放回注册表，报 `close failed: attached database '{alias}': {e}`。
  - 失败走 T7 的元命令失败策略。
- Preserve: `.detach` 之后同一别名可以再次 `ATTACH`；会话结束时 `finish` 对仍然注册的附加库照常关闭。
- Forbidden: SQL 层的 DETACH；改动 `AttachSession` 以外的库代码。
- First test: `tests/cli_session_test.rs::detach_releases_alias_and_lock`。`app` 有表 `t`，`other` 有表 `u`（主键 9）。用保持打开的管道驱动会话，用 `.databases` 的输出做同步点：
  1. 送入 `ATTACH 'other' AS o;\n.databases\n`，读到 `o` 开头的那一行之后，从测试进程跑 `rtsql --busy-timeout 0 other "SELECT 1"` → exit 4。
  2. 送入 `.detach o\n.databases\n`，读到 `main` 那一行之后，再跑同一条命令 → exit 0。
  3. 送入 `ATTACH 'other' AS o;\nSELECT count(*) FROM o.u;\n` 并关闭 stdin → 输出含 `"rows":[[1]]`，exit 0。

  命令 `cargo test -j 2 --test cli_session_test detach_releases_alias_and_lock -- --test-threads=1`。预期 RED：第 1 步之后没有 `.detach`，第 2 步读不到只有 `main` 的输出，取行超时。
- GREEN condition: 上面的用例，加上：
  - `detach_alias_is_case_insensitive`：`ATTACH 'other' AS o;\n.detach O\n.databases\n` → stdout 只有 `main` 那一行数据库清单。
  - `detach_in_transaction_rejected`：`ATTACH 'other' AS o;\nBEGIN;\n.detach o\n` → exit 1，stderr 含 `cannot detach 'o' while a transaction is in progress`。
  - `detach_unknown_alias_rejected`：`.detach nosuch` → exit 1，stderr 含 `attach alias 'nosuch' is not registered in this session`。
  - `detach_close_failure_is_reported`：会话开始前把 `db/other.checkpoint` 换成目录。送入 `ATTACH 'other' AS o;\nINSERT INTO o.u VALUES (8);\n.detach o\n` → exit 1，stderr 含 `close failed: attached database 'o'`。把目录删掉后重开 `other`，读得到 8。
  - 单元测试（`src/cli/session.rs`）：`interactive_detach_in_transaction_keeps_alias_and_transaction`（交互模式下 `ATTACH`、`BEGIN;`、`.detach o` 之后 stderr 恰有一条错误，随后的 `SELECT count(*) FROM o.u;` 读得到行，`COMMIT;` 不报错，再 `.detach o` 成功）；`detach_close_failure_keeps_alias`（关闭失败后 `SELECT count(*) FROM o.u;` 仍读得到行）。
- Verification: `cargo test -j 2 --lib -- --test-threads=1`；`cargo test -j 2 --test cli_session_test -- --test-threads=1`。
- Stop when: `.detach` 之后同一别名再次 `ATTACH` 报锁冲突；关闭失败后附加库的数据在重开时丢失。

### T10: 文档与 `--help`

- Requirement/Scenario: R13 / S27
- Depends on: T7、T8、T9
- Targets: `README.md`、`README.zh-CN.md`、`rtsql-docs/SKILL.md`、`src/cli/mod.rs` 的 clap 文案；`tests/cli_session_test.rs`
- Current behavior: 文档写「没有交互式 REPL」「没有 DETACH」，并把 `DETACH` 列为只读会话下不受限的 SQL 语句。`--help` 的 `about` 与位置参数说明只描述 one-shot。
- Required behavior:
  - 两份 README 的命令表加一行 `rtsql <db>`：进入会话，从标准输入读语句。各加一小节，`README.md` 的标题是 `### Interactive session`，`README.zh-CN.md` 的标题是 `### 交互会话`，说明：语句以 `;` 结尾、可以跨行；stdin 不是终端时逐条执行、遇错即停、退出码与 one-shot 相同；终端里 Ctrl-C 中断当前语句或清空当前输入，EOF 或 `.quit` 退出，未提交的事务在退出时回滚；列出八个元命令；没有行编辑与历史。两份 README 的跨库会话一节补充 `.databases` 与 `.detach`。
  - `README.md:372` 与 `README.zh-CN.md:372` 去掉「没有交互式 REPL」，保留其余限制。`:194` 的语句列表去掉 `DETACH`，它不是 SQL 语句。
  - `rtsql-docs/SKILL.md:14` 不再写「只有 one-shot、没有交互式 REPL」；`:247` 不再写「没有 DETACH」，改为说明会话内的 `.detach`。该文件里补一段给 agent 的会话用法：`rtsql <db> < script.sql` 与管道的语义、遇错即停、退出码。
  - clap 文案：`about` 改为同时覆盖两种形态；`[DB]` 的说明加「不带 SQL 时进入会话」；`[SQL]` 的说明加「省略时从标准输入读语句」。
- Preserve: 文档其余内容不动；子命令的说明不动。
- Forbidden: 文档里出现尚未实现的行为（行编辑、历史、`.import`、`.dump`、`.open`）。
- First test: 通用工具单步管道。`grep -c 'interactive REPL' README.md README.zh-CN.md rtsql-docs/SKILL.md` 现在对 `README.md` 与 `rtsql-docs/SKILL.md` 各输出 1（中文版写的是「交互式 REPL」，所以是 0），目标是三个文件都输出 0。
- GREEN condition: 上面的检查输出 0，加上：
  - `grep -c '交互式 REPL' README.zh-CN.md` 输出 0。
  - `grep -c 'There is no .DETACH.' rtsql-docs/SKILL.md` 输出 0。
  - `grep -c 'DETACH' README.md README.zh-CN.md rtsql-docs/SKILL.md` 三个文件都输出 0。
  - `grep -c -E '^### (Interactive session|交互会话)$' README.md README.zh-CN.md` 两个文件各输出 1。
  - `tests/cli_session_test.rs::help_mentions_the_session`：`rtsql --help` → exit 0，stdout 含 `进入会话`。断言用这四个字而不是整句，因为 clap 会按终端宽度折行，句中的空格可能被换成换行。
- Verification: 上面的检查；`cargo test -j 2 --test cli_session_test -- --test-threads=1`。
- Stop when: 需要在文档里描述一个与本 Cycle 实现不一致的行为。

**Invariants**

- one-shot 主命令与全部子命令的输出、退出码、文案逐字节不变。
- lib 的公开 API 不变，只增加 `pub(crate)` 项。
- M22：统一诊断的 stderr 出口只有 `pipeline.rs` 现有的那一处。命令行自身的输出都经 `CliStreams`。
- M21：`cli` 仍是入口层叶子，会话状态归入口层。
- 统一诊断在库入口的摘要与渲染不变。
- 不引入身份证明机制或判定层。

**Acceptance**

1. S13、S14、S15、S26：元命令的输出、`.mode` 对结果与错误渲染的影响、未知命令的文案、`.quit` 的收尾。映射 R9、T7。
2. S16：`.timer` 输出阶段耗时、关闭后静默、ATTACH 与事务语句不输出。映射 R10、T8。
3. S17：卸下后别名可复用，另一进程在会话存活时能打开该文件。映射 R11、T9。
4. S18、S19：事务进行中与别名不存在时拒绝；关闭失败时报错且别名保持注册。映射 R11、T9。
5. S27：三份文档与 `--help` 反映会话，不再含过时的表述。映射 R13、T10。
6. one-shot 的输出逐字节不变。

**Verification**

全部命令串行执行，同一条命令带 `-- --test-threads=1`。逐任务的命令在各 Task Definition 里。Iteration 收尾：

| 目的 | 命令 | 通过条件 |
|---|---|---|
| 库单元测试 | `cargo test -j 2 --lib --bins -- --test-threads=1` | 退出码 0，failed 0 |
| 经二进制的全部测试目标 | 执行时用 `grep -l 'CARGO_BIN_EXE_rtsql' tests/*.rs \| sort` 枚举，按 M19 每批不超过 11 个目标 | 每批退出码 0，failed 0 |
| 库入口的诊断与签名受影响的目标 | `cargo test -j 2 --test diagnostics_facade_test --test diagnostics_comparison_test --test diagnostics_wait_test --test cross_db_dml_test --test insert_select_test --test nested_loop_join_test --test outer_join_test --test pushdown_test --test keyless_eq_routing_test --test table_statistics_test --test ms53_allocator_measure -- --test-threads=1` | 退出码 0，各目标 failed 0 |
| 关闭组合 C2 | `cargo check -j 2 --offline --locked --no-default-features --features cli,network --lib --bins` | 退出码 0 |
| 关闭组合 C3 | `cargo check -j 2 --offline --locked --no-default-features --features network,crypto --lib` | 退出码 0 |
| 会话测试文件的门 | `cargo test -j 2 --offline --locked --no-default-features --features network,crypto --test cli_session_test -- --test-threads=1` | 退出码 0，运行 0 个用例 |
| 类型检查 | `cargo clippy -j 2 --offline --locked --all-targets --message-format=short` | 退出码 0 |
| clippy 不新增 | 上一条命令的输出接 `grep -E '^(src\|tests\|benches)/'` | `src/pipeline.rs` 仍为 1 条、`src/diagnostics.rs` 仍为 3 条，诊断文本与基线相同；`src/cli/*` 与 `tests/cli_session_test.rs` 0 条 |
| 格式不新增 | `rustfmt --check --edition 2021 src/cli/session.rs src/pipeline.rs src/diagnostics.rs tests/cli_session_test.rs`，以及 `rustfmt --check --edition 2021 src/cli/mod.rs` | 前一条无输出；后一条至多 3 处，且都在 `src/cli/key_cache.rs` |
| 文档 | T10 列出的 `grep` 检查 | 输出满足 T10 的 GREEN condition |

**Gate 2 Readiness**

PASS（2026-11-28）。审查项全部通过，没有 BLOCKED 或 SKIPPED。用户已于 2026-11-28 批准本 Cycle 的计划。

**Risks and Notes**

- `.detach` 关闭失败的注入要求附加库有待落盘的工作，否则零工作守卫会让 `close()` 整体跳过，不产生失败。用例里先在会话内对附加库插入一行。
- `.detach` 关闭失败后，会话结束的 `finish` 会对同一个库再次 `close()` 并再报一次失败，stderr 里会出现两条点名同一别名的信息。这是现有收尾语义的结果。
- 元命令在 TTY 下的行为只有单元级验证，与 Iteration 001 的 A14 一致。
- `.timer` 的输出写在 stderr，进程内的单元测试读不回，相关断言全部走真实入口。
- 留给 Act 的非实质选择：元命令分派函数的签名与拆分方式、`WaitEvent` 的命名与变体、各命令实现的辅助函数、文档措辞。
- 本 Cycle 展开时更正了 `design.md` D10 的一处事实：`.schema` 的 DDL 末尾带分号。

## Act Response

- Status: reported

### 实际改动

T7 → T8 → T9 → T10 按序完成，每任务先行测试观察 RED 后实现 GREEN。

**T7 元命令（R9 / S13、S14、S15、S26）**——`src/cli/session.rs`：

- 新增 `WaitEvent`（Term/Int/Line/Eof/ReadFailed）：等待臂 `select!` 的三个分支体只产出枚举值，缓冲、回滚与输出移到 `select!` 之后处理；换行归一、Eof、ReadFailed 的语义逐条保持。
- 新增 `MetaOutcome`（Quit/Continue/Failed）与 `run_meta_command`：一行去掉前导空白以 `.` 开头且该轮 `boundary` 为 `Blank` 时整行分派，不进缓冲、不计数、不与信号竞争。实现 `.quit`、`.help`（`HELP_LINES` 8 行）、`.mode`（table/json/csv/tsv 写 `ctx.kind`）、`.tables`、`.schema [NAME]`、`.databases`（辅助函数 `meta_list_tables`/`meta_schema`/`meta_list_databases`/`scan_user_table_rows`/`table_ddl_for_row`/`table_ddl_by_name`/`emit_user_tables`/`emit_user_table_ddl`/`sorted_attach_aliases`/`emit_meta_line`/`meta_usage_error`）。DDL 复用 `lifecycle::create_table_sql`，与 `rtsql schema` 输出逐字相同。
- 失败策略四条退出路径：TTY `render_error(io, ctx.kind, &status)` 后继续；非 TTY 先 `rollback_session` 再返回状态（渲染由 `run()` 做一次）；stdout 写入失败按 `General`；`.quit` 立即返回 `Success`，未提交事务由 `run_session` 统一收口回滚。
- `run_session` 返回值改为 `(ExitStatus, OutputKind)`（见偏差 2），单元测试调用点同步调整。

**`src/cli/mod.rs`**：

- `run()` 新增 `session_kind: Option<OutputKind>` 采集：渲染返回状态用会话结束时的当前格式（S13），one-shot 与子命令维持 `kind(args.format)`；`execute_command` / `execute_main_command` / `execute_session_command` 以 `&mut Option<OutputKind>` 穿线，私有签名变化，`run()` 公开签名不变。
- `execute_statement` 普通语句臂在 plan 与 execute 两段各包一个 `StageTimer`（T8 一并落地）。
- clap 文案：`about` 改为 `One-shot SQL execution or an interactive session against an RTsql database`；`[DB]` 说明加「不带 SQL 时进入会话」，`[SQL]` 说明加「省略时从标准输入读语句」。

**T8 `.timer`（R10 / S16）**——`src/pipeline.rs`：`execute_inner` 的「渲染摘要、非空写一次 stderr」提为私有 `render_statement_summary`，与新增 `pub(crate) async fn with_statement_summary`（`#[cfg(feature = "cli")]`）共用同一 stderr 出口；采集关闭时直通，打开时 `with_statement_stages` 绑定并 `enter_statement`，`Ok(false)` 丢弃、`Ok(true)`/`Err` 按成败形成摘要渲染。`execute_inner` 行为逐字节不变。——`src/diagnostics.rs`：`StatementScope::discard`（`#[cfg(feature = "cli")]`）与 `StageTimer`（`start` 开 open 阶段并取起点，`finish` 同测量闭同名阶段；无绑定时空操作）。——`src/cli/session.rs`：`execute_text` 整体包进 `with_statement_summary`（`&Database` 先从 `ctx.db` 复制出来），parse 阶段用 `StageTimer`，各语句「是否经过语句管道」或运算为闭包结果；`.timer on|off` 只配置主库（`Collect { stats: true }` / `DiagnosticsConfig::default()`），非 on/off 按用法错误。

**T9 `.detach`（R11 / S17、S18、S19）**——`src/cli/session.rs`：`run_meta_command` 增加 `tx_session` 参数与 `.detach` 臂。别名小写匹配；显式事务进行中拒绝（事务与注册都不动）；未注册拒绝；成功取出实例 `close()` 后对主库调 `pipeline::bump_schema_version`，失败把实例放回注册表并报 `close failed: attached database '<别名>': {e}`。

**T10 文档与 `--help`（R13 / S27）**——`README.md` / `README.zh-CN.md`：命令表各加 `rtsql <db>` 一行；新增 `### Interactive session` / `### 交互会话`（语句以 `;` 结尾可跨行、非 TTY 逐条执行遇错即停退出码同 one-shot、终端 Ctrl-C/EOF/`.quit` 与退出回滚、八个元命令表、无行编辑与历史）；跨库会话一节各补 `.databases` 与 `.detach` 条目；已知限制去掉「没有交互式 REPL」保留其余；只读不受限语句列表去掉 `DETACH`。——`rtsql-docs/SKILL.md`：导语不再写 one-shot-only 与无 REPL；跨库段落改为说明 one-shot 内附加库保持注册、会话内 `.databases`/`.detach`；新增 `### Session and piped input`（`rtsql <db> < script.sql` 与管道语义、遇错即停、退出码）。——`tests/cli_session_test.rs` 新增 `help_mentions_the_session`。

测试：`tests/cli_session_test.rs` +22 个集成用例（T7 11、T8 5、T9 5、T10 1）；`src/cli/session.rs` 测试模块 +4 个单元用例（`interactive_continues_after_meta_failure`、`interactive_detach_in_transaction_keeps_alias_and_transaction`、`detach_close_failure_keeps_alias`、既有用例签名适配）。

### 与计划的偏差

1. **T7 首测 GREEN 串缺少 design D6 规定的前序语句后缀**。Plan Context 的 `mode_csv_renders_rows_and_text_errors` 预期 stderr 为 `statement 2 failed: … [SQLSTATE 42P01]`（无后缀），但 design D6（A3）与 Iteration 001 既有行为（S8 用例、`session_failure_message`）规定非 TTY 且 k>1 时追加 `; previous statement(s) were committed`。按 Preserve（失败策略行为不变）与 design D6 保留后缀，测试期望补全为完整文案；同组 `mode_json_renders_error_object` 为 k=1，本就无后缀，与 Plan 一致。归因：Plan 笔误（GREEN 串转录遗漏），不阻塞。
2. **新增 `.mode` 变更后的渲染 kind 传导机制**。S13 与两条 GREEN 用例的精确 stderr 要求 `run()` 的终态渲染使用 `.mode` 变更后的格式，但现行 `run()` 用 `kind(args.format)`，Plan 未写明传导机制。实现为：`run_session` 返回 `(ExitStatus, OutputKind)`，经 `execute_session_command` → `execute_main_command` → `execute_command` 以 `&mut Option<OutputKind>` 交给 `run()`；one-shot 与子命令不写它，渲染维持原格式。全部为 mod.rs 私有签名，lib 公开 API 不变，one-shot 输出逐字节不变。非 TTY 退出即失败时刻，终态 kind 即失败时刻 kind；交互模式返回 Success/Signaled（无消息，渲染空操作），不受影响。归因：Plan 实现机制缺项，按可直接定位路径处理。
3. **T8 首测 RED 形态与 Plan 预测不同**。Plan 预测 RED 为 `.timer on` 被当作 SQL 报 `Parse error`——该预测针对 `99ca485` 基线；T8 在 T7 完成后执行，`.timer on` 已按元命令分派为用法错误（exit 1、无 `diagnostics ` 输出）。RED 的实质（无诊断输出、用例失败）成立。
4. **T9 关闭失败注入时机**。Plan 写「会话开始前把 `db/other.checkpoint` 换成目录」，实测开库路径即写位点文件，目录先于 ATTACH 存在会使 ATTACH 以 `WAL IO error: Is a directory` 失败（exit 3）。注入改为 ATTACH 同步点之后、`.detach` 之前：集成用例经保持打开的管道在 `INSERT` 输出同步后注入；单元用例拆成两次 `run_session`（`AttachSession` 跨调用复用，第一次 ATTACH+插入后 EOF 结束，注入后第二次会话执行 `.detach`）。与先例 `attached_close_failure_preserves_primary_status` 的「打开后注入」一致。
5. **C3 构建组合下新增 4 条 dead_code 警告**：`with_statement_summary`、`StageTimer`、`discard` 只被 cli 使用，no-cli 构建（C3）报 never used。按「不新增警告」处理，四项加 `#[cfg(feature = "cli")]`（新项本就只属会话路径，默认与全量构建不变）。
6. `with_statement_summary` 的 `match scope { Some…, None => {} }` 触发 clippy `single_match`，改为等价 `if let`；rustfmt 对新代码的 5 处排版归一。均非行为变化。

### 自检

- Gate 3（逐任务）：等待臂重排后全部既有用例行为不变（24 个 Iteration 001 集成用例 + 506 lib 用例通过）；信号处理、换行归一、Eof/ReadFailed 返回值逐条比对未变。元命令退出路径四条逐一核对，无未回滚的返回。`.detach` 后 `finish` 对仍注册的附加库照常关闭（关闭失败时会话收尾再报一次，与 Risks and Notes 预测一致，stderr 断言用 contains）。one-shot 诊断面（`diagnostics_statement/wait/facade/comparison` 四目标）确认库入口阶段集合与渲染未变。
- Gate 4（逐任务）：Task Definition 的 Verification 全部按最终代码真实运行通过（见验证节）。
- 自检发现并修复：偏差 1–6。遗留 Minor：无。

### 验证

以下全部在最终代码状态真实运行（2026-11-28，worktree `ms58-cli-long-session`）；构建一律 `-j 2`，测试一律 `--test-threads=1`。基线沿用：Plan Context Investigation Facts 记录的 `99ca485` 验证结论（503 lib、24 cli_session、162 cli_test、C2/C3、clippy 与 rustfmt 归因基线）在覆盖未变化处直接引用，实际数值由下述运行刷新。

- `cargo test -j 2 --lib --bins -- --test-threads=1`：lib 506 passed / 0 failed / 1 ignored（含 3 个新单元用例），bins 0 用例，退出码 0。→ Acceptance 1–5 的进程内部分。
- 经二进制全部 48 个目标分 5 批（11/11/11/11/4，枚举 `grep -l 'CARGO_BIN_EXE_rtsql' tests/*.rs | sort`），全部退出码 0、各目标 failed 0。其中 `cli_session_test` 46 passed（22 新 + 24 既有）、`cli_test` 162 passed / 2 ignored（one-shot 输出逐字节不变的守护，Acceptance 6）、`diagnostics_statement_test` 14 / `attach_session_test` 18 / `e2e_test` 27 等照常。
- `cargo test -j 2 --test diagnostics_facade_test … --test ms53_allocator_measure`（验证表第 3 行 11 个目标）：11 个目标全部 `test result: ok`，退出码 0。→ 统一诊断在库入口不变（Acceptance 6 的诊断面）。
- C2：`cargo check -j 2 --offline --locked --no-default-features --features cli,network --lib --bins` 退出码 0（唯一告警为宿主 `~/.cargo/config` deprecated，与代码无关）。C3：`--features network,crypto --lib` 退出码 0，5 条既有 crypto 组合 dead_code 警告，本次新增项已由 `#[cfg(feature = "cli")]` 消除。
- 会话测试文件门：`cargo test -j 2 --offline --locked --no-default-features --features network,crypto --test cli_session_test -- --test-threads=1` → 运行 0 个用例，退出码 0。
- `cargo clippy -j 2 --offline --locked --all-targets --message-format=short` 退出码 0；归因过滤后 `src/pipeline.rs` 恰 1 条（`match expression looks like matches!`，:301，文本与基线相同）、`src/diagnostics.rs` 恰 3 条（div_ceil :375、redundant closure :504、too many arguments :548，与基线相同）、`src/cli/*` 0 条、`tests/cli_session_test.rs` 0 条。
- `rustfmt --check --edition 2021 src/cli/session.rs src/pipeline.rs src/diagnostics.rs tests/cli_session_test.rs` 无输出；`rustfmt --check --edition 2021 src/cli/mod.rs` 恰 3 处且全部在 `src/cli/key_cache.rs`（既有基线）。
- T10 文档检查（最终状态复跑）：`grep -c 'interactive REPL' README.md README.zh-CN.md rtsql-docs/SKILL.md` → 0/0/0；`grep -c '交互式 REPL' README.zh-CN.md` → 0；`grep -c 'There is no .DETACH.' rtsql-docs/SKILL.md` → 0；`grep -c 'DETACH' 三文件` → 0/0/0；`grep -c -E '^### (Interactive session|交互会话)$' README.md README.zh-CN.md` → 1/1；`help_mentions_the_session` 通过（exit 0，stdout 含「进入会话」）。→ Acceptance 5。

RED 记录：T7 `mode_csv_renders_rows_and_text_errors` RED（stdout 空，期望 `id\n7\n`）；T8 `timer_prints_stage_timing` RED（`.timer on` 用法错误，无 `diagnostics ` 输出）；T9 `detach_releases_alias_and_lock` RED（`.detach o` 用法错误停会话，取行超时）；T10 先行检查为 grep 基线（三文件 REPL/DETACH 计数非 0、小节标题 0）。

### 未解决问题

无。

## Plan Review

- Review Result: accepted

**Findings**

独立检查（2026-11-28，worktree `ms58-cli-long-session` @ `5b82600`）：完整阅读 diff `001793e..5b82600` 全部 9 个文件（session.rs 856 行、cli_session_test.rs 625 行、mod.rs 177 行、pipeline/diagnostics/docs 其余），并对照 design.md D6（含 L190 失败文案）、D9、D10、D11 与 proposal.md S13–S19、S26、S27 逐条核对 Act Response 声明。Act 的 6 项偏差全部核实，均不阻塞 Acceptance：

1. 偏差 1（T7 首测 stderr 期望缺后缀）——**Plan 错误**（GREEN 串转录遗漏）。design.md L190（D6/A3）规定非 TTY 且 k>1 时追加 `; previous statement(s) were committed`；Plan Context 首测期望确实漏抄。Act 保留 design 规定文案并把测试期望补全为 `statement 2 failed: … ; previous statement(s) were committed [SQLSTATE 42P01]`，与 Preserve（失败策略行为不变）一致。非阻塞。
2. 偏差 2（`.mode` 后渲染 kind 传导机制）——**Plan 遗漏**（S13 要求终态渲染用当前格式，Plan 未写机制）。实现核实：`run_session` 返回 `(ExitStatus, OutputKind)`，经 `execute_session_command` → `execute_main_command` → `execute_command` 以 `&mut Option<OutputKind>` 交给 `run()`；三个都是 mod.rs 私有函数，`run()` 公开签名不变；one-shot 与子命令不写 `session_kind`，渲染维持 `kind(args.format)`。信号路径安全已核实：`render_error` 对 `Signaled`（`status.message()` 为 None）是空操作（mod.rs `render_error` 注释与实现一致），有消息的失败状态只在失败时刻返回，终态 kind 即失败时刻 kind。非阻塞。
3. 偏差 3（T8 首测 RED 形态）——**现状变化**（Plan 的 RED 预测基于 `99ca485` 基点，T8 在 T7 落地后执行，`.timer on` 已按元命令分派为用法错误）。RED 实质（无 `diagnostics ` 输出、用例失败）成立。历史观察，无需复核。非阻塞。
4. 偏差 4（关闭失败注入时机）——**Plan 错误**。核实实现：开库路径写 `other.checkpoint` 位点文件，目录先于 ATTACH 存在会使 ATTACH 失败。Act 把注入移到 ATTACH 同步点（及会话内插入）之后——集成用例 `detach_close_failure_is_reported` 在 `INSERT` 输出同步后创建目录，单元用例 `detach_close_failure_keeps_alias` 拆两次 `run_session`（`AttachSession` 跨调用复用），与既有先例 `attached_close_failure_preserves_primary_status` 的「打开后注入」一致。验证目标（S19：报错、别名保持注册、重开数据保全）不变。非阻塞。
5. 偏差 5（C3 组合新增 dead_code 警告）——**新证据**。核实 `#[cfg(feature = "cli")]` 覆盖完整：`with_statement_summary`（pipeline.rs:1473）、`StageTimer` struct+impl（diagnostics.rs:896/901）、`discard`（diagnostics.rs:1040）。C3（no-cli）下不再报警告；默认与全量构建不受影响。满足「clippy 不新增」质量门。非阻塞。
6. 偏差 6（clippy `single_match` 改 `if let`、rustfmt 归一）——核实为等价控制流与非行为排版变化。非阻塞。

非阻塞 Minor finding（只记录，不要求本 Cycle 修复）：

- `rtsql-docs/SKILL.md` 新增段落写「In a terminal the session also accepts eight meta commands」，退出码列举为 `(0, 3, 4, 5)`。实现与测试证实元命令分派不区分 TTY：管道输入同样接受元命令（`help_lists_commands` 等用例即经管道驱动），管道中未知元命令以 exit 1（General）停止，该退出码未出现在列举中。两句均为真但可能被读窄（「仅终端支持元命令」）；未描述未实现行为，不违反 T10 Forbidden，不阻塞 S27。README 两份的元命令表无 TTY 限定，无此问题。

Invariants 逐项核实：

- one-shot 输出逐字节不变：`execute_inner` 的渲染 6 行提为 `render_statement_summary`，函数体逐句等价（`render_with_session_detail` + 非空 `eprintln!` 一次）；`run()` 对 one-shot/子命令维持 `kind(args.format)`；one-shot 主命令经 `run_sql` → `execute_statement`，该层无语句阶段绑定，`StageTimer` 的 `open_stage`/`stage_instant`/`close_stage` 在无绑定时均为空操作（diagnostics.rs 实现核实），库入口绑定仍由 `execute_with_params` 自建。守护结论沿用 Act Response（`cli_test` 162 passed / 2 ignored，11 个诊断面目标全过，在 `5b82600` 真实运行）。
- lib 公开 API 不变：diff 中无任何新增或变更的 `pub` 项（grep 核实）；新增项全部 `pub(crate)` 且带 `cfg(feature = "cli")`。
- M22 单一诊断 stderr 出口：`eprintln!` 在 pipeline.rs 仅 `render_statement_summary` 一处；`src/cli/session.rs`、`src/cli/mod.rs` 无直接诊断写入。
- M21 cli 叶子：`session.rs` 使用的 `storage::catalog::{CatalogKind, CatalogRow}`、`Database::path`、`Database::table_manager`/`catalog()`、`lifecycle::create_table_sql`（`pub(crate)`，crate 内）、`pipeline::bump_schema_version`（既有 `pub(crate)`）均为既有可见面，无新公开暴露。
- 等待臂重排：biased 顺序（Term → Int → input）保持；Term/Int 的回滚与返回路径逐条对应原分支体；`Line` 换行归一（去 `\n`、去 `\r`、压缓冲补 `\n`）对非元命令行逐字保留；`Eof`/`ReadFailed` 返回值不变；元命令仅在该轮 `boundary` 为 `Blank` 且去前导空白以 `.` 开头时分派，不进缓冲、不计数、不与信号竞争——与 Task Definition 逐条吻合。
- 无身份证明机制或判定层：diff 中无 Hash/指纹/run-id/manifest/时间证明类构造。

**Evidence**

- 只读 git 检查：worktree HEAD = `5b82600`（act 提交），`git status --short` 干净；Act Response 记录的全部验证在 `5b82600` 同一代码状态真实运行（2026-11-28），覆盖未变化，结论全部沿用并在此注明来源：lib 506 passed / 0 failed / 1 ignored；48 个经二进制目标分 5 批全过（`cli_session_test` 46 = 22 新 + 24 既有、`cli_test` 162 passed / 2 ignored）；诊断面 11 目标全过；C2/C3 退出码 0；会话测试文件门在 C3 下运行 0 用例；clippy 退出码 0 且归因计数与基线相同（pipeline 1、diagnostics 3、cli 0、tests 0）；rustfmt 基线相同；T10 文档 grep 全部满足。无矛盾发现，故按公共规则 › 验证 不重跑任何验证。
- 代码与符号核对（本次 Review 独立阅读）：`src/cli/session.rs` `WaitEvent`/`MetaOutcome`/`run_meta_command`/`HELP_LINES`/`meta_*` 辅助函数、等待臂重排、`execute_text` 包装；`src/cli/mod.rs` `run` 的 `session_kind`、`render_error`（Signaled 无消息空操作）、`finish`、`execute_statement` 的 `StageTimer`、clap 文案；`src/pipeline.rs` `render_statement_summary`（pipeline.rs:1464 唯一 `eprintln!`）与 `with_statement_summary`（:1474）；`src/diagnostics.rs` `StageTimer`（:897）、`discard`（:1041）；`tests/cli_session_test.rs` 22 个新用例断言逐条对照 Task Definition GREEN 条件（`mode_csv_renders_rows_and_text_errors` 含 design D6 后缀；`detach_close_failure_is_reported` 注入时机；`timer_skips_attach_and_transaction_statements` 输入较 GREEN 草案多含 ATTACH，属对 S16「ATTACH 与事务语句不产生输出」的更完整覆盖，在执行依据范围内）。
- design/proposal 对照：`design.md` D6 失败文案（L190）、D9、D10（元命令表与 `.help` 8 行逐字一致）、D11；`proposal.md` S13/S14/S15/S16/S17/S18/S19/S26/S27 场景定义与测试映射齐全。

**Follow-up Decision**

接受。六项 Acceptance 全部满足：T7–T10 按序完成，22 个新集成用例 + 3 个新单元用例覆盖全部 GREEN 条件，既有 24 个会话用例与 506 个 lib 用例行为不变，one-shot 输出逐字节不变的守护（cli_test 与诊断面目标）通过，三份文档与 `--help` 反映会话。Act 的 6 项偏差全部为非阻塞且处置正确（2 项 Plan 错误/遗漏由 Act 以可直接定位路径补齐，1 项现状变化，1 项新证据，2 项等价改写）；唯一 Minor finding 是 SKILL.md 的措辞精度，不影响任何 Acceptance，留待后续文档维护时自然消化，不构成本 Cycle 修复项。无需当前 Cycle 修复，无需 rework/replan。

**Next Cycle**

None

**Next Iteration**

None（Iteration 002 是 change `tasks.md` Iteration Map 中的最后一个 Iteration；本 Cycle accepted 即 Iteration 002 完成。change 收尾、milestones/tasks/SNAPSHOT 同步归 docs-maintainer 职责，本 Review 不执行。）
