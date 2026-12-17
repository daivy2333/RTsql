# RTsql 开源方向、三入口与自研 Server 协议 讨论记录

> 日期: 2026-12-15
> See also: [业务功能面、代码架构审计与开发阶段分析](2026-12-17-business-surface-and-architecture-audit.md)

## 想法

- 来自用户：只做 CLI 无法体现异步数据库的性能；希望数据库承担更多工作，既做好存储检索，也能作为其他产品的组件。
- 来自用户：同时提供独立 server（远程、多用户、带权限，类似 MySQL 的独立数据库服务）、库 API 组件、面向 agent 终端的 CLI。
- 来自用户：RTsql 是开源数据库，当前不预设应用场景，也不以上线服务或商业分发为目标；不按最小集合裁剪，已列方向的功能最终都要做；分发暂后置。
- 来自用户：不做 PostgreSQL、MySQL 兼容，做 RTsql 自己的 server；任意语言通过 HTTP 协议访问更通用。
- 来自讨论：三个入口共享同一套解析、计划、执行、存储、事务、WAL 与恢复实现；库 API、CLI、server 只做入口适配，不形成三套数据库语义。
- 来自讨论：自研 server 以 HTTP/JSON 为第一版对外协议，查询结果用 NDJSON 流式返回；二进制传输留到测量证明 HTTP 开销是瓶颈后再考虑。
- 来自讨论：先补齐并发正确性、权限、事务/会话、错误和文件格式等共享合同，再铺开 SQL 与引擎功能全量。

## 判断与建议

RTsql 的引擎基础较完整，SQL 面、MVCC、WAL 恢复、加密、备份和异步 API 都已存在；当前主要缺口在服务端产品层和共享合同，而不是继续增加 SQL 语法。三个入口共享一个引擎的方向成立，但功能全量不改变依赖顺序：并发正确性、身份权限、会话/事务、协议和文件格式合同要先稳定，否则后续功能会在协议、目录格式和并发语义上反复返工。

现状事实：

- 项目版本 0.2.0（`Cargo.toml`）；`src/` 约 9.4 万行；`tests/` 有 201 个测试文件；`Cargo.toml` 中 `cli`、`network`、`crypto` 为可选 feature，二进制入口要求 `cli` feature。
- 库 API 已有异步打开、SQL 执行、参数绑定、`RowCursor`、预编译语句、显式事务、备份、调用方操作注册等入口（`src/database.rs`、`src/result.rs`）。
- 网络服务端目前每次请求经 `SqlHandler` 直接调用 `execute_sql`，没有每连接事务会话和用户身份（`src/network/handler.rs`、`src/network/server.rs`）；`serve` 只打开一个数据库文件（`src/cli/serve.rs`）。
- CLI 的 `TransactionSession` 只在单次 SQL 调用内有效（`src/transaction/session.rs`）；HTTP 跨请求事务需要独立的服务端会话/事务句柄。
- PostgreSQL 协议服务当前无条件 `AuthenticationOk`，对 SSL/GSSENC 请求回 `'N'`，`CancelRequest` 直接关闭连接（`src/network/pg_protocol.rs`）。放弃 PostgreSQL/MySQL 兼容后，自研 server 仍需独立实现认证、TLS、权限、取消和会话管理。
- `Database::backup_to` 已有停写窗口、完整性检查和行数比对（`src/database.rs`）；但 CLI 的 `backup` 在 server 持独占锁时无法打开库，服务运行中的备份缺少触发入口。
- 文件头 v2 会让旧版二进制拒绝新库；目录行存在 G1/G2/G3 代际（`README.md`、`.agents/docs/SNAPSHOT.md`）。后续功能还会改变目录或页格式，需要稳定的兼容策略。
- 并发正确性缺陷仍在：`ISS85` 在默认隔离级别下并发 auto-commit 写会丢失更新、出现同一主键两条可见行；`ISS86` 组提交路径有每事务内存残留；`ISS70`/`MS68` 的 serializable 隔离级别尚未交付。
- `src/lib.rs` 当前公开 `executor`、`parser`、`storage`、`pipeline` 等大量内部模块；`examples/` 只有基准示例 `bench_minimal.rs`。作为对外组件，声明的稳定兼容面偏宽、接入材料偏少。
- 规划层当前明确拒绝行级安全相关语句（`src/parser/planner/ddl_dml.rs:3417`、`:3435`）；没有用户、角色、GRANT/REVOKE 语句（2026-12-15 检索确认）。

逐项意见（用户已接受为默认方向）：

| 主题 | 意见 | 依据与取舍 |
|---|---|---|
| HTTP/JSON 性能与二进制协议 | 协议 v1 固定为 HTTPS + JSON/NDJSON，HTTP 保持长连接，查询用行游标流式返回。先测并发点查、批量写入、大结果流式消费三类负载；HTTP 开销成为主要瓶颈时先加批量接口或 HTTP/2，最后才加二进制传输。认证、事务、错误和会话模型不变，传输层可替换。 | 当前网络 handler 将查询结果先收集为 `SqlOutcome` 再转换响应；库侧已有 `RowCursor` 可逐批拉取。小查询密集场景下 JSON 与 HTTP 开销会明显；一开始做二进制协议会迫使外部工具等待官方 SDK，与任意语言可接入目标冲突。HTTP 开销可接受属于待验证推断。 |
| 单库还是多库实例 | 协议 v1 就带数据库名；服务端从第一版支持“名称 → 库文件”注册表，先由配置提供数据库，`CREATE DATABASE` 等库管理 DDL 后补。一个服务进程可管理多个库；单库是注册表只有一个条目的特例。 | 当前 `rtsql serve <db>` 只打开一个 `Database`，但引擎已有 `ATTACH` 与跨文件事务基础。协议等到多库再改成本更高。多库注册表是否符合首个使用场景需要验证。 |
| 权限模型、行级安全、审计 | 第一版做用户 + 角色 + 数据库/表/列级权限，覆盖 `SELECT`/`INSERT`/`UPDATE`/`DELETE`/DDL/管理操作；管理员由配置或初始化命令创建，不设默认密码；登录后发会话令牌；远程访问必须 TLS，回环地址可显式允许明文。登录失败、DDL、授权管理和高风险操作先写结构化审计日志，完整审计表后置。行级安全不在第一版。 | 当前没有用户与权限体系。行级安全要把策略谓词注入全部读写路径并处理角色/会话上下文，还会与 `CHECK`、视图、子查询和结果缓存交互；它属于最终功能，但不能先于用户和权限基础。 |
| HTTP 下的事务、取消和断连 | HTTP 请求不等于事务。服务端显式提供会话/事务句柄，支持 TTL 与空闲超时；客户端断开不自动提交；超时回滚并释放写闸门；支持当前语句取消。沿用引擎既有取消合同：丢弃语句 future 是取消事件，提交前取消不提交，提交完成但结果未送达视为已提交；提交/回滚按事务标识幂等，成功后短暂保留结果供客户端查询。 | 当前 CLI 的事务状态是单次调用内的 `TransactionSession`；网络 handler 目前没有会话事务。HTTP 层需要把句柄、超时和取消映射清楚，不能依赖 TCP 连接状态表达事务。 |
| 文件格式兼容与升级 | 现在把格式兼容定为明确合同：新二进制必须能打开并读写声明支持的旧代际；写回当前代际；旧二进制打开新格式应明确拒绝；升级只做向前迁移，迁移前要求备份；降级只通过 `dump`/`restore`。每一代格式纳入打开、查询、写入、恢复和完整性检查的回归测试。 | 现有 v2 文件头和 G1/G2/G3 目录代际已形成先例，README 也说明旧版 RTsql 二进制不能打开新库。功能全量会继续改目录和页格式，没有这个合同外部用户无法安全升级。 |
| 在线备份与 WAL 分段 | 服务端先提供管理接口触发进程内 `backup_to`，复用现有停写窗口、完整性检查和行数比对；文档写清备份期间暂停写入。WAL 分段（`I102`）只在要做增量备份、时间点恢复或连续归档时再上。 | `backup_to` 已实现一致的单文件备份；障碍是服务进程持锁时外部 CLI 无法开库。WAL 分段会改动 checkpoint、恢复、组提交决议和加密位点，不应为基本备份提前引入。 |
| 全量功能先后 | 顺序上先并发/隔离正确性与统一会话/权限/错误合同，再 server 基础（多库注册表、在线备份、升级、日志与接入），再 SQL/引擎功能全量。临时表早于触发器：临时表贴合服务会话模型；触发器要等写路径、持久化或每次打开注册的语义、错误归属定清楚。用户自定义语法（`I113`）等真实下游需求出现再做，现有 `CALL` 调用方操作已覆盖主要扩展需求。跨进程多写者（`I114`）和复制/HA 排在 server 单进程多用户稳定之后。 | 当前 SQL 面已很广，服务端会话、权限和运维入口缺失更直接。`I114` 要改缓冲池、页面可见性、事务 id 和 WAL 的跨进程协调，成本最高；复制/HA 必须先有稳定备份、恢复和升级合同。 |
| 库 API 稳定性 | 在 1.0 前只承诺窄的公开门面：`Database`、`Transaction`、`RowCursor`、`SqlOutcome`、`SqlError`、`Value`/`ColumnType`、`IsolationLevel`、备份/导出类型和调用方操作注册。`executor`、`parser`、`storage`、`pipeline` 内部模块不纳入兼容承诺。0.x 阶段允许小版本破坏，但要写变更说明；1.0 后按语义化版本走。 | `src/lib.rs` 现在把大量内部模块直接 `pub`，并且只有一个基准示例。对外组件需要先缩小正式承诺面，否则每次引擎重构都会成为外部破坏。 |
| 首批验证方式 | 不做业务上线，但用两个入口验证同一语义：RTsql CLI 远程模式和 `curl`/Python/JS 示例；用并发基准对比 `rusqlite` + `spawn_blocking`，重点看并发查询、事务写入、流式结果和加密开关。`ewf` 可以作为下游反馈之一，不作为唯一验收对象。 | 仓内目前只有基准示例和 CLI 文档。需要一个实际驱动协议的最小客户端组合，否则 HTTP 协议只停留在设计，无法暴露事务、取消和流式语义问题。 |

补充意见：

- 远程 server 必须限制本地文件操作。引擎支持 `ATTACH '<path>' AS alias`，以及经库 API 执行 `dump`/`restore`/`backup` 等文件路径操作。若远程普通用户可以直接使用这些能力，就可能读写服务器文件系统上的任意路径。自研 server 需要把本地文件类操作限制为管理接口或配置白名单，普通 SQL 会话只访问已注册数据库及被授权的对象。这是远程多用户服务先于语法功能要定的安全边界。
- 存储加密密钥与用户认证是两套概念。现有加密库通过打开密钥做页级 AES-256-GCM 加解密；多用户服务中，文件加密密钥应由服务端配置/密钥管理持有，用户密码只用于登录和权限身份，不应把数据库打开口令当作每个用户的密码体系。
- NDJSON 结果需要明确类型编码。当前 `value_to_json` 把 `NaN`/`Inf` 映射为 JSON `null`，把 `DECIMAL`/`BLOB` 渲染为字符串，并给出日期/时间戳字符串格式（`src/result.rs`）。协议 v1 应先定列类型元数据与特殊值编码，避免客户端无法区分真实 `NULL` 与不可表示的数值，或把十进制/二进制值当普通文本猜测。
- 协议应先有一份机器可读的规范或单一来源定义，并配套一致性测试；CLI、server、文档和示例从同一规则派生，减少三处漂移。第一方只维护一个参考客户端/示例和少量薄示例，不为每种语言先建官方 SDK。
- 远程暴露前需要威胁模型和资源限制：认证失败尝试、密码/令牌存储、TLS 配置、每用户连接数、查询超时、已有查询内存预算、流式消费背压、最大请求体、日志脱敏等。仓库已有诊断门面和比较指标，可复用来提供最小的服务端观测面，不必另建一套监控系统。
- 性能声明要有可复现的基准。README 当前显示写入和主键点查快于 SQLite，但全表扫描、一次性启动延迟、峰值 RSS 和二进制体积弱于 SQLite。面向 server/组件方向，至少建立并发查询、并发事务、批量写入、流式结果与加密场景的固定基准，并对照 `rusqlite` + `spawn_blocking`；否则“异步数据库性能”的定位缺少可核验依据。
- 对高成本、语义未定的功能先做设计验证再承诺实现：触发器（持久化还是每次打开注册、与调用方操作的关系）、用户自定义语法（错误归属与安全面）、跨进程多写者（MVCC 与跨进程协调）、复制/HA（恢复与升级前提）。这不改变“最终都做”的范围，只决定进入实现的时机和验收条件。
- 协议版本、文件格式版本和目录代际分别管理。客户端兼容性只依赖协议版本；文件兼容性由代际矩阵约束；不要把内部目录布局或页格式暴露为客户端协议的一部分。

## 决策记录

1. **定位与范围**：开源通用关系数据库；不预设具体应用场景，不以上线服务或商业分发为目标；不按最小集合裁剪，已列方向的功能最终都做；分发和发布后置。决定人：用户。
2. **三个入口**：嵌入式库 API、CLI、RTsql 自有 server 共享同一引擎；库 API 作为组件，CLI 作为 agent/终端和管理入口，server 作为独立远程多用户服务。决定人：用户。
3. **协议兼容性**：不做 PostgreSQL、MySQL 的线协议、SQL 方言或系统表兼容；现有 PostgreSQL 协议服务退出产品方向，由自研 server 替代。决定人：用户。
4. **自研 server 协议**：第一版使用 HTTPS + HTTP/JSON，查询结果用 NDJSON 流式返回；任意语言通过 HTTP 访问；二进制传输、HTTP/2、批量接口仅在测量证明必要后考虑。决定人：用户接受讨论建议。
5. **正确性优先**：先修 `ISS85`、`ISS86`，完成 `MS68` 的隔离级别工作；先明确默认隔离、并发读写、冲突中止、重试和 SQLSTATE 合同。决定人：用户接受讨论建议。
6. **身份与权限基线**：用户、角色、数据库/表/列级权限；管理员初始化不设默认密码；会话令牌；远程 TLS；基本认证/DDL 审计；行级安全后置。决定人：用户接受讨论建议。
7. **多库设计**：协议 v1 携带数据库名；服务端支持名称到库文件的注册表，先由配置提供数据库，库管理 DDL 后补。决定人：用户接受讨论建议。
8. **HTTP 事务与取消**：显式会话/事务句柄；TTL/空闲超时；断开不自动提交；超时回滚；当前语句可取消；提交/回滚幂等；提交完成但响应丢失按已提交处理。决定人：用户接受讨论建议。
9. **文件格式与升级**：新二进制读旧代际并写当前代际；旧二进制拒绝新格式；原地升级前备份且只向前；降级走 `dump`/`restore`；每代格式有兼容回归测试。决定人：用户接受讨论建议。
10. **服务端备份**：服务运行中由管理接口触发进程内 `backup_to` 的停写备份；WAL 分段（`I102`）只在需要增量备份、时间点恢复或连续归档时做。决定人：用户接受讨论建议。
11. **功能先后**：并发/隔离与共享合同 → server 基础能力（多库注册表、在线备份、升级、观测、接入）→ SQL/引擎功能全量；临时表早于触发器；用户自定义语法等真实需求；跨进程多写者（`I114`）与复制/HA 排在 server 单进程多用户稳定之后。决定人：用户接受讨论建议。
12. **库 API 稳定性**：1.0 前只承诺窄的公开门面（`Database`、`Transaction`、`RowCursor`、`SqlOutcome`、`SqlError`、`Value`/`ColumnType`、`IsolationLevel`、备份/导出类型、调用方操作注册）；内部模块不承诺兼容；0.x 允许破坏但写说明，1.0 后语义化版本。决定人：用户接受讨论建议。
13. **首批验证**：CLI 远程模式 + `curl`/Python/JS 示例；并发基准对照 `rusqlite` + `spawn_blocking`；`ewf` 作为下游反馈之一，不是唯一验收对象。决定人：用户接受讨论建议。

## 假设与验证

- **假设**：HTTP/JSON 的请求解析与 JSON 序列化开销在目标工作负载下可接受（推测；取决于查询频率、结果大小和是否流式）。验证方式：建立并发点查、批量写入、大结果流式消费和加密开关四组基准，对比直接库调用与 `rusqlite` + `spawn_blocking`。假设不成立：先增加批量接口或 HTTP/2 流式能力，再考虑二进制传输层，保持认证、事务、错误和会话协议不变。
- **假设**：单进程 server 借助现有写闸门和数据锁可以支撑远程多用户并发，跨进程多写者不是多用户 server 的前置。验证方式：多连接并发事务、冲突、取消和超时测试，以及写吞吐/延迟基准。假设不成立：提前评估 `I114` 的跨进程协调和并发写语义，而不是继续在多用户 server 上叠加功能。
- **假设**：一个服务进程管理多个数据库文件，符合首个 server 使用场景，协议中带数据库名可以避免后续破坏。验证方式：用最早的真实部署/客户端检查数据库选择、跨库权限和备份路径。假设不成立：在协议 v1 冻结前调整数据库命名、路由和认证粒度。
- **假设**：数据库/表/列级权限加基本审计足以支撑第一版多用户服务，行级安全不是早期阻塞项。验证方式：威胁模型评审和首批用户权限场景演练。假设不成立：在权限基础完成后单独立项行级安全，不提前扩散到所有执行器。
- **假设**：文件格式兼容策略（新二进制读旧代际、写当前代际、旧二进制拒绝新格式、向前升级）能支撑后续功能演进。验证方式：对每个声明支持的旧代际运行打开、查询、写入、恢复、完整性和 `dump`/`restore` 回归；做一次真实升级演练。假设不成立：更早冻结文件格式或调整版本/迁移方案。
- **假设**：窄公开门面能满足外部组件使用，内部模块无需稳定承诺。验证方式：用 `ewf` 或独立 Rust 宿主只依赖公开门面构建，并在 0.x 版本升级中记录破坏点。假设不成立：扩展正式公开 API 或提供兼容层，避免直接冻结内部模块。
- **假设**：远程多用户服务可基于自研协议、认证和 TLS 安全对外，且通过权限与文件操作限制不会暴露服务器本地文件。验证方式：先写威胁模型，再对认证、授权、`ATTACH`/文件操作、资源耗尽和错误信息做安全审查/渗透测试。假设不成立：限制为受控网络部署，或先补安全边界再开放远程访问。
- **假设**：现有 `RowCursor` 能支撑协议侧 NDJSON 流式结果而无需重写执行器。验证方式：用协议原型实现大结果逐行/逐批输出、客户端中途断开与取消测试。假设不成立：增加执行器到协议层的流式接口，并在协议合同里明确背压和失败语义。
- **假设**：全部功能分波次推进可在没有固定期限的情况下维持正确性和可维护性。验证方式：每个功能以合同、测试、文档和拒绝清单验收，检查阶段成果是否仍共用一套引擎语义。假设不成立：重新评估范围优先级，由用户决定缩减或延长范围，而不是让多个半成品入口并存。

## 查到的事实与来源

### 项目内事实（读取日期 2026-12-15）

- `Cargo.toml`：版本 0.2.0；`cli`、`network`、`crypto` 可选 feature；`rtsql` 二进制要求 `cli` feature；Tokio 为运行时依赖。
- `src/lib.rs`：公开 `cli`、`database`、`diagnostics`、`dump_restore`、`executor`、`network`、`parser`、`pipeline`、`plan_cache`、`result`、`storage`、`transaction`、`wal` 等模块，并重导出 `DumpOutput`、`ColumnConstraint`、`ColumnDef`、`ColumnType`、`PhysicalPlan`、`Value`、`parse_sql`、`PlanBuilder`、`PlanError`、`ColumnMeta`、`RowCursor`、`SqlError`、`SqlOutcome`。
- `src/database.rs`：提供异步 `open` 家族、`execute_sql`、`execute_with_params`、`open_rows`、`begin`/`commit`/`rollback`、`execute_in_tx`、`prepare`、`checkpoint`、`backup_to`、`dump_sql`/`restore_sql`、`register_operation` 等入口；`backup_to` 文档说明停写窗口与副本验证。
- `src/network/handler.rs`：`SqlHandler::execute` 和 `execute_for_pg` 每次请求调用 `Database::execute_sql`；未见每连接事务会话或用户身份。
- `src/network/server.rs`：`Server` 持有 `Arc<Database>`、`Semaphore` 和停机令牌；每个连接创建一个 `PgConnectionHandler`；连接任务在停机时统一 abort 收割。
- `src/cli/serve.rs`：`serve` 只接收一个 `--db`、`--listen`、`--max-connections` 等参数，并打开一个数据库。
- `src/network/pg_protocol.rs`：Startup 阶段对 SSLRequest/GSSENCRequest 回 `'N'`；随后发送 `AuthenticationOk`；CancelRequest 直接按关闭连接处理。
- `src/transaction/session.rs`：`TransactionSession` 是会话内显式事务状态，注释说明 CLI 每次 `run_sql` 调用创建一个；支持 `begin`/`commit`/`rollback`。
- `src/result.rs`：`RowCursor` 注释说明按批向根执行器拉取；`value_to_json` 将 `NaN`/`Inf` 映射为 `null`，`Date`/`Timestamp` 转为格式化字符串，`Decimal`/`Blob` 转为字符串，`Bool`/`Int`/`String`/`Null` 原样。
- `src/parser/planner/ddl_dml.rs:3417`、`:3435`：分别拒绝 `DISABLE ROW LEVEL SECURITY` 与 `ENABLE ROW LEVEL SECURITY`。本次检索未见用户、角色、GRANT/REVOKE 语句实现。
- `.agents/issues/ISS85-default-isolation-auto-commit-concurrent-row-write.md`（Status: open）：默认隔离级别下并发 auto-commit 写同一行的丢失更新、`Key not found`、重复可见主键行记录。
- `.agents/issues/ISS86-group-commit-commit-by-id-tx-versions-leak.md`（Status: open）：组提交成员路径 `commit_by_id` 移出活跃集后不清 `tx_versions`。
- `.agents/issues/ISS70-no-serializable-isolation-level.md`（Status: open）：缺少 serializable 隔离级别。
- `.agents/docs/milestones/MS68-serializable-isolation.md`（Status: ready）：可串行化隔离级别目标与退出标准。
- `.agents/docs/milestones/MS67-recursive-query.md`（Status: completed，2026-12-14）：`WITH RECURSIVE` 与外键 `MATCH` 点名拒绝已交付。
- `.agents/memory/improvements/I102-wal-segmentation.md`、`I110-triggers.md`、`I113-user-defined-syntax.md`、`I114-cross-process-multi-writer.md`：WAL 分段、触发器、用户自定义语法、跨进程多写者仍为候选方向。
- `README.md`：Known limitations 写明无 CI、打包发布、`cargo install` 发布和 man 页；无多用户角色模型或远程访问控制；serializable 未提供；旧版二进制无法打开带 v2 配对锚的新库；`serve` 不执行客户端认证，也不支持 TLS。
- `src/result.rs` 与 `.agents/docs/SNAPSHOT.md`：文件族为 `<db>.db`、`<db>.wal`、`<db>.checkpoint`，文件头与目录代际有版本/代际划分。
- `examples/`：仅 `bench_minimal.rs` 一个基准示例。
- 工作区统计（2026-12-15）：`src/` 下 Rust 源码约 94,175 行；`tests/*.rs` 共 201 个文件。

### SQLite

- 是什么：Serverless、单文件、嵌入式关系数据库，同时提供库和命令行工具。
- 怎么做的：通过嵌入式库集成，应用直接访问数据库文件，不依赖独立数据库服务进程。
- 对当前判断的启发：它证明“库 + CLI + 单文件”可以作为长期形态；RTsql 选择自研 server 和多入口时，需要明确的协议和兼容合同，不能依赖外部生态自动提供入口。
- 来源：https://sqlite.org/about.html，查询日期 2026-12-15，查询词 `site:sqlite.org about SQLite embedded database serverless single file`。

### SQLite Encryption Extension（SEE）

- 是什么：SQLite 官方付费加密扩展，永久源码许可证报价 2000 美元。
- 怎么做的：在 SQLite 核心之外提供商业加密扩展产品。
- 对当前判断的启发：RTsql 内置页面加密相对原版 SQLite 是一项可说明的差异；但加密只是静态机密性，不能替代远程多用户服务的登录认证和权限模型。
- 来源：https://sqlite.org/purchase/see，查询日期 2026-12-15，查询词 `SQLite encryption extension SEE official cost license`。

### DuckDB

- 是什么：进程内分析数据库，强调无需安装服务的嵌入式使用方式。
- 怎么做的：以分析型负载为边界，提供单进程/嵌入式 SQL 分析能力，并与 SQLite 的嵌入式易用性作对照。
- 对当前判断的启发：清晰的能力边界和负载定位有助于外部开发者理解“该用它做什么”；RTsql 虽然最终功能全量，也需要把 API、协议、格式和负载能力合同写清楚。
- 来源：https://duckdb.org/why_duckdb，查询日期 2026-12-15，查询词 `site:duckdb.org in-process analytical database SQLite comparison`。

## 没聊透的问题

- 协议接口形态：采用资源式 HTTP 路径还是统一操作入口；请求/响应字段；批量语句、参数绑定、预编译语句、查询取消接口和协议版本协商的具体格式。
- 结果 JSON/NDJSON 的类型合同：列类型元数据、`DECIMAL`/`BLOB` 的文本或编码形式、日期/时间戳格式、`NaN`/`Inf` 与真实 `NULL` 的区分、超大结果的分页/背压。
- 认证与令牌细节：密码哈希算法、令牌有效期与撤销、刷新机制、管理员初始化方式、失败尝试限制、审计事件字段和日志脱敏。
- 权限模型细节：对象层级、权限名称、角色继承、默认权限、`ATTACH` 与其他数据库的访问授权、管理员和普通用户对本地文件操作的限制方式。
- 多库服务细节：一个进程内多个数据库的命名、默认数据库、跨库事务和权限、`CREATE DATABASE`/`DROP DATABASE` 语义，以及服务端启动时数据库注册/发现方式。
- 事务与会话参数：事务 ID 生命周期、TTL/空闲超时默认值、最大事务时长、提交/回滚幂等记录的保留时间、断连与流式输出中断时的具体行为、取消与提交竞态的边界。
- 文件格式细节：旧代际的声明支持范围、升级前备份策略、降级/迁移入口、在线备份窗口对大库的时长影响、是否需要在 checkpoint/备份期间限制请求。
- 功能细节：触发器的持久化与每次打开注册取舍及与加密库的结合；用户自定义语法的错误分类与安全威胁模型；跨进程多写者（`I114`）的并发/恢复协议；复制/HA 的目标、RPO/RTO 与实现前提。
- 库公开门面的精确符号清单和 feature 组合；是否保留 PG 协议代码作为可选 feature 还是彻底清理；示例和 API 文档的首批内容。
- 性能目标与基准基线：目标吞吐、延迟、内存和二进制体积；HTTP/JSON 可接受的额外开销阈值；是否长期保留与 SQLite/`rusqlite` 的公开对比基准。
- 安全验证方式：威胁模型覆盖范围、是否需要外部安全审查/渗透测试、审计与合规的最低要求（取决于未来是否有人部署远程服务）。
- 分发与发布虽然已决定后置，但未来版本号、协议版本、文件格式版本的发布策略和升级支持窗口尚未讨论。
