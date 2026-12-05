# Iteration 005 / Cycle 002: rework——update.rs 键位 NULL exact 臂补齐第五 PK 调用点切换（T14-R3，承载 Cycle 001 Review 报告的 Issue 候选 4）

## Plan Context

- Status: ready
- Cycle Type: rework

**Cycle Scope**

- Change tasks: T14（A-T14 收口伞下的修复延续，与 T14-R1 同型）；T15 交付面的 D12 机制补齐
- Acceptance gaps: 无未关闭的既有验收缺口——父 Cycle 001 Review（`8896286`）已裁定候选 4 为「非阻塞的实质性残留，不构成 Acceptance gap」（A-R1/A-R2/A-R3 全部满足，`accepted`）。本 Cycle 不是为关闭既有 Acceptance 而返工，而是按用户 goal 指令把该轮执行中发现的实质缺陷并入当前 change 承载（proposal 裁定来源 2026-12-05 条目）；关闭的是 D12 修复机制的调用点完整性（五点收拢到同一原语）
- Repair items: T14-R3（`update.rs:546-550` 键位 NULL exact 臂切 `delete_exact_rebalancing` + 先行 RED 用例，承载父 Cycle Review 报告的 Issue 候选 4——用户 goal 指令「中途发现的 iss 直接在当前 change 规划 iter 承载」）
- Inherited scope: proposal R1–R13、S1–S24（Gate 1 2026-12-04/2026-12-05 批准）；design D1–D12（D12 含 2026-12-05 补齐段，为本 Cycle 修复依据）；Iteration 000–004 已交付并验收的全部行为与测试面；Cycle 001（`e0397c7` Act + `8896286` Review accepted）的全部验证结论沿用——First test/IPO 全文件 GREEN、lib 612/0/1、定向集 130/0、全量批次 B00/B08–B17 共 1953 passed / 0 failed / 1 ignored、对账 0/0/0；T13 三项保持面（A-R3）继续有效；M19 串行纪律与验证规则全文继承
- Excluded scope: 二级/唯一通道（`update.rs:592/596/620/625`、`delete.rs:309`、`upsert.rs:796/804/947`、`table_manager.rs:2173`、`transaction/manager.rs:497-508`）与 MS21/MS23 既有契约不动；该臂非 exact 分支（`update.rs:552` 歧义 `delete` 直呼构造）与 `reindex_pk_entry` 非 exact 分支（`:214-225`）不动；恢复重放（`recovery.rs:1478`）与放弃回滚臂（`manager.rs:422-434`）不动；`btree.rs`/`index_manager.rs`/`node.rs`（D12 原语机制本体）零改动；已过批次与已过验证不重跑（沿用规则见 Verification）；Issue 登记（本 Cycle 只承载修复，登记与关闭由 `experience-recorder` 按用户指令处理）；Persisted Evidence（默认省略）；用户文档同步（`docs-maintainer` 按用户指令）；change 收尾（002-rework accepted 后由 `docs-maintainer` 执行）；主仓库零触碰

**Objective**

`src/executor/update.rs` 键位 NULL exact 臂（:546-550）切到 `delete_exact_rebalancing`——UPDATE 将 PK 列赋 NULL 且 exact 定位时，PK 树欠载恢复与四调用点相同的重平衡释放行为（IPO R1/R2 经该臂经真实 SQL 入口成立），行级语义与错误面逐字节不变；先行 RED 用例闭合 RED→GREEN；受影响回归集零翻转使 Cycle 001 已过批次结论沿用生效；五个 PK 调用点全部收拢到 D12 原语，候选 4 的关闭条件就绪。

**Background**

需求来源：用户 goal「继续规划实施 ms66，要求遵守各种规范，中途发现的 iss 直接在当前 change 规划 iter 承载」（autopilot 派发授权范围内检查点视为批准，批准不降低检查标准）。本 Cycle 原因：Cycle 001 Review（`8896286`）独立读码发现 `update.rs:546-550` 是 T15 切换（`bd87561`，Iteration 001）的第五个 PK 调用点，父 Cycle 根因清单不完整（偏差分类：Plan 遗漏）；读码裁定行级语义正确、KeyNotFound 面不变，后果限于「UPDATE 赋 NULL PK 列 + exact 定位」窄路径欠载不合并不释放——相对 master 失去重平衡，属 D12 缺陷家族残留，非阻塞、无既有 Acceptance 违反。父 Review 按当时 Map 约束未创建后继 Cycle，将其列入 Recorder 处置清单第 4 项「由用户决定」；用户 goal 指令直接覆盖该「由用户决定」项，按 iteration-planning rework 判据（Plan 遗漏需要新 repair item 与 Task Definition、重新通过 Gate 2）以本地 repair item 承载于本 Iteration，不另建 fix-batch、不延后。与 T14-R1 的关系：同一 D12 原语的调用点补齐（原语已在分支并经全量验证），非新原语、非新机制；本 Cycle 不重开 Iteration Map（repair item 不进全局清单），Iteration 005 的完成判定随本 Cycle 的 Plan Review 重开——父 Cycle 文件不改写，其「Next Iteration: None」在操作层面被本用户指令承载的后继 Cycle 取代。

**Investigation Facts**

- Starting point: change 分支 `8896286`（Cycle 001 Review accepted，工作区干净）；本节全部事实来自本轮（2026-12-05）实际读码与 grep 盘点，未沿用需失效检查的旧调查（父 Cycle Review 的机制链与归因结论已核对一致，按来源引用）。
- Current-State Evidence:
  - **目标臂（文件:行）**：`src/executor/update.rs:545-554`——`update_row_at` 的 PK 赋值分支，`derive_pk_key_legacy` 对赋值后 PK 值返回 `None`（键位赋 NULL）时：`exact` 为真走 `delete_exact(key, old_row_id)`（:547-550，**第五调用点，未切换**）；`exact` 为假走 `delete(key)`（:552，直呼构造旧形态，保持）。
  - **与四调用点同构**：全仓库 `delete_exact_rebalancing` 调用恰四点（grep 盘点）——`src/executor/delete.rs:295`（DELETE 条目清理，`(key, rid)`）、`src/executor/update.rs:208`（`reindex_pk_entry` exact 臂，`(key, old_row_id)`）、`src/executor/upsert.rs:926`（UPSERT values 臂，`(key.as_bytes(), rid)`）、`src/storage/data/table_manager.rs:2166`（放弃回收，`(key.as_bytes(), *rid)`）。目标臂参数形态 `(key, old_row_id)`、接收者 `self.table_meta.index_manager` 与 :208 逐字节同构；update.rs 内 PK 通道残留的非重平衡 `delete_exact` 仅 :549 一处（:620/:625 为二级通道、:592/:596 为唯一通道、:220/:552 为非 exact 歧义 `delete`——全部排除项，本轮 grep 逐一核对）。
  - **上游 exact 语义同源**：单行 UPDATE 计划臂（`src/parser/planner/ddl_dml.rs:2515-2527`）恒经 `extract_pk_probe_from_where`（`src/parser/planner/query.rs:4001-4048`，显式与隐式 PK 通道都覆盖）注入 `(key, probe)`，提取不可得即计划期点名拒绝——单行形态 `exact` 恒真；执行器探测路径 `search_all` 全候选 + 回表 `pk_value_matches` 值核验（`update.rs:157-180`）只接受值匹配行；全表形态（`key: None`）`scan_all()` 枚举按条目自身 rid 逐行 `exact = true`（`update.rs:139-146`）。两路在删除时点 `(key, old_row_id)` 条目必在树中（刚经核验定位或直接来自索引枚举）——切换后 `KeyNotFound` 面不变。
  - **多候选形态裁定（适用性）**：哈希派生碰撞下同键可多行条目并存；`delete_exact_rebalancing` 即为该形态而建——候选子树集合下探 + `(key, rid)` 槽级精确匹配、同键他行条目与其反向映射不动（`index_manager.rs:590-597` 契约注释、:626-629 D5 条件清理，Cycle 001 Review 重点①已独立核实），欠载重平衡与发布序为原语既有尾部。单条目形态是其平凡子集——切换无条件适用，无需按候选数分支。
  - **可达性**：`tests/gc_test.rs:490、564、633、693、728` 五处 `UPDATE t SET id = NULL … WHERE id = …` 经隐式 PK 表证明该臂行级可达；显式 PK 表同样可达——PRIMARY KEY 不派生列级 NOT NULL（DDL 仅提取显式 `ColumnOption::NotNull`，`ddl_dml.rs:1808-1818`；`to_schema_column` 仅映射 `ColumnConstraint::NotNull`，`src/executor/plan.rs:543-549`），NOT NULL 门（`update.rs:286-290`）不拦截，PK 键位门对 NULL 放行（`gate_pk_value`，`src/executor/insert.rs:89-93` 返回 `Ok(None)`）。
  - **缺陷后果（沿用父 Cycle Review 裁定，`8896286` Findings 3，结论未失效）**：该臂相对 master（原为重平衡 `delete`，`bd87561` diff 核对）失去欠载合并与页释放；读取正确性与数据可见性不受影响，仅该窄路径空间回收延迟，后续相邻删除仍可经既有重平衡回收。
  - **RED 构造通道（本轮核实，TDD 可行）**：`tests/index_page_ownership_test.rs:261-296` `merged_index_page_enters_the_allocatable_set_once` 的夹具与断言通道可完整复用——`seed_table`（:108-123，`CREATE TABLE t (id INT PRIMARY KEY, n INT)`，200 行种子 = 4×50 叶布局，真实文件库 `Database::open`）、`markers_before == 0` 预置断言（:269-273）、单事务逐行语句经 `execute_in_tx`（:276-287）、commit 后 `release_completion_limit() > markers_before`（:289-293）、`assert_allocatable_set_has_no_duplicate`（:295，IPO R1/R2：可分配集合无重复页号、每被释放页恰一次完成标记）。把 DELETE 换成 `UPDATE t SET id = NULL WHERE id = {id}`（150 条，同事务纪律）即从 :546-550 臂经过：当前代码 `delete_exact` 无重平衡 → 150/200 条目自 4 叶树移除后欠载必然、合并不发生 → 标记保持 0 → `markers_after > markers_before` 断言确定性失败（RED）；切换后合并释放 → GREEN。确定性论证与父 Cycle RED（三次同点失败）同型。
  - **原语面零改动前提**：本修复仅 update.rs 一处调用点替换 + 新测试；`btree.rs`（`delete_exact_rebalancing` 家族，Cycle 001 新增 167 行纯增量）、`index_manager.rs`（:598-645）、`node.rs`（`equality_candidate_children_indexed`）零改动——D12 机制与四调用点行为不变，无需重验原语单元（Cycle 001 lib 612/0/1 沿用）。
- Code and Critical Path: 修改面 = `src/executor/update.rs:546-550`（原语名替换 + 相邻注释点名，对齐 :208/四调用点先例的注释形态）+ `tests/index_page_ownership_test.rs` 新增一用例（既有用例零改动）。数据流：UPDATE（单行 exact / 全表枚举，两路都 exact=true）→ 键位 NULL 臂 → `delete_exact_rebalancing(key, old_row_id)` → 欠载重平衡（兄弟富余再分配 / `merge_leaves` 合并，产出方恰一次释放 + 恰一次完成标记）→ 根变更时发布序（暂停点 → 新根发布 → `sync_root_to_catalog` → `complete_free_release(&[old_root], &anchors)`）→ `promote_free_releases` 后进可分配集合。行级语义面（门序、错误面、affected rows、唯一/二级维护区 update.rs:564-631）零触碰。状态所有权：树结构变更在 write_gate 内单写者，释放持久化前提（锚点写先于完成标记，MS35 R3）由原语既有尾部保持。

**Implementation Guidance**

- 实质边界只有两条：exact NULL 臂获得重平衡；其余臂、四调用点、二级/唯一通道、未切换点逐字节保持。实现形态即「原语名替换 + 注释点名」（非实质细节如注释措辞，Act 定，对齐 :208 处先例注释「MS66 rework D12」点名形态）。
- 先行测试先写先跑：新增用例先行提交并观察 RED（断言 `markers_after > markers_before` 失败、标记保持 0），再做原语替换观察 GREEN——顺序不得颠倒（TDD Bug 分支：复现 RED，修复 GREEN）。
- 新用例放在 IPO 文件既有「IPO R1 / R2」节内（:296 之后），复用文件级夹具（`seed_table`、`ok`、`assert_allocatable_set_has_no_duplicate`）；不修改既有用例与文件头注释的覆盖面清单（可在新增用例的文档注释内说明其覆盖臂）。

**Task Definitions**

### T14-R3: update.rs 键位 NULL exact 臂切 `delete_exact_rebalancing`（候选 4 承载，D12 第五调用点补齐）

- Requirement/Scenario: R4 派生键与回表核验（T15 交付面的定位与条目维护通道）；S2（主键等值定位）、S12（删除只作用指定条目）的家族一致性面；承载 Cycle 001 Review 报告的 Issue 候选 4（用户 goal 指令并入，proposal 裁定来源 2026-12-05 条目）；design D12 补齐段
- Depends on: None（D12 原语已在分支并经 Cycle 001 全量验证，无等待项）
- Targets: `src/executor/update.rs::UpdateExecutor::update_row_at` 键位 NULL exact 臂（:546-550 的 exact 分支，`delete_exact` → `delete_exact_rebalancing`）；`tests/index_page_ownership_test.rs` 新增一用例（既有用例与文件其余内容零改动）
- Current behavior: UPDATE 将 PK 列赋 NULL 且 exact 定位（单行探测定位 / 全表枚举两路）经 ：547-550 `delete_exact(key, old_row_id)` 删槽不重平衡——欠载叶不合并不再分配、根不收缩、无页释放（相对 master 该臂原 `delete(key)` 失去重平衡）；现有测试面无该臂结构行为覆盖（gc_test S7 形态仅断言行级，规模不足以触发欠载）。
- Required behavior: 该臂切 `delete_exact_rebalancing(key, old_row_id)`——`(key, rid)` 槽级语义、`KeyNotFound` 面、同键他行条目与其反向映射的 D5 条件清理逐字节保持（原语契约，`index_manager.rs:590-597`），欠载叶恢复合并释放（IPO R1/R2 经该臂经真实 SQL 入口成立）；五个 PK 调用点全部在 D12 原语上；新用例在修复前 RED（标记保持 0）、修复后 GREEN。
- Preserve: `update_row_at` 的门序与错误面逐字节（NOT NULL 门 ：286-290、PK 键位门与碰撞预检 ：322-351、coerce/升格、UNIQUE 预检、CHECK 门、一般类型门、affected rows 恒 1）；:552 非 exact 臂 `delete(key)` 与 `reindex_pk_entry` 非 exact 分支直呼构造语义；四个已切换调用点（delete.rs:295、update.rs:208、upsert.rs:926、table_manager.rs:2166）与其注释零触碰；二级/唯一通道与恢复重放、放弃回滚臂零触碰；既有 IPO 用例与其余全部测试断言零改动（只增不改）；MS34 暂停点模型与 MS35 释放持久化前提（原语既有尾部，不触碰）。
- Forbidden: 不改 `src/storage/btree/`（btree.rs/index_manager.rs/node.rs）；不把歧义 `delete` 恢复到任何 exact 臂；不修改任何既有测试断言迁就实现；不新增身份证明机制、判定层或专用诊断工具；不为缩短耗时改并行；不扩大到 Excluded scope 条目。
- First test: `tests/index_page_ownership_test.rs` 新增用例（建议名 `update_pk_null_exact_arm_releases_the_merged_page`，用例名非实质、形态与断言是实质）：`Database::open` 真实文件库 → `seed_table(&db, "t", 200)`（IPO 夹具，`id INT PRIMARY KEY`，4×50 叶）→ `markers_before = release_completion_limit()` 断言 0 → 单事务 150 × `UPDATE t SET id = NULL WHERE id = {id}`（`execute_in_tx`，逐条断言非 Error）→ commit → 断言 `release_completion_limit() > markers_before` → `assert_allocatable_set_has_no_duplicate(&storage, markers_before, markers_after)`（IPO R1/R2）。命令：`cargo test --test index_page_ownership_test update_pk_null_exact_arm -- --test-threads=1`——实现前 RED（`:289-293` 同位断言失败，标记保持 0，确定性）；实现后同命令 GREEN。
- GREEN condition: ① First test 命令 GREEN；② `cargo test --test index_page_ownership_test --test index_page_ownership_stack_overflow_test -- --test-threads=1` 全绿（含既有 5+ 全部用例）；③ `cargo test --lib -- --test-threads=1` 全绿。
- Verification: ① First test RED→GREEN 两条命令实跑（RED 输出与 GREEN 摘要记入 Act Response）。② 受影响回归集（UPDATE 通道 + NULL 赋值面 + 释放通道 + 行级语义面）：`cargo test --test update_index_maintenance_test --test gc_test --test full_table_dml_test --test constraint_enforcement_test -- --test-threads=1` 全绿——update_index_maintenance=UPDATE rekey/exact 面、gc_test=键位 NULL 赋值五形态与 gc 通道、full_table_dml=全表枚举通道（scan_all exact 路）行级面、constraint_enforcement=行级门与错误面。③ 全部串行 `--test-threads=1`；任一命令失败按惯例复核一次，仍失败即 Stop when。
- Stop when: 切换后 First test 或回归集出现归因不到本修复的失败 → 停止分诊回报；exact 定位下发现 `(key, old_row_id)` 条目可能不在树中（与 Investigation Facts 的「条目必在位」前提矛盾，`KeyNotFound` 面将变化）→ 返回 Plan；RED 无法观察（形态不可达或断言通道不暴露）→ 停止并回报，不得无先行测试放行修复。

**Invariants**

- 行级与错误语义逐字节保持：该臂 `KeyNotFound` 面、条目必在位前提、affected rows、唯一/二级维护区行为——定向集（update_index_maintenance/gc/full_table_dml/constraint_enforcement）锁定。
- IPO R1/R2 经该臂成立：被合并页恰一次释放、恰一次完成标记；可分配集合无重复页号。
- 五个 PK 调用点统一在 `delete_exact_rebalancing` 上；二级/唯一通道「不重平衡不改根」契约（MS21）与非 exact 直呼构造语义不变。
- D12 原语机制本体（btree/index_manager/node）零改动；释放持久化前提（MS35 R3）保持。

**Acceptance**

- A-R7（T14-R3 修复面）：键位 NULL exact 臂经真实 SQL 入口（`UPDATE … SET id = NULL WHERE id = …`）的欠载合并释放成立——First test RED→GREEN 闭合、IPO 全文件与 stack_overflow 全绿；五调用点切换完整经 diff 盘点证实（T14-R3 First test/GREEN condition）。
- A-R8（受影响回归面）：定向集 4 目标 + lib 全绿零翻转，Cycle 001 已过批次与验证结论沿用生效（沿用规则见 Verification；A-T14 收口面结论因此保持有效）。
- A-R9（候选 4 关闭条件面）：候选 4 的处置材料就绪——修复完成 + 本 Cycle Review 后，Recorder 处置清单第 4 项（父 Cycle Review 尾）可按「已由 002-rework 修复待登记关闭」处置；登记动作本身归 `experience-recorder` 按用户指令（本 Cycle 不登记）。

**Requirements Traceability Matrix（本 Cycle）**

| Acceptance | Repair item | First Test |
|---|---|---|
| A-R7 / R4·S2·S12 家族一致性 / D12 补齐 | T14-R3 | `update_pk_null_exact_arm_releases_the_merged_page`（实现前 RED 确定性成立） |
| A-R8 / A-T14 沿用生效面 | T14-R3 | 受影响回归集命令（前置门 = First test GREEN） |
| A-R9 / 候选 4 处置面 | —（交接面，无新工作） | 沿用 A-R7/A-R8 结论 |

**Verification**

- T14-R3：① `cargo test --test index_page_ownership_test update_pk_null_exact_arm -- --test-threads=1`（实现前 RED → 实现后 GREEN）；② `cargo test --test index_page_ownership_test --test index_page_ownership_stack_overflow_test -- --test-threads=1`；③ `cargo test --lib -- --test-threads=1`；④ `cargo test --test update_index_maintenance_test --test gc_test --test full_table_dml_test --test constraint_enforcement_test -- --test-threads=1`——全部串行，全绿为过。
- 收尾验证分级：**默认档（受影响回归集），不升全量档**。理由：单调用点原语替换，改动面仅 update.rs 一臂 + 新测试；D12 机制（新原语全部路径）与四调用点已被 Cycle 001 全量档覆盖（B00/B08–B17 共 1953 passed / 0 failed，`8896286` 沿用）；不触及数据格式、编码或并发与生命周期原语的新面——公共规则 › 验证 的全量预算三情形均不满足。
- 沿用规则：Cycle 001 已过批次（B00–B17）与全部已过验证不重跑；沿用生效前提 = 本 Cycle 定向集（①–④）零翻转——本修复的唯一行为增量（该臂重平衡）的可观察面全部落在 ①–④ 覆盖内（释放通道 = IPO 两文件、行级/枚举通道 = 定向集四目标、原语单元 = lib），其余批次代码路径未变化；定向集出现任何失败 → 沿用判断失效，按 Stop where 处理并回报扩跑范围。
- 失败含义：任一目标未通过即对应 Acceptance 未满足；按 Task 的 Stop when 处理。

**Gate 2 Readiness**

Step 5 审查通过：无 TBD（修复 = 单臂原语替换，机制、备选与否决理由已闭合为 design D12 补齐段；First test 形态已按本轮读码核实可达）；无未批准需求裁剪（承载决策来自用户 goal 指令，被替代方案已记录）；Cycle 与 change design 一致（D12 补齐段与本 Task Definition 对应；repair item 不进全局清单、不修改 Iteration Map——iteration-planning rework 判据，与 T14-R1 先例一致；proposal 裁定来源已登记并入决策）；Investigation Facts 自包含且来自本轮实际读码与 grep 盘点（目标臂文件:行、四调用点同构性全仓盘点、上游 probe 注入链、NULL 可达性双通道核实、RED 构造通道逐行核实、原语零改动前提）；Task Definition 含完整执行依据（Targets/Current/Required/Preserve/Forbidden/First test/GREEN/Verification/Stop when 齐全）；调用者、影响范围与测试入口已定位（exact 两路调用形态 + 受影响面四目标 + IPO 通道）；验证走真实入口（真实文件库 + 真实 SQL 语句；测试二进制真实运行）；无身份证明机制与判定层；Persisted Evidence 省略（命令、输出与 diff 进 Act Response，失败可低成本复现）；修复授权承袭 goal 指令（autopilot 派发注入批准，标准不降低，非跳过）。BLOCKED：无。Gate 2 通过。

**Risks and Notes**

- 全表形态（`UPDATE t SET id = NULL` 无 WHERE）同经该臂（scan_all 枚举 exact=true）：结构行为与单行形态同臂同原语，RED 用例覆盖单行形态（IPO 同型、确定性已证）；全表枚举通道的行级面由 full_table_dml_test 保持 GREEN 兜底，不为其单独构造结构用例（同一臂无需两用例证明同一原语行为）。
- First test 的 RED 依赖「150 条 UPDATE-NULL 后树欠载且不合并」：与父 Cycle DELETE 形态同构（200 行 4×50 叶、150 条目移除）；UPDATE 每行写新版本会新增数据页分配，但不影响释放通道断言——`assert_allocatable_set_has_no_duplicate` 的高水位逻辑（`< hwm` 判定复用）已处理混合分配。
- 用例名以 Act 实际命名为准（非实质）；`--test-threads=1` 与 M19 串行纪律全文适用。
- 候选 2（B06 `explicit_tx_test:615` 偶发）与候选 1/3（已修复待登记）处置不受本 Cycle 影响，仍按父 Cycle Review 处置清单交 `experience-recorder`。
- Iteration 005 完成判定重开：本 Cycle 的 Plan Review（下一阶段）给出最终 `accepted` 后，change 具备收尾条件（`docs-maintainer` 按用户指令）；父 Cycle 文件冻结不改写。
- 仓库既有 `cargo fmt --check` 漂移（Cycle 001 Act Response 已记录）与本修复无关，不触碰。

## Act Response

- Status: reported

**实际改动**（worktree `/home/daivy/projects/RTsql-changes/2026-12-04-ms66-non-int-key-encoding`，分支 `changes/2026-12-04-ms66-non-int-key-encoding`；2 文件 +45/-1；D12 机制本体与既有测试零改动）

- `src/executor/update.rs`（`update_row_at` 键位 NULL 分支 exact 臂，:546-553）：`delete_exact(key, old_row_id)` → `delete_exact_rebalancing(key, old_row_id)`，+2 行相邻注释点名（句式对齐 delete.rs:291 / table_manager.rs:2164 先例「MS66 rework（D12）：PK 通道走重平衡变体」，附 T14-R3 第五调用点补齐说明）；非 exact 臂 `delete(key)`、门序/错误面/affected rows/唯一二级维护区与其余代码逐字节不变。
- `tests/index_page_ownership_test.rs`：IPO R1/R2 节内（:296 之后）纯新增 +42 行用例 `update_pk_null_exact_arm_releases_the_merged_page`——复用文件级夹具（`Database::open` 真实文件库、`seed_table` 200 行 = 4×50 叶、`markers_before == 0` 预置断言、单事务 `execute_in_tx` 150 × `UPDATE t SET id = NULL WHERE id = {id}`、commit、`release_completion_limit()` 前后断言、`assert_allocatable_set_has_no_duplicate`）；既有用例与文件头覆盖清单零改动。

**与计划的偏差**

- 无实质偏差。用例名取 Plan 建议名；插入位置、断言形态与 First test 形态、命令与 Task Definition/Verification 逐字一致；注释点名对齐四调用点先例句式。

**自检发现 / 已修复 / 遗留 Minor**

- Gate 3 通过（需求符合 + code quality）：
  - 五调用点收拢经全仓 grep 盘点证实——`delete_exact_rebalancing` 实调用点恰五处（`delete.rs:295`、`update.rs:208`、`update.rs:551`（本次切换）、`table_manager.rs:2166`、`upsert.rs:926`）；update.rs PK 通道残留的非重平衡 `delete_exact` 清零，其余 `.delete_exact(` 全部位于 Excluded scope（二级/唯一通道 update.rs:622/627、upsert.rs:796/804/947、delete.rs:309、table_manager.rs:2173；恢复重放 transaction/manager.rs:497-508；机制本体 index_manager.rs:574 委托与单元测试）。
  - Invariants 核对：行级与错误语义面（门序、KeyNotFound、affected rows、唯一/二级维护区）零触碰（diff 仅两块）；IPO R1/R2 经该臂经真实 SQL 入口成立（新用例断言链 GREEN）；D12 原语本体（btree.rs/index_manager.rs/node.rs）与四已切换调用点零改动（diff stat 仅 2 文件）。
  - 测试不因错误原因通过：RED 观察于目标断言本体（`markers_after > markers_before` 失败、标记保持 0；前置 `markers_before == 0` 通过）；GREEN 时「标记数 == 被释放页数」与「可分配集合无重复页号」对账同时通过——UPDATE 写新版本的新增数据页分配经高水位逻辑正确隔离（`< hwm` 判定复用），释放通道对账成立。
- 遗留 Minor（不蔓延，Plan Review 终审）：仓库既有 `cargo fmt --check` 漂移（update.rs :232/:399/:414/:535 等非本次编辑区段、cli/key_cache.rs 等）为先前 Cycle 已记录的仓库现状——四处漂移 hunk 与本次 diff 无重叠（本次仅 +2 注释行与原语名替换），新测试文件不在漂移清单（新增行 fmt 干净）。维持 Cycle 001 Act Response 处置：按 Surgical Changes 不触碰。

**验证命令与实际结果**（全部串行 `--test-threads=1`，worktree 实跑）

1. First test RED（实现前）：`cargo test --test index_page_ownership_test update_pk_null_exact_arm -- --test-threads=1` → `test update_pk_null_exact_arm_releases_the_merged_page ... FAILED`，panic 于 `tests/index_page_ownership_test.rs:332:5`「the update must have released at least one merged page」（150 条目移除后标记保持 0——确定性 RED，与 Investigation Facts 预测形态一致；`1 failed; 5 filtered out`）。
2. First test GREEN（实现后，同命令）：`1 passed; 0 failed`（0.13s）。
3. `cargo test --test index_page_ownership_test --test index_page_ownership_stack_overflow_test -- --test-threads=1` → IPO 全文件 6 passed（既有 5 + 新增 1）/ 0 failed；stack_overflow 1 passed / 0 failed（既有用例零翻转）。
4. `cargo test --lib -- --test-threads=1` → `612 passed; 0 failed; 1 ignored`（与 Cycle 001 结论一致，零翻转）。
5. 定向回归集 `cargo test --test update_index_maintenance_test --test gc_test --test full_table_dml_test --test constraint_enforcement_test -- --test-threads=1` → 四目标合计 64 passed（28+12+13+11）/ 0 failed / 0 ignored，零翻转。
- 沿用声明：Cycle 001 已过批次（B00–B17，1953 passed / 0 failed / 1 ignored，`8896286`）与全部已过验证不重跑；沿用生效前提 = 本次定向集（①–④）零翻转——成立（默认档不升全量，理由见本 Cycle Verification 节）。A-R8 成立。

**Experience Candidates**

- None（本轮无满足白名单的新候选：修复路径与 D12 机制均已在父 Cycle 承载并验证；候选 4 的处置材料由本 Response 与 diff 承载，登记与关闭归 `experience-recorder` 按用户指令；候选 1/2/3 处置不受本 Cycle 影响）。

**未解决问题**

- 无阻塞。A-R7 三项（First test RED→GREEN 闭合、IPO 全文件与 stack_overflow 全绿、五调用点切换完整经 diff 盘点证实）与 A-R8（定向集 + lib 零翻转）全部满足；A-R9 关闭条件就绪（待本 Cycle Plan Review `accepted` 后，Recorder 处置清单第 4 项可按「已由 002-rework 修复待登记关闭」处置）。fmt 既有漂移见上，不阻塞。

## Plan Review

- Review Result: accepted

**Findings**

以下为本轮独立阅读增量 `8063582..42e0296`（3 文件含 Cycle 文档，代码 2 文件 +45/-1）与相关上下文代码的核对结论；Act 已运行且覆盖未失效的验证结论按来源沿用（见 Evidence），未重跑。

1. **核对①（目标臂切换的参数形态与调用点上下文）——一致，PASS。** diff 仅 `update.rs:546-553` 一块：exact 臂 `delete_exact(key, old_row_id)` → `delete_exact_rebalancing(key, old_row_id)`，参数逐字节不变，+2 行注释点名（句式对齐 delete.rs:291 / table_manager.rs:2164 先例）；非 exact 臂 `delete(key)`（:554）与其余全部代码逐字节不变（diff 无第二代码块）。exact 判定来源核实两路同源：单行形态经 `update_row` 的 `probe.is_some()`（:188，probe 由 planner `extract_pk_probe_from_where` 注入、回表 `pk_value_matches` 值核验后定位），全表形态经 `scan_all()` 枚举按条目自身 rid 恒真（:143）——两路传入的 `old_row_id` 都是核验后的行身份，`(key, old_row_id)` 条目在删除时点必在树的「KeyNotFound 面不变」前提与父 Cycle Review 裁定一致。唯一通道（:588-603 `update`/`delete`/`insert`，MS21/MS23 契约）与二级通道（:622/627 `sindex.index.delete_exact`，D3 契约）不在 diff 内。
2. **核对②（新用例夹具与断言面——诚实锁定、GREEN 因目标原因）——成立，PASS。** 用例为既有 DELETE 形态 IPO 用例（:262-296）的同构镜像：真实文件库 `Database::open`、`seed_table(&db, "t", 200)`（50 行一批 → 4×50 叶）、`markers_before == 0` 预置断言、单事务逐条 `execute_in_tx("UPDATE t SET id = NULL WHERE id = {id}")`（单行 probe 形态 → exact 臂）、commit、目标断言 `markers_after > markers_before`、尾部 `assert_allocatable_set_has_no_duplicate` 同时对账 IPO R1（标记数 == 被释放页数）与 IPO R2（可分配集合无重复页号）。RED 诚实性：Act 报告 panic 于 `tests/index_page_ownership_test.rs:332:5`——经读码证实正是目标断言本体（:332-335），前置 `markers_before == 0`（:311-314）在 RED 时通过，RED 落在目标行为而非夹具或前置；150 条目自 4 叶树移除、无重平衡则合并不发生、标记保持 0 的确定性论证与父 Cycle DELETE 形态 RED 同型。GREEN 归因：修复前后 diff 仅该臂原语名替换，断言链（释放断言 + 双重对账）经该臂经真实 SQL 入口通过，UPDATE 写新版本的新增数据页由高水位 `< hwm` 判定隔离（夹具逻辑读码核实）——GREEN 因目标原因成立。
3. **核对③（bd87561 第五切换点归因抽查）——证实。** `git show bd87561` 证实该臂切换前为 `None => self.table_meta.index_manager.delete(key).await?`（重平衡歧义形态），T15 拆分 exact/非 exact 时 exact 侧换为非重平衡 `delete_exact`——父 Cycle Review「Plan 遗漏 / PK 通道第五调用点」归因与「相对 master 失去重平衡」的缺陷家族定性复核成立。
4. **核对④（全仓 `delete_exact` 残留盘点抽查）——一致，PASS。** 独立 grep 复核：executor 层 `delete_exact_rebalancing` 实调用恰五点（delete.rs:295、update.rs:208/551、upsert.rs:926、table_manager.rs:2166；index_manager.rs:611 为机制内部委托，非调用点）；update.rs PK 通道残留非重平衡 `delete_exact` 清零；其余 `.delete_exact(` 全部位于排除清单并逐一核对接收者——二级通道（update.rs:622/627、upsert.rs:796/804/947、delete.rs:309、table_manager.rs:2173，接收者均为 `sindex`/`sindex.index`）、恢复重放（transaction/manager.rs:497-508）、机制本体（index_manager.rs:574 非 exact 委托 + :1058-1386 单元测试）。
5. **验证沿用（来源：Act Response，`42e0296`）**：First test RED（panic 于目标断言本体，形态与本轮静态读码预测一致）→ GREEN（1 passed）；IPO 两文件 6 passed + stack_overflow 1 passed；lib 612/0/1；定向集四目标 64/0——覆盖未失效（结论产生后被覆盖代码未变化，git 只读核对 42e0296 即 HEAD）、无重跑触发情形，全部沿用。Cycle 001 批次 B00–B17 沿用生效前提（定向集零翻转）成立，A-R8 成立；收尾验证分级维持默认档（受影响回归集）不升全量，理由（单调用点替换、D12 机制已被 Cycle 001 全量覆盖）经本轮核对成立。
6. **非阻塞 Minor（fmt 既有漂移，定向审计）**：`cargo fmt --check` 独立复核证实——update.rs 漂移 hunk 恰四处（:232/:399/:414/:535），与本次编辑区（546-553）无重叠；`tests/index_page_ownership_test.rs` 不在漂移清单（新增 42 行 fmt 干净）。维持 Cycle 001 Act Response 处置：仓库既有现状，按 Surgical Changes 不触碰。
7. **非阻塞 Minor（注释精度，无动作）**：`update_row` 内 ：186-187 既有注释仍以「`delete_exact` 精确删本行条目」点名 exact 通道——本次切换后实调用为重平衡变体，文字未随改；其精确性描述（槽级精确删本行条目）对重平衡变体仍然成立，且该注释属既有文本、改动会触碰 Preserve 边界之外的无谓面。仅记录精度观察，不要求修复。

**Evidence**

- 独立读码：增量 diff `8063582..42e0296`（update.rs 一块 +4/-1、测试文件纯新增 +42、Cycle 文档 Act Response 区）；`update_row_at` 键位分支与门序上下文（update.rs:516-564）、exact 两路来源（:133-147、:156-189）、唯一/二级维护区（:576-631）、`reindex_pk_entry`（:197-227）；新用例全文与文件级夹具（tests/index_page_ownership_test.rs:108-123、:131-195、:262-338）；`git show bd87561` T15 切换 diff 对照；全仓 `delete_exact_rebalancing`/`.delete_exact(` grep 盘点及接收者逐一核对；`cargo fmt --check` 定向审计。
- 沿用 Act Response（`42e0296`）验证结论，覆盖未失效、无重跑触发情形：First test RED（:332:5 目标断言）→ GREEN、IPO 全文件 6 passed + stack_overflow 1 passed、lib 612/0/1、定向集 64/0 零翻转。
- 沿用父 Cycle Review（`8896286`）机制链与归因结论：D12 原语精确性/重平衡完整性/发布序四项重点核对、全量批次 B00–B17 1953/0/1、对账 0/0/0。

**Follow-up Decision**

`accepted`：A-R7（键位 NULL exact 臂经真实 SQL 入口的欠载合并释放成立，RED→GREEN 闭合、IPO 全文件与 stack_overflow 全绿、五调用点切换完整经独立盘点证实）、A-R8（定向集 + lib 零翻转，Cycle 001 已过批次沿用生效）、A-R9（候选 4 处置材料就绪）全部满足；无阻塞 finding，无 Acceptance gap。Act 无实质偏差（用例名取建议名、插入位置与断言形态逐字符合 First test 形态）；两条非阻塞 Minor（fmt 既有漂移、:186-187 注释精度）不构成修复目标。**Iteration 005 完成（Iteration Map 已尽），change 具备收尾条件——最终收尾由 `docs-maintainer` 按用户指令执行，本 Review 不收尾、不动主仓库、不调用其他技能。**

Recorder 处置清单（终态；全部只交接、不登记，登记与关闭由 `experience-recorder` 按用户指令处理）：

1. **Issue 候选 1（本缺陷：Iteration 001 T15 将 PK 通道切换 `delete_exact` 丢失 PK 树重平衡）**——已由 Cycle 001 T14-R1 修复并经全量回归闭合，待登记后关闭；登记材料指向 Cycle 001 Review、design D12 与父 Cycle 归因实测。
2. **Issue 候选 2（B06 `explicit_tx_test:615` 偶发首跑失败、复核通过）**——待独立分诊（现场信息见 Cycle 000 Act Response；本 Cycle 未涉及）。
3. **Issue 候选 3（Iteration 000 碰撞定位候选）**——T15 已修复，待登记后关闭（Iteration 000 Review 已注明；本 Cycle 未涉及）。
4. **Issue 候选 4（`update.rs` 键位 NULL exact 臂保持非重平衡 `delete_exact`）**——**已由本 Cycle T14-R3 修复**（`delete_exact_rebalancing` 切换 + IPO 用例 `update_pk_null_exact_arm_releases_the_merged_page` RED→GREEN），待登记后关闭；登记材料指向本 Cycle（002-rework.md）、提交 `42e0296` 的 diff、父 Cycle Review Findings 3 归因与本 Review 核对③。

**Iteration Plan Update**

None（accepted，Iteration Plan 不变。）

**Next Cycle**

None

**Next Iteration**

None（Iteration 005 为 Map 最后一个 Iteration，随本 Cycle accepted 即完成；无后继 Iteration。change 具备收尾条件。）
