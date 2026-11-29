# Iteration 002 / Cycle 000: serve 入口、优雅停机与文档

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T6, T7, T8, T9
- Inherited scope: 需求 R1、R2、R3、R10 与场景 S14–S18、S19（`proposal.md`）；设计 D8、D9、D10、D14、D15（`design.md`）；A1–A5、A8、A10 默认假设；change 级硬约束——`proposal.md`「明确不做」全表（不以真实 psql 验收、不做认证与多用户、不做服务连接上的附加库会话与跨库查询、不做跨文件一次提交、不更换 Simple/JSON 协议行为、不新增服务进程性能观察出口）；可归因质量门（D14）；验证分级（D15/A10：两批真实 TCP 在同一 change 内，split signal 不触发）；测试串行（M19）。
- Excluded scope: 认证与多用户、附加库会话、显式事务、并发扩容（多库句柄/多 writer）、二进制格式、SSL/TLS、REPL、跨文件提交（MS60）；Iteration 000/001 已验收面的重调查与重验证（协议面、ISS45 修复——Starting point 沿用）；runbook/issue/M/I 写入（Recorder/Maintainer 职责）。

**Objective**

`rtsql serve` 二进制入口可用并经 spawn 真实 TCP 验收（A10）：打开选项与失败退出码矩阵（S14）、信号优雅停机——打开阶段 143/130、运行阶段 drain + close（checkpoint）+ exit 0（S15）、进行中语句取消（S16）、`--max-connections` 限流排队（S17）、并发连接写与 Extended Query 全链经 serve 进程（S18）。文档与 `--help` 反映 serve（S19）。受影响回归集全绿。本 Iteration 完成后 MS59 全范围落地。

**Investigation Facts**

- Starting point: 分支 `changes/ms59-network-service-session` @ `1a201aa`，工作树干净。Linux x86_64（WSL2），cargo/rustc 1.99.1；构建一律 `-j 2`，测试一律 `-- --test-threads=1`（M19）。
  已接受结论沿用（Iteration 000 最终 Act Response @ `e060d16`、Review accepted @ `5957001`；Iteration 001 最终 Act Response @ `4cefba7`、Review accepted @ `1a201aa`，2026-11-28 当次真实运行，产品代码与当前 HEAD 相同，覆盖未变化）：lib+bins 540 passed / 0 failed / 1 ignored；network 批 `pg_extended_test` 7 / `pg_messages_test` 14 / `pg_protocol_test` 11 / `pg_integration_test` 6 / `connection_limit_test` 3 / `network_protocol_test` 5 全 0 failed；clippy all-targets 退出码 0（`pipeline.rs:301` 基线 1 条）；fmt 基线 `cli/mod.rs` 3、`database.rs` 2、`pipeline.rs` 0、`network/*.rs` 0、`placeholder.rs` 0；`cli_test` 162 passed / 2 ignored / 131.76s（@ `8dd3bb0` 基点当次实测；000/001 的改动面不含 `src/cli/` 与 `tests/cli_test.rs`，只读 git 核对，结论对当前 HEAD 沿用合法）。本 Iteration 新涉及的 serve 面代码（`server.rs`、`cli/mod.rs`、`session.rs`）在上述结论产生后未变化，沿用合法；GREEN 后按 Verification 表重跑受影响批。

- Current-State Evidence（全部逐文件实读，行号对应 `1a201aa`）：

**Server 现状与 drain 缺口（T6）**

1. `src/network/server.rs`（67 行，全文实读）：`run(self) -> Result<(), NetworkError>`（:31）——`TcpListener::bind(self.addr).await?`（:32，失败以 `NetworkError::Io` 上抛）→ `println!("Server listening on {}", self.addr)`（:33，stdout）→ loop `tokio::select!`：accept 成功 → `set_nodelay(true)` → `PgConnectionHandler::new(self.database.clone())`（:46）→ `tokio::spawn`（:50，**detached**）——任务内 `sem.acquire_owned().await.expect("semaphore closed")`（:51）后 `handler.handle(stream)`（:52），错误 `eprintln!("Connection error from {addr}: {e}")`；`shutdown.cancelled()` 分支 `println!("Server shutting down")` 后 break（:58–61）→ 返回 `Ok(())`。**停机只 break accept 循环，活动连接任务不被等待**（drain 缺口 = T6 目标）。
2. permit 在连接任务内获取（:51）——排队语义（超限连接 TCP 层挂起等待、不被拒绝）由任务存活保证；connection_limit_test 3 例（端口 15440–15442）是该语义的既有见证。
3. `shutdown_token()`（:27）克隆 `CancellationToken`；`run(self)` **消费 self**——serve 编排必须先取 token 再把 server 移入 run。
4. **编排并发边界**：若 serve 的 select 直接持有 `server.run()` 的 future，信号分支结束后该 future 被 drop——run 内部的 drain 永不执行。正确形态：`let token = server.shutdown_token();` → `let run_handle = tokio::spawn(server.run());` → select 三分支（`&mut run_handle` 完成 / 两信号分支：cancel 后 `run_handle.await` **等待 drain 完成后才 close**）。这是执行依据（见 Implementation Guidance），不是 Act 自由选择。
5. `NetworkError::Io` 的 Display 为 `IO error: {0}`（`src/network/error.rs:8`）——`std::io::Error` 文案（如 `Address already in use (os error 98)`）**不含请求地址**。R1「bind 失败 exit 1 点名地址」由 serve.rs 编排层格式化文案实现（io 原文保留）。

**CLI 分派面现状（T7）**

6. `CliArgs`（`src/cli/mod.rs:104`）global flags：`format`/`key`/`password_file`/`busy_timeout`/`readonly`——serve 子命令自动继承；`Command` 子命令枚举（:140–230）无 serve。
7. `execute_command`（:357）顶部集中校验自动覆盖新子命令：空钥（:362）、`RTSQL_BUSY_TIMEOUT`（:371）、`RTSQL_WAL_CHECKPOINT_BYTES`（:383）、`RTSQL_QUERY_MEMORY_BYTES`（:388）、`:memory:` 生命周期拒绝（:397，经 `lifecycle_db_target`）、`--readonly` 子命令拒绝（:407，`args.readonly && args.command.is_some()`——**serve 作为子命令自动被覆盖**）、口令解析 `_ =>` 分支（:428 → `resolve_password` :537——serve 落此分支获得 `--key`/`--password-file`/`RTSQL_KEY` 通道）。
8. `lifecycle_db_target`（:655）：`:memory:` 拒绝名单 = New/Schema/Dump/Restore/Delete/Checkpoint/Check/Key——**Serve 加入该名单**（A5：`:memory:` exit 2）。
9. cfg 守卫先例：`dispatch_key` 双形态（:493–513）——cfg(crypto) 真实现、cfg(not(crypto)) 返回 `ExitStatus::General("encryption is not available in this build")`；`#[cfg(feature = "crypto")] mod key_cache;`（:3–4）模块声明门控先例——serve 分派臂与 `mod serve;` 同型用 cfg(network)（`Command::Serve` 变体本身不带 cfg——枚举变体的 cfg 会破坏 exhaustive match，分派臂内门控）。
10. no-network 组合是既有维护面：runbook `feature-gate-test-surface-anchoring.md` C1（`--no-default-features --features cli,crypto`，构建门 + lib 431 passed + clippy -D warnings）。clippy all-targets（默认组合含 network）不覆盖 cfg(not(network)) 分支——T7 的 cfg 守卫需 no-network check 验证编译闭合。
11. `resolve_main_db_path`（:738）：`:memory:` 特判 → `resolve::resolve_db_path` → 存在性检查（缺失 exit 1 指引 `rtsql new`，:760–764）——S14 打开失败矩阵的解析面。
12. `open_with_env`（:932）：open 与 `aborted` future select（:949–955）→ `open_error_status`（:880：`DatabaseLocked` → Locked 4 / `InvalidKey` → InvalidKey 5 / other → General 1）→ WAL 水位与查询内存 env 应用（:961/:968）——serve 复用，`aborted` 由 serve.rs 提供且签名已要求（:938）。
13. `finish`（:978）：close 失败且原 status Success → `General("close failed: …")`（exit 1，:1002–1003）、Signaled 保留（:1004–1007）、其他保留——D10「close 失败原本成功 exit 1」复用既有映射；serve 无 ATTACH（`AttachSession::default()`）。
14. `ExitStatus`（:46）：Success 0 / General 1 / Usage 2 / Sql 3 / Locked 4 / InvalidKey 5 / Signaled = 128+signum 无 stderr 消息（:44–45/:62）；`render_error`（:333）经 `run()` 终态渲染输出错误文案——serve 的 Usage/General 文案直接可见。
15. `open_main_or_attach`（:859）：crypto → `key_cache::open_database`、非 crypto → `Database::open_with_lock_wait`（读写）/ `open_readonly_with_lock_wait`——serve 读写打开（readonly=false），无只读路径（`--readonly` 被子命令守卫拒绝）。

**信号先例（T8）**

16. `src/cli/session.rs`：`SignalKind { Interrupt, Terminate }`（:69）、`SignalSource` trait（:80，`wait(&mut self)`）、`OsSignalSource`（:84）、`os_signal(kind)`（:110，注册失败 → `NeverSignal` 永不触发，默认处置仍在）。
17. `execute_session_command`（`cli/mod.rs:774`）先例：**一对持久信号源先于 open 创建、贯穿打开与运行两阶段**（:787–796——`os_signal` 两次构造，open_with_env 的 aborted select `sigterm.wait() ⇒ Signaled(15)` / `sigint.wait() ⇒ Signaled(2)`，循环共用同一对流）。D10 指定的 serve 形态即此。
18. `sigint_future`/`sigterm_future` 工厂（:837/:848，构造期安装，MS25 T11 先例）是 `execute_command_inner_mode` 的形态；serve 用 os_signal 持久源（17 的形态，一对贯穿）。
19. `src/main.rs`：`#[tokio::main]`（默认 multi_thread runtime）——`tokio::spawn(server.run())` 可行。
20. `tests/cli_test.rs` 信号先例：`spawn_cli`（:33——`CARGO_BIN_EXE_rtsql` + TempDir CWD + `RTSQL_HOME` + `env_remove("RTSQL_KEY")` + piped stdio）、`wait_cli`（:71——60s try_wait 轮询 + 收集 stdout/stderr/exit code）、`libc::kill(child.id(), SIGINT/SIGTERM)`、打开阶段锚定「子进程已持主文件锁」try_lock WouldBlock 轮询（:827–847）、SIGKILL 守护用例（:884）、`assert_row_count_intact`（JSON rows 重开验证，:780）。S15/S16 的 spawn + kill + 退出码 + 重开验证全链先例齐备。
21. `tests/database_file_lock_test.rs:116` `holder.try_lock()`（std File flock）持锁先例——S14 locked exit 4 夹具与 S15 打开阶段锚定。

**库句柄与 close（R2）**

22. `Database::close()`（`src/database.rs:1122`）= `checkpoint_under_session_gate()` + WAL shutdown——R2「close()（checkpoint）后 exit 0」的库面；`Database::open` 家族（:273–360）serve 经 open_with_env 间接消费（12）。

**统一诊断适用面**

23. `src/diagnostics.rs`（MS44 门面）+ `Database::set_diagnostics`（`database.rs:979`）——CLI 消费面在会话 `.diagnostics` 命令（`session.rs:667–678`），诊断渲染经会话输出，无独立出口。网络层现状零诊断接入。本 Iteration 不新增诊断配置面与输出——serve 进程沿用统一诊断为唯一性能观察出口（change 硬约束），网络层保持零接入。

**测试先例与端口**

24. 端口占用图（tests/ 全目录 grep）：`pg_integration_test` 15433–15436/15439、`connection_limit_test` 15440–15442、`pg_extended_test` 15533–15539（文件头 :17 声明）——`tests/serve_test.rs` 用 **15633 段**（design D15 既定），全仓 grep 无冲突。
25. `tests/connection_limit_test.rs`：`build_startup`（3.0 StartupMessage 构造）与 `try_handshake`（2s timeout 读响应）——serve_test 的 TCP 握手参照形态。
26. `tests/statement_cancellation_test.rs`（:677–716）：「语句 future 被放弃（**丢弃与超时在库入口是同一类事件**）」的取消合同当次见证——夹具形态为毫秒级推进、秒级完成的大表 SQL；S16 的引擎合同依据与夹具参照。
27. `tests/crypto_off_build_test.rs`：`#![cfg(not(feature = "crypto"))]` 文件级门控先例（关闭组合测试形态）。
28. README.md / README.zh-CN.md `grep -c 'rtsql serve'` = 0（T9 RED 基线，实读核实）；`rtsql-docs/SKILL.md` 在仓库内（T9 目标）。

**S16 夹具构造注记（Plan 构造细化，验收边界不变）**

S16 场景的「等锁的写语句（另一句柄持有库文件排他锁）」在 serve 进程语境不可达——serve 开库已持排他锁（单写者合同），外部句柄无法再获排他锁。等价构造 = 执行中的慢 DML（26 的夹具形态：毫秒级推进、秒级完成）+ SIGTERM 窗口锚定；「提交完成未送达视为已提交」是取消合同的合法另一分支（A4），夹具规模使提交远晚于信号时点。S16 的可观察验收（该语句未提交、重开库不可见）不变——这是构造细化，不是场景缺口。

**Code and Critical Path**

serve 生命周期一条线：`rtsql serve <db> --listen <addr>` → `execute_command` 顶部校验（既有，自动覆盖）→ `lifecycle_db_target` `:memory:` 拒绝（T7 加 Serve）→ 口令解析（`_ =>`）→ **Serve 分派臂**（cfg network；T7 新增）→ `serve::run_serve(db, listen, max_connections, password, lock_wait)` → `resolve_main_db_path`（存在性/`:memory:`）→ `open_with_env(aborted = 信号 select)`（失败 → `open_error_status` 退出码矩阵）→ `Server::new(addr, Arc<Database>, max_connections)` → 取 `shutdown_token()` → `spawn(server.run())` → select { run 完成 / SIGINT / SIGTERM → `token.cancel()` + `run_handle.await`（T6 的 JoinSet drain 在 run 内完成）} → `finish(db, AttachSession::default(), Success)`（close = checkpoint；close 失败 → General 1）→ exit 0（A3）。
T6 的 drain 在 `Server::run` 内：cancelled 分支 break 后 `JoinSet::abort_all()` + 逐个 join 收割 → `Ok(())`——abort = 连接任务（含在途语句 future 与排队中的 acquire）被丢弃 = 引擎取消事件（提交前取消不提交）。
bind 失败：run 返回 `Err(NetworkError::Io(e))` → run_serve 映射 `General`（文案点名地址 + io 原文）exit 1。

**Implementation Guidance**

- 顺序：T6（server.rs drain）先行——T8 的运行阶段验收依赖 drain 语义；T7 依赖 T6（停机是 serve 行为的一部分）；T8 依赖 T7；T9 文档依赖前三者行为定型。每任务先建测试观察 RED。
- serve 编排形态（T8 并发边界执行依据）：信号分支体内 `token.cancel()` 后 `run_handle.await`（select 分支体不在 poll 内，允许 await）——**select 直接持有 run future 的形态会 drop drain，禁止**；run_handle 完成分支用 `result = &mut run_handle`（不消费 handle，信号分支仍可 await）。
- T7 阶段的 run_serve：`aborted` future 用 `std::future::pending::<ExitStatus>()`（信号接线属 T8）；运行阶段 `server.run().await` 阻塞（无信号分支）。T8 主 RED 的现状即此形态：SIGTERM 默认处置 → 143 ≠ 0。
- T8 的打开阶段用例是**重构分支**：T7 现状（pending aborted）下 SIGTERM 默认处置同为 143（改前 GREEN）；接线后映射路径仍 143（改后 GREEN）；断言 WAL 未 close 锚定「打开阶段信号走无 close 分支」（cli_test :836–847 观测物形态）。运行阶段用例（exit 0）是行为变更分支（RED→GREEN）。
- T6 的 JoinSet 用 `tokio::task::JoinSet<()>`：`tokio::spawn` 换 `join_set.spawn(...)`（任务已 'static：owns handler/stream/permit）；cancelled 分支 break 后 `abort_all()` + `while join_next().await.is_some() {}` 收割；accept 错误分支（`result?`）保持现状 Err 上抛（Forbidden）。
- bind 失败文案：serve.rs 编排层 `ExitStatus::General`，文案含 `{addr}` 与 io 错误原文（`{e}`）——具体措辞留给 Act（非实质）。
- `--listen` 用 String 参数 + `SocketAddr::from_str` 代码侧解析（D8：失败 exit 2 点名），不用 clap 内建 SocketAddr value_parser（clap usage 文案不回显参数值点名，与项目代码侧校验纪律不同型——`RTSQL_BUSY_TIMEOUT` 先例）。
- T7 的 no-network 门控：`Command::Serve` 变体不带 cfg（避免 exhaustive match 破坏），分派臂内 `#[cfg(feature = "network")]` 真实现 + `#[cfg(not(feature = "network"))]` 文案臂（dispatch_key 先例形态）；`serve.rs` 经 `#[cfg(feature = "network")] mod serve;` 声明门控。
- 修改过的既有文件里基线已有的 fmt 差异保持不动（`cli/mod.rs` 3 处、`database.rs` 2 处），不对整个文件跑格式化；新写行按 rustfmt 风格，不增加所在文件差异位置数；新文件（`serve.rs`、`serve_test.rs`）fmt 0。基线上已有的 clippy 诊断（`pipeline.rs:301`）不顺手修。
- T9 文档形态参照既有子命令条目（如 checkpoint）的段落结构；文档只描述已实现行为（监听/停机/限流/打开选项），不承诺 SSL、认证、psql 兼容。
- serve_test 复用 spawn/等待形态参照 cli_test 的 `spawn_cli`/`wait_cli` 与 connection_limit_test 的 `build_startup`/`try_handshake`（各文件内独立实现，不跨测试文件引用）。

**Task Definitions**

### T6: Server 优雅停机 drain

- Requirement/Scenario: R2、R3 / S15、S16（服务端面）、S17（排队保持）
- Depends on: None（Iteration 000 已 accepted 的 server 接线为现状起点）
- Targets: `src/network/server.rs::Server::run`（连接任务收集改 `JoinSet`，cancelled 分支 abort_all + join 收割后返回）
- Current behavior: 停机只 break accept 循环（`server.rs:58–61`）即返回 `Ok(())`；活动连接任务 detached（:50），停机后在后台继续跑完，socket 不关闭（客户端读挂起）。
- Required behavior: shutdown cancelled → break accept 循环 → `abort_all()` 全部连接任务（含排队中 acquire 的任务——排队 socket 关闭是停机语义的一部分，A4）→ 逐个 join 收割 → run 返回 `Ok(())`。**run 返回后全部活动与排队连接的 socket 已关闭（客户端读得 EOF）**。abort 丢弃语句 future = 引擎取消事件（提交前取消不提交；提交完成未送达视为已提交——引擎取消合同，statement_cancellation_test 见证「丢弃与超时在库入口是同一类事件」）。accept 正常路径、Semaphore 排队语义、stdout 两行输出不变。
- Preserve: `Server::new` / `shutdown_token()` 签名与语义；bind 失败路径（Err 上抛）；accept 成功路径的任务构造与 permit 获取时序（排队语义）；`Server listening on` / `Server shutting down` 两行输出；`connection_limit_test` 3 例断言；`PgConnectionHandler` / `ExtendedSession` 零触碰。
- Forbidden: accept 错误路径（`result?`）的语义变化；`Server` 公开 API/字段变化；连接循环与协议面（Iteration 000 已验收）；Simple 路径；库执行语义与取消通道新增（abort 即取消事件，D9 裁定）。
- First test: `tests/pg_extended_test.rs::shutdown_aborts_active_connections`（端口 15540；文件头端口段声明「15533–15539」→「15533–15540」一行修订——测试文件文档行修订，001 先例）：lib Server（文件内既有 `start_test_server` 形态，`tokio::spawn(server.run())` 得 handle）→ 客户端 A 连接并完成握手 → `token.cancel()` → `handle.await` 得 run 返回 → A `read` 在 2s timeout 内得 EOF（`Ok(0)`）。先写观察 RED：现状 run 在 cancel 后立即返回，A 的 socket 未关——read 挂起至 timeout，断言失败。命令 `cargo test -j 2 --test pg_extended_test -- --test-threads=1`。
- GREEN condition: 同命令 8 passed / 0 failed（基线 7 + 新增 1）；`cargo test -j 2 --test connection_limit_test -- --test-threads=1` 3 passed / 0 failed（排队语义见证）。
- Verification: 见 Verification 表 T6 行。
- Stop when: JoinSet 收集需要改 `PgConnectionHandler` 签名或 `Server` 公开 API；abort 语义需要库面新增取消通道才能满足断言（超出 D9 裁定）；`connection_limit_test` 失败（排队语义被破坏）。

### T7: `rtsql serve` 子命令面

- Requirement/Scenario: R1 / S14
- Depends on: T4（Iteration 000 accepted，现状起点）、T6
- Targets: `src/cli/mod.rs` 的 `Command::Serve` 变体（`db: String` + `listen: Option<String>` + `max_connections: Option<usize>`——字段形态非实质）、`lifecycle_db_target`（加 Serve）、execute_command 分派臂的 Serve 臂（cfg(network) 真实现 + not(network) 文案臂）、`#[cfg(feature = "network")] mod serve;` 登记；新文件 `src/cli/serve.rs::run_serve`（骨架：`resolve_main_db_path` → 参数校验（listen from_str / max-connections > 0）→ `open_with_env`（aborted = pending）→ `Server::new` → 取 token → spawn(run) → **await run 完成** → Err 映射（点名地址）→ `finish` 返回 ExitStatus）
- Current behavior: 无 serve 子命令——`rtsql serve app --listen …` 的 `--listen` 为未知 flag，clap usage 错误 exit 2；`rtsql serve app`（无未知 flag）落主命令臂按裸名解析（`serve` 库不存在 exit 1）。
- Required behavior: D8 全文——serve 启动常驻服务：bind 成功后端口可连、3.0 握手成功、`Q` 查询正常（S14 正路径）；`--listen` 缺省 `127.0.0.1:5432`（A1）、非法（from_str 失败）`ExitStatus::Usage` exit 2 点名（回显非法值）；`--max-connections` 缺省 16（A2）、0 → Usage exit 2 点名；`:memory:` exit 2（lifecycle 名单文案不变）；`--readonly` 既有子命令拒绝文案 exit 2（:407 自动）；库不存在 exit 1 指引 `rtsql new`；错钥 exit 5；被独占锁 exit 4；bind 失败 exit 1 文案点名地址（编排层格式化，io 错误原文保留）；`--key`/`--password-file`/`RTSQL_KEY`、`--busy-timeout`/`RTSQL_BUSY_TIMEOUT`、WAL/查询内存 env 经既有单点自动生效；无 network 构建分派臂返回 `ExitStatus::General("network is not available in this build")`（dispatch_key 文案形态）。
- Preserve: `execute_command` 顶部校验序列与既有文案零变化；`lifecycle_db_target` 既有条目与 `:memory:` 文案；口令解析 `_ =>` 分支；`open_with_env` / `open_error_status` / `finish` 的行为与退出码矩阵；`cli_test` 既有 162 例（help 断言为包含型，新增 Serve 变体不破坏）；既有子命令分派臂。
- Forbidden: `--listen`/`--max-connections` 之外的 serve 新 flag；认证/密钥通道新形态；`Server` 与网络层（T6 范围外）；诊断配置面；`open_with_env`/`finish` 签名或行为变化。
- First test: `tests/serve_test.rs`（新文件，`#![cfg(feature = "network")]`，spawn 二进制 + 15633 段端口声明写文件头）的 `serve_starts_and_accepts_pg_handshake`：fixture（`rtsql new app` 先例）→ spawn `serve app --listen 127.0.0.1:15633` → TCP connect → 3.0 握手（AuthenticationOk…ReadyForQuery）→ `Q` `SELECT 1` → 读 RFQ → **SIGKILL** 停机（T7 阶段无信号接线，兜底纪律；用例不断言数据）。先写观察 RED：现状 `--listen` 未知 flag clap exit 2，握手步骤不可达。同文件 S14 矩阵用例同批先写观察 RED（各矩阵项的现状行为与期望不符）、实现后 GREEN：`serve_rejects_missing_db_exit_1`、`serve_rejects_wrong_key_exit_5`（加密库 fixture，错钥）、`serve_rejects_locked_db_exit_4`（holder try_lock 先例）、`serve_rejects_memory_db_exit_2`、`serve_rejects_zero_max_connections_exit_2`、`serve_rejects_invalid_listen_exit_2`、`serve_rejects_readonly_exit_2`、`serve_bind_failure_exit_1_names_address`（先占用端口——bind listener 持有，再 spawn serve 同地址——断言 exit 1 + 文案含该地址）。
- GREEN condition: 同命令全部 S14 用例 GREEN；no-network check（Verification 表）退出码 0。
- Verification: 见 Verification 表 T7 行（含 no-network check）。
- Stop when: 打开失败矩阵需要改 `open_with_env`/`open_error_status` 才能满足（复用判断有误）；`:memory:`/`--readonly` 守卫在 serve 上不可达（调查有误）；no-network 构建在 cli 面编译失败且修复需要触碰 network 层；加密库 fixture 形态无法在测试内建立（参照 `encryption_test` 先例仍不可行——调查问题返回 Plan）。

### T8: serve 信号接线与退出码

- Requirement/Scenario: R2 / S15、S16
- Depends on: T7
- Targets: `src/cli/serve.rs` 的信号接线——`session::os_signal` 一对持久源先于 open 创建贯穿两阶段（先例 :787–796）、`open_with_env` 的 aborted select（T7 的 pending 替换：sigterm → `Signaled(15)`、sigint → `Signaled(2)`）、运行阶段 select（编排形态见 Implementation Guidance）→ `token.cancel()` → `run_handle.await` → `finish(db, AttachSession::default(), …)`
- Current behavior: T7 骨架——打开阶段 aborted = pending（信号默认处置兜底终止）；运行阶段 run 阻塞无信号分支（SIGTERM 默认处置终止进程，退出码 143，无 drain、无 close）。
- Required behavior: D10——打开阶段 SIGINT/SIGTERM → `Signaled(2)`/`Signaled(15)`（130/143，无 close——与既有两阶段语义一致）；运行阶段 SIGINT/SIGTERM → `token.cancel()` → T6 drain（run 内 abort_all + join）→ `close()`（checkpoint）→ exit 0（Success，A3）；close 失败原本成功 → exit 1（finish 既有映射）；活动客户端连接被关闭（客户端读得 EOF）；输出含 shutting down 行（现状已有，S15 断言）；进行中语句按取消合同取消（S16）；二次信号不特判（既有纪律 kill -9 兜底）。
- Preserve: T7 的 S14 矩阵全部行为；T6 的 drain 语义与排队；exit 码映射既有面（finish/open_error_status/Signaled 渲染）；SIGKILL 默认处置（守护路径）；二次信号无特判（不新增逻辑）。
- Forbidden: 信号语义之外的退出码变化；二次信号特判逻辑；新信号种类（SIGHUP 等）；`Server` 公开 API 变化；库执行语义。
- First test: `tests/serve_test.rs` 的 `sigterm_graceful_shutdown_exits_zero`：spawn serve → 客户端连接完成握手 → SIGTERM → 进程 exit 0 + 客户端读 EOF + 输出含 shutting down + 重开库数据完好（`assert_row_count_intact` 形态）。先写观察 RED（T7 现状默认处置 143 ≠ 0，无 drain）。同批：`sigint_graceful_shutdown_exits_zero`（SIGINT → exit 0，S15 同型）；`sigterm_during_open_phase_maps_to_143`（holder try_lock 持库锁 → spawn serve → 轮询锚定打开阻塞窗口（cli_test :827–847 先例形态）→ SIGTERM → exit 143 + WAL 未 close）——**重构分支守护用例：T7 现状下默认处置同为 143（改前 GREEN），接线后映射路径仍 143（改后 GREEN）**；`sigint_during_open_phase_maps_to_130` 同型。
- GREEN condition: 运行阶段用例 RED→GREEN；打开阶段守护用例接线后 GREEN；`shutdown_cancels_in_flight_statement`（S16）GREEN；`cargo test -j 2 --test serve_test -- --test-threads=1` 全绿。
- Verification: 见 Verification 表 T8 行。
- Stop when: 信号分支等待 drain 完成需要改 `Server` 公开 API 或 run 签名（编排判断有误）；S16 断言在合理夹具下无法稳定满足（按三次失败规则停止回报，不盲试第四次）；close 退出码映射与 `finish` 现状矛盾（调查有误）。

### T9: 文档与 `--help`

- Requirement/Scenario: R10 / S19
- Depends on: T7、T8（serve 行为定型后写文档）
- Targets: `README.md`、`README.zh-CN.md`、`rtsql-docs/SKILL.md`（serve 用法条目：监听地址、优雅停机信号、max-connections 限流、打开选项沿用）、`src/cli/mod.rs` 的 Serve 变体 clap 文档注释（about——T7 建定义，T9 补全/核对参数说明）
- Current behavior: README.md / README.zh-CN.md 无 serve（grep -c = 0 实证）；`rtsql serve --help` 输出 T7 的 clap 定义。
- Required behavior: S19——三文档有 `rtsql serve` 用法（监听、停机、限流、打开选项）；`serve --help` 说明 `--listen`/`--max-connections` 与停机信号。
- Preserve: 既有文档段落与既有命令条目零破坏；`--help` 既有条目不变（cli_test 包含型断言不破坏）。
- Forbidden: 文档承诺超出已实现行为（SSL、认证、psql 兼容、psql 验收表述）；修改既有命令条目正文。
- First test: `grep -c 'rtsql serve' README.md` 当前 0（RED 已实证）→ 写文档后 ≥ 1；`tests/serve_test.rs::serve_help_documents_flags`（spawn `rtsql serve --help` → exit 0 + 输出含 `--listen`、`--max-connections` 与停机信号说明）——随 T7 clap 定义出现后断言（守护用例；about 缺条目时 RED 补全）。纯文档行为无从建立先行测试（公共规则 › 轻量工作），RED 由 grep 计数建立。
- GREEN condition: 三文档 grep ≥ 1；`serve_help_documents_flags` GREEN；`cargo test -j 2 --test serve_test -- --test-threads=1` 全绿。
- Verification: 见 Verification 表 T9 行。
- Stop when: 文档无法在不承诺未实现行为的前提下描述 serve（范围问题，返回 Plan）。

**Invariants**

- 既有网络行为零变化：Simple 'Q' 响应字节逐字节不变（`pg_integration_test` / `pg_protocol_test` 见证）、Extended Query 全消息面（`pg_extended_test` 7 例 + `pg_extended.rs` 模块 23 单元）、启动协商（S2/S3）、限流排队（`connection_limit_test` 3 例）。T6 只改停机分支。
- Iteration 001 的 ISS45 修复零回退（S20 用例 `simple_query_bool_column_returns_t_f_over_tcp` 继续 GREEN）。
- CLI 既有面零变化：`cli_test` 基线 162 passed / 2 ignored 全绿；`execute_command` 校验序列、口令解析、`open_with_env`/`finish` 行为与退出码矩阵零变化。
- 退出码纪律：Usage 2 / General 1 / Locked 4 / InvalidKey 5 / Signaled 128+signum / 停机成功 0（A3）。
- 统一诊断是唯一性能观察出口——serve 进程不新增诊断配置面与输出；网络层保持零诊断接入（调查事实 23）。
- 每连接一个任务、共用 `Arc<Database>`、Semaphore 排队限流不变（T6 重构不改排队时序与 permit 获取点）。
- 引擎单写者合同不变：serve 读写打开持排他锁、语句经引擎串行写——本 Iteration 不改变引擎任何并发合同（proposal 硬约束；调查事实 22 只复用 close 的 checkpoint）。
- M13（异步执行原则）、M15（命名）、M19（测试串行）不变；不引入身份证明机制或判定层——spawn + kill + exit code + 真实 TCP 读全为真实入口观察，无 run-id/manifest/时间证明。

**Acceptance**

1. S14 全矩阵：serve 正路径（握手 + `Q` 查询响应）+ 库不存在 exit 1 / 错钥 exit 5 / 独占锁 exit 4 / `:memory:` exit 2 / `--max-connections 0` exit 2 / `--listen not-an-addr` exit 2 / `--readonly` exit 2 / bind 失败 exit 1 点名地址。映射 R1、T7、`tests/serve_test.rs` 矩阵用例（First test 所列 8 例）。
2. S15：运行阶段 SIGTERM/SIGINT → 活动连接关闭（客户端 EOF）、drain、close（checkpoint）、exit 0、输出含 shutting down、重开库数据完好；打开阶段 SIGTERM 143 / SIGINT 130（WAL 未 close）。映射 R2、T6、T8、serve_test 信号用例 + `pg_extended_test::shutdown_aborts_active_connections`。
3. S16：进行中写语句 SIGTERM → 该语句未提交、重开库不可见（引擎取消合同）。映射 R2、T6、T8、serve_test::shutdown_cancels_in_flight_statement。
4. S17：`--max-connections 1` 下第二连接的握手响应延迟到首连接断开后到达（TCP 层排队，不被拒绝）；`connection_limit_test` 继续 GREEN。映射 R3、T6、T7、serve_test::serve_max_connections_one_queues_second_handshake。
5. S18 + A10：spawn 二进制的 serve 进程上双连接交错 INSERT（都成功、行都在）与 Extended Query 批全链（Parse/Bind/Describe/Execute/Sync）可完成。映射 R3、R4、T7、serve_test::serve_extended_query_full_chain_and_concurrent_writes。
6. S19：README、README.zh-CN、rtsql-docs/SKILL.md 有 serve 用法；`serve --help` 说明参数与停机信号。映射 R10、T9。
7. 既有回归面：lib+bins 批、network 批（6 目标）、cli_test 批全绿；clippy all-targets 退出码 0；no-network check 退出码 0；D14 可归因质量门（fmt/clippy 不高于基线、新文件 0）。映射 Invariants、D14、D15。

**Verification**

全部命令串行执行（`-j 2` / `--test-threads=1`），在本 worktree 真实运行。

| 目的 | 命令 | 通过条件 |
|---|---|---|
| T6 RED | `cargo test -j 2 --test pg_extended_test -- --test-threads=1`（新增用例后） | `shutdown_aborts_active_connections` 失败（现状 run 返回后 A 未得 EOF），既有 7 例通过 |
| T6 GREEN | 同命令 | 8 passed / 0 failed |
| T6 排队见证 | `cargo test -j 2 --test connection_limit_test -- --test-threads=1` | 3 passed / 0 failed |
| T7/T8/T9 RED | `cargo test -j 2 --test serve_test -- --test-threads=1`（新增用例后） | S14/S15 用例失败（clap exit 2 / 默认处置 143 / 文档缺失项），守护用例按 Task Definition 形态（打开阶段 143/130 改前 GREEN） |
| serve_test GREEN | 同命令 | 全部 passed / 0 failed（S14 矩阵 + S15 信号 + S16 + S17 + S18 + help） |
| 库单元批 | `cargo test -j 2 --lib --bins -- --test-threads=1` | 退出码 0，failed 0（基线 540 passed / 1 ignored；T1–T3 未动，新增面不含 lib——总数应与基线一致或仅因测试新增增长） |
| network 批 | `cargo test -j 2 --test pg_extended_test --test pg_messages_test --test pg_protocol_test --test pg_integration_test --test connection_limit_test --test network_protocol_test -- --test-threads=1` | 退出码 0，各目标 failed 0（8/14/11/6/3/5） |
| cli 分派面回归 | `cargo test -j 2 --test cli_test -- --test-threads=1` | 退出码 0，failed 0（基线 162 passed / 2 ignored；时长约 132s） |
| 调用点闭合 | `cargo clippy -j 2 --offline --locked --all-targets --message-format=short` | 退出码 0 |
| no-network 门控 | `cargo check -j 2 --offline --locked --no-default-features --features cli,crypto --lib --bins` | 退出码 0（cfg(network) 守卫编译闭合，runbook C1 组合形态） |
| clippy 不新增 | 上条 clippy 输出接 `grep -E '^src/(network/server|cli/mod|cli/serve)\.'` | 所涉文件 0 条（`pipeline.rs:301` 基线 1 条不在 grep 面，保留） |
| fmt 不新增 | `rustfmt --check --edition 2021 src/network/server.rs src/cli/serve.rs tests/serve_test.rs tests/pg_extended_test.rs`；`cli/mod.rs` 差异位置数不高于基线 3 | 新文件 0；既有文件不高于基线 |
| 文档计数 | `grep -c 'rtsql serve' README.md README.zh-CN.md rtsql-docs/SKILL.md` | 各 ≥ 1（T9 RED 时为 0） |
| 残留检查 | `grep -rn 'TODO\|FIXME\|unimplemented' src/cli/serve.rs src/network/server.rs tests/serve_test.rs` | 无输出 |

**Gate 2 Readiness**

PASS（2026-11-28）。计划审查 11 项逐条通过：无 TBD/TODO（非实质选择全部留 Risks 且不涉及接口/错误语义）；无未批准裁剪（S14–S19 全覆盖；S16 的慢 DML 构造是构造细化——验收边界「未提交不可见」不变；`--listen` 缺省可连性不 spawn 验证系 S14 场景未要求，Notes 注明）；tasks/design/Cycle 一致（T6–T9 与 tasks.md 摘要、D8/D9/D10 逐条对应，目录名 `002-serve-entry` 沿 001 先例取 Map 标题英文核心）；Current-State Evidence 来自 `1a201aa` 逐文件实读（28 条调查事实）与 Iteration 000/001 Act Response 的当次基线运行（产品代码与 HEAD 相同，只读 git 核对 `git status`/`rev-parse`——工作树干净 @ `1a201aa`）；T6–T9 各含完整执行依据（RED/GREEN 形态、Preserve/Forbidden、Stop when）；调用者、影响范围与测试入口已定位（drain 缺口 `server.rs:58–61`、编排 drop-future 边界、分派臂 cfg 形态与 no-network 组合、S14 矩阵逐项、信号先例行号、端口占用图）；无关范围未触碰（Simple/JSON/库执行语义全部 Forbidden）；Iteration Map 覆盖全部任务且平衡审计沿用初次 Gate 2 结论（002 为单一内聚入口面结果，Map 未改动）；新 Act 只读公共规则与本 Cycle 即可建立第一个先行测试（T6 用例的 RED 形态、命令、端口齐备）；非实质未知项全部在 Risks；验证直接证明目标行为——serve_test 全部 spawn 二进制 + 真实 TCP + libc 信号 + exit code + 重开库文件（真实入口，A10），无身份证明机制与判定层；no-network check 是 T7 cfg 守卫触及的关闭组合编译门（受影响回归集成员），非验证辅助机制。

RTM 复核：R1 → T7、T8；R2 → T6、T8；R3 → T4（000）、T6；R10 → T9——无 Missing；无 Simplified（A1–A5/A8/A10 是需求定义的一部分）。Persisted Evidence 省略（none——四问核查：无 Acceptance 依赖 Act Response 之外的现场；全部验证命令可低成本重跑；缺失不阻止任何决定）。

批准来源：autopilot goal 注入——用户 goal「那就继续计划实施ms59吧」构成 MS59 / change `ms59-network-service-session` 范围内阶段推进的显式授权，本展开的 Gate 2 批准检查点视为已批准，检查标准不降低。SKIPPED（延续既有裁定，非新增）：仓库级 `cargo fmt --check` 与 deny clippy——基点既红，D14 可归因质量门替代（授权来源同 Iteration 000/001 Gate 2 的既有裁定）。无 BLOCKED。

**Risks and Notes**

- S16 夹具的窗口锚定：慢 DML 夹具（毫秒级推进、秒级完成，statement_cancellation_test 形态）使提交远晚于 SIGTERM 时点（启动后约 1s）；若环境抖动使提交先于信号，重开库断言失败属不稳定验证情形——按公共规则 › 验证 的一次复核条款处理并注明首跑结果。备选等价构造（若引擎写路径确认互斥排队）：连接 B 的 INSERT 在 A 的慢语句执行中排队（确定性未提交），断言 B 的行不可见——两构造验收同一 S16 结果，选择属非实质（夹具构造，不改变验收边界）。
- serve_test 规模：spawn 用例约 15 个（S14 矩阵 8 + 信号 4 + S16/S17/S18 + help），每例 spawn + 握手 + kill 秒级；与 cli_test（约 132s 基线）分列执行，预计增量 < 60s。
- `--listen` 缺省值（127.0.0.1:5432，A1）的可连性不单独 spawn 验证（5432 端口占用风险）；缺省值语义由 clap 默认 + `--listen` 解析单点保证，S14 场景未要求缺省端口连接验证——非裁剪（S14 验收全部显式传 `--listen`）。
- 打开阶段守护用例断言「WAL 未 close」：库被 holder 持锁 → 子进程未开库 → 无 close 动作（cli_test :836–847 观测物形态同型）。
- T7 现状 RED 的一个细节：`rtsql serve app`（不带未知 flag）落主命令臂——S14 用例都带 `--listen`，RED 形态统一为 clap exit 2；`serve_bind_failure_exit_1_names_address` 的占用夹具在测试内先 bind 再 spawn。
- 留给 Act 的非实质选择：Serve 变体字段名与 clap value_name 文案；bind 失败文案具体措辞（点名地址 + io 原文即可）；serve_test 助手拆分（spawn/wait/握手参照既有形态独立实现）；S16 夹具规模与构造选择；JoinSet 收割循环写法；T9 文档段落位置。
- 已定非未知：run 返回后 socket 全关是 drain 完成的可观察定义（S15/S16 断言基于此）；排队中连接在停机时被关闭属 A4 停机语义（连接任务中止含排队任务）；「shutting down」与「listening」两行输出已存在，不新增进程输出面（统一诊断纪律）。

## Act Response

- Status: reported

### 实际改动

T6–T9 完成，Objective 与 Acceptance 1–7 逐项落地；Persisted Evidence 按计划省略（none）。全程串行（`-j 2` / `--test-threads=1`），分支 `changes/ms59-network-service-session` 本 worktree。

- `src/network/server.rs`（T6）：`Server::run` 的连接收集由 detached `tokio::spawn` 改为 `tokio::task::JoinSet<()>`（`connections.spawn`，任务仍拥有 handler/stream/permit，排队时序与 permit 获取点不变）；`shutdown.cancelled()` 分支保持两行输出与 break，其后新增 drain——`connections.abort_all()` + `while connections.join_next().await.is_some() {}` 收割后返回 `Ok(())`。`Server::new`/`shutdown_token()` 签名、bind 失败 `?` 上抛、accept 错误 `result?`、`PgConnectionHandler` 零触碰。
- `src/cli/mod.rs`（T7/T9）：`Command` 枚举新增 `Serve { db, listen: Option<String>, max_connections: Option<usize> }` 变体（变体不带 cfg，clap 文档注释含监听缺省、排队语义与 SIGINT/SIGTERM 停机语义——about 一次成形，T9 核对）；`lifecycle_db_target` 的 `Some(db)` 臂加入 `Command::Serve { db, .. }`（`:memory:` 拒绝名单自动覆盖）；`execute_command` 分派新增 Serve 臂调 `dispatch_serve`；`dispatch_serve` 双形态（`#[cfg(feature = "network")]` 调 `serve::run_serve` / `#[cfg(not(feature = "network"))]` 返回 `ExitStatus::General("network is not available in this build")`，`dispatch_key` 先例形态）；模块声明 `#[cfg(feature = "network")] mod serve;`（按 rustfmt 序插在 `mod session;` 前）。顶部校验序列、口令解析 `_` 臂、`open_with_env`/`open_error_status`/`finish` 零触碰。
- `src/cli/serve.rs`（新文件，T7/T8）：`pub(super) async fn run_serve(db, listen, max_connections, password, lock_wait) -> ExitStatus`——`resolve_main_db_path(db, false)` → 参数校验（`SocketAddr::from_str` 失败 → `Usage` 回显非法值；缺省 `127.0.0.1:5432`（A1）；`--max-connections` 缺省 16（A2）、0 → `Usage`）→ 一对持久信号源 `session::os_signal` 先于 open 创建（先例 `execute_session_command`）→ `open_with_env`（aborted = `sigterm.wait() ⇒ Signaled(15)` / `sigint.wait() ⇒ Signaled(2)` select）→ `Server::new` → 取 `shutdown_token()` → `tokio::spawn(server.run())` → 运行阶段 select 三分支（`result = &mut run_handle` 完成 / 两信号分支 `shutdown.cancel()`）→ 汇合点 `(&mut run_handle).await` 等待 drain 完成 → run Err 统一映射 `General("failed to serve on {listen_addr}: {e}")`（点名地址 + io 原文；JoinError 防御性映射 `serve task failed`）→ `finish(&database, AttachSession::default(), status, io)`（close = checkpoint）。
- `tests/pg_extended_test.rs`（T6）：新增 `shutdown_aborts_active_connections`（端口 15540）——lib `Server` + `shutdown_token()` + `spawn_server` → 客户端握手 → `token.cancel()` → run 在 5s 内返回 → 客户端 2s 内读得 EOF（`Ok(0)`）。文件头模块文档与端口声明行 15533–15539 → 15533–15540（测试文档行修订，001 先例）。既有 7 例零改写。
- `tests/serve_test.rs`（新文件，T7/T8/T9，`#![cfg(feature = "network")]`，端口段 15633–15650 声明于文件头）：17 例全 spawn 真实二进制 + 真实 TCP + libc 信号 + 退出码 + 重开库文件。S14 正路径 `serve_starts_and_accepts_pg_handshake`（15633，握手 + `Q SELECT 1` 响应 T/D/C/Z + tag，SIGKILL 兜底停机）；S14 矩阵 8 例——missing exit 1（文案指引 `rtsql new`）、wrong key exit 5、locked exit 4（holder `try_lock`）、`:memory:` exit 2、`--max-connections 0` exit 2、`--listen not-an-addr` exit 2 回显、`--readonly` exit 2、bind 失败 exit 1 点名地址（测试内先 bind 占口）；S17 `serve_max_connections_one_queues_second_handshake`（15647：`--max-connections 1` 下 B 握手 2s 超时、A 断开后到达）；S18 `serve_extended_query_full_chain_and_concurrent_writes`（15648：双连接交错扩展批 INSERT ×4 全可见 + Parse/Bind/Describe(S)/Describe(P)/Execute/Sync 全链 [1,2,t,T,T,D,C,Z]）；S15 `sigterm/sigint_graceful_shutdown_exits_zero`（15642/15643：活动连接 EOF + exit 0 + stdout 含 `Server shutting down` + 重开数据完好）；打开阶段守护 `sigterm/sigint_during_open_phase_maps_to_143/130`（15644/15645：holder 持锁 + 500ms 锚定 + WAL > 2048 字节未 close）；S16 `shutdown_cancels_in_flight_statement`（15646：20k 行源表慢 DML `INSERT INTO t2 SELECT id FROM t` 启动后约 1s SIGTERM → exit 0 + 重开 `t2` 计数 [[0]]）；S19 `serve_help_documents_flags`（`serve --help` 含 `--listen`/`--max-connections`/SIGINT/SIGTERM）。助手（spawn_cli/wait_child/fixture/wait_for_listen、帧构造、try_handshake 等）为 cli_test/connection_limit_test/pg_extended_test 同型独立实现，不跨文件引用。
- `README.md` / `README.zh-CN.md` / `rtsql-docs/SKILL.md`（T9）：三文档各新增 serve 命令表行 + 专节（英文 "Database server" / 中文「数据库服务」/ SKILL.md "Serve the database over TCP"），覆盖监听地址与缺省、`--max-connections` 排队语义、打开选项与退出码矩阵、SIGINT/SIGTERM 优雅停机（打开阶段 130/143 无 close、运行阶段 drain + checkpoint + exit 0）；明示不执行客户端认证、无 TLS、单库单进程单写者——不承诺 SSL、认证、psql 兼容。既有段落零触碰。

### 与计划的偏差

- **打开阶段守护用例的改前状态与计划预测不符（Plan 分类错误，非实质，已按 RED→GREEN 执行）**：计划记「T7 现状下默认处置同为 143（改前 GREEN）」。实测 T7 骨架下 SIGTERM 默认处置为**信号死亡**，`std::process::ExitStatus::code()` 为 `None`（cli_test 的 SIGKILL 用例同型观测），143 是 shell 显示层的映射——spawn 观测物不存在 143。守护用例因此按行为变更分支先观察 RED（`left: None`），接线后 GREEN 143/130。Required behavior（打开阶段映射路径 143/130、无 close）不变且已验证；TDD 先测后改满足。
- **运行阶段 select 形态**：计划指引「信号分支体内 `token.cancel()` 后 `run_handle.await`」。实测该字面形态在 tokio `select!` 展开下与其他分支的 `&mut run_handle` future 产生借用冲突；等价控制流改为——信号分支体只 `shutdown.cancel()`，select 汇合后统一 `(&mut run_handle).await`（select 语句结束时临时值含分支 future 已 drop，新借用电安全）。语义与执行依据逐条一致：run 必须 spawn（select 直接持有 run future 的禁止形态未出现）、信号分支结束后 drain 在 run 内完成、close 在 run 返回之后。
- **`--readonly` 用例参数位置（夹具细节）**：`--readonly` 非 global flag（cli/mod.rs `#[arg(long)]` 无 `global = true`），置于子命令之后被 clap 以未知参数拒绝（exit 2、文案不同）；置于子命令之前（cli_test :6322 先例 `["--format", "json", "--readonly", "new", "x.db"]` 同型）才达 :407 既有守卫。测试已按后者修正；S14 断言（exit 2 + 既有守卫文案）不变。
- **T9 的 clap about 无需补全**：Serve 变体文档注释在 T7 建定义时一次写全（`--listen`/`--max-connections` 说明 + SIGINT/SIGTERM 停机语义），`serve_help_documents_flags` 守护用例随 T7 即 GREEN；T9 对其复核通过，无 RED 补全环节。

### 自检

- Gate 3（T6）：全量 diff 仅 `server.rs` 一处分支改写 + 收割段（12 行）；`Server` 公开 API、bind/accept 路径、`Server listening`/`Server shutting down` 两行输出、排队语义（`connection_limit_test` 3 例 GREEN）、`PgConnectionHandler`/`ExtendedSession`/协议面/Simple 路径零触碰（diff 证实）；RED（客户端 read 挂起超时）→ GREEN（EOF）只能由 abort 收割产生，测试无法因错误原因通过。
- Gate 3（T7）：S14 矩阵 8 例 + 正路径 + S17 + S18 + help 共 12 例 RED（clap exit 2 / 不监听 / help 缺条目）→ GREEN；每个拒绝用例同时断言退出码与文案内容（clap 的 unexpected-argument 消息不会撞上断言子串）；`execute_command` 顶部校验、口令 `_` 臂、`lifecycle_db_target` 既有条目与 `:memory:` 文案、`open_with_env`/`finish` 签名行为零变化（cli_test 162 例全绿为回归见证）。
- Gate 3（T8）：接线只改 `serve.rs` 内部（模块文档 + 信号源构造 + aborted select + spawn/select/汇合/映射）；S14 全矩阵同批继续 GREEN；打开阶段守护断言 WAL > 2048（子进程未开库，若信号路径错误执行 close 或守卫失效开库即失败）；S16 断言 `t2 == 0` + exit 0 + 连接 EOF，且 GREEN 依赖 T6 的 abort 语义（无 drain 时进程默认处置死亡 exit `None`，RED 已证）；SIGKILL 无处理器注册、二次信号无特判逻辑（代码零新增分支）。
- Gate 3（T9）：三文档新增段只描述已实现行为（监听/缺省值/排队/退出码矩阵/两阶段信号/无认证无 TLS/单写者），无 SSL、认证、psql 兼容或 psql 验收表述；既有命令条目与段落零触碰（diff 证实各 16 行纯新增）；`serve_help_documents_flags` GREEN。
- Gate 4：Verification 表 12 行全部真实运行满足（见下表），完成声明基于当次运行。
- change 结构自检：本 Cycle 文件 Plan Context 未动、Plan Review 保持 `pending`、仅本 Response 区块写入；`tasks.md` 未动（Iteration 002 状态行由 Plan Review 更新，001 先例）；Iteration Map 无改动；无孤儿文件（新文件 serve.rs/serve_test.rs 均为 Targets 声明产物）；无新增 TODO/FIXME/unimplemented；无身份证明机制或判定层（全部断言读真实进程退出码、真实 TCP 字节与真实库文件重开）。

### 验证

全部命令串行（`-j 2` / `--test-threads=1`）在本 worktree 真实运行；所有结论均产生于最终代码状态（fmt 收敛之后）。

| 目的 | 结果 |
|---|---|
| T6 RED（新增用例后、修复前） | `cargo test -j 2 --test pg_extended_test -- --test-threads=1`：`shutdown_aborts_active_connections` FAILED（`client read must not hang after shutdown: Elapsed(())`），既有 7 例通过——与计划 RED 形态一致 |
| T6 GREEN | 同命令：`8 passed; 0 failed` |
| T6 排队见证 | `cargo test -j 2 --test connection_limit_test -- --test-threads=1`：`3 passed; 0 failed` |
| T7 RED（先测后改） | `cargo test -j 2 --test serve_test -- --test-threads=1`（S14+S17+S18+help 批）：`12 failed`——矩阵例 clap `unexpected argument '--listen'` exit 2、spawn 例 `serve never started listening ... within 10s`、help 缺条目，全部与计划 RED 形态一致 |
| T8 RED（先测后改） | 同命令（信号 5 例加入后）：运行阶段 3 例 FAILED（exit `None` ≠ 0，无 drain 无 close）、打开阶段 2 例 FAILED（`None` ≠ 143/130——计划预测改前 GREEN 有误，见偏差）、T7 的 12 例通过 |
| serve_test GREEN（最终状态） | 同命令：`17 passed; 0 failed`（S14 矩阵 + S15 信号 + S16 + S17 + S18 + help） |
| 库单元批 | `cargo test -j 2 --lib --bins -- --test-threads=1`：`540 passed; 0 failed; 1 ignored`（与基线一致，新增面不含 lib），退出码 0 |
| network 批 | `cargo test -j 2 --test pg_extended_test --test pg_messages_test --test pg_protocol_test --test pg_integration_test --test connection_limit_test --test network_protocol_test -- --test-threads=1`：8 / 14 / 11 / 6 / 3 / 5，六目标全 `0 failed`（pg_extended 8 = 基线 7 + T6 新增 1；ISS45 的 S20 用例继续 GREEN） |
| cli 分派面回归 | `cargo test -j 2 --test cli_test -- --test-threads=1`：`162 passed; 0 failed; 2 ignored`（与基线一致，121.67s） |
| 调用点闭合 | `cargo clippy -j 2 --offline --locked --all-targets --message-format=short`：退出码 0 |
| clippy 不新增 | 上条输出 `grep -E '^src/(network/server|cli/mod|cli/serve)\.'`：0 条（输出中其余警告均在未触碰文件——diagnostics/table_stats/file_storage/buffer_pool/value/query/planner/join_reorder_test 等既有面；`pipeline.rs:301` 基线保留；`Command` 为 cli 私有枚举、全部 match 已在本文件闭合，本改动无法向他文件引入新警告） |
| no-network 门控 | `cargo check -j 2 --offline --locked --no-default-features --features cli,crypto --lib --bins`：退出码 0（cfg(network) 守卫编译闭合，runbook C1 组合形态） |
| fmt 不新增 | `rustfmt --check --edition 2021 src/network/server.rs src/cli/serve.rs tests/serve_test.rs tests/pg_extended_test.rs`：全部 0 差异（serve.rs/serve_test.rs 为新文件，就地 rustfmt 后复验 0）；`rustfmt --check --edition 2021 src/cli/mod.rs` 差异位置 3——与 HEAD 基线逐条同位（key_cache.rs :314/:339/:426，经模块树拉入；mod.rs 本身 0，本 Cycle 引入的 2 处已修复） |
| 文档计数 | `grep -c 'rtsql serve' README.md README.zh-CN.md rtsql-docs/SKILL.md`：4 / 4 / 4（各 ≥ 1） |
| 残留检查 | `grep -rn 'TODO\|FIXME\|unimplemented' src/cli/serve.rs src/network/server.rs tests/serve_test.rs`：无输出 |

### Experience Candidates

None（无满足白名单的新候选：未发现 change 范围外实质缺陷；本 Cycle 的命令均为一次性验证执行，无可登记的重复高风险操作路径）。

## Plan Review

- Review Result: accepted

**Findings**

复审对象：Cycle diff `c4e3f5d..2295e4e`（9 文件，+1289/−5：`src/network/server.rs` +11/−1、`src/cli/mod.rs` +48/−1、新文件 `src/cli/serve.rs` +118/0、新文件 `tests/serve_test.rs` +977/0、`tests/pg_extended_test.rs` +33/−2、三文档各 +16/0、本 Cycle 文件 Act Response 区块 +54/−1），全部独立阅读，产品代码与测试逐行核对，不以 Act 自检代替独立检查。

- T6 drain（核实通过）：`Server::run` 连接收集由 detached `tokio::spawn` 改 `JoinSet`（`connections.spawn`，任务体逐字节未动——permit 仍在任务内获取、排队时序不变），`shutdown.cancelled()` 分支两行输出与 break 保持，其后 `abort_all()` + `while join_next().await.is_some() {}` 收割后返回 `Ok(())`；bind 失败 `?` 与 accept 错误 `result?` 未变；`Server::new`/`shutdown_token()` 零触碰。`shutdown_aborts_active_connections`（端口 15540，文件头声明行同步修订，001 先例）断言 cancel 后 run 5s 内返回且客户端 2s 内读得 EOF——RED（`Elapsed`）只能由「run 返回时 socket 未关」产生，GREEN 只能由 abort 收割产生，无错误通过路径。`connection_limit_test` 3 例（排队语义见证）未改写且 GREEN。
- T7 分派（核实通过）：`Command::Serve` 变体不带 cfg；`lifecycle_db_target` 既有条目逐条保留、`Serve { db, .. }` 并入同一臂（`:memory:` 拒绝自动覆盖 serve）；`dispatch_serve` 双形态（cfg(network) 调 `serve::run_serve` / not(network) 返回 `General("network is not available in this build")`，`dispatch_key` 先例文案形态）；`#[cfg(feature = "network")] mod serve;` 声明门控；`execute_command` 顶部校验序列、口令 `_` 臂、`open_with_env`/`open_error_status`/`finish` 零触碰（diff 证实）。S14 矩阵 8 例逐项对应 Required behavior：missing exit 1（文案指引 `rtsql new`）、错钥 5、locked 4（holder `try_lock`）、`:memory:` 2、max-connections 0 → 2、invalid listen 2 回显非法值、readonly 2（既有守卫文案）、bind 失败 1 点名地址（io 原文保留）；每例同时断言退出码与文案子串。
- T8 信号（核实通过）：`serve.rs` 一对持久信号源先于 open 创建、贯穿两阶段（`execute_session_command` 先例形态）；打开阶段 aborted select `sigterm → Signaled(15)` / `sigint → Signaled(2)`——独立核对 `open_with_env` 对 aborted 直接 `return Err(status)`，`run_serve` 提前返回不经 `finish`（无 close），与守护用例断言（exit 143/130 + WAL > 2048 未截断）一致；运行阶段 spawn(run) → select 三分支（`result = &mut run_handle` 完成 / 两信号分支只 `cancel()`）→ 汇合点 `(&mut run_handle).await` 等 drain 完成 → `finish`（close = checkpoint；Success + close 失败 → `General` 1、Signaled 保留——独立核对 `finish` 映射一致）；二次信号无特判（代码无新增分支）、SIGKILL 无处理器注册。S16 断言 `t2 == 0` + exit 0 + 连接 EOF，GREEN 依赖 T6 abort 语义（无 drain 时进程默认处置死亡 exit `None`，RED 已证）。
- 协议与不变量（核实通过）：`src/network/` 本轮仅 `server.rs` 停机分支与任务收集变化，`PgConnectionHandler`/`ExtendedSession`/`pg_protocol.rs`/`pg_messages.rs`/`protocol.rs` 不在 diff——Simple/JSON/Extended 行为零变化；ISS45 Bool 修复面（`json_to_value`）不在本轮 diff，`pg_extended_test` 8 例含 S20 继续 GREEN（零回退）；诊断面零触碰，`serve.rs` 无直接 stdout/stderr 输出（grep 核实），进程输出仍为既有两行 + 既有 `render_error` 通道——统一诊断唯一性能出口保持；测试全部读真实进程退出码、真实 TCP 字节、真实库文件重开，无身份证明机制或判定层。
- T9 文档（核实通过）：三文档各 +16 纯新增（命令表行 + 专节），既有段落零触碰；内容只描述已实现行为（监听缺省/排队语义/退出码矩阵/两阶段信号/无认证无 TLS/单写者），无 SSL、认证、psql 兼容或 psql 验收表述；grep 计数 4/4/4（本 Review 复核）；`serve_help_documents_flags` 断言 `--listen`/`--max-connections`/SIGINT/SIGTERM，与 Serve 变体 clap 文档注释一致。

Act Response 三项偏差逐项核对定性：

1. **打开阶段守护用例改前状态（Plan 分类错误，非实质）**：独立核实参数校验、`os_signal` 构造时点与 `open_with_env` 的 aborted 返回路径——T7 骨架（pending aborted）下 SIGTERM 默认处置为信号死亡、`ExitStatus::code()` 为 `None`，计划预测「改前 GREEN 143」有误（把 shell 显示层映射当成了 spawn 观测物）；Act 按 RED（`None` ≠ 143）→ GREEN（143/130）执行，先测后改满足。Required behavior（打开阶段映射路径 143/130、无 close）不变且已验证；接线被移除时守护用例回到 `None` → RED，守护力保持。
2. **运行阶段 select 形态（Act 偏离——等价控制流，非实质）**：计划指引的字面形态（信号分支体内 `run_handle.await`）与 select 展开中其他分支的 `&mut run_handle` future 存在借用冲突，无法编译；实际形态满足执行依据全部语义要素——run 先 spawn（select 未直接持有 run future，禁止形态未出现）、信号分支只 cancel、汇合点统一 await 保证 close 在 drain 完成之后。语义逐条一致，属等价控制流。
3. **`--readonly` 夹具位置（Plan 调查事实错误，非实质）**：独立核实 `CliArgs.readonly`（`cli/mod.rs:135`）为 `#[arg(long)]` 无 `global = true`（format/key/password_file/busy_timeout 均 global）——计划调查事实 6 把 readonly 列入 global flags 有误；`--readonly` 置于子命令之后被 clap 以未知参数拒绝（exit 2、文案不同），置于子命令之前才达 :422 既有守卫。测试按后者修正，断言内容（exit 2 + `--readonly is only supported by the main command`）与 Required behavior 一致，不变。

Minor findings（非阻塞，无需修复）：

- accept 错误路径的任务命运：run 经 `result?` 返回 Err 时 `connections`（JoinSet）随函数返回 drop，其上连接任务被 abort（此前 detached 继续后台运行）。`result?` 错误上抛语义未变；serve 进程该路径随即 exit 1 收尾，进程退出关闭 socket，可观察行为不变。这是计划规定的 JoinSet 重构（tokio JoinSet drop 即 abort）的必然伴随，非 Act 偏离。
- 打开阶段守护用例锚定：计划指引「轮询锚定打开阻塞窗口（cli_test :827–847 先例形态）」，实际为固定 500ms sleep——先例的轮询方向（轮询直到子进程持锁 → WouldBlock）在测试自身持锁的镜向场景不可迁移，且「已进入打开阶段」无外部可观察物；处理器注册先于 open 尝试、500ms ≫ 启动耗时，映射路径实际确定。用例内注释「信号无论落在处理器安装前还是安装后，退出码同值」表述过强（安装前死亡 spawn 观测为 `None` 非 143），注释性不精确，不影响断言与结论。
- Serve 变体 help 首句「PostgreSQL 3.0 常量服务」应为「常驻服务」——用户可见文案错别字，无 Acceptance 影响。
- Act 自检 prose「Verification 表 12 行」计数有误（Response 表实际 15 行、计划表 14 行），全部行均有真实结果，纯笔误。

**Evidence**

- 独立检查：diff `c4e3f5d..2295e4e` 九文件全读（server.rs、cli/mod.rs、serve.rs、serve_test.rs 977 行、pg_extended_test.rs、三文档）；关键事实独立核对——`CliArgs.readonly` 无 global（`cli/mod.rs:135`）、`execute_command` 顶部校验与 `:memory:`/readonly 守卫文案、`lifecycle_db_target` 既有条目、`open_with_env` 对 aborted 直接返回（无 close 路径）、`finish` 的 close 失败映射、`session.rs` 的 `os_signal`/`SignalSource::wait(&mut self)` 形态、`serve.rs` 无直接输出通道、serve_test 17 用例与 Acceptance 1–6 逐条对应（S18 扩展批全链断言 [1,2,t,T,T,D,C,Z] 见 `tests/serve_test.rs:676`）；轻量复核当次运行——`rustfmt --check`（server.rs/serve.rs/serve_test.rs/pg_extended_test.rs 0 差异；cli/mod.rs 3 处与 master 基线逐条同位，均为 `key_cache.rs:314/:339/:426` 基线遗留，D14 不高于基线）、`grep -c 'rtsql serve'` 4/4/4、TODO/FIXME/unimplemented grep 无输出；只读 git 核对 HEAD = `2295e4e`、工作树干净（2026-11-29 复核，中断前后各一次一致）。
- 沿用 Act 验证（2026-11-28 当次真实运行于本分支最终代码状态 `2295e4e`，fmt 收敛后，覆盖未变化）：T6 RED（`shutdown_aborts_active_connections` FAILED `client read must not hang after shutdown: Elapsed(())`，既有 7 例通过）→ GREEN 8 passed / 0 failed；connection_limit 3/0；T7 RED 12 failed（clap `unexpected argument '--listen'`、监听未达 10s、help 缺条目）；T8 RED 运行阶段 3 例（exit `None` ≠ 0）+ 打开阶段 2 例（`None` ≠ 143/130）；serve_test 最终 17 passed / 0 failed；lib+bins 540 passed / 0 failed / 1 ignored（与基线一致）；network 批 8/14/11/6/3/5 六目标全 0 failed；cli_test 162 passed / 0 failed / 2 ignored（121.67s）；clippy all-targets 退出码 0（所涉文件 grep 0 条，`pipeline.rs:301` 基线 1 条保留）；no-network check（`--no-default-features --features cli,crypto --lib --bins`）退出码 0；文档计数 4/4/4；残留检查无输出。
- 本 Review 未重跑测试套件：无结论与代码、diff 或其他证据矛盾，被覆盖代码在结论产生后未变化（HEAD = `2295e4e`，只读 git 核对），无公共规则 › 验证 列出的重跑情形。

**Acceptance Gaps**

无。Acceptance 1–7 逐项满足：S14 全矩阵 8 例 + 正路径；S15 运行阶段双信号 + 打开阶段双守护 + lib 面 drain 用例；S16 `t2 == 0`；S17 排队不被拒绝 + 既有限流见证；S18 双连接交错写全可见 + 扩展批全链；S19 三文档 + help；既有回归面（lib 540 / network 六目标 / cli 162）与质量门（clippy 0、no-network 0、fmt 不高于基线、新文件 0）全绿。Iteration Plan 无改动（Iteration Map 不变，无 replan）。

**Follow-up Decision**

无。无需当前 Cycle 修复，无 rework/replan。四项 Minor findings 均不阻塞、不要求修复；无 change 范围外实质缺陷，无 Issue 候选（ISS45 之外的往返缺陷候选维持 Plan 交付时报告状态，本 Cycle 无新证据）。

**Iteration 002 完成判断**

Iteration 002 既有 Acceptance 全部满足，Review Result `accepted`，Iteration 002 完成。至此 change 全部 Iteration 完成：Iteration 000（Review accepted @ `5957001`）、Iteration 001（Review accepted @ `1a201aa`）、Iteration 002（本 Review accepted）——T1–T5、T10、T6–T9 全部落地，MS59 范围（R1–R11）在 change 边界内闭环，具备收尾条件。收尾（merge 回主分支、milestone/tasks/SNAPSHOT 同步）属 maintainer 职责，本次不执行。

**Next Cycle**

None

**Next Iteration**

None（Iteration Map 无剩余 Iteration）
