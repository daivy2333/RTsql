# 旧拒绝面断言随 MS65 拒绝面放开而陈旧——四处测试断言仍断言已放开的拒绝行为（合并登记：同性质同清单一处承载）

- Status: closed
- Filed: 2026-12-06
- Source: change `2026-12-05-ms65-table-definition-evolution` Iteration 003（两处随臂翻正 + 偏差 3 第三处）与 Iteration 005 T14（④ 收口翻正）Act Response / Plan Review；收尾处置清单第 2 项（`iterations/005-closing/000-initial.md`，Follow-up Decision (b) 四处清单）。登记与关闭按用户指令由 experience-recorder 执行；四处同性质（同一 change 放开旧拒绝面的必要后果遗留、同一翻正清单），按用户指令的评估选项合并为一条承载，不新开四文件。
- Environment: Linux x86_64（WSL2，内核 6.18.40.1-microsoft-standard-WSL2）；rustc 1.99.1、cargo 1.99.1；测试串行 `--test-threads=1`。证据 revision：④ 陈旧起点 = 本 change Iteration 000 T1 放开 `ADD CONSTRAINT CHECK` 面（干净 HEAD `b545e30` stash 实测同败在案）；①②③ 翻正 `94c2813`、④ 翻正 `727ccc5`——均已随收尾合并 `b20371e` 进入 master。行号为 change 产物记录时点（历史现场，④ 现场已漂移至 :146-151）。

## 缺陷描述

预期：测试断言与现行行为一致——被本 change 放开的旧拒绝面不再被断言为拒绝。

实际（翻正前）四处断言仍断言已放开的拒绝行为：

1. `tests/alter_table_test.rs:204-215` `add_column_constraint_declarations_rejected`——`ADD COLUMN` 带 UNIQUE/PRIMARY KEY 的计划期拒绝断言（`expect_plan_error`）。拒绝臂随 Iter003 T11 放开。
2. `tests/non_int_primary_key_test.rs:137-146`——TEXT PRIMARY KEY / TEXT UNIQUE 的 `ADD COLUMN` 拒绝断言（`expect_error`）。同上。
3. `tests/foreign_key_test.rs:929-935`——`ADD COLUMN` 带 FK 维持拒绝的断言（Iter001 时代，位于 `create_table_foreign_key_declaration_matrix` 用例内）。拒绝臂随 Iter003 T12 放开。**计划调查失准项**：Iter003 Investigation Facts 断言「FOREIGN KEY in ADD COLUMN 拒绝无既有测试断言」，Act 实际发现并翻正（偏差 3，Review F-2 定性 Plan 遗漏、非阻塞）。
4. `tests/non_int_primary_key_test.rs:148-153`（现场 `:146-151`）——`ALTER TABLE k_int ADD CONSTRAINT ck CHECK (v > 0)` 的 `expect_error("ALTER TABLE ADD CONSTRAINT")` 拒绝断言。语句自 Iter000 T1 起放开；Iter003 Review 核对 Iter000/002 验证批次清单均不含该文件（陈旧未即时暴露的原因）。

性质：测试套件缺陷（期望未随交付翻正），非产品行为缺陷——产品行为即目标行为（拒绝面放开是本 change 交付内容）。

## 影响

- 当前（master 终态）：None——四处全部翻正。
- 在案期间：④ 使 `non_int_primary_key_test` 在回归批中持续真实失败（Iter003 批 A 与 Iter004 回归批均 16 passed / 1 failed，唯一败即该断言：`Expected Error containing "ALTER TABLE ADD CONSTRAINT", got AffectedRows { count: 0 }`），全量 0-failed 判据被污染，Iter003 以「批 A 判绿口径」（该断言外全部通过 + 败因逐字核对）过渡、Iter006 将该文件排除出批次；①②③ 随臂交付在同一 Cycle 内即时翻正，未在回归中失败。
- 潜在（Inferred）：陈旧断言滞留会把「行为已按需求翻正」误报为回归失败，或诱导后续改动为迁就断言而回退行为。

## 事件记录

- ④ 时间线（Confirmed，来源：change 产物，2026-12-06）：Iter000 T1 放开 `ADD CONSTRAINT CHECK` 时点起陈旧 → Iter003 批 A 首次真实失败（16/1，败因与定性逐字一致）→ Act 干净 HEAD `b545e30` stash 实测同败（证明非本 Cycle 所致）→ Iter003 Review 并入收口 T14 翻正清单（tasks.md 同步）→ Iter005 T14 翻正（变更前 16/1 实跑复认 → 翻正后 17/0）。①②③ 随对应臂交付即时翻正，无独立故障事件。
- 检测与恢复：检测 = 分批回归（默认档）与 Act 现场核对；恢复 = 随臂翻正与收口翻正，无人工介入遗留。

## 处置

- 2026-12-06 closed，fixed → change `2026-12-05-ms65-table-definition-evolution`：① 删除用例、验收面移入新文件 `tests/add_column_constraint_test.rs`（注释留痕——翻正方式裁量内的形态）；② 翻正为存量校验面（TEXT PK 无 DEFAULT × 非空 → `NOT NULL` 拒绝；TEXT UNIQUE NULL 初值豁免成功）；③ 翻正为空表 NULL 豁免成功断言（`expect_affected … REFERENCES p (id)`）——三者提交 `94c2813`（Iter003）。④ 翻正为 `expect_affected` 成功零数据面 + 违反写 `INSERT v = -1` 双断言（`23514` 点名 + 消息含 `'ck'`）+ 满足写通过——提交 `727ccc5`（Iter005 T14，含两处行内注释同步）。Iter003/Iter005 Review Result 均 accepted。
- 核验（2026-12-06，master `b20371e`）：`git log` 确认 `94c2813`/`727ccc5` 在 master 历史；翻正面在场（`tests/non_int_primary_key_test.rs` ④ 处注释「MS65 Iter000（T1）放开的 ADD CONSTRAINT CHECK 门面（收口 T14 翻正）」grep 核实）。验证结论沿用 change 产物（合并后覆盖未变化，不重跑）：翻正③ 前后 16/1 → 17/0；①②④ 所在文件批内全绿（alter_table 21、foreign_key 7、non_int_primary_key 17）；M19 全量 18 批含四文件各自批次 0 failed（B01/B07/B10/B14）。

## 证据

- ①②③ 翻正与偏差 3：change `iterations/003-add-column-constraints/000-initial.md`（Act Response「断言翻正两处/第三处」与偏差 3、Plan Review 最终块 F-2/F-1⑤）。取回：`git show 7e8563e:.agents/changes/2026-12-05-ms65-table-definition-evolution/iterations/003-add-column-constraints/000-initial.md`（`7e8563e` = 收尾同步提交，删除提交 `e8242fe` 的父，收尾合并 `b20371e` 的第二父链，下同）。
- ④ 归因、判绿口径与翻正：同法取 `iterations/000-check-constraint-evolution/001-rework.md`（批 A 判绿口径条目）、`iterations/005-closing/000-initial.md`（Investigation Facts 四处清单、T14 Task Definition、Act Response「变更前真实观察」、Plan Review F-1①/F-2）。
- 翻正定位：`tests/non_int_primary_key_test.rs`（④ 现场行内注释）、`tests/add_column_constraint_test.rs`（① 验收面新文件）。
