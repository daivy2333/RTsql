# 设计：命令行长会话

- 状态：已闭合（实现调查完成），Gate 2 已通过（2026-11-28 用户批准计划）。
- 需求与场景：`proposal.md`。
- 调查基点：分支 `changes/ms58-cli-long-session` @ `8146d49`，产品代码与 `master` @ `6c83ac7` 相同。下文行号对应这个基点。

## 1. 当前行为与目标行为

| 面 | 当前 | 目标 |
|---|---|---|
| `rtsql <db>` 不带 SQL | 用法错误 exit 2，文案 `missing <db> and/or <sql>; usage: rtsql <db> <sql> (or `rtsql --help`)`；这种形态不解析口令（`src/cli/mod.rs:375`、`:636-644`） | 进入进程内会话，口令照 one-shot 解析 |
| 事务与附加库注册 | 只在一次 one-shot 调用内保持，进程退出即释放 | 跨语句保持，会话内可以 `.detach` 卸下附加库 |
| 命令行的性能观察 | `RTSQL_PROFILING` 旧三段表写 stderr | 会话内 `.timer on\|off` 输出统一诊断；旧表及其代码删除 |
| 行编辑与历史 | 无 | 不做，拆为后续变更 |

库侧已具备、本变更直接复用的能力：

- 显式事务内语句失败后事务保持可用（`tests/explicit_tx_test.rs::explicit_tx_survives_failed_statement`）。
- 显式事务内的语句被取消后事务保持活跃，调用方回滚能撤销该语句的写入（`tests/statement_cancellation_test.rs::abandoned_statement_in_explicit_tx_keeps_tx_open` 场景 2）。
- 统一诊断按会话配置采集，`Summary` 的渲染函数是 `diagnostics::render`，`Database::set_diagnostics` 下发配置。

## 2. 目标与非目标

见 `proposal.md` 的需求表（R1–R13）和「明确不做」。

## 3. 决定

### D1 模块划分与四个接缝

会话核心放在新文件 `src/cli/session.rs`（`cli` feature 内，`cli/mod.rs` 里 `mod session;`）。它与终端之间只经四个接缝交互，管道 stdin 与单元测试共用同一个循环：

| 接缝 | 产品实现 | 单元测试实现 |
|---|---|---|
| 输入 | `tokio::sync::mpsc::UnboundedReceiver<InputEvent>`，由独占 stdin 的读线程送入（D2） | 测试经 sender 写入脚本化输入 |
| 输出 | `&mut (dyn CliStreams + Send)`（D5） | 共享的内存缓冲 |
| 是否交互 | `bool`，取 `std::io::stdin().is_terminal()` | 按用例给定 |
| 信号 | `&mut dyn SignalSource`，SIGINT 与 SIGTERM 各一个（D7） | `tokio::sync::mpsc::UnboundedReceiver<()>` |

`session.rs` 是 `cli` 的子模块，可以直接使用 `cli/mod.rs` 的私有项，不需要为它放宽可见性。

留在 `cli/mod.rs`、由 one-shot 与会话共用的部分：逐条语句执行器（D4）、输出汇 trait（D5）、打开与收尾（D8）。

### D2 输入

```rust
pub(super) enum InputEvent { Line(String), Eof, ReadFailed(String) }
```

- `session::spawn_stdin_reader() -> UnboundedReceiver<InputEvent>` 起一个独占 stdin 的 `std::thread`：循环 `read_line`，每行送 `Line`，读到 0 送 `Eof` 后结束。`ErrorKind::Interrupted` 重试，其他读错误送 `ReadFailed(错误文本)` 后结束。
- 读线程只在行到达或 EOF 时才返回，信号到达不打断它。TTY 下按 Ctrl-C 时终端驱动会清掉未提交的输入，读线程仍阻塞在 `read`，用户的下一行照常送达。
- 会话结束时读线程可能仍阻塞在 `read`。它是普通线程而不是 tokio 阻塞任务，`main` 返回后进程直接退出，不等待它。
- 会话把每行去掉一个结尾 `\n`、再去掉一个结尾 `\r`，压入缓冲后再补一个 `\n`。

### D3 语句终止判定

`session::split_statement(buffer: &str) -> Boundary` 是纯函数，只用 sqlparser 的分词器，不写文本级扫描器。方言与 `parse_sql` 相同（`GenericDialect`）。

```rust
pub(super) enum Boundary {
    /// 第一个顶层 `;` 之前有非空白记号。`end` 是该 `;` 之后的字节偏移。
    Statement { end: usize },
    /// 第一个顶层 `;` 之前只有空白与注释。`end` 是该 `;` 之后的字节偏移。
    Skippable { end: usize },
    /// 整个缓冲只有空白与注释，或为空。
    Blank,
    /// 有语句内容但没有顶层 `;`，或者分词器报了错而出错前没有分号。
    Open,
}
```

判定步骤（`sqlparser 0.44.0`）：

1. `Tokenizer::new(&GenericDialect{}, buffer).tokenize_with_location_into_buf(&mut tokens)`。出错时 `tokens` 保留出错前的全部记号。
2. 在 `tokens` 里找第一个 `Token::SemiColon`。它之前有非空白记号则为 `Statement`，否则为 `Skippable`。分词出错时这一步照常做：分号在前一条语句里，错误属于后面的文本。
3. 没有分号时：没有出错则按记号是否全是 `Token::Whitespace` 分为 `Blank` 或 `Open`。
4. 分词出错且之前没有分号：`Open`，等待后续输入。EOF 时整段交给 `parse_stage`，由它报出解析错误。

第 4 步成立的依据：这个版本的分词器只有 8 种出错，全部是「某个构造没有闭合」，分别是未闭合的字符串、带引号的标识符、`E'…'` 形态的字符串、dollar 引号串及其标签不匹配的两个变体、多行注释。这些错误里有的把位置记在构造的起点而不是缓冲末尾（例如 `Unterminated string literal`），所以不能用「出错位置是否在末尾」来判断是否还没输完。交互模式下遇到标签不匹配这种无法靠继续输入修复的错误时，用户按 Ctrl-C 放弃这一段。

分词器的行列换算成字节偏移：行号等于已过的 `\n` 数加 1，列号等于行内已过的字符数加 1，两者都按字符计。写一个按 `char_indices` 行走的十行级助手完成，不复制分词器以外的词法规则。

sqlparser 依据：`Tokenizer::next_token` 是私有的，公开面只有 `tokenize*`；`TokenWithLocation.location` 是记号起点的行列；`State::next` 的列规则是「`\n` 进入下一行第 1 列，其他字符列号加一」；出错构造点在 `tokenizer.rs` 的 `:742`、`:1108`、`:1130`、`:1142`、`:1149`、`:1206`、`:1272`、`:1299`。

本节在展开 Iteration 001 时修正过：初稿有一个 `Malformed` 分支，靠出错位置是否在末尾来区分，与分词器的实际行为不符。

### D4 逐条语句执行器（one-shot 与会话共用）

从 `run_sql` 的循环体提取单条语句的执行与渲染。one-shot 的输出与错误文案必须逐字节不变。

```rust
/// 单条语句执行所需的会话级上下文。
struct StatementContext<'a> {
    db: &'a Database,
    kind: OutputKind,
    key: Option<&'a str>,
    lock_wait: Option<Duration>,
    attach_session: &'a mut AttachSession,
}

/// 单条语句的失败分类。文案由调用方按各自的失败策略包装。
enum StatementFailure {
    /// 错误文本（不带语句定位）与 SQLSTATE。
    Sql(String, Option<String>),
    Locked(String),
    InvalidKey(String),
    /// stdout 写入失败。
    Output(String),
}

/// 返回该语句是否经过语句管道：普通语句为 true，ATTACH 与事务语句为 false。
async fn execute_statement(
    ctx: &mut StatementContext<'_>,
    stmt: &Statement,
    tx_session: &mut TransactionSession,
    io: &mut (dyn CliStreams + Send),
) -> Result<bool, StatementFailure>
```

分派顺序与现状一致（`src/cli/mod.rs:1048-1266`）：

1. `classify_attach_statement`：`Ok(Some(info))` 走 `attach_database`，成功渲染 `Affected(0)`；失败按 `AttachFailure` 的三臂映射为 `Sql`、`Locked`、`InvalidKey`，文案不变。`Err(e)` 映射为 `Sql(e.to_string(), Some(e.sqlstate().to_string()))`。这一类返回 false。
2. `classify_transaction_statement`：`Ok(Some(kind))` 在 `tx_session` 上 begin / commit / rollback，成功渲染 `Affected(0)`；`Err(message)` 映射为 `Sql(message, None)`。`Err(e)` 的映射同 ATTACH 分类错误。这一类返回 false。
3. 其余语句：`AttachRoute::new(ctx.attach_session.dbs.clone())`，`plan_stage_routed(db, &stmt.to_string(), stmt, Some(&route), &mut routed)`，列名单源 `get_plan_output_columns`，按 `tx_session.tx_id()` 选 `execute_stage_in_tx_routed` 或 `execute_stage_routed`。行集经 `value_to_json` 后 `render(kind, &columns, &QueryPayload::Rows)`，`AffectedRows(n)` 渲染 `Affected(n)`。计划失败的 `PlanFailure` 映射为 `Sql(error.to_string(), Some(error.sqlstate.to_string()))`，执行失败的 `SqlError` 映射为 `Sql(error.message, error.sqlstate)`。这一类返回 true。

`execute_statement` 不回滚事务，也不包装失败文案：回滚与包装是调用方的策略。

`run_sql` 改为先整段 `parse_stage`，再对每条语句调用 `execute_statement`。任何失败都先 `rollback_session` 再按现状包装：`Sql` 走 `sql_failure_status(k, n, …)`，`Locked` 与 `InvalidKey` 走 `sql_failure_message(k, n, …)`，`Output` 走 `ExitStatus::General`。收尾的未提交事务回滚与 stderr 提示保持原样。`sql_failure_message` 与 `sql_failure_status` 不改。

### D5 输出汇与错误渲染

`StdoutLock` 不是 `Send`，而 one-shot 的工作 future 要求 `Send`，所以输出汇不能持锁跨 `.await`。改为 trait：

```rust
trait CliStreams: Send {
    /// 文本加换行写 stdout 并 flush；失败返回现状的错误文案。
    fn stdout(&mut self, text: &str) -> Result<(), String>;
    /// 文本原样写 stdout 并 flush（提示符用）。
    fn stdout_raw(&mut self, text: &str) -> Result<(), String>;
    /// 消息加换行写 stderr，忽略写入错误。
    fn stderr(&mut self, message: &str);
}

/// 产品实现：每次写入时短暂加锁，与现有 `emit_stdout` / `emit_stderr` 行为相同。
struct GlobalStreams;
```

- `rollback_session`、`close_attached_databases` 和收尾函数（D8）改为经 `CliStreams` 输出，文案不变。`lifecycle.rs` 与其他现有调用点继续用 `emit_stdout` / `emit_stderr`。
- `emit_error_status(format, status)` 拆成 `render_error(io, kind, status)`：JSON 格式写单行对象，否则写文本并在行尾追加 ` [SQLSTATE …]`，文案不变。`run()` 用 `GlobalStreams` 调用它。
- 会话失败的渲染只经 `render_error` 一个函数，每个错误恰一次：TTY 在会话内渲染后继续；非 TTY 回滚后把失败状态返回，由 `run()` 对返回状态渲染一次。会话内不再为非 TTY 渲染，否则同一错误会输出两行。

### D6 会话循环

```rust
pub(super) async fn run_session(
    db: &Database,
    attach_session: &mut AttachSession,
    key: Option<&str>,
    lock_wait: Option<Duration>,
    kind: OutputKind,
    interactive: bool,
    input: &mut UnboundedReceiver<InputEvent>,
    sigint: &mut dyn SignalSource,
    sigterm: &mut dyn SignalSource,
    io: &mut (dyn CliStreams + Send),
) -> ExitStatus
```

返回前已经回滚未提交的显式事务。返回值：`Success`（EOF 或 `.quit`）、`Sql` / `Locked` / `InvalidKey` / `General`（非 TTY 遇错即停，或 stdin 读失败）、`Signaled(2 | 15)`。

**状态**：`buffer`（未执行的输入）、`eof_seen`、`TransactionSession`、`kind`（当前输出格式）、`k`（已尝试的 SQL 语句序号，从 1 起；元命令与空白输入不计数）。

**主循环**，每轮先判定缓冲：

| `split_statement(buffer)` | 动作 |
|---|---|
| `Statement { end }` | 取 `buffer[..end]` 为一条语句，`k` 加 1，经 D7 的信号竞争执行。出错按失败策略处理后继续或停止 |
| `Skippable { end }` | 丢弃 `buffer[..end]`，无输出 |
| `Blank` 且 `eof_seen` | 结束，返回 `Success` |
| `Open` 且 `eof_seen` | 取整个缓冲为一条语句，`k` 加 1，执行后结束 |
| `Blank` 或 `Open` 且未 EOF | 交互时写提示符（`Open` 用 `   -> `，否则 `rtsql> `），然后进入等待 |

**等待**：`tokio::select!`，`biased`，分支顺序为 SIGTERM、SIGINT、输入。输入事件的处理：

- `Line`：缓冲是 `Blank` 且该行去掉前导空白后以 `.` 开头时，整行是元命令（D10），不进缓冲。否则压入缓冲。
- `Eof` 或通道关闭：置 `eof_seen`。
- `ReadFailed(e)`：返回 `General("failed to read stdin: {e}")`。

**一条文本的执行**整体包在 D9 的 `with_statement_summary` 里：先 `parse_stage(text)`，失败为解析错误 `Sql(format!("Parse error: {e}"), None)`，不套语句定位；成功后对每条语句调用 `execute_statement`。会话里一条文本最多一条语句。

**失败文案**（A3）：解析错误保持 `Parse error: …`。其他失败为 `statement {k} failed: {错误}; statement: {语句显示}`，语句显示超过 200 字符时截断并加 `...`，与 one-shot 相同。非 TTY 且 `k > 1` 时追加现状的前序语句说明：有事务被回滚时为 `; previous statement(s) were not committed (rolled back with the transaction)`，否则为 `; previous statement(s) were committed`。

**失败策略**（R6）：

- TTY：`render_error` 写 stderr 后继续，显式事务保持打开。
- 非 TTY：先 `rollback_session`（失败时输出 `session rollback failed: …`），返回该失败的 `ExitStatus`，由 `run()` 渲染一次。退出码分类与 one-shot 相同：SQL 3、锁 4、密钥 5、其余 1。

**结束时的回滚**（R7、A10）：

- 总则：`run_session` 的每一条退出路径在返回前，只要显式事务还开着就先回滚。实现上把主循环提为内部函数，`run_session` 在它返回后统一做一次结束回滚；已经回滚过的路径到这里时事务已关，不重复输出提示。
- EOF 或 `.quit` 时事务仍开着：回滚。成功输出 `uncommitted transaction was rolled back at exit`，失败输出 `uncommitted transaction rollback failed: {e}`，退出码仍为 `Success`。
- 信号退出：回滚，不输出成功提示；回滚失败输出 `session rollback failed: {e}`。返回 `Signaled`。
- 失败停止：事务已在失败策略里回滚。
- stdin 读失败（`ReadFailed`）与交互模式下提示符写入失败：回滚并输出与 EOF 相同的提示，再返回原来的 `General` 状态。

TTY 会话里出过错不影响退出码，正常结束仍为 0。

本节在 Iteration 001 的 Review 中更正过两处：初稿要求非 TTY 在会话内 `render_error`，会与 `run()` 的渲染叠加成两行；初稿的结束回滚只列了 EOF、信号与失败停止三类，漏掉了 stdin 读失败与提示符写入失败两条路径，实测这两条路径会让未提交的行在重开后可见。

### D7 信号

```rust
#[async_trait]
pub(super) trait SignalSource: Send {
    /// 信号到达时返回。流关闭后永久挂起，不伪造信号。
    async fn wait(&mut self);
}
```

- 产品实现包装 `tokio::signal::unix::Signal`。`cli/mod.rs` 新增工厂 `os_signal(kind) -> Box<dyn SignalSource>`：注册失败时返回永不触发的源，默认处置仍在，与 `sigint_future` 的现状一致。
- 会话只创建一对信号源，贯穿打开阶段与整个循环。tokio 注册的 libc 处理器一旦装上就不再注销（`tokio-1.53.1/src/signal/unix.rs` 的文档：Once a signal handler is registered with the process the underlying libc signal handler is never unregistered），进程不会因信号终止，信号只送到当时存在的 `Signal` 流。one-shot 每个阶段各建一对的做法，在两对流之间的间隙里到达的信号会丢失；长会话不能沿用。
- `Signal::recv` 与 `UnboundedReceiver::recv` 都可以安全取消，`wait` 被丢弃不丢信号。

**打开阶段**收到任一信号：与 one-shot 相同，返回 `Signaled(2 | 15)`，不关库。

**语句执行期间**，语句 future 与两个信号源竞争。`biased` 且信号分支在前，已经排队的信号会让语句在开始前就被取消。分支体只产出枚举值，回滚与输出在 `select!` 之后做（分支体运行时语句 future 仍占用输出汇的借用）：

| 信号 | TTY | 非 TTY |
|---|---|---|
| SIGTERM | 回滚未提交事务，返回 `Signaled(15)` | 相同 |
| SIGINT | 回滚未提交事务，stdout 写一个换行，stderr 写 `statement interrupted; uncommitted transaction was rolled back`；没有事务时只写 `statement interrupted`。回到提示符，会话继续 | 回滚未提交事务，返回 `Signaled(2)` |

**等待输入期间**：

| 信号 | TTY | 非 TTY |
|---|---|---|
| SIGTERM | 返回 `Signaled(15)` | 相同 |
| SIGINT | 清空缓冲（正在进行的多行语句作废），stdout 写一个换行，下一轮重新输出提示符 | 返回 `Signaled(2)` |

元命令执行期间不与信号竞争（A11）。这期间到达的信号留在流里，在下一次等待输入时被消费：TTY 只多出一个提示符，非 TTY 按上表结束会话。

本节的理由在展开 Iteration 001 时更正过。初稿写的是「one-shot 在阶段切换之间会把处置恢复为默认」，与 tokio 的实际行为不符；一对持久信号源的选择不变。

### D8 打开与收尾共用

从 `execute_command_inner_mode` 拆出两段，one-shot 与会话共用，现有单测（`phase2_signal_runs_close_and_returns_signaled` 等 4 个）的断言不变：

```rust
/// 阶段 1：打开（与 `aborted` 竞争），成功后应用 WAL 水位与查询内存上限两个环境通道。
async fn open_with_env(
    db_path: &Path, key: Option<&str>, readonly: bool, in_memory: bool, lock_wait: Option<Duration>,
    aborted: impl Future<Output = ExitStatus>,
) -> Result<Database, ExitStatus>

/// 收尾：关闭全部附加库，再关主库，退出码映射与现状一致。
async fn finish(
    db: &Database, attach_session: &mut AttachSession, status: ExitStatus, io: &mut (dyn CliStreams + Send),
) -> ExitStatus
```

`resolve_main_db_path(db, readonly) -> Result<(PathBuf, bool), ExitStatus>` 从 `execute_main_command` 提取 `:memory:` 与只读的互斥、名称解析和存在性检查，两条入口共用。

**会话入口** `execute_session_command`（在 `cli/mod.rs`）：

1. `resolve_main_db_path`。失败或只读与 `:memory:` 并用时的拒绝文案不变。
2. 创建一对信号源（先于打开），起读线程，判定是否交互，`CliIo` 用 `GlobalStreams`。
3. `open_with_env`，`aborted` 为 SIGINT → `Signaled(2)`、SIGTERM → `Signaled(15)` 的竞争。失败直接返回。
4. `session::run_session(...)`。
5. `finish`。

**分派改动**（`execute_command`、`execute_main_command`）：

- `execute_command:375` 的 `None if args.db.is_none() || args.sql.is_none() => None` 改为只在 `args.db.is_none()` 时跳过口令解析。`:memory:` 的密钥通道拒绝已经覆盖这种形态。
- `execute_main_command`：`(Some(db), Some(sql))` 走 one-shot，不变；`(Some(db), None)` 走 `execute_session_command`；`(None, _)` 仍为用法错误，文案改为 `missing <db>; usage: rtsql <db> <sql> (or rtsql <db> for a session; or rtsql --help)`。
- 由此 `rtsql "SELECT 1"` 这种把 SQL 放在第一个位置的误用，会从 exit 2 变成按库名 `SELECT 1` 打开失败的 exit 1。这是入口变化的直接结果，记入已知差异。

### D9 诊断出口（`.timer`）

one-shot 的执行路径没有接语句作用域（`enter_statement` 只在 `pipeline::execute_inner` 里调用）。会话路径补上这条绑定，渲染与 stderr 出口沿用 `execute_inner` 现有的那一份。

`pipeline.rs` 新增：

```rust
/// 采集关闭时直接运行 `run`，原样返回。采集打开时绑定语句阶段并先开根作用域，
/// 所以语句总耗时包含解析。`run` 返回 `Ok(false)` 表示这条文本没有经过语句管道，
/// 丢弃摘要；`Ok(true)` 与 `Err` 各按成败形成摘要并写一次 stderr。
pub(crate) async fn with_statement_summary<F, E>(
    database: &Database, sql: &str, run: F,
) -> Result<bool, E>
where F: Future<Output = Result<bool, E>>
```

`execute_inner` 里「按会话 Detail 渲染、非空写一次 stderr」的 6 行提为 `pipeline.rs` 的私有函数，两处共用，`pipeline.rs` 不再新增第二个出口。

`diagnostics.rs` 新增：

- `pub(crate) fn discard(self)` 于 `StatementScope`：清掉内部状态，析构时不记录摘要。ATTACH 与事务语句不该进会话摘要。
- `pub(crate) struct StageTimer`，`start(module, name)` 开阶段并取起点，`finish(self, name)` 闭阶段；没有绑定时两者都是空操作。它只是把现有 `open_stage`、`stage_instant`、`close_stage` 三步收在一起，库路径不改用。

会话里一条文本的执行整体包在 `with_statement_summary(db, text, …)` 里：

1. 闭包内用 `StageTimer` 包住 `parse_stage`，记为 parse 阶段。
2. 对解析出的语句调用 `execute_statement`，把它返回的「是否经过语句管道」或运算后作为闭包结果。
3. `execute_statement` 的普通语句分支在 plan 与 execute 两段各用一个 `StageTimer`。引擎内部的子阶段（`executor_creation`、`commit`、`index_manager_search` 等）经任务内阶段绑定自动挂上，与库路径一致。

解析失败的摘要只含 parse 阶段，严重级别为 Error，同样写 stderr。

`.timer` 只改主库配置（A8）：

| 命令 | 动作 |
|---|---|
| `.timer on` | `db.set_diagnostics(DiagnosticsConfig { collect: Collect { stats: true, ..Default::default() }, ..Default::default() })` |
| `.timer off` | `db.set_diagnostics(DiagnosticsConfig::default())` |

输出是 `diagnostics::render(summary, Detail::Summary)` 的现有文本，写 stderr，stdout 不变。

one-shot 不进入 `with_statement_summary`，也没有配置诊断的入口，行为不变（A13）。Iteration 001 的循环先直接解析与执行；`.timer` 所在的 Iteration 002 加上这层包装，用 `.timer` 的先行测试驱动。

### D10 元命令

一行以 `.` 开头（可带前导空白）且缓冲为空或只含空白与注释时是元命令。整行是一个命令，以空白切分，不要求 `;`。元命令不与信号竞争。

用法错误统一为一条文案，写 stderr：`unknown command or invalid arguments: '<去首尾空白的整行>'; enter .help for help`，状态为 `ExitStatus::General`。TTY 渲染后继续，非 TTY 遇错即停。

| 命令 | 合法形态 | 行为 | 状态类错误（`General`） |
|---|---|---|---|
| `.quit` | 无参数 | 立即结束会话，缓冲里剩余的输入不执行；未提交事务按 D6 回滚并提示 | — |
| `.help` | 无参数 | 向 stdout 写下表 8 行 | — |
| `.mode NAME` | NAME 为 `table`、`json`、`csv`、`tsv` 之一 | 设置当前输出格式，不输出确认 | — |
| `.tables` | 无参数 | 每行一个表名。主库用户表在前，然后按别名字典序列出各附加库的用户表，写作 `别名.表名`。视图不列 | 目录扫描失败：`failed to scan catalog: {e}` |
| `.schema [NAME]` | 0 或 1 个参数 | 不带参数输出主库与各附加库（按别名字典序）全部用户表的 DDL。带参数只输出该表：`别名.表名` 取附加库，否则取主库。DDL 复用 `lifecycle::create_table_sql`，与 `rtsql schema` 的输出逐字相同，末尾带分号 | 表不存在：`no such table: {NAME}`；目录扫描失败同上 |
| `.databases` | 无参数 | 每行 `<名称> <路径>`。主库为 `main`，内存库路径为 `:memory:`；附加库按别名字典序 | — |
| `.timer on\|off` | 1 个参数，`on` 或 `off` | 见 D9 | — |
| `.detach NAME` | 1 个参数 | 见 D11 | 见 D11 |

`.help` 的输出：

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

### D11 卸下附加库

`.detach NAME`：

1. 别名按小写匹配，与 ATTACH 注册一致。
2. 显式事务进行中：`cannot detach '{alias}' while a transaction is in progress; commit or roll back first`。不做别的，事务与注册都不动。
3. 别名未注册：`attach alias '{alias}' is not registered in this session`。
4. 从 `AttachSession` 取出该实例并 `close()`。
   - 成功：注册、句柄和文件锁随之释放，别名可以复用。然后对主库调用 `pipeline::bump_schema_version`，清掉计划缓存与会话统计：别名复用时可能指向另一个文件，旧的 `别名.表` 统计不该留给新库。
   - 失败：把实例放回注册表，报 `close failed: attached database '{alias}': {e}`（A7）。`close()` 失败后实例的后台刷盘循环已经停了，提交仍走同步写盘，已提交数据由 WAL 保全；会话结束的 `finish` 会对它再次 `close()`。

`AttachSession` 的字段与 `register` 对 `session.rs` 可见即可，不需要新的公开面。

### D12 旧三段表删除

| 位置 | 改动 |
|---|---|
| `src/profiling.rs`、`src/lib.rs:16` | 删除文件与 `pub mod profiling;` |
| `src/pipeline.rs:23-25` | 删除 `use crate::profiling::…` |
| `src/pipeline.rs:119-145` `execute_with_params` | 删除 `profiling`。保留「采集打开时 `with_statement_stages`」的两分支 |
| `src/pipeline.rs:205-281` `plan_stage`、`plan_stage_uncached`、`plan_stage_routed`、`submetric_start`、`record_measured_submetric` | 删除 `profiling` 形参。`submetric_start()` 只剩 `stage_instant()`，`record_measured_submetric` 只剩 `record_stage` |
| `src/pipeline.rs:285-443` `plan_stage_impl` | 删除 `profiling` 形参与透传 |
| `src/pipeline.rs:496-511`、`:996-1002` `execute_stage`、`execute_stage_routed`、`execute_ctas_routed` | 删除 `profiling` 形参与透传（`:611`、`:642-644`） |
| `src/pipeline.rs:1525-1577` `execute_inner` | 删除 `is_profiling_enabled`、`init_profiling`、`total_start`；`stage_timers` 只看 `statement_scope.is_some()`；渲染出口改为 D9 的私有函数 |
| `src/pipeline.rs:1590-1764` `execute_staged` | 删除 `profiling`、`total_start` 形参、4 处 `record_time` 与 2 处 `print_timings`。`cache_hit_check` 只在命中时 `record_stage`，未命中不再测量 |
| `src/pipeline.rs:494-495`、`:125-127`、`:203-204`、`:264`、`:274`、`:1534`、`:1581-1589` | 删除或改写提到旧开关的注释 |
| `src/executor/index_scan.rs:6`、`:70-83`；`src/executor/index_scan_all.rs:6`、`:87-100` | 删除 `use crate::profiling::…`；起点只取 `stage_instant()`，有值时 `record_stage`；随之无用的 `Instant` 导入删除 |
| `src/database.rs:1309` | `execute_stage(&self.db, plan)` |
| `src/cli/mod.rs:18`、`:1024-1028`、`:1142-1177` | `run_sql` 只留非 profiling 分支（随 D4 提取）；无用的 `Instant` 导入删除 |
| `src/diagnostics.rs:665` | 注释里对 `profiling.rs` 的指称改掉 |
| `tests/cli_main_profiling_test.rs` | 10 个用例改断言：设置 `RTSQL_PROFILING=1` 时结果与错误文案不变，stderr 没有 `Time (µs)` |
| `tests/diagnostics_statement_test.rs:469-700` 三个 `legacy_*` 用例 | 改断言：import 与主命令在设置变量时不再输出旧表，成败两个出口都一样 |
| `tests/ms53_allocator_measure.rs:9`、`:95`、`:117`、`:124` | 删除对 `rtsql::profiling` 的引用与断言，调用去掉 `false` |
| 其余 tests 与 benches | 调用点去掉 `profiling` 实参。以编译错误为清单：8 个测试文件与 `benches/pipeline_stages_bench.rs` |

公共函数 `plan_stage`、`plan_stage_uncached`、`plan_stage_routed`、`execute_stage`、`execute_stage_routed` 的签名少一个形参，是 lib 接口变更（A12）。现有调用全部传 `false`，没有测试或基准依赖 `true`。

### D13 文档与帮助

| 位置 | 改动 |
|---|---|
| `README.md:163-186`、`README.zh-CN.md:163-186` 的命令表 | 加一行 `rtsql <db>`：进入会话，从 stdin 读语句 |
| 两份 README 的跨库会话一节 | 说明会话内的 `.detach` 与 `.databases` |
| `README.md:372`、`README.zh-CN.md:372` | 去掉「没有交互式 REPL」 |
| `README.md:194`、`README.zh-CN.md:194` | 只读会话不受限的语句列表去掉 `DETACH`，它不是 SQL 语句 |
| `rtsql-docs/SKILL.md:14`、`:247` | 不再写「只有 one-shot、没有交互式 REPL」与「没有 DETACH」 |
| `src/cli/mod.rs:95-105` | `about` 与两个位置参数的说明提到省略 SQL 进入会话 |

文档写行为与边界：语句以 `;` 结尾、非 TTY 遇错即停、TTY 的 Ctrl-C 中断当前语句、没有行编辑与历史。

### D14 质量门的归因方式

基点上两条仓库级质量门是红的（2026-11-28，`6c83ac7` 的产品代码，rustfmt 1.10.0-stable，clippy 1.99.0）：

- `cargo fmt --check` 退出码 1：83 处差异，分布在 12 个源文件（41 处）与 7 个测试文件（42 处），benches 没有。
- `cargo clippy --offline --locked --all-targets -- -D warnings` 退出码 101。不带 `-D warnings` 的同一命令退出码 0，共 21 条诊断：`src/table_stats.rs` 8、`src/storage/file_storage.rs` 3、`src/diagnostics.rs` 3、`tests/join_reorder_test.rs` 3、`src/storage/buffer_pool.rs`、`src/pipeline.rs`、`src/parser/planner/query.rs`、`src/executor/value.rs` 各 1。

这些诊断都早于本变更。把它们一并清理会让 diff 失去可归因性，所以本变更用可归因的质量门：

| 对象 | 通过条件 |
|---|---|
| 新增文件 | `rustfmt --check --edition 2021 <文件>` 退出码 0；clippy 诊断为 0 |
| 修改过的文件 | 格式差异的位置数、clippy 诊断条数（按「文件 + 诊断文本」计，行号随改动漂移不参与比较）都不多于基线。各 Cycle 的 Starting point 记录本 Iteration 所涉文件的基线 |

clippy 用不带 `-D warnings` 的 `cargo clippy -j 2 --offline --locked --all-targets --message-format=short` 取诊断清单；它的退出码 0 同时证明全部 tests 与 benches 类型检查通过。

仓库范围的格式与 clippy 清理另行安排。清理落地后，质量门回到 `.agents/runbooks/feature-gate-test-surface-anchoring.md` 记载的原形。

## 4. 实现顺序

1. 先删旧三段表（Iteration 000）。它删掉的 `profiling` 分支正好在后面要提取的语句执行路径上，先删可以让会话代码从干净的路线上起步。
2. 会话核心（Iteration 001）：提取执行器 → 入口与输出汇 → 输入与语句终止 → 出错策略与收尾 → 信号。
3. 元命令、诊断出口、卸下附加库与文档（Iteration 002）。

## 5. 验证设计

逐 scenario 的命令与通过条件在 `tasks.md` 的 RTM 和各 Cycle 的 Verification 里。原则：

- 两种模式共有的行为经真实入口：`tests/cli_session_test.rs` 用管道 stdin 驱动 `rtsql` 二进制。
- TTY 专属行为在 `src/cli/session.rs` 的单元测试里经四个接缝验证：真实库、脚本化输入、内存输出、通道信号。
- 文档用通用工具单步管道判定，例如 `grep -c 'interactive REPL' README.md` 的输出为 0。
- 所有测试命令带 `-- --test-threads=1`（M19）。
- 质量门按可归因方式执行（D14）。

## 6. 风险

| 风险 | 处置 |
|---|---|
| TTY 下「Ctrl-C 清空当前输入」依赖终端驱动在 SIGINT 时清掉未提交输入。用户终端设了 `NOFLSH` 时未提交的输入会留到下一行 | 已知限制，写入文档的会话说明 |
| 提取执行器与输出汇可能改变 one-shot 的输出 | 既有 CLI 测试逐字节断言；T4 是重构分支，改前改后跑同一组 |
| 公共函数签名变更波及 tests 与 benches | 以编译错误为清单，`cargo check --benches` 兜底 |
| TTY 行为没有真实终端的自动化证据（A14） | 单元级覆盖；伪终端夹具留给行编辑与历史层那个变更 |
| 显式事务未回滚就 `close()`，重开后未提交的行仍可见（SNAPSHOT 记录的库行为） | 会话的全部结束路径都先回滚（D6、D7） |
| 附加库 `close()` 失败后实例的刷盘循环已停（D11） | 提交仍同步写盘，WAL 保全；`finish` 重试关闭；失败文案点名别名 |
| `tokio::select!` 的分支体在语句 future 仍借用输出汇时运行 | 分支体只产出枚举，处理放在 `select!` 之后（D7） |
| `tests/cli_test.rs` 单次约 136 秒 | 验证按目标分批，不在每个任务上重跑 |
| 会话结束时读线程可能阻塞在 `read` | 普通线程不阻塞进程退出（D2） |

## 7. 回滚

本变更不改页格式、伴生文件格式、锁与恢复生命周期。回滚即还原代码。回滚后 `rtsql <db>` 恢复为用法错误，`RTSQL_PROFILING` 恢复输出旧表。

## 8. 范围外观察

交接时报告，不在本变更处理：

- lib 的 `execute_in_tx` 路径不开诊断语句作用域，采集打开时显式事务内的语句没有摘要。这是 MS44 交付面的既有边界；会话路径由 D9 自行绑定，不依赖它。
- `.agents/runbooks/cli-subprocess-witnessing.md` 写「单次定向验证可用默认并行度」，项目模型 M19 现行文本要求所有测试调用都用 `--test-threads=1`。本计划按 M19 执行。
- ISS44 的处置段仍写「尚未纳入里程碑」，它引用的两份 `openspec/specs/` 规格已不在工作区。
- 项目模型 M21、M22 提到 `profiling` 模块与 `with_profiling_scope`，本变更删除后需要由 docs-maintainer 更新。
- 仓库级的 `cargo fmt --check` 与 deny clippy 在基点上都是红的（D14）。清理是独立于本变更的轻量修改；Runbook 里「三条质量门全绿」的记载对当前工具链不再成立。
