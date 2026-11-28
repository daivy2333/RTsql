# 网络服务会话：需求、场景与不做的事

- 状态：Gate 1 已通过（2026-11-28，经 autopilot goal 注入授权，见「Gate 记录」）
- 来源：`.agents/docs/milestones/MS59-network-service-session.md`（Status: ready，Scope 含 I071）
- 相关条目：`.agents/memory/improvements/I071-pg-extended-query-and-serve.md`
- 基点：`master` @ `8dd3bb0`，分支 `changes/ms59-network-service-session`
- 采集日期：2026-11-28

## 目标

`rtsql serve` 提供常驻网络入口：监听地址可配、打开选项沿用现有通道、信号触发的优雅停机。PG 协议在 Simple Query 之外支持 Extended Query：参数绑定、预编译语句与 portal 的生命周期；错误响应与 SQLSTATE 沿用现有分类。连接间调度沿用现有 Server（每连接一个任务、共用一个库句柄、按最大连接数限流）。入口与 Extended Query 用同一批真实 TCP 连接验收，split signal 不触发，单 change 承载。

## 需求

| ID | 需求 |
|---|---|
| R1 | `rtsql serve <db>` 启动常驻 PG 服务。监听地址 `--listen <addr>`（默认 `127.0.0.1:5432`，非法地址 exit 2）。打开沿用主命令路径：裸名解析、存在性检查（exit 1 指引 `rtsql new`）、`--key` / `--password-file` / `RTSQL_KEY`、`--busy-timeout` / `RTSQL_BUSY_TIMEOUT`、`RTSQL_WAL_CHECKPOINT_BYTES` 与 `RTSQL_QUERY_MEMORY_BYTES` 经既有单点应用；打开失败退出码与文案不变（locked 4 / invalid key 5 / general 1 / usage 2）。`--max-connections N` 限流上限（默认 16；0 拒绝 exit 2）。bind 失败 exit 1 点名地址。`--readonly` 对子命令的既有拒绝覆盖 serve；`:memory:` 沿用生命周期子命令的拒绝纪律 exit 2。 |
| R2 | 信号触发的优雅停机。打开阶段 SIGINT / SIGTERM 沿用既有两阶段（`Signaled`，130 / 143）；运行阶段 SIGINT / SIGTERM：停止接受新连接、中止活动连接任务（语句按引擎取消合同取消：提交前取消不提交）、等待任务结束、`close()`（checkpoint）后 exit 0；close 失败在原本成功时 exit 1，已有失败码保留。 |
| R3 | 连接间调度沿用现有 Server：每个连接一个任务、共用一个 `Arc<Database>` 句柄、Semaphore 按最大连接数限流（超限连接在 TCP 层排队等待，不被拒绝）。 |
| R4 | Extended Query 消息面。Ready 状态接受 Parse(P)、Bind(B)、Describe(D)、Execute(E)、Sync(S)、Close(C)、Flush(H)。响应：Parse → ParseComplete('1')；Bind → BindComplete('2')；Describe(S) → ParameterDescription('t') + RowDescription('T') 或 NoData('n')；Describe(P) → RowDescription 或 NoData；Execute → DataRow* + CommandComplete('C') 或 PortalSuspended('s')；Sync → ReadyForQuery('Z')；Close → CloseComplete('3')；Flush → 冲刷。命令完成标签沿用现有协议映射（AffectedRows → `INSERT <n>`，Rows → `SELECT <n>`）。行描述列名与类型 OID 来自 `ColumnMeta`（列名真实、`column_type` 缺失时 OID 0）。 |
| R5 | 参数绑定。占位符形态：扩展协议语句使用 PG 位置式 `$N`（N 从 1 起，可重复引用同一序号，参数个数 = 出现的最大 N）——占位符模块新增显式索引形态，裸 `?` 保留为 lib 通道既有形态，同一语句混用两种形态点名拒绝（42601），DDL 内占位符与 `?N` / `:name` / `@name` 的既有拒绝面不变。Bind 参数以文本格式（format code 0）解码：Parse 声明的参数类型 OID 优先（int2 21 / int4 23 / int8 20 → Int；float4 700 / float8 701 → Float；bool 16 → Bool `t`/`f`/`true`/`false`；date 1082；timestamp 1114；numeric 1700 → Decimal；bytea 17 → Blob `\x` 十六进制；text 25 / unknown 705 / 未声明 0 → 内容嗅探 Int → Float → Bool → Date → Timestamp → String）；长度 -1 → NULL；解码失败点名义参数序号与目标形态，SQLSTATE 22P02；参数个数与语句占位符不符沿用 `parameter_count_mismatch`（42601）；二进制格式参数（format code 1）点名拒绝（0A000）；结果格式码非 0 点名拒绝（0A000）。 |
| R6 | 预编译语句生命周期。Parse 按名存储（未命名为 `""`，每次 Parse 替换同名）；语句连接级存储、跨 Sync 存活；Close(S) 关闭；Bind 时参数个数校验；执行期 schema 版本戳不匹配透明 re-plan（沿用库面 `PreparedStatement` 语义）。 |
| R7 | portal 生命周期。Bind 创建 portal（未命名为 `""`，重 Bind 替换同名）；Execute 首次完整执行语句（查询物化全部行、DML 执行一次），按 `max_rows` 分块发送：余量 > 0 → PortalSuspended 且 portal 保留余量，耗尽 → CommandComplete；`max_rows = 0` 全量发送；已消费的 portal 再 Execute 点名拒绝（24000）；Sync 关闭全部 portal、Close(P) 关闭对应 portal；未知 portal / 未知语句点名拒绝（42000）；`max_rows < 0` 拒绝（42000）。 |
| R8 | 错误响应与 skip-until-Sync。SQL 执行错误的 ErrorResponse 消息与 SQLSTATE 逐字节沿用 `SqlError` 现有分类；协议帧与状态错误沿用现有 `NetworkError` → SQLSTATE 映射（42000）。批内任一错误后进入跳过态：丢弃后续扩展消息（P/B/D/E/C/H）的字节直到 Sync；Sync 发 ReadyForQuery 并恢复正常；跳过期间简单查询 'Q' 正常处理、Terminate('X') 终止。连接级不可恢复错误（EOF、未知帧）断开连接（现状）。 |
| R9 | 启动协商与简单查询不变。SSLRequest（80877103）与 GSSENCRequest（80877104）回应单字节 'N'，连接保持、后续明文握手继续；CancelRequest（80877102）关闭连接；协议版本非 3.0 维持现有拒绝；简单查询 'Q' 的响应字节逐字节不变；Terminate('X') 干净断开连接（不再有随后的 EOF 错误行）。 |
| R10 | 用户文档与 `--help` 反映 `rtsql serve`（README、README.zh-CN、`rtsql-docs/SKILL.md`、子命令 help）。 |
| R11 | ISS45 修复（2026-11-28 增补，用户指令「那个iss可以在当前change新开iter进行解决」）：Simple Query 路径 Bool 值经 JSON 往返保真——BOOL 列经简单查询 'Q' 读回 DataRow 文本 `t`/`f`（NULL 仍为 NULL），RowDescription 样本值为 Bool 时 OID 16 / size 1；除 Bool 值渲染外 Simple 响应字节逐字节不变；JSON 协议通道（`JsonProtocol`）与 Extended Query 路径行为零变化。权威缺陷记录：`.agents/issues/ISS45-simple-query-bool-json-roundtrip-null.md`（主仓库 master）。 |

## 场景缺口决策

goal 派发语境（autopilot 注入，2026-11-28）：Think Before Coding 的逐条询问由全局最优解替代，以下默认假设按 › Scope Control 方案优先序选定并在此逐条记录，供用户否决；改变 goal 范围或验收边界的更优方案不适用本条。

### 默认假设（替代逐条询问，逐条可否决）

| ID | 假设 | 理由与被替代方案 |
|---|---|---|
| A1 | `--listen` 默认 `127.0.0.1:5432`。 | psql 生态默认端口，loopback 免暴露。被替代：`15432` 等避让端口（偏离生态默认；占用时 bind 错误 exit 1 点名，行为可见）。 |
| A2 | `--max-connections` 默认 16；0 拒绝。 | 0 经 Semaphore 语义等于全部连接永久排队，不可用，故拒绝而非静默。被替代：0 = 无限（需要无界任务面，超出「按最大连接数限流」措辞）。 |
| A3 | 运行阶段信号停机 exit 0；打开阶段沿用 `Signaled` 130 / 143。 | PostgreSQL postmaster 在 fast/smart shutdown 后 exit 0 的先例；停机是完成的工作而非异常终止。被替代：128+signum（把已优雅完成的停机报成异常）。 |
| A4 | 停机时中止活动连接任务而非等待客户端自愿断开。 | 等待会在 idle 客户端上无限挂起，不可验收。语句取消安全性由引擎取消合同保证（提交前取消不提交，提交完成未送达视为已提交）。 |
| A5 | serve 只开文件库；`:memory:` 沿用生命周期子命令拒绝（exit 2）。 | 与既有 `:memory:` 纪律同型；服务进程持排他锁是 R3 单写者形态的自然结果。被替代：`:memory:` serve（新增常驻内存服务形态，超出「沿用现有打开选项」）。 |
| A6 | Execute 每语句 auto-commit；ReadyForQuery 恒 'I'；portal 在 Sync 关闭（无跨 Sync portal）。 | 网络路径无显式事务是库入口现状（BEGIN/COMMIT/ROLLBACK 计划期拒绝、仅 CLI 会话支持，调查事实）；Simple 'Q' 现状同为每语句 auto-commit。被替代：批次级隐式事务（Sync 提交）——需要库面新增批次事务通道，超出 MS59 scope「参数绑定、预编译语句与 portal 的生命周期」；批次原子性留待后续服务形态能力（milestone Stable result 的落点）。 |
| A7 | 未声明类型参数的内容嗅探序 Int → Float → Bool → Date → Timestamp → String。 | 无上下文类型推断能力时的确定性规则；数字样文本进 TEXT 列会被嗅探为 Int 而报类型门错误，此为已定义边界（客户端可经 Parse 的参数 OID 声明 text 25 规避）。被替代：一律 String（int/float/date 等类型列的参数化比较与写入普遍失败，worse）；引擎槽位类型推断（改动引擎类型门语义，范围外）。 |
| A7b | `$N` 位置式占位符在引擎占位符模块新增为显式索引形态（此前点名拒绝）。 | PG 协议的参数引用语法就是 `$N`，「参数绑定、驱动可持续使用」的必要条件——没有它 Extended Query 的参数面只是 lib 通道的 `?` 换壳，任何真实驱动都无法绑定。改动集中在 `placeholder.rs` 的 walker（`$N` → `__param_{N-1}` 显式编号、计数 = 最大 N、混用拒绝），`?N`/`:name`/`@name` 与 DDL 拒绝面不变，lib `?` 通道行为零变化。被替代：网络层文本改写 `$N` → `?`（需自研 SQL 分词，脆弱且重复占位符遍历）；只支持 `?`（见上，违背 Outcome）。 |
| A8 | 命令完成标签沿用现有 `Response` 映射（DML 一律 `INSERT <n>`，含 DDL 的 `INSERT 0`）。 | 与 Simple 路径逐字一致，两条协议路径不发散。被替代：按语句种类产出 `UPDATE`/`DELETE`/`DDL` 标签（需要语句种类新面，收益仅是标签美观，与现状不一致）。 |
| A9 | 新增边界 SQLSTATE：22P02（参数文本解码失败）、24000（portal 状态违规）；未知语句 / portal 名与 `max_rows < 0` 用既有协议词汇 42000；二进制格式拒绝用既有能力词汇 0A000。 | SQL 执行错误分类零变化；协议边界新状态无既有类可沿用，按最近标准类收敛且只用两个新码。被替代：全部收进 42000（把数据值错误与游标状态错误混入语法类，驱动侧难以区分）；26000 / 34000 / 08P01 全套标准码（三个新类，超出「沿用现有分类」的收敛意图）。 |
| A10 | 验证分级：协议行为经 lib Server 真实 TCP 连接验收；`serve` 入口与信号经 spawn 二进制的真实 TCP 端到端验收；两批 TCP 在同一 change 内完成（split signal 不触发）。 | 两类验收共用同一批真实 TCP 连接形态（spawn 二进制的 serve 进程同样跑 Extended Query 用例）；既有 `pg_integration_test` / `connection_limit_test` 已是该形态先例。 |

## 场景草图

「已建库」指 `rtsql new app` 成功。扩展协议客户端指测试内的裸 TCP 客户端：完成 3.0 握手后按 PG 帧格式收发消息。

### 启动协商与简单查询不变

**S1 握手与简单查询字节不变**（Happy；R9 R3）
- 前置：已建库，Server 监听。
- 动作：TCP 连接 → StartupMessage 3.0 → `Q` 一条 SELECT → 读到 RFQ → `X`。
- 结果：响应序列 AuthenticationOk / ParameterStatus* / BackendKeyData / ReadyForQuery 与错误响应文案、SQLSTATE、行输出逐字节同现状；`X` 后连接关闭且服务端 stderr 无新增错误行。
- 边界：协议版本非 3.0 的 StartupMessage → 连接拒绝（现状）。

**S2 SSLRequest 与 GSSENCRequest**（组合；R9）
- 动作：连接后先发 8 字节 SSLRequest（80877103），读 1 字节，再发明文 StartupMessage；GSSENCRequest（80877104）同型。
- 结果：两种请求各收到单字节 'N'，连接保持；随后的明文握手与查询正常。

**S3 CancelRequest**（Edge；R9）
- 动作：发 8 字节 CancelRequest（80877102）。
- 结果：连接关闭，服务正常（无崩溃、无 panic）。

### Extended Query 基本面

**S4 绑定查询全链**（Happy；R4 R5 R6 R7）
- 前置：表 `t(id INT PRIMARY KEY, name TEXT)` 有 1 行。
- 动作：Parse("SELECT name FROM t WHERE id = $1") + Bind("portal-1" 带文本参数 "1") + Describe(S) + Describe(P) + Execute(max_rows 0) + Sync。
- 结果：ParseComplete、BindComplete、ParameterDescription（个数 1）、RowDescription（真实列名 `name`）、DataRow（值正确）、CommandComplete(`SELECT 1`)、ReadyForQuery('I')，消息顺序与数量符合 R4。
- 失败边界：参数 "abc" 绑进 INT 占位符 → ErrorResponse 22P02 点名义参数序号。
- 边界：`$2` 无 `$1`（稀疏）→ 参数个数按最大 N 校验；同一语句混用 `?` 与 `$N` → 42601 点名。

**S5 参数解码矩阵**（Edge；R5）
- 动作：对 int / float / bool / date / timestamp / numeric / bytea / text 列的占位符分别以声明 OID 与未声明（0）绑定文本值；NULL 用长度 -1。
- 结果：声明 OID 按表解码；未声明走嗅探序；NULL 送达；`t`/`f`/`true`/`false` → Bool；`\x48...` → Blob。
- 失败边界：二进制格式参数（format code 1）→ 0A000 点名；结果格式码请求二进制 → 0A000 点名。

**S6 DML 绑定执行**（Happy；R4 R7）
- 动作：Parse INSERT 带占位符 → Bind → Execute → Sync；UPDATE / DELETE 同型。
- 结果：CommandComplete(`INSERT <n>` / `UPDATE <n>` / `DELETE <n>` 沿用 A8 映射)；重开连接 SELECT 读回写入；DML portal 第二次 Execute → 24000 点名。

**S7 多语句与空查询**（Sad；R4 R6）
- 动作：Parse 两条分号语句；Parse 空串。
- 结果：沿用库面 `plan_prepared` 的拒绝面——多语句计划期拒绝、`Empty SQL`（42601），ErrorResponse 后 skip-until-Sync。

### 语句与 portal 生命周期

**S8 语句跨 Sync 复用与替换**（组合；R6）
- 动作：Parse 命名语句 `s1` → Sync；新批次 Bind `s1` + Execute；重 Parse `s1` 为不同 SQL → Sync；Bind `s1` 执行。
- 结果：语句跨 Sync 存活并执行两次成功；重 Parse 后执行的是新 SQL。

**S9 Close 与未知名**（Sad；R6 R7）
- 动作：Close(S) 与 Close(P) 关闭已存在与不存在的名字；Bind 未知语句；Execute 未知 portal；Describe(S) 未知语句。
- 结果：Close 一律 CloseComplete（PG 语义：关闭不存在的名不报错）；关闭后再 Bind / Execute / Describe 该名 → 42000 点名缺失名。

**S10 portal 分块（suspend）**（Edge；R7）
- 前置：表有 10 行。
- 动作：Bind 查询 portal → Execute(max_rows 3) ×4 → Execute(max_rows 0)（若仍有余量）→ Sync。
- 结果：前三次各 3 行 + PortalSuspended('s')；最后一次发送余量行 + CommandComplete(`SELECT 10`)；`max_rows = 0` 的独立 portal 一次发全量；已消费 portal 再 Execute → 24000。
- 失败边界：`max_rows < 0` → 42000。

**S11 skip-until-Sync**（组合；R8）
- 动作：一批内 Parse(合法) → Bind(参数个数错) → Execute → Parse(另一条) → Sync。
- 结果：只发一条 ErrorResponse（42601，`parameter_count_mismatch` 文案）；后续 Execute 与 Parse 的字节被丢弃且不产生语句 / portal；Sync 后 RFQ，连接继续可用（后续批次正常执行）。
- 边界：跳过态中 `Q` 正常处理、`X` 终止连接。

**S12 SQL 执行错误分类**（Sad；R8）
- 动作：Execute 引用不存在表的语句；Execute 违反唯一约束的 INSERT。
- 结果：ErrorResponse 的 message 与 SQLSTATE 与库面 `SqlError` 逐字节相同（42P01 等）；Sync 恢复后会话继续。

**S13 简单查询与扩展批交错**（组合；R9 R8）
- 动作：`Q` → 扩展批（P/B/D/E/S）→ `Q` → 扩展批。
- 结果：两者互不干扰，响应顺序正确。

### serve 入口与停机

**S14 serve 启动与打开失败**（Happy / Sad；R1）
- 动作与结果：`rtsql serve app --listen 127.0.0.1:<port>` → 端口可连、握手成功、日志含监听地址；库不存在 → exit 1 指引 `rtsql new`；错钥 → exit 5；被独占锁的库 → exit 4；`:memory:` → exit 2；`--max-connections 0` → exit 2；`--listen not-an-addr` → exit 2；bind 已占用地址 → exit 1 点名地址。
- 边界：`--readonly serve` → 既有 `--readonly` 子命令拒绝文案（exit 2）。

**S15 信号优雅停机**（取消；R2）
- 动作：serve 运行中保持一个已完成握手的客户端连接 → SIGTERM；SIGINT 同型。另在打开阶段（库被独占锁，open 阻塞重试窗口）发 SIGTERM。
- 结果：运行阶段——客户端连接被关闭、进程 exit 0、输出含 shutting down 行、重开库数据完好（checkpoint 已执行）；打开阶段——exit 143（SIGINT 130）。

**S16 停机时进行中的语句取消**（组合；R2 R3）
- 动作：客户端 A 开始执行一条等锁的写语句（另一句柄持有库文件排他锁）；期间对 serve 进程发 SIGTERM。
- 结果：进程退出；该语句未提交、重开库不可见（引擎取消合同的可观察结果）。

**S17 连接排队限流**（Edge；R3）
- 动作：`--max-connections 1`；连接 A 完成握手并保持；连接 B 发起握手。
- 结果：B 的握手响应延迟到 A 断开后才到达（Semaphore 排队），不被 TCP 拒绝；既有 `connection_limit_test` 结论继续成立。

**S18 并发连接写与读**（组合；R3）
- 动作：两个连接交错对同一表 INSERT。
- 结果：都成功，行都在（共用一个库句柄，引擎侧串行写）。

### 文档

**S19 文档与 `--help`**（R10）
- 结果：README、README.zh-CN、`rtsql-docs/SKILL.md` 有 `rtsql serve` 用法（监听、停机、限流）；`rtsql serve --help` 说明参数。

### ISS45 修复（2026-11-28 增补）

**S20 Simple Query Bool 保真**（Sad → 修复；R11）
- 前置：已建库，表 `b(id INT PRIMARY KEY, flag BOOL)` 含 TRUE / FALSE / NULL 三行，Server 监听。
- 动作：TCP 连接 → 3.0 握手 → `Q` `SELECT flag FROM b WHERE id = N`（N = 1 / 2 / 3 各一条）→ `X`。
- 结果：id=1 → DataRow 值 `t`、RowDescription 样本 OID 16 / size 1；id=2 → `f`；id=3 → DataRow NULL（长度 -1）、RowDescription 样本 OID 0；`X` 干净断开。
- 边界（行为变化仅限 Bool 值渲染）：非 Bool 查询的 Simple 响应字节与现状逐字节一致——S1 的 62 字节见证例（`SELECT 1`，Int）不受影响，现有 network 测试批无任何 Bool Simple 字节断言，无需改写守护用例；NULL 不被修复为 `f`；JSON 协议通道 Bool 仍序列化为 `true`（`JsonProtocol` 不经 `json_to_value`）；Extended Query 路径原生 `Value` 直出不变（design D12）。
- 失败边界（修复前现状，即 RED 依据）：BOOL 列经 'Q' 一律 DataRow NULL（长度 -1）、RowDescription 样本 OID 0——`to_response` 逐值 `value_to_json`（Bool → JSON `true`，本跳正确）后 `json_to_value` 的 `_` 回退臂丢型。

## 明确不做

- 以真实 `psql` 客户端做验收（2026-11-27 用户裁定：只用 TCP 测试验收）。
- 连接间 FIFO 公平与并发扩容（多库句柄 / 多 writer）。
- 认证与多用户（启动握手后直接 AuthenticationOk 是现状，沿用）。
- 服务连接上的附加库会话与跨库查询（ATTACH 在库入口计划期拒绝，现状继承）。
- 网络路径的显式事务（BEGIN/COMMIT/ROLLBACK 在库入口计划期拒绝，现状继承；批次级原子性见 A6，留待后续服务形态）。
- 跨文件一次提交（I098，里程碑 `MS60-cross-file-commit.md`）。
- 除 ISS45 Bool 修复（R11，2026-11-28 增补）外，不更换 Simple Protocol 与 JSON 协议的现有行为：简单查询与 JSON 帧除 Bool 值渲染修复外逐字节不变；`ConnectionHandler<P>` 与 `JsonProtocol` 保持为既有库能力；同一往返链上 ISS45 之外的缺陷（如 Simple 路径 Float 非整型截断为 Int）不在本 change 修复。
- REPL 与行编辑历史（CLI 侧事项，MS58 域）。
- SSL/TLS 真实加密（只回应协商 'N' 明文继续）。
- 二进制格式参数与二进制结果（点名拒绝）。
- 服务进程的新增性能观察出口（统一诊断为唯一出口的约束不变；本变更不新增诊断配置面）。
- portal 跨 Sync 存活（A6：portal 生存域 = Bind..Sync）。

## 验证边界

见 A10。收尾验证分级在 Iteration Plan 写明；`--listen` 与端口类测试使用固定未占用端口（测试串行执行，M19）。

## Gate 记录

- Gate 1：PASS（2026-11-28）。批准来源：autopilot goal 注入——用户 goal 原文「那就继续计划实施ms59吧」构成 MS59 范围内阶段推进的显式授权，Gate 1 的用户批准检查点在注入范围内视为已批准，检查标准不降低：BDD 缺口扫描（Happy / Sad / Edge / 组合 / 错误取消超时兼容）已完成，场景缺口按 goal 注入的授权以默认假设 A1–A10 记录（全局最优替代逐条询问），场景草图 S1–S19 齐备，Non-goals 逐条继承里程碑裁定。无跳过项。
- Gate 1 增补修订（2026-11-28）：用户追加指令「**那个iss可以在当前change新开iter进行解决**」（goal「那就继续计划实施ms59吧」同一会话）——把 ISS45 修复并入本 change 增补 Iteration 属已批准范围。按此修订 R11（新增）、S20（新增）与「明确不做」的 Simple/JSON 行为行（收窄为「除 ISS45 Bool 修复外」），批准来源与指令原文记录如上。增补部分 BDD 扫描照常完成（S20 含 Happy/边界/失败边界与不变式边界）；无新增场景缺口——修复目标行为以 ISS45 登记内容与 PG 既有 Bool 渲染约定 `t`/`f` 为准（`pg_messages::data_row` 的 Bool 臂已实现该约定，Extended 路径在用），无需新增默认假设（A1–A10 不变）。
