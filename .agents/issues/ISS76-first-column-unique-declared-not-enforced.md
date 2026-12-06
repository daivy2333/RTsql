# 无显式主键表首列 UNIQUE 声明被接受但不强制——登记守卫把隐式主键首列静默跳过（含 UPSERT 仲裁 Column 臂 `[pk_index]` 条目路由失明面）

- Status: closed
- Filed: 2026-12-06
- Source: change `2026-12-05-ms65-table-definition-evolution` proposal S29 探针（2026-12-05 RED 观察）与 Iteration 003 T16（design D17）Act Response blocked / Plan Review 阻塞分诊与最终 Review；收尾处置清单第 1 项（`iterations/005-closing/000-initial.md` Follow-up Decision (b)）。登记与关闭按用户指令由 experience-recorder 执行。
- Environment: Linux x86_64（WSL2，内核 6.18.40.1-microsoft-standard-WSL2）；rustc 1.99.1、cargo 1.99.1；测试串行 `--test-threads=1`。证据 revision：缺陷现场与 master `1b1a33b` 同态（守卫未变，change 产物载明）；修复 `e128cad`（守卫收窄，Gate 5 阻塞现场）+ `94c2813`（UPSERT 仲裁面修订）——均已随收尾合并 `b20371e` 进入 master。正文行号为 change 产物记录时点（历史现场）。

## 缺陷描述

预期（约束声明语义）：无显式主键表非 INT 首列声明的单列 UNIQUE（列级与表级折叠同通路）——声明被接受、`schema` 渲染 UNIQUE，且五写口唯一预检（`insert.rs:535/:648`）与 UPSERT 冲突目标仲裁强制；显式主键首列才跳过登记（免冗余树本意）。

实际（`e128cad` 修复前）：`src/storage/data/table_manager.rs::create_table_with_constraints` 扩展段登记守卫（时点 `:1601-1604`）条件为 `unique ∧ 非 Int ∧ idx != pk_index`——无显式主键表的首列充当隐式 pk（`src/executor/create_table.rs:70-79`），`idx == pk_index` 使登记被静默跳过：不进扩展节、不进 `unique_roots`，`TableMeta.unique_indexes` 失明 ⇒ `CREATE TABLE tu (name TEXT UNIQUE, v INT)` 后重复 INSERT 成功（声明不强制）。

第二面（`e128cad` 后暴露，Plan 遗漏——T16 执行依据自相矛盾）：UPSERT 显式冲突目标 `ON CONFLICT (name)` 经 `src/executor/upsert.rs::arbitrate` 的 `ConflictArbiter::Column(idx)` 臂（时点 `:322-356`）按 `idx == pk_index` 二分路由 PK 通道，经 `derive_pk_key_legacy` 隐式臂 `to_key()`（仅 Int）对 keyless TEXT 行得 `None` 空命中落普通插入、被唯一预检拒绝——T16 登记首次产生 `[pk_index]` 单列条目形态，该臂不经条目仲裁消费它 ⇒「UPSERT 冲突目标生效」与「不触碰 UPSERT 仲裁消费面」在实际代码上不可同时满足（Act Gate 5 阻塞交接在案）。

## 影响

- 当前（master 终态）：None——已修复。
- 在案期间：声明的首列 UNIQUE 不强制——重复数据可写入，用户按 `schema` 渲染以为有唯一约束（数据完整性语义破坏）；修复首面后 UPSERT 显式冲突目标对 `[pk_index]` 条目失灵（得 `Duplicate key` 而非 affected 0）。
- 潜在（Inferred）：依赖该声明做去重前提的库数据重复累积；UPSERT 幂等写入语义失效。

## 事件记录

None。开发期发现并修复，未爆发于交付：proposal S29 探针实测 RED（2026-12-05）；T16 First test 实现前真实观察 RED（重复 INSERT 断言拒绝失败于 `AffectedRows(1)` = 缺陷态插入成功）；首面修复后 UPSERT 显式目标面暴露（Gate 5 阻塞交接，`e128cad`），Plan 修订执行依据后 Act 续做闭合（`94c2813`）。

## 处置

- 2026-12-06 closed，fixed → change `2026-12-05-ms65-table-definition-evolution`：修复两步——① 扩展段守卫收窄（T16，`e128cad`）：条件改为 `unique ∧ 非 INT ∧ (idx != pk_index ∨ !explicit_primary_key)`——隐式主键表首列非 INT UNIQUE 登记扩展条目（建树 + 随 catalog 表行持久）；INT 位置段守卫（`:1569`）与 open qualifying 谓词（`:1259`）有意不动（存量库 `unique_roots` 计数一致性校验不受影响，A13 不追溯）。② UPSERT 仲裁 Column 臂修订（Plan Review 修订执行依据，`94c2813`）：`entry.columns == [idx]` 单列条目存在时优先经该条目仲裁（复用 MS66 `:357-396` 既有实现——`gate_unique_values` + `search_all` + 回表核验）；无条目维持原路由（PK 臂 / Internal error 原文案）；唯一预检循环、All 臂、PK 臂本体、`derive_pk_key_legacy`、`resolve_conflict_target` 逐字节不动。Iter003 Review Result accepted（同一 Cycle 文件最终 Review 块）。
- 核验（2026-12-06，master `b20371e`）：`git log` 确认 `e128cad`/`94c2813` 在 master 历史；锁定测试 `tests/non_int_unique_constraint_test.rs::first_column_unique_without_explicit_pk_enforced` 在场。验证结论沿用 change 产物（合并后覆盖未变化，不重跑）：RED（实现前重复 INSERT 断言拒绝失败于插入成功；仲裁面 RED 于 `:811` 观察点 `Expected AffectedRows(0) … got Duplicate key`）→ GREEN（T16 全批 14 passed；重复写拒绝零副作用、NULL 豁免、UPSERT DO NOTHING affected 0、显式 PK 首列/INT 隐式首列/非首列/组合四控制面不变、close 重开与 dump→restore 保持）。
- 相邻条目（同 change 的测试面遗留）：ISS77——四处旧拒绝面断言随本 change 拒绝面放开而陈旧，含 ADD COLUMN UNIQUE/PK 两处。

## 证据

- 归因、阻塞与修复全过程：change `iterations/003-add-column-constraints/000-initial.md`（Act Response 覆盖说明、Plan Review 阻塞分诊〔根因复核、修订执行依据、面保持论证〕与最终 Review〔F-1 五项核对〕）。目录已退出主分支，全文取回：`git show 7e8563e:.agents/changes/2026-12-05-ms65-table-definition-evolution/iterations/003-add-column-constraints/000-initial.md`（`7e8563e` = 收尾同步提交，删除提交 `e8242fe` 的父，收尾合并 `b20371e` 的第二父链，下同）。
- 收尾处置清单：同法取 `iterations/005-closing/000-initial.md`（Follow-up Decision (b)）。
- 锁定测试：`tests/non_int_unique_constraint_test.rs::first_column_unique_without_explicit_pk_enforced`（master 在案；列级/表级折叠、UPSERT 目标、重开、restore 断言链经真实 SQL 入口）。
