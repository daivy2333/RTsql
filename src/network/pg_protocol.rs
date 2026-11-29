//! PostgreSQL Simple Query Protocol implementation
//!
//! M7: PostgreSQL 3.0 Simple Query Protocol handler

use async_trait::async_trait;
use rand::Rng;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::executor::Value;
use crate::network::error::NetworkError;
use crate::network::pg_messages;
use crate::network::protocol::{Protocol, Request, Response};

/// Protocol state machine states
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProtocolState {
    Startup,
    Ready,
    Querying,
}

/// Startup 阶段一条消息的处理结果（MS59 T5，design D11）。
pub(crate) enum StartupOutcome {
    /// 3.0 握手完成，进入 Ready。
    Ready,
    /// SSLRequest / GSSENCRequest 已回应 'N'，保持 Startup 继续读。
    Continue,
    /// CancelRequest——干净关闭连接（不算错误）。
    Close,
}

/// PostgreSQL protocol handler
pub struct PgProtocol {
    state: ProtocolState,
    process_id: u32,
    secret_key: u32,
    buffer: Vec<u8>,
    write_buf: Vec<u8>,
}

impl PgProtocol {
    pub fn new() -> Self {
        let mut rng = rand::thread_rng();
        Self {
            state: ProtocolState::Startup,
            process_id: rng.gen::<u32>(),
            secret_key: rng.gen::<u32>(),
            buffer: Vec::with_capacity(8192),
            write_buf: Vec::with_capacity(8192),
        }
    }

    pub fn state(&self) -> &'static str {
        match self.state {
            ProtocolState::Startup => "Startup",
            ProtocolState::Ready => "Ready",
            ProtocolState::Querying => "Querying",
        }
    }

    pub fn process_id(&self) -> u32 {
        self.process_id
    }

    pub fn secret_key(&self) -> u32 {
        self.secret_key
    }

    /// MS59 T4：Ready 态读取 1 字节消息类型（连接循环分派点）。
    pub(crate) async fn read_message_type(
        &mut self,
        stream: &mut TcpStream,
    ) -> Result<u8, NetworkError> {
        self.read_exact(stream, 1).await?;
        Ok(self.buffer[0])
    }

    /// Read exact number of bytes
    async fn read_exact(&mut self, stream: &mut TcpStream, n: usize) -> Result<(), NetworkError> {
        self.buffer.clear();
        self.buffer.resize(n, 0);
        stream.read_exact(&mut self.buffer).await?;
        Ok(())
    }

    /// Handle StartupMessage in Startup state（MS59 T5：startup 入口按首个
    /// i32 分派——SSLRequest / GSSENCRequest 回 'N' 保持 Startup，CancelRequest
    /// 关闭连接，其余维持「非 3.0 拒绝」现状文案；3.0 握手响应字节不变。）
    async fn handle_startup(
        &mut self,
        stream: &mut TcpStream,
    ) -> Result<StartupOutcome, NetworkError> {
        // Read length (4 bytes)
        self.read_exact(stream, 4).await?;
        let length = u32::from_be_bytes([
            self.buffer[0],
            self.buffer[1],
            self.buffer[2],
            self.buffer[3],
        ]) as usize;

        // Read the rest of the message (length - 4 bytes)
        let rest_len = length.saturating_sub(4);
        if rest_len > 0 {
            self.read_exact(stream, rest_len).await?;
        }

        // Startup 阶段首个 i32：协议版本或协商请求码
        let code = u32::from_be_bytes([
            self.buffer[0],
            self.buffer[1],
            self.buffer[2],
            self.buffer[3],
        ]);

        match code {
            // SSLRequest (80877103) / GSSENCRequest (80877104)：
            // 回单字节 'N'（明文回退信号），连接保持、继续读下一条。
            80877103 | 80877104 => {
                stream.write_all(b"N").await?;
                stream.flush().await?;
                Ok(StartupOutcome::Continue)
            }
            // CancelRequest (80877102)：直接关闭连接（正常结束，不算错误）。
            80877102 => Ok(StartupOutcome::Close),
            // PostgreSQL 3.0 = 196608 (protocol major=3, minor=0)
            196608 => {
                // Send startup response
                self.send_startup_response(stream).await?;

                // Transition to Ready state
                self.state = ProtocolState::Ready;
                Ok(StartupOutcome::Ready)
            }
            other => Err(NetworkError::ProtocolParse(format!(
                "Unsupported protocol version: {}",
                other
            ))),
        }
    }

    /// MS59 T5：Startup 阶段循环——协商请求继续读下一条，3.0 完成进入
    /// Ready，CancelRequest 干净关闭。返回 `false` 表示连接应正常结束。
    pub(crate) async fn run_startup(
        &mut self,
        stream: &mut TcpStream,
    ) -> Result<bool, NetworkError> {
        loop {
            match self.handle_startup(stream).await? {
                StartupOutcome::Ready => return Ok(true),
                StartupOutcome::Continue => continue,
                StartupOutcome::Close => return Ok(false),
            }
        }
    }

    /// Send startup response messages
    async fn send_startup_response(&mut self, stream: &mut TcpStream) -> Result<(), NetworkError> {
        self.write_buf.clear();

        self.write_buf
            .extend_from_slice(&pg_messages::authentication_ok());
        self.write_buf
            .extend_from_slice(&pg_messages::parameter_status("server_version", "14.0"));
        self.write_buf
            .extend_from_slice(&pg_messages::parameter_status("client_encoding", "UTF8"));
        self.write_buf
            .extend_from_slice(&pg_messages::parameter_status("server_encoding", "UTF8"));
        self.write_buf
            .extend_from_slice(&pg_messages::backend_key_data(
                self.process_id,
                self.secret_key,
            ));
        self.write_buf
            .extend_from_slice(&pg_messages::ready_for_query('I'));

        stream.write_all(&self.write_buf).await?;
        stream.flush().await?;
        Ok(())
    }

    /// Handle Query message in Ready state（MS59 T4：连接循环复用同一读取，
    /// Simple 路径字节不变。）
    pub(crate) async fn handle_query(
        &mut self,
        stream: &mut TcpStream,
    ) -> Result<Option<Request>, NetworkError> {
        // Read message type (already read 'Q')

        // Read length (4 bytes)
        self.read_exact(stream, 4).await?;
        let length = i32::from_be_bytes([
            self.buffer[0],
            self.buffer[1],
            self.buffer[2],
            self.buffer[3],
        ]) as usize;

        // Read SQL string (length - 4 bytes, includes NUL terminator)
        let sql_len = length.saturating_sub(4);
        if sql_len > 0 {
            self.read_exact(stream, sql_len).await?;
        }

        // Extract SQL (remove trailing NUL)
        let sql = if sql_len > 0 && self.buffer[sql_len - 1] == 0 {
            String::from_utf8_lossy(&self.buffer[..sql_len - 1]).to_string()
        } else {
            String::from_utf8_lossy(&self.buffer[..sql_len]).to_string()
        };

        // Transition to Querying state
        self.state = ProtocolState::Querying;

        Ok(Some(Request::Query { sql }))
    }

    /// Handle Terminate message in Ready state（MS59 T4：读取定长头后由
    /// 连接循环干净 break。）
    pub(crate) async fn handle_terminate(
        &mut self,
        stream: &mut TcpStream,
    ) -> Result<Option<Request>, NetworkError> {
        // Read length (4 bytes)
        self.read_exact(stream, 4).await?;
        // No payload for Terminate, just return None
        Ok(None)
    }

    /// Convert serde_json::Value to internal Value type
    fn json_to_value(json: &serde_json::Value) -> Value {
        match json {
            serde_json::Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    Value::Int(i)
                } else {
                    // ISS46：非整型 Number 保真为 Float——Simple 路径 1.5
                    // 不再向零截断为 Int；Float 渲染走 data_row/row_description
                    // 既有 Float 臂。
                    Value::Float(n.as_f64().unwrap_or(0.0))
                }
            }
            serde_json::Value::String(s) => Value::String(s.clone()),
            serde_json::Value::Bool(b) => Value::Bool(*b), // MS59 ISS45：Simple 路径 Bool 保真
            serde_json::Value::Null => Value::Null,
            _ => Value::Null, // Fallback for other types (object, array)
        }
    }
}

impl Default for PgProtocol {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Protocol for PgProtocol {
    async fn parse_request(
        &mut self,
        stream: &mut TcpStream,
    ) -> Result<Option<Request>, NetworkError> {
        match self.state {
            ProtocolState::Startup => {
                // trait 契约不变：startup 不产出请求（Ok(None) = 继续）。
                match self.handle_startup(stream).await? {
                    StartupOutcome::Ready | StartupOutcome::Continue | StartupOutcome::Close => {
                        Ok(None)
                    }
                }
            }
            ProtocolState::Ready => {
                // Read message type (1 byte)
                self.read_exact(stream, 1).await?;
                let msg_type = self.buffer[0];

                match msg_type {
                    b'Q' => self.handle_query(stream).await,
                    b'X' => self.handle_terminate(stream).await,
                    _ => Err(NetworkError::ProtocolParse(format!(
                        "Unexpected message type '{}' in Ready state",
                        msg_type as char
                    ))),
                }
            }
            ProtocolState::Querying => {
                // During Querying state, we shouldn't receive new messages
                // The caller should use write_response to send results first
                Err(NetworkError::ProtocolParse(
                    "Cannot parse request during Querying state".to_string(),
                ))
            }
        }
    }

    async fn write_response(
        &mut self,
        stream: &mut TcpStream,
        response: &Response,
    ) -> Result<(), NetworkError> {
        self.write_buf.clear();

        match response {
            Response::QueryResult { rows } => {
                if rows.is_empty() {
                    self.write_buf
                        .extend_from_slice(&pg_messages::command_complete("SELECT 0"));
                } else {
                    let col_names: Vec<String> =
                        (0..rows[0].len()).map(|i| format!("col{}", i)).collect();

                    let columns: Vec<(&str, Value)> = col_names
                        .iter()
                        .zip(rows[0].iter())
                        .map(|(name, v)| (name.as_str(), Self::json_to_value(v)))
                        .collect();

                    self.write_buf
                        .extend_from_slice(&pg_messages::row_description(&columns));

                    for row in rows {
                        let values: Vec<Value> = row.iter().map(Self::json_to_value).collect();
                        self.write_buf
                            .extend_from_slice(&pg_messages::data_row(&values));
                    }

                    self.write_buf
                        .extend_from_slice(&pg_messages::command_complete(&format!(
                            "SELECT {}",
                            rows.len()
                        )));
                }

                self.write_buf
                    .extend_from_slice(&pg_messages::ready_for_query('I'));

                stream.write_all(&self.write_buf).await?;
                stream.flush().await?;

                self.state = ProtocolState::Ready;

                Ok(())
            }
            Response::AffectedRows { count } => {
                self.write_buf
                    .extend_from_slice(&pg_messages::command_complete(&format!(
                        "INSERT {}",
                        count
                    )));
                self.write_buf
                    .extend_from_slice(&pg_messages::ready_for_query('I'));

                stream.write_all(&self.write_buf).await?;
                stream.flush().await?;

                self.state = ProtocolState::Ready;

                Ok(())
            }
            Response::Error { message, sqlstate } => {
                // MS19-T02: classified by error category; unclassified errors
                // keep the 58000 fallback.
                let (severity, code) = ("ERROR", sqlstate.as_deref().unwrap_or("58000"));
                self.write_buf
                    .extend_from_slice(&pg_messages::error_response(severity, code, message));
                self.write_buf
                    .extend_from_slice(&pg_messages::ready_for_query('I'));

                stream.write_all(&self.write_buf).await?;
                stream.flush().await?;

                self.state = ProtocolState::Ready;

                Ok(())
            }
            Response::Pong => {
                self.write_buf
                    .extend_from_slice(&pg_messages::command_complete("PING"));
                self.write_buf
                    .extend_from_slice(&pg_messages::ready_for_query('I'));

                stream.write_all(&self.write_buf).await?;
                stream.flush().await?;

                self.state = ProtocolState::Ready;

                Ok(())
            }
        }
    }
}
