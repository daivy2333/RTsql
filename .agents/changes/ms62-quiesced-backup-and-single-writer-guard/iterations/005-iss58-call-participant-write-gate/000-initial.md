# Iteration 005 / Cycle 000: CALL 参与库写闸门与放弃自愈（ISS58）

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T13
- Inherited scope: R15（proposal › 遗留收口节）与 design D13 全部内容；Iteration 002 交付的闸门基建与释放面（D6/D8：`write_gate` 字段、`acquire_write_gate` 预算等待、持有注册表、`release_tx_write_guards_for` roster 遍历、`reclaim_implicit_tx` F1 释放点）只消费不改动。Starting point 引用 Iteration 002/003 最终 Act Response 的改动与验证结论及 accepted Review：分支 HEAD = `eb88da2`（003 Review 同批 accepted；src/ 相对 `1967454` 仅 pipeline.rs T11 单匹配臂 +14 行，tests/ 仅 system_table_test 新测试，003 验证段当次实测：受影响批 4 目标 41/0、lib 566/0/1、零新增警告，产生后工作区未变化，直接沿用）。002 基线（`1967454` 验证段）：受影响批 11 目标 120/0、lib 566/0/1。测试纪律沿 change 全局：串行 `--test-threads=1`、计数单步管道读取、并发判定用零预算即时判定技术（非时序敏感，无固定重复形态需求）。ISS58 来源与处置口径见条目（主仓库 `.agents/issues/ISS58-call-write-row-missing-participant-write-gate.md`，Status: open，处置 scheduled → 本 change 增补 Iteration）；本 Cycle 交付修复与测试，条目关闭归 experience-recorder。
- Excluded scope: auto-commit 路由 DML 写附加目标不经目标库闸门的跨主句柄面（design D13「报告不并入」——Issue 候选，见 Risks）；CALL 生命周期语义变化（begin/commit/守卫武装结构，Stop 条件）；行级锁接线（I103）；多附加文件获取序环检测机制（proposal 缺口声明 6，预算兜底）；ISS58 条目文件改写（recorder 职责）；收尾全量（Iteration 004）。

**Objective**

- **T13（ISS58 修复，design D13）**：`OperationContext::write_row` 附加目标分支取得参与库写闸门——与 `execute_stage_in_tx_routed_gated` 附加写目标点（:1546-1548）逐项同型（预算等待取得、按参与事务 id 登记持至事务终结、`tx_write_gate_held` 防重入），CALL 附加文件写入与路由语句参与库写入互斥（S24a/S24b）；CALL 放弃场景的参与库回收触发点补齐（S24c，第二缺口闭合）；单写者守卫测试族扩展覆盖 CALL 形态（互斥两方向 + 零预算 `DatabaseLocked` + 放弃自愈 + 主库面/组释放回归，S24d/S24e）。完成后单写者不变量在附加库参与事务路径成立（对取闸门的路由写者），路由写路径与 CALL 主库写路径行为逐字节不变。

**Investigation Facts**

- Starting point: 分支 HEAD = `eb88da2`（Iteration 003 accepted，T11 单匹配臂为本分支对 pipeline.rs 的唯一在案改动）。本 Iteration 首次触及的代码为 `src/pipeline.rs::OperationContext::write_row` 附加目标分支与 `tests/single_writer_guard_test.rs` 扩展；`database.rs` 闸门/注册表/释放面零改动预期（只消费）。

- Current-State Evidence（HEAD=`eb88da2` 当次读取实测）：

  1. **缺陷面（ISS58）**：`write_row`（src/pipeline.rs:2885 起，签名 :2886）：`resolve_table` → `get_table` 表存在门 → 行宽门 → 附加目标分支（:2925-2938，`Arc::ptr_eq(&db, &self.database)` else 臂）：`open_or_reuse_participant(&self.database, self.main_tx_id, &entry)`（:2928，键 = 主事务 id；内部 `register_in_tx_participant` 登记 roster，:2797 起）+ `arm_participants` 门控的 `arm_participant_guard`（:2876 起，推入 `db.implicit_tx_guard(participant_tx_id)`——放弃回收**记账**守卫，非写闸门）→ 构造 `PhysicalPlan::Insert` → `create_executor_from_plan`（目标库自身 tx id）→ 逐行写。**全程无参与库 `write_gate` 获取点**——全文件闸门获取点仅三处（:505 主库 auto-commit 叶、:1519 主库显式事务叶、:1547 参与库附加写目标点，grep 实测无第四处）。
  2. **同型模板（002 交付，:1546-1548）**：`if !participant_db.tx_write_gate_held(*participant_tx_id) { let guard = participant_db.acquire_write_gate().await?; participant_db.register_tx_write_gate(*participant_tx_id, guard); }`——预算等待、按参与事务 id 登记、防重入、持至事务终结。
  3. **闸门原语（database.rs，零改动消费）**：`acquire_write_gate`（:1820）——`tokio::time::timeout(self.lock_wait_budget, self.write_gate.clone().lock_owned())`，超时 → `DatabaseLocked("write gate held by another writer: <path>")`（sqlstate None，既有语句错误漏斗，CLI 语句面 exit 3）；`None` 预算 → 5000ms 默认，`Some(0)` 即时判定。持有注册表：`tx_write_gate_held`（:1842）、`register_tx_write_gate`（:1849，`or_insert` 幂等防重入兜底）、`release_tx_write_gate`（:1864，取出即释放）。
  4. **释放面（002 四族终结路径，零新增机制预期）**：`release_tx_write_guards_for(tx_id, participants)`（:1873，主库自身注册表 + roster 参与者各按其自身库注册表/自身 tx id）在 `commit_dispatch`（:1139，释放先于提交路径与 session_gate 等待）与 `rollback`（:1388，释放先于中止）入口单点；`reclaim_implicit_tx`（:1244）中止前 `release_tx_write_gate`（F1，002 补齐的第三条终结路径）；注册表随 Database 实例析构（第四族，结构性）。
  5. **CALL 两臂**：auto-commit 臂（pipeline.rs:643-720）——`reclaim_abandoned_implicit_transactions`（:651，**仅主库**）→ `begin` → 主库 `implicit_tx_guard` → 上下文（`arm_participants: true`、`guards`/`armed_participants` 向量）→ handler → 成功 `database.commit(tx)`（`commit_dispatch` 按 roster 现状分流组提交并释放全员闸门）+ 全守卫解除；失败 `database.rollback`（组回滚释放）+ 解除；放弃 = CALL future 丢弃 → 各守卫析构 → 各自库登记 → 下一触发点回收。显式事务臂（:1662-1697）——`arm_participants: false`（无语句放弃语义），参与事务键 = 会话事务 id，随会话 COMMIT/ROLLBACK 组分流收口。
  6. **第二缺口（本 Iteration 补齐项）**：回收触发点清单——CALL 臂 :651（主库）、DML 臂 :754（target_db，可为附加库）、CTAS 臂 :1106、`maybe_auto_checkpoint`（database.rs:1306）、`checkpoint_under_session_gate`（:1582）、`backup_to`（:1675）、alter_table.rs:112（目标库）——**无任何触发点在 CALL 参与路径触及参与库**。闸门落地后，CALL 行中放弃会在参与库残留：登记的参与事务（守卫析构登记）+ 注册表中的闸门 guard；后续同文件 CALL（CALL 臂只回收主库 → write_row 开新参与事务 → 闸门获取被残留 guard 阻塞）全部预算超时 `DatabaseLocked`，直至某个路由 DML（:754）/checkpoint/backup 触及该附加文件才自愈——F1 同形「不自锁不可达」缺口，属闸门获取点纪律（镜像 :754「回收先于本语句写」），非 CALL 生命周期语义变化。
  7. **可达性**：CALL ∈ `write_plan_kind`（pipeline.rs:937）→ CALL 语句在叶入口（:504-505）持**主库**闸门至语句收口——同句柄全部语句（含显式事务、路由 DML）经同一把主库闸门串行，同句柄面无并发窗口；附加文件（附加库自身 `write_gate`）的互斥缺口只在**跨主句柄共享附加 `Arc<Database>`** 的 lib 面可达（`AttachRoute` 公开 API；`tests/single_writer_guard_test.rs::two_db_fixture` 即双库 + 路由共享先例）。CLI/serve：CALL 注册表恒空 → 计划期 42883 先于执行，且单句柄单进程。
  8. **释放闭合性核验（登记形态下 write_row 新登记点的四族覆盖）**：①组提交 roster ✓（参与事务经 `open_or_reuse_participant` 已登记 roster，释放遍历按参与者自身库/自身 tx id 命中新登记点）；②组回滚 ✓（:1388 同构）；③放弃回收——机制在（F1 释放点），**触发点缺**（第二缺口，随本 Cycle 补齐）；④注册表随实例析构 ✓。显式事务内 CALL 与同事务路由语句共享参与事务 id（键 = 主事务 id）→ 闸门防重入天然互认，无双取（tokio Mutex 非重入，`tx_write_gate_held` 命中即直进）。
  9. **测试族先例（同构基础）**：`tests/single_writer_guard_test.rs`——`open_zero_budget`（:131）、`two_db_fixture`（:313：主库 + 附加库 `Database::open_with_lock_wait(..., Some(Duration::ZERO))` + `AttachRoute` 键 "o"）、`routed_plan`（:298）、`execute_stage_in_tx_routed` 公开入口、`execute_stage_routed` 公开入口（pipeline.rs:467 包装）；零预算 `DatabaseLocked` 即时判定技术（`auto_commit_write_times_out_while_tx_holds_gate` :253 形态）；组释放两测（`group_commit_releases_participant_gates` :342、`group_rollback_releases_participant_gates` :375）。CALL handler 注册与 `write_row` 调用形态：`register_operation(name, argc, handler)` + `Arc::new(move |ctx: OperationContext, args: Vec<Value>| Box::pin(async move { ctx.write_row(...).await }))`（tests/caller_operation_test.rs:51-53、:113）；CALL 执行经 `db.execute_sql("CALL name(args)")`（经 `execute_stage_routed` 公开链，route 由 `plan_stage_routed` 注入计划节点）。

- Code and Critical Path:
  - `src/pipeline.rs::OperationContext::write_row` 附加目标分支（:2925-2938）——T13 唯一产品代码修改点（闸门获取 + 登记 + 防重入 + 参与库回收触发点；主库 `Arc::ptr_eq` 分支零改动）。
  - `tests/single_writer_guard_test.rs`——新增 CALL 形态用例落点（互斥两方向、放弃自愈、主库纪律、组释放扩展）。
  - `src/database.rs` 闸门/注册表/释放面——零改动（只消费）；若实施发现必须改动即 Stop（执行依据失效）。

**Implementation Guidance**

- 实施顺序：T13-a 互斥闸门（RED→GREEN）→ T13-b 放弃自愈触发点（闸门落地后建立 RED → 补触发点 → GREEN）→ T13-c 回归面。T13-b 的 RED 依赖闸门已落地（无闸门时 CALL 放弃不留残闸、重跑前真通过），两步 RED 顺序为本 Task Definition 预声明的既定次序，非验证重复。
- write_row 参与回收触发的放置要求（非实质细节留给 Act）：先于参与闸门获取执行（回收先释放残留 guard，避免新获取等自己的泄漏）；空登记回收为零成本直通（`drain` 空即返回）；不得为「每行一次」无谓重复触发而改动参与事务复用结构。
- 并发测试构造：CALL 侧 handler 内以 `Notify`/channel 控点停留（行 1 写入后通知测试、等待放行），另一写者侧零预算即时判定——全部判定为确定性断言，无 sleep/时序窗。

**Task Definitions**

### T13: CALL 参与库写闸门 + CALL 放弃自愈触发点 + 单写者守卫测试族扩展

- Requirement/Scenario: R15；S24a、S24b、S24c、S24d、S24e。
- Depends on: Iteration 002 交付面（D6/D8 闸门基建、持有注册表、F1 释放点——accepted，`1967454`）。
- Targets: `src/pipeline.rs::OperationContext::write_row` 附加目标分支；`tests/single_writer_guard_test.rs`（新增用例；既有用例零断言变化）。
- Current behavior: CALL 经 `write_row` 写附加库不取参与库写闸门（Current-State Evidence 1）——CALL 行中，其他主句柄持参与库闸门的显式事务路由写语句可并发写入同一附加文件（S24a RED 面：互斥缺失）；CALL 放弃无自愈问题未显形（无闸门即无残留）。CALL 主库写经语句叶主库闸门（CALL ∈ `write_plan_kind`），显式事务内 CALL 经会话组路径收口（既有行为，保持不变）。
- Required behavior: ①附加目标分支在参与库自身闸门上预算等待取得并以参与事务 id 登记（`:1546-1548` 同型 + `tx_write_gate_held` 防重入），持至事务终结——auto-commit CALL 持至语句收口（commit_dispatch/rollback 释放），显式事务 CALL 与同事务路由语句共享登记（键 = 主事务 id 派生的同一参与事务 id），CALL 行中其他主句柄写参与库的显式事务路由写语句按预算排队（S24a GREEN）/零预算即时 `DatabaseLocked`（S24b），CALL 收口释放后重试成功；②write_row 参与路径在参与闸门获取前对参与库执行既有 `reclaim_abandoned_implicit_transactions`（S24c：CALL 放弃 → 同文件下一次 CALL 正常执行，放弃的行零落地）；③主库分支、路由参与闸门点、两叶行为、释放面四族、busy-timeout 预算通道与 `DatabaseLocked` 文案全部不变。
- Preserve: `write_row` 主库分支（`Arc::ptr_eq` 命中）零改动；CALL 两臂结构（begin/commit/rollback/守卫武装/解除序）零改动；`acquire_write_gate`/注册表/`release_tx_write_guards_for`/`reclaim_implicit_tx` 零改动；锁序「自身主库闸门 → 参与库闸门」全局单向不变；附加库读路径不受闸门影响（S24d）；既有 `single_writer_guard_test`/`caller_operation_test`/`caller_operation_tx_test`/`group_tx_session_test`/`backup_test` 断言零变化。
- Forbidden: 不改 CALL 臂生命周期结构（触发该条件即 Stop，见 Stop when）；不改 `database.rs` 闸门原语语义；不为多附加文件获取序环新增检测机制；不触碰 auto-commit 路由 DML 附加目标闸门面（D13 报告不并入）；不改 ISS58 条目文件；不修改既有测试断言。
- First test（RED 先行；与 Iteration 001/002 已交付面的交互显式回归断言在内）:
  - **T13-a 互斥两方向**（`tests/single_writer_guard_test.rs` 新用例，`two_db_fixture` 同构扩展为双主句柄共享附加 Arc + CALL 注册）：方向 1（S24a RED）——CALL（M1，handler 写 F 行 1 后于控点停留）行中，M2 显式事务路由写 F 零预算即时判定：现状**成功**（互斥缺失，RED 断言失败）；修复后 `DatabaseLocked`，CALL 放行收口后重试成功、两写者先后完整落地、终值断言零丢失更新。方向 2（S24b）——M2 显式事务路由写 F 先持参与库闸门（行中停留），M1 的 CALL `write_row` 零预算即时 `DatabaseLocked`（现状成功，同测试族 RED 面），M2 提交释放后 CALL 重试完成。命令 `cargo test --test single_writer_guard_test -- --test-threads=1`。**交互回归断言（002 交付面）**：M2 侧即 `:1546-1548` 参与闸门持有面的在案复用（路由写者持闸门行为本身被两方向断言直接锁定）；CALL 收口后的零预算重试成功即「CALL 登记的参与闸门经终结路径释放」的直接证明。
  - **T13-b 放弃自愈**（闸门落地后建 RED）：CALL 行中放弃（task abort 于控点）→ 放弃的行零落地断言 → 同文件重跑同 CALL：现状（有闸门无触发点）`DatabaseLocked`（RED）→ 补触发点后成功且终值一致（GREEN）。
  - **T13-c 回归面（GREEN 保持 + 显式交互断言）**：①CALL 主库闸门纪律（S24e）——M 显式事务首写持主库闸门行中，同句柄 auto-commit CALL 零预算即时 `DatabaseLocked`（002 叶纪律对 CALL 路径的在案延续，改动前后都必须 GREEN）；②组释放扩展（S24e/002 释放纪律）——auto-commit CALL 写 F 提交后、显式事务 CALL + 回滚后，M2 对 F 的零预算路由首写均成功（CALL 登记点经 roster 释放的直接断言）；③S24d——F 闸门持有期间 M2 对 F 的 SELECT 正常返回；④**001 交付面（备份窗口）**：`backup_test` 批全绿（窗口机制零回归；CALL 与普通写语句同叶同闸门点，S5/S6 既有断言对 CALL 经同一叶成立，结构核对由本 Review 承担）。
- GREEN condition: T13-a 两方向新用例 GREEN（修复前 RED 实证在案）+ T13-b 自愈用例 RED→GREEN + T13-c 全部 GREEN + 既有 `single_writer_guard_test` 全目标 GREEN（零断言变化）。
- Verification: `cargo test --test single_writer_guard_test --test caller_operation_test --test caller_operation_tx_test --test group_tx_session_test --test backup_test -- --test-threads=1`（分批或单批串行）+ `cargo test --lib -- --test-threads=1`（`database.rs`/`pipeline.rs` 内嵌单测随改动面回归）。全绿即通过；失败按「闸门获取/登记持有/终结释放/放弃自愈」四段归因，行为偏离执行依据即停止。
- Stop when: 修复需要改动 CALL 臂 begin/commit/守卫武装生命周期结构、`database.rs` 闸门原语，或需要超出「参与闸门获取点 + 参与回收触发」的新机制点 → 阻塞回报 Plan（ISS58 处置口径「在 write_row 增加参与库写闸门机制点」范围内才可继续）；零预算确定性构造不可达（无法在不依赖时序的前提下观测互斥）→ 停止并报告最接近的可观测断言，不得虚构不可运行测试；`write_row` 附加分支外还需要其他产品代码修改点 → 返回 Plan。

**Invariants**

- 锁序「自身主库闸门 → 参与库闸门」全局单向，无反向获取点；不新增环检测机制（多附加文件交叉获取由预算兜底，proposal 缺口声明 6）。
- 释放面四族零新增机制；写闸门登记入口由两处（:1519-1520 主库、:1546-1548 参与库路由点）增至三处（+ write_row 参与点）——终结释放按各库自身注册表/自身 tx id 键释放，与登记点数量正交，覆盖性由 T13-a/T13-c 断言锁定。
- 同句柄可观察行为逐字节不变（主库写、显式事务、路由 DML、备份窗口、CLI 面）；附加库读路径不受闸门影响。
- 测试串行 `--test-threads=1`；零新增编译警告（002 基线口径，新告警即停）。
- ISS58 条目文件零触碰；`database.rs` 零改动预期（实施中发现必须改动即 Stop）。

**Acceptance**

- A19（R15/S24a/S24b → T13-a）：CALL 附加写入与显式事务路由参与库写入互斥两方向锁定——CALL 行中持参与库闸门（M2 路由写者零预算即时 `DatabaseLocked`，CALL 收口后重试成功，终值零丢失更新）；路由写者持闸门行中（CALL 零预算即时 `DatabaseLocked`，释放后完成）；两方向修复前 RED 实证在案（新测试 RED→GREEN）。
- A20（R15/S24c → T13-b）：CALL 行中放弃后同文件下一次 CALL 正常执行（自愈），放弃的行零落地；放弃自愈不依赖路由 DML/checkpoint/backup 等其他触发点经过。
- A21（R15/S24d/S24e → T13-c）：CALL 主库闸门纪律不变（显式事务持主库闸门时 CALL 零预算 `DatabaseLocked`）；组提交/组回滚释放 CALL 登记的参与闸门（CALL 收口后 M2 零预算首写成功）；F 读路径不受闸门影响；既有受影响批全绿零断言变化（含 `backup_test`——001 窗口面零回归）。
- 映射：R15→T13（A19–A21）；First Test 映射沿 change `tasks.md` RTM（R15 行 = `single_writer_guard_test::call_attached_write_excludes_routed_in_tx_writer`，名以 Act 实际落点为准）。

**Verification**

- 受影响回归集（Iteration 005 完成判据）：`cargo test --test single_writer_guard_test --test caller_operation_test --test caller_operation_tx_test --test group_tx_session_test --test backup_test -- --test-threads=1` + `cargo test --lib -- --test-threads=1`，分批串行、计数单步管道读取。
- 真实入口：并发互斥与自愈经 lib 公开入口（`execute_sql`/`execute_stage_routed`/`execute_stage_in_tx_routed`/`register_operation`——002 族同构）；CLI 无 CALL 执行面（注册表恒空，42883 先于执行）为结构性事实，互斥/自愈验收无 CLI 面——非裁剪，不可达面不虚构。
- 并发判定技术：零预算即时判定（`Database::open_with_lock_wait(..., Some(Duration::ZERO))`）+ handler 内 Notify 控点，全部断言确定性、无时序窗、无固定重复形态。
- 收尾验证分级沿 change Map（全量档在 Iteration 004，覆盖 005 改动面），本 Iteration 不预算全量。

**Gate 2 Readiness**

PASS——Step 5 审查 11 项逐项通过：无 TBD/TODO（修改点单值：write_row 附加分支；获取/登记/防重入/触发点形态全部写明；测试构造的 Notify 控点与零预算技术已给先例行号，handler 具体写法为非实质实现选择）；无需求裁剪（R15 按 ISS58 条目处置口径原文映射——「预算等待取得、登记持至事务终结、组路径释放遍历覆盖；路由语句写路径既有闸门行为不变」逐项落入 Required behavior/Preserve，RTM 无新增 Missing/Simplified；CLI 面不可达为结构性事实非裁剪）；tasks/design/Cycle 一致（D13 ↔ T13；005 条目 Verification boundary 与本 Cycle Verification 列一致；004 Depends 已含 005）；Current-State Evidence 全部来自当次代码读取与 grep 实测（HEAD=`eb88da2`：write_row 全路径无闸门、三获取点、四族释放点行号、CALL 两臂结构、回收触发点清单、测试族先例）；Task 含完整执行依据与三段 RED/GREEN 条件（T13-b 的两步 RED 次序已预声明）及停止条件；调用者/影响面/测试入口已定位（write_row 附加分支单点、CALL 两臂、roster/注册表释放链、two_db_fixture 同构基础）；无关范围零触碰（auto-commit 路由 DML 闸门面、ISS58 条目、database.rs 原语均排除且进入 Forbidden）；Iteration Map 覆盖全部任务且收尾分级明确（004 全量档，005 改动面入其覆盖）；新 Act 只读公共规则 + 本 Cycle 即可建立第一个先行测试（T13-a 方向 1 的夹具形态、断言序列、先例行号齐备）；非实质未知项仅 handler 控点写法与触发点微观放置，不会迫使 Act 决定接口或错误语义；验证直接观察目标行为——互斥/超时/自愈/释放全部经 lib 真实入口断言，无身份证明机制、判定层或自引用验证。goal 派发授权覆盖本 Gate 的用户批准检查点（Gate 2 对新 Cycle 放行），检查标准未降低。

**Persisted Evidence**

（省略——none：命令、实际结果、修改文件和符号写入 Act Response 即可，无需论证。并发用例均为可低成本重跑的单命令观察。）

**Risks and Notes**

- auto-commit 路由 DML 写附加目标不经目标库闸门（跨主句柄 lib 面可达）——本 Iteration 调查发现的同族第三面，**只报告不并入**（D13 边界、proposal Non-goals）：Plan Review/计划交付将其作为 Issue 候选报告，登记与处置归 recorder/用户；005 的互斥验收对「取闸门的路由写者」（显式事务参与路径）成立。
- 多附加文件交叉获取理论上可构造获取序环（两主句柄相反次序）——002 已接受边界（预算兜底 `DatabaseLocked`），005 不新增机制。
- T13-b 放弃构造依赖 task abort 于 handler 控点——future 在 await 点丢弃即触发守卫析构链（MS34 既有机制），夹具细节非实质，Act 可调整控点形态；若 abort 时机无法确定性落位于「行 1 已写、闸门已登记」之后，以 Notify 握手保证（测试侧等待行 1 落地信号后再 abort）。
- write_row 参与回收触发的微观放置（参与打开前/闸门获取前的具体行位）为非实质局部选择，放置要求见 Implementation Guidance。
- CALL 行中放弃在显式事务语境不适用（`arm_participants: false`，无语句放弃语义——显式事务泄漏持闸门至句柄离场 = 002 Risks 已接受退化边界，预算上限保护）；T13-b 仅锁 auto-commit CALL 形态。

## Act Response

- Status: reported

### 实际改动

**T13-a（ISS58 参与闸门）**：`src/pipeline.rs::OperationContext::write_row` 附加目标分支（`Arc::ptr_eq` else 臂）在 `open_or_reuse_participant` 之后、`arm_participant_guard` 之前新增闸门获取段——与 `execute_stage_in_tx_routed` 附加写目标点（:1546-1548）逐项同型：`if !db.tx_write_gate_held(participant_tx_id) { let guard = db.acquire_write_gate().await?; db.register_tx_write_gate(participant_tx_id, guard); }`——参与库自身闸门预算等待取得（超预算 `DatabaseLocked` 经 `?` 上抛，语句级失败不中止事务）、按参与事务 id 登记进参与库注册表、防重入命中即直进、持至事务终结（auto-commit CALL 持至 `commit_dispatch`/`rollback` 组释放；显式事务 CALL 键 = 会话事务派生的同一参与 id，与同事务路由语句互认无双取）。主库 `Arc::ptr_eq` 命中分支零改动。

**T13-b（放弃自愈触发点）**：同一附加分支最前（先于参与开启与闸门获取）新增 `db.reclaim_abandoned_implicit_transactions().await`，失败沿 DML 臂 :754 同构漏斗返回 `Reclaim failed: <err>`（sqlstate None）；CALL-only 路径由此获得参与库回收触发点，放弃残留（登记参与事务 + 注册表闸门 guard）经既有 F1 释放点随回收释放；空登记 drain 空即零成本直通，参与事务复用结构零改动。

**测试（`tests/single_writer_guard_test.rs`，412 行纯新增，既有用例零断言变化）**：`shared_target_fixture`（双主句柄 main1/main2 各自独立文件与主库闸门 + 共享附加 Arc，三库全部零预算；route 键 "o"）、`write_pair_handler`/`attached_rows`/`assert_database_locked` 辅助；新用例六：

1. `call_attached_write_excludes_routed_in_tx_writer`（A19 方向 1/S24a）——CALL（handler 写 o.u (1,10) 后 Notify 控点停留）行中 main2 显式事务路由写零预算即时 `DatabaseLocked`；放行收口提交后同事务重试成功；终值 (1,10)+(2,20) 零丢失更新。main2 侧即 :1546 参与闸门持有面在案复用；收口后重试成功即「CALL 登记闸门经终结路径释放」直接证明。
2. `routed_in_tx_writer_excludes_call_attached_write`（A19 方向 2/S24b）——main2 显式事务路由写先持参与闸门（语句返回、注册表持至终结），CALL `write_row` 零预算即时 `DatabaseLocked`；main2 提交释放后 CALL 重试完成，两写者落地。
3. `abandoned_call_participant_gate_self_heals_on_next_call`（A20/S24c）——CALL 行中放弃（行 1 落地 Notify 信号后 abort，await JoinHandle 保证守卫析构登记完成）→ 同文件重跑 CALL 成功（CALL-only 路径自愈，不经路由 DML/checkpoint/backup）；放弃行零落地（重跑同 id 经 PK 门成功 + 终值单行）；自愈后零预算路由首写即时成功（释放面完好）。
4. `call_respects_primary_gate_discipline_of_explicit_tx`（A21/S24e）——显式事务持主库闸门行中同句柄 auto-commit CALL 零预算 `DatabaseLocked`（002 叶纪律对 CALL 的延续，改动前后均 GREEN）。
5. `call_registered_gates_released_by_commit_and_rollback`（A21/S24e）——auto-commit CALL 提交后、显式事务 CALL + 回滚后，main2 零预算路由首写均成功（组释放覆盖 CALL 登记点）；终值锁定回滚 CALL 行不落地。
6. `attached_read_unaffected_while_participant_gate_held`（A21/S24d）——参与闸门持有期间附加库直读与路由读（`SELECT` 经 `execute_stage_routed`）均正常返回（改动前后均 GREEN）。

### 与计划的偏差（均非实质，无阻塞）

1. **T13-b 重跑 CALL 改用同写行为非挂起 handler**（注册名 `gate_write`，写同 id 同值行）：原测试复用放弃形态的挂起 handler，闸门落地后重跑的 write_row 成功、handler 进入 `pending()` 永不返回——首轮全目标运行挂起（临时 eprintln 插桩定位：卡点在 handler 控点非产品路径，插桩已全部还原）。Risks 3 预授权「夹具细节非实质，Act 可调整控点形态」；同文件、同行值、CALL-only 路径、同 id 经 PK 门证明零落地全部保持。顺带观察（闸门未落地的 TDD 第一步全目标运行）：T13-b 用例 RED 形状为 `Duplicate key`（放弃的未提交行残留于参与库、PK 门拒绝重跑）而非 Plan 预判「重跑前真通过」——回收触发点缺口在行面独立于闸门存在（与 Investigation Facts 6「F1 同形不自锁不可达」一致）；闸门落地后 RED 即呈声明形状（下条），两步 RED 次序照常执行。
2. **T13-b RED 实证形状**：`database is locked: write gate held by another writer: <other.db 路径>`（sqlstate None）——与 Task Definition 声明的零预算 `DatabaseLocked` 形状一致。
3. **握手控点用 `Notify`**（Task Development 点名技术）：oneshot 端点在 `Fn` handler 合同下不可克隆/移动，`Notify` permit 语义下先通知后等待同样确定——非实质实现选择。

### 自检发现（Gate 3）与遗留 Minor

- 无 Critical/Important。全量 diff 自查：`src/pipeline.rs` +22 行恰为附加分支两段（回收触发点 + 闸门获取），注释齐备；`tests/single_writer_guard_test.rs` +412 行纯新增（0 删改）；`database.rs` 零改动（Stop 条件未触发）；CALL 两臂生命周期结构零改动；ISS58 条目文件零触碰。
- 遗留 Minor（不处理，供 Review）：`tests/caller_operation_test.rs` 两条既有 unused import 警告（`Child`/`Write`）——本 Cycle 未触碰该文件，stash 基线比对确认零新增，属既有现场（Surgical Changes 不清理无关代码）。

### 验证命令与实际结果（全部 `--test-threads=1` 串行）

- **T13-a RED（先行测试，闸门落地前全目标运行）**：`cargo test --test single_writer_guard_test -- --test-threads=1` → 3 FAILED：方向 1 `M2 routed write must be excluded while CALL holds the participant gate: AffectedRows(1)`、方向 2 `CALL write_row must time out while M2 holds the participant gate: AffectedRows(1)`（互斥缺失实证）、T13-b `Duplicate key`（见偏差 1）；同轮 T13-c ①②③ 与既有 10 用例 GREEN。
- **T13-b RED（闸门落地后、触发点补齐前单跑）**：`cargo test --test single_writer_guard_test abandoned_call_participant_gate_self_heals -- --test-threads=1 --nocapture` → FAILED：`next CALL on the same file must self-heal without any other trigger point: Err(SqlError { message: "database is locked: write gate held by another writer: /tmp/.tmpFRNwpS/other.db", sqlstate: None })`。
- **GREEN 最终态**：`cargo test --test single_writer_guard_test -- --test-threads=1` → **13 passed / 0 failed**（新 6 用例 + 既有 7 用例；rustfmt 后复跑确认，2.70s）。
- **受影响回归批（Iteration 005 完成判据）**：`cargo test --test single_writer_guard_test --test caller_operation_test --test caller_operation_tx_test --test group_tx_session_test --test backup_test -- --test-threads=1` → **5 目标 44/0**（13 + 11 + 7 + 8 + 5；`backup_test` 5/0 = 001 备份窗口面零回归；既有用例零断言变化）。
- **lib**：`cargo test --lib -- --test-threads=1` → **566 passed / 0 failed / 1 ignored**（与 002/003 基线逐项一致）。
- **零新增警告（002 stash 基线口径）**：stash 基线与当前构建各取 `cargo test --test caller_operation_test --test backup_test --no-run` 的 `^warning` 行集合，`diff` 为空——仅既有的 caller_operation_test 两条 unused import 与 `/home/daivy/.cargo/config` 弃用提示（非本仓代码）。
- **rustfmt（--edition 2021 --check）**：`src/pipeline.rs` 全文件洁；`tests/single_writer_guard_test.rs` 11 处偏差全部落在本 Cycle 新增块（≥:553），一次应用后 check 清洁并复跑 13/13 复绿。

### Acceptance 对照

- **A19 ✓（R15/S24a/S24b → T13-a）**：互斥两方向锁定且修复前 RED 实证在案（受影响面 `AffectedRows(1)` 即成功落地）；CALL 行中 M2 零预算即时 `DatabaseLocked`、CALL 收口重试成功、终值两写者零丢失更新；路由写者持闸门行中 CALL 零预算 `DatabaseLocked`、释放后完成。
- **A20 ✓（R15/S24c → T13-b）**：CALL 行中放弃后同文件下一次 CALL 正常执行（自愈），放弃行零落地（同 id 经 PK 门 + 终值单行）；自愈用例全程无路由 DML/checkpoint/backup 触及参与库——不依赖其他触发点。
- **A21 ✓（R15/S24d/S24e → T13-c）**：CALL 主库闸门纪律不变（显式事务持主库闸门时 CALL 零预算 `DatabaseLocked`）；组提交/组回滚释放 CALL 登记的参与闸门（收口后零预算首写成功）；F 读路径不受闸门影响；既有受影响批 44/0 全绿零断言变化（含 `backup_test`——001 窗口面零回归）。

**Invariants 核对**：锁序「自身主库闸门 → 参与库闸门」全局单向（CALL 经语句叶已持主库闸门，diff 无反向获取点）；释放面四族零新增机制（写闸门登记入口 :1519-1520/:1546-1548 两处 + write_row 参与点 = 三处，终结释放按各库自身注册表/自身 tx id 键，覆盖性由方向 1/组释放两测锁定）；同句柄可观察行为逐字节不变（受影响批零回归 + diff 结构核对——附加分支外零触碰）；附加库读路径不受闸门影响（方向 6 断言 + `backup_test` 直读批绿）；测试全串行；零新增警告；`database.rs` 与 ISS58 条目零触碰。

### Experience Candidates

无——本 Cycle 未发现 change 范围外实质缺陷。design D13 已记录的 auto-commit 路由 DML 附加目标闸门旁路维持「报告不并入」边界（调度器已另行登记处置，不重复报告）。

## Plan Review

- Review Result: accepted

**Findings**

独立检查（非 Act 自检代替）：完整阅读 `306c70f` 全 diff（3 文件 +486：`src/pipeline.rs` +22、`tests/single_writer_guard_test.rs` +412 纯新增、Cycle 文件 +52），逐项核对 Act Response 声明与代码一致。偏差分类区分阻塞与非阻塞如下。

1. **产品改动正确性核对 ✓（无偏差）**：①闸门获取段（`pipeline.rs:2947-2949`）与 `:1546-1548` 模板逐项同型——预算来源 = 参与库自身 `lock_wait_budget`（`acquire_write_gate`，database.rs:1820）、登记键 = 参与事务 id 进参与库注册表（`register_tx_write_gate` :1849，`or_insert` 幂等）、`tx_write_gate_held`（:1842）防重入、持至注册表终结；主库 `Arc::ptr_eq` 命中分支零改动。②参与库回收纪律（T13-b，`:2929-2937`）镜像 DML 臂 `:754` 漏斗（`Reclaim failed:` 文案 + sqlstate None 同构），次序 reclaim（:2929）→ `open_or_reuse_participant`（:2941）→ 闸门获取（:2947）→ `arm_participant_guard`（:2951）——回收先于参与开启与闸门获取成立；空登记直通经 `reclaim_abandoned_implicit_transactions` 的 drain 空即返（database.rs:1221-1224）成立。③`database.rs` 与 CALL 两臂生命周期结构零改动（diff 只含 3 文件，Stop 条件未触发）。

2. **释放面闭合核对 ✓（无新泄漏面）**：四族对新登记点全到达——①组提交 `commit_dispatch`（database.rs:1137）与②组回滚 `rollback`（:1381）经 `take_in_tx_participants(main_tx_id)` → `release_tx_write_guards_for`（:1873）按参与者自身库/自身 tx id 释放；write_row 的 `open_or_reuse_participant` 在闸门获取前已把参与事务登记进主库 roster（键 = `self.main_tx_id` = CALL 臂 begin 的 tx id），CALL 臂 `database.commit(tx)`/`database.rollback(tx)` 恰按同键取出——T13-c ②（`call_registered_gates_released_by_commit_and_rollback`）以零预算首写直接断言。③放弃回收：`arm_participant_guard` 武装的 `implicit_tx_guard` 析构登记参与库放弃集 → `reclaim_implicit_tx`（:1244）的 F1 释放点（:1260 `release_tx_write_gate`）随回收释放残闸；005 新触发点（:2929）使 CALL-only 重复路径可达 F1——T13-b 断言自愈不经其他触发点。关键无窗口核验：`register_tx_write_gate`（:2949）与 `arm_participant_guard`（:2951）之间无 await 点，同一 poll 段内完成——future 丢弃只可能发生在 `acquire_write_gate` await 中（无闸门可残）或两行之后（闸门 + 记账守卫双登记、可自愈），不存在「有闸无登记」不可自愈态。④注册表随实例析构（结构性）。显式事务泄漏持闸门至句柄离场 = 002 Risks 已接受退化边界（预算上限保护），本 Cycle 未变化。

3. **T13-b 第一步 RED 形状偏差（`Duplicate key` 非 Plan 预判「重跑前真通过」）→ 分类：Plan 错误，非阻塞**。Plan 的 Implementation Guidance 预判「无闸门时 CALL 放弃不留残闸、重跑前真通过」，与 Investigation Facts 6 自相矛盾——事实 6 已载明回收触发点缺口独立于闸门存在：无触发点时放弃的参与事务保持活跃、未提交行残留，重跑同 id 被 PK 门拒绝（`Duplicate key`）。Act 按事实链正确定性（偏差 1 末段「回收触发点缺口在行面独立于闸门存在」），两步 RED 次序照常执行，第二步呈声明的 `database is locked` 形状。被测缺陷本体（触发点缺失）定位正确，Acceptance 未受影响；记为 Plan 内部预判失准，不构成返工条件。

4. **重跑 CALL 改用同写行为非挂起 handler（`gate_write`）→ 分类：Act 偏离，预授权内非实质**。Risks 3 明示「夹具细节非实质，Act 可调整控点形态」；同文件、同行值、CALL-only 路径、同 id 经 PK 门证明零落地全部保持；挂起根因（重跑 write_row 成功后原挂起 handler 进入 `pending()` 永不返回）经临时插桩定位为测试自身缺陷、非产品死锁——定位手段合规（调试性插桩非验证判定层），插桩还原无痕经本 Review 独立核实（全 diff grep `eprintln!/dbg!/println!` 唯一命中为 Act Response 偏差 1 的叙述文本，代码零残留）。

5. **握手控点 Notify 替代 oneshot → 分类：Act 偏离，非实质实现选择**（`Fn` handler 合同下 oneshot 端点不可克隆/移动；`Notify` permit 语义先通知后等待同样确定）——Task Development 点名技术的等价落点，不影响确定性论证（全部断言无 sleep/时序窗，六用例核对属实）。

6. **测试质量核对 ✓**：6 新用例 + `shared_target_fixture`（双主句柄独立主库闸门 + 共享附加 Arc 零预算）确定性构造成立；终值断言无放水（方向 1 终值 `(1,10)+(2,20)` 零丢失更新、自愈用例终值单行、组释放用例锁定回滚 CALL 行不落地）；改前 7 用例 → 改后 13（+6 纯新增，0 删改，git 计数核实）；002 交付面的交互断言在案（方向 1/2 的 M2 侧即 `:1546` 持有面复用，收口后零预算重试成功即终结释放直接证明）。

7. **验证结论沿用声明**：HEAD = `306c70f`、工作区洁净、其后零提交零改动（本 Review 只读 git 核实）——act 报告的全部验证结论（T13-a 双向 RED 实证 `AffectedRows(1)` → GREEN、T13-b 两步 RED → GREEN、T13-c 改动前后 GREEN、受影响批 5 目标 44/0、lib 566/0/1 与 002/003 基线一致、零新增警告（stash 基线 diff 为空）、rustfmt 洁净）覆盖未变化，按公共规则 › 验证 沿用，不重跑。

8. **Minor（不阻塞，记录在案）**：Act Response T13-a RED 行「同轮 T13-c ①②③ 与既有 10 用例 GREEN」与最终态「新 6 用例 + 既有 7 用例」表述存在张力——按 13 总数核算仅在「10 = T13-c ①②③（3）+ 既有（7）」读法下自洽，属措辞歧义、数字不矛盾。既有 `caller_operation_test` 两条 unused import 警告为既有现场，Act 依 Surgical Changes 不清理，维持。

**Evidence**

- `git show 306c70f` 全 diff 独立阅读（本 Review 当次执行）；`src/pipeline.rs:2925-2955`（回收触发点 + 闸门获取段现位置）、`:1546-1549`（002 模板）、`:745-775`（DML 臂回收漏斗）、`src/database.rs:1137/1216-1224/1244/1260/1381/1820-1875`（commit_dispatch、reclaim 漏斗、F1、rollback、闸门原语）当次读取核对。
- 验证结论来源：Iteration 005 Act Response 验证段（`306c70f` 提交内）；沿用依据 = 上述第 7 条只读 git 核实。

**Follow-up Decision**

A19、A20、A21 全部成立（Act Response Acceptance 对照与 diff、代码、沿用结论逐项一致，本 Review 独立核对）；偏差 3/4/5 全部非实质且不阻塞既有 Acceptance；无 Acceptance Gaps。`accepted`——Iteration 005 完成；ISS58 修复交付，条目关闭归 experience-recorder（用户指令）。

**Next Cycle**

None

**Next Iteration**

`iterations/006-iss59-autocommit-routed-dml-target-gate/000-initial.md`（ISS59 增补轮，2026-11-30 goal 续派并入，按 tasks.md Map 展开于 004 收尾轮之前）
