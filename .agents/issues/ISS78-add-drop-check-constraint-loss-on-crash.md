# ALTER TABLE ADD/DROP CONSTRAINT CHECK 经无刷盘通道只留脏页——语句成功后 checkpoint 前崩溃，已提交约束静默丢失

- Status: closed
- Filed: 2026-12-06
- Source: change `2026-12-05-ms65-table-definition-evolution` Iteration 002 Cycle 000 Act Response Experience Candidates（态 B 夹具首版实测）与 Iteration 000 rework Cycle（001-rework）Plan Review 定性（Iter000 既有 Acceptance R4 未满足项）；收尾处置清单第 3 项（`iterations/005-closing/000-initial.md`）。登记与关闭按用户指令由 experience-recorder 执行。
- Environment: Linux x86_64（WSL2，内核 6.18.40.1-microsoft-standard-WSL2）；rustc 1.99.1、cargo 1.99.1；测试串行 `--test-threads=1`。证据 revision：缺陷在 change Iter000 Cycle000 交付面在案（`alter_add_check`/`alter_drop_check` 为本 change 新通道，master 先前无 ADD/DROP CONSTRAINT 语句）；修复 `7b605ee`——已随收尾合并 `b20371e` 进入 master。正文行号为 change 产物记录时点（历史现场）。

## 缺陷描述

预期（R4「约束增删在语句边界持久」，D19 定义的既有 DDL 提交点刷盘纪律语义）：`ALTER TABLE ADD/DROP CONSTRAINT … CHECK` 语句成功返回后即崩溃持久——与 create_table / ADD COLUMN（`update_table_column_count_ddl`）/ 窄化发布 / CREATE INDEX（`append_secondary_index`）的先例族一致；重开保持约束增删效果。

实际（`7b605ee` 修复前）：`src/storage/data/table_manager.rs::alter_add_check`（时点 `:2049`）与 `::alter_drop_check`（时点 `:2151`）调 `Catalog::update_table_checks`（`catalog.rs:967`，返回变更页无刷盘）——两处返回值丢弃、无任何刷盘；语句提交 = 内存 `TableMeta` 换入 + outcome `Ok`，约束节只存脏页 ⇒ checkpoint 前（close 前崩溃、WAL 落盘脏页丢失）重开，已提交的约束增删静默丢失。先例族四入口全部提交点刷盘，两 alter 方法是唯一无提交点的目录 DDL。

复现（确定性，态 B 夹具）：ADD CONSTRAINT 成功 → `crash()`（`wal_buffer.shutdown()` + drop 不 close）→ 重开 → 违反 INSERT 通过（约束丢失）。

## 影响

- 当前（master 终态）：None——已修复。
- 在案期间：崩溃窗口内已提交语句的完整效果丢失（违反 INSERT 通过 / 被移除约束回魂拒绝）——超出「失败零副作用」「不留半状态」任何可接受语义；依赖约束一致性的库在崩溃后约束面与数据面不一致。
- 潜在（Inferred）：生产崩溃后约束静默失效，无错误面提示。

## 事件记录

None。开发期发现并修复：态 B 夹具首版实测观察到约束丢失（Iteration 002 Cycle 000 Act Response Experience Candidates 报告，2026-12-06）→ Iter000 rework Plan Review 定性为本 Iteration 既有 Acceptance（R4）的未满足项（非超出验收边界的新缺陷——先例族四入口全部提交点刷盘、D2 明载 catalog-first 纪律含提交点刷盘、丢失的是已提交语句的完整效果）→ rework Cycle T3-R1 修复。未爆发于交付。

## 处置

- 2026-12-06 closed，fixed → change `2026-12-05-ms65-table-definition-evolution`：修复 = Iter000 rework repair item T3-R1（design D19）——`Catalog::update_table_checks_ddl` 新公共包装（`update_field_in_chain` 同型更新 + 语句提交点有序刷盘一体：先取 `prev_tail`，提交页集合 = 更新返回页 +（新副本落新分配页时的）前尾页链接字节，`flush_commit_point` 其余脏页先、提交页最后——`insert_table` 同判据）；`alter_add_check`（`:2061`）与 `alter_drop_check`（`:2165`）主路径改调包装，失败补偿臂/outcome-closed 回退臂/窄化等待/换入面逐字节不变（补偿仍走非刷盘 `update_table_checks`——「补偿不成为新失败源」纪律）；`update_table_checks` 本体与其余 7 消费面零改动。提交 `7b605ee`，Iter000 rework Review Result accepted。
- 核验（2026-12-06，master `b20371e`）：`git log` 确认 `7b605ee` 在 master 历史；锁定测试 `tests/alter_constraint_evolution_test.rs::alter_add_check_persists_across_crash_before_checkpoint` 与 `::alter_drop_check_persists_across_crash_before_checkpoint` 在场。验证结论沿用 change 产物（合并后覆盖未变化，不重跑）：RED（实现前 6 passed / 2 failed——ADD 用例败于 `expected error containing "adult", got Ok(AffectedRows(1))` = 约束丢失；DROP 用例败于移除丢失约束回魂 `Err 23514 'tight' violated`，两点与预测观察点逐字一致）→ GREEN（8 passed / 0 failed）+ 回归五批串行 0 failed + lib 617 全绿。
- 相邻条目（同通道后续缺陷）：ISS80——本修复通道 `update_table_checks_ddl` 的变长形态属 catalog 提交点两相刷盘 torn-flush 暴露家族（其 Review Issue 候选即 ISS80 的登记来源；本修复严格改进该路径排序，非回归——旧无刷盘行为经 eviction/checkpoint 任意序落盘暴露更差）。

## 证据

- 定性与修复：change `iterations/000-check-constraint-evolution/001-rework.md`（Plan Context Background 定性、Investigation Facts 缺口现场与刷盘先例族、T3-R1 Task Definition、Act Response、Plan Review 五项核对）。目录已退出主分支，全文取回：`git show 7e8563e:.agents/changes/2026-12-05-ms65-table-definition-evolution/iterations/000-check-constraint-evolution/001-rework.md`（`7e8563e` = 收尾同步提交，删除提交 `e8242fe` 的父，收尾合并 `b20371e` 的第二父链，下同）。
- 收尾处置清单：同法取 `iterations/005-closing/000-initial.md`。
- 锁定测试：`tests/alter_constraint_evolution_test.rs` 两崩溃边界用例（master 在案；基线探针 close 落盘 → 语句成功 → 崩溃 → 重开断言 23514 点名 / 移除保持 / survivor 照常 / 行数零副作用，真实入口无判定层）。
