# AUTOINCREMENT 计数器在「显式 i64::MAX 为首个显式插入」时未置耗尽，后续分配错误复用派生值写行

- Status: closed
- Filed: 2026-11-29
- Source: MS61 change Iteration 003 收尾全量回归的 S23 端到端场景行发现（2026-11-29，提交 `bb025ab` Act Response 阻塞交接「S23 失败（阻塞）」段 + Experience Candidates）；缺陷归属该 change Iteration 001 交付面（design D7 计数器，交付提交 `c47d5ed`），非历史遗留；登记按用户 goal 指令授权（M23 常设规则）
- Environment: Linux x86_64（WSL2）。证据代码 revision：MS61 change 分支 `changes/ms61-sql-declarations-and-system-tables` 提交 `bb025ab`（本文登记时读码复核所在 HEAD；缺陷自 Iteration 001 交付 `c47d5ed` 起存在）；CLI 实测入口 `target/debug/rtsql`（文件库会话与 `:memory:` one-shot 双形态）

## 缺陷描述

预期（MS61 proposal S23 / design D7 合同）：AUTOINCREMENT 表的显式 Int 主键值 v 被采纳且 `next = max(next, v+1)`；`explicit + 1` 溢出（v = i64::MAX）即计数器耗尽——其后任何自动分配点名报 `AUTOINCREMENT counter overflow for table '<表名>'`、分配失败、语句零副作用、不回绕为负。目标函数文档自述同一意图（`table_manager.rs:514`「`explicit + 1` 溢出即耗尽（语句本身成功——显式 i64::MAX 可插入）」）。

实际：显式 `9223372036854775807`（i64::MAX）恰为该自增表首个显式插入时，该语句本身成功（符合预期），但计数器被置为 `Ready(1)`（回退到空树派生值）而非 `Exhausted`；紧随的自动分配不报错，反而成功写入 id=1 行。

复现（双入口，同一确定性形态复现两次，非偶发）：

| 语句序列 | 实际 | 应有 |
|---|---|---|
| 建自增表 → `INSERT INTO t VALUES (9223372036854775807,'x')` → `INSERT INTO t(b) VALUES('y')`（文件库会话） | 三条全部成功 EXIT=0（第三条 `{"affected_rows":1}`）；进程 2 `SELECT id, b FROM t ORDER BY id` = `[[1,"y"],[9223372036854775807,"x"]]`、`COUNT(*)` = `[[2]]` | 第三条报 `AUTOINCREMENT counter overflow for table 't'` EXIT=3（前两条已提交）；进程 2 `COUNT(*)` = `[[1]]` |
| 同字面 `:memory:` one-shot | 第三条 affected 1、全表 `[[9223372036854775807,"x"],[1,"y"]]` EXIT=0 | 同上 |
| 对照（既有单元通路，正常）：先插显式 `9223372036854775806` 再自动分配 | 分配恰得 i64::MAX；**其后**再分配报 `AUTOINCREMENT counter overflow for table 't'` EXIT=3（与 `tests/auto_increment_test.rs::autoincrement_counter_overflow_is_named_error` 断言一致，全量批 GREEN） | 同左 |

根因 Confirmed（Act 诊断读码 + 本条登记时于 HEAD `bb025ab` 独立复核一致）：`src/storage/data/table_manager.rs::TableMeta::auto_increment_advance`（`:517-560`）的 Unseeded 回落分支——写行前先 `auto_increment_derive()`（空树 ⇒ `Some(1)`，`:580`），随后 `let next = explicit.checked_add(1).map_or(next, |candidate| candidate.max(next));`（`:555-557`）：`explicit = i64::MAX` 时 `checked_add` 为 `None`，`map_or` 回退到派生值 1 并置 `Ready(1)`（`:558`），未置 `Exhausted`。同函数 Ready 快速路径对同一溢出正确置 `Exhausted`（`:525-527`），doc 注释 `:514` 明文「溢出即耗尽」——Unseeded 派生分支未落实该意图。对照路径（MAX-1→分配恰 MAX→再分配）走 Ready 通路故正常，缺陷只在「显式 i64::MAX 先于任何分配」这一形态。

覆盖缺口：单元套件 `tests/auto_increment_test.rs`（6 用例）无「空树 + 首个显式插入 = i64::MAX」形态——缺陷由收尾端到端场景表（S23 行，CLI 真实入口）首次命中；单元对照用例只覆盖 Ready 通路的溢出。

附加重启不一致（同一根因的次生面）：缺陷发生后原进程计数器 `Ready(1)` 链继续分配 2,3,…；新进程打开同库推导（树含 i64::MAX ⇒ `auto_increment_derive` 返回 `None`，`:581`）⇒ `Exhausted` ⇒ 后续分配全部报错——同库跨会话可观察行为分叉。

## 影响

当前：MS61 收尾验证 S23 验收行未通过（Iteration 003 阻塞），越界分配静默写行且同库跨进程行为不一致。潜在：任何「空自增表首个显式插入为 i64::MAX」的使用形态，其后的自动分配静默写入派生 id 而非点名溢出，违反 D7「显式值采纳 + 溢出耗尽」合同；重启前后分配行为分叉（原进程继续分配 vs 新进程全部报错）。

## 事件记录

None。缺陷未爆发到在用库现场（AUTOINCREMENT 为 MS61 新增功能面，无在用库）；由 Iteration 003 收尾全量验证的端到端场景表（S23 行）确定性抓获，两次复现结果一致。检测：Iteration 003 Cycle 000 T7-b（2026-11-29，提交 `bb025ab`）；处置按 goal G2 路径（登记 → 活跃 change 增补 Iteration）。

2026-11-30 修复收尾：缺陷经 change `ms61-sql-declarations-and-system-tables` 增补 Iteration 007 T11 修复（经用户中途 ISS 规则：goal 指令 + M23）——`auto_increment_advance` Unseeded 回落分支 `explicit + 1` 溢出置 `Exhausted`，其后分配点名 `AUTOINCREMENT counter overflow`、语句零副作用、reopen 同点名（重启分叉消除）；交付提交 `3dae56d`，Review Result accepted（`998fb20`），S23 行修复后重跑通过（阻塞恢复 `f547ca7`，终审 `cf65bc7`）。

## 处置

scheduled → 活跃 change ms61-sql-declarations-and-system-tables 增补 Iteration 解决（用户 goal 指令「对中途发现的 iss 登记后在当前 change 增补 iter 解决」+ M23 常设规则；2026-11-29）。修复口径：`auto_increment_advance` Unseeded 回落分支落实 doc 意图——`explicit + 1` 溢出置 `Exhausted`；分配成功路径、Ready 既有通路（MAX-1→MAX→再分配报错）与推导函数不变。计划 Iteration：007（ISS57 增补，change `tasks.md` Iteration Map 载明；修复后重跑 S23 行与受影响回归批）。关闭由 recorder 按用户指令执行。

2026-11-30 关闭（用户 goal 指令，autopilot 派发 experience-recorder 执行）：修复由 change `ms61-sql-declarations-and-system-tables` 经用户中途 ISS 规则（goal 指令 + M23）以增补 Iteration 007 交付并收尾——Review Result accepted（`998fb20`），First Test `tests/auto_increment_test.rs::explicit_max_first_insert_exhausts_counter` GREEN（单元批 7/0），CLI 面由 S23 行修复后重跑通过（`f547ca7`，终审 `cf65bc7`），受影响回归批 lib 560/0/1 + auto_increment 7/0 + executor 39/0 + upsert 33/0；MS61 Status: completed（2026-11-30），change 已归档，全文在合并提交 `5713803` 第二父血统（`5713803^2^` = `27bf8df`）。处置指针：fixed → ms61-sql-declarations-and-system-tables（Iteration 007）。

## 证据

- Act Response（阻塞交接 + Experience Candidates）：MS61 change worktree `.agents/changes/ms61-sql-declarations-and-system-tables/iterations/003-final-regression/000-initial.md`，分支提交 `bb025ab`（2026-11-29）。
- 读码复核：本条登记时于 HEAD `bb025ab` 独立读 `src/storage/data/table_manager.rs::auto_increment_advance`（`:517-560`）与 `::auto_increment_derive`（`:566-583`）、`::auto_increment_allocate`（`:478-511`），与 Act 诊断逐行一致。
- 复现命令形态与实际输出摘录见上文复现段（来源 Act Response，双入口确定性；阻塞现场可低成本复现）。
- 关联条目：无同类已登记 Issue（`ls .agents/issues/` ISS44–ISS56 核对，AUTOINCREMENT 面首条）。
