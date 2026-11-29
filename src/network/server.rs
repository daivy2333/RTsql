use crate::database::Database;
use crate::network::connection::PgConnectionHandler;
use crate::network::error::NetworkError;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

pub struct Server {
    addr: SocketAddr,
    database: Arc<Database>,
    shutdown: CancellationToken,
    connection_semaphore: Arc<Semaphore>,
}

impl Server {
    pub fn new(addr: SocketAddr, database: Arc<Database>, max_connections: usize) -> Self {
        Self {
            addr,
            database,
            shutdown: CancellationToken::new(),
            connection_semaphore: Arc::new(Semaphore::new(max_connections)),
        }
    }

    pub fn shutdown_token(&self) -> CancellationToken {
        self.shutdown.clone()
    }

    pub async fn run(self) -> Result<(), NetworkError> {
        let listener = TcpListener::bind(self.addr).await?;
        println!("Server listening on {}", self.addr);

        let conn_semaphore = self.connection_semaphore.clone();
        let mut connections: JoinSet<()> = JoinSet::new();

        loop {
            tokio::select! {
                result = listener.accept() => {
                    let (stream, peer_addr) = result?;
                    // Disable Nagle's algorithm for lower latency interactive PG protocol
                    stream.set_nodelay(true)?;

                    // MS59 T4：PG 专用连接处理器（Simple + Extended 同一连接循环；
                    // 限流排队与 `Arc<Database>` 共用不变）。
                    let mut handler = PgConnectionHandler::new(self.database.clone());

                    let sem = conn_semaphore.clone();

                    // MS59 T6：连接任务收进 JoinSet（任务拥有 handler/stream/permit，
                    // 已是 'static），停机时统一 abort 并收割。
                    connections.spawn(async move {
                        let _permit = sem.acquire_owned().await.expect("semaphore closed");
                        if let Err(e) = handler.handle(stream).await {
                            eprintln!("Connection error from {}: {}", peer_addr, e);
                        }
                    });
                }

                _ = self.shutdown.cancelled() => {
                    println!("Server shutting down");
                    break;
                }
            }
        }

        // MS59 T6：停机 drain——abort 全部连接任务（含排队中 acquire 的任务，
        // 排队 socket 一并关闭），逐个收割后 run 才返回。abort 丢弃在途语句
        // future 即引擎取消事件（提交前取消不提交）；run 返回后客户端读得 EOF。
        connections.abort_all();
        while connections.join_next().await.is_some() {}

        Ok(())
    }
}
