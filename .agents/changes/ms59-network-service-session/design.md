# 设计：网络服务会话（serve 入口与 PG Extended Query）

## 背景

网络层现状（调查事实，基点 `8dd3bb0`）：

- `Server`（`src/network/server.rs`）：`TcpListener::bind(addr)` → 每连接 `tokio::spawn`，任务内 `Semaphore::acquire_owned` 限流（连接排队不拒绝），`shutdown_token()`（`CancellationToken`）取消后 accept 循环 break。活动连接任务**不被等待**——停机后任务在后台继续跑完。`ConnectionHandler<P: Protocol>` 驱动 parse → execute → write 循环。
- `PgProtocol`（`pg_protocol.rs`）：Startup（严格 3.0 版本检查）→ Ready，只接受 `Q`（Simple Query）与 `X`（Terminate，返回 `Ok(None)` 后循环再阻塞读，客户端断开时以 EOF 错误收场）。响应经 `write_buf` 批写。`Protocol` trait 的 `Request`/`Response` 词表由 Simple/JSON 共用；`SqlHandler::execute` 调 `Database::execute_sql`（单语句）。
- `to_response`（`protocol.rs`）把 `SqlOutcome` 转协议响应；行值经 `value_to_json` 再由 `PgProtocol::json_to_value` 转回 `Value`——**Bool 在此往返中丢失为 NULL**（`json_to_value` 的 `_ => Value::Null` 回退臂），Simple 路径既有缺陷（已登记 `.agents/issues/ISS45-simple-query-bool-json-roundtrip-null.md`，2026-11-28 经用户指令并入本 change 为增补 Iteration 001 修复，见 D16）。
- 库面参数绑定与预编译（MS31）：`pipeline::execute_with_params`（`?` 占位符编号 → 个数校验 → 计划 → `materialize_params` 注入）；`Database::prepare` / `PreparedStatement`（自持计划 + schema 版本戳透明 re-plan + 同语句 `exec_gate` 串行）；行游标 `RowCursor::next_batch(max)` 公共。计划级列描述助手已存在：`is_row_producing`、`PlanBuilder::get_plan_output_columns`、`plan_type_slots` + `resolve_type_slots` + `declared_column_metadata`（pipeline.rs 内 crate 私有）。
- 库入口拒绝面：BEGIN/COMMIT/ROLLBACK 与 ATTACH 在 `build_plan` 计划期点名拒绝（仅 CLI 会话消费）——网络路径天然无事务、无附加库。
- CLI 分派（`src/cli/mod.rs`）：`execute_command` 顶部集中校验（空钥、busy-timeout、WAL/查询内存 env、`:memory:` 与 `--readonly` 子命令拒绝、口令解析）→ `Command` 分派臂。`resolve_main_db_path` / `open_with_env` / `finish` 是主命令两入口共用的开库与收尾单点；`session::os_signal` 提供一对 SIGINT/SIGTERM 信号源。
- 绑定值解析助手齐全且 crate 内可用：`datetime::parse_date` / `parse_timestamp`、`from_decimal_text`、`from_hex_text`（Blob）。

MS59 要求在这一层加两个东西：一个 CLI 常驻入口，一条 Extended Query 协议路径。两者共用既有 Server/库面，不触碰 Simple 与 JSON 的现有字节。

## 目标与非目标

目标：`R1`–`R10`（`proposal.md`）。非目标见 `proposal.md`「明确不做」。

## 决定

### D1 连接结构：新增 `PgConnectionHandler`，`ConnectionHandler<P>` 保留

`src/network/connection.rs` 新增具体类型 `PgConnectionHandler`（`PgProtocol` + `SqlHandler` + `ExtendedSession`），`Server` 改用它构造连接任务。既有泛型 `ConnectionHandler<P: Protocol>` 与 `JsonProtocol`、`Request`/`Response` 词表原样保留（JSON 协议行为不变的非目标）。

被替代方案：把扩展消息塞进 `Request`/`Response` 词表——词表是 JSON 序列化公共面，扩展批的 skip-until-Sync 与语句/portal 状态无法用一问一答词表表达，且会污染 JsonProtocol。

理由：Extended Query 需要在连接循环内按消息类型直接驱动库面（prepare/bind/execute）并维护批状态，trait 的一问一答边界装不下；PgProtocol 的 Simple 字节路径与 `pg_protocol_test`（11 个用例直接调 `PgProtocol::new()` + trait）保持不动是最小改动面。

### D2 Extended 会话状态机：新文件 `src/network/pg_extended.rs`

```text
ExtendedSession {
    database: Arc<Database>,
    statements: HashMap<String, StatementEntry>,   // StatementEntry { prepared: Arc<PreparedStatement>, param_oids: Vec<i32> }
    portals: HashMap<String, Portal>,              // Portal { statement 名, params: Vec<Value>, state: PortalState }
    skipping: bool,                                // 错误后 skip-until-Sync
}
enum PortalState { Ready, Rows { pending: Vec<Vec<Value>> }, Completed }
```

- 消息处理方法直接持有 `&mut TcpStream`（与 PgProtocol 写法同型），逐消息读定长头 + payload、执行、批写响应。
- Parse：`Database::prepare(sql)`（占位符形态拒绝面沿用裸 `?` 通道；PG `$1` 形态在解析器按既有拒绝面点名）→ 存 `StatementEntry` + Parse 记录的参数 OID 原样存储 → ParseComplete。
- Bind：按名取语句（未知名 → 42000）、解码参数（D4）、个数校验（`parameter_count_mismatch` 42601，沿用库面文案）→ `Portal` → BindComplete。格式码列表短于参数个数时余项沿用最后一个格式码（PG 规则）。
- Describe(S)/Describe(P)：`PreparedStatement::describe()`（D5）→ ParameterDescription（Parse 记录的 OID）+ RowDescription（D12 的新 builder）或 NoData。
- Execute：`max_rows` 校验；`PortalState::Ready` 时 `PreparedStatement::execute(params)` 一次（查询物化 `SqlOutcome::Rows`，DML 得 `AffectedRows`）；`Rows` 余量按 `max_rows` 切片发送，余量 > 0 → PortalSuspended，耗尽或 DML → CommandComplete（A8 标签映射）+ Completed。
- Sync：清空全部 portal、`skipping` 复位、ReadyForQuery('I')。
- Close(S/P)：存在则移除；一律 CloseComplete（PG 语义）。
- Flush：冲刷（响应本来就逐消息批写，等价 no-op）。
- 错误路径（D6 矩阵 + skip 语义）：发 ErrorResponse 后 `skipping = true`；跳过态丢弃 P/B/D/E/C/H 的 payload 字节，Sync 复位。

被替代方案：portal 用 `RowCursor::next_batch` 流式——需要新增 `PreparedStatement::open_rows` 库面（计划克隆 + 快照 + executor 构造），缓冲式以既有 `execute` 得到同一可观察语义（suspend 分块），单语句内存由查询内存预算限定。选缓冲式。

### D3 `$N` 位置式占位符：占位符模块新增显式索引形态

PG 协议的参数引用语法是 `$N`（sqlparser 已解析为 `Value::Placeholder("$1")`），而 `placeholder.rs` 的 walker 目前对非裸形态点名拒绝（`only bare '?' is supported`）。Extended Query 的参数绑定要求 `$N` 可用——没有它，参数面只是 lib `?` 通道的换壳，任何真实驱动都无法绑定（`proposal.md` A7b）。

实现：`Walker::handle_value` 新增分支——文本匹配 `$<digits>`（N ≥ 1）时改写为 `__param_{N-1}`（显式索引），计数取已见最大 N；同一语句混用裸 `?` 与 `$N` → 计划期点名拒绝（42601 文案族）；`?N` / `:name` / `@name` 与 DDL 内占位符的拒绝面不变；重复引用同一 `$N`（两个标记同为 `__param_i`）由既有 `materialize_params` 按索引注入同一参数值。lib `?` 通道（顺序编号、个数 = 占位符总数）行为零变化。

被替代方案：网络层文本改写 `$N` → `?`（需自研 SQL 分词绕开字符串/注释，且重复占位符遍历）；只支持 `?`（违背 milestone Outcome）。调查事实：现有测试没有锚定 `$N` 拒绝文案的断言，改动面集中在 placeholder 模块与新增单元测试。

### D4 参数文本解码规则（`proposal.md` A7 + R5 的 OID 表）

解码优先级：Parse 声明的参数 OID（整数 21/23/20、浮点 700/701、bool 16、date 1082、timestamp 1114、numeric 1700、bytea 17、text 25）→ 未声明/unknown 走嗅探序 Int → Float → Bool → Date → Timestamp → String。长度 -1 → `Value::Null`。解析失败 → 22P02 点名义参数序号与目标形态。解析助手用 crate 内既有 `parse_date`/`parse_timestamp`/`from_decimal_text`/`from_hex_text`，不新增引擎解析面。

被替代方案：按执行槽位推断目标类型——需要暴露计划槽位类型面并改动参数物化语义，超范围；一律按 String 绑定——类型列参数普遍失败。

### D5 `PreparedStatement::describe()` 库面扩展

`src/database.rs` 新增：

```text
pub struct PreparedDescription { pub param_count: usize, pub columns: Option<Vec<ColumnMeta>> }
impl PreparedStatement { pub async fn describe(&self) -> Result<PreparedDescription, SqlError> }
```

实现：`resolve_plan()`（版本戳命中复用自持计划，失配透明 re-plan——与 `execute` 同源）→ `is_row_producing(&plan)` 为假 → `columns: None`；为真 → `get_plan_output_columns` + `plan_type_slots` + `resolve_type_slots` + `declared_column_metadata`（与 `open_rows` 同一条 plan 级列描述链，不构造执行器）。`param_count` 来自 `resolve_plan`。

被替代方案：构造执行器取列——`open_rows` 证明 plan 级判定存在且更轻。`describe()` 是 MS31 预编译面的自然延伸（prepare/execute 已公共）。

### D6 错误 SQLSTATE 边界矩阵（`proposal.md` A9）

| 错误 | SQLSTATE | 来源 |
|---|---|---|
| SQL 执行/计划错误 | `SqlError.sqlstate` 原样（42P01、42601、0A000 等） | 现有分类零变化 |
| 参数个数不符 | 42601 | 沿用 `parameter_count_mismatch` |
| 参数文本解码失败 | 22P02 | 新边界类：PG 标准的数据值类 |
| portal 已消费 | 24000 | 新边界类：PG 标准的游标状态类 |
| 未知语句/portal 名、`max_rows < 0`、帧违规 | 42000 | 沿用现有 `NetworkError::ProtocolParse → 42000` 映射词汇 |
| 二进制格式参数/结果 | 0A000 | 沿用现有能力拒绝词汇（`UnsupportedStatement` 先例） |

被替代方案与理由见 `proposal.md` A9。

### D7 事务语义：无事务、每语句 auto-commit、RFQ 恒 'I'

网络路径维持库入口现状：BEGIN/COMMIT/ROLLBACK 计划期拒绝（文案不变），Execute auto-commit，ReadyForQuery 事务状态恒 'I'，portal 生存域 Bind..Sync（与隐式事务边界一致）。Simple 'Q' 现状同为每语句 auto-commit，两条路径语义一致。

被替代方案：Sync 提交的批次级隐式事务（`Database::begin`/`commit` 包批）——需要新库面事务通道且改变语句取消域，超出 MS59 scope；批次原子性留待 milestone Stable result 声明的后续服务形态落点。

### D8 serve 子命令面

`Command::Serve { db, --listen <SOCKET ADDR 字符串>, --max-connections <usize> }`：

- 全局 flag `--key` / `--password-file` / `--busy-timeout` 经既有 global 参数自动继承；口令解析落入既有 `_ =>` 分支。
- `:memory:` 守卫：`Serve` 加进 `lifecycle_db_target`（既有拒绝面，exit 2）。
- `--readonly`：既有「`--readonly` 只属主命令」守卫覆盖 serve（exit 2）。
- `--listen` 解析：`SocketAddr::from_str`，失败 exit 2 点名；缺省 `127.0.0.1:5432`（A1）。`--max-connections` 0 → exit 2（A2）。
- cfg 守卫与 crypto `dispatch_key` 先例同型：`network` feature 缺失时分派臂返回「network is not available in this build」。
- 复用 `resolve_main_db_path`（裸名/路径、存在性检查）→ `open_with_env`（env 通道单点应用、打开阶段信号 aborted future）→ 新 `src/cli/serve.rs` 的 `run_serve` → `finish`（`AttachSession::default()`，无附加库）映射退出码。

### D9 Server 优雅停机：JoinSet 收集连接任务

`Server::run` 的连接任务改经 `tokio::task::JoinSet` 收集。shutdown token 取消后：break accept 循环 → `abort_all()` + 逐个 join → 返回。abort 丢弃语句 future 即引擎唯一取消事件（提交前取消不提交；提交完成未送达视为已提交——引擎取消合同的可观察结果，S16 验收）。每连接任务先拿 Semaphore permit 再跑（现状排队语义不变，`connection_limit_test` 沿用）。

被替代方案：停机后等待客户端自愿断开（idle 客户端无限挂起，不可验收）；保留 detached spawn + 停机不等任务（close() 与在途语句竞争，checkpoint 可能漏掉已提交但未落盘的页）。

### D10 serve 信号接线

`src/cli/serve.rs`：`session::os_signal` 一对信号源贯穿打开与运行两阶段（`execute_session_command` 先例）。

- 打开阶段：`open_with_env(..., aborted = select! { sigterm → Signaled(15), sigint → Signaled(2) })`——退出码 143/130（现状两阶段语义）。
- 运行阶段：`tokio::select! { server.run() ⇒ …, signal ⇒ token.cancel() }`；run 返回（含 drain）后 `close()`（checkpoint）→ exit 0；close 失败原本成功 → exit 1（`finish` 语义）。bind 失败 → exit 1 点名地址（`NetworkError::Io` 的 bind 错误文案）。
- 二次信号不特判：既有纪律 kill -9 兜底。

### D11 启动协商：SSL/GSSENC → 'N'，CancelRequest → 关闭

Startup 处理入口按 payload 首个 i32 分支：`80877103`（SSLRequest）与 `80877104`（GSSENCRequest）回应单字节 `b'N'` 并保持 Startup 状态继续读下一条；`80877102`（CancelRequest）直接关闭连接；其余维持「非 3.0 拒绝」。libpq/驱动默认 sslmode=prefer 先发 SSLRequest，回 'N' 是明文回退的标准信号——这是「客户端连得上」outcome 的必要条件，对 Simple/JSON 字节零影响。

### D12 行描述与命令完成标签

- 新 `pg_messages` builder：`parse_complete()`、`bind_complete()`、`parameter_description(oids)`、`no_data()`、`portal_suspended()`、`close_complete()`、`row_description_from_meta(&[ColumnMeta])`（`ColumnType` → OID 映射与现有 sample-value 版同表：Int 23、String 25、Float 701、Bool 16、Date 1082、Timestamp 1114、Decimal 1700、Blob 17、未知 0）。既有 `row_description(&[(name, Value)])` 与 data_row 等保留不动（Simple 路径字节不变）。
- CommandComplete 标签沿用 `to_response` 映射（A8）。
- Extended 路径行值用 `SqlOutcome::Rows` 的原生 `Value` 直出（`data_row(&[Value])`），**不经 `value_to_json`/`json_to_value` 往返**——Bool/Decimal 保真，且与 Simple 路径的既有缺陷隔离（不借机改 Simple 行为）。

### D13 连接循环的消息分派与 Terminate

`PgConnectionHandler::handle`：startup（含 D11 分支）→ 循环读 1 字节消息类型：

- `Q` → 既有 Simple 路径原函数（`PgProtocol` 的 query 读取 + `SqlHandler::execute` + trait 的 `write_response`）——响应字节逐字节不变。
- `P/B/D/E/S/C/H` → `ExtendedSession`。
- `X` → 干净 break（现行为的「Terminate 后再阻塞读到 EOF 报错」噪声消除；trait 的 `parse_request` 对 'X' 的 `Ok(None)` 语义保留，`pg_protocol_test` 兼容）。
- 其他字节 → `NetworkError::ProtocolParse`（现状拒绝面）。

### D14 质量门（沿用 MS58 可归因形态）

基点实测（2026-11-28，`8dd3bb0`）：仓库级 `cargo fmt --check` 红（`cli/mod.rs` 3 处、`database.rs` 2 处、`key_cache.rs` 3 处、`file_storage.rs` 12 处等），`cargo clippy --all-targets` 非 deny（`pipeline.rs` 1 条 matches! 形态等）。本变更采用可归因质量门：

- 所涉既有文件（`database.rs`、`pipeline.rs`、`cli/mod.rs`、`network/*.rs`）的 fmt diff 位置数与 clippy 条数不高于上列基线；
- 新增文件（`pg_extended.rs`、`serve.rs`、新测试文件）fmt 0 diff、clippy 0 条;
- `cargo clippy -j 2 --offline --locked --all-targets --message-format=short` 退出码 0，作为全部调用点闭合与 tests/benches 类型检查证据。

### D15 验证分级

默认档 = 受影响回归集，两个真实 TCP 层（A10）：

- lib Server 层：`tests/pg_extended_test.rs`（新，协议行为，固定端口 15533 段）+ 既有 `pg_protocol_test` / `pg_integration_test` / `pg_messages_test` / `connection_limit_test` / `network_protocol_test` 批。
- 二进制层：`tests/serve_test.rs`（新，spawn `rtsql serve` 二进制，真实 TCP + 信号，端口 15633 段）+ `cli_test`（分派面回归，基线 162 passed / 2 ignored / 131.76s）。
- 单元：`--lib --bins` 批（基线 506 passed / 1 ignored / 22.06s）。

不跑全量套件：不改页格式、伴生文件格式、锁与生命周期原语、公共执行面；新增面独立；clippy all-targets 类型闭合。理由与 MS58 同型。

### D16 ISS45 修复：`json_to_value` 补 Bool 识别臂（Iteration 001 增补，2026-11-28）

Simple Query 路径的行值装配是两跳转换：`to_response`（`src/network/protocol.rs:70`）逐值 `value_to_json`（`src/result.rs:82`，Bool → JSON `true`，本跳正确）→ `PgProtocol::write_response`（`src/network/pg_protocol.rs:294`）经 `json_to_value`（`src/network/pg_protocol.rs:232`）转回 `Value` 再渲染。第二跳的 `_ => Value::Null` 回退臂（:244）把 JSON boolean 丢成 NULL——ISS45（`.agents/issues/ISS45-simple-query-bool-json-roundtrip-null.md`，登记于主仓库 master）的缺陷。可观察现状：BOOL 列经 'Q' 一律 DataRow NULL（长度 -1）、RowDescription 样本值 OID 0 / size 0。

修复：`json_to_value` 新增识别臂 `serde_json::Value::Bool(b) => Value::Bool(b)`，回退臂注释同步收窄（去掉 bool 字样）。下游渲染全部复用既有实现，零新增渲染逻辑：`pg_messages::data_row` 的 Bool 臂 → 文本 `t`/`f`、`row_description` 的 sample-value Bool 臂 → OID 16 / size 1（Extended 路径已在用同表）。

被替代方案：

- Simple 路径原生 `Value` 直出（`Response::QueryResult` 载荷改 `Vec<Vec<Value>>`）——`Response` 是与 `JsonProtocol` 共用的序列化公共面，载荷类型更换会改变 JSON 帧字节（引擎 `Value` 的 serde 表示 ≠ `value_to_json` 的渲染形态），直接违背「JSON 帧逐字节不变」Non-goal；且 D12 已让 Extended 路径与该往返隔离，缺陷只剩 Simple 一跳，无需重构载荷类型。
- 在 `value_to_json` 侧把 Bool 渲染为 `"t"`/`"f"` 字符串——JSON CLI 通道的 Bool 值会变成字符串，破坏 JSON 客户端语义（`tests/sql_differential_test.rs` 的 `JsonVal::Bool` 归一化即锚定 JSON 通道 Bool 语义）。

行为变化边界（R11/S20）：仅 Simple PG 响应中 JSON boolean 值的渲染——DataRow NULL → `t`/`f`、RowDescription 样本 OID 0 → 16（当首行样本为 Bool）；NULL 值仍为 NULL；非 Bool 值的 Simple 响应字节逐字节不变。守护面核查结论（2026-11-28 逐文件实读）：S1 的 62 字节见证例查询 `SELECT 1`（Int），`pg_protocol_test` 行映射用例用 Number（`json!(1..4)`），`pg_integration_test` 全部为错误分类与 startup，`pg_messages_test` 为 builder 字节——现有 network 测试批没有任何 Bool Simple 字节断言，无守护用例需改写，S1 见证例在修复后继续逐字节成立。同一函数的相邻缺陷（Number 臂把非整型 Float 截断为 Int，如 Float 1.5 → "1"）不在 ISS45 登记范围，本修复不触碰——按范围外实质缺陷作为 Issue 候选报告，不并入本 Iteration。

## 风险

- 未声明类型参数的嗅探边界（A7）：数字样文本进 TEXT 列报类型门错误——已定义、可测试，文档不承诺 PG 全类型推断。
- 语句/portal 表无上限（连接级 HashMap）：恶意客户端可膨胀内存。单连接单任务、限流上限存在的语境下可接受；不设上限（PG 同样不设语句数上限）。
- 固定测试端口与既有测试段（15433）冲突：新文件用 15533/15633 段，测试串行执行（M19）。
- `PreparedStatement` 跨连接共享不存在——每连接各自 prepare，`exec_gate` 只在同连接复Execute 时生效，协议消息批内串行处理，无并发执行同语句的路径。

## 回滚

单分支 change，按 Iteration 分批提交；回滚 = 分支不合并。协议新增面（`pg_extended.rs`、`describe()`、serve 子命令）与既有路径的耦合点只有 `Server` 的 handler 构造与 CLI 分派臂，回滚面小。
