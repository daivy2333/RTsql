# Iteration 005 / Cycle 001: rework——PK 通道精确删除恢复重平衡（T14-R1）与 T14 全量回归续跑（T14-R2）

## Plan Context

- Status: ready
- Cycle Type: rework

**Cycle Scope**

- Change tasks: T14（A-T14）；T13 已完成项保持
- Acceptance gaps: A-T14（分批串行全量回归每批 0 failed）——Cycle 000 的 B08 `index_page_ownership_test::merged_index_page_enters_the_allocatable_set_once` 三次同点确定性失败，B09–B17 未执行
- Repair items: T14-R1（PK 通道精确删除恢复重平衡与合并释放，承载父 Cycle 报告的 Issue 候选 1 的修复——用户 goal 指令「中途发现的 iss 直接在当前 change 规划 iter 承载」）、T14-R2（T14 从 B08 续跑至全批 0 failed + 对账收口）
- Inherited scope: proposal R1–R13、S1–S24（Gate 1 2026-12-04/2026-12-05 批准）；design D1–D12（D12 为本 Cycle 修复方案）；Iteration 000–004 已交付并验收的全部行为与测试面；Cycle 000 已完成且结论未失效的部分——T13 全部三项（decimal_blob 翻正 GREEN、README 三处同步、差分 Q11 零分歧白名单零新增）与 T14 的 B00–B07 批次结论（1669 passed / 0 failed / 3 ignored）沿用；原 T14 的 runbook m19 纪律、Stop when 与对账口径全部继承
- Excluded scope: 二级/唯一索引树的重平衡语义变更（MS21 起接受的「不重平衡不改根」契约不动，design D12）；UPDATE/UPSERT 非 exact 臂与恢复重放、放弃回滚臂仍在使用的歧义 `delete` 原语在碰撞态下的潜在误删（T15 语义面的另一面，本 repair 不扩大——若全量暴露再按 Stop when 返回）；用户文档同步（`docs-maintainer` 按用户指令）；Issue 登记（本 Cycle 只报告，登记由 `experience-recorder` 按用户指令处理）；B01–B07 批次重跑（沿用判断见 T14-R2 Verification）

**Objective**

PK 通道（DELETE 单行/全表、UPDATE exact 臂、UPSERT values 臂、放弃回收）精确删除后索引树欠载恢复既有重平衡行为——合并页恰一次进入待释放集合并携带恰一次释放完成标记（IPO R1/R2 经真实 SQL 入口成立），根收缩与目录锚同步同单元发布；`merged_index_page_enters_the_allocatable_set_once` GREEN；T14 从 B08 整批复核起恢复至全部批次 0 failed、覆盖对账三项为 0，A-T14 闭合。

**Background**

需求来源：用户 goal「继续规划实施 ms66，要求遵守各种规范，中途发现的 iss 直接在当前 change 规划 iter 承载」（autopilot 派发授权范围内检查点视为批准）。本 Cycle 原因：Cycle 000（initial）T14 全量回归 B08 抓到 IPO 用例确定性失败，Act 阻塞交接；Plan 归因分诊在主仓库 master 实测同命令 GREEN，先在回归假设（MS55 `c421b4a`）证伪，缺陷由本 change 引入——根因是 Iteration 001（`bd87561`，T15/D7）把 PK 通道条目清理从重平衡 `delete` 切到非重平衡 `delete_exact`。修复是关闭既有 Acceptance A-T14 的必要条件（不是新成果或范围扩大），按 iteration-planning 的 rework 判据以本地 repair item 承载于本 Iteration；原 Cycle Plan Context 的「`src/` 零改动」排除项被本 repair 显式取代（修复授权来自用户 ISS 并入指令），其余排除项与保持面全部继承。

**Investigation Facts**

- Starting point: change 分支 `e643206`（Cycle 000 Act Response: blocked，Plan Review: rework-required——本轮写入）；T13 产物已在分支（`tests/decimal_blob_test.rs`、`tests/sql_differential_test.rs`、`tests/fixtures/legacy/README.md`）；`src/` 相对基点 `87434ec` 的五轮 Iteration diff 全部在位。归因实测（2026-12-05）：主仓库 master `c9124df`（工作区 src/tests 干净）运行 `cargo test --test index_page_ownership_test merged_index_page_enters_the_allocatable_set_once -- --test-threads=1` → `test result: ok. 1 passed; 0 failed; 0 ignored; 4 filtered out; finished in 0.07s`，退出码 0；分支侧同命令三次同点失败（Cycle 000 Act Response：B08 首跑 / 单测隔离复核 / 整批复核，症状 `tests/index_page_ownership_test.rs:289-293` 断言 `release_completion_limit()` 保持 0）。`git diff master HEAD -- tests/index_page_ownership_test.rs` 为空（MS42 `8333458` 以来未改）。
- Current-State Evidence:
  - **失败机制（文件:行）**：
    - `src/storage/btree/btree.rs:1287-1290` `BTree::delete_exact` → `delete_exact_from_page`（`:1293-1361`）：内部层沿 `equality_candidate_children(key)` 等值候选子树集合下探，叶层 `find_all_matches` + rid 精确匹配后 `delete_slot(idx)`，**删槽后恒 `Ok(None)`**——无欠载检查、无再分配、无叶合并、无根收缩。
    - 对照 `src/storage/btree/btree.rs:453-460` `BTree::delete` → `delete_from_page`（`:466`）→ `delete_from_leaf`（`:488-520`）：删后 `LeafNodeRef::key_count() < MIN_KEYS`（`MIN_KEYS = 46`，`:23`）即 `handle_leaf_underflow`（`:521-589`）——兄弟富余（`> MIN_KEYS`）走 `redistribute_leaf_right/left`（`:591` 起），否则 `merge_leaves`；`merge_leaves`（`:631-676`）合并条目重建左叶、`loader.free_page(right_id)` 释放被合并页，并在父节点分隔键移除（锚点写，MS35 `free-page-lifecycle` R3）之后 `complete_free_release(&[right_id], &[parent_id])`（`:670`）——释放完成标记由合并产出方发出；内层经 `delete_from_internal`/`handle_child_merge`（`:678-760`，B-2 契约注释 `:719-727`：产出方释放恰一次，公共下游不重复释放）传播 `MergeInfo`，根收缩以 `new_root` 上浮。
    - `src/storage/btree/index_manager.rs:502-546` `IndexManager::delete`：`spawn_blocking` + `write_gate` → `btree.delete` → 暂停点 `AfterStructureChangeBeforeRootPublish`（MS34 D1/D3）→ `root_page_id` 发布 → `row_to_key` 清理；块外 `sync_root_to_catalog`（目录锚）→ 有根变更时 `complete_free_release(&[old_root], &anchors)`（`:533-537`）。
    - `src/storage/btree/index_manager.rs:556-590` `IndexManager::delete_exact`：契约注释 `:557`（「`BTree::delete_exact` never rebalances and never changes the root (returns Ok(None) by contract)」）——无根发布、无目录锚同步、无释放完成；`row_to_key` 条件清理（D5：仍指向本键才移除）。
    - 释放通道：`FileStorage::pending_frees`（`src/storage/file_storage.rs:83`、入队 `:1385`）→ `complete_free_release`（`:1432`，锚点写之后打标记）→ `release_completion_limit`（`:1425`）；`promote_free_releases` 把标记齐的页提升进可分配集合（IPO 用例经 `AsyncStorage` trait 同名入口观测）。
  - **本 change 的切换点（`bd87561`，Iteration 001 T15/D7；master 侧对应位置均为重平衡原语，git diff 逐一核对）**：
    1. `src/executor/delete.rs:292`——`DELETE` 的 PK 条目清理；master 对应 `index_manager.delete(key)`（diff 核对：`- self.table_meta.index_manager.delete(key).await?` → `+ delete_exact(key, rid)`）。
    2. `src/executor/update.rs:207`——`reindex_pk_entry` exact 臂（MS66 新增分支，master 恒走 `update(key, rid)` 或 `delete(key)`，`:219`/`:551` 的非 exact 臂至今保留）。
    3. `src/executor/upsert.rs:926`——UPSERT 冲突清理 values 臂（镜像升级；容忍臂 `:936` 仍是 `delete`）。
    4. `src/storage/data/table_manager.rs:2164`——放弃回收的 PK 条目清理；master 对应 `:1963` `old.index_manager.delete(key.as_bytes())`。
  - **不受影响的通道**：二级/唯一包装（`sindex.delete_exact` / `sindex.index`，`Arc<IndexManager>`，`src/storage/data/table_manager.rs:72`、`:555`）走同一 `IndexManager::delete_exact`——其「不重平衡」是 MS21（`25ce04c`）起接受的既有语义，本 repair 保持其行为不变；恢复重放 `src/wal/recovery.rs:1478` 与放弃回滚 `src/transaction/manager.rs:422-434` 仍用重平衡 `delete`，未切换、不在回归面。树级 IPO 用例（`sibling_merge_releases_the_merged_page_once` `:301`、`internal_merge_releases_the_merged_page_once` `:359`）直接驱动 `BTree::delete`——在分支上通过（B08 首跑 5 passed 含之），重平衡机制本体未坏。
  - **「删除静默无效」假设已排除**：B00 lib 612 passed（含 `delete_exact` 单元 `index_manager.rs:988-1020` 同键双 rid 只删点名条目、`:1154-1187` 候选子树全下探与 KeyNotFound 面）；B01–B07 集成全绿含 `full_table_dml_test`、`constraint_enforcement_test`、`explicit_tx_test` 等 affected-rows 断言面。失败机制唯一化为「删除生效但树不合并」：150 条 DELETE 全部成功（测试 `:282-286` 无 Error 断言通过），树欠载但无合并 → 无 pending_frees 入队 → 无释放完成标记 → `release_completion_limit()` 保持 0。
  - **用例语义（复现测试）**：`tests/index_page_ownership_test.rs:262-296` 库级真实入口——`Database::open` 真实文件库 → `CREATE TABLE t (id INT PRIMARY KEY, n INT)` → 200 行种子（4×50）→ 单事务逐条 `DELETE FROM t WHERE id = 0..149`（`execute_in_tx`，150 条语句）→ commit → 断言 `release_completion_limit() > 0`（至少一个合并页被释放）→ `promote_free_releases` + 取页断言可分配集合无重复页号（IPO R2）且标记数 == 被释放页数（IPO R1）。
  - **T14 续跑的批次构成（Cycle 000 实测批计划，193 文件 ⇒ 17 文件批 + B00）**：B01–B07 = 文件 0–76（`aggregate_extension_test` … `index_manager_test`，7 批 × 11）；B08 = 文件 77–87（`index_page_ownership_stack_overflow_test`、`index_page_ownership_test`、`index_range_routing_test`、`index_read_bounded_read_test`、`index_write_atomicity_test`、`insert_column_list_test`、`insert_select_test`、`isolation_level_test`、`join_output_resolution_test`、`join_reorder_test`、`join_test`）；B09–B17 = 文件 88–192（9 批，`key_type_conformance_test` 起）。对账恒等式：B01–B07（77）+ B08（11）+ B09–B17（105）= 193。
- Code and Critical Path: 修复触达 `src/storage/btree/btree.rs`（delete_exact 家族获得欠载重平衡与根收缩返回）、`src/storage/btree/index_manager.rs`（PK 通道精确删除的根发布/目录锚/释放完成序）、四个 PK 调用点（上列 1–4）；不触二级/唯一通道、恢复重放与放弃回滚臂、墓碑/版本链/WAL 序、`BTree::delete`/`delete_from_page` 既有机制本体（共享提取的等价重构除外，重构分支改前 GREEN 改后 GREEN）。数据流：DELETE/UPDATE/UPSERT/放弃回收 → PK 通道精确删除原语 → 欠载重平衡（再分配或合并，释放 + 完成标记）→ 根收缩时新根发布 + 目录锚同步 + 旧根释放完成 → commit/checkpoint 后 `promote_free_releases` 提升可分配。状态所有权：树结构变更在 write_gate 内单写者；释放持久化前提（锚点写先于完成标记，MS35 R3）由既有产出方序保持。

**Implementation Guidance**

- 实现形态（非实质，Act 定）：新增 PK 通道专用方法（如 `BTree::delete_exact_rebalancing` / `IndexManager` 同名包装）或等价参数化均可；实质边界只有两条——PK 四调用点获得重平衡，二级/唯一通道可观察行为不变。若选择改 `delete_exact` 本体形态，二级/唯一调用面须显式保持非重平衡路径，且 `index_manager.rs:556-559` 契约注释随实际语义更新。
- 重平衡需要删除叶的父页与子索引上下文：现有 `delete_exact_from_page` 的候选子树下探不携带父链；等值重复键可跨相邻子树（首命中子树返回），但删除恰发生在一片叶——父链上下文须沿实际下探路径传递（可参照 `delete_from_page` 的 `parent_page_id`/`child_index_in_parent` 线程化，或记录下探路径后回溯），不得沿叶链回退（叶链曾被 shift 清零，ISS05/B1 结论）。
- 根收缩传播复用 `MergeInfo`/`handle_child_merge` 链；IndexManager 层的发布序（暂停点 → 根发布 → 目录锚 → 旧根 `complete_free_release`）与 `delete()`（`:502-546`）同构，锚点写先于完成标记（MS35 R3 释放持久化前提）。
- `merge_leaves`/`merge_internal_nodes` 的「产出方释放恰一次」契约（B-2，`:719-727`）不动：新路径复用既有产出方，不在公共下游新增第二释放点。
- 共享提取（如欠载检查/重平衡展开的公共化）按 TDD 重构分支执行：改前既有测试 GREEN，改后 GREEN。

**Task Definitions**

### T14-R1: PK 通道精确删除恢复重平衡与合并释放

- Requirement/Scenario: A-T14（全量每批 0 failed）/ IPO R1–R2（`tests/index_page_ownership_test.rs` 文件头：被合并页恰一次释放、页归属唯一）；承载 Iteration 001 T15/D7 交付面回归的修复（design D12；用户 goal 指令 ISS 并入）
- Depends on: None（T13 产物已在分支，无需等待）
- Targets: `src/storage/btree/btree.rs::BTree::delete_exact` 家族（或并列新原语）；`src/storage/btree/index_manager.rs::IndexManager::delete_exact`（或并列新方法）；四个调用点切换——`src/executor/delete.rs:292`、`src/executor/update.rs:207`（reindex_pk_entry exact 臂）、`src/executor/upsert.rs:926`（values 臂）、`src/storage/data/table_manager.rs:2164`（放弃回收）
- Current behavior: PK 通道精确删除后索引树永不重平衡——`BTree::delete_exact` 删槽恒 `Ok(None)`（btree.rs:1287），欠载叶不合并不再分配、根不收缩、无页释放；`DELETE` 删 150/200 行后 `release_completion_limit()` 保持 0，`merged_index_page_enters_the_allocatable_set_once` 确定性失败；master 同点 GREEN（基线行为：SQL 删除使欠载叶合并释放）。
- Required behavior: PK 通道精确删除保持 `(key, rid)` 槽级语义（缺失 `KeyNotFound`；同键他行条目与其反向映射不动；候选子树集合下探到达每条重复条目）的同时，删除叶欠载（`< MIN_KEYS`）时复用既有重平衡——兄弟富余再分配，否则 `merge_leaves` 合并，被合并页由产出方恰一次释放并恰一次完成标记（IPO R1）；根收缩以 `new_root` 传播，IndexManager 层镜像 `delete()` 发布序（暂停点 AfterStructureChangeBeforeRootPublish → 新根发布 → `sync_root_to_catalog` → `complete_free_release(&[old_root], &anchors)`），IPO R2 断言（可分配集合无重复页号、被释放页不再被树引用）经真实 SQL 入口成立；二级/唯一通道行为逐字节不变。
- Preserve: 既有 lib 单测语义与结论——`delete_exact_removes_only_named_entry_among_duplicates`（index_manager.rs:988）、`delete_exact_reaches_every_duplicate_entry`（:1154）、B1/B2 机制回归（:1025 区段）修复后仍全绿；`IndexManager::delete`/`update`/`insert` 原语与其余调用点（`recovery.rs:1478`、`transaction/manager.rs:422-434`、update.rs 非 exact 臂、upsert.rs 容忍臂）零改动；`merge_leaves`/`merge_internal_nodes` 产出方释放序与 B-2 契约；墓碑/版本链/WAL/链指针写序（delete_row_at 的既有序）；写单元边界（结构变更与反向映射清理同单元、row_to_key 条件清理时序 D5）；MS34 暂停点模型与 MS35 释放持久化前提（锚点写先于完成标记）。
- Forbidden: 不改二级/唯一通道的重平衡语义（MS21 契约）；不恢复歧义 `delete` 于任何 PK 调用点（T15 正确性不回退）；不动 `BTree::delete`/`delete_from_page`/`handle_leaf_underflow`/`merge_leaves` 对外语义（共享提取的等价重构除外，改前 GREEN 改后 GREEN）；不修改 `tests/index_page_ownership_test.rs` 及任何测试断言迁就实现；不为本修复新增身份证明机制、判定层或专用诊断工具；不扩大到 Excluded scope 条目。
- First test: `cargo test --test index_page_ownership_test merged_index_page_enters_the_allocatable_set_once -- --test-threads=1`——变更前 RED 已实测（分支 `e643206` 三次同点失败；master 同命令 GREEN，归因本 change 引入，见 Investigation Facts）；修复后该命令 GREEN 即复现测试闭合。
- GREEN condition: 上述命令 GREEN；`cargo test --test index_page_ownership_test --test index_page_ownership_stack_overflow_test -- --test-threads=1` 全绿（index_page_ownership 5 用例 + stack_overflow 全部用例）；`cargo test --lib -- --test-threads=1` 全绿（含被改模块单测与 delete_exact 既有单元）。
- Verification: ① First test 命令与 GREEN condition 两条命令实际运行全绿。② 定向受影响回归集（批次续跑前置门）：`cargo test --test index_manager_test --test btree_test --test btree_merge_test --test btree_split_test --test btree_scale_test --test full_table_dml_test --test update_index_maintenance_test --test upsert_test --test dml_tombstone_abandon_window_test --test constraint_enforcement_test -- --test-threads=1` 全绿——覆盖四个调用点面（full_table_dml=DELETE 全表/单行、update_index_maintenance=UPDATE rekey/exact、upsert_test=UPSERT 冲突、dml_tombstone_abandon_window=放弃回收）、被改原语单元面（index_manager_test）与树级既有重平衡面（btree 四文件，验证共享机制未被扰动）及行级语义面（constraint_enforcement）。③ 失败含义：任一命令失败按 runbook 复核一次后仍失败即停止，按 Stop when 处理。
- Stop when: 等值候选子树下探与父链上下文传递出现无法在保精确语义前提下复用既有重平衡机制的形态（如重复键跨子树使删除叶父链不可静态确定）→ 返回 Plan；重平衡与槽级精确删除语义冲突（合并破坏同键他行条目或反向映射）→ 返回 Plan；两次修复尝试后 IPO 仍失败 → 公共规则 › 三次失败 停止反思，不开始第三次同类盲试。

### T14-R2: T14 全量回归续跑与收口（B00 补跑 + B08 整批复核 + B09–B17）

- Requirement/Scenario: A-T14（全部 R / 收尾验证全量档）；父 Cycle T14 未完成部分的续跑
- Depends on: T14-R1（全量在修复后的最终状态上续跑，与父 Cycle「T13 之后只跑一轮」同理：修复后不再有产品代码变更）
- Targets: 只读执行 + 本 Cycle Act Response 批次表记录；不改任何仓库文件
- Current behavior: B00–B07 已通过（1669 passed / 0 failed / 3 ignored，Cycle 000 Act Response）；B08 未过；B09–B17 未执行；覆盖对账 missing 114。
- Required behavior: 按 runbook `.agents/runbooks/m19-batched-full-regression.md` 续跑并收口：**B00 补跑**（`cargo test --lib --bins -- --test-threads=1`）→ **B08 整批复核**（11 目标一次调用，含 `index_page_ownership_test`，0 failed 判定）→ **B09–B17 顺批执行**（9 批）；每批退出码 0 且 `test result:` 摘要 failed = 0；批次表（批号、目标清单、退出码、passed/failed/ignored）与最终覆盖对账（missing/extra/duplicate 全 0，基准 = 执行时实际 193 文件 + lib/bins；B01–B07 行注明「沿用 Cycle 000 Act Response」）写入 Act Response。
- Preserve: M19 纪律全继承（批内 `--test-threads=1`、批间严格串行、一次无过滤 `cargo test` 不作结论、runbook 环境节实践）；父 Cycle T14 Stop when 继承（非本修复范围的失败 → 整批复核后仍失败即阻塞交接，不修产品代码迁就全量）；不重复运行已通过批次。
- Forbidden: 不重跑 B01–B07（沿用判断见 Verification，除非定向集或后续批次触发扩跑条件）；不为对账调整判据；不为缩短耗时改并行。
- First test: 无先行测试（验证执行任务，无行为变更；T14-R1 GREEN 是其前置状态）。
- GREEN condition: B00 + B08 + B09–B17 共 11 次批次调用全部退出码 0、failed = 0；最终对账三项为 0；批次表完整可复算（77 沿用 + 11 复核 + 105 新跑 + lib/bins = 193 文件全覆盖）。
- Verification: 执行本身即验证（runbook 步骤 + 对账节）。**B01–B07 不重跑的逐批判断**（派发要求的沿用结论）：共同前提——这 7 批在「exact 删除不重平衡」代码上全绿，修复只改变 exact 删除路径的结构行为（新增欠载重平衡），行级/错误语义逐字节保持（T14-R1 First test 语义约束 + 定向集先行佐证）。逐批：B01（aggregate–btree_split）与 B02（btree_test–checkpoint_redo_reduction）为聚合/树级/存储底层与 checkpoint 面，树级用例走 `BTree::delete` 直驱通道（本修复不触碰），无经 SQL 删除断言页结构的用例；B03–B07（checkpoint_skip–index_manager，含 cli_test、constraint_enforcement、decimal_blob、dml_tombstone_abandon_window、explicit_tx、executor、free_page_lifecycle、full_table_dml、gc、index_manager_test）断言行级语义（affected rows、行集、错误面、dump 文本、退出码），在「修复正确」前提下结果不变；全仓库唯一的库级页结构断言用例是 `index_page_ownership_test` 与其 stack_overflow 变体（都在 B08）；`free_page_lifecycle_test` 不含 SQL DELETE 面（grep 核对：文件内无 DELETE 语句，其释放通道不经 exact 删除路径），且其在分支代码上已通过。**残余风险处置**：T14-R1 的定向受影响回归集（覆盖 B03–B07 中全部经过被改调用点的代表面）先行零翻转是 B01–B07 沿用的生效前提；定向集或续跑批次出现任何失败 → 按 runbook 停止，此时扩跑相应批次并回报，不静默沿用。
- Stop when: 任一批次复核后仍失败 → 阻塞交接（继承父 Cycle T14 Stop when 全文）；失败归因到本修复引入 → 返回 Plan；B09–B17 暴露与本修复无关的其他缺陷 → 阻塞交接按父 Cycle 路径分诊。

**Invariants**

- 槽级精确删除语义与错误面逐字节保持（KeyNotFound / 同键他行条目保留 / 反向映射条件清理）——既有 lib 单测锁定。
- IPO R1/R2 不变量：被合并页恰一次释放、恰一次完成标记（产出方序）；可分配集合无重复页号；被释放页不被树引用。
- 二级/唯一通道「不重平衡不改根」契约不变（MS21 既有语义，D12）。
- 释放持久化前提（MS35 R3）：完成标记只在锚点写之后发出；新路径与 `delete()` 发布序同构。
- 全量结论 = 每批各自退出码 0、failed = 0（M19）；基线对账以实际结果归因，不为对上基线调整判据。
- 保持拒绝面（FOREIGN KEY、ADD COLUMN 带约束、ALTER TABLE ADD CONSTRAINT、AUTOINCREMENT 非 INT、INT 键值型面、NOT NULL）随全量回归保持全绿（S15 边界）。

**Acceptance**

- A-R1（A-T14 修复面）：`merged_index_page_enters_the_allocatable_set_once` 及 `index_page_ownership_test` 全文件经真实入口 GREEN；IPO R1/R2 断言成立（T14-R1 First test/GREEN condition；RED 已实测）。
- A-R2（A-T14 收口面）：分批串行全量回归每批退出码 0、failed = 0——B00 补跑、B08 整批复核（含 IPO 用例）、B09–B17 全部执行；B01–B07 按逐批判断沿用且定向集零翻转；最终覆盖对账 missing/extra/duplicate = 0/0/0；批次表与总数归因入 Act Response（A-T14 原文；RTM R1–R13 全量行）。
- A-R3（T13 保持面）：Cycle 000 已完成的 T13 三项结论保持有效——修复不触任何测试面文件（T14-R1 Targets 不含 tests/），沿用其 GREEN 结论（Cycle 000 Act Response：decimal_blob 8 passed、sql_differential 14 passed、legacy_compat 16 passed、README 目视核对通过）。

**Requirements Traceability Matrix（本 Cycle）**

| Acceptance | Repair item | First Test |
|---|---|---|
| A-R1 / A-T14 修复面 | T14-R1 | `merged_index_page_enters_the_allocatable_set_once`（RED 已实测三分支同点；master GREEN 归因） |
| A-R2 / A-T14 收口面 | T14-R2 | runbook m19 批次表（验证执行任务，无单一首测；前置门 = T14-R1 定向集） |
| A-R3 保持面 | —（沿用，无新工作） | Cycle 000 Act Response 已记录的 GREEN 结论 |

**Verification**

- T14-R1：① `cargo test --test index_page_ownership_test merged_index_page_enters_the_allocatable_set_once -- --test-threads=1`；② `cargo test --test index_page_ownership_test --test index_page_ownership_stack_overflow_test -- --test-threads=1`；③ `cargo test --lib -- --test-threads=1`；④ 定向受影响回归集（T14-R1 Verification ② 命令）——全部串行（`--test-threads=1`），全绿为过。
- T14-R2：runbook m19 续跑序（B00 → B08 整批 → B09–B17；执行时按实际 `ls tests/*.rs | sort` 重算批计划并对账）；每批计数管道沿用（`grep -E "^test result: "`）。
- 收尾验证分级：全量档（继承父 Cycle 判级：本 change 触及键编码、catalog 格式、恢复与导出入口跨模块公共面）。
- 失败含义：任一目标未通过即对应 Acceptance 未满足；按各 Task 的 Stop when 处理。

**Gate 2 Readiness**

Step 5 审查通过：无 TBD（修复方案、备选与否决理由已闭合为 design D12）；无未批准需求裁剪；Cycle 与 change tasks/design 一致（T14-R1/T14-R2 为本地 repair item 不进全局清单、不修改 Iteration Map——iteration-planning rework 判据；D12 与 T14-R1 Required/Preserve/Forbidden 逐项对应；A-T14 边界未变，Iteration Plan 不变）；Investigation Facts 自包含且来自本轮实际读码与实测（归因双侧实测、机制链文件:行、四切换点 master 对照、批次构成与沿用判断、复现测试语义）；两个 repair item 含完整执行依据（Targets/Current/Required/Preserve/Forbidden/First test/GREEN/Verification/Stop when 齐全）；调用者、影响范围与测试入口已定位（四调用点 + 二级/唯一不受影响面 + 树级对照面）；验证走真实入口（测试二进制真实运行；runbook 分批真实执行）；无身份证明机制与判定层；Persisted Evidence 为 none（批次表与计数进 Act Response；失败可低成本复现）；修复杂承袭原 Cycle 的 goal 授权（autopilot 派发注入批准，标准不降低）。BLOCKED：无。Gate 2 通过。

**Risks and Notes**

- 候选子树下探与父链上下文：重复键可跨相邻子树，删除叶的父链须沿实际下探路径传递；这是修复的主要工程风险点，Implementation Guidance 已给出约束与禁止（不得沿叶链回退）。
- 根收缩路径（树高降低）在 200 行规模不一定触达——IPO 用例只断言 ≥1 释放（叶合并即满足）；根收缩发布序的正确性由与 `delete()` 的同构性及 lib 既有单测保障，不强求本用例覆盖根收缩。
- B01–B07 沿用判断的残余风险已给出生效前提与扩跑条件（T14-R2 Verification）；`free_page_lifecycle_test` 无 DELETE 面经 grep 核对。
- B06 偶发（explicit_tx :615，Cycle 000 首跑失败复核通过）不随本续跑重跑（B06 不在续跑清单）——候选 2 交 `experience-recorder` 独立分诊，本 Cycle 不追踪。
- Issue 候选 1（本缺陷）已完成归因并承载于本 repair；是否登记由 `experience-recorder` 按用户指令处理，Act 在本 Cycle Act Response 的 Experience Candidates 中不再重复登记为候选（指向本 Cycle 即可）。
- 全量续跑耗时小时级串行（cli_test 不在续跑批次，B09–B17 无单文件超长目标；B00 lib 约 2–5 分钟量级），属 runbook 预期内。

## Act Response

- Status: reported

**实际改动**（worktree `/home/daivy/projects/RTsql-changes/2026-12-04-ms66-non-int-key-encoding`，分支 `changes/2026-12-04-ms66-non-int-key-encoding`，7 文件 +250/-7；`tests/` 零改动）

- `src/storage/btree/btree.rs`：新增 PK 通道专用原语 `BTree::delete_exact_rebalancing`（公开入口，尾部与 `delete()` 同构：`MergeInfo` → 根收缩更新 `root_page_id` → 返回 `Some(new_root)`）及私有家族 `delete_exact_rebalancing_from_page` / `_from_leaf` / `_from_internal`——叶臂槽级语义与既有 `delete_exact_from_page` 叶臂逐字节同构（`find_all_matches` + rid 精确匹配 + `delete_slot(idx)`，缺失 `KeyNotFound`），删后欠载检查（`key_count() < MIN_KEYS`）复用既有 `handle_leaf_underflow`（兄弟富余再分配 / `merge_leaves` 合并）；内层沿等值候选子树集合下探，父链上下文（`parent_page_id` / `child_index_in_parent`）沿实际下探路径传递，合并传播尾部与 `delete_from_internal` 同构（`handle_child_merge`，根收缩经 `new_root` 上浮）。
- `src/storage/btree/node.rs`：`InternalNodeRef` 新增 `equality_candidate_children_indexed(key) -> Vec<(u32, usize)>`（候选子树附父内子索引，供 `sibling_ids` 定位兄弟页）；既有 `equality_candidate_children` 改为委托（共享提取的等价重构，候选序列不变）。
- `src/storage/btree/index_manager.rs`：新增 `IndexManager::delete_exact_rebalancing`——镜像 `delete()` 发布序（`write_gate` → old_root 读取 → 结构变更 → 暂停点 `AfterStructureChangeBeforeRootPublish` → 新根发布 → D5 条件反向映射清理（同单元）→ 块外 `sync_root_to_catalog` → 有根变更时 `complete_free_release(&[old_root], &anchors)`）；`KeyNotFound` 传播时跳过清理与发布（与既有 `delete_exact` 一致）。既有 `delete_exact` 两层本体与 `:557-558` 契约注释零改动（其语义仍然成立）。
- 四个 PK 调用点切换（`delete_exact` → `delete_exact_rebalancing`，相邻注释同步点名）：`src/executor/delete.rs:292`（DELETE 条目清理）、`src/executor/update.rs:207`（`reindex_pk_entry` exact 臂）、`src/executor/upsert.rs:926`（UPSERT 冲突清理 values 臂）、`src/storage/data/table_manager.rs:2164`（放弃回收）。

**与计划的偏差**

- 无实质偏差。实现形态取「并列新原语」而非改 `delete_exact` 本体——Implementation Guidance 明示为非实质选择（Act 定）；二级/唯一通道调用面与 MS21 契约因此零扰动，无需契约注释迁移。
- 观察项（非偏差，供 Plan Review 知悉）：`src/executor/update.rs:548`（键位置 NULL 的 exact 臂）经 PK 通道但不在 Task Definition 四调用点清单内，按执行依据保持 `delete_exact` 不变；其行级语义不变，全仓库唯一的库级页结构断言用例仅 IPO 两文件（均在 B08 通过）。若后续需要一致化属新执行依据范围。

**自检发现 / 已修复 / 遗留 Minor**

- Gate 3 逐 task 通过：diff 无计划外修改；guard 生命周期（显式 drop 后 modify）正确；非 KeyNotFound 错误立即传播；既有 `delete`/`delete_exact`/`handle_*`/`merge_*` 机制本体零改动（diff 核对）；recovery `:1478`、放弃回滚 `manager.rs:422-434`、update 非 exact 臂、upsert 容忍臂、二级/唯一通道调用点零触碰。
- 遗留 Minor（不蔓延，Plan Review 终审）：仓库既有 `cargo fmt --check` 漂移（60+ 文件，含 update.rs/upsert.rs/table_manager.rs 的非本次编辑区段）与本修复无关，按 Surgical Changes 未触碰；本次编辑区段 fmt 干净（fmt diff 与 `delete_exact_rebalancing`/D12 编辑无重叠，grep 核对）。

**验证命令与实际结果**（全部串行 `--test-threads=1`，退出码 0）

T14-R1（先行测试 RED→GREEN 闭合：RED 为 Cycle 000 分支 `e643206` 同命令三次同点实测，master 同命令 GREEN 归因本 change 引入）：

1. First test：`cargo test --test index_page_ownership_test merged_index_page_enters_the_allocatable_set_once -- --test-threads=1` → `1 passed; 0 failed`（0.24s）。
2. `cargo test --test index_page_ownership_test --test index_page_ownership_stack_overflow_test -- --test-threads=1` → 1 + 5 passed，`0 failed`（IPO 全文件 5 用例含树级对照两用例）。
3. `cargo test --lib -- --test-threads=1` → `612 passed; 0 failed; 1 ignored`（含 delete_exact 槽级/候选子树既有单元与 B1/B2 机制回归）。
4. 定向受影响回归集（10 目标：index_manager/btree/btree_merge/btree_split/btree_scale/full_table_dml/update_index_maintenance/upsert/dml_tombstone_abandon_window/constraint_enforcement）→ 合计 `130 passed; 0 failed`。零翻转 = B01–B07 沿用的生效前提成立。

T14-R2 批次表（runbook m19 续跑序；批计划按执行时 `ls tests/*.rs | sort` 重算，与 Cycle 000 完全一致）：

| 批次 | 目标 | 文件数 | 退出码 | passed | failed | ignored |
|---|---|---|---|---|---|---|
| B00（补跑） | `--lib --bins` | lib+bins | 0 | 612（bins 0） | 0 | 1 |
| B01–B07 | 77 文件 | 77 | 沿用 | 沿用 Cycle 000 Act Response（其 B00–B07 合计 1669 passed / 0 failed / 3 ignored；本 Cycle B00 重跑 612/1 与 Cycle 000 B00 一致，交叉印证沿用有效） | 0 | — |
| B08（整批复核） | 11 目标一次调用 | 11 | 0 | 89 | 0 | 0（含 `merged_index_page_enters_the_allocatable_set_once` GREEN） |
| B09 | 12 | 12 | 0 | 83 | 0 | 0 |
| B10 | 12 | 12 | 0 | 97 | 0 | 0 |
| B11 | 12 | 12 | 0 | 275 | 0 | 0 |
| B12 | 12 | 12 | 0 | 105 | 0 | 0 |
| B13 | 12 | 12 | 0 | 138 | 0 | 0 |
| B14 | 12 | 12 | 0 | 156 | 0 | 0 |
| B15 | 11 | 11 | 0 | 141 | 0 | 0 |
| B16 | 11 | 11 | 0 | 160 | 0 | 0 |
| B17 | 11 | 11 | 0 | 97 | 0 | 0 |

- 最终覆盖对账：B01–B07（77，沿用）+ B08（11）+ B09–B17（105）= 193 文件全覆盖，missing / extra / duplicate = **0 / 0 / 0**；基准 = 执行时实际 `ls tests/*.rs | sort`（193 文件）+ lib/bins（B00）。
- 本 Cycle 新跑合计：B00+B08+B09–B17 = 1953 passed / 0 failed / 1 ignored。
- `network_server_test` 本身含 0 个测试（B10 内 0 passed / 0 failed，退出码 0），文件覆盖计入对账。

**Persisted Evidence**

- none（按 Plan Context；批次计数已入本 Response，失败可低成本复现，未创建 Evidence 目录）。

**Experience Candidates**

- None（父 Cycle Issue 候选 1 已由本 repair T14-R1 承载并修复，按 Plan Context Risks and Notes 不再重复登记；候选 2 explicit_tx :615 偶发不在本续跑清单，交 `experience-recorder` 按用户指令独立分诊；无新 Runbook 候选）。

**未解决问题**

- 无阻塞。`update.rs:548` 保持项与 fmt 既有漂移见上，均不阻塞 Acceptance；Iteration 005 完成与收口由 Plan Review 判定。

## Plan Review

- Review Result: accepted

**Findings**

以下为本轮独立阅读增量 `f6ce36a..e0397c7` 与相关上下文代码的核对结论；Act 已运行且覆盖未失效的验证结论按来源沿用（见 Evidence），未重跑。

1. **重点①（新原语与既有 `delete_exact`/`delete` 语义对照）——一致，PASS。** 精确性：`delete_exact_rebalancing_from_leaf`（btree.rs:1412-1461）叶臂与既有 `delete_exact_from_page` 叶臂（:1293-1341）逐字节同构——`find_all_matches` + rid 精确匹配 + `delete_slot(idx)`，缺失 `KeyNotFound`；同键他行条目与反向映射不动（IndexManager 层 D5 条件清理与 `delete_exact` 相同，index_manager.rs:626-629 对照 :576-582）。内层沿 `equality_candidate_children_indexed` 候选集合下探、首命中子树返回（:1483-1506 `Ok(None) => return` / `KeyNotFound => continue`），与 `delete_exact` 首命中契约一致且 `(key, rid)` 在树中唯一，先命中即唯一命中。重平衡完整性：欠载检查（`< MIN_KEYS`）复用 `handle_leaf_underflow`，合并由产出方（`merge_leaves` :658-670 / `merge_internal_nodes` :928-940）恰一次释放并在父分隔键移除（锚点写）之后发恰一次完成标记，`handle_child_merge` 公共下游不释放（B-2 契约注释 :719-727 未动）；合并传播尾部与 `delete_from_internal`（:692-700）同构（`new_root` 直传 / `handle_child_merge`），根收缩 `shrink_root` 不发标记、由调用方在目录锚之后发（:830-835）。IndexManager 层（:598-645）镜像 `delete()`（:502-548）发布序逐项核实：gate → old_root 读取 → 结构变更 → 暂停点 `AfterStructureChangeBeforeRootPublish` → 根发布 → D5 条件清理同单元 → 块外 `sync_root_to_catalog` → `complete_free_release(&[old_root], &anchors)`；`KeyNotFound` 经 `?` 传播时跳过清理与发布，与既有 `delete_exact` 一致。锚点写先于完成标记（MS35 R3）成立。
2. **重点②（四调用点切换行为面）——一致，PASS。** 四处 diff 均为原语名替换 + 注释点名（delete.rs:295、update.rs:208、upsert.rs:926、table_manager.rs:2166），`(key, rid)` 参数逐字节不变；T15 碰撞态定位核验（回表值核验、exact 定位在位）发生在上游定位阶段且未被触碰，删除原语自身的 `(key, rid)` 槽匹配语义不变。二级/唯一通道零改动经全仓盘点核实：delete.rs:309、update.rs:620/625、upsert.rs:796/804（`sindex.index`）/upsert.rs:947、table_manager.rs:2173、transaction/manager.rs:497-508 仍为非重平衡 `delete_exact`；恢复重放 recovery.rs:1478 与放弃回滚 manager.rs（rekey/回插/仅删/回退各臂）仍为 `delete`；UPSERT 容忍臂 upsert.rs:936-937 仍 `search`+`delete`——全部与 Act 声明一致。`delete_exact` 本体与 ：557-558 契约注释零改动（numstat：index_manager.rs 58/0 纯新增，btree.rs 167/0 纯新增——「机制本体零改动」在文件级证实）。
3. **重点③（`update.rs:546-550` 键位 NULL exact 臂保持 `delete_exact`）——读码裁定：非阻塞的实质性残留，不构成 Acceptance gap。** 偏差原因：**Plan 遗漏**（父 Cycle 根因清单不完整）——`git show bd87561` 证实该臂的 `delete_exact` 同为 Iteration 001 T15 切换引入，是 PK 通道收窄的第五个调用点，父 Cycle 归因与 rework Task Definition 均只列四点；Act 按执行基约束四点切换并透明报告观察项，**无 Act 偏离**。后果裁定：该臂（UPDATE 将 PK 列赋 NULL 且 exact 定位——gc_test S7 `UPDATE t SET id = NULL` 形态证明可达）行级语义正确（exact 定位下条目必在位，删除恰为本行条目，KeyNotFound 面不变）；不重平衡的后果限于该窄路径欠载叶不合并不释放——相对 master（该臂原为重平衡 `delete`）失去重平衡，属本缺陷家族的残留不一致；但 (a) 不违反任何既有 Acceptance：A-T14 全量每批 0 failed、经 SQL 删除断言页结构的用例（IPO 两文件）走 DELETE 通道且 GREEN、差分与行级断言对结构行为不敏感；(b) 触发条件窄（NULL 赋值 + exact 定位）；(c) 读取正确性与数据可见性不受影响，仅该路径空间回收延迟，后续相邻删除仍可经 `handle_leaf_underflow` 触发合并回收。处置：修复它不是达到本 Iteration 原有 Acceptance 的必要条件（iteration-planning › Review 分类 判断问题），且 tasks.md Map 约束「Iteration 005 只承载白名单、fixture 与全量回归，不混入功能改动」——不创建 `002-rework`（不以返工名义扩大收口 Iteration），作为 Issue 候选报告并列入下方 Recorder 处置清单，由用户决定登记或以最小 fix-batch 承载。
4. **重点④（覆盖对账与沿用判断抽查）——成立。** 批次算术复算：B01–B07（77，沿用）+ B08（11）+ B09–B17（12×7+11×3=105）= 193，与 `ls tests/*.rs` 实际 193 一致；本 Cycle 新跑合计复算 612+89+(83+97+275+105+138+156+141+160+97)=1953/0/1，与批次表一致；B00 612/1 与 Cycle 000 B00 交叉印证沿用前提。「行级语义不变」与实际 diff 的关系核实：修复为纯增量（新原语 + 调用点替换），叶臂槽级语义与错误面逐字节保持，行级断言面（affected rows、行集、错误面）对新增的结构行为不敏感——声明与 diff 一致；定向集 130/0 零翻转作为生效前提成立。**定向抽查补充**：释放通道断言面全仓盘点为 8 个测试文件（`release_completion_limit|promote_free_releases`），逐一定性后沿用判断不受影响——`btree_merge_test` 直驱 `BTree::delete`（机制本体未触碰）；`gc_test` 的 SQL DELETE 用例为单行根叶形态（无兄弟，不触发合并，:585-606）且其释放断言走存储级链通道（:743-753，不经 delete 原语）；`free_page_lifecycle_test` 无 DELETE 面（grep = 0，Act 声明核实）；其余（storage/overflow_page/write_failure_state/release_path_bounded_read）不经 delete 原语且都在新跑批次 GREEN。
5. **非阻塞 Minor（文档精度，偏差原因：Plan 遗漏）**：父 Cycle 沿用判断中「全仓库唯一的库级页结构断言用例是 IPO 两文件」表述过窄——实际 8 文件含释放通道断言（见 Findings 4 定性）。结论不受影响（沿用判断经逐文件定性后保持成立），仅记录精度偏差，不追责、不修改已冻结的父 Cycle。
6. **Act 自检声明独立核对一致**：guard 显式 drop 后 modify（:1431-1435 对照既有 ：1308-1314 模式）；非 KeyNotFound 错误立即传播（两处 `Err(e) => return Err(e)`）；根叶欠载无父链不重平衡（:1455-1458），与 `delete` 同型；`node.rs` 委托重构等价（唯一实质改动为 push 行携带子索引，候选序列不变，子索引约定与 `sibling_ids` 的 child_index 语义一致——node.rs:1218-1255 对照 btree.rs:78-106）。fmt 既有漂移为仓库现状，非本次引入，不处理。

**Evidence**

- 独立读码：增量 diff `f6ce36a..e0397c7`（numstat：btree.rs 167/0、index_manager.rs 58/0、node.rs 11/1、executor 三文件与 table_manager.rs 各 ≤5/2）；`delete_exact` 家族（btree.rs:1287-1341）、新原语全文（:1343-1508）、`delete` 机制本体（:453-575、:631-676、:678-757、:817-839、:903-946）、`equality_candidate_children_indexed`（node.rs:1218-1255）、`sibling_ids`/`find_child_position`（btree.rs:46-106）、`IndexManager::delete`/`delete_exact`/`delete_exact_rebalancing`（index_manager.rs:502-645）、五调用点及未触碰面 grep 全量盘点、`LeafNode::delete`/`delete_slot`/`remove_separator` 语义（node.rs:305-335、:998-1004）、update.rs:516-562 上下文与 `bd87561` 切换 diff。
- 沿用 Act Response（`e0397c7`）验证结论，覆盖未失效、无重跑触发情形：IPO First test 1 passed、IPO 全文件+stack_overflow 全绿、lib 612/0/1、定向集 130/0、B00/B08/B09–B17 1953/0/1、对账 0/0/0（批次表与算术复算一致，B00 与 Cycle 000 交叉印证）。
- 沿用父 Cycle Review（`f6ce36a`）归因实测：master 同命令 GREEN、分支三次同点失败、测试文件 diff 为空。

**Follow-up Decision**

`accepted`：A-R1（IPO R1/R2 经真实 SQL 入口成立，RED→GREEN 闭合）、A-R2（全量分批每批 0 failed、覆盖对账 0/0/0、批次表完整可复算）、A-R3（T13 保持面——修复不触 tests/，相关测试文件经 B08/B09–B17 新跑或按沿用判断保持 GREEN）全部满足；无阻塞 finding，无 Acceptance gap。Act 无实质偏差；唯一实质性发现（`update.rs:546-550` 键位 NULL exact 臂重平衡残留）非达到既有 Acceptance 的必要条件，按 iteration-planning 记录 finding 并报告为 Issue 候选，不创建 `002-rework`、不以返工名义扩大收口 Iteration。**Iteration 005 完成（Iteration Map 已尽），change 具备收尾条件——最终收尾由 `docs-maintainer` 按用户指令执行，本 Review 不收尾、不动主仓库、不实施代码。**

Recorder 处置清单（全部只交接、不登记，登记与关闭由 `experience-recorder` 按用户指令处理）：

1. **Issue 候选 1（本缺陷：Iteration 001 T15 将 PK 通道切换 `delete_exact` 丢失 PK 树重平衡）**——已由本 Cycle T14-R1 修复并经全量回归闭合，待登记后关闭；登记材料指向本 Cycle Review、design D12 与父 Cycle 归因实测。
2. **Issue 候选 2（B06 `explicit_tx_test:615` 偶发首跑失败、复核通过）**——待独立分诊（本续跑未重跑 B06，现场信息见 Cycle 000 Act Response）。
3. **Issue 候选（前序）**：Iteration 000 报告、T15 已修复的碰撞定位候选——已修复待关闭（Iteration 000 Review 已注明）。
4. **Issue 候选（本轮新增）**：`src/executor/update.rs:546-550` 键位 NULL exact 臂保持非重平衡 `delete_exact`——PK 通道重平衡恢复的第五调用点残留（bd87561 切换、D12 修复范围外），非阻塞、无测试覆盖、行级语义正确；由用户决定登记为 Issue 或并入后续最小 fix-batch 承载。

**Iteration Plan Update**

None（accepted，Iteration Plan 不变。）

**Next Cycle**

None

**Next Iteration**

None（Iteration 005 为 Map 最后一个 Iteration，随本 Cycle accepted 即完成；无后继 Iteration。）
