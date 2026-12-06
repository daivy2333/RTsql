# 深层 CHECK 表达式栈溢出——30+ 子句 OR 链使 `walk_check_expr` 无界递归 SIGABRT 无错误面（S31；修复后有已记录残余边界，closed-with-residual）

- Status: closed
- Filed: 2026-12-06
- Source: change `2026-12-05-ms65-table-definition-evolution` Iteration 004 Act Response Issue 候选（RED 夹具标定中真实触发）与 Iter004 Plan Review F-5（独立复现 + 落位裁定并入 Iter006）；Iteration 006 T18（design D21）；收尾处置清单第 6 项（`iterations/005-closing/000-initial.md`，含残余暴露与两条精度注记一并登记的指令）。登记与关闭按用户指令由 experience-recorder 执行。
- Environment: Linux x86_64（WSL2，内核 6.18.40.1-microsoft-standard-WSL2）；rustc 1.99.1、cargo 1.99.1；测试串行 `--test-threads=1`。证据 revision：缺陷属 MS63 交付面先在（`walk_check_expr` 为 MS63 交付，master 在案）；复现现场 change 分支 `03af043`（CLI 真实入口探针 + gdb）；修复 `b6745a7`——已随收尾合并 `b20371e` 进入 master。正文行号为 change 产物记录时点（历史现场）。

## 缺陷描述

预期：用户声明的 CHECK 表达式无论长度，要么编译求值生效，要么获得点名错误——进程不因表达式本身崩溃。

实际（`b6745a7` 修复前）：CHECK 表达式嵌套超过环境栈阈值时，`src/parser/planner/check.rs::walk_check_expr`（时点 `:300` 定义，`:308` 闭包 → `:439` BinaryOp 臂逐层递归，每层两帧）无界递归栈溢出——进程 SIGABRT（`fatal runtime error: stack overflow, aborting`），无错误面、零语句级补偿。阈值实测：CLI（8MiB 主栈）~150 子句 exit 134 / 100 子句 exit 0；#[tokio::test] 2MiB 测试线程 ~30 子句即中止；CREATE TABLE 表级 CHECK 500 子句同败——两声明通路（建表期提取臂 / `ALTER TABLE … ADD CONSTRAINT` 臂）可达。gdb 栈回溯定位溢出点即 `walk_check_expr`。对照面：`SELECT * FROM t WHERE <同形 500 子句>` 存活——sqlparser 对 OR 链迭代式左折叠解析，缺陷面限于 CHECK 编译通路内部 walker；存量 CHECK 文本为 `Expr::to_string()` 输出的扁平链（实测 body 1087 字节 / 嵌套深度 0），重解析同迭代式安全。

## 影响

- 当前（master 终态）：None——已修复（深度 > 16 计划期点名拒绝 `UnsupportedExpression` 0A000，进程存活）。
- 在案期间：长 OR 链 CHECK 声明使进程 abort——CLI 入口用户可复现（用户输入即可达），abort 前零补偿、无诊断信息。
- 潜在（Inferred）：嵌入式调用方进程被单条语句终止；残余边界见下（均已记录为范围外或不可达带，未观测实际触发）。

## 事件记录

None。开发期发现并修复：Iter004 RED 夹具标定中 30 子句真实触发（#[tokio::test] 运行时）→ Act Issue 候选 → Iter004 Plan Review F-5 独立复现与定位（CLI 探针 100/150/500 子句阈值 + gdb bt 定位 + SELECT 对照）并裁定小面修复、按用户常设指令并入 Iter006（T18）→ T18 RED（测试进程整体 abort，SIGABRT signal 6 一次性缺陷签名观察）→ GREEN。未爆发于交付。

## 处置

- 2026-12-06 **closed（closed-with-residual：修复本体已 RED→GREEN 闭合；残余边界均为已批准 design D21 显式记录的范围外边界或真实数据不可达带，无可行动的实质缺陷残留）**，fixed → change `2026-12-05-ms65-table-definition-evolution`：修复 = Iter006 T18（design D21，被替代方案「walker 迭代化重写」否决在案）——`CHECK_EXPR_DEPTH_LIMIT: usize = 16`（A14 定值：低于最小观测溢出阈值 ~30@2MiB 留 2 倍余量，doc 载明不得上调）；`check_expr_depth` cap-first 守卫（判定自身栈深 ≤ 17 帧，无新的无界递归）超限返回既有 `PlanError::UnsupportedExpression`（0A000 映射不变），文案点名约束名/表名/上限并指路 IN 改写；五个调用位 = `ddl_dml.rs` 四物化点前置守卫（`:1614` 建表列级 / `:1639` 建表表级 / `:2207` ADD COLUMN 列级〔Plan 遗漏补齐的第四物化点，Review F-2 定性非阻塞〕/ `:2620` ADD CONSTRAINT 臂——先于任何 `Expr::to_string()` Display 递归）+ `check.rs` `compile_check` 咽喉点（`:240` 守卫先行于 walker——写路径 `compile_table_checks` 与全部再编译面统一适用，A14）；`walk_check_expr` 本体与上限内路径逐字节不变（浅链控制组见证）。提交 `b6745a7`，Iter006 Review Result accepted。
- 核验（2026-12-06，master `b20371e`）：`git log` 确认 `b6745a7` 在 master 历史；`CHECK_EXPR_DEPTH_LIMIT` 在场（`src/parser/planner/check.rs:29`）。锁定测试 `tests/alter_constraint_evolution_test.rs::deep_check_expression_rejected_by_depth_limit_not_crash` 在场。验证结论沿用 change 产物（合并后覆盖未变化，不重跑）：RED（SIGABRT signal 6）→ GREEN（1 passed）+ 同文件 11 passed + 批 A 39 + 批 B 162+2i + lib 619+1i + `cargo check` 0 error；16/17 层边界由单元测试 `check_expr_depth_limit_is_sixteen` 经真实咽喉点钉死。
- **残余边界（随本条登记记述，均记录不修——依据见括注）**：
  - (a) SQL 文本深括号嵌套对 sqlparser 解析器自身的递归——解析先于项目代码，深度守卫原理上不可达（D21/proposal S31 边界行显式记录范围外不修）。
  - (b) 非 CHECK 表达式通路（视图 SQL、WHERE 谓词、ORDER BY 等）深递归——D21 Excluded scope；WHERE 同形 500 子句实测存活。
  - (c) 精度注记 1（Iter006 Review F-3(a)）：DROP COLUMN 存活判定降级路径（`parse_only_check_column_names`/`collect_check_names`，调用位 `ddl_dml.rs:2568`——`compile_check` Err 时触发）递归深度 = 存量 CHECK 文本深度；修复后超限文本在 SQL 可达面不可持久化（声明期阈值上界封死）⇒ 该降级路径在真实数据上不可达。**reopen 条件**：若未来出现允许存入更深 CHECK 文本的通路，此降级路径需同款守卫。
  - (d) 精度注记 2（Iter006 Review F-3(b)）：深度守卫把子查询四形态计一层、不下钻 Query 内部——子查询体内深表达式的崩溃点在物化期 Display 渲染（项目代码调用 sqlparser Display 沿左脊柱递归）而非 (a) 的解析器自身递归，机制不同族、姿态等价（异形输入 + 小栈语境才可达；该形态在 `compile_check` 已被 walker 四子查询形态点名拒绝〔`REJECT_SUBQUERY`，`check.rs:523-524` 时点〕，记录不修）。
  - 另有 Review F-4 两条 Response/doc 文本精度 nit（`check.rs` +221 非 +223；doc「walker 包 Box 持有」挂靠不准——实质结论不变），留档不涉行为。

## 证据

- 发现与落位裁定：change `iterations/004-torn-flush-fix/000-initial.md`（Act Response Experience Candidates Issue 候选、Plan Review F-5 独立复现链）。目录已退出主分支，全文取回：`git show 7e8563e:.agents/changes/2026-12-05-ms65-table-definition-evolution/iterations/004-torn-flush-fix/000-initial.md`（`7e8563e` = 收尾同步提交，删除提交 `e8242fe` 的父，收尾合并 `b20371e` 的第二父链，下同）。
- 修复与残余边界记述：同法取 `iterations/006-check-expr-depth/000-initial.md`（Investigation Facts 缺陷现场、Act Response RED/GREEN 与 Gate 3 遗留 Minor 两条、Plan Review F-1–F-4 与 Follow-up Decision 残余记述）。
- 收尾处置清单：同法取 `iterations/005-closing/000-initial.md`（Follow-up Decision (b)——「含 F-3 两条精度注记与残余暴露记录」的登记指令）。
- 锁定测试：`tests/alter_constraint_evolution_test.rs::deep_check_expression_rejected_by_depth_limit_not_crash`（master 在案；0A000 + 点名 + 零副作用见证链）。
