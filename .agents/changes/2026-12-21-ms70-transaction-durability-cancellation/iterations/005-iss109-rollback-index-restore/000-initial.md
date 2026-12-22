# Iteration 005 / Cycle 000: ISS109 更新→删除回滚索引还原确定性

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T11
- Inherited scope: proposal R9（ISS109 回滚索引还原确定性）与 R8 的兼容/受影响回归部分；MS70 change 已交付的 Iteration 000 T1/T2 合同（`68d4662`，尤其 `TransactionManager::abort_local_cleanup` 复用 `abort_cleanup_versions`）；design D10 与 M24 只读 backend 专家咨询结论；ISS109 已确认根因与出现点排查结果。
- Excluded scope: 重设计索引多版本化或改变索引树允许同键多条目的既有语义/格式；改 WAL/页/文件/站点格式、恢复协议、隔离语义或写闸门分派；返工 T1/T2 已交付实现或改写 Iteration 000/其它已交接 Cycle；BufferPool 取消（Iteration 001 T3）；事务句柄/Drop/提交取消终局/写闸门终局（Iteration 002 T4–T6）；ISS113 复现与修复（Iteration 003 T7/T8）；`close` 锁文档（Iteration 004 T9）；最终 M19 全量（Iteration 004 T10，待最终树含 T11 后执行）；项目级产物（milestones、全局 tasks、模块条目、M/I/R、SNAPSHOT、Issue、README）、`formal/`、Lean change worktree；新增依赖/身份证明机制/判定层/专用脚本/`evidence/`。

**Applicable M**

- M13（异步执行原则）：async 路径不持 `std::sync::Mutex` 跨 `.await`；闭包内禁止 `.await`（FnOnce 非 async 编译期强制）；BufferPool 闭包内禁止递归调用其他 BufferPool 方法；BTree 写操作通过 `BTree::from_root()` + `spawn_blocking` 隔离。
- M19（全量测试分批执行约束）：全量回归验证 SHALL 分批执行：测试目标（`--lib`/`--bins` 与各集成测试文件）按确定性顺序分组，每组一次独立的 `cargo test … --test … -- --test-threads=1` 调用，批间顺序执行、同一时刻只有一批在跑；SHALL NOT 用一次无目标过滤的全量调用跑完（无论串行还是默认并行度），SHALL NOT 用默认并行度跑任何全量批次。批大小按机器能力调整（经验值 8–12 个目标/批）；分组顺序固定（如目标名字典序），保证覆盖可核对、不重不漏。单次目标验证（`--test <name>`、单独 `--lib` 等非分批运行）同样使用 `--test-threads=1` 串行执行；SHALL NOT 用默认并行度跑任何测试调用（含单元测试与定向运行）。新增测试 SHALL 保持「单用例自带独立 TempDir 现场」形态，不依赖并行度，也不得引入对执行顺序、并发度或批次边界的假设。验证记录中的全量结论 SHALL 注明分批执行方式并保留各批的 passed/failed 计数；全量 Gate 等价于「全部批次各自 0 failed」，缺一批不得声明全量通过。
- M20（范围外缺陷的承载闭环约束）：实施或探索中发现的、当前 change 范围外的实质缺陷，SHALL 走完整承载闭环——登记 Issue（`experience-recorder`）→ 建 change（`plan`）→ 实施修复（`act`）→ 收尾（`docs-maintainer`）；SHALL NOT 只做等级分类（严重度、优先级）后搁置。等级分类只决定承载顺序与排期，不构成处置结论；缺陷不因等级低而免于承载。承载落点按缺陷所在层确定：落在存储/索引层的由存储域后续 change 承载，落在 DDL 目录面的由 DDL 目录面的后续 change 承载；与哪一里程碑相邻排期由 `milestone-planner` 统一裁定。发现方只报告与移交，不在当前 change 内扩范围修复；当前 change 的验收面只覆盖本 change 范围内的行为。适用边界：本条为人工/常规流程的基线；autopilot goal 驱动自动调度下同一批实施产出的实质缺陷改由当前 change 追加 Iteration 就地承载，见 M23。
- M22（模块向统一诊断报告信息的接口约定）：统一门面：诊断经单一门面模块（`rtsql::diagnostics`）收发；各模块不得新增 `eprintln!`/`println!` 直写出口。数据模型：`Record` / `StageSample` / `StageStat` / `TraceSample` / `Summary` / `WaitTotals`，分事件记录与性能统计两类；`Severity`（Info / Warn / Error）与 `Category`（Compute / Lock / Queue / Io / Schedule）。采集接线：语句阶段树走 task-local 阶段栈（`with_statement_stages` / `open_stage` / `close_stage` / `record_stage`），等待走等待槽（`WaitSlot` / `FlushWait` / `record_wait` / `record_page_read`，文件页读经 `PageReadTimer` 的 Drop 记账）；会话槽 `Diagnostics` 独占配置下发与摘要环形保留，`StatementScope` 在语句结束时按成功 / 失败 / 取消三种结局收口；渲染单点 `render(summary, detail)`。职责边界：模块产生自身事件与统计（模块自己持有阶段语义）；门面独占配置（详细程度 / 观察类别 / 采集内容三项独立配置）、跨异步上下文关联与输出限量；诊断只观察，不改变 SQL 结果、错误文本与 SQLSTATE。「用户可见 stderr 告警」的有无变化属行为变化，SHALL 由承载 change 的 proposal 与 design 明示，不得借诊断名义静默吸收。错误继续走 `Result` 返回值（错误不是诊断事件）；SQLSTATE 三源分类不变。
- M23（自动调度中途缺陷的就地承载约束）：适用边界与 M20 互补：人工/常规流程的缺陷承载按 M20 闭环，默认直接执行与最小成本进入路径按公共规则 › 默认工作模式；本条只覆盖 `autopilot` 接收 goal 指令推进 change 规划与实施期间中途发现的实质缺陷（Act/Plan 记录的 Issue 候选；实质缺陷界定沿用公共规则 › 实质问题，与 M20 同一口径）。goal 注入的授权（公共规则 › 路由）覆盖「登记 Issue」的用户指令环节：此类缺陷由 `experience-recorder` 直接登记，不等用户单独指令。登记后不为该缺陷另建 change、不推回路线重排；由 `plan` 在当前 change 的 Iteration Map 追加一轮新 Iteration 承载修复——发现后追加，不预建；`autopilot` 按正常状态路由推进该 Iteration 至 Review accepted，随后进入正常收尾。缺陷超出该承载方式（需新需求裁定、修改已批准 Acceptance 或扩大 goal 范围）时，子代理停止并回报用户决定，不自动扩权。
- M24（领域判断分叉的专家决策路径）：遇到需要领域判断的分叉（语义选择、契约形式、模型结构、验证策略、对齐方式、工具取舍等）时不上问用户，改为按 `plan` 技能的 `references/expert-consultation.md` 咨询对应只读专家，采用专家建议作为决策依据；调用方（规划、实施、评审角色）负责核实建议、作出决定，并把所选方案、理由与被替代方案记录进既有产物（design、Task Definition、Review Findings 或 Act Response）。专家映射沿用该引用文件的默认表与项目覆盖规则，模块级形式化验证用 `lean` 专家。专家只返回建议，不修改项目文件、不推进流程；专家未返回有效结果时按对应技能正文自行判断，并在产物中标注未咨询及原因。仍然停下回报用户的只有四类：扩大 goal 范围、不可逆操作或数据迁移、修改已批准 Acceptance、触及跨模块公共面且确需用户拍板。本条把公共规则 › 行为约束「多种解释会改变结果时请求用户决定」在领域判断类场景中具体化为转交专家，而不是上问用户。

**Objective**

修复 ISS109：显式事务对同一行执行 UPDATE→DELETE（以及同根因的多次 UPDATE、rekey、INSERT→UPDATE→DELETE、多行/跨表等版本链形态）后回滚时，PK、唯一与二级索引按版本链确定性还原为恰好一个存活版本条目，不依赖 `HashSet` 迭代顺序、不重复插入、不残留指向已中止版本或中间版本的条目；回滚后每个受影响键的 `search_all` 恰 1 条，点查与全表扫描各 1 行；U→T 与 T→U 两种清理顺序由确定性测试覆盖且终态一致；修复同根因出现点；在最终代码上重跑 MS70 Iteration 000 的 B02 整批（12 目标）确认退出 0 / 0 failed，关闭 Iteration 000 的 A3 缺口。

**Investigation Facts**

- Starting point: 本 worktree `/home/daivy/projects/RTsql-changes/2026-12-21-ms70-transaction-durability-cancellation`，分支 `changes/2026-12-21-ms70-transaction-durability-cancellation`，HEAD `68d4662`（Iteration 000 Act 交付，基点 `8b587c4`）；本 Plan 写入前工作区干净；`tests/*.rs` 实测 **205** 个文件（原 204 + Iteration 000 新增 `commit_failure_test.rs`）。上游：MS70 Iteration 000 Review 判 `replan-required`，按 M23 追加本 Iteration 005 / T11；权威缺陷记录为主仓库只读参考 `.agents/issues/ISS109-update-delete-rollback-duplicate-index-entries.md`（Status: open，Filed 2026-12-20，登记时承载指针并存：M23 → Lean change 追加 Iteration、M20 → 存储域后续 change，均待 plan 裁定）；本 Plan 裁定见 design D10 与本 Cycle。
- Current-State Evidence（源码已由 Plan 独立核对，HEAD `68d4662`；revision 仅定位现场）：
  - `src/transaction/manager.rs:92`：`tx_versions: RwLock<HashMap<u64, HashMap<String, HashSet<RowId>>>>`；`record_version` 去重登记 RowId。`abort_cleanup_versions`（`:595`）对每个表把 `tx_versions` 表集合与 `versions_created_by`（`:817`，沿 `data_page_head` 链按 `create_tx_id == tx_id` 找未登记版本）合并为 `HashSet<RowId>`（`:624`），再按 `find_key_by_row_id(row_id)` 是否命中分为 `indexed`（A 趟，`:626-631`）与 `tombstones`（B 趟，`:627`）两桶；遍历顺序为 `HashSet` 随机迭代序（`:641`、`:787`）。
  - B 趟对每个 `row_id` 调用 `restore_tombstone_index_entries`（`:788` 调用于 `:888` 起）：从 `tombstone.next_version()` 回溯版本链，跳过 `create_tx_id == tx_id` 的版本，命中首个非本事务且非删除版本 S 后，经 `wal::recovery::extract_index_keys` 派生键并无条件 `insert` PK、唯一与二级索引条目（`:933`/`:937`/`:944`）。`src/storage/btree/node.rs:195-218` 允许重复 key；`src/storage/btree/index_manager.rs:455-489` `insert` 无 (key,row_id) 去重；`find_key_by_row_id`（`:826`）只读反向映射。
  - 同一事务 UPDATE→DELETE 同一行时的触发链：UPDATE 新建版本 U（`src/executor/update.rs:553` 起；索引经 `reindex_pk_entry` `:487`、唯一 `entry.index.update` `:937`、二级 `delete_exact`+`insert` `:969-977` 换指/清理反向映射），DELETE 写墓碑 T 并清理 PK/唯一/二级条目（`src/executor/delete.rs:453-594`，PK `delete_exact_rebalancing` `:552`、二级 `delete_exact` `:566`）。两者在 `abort_cleanup_versions` 分桶时都无 PK 反向映射，落入同一 `tombstones` 桶。B 趟先处理 T 再处理 U 时，两次都回溯到 S 并各执行一次三索引 `insert` → 重复条目；先处理 U 再处理 T 时，U 被 `mark_aborted`（`create_tx_id=0`+delete 哨兵）后 T 回溯首达 U 因 `is_deleted()` 且 `create_tx_id != tx_id` 而 break → 只插入一次。失败由 `HashSet` 随机种子决定（约一半）。
  - 本 change 新增可达性：T1 的 `TransactionManager::abort_local_cleanup`（`src/transaction/manager.rs:273`）在已知 WAL 提交失败时调用 `abort_cleanup_versions`，同一缺陷在 MS70 新增的提交失败本地清理路径上可达；`Database::commit_dispatch`/`commit_with_tables` 已解析表元数据调用它。
  - 动态复现（Plan Review 独立执行；单进程一次一跑、`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`、`-- --test-threads=1 < /dev/null`）：当前树 `tests/explicit_tx_test.rs::rollback_of_update_then_delete_restores_pre_update_version`（`:584`）单用例 12 次 = **5 PASS / 7 FAIL**，失败点 `tests/explicit_tx_test.rs:615`，`left: [[Number(1), String("a")], [Number(1), String("a")]]` / `right: [[Number(1), String("a")]]`；基线 `eb99dbc` 用 `git archive` 解到临时目录并 `cargo clean -p rtsql` 强制重建（核对二进制不含 MS70 符号 `commit outcome unknown`）后 13 次 = **8 PASS / 5 FAIL**，同一失败输出 → 既有缺陷、非本 change 引入。Act Response 记录 B02 整批 3 次均退出 101（`caller_operation_tx 7 + cross_db_dml 19 + default_isolation 14 + explicit_tx 20 passed / 1 failed`，后 8 目标未执行）；本 Plan Review 独立跑 B02 整批 1 次退出 0（12 目标 **139 passed / 0 failed**），B02b **78/0/0**，证实偶发性而非稳定通过。
  - A 趟与同函数同根因静态问题（专家列为**待确认**，T11 须先补确定性测试 RED 判定，命中则随同一清理修复）：A 趟用 `header.next_version()` 取**直接前驱**而非「跳过本事务版本的存活前驱」，且 `indexed` 桶同样来自 `HashSet`、立即 `mark_aborted`、只按 PK 反向映射分桶并忽略唯一/二级条目残留。专家与 Plan 静态确认的待确认形态：
    - (a) 同事务同一行多次普通 UPDATE（exact 真）→rollback：U1 无 PK 反向映射落入 B 桶、U2 在 A 桶；A 趟对 U2 把索引换指到本事务中间版本 U1，B 趟对 U1 再还原 S → 旧代码确定性留下 `(key,U1 aborted)` 与 `(key,S)` 两条（`search_all.len() >= 2`；点查因 U1 aborted 可能仍显示 1 行但索引已悬空/重复）；UPDATE→UPDATE→DELETE 时 B 桶含 U1、U2、T，重复数随顺序 2–3。
    - (b) UPSERT `ON CONFLICT DO UPDATE` 两次（`apply_do_update` 经 `IndexManager::update` 残留旧 rid 反向映射，`index_manager.rs:792-810`）：U1、U2 的 PK 反向映射均为 `Some` → 均入 A 桶；A 趟顺序决定终态（某顺序下最终指向 aborted U1 或同时残留 `(key,S)`+`(key,U1)`）。`IndexManager::update` 不清旧映射是放大器，本次不改其公共语义，在清理侧以 `search_all` 确认在位规避。
    - (c) 同事务多行 rekey 交换键（如 id 1→3、2→1）→rollback：A 趟 rekey 分支用歧义 `delete`/`update` 对 PK/唯一操作，可能误删同键他行条目或残留 aborted 条目，顺序依赖 `HashSet`。
    - (d) `INSERT→UPDATE`→rollback：A 趟把条目指向本事务中间版本 R（U.next=R），无存活前驱时应删除；旧代码留下指向 aborted R 的条目（`search_all` 悬空、同键/唯一后续写入可能被预检误拒）。
    - (e) `UPDATE SET PK=NULL` 或 keyless 行（隐式无键）/UNIQUE 列 NULL：PK 反向映射不存在而 U 落 B 桶；B 趟只插入 S 的键而不清理指向 U 的唯一/二级条目 → 悬空/重复（如后续同唯一值 INSERT 被永久误拒 `DuplicateKey`）；完全无唯一/二级的无键行无索引可清/可还，仅中和。
    以上均由同一「按 PK 映射分桶 + 按立即前驱/无序多版本各还原一次 + 非 PK 索引条目未清理」根因引起；T11 的 Required behavior/Test 覆盖之，若动态 RED 不成立则记录依据，不改正常写路径语义。
- 根因模式出现点排查（「按 HashSet/无序迭代还原或插入索引条目且无去重」，Plan 独立检索 + 只读 `backend` 专家复核）：
  | 出现点 | 分类 | 依据 |
  |---|---|---|
  | `src/transaction/manager.rs:787-796` B 趟 + `restore_tombstone_index_entries`（`:888-950`） | **已复现** | `HashSet<RowId>` 逐墓碑回溯并无条件 insert PK/唯一/二级；多版本同目标重复插、先改头使后行回溯被截断；当前树 7/12、基线 5/13 单用例失败、B02 偶发失败 |
  | `src/transaction/manager.rs:623-639` 分桶（含 `versions_created_by :817-885`） | **已复现（根因环节）** | 仅按 PK `find_key_by_row_id` 分 A/B，混淆 UPDATE 新版本/DELETE 墓碑/keyless 有唯一/二级条目版本；合并后转 `HashSet` 无序；ISS109 必要成因 |
  | `src/transaction/manager.rs:641-785` A 趟（indexed 桶） | **待确认（同函数同根因，静态多处；T11 先 RED 测试判定）** | `HashSet` 逐版本、立即 `mark_aborted`、立即前驱、未清 UNIQUE/二级非 PK 条目、歧义 `update/delete`、忽略 keyless/NULL PK；见上 (a)–(e) 及 design D10 |
  | `src/transaction/manager.rs::commit_mark_versions`（`:566-586`） | 不适用 | `HashSet<RowId>` 仅写提交头/清页可见性缓存，无索引插入/还原，行间独立，顺序不影响终态 |
  | `src/wal/recovery.rs::rebuild_pk_indexes`（`:1664-2140`） | 不适用 | `slots` HashMap 迭代只决定 tail 扫描/建树顺序；`pointed` HashSet 仅成员判定；每链唯一存活版本，跨链 PK/UNIQUE 重复显式 `RedoFailed`（不静默重复）；无同目标多版本重复插入 |
  | `src/storage/data/table_manager.rs::backfill_added_column_tree`（`:2324-2410`）/`alter_drop_column`（`:3075-3435`）/`gc_table`（`:899-1060`）/`table_has_live_rows`/`max_data_page_tx_id`（`:3960-4120`） | 不适用 | `pointed`/`visited` 仅成员判定；`live_rows`/`page_slots` 页序 Vec，每行一次；非回滚还原；其失败回滚走 manager 清理受 T11 修复覆盖 |
  | `src/executor/create_index.rs::backfill_tree`（`:121-225`） | 不适用 | `page_slots` 页扫描序 Vec、`seen` HashMap 仅 slot 查重；新建索引树每链尾 live 行一次，二级同值多行合法 |
  | `src/executor/data_scan.rs`/`index_range_scan.rs` 的 `superseded_map`/`pointed`/`seen` | 不适用 | HashMap/HashSet 仅可见性查询/成员去重，无索引写入 |
  | `src/executor/insert.rs`/`update.rs`/`upsert.rs` 正常写路径与 `wal/recovery.rs` WAL redo 插入点 | 不适用（非 HashSet 还原模式） | 按语句/单条 LSN 顺序维护，已有值级预检；`IndexManager::update` 不清旧 rid 反向映射是 A 趟待确认项的放大器（本次不改其公共语义，在清理侧以 `search_all` 确认在位规避）；专家另记录 `recovery.rs:1587-1596` Delete redo 既有 `find_key_by_row_id`+歧义 `delete` 路径（`redo_count==0`，不属本模式，本次不动，列为观察项） |
- 测试入口与夹具（供 Act 直接使用，无需回读父 Cycle）：
  - `tests/explicit_tx_test.rs`：`open_db()` 每用例独立 TempDir；既有用例 `rollback_of_update_then_delete_restores_pre_update_version`（`:584-633`，断言**不得修改/弱化**）、`rollback_of_pk_rekey_restores_old_key_lookup`（`:762`）、`rollback_of_pk_rekey_leaves_no_new_key_residue`（`:798`）、`rollback_of_unique_rekey_keeps_entries_consistent`（`:843`）、`failed_replace_statement_leaves_no_index_residue`（`:641`）。集成测试可经公开 `db.table_manager.get_table("t").await.unwrap()` 读取 `TableMeta.index_manager`/`unique_indexes`/`secondary_indexes` 并调用 `search_all(key)`（键派生：`Value::to_key`/`Value::derive_index_key`/`Value::secondary_index_key`，均 `pub`）。新增用例优先放本文件以保持 `tests/*.rs` N=205。
  - `src/transaction/manager.rs` `#[cfg(test)]`：已有 `TableManager::new` + `MemoryStorage`/`write_tuple_to_data_page`/`VersionHeader` 构表、写版本、插索引的形态（如 `test_abort_cleanup_multi_table`），可访问私有 helper；用于确定性地分别驱动 U→T 与 T→U 两种清理顺序（不得依赖 `HashSet` 随机种子）。
  - `tests/commit_failure_test.rs`：已有 `IoFailPoint::WalFsync`/`WalOutcomeUnknown` 提交失败夹具与 `group_fixture`；T11 只读核对/回归，不改其断言。
- 既有验证结论沿用（Iteration 000 Review 独立核对，覆盖未变）：`cargo check --all-targets` 退出 0（仅既有告警）；B00 lib 641/0/1 + bins 0/0/0；B01 81/0/0；B02b 78/0/0；B03 61/0/0；B04 75/0/0；B02 不构成稳定通过（Act 3 次失败，Review 1 次通过但单用例仍 5/12 失败）。本 Cycle 需在 T11 修复后的最终代码重跑 B02 整批（12 目标）。
- M24 专家咨询（已完成并核对）：只读 `backend` 专家（Orca dispatch `ctx_3a19842fe43f` / task `task_89a12a31a0be`，`--agent omp`，`--worktree` 指向本 worktree；未运行 cargo/test、未修改项目文件或 worktree）；报告 `/tmp/ms70-iss109-backend-report.md` 经 Plan 逐项核对（源码行号、形态推演、出现点分类）后采纳；采纳结论、理由与被替代方案见 design D10；临时 spec/报告在交付前删除、worker 已 release。专家将新增路径均标为静态推断/「待确认」（与已登记的 ISS109 动态失败区分），本 Cycle 保持同样口径。

**Implementation Guidance**

1. 任务顺序（TDD）：先写确定性 RED 测试（见 T11 Test；含公开 API 的 `UPDATE→UPDATE`/组合形态与 `search_all` 断言；`--lib` 内联测试驱动两种清理顺序），观察当前代码 RED（失败点为重复条目/残留条目，而非夹具未命中/编译失败以外的原因）；再改 `src/transaction/manager.rs` 的清理逻辑；最后 GREEN 并跑受影响回归批 B00/B01/B02/B03。
2. 修复范围与算法边界（采纳 design D10 的专家结论；全部在 `src/transaction/manager.rs::abort_cleanup_versions` 及私有 helper 内，不改 `IndexManager::insert`/BTree 全局语义、不改正常写路径执行器）：(a) **先读头求目标，再改索引/头**——对每表 `tx_versions ⊕ versions_created_by` 读版本头，沿 `next_version` 跳过所有 `create_tx_id == tx_id` 版本（及已中和 `create_tx_id==0`、`is_deleted()` 版本），取首个非本事务存活版本 `target(v)`（无则 `None`），汇总去重目标集合（`BTreeSet<RowId>` 或等价集合），同一目标只还原一次；(b) **逐索引类型清理指向事务版本的条目**——不能只看 PK 反向映射：PK 先 `search_all(key)` 确认 `(key,v)` 在位再 `delete_exact_rebalancing(key,v)`，唯一/二级先确认在位再 `delete_exact(key,v)`，并按现有语义清理反向映射；清理一律用精确原语，不用歧义 `delete`/`update`（同键多行/rekey 交换会误删），确认在位再删以避免 `IndexManager::update` 残留旧映射导致 `KeyNotFound` 中断回滚；(c) **按去重目标幂等还原**——从目标 tuple 一次派生 PK/唯一/二级键（复用 `wal::recovery::extract_index_keys`/`read_prev_index_keys` 单一派生源），插入前 `search_all(key)` 检查是否已含 `target`，已含则跳过（覆盖部分失败重试、A/B 重叠与既有夹具）；去重按 `(key,row_id)`/目标版本维度，不按 key 全局去重以保留同键多行合法条目；目标 tuple 不可反序列化（`read_prev_index_keys` 返回 `Ok(None)`，如 `tests/mvcc_abort_test.rs` 手写 raw 夹具）时保留既有回退：按刚删除/定位到的事务版本原反查键指向 `target` 回插（PK/唯一等价原 `update`，二级等价原删后原键插入）；(d) **最后统一 `mark_aborted`**——全部索引清理/还原完成后才对全部事务版本执行 `mark_aborted`，避免先中和版本被后续链回溯当作终止墓碑；排序只用于日志/测试可复现，不作为正确性机制。上述统一清理同时收敛 A 趟静态待确认项（多 UPDATE、UPSERT DO UPDATE、rekey 交换、INSERT→UPDATE、PK→NULL/keyless、唯一/二级残留）；rekey 仍按旧键还原/新键清除，既有 rekey 断言保持。
3. 幂等/去重不要引入新协议：复用 `IndexManager::{search_all,update,delete_exact,delete_exact_rebalancing,insert}` 与既有版本链 helper；必要时在 `manager.rs` 内加私有 helper（例如把表级清理抽为接受显式有序 `RowId` 序列的私有函数供双序单测）；不新增 CLI/配置/判定层/专用脚本/索引格式字段/依赖。
4. 同根因出现点：按 Investigation Facts 表逐项核对；仅「已复现」与「待确认经测试判定为已复现」的点纳入修复；「不适用」保持不动并在 Act Response 记录分类与依据。若出现点跨模块或需改 `IndexManager::insert` 公共语义/格式，停止并回报 Plan（M24/M20/M23）。
5. 验证纪律：新增测试独立 TempDir、`--test-threads=1`，不用 sleep/重复进程次数/改哈希种子判定；不改写既有测试断言。B01 必须在 T11 代码最终态完整重跑一次（12 目标、退出 0、0 failed）；不运行无过滤全量、不取全量锁（最终树全量留 Iteration 004 T10，并确认其已包含 T11）。

**Task Definitions**

### T11: ISS109 回滚索引还原确定性与根因同型修复

- Requirement/Scenario: R9（S15）、R8（兼容/回归/不引入格式或依赖变更）；design D10；ISS109。
- Depends on: None 于 Iteration 005 内（按 Map 依赖 Iteration 000 的实现 `68d4662`；不依赖 Iteration 001–004）。
- Targets:
  - `src/transaction/manager.rs::{abort_cleanup_versions, restore_tombstone_index_entries（可替换为参数化目标还原 helper）, versions_created_by, read_prev_index_keys, 新增私有目标求取/精确清理/幂等还原/顺序测试 helper}`；
  - `src/storage/btree/index_manager.rs::{search_all, insert, update, delete_exact, delete_exact_rebalancing, find_key_by_row_id}`（按结论调用；**不修改**该文件全局语义/接口）；
  - `tests/explicit_tx_test.rs`（新增确定性回归；既有用例不改断言）、`src/transaction/manager.rs` `#[cfg(test)]`（确定性 U→T/T→U 顺序测试）；`tests/mvcc_abort_test.rs` 既有不可解码夹具回退保持（回归确认）；
  - 只读核对 `src/executor/update.rs`/`upsert.rs`/`delete.rs`/`insert.rs` 的索引换指与 `IndexManager::update` 反向映射行为（不在本次改写正常写路径；如确认同根因需改执行器，先按 design D10 范围判定并在 Act Response 说明）；不改索引树/页/WAL 格式或公开 API。
- Current behavior:
  - 同一事务 UPDATE→DELETE 同一行后回滚：U 与 T 均落入 `tombstones` 桶，B 趟按 `HashSet` 顺序对每个版本调 `restore_tombstone_index_entries` 并无条件 `insert` S 的 PK/唯一/二级条目（`manager.rs:787-788`、`:932-945`）；T→U 顺序重复条目（`search_all` 2+、点查/索引扫描可返回重复行 `[[1,"a"],[1,"a"]]`），U→T 顺序通过；失败随进程级 `HashSet` 种子约 50% 出现（当前树单测 7/12 失败、基线 5/13 失败）。
  - UPDATE→UPDATE / INSERT→UPDATE 等多版本链：A 趟按 `next_version()` 取直接前驱（可能为本事务中间版本）换指，B 趟再还原同目标或保留指向已中止版本的条目，`search_all` 残留重复/悬空条目（静态推演待确认，T11 测试判定）。
  - `abort_local_cleanup`（已知提交失败本地清理）复用同一函数，缺陷在该路径可达。
  - 同函数同根因静态待确认形态（见 Investigation Facts (a)–(e)）：同事务多次 UPDATE、UPSERT DO UPDATE 残留反向映射、多行 rekey 交换歧义删除、`INSERT→UPDATE` 无存活前驱、`UPDATE SET PK=NULL`/keyless 行唯一与二级条目残留；旧代码可留下重复/悬空/指向 aborted 版本的索引条目或后续同键/唯一写入假阳性。
- Required behavior:
  - 修复 ISS109 根因：显式事务对同一行执行 UPDATE→DELETE（且同一事务其它版本链形态：UPDATE→UPDATE、UPDATE→UPDATE→DELETE、INSERT→UPDATE、INSERT→UPDATE→DELETE、INSERT→DELETE、rekey UPDATE→DELETE、多行/跨表同事务、UPSERT 双 DO UPDATE、既有 rekey/REPLACE 形态）回滚后，每个存活版本在 PK、唯一与二级索引各恰有 1 条 `(派生键, 存活版本 RowId)` 条目；`search_all(pk_key)` 恰 1 条、唯一索引 `search_all(unique_key)` 恰 1 条、二级索引 `search_all(secondary_key)` 恰 1 条、每棵树 `scan_all` 无重复/悬空/指向本事务已中止或中间版本的条目；点查 `SELECT * ... WHERE id=...` 与全表扫描各恰 1 行；无存活前驱时（本事务新增后修改/删除）不残留索引条目；回滚后旧键/旧唯一值仍占用、本次新键/新唯一值释放可复用（按各形态）。
  - 清理算法按 design D10 采纳方向实现：在修改任何版本头之前从版本链解析每个事务版本的最终存活目标（跳过所有本事务创建版本与已中和/墓碑版本），汇总去重目标集合；对每个事务版本逐索引类型精确清理指向它的条目（PK/唯一/二级均需处理，不能只看 PK 反向映射；确认 `search_all(key)` 含 `(key,v)` 后再精确删除，使用 `delete_exact_rebalancing`/`delete_exact`，不用歧义 `delete`/`update`）；对去重后的每个目标从目标 tuple 派生键并幂等确保恰一条 `(key,target)`（插入前检查 `search_all(key)` 已含则跳过）；目标 tuple 不可反序列化时保留既有原反查键回退语义；最后统一对全部事务版本 `mark_aborted`；清理幂等，部分失败重试不产生重复或 `KeyNotFound`。
  - 清理结果与版本处理顺序（U→T 与 T→U）无关：`--lib` 用例须确定性地分别以两种顺序驱动同一清理例程（例如把表级清理抽为私有 helper 接受显式有序 `RowId` 序列，生产路径传入由 `tx_versions`/`versions_created_by` 合并得到的列表；可加重复输入验证去重），两种顺序产生相同且唯一的终态；不得依赖进程级 `HashSet` 随机种子、重复运行次数或 sleep 作判定。
  - 覆盖所有索引类型与分支：PK、唯一（含 NULL 豁免）、二级（含同值多行合法条目不得互相误删；哈希派生 PK 碰撞多行不得误删）；rekey 形态保留旧键还原/新键清除语义；`INSERT→UPDATE` 无存活前驱时条目删除而非指向本事务中间版本；keyless 行与 `UPDATE SET PK=NULL` 的唯一/二级条目清理与还原正确；同事务多行 rekey 交换不因歧义删除误删他行条目；UPSERT 双 DO UPDATE 不残留旧反向映射导致的重复/悬空。
  - 既有 `tests/explicit_tx_test.rs::rollback_of_update_then_delete_restores_pre_update_version` 断言逐字保持并确定性通过；`failed_replace_statement_leaves_no_index_residue`、全部 rekey 回滚用例与 `tests/mvcc_abort_test.rs`（不可解码 raw 夹具回退）通过；既有提交失败/组/恢复合同不回归。
  - `abort_cleanup_versions` 的修复保持 `abort_local_cleanup`（T1）与 `abort_by_id`（明确 rollback/回收）共用同一正确清理，不改变 abort 外部错误面/API/错误语义；不引入索引树格式或页/WAL 格式变化；不改变 `IndexManager::insert` 对正常写路径的语义。
- Preserve: 索引树允许同键多条目的既有多行语义（二级索引同值不同 RowId、哈希派生键碰撞 PK）与 `IndexManager::insert` 对其它调用方的语义；WAL/页/文件/站点格式与恢复分类优先规则、`Snapshot::is_visible`/RR/RC/Serializable 隔离、写闸门分派与锁序、事务 id 单调、`tx_versions`/反向映射对存活条目的口径；MS70 T1/T2 全部已交付合同与错误面；既有 `explicit_tx_test`/`commit_failure_test` 断言；M13/M19/M22。
- Forbidden: 修改或弱化既有测试断言（含 `rollback_of_update_then_delete_restores_pre_update_version` 与 rekey 用例）；用重复运行、哈希种子控制、sleep 或放宽 `search_all` 断言掩盖偶发；改变 `IndexManager::insert` 全局语义/索引树格式/页或 WAL 格式/恢复协议/隔离语义/写闸门；重设计索引多版本化；修改 T1/T2 实现或 Iteration 000/其它已交接 Cycle；新增依赖/身份证明机制/判定层/专用脚本/`evidence/`；编辑项目级产物/README/`formal/`；改 `tests/*.rs` 数量（新增用例优先放 `tests/explicit_tx_test.rs`，保持 N=205；如必须新增文件，按 M19 重算批次并说明）；触碰 Lean change worktree 或主仓库工作区。
- Test:
  - 新增确定性集成测试（`tests/explicit_tx_test.rs`，每用例通过 `open_db()` 独立 TempDir，`--test-threads=1`；`CREATE TABLE t (id INT PRIMARY KEY, code INT UNIQUE, tag INT)` + `CREATE INDEX it ON t(tag)` + 种子行 (1,10,100)，断言同时覆盖库 API 查询与 `db.table_manager.get_table("t").await.unwrap()` 的 `index_manager`/`unique_indexes[0].index`/`secondary_indexes[0].index` 的 `search_all`/`scan_all`）：
    - `rollback_of_update_then_delete_restores_single_index_entries`（ISS109 真实入口形态）：事务 `UPDATE t SET code=20, tag=200 WHERE id=1` → `DELETE FROM t WHERE id=1` → rollback；PK 点查 `WHERE id=1` 与全表扫描各恰 1 行 `[[1,10,100]]`，`WHERE code=10`/`WHERE tag=100` 经索引各恰 1 行；三索引树 `search_all` 各恰 1 条且指向存活 S、`scan_all` 各恰 1 条、无 rid 属于 U/T 的条目；回滚后旧 PK/唯一值仍占用（插入同 PK/同 code 被拒）、新 code/tag 可复用；既有 `rollback_of_update_then_delete_restores_pre_update_version` 不改断言保留。
    - `rollback_of_update_update_then_delete_restores_single_index_entries`：UPDATE→UPDATE→DELETE→rollback；三索引 `search_all`/`scan_all` 各 1 条指向 S、点查/全扫各 1 行。旧代码 RED（重复 2–3 条）。
    - `rollback_of_update_update_restores_single_index_entries`：UPDATE→UPDATE→rollback（无 DELETE）；三索引各恰 1 条指向 S、点查/全扫各 1 行、无指向本事务中间版本的条目。旧代码确定性 RED（A 趟指向中间版本 + B 趟插 S）。
    - `rollback_of_insert_update_removes_index_entries`：本事务 INSERT→UPDATE（无存活前驱）→rollback；三索引 `search_all`/`scan_all` 0 条、点查 0 行、全扫 0 行、无条目指向已中止新建版本；随后同 PK/唯一值可成功插入。
    - `rollback_of_pk_set_null_clears_unique_and_secondary_entries`：种子行 → 事务 `UPDATE t SET id=NULL WHERE ...`（保留 UNIQUE/二级列）→rollback；旧 PK 点查/全扫各 1 行、唯一/二级索引 `search_all`/`scan_all` 各恰 1 条指向 S、无指向 U 的条目；后续同唯一值行为正确。
    - `rollback_of_keyless_row_insert_and_update_cleans_unique_and_secondary`：keyless 表（如 `CREATE TABLE k (name VARCHAR UNIQUE, v INT)` + `CREATE INDEX ik ON k(v)` 或无显式 PK）INSERT→rollback 后唯一/二级 `scan_all` 为空、同值可重插；keyless 行 UPDATE（change UNIQUE/二级值）→rollback 后旧值条目恰 1、新值条目 0、无指向 U 的悬空条目。旧代码静态待确认路径预期 RED。
    - `rollback_of_rekey_update_then_delete_restores_old_key_entries`：rekey UPDATE（PK/UNIQUE/二级改键）→DELETE→rollback；旧键三索引 `search_all` 各恰 1 条、新键 0 条、点查旧键 1 行、全扫 1 行、新键可重插。
    - `rollback_of_multi_row_rekey_swap_restores_both_rows`：同一事务 `UPDATE t SET id=3 WHERE id=1; UPDATE t SET id=1 WHERE id=2;` →rollback；两行各自旧键点查/全扫恰 1 行，PK/唯一/二级索引各恰 2 条（每存活版本 1 条）、无歧义 `delete` 误删/残留 aborted 条目。旧代码静态待确认路径预期 RED。
    - `rollback_of_upsert_do_update_twice_restores_single_index_entries`：两次 `INSERT ... ON CONFLICT(id) DO UPDATE SET ...` 同一行 →rollback；PK/唯一/二级 `search_all`/`scan_all` 各恰 1 条指向 S、点查/全扫各 1 行、无指向 U1/U2 的条目。旧代码静态待确认路径预期 RED。
    - `rollback_of_insert_delete_removes_index_entries` 或合并入 INSERT→UPDATE→DELETE：本事务新增后删→rollback；三索引 0 条且同键可重插；既有 `rollback_of_replace_restores_row_fully`/`failed_replace_statement_leaves_no_index_residue` 保持并补/核对三索引 `scan_all` 条目数与二次插入断言。
    - `rollback_of_update_delete_multi_row_single_tx_single_index_entries`：同一事务对多行分别 UPDATE→DELETE（其中两行共享二级索引同值或哈希派生碰撞键）→rollback；每行存活版本在其键下各 1 条、同键多行合法条目数恰为存活行数、无重复/无指向中止版本条目。
  - 确定性顺序测试（`src/transaction/manager.rs` `#[cfg(test)]`，`--lib`）：将表级清理抽为私有 helper（接受显式有序 `RowId` 序列，例如 `cleanup_table_versions(..., ordered_versions: &[RowId])`，生产路径传入收集结果），用真实 `TableManager`/`IndexManager`（至少含 PK+UNIQUE+二级三棵树）构造已提交 S、事务 U（next=S，索引改指 U）、墓碑 T（next=U，删除条目），分别以 `[U,T]` 与 `[T,U]`（可加重复输入 `[U,U,T]`）调用，断言两种顺序终态一致：每树 `search_all` 恰 1 条指向 S、`scan_all` 恰 1 条、无 rid ∈ {U,T} 的条目、U/T header 均 `is_deleted` 且 `create_tx_id=0`、S 保持可见；不依赖 `HashSet` 种子/重复进程运行。
  - RED 命令与预期：`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test explicit_tx_test -- --test-threads=1 < /dev/null` 与 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --lib transaction::manager -- --test-threads=1 < /dev/null` 在实现前因重复/残留条目断言失败（旧代码 `search_all` 计数 2+ 或条目指向已中止/中间版本）；失败点必须是目标断言，不是夹具未命中或与目标无关的编译错误；顺序测试在旧代码至少 U→T/T→U 之一（或两者）RED；对静态待确认形态若实际不 RED，在 Act Response 记录动态结果并修正分类，不得删弱既有断言。
  - GREEN 命令与通过条件：上述两命令各自退出 0 / 0 failed；既有 `explicit_tx_test` 全部用例通过（含 rekey、unique、failed_replace）、`tests/mvcc_abort_test.rs` 回退夹具通过；`cargo check --all-targets` 退出 0 且无新增告警。
  - 失败含义：任一形态残留重复条目/指向已中止或中间版本条目/缺失条目；两种清理顺序终态不同；同键多行合法条目被误删；rekey 旧键缺失或新键残留；keyless/PK→NULL 唯一或二级残留；既有断言回归或 `mvcc_abort_test` 回退夹具失败。
- Additional verification: 在 Act Response 记录出现点分类核对结果（含「待确认」项动态判定结论与「不适用」项依据）与 `mvcc_abort_test` 回退夹具回归；建议额外确认已知提交失败本地清理路径（`abort_local_cleanup` 调同一函数）在 UPDATE→DELETE 事务上无重复条目（可复用 `tests/commit_failure_test.rs` 夹具；若未新增用例须在 Act Response 说明共享修复与 B02 覆盖关系）。

**Invariants**

- 版本链与索引语义：`VersionHeader` 编码/链指针/墓碑与 aborted 哨兵不变；PK/唯一/二级索引派生规则不变；同键多条目对合法多行（二级同值、哈希派生碰撞）允许；`IndexManager` 反向映射对存活条目前向一致。
- 清理确定性：`abort_cleanup_versions` 的终态不随 `tx_versions`/`versions_created_by` 的集合迭代顺序变化；同一链/目标每索引恰一条；幂等（重复清理/部分失败重试/再次调用不产生重复或 `KeyNotFound`）；不可解码目标保留既有原反查键回退语义；同一 `(key,row_id)` 不得重复、同键不同存活 RowId 的合法多行条目不得被按 key 误删。
- 兼容：WAL/页/文件/站点格式、恢复分类优先规则、`Snapshot::is_visible`、RR/RC/Serializable、写闸门分派与锁序、MS70 T1/T2 提交/失败/组/checkpoint/close 合同与错误面、事务 id 单调与 `tx_versions` 口径保持；不新增 SQLSTATE/诊断直写（M22）；不引入身份证明机制/判定层/专用脚本/`evidence/`/新依赖。
- 测试纪律：所有测试 `--test-threads=1`、每用例独立 TempDir、无 sleep/重复次数/哈希种子判定、不弱化既有断言；M19 分批且不跑无过滤全量；不改项目级产物。

**Acceptance**

- A1（R9；S15）：ISS109 修复——UPDATE→DELETE、UPDATE→UPDATE、UPDATE→UPDATE→DELETE、INSERT→UPDATE、INSERT→UPDATE→DELETE、rekey UPDATE→DELETE、多行/跨表同事务回滚后，PK/唯一/二级索引各恰 1 条（按存活版本）、`search_all` 恰 1 条、点查与全表扫描各 1 行；无重复/无指向已中止或中间版本的条目；U→T 与 T→U 两种清理顺序由确定性测试覆盖且终态一致；既有失败用例断言不改并确定性通过。
- A2（R9 根因同型）：出现点排查全部落位——已复现点修复并有回归，待确认点经测试判定（命中则修复并覆盖，未命中则记录依据），不适用点保持不动并在 Act Response 记录；同键多行合法索引语义与正常写路径不回归。
- A3（R8 / Iteration 000 A3 恢复条件）：T11 最终代码上重跑 MS70 Iteration 000 的 B02 整批（12 目标）退出 0 / 0 failed（含 `explicit_tx_test::rollback_of_update_then_delete_restores_pre_update_version`，覆盖完整 12 目标）；Iteration 005 受影响回归批 B00–B02 各自退出 0 / 0 failed；无新增编译警告、无格式/隔离/恢复/既有合同回归、无新增依赖/身份证明机制/判定层/专用脚本/`evidence/`。

**Verification**

- 任务内判定：按 T11 Test 的定向命令执行（单目标/`--lib` 均 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test ... -- --test-threads=1 < /dev/null`）；断言只看真实库 API 的查询结果、`TableMeta.index_manager.search_all`/唯一/二级索引条目、点查/全表扫描行数与错误面，不新增判定脚本/层。
- 受影响回归集（本 Iteration 收尾，默认档，不取仓库级全量锁；M19 每批 8–12 目标、一次独立 `cargo test ... -- --test-threads=1 < /dev/null`、批间严格串行；按执行时实际 `tests/*.rs` 核对覆盖不重不漏）：
  - B00（1 目标）：`cargo test --lib --bins -- --test-threads=1 < /dev/null`；
  - B01（12 目标，原样重跑 Iteration 000 的 B02 恢复条件）：`group_commit_protocol_test`、`group_recovery_test`、`group_statement_matrix_test`、`group_tx_session_test`、`caller_operation_tx_test`、`statement_cancellation_test`、`explicit_tx_test`、`default_isolation_test`、`single_writer_guard_test`、`cross_db_dml_test`、`truncate_test`、`insert_select_test`；
  - B02（12 目标，索引/回滚/事务受影响面，含 T1 提交失败本地清理路径与 keyless 回归）：`update_index_maintenance_test`、`upsert_test`、`mvcc_abort_test`、`mvcc_tombstone_visibility_test`、`dml_tombstone_abandon_window_test`、`index_manager_test`、`secondary_index_test`、`non_int_primary_key_test`、`non_int_unique_constraint_test`、`composite_index_lifecycle_test`、`commit_failure_test`、`keyless_row_test`；
  - B03（9 目标，页所有权/键编码/二级索引/恢复受影响面）：`index_page_ownership_test`、`key_type_conformance_test`、`non_int_secondary_index_test`、`string_secondary_index_test`、`recovery_committed_tombstone_test`、`recovery_unfinished_transaction_test`、`mvcc_commit_test`、`tx_statement_test`、`keyless_eq_routing_test`；
  - 每批退出码 0 且摘要行 failed 0 才通过；若 T11 新增测试文件或发现其它受影响目标，按 M19 规则重算批次并记录覆盖对账；不运行无过滤全量、不取仓库级全量锁（全量档留 Iteration 004 / T10，在最终树冻结且包含 T11 后执行）。
- Persisted Evidence：省略（none；命令、实际结果、修改文件与符号写入 Act Response，无需创建 `evidence/`）。

**Gate 2 Readiness**

PASS（无 BLOCKED，无 SKIPPED）。审批来源：派发 goal 注入声明本次 goal 指令构成用户批准检查点的批准；M23 就地承载 ISS109 已由 change Iteration Map 追加 Iteration 005 / T11；领域判断分叉（修复方向、幂等落点、顺序覆盖测试方式）已按 M24 向只读 `backend` 专家咨询（dispatch `ctx_3a19842fe43f` / task `task_89a12a31a0be`，报告已核对；结论见 design D10 与 Plan Review F4）；范围与 proposal R9/R8、design D10、ISS109 一致，未扩大 goal 范围，无跨模块公共面/用户拍板项。Step 7 自检：无 TBD/TODO；无未批准需求裁剪；tasks/design/本 Cycle 一致；Investigation Facts 来自当前源码与独立复现（含基线对照）；Task Definition 含 Targets/Current/Required/Preserve/Forbidden/Test；调用者、影响面与测试入口已定位；未修改无关范围；Iteration Plan 与平衡审计覆盖 T11；本 Plan Context 自包含，Act 无需回读父 Cycle；无调整类两案待选（M24 已决策并记录被替代方案）；非实质未知项留在 Risks and Notes；验证直接证明目标行为且无身份证明机制/判定层；Lean 义务 None。

**Requirements Traceability Matrix**

| Requirement | Task | Test |
|---|---|---|
| R9（ISS109 回滚索引还原确定性） | T11 | 新增 `explicit_tx_test` 确定性用例（UPDATE→DELETE、UPDATE→UPDATE、UPDATE→UPDATE→DELETE、INSERT→UPDATE、PK→NULL、keyless INSERT/UPDATE、rekey UPDATE→DELETE、多行 rekey 交换、UPSERT 双 DO UPDATE、多行/跨表，各断言 PK/唯一/二级 `search_all`/`scan_all` 恰 1 条、点查/全扫 1 行、旧键占用/新键释放）、`--lib` 内联 U→T/T→U 顺序测试（含重复输入）、`mvcc_abort_test` 回退保持、既有 `rollback_of_update_then_delete_restores_pre_update_version` 不改断言、`failed_replace_statement_leaves_no_index_residue` 与 rekey 回滚用例（T11-B00/B01/B02/B03） |
| R8（兼容/受影响回归/无格式与依赖变化） | T11（Iteration 004 T10 承接最终全量） | `cargo check --all-targets`；B00–B03 受影响回归（含 Iteration 000 B02 12 目标原样重跑 0 failed）；`tests/*.rs` N=205 或按规则重算；无格式/隔离/恢复/既有合同回归；最终 M19 全量留 T10 |
| ISS109（缺陷闭环） | T11 | 根因与出现点分类记录入 Act Response；确定性 RED→GREEN；B01 重跑 B02 12 目标 0 failed；Issue 关闭由 Recorder 按用户指令执行 |

**Risks and Notes**

- 清理算法边界与夹具兼容：T11 修复须覆盖同链多版本与三类索引；专家指出 `tests/mvcc_abort_test.rs` 手写 raw 版本不可按 schema 反序列化（`read_prev_index_keys` 返回 `Ok(None)`）必须保留原反查键回退语义；`IndexManager::update` 不清旧 rid 反向映射是既有放大器，清理侧不得只凭 `find_key_by_row_id` 就调用 `delete_exact*`（先用 `search_all` 确认 `(key,v)` 在位，避免 `KeyNotFound` 中断回滚），本次不改其公共语义；若实现中发现必须改 `IndexManager::insert`/`update` 全局语义或正常写执行器/索引格式/公开 API，先按 design D10 范围判定；触及跨模块公共面/需用户拍板时停止并回报 Plan（M24/M20/M23）。
- 专家列出的待确认路径（A 趟多 UPDATE、UPSERT 双 DO UPDATE、多行 rekey 交换、INSERT→UPDATE、PK→NULL/keyless 唯一/二级残留）均为静态推导：T11 须先写 RED 测试动态判定；命中则随同一清理修复，未命中在 Act Response 记录动态结果并修正分类，不得为凑修复擅自改断言或扩大范围。
- 幂等与性能：清理须可重试（部分失败/再次 abort 清理不产生重复条目、不抛 `KeyNotFound`）；目标存在性用 `search_all(key).contains(target)` 或等价精确成员检查，按 `(key,target)`/目标版本维度去重，不用全局 key 去重；回滚路径的新增扫描只影响 abort/rollback，不改变正常 INSERT/UPDATE/DELETE 热路径；`versions_created_by` 全表扫描为既有成本。
- 专家观察项（不在本任务范围）：`recovery.rs:1587-1596` Delete redo 既有 `find_key_by_row_id`+歧义 `delete` 路径（`redo_count==0`）不属 HashSet 还原模式，本次不改；若实现/验证中发现可复现的实质缺陷，按 M20/M23 报告 Issue 候选给 Recorder，不自行扩权修复。
- 顺序测试不得退化为概率性：`HashSet` 种子随进程/实例变化，不能以重复运行或改环境变量凑判定；必须在 `--lib` 测试中显式控制两种清理顺序（如私有 helper 接受有序 row_ids），并保留集成测试走真实库 API 的端到端覆盖。
- 既有偶发用例的判定：B01 重跑时旧 ISS109 缺陷已修，`explicit_tx_test::rollback_of_update_then_delete_restores_pre_update_version` 应稳定通过；不得把一次偶然通过当作修复证据（需确定性 `search_all` 断言测试同时 RED→GREEN）。
- 同键多行合法条目：二级索引同值多行与哈希派生碰撞 PK 同键多行是既有语义；去重必须按 `(key, row_id)`/目标版本维度而非全局 key，回归用例覆盖，避免把合法多行条目误删。
- Act 执行环境：只在本 worktree 改动；不触碰主仓库工作区、Lean change worktree/`formal/`、项目级产物/README/Issue；不新增依赖/脚本/`evidence/`；不运行无过滤全量或与其它 worktree 并发 cargo；M19 分批串行、每批 8–12 目标；B01 的 12 目标批次必须完整跑完并保留各目标计数。
- 停止条件：同一验证点连续失败 3 次或同一问题连续修复 3 次未解决按公共规则 › 停止条件复盘回报；出现范围外实质缺陷按 M20/M23 报告（由 experience-recorder 登记、plan 追加 Iteration），不自行扩权修复。

## Act Response

- Status: reported

### 实际改动

完成 T11（ISS109 回滚索引还原确定性与同根因收敛）：

- `src/transaction/manager.rs`
  - `abort_cleanup_versions`：仍合并 `tx_versions` 与 `versions_created_by` 的版本集合，按 `(page_id, slot_id)` 排序去重后逐表调用 `cleanup_table_versions`。
  - 新增 `cleanup_table_versions`（接受显式有序 `RowId` 序列的私有 helper，生产路径传排序去重后的收集结果，顺序单测可直接驱动 `[U,T]` / `[T,U]` / `[U,U,T]`），按 design D10 分四阶段执行：
    1. 修改任何头/索引前读全部事务版本头，经 `resolve_restore_target` 沿 `next_version` 跳过本事务创建版本与已中和（`create_tx_id == 0 && is_deleted()`）版本，遇到其它事务墓碑停止，取首个存活目标；汇总去重目标集合。
    2. 对每个事务版本逐索引类型清理指向它的条目：候选键取反向映射键与从版本自身 tuple 派生的键（`read_version_index_keys`），先 `search_all(key)` 确认含 `(key, row_id)`，PK 用 `delete_exact_rebalancing`，唯一/二级用 `delete_exact`；记录实际删除的键与对应目标供不可解码回退。
    3. 对每个去重目标经 `read_prev_index_keys` 从目标 tuple 一次派生 PK/唯一/二级键，用 `ensure_index_entry`（`search_all(key)` 已含目标则跳过）幂等插入；目标 tuple 不可反序列化（`Ok(None)`，`mvcc_abort_test` raw 夹具）时按阶段 2 记录的原反查键幂等回插。
    4. 全部索引清理/还原完成后统一对事务版本执行 `mark_aborted`（保留链指针）。
  - 新增私有 helper：`resolve_restore_target`、`derive_index_keys_from_tuple`、`read_version_index_keys`、`push_index_key_candidate`、`FallbackRestoreKeys`/`fallback_keys_for`、`ensure_index_entry`；删除被目标还原 helper 取代的 `restore_tombstone_index_entries`；`read_prev_index_keys` 改为复用 `derive_index_keys_from_tuple`（`Ok(None)` 回退语义不变，返回类型使用 `Result<Option<DerivedIndexKeys>>` 别名）。
  - 未修改 `IndexManager::insert/update/delete_exact*`、BTree 全局语义、`src/storage/btree/index_manager.rs`、执行器写路径（`update.rs`/`upsert.rs`/`delete.rs`/`insert.rs`）、WAL/页/文件/站点格式、恢复协议、隔离语义、写闸门、公开 API。
- `tests/explicit_tx_test.rs`：新增确定性集成回归（每用例经 `open_db()` 使用独立 TempDir）：`rollback_of_update_then_delete_restores_single_index_entries`、`rollback_of_update_update_then_delete_restores_single_index_entries`、`rollback_of_update_update_restores_single_index_entries`、`rollback_of_insert_update_removes_index_entries`、`rollback_of_insert_delete_removes_index_entries`、`rollback_of_insert_update_delete_removes_index_entries`、`rollback_of_pk_set_null_clears_unique_and_secondary_entries`、`rollback_of_keyless_row_insert_and_update_cleans_unique_and_secondary`、`rollback_of_rekey_update_then_delete_restores_old_key_entries`、`rollback_of_multi_row_rekey_swap_restores_both_rows`、`rollback_of_upsert_do_update_twice_restores_single_index_entries`、`rollback_of_update_delete_multi_row_single_tx_single_index_entries`、`rollback_of_update_delete_across_tables_restores_single_index_entries`、`failed_replace_statement_leaves_single_three_index_entries`、`rollback_of_replace_restores_single_three_index_entries`；8 个既有用例断言未改（该文件 21 → 36 用例）。
- `tests/commit_failure_test.rs`：按 Additional verification 新增 `commit_failure_local_cleanup_restores_single_update_delete_index_entries`（`abort_local_cleanup` 经同一清理路径；UPDATE→DELETE 提交失败本地清理后三索引各恰一条存活条目、崩溃重开只剩种子行且完整性干净）；既有 8 用例未改（8 → 9 用例）。
- `src/transaction/manager.rs` `#[cfg(test)]`：新增 `cleanup_table_versions_is_order_independent_for_update_delete_chain`，用真实 `TableManager`/`IndexManager`（PK + UNIQUE + 二级三棵树）构造 `S ← U ← T` 链，分别以 `[U,T]`、`[T,U]`、`[U,U,T]` 调用 helper，断言终态一致（三树各恰 1 条指向 S、无 U/T 条目、U/T header 均 `is_deleted` 且 `create_tx_id = 0`、S 仍可见且已提交）。
- 本 Cycle 文件（本 Act Response）。未修改 `tests/*.rs` 文件数（仍 205）；未创建 `evidence/`（Persisted Evidence: none）；未修改项目级产物、`formal/`、Lean worktree、主仓库工作区、Issue 条目或 README。

### 与计划的偏差

- 按 design D10 将 `restore_tombstone_index_entries` 替换为统一的「目标解析 + 逐索引精确清理 + 幂等目标还原」helper（`resolve_restore_target` / `cleanup_table_versions`），未保留旧 B 趟函数；`read_prev_index_keys` 保留并改为与目标派生共享 `derive_index_keys_from_tuple`。
- 清理候选键同时取反向映射键与事务版本自身 tuple 派生键（仍先用 `search_all` 确认 `(key, row_id)` 在位），以覆盖陈旧/缺失反向映射；清理仍只用精确原语，未引入新索引语义。
- 不可解码目标回退改为记录阶段 2 实际删除条目的原键再回插（与旧 A 趟回退终态一致，且不凭空回插未删除条目）；`tests/mvcc_abort_test.rs` 3 用例通过。
- 新增用例比 Cycle Test 列表多覆盖 INSERT→UPDATE→DELETE、REPLACE 三索引回滚、失败 REPLACE 三索引、跨表 UPDATE→DELETE 与提交失败本地清理路径；均在 T11 Required behavior / Additional verification 范围内，未扩展生产范围。
- 未遇到新的领域判断分叉，未再次触发 M24 专家咨询（沿用 design D10 已核对的 backend 结论）。

### 自检

- Gate 3 任务级 Review：需求覆盖 R9/S15 与 R8 兼容；先行测试为行为断言失败（非夹具未命中/无关编译错）；既有 `explicit_tx_test` / `commit_failure_test` 断言未改写；新增测试均为独立 TempDir + `--test-threads=1`，不以 sleep/重试/固定哈希种子判定；无计划外生产修改。
- Gate 4：T11 的 Test、Additional verification、不变量与 Forbidden 逐项核对通过；M13（async 路径不持 `std::sync::Mutex` 跨 `.await`、闭包内无 `.await`、BTree 写仍经 `IndexManager` 既有 `spawn_blocking`）、M19（分批串行、每批 8–12 目标、`--test-threads=1 < /dev/null`、无无过滤全量调用、未取全量锁）、M22（未新增 `eprintln!`/`println!` 直写，错误走 `Result`）保持；未新增依赖/身份证明机制/判定层/专用脚本/`evidence/`；未改项目级产物/README/`formal/`/Lean worktree/主仓库。
- 出现点分类核对（T11 Additional verification）：
  - 已复现（已修复并有回归）：① B 趟 + `restore_tombstone_index_entries` 三索引无条件 insert 与按 PK 反向映射分桶混淆 UPDATE 版本/墓碑（原 `manager.rs:623-639,787-796,888-950`）：旧代码 `rollback_of_update_then_delete_restores_pre_update_version` RED（`[[1,"a"],[1,"a"]]` vs 单行）、`--lib` 顺序测试 `[T,U]` RED（PK `search_all` 得 `[S,S]`）、`rollback_of_update_update_then_delete_...` 与跨表用例 RED（重复点查行）；② A 趟同事务多 UPDATE 的立即前驱/立即 `mark_aborted`：`rollback_of_update_update_restores_single_index_entries` RED（点查返回中间版本 `[1,20,200]` 与 S 两行）；③ UPSERT 双 `DO UPDATE` 经 `IndexManager::update` 残留旧反向映射：`rollback_of_upsert_do_update_twice_...` RED（点查返回 `[1,20,200]` 而非 S）；④ `INSERT→UPDATE` 无存活前驱：`rollback_of_insert_update_removes_index_entries` RED（PK 树残留 `(key5, R)`）；⑤ `UPDATE SET PK=NULL` 与 keyless 唯一/二级残留：`rollback_of_pk_set_null_...` RED（UNIQUE `search_all` 2 条）、`rollback_of_keyless_row_insert_and_update_...` RED（keyless INSERT 回滚后 unique 树仍有条目；同用例旧代码先在 insert 断言失败，keyless UPDATE 分支未独立到达 RED，但静态同根因——无 PK 映射落 B 桶且 B 趟只回插旧键不清 U 新键——修复后同一用例对 INSERT 与 UPDATE 两向三索引断言均通过）。
  - 待确认（动态未命中 RED，保留覆盖）：多行 rekey 交换（`rollback_of_multi_row_rekey_swap_restores_both_rows`）旧代码单次运行恰好全部断言通过（该小表同键条目顺序使歧义 `delete` 删到本事务版本，未观察到失败）；不将其计作已复现 RED，但统一清理已去除歧义 `delete` 并保留该确定性回归用例；rekey UPDATE→DELETE（`rollback_of_rekey_update_then_delete_...`）旧代码 RED 为重复点查行（ISS109 同形）。
  - 不适用（保持不动）：`commit_mark_versions`（只写提交头/清页可见性缓存，无索引插入）；`wal/recovery.rs::rebuild_pk_indexes`（空树重建、每链唯一存活版本、跨链 PK/UNIQUE 重复显式 `RedoFailed`）；`table_manager.rs` 的 `backfill_added_column_tree`/`alter_drop_column`/`gc_table`/`table_has_live_rows`/`max_data_page_tx_id`（`pointed`/`visited` 仅成员判定、页序 Vec、非回滚还原；失败回滚走 manager 清理已受本修复覆盖）；`create_index.rs::backfill_tree`（新树、`seen` 仅 slot 查重）；`data_scan`/`index_range_scan`（仅可见性/成员集合，无索引写入）；`insert`/`update`/`upsert` 正常写路径与 recovery redo（按语句/单 LSN 顺序，非无序还原；`IndexManager::update` 旧映射不清为既有放大器，本次仅清理侧以 `search_all` 确认在位 + 精确删除规避，不改其语义）。`recovery.rs:1587-1596` Delete redo 既有 `find_key_by_row_id` + 歧义 delete 观察项保持不动。
- 遗留 Minor：无；待确认动态修正（多行 rekey 交换未独立 RED、keyless UPDATE 与 INSERT 同用例旧 RED 停在 insert 断言）见上，均不构成 Acceptance gap。
- 既有 `rollback_of_update_then_delete_restores_pre_update_version` 断言未改写；旧代码本次 RED 套件运行中该用例失败（`[[1,"a"],[1,"a"]]` vs `[[1,"a"]]`），修复后在最终代码上连续独立运行 12 次全部通过（记录见「验证」）。

### 验证

环境：Linux x86_64；所有 cargo 调用均 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2` 且 `-- --test-threads=1 < /dev/null`，批次与单跑严格串行；不运行无过滤全量、不取仓库级全量锁（按 Cycle 声明，全量留 Iteration 004 / T10）。

- 先行 RED（修复前旧代码）：
  - `cargo test --lib transaction::manager::tests::cleanup_table_versions_is_order_independent_for_update_delete_chain -- --test-threads=1 < /dev/null` 退出 **101**：`order [1, 0]: PK search_all must point only at S`，`left: [S, S]`（`RowId{page_id:2,slot_id:0}` 两条）`right: [S]`；`[U,T]` 通过、`[T,U]` 失败。
  - `cargo test --test explicit_tx_test -- --test-threads=1 < /dev/null` 退出 **101**：`36 tests` 中 27 passed / 9 failed。失败用例与断言：`rollback_of_insert_update_removes_index_entries`（`PK tree must be empty`，残留 `key5 -> rid`）、`rollback_of_keyless_row_insert_and_update_cleans_unique_and_secondary`（`keyless insert rollback must clear unique index entries`）、`rollback_of_pk_set_null_clears_unique_and_secondary_entries`（UNIQUE `search_all` 2 条 `[U,S]`）、`rollback_of_rekey_update_then_delete_restores_old_key_entries`（旧主键点查两行）、`rollback_of_update_delete_across_tables_restores_single_index_entries`（PK `search_all` 2 条同 rid）、`rollback_of_update_then_delete_restores_pre_update_version`（`[[1,"a"],[1,"a"]]` vs 单行）、`rollback_of_update_then_delete_restores_single_index_entries`（本次 HashSet 顺序恰好通过，属同根因偶发）、`rollback_of_update_update_restores_single_index_entries`（点查 `[1,20,200]` + `[1,10,100]`）、`rollback_of_update_update_then_delete_restores_single_index_entries`（点查重复两行）、`rollback_of_upsert_do_update_twice_restores_single_index_entries`（点查 `[1,20,200]`）。`rollback_of_multi_row_rekey_swap_restores_both_rows`、`failed_replace_statement_leaves_single_three_index_entries`、`rollback_of_replace_restores_single_three_index_entries`、`insert_delete`/`insert_update_delete` 旧代码该次运行通过（记录见自检分类）。
  - `cargo test --test commit_failure_test commit_failure_local_cleanup_restores_single_update_delete_index_entries -- --test-threads=1 < /dev/null` 旧代码本次单跑恰好退出 0（同 ISS109 HashSet 顺序偶发，非确定性通过），共享修复后与 `--lib` 顺序测试 RED 一并收敛。
- 修复后 GREEN（最终代码）：
  - `cargo test --lib transaction::manager::tests::cleanup_table_versions_is_order_independent_for_update_delete_chain -- --test-threads=1 < /dev/null` 退出 0：1 passed / 0 failed / 0 ignored。
  - `cargo test --test explicit_tx_test -- --test-threads=1 < /dev/null` 退出 0：36 passed / 0 failed / 0 ignored。
  - `cargo test --test mvcc_abort_test -- --test-threads=1 < /dev/null` 退出 0：3 passed / 0 failed / 0 ignored（不可解码 raw 夹具回退保持）。
  - `cargo test --test commit_failure_test -- --test-threads=1 < /dev/null` 退出 0：9 passed / 0 failed / 0 ignored。
  - `cargo check --all-targets` 退出 0：仅既有告警（`.cargo/config` 弃用、未修改 `tests/caller_operation_test.rs` 的 `Write`/`Child` 未用导入、未修改 `tests/wal_pair_integrity_test.rs` 的 `open_ok` dead_code）；无新增告警。
- 稳定性判定（`explicit_tx_test::rollback_of_update_then_delete_restores_pre_update_version`）：同一最终代码连续执行 12 次独立进程 `cargo test --test explicit_tx_test rollback_of_update_then_delete_restores_pre_update_version -- --test-threads=1 < /dev/null`：RUN 1–12 均退出 0，每次均为 `1 passed; 0 failed; 0 ignored`（12/12 PASS；修复前同用例旧代码失败）。
- M19 受影响回归批（执行时 `ls tests/*.rs | wc -l` = 205；33 个受影响目标无重复、无缺失，文件数未变）：
  - B00（1 目标）：`cargo test --lib --bins -- --test-threads=1 < /dev/null` 退出 0：lib `642 passed; 0 failed; 1 ignored`，bins `0 passed; 0 failed; 0 ignored`。
  - B01（12 目标，原样重跑 MS70 Iteration 000 的 B02 恢复条件）：`cargo test --test group_commit_protocol_test --test group_recovery_test --test group_statement_matrix_test --test group_tx_session_test --test caller_operation_tx_test --test statement_cancellation_test --test explicit_tx_test --test default_isolation_test --test single_writer_guard_test --test cross_db_dml_test --test truncate_test --test insert_select_test -- --test-threads=1 < /dev/null` 退出 0：group_commit_protocol 10 + group_recovery 6 + group_statement_matrix 7 + group_tx_session 9 + caller_operation_tx 7 + statement_cancellation 9 + explicit_tx 36 + default_isolation 14 + single_writer_guard 18 + cross_db_dml 19 + truncate 7 + insert_select 12 = **154 passed / 0 failed / 0 ignored**（其中 `explicit_tx_test::rollback_of_update_then_delete_restores_pre_update_version` 通过；A3 的 B02 12 目标恢复条件满足）。
  - B02（12 目标）：`cargo test --test update_index_maintenance_test --test upsert_test --test mvcc_abort_test --test mvcc_tombstone_visibility_test --test dml_tombstone_abandon_window_test --test index_manager_test --test secondary_index_test --test non_int_primary_key_test --test non_int_unique_constraint_test --test composite_index_lifecycle_test --test commit_failure_test --test keyless_row_test -- --test-threads=1 < /dev/null` 退出 0：update_index_maintenance 11 + upsert 36 + mvcc_abort 3 + mvcc_tombstone_visibility 11 + dml_tombstone_abandon_window 3 + index_manager 3 + secondary_index 27 + non_int_primary_key 17 + non_int_unique_constraint 14 + composite_index_lifecycle 7 + commit_failure 9 + keyless_row 4 = **145 passed / 0 failed / 0 ignored**。
  - B03（9 目标）：`cargo test --test index_page_ownership_test --test key_type_conformance_test --test non_int_secondary_index_test --test string_secondary_index_test --test recovery_committed_tombstone_test --test recovery_unfinished_transaction_test --test mvcc_commit_test --test tx_statement_test --test keyless_eq_routing_test -- --test-threads=1 < /dev/null` 退出 0：index_page_ownership 6 + key_type_conformance 8 + non_int_secondary_index 5 + string_secondary_index 6 + recovery_committed_tombstone 25 + recovery_unfinished_transaction 8 + mvcc_commit 4 + tx_statement 21 + keyless_eq_routing 14 = **97 passed / 0 failed / 0 ignored**。
  - 合计 4 批退出码均 0、failed 均 0（lib 642 + 集成 154 + 145 + 97 = 1038 passed，1 ignored 为既有长期 ignored 用例）。未运行无过滤全量、未取仓库级全量锁。

### Experience Candidates

None（未发现新的可复用 Runbook 流程或范围外新 Issue 候选；`recovery.rs:1587-1596` 既有观察项仍按 Plan 记录不动）。

### 未解决问题

无阻塞项。静态待确认的两处动态判定边界已如实记录（多行 rekey 交换旧代码单跑未 RED；keyless UPDATE 与 INSERT 合并用例旧 RED 先停在 insert 断言），修复后均由确定性断言覆盖；若 Plan 要求逐分支独立旧代码 RED，可在 Review 中判定，不影响当前 A1/A2/A3 行为验证结论。

## Plan Review

- Review Result: accepted

**Findings**

- F1（T11 实现与 design D10 逐阶段核对通过）：独立阅读 `git show 4d57bf9 -- src/transaction/manager.rs` 的每个 hunk 与当前源码（`src/transaction/manager.rs` 的 `abort_cleanup_versions` / `cleanup_table_versions` / `resolve_restore_target` / `derive_index_keys_from_tuple` / `read_version_index_keys` / `FallbackRestoreKeys` / `ensure_index_entry` / `read_prev_index_keys` 与 `#[cfg(test)]` 新增用例），核对实现与 D10 四阶段一致：
  - 阶段 1（改头/索引前求目标）：`cleanup_table_versions` 先用 `read_version_header` 读取全部事务版本头，经 `resolve_restore_target` 沿 `next_version` 跳过 `create_tx_id == tx_id` 版本与已中和（`create_tx_id == 0 && is_deleted()`）版本、遇其它事务墓碑停止，取首个存活目标；`target_ids` 汇总去重后排序；此阶段不写任何头或索引。
  - 阶段 2（逐索引精确清理）：对每个事务版本，候选键取反向映射键（`find_key_by_row_id`）与版本自身 tuple 派生键（`read_version_index_keys` → `derive_index_keys_from_tuple` 复用 `extract_index_keys` 单一派生源）；PK/唯一/二级均先 `search_all(key)` 确认含 `(key, row_id)`，PK 用 `delete_exact_rebalancing`，唯一/二级用 `delete_exact`，不使用歧义 `delete`/`update`；`FallbackRestoreKeys` 仅记录实际删除的键与对应目标。
  - 阶段 3（目标幂等还原）：去重目标经 `read_prev_index_keys` 从目标 tuple 一次派生 PK/唯一/二级键，`ensure_index_entry` 先 `search_all(key).contains(&row_id)`，已含目标则跳过，否则 `insert`；按 `(key, row_id)`/目标版本维度去重，不按全局 key 去重（保留二级同值多行与哈希碰撞 PK 多行合法条目）；目标 tuple 不可解码（`Ok(None)`，`mvcc_abort_test` raw 夹具）时只回插阶段 2 实际记录的删除键，不凭空回插未删除条目。
  - 阶段 4（统一中和）：全部索引清理/还原完成后统一 `update_version_header_in_data_page(buffer_pool, row_id, header.mark_aborted(), &[])`（`mark_aborted` 保留 `next_version` 链指针）。
  - `abort_cleanup_versions` 合并 `tx_versions ⊕ versions_created_by` 后按 `(page_id, slot_id)` 排序去重再调用 `cleanup_table_versions`；`restore_tombstone_index_entries` 已删除且无孤儿调用；`read_prev_index_keys` 的 `DerivedIndexKeys` 别名与 `Ok(None)` 回退语义保持。Act Response「与计划的偏差」核对属实：删除旧 B 趟函数、候选键双来源、不可解码回退按实际删除键记录、新增用例均在 T11 Required behavior / Additional verification 范围内。
- F2（无新索引语义、公共面、格式或恢复协议变更）：`git show --stat 4d57bf9` 仅 4 个文件：`src/transaction/manager.rs`、`tests/explicit_tx_test.rs`、`tests/commit_failure_test.rs`、本 Cycle 文件。`src/storage/btree/index_manager.rs`、`src/storage/btree/` 全局语义、`src/executor/{update,upsert,delete,insert}.rs`、`src/wal/`、`src/storage/` 页/文件/站点格式、恢复协议、`Snapshot::is_visible`/隔离语义、写闸门与公开 API 均零改动；`manager.rs` 的修改仅限 `abort_cleanup_versions` + 私有 helper + `#[cfg(test)]` 新增测试，无新增依赖、无身份证明机制/判定层/专用脚本/`evidence/`。
- F3（既有断言未改写；新增测试合规）：`git diff --unified=0 68d4662 4d57bf9 -- tests/explicit_tx_test.rs tests/commit_failure_test.rs src/transaction/manager.rs` 在测试文件无任何删除行（仅新增导入/helper/用例），`manager.rs` 删除行仅旧清理实现/注释与被取代的 `restore_tombstone_index_entries`；测试计数 `explicit_tx_test` 21→36（+15）、`commit_failure_test` 8→9（+1）、`--lib` 新增 1 个顺序测试（642 passed + 1 ignored = 643 总数一致）。新增集成用例均经 `open_db()`/`fixture()` 各自独立 TempDir；`tests/*.rs` 仍为 205（未新增文件）；新测试无 `sleep`/重试/固定哈希种子判定（多行/跨表集合比较显式排序，顺序单测显式传 `[U,T]`/`[T,U]`/`[U,U,T]`）；既有 `rollback_of_update_then_delete_restores_pre_update_version` 断言逐字保留。
- F4（独立复核验证 — 本 Review 实跑，均 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`、单次/单目标或 12 目标批 `-- --test-threads=1 < /dev/null`、批间串行、未取全量锁）：
  - 单用例稳定性：`explicit_tx_test::rollback_of_update_then_delete_restores_pre_update_version` 连续 20 次独立进程 = **20/20 PASS**（每次 `1 passed; 0 failed; 0 ignored; 35 filtered out`，退出码 0）。叠加 Act 自报 12/12（同一最终树；沿用其覆盖未变结论）共 32/32 连续通过；修复前旧代码该用例在 Act RED 与 Plan 基线复现中失败（沿用 Iteration 000 Review 与 Act Response）。
  - B02 整批（Iteration 000 的 B02 = 本 Iteration B01，12 目标）：`cargo test --test group_commit_protocol_test --test group_recovery_test --test group_statement_matrix_test --test group_tx_session_test --test caller_operation_tx_test --test statement_cancellation_test --test explicit_tx_test --test default_isolation_test --test single_writer_guard_test --test cross_db_dml_test --test truncate_test --test insert_select_test -- --test-threads=1 < /dev/null` 退出 **0**：caller_operation_tx 7 + cross_db_dml 19 + default_isolation 14 + explicit_tx 36 + group_commit_protocol 10 + group_recovery 6 + group_statement_matrix 7 + group_tx_session 9 + insert_select 12 + single_writer_guard 18 + statement_cancellation 9 + truncate 7 = **154 passed / 0 failed / 0 ignored**（含目标用例所在 `explicit_tx_test` 36/36）；A3 恢复条件在最终代码（HEAD `4d57bf9`）满足。
  - `cargo check --all-targets` 退出 0：仅既有告警（未修改的 `tests/wal_pair_integrity_test.rs` `open_ok` dead_code、`tests/caller_operation_test.rs` `Write`/`Child` 未用导入）；无新增告警。
  - `--lib` 顺序测试 `transaction::manager::tests::cleanup_table_versions_is_order_independent_for_update_delete_chain`：退出 0，`1 passed; 0 failed; 0 ignored; 642 filtered out`（三序终态一致）。
  - `mvcc_abort_test`：退出 0，`3 passed; 0 failed; 0 ignored`（不可解码 raw 夹具回退保持）；`commit_failure_test`：退出 0，`9 passed; 0 failed; 0 ignored`（含新增提交失败本地清理三索引回归）。
  - 沿用 Act Response 的其余未失效结论：RED 阶段（`--lib` 顺序测试 `[T,U]` 重复 `[S,S]`；`explicit_tx_test` 27 passed/9 failed；`commit_failure_test` 新用例旧代码偶发单跑通过）与受影响批 B00 642/0/1 + bins 0/0/0、B02（索引面 12 目标）145/0/0、B03 97/0/0；覆盖未变化且本 Review 独立复核了其中关键目标与恢复条件批次。
- F5（出现点分类核对 — 分类诚实且同根因出现点已收敛）：
  - 多行 rekey 交换记为「待确认（动态未命中 RED，保留覆盖）」恰当：旧 A 趟歧义 `delete` 在该小表条目顺序下恰好命中本事务条目，旧代码单跑通过，不能计作已复现 RED；新代码用精确删除并按 `(key,row_id)` 还原，`rollback_of_multi_row_rekey_swap_restores_both_rows` 锁定两行三索引完整条目与旧键点查，已收敛。
  - keyless UPDATE 与 INSERT 同用例旧 RED 先停在 INSERT 断言属实：keyless INSERT 回滚旧 B 趟只插不删，确定性残留唯一/二级条目（同用例首个断言失败）；keyless UPDATE 属同函数同根因（旧 B 趟不清理指向 U 的唯一/二级条目，且 A 趟按 PK 反向映射分桶不覆盖 keyless），修复后同用例 INSERT 与 UPDATE 两向均断言唯一/旧二级条目恰一条、新值无残留、旧值仍占用，已收敛；Act 未把它记为独立动态 RED，未夸大证据。
  - 其余出现点（`commit_mark_versions`、`wal/recovery.rs::rebuild_pk_indexes`、`table_manager.rs` 重建/GC、`create_index.rs::backfill_tree`、扫描可见性集合、正常 INSERT/UPDATE/UPSERT/DELETE 写路径与 recovery redo）保持不动，核对不属「无序集合还原并重复插入」根因模式；`recovery.rs:1587-1596` Delete redo 既有 `find_key_by_row_id` + 歧义 `delete` 观察项不在本任务范围且无动态复现证据，维持原有观察项，不构成未收敛出现点或 Issue 候选。无范围外实质缺陷发现。
- F6（规范与范围）：M13（新代码无跨 `.await` 持 `std::sync::Mutex`、闭包内无 `.await`、BTree 写仍经 `IndexManager` 既有 `spawn_blocking`）；M19（Act 与本 Review 的所有 cargo 调用均 `--test-threads=1 < /dev/null`、逐目标/批内独立调用、批间串行、无无过滤全量、未取仓库级全量锁；`tests/*.rs` N=205 未变）；M22（diff 无新增 `println!`/`eprintln!` 直写，错误走 `Result`）；未改项目级产物、`formal/`、Issue 条目、Runbook、README、其它已交接 Cycle；工作区干净。
- Minor（非阻塞，记录不改）：(1) `resolve_restore_target` 返回 `Result<Option<RowId>>` 但内部对 `read_version_header` 错误 `break` 返回 `Ok(None)`——沿袭旧 `restore_tombstone_index_entries` 的容忍语义（`tests/mvcc_abort_test.rs` 等同型），未引入新行为差异；(2) `cleanup_table_versions` / `push_index_key_candidate` 对版本/候选键做 `Vec` 线性去重与包含检查——仅在回滚/中止路径且规模小，不影响正常写热路径；(3) `read_version_index_keys` 对已 `mark_aborted` 版本仍可读取原 tuple（`update_version_header_in_data_page` 只改头），但 `search_all` 在位确认与 `ensure_index_entry` 使重复清理保持幂等，已核对无重复删除/误插。

**Evidence**

- 提交与现场：worktree `/home/daivy/projects/RTsql-changes/2026-12-21-ms70-transaction-durability-cancellation`，分支 `changes/2026-12-21-ms70-transaction-durability-cancellation`，HEAD `4d57bf9`（`git show --stat 4d57bf9` 4 文件 +1886/-270），基点 `8b587c4`；`git status --short` 干净；`ls tests/*.rs | wc -l` = 205。
- 源码：`src/transaction/manager.rs`（`abort_cleanup_versions`、`cleanup_table_versions`、`resolve_restore_target`、`derive_index_keys_from_tuple`、`read_version_index_keys`、`push_index_key_candidate`、`FallbackRestoreKeys`/`fallback_keys_for`、`ensure_index_entry`、`read_prev_index_keys`、`#[cfg(test)]::cleanup_table_versions_is_order_independent_for_update_delete_chain`）；`tests/explicit_tx_test.rs` 新增 15 用例与 `tests/commit_failure_test.rs` 新增 1 用例；只读核对 `src/storage/btree/index_manager.rs`（`search_all`/`insert`/`delete_exact`/`delete_exact_rebalancing`/`find_key_by_row_id`）、`src/transaction/version_chain.rs::mark_aborted`、`src/storage/data_page.rs`、`src/wal/recovery.rs::extract_index_keys`、`src/executor/{update,delete,upsert,insert}.rs`。
- 独立运行结果（本 Review 实跑，按上文 F4 命令与约束）：20/20 单用例独立进程通过；B02/B01 12 目标批 154 passed / 0 failed / 0 ignored（退出 0）；`cargo check --all-targets` 退出 0（仅既有告警）；`--lib` 顺序测试 1/0/0；`mvcc_abort_test` 3/0/0；`commit_failure_test` 9/0/0。
- 沿用 Act Response 未失效结论：RED 证据（`--lib` `[T,U]` `[S,S]`、`explicit_tx_test` 9 failed、`commit_failure_test` 新用例旧代码偶发通过）、B00 lib 642/0/1 + bins 0/0/0、B02（索引面 12 目标）145/0/0、B03 97/0/0、单用例 12/12；Act Response 的 Gate 3/Gate 4 自检与出现点分类记录（F5 独立核对）。
- 文档与规范：design D10、tasks T11/Iteration 005、本 Cycle Plan Context（`ready`，Gate 2 PASS）与 Act Response；Iteration 000 最终接受关闭证据见 `iterations/000-durable-outcome-contract/000-initial.md` 的 Plan Review 追加记录；M13/M19/M20/M22/M23/M24。

**Follow-up Decision**

判 `accepted`：T11 实现与 design D10 四阶段一致，根因（HashSet 顺序重复还原/立即前驱/只按 PK 反向映射分桶/非 PK 索引残留）已修，同根因出现点分类核对已收敛；A1（R9/S15）、A2（R9 根因同型）、A3（R8 恢复条件 B02 12 目标在最终代码 154/0/0）均满足，无阻塞项与 Acceptance Gap。Minor 项不阻塞 Acceptance，记录不改。无需当前 Cycle 修复、无需 rework/replan、无需新专家咨询（未出现新的领域判断分叉，沿用 D10 已核对的 M24 backend 结论）。本次 Review 与后续 Iteration 001 展开在 change 分支提交。

**Next Cycle**

None

**Next Iteration**

`.agents/changes/2026-12-21-ms70-transaction-durability-cancellation/iterations/001-buffer-pool-cancel-safety/000-initial.md`（Iteration 005 accepted 后按 Iteration Map 展开，Gate 2 PASS / ready）
