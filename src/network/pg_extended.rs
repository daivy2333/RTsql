//! PG Extended Query 会话状态机（MS59 T3，design D2/D4/D6/D7）
//!
//! 每连接一个 [`ExtendedSession`]：预编译语句与 portal 连接级存储、错误后
//! skip-until-Sync、参数文本解码（声明 OID 表优先 / 未声明嗅探）、portal
//! 缓冲分块。消息处理方法直接持有 `&mut TcpStream`（与 `PgProtocol` 同型），
//! 逐消息读定长头 + payload、执行、批写响应。
//!
//! 事务语义（D7）：无事务、每语句 auto-commit、ReadyForQuery 恒 'I'、
//! portal 生存域 Bind..Sync（Sync 关闭全部 portal）。

use std::collections::HashMap;
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::database::{Database, PreparedStatement};
use crate::executor::datetime::{parse_date, parse_timestamp};
use crate::executor::Value;
use crate::executor::{from_decimal_text, from_hex_text};
use crate::network::error::NetworkError;
use crate::network::pg_messages;
use crate::result::SqlOutcome;

/// 预编译语句表项：语句对象 + Parse 消息声明的参数类型 OID。
struct StatementEntry {
    prepared: Arc<PreparedStatement>,
    /// Parse 消息声明的参数 OID（未声明的位置为 0，解码时走嗅探）。
    param_oids: Vec<i32>,
}

/// portal 生存状态。
enum PortalState {
    /// 待首次执行。
    Ready,
    /// 查询已物化，余量分块发送。`total` 为该 portal 的总行数
    /// （CommandComplete 标签的行数口径，S10）。
    Rows {
        pending: Vec<Vec<Value>>,
        total: usize,
    },
    /// 已消费完毕——再 Execute 点名拒绝（24000）。
    Completed,
}

/// portal：语句名 + 绑定参数 + 生存状态。
struct Portal {
    statement: String,
    params: Vec<Value>,
    state: PortalState,
}

/// PG Extended Query 会话状态机。
pub struct ExtendedSession {
    database: Arc<Database>,
    /// 连接级语句表（重复 Parse 同名替换；未命名为 `""`）。
    statements: HashMap<String, StatementEntry>,
    /// 连接级 portal 表（重 Bind 同名替换；Sync 关闭全部）。
    portals: HashMap<String, Portal>,
    /// 错误后 skip-until-Sync：丢弃后续扩展消息字节直到 Sync。
    skipping: bool,
}

/// Bind 消息解码出的原始参数（`None` = 长度 -1，即 NULL）。
type RawParams = Vec<Option<Vec<u8>>>;

/// Bind 消息解码结果。
struct BindRequest {
    portal: String,
    statement: String,
    /// 参数格式码（短于参数个数时余项沿用最后一个；空列表全 text）。
    formats: Vec<i16>,
    params: RawParams,
    result_formats: Vec<i16>,
}

impl ExtendedSession {
    pub fn new(database: Arc<Database>) -> Self {
        Self {
            database,
            statements: HashMap::new(),
            portals: HashMap::new(),
            skipping: false,
        }
    }

    /// 处理一条扩展协议消息：读定长头 + payload，按消息类型分派。
    ///
    /// 错误后进入跳过态：后续 P/B/D/E/C/H 的字节按帧长读尽并丢弃（保持帧
    /// 对齐），Sync 复位并发 ReadyForQuery；'Q' 与 'X' 由连接循环处理，
    /// 不经本模块。
    pub(crate) async fn handle_message(
        &mut self,
        stream: &mut TcpStream,
        msg_type: u8,
    ) -> Result<(), NetworkError> {
        let payload = Self::read_payload(stream).await?;
        if self.skipping {
            if msg_type == b'S' {
                self.handle_sync(stream).await?;
            }
            return Ok(());
        }
        match msg_type {
            b'P' => self.handle_parse(stream, &payload).await,
            b'B' => self.handle_bind(stream, &payload).await,
            b'D' => self.handle_describe(stream, &payload).await,
            b'E' => self.handle_execute(stream, &payload).await,
            b'C' => self.handle_close(stream, &payload).await,
            b'S' => self.handle_sync(stream).await,
            b'H' => self.handle_flush(stream).await,
            other => Err(NetworkError::ProtocolParse(format!(
                "Unexpected extended message type '{}'",
                other as char
            ))),
        }
    }

    /// 读取一条消息的定长头（i32 长度，含自身）与剩余 payload。
    ///
    /// 契约：消息类型字节由连接循环消费（T4 分派 'Q'/'X' 与扩展字母），
    /// 本方法只读长度与 payload。
    async fn read_payload(stream: &mut TcpStream) -> Result<Vec<u8>, NetworkError> {
        let mut header = [0u8; 4];
        stream.read_exact(&mut header).await?;
        let length = u32::from_be_bytes(header) as usize;
        let mut payload = vec![0u8; length.saturating_sub(4)];
        if !payload.is_empty() {
            stream.read_exact(&mut payload).await?;
        }
        Ok(payload)
    }

    /// 写响应字节并冲刷。
    async fn write_and_flush(
        &self,
        stream: &mut TcpStream,
        bytes: &[u8],
    ) -> Result<(), NetworkError> {
        if !bytes.is_empty() {
            stream.write_all(bytes).await?;
        }
        stream.flush().await?;
        Ok(())
    }

    /// 发 ErrorResponse 并进入跳过态（R8：批内任一错误后 skip-until-Sync）。
    async fn send_error(
        &mut self,
        stream: &mut TcpStream,
        code: &str,
        message: &str,
    ) -> Result<(), NetworkError> {
        self.skipping = true;
        let bytes = pg_messages::error_response("ERROR", code, message);
        self.write_and_flush(stream, &bytes).await
    }

    /// SQL 执行 / 计划错误透传：message 与 SQLSTATE 逐字节沿用 `SqlError`
    /// （无分类时回落 58000，与 Simple 路径的 `Response::Error` 同口径）。
    async fn send_sql_error(
        &mut self,
        stream: &mut TcpStream,
        error: &crate::result::SqlError,
    ) -> Result<(), NetworkError> {
        let code = error.sqlstate.as_deref().unwrap_or("58000");
        let message = error.message.clone();
        self.send_error(stream, code, &message).await
    }

    // ── Parse ──────────────────────────────────────────────────────────

    async fn handle_parse(
        &mut self,
        stream: &mut TcpStream,
        payload: &[u8],
    ) -> Result<(), NetworkError> {
        let mut reader = PayloadReader::new(payload);
        let (Some(name), Some(sql), Some(oids)) = (
            reader.read_cstr(),
            reader.read_cstr(),
            reader.read_oid_list(),
        ) else {
            return self
                .send_error(stream, "42000", "invalid Parse message payload")
                .await;
        };
        match self.database.prepare(&sql).await {
            Ok(prepared) => {
                self.statements.insert(
                    name,
                    StatementEntry {
                        prepared: Arc::new(prepared),
                        param_oids: oids,
                    },
                );
                let bytes = pg_messages::parse_complete();
                self.write_and_flush(stream, &bytes).await
            }
            Err(error) => self.send_sql_error(stream, &error).await,
        }
    }

    // ── Bind ───────────────────────────────────────────────────────────

    async fn handle_bind(
        &mut self,
        stream: &mut TcpStream,
        payload: &[u8],
    ) -> Result<(), NetworkError> {
        let Some(bind) = read_bind_payload(payload) else {
            return self
                .send_error(stream, "42000", "invalid Bind message payload")
                .await;
        };
        let Some(entry) = self.statements.get(&bind.statement) else {
            return self
                .send_error(
                    stream,
                    "42000",
                    &format!("prepared statement \"{}\" does not exist", bind.statement),
                )
                .await;
        };
        let prepared = entry.prepared.clone();
        let param_oids = entry.param_oids.clone();

        let description = match prepared.describe().await {
            Ok(description) => description,
            Err(error) => return self.send_sql_error(stream, &error).await,
        };
        // 参数个数校验（R6：Bind 时）——文案与 SQLSTATE 与库面同源。
        if description.param_count != bind.params.len() {
            let mismatch = crate::pipeline::parameter_count_mismatch(
                description.param_count,
                bind.params.len(),
            );
            return self.send_sql_error(stream, &mismatch).await;
        }
        // 结果格式码：非 0（二进制）点名拒绝（0A000）。
        if bind.result_formats.iter().any(|&format| format != 0) {
            return self
                .send_error(
                    stream,
                    "0A000",
                    "binary result format is not supported (format code 1)",
                )
                .await;
        }

        let mut params = Vec::with_capacity(bind.params.len());
        for (index, raw) in bind.params.into_iter().enumerate() {
            // 格式码列表短于参数个数时余项沿用最后一个；空列表全 text（PG 规则）。
            let format = if bind.formats.is_empty() {
                0
            } else {
                bind.formats[index.min(bind.formats.len() - 1)]
            };
            // 生效格式码 1 一律 0A000 点名拒绝，先于 NULL 捷径——R5/D6 的
            // 二进制拒绝不以值为条件（libpq 系驱动以二进制绑定 NULL 正是
            // format=1 + 长度 -1 形态）。
            if format != 0 {
                return self
                    .send_error(
                        stream,
                        "0A000",
                        &format!(
                            "binary parameter format is not supported (parameter {})",
                            index + 1
                        ),
                    )
                    .await;
            }
            let Some(bytes) = raw else {
                params.push(Value::Null);
                continue;
            };
            let text = match std::str::from_utf8(&bytes) {
                Ok(text) => text,
                Err(_) => {
                    return self
                        .send_error(
                            stream,
                            "22P02",
                            &format!("invalid text encoding for parameter {}", index + 1),
                        )
                        .await;
                }
            };
            match decode_parameter(text, declared_oid(&param_oids, index), index + 1) {
                Ok(value) => params.push(value),
                Err(message) => return self.send_error(stream, "22P02", &message).await,
            }
        }

        self.portals.insert(
            bind.portal,
            Portal {
                statement: bind.statement,
                params,
                state: PortalState::Ready,
            },
        );
        let bytes = pg_messages::bind_complete();
        self.write_and_flush(stream, &bytes).await
    }

    // ── Describe ───────────────────────────────────────────────────────

    async fn handle_describe(
        &mut self,
        stream: &mut TcpStream,
        payload: &[u8],
    ) -> Result<(), NetworkError> {
        let mut reader = PayloadReader::new(payload);
        let kind = reader.read_byte();
        let name = reader.read_cstr();
        let (Some(kind), Some(name)) = (kind, name) else {
            return self
                .send_error(stream, "42000", "invalid Describe message payload")
                .await;
        };
        match kind {
            b'S' => {
                let Some(entry) = self.statements.get(&name) else {
                    return self
                        .send_error(
                            stream,
                            "42000",
                            &format!("prepared statement \"{name}\" does not exist"),
                        )
                        .await;
                };
                let prepared = entry.prepared.clone();
                let param_oids = entry.param_oids.clone();
                match prepared.describe().await {
                    Ok(description) => {
                        // ParameterDescription：参数个数取语句计划，OID 取
                        // Parse 声明（未声明位置为 0）。
                        let oids: Vec<i32> = (0..description.param_count)
                            .map(|index| param_oids.get(index).copied().unwrap_or(0))
                            .collect();
                        let mut bytes = pg_messages::parameter_description(&oids);
                        bytes.extend(row_description_or_no_data(description.columns));
                        self.write_and_flush(stream, &bytes).await
                    }
                    Err(error) => self.send_sql_error(stream, &error).await,
                }
            }
            b'P' => {
                let Some(portal) = self.portals.get(&name) else {
                    return self
                        .send_error(
                            stream,
                            "42000",
                            &format!("portal \"{name}\" does not exist"),
                        )
                        .await;
                };
                let statement_name = portal.statement.clone();
                let Some(entry) = self.statements.get(&statement_name) else {
                    return self
                        .send_error(
                            stream,
                            "42000",
                            &format!("prepared statement \"{statement_name}\" does not exist"),
                        )
                        .await;
                };
                let prepared = entry.prepared.clone();
                match prepared.describe().await {
                    Ok(description) => {
                        let bytes = row_description_or_no_data(description.columns);
                        self.write_and_flush(stream, &bytes).await
                    }
                    Err(error) => self.send_sql_error(stream, &error).await,
                }
            }
            other => {
                self.send_error(
                    stream,
                    "42000",
                    &format!("invalid Describe message subtype '{}'", other as char),
                )
                .await
            }
        }
    }

    // ── Execute ────────────────────────────────────────────────────────

    async fn handle_execute(
        &mut self,
        stream: &mut TcpStream,
        payload: &[u8],
    ) -> Result<(), NetworkError> {
        let mut reader = PayloadReader::new(payload);
        let name = reader.read_cstr();
        let max_rows = reader.read_i32();
        let (Some(name), Some(max_rows)) = (name, max_rows) else {
            return self
                .send_error(stream, "42000", "invalid Execute message payload")
                .await;
        };
        if max_rows < 0 {
            return self
                .send_error(
                    stream,
                    "42000",
                    &format!("invalid Execute: max_rows {max_rows} must not be negative"),
                )
                .await;
        }

        // 先取出执行所需快照（避免跨 await 持有 portal 借用）。
        enum Step {
            Ready {
                statement: String,
                params: Vec<Value>,
            },
            Chunk {
                head: Vec<Vec<Value>>,
                tail: Vec<Vec<Value>>,
                total: usize,
            },
            Consumed,
        }
        let step = match self.portals.get_mut(&name) {
            None => None,
            Some(portal) => match &mut portal.state {
                PortalState::Completed => Some(Step::Consumed),
                PortalState::Ready => Some(Step::Ready {
                    statement: portal.statement.clone(),
                    params: portal.params.clone(),
                }),
                PortalState::Rows { pending, total } => {
                    let total = *total;
                    let take = if max_rows == 0 {
                        pending.len()
                    } else {
                        (max_rows as usize).min(pending.len())
                    };
                    let tail = pending.split_off(take);
                    let head = std::mem::take(pending);
                    // 余量耗尽与否由 send_rows 统一收尾（Completed / 续传）。
                    Some(Step::Chunk { head, tail, total })
                }
            },
        };

        match step {
            None => {
                self.send_error(
                    stream,
                    "42000",
                    &format!("portal \"{name}\" does not exist"),
                )
                .await
            }
            Some(Step::Consumed) => {
                self.send_error(
                    stream,
                    "24000",
                    &format!("portal \"{name}\" has already been consumed"),
                )
                .await
            }
            Some(Step::Chunk { head, tail, total }) => {
                self.send_rows(stream, &name, head, tail, total).await
            }
            Some(Step::Ready { statement, params }) => {
                let Some(entry) = self.statements.get(&statement) else {
                    return self
                        .send_error(
                            stream,
                            "42000",
                            &format!("prepared statement \"{statement}\" does not exist"),
                        )
                        .await;
                };
                let prepared = entry.prepared.clone();
                match prepared.execute(&params).await {
                    Err(error) => self.send_sql_error(stream, &error).await,
                    Ok(SqlOutcome::AffectedRows(count)) => {
                        // 命令完成标签沿用 A8 映射（与 Simple 路径同形）。
                        if let Some(portal) = self.portals.get_mut(&name) {
                            portal.state = PortalState::Completed;
                        }
                        let bytes = pg_messages::command_complete(&format!("INSERT {count}"));
                        self.write_and_flush(stream, &bytes).await
                    }
                    Ok(SqlOutcome::Rows { rows, .. }) => {
                        let total = rows.len();
                        let (head, tail) = chunk_rows(rows, max_rows);
                        self.send_rows(stream, &name, head, tail, total).await
                    }
                }
            }
        }
    }

    /// 发送一批 DataRow；余量耗尽补 CommandComplete（`SELECT <总行数>`）并置
    /// Completed，有余补 PortalSuspended 并保留余量（S10）。
    async fn send_rows(
        &mut self,
        stream: &mut TcpStream,
        portal_name: &str,
        head: Vec<Vec<Value>>,
        tail: Vec<Vec<Value>>,
        total: usize,
    ) -> Result<(), NetworkError> {
        let mut bytes = Vec::new();
        for row in &head {
            bytes.extend(pg_messages::data_row(row));
        }
        if tail.is_empty() {
            bytes.extend(pg_messages::command_complete(&format!("SELECT {total}")));
            if let Some(portal) = self.portals.get_mut(portal_name) {
                portal.state = PortalState::Completed;
            }
        } else {
            bytes.extend(pg_messages::portal_suspended());
            if let Some(portal) = self.portals.get_mut(portal_name) {
                portal.state = PortalState::Rows {
                    pending: tail,
                    total,
                };
            }
        }
        self.write_and_flush(stream, &bytes).await
    }

    // ── Sync / Close / Flush ───────────────────────────────────────────

    async fn handle_sync(&mut self, stream: &mut TcpStream) -> Result<(), NetworkError> {
        // Sync 关闭全部 portal（A6：portal 生存域 Bind..Sync），跳过态复位。
        self.portals.clear();
        self.skipping = false;
        let bytes = pg_messages::ready_for_query('I');
        self.write_and_flush(stream, &bytes).await
    }

    async fn handle_close(
        &mut self,
        stream: &mut TcpStream,
        payload: &[u8],
    ) -> Result<(), NetworkError> {
        let mut reader = PayloadReader::new(payload);
        let kind = reader.read_byte();
        let name = reader.read_cstr();
        let (Some(kind), Some(name)) = (kind, name) else {
            return self
                .send_error(stream, "42000", "invalid Close message payload")
                .await;
        };
        match kind {
            b'S' => {
                self.statements.remove(&name);
            }
            b'P' => {
                self.portals.remove(&name);
            }
            other => {
                return self
                    .send_error(
                        stream,
                        "42000",
                        &format!("invalid Close message subtype '{}'", other as char),
                    )
                    .await;
            }
        }
        // PG 语义：关闭不存在的名同样 CloseComplete。
        let bytes = pg_messages::close_complete();
        self.write_and_flush(stream, &bytes).await
    }

    /// Flush：冲刷（响应逐消息批写，等价 no-op）。
    async fn handle_flush(&self, stream: &mut TcpStream) -> Result<(), NetworkError> {
        self.write_and_flush(stream, &[]).await
    }
}

/// payload 顺序读取器（越界返回 `None`，由调用方按帧违规拒绝）。
struct PayloadReader<'a> {
    payload: &'a [u8],
    pos: usize,
}

impl<'a> PayloadReader<'a> {
    fn new(payload: &'a [u8]) -> Self {
        Self { payload, pos: 0 }
    }

    fn read_byte(&mut self) -> Option<u8> {
        let byte = self.payload.get(self.pos).copied()?;
        self.pos += 1;
        Some(byte)
    }

    fn read_cstr(&mut self) -> Option<String> {
        let start = self.pos;
        let end = start + self.payload[start..].iter().position(|&b| b == 0)?;
        let text = String::from_utf8_lossy(&self.payload[start..end]).to_string();
        self.pos = end + 1;
        Some(text)
    }

    fn read_i16(&mut self) -> Option<i16> {
        let bytes = self.payload.get(self.pos..self.pos + 2)?;
        self.pos += 2;
        Some(i16::from_be_bytes([bytes[0], bytes[1]]))
    }

    fn read_i32(&mut self) -> Option<i32> {
        let bytes = self.payload.get(self.pos..self.pos + 4)?;
        self.pos += 4;
        Some(i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    /// 读取非负 i16 计数；负数为畸形 payload（如 0xFFFF 符号扩展），返回
    /// `None` 走既有 42000 invalid payload 路径，不做容量分配（R8：帧完整
    /// 而 payload 畸形属可恢复错误）。
    fn read_count(&mut self) -> Option<usize> {
        let count = self.read_i16()?;
        if count < 0 {
            return None;
        }
        Some(count as usize)
    }

    /// Parse 消息尾部的参数 OID 列表。
    fn read_oid_list(&mut self) -> Option<Vec<i32>> {
        let count = self.read_count()?;
        let mut oids = Vec::with_capacity(count);
        for _ in 0..count {
            oids.push(self.read_i32()?);
        }
        Some(oids)
    }
}

/// Bind 消息 payload：portal 名、语句名、参数格式码、原始参数、结果格式码。
/// 任一 count 位为负返回 `None`（调用方按 invalid payload 拒绝）。
fn read_bind_payload(payload: &[u8]) -> Option<BindRequest> {
    let mut reader = PayloadReader::new(payload);
    let portal = reader.read_cstr()?;
    let statement = reader.read_cstr()?;
    let format_count = reader.read_count()?;
    let mut formats = Vec::with_capacity(format_count);
    for _ in 0..format_count {
        formats.push(reader.read_i16()?);
    }
    let param_count = reader.read_count()?;
    let mut params = Vec::with_capacity(param_count);
    for _ in 0..param_count {
        let length = reader.read_i32()?;
        if length < 0 {
            params.push(None);
        } else {
            let bytes = reader
                .payload
                .get(reader.pos..reader.pos + length as usize)?;
            reader.pos += length as usize;
            params.push(Some(bytes.to_vec()));
        }
    }
    let result_count = reader.read_count()?;
    let mut result_formats = Vec::with_capacity(result_count);
    for _ in 0..result_count {
        result_formats.push(reader.read_i16()?);
    }
    Some(BindRequest {
        portal,
        statement,
        formats,
        params,
        result_formats,
    })
}

/// Parse 声明的第 `index`（0 基）个参数 OID；0 与越界视为未声明。
fn declared_oid(param_oids: &[i32], index: usize) -> Option<i32> {
    param_oids.get(index).copied().filter(|&oid| oid != 0)
}

/// 按 `max_rows` 切块：0 = 全量；返回 (本次发送, 余量)。
fn chunk_rows(mut rows: Vec<Vec<Value>>, max_rows: i32) -> (Vec<Vec<Value>>, Vec<Vec<Value>>) {
    let take = if max_rows <= 0 {
        rows.len()
    } else {
        (max_rows as usize).min(rows.len())
    };
    let tail = rows.split_off(take);
    (rows, tail)
}

/// Describe 响应的行描述部分：有列 → RowDescription，无列 → NoData。
fn row_description_or_no_data(columns: Option<Vec<crate::result::ColumnMeta>>) -> Vec<u8> {
    match columns {
        Some(columns) => pg_messages::row_description_from_meta(&columns),
        None => pg_messages::no_data(),
    }
}

/// 参数解码（D4 / R5）：声明 OID 按表解码，未声明 / unknown 705 / text 25
/// 走嗅探序 Int → Float → Bool → Date → Timestamp → String。
fn decode_parameter(text: &str, declared: Option<i32>, ordinal: usize) -> Result<Value, String> {
    /// 按目标形态解码；失败点名参数序号与形态（22P02）。
    fn parse_form(
        text: &str,
        form: &str,
        ordinal: usize,
        decode: impl Fn(&str) -> Option<Value>,
    ) -> Result<Value, String> {
        decode(text).ok_or_else(|| {
            format!("invalid input for parameter {ordinal}: cannot parse \"{text}\" as {form}")
        })
    }
    match declared {
        Some(21 | 23 | 20) => parse_form(text, "integer", ordinal, |text| {
            text.parse::<i64>().ok().map(Value::Int)
        }),
        Some(700 | 701) => parse_form(text, "double precision", ordinal, |text| {
            text.parse::<f64>().ok().map(Value::Float)
        }),
        Some(16) => parse_form(text, "boolean", ordinal, |text| match text {
            "t" | "true" => Some(Value::Bool(true)),
            "f" | "false" => Some(Value::Bool(false)),
            _ => None,
        }),
        Some(1082) => parse_form(text, "date", ordinal, |text| {
            parse_date(text).map(Value::Date)
        }),
        Some(1114) => parse_form(text, "timestamp", ordinal, |text| {
            parse_timestamp(text).map(Value::Timestamp)
        }),
        Some(1700) => parse_form(text, "numeric", ordinal, from_decimal_text),
        Some(17) => parse_form(text, "bytea", ordinal, |text| {
            from_hex_text(text.trim_start_matches("\\x").trim_start_matches("\\X"))
        }),
        _ => Ok(sniff_parameter(text)),
    }
}

/// 未声明类型的内容嗅探（A7）：Int → Float → Bool → Date → Timestamp →
/// String；嗅探不失败（无匹配落 String）。
fn sniff_parameter(text: &str) -> Value {
    if let Ok(value) = text.parse::<i64>() {
        return Value::Int(value);
    }
    if let Ok(value) = text.parse::<f64>() {
        return Value::Float(value);
    }
    if matches!(text, "t" | "true" | "f" | "false") {
        return Value::Bool(text == "t" || text == "true");
    }
    if let Some(days) = parse_date(text) {
        return Value::Date(days);
    }
    if let Some(micros) = parse_timestamp(text) {
        return Value::Timestamp(micros);
    }
    Value::String(text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::Database;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    /// loopback 流对（`pg_protocol_test` 先例）。
    async fn create_stream_pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let client = TcpStream::connect(addr).await.unwrap();
        let (server, _) = listener.accept().await.unwrap();
        (client, server)
    }

    /// 模拟连接循环：从 server 流读 1 字节消息类型交给会话处理——
    /// `handle_message` 的契约是类型字节已被连接循环消费。
    async fn drive(
        session: &mut ExtendedSession,
        stream: &mut TcpStream,
    ) -> Result<(), NetworkError> {
        let mut type_buf = [0u8; 1];
        stream.read_exact(&mut type_buf).await?;
        session.handle_message(stream, type_buf[0]).await
    }

    async fn test_database(statements: &[&str]) -> Arc<Database> {
        let db = Database::open_in_memory().await.unwrap();
        for sql in statements {
            db.execute_sql(sql).await.unwrap();
        }
        Arc::new(db)
    }

    // ── 帧构造 ─────────────────────────────────────────────────────────

    fn cstr(text: &str) -> Vec<u8> {
        let mut bytes = text.as_bytes().to_vec();
        bytes.push(0);
        bytes
    }

    fn frame(msg_type: u8, payload: &[u8]) -> Vec<u8> {
        let mut message = Vec::with_capacity(5 + payload.len());
        message.push(msg_type);
        message.extend_from_slice(&((payload.len() + 4) as i32).to_be_bytes());
        message.extend_from_slice(payload);
        message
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

    /// `params`: `None` = 长度 -1（NULL），`Some(bytes)` = 文本值。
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

    /// Bind payload 变体：三个 count 位直接写字面量（负数 = 畸形计数），
    /// 其余结构合法——负数计数用例的载荷构造（`bind_message` 的计数取自
    /// 切片长度，写不出负数）。
    fn bind_payload_with_counts(format_count: i16, param_count: i16, result_count: i16) -> Vec<u8> {
        let mut payload = Vec::new();
        payload.extend_from_slice(&cstr(""));
        payload.extend_from_slice(&cstr(""));
        payload.extend_from_slice(&format_count.to_be_bytes());
        payload.extend_from_slice(&param_count.to_be_bytes());
        payload.extend_from_slice(&result_count.to_be_bytes());
        payload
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

    fn close_message(kind: u8, name: &str) -> Vec<u8> {
        let mut payload = vec![kind];
        payload.extend_from_slice(&cstr(name));
        frame(b'C', &payload)
    }

    const SYNC_MESSAGE: &[u8] = b"S\0\0\0\x04";
    const FLUSH_MESSAGE: &[u8] = b"H\0\0\0\x04";

    // ── 响应读取 ───────────────────────────────────────────────────────

    /// 读一条消息 → (type, payload)。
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

    /// 读一条消息并断言不是 ErrorResponse（错误响应由专门用例断言——
    /// 丢弃式读取会把错误后 skip-until-Sync 的会话状态吞成挂起）。
    async fn read_ok(stream: &mut TcpStream) -> (u8, Vec<u8>) {
        let (msg_type, payload) = read_message(stream).await;
        assert_ne!(
            msg_type,
            b'E',
            "unexpected ErrorResponse: {:?}",
            error_fields(&payload)
        );
        (msg_type, payload)
    }

    /// 读到 ReadyForQuery 为止，返回全部消息。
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

    /// CommandComplete 载荷 → tag（去尾 NUL）。
    fn command_tag(payload: &[u8]) -> String {
        let end = payload
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(payload.len());
        String::from_utf8_lossy(&payload[..end]).to_string()
    }

    /// RowDescription 载荷 → 首列 (列名, OID)。
    fn first_field(payload: &[u8]) -> (String, i32) {
        let count = i16::from_be_bytes([payload[0], payload[1]]) as usize;
        assert!(count >= 1, "expected at least one field");
        let mut pos = 2;
        let end = payload[pos..].iter().position(|&b| b == 0).unwrap() + pos;
        let name = String::from_utf8_lossy(&payload[pos..end]).to_string();
        pos = end + 1 + 4 + 2; // table OID + column attr
        let oid = i32::from_be_bytes([
            payload[pos],
            payload[pos + 1],
            payload[pos + 2],
            payload[pos + 3],
        ]);
        (name, oid)
    }

    /// DataRow 载荷 → 首列文本值（None = NULL）。
    fn first_column(payload: &[u8]) -> Option<String> {
        let count = i16::from_be_bytes([payload[0], payload[1]]) as usize;
        assert_eq!(count, 1);
        let length = i32::from_be_bytes([payload[2], payload[3], payload[4], payload[5]]);
        if length < 0 {
            return None;
        }
        Some(String::from_utf8_lossy(&payload[6..6 + length as usize]).to_string())
    }

    /// ParameterDescription 载荷 → OID 列表。
    fn parameter_oids(payload: &[u8]) -> Vec<i32> {
        let count = i16::from_be_bytes([payload[0], payload[1]]) as usize;
        (0..count)
            .map(|index| {
                let at = 2 + index * 4;
                i32::from_be_bytes([
                    payload[at],
                    payload[at + 1],
                    payload[at + 2],
                    payload[at + 3],
                ])
            })
            .collect()
    }

    /// 断言消息类型序列。
    fn assert_types(messages: &[(u8, Vec<u8>)], expected: &[u8]) {
        let types: Vec<u8> = messages.iter().map(|(t, _)| *t).collect();
        assert_eq!(types, expected, "unexpected message sequence");
    }

    // ── S4：绑定查询全链 ───────────────────────────────────────────────

    #[tokio::test]
    async fn parse_bind_describe_execute_sync_full_chain() {
        let db = test_database(&[
            "CREATE TABLE t (id INT PRIMARY KEY, name STRING)",
            "INSERT INTO t VALUES (1, 'alice')",
        ])
        .await;
        let (mut client, mut server) = create_stream_pair().await;
        let mut session = ExtendedSession::new(db.clone());

        // Parse（未声明 OID）
        client
            .write_all(&parse_message("", "SELECT name FROM t WHERE id = $1", &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (first_type, _) = read_message(&mut client).await;
        assert_eq!(first_type, b'1');

        // Bind（文本参数 "1"）
        client
            .write_all(&bind_message("p1", "", &[0], &[Some(b"1")], &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (second_type, _) = read_message(&mut client).await;
        assert_eq!(second_type, b'2');

        // Describe(S)：ParameterDescription + RowDescription
        client.write_all(&describe_message(b'S', "")).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (param_type, param_payload) = read_message(&mut client).await;
        assert_eq!(param_type, b't');
        assert_eq!(parameter_oids(&param_payload), vec![0i32]);
        let (row_type, row_payload) = read_message(&mut client).await;
        assert_eq!(row_type, b'T');
        let (column_name, column_oid) = first_field(&row_payload);
        assert_eq!(column_name, "name");
        assert_eq!(column_oid, 25);

        // Describe(P)：RowDescription
        client
            .write_all(&describe_message(b'P', "p1"))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (portal_row_type, portal_row_payload) = read_message(&mut client).await;
        assert_eq!(portal_row_type, b'T');
        assert_eq!(first_field(&portal_row_payload).0, "name");

        // Execute(max_rows 0)
        client.write_all(&execute_message("p1", 0)).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (data_type, data_payload) = read_message(&mut client).await;
        assert_eq!(data_type, b'D');
        assert_eq!(first_column(&data_payload).as_deref(), Some("alice"));
        let (complete_type, complete_payload) = read_message(&mut client).await;
        assert_eq!(complete_type, b'C');
        assert_eq!(command_tag(&complete_payload), "SELECT 1");

        // Sync
        client.write_all(SYNC_MESSAGE).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (ready_type, ready_payload) = read_message(&mut client).await;
        assert_eq!(ready_type, b'Z');
        assert_eq!(ready_payload, b"I");
    }

    // ── S11：skip-until-Sync ───────────────────────────────────────────

    #[tokio::test]
    async fn skip_until_sync_discards_and_recovers() {
        let db = test_database(&["CREATE TABLE t (id INT PRIMARY KEY)"]).await;
        let (mut client, mut server) = create_stream_pair().await;
        let mut session = ExtendedSession::new(db.clone());

        // Parse（合法）
        client
            .write_all(&parse_message("", "SELECT id FROM t WHERE id = $1", &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;

        // Bind：参数个数不符 → 42601 parameter_count_mismatch
        client
            .write_all(&bind_message("", "", &[], &[Some(b"1"), Some(b"2")], &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (error_type, error_payload) = read_message(&mut client).await;
        assert_eq!(error_type, b'E');
        let (code, message) = error_fields(&error_payload);
        assert_eq!(code, "42601");
        assert!(
            message.contains("Parameter count mismatch"),
            "got: {message}"
        );

        // 跳过态：Execute 与 Parse 的字节被丢弃、不产生响应
        client.write_all(&execute_message("", 0)).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        client
            .write_all(&parse_message("", "SELECT 1", &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();

        // Sync：只发 RFQ
        client.write_all(SYNC_MESSAGE).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let messages = read_until_ready(&mut client).await;
        assert_types(&messages, b"Z");
        assert_eq!(messages[0].1, b"I");

        // 被丢弃的 Parse 未产生语句：Describe(S) "" 仍是错误前的原语句
        // （`WHERE id = $1` 1 个参数），未被 "SELECT 1"（0 参数）替换
        client.write_all(&describe_message(b'S', "")).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (param_type, param_payload) = read_message(&mut client).await;
        assert_eq!(param_type, b't');
        assert_eq!(parameter_oids(&param_payload), vec![0i32]);
        let (row_type, _) = read_message(&mut client).await;
        assert_eq!(row_type, b'T');

        // 后续批次正常执行（跳过态已复位，丢弃的 Parse 未产生语句）
        client
            .write_all(&parse_message("", "SELECT id FROM t WHERE id = $1", &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (parse_type, _) = read_message(&mut client).await;
        assert_eq!(parse_type, b'1');
        client
            .write_all(&bind_message("", "", &[], &[Some(b"1")], &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (bind_type, _) = read_message(&mut client).await;
        assert_eq!(bind_type, b'2');
    }

    // ── S10：portal 分块 ───────────────────────────────────────────────

    async fn three_row_session() -> (Arc<Database>, TcpStream, TcpStream) {
        let db = test_database(&[
            "CREATE TABLE t (id INT PRIMARY KEY)",
            "INSERT INTO t VALUES (1)",
            "INSERT INTO t VALUES (2)",
            "INSERT INTO t VALUES (3)",
        ])
        .await;
        let (client, server) = create_stream_pair().await;
        (db, client, server)
    }

    #[tokio::test]
    async fn portal_suspend_chunks_with_total_count() {
        let (db, mut client, mut server) = three_row_session().await;
        let mut session = ExtendedSession::new(db.clone());

        client
            .write_all(&parse_message("", "SELECT id FROM t", &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client
            .write_all(&bind_message("p", "", &[], &[], &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;

        // Execute(max_rows 2)：2 行 + PortalSuspended
        client.write_all(&execute_message("p", 2)).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (t1, p1) = read_message(&mut client).await;
        let (t2, p2) = read_message(&mut client).await;
        let (t3, _) = read_message(&mut client).await;
        assert_eq!((t1, t2, t3), (b'D', b'D', b's'));
        assert_eq!(
            (first_column(&p1).as_deref(), first_column(&p2).as_deref()),
            (Some("1"), Some("2"))
        );

        // Execute(max_rows 2)：余量 1 行 + CommandComplete(SELECT 3)
        client.write_all(&execute_message("p", 2)).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (t4, p4) = read_message(&mut client).await;
        let (t5, p5) = read_message(&mut client).await;
        assert_eq!((t4, t5), (b'D', b'C'));
        assert_eq!(first_column(&p4).as_deref(), Some("3"));
        assert_eq!(command_tag(&p5), "SELECT 3");
    }

    #[tokio::test]
    async fn portal_max_rows_zero_sends_all_rows() {
        let (db, mut client, mut server) = three_row_session().await;
        let mut session = ExtendedSession::new(db.clone());

        client
            .write_all(&parse_message("", "SELECT id FROM t", &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client
            .write_all(&bind_message("p", "", &[], &[], &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;

        client.write_all(&execute_message("p", 0)).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        // Execute 响应不含 ReadyForQuery（只有 Sync 发）——按定数读取。
        let (t1, p1) = read_message(&mut client).await;
        let (t2, p2) = read_message(&mut client).await;
        let (t3, p3) = read_message(&mut client).await;
        let (t4, p4) = read_message(&mut client).await;
        assert_eq!((t1, t2, t3, t4), (b'D', b'D', b'D', b'C'));
        assert_eq!(
            (
                first_column(&p1).as_deref(),
                first_column(&p2).as_deref(),
                first_column(&p3).as_deref()
            ),
            (Some("1"), Some("2"), Some("3"))
        );
        assert_eq!(command_tag(&p4), "SELECT 3");
    }

    #[tokio::test]
    async fn negative_max_rows_rejected_42000() {
        let (db, mut client, mut server) = three_row_session().await;
        let mut session = ExtendedSession::new(db.clone());

        client
            .write_all(&parse_message("", "SELECT id FROM t", &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client
            .write_all(&bind_message("p", "", &[], &[], &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;

        client.write_all(&execute_message("p", -1)).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (error_type, error_payload) = read_message(&mut client).await;
        assert_eq!(error_type, b'E');
        assert_eq!(error_fields(&error_payload).0, "42000");

        client.write_all(SYNC_MESSAGE).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let messages = read_until_ready(&mut client).await;
        assert_types(&messages, b"Z");
    }

    /// S10：已消费 portal 再 Execute → 24000 点名；Sync 关闭全部 portal
    /// （生存域 Bind..Sync）→ 之后 Execute 未知名 → 42000。
    #[tokio::test]
    async fn consumed_portal_execute_rejected_24000_and_cleared_by_sync() {
        let (db, mut client, mut server) = three_row_session().await;
        let mut session = ExtendedSession::new(db.clone());

        client
            .write_all(&parse_message("", "SELECT id FROM t", &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client
            .write_all(&bind_message("p", "", &[], &[], &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;

        // 全量消费（Execute 响应不含 RFQ——按定数读取）
        client.write_all(&execute_message("p", 0)).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (t1, p1) = read_message(&mut client).await;
        let (t2, p2) = read_message(&mut client).await;
        let (t3, p3) = read_message(&mut client).await;
        let (t4, p4) = read_message(&mut client).await;
        assert_eq!((t1, t2, t3, t4), (b'D', b'D', b'D', b'C'));
        assert_eq!(command_tag(&p4), "SELECT 3");
        let _ = (p1, p2, p3);

        // Completed 再 Execute → 24000 点名
        client.write_all(&execute_message("p", 0)).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (error_type, error_payload) = read_message(&mut client).await;
        assert_eq!(error_type, b'E');
        let (code, message) = error_fields(&error_payload);
        assert_eq!(code, "24000");
        assert!(message.contains("p"), "must name the portal: {message}");

        client.write_all(SYNC_MESSAGE).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;

        // Sync 关闭 portal → Execute 未知名 → 42000 点名
        client.write_all(&execute_message("p", 0)).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (error_type, error_payload) = read_message(&mut client).await;
        assert_eq!(error_type, b'E');
        let (code, message) = error_fields(&error_payload);
        assert_eq!(code, "42000");
        assert!(message.contains("p"), "must name the portal: {message}");
    }

    // ── S5：参数解码矩阵 ───────────────────────────────────────────────

    const MATRIX_SCHEMA: &str = "CREATE TABLE m (i INT, f FLOAT, b BOOL, d DATE, ts TIMESTAMP, num DECIMAL(10,2), bl BLOB, s STRING)";

    /// 声明 OID 按表解码：WHERE 匹配返回行（解码错则匹配失败）。
    #[tokio::test]
    async fn declared_oid_decode_matrix() {
        let db = test_database(&[
            MATRIX_SCHEMA,
            "INSERT INTO m VALUES (42, 1.5, TRUE, '2024-01-15', '2024-01-15 10:30:00', 12.34, X'4865', 'hello')",
        ])
        .await;
        let (mut client, mut server) = create_stream_pair().await;
        let mut session = ExtendedSession::new(db.clone());

        let cases: &[(&str, i32, &str, Option<&str>)] = &[
            ("i", 23, "42", Some("42")),
            ("f", 701, "1.5", Some("1.5")),
            ("b", 16, "t", Some("t")),
            ("d", 1082, "2024-01-15", Some("2024-01-15")),
            (
                "ts",
                1114,
                "2024-01-15 10:30:00",
                Some("2024-01-15 10:30:00"),
            ),
            ("num", 1700, "12.34", Some("12.34")),
            ("bl", 17, "\\x4865", Some("4865")),
            ("s", 25, "hello", Some("hello")),
        ];

        for (column, oid, param, expected) in cases {
            let sql = format!("SELECT {column} FROM m WHERE {column} = $1");
            client
                .write_all(&parse_message("", &sql, &[*oid]))
                .await
                .unwrap();
            drive(&mut session, &mut server).await.unwrap();
            let (parse_type, _) = read_message(&mut client).await;
            assert_eq!(parse_type, b'1', "column {column}");

            client
                .write_all(&bind_message("", "", &[], &[Some(param.as_bytes())], &[]))
                .await
                .unwrap();
            drive(&mut session, &mut server).await.unwrap();
            let (bind_type, bind_payload) = read_message(&mut client).await;
            assert_eq!(bind_type, b'2', "column {column}");
            assert!(bind_payload.is_empty());

            client.write_all(&execute_message("", 0)).await.unwrap();
            drive(&mut session, &mut server).await.unwrap();
            let (data_type, data_payload) = read_message(&mut client).await;
            assert_eq!(data_type, b'D', "column {column} param {param}");
            assert_eq!(
                first_column(&data_payload).as_deref(),
                *expected,
                "column {column}"
            );
            let (complete_type, _) = read_message(&mut client).await;
            assert_eq!(complete_type, b'C', "column {column}");

            client.write_all(SYNC_MESSAGE).await.unwrap();
            drive(&mut session, &mut server).await.unwrap();
            let _ = read_ok(&mut client).await;
        }

        // bool 的四种文本形态：t/true 解码成功且匹配；f/false 解码成功但不匹配
        for (param, matches) in [("t", true), ("true", true), ("f", false), ("false", false)] {
            client
                .write_all(&parse_message("", "SELECT b FROM m WHERE b = $1", &[16]))
                .await
                .unwrap();
            drive(&mut session, &mut server).await.unwrap();
            let _ = read_ok(&mut client).await;
            client
                .write_all(&bind_message("", "", &[], &[Some(param.as_bytes())], &[]))
                .await
                .unwrap();
            drive(&mut session, &mut server).await.unwrap();
            let _ = read_ok(&mut client).await;
            client.write_all(&execute_message("", 0)).await.unwrap();
            drive(&mut session, &mut server).await.unwrap();
            // 匹配 → DataRow + CommandComplete；不匹配 → 仅 CommandComplete
            let (first_type, first_payload) = read_message(&mut client).await;
            let matched = if first_type == b'D' {
                let (complete_type, complete_payload) = read_message(&mut client).await;
                assert_eq!(complete_type, b'C');
                command_tag(&complete_payload) == "SELECT 1"
            } else {
                assert_eq!(first_type, b'C');
                command_tag(&first_payload) == "SELECT 1"
            };
            assert_eq!(matched, matches, "bool param {param}");
            client.write_all(SYNC_MESSAGE).await.unwrap();
            drive(&mut session, &mut server).await.unwrap();
            let _ = read_ok(&mut client).await;
        }
    }

    /// 未声明 OID 走嗅探序：Int → Float → Bool → Date → Timestamp → String。
    #[tokio::test]
    async fn undeclared_sniff_order_decodes() {
        let db = test_database(&[
            MATRIX_SCHEMA,
            "INSERT INTO m VALUES (42, 1.5, TRUE, '2024-01-15', '2024-01-15 10:30:00', 12.34, X'4865', 'plain')",
        ])
        .await;
        let (mut client, mut server) = create_stream_pair().await;
        let mut session = ExtendedSession::new(db.clone());

        for (column, param) in [
            ("i", "42"),
            ("f", "1.5"),
            ("b", "true"),
            ("d", "2024-01-15"),
            ("ts", "2024-01-15 10:30:00"),
            ("s", "plain"),
        ] {
            let sql = format!("SELECT {column} FROM m WHERE {column} = $1");
            client
                .write_all(&parse_message("", &sql, &[]))
                .await
                .unwrap();
            drive(&mut session, &mut server).await.unwrap();
            let _ = read_ok(&mut client).await;
            client
                .write_all(&bind_message("", "", &[], &[Some(param.as_bytes())], &[]))
                .await
                .unwrap();
            drive(&mut session, &mut server).await.unwrap();
            let _ = read_ok(&mut client).await;
            client.write_all(&execute_message("", 0)).await.unwrap();
            drive(&mut session, &mut server).await.unwrap();
            let (data_type, _) = read_message(&mut client).await;
            assert_eq!(data_type, b'D', "column {column} param {param}");
            let _ = read_ok(&mut client).await;
            client.write_all(SYNC_MESSAGE).await.unwrap();
            drive(&mut session, &mut server).await.unwrap();
            let _ = read_ok(&mut client).await;
        }
    }

    /// A7 边界 1（按引擎实际行为定义）：数字样文本嗅探为 Int——与 STRING 列
    /// 的严格跨类型相等不匹配（值确实以 Int 落地，而非 String）。
    ///
    /// A7 边界 2：带小数点的文本嗅探为 Float——对 DECIMAL 列的比较被引擎
    /// 拒绝（嗅探序无 Decimal 位；声明 OID 1700 是精确路径，见解码矩阵）。
    #[tokio::test]
    async fn undeclared_numeric_text_binds_as_int_not_string() {
        let db = test_database(&[
            MATRIX_SCHEMA,
            "INSERT INTO m VALUES (1, 1.0, TRUE, '2024-01-15', '2024-01-15 10:30:00', 1.00, X'00', '123')",
        ])
        .await;
        let (mut client, mut server) = create_stream_pair().await;
        let mut session = ExtendedSession::new(db.clone());

        client
            .write_all(&parse_message("", "SELECT s FROM m WHERE s = $1", &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client
            .write_all(&bind_message("", "", &[], &[Some(b"123")], &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client.write_all(&execute_message("", 0)).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        // Int(123) vs String('123') 严格不等 → 0 行
        let (first_type, first_payload) = read_message(&mut client).await;
        assert_eq!(first_type, b'C', "no DataRow expected");
        assert_eq!(command_tag(&first_payload), "SELECT 0");

        client.write_all(SYNC_MESSAGE).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;

        // 边界 2：未声明 "12.34" → 嗅探 Float → 对 DECIMAL 列比较被拒绝
        client
            .write_all(&parse_message("", "SELECT num FROM m WHERE num = $1", &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client
            .write_all(&bind_message("", "", &[], &[Some(b"12.34")], &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client.write_all(&execute_message("", 0)).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (error_type, error_payload) = read_message(&mut client).await;
        assert_eq!(error_type, b'E');
        assert!(
            !error_fields(&error_payload).0.is_empty(),
            "boundary error carries passthrough classification"
        );
    }

    /// 解码失败 → 22P02 点名参数序号与目标形态。
    #[tokio::test]
    async fn decode_failure_22p02_names_ordinal_and_form() {
        let db = test_database(&["CREATE TABLE t (i INT PRIMARY KEY)"]).await;
        let (mut client, mut server) = create_stream_pair().await;
        let mut session = ExtendedSession::new(db.clone());

        client
            .write_all(&parse_message("", "SELECT i FROM t WHERE i = $1", &[23]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client
            .write_all(&bind_message("", "", &[], &[Some(b"abc")], &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (error_type, error_payload) = read_message(&mut client).await;
        assert_eq!(error_type, b'E');
        let (code, message) = error_fields(&error_payload);
        assert_eq!(code, "22P02");
        assert!(message.contains("parameter 1"), "got: {message}");
        assert!(message.contains("integer"), "got: {message}");
    }

    /// 二进制格式参数 → 0A000 点名。
    #[tokio::test]
    async fn binary_parameter_format_rejected_0a000() {
        let db = test_database(&["CREATE TABLE t (i INT PRIMARY KEY)"]).await;
        let (mut client, mut server) = create_stream_pair().await;
        let mut session = ExtendedSession::new(db.clone());
        client
            .write_all(&parse_message("", "SELECT i FROM t WHERE i = $1", &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client
            .write_all(&bind_message("", "", &[1], &[Some(b"\x00\x01")], &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (error_type, error_payload) = read_message(&mut client).await;
        assert_eq!(error_type, b'E');
        assert_eq!(error_fields(&error_payload).0, "0A000");
    }

    /// Plan Review F1：生效格式码 1 且值为 NULL（长度 -1）的参数同样
    /// 0A000 点名拒绝——拒绝不以值为条件（R5/D6 无条件条款）。
    #[tokio::test]
    async fn binary_format_null_parameter_rejected_0a000() {
        let db = test_database(&["CREATE TABLE t (i INT PRIMARY KEY)"]).await;
        let (mut client, mut server) = create_stream_pair().await;
        let mut session = ExtendedSession::new(db.clone());

        client
            .write_all(&parse_message("", "SELECT i FROM t WHERE i = $1", &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;

        client
            .write_all(&bind_message("", "", &[1], &[None], &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (error_type, error_payload) = read_message(&mut client).await;
        assert_eq!(error_type, b'E');
        let (code, message) = error_fields(&error_payload);
        assert_eq!(code, "0A000");
        assert!(message.contains("parameter 1"), "got: {message}");

        client.write_all(SYNC_MESSAGE).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let messages = read_until_ready(&mut client).await;
        assert_types(&messages, b"Z");
    }

    /// 结果格式码含二进制 → 0A000 点名。
    #[tokio::test]
    async fn binary_result_format_rejected_0a000() {
        let db = test_database(&["CREATE TABLE t (i INT PRIMARY KEY)"]).await;
        let (mut client, mut server) = create_stream_pair().await;
        let mut session = ExtendedSession::new(db.clone());

        client
            .write_all(&parse_message("", "SELECT i FROM t", &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client
            .write_all(&bind_message("", "", &[], &[], &[1]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (error_type, error_payload) = read_message(&mut client).await;
        assert_eq!(error_type, b'E');
        assert_eq!(error_fields(&error_payload).0, "0A000");
    }

    /// Plan Review F2：Bind 的三个 count 位为负（如 0xFFFF）是畸形
    /// payload——走既有 invalid payload（42000）可恢复路径，Sync 后连接
    /// 继续（现状负 i16 符号扩展触发 capacity overflow panic）。
    #[tokio::test]
    async fn negative_bind_counts_rejected_42000() {
        let db = test_database(&["CREATE TABLE t (i INT PRIMARY KEY)"]).await;
        let (mut client, mut server) = create_stream_pair().await;
        let mut session = ExtendedSession::new(db.clone());

        for (label, payload) in [
            ("format_count", bind_payload_with_counts(-1, 0, 0)),
            ("param_count", bind_payload_with_counts(0, -1, 0)),
            ("result_count", bind_payload_with_counts(0, 0, -1)),
        ] {
            client.write_all(&frame(b'B', &payload)).await.unwrap();
            drive(&mut session, &mut server).await.unwrap();
            let (error_type, error_payload) = read_message(&mut client).await;
            assert_eq!(error_type, b'E', "count {label}");
            let (code, message) = error_fields(&error_payload);
            assert_eq!(code, "42000", "count {label}");
            assert!(
                message.contains("invalid Bind message payload"),
                "count {label}: {message}"
            );

            client.write_all(SYNC_MESSAGE).await.unwrap();
            drive(&mut session, &mut server).await.unwrap();
            let messages = read_until_ready(&mut client).await;
            assert_types(&messages, b"Z");
        }
    }

    /// Plan Review F2：Parse 的 OID 计数为负同样畸形 payload——42000
    /// 可恢复（现状 capacity overflow panic）。
    #[tokio::test]
    async fn negative_parse_oid_count_rejected_42000() {
        let db = test_database(&["CREATE TABLE t (i INT PRIMARY KEY)"]).await;
        let (mut client, mut server) = create_stream_pair().await;
        let mut session = ExtendedSession::new(db.clone());

        let mut payload = Vec::new();
        payload.extend_from_slice(&cstr(""));
        payload.extend_from_slice(&cstr("SELECT 1"));
        payload.extend_from_slice(&(-1i16).to_be_bytes());
        client.write_all(&frame(b'P', &payload)).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (error_type, error_payload) = read_message(&mut client).await;
        assert_eq!(error_type, b'E');
        let (code, message) = error_fields(&error_payload);
        assert_eq!(code, "42000");
        assert!(
            message.contains("invalid Parse message payload"),
            "got: {message}"
        );

        client.write_all(SYNC_MESSAGE).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let messages = read_until_ready(&mut client).await;
        assert_types(&messages, b"Z");
    }

    /// 格式码列表短于参数个数：空列表全 text；单项沿用到最后一个参数。
    #[tokio::test]
    async fn format_code_list_shorter_than_params_uses_last() {
        let db = test_database(&["CREATE TABLE t (a INT, b INT)"]).await;
        let (mut client, mut server) = create_stream_pair().await;
        let mut session = ExtendedSession::new(db.clone());

        client
            .write_all(&parse_message("", "INSERT INTO t VALUES ($1, $2)", &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;

        // 空格式码列表 → 全 text
        client
            .write_all(&bind_message("", "", &[], &[Some(b"1"), Some(b"2")], &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (bind_type, _) = read_message(&mut client).await;
        assert_eq!(bind_type, b'2');

        client.write_all(&execute_message("", 0)).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (complete_type, complete_payload) = read_message(&mut client).await;
        assert_eq!(complete_type, b'C');
        assert_eq!(command_tag(&complete_payload), "INSERT 1");

        client.write_all(SYNC_MESSAGE).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;

        // 单项格式码 [0] 沿用到两个参数
        client
            .write_all(&bind_message("", "", &[0], &[Some(b"3"), Some(b"4")], &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (bind_type, _) = read_message(&mut client).await;
        assert_eq!(bind_type, b'2');
        client.write_all(&execute_message("", 0)).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (complete_type, complete_payload) = read_message(&mut client).await;
        assert_eq!(complete_type, b'C');
        assert_eq!(command_tag(&complete_payload), "INSERT 1");
    }

    /// 长度 -1 → NULL：绑定 NULL 插入并读回 NULL。
    #[tokio::test]
    async fn null_parameter_inserts_and_reads_back() {
        let db = test_database(&["CREATE TABLE t (v INT)"]).await;
        let (mut client, mut server) = create_stream_pair().await;
        let mut session = ExtendedSession::new(db.clone());

        client
            .write_all(&parse_message("", "INSERT INTO t VALUES ($1)", &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client
            .write_all(&bind_message("", "", &[], &[None], &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client.write_all(&execute_message("", 0)).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (complete_type, complete_payload) = read_message(&mut client).await;
        assert_eq!(complete_type, b'C');
        assert_eq!(command_tag(&complete_payload), "INSERT 1");
        client.write_all(SYNC_MESSAGE).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;

        client
            .write_all(&parse_message("", "SELECT v FROM t", &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client
            .write_all(&bind_message("", "", &[], &[], &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client.write_all(&execute_message("", 0)).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (data_type, data_payload) = read_message(&mut client).await;
        assert_eq!(data_type, b'D');
        assert_eq!(first_column(&data_payload), None);
    }

    // ── S6：DML 绑定执行 ───────────────────────────────────────────────

    #[tokio::test]
    async fn dml_bind_execution_persists_and_reads_back() {
        let db = test_database(&["CREATE TABLE t (id INT PRIMARY KEY, name STRING)"]).await;
        let (mut client, mut server) = create_stream_pair().await;
        let mut session = ExtendedSession::new(db.clone());

        // INSERT 绑定执行
        client
            .write_all(&parse_message("", "INSERT INTO t VALUES ($1, $2)", &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client
            .write_all(&bind_message("", "", &[], &[Some(b"1"), Some(b"one")], &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client.write_all(&execute_message("", 0)).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (complete_type, complete_payload) = read_message(&mut client).await;
        assert_eq!(complete_type, b'C');
        assert_eq!(command_tag(&complete_payload), "INSERT 1");
        client.write_all(SYNC_MESSAGE).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;

        // 读回（新批次）
        client
            .write_all(&parse_message("", "SELECT name FROM t WHERE id = $1", &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client
            .write_all(&bind_message("", "", &[], &[Some(b"1")], &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client.write_all(&execute_message("", 0)).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (data_type, data_payload) = read_message(&mut client).await;
        assert_eq!(data_type, b'D');
        assert_eq!(first_column(&data_payload).as_deref(), Some("one"));
        let (complete_type, _) = read_message(&mut client).await;
        assert_eq!(complete_type, b'C');

        // UPDATE 同型（标签沿用 A8：INSERT <n>）
        client
            .write_all(&parse_message("", "UPDATE t SET name = $1", &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client
            .write_all(&bind_message("", "", &[], &[Some(b"two")], &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client.write_all(&execute_message("", 0)).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (update_type, update_payload) = read_message(&mut client).await;
        assert_eq!(update_type, b'C');
        assert_eq!(command_tag(&update_payload), "INSERT 1");
        client.write_all(SYNC_MESSAGE).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;

        // DELETE 同型（DELETE WHERE 的参数化整体是既有库面拒绝——定位键
        // 计划期物化——用字面量 WHERE 见证 DELETE 的扩展协议路径与标签）
        client
            .write_all(&parse_message("", "DELETE FROM t WHERE id = 1", &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client
            .write_all(&bind_message("", "", &[], &[], &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client.write_all(&execute_message("", 0)).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (delete_type, delete_payload) = read_message(&mut client).await;
        assert_eq!(delete_type, b'C');
        assert_eq!(command_tag(&delete_payload), "INSERT 1");
        client.write_all(SYNC_MESSAGE).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
    }

    // ── S7：多语句与空查询 ─────────────────────────────────────────────

    #[tokio::test]
    async fn multi_statement_and_empty_sql_rejected_42601() {
        let db = test_database(&["CREATE TABLE t (id INT PRIMARY KEY)"]).await;
        let (mut client, mut server) = create_stream_pair().await;
        let mut session = ExtendedSession::new(db.clone());

        // 多语句沿用库面拒绝（message 与 SQLSTATE 与库面 SqlError 逐字段
        // 相同；库面多语句错误无 SQLSTATE 分类，回落与 Simple 路径同口径）。
        let expected = db.execute_sql("SELECT 1; SELECT 2").await.unwrap_err();
        client
            .write_all(&parse_message("", "SELECT 1; SELECT 2", &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (error_type, error_payload) = read_message(&mut client).await;
        assert_eq!(error_type, b'E');
        let (code, message) = error_fields(&error_payload);
        assert_eq!(code, expected.sqlstate.as_deref().unwrap_or("58000"));
        assert_eq!(message, expected.message);

        client.write_all(SYNC_MESSAGE).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;

        client.write_all(&parse_message("", "", &[])).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (empty_type, empty_payload) = read_message(&mut client).await;
        assert_eq!(empty_type, b'E');
        let (code, message) = error_fields(&empty_payload);
        assert_eq!(code, "42601");
        assert!(message.contains("Empty SQL"), "got: {message}");
    }

    // ── S8：语句跨 Sync 复用与重 Parse 替换 ───────────────────────────

    #[tokio::test]
    async fn statement_survives_sync_and_reparse_replaces() {
        let db = test_database(&["CREATE TABLE t (id INT PRIMARY KEY)"]).await;
        let (mut client, mut server) = create_stream_pair().await;
        let mut session = ExtendedSession::new(db.clone());

        // Parse 命名语句 s1 → Sync
        client
            .write_all(&parse_message("s1", "SELECT id FROM t WHERE id = $1", &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client.write_all(SYNC_MESSAGE).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;

        // 新批次 Bind s1 + Execute + Flush（H 等价 no-op，无额外响应）
        client
            .write_all(&bind_message("", "s1", &[], &[Some(b"7")], &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client.write_all(FLUSH_MESSAGE).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        client.write_all(&execute_message("", 0)).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (complete_type, complete_payload) = read_message(&mut client).await;
        assert_eq!(complete_type, b'C');
        assert_eq!(command_tag(&complete_payload), "SELECT 0");
        client.write_all(SYNC_MESSAGE).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;

        // 重 Parse s1 为不同 SQL → Sync → Bind s1 执行的是新 SQL
        client
            .write_all(&parse_message("s1", "SELECT 42 + $1", &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client.write_all(SYNC_MESSAGE).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;

        client
            .write_all(&bind_message("", "s1", &[], &[Some(b"1")], &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client.write_all(&execute_message("", 0)).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (data_type, data_payload) = read_message(&mut client).await;
        assert_eq!(data_type, b'D');
        assert_eq!(first_column(&data_payload).as_deref(), Some("43"));
    }

    // ── S9：Close 与未知名 ─────────────────────────────────────────────

    #[tokio::test]
    async fn close_completes_and_names_rejected_after_close() {
        let db = test_database(&["CREATE TABLE t (id INT PRIMARY KEY)"]).await;
        let (mut client, mut server) = create_stream_pair().await;
        let mut session = ExtendedSession::new(db.clone());

        client
            .write_all(&parse_message("s1", "SELECT id FROM t WHERE id = $1", &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client
            .write_all(&bind_message("p1", "s1", &[], &[Some(b"1")], &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;

        // Close 已存在与不存在的名：一律 CloseComplete
        for (kind, name) in [
            (b'S', "s1"),
            (b'P', "p1"),
            (b'S', "missing-stmt"),
            (b'P', "missing-portal"),
        ] {
            client.write_all(&close_message(kind, name)).await.unwrap();
            drive(&mut session, &mut server).await.unwrap();
            let (close_type, close_payload) = read_message(&mut client).await;
            assert_eq!(close_type, b'3', "close {kind} {name}");
            assert!(close_payload.is_empty());
        }

        // 关闭后再 Bind / Execute / Describe 该名 → 42000 点名缺失名
        client
            .write_all(&bind_message("", "s1", &[], &[Some(b"1")], &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (bind_error, bind_payload) = read_message(&mut client).await;
        assert_eq!(bind_error, b'E');
        let (code, message) = error_fields(&bind_payload);
        assert_eq!(code, "42000");
        assert!(message.contains("s1"), "got: {message}");

        client.write_all(SYNC_MESSAGE).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;

        client.write_all(&execute_message("p1", 0)).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (execute_error, execute_payload) = read_message(&mut client).await;
        assert_eq!(execute_error, b'E');
        let (code, message) = error_fields(&execute_payload);
        assert_eq!(code, "42000");
        assert!(message.contains("p1"), "got: {message}");
    }

    #[tokio::test]
    async fn unknown_statement_and_portal_names_rejected_42000() {
        let db = test_database(&["CREATE TABLE t (id INT PRIMARY KEY)"]).await;
        let (mut client, mut server) = create_stream_pair().await;
        let mut session = ExtendedSession::new(db.clone());

        // Bind 未知语句
        client
            .write_all(&bind_message("", "no-such-stmt", &[], &[Some(b"1")], &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (t, p) = read_message(&mut client).await;
        assert_eq!(t, b'E');
        assert_eq!(error_fields(&p).0, "42000");

        client.write_all(SYNC_MESSAGE).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;

        // Describe(S) 未知语句
        client
            .write_all(&describe_message(b'S', "no-such-stmt"))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (t, p) = read_message(&mut client).await;
        assert_eq!(t, b'E');
        assert_eq!(error_fields(&p).0, "42000");

        client.write_all(SYNC_MESSAGE).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;

        // Execute 未知 portal / Describe(P) 未知 portal
        client
            .write_all(&execute_message("no-portal", 0))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (t, p) = read_message(&mut client).await;
        assert_eq!(t, b'E');
        assert_eq!(error_fields(&p).0, "42000");

        client.write_all(SYNC_MESSAGE).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;

        client
            .write_all(&describe_message(b'P', "no-portal"))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (t, p) = read_message(&mut client).await;
        assert_eq!(t, b'E');
        assert_eq!(error_fields(&p).0, "42000");
    }

    // ── S12：SQL 执行错误分类透传 ──────────────────────────────────────

    #[tokio::test]
    async fn sql_error_message_and_sqlstate_passthrough() {
        let db = test_database(&[
            "CREATE TABLE t (id INT PRIMARY KEY)",
            "INSERT INTO t VALUES (1)",
        ])
        .await;
        let (mut client, mut server) = create_stream_pair().await;
        let mut session = ExtendedSession::new(db.clone());

        // prepare 期错误（表不存在）：与库面 SqlError 逐字段相同
        let expected = db
            .execute_sql("SELECT * FROM nosuchtable")
            .await
            .unwrap_err();
        client
            .write_all(&parse_message("", "SELECT * FROM nosuchtable", &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (t, p) = read_message(&mut client).await;
        assert_eq!(t, b'E');
        let (code, message) = error_fields(&p);
        assert_eq!(code, expected.sqlstate.as_deref().unwrap_or("58000"));
        assert_eq!(message, expected.message);

        client.write_all(SYNC_MESSAGE).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;

        // 执行期错误（唯一约束）：与库面 SqlError 逐字段相同
        let expected = db
            .execute_sql("INSERT INTO t VALUES (1)")
            .await
            .unwrap_err();

        client
            .write_all(&parse_message("", "INSERT INTO t VALUES ($1)", &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client
            .write_all(&bind_message("", "", &[], &[Some(b"1")], &[]))
            .await
            .unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let _ = read_ok(&mut client).await;
        client.write_all(&execute_message("", 0)).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let (t, p) = read_message(&mut client).await;
        assert_eq!(t, b'E');
        let (code, message) = error_fields(&p);
        assert_eq!(code, expected.sqlstate.as_deref().unwrap_or("58000"));
        assert_eq!(message, expected.message);

        // Sync 恢复后会话继续
        client.write_all(SYNC_MESSAGE).await.unwrap();
        drive(&mut session, &mut server).await.unwrap();
        let messages = read_until_ready(&mut client).await;
        assert_types(&messages, b"Z");
    }
}
