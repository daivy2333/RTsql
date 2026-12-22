# Iteration 002 / Cycle 000: 事务句柄、提交取消终局与写闸门零泄漏（T4/T5/T6）

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T4, T5, T6
- Inherited scope: proposal R2（ISS88 写闸门终局交接与零泄漏）、R4（ISS92 事务句柄不可伪造/Drop 回收、ISS102 提交点取消与恢复一致性）、R8（兼容/受影响回归/无格式与依赖变更）；design D5（句柄归属、Drop/RAII 回收与死状态清理）、D6（提交点、取消与失败终局状态机）、D3（路径限定 `commit_window` 测试支撑前提与取消测试纪律）、D9（兼容边界与模块边界变化清单）；MS69 已合入基线（写闸门按形状与隔离级别分派、默认 RR 快照/`40001` 毒化、组提交 `commit_by_id` 清理账目、恢复回填）与 Iteration 000（T1/T2 已 accepted：WAL checked 等待与失败分类、`WriteOutcomeUnknown`、粘性失败 fail-stop、`CommittedLocalPending`、`PendingTransactionGroups`、`shutdown -> Result`；`commit_with_tables`/`abort_local_cleanup`/`is_indeterminate`/`is_committed_pending` 已落地）、Iteration 005（T11/ISS109 accepted）与 Iteration 001（T3/ISS89 accepted）交付结果作为当前起点；当前 `tests/*.rs` N=205（T5 新增 `tests/commit_cancellation_test.rs` 后 N=206）。
- Excluded scope: T3/ISS89 BufferPool（Iteration 001 已 accepted，不重做）；T7/T8 ISS113 提交-检查点/组决议/中止并发根因修复与 `session_gate` 覆盖扩展（Iteration 003，本轮不得提前扩大 `session_gate` 覆盖）；T9/T10 `close` 文件锁文档与最终 M19 全量（Iteration 004）；T1/T2 已定 WAL 失败分类、关闭/组结果合同（不改变其语义，仅消费）；显式事务内 DDL 合同/MS71、公开门面收窄/MS72、server 会话/MS75；页/WAL/文件/站点格式或恢复协议变更；BufferPool 接口/页格式；项目级产物（milestones、全局 tasks、模块条目、M/I/R/SNAPSHOT、Issue、README、Runbook）；新增依赖、身份证明机制、判定层、专用脚本、`evidence/`；`formal/`、Lean change worktree、主仓库工作区。

**Applicable M**

- M13（异步执行原则）：async 路径不持 `std::sync::Mutex` 跨 `.await`；闭包内禁止 `.await`（FnOnce 非 async 编译期强制）；BufferPool 闭包内禁止递归调用其他 BufferPool 方法；BTree 写操作通过 `BTree::from_root()` + `spawn_blocking` 隔离。
- M19（全量测试分批执行约束）：全量回归验证 SHALL 分批执行：测试目标（`--lib`/`--bins` 与各集成测试文件）按确定性顺序分组，每组一次独立的 `cargo test … --test … -- --test-threads=1` 调用，批间顺序执行、同一时刻只有一批在跑；SHALL NOT 用一次无目标过滤的全量调用跑完（无论串行还是默认并行度），SHALL NOT 用默认并行度跑任何全量批次。批大小按机器能力调整（经验值 8–12 个目标/批）；分组顺序固定（如目标名字典序），保证覆盖可核对、不重不漏。单次目标验证（`--test <name>`、单独 `--lib` 等非分批运行）同样使用 `--test-threads=1` 串行执行；SHALL NOT 用默认并行度跑任何测试调用（含单元测试与定向运行）。新增测试 SHALL 保持「单用例自带独立 TempDir 现场」形态，不依赖并行度，也不得引入对执行顺序、并发度或批次边界的假设。验证记录中的全量结论 SHALL 注明分批执行方式并保留各批的 passed/failed 计数；全量 Gate 等价于「全部批次各自 0 failed」，缺一批不得声明全量通过。
- M20（范围外缺陷的承载闭环约束）：实施或探索中发现的、当前 change 范围外的实质缺陷，SHALL 走完整承载闭环——登记 Issue（`experience-recorder`）→ 建 change（`plan`）→ 实施修复（`act`）→ 收尾（`docs-maintainer`）；SHALL NOT 只做等级分类（严重度、优先级）后搁置。等级分类只决定承载顺序与排期，不构成处置结论；缺陷不因等级低而免于承载。承载落点按缺陷所在层确定：落在存储/索引层的由存储域后续 change 承载，落在 DDL 目录面的由 DDL 目录面的后续 change 承载；与哪一里程碑相邻排期由 `milestone-planner` 统一裁定。发现方只报告与移交，不在当前 change 内扩范围修复；当前 change 的验收面只覆盖本 change 范围内的行为。适用边界：本条为人工/常规流程的基线；autopilot goal 驱动自动调度下同一批实施产出的实质缺陷改由当前 change 追加 Iteration 就地承载，见 M23。
- M22（模块向统一诊断报告信息的接口约定）：统一门面：诊断经单一门面模块（`rtsql::diagnostics`）收发；各模块不得新增 `eprintln!`/`println!` 直写出口。数据模型：`Record` / `StageSample` / `StageStat` / `TraceSample` / `Summary` / `WaitTotals`，分事件记录与性能统计两类；`Severity`（Info / Warn / Error）与 `Category`（Compute / Lock / Queue / Io / Schedule）。采集接线：语句阶段树走 task-local 阶段栈（`with_statement_stages` / `open_stage` / `close_stage` / `record_stage`），等待走等待槽（`WaitSlot` / `FlushWait` / `record_wait` / `record_page_read`，文件页读经 `PageReadTimer` 的 Drop 记账）；会话槽 `Diagnostics` 独占配置下发与摘要环形保留，`StatementScope` 在语句结束时按成功 / 失败 / 取消三种结局收口；渲染单点 `render(summary, detail)`。职责边界：模块产生自身事件与统计（模块自己持有阶段语义）；门面独占配置（详细程度 / 观察类别 / 采集内容三项独立配置）、跨异步上下文关联与输出限量；诊断只观察，不改变 SQL 结果、错误文本与 SQLSTATE。「用户可见 stderr 告警」的有无变化属行为变化，SHALL 由承载 change 的 proposal 与 design 明示，不得借诊断名义静默吸收。错误继续走 `Result` 返回值（错误不是诊断事件）；SQLSTATE 三源分类不变。
- M23（自动调度中途缺陷的就地承载约束）：适用边界与 M20 互补：人工/常规流程的缺陷承载按 M20 闭环，默认直接执行与最小成本进入路径按公共规则 › 默认工作模式；本条只覆盖 `autopilot` 接收 goal 指令推进 change 规划与实施期间中途发现的实质缺陷（Act/Plan 记录的 Issue 候选；实质缺陷界定沿用公共规则 › 实质问题，与 M20 同一口径）。goal 注入的授权（公共规则 › 路由）覆盖「登记 Issue」的用户指令环节：此类缺陷由 `experience-recorder` 直接登记，不等用户单独指令。登记后不为该缺陷另建 change、不推回路线重排；由 `plan` 在当前 change 的 Iteration Map 追加一轮新 Iteration 承载修复——发现后追加，不预建；`autopilot` 按正常状态路由推进该 Iteration 至 Review accepted，随后进入正常收尾。缺陷超出该承载方式（需新需求裁定、修改已批准 Acceptance 或扩大 goal 范围）时，子代理停止并回报用户决定，不自动扩权。
- M24（领域判断分叉的专家决策路径）：遇到需要领域判断的分叉（语义选择、契约形式、模型结构、验证策略、对齐方式、工具取舍等）时不上问用户，改为按 `plan` 技能的 `references/expert-consultation.md` 咨询对应只读专家，采用专家建议作为决策依据；调用方（规划、实施、评审角色）负责核实建议、作出决定，并把所选方案、理由与被替代方案记录进其既有产物（design、Task Definition、Review Findings 或 Act Response）。专家映射沿用该引用文件的默认表与项目覆盖规则，模块级形式化验证用 `lean` 专家。专家只返回建议，不修改项目文件、不推进流程；专家未返回有效结果时按对应技能正文自行判断，并在产物中标注未咨询及原因。仍然停下回报用户的只有四类：扩大 goal 范围、不可逆操作或数据迁移、修改已批准 Acceptance、触及跨模块公共面且确需用户拍板。本条把公共规则 › 行为约束「多种解释会改变结果时请求用户决定」在领域判断类场景中具体化为转交专家，而不是上问用户。

**Objective**

完成 Iteration 002 的稳定结果：事务句柄只能由当前库的活动事务持有（伪造、跨库、失效句柄被拒绝且零副作用）；`Transaction` 丢弃（Drop/RAII）及提交/回滚失败或取消有明确回收路径，清空活跃集、`tx_versions`、参与库与写闸门，死状态 `TransactionState` 清理；auto-commit 与显式提交在提交点（`CommitTxn` 原子入队 WAL 缓冲）前取消不提交、提交点后（含等待持久化与持久确认后）取消由不可取消终局任务完成或按既有失败分类收尾，运行期结论与崩溃重开恢复结论一致，ISS102 先确定性 RED 再修复；写闸门在成功、失败、超时、取消、回滚与回收各路径持至事务终局，不提前释放、不泄漏，锁序 `write_gate → session_gate` 与 `DatabaseLocked` 错误面保持；受影响回归按 M19 分批通过；不改 WAL/页/文件格式、恢复分类优先规则、隔离/快照/毒化语义与既有公开行为（除 design D5 明确批准的句柄 API 变化）。

**Investigation Facts**

- Starting point: 本 worktree `/home/daivy/projects/RTsql-changes/2026-12-21-ms70-transaction-durability-cancellation`，分支 `changes/2026-12-21-ms70-transaction-durability-cancellation`，HEAD `40500a1`（Iteration 001 T3 accepted；`ls tests/*.rs` = 205；工作区干净）。Iteration 000（T1/T2）与 Iteration 005（T11/ISS109）、Iteration 001（T3/ISS89）均已 accepted；Iteration 002 依赖 Iteration 000 的 WAL 结果/错误分类与 fail-stop 状态（已满足）；Iteration 001 与本 Iteration 无共享实现依赖（仅作为已完成的前序 Iteration）。当前无新专家咨询需求（见 Gate 2）。
- Current-State Evidence（HEAD `40500a1` 实读源码；revision 仅定位现场和判断适用性）：
  - **事务句柄、死状态与回收（T4 / ISS92）**：
    - `src/transaction/manager.rs:19-23` 公开 `TransactionState { Active, Committed, Aborted }`（`Committed/Aborted` 无赋值点）；`:27-31` `Transaction { id, snapshot, state }`；`:33-41` `pub fn new(id, snapshot)` 公开构造；`:43-51` `id()`/`snapshot()`/`state()`；`:141` `TransactionManager::begin` 直接 `Transaction::new(tx_id, snapshot)`；`:1089` 单测断言 `tx.state() == TransactionState::Active`；`src/transaction/mod.rs:40` 重新导出 `TransactionState`。全仓 `Transaction::new` 仅 manager + `tests/explicit_tx_test.rs:457,465`（已消费句柄重建，`explicit_tx_double_commit_and_rollback_error` 起始 `:444`）。
    - 公开事务入口只使用 `tx.id()`，无 owner/active 校验：`src/database.rs:1201-1206` `begin` 仅 `ensure_wal_writable` + `manager.begin()`；`:1245-1270` `commit` → `commit_dispatch(tx)`；`:1592-1629` `rollback(tx)`；`:1641-1659` `execute_in_tx`/`execute_in_tx_with_params` → `pipeline::execute_in_tx(..., tx.id())`；`:1176-1192` `open_rows_in_tx`/`open_rows_in_tx_with_params` → `Some(tx.id())`；`:2370-2383` `PreparedStatement::execute_in_tx` → `execute_stage_in_tx(..., tx.id())`。`TransactionManager::commit_with_tables`（`src/transaction/manager.rs:167-244`）与 `abort`/`abort_by_id`（`:321-391`）均按 id 操作：对不活跃 id 的 commit 已会写 `CommitTxn`（WAL 已入批）后才因 `active.remove` 失败返回 `CommittedLocalFinalizationFailed`；abort 对不活跃 id 先写 `AbortTxn` 再清理并因 active 缺失返回错误（伪造句柄有 WAL 副作用且不拒绝于入口）。`StorageError::Transaction(#[from] TransactionError)` 已存在（`src/storage/error.rs:208`），`TransactionError` 当前仅 `NotFound/AlreadyCommitted/AlreadyAborted/LockConflict/VersionChainCorrupted`（`src/transaction/error.rs`）。
    - `Database::open_internal` 在 `src/database.rs:869` 构造 `Arc::new(TransactionManager::new())`，在 `:333,1064` 构造 `implicit_transactions: Arc<Mutex<HashSet<u64>>>`；`ImplicitTxGuard`（`:406-438`）Drop 同步插入登记表；`reclaim_abandoned_implicit_transactions`（`:1413-1438`）drain 登记并逐 id 调 `reclaim_implicit_tx`（`:1441-1490`；先跳过 `is_indeterminate`/`is_committed_pending`，非 active 摘除，解析表元数据，丢弃已删表版本条目，`abort_by_id`，随后无条件 `release_tx_write_gate`）；回收触发点包含 pipeline 写语句入口（`src/pipeline.rs:856,978,1443,3419`）、`maybe_auto_checkpoint`（`database.rs:1508`）、`checkpoint_under_session_gate`（`database.rs:1805`）、`backup_to`（`database.rs:1952`）。`Transaction` 无 `Drop`；无显式事务 abandoned 登记；无 owner token；`Snapshot::new` 公开（保持公开，`src/transaction/snapshot.rs`）。
    - 兼容/语义约束：`commit_dispatch`（`database.rs:1275-1300`）对 RR/Serializable 已毒化事务先检查 `is_poisoned(tx_id)` 再 `self.rollback(tx)` 返回 `SerializationFailure`（40001）；`execute_stage_in_tx_routed_gated`（`pipeline.rs:1855+`）先检查毒化再取闸门/Serializable `first_write_permitted`；`TransactionManager::tx_snapshot`/`contexts`/`write_epoch` 与 `TransactionSession`（`src/transaction/session.rs:22-105` 以 `Option<Transaction>` 持有会话事务，commit/rollback take 后调 `db`）必须保持；`Database` `Clone` 共享同一次打开的 registry/gates；ATTACH 参与库是独立 `Database`/独立 owner。
  - **提交点、取消与失败终局（T5 / ISS102）**：
    - `TransactionManager::commit_with_tables`（`manager.rs:167-244`）：先查 `wal.fatal_error`，持 `wal.session_gate().lock().await`（`src/wal/buffer.rs:137-140` 为 `tokio::sync::Mutex<()>` 字段），调用 `wal.append_and_wait_checked(CommitTxn, tx_id).await`（`buffer.rs:172-270`：在 `flush_gate` 临界区内完成记录入队 + waiter 登记（`:192-236`），之后在临界区外 `notify.notified().await`）；`Err` 走 `handle_commit_wal_failure`（`manager.rs:246-271`：`WriteOutcomeUnknown` → `mark_indeterminate` + `CommitOutcomeUnknown`；确定失败 → `abort_local_cleanup`（`:273-297`）本地清理）；`Ok` 后 `commit_mark_versions`（`:212-221`，失败标记 `committed_pending` 并返回 `CommittedLocalFinalizationFailed`）→ 活跃集/contexts/poisoned 移除（`:228-244`）→ 清 `tx_versions`（`:247`）。取消落在 `append_and_wait_checked` 或持久确认后的 await 时：future 被丢弃，waiter 槽随 future 消失、`session_guard` 释放、无终局收尾；记录仍留在缓冲/后台刷盘，之后 `CommitTxn` 仍会持久化；T4 落地后 `Transaction`/`ImplicitTxGuard` Drop 登记 abandoned，下一个回收触发点 `reclaim_implicit_tx` 见 active 仍含 tx → `abort_by_id` 写 `AbortTxn` + 清理版本；恢复 `src/wal/recovery.rs` 以 `committed_tx_ids` 优先（`:894-958` 分类、`:1182-1187` 排除 committed、回填提交标记），形成运行期中止 vs 重开提交相反（ISS102 静态路径，取消竞态未动态复现）。提交前取消（取得闸门/表解析前或未入队）：无 `CommitTxn`，Drop 登记后回收中止与重开均未提交。
    - 生产提交直调点：auto-commit DML `src/pipeline.rs:862,905,1018,1096`（`guard` 在 `:1027` 附近武装，commit/Abort 成功才 disarm）；auto-commit CALL `src/pipeline.rs:862/905`；CTAS 隐式事务 `src/pipeline.rs:1569` 直接 `transaction_manager.commit_with_tables`（`:1641`）；ALTER TABLE RENAME/DROP COLUMN `src/executor/alter_table.rs:401,425` 与 `:545,571` 直接 `commit_with_tables`；多文件参与事务开启 `src/pipeline.rs:3283`。D6 要求上述所有生产提交调用统一走取消安全终局路径，不能保留绕过取消保护的直调（`TransactionManager::commit` 的 manager-only 兼容封装可保留供单测）。
    - 组提交：`src/transaction/group.rs:255-347` `commit_group`（PreparePhaseGuard Drop unwind；`GroupDecision(commit)` 持久即终局；决议后 spawn 分离任务逐成员 `commit_member`（`:197-234`：checked wait `CommitTxn` → `commit_mark_versions` → `commit_by_id` → `unregister_pending_group`，失败提前返回并保留未决组登记）→ `pause_after_group_decision` → 返回 group_id）。`Database::commit_with_participants`（`database.rs:1332-1392`）在 `commit_group` Ok 后调 `wait_group_members_resolved`（`:547-583`，超时返回 `CommittedLocalPending { unresolved_tx_ids }`），随后 `release_group_write_gates(&roster)` 并 `maybe_auto_checkpoint`；Err 时（非 `DecisionOutcomeUnknown`）`abort_member` 并释放全员闸门；`DecisionOutcomeUnknown` 标记全体 indeterminate 且保留闸门。取消落在 `wait_group_members_resolved` 等 await 时外层 future 丢弃、分离提交任务继续但终局/闸门无收尾；组决议持久后调用方丢弃时成员需按已提交终局收敛，不得被回收写 `AbortTxn`。
    - 现有测试：`tests/statement_cancellation_test.rs` 覆盖语句执行中放弃/回收，不覆盖提交等待中的取消；`tests/commit_failure_test.rs` 覆盖 WAL 失败分类、`CommitOutcomeUnknown`、`CommittedLocalPending`、组参与者失败；`tests/group_commit_protocol_test.rs::s5_cancel_after_decision_detached_completes` 以协调者原语验证重开可见，未断言运行期可见/无 `AbortTxn`/无残闸；`tests/explicit_tx_test.rs`、`tests/default_isolation_test.rs`、`tests/default_concurrency_test.rs`、`tests/serializable_isolation_test.rs` 锁定隔离/毒化/提交语义。
  - **写闸门终局交接（T6 / ISS88）**：
    - 写闸门结构：`Database.write_gate: Arc<tokio::sync::RwLock<()>>`（`database.rs:377`）与显式事务 guard 注册表 `in_tx_write_guards: Arc<Mutex<HashMap<u64, OwnedRwLockWriteGuard<()>>>>`（`:391`）；`acquire_write_gate` / `acquire_write_gate_shared`（`:2126-2172`，`lock_wait_budget` 与 `DatabaseLocked` 文案/`sqlstate: None`）；`register_tx_write_gate`/`release_tx_write_gate`/`release_tx_write_guards_for`（`:2180-2211`）。显式事务在 in-tx 叶首次写取独占 guard 并登记（`pipeline.rs:1891-1907`；Serializable 首写校验在取得后、登记前），附加参与库在 `pipeline.rs:1928-1936` 登记各自 guard；auto-commit 语句叶取 `_write_gate`（`pipeline.rs:696-705`，`AutoCommitWriteGate` 按形状/隔离级别取共享或独占 `:626-656`），DML 附加目标取 `_target_write_gate`（`:1008-1020`）；上述语句级 guard 均为局部变量，语句 future 被取消时立即 Drop 释放，早于事务提交/中止终局。
    - 当前释放点：单文件 `commit_dispatch`（`database.rs:1275-1324`）Ok 后释放主库闸门再 `maybe_auto_checkpoint`；Err 仅对 `CommitOutcomeUnknown`/`CommittedLocalFinalizationFailed`/`ExecutionError` 保留闸门，其余 Err 释放（取消落在 commit 内部时不会执行该释放 → 未完成路径可能残闸）；组 `commit_with_participants`（`:1332-1392`）在 `wait_group_members_resolved` 得到 `Resolved` 或 `TimedOut` 后都 `release_group_write_gates(&roster)`，确定失败 `abort_member` 后也无条件释放全员；`abort_member`（`group.rs:160-195`）忽略 `abort_by_id` 结果后无条件 `release_tx_write_gate`；`rollback`（`database.rs:1592-1629`）参与者先 abort_member、主库 abort，随后无论 `outcome` 是否 Err 都 `release_tx_write_guards_for`；`reclaim_implicit_tx`（`:1441-1490`）`abort_by_id` 之后无条件释放（即使 abort 失败保留 active）；`commit_with_participants` 的 `DecisionOutcomeUnknown` 分支保留闸门（fail-stop）必须保持；`backup_to`（`:1898+`）以 `write_gate → session_gate` 顺序取两闸门，`checkpoint` 只取 `session_gate`，锁序全局唯一。
    - 现有 gate 测试：`tests/single_writer_guard_test.rs`（`group_commit_releases_participant_gates`、`group_rollback_releases_participant_gates`、`rollback_releases_write_gate_for_next_writer`、`abandoned_call_participant_gate_self_heals_on_next_call`、`call_registered_gates_released_by_commit_and_rollback`、`auto_commit_routed_dml_release_leaves_no_residual_gate`、`main_target_routed_write_and_insert_select_recursion_unaffected` 等）、`database.rs` 内联 `reclaim_releases_write_gate_of_abandoned_in_tx_leaf_tx`（`:2880-2935` 附近）、`tests/commit_failure_test.rs` 组失败/未知用例、`tests/default_concurrency_test.rs`、`tests/group_statement_matrix_test.rs`、`tests/group_tx_session_test.rs`、`tests/caller_operation_tx_test.rs`。
  - **测试支撑与验证入口**：既有路径限定暂停点先例 `src/transaction/group_window.rs`（`static Mutex<Option<HashMap<PathBuf, Arc<Gate>>>>` + `AtomicBool reached` + `Notify`，一次消费、未布防零行为、无运行身份字段）与 `src/executor/ddl_commit_window.rs`；`Database::path()` 可作路径键；`Database::wal_buffer` 为公开字段，`WALBuffer::do_flush` 公开，lib 内测试可用 `pub(crate)` 的 `quiesce_for_checkpoint`/`resume_after_checkpoint` 作确定性 WAL 暂停缝（非 sleep 判据）；`transaction/mod.rs` 当前导出 `pub mod group_window`，T5 新增的 commit 窗可沿同型作为测试支撑模块。受影响但未改动的测试目标需按当前 `tests/*.rs` 核对（N=205；新增 `tests/commit_cancellation_test.rs` 后 N=206，其余不新增文件除非确有必要并重算批次/覆盖对账）。
- 既有验证结论沿用：Iteration 000 accepted（lib 648/0/1 等基线计数见其 accepted Plan Review 与 Act Response）、Iteration 005 accepted（B02 12 目标 154/0/0）、Iteration 001 accepted（定向 10/0/0、B00 648/0/1 + bins 0/0/0、B01 91/0/0、`cargo check --all-targets` 退出 0 仅既有告警、`tests/*.rs` N=205、工作区干净）。本 Iteration 不重跑无过滤全量，不取仓库级全量锁（最终全量留 Iteration 004 / T10）。

**Implementation Guidance**

1. **执行顺序**：T4 → T5 → T6（每个任务先完成自身 RED→GREEN 再进入下一任务；T5 使用 T4 的 owner/handle 生命周期、私有阶段状态与回收触发点，T6 使用 T4/T5 的终局结果与清理结果）。三个任务均在本 Cycle 内交付，不拆分新 Iteration；T4 新增的私有状态 API 可由 T5 在同一 `TransactionManager` 内扩展，但不得破坏 T4 已验行为。
2. **T4 句柄归属与回收接线**：`Database::open_internal` 当前构造 `TransactionManager::new()`，`implicit_transactions` 是 `Database` 字段；可将 owner/abandoned 注册表注入 manager 或由 manager 持有并让 `Database::reclaim_*` 消费，只要满足：`Database` 克隆共享同一次打开的 owner/回收面；独立 `TransactionManager::new()`（大量 manager/executor 单测）仍能正常 begin/commit/abort；ATTACH 参与库各自 owner（主库 `Transaction` 在参与库公开入口被拒绝）；`Transaction` Drop 同步登记（`std::sync::Mutex` 短临界区、无 I/O、无 spawn、不跨 `.await`，M13）；成功/已接管/终态先 disarm，避免已提交/未知/已终结事务被 Drop 误登记。回收触发点必须包含写语句入口且在取得写闸门之前（避免被放弃显式事务持有的闸门挡住回收）、`begin`/`commit`/`rollback` 入口、`checkpoint`/`close`/`maybe_auto_checkpoint`；回收失败保留登记供下次重试并保持写闸门（T6 绑定释放），跳过 `is_indeterminate`/`is_committed_pending` 及 T5 引入的 Committing/终态。显式多文件事务 Drop 回收登记在 `in_tx_participants` 的参与事务（及各自状态/账目）。`TransactionState` 及其字段/方法/导出删除后，manager 单测改为用 `active_transactions()`/registry API 断言活跃性，不保留 deprecated 别名。
3. **T5 提交点与终局任务**：提交点 = `CommitTxn` 记录与 waiter 在 `WALBuffer` 的 `flush_gate` 临界区内原子入队（当前 `append_and_wait_checked` 的入队段）；入队前的任何 await 取消/失败不得产生 `CommitTxn`，事务归调用方/Drop 回收中止；入队后事务所有权（含必要 owned `session_gate`/`flush_gate` 守卫、写闸门或 T6 交接句柄）交给不随调用方 future 丢弃而取消的终局路径，由该路径等待持久结果并完成终态收尾（成功标 committed/移出 active/清 `tx_versions`；确定失败按 T1 现有分类做本地中止清理；未知 → `CommitOutcomeUnknown`/Indeterminate 不清不 abort；已持久本地最终化失败 → `CommittedLocalFinalizationFailed`/CommittedLocalPending fail-stop）；外层 `Database::commit`/调用方 future 只 await 该终局任务结果，被 drop 只放弃等待。可将 `WALBuffer` 的会话/刷盘闸门改为可取 owned guard 的内部原语或提供等价原子入队点，但不修改 WAL 帧/记录格式或 `WalError`/`StorageError` 既有分类字段。`TransactionManager` 增加私有阶段状态（Active/Committing/Committed/CommittedLocalPending/Indeterminate/Aborted 等，具体内部名自定），`abort_by_id`/`reclaim_*`/`rollback` 检查并拒绝/跳过 Committing 与终态事务；组提交在 `GroupDecision(commit)` 持久后成员进入不可中止终局，已提交成员不得被回收写 `AbortTxn`；成员本地提交失败/未收敛保留既有 pending group 语义与 fail-stop 状态。**不扩大 `session_gate` 覆盖到 `commit_mark_versions`/活跃移除/中止序列化**（ISS113 仍留给 Iteration 003 T7/T8 独立复现；只保持当前会话闸门覆盖范围并满足取消终局）。
4. **确定性取消测试支撑**：新增 `src/transaction/commit_window.rs`（沿用 `group_window.rs` 形态：按数据库路径/WAL 路径限定的静态 map、一次消费、未布防零行为、`AtomicBool reached` + `Notify release`、无运行身份字段），提供 `BEFORE_DURABLE`（`CommitTxn` 入队前，事务仍归调用方）与 `AFTER_DURABLE`（`CommitTxn` 确认持久后、可见性标记前）两个暂停点及对应 arm 函数；挂点放在真实生产提交路径（所有统一终局调用者，不能只挂单文件而漏 CTAS/alter_table/组）。测试用 oneshot/Notify/abort 或 drop future + await 结束确认析构，可用 `quiesce_for_checkpoint`/`do_flush` 等内部确定性缝定位入队后等待段；禁止 `sleep`、调度轮询次数、固定哈希种子或墙钟作行为判据（超时仅作夹具防死锁错误消息）。每用例独立 `TempDir`/数据库实例，不依赖执行顺序或并发度。
5. **锁纪律与写闸门**：所有 `std::sync::Mutex`（句柄 Drop 登记、abandoned 集合、写闸门注册表）只在短同步临界区持有，不得跨 `.await`（M13）；终局任务/Drop 守卫不得在持有 `tokio::sync` 锁时反向获取其他锁，保持全局唯一锁序 `write_gate → session_gate`；回收触发点先回收再取写闸门，避免等待被放弃事务持有的闸门。写闸门释放单点绑定终局结果：成功提交/成功中止清理完成释放；确定失败但清理未完成、abort 失败、回收失败、未知/本地最终化失败保留供重试/fail-stop；释放必须幂等且不阻塞、不取锁。保留 `backup_to` 停写窗口与 `acquire_write_gate*` 的 `lock_wait_budget`/`DatabaseLocked` 错误面。
6. **范围与停止**：不改 WAL/页/文件/站点格式、恢复分类优先规则、`Snapshot::is_visible`/隔离级别/毒化 `40001`/写闸门按形状分派/`backup_to` 语义；不触碰 BufferPool、Iteration 001/003/004/005 产物或其它已交接 Cycle；发现范围外实质缺陷按 M20/M23 报告不扩范围；命中停止条件（同一验证点连续失败 3 次/同一问题连续修复 3 次、根因无法确认、需改格式/恢复协议/跨模块公共面/接口错误语义、需新专家结论改变设计）停止并回报 Plan。

**Task Definitions**

### T4: 事务句柄不可伪造、Drop/RAII 回收与死状态清理（ISS92）

- Requirement/Scenario: R4（S4 事务句柄伪造/误用/丢弃、S13 兼容约束）、R8（兼容/受影响回归/无格式与依赖变更）；design D5；ISS92。
- Depends on: None（Iteration 002 首个任务；T5/T6 依赖 T4 的 owner/句柄状态与回收）。
- Targets:
  - `src/transaction/manager.rs`（`Transaction` 构造/字段/owner/armed 状态、`TransactionManager::begin`/`commit_with_tables`/`abort`/`abort_by_id`/`abort_local_cleanup` 的句柄/状态与回收协调、私有阶段状态基础、删除 `TransactionState` 及 `state` 字段/方法、`#[cfg(test)]` 内部测试）
  - `src/transaction/mod.rs`（移除 `TransactionState` 重导出；保留 `Transaction`/`TransactionManager` 等既有导出）
  - `src/transaction/error.rs`（按 D5 新增 `InvalidHandle`/`ForeignTransaction`/`NotActive` 等明确拒绝变体；既有 `AlreadyCommitted`/`AlreadyAborted`/`NotFound` 保留供内部/竞态防御）
  - `src/database.rs`（`Database` 打开接线 owner/abandoned 注册表；`begin`/`commit`/`rollback`/`execute_in_tx`/`execute_in_tx_with_params`/`open_rows_in_tx`/`open_rows_in_tx_with_params` 入口 owner+active 校验；扩展回收（覆盖显式句柄、隐式事务、参与库、在写闸门获取前的触发点；`checkpoint`/`close`/`maybe_auto_checkpoint` 触发点；回收失败保留登记）；`Database::begin` 在 fail-stop 拒绝、正常仍 Ok；`PreparedStatement::execute_in_tx` 校验）
  - `src/pipeline.rs`（`execute_in_tx*`/`open_rows` 等消费校验结果与错误映射；不改变语句执行/可见性语义）
  - `tests/explicit_tx_test.rs`（更新已消费句柄双提交测试为跨库/失效句柄拒绝测试并补显式丢弃回收行为用例；不弱化既有事务行为断言）、`tests/cross_db_dml_test.rs`（如需要：跨库/多文件显式事务句柄拒绝与 Drop 回收参与者）、`tests/single_writer_guard_test.rs` 或 `src/database.rs` 内联（被放弃显式事务回收释放写闸门、零预算后续写可成功）、`tests/default_isolation_test.rs`（毒化/隔离语义保持，必要时仅补断言不改行为）
- Current behavior:
  - `Transaction::new` 公开且 `TransactionState` 公开；`execute_in_tx*`/`open_rows_in_tx*`/`PreparedStatement::execute_in_tx`/`commit`/`rollback` 只取 `tx.id()`，不校验 owner/active，允许跨库同 id 句柄误用或伪造句柄触发数据库副作用（commit 对未知 id 会写 `CommitTxn` 后失败；abort 对未知 id 会写 `AbortTxn`）；`tests/explicit_tx_test.rs::explicit_tx_double_commit_and_rollback_error` 以公开构造重建句柄。
  - `Transaction` 无 `Drop`，显式句柄直接丢弃后活跃集与 `tx_versions` 残留，写闸门（`in_tx_write_guards`）残留；`reclaim_abandoned_implicit_transactions` 只回收隐式登记表，不覆盖显式 Drop；多文件显式事务丢弃后主库/参与库参与事务与闸门残留；无 owner 归属（不同库 tx id 从 1 起碰撞）。
  - `TransactionManager::begin` 返回 `Transaction` 无状态表；`Database::begin` 在 WAL 粘性失败时已由 T1 `ensure_wal_writable` 拒绝。
- Required behavior:
  - `Transaction` 只能由当前库的活动事务持有：移除公开 `Transaction::new`（改 `pub(crate)`/私有或同等不可外部构造）；本次打开创建唯一 owner token（进程内内存身份，不持久化、不跨重开、不作运行/审计身份机制）；`Transaction` 记录 owner 与 armed/状态，所有公开接收/借出 `Transaction` 的入口（`Database::execute_in_tx`/`execute_in_tx_with_params`/`open_rows_in_tx`/`open_rows_in_tx_with_params`/`commit`/`rollback`、`PreparedStatement::execute_in_tx`）在产生任何副作用前校验 owner 与 active 状态；跨库句柄、内部构造的无效/已终结句柄被明确拒绝（`StorageError::Transaction(TransactionError::...)`，`sqlstate: None`）且零副作用（不写 `CommitTxn`/`AbortTxn`、不改活跃集/版本/闸门）；`Transaction::id()`/`snapshot()` 与 `Snapshot::new` 保持公开；已毒化活动事务的 `commit`/`rollback` 路径与既有 `AlreadyCommitted`/`AlreadyAborted`/`NotFound` 保留语义不回归。
  - Drop/RAII 与回收：`impl Drop for Transaction` 在 armed 且未被数据库接管/终结时同步登记 tx id 到当前库 abandoned 集合（`std::sync::Mutex` 短临界区、无 I/O、无 spawn、不跨 await）；成功/已接管/终态先 disarm，避免已提交/未知/已被终局任务接管的句柄误登记；`reclaim_abandoned_*` 扩展覆盖显式、隐式与参与库（显式多文件事务 Drop 同时回收 `in_tx_participants` 登记的参与事务），触发点包含写语句入口（在取得写闸门之前）、`begin`/`commit`/`rollback` 入口、`checkpoint`/`close`/`maybe_auto_checkpoint`；回收成功清空活跃集、`tx_versions`、参与库/参与登记与（在 T6 完成后）写闸门，跳过 `is_indeterminate`/`is_committed_pending` 及 T5 阶段状态中的 Committing/Committed/CommittedLocalPending 等终态；回收失败保留登记供下一次重试且不丢活跃/版本，返回明确错误；失败/取消后的显式句柄同样有可重试回收路径。
  - 死状态清理：删除公开 `TransactionState` 枚举、`Transaction.state`/`state()` 与 `src/transaction/mod.rs` 重导出；内部阶段/终态状态迁入 `TransactionManager` 私有表（为 T5/T6 提供 Active/Committing/Committed/CommittedLocalPending/Indeterminate/Aborted 等私有表示；T4 不改变已定提交/失败分类的外部错误语义）；更新仅有的单测引用（`manager.rs:1089` 等）改为通过 manager 活跃集/状态 API 断言。
  - `Database::begin` 签名保持 `Result<Transaction>`，WAL 粘性失败拒绝、正常行为不变；`Database` 克隆共享同一次打开的 owner/回收注册表；ATTACH 参与库各自 owner，主库事务不能在其公开 API 通过校验，内部组路径按参与库注册表工作。
- Preserve: `Snapshot::new` 公开与 `Snapshot::is_visible*`/隔离语义；`Transaction::id()`/`snapshot()`；`TransactionManager::new()` 独立构造在既有 manager/executor 单测中的可用性；`Database::begin` 签名与 `ensure_wal_writable` 行为；既有 RR/RC/Serializable 毒化 `40001` 与回滚收尾、默认快照/可见性；既有 `ImplicitTxGuard`/`MultiFileImplicitTxGuard` 隐式回收语义与已删表处理；写闸门 `acquire_write_gate*` 的预算/`DatabaseLocked` 错误面与锁序（T6 负责释放时机）；WAL 记录格式/恢复语义；M13/M19/M22/M24。
- Forbidden: 改变隔离/快照/毒化语义或读写可见性；新增持久化/跨进程句柄协议、身份证明机制、判定层或专用脚本；保留公开伪造构造入口；在 Drop 中做 I/O/spawn/await；在 async 路径持 `std::sync::Mutex` 跨 `.await`；修改 BufferPool、WAL 帧/页/文件格式、Iteration 001/003/004/005 产物、项目级 docs/milestones/modules/M/I/R/SNAPSHOT/Issue/README/`formal/`/Lean worktree/主仓库工作区；新增依赖或 `evidence/`；扩大 T6 写闸门释放范围或提前实现 T5 终局任务（可在 T4 建立必要私有状态但不得改变提交取消外部语义）。
- Test:
  - 先行测试（加在 `tests/explicit_tx_test.rs`、`tests/cross_db_dml_test.rs`/`src/database.rs` 内联、必要时 `tests/single_writer_guard_test.rs`；`tests/commit_cancellation_test.rs` 留 T5；每用例独立 `TempDir`/实例）：
    - `foreign_and_cross_db_handle_rejected_without_side_effects`：库 A 开启事务，库 B 开启/持有同号 tx；用 A 句柄在 B 执行 `execute_in_tx`/`open_rows_in_tx`/`commit`/`rollback`（及 `PreparedStatement::execute_in_tx`）均返回明确错误，B 活跃集/版本/写闸门/WAL 字节零变化，A 事务仍可用；更新 `explicit_tx_double_commit_and_rollback_error` 为跨库/失效句柄拒绝断言并保留「库仍可用」验证（不弱化既有合法事务断言）。
    - `invalid_or_stale_handle_rejected_without_wal_side_effects`（manager/database 内联，用 `pub(crate)` 测试构造或内部 API）：构造不在活跃集/已终结/错误 owner 的句柄调用入口被拒绝，催化 WAL 无 `CommitTxn`/`AbortTxn`、无活跃/版本/闸门副作用。
    - `dropped_explicit_tx_is_reclaimed_at_next_trigger`：显式事务写入后直接 drop 句柄（不提交/回滚）→ 下一个写语句/`begin`/`commit`/`rollback`/`checkpoint`/`close` 触发回收：活跃集空、`tx_versions` 空、运行期与重开均不可见、写闸门释放（零预算下一写成功）。
    - `dropped_explicit_multi_file_tx_reclaims_participants`：多库显式事务（ATTACH/组路径）写入主库与参与库后 drop 主句柄 → 回收主库与参与库参与事务/版本/闸门，运行期与重开均不生效。
    - 死状态清理：编译期无 `TransactionState`/`state()` 引用（更新 manager 单测），正常 begin/commit/abort、毒化 40001 提交、隔离回归保持。
  - RED 命令与预期（新实现前当前 HEAD/T4 未改代码）：`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test explicit_tx_test -- --test-threads=1 < /dev/null`（及新增用例所在目标）新行为断言失败（跨库句柄被当前实现接受/作用于 B、Drop 句柄后活跃集/闸门残留，或 `Transaction::new` 仍公开可伪造）；失败必须来自目标行为断言，不是夹具/未命中门。若某形态在基线即通过，记录为护栏并说明，不删弱断言。
  - GREEN 命令与通过条件：上述定向目标各自退出 0 / 0 failed；`cargo check --all-targets` 退出 0 且无新增告警；受影响回归按 Verification 的 B00/B01/B02 完成（T4 完成后先跑自身影响面，最终 Cycle 收尾全量 B00/B01/B02）。
  - 失败含义：仍接受伪造/跨库/失效句柄或产生 WAL/账目副作用；Drop 后活跃事务/版本/参与库/闸门残留或无法回收；删除 `TransactionState` 破坏合法事务/隔离/毒化行为；新增编译告警或格式/公共面越界。
- Additional verification: 若 T4 改动触及 `tests/default_isolation_test.rs`/`serializable_isolation_test.rs` 的毒化路径，复跑这两个目标确认 40001/回滚收尾不变；文件库与 `:memory:` 至少各覆盖一次 Drop 回收（独立 TempDir/实例）。

### T5: 提交点、取消与失败终局状态机（ISS102，先确定性复现）

- Requirement/Scenario: R4（S2 提交点前取消不提交、S3 提交点后取消不产生 `AbortTxn` 且运行期/重开提交一致、S12 取消与重开一致性）、R8（兼容/受影响回归/无格式与依赖变更）；design D6、D3（提交窗测试支撑前提）；ISS102。
- Depends on: T4（owner/句柄生命周期、私有状态基础与回收触发点）。
- Targets:
  - `src/transaction/manager.rs`（`TransactionManager::commit`/`commit_with_tables` 提交点与终局任务接线、私有阶段/终态状态表、`commit_mark_versions`/`commit_by_id`/`abort_by_id`/`abort_local_cleanup`/`reclaim` 跳过 Committing/终态、失败分类保持 T1）
  - `src/wal/buffer.rs`（如需：`append_and_wait_checked` 拆分/扩展为原子入队 + 可取 owned `session_gate`/`flush_gate` 或等价内部原语；不改变 WAL 帧/记录格式、不改变 `fatal_error`/`WalError` 语义；`append_and_wait_checked` 既有调用者迁移）
  - `src/database.rs`（`commit`/`commit_dispatch`/`commit_with_participants`/`rollback`/`reclaim_implicit_tx` 与终局任务/状态机协同；取消只放弃等待；所有生产单文件/组提交走统一终局路径；`begin`/WAL fail-stop 保持）
  - `src/pipeline.rs`（auto-commit DML/CALL 的 `guard`/commit 调用与取消/错误收尾；CTAS 隐式事务 `commit_with_tables` 改走统一终局路径）
  - `src/executor/alter_table.rs`（RENAME/DROP COLUMN 隐式事务提交改走统一终局路径，不保留绕过取消保护的直调）
  - `src/transaction/group.rs`（`GroupCoordinator::commit_group`/`commit_member`/`abort_member` 在提交点/决议终局与取消下标记成员 Committing/终态、不得对已持久提交成员写 `AbortTxn`/回收中止；既有决议前 unwind、决议后分离提交、pending group 语义保持）
  - `src/transaction/commit_window.rs`（新增测试支撑：路径限定 `BEFORE_DURABLE`/`AFTER_DURABLE` 暂停点；导出方式与 `group_window` 同型）
  - `src/transaction/mod.rs`（如 `commit_window` 需导出给集成测试）
  - `tests/commit_cancellation_test.rs`（新增；tasks.md B01 目标）、`tests/commit_failure_test.rs`/`tests/group_commit_protocol_test.rs`/`tests/group_statement_matrix_test.rs`/`tests/explicit_tx_test.rs`/`tests/statement_cancellation_test.rs`（按变更追加或保持既有断言；不改弱既有测试）
- Current behavior:
  - `TransactionManager::commit_with_tables` 在当前调用方 future 内直接等待 `wal.append_and_wait_checked`：`CommitTxn` 在 `flush_gate` 临界区入队并登记 waiter 后等待通知；取消（drop/abort future）只放弃等待，waiter 消失、`session_guard` 释放，后台仍会刷出 `CommitTxn` 并持久化，但 `commit_mark_versions`/活跃移除/`tx_versions` 清理永不执行。T4 落地后 `Transaction`/`ImplicitTxGuard` Drop 登记 abandoned，下一个回收触发点 `reclaim_implicit_tx` 见 active 仍含 tx → `abort_by_id` 写 `AbortTxn` 并还原版本；恢复以 `committed_tx_ids` 优先，运行期与重开结论相反（ISS102 静态路径，需确定性复现）。持久确认后、可见性标记前取消同样丢终局。提交点前取消（网关/表解析、未入队）无 `CommitTxn`，回收中止与重开一致未提交。
  - 无统一提交终局状态：`TxRegistry` 仅 `indeterminate`/`committed_pending` 集合；`abort_by_id`/`reclaim` 只跳过这两类，没有 Committing/Committed 阶段保护，取消后回收可命中提交中事务。组提交 `GroupDecision(commit)` 持久后分离任务逐成员提交；外层 `Database::commit` 取消在等待收敛时发生，分离任务继续但无状态/终局收尾，回收可能竞争中止已决议事务。CTAS（`pipeline.rs:1641`）与 alter_table（`alter_table.rs:425,571`）绕过统一提交路径直调 `commit_with_tables`；manager-only `commit` 包装只服务单测。
  - 既有 `tests/statement_cancellation_test.rs` 只覆盖执行期放弃，`tests/commit_failure_test.rs` 覆盖 WAL 失败分类，`tests/group_commit_protocol_test.rs::s5_cancel_after_decision_detached_completes` 仅以协调者原语验证重开，不构成 ISS102 的单文件/auto-commit 提交取消复现。
- Required behavior:
  - **提交点**：单文件提交在取得所需可等待资源后，以原子步在 `WALBuffer` 内完成 `CommitTxn` 入队 + waiter 登记（或在等价内部原语中保持同一原子性）；入队前任意 await 点（含 `session_gate`/`flush_gate` 等待、表元数据解析、终局准备）取消/失败：无 `CommitTxn` 记录，事务仍归调用方或 Drop 回收中止，运行期与重开均未提交，无残留活跃/版本/（T6 后）写闸门。
  - **入队后终局**：`CommitTxn` 入队后事务进入不可撤销提交终局路径，终局工作在不随调用方 future 丢弃而取消的独立任务/状态机中继续执行，调用方取消只放弃等待；终局按 T1 既有结果分类收尾——等待确认 `Ok` → 标记版本提交、移除活跃集/contexts/poisoned、清 `tx_versions`（并保持既有 auto-checkpoint/返回结果语义），运行期可见且重开可见；确定未持久失败 → 不标 committed，执行 T1 既有本地中止清理并返回确定错误；`WriteOutcomeUnknown` → `CommitOutcomeUnknown`，标记 Indeterminate，不清版本/不写 `AbortTxn`/不截断 WAL；确认持久但本地最终化失败 → `CommittedLocalFinalizationFailed`/CommittedLocalPending fail-stop，不 abort、阻止 checkpoint 截断 WAL。取消发生在入队后等待持久段、持久确认后、可见性标记前，均不得产生 `AbortTxn` 或由回收中止/清理已提交或提交中事务；运行期终局与崩溃重开恢复结论一致。
  - **状态机与回收**：`TransactionManager` 私有阶段/终态表（Active/Committing/Committed/CommittedLocalPending/Indeterminate/Aborted 等，内部命名自定）与 abandoned/Drop 登记配合：回收/中止/回滚检查并跳过 Committing、Committed、CommittedLocalPending、Indeterminate 及已终结事务；终止性 `cleanup` 成功后再 disarm/清理登记，失败保留可重试但不把提交终局事务误回滚；已取消但未入队的句柄由 T4 机制回收；已接管终局的 `Transaction` Drop 不登记中止。`TransactionManager::commit` 生产调用者（`Database::commit_dispatch` 单文件、CTAS `pipeline.rs`、ALTER TABLE RENAME/DROP COLUMN `alter_table.rs`、组提交成员路径）统一走同一取消安全终局路径；manager-only `commit` 兼容封装可保留供单测但不被生产路径绕过。
  - **组提交终局**：`GroupDecision(commit)` 持久即提交终局；决议后调用方取消/超时/成员本地失败不得对已提交成员写 `AbortTxn`/执行回收中止；分离终局任务继续成员本地提交或按既有分类保留 `CommittedLocalPending`/pending group 登记与 fail-stop；决议前取消/失败保持既有 `PreparePhaseGuard`/unwind abort 全员与无 `GroupDecision` 语义，运行期与重开均未提交；决议写盘未知不 unwind、不中止成员（T2 语义保持）。
  - **失败与恢复一致**：`CommitOutcomeUnknown` 与 `CommittedLocalFinalizationFailed` 的既有错误消息前缀/`sqlstate: None`/checkpoint 阻断语义保持；`Database::commit`/`TransactionSession::commit` 返回类型与 `CommitOutcome` 语义不变；`WALBuffer::shutdown` 等 T2 合同不变；不改变 WAL 记录/帧格式与恢复优先规则（`committed_tx_ids` 权威、回填提交标记保留）。
  - **测试支撑**：新增路径限定 `src/transaction/commit_window.rs`（一次消费、未布防零行为、`AtomicBool reached` + `Notify release`、无 run-id/指纹/revision），提供 `BEFORE_DURABLE`（`CommitTxn` 入队前）与 `AFTER_DURABLE`（`CommitTxn` 确认持久后、可见性标记前）暂停点，挂在统一提交路径；必要时复用已有 WAL `quiesce_for_checkpoint`/`do_flush` 公开/内部确定性缝覆盖「入队后等待持久段」取消，不使用 `sleep`/调度轮询次数作为判据。
- Preserve: T1/T2 已接受合同——`Database::commit` 返回 `Result<CommitOutcome, StorageError>`、`TransactionSession::commit` 返回 `Result<CommitOutcome, SqlError>`、`CommitOutcome::{Committed,CommittedLocalPending}`、`StorageError::{CommitOutcomeUnknown, CommittedLocalFinalizationFailed, PendingTransactionGroups, CloseFailed}` 文案/语义/`sqlstate`；WAL `WriteOutcomeUnknown` 分类、粘性失败、checked 等待、`shutdown` Result；checkpoint/close 未决组与未解提交状态拒绝语义；既有 `abort_by_id` 对 `indeterminate`/`committed_pending` 的拒绝；`TransactionManager::begin` 签名与 `Database::begin` 失败面；既有 `Transaction::id()`/`Snapshot::new`；事务隔离/快照/毒化 `40001`；组提交协议记录、pending group 注册/注销、`CommittedLocalPending` 结果；WAL 记录/页/文件格式与恢复分类优先规则；写闸门释放时机由 T6 处理但锁序/错误面不变；M13/M19/M22。
- Forbidden: 修改 WAL 帧/记录/checkpoint 位点格式或恢复分类优先规则（不通过让 `AbortTxn` 覆盖 `CommitTxn` 修问题）；扩展 `session_gate` 覆盖到 `commit_mark_versions`/活跃移除/中止序列化（ISS113 留 Iteration 003 T7/T8）；改变 `CommitOutcome`/WAL 错误分类/关闭合同的既有语义；改变隔离/快照/毒化/写闸门分派/`backup_to`；保留直调 `commit_with_tables` 绕过终局保护的生产路径；把未复现写成已确认；修改 BufferPool、Iteration 001/003/004/005 产物、项目级 docs/M/I/R/SNAPSHOT/Issue/README/`formal/`/Lean worktree/主仓库工作区；新增依赖/身份证明机制/判定层/专用脚本/`evidence/`；在 async 路径持 `std::sync::Mutex` 跨 `.await`；用 `sleep`/固定轮次/固定种子作取消判据；弱化既有断言。
- Test:
  - 先行测试（新增 `tests/commit_cancellation_test.rs`，每用例独立 `TempDir`/数据库实例；需要访问 lib 私有缝的等待段用例可同时在 `src/wal/buffer.rs` 或 `src/database.rs` 内联，保持确定性）：
    - `explicit_commit_cancel_before_durable_does_not_commit`：arm `BEFORE_DURABLE`，spawn `db.commit(tx)`（显式事务带写），到达 gate 后 drop/abort 外层 future；运行期查询不可见、WAL 无该 tx 的 `CommitTxn`（及无 `AbortTxn` 由后续回收触发后才可有，或按设计回收后可断言无提交）、活跃集空、后续写与重开均不可见（重开用 `wal.shutdown`+drop 或丢句柄，不 `close`）。
    - `explicit_commit_cancel_after_durable_completes_and_survives_reopen`：arm `AFTER_DURABLE`，spawn `db.commit(tx)`，到达 gate 后 cancel 外层 future；断言最终提交完成（运行期可见）、`CommitTxn` 已持久、无 `AbortTxn`、活跃集/versions 清空，崩溃式丢句柄重开仍可见；该断言必须要求「已提交可见」而非仅「两态相同」。
    - `auto_commit_dml_cancel_after_durable_completes_and_survives_reopen`：auto-commit DML 语句（或 `execute_stage_in_tx` 的提交边界）在 `AFTER_DURABLE` 取消 → 运行期与重开均提交可见、无 `AbortTxn`、无残活跃/版本（T6 后无残闸）。
    - `commit_cancel_after_enqueue_before_durable_completes_after_flush`：用确定性 WAL 暂停缝（如 lib 内 `quiesce_for_checkpoint` 暂停刷盘 + 观察入队的内部状态/门，不用 sleep）在 `CommitTxn` 入队后、刷盘确认前取消外层 future；恢复刷盘（`resume_after_checkpoint`/`do_flush`）后终局完成并标 committed，运行期与重开一致、无 `AbortTxn`、活跃集空；验证「提交点在入队而非持久确认」。
    - `group_commit_cancel_after_decision_completes_without_abort`：多库/组事务 `Database::commit` 在决议持久后（`arm_group_decision_window` 或 commitment 门）取消外层 future → 成员最终本地提交/收敛，运行期与重开均可见，WAL 无对应 `AbortTxn`，无残留活跃；`group_commit_cancel_before_decision_unwinds_without_decision` 对应决议前取消（`arm_group_prepare_window`）→ `GroupDecision` 不存在、全员中止、重开不生效（可复用/扩展现有 group 用例，但需覆盖 `Database::commit` 路径）。
    - 失败分类保持：`CommitOutcomeUnknown`/`CommittedLocalFinalizationFailed` 既有测试继续通过（T1 分类不回归）；取消后回收不写 `AbortTxn`、不清理已提交版本、不截断 WAL。
  - RED 命令与预期（T4 已实现、T5 未修复时）：`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test commit_cancellation_test -- --test-threads=1 < /dev/null` 在 `AFTER_DURABLE`/入队后取消与组决议后取消用例上必须真实 RED（旧实现回来回收写 `AbortTxn`/清理版本，或运行期不可见而重开可见/无终局；断言要求已提交可见或原子终局处失败），失败点必须是行为断言，不是夹具编译错/未命中门；`BEFORE_DURABLE` 与「提交点前不提交」如基线通过则记录为护栏并说明。RED 输出（失败用例名/断言原文/退出码）写入 Act Response；若核心取消形态不 RED，按停止条件停回报 Plan，不虚构修复。
  - GREEN 命令与通过条件：上述定向目标退出 0 / 0 failed；`commit_failure_test`、`explicit_tx_test`、`statement_cancellation_test`、`group_commit_protocol_test`、`group_statement_matrix_test`、`group_tx_session_test`、`caller_operation_tx_test`、`ctas_test`、`alter_table_test` 等相关目标通过；`cargo check --all-targets` 退出 0 无新增告警；最终受影响回归 B00/B01/B02 按 Verification 全通过。
  - 失败含义：提交点后取消仍写 `AbortTxn`/被回收中止/运行期与重开结论相反；入队前取消产生 `CommitTxn`；提交终局丢失活跃移除/版本清理/失败分类；组决议后成员被中止或决议前未 unwind；直调生产路径绕过终局保护；WAL/恢复/既有错误合同回归；新增编译告警。
- Additional verification: 每个取消/终局测试用崩溃式重开（`wal.shutdown()`/丢句柄，不 `close`）核对运行期与恢复一致；组路径核对 pending group 登记/注销与 `CommittedLocalPending` 语义不变；既有 `commit_failure_test` 中 WAL fail-stop/unknown/local pending 用例复跑确认 T1 合同未变。

### T6: 写闸门终局交接与零泄漏（ISS88）

- Requirement/Scenario: R2（S11 写闸门终局交接与失败路径、S4/S12 相关一致性）、R8（兼容/受影响回归/无格式与依赖变更）；design D6/D5 终局与回收结果、MS69 D3 既有正常释放顺序；ISS88。
- Depends on: T4（句柄/回收清理与私有状态）、T5（提交点与终局状态机/失败分类）。
- Targets:
  - `src/database.rs`（`write_gate` 持有与释放：`commit_dispatch`/`commit_with_participants`/`rollback`/`reclaim_implicit_tx`/`begin`/`maybe_auto_checkpoint`；`in_tx_write_guards` 注册/释放；`release_tx_write_gate`/`release_tx_write_guards_for`；回收触发顺序先回收再取闸门；`backup_to` 锁序保持）
  - `src/transaction/group.rs`（`abort_member` 与组提交成员终局后释放自身写闸门；主库/参与者 roster 释放绑定终局与收敛结果；不改变组协议/pending group 语义）
  - `src/pipeline.rs`（auto-commit 语句级 `_write_gate` / `_target_write_gate` 的持有与终局交接：DML/CALL/DDL/CTAS/alter_table 等隐式事务路径在语句 future 取消/失败时不提前释放闸门；显式事务首写/附加目标注册与 T4/T5 回收协调）
  - `src/executor/alter_table.rs`（RENAME/DROP COLUMN 隐式事务在 T5 统一终局路径上的闸门交接/释放，若有语句级闸门关联）
  - `tests/single_writer_guard_test.rs`（新增终局/失败/超时/取消闸门用例）、`tests/commit_failure_test.rs`/`tests/commit_cancellation_test.rs`（阶段提交/失败/取消后的闸门零泄漏断言）、`tests/explicit_tx_test.rs`、`src/database.rs` 内联（abort/reclaim 失败保留闸门重试）按需补充
- Current behavior:
  - 正常成功路径（MS69 D3）已在提交/回滚后释放：单文件 `commit_dispatch` Ok 后释放主库闸门；组 `commit_with_participants` Ok 后 `release_group_write_gates(&roster)`；`rollback` 在 abort 后释放主库+参与者；`reclaim_implicit_tx` 在 abort 后释放；`abort_member` 在 abort 后释放。
  - 缺口：单文件 `commit_dispatch` 取消在 commit 内部时不走释放（残闸）；组 `wait_group_members_resolved` 超时（`CommittedLocalPending` 列有未收敛成员）仍对全员 `release_group_write_gates`；`commit_with_participants` 确定失败时 `abort_member` 忽略 abort 错误仍释放；`abort_member` 无条件释放；`rollback` 无论主库/参与者 abort 结果如何都 `release_tx_write_guards_for`；`reclaim_implicit_tx` 在 `abort_by_id` 失败后仍无条件 `release_tx_write_gate`；auto-commit 语句级 `_write_gate`/`_target_write_gate`（及调用方的局部语句 guard）在语句 future 取消时立即 drop，此时 `CommitTxn` 可能已在途或事务仍活跃/清理失败；显式事务 `in_tx_write_guards` 在提交取消/失败且 cleanup 未完成时可能残留或（错误路径）提前释放；`commit_with_participants` 的 `DecisionOutcomeUnknown` 保留闸门（fail-stop）是对的，需保持。
  - 事务账目与锁序：写闸门 guard 存在 `in_tx_write_guards`（主库/各参与库独立注册表，键 tx id）；释放必须在清理/终局之后、且不得取 `session_gate` 或阻塞；锁序全局唯一 `write_gate → session_gate`（`backup_to` 先写后会话；显式/auto-commit 写闸门先于 commit/abort 会话闸门；回收触发点置于写闸门获取前）。
  - 现有测试 `tests/single_writer_guard_test.rs`（组提交/组回滚释放参与者闸门、rollback 释放、abandoned CALL 自愈、CALL/路由 DML 闸门互斥与零残闸）、`database.rs::reclaim_releases_write_gate_of_abandoned_in_tx_leaf_tx`、`tests/commit_failure_test.rs` 组失败/未知用例、`tests/default_concurrency_test.rs`、`tests/group_statement_matrix_test.rs`、`tests/group_tx_session_test.rs` 锁定零残留与互斥；新增行为不能弱化这些断言。
- Required behavior:
  - **释放绑定终局**：显式事务/组事务/auto-commit 隐式事务持有的主库与参与库写闸门在所有路径上仅在事务终局完成后释放：提交成功（版本已标 committed、活跃集移除、`tx_versions` 清理完成；组提交为主库 pending 注销/成员收敛或按既有终局结果确定，未收敛成员保留其自身闸门）或中止清理成功（`abort_by_id`/本地清理成功完成 active /版本清理）后释放；确定失败但清理未完成、abort/回滚/回收失败保留闸门供重试，未知提交结果/已持久本地最终化失败保留闸门（fail-stop）且不释放；释放幂等、不阻塞、不取锁。
  - **禁止提前释放**：组等待超时（`CommittedLocalPending`）时未收敛成员闸门不得释放（已收敛成员按终局释放）；成员本地提交失败/未完成保留该成员闸门；组提交确定失败先 abort 成功者释放、abort 失败者保留；主库/参与库 abort 失败保留各自闸门；回收失败保留闸门并保留可重试登记；提交终局失败且清理失败保留闸门；任意调用方 future 取消/abort 只放弃等待，不得导致写闸门在事务仍活跃/提交中/清理未完成时释放。
  - **取消/失败/回收路径**：T5 终局任务接管终局时，相应写闸门 guard（或持有权）随之交接，终局完成后再释放；T4 回收清理显式/隐式/参与库句柄时按清理结果释放/保留闸门；auto-commit 语句级 `_write_gate`/`_target_write_gate` 在隐式事务已开启后其生命周期与隐式事务终局绑定（语句 future 被取消不立即释放；提交成功/确定失败清理成功/回收中止成功后释放；进事务前失败直接释放；所有路径零残闸），覆盖 DML/CALL/CTAS/ALTER TABLE 等所有开启隐式事务的 auto-commit 写路径与附加目标闸门；`backup_to` 停写窗口与 `checkpoint`/`begin` 等非事务取锁路径保持既有语义。
  - **零泄漏与恢复**：所有成功/失败/超时/取消/回收失败重试后最终无残留 `in_tx_write_guards` 条目；零预算（`lock_wait = Some(Duration::ZERO)`）下终局后下一写者必须能立即取得闸门；活跃事务仍持闸门期间，等待写者的 `DatabaseLocked` 错误面/预算/退出码路径不变；锁序 `write_gate → session_gate` 不发生反向获取或死锁；`write_gate` 不跨 `std::sync::Mutex` 锁持有等待（M13）。
  - **组与 fail-stop 保持**：`DecisionOutcomeUnknown` 保持不释放、不 unwind、成员 indeterminate；未决组存在时 checkpoint/close `PendingTransactionGroups` 合同与 `backup_to` 拒绝保持；`GroupCoordinator` 协议记录/成员提交/注销顺序除释放时机外不变；pending group 登记不提前注销（成员本地提交成功后才注销，失败/未收敛保留，保持 T2 语义；T8 才扩展会话闸门覆盖）。
- Preserve: 锁序 `write_gate → session_gate`；`write_gate` 独占/共享分派（RR/RC 6 DML/CALL 独占、9 DDL 共享、Serializable 全独占；`backup_to` 独占停写窗口）；`acquire_write_gate`/`acquire_write_gate_shared` 的 `lock_wait_budget`、`DatabaseLocked(...)` 文案与 `sqlstate: None`、CLI 退出码矩阵；写闸门注册表 per-Database 克隆共享与 ATTACH 独立实例；T4 句柄/回收行为与 T5 提交终局/错误分类；`backup_to` 窗口语义、checkpoint/close 合同、组协议/pending group/恢复结论；`in_tx_write_guards` guard 释放不阻塞不取锁；既有 `single_writer_guard_test` 全部断言；WAL/页/文件/格式/隔离/毒化语义；M13/M19/M22。
- Forbidden: 改变写闸门类别/分派、锁序、预算等待语义或 `DatabaseLocked` 错误面；在事务仍活跃/提交中/清理未完成/未解状态释放闸门或留下残闸；让 `backup_to` 停写窗口失效或引入反向取锁；改变组协议/pending group 注册注销时序（除终局后释放自身闸门）；扩展 `session_gate` 覆盖（ISS113）；修改 T4/T5 已定接口错误语义或把提交取消降级为仅释放闸门；修改 BufferPool、Iteration 001/003/004/005 产物、项目级 docs/M/I/R/SNAPSHOT/Issue/README/`formal/`/Lean worktree/主仓库工作区；新增依赖/身份证明机制/判定层/专用脚本/`evidence/`；在 async 路径持 `std::sync::Mutex` 跨 `.await`；用 `sleep`/固定重试次数掩盖闸门泄漏；弱化既有测试断言。
- Test:
  - 先行测试（`tests/single_writer_guard_test.rs`、`tests/commit_cancellation_test.rs`、`tests/commit_failure_test.rs`、`src/database.rs` 内联，独立 `TempDir`/数据库实例，零预算或 `lock_wait` 夹具用于即时判定，墙钟仅作防死锁超时错误消息而非行为判据）：
    - `group_commit_timeout_keeps_unresolved_member_gate_until_terminal`：组提交存在未收敛/失败成员（复用 T2 组失败/等待超时夹具或注入）时，返回 `CommittedLocalPending`/group 失败后未收敛成员仍活跃且其写闸门保持（对未收敛库零预算新写得到 `DatabaseLocked` 或按锁定语义等待），已收敛成员释放；未收敛成员最终完成/清理后释放且无残闸。
    - `group_commit_member_failure_keeps_failed_member_gate`：成员本地提交失败/中止失败路径保留该成员闸门，重试/回收清理成功后释放，无残留。
    - `rollback_abort_failure_keeps_write_gate_until_retry_succeeds`：对主库/参与库注入 abort 失败（既有 I/O 失败注入或受控夹具）后 `rollback` Err，活跃事务仍持闸门（零预算下一写失败/受阻）；后继回收/重试成功后闸门释放、零预算下一写成功。
    - `reclaim_abort_failure_keeps_write_gate_until_retry_succeeds`：放弃隐式/显式事务回收 abort 失败后闸门保持并有登记；下一次触发点重试成功才释放。
    - `commit_failure_cleanup_failure_keeps_write_gate_until_retry_succeeds`：提交确定失败且本地 abort cleanup 失败（T1 `ExecutionError` 分支）保留闸门并可重试；清理成功后释放；`CommitOutcomeUnknown`/`CommittedLocalFinalizationFailed` 保持闸门（fail-stop）且不残闸恢复。
    - `cancelled_auto_commit_dml_keeps_write_gate_until_terminal_completion`：auto-commit DML（及路由附加目标/CALL 形态至少其一）在提交 future 取消（`AFTER_DURABLE`/入队后取消，T5 终局仍运行）期间，另一写者零预算不能进入半提交窗口（得到 `DatabaseLocked` 或等待语义，视预算）；终局完成后闸门释放、下一写者成功、无残闸。
    - `cancelled_explicit_commit_keeps_gate_until_terminal_and_leaves_no_residual_gate`：显式事务提交取消后终局完成前闸门仍持，终局完成后释放（零预算新写成功；内部单测可断言 `tx_write_gate_held == false`）；全过程无残闸。
  - RED 命令与预期（T4/T5 已实现、T6 未修复时）：上述目标定向运行 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test single_writer_guard_test -- --test-threads=1 < /dev/null`（及 `commit_cancellation_test`/`commit_failure_test` 内新用例）在新行为断言上真实 RED（例如组超时/成员失败后当前无条件释放闸门、abort 失败后当前释放闸门、取消 auto-commit 当前局部 guard 立即 drop 让新写者进入），失败来自行为断言而非夹具编译/未命中门；若某形态基线即通过则记录为护栏不删弱断言。
  - GREEN 命令与通过条件：上述定向目标各自退出 0 / 0 failed；`tests/single_writer_guard_test.rs` 既有全部用例、`tests/commit_failure_test.rs`、`tests/commit_cancellation_test.rs`、`tests/group_commit_protocol_test.rs`、`tests/group_statement_matrix_test.rs`、`tests/group_tx_session_test.rs`、`tests/caller_operation_tx_test.rs`、`tests/default_concurrency_test.rs`、`tests/explicit_tx_test.rs`、`tests/statement_cancellation_test.rs` 通过；`cargo check --all-targets` 退出 0 无新增告警；最终受影响回归 B00/B01/B02 按 Verification 全通过。
  - 失败含义：事务仍活跃/提交中/清理失败时闸门被提前释放；终局后或重试成功后残闸导致零预算 `DatabaseLocked`；组超时/成员失败/提交失败/取消释放时机错误；auto-commit 取消窗口放行其他写者；锁序或错误面回归；测试弱化或新增告警。
- Additional verification: 若修改 `pipeline.rs` auto-commit 闸门生命周期，复跑 `tests/single_writer_guard_test.rs` 全目标与 `tests/default_concurrency_test.rs`、`tests/cross_db_dml_test.rs` 中的闸门互斥/零残闸断言；对 `backup_to` 停写窗口回归由 `tests/backup_test.rs`（若改动触及写闸门取锁路径）确认。

**Invariants**

- 句柄/状态机：`Transaction` 仅由当前库活动事务持有；owner 校验不跨库/不伪造/不持久化；Drop 登记同步无 await；已提交/未知/已接管/终态事务不被 Drop/回收误中止或写 `AbortTxn`；`Transaction::new` 不公开，`TransactionState` 移除，`Snapshot::new` 保持公开；活跃集、`tx_versions`、`in_tx_participants`、写闸门在成功/失败/取消/回收后一致无残留或按设计保留重试。
- 提交点与恢复：`CommitTxn` 原子入队即提交点；入队前取消不提交；入队后取消继续终局（成功持久标 committed，或 T1 既有确定失败/未知/本地最终化失败分类）；运行期与崩溃重开结论一致、不产生提交后 `AbortTxn`；不改变 WAL 帧/记录格式、checkpoint 位点格式、恢复优先规则（`committed_tx_ids` 权威、回填提交标记）；不扩大 `session_gate` 覆盖（ISS113 留 Iteration 003）。
- 写闸门：锁序唯一 `write_gate → session_gate`；释放绑定终局/清理成功，失败与未解状态保留供重试/fail-stop；取消只放弃等待不提前释放；`acquire_write_gate*` 预算/`DatabaseLocked` 错误面、写形状分派、`backup_to` 窗口不变；终局后零残闸；无死锁。
- 兼容：RR/RC/Serializable 隔离/快照/毒化 `40001`、组提交协议与 `CommittedLocalPending`、checkpoint/关闭 `PendingTransactionGroups`/`CloseFailed`、WAL fail-stop、既有公开 API（除 D5 批准的句柄构造/死状态清理）与错误文案保持；无格式/协议/数据迁移；无身份证明机制/判定层/专用脚本/`evidence/`/新依赖；M13/M19/M22/M24。
- 测试纪律：所有 cargo 调用 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2` 且 `--test-threads=1 < /dev/null`，每目标/批一次独立调用、批间串行；新用例独立 `TempDir`/实例、确定性门/oneshot/abort-drop，无 sleep/固定轮次/固定种子判据；不运行无过滤全量、不取仓库级全量锁；`tests/*.rs` N=206（新增 `commit_cancellation_test.rs`）或按实际重算并记录覆盖对账。

**Acceptance**

- A1（R4；S4/S13；ISS92）：事务句柄不可伪造、跨库/失效句柄被拒绝且零副作用；Drop/失败/取消均有明确回收路径，活跃集、`tx_versions`、参与库与（终局后）写闸门清空；显式多文件 Drop 回收参与者；`Transaction::new` 不再公开、`TransactionState` 删除、`Snapshot::new` 保持；合法事务/隔离/毒化行为不回归；RED→GREEN 成立。
- A2（R4；S2/S3/S12；ISS102）：提交点前取消不提交；提交点后（含等待持久段与持久确认后）取消由不可取消终局任务完成/分类，运行期与崩溃重开一致、无 `AbortTxn`/无错误中止；组决议后取消不被回收中止、决议前取消全员 unwind 无决议；T1 失败分类/未知/本地最终化失败与 `CommittedLocalPending` 保持；ISS102 确定性 RED 先于修复且断言要求提交点后已提交可见。
- A3（R2；S11；ISS88）：写闸门在成功/失败/超时/取消/回滚/回收失败各路径持至终局，不提前释放、不泄漏；组超时/成员失败/提交失败/取消与 auto-commit 语句级闸门均绑定终局；未知/本地最终化失败 fail-stop 保留闸门；零预算后续写可获闸门；锁序与 `DatabaseLocked` 错误面不变；RED→GREEN 成立。
- A4（R8）：受影响回归按 Verification 的 B00/B01/B02 全部退出 0 / 0 failed；`cargo check --all-targets` 退出 0 无新增告警；无格式/恢复/隔离语义/公开 API 越界（除 D5 明确批准项）、无新依赖/身份证明/判定层/脚本/`evidence/`；M13/M19/M22/M24；`tests/*.rs` N=206 或按规则重算并记录覆盖对账。

**Verification**

- 任务内判定：按 T4/T5/T6 Test 的定向命令执行（均 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2` 且 `-- --test-threads=1 < /dev/null`，每个目标一次独立调用，批间串行）；断言只看真实可观察状态——活跃事务集、`tx_versions`、写闸门持有/零预算新写结果、WAL 记录（`CommitTxn`/`AbortTxn`/`GroupDecision`）、查询行、崩溃式重开行、错误文本/`sqlstate`、gate `reached` 布尔；不用 sleep/额外判定脚本/专用审计工具。
- 受影响回归集（本 Iteration 收尾，默认档，不取仓库级全量锁；M19 每批 8–12 目标、每批一次独立 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test … -- --test-threads=1 < /dev/null` 调用、批间严格串行；按执行时实际 `ls tests/*.rs` 核对覆盖，当前 N=205，新增 `commit_cancellation_test.rs` 后 N=206）：
  - B00（1 目标）：`cargo test --lib --bins -- --test-threads=1 < /dev/null`；
  - B01（12 目标）：`commit_cancellation_test`（新）、`commit_failure_test`、`explicit_tx_test`、`statement_cancellation_test`、`default_isolation_test`、`default_concurrency_test`、`serializable_isolation_test`、`single_writer_guard_test`、`group_commit_protocol_test`、`group_statement_matrix_test`、`group_tx_session_test`、`caller_operation_tx_test`；
  - B02（8 目标）：`cross_db_dml_test`、`ctas_test`、`alter_table_test`、`tx_statement_test`、`session_lifecycle_test`、`recovery_unfinished_transaction_test`、`recovery_committed_tombstone_test`、`wal_buffer_test`；
  - 每批退出码 0 且摘要行 failed 0 才通过；若 T4–T6 修改影响其它目标或新增/调整测试文件，按 M19 规则重算批次并记录覆盖对账（不重复/不遗漏）；不运行无过滤全量、不取仓库级全量锁（最终全量档留 Iteration 004 / T10 在最终树冻结后执行）。
- Persisted Evidence：省略（none；命令、实际结果、修改文件与符号写入 Act Response；取消 RED/GREEN 输出可简短引用失败断言，本 Cycle 不创建 `evidence/`）。

**Gate 2 Readiness**

PASS（无 BLOCKED，无 SKIPPED）。审批来源：派发 goal 注入声明本次 goal 指令构成用户批准检查点的批准；本 Cycle 为 Iteration 001 accepted 后按既有 Iteration Map 展开的当前可执行 Iteration 002（T4/T5/T6 已在 tasks/design 实现顺序规划；未扩大 goal 范围）；范围与 proposal R2/R4/R8、design D5/D6/D3/D9 一致；领域判断（句柄归属模型、提交点/终局状态机、写闸门释放绑定）已由 design D5/D6（初始规划 M24 backend/testing 专家结论与被替代方案）记录，本轮展开核对当前源码未发现需要新专家决策的领域分叉，不触发新的 M24 咨询；未触及跨模块公共面/不可逆/数据迁移/已批准 Acceptance（仅沿用 D5 已批准的句柄 API 变化）。Step 7 自检：无 TBD/TODO；无未批准需求裁剪；tasks/design/当前 Cycle 一致；Current-State Evidence 来自 HEAD `40500a1` 源码实读；T4/T5/T6 Task Definition 含 Targets/Current/Required/Preserve/Forbidden/Test；调用者、影响面与测试入口已定位；未修改无关范围；Iteration Plan 覆盖 T4–T6 且平衡审计已记录；本 Plan Context 自包含，Act 无需回读前序 Cycle/全局 M；无调整类两案待选；非实质未知项留在 Risks and Notes；验证直接观察目标行为且无身份证明机制/判定层；Lean 义务 None。

**Requirements Traceability Matrix**

| Requirement | Task | Test |
|---|---|---|
| R4（ISS92 事务句柄不可伪造/Drop/回收/死状态清理） | T4 | `tests/explicit_tx_test.rs`（跨库/失效句柄拒绝、Drop 回收）、`tests/cross_db_dml_test.rs`/`src/database.rs` 内联（多文件参与者回收/零预算闸门）、`#[cfg(test)]` 内部句柄/状态测试；B00/B01/B02 受影响回归 |
| R4（ISS102 提交点/取消/失败终局与恢复一致） | T5（依赖 T4） | 新增 `tests/commit_cancellation_test.rs` 确定性 `BEFORE_DURABLE`/`AFTER_DURABLE`/入队后等待段/组决议前后取消与崩溃式重开用例；`tests/commit_failure_test.rs`/`tests/group_commit_protocol_test.rs`/`tests/explicit_tx_test.rs` 既有分类与组合同保持；B00/B01/B02 |
| R2（ISS88 写闸门终局交接与零泄漏） | T6（依赖 T4/T5） | `tests/single_writer_guard_test.rs` 组超时/成员失败/rollback/reclaim/commit 失败保留与重试、取消后闸门持有与零残闸；`tests/commit_cancellation_test.rs`/`tests/commit_failure_test.rs`/`src/database.rs` 内联；B00/B01/B02 |
| R8（兼容/受影响回归/无格式与依赖变更） | T4, T5, T6（Iteration 004 T10 承接最终全量） | `cargo check --all-targets`；B00 `--lib --bins` 与 B01 12 目标、B02 8 目标回归各 0 failed；`tests/*.rs` N=206 或按规则重算；无格式/恢复/隔离语义/公开 API 越界、无新依赖/身份证明机制/判定层/脚本/`evidence/`；最终 M19 全量留 T10 |

**Risks and Notes**

- T4 owner/回收接线涉及大量 `TransactionManager::new()` 单测与三种账户（显式/隐式/参与库）：实现需同时满足独立 manager 可用、`Database` Clone 共享、ATTACH 独立 owner；Drop 只做同步登记（无 I/O/无 spawn/不跨 await），实际回收在既有/new 触发点；回收触发点必须在取得写闸门之前，否则被放弃事务自己持有的闸门会挡住回收（零预算下永久 `DatabaseLocked`）。
- 毒化/快照兼容：RR/Serializable 毒化事务 COMMIT 走 `rollback` 后返回 40001，T4 入口校验必须在 owner/active 合法前提下放行该路径；`Snapshot::new` 保持公开；`Transaction::new` 移除会改变 `tests/explicit_tx_test.rs` 的已消费句柄测试形态——按 D5 更新为跨库/失效拒绝测试并保留合法事务断言，内部单测覆盖伪造校验，不把公开 API 变化伪装成不变。
- T5 取消语义与 T8 边界：本轮不得扩大 `session_gate` 覆盖到 `commit_mark_versions`/活跃移除/中止序列化（ISS113 留给 Iteration 003 T7 确定性复现与 T8 修复）；提交终局任务可持现有范围的锁/所有权但不得提前关闭 ISS113 窗口；如实现发现不扩大覆盖就无法满足提交点取消，按停止条件回报 Plan 而不是自行改 Iteration 003 范围。
- T5 入队原子性与测试：`CommitTxn` 入队点要明确在 `flush_gate` 临界区内的「记录入队 + waiter 登记完成之后」，取消测试不得依赖 sleep 或调度轮次；`quiesce_for_checkpoint`/内部缝须在 lib 测试可用且不能阻塞其他测试（每用例独立数据库）；`commit_window` 仅测试支撑、未布防零行为、无身份字段（M24/身份证明约束）；若实现需要修改 WALBuffer 内部 API，保持 `append_and_wait_checked` 既有语义与所有现有调用者通过，不改 WAL 帧/记录格式。
- 组提交与 `CommittedLocalPending`：决议前取消/失败维持 PreparePhaseGuard unwind 与无决议；决议后取消/超时/成员失败不得写 `AbortTxn` 或回收中止已提交成员，pending group 登记保留/注销语义按 T2 保持；T6 仅绑定闸门释放，不改变组协议或 checkpoint 跳过合同；`DecisionOutcomeUnknown` 保留闸门与 indeterminate 的 fail-stop 不能误释放。
- 写闸门范围：auto-commit 语句级闸门（DML/CALL/DDL/CTAS/alter_table）若在隐式事务开启后取消，必须随隐式事务终局保留/释放；实现时明确哪些路径在 begin 前失败直接释放、哪些转入终局/注册表；释放不得取锁/阻塞；保持 `write_gate → session_gate` 单向锁序与 `backup_to` 窗口；`lock_wait_budget`/`DatabaseLocked` 错误面逐字保持。
- 非实质未知项（可由 Act 按实现选择，不触发 Plan）：具体内部状态/字段/helper 命名、终局任务句柄存放结构、`TransactionManager` 与 `Database` 间 owner/abandoned 注册表注入形态、`commit_window` 模块内部命名、`TransactionError` 新变体精确文案（只需明确拒绝且无 SQLSTATE）、测试支撑辅助函数形态；这些不改变外部语义、Requirement、Acceptance 或错误分类。
- 范围外与停止条件：实施中发现的新实质缺陷按 M20/M23 报告给调度器/Plan（goal 下由 experience-recorder 登记，plan 追加 Iteration，不自行扩权）；环境/工具链问题、需要改格式/恢复协议/隔离语义/跨模块公共面或新的接口错误语义、根因无法确认、同一验证点连续失败 3 次/同一问题连续修复 3 次未解决时停止并回报 Plan。
- 既有结果沿用：Iteration 000/005/001 的验证结论覆盖未变可沿用（来源各 Act Response 与 accepted Plan Review）；本 Iteration 只跑自身定向与 B00/B01/B02，不重跑无过滤全量、不取仓库级全量锁。测试文件计数与批目标见 Verification；若 T4–T6 新增/改动测试文件，按 M19 重算批数与覆盖对账并记录。

## Act Response

- Status: reported

### 实际改动

完成 T4（ISS92 事务句柄不可伪造、Drop/RAII 回收与死状态清理）、T5（ISS102 提交点、取消与失败终局状态机）与 T6（ISS88 写闸门终局交接与零泄漏）：

- `src/transaction/error.rs`：新增 `TransactionError::InvalidHandle` / `ForeignTransaction` / `NotActive`（明确拒绝且无 SQLSTATE）；既有 `NotFound` / `AlreadyCommitted` / `AlreadyAborted` 保留供内部/竞态防御。
- `src/transaction/mod.rs`：移除 `TransactionState` 重导出；导出 `pub mod commit_window`；保留 `Transaction` / `TransactionManager` / `Snapshot` 等既有公开项。
- `src/transaction/manager.rs`
  - 句柄与死状态：删除公开 `TransactionState` 枚举与 `Transaction.state/state()`；`Transaction` 持有 `Arc<TxOwner>` 与 `armed`，`pub(crate) fn new` 取代公开构造；`Drop` 在 armed 时同步登记 owner abandoned 集合并 `notify_one`（无 I/O、无 spawn、不跨 await）。`TxOwner` 为每次打开唯一持有（`Database` 克隆共享同一 `TransactionManager` owner，ATTACH 各自独立）。`validate_handle` 校验 owner 与活动阶段（`InvalidHandle` / `ForeignTransaction` / `NotActive`）；`Snapshot::new` 与 `Transaction::id/snapshot` 保持公开。
  - 私有阶段表：`TxPhase`（`Active` / `Committing` / `CommittedLocalPending` / `Indeterminate`）移入独立 `std::sync::Mutex<HashMap<u64, TxPhase>>` 短临界区，供提交点同步切换、回收跳过与句柄拒绝；`TransactionManager` 内部字段改 Arc 共享并提供 `pub(crate) fn shared()` 供终局任务持有同一账目。`begin`/`abort_by_id`/`abort_local_cleanup`/`commit_by_id`/`finish_committed_cleanup` 统一维护阶段与活跃集；`abort_by_id` 在 WAL/账目副作用前按阶段拒绝 Committing/Indeterminate/CommittedLocalPending/未知 id，不再对伪造/失效 id 写 `AbortTxn`。
  - 提交终局：新增 `commit_terminal_owned`（生产统一入口）、`finish_commit_terminal`、`finish_committed_cleanup`；`commit_with_tables` 保留 manager-only 兼容与测试支撑。提交点与 `WALBuffer::enqueue_commit_checked` 原子入队对齐：入队前取消无 `CommitTxn`、句柄 Drop 登记 abandoned；入队后同步 `mark_committing` + `disarm` + `tokio::spawn` 独立终局任务，调用方 future 丢弃只放弃等待；终局按 T1 分类收尾（Ok → 标 committed/清账目；确定失败 → 本地中止清理，失败恢复 Active 并登记 abandoned；未知 → Indeterminate；已持久本地最终化失败 → CommittedLocalPending）。`handle_commit_wal_failure` 保持错误分类/文案；`finish_commit_terminal` 新增终局完成后的 `release_terminal_if_cleared` 回调（仅阶段清除时释放写闸门）。
  - 回收辅助：`has_live_phase`、`take_abandoned`/`requeue_abandoned`/`register_abandoned`、`abandoned_notify`；`mark_committing` / `mark_group_committed_terminal` / `restore_active_after_commit_failure`。manager 单测 `test_transaction_begin` 改用 `active_transactions`/阶段断言，移除 `TransactionState` 引用。
- `src/transaction/commit_window.rs`（新增）：沿用 `group_window.rs` 形态的路径限定一次性暂停点；`CommitWindowGate`（`reached()`/`release()`）、`arm_commit_before_durable`/`arm_commit_after_durable` 与 `pub(crate) pause_*`，按 WAL 路径键、未布防零行为、无身份/指纹/run-id 字段。
- `src/wal/buffer.rs`：`commit_waiters` 改为 `std::sync::Mutex` 短临界区；拆分 `enqueue_commit_checked`（`flush_gate` 临界区内完成记录入队 + waiter 登记，入队后无 await 点，返回 `PreparedCommit`）与 `PreparedCommit::wait`（独立等待、诊断 Queue 记录与 shutdown 路径刷盘）；`append_and_wait_checked` 委托同一原子原语保持既有调用者语义；`session_gate` 改 `Arc<Mutex<()>>` 并新增 `session_gate_owned()` 供终局任务持有 owned guard（覆盖范围不变，仍只包住追加/持久等待）；新增 `wal_path()` 与 `#[cfg(test)] pending_commit_waiters_for_test()`。
- `src/wal/writer.rs`：新增 `pub(crate) fn wal_path()`。
- `src/transaction/group.rs`：`commit_group` 在 `GroupDecision(commit)` 持久后、解除取消守卫前对 roster 全员 `mark_group_committed_terminal`（不得被回收/中止）；`commit_member` 改用 `enqueue_commit_checked`/`PreparedCommit::wait`，提交点后 `mark_committing`，持久后走既有标记/移除/注销，未知/失败保留 pending group（不再可能被回收写 `AbortTxn`），终局成功后 `release_terminal_write_gates`；`abort_member` 仅在阶段清除（cleanup 完成）后释放成员闸门；`PreparePhaseGuard` 决议前取消/失败 unwind 语义保持。
- `src/database.rs`
  - 句柄入口校验：`execute_in_tx` / `execute_in_tx_with_params` / `open_rows_in_tx` / `open_rows_in_tx_with_params` / `commit` / `rollback` / `PreparedStatement::execute_in_tx` 入口先 `validate_handle`；失败返回 `StorageError::Transaction(...)`（SQL 面映射为无 SQLSTATE 的 `SqlError`）且不触达 WAL/账目/闸门；ATTACH 参与库 owner 独立。
  - 回收：`reclaim_abandoned_implicit_transactions` 合并隐式登记与显式 Drop abandoned（去重排序）；失败放回 abandoned 重试；`reclaim_in_tx_participants` 回收主句柄登记的多文件参与事务（失败成员保留参与登记与闸门供重试）；`reclaim_implicit_tx` 仅对 Active 阶段执行，跳过 Indeterminate/CommittedLocalPending/Committing/终态，并按阶段清除决定是否释放写闸门；`begin`/`commit`/`rollback`/`checkpoint`/`close`/`maybe_auto_checkpoint` 均含回收触发点（写语句入口触发在取得写闸门之前）。
  - 写闸门终局交接：新增 `AutoCommitGateEntry`（`gates: Vec<AutoCommitWriteGate>` + `statement_alive` + `terminal_done`）与 `StatementGateLease`；`register_auto_commit_write_gates` 按隐式事务 id 持有语句级闸门（主库/附加目标可多枚，取消 future 只结束语句作用域，不提前释放）；`release_terminal_write_gates` 在显式事务阶段清除时立即释放、在 auto-commit 终局清除且语句作用域结束后释放（`terminal_done && !statement_alive`），guard 全部在锁外 drop；`tx_write_gate_held` 同时查两张表。`commit_tx_terminal` 向 manager 传入释放回调；`commit_dispatch` 单文件取消旧提前释放/keep_gate 分支，统一由终局回调绑定释放；`commit_with_participants` 在进入组协议前 disarm 主句柄，`release_group_write_gates` 只释放阶段已清除成员（超时未收敛/失败/未知保留）；`rollback`、`reclaim_implicit_tx`、`reclaim_in_tx_participants` 均按阶段清除决定释放；移除不再使用的 `release_tx_write_gate`/`release_tx_write_guards_for`。`acquire_write_gate`/`acquire_write_gate_shared` 以 `abandoned_notify` select 等待，放弃句柄登记时即时触发回收重试再继续等待（保持预算与 `DatabaseLocked` 文案/无 SQLSTATE 不变）；`checkpoint_under_session_gate` 对无 checkpoint manager（内存/只读）也执行回收。`Database::begin`/`commit`/`rollback` 在入口校验/回收，`commit` 单文件分支调用 `commit_tx_terminal`。
- `src/pipeline.rs`：所有接 `Transaction` 的公开入口经 Database 校验；`execute_stage_routed_gated` 与 `execute_stage_in_tx_routed_gated` 的最顶部回收触发点位于写闸门获取之前；`execute_stage_routed_gated` 写闸门改可变并增加 `carried_gate` 合并 InsertSelect 递归持有（外层闸门移交内层 DML 隐式事务）；auto-commit DML（主库 + 附加目标）、CALL、CTAS、ALTER TABLE 在 `begin()` 后把语句级闸门登记到隐式事务 id 并保留 `StatementGateLease` 到语句臂/函数返回；DML/CALL/CTAS/alter 的 abort 成功分支按阶段清除释放闸门登记录；`open_or_reuse_participant` 对内部参与事务句柄立即 `disarm`（归参与注册表所有，不因 Drop 误登记 abandoned）。InsertSelect 递归签名内部同步。
- `src/executor/alter_table.rs`：`AlterTableExecutor` 持有 `statement_gate: Option<AutoCommitWriteGate>` 与 `with_statement_gate`；RENAME TABLE / DROP COLUMN 隐式事务 `begin()` 后登记闸门并保留 lease 至 `next` 结束（既有提交后目录应用/`ddl_commit_window` 窗口继续持锁），abort 成功分支释放闸门。
- 测试与夹具：`tests/explicit_tx_test.rs` 将已消费句柄双提交测试更新为 `foreign_and_cross_db_handle_rejected_without_side_effects`（跨库句柄在借用/消费入口均被拒且零副作用，保留合法事务/可用性验证），新增 `dropped_explicit_tx_is_reclaimed_at_next_trigger`（文件库含零预算写闸门释放 + 崩溃重开）、`dropped_in_memory_explicit_tx_is_reclaimed_at_next_trigger`（`:memory:` checkpoint/close 触发）、`dropped_explicit_multi_file_tx_reclaims_participants`（ATTACH 参与事务/版本/闸门/重开）；`tests/commit_cancellation_test.rs`（新增）含 T5 5 个取消用例与 T6 3 个闸门用例；`src/database.rs` 内联新增 T4 失效句柄零 WAL 副作用、T5 入队后/持久确认前取消、以及 T6 组失败成员闸门、rollback/reclaim/commit 清理失败保留与重试释放共 6 个用例；更新 manager `test_transaction_begin`。
- 本 Cycle 文件（Act Response）。未创建 `evidence/`（Persisted Evidence: none）；未改产品依赖/Cargo 配置/项目级产物（milestones、tasks、模块条目、M/I/R、SNAPSHOT、Issue、README、Runbook）、`formal/`、Lean worktree、主仓库工作区；未触碰 `tests` 之外其它既有测试文件（`tests/explicit_tx_test.rs` 仅更新测试契约并追加新用例；`tests/caller_operation_tx_test.rs` 未改）。

### 与计划的偏差

- 多文件显式 Drop 回收用例落在 `tests/explicit_tx_test.rs` 而非计划备选的 `tests/cross_db_dml_test.rs`（使用同一 lib 路由入口 `plan_stage_routed` + `execute_stage_in_tx_routed`，避免 CLI 二进制夹具；覆盖等价，`cross_db_dml_test` 仍由 B02 回归确认既有行为）。
- T4/T5/T6 需要终局任务持有共享账目，`TransactionManager` 内部字段改 `Arc` 并在 manager 内部提供 `pub(crate) shared()`；公开构造/方法签名保持；`TransactionState` 按 D5 移除，新增 `TransactionError` 三个拒绝变体属 D5 明确批准。
- T5 提交点/终局原子性：`WALBuffer` 新增内部 `enqueue_commit_checked`/`PreparedCommit`，`commit_waiters` 改 std Mutex，`session_gate` 改 `Arc<Mutex<()>>` + `session_gate_owned`；`append_and_wait_checked` 既有语义与所有调用者不变，WAL 帧/记录格式未变。
- T6 auto-commit 闸门：为同时满足“取消不提前释放/终局绑定”与既有 ALTER TABLE/CTAS 提交后目录应用窗口持锁（如 `serializable_auto_commit_ddl_stays_exclusive` 的 `ddl_commit_window` 断言），采用 `AutoCommitGateEntry` + `StatementGateLease`（终局完成 + 语句作用域结束双条件释放）；比单一终局即释放多保留语句正常尾段持锁，未改变既有锁语义。InsertSelect 外层闸门通过内部 `carried_gate` 移交内层 DML，避免递归期间丢失取消保护。
- `acquire_write_gate`/`acquire_write_gate_shared` 在等待暴露 `abandoned_notify`：等待中的写者在句柄被放弃登记时即时触发回收重试（解决既有 `abandoned_multifile_call_reclaims_all_files` 在 current_thread 下“回收发生在登记前、闸门被残持到超时”的竞态）；预算、错误文案与 `DatabaseLocked`/无 SQLSTATE 面保持。
- 测试支撑：`commit_window` 暂停点按 WAL 路径键（arm 传数据库路径统一 `.with_extension("wal")`），两组窗口挂点覆盖单文件统一终局路径与组 `commit_member`；`pending_commit_waiters_for_test` 仅 `#[cfg(test)]` helper，不作为判定层或身份机制。
- 未遇到新的领域判断分叉，未触发新的 M24 专家咨询；沿用 design D5/D6/D3 已记录的 backend/testing 结论，未修改 WAL/页/文件格式、恢复分类优先规则、隔离/快照/毒化语义、`session_gate` 覆盖范围或写闸门分派/错误面。

### 自检

- Gate 3 任务级 Review（T4/T5/T6 各自 GREEN 后执行）：需求符合 R4/S4/S13、R4/S2/S3/S12、R2/S11 与 R8；计划列出的目标文件、符号、调用者与错误路径逐项处理；Preserve/Forbidden 核对通过（`Snapshot::new`、公开 `id/snapshot`、`TransactionManager::new` 独立单测、ATTACH 独立 owner、隔离/毒化 40001、写闸门分派/`DatabaseLocked`、WAL 格式/恢复优先/未决组合同、`TransactionSession`/`CommitOutcome` 保留）；无 Critical/Important 遗留。
  - T4：跨库/失效句柄在 `commit`/`rollback`/`execute_in_tx`/`execute_in_tx_with_params`/`open_rows_in_tx`/`open_rows_in_tx_with_params`/`PreparedStatement::execute_in_tx` 均入口拒绝且零 WAL/账目/闸门副作用；Drop 登记短同步临界区无 I/O/spawn/await；回收覆盖显式/隐式/参与库，跳过非 Active 阶段；`TransactionState` 已删除且全仓无引用（`cargo check` 确认）。
  - T5：提交点前取消无 `CommitTxn`；入队后同步切阶段/disarm/spawn，终局不随调用方 future 取消；等待持久段与持久确认后取消均完成提交且无 `AbortTxn`，运行期与崩溃重开一致；组决议前取消 unwind 无 `GroupDecision`、决议后取消不被回收中止；T1 失败分类/`CommitOutcomeUnknown`/`CommittedLocalFinalizationFailed`/`CommittedLocalPending`/`CommittedLocalPending` 语义保持；`session_gate` 仍只覆盖原追加/等待段。
  - T6：写闸门在成功/失败/超时/取消/回滚/回收路径仅在阶段清除且（auto-commit）语句作用域结束后释放；组超时未收敛成员与失败成员闸门保留、已收敛成员释放；rollback/reclaim/commit-cleanup 失败保留闸门与可重试登记、清理成功释放；auto-commit DML 取消后终局完成前阻塞零预算新写、完成后放行且无残闸；锁序 `write_gate → session_gate` 未反转，`acquire_write_gate*` 错误面与 `backup_to` 语义保持。
- 代码：M13（std Mutex 均短同步临界区，无 `.await` 期间持有；`WALBuffer`/终局任务/闸门释放不在锁内阻塞或取锁；闭包内无 `.await`；`Transaction::drop`/`StatementGateLease::drop` 无 I/O/spawn）；M19（全部 cargo 调用 `--test-threads=1 < /dev/null`、逐目标独立调用、批间串行、无默认并行度、无无过滤全量、未取仓库级全量锁）；M22（无新增 `eprintln!`/`println!` 直写）；M24 无新分叉；无新依赖、身份证明机制（无 Hash/指纹/rev-id/run-id 等）、判定层、专用脚本、`evidence/`、全局文档或 Issue 修改；无新增编译告警。
- 范围核对：未改 WAL/页/文件格式、checkpoint 位点、恢复协议/分类优先规则、隔离/快照/毒化语义、BufferPool、`session_gate` 覆盖；未触碰 Iteration 000/001/005 已交付实现核心行为（仅按 T4 接口接入回收/状态与 T6 闸门释放）；未做 ISS113 复现/修复或 `close` 锁文档。
- 已知非阻塞 Minor（Iteration 001 遗留 3 项：写盘 task 取消后 panic 的理论在途残留、`finalize_evicted_page` 引用检查与 remove 窄竞态、候选写盘期间并发 `free_page` 边角返回差异）均未触及且与本 Cycle Required behavior 无冲突，未顺手扩范围修复。

### 验证

环境：Linux x86_64；全部 cargo 调用均 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2` 且 `-- --test-threads=1 < /dev/null`，每目标独立调用、批间严格串行；本 Cycle 未取仓库级全量锁（最终全量留 Iteration 004 / T10）。

- T4 RED（基线 `40500a1` 源码 + 新测试，仅 `src/` 暂存还原观察；`cargo test --test explicit_tx_test -- --test-threads=1 < /dev/null` 退出 **101**，`35 passed; 4 failed; 0 ignored`）：
  - `foreign_and_cross_db_handle_rejected_without_side_effects`：`called Result::unwrap_err() on an Ok value: AffectedRows(1)`（跨库句柄被当前实现接受并作用于 B）。
  - `dropped_explicit_tx_is_reclaimed_at_next_trigger`：`next auto-commit write after dropped explicit tx: expected AffectedRows, got Error { message: "database is locked: write gate held by another writer: .../drop.db", sqlstate: None }`（Drop 后残活跃/残闸）。
  - `dropped_in_memory_explicit_tx_is_reclaimed_at_next_trigger`：`assertion failed: !db.transaction_manager.active_transactions().await.contains(&tx_id)`。
  - `dropped_explicit_multi_file_tx_reclaims_participants`：`assertion failed: !main.transaction_manager.active_transactions().await.contains(&main_tx_id)`。
  - 内部 `invalid_or_stale_handle_rejected_without_wal_side_effects` 使用新 crate-private helper 构造失效句柄，不能单独在基线编译；其行为由跨库入口 RED 与修复后内部 GREEN 覆盖。
- T4 GREEN：`cargo test --test explicit_tx_test -- --test-threads=1 < /dev/null` 退出 **0**（`39 passed; 0 failed; 0 ignored`，含 4 个新增/更新行为用例）；`cargo test --lib invalid_or_stale_handle_rejected_without_wal_side_effects -- --test-threads=1` 通过；`cargo test --lib transaction::manager::tests -- --test-threads=1` 18/0/0 通过；`default_isolation_test` 14/0/0、`serializable_isolation_test` 19/0/0 复跑确认毒化 40001 与隔离语义不变。
- T5 RED（T4 已实现 + T5 测试支撑暂停点、终局尚未修复；`cargo test --test commit_cancellation_test -- --test-threads=1 < /dev/null` 退出 **101**，`1 passed; 4 failed; 0 ignored`；另 `cargo test --lib commit_cancel_after_enqueue_before_durable_completes_after_flush -- --test-threads=1` 退出 **101**）：
  - `explicit_commit_cancel_after_durable_completes_and_survives_reopen`：`assertion left == right failed: post-commit-point cancellation must complete the committed visibility`（`left: []` / `right: [[Int(1)]]`）。
  - `auto_commit_dml_cancel_after_durable_completes_and_survives_reopen`：`assertion left == right failed: auto-commit post-commit-point cancel must stay committed`（`left: []` / `right: [[Int(7)]]`）。
  - `group_commit_cancel_after_decision_completes_without_abort`：`assertion left == right failed: group primary row must be visible after post-decision cancel`（`left: []` / `right: [[Int(1)]]`）。
  - `commit_cancel_after_enqueue_before_durable_completes_after_flush`（lib）：`assertion left == right failed`（`left: []` / `right: [[Int(1)]]`，入队后刷盘前取消，旧实现丢终局）。
  - 护栏：`explicit_commit_cancel_before_durable_does_not_commit` 与 `group_commit_cancel_before_decision_unwinds_without_decision` 在基线通过（提交点前取消/决议前 unwind 既有行为正确；后者首次运行曾因测试夹具 `routed` Arc 未 drop 造成 `other.db` 打开锁定，已修正夹具后基线通过，非产品缺陷）。
- T5 GREEN：`commit_cancellation_test`（T5 5 用例）5/0/0 退出 0；`commit_cancel_after_enqueue_before_durable_completes_after_flush` lib 1/0/0；`commit_failure_test` 9/0/0、`group_commit_protocol_test` 10/0/0、`group_tx_session_test` 9/0/0、`explicit_tx_test` 39/0/0（随后由最终回归复跑覆盖）。
- T6 RED（T5 已实现、T6 闸门释放尚未修复；`cargo test --test commit_cancellation_test -- --test-threads=1` 退出 **101**，`5 passed; 3 failed`；lib 定向退出 **101**）：
  - `cancelled_auto_commit_dml_keeps_write_gate_until_terminal_completion`：`cancelled auto-commit DML must keep its statement write gate until terminal: expected DatabaseLocked, got AffectedRows(1)`（取消后局部 guard 立即释放）。
  - `cancelled_explicit_commit_keeps_gate_until_terminal_and_leaves_no_residual_gate`：`INSERT INTO u VALUES (10) must succeed: database is locked: write gate held by another writer: .../explicit_gate.db`（终局完成后残闸；期间阻塞断言通过）。
  - `group_commit_timeout_keeps_unresolved_member_gate_until_terminal`：`unresolved participant must keep its write gate after group timeout: expected DatabaseLocked, got AffectedRows(1)`（超时无条件释放未收敛成员闸门）。
  - lib `group_commit_member_failure_keeps_failed_member_gate`：`failed participant member must keep its write gate`。
  - lib `rollback_abort_failure_keeps_write_gate_until_retry_succeeds`：`failed rollback cleanup must keep the write gate`。
  - lib `reclaim_abort_failure_keeps_write_gate_until_retry_succeeds`：`failed reclaim must keep the write gate`。
  - 护栏：lib `commit_failure_cleanup_failure_keeps_write_gate_until_retry_succeeds` 在修复前通过（旧 `commit_dispatch` 已对 `ExecutionError` keep_gate，且旧 reclaim 无条件释放使重试路径通过；保留为回归护栏，断言未删弱）。
- T6 GREEN：`commit_cancellation_test` 8/0/0 退出 0；lib 定向 4 用例（`group_commit_member_failure_keeps_failed_member_gate`、`rollback_abort_failure_keeps_write_gate_until_retry_succeeds`、`reclaim_abort_failure_keeps_write_gate_until_retry_succeeds`、`commit_failure_cleanup_failure_keeps_write_gate_until_retry_succeeds`）全部通过。
- 修复中途回归与修正（保留记录）：首次 B01 发现 `default_concurrency_test::routed_auto_commit_writes_are_serial`（主/目标两枚闸门同 key 覆盖，改 `Vec` + lease）、`serializable_isolation_test::serializable_auto_commit_ddl_stays_exclusive`（终局回调过早释放 DDL 语句闸门，改双条件 lease 后恢复窗口持锁）与 `caller_operation_tx_test::abandoned_multifile_call_reclaims_all_files`（放弃登记与等待写闸门竞态，增加 `abandoned_notify` 唤醒回收重试）；修正后 B01/B02/B00/backup 全通过。
- `cargo check --all-targets` 退出 **0**；仅既有告警（`.cargo/config` 弃用提示、未修改 `tests/caller_operation_test.rs` 的 `Write`/`Child` 未用导入、未修改 `tests/wal_pair_integrity_test.rs::open_ok` dead_code）；`src/` 零告警，无新增告警。
- M19 受影响回归（最终代码；`ls tests/*.rs | wc -l` = **206**，新增 `tests/commit_cancellation_test.rs`；B01 12 目标与 B02 8 目标与 Cycle 清单逐一对应，无重复无遗漏；所有目标逐次独立调用、`--test-threads=1`）：
  - B00（1 目标，最终代码）：`cargo test --lib --bins -- --test-threads=1 < /dev/null` 退出 **0**：lib **654 passed; 0 failed; 1 ignored**（基线 648 + 新增 6 用例：T4 1 + T5 1 + T6 4），bins **0 passed; 0 failed; 0 ignored**。
  - B01（12 目标，最终代码，各目标独立调用退出 0）：`commit_cancellation_test` 8/0/0、`commit_failure_test` 9/0/0、`explicit_tx_test` 39/0/0、`statement_cancellation_test` 9/0/0、`default_isolation_test` 14/0/0、`default_concurrency_test` 6/0/0、`serializable_isolation_test` 19/0/0、`single_writer_guard_test` 18/0/0、`group_commit_protocol_test` 10/0/0、`group_statement_matrix_test` 7/0/0、`group_tx_session_test` 9/0/0、`caller_operation_tx_test` 7/0/0；合计 **155 passed; 0 failed; 0 ignored**。
  - B02（8 目标，最终代码，各目标独立调用退出 0）：`cross_db_dml_test` 19/0/0、`ctas_test` 17/0/0、`alter_table_test` 21/0/0、`tx_statement_test` 21/0/0、`session_lifecycle_test` 7/0/0、`recovery_unfinished_transaction_test` 8/0/0、`recovery_committed_tombstone_test` 25/0/0、`wal_buffer_test` 5/0/0；合计 **123 passed; 0 failed; 0 ignored**。
  - 追加（T6 触及写闸门取锁路径，按 Additional verification）：`backup_test` 7/0/0 退出 **0**。
  - 覆盖对账：N=206 目标文件；B00 + B01(12) + B02(8) 全部退出 0 且 0 failed；新增测试文件计入 B01 首位目标；无无过滤全量调用、无默认并行度、未取仓库级全量锁。
- Persisted Evidence：None required（未创建 `evidence/` 目录；命令、RED/GREEN 断言原文、修改文件与符号写入本 Act Response）。

### Experience Candidates

None（未发现新的可复用 Runbook 流程；未发现当前 change 范围外的实质缺陷候选）。

### 未解决问题

无阻塞项、无未决用户决定；未命中停止条件。既有 Iteration 001 三项非阻塞 Minor 未被触发/未扩范围；T5/T6 验证全部通过，等待 Plan Review。ISS92/ISS102/ISS88 的 Issue 条目由 Recorder 按用户指令在合入后关闭，本轮未改 Issue 条目。

### 修复记录（当前 Cycle 修复：F1 / F2 / F3；基线 HEAD `1958133`）

上方以 `85bb14e` 为基线的 Act Response 记录保留为历史；当前有效状态以本修复记录为准。记录形式依据：`plan` 的 Plan Review 判「当前 Cycle 修复」，`Review Result = pending`、`Next Cycle = None`、`Next Iteration = None`，且 `Follow-up Decision` 明确要求在本 Cycle 修复；按 `plan` 的 `iteration-planning.md`「当前 Cycle 修复」协议（第 3–4 步）在当前 Cycle 追加修复记录并保持 `Status: reported`，不新建 rework/replan Cycle。

#### F1：`commit_window` 仅测试构建可达（生产无公开停顿面）

- 改动：
  - `src/transaction/mod.rs`：`pub mod commit_window;` → `#[cfg(test)] pub(crate) mod commit_window;`。
  - `src/transaction/commit_window.rs`：`CommitWindowGate`、`reached`/`release`、`arm_commit_before_durable`/`arm_commit_after_durable` 收窄为 `pub(crate)`；模块仅 `#[cfg(test)]` 编译；依赖该 seam 的 7 个取消/闸门用例迁入本文件 `#[cfg(test)] mod tests`（测试体与断言原样保留，仅 `rtsql::` 导入改为 `crate::`；继续经同一 `BEFORE_DURABLE`/`AFTER_DURABLE` 门驱动）。
  - `src/transaction/manager.rs`（`commit_with_tables` 2 处、`commit_terminal_owned` 2 处）与 `src/transaction/group.rs`（`commit_member` 2 处）：`pause_before_durable`/`pause_after_durable` 调用点全部以 `#[cfg(test)]` 条件编译包裹，条件编译外路径行为不变。
  - `src/wal/buffer.rs`、`src/wal/writer.rs`：`wal_path()` 改为 `#[cfg(test)] pub(crate)`（仅测试构建的暂停点路径键）。
  - `tests/commit_cancellation_test.rs`：缩减为只保留不依赖 `commit_window` 的 `group_commit_cancel_before_decision_unwinds_without_decision`（依赖既有 `group_window` 暂停点）；文件保留 ⇒ `ls tests/*.rs | wc -l` 仍为 206。
- RED（基线 `1958133` 生产构建）：`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo build --lib` 退出 0；`nm -C --defined-only target/debug/librtsql.rlib | grep -E "arm_commit_(before|after)_durable"` 输出 `0000000000000000 T rtsql::transaction::commit_window::arm_commit_after_durable` 与 `0000000000000000 T rtsql::transaction::commit_window::arm_commit_before_durable`。
- GREEN（修复后生产构建）：同一 `cargo build --lib` 退出 0；`nm -C --defined-only target/debug/librtsql.rlib | grep -E "rtsql::transaction::commit_window|arm_commit_(before|after)_durable|pause_(before|after)_durable"` 无匹配（退出 1）；`grep -n -B1 "pause_before_durable\|pause_after_durable" src/transaction/manager.rs src/transaction/group.rs` 显示 6 处调用前均为 `#[cfg(test)]`，生产提交路径无残留 pause 调用。
- 内联迁移 GREEN：`cargo test --lib transaction::commit_window::tests -- --test-threads=1 < /dev/null` 退出 0，`7 passed; 0 failed; 0 ignored`（单独计数）；缩减后 `cargo test --test commit_cancellation_test -- --test-threads=1 < /dev/null` 退出 0，`1 passed; 0 failed; 0 ignored`。断言强度核对：7 个迁入用例逐字保留原用例体、夹具与断言（无删断言/弱化），仅模块路径由 `rtsql::` 改为 `crate::`。
- 敏感性核对：临时还原 `mod.rs` 编译门/可见性与 `commit_window.rs` `pub` 可见性 → `cargo build --lib` 后 `nm -C --defined-only … | grep -E "arm_commit_(before|after)_durable"` 两符号重新出现（判定失败）→ 恢复 → `git diff` 与还原前基线逐字节一致（`diff -q` 退出 0）。

#### F2：abort 失败成员进入可重试回收

- 改动：`src/transaction/group.rs::abort_member`：`abort_by_id` 后若 `has_live_phase` 仍为真（阶段未清除，即 abort 清理失败），保留写闸门并把 tx id 经 `member.db.transaction_manager.register_abandoned(member.tx_id)` 登记到成员自身库的可重试回收路径；下一触发点（写语句入口、`begin`/`commit`/`rollback`/`checkpoint`/`close`、`reclaim_abandoned_implicit_transactions`）经既有 `reclaim_implicit_tx` 重试 abort 清理，成功后由 `release_terminal_write_gates` 释放闸门；仍失败由 `requeue_abandoned` 重新入册。`Database::rollback` 参与者、`commit_with_participants` Err 分支与 `unwind_members` 均经 `abort_member`，一处覆盖；`HashSet` 登记幂等，无双重释放。
- 回归用例（`src/database.rs` 内联）：`database::tests::rollback_participant_abort_failure_keeps_retryable_reclaim_until_success`：主库 + ATTACH 参与库零预算；显式多文件事务经路由写参与库，向参与库版本账目注入不可读 RowId → `main.rollback(tx)` 返回 Ok、参与事务仍 active 且 `tx_write_gate_held(part_id)==true`（失败保留可重试状态）→ 丢弃坏版本账目后 `other.begin()` 触发重试回收 → 断言参与事务不再 active、闸门不再持有、其余事务与零预算写成功（非 `DatabaseLocked`）、被中止行不生效、崩溃式 `wal.shutdown` 重开后两库行一致；无 sleep/超时判据。
- RED（修复前）：`cargo test --lib rollback_participant_abort_failure_keeps_retryable_reclaim_until_success -- --test-threads=1 < /dev/null` 退出 101：`panicked at src/database.rs:4083:9: retry success must clear the failed participant transaction`；GREEN（修复后）退出 0，`1 passed; 0 failed; 0 ignored`。敏感性核对：临时移除 `else { register_abandoned }` → 同断言失败（`src/database.rs:4136:9`，退出 101）→ 恢复后 `git diff` 与基线一致。

#### F3：路由 auto-commit 取消后主库闸门可从主库触发点回收

- 改动：
  - `src/database.rs`：`Database` 新增 `reclaim_peers: Arc<Mutex<Vec<Weak<Database>>>>`（弱引用，不延长附加库句柄生命周期）与 `register_reclaim_peer(&Arc<Database>)`（按实例去重）；`reclaim_abandoned_implicit_transactions` 拆为自身回收 `reclaim_own_abandoned` + 关联库驱动 `reclaim_peer_abandoned`（只调关联库自身回收，避免循环；关联库失败由自身 `requeue_abandoned` 保留；清理死弱引用；不代理关联库错误面）；`StatementGateLease` 增 `peer_notify: Option<Arc<Notify>>`，语句在终局完成前取消（`terminal_done=false`）时 `notify_one()` 主库 `abandoned_notify` 唤醒等待写者；`register_auto_commit_write_gates` 增 `peer_notify` 参数。
  - `src/pipeline.rs`：`execute_stage_routed_gated` DML 臂计算 `cross_db = !std::ptr::eq(target_db, database)` 与 `cross_db_main_gate = cross_db && write_gate.is_some()`；跨库主库闸门寄存目标库终局表时 `database.register_reclaim_peer(&entry.db)` 并把主库 `abandoned_notify` 传给目标库租约；其余调用点（`Call`、CTAS、`alter_table` 两处）传 `None`。
- 回归用例（`src/database.rs` 内联）：`database::tests::routed_auto_commit_cancel_before_durable_reclaims_main_write_gate`：主库 + ATTACH 目标库零预算；路由 `INSERT INTO o.u` 在 `BEFORE_DURABLE`（`arm_commit_before_durable`）到达后取消语句 future（`gate.reached()` 轮询 + 5s 仅作夹具防死锁错误；无 sleep 判据）→ 断言主库 active 空、目标库保留被放弃事务 → `main.reclaim_abandoned_implicit_transactions()` 驱动目标库回收 → 断言两库 active 清空 → 两库零预算连续写成功且非 `DatabaseLocked`（无残闸）→ 被取消行不生效、崩溃式重开两库行一致。
- RED（修复前）：`cargo test --lib routed_auto_commit_cancel_before_durable_reclaims_main_write_gate -- --test-threads=1 < /dev/null` 退出 101：`panicked at src/database.rs:4219:9: main reclaim must reach the attached target and clear its transaction`；GREEN（修复后）退出 0，`1 passed; 0 failed; 0 ignored`。敏感性核对：临时移除 `cross_db_main_gate` 的 `register_reclaim_peer` 调用 → 同断言失败（`src/database.rs:4272:9`，退出 101）→ 恢复后 `git diff` 与基线一致。

#### Minor 与设计选择记录

- `src/transaction/manager.rs::abort` 冗余分支（`85bb14e` 本次改动引入）：合并为 `if outcome.is_err() && self.is_active_transaction(tx_id).await { self.register_abandoned(tx_id); } tx.disarm(); outcome`，行为等价。
- 陈旧注释（仅注释）：`src/wal/buffer.rs` 的 `session_gate` 两处注释更正为 checkpoint/backup/提交等待均经此持有；`buffer.rs`/`writer.rs` 的 `wal_path` 注释更正为仅测试构建提交暂停点读取（同步 `#[cfg(test)]`）。
- F2 采用「失败成员登记自身 owner abandoned」而非「重登记回主库 `in_tx_participants`」：参与者是自身库的活动事务，登记自身库与既有 `reclaim_implicit_tx`/`register_abandoned` 机制对齐，且 `Database::rollback` 清册后主库不再持有参与者引用。F3 采用「主库弱引用关联库 + 主库回收拆分自身/关联库 + 取消唤醒」而非跨库闸门重复登记：保持目标库为终局表唯一 owner（锁序与释放单点不变），弱引用不改变附加库句柄生命周期。两者均为既有 Review 修复要求内的实现路径选择，未改变终局/闸门语义形态，未触发新的 M24 专家咨询。

#### 修复验证

- `cargo check --all-targets`（`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`）退出 0；仅既有告警（`.cargo/config` 弃用提示、未修改 `tests/caller_operation_test.rs` 的 `Write`/`Child` 未用导入、未修改 `tests/wal_pair_integrity_test.rs::open_ok` dead_code）；`src/` 零告警、无新增告警。
- B00（`cargo test --lib --bins -- --test-threads=1 < /dev/null`）退出 0：lib **663 passed; 0 failed; 1 ignored**（原 654 + 7 个迁移内联取消用例 + 2 个 F2/F3 新回归用例；`transaction::commit_window::tests` 单独计数 7/0/0），bins 0/0/0。
- B01（12 目标，逐目标独立调用退出 0，`--test-threads=1 < /dev/null`）：`commit_cancellation_test` 1/0/0（缩减后）、`commit_failure_test` 9/0/0、`explicit_tx_test` 39/0/0、`statement_cancellation_test` 9/0/0、`default_isolation_test` 14/0/0、`default_concurrency_test` 6/0/0、`serializable_isolation_test` 19/0/0、`single_writer_guard_test` 18/0/0、`group_commit_protocol_test` 10/0/0、`group_statement_matrix_test` 7/0/0、`group_tx_session_test` 9/0/0、`caller_operation_tx_test` 7/0/0；合计 **148 passed; 0 failed; 0 ignored**（原 155 扣除迁往 lib 的 7 个）。
- B02（8 目标，逐目标独立调用退出 0，`--test-threads=1 < /dev/null`）：`cross_db_dml_test` 19/0/0、`ctas_test` 17/0/0、`alter_table_test` 21/0/0、`tx_statement_test` 21/0/0、`session_lifecycle_test` 7/0/0、`recovery_unfinished_transaction_test` 8/0/0、`recovery_committed_tombstone_test` 25/0/0、`wal_buffer_test` 5/0/0；合计 **123 passed; 0 failed; 0 ignored**。
- 追加（T6 Additional verification，写闸门取锁/回收路径）：`backup_test` 7/0/0 退出 0。
- 测试基数与 T10 重算：`ls tests/*.rs | wc -l` 实测 **206**（`tests/commit_cancellation_test.rs` 保留 1 个 group 用例，未删除文件；7 个 commit 窗取消用例迁入 `--lib` 内联）⇒ `B=ceil(206/12)=18` 个文件批（前 10 批各 11 个、后 8 批各 12 个）+ 1 批 `--lib --bins` = **19 批**（与 tasks.md 记录一致）；已把内联迁移与单独计数说明同步进 `tasks.md` 的 Iteration 004 / T10 行。未取仓库级全量锁，未运行无过滤全量。
- Persisted Evidence：None required（未创建 `evidence/`）。未修改 Issue 条目、项目级 docs/M/I/R/SNAPSHOT/README、`formal/`、Lean worktree、主仓库工作区；未改 Cargo 配置/依赖。
- Experience Candidates：None。未解决问题：无阻塞、无未决用户决定；未命中停止条件；未发现当前 change 范围外的新实质缺陷。

## Plan Review

- Review Result: pending

**Findings**

阻塞项（当前 Cycle 修复；修复目标有限且受既有 Task Definition/Invariants/Acceptance 约束，无需新执行上下文）：

1. **阻塞（Plan 错误 + 公开面越界，A4）——`commit_window` 暴露生产可达的按路径停顿原语。**
   `src/transaction/mod.rs:6` 以 `pub mod commit_window;` 导出（`src/lib.rs:17 pub mod transaction;`），`src/transaction/commit_window.rs:78,89` 的 `arm_commit_before_durable` / `arm_commit_after_durable` 为 `pub fn`，而 `pause_before_durable` / `pause_after_durable` 无条件编入生产提交路径（`src/transaction/manager.rs:347,356,435,475`、`src/transaction/group.rs:213,233`）。依赖 crate 在生产构建中可按路径布防，把下一次提交无限期停在窗口内直到调用 `CommitWindowGate::release()`——这是公开可达的生产停顿面，超出 design D5 批准的公开 API 变化（D5 只批句柄构造/死状态/错误变体），违反 Acceptance A4「公开 API 越界（除 D5 明确批准项）」与 Invariants。
   偏差原因：Plan 错误——T5 Task Definition 的「导出方式与 `group_window` 同型」沿用了既有公开测试支撑形态，与 A4/Invariants 冲突，以 Acceptance 为准。
   已核对不是身份证明机制/判定层/审计器：无 Hash/指纹/revision/run-id/采集链与脚本；路径键一次消费；未布防时 `pause` 立即返回（零行为）。
   修复要求：使布防接口在正常构建中不可由外部 crate 到达（如 `#[cfg(test)]` 模块 + `pub(crate)`/私有 `arm_*`，把需要窗口的测试迁入 `#[cfg(test)]` 内联测试；或其它不新增 Cargo feature/依赖且生产不可达的等价做法），同步调整 `tests/commit_cancellation_test.rs`，按 M19 规则重算 `tests/*.rs` 数量与批次并记录覆盖对账。

2. **阻塞（Act 实现缺口，A3/T6）——`abort_member` 失败保留闸门但无重试登记，参与库/组错误路径永久残闸。**
   `src/transaction/group.rs::abort_member`（:160-188）在 `abort_by_id` 失败且阶段仍 live 时保留闸门，但未登记任何重试；`Database::rollback`（`src/database.rs:1739-1774`）在 `take_in_tx_participants` 后逐参与者调用 `abort_member`，不重登记失败参与者，且主库 abort 成功时 `rollback` 返回 `Ok`；`commit_with_participants` Err 分支（`:1455-1470`，主库 `tx.disarm()` 后无 `register_abandoned`）与 `unwind_members` 同型。
   独立复现（临时 inline 探针，运行后已 `git restore`，工作区干净）：显式多文件事务向参与库版本账目注入不可读 `RowId` 后 `main.rollback(tx)` 返回 Ok；`other` 侧参与事务仍 active、`other.tx_write_gate_held(part_id)==true`；随后 `other.execute_sql("INSERT INTO u ...")` 零预算返回 `database is locked: write gate held by another writer: .../other.db`；`main.reclaim_abandoned_implicit_transactions()` 与 `other.begin()/rollback()` 均不回收，`gate_held` 持续为 true（永久残闸）。
   违反 T6 Required「确定失败但清理未完成、abort/回滚/回收失败保留闸门供重试」与 A3「回滚/回收失败各路径…不泄漏；零预算后续写可获闸门」。
   修复要求：所有 abort 失败（`rollback` 参与者、组提交错误 unwind、`abort_member` 调用点）在保留闸门的同时登记可重试回收（如失败成员登记到自身 owner abandoned，或失败参与者重登记回主库 `in_tx_participants`）；补确定性用例覆盖参与库 abort 清理失败 → 闸门保留 → 重试成功释放且零预算后续写成功。

3. **阻塞（Act 实现缺口，A3/T6 附加目标闸门）——附加目标 auto-commit DML 取消后主库写闸门困在目标库，主库后续写永久 `DatabaseLocked`。**
   `src/pipeline.rs::execute_stage_routed_gated` DML 臂（`:1035-1055`）把主库叶子 `write_gate` 与 `target_write_gate` 一并登记到 `target_db.register_auto_commit_write_gates(tx_id, ...)`（事务与回收登记归 target_db）；提交点前取消时 `StatementGateLease::drop` 因 `terminal_done=false` 保留条目，而 tx abandoned 与 `ImplicitTxGuard` 只登记在 target_db。主库 `reclaim_abandoned_implicit_transactions` 看不到该目标事务，主库 `acquire_write_gate` 的 `abandoned_notify` 也只监听主库 manager ⇒ 主库写闸门被主库无法回收的表项持有，直到某个 target_db 操作触发其 reclaim。
   独立复现（临时 inline 探针，运行后已还原）：routed `INSERT INTO o.u` 在 `BEFORE_DURABLE` 取消后 `other.active=[1]`；`main.execute_sql("INSERT INTO t ...")`（零预算）返回 `database is locked: write gate held by another writer: .../main.db`；`main.reclaim_abandoned_implicit_transactions()` 后再次写仍失败；仅 `other.begin()` 触发回收后主库写才成功。
   违反 T6 Required「`_write_gate`/`_target_write_gate` … 生命周期与隐式事务终局绑定…覆盖 DML/CALL/CTAS/ALTER TABLE 等所有开启隐式事务的 auto-commit 写路径与附加目标闸门…所有路径零残闸」与 A3「零预算后续写可获闸门」。
   修复要求：附加目标 auto-commit 取消/回收后主库与目标库闸门均须可被常规触发点回收并释放（不能依赖仅目标库触发）；补确定性 routed（ATTACH 目标）auto-commit 提交点前取消用例，断言主库回收/下一写成功后零预算写成功且两库无残闸；保持单库/组用例行为。

非阻塞 Minor：

- 注释陈旧：`src/wal/buffer.rs:72-74,137` 仍描述 `session_gate`「非测试构建没有读取点/提交路径尚未持有」，实际 checkpoint/backup/commit 均读取；`src/wal/writer.rs:80` `wal_path` 注释「非测试路径无直接读点」，实际生产 `pause_*` 经 `wal_path()` 取值。建议顺手更正（不单独阻塞）。
- `src/transaction/manager.rs::abort` 错误分支两个 arm 均 `tx.disarm()`，可合并为条件登记（局部风格，不阻塞）。

**Acceptance Gaps**

- A3：Findings 2（rollback/组错误路径参与者 abort 失败保留闸门无重试登记，永久残闸）与 Findings 3（routed auto-commit 取消失败把主库写闸门困在目标库、主库回收无法释放）未满足「回滚/回收失败保留闸门供重试」「所有路径零残闸」「零预算后续写可获闸门」。
- A4：Findings 1（新增公开可达的 `transaction::commit_window` 布防 API 与生产停顿面）不满足「无公开 API 越界（除 D5 明确批准项）」。
- A1/A2：无缺口——句柄 owner/活动校验、Drop 回收、阶段表、提交点原子入队与不可取消终局任务、组决议前后取消语义、确定性 RED/GREEN 与崩溃重开一致均经代码与运行核对成立。

**Evidence**

- 范围与 D5 一致性：`git diff --name-status b59e465..HEAD` 为 13 文件（11 个 `src` + 2 个 `tests` + 本 Cycle 文件；无 WAL/页/文件格式、恢复分类、隔离/快照/毒化、`Cargo.toml`/依赖、`formal/`、项目级产物、Issue、`evidence/` 改动）。`TransactionState`/`Transaction::state()` 已从 `src/transaction/mod.rs` 与 `manager.rs` 删除且全仓无残留引用；`Transaction::new` 改为 `pub(crate)`；`TransactionError::{InvalidHandle, ForeignTransaction, NotActive}` 仅用于 `validate_handle`/`abort_by_id`/`abort_local_cleanup` 拒绝路径，`StorageError::sqlstate()` 仅对 `SerializationFailure` 返回 `Some`（`src/storage/error.rs:260-265`），故新变体 `sqlstate: None`；既有 `NotFound`/`AlreadyCommitted`/`AlreadyAborted` 文案与语义未变；`Snapshot::new`、`Transaction::id()/snapshot()` 保持公开。与 design D5 逐项一致，无需用户拍板（与 MS72 方向一致）；唯一越界是 Findings 1 的 `commit_window` 公开面。
- M13 逐处判定：`session_gate` 为 `Arc<tokio::sync::Mutex<()>>`（`src/wal/buffer.rs:19,76,109`），`session_gate_owned()`（`:143`）返回 owned guard，在 `commit_terminal_owned` 的终局任务中**确实跨 `.await` 持有**（`src/transaction/manager.rs:428` 取得、`:471` 跨 `prepared.wait(&wal_for_task).await`），调用方 future 亦跨 `pause_before_durable`/`enqueue_commit_checked` 持有；因其为 tokio Mutex 而非 `std::sync::Mutex`，不属 M13 违反面。覆盖范围未扩大：`drop(session_guard)` 在 `:472`、`pause_after_durable`/`finish_commit_terminal`（`commit_mark_versions`/活跃移除）之前，ISS113 窗口保留给 Iteration 003；checkpoint/backup 等待 session_gate 的阻塞形态与旧实现一致。
  `commit_waiters` 改 `std::sync::Mutex`（`buffer.rs:65,255-266,468-478`）：仅短同步临界区，入队持 tokio `flush_gate` 时锁 `commit_waiters`，`flush_locked` 单独锁且先取后放，均在 `.await` 前释放，无反向锁序。`TxPhase` 表 `std::sync::Mutex<HashMap<...>>`（`manager.rs:123,157,168,173,178,206,528,598,609,629,717,755,885`）：全部为同步表达式/短块，无 `.await` 持锁；`registry`(tokio RwLock)→`phases`(std Mutex) 单向（`begin`/`finish_committed_cleanup`/`abort_by_id`/`commit_by_id`），无反向。`TxOwner::abandoned` 仅在 `Drop`/同步 helper 访问（无 I/O/spawn/await）；`in_tx_write_guards`/`auto_commit_write_guards` 仅在同步函数与 `StatementGateLease::drop` 访问，guard 在锁外 drop。终局任务/`Arc` 共享账目无锁序反转，`release_terminal_if_cleared` 在阶段清除后调用回调、guard 在锁外 drop。`acquire_write_gate`/`acquire_write_gate_shared`（`database.rs:2287-2349`）：绝对 deadline 保持预算与 `DatabaseLocked` 文案/`sqlstate: None`（`write_gate_locked_error` 与旧文案逐字一致）；`Notify` 许可语义 + `biased` 先尝试取闸门，未发现忙等/活锁；回收失败忽略后继续等待至预算耗尽，语义保持。
- T5 确定性 RED 与提交点：Act Response 记录的 RED 断言原文均指向提交终局行为（如 `post-commit-point cancellation must complete the committed visibility`：`left: []` / `right: [[Int(1)]]`；auto-commit `left: []` / `right: [[Int(7)]]`；组 `group primary row must be visible after post-decision cancel` `left: []` / `right: [[Int(1)]]`；lib 入队后刷盘前取消 `left: []` / `right: [[Int(1)]]`），非夹具未命中/编译错/时序抖动；`BEFORE_DURABLE` 与组决议前取消为基线即通过的护栏。代码核对：提交点 = `WALBuffer::enqueue_commit_checked` 在 `flush_gate` 临界区内完成记录发送 + waiter 登记（`buffer.rs:213-291`，入队后无 `.await`），随后同步 `mark_committing` + `tx.disarm()` + `spawn` 终局任务（`manager.rs:455-487`），调用方只 await oneshot 结果、丢弃只放弃等待；未重跑基线 RED（断言与代码路径一致，无必要改动/还原源码）。
- T6 六条终局路径：成功/确定失败清理成功/确定失败清理失败重试/未知与本地最终化失败 fail-stop/组等待超时/单库与显式取消/主库回滚失败重试/回收失败重试均有代码与通过用例支撑；缺口为 Findings 2（参与者/组错误 abort 失败）与 Findings 3（routed auto-commit 跨库闸门）。`AutoCommitGateEntry` 双条件（`terminal_done && !statement_alive`）：`StatementGateLease` 均绑定语句函数/执行器局部作用域，返回或取消必然 Drop，未发现「语句作用域永不结束」新泄漏；ALTER TABLE 目录应用/`ddl_commit_window` 窗口在租约存活期内保闸门，`serializable_isolation_test` 19/0/0、`alter_table_test` 21/0/0 通过。
- 既有测试改写：`tests/explicit_tx_test.rs::foreign_and_cross_db_handle_rejected_without_side_effects` 覆盖全部 7 个公开接收句柄入口对跨库句柄的明确拒绝与零副作用（对侧活跃集/`tx_versions`/WAL 字节/行不变，双边库继续可用），覆盖强度不低于旧「已消费句柄双提交」用例；因 D5 已移除公开伪造构造，同库终态句柄拒绝语义由 `src/database.rs::invalid_or_stale_handle_rejected_without_wal_side_effects`（NotActive/InvalidHandle/AlreadyAborted/NotFound、`sqlstate: None`、WAL 长度不变）覆盖，符合 D5。其余既有测试无删弱。
- 独立复跑（全部 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`，cargo test 均 `-- --test-threads=1 < /dev/null`、逐目标独立调用、批间串行；未取全量锁）：
  - `cargo check --all-targets`：退出 0；仅既有告警（`.cargo/config` 弃用提示、`tests/wal_pair_integrity_test.rs::open_ok` dead_code、`tests/caller_operation_test.rs` 未用 `Write`/`Child`），`src/` 零告警。
  - B00 `cargo test --lib --bins`：退出 0；lib **654 passed; 0 failed; 1 ignored**，bins **0 passed; 0 failed; 0 ignored**。
  - B01（12 目标，各目标独立）：`commit_cancellation_test` 8/0/0、`commit_failure_test` 9/0/0、`explicit_tx_test` 39/0/0、`statement_cancellation_test` 9/0/0、`default_isolation_test` 14/0/0、`default_concurrency_test` 6/0/0、`serializable_isolation_test` 19/0/0、`single_writer_guard_test` 18/0/0、`group_commit_protocol_test` 10/0/0、`group_statement_matrix_test` 7/0/0、`group_tx_session_test` 9/0/0、`caller_operation_tx_test` 7/0/0；合计 **155 passed; 0 failed; 0 ignored**。
  - B02（8 目标，各目标独立）：`cross_db_dml_test` 19/0/0、`ctas_test` 17/0/0、`alter_table_test` 21/0/0、`tx_statement_test` 21/0/0、`session_lifecycle_test` 7/0/0、`recovery_unfinished_transaction_test` 8/0/0、`recovery_committed_tombstone_test` 25/0/0、`wal_buffer_test` 5/0/0；合计 **123 passed; 0 failed; 0 ignored**。
  - 新增 `tests/commit_cancellation_test.rs` 被实际运行并计数（B01 首目标：8 passed; 0 failed；`tests/*.rs` 实测 206）。
  - Findings 2/3 复现探针：临时 inline 测试运行（`cargo test --lib review_probe -- --test-threads=1 --nocapture`，2 passed）后 `git restore src/database.rs`，`git status`/`git diff` 干净。

**Follow-up Decision**

不判 accepted，也无需 rework/replan 新 Cycle 或用户拍板：三项阻塞均为有限修复，修复目标仍在现有 T5/T6 Task Definition、Invariants 与 Acceptance 内，不需要新调查、新接口/错误语义或 Gate 2 重过。要求 Act 在当前 Cycle 修复并覆盖验证：

1. 消除 `commit_window` 在正常构建中的公开可达性（按 Findings 1；同步调整测试位置与 M19 批次/覆盖对账，不改 Cargo 配置/依赖）。
2. 补齐 abort 失败的重试登记（按 Findings 2；参与库/组错误路径），加确定性参与库 abort 清理失败重试用例。
3. 修正 routed auto-commit 取消回收的主库/目标库闸门释放依赖（按 Findings 3），加确定性 ATTACH 目标取消用例，保持单库/组既有用例。
4. 顺手更正 Minor 陈旧注释。
完成后把 `Act Response` 覆盖为最新 `reported`，复跑受影响目标、B00/B01/B02（若测试文件变化按 M19 重算并记录覆盖对账）及 `cargo check --all-targets`，Plan 重新 Review。

**Next Cycle**

None

**Next Iteration**

None
