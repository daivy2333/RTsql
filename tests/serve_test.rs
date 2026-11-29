//! `rtsql serve` 子命令 spawn 真实 TCP 验收（MS59 T7/T8/T9，proposal A10）
//!
//! 全部用例 spawn 真实二进制（`CARGO_BIN_EXE_rtsql`）+ 真实 TCP + libc 信号 +
//! 退出码 + 重开库文件——真实入口观察（无身份证明机制与判定层）。每个 spawn
//! 以独立 TempDir 为 CWD 与 `RTSQL_HOME`（cli_test 先例），stdout/stderr 均为
//! 管道。端口段 15633–15650（S14 矩阵 + 信号 + S16/S17/S18 + help；测试串行
//! M19，用例间端口隔离）。

#![cfg(feature = "network")]

use std::io::Read;
use std::net::SocketAddr;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use rtsql::database::Database;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

// ── 进程与现场 ─────────────────────────────────────────────────────────

struct CliOutput {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// 启动 rtsql 二进制但不等待退出（serve 常驻 + 信号用例需要向存活进程发信号）。
fn spawn_cli(dir: &Path, args: &[&str]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_rtsql"))
        .args(args)
        .current_dir(dir)
        .env("RTSQL_HOME", dir)
        .env_remove("RTSQL_KEY")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rtsql binary")
}

/// 等待子进程退出并收集输出；60s 未退出则 kill 并 panic（拒绝矩阵必须自行
/// 退出；信号用例在各自断言中先收割客户端 EOF 再进入本等待）。
fn wait_child(mut child: Child) -> CliOutput {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match child.try_wait().expect("poll rtsql status") {
            Some(status) => {
                let mut stdout = String::new();
                let mut stderr = String::new();
                child
                    .stdout
                    .take()
                    .unwrap()
                    .read_to_string(&mut stdout)
                    .unwrap();
                child
                    .stderr
                    .take()
                    .unwrap()
                    .read_to_string(&mut stderr)
                    .unwrap();
                return CliOutput {
                    code: status.code(),
                    stdout,
                    stderr,
                };
            }
            None => {
                if Instant::now() > deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("rtsql did not exit within 60s");
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

fn run_cli(dir: &Path, args: &[&str]) -> CliOutput {
    wait_child(spawn_cli(dir, args))
}

/// SIGKILL 兜底停机（不断言退出码的用例用）。
fn kill_child(mut child: Child) {
    unsafe {
        libc::kill(child.id() as i32, libc::SIGKILL);
    }
    let _ = child.wait();
}

/// 每个测试独立的仓库现场：TempDir + 预建 `db/` 集中存储目录。
fn fixture() -> TempDir {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("db")).unwrap();
    dir
}

/// 轮询直到 serve 进程的监听端口可连（bind 完成）。探测连接随即丢弃。
async fn wait_for_listen(addr: SocketAddr) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if TcpStream::connect(addr).await.is_ok() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "serve never started listening on {addr} within 10s"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

// ── 客户端帧构造（pg_extended_test / connection_limit_test 同型，独立实现）──

fn cstr(text: &str) -> Vec<u8> {
    let mut bytes = text.as_bytes().to_vec();
    bytes.push(0);
    bytes
}

/// PG 3.0 StartupMessage（user=test_user database=test_db）。
fn startup_message() -> Vec<u8> {
    let params = b"user\0test_user\0database\0test_db\0";
    let length = 4 + 4 + params.len() + 1;
    let mut msg = Vec::new();
    msg.extend_from_slice(&(length as i32).to_be_bytes());
    msg.extend_from_slice(&196608i32.to_be_bytes());
    msg.extend_from_slice(params);
    msg.push(0);
    msg
}

fn frame(msg_type: u8, payload: &[u8]) -> Vec<u8> {
    let mut message = Vec::with_capacity(5 + payload.len());
    message.push(msg_type);
    message.extend_from_slice(&((payload.len() + 4) as i32).to_be_bytes());
    message.extend_from_slice(payload);
    message
}

fn query_message(sql: &str) -> Vec<u8> {
    let mut payload = cstr(sql);
    payload.pop();
    payload.push(0);
    frame(b'Q', &payload)
}

fn parse_message(name: &str, sql: &str, oids: &[i32]) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(&cstr(name));
    payload.extend_from_slice(&cstr(sql));
    payload.extend_from_slice(&(oids.len() as i16).to_be_bytes());
    for oid in oids {
        payload.extend_from_slice(&oid.to_be_bytes());
    }
    frame(b'P', &payload)
}

fn bind_message(
    portal: &str,
    statement: &str,
    formats: &[i16],
    params: &[Option<&[u8]>],
    result_formats: &[i16],
) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(&cstr(portal));
    payload.extend_from_slice(&cstr(statement));
    payload.extend_from_slice(&(formats.len() as i16).to_be_bytes());
    for format in formats {
        payload.extend_from_slice(&format.to_be_bytes());
    }
    payload.extend_from_slice(&(params.len() as i16).to_be_bytes());
    for param in params {
        match param {
            Some(bytes) => {
                payload.extend_from_slice(&(bytes.len() as i32).to_be_bytes());
                payload.extend_from_slice(bytes);
            }
            None => payload.extend_from_slice(&(-1i32).to_be_bytes()),
        }
    }
    payload.extend_from_slice(&(result_formats.len() as i16).to_be_bytes());
    for format in result_formats {
        payload.extend_from_slice(&format.to_be_bytes());
    }
    frame(b'B', &payload)
}

fn describe_message(kind: u8, name: &str) -> Vec<u8> {
    let mut payload = vec![kind];
    payload.extend_from_slice(&cstr(name));
    frame(b'D', &payload)
}

fn execute_message(portal: &str, max_rows: i32) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(&cstr(portal));
    payload.extend_from_slice(&max_rows.to_be_bytes());
    frame(b'E', &payload)
}

const SYNC_MESSAGE: &[u8] = b"S\0\0\0\x04";

// ── 客户端读取 ─────────────────────────────────────────────────────────

/// 读一条消息 → (type, payload)。连接被服务端关闭时 panic（消息缺失）。
async fn read_message(stream: &mut TcpStream) -> (u8, Vec<u8>) {
    let mut header = [0u8; 5];
    stream.read_exact(&mut header).await.unwrap();
    let length = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
    let mut payload = vec![0u8; length.saturating_sub(4)];
    if !payload.is_empty() {
        stream.read_exact(&mut payload).await.unwrap();
    }
    (header[0], payload)
}

/// 读到 ReadyForQuery 为止。
async fn read_until_ready(stream: &mut TcpStream) -> Vec<(u8, Vec<u8>)> {
    let mut messages = Vec::new();
    loop {
        let message = read_message(stream).await;
        let done = message.0 == b'Z';
        messages.push(message);
        if done {
            return messages;
        }
    }
}

/// 完成 3.0 握手（消费启动响应到 ReadyForQuery）。
async fn handshake(stream: &mut TcpStream) {
    stream.write_all(&startup_message()).await.unwrap();
    let messages = read_until_ready(stream).await;
    let types: Vec<u8> = messages.iter().map(|(t, _)| *t).collect();
    assert_eq!(types, vec![b'R', b'S', b'S', b'S', b'K', b'Z'], "handshake");
    assert_eq!(messages.last().unwrap().1, b"I");
}

/// 简单查询并读到 ReadyForQuery。
async fn simple_query(stream: &mut TcpStream, sql: &str) -> Vec<(u8, Vec<u8>)> {
    stream.write_all(&query_message(sql)).await.unwrap();
    read_until_ready(stream).await
}

/// CommandComplete 载荷 → tag。
fn command_tag(payload: &[u8]) -> String {
    let end = payload
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(payload.len());
    String::from_utf8_lossy(&payload[..end]).to_string()
}

/// PostgreSQL 3.0 StartupMessage（connection_limit_test 同型：排队观测用
/// 首块读取，不消费到 RFQ）。
fn build_startup(user: &str, database: &str) -> Vec<u8> {
    let params_str = format!("user\0{}\0database\0{}\0", user, database);
    let params = params_str.as_bytes();
    let length = 4 + 4 + params.len() + 1;
    let mut msg = Vec::new();
    msg.extend_from_slice(&(length as i32).to_be_bytes());
    msg.extend_from_slice(&196608i32.to_be_bytes());
    msg.extend_from_slice(params);
    msg.push(0);
    msg
}

/// 首块响应含 AuthenticationOk（'R'）。
fn has_auth_ok(buf: &[u8]) -> bool {
    buf.windows(1).any(|w| w[0] == b'R')
}

/// 发送 StartupMessage 并限时读首块响应（connection_limit_test 同型）。
async fn try_handshake(client: &mut TcpStream) -> Result<Vec<u8>, ()> {
    let startup = build_startup("test", "test");
    client.write_all(&startup).await.map_err(|_| ())?;

    let mut buf = vec![0u8; 512];
    let result = tokio::time::timeout(Duration::from_secs(2), client.read(&mut buf)).await;
    match result {
        Ok(Ok(n)) => {
            buf.truncate(n);
            Ok(buf)
        }
        Ok(Err(_)) => Err(()),
        Err(_elapsed) => Err(()),
    }
}

/// 限时握手成功断言。
async fn assert_handshake_ok(client: &mut TcpStream, label: &str) {
    let resp = try_handshake(client).await;
    assert!(resp.is_ok(), "{label}: handshake timed out");
    assert!(
        has_auth_ok(&resp.unwrap()),
        "{label}: response missing AuthenticationOk"
    );
}

// ── S14：serve 正路径（T7）─────────────────────────────────────────────

/// S14（R1）正路径：spawn `rtsql serve` → 端口可连 → 3.0 握手成功 →
/// `Q` `SELECT 1` 正常响应。T7 阶段无信号接线，SIGKILL 兜底停机（用例不断言
/// 数据与停机行为）。
#[tokio::test]
async fn serve_starts_and_accepts_pg_handshake() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(out.code, Some(0), "new app failed: {}", out.stderr);

    let addr: SocketAddr = "127.0.0.1:15633".parse().unwrap();
    let child = spawn_cli(dir.path(), &["serve", "app", "--listen", "127.0.0.1:15633"]);
    wait_for_listen(addr).await;

    let mut client = TcpStream::connect(addr).await.unwrap();
    handshake(&mut client).await;
    let responses = simple_query(&mut client, "SELECT 1").await;
    let types: Vec<u8> = responses.iter().map(|(t, _)| *t).collect();
    assert_eq!(types, vec![b'T', b'D', b'C', b'Z'], "SELECT 1 response");
    assert_eq!(command_tag(&responses[2].1), "SELECT 1");

    kill_child(child);
}

// ── S14：打开选项与失败退出码矩阵（T7）────────────────────────────────

/// S14（R1）：库不存在 → exit 1，文案指引 `rtsql new`。
#[test]
fn serve_rejects_missing_db_exit_1() {
    let dir = fixture();
    let out = run_cli(
        dir.path(),
        &["serve", "nosuchdb", "--listen", "127.0.0.1:15634"],
    );
    assert_eq!(
        out.code,
        Some(1),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("does not exist") && out.stderr.contains("rtsql new"),
        "stderr must name the missing db and the create command: {:?}",
        out.stderr
    );
}

/// S14（R1）：错钥打开加密库 → exit 5。
#[test]
fn serve_rejects_wrong_key_exit_5() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "--key", "pw", "app"]);
    assert_eq!(out.code, Some(0), "new --key failed: {}", out.stderr);

    let out = run_cli(
        dir.path(),
        &[
            "--key",
            "wrong",
            "serve",
            "app",
            "--listen",
            "127.0.0.1:15635",
        ],
    );
    assert_eq!(
        out.code,
        Some(5),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("invalid key"),
        "stderr must carry the invalid key error: {:?}",
        out.stderr
    );
}

/// S14（R1）：库被独占锁持有 → exit 4（默认锁等待预算耗尽后拒绝）。
#[test]
fn serve_rejects_locked_db_exit_4() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(out.code, Some(0), "new app failed: {}", out.stderr);

    let db_file = dir.path().join("db/app.db");
    let holder = std::fs::File::open(&db_file).unwrap();
    holder.try_lock().expect("test process acquires flock");

    let out = run_cli(dir.path(), &["serve", "app", "--listen", "127.0.0.1:15636"]);
    assert_eq!(
        out.code,
        Some(4),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("database is locked"),
        "stderr must carry the lock error: {:?}",
        out.stderr
    );
}

/// S14（R1）：`:memory:` → exit 2（生命周期名单文案不变）。
#[test]
fn serve_rejects_memory_db_exit_2() {
    let dir = fixture();
    let out = run_cli(
        dir.path(),
        &["serve", ":memory:", "--listen", "127.0.0.1:15637"],
    );
    assert_eq!(
        out.code,
        Some(2),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("only supported by the main command"),
        "stderr must carry the lifecycle guard message: {:?}",
        out.stderr
    );
}

/// S14（R1）：`--max-connections 0` → exit 2 点名。
#[test]
fn serve_rejects_zero_max_connections_exit_2() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(out.code, Some(0), "new app failed: {}", out.stderr);

    let out = run_cli(
        dir.path(),
        &[
            "serve",
            "app",
            "--listen",
            "127.0.0.1:15638",
            "--max-connections",
            "0",
        ],
    );
    assert_eq!(
        out.code,
        Some(2),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("--max-connections must be at least 1"),
        "stderr must name the zero max-connections rejection: {:?}",
        out.stderr
    );
}

/// S14（R1）：`--listen not-an-addr` → exit 2 回显非法值。
#[test]
fn serve_rejects_invalid_listen_exit_2() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(out.code, Some(0), "new app failed: {}", out.stderr);

    let out = run_cli(dir.path(), &["serve", "app", "--listen", "not-an-addr"]);
    assert_eq!(
        out.code,
        Some(2),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("not-an-addr"),
        "stderr must echo the invalid listen value: {:?}",
        out.stderr
    );
}

/// S14（R1）：`--readonly` 子命令拒绝 → exit 2（既有文案）。
#[test]
fn serve_rejects_readonly_exit_2() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(out.code, Some(0), "new app failed: {}", out.stderr);

    let out = run_cli(
        dir.path(),
        &["--readonly", "serve", "app", "--listen", "127.0.0.1:15640"],
    );
    assert_eq!(
        out.code,
        Some(2),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr
            .contains("--readonly is only supported by the main command"),
        "stderr must carry the readonly guard message: {:?}",
        out.stderr
    );
}

/// S14（R1）：bind 失败（端口被占）→ exit 1，文案点名地址（io 原文保留）。
#[tokio::test]
async fn serve_bind_failure_exit_1_names_address() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(out.code, Some(0), "new app failed: {}", out.stderr);

    // 测试进程先占用端口，serve 同地址 bind 必败。
    let blocker = std::net::TcpListener::bind("127.0.0.1:15641").unwrap();

    let out = run_cli(dir.path(), &["serve", "app", "--listen", "127.0.0.1:15641"]);
    assert_eq!(
        out.code,
        Some(1),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("127.0.0.1:15641"),
        "stderr must name the bind address: {:?}",
        out.stderr
    );

    drop(blocker);
}

// ── S17：max-connections 限流排队（T7）────────────────────────────────

/// S17（R3）：`--max-connections 1` 下第二连接 TCP 可连但握手响应延迟到
/// 首连接断开后到达（TCP 层排队，不被拒绝）。
#[tokio::test]
async fn serve_max_connections_one_queues_second_handshake() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(out.code, Some(0), "new app failed: {}", out.stderr);

    let addr: SocketAddr = "127.0.0.1:15647".parse().unwrap();
    let child = spawn_cli(
        dir.path(),
        &[
            "serve",
            "app",
            "--listen",
            "127.0.0.1:15647",
            "--max-connections",
            "1",
        ],
    );
    wait_for_listen(addr).await;
    // 等待探测连接的处理器任务收尾（释放唯一槽位）。
    tokio::time::sleep(Duration::from_millis(200)).await;

    let mut conn_a = TcpStream::connect(addr).await.unwrap();
    assert_handshake_ok(&mut conn_a, "connA (only slot)").await;

    // B：TCP 层可连但处理器排队——2s 内无握手响应。
    let mut conn_b = TcpStream::connect(addr).await.unwrap();
    conn_b
        .write_all(&build_startup("test", "test"))
        .await
        .unwrap();
    let mut buf = vec![0u8; 512];
    let queued = tokio::time::timeout(Duration::from_secs(2), conn_b.read(&mut buf)).await;
    assert!(
        queued.is_err(),
        "connB: expected timeout — semaphore full, handler NOT started"
    );

    // A 断开释放槽位后，B 的握手响应到达。
    drop(conn_a);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut buf2 = vec![0u8; 512];
    let n = tokio::time::timeout(Duration::from_secs(2), conn_b.read(&mut buf2))
        .await
        .expect("connB: handler should start after connA dropped")
        .expect("connB: read error");
    assert!(
        has_auth_ok(&buf2[..n]),
        "connB: response missing AuthenticationOk after slot released"
    );

    kill_child(child);
}

// ── S18 + A10：serve 进程上的扩展批全链与并发写（T7）──────────────────

/// S18（R3/R4）：spawn 二进制的 serve 进程上双连接交错扩展批 INSERT（都成功、
/// 行都在）+ Parse/Bind/Describe/Execute/Sync 全链完成。
#[tokio::test]
async fn serve_extended_query_full_chain_and_concurrent_writes() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(out.code, Some(0), "new app failed: {}", out.stderr);

    let addr: SocketAddr = "127.0.0.1:15648".parse().unwrap();
    let child = spawn_cli(dir.path(), &["serve", "app", "--listen", "127.0.0.1:15648"]);
    wait_for_listen(addr).await;

    let mut client_a = TcpStream::connect(addr).await.unwrap();
    handshake(&mut client_a).await;
    let mut client_b = TcpStream::connect(addr).await.unwrap();
    handshake(&mut client_b).await;

    let responses = simple_query(
        &mut client_a,
        "CREATE TABLE t (id INT PRIMARY KEY, name STRING)",
    )
    .await;
    assert_eq!(command_tag(&responses[0].1), "INSERT 0");

    // A 与 B 交错扩展批 INSERT（各自 Parse/Bind/Execute/Sync）。
    async fn extended_insert(client: &mut TcpStream, id: &str, name: &str) {
        client
            .write_all(&parse_message("", "INSERT INTO t VALUES ($1, $2)", &[]))
            .await
            .unwrap();
        client
            .write_all(&bind_message(
                "",
                "",
                &[],
                &[Some(id.as_bytes()), Some(name.as_bytes())],
                &[],
            ))
            .await
            .unwrap();
        client.write_all(&execute_message("", 0)).await.unwrap();
        client.write_all(SYNC_MESSAGE).await.unwrap();
        let messages = read_until_ready(client).await;
        let types: Vec<u8> = messages.iter().map(|(t, _)| *t).collect();
        assert_eq!(types, vec![b'1', b'2', b'C', b'Z'], "insert from {name}");
        assert_eq!(command_tag(&messages[2].1), "INSERT 1");
    }
    extended_insert(&mut client_a, "1", "from-a").await;
    extended_insert(&mut client_b, "2", "from-b").await;
    extended_insert(&mut client_a, "3", "from-a2").await;
    extended_insert(&mut client_b, "4", "from-b2").await;

    // 扩展批全链（Parse/Bind/Describe(S)/Describe(P)/Execute/Sync）——期望
    // 序列沿 pg_extended_test 既有见证。
    client_a
        .write_all(&parse_message("", "SELECT name FROM t WHERE id = $1", &[]))
        .await
        .unwrap();
    client_a
        .write_all(&bind_message("", "", &[], &[Some(b"1")], &[]))
        .await
        .unwrap();
    client_a
        .write_all(&describe_message(b'S', ""))
        .await
        .unwrap();
    client_a
        .write_all(&describe_message(b'P', ""))
        .await
        .unwrap();
    client_a.write_all(&execute_message("", 0)).await.unwrap();
    client_a.write_all(SYNC_MESSAGE).await.unwrap();
    let messages = read_until_ready(&mut client_a).await;
    let types: Vec<u8> = messages.iter().map(|(t, _)| *t).collect();
    assert_eq!(
        types,
        vec![b'1', b'2', b't', b'T', b'T', b'D', b'C', b'Z'],
        "extended batch full chain"
    );
    assert_eq!(command_tag(&messages[6].1), "SELECT 1");

    let responses = simple_query(&mut client_a, "SELECT name FROM t").await;
    let data_rows = responses.iter().filter(|(t, _)| *t == b'D').count();
    assert_eq!(data_rows, 4, "all interleaved writes visible");

    kill_child(child);
}

// ── S19：serve --help 文档（T7 定义 / T9 核对）────────────────────────

/// S19（R10）：`serve --help` 说明 `--listen`/`--max-connections` 与停机信号。
#[test]
fn serve_help_documents_flags() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["serve", "--help"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("--listen"),
        "help must document --listen: {:?}",
        out.stdout
    );
    assert!(
        out.stdout.contains("--max-connections"),
        "help must document --max-connections: {:?}",
        out.stdout
    );
    assert!(
        out.stdout.contains("SIGINT") && out.stdout.contains("SIGTERM"),
        "help must document the shutdown signals: {:?}",
        out.stdout
    );
}

// ── S15/S16：信号接线（T8）────────────────────────────────────────────

/// S15/S16 夹具行数：源表行数（statement_cancellation_test 形态——毫秒级
/// 推进、秒级完成；20k 行使提交远晚于信号时点约 1s）。
const S16_SOURCE_ROWS: i64 = 20_000;

/// 打开阶段守护夹具行数：WAL 大于 2048 字节即可（观测物 = WAL 未被 close
/// 截断；打开阻塞由 holder 持锁保证，与恢复耗时无关）。
const OPEN_PHASE_WAL_ROWS: i64 = 2_000;

/// 建表 + 预置 `t`（分块事务）+ 空 `t2`，close 落盘（S16 慢 DML 源）。
async fn build_slow_dml_fixture(dir: &Path) {
    let path = dir.join("db/app.db");
    let db = Database::open(&path).await.unwrap();
    db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, v INT)")
        .await
        .unwrap();
    db.execute_sql("CREATE TABLE t2 (id INT PRIMARY KEY)")
        .await
        .unwrap();
    const CHUNK: i64 = 50;
    let mut done = 0;
    while done < S16_SOURCE_ROWS {
        let tx = db.begin().await.unwrap();
        for i in done..(done + CHUNK).min(S16_SOURCE_ROWS) {
            db.execute_in_tx(&format!("INSERT INTO t VALUES ({i}, {i})"), &tx)
                .await
                .unwrap();
        }
        db.commit(tx).await.unwrap();
        done += CHUNK;
    }
    db.close().await.unwrap();
}

/// 建表 + 分块插入后 drop 不 close——WAL 保留全部 redo（cli_test
/// `build_big_wal` 形态；打开阶段守护用例的「WAL 未 close」观测物）。
async fn build_big_wal_fixture(dir: &Path) {
    let path = dir.join("db/app.db");
    let db = Database::open(&path).await.unwrap();
    db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY)")
        .await
        .unwrap();
    const CHUNK: i64 = 50;
    let mut done = 0;
    while done < OPEN_PHASE_WAL_ROWS {
        let tx = db.begin().await.unwrap();
        for i in done..(done + CHUNK).min(OPEN_PHASE_WAL_ROWS) {
            db.execute_in_tx(&format!("INSERT INTO t VALUES ({i})"), &tx)
                .await
                .unwrap();
        }
        db.commit(tx).await.unwrap();
        done += CHUNK;
    }
    drop(db);
}

/// 重开库查询行数（assert_row_count_intact 形态）。
fn assert_query_rows(dir: &Path, sql: &str, expected: serde_json::Value) {
    let out = run_cli(dir, &["app", sql]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["rows"], expected, "query: {sql}");
}

/// S15（R2）：运行阶段 SIGINT/SIGTERM → 活动连接关闭（EOF）、drain、close
/// （checkpoint）、exit 0、输出含 shutting down、重开库数据完好。
async fn graceful_shutdown_exits_zero(signum: i32, listen: &str) {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(out.code, Some(0), "new app failed: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "CREATE TABLE users (id INT PRIMARY KEY, name STRING)",
        ],
    );
    assert_eq!(out.code, Some(0), "create failed: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &["app", "INSERT INTO users VALUES (1, 'Alice')"],
    );
    assert_eq!(out.code, Some(0), "insert failed: {}", out.stderr);

    let addr: SocketAddr = listen.parse().unwrap();
    let child = spawn_cli(dir.path(), &["serve", "app", "--listen", listen]);
    wait_for_listen(addr).await;

    let mut client = TcpStream::connect(addr).await.unwrap();
    handshake(&mut client).await;

    let rc = unsafe { libc::kill(child.id() as i32, signum) };
    assert_eq!(rc, 0, "kill({signum}) failed");

    // 活动连接被关闭：客户端读得 EOF（drain 完成 = run 返回）。
    let mut byte = [0u8; 1];
    let n = tokio::time::timeout(Duration::from_secs(5), client.read(&mut byte))
        .await
        .expect("client read must not hang after signal")
        .expect("read error");
    assert_eq!(n, 0, "active connection socket must be closed by shutdown");

    let out = wait_child(child);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stdout.contains("Server shutting down"),
        "stdout must contain the shutting down line: {:?}",
        out.stdout
    );

    // 重开库数据完好（close 的 checkpoint 已落盘）。
    assert_query_rows(
        dir.path(),
        "SELECT COUNT(*) FROM users",
        serde_json::json!([[1]]),
    );
}

/// S15（R2）：运行阶段 SIGTERM → exit 0。
#[tokio::test]
async fn sigterm_graceful_shutdown_exits_zero() {
    graceful_shutdown_exits_zero(libc::SIGTERM, "127.0.0.1:15642").await;
}

/// S15（R2）：运行阶段 SIGINT → exit 0（同型）。
#[tokio::test]
async fn sigint_graceful_shutdown_exits_zero() {
    graceful_shutdown_exits_zero(libc::SIGINT, "127.0.0.1:15643").await;
}

/// S15（R2）打开阶段守护（重构分支）：库被 holder 持锁 → serve 在打开阶段
/// 阻塞 → SIGTERM → exit 143 + WAL 未 close。T7 现状下信号默认处置同为
/// 143（改前 GREEN）；接线后映射路径仍 143（改后 GREEN）。
#[tokio::test]
async fn sigterm_during_open_phase_maps_to_143() {
    let dir = fixture();
    build_big_wal_fixture(dir.path()).await;

    let db_file = dir.path().join("db/app.db");
    let holder = std::fs::File::open(&db_file).unwrap();
    holder.try_lock().expect("test process acquires flock");

    let child = spawn_cli(dir.path(), &["serve", "app", "--listen", "127.0.0.1:15644"]);
    // 短暂等待使子进程越过参数解析进入打开阶段（锁被持有，打开阻塞不限时）。
    // 信号无论落在处理器安装前（默认处置）还是安装后（映射路径），退出码同值。
    std::thread::sleep(Duration::from_millis(500));
    let rc = unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    assert_eq!(rc, 0, "kill(SIGTERM) failed");

    let out = wait_child(child);
    assert_eq!(
        out.code,
        Some(143),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );

    // 打开阶段信号走无 close 分支——WAL 保持未截断的大文件（cli_test
    // :836–847 观测物形态同型）。
    let wal_len = std::fs::metadata(dir.path().join("db/app.wal"))
        .expect("wal file must exist")
        .len();
    assert!(
        wal_len > 2048,
        "open-phase signal must not run close(): WAL still large, got {wal_len} bytes"
    );

    drop(holder);
}

/// S15（R2）打开阶段守护：SIGINT → exit 130（同型）。
#[tokio::test]
async fn sigint_during_open_phase_maps_to_130() {
    let dir = fixture();
    build_big_wal_fixture(dir.path()).await;

    let db_file = dir.path().join("db/app.db");
    let holder = std::fs::File::open(&db_file).unwrap();
    holder.try_lock().expect("test process acquires flock");

    let child = spawn_cli(dir.path(), &["serve", "app", "--listen", "127.0.0.1:15645"]);
    std::thread::sleep(Duration::from_millis(500));
    let rc = unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
    assert_eq!(rc, 0, "kill(SIGINT) failed");

    let out = wait_child(child);
    assert_eq!(
        out.code,
        Some(130),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );

    let wal_len = std::fs::metadata(dir.path().join("db/app.wal"))
        .expect("wal file must exist")
        .len();
    assert!(
        wal_len > 2048,
        "open-phase signal must not run close(): WAL still large, got {wal_len} bytes"
    );

    drop(holder);
}

/// S16（R2）：进行中写语句 SIGTERM → 该语句未提交、重开库不可见（引擎
/// 取消合同：abort 丢弃语句 future = 取消事件；提交完成未送达视为已提交
/// 是合法另一分支，夹具规模使提交远晚于信号时点）。
#[tokio::test]
async fn shutdown_cancels_in_flight_statement() {
    let dir = fixture();
    build_slow_dml_fixture(dir.path()).await;

    let addr: SocketAddr = "127.0.0.1:15646".parse().unwrap();
    let child = spawn_cli(dir.path(), &["serve", "app", "--listen", "127.0.0.1:15646"]);
    wait_for_listen(addr).await;

    let mut client = TcpStream::connect(addr).await.unwrap();
    handshake(&mut client).await;

    // 慢 DML（一条隐式事务、20000 行）开始执行；提交远晚于信号时点。
    client
        .write_all(&query_message("INSERT INTO t2 SELECT id FROM t"))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(1000)).await;

    let rc = unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    assert_eq!(rc, 0, "kill(SIGTERM) failed");

    // 连接被关闭（abort = 取消事件），进程优雅退出。
    let mut byte = [0u8; 1];
    let n = tokio::time::timeout(Duration::from_secs(5), client.read(&mut byte))
        .await
        .expect("client read must not hang after signal")
        .expect("read error");
    assert_eq!(n, 0, "in-flight connection must be closed by shutdown");

    let out = wait_child(child);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );

    // 重开库：未提交语句不可见（WAL 恢复期 uncommitted 清理）。
    assert_query_rows(
        dir.path(),
        "SELECT COUNT(*) FROM t2",
        serde_json::json!([[0]]),
    );
}
