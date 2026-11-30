# Iteration 006 / Cycle 000: auto-commit 路由 DML 附加目标写闸门（ISS59）

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T14
- Inherited scope: R16（proposal › 需求清单 D 节）与 design D14 全部内容；Iteration 002 交付的闸门原语（`acquire_write_gate`/`tx_write_gate_held`/`register_tx_write_gate`/`release_tx_write_gate`，database.rs）只消费不改动；Iteration 005 交付面（CALL `write_row` 参与闸门 `:2947-2949`、write_row 参与回收触发点 `:2929`）为互斥对象与测试基线，只消费不改动。Starting point 引用 Iteration 005 最终 Act Response 的改动与验证结论及 accepted Review（本 change 分支 HEAD = `306c70f`，Iteration Map 顺序 000→001→002→003→005→006→004）：005 验证段当次实测——受影响批 5 目标 44/0（single_writer_guard_test 13 + caller_operation_test 11 + caller_operation_tx_test 7 + group_tx_session_test 8 + backup_test 5）、lib 566/0/1、零新增警告（caller_operation_test 两条既有 unused import 为既有现场）、rustfmt 洁净；产生后工作区未变化，直接沿用。002 基线（`1967454`）：受影响批 11 目标 120/0、lib 566/0/1。测试纪律沿 change 全局：串行 `--test-threads=1`、计数单步管道读取、并发判定用零预算即时判定技术（非时序敏感）。ISS59 来源与处置口径见条目（主仓库 `.agents/issues/ISS59-autocommit-routed-dml-attached-target-missing-write-gate.md`，Status: open，处置 scheduled → 本 change 增补 Iteration）；本 Cycle 交付修复与测试，条目关闭归 experience-recorder。
- Excluded scope: CALL/`write_row` 参与面（005 已交付，只作互斥对象）；`AttachRoute` 公开语义与路由生命周期结构改动（Stop 条件）；显式事务叶参与闸门点（:1546-1548，002 交付，零改动）；行级锁接线（I103）；多附加文件获取序环检测机制（proposal 缺口声明 6/7，预算兜底）；ISS59 条目文件改写（recorder 职责）；收尾全量（Iteration 004）。

**Objective**

- **T14（ISS59 修复，design D14）**：auto-commit 叶 `execute_stage_routed_gated` 的 DML 臂在附加目标上取得目标库写闸门——语句级作用域持至本语句事务终结（auto-commit 语句即完整事务，与语句叶主库闸门 `:504-505` 纪律同源；主库目标 `Arc::ptr_eq` 分支零改动），排队 + busy-timeout 预算 + `DatabaseLocked` 族超时与 002/005 合同同源；单写者不变量覆盖附加库 auto-commit 路由路径（与显式事务路由写者、CALL 参与写互斥两向锁定；语句终结即释放零残留；读路径不受阻；InsertSelect 归一递归单次获取；S25a–S25e）。完成后附加库 auto-commit 路由路径进入单写者不变量（对全部写者族），主库目标行为逐字节不变。

**Investigation Facts**

- Starting point: 分支 HEAD = `306c70f`（Iteration 005 accepted；src/ 相对 `1967454` 的在案改动 = pipeline.rs T11 单匹配臂 +14 行、005 附加分支两段 +22 行；tests/ 在案改动 = single_writer_guard_test +system_table_test 新用例）。本 Iteration 首次触及的代码为 `src/pipeline.rs` DML 臂与 `tests/single_writer_guard_test.rs` 扩展；`database.rs` 闸门原语零改动预期（只消费）。

- Current-State Evidence（HEAD=`306c70f` 当次读取实测）：

  1. **缺陷面（ISS59）**：auto-commit 叶 `execute_stage_routed_gated`（pipeline.rs:480，公开入口 `execute_stage_routed` :462 包装，policy=`Acquire`）——写闸门点 `:504-505` 只取**主库**闸门（`database.acquire_write_gate()`，语句级作用域 `let _write_gate`）。DML 臂（`:730-734` 匹配头 Insert/Upsert/Update/Delete）：`:746` `routed_db(routed, database, &target_name)` 取 `target_db`（附加目标命中 routed 表，主库目标回落 `database`）→ `:749-751` `readonly_rejection(target_db, &plan)` → `:754-760` `target_db.reclaim_abandoned_implicit_transactions()`（漏斗 `Reclaim failed:` + sqlstate None）→ `:763` `target_db.transaction_manager.begin()` → `:769` `target_db.implicit_tx_guard(tx_id)`（记账守卫）→ `:775-778` abort_tables → `:782` `create_executor_from_plan(plan, database, Some(tx_id), None, routed, &budget)` → `:807` 执行 → `:815-826` 执行错误 `transaction_manager.abort`（成功 abort 后 `guard.disarm()` :824）→ `:831-838` 成功 `target_db.commit(tx)`（→ `commit_dispatch`，database.rs:1137）+ `guard.disarm()`。**全程无 `target_db.acquire_write_gate`**——现行全文件闸门获取点四处：`:505` 主库 auto-commit 叶、`:1519-1520` 主库显式事务叶、`:1546-1548` 参与库显式事务附加写目标点（002）、`:2947-2949` `write_row` 参与点（005）；auto-commit 路由 DML 的附加目标路径不取目标库闸门（grep 实测无第五处）。
  2. **InsertSelect 归一递归（防双取的关键结构事实）**：`:604-637`——源物化（只读）→ `normalize_insert_select` 归一为裸 Insert 计划 → `Box::pin(execute_stage_routed_gated(..., WriteGatePolicy::Held))` 递归恰一次进入 DML 臂；外层 InsertSelect 臂不进 DML 臂、不取目标闸门。单语句对同一附加目标的 DML 臂进入次数 = 1 → 语句级作用域获取无双取自锁面。CTAS（`execute_ctas_routed` :1106 回收点）附加目标计划期拒绝（DDL/CTAS 附加目标维持拒绝），不触及本点。
  3. **闸门原语（database.rs，零改动消费）**：`acquire_write_gate`（:1820）——`tokio::time::timeout(self.lock_wait_budget, self.write_gate.clone().lock_owned())`，超时 → `DatabaseLocked("write gate held by another writer: <path>")`（sqlstate None，既有语句错误漏斗）；`None` 预算 → 5000ms 默认，`Some(0)` 即时判定。持有注册表（本 Iteration 不使用）：`tx_write_gate_held`（:1842）、`register_tx_write_gate`（:1849）、`release_tx_write_gate`（:1864）；终结释放单点 `release_tx_write_guards_for`（:1873）只在 `commit_dispatch`（:1137）与 `Database::rollback`（:1381）入口；`reclaim_abandoned_implicit_transactions`（:1216，drain 空即返 :1221-1224）→ `reclaim_implicit_tx`（:1244）的 F1 释放点（:1260）。
  4. **形态裁定依据（registry vs 语句级作用域，D14）**：DML 臂的 auto-commit 事务生灭于单语句内（begin/commit/abort 全在臂内）；两条 abort 路径（`:788` 执行器构造失败、`:819` 执行错误）经 `transaction_manager.abort` **直连**、不经 `Database::rollback` 释放单点——若按 002/005 形态登记注册表，这两条路径无释放点，漏一即残闸至实例析构；语句级作用域可观察行为逐点等价（互斥窗口 = 事务全程、终结即释放、放弃零残留——语句 future 被丢弃时局部 guard 随析构释放，记账守卫 `:769` 析构登记放弃集由下一触发点回收，与主库叶纪律一致）。主库目标零改动是行为契约：主库闸门已被叶 `:504-505` 持有，无条件获取将与非重入 Mutex 自锁。
  5. **回收次序（任务裁定核实项）**：DML 臂 `:754` 回收先于新闸门获取（新获取点置于 `:754-760` 块之后、`:763` begin 之前）——被放弃的上一条隐式语句残留（含 005 CALL 放弃经 F1 释放的参与闸门残闸）在本语句排队前自愈，不自锁不可达；空登记 drain 空零成本直通。次序链条：回收（:754）→ 目标闸门（新）→ begin（:763）→ 记账守卫（:769）——闸门失败（`DatabaseLocked`）返回时无已开启事务残留（begin 之前）。
  6. **可达性**：仅 lib 跨主句柄共享附加 `Arc<Database>` 的构造可达——`AttachRoute` 公开 API（pipeline.rs:64，`new` :69、`db_for_alias` :76、`dbs_snapshot` :85 pub(crate)），两个主句柄各自的语句只经各自主库闸门串行；同句柄全部语句经同一把主库闸门串行，句柄内无并发窗口；CLI/serve 单句柄单进程，不可达——不可达面不虚构测试（与 005 同口径）。
  7. **锁序**：叶主库闸门（:504-505）→ DML 臂目标闸门（新）=「自身主库闸门 → 参与库闸门」既有全局单向序；反向获取点无（005 Review 已核对全文件）。多附加文件交叉获取序环由预算兜底（proposal 缺口声明 6/7，002 Risks 已接受边界）。
  8. **互斥对象（002/005 交付面，当次核对）**：显式事务路由写者经 `execute_stage_in_tx_routed`（:1490 包装）→ 叶 `:1515-1521` 主库闸门 + `:1546-1548` 参与闸门（登记持至会话终结）；CALL 经 005 `write_row` `:2947-2949` 参与闸门（登记持至 CALL 收口/放弃回收）。本 Iteration 修复后，auto-commit 路由 DML 与上述两族在同一附加库闸门上互斥。
  9. **测试族先例（同构基础，`tests/single_writer_guard_test.rs` 现行 13 用例）**：`shared_target_fixture`（:464，双主句柄 main1/main2 各自独立文件与主库闸门 + 共享附加 Arc，三库全部零预算，route 键 "o"）；`open_zero_budget_named`（:448）；`routed_plan`（:306）；`write_pair_handler`（:490）；`attached_rows`（:500）；`assert_database_locked`（:514）；CALL handler 注册形态 `register_operation(name, argc, handler)`（caller_operation_test 先例，005 用例即用）；公开入口 `execute_stage_routed`（auto-commit 路由面）/`execute_stage_in_tx_routed`（显式事务路由面）；002 既有 `auto_commit_write_times_out_while_tx_holds_gate`（:261，同句柄 auto-commit 对显式事务主库闸门的零预算判定——S25e 主库面在案先例）；`group_commit/rollback_releases_participant_gates`（:350/:383）。

- Code and Critical Path:
  - `src/pipeline.rs` DML 臂（`:730-845`）——T14 唯一产品代码修改点（`Arc::ptr_eq` 条件的目标闸门获取，置于 `:754-760` 回收块之后、`:763` begin 之前；主库目标回落分支零改动）。
  - `tests/single_writer_guard_test.rs`——新增 auto-commit 路由形态用例落点（互斥两向、释放零残留、读路径、既有回归）。
  - `src/database.rs` 闸门原语/注册表/释放面——零改动（只消费）；若实施发现必须改动即 Stop（执行依据失效）。

**Implementation Guidance**

- 获取点形态（design D14 裁定，非实质细节留给 Act）：`if !Arc::ptr_eq(target_db, database) { let _target_write_gate = target_db.acquire_write_gate().await?; }` 局部绑定持至 DML 臂作用域结束（臂内全部终结路径之后）；不进持有注册表、不做 `tx_write_gate_held` 防重入（Investigation Facts 4）。错误经 `?` 上抛进既有语句错误漏斗。
- 放置次序强制要求：回收（:754）→ 闸门获取 → begin（:763）。「回收先于闸门」不可倒置（自愈序）；「闸门先于 begin」保证闸门失败返回零事务残留。
- 并发测试构造：沿 005 手法——持闸门侧用可确定性停留的形态（显式事务登记闸门语句返回后仍在 = 天然持闸；CALL handler 内 Notify 控点），等待侧零预算即时判定；全部断言确定性，无 sleep/时序窗。auto-commit DML 语句自身无 handler 挂点，其「行中持闸」方向不可确定性构造（见 Risks 首条），以完成态零残留断言合成证明。

**Task Definitions**

### T14: auto-commit 路由 DML 附加目标写闸门 + 单写者守卫测试族扩展

- Requirement/Scenario: R16；S25a、S25b、S25c、S25d、S25e。
- Depends on: Iteration 002 交付面（D6/D8 闸门原语，accepted，`1967454`）；Iteration 005 交付面（CALL 参与闸门与测试先例，accepted，`306c70f`）。
- Targets: `src/pipeline.rs` DML 臂（`execute_stage_routed_gated` Insert/Upsert/Update/Delete 臂，附加目标分支）；`tests/single_writer_guard_test.rs`（新增用例；既有 13 用例零断言变化）。
- Current behavior: auto-commit 路由 DML 写附加目标不取目标库写闸门（Current-State Evidence 1）——其他主句柄持参与库闸门的显式事务路由写者（002）或 CALL 参与写（005）行中时，本路径写语句直接成功落地（S25a/S25b RED 面：互斥缺失，并发写危害面与 002 前主库守卫观测同型）；语句终结后无残闸（现状无闸门）。
- Required behavior: ①附加目标分支在目标库自身闸门上预算等待取得（排队 + busy-timeout 预算；超预算 `DatabaseLocked` 族经既有语句错误漏斗），语句级作用域持至本语句事务终结——持闸门者行中（显式事务路由写者语句返回闸门仍在 / CALL Notify 控点行中）时，auto-commit 路由 DML 零预算即时 `DatabaseLocked`（S25a/S25b GREEN），持闸门者终结释放后重试成功，两写者先后完整落地、终值零丢失更新；②auto-commit 路由 DML 完成后闸门随语句终结释放、注册表零残留——他句柄显式事务路由首写与 CALL `write_row` 零预算即时成功（S25c）；③附加库读路径不受闸门影响（S25d）；④主库目标（ptr_eq 命中）行为逐字节不变——主库 auto-commit DML 既有面、同句柄显式事务持主库闸门时 auto-commit 写零预算 `DatabaseLocked` 既有面（002 `auto_commit_write_times_out_while_tx_holds_gate` 族）、InsertSelect 归一递归单次获取（S25e）。
- Preserve: DML 臂主库目标回落分支零改动；回收→闸门→begin→记账守卫次序（回收与 begin 间插入，次序不可倒置）；`database.rs` 闸门原语/注册表/`release_tx_write_guards_for`/`reclaim_implicit_tx` 零改动；002/005 交付面（:1519-1520、:1546-1548、:2947-2949、:2929）零改动；锁序「自身主库闸门 → 参与库闸门」全局单向不变；附加库读路径不受闸门影响；既有 `single_writer_guard_test`/`caller_operation_test`/`caller_operation_tx_test`/`group_tx_session_test`/`backup_test` 断言零变化。
- Forbidden: 不改 `AttachRoute` 公开语义与路由生命周期结构（触发即 Stop，见 Stop when）；不改 `database.rs` 闸门原语语义；不为多附加文件获取序环新增检测机制；不触碰 005 CALL/`write_row` 参与面与 002 显式事务叶交付面；不改 ISS59 条目文件；不修改既有测试断言。
- First test（RED 先行；与 001/002/005 已交付面的交互显式回归断言在内）:
  - **T14-a 互斥两向**（`tests/single_writer_guard_test.rs` 新用例，`shared_target_fixture` 同构复用）：方向 A（S25a RED）——main1 显式事务路由写 o.u (1,10) 成功（`:1546-1548` 参与闸门登记、语句返回闸门持至终结）行中，main2 auto-commit 路由 `INSERT INTO o.u VALUES (2, 20)`（经 `execute_stage_routed`）零预算即时判定：现状**成功**（互斥缺失，RED 断言失败）；修复后 `DatabaseLocked`，main1 提交释放后 main2 重试成功、两写者先后完整落地、终值 `[(1,10),(2,20)]` 零丢失更新。方向 B（S25b RED）——main1 CALL（`write_pair_handler` + Notify 控点）写 o.u 行中持参与闸门（005 交付面），main2 auto-commit 路由写零预算即时判定：现状成功（RED）；修复后 `DatabaseLocked`，CALL 放行收口释放后 main2 重试成功。命令 `cargo test --test single_writer_guard_test -- --test-threads=1`。**交互回归断言（002/005 交付面）**：持闸门侧即 `:1546-1548` / 005 参与闸门持有面的在案复用（其登记/释放行为被两向断言直接锁定）；main2 重试成功即「目标闸门可经既有终结路径到达」的直接证明。
  - **T14-b 释放零残留（S25c；改动前后均 GREEN）**：main2 auto-commit 路由写 o.u 完成后，main1 侧零预算判定即时成功——显式事务路由首写（`:1546-1548` 获取不被残闸阻塞）+ CALL `write_row`（005 面不被阻塞）；终值断言锁定全部落地行、CALL 回滚行不落地（组释放/回滚纪律既有面合成）。
  - **T14-c 读路径（S25d；改动前后均 GREEN）**：持闸门者行中（005 CALL 控点形态），附加库直读与路由读（`SELECT` 经 `execute_stage_routed`）正常返回。
  - **T14-d 回归面（S25e；GREEN 保持 + 显式交互断言）**：①主库目标不变——main2 auto-commit 路由写**主库表**（ptr_eq 回落分支）在持闸门者行中与空场两态行为与既有面一致（空场成功、同句柄显式事务持主库闸门时零预算 `DatabaseLocked` 沿 002 `auto_commit_write_times_out_while_tx_holds_gate` 既有用例锁定，本 Cycle 零断言变化）；②InsertSelect 归一递归——`INSERT INTO o.u SELECT ...` 形态单次获取（GREEN 面用例：空场执行成功、终值正确；双取自锁若存在即预算超时显形）；③既有受影响批全绿零断言变化（含 `backup_test`——001 窗口面零回归）。
- GREEN condition: T14-a 两方向新用例 GREEN（修复前 RED 实证在案）+ T14-b/T14-c 改动前后 GREEN + T14-d 全部 GREEN + 既有 `single_writer_guard_test` 全目标 GREEN（零断言变化）。
- Verification: `cargo test --test single_writer_guard_test --test caller_operation_test --test caller_operation_tx_test --test group_tx_session_test --test backup_test -- --test-threads=1`（分批或单批串行）+ `cargo test --lib -- --test-threads=1`（`database.rs`/`pipeline.rs` 内嵌单测随改动面回归）。全绿即通过；失败按「获取/持有/释放/自愈」四段归因，行为偏离执行依据即停止。
- Stop when: 修复需要改动 `AttachRoute` 公开语义或路由生命周期结构（叶入口取闸门、routed 表结构变化等）→ 阻塞回报 Plan（ISS59 处置口径「参与库闸门获取点延伸覆盖 auto-commit 路由附加目标路径」范围内才可继续）；实施中发现同一语句存在第二次进入 DML 臂的路径（防重入为实质必需）→ 返回 Plan（D14 防重入裁定失效）；`database.rs` 闸门原语需要改动 → 阻塞回报；零预算确定性构造不可达（无法在不依赖时序的前提下观测互斥）→ 停止并报告最接近的可观测断言，不得虚构不可运行测试；DML 臂附加分支外还需要其他产品代码修改点 → 返回 Plan。

**Invariants**

- 锁序「自身主库闸门 → 参与库闸门」全局单向，无反向获取点；不新增环检测机制（多附加文件交叉获取由预算兜底，proposal 缺口声明 6/7）。
- 释放面四族零新增机制、注册表零新增登记点（写闸门登记入口维持三处：:1519-1520、:1546-1548、:2947-2949）；本 Iteration 获取点不登记——终结释放与既有四族正交。
- 主库目标可观察行为逐字节不变（ptr_eq 回落分支零改动；主库 auto-commit DML、显式事务、路由 DML、备份窗口、CLI 面既有回归集锁定）；附加库读路径不受闸门影响。
- 测试串行 `--test-threads=1`；零新增编译警告（002/005 基线口径，新告警即停；caller_operation_test 两条既有 unused import 为既有现场不清理）。
- ISS59 条目文件零触碰；`database.rs` 零改动预期（实施中发现必须改动即 Stop）。

**Acceptance**

- A22（R16/S25a/S25b → T14-a）：auto-commit 路由 DML 与持参与库闸门写者互斥两向锁定——显式事务路由写者持闸门（语句返回闸门仍在）行中 auto-commit 路由 DML 零预算即时 `DatabaseLocked`，释放后重试成功；CALL 参与写行中（Notify 控点）同向锁定，CALL 收口后重试成功；两向修复前 RED 实证在案（新测试 RED→GREEN）；终值零丢失更新。
- A23（R16/S25c/S25d → T14-b/T14-c）：auto-commit 路由 DML 完成后闸门随语句事务终结释放、注册表零残留（他句柄显式事务路由首写与 CALL `write_row` 零预算即时成功）；附加库读路径不受闸门影响（直读与路由读正常返回）。
- A24（R16/S25e → T14-d）：主库目标行为逐字节不变（ptr_eq 回落分支零改动，既有受影响批全绿零断言变化，含 `backup_test`——001 窗口面零回归）；InsertSelect 归一递归附加目标单次获取（GREEN 面用例锁定，无双取自锁）。
- 映射：R16→T14（A22–A24）；First Test 映射沿 change `tasks.md` RTM（R16 行 = `single_writer_guard_test::auto_commit_routed_dml_excluded_while_participant_gate_held`，名以 Act 实际落点为准）。

**Verification**

- 受影响回归集（Iteration 006 完成判据）：`cargo test --test single_writer_guard_test --test caller_operation_test --test caller_operation_tx_test --test group_tx_session_test --test backup_test -- --test-threads=1` + `cargo test --lib -- --test-threads=1`，分批串行、计数单步管道读取。
- 真实入口：互斥/释放/自愈经 lib 公开入口（`execute_sql`/`execute_stage_routed`/`execute_stage_in_tx_routed`/`register_operation`——002/005 族同构）；CLI/serve 面不可达（单句柄单进程）为结构性事实，互斥验收无 CLI 面——非裁剪，不可达面不虚构。
- 并发判定技术：零预算即时判定（`Database::open_with_lock_wait(..., Some(Duration::ZERO))`）+ 持闸门侧确定性停留形态（显式事务登记闸门语句返回仍在 / CALL handler Notify 控点），全部断言确定性、无时序窗、无固定重复形态。
- 收尾验证分级沿 change Map（全量档在 Iteration 004，覆盖 006 改动面），本 Iteration 不预算全量。

**Gate 2 Readiness**

PASS——Step 5 审查 11 项逐项通过：无 TBD/TODO（修改点单值：DML 臂附加目标分支，置于回收块后、begin 前；获取形态/作用域/不登记裁定全部写明（D14）；测试构造的持闸门侧形态与零预算技术已给先例行号）；无需求裁剪（R16 按 ISS59 条目处置口径原文映射——「参与库闸门获取点延伸覆盖 auto-commit 路由附加目标路径」，排队 + 预算 + `DatabaseLocked` 族、主库目标零改动、读路径不受阻逐项落入 Required behavior/Preserve，RTM 无新增 Missing/Simplified；CLI/serve 不可达为结构性事实非裁剪；S25c 反方向行中观测不可确定性构造已如实注明并以完成态零残留 + 两向行中断言合成，非放水）；tasks/design/Cycle 一致（D14 ↔ T14；006 条目 Verification boundary 与本 Cycle Verification 列一致；004 Depends 已含 006；proposal R16/S25 与本 Cycle 一致）；Current-State Evidence 全部来自当次代码读取与 grep 实测（HEAD=`306c70f`：DML 臂全路径无目标闸门、现行四获取点、abort 直连路径无释放点、InsertSelect 递归单进、回收次序链条、测试族先例行号）；Task 含完整执行依据与 RED/GREEN 条件及停止条件；调用者/影响面/测试入口已定位（DML 臂附加分支单点、002/005 持闸门面、共享附加 Arc 夹具先例）；无关范围零触碰（AttachRoute、CALL/write_row 参与面、显式叶交付面、database.rs 原语、ISS59 条目均排除且进入 Forbidden）；Iteration Map 覆盖全部任务且收尾分级明确（004 全量档，006 改动面入其覆盖）；新 Act 只读公共规则 + 本 Cycle 即可建立第一个先行测试（T14-a 方向 A 的夹具复用、断言序列、先例行号齐备）；非实质未知项仅 guard 绑定变量命名与断言措辞等局部选择，不会迫使 Act 决定接口或错误语义；验证直接观察目标行为——互斥/超时/释放/读路径全部经 lib 真实入口断言，无身份证明机制、判定层或自引用验证。goal 派发授权覆盖本 Gate 的用户批准检查点（Gate 2 对新 Cycle 放行），检查标准未降低。

**Persisted Evidence**

（省略——none：命令、实际结果、修改文件和符号写入 Act Response 即可，无需论证。并发用例均为可低成本重跑的单命令观察。）

**Risks and Notes**

- auto-commit DML 语句自身「行中持闸」方向不可确定性观测（DML 臂无 handler 挂点，语句同步执行至终结）——互斥证明由两向行中断言（持闸门侧 = 显式事务登记面 / CALL Notify 控点面）+ 完成态零残留断言（T14-b）合成；机制上两侧消费同一把 tokio Mutex，单向行中断言 + 终结释放证明覆盖合同。如实注明，非裁剪。
- InsertSelect 归一递归若存在本调查未见的第二次 DML 臂进入路径，即触发 Stop when 第 2 条返回 Plan（D14 防重入裁定失效）——Current-State Evidence 2 的单进结构为当次读码结论，实施时以 T14-d ② 的 GREEN 面用例守门。
- 多附加文件交叉获取理论序环（两主句柄相反次序）——002 已接受边界（预算兜底 `DatabaseLocked`），006 不新增机制（proposal 缺口声明 6/7）。
- 既有 `caller_operation_test` 两条 unused import 警告为既有现场（005 Act Response 已核对 stash 基线），本 Cycle 不触碰不清理。

## Act Response

- Status: reported

### 实际改动

**T14（ISS59 修复，design D14）**：`src/pipeline.rs::execute_stage_routed_gated` 的 DML 臂（Insert/Upsert/Update/Delete 匹配臂）在回收块之后、`transaction_manager.begin` 之前单点新增目标闸门获取段（+24 行，现行 :761-784）：

```rust
let _target_write_gate = if !std::ptr::eq(target_db, database) {
    Some(target_db.acquire_write_gate().await?)
} else {
    None
};
```

- **语句级作用域**：guard 绑定于臂顶（回收 → 闸门 → begin → 记账守卫次序，次序不可倒置项保持原序），持至 DML 臂块作用域终结——臂内全部终结路径（executor 构造失败 abort :808-822、执行错误 abort :834-849、abort 失败返回、commit 失败返回、成功落出）之后释放；语句 future 被放弃时随析构释放，放弃零残闸。`?` 失败路径（闸门超预算 `DatabaseLocked` 族）在 begin 之前返回——闸门失败零事务残留。
- **不进持有注册表**（D14 裁定落地）：无 `register_tx_write_gate` 调用——grep 实测登记入口维持三处既有（现行 :1544 显式事务叶、:1572 参与叶、:2973 `write_row`）；两条 abort 直连路径（经 `transaction_manager.abort` 不经 `Database::rollback` 释放单点）因 guard 随臂析构而不需要释放点，防残闸裁定成立。
- **主库目标零改动**：`std::ptr::eq` 命中（回落分支）不获取——叶 :504-505 已持主库闸门，tokio Mutex 非重入防自锁；主库面行为逐字节不变。
- **InsertSelect 归一递归**：目标闸门获取不 gate 于 `policy`——`Held` 只防主库闸门重取（叶 :504 条件不变），目标库闸门是另一把 Mutex；外层 InsertSelect 臂不进 DML 臂、递归（`WriteGatePolicy::Held`，现行 :656-662）恰一次进 DML 臂取目标闸门一次，无双取自锁面（T14-d ② GREEN 面守门，Stop 条件未触发）。
- **锁序**：叶主库闸门 → 臂目标闸门，「自身主库闸门 → 参与库闸门」全局单向不变；diff 无反向获取点。

**测试（`tests/single_writer_guard_test.rs`，+313 行纯新增、0 删改，既有 13 用例零断言变化）**——新用例五（夹具/辅助全部复用 005 交付面：`shared_target_fixture`、`routed_plan`、`write_pair_handler`、`attached_rows`、`assert_database_locked`）：

1. `auto_commit_routed_dml_excluded_while_participant_gate_held`（A22/S25a，RTM R16 行名精确落位）——main1 显式事务路由写 o.u (1,10) 成功（:1572 参与闸门登记、语句返回闸门持至终结）行中，main2 auto-commit 路由 INSERT 零预算即时 `DatabaseLocked`；main1 提交释放后重试成功；终值 [(1,10),(2,20)] 零丢失更新。
2. `auto_commit_routed_dml_excluded_while_call_participant_gate_held`（A22/S25b）——main1 CALL（`write_row` 写 (1,10) 后 Notify 控点停留）行中持参与闸门（:2973 面），main2 auto-commit 路由写零预算即时 `DatabaseLocked`；放行收口（roster 组释放）后重试成功；终值同上。
3. `auto_commit_routed_dml_release_leaves_no_residual_gate`（A23/S25c，改动前后均 GREEN）——main2 auto-commit 路由写完成后：main1 显式事务路由首写零预算即时成功、auto-commit CALL `write_row` 零预算即时成功、显式事务 CALL + 回滚（回滚行 (4,40) 不落地）；终值 [(1,10),(2,20),(3,30)]。
4. `attached_reads_unaffected_while_call_holds_gate`（A23/S25d，改动前后均 GREEN）——CALL 控点行中，附加库直读与路由读（`SELECT` 经 `execute_stage_routed`）正常返回。
5. `main_target_routed_write_and_insert_select_recursion_unaffected`（A24/S25e，GREEN 保持 + 显式交互断言）——①CALL 行中与空场两态，main2 auto-commit 路由写**主库表**（ptr 等价回落分支）均成功；②`INSERT INTO o.u SELECT id, n FROM t` 归一递归空场单次获取成功、终值 [(1,10),(7,70),(8,80)]（双取自锁即零预算显形）。

### 与计划的偏差（均非实质，无阻塞）

1. **同一性判定 `Arc::ptr_eq` → `std::ptr::eq`**：Guidance 建议形态 `Arc::ptr_eq(target_db, database)` 无法直接编译——`routed_db` 返回 `(&Database, &str)`（未命中路由即原样返回 `database` 引用），两个操作数均为 `&Database` 而非 `Arc` 句柄。改用 `std::ptr::eq(target_db, database)`（地址相等 ⇔ 主库回落分支；附加目标经 `Arc::as_ref` 解引用，同一堆分配同址），语义与 `Arc::ptr_eq` 逐点等价。备选「`routed_db` 改返回 `&Arc<Database>`」属共享 helper 签名改动，超出 Task Definition 单点修改范围。Guidance 明示获取点形态属「非实质细节留给 Act」，记录在案。
2. **RTM R16 行名落位**：`single_writer_guard_test::auto_commit_routed_dml_excluded_while_participant_gate_held` 由方向 A 用例精确采用；方向 B 用例名追加 `call` 限定（`名以 Act 实际落点为准` 授权范围内）。
3. **rustfmt**：`tests/single_writer_guard_test.rs` 4 处偏差全部落在本 Cycle 新增块，一次应用后 check 洁净（005 同手法）；`src/pipeline.rs` 首检即洁。

### 自检发现（Gate 3）与遗留 Minor

- 无 Critical/Important。全量 diff 自查：`src/pipeline.rs` +24 行恰为 DML 臂单点获取段（注释齐备，含 D14 裁定与次序强制说明）；`tests/single_writer_guard_test.rs` +313 行纯新增 0 删改；`database.rs` 零改动（Stop 条件未触发——闸门原语只消费）；002/005 交付面（现行 :1543/:1571/:2973 获取点）零触碰；`AttachRoute` 公开语义与路由生命周期结构零改动；ISS59 条目文件零触碰；写闸门获取点现为五处（:505/:780 新/:1543/:1571/:2972）、登记入口维持三处零新增。
- 遗留 Minor（既有现场，不处理）：`caller_operation_test` 两条 unused import 警告（`Child`/`Write`）——本 Cycle 未触碰该文件，警告集合与 005 基线一致零新增。

### 验证命令与实际结果（全部 `--test-threads=1` 串行）

- **T14-a RED（先行测试，改动前全目标运行）**：`cargo test --test single_writer_guard_test -- --test-threads=1` → 16 passed / **2 FAILED**：`auto_commit_routed_dml_excluded_while_participant_gate_held`（`must be excluded while M1 holds the gate: AffectedRows(1)`）与 `auto_commit_routed_dml_excluded_while_call_participant_gate_held`（`must be excluded while CALL holds the gate: AffectedRows(1)`）——互斥缺失实证（行中成功落地）；同轮 T14-b/c/d 三用例与既有 13 用例 GREEN（改动前合法观察在案）。
- **GREEN**：同命令（实现落地 + rustfmt 后）→ **18 passed / 0 failed**（2.72s）。
- **受影响回归批（Iteration 006 完成判据）**：`cargo test --test single_writer_guard_test --test caller_operation_test --test caller_operation_tx_test --test group_tx_session_test --test backup_test -- --test-threads=1` → **5 目标 49/0**（18 + 11 + 7 + 8 + 5；`backup_test` 5/0 = 001 窗口面零回归；既有用例零断言变化）。
- **lib**：`cargo test --lib -- --test-threads=1` → **566 passed / 0 failed / 1 ignored**（与 002/005 基线逐项一致）。
- **rustfmt（--edition 2021 --check，仅改动文件）**：`src/pipeline.rs` 洁；`tests/single_writer_guard_test.rs` 一次应用后洁。
- **警告**：仅 caller_operation_test 两条既有 unused import 与 `/home/daivy/.cargo/config` 弃用提示（非本仓代码）；零新增警告。

### Acceptance 对照

- **A22 ✓（R16/S25a/S25b → T14-a）**：互斥两向锁定且修复前 RED 实证在案（受影响面 `AffectedRows(1)` 即行中成功落地）；显式事务路由写者持闸门（语句返回闸门仍在）行中 auto-commit 路由 DML 零预算即时 `DatabaseLocked`、提交释放后重试成功；CALL 参与写行中（Notify 控点）同向锁定、收口后重试成功；终值两写者零丢失更新。
- **A23 ✓（R16/S25c/S25d → T14-b/T14-c）**：auto-commit 路由 DML 完成后闸门随语句事务终结释放、注册表零残留（他句柄显式事务路由首写与 CALL `write_row` 零预算即时成功、显式事务 CALL 回滚行不落地）；附加库读路径不受闸门影响（直读与路由读正常返回）。
- **A24 ✓（R16/S25e → T14-d）**：主库目标行为逐字节不变（ptr 等价回落分支两态成功，002 `auto_commit_write_times_out_while_tx_holds_gate` 既有用例零断言变化锁定同句柄主库闸门面；受影响批 49/0 全绿含 `backup_test`——001 窗口面零回归）；InsertSelect 归一递归附加目标单次获取（GREEN 面用例锁定，无双取自锁）。

**Invariants 核对**：锁序「自身主库闸门 → 参与库闸门」全局单向（臂目标闸门在叶主库闸门之后取得，diff 无反向获取点，无新增环检测机制）；释放面四族零新增机制、注册表零新增登记点（登记入口维持 :1544/:1572/:2973 三处，本 Iteration 获取点 :779 不登记——终结释放与既有四族正交）；主库目标可观察行为逐字节不变（受影响批 + lib 零回归 + diff 结构核对——DML 臂附加分支外零触碰）；附加库读路径不受闸门影响（T14-c + `backup_test` 直读批绿）；测试全串行 `--test-threads=1`；零新增警告；`database.rs` 与 ISS59 条目零触碰。

### 语句级作用域与不进注册表裁定（D14）落地核实

- 作用域机制：`let _target_write_gate` 绑定于臂顶、drop 于臂块末（编译器作用域规则，非运行时钩子）——互斥窗口 = 本语句事务全程（auto-commit 语句即完整事务），与叶 :504-505 主库闸门纪律同源；持闸门者行中断言（两向）+ 完成态零残留断言（T14-b）合成覆盖合同（Risks 首条声明的边界保持：auto-commit DML 自身行中持闸方向不可确定性构造，如实注明非裁剪）。
- 注册表正交：本路径无 `register_tx_write_gate` 调用；两条 abort 直连路径（executor 构造失败 :808 区、执行错误 :834 区）无释放点需求——guard 随臂析构，防残闸裁定经 T14-b 完成态断言验证。
- 回收次序：回收（:777 区）→ 闸门（:779）→ begin（:787 区）——被放弃语句残闸先自愈再排队；闸门失败返回时 begin 未执行、零事务残留（`?` 早返回）。

### Experience Candidates

无——本 Cycle 未发现 change 范围外实质缺陷；Stop 条件全部未触发（AttachRoute 结构零改动、InsertSelect 单进结构实测成立、database.rs 零改动、零预算确定性构造可达）。

## Plan Review

- Review Result: accepted

**Findings**

独立检查（非 Act 自检代替）：完整阅读 `6f45e20` 全 diff（3 文件 +405：`src/pipeline.rs` +24、`tests/single_writer_guard_test.rs` +313 纯新增、Cycle 文件 +68），逐项核对 Act Response 声明与代码一致；后继产物（Iteration 004 首个 Cycle，Status: ready）已写入并核验后本 Review 定稿。

1. **+24 单点与次序核对 ✓（无偏差）**：获取段落位 DML 臂内——`routed_db`（:746）→ readonly 拒绝（:747-749）→ 回收（:754-759，`Reclaim failed:` 漏斗）→ **闸门（:779-783，注释 :761-778）** → `begin`（:787）→ 记账守卫（:793）。「回收 → 闸门 → begin → 记账守卫」次序与 Plan 强制要求逐项一致，无倒置。

2. **生存期与零残闸论证闭合 ✓（D14 不进注册表裁定成立）**：`let _target_write_gate` 绑定（`Option<WriteGateGuard>`）于臂顶，drop 于臂块末——臂内全部终结路径逐一核对：readonly 拒绝与回收失败在闸门获取前返回（无闸无事务）；`acquire_write_gate` `?` 失败在 begin 前返回（`DatabaseLocked` 族、零事务残留、无 guard 可残）；executor 构造失败 abort 直连返回（:808-822）、执行错误 abort 失败返回（:843-846）、commit 失败返回（:856-860）——三处 `return` 时 guard 随臂作用域析构释放；abort 成功 disarm 后落出（:848）与成功提交 disarm 后返回 `response`（:862-865）——guard 均于臂块终结释放。绑定名带下划线前缀但仍为具名 `let`，生存期到作用域末（非 `let _ =` 立即丢弃形态——本点为防残闸的关键结构，已专门核对）。语句 future 于 await 点被丢弃时 guard 随 future 析构。两条 abort 直连路径不经 `Database::rollback` 释放单点、故无释放点需求——grep 实测 `register_tx_write_gate` 维持三处既有（:1544/:1572/:2973）、获取点恰五处（:505/:780/:1543/:1571/:2972）、`database.rs` 零改动（diff 仅 3 文件），D14 零残闸论证闭合。

3. **主库回落零获取与 `std::ptr::eq` 等价性 ✓**：`routed_db`（pipeline.rs:2806-2815）返回 `(&Database, &str)`——命中路由取 `entry.db.as_ref()`（Arc 解引用，同一堆分配同址）、未命中原样返回 `database` 引用；`std::ptr::eq(target_db, database)` 真 ⇔ 主库回落分支 → `None` 零获取，与叶 :504-505 已持主库闸门（tokio Mutex 非重入）不构成自锁。与 `Arc::ptr_eq` 逐点等价核实：主库 Arc 克隆进路由 → 两判定均真；各自独立分配 → 两判定均假——全场景行为一致，T14-d ① 用例（CALL 持附加闸门行中 + 空场，主库目标路由写两态成功）实证防自锁面。

4. **InsertSelect 归一递归无双取 ✓**：递归点（:632-638）以 `WriteGatePolicy::Held` 进入——`Held` 只抑制叶主库闸门重取（:504 条件），新目标闸门（:779）不 gate 于 policy；`write_plan_kind(InsertSelect)` = `Some("INSERT")`（:931 起），外层持主库闸门、递归恰一次进 DML 臂取目标闸门一次；外层 InsertSelect 臂自身不进 DML 臂。双取若存在即零预算显形 `DatabaseLocked`——T14-d ② GREEN 面用例（AffectedRows(2) + 终值三行）守门成立，Stop 条件未触发。

5. **测试质量核对 ✓**：5 新用例纯新增（diff 单一尾接 hunk `@@ -840,3 +840,316 @@`，前 840 行与父提交逐字节一致经 `diff` 核实；`#[tokio::test]` 计数 13 → 18）；零预算即时判定成立（`shared_target_fixture` 三库全部 `Some(Duration::ZERO)`，`open_zero_budget_named` 实读）；持闸门侧确定性停留形态（显式事务登记闸门语句返回仍在 / CALL Notify 控点）无 sleep 无时序窗；终值断言无放水——两方向 `[(1,10),(2,20)]` 零丢失更新、释放用例锁定回滚行 (4,40) 不落地终值 `[(1,10),(2,20),(3,30)]`、递归用例 `[(1,10),(7,70),(8,80)]` 且 `AffectedRows(2)` 精确断言（其余结果一律 panic）；既有 002 `auto_commit_write_times_out_while_tx_holds_gate` 等既有用例零断言变化。

6. **偏差分类（三项，均非实质、不阻塞）**：①`Arc::ptr_eq` → `std::ptr::eq`——**Act 偏离**（兼 Plan 遗漏成分：Guidance 建议形态与 `routed_db` 返回 `&Database` 不匹配、未核编译性；但 Guidance 明示获取点形态属「非实质细节留给 Act」预授权，Act 修正并记录）——语义等价经本 Review 独立核实（第 3 条），备选「`routed_db` 改返回 `&Arc<Database>`」属共享 helper 签名改动、超出单点修改范围，弃选正确。②RTM R16 行名落位——**Act 偏离**，授权明示「名以 Act 实际落点为准」，方向 A 用例精确采用 RTM 名、方向 B 加 `call` 限定。③rustfmt 4 处（全落新增块）——**Act 偏离**，机械格式化，005 同手法先例。三项均不阻塞既有 Acceptance。

7. **验证结论沿用声明**：HEAD = `6f45e20`、工作区洁净、其后零提交零改动（本 Review 只读 git 核实）——act 报告的全部验证结论（T14-a RED 16 passed/2 FAILED 两用例点名 `AffectedRows(1)` 互斥缺失实证 → GREEN 18/0；T14-b/c 改动前后均 GREEN；受影响批 5 目标 49/0〔18+11+7+8+5 算术自洽〕；lib 566/0/1 与 002/005 基线逐项一致；零新增警告；rustfmt 洁净）覆盖未变化，按公共规则 › 验证 沿用，不重跑。

8. **Minor（不阻塞，记录在案）**：①pipeline.rs 注释「附带目标经 `Arc` 解引用」措辞——应为「附加目标」，纯注释笔误不触碰行为（Surgical Changes 下不为注释笔误单独返工）；②Act Response「语句级作用域与不进注册表裁定」段「回收（:777 区）」行号指称松散（回收代码实为 :754-759，:777 为注释区尾）——次序结论本身经本 Review 独立核实无误，属叙述指称精度问题。既有 `caller_operation_test` 两条 unused import 警告为既有现场，维持不清理。

**Acceptance Gaps**

无——A22/A23/A24 经代码、diff 与沿用结论逐项核对全部成立（Act Response Acceptance 对照与第 1–5、7 条独立核实一致）。

**Evidence**

- `git show 6f45e20` 全 diff 独立阅读（本 Review 当次执行）；`src/pipeline.rs` :504-508（叶主库闸门）、:604-638（InsertSelect 递归）、:729-866（DML 臂全路径）、:931 起（write_plan_kind）、:2806-2815（routed_db）、:1543-1544/:1571-1572/:2972-2973（既有获取/登记点）当次读取核对；`tests/single_writer_guard_test.rs` :448-519（零预算夹具与断言辅助）、:840-1155（5 新用例）当次读取核对。
- 验证结论来源：Iteration 006 Act Response 验证段（`6f45e20` 提交内）；沿用依据 = 上述第 7 条只读 git 核实。

**Follow-up Decision**

A22、A23、A24 全部成立（Act Response Acceptance 对照与 diff、代码、沿用结论逐项一致，本 Review 独立核对）；偏差三项全部非实质且不阻塞既有 Acceptance；无 Acceptance Gaps。`accepted`——Iteration 006 完成；ISS59 修复交付，条目关闭归 experience-recorder（用户指令）。Iteration Map 实施轮（000/001/002/003/005/006）全部 accepted，按 Map 展开最后 Iteration 004（收尾全量，全量档），首个 Cycle 已创建并通过 Gate 2（Status: ready）。

**Next Cycle**

None

**Next Iteration**

`iterations/004-final-regression/000-initial.md`（收尾全量回归与状态交接——Map 最后一个 Iteration，全量档验证，Gate 2 PASS 后 Status: ready）

