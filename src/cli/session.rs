//! CLI 长会话（ms58）：进程内多语句会话的输入、信号与主循环。
//!
//! 与终端只经四个接缝交互（design D1）：脚本化输入通道、输出汇 trait、
//! 交互标志与信号源；管道 stdin 与单元测试共用同一个循环。

use crate::dump_restore::create_table_sql;
use super::{
    execute_statement, render_error, rollback_session, AttachSession, CliStreams, ExitStatus,
    OutputKind, StatementContext, StatementFailure,
};
use crate::database::Database;
use crate::diagnostics::{Collect, DiagnosticsConfig, Module, StageTimer};
use crate::pipeline::{
    bump_schema_version, parse_stage, with_statement_summary, PlanFailure, PARSE_SQLSTATE,
};
use crate::storage::catalog::{CatalogKind, CatalogRow};
use crate::transaction::TransactionSession;
use sqlparser::dialect::GenericDialect;
use sqlparser::tokenizer::{Token, TokenWithLocation, Tokenizer};
use std::time::Duration;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

/// 读线程送入主循环的输入事件（design D2）。
pub(super) enum InputEvent {
    /// 一行原始输入（保留行内文本，结尾换行由会话循环按 D2 归一）。
    Line(String),
    /// stdin 到 EOF。
    Eof,
    /// stdin 读失败，携带错误文本。
    ReadFailed(String),
}

/// 起一个独占 stdin 的读线程，逐行送 `InputEvent`（design D2）。
///
/// 线程只在行到达或 EOF 时返回；信号不打断它（TTY 下 Ctrl-C 由终端驱动
/// 清掉未提交输入，读线程仍阻塞在 read，下一行照常送达）。会话结束时
/// 线程可能仍阻塞在 read——它是普通线程，main 返回后进程退出，不等待它。
pub(super) fn spawn_stdin_reader() -> UnboundedReceiver<InputEvent> {
    let (sender, receiver) = unbounded_channel();
    std::thread::spawn(move || read_stdin(sender));
    receiver
}

fn read_stdin(sender: UnboundedSender<InputEvent>) {
    let stdin = std::io::stdin();
    let mut line = String::new();
    loop {
        line.clear();
        match stdin.read_line(&mut line) {
            Ok(0) => {
                let _ = sender.send(InputEvent::Eof);
                return;
            }
            Ok(_) => {
                let line = std::mem::take(&mut line);
                if sender.send(InputEvent::Line(line)).is_err() {
                    return;
                }
            }
            // 信号打断的系统调用按重试处理（design D2）。
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                let _ = sender.send(InputEvent::ReadFailed(e.to_string()));
                return;
            }
        }
    }
}

/// 信号种类（design D7）。
pub(super) enum SignalKind {
    Interrupt,
    Terminate,
}

/// 信号源（design D7）：`wait` 在信号到达时返回。流关闭后永久挂起，
/// 不伪造信号。底层 `recv` 可以安全取消，`wait` 被丢弃不丢信号。
// async-trait 0.1.89 为每个 async 方法注入无消息的 `#[must_use]`，而返回的
// boxed `Future` 形态本身已被视为 must_use——双标无意义，按宏产物抑制。
#[allow(clippy::double_must_use)]
#[async_trait::async_trait]
pub(super) trait SignalSource: Send {
    async fn wait(&mut self);
}

struct OsSignalSource {
    stream: tokio::signal::unix::Signal,
}

#[async_trait::async_trait]
impl SignalSource for OsSignalSource {
    async fn wait(&mut self) {
        // 实例持有流，运行期不会关闭；防御式分支保证关闭形态也不伪造信号。
        if self.stream.recv().await.is_none() {
            std::future::pending::<()>().await;
        }
    }
}

/// 从不触发的信号源：注册失败时的替代品，默认处置仍在。
struct NeverSignal;

#[async_trait::async_trait]
impl SignalSource for NeverSignal {
    async fn wait(&mut self) {
        std::future::pending::<()>().await;
    }
}

/// 构造 OS 信号源；注册失败时返回永不触发的源（与 one-shot `sigint_future`
/// 的现状一致：不伪造信号，默认处置仍在）。
pub(super) fn os_signal(kind: SignalKind) -> Box<dyn SignalSource> {
    let sig = match kind {
        SignalKind::Interrupt => tokio::signal::unix::SignalKind::interrupt(),
        SignalKind::Terminate => tokio::signal::unix::SignalKind::terminate(),
    };
    match tokio::signal::unix::signal(sig) {
        Ok(stream) => Box::new(OsSignalSource { stream }),
        Err(_) => Box::new(NeverSignal),
    }
}

/// 语句终止判定结果（design D3）：`end` 是第一个顶层 `;` 之后的字节偏移。
pub(super) enum Boundary {
    /// 第一个顶层 `;` 之前有非空白记号。
    Statement { end: usize },
    /// 第一个顶层 `;` 之前只有空白与注释。
    Skippable { end: usize },
    /// 整个缓冲只有空白与注释，或为空。
    Blank,
    /// 有语句内容但没有顶层 `;`，或者分词器报了错而出错前没有分号。
    Open,
}

/// 语句终止判定（design D3）：只用 sqlparser 的分词器，不写文本级扫描器。
/// 方言与 `parse_sql` 相同（`GenericDialect`）。
///
/// 判定步骤：分词（出错时缓冲里保留出错前的全部记号）→ 找第一个顶层
/// `;`（之前有非空白记号则为 `Statement`，否则为 `Skippable`；分词出错时
/// 这一步照常做——分号在前一条语句里，错误属于后面的文本）→ 没有分号且
/// 没有出错时按记号是否全是空白分为 `Blank` 或 `Open` → 分词出错且之前
/// 没有分号为 `Open`（等待后续输入；EOF 时整段交给 `parse_stage`，由它
/// 报出解析错误）。
pub(super) fn split_statement(buffer: &str) -> Boundary {
    let mut tokens: Vec<TokenWithLocation> = Vec::new();
    let tokenizer_error = Tokenizer::new(&GenericDialect {}, buffer)
        .tokenize_with_location_into_buf(&mut tokens)
        .err();
    let mut semicolon: Option<(u64, u64)> = None;
    let mut saw_non_whitespace = false;
    for tok in &tokens {
        if matches!(tok.token, Token::SemiColon) {
            semicolon = Some((tok.location.line, tok.location.column));
            break;
        }
        if !matches!(tok.token, Token::Whitespace(_)) {
            saw_non_whitespace = true;
        }
    }
    if let Some((line, column)) = semicolon {
        let end =
            location_to_offset(buffer, line, column).map_or(buffer.len(), |offset| offset + 1);
        return if saw_non_whitespace {
            Boundary::Statement { end }
        } else {
            Boundary::Skippable { end }
        };
    }
    if tokenizer_error.is_some() {
        return Boundary::Open;
    }
    if tokens
        .iter()
        .all(|tok| matches!(tok.token, Token::Whitespace(_)))
    {
        Boundary::Blank
    } else {
        Boundary::Open
    }
}

/// 把分词器的行列（1 起，按字符计）换算成缓冲内的字节偏移（design D3）。
/// 行号等于已过的 `\n` 数加 1，列号等于行内已过的字符数加 1；`\n` 进入
/// 下一行第 1 列，其他字符（含 `\r` 与制表符）列号加一。
fn location_to_offset(buffer: &str, line: u64, column: u64) -> Option<usize> {
    let mut current_line: u64 = 1;
    let mut current_column: u64 = 1;
    for (offset, ch) in buffer.char_indices() {
        if current_line == line && current_column == column {
            return Some(offset);
        }
        if ch == '\n' {
            current_line += 1;
            current_column = 1;
        } else {
            current_column += 1;
        }
    }
    if current_line == line && current_column == column {
        return Some(buffer.len());
    }
    None
}

/// 语句执行与信号竞争的结果（design D7）：分支体只产出枚举值——分支体
/// 运行时语句 future 仍占用输出汇等借用，回滚与输出在 `select!` 之后处理。
enum SignalOutcome {
    /// 语句执行完成（成功或失败）。
    Done(Result<(), TextFailure>),
    /// SIGTERM 到达（两种模式同语义）。
    Term,
    /// SIGINT 到达（TTY 与非 TTY 分叉）。
    Int,
}

/// 等待臂事件（design D7 / D10）：三个分支体只产出枚举值——分支体运行时
/// 循环状态仍被借用，缓冲、回滚与输出在 `select!` 之后处理。
enum WaitEvent {
    /// SIGTERM 到达。
    Term,
    /// SIGINT 到达。
    Int,
    /// 一行输入（保留原始文本，换行归一在处理时做）。
    Line(String),
    /// stdin 到 EOF。
    Eof,
    /// stdin 读失败，携带错误文本。
    ReadFailed(String),
}

/// 元命令分派结果（design D10）：`Quit` 循环立即返回 `Success`（未提交事务
/// 由 `run_session` 的统一收口回滚并提示）；`Continue` 继续会话；`Failed`
/// 携带退出状态，由调用方按失败策略处理（TTY 渲染后继续，非 TTY 先回滚
/// 再返回）。
enum MetaOutcome {
    Quit,
    Continue,
    Failed(ExitStatus),
}

/// 会话主循环（design D6 / D7 / R7）：逐条读取以 `;` 结尾的语句并执行，
/// 事务与附加库注册跨语句保持。循环体跑到达任何退出条件即返回状态；结束
/// 回滚由 `run_session` 对所有退出路径统一收口（D6 总则：每一条退出路径在
/// 返回前，只要显式事务还开着就先回滚——失败策略与信号路径已回滚的，到这里
/// 事务已关，不重复输出提示）。返回 `(状态, 当前输出格式)`——`.mode` 可在
/// 会话中变更格式，非 TTY 的失败渲染由 `run()` 对返回状态做一次，用的是
/// 失败时刻的当前格式（S13）。参数达 10 个（design D6 的会话级通道：库、
/// 附加注册、口令、锁预算、格式、交互标志与四个接缝）——均为调用方直传的
/// 独立通道，bundling 只会引入间接层，按项目先例 allow。
#[allow(clippy::too_many_arguments)]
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
) -> (ExitStatus, OutputKind) {
    // 会话事务与语句级上下文按会话构建一次（design D4：会话级上下文贯穿
    // 语句之间）。
    let mut tx_session = TransactionSession::new();
    let mut ctx = StatementContext {
        db,
        kind,
        key,
        lock_wait,
        attach_session: &mut *attach_session,
    };
    let status = session_loop(
        &mut ctx,
        interactive,
        input,
        sigint,
        sigterm,
        &mut tx_session,
        io,
    )
    .await;
    rollback_at_exit(db, &mut tx_session, io).await;
    (status, ctx.kind)
}

/// 会话主循环体（design D6 / D7）：逐条读取以 `;` 结尾的语句并执行；失败
/// 走 D6 的失败策略（TTY 渲染后继续，非 TTY 先回滚再停止）；语句执行与
/// 等待输入期间与信号竞争（D7 两张表）。结束回滚不在本函数——见
/// `run_session` 的统一收口。
async fn session_loop(
    ctx: &mut StatementContext<'_>,
    interactive: bool,
    input: &mut UnboundedReceiver<InputEvent>,
    sigint: &mut dyn SignalSource,
    sigterm: &mut dyn SignalSource,
    tx_session: &mut TransactionSession,
    io: &mut (dyn CliStreams + Send),
) -> ExitStatus {
    // 状态（design D6）：未执行的输入、EOF 标记、语句序号（从 1 起；
    // 空白与 Skippable 输入不计数）。
    let mut buffer = String::new();
    let mut eof_seen = false;
    let mut k = 0usize;
    loop {
        match split_statement(&buffer) {
            Boundary::Statement { end } => {
                let text = buffer[..end].to_string();
                buffer.drain(..end);
                k += 1;
                // 语句执行与两个信号源竞争（design D7）：`biased` 且信号分支
                // 在前，已经排队的信号让语句在开始前就被取消。分支体只产出
                // 枚举值，回滚与输出在 `select!` 之后做。
                let outcome = tokio::select! {
                    biased;
                    _ = sigterm.wait() => SignalOutcome::Term,
                    _ = sigint.wait() => SignalOutcome::Int,
                    result = execute_text(&mut *ctx, &text, k, &mut *tx_session, &mut *io) => {
                        SignalOutcome::Done(result)
                    }
                };
                match outcome {
                    SignalOutcome::Done(Ok(())) => {}
                    SignalOutcome::Done(Err(failure)) => {
                        if let Some(status) = apply_failure_policy(
                            ctx.db,
                            &mut *tx_session,
                            ctx.kind,
                            interactive,
                            failure,
                            &mut *io,
                        )
                        .await
                        {
                            return status;
                        }
                    }
                    SignalOutcome::Term => {
                        // 回滚未提交事务后返回（两种模式同语义）；回滚失败由
                        // `rollback_session` 报告。
                        rollback_session(ctx.db, &mut *tx_session, &mut *io).await;
                        return ExitStatus::Signaled(15);
                    }
                    SignalOutcome::Int if !interactive => {
                        rollback_session(ctx.db, &mut *tx_session, &mut *io).await;
                        return ExitStatus::Signaled(2);
                    }
                    SignalOutcome::Int => {
                        // TTY：回滚未提交事务，stdout 写一个换行，stderr 提示，
                        // 回到提示符，会话继续。
                        let in_tx = rollback_session(ctx.db, &mut *tx_session, &mut *io).await;
                        let _ = io.stdout_raw("\n");
                        if in_tx {
                            io.stderr(
                                "statement interrupted; uncommitted transaction was rolled back",
                            );
                        } else {
                            io.stderr("statement interrupted");
                        }
                    }
                }
            }
            Boundary::Skippable { end } => {
                buffer.drain(..end);
            }
            Boundary::Blank if eof_seen => return ExitStatus::Success,
            Boundary::Open if eof_seen => {
                let text = std::mem::take(&mut buffer);
                k += 1;
                // 与 Statement 臂同款信号竞争（design D6：语句执行经 D7 竞争）。
                let outcome = tokio::select! {
                    biased;
                    _ = sigterm.wait() => SignalOutcome::Term,
                    _ = sigint.wait() => SignalOutcome::Int,
                    result = execute_text(&mut *ctx, &text, k, &mut *tx_session, &mut *io) => {
                        SignalOutcome::Done(result)
                    }
                };
                match outcome {
                    SignalOutcome::Done(Ok(())) => {}
                    SignalOutcome::Done(Err(failure)) => {
                        if let Some(status) = apply_failure_policy(
                            ctx.db,
                            &mut *tx_session,
                            ctx.kind,
                            interactive,
                            failure,
                            &mut *io,
                        )
                        .await
                        {
                            return status;
                        }
                    }
                    SignalOutcome::Term => {
                        rollback_session(ctx.db, &mut *tx_session, &mut *io).await;
                        return ExitStatus::Signaled(15);
                    }
                    SignalOutcome::Int if !interactive => {
                        rollback_session(ctx.db, &mut *tx_session, &mut *io).await;
                        return ExitStatus::Signaled(2);
                    }
                    SignalOutcome::Int => {
                        let in_tx = rollback_session(ctx.db, &mut *tx_session, &mut *io).await;
                        let _ = io.stdout_raw("\n");
                        if in_tx {
                            io.stderr(
                                "statement interrupted; uncommitted transaction was rolled back",
                            );
                        } else {
                            io.stderr("statement interrupted");
                        }
                    }
                }
                return ExitStatus::Success;
            }
            boundary @ (Boundary::Blank | Boundary::Open) => {
                // 交互时在等待输入前写提示符：缓冲是 Open 用续行形态，
                // 否则用主提示符（design D6）。非交互不写。
                if interactive {
                    let prompt = if matches!(boundary, Boundary::Open) {
                        "   -> "
                    } else {
                        "rtsql> "
                    };
                    if let Err(e) = io.stdout_raw(prompt) {
                        return ExitStatus::General(e);
                    }
                }
                // 三个分支体只产出枚举值（design D7 / D10），缓冲、回滚、
                // 元命令分派与输出都在 `select!` 之后处理。
                let event = tokio::select! {
                    biased;
                    _ = sigterm.wait() => WaitEvent::Term,
                    _ = sigint.wait() => WaitEvent::Int,
                    event = input.recv() => match event {
                        Some(InputEvent::Line(line)) => WaitEvent::Line(line),
                        Some(InputEvent::Eof) | None => WaitEvent::Eof,
                        Some(InputEvent::ReadFailed(e)) => WaitEvent::ReadFailed(e),
                    },
                };
                match event {
                    WaitEvent::Term => {
                        // 等待输入期间的 SIGTERM：回滚未提交事务后返回。
                        rollback_session(ctx.db, &mut *tx_session, &mut *io).await;
                        return ExitStatus::Signaled(15);
                    }
                    WaitEvent::Int if !interactive => {
                        rollback_session(ctx.db, &mut *tx_session, &mut *io).await;
                        return ExitStatus::Signaled(2);
                    }
                    WaitEvent::Int => {
                        // TTY：清空缓冲（正在进行的多行语句作废），写一个
                        // 换行，下一轮重新输出提示符，会话继续。
                        buffer.clear();
                        let _ = io.stdout_raw("\n");
                    }
                    WaitEvent::Eof => eof_seen = true,
                    WaitEvent::ReadFailed(e) => {
                        return ExitStatus::General(format!("failed to read stdin: {e}"))
                    }
                    WaitEvent::Line(line) => {
                        // 去掉一个结尾 `\n`、再去掉一个结尾 `\r`（design D2）。
                        let line = line.strip_suffix('\n').unwrap_or(&line);
                        let line = line.strip_suffix('\r').unwrap_or(line);
                        // 元命令（design D10）：这一轮缓冲为 Blank 且该行去掉
                        // 前导空白后以 `.` 开头时，整行是元命令——不进缓冲、
                        // 不计数，分派不与信号竞争。其余情况压入缓冲后补一
                        // 个 `\n`。
                        if matches!(boundary, Boundary::Blank) && line.trim_start().starts_with('.')
                        {
                            match run_meta_command(&mut *ctx, line, &mut *tx_session, &mut *io)
                                .await
                            {
                                MetaOutcome::Quit => return ExitStatus::Success,
                                MetaOutcome::Continue => {}
                                MetaOutcome::Failed(status) => {
                                    if interactive {
                                        render_error(io, ctx.kind, &status);
                                    } else {
                                        // 非 TTY：先回滚再返回该状态；渲染由
                                        // run() 对返回状态做一次。
                                        rollback_session(ctx.db, &mut *tx_session, &mut *io).await;
                                        return status;
                                    }
                                }
                            }
                        } else {
                            buffer.push_str(line);
                            buffer.push('\n');
                        }
                    }
                }
            }
        }
    }
}

/// 一条文本的失败（design D6）：解析错误不套语句定位；语句失败携带序号与
/// 显示文本，由失败策略包装。会话自写文案构造，不改 one-shot 的
/// `sql_failure_message`。
enum TextFailure {
    /// `parse_stage` 的类型化解析失败（message 含单层 `Parse error:` 前缀，
    /// MS67 起携 SQLSTATE 分类）。
    Parse(PlanFailure),
    Statement {
        k: usize,
        statement_text: String,
        failure: StatementFailure,
    },
}

/// 会话失败文案（design D6 / A3）：`statement {k} failed: {错误}; statement: {显示}`，
/// 显示超过 200 字符截断并加 `...`；非 TTY 且 `k > 1` 时追加前序语句说明。
/// 文案形状与 one-shot 的 `sql_failure_message` 相同，但它是会话自己的构造
/// （one-shot 的不改）。
fn session_failure_message(
    k: usize,
    error: &str,
    statement_text: &str,
    interactive: bool,
    in_transaction: bool,
) -> String {
    let mut display = statement_text.to_string();
    if display.chars().count() > 200 {
        display = format!("{}...", display.chars().take(200).collect::<String>());
    }
    let mut message = format!("statement {k} failed: {error}; statement: {display}");
    if !interactive && k > 1 {
        if in_transaction {
            message.push_str(
                "; previous statement(s) were not committed (rolled back with the transaction)",
            );
        } else {
            message.push_str("; previous statement(s) were committed");
        }
    }
    message
}

/// 失败策略（design D6 / R6）：非 TTY 先回滚会话事务（回滚自身失败经
/// `rollback_session` 报告），返回该失败的退出状态——渲染由 `run()` 的
/// `render_error` 单次承担（design D6 的字面序列「先回滚再渲染再返回」
/// 会与 `run()` 对返回状态的渲染叠加成两行，S8/T5 要求 stderr 恰一行；
/// 两种模式的错误都经同一个 `render_error` 函数，各恰一次）。TTY 渲染后
/// 继续，显式事务保持打开（返回 `None` 表示继续）。退出码分类与 one-shot
/// 相同：SQL 3、锁 4、密钥 5、其余 1。解析错误保持 `Parse error: …`
/// （不套语句定位）。
async fn apply_failure_policy(
    db: &Database,
    tx_session: &mut TransactionSession,
    kind: OutputKind,
    interactive: bool,
    failure: TextFailure,
    io: &mut (dyn CliStreams + Send),
) -> Option<ExitStatus> {
    let in_tx = if interactive {
        false
    } else {
        rollback_session(db, tx_session, io).await
    };
    let status =
        match failure {
            // parse 类失败（42601）维持无 SQLSTATE 渲染（ISS11）；能力点名等
            // 其余分类携 SQLSTATE（MS67，与 one-shot 漏斗同合同）。
            TextFailure::Parse(f) => ExitStatus::Sql(
                f.message,
                if f.sqlstate == PARSE_SQLSTATE {
                    None
                } else {
                    Some(f.sqlstate.to_string())
                },
            ),
            TextFailure::Statement {
                k,
                statement_text,
                failure,
            } => match failure {
                StatementFailure::Sql(text, sqlstate) => ExitStatus::Sql(
                    session_failure_message(k, &text, &statement_text, interactive, in_tx),
                    sqlstate,
                ),
                StatementFailure::Locked(text) => ExitStatus::Locked(session_failure_message(
                    k,
                    &text,
                    &statement_text,
                    interactive,
                    in_tx,
                )),
                StatementFailure::InvalidKey(text) => ExitStatus::InvalidKey(
                    session_failure_message(k, &text, &statement_text, interactive, in_tx),
                ),
                StatementFailure::Output(e) => ExitStatus::General(e),
            },
        };
    if interactive {
        render_error(io, kind, &status);
        None
    } else {
        Some(status)
    }
}

/// 结束回滚（design D6 / R7）：EOF 结束时事务仍开着就回滚，成功输出
/// `uncommitted transaction was rolled back at exit`，失败输出
/// `uncommitted transaction rollback failed: {e}`，退出码仍为 0。
async fn rollback_at_exit(
    db: &Database,
    tx_session: &mut TransactionSession,
    io: &mut (dyn CliStreams + Send),
) {
    if tx_session.is_active() {
        match tx_session.rollback(db).await {
            Ok(()) => io.stderr("uncommitted transaction was rolled back at exit"),
            Err(e) => io.stderr(&format!("uncommitted transaction rollback failed: {e}")),
        }
    }
}

/// `.help` 的 8 行（design D10）。`.timer` 与 `.detach` 随 T8 / T9 落地，
/// 帮助里先列出。
const HELP_LINES: [&str; 8] = [
    ".detach NAME       Detach an attached database",
    ".databases         List the main and attached databases",
    ".help              Show this help",
    ".mode NAME         Set the output format: table, json, csv or tsv",
    ".quit              Leave the session",
    ".schema [NAME]     Show CREATE TABLE statements, for one table if NAME is given",
    ".tables            List tables of the main and attached databases",
    ".timer on|off      Print stage timing of each statement on stderr",
];

/// 元命令（design D10 / R9 / R11）：整行去首尾空白得到命令名与按空白切分
/// 的参数。用法错误统一为一条文案；状态类错误都是 `General`。失败策略由
/// 调用方处理（TTY 渲染后继续，非 TTY 先回滚再返回）。
async fn run_meta_command(
    ctx: &mut StatementContext<'_>,
    line: &str,
    tx_session: &mut TransactionSession,
    io: &mut (dyn CliStreams + Send),
) -> MetaOutcome {
    let trimmed = line.trim();
    let mut parts = trimmed.split_whitespace();
    let name = parts.next().unwrap_or("");
    let args: Vec<&str> = parts.collect();
    match (name, args.as_slice()) {
        (".quit", []) => MetaOutcome::Quit,
        (".help", []) => match write_help_lines(io) {
            Ok(()) => MetaOutcome::Continue,
            Err(e) => MetaOutcome::Failed(ExitStatus::General(e)),
        },
        (".mode", [name]) => {
            let kind = match *name {
                "table" => OutputKind::Table,
                "json" => OutputKind::Json,
                "csv" => OutputKind::Csv,
                "tsv" => OutputKind::Tsv,
                _ => return meta_usage_error(trimmed),
            };
            ctx.kind = kind;
            MetaOutcome::Continue
        }
        (".tables", []) => match meta_list_tables(ctx, io).await {
            Ok(()) => MetaOutcome::Continue,
            Err(status) => MetaOutcome::Failed(status),
        },
        (".schema", []) | (".schema", [_]) => {
            match meta_schema(ctx, args.first().copied(), io).await {
                Ok(()) => MetaOutcome::Continue,
                Err(status) => MetaOutcome::Failed(status),
            }
        }
        (".databases", []) => match meta_list_databases(ctx, io) {
            Ok(()) => MetaOutcome::Continue,
            Err(status) => MetaOutcome::Failed(status),
        },
        (".timer", [state]) => {
            let config = match *state {
                "on" => DiagnosticsConfig {
                    collect: Collect {
                        stats: true,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                "off" => DiagnosticsConfig::default(),
                _ => return meta_usage_error(trimmed),
            };
            // 只配置主库（design D9 / A8）。
            ctx.db.set_diagnostics(config);
            MetaOutcome::Continue
        }
        (".detach", [alias]) => {
            // 别名按小写匹配，与 ATTACH 注册一致（design D11）。
            let alias = alias.to_lowercase();
            // 显式事务进行中拒绝：不做别的，事务与注册都不动（design D11）。
            if tx_session.is_active() {
                return MetaOutcome::Failed(ExitStatus::General(format!(
                    "cannot detach '{alias}' while a transaction is in progress; commit or roll back first"
                )));
            }
            let Some(db) = ctx.attach_session.dbs.remove(&alias) else {
                return MetaOutcome::Failed(ExitStatus::General(format!(
                    "attach alias '{alias}' is not registered in this session"
                )));
            };
            match db.close().await {
                Ok(()) => {
                    // 别名复用可能指向另一个文件：旧的 `别名.表` 统计不该
                    // 留给新库，清计划缓存与会话统计（design D11）。
                    bump_schema_version(ctx.db);
                    MetaOutcome::Continue
                }
                Err(e) => {
                    // 实例放回注册表，别名保持注册（design D11 / A7）。
                    ctx.attach_session.dbs.insert(alias.clone(), db);
                    MetaOutcome::Failed(ExitStatus::General(format!(
                        "close failed: attached database '{alias}': {e}"
                    )))
                }
            }
        }
        // 其余未知命令按用法错误。
        _ => meta_usage_error(trimmed),
    }
}

/// 用法错误（design D10）：统一文案，状态 `General`。
fn meta_usage_error(trimmed: &str) -> MetaOutcome {
    MetaOutcome::Failed(ExitStatus::General(format!(
        "unknown command or invalid arguments: '{trimmed}'; enter .help for help"
    )))
}

/// `.help`：向 stdout 写 8 行。
fn write_help_lines(io: &mut (dyn CliStreams + Send)) -> Result<(), String> {
    for line in HELP_LINES {
        io.stdout(line)?;
    }
    Ok(())
}

/// 向 stdout 写一行；写入失败按元命令失败处理（状态 `General`）。
fn emit_meta_line(io: &mut (dyn CliStreams + Send), line: &str) -> Result<(), ExitStatus> {
    io.stdout(line).map_err(ExitStatus::General)
}

/// 附加库别名按字典序（design D10：`.tables` / `.schema` / `.databases`
/// 的附加库顺序）。
fn sorted_attach_aliases(ctx: &StatementContext<'_>) -> Vec<String> {
    let mut aliases: Vec<String> = ctx.attach_session.dbs.keys().cloned().collect();
    aliases.sort();
    aliases
}

/// `.tables`（design D10 / S14）：主库用户表按 catalog 顺序每行一个；然后
/// 按别名字典序，每个附加库的用户表写作 `别名.表名`。视图不列。
async fn meta_list_tables(
    ctx: &StatementContext<'_>,
    io: &mut (dyn CliStreams + Send),
) -> Result<(), ExitStatus> {
    emit_user_tables(ctx.db, "", io).await?;
    for alias in sorted_attach_aliases(ctx) {
        let db = &ctx.attach_session.dbs[&alias];
        emit_user_tables(db, &alias, io).await?;
    }
    Ok(())
}

/// 一个库的用户表逐行输出；带别名时写作 `别名.表名`。目录扫描或 stdout
/// 写入失败按元命令失败处理。
async fn emit_user_tables(
    db: &Database,
    alias: &str,
    io: &mut (dyn CliStreams + Send),
) -> Result<(), ExitStatus> {
    let rows = scan_user_table_rows(db)
        .await
        .map_err(|e| ExitStatus::General(format!("failed to scan catalog: {e}")))?;
    for row in &rows {
        let line = if alias.is_empty() {
            row.table_name.clone()
        } else {
            format!("{alias}.{}", row.table_name)
        };
        emit_meta_line(io, &line)?;
    }
    Ok(())
}

/// `.schema`（design D10 / S14）：不带参数输出主库与各附加库（按别名字典序）
/// 全部用户表的 DDL，每表一行；带参数只输出该表——`别名.表名` 取附加库里
/// 的表，否则取主库的表。DDL 复用核心 `dump_restore::create_table_sql`
/// （MS66 Iteration 004 T16 下沉），与 `rtsql schema` 的输出逐字相同，末尾带分号。
async fn meta_schema(
    ctx: &StatementContext<'_>,
    name: Option<&str>,
    io: &mut (dyn CliStreams + Send),
) -> Result<(), ExitStatus> {
    match name {
        None => {
            emit_user_table_ddl(ctx.db, io).await?;
            for alias in sorted_attach_aliases(ctx) {
                let db = &ctx.attach_session.dbs[&alias];
                emit_user_table_ddl(db, io).await?;
            }
        }
        Some(name) => {
            let (db, table) = match name.split_once('.') {
                Some((alias, table)) => match ctx.attach_session.dbs.get(&alias.to_lowercase()) {
                    Some(db) => (&**db, table),
                    None => (ctx.db, name),
                },
                None => (ctx.db, name),
            };
            match table_ddl_by_name(db, table).await {
                Ok(Some(ddl)) => emit_meta_line(io, &ddl)?,
                Ok(None) => {
                    return Err(ExitStatus::General(format!("no such table: {name}")));
                }
                Err(e) => {
                    return Err(ExitStatus::General(format!("failed to scan catalog: {e}")));
                }
            }
        }
    }
    Ok(())
}

/// `.databases`（design D10 / S14）：第一行 `main <主库路径>`；然后按别名
/// 字典序，每行 `<别名> <路径>`。内存库路径为 `:memory:`（`Database::path`）。
fn meta_list_databases(
    ctx: &StatementContext<'_>,
    io: &mut (dyn CliStreams + Send),
) -> Result<(), ExitStatus> {
    emit_meta_line(io, &format!("main {}", ctx.db.path().display()))?;
    for alias in sorted_attach_aliases(ctx) {
        let db = &ctx.attach_session.dbs[&alias];
        emit_meta_line(io, &format!("{alias} {}", db.path().display()))?;
    }
    Ok(())
}

/// 一个库的用户表行（视图不列），按 catalog 顺序。目录扫描失败原样上抛。
async fn scan_user_table_rows(db: &Database) -> Result<Vec<CatalogRow>, String> {
    let catalog = db.table_manager.catalog();
    let tables = catalog.scan_tables().await.map_err(|e| e.to_string())?;
    Ok(tables
        .into_iter()
        .filter(|row| row.kind == CatalogKind::Table)
        .collect())
}

/// 一行的 CREATE TABLE DDL：列按 `column_index` 升序（与 `rtsql schema`
/// 的枚举方式一致）。
async fn table_ddl_for_row(db: &Database, row: &CatalogRow) -> Result<String, String> {
    let catalog = db.table_manager.catalog();
    let mut columns = catalog
        .scan_columns(&row.table_name)
        .await
        .map_err(|e| e.to_string())?;
    columns.sort_by_key(|col| col.column_index);
    // MS65 Iter001（T7/D12）：FK 渲染父列名解析表——单表 DDL 面按该行 FK
    // 的父表清单构建（无 FK 行零扫描）。
    let parent_columns = crate::dump_restore::fk_parent_column_names(catalog, std::slice::from_ref(row))
        .await
        .map_err(|e| e.to_string())?;
    Ok(create_table_sql(row, &columns, &parent_columns))
}

/// 一个库全部用户表的 DDL，按 catalog 顺序，每表一行。
async fn emit_user_table_ddl(
    db: &Database,
    io: &mut (dyn CliStreams + Send),
) -> Result<(), ExitStatus> {
    let rows = scan_user_table_rows(db)
        .await
        .map_err(|e| ExitStatus::General(format!("failed to scan catalog: {e}")))?;
    for row in &rows {
        let ddl = table_ddl_for_row(db, row)
            .await
            .map_err(|e| ExitStatus::General(format!("failed to scan catalog: {e}")))?;
        emit_meta_line(io, &ddl)?;
    }
    Ok(())
}

/// `.schema NAME`：单表 DDL；表不存在或不是用户表时 `None`。
async fn table_ddl_by_name(db: &Database, table: &str) -> Result<Option<String>, String> {
    let rows = scan_user_table_rows(db).await?;
    let Some(row) = rows.iter().find(|row| row.table_name == table) else {
        return Ok(None);
    };
    table_ddl_for_row(db, row).await.map(Some)
}

/// 一条文本的执行（design D6 / D9）：整体包在 `with_statement_summary` 里
/// 采集会话诊断；先 `parse_stage`（parse 阶段计时），成功后对每条语句经
/// 共用的 `execute_statement` 执行，把各语句「是否经过语句管道」的或运算
/// 作为闭包结果。会话里一条文本最多一条语句。
async fn execute_text(
    ctx: &mut StatementContext<'_>,
    text: &str,
    k: usize,
    tx_session: &mut TransactionSession,
    io: &mut (dyn CliStreams + Send),
) -> Result<(), TextFailure> {
    // 传给 `with_statement_summary` 的 `&Database` 先从 `ctx.db` 复制出来，
    // 不在闭包存活期间再借用 `ctx`（Implementation Guidance）。
    let db = ctx.db;
    with_statement_summary(db, text, async {
        let parse_timer = StageTimer::start(Module::Pipeline, "parse");
        let parsed = parse_stage(text).await;
        parse_timer.finish("parse");
        let statements = match parsed {
            Ok(statements) => statements,
            Err(f) => return Err(TextFailure::Parse(f)),
        };
        let mut through_pipeline = false;
        for stmt in &statements {
            let statement_text = stmt.to_string();
            match execute_statement(&mut *ctx, stmt, tx_session, &mut *io).await {
                Ok(through) => through_pipeline |= through,
                Err(failure) => {
                    return Err(TextFailure::Statement {
                        k,
                        statement_text,
                        failure,
                    });
                }
            }
        }
        Ok(through_pipeline)
    })
    .await
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tempfile::TempDir;

    /// 通道信号源（design D7 的单元测试实现）：`send(())` 即一次信号。
    struct ReceiverSource {
        rx: UnboundedReceiver<()>,
    }

    #[async_trait::async_trait]
    impl SignalSource for ReceiverSource {
        async fn wait(&mut self) {
            if self.rx.recv().await.is_none() {
                std::future::pending::<()>().await;
            }
        }
    }

    /// 共享内存输出汇（design D1/D5 的单元测试实现）。
    #[derive(Clone, Default)]
    struct SharedStreams {
        stdout: Arc<Mutex<String>>,
        stderr: Arc<Mutex<String>>,
    }

    impl SharedStreams {
        fn stdout_text(&self) -> String {
            self.stdout.lock().unwrap().clone()
        }
        fn stderr_text(&self) -> String {
            self.stderr.lock().unwrap().clone()
        }
    }

    impl CliStreams for SharedStreams {
        fn stdout(&mut self, text: &str) -> Result<(), String> {
            let mut out = self.stdout.lock().unwrap();
            out.push_str(text);
            out.push('\n');
            Ok(())
        }
        fn stdout_raw(&mut self, text: &str) -> Result<(), String> {
            self.stdout.lock().unwrap().push_str(text);
            Ok(())
        }
        fn stderr(&mut self, message: &str) {
            let mut err = self.stderr.lock().unwrap();
            err.push_str(message);
            err.push('\n');
        }
    }

    fn channel_source() -> (UnboundedSender<()>, ReceiverSource) {
        let (tx, rx) = unbounded_channel();
        (tx, ReceiverSource { rx })
    }

    /// 提示符写入失败的输出汇：`stdout_raw` 从第 3 次调用起返回 Err——
    /// 两次成功恰好让 BEGIN 与 INSERT 都进入事务，失败时事务仍开着。
    #[derive(Default)]
    struct FailRawAfterTwo {
        inner: SharedStreams,
        raw_calls: usize,
    }

    impl CliStreams for FailRawAfterTwo {
        fn stdout(&mut self, text: &str) -> Result<(), String> {
            self.inner.stdout(text)
        }
        fn stdout_raw(&mut self, text: &str) -> Result<(), String> {
            self.raw_calls += 1;
            if self.raw_calls >= 3 {
                return Err("write to stdout failed: broken".to_string());
            }
            self.inner.stdout_raw(text)
        }
        fn stderr(&mut self, message: &str) {
            self.inner.stderr(message)
        }
    }

    /// 输入全是空白与注释行：读到 EOF 返回 `Success`，无输出。这些行在
    /// 主循环里不产生输出，测试在 T3 改造主循环后保持有效。
    #[tokio::test]
    async fn skeleton_reads_to_eof_without_output() {
        let db = Database::open_in_memory().await.unwrap();
        let (_int_tx, mut sigint) = channel_source();
        let (_term_tx, mut sigterm) = channel_source();
        let (input_tx, mut input) = unbounded_channel();
        let mut attach = AttachSession::default();
        let mut io = SharedStreams::default();

        input_tx
            .send(InputEvent::Line("-- note".to_string()))
            .unwrap();
        input_tx.send(InputEvent::Line(String::new())).unwrap();
        input_tx.send(InputEvent::Eof).unwrap();

        let (status, _) = run_session(
            &db,
            &mut attach,
            None,
            None,
            OutputKind::Json,
            false,
            &mut input,
            &mut sigint,
            &mut sigterm,
            &mut io,
        )
        .await;

        assert!(matches!(status, ExitStatus::Success), "expected Success");
        assert_eq!(io.stdout_text(), "");
        assert_eq!(io.stderr_text(), "");
    }

    /// 预先投入的信号在等待输入时被消费：SIGINT → `Signaled(2)`，SIGTERM →
    /// `Signaled(15)`。
    #[tokio::test]
    async fn skeleton_returns_signaled_for_pending_signal() {
        let db = Database::open_in_memory().await.unwrap();
        let mut io = SharedStreams::default();
        let mut attach = AttachSession::default();

        let (int_tx, mut sigint) = channel_source();
        let (_term_tx, mut sigterm) = channel_source();
        let (input_tx, mut input) = unbounded_channel();
        int_tx.send(()).unwrap();
        let (status, _) = run_session(
            &db,
            &mut attach,
            None,
            None,
            OutputKind::Json,
            false,
            &mut input,
            &mut sigint,
            &mut sigterm,
            &mut io,
        )
        .await;
        assert!(
            matches!(status, ExitStatus::Signaled(2)),
            "SIGINT must map to Signaled(2)"
        );
        drop(input_tx);

        let (_int_tx, mut sigint) = channel_source();
        let (term_tx, mut sigterm) = channel_source();
        let (_, mut input) = unbounded_channel();
        term_tx.send(()).unwrap();
        let (status, _) = run_session(
            &db,
            &mut attach,
            None,
            None,
            OutputKind::Json,
            false,
            &mut input,
            &mut sigint,
            &mut sigterm,
            &mut io,
        )
        .await;
        assert!(
            matches!(status, ExitStatus::Signaled(15)),
            "SIGTERM must map to Signaled(15)"
        );
    }

    /// TTY 出错继续（S9）：失败渲染 stderr 一条错误，显式事务保持打开，
    /// 后续语句照常执行，返回 `Success`。
    #[tokio::test]
    async fn interactive_continues_after_failure() {
        let db = Database::open_in_memory().await.unwrap();
        db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY)")
            .await
            .unwrap();
        db.execute_sql("INSERT INTO t VALUES (1)").await.unwrap();

        let (_int_tx, mut sigint) = channel_source();
        let (_term_tx, mut sigterm) = channel_source();
        let (input_tx, mut input) = unbounded_channel();
        let mut attach = AttachSession::default();
        let mut io = SharedStreams::default();
        for line in [
            "BEGIN;",
            "INSERT INTO t VALUES (1);",
            "INSERT INTO t VALUES (5);",
            "COMMIT;",
            "SELECT count(*) FROM t;",
        ] {
            input_tx.send(InputEvent::Line(line.to_string())).unwrap();
        }
        input_tx.send(InputEvent::Eof).unwrap();

        let (status, _) = run_session(
            &db,
            &mut attach,
            None,
            None,
            OutputKind::Json,
            true,
            &mut input,
            &mut sigint,
            &mut sigterm,
            &mut io,
        )
        .await;
        assert!(matches!(status, ExitStatus::Success), "expected Success");
        assert_eq!(
            io.stderr_text().lines().count(),
            1,
            "stderr: {:?}",
            io.stderr_text()
        );
        assert!(
            io.stderr_text().contains("statement 2 failed"),
            "stderr: {:?}",
            io.stderr_text()
        );
        assert!(
            io.stdout_text().contains("\"rows\":[[2]]"),
            "stdout: {:?}",
            io.stdout_text()
        );
    }

    /// TTY 失败后显式事务保持打开（S9）：出错语句之后的 ROLLBACK 生效，
    /// 行数不变。
    #[tokio::test]
    async fn interactive_keeps_transaction_open_after_failure() {
        let db = Database::open_in_memory().await.unwrap();
        db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY)")
            .await
            .unwrap();
        db.execute_sql("INSERT INTO t VALUES (7)").await.unwrap();

        let (_int_tx, mut sigint) = channel_source();
        let (_term_tx, mut sigterm) = channel_source();
        let (input_tx, mut input) = unbounded_channel();
        let mut attach = AttachSession::default();
        let mut io = SharedStreams::default();
        for line in [
            "BEGIN;",
            "INSERT INTO nosuch VALUES (1);",
            "ROLLBACK;",
            "SELECT count(*) FROM t;",
        ] {
            input_tx.send(InputEvent::Line(line.to_string())).unwrap();
        }
        input_tx.send(InputEvent::Eof).unwrap();

        let (status, _) = run_session(
            &db,
            &mut attach,
            None,
            None,
            OutputKind::Json,
            true,
            &mut input,
            &mut sigint,
            &mut sigterm,
            &mut io,
        )
        .await;
        assert!(matches!(status, ExitStatus::Success), "expected Success");
        assert_eq!(
            io.stderr_text().lines().count(),
            1,
            "stderr: {:?}",
            io.stderr_text()
        );
        assert!(
            io.stdout_text().contains("\"rows\":[[1]]"),
            "stdout: {:?}",
            io.stdout_text()
        );
    }

    /// S11：TTY 的 SIGINT 中断执行中的语句并回滚事务——ATTACH 等锁期间
    /// 信号到达，语句被取消，事务回滚，会话继续。
    #[tokio::test]
    async fn interactive_sigint_interrupts_statement_and_rolls_back() {
        let db = Database::open_in_memory().await.unwrap();
        db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY)")
            .await
            .unwrap();
        db.execute_sql("INSERT INTO t VALUES (1)").await.unwrap();
        // 附加目标被测试进程持锁：ATTACH 以 3 秒预算等锁。
        let dir = TempDir::new().unwrap();
        let locked_path = dir.path().join("locked.db");
        let holder = Database::open(&locked_path).await.unwrap();

        let (input_tx, mut input) = unbounded_channel();
        let (int_tx, mut sigint) = channel_source();
        let (_term_tx, mut sigterm) = channel_source();
        let mut attach = AttachSession::default();
        let mut io = SharedStreams::default();
        for line in [
            "BEGIN;".to_string(),
            "INSERT INTO t VALUES (2);".to_string(),
            format!("ATTACH '{}' AS x;", locked_path.display()),
            "SELECT count(*) FROM t;".to_string(),
        ] {
            input_tx.send(InputEvent::Line(line)).unwrap();
        }
        input_tx.send(InputEvent::Eof).unwrap();
        // 300 毫秒后投入 SIGINT：此时 ATTACH 已进入等锁（先例
        // busy_timeout_test 的 500 毫秒锚点）。
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let _ = int_tx.send(());
        });

        let (status, _) = run_session(
            &db,
            &mut attach,
            None,
            Some(Duration::from_secs(3)),
            OutputKind::Json,
            true,
            &mut input,
            &mut sigint,
            &mut sigterm,
            &mut io,
        )
        .await;
        assert!(matches!(status, ExitStatus::Success), "expected Success");
        assert!(
            io.stderr_text()
                .contains("statement interrupted; uncommitted transaction was rolled back"),
            "stderr: {:?}",
            io.stderr_text()
        );
        // 事务已回滚：count 查询只看到原有 1 行。
        assert_eq!(
            io.stdout_text().matches("\"rows\":[[1]]").count(),
            1,
            "stdout: {:?}",
            io.stdout_text()
        );
        assert!(attach.dbs.is_empty(), "cancelled ATTACH must not register");
        drop(holder);
    }

    /// S11：TTY 等待输入期间的 SIGINT 清空缓冲、写一个换行，会话继续。
    #[tokio::test]
    async fn interactive_sigint_clears_pending_input() {
        let db = Database::open_in_memory().await.unwrap();
        db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY)")
            .await
            .unwrap();
        db.execute_sql("INSERT INTO t VALUES (7)").await.unwrap();

        let (input_tx, mut input) = unbounded_channel();
        let (int_tx, mut sigint) = channel_source();
        let (_term_tx, mut sigterm) = channel_source();
        let mut attach = AttachSession::default();
        let mut io = SharedStreams::default();
        input_tx
            .send(InputEvent::Line("SELECT".to_string()))
            .unwrap();
        // 信号投入之后再送完整语句与 EOF：保证信号在 `SELECT` 行仍留在
        // 缓冲时到达（事件同时排队会让 EOF 先于信号被消费）。
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let _ = int_tx.send(());
            let _ = input_tx.send(InputEvent::Line("SELECT id FROM t;".to_string()));
            let _ = input_tx.send(InputEvent::Eof);
        });

        let (status, _) = run_session(
            &db,
            &mut attach,
            None,
            None,
            OutputKind::Json,
            true,
            &mut input,
            &mut sigint,
            &mut sigterm,
            &mut io,
        )
        .await;
        assert!(matches!(status, ExitStatus::Success), "expected Success");
        let stdout = io.stdout_text();
        assert!(stdout.starts_with("rtsql> "), "stdout: {stdout:?}");
        assert_eq!(stdout.matches("   -> ").count(), 1, "stdout: {stdout:?}");
        assert!(stdout.contains("\"rows\":[[7]]"), "stdout: {stdout:?}");
        assert_eq!(io.stderr_text(), "", "stderr: {:?}", io.stderr_text());
    }

    /// S12：非 TTY 的 SIGTERM 在语句执行期间到达——回滚事务后返回
    /// `Signaled(15)`，重开后看不到被取消语句的写入。
    #[tokio::test]
    async fn non_interactive_sigterm_during_statement_rolls_back() {
        use crate::executor::Value;
        use crate::result::SqlOutcome;

        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("app.db");
        let db = Database::open(&db_path).await.unwrap();
        db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY)")
            .await
            .unwrap();
        db.execute_sql("INSERT INTO t VALUES (1)").await.unwrap();
        // 附加目标被测试进程持锁：ATTACH 以 3 秒预算等锁。
        let locked_path = dir.path().join("locked.db");
        let holder = Database::open(&locked_path).await.unwrap();

        let (input_tx, mut input) = unbounded_channel();
        let (_int_tx, mut sigint) = channel_source();
        let (term_tx, mut sigterm) = channel_source();
        let mut attach = AttachSession::default();
        let mut io = SharedStreams::default();
        for line in [
            "BEGIN;".to_string(),
            "INSERT INTO t VALUES (2);".to_string(),
            format!("ATTACH '{}' AS x;", locked_path.display()),
        ] {
            input_tx.send(InputEvent::Line(line)).unwrap();
        }
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let _ = term_tx.send(());
        });

        let (status, _) = run_session(
            &db,
            &mut attach,
            None,
            Some(Duration::from_secs(3)),
            OutputKind::Json,
            false,
            &mut input,
            &mut sigint,
            &mut sigterm,
            &mut io,
        )
        .await;
        assert!(
            matches!(status, ExitStatus::Signaled(15)),
            "expected Signaled(15)"
        );
        // 会话返回后 close 再重开：t 的行数仍是 1（advisory 锁随 Database
        // 对象存活，close 后须 drop 才释放）。
        db.close().await.unwrap();
        drop(db);
        drop(holder);
        let reopened = Database::open(&db_path).await.unwrap();
        match reopened
            .execute_sql("SELECT count(*) FROM t")
            .await
            .unwrap()
        {
            SqlOutcome::Rows { rows, .. } => {
                assert_eq!(rows[0][0], Value::Int(1), "rolled-back insert must be gone")
            }
            other => panic!("count failed: {other:?}"),
        }
        reopened.close().await.unwrap();
    }

    /// stdin 读失败映射为 `General`，文案点名失败原因。
    #[tokio::test]
    async fn read_failure_returns_general() {
        let db = Database::open_in_memory().await.unwrap();
        let (_int_tx, mut sigint) = channel_source();
        let (_term_tx, mut sigterm) = channel_source();
        let (input_tx, mut input) = unbounded_channel();
        let mut attach = AttachSession::default();
        let mut io = SharedStreams::default();

        input_tx
            .send(InputEvent::ReadFailed("device unavailable".to_string()))
            .unwrap();
        let (status, _) = run_session(
            &db,
            &mut attach,
            None,
            None,
            OutputKind::Json,
            false,
            &mut input,
            &mut sigint,
            &mut sigterm,
            &mut io,
        )
        .await;

        assert!(
            matches!(&status, ExitStatus::General(m) if m == "failed to read stdin: device unavailable"),
            "expected General naming the read failure"
        );
        assert_eq!(io.stderr_text(), "", "no output expected");
    }

    /// 交互时在等待输入前写提示符：缓冲是 Open 用 `   -> `，否则用
    /// `rtsql> `（design D6）。同样的输入在非交互下没有提示符。
    #[tokio::test]
    async fn interactive_prompts_are_written() {
        let db = Database::open_in_memory().await.unwrap();
        db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY)")
            .await
            .unwrap();
        db.execute_sql("INSERT INTO t VALUES (7)").await.unwrap();

        let (_int_tx, mut sigint) = channel_source();
        let (_term_tx, mut sigterm) = channel_source();
        let (input_tx, mut input) = unbounded_channel();
        let mut attach = AttachSession::default();
        let mut io = SharedStreams::default();
        input_tx
            .send(InputEvent::Line("SELECT id FROM".to_string()))
            .unwrap();
        input_tx.send(InputEvent::Line("t;".to_string())).unwrap();
        input_tx.send(InputEvent::Eof).unwrap();

        let (status, _) = run_session(
            &db,
            &mut attach,
            None,
            None,
            OutputKind::Json,
            true,
            &mut input,
            &mut sigint,
            &mut sigterm,
            &mut io,
        )
        .await;
        assert!(matches!(status, ExitStatus::Success), "expected Success");
        let stdout = io.stdout_text();
        assert!(stdout.starts_with("rtsql>    -> {"), "stdout: {stdout:?}");
        assert!(stdout.contains("\"rows\":[[7]]"), "stdout: {stdout:?}");

        // 非交互：同样的输入没有提示符。
        let (_int_tx, mut sigint) = channel_source();
        let (_term_tx, mut sigterm) = channel_source();
        let (input_tx, mut input) = unbounded_channel();
        let mut attach = AttachSession::default();
        let mut io = SharedStreams::default();
        input_tx
            .send(InputEvent::Line("SELECT id FROM".to_string()))
            .unwrap();
        input_tx.send(InputEvent::Line("t;".to_string())).unwrap();
        input_tx.send(InputEvent::Eof).unwrap();

        let (status, _) = run_session(
            &db,
            &mut attach,
            None,
            None,
            OutputKind::Json,
            false,
            &mut input,
            &mut sigint,
            &mut sigterm,
            &mut io,
        )
        .await;
        assert!(matches!(status, ExitStatus::Success), "expected Success");
        assert!(io.stdout_text().contains("\"rows\":[[7]]"));
        assert!(
            !io.stdout_text().contains("rtsql>"),
            "stdout: {:?}",
            io.stdout_text()
        );
    }

    // ---- Review F1：退出路径的结束回滚 ----

    /// stdin 读失败的退出路径在返回前回滚未提交事务（Review F1a）。
    #[tokio::test]
    async fn read_failure_rolls_back_open_transaction() {
        use crate::executor::Value;
        use crate::result::SqlOutcome;

        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("app.db");
        let db = Database::open(&db_path).await.unwrap();
        db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY)")
            .await
            .unwrap();
        db.execute_sql("INSERT INTO t VALUES (1)").await.unwrap();

        let (_int_tx, mut sigint) = channel_source();
        let (_term_tx, mut sigterm) = channel_source();
        let (input_tx, mut input) = unbounded_channel();
        let mut attach = AttachSession::default();
        let mut io = SharedStreams::default();
        input_tx
            .send(InputEvent::Line("BEGIN;".to_string()))
            .unwrap();
        input_tx
            .send(InputEvent::Line("INSERT INTO t VALUES (2);".to_string()))
            .unwrap();
        input_tx
            .send(InputEvent::ReadFailed("boom".to_string()))
            .unwrap();

        let (status, _) = run_session(
            &db,
            &mut attach,
            None,
            None,
            OutputKind::Json,
            false,
            &mut input,
            &mut sigint,
            &mut sigterm,
            &mut io,
        )
        .await;
        assert!(
            matches!(&status, ExitStatus::General(m) if m == "failed to read stdin: boom"),
            "expected General naming the read failure"
        );
        assert!(
            io.stderr_text()
                .contains("uncommitted transaction was rolled back at exit"),
            "stderr: {:?}",
            io.stderr_text()
        );
        db.close().await.unwrap();
        drop(db);
        let reopened = Database::open(&db_path).await.unwrap();
        match reopened
            .execute_sql("SELECT count(*) FROM t")
            .await
            .unwrap()
        {
            SqlOutcome::Rows { rows, .. } => {
                assert_eq!(
                    rows[0][0],
                    Value::Int(1),
                    "uncommitted insert must be rolled back"
                )
            }
            other => panic!("count failed: {other:?}"),
        }
        reopened.close().await.unwrap();
    }

    /// 交互模式下提示符写入失败的退出路径在返回前回滚未提交事务
    /// （Review F1b）。
    #[tokio::test]
    async fn prompt_write_failure_rolls_back_open_transaction() {
        use crate::executor::Value;
        use crate::result::SqlOutcome;

        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("app.db");
        let db = Database::open(&db_path).await.unwrap();
        db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY)")
            .await
            .unwrap();
        db.execute_sql("INSERT INTO t VALUES (1)").await.unwrap();

        let (_int_tx, mut sigint) = channel_source();
        let (_term_tx, mut sigterm) = channel_source();
        let (input_tx, mut input) = unbounded_channel();
        let mut attach = AttachSession::default();
        let mut io = FailRawAfterTwo::default();
        input_tx
            .send(InputEvent::Line("BEGIN;".to_string()))
            .unwrap();
        input_tx
            .send(InputEvent::Line("INSERT INTO t VALUES (2);".to_string()))
            .unwrap();
        input_tx.send(InputEvent::Eof).unwrap();

        let (status, _) = run_session(
            &db,
            &mut attach,
            None,
            None,
            OutputKind::Json,
            true,
            &mut input,
            &mut sigint,
            &mut sigterm,
            &mut io,
        )
        .await;
        assert!(
            matches!(status, ExitStatus::General(_)),
            "expected General on prompt write failure"
        );
        assert!(
            io.inner
                .stderr_text()
                .contains("uncommitted transaction was rolled back at exit"),
            "stderr: {:?}",
            io.inner.stderr_text()
        );
        db.close().await.unwrap();
        drop(db);
        let reopened = Database::open(&db_path).await.unwrap();
        match reopened
            .execute_sql("SELECT count(*) FROM t")
            .await
            .unwrap()
        {
            SqlOutcome::Rows { rows, .. } => {
                assert_eq!(
                    rows[0][0],
                    Value::Int(1),
                    "uncommitted insert must be rolled back"
                )
            }
            other => panic!("count failed: {other:?}"),
        }
        reopened.close().await.unwrap();
    }

    /// 交互模式下元命令失败（S15 的 TTY 臂）：渲染恰一条错误后继续，下一条
    /// 语句照常执行，返回 `Success`。
    #[tokio::test]
    async fn interactive_continues_after_meta_failure() {
        let db = Database::open_in_memory().await.unwrap();
        db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY)")
            .await
            .unwrap();
        db.execute_sql("INSERT INTO t VALUES (7)").await.unwrap();

        let (_int_tx, mut sigint) = channel_source();
        let (_term_tx, mut sigterm) = channel_source();
        let (input_tx, mut input) = unbounded_channel();
        let mut attach = AttachSession::default();
        let mut io = SharedStreams::default();
        for line in [".mode xml", "SELECT id FROM t;"] {
            input_tx.send(InputEvent::Line(line.to_string())).unwrap();
        }
        input_tx.send(InputEvent::Eof).unwrap();

        let (status, _) = run_session(
            &db,
            &mut attach,
            None,
            None,
            OutputKind::Json,
            true,
            &mut input,
            &mut sigint,
            &mut sigterm,
            &mut io,
        )
        .await;
        assert!(matches!(status, ExitStatus::Success), "expected Success");
        assert_eq!(
            io.stderr_text(),
            "{\"error\":\"unknown command or invalid arguments: '.mode xml'; enter .help for help\"}\n",
            "stderr: {:?}",
            io.stderr_text()
        );
        assert!(
            io.stdout_text().contains("\"rows\":[[7]]"),
            "stdout: {:?}",
            io.stdout_text()
        );
    }

    /// 交互模式下事务进行中的 `.detach` 被拒绝且事务与注册都不动（S18 的
    /// TTY 臂）：恰一条错误，跨库查询照常，COMMIT 后再 `.detach` 成功。
    #[tokio::test]
    async fn interactive_detach_in_transaction_keeps_alias_and_transaction() {
        // 附加目标先由独立实例建好并关闭，会话 ATTACH 才不撞锁。
        let dir = TempDir::new().unwrap();
        let other_path = dir.path().join("other.db");
        {
            let seeder = Database::open(&other_path).await.unwrap();
            seeder
                .execute_sql("CREATE TABLE u (id INT PRIMARY KEY)")
                .await
                .unwrap();
            seeder
                .execute_sql("INSERT INTO u VALUES (9)")
                .await
                .unwrap();
            seeder.close().await.unwrap();
        }

        let db = Database::open_in_memory().await.unwrap();
        let (_int_tx, mut sigint) = channel_source();
        let (_term_tx, mut sigterm) = channel_source();
        let (input_tx, mut input) = unbounded_channel();
        let mut attach = AttachSession::default();
        let mut io = SharedStreams::default();
        for line in [
            format!("ATTACH '{}' AS o;", other_path.display()),
            "BEGIN;".to_string(),
            ".detach o".to_string(),
            "SELECT count(*) FROM o.u;".to_string(),
            "COMMIT;".to_string(),
            ".detach o".to_string(),
        ] {
            input_tx.send(InputEvent::Line(line)).unwrap();
        }
        input_tx.send(InputEvent::Eof).unwrap();

        let (status, _) = run_session(
            &db,
            &mut attach,
            None,
            None,
            OutputKind::Json,
            true,
            &mut input,
            &mut sigint,
            &mut sigterm,
            &mut io,
        )
        .await;
        assert!(matches!(status, ExitStatus::Success), "expected Success");
        assert_eq!(
            io.stderr_text().lines().count(),
            1,
            "stderr: {:?}",
            io.stderr_text()
        );
        assert!(
            io.stderr_text()
                .contains("cannot detach 'o' while a transaction is in progress"),
            "stderr: {:?}",
            io.stderr_text()
        );
        assert!(
            io.stdout_text().contains("\"rows\":[[1]]"),
            "stdout: {:?}",
            io.stdout_text()
        );
        assert!(attach.dbs.is_empty(), "final .detach must deregister");
    }

    /// 交互模式下 `.detach` 关闭失败（S19）：报错后别名保持注册，跨库查询
    /// 仍读得到行（实例放回注册表）。分两次会话驱动：先 ATTACH 并留下待
    /// 落盘工作（附加注册跨会话保持），注入位点目录后再跑 `.detach`——
    /// 开库路径会写位点文件，目录必须晚于 ATTACH 出现。
    #[tokio::test]
    async fn detach_close_failure_keeps_alias() {
        let dir = TempDir::new().unwrap();
        let other_path = dir.path().join("other.db");
        {
            let seeder = Database::open(&other_path).await.unwrap();
            seeder
                .execute_sql("CREATE TABLE u (id INT PRIMARY KEY)")
                .await
                .unwrap();
            seeder
                .execute_sql("INSERT INTO u VALUES (9)")
                .await
                .unwrap();
            seeder.close().await.unwrap();
        }

        let db = Database::open_in_memory().await.unwrap();
        let mut attach = AttachSession::default();

        // 会话一：ATTACH + 会话内插入（待落盘工作），EOF 正常结束。
        let (_int_tx, mut sigint) = channel_source();
        let (_term_tx, mut sigterm) = channel_source();
        let (input_tx, mut input) = unbounded_channel();
        let mut io = SharedStreams::default();
        input_tx
            .send(InputEvent::Line(format!(
                "ATTACH '{}' AS o;",
                other_path.display()
            )))
            .unwrap();
        input_tx
            .send(InputEvent::Line("INSERT INTO o.u VALUES (8);".to_string()))
            .unwrap();
        input_tx.send(InputEvent::Eof).unwrap();
        let (status, _) = run_session(
            &db,
            &mut attach,
            None,
            None,
            OutputKind::Json,
            true,
            &mut input,
            &mut sigint,
            &mut sigterm,
            &mut io,
        )
        .await;
        assert!(matches!(status, ExitStatus::Success), "expected Success");

        // 注入：位点路径被目录占据（先例
        // `attached_close_failure_preserves_primary_status`）。
        let site = other_path.with_extension("checkpoint");
        let _ = std::fs::remove_file(&site);
        std::fs::create_dir(&site).unwrap();

        // 会话二：`.detach` 关闭失败，别名保持注册，查询仍可读。
        let (_int_tx, mut sigint) = channel_source();
        let (_term_tx, mut sigterm) = channel_source();
        let (input_tx, mut input) = unbounded_channel();
        let mut io = SharedStreams::default();
        input_tx
            .send(InputEvent::Line(".detach o".to_string()))
            .unwrap();
        input_tx
            .send(InputEvent::Line("SELECT count(*) FROM o.u;".to_string()))
            .unwrap();
        input_tx.send(InputEvent::Eof).unwrap();
        let (status, _) = run_session(
            &db,
            &mut attach,
            None,
            None,
            OutputKind::Json,
            true,
            &mut input,
            &mut sigint,
            &mut sigterm,
            &mut io,
        )
        .await;
        assert!(matches!(status, ExitStatus::Success), "expected Success");
        assert!(
            io.stderr_text()
                .contains("close failed: attached database 'o'"),
            "stderr: {:?}",
            io.stderr_text()
        );
        assert!(
            io.stdout_text().contains("\"rows\":[[2]]"),
            "stdout: {:?}",
            io.stdout_text()
        );
        assert!(
            attach.contains("o"),
            "alias must stay registered after close failure"
        );
        // 现场修复后关闭：残留实例收尾。
        std::fs::remove_dir_all(&site).unwrap();
        attach.dbs["o"].close().await.unwrap();
    }

    // ---- split_statement：期望值来自分词器事实表（Plan Context） ----

    /// 有非空白记号 → `Statement { end }`；字符串里的分号不算。
    #[test]
    fn split_statement_statement() {
        assert!(matches!(
            split_statement("SELECT 1;"),
            Boundary::Statement { end: 9 }
        ));
        assert!(matches!(
            split_statement("SELECT 'a;b';"),
            Boundary::Statement { end: 13 }
        ));
    }

    /// 顶层分号之前只有空白与注释 → `Skippable { end }`。
    #[test]
    fn split_statement_skippable() {
        assert!(matches!(
            split_statement(";;"),
            Boundary::Skippable { end: 1 }
        ));
        assert!(matches!(
            split_statement("  \t ;  "),
            Boundary::Skippable { end: 5 }
        ));
        assert!(matches!(
            split_statement("  -- c\n;"),
            Boundary::Skippable { end: 8 }
        ));
    }

    /// 只有空白与注释（或为空）→ `Blank`；有语句内容但没有顶层 `;` →
    /// `Open`（块注释里的分号不算）。
    #[test]
    fn split_statement_blank_and_open() {
        assert!(matches!(split_statement(""), Boundary::Blank));
        assert!(matches!(split_statement("-- x\n  \n"), Boundary::Blank));
        assert!(matches!(
            split_statement("SELECT 1 /* ; */"),
            Boundary::Open
        ));
        assert!(matches!(split_statement("SELECT 1"), Boundary::Open));
    }

    /// 未闭合构造全部 `Open`：等待后续输入，EOF 时交给 `parse_stage` 报错。
    #[test]
    fn split_statement_unterminated_constructs_are_open() {
        assert!(matches!(split_statement("SELECT 'abc"), Boundary::Open));
        assert!(matches!(split_statement("SELECT \"foo"), Boundary::Open));
        assert!(matches!(split_statement("E'abc"), Boundary::Open));
        assert!(matches!(split_statement("/* comment"), Boundary::Open));
        assert!(matches!(split_statement("$tag$abc$other$"), Boundary::Open));
    }

    /// 分号在前一条语句里、错误属于后面的文本：仍按已有分号判定。
    #[test]
    fn split_statement_semicolon_before_tokenizer_error() {
        assert!(matches!(
            split_statement("SELECT 1; SELECT 'unterminated"),
            Boundary::Statement { end: 9 }
        ));
    }

    /// 多字节字符按字符计列、`\r` 列号加一、`\n` 进入下一行第 1 列。
    #[test]
    fn split_statement_multibyte_and_crlf() {
        assert!(matches!(
            split_statement("SELECT '中';"),
            Boundary::Statement { end: 13 }
        ));
        assert!(matches!(
            split_statement("SELECT\r\n 1;"),
            Boundary::Statement { end: 11 }
        ));
        assert!(matches!(
            split_statement("SELECT\r\n\t1 ;"),
            Boundary::Statement { end: 12 }
        ));
    }
}
