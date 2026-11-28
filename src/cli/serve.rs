//! `rtsql serve` 子命令编排（MS59 T7/T8）——常驻 PG 3.0 服务入口。
//!
//! 生命周期一条线：`resolve_main_db_path`（存在性/`:memory:` 既有面）→ 参数
//! 校验（`--listen`/`--max-connections`，开库前点名拒绝 exit 2，零副作用）→
//! `open_with_env`（读写打开；aborted = 打开阶段信号 select）→ `Server::new`
//! → 运行阶段 select（run 完成 / SIGINT / SIGTERM → `token.cancel()` → 等待
//! drain 完成后才收尾）→ `finish`（close = checkpoint，退出码映射沿用 CLI
//! 既有矩阵）。bind 失败以编排层文案点名地址（`NetworkError::Io` 的 Display
//! 不含请求地址）。
//!
//! 信号形态（D10，先例 `execute_session_command`）：一对持久信号源先于打开
//! 创建、贯穿打开与运行两阶段。打开阶段信号 → `Signaled(2/15)`（130/143，
//! 无 close）；运行阶段信号 → cancel 后等待 run 收割（T6 的 JoinSet drain 在
//! run 内完成）再 close。run 必须 spawn——若 select 直接持有 run future，信号
//! 分支结束后 future 被 drop，drain 永不执行。

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use super::session::{os_signal, SignalKind};
use super::{
    finish, open_with_env, resolve_main_db_path, AttachSession, CliStreams, ExitStatus,
    GlobalStreams,
};
use crate::network::Server;

/// `--listen` 缺省地址（A1）。
const DEFAULT_LISTEN: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 5432);

/// `--max-connections` 缺省值（A2）。
const DEFAULT_MAX_CONNECTIONS: usize = 16;

/// `rtsql serve` 的执行依据：一对持久信号源贯穿两阶段，运行阶段 run spawn +
/// select（T8；drain 编排边界见模块文档）。
pub(super) async fn run_serve(
    db: &str,
    listen: Option<&str>,
    max_connections: Option<usize>,
    password: Option<&str>,
    lock_wait: Option<Duration>,
) -> ExitStatus {
    let (db_path, _memory) = match resolve_main_db_path(db, false) {
        Ok(resolved) => resolved,
        Err(status) => return status,
    };
    // 参数校验在开库之前（拒绝路径零副作用——与 RTSQL_BUSY_TIMEOUT 等环境
    // 通道同一纪律）。`--listen` 不用 clap 内建 SocketAddr value_parser：解析
    // 失败的 usage 文案不回显参数值，与项目代码侧校验纪律不同型。
    let listen_addr = match listen {
        Some(raw) => match SocketAddr::from_str(raw) {
            Ok(addr) => addr,
            Err(_) => {
                return ExitStatus::Usage(format!(
                    "invalid --listen value {raw:?}: expected an address like 127.0.0.1:5432"
                ))
            }
        },
        None => DEFAULT_LISTEN,
    };
    let max_connections = max_connections.unwrap_or(DEFAULT_MAX_CONNECTIONS);
    if max_connections == 0 {
        return ExitStatus::Usage("--max-connections must be at least 1".to_string());
    }

    // 一对持久信号源先于打开创建（design D10）：tokio 注册的 libc 处理器一旦
    // 装上不再注销，打开阶段与运行阶段共用同一对流，两对流之间的信号不丢失。
    let mut sigint = os_signal(SignalKind::Interrupt);
    let mut sigterm = os_signal(SignalKind::Terminate);

    let db = match open_with_env(&db_path, password, false, false, lock_wait, async {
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

    let database = Arc::new(db);
    let server = Server::new(listen_addr, database.clone(), max_connections);
    let shutdown = server.shutdown_token();
    // run 必须 spawn：信号分支结束后 select 直接持有的 run future 会被 drop，
    // run 内部的 drain（T6 的 abort_all + join 收割）永不执行。
    let mut run_handle = tokio::spawn(server.run());

    // 运行阶段：run 完成 / SIGINT / SIGTERM 三分支竞争。信号分支只 cancel，
    // run 的收割在汇合点统一 await——drain 完成后才进入 close（A3/A4）。
    let mut run_result = None;
    tokio::select! {
        result = &mut run_handle => run_result = Some(result),
        _ = sigterm.wait() => shutdown.cancel(),
        _ = sigint.wait() => shutdown.cancel(),
    }
    let run_result = match run_result {
        Some(result) => result,
        // select 临时值（含 `&mut run_handle` 分支 future）已 drop，此处新
        // 借用安全：等待 run 收割（drain）完成。
        None => (&mut run_handle).await,
    };

    // Err 映射点名地址（bind 失败是主用例；accept 运行期错误同路透传——
    // 语义保持 `result?` 现状，只在此处统一格式化）。
    let status = match run_result {
        Ok(Ok(())) => ExitStatus::Success,
        Ok(Err(e)) => ExitStatus::General(format!("failed to serve on {listen_addr}: {e}")),
        Err(join_error) => ExitStatus::General(format!("serve task failed: {join_error}")),
    };

    let mut attach_session = AttachSession::default();
    let mut streams = GlobalStreams;
    let io: &mut (dyn CliStreams + Send) = &mut streams;
    finish(&database, &mut attach_session, status, io).await
}
