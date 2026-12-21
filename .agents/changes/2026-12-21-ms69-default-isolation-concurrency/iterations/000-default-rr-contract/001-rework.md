# Iteration 000 / Cycle 001: 路由参与库过期写冲突毒化逻辑事务

## Plan Context

- Status: ready
- Cycle Type: rework

**Cycle Scope**

- Change tasks: T1, T2, T3（本 Cycle 仅执行 repair item T2-R1，闭合 T2 在 Iteration 000 的 Acceptance gap）
- Acceptance gaps: A4、A6（R3/S4、S6、S8 的跨文件路由组合路径）——显式事务对路由附加目标执行过期快照写时，语句返回 40001 但只毒化参与库事务，主库逻辑事务未毒化：后续主库语句与游标打开仍成功，`Database::commit` 仍按组提交成功并可能提交同一事务先前语句的写；必须闭合为“整笔逻辑事务毒化、后续语句/游标/提交拒绝 40001、COMMIT 整笔回滚主库与全部参与者”。
- Repair items: T2-R1
- Inherited scope: 父 Cycle 000 的 T1–T3 已交付行为与 A1–A9（本缺口除外）：默认 RR begin 快照读路径、过期写 40001/毒化（单文件）、写闸门终态交接、`commit_by_id` 账目清理、RC/Serializable 既有合同与基线改写；R1–R4、R6 及 R7 中与默认 RR 合同/基线改写/兼容相关的部分不变。父 Cycle 000 位于 `iterations/000-default-rr-contract/000-initial.md`（reported，Plan Review 判 rework-required）。
- Excluded scope: Iteration 001 的 T4（auto-commit 独占串行/ISS85）、T5（并发写/冲突率基准）、T6（中英文 README、模块同步与 M19 分批全量）；跨文件只读快照一致性（MS20 边界，路由只读表按目标库自身语句视图）；索引条目多版本化/删除或改键旧快照行的索引重建；DDL 回滚/DDL 冲突判据；server 协议；Lean 路线 change；文件/WAL/页格式与数据迁移；父 Cycle 的非阻塞 Minor 整理。

**Applicable M**

- M13（async 执行风格）：async 路径不持 `std::sync::Mutex` 跨 `.await`；闭包内禁止 `.await`（FnOnce 非 async 编译期强制）；BufferPool 闭包内禁止递归调用其他 BufferPool 方法；BTree 写操作通过 `BTree::from_root()` + `spawn_blocking` 隔离。
- M19（测试执行与验证命令）：全量回归验证 SHALL 分批执行：测试目标（`--lib`/`--bins` 与各集成测试文件）按确定性顺序分组，每组一次独立的 `cargo test … --test … -- --test-threads=1` 调用，批间顺序执行、同一时刻只有一批在跑；SHALL NOT 用一次无目标过滤的全量调用跑完（无论串行还是默认并行度），SHALL NOT 用默认并行度跑任何全量批次。批大小按机器能力调整（经验值 8–12 个目标/批）；分组顺序固定（如目标名字典序），保证覆盖可核对、不重不漏。单次目标验证（`--test <name>`、单独 `--lib` 等非分批运行）同样使用 `--test-threads=1` 串行执行；SHALL NOT 用默认并行度跑任何测试调用（含单元测试与定向运行）。新增测试 SHALL 保持「单用例自带独立 TempDir 现场」形态，不依赖并行度，也不得引入对执行顺序、并发度或批次边界的假设。验证记录中的全量结论 SHALL 注明分批执行方式并保留各批的 passed/failed 计数；全量 Gate 等价于「全部批次各自 0 failed」，缺一批不得声明全量通过。
- M20（范围外缺陷的承载闭环约束）：实施或探索中发现的、当前 change 范围外的实质缺陷，SHALL 走完整承载闭环——登记 Issue（`experience-recorder`）→ 建 change（`plan`）→ 实施修复（`act`）→ 收尾（`docs-maintainer`）；SHALL NOT 只做等级分类（严重度、优先级）后搁置。承载落点按缺陷所在层确定；发现方只报告与移交，不在当前 change 内扩范围修复；当前 change 的验收面只覆盖本 change 范围内的行为。
- M22（模块向统一诊断报告信息的接口约定）：诊断经单一门面模块（`rtsql::diagnostics`）收发；各模块不得新增 `eprintln!`/`println!` 直写出口。数据模型与采集接线沿用 `rtsql::diagnostics` 既有门面；诊断只观察，不改变 SQL 结果、错误文本与 SQLSTATE；错误继续走 `Result` 返回值（错误不是诊断事件）；SQLSTATE 三源分类不变。
- M23（自动调度中途缺陷的就地承载约束）：autopilot goal 驱动派发工作（含 change 规划与实施）中途发现的当前 change 范围外实质缺陷，由 `experience-recorder` 直接登记 Issue 后，不为该缺陷另建 change、不推回路线重排，由 `plan` 在当前 change 的 Iteration Map 追加新 Iteration 承载修复（发现后追加，不预建）；`autopilot` 按正常状态路由推进至 Review accepted。缺陷超出该承载方式（需新需求裁定、修改已批准 Acceptance 或扩大 goal 范围）时，子代理停止并回报用户决定，不自动扩权。
- M24（领域判断分叉的专家决策路径）：遇到需要领域判断的分叉（语义选择、契约形式、模型结构、验证策略、对齐方式、工具取舍等）时不上问用户，改为按 `plan` 技能的 `references/expert-consultation.md` 咨询对应只读专家，采用专家建议作为决策依据；调用方负责核实建议、作出决定，并把所选方案、理由与被替代方案记录进既有产物（design、Task Definition、Review Findings 或 Act Response）。专家只返回建议，不修改项目文件、不推进流程；仍然停下回报用户的只有四类：扩大 goal 范围、不可逆操作或数据迁移、修改已批准 Acceptance、触及跨模块公共面且确需用户拍板。

**Objective**

闭合 Iteration 000 的 A4/A6 跨文件缺口：默认 RR（及 Serializable）显式事务对路由附加目标（参与库）执行过期 begin 快照写时，语句返回 SQLSTATE `40001` 并毒化逻辑主事务；后续主库语句、路由语句与游标打开均返回 `40001`；`Database::commit` 走既有回滚路径中止主库与全部参与者、返回 40001 分类且不提交任何先前写；`Database::rollback` 成功并清理主库/参与者毒化与账面；新事务整笔重试得到串行等价结果。

**Background**

父 Cycle 000（`000-initial.md`，Act 提交 `966a071`，Act Response `reported`）交付了 T1–T3 并通过其受影响回归集，Plan Review 独立核对代码、测试与验证记录时发现一个未覆盖的跨文件组合路径缺陷。按 Review 分类，既有 Acceptance A4/A6 未满足，且需要新的 Current-State Evidence、repair item 与本 Cycle Gate 2 执行依据（父 Task Definition/Test 清单只覆盖主库毒化检查点，未定义参与库毒化向逻辑主事务传播的契约与测试），因此建立本 rework Cycle；Iteration Plan 不变。

**Investigation Facts**

- Starting point: worktree `/home/daivy/projects/RTsql-changes/2026-12-21-ms69-default-isolation-concurrency`，分支 `changes/2026-12-21-ms69-default-isolation-concurrency`，HEAD `966a071`（仅代码与 change 产物；本 Review 未改产品代码）。Plan Review 独立复跑定向目标：`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test default_isolation_test -- --test-threads=1` → 13 passed / 0 failed；`cargo test --test group_tx_session_test -- --test-threads=1` → 9 passed / 0 failed；`cargo test --lib commit_by_id_clears_tx_versions -- --test-threads=1` → 1 passed / 0 failed（626 filtered out）。父 Cycle Act Response 的受影响回归 2 批 16 目标 / 842 passed / 0 failed / 1 ignored 沿用（覆盖范围未变，未重跑全量）。
- 参与事务开启顺序：`src/pipeline.rs:3155-3166` 的 `open_or_reuse_participant` 在目标附加库 `entry.db.transaction_manager.begin()` 开启参与事务并把 `(db, participant_tx_id)` 登记到主库 `in_tx_participants`；`src/pipeline.rs:1818-1832` 先调用它，再在 `:1827-1831` 对参与库取独占写闸门。若另一写者持有参与库写闸门，参与事务的 begin 快照在等待闸门前已固定（可包含该写者在活跃集、不包含其随后提交的版本），闸门释放后的写即成为过期 begin 快照写。
- 参与事务快照与执行器注入：`src/pipeline.rs:2003-2028` 的 in-tx 通用臂对 `attached_participant` 取 `effective_tx_id = participant_tx_id` 与参与库 `statement_snapshot(Some(participant_tx_id))`；`create_executor_from_plan` 的 DML 构造臂经 `routed_db` 取参与库的 `transaction_manager`、`buffer_pool`、WAL，并把参与 `tx_id` 交给执行器。
- 毒化落点：`src/executor/insert.rs:232-257` 的 `resolve_row_lookup` 对 `Stale`（非 RC 语句视图）执行 `tx_manager.poison(tx_id).await` 并返回 `StorageError::SerializationFailure`。对路由参与库 DML，这里毒化的是参与库的 `TransactionManager` 与参与 `tx_id`；执行器错误经 `execute_executor` 转成 `SqlError`（SQLSTATE `40001`、文案前缀 `serialization failure: `）后由 `src/pipeline.rs:2023-2025` 的 `response?` 原样返回主调用方。
- 检查点只查主库主事务：in-tx 叶 `src/pipeline.rs:1765-1771`、`open_rows` `:2519-2527`、`commit_dispatch` `src/database.rs:1178-1189` 均只检查 `(主库 database).transaction_manager.is_poisoned(主 tx id)`，不检查 `in_tx_participants` 中参与事务的毒化状态；`commit_by_id`（`src/transaction/manager.rs:405-424`）与 `abort_by_id` 会清除参与毒化且无检查；组提交协议不消费参与毒化标志。因此参与库过期写冲突后，主库逻辑事务仍表现为未毒化。
- 复现（Plan Review 临时集成测试，运行后已删除、未提交）：主库与附加库均为默认 RR；`other.begin()` 的 tx2 执行未提交 `UPDATE u SET n = 5 WHERE id = 1` 并持有附加库独占闸门；主库 tx1 begin 后发起路由 `UPDATE o.u SET n = n + 1 WHERE id = 1`（参与事务在等待附加库闸门之前开启并快照旧值）；等待至附加库活跃集出现参与 tx 后提交 tx2（释放闸门）；路由语句按预期返回 `40001`，但随后观测到 `participant_poisoned=true main_poisoned=false subsequent_select_ok=true commit_ok=true commit_result=Ok(())`。即 A4/A6 未满足：逻辑事务未毒化、后续语句与游标仍可用、COMMIT 成功组提交。
- 需要保持的现有路径：`src/database.rs:1442-1476` 的 `rollback` 已按“参与者先、主库后”中止并清理 `in_tx_participants`，再释放主库与参与者写闸门；`commit_dispatch` 毒化分支已调用 `rollback` 并返回 `SerializationFailure`（`sqlstate()` 40001）；主库单文件毒化/回滚测试与 `group_tx_session_test` 的参与者中止/闸门释放行为已通过。修复可复用这些路径，不需要改执行器返回类型或组提交协议。

**Implementation Guidance**

1. 让参与库过期写冲突的 `StorageError::SerializationFailure` 在返回调用方之前同时使逻辑主事务在主库 `TransactionManager` 中呈现毒化状态（主库 `is_poisoned(主 tx id)` 为真），与单文件 RR/Serializable 毒化的可观察状态、消息前缀和既有检查点一致；不要新建第二套毒化注册表或改动公共 API。
2. 仅对 `Snapshot` 为事务 begin 快照（非 RC 语句视图）产生的 `SerializationFailure` 传播；普通约束失败、`DatabaseLocked`、RC 回退路径不得毒化主事务。
3. 复用现有 `Database::commit_dispatch`（毒化 → `rollback` → 返回 40001）、`Database::rollback`、`abort_member` 与写闸门释放顺序；不修改组提交协议、WAL 记录、恢复分类或 `AutoCommitWriteGate`。

**Task Definitions**

### T2-R1: 路由参与库过期写冲突毒化整笔逻辑事务

- Requirement/Scenario: R3（S4、S6、S8 的跨文件路由组合路径）、R4/S13 组收尾；design D2、D3；父 Cycle Acceptance A4、A6；父 T2。
- Depends on: 父 Cycle 000 T1/T2（提交 `966a071`）已实现。
- Targets: `src/pipeline.rs::execute_stage_in_tx_routed_gated`（in-tx 通用臂/参与库执行错误返回路径；参与事务开启与快照上下文）；`src/database.rs::commit_dispatch`/`rollback`（仅在需核对毒化回滚与参与者清理时改动）；`tests/default_isolation_test.rs`（新增跨文件 case 与必要夹具）。
- Current behavior:
  - 主库 RR 显式事务对路由附加目标执行 UPDATE/DELETE/UPSERT 并命中参与库过期 begin 快照时，语句返回 SQLSTATE `40001`（`serialization failure: ` 前缀），参与库事务被毒化；但主库逻辑事务未毒化（`main.transaction_manager.is_poisoned(main_tx_id) == false`），后续主库 `execute_in_tx`/`execute_stage_in_tx_routed` 语句与 `open_rows_in_tx` 仍成功，`Database::commit` 走组提交并返回 `Ok(())`（同一事务先前在主库/参与库的写会被提交）。父 Cycle 临时复现观测：`participant_poisoned=true main_poisoned=false subsequent_select_ok=true commit_ok=true`。
  - 主库单文件冲突的毒化/回滚、RC 语句视图回退、组提交账目清理、写闸门交接已按父 Cycle 实现并通过。
- Required behavior:
  - 路由参与库过期写冲突（含 UPDATE/DELETE/UPSERT 及 INSERT…SELECT 归一后的 Upsert 冲突路径）的语句错误保持 `SqlError { sqlstate: Some("40001"), message 以 "serialization failure: " 开头 }`；冲突后主库逻辑事务必须毒化（主库 `transaction_manager.is_poisoned(main_tx_id) == true`），参与库事务保持已毒化。
  - 毒化后通过主库句柄的后续任何显式事务语句（`execute_in_tx`、`execute_stage_in_tx_routed` 的主库/路由读写）与 `open_rows_in_tx` 均返回 `serialization_poisoned_error`（SQLSTATE `40001`、文案含 `was aborted by a serialization conflict`），不得产生副作用。
  - `Database::commit(main_tx)` 检测毒化并走既有回滚路径：中止全部参与事务与主库事务、回滚同一逻辑事务先前语句在主库与参与库产生的未提交版本与索引条目、释放主库与全部参与库写闸门，返回 `StorageError::SerializationFailure`（`sqlstate() == Some("40001")`、文案前缀 `serialization failure: `）；两库 `active_transactions()`/`tx_versions()` 为空、毒化标志清除；先提交者效果保留，先前未提交写不可见（含重开后）。
  - 对毒化逻辑事务调用 `Database::rollback(main_tx)` 成功，完成同样的参与者/主库中止清理、毒化清除与写闸门释放；新事务整笔重试可读到先提交者结果并提交串行等价结果。
  - 主库单文件 RR/Serializable 毒化行为、RC 参与库语句视图回退（无 40001）、普通约束失败与 `DatabaseLocked`（不毒化、无 SQLSTATE 变化）保持父 Cycle 合同；参与库冲突不得触发对已终结其他事务的毒化或泄漏闸门。
- Preserve: 父 Cycle T1–T3 全部已完成行为与 A1–A9（除本 gap）；`Snapshot` 可见性公式与 RC 语句视图标志；`DatabaseLocked` 文案/SQLSTATE；普通约束错误面；组提交两阶段协议、WAL 记录与恢复分类；`commit`/`abort_by_id`/`commit_by_id` 的 `contexts`/`poisoned`/`tx_versions` 清理；锁序 `write_gate → session_gate` 与终态后释放；事务 id 单调不复用；页/WAL/VersionHeader 格式；现有测试不得弱化或删除。
- Forbidden: 不修改组提交协议/WAL/恢复/页格式；不新增公共 API、配置项、独立毒化注册表、判定层或身份证明机制；不把普通约束错误/DatabaseLocked 转 40001 或毒化；不改 RC 语句视图回退、不改索引多版本化或跨文件只读快照 MS20 边界；不修改 README、模块条目、里程碑、全局 tasks、SNAPSHOT、M/I/R、Issue；不扩大到 Iteration 001 的 T4–T6。
- Test:
  - 在 `tests/default_isolation_test.rs` 新增 `default_tx_participant_stale_write_poisons_transaction`（独立 TempDir，主库/附加库均为默认 RR，主表 `t(id,n)`、附加表 `u(id,n)`；用 `AttachRoute`/`routed_plan` 真实路由入口）。步骤：种子 `t(1,0)`、`u(1,0)`；`other.begin()` 的 tx2 执行未提交 `UPDATE u SET n = 5 WHERE id = 1`（持附加库独占闸门）；主库 tx1 begin 并先写主库 `UPDATE t SET n = 9 WHERE id = 1`（持主库闸门并产生待回滚的主库版本）；发起路由 `UPDATE o.u SET n = n + 1 WHERE id = 1`（允许多线程/异步任务），以轮询附加库 `active_transactions()` 出现参与事务 id（≠ tx2 id）作为确定性同步点（不得以墙钟 sleep 作为通过判定）；断言路由写语句尚未返回，然后提交 tx2（值 5 提交并释放附加库闸门）；等待路由语句返回错误并断言 SQLSTATE `40001`、消息前缀 `serialization failure: `；断言主库 `is_poisoned(tx1.id())` 与参与库事务毒化均为真；断言后续主库 `execute_in_tx("SELECT n FROM t WHERE id = 1", &tx1)` 与 `open_rows_in_tx("SELECT n FROM t", &tx1)` 均返回 40001 毒化错误；断言 `main.commit(tx1)` 返回 `StorageError::SerializationFailure` 且 `sqlstate() == Some("40001")`、消息前缀正确；断言主库 `t` 仍为 0（先前主库写整笔回滚）、附加库 `u` 为 5（先提交者保留）、两库 `active_transactions()`/`tx_versions()` 为空且毒化清除（含参与 tx 毒化清除）；新事务重试读到 5 并写入/提交串行等价结果（如 6）。可选在同一测试内追加一次直接 `rollback` 路径的同形验证（或由既有 `group_tx_session_test::s6_rollback_statement_discards_all_participants` 覆盖参与者清理）。
  - RED 命令与预期：`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test default_isolation_test default_tx_participant_stale_write_poisons_transaction -- --test-threads=1` 因 `is_poisoned(tx1)` 为假、后续 SELECT/游标成功或 `commit` 返回 `Ok` 而失败；GREEN 命令与通过条件：同命令 `1 passed; 0 failed`（或该目标全部通过）。失败含义：参与库冲突未传播主库毒化、后续入口未拒绝、COMMIT 未整笔回滚/未释放参与者或错误面回归。
- Additional verification: 无额外人工项；沿父 Cycle 受影响回归集按 M19 两批串行执行（见 Verification）。

**Invariants**

- 本 Cycle 仅改变“路由参与库过期写冲突时逻辑主事务毒化”的缺口闭合；父 Cycle 的默认 RR begin 快照读/写路径、写闸门终态交接、RC/Serializable 既有合同、组提交成员账目清理与全部错误面保持。
- 主库与参与库毒化状态必须一致可清理：毒化仅在 RR/Serializable begin 快照过期写或既有 Serializable 首写冲突产生；`commit`/`commit_by_id`/`abort_by_id` 均清理毒化与账面；普通约束错误与 `DatabaseLocked` 不毒化。
- `COMMIT` 毒化路径走既有 `rollback`：参与者先中止、主库后中止，随后释放主库与全部参与者写闸门；锁序 `write_gate → session_gate`，不持 `std::sync::Mutex` 跨 `.await`（M13）；无残留 guard/死锁。
- 不新增身份证明机制、判定层、专用校验脚本或测试绕过入口；测试 `--test-threads=1`、独立 TempDir、固定轮次/确定性同步点，不依赖并行度或批次边界（M19）。
- 不修改里程碑、全局 tasks、SNAPSHOT、模块条目、M/I/R、Issue、README（同步与全量收尾仍属 Iteration 001 T6）。

**Acceptance**

- R3/A4/A6 跨文件闭合：路由参与库过期写冲突返回 40001 并毒化主库逻辑事务；后续主库语句与游标打开返回 40001；`Database::commit` 中止主库与全部参与者并返回 40001 分类，不提交先前写；`Database::rollback` 成功并清理两库毒化/活跃集/账目与写闸门；先提交者效果保留，新事务整笔重试串行等价。
- 非回归：父 Cycle A1–A9 与既有测试保持通过；主库单文件毒化/回滚、RC 参与库语句视图、Serializable 既有行为、组提交协议与恢复不变。

**Verification**

- 任务内判定：按 Task Definition 的 Test 命令执行：`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test default_isolation_test default_tx_participant_stale_write_poisons_transaction -- --test-threads=1`（RED→GREEN），并运行 `cargo test --test default_isolation_test -- --test-threads=1` 确认新增+既有 14 用例全绿。
- 受影响回归集（与父 Iteration 000 相同，默认档，不取仓库级全量锁）：`--lib`、`--bins`、`default_isolation_test`、`mvcc_tombstone_visibility_test`、`tx_statement_test`、`serializable_isolation_test`、`single_writer_guard_test`、`isolation_level_test`、`explicit_tx_test`、`concurrent_test`、`statement_cancellation_test`、`group_tx_session_test`、`group_commit_protocol_test`、`cross_db_dml_test`、`full_table_dml_test`、`upsert_test`。按 M19 分 2 批（每批 8 目标、每目标/批一次独立调用 `-- --test-threads=1`、`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`、批间严格串行）；批结果 0 failed 才通过。全量收尾仍留 Iteration 001 T6。
- 验证记录：Act Response 写明实际命令、各批 passed/failed/ignored 计数及任何失败复核；Persisted Evidence 省略（none），不创建 Evidence 目录。
- Lean：None（无形式化义务；本修复不触 `formal/` 或 Lean 契约）。

**Gate 2 Readiness**

PASS（无 BLOCKED，无 SKIPPED）。审批来源：派发 goal 注入第 1 条（本次 goal 指令构成用户批准检查点的批准）；本 Cycle 仅闭合既有 A4/A6 缺口，无扩大 goal 范围；用户显式批准不降低 Gate 检查标准。父 Cycle 000 Gate 2 已 PASS 且材料未变的维度（T1–T3 其余任务、Requirements/Design、其他 Acceptance）沿用父结论；本 Cycle 补齐的维度为 T2-R1 的参与库毒化传播与跨文件场景验证。RTM 本补丁行：

| Requirement | Task | Test |
|---|---|---|
| R3（A4、A6 跨文件组合路径） | T2-R1 | `default_tx_participant_stale_write_poisons_transaction` |

无 `Missing`；无需求简化；既有 Persisted Evidence 仍为 `none`（无白名单项）。

**Risks and Notes**

- 触发窗口：参与事务 begin 先于参与库独占闸门获取（`pipeline.rs:1820` vs `:1829`），并发写者持有闸门并在参与快照后提交时触发；测试用 `active_transactions()` 轮询作为确定性同步点，不依赖墙钟阈值。修复不得改变参与事务开启/闸门顺序或锁序（除非明确证明无死锁且不扩范围）。
- Serializable 复用同一管道与毒化检查点：本修复按“参与库执行器返回 `SerializationFailure` 时毒化主事务”适用于 RR 与 Serializable；RC 语句视图不产生 `SerializationFailure`，其参与库回退行为不变。
- 若实现发现必须改动执行器 API、`TransactionManager` 接口、组提交协议/恢复或修改已批准 Acceptance/A4/A6，停止并回报 `plan`（超出本 Cycle 执行依据）。
- 父 Cycle 非阻塞观察（不属本修复）：`default_queued_write_after_rollback_reads_committed_state` 沿用既有 `sleep 50ms` 排队证明形态（与 `single_writer_guard_test::queue_round` 同型，ISS106 既有范围）；`Snapshot::is_statement_view` 为公开方法（可考虑 `pub(crate)`）；约束失败用例未在失败后继续执行同事务语句。上述不阻塞本 Iteration 验收，不纳入 T2-R1。
- 跨文件只读附加表在显式 RR 事务中仍为目标库语句视图（MS20 边界，父 Cycle 已记录），不属本缺口。
- 停机条件：若复现/修复中出现新范围实质缺陷，按父 Cycle 停止条件与 M20/M23 回报；同一问题连续修复 3 次未解决按公共规则停止。

## Act Response

- Status: reported

### 实际改动

完成 repair item T2-R1（路由参与库过期写冲突毒化整笔逻辑事务），修改 `src/pipeline.rs`、`tests/default_isolation_test.rs` 与当前 Cycle 的 Act Response：

- `src/pipeline.rs::execute_stage_in_tx_routed_gated`（in-tx 通用臂 `_` 错误返回路径）：当 `attached_participant` 存在且 `execute_executor` 返回 SQLSTATE `40001` 时，在返回调用方之前调用 `database.transaction_manager.poison(tx_id)`，把参与库执行器产生的过期 begin 快照写冲突同步毒化到主库逻辑事务。参与库执行器仍按既有 `resolve_row_lookup` 毒化参与事务并返回 `StorageError::SerializationFailure`；传播仅限路由参与目标与 40001（`SERIALIZATION_FAILURE_SQLSTATE`），普通约束失败、`DatabaseLocked`、RC 语句视图回退不产生 40001，不触发主事务毒化；后续主库/路由语句与游标打开复用既有 `is_poisoned` 检查点返回 `serialization_poisoned_error`，`Database::commit` 复用既有 `commit_dispatch` 毒化分支走 `rollback` 中止主库与全部参与者并返回 `SerializationFailure` 40001。未改 `src/database.rs`（`commit_dispatch`/`rollback` 既有路径无需改动）与执行器/组提交协议。
- `tests/default_isolation_test.rs`：文件头补 Cycle 001 说明；新增 `default_tx_participant_stale_write_poisons_transaction`（含独立 TempDir 两库夹具 `open_routed_pair`、真实路由计划 `routed_plan`、确定性冲突触发辅助 `trigger_routed_participant_stale_write`）。用例主库/附加库均默认 RR（主 `t(id,n)`、附加 `o.u(id,n)`），tx2 持附加库写闸门写未提交值 5，主库 tx1 先写 `t=9` 后发起路由 `UPDATE o.u SET n = n + 1 WHERE id = 1`；轮询附加库 `active_transactions()` 出现参与事务（≠ tx2 id）作为确定性同步点并确认路由语句未返回后提交 tx2；断言语句 40001/固定前缀、主库与参与库事务均毒化、后续主库 SELECT/routed UPDATE/`open_rows_in_tx` 均 40001、`main.commit(tx1)` 返回 `StorageError::SerializationFailure`（sqlstate 40001/前缀）、主库 `t` 回滚为 0、附加库 `u` 保留 5、两库 `active_transactions()`/`tx_versions()` 为空且主/参与毒化清除、新事务重试读到 5 并提交串行等价 6；同一测试追加直接 `ROLLBACK` 同形路径（清理两库毒化/活跃集/账目与闸门释放后新事务可继续写主库与路由目标并组提交）。

### 与计划的偏差

- 无实质偏差：仅改 Task Definition 允许的 `src/pipeline.rs` 与 `tests/default_isolation_test.rs`；`src/database.rs` 经核对 `commit_dispatch`/`rollback` 既有毒化回滚与参与者清理、写闸门释放路径已满足要求，未改动。测试按 Task Definition 可选建议在同一用例内追加了直接 `rollback` 路径并补文件头说明。
- 实现方案选择（当前执行依据内的机制选择）：采用在 `execute_stage_in_tx_routed_gated` 通用臂按参与目标执行结果的 40001 传播毒化主事务；理由——复用既有 `resolve_row_lookup` 毒化参与事务与 `commit_dispatch`/`rollback` 既有终结/清理/闸门释放路径，单点最小改动且不新增毒化注册表、公共 API 或执行器签名改动；被替代方案（给 DML 执行器传入主库 TransactionManager/主 tx 上下文，或引入独立“组合事务毒化”状态）会改动执行器构造面或增加第二权威毒化状态，不采用。未出现需按 M24 咨询专家的领域判断分叉。

### 自检

- 先行场景：正常路径为路由参与库过期 begin 快照写返回 40001 并毒化整笔逻辑事务，后续主库/routed 语句与游标拒绝 40001，COMMIT 整笔回滚并返回 40001；异常路径为普通约束失败、DatabaseLocked、RC 语句视图回退不返回 40001 且不毒化主事务；边界场景为参与库已先于其他语句登记/复用、COMMIT 与直接 ROLLBACK 两条终结路径、两库毒化/账目清理及写闸门在回滚后释放可继续组提交。
- Gate 3 任务级检查通过：Requirement/Scenario（R3/S4、S6、S8 跨文件组合路径；A4/A6）与 Task Definition 文件/符号/错误路径覆盖；RED→GREEN 真实运行；diff 仅计划内两文件且无未声明修改；错误、边界、状态与资源生命周期正确（毒化仅在参与目标返回 40001 时传播，锁序 `write_gate → session_gate` 与释放顺序沿用既有路径，无跨 `.await` 持 `std::sync::Mutex`，无新增 eprintln/println，无身份证明机制或判定层）；无新增 Rust 编译警告（仅既有 `~/.cargo/config` 弃用提示）。
- 测试形态：新用例自带独立 TempDir，`--test-threads=1` 执行，使用附加库活跃集轮询作为确定性同步点（10s deadline 仅作挂起失败保护），不依赖执行顺序、并行度或批次边界；DELETE/UPSERT/INSERT…SELECT 归一 Upsert 共用 `resolve_row_lookup` 与 `execute_stage_in_tx_routed_gated` 同一错误返回臂，传播路径相同。
- 自检发现与修复：实现前 RED 仅暴露计划指明的缺口；实现后无新增 Critical/Important 发现，无遗留 Minor。未创建 Evidence 目录（Plan 未设 required，Persisted Evidence 省略）。

### 验证

环境：Linux x86_64 WSL2，cargo/rustc 1.99.1；所有调用均 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`、`--test-threads=1`，批次间严格串行并重定向 stdin `/dev/null`；本 Cycle 为受影响回归集（默认档），未运行无目标过滤的全量调用、未取仓库级全量锁（全量属 Iteration 001 T6）。实际结果：

- RED（新增用例后、实现前）：`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test default_isolation_test default_tx_participant_stale_write_poisons_transaction -- --test-threads=1` → 退出码 101，0 passed / 1 failed / 0 ignored（13 filtered）；失败断言 `tests/default_isolation_test.rs:918` `participant stale write must poison the logical main transaction`（主库 `is_poisoned(false)`；0.03s）。
- GREEN（实现后）：同一命令 → 退出码 0，1 passed / 0 failed / 0 ignored（13 filtered）。
- `default_isolation_test` 全目标：`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test default_isolation_test -- --test-threads=1` → 14 passed / 0 failed / 0 ignored（0.80s）。

受影响回归集（M19 分 2 批，每批一次独立调用、`--test-threads=1`、批间串行；8 目标/批）：

| 批次 | 目标 | 退出码 | passed | failed | ignored |
|---|---|---|---|---|---|
| B01 | `--lib`、`--bins`、`default_isolation_test`、`isolation_level_test`、`mvcc_tombstone_visibility_test`、`serializable_isolation_test`、`single_writer_guard_test`、`tx_statement_test` | 0 | 626+0+14+9+11+18+18+21 = **717** | **0** | 1（lib 既有 ignored） |
| B02（复核） | `concurrent_test`、`cross_db_dml_test`、`explicit_tx_test`、`full_table_dml_test`、`group_commit_protocol_test`、`group_tx_session_test`、`statement_cancellation_test`、`upsert_test` | 0 | 10+19+21+12+10+9+9+36 = **126** | **0** | 0 |

- B02 首跑在 `explicit_tx_test::rollback_of_update_then_delete_restores_pre_update_version` 失败（20 passed / 1 failed，点查返回重复行 `[[1,"a"],[1,"a"]]`；此前 concurrent 10/0、cross_db_dml 19/0），与既有 open ISS109 根因（显式事务 UPDATE→DELETE 回滚按 HashSet 顺序重复还原索引条目）一致、非本 change 引入；按 M19 不稳定验证规则整批复核一次，8 目标全部通过（上表 B02，126 passed / 0 failed / 0 ignored），按复核通过记录首跑失败。
- 汇总：2 批 / 16 目标（17 条 `test result:` 行，含 lib 与 bin 各一条）/ **843 passed / 0 failed / 1 ignored**（717+126=843，较父 Cycle 842 多新增用例 1）。
- Lean：None（无形式化义务；未触 `formal/` 或 Lean 契约）。Persisted Evidence 省略（none），未创建 Evidence 目录。

### Experience Candidates

None（本轮无新增候选；B02 首跑命中的既有偶发失败对应已登记 open Issue ISS109，非本 change 引入，见未解决问题）。

### 未解决问题

- 既有 open Issue `ISS109-update-delete-rollback-duplicate-index-entries`（`explicit_tx_test::rollback_of_update_then_delete_restores_pre_update_version` 偶发重复索引条目）：本 change 范围外、非本 change 引入，本 Cycle 未修复；B02 首跑命中、整批复核通过，按 ISS109 文档与 M19 不稳定验证规则记录，留给既有承载流程。
- Iteration 001 的 T4（默认/RC auto-commit 独占串行与 ISS85）、T5（并发写/冲突率基准）、T6（中英文 README、模块边界同步清单与 M19 分批全量）按计划未在本 Cycle 实施；README、模块条目、Issue 处置与全局状态同步留给后续单元。

## Plan Review

- Review Result: accepted

**Findings**

- F1（阻塞 Acceptance Gap A4/A6 已闭合）——路由参与库过期写冲突现在同步毒化逻辑主事务：
  - 代码核对（commit `436b174`）：`src/pipeline.rs:2022-2040` 的 in-tx 通用臂在 `attached_participant.is_some()` 且 `execute_executor` 返回 `Err` 且 `sqlstate == Some("40001")` 时，于 `response?` 返回调用方之前调用 `database.transaction_manager.poison(tx_id).await`（`tx_id` 为逻辑主事务 id），保留原错误 `serialization failure: ` 前缀与 SQLSTATE `40001`；主库单文件路径（`attached_participant == None`）沿用执行器自身毒化，RC 语句视图（无 40001）、普通约束失败与 `DatabaseLocked` 不触发毒化。主库后续入口检查点 `src/pipeline.rs:1765-1771`（in-tx 叶）、`:2534-2540`（`open_rows`）与 `src/database.rs:1178-1189`（`commit_dispatch`）覆盖 RR/Serializable；`commit_dispatch` 毒化分支走 `rollback`（`src/database.rs:1440-1476`，参与者先、主库后中止并释放主库与参与者写闸门），返回 `StorageError::SerializationFailure`（40001 分类）；未改 `src/database.rs` 与执行器/组提交协议，与 Act 声明一致。
  - 测试核对：`tests/default_isolation_test.rs:902-1115` 新增 `default_tx_participant_stale_write_poisons_transaction` 覆盖 A4/A6 全链——主库 tx1 先写主库 `t=9`；路由 `UPDATE o.u ...` 在附加库写闸门等待期间开启参与事务并以附加库 `active_transactions()` 出现参与事务作为确定性同步点（10s deadline 仅作挂起保护）；提交竞争写者后路由语句返回 40001/固定前缀；主库与参与库毒化均为真；后续主库 SELECT、路由 UPDATE 与 `open_rows_in_tx` 均 40001；`main.commit(tx1)` 返回 `SerializationFailure`（`sqlstate() == Some("40001")`/前缀），主库先前写回滚为 0、先提交者附加库值 5 保留，两库 `active_transactions()`/`tx_versions()` 为空、毒化清除；新事务重试读 5 并组提交为 6；同用例直接 `rollback` 路径成功清理并释放两库闸门后可继续写两库并组提交。测试为独立 TempDir、真实路由入口、`--test-threads=1`，不以墙钟 sleep 判定。
  - 独立复跑（HEAD `436b174`，工作区干净；均 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`、`--test-threads=1`、stdin `/dev/null`）：`cargo test --test default_isolation_test -- --test-threads=1` → 14 passed / 0 failed；`cargo test --test cross_db_dml_test -- --test-threads=1` → 19 passed / 0 failed；`cargo test --test group_tx_session_test -- --test-threads=1` → 9 passed / 0 failed；`cargo test --lib commit_by_id_clears_tx_versions -- --test-threads=1` → 1 passed / 0 failed（626 filtered out）。编译仅有既有 `~/.cargo/config` 弃用提示，无新增 Rust 警告。A4/A6 闭合判定成立。
- F2（声明一致与范围）——commit `436b174` 仅修改 `src/pipeline.rs`（+15）、`tests/default_isolation_test.rs`（+331）与本 Cycle 文件的 Act Response（+51），与 Act Response 清单一致；未改 `src/database.rs`、执行器、组提交协议、README、模块条目、里程碑、全局 tasks、SNAPSHOT、M/I/R、Issue，未创建 Evidence 目录；无计划外修改。测试计数核实：`default_isolation_test` 14 用例（较父 Cycle 13 新增 1），`--lib` 626、`--bins` 0、B01 717、B02 126、总计 843 passed / 0 failed / 1 ignored 算术自洽；沿用 Act Response 的 B01/B02 结论（覆盖范围未变化，未重复全量、未取全量锁）。
- F3（偏差与测试形态，非阻塞）——Act Response 偏差仅同用例追加直接 `rollback` 路径与文件头说明，属 Task Definition 允许的可选追加，无实质偏差；测试未删除或弱化既有用例；无身份证明机制、判定层或专用校验脚本；M13（无跨 await 持 std Mutex）、M19（`--test-threads=1`、独立 TempDir、确定性同步点）、M22（无新增 eprintln/println）遵守。
- F4（ISS109 核对，非阻塞）——Act Response 记录的 B02 首跑失败 `explicit_tx_test::rollback_of_update_then_delete_restores_pre_update_version`（20 passed / 1 failed，点查返回 `[[1,"a"],[1,"a"]]`）与既有 open ISS109 根因（显式事务 UPDATE→DELETE 回滚按 HashSet 顺序重复还原索引条目）一致；本 Cycle 与 Iteration 000 均未改 `abort_cleanup_versions`/`restore_tombstone_index_entries` 或 `explicit_tx_test` 行为（`436b174` 仅改 `pipeline.rs` 与 `default_isolation_test.rs`），非本次引入；整批复核通过（126 passed / 0 failed）；不影响 A4/A6 判定，留给既有承载流程；Iteration 001 T6 全量若命中按 M19 Runbook 单批复核并记录首跑失败，不修复。
- F5（非阻塞，Iteration 001 T5 旧语义基线残留）——定向审计发现 `tests/caller_operation_test.rs::abandoned_call_future_registers_guard_and_next_write_reclaims` 仍以 auto-commit SELECT 轮询 CALL handler 的未提交写（`:448-458` 注释“语句未提交版本对无快照读可见”）；MS69 默认 RR auto-commit 读为语句视图（`src/database.rs:1030-1048`，`src/transaction/snapshot.rs:46-58,71-91` `is_visible` 要求已提交），未提交行按合同不可见，导致当前测试失败：`cargo test --test caller_operation_test -- --test-threads=1` → 14 passed / 1 failed（`tests/caller_operation_test.rs:455` `handler write never became visible`，5.08s）。属 T1 已批准语义下的旧语义测试基线残留（非产品缺陷、非 A4/A6 缺口），tasks.md Iteration 001 T5“基线残留收口”已覆盖；不阻塞本 Cycle accepted，已写入 Iteration 001 T5 Task Definition（改用 handler Notify 确定性同步点并保留放弃/回收/重开断言）。
- F6（非阻塞，Iteration 001 T4 预备事实）——静态核对 T4 将修改的写闸门语义：`tests/statement_cancellation_test.rs::concurrent_statement_does_not_abort_other_statement_tx` 断言两条 auto-commit 写重叠执行期间 A 事务保持活跃；T4 独占 auto-commit 写闸门会使 B 在写闸门排队到 A 提交后执行，该断言将随新合同失效；同文件 `:33-36` 注释仍称默认 RR `statement_snapshot` 返回 `None`。已写入 Iteration 001 T4 Task Definition 作为必要的旧基线改写（保留两条语句均成功、无中止/回收破坏的数据完整性断言）；`tests/ddl_rewrite_consistency_test.rs:723` 旧语义注释纳入 T5 静态审计。均不阻塞当前 Cycle。

**Evidence**

- 提交与 diff：`436b174`（`git show --stat 436b174`：3 files changed, 396 insertions(+), 1 deletion(-)）；工作区干净。
- 代码：`src/pipeline.rs:2022-2040`（参与库 40001 传播毒化）、`:1765-1771`、`:2534-2540`；`src/database.rs:1178-1189`、`:1440-1476`；`tests/default_isolation_test.rs:802-1115`。
- 命令与实际结果（Plan Review 独立运行，均 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`、`--test-threads=1`）：
  - `cargo test --test default_isolation_test -- --test-threads=1` → 14 passed / 0 failed / 0 ignored。
  - `cargo test --test cross_db_dml_test -- --test-threads=1` → 19 passed / 0 failed。
  - `cargo test --test group_tx_session_test -- --test-threads=1` → 9 passed / 0 failed。
  - `cargo test --lib commit_by_id_clears_tx_versions -- --test-threads=1` → 1 passed / 0 failed（626 filtered out）。
  - `cargo test --test caller_operation_test -- --test-threads=1` → 14 passed / 1 failed（`abandoned_call_future_registers_guard_and_next_write_reclaims`，`:455`；见 F5）。
- 沿用（来源 Act Response，覆盖范围未变化）：RED/GREEN `default_tx_participant_stale_write_poisons_transaction`（RED 0.03s 失败于主库未毒化；GREEN 1 passed）与受影响回归 B01 717/0/1、B02 复核 126/0/0（首跑 ISS109 失败记录见 F4）；未运行仓库级全量，未取 `full-test.lock`。
- 权威参考：`.agents/issues/ISS109-update-delete-rollback-duplicate-index-entries.md`（open，根因与现场一致）；`tasks.md` Iteration 001 Map（T4–T6）。

**Follow-up Decision**

判 `accepted`：Iteration 000 的 A4/A6 跨文件缺口已由 `default_tx_participant_stale_write_poisons_transaction` 与既有毒化/回滚检查点闭合，A1–A9 全部满足（A9 的基准、README、M19 全量收尾与旧语义基线残留按 tasks.md 归入 Iteration 001 T5–T6），无阻塞 finding；F3/F4/F5/F6 为非阻塞记录，F5/F6 已落入后继 Iteration 的 Task Definition。Iteration Plan 与 design/proposal 不变；按迭代推进协议展开下一个逻辑 Iteration 001（T4/T5/T6）的 `000-initial.md`，自包含 Plan Context 并通过 Gate 2（`ready`）。本 Cycle 无 Issue 候选；无需求用户拍板事项。

**Next Cycle**

None

**Next Iteration**

`.agents/changes/2026-12-21-ms69-default-isolation-concurrency/iterations/001-concurrent-write-and-delivery/000-initial.md`
