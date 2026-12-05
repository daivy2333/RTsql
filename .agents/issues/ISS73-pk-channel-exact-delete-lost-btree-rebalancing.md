# PK 通道精确删除沿用二级通道「不重平衡」契约丢失 B-Tree 欠载合并与页释放（T15 引入回归，全量回归 B08 三次同点失败暴露）

- Status: closed
- Filed: 2026-12-05
- Source: change `2026-12-04-ms66-non-int-key-encoding` Iteration 005 Cycle 000 Act Response（Issue 候选 1，阻塞交接）与 Plan Review（rework-required，归因闭合）；Recorder 处置清单终态第 1 项（`iterations/005-wrap-up/002-rework.md` Plan Review）。登记与关闭按用户指令由 experience-recorder 执行（本 Cycle 只承载修复、登记归 Recorder 的交接约定见各 Cycle 产物）。
- Environment: Linux x86_64（WSL2，内核 6.18.40.1-microsoft-standard-WSL2）；rustc 1.99.1、cargo 1.99.1；全部测试串行 `--test-threads=1`。证据 revision：缺陷引入 `bd87561`（Iteration 001 T15，change 分支），暴露现场 `e643206`（Iteration 005 Cycle 000 blocked），修复 `e0397c7`（Iteration 005 Cycle 001）——三者均已随收尾合并 `4e82aaf` 进入 master 历史。正文文件：行号为 change 产物记录时点（历史现场）。

## 缺陷描述

预期（master 基线行为，`87434ec`）：经 SQL 入口删除 PK 索引条目使树欠载时，沿用重平衡行为——兄弟富余再分配，否则 `merge_leaves` 合并；被合并页由产出方恰一次释放并恰一次完成标记（IPO R1/R2），根收缩经 IndexManager 发布序（暂停点 → 新根发布 → `sync_root_to_catalog` → `complete_free_release(&[old_root], &anchors)`）同步目录锚。

实际（`bd87561` 引入、`e0397c7` 修复前）：Iteration 001 T15/D7 为消除哈希碰撞下的歧义删除，把 PK 通道四个调用点从重平衡 `delete` 切到非重平衡 `delete_exact`——`src/executor/delete.rs:292`（DELETE 条目清理）、`src/executor/update.rs:207`（`reindex_pk_entry` exact 臂）、`src/executor/upsert.rs:926`（UPSERT 冲突清理 values 臂）、`src/storage/data/table_manager.rs:2164`（放弃回收）。`BTree::delete_exact` 沿用 MS21 为二级/唯一通道设定的「不重平衡、不改根」契约（删槽后恒 `Ok(None)`，时点 `btree.rs:1287`；`index_manager.rs:557` 契约注释），PK 树欠载叶不合并不再分配、根不收缩、无 `pending_frees` 入队、无释放完成标记。行级语义（affected rows、`KeyNotFound` 面、条目与反向映射维护）逐字节不变；后果限于空间回收通道经四个 PK 写口整体失效。

复现（确定性）：`cargo test --test index_page_ownership_test merged_index_page_enters_the_allocatable_set_once -- --test-threads=1`——200 行种子（4×50 叶）单事务删 150 行后 `release_completion_limit()` 保持 0，「至少释放一个合并页」断言失败；分支上三次独立运行同点失败（B08 首跑 / 单测隔离复核 / 整批复核），master 同命令 GREEN（1 passed，0.07s）——缺陷由本 change 引入，非 master 先在回归。

位置：`src/storage/btree/btree.rs::BTree::delete_exact`（删槽恒 `Ok(None)`）与上列四个调用点；对照 `BTree::delete`（`btree.rs:453` 起）与 `IndexManager::delete`（`index_manager.rs:502-546`）的既有重平衡与发布序。

## 影响

- 当前（缺陷在案期间）：全量回归 B08 确定性失败，A-T14（全量每批 0 failed）未满足，change 收尾被阻塞；DELETE/UPDATE rekey/UPSERT 冲突清理/放弃回收四口的索引空间回收失效（删 150/200 行后 4 叶树欠载不合并不释放）。读取正确性与数据可见性不受影响。
- 潜在（Inferred，未爆发）：长生命周期库经这四口删除后索引页只占不收，空间膨胀提前触发分配压力。

## 事件记录

- 时间线（Confirmed，来源：change 产物，2026-12-05）：Iteration 005 Cycle 000 全量回归 B08 首跑失败 → 单测隔离复核失败 → 整批复核同点失败，三次同点确定性复现，Act 阻塞交接（`e643206`）；Plan 归因实测：master 同命令 GREEN、测试文件自 MS42（`8333458`）未改（`git diff master HEAD -- tests/index_page_ownership_test.rs` 为空）、「master 先在回归」（MS55 `c421b4a`）假设证伪，缺陷由本 change `bd87561` 引入。同日 rework Cycle 001 以 T14-R1 修复（`e0397c7`），Review accepted（`8896286`），T14-R2 全量续跑收口（新跑 1953 passed / 0 failed / 1 ignored，覆盖对账 0/0/0）。
- 触发与根因：Confirmed——碰撞正确性动机成立，但原语选择沿用了为二级/唯一通道设定的非重平衡契约；Plan 遗漏两面在案（Iteration 001 受影响回归集未含 `index_page_ownership_test`；收口 Iteration 声明 `src/` 零改动时未复查已交付面的此交互）。
- 检测与恢复：检测 = 全量档验证（A-T14）；恢复 = design D12 新原语家族（见处置），First test RED→GREEN 闭合，无数据损坏、无人工介入恢复。

## 处置

- 2026-12-05 closed，fixed → change `2026-12-04-ms66-non-int-key-encoding`：修复 = Iteration 005 Cycle 001 repair item T14-R1（design D12）——新增 `BTree::delete_exact_rebalancing` 私有家族与公开入口（叶臂槽级语义与既有 `delete_exact` 逐字节同构：`find_all_matches` + rid 精确匹配 + `delete_slot`，缺失 `KeyNotFound`；欠载检查 `< MIN_KEYS` 复用 `handle_leaf_underflow`；内层沿 `equality_candidate_children_indexed` 候选子树下探、父链沿实际下探路径传递；合并传播与根收缩同构 `delete`）与 `IndexManager::delete_exact_rebalancing`（镜像 `delete()` 发布序）；四个 PK 调用点切换。提交 `e0397c7`，Review accepted `8896286`（重点①②③独立读码核对）。
- 核验（2026-12-05，master `4e82aaf`）：`git log` 确认 `e0397c7`/`8896286`/`e643206` 在 master 历史在案；`delete_exact_rebalancing` 全仓实调用恰五点（本条四点 + 同族残留补齐点，见相邻条目 ISS75）。验证结论沿用 change 产物（合并后覆盖未变化，不重跑）：First test RED（分支三次同点实测）→ GREEN（1 passed，0.24s）；IPO 两文件 + stack_overflow 全绿；lib 612 passed / 0 failed / 1 ignored；定向集 130/0；全量 B00/B08–B17 新跑 1953/0/1、对账 0/0/0。
- 相邻条目（同族残留，非重复）：ISS75——第五调用点 `update.rs` 键位 NULL exact 臂在 T15 与本条修复清单中均被遗漏，由 Cycle 002 T14-R3 补齐修复。

## 证据

- 归因与阻塞现场：change `iterations/005-wrap-up/000-initial.md` Act Response（阻塞交接、批次表）与 Plan Review（Findings 1–3）。目录已退出主分支，全文取回：`git show cb4d7eb:.agents/changes/2026-12-04-ms66-non-int-key-encoding/iterations/005-wrap-up/000-initial.md`（`cb4d7eb` = 删除提交 `d0fb35f` 的父，合并提交 `4e82aaf` 第二父，下同）。
- 修复与收口：同法取 `iterations/005-wrap-up/001-rework.md`（T14-R1/T14-R2 Task Definition、Act Response、Plan Review accepted Findings 1–2）；design D12 方案与被替代方案：`git show cb4d7eb:.agents/changes/2026-12-04-ms66-non-int-key-encoding/design.md`。
- 锁定测试：`tests/index_page_ownership_test.rs::merged_index_page_enters_the_allocatable_set_once`（master 在案；RED→GREEN 全程测试文件零改动）。
- 提交链：`bd87561`（引入）→ `e643206`（blocked 现场）→ `e0397c7`（修复）→ `8896286`（Review accepted）→ `d0fb35f`/`4e82aaf`（收尾合回 master）。
