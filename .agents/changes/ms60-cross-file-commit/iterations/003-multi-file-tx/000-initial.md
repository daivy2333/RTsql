# Iteration 003 / Cycle 000: 显式多文件事务与取消联动——参与事务、组提交/回滚接线与语句级崩溃/取消矩阵

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T8、T9、T10（`tasks.md` 任务清单 Iteration 003 行）
- Inherited scope: 需求 R1、R2、R3、R9、R12 与场景 S1、S2、S5、S6、S7、S10、S11 的语句级面（`proposal.md`）；设计 D1–D6、D10、D11、D15（`design.md`）；change 级约束——验证分级 Iteration 003 分批全量（M19 配方，`tasks.md` Iteration 003 Verification boundary）、测试串行（`-j 2` 构建、`--test-threads=1`、批间串行）、可归因质量门（clippy all-targets 退出码 0、触及文件 fmt 0 差异）、`proposal.md`「明确不做」全表；Iteration 000/001/002 已交付成果零回退（ISS46/47 网络面、WAL 组记录/恢复判定/检查通道/checkpoint 门控/协调者原语、ISS48 断言同步）。
- Excluded scope: 调用方操作全部（CALL 语句面、操作注册表——Iteration 004 的 T11–T13；本 Iteration 只交付其守卫登记**机制**，消费点在 004）；附加 DDL/CTAS 目标拒绝解除；统一跨文件快照/组读视图（A5）；组协议原语语义与签名变更（T7 已接受交付面）；位点格式与 `src/wal/checkpoint.rs`（D4）；网络协议面；fsync 成本优化；`cross_db_query_test` 既有 21 例的任何改动（R8 见证面，本 Iteration 零触碰）。

**Objective**

显式事务跨文件写入全链可用（语句级）：显式主库事务内附加库写目标不再 0A000 拒绝——写目标命中附加路由时在该文件开启本逻辑事务的参与事务（每文件每逻辑事务一个，跨语句存活），语句在该文件自身事务内执行，同事务后续读看到本事务写入（读己之写）；COMMIT 检测参与注册表非空时走 `GroupCoordinator::commit_group` 两阶段组提交（决议前段/决议/分离提交段沿用 T7 已接受语义，本地可见性收敛后返回），ROLLBACK 与 CLI 全部退出路径联动回滚全部参与文件（既有中止路径），组状态解决先于各文件 close；语句级崩溃四窗、取消两态、决议后参与者刷盘失败自愈端到端全绿；单文件可观察行为不变（R12/S11，含「写盘失败仍 Ok」见证与 ISS45–48 零回退）。

**Investigation Facts**

- Starting point: 分支 `changes/ms60-cross-file-commit` @ `71f366d`（工作树干净，本展开前零产品改动）。Iterations 000/001/002 均已完成并被接受：000（T1 ISS46 `4a355b3` + T2-R1 ISS47 describe 链侧信道 `fa41856`，Review `17e08ad`/`cce1530`）；001（T3–T7 WAL 基础 `3ee8702`，Review `a11e617`——accepted，`iterations/001-wal-foundation/000-initial.md` Plan Review）；002（T14 ISS48 断言同步 `dabe51e`，Review `71f366d`——accepted，`iterations/002-iss48-fix/000-initial.md` Plan Review）。可沿用的验证结论（来源注明，覆盖未变化）：001 Act Response 当次真实运行——协议矩阵 `tests/group_commit_protocol_test.rs` 10 例全绿、`tests/group_recovery_test.rs` 5 例全绿、B0 lib/bins 554 passed / 0 failed / 1 ignored、clippy all-targets 退出码 0（`pipeline.rs:301` 基线 1 条保留）；002 Act Response 当次真实运行——`param_binding_test` 28 例全绿、lib 批 554/0/1 基线计数零回退、触及文件 clippy/fmt 0。**尚无「全量套件各批 failed 0」基线**：001 的全量分批 B9 因 ISS48 失败（基点既有，002 已修复），002 按分级不跑全量——本 Iteration 的 M19 分批运行建立首个全绿基线；分批中若出现新失败按异常定向审计处理并如实记录。Linux x86_64（WSL2），cargo/rustc 1.99.1；构建一律 `-j 2`、测试一律 `-- --test-threads=1`（M19）。
- Current-State Evidence（全部 2026-11-29 本 Plan @ `71f366d` 逐文件实读；行号对应 `71f366d`）：

**显式事务 API 与会话态（T8/T9 的接线面）**

1. `Database`（`src/database.rs`）pub 字段 :175-196（`buffer_pool` :176、`table_manager` :177、`transaction_manager` :178、`wal_writer` :181、`wal_buffer` :182、`schema_version` :189、`checkpoint_manager` :191、`isolation` :194）；私有会话态字段：`implicit_transactions: Arc<Mutex<HashSet<u64>>>` :215、`pending_group_ids: Arc<Mutex<HashSet<u64>>>` :220（T6 登记集合）、`path: PathBuf` :225；`path()` pub :394。`Database: Clone`（`PreparedStatement` 构造 `db: self.clone()` :1069 先例；全 Arc 字段 + PathBuf，廉价克隆；`Arc::new(database.clone())` 组装先例 :1346）。
2. 事务生命周期 pub API：`begin` :794-796（`transaction_manager.begin()`）；`commit` :805-826——`transaction_manager.commit(tx, &buffer_pool)` :818 → `maybe_auto_checkpoint` :819（MS26 T5 顺序合同：提交恒先于水位检查，诊断阶段包装 :808-825 对组路径同样适用）；`rollback` :1001-1021——`tx_version_tables(tx_id)` 解析表元数据 :1007-1017 → `transaction_manager.abort(tx, pool, tables)` :1018-1020（表不可解析显式报错，不静默跳过）；`execute_in_tx` :1034-1040 与 `execute_in_tx_with_params` :1045-1052 → `pipeline::execute_in_tx[_with_params]`（lib 在事务路径的 `RoutedTables` 恒空——附加写目标只在路由路径可达）。`statement_snapshot` pub(crate) :702-714：RR（默认）→ `None` :704；RC → `Snapshot::statement_view(本库 current_tx_id, reader_tx_id, active)` :705-712。`close` :1121-1127（`checkpoint_under_session_gate` :1122 → `wal_buffer.shutdown` :1124）；显式 `checkpoint` :1157（`ResumeOnDrop` 守卫）；`checkpoint_under_session_gate` :1178-1207——回收 :1190 → 窄化发布 :1198 → **门控 `has_pending_groups()` :1204** → `quiesce` + 九步；`register_pending_group`/`unregister_pending_group`/`has_pending_groups` :1220-1232。
3. `TransactionSession`（`src/transaction/session.rs` :19-86）：`tx: Option<Transaction>` :20；`begin` :48-59（重复 begin → `transaction already active`，原事务不动）；`commit` :64-69 与 `rollback` :74-79——**先 `self.tx.take()` 再调 `Database::commit/rollback`**（失败消息为纯文本合同，D3）；无事务时 `no active transaction`。单测 :88-206（roundtrip/回滚/重复 begin/无事务错误）。`TransactionManager`（`src/transaction/manager.rs`，Iteration 001 未触碰、行号与 001 Cycle 记载一致）：`begin` :87、`commit` :110、`abort` :158、`abort_by_id` :176（AbortTxn + 版本还原/索引墓碑 + 出活跃集——R2「既有中止路径」落点）、`active_transactions` :227、`record_version` :236、`tx_version_tables` :258、`current_tx_id` :283、`commit_by_id` :297（仅出活跃集）、`commit_mark_versions` :308（逐版本 `write_commit_tx_id` + `clear_all_visible`）。
4. 组协议原语（T7 已接受交付面，`src/transaction/group.rs`，本 Iteration **只消费不改语义**）：`GroupMember{db: Arc<Database>, tx_id}` :44-47；`GroupCommitError` :53-64（`PrepareFailed`/`DecisionFailed`/`NoWalChannel`）；`PreparePhaseGuard` :93-128（Drop → spawn unwind 全员）；`abort_member` :143-163（按该库 `tx_version_tables` 解析表元数据 → `abort_by_id`——**私有**，T9 复用时 pub(crate) 化）；`unwind_members` :166-171（全员 abort + 注销未决组）；`commit_member` :176-213（`CommitTxn` + `append_and_wait_checked` + `commit_mark_versions` + `commit_by_id` + 注销；检查等待 Err → 跳过本地提交并**保留**未决登记——T6 门控保准备记录，恢复自愈）；`GroupCoordinator::commit_group(primary, participants)` :234-317：组 id 进程内单调 :239 → 主库路径捕获 :241 → 通道先验 :249-251（`NoWalChannel` 早退，未登记未落记录）→ 先落册后落记录 :254-256 → 决议前段持守卫逐成员 `GroupPrepare` + 检查等待 :260-277（失败 → `unwind_members` 等待完成 + 返回 `Err`）→ 暂停点一 :280 → 主库 `GroupDecision(commit)` + 检查等待 :282-297（失败 → unwind + `Err`）→ `disarm` :300 → **决议后段 `tokio::spawn` 分离驱动** :304-309（外部 future 丢弃不取消——S5 决议后丢弃 → 提交完成；成员提交批失败静默保留未决登记）→ 暂停点二 :313 → `Ok(group_id)`。**已接受合同（group.rs 模块文档 :9-19 + 001 Review）：决议持久化成功后原语不再返回错误**；001 协议矩阵窗三断言 `handle.await.unwrap().unwrap()`（`group_commit_protocol_test.rs` :381）——成员提交批失败时 `commit_group` 仍 `Ok`。两枚暂停点 `arm_group_prepare_window`/`arm_group_decision_window`（`src/transaction/group_window.rs` :75-77/:86-88，按主库 db 路径布防、一次消费、默认不生效）+ `WalFsync` 注入（`db.arm_io_failure`，per-Database 独立单元）。

**pipeline 语句执行面（T8 的改造点）**

5. 路由上下文：`RoutedTables = HashMap<String, RoutedTable>` :47；`RoutedTable{db: Arc<Database>, local_name}` :52-55；`AttachRoute` :63-80（会话级别名表，`db_for_alias` :77）。计划期路由判定 `plan_stage_routed`/`plan_stage_impl` :223+（附加 DDL 目标标记 :258/:278、`mark_attached_table` :301-306——计划期附加 DDL/CTAS 拒绝面，本 Iteration 不触碰）。
6. **auto-commit DML 臂**（`execute_stage_routed` :578-691，对照面——零改动）：目标名提取 :584-590 → `routed_db(routed, database, &target_name)` :595 → 目标库 `begin` :612 + `implicit_tx_guard` :618 → `create_executor_from_plan(plan, database, Some(target_tx_id), None, routed, &budget)` :628 → 失败 abort 整语句 :659-675 / 成功 `target_db.commit(tx)` :681。**执行器资源合同**：DML 节点经 `routed_db` 取目标库资源，`tx_id` 参数即版本头/WAL 记录/`record_version` 的 tx id（`InsertExecutor` `self.tx_id` 消费点 `src/executor/insert.rs` :256/:274/:280/:290；DML 构造臂 `src/pipeline.rs` :2658-2720 逐臂 `db.buffer_pool`/`db.transaction_manager`/`db.wal_buffer` 取目标库）——**传入目标库自身的事务 id 即在该文件事务内执行**。
7. **显式事务入口**：`execute_stage_in_tx_routed` :1312-1453（CLI 与 lib 路由在事务执行的唯一叶子）：只读拒绝 :1321-1323（25006，**优先级高于一切事务内拒绝**）；**附加写 0A000 拒绝 :1327-1329**（消费 `attached_write_in_tx_rejection` :801-821——Insert/Upsert/InsertSelect/Update/Delete 目标命中路由表即拒绝，先于执行器构造）；预算与列元数据 :1332-1335；DDL 臂 :1337-1365（主库目标立即生效）与事务内 CTAS/INDEX/ANALYZE/DROP INDEX/ALTER/TRUNCATE 点名拒绝 :1366-1401（0A000 族——**全部保留不动**）；`InsertSelect` 臂 :1402-1427（主库目标：源物化用会话事务语句快照 :1407、归一后递归回 `_` 臂 :1426）；**`_` 通用臂 :1428-1452**——`statement_snapshot(Some(tx_id))` :1433（**主库 tx id 的快照对象穿线到全部扫描**）→ `create_executor_from_plan(plan, database, Some(tx_id), statement_snapshot, routed, &budget)` :1434-1442 → 失败返回 Err、**事务保持活跃**（无语句级 abort——`explicit_tx_test.rs::explicit_tx_survives_failed_statement` :242-298 既有合同：失败语句报错、事务 Active 可继续、无自动回滚）。
8. **扫描臂与可见性机制**（读己之写的机制基础）：`create_executor_from_plan` :2530 起——扫描臂经 `routed_db` 取**所在库**的 buffer_pool 与 transaction_manager（Scan :2558-2568 `with_tx_manager(Some(db.transaction_manager.clone()))`；DataScan :2570-2584；IndexScan :2586-2598；IndexScanAll/IndexRangeScan :2600+:2628+），**snapshot 参数从入口统一穿线**（含子查询/派生表重建臂递归——快照在扫描叶逐臂生效）。可见性（`src/executor/data_scan.rs`）：快照 `Some` 时逐槽过滤 `is_visible || is_visible_self` :536-551；**快照 `None`（RR 默认）时不做逐槽过滤、版本直接产出**（未被抑制者）——未提交版本（`commit_tx_id: None`）在抑制判定中不抑制他人（:411-414）、墓碑删除者按扫描起点活跃集抑制（:403-409，活跃集取该文件自身 tx_manager :421-427）。**结论**：参与文件扫描在 RR 下天然可见本参与事务的未提交写（同一机制即主库单文件在事务读的现状）；RC 下快照必须来自**参与文件自身**的 `statement_snapshot(Some(参与 tx id))`——现状主库快照穿线（:1433）把主库 tx id 带进附加库可见性判定，即 D10 禁令「不得使用主库 tx id（tx-id 空间按库独立）」的违规面，也是 RC 下读己之写失效的根源。

**CLI 会话与收口（T9 的验证面——代码零改动，漏斗已齐）**

9. 语句分派（`src/cli/mod.rs`，one-shot 与交互会话共用 `execute_statement` :1251-1373）：ATTACH 注册臂 :1259-1271；事务语句三分派 :1294-1311（`TxStatementKind::Begin/Commit/Rollback` → `tx_session.begin/commit/rollback(ctx.db)`）；普通语句 :1322-1350——`AttachRoute::new(ctx.attach_session.dbs.clone())` :1326 → `plan_stage_routed` :1330 → **`tx_session.tx_id()` 有值走 `execute_stage_in_tx_routed(ctx.db, plan, tx_id, &routed)` :1337、无值走 `execute_stage_routed` :1338**。
10. one-shot（`run_sql` :1375-1451）：逐语句 `execute_statement`，失败先 `rollback_session` :1420 再映射退出状态；正常收尾活跃事务显式回滚 :1441-1447（stderr `uncommitted transaction was rolled back at exit`，退出码 0）；`rollback_session` :1457-1469 → `session.rollback(db)` → **`Database::rollback`**。
11. 交互会话（`src/cli/session.rs`）：`run_session` :249-283（`TransactionSession::new()` :263；返回前统一 `rollback_at_exit` :281）；`session_loop` :289+ 的全部退出臂都先 `rollback_session`：SIGTERM :339/:394、非 TTY SIGINT :343/:398、TTY SIGINT :349、EOF/Boundary 出口经 `run_session` 收口；`rollback_at_exit` :595-605 → `tx_session.rollback(db)` → **`Database::rollback`**。**结论：S7 的三退出路径（正常 EOF、SQL/输出错误、信号）全部经 `tx_session.rollback(db)` 单点漏斗——T9 在 `Database::rollback` 内接组回滚即自动覆盖全部 CLI 路径，`src/cli/**` 零改动。**
12. 收口顺序（`execute_command_inner_mode` :1068-1109 → `finish` :1025-1058）：work 返回/取消后 `close_attached_databases` :1035（逐个 close，:1114-1129）**先于**主库 `db.close()` :1045——回滚发生在 work 返回前（`run_sql` 尾 :1441 / `run_session` :281），即**组状态解决先于各文件 close** 的顺序由既有结构保证；若回滚失败残留未决组，T6 门控使各文件 close 的 checkpoint 跳过截断（:1204），记录物理保留。`AttachSession` :1139-1151（`dbs: HashMap<String, Arc<Database>>`）；`attach_database` :1168-1208（`resolve_db_path` :1181、存在性前置 :1184、主库同源参数打开 :1193、只读随主库 :1165-1167）。

**既有测试面（T8 重写对象与 T9/T10 夹具先例）**

13. `tests/cross_db_dml_test.rs`（1276 行）：头注场景映射 :1-27；**R3/S1 拒绝用例 `attached_dml_in_active_tx_rejected_and_main_rolled_back` :386-413**（CLI 形态，5 种附加写语句循环断言 `inside a transaction` 失败 + 主库回滚 + 附加不变——**按 R3 新语义重写**，design「风险与回滚」明示行为变更是需求本体）；`readonly_attached_dml_rejected` :415-432（**保留**——只读优先级不变）；DDL/CTAS 拒绝 :438-457（保留）；**`routed_write_rejections_carry_sqlstate` :929-1045**——lib 形态：显式事务附加写 0A000 臂 :974-987（**按 R3 重写**）、主库事务 + 附加源 SELECT 成功臂 :990-1004（**保留**）、只读臂 :1008-1045（保留）；lib 夹具 `routed_plan`（plan_stage_routed + routed 构造）:1249-1260、`run_cli` CLI 夹具 :63+。`tests/cross_db_query_test.rs`（619 行 21 例，全 auto-commit，无 BEGIN——R8 见证面零触碰）。
14. 协议级夹具先例（`tests/group_commit_protocol_test.rs`，693 行，T10 语句级矩阵的形态来源）：`open_member` :46-55（open + 建表 + 显式事务未提交 INSERT + `do_flush`）；`wait_active_empty` :59-82（活跃集清空轮询锚点，5s 界）；崩溃形态 = 句柄 drop 不 close（`ddl_crash_recovery_test.rs` 先例）；取消 = `tokio::spawn(commit_group)` + `JoinHandle::abort` 于暂停点（:285-295——T10 语句级改 spawn `Database::commit` 同型）；S2 窗三/S10 构造 = 准备窗定位 + 失败成员 `arm_io_failure(WalFsync)` + `gate.release()`（:366-381）；`wait_wal_has` WAL 锚点。`tests/tx_statement_test.rs` one-shot CLI 事务形态（`BEGIN; INSERT; COMMIT` :266-290）；`tests/cli_session_test.rs` 信号夹具 :760-830（交互会话 spawn + `libc::kill(SIGINT/SIGTERM)`——T9 S7 信号臂先例）。
15. 全量配方（M19 runbook `.agents/runbooks/m19-batched-full-regression.md`）：规划时点 `ls tests/*.rs | sort` N=176；本 Iteration T9/T10 各新增一个集成测试文件 → **执行时点 N≈178**，`B = ceil(178/12) = 15` 个文件批（2 批 × 11 + 13 批 × 12 = 178）+ B0（`--lib --bins`）共 16 批——**批切分以 Act 执行时点实际 `ls tests/*.rs | sort` 输出重算，不沿用本段数字**（001 先例）；批内 `--test-threads=1`、`-j 2`、批间严格串行、逐批记录退出码与计数；覆盖对账按 runbook。CLI 相关既有批：`cli_session_test`/`cli_test`/`session_lifecycle_test`/`attach_session_test`/`readonly_session_test`/`cli_main_profiling_test`（随字典序批自然覆盖，质量门阶段可另跑定向批）。

**Code and Critical Path**

T8（参与事务与读己之写）：`src/pipeline.rs::execute_stage_in_tx_routed` 的 :1327 拒绝点改造为参与开启点——DML 目标（Insert/Upsert/InsertSelect/Update/Delete，目标提取逻辑即 :802-811 现有 match）命中 `routed` 时：按（主 tx id，目标库）查参与注册表，未命中 → `目标库.transaction_manager.begin()` 开参与事务并登记（注册表面在主库 `Database`，T9 消费）；执行器以**参与事务 id** 构造（`_` 臂的 `Some(tx_id)` 按目标归属分流——附加目标传参与 tx id，主库目标传主 tx id，资源经既有 `routed_db` 合同解析）；语句失败返回 Err、参与事务保持活跃（镜像主库语句级失败语义）；`attached_write_in_tx_rejection` 的 0A000 错误面随之消失（函数体复用为目标解析助手或删除——复用优先，孤儿不留）。读臂：`create_executor_from_plan` 各扫描臂对「命中路由且该库在参与注册表」的表按**参与库自身** `statement_snapshot(Some(参与 tx id))` 解析快照（RR 下为 `None`——与现状字节一致；RC 下修复主库 tx id 误用并交付读己之写）；非参与文件与主库扫描维持现状。

T9（组提交/回滚接线与收口）：`src/database.rs` 增参与注册表（主 tx id → 参与成员清单，会话内内存）+ pub(crate) 登记/查询/清除面；`commit` :818 处分流——注册表非空 → `GroupCoordinator::commit_group(GroupMember{db: Arc::new(self.clone()), tx_id}, participants)`（`Database: Clone` :1069 先例）→ **收敛等待**（逐成员轮询其库 `active_transactions` 至成员 tx id 全部移出，有界——`wait_active_empty` :59-82 先例形态；决议已持久即终局，超时不改变提交结论，仅本地可见性收敛）→ 清注册表 → `maybe_auto_checkpoint` :819 照常；空 → 既有路径逐字节不变；`commit_group` 返回 `Err` → 清注册表 + 尽力中止 roster 全员（已中止容忍——`abort_member` 的 `let _ =` 容错先例 :158-162）→ 原错误返回（S9 形态：提交返回错误、组按 abort 解决、重开不生效）。`rollback` :1018 处分流——注册表非空 → 逐参与文件复用既有中止路径（`group.rs::abort_member` pub(crate) 化）+ 主库既有 abort :1018-1020 + 清注册表；不写 `GroupDecision(abort)`（R2 机制文）。守卫机制：多文件隐式事务守卫组合面（004 的 CALL 消费）——per-db `implicit_tx_guard` :834 的组合封装 + 单元测试（守卫析构登记 → 该参与文件下一写触发点回收 → abort）。

T10（语句级矩阵）：新集成测试文件——S2 四窗语句层复验（BEGIN + 两文件写 + `tokio::spawn(db.commit(tx))` + 两枚暂停点/`WalFsync` 注入 + 句柄 drop + 重开断言，形态照 `group_commit_protocol_test.rs` 夹具 :46-82/:355-405）；S5 取消两态语句层；S10 自愈；R12 语句级见证（单文件 BEGIN/COMMIT 经 `Database::commit` 空注册表路径 → `wal_records` 直读断言两文件均无组记录）；S11 由全量分批见证。

**Plan 级解释注记（供 Review 对照，非设计修订）**

1. **S1 失败边界「附加语句回滚该文件参与事务」的实施语义**：proposal S1 失败边界括号句与 D10「语句级失败语义不变」及 S1 自身「事务保持活跃可继续（沿既有语句级失败语义）」并读，裁定为——附加语句失败返回 Err，**参与事务保持活跃**（镜像主库既有合同 `explicit_tx_survives_failed_statement` :242-298：失败语句报错、事务 Active、无自动回滚；约束校验先于写入故失败语句零残留），**不中止参与事务**——中止将丢失此前语句对该文件的已写内容并破坏「每文件每逻辑事务一个，跨语句存活」（D10）。权威 = D10 全句 + S1 边界尾句 + 既有显式事务合同；若按字面读法「失败即中止参与事务」，与 D10 及跨语句存活直接冲突，属验收边界变化，届时 replan 处置。
2. **R6/S10 第三行「提交返回错误」与 T7 已接受分离段语义**：决议持久化即提交终局（group.rs 模块文档 :9-19、001 Plan Review「S10 闭环」、协议矩阵窗三 :381 断言 `Ok`）——决议后参与者的提交批失败**不再**以错误形态上抛（该时点提交已成立，报错将违反 R2「提交已完成但结果未送达视为已提交」合同）；其协议面处置 = 跳过本地提交并保留未决登记（T6 门控保记录）→ 恢复决议自愈。S10 语句级验证 = 窗三自愈形态（提交返回 `Ok`、失败成员 `CommitTxn` 缺席、重开全体生效）；`tasks.md` T10 Required 原文「S10 决议后参与者刷盘失败自愈」同口径。S9 的「提交返回错误」不受影响——准备失败在决议前段，`commit_group` 返回 `Err` → 语句级 COMMIT 返回错误。R6 第三行的「错误上抛」在检查通道层成立（`append_and_wait_checked` 得 `Err`），只是该 `Err` 消费于分离段而非调用方返回值——检查通道机制面与 R6 一致，返回值语义以本注记为准。
3. **组成员登记时机（A2 落地）**：参与登记发生在「DML 目标命中附加路由」的语句执行臂（写尝试面）；只读访问不登记（A2 原文）。仅发起过写尝试（含语句失败）的附加文件以参与成员身份进组——空参与事务的组记录（`GroupPrepare` 无对应数据记录）在恢复判定中平凡一致（commit → 无 redo 内容；unwind → 无可中性化版本），不引入语义风险；相比「仅登记语句成功者」省去失败路径的成员摘除分支（摘除会破坏「每文件每逻辑事务一个」的注册表不变量），取最小机制。

**Task Definitions**

### T8: 显式事务附加库写入解除与参与事务（读己之写）

- Requirement/Scenario: R3 / S1、S6（S1 失败边界与 S6 读己之写、ROLLBACK 完整性由 T9 完成接线后复验）
- Depends on: None（Iteration 001 原语已就位——Starting point 沿用）
- Targets: `src/pipeline.rs::execute_stage_in_tx_routed`（:1327 拒绝点 → 参与开启点；`_` 臂 :1428-1452 的执行器 tx id 按目标归属分流）；`src/pipeline.rs::attached_write_in_tx_rejection`（:801-821——0A000 错误面解除；目标提取 match 复用为参与解析助手，若无剩余消费者不留孤儿）；`src/database.rs`（参与注册表字段 + pub(crate) 登记/按库查询/清除面——主 tx id 键、成员 = 附加库 `Arc<Database>` + 其自身参与 tx id）；`src/pipeline.rs::create_executor_from_plan` 扫描臂（:2558-2598 及 :2600+ 索引扫描臂——参与文件快照按参与库自身 `statement_snapshot(Some(参与 tx id))` 解析，非参与维持穿线现状）；`tests/cross_db_dml_test.rs`（:386-413 重写、:974-987 重写、S6 新增用例、头注 witness 行 :1-27 同步）
- Current behavior: 显式事务内附加写 0A000 点名拒绝（:1327，先于执行器构造）；附加读臂无参与概念——主库快照对象（RR 下 `None`、RC 下主库 tx id 读者）穿线到附加扫描（:1433 → 扫描臂），RC 下主库 tx id 进入附加库可见性判定（tx-id 空间误用，D10 禁令面）；lib 在事务路径路由表恒空（`execute_in_tx` :1034 → `execute_stage_in_tx` :1302 → `RoutedTables::new()`）不受影响。
- Required behavior: (a) 显式事务（`TransactionSession` 或 `Database::begin` + 路由执行）内附加写目标语句成功执行——写目标命中路由 → 该文件参与事务开启（其自身 `transaction_manager.begin()`，每逻辑事务每文件一个：已登记即复用同一参与 tx id，跨语句存活）并以参与 tx id 执行（版本头/WAL/`record_version` 落在附加文件自身，经既有 `routed_db` 资源合同）；(b) 同逻辑事务内对已参与文件的后续 SELECT 看到本事务写入（读己之写——RR 与 RC 两隔离级；RC 经参与库快照 + 参与 tx id 读者）；(c) 主库目标语句、附加只读源、非参与附加读行为逐字节不变（RR 主路径零变化）；(d) 附加 DDL/CTAS 目标与事务内 CTAS/INDEX/ANALYZE/DROP INDEX/ALTER/TRUNCATE 拒绝不变（:1366-1401 全保留）；只读会话 25006 优先级不变（:1321 先于参与开启）；(e) 语句失败 → Err、主库与参与事务均保持活跃可继续（解释注记 1）；(f) 主库 tx id 不写入附加文件任何记录/可见性判定（D10 禁令——RC 见证用例固化）；(g) 注册表登记/查询/清除面就位（T9 消费；本任务不清除——清除点在 T9 的 commit/rollback 分流）。
- Preserve: `execute_stage_routed` 全函数（:436-733，auto-commit 面零改动——对照臂 :578-691 逐字节）；`readonly_rejection` 与其优先级；事务内 DDL 拒绝族；`InsertSelect` 主库目标臂语义（:1402-1427）；`execute_in_tx`/`execute_in_tx_with_params` 空路由路径；T7 原语与全部 WAL/恢复/门控交付面；`cross_db_query_test` 21 例与 `cross_db_dml_test` 未重写用例（含 :990-1004 主库事务 + 附加源 SELECT 臂）零回退。
- Forbidden: 修改 auto-commit 执行臂或执行器资源合同（`routed_db`/DML 构造臂）；移除只读拒绝或改变其优先级；解除事务内 CTAS/INDEX/ALTER/TRUNCATE/附加 DDL 拒绝；主库 tx id 传入附加文件的执行器或可见性判定；提交/回滚的组接线（T9 范围）；改 T7 原语签名或语义；新增 WAL 记录类型。
- First test: `tests/cross_db_dml_test.rs` 重写 :386-413 为新用例（建议名 `attached_dml_in_active_tx_reads_own_writes_and_rolls_back_at_exit`，CLI 形态）：`ATTACH 'o' AS o; BEGIN; INSERT INTO t VALUES (3, 'c'); INSERT INTO o.u VALUES (5, 'z'); SELECT tag FROM o.u WHERE id = 5`（同会话同事务）→ 断言 SELECT 见到 `'z'`（读己之写）→ 不 COMMIT 结束 → 重开两文件断言均无该写（退出回滚丢弃）——**现状 RED**：第 4 语句 0A000 `inside a transaction` 失败（:401 现断言）；命令 `cargo test -j 2 --test cross_db_dml_test -- --test-threads=1`。lib 形态 S6 用例同批新增（`routed_plan` 夹具 :1249：`main.begin()` + 路由 INSERT + 路由 SELECT 可见 + `main.rollback` 后重开不可见）；RC 见证用例（附加库 `open_with_isolation` RC + 参与 tx 读己之写）随实现同批补入。
- GREEN condition: 同命令重写用例与新增用例全绿；`cargo test -j 2 --test cross_db_query_test --test explicit_tx_test -- --test-threads=1` 全 0 failed（R8 见证 + 显式事务既有合同）；`cross_db_dml_test` 未重写用例全绿（只读/DDL/路由名等既有面）。
- Verification: 见下方 Verification 表 T8 行。
- Stop when: 执行器 tx id 无法按目标归属分流而不改动 DML 构造臂合同（:2655 注释契约调查有误）；参与库快照解析在扫描臂不可达（递归重建臂快照穿线与逐臂解析冲突）；参与事务开启与 `statement_snapshot` 的调用次序出现借用/所有权冲突且无等价最小形态；重写用例在 T8 完成后仍失败于非 0A000 的新面（执行依据缺口）。

### T9: COMMIT/ROLLBACK 组接线与会话收口、回收扩展

- Requirement/Scenario: R1、R3、R9 / S1、S6、S7、S9（S9 形态——准备失败提交错误）
- Depends on: T8
- Targets: `src/database.rs::commit`（:818 分流——注册表非空组提交路径 + 收敛等待 + 清册 + `maybe_auto_checkpoint` 照常；`commit_group` Err 清册 + 尽力中止 + 原错误返回）；`src/database.rs::rollback`（:1018 分流——注册表非空组回滚路径）；`src/database.rs`（参与注册表消费面：非空判定、成员清单取出）；`src/transaction/group.rs`（`abort_member` 路径 pub(crate) 复用或等价最小暴露——**不改 `commit_group`/unwind/暂停点语义**）；`src/database.rs`（多文件隐式事务守卫组合面——`implicit_tx_guard` :834 的 per-db 组合封装，004 的 CALL 消费机制）+ 守卫单元测试；`tests/group_tx_session_test.rs` 新集成测试文件（S1 全链、S6 回滚、S7 三退出路径、S9 形态、R12 单文件见证、组解决先于 close）
- Current behavior: `commit` :805-826 仅主库单文件（`transaction_manager.commit` + 水位检查）；`rollback` :1001-1021 仅主库单文件；CLI 三退出路径经 `tx_session.rollback(db)` 全部漏斗到 `Database::rollback`（调查事实 10/11——CLI 代码零改动即覆盖参与者）；参与注册表在 T8 就位但无消费点。
- Required behavior: (a) 组提交：注册表非空时 `Database::commit` 走 `GroupCoordinator::commit_group`（主库自身为 roster 首成员——主库有写即参与者之一，D2）→ 两阶段记录面（两文件 `GroupPrepare` + 主库 `GroupDecision(commit)` + 各自 `CommitTxn`，`wal_records` 直读可断言）→ 收敛等待（逐成员 tx id 出各库活跃集，有界轮询；决议已持久即终局，超时不改变提交结论）→ 返回 `Ok` 后同会话立即 SELECT 可见（`commit_mark_versions` 已完成——RC 下可见性正确性依赖此收敛）；`maybe_auto_checkpoint` 顺序合同不变（提交恒先于水位检查）。(b) 组回滚：注册表非空时 `Database::rollback` 逐参与文件走既有中止路径（`abort_by_id` + 版本还原 + 出活跃集）+ 主库既有 abort + 清册；**不写 `GroupDecision(abort)`**（R2 机制文 = 本地 `AbortTxn`，恢复分类直接判中止）。(c) S7 三退出路径联动：one-shot 尾部回滚（:1441）、语句失败收口回滚（:1420）、交互 EOF/信号回滚（`session.rs` :281/:339/:343/:349/:394/:398）经同一漏斗覆盖参与文件——重开两文件均无未提交写；stderr 文案形态不变；exit 码语义不变。(d) 组状态解决先于各文件 close（既有 `finish` 顺序 :1035/:1045 + 回滚在 work 返回前——测试断言 close 后无未决残留）。(e) S9 形态：准备阶段 `WalFsync` 注入某成员 → `commit_group` 返回 `Err(PrepareFailed)` → 语句级 COMMIT 返回错误 → 重开两文件该事务均不生效、无未决组残留（恢复无决议查询）。(f) R12 语句级见证：单文件显式事务 COMMIT 走既有路径逐字节不变（注册表空——两文件 WAL 均无组记录，直读断言）；单库 ROLLBACK/收尾行为与文案不变。(g) 提交错误路径清册 + 尽力中止（解释注记 1 的容错先例 :158-162——已中止成员容忍）。(h) 守卫机制：组合守卫析构 → 各参与文件 `implicit_transactions` 登记 → 各文件下一写触发点回收（既有 `reclaim_abandoned_implicit_transactions` :848 机制，per-db）。
- Preserve: `commit_group`/unwind/暂停点/检查通道语义与签名（T7 已接受矩阵零回退——`tests/group_commit_protocol_test.rs` 10 例继续全绿）；`maybe_auto_checkpoint` 顺序与 T6 门控；CLI 全部文件零改动（`src/cli/**` 不在 diff）；`uncommitted transaction was rolled back at exit` 等既有文案；close 失败点名形态（:1121-1129）；单库事务路径字节不变（注册表空分流）；`explicit_tx_test` 全部既有合同。
- Forbidden: 改 `commit_group` 签名/决议语义/分离段取消合同；给 ROLLBACK 或 unwind 写 `GroupDecision(abort)`；动 `src/cli/**`、`src/network/**`、`src/wal/checkpoint.rs`、位点格式；组状态跨会话持久化（A13）；为收敛等待新增专用协议字段或判定层（活跃集轮询是既有可观察锚点）。
- First test: `tests/group_tx_session_test.rs` 新增 S1 全链用例（CLI 形态，`run_cli` 夹具沿 `cross_db_dml_test.rs` :63 先例）：`ATTACH 'o' AS o; BEGIN; INSERT INTO t VALUES (3, 'c'); INSERT INTO o.u VALUES (5, 'z'); COMMIT` → 重开两文件断言两行均在 + 主库 WAL 含 `GroupDecision(commit)`、两文件各含 `GroupPrepare` 与 `CommitTxn`（lib 形态 `Database::begin` + 路由执行 + `db.commit(tx)` 同型断言）——**现状 RED**（T8 后 COMMIT 不组提交：主库行在、附加行随会话收尾回滚丢失）。命令 `cargo test -j 2 --test group_tx_session_test -- --test-threads=1`。
- GREEN condition: 同命令全绿（S1 全链 + S6 回滚 + S7 三退出路径〔one-shot 失败、one-shot 尾部、交互 EOF、SIGTERM 信号——信号夹具沿 `cli_session_test.rs` :760-830 先例〕+ S9 形态 + R12 见证 + close 顺序）；`cargo test -j 2 --test tx_statement_test --test cli_session_test --test session_lifecycle_test --test attach_session_test --test explicit_tx_test --test statement_cancellation_test --test cross_db_dml_test -- --test-threads=1` 全 0 failed（CLI 面 + 显式事务 + 取消 + T8 交付面零回退）；lib 批守卫单元与注册表单元绿。
- Verification: 见下方 Verification 表 T9 行。
- Stop when: 收敛等待无法用各库活跃集锚定（分离段成员提交不更新活跃集——调查有误）；`commit_group` Err 后的清册/尽力中止与 `TransactionSession` 的 tx-take 语义冲突产生双中止不一致；CLI 漏斗调查有误（存在不经 `Database::rollback/commit` 的参与者退出路径）；组提交路径与诊断阶段包装（:808-825）出现语义冲突。

### T10: 语句级端到端崩溃/取消矩阵

- Requirement/Scenario: R1、R2、R12 / S2、S5、S10、S11、S17（S17 由既有 `index_write_atomicity_test` 随全量批见证）
- Depends on: T8、T9
- Targets: `tests/group_statement_matrix_test.rs` 新集成测试文件（lib 管线真实文件 + CLI spawn 形态；**本任务零产品代码改动**——纯验证任务）
- Current behavior: T7 矩阵为协议级（直接调 `commit_group` 原语 + `GroupMember` 手工构造）；语句级（`Database::commit` 经注册表分流 / 路由语句执行）的崩溃/取消/自愈矩阵不存在。
- Required behavior: (a) S2 四窗语句层复验——BEGIN + 主库与参与文件写入（`execute_stage_in_tx_routed`/CLI）+ `tokio::spawn(db.commit(tx))` + 受控定位（窗一：准备批 `WalFsync` 注入 → commit `Err` → 全体不生效；窗二：`arm_group_prepare_window` 定位 → `JoinHandle::abort` 决议前丢弃 → 全体不生效〔unwind `AbortTxn` 在册、无 `GroupDecision`〕；窗三：准备窗定位 + 失败成员 `WalFsync` 预布防 + `gate.release()` → 决议持久 → 丢句柄（drop 不 close）→ 重开全体生效含补提交；窗四：全提交后 → 全体生效）；(b) S5 取消两态语句层——决议前丢弃：全体回滚、（同会话或重开后）补一条独立单文件语句成功；决议后丢弃（`arm_group_decision_window` 定位）：分离段完成提交、重开全体生效；(c) S10 决议后参与者刷盘失败自愈——提交返回 `Ok`（决议已持久，解释注记 2）、失败成员 `CommitTxn` 缺席且未决登记保留（T6 门控见证：该文件 close 的 checkpoint 跳过截断）、重开（含仅重开参与者的 S3 形态）全体生效；(d) R12 语句级见证——单文件 `BEGIN`/`COMMIT` 经注册表空分流 → 既有提交路径：两文件 WAL 均无 `GroupPrepare`/`GroupDecision`（`wal_records` 直读断言）+ 既有恢复/取消/checkpoint 面随全量批全绿（S11）。
- Preserve: 暂停点先例形态（路径限定、一次消费、默认不生效、仅测试装载、不携带运行身份）；断言直读文件/查询结果（`wal_records`/`rows`——不建判定层）；T8/T9 交付面零回退；`group_commit_protocol_test.rs` 与 `group_recovery_test.rs` 零改动。
- Forbidden: 任何产品代码改动（`src/**` 不在本任务 diff）；新增暂停点、`IoFailPoint` 变体或注入机制；为矩阵可观察性新增身份机制、专用协议或判定层；改 T7/T4 既有测试文件。
- First test: 矩阵用例书写完成即运行（T8/T9 已交付其依赖行为）——命令 `cargo test -j 2 --test group_statement_matrix_test -- --test-threads=1`，**预期全绿**；任一用例失败 = T8/T9 交付面缺陷，按对应 Task Definition 的 Targets/修复面定位处理（属既有 Acceptance 的有限修复，受其执行依据约束）并在 Act Response 记录；失败指向执行依据本身缺口时 Stop。
- GREEN condition: 同命令全绿（四窗 + 两态 + 自愈 + 见证）；全量分批 M19 各批 failed 0（S11——`statement_cancellation_test` 9 例、`index_write_atomicity_test` 5 例、恢复/checkpoint/`explicit_tx` 既有面随批见证）。
- Verification: 见下方 Verification 表 T10 行。
- Stop when: 某崩溃窗在语句层不可达（暂停点按主库路径布防与 `Database::commit` 分流路径不匹配——接线调查有误）；矩阵断言需要产品行为变化才能满足（T8/T9 交付面与 Task Definition 冲突）；取消两态的同步锚点在语句层形态中失效（分离段/守卫在 `db.commit` 包装下行为与协议级不一致）。

**Invariants**

- 单文件可观察行为不变（R12）：注册表空路径（`Database::commit`/`rollback`、`execute_stage_routed`、`execute_in_tx`）逐字节不变；`explicit_tx_test`、`statement_cancellation_test`（9）、`tx_statement_test`、CLI 批既有面全绿；「写盘失败仍 Ok」既有承诺不进入组路径之外的面。
- ISS45–48 零回退：`pg_extended_test`/`pg_messages_test` 等网络批与 `param_binding_test`（28 例）随全量批全绿；`src/network/**` 本 Iteration 零触碰。
- 旧格式兼容与协议字节不变：不新增 WAL 记录类型；既有 `0x01`–`0x0C` 编码与语义零改动；`0x0D`+ 与旧二进制视角的版本门槛拒绝不变；T3–T7 交付面（记录布局、检查通道、checkpoint 门控、协调者语义、暂停点）零改动。
- tx-id 空间按库独立（D10 禁令）：主库 tx id 不进入附加文件的任何记录、版本头、可见性判定；参与事务 id 只在其所属文件内使用。
- 组协议合同不变：决议持久化 = 提交终局；unwind = 既有中止路径（本地 `AbortTxn`），不写 abort 决议；成员提交批失败保留未决登记由恢复自愈（解释注记 2）。
- 语句级失败语义镜像主库（解释注记 1）：失败语句报错、事务保持活跃、无自动回滚——主库与参与文件同判。
- CLI 零改动：`src/cli/**` 不在本 Iteration diff；S7 覆盖由 `Database::rollback`/`commit` 分流经既有漏斗达成。
- 收敛等待不改提交结论：决议已持久即终局，等待仅本地可见性收敛，超时仍 `Ok`。
- 测试全程串行（构建 `-j 2`、`--test-threads=1`、批间串行——M19）；不新增身份证明机制或判定层；受控暂停点沿 `ddl_commit_window.rs`/`group_window.rs` 验收先例。

**Acceptance**

1. T8 参与面：显式事务附加写语句成功（0A000 解除）、参与事务每文件每逻辑事务一个跨语句存活、读己之写（RR + RC）、主库 tx id 零误用、附加 DDL/CTAS 与事务内拒绝族不变、只读优先级不变、auto-commit 面零变化。映射 R3、T8、`tests/cross_db_dml_test.rs` 重写与新增用例。
2. T9 接线面：组两阶段提交全链（S1）、组回滚全员（S6）、CLI 三退出路径联动（S7）、组解决先于 close、COMMIT 返回后同会话可见（收敛）、S9 形态提交错误、R12 单文件语句级见证、守卫多文件登记机制就位。映射 R1、R3、R9、T9、`tests/group_tx_session_test.rs`。
3. T10 矩阵面：S2 四窗语句层、S5 取消两态、S10 自愈、R12 WAL 直读见证。映射 R1、R2、R12、T10、`tests/group_statement_matrix_test.rs`。
4. 全量回归（分批 M19）：B0 + 全部文件批各自 failed 0（ISS48 修复后首个全绿基线；新失败按异常定向审计如实记录）、逐批计数保留、覆盖对账 zero missing/extra/duplicate；质量门（clippy all-targets 退出码 0——`pipeline.rs:301` 基线 1 条保留、触及文件 fmt 0 差异）；无 TODO/FIXME/unimplemented 残留。映射 `tasks.md` Iteration 003 Verification boundary、Invariants。

**Verification**

全部命令串行执行（`-- --test-threads=1`）；构建一律 `-j 2`（M19）。执行顺序：T8 RED → 实现 → T8 GREEN；T9 RED → 实现 → T9 GREEN；T10 矩阵书写即 GREEN（失败按其 First test 处置）；全部任务完成后先跑质量门（clippy → fmt，发现差异先修再继续——001 Cycle Finding 1 时序教训），后跑 B0 与全量文件批，保证全量结论产生于最终代码状态。

| 目的 | 命令 | 通过条件 |
|---|---|---|
| T8 RED / GREEN | `cargo test -j 2 --test cross_db_dml_test -- --test-threads=1` | RED：重写用例失败于第 4 语句 0A000 `inside a transaction`；GREEN：重写与新增用例全绿、未重写用例零回退 |
| T8 既有见证 | `cargo test -j 2 --test cross_db_query_test --test explicit_tx_test -- --test-threads=1` | 全 0 failed（R8 内建语义 21 例 + 显式事务既有合同） |
| T9 RED / GREEN | `cargo test -j 2 --test group_tx_session_test -- --test-threads=1` | RED：S1 用例附加行随收尾回滚丢失（COMMIT 未组提交）；GREEN：S1/S6/S7/S9/R12 全绿 |
| T9 既有见证 | `cargo test -j 2 --test tx_statement_test --test cli_session_test --test session_lifecycle_test --test attach_session_test --test explicit_tx_test --test statement_cancellation_test --test cross_db_dml_test -- --test-threads=1` | 全 0 failed（CLI 三面 + 取消 9 例 + T8 交付面） |
| T9 原语零回退 | `cargo test -j 2 --test group_commit_protocol_test --test group_recovery_test -- --test-threads=1` | 全 0 failed（T7/T4 已接受矩阵，零改动零回退） |
| T10 GREEN | `cargo test -j 2 --test group_statement_matrix_test -- --test-threads=1` | 全绿（四窗 + 两态 + 自愈 + R12 见证；失败按 First test 处置规则） |
| clippy 门 | `cargo clippy -j 2 --offline --locked --all-targets --message-format=short` | 退出码 0（`pipeline.rs:301` 基线 1 条保留；新触文件 0 告警） |
| fmt 门 | `rustfmt --check --edition 2021 --config skip_children=true <触及的 src/pipeline.rs src/database.rs src/transaction/*.rs> tests/cross_db_dml_test.rs tests/group_tx_session_test.rs tests/group_statement_matrix_test.rs` | 0 差异（先于测试批执行；`skip_children` 防 001 Cycle 偏差 6 的递归误格式化复发） |
| 残留检查 | `grep -rn 'TODO\|FIXME\|unimplemented' src/pipeline.rs src/database.rs src/transaction tests/cross_db_dml_test.rs tests/group_tx_session_test.rs tests/group_statement_matrix_test.rs` | 无输出 |
| B0 lib/bins 批 | `cargo test -j 2 --lib --bins -- --test-threads=1` | 退出码 0、failed 0；passed ≥ 554（基线计数不回退，新增单元使计数上行）、ignored 1 |
| 全量文件批（B1–Bk） | `cargo test -j 2 --test <f1> … --test <fk> -- --test-threads=1`（按 M19 等分规则切分） | 每批退出码 0、failed 0（含 `param_binding_test` 28 例与网络批——ISS45–48 零回退见证）；逐批 passed/failed 计数保留 |

全量文件批切分（M19 等分规则，runbook 权威）：`N = ls tests/*.rs | sort | wc -l`（执行时点实际值；规划时点 176，T9/T10 各增 1 文件后执行时点 N≈178）；`--lib --bins` 单独成批（上表 B0）；文件批数 `B = ceil(N / 12)`；按字典序前 `(B×12 − N)` 批各 11 个文件、其余各 12 个（每批 8–12 内）；批间严格串行。规划时点参考：N=178 → 15 个文件批（2×11 + 13×12）+ B0 = 16 批。**以执行时点实际清单重算，不沿用本段数字**；覆盖对账（missing/extra/duplicate = 0）按 runbook 执行。分批中出现新失败：按公共规则 › 验证 异常定向审计处理（只针对疑点、不重跑全量），结论如实记入 Act Response——ISS48 修复后首个全绿基线以实际运行为准，不预设。

**Gate 2 Readiness**

PASS（2026-11-29）。计划审查逐项通过：无 TBD/TODO（参与注册表键与匹配规则、tx id 分流规则、收敛等待锚点与超时语义、组回滚复用路径、守卫组合面、错误清册路径均已钉死；三处实施语义以解释注记裁定并注明权威）；无未批准裁剪（RTM 无 Missing、无 Simplified——重写的两个既有拒绝用例是 R3 行为变更本体，design「风险与回滚」明示在案）；tasks/design/Cycle 一致（T8–T10 与 `tasks.md` 摘要逐条对应，D10/D11/D15 为唯一设计权威，本 Cycle 的三处解释注记明确标注为消歧/落地裁定而非修订，权威分别为 D10 全句 + 既有显式事务合同、T7 已接受 Review + `tasks.md` T10 原文、A2 原文 + 最小机制）；Investigation Facts 来自 `71f366d` 本日逐文件实读（15 组行号级事实），Iterations 000/001/002 已接受结论按沿用链引用（000/002 与本 Iteration 零文件交集；001 交付面为消费对象——原语/门控/暂停点行号逐一核实未变）；每任务含完整执行依据（Targets/Current/Required/Preserve/Forbidden/First test（RED 形态具体到语句序号与失败文案）/GREEN condition/Stop when）；调用者、影响范围与测试入口已定位（`execute_stage_in_tx_routed` 为 CLI 与 lib 路由在事务执行的唯一叶子 :1312；CLI 三退出路径漏斗单点 :1457/:595；`commit`/`rollback` 分流点 :818/:1018；扫描臂快照穿线 :2558+；重写用例 :386/:974；新测试文件落位与命令齐备）；无关范围未触碰（auto-commit 臂、`cross_db_query_test`、T7 原语、`src/cli/**`、`src/network/**`、`src/wal/checkpoint.rs` 全部列为 Preserve/Forbidden）；Iteration Plan 覆盖 T8–T10 且 Map 已登记（平衡审计在 `tasks.md`：参与事务与提交/收口接线不可分、T10 为端到端判据）；新 Act 只读公共规则与本 Cycle 即可建立第一个先行测试（重写用例的语句序列、RED 文案、命令、夹具先例行号齐备，无需回读 Analysis 或父 Iteration）；非实质未知项（注册表/守卫命名、abort 次序、快照解析助手形态、RC 见证用例落位）留在各 Task Definition 与 Risks 且不涉及接口或错误语义；验证直接证明目标行为——崩溃/取消/恢复 scenario 走真实文件、真实句柄丢弃与真实 CLI spawn（`run_cli`/`libc::kill` 先例 :760-830），WAL 断言直读文件，无身份证明机制与判定层（暂停点沿验收先例）；全量分批按 M19 等分规则写入 Verification（执行时点重算 + 新失败定向审计条款）；Persisted Evidence 省略（none——全部命令可低成本复现，崩溃矩阵用临时目录随测随建，四问无法回答 required 的项不存在）。批准来源：autopilot goal 注入（用户 goal「继续做下一个ms，把那两个新发现的iss在规划在内进行解决，另外后续在auto模式下发现的iss都直接登记后在当前存活change规划新iter进行解决，这是技能体系内允许的」构成 MS60 / change `ms60-cross-file-commit` 范围内阶段推进的显式授权，本展开〔Iteration 003 → 首个 Cycle〕的 Gate 2 批准检查点视为已批准，检查标准不降低）。SKIPPED：仓库级 `cargo fmt --check` 与 deny clippy（基点既红——ms58/ms59/Iterations 000–002 已确立的可归因质量门替代并被用户接受，授权来源同前四条 Gate 记录）。无 BLOCKED。

**Risks and Notes**

- 解释注记 1（语句失败语义）为 T8 实施的关键裁定点：若用户按 S1 括号句字面读法要求「附加语句失败即中止该文件参与事务」，与 D10「跨语句存活」冲突，属验收边界变化——按 replan 处置，不在本 Cycle 内静默改断言。
- 解释注记 2（S10 提交返回值）沿用 T7 已接受语义；Review 对照点 = 协议矩阵窗三 :381 与 `tasks.md` T10 原文。若用户裁定「决议后参与者提交批失败必须使语句级 COMMIT 返回错误」，需要改 `commit_group` 决议后段契约（T7 已接受交付面）——属设计修订，replan 处置。
- 收敛等待的失败成员形态（S10）：失败成员不出活跃集 → 等待走满有界轮询后返回 `Ok`——S10 矩阵用例的提交返回耗时可观测但不作断言对象；生产语义 = 决议已持久即终局。
- 参与注册表为会话内内存（A13 同理）：崩溃后无注册表残留——未提交参与事务由恢复中性化、已过决议者由恢复自愈；`Database::commit` 的诊断阶段包装（:808-825）对组路径同样适用（阶段归属非实质）。
- `Arc::new(self.clone())` 组装主库 `GroupMember`（`Database: Clone` :1069 先例）——克隆面为全 Arc 字段，无深拷贝；若实读发现新增非 Clone 字段，以 `Arc` 句柄从注册表/调用方穿线替代（非实质，Stop when 覆盖借用冲突）。
- `cross_db_dml_test.rs` 头注 witness 行（:1-27）与 `routed_write_rejections_carry_sqlstate` 的 R3/R4 注释行（:929-931）随重写同步——防 ISS48 同型漂移（过期声称清零）。
- 全量分批为本 Iteration 建立首个「各批 failed 0」基线（001 B9 为基点既有失败、002 未跑全量）；`param_binding_test` 所在批的 28 例绿是 ISS48 关闭的运行见证，ISS48 条目关闭留待 Recorder/Maintainer（master 只读引用不触碰）。
- 留给 Act 的非实质选择汇总：参与注册表与守卫组合的命名/拆分（`src/database.rs` 字段 + `src/transaction/group.rs` 助手形态）；`attached_write_in_tx_rejection` 的复用形态（目标解析助手 vs 删除 + 内联 match——孤儿不留）；参与库快照解析的助手签名；abort 次序（参与者先/主库先）；RC 见证用例与 lib S6 用例的落位（`cross_db_dml_test.rs` 内或 `group_tx_session_test.rs`）；测试内等待/轮询原语（`wait_active_empty` 形态授权自选）；重写用例命名（语义钉死：in-tx 读己之写 + 退出回滚丢弃）。

## Act Response

- Status:（待 Act——本 Cycle 交付后填写）

### 实际改动

（待 Act）

### 与计划的偏差

（待 Act；无则整节省略）

### 自检

（待 Act；没有发现则整节省略）

### 验证

（待 Act）

### Experience Candidates

（待 Act；没有候选则整节省略）

### 未解决问题

（待 Act；没有则整节省略）

## Plan Review

- Review Result: pending
