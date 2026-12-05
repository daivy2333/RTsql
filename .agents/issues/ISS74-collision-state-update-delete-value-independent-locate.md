# 哈希碰撞态下 UPDATE/DELETE 定位与 PK 条目维护值无关（`search` 首候选定位、`update(key, rid)` 按键字节）——夹具/损坏态可达

- Status: closed
- Filed: 2026-12-05
- Source: change `2026-12-04-ms66-non-int-key-encoding` Iteration 000 Cycle 000 Act Response「遗留 Minor / Experience Candidates」（只报告不登记）与 Plan Review Findings 4（裁定实质缺陷）；Recorder 处置清单终态第 3 项（`iterations/005-wrap-up/002-rework.md` Plan Review）。登记与关闭按用户指令由 experience-recorder 执行。
- Environment: Linux x86_64（WSL2，内核 6.18.40.1-microsoft-standard-WSL2）；rustc 1.99.1、cargo 1.99.1；键派生含非 INT 键列时为 1 字节标签 + 15 字节保留 + FNV-1a 128 哈希（MS66 `derive_index_key`）；测试串行 `--test-threads=1`。证据 revision：缺陷在案于 change 分支 Iteration 000 交付态（Cycle 起点后、`bd87561` 前），修复 `bd87561`（Iteration 001 T15，已随收尾合并 `4e82aaf` 进入 master）。正文文件：行号为 change 产物记录时点（历史现场）。

## 缺陷描述

预期（MS66 派生键语义，键相等性严格等于 `Value::equals`）：碰撞态（两个不同值经 FNV-1a 128 派生出同键）下，等值 UPDATE/DELETE 必须按探测值定位并只作用值匹配行；rekey 的条目维护按核验后的行身份执行。

实际（修复前）：

- 单行 UPDATE/DELETE 定位用 `search(key)` 首候选（时点 `update.rs:141`、`delete.rs:141`）——定位与 WHERE 值无关，碰撞态下错误行被更新/删除。
- 全表形态 `scan_all()` 枚举 `(key, rid)` 后逐条以 key 重新 search（时点 `update.rs:124-128`；delete 全表臂同型）——碰撞键的第二个条目再次定位到首候选行：同行重复处理、他行漏处理。
- rekey 的 `update(key, new_rid)` 原语按键字节更新反向映射（`index_manager.rs:724`）与 rekey-None 臂 `delete(key)` 同为值无关。

诚实 SQL 不可构造碰撞（FNV-1a 128 下不同值必得不同派生键），缺陷只在夹具移植或损坏态可达；Iteration 000 Plan Review Findings 4 独立读码裁定为实质缺陷（碰撞态可产生错行更新/删除与漏处理，影响行为语义；S12「重复派生键下删除只删指定条目」属 Iteration 001 验收面），非 Minor。

位置：`src/executor/update.rs::update_row`（首候选定位与全表重查臂）、`src/executor/delete.rs` 同型定位、`src/storage/btree/index_manager.rs::IndexManager::update`（按键字节）。

## 影响

- 当前：None——诚实输入路径行为正确，缺陷在案期间无真实数据影响。
- 潜在（Inferred）：损坏态或恢复重建产生的碰撞条目下，等值 UPDATE/DELETE 作用到错误行或漏处理行——数据正确性风险；S12 恢复语义（按值删除只删指定行）不成立。

## 事件记录

None。开发期由读码发现（Iteration 000 Act Response 遗留 Minor 第二条），经用户 goal 指令「中途发现的 iss 直接在当前 change 规划 iter 承载」并入 Iteration 001 T15 修复；夹具 RED 证实缺陷行为（首候选误更新 'A' 行），未引发真实故障。碰撞态复现夹具已固化为 `tests/non_int_primary_key_test.rs::collision_state_update_delete_locate_by_probe_value`（master 在案）。

## 处置

- 2026-12-05 closed，fixed → change `2026-12-04-ms66-non-int-key-encoding`：修复 = Iteration 001 T15（提交 `bd87561`，Review accepted）——`UpdateNode`/`DeleteNode` 新增 `pk_probe`，`build_update`/`build_delete` 改用探测值提取（`extract_pk_probe_from_where`，门与派生与 SELECT 臂一致）；单行定位改 `search_all` 全候选 + 回表核验（`read_visible_row_values`/`pk_value_matches` 比对 PK 位值），只接受值匹配行（无匹配维持 `KeyNotFound`/affected 0 既有面）；全表臂按枚举条目自身 rid 直接处理（不按 key 重查），每行恰一次；rekey 条目维护按核验后行身份执行（exact 臂 `delete_exact(key, old_row_id)` + `insert`）。probe 缺席（直呼构造）保持既有行为逐字节。
- 核验（2026-12-05，master `4e82aaf`）：`git log` 确认 `bd87561` 在 master 历史；锁定测试 `collision_state_update_delete_locate_by_probe_value` 在场。验证结论沿用 change 产物（合并后覆盖未变化，不重跑）：First test RED（夹具移植构造 key('B') 等值块 [rb, ra]，首候选误更新 'A' 行——`[("A",9),("B",2)]` ≠ 期望 `[("A",1),("B",9)]`）→ GREEN（全文件 17 passed）；T15 定向集 42/0（non_int_primary_key 17 + update_index_maintenance 14 + keyless_eq_routing 11）。

## 证据

- 候选报告与实质裁定：change `iterations/000-non-int-primary-key-runtime/000-initial.md` Act Response「遗留 Minor」第二条 /「Experience Candidates」与 Plan Review Findings 4。目录已退出主分支，全文取回：`git show cb4d7eb:.agents/changes/2026-12-04-ms66-non-int-key-encoding/iterations/000-non-int-primary-key-runtime/000-initial.md`（`cb4d7eb` = 删除提交 `d0fb35f` 的父，合并提交 `4e82aaf` 第二父，下同）。
- 修复与关闭材料：同法取 `iterations/001-persistence-recovery-tools/000-initial.md`（T15 Task Definition、Act Response 实际改动 T15 节、偏差 3 移植方向调整、Plan Review Findings 5「已修复待关闭」）。
- 锁定测试：`tests/non_int_primary_key_test.rs::collision_state_update_delete_locate_by_probe_value`（master 在案；夹具前置双断言锁定 `search_all` 序与 `search` 首候选落点）。
