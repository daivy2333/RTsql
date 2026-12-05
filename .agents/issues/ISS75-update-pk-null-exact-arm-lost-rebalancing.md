# update.rs 键位 NULL exact 臂（第五 PK 调用点，T15 切换清单遗漏）保持非重平衡 `delete_exact`——欠载不合并不释放（D12 缺陷家族残留）

- Status: closed
- Filed: 2026-12-05
- Source: change `2026-12-04-ms66-non-int-key-encoding` Iteration 005 Cycle 001 Plan Review Findings 3（裁定「非阻塞的实质性残留」）与 Recorder 处置清单第 4 项（`iterations/005-wrap-up/001-rework.md`）；终态清单第 4 项（`iterations/005-wrap-up/002-rework.md` Plan Review，`8edf88a`）。登记与关闭按用户指令由 experience-recorder 执行。
- Environment: Linux x86_64（WSL2，内核 6.18.40.1-microsoft-standard-WSL2）；rustc 1.99.1、cargo 1.99.1；测试串行 `--test-threads=1`。证据 revision：缺陷引入 `bd87561`（Iteration 001 T15），归因裁定 `8896286`（Cycle 001 Review），修复 `42e0296`（Cycle 002 T14-R3）——均已随收尾合并 `4e82aaf` 进入 master。正文文件：行号为 change 产物记录时点（历史现场）。

## 缺陷描述

预期（design D12 补齐段）：PK 通道全部调用点的精确删除获得欠载重平衡——UPDATE 将 PK 列赋 NULL 且 exact 定位时，经该臂删除的条目与 DELETE/UPSERT/放弃回收四调用点行为一致：欠载叶恢复合并释放（IPO R1/R2 经该臂经真实 SQL 入口成立）。

实际（`42e0296` 修复前）：`src/executor/update.rs:546-550` `update_row_at` 键位 NULL 分支的 exact 臂保持非重平衡 `delete_exact(key, old_row_id)`——T15（`bd87561`）切换时该臂是 PK 通道收窄的第五个调用点，Cycle 001 T14-R1（`e0397c7`）的四点修复清单也未含它（偏差归因：Plan 遗漏，两轮根因清单不完整；Cycle 001 Review 独立读码发现，`git show bd87561` 证实切换前该臂为重平衡 `delete`）。相对 master 该臂失去欠载合并与页释放；行级语义正确（exact 定位下 `(key, old_row_id)` 条目必在位，`KeyNotFound` 面不变），读取正确性与数据可见性不受影响。

可达性：`UPDATE t SET id = NULL WHERE id = …` 形态经 `tests/gc_test.rs` 五处既有用例（时点 `:490`、`:564`、`:633`、`:693`、`:728`）证明行级可达——PRIMARY KEY 不派生列级 NOT NULL，NOT NULL 门不拦截、PK 键位门对 NULL 放行；显式 PK 表同样可达。

位置：`src/executor/update.rs::UpdateExecutor::update_row_at` 键位 NULL 分支 exact 臂（时点 `:546-550`，修复后在 master 为 `:546-553`）。

## 影响

- 当前：None——非阻塞残留；触发条件窄（键位 NULL 赋值 + exact 定位两路：单行 probe 形态 / 全表枚举），后果限于该窄路径空间回收延迟，后续相邻删除仍可经既有重平衡通道回收。
- 潜在（Inferred）：该路径高频使用的库空间回收延迟累积（ISS73 缺陷家族的同型后果，范围限此一臂）。

## 事件记录

None。Cycle 001 Plan Review 独立读码发现（Findings 3），未引发故障、未造成测试失败；按用户 goal 指令并入 Cycle 002（repair item T14-R3）修复。

## 处置

- 2026-12-05 closed，fixed → change `2026-12-04-ms66-non-int-key-encoding`：修复 = Iteration 005 Cycle 002 repair item T14-R3（design D12 补齐段）——exact 臂 `delete_exact(key, old_row_id)` → `delete_exact_rebalancing(key, old_row_id)`（+2 行相邻注释点名，对齐四调用点先例句式），非 exact 臂 `delete(key)`、门序/错误面/affected rows/唯一二级维护区零触碰；五个 PK 调用点全部收拢到 D12 原语（全仓 grep 盘点证实）。提交 `42e0296`，Review accepted `8edf88a`（核对①–④）。
- 核验（2026-12-05，master `4e82aaf`）：`git log` 确认 `42e0296`/`8edf88a` 在 master 历史；锁定测试 `update_pk_null_exact_arm_releases_the_merged_page` 在场。验证结论沿用 change 产物（合并后覆盖未变化，不重跑）：First test RED（panic 于目标断言本体 `tests/index_page_ownership_test.rs:332:5`「the update must have released at least one merged page」，150 条 UPDATE-NULL 后标记保持 0，确定性）→ GREEN（1 passed，0.13s）；IPO 全文件 6 passed + stack_overflow 1 passed；lib 612/0/1；定向集 64/0（update_index_maintenance 28 + gc 12 + full_table_dml 13 + constraint_enforcement 11）零翻转。
- 相邻条目（同族主缺陷，非重复）：ISS73——PK 通道四调用点整体丢失重平衡（B08 三次失败暴露），本条为其修复后的第五调用点残留。

## 证据

- 归因与裁定：change `iterations/005-wrap-up/001-rework.md` Act Response「观察项」（`update.rs:548` 保持项透明报告）与 Plan Review Findings 3。目录已退出主分支，全文取回：`git show cb4d7eb:.agents/changes/2026-12-04-ms66-non-int-key-encoding/iterations/005-wrap-up/001-rework.md`（`cb4d7eb` = 删除提交 `d0fb35f` 的父，合并提交 `4e82aaf` 第二父，下同）。
- 修复与收口：同法取 `iterations/005-wrap-up/002-rework.md`（Plan Context Investigation Facts、T14-R3 Task Definition、Act Response、Plan Review accepted 核对①②③）。
- 锁定测试：`tests/index_page_ownership_test.rs::update_pk_null_exact_arm_releases_the_merged_page`（master 在案；IPO R1/R2 断言链经真实 SQL 入口）。
