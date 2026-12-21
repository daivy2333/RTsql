# Iteration 001 / Cycle 000: 默认/RC auto-commit 写独占串行、基准与交付收口

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T4, T5, T6
- Inherited scope: Iteration 000（`iterations/000-default-rr-contract/000-initial.md` 与 `001-rework.md`，最终 Plan Review 判 accepted）已交付并保持的默认 RepeatableRead 合同与 A1–A9；proposal R4 的 auto-commit 等待面、R5、R7；design D4（auto-commit 写独占串行/ISS85）、D6（兼容、基线、基准与文档）、D7（责任边界与收尾同步清单）；MS69 条目 Scope/Exit criteria 中的默认/RC 并发 auto-commit 写正确性、并发写/冲突率基准、中英文 README、M19 分批全量收尾。
- Excluded scope: 对已接受的 Iteration 000 行为的返工（除 T5/T6 按 R7 改写锁定旧默认语义的基线断言/注释外不改产品行为）；T1–T3；进程内并行多写者与跨进程多写者（I103/非本阶段）；自研 server 协议（MS75+）；事务终局/持久化/取消合同（MS70）；显式事务 DDL 可回滚（MS71）；完整性能基准套件（MS78）；索引条目多版本化/墓碑索引；DDL 冲突判据与 DDL 回滚；文件/WAL/页格式或数据迁移；语句级隔离级别入口；Lean 路线 change（`formal/` 与另一 worktree 分支不动）；模块条目、里程碑、全局 tasks、SNAPSHOT、M/I/R、Issue 的直接编辑（本 Iteration 只交付同步清单，由后续收尾单元写入）；身份证明机制、判定层或专用校验脚本。

**Applicable M**

- M13（async 执行风格）：async 路径不持 `std::sync::Mutex` 跨 `.await`；闭包内禁止 `.await`（FnOnce 非 async 编译期强制）；BufferPool 闭包内禁止递归调用其他 BufferPool 方法；BTree 写操作通过 `BTree::from_root()` + `spawn_blocking` 隔离。
- M19（测试执行与验证命令）：全量回归验证 SHALL 分批执行：测试目标（`--lib`/`--bins` 与各集成测试文件）按确定性顺序分组，每组一次独立的 `cargo test … --test … -- --test-threads=1` 调用，批间顺序执行、同一时刻只有一批在跑；SHALL NOT 用一次无目标过滤的全量调用跑完（无论串行还是默认并行度），SHALL NOT 用默认并行度跑任何全量批次。批大小按机器能力调整（经验值 8–12 个目标/批）；分组顺序固定（如目标名字典序），保证覆盖可核对、不重不漏。单次目标验证（`--test <name>`、单独 `--lib` 等非分批运行）同样使用 `--test-threads=1` 串行执行；SHALL NOT 用默认并行度跑任何测试调用（含单元测试与定向运行）。新增测试 SHALL 保持「单用例自带独立 TempDir 现场」形态，不依赖并行度，也不得引入对执行顺序、并发度或批次边界的假设。验证记录中的全量结论 SHALL 注明分批执行方式并保留各批的 passed/failed 计数；全量 Gate 等价于「全部批次各自 0 failed」，缺一批不得声明全量通过。
- M20（范围外缺陷的承载闭环约束）：实施或探索中发现的、当前 change 范围外的实质缺陷，SHALL 走完整承载闭环——登记 Issue（`experience-recorder`）→ 建 change（`plan`）→ 实施修复（`act`）→ 收尾（`docs-maintainer`）；SHALL NOT 只做等级分类（严重度、优先级）后搁置。承载落点按缺陷所在层确定；发现方只报告与移交，不在当前 change 内扩范围修复；当前 change 的验收面只覆盖本 change 范围内的行为。
- M22（模块向统一诊断报告信息的接口约定）：诊断经单一门面模块（`rtsql::diagnostics`）收发；各模块不得新增 `eprintln!`/`println!` 直写出口。数据模型与采集接线沿用 `rtsql::diagnostics` 既有门面；诊断只观察，不改变 SQL 结果、错误文本与 SQLSTATE；错误继续走 `Result` 返回值（错误不是诊断事件）；SQLSTATE 三源分类不变。
- M23（自动调度中途缺陷的就地承载约束）：autopilot goal 驱动派发工作（含 change 规划与实施）中途发现的当前 change 范围外实质缺陷，由 `experience-recorder` 直接登记 Issue 后，不为该缺陷另建 change、不推回路线重排，由 `plan` 在当前 change 的 Iteration Map 追加新 Iteration 承载修复（发现后追加，不预建）；`autopilot` 按正常状态路由推进至 Review accepted。缺陷超出该承载方式（需新需求裁定、修改已批准 Acceptance 或扩大 goal 范围）时，子代理停止并回报用户决定，不自动扩权。
- M24（领域判断分叉的专家决策路径）：遇到需要领域判断的分叉（语义选择、契约形式、模型结构、验证策略、对齐方式、工具取舍等）时不上问用户，改为按 `plan` 技能的 `references/expert-consultation.md` 咨询对应只读专家，采用专家建议作为决策依据；调用方负责核实建议、作出决定，并把所选方案、理由与被替代方案记录进既有产物（design、Task Definition、Review Findings 或 Act Response）。专家只返回建议，不修改项目文件、不推进流程；仍然停下回报用户的只有四类：扩大 goal 范围、不可逆操作或数据迁移、修改已批准 Acceptance、触及跨模块公共面且确需用户拍板。

**Objective**

完成 Iteration 001：默认 RepeatableRead 与 ReadCommitted 的 auto-commit 写形状语句一律取独占写闸门并持至语句事务提交/回滚完成（主库叶、路由附加目标、`CALL` 写形状同判），并发同行自增串行等价、并发同主键插入恰一行且一条 `Duplicate key`，零预算等待仍 `DatabaseLocked`（无 SQLSTATE）且释放后重试成功（ISS85 关闭）；`benches/concurrent_bench.rs` 更新为覆盖默认 auto-commit 串行写吞吐与显式 RR 同行冲突重试率并可运行冒烟；锁定旧默认语义的测试基线残留（含 Review 记录的 `caller_operation_test` 与 T4 引起的 `statement_cancellation_test` 并发写重叠断言）按新合同改写并记录；中英文 README 与实际合同一致；交付模块边界同步清单；持 `<git-common-dir>/full-test.lock` 完成 M19 分批全量，全部批次 0 failed。

**Investigation Facts**

- Starting point: worktree `/home/daivy/projects/RTsql-changes/2026-12-21-ms69-default-isolation-concurrency`，分支 `changes/2026-12-21-ms69-default-isolation-concurrency`，HEAD `436b174`（Iteration 000 / Cycle 001 accepted，工作区干净）。Iteration 000 已交付默认 RR begin 快照读、过期写 40001/毒化、路由参与库 40001 毒化主事务传播、写闸门终态交接、`commit_by_id` 账目清理；Review 定向复跑：`default_isolation_test` 14 passed / 0 failed、`cross_db_dml_test` 19 / 0、`group_tx_session_test` 9 / 0、`--lib commit_by_id_clears_tx_versions` 1 passed / 0 failed（626 filtered）。当前 `ls tests/*.rs | sort` 共 203 个文件；本 Iteration T4 新增 `tests/default_concurrency_test.rs` 后预计 204 个文件。
- auto-commit 写闸门现状：`src/pipeline.rs:616-648` 定义 `WriteGatePolicy::{Acquire, Held}` 与 `AutoCommitWriteGate::{Shared, Exclusive}`；`AutoCommitWriteGate::acquire(db, isolation)` 当前仅 `Serializable` 取 `Exclusive`（`db.acquire_write_gate()`），`RepeatableRead | ReadCommitted` 取 `Shared`（`db.acquire_write_gate_shared()`）。主库叶 `execute_stage_routed_gated` 在 `src/pipeline.rs:681-684` 用 `database.isolation` 取闸门；路由 DML 附加目标臂在 `:967-969` 对 `target_db` 用 `database.isolation` 取闸门（`!std::ptr::eq(target_db, database)` 防主库回落双取）；`write_plan_kind`（`:1128-1151`）覆盖 Insert/Upsert/InsertSelect/Update/Delete/DDL 与 `PhysicalPlan::Call`（`:1148`），读计划返回 `None` 不取闸门；显式事务首写 `:1785-1803` 取独占并登记，参与库闸门 `:1828-1831` 与 `OperationContext::write_row` `:3332-3335` 已取独占；`InsertSelect` 归一递归以 `WriteGatePolicy::Held` 防重入。`Database::acquire_write_gate_shared` 定义在 `src/database.rs:1949-1968`，全仓唯一消费者是 `src/pipeline.rs:644`；`AutoCommitWriteGate::Shared` 无其他消费者；`backup_to` 在 `src/database.rs:1764` 直接 `self.write_gate.write().await`；`DatabaseLocked` 文案与 `sqlstate: None` 在 `acquire_write_gate`（`:1923-1947`）。Iteration 000 已完成写闸门终态后释放：`src/database.rs:1173-1207`（单文件提交）、`:1212-1260`（组提交成功收敛/失败中止后释放）、`:1305-1341`（回收）、`:1440-1476`（rollback 参与者先主库后）、`src/transaction/group.rs:145-171`（abort_member）；锁序 `write_gate → session_gate`；无残闸与取消释放由既有测试约束。
- 现有并发/闸门测试与适配面：
  - `tests/serializable_isolation_test.rs:850-882` `serializable_auto_commit_increments_are_serial`（10 轮 `tokio::join!` 两条自增，终值 2、恰一行）与 `:884-923` 零预算 `DatabaseLocked` 形态是并发测试先例。
  - `tests/single_writer_guard_test.rs` 共 18 用例：`:316-362` `auto_commit_write_times_out_while_tx_holds_gate`（RR 零预算 auto-commit 写等显式事务独占闸门）、`:405-1154` 组提交/回滚/CALL/路由目标互斥与无残闸、`:1156+` 主库目标路由写与 InsertSelect 递归不受附加闸门影响；`tests/statement_cancellation_test.rs:287-346` `concurrent_statement_does_not_abort_other_statement_tx` 当前断言 A（auto-commit `INSERT INTO t2 SELECT id FROM t`）运行期间 B（同句柄 auto-commit `INSERT INTO t3 VALUES (1)`）可执行到完成且 A 事务保持活跃——该断言依赖共享写闸门并发写重叠；T4 独占写闸门会使 B 在写闸门排队到 A 提交后执行，该用例需按新合同改写（保留两语句均成功、无中止/回收破坏的数据断言），同文件 `:33-36` 注释仍称默认 RR 无快照也需同步。`tests/non_int_primary_key_test.rs:677-704` `concurrent_same_key_inserts_one_success_one_duplicate`（默认 RR TEXT 主键并发同键插入，恰一成功一重复、行数 1）为既有并发断言；`tests/index_write_atomicity_test.rs:224+` 与 `tests/diagnostics_wait_test.rs:282-310` 的并发写仅断言两写都成功/摘要独立，独占串行下仍成立；`tests/prepared_statement_test.rs:317-360` 并发不同键预编译插入同理。
  - 旧默认语义基线残留（Review 独立复跑确认）：`tests/caller_operation_test.rs:426-482` `abandoned_call_future_registers_guard_and_next_write_reclaims` 在 `:448-458` 以 auto-commit `SELECT id, v FROM t` 轮询 CALL handler 的未提交写；MS69 默认 RR auto-commit 语句视图（`src/database.rs:1030-1048`，`src/transaction/snapshot.rs:46-58,71-91` `is_visible` 要求已提交）使未提交行不可见，当前运行 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test caller_operation_test -- --test-threads=1` → 14 passed / 1 failed（`:455` `handler write never became visible`，5.08s）。属 T1 已批准语义下的旧语义测试基线残留，不属产品缺陷；由 T5 改写为 handler `Notify` 确定性控制点，保留放弃/回收/重开断言。`tests/ddl_rewrite_consistency_test.rs:723` 注释仍写"无快照的扫描"（该用例以 `anchor_narrow_copy_written` 存储链锚点定位、回收后扫描，不依赖未提交可见性）；纳入 T5 静态审计同步注释。`tests/single_writer_guard_test.rs` 的 `attached*` 可见性注释已在 Iteration 000 改写。
- 基准现状：`benches/concurrent_bench.rs` 有 `bench_concurrent_read`（concurrency 1,4,8,16,32；每 worker 50 次 PK 点查）、`bench_concurrent_write`（1,4,8,16；每 worker 50 条不同键 `INSERT`，`CONCURRENT_COUNTER` 分配键）、`bench_concurrent_mixed`（80 读 + 20 写，1,4,8,16；写用 `CONCURRENT_COUNTER`）、`bench_concurrent_conflict`（4,8,16；`BenchmarkId::new("update_same_rows", concurrency)`，每 worker 50 条 auto-commit `UPDATE bench SET value = value + 1 WHERE id = {i % 10}`，忽略执行结果）四组，`criterion_group!` 注册四者；共用夹具在 `benches/common/mod.rs`（`setup_db`/`create_test_table`/`insert_rows`/`cleanup_db`）。当前基准未区分默认 auto-commit 独占串行吞吐与显式 RR 同行冲突重试率，也无成功/冲突重试计数；设计 D6 要求保留读/写/混合组并让 `concurrent_conflict`/并发写组覆盖两者，验证为 `cargo bench --bench concurrent_bench -- --test` 冒烟（不跑长基准、不做前后对比结论）。
- README 现状（与真实合同不符的三处）：`README.md:326` MVCC 行仅写 "Repeatable Read by default; opt-in Read Committed and Serializable through `Database::open_with_isolation`."；`:372-375` 库 API 行中 `:373` 写 "`Database::open_with_isolation(path, level)` — select Repeatable Read or Read Committed."（漏列 Serializable）；`:439` Known limitations 写 "Serializable isolation is available ...; the default Repeatable Read level is unchanged. Its conflict criterion is conservative... Parallel multi-writer execution and cross-process writers are not provided, and DDL is not covered by the serializability guarantee."。`README.zh-CN.md:326,372-375,439` 为对应中文文本。两文件 grep 其余命中（`:353` UPDATE 右值旧值快照、`:430` SQLite 对比 "snapshot"、`:448` 链接）不属本同步范围。`Build and test` 段（`:390-400`）不属 design D6 的 README 同步范围，不改。
- 模块条目现状（只读参考，本 change 分支不改文件）：`MOD01-database.md` 行为写"Serializable 事务的冲突毒化……库级写闸门区分独占与共享写持有（Serializable auto-commit 写取独占类）"；`MOD02-pipeline.md` 写"Serializable 下显式事务首写冲突……auto-commit 写语句取独占写闸门串行，默认级别行为不变"；`MOD04-executor.md` 仅泛述"按当前语句快照产出可见行"；`MOD06-transaction.md` 描述 RC/Serializable 边界，未写默认 RR 合同与全部终结路径清理；`MOD05-storage.md` 描述"页缓存管理页访问、脏页与页面级可见性摘要"（T1 移除了快照读的 `all_visible` 跳过，仍属内部实现，外部边界未变）。design D7 要求 T6 在 Act Response 交付模块边界同步清单（MOD01/02/04/06）与 ISS85/86/87 处置证据，供后续 docs-maintainer/experience-recorder 同步。
- 全量验证环境与配方：worktree 的 `git rev-parse --git-common-dir` = `/home/daivy/projects/RTsql/.git`；仓库级锁路径 `<git-common-dir>/full-test.lock`（OS 排他锁，公共规则要求第一批开始前获取、持至最后一批结束，成功/失败/取消/中断释放；锁文件不属于工作区或版本库）。`.agents/runbooks/m19-batched-full-regression.md` 定义分批规则：执行时 `ls tests/*.rs | sort` 的实际文件数为 N，文件批数 B = ceil(N / 12)，前 (B×12 − N) 批各取 11 个文件、其余各取 12 个（每批 8–12 个文件）；`--lib --bins` 单独成第 B+1 批；每批一次独立 cargo 调用、批间严格串行、`--test-threads=1`、`CARGO_TERM_COLOR=never`、`CARGO_BUILD_JOBS=2`、stdin 重定向 `/dev/null`；逐批记录退出码与 `^test result: `（冒号后有一个空格）的 passed/failed/ignored 计数，并做覆盖对账 missing 0 / extra 0 / duplicate 0；目标数与 `test result:` 行数不同（`--lib --bins` 一批产出 lib 与 bin 两条摘要行）。参考规模：当前 N=203 ⇒ B=17，1 批 ×11 文件 + 16 批 ×12 文件 + 1 批 lib/bins = 18 批；T4 新增 `default_concurrency_test.rs` 后预计 N=204 ⇒ B=17，17 批 ×12 文件 + 1 批 lib/bins = 18 批（执行时按实际 N 重算并记录）。Rust Runbook 未声明锁命令，按公共规则使用平台原生排他锁（如 `exec 9>"$(git rev-parse --git-common-dir)/full-test.lock"; flock 9`，阻塞等待至锁释放或用户取消；等待期间不启动任何批次；无法加锁/取消按停止条件停止）。已知 open ISS109（`explicit_tx_test::rollback_of_update_then_delete_restores_pre_update_version` 偶发重复索引条目）可能在全量批次命中，按 M19 Runbook 单用例/整批复核一次并记录首跑失败，不修复。
- 已确认约束：机器内存约 7.6 GiB；不得并行启动多个 cargo 构建/测试批次，不与 Lean 路线并发全量；M13 禁止跨 await 持 `std::sync::Mutex`；M22 禁止在 `src/` 新增 `eprintln!`/`println!` 直写；本 Iteration 不改 WAL/页/文件格式或新增依赖。规划阶段只读静态核对，未运行测试或基准；T4–T6 的 RED/GREEN、基准冒烟与 M19 全量由 Act 执行并记录。

**Implementation Guidance**

1. 顺序固定为 T4 → T5 → T6：T4 定稿隔离级别闸门行为与并发测试；T5 基于 T4 行为更新基准并收口旧语义基线残留（含 `caller_operation_test` 与旧注释审计）；T6 基于 T4/T5 定稿结果同步中英文 README、交付模块同步清单并执行持锁 M19 分批全量。
2. T4 采用 clean cutover：`AutoCommitWriteGate` 仅保留独占获取（或直接持有 `OwnedRwLockWriteGuard<()>`），删除 `Shared` 变体与 `acquire_write_gate_shared`，不要保留第二套共享获取约定；两叶与路由目标臂仍使用 `database.isolation` 调用同一构造点，不改变 `write_plan_kind` 枚举、读路径不取闸门、`WriteGatePolicy::Held` 递归行为与 `backup_to` 的直接 `write().await`。同步更新 `src/pipeline.rs` 与 `src/database.rs` 中"默认级别共享类"的过时注释。
3. T5 的显式 RR 冲突重试基准必须走真实 `Database::begin`/`execute_in_tx`/`commit`/`rollback` 入口：只在 SQLSTATE `40001` 时回滚并新建事务重试，其他错误直接失败（不得吞错）；固定每个 worker 的成功次数上限保证 `--test` 冒烟可终止；不新增输出通道或判定层。
4. T6 的全量锁必须在同一 shell 会话中于第一批前获取并把同一个排他锁持有到末批结束（批间不释放），等待策略与记录格式按公共规则与 `act` 验证规则；`flock` 阻塞等待期间不启动任何测试；每个批次单独一次 cargo 调用，批内与批前批后都不得并发 cargo。

**Task Definitions**

### T4: 默认/RC auto-commit 写独占串行与并发写回归

- Requirement/Scenario: R5（S9、S10、S11、S12）、R4（auto-commit 等待面）、R7（兼容与旧基线改写）；design D4；ISS85。
- Depends on: Iteration 000（T1–T3 accepted；闸门终态交接、快照与毒化语义已完成）。
- Targets: `src/pipeline.rs::AutoCommitWriteGate`（枚举、`acquire`、`execute_stage_routed_gated` 主库叶与路由 DML 附加目标臂调用点及过时注释）；`src/database.rs::acquire_write_gate_shared`（删除）与 `write_gate` 相关注释；`tests/default_concurrency_test.rs`（新增）；`tests/statement_cancellation_test.rs::concurrent_statement_does_not_abort_other_statement_tx` 与文件头旧 RR/共享闸门注释（按新合同改写）。
- Current behavior:
  - `AutoCommitWriteGate::acquire`（`src/pipeline.rs:633-648`）仅 Serializable 取独占；RepeatableRead 与 ReadCommitted 取共享写闸门（`acquire_write_gate_shared`，`src/database.rs:1949-1968`，仅此唯一消费者），同一库上并发 auto-commit 写语句可同时持共享 guard，出现 ISS85 形态（丢失更新、`Key not found`、同一主键两条可见行）。路由附加目标按主会话 isolation 同判（`:967-969`）；`CALL` 经 `write_plan_kind`（`:1148`）取主库叶闸门；`write_row` 参与写与显式事务已取独占。
  - `tests/statement_cancellation_test.rs:287-346` 依赖两条 auto-commit 写重叠执行（B 在 A 活跃期间运行并断言 A 事务仍活跃），该基线将在独占写闸门下失效；同文件 `:33-36` 注释称默认 RR 无快照，与实际实现不符。
- Required behavior:
  - 所有隔离级别（RepeatableRead、ReadCommitted、Serializable）的 auto-commit 写形状语句（`write_plan_kind` 覆盖的 INSERT/UPSERT/INSERT...SELECT/UPDATE/DELETE/DDL/TRUNCATE/CALL，含路由附加目标 DML）在目标库一律获取**独占**写闸门（`acquire_write_gate`），guard 持至该语句隐式事务提交/回滚完成（含错误返回与 future 取消析构），语句结束即释放；读语句不取写闸门。主库叶与路由附加目标同判；`std::ptr::eq` 主库回落不双取；`WriteGatePolicy::Held` 的 INSERT…SELECT 归一递归不重取。`AutoCommitWriteGate::Shared` 与 `Database::acquire_write_gate_shared` 删除且全仓无引用/无死代码；不新增第二套闸门、注册表、配置项或重试逻辑。
  - 并发默认 RR auto-commit 同行自增（固定 10 轮，每轮重置 0 后 `tokio::join!` 两条 `UPDATE t SET n = n + 1 WHERE id = 1`）每轮两条都成功、终值 2、`SELECT id,n FROM t` 恰一行；无 `Key not found`、40001 或丢失更新。默认 RR 并发同主键 INSERT（10 轮、每轮新键）每轮恰一条成功、另一条 `Duplicate key` 且 `sqlstate: None`，每键恰一行、无重复可见行。ReadCommitted 并发自增同样 10 轮串行等价且语句视图跨语句可见已提交行不变（无 40001）。两独立主库句柄共享同一附加库时，经真实路由入口并发 auto-commit `UPDATE o.u SET n = n + 1 WHERE id = 1` 10 轮每轮两条均成功、附加库终值 2、恰一行。零预算默认 RR 库中，一个 auto-commit CALL 写语句持闸门期间（handler 在 `ctx.write_row` 后以 `Notify` 控制点暂停），同句柄第二条 auto-commit 写立即返回 `DatabaseLocked`（文案含 `database is locked`，`sqlstate: None`），放行 CALL 后重试第二条成功且两写都落地；显式事务持闸门时 auto-commit 写同样 `DatabaseLocked`（`sqlstate: None`），tx 提交后重试成功并读回提交值（R4/S12）。
  - 既有契约保持：显式事务/参与库/CALL 写闸门互斥与释放、`backup_to` 停写窗口、锁序 `write_gate → session_gate`、`DatabaseLocked` 文案/无 SQLSTATE/超时预算语义、Serializable 保守全局判据与 40001 毒化、普通约束错误面、取消/放弃语句后零残闸、主库目标路由写与 INSERT…SELECT 归一递归单次取闸。`tests/statement_cancellation_test.rs::concurrent_statement_does_not_abort_other_statement_tx` 改写为新合同：并发提交两条 auto-commit 写（A=`INSERT INTO t2 SELECT id FROM t`、B=`INSERT INTO t3 VALUES (1)`）在独占闸门下串行完成，两条均成功（A 写入 `SOURCE_ROWS` 行、B 写 1 行），无中止/回收破坏与行丢失，活跃集清空；移除"B 运行期间 A 事务保持活跃"的旧重叠断言，更新文件头与 `setup_with_isolation` 的 RR 注释；其余 8 个用例断言保持（`abandoned_*`、显式事务、超时、会话继续可用等）。
- Preserve: Iteration 000 已交付的 A1–A9 全部行为（默认 RR begin 快照读与 DML 读路径、过期写 40001/毒化与 COMMIT 回滚/ROLLBACK、路由参与库毒化传播主事务、写闸门终态后释放、`commit_by_id` 清理、RC 语句视图、Serializable 保守判据与跨文件组中止）；`backup_to` 停写窗口与 `session_gate` 锁序；WAL/页/VersionHeader 格式、事务 id 单调、组提交协议；`DatabaseLocked` 文案与 `sqlstate: None`；普通约束错误与 40001 边界；现有测试不删除、不弱化（仅按新合同改写上述一条旧并发重叠断言并记录）。
- Forbidden: 不改快照/可见性/隔离级别语义或新增隔离级别；不引入并行多写者、跨进程写、行锁、SSI 或自旋重试；不增加新闸门/配置开关/独立共享获取路径；不修改写闸门释放时序与锁序；不修改 WAL/恢复/页格式；不修改 README、模块条目、里程碑、全局 tasks、SNAPSHOT、M/I/R、Issue（README 属 T6）；不提前实施 T5/T6 的基准、文档或全量。
- Test:
  - 新增 `tests/default_concurrency_test.rs`（每用例独立 TempDir，真实 lib/路由入口，`--test-threads=1`）：
    - `default_auto_commit_increments_are_serial`：默认 RR `t(id INT PRIMARY KEY, n INT)` 种子 `(1,0)`；10 轮先重置 `n=0`，每轮 `tokio::join!` 两条 `UPDATE t SET n = n + 1 WHERE id = 1`；两条均 `Ok`，`SELECT id, n FROM t` == `[[1,2]]` 恰一行；不断言墙钟时间。
    - `default_auto_commit_duplicate_insert_keeps_one_row`：默认 RR 空表 `t(id INT PRIMARY KEY, n INT)`；10 轮键 `round + 1`，每轮 `tokio::join!` 两条 `INSERT INTO t VALUES (k, round)`；每轮恰一条 `Ok`、一条 `Err` 且 `err.message` 含 `Duplicate key`、`err.sqlstate == None`；断言表行数 10 且每键点查/行集恰一行（无重复可见行）。
    - `read_committed_auto_commit_writes_are_serial`：`Database::open_with_isolation(path, IsolationLevel::ReadCommitted)` 同 10 轮并发自增，两条均 `Ok`、终值 2、恰一行；另断言 RC 显式事务/auto-commit 语句视图跨语句可见新提交（既有 RC 语义不变）。
    - `routed_auto_commit_writes_are_serial`：两独立主库（默认 RR，各自文件）共享同一附加库 `Arc<Database>`（路由键 `"o"`，附加表 `u(id INT PRIMARY KEY, n INT)` 种子 `(1,0)`）；10 轮重置 `u(1)=0`，每轮两主库各自经 `plan_stage_routed`/`execute_stage_routed` 并发执行 `UPDATE o.u SET n = n + 1 WHERE id = 1`；两条均 `Ok`，附加库 `SELECT id, n FROM u` == `[[1,2]]` 恰一行；无 `Key not found`/40001；语句完成后两库无残闸（随后普通写成功）。
    - `default_auto_commit_writes_exclude_each_other`：默认 RR 零预算库（`Database::open_with_lock_wait(..., RepeatableRead, None, Some(Duration::ZERO))`），种子 `t(1,0)`；注册 0 参 CALL handler：`ctx.write_row("t", vec![Int(2), Int(20)])` 后 `landed.notify_one()` 并等待 `release.notified()`；spawn `db.clone().execute_sql("CALL hold_gate()")`，等待 `landed` 后在原句柄执行 `INSERT INTO t VALUES (3, 30)`，断言返回 `DatabaseLocked` 且 `sqlstate == None`；`release.notify_one()`，CALL 成功提交，随后重试 `INSERT INTO t VALUES (3, 30)` 成功；最终 `t` 含 `(1,0),(2,20),(3,30)`。实现前共享闸门允许第二条写成功，构成确定性 RED。
    - `default_auto_commit_write_times_out_behind_explicit_tx`：默认 RR 零预算库，tx1 显式事务首写 `UPDATE t SET n = 10 WHERE id = 1` 持闸门；auto-commit `INSERT INTO t VALUES (2, 20)` 返回 `DatabaseLocked` 且 `sqlstate == None`；`commit(tx1)` 后同一 auto-commit 写成功，`SELECT n FROM t WHERE id = 1` == 10（R4/S12）。
  - RED 命令与预期：`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test default_concurrency_test -- --test-threads=1 < /dev/null` 在实现前至少 `default_auto_commit_writes_exclude_each_other` 确定性失败（第二条写成功而非 `DatabaseLocked`），并发自增/同键插入/路由并发按固定轮次预期暴露丢失更新/`Key not found`/重复行；不得以墙钟 sleep 或扩大并行度判定，若竞态未触发可增加固定轮次（上限每测试 20 轮）但不得弱化断言。GREEN 命令与通过条件：同命令全部用例 0 failed。
  - 结论性断言 `tests/statement_cancellation_test.rs` 改写后：`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test statement_cancellation_test -- --test-threads=1 < /dev/null` → 9 passed / 0 failed。
  - 受影响目标定向回归（M19 两批，每批一次独立调用、`--test-threads=1`、批间串行、`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`、stdin `/dev/null`）：B01 `--lib --bins default_concurrency_test default_isolation_test serializable_isolation_test single_writer_guard_test isolation_level_test statement_cancellation_test`；B02 `cross_db_dml_test caller_operation_tx_test group_tx_session_test group_commit_protocol_test explicit_tx_test concurrent_test full_table_dml_test upsert_test`；每批退出码 0 且 failed 0 才通过。`caller_operation_test` 不在 T4 回归内（其已知 T1 旧语义基线失败由 T5 改写并回归，不属 T4 回归）。
  - 失败含义：仍存在共享写并发（丢失更新/重复行/互斥断言失败）、闸门双取或残留导致超时、旧重叠断言未按新合同改写，或破坏 Iteration 000/Serializable/RC/显式事务契约。
- Additional verification: 无额外人工项；不运行全量（T6 归属）。

### T5: 并发写/冲突率基准更新与旧语义基线残留收口

- Requirement/Scenario: R7（S16 的基准与基线部分）；design D6、D7（基准与旧基线）；ISS85 证据辅助。
- Depends on: T4（闸门与并发行为定稿）。
- Targets: `benches/concurrent_bench.rs`；`tests/caller_operation_test.rs::abandoned_call_future_registers_guard_and_next_write_reclaims`（改写旧语义等待）；`tests/` 旧默认语义残留静态审计（注释/断言，如 `tests/ddl_rewrite_consistency_test.rs:723` 的"无快照的扫描"注释）；不改产品代码。
- Current behavior:
  - `benches/concurrent_bench.rs` 四组基准如 Investigation Facts：`concurrent_conflict` 只有 auto-commit 同行 `update_same_rows`（忽略执行结果），无显式 RR 同行冲突重试测量，也无成功/冲突重试计数；`concurrent_write`/`concurrent_mixed` 在 T4 后将自然反映默认 RR auto-commit 独占串行吞吐，但注释未同步。
  - `tests/caller_operation_test.rs:448-458` 以 auto-commit SELECT 轮询 CALL handler 未提交写，当前（Review 复跑）14 passed / 1 failed（`:455` `handler write never became visible`）；`tests/ddl_rewrite_consistency_test.rs:723` 注释仍以旧"无快照扫描"描述行为（测试本身以存储链锚点定位、回收后扫描）。
- Required behavior:
  - 改写 `tests/caller_operation_test.rs::abandoned_call_future_registers_guard_and_next_write_reclaims`：CALL handler 在 `ctx.write_row("t", ...)` 完成后以确定性控制点（`tokio::sync::Notify` 或 oneshot）通知测试，测试等待该通知（`tokio::time::timeout` 仅作挂起保护，不作通过判据），随后 `handle.abort()` 触发隐式事务守卫登记，下一写 `INSERT INTO t VALUES (2, 'after')` 触发回收（`expect_affected` 成功），断言回收后 `SELECT id, v FROM t ORDER BY id` 仅 `(2,'after')`，关闭重开后仍仅 `(2,'after')`；更新 `:448` 处旧语义注释。保留原用例的放弃/回收/重开意图与断言。
  - 更新 `benches/concurrent_bench.rs`：保留 `concurrent_read`、`concurrent_write`、`concurrent_mixed` 三组及既有公共夹具；`concurrent_write`/`concurrent_mixed` 注释/说明同步默认 RR auto-commit 独占串行语义（测量值即串行化后的吞吐，不修改其真实入口与工作负载形态）。`concurrent_conflict` 组保留默认 RR auto-commit 同行更新基准（现有 `update_same_rows` 形态，concurrency 4/8/16），并新增显式 RR 同行冲突重试基准（独立可辨识 BenchmarkId，如 `explicit_rr_retry`，concurrency 4/8/16）：每个 worker 经真实 `Database::begin()` → `execute_in_tx("UPDATE bench SET value = value + 1 WHERE id = {i % 10}", &tx)` → `commit(tx)`；若语句或提交返回 `sqlstate == Some("40001")` 则 `rollback(tx)` 并新建事务重试，其他任何错误直接 panic/不得吞错；每 worker 固定成功提交次数（如 10 次）后结束并 join 全部 worker，保证 `--test` 冒烟可终止；以原子计数统计成功提交数与 40001 冲突重试数并反映为吞吐/基准组指标（不新增日志输出通道，不违反 M22）。
  - 旧语义基线静态审计：以 grep/阅读核对 `tests/` 中残留的旧默认语义描述或断言（至少包括 `tests/caller_operation_test.rs`、`tests/ddl_rewrite_consistency_test.rs:723`）；仅更新确属被 MS69 批准合同取代的注释/断言，逐项记入 Act Response（文件、行、改前/改后）；不修改产品代码；若遇到不明确的断言或疑似产品缺陷，停止并回报（M20/M23），不扩范围。
- Preserve: T4 与 Iteration 000 全部行为与测试；既有四个基准组的目标/公共夹具与 Criterion 入口；不新增依赖或基准框架；现有测试除上述旧语义等待/注释外不删除、不弱化；不修改 README、模块条目、里程碑、全局 tasks、SNAPSHOT、M/I/R、Issue。
- Forbidden: 不改 `src/` 产品代码；不把非 40001 错误吞入重试；不引入无限/无界重试或长跑基准（`--test` 必须快速终止）；不新增日志/输出通道；不提前改 README/项目级文档或创建 Evidence；不做性能前后对比结论（仅编译与冒烟）；不修改无关基准组语义。
- Test:
  - `tests/caller_operation_test.rs` 改写前复跑确认 RED（当前 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test caller_operation_test -- --test-threads=1 < /dev/null` → 14 passed / 1 failed，`:455`）；改写后同命令 GREEN → 15 passed / 0 failed / 0 ignored。
  - 基准冒烟：`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo bench --bench concurrent_bench -- --test < /dev/null` → 退出码 0，四组基准（含 `explicit_rr_retry`）均完成且无 panic/挂起；Act Response 记录命令、退出码与各基准组运行结果摘要（不保存长输出、不建立判定脚本）。
  - 若 T5 改写了其他测试文件中的断言（非仅注释），对每个改动目标运行 `cargo test --test <target> -- --test-threads=1` 并 0 failed；仅注释改动无需重跑；T6 全量覆盖最终验证。T4 定向回归结论在 T5 不改产品代码且覆盖范围未失效时沿用。
- Additional verification: 静态审计清单写入 Act Response（grep 范围/命中与逐项处置）；基准冒烟仅为可编译可运行证明，非性能基线对比。

### T6: 中英文 README、模块边界同步清单与 M19 分批全量收尾

- Requirement/Scenario: R7（S16 的文档、模块同步清单与全量部分）；design D6、D7；MS69 Exit criteria（README 一致、M19 分批全量通过）。
- Depends on: T4、T5。
- Targets: `README.md`、`README.zh-CN.md`（MVCC 特性行、Library API `open_with_isolation` 行、Known limitations 段）；模块边界同步清单（写入 Act Response，不编辑 `.agents/docs/modules/`）；M19 全量验证（执行时实际全部 `tests/*.rs` + `--lib --bins`）；若全量命中确属旧默认语义的测试断言，按 R7 改写该测试并记录。
- Current behavior:
  - `README.md:326,372-375,439` 与 `README.zh-CN.md:326,372-375,439` 仍描述旧语义：MVCC 行仅列默认 RR 与可选隔离级别，未说明 RR begin 快照/过期写 40001/自动提交写串行；`open_with_isolation` 行漏列 Serializable；Known limitations 仍称 "default Repeatable Read level is unchanged" 且仅描述 Serializable 的保守判据。其余 README 提及（`:353`、`:430`、`:448`）与本范围无关。
  - 模块条目 `MOD01-database.md`/`MOD02-pipeline.md`/`MOD04-executor.md`/`MOD06-transaction.md` 仍写"默认级别行为不变/共享写闸门"等旧边界；按约定由后续 docs-maintainer 在收尾更新，本分支不直接改。`ISS85`/`ISS86`/`ISS87` 仍为 open，由后续 experience-recorder 按证据更新/关闭。
  - 当前分支测试目标 = 203 个 `tests/*.rs`（T4 新增 `default_concurrency_test.rs` 后预计 204 个）+ `--lib --bins` 单独批；完整 M19 全量尚未在本 change 运行。已知 open ISS109 可能在 `explicit_tx_test::rollback_of_update_then_delete_restores_pre_update_version` 偶发失败。
- Required behavior:
  - 同步更新中英文 README 三处（其余 README 段落不动）：
    - MVCC 特性行与 Known limitations（两语言语义一致、风格沿用各自 README）：默认 Repeatable Read 显式事务读 begin 快照（不读未提交写、可读己之写、跨语句不读 begin 后新提交、同事务同一行只返回自身版本）；auto-commit 读为语句视图；RR 基于过期 begin 快照写已提交变化返回 SQLSTATE `40001` 并毒化整笔事务（后续语句/游标/COMMIT 均 `40001`，COMMIT 整笔回滚，ROLLBACK 成功后可整笔重试），互不相交写/写偏斜不因其他提交中止（RR 不承诺防写偏斜）；所有隔离级别（RepeatableRead、ReadCommitted、Serializable）的 auto-commit 写形状语句取独占写闸门串行（并发同行自增串行等价、同主键插入一条成功一条 `Duplicate key`），锁等待预算耗尽仍为 `DatabaseLocked`；ReadCommitted 语句视图与无 40001 分流保持；Serializable 既有保守全局判据/首写 40001/毒化/跨文件组中止保持；不提供并行多写者与跨进程写，DDL 不在 RR/Serializable 保证内；页/WAL/文件格式无需迁移。不得暗示 RR 防止写偏斜或支持并行多写者。
    - Library API 行（`:373` 两文件）：`Database::open_with_isolation(path, level)` 选择 Repeatable Read、Read Committed 或 Serializable（与实际 `IsolationLevel` 一致）；`Database::open` 行保持默认 Repeatable Read（可保留现状或补充默认 RR 合同引用，不得与实现矛盾）。
    - 人工核对：逐条对照上述合同与 T1–T4 测试（`tests/default_isolation_test.rs`、`tests/default_concurrency_test.rs`、`tests/serializable_isolation_test.rs`、`tests/isolation_level_test.rs`、`tests/single_writer_guard_test.rs` 等）确认无夸大/遗漏；记录一句核对结论与对应文件/测试名于 Act Response。
  - 模块边界同步清单写入 Act Response（不改项目文件），至少覆盖：
    - `MOD01-database.md`：默认 RR/Serializable `statement_snapshot` 映射（显式 begin 快照/auto-commit 语句视图）、RR/Serializable 毒化 COMMIT 走回滚并返回 40001、写闸门释放移至提交/中止终态可见性之后、所有隔离级别 auto-commit 写取独占写闸门（`acquire_write_gate_shared` 删除）、`DatabaseLocked` 文案/无 SQLSTATE 保持。
    - `MOD02-pipeline.md`：所有隔离级别 auto-commit 写（含路由附加目标与 CALL）独占写闸门串行；RR/Serializable 毒化检查覆盖语句/游标/提交；路由参与库 40001 毒化逻辑主事务；DML 快照穿线；普通约束错误与 `DatabaseLocked` 分流不变。
    - `MOD04-executor.md`：扫描/索引/DML 读路径按语句快照解析版本链（同事务单版本、墓碑快照语义、跳过中止版本）；DML 过期快照写 40001/毒化；Insert 约束检查保持最新已提交态。
    - `MOD06-transaction.md`：`IsolationLevel` 默认 RR 合同（begin 快照、行级过期写判据、不全局防写偏斜）；全部终结路径清理 `tx_versions`（含 `commit_by_id`）；RR/Serializable 毒化生命周期；组提交成员账目与写闸门交接不变量。
    - `MOD05-storage.md`：页缓存仍管理可见性摘要，但快照读的 `all_visible` 跳过快路径已移除（内部实现，外部边界不变）；若对照最终 diff 认为无边界变化，明确注明"无边界变化"。
    - `ISS85`/`ISS86`/`ISS87`：每项列出对应实现与验证证据（文件/测试名/本 Iteration 结果），供 experience-recorder 更新/关闭处置；不修改 Issue 文件。
  - 执行 M19 分批全量回归（含仓库级排他锁）：
    - 锁：在启动第一批前，于将执行全部分批的同一 shell 会话中获取 `<git-common-dir>/full-test.lock` 的操作系统排他锁（如 `exec 9>"$(git rev-parse --git-common-dir)/full-test.lock"; flock 9`；`flock` 阻塞等待至锁释放或用户取消；等待期间不启动任何测试批次；无法加锁或用户取消按停止条件停止并报告，不启动第二个全量）。锁自第一批开始持至最后一批结束，批间不释放；成功、失败、取消或中断时释放（关闭 fd 或退出 shell）。不创建 PID/心跳/租约/out-of-tree 状态文件，不把锁写入工作区或版本库。Act Response 验证节写一行「全量验证：直接获得锁 / 等待后获得锁；结果……」并附批次表。
    - 分批：执行时以实际 `ls tests/*.rs | sort` 为准，N = 文件数，B = ceil(N / 12)；前 (B×12 − N) 批各 11 个文件、其余各 12 个文件（每批 8–12 个文件）；`--lib --bins` 单独成第 B+1 批（如按 Runbook 顺序放最后亦可；实际顺序记录在案）。每批一次独立调用：`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test <f1> ... --test <fk> -- --test-threads=1 < /dev/null`，lib/bins 批为 `cargo test --lib --bins -- --test-threads=1 < /dev/null`；批间严格串行、同一时刻只有一批在跑；SHALL NOT 使用无目标过滤的全量 `cargo test` 或默认并行度。逐批记录批号、目标清单、退出码与 passed/failed/ignored 计数（只从 `^test result: ` 冒号后带空格的摘要行读取）；做覆盖对账 missing 0 / extra 0 / duplicate 0（以执行时实际文件集合为准），注明目标数与 `test result:` 行数口径差（`--lib --bins` 产出 lib 与 bin 两条摘要行）。全部批次退出码 0 且 failed 0 才可声明全量通过；缺批不得声明通过。
    - 失败处理：按 `.agents/runbooks/m19-batched-full-regression.md` 与 M19——某批 failed 时先单用例复核再整批复核一次，记录首跑失败与复核结果（复核通过按通过处理并注明首跑失败）；仍失败则停止并保留当前任务。已知 open ISS109（`explicit_tx_test::rollback_of_update_then_delete_restores_pre_update_version` 偶发重复索引条目）按既有 Issue 分类处理（整批复核一次，不修复、不登记新 Issue）。其他失败：若明确是锁定旧默认语义的测试断言（MS69 已批准的 R7 基线改写），可按新合同更新该断言/注释并在 Act Response 记录后重跑受影响批次；若暴露产品缺陷或范围外实质问题，停止并按 M20/M23 报告 Issue 候选，不在本 change 扩范围修复。
    - 全量执行时与另一条线（Lean）不并发 cargo；所有调用遵守机器内存约 7.6 GiB 约束。
- Preserve: T4/T5 与 Iteration 000 全部行为与验证结论；README 其余章节；`benches/` 与产品代码不变（除按 R7 明确改写旧语义测试断言外）；不修改项目级产物；既有测试不删除、不弱化；Persisted Evidence 省略（none）；Lean 无形式化义务。
- Forbidden: 不直接编辑 `.agents/docs/modules/`、milestones、全局 tasks、SNAPSHOT、M/I/R、Issue；不新增依赖或产品功能；不弱化/跳过测试、不删批、不并行跑批、不用无目标过滤全量调用、不伪造/漏记计数；不在 README 夸大合同（不声称 RR 防写偏斜、并行多写者或 DDL 可串行化）；不把锁文件写入工作区/版本库；不新增判定层/身份证明机制；不改变已批准 Acceptance。
- Test:
  - README 人工核对（无自动测试）：打开 `README.md` 与 `README.zh-CN.md` 的 MVCC 特性行（326 附近）、Library API 行（372-375 附近）、Known limitations 段（439 附近），逐条比对两语言与 Required behavior 合同及 T1–T4 测试断言，确认一致；把核对结论、覆盖的三处位置与对应测试名写入 Act Response。`cargo` 不提供 README 自动校验。
  - 全量 M19：按 Required behavior 的分批与锁协议执行全部批次；通过条件 = 锁已获取并记录、所有批次退出码 0 且 failed 0、覆盖对账 missing 0/extra 0/duplicate 0、批次表完整（含每批 passed/failed/ignored 与总计）。命令示例（实际目标按执行时文件清单生成）：`exec 9>"$(git rev-parse --git-common-dir)/full-test.lock"; flock 9` 后逐批 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test <batch targets> -- --test-threads=1 < /dev/null`（lib/bins 批 `cargo test --lib --bins -- --test-threads=1 < /dev/null`）。
  - 复用：T5 基准冒烟（`cargo bench --bench concurrent_bench -- --test`）在 T6 未触及 bench 时沿用结论并注明来源；T4/T5 定向结论在对应代码未变化时沿用（T6 全量覆盖最终代码）。
  - 失败含义：README 与实现或两语言不一致；模块同步清单与实际 diff 不符/漏项；全量缺少批次、未持锁、计数缺失或任一 failed；旧语义基线未收口；或出现需另案承载的实质缺陷。
- Additional verification: 模块同步清单与最终 `git diff 9a4bcdd..HEAD` 及测试清单逐项核对；README 人工核对记录；全量验证锁获取结果与批次表写入 Act Response；不创建 Evidence 目录。

**Invariants**

- Iteration 000 的 A1–A9 行为保持：默认 RR begin 快照读路径（扫描/索引/DML）、过期写 40001/毒化、COMMIT 走 rollback 整笔回滚与 ROLLBACK 清理、路由参与库 40001 毒化逻辑主事务、写闸门终态后释放、`commit_by_id` 清理 `tx_versions`、RC 语句视图与 Serializable 保守全局判据。
- 所有隔离级别的 auto-commit 写形状语句（主库/路由附加目标/CALL/DDL/INSERT…SELECT 归一）独占写闸门并持至语句提交或中止完成；读不取闸门；锁序唯一 `write_gate → session_gate`；`backup_to` 停写窗口、显式事务/参与闸门取得顺序不变；不新增闸门/注册表/配置；`DatabaseLocked` 文案与 `sqlstate: None` 不变；取消/错误路径零残闸。
- `acquire_write_gate_shared` 与 `AutoCommitWriteGate::Shared` 删除且无引用；无并行多写者、跨进程写、行锁/SSI；无新增依赖；无 WAL/页/恢复/文件格式改动或数据迁移。
- M13：async 路径不持 `std::sync::Mutex` 跨 `.await`；M22：`src/` 不新增 `eprintln!`/`println!` 直写；M19：所有测试 `--test-threads=1`、独立 TempDir、固定轮次/确定性同步、全量分批串行并持仓库级排他锁；无身份证明机制、判定层或专用脚本。
- 旧语义基线改写仅限 MS69 已批准合同（R7/S16）且逐项记录，不弱化或删除现有测试；README 两语言与实际合同一致，不夸大 Promise。
- 模块条目/里程碑/全局 tasks/SNAPSHOT/M/I/R/Issue 不在本 change 分支编辑；模块同步清单仅作为 Act Response 交付物供后续单元使用；不修改 Iteration 000 已接受的 Cycle 文件。

**Acceptance**

- R4/R5（S9、S10、S11、S12；ISS85）：默认 RR 与 RC（及 Serializable）auto-commit 写形状语句独占写闸门串行；并发同行自增 10 轮两条均成功且终值/单行串行等价；并发同主键插入 10 轮每轮恰一成功一 `Duplicate key`（无 SQLSTATE）且无重复可见行；路由附加目标并发写串行等价；CALL/显式事务持闸门时零预算 auto-commit 写为 `DatabaseLocked`（无 SQLSTATE）且释放后重试成功；读不取闸门、无残闸、取消后闸门释放；`statement_cancellation_test` 旧重叠基线已按新合同改写并通过；Serializable/RC/约束错误面不回归。
- R7 基准与基线（S16）：`benches/concurrent_bench.rs` 保留读/写/混合组，`concurrent_conflict` 同时覆盖默认 RR auto-commit 同行更新与显式 RR 同行冲突重试（仅 40001 重试、不吞错、有界工作负载），`cargo bench --bench concurrent_bench -- --test` 退出码 0；`caller_operation_test::abandoned_call_future_registers_guard_and_next_write_reclaims` 改写为确定性控制点并全目标 15 passed / 0 failed；旧语义残留审计结论与改动清单已记录。
- R7 文档与同步清单（S16）：`README.md`/`README.zh-CN.md` 的 MVCC、Library API（含 Serializable 选项）与 Known limitations 三处与实现合同一致且两语言等价，人工核对结论已记录；模块边界同步清单（MOD01/02/04/06 与 MOD05 说明）及 ISS85/86/87 处置证据已写入 Act Response，项目级文件未被本 change 编辑。
- R7 全量回归：在当前分支持 `<git-common-dir>/full-test.lock` 完成 M19 分批全量，所有批次退出码 0 且 failed 0；覆盖对账 missing/extra/duplicate 均为 0；批次表（目标、退出码、passed/failed/ignored）与锁获取行（直接/等待）完整记录；已知 ISS109 首跑失败若有按单批复核处理并记录，未发现未解释失败或新 Issue 候选。
- 非回归：Iteration 000 A1–A9 与既有套件保持通过；M13/M19/M22 遵守；无新增编译警告；无身份证明机制/判定层；Persisted Evidence 省略（none）；Lean None。

**Verification**

- 任务内判定：按各 Task Definition 的 Test 命令执行——T4 `default_concurrency_test` RED→GREEN、`statement_cancellation_test` 改写后 GREEN 与 2 批 16 目标定向回归（每批一次独立调用、`--test-threads=1`、批间串行、`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`、stdin `/dev/null`）；T5 `caller_operation_test` RED→GREEN（15 passed）与 `cargo bench --bench concurrent_bench -- --test` 冒烟（退出码 0）；T6 人工核对 README 三处 + 持锁 M19 分批全量（所有批次 0 failed）。
- 跨任务/端到端：S9/S10/S11/S12 经 lib 真实入口（`Database::execute_sql`/`begin`/`execute_in_tx`/`commit`/`rollback`、`register_operation` CALL、`AttachRoute`/`plan_stage_routed`/`execute_stage_routed`）断言行集、错误 SQLSTATE/文案与事务状态；S16 经中英文 README 人工逐条核对、Criterion 基准冒烟与 M19 全量批次表。所有测试独立 TempDir、固定重复轮次、确定性同步点（活跃集/Notify），不以墙钟 sleep 判定。
- M19 全量协议（T6）：锁 `<git-common-dir>/full-test.lock` 使用 OS 排他锁（例 `exec 9>"$(git rev-parse --git-common-dir)/full-test.lock"; flock 9`，阻塞等待至释放或用户取消；第一批前获取、持至末批、成功/失败/取消/中断释放；记录"全量验证：直接获得锁 / 等待后获得锁；结果……"）；执行时按实际 `ls tests/*.rs | sort` 生成 N，B=ceil(N/12)，前 B×12−N 批 11 个、其余 12 个文件，`--lib --bins` 单独批；每批一次独立 cargo 调用、`--test-threads=1`、批间串行、stdin `/dev/null`；逐批记录退出码与 `^test result: ` 计数；覆盖对账 missing/extra/duplicate 0；目标数与 `test result:` 行数口径分开注明。当前参考 N=203（T4 新增文件后预计 204）⇒ 预计 18 批（文件批 17 + lib/bins 1），执行时以实际为准。
- 失败处理：按 M19 Runbook 单批复核一次并记录首跑失败；已知 ISS109 不修复；其他旧语义断言按 R7 记录后更新，产品缺陷/范围外问题停止并按 M20/M23 报告。
- 验证记录：Act Response 写明实际命令、各批 passed/failed/ignored 计数、锁获取结果、README 人工核对、模块同步清单、基准冒烟结果、基线审计清单与任何失败复核；Persisted Evidence 省略（none），不创建 Evidence 目录。Lean：None（无形式化义务；不触 `formal/` 或 Lean 契约）。

**Gate 2 Readiness**

PASS（无 BLOCKED，无 SKIPPED）。审批来源：派发 goal 注入第 1 条（本次 goal 指令构成用户批准检查点的批准）；范围与 MS69 条目 Scope/Exit criteria、proposal R4/R5/R7、design D4/D6/D7 及 tasks.md Iteration 001 一致，无扩大 goal 范围；用户显式批准不降低 Gate 2 检查标准。Iteration 000 已完成（Cycle 001 accepted），其 RTM 行沿用父结论；本 Iteration 新增 RTM 如下，无 `Missing`、无需求简化、既有 Persisted Evidence 仍为 `none`（无白名单项）：

| Requirement | Task | Test |
|---|---|---|
| R4（auto-commit 等待面） | T4 | `default_auto_commit_write_times_out_behind_explicit_tx`、`default_auto_commit_writes_exclude_each_other`、既有 `auto_commit_write_times_out_while_tx_holds_gate` |
| R5 | T4 | `default_auto_commit_increments_are_serial`、`default_auto_commit_duplicate_insert_keeps_one_row`、`read_committed_auto_commit_writes_are_serial`、`routed_auto_commit_writes_are_serial`、既有 `concurrent_same_key_inserts_one_success_one_duplicate`、`auto_commit_routed_dml_excluded_while_participant_gate_held`、`auto_commit_routed_dml_excluded_while_call_participant_gate_held` |
| R7（基准与基线残留部分） | T5 | `cargo bench --bench concurrent_bench -- --test`；`caller_operation_test`（改写后 15 passed / 0 failed）；旧语义基线审计清单 |
| R7（README、模块同步清单与全量收尾） | T6 | 中英文 README 三处人工核对；模块边界同步清单（Act Response）；M19 分批全量（全部实际 `tests/*.rs` + `--lib --bins`，预计 18 批） |

**Risks and Notes**

- T4 把默认 RR/RC auto-commit 写从共享改为独占，会改变并发写测试的时序假设：除已识别的 `statement_cancellation_test::concurrent_statement_does_not_abort_other_statement_tx` 外，`prepared_statement_test`/`diagnostics_wait_test`/`index_write_atomicity_test`/`non_int_primary_key_test`/`backup_test` 等并发用例在独占串行下仍应成立（各自断言均为两写成功或数据完整）；若 T4/T6 命中旧共享语义断言，按 R7 明确改写并记录，不得弱化数据完整性断言。
- 锁序与死锁：auto-commit 主库叶先持主库独占闸门，路由 DML 再取目标库独占闸门；CALL `write_row` 在叶持主库闸门后再取参与库闸门；不得在持闸门时反向获取主库闸门；`std::ptr::eq` 回落分支不双取；`INSERT...SELECT` 归一递归走 `WriteGatePolicy::Held`。读路径不取闸门（避免与写/backup 互锁）；发现死锁或超时回归按停止条件回报。
- 取消与回收：auto-commit 写 future 被放弃/超时必须在 guard 析构时释放独占写闸门；不得把 guard 存入跨语句注册表或手工释放点；`statement_cancellation_test` 与 `caller_operation_test` 覆盖放弃后零残闸/回收。
- 显式 RR 冲突基准：仅对 `sqlstate == Some("40001")` 回滚并新建事务重试，其他错误必须失败；每 worker 固定成功次数上限，避免 `--test` 挂起；20 轮/10 次量级只为覆盖并发形态，不追求基准统计显著性；`cargo bench --test` 编译 bench profile 耗时但低风险，不用 `--save-baseline` 或前后对比判读。
- `caller_operation_test` 改写只替换等待机制（handler `Notify`），不得改变放弃/回收/重开断言或引入墙钟 sleep 判定；`statement_cancellation_test` 改写保留全部既有数据完整性断言，仅移除被独占闸门取代的“两 auto-commit 写重叠”假设。
- 全量验证：等待 `<git-common-dir>/full-test.lock` 可能因 Lean 路线全量而阻塞；按公共规则等待至释放或用户取消，不并发启动 cargo，不自行跳过锁。当前机器内存约 7.6 GiB；每批串行 `--test-threads=1`、`CARGO_BUILD_JOBS=2`；批次失败按 M19 复核一次，已知 ISS109 可能偶发失败但不得掩盖其他失败。
- 批次规模：执行时文件数 N 可能随测试文件增删变化（本 plan 估计 N=204，B=17，18 批）；必须按执行时实际 `ls tests/*.rs | sort` 重算并做 missing/extra/duplicate 对账；目标数与 `test result:` 行数口径不同（lib/bins 批两行）；全部批次 0 failed 才可声明全量通过。
- README 与模块同步清单：README 不得把 RR 写成 Serializable 或声称防写偏斜/并行多写；`open_with_isolation` 明确三级别；模块同步清单必须与最终 diff/测试一致（尤其 `acquire_write_gate_shared` 删除、statement 视图/毒化范围、commit_by_id 清理、路由毒化传播），MOD05 若无外部边界变化要写明；不越权编辑项目级文件。
- M24：本 Iteration 的设计选择（D4/D6/D7）已在既有 design/proposal 确定且经批准，无新增领域判断分叉；若执行中出现新的语义/契约/验证策略分叉，按 M24 咨询专家并记录，超出 goal 范围或修改已批准 Acceptance 时停止回报。
- 停机条件：发现范围外实质缺陷按 M20/M23 报告 Issue 候选并停止扩范围；同一验证点连续失败 3 次或同一问题连续修复 3 次未解决按公共规则停止并回报。

## Act Response

- Status: blocked

### 实际改动

**T4（已完成并通过受影响回归）**

- `src/pipeline.rs`：`AutoCommitWriteGate` 由 `Shared`/`Exclusive` 枚举收敛为仅持 `OwnedRwLockWriteGuard<()>` 的独占结构，`acquire(db)` 统一调用 `db.acquire_write_gate()`；主库叶 `execute_stage_routed_gated` 与路由 DML 附加目标臂共用同一构造点（不再按隔离级别分派），删除 `acquire_write_gate_shared` 调用与过时共享类注释；读路径仍不取闸门、`WriteGatePolicy::Held` 的 `INSERT...SELECT` 归一递归不重取、`std::ptr::eq` 主库回落不双取。
- `src/database.rs`：删除 `acquire_write_gate_shared`；更新 `write_gate` 字段与 `acquire_write_gate` 文档注释（全部写持有统一为独占类；`DatabaseLocked` 文案与 `sqlstate: None` 不变）。
- `tests/default_concurrency_test.rs`（新增，6 用例）：`default_auto_commit_increments_are_serial`、`default_auto_commit_duplicate_insert_keeps_one_row`、`read_committed_auto_commit_writes_are_serial`、`routed_auto_commit_writes_are_serial`、`default_auto_commit_writes_exclude_each_other`、`default_auto_commit_write_times_out_behind_explicit_tx`；覆盖默认 RR/RC 10 轮并发自增、并发同主键插入（恰一成功一 `Duplicate key`/无 SQLSTATE）、RC 语句视图、双主库共享附加库路由并发写、CALL 持闸门时零预算 `DatabaseLocked`（Notify 确定性控制点）、显式事务持闸门时零预算 `DatabaseLocked` 与提交后重试。
- `tests/statement_cancellation_test.rs`：`concurrent_statement_does_not_abort_other_statement_tx` 按新合同改写为两条并发 auto-commit 写串行完成（A 写 `SOURCE_ROWS` 行、B 写 1 行、两写都成功、活跃集清空），移除旧「B 运行期间 A 事务活跃」重叠断言；更新文件头、`setup_with_isolation` 与显式事务用例的旧 RR 注释。

**T5（已完成并验证）**

- `tests/caller_operation_test.rs`：`abandoned_call_future_registers_guard_and_next_write_reclaims` 改用 handler 侧 `Notify` 确定性控制点（`tokio::time::timeout` 仅作挂起保护），`handle.abort()` 并等待取消完成后由下一写语句触发回收；保留回收后仅 `(2,'after')`、关闭重开仍仅 `(2,'after')` 的断言。
- `benches/concurrent_bench.rs`：保留 `concurrent_read`/`concurrent_write`/`concurrent_mixed`/`update_same_rows` 与公共夹具；`concurrent_write`/`concurrent_mixed` 注释同步默认 RR auto-commit 独占串行语义；`concurrent_conflict` 新增 `explicit_rr_retry`（concurrency 4/8/16，真实 `Database::begin()` → `execute_in_tx` → `commit`/`rollback`；仅 `sqlstate == Some("40001")` 回滚/重试，其他错误 panic；每 worker 固定 10 次成功提交；`AtomicU64` 统计成功提交数与 40001 重试数，吞吐元素为成功提交数，不新增输出通道）。
- 旧默认语义残留静态审计（grep `tests/` 并逐文件阅读；仅改注释、未弱化断言）：
  - `tests/caller_operation_test.rs:448-459`：旧「未提交版本对无快照读可见」轮询等待 → 改为 handler `Notify` 控制点说明（T5 主体改写）。
  - `tests/ddl_rewrite_consistency_test.rs:723`：旧「无快照的扫描仍会把它当作可见行」→ 改为「MS69 起默认 RR 扫描读语句快照，带版本链锚点定位」。
  - `tests/serializable_isolation_test.rs:5-7`：旧「默认级别行为不变由反向用例锁定」→ 改为 Serializable 保持 MS68、默认 RR 合同由本文件与 `default_isolation_test` 锁定。
  - `tests/isolation_level_test.rs:8-12`：旧「默认路径逐字节不变」→ 改为默认 RR 自 MS69 有独立 begin 快照合同，本文件锁定 RC 合同与共享 auto-commit 结果形状。
  - `tests/mvcc_tombstone_visibility_test.rs:132-134`：旧「default-path (no snapshot) scan」→ 改为「MS69 statement view excludes the active deleter」。
  - `tests/statement_cancellation_test.rs` 文件头、`setup_with_isolation` 与显式事务用例注释：旧 RR 无快照/共享闸门描述 → 改为独占 auto-commit 写闸门与 RC 用例说明。
  - 其余 grep 命中为既有正确合同（默认 RR 快照/未提交不可见/RC 自见未提交写/40001 等）或与默认语义无关的测试支撑，未改动。

**T6（README 与模块同步清单完成；M19 分批全量被阻塞）**

- `README.md` 与 `README.zh-CN.md`：同步 MVCC 特性行、Library API `Database::open_with_isolation` 行与 Known limitations 段，描述默认 RR begin 快照/语句视图/过期写 40001 毒化/不承诺防写偏斜、所有隔离级别 auto-commit 独占串行与 `DatabaseLocked`、RC 与 Serializable 既有分流、不提供并行多写者/跨进程写、DDL 不在 RR/Serializable 保证内、页/WAL/文件格式无需迁移；两种语言语义一致。
- 模块边界同步清单（交付后续 `docs-maintainer` / `experience-recorder`，本分支未编辑项目级文件）：
  - `MOD01-database.md`：默认 RR/Serializable 的 `Database::statement_snapshot` 映射（显式事务取 begin 快照、auto-commit 读取语句视图）；RR/Serializable 毒化事务 `COMMIT` 走回滚并返回 40001 分类；写闸门释放移至提交/中止终态可见性更新之后（单文件/组/rollback/reclaim）；所有隔离级别 auto-commit 写取独占写闸门，`acquire_write_gate_shared` 已删除；`DatabaseLocked` 文案与无 SQLSTATE 保持。
  - `MOD02-pipeline.md`：所有隔离级别 auto-commit 写（含路由附加目标与 `CALL`）取独占写闸门串行；`WriteGatePolicy::Held` 归一递归不重取、读不取闸门；RR/Serializable 毒化检查覆盖语句/游标/提交；路由参与库 40001 毒化传播主逻辑事务；DML 执行器接入语句快照；普通约束错误与 `DatabaseLocked` 分流不变。
  - `MOD04-executor.md`：扫描/索引/DML 读路径按语句快照解析版本链（同事务单版本、墓碑快照语义、跳过中止版本）；DML 过期快照写 40001/毒化；INSERT 约束检查保持最新已提交状态。
  - `MOD06-transaction.md`：`IsolationLevel` 默认 RR 合同（begin 快照、行级过期写判据、不全局防写偏斜）；全部终结路径清理 `tx_versions`（含 `commit_by_id`）；RR/Serializable 毒化生命周期；组提交成员账目与写闸门交接不变量。
  - `MOD05-storage.md`：无外部边界变化（页缓存仍管理脏页与页面级可见性摘要；T1 移除 `all_visible` 快路径跳过、保留 all-invisible 快路径属内部实现变化）。
  - `ISS85`/`ISS86`/`ISS87` 处置证据：ISS85 见 `src/pipeline.rs` 独占 auto-commit 闸门与 `tests/default_concurrency_test.rs` 6 用例（T4 B01/B02、`statement_cancellation_test` 9/0、基准冒烟）；ISS86 见 `src/transaction/manager.rs::commit_by_id` 清理 `tx_versions`、`cargo test --lib commit_by_id_clears_tx_versions` 1/0 与 `group_tx_session_test` 9/0；ISS87 见 T1/T2 的 `statement_snapshot`、`src/executor/data_scan.rs` 压制/墓碑、DML 快照穿线与 `tests/default_isolation_test.rs` 14/0、`serializable_isolation_test` 18/0；全量收尾受下面的只读会话缺陷阻塞。

### 与计划的偏差

- T4 的 `AutoCommitWriteGate::acquire` 在所有隔离级别统一取独占后不再需要 `isolation` 参数，主库叶与路由目标臂简化为只传目标库；属等价控制流，不改变行为。
- T5 静态审计额外更新了 `tests/serializable_isolation_test.rs`、`tests/isolation_level_test.rs`、`tests/mvcc_tombstone_visibility_test.rs` 三处被 MS69 取代的旧默认语义注释（仅注释，断言未变）。
- T6 的 M19 分批全量未完成：按失败处理在 B01 命中既有产品缺陷后停止（未启动 B02–B18），见阻塞交接。

### 阻塞交接

- Discovered at: T6 / M19 分批全量 B01（步骤 T6-全量）/ Gate 4（触发 Gate 5）
- Expected vs Actual: Plan 预期 204 个 `tests/*.rs` + `--lib --bins` 按 M19 分 18 批（B01–B17 各 12 个文件 + B18 lib/bins）全部 0 failed。实际 B01 首跑退出 101：`add_column_constraint_test`…`auto_increment_test` 8 个目标通过后，`backup_cli_test` 3 passed / 3 failed（失败用例 `backup_dest_exists_exits_1_and_rerun_is_refused`、`backup_encrypted_source_and_wrong_key_matrix`、`backup_verifies_integrity_and_row_counts`，均报 `backup verification failed: table ... row count mismatch: backup 3/4, copy 0`）；cargo 在失败目标后中止本批，`backup_test`、`btree_merge_test`、`btree_scale_test` 未执行。单用例复核 `backup_cli_test backup_verifies_integrity_and_row_counts` 仍 0 passed / 1 failed（5 filtered，stderr 同上）；B01 整批复核仍 126 passed / 3 failed / 0 ignored（`backup_cli_test` 同 3 failed，退出 101）。定向排查 `readonly_session_test` 7 passed / 8 failed（只读查询返回空行集，`backup_cli_test` 的备份副本校验 `SELECT COUNT(*)` 得 0）。根因：MS69 Iteration 000 T1 将默认 RR auto-commit 读改为 `statement_snapshot(None) = Snapshot::statement_view(current_tx_id, 0, active)`，而 `Database::open_internal` 只在 `OpenMode::ReadWrite` 分支调用 `transaction_manager.advance_past(...)`；`OpenMode::ReadOnly` 跳过恢复与分配器推进，`current_tx_id()==0`，`Snapshot::is_visible` 的 `create_tx_id <= high_water` 过滤掉所有存量行。该回归由已 accepted 的 Iteration 000 T1 引入，非 T4/T5 改动，也不是可改写的旧默认语义断言。
- Impact: 已有只读会话/备份验证回归无法通过，M19 全量无法达到全部批次 0 failed；修复需改只读会话的事务水位/默认 RR 语句视图（产品代码、已 accepted 的 Iteration 000 行为），当前 Cycle 的 Excluded scope 与 T5/T6 Forbidden 均禁止在本次执行依据内修复；按公共规则 › 停止条件与 M20/M23 停止并登记 Issue 候选，不弱化测试、不掩盖失败。
- Remaining work: T4、T5 已完成并通过受影响回归与基准冒烟；T6 的 README 人工核对与模块同步清单已交付；T6 的 M19 分批全量仅执行到 B01（首跑与复核失败），B02–B18 未开始；工作区改动随本 Act Response 提交到 `changes/2026-12-21-ms69-default-isolation-concurrency` 分支（提交后干净）。
- Resume condition: 由调度器按 M23 派 `experience-recorder` 登记该只读会话/备份验证缺陷，并由 `plan` 决定在当前 change 追加承载修复的 Iteration/Cycle（或用户指定后续处理）；修复后需重跑 `readonly_session_test`、`backup_cli_test` 及未完成的 B01 剩余/后续批次直至 M19 全量批次表完整 0 failed，再以 `plan` Review 决定当前 Cycle 的恢复或后继 Cycle。

### 自检

- Gate 3 任务级检查：T4/T5 的需求/场景（R4/R5/S9–S12、R7/S16 基准与基线）已由新增/改写测试与真实入口覆盖；T4/T5 未修改公共 API、WAL/页格式或项目级文档；无身份证明机制、判定层、专用脚本或绕过入口；M13（无跨 `.await` 持 `std::sync::Mutex`）、M19（所有测试 `--test-threads=1`、独立 TempDir、固定 10 轮/确定性 Notify 与活跃集控制点）、M22（无新增 `eprintln!`/`println!`）遵守；`rustfmt --check` 仅对本次新增文件与 bench 做格式化，改动文件无新增 Rust 编译警告（仅既有 `~/.cargo/config` 弃用提示）。
- 自检发现与修复：新增 `default_concurrency_test.rs` 与 bench 在格式化后重跑确认仍 6 passed / 0 failed 与冒烟退出 0；T4 受影响回归 B01/B02 全部 0 failed；`statement_cancellation_test` 改写后 9 passed / 0 failed；`caller_operation_test` 改写后 15 passed / 0 failed；无遗留 Minor。
- T6 结构自检：T4/T5/T6 文件改动与声明一致；未编辑 `.agents/docs/modules/`、milestones、全局 tasks、SNAPSHOT、M/I/R、Issue 或 Lean worktree；`evidence/` 未创建（Persisted Evidence 省略，Plan 未设 required 且阻塞证据已足够在 Act Response 复现）；README 三处逐条人工核对（见验证节）。

### 验证

环境：Linux x86_64 WSL2，cargo/rustc 1.99.1；所有调用 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`、`--test-threads=1`、stdin `/dev/null`；定向测试低开销不强锁，全量批次按 M19 持锁。

- T4 RED（实现前）：`cargo test --test default_concurrency_test -- --test-threads=1` → 退出 101，1 passed / 5 failed；`default_auto_commit_increments_are_serial` 与 `read_committed_auto_commit_writes_are_serial` 及路由用例出现 `Execution error: Key not found`，`default_auto_commit_duplicate_insert_keeps_one_row` 第 9 轮出现两写均 `AffectedRows(1)`，`default_auto_commit_writes_exclude_each_other` 第二条写返回 `AffectedRows(1)` 而非 `DatabaseLocked`；`default_auto_commit_write_times_out_behind_explicit_tx` 通过（既有独占约束）。
- T4 GREEN（实现后）：同命令 → 退出 0，6 passed / 0 failed / 0 ignored；格式化后复跑同命令仍 6 passed / 0 failed / 0 ignored。`cargo test --test statement_cancellation_test -- --test-threads=1` → 退出 0，9 passed / 0 failed / 0 ignored。
- T4 受影响回归（M19 两批、每批一次独立调用、批间串行）：
  - B01：`cargo test --lib --bins --test default_concurrency_test --test default_isolation_test --test serializable_isolation_test --test single_writer_guard_test --test isolation_level_test --test statement_cancellation_test -- --test-threads=1` → 退出 0；`--lib` 626 passed/1 ignored、`--bins` 0、default_concurrency 6、default_isolation 14、isolation_level 9、serializable 18、single_writer 18、statement_cancellation 9；合计 **700 passed / 0 failed / 1 ignored**。
  - B02：`cargo test --test cross_db_dml_test --test caller_operation_tx_test --test group_tx_session_test --test group_commit_protocol_test --test explicit_tx_test --test concurrent_test --test full_table_dml_test --test upsert_test -- --test-threads=1` → 退出 0；caller_operation_tx 7、concurrent 10、cross_db_dml 19、explicit_tx 21、full_table_dml 12、group_commit_protocol 10、group_tx_session 9、upsert 36；合计 **124 passed / 0 failed / 0 ignored**（本轮未命中 ISS109）。
- T5 `caller_operation_test`：改写前 `cargo test --test caller_operation_test -- --test-threads=1` → 退出 101，14 passed / 1 failed（`abandoned_call_future_registers_guard_and_next_write_reclaims` `:455 handler write never became visible`，5.07s）；改写后同命令 → 退出 0，15 passed / 0 failed / 0 ignored（0.12s）。
- T5 基准冒烟：`cargo bench --bench concurrent_bench -- --test` → 退出 0（编译 bench profile 3m39s 首次，格式化后增量复跑仍退出 0）；Criterion `Testing` 全部 `Success`：concurrent_read/select 1,4,8,16,32；concurrent_write/insert 1,4,8,16；concurrent_mixed/80r_20w 1,4,8,16；concurrent_conflict/update_same_rows 4,8,16 与 explicit_rr_retry 4,8,16，无 panic/挂起。
- T6 README 人工核对：逐条对照 `README.md` 与 `README.zh-CN.md` 的 MVCC 行、`Database::open_with_isolation` 行、Known limitations 段与行为规格及测试——RR 快照/40001/毒化/ROLLBACK 见 `default_isolation_test.rs`（14/0）与 `serializable_isolation_test.rs`（18/0）；auto-commit 写独占串行/并发同主键/`DatabaseLocked` 见 `default_concurrency_test.rs`（6/0）与 `single_writer_guard_test.rs`（18/0）；RC 语句视图见 `isolation_level_test.rs`（9/0）与 `read_committed_auto_commit_writes_are_serial`；`open_with_isolation` 三级别见 `transaction::IsolationLevel`；不声称 RR 防写偏斜/并行多写者/跨进程/DDL 可串行化；页/WAL/文件格式未改。核对结论：两语言三处一致且无夸大。
- T6 M19 分批全量（实际 `ls tests/*.rs | sort` N=204，B=ceil(204/12)=17，short=0；计划 B01–B17 各 12 文件 + B18 `--lib --bins`，共 18 批）：
  - 全量验证：直接获得锁（`exec 9>"$(git rev-parse --git-common-dir)/full-test.lock"; flock 9`，B01 首跑）；结果：B01 退出 101，`backup_cli_test` 3 passed / 3 failed，B01 中其后 3 目标未执行；失败停止后锁随 shell 退出释放，未启动 B02–B18。
  - B01 首跑实际汇总（按日志顺序）：add_column_constraint 3/0/0、aggregate_extension 41/0/0、aggregate_output_shape 8/0/0、aggregate_test 21/0/0、alter_constraint_evolution 11/0/0、alter_table 21/0/0、attach_session 11/0/0、auto_increment 7/0/0、backup_cli **3 passed / 3 failed / 0 ignored**；已执行部分合计 **126 passed / 3 failed / 0 ignored**，退出 101。
  - B01 复核（单用例与整批，按 M19 失败处理）：单用例 `backup_cli_test backup_verifies_integrity_and_row_counts` → 0 passed / 1 failed / 0 ignored（5 filtered out）；B01 整批复核（重新取锁：直接获得锁）→ 同上 126 passed / 3 failed / 0 ignored、退出 101，锁随失败退出释放；首跑与复核均失败，非偶发。
  - 覆盖对账（按实际文件集合）：missing 192（未启动的 B02–B18 及 B01 未执行 3 目标，非分组遗漏）、extra 0、duplicate 0；计划分组本身为 17×12=204 文件 + lib/bins，无重复无遗漏；实际执行覆盖仅 B01 已运行 9 个目标（加未跑 3 个）。
  - 定向根因证据：`cargo test --test readonly_session_test -- --test-threads=1` → 退出 101，7 passed / 8 failed / 0 ignored；失败含 `r1_two_readonly_sessions_open_and_query`（期望 `[[1,10]]` 得 `[]`）、`r1_encrypted_database_readonly`、`r2_checkpoint_clean_database_opens_readonly`、`r2_readonly_available_after_read_write_recovery`、`r4_readonly_session_rejects_every_write_plan_shape`、`r4_readonly_statements_are_not_restricted`、`r5_readonly_session_attaches_readonly`、`cli_readonly_open_modes`。代码定位：`src/database.rs` 的 `open_internal` 只在 `OpenMode::ReadWrite` 分支执行 `transaction_manager.advance_past(...)`；`OpenMode::ReadOnly` 下 `current_tx_id()==0`，而 `src/database.rs::statement_snapshot` 对默认 RR auto-commit（`None`）返回 `Snapshot::statement_view(current_tx_id, 0, active)`，`src/transaction/snapshot.rs::is_visible` 以 `create_tx_id > high_water` 过滤所有已有行。
- Lean：None（未触 `formal/` 或 Lean 契约）。Persisted Evidence 省略（none），未创建 Evidence 目录。

### Experience Candidates

- Issue（范围外实质缺陷，需 `experience-recorder` 按 M20/M23 登记，编号由 Recorder 分配）：只读会话默认 RepeatableRead 的 auto-commit 读在 MS69 T1 后全部不可见，导致 `tests/readonly_session_test.rs` 8 用例失败、`tests/backup_cli_test.rs` 3 用例失败（备份验证副本 `SELECT COUNT(*)` 返回 0）。根因与证据见本 Act Response「阻塞交接」「验证」；影响只读会话查询、备份验证与全量回归，修复需改只读打开的事务水位/默认 RR 语句视图（超出当前 Cycle 允许范围）。
- Runbook：None（本轮无新增可复用的已验证操作流程候选）。

### 未解决问题

- 上述只读会话默认 RR 语句视图回归（Issue 候选）阻塞 T6 M19 分批全量：B02–B18 未运行、全量批次表不完整，当前 Cycle 不能声明 T6 完成；需调度器派 `experience-recorder` 登记后由 `plan` 决定修复承载（按 M23 追加 Iteration/Cycle）并恢复全量验证。
- 既有 open Issue `ISS109`（`explicit_tx_test::rollback_of_update_then_delete_restores_pre_update_version` 偶发重复索引条目）：本轮 T4 B02 中 `explicit_tx_test` 21 passed / 0 failed 未命中；全量未跑完，后续全量如命中按既有处置（不修复、整批复核一次并记录）。
- 无需求用户拍板事项；恢复当前路径需先处理上述范围外缺陷并返回 `plan` Review。

## Plan Review

- Review Result: replan-required

**Findings**

- F1（阻塞 — 产品缺陷 ISS110，非 Evidence 失效、非 Act 偏离）：Act 在 T6 / M19 分批全量 B01（步骤 T6-全量 / Gate 4 触发 Gate 5）按停止条件停止并交接阻塞，与 Act Response「阻塞交接」「验证」一致。权威缺陷记录为 master `225e830` 的 `.agents/issues/ISS110-readonly-session-default-rr-empty-rows.md`（Status open，只读参考）：MS69 Iteration 000 T1（`966a071`）令默认 RR 的 `Database::statement_snapshot` 在 auto-commit 返回 `statement_view(None)`、显式事务返回 begin 快照（`src/database.rs:1029-1048`，`src/transaction/snapshot.rs:30-105`），但 `Database::open_internal`/`assemble`（`src/database.rs:686-960`）只在 `OpenMode::ReadWrite` 分支恢复并执行 `transaction_manager.advance_past(max(wal_observed_max, site_watermark))`（`:856-902`）；`OpenMode::ReadOnly` 跳过恢复与分配器推进（`:799-808`、`:826`、`:856`），`current_tx_id() == 0`，`Snapshot::is_visible` 规则 2（`create_tx_id <= high_water`）过滤全部存量已提交行；只读会话内显式 `begin()` 从 1 分配 tx id，`Snapshot::new(tx_id, active)` 的 `high_water = tx_id` 低于多数存量行 id（静态推导）。影响面覆盖只读查询主路径、只读显式事务、`RowCursor`（`src/pipeline.rs:2542`）、`ANALYZE TABLE`（`:4428`）、只读附加库扫描（`:3195`）、CLI `--readonly`/只读 ATTACH（`src/cli/mod.rs:919-936,1181-1210`）、`rtsql backup` 副本验证（`src/cli/lifecycle.rs:478-560`）。偏差原因：**新证据 / Plan 遗漏**——Iteration 000 T1 的默认 RR 快照设计未把打开期 tx-id 水位作为只读打开前提，Iteration 001 的 T6 全量预期未覆盖只读/备份副本路径；不属 Act 偏离，也不是 Persisted Evidence 失效（本 change 未设 `required` Evidence）。
- F2（规划期新证据 — 同根因扩展到缺水位读写打开，属本次修复必要范围）：Plan Review 在 HEAD `97d45ad` 独立定向复现（均 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test … -- --test-threads=1 < /dev/null`，未运行全量、未取全量锁）：`legacy_compat_test legacy_db_opens_queries_and_writes` → 0 passed / 1 failed（`tests/legacy_compat_test.rs:332` `SELECT * FROM users` 得 `[]`，期望 3 行）；`backup_test backup_after_crash_tail_matches_reopened_truth` → 0 passed / 1 failed（`tests/backup_test.rs:171` 副本只读 `count_rows` 得 `0`，期望 `15`）；`table_statistics_test analyze_readonly_does_not_create_or_grow_files` → 0 passed / 1 failed（`ANALYZE TABLE` 统计行全 0）。根因同源：`Database::backup_to` 仅 `tokio::fs::copy(self.path(), dest)` 复制单一 `.db`（`src/database.rs:1791`），不复制 `.checkpoint`/`.wal`；`tests/fixtures/legacy/legacy_g1.db`/`legacy_g2.db` 无伴生站点/WAL；读写打开虽由 `WalWriter::open` 先建 `.wal` 并经恢复读取站点水位（`src/database.rs:826-876`、`src/wal/recovery.rs:831-855`），但无站点/无 WAL 的副本与 legacy 样本、以及旧 16B 站点无 `tx_watermark`（`src/wal/checkpoint.rs:91-104`）或零水位/撕裂站点使水位为 `None`/0，allocator 仍为 0。读写打开从 id 1 重新分配还会与存量版本 `create_tx_id` 撞号，破坏快照可见性与事务 id 单调不复用前提。按公共规则 › 缺陷（已复现同根因点随原 Issue 一并修复）与 M19 全量门要求，本缺陷与其同根因读写路径应一并纳入当前 change 的修复 Iteration，不得改写 legacy/backup 产品合同断言。偏差原因：**新证据**（Iteration 000/001 计划未覆盖）与 **Plan 遗漏**。
- F3（T4/T5 与 T6 文档交付独立核对通过，非阻塞）：独立阅读 `72d6e65..97d45ad` 实际 diff（T4/T5/T6 文件 13 个与 `src/pipeline.rs`/`src/database.rs`/`benches/concurrent_bench.rs`/`tests/*`/`README*`）确认：`AutoCommitWriteGate` 收敛为仅持 `OwnedRwLockWriteGuard<()>`、两叶与路由附加目标共用 `acquire(db)`；`acquire_write_gate_shared` 已删除且全仓无调用引用（仅历史注释提及）；`tests/default_concurrency_test.rs` 6 用例走真实 lib/路由/CALL 入口，覆盖 10 轮并发自增、同主键插入一成一败、RC 语句视图、双主库共享附加库、CALL/显式事务持闸门时零预算 `DatabaseLocked`（无 SQLSTATE）；`statement_cancellation_test` 按新合同保留两写均成功与行数/活跃集断言；`caller_operation_test` 改 Notify 控制点且保留放弃/回收/重开断言；`benches/concurrent_bench.rs` 的 `explicit_rr_retry` 仅对 SQLSTATE 40001 回滚重试、其他错误 panic、每 worker 固定 10 次成功且有界结束（commit 的 40001 毒化回滚分支与 `commit_dispatch` 一致），无新输出通道；README 中英文三处（MVCC 行、`open_with_isolation` 行、Known limitations）与合同一致、不夸大 RR 防写偏斜/并行多写者/DDL；模块边界同步清单已随 Act Response 交付且未编辑项目级文件；无身份证明机制/判定层/专用脚本；M13/M19/M22 遵守。沿用 Act Response 未失效结论（覆盖未变化，未重复运行）：T4 RED 1/5 → GREEN 6/0、`statement_cancellation_test` 9/0、B01 700/0/1、B02 124/0/0；T5 `caller_operation_test` RED 14/1 → GREEN 15/0、bench 冒烟退出 0；T6 README 人工核对与模块同步清单已交付。T4/T5/README/模块清单无 Acceptance Gap。
- F4（非阻塞记录）：既有 open `ISS109`（`explicit_tx_test::rollback_of_update_then_delete_restores_pre_update_version` 偶发重复索引条目）在 T4 B02 未命中；修复后 T8 全量若命中按既有处置（整批复核一次、不修复、不登记新 Issue）。修复前 B01 失败与 B02–B18 未执行不构成全量通过；T6 全量门移交新 Iteration 002 / T8 完整重跑（含 B01 与 B02–B18），不得只补 B01。Act Response 中 T4 将 `AutoCommitWriteGate::acquire` 去掉 `isolation` 参数、T5 额外更新三处旧默认语义注释均记录为偏差，核对属等价/允许范围，不构成阻塞。

**Acceptance Gaps**

- Iteration 001 的 T6（及 Iteration 001 Verification boundary）既有 M19 分批全量验收未满足：修复前 B01 首跑退出 101（`backup_cli_test` 3 passed / 3 failed；已执行部分 126 passed / 3 failed / 0 ignored；`backup_test`/`btree_merge_test`/`btree_scale_test` 未执行），单用例与整批复核仍 3 failed（非偶发）；B02–B18 未执行，覆盖对账 missing 192（按实际文件集合）、extra 0、duplicate 0；全量未达到“全部批次 0 failed”。同根因的 `backup_test`/`table_statistics_test`/`legacy_compat_test` 失败（F2）进一步证明该缺口不能在当前 Cycle 内以现有执行依据关闭。
- T4/T5 与 T6 的 README/模块同步清单无 Acceptance Gap；不变量未被破坏；Persisted Evidence 本次为 `none`，阻塞不属 Evidence 失效。

**Evidence**

- 提交与现场：HEAD `97d45ad`（`git show --stat 97d45ad` 13 文件、712 insertions/131 deletions；工作区在本 Plan 提交前干净）；parents `72d6e65`（Iteration 001/000 Plan ready）与 `436b174`（Iteration 000/001 accepted）；master 基点 `9a4bcdd`，ISS110 在 master `225e830` 登记（只读参考）。
- 源码：`src/database.rs:686-960`（`open_internal`/`assemble`、`OpenMode::ReadOnly` 跳过恢复/`advance_past`、`:889-902` 读写 `advance_past`）、`:1029-1048`（`statement_snapshot`/`statement_view`）、`:1720-1810,1791`（`backup_to` 单 `.db` 复制）；`src/transaction/snapshot.rs:30-105`（`new`/`statement_view`/`is_visible`/`is_visible_self`/`is_statement_view`）；`src/transaction/manager.rs:110-136,287-294,386,395-397`；`src/transaction/tx_id.rs:8-42`；`src/transaction/version_chain.rs:4-7,35-41,76-90,103-118`；`src/wal/checkpoint.rs:55-62,91-104,149-184,408-513`；`src/wal/recovery.rs:831-855`；`src/storage/data/table_manager.rs:687-688,920,1073-1074,1204,3960,4032,4608`；`src/storage/page_visibility.rs:10,37-40`；`src/storage/buffer_pool.rs:459-470,627-674`；`src/executor/data_scan.rs:468-477,530-555`；`src/executor/insert.rs:232-259`；`src/pipeline.rs:1099-1112,2542,3191-3195,4428`；`src/cli/mod.rs:919-936,1181-1210`；`src/cli/lifecycle.rs:478-560`；`src/cli/key_cache.rs:229,244`；`src/storage/catalog.rs:40-42,291`。
- 测试与动态结果（HEAD `97d45ad`；所有运行 `--test-threads=1`、stdin `/dev/null`、未并发 cargo、未取全量锁）：
  - 沿用 Act Response（覆盖未变化，未重复运行）：M19 B01 首跑与复核（`backup_cli_test` 3 failed、已执行部分 126/3/0、退出 101）；`readonly_session_test` 7 passed / 8 failed；T4 `default_concurrency_test` RED 1/5 → GREEN 6/0、`statement_cancellation_test` 9/0、B01 700/0/1、B02 124/0/0；T5 `caller_operation_test` RED 14/1 → GREEN 15/0、bench 冒烟退出 0。
  - Plan Review 独立定向探针（命令与结果）：`cargo test --test legacy_compat_test legacy_db_opens_queries_and_writes -- --test-threads=1` → 退出 101，0 passed / 1 failed（`:332` `left: []`，期望 3 行）；`cargo test --test backup_test backup_after_crash_tail_matches_reopened_truth -- --test-threads=1` → 退出 101，0 passed / 1 failed（`:171` `left: 0`，期望 15）；`cargo test --test table_statistics_test analyze_readonly_does_not_create_or_grow_files -- --test-threads=1` → 退出 101，0 passed / 1 failed（统计行全 0）。Plan 未运行全量、未取仓库级全量锁、未修改产品代码或测试。
  - 待修复 Iteration 覆盖的既有/新增测试入口：`tests/readonly_session_test.rs`（现有 15 用例 + 新增只读显式 begin/RowCursor、缺站点副本、墓碑、缺 `.wal` 站点等）、`tests/backup_cli_test.rs`、`tests/backup_test.rs`、`tests/table_statistics_test.rs`、`tests/legacy_compat_test.rs`、`tests/diagnostics_wait_test.rs::file_page_read_records_io`（只读不预热约束）、`tests/encryption_test.rs`、`tests/cli_test.rs::key_cache_readonly_open_without_password`、`src/storage/file_storage.rs` crypto 派生只读、`src/transaction/version_chain.rs`、`src/storage/data/table_manager.rs` 及 T7 三批受影响回归与 T8 全量。
- 权威参考：`.agents/runbooks/m19-batched-full-regression.md`（分批/对账/失败处理/锁）；`.agents/memory/project-model/M19-batched-full-regression.md`、`M20`、`M23`、`M24`；`ISS110`（master `225e830`）；design D8（本 Review 同次写入）；`tasks.md` 更新（T6 收窄、T7/T8 与 Iteration 002）；新 Cycle `.agents/changes/2026-12-21-ms69-default-isolation-concurrency/iterations/002-iss110-missing-watermark/000-initial.md`。
- M24 专家咨询：只读 `code-review` 专家（Orca worker dispatch `ctx_bb0f545b7893`、task `task_3a774815ba06`；`--worktree path:...` 当前 change worktree、`--agent omp`，未传 model/effort；未改项目文件、未运行测试/构建；临时 spec/报告读取核实后已删除，worker 已释放）。采纳方案与理由、被替代方案及前提记录于 design D8 与新 Cycle Plan Context（推荐打开期统一水位建立：站点水位读取 + `observed == 0` 时活基表数据页版本头扫描 + `advance_past`；复用现有快照映射；同根因读写缺水位纳入本 Iteration；拒绝只读冻结 MAX 高水位/混合/保留高段起点/备份携带站点或改头/放宽 `is_visible` 规则/无条件只读全页扫描/延后或改断言）。核实点：`diagnostics_wait_test.rs:168-220` 只读不预热依赖、`version_chain.rs` DELETED/UNSET 哨兵、`catalog.rs` 目录页不可盲扫、`checkpoint.rs` 站点读取/加密 API、`table_manager.rs` `data_page_head`/`tables` 结构均与代码一致；核实并修正专家报告中一点：`assemble` 读写分支先 `WalWriter::open` 创建 `.wal` 再恢复（`src/database.rs:826-876`），`full_recover_inner` 的 `.wal` 缺失早退不触发、站点水位已由恢复读取，因此读写分支不新增站点直读回退，仅 `observed == 0` 时页扫描兜底（只读分支新增站点读取）。

**Follow-up Decision**

判 `replan-required`（非 rework、非当前 Cycle 有限修复）：阻塞根源是产品缺陷（ISS110）及其已复现同根因读写缺水位路径，修复必须改动已 accepted 的 Iteration 000 T1 打开/水位行为与测试，超出 Iteration 001 Cycle 000 的 Excluded scope 与 T5/T6 Forbidden（不允许改产品代码/已 accepted 行为），需要新的 Current-State Evidence、新的 Task Definition、design 选择与前提、重新通过 Gate 2，以及翻转验收边界（T6 的 M19 全量门移交修复后的新 Iteration）；按 iteration-planning 判 `replan-required`。按 M23 不另建 change、不推回路线重排：在当前 change 的 Iteration Map 追加 Iteration 002（`iss110-missing-watermark`）承载 T7（打开期 tx-id 水位建立与缺水位默认 RR 可见性修复，只读与同根因读写路径）与 T8（修复后持锁完整重跑 M19 分批全量，承接 T6 全量门），并同步更新 `tasks.md` Task 表/Iteration Plan/平衡审计与 `design.md` D8；为需要修复的新 Iteration 创建 `000-initial.md`（Plan Context 从 `draft` 经 Gate 2 PASS 后置 `ready`）。领域判断分叉已按 M24 咨询只读专家并采纳其建议（见 Evidence/design D8），不留下需用户拍板的选择；派发 goal 授权覆盖 Gate 2 用户批准点，未扩大 goal 范围、未修改已批准 R1–R7。当前 Cycle 已冻结；不创建 Iteration 001 同目录 replan Cycle（T4/T5/T6 文档交付已由本 Cycle 完成并独立核对，无剩余 Iteration 001 实现工作），后继执行产物为 Iteration 002 / Cycle 000 的 ready Cycle（见 `Next Cycle`），审计通过后可交 `act`；Iteration 001 未完成的全量门由 T8 承接。无 Issue 候选新增（ISS110 已在 master 登记；Act 的 Issue 候选用例覆盖 ISS110，同根因读写路径并入本 Iteration 并在 ISS110/Act Response 记录供 Recorder 处置）。

**Iteration Plan Update**

- Iteration 001：T6 收窄为「中英文 README 与模块边界同步清单收尾」（父 Cycle 已完成）；T6 的 M19 分批全量收尾门移入 Iteration 002 / T8（修复后完整重跑，含 B01 与 B02–B18）；Iteration 001 Verification boundary 相应改为受影响目标 + 基准冒烟 + README/模块同步清单，全量门移交 T8；Diagnostic boundary 的非阻塞全量残留移交 T8；其余 T4/T5/T6 范围、稳定结果与依赖不变。
- 新增 Iteration 002（`iss110-missing-watermark`）：Tasks T7、T8；Depends on Iteration 000（accepted 默认 RR 合同）与 Iteration 001（T4/T5/T6 已交付结果；T6 全量门移交 T8）；Stable result、Verification boundary（T7 三批受影响回归 + T8 持锁 M19 分批全量：当前 N=204 ⇒ 17 批 × 12 文件 + `--lib --bins` = 18 批，批间串行、每批 `--test-threads=1`、记录锁与覆盖对账）、Diagnostic boundary（打开/水位/扫描/allocator 与相关测试）与 Non-goals 见 `tasks.md` 与 `iterations/002-iss110-missing-watermark/000-initial.md` 的 Cycle Plan Context。
- 任务归属与依赖顺序：T1–T3 属 Iteration 000，T4–T6 属 Iteration 001，T7–T8 属 Iteration 002；依赖只指向更早 Iteration；平衡审计新增 Iteration 002 条目与任务归属/拆分信号说明。
- design：追加「2026-12-21 增补：ISS110 缺水位修复（Iteration 002）」记录 D8 选择、前提、被替代方案与收尾同步清单增补（MOD01/MOD05/MOD06/ISS110），不改写先前选择与前提。

**Next Cycle**

`.agents/changes/2026-12-21-ms69-default-isolation-concurrency/iterations/002-iss110-missing-watermark/000-initial.md`（按 M23 追加的 Iteration 002 / Cycle 000，已创建并 `ready`；本 change 不创建 Iteration 001 同目录 replan Cycle——T4/T5/T6 文档交付已由本 Cycle 完成并核对，T6 剩余 M19 全量门移交新 Iteration 002 / T8 在 ISS110 修复后完整重跑，后继执行产物即此 Cycle）

**Next Iteration**

`None`（当前 Iteration 001 未被 accepted；承载 ISS110 修复与 M19 全量门的新 Iteration 002 已按 M23 追加并展开，其 ready Cycle 见 `Next Cycle` 与 `Iteration Plan Update`）
