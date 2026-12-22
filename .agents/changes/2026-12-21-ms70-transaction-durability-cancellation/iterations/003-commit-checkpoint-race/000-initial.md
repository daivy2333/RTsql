# Iteration 003 / Cycle 000: ISS113 提交-检查点竞态确定性复现与根因修复（T7/T8）

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T7, T8
- Inherited scope: proposal R7（ISS113 提交-检查点并发窗口确定性复现与根因修复；S10）、R8（兼容/受影响回归/无格式与依赖变更）；design D8（ISS113 复现与修复选择）、D3（测试支撑前提与确定性测试纪律）、D6（提交终局状态机与写闸门终局释放）、D9（兼容与模块边界）；Iteration 000（T1/T2 accepted：WAL checked 等待/失败分类、`WriteOutcomeUnknown`、粘性失败 fail-stop、`CommitOutcome::{Committed,CommittedLocalPending}`、`PendingTransactionGroups`/`CloseFailed`、组等待与恢复合同）；Iteration 002（T4/T5/T6 accepted：事务句柄/终局任务/写闸门终局释放及 F1/F2/F3 修复、`commit_terminal_owned`、`commit_window` test-only seam）；Iteration 001（T3 accepted）与 Iteration 005（T11/ISS109 accepted）作为已完成前序，不重做。
- Excluded scope: T9/T10 `close` 文件锁文档与最终 M19 全量（Iteration 004）；T11/ISS109（Iteration 005 已 accepted）；T4/T5/T6 外部行为/错误语义重写（仅按本 Cycle 需要接线 `session_gate` 覆盖、回收/释放与组 pending 注销，不改变已 accepted 合同）；BufferPool 取消安全；页/WAL/文件/checkpoint 位点格式、恢复分类优先规则与数据迁移；隔离/快照/毒化语义、写闸门形状分派/`DatabaseLocked` 错误面；新增公开 API/公开测试暂停点；新依赖/feature；身份证明机制、判定层、专用脚本、`evidence/`；项目级产物（milestones、`tasks.md`、SNAPSHOT、模块条目、M/I/R、Issue、Runbook、README）与 `formal/`/Lean worktree/主仓库工作区。
- Applicable M:
  - M13（异步执行原则）：async 路径不持 `std::sync::Mutex` 跨 `.await`；闭包内禁止 `.await`（FnOnce 非 async 编译期强制）；BufferPool 闭包内禁止递归调用其他 BufferPool 方法；BTree 写操作通过 `BTree::from_root()` + `spawn_blocking` 隔离。
  - M19（全量测试分批执行约束）：全量回归验证 SHALL 分批执行：测试目标（`--lib`/`--bins` 与各集成测试文件）按确定性顺序分组，每组一次独立的 `cargo test … --test … -- --test-threads=1` 调用，批间顺序执行、同一时刻只有一批在跑；SHALL NOT 用一次无目标过滤的全量调用跑完（无论串行还是默认并行度），SHALL NOT 用默认并行度跑任何全量批次。批大小按机器能力调整（经验值 8–12 个目标/批）；分组顺序固定（如目标名字典序），保证覆盖可核对、不重不漏。单次目标验证（`--test <name>`、单独 `--lib` 等非分批运行）同样使用 `--test-threads=1` 串行执行；SHALL NOT 用默认并行度跑任何测试调用（含单元测试与定向运行）。新增测试 SHALL 保持「单用例自带独立 TempDir 现场」形态，不依赖并行度，也不得引入对执行顺序、并发度或批次边界的假设。验证记录中的全量结论 SHALL 注明分批执行方式并保留各批的 passed/failed 计数；全量 Gate 等价于「全部批次各自 0 failed」，缺一批不得声明全量通过。
  - M20（范围外缺陷的承载闭环约束）：实施或探索中发现的、当前 change 范围外的实质缺陷，SHALL 走完整承载闭环——登记 Issue（`experience-recorder`）→ 建 change（`plan`）→ 实施修复（`act`）→ 收尾（`docs-maintainer`）；SHALL NOT 只做等级分类（严重度、优先级）后搁置。等级分类只决定承载顺序与排期，不构成处置结论；缺陷不因等级低而免于承载。承载落点按缺陷所在层确定：落在存储/索引层的由存储域后续 change 承载，落在 DDL 目录面的由 DDL 目录面的后续 change 承载；与哪一里程碑相邻排期由 `milestone-planner` 统一裁定。发现方只报告与移交，不在当前 change 内扩范围修复；当前 change 的验收面只覆盖本 change 范围内的行为。适用边界：本条为人工/常规流程的基线；autopilot goal 驱动自动调度下同一批实施产出的实质缺陷改由当前 change 追加 Iteration 就地承载，见 M23。
  - M22（模块向统一诊断报告信息的接口约定）：统一门面：诊断经单一门面模块（`rtsql::diagnostics`）收发；各模块不得新增 `eprintln!`/`println!` 直写出口。数据模型：`Record` / `StageSample` / `StageStat` / `TraceSample` / `Summary` / `WaitTotals`，分事件记录与性能统计两类；`Severity`（Info / Warn / Error）与 `Category`（Compute / Lock / Queue / Io / Schedule）。采集接线：语句阶段树走 task-local 阶段栈（`with_statement_stages` / `open_stage` / `close_stage` / `record_stage`），等待走等待槽（`WaitSlot` / `FlushWait` / `record_wait` / `record_page_read`，文件页读经 `PageReadTimer` 的 Drop 记账）；会话槽 `Diagnostics` 独占配置下发与摘要环形保留，`StatementScope` 在语句结束时按成功 / 失败 / 取消三种结局收口；渲染单点 `render(summary, detail)`。职责边界：模块产生自身事件与统计（模块自己持有阶段语义）；门面独占配置（详细程度 / 观察类别 / 采集内容三项独立配置）、跨异步上下文关联与输出限量；诊断只观察，不改变 SQL 结果、错误文本与 SQLSTATE。「用户可见 stderr 告警」的有无变化属行为变化，SHALL 由承载 change 的 proposal 与 design 明示，不得借诊断名义静默吸收。错误继续走 `Result` 返回值（错误不是诊断事件）；SQLSTATE 三源分类不变。
  - M23（自动调度中途缺陷的就地承载约束）：适用边界与 M20 互补：人工/常规流程的缺陷承载按 M20 闭环，默认直接执行与最小成本进入路径按公共规则 › 默认工作模式；本条只覆盖 `autopilot` 接收 goal 指令推进 change 规划与实施期间中途发现的实质缺陷（Act/Plan 记录的 Issue 候选；实质缺陷界定沿用公共规则 › 实质问题，与 M20 同一口径）。goal 注入的授权（公共规则 › 路由）覆盖「登记 Issue」的用户指令环节：此类缺陷由 `experience-recorder` 直接登记，不等用户单独指令。登记后不为该缺陷另建 change、不推回路线重排；由 `plan` 在当前 change 的 Iteration Map 追加一轮新 Iteration 承载修复——发现后追加，不预建；`autopilot` 按正常状态路由推进该 Iteration 至 Review accepted，随后进入正常收尾。缺陷超出该承载方式（需新需求裁定、修改已批准 Acceptance 或扩大 goal 范围）时，子代理停止并回报用户决定，不自动扩权。
  - M24（领域判断分叉的专家决策路径）：遇到需要领域判断的分叉（语义选择、契约形式、模型结构、验证策略、对齐方式、工具取舍等）时不上问用户，改为按 `plan` 技能的 `references/expert-consultation.md` 咨询对应只读专家，采用专家建议作为决策依据；调用方（规划、实施、评审角色）负责核实建议、作出决定，并把所选方案、理由与被替代方案记录进其既有产物（design、Task Definition、Review Findings 或 Act Response）。专家映射沿用该引用文件的默认表与项目覆盖规则，模块级形式化验证用 `lean` 专家。专家只返回建议，不修改项目文件、不推进流程；专家未返回有效结果时按对应技能正文自行判断，并在产物中标注未咨询及原因。仍然停下回报用户的只有四类：扩大 goal 范围、不可逆操作或数据迁移、修改已批准 Acceptance、触及跨模块公共面且确需用户拍板。本条把公共规则 › 行为约束「多种解释会改变结果时请求用户决定」在领域判断类场景中具体化为转交专家，而不是上问用户。

**Objective**

T7 以受控、路径限定、生产构建不可达的确定性暂停点把 ISS113 的三类静态交错——（1）单文件提交 `CommitTxn` 持久后释放 `session_gate` 再 `commit_mark_versions`/活跃移除的提交-检查点窗口；（2）组提交主库 `GroupDecision(commit)` 持久后主库未决组登记提前注销/参与者未收敛时主库 checkpoint 截断决议；（3）中止/回滚 `AbortTxn` 入队与清理页/索引之间并发 checkpoint 截断——转为可判定的行为用例并先取得真实 RED 断言（不得以未复现写成已确认；三类均无 RED 或红因不符按停止条件回报 Plan）。T8 在 T7 确认的根因上按 design D8 修复：单文件提交终局持 `session_gate` 覆盖 `commit_mark_versions`/活跃移除/`tx_versions` 清理；组提交成员本地提交在自身 `session_gate` 下完成，主库未决组登记保留至全员本地提交完成/确认持久终态后才由协调者注销（任一成员失败/未收敛保留登记）；中止/回滚与 checkpoint 以 `session_gate` 序列化（已持锁路径用内部无重入 abort 变体，禁止跨库嵌套持 `session_gate`）。修复后三类交错在并发 checkpoint 与崩溃重开下保留已提交写入、未提交/中止语义正确，既有隔离/恢复/协议/错误/公开面合同与锁序 `write_gate → session_gate` 不回归，受影响回归按 M19 逐目标独立串行通过。

**Investigation Facts**

- Starting point: 本 worktree `/home/daivy/projects/RTsql-changes/2026-12-21-ms70-transaction-durability-cancellation`，分支 `changes/2026-12-21-ms70-transaction-durability-cancellation`，HEAD `437d15da65`（Iteration 002 Review accepted 提交；产品/测试树与 `49bcc8e` 一致），`ls tests/*.rs | wc -l` 实测 **206**，工作区干净。前序已 accepted：Iteration 000（T1/T2）、Iteration 001（T3）、Iteration 002（T4/T5/T6 含 F1/F2/F3 修复）、Iteration 005（T11/ISS109）；本 Iteration 依赖 Iteration 002（T5 终局任务/状态机、T6 写闸门终局释放）与 Iteration 000（组等待结果、pending 组错误合同、WAL 未知错误分类），均已满足。ISS113 条目（`.agents/issues/ISS113-commit-checkpoint-race-missing-commit-mark-backfill.md`）当前 `Status: open`，性质为**待确认（未复现，静态推断）**；此前 12 轮定向并发探测未命中，T7 不得预设根因已确认。design D8 已记录 2026-12-21 只读 `backend`/`testing` 专家对修复形态的建议（session_gate 覆盖、主库 pending 保留至全员收敛、中止/checkpoint 序列化）；本轮核对当前代码确认方向仍适用，未出现需重新选型的领域分叉，不触发新的 M24 咨询；T7 若观察到与 D8 不同的根因或需改恢复协议/格式，按停止条件回报 Plan 或重新咨询。
- Current-State Evidence（HEAD `437d15da65` 实读源码；revision 仅用于定位现场和判断适用性）：
  - **单文件提交路径与既有窗口**：生产单文件提交 `Database::commit`（`src/database.rs:1342`）→ `commit_dispatch`（`:1379`）→ `commit_tx_terminal`（`:1313`）→ `TransactionManager::commit_terminal_owned`（`src/transaction/manager.rs:393`）；CTAS（`src/pipeline.rs:1698`）与 ALTER TABLE RENAME/DROP COLUMN（`src/executor/alter_table.rs:441,592`）同经 `commit_tx_terminal`。`commit_terminal_owned` 在 `WALBuffer::enqueue_commit_checked`（`src/wal/buffer.rs:210`）的 `flush_gate` 临界区内原子完成 `CommitTxn` 记录入队 + waiter 登记（返回后无 await），随后同步 `mark_committing` + `tx.disarm()` + `spawn` 不可取消终局任务；终局任务 `prepared.wait(&wal_for_task).await` 期间持 `session_gate_owned`，但在 `src/transaction/manager.rs:476` `drop(session_guard)`，之后才 `#[cfg(test)] pause_after_durable`（`:478-479`）并调用 `finish_commit_terminal`（`:500`）→ `commit_mark_versions`（`:899`，`buffer_pool.write_commit_tx_id` 写页头提交标记）→ `finish_committed_cleanup`（清阶段/上下文/poisoned/`tx_versions`）。即 `CommitTxn` 确认持久后、版本提交标记/活跃移除完成前存在 `session_gate` 释放窗口。manager-only 兼容入口 `TransactionManager::commit`（`:296`）→ `commit_with_tables`（`:309`）当前同样在 `:355` `drop(session_guard)`，之后 `:366+` 才 `commit_mark_versions`/清理（仅单测调用，但属同型窗口）。并发 checkpoint 可在该窗口取 `session_gate`，捕获位于 `CommitTxn` 之后的 LSN，`flush_all` 刷出 `commit_tx_id=None` 的页头，`unfinished_tx_ids` 已由 writer 在批成功后移出终结事务（`src/wal/writer.rs:438-455,557+`）故步骤 2.5 不补 `BeginTxn`，步骤 7 `rewrite_truncate(lsn)` 截掉 `CommitTxn`；崩溃重开后恢复分类 `committed_tx_ids`（`src/wal/recovery.rs:894-958`）无该 tx 依据，`backfill_committed_headers`（`:1175,2206+`）无法回填页头，默认 RR 快照过滤该版本。
  - **Checkpoint 路径**：`Database::checkpoint`（`src/database.rs:1983`）/`close`（`:1938`）→ `checkpoint_under_session_gate`（`:2003`）：取 `wal.session_gate().lock().await`（`:2010-2016`），在持锁区调用 `reclaim_abandoned_implicit_transactions`（`:2019`）、`publish_committed_narrowings`/`publish_committed_renames`，检查 `has_pending_groups`（返回 `PendingTransactionGroups`）、`has_unresolved_commit_states`、`fatal_error`，再 `wal.quiesce_for_checkpoint` 并调用 `CheckpointManager::checkpoint`（`src/wal/checkpoint.rs:408`）：零工作早退；步骤 1 `get_current_lsn`（`:433`）；步骤 2 `flush_all`（`:447`，一次收集当前脏页）；步骤 2.5 对 `wal_writer.unfinished_tx_ids()` 补写 `BeginTxn`（`:470`）；步骤 3 fsync；步骤 5 写 checkpoint site；步骤 6 追加 `Checkpoint` 记录；步骤 7 `rewrite_truncate(lsn)`（`:493`）；步骤 8 site 置 0；步骤 9 计数归零。`backup_to`（`database.rs:2109`）同时持 `write_gate` + `session_gate` 并在持锁区调用 `reclaim_abandoned_implicit_transactions`（`:2163`）；`maybe_auto_checkpoint`（`:1695`）在非持锁区先回收后按阈值调用 `checkpoint()`。`WALBuffer::quiesce_for_checkpoint`/`resume_after_checkpoint`（`src/wal/buffer.rs`）与 `flush_gate` 的暂停语义为现有测试支撑。
  - **组提交路径**：`Database::commit_with_participants`（`src/database.rs:1421`）→ `GroupCoordinator::commit_group`（`src/transaction/group.rs:302`）：准备前对 roster 全员 `register_pending_group(group_id)`（`:323`）；逐成员 `GroupPrepare` + `append_and_wait_checked`；`arm_group_prepare` 暂停点（`:348`）；主库 `GroupDecision(commit)` + checked wait（`WriteOutcomeUnknown` 不 unwind/不中止成员并保留登记，其余失败 `unwind_members`）；成功后 `guard.disarm()` + 全员 `mark_group_committed_terminal`（`:385`），spawn 分离任务顺序执行 `for member in &members { commit_member(member, group_id).await }`，再 `pause_after_group_decision`（`:399`）返回 group_id。`commit_member`（`:210`）当前不取 `session_gate`：`enqueue_commit_checked` → `mark_committing` → `prepared.wait` → `commit_mark_versions` → `commit_by_id`（清阶段/上下文/`tx_versions`）→ `release_terminal_write_gates` → `member.db.unregister_pending_group(group_id)`（`:280`）。主库 `commit_member` 为 roster 首成员，主库本地提交完成即注销主库 pending 登记，而参与者可能尚未提交/失败/未收敛；`commit_with_participants` 之后 `wait_group_members_resolved`（`database.rs:599`，轮询 `active_transactions()` 含所有阶段键，生产 5s 超时）返回 `Resolved` 或 `CommittedLocalPending { unresolved_tx_ids }`，随后 `release_group_write_gates`（只释放 `!has_live_phase`）并 `maybe_auto_checkpoint`。若参与者失败/未收敛而主库 pending 已注销，主库 `checkpoint` 可继续截断 `GroupDecision`；参与者重开时 `recovery.rs:992-1015` 经 `query_group_decision`（`recovery.rs:1228`）查到 `Ok(None)`，按无决议中性化已准备事务，已提交组写入不生效。既有确定性夹具：`tests/group_statement_matrix_test.rs::s10_post_decision_participant_batch_failure_self_heal`（`arm_group_prepare_window` 后参与者 `IoFailPoint::WalFsync` 使 CommitTxn 缺席，`commit` 返回 `CommittedLocalPending`）、`tests/group_recovery_test.rs`（promoted/中性化恢复合同）、`tests/group_commit_protocol_test.rs`。
  - **中止/回滚路径**：`TransactionManager::abort_by_id`（`src/transaction/manager.rs:673`）按阶段拒绝 Indeterminate/CommittedLocalPending/Committing，随后 `wal.append(WalRecord::AbortTxn)`（不等待持久化）、`abort_cleanup_versions`（`:923`，还原索引并给版本页写 tombstone/`mark_aborted`）、移除阶段/上下文/poisoned、清 `tx_versions`；全程不取 `session_gate`。调用者：`Database::rollback`（`src/database.rs:1783`，先回收，再逐参与者 `abort_member`（`group.rs:160`，内部 `abort_by_id`），再主库 `TransactionManager::abort`（`:647`）），`abort_member` 另被 `commit_with_participants` Err 分支（`:1476` 附近）与 `unwind_members`（`group.rs:198`）使用；`reclaim_implicit_tx`（`database.rs:1636`）同样调 `abort_by_id`。关键锁上下文：`checkpoint_under_session_gate`（`:2003`）与 `backup_to`（`:2109`）已在持 `session_gate` 时调用 `reclaim_abandoned_implicit_transactions`（`:1506`）→ `reclaim_own_abandoned`（`:1544`）→ `reclaim_implicit_tx` → `abort_by_id`；若 T8 让 `abort_by_id` 取 `session_gate`，这些已持锁路径必须使用内部无重入/已持锁 abort 变体（tokio Mutex 不可重入）。F3 的 `reclaim_peer_abandoned`（`:1525`）由主库回收驱动关联库 `reclaim_own_abandoned`：不得在持有主库 `session_gate` 时再取关联库 `session_gate`（避免跨库嵌套与潜在 ABBA 死锁）；关联库回收须在释放本库 `session_gate` 后或由关联库自身触发点执行。并发 checkpoint 可在 `AbortTxn` 追加/刷盘并移出 `unfinished_tx_ids` 后、`abort_cleanup_versions` 页标记落盘前捕获 LSN、`flush_all` 刷出未标记页并截断 WAL，崩溃重开后磁盘页未 tombstone 且 WAL 无该 tx 终止/起始记录。
  - **测试支撑与既有验证**：`src/transaction/commit_window.rs` 现为 `#[cfg(test)] pub(crate) mod commit_window;`（`src/transaction/mod.rs:6-7`），提供路径键限定、一次消费、未布防零行为、`AtomicBool reached` + `Notify release` 的 `BEFORE_DURABLE`/`AFTER_DURABLE` 门及 7 个内联确定性用例；`src/wal/buffer.rs`/`writer.rs` 的 `wal_path()` 为 `#[cfg(test)] pub(crate)`；`group_window.rs` 为既有公开组暂停点（`arm_group_prepare_window`/`arm_group_decision_window`）。design D3 已给出 ISS113 确定性测试前提：单文件提交-检查点使用 `AFTER_DURABLE` + `AFTER_SESSION_GATE` 双门分支（旧危险窗口可达则先完成检查点再放行提交；修复后提交持 `session_gate` 阻塞检查点则先放行提交再放行检查点），abort 可加 `ABORT_AFTER_WAL`。T7 新暂停点优先复用/扩展 `commit_window.rs` 机制（仍 `#[cfg(test)] pub(crate)`，不得公开）。
  - **沿用验证结论**：Iteration 002 复审 accepted（`commit 437d15da65`）：`cargo check --all-targets` 退出 0（仅既有告警）、B00 lib 663/0/1 + bins 0/0/0、B01 12 目标 148/0/0、B02 8 目标 123/0/0、`backup_test` 7/0/0、内联 `commit_window::tests` 7/0/0、生产 `nm` 无 `transaction::commit_window`/`arm_*`/`pause_*` 符号；Iteration 000/005 计数与恢复合同已 accepted 沿用。本 Iteration 不重跑无过滤全量、不取仓库级全量锁（最终全量留 Iteration 004 / T10）。

**Implementation Guidance**

1. **顺序与停止**：先 T7 全部完成（测试支撑 + 三类确定性用例，取得并记录真实 RED；若某类基线已有保护则记录保护机制，若三类均无行为 RED 或揭示与 design D8 不同的根因/需要改格式/恢复协议，停止回报 Plan，不进入 T8）；再 T8 按确认根因修复并复跑 T7 三类至 GREEN，最后跑 Verification 受影响回归。T7 不改产品行为，T8 不新增公开面/测试窗。
2. **测试支撑复用**：优先在现有 `src/transaction/commit_window.rs` 增加 `#[cfg(test)] pub(crate)` 的 `AFTER_SESSION_GATE`（挂 `checkpoint_under_session_gate` 取得 `session_gate` 后首行）与 `ABORT_AFTER_WAL`（挂 `abort_by_id` `AbortTxn` 追加后、清理页前）门，沿用路径键、一次消费、`AtomicBool reached`+`Notify release`、未布防零行为；不携带任何身份/指纹/revision/run-id 字段；生产构建不得出现模块/符号/调用。单文件/组/中止确定性用例优先内联在 lib `#[cfg(test)]`（可访问 `wal_path`、测试门与内部状态），每个用例独立 `TempDir`/文件库实例、`wal.shutdown()` + drop 模拟崩溃（不 `close`），`#[tokio::test]` 单线程运行以保证双门分支确定性（禁止 `sleep`/墙钟/固定轮询轮次/固定种子作为判据；超时仅作夹具防死锁错误消息）。组用例复用 S10 的 `arm_group_prepare_window` + 参与者 `IoFailPoint::WalFsync` 夹具，无需新组 gate。
3. **T8 实现约束（design D8 方向，非新决策）**：单文件 `commit_terminal_owned` 终局任务把 `session_gate_owned` 保持到 `finish_commit_terminal`（含 `commit_mark_versions`/`finish_committed_cleanup`）及写闸门终局释放回调之后（或等价保证标记/清理完成前不释放）；`commit_with_tables` manager-only 路径同根因窗口一并收紧（保持既有单测/错误分类）；组提交把成员本地提交置于成员自身 `session_gate` 下（覆盖持久等待→版本标记→`commit_by_id`/活跃移除→自身 pending 注销），主库 pending 由协调者在全员提交完成/确认持久终态后注销（失败/未收敛保留主库与失败成员自身 pending），并保证 `commit_with_participants` 返回 `Committed` 前主库 pending 已注销且全员收敛（超时仍返回 `CommittedLocalPending` 列明未收敛 id；决议前取消/失败 unwind、决议写盘未知不 unwind 等合同不变）；`abort_by_id` 在 `session_gate` 下执行并提供内部已持锁变体，checkpoint/backup 已持锁区调用该变体，peer 回收不得跨库嵌套持 `session_gate`。保持锁序唯一 `write_gate → session_gate`、M13（std Mutex 短临界区无 await）、不改 WAL/页/文件/位点格式与恢复分类优先规则（`committed_tx_ids`/`backfill_committed_headers`/`query_group_decision`）。
4. **范围与提交**：T7/T8 只写 `src/` 所需接线与测试（内联优先；新增测试文件按 M19 重算并记录覆盖对账），不改项目级 docs/milestones/modules/M/I/R/SNAPSHOT/Issue/README/Runbook、`formal/`/Lean/主仓库工作区；不创建 `evidence/`；发现范围外实质缺陷按 M20/M23 报告，不自行扩范围。

**Task Definitions**

### T7: ISS113 确定性复现与测试支撑（不预设根因）

- Requirement/Scenario: R7（ISS113 三类并发窗口确定性复现；S10）、R8（兼容/测试纪律/无格式与依赖变更）；design D8/D3；ISS113（待确认/未复现）。
- Depends on: None（本 Iteration 首个任务；T8 依赖 T7 的 RED 证据与测试支撑）。
- Targets:
  - `src/transaction/commit_window.rs`（扩展现有 `#[cfg(test)] pub(crate)` seam：新增 `AFTER_SESSION_GATE` 检查点暂停点、`ABORT_AFTER_WAL` 中止暂停点及对应 `arm_*`/`pause_*` 与内联测试辅助；保留 `BEFORE_DURABLE`/`AFTER_DURABLE`；不公开）
  - `src/database.rs`（`checkpoint_under_session_gate` 在取得 `session_gate` 后挂 `AFTER_SESSION_GATE` 暂停点；`#[cfg(test)]` 内联确定性用例可置于此或 `commit_window.rs`）
  - `src/transaction/manager.rs`（`abort_by_id` 在 `wal.append(AbortTxn)` 后、`abort_cleanup_versions` 前挂 `ABORT_AFTER_WAL` 暂停点；`commit_with_tables`/`commit_terminal_owned` 的既有 `AFTER_DURABLE` 位置复核）
  - `tests/commit_cancellation_test.rs` 或新增受影响集成测试目标（仅当需要集成入口验证且无法内联时；优先内联；新增文件按 M19 重算批次）
  - 复用既有夹具/目标：`tests/group_statement_matrix_test.rs`（S10 参与者失败夹具）、`tests/group_recovery_test.rs`、`tests/group_commit_protocol_test.rs`、`tests/recovery_unfinished_transaction_test.rs`、`tests/recovery_committed_tombstone_test.rs`、`tests/commit_cancellation_test.rs`
- Current behavior: 见 Investigation Facts：单文件 `commit_terminal_owned` 在 `prepared.wait` 确认持久后 `drop(session_guard)` 再 `finish_commit_terminal`；`commit_with_tables` 同型窗口；`checkpoint_under_session_gate` 持 `session_gate` 执行检修/九步，可与提交窗口交错；`commit_group` 主库 `commit_member` 本地完成后立即注销主库 pending，成员本地提交不持 `session_gate`；`abort_by_id` 不持 `session_gate`，可与 checkpoint 交错。ISS113 尚无已复现确定性用例，不得把静态推演当已确认。
- Required behavior:
  - 测试支撑：新增/复用的暂停点全部 `#[cfg(test)] pub(crate)`（生产构建不包含、不可从 crate 外到达），路径键限定（数据库路径统一转换 WAL 路径，`:memory:` 无 WAL 不触发）、一次消费、未布防立即返回零行为、`AtomicBool reached` + `Notify release`，无身份/指纹/revision/run-id/审计字段、无新依赖/feature、无公开 `mod`/`pub fn`/`pub use`；`AFTER_SESSION_GATE` 位于 `checkpoint_under_session_gate` 取得 `session_gate` 后首行（覆盖 checkpoint/close 共享前缀；必要时挂点选在该前缀的持锁首段），`ABORT_AFTER_WAL` 位于 `abort_by_id` 的 `AbortTxn` 追加之后、`abort_cleanup_versions` 之前。
  - 确定性用例 1（单文件提交-检查点）：独立文件库显式事务写入（至少一表行，覆盖提交标记/数据页；可在表上有索引以观察一致性）→ `arm_commit_after_durable` 后 spawn `Database::commit(tx)`，等待门到达（提交终局停于提交点后、版本标提交前）→ spawn `Database::checkpoint()`（挂 `AFTER_SESSION_GATE`）；单线程 runtime 下以一次 `yield_now` 或等价确定性调度锚点检查检查点门是否到达（禁止 sleep/墙钟/轮询次数判据）：若到达（旧窗口可达）先 release 检查点门并 await checkpoint 完成，再 release 提交门并 await commit；若未到达（提交持有 `session_gate` 阻塞检查点）先 release 提交门并 await commit，再 await checkpoint。随后崩溃式重开（`wal.shutdown()` + drop，不 `close`，丢弃未刷脏页），断言已提交行运行期与重开均可见、无未提交/错误终局残留；旧代码必须在该行为断言上真实 RED（记录失败用例/断言原文/退出码），修复后 GREEN。若旧代码基线即通过，须记录实际保护机制并交 Plan 评估（不得虚构 RED）。
  - 确定性用例 2（组提交主库决议/参与者失败-主库 checkpoint）：多文件显式事务主库 + ATTACH 参与库写入（两侧均有行）→ 复用 S10 形态（`arm_group_prepare_window` 后对参与库注入 `IoFailPoint::WalFsync` 或等价确定性失败注入，使参与者 `CommitTxn` 确定性缺席）→ `main.commit(tx)` 返回 `CommittedLocalPending` 且列明参与者未收敛、主库本地收敛 → 调用 `main.checkpoint()`，记录并断言实际行为：修复前若主库 pending 已注销并成功截断 `GroupDecision`，记录该行为与后续崩溃重开断言（参与者已提交组写入丢失/按决议应 promote 的行不可见）为 RED；修复后主库 checkpoint 必须返回 `PendingTransactionGroups` 且不截断 WAL/位点不改（或至少不得截断恢复所需 `GroupDecision`）→ 崩溃式重开（`wal.shutdown()` + drop）断言参与者行按既有决议恢复合同可见（`GroupDecision(commit)` promote 或已持久 `CommitTxn` 恢复），且 WAL 仍保留决议/准备依据。断言必须指向行可见性/错误合同等行为，不依赖墙体时钟；生产 5s 等待按既有 S10 夹具。
  - 确定性用例 3（中止-检查点）：独立文件库已提交种子行（含索引）→ 显式事务执行写入/更新/删除（使版本与索引页为脏）→ `arm_abort_after_wal` 后 spawn `Database::rollback(tx)` 等到门到达（`AbortTxn` 已追加、清理页/索引未做）→ 触发 `Database::checkpoint()`（可用 `AFTER_SESSION_GATE` 双门/锁形态分支：修复前 checkpoint 可在 abort 暂停期间进入完成，修复后应按 `session_gate` 阻塞至 abort 完成；用确定性调度锚点兼容两态，不以超时/轮询判据）→ 按锁形态放行 abort 与 checkpoint → 崩溃式重开（`wal.shutdown()` + drop，丢弃未刷脏页）断言中止语义：被中止写不可见、既有行/索引恰一且正确、无悬空/重复条目、后续同键写读正常，运行期与重开结论一致；旧代码若在行为断言上失败记录 RED 原文，修复后 GREEN；若旧代码已受保护则记录保护机制交 Plan。
  - 三类用例共用纪律：每用例独立 `TempDir`/文件库；只观察真实可观察结果（查询行/索引/后续写结果、活跃集/`tx_versions`、WAL 记录 `CommitTxn`/`AbortTxn`/`GroupDecision`、`PendingTransactionGroups`/`CommittedLocalPending` 结果与错误文本、崩溃重开行）；无 `sleep`/墙钟/固定轮次/固定种子；若三类均不能产生行为 RED，或 RED 揭示与 design D8 不同的根因/需要改恢复协议或格式，停止回报 Plan，不进入 T8。
- Preserve: 既有生产行为、公开 API、错误文本/SQLSTATE、`CommitOutcome`/`PendingTransactionGroups`/`CloseFailed` 合同、隔离/快照/毒化语义、写闸门分派/锁序/`DatabaseLocked` 面；既有 `BEFORE_DURABLE`/`AFTER_DURABLE` 位置与语义、既有 `group_window` 公开测试支撑与 S10/组恢复/提交取消测试断言；`tests/*.rs` 已 accepted 覆盖不弱化；M13/M19/M22/M24。
- Forbidden: 修改产品行为或提前修复根因；改 WAL 帧/记录/checkpoint 位点格式或恢复分类优先规则；改变公开 API/新增公开或生产可达暂停点/新 Cargo feature/依赖；新增身份证明机制/判定层/专用脚本/`evidence/`；用 `sleep`/墙钟/固定轮次/固定种子作为行为判据；把未复现写成已确认；触碰 Iteration 000/001/002/005 产品实现（除挂测试专用暂停点）、项目级 docs/milestones/modules/M/I/R/SNAPSHOT/Issue/README/Runbook、`formal/`/Lean/主仓库工作区；弱化既有测试断言或删除既有测试。
- Test: RED 命令（`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`、`-- --test-threads=1 < /dev/null`、逐目标独立）：T7 新增/扩展的确定性用例（lib 过滤如 `cargo test --lib <新用例过滤> -- --test-threads=1 < /dev/null`；若新增测试目标则 `cargo test --test <name> -- --test-threads=1 < /dev/null`）；修复前单文件/组/中止用例必须在行为断言上退出 **101** 并记录失败用例名与断言原文（若基线已通过则记录保护机制与护栏结论，不伪造 RED；三类均无 RED 停止回报）。失败必须是目标行为断言而非夹具编译/门未命中/依赖时序抖动；若门未命中/夹具错须修复夹具后重跑，不得弱化断言。
- Additional verification: `cargo check --all-targets` 退出 0 无新增告警（`src/` 零告警）；`cargo build --lib` 后 `nm -C --defined-only target/debug/librtsql.rlib` 不出现新增 checkpoint/abort 暂停点或 `transaction::commit_window` 符号（既有 `executor::ddl_commit_window` 等先例不属本 seam）；`ls tests/*.rs | wc -l` 实测并记录（N=206 或新增后重算）；不取仓库级全量锁、不运行无过滤全量。

### T8: ISS113 根因修复：提交-检查点 / 组决议 / 中止序列化

- Requirement/Scenario: R7（ISS113 根因修复与运行期/恢复一致；S10/S11/S12）、R2（写闸门/终局合同保持）、R8（兼容/受影响回归/无格式与依赖变更）；design D8/D3/D6/D9；ISS113。
- Depends on: T7（三类确定性 RED 与测试支撑）。
- Targets:
  - `src/transaction/manager.rs`（`commit_terminal_owned` 的 `session_gate_owned` 覆盖至 `finish_commit_terminal`/`commit_mark_versions`/`finish_committed_cleanup` 及终局释放完成；`commit_with_tables` 同根因窗口收紧；`abort_by_id` 在 `session_gate` 下并新增内部已持锁 abort 变体供已持锁调用者使用；终局分类/阶段/disarm/回收语义保持）
  - `src/database.rs`（`commit_tx_terminal` 终局释放回调与 `session_gate` 顺序；`checkpoint_under_session_gate`/`backup_to` 持 `session_gate` 时使用已持锁 abort/回收变体；`reclaim_abandoned_implicit_transactions`/`reclaim_own_abandoned`/`reclaim_peer_abandoned` 的持锁区分与不跨库嵌套 `session_gate`；`rollback`/`reclaim_implicit_tx` 等 abort 调用路径按上下文取锁；`commit_with_participants`/`wait_group_members_resolved` 与组完成/pending 注销结果一致；`maybe_auto_checkpoint`/`checkpoint`/`close`）
  - `src/transaction/group.rs`（`commit_group`/`commit_member`/`abort_member`：成员本地提交在自身 `session_gate` 下完成 CommitTxn 持久→`commit_mark_versions`→`commit_by_id`/活跃移除→自身 pending 注销；主库 pending 保留至全员完成/确认持久终态后由协调者注销；失败/未收敛保留主库与失败成员 pending；决议前 unwind、决议后不中止/不写 `AbortTxn`、`CommittedLocalPending` 语义保持）
  - `src/wal/checkpoint.rs`、`src/wal/buffer.rs`（仅在确有必要的接口/顺序接线时改动，不改变九步位点/截断/格式语义；`session_gate` 仍由数据库/提交终局持有）
  - `src/pipeline.rs`/`src/executor/alter_table.rs`（仅经 `commit_tx_terminal`/回收触发点接线，不改 SQL/错误/闸门分派）
  - 测试：T7 三类确定性用例（就地转 GREEN）及必要的既有/新增恢复、提交取消、组协议、单/多库回滚用例（优先内联，不弱化既有断言；新增文件按 M19 重算）
- Current behavior: T7 复现的静态窗口与 RED 事实（具体断言在 Act Response 记录）：单文件提交在 `prepared.wait` 后释放 `session_gate` 再 `finish_commit_terminal`；`commit_with_tables` 同型；组提交主库 `commit_member` 提前注销主库 pending、成员提交不持 `session_gate`；`abort_by_id` 不持 `session_gate`；`checkpoint_under_session_gate`/`backup_to` 在已持 `session_gate` 时调用 `reclaim_abandoned_implicit_transactions`；F3 `reclaim_peer_abandoned` 可在回收中驱动关联库 abort。
- Required behavior:
  - **单文件提交-检查点**：单文件提交终局路径（`commit_terminal_owned` 及其调用的 `commit_mark_versions`/`finish_committed_cleanup`/终局写闸门释放）必须持有该库 `session_gate` 直至版本提交标记、活跃集移除、`tx_versions` 清理与终局结束（至少不得在 `commit_mark_versions`/清理完成前释放）；`checkpoint` 取同一 `session_gate`，因此并发 checkpoint 只能在 `CommitTxn` 入队前完成或在提交终局完成（页版本头已带提交标记并已标脏）后执行，`flush_all` 必含对应页，`rewrite_truncate` 不截断未落盘终局的恢复依据；`commit_with_tables`（manager-only）同根因窗口不得在 `commit_mark_versions`/本地清理完成前释放 `session_gate`（保持既有单测/错误分类；若无法在不破坏既有语义下完成，按停止条件回报 Plan）；`CommitOutcomeUnknown`/`CommittedLocalFinalizationFailed`/已知 WAL 失败本地清理/`disarm`/登记/写闸门保留等 T1/T5/T6 合同保持。
  - **组提交**：组提交成员本地提交（`commit_member`）在成员自身 `session_gate` 下完成 `CommitTxn` 等待持久→`commit_mark_versions`→`commit_by_id`/活跃移除/清账目→自身 pending 组登记注销（顺序保证等待中的 checkpoint 只看得到提交前 pending 错误或提交完成且页已标脏可安全 flush）；主库未决组登记不再由主库 `commit_member` 本地完成即注销，而由协调者在所有成员本地提交完成或全部成员 `CommitTxn` 已确认持久/终态后注销；任一成员失败/未知/未收敛时主库 pending 与失败成员自身 pending 均保留（成功成员自身 pending 在本地终局后注销即可），主库 `checkpoint`/`close`/`backup` 按既有 `PendingTransactionGroups`/未决组拒绝且不截断/不改位点；`commit_with_participants` 返回 `Committed` 前保证主库 pending 已注销且全员收敛（未收敛/超时返回 `CommittedLocalPending { unresolved_tx_ids }` 列明未收敛成员）；`GroupDecision(commit)` 持久即终局、决议前取消/失败 unwind、决议写盘未知不 unwind/不中止成员、决议后不写 `AbortTxn`/不中止成员、`committed` 成员可恢复（`query_group_decision` promote）等既有合同保持。
  - **中止/回滚与 checkpoint 序列化**：`abort_by_id` 在 `session_gate` 保护下执行 `AbortTxn` 追加、`abort_cleanup_versions`（页/索引 tombstone/还原）、活跃移除与账目清理，使 checkpoint 不能在其间截断/刷出未清理页；`Database::rollback`（单库/多文件参与者）、`abort_member`、`unwind_members`、`reclaim_implicit_tx` 等调用路径按上下文取该库 `session_gate`；`checkpoint_under_session_gate`、`backup_to` 等已持 `session_gate` 的路径必须调用内部无重入/已持锁 abort 变体（或等价无死锁设计），不得再次获取同一 tokio Mutex；禁止在持有某库 `session_gate` 时获取另一库 `session_gate`（F3 关联库回收必须在释放本库 `session_gate` 后或由关联库自身触发点执行）；中止清理失败保留活跃/闸门与重试登记、`requeue_abandoned` 语义保持；崩溃重开后中止写入不可见、既有行/索引恰一份且正确、后续写读正常。
  - **共同不变量**：不改 WAL 帧/记录格式、checkpoint 位点格式、恢复分类优先规则（不通过让 `AbortTxn` 覆盖 `CommitTxn` 修问题；仍以 `committed_tx_ids` 权威、`backfill_committed_headers` 回填、`query_group_decision` 判定）；不改 `Snapshot::is_visible`/隔离/毒化语义、写闸门分派/`DatabaseLocked` 错误面、公开 API（除 D5 已批准）；锁序保持唯一 `write_gate → session_gate`（每库内；不新增跨库嵌套/反向锁）；M13：std Mutex 不跨 `.await`、闭包无 `.await`；T7 暂停点保持 `#[cfg(test)] pub(crate)` 生产不可达；不改项目级文档/`formal/`/主仓库。
- Preserve: Iteration 000（WAL 失败/未知分类、粘性 fail-stop、`shutdown`/`checkpoint`/`close` 错误合同、`CommittedLocalPending`、组等待结果、`CloseFailed`）与 Iteration 002（句柄 owner/Drop、`commit_terminal_owned` 终局状态机、写闸门终局释放/失败保留、`commit_window` test-only seam、公开 API D5）的全部已 accepted 合同；组协议记录/恢复、`PendingTransactionGroups`、`Snapshot::is_visible`、`DatabaseLocked` 文案/`sqlstate: None`、`TransactionManager` 阶段/错误分类、既有测试断言与覆盖；M13/M19/M22/M24；`tests/*.rs` 既有文件与计数（除非新增并重算记录）。
- Forbidden: 改 WAL/页/文件/checkpoint 位点格式、恢复分类优先规则、隔离/快照/毒化语义、写闸门分派/错误面；新增/开放公开测试暂停点或生产可达停顿面；为修 ISS113 简化/绕过提交点/终局分类/写闸门释放/组 pending 合同；跨库嵌套获取 `session_gate` 或 tokio Mutex 重入死锁；不通过已持锁变体导致 checkpoint/backup 回收死锁；在 async 路径持 `std::sync::Mutex` 跨 `.await`；用 `sleep`/墙钟/固定轮次/固定种子掩盖竞态或作为判据；新增依赖/feature/身份证明机制/判定层/专用脚本/`evidence/`；改 BufferPool/其它已 accepted Iteration 实现、项目级产物、`formal/`/Lean/主仓库工作区；弱化/删除既有测试断言；在 T7 无 RED 或根因不符时臆造修复。
- Test: T7 三类确定性用例（单文件提交-检查点、组决议/参与者失败-主库 checkpoint、中止-检查点）修复后独立运行（`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`、`-- --test-threads=1 < /dev/null`）均退出 **0 / 0 failed**，记录各用例 passed 计数与 RED→GREEN 对照（旧断言原文与修复后状态）；`cargo check --all-targets` 退出 0、无新增告警（`src/` 零告警）；生产 `cargo build --lib` 后 `nm` 无测试暂停点符号；受影响回归 B00/B01/B02 按 Verification 逐目标独立串行通过。失败含义：任一确定性用例仍 RED/假 GREEN（仅比较两态相同、未断言已提交行可见或中止语义正确）、引入死锁/重入锁/跨库锁、恢复或错误合同回归、行为范围越界、测试弱化或新增告警。
- Additional verification: 单文件 `Database::commit`、CTAS、ALTER TABLE 三生产提交入口与 `TransactionManager::commit` manager-only 路径同根因窗口核对；组提交成功/超时/参与者失败/决议未知/决议前后取消与 `Committed`/`CommittedLocalPending` 结果核对；中止/回滚（单库、多文件参与者、回收触发）并发 checkpoint 崩溃重开一致；`commit_cancellation_test`/`single_writer_guard_test`/`commit_failure_test`/`group_*`/`recovery_*` 目标保持；若新增测试文件或发现其它受影响目标按 M19 重算批次并记录覆盖对账；不取仓库级全量锁、不运行无过滤全量。

**Invariants**

- ISS113 先确定性复现后修复：T7 必须取得行为 RED；静态推断不写成已确认；三类均无 RED 或根因与 design D8 不符、需改格式/恢复协议/公共语义时停止回报 Plan，不虚构修复、不改语义。
- 测试暂停点仅 `#[cfg(test)]` 编译、crate 内可达（`pub(crate)` 或等价），生产构建/公开导出无任何布防入口或停顿面；路径键一次消费、未布防零行为；无身份/指纹/revision/run-id/时间证明字段、无程序化身份/判定层。
- 锁纪律：全局唯一锁序（每库内）`write_gate → session_gate`；进 checkpoint/backup 先取 `session_gate` 者不得在本库持锁期间再取另一库 `session_gate`，取消/回收/终局不反向取锁；std Mutex 短临界区不跨 `.await`（M13）；已持锁 abort/回收显式使用无重入变体，无死锁/忙等/活锁。
- 提交与组终局：提交成功仅在 `CommitTxn` 持久确认、版本提交标记、活跃移除与 `tx_versions` 清理完成后报告；`CommitOutcomeUnknown`/`CommittedLocalFinalizationFailed`/已知失败本地清理/`CommittedLocalPending`/`PendingTransactionGroups`/`CloseFailed` 错误合同与 `sqlstate: None` 保持；组决议持久即终局，决议前取消/失败 unwind 无决议，决议后不清除/中止已提交成员；主库 pending 只在全员本地提交完成/确认持久终态后注销，失败/未收敛保留；`GroupDecision` 恢复判定与 `GroupPrepare` 记录保留。
- 中止/恢复：`abort_by_id` 序列化后 `AbortTxn`/页 tombstone/索引还原/活跃清理与 checkpoint 互斥；中止清理失败保留活跃/闸门与重试；恢复仍按 WAL 分类优先规则（`committed_tx_ids` 权威、`backfill_committed_headers`、`query_group_decision`，不让 `AbortTxn` 覆盖 `CommitTxn`）；不修改页/WAL/文件/位点格式、隔离/快照/毒化、写闸门分派/错误面与公开 API（除 D5）。
- 兼容与纪律：既有 RR/RC/Serializable、组协议、checkpoint/close/backup、只读/内存 WAL 通道语义保持；无新依赖/feature/身份证明机制/判定层/专用脚本/`evidence/`；只改 change 范围与测试，M13/M19/M20/M22/M23/M24；项目级 docs/milestones/modules/M/I/R/SNAPSHOT/Issue/README/Runbook、`formal/`/Lean/主仓库不动；既有测试断言不弱化。

**Acceptance**

- A1（R7；S10；ISS113 复现与测试支撑）：T7 建立单文件提交-检查点、组决议/参与者失败-主库 checkpoint、中止-检查点三类确定性行为用例与复用/扩展的 `#[cfg(test)] pub(crate)` 测试暂停点（生产构建不可达）；旧代码在目标行为断言上出现真实 RED 并记录失败用例/断言原文（若某类基线已有保护说明机制；三类均无 RED 按停止回报 Plan，不虚构根因）；测试无 sleep/墙钟/固定轮次判据。
- A2（R7；S10/S11/S12）：T8 修复后三类交错在并发 checkpoint 与崩溃重开下均 GREEN：单文件已提交写入可见且页提交标记/恢复依据保留；组提交主库 `GroupDecision` 未在全员确认前被截断，失败/未收敛保留主库与失败成员 pending，`Committed`/`CommittedLocalPending`/恢复 promote 语义正确且 `checkpoint`/`close`/`backup` 未决组错误合同保持；中止/回滚与 checkpoint 序列化，重开后中止写不可见、既有行/索引一致、后续写读正常；`session_gate` 覆盖、无重入/无跨库嵌套、锁序与无死锁满足；既有提交/错误/恢复/隔离/写闸门/公开面合同不回归。
- A3（R8）：`cargo check --all-targets` 退出 0 且 `src/` 零告警、无新增告警；受影响回归按 M19 B00/B01/B02 逐目标独立 `-- --test-threads=1 < /dev/null` 串行全通过并记录计数；生产 `nm` 无测试暂停点符号；无格式/位点/恢复分类/隔离/公开 API/依赖变更，无身份证明机制/判定层/脚本/`evidence/`；`tests/*.rs` 数量实测并按规则重算批次（最终全量门留 Iteration 004 / T10）。

**Verification**

- 任务内判据：T7/T8 的确定性用例（优先 lib 内联，按过滤或单目标独立调用，`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2` 且 `-- --test-threads=1 < /dev/null`）逐用例独立运行；断言只看真实可观察状态——查询/索引行结果、后续写读结果、活跃集/`tx_versions`、WAL 记录（`CommitTxn`/`AbortTxn`/`GroupDecision`/`GroupPrepare`）、`PendingTransactionGroups`/`CommittedLocalPending` 结果与错误文本、崩溃式重开行（`wal.shutdown()` + drop，不 `close`）；等待锚点仅暂停门 `reached()`/可观察状态/确定性单线程调度，不使用 sleep/墙钟/固定轮次/固定种子作为行为判据。
- 受影响回归集（本 Iteration 收尾，默认档，不取仓库级全量锁；M19 逐目标独立、批间严格串行、每批一次独立 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test … -- --test-threads=1 < /dev/null` 调用；当前 N=206，若新增测试文件或影响其它目标按实际 `ls tests/*.rs` 重算并记录覆盖对账）：
  - B00（1 目标）：`cargo test --lib --bins -- --test-threads=1 < /dev/null`（含 T7/T8 内联确定性用例与既有 `commit_window::tests`）；
  - B01（12 目标）：`commit_cancellation_test`、`commit_failure_test`、`group_commit_protocol_test`、`group_statement_matrix_test`、`group_recovery_test`、`group_tx_session_test`、`recovery_committed_tombstone_test`、`recovery_unfinished_transaction_test`、`recovery_test`、`recovery_e2e_test`、`recovery_wal_convergence_test`、`checkpoint_test`；
  - B02（9 目标）：`checkpoint_skip_test`、`checkpoint_command_test`、`checkpoint_redo_reduction_test`、`wal_buffer_test`、`wal_auto_checkpoint_test`、`explicit_tx_test`、`statement_cancellation_test`、`default_isolation_test`、`single_writer_guard_test`；
  - 每批/每目标退出码 0 且 `failed 0` 才通过；不运行无过滤全量、不取仓库级全量锁（最终全量档留 Iteration 004 / T10 在最终树冻结后持 `<git-common-dir>/full-test.lock` 执行）。
- 端到端/真实入口判定：三类 ISS113 场景必须经真实 `Database::commit`/`rollback`/`checkpoint`（组经 `Database::commit` 多文件显式事务或既有组协调者真实入口）与崩溃式重开验证用户可见行/索引/错误/恢复结果，不得只断言内部锁/计数器；只有真实入口无法断言的内部状态（如门 `reached()`、活跃集/`tx_versions`、WAL 记录）作辅助证据。
- 生产不可达核对：`cargo build --lib` 退出 0；`nm -C --defined-only target/debug/librtsql.rlib` 不出现 `rtsql::transaction::commit_window`、`arm_*`、`pause_*` 及本 Cycle 新增 checkpoint/abort 暂停点符号；源码中所有暂停点调用点均位于 `#[cfg(test)]` 或仅测试编译路径。
- Persisted Evidence：省略（none；命令、实际结果、RED/GREEN 断言原文与修改文件/符号写入 Act Response；本 Cycle 不创建 `evidence/`）。

**Gate 2 Readiness**

PASS（无 BLOCKED，无 SKIPPED）。审批来源：派发 goal 注入声明本次 goal 指令构成用户批准检查点的批准；本 Cycle 为 Iteration 002 accepted 后按既有 Iteration Map 展开的当前 Iteration 003（T7/T8 已在 `tasks.md`/design 规划）；范围与 proposal R7/R8、design D8/D3/D6/D9 一致，未扩大 goal 范围；ISS113 仍按「待确认/未复现」进入 T7，不预设根因；design D8 已记录前期 backend+testing 专家选择的修复形态，本轮核对当前 HEAD 源码确认仍适用、无新的需重新选型的领域分叉，不触发新 M24 咨询；跨库 `session_gate` 禁嵌套/已持锁 abort 变体属既有唯一锁序不变量的直接推论并写入 Invariants。Step 7 自检：无 TBD/TODO；无未批准需求裁剪；tasks/design/当前 Cycle 一致；Current-State Evidence 来自 HEAD `437d15da65` 源码实读与前序 accepted Review；T7/T8 Task Definition 含 Targets/Current/Required/Preserve/Forbidden/Test/Additional verification；调用者、影响范围与测试入口已定位；Iteration Plan 覆盖 T7/T8 且平衡审计已记录；本 Plan Context 自包含，Act 无需回读前序 Cycle/全局 M；无调整类两案待选；非实质未知项留在 Risks and Notes；验证直接观察目标行为且无身份证明机制/判定层；Lean 义务 None。

**Requirements Traceability Matrix**

| Requirement | Task | Test |
|---|---|---|
| R7（ISS113 三类并发窗口确定性复现与测试支撑） | T7 | 单文件提交-检查点双门确定性用例、组决议/参与者失败-主库 checkpoint 用例、中止-检查点用例（lib 内联或新增目标，`--test-threads=1 < /dev/null`）；生产 `nm` 无暂停点符号；`cargo check --all-targets`；B00/B01/B02 受影响回归 |
| R7（ISS113 根因修复：session_gate 终局覆盖 / 组 pending 保留 / 中止序列化） | T8（依赖 T7） | T7 三类用例 RED→GREEN；`cargo check --all-targets`；`nm` 无测试暂停点符号；B00（含内联）/B01（12 目标）/B02（9 目标）逐目标独立串行全通过；既有 `commit_cancellation_test`/`single_writer_guard_test`/`commit_failure_test`/`group_*`/`recovery_*` 保持 |
| R8（兼容/受影响回归/无格式与依赖变更） | T7, T8（最终全量由 Iteration 004 T10 承接） | `cargo check --all-targets`；B00/B01/B02 各批 0 failed；`ls tests/*.rs` 实际计数与 M19 批次重算；无格式/恢复分类/隔离/写闸门/公开 API/依赖越界、无身份证明机制/判定层/脚本/`evidence/`；最终 M19 全量留 T10 |

**Risks and Notes**

- ISS113 尚未复现：T7 必须在旧代码得到真实行为 RED；若基线通过则记录保护机制并交 Plan/停止，不虚构根因或为「修复」改语义；若需改 WAL 帧/记录/checkpoint 位点格式、恢复分类优先规则或跨模块公共语义，停止回报 Plan（并按 M24 重新咨询）。
- `session_gate` 覆盖扩大（提交终局 + 中止/回滚）会延长 checkpoint/backup 等待时长但以正确性优先；必须避免 tokio Mutex 重入（checkpoint/backup 持锁区回收用已持锁 abort 变体）与跨库嵌套（`reclaim_peer_abandoned` 不在持本库 `session_gate` 时取关联库 `session_gate`）；保持 `write_gate → session_gate` 且恢复/回收触发点先回收再取写闸门；若出现死锁/锁序冲突按停止条件回报，不通过 sleep/超时掩盖。
- 组提交固定 5s 收敛等待在生产路径保留（现有 S10 夹具形态，不新增配置）；T7/T8 测试不得以墙钟判据判定，组用例若因超时导致不稳定须按 M19/停止条件复核，不改 `CommittedLocalPending` 合同或提前注销 pending。
- 新增测试文件会使 `tests/*.rs` 数量与 T10 批次基数变化：优先内联到 `src/` `#[cfg(test)]`；如新增/改动测试目标，按 M19 重算 `B=ceil(N/12)`（前 `B×12−N` 批 11 目标、其余 12 目标，加 `--lib --bins` 一批）并在 Act Response/Review 记录覆盖对账；不运行无过滤全量、不取仓库级全量锁。
- 非实质未知项（留给 Act 实现选择，不改变外部语义/Acceptance）：测试支撑放在 `commit_window.rs` 还是同型 `#[cfg(test)] pub(crate)` 模块、内部已持锁 abort 变体的命名/参数形态、组完成协调原语（oneshot/Notify/共享状态）形态、测试文件放置与 helper 拆分；均不得引入公开 API/新依赖/身份证明机制/判定层，不得放宽锁序、错误语义、恢复合同或既有测试断言。
- 沿用既有未失效结论：Iteration 002 accepted（B00 lib 663/0/1 + bins 0/0/0、B01 148/0/0、B02 123/0/0、N=206、`cargo check --all-targets` 退出 0）；Iteration 000/005 accepted 验证与恢复合同；T7/T8 最终受影响回归仅运行本 Cycle 范围，最终全量门由 Iteration 004/T10 在最终树冻结后承担；若范围外实质缺陷按 M20/M23 停止并报告，不自行扩范围。

## Act Response

- Status: reported

### 实际改动

完成 T7（ISS113 三类静态交错的确定性复现与测试支撑）与 T8（提交终局/组 pending/中止序列化根因修复）。

- `src/transaction/commit_window.rs`
  - 复用并扩展现有 `#[cfg(test)] pub(crate) mod commit_window` 机制：新增 `AFTER_SESSION_GATE`（`arm_checkpoint_after_session_gate` / `pause_after_session_gate`）与 `ABORT_AFTER_WAL`（`arm_abort_after_wal` / `pause_abort_after_wal`）两个按 WAL 路径键限定、一次消费、未布防零行为、`AtomicBool reached` + `Notify release` 的暂停点；无身份/指纹/revision/run-id 字段；接口全部 `pub(crate)`，模块仅 `#[cfg(test)]` 编译。
  - 新增三个确定性用例（`#[tokio::test]`，独立 `TempDir`/文件库，单线程调度；等待只以暂停门 `reached()`、oneshot task-started 锚点或可观察状态驱动，超时仅作夹具防死锁报错；无 sleep/墙钟/固定轮次/固定种子判据；崩溃形态为 `wal.shutdown()` + drop，不 `close`）：
    - `commit_checkpoint_window_preserves_committed_row_after_crash`（单文件提交-检查点双门分支）；
    - `group_decision_survives_primary_checkpoint_when_participant_commit_fails`（组提交决议/参与者 `IoFailPoint::WalFsync` 失败 + 主库 checkpoint 截断决议）；
    - `abort_checkpoint_window_preserves_seed_row_after_crash`（中止 `AbortTxn` 入队后与清理页/索引之间的并发 checkpoint）。
- `src/database.rs`
  - `checkpoint_under_session_gate` 在取得 `session_gate` 后首行挂 `#[cfg(test)] pause_after_session_gate`（生产构建不编译）。
  - 新增 `reclaim_own_abandoned_locked` / `reclaim_implicit_tx_locked` / `reclaim_deferred_participants` 与 `has_pending_group`：checkpoint/backup 已持本库 `session_gate` 时用已持锁 abort 变体清理本库被放弃事务；参与库事务不在持本库锁时取参与库锁，统一延迟到释放本库 `session_gate` 后经公共 `abort_by_id` 清理（失败登记参与库自身可重试回收）；`reclaim_peer_abandoned` 同样移到解锁后执行。
  - `checkpoint_under_session_gate` / `backup_to` 接入上述已持锁回收与解锁后延迟清理/关联库回收；`backup_to` 在恢复 WAL 循环并释放 `write_gate` 后执行延迟清理；九步/位点/错误面保持不变。
  - 新增 `wait_group_members_resolved_for_group`：组提交收敛等待除成员活跃集清空外还要求主库该组 pending 登记已注销；`commit_with_participants` 传入 `commit_group` 返回的 `group_id`；旧 `wait_group_members_resolved` 保留为 `#[cfg(test)]` 单测包装。
- `src/transaction/manager.rs`
  - `commit_terminal_owned`：`session_gate_owned` 覆盖终局任务全程（`prepared.wait` 持久等待 → `pause_after_durable` → `finish_commit_terminal` 的 `commit_mark_versions` / `finish_committed_cleanup` → `release_terminal_if_cleared` 终局写闸门释放），在结果回传前释放；sticky 失败与入队失败分支同样在持锁下执行本地清理/未知分类后才释放。
  - `commit_with_tables`（manager-only 兼容入口）：`session_gate` 保持到失败清理、持久等待、版本提交标记与 `finish_committed_cleanup` 全部完成。
  - `abort_by_id` 改为取得本库 owned `session_gate` 后执行；新增 `pub(crate) abort_by_id_locked` 承载既有阶段拒绝、`AbortTxn` 追加 + `ABORT_AFTER_WAL` 暂停、`abort_cleanup_versions`、活跃移除与 `tx_versions` 清理（已持锁 checkpoint/backup 回收路径不再重入 tokio Mutex）。
- `src/transaction/group.rs`
  - `commit_member(member, group_id, is_primary) -> bool`：在成员自身 `session_gate` 下执行 `CommitTxn` 入队/等待持久 → `commit_mark_versions` → `commit_by_id`/活跃移除 → 终局写闸门释放 → 非主成员自身 pending 组登记注销；任一阶段失败保留该成员自己 pending 并返回 `false`。
  - 决议后分离任务逐成员驱动；仅当全员 `commit_member` 成功时由协调者注销主库 pending 登记；任一成员失败/未知/未收敛保留主库 pending（失败成员 pending 同时保留），既有 `GroupDecision` 持久即终局、决议前 unwind、决议写盘未知不 unwind/不中止、`CommittedLocalPending` 与恢复 promote 合同不变。
- 本 Cycle 文件（Act Response）。未修改 `tests/*.rs`（测试文件数保持 206）；未创建 `evidence/`、未改 WAL/页/文件/位点格式、恢复分类优先规则、隔离/快照/毒化语义、写闸门分派/`DatabaseLocked` 错误面或公开 API；未新增依赖/feature/`println!`/`eprintln!`/脚本/身份证明机制/判定层；未触碰项目级 docs/milestones/modules/M/I/R/SNAPSHOT/Issue/README/Runbook、`formal/`/Lean 或主仓库工作区。

### 与计划的偏差

- 三类确定性用例全部内联在 `src/transaction/commit_window.rs` 的 `#[cfg(test)] mod tests`（未新增集成测试文件，优先内联方案），`tests/*.rs` 保持 206，T10 批次分配不变。
- 组提交用例夹具初版未在建立表后写入种子行，首次 checkpoint 走零工作早退未创建 `.checkpoint` 位点文件导致夹具断言前 `read(site)` 找不到文件；修正夹具为两库各写入并提交一行种子后再 checkpoint（断言与行为语义不变，随后取得真实 RED）。
- `commit_member` 返回完成布尔、协调者在 `tokio::spawn` 循环结束后统一注销主库 pending，未引入额外 oneshot/Notify 协调原语；`wait_group_members_resolved` 以 `#[cfg(test)]` 包装保留既有单测签名，生产使用带 `group_id` 的新内部函数。
- checkpoint/backup 已持锁回收中，参与库与关联库的清理延迟到释放本库 `session_gate` 之后执行（避免跨库嵌套持锁）；参与库 abort 失败改为登记到参与库自身 abandoned（可重试）并在解锁后向上返回首个错误；主库 checkpoint/backup 结果优先级保持（结算错误优先返回）。
- 未出现新的需 M24 专家裁定的领域分叉；沿用 design D8/D3 与 Cycle Invariants 的修复形态（session_gate 终局覆盖、主库 pending 保留至全员终局、已持锁 abort 变体 + 解锁后跨库回收），未重新咨询专家。

### 自检

- Gate 3 任务级 Review（T7 与 T8 各自验证通过后）：需求符合 R7/R8、D8/D3/D6/D9；`Targets`/`Required behavior`/`Preserve`/`Forbidden` 逐项核对；无 Critical/Important 遗留。
  - T7：三类交错均取得真实行为 RED（见验证节，失败点均为查询行/重开可见性断言而非夹具/编译/门未命中），RED 后按确认根因修复；新增暂停点全部 `#[cfg(test)]` + `pub(crate)`，路径键/一次消费/未布防零行为/无身份字段；测试断言只看运行期行/索引/返回结果/错误合同与崩溃重开行，WAL/活跃集/门仅辅助；未以任何静态推断替代 RED。
  - T8：单文件提交终局与 manager-only 路径持有 `session_gate` 至版本标记/活跃移除/账目清理/终局写闸门释放完成；组提交成员本地提交持自身 `session_gate`，主库 pending 保留至全员本地完成，失败/未知/未收敛保留且 `commit_with_participants` 返回 `Committed` 前已注销；中止/回滚在 `session_gate` 下序列化，checkpoint/backup 已持锁区用 `abort_by_id_locked`，参与者/peer 解锁后清理；锁序保持 `write_gate → session_gate`，无同库重入/跨库嵌套持 `session_gate`。
  - M13：无 `std::sync::Mutex` 跨 `.await` 持有；新增/持有锁均为 tokio Mutex/RwLock 或短同步临界区；M22：无新增直写出口；M19：所有测试调用逐目标独立、`--test-threads=1 < /dev/null`、批间串行、无默认并行度、无无过滤全量、未取仓库级全量锁（最终全量留 Iteration 004 / T10）。
  - 既有断言未弱化/删除；公开面、错误文案/SQLSTATE、`Snapshot::is_visible`、WAL/恢复格式与分类优先规则、`PendingTransactionGroups`/`CloseFailed`/`CommittedLocalPending` 合同保持。
- 已知非阻塞问题（既有测试时序敏感，无产品语义失败、未修改测试）：`transaction::row_lock::tests::test_row_lock_concurrent_same_row` 依赖 40ms 墙钟下界，B00 首跑一次失败、复核通过；`tests/statement_cancellation_test.rs::timeout_in_explicit_tx_is_not_a_rollback` 使用 20ms 取消窗口，较慢/冷缓存运行时可能在源行物化阶段就超时导致锚点观察失败（已在既有 ISS106 测试清单内），多次首跑失败后经基线与当前树单用例对比确认非本 Cycle 语义回归，预热后整目标复核 9/0/0 通过；未改测试断言。

### 验证

环境：Linux x86_64；全部 cargo 调用 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`，测试均 `-- --test-threads=1 < /dev/null`、逐目标独立调用、批间严格串行；本 Cycle 未取仓库级全量锁（最终全量留 Iteration 004 / T10）。

- T7 RED（基线 HEAD `b96aa85` + 仅 T7 测试支撑；三类均退出 **101**，失败点均为行为断言）：
  1. 单文件提交-检查点：`cargo test --lib commit_checkpoint_window_preserves_committed_row_after_crash -- --test-threads=1 < /dev/null` → `0 passed; 1 failed; 666 filtered out`，`panicked at src/transaction/commit_window.rs:827:9: assertion left == right failed: committed row must survive concurrent checkpoint crash reopen`（`left: []`, `right: [[Int(1)]]`）。复现条件：`CommitTxn` 持久后在 `AFTER_DURABLE` 停住（旧实现已释放 `session_gate`），并发 `checkpoint()` 在 `AFTER_SESSION_GATE` 停住确认进入持锁区，先完成 checkpoint 截断再放行提交，崩溃重开后已提交行不可见。与 Cycle 预期一致（单文件提交-检查点窗口可达）。
  2. 组决议-主库 checkpoint：`cargo test --lib group_decision_survives_primary_checkpoint_when_participant_commit_fails -- --test-threads=1 < /dev/null` → `0 passed; 1 failed; 666 filtered out`，`panicked at src/transaction/commit_window.rs:922:9: assertion left == right failed: participant row must be promoted via persisted GroupDecision after crash reopen; primary checkpoint result was Ok(())`（`left: []`, `right: [[String("z")]]`）。复现条件：`arm_group_prepare_window` 后对参与者注入 `IoFailPoint::WalFsync`，主库 `commit` 返回 `CommittedLocalPending { unresolved_tx_ids: [part_tx] }` 且主成员本地收敛；旧实现主库 `commit_member` 已注销主库 pending，主库 `checkpoint()` 成功截断包含 `GroupDecision(commit)` 的 WAL；崩溃重开参与者按无决议中性化丢行。与 Cycle 预期一致（主库 checkpoint 截断决议可达）。
  3. 中止-检查点：`cargo test --lib abort_checkpoint_window_preserves_seed_row_after_crash -- --test-threads=1 < /dev/null` → `0 passed; 1 failed; 666 filtered out`，`panicked at src/transaction/commit_window.rs:1019:9: assertion left == right failed: aborted writes must not survive: only the committed seed row remains`（`left: []`, `right: [[Int(1), Int(10)]]`）。复现条件：显式事务删种子行并插入新行，`rollback` 追加 `AbortTxn` 后停在 `ABORT_AFTER_WAL`；旧实现未持 `session_gate`，并发 checkpoint 在 `AFTER_SESSION_GATE` 停住并完成刷盘/截断，释放后中止只改内存脏页；崩溃重开丢种子行。与 Cycle 预期一致（中止-检查点窗口可达）。
- T8 GREEN（修复后逐用例独立运行，均退出 **0**）：上述三个用例各 `1 passed; 0 failed; 0 ignored; 666 filtered out`（单文件 0.04s、组 5.07s、中止 0.06s）；断言逐字保留，旧 RED 断言转为通过。
- `cargo check --all-targets` 退出 **0**：仅既有告警（`.cargo/config` 弃用提示、未修改 `tests/wal_pair_integrity_test.rs::open_ok` dead_code、未修改 `tests/caller_operation_test.rs` 的 `Write`/`Child` 未用导入）；`src/` 零告警、无新增告警。
- 生产不可达核对：`cargo build --lib` 退出 **0**；`nm -C --defined-only target/debug/librtsql.rlib | grep -E 'transaction::commit_window|arm_commit_after_durable|arm_commit_before_durable|arm_checkpoint_after_session_gate|arm_abort_after_wal|pause_after_session_gate|pause_abort_after_wal|pause_after_durable|pause_before_durable'` 无匹配（输出 `(no matching symbols)`）；源码核对 `pause_after_session_gate`、`pause_abort_after_wal` 调用分别位于 `src/database.rs:2168` 与 `src/transaction/manager.rs:736` 的 `#[cfg(test)]` 条件块内，`commit_window` 模块声明为 `#[cfg(test)] pub(crate) mod`，其余 `pause_*` 调用亦均有 `#[cfg(test)]` 守卫。
- M19 受影响回归（最终代码；`ls tests/*.rs | wc -l` = **206**，无新增/删除测试文件）：
  - B00（1 目标）：`cargo test --lib --bins -- --test-threads=1 < /dev/null`。首跑退出 101：lib `665 passed; 1 failed; 1 ignored`（失败为既有 `transaction::row_lock::tests::test_row_lock_concurrent_same_row` 的 40ms 时间下界断言）；复核退出 **0**：lib **666 passed; 0 failed; 1 ignored**，bins **0 passed; 0 failed; 0 ignored**（基线 663 + 本 Cycle 新增 3 用例）。
  - B01（12 目标，逐目标独立调用均退出 **0**，`-- --test-threads=1 < /dev/null`）：`commit_cancellation_test` 1/0/0、`commit_failure_test` 9/0/0、`group_commit_protocol_test` 10/0/0、`group_statement_matrix_test` 7/0/0、`group_recovery_test` 6/0/0、`group_tx_session_test` 9/0/0、`recovery_committed_tombstone_test` 25/0/0、`recovery_unfinished_transaction_test` 8/0/0、`recovery_test` 3/0/0、`recovery_e2e_test` 6/0/0、`recovery_wal_convergence_test` 5/0/0、`checkpoint_test` 2/0/0；合计 **91 passed; 0 failed; 0 ignored**。
  - B02（9 目标，逐目标独立调用）：`checkpoint_skip_test` 6/0/0、`checkpoint_command_test` 6/0/0、`checkpoint_redo_reduction_test` 9/0/0、`wal_buffer_test` 5/0/0、`wal_auto_checkpoint_test` 11/0/0、`explicit_tx_test` 39/0/0、`default_isolation_test` 14/0/0、`single_writer_guard_test` 18/0/0 均退出 **0**；`statement_cancellation_test` 首跑退出 101（`8 passed; 1 failed`，失败为既有 20ms 窗口用例 `timeout_in_explicit_tx_is_not_a_rollback` 的夹具锚点观察；已按验证规则复核并做基线与当前树单用例对比诊断，测试文件未改动），复核退出 **0**：**9 passed; 0 failed; 0 ignored**；B02 最终合计 **117 passed; 0 failed; 0 ignored**，全部目标退出 0。
  - 追加（本 Cycle 修改 `backup_to` 停写窗口/回收，按 Additional verification 增补受影响目标）：`backup_test` **7 passed; 0 failed; 0 ignored**，退出 **0**。
  - 覆盖对账：B00 + B01(12 目标) + B02(9 目标) 与 Cycle 清单逐一对应，无遗漏/无重复；全部退出 0 且 0 failed；未运行无过滤全量、未取仓库级全量锁。
- 测试基数与 T10 批次重算：`ls tests/*.rs | wc -l` 实测 **206**（未新增/删除测试文件）⇒ `B=ceil(206/12)=18` 个文件批（前 10 批各 11 个、后 8 批各 12 个）+ 1 批 `--lib --bins` = **19 批**，与 `tasks.md` Iteration 004 / T10 现有记录一致，无需修改 `tasks.md`。
- Persisted Evidence：None（本 Cycle 未设 required，未创建 `evidence/`；RED/GREEN 断言原文、命令与计数已写入本 Act Response）。

### Experience Candidates

None（未发现当前 change 范围外新的、有证据的实质产品缺陷；验证中遇到的既有时间敏感测试现象分别属于既有测试形态/既有 ISS106 已登记范围，不登记新候选）。

### 未解决问题

无阻塞项、无未决用户决定；未命中停止条件。ISS113 的原「待确认、未复现」状态已由本轮三类确定性 RED 证伪为已复现缺陷并完成修复，Issue 条目由 Recorder 按用户指令在合入后关闭，本轮未改 Issue；既有测试时序敏感现象见自检记录。等待 Plan Review。

## Plan Review

- Review Result: accepted

**Findings**

- 独立复核确认 T7 三类确定性用例在修复前代码（基线 `b96aa85` 三源码文件 + T7 测试支撑与暂停钩子，保留 `src/transaction/commit_window.rs` 与断言逐字不变）上均在行为断言处真实 RED，退出码 101，失败原文与 Act 报告一致：
  - 单文件提交-检查点：`assertion left == right failed: committed row must survive concurrent checkpoint crash reopen`（`left: []`, `right: [[Int(1)]]`）；
  - 组决议-主库 checkpoint：`assertion left == right failed: participant row must be promoted via persisted GroupDecision after crash reopen; primary checkpoint result was Ok(())`（`left: []`, `right: [[String("z")]]`）；
  - 中止-检查点：`assertion left == right failed: aborted writes must not survive: only the committed seed row remains`（`left: []`, `right: [[Int(1), Int(10)]]`）。
  敏感性核对后按 `git checkout HEAD -- src/...` 恢复，`git status --short` 与 `git diff` 均为空（HEAD `63930b5`）。
- 断言指向用户可见结果：三类用例分别断言运行期与崩溃式重开后的行/索引可见性、`Database::commit` 的 `CommittedLocalPending` 结构化结果、`Database::checkpoint` 的 `PendingTransactionGroups` 与 WAL/位点字节不变；暂停门 `reached()` 仅作确定性调度锚点，不作行为判据；无 sleep/墙钟/固定轮次/固定种子判据。
- T8 与 design D8 逐项符合：
  1. 单文件提交：`commit_terminal_owned` 的 owned `session_gate` 从入队前持有至 `finish_commit_terminal`（`commit_mark_versions`/`finish_committed_cleanup`）与 `release_terminal_if_cleared` 之后，再释放并回传结果；`commit_with_tables` 同型覆盖失败清理、持久等待、版本标记与清理。覆盖范围恰好为提交点→本地终局，未扩到其它路径。
  2. 组提交：`commit_member` 在成员自身 `session_gate` 下完成等待持久→`commit_mark_versions`→`commit_by_id`→终局写闸门释放→非主成员自身 pending 注销；主库 pending 仅由协调者在全员 `commit_member` 返回成功后注销，任一成员失败/未知/未收敛保留主库与失败成员 pending；`wait_group_members_resolved_for_group` 仅在 `all_out && !has_pending_group(group_id)` 时返回 `Resolved`，超时仍返回 `CommittedLocalPending { unresolved_tx_ids }`。
  3. 中止/回滚：`abort_by_id` 取得本库 owned `session_gate` 后走 `abort_by_id_locked`；`checkpoint_under_session_gate`/`backup_to` 已持锁区经 `reclaim_own_abandoned_locked`→`reclaim_implicit_tx_locked`→`abort_by_id_locked`，无 tokio Mutex 重入；参与库事务收集为延迟清单、在释放本库 `session_gate` 后由 `reclaim_deferred_participants` 取参与库自身 `session_gate` 清理（失败登记参与库自身 abandoned），`reclaim_peer_abandoned` 同样在解锁后调用；`backup_to` 先 `drop(_write_gate)` 再延迟清理。核对全部 `abort_by_id` 调用点（`Database::rollback`、`abort_member`/`unwind_members`、`reclaim_implicit_tx`、`reclaim_in_tx_participants`、`reclaim_deferred_participants`、`TransactionManager::abort`、单测）均未在持锁上下文调用；锁序保持 `write_gate → session_gate`，无跨库嵌套持锁。
  4. M13：新增/持有的锁均为 tokio Mutex（owned guard）或短同步临界区，无 `std::sync::Mutex` 跨 `.await`；`has_pending_group`/`release_terminal_write_gates` 等同步锁均为短临界区。
- 生产不可达性：`cargo build --lib` 退出 0；`nm -C --defined-only target/debug/librtsql.rlib` 匹配 `rtsql::transaction::commit_window|arm_commit_after_durable|arm_commit_before_durable|arm_checkpoint_after_session_gate|arm_abort_after_wal|pause_after_session_gate|pause_abort_after_wal|pause_after_durable|pause_before_durable|AFTER_SESSION_GATE|ABORT_AFTER_WAL` 为 0 条（无匹配符号）；`commit_window` 仍为 `#[cfg(test)] pub(crate) mod commit_window`，`pause_after_session_gate`/`pause_abort_after_wal`/`pause_after_durable`/`pause_before_durable` 全部调用点均有 `#[cfg(test)]` 守卫。
- 两个时序用例归属（独立复核，非本改动回归）：基线 `b96aa85` 与当前树 `63930b5` 各 10 次独立串行运行（首跑含构建后冷启动）：`transaction::row_lock::tests::test_row_lock_concurrent_same_row` 基线 10 passed / 0 failed、当前树 10 passed / 0 failed；`tests/statement_cancellation_test.rs::timeout_in_explicit_tx_is_not_a_rollback` 基线 10 passed / 0 failed、当前树 10 passed / 0 failed。未观察到当前树失败率高于基线；`row_lock` 用例不触及 `Database`/`session_gate`（纯 `RowLockTable` + 50ms/10ms sleep + `elapsed >= 40ms` 断言），`statement_cancellation` 的 20ms 取消窗口覆盖 `execute_in_tx` 执行段（无 commit/abort/checkpoint），T8 未修改该路径；二者属既有固定 sleep/墙钟夹具形态，落在 ISS106（MS72 Consumes）范围，本 Cycle 不修、记录归属。Act 报告的冷启动首跑失败在本次独立 B00/B02 首跑中未复现（B00 首跑 666/0/1、`statement_cancellation_test` 首跑 9/0/0）。
- 回归覆盖充分性：T8 改变 `session_gate` 持有期、组 pending 保留与中止序列化，除 Cycle 既有 B00/B01/B02 与 `backup_test` 外，下列目标经过受影响真实入口，Plan 判定应纳入本 Iteration 受影响回归并已实际复跑（B03 补充批，见 Evidence）：`serializable_isolation_test`、`default_concurrency_test`、`caller_operation_tx_test`、`cross_db_dml_test`、`tx_statement_test`、`ctas_test`、`alter_table_test`、`session_lifecycle_test`、`wal_pair_integrity_test` 与 `backup_test`。Cycle Plan Context 交接后不可改写，补列记录于本 Plan Review 与 change `tasks.md` Iteration 003 状态行。
- Minor（非阻塞，不要求返工）：`reclaim_own_abandoned` / `reclaim_own_abandoned_locked` 与 `reclaim_in_tx_participants` / `reclaim_deferred_participants` 存在同型的 drain/abort/requeue 循环重复；属局部结构，不影响 Acceptance，记录供后续整理。
- 偏差原因：Act 的测试夹具种子行修正、`commit_member` 返回 bool、参与库延迟清理与失败登记参与库自身 abandoned、`wait_group_members_resolved` 保留 `#[cfg(test)]` 包装均属 Plan Context 非实质实现选择范围（Risks and Notes 已允许），非 Plan 遗漏/错误或 Act 越界。无范围外实质缺陷，无 Issue 候选。

**Evidence**

- 独立复核命令与结果（全部 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`，测试均 `-- --test-threads=1 < /dev/null`，逐目标独立、批间串行；未运行无过滤全量、未取仓库级全量锁）：
  - `cargo check --all-targets`：退出 0；仅既有告警（`.cargo/config` 弃用提示、`tests/wal_pair_integrity_test.rs::open_ok` dead_code、`tests/caller_operation_test.rs` 未用导入 `Write`/`Child`）；`src/` 零告警。
  - 敏感性核对（基线 `b96aa85` 三源码文件 + T7 两暂停钩子 + 当前 `commit_window.rs`）：三个 ISS113 用例均退出 101（断言原文见 Findings），还原后工作区干净。
  - T7/T8 确定性用例单独运行：`commit_checkpoint_window_preserves_committed_row_after_crash` 1/0/0（0.03s）、`group_decision_survives_primary_checkpoint_when_participant_commit_fails` 1/0/0（5.06s）、`abort_checkpoint_window_preserves_seed_row_after_crash` 1/0/0（0.04s），均退出 0。
  - B00：`cargo test --lib --bins -- --test-threads=1 < /dev/null` 退出 0；lib 666 passed / 0 failed / 1 ignored，bins 0 passed / 0 failed / 0 ignored。
  - B01（12 目标，逐目标独立，全部退出 0）：`commit_cancellation_test` 1/0/0、`commit_failure_test` 9/0/0、`group_commit_protocol_test` 10/0/0、`group_statement_matrix_test` 7/0/0、`group_recovery_test` 6/0/0、`group_tx_session_test` 9/0/0、`recovery_committed_tombstone_test` 25/0/0、`recovery_unfinished_transaction_test` 8/0/0、`recovery_test` 3/0/0、`recovery_e2e_test` 6/0/0、`recovery_wal_convergence_test` 5/0/0、`checkpoint_test` 2/0/0；合计 91 passed / 0 failed / 0 ignored。
  - B02（9 目标，逐目标独立，全部退出 0）：`checkpoint_skip_test` 6/0/0、`checkpoint_command_test` 6/0/0、`checkpoint_redo_reduction_test` 9/0/0、`wal_buffer_test` 5/0/0、`wal_auto_checkpoint_test` 11/0/0、`explicit_tx_test` 39/0/0、`statement_cancellation_test` 9/0/0、`default_isolation_test` 14/0/0、`single_writer_guard_test` 18/0/0；合计 117 passed / 0 failed / 0 ignored。
  - B03 补充（10 目标，逐目标独立，全部退出 0）：`serializable_isolation_test` 19/0/0、`default_concurrency_test` 6/0/0、`caller_operation_tx_test` 7/0/0、`cross_db_dml_test` 19/0/0、`tx_statement_test` 21/0/0、`ctas_test` 17/0/0、`alter_table_test` 21/0/0、`session_lifecycle_test` 7/0/0、`wal_pair_integrity_test` 7/0/0、`backup_test` 7/0/0；合计 131 passed / 0 failed / 0 ignored。
  - 时序对比：基线 vs 当前树各 10 次，两用例均 10 passed / 0 failed（详见 Findings）。
  - 生产不可达：`cargo build --lib` 退出 0；`nm -C --defined-only target/debug/librtsql.rlib` 精确匹配 0 条。
  - 范围核对：`git diff --name-only b96aa85..63930b5` = 4 个 src 文件 + 本 Cycle 文件；`tests/`、`Cargo.toml`、`Cargo.lock`、`benches/`、`src/wal`、`src/storage` 零改动；无 `evidence/`；新增仅 `pub(crate)` 内部项（`commit_window` 4 个测试支撑函数、`abort_by_id_locked`），无公开 API 语义变化、无新增 `println!`/`eprintln!`、无身份证明机制/判定层；`ls tests/*.rs | wc -l` = 206 ⇒ T10 `B=ceil(206/12)=18`（前 10 批 11 + 后 8 批 12）+ `--lib --bins` = 19 批一致。
- 沿用：Act Response 的 T7 RED/GREEN 记录、M19 批次命令与计数已由本次独立复跑核实，覆盖范围未变。

**Follow-up Decision**

Acceptance A1/A2/A3 全部满足：T7 三类确定性 RED 在修复前代码真实成立且断言指向用户可见结果；T8 按 design D8 完成三类根因修复，锁序/无重入/无跨库嵌套/生产不可达均成立；受影响回归 B00/B01/B02 与 Plan 补充的 B03 全部 0 failed；无格式/恢复分类/隔离/写闸门分派/公开 API/依赖越界；两个时序用例经基线与当前树各 10 次对比未观察到失败率抬升，归入 ISS106（MS72）记录不改；Minor 仅局部重复结构不阻塞。当前 Iteration 003 完成，展开 Iteration 004。

**Next Cycle**

None

**Next Iteration**

`.agents/changes/2026-12-21-ms70-transaction-durability-cancellation/iterations/004-close-lock-and-delivery/000-initial.md`
