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
