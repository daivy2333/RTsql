# 设计：MS70 事务终局、持久化与取消合同

## 背景

MS69 已合入 master（合并提交 `1bcb203`，当前基点 `8b587c4`），交付了默认 RepeatableRead 真实快照、过期快照写 SQLSTATE `40001`/毒化、auto-commit 写闸门按形状与隔离级别分派（D9：默认 RR/RC 的 DML/CALL 独占、DDL 共享，Serializable 全独占）、组提交成员 `commit_by_id` 清理 `tx_versions`、打开期 tx-id 水位（ISS110）以及恢复期提交标记回填（ISS112）；写闸门在正常成功路径上的终结释放顺序已按 MS69 D3 调整。MS70 在这些基线上处理事务终局、持久化失败、取消、BufferPool 取消安全、事务句柄生命周期、checkpoint/close 可观察结果与 `close` 锁合同，并核对/处置 `Consumes` 中的 8 个 Issue（其中 ISS113 为待确认静态推断）。

## 目标与非目标

**目标**

- 提交成功仅在 WAL `CommitTxn` 确认持久、版本提交标记完成、活跃集移除且 `tx_versions` 清理之后报告；WAL 写盘/fsync 失败向调用方传播，按 design 区分确定未提交、结果未知与已持久但本地最终化失败；WAL 缓冲任何批失败进入粘性失败，不再丢失数据批后允许后续提交成功。
- BufferPool 写盘 future 取消不丢页状态、不卡驱逐；写失败与取消路径的页状态恢复一致。
- 事务句柄只能由当前库活动事务持有；Drop/失败/取消可回收，不残留活跃集、`tx_versions` 与写闸门；`TransactionState` 死状态清理；auto-commit/显式提交的取消按提交点给出与重开恢复一致的终局；ISS102 先补确定性复现。
- 组提交等待超时、checkpoint 遇未决组、WAL shutdown 刷盘失败均有明确可观察结果；显式 `checkpoint`/`close` 成功返回代表真正完成，未决组跳过与 shutdown 失败返回明确错误；组提交决议已持久但本地成员未收敛通过结构化结果暴露；SQL/CLI 消费点显式处理。
- ISS113 静态推断在 MS70 内先做确定性复现（新增受控提交/检查点/中止暂停点，不靠墙钟与多轮调度概率），RED 成立后修复提交-检查点、组决议-参与者、中止-检查点三类同根因窗口；不以未复现写成已确认，也不静默略过。
- `close` 文件锁合同与中英文 README、RustDoc、测试一致（选文档对齐，见 D7）。
- 既有 RR/RC/Serializable 隔离语义、组提交协议与恢复结论、页/WAL/文件格式与数据不迁移保持；受影响回归按 M19 分批，最终树取仓库级锁完成 M19 分批全量；无身份证明/判定层/专用审计工具；Lean 形式化义务为 `None`。

**非目标**：MS71 显式事务 DDL 合同与 SQLSTATE 分类；MS72 公开门面收窄；MS75 server 会话/TTL 与旧协议退役；并行多写者/跨进程多写者；性能基准（MS78）；页/WAL/文件/站点格式更改或数据迁移；放宽 MS68/MS69 隔离与写闸门分派；把 ISS113 未复现写成已确认；引入新依赖或身份证明机制；编辑项目级产物（milestones、`tasks.md`、SNAPSHOT、模块条目、M/I/R、Issue）——由主分支收尾单元处理；不触碰 Lean change worktree/`formal/` 与主仓库工作区。

## 逐 Issue 当前状态核对（基点 `8b587c4`，静态核对，未运行测试）

| Issue | 当前状态 | 关键证据（当前 worktree 行号） | 本计划处置 |
|---|---|---|---|
| ISS88 显式事务写闸门释放时机 | **部分被 MS69 覆盖；失败/超时/取消路径仍成立** | MS69 D3 后正常成功路径已改：`src/database.rs:1202-1231` 单文件 `commit` 后释放、`:1241-1284` 组在 `wait_group_members_resolved` 后释放、`:1469-1504` `rollback` 在 abort 后释放、`:1334-1374` `reclaim_implicit_tx` 在 abort 尝试后释放、`src/transaction/group.rs:145-179` `abort_member` 在 abort 后释放。剩余缺口：`:1224-1226` commit Err 仍释放闸门而事务可能仍活跃；`wait_group_members_resolved`（`:525-547`）丢超时后仍释放全员闸门；abort cleanup 失败仍释放；commit future 取消跳过后置释放；`commit_dispatch` 顶部 `:1199-1201` doc 注释仍写 MS62 的“先释放再进入提交”陈旧描述；auto-commit 语句级 gate 局部生命周期在取消时提前释放。 | D6、T6：按终局状态绑定释放；失败/超时/取消不提前释放且不泄漏；正常路径与锁序保持 |
| ISS89 BufferPool 写盘取消安全 | **仍成立，未修** | `src/storage/buffer_pool.rs:51-59` `claim_dirty_for_write` 先清 `dirty`/置 `write_in_flight` 再 await；`:169-250` `evict_one` 持 `clock_hand` 写锁跨 `storage.write_page` await；`:259-386` `flush_all`/`flush_pages`/`flush_all_except`/`flush_claimed` 只在 `Err` 返回恢复；future 被丢弃时无恢复、spawn_blocking 写仍继续；`GatedWriteStorage` 等夹具仅覆盖错误路径。 | D4、T3：取消安全的在途写终态管理与同步 `clock_hand`；覆盖取消后状态/字节/驱逐 |
| ISS90 单文件提交 WAL 写盘失败 | **仍成立，未修** | `src/wal/buffer.rs:149-204` `append_commit_and_wait` 恒 `Ok(())`；`:445-543` `flush_locked` 仅给 `result: Some` 的检查等待者写 `write_result`，普通等待者无结果槽；`:391-409` `shutdown` 丢弃 flush 结果；`src/transaction/manager.rs:165-171` 提交用普通等待，失败也继续 `commit_mark_versions`；`src/wal/buffer.rs:770-911` 单测锁定普通等待恒 Ok 与混合批不对称；`src/wal/writer.rs:399-475` 写失败未回滚可能留下残帧，`flush_locked` drain 失败批后丢记录；旧 Issue 引用的 SNAPSHOT 行已不存在（SNAPSHOT 已精简），代码/测试锁定仍在。 | D1、T1：统一 checked 等待；`write_batch` 失败分类/回滚；WAL 粘性失败；提交仅在确认持久后完成；错误分类与 fail-stop |
| ISS92 Transaction 句柄/回收/Drop | **仍成立，未修** | `src/transaction/manager.rs:19-49` `TransactionState`/`Transaction::new` 公开且 `Committed/Aborted` 无赋值点；`src/transaction/snapshot.rs:23-30` `Snapshot::new` 公开；`src/database.rs:1158-1160` `begin` 恒 Ok；`:1172-1200`/`:1469-1504`/`:1518-1545` 只取 `tx.id()` 不校验归属/活跃；无 Drop；失败/取消可残留 active/`tx_versions`/写闸门（`:1224-1226` 释放后残留；内部测试 `:2692-2748` 需手工 `implicit_tx_guard` + reclaim 才能清理 drop 的 tx）；`tests/explicit_tx_test.rs:316,324` 用 `Transaction::new` 伪造句柄测试重复提交。 | D5、T4：owner 绑定校验；私有构造；Drop 同步登记 + 既有触发点回收（显式/参与库）；失败/取消清理；删除死 `TransactionState` |
| ISS93 未决组超时/checkpoint 跳过/shutdown 失败 | **仍成立，未修（MS69 D3 明确留待 MS70）** | `src/database.rs:525-547` `wait_group_members_resolved` `let _ = timeout(5s, ...)` 丢结果；`:1266-1271` 仍 Ok/释放/auto checkpoint；`:1661-1704` `checkpoint_under_session_gate` 在 `:1693-1695` `has_pending_groups` 返回 `Ok(())` 跳过九步；`:1605-1611` `close` 调 checkpoint 后 `wal.shutdown().await` 丢弃结果；`src/wal/buffer.rs:391-409` `shutdown` 返回 `()` 丢弃 `write_result`；锁定旧行为测试：`src/database.rs:2440-2477`、`tests/group_statement_matrix_test.rs:330+`（`s10_post_decision_participant_batch_failure_self_heal`，题目提到的 `s2_window3...` 在该文件不存在，对应 `tests/group_commit_protocol_test.rs:409`）`other.close().await.unwrap()` 断言静默跳过；`backup_to` 已显式拒绝（`:1763-1769`）。 | D2/D3、T2：`shutdown -> Result`；显式 checkpoint/close 未决组返回错误；组等待结果暴露 `CommittedLocalPending`；`GroupDecision` 结果未知不 unwind；更新锁定测试与 503 处 shutdown 调用 |
| ISS94 close 文件锁合同 | **仍成立，未修** | `README.md:383`、`README.zh-CN.md:383` 写 close 释放文件锁；`src/database.rs:1605-1611` `close(&self)` 只 checkpoint + WAL shutdown；`Database` `Clone`（`:279`）；`src/storage/file_storage.rs:56-57,264,366,444-446` 文件锁由 `Arc<File>` 所持 fd 随最后一个引用/drop 释放；`tests/full_table_dml_test.rs:166`、`tests/recovery_tail_persistence_test.rs:139` 注释明确 close 只 checkpoint、flock 随 drop 释放。 | D7、T9：文档对齐（README 两语言 + RustDoc + 回归测试），不冒险显式 unlock 克隆共享 fd |
| ISS102 auto-commit 取消与恢复判定 | **静态路径仍成立，未动态复现；按 Scope 先补确定性复现** | auto-commit DML 叶 `src/pipeline.rs:989-1095`：`implicit_tx_guard`（`:998`）→ `target_db.commit(tx)`（`:1067`）→ 成功 disarm；commit 失败/取消时 guard 武装 Drop 登记 `implicit_transactions`（`src/database.rs:394-425`）。`src/transaction/manager.rs:143-199`：`CommitTxn` 追加与 `append_commit_and_wait` 等待后（`:166-167`）才 `commit_mark_versions`（`:171`）与移除 active（`:174-191`）；取消落在此窗口时 `reclaim_implicit_tx`（`database.rs:1334-1374`）见 active 仍含 tx → `abort_by_id`（`manager.rs:219-249`）写 `AbortTxn`/清理；恢复 `src/wal/recovery.rs:894-958` 令 `committed_tx_ids` 优先、`:1182-1187` `known_uncommitted` 排除 committed、`:1175,2206+` 回填提交标记 → 运行期中止 vs 重开提交相反。更早取消若 `CommitTxn` 已入缓冲但未持久，后台刷盘仍可能持久化它，与运行期中止相反。 | D6、T5：先确定性复现（`commit_window` BEFORE/AFTER_DURABLE 门）再修：提交入队后终局不可取消 + 内部终态状态机 + 回收跳过终态；提交入队前取消正常中止 |
| ISS113 提交-检查点并发窗口 | **待确认（未复现）；当前 master 代码面与登记一致，静态路径仍成立** | `src/transaction/manager.rs:143-199` `session_gate` 仅覆盖 `CommitTxn` 追加/等待（`:155-169`），块结束释放后才 `commit_mark_versions`（`:171`）；`src/database.rs:1661-1704` checkpoint 只取 `session_gate`（`:1667`）；`src/wal/checkpoint.rs:408-505` 步骤 1 LSN（`:433`）、步骤 2 `flush_all`（`:447`）、2.5 仅 `unfinished_tx_ids`（`:470-474`）、7 `rewrite_truncate`（`:493`）；`src/wal/writer.rs:399-475` 批成功后把终结 tx 移出 `unfinished_tx_ids`；同根因静态路径：`src/transaction/group.rs:182-219` `commit_member` / `:240-323` `commit_group` 主库决议（`:290-300`）与主库 pending 注销（`:218`）、`src/transaction/manager.rs:219-249` `abort_by_id` + `Database::rollback`/`abort_member`/回收不取 `session_gate`。MS69 12 轮探测（`recovery_unfinished_transaction_test.rs` 临时用例，已移除）未复现。 | D8、T7/T8：先加测试暂停点做确定性复现（单文件提交-检查点、组决议-参与者失败、中止-检查点），RED 成立后以 `session_gate` 覆盖终局段 + 主库 pending 保留 + 中止序列化修复；若无法复现则停回报 Plan，不冒充已确认 |

**环境与验证现场**：Linux x86_64 WSL2；当前 `tests/*.rs` 实测 204 个文件（`ls tests/ | wc -l` 为 206 含 `fixtures/`、`support/` 两个目录，不是测试目标；任务上下文写的 206 为目录条目数）。规划阶段只做静态核对与只读命令（`git`/`rg`/`sed`/`wc`），未运行任何 `cargo test`/`build`/`clippy`/`bench`；MS69 最终 M19 全量 3186 passed / 0 failed / 3 ignored（18 批，N=204）为既有已接受结论，本计划不重跑。当前工作区在计划前干净，本 change 目录由计划创建。

## 方案选择及前提

专家咨询按 M24：只读 `backend` 专家（Orca dispatch `ctx_19e4193ac0f1` / task `task_962edef3e001`，报告 `/tmp/ms70-expert-backend-report.md`）与只读 `testing` 专家（dispatch `ctx_3a1f08c6ab9e` / task `task_7b47f3e8d97f`，报告 `/tmp/ms70-expert-testing-report.md`）独立回答不同问题；两份报告均为静态阅读推导，未运行测试、未改项目文件。调用方已核对源码行号/测试名与测试数量并采纳如下，临时报告不保存到项目产物。

### D1（采纳 backend 建议）：WAL 写失败分类、统一 checked 等待与粘性失败

- **统一等待语义**：取消普通/检查等待双轨。`WALBuffer` 的记录入队与 waiter 登记在同一 `flush_gate` 临界区原子完成；`append_commit_and_wait` 改为携带记录与等待键的 checked 提交原语（或由 `TransactionManager` 直接使用 `append_and_wait_checked(CommitTxn, tx_id)` 并删除/替换旧的无记录接口），`flush_locked` 对批内每个 waiter 回写 `write_batch` 实际结果后再唤醒；不保留“普通等待恒 Ok”路径。删除/更新锁定旧不对称行为的测试与 bench 调用点。
- **`write_batch` 失败分类与批回滚**：`WalWriter::write_batch` 在锁内记录批前 `base_offset`；写/同步失败时尝试 `set_len(base_offset)` + `sync_all()` 回到批前文件状态。若证明批字节未持久（写前失败或回滚+同步成功）→ 返回确定失败（`WalError::IoError` 保留既有 Display/测试匹配），`unfinished_tx_ids` 恢复/不推进；无法证明（回滚/同步失败、`spawn_blocking` 异常等）→ 返回新 `WalError::WriteOutcomeUnknown(String)`。不改变 WAL 帧/记录格式。测试支撑可给 `IoFailPoint` 增加默认惰性的一次性未知结果注入变体，供确定/未知分类与组决议未知路径的确定性测试使用。
- **粘性失败（fail-stop）**：`WALBuffer` 记录首次刷盘失败（无论有无 waiter/哪个触发源），提供 `fatal_error()` 查询；失败后不再入队/继续刷后续批次，不执行 checkpoint 截断/位点写入/备份，`append_and_wait_checked`/`append_commit_and_wait` 立即返回粘性错误。`Database` 在写语句入口/`begin`/`commit` 检查该状态并返回明确错误（读语句可继续），防止数据批失败后后续 commit 成功造成虚假持久化。测试可断言 fail-stop 后写/commit 失败且 `checkpoint`/`close`/`backup` 不截断。
- **提交错误分类与收尾**：
  - 新增 `StorageError::CommitOutcomeUnknown { tx_id: u64, detail: String }`（Display 前缀 `commit outcome unknown:`；`sqlstate()` 保持 `None`）与 `StorageError::CommittedLocalFinalizationFailed { tx_id: u64, detail: String }`（Display 前缀 `commit persisted but local finalization failed:`；`sqlstate()` `None`），MS70 不新增 SQLSTATE（留 MS71）；pipeline 既有 `Commit failed:` 包装与失败消息片段按需保留/更新测试，不造 `SqlError` 新字段。
  - 单文件 `TransactionManager::commit` 只在 checked 等待确认持久后进入 `commit_mark_versions`/活跃集移除/`tx_versions` 清理；确定未提交失败不标 committed，执行本地中止清理（不依赖可能不可用的 WAL 写入；无 Commit 记录，恢复按未提交/未决处理），清理成功后移除活跃/清账目/释放闸门；若清理失败保留写闸门并登记重试（T4/T6 的终态/回收状态机配合），不把失败事务留成无主活跃条目。
  - 写盘结果未知：返回 `CommitOutcomeUnknown`，不标 committed、不执行 abort cleanup、不写 `AbortTxn`、不截断 WAL；事务进入不可判定/fail-stop 状态，回收与回滚拒绝处理它；重开由 WAL 决定。已持久提交但本地最终化失败：返回 `CommittedLocalFinalizationFailed`，不 abort/回滚，保留已提交终局并 fail-stop 阻止 checkpoint 截断 WAL，重开由恢复回填/重判。
  - 提交成功后既有 `maybe_auto_checkpoint` 失败的错误面（`Commit failed: checkpoint failed after commit`）保持既有 MS26 R4 行为与测试断言，不在 MS70 改写为另一分类（记录为已知边界）。
- **前提**：OS 截断+同步可证明批前状态；失败注入测试需区分写前失败（现有 `IoFailPoint::WalFsync`，已知缺席）与写入后/同步失败（新增测试注入点或 writer 单测构造，不改产品对外语义）；MS71 会继续细化 SQLSTATE/错误合同。**被替代方案**：保留普通等待恒 Ok 只改单文件调用（公开 API 仍吞错、且两段式有批次错配窗口，拒绝）；仅字符串 `IoError` 不区分未知（调用方无法决定重试/中止，拒绝）；不回滚残帧（真实半写令重开 `IncompleteRecord`，恢复不可用，拒绝作为唯一方案，仅作为未知分类 fallback 保留）。

### D2（采纳 backend/testing 的 Result 建议，checkpoint 跳过取错误合同变体）：关闭、checkpoint、组等待与提交结果

- **`WALBuffer::shutdown(&self) -> Result<(), WalError>`**：最终 flush 失败或已有粘性失败返回错误；成功关闭重复调用返回 `Ok(())`；后台 `JoinHandle` 错误不再 `let _` 丢弃。全仓约 503 行调用点（`tests/` 486 行/66 文件、`src/` 13 行、`benches/` 4 行）一次性迁移，不保留无错误别名；健康测试/bench 断言 `Ok`，故意注入失败后 crash 夹具按期望错误处理。
- **组等待与组提交结果**：
  - `wait_group_members_resolved(roster, timeout) -> GroupWaitOutcome`（`Resolved` / `TimedOut { unresolved_tx_ids }`；生产固定 5 秒常量，内部 helper 接受 `Duration` 供单测用 `Duration::ZERO`，不新增用户配置项）。`commit_with_participants` 在决议已持久后：全员收敛 → `Ok(CommitOutcome::Committed)`；超时/成员未收敛 → `Ok(CommitOutcome::CommittedLocalPending { unresolved_tx_ids })`（按 roster 顺序稳定；终局已提交，调用方不得重试/回滚）；不再丢弃结果静默 `Ok(())`。
  - `Database::commit` 返回 `Result<CommitOutcome, StorageError>`，`TransactionSession::commit` 返回 `Result<CommitOutcome, SqlError>`；单文件成功为 `Committed`。自动 checkpoint 在未决组存在时按既有顺延语义不作九步（不因此把已提交事务改为错误；显式 checkpoint/close 有严格结果）。`GroupDecision` 写盘结果未知（`WriteOutcomeUnknown`）时不执行 `unwind_members`/不中止成员、保留未决组登记、返回 `CommitOutcomeUnknown`（fail-stop）；确定未写失败维持既有共有 unwind/中止路径。
  - SQL/CLI 消费面（用户可见行为）：pipeline 自动提交/CALL 与 CLI 事务会话对 `CommittedLocalPending` 返回明确错误结果 `commit committed; local convergence pending: <tx ids>`（`sqlstate: None`，不静默当完全成功，也不让调用方误以为可回滚）；README/模块同步在收尾任务中记录此行为。
- **checkpoint 跳过与 close**：
  - 显式 `Database::checkpoint` 与 `Database::close` 在存在未决组时不静默成功：`checkpoint_under_session_gate` 完成既有回收/窄化/改名发布后返回 `Err(StorageError::PendingTransactionGroups { group_ids: Vec<u64> })`（Display 含 `pending`，`sqlstate: None`）；WAL 与 `.checkpoint` 位点字节不动（保留组恢复证据）。`backup_to` 维持显式拒绝（可复用/保留既有错误文案含 pending）。`maybe_auto_checkpoint` 遇到未决组按顺延处理返回 `Ok(())`（不截断，不把已提交事务变错），其错误仍包装既有 `checkpoint failed after commit: ...` 消息。
  - `Database::close` 顺序保持：先 checkpoint（可能因未决组/失败 Err），**无论结果如何**执行 `wal.shutdown().await`（flush 缓冲、停止循环，不截断 WAL/不改位点）；两者均 Err 时返回新 `StorageError::CloseFailed { checkpoint: String, shutdown: String }`（`sqlstate: None`），单侧 Err 返回该错误。未决组跳过仍 shutdown（保存缓冲中的准备/决议记录并停止后台任务）。
  - `TruncateExecutor` 继续 `checkpoint().await?` 前置：pending group 错误自然使 TRUNCATE 失败而非物理清除后留下可重放旧行；CLI `checkpoint` 命令经既有 `Err` 分支输出 `checkpoint failed: ...`（不再谎报完成）；`close` 的 CLI 错误经既有 `close failed:` 路径呈现。
  - 旧测试更新：`src/database.rs::pending_group_blocks_checkpoint_truncation_until_unregistered`（改断言 Err + 字节不动 + 注销后成功）、`tests/group_statement_matrix_test.rs:330+`/`tests/group_commit_protocol_test.rs:409`（未决组参与者/主库 close 断言按新合同；提交结果改断言 `CommittedLocalPending`）、`src/wal/buffer.rs::second_shutdown_returns` 与所有 shutdown 调用、`tests/wal_buffer_test.rs::commit_wait_after_shutdown_returns_ok` 按新 shutdown/失败合同核对。
- **备选方案（记录不选）**：backend 建议的 `CheckpointOutcome`/`CloseOutcome` 枚举可保留“成功但跳过”的结构化结果；本设计选择 `Err(PendingTransactionGroups)` 是因为显式 checkpoint/close 是用户请求的完成动作，错误合同直接满足“成功返回=真正完成”，并让 TRUNCATE/CLI 自动不静默；代价是原本“跳过是安全而非故障”的调用方需处理错误。组提交保留 `CommitOutcome` 结构而非把 pending 变错误，因为决议已持久是已提交终局，不能误导为未提交。保留旧无错误 `shutdown` 的兼容方案被拒绝（留静默吞错公开入口）；把组等待超时返回专用错误被拒绝（同提交终局误分类）。

### D3（采纳 backend/testing 的确定性测试前提）：测试支撑与验证

- 新增按数据库路径（统一转换为 WAL path）限定的测试暂停点模块（沿用 `group_window.rs`/`ddl_commit_window.rs` 形态：静态 map、一次消费、未布防零行为、`AtomicBool reached` + `Notify release`，不携带任何身份/指纹/run-id/revision）：提交窗 `BEFORE_DURABLE`（`CommitTxn` 入队前，事务仍归调用方）与 `AFTER_DURABLE`（`CommitTxn` 确认持久后、可见性标记前）；检查点 `AFTER_SESSION_GATE`（取得 `session_gate` 后首行，供 ISS113 无死锁分支判定）；中止 `ABORT_AFTER_WAL`（`AbortTxn` 入队后、清理页前，若 T8 纳入 abort 序列化）。路径键从 `WalWriter`/`WALBuffer` 暴露 `pub(crate)` wal path（`:memory:` 无 WAL 不触发）。不新增身份证明机制或判定层；所有测试只断言可直接观察的状态/字节/记录/错误。
- **ISS89 测试**：BufferPool 内联测试复用 `GatedWriteStorage`/`PrefixThenFail`/`RunThenFail`/`frame_state`，扩展可控成功结果与 `write_page_run` 暂停；覆盖 `flush_all`、`flush_pages`（前缀页成功/当前页取消）、`flush_all_except` run 取消、`evict_one` 取消（`clock_hand` 不在 await 中持有、候选页保留/回队、后续驱逐成功）、取消期间再次改脏保持 dirty。取消通过 drop future / `JoinHandle::abort` 并 await 结束确认析构；超时仅作夹具防死锁错误消息，不作行为判据。要求取消后页不会与在途旧写并发覆盖：在途写完成前保持 `write_in_flight` 或由后台完成终态，成功后清在途且期间再脏保持脏，失败恢复脏；后续 flush 必写出最新字节。
- **ISS102/ISS113 测试**：`AFTER_DURABLE` 取消测试断言提交点前/后两种终局（不可见 vs 持久可见且无 AbortTxn）；ISS113 单文件提交-检查点使用 `AFTER_DURABLE` + `AFTER_SESSION_GATE` 分支：spawn 检查点后 `yield_now`，若检查点门到达（旧危险窗口可达）则先完成检查点再放行提交；若未到达（提交持 `session_gate` 阻塞检查点）则先放行提交、再放行检查点；随后 crash（`wal.shutdown()`+drop，不 close）重开断言行可见。该分支兼容修复前后两种锁形态、无墙钟等待、无死锁。组决议复用现有 S10 参与者失败夹具，锚点用 `CommitTxn` 记录/活跃集，再调主库 checkpoint，重开失败参与者断言行可见；abort/检查点用 `ABORT_AFTER_WAL` + 检查点门分支，crash 重开断言行保留（未提交删除不复活错删）。每个测试独立 `TempDir`、独立路径键、不依赖执行顺序/并发度，避免“改前即通过”：修复前必须真实 RED，否则停回报。
- **ISS90/93 测试**：WAL 层内联测试控制定时器（`WalWriter::open_with_io_failpoint`、10_000ms interval 或 `quiesce`/手动 `do_flush`）测 checked 等待失败、粘性失败、`shutdown` 失败传播；Database 层测试 arm failpoint 紧邻目标操作或用 `quiesce`/`resume` 内部 seam 避免 100ms 后台刷盘抢消费 failpoint；未决组等待超时用内部 `Duration::ZERO` helper 单测，公开复位用注入 `WalFsync` 的现有组夹具断言 `CommittedLocalPending` 与 checkpoint/close 错误（既有 5s 等待仅作夹具运行，不作判据/断言）；不新增配置项。测试支撑复用现有 `IoFailPoint`（可增加写/同步失败注入点，默认惰性一次消费）与现有组窗口。
- **M19 验证分级**：所有改动触及提交/事务/WAL/存储/BufferPool/关闭公共原语 → 各 Iteration 仅运行受影响回归集（M19 分批，每批 8–12 目标、一次独立 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test ... -- --test-threads=1 < /dev/null`、批间串行，不取全量锁）；最终 Iteration 004 任务 T10 在最终树冻结后取 `<git-common-dir>/full-test.lock` 跑 M19 分批全量（见 T10 与 cycle 风险）。测试文件优先内联（BufferPool/WAL/DB 私有面）或扩展既有域文件；提交取消/竞态新建 `tests/commit_durability_test.rs` 一类测试文件，实施后按实际 `ls tests/*.rs` 重算批数（当前 204 ⇒ 17×12 + `--lib --bins` = 18 批；若新增文件则重算）。

### D4（采纳 backend 方向 + testing 取消夹具）：BufferPool 取消安全

- `BufferPool::clock_hand` 改同步互斥锁（短临界区，不跨 `.await`，符合 M13 锁纪律；保留既有锁顺序注释更新），`evict_one` 不在持锁期间做异步存储写。
- 写盘认领/写盘完成使用取消安全状态管理：页在写盘期间保持 `write_in_flight`；写操作的结果与终态清理由不随调用方 future 丢弃丢失的路径完成（例如在池内以独立 task 执行存储写并在完成后按成功/失败收尾，调用方丢弃 future 只放弃等待而不放弃终态；未开始写的已认领页由同步 Drop 守卫恢复 `dirty=true`/`write_in_flight=false` 并保留驱逐队列次序）。不得在取消后立即清除在途标志而让旧阻塞写与后续新写并发覆盖同一页；在途写完成后：成功则清 `write_in_flight`（若期间再次改脏保持 `dirty=true`），失败则恢复 `dirty=true` 且清在途；驱逐失败/取消候选页留在/回到 `clock_hand`，成功且干净才移出池。
- **前提**：`AsyncStorage` 写方法即便底层 `spawn_blocking` 继续也不取消其完成；BufferPool 能持有完成跟踪（task 句柄/状态通知）；不改变 `AsyncStorage` trait 必需语义或页格式；M13 不持 std Mutex 跨 await。**被替代方案**：仅加 Drop 守卫恢复 `dirty=true`/清 `write_in_flight`（简单但旧阻塞写可在后续新写后覆盖页字节，存在丢最新数据风险，拒绝）；保持 `clock_hand` 异步锁跨 await 并在 Drop 中 `try_write` 恢复（取消时锁尝试失败会丢候选/死锁风险，拒绝）；要求取消时中止阻塞写（OS 层不可承诺，拒绝）。

### D5（采纳 backend 建议）：事务句柄归属、Drop/RAII 回收与状态清理

- **句柄不可伪造**：每次 `Database` 打开创建唯一 owner token（`Arc<TxOwner>` 等内部身份，不持久化、不跨重开、仅进程内句柄归属校验，不是运行身份/审计机制）；`Transaction` 持有 owner 与 armed/状态并由当前库 `TransactionManager` 创建。`Transaction::new` 改为 `pub(crate)`/私有（移除公开伪造入口）；`Snapshot::new` 保持公开（只读可见性值，非事务写权威；现有测试/bench 用它构造快照，不无收益扩大 API 改动）。`execute_in_tx`/`execute_in_tx_with_params`/`PreparedStatement::execute_in_tx`/`open_rows_in_tx*`/`commit`/`rollback` 入口校验 owner 与 active 状态，失败返回 `StorageError::Transaction(TransactionError::{InvalidHandle/ForeignTransaction/NotActive/...})`（`sqlstate: None`），零副作用；既有 `AlreadyCommitted/AlreadyAborted/NotFound` 供内部/竞态防御保留。更新 `tests/explicit_tx_test.rs:316,324` 的伪造句柄双提交测试为跨库/失效句柄拒绝测试，内部单测覆盖伪造校验。
- **Drop/RAII 与回收**：`impl Drop for Transaction` 在 armed 且未由 Database 接管时把 tx_id 同步登记到当前库 abandoned 集合（`std::sync::Mutex` 短临界区，无 I/O、无 spawn、不跨 await，符合 M13）；成功/已接管/终态先 disarm，避免已提交/未知事务被 Drop 误登记。扩展现有 `reclaim_abandoned_implicit_transactions` 覆盖显式/隐式与参与库：触发点包含写语句入口（在取得写闸门之前，避免被放弃事务持有的闸门挡住回收）、`begin`/`commit`/`rollback` 入口、`checkpoint`/`close`/`maybe_auto_checkpoint`；回收成功按终态清理 active/`tx_versions`/参与库/写闸门，失败保留登记与写闸门供下一次重试，跳过 Committing/Committed/Indeterminate 等终态事务。显式多文件事务 Drop 同时回收登记在 `in_tx_participants` 的参与事务。
- **死状态清理**：删除公开 `TransactionState` 枚举、`Transaction.state`/`state()` 及 `src/transaction/mod.rs` 导出（全仓仅 manager 单测读取）；内部终态/阶段状态放 `TransactionManager` 私有表（Active/Committing/Aborting/Committed/CommittedLocalPending/Indeterminate/Aborted），供 T5/T6 使用。`Database::begin` 保持 `Result<Transaction>` 签名，在 WAL 粘性失败/fail-stop/关闭状态返回 Err；正常路径仍 Ok。`Snapshot::new` 可见性不变。
- **前提**：`Database` 克隆共享 owner/回收注册表（同一次打开）；ATTACH 参与库各自实例/owner，主库 Transaction 不能在参与库公开 API 上通过校验，内部组路径走参与注册表；不新增跨进程/持久化句柄协议。**被替代方案**：仅校验 id∈active 不做归属（不同库 id 都从 1 开始碰撞，跨库误操作，拒绝）；保留公开 `Transaction::new` 但校验（误导 API 且测试仍可构造伪造对象，不推荐）；只在 Drop 中 spawn abort（取消安全/无运行时环境不可靠，拒绝）；保留死 `TransactionState` 仅标注 deprecated（Scope 明确清理未使用状态，拒绝）。

### D6（采纳 backend 核心机制 + testing 提交点测试）：提交点、取消与失败终局

- **提交点与取消规则**：
  - 提交点（取消语义）：`CommitTxn` 记录交给 WAL 缓冲（入队）后，事务进入不可撤销的提交终局路径；成功返回条件仍是 checked 等待确认持久 + 版本提交标记完成 + 活跃集移除 + `tx_versions` 清理。入队前取消/失败：无 `CommitTxn`，`Transaction` Drop 登记中止，回收清理后运行期与重开均未提交。入队后调用方 future 被丢弃：独立终局任务继续等待并完成提交（或按等待结果进入确定失败/未知/本地最终化失败终局），不得写 `AbortTxn` 或中止版本；运行期与重开结论一致。
  - 为避免“`CommitTxn` 已入队但取消后 Drop 误登记”和“等待门锁期间取消应未提交”的矛盾：单文件提交在取得 `session_gate`/`flush_gate` 等可等待资源后以原子步入队 `CommitTxn` + 登记 waiter，再把事务所有权与 owned 锁守卫交给不可取消终局任务（独立 task/终局状态机）；外层 future  await 其结果。入队前任意 await 点取消均安全回退中止；入队后外层 future 丢弃不影响终局任务。为此可将 WALBuffer 的 `session_gate`/`flush_gate` 调整为可取 owned guard 的共享锁/提供等价内部原语；`WALBuffer` 的 checked 等待 API 需支持该原子入队点。所有 `TransactionManager::commit` 生产调用者（`Database::commit_dispatch` 单文件、`src/executor/alter_table.rs`、CTAS `src/pipeline.rs:1597` 等）统一走同一终局路径，不能留绕过取消保护的直调。
  - 终局分类：等待确认 Ok → 标 committed/移除 active/清 `tx_versions`，返回 `Committed`；确认前确定未持久失败 → 不标 committed，执行本地中止清理（不依赖 WAL；恢复按未提交/未决中和），成功清理后释放闸门并返回确定错误；结果未知 → `CommitOutcomeUnknown`，不 abort/不清理版本/不截断 WAL，进入 Indeterminate fail-stop，回收跳过；确认持久但本地 `commit_mark_versions`/活跃集移除失败 → `CommittedLocalFinalizationFailed`，不 abort，进 CommittedLocalPending fail-stop，阻止 checkpoint 截断 WAL，重开恢复回填。
  - 状态机与回收：TransactionManager 私有阶段状态与 abandoned/terminal 集合配合，回收/终结检查状态；显式句柄被 move 进终局任务后 Drop 不触发中止；auto-commit `ImplicitTxGuard` 在提交点后仍可能 Drop 登记，回收必须跳过 Committing/终态事务，保证不会“取消后回收提交中事务”。组提交 `GroupDecision(commit)` 持久即为已提交终局；决议写盘未知不 unwind、不中止成员（T2 处理结果分类）；成员本地提交失败/取消由组分离终局任务与恢复机制处理。
- **ISS102 先确定性复现**：T5 先加入 `commit_window` BEFORE_DURABLE/AFTER_DURABLE 门与确定性测试：BEFORE_DURABLE 丢弃 auto-commit/显式 commit future → 未提交、无 CommitTxn、运行期/重开一致；AFTER_DURABLE 丢弃 → 终局任务继续，运行期/重开均提交可见且无 AbortTxn、无残留活跃/写闸门。修复前 AFTER_DURABLE 测试必须 RED（旧代码回收写 AbortTxn/中止版本或运行期与重开相反），测试断言不能仅比“两态相同”，必须断言提交点后为已提交可见；修复后 GREEN。
- **前提**：`tokio::spawn` 终局任务在运行时存活；`Database` 在 future 丢弃后仍由其他句柄/任务保持到终局完成（若进程退出则由提交点语义/恢复判定）；不改变 WAL 记录格式（仍 `CommitTxn`/`AbortTxn`）。**被替代方案**：简单 Drop future 后由后台刷盘决定（取消结果不可判且运行期/恢复不一致，拒绝）；在取消时尝试从缓冲撤回 CommitTxn（若已入刷盘批不可撤回，且并发窗口复杂，拒绝）；修复恢复协议让 AbortTxn 覆盖 CommitTxn（破坏提交点与组决议，拒绝）。

### D7（采纳 backend 建议）：`close` 文件锁合同——文档对齐而非显式 unlock

- 选择**方案 2（README/RustDoc 对齐）**：`Database::close(&self)` 继续做 flush、checkpoint（受 T2 新错误合同影响）与 WAL shutdown；advisory 文件锁由 `FileStorage` 打开的存储句柄（`Arc<File>`）持有，随最后一个 `Database` 句柄（含克隆）释放或进程退出而释放。更新 `README.md:383`、`README.zh-CN.md:383`、`Database::close` RustDoc 明确此语义与“需要锁释放须丢弃全部克隆/退出进程”；补 `tests/database_file_lock_test.rs` 克隆锁回归（持有任一克隆时第二打开者 `DatabaseLocked`；全部 drop 后可开；close 后仍有克隆时锁仍持有），同步已有注释。
- **理由**：`Database` 可 `Clone` 且 clone 共享同一 `FileStorage`/WAL/缓冲池，`close(&self)` 显式 `File::unlock` 会让其他仍可写的克隆在无锁状态下继续写，另一进程可同时打开同一文件 → 数据损坏；要安全须新增 closed 状态、全入口拒绝/排空并发读、owned shutdown/引用计数与 MS75 会话联动，超出 MS70 最小范围。文档对齐零运行行为变化、合同诚实，且为 MS75 提供清晰前提（停机需回收全部会话句柄再 drop）。**被替代方案**：显式 `unlock`（被拒，见上）；改 `close(self)` 消费句柄（破坏现有 `&self`/Arc 调用与 CLI/ATTACH 同步，留作 MS75 owned shutdown 候选）；仅改英文 README（被拒，两语言须一致）。

### D8（采纳 backend + testing 建议）：ISS113 确定性复现并修复（不静默略过）

- **决策**：ISS113 在 MS70 内**先确定性复现、RED 成立后同 change 修复**，不留作仅静态跟踪。理由：它是真实崩溃丢已提交数据级别风险，直接与 MS70「提交持久/恢复一致/写闸门不提前交接」核心合同冲突；修复机制与 D6 的终局状态机、`session_gate` 锁覆盖及 T2 的 pending 保护共用，拆到后续 change 会再次重构同一提交/checkpoint 协议。ISS113 登记为待确认，本设计不把它写成已确认；T7 以受控暂停点构造确定性交错，若 RED 不成立（例如实际存在未察觉保护）按停止条件停回报 Plan，不虚构修复。
- **选择的根因修复（T8）**：
  1. **单文件提交**：把 `session_gate` 覆盖从仅 `CommitTxn` 追加/等待扩展到 `commit_mark_versions` + 活跃集移除 + `tx_versions` 清理（由 D6 终局任务持 owned guard）；checkpoint 取同一 `session_gate`，因此要么在提交点前完成（CommitTxn 未写入，恢复不受影响），要么等版本标记/移除完成后执行（步骤 2 `flush_all` 必含已标脏页；步骤 2.5/7 截断安全）。
  2. **组提交**：成员本地提交在各自 `session_gate` 下完成 `CommitTxn` 等待 → `mark_versions` → `commit_by_id`；主库未决组登记不再由主库 `commit_member` 立即注销，而由组协调者在所有成员本地提交完成（或确认全部成员 `CommitTxn` 已持久/终态）后注销；任一成员失败/未收敛则保留主库 pending 登记（失败成员保留自身 pending），主库 checkpoint/close/backup 因未决组拒绝截断/跳过，`GroupDecision(commit)` 保留供参与者恢复补提交。组提交成功返回 `Committed` 前保证主库 pending 注销与全员收敛（或返回 `CommittedLocalPending` 并列明 unresolved）。
  3. **中止/回滚与 checkpoint 序列化**：`abort_by_id`（`AbortTxn` 入队 + `abort_cleanup_versions` + 活跃移除/清账目）在 `session_gate` 保护下进行，`Database::rollback`/`abort_member`/回收触发路径按上下文取锁；`checkpoint_under_session_gate` 已持 `session_gate` 并调用 `reclaim_abandoned_implicit_transactions` 时必须使用内部无锁/已持锁 abort 变体，避免 tokio Mutex 重入死锁。锁序保持唯一 `write_gate → session_gate`（`backup_to` 先 write 后 session；checkpoint 只 session；显式/auto-commit 写闸门先于 abort/commit 的 session gate；回收触发点置于写闸门获取前避免反向顺序）。中止清理失败保留活跃/闸门与重试登记，不把半清理当成功。
- **明确不改变**：不改 WAL 帧/记录格式、checkpoint 位点格式、恢复分类优先规则（`committed_tx_ids` 仍是提交权威、`backfill_committed_headers` 是恢复回填）、`Snapshot::is_visible`、默认 RR/RC/Serializable 隔离语义；不通过让 AbortTxn 覆盖 CommitTxn 来修运行期冲突。
- **被替代方案**：只做确定性复现/保留跟踪（数据损坏风险留在已批准里程碑外，拒绝）；只修单文件提交（组主库 `GroupDecision` 截断与中止/checkpoint 同根因仍可丢失组提交/复活错误删除，拒绝）；引入 pending-finalize 集合门控替代 `session_gate` 覆盖（可行但状态维护点多、漏注销风险高，作为后续性能优化备选，不选）；改恢复协议或 WAL 格式（违反不改格式/恢复权威，拒绝）。

### D9 兼容、模块边界与收尾

- **兼容前提**：既有 RR/RC/Serializable 隔离、毒化 `40001`、写闸门按形状分派（D9 of MS69）、`backup_to` 停写窗口与 `DatabaseLocked` 文案/无 SQLSTATE 保持；`WALBuffer::shutdown`、`Database::commit`/`TransactionSession::commit` 返回类型、`TransactionState` 移除、`Transaction::new` 私有化、新增错误变体属于 MS70 明确接口变化，在 README/RustDoc 与模块边界同步清单记录（MS72 再统一收窄公开门面）。页/WAL/文件/站点格式与数据不迁移；`formal/` 与 Lean change 不触碰；Lean 义务：None。
- **受影响模块条目及边界变化（供收尾 docs-maintainer 同步，本分支不编辑项目级产物）**：
  - `MOD01-database.md`：提交/回滚/回收终局与写闸门释放绑定、WAL 粘性失败 fail-stop、checkpoint/close 未决组错误合同、`close` 文件锁语义由打开的存储句柄持有随全部句柄 drop 释放、事务句柄 owner 校验与 Drop 回收触发、组提交等待结果与主库未决组保留。
  - `MOD02-pipeline.md`：auto-commit 隐式事务提交终局/取消一致性与写闸门所有权；SQL/CLI 对 `CommittedLocalPending` 的显式结果；WAL fail-stop 写语句拒绝。
  - `MOD05-storage.md`：BufferPool 取消安全写盘状态恢复、`evict_one` 不跨 await 持 `clock_hand`、写失败/取消统一恢复；文件锁契约说明。
  - `MOD06-transaction.md`：`Transaction` 不可伪造/私有构造、Drop/RAII 回收、`TransactionState` 清理、提交点与终局状态机、取消与恢复一致性、组提交等待结果/主库决议保护、恢复仍按 WAL committed 回填。
  - `MOD07-wal.md`：checked 等待统一与结果传播、`write_batch` 失败分类/批回滚/粘性失败、`shutdown` Result、checkpoint/heartbeat 门控与 session_gate 覆盖、未决组跳过结果。
  - `MOD08-diagnostics.md`：不新增直写出口/诊断字段，既有等待/阶段采集保持（M22）。
  - `README.md`/`README.zh-CN.md`：close 锁合同、checkpoint/close 未决组错误、提交结果/失败语义、WAL fail-stop 行为（按 T9/T10 同步）。
- **风险与回滚**：回滚仅代码/测试/文档，无数据/格式迁移；分支级 revert 即可。主要风险：ISS113 初始为未复现，T7 RED 若未出现须停止回报；`session_gate` 覆盖提交/中止终局段增加 checkpoint 等待时长与锁序死锁风险（严格保持 `write_gate → session_gate`、checkpoint 回收用已持锁变体）；`shutdown` 503 处机械迁移可能漏处理失败注入夹具；WAL 粘性失败改变失败后同一会话可继续写的旧假设，需更新相关测试；`CommittedLocalPending` 在 SQL/CLI 呈现为错误消息可能影响组失败场景断言（逐项更新并记录）；显式事务 Drop 回收涉及 participants 与写闸门，需覆盖多文件与取消；并发测试需用暂停门而非多轮调度探测。

## 实现顺序与依赖

1. **Iteration 000 `durable-outcome-contract`（T1, T2）**：先改 WAL 写盘失败/粘性失败/checked 等待与提交确认（T1），再改 shutdown/checkpoint/close/组等待结果合同并迁移所有调用与旧锁定测试（T2）。形成“持久化失败与关闭/组终局可观察”稳定结果。
2. **Iteration 001 `buffer-pool-cancel-safety`（T3）**：独立故障域（BufferPool 内部无事务协议共享代码），实现取消安全写盘与测试。
3. **Iteration 002 `tx-handle-and-cancel-terminality`（T4, T5, T6）**：T4 句柄归属/Drop/死状态；T5 提交点与取消/失败终局状态机（ISS102，先确定性复现）；T6 写闸门终局释放与零泄漏（ISS88，基于 T4/T5 状态机与清理结果）。形成“事务句柄可验证、取消与恢复一致、闸门不泄漏”稳定结果。
4. **Iteration 003 `commit-checkpoint-race`（T7, T8）**：T7 确定性复现与测试支撑（ISS113 单文件/组/中止三类 RED），T8 根因修复（`session_gate` 覆盖、主库 pending 保留、中止序列化）并转 GREEN。依赖 T2 的 pending/结果合同与 T5 的终局任务/状态机。
5. **Iteration 004 `close-lock-and-delivery`（T9, T10）**：T9 文档对齐 `close` 锁合同并回归测试；T10 冻结最终树、同步剩余 README/模块边界同步清单、持仓库级全量锁完成 M19 分批全量并汇总验证记录。

每个 Iteration 的稳定结果、验证边界、诊断边界与 Non-goals 见 `tasks.md` 与首个 Cycle；后续 Iteration 只保留在 `tasks.md`，由后续 Plan 按 accepted 结果展开。
