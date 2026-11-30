# Iteration 004 / Cycle 003: rework——写闸门持有类别精化（D15）与组取消 unwind 释放补全 + 全量回归重跑（T12-R4/R5）

## Plan Context

- Status: ready
- Cycle Type: rework

**Cycle Scope**

- Change tasks: T12
- Acceptance gaps: 父 Cycle（002-rework）A25 判据①（B04/B07/B14 三批共 4 处确定性失败——守卫语句级互斥 × master 既有进程内协议冲突，各三轮同签名）+ 判据②③的通过态收口。判据④⑤⑥在父 Cycle 当轮已成立，但本 Cycle 修复触及 `src/`，其当轮性随之重验（场景表全部转当轮、S22 沿用依据失效转人工执行、登记与自检重核）。
- Repair items: T12-R4（写闸门持有类别精化：`write_gate` 原语 `tokio::sync::Mutex<()>` → `tokio::sync::RwLock<()>`，独占/共享双类分派 + 受影响获取点调整——design D15 前半）；T12-R5（组取消 unwind 释放补全：`abort_member` 释放登记闸门——design D15 后半）。来源 = 父 Cycle Act Response 阻塞交接四流 + 父 Cycle Plan Review 逐流机制核验 + design D15 裁定（goal 全局最优条款授权，两侧判据论证在案：守卫危害合同与既有协议合同两侧可兼得，非用户级分叉）。
- Inherited scope: R13 全部与 design D11（收尾验证分级 = 全量档，两级预算情形论证在档仍成立，本 Cycle 沿用——闸门属并发与生命周期原语，恰为全量档预算情形之一）；A25 验收边界不变（零扩大零收窄）；T12-R1/R2/R3 已落地适配（`checkpoint_skip_test` 携锚修复、`cli_test.rs` 两行）零回退；父 Cycle 台账 B「经核不需适配」零触碰清单全部延续；SNAPSHOT 交接登记清单（条目三项：ISS44 翻转 closed / ISS58 关闭 / ISS59 关闭；事实面四项：v2 文件族配对身份与打开拒绝面、`rtsql backup` 入口与自带验证、单写者守卫合同、附加库写闸门两形态）与结构自检四项材料框架沿用父 Cycle 登记；批次配方、失败处理纪律、对账口径、场景表分工、flaky 政策全部内联于本文件（见 Verification），Act 无需回读父 Cycle。
- Excluded scope: `tests/` 零修改（裁定结论：四个协议测试与守卫危害面用例**文本零改动**——机制更新全部在 `src/` 侧，见 Objective 与「受影响合同测试预期台账」）；协议合同语义变更（触及任何测试断言意图即 Stop）；MS40/MS60/MS33 合同本体改写；闸门原语之外的生命周期结构（coordinator/PreparePhaseGuard 编排、`abort_by_id` 语义、事务 begin/commit/abort 生命周期——Stop 条件）；行级锁接线（I103）；ISS 条目翻转/关闭与 SNAPSHOT 正文刷新（experience-recorder / docs-maintainer 职责）；benches、交叉构建、macOS（Map Non-goals）。

**Objective**

T12-R4/R5 落地（`src/database.rs`、`src/pipeline.rs`、`src/transaction/group.rs` 三文件，`tests/` 零修改）→ ①四个协议测试按现状文本单目标 GREEN（flow1/2/4 归 R4，flow3 归 R5）；②守卫危害面回归 GREEN 零改动（`single_writer_guard_test` 全目标 18 用例、`backup_test` 全目标、lib 闸门单测）；③全量 17 批重跑 0 failed + 覆盖对账（missing 0 / extra 0 / duplicate 0）+ 总数对账 + 差额归因齐全；④收尾场景表全部当轮映射（S22 转当轮人工两态探针）→ A25 全部判据满足 → 本 Cycle Act Response 覆盖为完整当前状态后改 `reported`。

**Background**

需求来源：R13 收尾轮（MS62 收尾全量回归与状态交接，Consumes I101）。父 Cycle：`002-rework.md`（Act Response `Status: blocked`，Gate 4 BLOCK 于 B04/B07/B14；Plan Review `rework-required`，偏差分类 = Plan 遗漏）。历史问题链：000 轮演进面两轮阻塞（checkpoint_skip 哨兵、cli_test 两陈旧断言）由 T12-R1/R2/R3 收口后，第三轮暴露的是 002 落地的写闸门与 master 既有进程内协议的冲突（4 处，各三轮同签名，涉及文件均为 master 既有且本分支零触碰）。本 Cycle 原因：goal 派发授权下 Plan 完成守卫语义重裁定（design D15 落档）——修复属闸门机制面，两侧判据可同时满足，`tests/` 零修改。三次失败核对与反思义务：A25 判据①三轮 Cycle 的失败集合为「4 用例（000 演进面）」→「2 用例（000 演进面）」→「4 用例（协议冲突面）」——第三轮失败面性质变化，但按公共规则 › 三次失败 的反思义务已履行：本 Cycle 的执行依据即设计层重裁定产物（D15），非第四次同类盲试；若本 Cycle 再出现同类协议冲突新失败，不得创建第四次同类 Cycle，停止返回设计/需求阶段。

**Investigation Facts**

- Starting point: 分支 HEAD = `cb77b58`（父 Cycle 阻塞交接提交；工作区洁净当次复核；`src/` 相对基点 `fd6bb7b` 的在案改动不变）。**批级 GREEN 结论全部失效、无沿用**：T12-R2/R3 联合 GREEN、B00–B03、B05/B06/B08–B13/B15/B16 的结论运行于 `cb77b58` 工作区，本 Cycle 修复触及 `src/database.rs` / `src/pipeline.rs` / `src/transaction/group.rs`（并发与生命周期原语、全模块共享语句路径）——公共规则 › 验证 › 异常定向审计第 2 条（被覆盖的代码在结论产生后发生变化）成立，全部 17 批当轮重跑（保守裁定依据见 Verification 4）。RED 沿用：4 处协议失败三轮同签名在父 Cycle Act Response 在案，`cb77b58` 后代码零变化、工作区洁净 → 变更前合法观察，无需重跑 RED。

- Current-State Evidence（HEAD=`cb77b58` 当次只读实测）：

  1. **闸门原语与获取点全集（六处）**：
     - 原语：`src/database.rs:355` `write_gate: Arc<tokio::sync::Mutex<()>>`（字段）；:1820-1838 `acquire_write_gate`（预算等待返回 `OwnedMutexGuard`；超预算 `StorageError::DatabaseLocked("write gate held by another writer: <path>")`，sqlstate None 经既有语句错误漏斗；`lock_wait_budget` 打开时存入，`None` → 5000ms、`Some(0)` 即时判定）；:1842-1866 持有注册表三原语（`tx_write_gate_held` / `register_tx_write_gate`〔幂等 or_insert〕/ `release_tx_write_gate`〔remove 即释放〕；`in_tx_write_guards: Mutex<HashMap<u64, OwnedMutexGuard>>`）；:1873-1878 `release_tx_write_guards_for`（主库 + roster 全员，先于提交等待执行保持锁序）。
     - 获取点：`src/pipeline.rs:504-505`（auto-commit 叶——`execute_stage_routed_gated`，写形状谓词 `write_plan_kind` :931-966 共 15 变体 Insert/Upsert/InsertSelect/Update/Delete/CreateTable/CreateTableAsSelect/CreateIndex/AlterTable/DropIndex/Truncate/CreateView/DropView/Call/DropTable，语句级持至语句结束；InsertSelect 归一递归经 `WriteGatePolicy::Held` :636 跳过重取）；`:780`（auto-commit 路由 DML 目标库闸门——D14，DML 臂局部绑定持至本语句事务终结，`Arc::ptr_eq` 主库目标回落分支不取）；`:1539-1544`（in-tx 叶主库——`execute_stage_in_tx_routed_gated`，`policy == Acquire && write_plan_kind().is_some() && !tx_write_gate_held(tx_id)` → 获取 + `register_tx_write_gate` 登记持至终结）；`:1570-1572`（in-tx 参与库——同防重入纪律登记）；`:2971-2973`（`OperationContext::write_row` 参与库——D13，同型登记）；`src/database.rs:1666`（`backup_to` 全程持锁——停写窗口起点，锁序 write_gate → session_gate）。
     - 释放点全集：`commit_dispatch` :1138-1139（组提交 roster 遍历）；`Database::rollback` :1385-1388（组回滚——先 `release_tx_write_guards_for` 后参与者 `abort_member`）；`reclaim_implicit_tx` :1260（释放先于 `abort_by_id`，仅消费隐式登记簿）；注册表随实例析构。
     - **缺失点（T12-R5 目标）**：组取消 unwind——`src/transaction/group.rs:93-128` `PreparePhaseGuard::drop` spawn `unwind_members`（:168-173）→ `abort_member`（:145-165，`pub(crate)`，`Database::rollback` 组分流亦复用）→ `transaction_manager.abort_by_id` 直连，无任何 release 调用。rollback 组分流路径已先释放（:1388）→ 在 `abort_member` 内补释放对两路径幂等无害（HashMap remove 不存在键为 no-op）。
  2. **四流机制（父 Cycle Plan Review 与本调查双确认）**：
     - flow1 `tests/ddl_layout_publication_test.rs::add_column_waits_out_inflight_narrowing_and_reopen_matches`（:751，失败 panic :687 经夹具 `park_until_add_column_narrowing_wait`）：语句类别 = 两条 auto-commit DDL（`ALTER TABLE t DROP COLUMN v` 停锚 + `ALTER TABLE t ADD COLUMN m INT`）。先发 DROP 停于提交窗口（语句级闸门滞留）→ 后发 ADD COLUMN 叶 :504 预算超时 `DatabaseLocked` → 语句以 Err 结束，MS40 窄化等待锚不可达。预期语义：ADD COLUMN 到达窄化等待锚（MS40 窄化等待协议是 DDL 面协调机制）。当前批况 B04 9/2。
     - flow2 `tests/ddl_layout_publication_test.rs::concurrent_same_table_ddl_is_refused`（:509，失败 :522）：同类编排；ISS29 在途令牌拒绝面在 ALTER 执行路径深处、晚于闸门获取点 → 守卫签名先行。预期语义：同表第二条 DDL 得 ISS29 点名拒绝（含 `'t'` + `refused`/`in-flight`）；拒绝不清在途读拒绝（:537）；跨表 DDL 不受限（:559）；首条放行后窄化生效。同上 B04 9/2。
     - flow3 `tests/group_commit_protocol_test.rs::s5_cancel_before_decision_rolls_back_and_session_usable`（:540，失败 :568 unwrap）：语句类别 = 成员显式事务（`open_member` :46-55：`begin()` + `execute_in_tx` INSERT → :1543-1544 登记）+ 取消后参与者 auto-commit INSERT（叶 :504）。prepare 窗口停锚 → `handle.abort()` → `PreparePhaseGuard` spawn unwind → `abort_by_id`（闸门泄漏）→ `wait_active_empty` 通过（出活跃集）→ 参与者 INSERT 叶预算超时。预期语义：决议前取消全员回滚 + 会话继续可用（MS60 S5 态一合同）。当前批况 B07 9/1。
     - flow4 `tests/statement_cancellation_test.rs::concurrent_statement_does_not_abort_other_statement_tx`（:283，失败 :320）：语句类别 = 两条 auto-commit DML 同句柄并发（A = `INSERT INTO t2 SELECT id FROM t` 2000 行克隆句柄 spawn；B = `INSERT INTO t3 VALUES (1)` 主线程——「多连接共享一个 `Arc<Database>`」服务器同形）。A 持语句级闸门执行中（锚点 = 活跃集出现 + 版本数 ≥2，观察非暂停）→ B 叶 :504 排队 → A 提交释放 → B 完成 → :320 断言 `active.contains(a_tx)` 失败（A 已出活跃集）。`ImplicitTxGuard` 仅放弃时登记（drop-armed，`src/database.rs:405-413`）→ B 的回收不触及执行中 A——失败纯由串行化改变交错。预期语义：并发语句互不阻塞、A 全量提交、B 的回收不误伤（MS33/34 T01 并发回归合同）。当前批况 B14 8/1。
  3. **守卫危害合同面（必须保持的 GREEN 零改动清单）**：T8 观测 `concurrent_begin_write_observation`（single_writer_guard_test :82）+ A12 三测试 `second_write_tx_times_out_to_database_locked`（:161）/`second_write_tx_queues_until_first_commits`（:202，固定 20 轮）/`auto_commit_write_times_out_while_tx_holds_gate`（:261）；组/单释放面 `group_commit_releases_participant_gates`（:350）/`group_rollback_releases_participant_gates`（:382）/`rollback_releases_write_gate_for_next_writer`（:415）；CALL 族 S24（A19–A21）：`call_attached_write_excludes_routed_in_tx_writer`（:529）/`routed_in_tx_writer_excludes_call_attached_write`（:602）/`abandoned_call_participant_gate_self_heals_on_next_call`（:654）/`call_respects_primary_gate_discipline_of_explicit_tx`（:724）/`call_registered_gates_released_by_commit_and_rollback`（:767）/`attached_read_unaffected_while_participant_gate_held`（:817）；S25 族（A22–A24）：`auto_commit_routed_dml_excluded_while_participant_gate_held`（:856）/`auto_commit_routed_dml_excluded_while_call_participant_gate_held`（:900）/`auto_commit_routed_dml_release_leaves_no_residual_gate`（:966）/`attached_reads_unaffected_while_call_holds_gate`（:1020）；备份窗口 `backup_test::backup_to_produces_complete_copy_under_concurrent_write`（S5，:72，固定 20 轮）/`backup_yields_to_inflight_autocommit_dml_without_deadlock`（S6，:292，固定 20 轮）；lib 闸门单测（`src/database.rs` 箱内 :2424-2583 一带：`multi_file_implicit_tx_guard_registers_on_drop_and_reclaims`、`reclaim_releases_write_gate_of_abandoned_in_tx_leaf_tx` 等）。
  4. **依赖可用性**：`tokio::sync::RwLock` 与现用 `tokio::sync::Mutex` 同属 tokio "sync" feature（现依赖在位，`Cargo.toml` 零改动）；tokio `RwLock` 写优先公平性（待决 write 阻塞新 read）为 S5/S6 排他与排序语义的依赖，由两测试固定 20 轮循环即时 policing——语义不符即失败暴露，按失败处理纪律停止。

- Code and Critical Path: R4 修改面 = `src/database.rs`（`write_gate` 字段类型、`acquire_write_gate` 原语族双类化、注册表 guard 类型、`backup_to` :1666 持有点、相关注释）+ `src/pipeline.rs`（叶 :504-505 共享类、DML 臂 :780 共享类；:1539-1544/:1570-1572 独占类不变）；R5 修改面 = `src/transaction/group.rs::abort_member` 单点补 release 调用。消费链：写形状语句 → 叶获取（共享/独占按类别）→ 执行 → 终结（语句作用域 drop 或注册表释放）→ 备份窗口独占互斥全部写者。测试零改动；锁序「叶主库 → 臂目标库」「write_gate → session_gate」双向不变；只读路径（SELECT/`prepare_cursor_plan`）零闸门不变（S21）。

**Implementation Guidance**

- **类别分派规则（实质，逐点单值）**：`backup_to` 持有 = 独占；一切登记持有（:1543/:1571/:2972）= 独占；一切语句级持有（:505/:780）= 共享。共享类语义 = 语句之间不互斥、对独占持有与备份窗口按既有预算通道排队/超时（`DatabaseLocked` 族文案与漏斗面逐字节不变）；独占类语义 = 与一切其他持有互斥（与现行 Mutex 行为一致）。
- API 形态非实质：双方法（如 `acquire_write_gate` 独占 + `acquire_write_gate_shared`）或类别参数，由 act 择一实施并在 Act Response 记录；注册表 guard 类型随原语迁移（`OwnedRwLockWriteGuard`），`tx_write_gate_held`/`register_tx_write_gate`/`release_tx_write_gate` 对外语义（防重入、幂等登记、remove 即释放）不变。
- 零改动清单：InsertSelect `WriteGatePolicy::Held` 递归策略；DML 臂 `Arc::ptr_eq` 主库目标回落分支（S25e 契约——主库闸门已由叶持有，无条件获取自锁）；`tx_write_gate_held` 防重入判定点；释放点三处（commit_dispatch/rollback/reclaim）与 `release_tx_write_guards_for` 结构；`Some(0)` 即时判定语义（timeout(0) 包裹两类同等成立——无竞争首次 poll 即就绪、有竞争即 Elapsed）。
- R5 实施纪律（镜像 `database.rs:1255-1260` reclaim 注释先例）：释放先于 `abort_by_id`、幂等、不阻塞不取锁；`abort_member` 内单点补齐，不触碰 unwind 编排。
- 父 Cycle 台账 B（「经核不需适配」清单）零触碰纪律延续：执行中出现疑似失败先对照本文件预期台账判类，再按失败处理纪律处置。

**Task Definitions**

### T12-R4: 闸门持有类别精化（D15 前半）——共享类恢复语句并发与 DDL 协议可达性，独占类保持危害互斥

- Requirement/Scenario: R13（A25 判据①修复项；目标面 = B04 ddl_layout_publication_test flow1/flow2 + B14 statement_cancellation_test flow4）；守卫危害保持面 = A12/A19–A24/S5/S6（见预期台账）。
- Depends on: None
- Targets: `src/database.rs::write_gate` 字段（:355）与 acquire 原语族（:1820-1878）；`src/database.rs::backup_to` 持有点（:1666）；`src/pipeline.rs` 叶获取点（:504-505）与 DML 臂目标获取点（:780）。
- Current behavior: 语句级持有与登记持有同为互斥（Mutex）——并发 auto-commit 语句串行化（flow4 :320 失败）；停锚 DDL 令后发 DDL 预算超时（flow1 :687 / flow2 :522 失败）。
- Required behavior: 独占/共享双类——备份窗口与登记持有独占（互斥语义不变），语句级持有共享（语句间不互斥、对独占持有与备份窗口排队/超时）。flow1/flow2/flow4 按现状文本 GREEN（ddl_layout_publication_test 11/0、statement_cancellation_test 9/0——计数以实际输出为准）；A12/S5/S6/A19–A24 行为逐点不变（预期台账全 GREEN）。
- Preserve: T8 全部断言与 A12 三测试排队/点名语义；A19–A24 全部；S5/S6 排他与排序（含 20 轮固定重复判定形态）；锁序双向不变；只读路径零闸门；`DatabaseLocked` 文案与语句错误漏斗面；`Some(0)` 即时判定；InsertSelect Held 递归与 ptr_eq 回落分支零改动。
- Forbidden: 不改 `tests/` 任何文件；不改 :1539-1544/:1570-1572/:2971-2973 登记持有的类别（独占）与终结释放纪律（R5 仅补 unwind 一点）；不改 `abort_by_id`/begin/commit/abort 生命周期语义；不新增环检测、身份机制或判定层；不把锁原语之外的并发结构纳入修改面。
- First test: Bug 分支——RED 沿用（父 Cycle Act Response 三轮同签名，`cb77b58` 现场在案，覆盖未变化依据 = 其后代码零变化、工作区洁净），无需重跑；修复落地后 GREEN = `cargo test --test ddl_layout_publication_test -- --test-threads=1` 与 `cargo test --test statement_cancellation_test -- --test-threads=1` → 各自退出码 0、摘要行 failed 0。
- GREEN condition: 上述两命令退出码 0 且 failed 0。
- Verification: 先单目标 GREEN（flow1/2 + flow4），随后与 T12-R5 联合进入 Cycle 级危害面回归与全量续跑（本文件 Verification）。失败含义：共享类未恢复协议可达、或危害面出现回归 → 对照预期台账判类后按停止条件处置。
- Stop when: 共享类引入新失败面（含 RwLock 公平性不符致 S5/S6 失败）；GREEN 需以触碰 `tests/` 断言为代价；需修改锁原语之外的生命周期结构；实际 diff 超出 Targets → 停止返回 Plan。

### T12-R5: 组取消 unwind 释放补全（D15 后半）——终结释放纪律覆盖漏列终结路径

- Requirement/Scenario: R13（A25 判据①修复项；目标面 = B07 group_commit_protocol_test flow3）；A21 组释放面一致性（`group_commit_releases_participant_gates` / `group_rollback_releases_participant_gates` 期望不变）。
- Depends on: None（与 T12-R4 同 Cycle 互不重叠：R5 在 `group.rs`，R4 在 `database.rs`/`pipeline.rs`；联合验证在两 item 落地后执行）
- Targets: `src/transaction/group.rs::abort_member`（:145-165，单点补 release 调用）。
- Current behavior: unwind（`PreparePhaseGuard::drop` 或成员准备失败）经 `abort_by_id` 中止成员时，经 in-tx 叶登记的闸门 guard 无释放点——参与库写闸门滞锁至实例析构，后续语句预算超时（flow3 :568 失败）。
- Required behavior: `abort_member` 在 `abort_by_id` 前调 `member.db.release_tx_write_gate(member.tx_id)`（镜像 reclaim 纪律 `database.rs:1255-1260`：释放先于中止、幂等、不阻塞不取锁）；flow3 按现状文本 GREEN（group_commit_protocol_test 10/0——计数以实际输出为准）；`Database::rollback` 组分流路径行为不变（已先释放，幂等无害）；unwind 编排（spawn/时序/`unregister_pending_group` 清册）零改动。
- Preserve: coordinator 与 `PreparePhaseGuard` 结构零改动；`abort_by_id` 语义零改动；commit_dispatch/rollback/reclaim 三处既有释放面零改动；roster 语义零改动。
- Forbidden: 不改 `tests/` 任何文件；不新增释放机制（仅补既有原语调用）；不扩散到 unwind 编排或组协议其他环节。
- First test: Bug 分支——RED 沿用（同 T12-R4 依据）：`cargo test --test group_commit_protocol_test -- --test-threads=1` 当前失败在案（9/1）；修复落地后 GREEN → 退出码 0、failed 0。
- GREEN condition: 上述命令退出码 0 且 failed 0。
- Verification: 单目标 GREEN；随后与 T12-R4 联合进入 Cycle 级危害面回归（组释放两用例在 `single_writer_guard_test` 全目标中覆盖）与全量续跑。失败含义：release 补齐后 flow3 仍失败（意味着泄漏点不止 `abort_member`）→ 停止返回 Plan。
- Stop when: 单点 release 不足以 GREEN；需改动 unwind 编排/coordinator/组协议其他环节；实际 diff 超出 Targets → 停止返回 Plan。

**受影响合同测试预期台账（机制形态更新清单 = 空；本台账为「零改动预期」逐项编号，文本即合同，任何为转绿而触碰断言的尝试即越界 Stop）**

| # | 文件:用例 | 类别关系（改前 → 改后） | 预期（文本零改动转绿/保持） | 保留意图 |
|---|---|---|---|---|
| E1 | ddl_layout_publication_test::add_column_waits_out_inflight_narrowing_and_reopen_matches（flow1） | auto-DDL × 停锚 auto-DDL：互斥 → 共享 | GREEN（T12-R4 后 11/0） | MS40 窄化等待协议可达、目录发布与重开一致 |
| E2 | ddl_layout_publication_test::concurrent_same_table_ddl_is_refused（flow2） | 同上 | GREEN（T12-R4 后） | ISS29 同表拒绝点名、在途读拒绝、跨表不受限 |
| E3 | group_commit_protocol_test::s5_cancel_before_decision_rolls_back_and_session_usable（flow3） | 登记持有泄漏 → 第四终结路径释放 | GREEN（T12-R5 后 10/0） | 决议前取消全员回滚 + 会话可用（MS60） |
| E4 | statement_cancellation_test::concurrent_statement_does_not_abort_other_statement_tx（flow4） | auto-DML × auto-DML：串行 → 共享 | GREEN（T12-R4 后 9/0） | 并发语句互不阻塞、A 全量提交、回收不误伤（MS33/34） |
| E5 | single_writer_guard_test::concurrent_begin_write_observation | 显式 × 显式：独占 → 独占（不变） | 保持 GREEN | T8 观测合同（S19 正面、串行等价终值） |
| E6 | single_writer_guard_test::second_write_tx_times_out_to_database_locked | 同上 | 保持 GREEN | A12 超时臂（Some(0) 即时 DatabaseLocked + 语句级失败不中止事务 + 重试） |
| E7 | single_writer_guard_test::second_write_tx_queues_until_first_commits（固定 20 轮） | 同上 | 保持 GREEN | A12 排队臂（终结前写语句不返回 + 按序全量落地） |
| E8 | single_writer_guard_test::auto_commit_write_times_out_while_tx_holds_gate | auto × 登记独占：互斥 → 共享×独占（等待关系不变） | 保持 GREEN | A12 auto-commit 同型臂（排队/点名/rollback 释放） |
| E9 | single_writer_guard_test::group_commit_releases_participant_gates / ::group_rollback_releases_participant_gates / ::rollback_releases_write_gate_for_next_writer | 登记独占释放面（不变） | 保持 GREEN | 组/单终结释放全员面 |
| E10 | single_writer_guard_test CALL 族六用例（:529/:602/:654/:724/:767/:817） | 参与登记独占（不变） | 保持 GREEN | A19–A21（互斥两向、放弃自愈、主库纪律、组释放、读不受阻） |
| E11 | single_writer_guard_test S25 族四用例（:856/:900/:966/:1020） | 语句共享 × 登记独占（等待关系不变） | 保持 GREEN | A22–A24（互斥两向、释放零残留、读不受阻、ptr_eq 契约） |
| E12 | backup_test::backup_to_produces_complete_copy_under_concurrent_write（S5，固定 20 轮）/::backup_yields_to_inflight_autocommit_dml_without_deadlock（S6，固定 20 轮） | 备份独占 × 语句（不变；公平性依赖被 20 轮 policing） | 保持 GREEN | R5 备份窗口排他与在途排序、副本完整性 |
| E13 | src/database.rs 箱内闸门单测（lib 批） | 原语类型迁移、对外语义不变 | 保持 GREEN | 防重入、幂等登记、回收释放、放弃自愈登记面 |
| E14 | caller_operation_test / caller_operation_tx_test / group_tx_session_test（B02/B07 既有面） | CALL/组路径登记独占（不变） | 保持 GREEN | CALL 生命周期与组会话既有合同零回归 |

**Invariants**

- 修改面 = `src/database.rs` + `src/pipeline.rs` + `src/transaction/group.rs` 三文件；`tests/` 零修改；父 Cycle 台账 B、ISS 条目、SNAPSHOT 正文零触碰；T12-R1/R2/R3 已落地适配零回退。
- 全量结论唯一形态：每一批各自退出码 0 且摘要行 failed 0；缺一批不得声明全量通过；批次表（批号、目标列表、退出码、passed/failed/ignored）完整保留在 Act Response——本 Cycle **无批级沿用**（全部 17 批当轮重跑，依据见 Verification 4）。
- 串行不放宽：批内 `--test-threads=1`、批间顺序、不并发启动多批。
- 判定只用 cargo 原生退出码与输出 + 单步计数管道 `2>&1 | grep -E "^test result: "`（退出码取管道首段 `PIPESTATUS[0]`）；不新增脚本、封装命令、专用参数或判定层。
- 不创建 Evidence 目录（批次表与计数写入 Act Response 即可，全部验证可低成本重跑）。
- 四协议测试与守卫族测试断言零改动（预期台账 E1–E14 文本即合同）。

**Acceptance**

- A25（R13 → T12，含 repair items T12-R4/T12-R5；验收边界与父 Cycle 一致，不扩大不收窄）：①全量分批回归 0 failed——B00–B16 共 17 批全部当轮重跑 GREEN，批次表 + 覆盖对账 missing 0 / extra 0 / duplicate 0 + 总数双口径（目标数、`test result:` 摘要行数）+ 差额逐文件归因齐全；②收尾场景表逐项当轮映射（「场景 → 目标 → 批次号」；S22 转当轮人工两态探针执行，R8 README 沿用核查保留）；③SNAPSHOT 刷新交接登记在案（沿用父 Cycle 清单，经 D15 核对事实面表述仍准确）；④change 结构自检四项逐项通过。
- 映射：R13→T12（T12-R4/T12-R5 → A25 判据①前置）；First Test 映射沿 change `tasks.md` RTM（R13 行 = M19 批次表 + 对账，以本 rework Cycle 的 Act Response 承载）。

**Verification**

1. T12-R4 先行 GREEN：`cargo test --test ddl_layout_publication_test -- --test-threads=1` 与 `cargo test --test statement_cancellation_test -- --test-threads=1` → 各 exit 0、failed 0（RED 沿用父 Cycle 三轮记录，不重跑）。
2. T12-R5 先行 GREEN：`cargo test --test group_commit_protocol_test -- --test-threads=1` → exit 0、failed 0（RED 沿用同上）。
3. 守卫危害面回归（R4/R5 联合，E5–E14）：`cargo test --test single_writer_guard_test -- --test-threads=1`（18 用例全 GREEN）+ `cargo test --test backup_test -- --test-threads=1`（S5/S6 固定 20 轮在位）+ `cargo test --lib -- --test-threads=1`（lib 闸门单测）→ 各 exit 0、failed 0。
4. **全量重跑（无沿用，保守裁定）**：B00–B16 共 17 批依序当轮执行。裁定依据（公共规则 › 验证）：本 Cycle 修复触及并发与生命周期原语（`database.rs` 闸门原语 + `pipeline.rs` 全部写语句共享叶路径 + `group.rs` 组协议）——①属全量档预算情形「改动触及跨模块公共面」；②Iteration 004 收尾分级本就是全量档（design D11 在案）；③父 Cycle 全部批级 GREEN 结论的被覆盖代码在本 Cycle 产生后变化（异常定向审计第 2 条）→ 沿用前提失效，父 Cycle 的「已 GREEN 面沿用」不再适用于任何批；不确定即重跑（批耗时父 Cycle 在案，预算已立）。配方（父 Cycle 配方内联）：`cargo test --lib --bins -- --test-threads=1`（B00，2 条摘要行）→ `ls tests/*.rs | sort` 行序等分：B01 行 1–11、B02 行 12–22、B03 行 23–33（各 11）、B04 行 34–44、B05 行 45–55、B06 行 56–66（各 11）、B07–B16 行 67–186 按连续 12 个等分（N 或行序变化时按等分规则重新切分并对账体现）；每批 `cargo test --test <f1> ... --test <fk> -- --test-threads=1 2>&1 | grep -E "^test result: "`，逐批记录退出码与 passed/failed/ignored；批间严格串行。执行时复核文件数（预期 186——`tests/` 零修改）。
5. 三项对账：①覆盖对账——执行时实际文件集合 vs 批次表逐项比对，missing 0 / extra 0 / duplicate 0；②总数对账——目标数口径（186 文件目标 + 2 内部目标）与 `test result:` 摘要行口径（17 批中 B00 产 2 行、余 16 批各 1 行 = 18 行）写明；③差额归因——相对父 Cycle（`cb77b58`）基线：`src/` 三文件机制改动（闸门持有类别精化 + unwind 释放补全）、测试用例数零变化（`tests/` 零 diff）逐文件归因；基线数字只作参考，判据只有每批 0 failed。
6. 失败处理纪律（父 Cycle 配方内联，规则不变）：任一批 failed → 先单独复核该用例 → 再一次整批复核（通过按通过处理并注明首跑失败）；复核后仍 failed → 对照预期台账 E1–E14 判类：属 E1–E14 内未转绿 → 对应 Stop when 停止交 Plan；台账外新失败 → 失败归因不明时只对疑点定向审计、不重复整轮全量，无关失败不迁就、不改其他模块，写 Act Response（失败测试名 + 首跑/复核计数）停止交 Plan。cargo 在首个失败目标后中止该批——复核必须重跑整批。
7. 收尾场景表全部当轮映射（Act Response 按「场景 → 目标 → 批次号」列出；分工沿用父 Cycle）：S1/S2/S3/S7/S8/S10/S12 → `backup_cli_test`（B01 行 7）+ `encryption_test`（B06）；S5/S6/S9 → `backup_test`（B01 行 8）；S13–S16 → `wal_pair_integrity_test`（B16）；S17 → `legacy_compat_test`（B09）；S18–S21 → `single_writer_guard_test` 002 族（B13 行 147）+ `explicit_tx_test`（B06）+ `concurrent_test`（B03）；S22 → `cli_main_profiling_test`（B03）+ `diagnostics_statement_test`（B05）+ **当轮人工两态探针**（依据：闸门改动进入通用语句路径——叶获取点，父 Cycle「005/006 改动不进入探针执行路径」的沿用依据失效；执行 = 构建 `rtsql` → `RTSQL_PROFILING=1` 与未设置两态跑主命令组与 import → stdout/stderr/退出码逐字节一致，结果一句话记入验证记录）；S23 → `system_table_test`（B14）+ `explain_test`（B06）；S24a–e → `single_writer_guard_test` 005 族（B13）；S25a–e → `single_writer_guard_test` 006 族（B13）。R8 README 沿用核查保留：Act 以一次只读 `git diff 1967454..HEAD -- README.md README.zh-CN.md` 复核为空（README 不在本 Cycle 修改面）；不为空则转当轮人工执行（构建 + 跑 README 样例命令 + 所见与文案一致一句话）。
8. SNAPSHOT 刷新交接登记保留完整（父 Cycle 清单：条目三项 + 事实面四项；经 D15 核对——事实面「单写者守卫合同」表述「同句柄并发写事务排队互斥」在类别语义下仍准确，无需更新；若 Act 实施中发现表述偏差如实更新登记）。
9. change 结构自检四项逐项核对写结论：tasks 状态与实际完成一致（T12 于本 Cycle 完成后如实登记）；design 与已实现行为一致（design D15 与落地行为逐点对照）；Iteration 与 Cycle 文件齐全（七 Iteration 目录 + 004 目录四个 Cycle 文件）；`Review Result` 与流程状态一致。
10. 全部通过后，本 Cycle Act Response 覆盖为包含 T12-R4/R5 落地 + 四流 GREEN + 危害面回归 + 全量 17 批 + 三项对账 + 场景表映射（含 S22 探针）+ 登记与自检的完整当前状态，`Status: reported`。

- **flaky 判定方式（计划声明的不稳定验证形态，公共规则 › 验证；父 Cycle 政策延续）**：`key_set_status_remove`（`tests/cli_test.rs:4296`）为既有秒边界时序用例——任一批内失败时，单用例 `cargo test --test cli_test key_set_status_remove -- --test-threads=1` 重复执行，固定次数上限 = 总执行 3 次（含批内首跑），任一次通过即按通过处理并注明首跑失败与执行次数；三次均失败按确定性失败进入本节 6 纪律。不修改该用例。S5/S6/E7 的固定 20 轮为计划声明的时序类判定方式（通过条件内声明），非本条范畴。

**Gate 2 Readiness**

PASS——Step 5 审查 11 项逐项通过：无 TBD/TODO（类别分派逐点单值：备份独占/登记独占/语句共享；API 形态明示非实质由 act 记录；R5 单点读法唯一；续跑配方、对账口径、场景映射、S22 转当轮依据、flaky 政策、失败处理全部单值写明）；无需求裁剪（A25 边界与父 Cycle 一致，零扩大零收窄）；tasks/design/Cycle 一致（Iteration 004 Map 条目与收尾分级不变——rework 不修改 Map；design D15 已落档、D8/D13/D14 修订注记在案、proposal 注记在案，三产物与本 Cycle 一致）；Current-State Evidence 全部来自 HEAD=`cb77b58` 当次只读实测（六获取点与释放点全集、四流逐流机制、预期台账 E1–E14、RwLock 可用性与公平性 policing 面均在案）；repair item 含完整执行依据与 GREEN/停止条件（R4/R5 Targets、Preserve、Forbidden、First test RED 沿用依据、Stop when 单值）；影响面与执行入口已定位（三 src 文件 + 六获取点点位清单 + 单目标命令）；无关范围零触碰（`tests/` 全部、台账 B、ISS、SNAPSHOT 进入 Preserve/Forbidden）；Map 覆盖不变且收尾分级明确（全量档，17 批无沿用的保守裁定依据在案）；新 Act 只读公共规则 + 本 Cycle 即可从 T12-R4 开始（类别规则、API 非实质声明、RED 沿用依据、预期台账、续跑配方、flaky 政策、失败纪律、登记与自检材料全部内联，无需回读父 Cycle）；非实质未知项仅 API 形态选择与计数以实际输出为准（均已声明记录方式）；验证直接证明目标行为（单目标 GREEN + 危害面回归 + 每批退出码与 failed 计数即判定），无身份证明机制、判定层或自引用验证。goal 派发授权覆盖本 Gate 的用户批准检查点（goal 注入授权声明：后继 Cycle 的 Gate 2 放行视为已获批准），检查标准未降低。

**Persisted Evidence**

（省略——none：批次表、三项计数、对账与归因写入 Act Response 即可；全部验证可由批次命令低成本重跑，无不可复现结构。）

**Risks and Notes**

- 全量 17 批重跑串行耗时长（父 Cycle 同配方耗时在案）；批间可分次执行（每批独立调用），已跑批次结论在代码未变时沿用，恢复执行时重新检查最近边界并核对工作区未变化（`git status` 洁净 + diff 仅三 src 文件 Targets）。
- RwLock 公平性（写优先）是 S5/S6 排他排序的依赖——两测试固定 20 轮即时 policing，语义不符即失败，按失败处理纪律停止（不修测试迁就）。
- 共享类语句并发写共享缓冲池/WAL 为 master 既已支持的进程内形状（MS33/34 前提在案），非新并发面；若全量中出现该形状的新失败，按失败处理纪律判类后停止交 Plan，不就地扩面。
- **Stop 条件汇总（dispatch 授权边界）**：①裁定实施中发现守卫危害防护与既有协议合同两侧不可兼得；②需要改动 `database.rs` 闸门原语之外的生命周期结构（coordinator/unwind 编排、`abort_by_id`、事务生命周期）；③协议合同更新超出机制形态（任何 `tests/` 断言改动意图）——三者任一出现即阻塞回报调度器呈报用户，不得就地取舍。
- RED 即适配条款不设立：本 Cycle 修复面是 `src/` 机制（计划内），`tests/` 零改动是验收的一部分——任何「以测试适配替代机制修复」的尝试即越界停止。
- flow3 机制精化修正了父 Cycle 阻塞交接的根因归类（终结释放缺失，而非「同句柄并发非显式语句无豁免」）——Act 以本文件 Investigation Facts 2 为准，不回读父 Cycle 归纳。
- `cli_test.rs` 两个长期 `#[ignore]` 校准/诊断用例为已知基线形态，ignored 非 failed；批内计数以当次实际输出为准。

## Act Response

- Status: reported

**实际改动（T12-R4 + T12-R5，已完成；`tests/` 零改动）**

- `src/database.rs`（T12-R4）：①`write_gate` 字段 `Arc<tokio::sync::Mutex<()>>` → `Arc<tokio::sync::RwLock<()>>`（:362 一带），构造点同步（:980 一带），字段文档补 D15 双类语义（独占 = 备份窗口 + 一切登记持有；共享 = 语句级持有；写优先公平支撑 S5/S6 排序）；②`acquire_write_gate` 原语改独占类（`write_owned()`，返回 `OwnedRwLockWriteGuard<()>`），超预算 `DatabaseLocked` 文案与漏斗面逐字节不变；新增 `acquire_write_gate_shared` 共享类原语（`read_owned()`，返回 `OwnedRwLockReadGuard<()>`），同预算通道、同文案、`Some(0)` 即时判定两类同等成立；③持有注册表 `in_tx_write_guards` 值类型随迁移（`OwnedRwLockWriteGuard<()>`），`tx_write_gate_held` 防重入 / `register_tx_write_gate` 幂等登记 / `release_tx_write_gate` remove 即释放的对外语义零改动（注释内 stale 原语名同步）；④`backup_to` 停写窗口 `.lock().await` → `.write().await`（独占类，:1672 一带）。
- `src/pipeline.rs`（T12-R4）：①叶获取点 :509-513 改调 `acquire_write_gate_shared`（语句级 = 共享类）；②DML 臂目标获取点 :795-799 改调 `acquire_write_gate_shared`（语句级 = 共享类）；`Arc::ptr_eq` 主库回落分支结构零改动（注释同步：共享类下无条件再取仍自锁——写优先 RwLock 下待决写者卡死后续读者、写者等本语句读持有）；③登记三获取点 :1548-1553 / :1579-1583 / :2980-2984 代码零改动（类别 = 独占经原语字面成立）；InsertSelect `WriteGatePolicy::Held` 递归策略零改动。
- `src/transaction/group.rs`（T12-R5）：`abort_member` 在 `abort_by_id` 前单点补 `member.db.release_tx_write_gate(member.tx_id)`（镜像 `Database::reclaim_implicit_tx` 纪律：释放先于中止、幂等、不阻塞不取锁）；unwind 编排（`PreparePhaseGuard` drop / spawn / `unregister_pending_group` 清册）、coordinator、`abort_by_id` 语义零改动。
- `git diff --stat` 核实：恰三 src 文件（database.rs +69 行档、pipeline.rs +23 行档、group.rs +7 行档，合计 74 insertions / 25 deletions），`tests/`、`Cargo.toml` 零 diff。

**与计划的偏差**

- 无实质偏差。执行依据声明的一处非实质选择如实记录：API 形态取**双方法**（`acquire_write_gate` 独占 + `acquire_write_gate_shared` 共享）而非类别参数——独占名沿用既有调用面（登记三点零改动），共享名显式表义；D15 已声明该选择由 act 择一记录。另两处目标点内注释同步（`tx_write_gate_held`「tokio Mutex 非重入」→「闸门写持有非重入」、DML 臂回落分支自锁机理按 RwLock 语义精确化），属「相关注释」修改面。RED 沿用依据当次复核成立：`git diff cb77b58..51181f3 -- src/ tests/` 为空（仅 change 文档四文件），父 Cycle 三轮同签名失败现场未变化。

**自检（Gate 3，T12-R4/R5）**

- diff 严格限于三文件 Targets；预期台账 E1–E14 对应测试文本零改动（`git diff cb77b58 --stat -- tests/` = 0 文件）；登记三点、三处终结释放点、`release_tx_write_guards_for`、`abort_by_id`、事务 begin/commit/abort 生命周期零触碰；零新增依赖（tokio "sync" feature 既有）；零新增警告（各批运行输出无 warning）；无身份证明机制、判定层或新增封装命令（判定只用 cargo 原生退出码 + `grep -E "^test result: "` 单步管道）。无 Critical/Important；无遗留 Minor。

**验证命令与实际结果（全部当轮真实运行）**

1. T12-R4 单目标 GREEN（RED 沿用，未重跑）：`cargo test --test ddl_layout_publication_test -- --test-threads=1` → exit 0，`11 passed; 0 failed`（flow1/flow2 转绿，计数与 First test 预期一致）；`cargo test --test statement_cancellation_test -- --test-threads=1` → exit 0，`9 passed; 0 failed`（flow4 转绿）。
2. T12-R5 单目标 GREEN（RED 沿用，未重跑）：`cargo test --test group_commit_protocol_test -- --test-threads=1` → exit 0，`10 passed; 0 failed`（flow3 转绿）。
3. 守卫危害面回归（步骤 3，E5–E14）：`cargo test --test single_writer_guard_test -- --test-threads=1` → exit 0，18 passed / 0 failed（T8 + A12 三测试 + 组/单释放面 + CALL 族 + S25 族全 GREEN）；`cargo test --test backup_test -- --test-threads=1` → exit 0，5 passed / 0 failed（S5/S6 固定 20 轮在位）；`cargo test --lib -- --test-threads=1` → exit 0，566 passed / 0 failed / 1 ignored（箱内闸门单测 GREEN）。
4. 全量 17 批重跑（步骤 4，无沿用，全部当轮首跑）：执行时 `ls tests/*.rs | sort | wc -l` = 186 与计划一致，切分 B01–B06 行 1–66 各 11、B07–B16 行 67–186 各 12、B00 = lib+bins；批内 `--test-threads=1`、批间严格串行：

   | 批 | 目标数 | exit | passed | failed | ignored | 备注 |
   |---|---|---|---|---|---|---|
   | B00 | 2 | 0 | 566 | 0 | 1 | lib 566/0/1；bins 0/0/0 |
   | B01 | 11 | 0 | 141 | 0 | 0 | backup_cli_test 6/0（行 7）、backup_test 5/0（行 8） |
   | B02 | 11 | 0 | 91 | 0 | 0 | caller_operation_test 11/0、caller_operation_tx_test 7/0 |
   | B03 | 11 | 0 | 297 | 0 | 2 | cli_main_profiling_test 10/0（行 25）、concurrent_test 10/0（行 30）、cli_test 162/0/2（既有 ignore 基线） |
   | B04 | 11 | 0 | 123 | 0 | 0 | ddl_layout_publication_test 11/0（行 44，父 Cycle 阻塞批转 GREEN） |
   | B05 | 11 | 0 | 109 | 0 | 0 | diagnostics_statement_test 在批（行 51） |
   | B06 | 11 | 0 | 183 | 0 | 0 | encryption_test（行 59）、explain_test（行 61）、explicit_tx_test（行 62）在批 |
   | B07 | 12 | 0 | 92 | 0 | 0 | group_commit_protocol_test 10/0（行 70，父 Cycle 阻塞批转 GREEN）、group_tx_session_test 8/0（行 72） |
   | B08 | 12 | 0 | 108 | 0 | 0 | |
   | B09 | 12 | 0 | 79 | 0 | 0 | legacy_compat_test 16/0 在批 |
   | B10 | 12 | 0 | 151 | 0 | 0 | network_server_test 0/0/0（行 103，cfg 门控零用例基线） |
   | B11 | 12 | 0 | 235 | 0 | 0 | |
   | B12 | 12 | 0 | 102 | 0 | 0 | |
   | B13 | 12 | 0 | 152 | 0 | 0 | single_writer_guard_test 18/0（行 147） |
   | B14 | 12 | 0 | 166 | 0 | 0 | statement_cancellation_test 9/0（行 151，父 Cycle 阻塞批转 GREEN）、system_table_test（行 161） |
   | B15 | 12 | 0 | 163 | 0 | 0 | |
   | B16 | 12 | 0 | 86 | 0 | 0 | wal_pair_integrity_test 在批（行 180） |

   全部 17 批 exit 0、摘要行 failed 0；无一批触发失败处理纪律，`key_set_status_remove` flaky 政策未启用（批内首跑即过）。合计：B01–B16 = 2278 passed / 0 failed / 2 ignored；加 B00 = 2844 passed / 0 failed / 3 ignored。

5. 三项对账（步骤 5）：①覆盖对账——批次表文件集合（66 + 120 = 186 行）对执行时 `ls tests/*.rs | sort` 实际集合逐项比对：missing 0 / extra 0 / duplicate 0（`comm` 双向 + `uniq -d` 单步管道判定）；②总数对账——目标数口径 186 文件目标 + 2 内部目标（lib、bins）= 188；摘要行口径 B00 产 2 行 + B01–B06 各 11 行（66）+ B07–B16 各 12 行（120）= 188 行，双口径一致；③差额归因——相对父 Cycle（`cb77b58`）基线：`src/` 恰三文件机制改动（R4 原语双类化 + R5 unwind 释放补全）、`tests/` 零 diff → 测试用例数零变化，基线数字只作参考、判据为每批 0 failed（已满足）。
6. 场景表当轮映射（步骤 7，全部当轮 GREEN 佐证）：S1/S2/S3/S7/S8/S10/S12 → backup_cli_test（B01 行 7，6/0）+ encryption_test（B06）；S5/S6/S9 → backup_test（B01 行 8，5/0）；S13–S16 → wal_pair_integrity_test（B16）；S17 → legacy_compat_test（B09）；S18–S21 → single_writer_guard_test 002 族（B13，18/0）+ explicit_tx_test（B06）+ concurrent_test（B03，10/0）；S22 → cli_main_profiling_test（B03，10/0）+ diagnostics_statement_test（B05）+ **当轮人工两态探针**（见 7）；S23 → system_table_test（B14）+ explain_test（B06）；S24a–e → single_writer_guard_test 005 族（B13）；S25a–e → single_writer_guard_test 006 族（B13）。
7. S22 当轮人工两态探针（当轮执行，一句话记录）：构建 `target/debug/rtsql`（dev profile，17.61s Finished）后，独立 TempDir 工作目录 + `RTSQL_HOME`、清 `RTSQL_KEY`/`RTSQL_BUSY_TIMEOUT`，`RTSQL_PROFILING=1` 与未设置两态各跑主命令组 8 条（new / CREATE TABLE / INSERT / import stdin CSV / `--format json` SELECT / missing-table 错误面 / BEGIN-SELECT-COMMIT / parse 错误面）→ 8 命令 × 2 态的 stdout、stderr、退出码 `diff -r` 逐字节一致（探针 PASS；首次调用因输出目录未建未产生任何观察，建目录后首跑即过）。
8. R8 README 沿用核查保留成立：`git diff 1967454..HEAD -- README.md README.zh-CN.md` 为空 → 沿用核查有效，不转当轮人工执行。

**Repair item 状态（本地登记，不新增全局 task）**

- T12-R4：完成（单目标 GREEN + 危害面 E5–E14 保持 + 全量 B04/B14 转绿零回归）。
- T12-R5：完成（flow3 GREEN + `group_commit_releases_participant_gates` / `group_rollback_releases_participant_gates` 保持 GREEN + `Database::rollback` 组分流幂等无害经 B07 全批 GREEN 佐证）。

**SNAPSHOT 刷新交接登记（沿用父 Cycle 清单，经 D15 核对）**

- 条目三项：ISS44 翻转 closed / ISS58 关闭 / ISS59 关闭。
- 事实面四项：v2 文件族配对身份与打开拒绝面、`rtsql backup` 入口与自带验证、单写者守卫合同、附加库写闸门两形态。
- D15 核对结论：事实面「单写者守卫合同」表述「同句柄并发写事务排队互斥」在类别语义下仍准确（写事务 = 登记持有 = 独占类，排队互斥不变；共享类仅作用于 auto-commit 语句对，登记表述未覆盖该面）——实施中未发现表述偏差，登记零更新。

**change 结构自检四项（步骤 9）**

1. tasks 状态与实际完成一致：T12 属 Iteration 004，Map 条目不变（rework 不修改 Map）；T12-R4/R5 repair item 完成状态如上本地登记；R13 验收映射由本 Response 批次表 + 对账承载——一致。
2. design 与已实现行为一致：design D15「决定」逐点对照落地（原语类型、独占/共享分派清单含 :505/:780/:1543/:1571/:2972/backup 六点、R5 释放点、公平性依赖、`Some(0)` 两类同等、零改动清单全保留）；API 形态（双方法）为 D15 预留非实质选择，已记录——一致。
3. Iteration 与 Cycle 文件齐全：`iterations/` 七目录（000/001/002/003/004/005/006）+ 004 目录四 Cycle 文件（000-initial、001-rework、002-rework、003-rework）——齐全。
4. `Review Result` 与流程状态一致：本 Cycle 无 Plan Review 段（Review pending）+ Plan Context `ready` + Act Response `reported` + 无后继 Cycle——一致（最终结论待 Plan Review 写入）。

**Persisted Evidence**

（none——批次表、对账与探针结果已完整写入本 Response，全部验证可由批次命令低成本重跑；未创建 Evidence 目录。）

**Experience Candidates**

None（本 Cycle 无 change 范围外实质缺陷发现；Issue 候选无）。

**未解决问题**

None（A25 判据①②③④全部满足：判据①四流按现状文本 GREEN；②危害面回归 GREEN 零改动；③全量 17 批 0 failed + 三项对账齐全；④场景表全部当轮映射含 S22 探针 PASS、R8 沿用成立、登记在案、结构自检四项通过）。

## Plan Review

- Review Result: accepted

**Findings**

独立检查（不以 Act 自检代替；本节证据全部为 HEAD=`b87e137` 当次只读实测或对该提交 diff 的核对；工作区洁净复核成立）：

1. **diff 逐行核对一致**：`b87e137` 恰 4 文件（database.rs +69/pipeline.rs +23/group.rs +7 + 本 Cycle 文件），与 Act Response 逐行吻合；`git diff cb77b58 --stat -- tests/` 输出为空（零文件）——预期台账 E1–E14「文本零改动」独立确认；`tests/`、`Cargo.toml` 零 diff。
2. **RwLock 精化语义逐点核对（读现行代码）**：
   - 独占类：`backup_to` :1675 `.write()`；登记三点 `pipeline.rs` :1548/:1576/:2977 均经 `acquire_write_gate`（`write_owned`）——与 D15 类别分派六点清单逐点一致；独占/共享两原语（:1831-1855 vs :1857-1880）的 `DatabaseLocked` 文案、`sqlstate: None`、`Some(0)` timeout 通道逐字节一致（当场对照）。`write_gate` 字段全仓恰好三处触点（write/write_owned/read_owned），无 Mutex 时代残留调用面（`OwnedMutexGuard`/`lock_owned` 零命中；其余 Mutex 属 row_lock/WAL 门/索引等无关结构）。
   - 共享类：叶 :509 与 DML 臂 :785 均经 `acquire_write_gate_shared`（`read_owned`）；`ptr_eq` 主库回落分支结构零改动，注释精确化（写优先 RwLock 下无条件再取读将自锁——待决写者卡死后续读者、写者等本语句读持有）与 D14 契约一致；InsertSelect `WriteGatePolicy::Held` 递归零改动（pipeline.rs diff 仅 :501-513/:768-785 两块）。
   - 危害防护论证闭合：T8 显式事务对 = 登记独占 × 登记独占（写写互斥保留）；A12 auto-commit × 登记独占 = 共享×独占，等待/点名/rollback 释放关系不变（`auto_commit_write_times_out_while_tx_holds_gate` 测试体抽验 + GREEN）；A19–A24/S25 参与登记独占 vs 语句共享的互斥两向、放弃自愈、零残留、读不受阻与改前逐点等价；S5/S6 备份窗口独占与排序由写优先公平支撑、固定 20 轮即时 policing。注册表迁移（`OwnedRwLockWriteGuard`）后 `tx_write_gate_held`（防重入判定）/`register_tx_write_gate`（`or_insert` 幂等）/`release_tx_write_gate`（remove 即释放）对外语义零变化（:1888-1901 当场核对）。
3. **T12-R5 幂等与编排零改动**：`abort_member` 内 `member.db.release_tx_write_gate(member.tx_id)` 位于 `abort_by_id` 之前（group.rs :162 一带），注册表 remove 不存在键为 no-op；`Database::rollback` 组分流 :1395 先行 `release_tx_write_guards_for` → 双释放幂等无害（reclaim_implicit_tx :1266 既有第三终结路径不受影响）。`git diff cb77b58..HEAD -- src/` 中 commit_dispatch/rollback/reclaim/`PreparePhaseGuard`/`unwind_members`/`unregister_pending_group`/`abort_by_id` 全部零命中——unwind 编排零改动独立确认，spawn/时序/清册未触碰。
4. **四流转绿机制链核验（测试体抽验 + 代码双证）**：flow1/2 = 停锚 DDL 语句级共享持有 × 后发 DDL 共享获取 = 读读并发，MS40 窄化等待锚与 ISS29 拒绝面可达；flow3 = 登记独占泄漏 → `abort_member` 释放 → 参与者后续语句共享叶即时获取（`s5_cancel_before_decision` :540-575 抽验吻合）；flow4 = 共享×共享不串行 → B 完成时 A 仍活跃（`concurrent_statement_does_not_abort_other_statement_tx` :283-325 抽验吻合）。共享类恢复进程内既有多写者形状（MS33/34 前提），非新并发面。
5. **全量重跑合规与对账质量**：修复触及并发与生命周期原语（database.rs 闸门原语 + pipeline.rs 全部写语句共享叶路径 + group.rs 组协议）→ 父 Cycle 全部批级 GREEN 的被覆盖代码在其后变化（公共规则 › 验证 异常定向审计第 2 条）→ 17 批无沿用重跑合规；D11 全量档预算在案（两级情形论证延续）。批次算术复核：B01–B16 passed 合计 2278、+B00 566 = 2844，ignored 3 = lib 1（基线）+ cli_test 2（既有 ignore 校准/诊断基线），归因在案；覆盖对账 186 = 66（B01–B06 各 11）+ 120（B07–B16 各 12）文件行，missing/extra/duplicate 0；总数双口径 188 目标 = 188 摘要行一致。
6. **受影响前序裁定落档核对**：design D8/D13/D14 修订注记在案（2026-11-30，D15 裁定——登记独占/语句共享归属、释放面四族扩五族、A22/A23 面保持）；proposal R9 注记与场景缺口声明第 3 条形态改判记录在案（授权依据 = 原条「复现结果可推翻」）；D15 判据两侧论证与五备选方案否决理由完整。SNAPSHOT 交接登记经 D15 核对表述仍准确（写事务 = 登记独占，排队互斥表述不变）——核对成立。

**偏差分类**：无新增实质偏差。Plan 错误一处（**Minor，不阻塞**）：Plan Context Verification 5 括注「`test result:` 摘要行口径（17 批中 B00 产 2 行、余 16 批各 1 行 = 18 行）」算式有误——cargo 每测试二进制各产 1 行摘要，正确口径 = B00 2 行 + 66 + 120 = 188 行；Act Response 实际对账按正确口径执行且与目标数口径一致（188 = 188），验收要求「两个口径都写明」已满足。Plan Context 不可改写，本条记录勘误，不影响任何结论。Act 无偏离：diff 严格限于 Targets（API 双方法 = D15 预声明非实质选择，两处注释同步位于「相关注释」声明面且内容为 stale 原语名与自锁机理精确化）；RED 沿用依据当次复核成立（`cb77b58..51181f3` src/tests 为空）；Forbidden 零触碰。

**Acceptance Gaps**

无——A25 四判据当轮全部满足并经独立核对：①17 批 0 failed + 批次表 + 覆盖对账 0/0/0 + 总数双口径 + 差额归因（Act Response 验证 4/5，算术复核成立）；②收尾场景表全部当轮映射 + S22 当轮人工两态探针 PASS（一句话记录在案）+ R8 README 沿用核查成立（`git diff 1967454..HEAD -- README.md README.zh-CN.md` 当次复测为空）；③SNAPSHOT 刷新交接登记在案且经 D15 核对准确；④change 结构自检四项通过（与本次全仓 grep 核对一致：六实施轮 accepted + 004 链四 Cycle 文件齐全、状态一致）。父 Cycle 已核可内容（000/001/002-rework 的 T12-R1/R2/R3、演进面适配、判类）按前序 accepted 链不重复展开。

**Evidence**

- 沿用（来源 = 本 Cycle Act Response `Status: reported`，覆盖未失效——HEAD 即其工作现场且工作区洁净）：单目标 GREEN（ddl 11/0、cancel 9/0、group 10/0，RED 沿用依据成立）；危害面回归（guard 18/0、backup 5/0、lib 566/0/1）；全量 17 批 2844/0/3（188 目标对账一致）；S22 两态探针 PASS；R8 沿用核查。
- 本 Review 当次独立实测（只读）：`b87e137` 完整 diff（4 文件）；`git diff cb77b58 --stat -- tests/`（空）；`git diff cb77b58..HEAD -- src/` 释放/编排结构零命中清单；src/database.rs :1675/:1831-1880/:1888-1901/:1255-1270/:1389-1395 与全仓 `write_gate.`/`OwnedMutexGuard` 触点清单；src/pipeline.rs :509/:785/:1548/:1576/:2977；src/transaction/group.rs :145-173；tests/statement_cancellation_test.rs :283-325、tests/group_commit_protocol_test.rs :540-575、tests/single_writer_guard_test.rs :255-300；design D8/D13/D14/D15 及注记、proposal R9 与场景缺口注记、tasks.md 任务表/Iteration Map/RTM、十 Cycle 文件 Review Result/Status 全量 grep；`git diff 1967454..HEAD -- README*` 为空。

**Follow-up Decision**

无遗留修复——A25 闭合，D15 两侧判据（守卫危害防护合同 + 既有协议合同）经代码级核对与当轮 GREEN 双重成立，不需要当前 Cycle 修复，不需要 rework/replan Cycle。三次失败核对：A25 判据①三轮失败面性质各异（演进面 4 用例 → 演进面 2 用例 → 协议冲突 4 处），反思义务已由 002-rework 阻塞裁定的设计层重裁定（D15）履行；本 Cycle 修复转绿，不触发第四次同类 Cycle，亦无终止情形。Minor finding（Plan Context 摘要行算式勘误）不阻塞、无需修复动作。无 change 范围外实质缺陷——Issue 候选 None。

**Iteration Plan Update**

无——Iteration Map（七 Iteration）与 A25 验收边界自始不变；rework 链只完成既有 Acceptance。

**Next Cycle**

None。

**Next Iteration**

None——Iteration 004 于本 Review `accepted` 后完成。change 全部 Iteration 完成：000-wal-pair-integrity / 001-quiesced-backup / 002-single-writer-guard / 003-legacy-closure / 004-final-regression（含 000-initial、001-rework、002-rework、003-rework 链）/ 005-iss58-call-participant-write-gate / 006-iss59-autocommit-routed-dml-target-gate。全部任务 T1–T14 完成（R13 收尾验证与交接由本 Cycle Act Response 批次表与三项对账承载，RTM 全行有 task 或注记映射，无 Missing）。满足 docs-maintainer 收尾条件：最终 Review Result = accepted + SNAPSHOT 刷新交接登记清单完整在案（条目三项：ISS44 翻转 closed / ISS58 关闭 / ISS59 关闭；事实面四项：v2 文件族配对身份与打开拒绝面、`rtsql backup` 入口与自带验证、单写者守卫合同、附加库写闸门两形态）。

**未确认问题和用户需决定的内容**

None——收尾（SNAPSHOT 刷新、ISS 条目翻转、change 目录归档 merge）由 docs-maintainer 按职责执行。
