# RTsql 业务功能面与代码架构审计

> 采集日期: 2026-12-17
> Captured revision: 852ad920062bca3615f11dd012cf0ec28593f4e5
> See also: [开源方向与自研 Server 协议](2026-12-15-product-direction-and-server-protocol.md), [工程方向与用户定义语义](2026-11-29-engineering-directions-and-user-defined-semantics.md), [引擎模式与遗留知识](engine-patterns-legacy-knowledge.md), [审计复核、处置分级与开发阶段建议](2026-12-17-audit-triage-and-development-direction.md)

## 目标与范围

用户要求对当前项目业务功能面与代码架构选型做只读审计，并咨询对应专家。本分析覆盖主仓库 `master`（`852ad92`，工作区干净）；主仓库无活跃变更，独立工作区 `/home/daivy/orca/workspaces/RTsql/2026-12-14-ms68-serializable-isolation` 中的 MS68 活跃变更不在范围内。

对照依据：`README.md`、`.agents/docs/SNAPSHOT.md`、`.agents/memory/project-model/`（M13/M19/M20/M22/M23）、开放缺陷 `.agents/issues/ISS70-no-serializable-isolation-level.md`、`ISS85-default-isolation-auto-commit-concurrent-row-write.md`、`ISS86-group-commit-commit-by-id-tx-versions-leak.md`、产品方向 `.agents/analysis/2026-12-15-product-direction-and-server-protocol.md`，以及源码与测试。

专家咨询：`code-review`（架构、质量、安全、性能）、`testing`（测试策略与覆盖）、`backend`（接口契约、错误语义、事务与协议边界）三名只读专家，经 Orca `omp` worker 派发。未咨询 `frontend`（项目无 Web/图形界面），未咨询 `comments`/`slop`（不属本次主题）。专家报告已由评审者独立核对源码与测试；复核后的测试计数为 `tests/*.rs` 共 201 个，其中 80 个带 `cfg(feature = "network")`，108 个引用 `network::protocol`。

本次回答六个问题：1) 业务功能面现状与缺口；2) 隔离、并发与提交合同；3) 安全与资源边界；4) 测试策略与覆盖；5) 架构分层、公共 API 与测试支撑；6) 下一步优先级。方法为只读静态阅读，未运行动态测试、构建、clippy、fuzz 或 benchmark，未修改产品代码。

后续专家复核、对本文事实的更正、处置分级与开发阶段建议见 [审计复核、处置分级与开发阶段建议](2026-12-17-audit-triage-and-development-direction.md)；本文与复核结论不一致处，以复核文档为准。

## 已确认事实、推断与未确认项

**已确认事实：业务功能面现状**

| 功能面 | 现状 | 主要缺口 |
|---|---|---|
| SQL 读面（JOIN、聚合、窗口、递归 CTE、子查询、集合、CTE） | 覆盖广，差分、递归、窗口和 E2E 测试充分 | 默认 RR 的可见性语义错误影响所有读面的一致性 |
| 写面、约束、DDL、索引 | 约束执行、持久化、崩溃恢复测试强 | 显式事务内 DDL 语义分裂；SQLSTATE 覆盖不全；ISS85 |
| 存储、B-Tree、页、溢出、完整性 | 有界读取与损坏点名的单元测试较全 | BufferPool 取消会丢脏状态；畸形 WAL、KDF、目录链资源无界 |
| MVCC、WAL、恢复、组提交 | 崩溃恢复矩阵、组协议和恢复收敛测试多 | RR 无快照；WAL 失败被吞；提交取消窗口；ISS86；组等待超时 |
| ATTACH、跨库 | 查询、DML、组提交测试存在 | 远程文件访问无权限边界；依赖并发与组提交契约 |
| 备份、加密、dump/restore | backup、encryption、legacy 兼容测试强 | dump 非一致快照、NaN/Inf 丢失；backup 采样转义；KDF 参数无界 |
| CLI、REPL、生命周期 | 真实子进程 E2E、多输出格式、信号与锁测试 | 计时/固定端口测试；`close` 锁文档不符；M19/README 冲突 |
| 网络（PG/JSON） | PG Simple/Extended 有真实 TCP 测试 | 无认证/TLS/会话/事务/取消；帧长无界；PG 已决定退役 |
| 诊断 | 4 个测试文件覆盖门面、等待、比较指标 | 部分库入口未绑定；task-local 不跨 `spawn_blocking`；直写日志违反 M22 |
| 库 API | 打开家族、事务、参数、游标、预编译、备份、dump/restore 齐全 | 公开面过宽、双错误类型、Transaction 无 RAII、`begin` 恒 Ok、测试钩子公开 |

**已确认事实：正确性、并发与持久化（阻断级）**

- `[阻断] 默认 RepeatableRead 无快照，未提交写可见`。`src/database.rs:1015-1029` 的 `statement_snapshot` 在 `RepeatableRead` 下返回 `None`；`src/executor/data_scan.rs:537-553` 在无快照时跳过 `commit_tx_id` 可见性检查，直接产出非删除版本；`src/executor/scan.rs:110-140` 无快照时直读当前槽。`tests/mvcc_tombstone_visibility_test.rs:413-433` 明确断言未提交 insert 对默认路径可见，`begin()` 生成的 `Snapshot` 在非测试代码中未被使用。`README.md:326` 声明 “MVCC: Repeatable Read by default”。默认路径存在脏读与不可重复读，文档与实现矛盾。
- `[阻断] 并发写缺少互斥，显式写闸门提前释放`。`src/pipeline.rs:647-654` 的 auto-commit 写计划取 `acquire_write_gate_shared()`，共享守卫之间不互斥；`src/pipeline.rs:935-938` 的路由附加目标同型。`src/database.rs:1151-1156` 的 `commit_dispatch` 和 `:1399-1402` 的 `rollback` 在真正提交/回滚前释放显式事务独占守卫；`src/transaction/manager.rs:110-148` 之后才写 WAL、等待持久化、标 committed、移出活跃集。ISS85 已记录默认级别下并发 auto-commit 写同一行出现丢失更新、`Key not found` 和同一主键两条可见行。提交窗口内其他写者可进入属于推断，尚未动态复现。
- `[阻断] 提交持久化与取消合同不一致`。`src/wal/buffer.rs:149-204` 的 `append_commit_and_wait` 对普通等待者恒返回 `Ok(())`；`src/wal/buffer.rs:503-533` 的 `flush_locked` 只在检查等待者存在时回写 `write_batch` 结果，普通提交写盘失败后仍标记 committed、移出活跃集并返回成功（`SNAPSHOT.md` 已记录该现状，但与 commit 成功/持久化承诺冲突）。`src/pipeline.rs:1011-1017` 在 `target_db.commit(tx)` 返回后才 `guard.disarm()`；若 future 在 `CommitTxn` 持久化后、活跃集移除前被丢弃，`src/database.rs:1258` 的 `reclaim_implicit_tx` 会写 `AbortTxn`，而 `src/wal/recovery.rs:1170-1185` 把 `committed_tx_ids` 从 uncommitted 集合中扣除，重开按已提交处理，与运行期中止结论相反（推断，未动态复现）。显式 `commit(tx)` 按值消费句柄且 `Transaction` 无 `Drop`，取消或失败时句柄丢失、事务留活跃集。组提交 `wait_group_members_resolved`（`src/database.rs:522-545`）忽略 5 秒超时结果，仍返回 `Ok`。`src/transaction/manager.rs:297-305` 的 `commit_by_id` 只移出活跃集、不清 `tx_versions`（ISS86；`src/transaction/group.rs:215` 为生产调用）。
- `[阻断] BufferPool 写盘取消丢失脏状态`。`src/storage/buffer_pool.rs:51-58` 的 `claim_dirty_for_write` 在 `await` 写盘前清 `dirty`、置 `write_in_flight`；`:297-313` 的 `flush_pages` 与 `:345-375` 的 `flush_claimed` 只在错误路径恢复状态，future 被丢弃时无 RAII 恢复；`:169-245` 的 `evict_one` 持有 `clock_hand` 写锁跨 `write_page().await`。取消可使帧永久停在 clean + in-flight，后续 flush 视为干净，写失败时丢数据且无法驱逐，最终耗尽池。
- `[阻断] 显式事务生命周期与 DDL 语义分裂`。`src/transaction/manager.rs:26-56` 的 `Transaction` 无 `Drop`，公开的 `Transaction::new`/`Snapshot::new` 可伪造句柄；`src/database.rs:1107` 的 `begin()` 恒返回 `Ok`；调用方丢弃句柄会泄漏活跃事务和独占写闸门。`src/pipeline.rs:1660-1870` 的显式事务执行臂中，`CREATE/DROP TABLE/VIEW` 立即执行且不随回滚撤销，`CREATE/DROP INDEX`、`ALTER`、`TRUNCATE`、CTAS 被 `0A000` 拒绝。`src/database.rs:1395-1430` 的 `rollback` 跳过已删除表元数据，`abort_cleanup_versions` 因缺表报错，事务保持活跃；隐式回收路径的 `discard_tx_version_tables` 覆盖了该情形，显式回滚没有。

**已确认事实：安全与资源边界（阻断级）**

- `[阻断] 网络与服务边界无认证/TLS、帧长无界、无会话/事务、无权限`。`src/network/pg_protocol.rs:82-86`、`:97-108`、`:194-205` 直接按网络长度 `resize`（Query 的负 `i32` 转 `usize`）；`src/network/pg_extended.rs:123-130` 读前 `vec![0u8; length-4]`；`src/network/protocol.rs:111-125` 的 JSON 行累积无上限；`src/network/server.rs:41-59` 每 accept 即 spawn 任务再等待信号量，排队连接无界；`src/network/handler.rs:15-57` 每请求调用 `execute_sql`，没有会话事务，`BEGIN`/`COMMIT` 被 SQL 管道拒绝。`README.md:293` 明确无认证、无 TLS。结果全量物化、默认查询内存上限为 0（`src/database.rs:304-308` 附近）；远程可经 `ATTACH`、dump/restore/backup 触及本地文件，无权限边界。
- `[阻断] 畸形本地文件可无界分配、挂起或静默截断`。`src/wal/reader.rs:114-125`、`:145-154`、`:180-190` 用帧内长度直接 `vec![0u8; total_len]` 后才读取，未对照文件剩余大小或上限；`src/wal/recovery.rs:859-871` 全量读入 WAL。`src/storage/crypto.rs:36-55` 允许 `m_kib` 到 2^24（16 GiB），`derive_key` 使用 `expect`；`src/storage/file_header.rs:154-165` 接受该参数范围。`src/storage/catalog.rs:1582-1595` 的 `chain_head` 无 visited 环检测；`:1678-1683` 的 `scan_chain` 遇环只 `break`，损坏目录可能静默截断。

**已确认事实：测试覆盖（阻断级）**

- `[阻断] ISS85/ISS86、MS68 与新 server/权限方向缺测试基线`。`tests/isolation_level_test.rs` 全部为顺序 RC 交错；`tests/concurrent_test.rs` 测 `TransactionManager`/`BufferPool` 内部原语；SQL 级并发写仅有 `tests/non_int_primary_key_test.rs:682-702` 的 TEXT 主键同键 INSERT 与 `tests/index_write_atomicity_test.rs:223-270` 的不相交键区间 INSERT…SELECT，没有同键行并发 auto-commit UPDATE、丢失更新、同主键重复可见行的确定性用例。`tests/mvcc_commit_test.rs:175` 只覆盖 `commit` 的 `tx_versions` 清理，`tests/group_commit_protocol_test.rs` 只观察活跃集，没有 `commit_by_id` 清理断言。`tests/network_server_test.rs` 整文件被注释，`tests/network_protocol_test.rs` 测旧 JSON serde，PG 测试指向已决定退役的协议；新 HTTP/JSON server 与权限方向零测试基线。`tests/visibility_test.rs:121-163` 把 `DELETE` 返回 `Response::Error` 也判为通过。

**已确认事实：架构、API 与契约（建议级）**

- `[建议] 公开 API 过宽，测试钩子进入生产面`。`src/lib.rs:3-24` 公开 `executor`、`parser`、`pipeline`、`storage`、`transaction`、`wal`、`network`、`plan_cache`；`src/database.rs:280-301` 公开 `buffer_pool`、`table_manager`、`transaction_manager`、`wal_writer`、`wal_buffer`、`plan_cache`、`schema_version`、`views` 等字段；`src/transaction/manager.rs:33-39` 与 `src/transaction/snapshot.rs:27` 的构造器可伪造句柄；`src/database.rs:1967` 的 `arm_io_failure` 公开；`src/storage/mod.rs:1-17`、`src/executor/mod.rs:19`、`src/transaction/mod.rs:7` 公开多个测试窗口与 failpoint。`src/storage/catalog_commit_flush_window.rs:23` 使用全局单槽；`src/storage/file_storage.rs:1198-1210`、`:1265-1282` 在每次页写/段写路径锁全局 `Mutex` 查 failpoint。
- `[建议] 错误与 SQLSTATE 分类不全、跨入口漂移`。`src/pipeline.rs:2310-2322` 只映射 `53200`/`23514`/`23503`/`2BP01`；`src/storage/error.rs:89-132` 的 `DuplicateKey`、`KeyNotFound`、`NullConstraintViolation`、类型门、锁等待、事务、组提交、备份和 dump 错误均为 `None`；`src/parser/error.rs:159-178` 未列类别落 `58000`；CLI 剥离解析类 `42601` 与 restore SQLSTATE（`src/cli/mod.rs:1390-1410`、`src/cli/lifecycle.rs:705-725`）；PG 未分类错误统一回落 `58000`（`src/network/pg_protocol.rs:340`）；部分错误文案携带内部路径或页号。
- `[建议] 跨入口值编码、dump/backup、close 与 checkpoint 契约`。`src/result.rs:82-106` 把 `NaN`/`Inf` 映射为 JSON `null`，`Decimal`/`Blob`/`Date`/`Timestamp` 渲染为无类型字符串；CLI JSON 只有列名没有类型，`Response::QueryResult` 丢失列元数据；PG Simple 列名固定 `col0..`、零行无 RowDescription、`AffectedRows` 一律输出 `INSERT n`，Simple 经 JSON 往返而 Extended 直接输出原生值（`NaN` 表示不一致，`src/network/pg_protocol.rs:260-345`、`src/network/pg_extended.rs:392-560`）。dump 经 `value_to_json` 把 `NaN`/`Inf` 写成 `NULL`，对 `NOT NULL` 列 restore 会失败，且逐表 `SELECT` 无停写窗口或一致快照（`src/dump_restore.rs:160-188`）。`backup_to` 的 `sample_table_rows` 用 `format!("SELECT COUNT(*) FROM \"{table}\"")` 未转义表名中的引号（`src/database.rs:1760` 附近）。`close(&self)` 不释放文件锁，与 `README.md:382` 不符。存在未决组时 `checkpoint_under_session_gate` 直接返回 `Ok(())` 跳过九步（`src/database.rs:1616-1617`）。
- `[建议] 分层循环与巨型文件`。`src/parser/planner/mod.rs:24-31` 依赖 `executor`/`storage`；`src/storage/error.rs:5` 反向依赖 `transaction`；多个执行器持有 `Arc<Database>`（`src/executor/*.rs`）；`src/transaction/group.rs:22-23` 依赖 `Database`/WAL；`src/wal/recovery.rs:6,17` 依赖 `executor`/`storage`/`transaction`。巨型文件：`src/parser/planner/query.rs` 5912 行、`src/storage/data/table_manager.rs` 5847、`src/pipeline.rs` 5755、`src/storage/catalog.rs` 5107、`src/storage/file_storage.rs` 2923、`src/database.rs` 2677、`src/wal/recovery.rs` 2445、`src/network/pg_extended.rs` 2174、`src/cli/session.rs` 1964。
- `[建议] 诊断绑定不一致与 M22 直写日志`。仅 `src/pipeline.rs:125-140` 的 `execute_with_params` 在采集开启时建立 `with_statement_stages`；`execute_in_tx_with_params`（`:1604-1658`）和 `open_rows`（`:2414` 起）没有绑定；task-local 阶段栈不跨 `spawn_blocking`。`src/network/server.rs:34,57,63`、`src/storage/data/table_manager.rs`（如 `:4420` 起）、`src/storage/data_page.rs:408`、`src/wal/recovery.rs:194` 起、`src/executor/drop_index.rs:66`、`src/storage/btree/index_manager.rs:877` 等直接 `println!`/`eprintln!`，绕过 M22 的统一诊断门面。
- `[建议] 测试过程与规则文档不一致`。M19 要求单目标测试也使用 `--test-threads=1`（`.agents/memory/project-model/M19-batched-full-regression.md:9`），但 `.agents/runbooks/m19-batched-full-regression.md:12` 与 `tests/diagnostics_wait_test.rs:10` 写默认并行度，`README.md:392` 也直接给 `cargo test --no-fail-fast`。计时/调度型用例：`tests/statement_cancellation_test.rs:49`（20ms 取消窗）、`tests/cli_test.rs:748,799-905`（200ms 信号延迟）、`tests/e2e_test.rs:1285,1369`（600ms/2s SIGKILL）、`tests/serve_test.rs`（500ms/1000ms sleep，语句未开始也可能通过）、`tests/backup_test.rs`（20 轮竞态）、`tests/plan_cache_test.rs:104-121`（<5s）、`tests/concurrent_test.rs:425-441`（<50ms）；网络测试使用固定端口 `15633–15648`。
- `[建议] 死代码、遗留与文档漂移`。`RowLockTable` 仅单元测试使用（`src/transaction/row_lock.rs`，仍在 `src/transaction/mod.rs:36` 公开）；`TransactionState::Committed/Aborted` 无赋值点（`src/transaction/manager.rs:17-51`）；`commit_by_id` 文档称 “for testing error cases” 但生产组提交已调用（`src/transaction/manager.rs:296`、`src/transaction/group.rs:215`）；`Cargo.toml:38` 的 `io-uring = []` 是空 feature 加原始 libc 环实现；PG/JSON 协议按产品方向已退役但代码与测试仍在。
- `身份证明机制`：未发现禁止的机制。检索 `run-id`/`revision pin`/`TIME_ORDER`/`manifest`/`hash chain`/`worktree freeze` 等只命中注释与测试局部变量 `session_id`；`DbIdentity`/配对锚、`TransactionId`、密钥缓存属于产品或格式语义。
- 本次分析不登记新 M/I/R 或 Issue；现有开放缺陷 ISS70、ISS85、ISS86 仍是相关缺陷的承载记录。

**推断**

- 显式写闸门在 `commit_dispatch`/`rollback` 提前释放后，提交完成前的其他写者可能进入同一库表，造成重叠写或版本分叉；这是基于源码的推断，未动态复现。
- auto-commit 提交在 `CommitTxn` 持久化后、活跃集移除前被取消时，`ImplicitTxGuard` 回收写 `AbortTxn`，而恢复优先按 `committed_tx_ids` 处理，运行期与重开结论可能相反；未动态复现。
- `backup_to` 与提交/checkpoint 的时序竞态、`serve_test` 因 sleep 未等到语句开始而空洞通过、计时型用例的 flake 概率，均为推断，未测量。
- 测试 failpoint 在页写热路径的全局锁开销、以及全局单槽暂停点在并行测试中的互相消费风险，未做基准或动态复现。

**未确认项**

- ISS85 的具体竞态路径与重复可见行是否在 checkpoint/重开后持久保留；ISS86 的实际内存增长量。
- 畸形 WAL/KDF/目录链在 fuzz 下的实际 OOM、CPU 饥饿或挂起表现；未运行 fuzz。
- 计时型测试的实际 flake 率；固定端口在并行/外部占用环境下的冲突概率。
- 独立工作区中的 MS68 实现是否已覆盖 ISS70/MS68 范围（未审计该工作区）。
- `io-uring` feature 是否有计划保留与文档化；`RowLockTable`、`TransactionState` 是否预留给后续功能。
- 是否有调用方依赖 `close(&self)` 在 `Database` 未 drop 前释放文件锁（代码层面无显式解锁）。
- 本次未运行任何动态验证，所有修复建议均待后续 change/测试确认。

## 调用链或数据流

- SQL 执行链路：`Database::execute_sql` → `pipeline::execute` → `execute_with_params` → `execute_inner` → `execute_stage`/`execute_stage_routed` → `execute_stage_routed_gated`（auto-commit 写计划在此取得共享写闸门）→ 执行器树 → `BufferPool`/存储。DML 隐式事务经 `TransactionManager::begin` 开启，`ImplicitTxGuard` 在语句作用域内守护，提交返回后 `disarm`。
- 显式事务链路：`Database::begin` → `TransactionManager::begin`（生成 `Snapshot`）；`Database::execute_in_tx` → `execute_in_tx_with_params` → `execute_stage_in_tx_routed_gated`，首写取得独占写闸门并登记进 `in_tx_write_guards`；`Database::commit`/`rollback` 在 `commit_dispatch`/`rollback` 入口释放登记守卫，再进入 WAL/版本清理路径。
- 可见性链路：`Database::statement_snapshot` 在 `RepeatableRead` 返回 `None`，在 `ReadCommitted` 返回 `Snapshot::statement_view`；`DataScanExecutor`/`ScanExecutor`/`IndexScan` 在 `snapshot` 为 `Some` 时调用 `is_visible`/`is_visible_self`，为 `None` 时不检查 `commit_tx_id`，直接读当前槽。`begin()` 生成的 `Snapshot` 未被执行路径消费。
- 提交与持久化链路：`Database::commit` → `commit_dispatch`（释放写闸门）→ `TransactionManager::commit` → WAL `append(CommitTxn)` + `append_commit_and_wait` → `WALBuffer::flush_locked`（`write_batch`；结果只写入检查等待者的结果槽）→ `commit_mark_versions` → 移出活跃集 → 清 `tx_versions`。组提交：`commit_with_participants` → `GroupCoordinator::commit_group` → `commit_member` → `append_and_wait_checked` → `commit_mark_versions` → `commit_by_id`（不清 `tx_versions`）→ `unregister_pending_group`；`wait_group_members_resolved` 最多轮询 5 秒并忽略超时结果。
- BufferPool 写盘链路：`get_page` 未命中 → 取 `miss_sem`/per-page `loading_lock` → `evict_one` 持有 `clock_hand` 写锁，选择脏页后复制页、清 `dirty`、置 `write_in_flight`，再 `await storage.write_page`；`flush_pages`/`flush_claimed` 同样先 claim 后 await，错误时 `restore_dirty_from`，取消时无恢复。
- 网络链路：`Server::run` accept → `connections.spawn`（内部再 `sem.acquire_owned`）→ `PgConnectionHandler` → `PgProtocol` 读取长度与 payload（无上限校验）→ `SqlHandler::execute`/`execute_for_pg` → `Database::execute_sql` → 响应转换。Simple Query 经 `to_response`/`value_to_json`，Extended Query 直接消费 `SqlOutcome`/原生 `Value`。
- 诊断链路：`Database::execute_with_params` 在采集开启时调用 `with_statement_stages` → `execute_inner` → `Diagnostics::enter_statement`；显式事务入口与 `open_rows` 未建立绑定；WAL 刷盘等待经显式 `WaitSlot` 归属，task-local 阶段不跨 `spawn_blocking`。
- dump/backup 链路：`Database::dump_sql` → `dump_sql_output` → 逐表 `select_all_rows`（`execute_stage`，无写闸门/快照）→ `value_to_json` → SQL 字面量；`Database::backup_to` → 取 `write_gate.write().await`（无预算等待）→ `session_gate` → 回收/发布/未决组复判 → `quiesce_for_checkpoint` → `CheckpointManager::checkpoint` → `tokio::fs::copy` → `sample_table_rows`（逐表 `SELECT COUNT(*)`）。

## 边界与失败路径

- 隔离与可见性边界：默认 RR 无快照，其他事务未提交的 insert/update 版本可被并发扫描看到；RC 只在语句开始时建立快照；显式事务在 RR 下无法获得重复读保证。`begin()` 的快照对象与执行器可见性路径脱节。
- 写闸门与锁等待边界：auto-commit 写之间只持共享守卫，不互斥；显式事务独占守卫在提交/回滚开始时释放，提交尚未完成即可被其他写者进入；`acquire_write_gate_shared`/独占等待受 `lock_wait` 预算约束，超时返回 `DatabaseLocked`，但 `backup_to` 取写闸门时无预算等待。
- 提交、取消与组提交边界：普通提交写盘失败仍返回 `Ok`；auto-commit future 取消可能触发 `AbortTxn` 与已持久 `CommitTxn` 并存，恢复按 committed 优先；显式 `commit(tx)` 取消后事务留活跃集且无 `Drop` 回收；组提交 5 秒超时后仍返回 `Ok`，成员可能尚未从活跃集移除；`commit_by_id` 不清 `tx_versions`；存在未决组时 `checkpoint` 静默返回 `Ok(())` 跳过九步。
- BufferPool 取消边界：写盘 `await` 前清 `dirty`/置 `write_in_flight`，取消无 RAII 恢复，帧可停在 clean + in-flight；`clock_hand` 锁跨 I/O；写失败时页保持脏，但取消路径不区分。
- 网络与协议边界：无认证、无 TLS；长度字段直接决定分配大小（负 `i32`/大 `u32` 可触发巨量分配）；JSON 行与连接队列无界；每请求独立执行，无会话事务与语句取消；结果全量物化、默认查询内存上限 0；Simple/Extended 在列名、零行 RowDescription、AffectedRows 标签和 NaN/Inf 编码上不一致；远程可经 `ATTACH`/dump/restore/backup 触及本地文件。
- 文件格式与畸形输入边界：WAL 帧长度未对照文件剩余/上限；KDF 参数允许 16 GiB 内存参数并使用 `expect`；目录 `chain_head` 无环检测，`scan_chain` 遇环静默 `break`；加密文件头接受上述 KDF 参数范围。
- 错误与 SQLSTATE 边界：仅四类 `StorageError` 有 SQLSTATE；`DuplicateKey`/`KeyNotFound`/`NOT NULL`/类型门/锁/事务/组提交/备份/dump 错误无分类；`PlanError` 未列类别落 `58000`；CLI 剥离 `42601` 与 restore SQLSTATE；PG 未分类错误回落 `58000`；内部路径/页号进入错误消息。
- 事务与 DDL 边界：显式事务内 `CREATE/DROP TABLE/VIEW` 立即生效且不随回滚撤销，其他 DDL 以 `0A000` 拒绝；写后 `DROP TABLE` 再 `ROLLBACK` 时缺表元数据导致 abort 失败、事务留活跃集；公开构造器可伪造 `Transaction`/`Snapshot`。
- dump/backup/close 边界：dump 无一致快照，逐表读取；`NaN`/`Inf` 转 JSON `null` 再写成 SQL `NULL`，`NOT NULL` 列 restore 失败；`backup_to` 的 `sample_table_rows` 未转义表名中的双引号；`close(&self)` 不释放文件锁；`backup_to` 与并发提交的时序关系未完全验证。

## 测试、验证入口与影响面

- 规模与层次：`tests/*.rs` 共 201 个，其中 80 个 `cfg(feature = "network")`、108 个引用 `network::protocol`；源文件内有 `#[cfg(test)]` 单元测试；`benches/` 12 套（micro/concurrent/cache/scale/index_key_encoding/sqlite_compare/data_scan/wal_group_commit/tx_id/visibility/buffer_pool_concurrency/pipeline_stages）。M19 要求全量按确定性分批、批内 `--test-threads=1` 串行执行（`.agents/memory/project-model/M19-batched-full-regression.md`）。
- 覆盖较强的面：`tests/e2e_test.rs`（真实 CLI 子进程旅程）、`sql_differential_test.rs` 与 `recursive_differential_test.rs`（rusqlite 差分）、`structural_property_test.rs`（固定种子结构性质）、`recovery_e2e_test.rs`/`ddl_crash_recovery_test.rs`/`group_recovery_test.rs`（崩溃恢复）、`legacy_compat_test.rs` + `tests/fixtures/legacy/`（真实旧代际字节）、`encryption_test.rs`、`backup_test.rs`/`backup_cli_test.rs`、`pg_extended_test.rs`/`pg_integration_test.rs`、`diagnostics_*`。
- 缺口与弱测试：没有同键行并发 auto-commit UPDATE/丢失更新/重复可见行的确定性用例（ISS85）；没有 `commit_by_id` 的 `tx_versions` 清理断言（ISS86）；没有 Serializable 的并发 oracle（MS68）；新 HTTP/JSON server 与权限方向零基线；`tests/network_server_test.rs` 整文件被注释；`tests/visibility_test.rs:121-163` 接受 `Response::Error` 为通过；计时/调度型测试与固定端口见上；`diagnostics_wait_test.rs:10` 与 M19/执行手册的并行度约定冲突。
- 验证入口：`tests/mvcc_tombstone_visibility_test.rs::default_path_uncommitted_insert_visible_baseline`（固定默认路径未提交可见现状）、`tests/isolation_level_test.rs`、`tests/mvcc_commit_test.rs::test_tx_versions_cleared_after_commit`、`tests/group_commit_protocol_test.rs`、`tests/group_recovery_test.rs`、`tests/single_writer_guard_test.rs`、`tests/network_server_test.rs`（当前无效）、`tests/e2e_test.rs`、`tests/sql_differential_test.rs`、`tests/structural_property_test.rs`、`tests/legacy_compat_test.rs`。本次未运行这些入口。
- 影响面：上述阻断项直接影响里程碑 MS68（可串行化隔离）与 ISS70/ISS85/ISS86 的验收；影响自研 HTTP/JSON server 的认证、权限、会话/事务、取消、流式与错误合同；影响 1.0 前窄公共 API 门面与文件格式兼容策略；测试缺口意味着后续并发与 server 变更缺少回归保护。

## 关键文件

- 核心 API 与执行：`src/lib.rs`、`src/database.rs`、`src/pipeline.rs`、`src/result.rs`、`src/dump_restore.rs`、`src/diagnostics.rs`。
- 隔离、事务与 WAL：`src/transaction/mod.rs`、`src/transaction/manager.rs`、`src/transaction/snapshot.rs`、`src/transaction/group.rs`、`src/wal/buffer.rs`、`src/wal/recovery.rs`、`src/wal/reader.rs`。
- 存储与资源边界：`src/storage/buffer_pool.rs`、`src/storage/catalog.rs`、`src/storage/crypto.rs`、`src/storage/file_header.rs`、`src/storage/file_storage.rs`、`src/storage/data/table_manager.rs`、`src/storage/catalog_commit_flush_window.rs`。
- 执行器可见性：`src/executor/data_scan.rs`、`src/executor/scan.rs`、`src/executor/plan.rs`。
- 网络与协议：`src/network/server.rs`、`src/network/handler.rs`、`src/network/pg_protocol.rs`、`src/network/pg_extended.rs`、`src/network/protocol.rs`、`src/network/pg_messages.rs`。
- 测试与夹具：`tests/isolation_level_test.rs`、`tests/mvcc_tombstone_visibility_test.rs`、`tests/mvcc_commit_test.rs`、`tests/group_commit_protocol_test.rs`、`tests/non_int_primary_key_test.rs`、`tests/index_write_atomicity_test.rs`、`tests/visibility_test.rs`、`tests/network_server_test.rs`、`tests/e2e_test.rs`、`tests/sql_differential_test.rs`、`tests/recursive_differential_test.rs`、`tests/structural_property_test.rs`、`tests/legacy_compat_test.rs`、`tests/fixtures/legacy/`。
- 文档与规则：`README.md`、`.agents/docs/SNAPSHOT.md`、`.agents/memory/project-model/M13-async-execution-principles.md`、`M19-batched-full-regression.md`、`M20-defect-carrying-closure.md`、`M22-unified-diagnostics-interface.md`、`M23-autopilot-defect-in-place.md`、`.agents/runbooks/m19-batched-full-regression.md`、`.agents/docs/milestones/MS68-serializable-isolation.md`、`.agents/issues/ISS70-no-serializable-isolation-level.md`、`ISS85-default-isolation-auto-commit-concurrent-row-write.md`、`ISS86-group-commit-commit-by-id-tx-versions-leak.md`、`.agents/analysis/2026-12-15-product-direction-and-server-protocol.md`。
