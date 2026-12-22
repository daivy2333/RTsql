//! CLI —— one-shot 命令入口：参数解析、名称解析、三阶段执行、渲染、退出码

#[cfg(feature = "crypto")]
mod key_cache;
pub mod lifecycle;
pub mod render;
pub mod resolve;
#[cfg(feature = "network")]
mod serve;
mod session;

use crate::database::{CommitOutcome, Database};
use crate::diagnostics::{Module, StageTimer};
use crate::parser::planner::{
    classify_attach_statement, classify_transaction_statement, AttachInfo, TxStatementKind,
};
use crate::parser::PlanBuilder;
use crate::pipeline::{
    execute_stage_in_tx_routed, execute_stage_routed, parse_stage, plan_stage_routed, AttachRoute,
    RoutedTables, PARSE_SQLSTATE,
};
use crate::result::{value_to_json, SqlOutcome};
use crate::storage::StorageError;
#[cfg(not(feature = "crypto"))]
use crate::transaction::IsolationLevel;
use crate::transaction::TransactionSession;
use clap::{CommandFactory, Parser, Subcommand, ValueEnum};
use render::{render, OutputKind, QueryPayload};
use sqlparser::ast::Statement;
use std::collections::HashMap;
use std::future::Future;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

/// MS26 T4：`:memory:` 内存库实参（`in-memory-database` R1）——精确串相等，
/// 不做大小写/引号变体归一；主命令特判，生命周期子命令点名拒绝。
const MEMORY_DB: &str = ":memory:";

/// 退出码分类：0 成功 / 1 一般错误 / 2 用法错误 / 3 SQL 错误 / 4 锁冲突 / 5 密钥错误。
///
/// InvalidKey 由加密库的密钥错误面产生（MS17-T01：错误密钥 / 加密无钥 /
/// 明文带钥）。Signaled 携带信号编号，按 POSIX 映射 128+signum（SIGINT→130、
/// SIGTERM→143），不输出 stderr 消息（130/143 自解释）。
pub enum ExitStatus {
    Success,
    General(String),
    Usage(String),
    /// SQL 失败。T7（change 2026-10-04-external-review-gaps）：第二载荷携带
    /// PG SQLSTATE 分类（已知时）——渲染层用于行尾 suffix 与 JSON 错误对象
    /// 字段；未知（parse/会话/ATTACH 失败等）为 `None`，两形态均省略。
    Sql(String, Option<String>),
    Locked(String),
    InvalidKey(String),
    Signaled(i32),
}

impl ExitStatus {
    fn message(&self) -> Option<&str> {
        match self {
            ExitStatus::Success | ExitStatus::Signaled(_) => None,
            ExitStatus::General(m)
            | ExitStatus::Usage(m)
            | ExitStatus::Sql(m, _)
            | ExitStatus::Locked(m)
            | ExitStatus::InvalidKey(m) => Some(m),
        }
    }

    /// T7：SQLSTATE 分类载荷（仅 SQL 失败已知时非空）——渲染分叉消费，
    /// 退出码分类不感知。
    fn sqlstate(&self) -> Option<&str> {
        match self {
            ExitStatus::Sql(_, Some(code)) => Some(code),
            _ => None,
        }
    }
}

impl From<&ExitStatus> for ExitCode {
    fn from(status: &ExitStatus) -> Self {
        let code = match status {
            ExitStatus::Success => 0,
            ExitStatus::General(_) => 1,
            ExitStatus::Usage(_) => 2,
            ExitStatus::Sql(_, _) => 3,
            ExitStatus::Locked(_) => 4,
            ExitStatus::InvalidKey(_) => 5,
            ExitStatus::Signaled(signum) => 128 + signum,
        };
        ExitCode::from(code as u8)
    }
}

/// rtsql 命令行入口：one-shot 主命令 + 交互会话 + 生命周期子命令（MS10-T05，
/// ms58 T10 扩展主命令说明）
#[derive(Parser)]
#[command(
    name = "rtsql",
    version,
    about = "One-shot SQL execution or an interactive session against an RTsql database"
)]
struct CliArgs {
    /// 数据库：裸名（集中存储）或含 `/` 的文件路径（主命令用；不带 SQL 时进入会话）
    db: Option<String>,
    /// 要执行的单条 SQL 语句（主命令用；省略时从标准输入读语句）
    sql: Option<String>,
    /// 输出格式（默认：TTY 用 table，非 TTY 用 json）
    #[arg(short, long, value_enum, global = true)]
    format: Option<FormatArg>,
    /// 加密库口令。优先级：`--key` 高于 `--password-file`，高于 `RTSQL_KEY`。
    #[arg(long, value_name = "KEY", global = true)]
    key: Option<String>,
    /// 从文件读取加密库口令。优先级：`--key` 高于 `--password-file`，高于 `RTSQL_KEY`。
    #[arg(long, value_name = "PATH", global = true, allow_hyphen_values = true)]
    password_file: Option<String>,
    // MS28 T1：advisory 锁等待预算（毫秒，默认 5000）——flag 经 clap 完成
    // u64 校验；未给 flag 时经 RTSQL_BUSY_TIMEOUT 提供（代码侧校验，ISS13），
    // 显式 flag 优先。0 ＝ 不额外等待，仅内部 ~8ms 可见性下限窗口。独占与
    // 只读共享锁两侧统一生效。
    /// advisory 锁等待预算（毫秒，默认 5000）；也可经 RTSQL_BUSY_TIMEOUT
    /// 环境变量提供（显式 flag 优先）。0 ＝ 不额外等待，仅内部 ~8ms 可见性
    /// 下限窗口。独占与只读共享锁两侧统一生效。
    #[arg(long, value_name = "MS", global = true)]
    busy_timeout: Option<u64>,
    // MS26 T1：只读打开主库（advisory 共享锁，多读单写）。写语句在计划期
    // 以 SQLSTATE 25006 拒绝。仅主命令有效——生命周期子命令维持读写打开
    // （proposal 假设 10）。
    /// 只读打开主库（advisory 共享锁，多读单写）。写语句在计划期以
    /// SQLSTATE 25006 拒绝。仅主命令有效——生命周期子命令维持读写打开。
    #[arg(long)]
    readonly: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

/// 生命周期子命令。首个位置参数命中子命令名即分发（子命令优先）：
/// 裸名与子命令同名的数据库需以含 `/` 的路径形式经主命令打开。
#[derive(Subcommand)]
enum Command {
    /// 显式创建空数据库（唯一创建入口；目标已存在时报错）
    New {
        /// 裸名或含 `/` 的文件路径
        target: String,
    },
    /// 枚举集中存储区的数据库文件（不开库）
    List,
    /// 输出各用户表的 CREATE TABLE DDL
    Schema {
        /// 裸名或含 `/` 的文件路径
        db: String,
    },
    /// 导出 SQL 文本（CREATE TABLE + INSERT）
    Dump {
        /// 裸名或含 `/` 的文件路径
        db: String,
    },
    /// 从 dump SQL 文本恢复（`-` 读 stdin；目标须为空库）
    Restore {
        /// 裸名或含 `/` 的文件路径
        db: String,
        /// dump 文本文件路径，或 `-` 表示 stdin
        file: String,
    },
    /// 从 CSV 导入数据（目标表可自动创建；首行表头按列名匹配）
    Import {
        /// 裸名或含 `/` 的文件路径
        db: String,
        /// 目标表名
        table: String,
        /// CSV 文件路径，或 `-` 表示 stdin
        file: String,
        /// CSV 格式开关（当前唯一支持格式，必须提供）
        #[arg(long)]
        csv: bool,
    },
    /// 删除数据库及其伴生文件（文件级操作，不校验库内容）
    Delete {
        /// 裸名或含 `/` 的文件路径
        db: String,
        /// 只列出将删除的文件与大小，不执行删除
        #[arg(long)]
        dry_run: bool,
    },
    /// 显式落盘：WAL 截断 + checkpoint 位点推进（外部备份前的干净同步点）
    Checkpoint {
        /// 裸名或含 `/` 的文件路径
        db: String,
    },
    /// 停写窗口内备份：源库强制 checkpoint 后产出单一 `.db` 完整副本，并
    /// 默认自带验证（副本只读打开 + 完整性扫描 + 逐表行数比对）；不一致/
    /// 占用/边界拒绝非零退出并点名
    Backup {
        /// 源库：裸名或含 `/` 的文件路径
        db: String,
        /// 副本目标：裸名（集中存储）或含 `/` 的文件路径；已存在时拒绝
        dest: String,
    },
    /// 只读结构完整性扫描：页 census + catalog/数据链/溢出链/索引树遍历，
    /// 损坏逐行报告（页位置 + 损坏语义），不修复不修改文件
    Check {
        /// 裸名或含 `/` 的文件路径
        db: String,
    },
    /// 输出每列统计摘要（行数/null率/distinct/min/max/分位数）
    Stats {
        /// 裸名或含 `/` 的文件路径
        db: String,
        /// 目标表名
        table: String,
    },
    /// 随机抽样 N 行（reservoir sampling）
    Sample {
        /// 裸名或含 `/` 的文件路径
        db: String,
        /// 目标表名
        table: String,
        /// 抽样行数（默认 10）
        n: Option<usize>,
    },
    /// 输出每列画像（类型/min/max/String 列 top-k 高频值）
    Profile {
        /// 裸名或含 `/` 的文件路径
        db: String,
        /// 目标表名
        table: String,
        /// top-k 上限调整（默认 5，上限 20）
        #[arg(long)]
        top: Option<usize>,
    },
    /// 启动 PostgreSQL 3.0 常量服务：常驻监听 TCP，读写打开主库，语句经引擎
    /// 单写者串行执行。SIGINT/SIGTERM 优雅停机——关闭全部连接、checkpoint
    /// 后退出 0；打开阶段的信号按 130/143 退出（不执行 close）。
    Serve {
        /// 裸名或含 `/` 的文件路径
        db: String,
        /// 监听地址（默认 127.0.0.1:5432）
        #[arg(long, value_name = "ADDR")]
        listen: Option<String>,
        /// 最大并发连接数（默认 16；超限连接在 TCP 层排队等待，不被拒绝）
        #[arg(long, value_name = "N")]
        max_connections: Option<usize>,
    },
    /// 写入、删除或查看派生密钥限期缓存
    Key {
        #[command(subcommand)]
        action: KeyCommand,
    },
    #[command(hide = true)]
    Completions { shell: CompletionShell },
}

#[derive(Subcommand)]
enum KeyCommand {
    /// 用已经解析的口令打开加密库，并写入派生密钥缓存
    Set {
        /// 裸名或含 `/` 的文件路径
        db: String,
    },
    /// 删除派生密钥缓存，不删除数据库文件
    Remove {
        /// 裸名或含 `/` 的文件路径
        db: String,
    },
    /// 查看派生密钥缓存状态
    Status {
        /// 裸名或含 `/` 的文件路径
        db: String,
    },
}

#[derive(ValueEnum, Clone, Copy)]
enum CompletionShell {
    Bash,
    Zsh,
    Fish,
}

impl From<CompletionShell> for clap_complete::Shell {
    fn from(shell: CompletionShell) -> Self {
        match shell {
            CompletionShell::Bash => Self::Bash,
            CompletionShell::Zsh => Self::Zsh,
            CompletionShell::Fish => Self::Fish,
        }
    }
}

#[derive(ValueEnum, Clone, Copy)]
enum FormatArg {
    Table,
    Json,
    Csv,
    Tsv,
}

/// CLI 主入口：参数解析（clap 用法错误自行退出 2）→ 执行 → 渲染/报错 → 退出码。
pub async fn run() -> ExitCode {
    let args = CliArgs::parse();
    // 会话内 `.mode` 可变更输出格式（ms58 T7 / S13）：非 TTY 的失败状态由
    // 这里对返回状态渲染一次，用的是会话结束时的当前格式；one-shot 与
    // 生命周期子命令没有会话格式，维持命令行格式。
    let mut session_kind = None;
    let status = execute_command(&args, &mut session_kind).await;
    render_error(
        &mut GlobalStreams,
        session_kind.unwrap_or_else(|| kind(args.format)),
        &status,
    );
    ExitCode::from(&status)
}

/// ms58 T2（design D5）：输出汇。one-shot 的工作 future 要求 `Send`，而
/// `StdoutLock<'_>` 不是 `Send`，输出不能持锁跨 `.await`——每次写入短暂
/// 加锁，与现有 `emit_stdout` / `emit_stderr` 行为相同。生命周期子命令与
/// key_cache 继续直接用 `emit_stdout` / `emit_stderr`。
trait CliStreams: Send {
    /// 文本加换行写 stdout 并 flush；失败返回现状的错误文案。
    fn stdout(&mut self, text: &str) -> Result<(), String>;
    /// 文本原样写 stdout 并 flush，不加换行（提示符用）。
    fn stdout_raw(&mut self, text: &str) -> Result<(), String>;
    /// 消息加换行写 stderr，忽略写入错误。
    fn stderr(&mut self, message: &str);
}

/// 产品实现：每次写入时短暂加锁。
struct GlobalStreams;

impl CliStreams for GlobalStreams {
    fn stdout(&mut self, text: &str) -> Result<(), String> {
        emit_stdout(text)
    }
    fn stdout_raw(&mut self, text: &str) -> Result<(), String> {
        let mut stdout = std::io::stdout();
        stdout
            .write_all(text.as_bytes())
            .and_then(|_| stdout.flush())
            .map_err(|e| format!("write to stdout failed: {}", e))
    }
    fn stderr(&mut self, message: &str) {
        emit_stderr(message);
    }
}

/// ms58 T2（design D5）：错误终态渲染分叉，接管原 `emit_error_status` 的
/// 正文（T7，change 2026-10-04-external-review-gaps R7/S27–S29）。
/// JSON 模式（`kind` 既有单点判定）以**单行 JSON 对象**发射 stderr
/// ——`{"error":"<消息文本，不含 suffix>","sqlstate":"<code>"}`，sqlstate
/// 未知时省略字段；其余模式（table/csv/tsv 与未指定）文本行尾追加
/// ` [SQLSTATE xxxx]`（存在时）。消息文本与退出码矩阵零变化；非错误输出
/// （含 Signaled 无消息形态）不经本函数；生命周期子命令的运行中报告
/// （dump 告警 / check 报告 / delete 报告）不经本通道。会话两种模式的失败
/// 渲染都经本函数。
fn render_error(io: &mut dyn CliStreams, output_kind: OutputKind, status: &ExitStatus) {
    let Some(message) = status.message() else {
        return;
    };
    if matches!(output_kind, OutputKind::Json) {
        let mut obj = serde_json::Map::new();
        obj.insert(
            "error".to_string(),
            serde_json::Value::String(message.to_string()),
        );
        if let Some(code) = status.sqlstate() {
            obj.insert(
                "sqlstate".to_string(),
                serde_json::Value::String(code.to_string()),
            );
        }
        io.stderr(&serde_json::Value::Object(obj).to_string());
    } else if let Some(code) = status.sqlstate() {
        io.stderr(&format!("{message} [SQLSTATE {code}]"));
    } else {
        io.stderr(message);
    }
}

async fn execute_command(args: &CliArgs, session_kind: &mut Option<OutputKind>) -> ExitStatus {
    // 空口令在分派前拒绝，且不落到下一条通道。`--key ""` 直接拒绝。
    // 没有 `--key` 也没有 `--password-file` 时，`RTSQL_KEY=""` 同样拒绝：
    // list/delete/completions 以及 `key remove` / `key status` 不调用
    // resolve_password，但仍守这条空值。
    if args.key.as_deref() == Some("")
        || (args.key.is_none() && args.password_file.is_none() && rtsql_key_env_is_empty())
    {
        return ExitStatus::Usage("key must not be empty".to_string());
    }
    // MS28 T1 + ISS13：锁等待预算单点解析——flag 显式值优先，未给 flag 时
    // 读 RTSQL_BUSY_TIMEOUT（代码侧校验，沿 RTSQL_WAL_CHECKPOINT_BYTES 先例），
    // 非法值在开库前点名拒绝 exit 2（零副作用）；此处只承担单位换算与全域
    // 穿线（主命令、生命周期子命令、ATTACH）。
    let lock_wait = match args.busy_timeout {
        Some(ms) => Some(Duration::from_millis(ms)),
        None => match busy_timeout_from_env() {
            Ok(Some(ms)) => Some(Duration::from_millis(ms)),
            Ok(None) => None,
            Err(message) => return ExitStatus::Usage(message),
        },
    };
    // MS26 T5/T6（`wal-auto-checkpoint` R2）：非法水位配置在**打开前**点名
    // 拒绝 exit 2（零副作用），与 `RTSQL_KEY` 空值同一纪律与通道。校验只对
    // 开库路径生效——未开库命令（list/new/delete/completions）不消费 WAL
    // 通道，故不施加该校验（Task Contract Forbidden）。
    if let Err(message) = checkpoint_bytes_from_env() {
        return ExitStatus::Usage(message);
    }
    // MS32 Iter003（`query-memory-budget` R2）：非法查询内存上限配置同款
    // ——打开前点名拒绝 exit 2（零副作用），校验只对开库路径生效。
    if let Err(message) = query_memory_bytes_from_env() {
        return ExitStatus::Usage(message);
    }
    // MS26 T4（`in-memory-database` R3）：生命周期子命令对 `:memory:` 点名拒绝
    // exit 2——守卫在名称解析与任何文件创建之前（`new` 是唯一会创建父目录的
    // 入口，故必须早于分派）。MS29 T3：import 豁免（`lifecycle_db_target`
    // 不含 Import，`:memory:` import 读写形态经 Import 分派臂可达）。
    // stats/sample/profile 不在此列：它们沿既有 `resolve_existing_db` 的
    // not-found 拒绝面（Cycle Non-goals）。
    if let Some(target) = args.command.as_ref().and_then(lifecycle_db_target) {
        if target == MEMORY_DB {
            return ExitStatus::Usage(format!(
                "{MEMORY_DB} is only supported by the main command (rtsql {MEMORY_DB} <sql>)"
            ));
        }
    }
    // MS26 T1：`--readonly` 只属主命令——生命周期子命令维持读写打开
    // （proposal 假设 10），显式拒绝而非静默忽略。先于口令解析，避免
    // 只读拒绝去读密码文件。
    if args.readonly && args.command.is_some() {
        return ExitStatus::Usage(
            "--readonly is only supported by the main command (rtsql <db> <sql>)".to_string(),
        );
    }
    // 开库命令在 `new` 创建父目录和任何 open 之前解析口令。list、delete、
    // completions、`key remove` 和 `key status` 不解析。主命令缺库名时不读
    // 密码文件；只给库名的会话形态照常解析（ms58 T2）。`:memory:` 的密钥
    // 通道拒绝也在读文件之前，主命令（含会话形态）与 import 共用同一判定。
    let password = match &args.command {
        Some(Command::List | Command::Delete { .. } | Command::Completions { .. }) => None,
        Some(Command::Key {
            action: KeyCommand::Remove { .. } | KeyCommand::Status { .. },
        }) => None,
        None if args.db.is_none() => None,
        None if args.db.as_deref() == Some(MEMORY_DB) && memory_key_channel_present(args) => {
            return memory_key_usage();
        }
        Some(Command::Import { db, .. }) if db == MEMORY_DB && memory_key_channel_present(args) => {
            return memory_key_usage();
        }
        _ => match resolve_password(args.key.as_deref(), args.password_file.as_deref()) {
            Ok(password) => password,
            Err(status) => return status,
        },
    };
    let password = password.as_deref();
    match &args.command {
        Some(Command::New { target }) => lifecycle::new_db(target, password, lock_wait).await,
        Some(Command::List) => lifecycle::list(args.format).await,
        Some(Command::Schema { db }) => lifecycle::schema(db, password, lock_wait).await,
        Some(Command::Dump { db }) => lifecycle::dump(db, password, lock_wait).await,
        Some(Command::Restore { db, file }) => {
            lifecycle::restore(db, file, password, lock_wait).await
        }
        Some(Command::Import {
            db,
            table,
            file,
            csv,
        }) => {
            // MS29 T3：`:memory:` import 豁免密钥通道后的读写形态经 memory 路由打开。
            lifecycle::import_csv(
                db,
                table,
                file,
                *csv,
                args.format,
                password,
                lock_wait,
                db == MEMORY_DB,
            )
            .await
        }
        Some(Command::Delete { db, dry_run }) => lifecycle::delete_db(db, *dry_run),
        Some(Command::Key { action }) => {
            dispatch_key(action, args.format, password, lock_wait).await
        }
        Some(Command::Checkpoint { db }) => lifecycle::checkpoint_db(db, password, lock_wait).await,
        Some(Command::Backup { db, dest }) => {
            lifecycle::backup_db(db, dest, password, lock_wait).await
        }
        Some(Command::Check { db }) => lifecycle::check_db(db, password, lock_wait).await,
        Some(Command::Stats { db, table }) => {
            lifecycle::stats(db, table, args.format, password, lock_wait).await
        }
        Some(Command::Sample { db, table, n }) => {
            lifecycle::sample(db, table, *n, args.format, password, lock_wait).await
        }
        Some(Command::Profile { db, table, top }) => {
            lifecycle::profile(db, table, *top, args.format, password, lock_wait).await
        }
        Some(Command::Serve {
            db,
            listen,
            max_connections,
        }) => dispatch_serve(db, listen.as_deref(), *max_connections, password, lock_wait).await,
        Some(Command::Completions { shell }) => {
            let mut command = CliArgs::command();
            let mut stdout = std::io::stdout();
            clap_complete::generate(
                clap_complete::Shell::from(*shell),
                &mut command,
                "rtsql",
                &mut stdout,
            );
            ExitStatus::Success
        }
        None => execute_main_command(args, password, lock_wait, session_kind).await,
    }
}

/// `key set` 使用已经解析的口令。`remove` 和 `status` 的调用方传入 `None`，
/// 因为它们不读取口令。无 crypto 构建不引用缓存模块。
#[cfg(feature = "crypto")]
async fn dispatch_key(
    action: &KeyCommand,
    format: Option<FormatArg>,
    password: Option<&str>,
    lock_wait: Option<Duration>,
) -> ExitStatus {
    key_cache::run_key_command(action, format, password, lock_wait).await
}

#[cfg(not(feature = "crypto"))]
async fn dispatch_key(
    action: &KeyCommand,
    format: Option<FormatArg>,
    password: Option<&str>,
    lock_wait: Option<Duration>,
) -> ExitStatus {
    let _ = (action, format, password, lock_wait);
    std::future::ready(()).await;
    ExitStatus::General("encryption is not available in this build".to_string())
}

/// MS59 T7：`serve` 分派——常驻 PG 服务的执行依据在 `serve::run_serve`。
/// 无 network 构建保持文案臂（`dispatch_key` 先例形态）。
#[cfg(feature = "network")]
async fn dispatch_serve(
    db: &str,
    listen: Option<&str>,
    max_connections: Option<usize>,
    password: Option<&str>,
    lock_wait: Option<Duration>,
) -> ExitStatus {
    serve::run_serve(db, listen, max_connections, password, lock_wait).await
}

#[cfg(not(feature = "network"))]
async fn dispatch_serve(
    db: &str,
    listen: Option<&str>,
    max_connections: Option<usize>,
    password: Option<&str>,
    lock_wait: Option<Duration>,
) -> ExitStatus {
    let _ = (db, listen, max_connections, password, lock_wait);
    std::future::ready(()).await;
    ExitStatus::General("network is not available in this build".to_string())
}

const ENV_RTSQL_KEY: &str = "RTSQL_KEY";

/// 没有更高通道时，已设置且为空的 `RTSQL_KEY`。不读取密码文件。
fn rtsql_key_env_is_empty() -> bool {
    matches!(std::env::var(ENV_RTSQL_KEY), Ok(value) if value.is_empty())
}

/// `:memory:` 是否带了任一密钥通道。只判断 `RTSQL_KEY` 是否设置，不取口令值。
fn memory_key_channel_present(args: &CliArgs) -> bool {
    args.key.is_some() || args.password_file.is_some() || std::env::var_os(ENV_RTSQL_KEY).is_some()
}

fn memory_key_usage() -> ExitStatus {
    ExitStatus::Usage(format!(
        "{MEMORY_DB} does not support --key / --password-file / RTSQL_KEY (an in-memory database is never encrypted)"
    ))
}

/// 口令优先级的唯一取值点：`--key`，否则密码文件，否则 `RTSQL_KEY`。
///
/// `key_flag` 为 `Some` 时不读文件。路径 `"-"` 不读标准输入。文件只去掉一处
/// 末尾换行（`\r\n` 优先于 `\n`）。空结果不落到下一条通道。
fn resolve_password(
    key_flag: Option<&str>,
    password_file: Option<&str>,
) -> Result<Option<String>, ExitStatus> {
    if let Some(key) = key_flag {
        if key.is_empty() {
            return Err(ExitStatus::Usage("key must not be empty".to_string()));
        }
        return Ok(Some(key.to_string()));
    }
    if let Some(path) = password_file {
        if path == "-" {
            return Err(ExitStatus::Usage(
                "password file '-' is not supported; stdin is not a password source".to_string(),
            ));
        }
        let bytes = std::fs::read(path).map_err(|error| {
            ExitStatus::General(format!("failed to read password file {path}: {error}"))
        })?;
        let password_bytes = if bytes.ends_with(b"\r\n") {
            &bytes[..bytes.len() - 2]
        } else if bytes.ends_with(b"\n") {
            &bytes[..bytes.len() - 1]
        } else {
            bytes.as_slice()
        };
        if password_bytes.is_empty() {
            return Err(ExitStatus::Usage("key must not be empty".to_string()));
        }
        let password = String::from_utf8(password_bytes.to_vec()).map_err(|_| {
            ExitStatus::General(format!(
                "failed to read password file {path}: password is not valid UTF-8"
            ))
        })?;
        return Ok(Some(password));
    }
    match std::env::var(ENV_RTSQL_KEY) {
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(ExitStatus::General(
            "RTSQL_KEY is not valid Unicode".to_string(),
        )),
        Ok(value) if value.is_empty() => {
            Err(ExitStatus::Usage("key must not be empty".to_string()))
        }
        Ok(value) => Ok(Some(value)),
    }
}

/// 锁等待预算的环境变量名（ISS13，与 `RTSQL_WAL_CHECKPOINT_BYTES` 同族的
/// 代码侧校验通道）。
const ENV_BUSY_TIMEOUT: &str = "RTSQL_BUSY_TIMEOUT";

/// 解析 `RTSQL_BUSY_TIMEOUT`（ISS13）。
///
/// `Ok(None)` = 未设置（保持引擎默认 5000ms）；`Ok(Some(ms))` = 合法毫秒数
/// （`0` 表示不额外等待）；`Err(msg)` = 非法值，文案点名变量名与回显非法值，
/// 由调用方映射为 `Usage`（exit 2）。
///
/// 解析用 `u64`：非数字、负数与溢出三种非法形态同归此一支。
fn busy_timeout_from_env() -> Result<Option<u64>, String> {
    match std::env::var(ENV_BUSY_TIMEOUT) {
        Err(_) => Ok(None),
        Ok(raw) => match raw.trim().parse::<u64>() {
            Ok(ms) => Ok(Some(ms)),
            Err(_) => Err(format!(
                "{ENV_BUSY_TIMEOUT} must be a non-negative integer (milliseconds, 0 disables waiting), got {raw:?}"
            )),
        },
    }
}

/// WAL 字节水位的环境变量名（MS26 T5/T6，`wal-auto-checkpoint` R2）。
const ENV_WAL_CHECKPOINT_BYTES: &str = "RTSQL_WAL_CHECKPOINT_BYTES";

/// 查询内存上限的环境变量名（MS32 Iter003，`query-memory-budget` R2）。
const ENV_QUERY_MEMORY_BYTES: &str = "RTSQL_QUERY_MEMORY_BYTES";

/// 解析 `RTSQL_WAL_CHECKPOINT_BYTES`（`wal-auto-checkpoint` R2）。
///
/// `Ok(None)` = 未设置，保持 `WalWriter` 的 16 MiB 默认值；`Ok(Some(n))` =
/// 合法字节数（`0` 表示禁用自动 checkpoint）；`Err(msg)` = 非法值，文案点名
/// 变量名与回显非法值，由调用方映射为 `Usage`（exit 2）。
///
/// 解析用 `u64`：非数字、负数与溢出三种非法形态同归此一支。
fn checkpoint_bytes_from_env() -> Result<Option<u64>, String> {
    match std::env::var(ENV_WAL_CHECKPOINT_BYTES) {
        Err(_) => Ok(None),
        Ok(raw) => match raw.trim().parse::<u64>() {
            Ok(bytes) => Ok(Some(bytes)),
            Err(_) => Err(format!(
                "{ENV_WAL_CHECKPOINT_BYTES} must be a non-negative byte count (0 disables auto checkpoint), got {raw:?}"
            )),
        },
    }
}

/// 解析 `RTSQL_QUERY_MEMORY_BYTES`（MS32 Iter003，`query-memory-budget`
/// R2）——通道形态与 `checkpoint_bytes_from_env` 同款。
///
/// `Ok(None)` = 未设置，上限保持 0（不限制）；`Ok(Some(n))` = 合法字节数
/// （`0` 表示不限制）；`Err(msg)` = 非法值，文案点名变量名与回显非法值，
/// 由调用方映射为 `Usage`（exit 2）。
fn query_memory_bytes_from_env() -> Result<Option<u64>, String> {
    match std::env::var(ENV_QUERY_MEMORY_BYTES) {
        Err(_) => Ok(None),
        Ok(raw) => match raw.trim().parse::<u64>() {
            Ok(bytes) => Ok(Some(bytes)),
            Err(_) => Err(format!(
                "{ENV_QUERY_MEMORY_BYTES} must be a non-negative byte count (0 disables the query memory limit), got {raw:?}"
            )),
        },
    }
}

/// MS26 T4：db 目标生命周期子命令的库实参（`:memory:` 拒绝面，
/// `in-memory-database` R3）。`list` 无库实参；`stats`/`sample`/`profile`
/// 刻意不在此列（见 `execute_command` 的守卫注释）；MS29 T3：import 豁免
/// （`:memory:` import 由 Import 分派臂的 memory 判定路由）。
fn lifecycle_db_target(command: &Command) -> Option<&str> {
    match command {
        Command::New { target } => Some(target.as_str()),
        Command::Schema { db }
        | Command::Dump { db }
        | Command::Restore { db, .. }
        | Command::Delete { db, .. }
        | Command::Checkpoint { db }
        | Command::Backup { db, .. }
        | Command::Check { db }
        | Command::Serve { db, .. } => Some(db.as_str()),
        Command::Key {
            action: KeyCommand::Set { db } | KeyCommand::Remove { db } | KeyCommand::Status { db },
        } => Some(db.as_str()),
        Command::Import { .. }
        | Command::List
        | Command::Stats { .. }
        | Command::Sample { .. }
        | Command::Profile { .. }
        | Command::Completions { .. } => None,
    }
}

/// 主命令臂：缺库名 → 手动 usage（exit 2）；只给库名（无 SQL）→ 会话
/// （ms58 T2）；`db + sql` 走既有 one-shot 全链路。`lock_wait` 由
/// `execute_command` 单点解析（flag > RTSQL_BUSY_TIMEOUT）传入，本臂不再
/// 自行读取环境变量。会话臂把 `.mode` 变更后的当前格式经 `session_kind`
/// 交给 `run()` 的终态渲染（ms58 T7 / S13）；one-shot 不写它。
async fn execute_main_command(
    args: &CliArgs,
    key: Option<&str>,
    lock_wait: Option<Duration>,
    session_kind: &mut Option<OutputKind>,
) -> ExitStatus {
    let db = match args.db.as_deref() {
        Some(db) => db,
        None => return ExitStatus::Usage(
            "missing <db>; usage: rtsql <db> <sql> (or rtsql <db> for a session; or rtsql --help)"
                .to_string(),
        ),
    };
    let sql = match args.sql.as_deref() {
        Some(sql) => sql,
        None => return execute_session_command(db, args, key, lock_wait, session_kind).await,
    };
    let (db_path, memory) = match resolve_main_db_path(db, args.readonly) {
        Ok(resolved) => resolved,
        Err(status) => return status,
    };
    // sql/format/key 按值捕获：work future 拥有它们，满足 for<'a> 的 HRTB 工厂约束。
    // 口令已在分派前解析，ATTACH 捕获的是同一份，不再读环境变量或密码文件。
    let sql = sql.to_string();
    let format = args.format;
    let attach_key = key.map(str::to_owned);
    let readonly = args.readonly;
    execute_command_inner_mode(
        &db_path,
        key,
        readonly,
        memory,
        lock_wait,
        move |db, attach_session| {
            let attach_key = attach_key;
            let lock_wait = lock_wait;
            Box::pin(async move {
                run_sql(
                    db,
                    &sql,
                    format,
                    attach_key.as_deref(),
                    lock_wait,
                    attach_session,
                )
                .await
            })
        },
        sigint_future,
        sigterm_future,
    )
    .await
}

/// ms58 T2（design D8）：主命令两条入口（one-shot 与会话）共用的库路径
/// 解析——`:memory:` 与只读的互斥、名称解析、存在性检查，文案不变。
/// 返回 `(路径, 是否内存库)`。
fn resolve_main_db_path(db: &str, readonly: bool) -> Result<(PathBuf, bool), ExitStatus> {
    // MS26 T4（`in-memory-database` R1/R3）：`:memory:` 特判在名称解析之前——
    // 该实参不解析为文件、不取文件锁、不产生任何伴生文件。密钥通道拒绝在
    // `execute_command` 读密码文件之前完成；`--readonly`（只读语义面向文件库
    // 的共享锁）点名拒绝 exit 2。守卫早于 open，故拒绝路径零副作用。
    let memory = db == MEMORY_DB;
    if memory && readonly {
        return Err(ExitStatus::Usage(format!(
            "{MEMORY_DB} does not support --readonly (read-only sessions open a file-backed database)"
        )));
    }
    let db_path = if memory {
        Path::new(MEMORY_DB).to_path_buf()
    } else {
        let path = match resolve::resolve_db_path(db) {
            Ok(path) => path,
            Err(e) => return Err(ExitStatus::General(e)),
        };
        // Iter 002 T10（change 2026-09-30-catalog-durability-and-cli-surface）：
        // 主命令显式开库——路径解析后、打开前校验存在性，缺失 exit 1 并指引
        // `rtsql new`，零文件创建（`FileStorage::open` 的 create 语义保持不变，
        // lib 与生命周期子命令不受影响；`:memory:` 不解析为文件，天然豁免）。
        if !path.exists() {
            return Err(ExitStatus::General(format!(
                "database '{db}' does not exist; create it first with: rtsql new {db}"
            )));
        }
        path
    };
    Ok((db_path, memory))
}

/// ms58（design D8）：会话入口。与 one-shot 共用路径解析（D8 的
/// `resolve_main_db_path`）、打开（`open_with_env`）与收尾（`finish`）；
/// 信号源一对贯穿打开阶段与整个循环（design D7），会话循环在
/// `session::run_session`（design D6）。
async fn execute_session_command(
    db: &str,
    args: &CliArgs,
    key: Option<&str>,
    lock_wait: Option<Duration>,
    session_kind: &mut Option<OutputKind>,
) -> ExitStatus {
    let (db_path, memory) = match resolve_main_db_path(db, args.readonly) {
        Ok(resolved) => resolved,
        Err(status) => return status,
    };
    // 一对持久信号源先于打开创建（design D7）：tokio 注册的 libc 处理器一旦
    // 装上不再注销，打开阶段与循环共用同一对流，两对流之间的信号不丢失。
    let mut sigint = session::os_signal(session::SignalKind::Interrupt);
    let mut sigterm = session::os_signal(session::SignalKind::Terminate);
    let mut input = session::spawn_stdin_reader();
    let interactive = std::io::stdin().is_terminal();
    let db = match open_with_env(&db_path, key, args.readonly, memory, lock_wait, async {
        tokio::select! {
            _ = sigterm.wait() => ExitStatus::Signaled(15),
            _ = sigint.wait() => ExitStatus::Signaled(2),
        }
    })
    .await
    {
        Ok(db) => db,
        Err(status) => return status,
    };
    let mut attach_session = AttachSession::default();
    let kind = kind(args.format);
    let mut streams = GlobalStreams;
    let io: &mut (dyn CliStreams + Send) = &mut streams;
    let (status, final_kind) = session::run_session(
        &db,
        &mut attach_session,
        key,
        lock_wait,
        kind,
        interactive,
        &mut input,
        &mut *sigint,
        &mut *sigterm,
        io,
    )
    .await;
    let status = finish(&db, &mut attach_session, status, io).await;
    // `.mode` 变更后的当前格式交给 `run()` 的终态渲染（ms58 T7 / S13）。
    *session_kind = Some(final_kind);
    status
}

/// 信号 future（SIGINT/SIGTERM）；每个 select 阶段生成新实例。
type SignalFuture = Pin<Box<dyn Future<Output = ()> + Send>>;

/// 阶段 2 的工作负载 future（工厂参数注入，供结构测试替换为确定性源）。
type WorkFuture<'a> = Pin<Box<dyn Future<Output = ExitStatus> + Send + 'a>>;

/// SIGINT future；处理器在**构造期**同步安装，`recv()` 等待信号。
///
/// MS25 T11：注册早于第一次 open 轮询——信号分支的首次轮询原本晚于
/// `Database::open_with_key` 的同步前缀（文件锁获取），该窗口内的 SIGINT 按
/// 默认处置终止进程（130 来自信号默认行为而非映射）。安装失败时保持 pending
/// （默认处置仍在，不伪造信号）。
fn sigint_future() -> SignalFuture {
    match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt()) {
        Ok(mut stream) => Box::pin(async move {
            stream.recv().await;
        }),
        Err(_) => Box::pin(std::future::pending::<()>()),
    }
}

/// SIGTERM future；同 `sigint_future` 的构造期安装（安装失败或流关闭保持
/// pending，不伪造信号）。
fn sigterm_future() -> SignalFuture {
    match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        Ok(mut stream) => Box::pin(async move {
            stream.recv().await;
        }),
        Err(_) => Box::pin(std::future::pending::<()>()),
    }
}

/// 主库和 ATTACH 共用的文件库打开。`:memory:` 不进入这里。
/// crypto 构建在这里读写限期缓存；无 crypto 构建保持口令打开。
async fn open_main_or_attach(
    path: &Path,
    key: Option<&str>,
    readonly: bool,
    lock_wait: Option<Duration>,
) -> Result<Database, StorageError> {
    #[cfg(feature = "crypto")]
    {
        key_cache::open_database(path, key, readonly, lock_wait).await
    }
    #[cfg(not(feature = "crypto"))]
    {
        if readonly {
            Database::open_readonly_with_lock_wait(path, key, lock_wait).await
        } else {
            Database::open_with_lock_wait(path, IsolationLevel::RepeatableRead, key, lock_wait)
                .await
        }
    }
}

fn open_error_status(db_path: &Path, e: StorageError) -> ExitStatus {
    match e {
        StorageError::DatabaseLocked(_) => {
            ExitStatus::Locked(format!("database is locked: {}", db_path.display()))
        }
        // detail 保留打开面语境（加密无钥 / 明文带钥 / 页认证失败），
        // 前缀沿用 StorageError Display 语义（exit 5 消息含 "invalid key"）
        StorageError::InvalidKey(detail) => {
            ExitStatus::InvalidKey(format!("invalid key: {detail}"))
        }
        other => ExitStatus::General(format!(
            "failed to open database {}: {}",
            db_path.display(),
            other
        )),
    }
}

/// 两阶段编排（D4）：阶段 1 open、阶段 2 run_sql 各自与信号 future 竞争，
/// 信号 → `Signaled(128+signum)`；已打开时信号退出前仍执行 `close()` checkpoint。
///
/// 取消安全：打开阶段取消与 kill -9 mid-recovery 等价（恢复从不截断 WAL，位点
/// 重放收敛）；执行阶段取消只丢弃未提交 DML（恢复期 uncommitted 清理）。
/// `close()` 期间不新增 select（快路径；二次 Ctrl-C 不强杀，kill -9 兜底）。
/// 读写两阶段编排（D4）——既有全部调用方的委托壳（`readonly = false`）。
async fn execute_command_inner(
    db_path: &Path,
    key: Option<&str>,
    lock_wait: Option<Duration>,
    work: impl for<'a> FnOnce(&'a Database) -> WorkFuture<'a> + Send,
    signal_int: impl Fn() -> SignalFuture + Send,
    signal_term: impl Fn() -> SignalFuture + Send,
) -> ExitStatus {
    // MS20-T02（design D3）：委托壳适配原单参数 work——生命周期子命令无
    // ATTACH，忽略会话注册表借用。
    execute_command_inner_mode(
        db_path,
        key,
        false,
        false,
        lock_wait,
        move |db, _attach_session| work(db),
        signal_int,
        signal_term,
    )
    .await
}

/// ms58 T2（design D8）：阶段 1 打开（与 `aborted` 竞争），成功后应用 WAL
/// 水位与查询内存上限两个环境通道；失败走 `open_error_status`。one-shot 与
/// 会话共用。取消安全与现状一致：打开阶段取消与 kill -9 mid-recovery 等价
/// （恢复从不截断 WAL，位点重放收敛）。
async fn open_with_env(
    db_path: &Path,
    key: Option<&str>,
    readonly: bool,
    in_memory: bool,
    lock_wait: Option<Duration>,
    aborted: impl Future<Output = ExitStatus>,
) -> Result<Database, ExitStatus> {
    // MS28 T1：`lock_wait` 预算穿线三 open 臂——独占与只读共享锁两侧同款
    // 等待（`database-file-lock` R1 MODIFIED）；memory 臂无文件锁，不消费。
    let open = async {
        if in_memory {
            Database::open_in_memory().await
        } else {
            open_main_or_attach(db_path, key, readonly, lock_wait).await
        }
    };
    let db = tokio::select! {
        opened = open => match opened {
            Ok(db) => db,
            Err(e) => return Err(open_error_status(db_path, e)),
        },
        status = aborted => return Err(status),
    };

    // MS26 T5/T6（`wal-auto-checkpoint` R2）：水位 env 通道的单点应用位——
    // open 成功后、work 执行前，覆盖主命令与全部开库生命周期子命令。只读 /
    // 内存会话无 WAL 通道，设置器为 no-op。合法性已在 `execute_command`
    // 顶部（打开前）判定，此处只剩应用。
    if let Ok(Some(bytes)) = checkpoint_bytes_from_env() {
        db.set_checkpoint_bytes_threshold(bytes);
    }

    // MS32 Iter003（`query-memory-budget` R1/R2）：查询内存上限 env 通道的
    // 应用位——与水位通道同点，覆盖主命令与全部开库生命周期子命令。合法
    // 性已在 `execute_command` 顶部（打开前）判定，此处只剩应用。
    if let Ok(Some(bytes)) = query_memory_bytes_from_env() {
        db.set_query_memory_limit(bytes);
    }

    Ok(db)
}

/// ms58 T2（design D8）：收尾共用——关闭全部已注册附加库，再关主库，
/// 退出码映射与现状一致。one-shot 与会话共用；收尾期间的 stderr 报告经
/// 输出汇（文案不变）。
async fn finish(
    db: &Database,
    attach_session: &mut AttachSession,
    status: ExitStatus,
    io: &mut (dyn CliStreams + Send),
) -> ExitStatus {
    // 关闭全部已注册附加库：逐个 await，任何一次失败不跳过后续。首个失败
    // 成为退出消息（执行成功 → exit 1，点名别名）；已有 SQL/锁/密钥/信号
    // 状态保留其退出码，关闭失败仅 stderr 报告。
    let mut status = status;
    if let Some(message) = close_attached_databases(attach_session, io).await {
        status = match status {
            ExitStatus::Success => ExitStatus::General(message),
            other => {
                io.stderr(&message);
                other
            }
        };
    }

    match db.close().await {
        Ok(()) => status,
        // 原始错误（如 SQL 错）比 close 失败更相关；数据已由 WAL 兜底。
        // 信号退出保持 Signaled（信号语义主导），close 失败仅 stderr 提示。
        Err(e) => match status {
            ExitStatus::Success => ExitStatus::General(format!("close failed: {}", e)),
            ExitStatus::Signaled(signum) => {
                io.stderr(&format!("close failed: {}", e));
                ExitStatus::Signaled(signum)
            }
            other => other,
        },
    }
}

/// MS26 T1/T4：带打开模式的两阶段编排——`readonly` 为真时经
/// `Database::open_readonly_with_key` 取 advisory 共享锁打开（缺失文件拒绝、
/// WAL 未决拒绝）；`in_memory` 为真时经 `Database::open_in_memory` 打开（无文件、
/// 无锁，`db_path` 只用于错误文案）；否则走既有 `open_with_key`（行为逐字节
/// 不变）。打开与收尾经 D8 的 `open_with_env` / `finish`（ms58 T2）。
/// 参数达 8 个（MS28 busy-timeout 通道穿线后）——编排面参数均为
/// 调用方直传的独立通道，bundling 只会引入间接层，按项目先例 allow。
#[allow(clippy::too_many_arguments)]
async fn execute_command_inner_mode(
    db_path: &Path,
    key: Option<&str>,
    readonly: bool,
    in_memory: bool,
    lock_wait: Option<Duration>,
    work: impl for<'a> FnOnce(&'a Database, &'a mut AttachSession) -> WorkFuture<'a> + Send,
    signal_int: impl Fn() -> SignalFuture + Send,
    signal_term: impl Fn() -> SignalFuture + Send,
) -> ExitStatus {
    // MS25 T11：阶段 1 的信号 future 在 select 之前构造——处理器安装发生在
    // 构造期（`signal()` 同步注册），因而早于 `Database::open_with_key` 的第一次
    // 轮询及其同步前缀（文件锁获取）。阶段 2 仍按工厂生成新实例。
    let phase1_sigint = signal_int();
    let phase1_sigterm = signal_term();
    let db = match open_with_env(db_path, key, readonly, in_memory, lock_wait, async move {
        tokio::select! {
            _ = phase1_sigint => ExitStatus::Signaled(2),
            _ = phase1_sigterm => ExitStatus::Signaled(15),
        }
    })
    .await
    {
        Ok(db) => db,
        Err(status) => return status,
    };

    // MS20-T02（design D3）：附加库注册表由取消边界外的编排器持有——work 只
    // 借用。正常结束、SQL/输出错误与信号取消三条退出路径都由 `finish` 统一
    // 关闭全部已注册附加库，再走原主库 close。
    let mut attach_session = AttachSession::default();

    let status = tokio::select! {
        result = work(&db, &mut attach_session) => result,
        _ = signal_int() => ExitStatus::Signaled(2),
        _ = signal_term() => ExitStatus::Signaled(15),
    };

    let mut streams = GlobalStreams;
    let io: &mut (dyn CliStreams + Send) = &mut streams;
    finish(&db, &mut attach_session, status, io).await
}

/// MS20-T02（design D3）：关闭全部已注册附加库（逐个 await，全部尝试）。
/// 返回首个关闭失败的点名消息（含别名与原错误），无失败返回 `None`。
/// 后续失败只经输出汇写 stderr（ms58 T2：文案不变）。
async fn close_attached_databases(
    session: &mut AttachSession,
    io: &mut (dyn CliStreams + Send),
) -> Option<String> {
    let mut first_failure: Option<String> = None;
    for (alias, attached) in session.dbs.iter() {
        if let Err(e) = attached.close().await {
            let message = format!("close failed: attached database '{alias}': {e}");
            match &first_failure {
                Some(_) => io.stderr(&message),
                None => first_failure = Some(message),
            }
        }
    }
    first_failure
}

/// MS20 T1（`sql-attach-session`，design D1）：附加库注册表——会话作用域，
/// 不写 catalog、不产生伴生状态文件，随会话进程退出释放。
///
/// 别名（小写，与 `register_table` 键纪律一致）→ 打开的附加库实例。
/// MS20-T02 起该表由 `execute_command_inner_mode` 在取消边界之外持有，读写
/// 会话均据其路由，退出时统一关闭。刻意不放在 `Database`——attach 是 CLI
/// 会话概念，lib 执行路径零变化。
#[derive(Default)]
struct AttachSession {
    dbs: HashMap<String, Arc<Database>>,
}

impl AttachSession {
    fn contains(&self, alias: &str) -> bool {
        self.dbs.contains_key(alias)
    }

    fn register(&mut self, alias: String, db: Database) {
        self.dbs.insert(alias, Arc::new(db));
    }
}

/// ATTACH 失败分类：文案与退出码语义类分离——文案由调用方统一套多语句上下文
/// （`sql_failure_message`），语义类决定 `ExitStatus` 变体（锁 4 / 密钥 5 /
/// 其余 3）。分类与 `open_error_status` 同型。
enum AttachFailure {
    Sql(String),
    Locked(String),
    InvalidKey(String),
}

/// ATTACH 执行面：路径解析 → 存在性前置 → 独占锁打开 → 注册。任一失败零副作用
/// （注册表不变）。重复别名先于打开判定，避免同别名二次持锁。
///
/// MS26 T2（`readonly-open-mode` R5）：`readonly` 为真时附加库随会话只读打开
/// （共享锁 + WAL 未决谓词，同主库语义）；模式直接取自主库实例的打开模式，
/// 会话内不另存一份状态。
async fn attach_database(
    session: &mut AttachSession,
    info: &AttachInfo,
    key: Option<&str>,
    readonly: bool,
    lock_wait: Option<Duration>,
) -> Result<(), AttachFailure> {
    if session.contains(&info.alias) {
        return Err(AttachFailure::Sql(format!(
            "attach alias '{}' is already registered in this session",
            info.alias
        )));
    }
    let path = resolve::resolve_db_path(&info.path).map_err(AttachFailure::Sql)?;
    // `Database::open_with_key` 对不存在的路径会静默建 0 字节新库，故 ATTACH
    // 必须先查——拒绝语义与 `resolve_existing_db` 同型。
    if !path.exists() {
        return Err(AttachFailure::Sql(format!(
            "{} does not exist",
            path.display()
        )));
    }
    // 附加库以主库同源参数打开（RR + 同一密钥通道 + 同一锁等待预算）：
    // 加密面共用全局 --key，锁等待预算经 MS28 busy-timeout 通道穿线。
    // 缓存按附加库自己的路径读写，不复用主库的派生密钥。
    let db = open_main_or_attach(&path, key, readonly, lock_wait)
        .await
        .map_err(|e| attach_open_failure(&path, e))?;
    // MS20-T02（design D3）：附加库沿用合法 checkpoint 水位 env 通道（主库在
    // mode 入口应用）——打开成功后在此应用，使每个提交库按自身阈值检查水位。
    if let Ok(Some(bytes)) = checkpoint_bytes_from_env() {
        db.set_checkpoint_bytes_threshold(bytes);
    }
    // MS32 Iter003：附加库沿用查询内存上限 env 通道（主库在 mode 入口应用）
    // ——每个附加库的语句按同一上限构建语句级预算。
    if let Ok(Some(bytes)) = query_memory_bytes_from_env() {
        db.set_query_memory_limit(bytes);
    }
    session.register(info.alias.clone(), db);
    Ok(())
}

/// 打开失败 → 分类（`open_error_status` 三臂同型；General 归 SQL 失败类）。
fn attach_open_failure(path: &Path, e: StorageError) -> AttachFailure {
    match e {
        StorageError::DatabaseLocked(_) => {
            AttachFailure::Locked(format!("database is locked: {}", path.display()))
        }
        StorageError::InvalidKey(detail) => {
            AttachFailure::InvalidKey(format!("invalid key: {detail}"))
        }
        other => AttachFailure::Sql(format!(
            "failed to open attached database {}: {}",
            path.display(),
            other
        )),
    }
}

/// ms58 T4（design D4）：单条语句执行所需的会话级上下文。
struct StatementContext<'a> {
    db: &'a Database,
    kind: OutputKind,
    key: Option<&'a str>,
    lock_wait: Option<Duration>,
    attach_session: &'a mut AttachSession,
}

/// ms58 T4（design D4）：单条语句的失败分类。文案由调用方按各自的失败
/// 策略包装；本枚举不携带语句定位。
enum StatementFailure {
    /// 错误文本（不带语句定位）与 SQLSTATE。
    Sql(String, Option<String>),
    Locked(String),
    InvalidKey(String),
    /// stdout 写入失败。
    Output(String),
}

/// ms58 T4（design D4）：单条语句的执行与渲染——ATTACH、事务语句、普通
/// 语句三分派与渲染从 `run_sql` 循环体原样提取，one-shot 与会话共用。
/// 不回滚事务，也不包装失败文案——回滚与包装是调用方的失败策略。
/// 返回该语句是否经过语句管道：普通语句为 true，ATTACH 与事务语句为 false。
async fn execute_statement(
    ctx: &mut StatementContext<'_>,
    stmt: &Statement,
    tx_session: &mut TransactionSession,
    io: &mut (dyn CliStreams + Send),
) -> Result<bool, StatementFailure> {
    // MS20 T1：ATTACH 会话注册臂——不经 `TransactionSession`，与 MS11-T02
    // 三分派互斥（非 ATTACH 语句恒 `Ok(None)`），既有分派逐字节不变。
    match classify_attach_statement(stmt) {
        Ok(Some(info)) => {
            return match attach_database(
                ctx.attach_session,
                &info,
                ctx.key,
                ctx.db.is_readonly(),
                ctx.lock_wait,
            )
            .await
            {
                Ok(()) => {
                    // D4 同构：注册语句无行集，渲染 Affected(0)
                    io.stdout(&render(ctx.kind, &[], &QueryPayload::Affected(0)))
                        .map_err(StatementFailure::Output)?;
                    Ok(false)
                }
                Err(failure) => match failure {
                    // ATTACH 打开失败无 SQLSTATE 分类（既有文本面）。
                    AttachFailure::Sql(text) => Err(StatementFailure::Sql(text, None)),
                    AttachFailure::Locked(text) => Err(StatementFailure::Locked(text)),
                    AttachFailure::InvalidKey(text) => Err(StatementFailure::InvalidKey(text)),
                },
            };
        }
        Ok(None) => {}
        Err(e) => {
            // T7：ATTACH 分类错误携 SQLSTATE（PlanError 分类面）。
            return Err(StatementFailure::Sql(
                e.to_string(),
                Some(e.sqlstate().to_string()),
            ));
        }
    }

    match classify_transaction_statement(stmt) {
        Ok(Some(tx_kind)) => {
            let failure: Option<StatementFailure> = match tx_kind {
                TxStatementKind::Begin => tx_session
                    .begin(ctx.db)
                    .await
                    .err()
                    .map(|error| StatementFailure::Sql(error.message, error.sqlstate)),
                TxStatementKind::Commit => match tx_session.commit(ctx.db).await {
                    Ok(CommitOutcome::Committed) => None,
                    Ok(CommitOutcome::CommittedLocalPending { unresolved_tx_ids }) => {
                        Some(StatementFailure::Sql(
                            format!(
                                "commit committed; local convergence pending: {:?}",
                                unresolved_tx_ids
                            ),
                            None,
                        ))
                    }
                    Err(error) => Some(StatementFailure::Sql(error.message, error.sqlstate)),
                },
                TxStatementKind::Rollback => tx_session
                    .rollback(ctx.db)
                    .await
                    .err()
                    .map(|error| StatementFailure::Sql(error.message, error.sqlstate)),
            };
            if let Some(failure) = failure {
                return Err(failure);
            }
            // D4：事务语句无行集，直接渲染 Affected(0)（与 DDL 同构形状）
            io.stdout(&render(ctx.kind, &[], &QueryPayload::Affected(0)))
                .map_err(StatementFailure::Output)?;
            return Ok(false);
        }
        Ok(None) => {}
        Err(e) => {
            // T7：事务语句分类错误携 SQLSTATE（PlanError 分类面）。
            return Err(StatementFailure::Sql(
                e.to_string(),
                Some(e.sqlstate().to_string()),
            ));
        }
    }

    // MS20 T2：跨库路由上下文随语句穿线——计划期判定哪些限定名
    // 解析到附加库，执行期据此取库。注册表为空时与既有路径等价。
    // ms58 T8（design D9）：plan 与 execute 两段各用一个 StageTimer——诊断
    // 关闭时为空操作，one-shot 与既有路径零变化。
    let route = AttachRoute::new(ctx.attach_session.dbs.clone());
    let mut routed = RoutedTables::new();
    let statement_text = stmt.to_string();
    let plan_timer = StageTimer::start(Module::Pipeline, "plan");
    let planned = plan_stage_routed(ctx.db, &statement_text, stmt, Some(&route), &mut routed).await;
    plan_timer.finish("plan");
    let (columns, response) = match planned {
        Ok(plan) => {
            let columns = PlanBuilder::new().get_plan_output_columns(&plan);
            let execute_timer = StageTimer::start(Module::Pipeline, "execute");
            let response = match tx_session.tx_id() {
                Some(tx_id) => execute_stage_in_tx_routed(ctx.db, plan, tx_id, &routed).await,
                None => execute_stage_routed(ctx.db, plan, &routed).await,
            };
            execute_timer.finish("execute");
            (columns, response)
        }
        Err(error) => {
            // T7：计划失败携 SQLSTATE（PlanFailure 分类面）。
            return Err(StatementFailure::Sql(
                error.to_string(),
                Some(error.sqlstate.to_string()),
            ));
        }
    };
    match response {
        Ok(SqlOutcome::Rows { rows, .. }) => {
            // MS31-T01：类型化结果携原生 `Value` 行——渲染面消费
            // JSON 值，边界转换用与既有执行链同源的 `value_to_json`
            // （逐字节一致）。
            let json_rows: Vec<Vec<serde_json::Value>> = rows
                .into_iter()
                .map(|row| row.into_iter().map(value_to_json).collect())
                .collect();
            io.stdout(&render(ctx.kind, &columns, &QueryPayload::Rows(json_rows)))
                .map_err(StatementFailure::Output)?;
        }
        Ok(SqlOutcome::AffectedRows(count)) => {
            io.stdout(&render(ctx.kind, &[], &QueryPayload::Affected(count)))
                .map_err(StatementFailure::Output)?;
        }
        Err(error) => {
            // T7：响应错误透传 SQLSTATE（25006/42601/42P01 等）。
            return Err(StatementFailure::Sql(error.message, error.sqlstate));
        }
    }
    Ok(true)
}

async fn run_sql(
    db: &Database,
    sql: &str,
    format: Option<FormatArg>,
    key: Option<&str>,
    lock_wait: Option<Duration>,
    attach_session: &mut AttachSession,
) -> ExitStatus {
    // 整段 SQL 只解析一次。
    let statements = match parse_stage(sql).await {
        Ok(statements) => statements,
        // parse 类失败（42601）维持无 SQLSTATE 渲染（ISS11：单层 `Parse error:`
        // 前缀在 PlanFailure.message 内）；能力点名等其余分类携 SQLSTATE（MS67）。
        Err(f) => {
            let sqlstate = if f.sqlstate == PARSE_SQLSTATE {
                None
            } else {
                Some(f.sqlstate.to_string())
            };
            return ExitStatus::Sql(f.message, sqlstate);
        }
    };

    // MS10-T04：分片逐条执行。每条语句独立 plan/execute，结果顺序渲染写
    // stdout；缓存键用该语句自身的 canonical 文本而非完整串（完整串键会让
    // 逐条 SELECT 互相覆盖同一键）。
    // MS11-T02：事务语句（BEGIN/COMMIT/ROLLBACK）驱动本调用的会话事务态；
    // 事务开启后的普通语句经 execute_stage_in_tx 执行（不再逐条 auto-commit），
    // 收尾与失败路径显式回滚会话事务（design D5）。
    // MS20 T1/T2：附加库注册表与 `TransactionSession` 正交（注册面不碰主库
    // 数据，活跃事务内亦允许 attach）；MS20-T02 起其所有权在
    // `execute_command_inner_mode` 的取消边界之外，本函数只借用。
    // ms58 T4（design D4）：单条语句的分派与渲染经 `execute_statement`；
    // 回滚与失败包装仍是本调用方的策略。输出汇由本函数自建（design D5）。
    let kind = kind(format);
    let mut streams = GlobalStreams;
    let io: &mut (dyn CliStreams + Send) = &mut streams;
    let mut tx_session = TransactionSession::new();

    let total = statements.len();
    for (index, stmt) in statements.iter().enumerate() {
        let statement_text = stmt.to_string();
        let mut ctx = StatementContext {
            db,
            kind,
            key,
            lock_wait,
            attach_session: &mut *attach_session,
        };
        if let Err(failure) = execute_statement(&mut ctx, stmt, &mut tx_session, &mut *io).await {
            // 失败路径与既有三分派同型：先回滚活跃会话事务（ATTACH 不改
            // 主库数据，但保持失败收口单一），再按语义类映射退出码与文案。
            let in_tx = rollback_session(db, &mut tx_session, &mut *io).await;
            let k = index + 1;
            return match failure {
                StatementFailure::Sql(text, sqlstate) => {
                    sql_failure_status(k, total, &text, &statement_text, in_tx, sqlstate)
                }
                StatementFailure::Locked(text) => {
                    ExitStatus::Locked(sql_failure_message(k, total, &text, &statement_text, in_tx))
                }
                StatementFailure::InvalidKey(text) => ExitStatus::InvalidKey(sql_failure_message(
                    k,
                    total,
                    &text,
                    &statement_text,
                    in_tx,
                )),
                StatementFailure::Output(e) => ExitStatus::General(e),
            };
        }
    }

    // D5：调用收尾不允许残留未提交会话事务——显式回滚 + stderr 提示，退出码仍为 0。
    if tx_session.is_active() {
        match tx_session.rollback(db).await {
            Ok(()) => io.stderr("uncommitted transaction was rolled back at exit"),
            Err(e) => io.stderr(&format!("uncommitted transaction rollback failed: {}", e)),
        }
    }
    // MS20-T02（design D3）：附加库关闭由 `execute_command_inner_mode` 在
    // work 返回/取消后统一执行（含 fail-fast 与信号路径），此处不再关闭。
    ExitStatus::Success
}

/// D5 错误路径收尾：会话事务仍开启时先显式回滚再返回（回滚自身失败仅
/// stderr 记录，不掩盖原始错误）；返回是否处于事务上下文，供
/// `sql_failure_status` 区分前序语句生效状态后缀。ms58 T4：stderr 经
/// 输出汇（design D5，文案不变）。
async fn rollback_session(
    db: &Database,
    session: &mut TransactionSession,
    io: &mut (dyn CliStreams + Send),
) -> bool {
    if !session.is_active() {
        return false;
    }
    if let Err(e) = session.rollback(db).await {
        io.stderr(&format!("session rollback failed: {}", e));
    }
    true
}

/// 逐条执行的失败定位（D3）：语句序号 + 失败语句文本（≤200 字符截断），
/// k > 1 时注明前序语句生效状态——auto-commit 上下文为已生效（已提交）；
/// 会话事务上下文（`in_transaction`，返回前已显式回滚）为未提交并已随
/// 事务回滚。parse 错误不套本模板——parse_stage 全串解析、零执行，文本
/// 自带行列定位。
fn sql_failure_status(
    k: usize,
    n: usize,
    error: &str,
    statement_text: &str,
    in_transaction: bool,
    sqlstate: Option<String>,
) -> ExitStatus {
    ExitStatus::Sql(
        sql_failure_message(k, n, error, statement_text, in_transaction),
        sqlstate,
    )
}

/// 逐条执行的失败文案（`sql_failure_status` 与 ATTACH 的锁/密钥失败类共用同一
/// 构造点——退出码语义不同，消息形状逐字节一致）。MS66 Iteration 004
/// （T17/D11）：构造下沉核心模块（restore 重放循环消费同一函数），此处转调，
/// 行为不变。
fn sql_failure_message(
    k: usize,
    n: usize,
    error: &str,
    statement_text: &str,
    in_transaction: bool,
) -> String {
    crate::dump_restore::sql_failure_message(k, n, error, statement_text, in_transaction)
}

/// TTY 默认 table，非 TTY 默认 json；显式 `--format` 覆盖。
fn kind(format: Option<FormatArg>) -> OutputKind {
    match format {
        Some(FormatArg::Table) => OutputKind::Table,
        Some(FormatArg::Json) => OutputKind::Json,
        Some(FormatArg::Csv) => OutputKind::Csv,
        Some(FormatArg::Tsv) => OutputKind::Tsv,
        None => {
            if std::io::stdout().is_terminal() {
                OutputKind::Table
            } else {
                OutputKind::Json
            }
        }
    }
}

fn emit_stdout(text: &str) -> Result<(), String> {
    let mut stdout = std::io::stdout();
    stdout
        .write_all(text.as_bytes())
        .and_then(|_| stdout.write_all(b"\n"))
        .and_then(|_| stdout.flush())
        .map_err(|e| format!("write to stdout failed: {}", e))
}

fn emit_stderr(message: &str) {
    let mut stderr = std::io::stderr();
    let _ = writeln!(stderr, "{}", message);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::Value;
    use crate::storage::page_format::ColumnType;
    use std::sync::Arc;
    use tempfile::TempDir;
    use tokio::sync::Notify;

    /// D5-⑤ 执行+close 阶段信号（确定性结构测试）：工作负载 future 先放行
    /// 信号再永久 pending；SIGINT 信号 future 等 `Notify` 许可（由工作负载在
    /// 阶段 2 内存储），故阶段 1 必然 open 胜出、信号确定落在执行阶段。
    /// 断言：close() 已执行（WAL 截断 <1KB）+ 返回 `Signaled(2)`。
    #[tokio::test]
    async fn phase2_signal_runs_close_and_returns_signaled() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("sig.db");
        let wal_path = dir.path().join("sig.wal");

        // 前置：建库写入 >1KB WAL 后 drop 不 close（无 checkpoint）。
        // DDL 无 WAL 记录（design D7 持久化模型）：先 checkpoint 落盘 schema，
        // 再写一批不落盘的数据让 WAL 重新增长，供重开恢复重放。
        {
            let db = Database::open(&db_path).await.unwrap();
            db.create_table("t", vec![("id".to_string(), ColumnType::Int)], "id")
                .await
                .unwrap();
            db.checkpoint().await.unwrap();
            for i in 0..300 {
                match db
                    .execute_sql(&format!("INSERT INTO t VALUES ({})", i))
                    .await
                {
                    Ok(SqlOutcome::AffectedRows(_)) => {}
                    other => panic!("insert {} failed: {:?}", i, other),
                }
            }
            // 冲刷缓冲并停掉后台 flush loop：恢复期间不允许同进程并发写者
            db.wal_buffer
                .as_ref()
                .unwrap()
                .shutdown()
                .await
                .expect("WAL shutdown must succeed");
            drop(db);
        }
        let wal_before = std::fs::metadata(&wal_path).unwrap().len();
        assert!(
            wal_before >= 1024,
            "precondition: WAL should exceed 1KB, got {wal_before}"
        );

        let release = Arc::new(Notify::new());
        let work_release = release.clone();

        let status = execute_command_inner(
            &db_path,
            None,
            None,
            move |_db| {
                let work_release = work_release.clone();
                Box::pin(async move {
                    // 已进入阶段 2：放行 SIGINT 信号 future
                    work_release.notify_one();
                    std::future::pending::<ExitStatus>().await
                })
            },
            move || {
                let wait = release.clone();
                Box::pin(async move { wait.notified().await })
            },
            || Box::pin(std::future::pending::<()>()),
        )
        .await;

        let signum = match status {
            ExitStatus::Signaled(signum) => signum,
            ExitStatus::Success => panic!("expected Signaled(2), got Success"),
            ExitStatus::General(m) => panic!("expected Signaled(2), got General: {m}"),
            ExitStatus::Usage(m) => panic!("expected Signaled(2), got Usage: {m}"),
            ExitStatus::Sql(m, _) => panic!("expected Signaled(2), got Sql: {m}"),
            ExitStatus::Locked(m) => panic!("expected Signaled(2), got Locked: {m}"),
            ExitStatus::InvalidKey(m) => panic!("expected Signaled(2), got InvalidKey: {m}"),
        };
        assert_eq!(signum, 2, "SIGINT must map to signum 2");

        let wal_after = std::fs::metadata(&wal_path).unwrap().len();
        assert!(
            wal_after < 1024,
            "signal during phase 2 must run close() (WAL truncated), got {wal_after} bytes"
        );
    }

    /// MS28 T2（design D5）：锁等待期间 open future 真实让出——持有者持锁时
    /// 注入即时信号源，阶段 1 `select!` 的信号分支胜出，等待中的打开被取消，
    /// 返回 `Signaled(2)`（无 close，与打开阶段信号语义一致）。
    #[tokio::test]
    async fn phase1_signal_during_lock_wait_returns_signaled() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("busy.db");
        // 持锁者：占用 advisory 独占锁，使第二打开进入锁等待。
        let holder = Database::open(&db_path).await.unwrap();

        let status = execute_command_inner(
            &db_path,
            None,
            None,
            |_db| Box::pin(async { ExitStatus::Success }),
            // SIGINT future 首次轮询即就绪：select 必在打开等待期间命中信号臂。
            || Box::pin(async {}),
            || Box::pin(std::future::pending::<()>()),
        )
        .await;

        match status {
            ExitStatus::Signaled(signum) => {
                assert_eq!(signum, 2, "SIGINT must map to signum 2")
            }
            ExitStatus::Success => panic!("expected Signaled(2), got Success"),
            ExitStatus::General(m) => panic!("expected Signaled(2), got General: {m}"),
            ExitStatus::Usage(m) => panic!("expected Signaled(2), got Usage: {m}"),
            ExitStatus::Sql(m, _) => panic!("expected Signaled(2), got Sql: {m}"),
            ExitStatus::Locked(m) => panic!("expected Signaled(2), got Locked: {m}"),
            ExitStatus::InvalidKey(m) => panic!("expected Signaled(2), got InvalidKey: {m}"),
        }
        drop(holder);
    }

    /// 信号 future 工厂：`fires` 为真时等 Notify 许可（work 在阶段 2 内放行），
    /// 否则恒 pending。同一函数定义保证两个实参同型；工厂同时生成阶段 1
    /// 实例——阶段 1 内 work 未运行、许可不存在，open 必然胜出。
    fn signal_factory(release: Arc<Notify>, fires: bool) -> impl Fn() -> SignalFuture + Send {
        move || {
            let wait = release.clone();
            Box::pin(async move {
                if fires {
                    wait.notified().await
                } else {
                    std::future::pending::<()>().await
                }
            })
        }
    }

    /// work 内为目标库制造待落盘工作：建表 + `rows` 行提交（DDL 不写 WAL，
    /// 数据行使 close 的 checkpoint 非零工作）。
    async fn seed_pending_work(db: &Database, rows: usize) {
        db.create_table("t", vec![("id".to_string(), ColumnType::Int)], "id")
            .await
            .unwrap();
        for i in 0..rows {
            match db.execute_sql(&format!("INSERT INTO t VALUES ({i})")).await {
                Ok(SqlOutcome::AffectedRows(_)) => {}
                other => panic!("insert {i} failed: {other:?}"),
            }
        }
    }

    /// MS20-T02（design D3）：执行阶段信号取消后，已注册附加库仍被关闭——
    /// work 内注册并**提交**附加数据（300 行，WAL >1KB 未 checkpoint）后
    /// 挂起；SIGINT 与 SIGTERM 两种原生信号分别见证：退出为 `Signaled(2/15)`，
    /// close 的 checkpoint 截断附加库 WAL，重开可读且 work 内提交的行完整。
    #[tokio::test]
    async fn phase2_signal_closes_attached_databases() {
        for (expected_signum, fire_int) in [(2i32, true), (15, false)] {
            let dir = TempDir::new().unwrap();
            let main_path = dir.path().join("main.db");
            let other_path = dir.path().join("other.db");
            let other_wal = other_path.with_extension("wal");

            let release = Arc::new(Notify::new());
            let work_release = release.clone();
            let work_other = other_path.clone();

            let status = execute_command_inner_mode(
                &main_path,
                None,
                false,
                false,
                None,
                move |_db, session| {
                    let work_release = work_release.clone();
                    let work_other = work_other.clone();
                    Box::pin(async move {
                        // work 内注册附加库并提交数据（本次调用的真实写入，
                        // 非另一实例的预置状态）。
                        let attached = Database::open(&work_other).await.unwrap();
                        seed_pending_work(&attached, 300).await;
                        session.register("o".to_string(), attached);
                        // 已提交且已注册：放行被触发的信号 future。
                        work_release.notify_one();
                        std::future::pending::<ExitStatus>().await
                    })
                },
                signal_factory(release.clone(), fire_int),
                signal_factory(release.clone(), !fire_int),
            )
            .await;

            match status {
                ExitStatus::Signaled(signum) => assert_eq!(
                    signum, expected_signum,
                    "signal must map to Signaled(128+signum)"
                ),
                other => panic!(
                    "expected Signaled({expected_signum}), got {}",
                    other.message().unwrap_or("non-message status")
                ),
            }
            // close 的 checkpoint 是唯一截断来源（默认 16MiB 水位不触发）。
            let wal_after = std::fs::metadata(&other_wal).unwrap().len();
            assert!(
                wal_after < 1024,
                "signal must close attached databases (WAL truncated), got {wal_after} bytes"
            );
            // 重开可读且 work 内提交的行完整。
            let reopened = Database::open(&other_path).await.unwrap();
            match reopened.execute_sql("SELECT COUNT(*) FROM t").await {
                Ok(SqlOutcome::Rows { rows, .. }) => {
                    assert_eq!(
                        rows[0][0],
                        Value::Int(300),
                        "work-committed rows survive close"
                    )
                }
                other => panic!("count query failed: {other:?}"),
            }
            reopened.close().await.unwrap();
        }
    }

    /// MS20-T02（design D3）：附加库 close 失败（checkpoint 位点路径被目录
    /// 占据的注入形态）。两个附加库均有待落盘工作，其一（a）close 失败：
    /// - work 成功 → exit 1 点名失败别名，另一附加库（b）与主库仍完成 close
    ///   （b 的 WAL 截断、主库位点写入——零工作 close 会整体跳过位点）；
    /// - 已有 SQL/锁/密钥/信号状态保持原退出码（关闭失败仅 stderr 记录）。
    /// 失败库已提交数据保留，修复现场后重开可读。失败由位点注入决定，
    /// 断言不依赖 HashMap 遍历序。
    #[tokio::test]
    async fn attached_close_failure_preserves_primary_status() {
        // 场景 1：work 成功 → General 点名失败别名；其余库与主库关闭完成。
        {
            let dir = TempDir::new().unwrap();
            let main_path = dir.path().join("main.db");
            let a_path = dir.path().join("a.db");
            let b_path = dir.path().join("b.db");
            let work_a = a_path.clone();
            let work_b = b_path.clone();

            let status = execute_command_inner_mode(
                &main_path,
                None,
                false,
                false,
                None,
                move |db, session| {
                    let work_a = work_a.clone();
                    let work_b = work_b.clone();
                    Box::pin(async move {
                        let a = Database::open(&work_a).await.unwrap();
                        seed_pending_work(&a, 300).await;
                        let b = Database::open(&work_b).await.unwrap();
                        seed_pending_work(&b, 300).await;
                        // 主库也留待落盘工作：位点写入是「主库 close 完成」
                        // 的直接观察量（零工作 close 跳过位点写入）。
                        db.create_table("mt", vec![("id".to_string(), ColumnType::Int)], "id")
                            .await
                            .unwrap();
                        match db.execute_sql("INSERT INTO mt VALUES (1)").await {
                            Ok(SqlOutcome::AffectedRows(_)) => {}
                            other => panic!("main insert failed: {other:?}"),
                        }
                        session.register("a".to_string(), a);
                        session.register("b".to_string(), b);
                        // 注入 a 的 close 失败：位点路径被目录占据。
                        let site = work_a.with_extension("checkpoint");
                        let _ = std::fs::remove_file(&site);
                        std::fs::create_dir(&site).unwrap();
                        ExitStatus::Success
                    })
                },
                || Box::pin(std::future::pending::<()>()),
                || Box::pin(std::future::pending::<()>()),
            )
            .await;

            match status {
                ExitStatus::General(message) => assert!(
                    message.contains("attached database 'a'"),
                    "close failure must name the failing alias, got: {message}"
                ),
                other => panic!(
                    "expected General (exit 1), got {}",
                    other.message().unwrap_or("non-message status")
                ),
            }
            // b 的 close 完成：WAL 截断（close 前有 300 行未 checkpoint）。
            let b_len = std::fs::metadata(b_path.with_extension("wal"))
                .map(|m| m.len())
                .unwrap_or(0);
            assert!(
                b_len < 1024,
                "healthy attached db must still be closed after a sibling failure, got {b_len}"
            );
            // 主库 close 完成：位点文件写入。
            assert!(
                main_path.with_extension("checkpoint").is_file(),
                "primary close must still run after attached close failure"
            );
            // 失败库已提交数据保留：修复现场后重开。
            let site = a_path.with_extension("checkpoint");
            let _ = std::fs::remove_dir_all(&site);
            let reopened = Database::open(&a_path).await.unwrap();
            match reopened.execute_sql("SELECT COUNT(*) FROM t").await {
                Ok(SqlOutcome::Rows { rows, .. }) => {
                    assert_eq!(
                        rows[0][0],
                        Value::Int(300),
                        "committed rows survive close failure"
                    )
                }
                other => panic!("count query failed: {other:?}"),
            }
            reopened.close().await.unwrap();
        }

        // 场景 2：已有 SQL/锁/密钥/信号状态保持原退出码，不被 close 失败改写。
        let originals = [
            ExitStatus::Sql("original sql failure".to_string(), None),
            ExitStatus::Locked("original lock failure".to_string()),
            ExitStatus::InvalidKey("original key failure".to_string()),
            ExitStatus::Signaled(2),
        ];
        for original in originals {
            let dir = TempDir::new().unwrap();
            let main_path = dir.path().join("main.db");
            let a_path = dir.path().join("a.db");
            let b_path = dir.path().join("b.db");
            let work_a = a_path.clone();
            let work_b = b_path.clone();

            let status = execute_command_inner_mode(
                &main_path,
                None,
                false,
                false,
                None,
                move |db, session| {
                    let work_a = work_a.clone();
                    let work_b = work_b.clone();
                    Box::pin(async move {
                        let a = Database::open(&work_a).await.unwrap();
                        seed_pending_work(&a, 1).await;
                        let b = Database::open(&work_b).await.unwrap();
                        seed_pending_work(&b, 1).await;
                        db.create_table("mt", vec![("id".to_string(), ColumnType::Int)], "id")
                            .await
                            .unwrap();
                        match db.execute_sql("INSERT INTO mt VALUES (1)").await {
                            Ok(SqlOutcome::AffectedRows(_)) => {}
                            other => panic!("main insert failed: {other:?}"),
                        }
                        session.register("a".to_string(), a);
                        session.register("b".to_string(), b);
                        let site = work_a.with_extension("checkpoint");
                        let _ = std::fs::remove_file(&site);
                        std::fs::create_dir(&site).unwrap();
                        original
                    })
                },
                || Box::pin(std::future::pending::<()>()),
                || Box::pin(std::future::pending::<()>()),
            )
            .await;

            match status {
                ExitStatus::Sql(m, _) => assert_eq!(m, "original sql failure"),
                ExitStatus::Locked(m) => assert_eq!(m, "original lock failure"),
                ExitStatus::InvalidKey(m) => assert_eq!(m, "original key failure"),
                ExitStatus::Signaled(s) => assert_eq!(s, 2),
                ExitStatus::General(m) => {
                    panic!("close failure must not override the original status: {m}")
                }
                ExitStatus::Success => panic!("expected the original status, got Success"),
                ExitStatus::Usage(m) => panic!("unexpected Usage: {m}"),
            }
            // 关闭失败只记 stderr，不阻止其余库与主库关闭（位点文件写入）。
            assert!(
                b_path.with_extension("checkpoint").is_file(),
                "healthy attached db must still close (site written)"
            );
            assert!(
                main_path.with_extension("checkpoint").is_file(),
                "primary close must still run"
            );
        }
    }
}
