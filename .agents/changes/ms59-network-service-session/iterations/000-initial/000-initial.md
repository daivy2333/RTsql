# Iteration 000 / Cycle 000: Extended Query 协议面

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T1, T2, T3, T4, T5
- Inherited scope: 需求 R3–R9 与场景 S1–S13、S17、S18（`proposal.md`）；设计 D1–D7、D11–D13（`design.md`）；R1、R2、R10 与 S14–S16、S19 属 Iteration 001。
- Excluded scope: `rtsql serve` 子命令、CLI 分派面、Server 停机 drain（`JoinSet`）、信号接线、文档；Simple Query 与 JSON 协议的响应字节（除 D13 的 'X' 断开噪声消除外）；认证、附加库、显式事务、二进制格式、SSL 加密（`proposal.md` 明确不做）。

**Objective**

lib `Server` 上 PG Extended Query 全消息面可用并经真实 TCP 验收：`$N` 参数绑定（OID 表 + 嗅探序 + 拒绝面）、预编译语句与 portal 的生命周期（suspend / Close / Sync 即亡）、skip-until-Sync、SQLSTATE 边界矩阵（D6）、启动协商（SSL/GSSENC → 'N'、CancelRequest → 关闭）。Simple 'Q' 响应字节逐字节不变，既有 network 测试批全绿。`PreparedStatement::describe()` 库面与 `$N` 占位符形态作为库能力落地。

**Investigation Facts**

- Starting point: 分支 `changes/ms59-network-service-session` @ `8a8b81a`，产品代码与 `master` @ `8dd3bb0` 相同。Linux x86_64（WSL2），cargo/rustc 1.99.1，7.6 GiB 内存。构建一律 `-j 2`，测试一律 `-- --test-threads=1`（M19）。
- 变更前验证（2026-11-28，本基点，全部真实运行）：
  - `cargo test -j 2 --lib --bins -- --test-threads=1`：lib 506 passed / 0 failed / 1 ignored，bins 0 tests，exit 0（22.06s）。
  - `cargo test -j 2 --test pg_protocol_test --test pg_integration_test --test pg_messages_test --test connection_limit_test --test network_protocol_test --test network_server_test -- --test-threads=1`：依次 11/0、6/0、9/0、3/0、5/0、0/0，exit 0。
  - `cargo test -j 2 --test cli_test -- --test-threads=1`：162 passed / 0 failed / 2 ignored（131.76s）——供 Iteration 001 沿用。
  - `cargo clippy -j 2 --offline --locked --all-targets --message-format=short`：所涉文件基线 `src/pipeline.rs` 1 条（`match expression looks like matches!`，:301）、`src/parser/planner/query.rs` 1 条（very complex type，:3888，本变更不触碰）；`placeholder.rs`、`database.rs`、`cli/mod.rs`、`network/*.rs` 均 0 条。命令退出码非 0（仓库基线既有，`design.md` D14）。
  - `rustfmt --check --edition 2021`（逐文件）：`placeholder.rs` 0、`pipeline.rs` 0、`database.rs` 2、`cli/mod.rs` 3、`network/*.rs` 全部 0（`design.md` D14 基线）。
  - cargo 会打印一行宿主告警 `/home/daivy/.cargo/config is deprecated in favor of config.toml`，来自宿主配置，与代码无关。
- Current-State Evidence:

**网络层现状（全部逐文件实读）**

- `src/network/server.rs`（70 行）：`Server { addr, database: Arc<Database>, shutdown: CancellationToken, connection_semaphore: Arc<Semaphore> }`；`new(addr, database, max_connections)`；`shutdown_token()` 克隆令牌；`run()` 循环 `select! { listener.accept() ⇒ …, shutdown.cancelled() ⇒ break }`。accept 成功后 `set_nodelay(true)`、构造 `ConnectionHandler::new(PgProtocol::new(), SqlHandler::new(self.database.clone()))`、`tokio::spawn`（任务内 `sem.acquire_owned().await.expect("semaphore closed")` 后 `handler.handle(stream)`，错误 `eprintln!("Connection error from {addr}: {e}")`）。停机只 break accept 循环，**活动任务不被等待**（drain 缺口属 Iteration 001 T6，本 Cycle 不动）。`Server` 顶部 `println!("Server listening on {addr}")`（stdout）。
- `src/network/connection.rs`（36 行）：泛型 `ConnectionHandler<P: Protocol>` 的 `handle(stream)` 循环——`parse_request` → `Some(req)` 时 `handler.execute(req)` → `write_response`；`None` 继续循环（permit 保持）。本 Cycle 在同文件新增具体类型 `PgConnectionHandler`；泛型类型与 `JsonProtocol` 原样保留。
- `src/network/pg_protocol.rs`（336 行）：`ProtocolState { Startup, Ready, Querying }`；`PgProtocol::new()`（`rand::thread_rng` 生成 process_id/secret_key、`buffer`/`write_buf` 各 8 KiB）+ `Default`。`handle_startup`：读 4 字节长度 → 读余量 → 首个 i32 为协议版本，`!= 196608` 时 `NetworkError::ProtocolParse("Unsupported protocol version: {version}")`（SSLRequest 80877103 / GSSENCRequest 80877104 / CancelRequest 80877102 都落进这个拒绝臂）→ 通过则 `send_startup_response`（AuthenticationOk + 3×ParameterStatus + BackendKeyData + ReadyForQuery('I')，批写 flush）→ state=Ready。Ready 态 `parse_request`：读 1 字节类型，`Q` → `handle_query`（读长度 + SQL 文本去尾 NUL → `Request::Query`，state=Querying）；`X` → `handle_terminate`（读长度，返回 `Ok(None)`——循环随后再阻塞读，客户端已断开时以 EOF 错误收场）；其他字节 → `ProtocolParse("Unexpected message type …")`。`write_response` 四臂：QueryResult（空行集 → `command_complete("SELECT 0")`；有行 → 列名 `col{i}` + `json_to_value` 逐值转换 → row_description + data_row* + CommandComplete + RFQ('I')）、AffectedRows（`INSERT {count}`）、Error（severity ERROR、sqlstate 缺省 58000）、Pong。每臂写后 `state = Ready`。**本 Cycle 的 startup 分支（T5）与 Ready 态分派（T4）都在这里改**；Simple 响应字节不动。
- `src/network/handler.rs`（32 行）：`SqlHandler::execute(Request) → Response`，`Request::Ping` 本地 Pong，其余取 SQL 调 `database.execute_sql(&sql)` → `to_response`。
- `src/network/protocol.rs`（229 行）：`Protocol` trait（`parse_request` / `write_response`，TcpStream 直连）；`Request` 五变体；`Response` 四变体（Error 带 `sqlstate: Option<String>`，None 时 JSON 省略字段）；`to_response(SqlOutcome)`：Rows → QueryResult（逐值 `value_to_json`，**Bool → json true → `json_to_value` 的 `_` 回退臂丢成 Null**——Simple 路径既有缺陷，见范围外缺陷候选；本 Cycle 的 Extended 路径用原生 `Value` 直出，不经此往返）、AffectedRows → AffectedRows、Err → Error 透传。`JsonProtocol` 在同文件，本 Cycle 不动。
- `src/network/pg_messages.rs`（291 行）：`authentication_ok` / `parameter_status` / `backend_key_data` / `ready_for_query(status)` / `row_description(&[(name, Value)])`（OID 表：Int 23、String 25、Float 701、Bool 16、Null 0、Date 1082、Timestamp 1114、Decimal 1700、Blob 17；type_size 与 format code 0 text）/ `data_row(&[Value])`（全变体文本编码：Bool `t`/`f`、Date/Timestamp 经 `datetime::format_*` DA5、Decimal/Blob `to_string`、Null 长度 -1）/ `command_complete(tag)` / `error_response(severity, code, message)`（S/V/C/M 字段）/ `map_error_to_sqlstate(&NetworkError)`（ProtocolParse→42000、Io→58000、SqlParse→42601、Execution→42000、ProtocolWrite→58000）。新 builder 全部加在这里，既有函数不动。
- `src/network/mod.rs`：导出面（`ConnectionHandler`、`PgProtocol`、`Server`、协议类型）；`PgConnectionHandler` 与 `ExtendedSession`（如需 pub）在此登记。

**库面现状**

- `src/database.rs`：`Database::prepare(sql)`（:1064）——`schema_version()` 先读（保守）→ `pipeline::plan_prepared`（parse → 单语句检查 → `assign_placeholder_indices` → `plan_stage_uncached`，不写 plan cache）→ `PreparedStatement { db: Database 克隆, sql, state: std Mutex<PreparedState{plan, param_count, schema_version}>, exec_gate: tokio Mutex }`。`PreparedStatement::execute(params)`（:1306 附近）——`exec_gate` 锁内 `resolve_plan()`（版本戳匹配克隆自持计划；失配完整重跑 parse+编号+计划并回写）→ `check_param_count`（`parameter_count_mismatch`，42601）→ `materialize_params` → `execute_stage`。`execute_in_tx(params, tx)` 同型。`describe()`（T2 新增）按 D5 复用 `resolve_plan`。
- `src/pipeline.rs`：`plan_prepared`（:1696，pub(crate)）返回 `(plan, placeholder_count)`；`parameter_count_mismatch`（:1751）文案 `"Parameter count mismatch: expected {n} placeholder(s), got {m} parameter(s)"`；`materialize_params`（:1764）——Insert/Upsert 的 `ValueParamSlot{row,col,param_index}` 值位物化 + `inject_correlated_values`（按标记串 `__param_{index}` 注入全部表达式位；**同一标记多处出现各得同一参数值**，重复 `$N` 引用可行）；`open_rows`（:1880）示范 plan 级列描述链：`is_row_producing(&plan)`（:777）→ `PlanBuilder::new().get_plan_output_columns(&plan)`（`parser/planner/query.rs:145`，pub(crate)）→ `plan_type_slots`（:2153）→ `resolve_type_slots`（:2364，async，读 catalog）→ `declared_column_metadata`（:2014）→ `Vec<ColumnMeta>`；非行语句在 `open_rows` 里以 `STREAMING_REQUIRES_ROWS` 拒绝（describe 复用同一判定，不走拒绝文本）。
- `src/parser/placeholder.rs`（760 行）：`PARAM_PREFIX = "__param_"`；`placeholder_index(text)` 解析标记序号；`unsupported_placeholder_message`（裸 `?` 一款文案 + 其他形态 `"unsupported placeholder form '{text}': only bare '?' is supported"`）；`count_placeholders`（clone 后走同一遍历，计数模式不做形态拒绝）——唯一消费者 `pipeline.rs:372` 的 plan cache 可缓存判定（`count_placeholders(stmt) == 0`）；`expr_has_placeholder`（计划面不可达位判定）；`assign_placeholder_indices`（分配模式）。`Walker::handle_value`（:127）：`Value::Placeholder(text)` → DDL 中拒绝 → `PARAM_PREFIX` 开头幂等计入 → `text != "?"` 时分配模式拒绝（**`$1` 现在死在这里**）/ 计数模式 +1 → 裸 `?` 顺序编号。遍历覆盖全部语句/表达式形态（编译器穷尽）。T1 改动点：`handle_value` 新增 `$<digits>` 分支（N ≥ 1 → 改写 `__param_{N-1}`、显式最大 N 计数；N = 0 点名拒绝；混用裸 `?` 与 `$N` 计划期点名拒绝）、模块头文档、`unsupported_placeholder_message` 保持对 `?N`/`:name`/`@name` 的既有文案。
- 消费面贯通证据：`parser/planner/ddl_dml.rs:956`（INSERT VALUES）与 `:644`（UPSERT DO UPDATE 右值）都经 `placeholder_index(text)` 读标记序号 → `InsertValue::Param(index)` / `UpsertValueExpr::Param(index)` → `materialize_params` 物化——**显式 `$N` 编号全链可用，无需改计划面**；`expression.rs:418` 同源（表达式位）。现有测试没有锚定 `$N` 拒绝文案的断言（tests/ 全文 grep 0 命中）。
- 库入口拒绝面（网络路径语义基底，不改）：`parser/planner/mod.rs:469` `build_plan` 对事务语句（BEGIN/COMMIT/ROLLBACK——"only supported in an rtsql CLI session"）与 `:913` ATTACH 计划期点名拒绝，SQLSTATE 均 0A000（`parser/error.rs:148` 映射表）；多语句 `multi_statement_rejected`；`PlanError::sqlstate()` 映射表完整。
- 参数解码助手（T3 用，全部 crate 内可访问）：`executor::datetime::parse_date(s) -> Option<i32>`（:96）、`parse_timestamp(s) -> Option<i64>`（:128）（pub(crate)）；`executor::value::from_decimal_text(text) -> Option<Value>`（:84，pub(crate)）；`from_hex_text(text) -> Option<Value>`（Blob `\x` 形态，:124，pub(crate)）。

**CLI/信号先例（Iteration 001 消费，本 Cycle 只记录）**

- `src/cli/mod.rs`：`execute_command` 顶部集中校验与口令解析；`resolve_main_db_path`（:726）；`open_with_env`（:932，aborted future + WAL 水位/查询内存 env 单点）；`finish`（:978，close 失败退出码映射）；`execute_session_command` 的 `session::os_signal(session::SignalKind::Interrupt/Terminate)` 一对信号源先例；`sigint_future`/`sigterm_future` 构造期安装；`ExitStatus` 家族与 `open_error_status`（locked 4 / invalid key 5）。

**Code and Critical Path**

扩展批一条消息的生命周期：`Server::run` accept → `PgConnectionHandler::handle(stream)` → startup（SSL/GSSENC 'N' 分支；3.0 握手响应字节不变）→ 循环读 1 字节类型 → 扩展字母 → `ExtendedSession::handle_message`：Parse 调 `Database::prepare`（`plan_prepared`：T1 后接受 `$N`）存 `StatementEntry`；Bind 解码参数（D4 OID 表/嗅探）+ 个数校验 → `Portal`；Describe 调 `PreparedStatement::describe`（T2）→ ParameterDescription/RowDescription（T2 的 `row_description_from_meta`）；Execute 首次调 `PreparedStatement::execute(params)`（引擎完整执行，行驻 portal）→ 按 `max_rows` 切片发 `data_row`，余量 PortalSuspended；Sync 清 portal + RFQ('I')。SQL 错误 → ErrorResponse（`SqlError.sqlstate` 原样）+ skip-until-Sync；协议状态错误按 D6 矩阵。'Q' 走既有 `PgProtocol` + `SqlHandler` 路径（字节不变）；'X' 干净 break；EOF/未知帧 → `NetworkError` → 连接断开（现状）。

**Implementation Guidance**

- 顺序：T1、T2 相互独立可并行推进（不同文件）；T3 依赖两者；T4 依赖 T3；T5 依赖 T4（同一 startup 函数）。每任务先建测试观察 RED，再实现 GREEN；T1 的 RED 是行为断言失败（现有实现返回形态拒绝错误），T2/T3 的 RED 是编译失败（新 API/新模块不存在），T4/T5 的 RED 是 TCP 用例失败（现状拒绝/断开）。
- `ExtendedSession` 的消息处理方法直接持有 `&mut TcpStream` 读写（与 `PgProtocol` 同型），响应逐消息批写 flush；`skipping` 态丢弃扩展消息 payload 时仍须按帧长读尽字节，否则帧错位。
- `$N` 计数与编号必须同源同遍历（模块头不变量）：`count_placeholders`（clone 计数模式）与 `assign_placeholder_indices`（分配模式）对 `$N` 都计「已见最大 N」；混用检测两模式语义一致（计数模式不拒绝的既有约定保持——`count_placeholders` 只回答「有没有占位符」，形态拒绝只属分配模式）。
- 参数解码失败、未知名、portal 状态错误的 ErrorResponse 用 `pg_messages::error_response`，SQLSTATE 按 D6 矩阵；SQL 执行错误直接透传 `SqlError`（message + sqlstate），不经 `map_error_to_sqlstate`。
- 修改过的既有文件里基线已有的 fmt 差异保持不动（`database.rs` 2 处、`cli/mod.rs` 3 处、`planner/query.rs` 7 处等），不对整个文件跑格式化；新写行按 rustfmt 风格手写，不增加所在文件的差异位置数。基线上已有的 clippy 诊断（`pipeline.rs` 1 条等）不顺手修。

**Task Definitions**

### T1: `$N` 位置式占位符进入占位符模块

- Requirement/Scenario: R5 / S4、S5 边界、S7
- Depends on: None
- Targets: `src/parser/placeholder.rs`（`Walker::handle_value`、模块头文档、`unsupported_placeholder_message` 若需拆分 `$0`/混用文案、模块内 `#[cfg(test)]` 用例）
- Current behavior: `$1` 在 `handle_value` 的非裸形态拒绝臂报 `unsupported placeholder form '$1': only bare '?' is supported`（42601 解析族）；裸 `?` 顺序编号、个数 = 出现次数。
- Required behavior: `$N`（N ≥ 1）改写为 `__param_{N-1}` 显式索引；同一 `$N` 可重复引用（各处同值）；稀疏（`$2` 无 `$1`）合法，参数个数 = 已见最大 N；`$0` 与混用裸 `?` 与 `$N` 点名拒绝（42601 文案族，点名形态）；`?N` / `:name` / `@name` 与 DDL 内占位符的拒绝面与文案不变；裸 `?` 的顺序编号与个数语义零变化；`count_placeholders` 与 `assign_placeholder_indices` 对 `$N` 同源（都取最大 N）。
- Preserve: `PARAM_PREFIX` 与标记格式不变；`placeholder_index` / `placeholder_param_name` / `is_placeholder_value` 签名与语义不变；`expr_has_placeholder` 行为不变；遍历的语句/表达式覆盖面与文本序不变（`handle_value` 是唯一分叉点）。
- Forbidden: 计划面（`ddl_dml.rs`、`expression.rs`、`binding.rs`）的占位符消费逻辑；`materialize_params` 与 `ValueParamSlot`；plan cache 判定（`pipeline.rs:372`）语义；lib `?` 通道的任何行为变化；混用拒绝之外的错误文案变化。
- First test: `src/parser/placeholder.rs` 模块内单元（沿用该文件既有测试风格；若模块暂无测试块则新建）。用例：`$1` 编号为 `__param_0` 且返回 1；`$2 $2 $3` 返回 3 且两处 `$2` 同为 `__param_1`；`$1` 与 `?` 混用 → Err；`$0` → Err；`?N`/`:name` 仍 Err 且文案不变。命令 `cargo test -j 2 --lib -- --test-threads=1`（先写后跑：现有实现下 `$N` 用例 RED——错误形态）。
- GREEN condition: 同命令通过且全量 lib 无回归（基线 506 passed / 1 ignored）。
- Verification: 见下方 Verification 表的 T1 行。
- Stop when: 改动被迫触及 Targets 之外的文件（计划面消费逻辑真的需要改——说明调查有误，停止回报）；`count_placeholders` 语义变化导致 plan cache 判定行为变化；任何既有占位符测试失败。

### T2: 预编译语句 describe 库面与扩展协议消息 builder

- Requirement/Scenario: R4、R5 / S4、S5
- Depends on: None
- Targets: `src/database.rs::PreparedStatement::describe` 与 `pub struct PreparedDescription { pub param_count: usize, pub columns: Option<Vec<ColumnMeta>> }`；`src/pipeline.rs` 新增 pub(crate) describe 助手（复用 `is_row_producing` / `get_plan_output_columns` / `plan_type_slots` / `resolve_type_slots` / `declared_column_metadata`）；`src/network/pg_messages.rs` 新增 `parse_complete` / `bind_complete` / `parameter_description(&[i32])` / `no_data` / `portal_suspended` / `close_complete` / `row_description_from_meta(&[ColumnMeta])`
- Current behavior: `PreparedStatement` 公共面只有 `execute` / `execute_in_tx`；计划级列与参数个数不可外部读取；pg_messages 只有 Simple 路径消息。
- Required behavior: `describe()` 走 `resolve_plan`（版本戳失配透明 re-plan，与 `execute` 同源），非行语句 `columns: None`，行语句 `columns` 为 plan 级列描述（列名 + 声明类型，`open_rows` 同一条链）；新 builder 产出 PG 3.0 帧字节（'1'、'2'、't'、'n'、's'、'3' 类型字节 + i32 长度 + payload；`row_description_from_meta` 的 OID 映射与 sample-value 版同表，`column_type: None` → OID 0）；既有 pg_messages 函数字节不变。
- Preserve: `PreparedStatement::execute` / `execute_in_tx` / `resolve_plan` 行为不变；`PreparedState` 结构与 `exec_gate` 语义不变（describe 不取 `exec_gate`——只读计划快照，写回仅在 re-plan 路径，与现状的 state Mutex 一致）；既有 row_description/data_row 的字节。
- Forbidden: plan cache；`open_rows` 及其拒绝面；CLI 面；`SqlOutcome`/`SqlError` 类型。
- First test: `tests/pg_messages_test.rs` 新用例（builder 字节断言：类型字节、长度字段、payload 布局）——先写，编译失败即 RED；`src/database.rs` 或 `pipeline.rs` 的 describe 单元用例（`:memory:` 库 prepare `SELECT ?`（T1 后 `$1` 同型）→ `describe()` 得 param_count=1 与列名；prepare `INSERT ...` → columns None）。命令 `cargo test -j 2 --lib -- --test-threads=1` 与 `cargo test -j 2 --test pg_messages_test -- --test-threads=1`。
- GREEN condition: 两命令通过，lib 全量无回归。
- Verification: 见 Verification 表 T2 行。
- Stop when: `get_plan_output_columns` / `resolve_type_slots` 对某计划形态不可用或返回不完整列（调查与 `open_rows` 的事实矛盾）；describe 需要 async 锁或新的同步原语才能成立；需要改动 Targets 之外的产品文件。

### T3: Extended Session 消息处理与状态机

- Requirement/Scenario: R4、R5、R6、R7、R8 / S4–S12
- Depends on: T1、T2
- Targets: 新文件 `src/network/pg_extended.rs`（`ExtendedSession`、`StatementEntry { prepared: Arc<PreparedStatement>, param_oids: Vec<i32> }`、`Portal`、`PortalState`、各消息 payload 解析与处理方法）+ `src/network/mod.rs` 登记
- Current behavior: 无（模块不存在）。
- Required behavior: `design.md` D2/D4/D6/D7——
  - Parse(name, sql, oids)：`Database::prepare(sql)`；成功存 `StatementEntry`（重复名替换，含未命名 `""`）+ ParseComplete('1')；prepare 错误 → ErrorResponse（SqlError 透传）+ skipping。
  - Bind(portal, stmt, 格式码, 参数值, 结果格式码)：未知语句 → 42000 点名；参数个数不符 → `parameter_count_mismatch`（42601）；解码按 D4（OID 表优先、未声明嗅探、-1 → NULL、失败 22P02 点名序号与目标形态、format code 1 → 0A000）；结果格式码含 1 → 0A000；格式码列表短于参数个数时余项沿用最后一个；成功存 Portal（重 Bind 同名替换）+ BindComplete('2')。
  - Describe('S'/stmt | 'P'/portal)：语句 → ParameterDescription(Parse 记录的 OID) + RowDescription(describe columns) 或 NoData；portal → RowDescription 或 NoData；未知名 → 42000 点名。
  - Execute(portal, max_rows)：`max_rows < 0` → 42000；未知 portal → 42000；`PortalState::Ready` → `PreparedStatement::execute(params)` 一次（Rows → `PortalState::Rows { pending }`，AffectedRows → CommandComplete(`INSERT {n}`) + Completed）；Rows 状态按 `max_rows`（0 = 全量）切片发 DataRow，余尽 → CommandComplete(`SELECT {n}`，n = 该 portal 总行数) + Completed，有余 → PortalSuspended('s')；Completed 再 Execute → 24000 点名。
  - Sync：清空全部 portal、skipping 复位、ReadyForQuery('I')。
  - Close('S'/'P' + name)：存在则移除；一律 CloseComplete('3')。
  - Flush：冲刷（等价 no-op）。
  - 错误路径：任一 ErrorResponse 后 skipping = true；跳过态丢弃 P/B/D/E/C/H payload（按帧长读尽字节），Sync 复位；跳过态内 'Q'（由连接循环处理，不经本模块）与 'X'（终止）不丢弃。
- Preserve: 每连接独立 `ExtendedSession`（语句/portal 连接级）；`PreparedStatement` 经 `Arc` 共享给语句表，执行经其 `exec_gate` 串行（批内消息顺序处理，无并发执行同语句路径）；引擎执行语义零变化。
- Forbidden: Simple 'Q' 路径与 JSON 协议；库面执行语义；`Response`/`Request` 词表；事务语句与 ATTACH 的拒绝面（错误文案与 SQLSTATE 原样上抛）。
- First test: `src/network/pg_extended.rs` 模块内 stream-pair 单元（`pg_protocol_test.rs` 的 `create_stream_pair` 先例——tokio duplex 对）：S4 全链（Parse `$1` + Bind 文本 "1" + Describe(S/P) + Execute + Sync 的消息序列断言）、S11 skip-until-Sync（错误后三条消息字节被丢弃、Sync 恢复）、S10 suspend（3 行表 max_rows=2 → 2 行 + 's' → 余量 + CommandComplete）。先写——模块不存在编译失败即 RED。
- GREEN condition: 单元全绿且 `--lib` 批无回归。
- Verification: 见 Verification 表 T3 行。
- Stop when: portal 缓冲式与 `PreparedStatement::execute` 组合在某场景不可行（如 AffectedRows 与 Rows 的判别缺失）；`RowDescription` 需要执行后才知道列（与 describe 事实矛盾）；需要改动库面执行语义。

### T4: PG 连接循环重构与 Server 接线

- Requirement/Scenario: R4、R9、R3 / S1、S4、S13、S17、S18
- Depends on: T3
- Targets: `src/network/connection.rs` 新增 `PgConnectionHandler { protocol: PgProtocol, handler: SqlHandler, extended: ExtendedSession }`（`handle(stream)` 循环）；`src/network/pg_protocol.rs` 暴露 Simple 路径复用点（`handle_query` 等改 pub(crate) 或抽 pub(crate) 方法——trait `parse_request` 的对外行为不变）；`src/network/server.rs::Server::run` 改构造 `PgConnectionHandler::new(db.clone(), max 语义不变)`；`src/network/mod.rs` 导出
- Current behavior: `Server` 构造 `ConnectionHandler<PgProtocol>`；Ready 态只认 'Q'/'X'，其他字节 ProtocolParse 拒绝；'X' 后循环再阻塞读（客户端断开时 stderr 出现 `Connection error from …: IO error: UnexpectedEof` 形态的行）。
- Required behavior: 连接循环读 1 字节类型分派——`Q` → 既有 Simple 路径（`PgProtocol` 读消息 + `SqlHandler::execute` + trait `write_response`），响应字节逐字节不变；扩展字母 → `ExtendedSession`；`X` → 干净 break（不再有 EOF 错误行）；其他字节 → ProtocolParse 拒绝（现状文案）；EOF → 连接断开（现状）。`ConnectionHandler<P>` 与 `JsonProtocol` 原样保留可编译。Server 的 Semaphore 排队与 `Arc<Database>` 共用不变。
- Preserve: startup 响应字节（T5 只加协商分支）；`pg_integration_test` / `pg_protocol_test` / `connection_limit_test` 全部既有断言；`map_error_to_sqlstate` 的连接错误出口。
- Forbidden: `Response`/`Request` 词表与 `to_response`；JsonProtocol；停机 drain（Iteration 001）；Simple 响应字节。
- First test: `tests/pg_extended_test.rs`（新，`#![cfg(feature = "network")]`，`Database::open(NamedTempFile)` + `Server::new(addr, Arc::new(db), n)` + `tokio::spawn(server.run())` + 固定端口 15533 段 + 200ms 就绪等待——`pg_integration_test` 先例）：`simple_query_bytes_unchanged_and_terminate_closes_cleanly`（握手 + `Q` SELECT 全响应逐字节断言 + `X` 后连接关闭且服务端无新增错误行——错误行断言经捕获 eprintln 不可行，改为断言连接关闭且后续可重连）与 `extended_query_full_chain_over_tcp`。先写观察 RED（扩展字母按现状 ProtocolParse 断开）。
- GREEN condition: 新用例 GREEN 且既有 network 测试批全绿。
- Verification: 见 Verification 表 T4 行。
- Stop when: Simple 路径复用需要改 `PgProtocol` 的响应字节才能成立；`ConnectionHandler<P>` 必须删除或改签名才能编译（说明结构判断有误）；限流排队语义变化。

### T5: 启动协商 SSL / GSSENC / CancelRequest

- Requirement/Scenario: R9 / S2、S3
- Depends on: T4
- Targets: `src/network/pg_protocol.rs` 的 startup 处理（`handle_startup` 或其分派前置分支）
- Current behavior: 长度 8 且版本码 80877103（SSLRequest）/ 80877104（GSSENCRequest）的 StartupMessage 落进 `Unsupported protocol version` 拒绝臂，连接断开；CancelRequest 80877102 同。
- Required behavior: SSLRequest 与 GSSENCRequest → 单字节 `b'N'` 写回并 flush，保持 Startup 状态继续读下一条消息；CancelRequest → 直接关闭连接（返回正常结束，不算错误）；其余非 3.0 版本维持现状拒绝（文案不变）；3.0 握手响应字节不变。
- Preserve: D11；`pg_protocol_test` 既有 startup 用例。
- Forbidden: TLS 实现任何形态；GSSENC 实现任何形态；3.0 之外版本的接受面。
- First test: `tests/pg_extended_test.rs` 的 `ssl_request_responds_n_and_continues`（发 SSLRequest → 读 1 字节 'N' → 同连接发 StartupMessage → 正常握手）、`gssenc_request_responds_n`、`cancel_request_closes_connection`（发 CancelRequest → 读到 EOF，服务继续可接受新连接）。先写观察 RED（现状直接断开，读不到 'N'）。
- GREEN condition: 三用例 GREEN，network 批无回归。
- Verification: 见 Verification 表 T5 行。
- Stop when: 'N' 回应需要改 startup 的帧读取结构以至于 3.0 路径字节变化；CancelRequest 需要保留连接才能满足某既有测试。

**Invariants**

- 简单查询 'Q' 的请求解析与响应字节逐字节不变（`pg_integration_test` / `pg_protocol_test` 是见证）；JSON 协议与 `ConnectionHandler<P>` 原样。
- 库执行语义零变化：`Database::prepare` / `PreparedStatement::execute` / `execute_with_params` 的行为只因 T1 的 `$N` 形态新增而扩展（此前拒绝的输入变为可用），既有形态行为不变。
- SQL 执行错误的 message 与 SQLSTATE 透传不变；协议帧错误维持 `NetworkError::ProtocolParse → 42000`；新增边界类仅 22P02（参数解码）与 24000（portal 状态）（D6）。
- ReadyForQuery 事务状态恒 'I'；无事务、无附加库（库入口拒绝面上抛）。
- 每连接一个任务、共用 `Arc<Database>`、Semaphore 排队限流不变；permit 在任务内获取的时序不变。
- M13（异步执行原则）、M15（命名）、M19（测试串行）不变；统一诊断是唯一性能观察出口——本 Cycle 不新增任何性能输出面。

**Acceptance**

1. S1：握手响应序列与 `Q` 响应字节与现状一致，`X` 干净断开。映射 R9、T4、`tests/pg_extended_test.rs::simple_query_bytes_unchanged_and_terminate_closes_cleanly` + 既有 `pg_integration_test`。
2. S2/S3：SSL/GSSENC → 'N' 后明文握手继续；CancelRequest → 连接关闭且服务存活。映射 R9、T5、`pg_extended_test` 三用例。
3. S4/S5：Parse(`$1`) + Bind 文本参数 + Describe(S/P) + Execute + Sync 的消息序列与列描述正确；解码矩阵（OID 声明、嗅探、NULL、`t`/`f`、`\x` Blob）、22P02 / 42601 / 0A000 拒绝面成立。映射 R4、R5、T1–T3、`pg_extended.rs` 单元 + `pg_extended_test::extended_query_full_chain_over_tcp`。
4. S6/S7：DML 绑定执行写库可读回；多语句与空查询沿用库面拒绝。映射 R4、R5、T3。
5. S8/S9：语句跨 Sync 复用与重 Parse 替换；Close 一律 CloseComplete，关闭后未知名 42000。映射 R6、T3。
6. S10：suspend 分块（3 行 / max_rows 2）、`max_rows = 0` 全量、Completed 再 Execute 24000、`max_rows < 0` 42000。映射 R7、T3。
7. S11/S12/S13：skip-until-Sync 丢弃字节且 Sync 恢复；SQL 错误 message + SQLSTATE 逐字节透传；`Q` 与扩展批交错正常。映射 R8、R9、T3、T4。
8. `$N` 占位符：编号/计数/重复引用/稀疏/`$0`/混用拒绝成立，lib `?` 通道零变化。映射 R5、T1、`placeholder.rs` 单元。
9. describe 库面：param_count 与 plan 级列描述可用，非行语句 None。映射 R4、T2、`--lib` 单元。
10. 既有回归面：lib 单元批、network 测试批全绿；所涉文件 fmt/clippy 不高于 D14 基线。

**Verification**

全部命令串行执行，带 `-- --test-threads=1`；构建一律 `-j 2`。

| 目的 | 命令 | 通过条件 |
|---|---|---|
| T1 RED | `cargo test -j 2 --lib -- --test-threads=1`（新增 `$N` 用例后） | 新用例失败（错误形态），既有用例通过 |
| T2/T3 RED | 同上（新增 describe 用例与 pg_extended 单元后） | 编译失败即 RED（新 API/新模块） |
| T4/T5 RED | `cargo test -j 2 --test pg_extended_test -- --test-threads=1` | 扩展链 / 协商用例失败（现状拒绝/断开） |
| 库单元批 | `cargo test -j 2 --lib --bins -- --test-threads=1` | 退出码 0，failed 0（基线 506 passed / 1 ignored） |
| network 批 | `cargo test -j 2 --test pg_extended_test --test pg_messages_test --test pg_protocol_test --test pg_integration_test --test connection_limit_test --test network_protocol_test -- --test-threads=1` | 退出码 0，各目标 failed 0 |
| 调用点闭合 | `cargo clippy -j 2 --offline --locked --all-targets --message-format=short` | 退出码 0（全部 tests 与 benches 类型检查通过） |
| clippy 不新增 | 上一条输出接 `grep -E '^src/(parser/placeholder|database|pipeline|network/|cli/mod)\.'` | 只出现 `pipeline.rs` 基线 1 条（matches!），其余 0 条；新增文件 0 条 |
| 格式不新增 | `rustfmt --check --edition 2021 <所涉文件逐个>` | 各文件 diff 位置数不高于 Starting point 基线（新增文件 0） |
| 残留检查 | `grep -rn 'TODO\|FIXME\|unimplemented' src/network src/parser/placeholder.rs`（新增面） | 无输出 |

**Gate 2 Readiness**

PASS（2026-11-28）。审查项全部通过，无 BLOCKED；一项 SKIPPED 已被授权接受：

- SKIPPED: 仓库级 `cargo fmt --check` 与 deny clippy。证据：Starting point 实测两条命令在基点即红（fmt：`database.rs` 2、`cli/mod.rs` 3、`key_cache.rs` 3、`file_storage.rs` 12 等；clippy：`pipeline.rs` 1 条等）。由 `design.md` D14 的可归因质量门替代（所涉文件不高于基线 + 新增文件零差异 + all-targets 类型闭合）。批准来源：autopilot goal 注入（2026-11-28，用户 goal「那就继续计划实施ms59吧」），MS58 同型门先例（2026-11-28 用户裁定「可归因质量门」）。

**Risks and Notes**

- 嗅探边界（A7）：未声明类型的数字样文本进 TEXT 列会以 Int 绑定并被写入类型门拒绝——已定义行为，测试按此断言；客户端可用 Parse 的参数 OID（text 25）规避。
- 语句/portal 表无上限（连接级 HashMap）：单连接单任务 + 限流上限的语境下可接受；不设上限。
- 固定测试端口：新文件用 15533–15539 段（既有 `pg_integration_test` 用 15433 段）；测试串行执行（M19）下无冲突。
- `PreparedStatement::describe()` 在 re-plan 路径写 `PreparedState`：与 `execute` 的并发窗口同现状（state Mutex 保护），批内消息串行处理，无新增竞争面。
- 留给 Act 的非实质选择：`PgProtocol` Simple 路径复用的具体形态（pub(crate) 方法 vs 直接调用内部函数）；`PortalState` 的字段布局；新 builder 的内部构造方式；单元测试的用例拆分粒度。
- 本 Cycle 不改 `server.rs` 的停机分支（drain 属 T6/Iteration 001）；若 T4 重构触及停机相关代码行，保持现有「break accept 循环」语义不变。

## Act Response

- Status: reported

### 实际改动

T1–T5 全部完成，`Plan Context` 的 Objective 与 Acceptance 1–10 逐项落地；Plan Review 的 F1/F2 两项当前 Cycle 修复已完成（见「Plan Review 修复轮」）。本 Response 为当前 Cycle 最新完整快照（`Plan Context` 不可改写）。

- `src/parser/placeholder.rs`（T1）：`Walker` 新增 `saw_bare` / `saw_dollar` 字段；`handle_value` 新增 `$N` 分支——`dollar_positional_number` 解析 `$<digits>`，N ≥ 1 改写 `__param_{N-1}` 显式索引、计数取已见最大 N（分配与计数两模式同源）、`$0` 与裸 `?` 混用分配模式点名拒绝（`MIXED_PLACEHOLDER_FORMS` / start-at-1 文案）；`?N` / `:name` / `@name` 与 DDL 拒绝面不变；模块头文档更新；新增模块内 `#[cfg(test)]` 单元 8 例（先写后实现，RED 已观察）。
- `src/database.rs`（T2）：新增 `pub struct PreparedDescription { param_count, columns: Option<Vec<ColumnMeta>> }` 与 `PreparedStatement::describe()`——复用 `resolve_plan`（版本戳命中复用、失配透明 re-plan），不取 `exec_gate`；新增 describe 单元 3 例。
- `src/pipeline.rs`（T2）：新增 `pub(crate) async fn describe_plan_columns`——`open_rows` 同一条 plan 级列描述链（`is_row_producing` → `get_plan_output_columns` → `plan_type_slots` → `resolve_type_slots` → `declared_column_metadata`），非行语句返回 `None`，不构造执行器。
- `src/network/pg_messages.rs`（T2）：新增 `parse_complete` / `bind_complete` / `parameter_description` / `no_data` / `portal_suspended` / `close_complete` / `row_description_from_meta`（`storage::ColumnType` → OID 映射与 sample-value 版同表，`column_type: None` → OID 0 / size 0）；既有 builder 未动；`pg_messages_test` 新增字节断言 5 例。
- `src/network/pg_extended.rs`（T3，新文件）：`ExtendedSession` 状态机——`statements: HashMap<String, StatementEntry { prepared: Arc<PreparedStatement>, param_oids }>`、`portals: HashMap<String, Portal { statement, params, state }>`、`PortalState::{Ready, Rows { pending, total }, Completed}`、`skipping`；`handle_message(stream, msg_type)`（类型字节由连接循环消费，本层读定长头 + payload）；Parse（prepare + 同名替换 + ParseComplete）、Bind（未知名 42000、`describe()` 取参数个数、`parameter_count_mismatch` 透传、格式码短于参数沿用最后一个、format code 1 与结果格式码非 0 → 0A000、D4 解码矩阵 + 嗅探序、长度 -1 → NULL、22P02 点名序号与形态）、Describe('S'/'P'，ParameterDescription OID 取 Parse 声明 + RowDescription/NoData)、Execute（`max_rows < 0` → 42000、未知 portal 42000、Ready 首执行、Rows 缓冲分块 suspend/耗尽 `SELECT <总行数>`、Completed → 24000）、Sync（清空 portal + skipping 复位 + RFQ('I')）、Close（一律 CloseComplete）、Flush（no-op）；错误路径 `send_sql_error`（`SqlError` message+SQLSTATE 透传，None 回落 58000 与 Simple 同口径）+ skip-until-Sync（跳过态按帧长读尽丢弃）；模块内 stream-pair 单元 20 例（Plan Review 修复轮后 23 例，见下节）。
- `src/network/connection.rs`（T4）：新增 `PgConnectionHandler { protocol: PgProtocol, handler: SqlHandler, extended: ExtendedSession }`——startup（`run_startup`）后按 1 字节类型分派：`Q` → 既有 Simple 路径（`handle_query` + `SqlHandler::execute` + trait `write_response`）、`X` → 干净 break（EOF 噪声消除）、P/B/D/E/S/C/H → `ExtendedSession`、其他字节 → 现状 `ProtocolParse` 文案拒绝；泛型 `ConnectionHandler<P>` 与 `JsonProtocol` 原样保留。
- `src/network/pg_protocol.rs`（T4/T5）：`handle_query` / `handle_terminate` / `read_message_type` 改 pub(crate)（Simple 复用点，trait `parse_request` 对外行为不变）；`handle_startup` 重构为按首个 i32 分派返回 `StartupOutcome::{Ready, Continue, Close}`（D11：SSLRequest 80877103 / GSSENCRequest 80877104 → 单字节 `b'N'` + flush 保持 Startup；CancelRequest 80877102 → 正常关闭；其余维持 `Unsupported protocol version` 现状文案；3.0 握手响应字节不变）+ `pub(crate) run_startup` 循环；trait Startup 臂映射回 `Ok(None)`（契约不变）。
- `src/network/server.rs`（T4）：连接任务改构造 `PgConnectionHandler::new(self.database.clone())`；Semaphore 排队与 accept/shutdown 分支未动。
- `src/network/mod.rs`（T3/T4）：登记 `pub mod pg_extended` 与 `PgConnectionHandler` / `ExtendedSession` 导出。
- `tests/pg_extended_test.rs`（T4/T5，新文件）：lib Server 真实 TCP 验收 6 例（端口 15533–15538 段）——S1 简单查询 62 字节逐字节断言（按 PG 3.0 规范独立构造）+ `X` 干净断开 + 重连、S4 扩展批全链消息序列 + S12 TCP 层 42P01 透传、S13 `Q` 与扩展批交错、S18 双连接交错 INSERT、S2 SSL/GSSENC → 'N' 后明文握手继续、S3 CancelRequest → EOF 且服务存活。
- `tests/pg_messages_test.rs`（T2）：builder 字节断言 5 例。

### Plan Review 修复轮（F1/F2）

修复边界遵守 Review 的 Follow-up Decision：只触碰 `src/network/pg_extended.rs` 及其模块内单元测试；不动 Simple 路径、`pg_protocol.rs`、库面与 Iteration Map；未加帧长/消息大小上限（F3 维持观察）；未改 design/proposal 正文。

- F1（R5/D6；`handle_bind` 参数循环）：生效格式码检查移到 NULL 捷径之前——生效 format code 为 1 的参数一律 `0A000` 点名序号拒绝（文案 `binary parameter format is not supported (parameter {n})` 保留），值是否为 NULL 不影响拒绝。先行测试 `binary_format_null_parameter_rejected_0a000`（Bind `formats=[1]` + `params=[NULL 长度 -1]`，断言 0A000 点名 parameter 1 且 Sync 恢复）：RED 已观察——现状返回 BindComplete（'2'）。
- F2（R8 错误路径；`PayloadReader`）：新增 `read_count` 助手——i16 计数为负返回 `None`；`read_oid_list` 的 OID 计数与 `read_bind_payload` 的 format_count / param_count / result_count 四个位全部改走该助手，负计数（如 0xFFFF）不再符号扩展进 `Vec::with_capacity`，走既有 `invalid Parse/Bind message payload`（42000）+ skip-until-Sync 可恢复路径。先行测试 `negative_bind_counts_rejected_42000`（三个 count 位逐个置 0xFFFF，各断言 42000 且 Sync 后 RFQ）与 `negative_parse_oid_count_rejected_42000`：RED 已观察——现状 `capacity overflow` panic。Follow-up Decision 点名的 RED 形态为 param_count = 0xFFFF；四个修复位按 TDD 铁律逐位补齐先行测试（同批补 format_count / result_count / Parse OID count），均在修复边界内。

模块内单元 20 → 23 例。

### 与计划的偏差

- T3 First test 的执行方式（非实质）：单元用例先写为仅含测试模块的文件（引用不存在的 `ExtendedSession`），编译失败即 RED，随后填充实现——与计划一致。
- 测试驱动修正（测试侧，非实现偏差）：`ExtendedSession::handle_message` 的契约是「消息类型字节已被连接循环消费」；单元测试最初直接把含类型字节的完整帧写入流，长度字段错位成 1.3 GB 分配挂死。加 `drive` 助手模拟连接循环先读 1 字节后按契约驱动，并在 `read_payload` 文档注明契约。生产路径自洽，无实现改动。
- 计划内非实质选择落地：`PortalState::Rows` 增加总行数 `total` 字段（S10 的 CommandComplete 行数口径需要）；Bind 解码结果用 `BindRequest` 结构承载（clippy `type_complexity`）。
- 实现缺陷（自检发现，已修复）：Execute 的 Rows 续传在余量耗尽时曾走独立 Complete 臂，只发 CommandComplete、丢掉本批发送前的 head 行——TDD 悬挂暴露后改为续传统一走 `send_rows`（发送 head 行 + 耗尽 CommandComplete/有余 PortalSuspended 并维护状态），补 `consumed_portal_execute_rejected_24000_and_cleared_by_sync` 用例。
- 引擎事实与计划陈述的偏差（不影响 Acceptance，留 Plan Review 判断措辞）：
  1. A7 / Risks 称「数字样文本进 TEXT 列被写入类型门拒绝」——实测引擎对 STRING 列无写入类型门（`coerce_decimal_blob_write` 仅严格管 DECIMAL/BLOB），嗅探为 Int 后与 STRING 列是严格跨类型不匹配（SELECT 0），不报错。测试改按真实行为断言（`undeclared_numeric_text_binds_as_int_not_string`），并补嗅探 Float 对 DECIMAL 列比较被拒的边界用例。
  2. A7 称可「声明 text 25 规避嗅探」，而 R5 明文「text 25 → 内容嗅探」——两处矛盾。按 R5（requirement）实现：25 / 705 / 0 同走嗅探序。
  3. 多语句拒绝的库面 `SqlError` 无 SQLSTATE（`sqlstate: None`）——计划「多语句……（42601）」的注记对多语句不准确（Empty SQL 确为 42601）。扩展路径与 Simple 路径同口径回落 58000，测试按「与库面错误逐字段相同 + 58000 回落」断言。
  4. S6 的 DELETE：DELETE WHERE 的参数化整体是既有库面拒绝（「DELETE requires primary key equality in WHERE clause」/定位键计划期物化），绑定式 DELETE 不可达——测试用字面量 PK 等值 WHERE 经扩展协议见证 DELETE 路径与 A8 标签（INSERT 1）。
- D14 质量门执行细节：`rustfmt --check` 对 `mod.rs` 会递归展开子模块计数，逐文件检查一律针对叶子文件；`is_in_startup` 访问器在 `run_startup` 落地后成为死代码，已删除（不留未用面）。
- 修复轮无计划偏差：F1/F2 按 Follow-up Decision 的用例形态、GREEN 条件与修复边界执行；上述「四个 count 位逐一先行测试」是测试覆盖面的非实质扩展，不改实现方案。

### 自检

- Gate 3 逐任务执行：T1（`handle_value` 唯一分叉点、计划面未触碰、裸 `?` 语义有测试钉死）；T2（describe 复用 resolve_plan、不取 exec_gate、既有 builder 字节不动）；T3（Simple 路径与 JSON 未触碰、引擎执行语义零变化、错误透传见证）；T4（Simple 字节逐字节断言 + 既有 network 批全绿、`ConnectionHandler<P>` 可编译原样、限流语义由 connection_limit_test 沿用）；T5（D11 全分支、非 3.0 文案不变、无 TLS/GSSENC 实现）。
- 自检修复：Execute 续传丢行缺陷（见偏差）；`read_bind_payload` 复杂类型改结构体；`&[b'Z']` → `b"Z"`；TCP 测试 3 处断言把 `read_until_ready` 尾部 'Z' 计入期望序列。
- 遗留 Minor：无未修复的 Minor 问题；「引擎事实偏差 1–4」已由 Plan Review F4 逐项定性为 Plan 侧措辞问题（实现正确），以 Review 记录为准。
- 全量 diff 自检：9 个既有文件 diff 全部落在 Task Definition Targets 内；`cli/mod.rs` 未触碰；无计划外修改、无孤儿（`is_in_startup` 删除即本次改动产生的孤儿清理）。
- 修复轮 Gate 3：diff 仅 `src/network/pg_extended.rs`（129 insertions / 8 deletions，全部落在 F1/F2 修复与模块测试）；F1 重排后 format=0 + NULL 仍走 Null 捷径、format=1 非 NULL 拒绝面不变（既有 `binary_parameter_format_rejected_0a000` 仍绿）；F2 非负计数路径字节不变；`read_i16` 仍被格式码元素读取使用，无孤儿；无新增 TODO/FIXME、无身份证明机制或判定层。

### 验证

全部命令串行执行（M19），在分支 `changes/ms59-network-service-session` 本 worktree 真实运行（改动经 rustfmt 后重跑，结论均为当次运行）：

- T1 RED：`cargo test -j 2 --lib -- --test-threads=1`——新增 `$N` 用例 5 例失败（`unsupported placeholder form '$1'` 错误形态），既有 509 例通过；实现后同命令 514 passed / 0 failed / 1 ignored（基线 506 + 新增 8）。
- T2 RED：同命令编译失败（`describe` / 新 builder 不存在）；GREEN 后 `--lib --bins` 517 passed / 0 failed / 1 ignored，`cargo test -j 2 --test pg_messages_test -- --test-threads=1` 14 passed（基线 9 + 新增 5）。
- T3 RED：编译失败（`ExtendedSession` 不存在）；GREEN 后单元 20 passed，`--lib --bins` 537 passed / 0 failed / 1 ignored。
- T4 RED：`cargo test -j 2 --test pg_extended_test -- --test-threads=1`——扩展字母按现状 `ProtocolParse` 断开，2 例失败（S1 用例的 Terminate-EOF 断言在现状挂起——现状 `X` 后服务端不关连接，正是 T4 修正的行为）；GREEN 后 3 passed。
- T5 RED：同命令 `ssl_request_responds_n_and_continues` / `gssenc_request_responds_n` 失败（现状直接断开读不到 'N'）；GREEN 后 6 passed。
- 库单元批（Verification 表，首轮）：`cargo test -j 2 --lib --bins -- --test-threads=1` → lib 537 passed / 0 failed / 1 ignored（22s），bins 0 tests，exit 0。基线 506 + 本 Cycle 新增 31（修复轮后最新总数 540，见下方修复轮验证）。
- network 批（Verification 表）：`cargo test -j 2 --test pg_extended_test --test pg_messages_test --test pg_protocol_test --test pg_integration_test --test connection_limit_test --test network_protocol_test -- --test-threads=1` → 6/14/11/6/3/5 passed，全部 0 failed，exit 0（`pg_protocol_test` / `pg_integration_test` / `connection_limit_test` 与 Starting point 基线例数一致——Simple 字节与限流不变的见证）。
- 调用点闭合：`cargo clippy -j 2 --offline --locked --all-targets --message-format=short` → 退出码 0。
- clippy 不新增：所涉文件仅 `src/pipeline.rs:301` 基线 1 条（`matches!`）；`placeholder.rs` / `database.rs` / `network/*.rs` / `cli/mod.rs` 0 条；新增文件 `pg_extended.rs` / `pg_extended_test.rs` 0 条（修复 `type_complexity` ×1、byte-str ×3、unused fn ×1 后达标）。
- 格式不新增：`rustfmt --check --edition 2021` 逐叶子文件——`placeholder.rs` 0（基线 0）、`database.rs` 2（基线 2）、`pipeline.rs` 0、`network/*.rs` 全部 0、新增文件 0。
- 残留检查：`grep -rn 'TODO\|FIXME\|unimplemented' src/network src/parser/placeholder.rs` → 无输出。
- 变更前基线沿用：Starting point 记录的当日真实运行（lib+bins 506/0/1、cli_test 162 passed 供 Iteration 001、clippy 基线）覆盖未变化的范围直接沿用；本 Cycle 触碰的文件与新增面均以上列当次运行覆盖。

修复轮验证（2026-11-28 当次真实运行，串行；首轮的 T1–T5 RED/GREEN 序列与质量门记录仍为实施轮证据，修复后受影响回归集重跑如下）：

- RED（修复前，`cargo test -j 2 --lib -- --test-threads=1 network::pg_extended::tests`）：`binary_format_null_parameter_rejected_0a000` 断言失败（响应 '2' BindComplete ≠ 期望 'E'，left 50 / right 69）；`negative_bind_counts_rejected_42000` 与 `negative_parse_oid_count_rejected_42000` 均 `capacity overflow` panic；既有 20 例通过——与 Plan Review 对 F1/F2 现状行为的预测一致。
- GREEN（修复后同命令）：23 passed / 0 failed（0.13s）。
- 库单元批：`cargo test -j 2 --lib --bins -- --test-threads=1` → lib 540 passed / 0 failed / 1 ignored（22.43s），bins 0 tests，exit 0（基线 506 + 首轮 31 + 修复轮 3）。
- network 批：`cargo test -j 2 --test pg_extended_test --test pg_messages_test --test pg_protocol_test --test pg_integration_test --test connection_limit_test --test network_protocol_test -- --test-threads=1` → 6/14/11/6/3/5 passed，全部 0 failed，exit 0（例数与首轮、Starting point 基线一致——Simple 路径未触碰）。
- clippy：`cargo clippy -j 2 --offline --locked --all-targets --message-format=short` → 退出码 0；所涉文件 grep 仅 `src/pipeline.rs:301` 基线 1 条（matches!），`pg_extended.rs` 0 条。
- 格式：`rustfmt --check --edition 2021 src/network/pg_extended.rs` → 0 差异。
- 残留检查：`grep -rn 'TODO\|FIXME\|unimplemented' src/network src/parser/placeholder.rs` → 无输出。

### Experience Candidates

None

## Plan Review

- Review Result: pending

**Findings**

Review 对象：完整 diff `77e00a7..6f22ff4`（12 文件全部独立阅读，含新增 `pg_extended.rs` 与两测试文件）。Act Response 报告的 1 项自检修复与 4 项偏差逐项核实；独立检查另发现 2 项 Act 未报告的缺陷（F1、F2）。

- F1（Act 偏离，阻塞 Acceptance 3）：二进制格式 NULL 参数未被拒绝。`src/network/pg_extended.rs` `handle_bind` 参数循环（:252–291）中 `let Some(bytes) = raw else { params.push(Value::Null); continue; }`（:259）位于 `if format != 0`（:263）之前——生效格式码为 1 且长度 -1 的参数被接受为 NULL 并返回 BindComplete。R5「二进制格式参数（format code 1）点名拒绝（0A000）」、D6 矩阵「二进制格式参数/结果 → 0A000」与 T3 Task Definition「format code 1 → 0A000」均为无条件拒绝，无 NULL 例外；libpq 系驱动以二进制格式绑定 NULL 时正是 format=1 + length=-1 形态。
- F2（Act 偏离，不阻塞既有 Acceptance 项，列入当前 Cycle 修复）：Bind/Parse payload 负数 count 触发 capacity overflow panic。`read_bind_payload`（:630，format_count :634 / param_count :639 / result_count :653）与 `PayloadReader::read_oid_list`（:619）的 count 均为 `read_i16()? as usize`——负 i16（如 0xFFFF）符号扩展成约 1.8e19，紧接的 `Vec::with_capacity` 触发 `capacity overflow` panic：单元路径测试直接失败，生产路径经 tokio 任务边界捕获后连接被丢弃（stderr panic 行），而非 Act 自己建立的「invalid payload → 42000 + skip-until-Sync 可恢复」路径。R8 把连接级不可恢复错误穷举为「EOF、未知帧」——帧完整、payload 畸形的消息应走可恢复 ErrorResponse。畸形 payload 不在任何编号场景内，故不单独阻塞 Acceptance；与 F1 同文件同循环，并入修复批。
- F3（非阻塞 Minor，观察项，不修复）：`read_payload`（:123）按声明长度分配 payload——声明约 4 GiB 长度会一次性分配等量内存。与既有 Simple 路径按声明长度读取同型（本变更未引入新模式），与 Risks and Notes 已接受的「语句/portal 表无上限」同一无上限风险类；单连接单任务 + 限流语境下接受，不加帧长上限。
- F4（非阻塞；Act Response 4 项偏差逐项定性——全部核实为 Plan 侧措辞问题，实现正确）：
  1. 「数字样文本进 TEXT 列报类型门错误」（A7 / Risks / design 风险条）＝Plan 错误。实证：`coerce_decimal_blob_write`（`src/executor/value.rs:192`）只对 DECIMAL/BLOB 列设写入门（`_ => Ok(value.clone())` 其余放行）；STRING 列嗅探 Int 后是严格跨类型比较不匹配——0 行、不报错。测试 `undeclared_numeric_text_binds_as_int_not_string` 按真实行为钉死。design/proposal 正文本 Review 不改写，修正以此处与 Act Response 的记录为准。
  2. 「声明 text 25 规避嗅探」（A7）与 R5「text 25 / 705 / 0 → 内容嗅探」矛盾＝Plan 错误。按 R5 实现（`decode_parameter` 的 `_` 臂覆盖 25/705/0）正确，requirement 优先。
  3. 「多语句（42601）」注记不准确＝Plan 措辞错误。实证：`multi_statement_rejected`（`src/pipeline.rs:826`）`sqlstate: None` → 扩展路径回落 58000，与 Simple 路径同口径；Empty SQL 确为 42601。测试以「与库面 SqlError 逐字段相同 + 回落」断言。
  4. S6 的 DELETE 参数化不可达＝Plan 遗漏 + 现状。实证：「DELETE requires primary key equality in WHERE clause」为既有库面计划期拒绝（`src/parser/planner/ddl_dml.rs:2375`）。扩展路径如实透传该拒绝；Acceptance 4「DML 绑定执行写库可读回」由 INSERT/UPDATE 绑定参数 + DELETE 字面量 PK WHERE 见证（`dml_bind_execution_persists_and_reads_back`）。
- F5（核实通过）：Act 自检修复「Execute Rows 续传丢 head 行」正确落地——余量切片统一经 `send_rows`（:501）先发 head 行再收尾 Completed/PortalSuspended，`consumed_portal_execute_rejected_24000_and_cleared_by_sync` 覆盖；`is_in_startup` 死代码确已删除（grep 0 命中）；`grep -rn 'TODO\|FIXME\|unimplemented' src/network src/parser/placeholder.rs` 0 输出（本 Review 独立重跑）。
- F6（不变量独立核对，全部成立）：Simple 'Q' 路径字节不变——`handle_query`/`write_response` 主体零改动（diff 只改可见性与文档注释），`read_message_type` 与旧 trait 的 1 字节读取同型，新分派 fallback 文案 `"Unexpected message type '{}' in Ready state"` 与旧 Ready 臂逐字相同；`pg_protocol_test` 11、`pg_integration_test` 6、`connection_limit_test` 3、`network_protocol_test` 5 与 Starting point 例数一致（Act 当次运行，沿用）。`$N` 拒绝面——`$0`/混用（两种出现顺序）/`?N`/`:name` 拒绝与文案有单元钉死，DDL 拒绝臂未动，裸 `?` 语义零变化；`count_placeholders` 对 `$N` 取最大 N 与分配模式同源，plan cache 判定（`count == 0`）无可观察变化（`$N` 语句新旧计数均非 0，且旧实现下该类语句 prepare 必败）。SQLSTATE 矩阵——新增面仅 22P02/24000 两类 + 既有 0A000/42000/42601 词汇，SQL 错误 `SqlError` 透传 + None → 58000，`map_error_to_sqlstate` 未动。portal 生命周期——Sync 清空全部、Completed → 24000、未知 → 42000、`max_rows < 0` → 42000、`max_rows = 0` 全量、suspend 续传均有单元；RFQ 恒 'I'。skip-until-Sync——跳过态按帧长读尽丢弃 P/B/D/E/C/H、Sync 复位、'Q'/'X' 由连接循环处理，与 R8 一致。启动协商——SSL/GSSENC → 'N' + flush 保持 Startup（`run_startup` 循环）、CancelRequest 干净关闭、非 3.0 维持现状文案、3.0 握手字节不变、trait Startup 臂映射回 `Ok(None)` 契约不变；`server.rs` 只换 handler 构造，Semaphore/permit 时序未动。范围闭合——9 个既有文件 diff 全部落在 Task Definition Targets 内；`cli/mod.rs`、`protocol.rs`（JSON）、计划面消费逻辑、`open_rows`、plan cache、`SqlOutcome`/`Response` 词表未触碰。

**Acceptance Gaps**

- Acceptance 3（S4/S5 的 0A000 拒绝面）未完整满足：见 F1——生效 format code 1 且值为 NULL（长度 -1）的参数被接受（BindComplete），R5/D6/T3 的无条件拒绝条款要求 0A000 点名拒绝。
- 其余 Acceptance 1–2、4–10 逐项核对满足（证据见 F5/F6 与 Act Response 验证记录）。

**Evidence**

- 独立检查：diff `77e00a7..6f22ff4` 全读；定向只读核查——`multi_statement_rejected` 的 `sqlstate: None`（`src/pipeline.rs:826`）、DELETE 参数化既有拒绝（`src/parser/planner/ddl_dml.rs:2375`）、`coerce_decimal_blob_write` 仅 DECIMAL/BLOB 设门（`src/executor/value.rs:192`）、Simple 分派 fallback 文案与旧 Ready 臂逐字相同（`src/network/pg_protocol.rs`）、`from_hex_text` 与 Bind 侧 `\x` 剥前缀配合正确（`src/executor/value.rs:124`）、`is_in_startup` 0 命中、TODO/FIXME grep 0 输出（本 Review 独立重跑）。
- 沿用 Act Response 的验证（2026-11-28 当次真实运行于本分支同一代码状态 `6f22ff4`，工作树干净，覆盖未变化）：lib+bins 537/0/1；network 批 pg_extended 6 / pg_messages 14 / pg_protocol 11 / pg_integration 6 / connection_limit 3 / network_protocol 5 全 0 failed；clippy all-targets exit 0；fmt 不高于 D14 基线；T1–T5 的 RED/GREEN 序列。新测试例数与实现核对一致（lib 新增 8 + 3 + 20 = 31，506 基线 + 31 = 537）。
- 本 Review 未重跑测试套件：无结论与代码矛盾、被覆盖代码在结论产生后未变化（只读 git 核对）；F1/F2 两项修复的 RED 由 Act 恢复时当次运行观察。

**Follow-up Decision**

有限修复仍受当前 Cycle 执行依据约束（T3 Task Definition 的 Bind 解码与 0A000 条款、R8 错误路径语义、D6 矩阵），不需要新的 Current-State Evidence、repair item 或 Gate 2——保持 `Review Result: pending`，要求 Act 恢复当前 Cycle 修复以下两项（不创建后继 Cycle，Iteration Plan 不变）：

1. F1（R5/D6）：`src/network/pg_extended.rs` `handle_bind` 参数循环把生效格式码检查移到 NULL 捷径之前——生效 format code 为 1 的参数一律 `0A000` 点名序号拒绝（现文案 `binary parameter format is not supported (parameter {n})` 保留），值是否为 NULL 不影响拒绝。先行测试（RED）：新增 Bind `formats=[1]` + `params=[NULL（长度 -1）]` 用例，断言 ErrorResponse 0A000——现状返回 BindComplete（'2'），RED 可观察；GREEN 后入 `pg_extended.rs` 模块单元。
2. F2（R8 错误路径）：`read_bind_payload` 的 format_count / param_count / result_count 与 `read_oid_list` 的 count——i16 计数为负时返回 `None`，走既有 `invalid Bind message payload` / `invalid Parse message payload`（42000）路径。先行测试（RED）：Bind 帧 payload 的 param_count 写 0xFFFF（其余合法），断言 42000 且 Sync 后连接可继续——现状 capacity overflow panic，RED 可观察。

修复边界（不得扩大）：只触碰 `src/network/pg_extended.rs` 及其模块内测试；不动 Simple 路径、`pg_protocol.rs`、库面与 Iteration Map；不加帧长/消息大小上限（F3 维持观察）；不改 design/proposal 正文。修复后按 Verification 表重跑受影响回归集（`--lib --bins` 批 + network 批，质量门按 D14 只对触碰文件），覆盖 Act Response 为当前 Cycle 最新完整快照改 `reported`，Plan 重新 Review 后再定最终结论。

**Next Cycle**

None

**Next Iteration**

None
