# 任务与 Iteration Plan

- 状态：已闭合，Gate 2 已通过（2026-11-28 初次规划，autopilot goal 注入授权）；同日增补修订——ISS45 修复并入为 Iteration 001（用户指令「那个iss可以在当前change新开iter进行解决」，见文末 Gate 记录），serve 入口顺延为 Iteration 002。
- 需求与场景：`proposal.md`。设计：`design.md`。
- 当前展开的 Iteration：000（已完成，Review Result `accepted`）；001（已完成，Review Result `accepted`）；002（`iterations/002-serve-entry/000-initial.md`，ready）。

## 任务清单

| ID | 可验证结果 | 需求 / 场景 | 依赖 | Iteration |
|---|---|---|---|---|
| T1 | `$N` 位置式占位符进入占位符模块 | R5 / S4、S5 边界、S7 | None | 000 |
| T2 | 预编译语句 describe 库面与扩展协议消息 builder | R4、R5 / S4、S5 | None | 000 |
| T3 | Extended Session 消息处理与状态机 | R4、R5、R6、R7、R8 / S4–S12 | T1、T2 | 000 |
| T4 | PG 连接循环重构与 Server 接线 | R4、R9、R3 / S1、S4、S13、S17、S18 | T3 | 000 |
| T5 | 启动协商 SSL / GSSENC / CancelRequest | R9 / S2、S3 | T4 | 000 |
| T10 | Simple Query Bool 经 JSON 往返保真（ISS45） | R11 / S20 | None | 001 |
| T6 | Server 优雅停机 drain | R2、R3 / S15、S16 | None | 002 |
| T7 | `rtsql serve` 子命令面 | R1 / S14 | T4、T6 | 002 |
| T8 | serve 信号接线与退出码 | R2 / S15、S16 | T7 | 002 |
| T9 | 文档与 `--help` | R10 / S19 | T7、T8 | 002 |

每个任务的完整 Task Definition 写在所属 Iteration 的 Cycle 里。下表是全部任务的执行依据摘要；后续 Iteration 展开时，Plan 以当时的代码补齐细节。

## 任务执行依据摘要

### T1 `$N` 位置式占位符

- Targets：`src/parser/placeholder.rs` 的 `Walker::handle_value`（`$N` → `__param_{N-1}` 显式编号、计数 = 最大 N、混用裸 `?` 与 `$N` 拒绝）、模块头文档与 `unsupported_placeholder_message`、模块内单元测试。
- Current：非裸形态（`$N` / `?N` / `:name` / `@name`）点名拒绝；裸 `?` 顺序编号。
- Required：`design.md` D3——`$N` 显式索引（可重复引用、稀疏、个数 = 最大 N）；`?N` / `:name` / `@name` 与 DDL 拒绝面不变；lib `?` 通道行为零变化。
- First test：模块内单元——`assign_placeholder_indices("... $1 ...")` 返回 1 且标记为 `__param_0`（先写，编译前行为断言 RED：当前返回 `unsupported placeholder form` 错误）；混用与稀疏用例同批。

### T2 预编译语句 describe 库面与扩展协议消息 builder

- Targets：`src/database.rs::PreparedStatement::describe`（+ `PreparedDescription`）、`src/pipeline.rs` 的 describe 助手（复用 `is_row_producing` / `PlanBuilder::get_plan_output_columns` / `plan_type_slots` / `resolve_type_slots` / `declared_column_metadata`）、`src/network/pg_messages.rs` 的 `parse_complete` / `bind_complete` / `parameter_description` / `no_data` / `portal_suspended` / `close_complete` / `row_description_from_meta`。
- Current：`PreparedStatement` 有 `execute` / `execute_in_tx`（计划级列与参数个数不可外部读取）；pg_messages 只有 Simple 路径消息。
- Required：`design.md` D5、D12——describe 复用版本戳计划链；新 builder 字节符合 PG 3.0 帧格式；`ColumnType` → OID 映射与 sample-value 版同表。
- First test：`pg_messages_test` 新用例断言各 builder 字节（先写后实现，编译失败即 RED）；`--lib` 批内 describe 单元用例（SELECT 带占位符 → param_count 与列名；非行语句 → columns None）。

### T3 Extended Session 消息处理与状态机

- Targets：新文件 `src/network/pg_extended.rs` 的 `ExtendedSession`、`StatementEntry`、`Portal`、`PortalState` 与消息 payload 解析。
- Current：无。
- Required：`design.md` D2、D4、D6、D7——Parse/Bind/Describe(S/P)/Execute/Sync/Close/Flush、参数解码（OID 表 + 嗅探序 + 22P02/42601/0A000 拒绝面）、skip-until-Sync、portal 生命周期（suspend / 24000 / Sync 即亡）、语句生命周期（跨 Sync、重 Parse 替换、42000 未知名）。
- First test：`src/network/pg_extended.rs` 内 stream-pair 单元测试（`pg_protocol_test` 的 `create_stream_pair` 先例）：S4 全链、S11 skip-until-Sync、S10 suspend 三条先红（模块不存在，编译失败即 RED）。

### T4 PG 连接循环重构与 Server 接线

- Targets：`src/network/connection.rs` 的 `PgConnectionHandler`、`src/network/pg_protocol.rs` 的消息分派暴露（Simple 路径函数复用）、`src/network/server.rs::Server::run` 的 handler 构造、`src/network/mod.rs` 导出。
- Current：`Server` 构造 `ConnectionHandler::new(PgProtocol::new(), SqlHandler::new(db))`；Ready 状态只认 'Q'/'X'。
- Required：`design.md` D1、D13——扩展字母进 `ExtendedSession`、'Q' 响应字节逐字节不变、'X' 干净断开、未知字节维持 ProtocolParse 拒绝；`ConnectionHandler<P>` 与 JsonProtocol 原样保留。
- First test：`tests/pg_extended_test.rs`（新，lib Server 真实 TCP，端口 15533 段）——先写 S1（简单查询不变 + X 干净断开）与 S4（TCP 层扩展全链），观察 RED（扩展字母按现状走 ProtocolParse 拒绝）；实现后 GREEN。既有 `pg_integration_test` / `pg_protocol_test` / `connection_limit_test` 保持 GREEN（简单路径与限流不变的见证）。

### T5 启动协商 SSL / GSSENC / CancelRequest

- Targets：`src/network/pg_protocol.rs` 的 startup 处理分支。
- Current：startup 只接受严格 3.0，其余（含 SSLRequest 80877103）按版本错误拒绝并断开。
- Required：`design.md` D11——SSLRequest / GSSENCRequest 回 'N' 保持连接、CancelRequest 关闭连接、3.0 之外维持现状拒绝。
- First test：`tests/pg_extended_test.rs` 的 `ssl_request_responds_n_and_continues` / `gssenc_request_responds_n` / `cancel_request_closes_connection`（先写观察 RED：现状连接直接关闭）。

### T10 Simple Query Bool 经 JSON 往返保真（ISS45）

- Targets：`src/network/pg_protocol.rs::json_to_value`（新增 Bool 识别臂，回退臂注释收窄）、`tests/pg_extended_test.rs`（新增 S20 用例）。
- Current：`json_to_value` 的 `_` 回退臂把 JSON boolean 丢成 `Value::Null`（`pg_protocol.rs:244`）——BOOL 列经 Simple Query 'Q' 一律读回 DataRow NULL、RowDescription 样本 OID 0（ISS45）。
- Required：`design.md` D16——Bool 识别为 `Value::Bool`，DataRow 渲染复用 `pg_messages::data_row` 既有 Bool 臂（`t`/`f`）、RowDescription 样本 OID 16 / size 1；NULL 仍 NULL；除 Bool 值渲染外 Simple 响应字节逐字节不变（S1 62 字节见证例不受影响，现有 network 批无 Bool 字节断言、无需改写守护用例）；JSON 协议与 Extended 路径零变化；ISS45 之外的往返缺陷（Float 非整型截断）不触碰。
- First test：`tests/pg_extended_test.rs::simple_query_bool_column_returns_t_f_over_tcp`（端口 15539；建 BOOL 表含 TRUE/FALSE/NULL 三行，按 PK 逐行 `Q` 查询断言 `t`/`f`/NULL 与 OID；先写观察 RED——现状 DataRow 全 NULL、OID 0）。

### T6 Server 优雅停机 drain

- Targets：`src/network/server.rs::Server::run`（连接任务改 `JoinSet` 收集，shutdown 分支 abort_all + join 后返回）。
- Current：停机只 break accept 循环，活动连接任务在后台继续。
- Required：`design.md` D9——停机等待全部连接任务结束（abort 语义 = 语句 future 被丢弃 = 引擎取消事件）；限流排队语义不变（permit 在任务内获取，现状保持）。
- First test：`tests/pg_extended_test.rs` 的 `shutdown_aborts_active_connections`：两连接，A 持有连接，cancel token 后 `run()` 返回且 A 的连接关闭（先写观察 RED：现状 run 立即返回但 A 的任务未结束——用 run 返回后 A 仍可短暂收发来断言）。

### T7 `rtsql serve` 子命令面

- Targets：`src/cli/mod.rs` 的 `Command::Serve` 变体、`lifecycle_db_target`（`:memory:` 守卫名单）、serve 分派臂（cfg network 守卫，crypto `dispatch_key` 先例）、`src/cli/serve.rs::run_serve` 骨架（`resolve_main_db_path` → `open_with_env` → Server 构造 → 返回状态）。
- Current：无 serve 子命令。
- Required：`design.md` D8——`--listen`（默认 `127.0.0.1:5432`，非法 exit 2）、`--max-connections`（默认 16，0 exit 2）、打开失败退出码矩阵（S14）、bind 失败 exit 1 点名地址；`:memory:` / `--readonly` 沿用既有守卫文案。
- First test：`tests/serve_test.rs`（新，spawn 二进制）——`serve_starts_and_accepts_pg_handshake`（spawn → TCP 握手 → `Q` SELECT → RFQ → SIGTERM 停机）先红（子命令不存在，clap exit 2）。

### T8 serve 信号接线与退出码

- Targets：`src/cli/serve.rs` 的信号源（`session::os_signal` 一对贯穿两阶段）、`open_with_env` 的 aborted select、运行阶段 select → `shutdown_token().cancel()` → run → `finish`（`AttachSession::default()`）。
- Current：无。
- Required：`design.md` D10——打开阶段 Signaled 143/130；运行阶段 SIGTERM/SIGINT → drain + close（checkpoint）→ exit 0；close 失败原本成功 → exit 1；进行中语句按取消合同取消（S16）。
- First test：`tests/serve_test.rs` 的 `sigterm_graceful_shutdown_exits_zero`（活动连接 + SIGTERM → exit 0、客户端连接关闭、重开库数据在）与 `sigterm_during_open_phase_maps_to_143`（先写观察 RED）。

### T9 文档与 `--help`

- Targets：`README.md`、`README.zh-CN.md`、`rtsql-docs/SKILL.md`、`src/cli/mod.rs` 的 clap 文案（Serve 变体 about）。
- Current：文档无 serve。
- Required：`proposal.md` S19——serve 用法（监听、停机、限流、打开选项）；子命令 help 完整。
- First test：`grep -c 'rtsql serve' README.md` 当前 0，目标 ≥ 1；help 文案随 T7 的 clap 定义出现后断言。

## Iteration Plan

### Iteration 000: Extended Query 协议面

- Tasks: T1, T2, T3, T4, T5
- Depends on: None
- Stable result: lib `Server` 上 PG Extended Query 全消息面经真实 TCP 验收：`$N` 参数绑定（OID 表 + 嗅探 + 拒绝面）、预编译语句与 portal 生命周期（suspend / Close / Sync）、skip-until-Sync、SQLSTATE 边界矩阵、启动协商。Simple 'Q' 响应字节逐字节不变，既有 network 测试批与 `connection_limit_test` 全绿。`PreparedStatement::describe()` 库面可用。
- Verification boundary: 受影响回归集（默认档）。`cargo test -j 2 --lib --bins -- --test-threads=1`；`pg_extended_test`、`pg_messages_test`、`pg_protocol_test`、`pg_integration_test`、`connection_limit_test`、`network_protocol_test` 一批；可归因质量门（`design.md` D14：所涉文件 fmt/clippy 不高于基线，clippy all-targets 退出码 0）。不跑全量套件：不改存储格式、锁原语与公共执行面（D15 理由）。
- Diagnostic boundary: 失败时只查 `placeholder.rs` 编号计数、`pg_extended.rs` 状态机、`pg_protocol.rs` startup/分派、`pg_messages.rs` 新 builder、`database.rs::describe` 链路，以及新测试文件的客户端帧构造。
- Non-goals: serve 子命令、信号停机、文档（Iteration 002）；ISS45 Simple 路径 Bool 缺陷（2026-11-28 增补为 Iteration 001）。

### Iteration 001: ISS45 Simple Query Bool 修复（2026-11-28 增补）

- Tasks: T10
- Depends on: None（与 Iteration 000 同文件同域 `pg_protocol.rs`，趁其上下文插入；002 未展开，重编号零成本）
- Stable result: BOOL 列经 PG Simple Query 读回 DataRow `t`/`f`（NULL 仍 NULL），RowDescription 样本 Bool → OID 16——ISS45 缺陷关闭；非 Bool 的 Simple 响应字节逐字节不变（既有见证批全绿）；JSON 协议与 Extended Query 路径零变化。
- Verification boundary: 受影响回归集（默认档）。`cargo test -j 2 --lib --bins -- --test-threads=1`；network 批（`pg_extended_test`（含新用例）、`pg_messages_test`、`pg_protocol_test`、`pg_integration_test`、`connection_limit_test`、`network_protocol_test`）；clippy all-targets 退出码 0；可归因质量门（`design.md` D14：所涉文件不高于基线，新增面 0 差异）。不跑全量套件：修复限于 Simple 响应装配的一个识别臂，不改存储格式、锁原语与公共执行面（D15 同型理由）。
- Diagnostic boundary: 失败时只查 `pg_protocol.rs::json_to_value` 识别臂、`pg_messages::data_row` / `row_description` 的既有 Bool 臂、新用例的期望字节构造。
- Non-goals: Extended Query 路径、JSON 协议、同一往返链上 ISS45 之外的缺陷（Float 非整型截断等，作为 Issue 候选报告）、serve 入口与停机（Iteration 002）。

### Iteration 002: serve 入口、优雅停机与文档

- Tasks: T6, T7, T8, T9
- Depends on: Iteration 000、001（002 不消费 001 的行为变化，按 Map 顺序在其后执行）
- Stable result: `rtsql serve` 二进制入口可用：真实 TCP 全链路（含 Extended Query 连接）、打开选项与失败退出码矩阵、信号优雅停机（drain + checkpoint + exit 0）、限流排队。文档与 `--help` 反映 serve。MS59 全范围完成；入口与协议以同一批 spawn 二进制的真实 TCP 连接验收（split signal 不触发）。
- Verification boundary: 受影响回归集（默认档）。`--lib --bins` 批；`serve_test`（spawn 二进制，信号用例按 MS58 信号测试先例构造）与 `pg_extended_test` 回归一批；`cli_test` 一批（分派面回归，基线 162 passed / 2 ignored）；clippy all-targets；可归因质量门（D14）。不跑全量套件，理由同 Iteration 000。
- Diagnostic boundary: 失败时只查 `serve.rs` 两阶段编排与退出码映射、`server.rs` drain、`cli/mod.rs` 分派臂与守卫名单、新测试文件的进程管理。
- Non-goals: 认证、附加库会话、并发扩容、二进制格式、SSL 加密（`proposal.md` 明确不做）。

## Requirements Traceability Matrix

| Requirement | Task | First Test |
|---|---|---|
| R1 | T7、T8 | `tests/serve_test.rs::serve_starts_and_accepts_pg_handshake`（S14 全矩阵同文件） |
| R2 | T6、T8 | `tests/serve_test.rs::sigterm_graceful_shutdown_exits_zero` |
| R3 | T4、T6 | 既有 `tests/connection_limit_test.rs`（重接线后保持 GREEN）+ `pg_extended_test::shutdown_aborts_active_connections` |
| R4 | T2、T3、T4 | `pg_extended.rs` 单元：S4 全链；TCP：`tests/pg_extended_test.rs::extended_query_full_chain_over_tcp` |
| R5 | T1、T2、T3 | `placeholder.rs` 单元：`$N` 编号与计数；`pg_extended.rs` 单元：解码矩阵与 22P02/42601/0A000 拒绝面 |
| R6 | T3 | `pg_extended.rs` 单元：语句跨 Sync / 重 Parse 替换 / 未知名 42000（S8、S9） |
| R7 | T3 | `pg_extended.rs` 单元：suspend 分块 / 24000 / Sync 即亡（S10） |
| R8 | T3 | `pg_extended.rs` 单元：skip-until-Sync（S11）+ SQL 错误分类逐字节（S12） |
| R9 | T4、T5 | `tests/pg_extended_test.rs::ssl_request_responds_n_and_continues`；S1 简单查询字节不变由既有 `pg_integration_test` 沿用 |
| R10 | T9 | `grep -c 'rtsql serve' README.md`（0 → ≥1）+ `serve_test::serve_help_documents_flags` |
| R11 | T10 | `tests/pg_extended_test.rs::simple_query_bool_column_returns_t_f_over_tcp`（S20） |

Scenario、Design、代码位置和 Iteration 分别由场景草图、`design.md`、Task Definition 的 Targets 和上方 Iteration Plan 承载。无 Missing；无 Simplified（A1–A7b 是需求定义的一部分，不是需求裁剪；R11 为 2026-11-28 用户指令增补的需求，非裁剪；「明确不做」逐条继承里程碑 Non-goals 与用户裁定，其中 Simple/JSON 行为行已按 R11 收窄）。

## Gate 记录

- Gate 2：PASS（2026-11-28）。批准来源：autopilot goal 注入（用户 goal「那就继续计划实施ms59吧」）——Gate 2 的用户批准检查点视为已批准，检查标准照常执行：计划审查 11 项逐条通过（无 TBD；无未批准裁剪；tasks/design 一致；Current-State Evidence 来自实际代码与当次基线验证；每任务含完整执行依据；调用者、影响范围与测试入口已定位；无关范围未触碰；Iteration Plan 覆盖全部任务并通过平衡审计〔两个 Iteration 各为一个内聚可验收结果，协议面与入口面按故障域分轮〕；新 Act 只读公共规则与 Cycle 即可建立先行测试；非实质未知项留在 Risks；验证直接证明目标行为、跨接口 scenario 走真实 TCP，无身份证明机制与判定层）；RTM 无 Missing / 无 Simplified；设计闭合（行为差异、接口、错误语义与关键选择已定，见 D1–D15）；Cycle 与 tasks/design 一致；Persisted Evidence 全部省略（none）。SKIPPED：仓库级 `cargo fmt --check` 与 deny clippy（基点既红，`design.md` D14 可归因质量门替代——MS58 已确立同型门并被用户接受）。无 BLOCKED。
- Gate 2 增补修订（2026-11-28）：PASS。批准来源：用户追加指令「**那个iss可以在当前change新开iter进行解决**」（goal「那就继续计划实施ms59吧」同一会话）——ISS45 并入本 change 增补 Iteration 属已批准范围，批准检查点视为已批准、标准不降低。修订内容：Iteration Map 增补 Iteration 001（T10）并把 serve 入口顺延为 002（002 未展开、目录未创建，重编号零成本）；`proposal.md` 增 R11/S20 并收窄「明确不做」；`design.md` 增 D16；新建 `iterations/001-iss45-simple-bool-fix/000-initial.md`。检查照常执行：计划审查 11 项通过（增补 Cycle 只覆盖 T10，范围单一内聚；First test/GREEN/验证档位/停止条件齐备；S1 见证例与现有 network 批无 Bool 字节断言、守护用例零改写的结论来自逐文件实读）；RTM 增 R11 行，无 Missing / 无 Simplified；设计闭合（D16 含修复臂、行为变化边界、两个被替代方案）；tasks/design/Cycle 一致；Persisted Evidence 省略（none）。SKIPPED：同上——仓库级 fmt/clippy 由 D14 可归因质量门替代，授权来源同初次 Gate 2。无 BLOCKED。
