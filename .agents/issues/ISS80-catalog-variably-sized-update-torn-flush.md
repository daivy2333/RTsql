# 目录变长更新提交点两相刷盘 torn-flush——两相之间崩溃使旧副本持久删除而新副本未落盘，表定义整体丢失（家族性，四个变长提交点位）

- Status: closed
- Filed: 2026-12-06
- Source: change `2026-12-05-ms65-table-definition-evolution` Iteration 000 rework Cycle Plan Review Issue 候选（2026-12-06 新发现，M-a 措辞修正后定性；`b545e30` Review 同点定性在案）与 Iteration 003 Review F-3（新通道 `add_column_commit_ddl` 家族成员复核）；经用户指令并入 Iteration 004（T17，design D20）；收尾处置清单第 5 项（`iterations/005-closing/000-initial.md`）。登记与关闭按用户指令由 experience-recorder 执行。
- Environment: Linux x86_64（WSL2，内核 6.18.40.1-microsoft-standard-WSL2）；rustc 1.99.1、cargo 1.99.1；测试串行 `--test-threads=1`。证据 revision：缺陷属 MS63/MS21 既有交付面先在（`append_secondary_index` MS21、`publish_narrowed_table_row` 既有）+ 本 change 新通道（`update_table_checks_ddl`、`add_column_commit_ddl`）扩大家族成员；修复 `03af043`——已随收尾合并 `b20371e` 进入 master。正文行号为 change 产物记录时点（历史现场）。

## 缺陷描述

预期（`flush_commit_point` doc 语义，`catalog.rs:384-389` 时点）：提交点刷盘后目录行「要么 absent（语句视同未发生），要么 fully consistent」——任意中途崩溃后重开，目标表行要么保持语句前状态、要么保持语句后状态。

实际（`03af043` 修复前）：`update_field_in_chain` 变长形态（`catalog.rs:1802-1898` 时点）= `append_to_chain`（链尾新副本落新页时停留缓存为脏页）+ `delete_named_copies_except`（旧副本删除脏页）——删除页属 `flush_commit_point` 两相（相 1 `flush_all_except` 其余脏页 → 相 2 `flush_pages` 提交页）的相 1「其余脏页」。进程恰在两相之间崩溃 ⇒ 旧副本删除已持久、新副本页与前尾链接字节未落盘 ⇒ 重开 `scan_tables` 同名零副本（`collapse_newest_same_name` 无折叠对象）⇒ 表定义整体丢失。doc「absent = 视同未发生」在 update 形态不符（absent ≠ 未发生——旧态已破坏）。

家族提交点调用位（六位，`94c2813` 现场；四个变长可能位为暴露位）：`append_secondary_index`（`:1216`，MS21 既有——大表行上 CREATE INDEX）、`publish_narrowed_table_row`（`:801`，窄化发布行变长形态）、`update_table_checks_ddl`（`:1290`，CHECK 文本追加/移除——ISS78 修复通道）、`add_column_commit_ddl`（`:628-633`，带约束加列——Iter003 Review F-3 记录的新家族成员，丢失面 = 整个表行）；`insert_table`（`:380` 纯追加）与 `update_table_column_count_ddl`（`:571` 就地形态）无暴露。

复现（确定性，跨页构造 + 暂停点）：SQL 侧撑过 `__tables` 链页 0（177 张填充表 + 长 PK 名，锚断言尾页 ≠ 页 0 且 free < 64）→ 布防 `CatalogCommitFlushGate` 停住 `ALTER TABLE t ADD CONSTRAINT … CHECK` 于两相之间 → 中点崩溃 → 重开 `table 't' vanished from the catalog (the stale-copy deletion reached disk while the new copy did not)`。

## 影响

- 当前（master 终态）：None——已修复。
- 在案期间：崩溃窗口内表定义整体丢失（表与全部约束/索引/列定义消失，数据页失去目录权威）；家族四口（CREATE INDEX、窄化发布、CHECK 演进、带约束加列）同窗。
- 潜在（Inferred）：生产崩溃后整表不可见，属最重级持久化缺口。

## 事件记录

- 时间线（Confirmed，来源：change 产物，2026-12-06）：Iter000 rework Plan Review 新发现（T3-R1 刷盘修复使该通道进入两相序，其 Review 独立读码暴露家族性窗口；M-a 修正 Act 措辞「折叠语义收敛」不覆盖 torn-flush 形态）→ 同日 `b545e30` Review 定性 + 用户指令「把发现的那个iss纳入规划解决」并入 Iter004（T17）→ Iter003 Review F-3 复核新通道 `add_column_commit_ddl` 为家族成员 → First test RED（表定义丢失消息逐字复现）→ T17 修复 GREEN。
- 触发与根因：Confirmed——变长更新的删除页被归入相 1「其余脏页」，两相序对 update 形态不成立；跨页形态（删除页 ≠ 提交页）为暴露前提（同页形态删除页本就在提交集内，首轮 RED 夹具构造同页不触发恰为该前提的反面见证）。
- 检测与恢复：检测 = 受控暂停点夹具（真实 SQL 入口）；恢复 = D20 删除页后置提交序修复，RED→GREEN 闭合，无数据损坏扩散、无人工介入恢复。

## 处置

- 2026-12-06 closed，fixed → change `2026-12-05-ms65-table-definition-evolution`：修复 = Iter004 T17（design D20「提交页前置、删除页殿后」）——`delete_named_copies_except` 返回修改页清单；`update_field_in_chain` 薄 wrapper 原签名保留 + 实现体移入 `update_field_in_chain_tracked`（21 处非提交点消费位零适配）；`assemble_commit_flush_sequence` 组装单次有序序列（提交页前置〔prev_tail 判据原样〕、删除页殿后去交集〔交集页归提交段〕）；五个提交点位改走 tracked + 组装（`insert_table` 零改动确认位）；`flush_commit_point` 本体签名与两相语义零改动（相 1 排除集 = 提交集 ∪ 删除页 ⇒ 两相间崩溃旧态完整；相 2 删除页殿后 ⇒ 中途态磁盘双副本折叠取一）；新增 `src/storage/catalog_commit_flush_window.rs` 受控暂停点（全局单槽门，一次消费，不携带运行身份）。六调用位家族同步面完成（四个变长位修订 + 列数载体签名随动 + insert_table 零改动确认）。提交 `03af043`，Iter004 Review Result accepted。
- 家族边界留档（Iter004 Review F-1，非阻塞）：`publish_narrowed_table_row`/`append_secondary_index` 两站（未跟踪 prev_tail）在「旧副本不在尾页 ∧ 尾页满分配新页」子 case 的两相之间中途态存在 dangling link 至零页——独立读码核实可观察结果仍为「语句视同未发生」（旧副本页先于零页被扫描命中、零页解析为空终止页、后续追加安全），D20 可观察不变式在全家族成立；字节级机制叙事仅两 tracked 站逐字成立，留档供后续家族面参考。
- 核验（2026-12-06，master `b20371e`）：`git log` 确认 `03af043` 在 master 历史；`assemble_commit_flush_sequence`/`catalog_commit_flush_window` 符号在场（`src/storage/catalog.rs:411`、`src/storage/mod.rs`）。锁定测试 `tests/ddl_layout_publication_test.rs::variably_sized_catalog_update_crash_midpoint_keeps_table_row` 在场。验证结论沿用 change 产物（合并后覆盖未变化，不重跑）：RED（表定义丢失）→ GREEN（重开 t 存续：可查询 + 列形状 + 约束面语句前/后自洽态，判据不依赖折叠方向）+ `ddl_layout_publication_test` 19 passed + 批 A 48（含 ISS78 崩溃两向与 003 新通道回归）+ 批 B 50 + cli 162 + lib 617 全 0 failed。
- 相邻条目：ISS78——`update_table_checks_ddl` 通道的引入修复（本缺陷家族成员之一的载体）；其崩溃两向测试构成本修复的回归集。
- 配套 Runbook：`.agents/runbooks/catalog-commit-flush-midpoint-crash.md`（本缺陷 RED/GREEN 夹具配方的可复用形态）。

## 证据

- 归因与修复：change `iterations/004-torn-flush-fix/000-initial.md`（Investigation Facts 机制本体/两相序/六调用位/折叠收敛、First test、Act Response 偏差 1 与 Experience Candidates、Plan Review F-1/F-3/F-4）。目录已退出主分支，全文取回：`git show 7e8563e:.agents/changes/2026-12-05-ms65-table-definition-evolution/iterations/004-torn-flush-fix/000-initial.md`（`7e8563e` = 收尾同步提交，删除提交 `e8242fe` 的父，收尾合并 `b20371e` 的第二父链，下同）。
- 家族成员复核与新通道关联：同法取 `iterations/003-add-column-constraints/000-initial.md`（Plan Review 最终块 F-3）、`iterations/000-check-constraint-evolution/001-rework.md`（Plan Review Issue 候选段与 M-a）。
- 收尾处置清单：同法取 `iterations/005-closing/000-initial.md`。
- 锁定测试：`tests/ddl_layout_publication_test.rs::variably_sized_catalog_update_crash_midpoint_keeps_table_row`（master 在案；暂停点 + 一次性 IoFailPoint + 重试重开 + 存续断言，真实入口无判定层）。
