//! PG Extended Query lib Server 真实 TCP 验收（MS59 T4/T5，proposal A10）
//!
//! 协议行为经 lib `Server` 的真实 TCP 连接验收：简单查询字节不变与 Terminate
//! 干净断开（S1）、扩展批全链（S4）、`Q` 与扩展批交错（S13）、并发连接写
//! （S18）、启动协商 SSL/GSSENC/CancelRequest（S2/S3，T5）、Simple Query
//! Bool 保真（S20，ISS45）、Simple Query Float 保真（ISS46）、Simple
//! RowDescription 声明列类型（ISS47）、停机 drain 活动连接关闭（S15，T6）。

#![cfg(feature = "network")]
use std::sync::Arc;

use rtsql::database::Database;
use rtsql::network::Server;
use tempfile::NamedTempFile;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// 端口段 15533–15542（既有 pg_integration_test 用 15433 段；测试串行 M19）。
async fn start_test_server(port: u16) -> (Server, std::net::SocketAddr, NamedTempFile) {
    let temp_file = NamedTempFile::new().unwrap();
    let database = Arc::new(Database::open(temp_file.path()).await.unwrap());
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let server = Server::new(addr, database, 64);
    (server, addr, temp_file)
}

async fn spawn_server(server: Server) -> tokio::task::JoinHandle<()> {
    let handle = tokio::spawn(async move {
        let _ = server.run().await;
    });
    // 服务就绪等待（pg_integration_test 先例）
    tokio::time::sleep(tokio::time::Duration::from_millis(200)).await;
    handle
}

// ── 客户端帧构造 ───────────────────────────────────────────────────────

fn cstr(text: &str) -> Vec<u8> {
    let mut bytes = text.as_bytes().to_vec();
    bytes.push(0);
    bytes
}

/// PG 3.0 StartupMessage。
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

/// 8 字节启动协商请求（SSLRequest 80877103 / GSSENCRequest 80877104 /
/// CancelRequest 80877102）。
fn negotiation_request(code: i32) -> Vec<u8> {
    let mut msg = Vec::new();
    msg.extend_from_slice(&8i32.to_be_bytes());
    msg.extend_from_slice(&code.to_be_bytes());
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
const TERMINATE_MESSAGE: &[u8] = b"X\0\0\0\x04";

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
    assert_eq!(types, vec![b'R', b'S', b'S', b'S', b'K', b'Z']);
    assert_eq!(messages.last().unwrap().1, b"I");
}

/// 简单查询并读到 ReadyForQuery。
async fn simple_query(stream: &mut TcpStream, sql: &str) -> Vec<(u8, Vec<u8>)> {
    stream.write_all(&query_message(sql)).await.unwrap();
    read_until_ready(stream).await
}

/// ErrorResponse 载荷 → (SQLSTATE, message)。
fn error_fields(payload: &[u8]) -> (String, String) {
    let mut code = String::new();
    let mut message = String::new();
    let mut rest = payload;
    while let Some((&field, tail)) = rest.split_first() {
        if field == 0 {
            break;
        }
        let end = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
        let value = String::from_utf8_lossy(&tail[..end]).to_string();
        match field {
            b'C' => code = value,
            b'M' => message = value,
            _ => {}
        }
        rest = &tail[(end + 1).min(tail.len())..];
    }
    (code, message)
}

/// CommandComplete 载荷 → tag。
fn command_tag(payload: &[u8]) -> String {
    let end = payload
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(payload.len());
    String::from_utf8_lossy(&payload[..end]).to_string()
}

// ── S1：握手与简单查询字节不变 ─────────────────────────────────────────

/// S1（R9）：`Q` 的响应字节逐字节不变（T/D/C/Z 结构与载荷按 PG 3.0 规范
/// 独立构造，不引用实现代码）；`X` 干净断开且服务可重连。
#[tokio::test]
async fn simple_query_bytes_unchanged_and_terminate_closes_cleanly() {
    let (server, addr, _temp_file) = start_test_server(15533).await;
    let _task = spawn_server(server).await;

    let mut client = TcpStream::connect(addr).await.unwrap();
    handshake(&mut client).await;

    let responses = simple_query(&mut client, "SELECT 1").await;

    // 按 PG 3.0 规范逐字节构造期望响应（Simple 路径现状即基线）。
    let mut expected = Vec::new();
    // RowDescription：1 字段 "col0"，Int（OID 23）
    expected.push(b'T');
    expected.extend_from_slice(&29i32.to_be_bytes());
    expected.extend_from_slice(&1i16.to_be_bytes());
    expected.extend_from_slice(b"col0\0");
    expected.extend_from_slice(&0i32.to_be_bytes()); // table OID
    expected.extend_from_slice(&0i16.to_be_bytes()); // column attr
    expected.extend_from_slice(&23i32.to_be_bytes()); // type OID
    expected.extend_from_slice(&4i16.to_be_bytes()); // type size
    expected.extend_from_slice(&(-1i32).to_be_bytes()); // type modifier
    expected.extend_from_slice(&0i16.to_be_bytes()); // format code (text)
                                                     // DataRow：1 列 "1"
    expected.push(b'D');
    expected.extend_from_slice(&11i32.to_be_bytes());
    expected.extend_from_slice(&1i16.to_be_bytes());
    expected.extend_from_slice(&1i32.to_be_bytes());
    expected.extend_from_slice(b"1");
    // CommandComplete
    expected.push(b'C');
    expected.extend_from_slice(&13i32.to_be_bytes());
    expected.extend_from_slice(b"SELECT 1\0");
    // ReadyForQuery
    expected.push(b'Z');
    expected.extend_from_slice(&5i32.to_be_bytes());
    expected.push(b'I');

    let actual: Vec<u8> = responses
        .iter()
        .flat_map(|(t, p)| {
            let mut bytes = vec![*t];
            bytes.extend_from_slice(&((p.len() + 4) as i32).to_be_bytes());
            bytes.extend_from_slice(p);
            bytes
        })
        .collect();
    assert_eq!(actual, expected, "simple query response bytes");

    // Terminate：连接干净关闭（读到 EOF），服务继续可接受新连接
    client.write_all(TERMINATE_MESSAGE).await.unwrap();
    let mut byte = [0u8; 1];
    let n = client.read(&mut byte).await.unwrap();
    assert_eq!(n, 0, "connection must close after Terminate");
    drop(client);

    // 重连 + 握手成功
    let mut client = TcpStream::connect(addr).await.unwrap();
    handshake(&mut client).await;
}

// ── S4 + S13：扩展批全链与 Q 交错 ──────────────────────────────────────

/// S4（R4/R5/R6/R7）+ S13（R8/R9）：扩展批全链经真实 TCP，`Q` 与扩展批
/// 交错互不干扰。
#[tokio::test]
async fn extended_query_full_chain_over_tcp() {
    let (server, addr, _temp_file) = start_test_server(15534).await;
    let _task = spawn_server(server).await;

    let mut client = TcpStream::connect(addr).await.unwrap();
    handshake(&mut client).await;

    // 建表与数据（简单查询通道）
    let responses = simple_query(
        &mut client,
        "CREATE TABLE t (id INT PRIMARY KEY, name STRING)",
    )
    .await;
    assert_eq!(command_tag(&responses[0].1), "INSERT 0");
    let responses = simple_query(&mut client, "INSERT INTO t VALUES (1, 'alice')").await;
    assert_eq!(command_tag(&responses[0].1), "INSERT 1");

    // 扩展批：Parse + Bind + Describe(S) + Describe(P) + Execute + Sync
    client
        .write_all(&parse_message("", "SELECT name FROM t WHERE id = $1", &[]))
        .await
        .unwrap();
    client
        .write_all(&bind_message("p1", "", &[0], &[Some(b"1")], &[]))
        .await
        .unwrap();
    client.write_all(&describe_message(b'S', "")).await.unwrap();
    client
        .write_all(&describe_message(b'P', "p1"))
        .await
        .unwrap();
    client.write_all(&execute_message("p1", 0)).await.unwrap();
    client.write_all(SYNC_MESSAGE).await.unwrap();

    let mut messages = Vec::new();
    loop {
        let message = read_message(&mut client).await;
        let done = message.0 == b'Z';
        messages.push(message);
        if done {
            break;
        }
    }
    let types: Vec<u8> = messages.iter().map(|(t, _)| *t).collect();
    assert_eq!(
        types,
        vec![b'1', b'2', b't', b'T', b'T', b'D', b'C', b'Z'],
        "extended batch response sequence"
    );
    assert_eq!(messages.last().unwrap().1, b"I");
    // CommandComplete 标签沿用现有映射
    assert_eq!(command_tag(&messages[6].1), "SELECT 1");

    // S13：`Q` 与扩展批交错
    let responses = simple_query(&mut client, "SELECT 1").await;
    let types: Vec<u8> = responses.iter().map(|(t, _)| *t).collect();
    assert_eq!(types, vec![b'T', b'D', b'C', b'Z']);

    client
        .write_all(&parse_message("", "SELECT name FROM t WHERE id = $1", &[]))
        .await
        .unwrap();
    client
        .write_all(&bind_message("p2", "", &[0], &[Some(b"1")], &[]))
        .await
        .unwrap();
    client.write_all(&execute_message("p2", 0)).await.unwrap();
    client.write_all(SYNC_MESSAGE).await.unwrap();
    let messages = read_until_ready(&mut client).await;
    let types: Vec<u8> = messages.iter().map(|(t, _)| *t).collect();
    assert_eq!(types, vec![b'1', b'2', b'D', b'C', b'Z']);
    assert_eq!(command_tag(&messages[3].1), "SELECT 1");

    // S12：SQL 执行错误分类经真实 TCP 透传（message + SQLSTATE 与库面同源）
    client
        .write_all(&parse_message("", "SELECT * FROM nosuchtable", &[]))
        .await
        .unwrap();
    client.write_all(SYNC_MESSAGE).await.unwrap();
    let messages = read_until_ready(&mut client).await;
    let types: Vec<u8> = messages.iter().map(|(t, _)| *t).collect();
    assert_eq!(types, vec![b'E', b'Z']);
    let (code, message) = error_fields(&messages[0].1);
    assert_eq!(code, "42P01");
    assert!(
        message.contains("nosuchtable"),
        "error message names the missing relation: {message}"
    );
}

// ── S18：并发连接写与读 ────────────────────────────────────────────────

/// S18（R3）：两个连接交错对同一表 INSERT（共用一个库句柄，引擎侧串行写）。
#[tokio::test]
async fn concurrent_connections_write_and_read() {
    let (server, addr, _temp_file) = start_test_server(15535).await;
    let _task = spawn_server(server).await;

    let mut client_a = TcpStream::connect(addr).await.unwrap();
    handshake(&mut client_a).await;
    let mut client_b = TcpStream::connect(addr).await.unwrap();
    handshake(&mut client_b).await;

    simple_query(
        &mut client_a,
        "CREATE TABLE t (id INT PRIMARY KEY, name STRING)",
    )
    .await;

    // A 与 B 交错扩展批 INSERT（各自 Parse/Bind/Execute/Sync）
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

    // A 读回全部行
    let responses = simple_query(&mut client_a, "SELECT name FROM t").await;
    let data_rows: Vec<&(u8, Vec<u8>)> = responses.iter().filter(|(t, _)| *t == b'D').collect();
    assert_eq!(data_rows.len(), 4, "all interleaved writes visible");
}

// ── S2 / S3：启动协商（T5，design D11）────────────────────────────────

/// S2（R9）：SSLRequest → 单字节 'N'，连接保持，后续明文握手与查询正常。
#[tokio::test]
async fn ssl_request_responds_n_and_continues() {
    let (server, addr, _temp_file) = start_test_server(15536).await;
    let _task = spawn_server(server).await;

    let mut client = TcpStream::connect(addr).await.unwrap();
    client
        .write_all(&negotiation_request(80877103))
        .await
        .unwrap();
    let mut byte = [0u8; 1];
    client.read_exact(&mut byte).await.unwrap();
    assert_eq!(byte[0], b'N', "SSLRequest must be answered with 'N'");

    // 同一连接继续明文握手与查询
    handshake(&mut client).await;
    let responses = simple_query(&mut client, "SELECT 1").await;
    assert_eq!(command_tag(&responses[2].1), "SELECT 1");
}

/// S2（R9）：GSSENCRequest → 单字节 'N'，连接保持，明文握手继续。
#[tokio::test]
async fn gssenc_request_responds_n() {
    let (server, addr, _temp_file) = start_test_server(15537).await;
    let _task = spawn_server(server).await;

    let mut client = TcpStream::connect(addr).await.unwrap();
    client
        .write_all(&negotiation_request(80877104))
        .await
        .unwrap();
    let mut byte = [0u8; 1];
    client.read_exact(&mut byte).await.unwrap();
    assert_eq!(byte[0], b'N', "GSSENCRequest must be answered with 'N'");

    handshake(&mut client).await;
    let responses = simple_query(&mut client, "SELECT 1").await;
    assert_eq!(command_tag(&responses[2].1), "SELECT 1");
}

/// S3（R9）：CancelRequest → 连接关闭（EOF），服务存活可接受新连接。
#[tokio::test]
async fn cancel_request_closes_connection() {
    let (server, addr, _temp_file) = start_test_server(15538).await;
    let _task = spawn_server(server).await;

    let mut client = TcpStream::connect(addr).await.unwrap();
    client
        .write_all(&negotiation_request(80877102))
        .await
        .unwrap();
    let mut byte = [0u8; 1];
    let n = client.read(&mut byte).await.unwrap();
    assert_eq!(n, 0, "CancelRequest must close the connection");
    drop(client);

    // 服务继续可接受新连接（无崩溃、无 panic）
    let mut client = TcpStream::connect(addr).await.unwrap();
    handshake(&mut client).await;
}

// ── S20：Simple Query Bool 保真（ISS45）────────────────────────────────

/// 单字段 RowDescription 载荷 → (type_oid, type_size)（按 PG 3.0 布局解析）。
fn first_field_oid_size(payload: &[u8]) -> (i32, i16) {
    let field_count = i16::from_be_bytes(payload[0..2].try_into().unwrap());
    assert_eq!(field_count, 1, "single column expected");
    // 字段名（cstr）
    let mut pos = 2;
    while payload[pos] != 0 {
        pos += 1;
    }
    pos += 1;
    // table OID (i32) + column attr (i16) + type OID (i32) + type size (i16)
    let type_oid = i32::from_be_bytes(payload[pos + 6..pos + 10].try_into().unwrap());
    let type_size = i16::from_be_bytes(payload[pos + 10..pos + 12].try_into().unwrap());
    (type_oid, type_size)
}

/// 单列 DataRow 载荷 → Some(text)；NULL（长度 -1）→ None。
fn single_column_value(payload: &[u8]) -> Option<String> {
    let column_count = i16::from_be_bytes(payload[0..2].try_into().unwrap());
    assert_eq!(column_count, 1, "single column expected");
    let len = i32::from_be_bytes(payload[2..6].try_into().unwrap());
    if len < 0 {
        return None;
    }
    Some(String::from_utf8_lossy(&payload[6..6 + len as usize]).to_string())
}

/// S20（R11）：BOOL 列经 Simple Query 'Q' 读回 `t`/`f`/NULL，RowDescription
/// 声明 Bool → OID 16 / size 1，NULL 首行不退化为 OID 0（ISS45 + MS60 ISS47）。
#[tokio::test]
async fn simple_query_bool_column_returns_t_f_over_tcp() {
    let (server, addr, _temp_file) = start_test_server(15539).await;
    let _task = spawn_server(server).await;

    let mut client = TcpStream::connect(addr).await.unwrap();
    handshake(&mut client).await;

    // 建表与数据（全部走 Simple 通道）
    simple_query(
        &mut client,
        "CREATE TABLE b (id INT PRIMARY KEY, flag BOOL)",
    )
    .await;
    simple_query(&mut client, "INSERT INTO b VALUES (1, TRUE)").await;
    simple_query(&mut client, "INSERT INTO b VALUES (2, FALSE)").await;
    simple_query(&mut client, "INSERT INTO b VALUES (3, NULL)").await;

    // id=1：DataRow `t` + RowDescription 样本 OID 16 / size 1
    let responses = simple_query(&mut client, "SELECT flag FROM b WHERE id = 1").await;
    let row_desc = responses.iter().find(|(t, _)| *t == b'T').unwrap();
    let data_row = responses.iter().find(|(t, _)| *t == b'D').unwrap();
    assert_eq!(
        first_field_oid_size(&row_desc.1),
        (16, 1),
        "id=1 RowDescription"
    );
    assert_eq!(
        single_column_value(&data_row.1).as_deref(),
        Some("t"),
        "id=1 DataRow"
    );

    // id=2：DataRow `f` + RowDescription 样本 OID 16 / size 1
    let responses = simple_query(&mut client, "SELECT flag FROM b WHERE id = 2").await;
    let row_desc = responses.iter().find(|(t, _)| *t == b'T').unwrap();
    let data_row = responses.iter().find(|(t, _)| *t == b'D').unwrap();
    assert_eq!(
        first_field_oid_size(&row_desc.1),
        (16, 1),
        "id=2 RowDescription"
    );
    assert_eq!(
        single_column_value(&data_row.1).as_deref(),
        Some("f"),
        "id=2 DataRow"
    );

    // id=3：DataRow 长度 -1（NULL）+ RowDescription 声明 Bool (16,1)
    //（MS60 ISS47：NULL 首行取声明类型，不再退化样本 (0,0)）
    let responses = simple_query(&mut client, "SELECT flag FROM b WHERE id = 3").await;
    let row_desc = responses.iter().find(|(t, _)| *t == b'T').unwrap();
    let data_row = responses.iter().find(|(t, _)| *t == b'D').unwrap();
    assert_eq!(
        first_field_oid_size(&row_desc.1),
        (16, 1),
        "id=3 RowDescription declared Bool (NULL first row)"
    );
    assert_eq!(single_column_value(&data_row.1), None, "id=3 DataRow NULL");

    // `X` 干净断开
    client.write_all(TERMINATE_MESSAGE).await.unwrap();
    let mut byte = [0u8; 1];
    let n = client.read(&mut byte).await.unwrap();
    assert_eq!(n, 0, "Terminate must close the connection cleanly");
}

// ── Simple Query Float 保真（ISS46）────────────────────────────────────

/// FLOAT 列经 Simple Query 'Q' 读回小数形态 `1.5`/`-0.25`/NULL，RowDescription
/// 样本 Float → OID 701 / size 8（ISS46）。
#[tokio::test]
async fn simple_query_float_column_roundtrips_over_tcp() {
    let (server, addr, _temp_file) = start_test_server(15541).await;
    let _task = spawn_server(server).await;

    let mut client = TcpStream::connect(addr).await.unwrap();
    handshake(&mut client).await;

    // 建表与数据（全部走 Simple 通道）
    simple_query(&mut client, "CREATE TABLE f (id INT PRIMARY KEY, v FLOAT)").await;
    simple_query(&mut client, "INSERT INTO f VALUES (1, 1.5)").await;
    simple_query(&mut client, "INSERT INTO f VALUES (2, -0.25)").await;
    simple_query(&mut client, "INSERT INTO f VALUES (3, NULL)").await;

    // id=1：DataRow `1.5` + RowDescription (701, 8)
    let responses = simple_query(&mut client, "SELECT v FROM f WHERE id = 1").await;
    let row_desc = responses.iter().find(|(t, _)| *t == b'T').unwrap();
    let data_row = responses.iter().find(|(t, _)| *t == b'D').unwrap();
    assert_eq!(
        first_field_oid_size(&row_desc.1),
        (701, 8),
        "id=1 RowDescription"
    );
    assert_eq!(
        single_column_value(&data_row.1).as_deref(),
        Some("1.5"),
        "id=1 DataRow"
    );

    // id=2：DataRow `-0.25` + RowDescription (701, 8)
    let responses = simple_query(&mut client, "SELECT v FROM f WHERE id = 2").await;
    let row_desc = responses.iter().find(|(t, _)| *t == b'T').unwrap();
    let data_row = responses.iter().find(|(t, _)| *t == b'D').unwrap();
    assert_eq!(
        first_field_oid_size(&row_desc.1),
        (701, 8),
        "id=2 RowDescription"
    );
    assert_eq!(
        single_column_value(&data_row.1).as_deref(),
        Some("-0.25"),
        "id=2 DataRow"
    );

    // id=3：DataRow NULL；RowDescription 不断言（NULL 首行样本 OID 属 RowDescription
    // 声明类型面，非 ISS46 范围）
    let responses = simple_query(&mut client, "SELECT v FROM f WHERE id = 3").await;
    let data_row = responses.iter().find(|(t, _)| *t == b'D').unwrap();
    assert_eq!(single_column_value(&data_row.1), None, "id=3 DataRow NULL");

    // `X` 干净断开
    client.write_all(TERMINATE_MESSAGE).await.unwrap();
    let mut byte = [0u8; 1];
    let n = client.read(&mut byte).await.unwrap();
    assert_eq!(n, 0, "Terminate must close the connection cleanly");
}

// ── Simple RowDescription 声明列类型（ISS47）────────────────────────────

/// RowDescription 载荷 → 逐字段 (type_oid, type_size)（按 PG 3.0 布局解析）。
fn all_field_oid_sizes(payload: &[u8]) -> Vec<(i32, i16)> {
    let field_count = i16::from_be_bytes(payload[0..2].try_into().unwrap()) as usize;
    let mut pos = 2;
    let mut fields = Vec::with_capacity(field_count);
    for _ in 0..field_count {
        // 字段名（cstr）
        while payload[pos] != 0 {
            pos += 1;
        }
        pos += 1;
        // table OID (i32) + column attr (i16)
        pos += 6;
        let type_oid = i32::from_be_bytes(payload[pos..pos + 4].try_into().unwrap());
        let type_size = i16::from_be_bytes(payload[pos + 4..pos + 6].try_into().unwrap());
        fields.push((type_oid, type_size));
        // type OID (i32) + type size (i16) + type modifier (i32) + format code (i16)
        pos += 12;
    }
    fields
}

/// DataRow 载荷 → 逐列 Some(text)；NULL（长度 -1）→ None。
fn data_row_columns(payload: &[u8]) -> Vec<Option<String>> {
    let column_count = i16::from_be_bytes(payload[0..2].try_into().unwrap()) as usize;
    let mut pos = 2;
    let mut columns = Vec::with_capacity(column_count);
    for _ in 0..column_count {
        let len = i32::from_be_bytes(payload[pos..pos + 4].try_into().unwrap());
        pos += 4;
        if len < 0 {
            columns.push(None);
        } else {
            columns.push(Some(
                String::from_utf8_lossy(&payload[pos..pos + len as usize]).to_string(),
            ));
            pos += len as usize;
        }
    }
    columns
}

/// 声明列类型可得的列，Simple RowDescription OID/size 取声明类型（Decimal 1700 /
/// Blob 17 / Date 1082 / Timestamp 1114 / Bool 16），NULL 首行不再退化 (0,0)；
/// 表达式槽（`SELECT 1`）回退样本 (23,4)；DataRow 值字节不变（ISS47）。
#[tokio::test]
async fn simple_query_row_description_uses_declared_types_over_tcp() {
    let (server, addr, _temp_file) = start_test_server(15542).await;
    let _task = spawn_server(server).await;

    let mut client = TcpStream::connect(addr).await.unwrap();
    handshake(&mut client).await;

    // 建表与数据（全部走 Simple 通道）
    simple_query(
        &mut client,
        "CREATE TABLE mix (id INT PRIMARY KEY, d DECIMAL(4,2), bl BLOB, dt DATE, ts TIMESTAMP, flag BOOL)",
    )
    .await;
    simple_query(
        &mut client,
        "INSERT INTO mix VALUES (1, 1.50, x'48', '2026-01-02', '2026-01-02 03:04:05', TRUE)",
    )
    .await;
    simple_query(
        &mut client,
        "INSERT INTO mix VALUES (2, NULL, NULL, NULL, NULL, NULL)",
    )
    .await;

    // Case A（id=1 非空首行）：四列声明类型逐列生效，DataRow 文本字节同现状
    let responses = simple_query(&mut client, "SELECT d, bl, dt, ts FROM mix WHERE id = 1").await;
    let data_row = responses.iter().find(|(t, _)| *t == b'D').unwrap();
    assert_eq!(
        data_row_columns(&data_row.1),
        vec![
            Some("1.50".to_string()),
            Some("48".to_string()),
            Some("2026-01-02".to_string()),
            Some("2026-01-02 03:04:05".to_string()),
        ],
        "Case A DataRow bytes unchanged"
    );
    let row_desc = responses.iter().find(|(t, _)| *t == b'T').unwrap();
    assert_eq!(
        all_field_oid_sizes(&row_desc.1),
        vec![(1700, -1), (17, -1), (1082, 4), (1114, 8)],
        "Case A RowDescription declared types"
    );

    // Case B（id=2 NULL 首行）：声明 Bool → (16,1)，DataRow NULL
    let responses = simple_query(&mut client, "SELECT flag FROM mix WHERE id = 2").await;
    let data_row = responses.iter().find(|(t, _)| *t == b'D').unwrap();
    assert_eq!(
        data_row_columns(&data_row.1),
        vec![None],
        "Case B DataRow NULL"
    );
    let row_desc = responses.iter().find(|(t, _)| *t == b'T').unwrap();
    assert_eq!(
        first_field_oid_size(&row_desc.1),
        (16, 1),
        "Case B RowDescription declared Bool"
    );

    // Case C（回退见证）：表达式槽类型不可得 → 既有样本 (23,4)
    let responses = simple_query(&mut client, "SELECT 1").await;
    let row_desc = responses.iter().find(|(t, _)| *t == b'T').unwrap();
    assert_eq!(
        first_field_oid_size(&row_desc.1),
        (23, 4),
        "Case C fallback sample"
    );

    // `X` 干净断开
    client.write_all(TERMINATE_MESSAGE).await.unwrap();
    let mut byte = [0u8; 1];
    let n = client.read(&mut byte).await.unwrap();
    assert_eq!(n, 0, "Terminate must close the connection cleanly");
}

// ── S15（服务端面）：停机 drain——活动连接 socket 关闭（T6）────────────

/// S15（R2/R3，服务端面）：shutdown 取消后 run 返回，此时全部活动连接的
/// socket 已关闭（客户端读得 EOF）。现状 run 只 break accept 循环、连接
/// 任务 detached——客户端 read 挂起至超时。
#[tokio::test]
async fn shutdown_aborts_active_connections() {
    let (server, addr, _temp_file) = start_test_server(15540).await;
    let token = server.shutdown_token();
    let handle = spawn_server(server).await;

    let mut client = TcpStream::connect(addr).await.unwrap();
    handshake(&mut client).await;

    token.cancel();
    let completed = tokio::time::timeout(std::time::Duration::from_secs(5), handle).await;
    assert!(completed.is_ok(), "run must return after shutdown cancel");

    // run 返回后客户端必须立即读到 EOF（drain 完成 = socket 全关）。
    let mut byte = [0u8; 1];
    let read =
        tokio::time::timeout(std::time::Duration::from_secs(2), client.read(&mut byte)).await;
    let n = read
        .expect("client read must not hang after shutdown")
        .expect("read error");
    assert_eq!(
        n, 0,
        "active connection socket must be closed after shutdown"
    );
}
