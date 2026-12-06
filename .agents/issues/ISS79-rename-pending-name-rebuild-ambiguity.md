# 已提交改名意图存续期内同名重建表/视图无守卫——恢复收敛与 checkpoint 发布按名不可消歧，重建对象被错改写、redo 数据落错表

- Status: closed
- Filed: 2026-12-06
- Source: change `2026-12-05-ms65-table-definition-evolution` Iteration 002 Cycle 000 Plan Review 独立读码静态推导发现（design D18，Plan 遗漏——BDD 组合路径缺口）与 rework Cycle（001-rework）；收尾处置清单第 4 项（`iterations/005-closing/000-initial.md`）。登记与关闭按用户指令由 experience-recorder 执行。
- Environment: Linux x86_64（WSL2，内核 6.18.40.1-microsoft-standard-WSL2）；rustc 1.99.1、cargo 1.99.1；测试串行 `--test-threads=1`。证据 revision：缺陷面在 change Iter002 Cycle000 交付的改名意图通道在案（`committed_renames` 登记与恢复 Step 1.5b——本 change 交付，master 先前无 RENAME TO）；修复 `7881b71`——已随收尾合并 `b20371e` 进入 master。正文行号为 change 产物记录时点（历史现场）。

## 缺陷描述

预期（R11/S23「崩溃后旧名与新名恰有一个存在且全语义」的同名重建角落）：改名意图按名解析的一切消费面以「同名即同谱系」为前提成立；pending 旧名在意图存续期内不可被同名创建复用。

实际（`7881b71` 修复前）：已提交改名意图存续期内（checkpoint 截断前，含跨重开），旧名可被 `CREATE TABLE` / `CREATE VIEW` / `RENAME TO` 目标复用——三入口无守卫：`create_table_with_constraints`（`table_manager.rs:1479`，重复名检查臂只查活名）、CREATE VIEW 执行器 TOCTOU（`src/executor/create_view.rs:55-62`）、RENAME TO 执行器 TOCTOU（`alter_table.rs` rename 臂）；恢复 Step 1.5b 收敛后亦不重登记（`recovery.rs:1081-1113`，重开后新会话登记为空）。此后两条路径错改写：① 恢复路径——崩溃重开，`converge_rename`（按「行名 == old ∨ new」定位）把崩溃持久的重建对象错改写为改名目标名（列行/视图行/表行三面），`resolve_name` redo 名翻译把重建表的数据记录解析到错误表；② checkpoint 路径——无崩溃，`publish_committed_renames` 在活系统上直接发生同样错改写。收敛侧按名解析在结构上不可消歧（catalog 行无谱系字段）。

发现方式：Plan Review 读码静态推导（结构证据：`converge_rename`/`rename_column_rows`/视图行扫描/`resolve_name`/`rename_table_row` 五面按名解析 + 三入口无守卫 + 登记/重开生命周期核实）；静态推导声明在案，RED 用例即首次运行见证。

## 影响

- 当前（master 终态）：None——已修复。
- 在案期间：pending 窗口内同名重建 → 恢复收敛或 checkpoint 发布把重建表/视图错改写为改名目标名、重建数据落到改名表名下——违反「恰有一个名字且全语义」，checkpoint 路径无崩溃即可触发。
- 潜在（Inferred）：多意图链窗口（登记键集合 = 全部旧名）放大错写范围。

## 事件记录

None。静态推导发现（2026-12-06 Plan Review），守卫交付前角落未实测运行（不可达性由守卫关闭）；RED 用例（守卫实现前运行）真实见证「CREATE TABLE t 必须被拒绝」断言失败于建表成功（`expected Error naming "awaiting rename convergence", got AffectedRows { count: 0 }`）。未爆发于交付。

## 处置

- 2026-12-06 closed，fixed → change `2026-12-05-ms65-table-definition-evolution`：修复 = Iter002 rework repair items T10-R1..R4（design D18 守卫方向）——① `StorageError::PendingRenameName(String)`（点名名字 + pending 状态 + 指路 checkpoint；无 SQLSTATE 映射，D13「无映射」行）与 `TableManager::name_is_pending_rename` 只读守卫助手（`committed_renames` 键集合查询，纯消费面）；② 三入口接入：`create_table_with_constraints` 重复名检查臂同位（CTAS 与 legacy 建表同经，覆盖略宽且无冲突——Review 核实）、CREATE VIEW TOCTOU 加性前置（A8 视图名同面）、RENAME TO 臂 no-op 判定后 TOCTOU 前加性前置（拒绝零事务零目录写）；③ 恢复 Step 1.5b `converge_rename` 成功返回后逐条 `register_committed_rename` 重登记（跨重开守卫连续性；失败路径 `RedoFailed` 不登记）；checkpoint `publish_committed_renames` 收敛撤回释放（既有）。提交 `7881b71`（+181/−0 全加性），Iter002 rework Review Result accepted。
- 核验（2026-12-06，master `b20371e`）：`git log` 确认 `7881b71` 在 master 历史；守卫符号在场（`src/storage/error.rs:174` `PendingRenameName`、`src/storage/data/table_manager.rs:1530/:3764` 守卫接入与助手）。锁定测试 `tests/rename_table_test.rs::rename_pending_name_guard_blocks_reuse_until_checkpoint` 与 `::rename_guard_survives_crash_reopen_until_checkpoint` 在场。验证结论沿用 change 产物（合并后覆盖未变化，不重跑）：RED（2 FAILED 于建表成功）→ GREEN（10 passed / 0 failed）+ 回归五批（A 67/B 23/C 49/D 55/E 162+2i）+ FK 7 + lib 617 全 0 failed。

## 证据

- 归因与修复：change `iterations/002-rename-to/001-rework.md`（Plan Context Background 歧义现场与偏差定性、Investigation Facts、T10-R1..R4、Act Response、Plan Review 四重点核对）。目录已退出主分支，全文取回：`git show 7e8563e:.agents/changes/2026-12-05-ms65-table-definition-evolution/iterations/002-rename-to/001-rework.md`（`7e8563e` = 收尾同步提交，删除提交 `e8242fe` 的父，收尾合并 `b20371e` 的第二父链，下同）。
- 收尾处置清单：同法取 `iterations/005-closing/000-initial.md`。
- 锁定测试：`tests/rename_table_test.rs` 两守卫用例（master 在案；三入口拒绝点名 pending、逐入口零副作用、checkpoint 释放放行、跨重开守卫、两态崩溃角落，真实 SQL 入口）。
