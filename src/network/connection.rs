use crate::database::Database;
use crate::network::error::NetworkError;
use crate::network::handler::SqlHandler;
use crate::network::pg_extended::ExtendedSession;
use crate::network::pg_protocol::PgProtocol;
use crate::network::protocol::Protocol;
use std::sync::Arc;
use tokio::net::TcpStream;

/// Connection handler, one coroutine per connection
pub struct ConnectionHandler<P: Protocol> {
    protocol: P,
    handler: SqlHandler,
}

impl<P: Protocol> ConnectionHandler<P> {
    pub fn new(protocol: P, handler: SqlHandler) -> Self {
        Self { protocol, handler }
    }

    /// Handle connection lifecycle
    pub async fn handle(&mut self, stream: TcpStream) -> Result<(), NetworkError> {
        let mut stream = stream;

        loop {
            // 1. Parse request
            let request = self.protocol.parse_request(&mut stream).await?;

            if let Some(req) = request {
                // 2. Execute SQL
                let response = self.handler.execute(req).await;

                // 3. Write response
                self.protocol.write_response(&mut stream, &response).await?;
            }
            // On None (startup complete or idle) continue the loop — handler stays alive,
            // keeping the connection semaphore permit held until I/O error disconnects.
        }
    }
}

/// MS59 T4（design D1/D13）：PG 连接处理器——PG 专用连接循环。
///
/// Startup（3.0 握手，协商分支见 T5）之后按 1 字节消息类型分派：`Q` 走既有
/// Simple 路径（`PgProtocol` 读消息 + `SqlHandler::execute` + trait
/// `write_response`，响应字节逐字节不变）；P/B/D/E/S/C/H 交给
/// [`ExtendedSession`]；`X` 干净断开（现状的「Terminate 后再阻塞读到 EOF
/// 报错」噪声消除）；其他字节维持 `NetworkError::ProtocolParse` 拒绝面
/// （连接断开）。
pub struct PgConnectionHandler {
    protocol: PgProtocol,
    handler: SqlHandler,
    extended: ExtendedSession,
}

impl PgConnectionHandler {
    pub fn new(database: Arc<Database>) -> Self {
        Self {
            protocol: PgProtocol::new(),
            handler: SqlHandler::new(database.clone()),
            extended: ExtendedSession::new(database),
        }
    }

    /// Handle connection lifecycle
    pub async fn handle(&mut self, stream: TcpStream) -> Result<(), NetworkError> {
        let mut stream = stream;

        // Startup 阶段：3.0 握手 + SSL/GSSENC 'N' 协商（T5，design D11）；
        // CancelRequest → 正常结束（干净关闭连接，不算错误）。
        if !self.protocol.run_startup(&mut stream).await? {
            return Ok(());
        }

        loop {
            // 1. 消息类型分派（1 字节；EOF 断开连接，现状）。
            let msg_type = self.protocol.read_message_type(&mut stream).await?;

            match msg_type {
                // 2a. Simple Query——声明列类型经 describe 侧信道供给渲染
                // （MS60 ISS47）；声明不可得槽回退首行样本，既有字节不变。
                b'Q' => {
                    if let Some(request) = self.protocol.handle_query(&mut stream).await? {
                        let (response, declared_columns) =
                            self.handler.execute_for_pg(request).await;
                        self.protocol
                            .write_response_with_columns(
                                &mut stream,
                                &response,
                                declared_columns.as_deref(),
                            )
                            .await?;
                    }
                }
                // 2b. Terminate——干净 break（不再有随后的 EOF 错误行）。
                b'X' => {
                    self.protocol.handle_terminate(&mut stream).await?;
                    return Ok(());
                }
                // 2c. Extended Query——P/B/D/E/S/C/H 交给会话状态机。
                b'P' | b'B' | b'D' | b'E' | b'S' | b'C' | b'H' => {
                    self.extended.handle_message(&mut stream, msg_type).await?;
                }
                // 2d. 其他字节——现状拒绝面（文案不变），连接断开。
                other => {
                    return Err(NetworkError::ProtocolParse(format!(
                        "Unexpected message type '{}' in Ready state",
                        other as char
                    )));
                }
            }
        }
    }
}
