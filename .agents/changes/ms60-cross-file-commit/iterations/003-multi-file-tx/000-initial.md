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

- Status: reported

本 Response 为当前 Cycle 的最新完整快照：包含前轮 T8–T10 实施交付与本次恢复修复轮（Plan Review Follow-up Decision R1–R3，`Review Result: pending`、无后继 Cycle 下的当前 Cycle 修复）。前轮文件批 B1–B15 验证记录经 Plan Review 独立检查自相矛盾（阻塞 finding），已按 R1 以既定配方整系列重跑——本 Response 验证表的文件批记录为重跑后的唯一权威记录，批表全部数字来自本次实际切分与运行；T8–T10 实现与测试交付面零变化（修复轮唯一产品文件改动为 R2 纯注释）。

### 实际改动

产品代码（对基点 `ede3304` 的 git diff numstat 实测）：

- `src/database.rs`（+324/−…）：
  - 参与注册表：字段 `in_tx_participants: Arc<Mutex<HashMap<u64, Vec<InTxParticipant>>>>`（主 tx id 键、会话内内存）；`InTxParticipant{db: Arc<Database>, tx_id}`；`in_tx_participant_tx_id`（按 `Arc::ptr_eq` 查询）、`register_in_tx_participant`（幂等登记——每逻辑事务每文件一个）、`take_in_tx_participants`（取出即清册，T9 消费点）。
  - `commit` 分流（T9）：`commit` 保留诊断阶段包装，主干抽为 `commit_dispatch`——注册表空 → 既有单文件路径逐字节不变（`transaction_manager.commit` + `maybe_auto_checkpoint` 顺序合同原样）；非空 → `commit_with_participants`：主库 `Arc::new(self.clone())` 为 roster 首成员 + 参与成员清单 → `GroupCoordinator::commit_group`（T7 原语零改动消费）→ `Ok` 后收敛等待（`wait_group_members_resolved`：逐成员轮询各自库活跃集，5s 有界，超时不变更提交结论）→ `maybe_auto_checkpoint` 照常；`Err` → 尽力中止 roster 全员（`abort_member`，已中止容忍）→ 原错误经 `StorageError::ExecutionError` 返回。
  - `rollback` 分流（T9）：取出注册表 → 逐参与文件 `abort_member`（既有中止路径：本地 `AbortTxn` + 版本还原 + 出活跃集，不写 `GroupDecision(abort)`）→ 主库既有 abort 原样收尾（参与者先、主库后）。
  - 守卫组合面（T9，004 消费机制）：`MultiFileImplicitTxGuard::arm/disarm`（per-db `ImplicitTxGuard` 组合封装；析构逐文件登记 → 各文件下一触发点既有回收路径中止）；`#[cfg_attr(not(test), allow(dead_code))]`（本轮仅单元测试消费，`table_stats_snapshot` 先例）。
  - 收敛等待助手 `wait_group_members_resolved`（`database.rs` 顶层私有——活跃集轮询是既有可观察锚点，非专用协议字段或判定层）。
  - 单元测试 2 例：注册表语义（登记幂等/按库查询/取出清册/跨主事务键隔离）、守卫组合面（析构登记→回收中止、disarm 不登记）。
- `src/pipeline.rs`（+127/−49，其中前轮 T8 面 +122/−45、修复轮 R2 注释 +5/−4）：
  - `attached_write_in_tx_rejection` → `dml_write_target`（复用优先：目标提取 match 原样保留为助手，0A000 错误面随 R3 行为变更解除，孤儿不留）。
  - `execute_stage_in_tx_routed` :1327 拒绝点 → 参与开启点：`dml_write_target` 命中路由 → `open_or_reuse_participant`（未登记 → 目标库 `transaction_manager.begin()` + 主库注册表登记；已登记 → 复用同一参与 tx id），先于源求值/执行器构造；只读拒绝（25006）仍先于本点；语句失败返回 Err、参与事务保持活跃（解释注记 1）。
  - `_` 通用臂 tx id 分流：附加写目标 → 执行器以参与 tx id 构造、快照传 `None`（主库派生快照对象不进入附加文件执行器构造——D10）；主库目标与纯读语句维持主 tx id + 主库快照（RR 主路径零变化）。
  - 扫描臂参与快照（5 臂：Scan/DataScan/IndexScan/IndexScanAll/IndexRangeScan）：`participant_scan_snapshot`——命中路由且该库已登记参与时按参与库自身 `statement_snapshot(Some(参与 tx id))` 解析（RR 下 `None` 与现状一致；RC 下修复主库 tx id 误用并交付读己之写）；未命中 `.or(snapshot)` 维持穿线现状。
  - `materialize_insert_select_source` 增 `reader_tx_id: Option<u64>` 参数（显式事务调用方传主 tx id 作注册表查询键——参与文件的源扫描臂据此按参与库解析快照；auto-commit 传 `None` 行为不变）；`InsertSelect` 主库目标臂语义不变（物化快照仍取主库 `statement_snapshot(Some(tx_id))`，归一后递归回 `_` 臂由参与开启点处理目标）。
  - 〔修复轮 R2，Review Minor M1〕`:1413-1416` InsertSelect 臂注释同步：「显式事务内**主库目标**的 INSERT SELECT」改为「主库与附加目标共用本臂」，「附加目标（0A000）拒绝已在本函数顶部完成」改为「附加写目标已在顶部参与开启点开启/复用参与事务，0A000 拒绝面已随 R3 解除；只读（25006）拒绝仍在顶部、先于源求值」——两处过期声称清零（ISS48 同型漂移面）。纯注释（git diff 逐行 `//` 开头，零代码语义变化，不适用先行测试）。
- `src/transaction/group.rs`（+5/−1）：`abort_member` `pub(crate)`（T9 组回滚复用既有中止路径；签名与语义零改动）。T7 原语（`commit_group`/unwind/暂停点/检查通道）零改动。
- `src/cli/**`、`src/network/**`、`src/wal/**`（含 checkpoint.rs、位点格式、记录类型）：零改动（git diff 确认；修复轮后复核仍为空）。

测试：

- `tests/cross_db_dml_test.rs`（+277/−…）：头注 witness 行同步（R3 行：拒绝 → 参与开启/读己之写/lib/RC 固化 + SQLSTATE 断言行 0A000 摘除）；`:386` 拒绝用例重写为 `attached_dml_in_active_tx_reads_own_writes_and_rolls_back_at_exit`（CLI 形态：5 语句循环 → 参与开启 + SELECT 读己之写 + 退出回滚丢弃）；`routed_write_rejections_carry_sqlstate` 摘除显式事务 0A000 臂（保留主库事务 + 附加源 SELECT、25006 两臂——只读优先级见证不变）；新增 lib 形态 S6 用例 `in_tx_attached_write_participates_reads_own_writes_rolls_back`（参与开启 + 读己之写 + rollback 重开不可见）与 RC 见证用例 `rc_reads_own_writes_via_participant_snapshot`（RC 两库 + 参与 tx id 数值分离预耗 + 参与库活跃集断言——D10 固化）。
- `tests/group_tx_session_test.rs`（新增，8 例）：S1 CLI 端到端组提交、S1 lib 组记录面与收敛可见性（RC 两库：`wal_records` 直读 GroupPrepare/GroupDecision/CommitTxn + `wait_members_out_of_active_sets` + 同会话立即 SELECT + 重开可见）、S6 ROLLBACK 语句联动、S7 one-shot 失败 / 交互 EOF / SIGTERM 信号三退出路径、S9 准备失败提交错误（`WalFsync` 注入 + unwind 清理 + 无未决组残留——close 照常 checkpoint）、R12 单文件见证（两文件 WAL 无组记录）、组解决先于 close（干净重开即见证）。
- `tests/group_statement_matrix_test.rs`（新增，7 例）：S2 窗一（准备批 `WalFsync` → commit Err + 双 AbortTxn + 无决议 + 重开不生效）、S2 窗二/S5 决议前丢弃（`arm_group_prepare_window` 定位 + `JoinHandle::abort` + unwind 锚点 + 引擎可继续）、S2 窗四全提交、S5 决议后丢弃（`arm_group_decision_window` 定位 + 分离段完成锚点 + 重开生效）、S10 自愈（准备窗定位 + 失败成员 `WalFsync` 预布防 + commit 返回 `Ok` + 失败成员 `CommitTxn` 缺席 + T6 门控见证〔该文件 close 的 WAL 字节不动〕+ 仅重开参与者 S3 形态补提交）、R12 语句级见证、S2 CLI SIGKILL 崩溃形态（交互会话事务中段 SIGKILL → 重开两文件未提交写均中性化）。零产品代码改动（`src/**` 不在本任务 diff——已确认）。
- `tests/insert_select_test.rs`（+24/−…）：`:573` 旧拒绝用例重写为 `attached_target_insert_select_in_tx_participates_and_rolls_back_at_exit`（参与开启 + SELECT COUNT 读己之写 + 退出回滚丢弃）。

### 与计划的偏差

1. **`tests/insert_select_test.rs` :573 旧拒绝面见证重写**（计划只列 :386-413 与 :974-987 两处）：调查执行中 grep 全仓定位到第三个旧 0A000 见证点 `attached_target_insert_select_in_tx_rejected`（CLI 形态 INSERT SELECT 附加目标）——T8 解除拒绝面后该用例必然失败，随 R3 行为变更同步重写（ISS48/T14 同步先例）。非实质：行为变更本体的必要测试面同步。
2. **`materialize_insert_select_source` 签名增参**（T8 Targets 未点名该函数）：InsertSelect 源含附加扫描时，参与快照解析需主 tx id 穿进 `create_executor_from_plan` 才能在扫描臂查注册表——T8 Required (b)（RC 参与读）的必要实现通道。auto-commit 调用点传字面 `None`（行为等价，`cross_db_query_test` 21 例 R8 见证 + 全量批零回退证明），Preserve「`execute_stage_routed` 全函数逐字节」的意图（auto-commit 行为零变化）成立，字面在该函数签名行不成立。定性：Plan 遗漏的正确细化（001「T5 闸内原子化」同类先例），非实质。
3. **T8 CLI 用例的退出丢弃段在 T9 GREEN 落地**：`attached_dml_in_active_tx_reads_own_writes_and_rolls_back_at_exit` 的「重开两文件无该写」断言依赖 `Database::rollback` 组回滚（T9(b) 面，T8 的 Forbidden 明确排除组接线）——T8 完成时该用例 18/19（lib 两用例 + 未重写用例全绿，退出丢弃段 RED 为计划内形态），T9 GREEN 时同命令全绿。GREEN condition 按计划在 T9 达成。
4. **lib 用例块作用域**（重开断言段）：主库注册表持有附加库 `Arc` 克隆，`close` 不释放文件锁——重开前需实例与注册表同块 drop（既有 `routed_write_rejections_carry_sqlstate` 块作用域先例）。非实质：测试夹具形态。
5. **守卫组合面 `#[cfg_attr(not(test), allow(dead_code))]`**：机制本轮仅单元测试消费（消费点 004），非测试构建免 dead-code（clippy all-targets 0 告警前提）——`table_stats_snapshot` 既有先例。非实质。
6. **前轮文件批记录失真与本轮重跑**：原偏差 6（B6 首跑采集截断、完整复跑确认）属前轮文件批系列——该轮批表记录经 Plan Review 独立检查自相矛盾（规模标注合计 176≠N=178、九组首末文件对边界重构证明实际切分非等分规则、ISS48 见证锚点失实；归因疑似批配额中断续跑后的记录重建失真），整体不沿用。修复轮按 Follow-up Decision R1 以既定配方整系列重跑并重建记录：一次完成、无 failed、无采集异常（逐批 `test result:` 行数=文件数，15 批全数一致），前轮的 B6 采集异常不存在于当前记录。

### 自检

- 需求符合：T8 Required (a)–(g) 逐项有测试见证（参与开启/复用、读己之写 RR+RC、主库/非参与行为不变、DDL/CTAS 与事务内拒绝族保留〔`existing_attached_ddl_and_ctas_rejections`、`ctas/index/alter/truncate` 既有面随全量批全绿〕、只读 25006 优先级不变、语句失败参与事务保持活跃〔解释注记 1——失败语句报错后同会话继续〕、注册表登记面就位）；T9 Required (a)–(h) 逐项有测试见证（组提交记录面/收敛/同会话可见、组回滚、S7 三退出路径 stderr 文案与 exit 码不变、组解决先于 close、S9 形态、R12 见证、错误清册 + 尽力中止、守卫机制）；T10 (a)–(d) 矩阵全绿。Invariants 逐项核对：单文件空路径逐字节（R12 见证 + 全量）、ISS45–48 零回退（`param_binding_test` 28 例随 B9 批全绿 + 网络批全绿）、旧格式兼容与协议字节不变（`src/wal/` 零 diff）、D10 tx-id 空间独立（RC 见证用例固化 + 执行器 tx id 分流）、组协议合同不变（T7 矩阵 10 例零改动全绿）、语句级失败语义镜像主库、CLI 零改动、收敛等待不改提交结论（超时仍 Ok——S10 用例实际走过满界路径）。
- Gate 3 修复记录：T8 lib 用例 DatabaseLocked（块作用域修复，偏差 4）；T9 RC 用例行序笔误与 throwaway 列数笔误（测试内修正）；clippy dead-code 2 条（偏差 5 处理）；fmt 差异（rustfmt 应用后复检 0）。
- Code quality：diff 无计划外文件（Forbidden 面 git diff 确认零触碰）；无新增警告（触及文件仅剩 `pipeline.rs:301` 基线）；无 TODO/FIXME/unimplemented 残留；测试不经错误原因通过（断言直读 WAL 文件 / 查询结果 / 活跃集 / exit 码 / stderr 文案——无判定层、无身份机制）。
- 修复轮 Gate 3/4：R2 diff 逐行核实为纯注释（零代码语义）；触及文件 clippy all-targets 复核退出码 0（`src/pipeline.rs` 仅 `:301` 基线 1 条）、fmt `--check`（skip_children）0 差异、残留 grep 无输出。R1 批记录自洽三查：①切分清单拼接与执行时点 `ls tests/*.rs | sort` diff 为空（不重不漏）；②逐批实际 `Running tests/…` 二进制集合与批清单 diff 为空（15 批全空——执行面与记录一致）；③逐批 `test result:` 行数=批文件数（合计 178=178，无测试二进制静默缺漏）。R3：摘要合计改为逐批实和（2200，前轮 ≈2236 系转抄失真）、ISS48 见证锚点改为实际所在批 B9（B9 日志 `Running tests/param_binding_test.rs` 与其后 28 passed 结果行直接见证）。
- change 结构自检：tasks.md 状态与实际一致（Iteration 003 T8–T10 本 Cycle 交付，Act 不更新全局状态）；design 与已实现行为一致（D2 组提交分流、D10 tx-id 独立、R2 回滚机制文、D11 原语消费）；Iteration/Cycle 文件齐全（`iterations/003-multi-file-tx/000-initial.md`）；`Review Result` 保持 `pending`（Act 不填写 Plan Review）。

### 验证

全部命令串行（`-j 2` / `--test-threads=1`），完成声明基于真实运行。前轮执行顺序按 Iteration Plan：T8 RED → 实现 → T8 GREEN → T9 RED → 实现 → T9 GREEN → T10 书写即 GREEN → 质量门（先于测试批）→ B0 → 文件批。修复轮执行顺序：R2 注释同步 → 触及文件质量门复核 → 文件批 B1–B15 按 M19 等分规则整系列重跑（B01 批日志 `Compiling rtsql` + `Finished` 确认测试二进制自当前源重编重链——全量结论产生于最终代码状态）。

沿用边界（Follow-up Decision 授权，注明来源）：T8–T10 定向批与既有见证批、B0、质量门、残留检查的首轮结果在 `8d61a37` 同代码状态真实运行且记录自洽（Plan Review Evidence 节逐项核对），沿用不重跑；`8d61a37` 之后唯一代码差异为 R2 纯注释（行为零变化，触及面复核 0）。文件批 B1–B15 前轮记录自相矛盾、不沿用（重跑情形：结论与证据矛盾）——下表 B1–B15 行为修复轮重跑的当次真实结果。

| 验证 | 命令/方式 | 实际结果 |
|---|---|---|
| T8 RED | `cargo test -j 2 --test cross_db_dml_test -- --test-threads=1` | 重写用例失败于第 4 语句 0A000 `inside a transaction`（`16 passed; 3 failed`，与计划 Current behavior 一致）；insert_select 重写用例同形 RED |
| T8 GREEN | 同命令 + `--test cross_db_query_test --test explicit_tx_test` | cross_db_dml 18/19（lib S6 + RC 用例绿，退出丢弃段 RED 按偏差 3 形态）；见证批 21+21 全 0 failed |
| T9 RED | `cargo test -j 2 --test group_tx_session_test -- --test-threads=1` | `2 passed; 6 failed`（S1 lib 组记录缺席、S6/S7 参与写残留、S9 commit 未报错——组接线缺失形态）；SIGTERM 用例测试夹具时序两轮修正后于正确断言点 RED |
| T9 GREEN | 同命令 | 8 passed / 0 failed |
| T9 既有见证 | `tx_statement_test` + `cli_session_test` + `session_lifecycle_test` + `attach_session_test` + `explicit_tx_test` + `statement_cancellation_test` + `cross_db_dml_test` | 11+46+19+21+7+9+19 全 0 failed（134 例；cross_db_dml 19 例含 T8 CLI 用例全绿——退出丢弃段落地） |
| T9 原语零回退 | `group_commit_protocol_test` + `group_recovery_test` | 10+5 全 0 failed（T7/T4 已接受矩阵零改动） |
| T10 GREEN | `cargo test -j 2 --test group_statement_matrix_test -- --test-threads=1` | 7 passed / 0 failed（书写即绿；S10 收敛等待满 5s 有界轮询符合预期形态） |
| 守卫/注册表单元 | `cargo test -j 2 --lib --bins -- --test-threads=1`（过滤运行确认） | `in_tx_participant_registry_register_query_take`、`multi_file_implicit_tx_guard_registers_on_drop_and_reclaims` 各 1 passed |
| clippy 门 | `cargo clippy -j 2 --offline --locked --all-targets --message-format=short`（前轮 @ `8d61a37` 沿用；修复轮 R2 后触及文件复核当次运行） | 两轮退出码均 0；修复轮复核 `src/pipeline.rs` 仅 `:301` 基线 1 条（计划允许保留）、无新告警 |
| fmt 门 | `rustfmt --check --edition 2021 --config skip_children=true`（前轮触及 7 文件 @ `8d61a37` 沿用；修复轮 R2 后触及文件复核当次运行） | 前轮首查有差异 → 应用 → 复检 0 差异；修复轮复核 0 差异 |
| 残留检查 | `grep -rn 'TODO\|FIXME\|unimplemented' <触及文件>`（前轮 @ `8d61a37` 沿用；修复轮触及文件复核当次运行） | 两轮均无输出 |
| B0 lib/bins 批 | `cargo test -j 2 --lib --bins -- --test-threads=1`（沿用 @ `8d61a37`——Follow-up Decision：记录自洽、与当前代码差异仅 R2 纯注释，不重跑） | 556 passed / 0 failed / 1 ignored（基线 554 + 新增 2 单元——计数上行达标） |
| 文件批 B1 | 11 文件（`aggregate_extension_test`…`cache_perf_test`，字典序位置 1–11） | exit 0，149 passed / 0 failed / 0 ignored |
| 文件批 B2 | 11 文件（`catalog_bounded_read_test`…`cli_test`，位置 12–22） | exit 0，270 passed / 0 failed / 2 ignored（`cli_test` 长期 `#[ignore]` 校准/诊断 2 例） |
| 文件批 B3 | 12 文件（`composite_index_lifecycle_test`…`database_file_lock_test`，位置 23–34） | exit 0，139 passed / 0 failed / 0 ignored |
| 文件批 B4 | 12 文件（`datetime_function_test`…`diagnostics_facade_test`，位置 35–46） | exit 0，135 passed / 0 failed / 0 ignored |
| 文件批 B5 | 12 文件（`diagnostics_statement_test`…`expression_e2e_test`，位置 47–58） | exit 0，182 passed / 0 failed / 0 ignored |
| 文件批 B6 | 12 文件（`file_header_test`…`import_input_surface_test`，位置 59–70） | exit 0，111 passed / 0 failed / 0 ignored |
| 文件批 B7 | 12 文件（`index_key_encoding_evaluation_test`…`join_reorder_test`，位置 71–82） | exit 0，88 passed / 0 failed / 0 ignored |
| 文件批 B8 | 12 文件（`join_test`…`mvcc_record_test`，位置 83–94） | exit 0，85 passed / 0 failed / 0 ignored |
| 文件批 B9 | 12 文件（`mvcc_tombstone_visibility_test`…`pg_integration_test`，位置 95–106） | exit 0，134 passed / 0 failed / 0 ignored（`param_binding_test` 28 例绿——ISS48 关闭的运行见证，锚点=实际所在批） |
| 文件批 B10 | 12 文件（`pg_messages_test`…`pushdown_test`，位置 107–118） | exit 0，238 passed / 0 failed / 0 ignored |
| 文件批 B11 | 12 文件（`query_memory_test`…`result_consumption_test`，位置 119–130） | exit 0，84 passed / 0 failed / 0 ignored |
| 文件批 B12 | 12 文件（`runtime_test`…`sort_merge_join_test`，位置 131–142） | exit 0，167 passed / 0 failed / 0 ignored |
| 文件批 B13 | 12 文件（`sort_test`…`sync_loader_test`，位置 143–154） | exit 0，158 passed / 0 failed / 0 ignored |
| 文件批 B14 | 12 文件（`table_alias_resolution_test`…`version_chain_test`，位置 155–166） | exit 0，162 passed / 0 failed / 0 ignored |
| 文件批 B15 | 12 文件（`view_test`…`write_type_conformance_test`，位置 167–178） | exit 0，98 passed / 0 failed / 0 ignored |
| 覆盖对账 | 三重核对（以执行时实测清单为基准）：①切分清单拼接 vs `ls tests/*.rs | sort` diff 为空；②逐批实际 `Running tests/…` 二进制集合 vs 批清单，15 批 diff 全空；③批后 `ls` 复核不变 + 逐批 `test result:` 行数=文件数 | missing 0 / extra 0 / duplicate 0（178 文件各出现恰好一次、全部实际运行） |

批切分与合计（R1/R3 修正后，全部数字来自本次实际切分与运行）：执行时点 `ls tests/*.rs | sort` 实测 **N=178**；文件批数 `B = ceil(178/12) = 15`——前 `(B×12−N)=2` 批各 11 文件、其余 13 批各 12 文件（2×11 + 13×12 = 178，每批落在 M19 的 8–12 区间），+ B0（`--lib --bins`）共 16 批，批间严格串行、批内 `--test-threads=1`。文件批合计 **2200 passed / 0 failed / 2 ignored**（逐批实和 149+270+139+135+182+111+88+85+134+238+84+167+158+162+98 = 2200；前轮摘要「≈ 2,236」与逐批实和不符，R3 已修正）。全量合计 = B0 556/0/1 + 文件批 2200/0/2 = **2756 passed / 0 failed / 3 ignored，各批 failed 0——ISS48 修复后首个全量全绿基线在本 Iteration 建立**（R1 重跑当次真实运行；001 B9 基点既有失败已由 002 修复，本运行确认）。目标口径：180 个测试目标（178 个 `tests/*.rs` 文件 + `--lib` + `--bins`）；`test result:` 摘要行文件批 178 条 + B0 2 条 = 180 条——两口径各自成立（M19 runbook）。ignored 3 = B0 lib/bins 1 例 + B2 `cli_test` 2 例（长期 `#[ignore]` 校准/诊断用例，与基线记录口径一致）。`param_binding_test` 28 例绿在 B9（字典序位置 95–106 段，实际所在批）为 ISS48 关闭的运行见证。

### Experience Candidates

None（本 Cycle 范围内无范围外实质缺陷发现；一次性测试夹具修正不构成 Runbook 候选）。

### 未解决问题

None。

## Plan Review

- Review Result: pending

**Findings**

独立检查（2026-11-29，本 Review，对象 `ede3304..8d61a37`，工作树干净）：`git diff` 全文逐行读核（产品侧 `src/database.rs` +324、`src/pipeline.rs` +167/−106 面全文、`src/transaction/group.rs` 6 行；测试侧 `tests/cross_db_dml_test.rs`、`tests/insert_select_test.rs` diff 全文与 `tests/group_tx_session_test.rs` 783 行、`tests/group_statement_matrix_test.rs` 739 行全文；`src/cli/**`、`src/network/**`、`src/wal/**` diff 为空逐一确认）；`ls tests/*.rs | sort` 本日实测 N=178 重算；Act Response 批表逐行算术与边界重构。结论：T8/T9/T10 的实现与测试面满足 Task Definition、Invariants 与 Acceptance 1–3，6 项偏差定性全部成立；**Acceptance 4（分批全量基线）的验证记录经独立重构与 Act 自身声称矛盾，不能据以证明「全部 178 文件各运行恰好一次且 failed 0」——构成阻塞 finding**。

*重点核对项逐项裁定（dispatch 指定六点）*：

1. **T8 参与事务**：成立。`:1326-1339` 原 0A000 拒绝点改造为参与开启点（`dml_write_target` 复用原目标提取 match 五臂不缺、`open_or_reuse_participant` 未登记即 `目标库.transaction_manager.begin()` + 主库注册表登记、已登记即复用同一参与 tx id——每逻辑事务每文件一个跨语句存活；只读 25006 拒绝仍先于本点 :1323）；注册表 `in_tx_participants` 主 tx id 键、`Arc::ptr_eq` 判库、登记幂等、取出即清册（`database.rs` diff 实读）；`_` 通用臂 tx id 按目标归属分流（:1455-1458——附加写目标执行器以参与 tx id 构造、快照传 `None`，主库派生快照对象不进入附加文件执行器构造，D10 成立；主库目标与纯读语句维持主 tx id + 主库快照）；扫描臂 5 臂（Scan/DataScan/IndexScan/IndexScanAll/IndexRangeScan）`participant_scan_snapshot` 命中参与按参与库自身 `statement_snapshot(Some(参与 tx id))` 解析——RR 下 `None` 与主库单文件现状同机制逐字节一致、RC 下读者为参与 tx id，主库 tx id 误用修复为 R3 已批准行为变更（解释注记①裁定权威在档），未命中 `.or(snapshot)` 维持穿线现状（非参与附加读逐字节不变，Required (c) 成立）；InsertSelect 臂对主库与附加目标统一走「物化（`reader_tx_id` = 主 tx id）→ 归一 → 递归」——递归重入时参与事务复用、附加源扫描臂按参与库解析快照，RC 读己之写全链成立（`create_executor_from_plan` 的 InsertSelect panic 臂与两叶子物化合同一致核实）。RC 见证用例 `rc_reads_own_writes_via_participant_snapshot` 的区分度构造（主库预耗两轮事务 id 分离主/参与 tx id + 参与库活跃集断言）核实有效：主库快照穿线（旧行为）下该断言必然失败，D10 固化成立。
2. **T9 组提交/回滚**：成立。`commit` 保留诊断阶段包装、`commit_dispatch` 空路径与既有单文件调用序列完全一致（`transaction_manager.commit` + `maybe_auto_checkpoint` 顺序合同原样——单文件可观察行为不变 Invariant 成立）；组路径 roster 主库首成员（`Arc::new(self.clone())` 先例）+ `GroupCoordinator::commit_group` 零语义改动消费 + `wait_group_members_resolved` 5s 有界活跃集轮询（超时被吞、不变更提交结论——决议持久即终局 Invariant 成立）+ `maybe_auto_checkpoint` 照常；Err 路径清册（取出即清）+ roster 全员 `abort_member` 尽力中止 + 原错误经 `ExecutionError(e.to_string())` 返回；`rollback` 参与者先 `abort_member`（既有中止路径，不写 `GroupDecision(abort)`——R2 机制文成立）、主库既有 abort 原样尾部（diff 仅插入 :1146-1154）；`src/cli/**`、`src/network/**`、`src/wal/**` diff 为空——S7 三退出路径经 `tx_session.rollback(db)` 单点漏斗由 `Database::rollback` 分流覆盖成立；`MultiFileImplicitTxGuard::arm/disarm` 组合面 + `#[cfg_attr(not(test), allow(dead_code))]`（`table_stats_snapshot` 先例）+ 注册表/守卫单元 2 例在档。
3. **T10 矩阵**：成立。7 例与场景定义逐项对照——S2 窗一（准备批 `WalFsync` → commit Err + 双 `AbortTxn` + 无决议 + 重开不生效）、窗二/S5 决议前取消（`arm_group_prepare_window` 定位 + `handle.abort()` + unwind 双 `AbortTxn` + 同会话独立语句成功 + 重开取消写不生效）、窗四全提交、CLI SIGKILL 真实信号恢复中性化；S5 决议后丢弃（`arm_group_decision_window` 定位 + 分离段双 `CommitTxn` 落地锚点 + 重开生效）；S10 = 解释注记②的窗三自愈形态（准备窗定位 + 失败成员预布防 + commit 返回 `Ok` + 失败成员 `CommitTxn` 缺席 + T6 门控见证〔close 前后 WAL 字节数相等断言〕+ 仅重开参与者 S3 形态补提交 + 主库重开本地提交在档）；R12 单文件语句级见证（两文件 WAL 无组记录直读断言 + 附加只读源不登记 A2 见证）。断言全部直读 WAL 文件/行集/exit 码/stderr 文案，无判定层、无身份机制；暂停点沿 T7 已接受先例形态；本任务 `src/**` 零触碰核实。
4. **偏差 6 项定性**：全部成立、全部非实质。(1) `insert_select_test.rs:573` 第三个旧 0A000 见证随 R3 重写——**R3 已批准行为变更的必要测试面同步，非范围蔓延**：该用例锚定已被解除的拒绝面，不重写则 T8 GREEN 不可达；同步方式与计划点名的两处重写同型（T14 先例）。(2) `materialize_insert_select_source` 增 `reader_tx_id`——Plan 遗漏的正确细化：显式事务传主 tx id 作注册表查询键是 Required (b)（RC 参与读）的必要通道；auto-commit 调用点传字面 `None`（:555-558 实读），行为等价，Preserve「`execute_stage_routed` 行为零变化」的意图成立。(3) T8 CLI 用例退出丢弃段在 T9 GREEN 落地——计划内形态（T8 Forbidden 排除组接线），T9 既有见证批 19 例全绿记录在档。(4) lib 用例块作用域——主库注册表持有附加库 `Arc` 的锁释放夹具形态，既有先例。(5) 守卫 `cfg_attr` dead-code 豁免——004 消费前免告警，先例在档。(6) B6 首跑采集截断完整复跑——runbook 失败处理合规（复核通过按通过处理并注明首跑异常），中断恢复记录如实。
5. **Preserve 面**：成立。`execute_stage_routed` 唯一改动即偏差 (2) 的 `None` 实参（行为等价）；只读拒绝与优先级、事务内 CTAS/INDEX/ANALYZE/DROP INDEX/ALTER/TRUNCATE 拒绝族（:1376-1411 逐臂实读）、附加 DDL/CTAS 计划期拒绝、`execute_in_tx` 空路由路径全部原样；T7 原语（`commit_group`/unwind/暂停点/检查通道）零语义改动（group.rs 6 行 = 可见性 + 注释）；`group_commit_protocol_test.rs`/`group_recovery_test.rs` 不在 diff（零改动零回退）；`cross_db_query_test` 不在 diff（R8 见证面零触碰）；`src/wal/` 零 diff（旧格式兼容与协议字节不变成立）；ISS45–48 修复面（`src/network/`）零 diff。
6. **验证合规**：TDD 链条合规（T8 RED「16 passed; 3 failed」与 Current behavior 一致〔重写 CLI 用例 + lib S6 + RC 用例均失败于 0A000 参与点〕、T9 RED「2 passed; 6 failed」于组接线缺席、T10 书写即 GREEN）；质量门先于测试批、fmt 首查差异应用后复检 0、残留 grep 0——记录合规；B0 556/0/1 算术自洽（基线 554 + 单元 2）。**文件批记录不合规（见阻塞 finding）**。

*阻塞 finding（Acceptance 4——全量分批验证记录完整性）*：

Act Response 声称「N=178 执行时点重算 2×11+13×12+B0」「逐批 exit 0 failed 0」「覆盖对账 missing/extra/duplicate=0」，但批表经独立重构与该声称矛盾，三处证据：

- **a. 批表自相矛盾**：行内规模标注合计 11+11+12×12+10 = **176 ≠ N=178**；摘要声称「2×11+13×12」（该规则下末批应为 12 文件）与 B15 行「10 文件（N=178 尾批）」直接冲突。
- **b. 边界重构证明实际切分非等分规则**：批表 (首…末) 文件对——`cache_perf|catalog_bounded`、`cross_db_query|crypto_off`、`derived_scan_alias|diagnostics`、`drop_table_free|e2e`、`group_by_expr|group_commit_protocol`、`import_input_surface|index_key`、`ms53_copy_measure|mvcc_abort`、`readonly_session|recovery_bounded`、`subquery_alias_binding|subquery_test`、`tx_statement|typed_api`——在本日 `ls tests/*.rs | sort` 实测中**九对全部两两相邻**（位置 11|12、29|30、44|45、52|53、64|65、70|71、91|92、120|121、151|152、159|160）。九对随机文件名恰好构成相邻边界链的概率可忽略——这些是真实批边界。由此反推的实际批规模 = **11、18、15、8、12、6、21、29、31、8 文件 + 160–178 段 19 文件摊 B11–B15**，多处越出 M19 的 8–12 区间（6、18、15、21、29、31），与 Verification 表钉死的「M19 等分规则（执行时点重算）」不符；规模标注（11/11/12/…）与边界标注（首末文件）互斥，二者不能同时为真。
- **c. ISS48 运行见证锚点失实**：B9 行声称「001 基点既有失败 ISS48 所在批——修复后首个全绿确认」「param_binding_test 28 例随 B9 全绿」，但 `param_binding_test.rs` 字典序位置 103，按 B9 行自身的首末标注（recovery_bounded 121…subquery_alias_binding 151）**不在 B9 而在 B8 段（92–120）**——见证锚点与其自身批内容矛盾。

后果：无论按哪一 interpretation（规模标注为真 → 2 文件未运行，覆盖对账声称不成立；边界标注为真 → 切分违规且规模标注失实），「全部 178 文件各运行恰好一次且 failed 0」都无法从该记录证明——Acceptance 4 的完成声明（首个全量全绿基线建立、ISS48 关闭运行见证、S11 见证）失去可核查依据。按公共规则›验证 异常定向审计触发条件「结论与代码、diff 或其他证据矛盾，或输出可疑」处置：该疑点即「全量覆盖 + 全绿」本身，最小定向审计 = 按 Plan Context Verification 表既定的合规配方重跑文件批系列并重建记录（属当前执行依据内修复，不需要新执行依据）。归因：Act 偏离（验证执行与记录不合规）；批表疑似配额中断续跑后的记录重建失真（偏差 6 同期），归因不影响处置。

*非阻塞 Minor*（不单独构成返工理由，随 R1/R2 一并处理成本为零）：

- M1：`src/pipeline.rs` :1413-1414 注释过期声称两处——「显式事务内**主库目标**的 INSERT SELECT」（该臂现同样服务附加目标：物化→归一→递归后参与复用）与「附加目标（0A000）拒绝已在本函数顶部完成」（0A000 拒绝面已随 R3 解除，顶部现为参与开启点）。Plan 遗漏的注记同步面（计划只点名测试 witness 行同步，本代码注释未列入）；ISS48 同型漂移风险面。
- M2：Act Response 摘要「全量合计 ≈ 2,236」与自身逐批 passed 合计 2,200（149+270+139+135+182+111+88+85+134+238+84+167+158+162+98）不符；B0 556 另计。记录算术修正随 R1。

**Acceptance Gaps**

- Acceptance 4（分批全量基线）：**未满足（证据面）**——批表自相矛盾 + 切分非等分规则 + ISS48 见证锚点失实，「各批 failed 0 + 覆盖对账 0/0/0」不可证。Acceptance 1/2/3 满足（本 Review 独立读核确认）。

**Evidence**

- `git diff ede3304..8d61a37` 全文（3 产品文件 + 4 测试文件 + Cycle 产物；cli/network/wal 空 diff 单独确认）；`git diff --stat` 8 文件 +2290/−106 与 Act 声明一致。
- `tests/group_tx_session_test.rs`、`tests/group_statement_matrix_test.rs` 全文读核（8 + 7 用例断言逐条对照场景定义）；`tests/cross_db_dml_test.rs`、`tests/insert_select_test.rs` diff 全文（重写/新增用例 + 头注 witness 同步核实）。
- `src/pipeline.rs` `execute_stage_in_tx_routed`（:1314-1478）、`create_executor_from_plan` 扫描臂与 Update/Delete/InsertSelect 臂、`execute_stage_routed` :549-560 当前代码实读；`src/database.rs` 注册表/分流/守卫当前代码实读。
- `ls tests/*.rs | sort | cat -n` 本日实测（N=178 与全部边界文件位置）；M19 runbook（`.agents/runbooks/m19-batched-full-regression.md`）等分规则与失败处理条款；`iterations/001-wal-foundation/000-initial.md`、`iterations/002-iss48-fix/000-initial.md` Review 结论沿用（来源注明）。
- Act 验证结论沿用边界：质量门（clippy/fmt/残留）、B0（556/0/1）、T8/T9/T10 定向批与既有见证批结果在 `8d61a37` 同代码状态真实运行且记录自洽，**沿用并注明来源**；文件批 B1–B15 记录自相矛盾，**不沿用**（重跑情形：结论与证据矛盾）。

**Follow-up Decision**

要求 Act 在当前 Cycle 修复（本 Review 覆盖为最新完整反馈；`Review Result` 保持 `pending`；不创建后继 Cycle；Iteration Plan 不变）：

- **R1（阻塞项）**：按 Plan Context Verification 表既定配方重跑全部文件批——执行时点 `ls tests/*.rs | sort` 实测 N、`B = ceil(N/12)` 等分规则（N=178 时即 2×11 + 13×12）、批内 `--test-threads=1`、`-j 2`、批间串行；逐批记录**实际文件清单**（首末文件须与清单一致）、退出码、passed/failed/ignored；重做覆盖对账（missing/extra/duplicate=0）并以执行时实测清单为基准；以实际数字覆盖 Act Response 验证表 B1–B15 各行与摘要批描述。新失败按公共规则›验证 异常定向审计；单批采集异常按 runbook 失败处理（整批复核 + 注明首跑异常）。B0（556/0/1）与质量门记录自洽且同代码状态（`8d61a37` 工作树干净、覆盖未变化），可沿用并注明来源，亦可随批重跑。
- **R2（Minor M1）**：同步 `src/pipeline.rs` :1413-1414 注释为当前事实（InsertSelect 臂服务主库与附加目标；顶部现为参与开启点、0A000 拒绝面已随 R3 解除）。纯注释修改（无行为变化，不适用先行测试），完成后触及文件 clippy/fmt 复核 0。
- **R3（Minor M2）**：修正摘要逐批合计算术；ISS48 运行见证锚点改为「`param_binding_test` 所在批（以 R1 重跑后的实际批为准）28 例绿」。
- R1–R3 完成后覆盖 Act Response 为当前 Cycle 最新完整快照并改 `reported`，Plan 重新 Review。循环安全：本 Cycle 首次修复轮；修复范围有界（一次合规批系列 + 注释同步 + 记录修正）；执行依据仍为原 Plan Context 的 Verification 表与 T8–T10 Task Definition，无需新执行依据、不触发 Gate 2 重审。同一 gap 若连续两轮未缩小，按公共规则›三次失败 返回设计假设检查。

**Iteration Plan Update**: None。**Next Cycle**: None（当前 Cycle 修复——Act 按 Follow-up Decision 恢复）。**Next Iteration**: None（Iteration 004 展开非本次授权；003 完成判断待修复轮 Review）。报告的 Issue 候选：None（批记录矛盾限于本 Cycle 验证执行面，非范围外产品缺陷）。
