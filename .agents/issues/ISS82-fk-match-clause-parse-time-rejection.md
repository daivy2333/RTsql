# FK MATCH FULL / MATCH PARTIAL 声明在解析期被 sqlparser 通用 Parse error 拒绝——计划期点名拒绝矩阵未覆盖 MATCH（能力缺口 + 报错可读性缺口，非本仓行为缺陷）

- Status: closed
- Filed: 2026-12-06
- Source: 2026-12-06 用户文档同步探针如实发现（文档同步提交 `03d2b87` 的如实偏离注记：「MATCH 在解析期被 sqlparser 拒绝，不列入计划期点名清单」）。登记依据：用户指令 2026-12-06（原话：「如实记录问题到 iss，以后或许需要解决」）。机制在案来源：MS65 Iter001 T4 Investigation Facts（归档产物，`git show 7e8563e:.agents/changes/2026-12-05-ms65-table-definition-evolution/iterations/001-foreign-keys/000-initial.md` 可取回）。本条是能力缺口与报错可读性缺口登记，不是已交付 FK 行为的缺陷指控；MS65 已带此行为 accepted 收尾（非回归、非缺陷）。
- Environment: Linux x86_64（WSL2）。证据 revision：master `03d2b87`（登记时 HEAD，docs-only 提交——README.md / README.zh-CN.md / rtsql-docs/SKILL.md 三文件，工作区干净）；release 真二进制（`cargo build --release`，构建时间 2026-12-06 16:48，早于 HEAD 仅因 HEAD 为纯文档提交，代码面与二进制一致）；sqlparser 0.44.0。本条含 2026-12-06 实跑核验（`/tmp/rtsql-iss82-probe/` 探针库，见证据节）。

## 缺陷描述

预期：`FOREIGN KEY … REFERENCES … MATCH <类型>` 声明中，MATCH 族（`MATCH FULL` / `MATCH PARTIAL`）作为越界 FK 形态与 `SET DEFAULT`、`DEFERRABLE` 族同面处理——计划期点名拒绝（0A000，能力名点名，零副作用）；文档与计划期点名拒绝清单按矩阵覆盖描述。

实际：MATCH 声明在 SQL 解析期被 sqlparser 0.44 以通用 Parse error 拒绝（如 `Parse error: sql parser error: Expected ',' or ')' after column definition, found: MATCH`），语句不达 RTsql 的计划期 FK 校验矩阵，因此不进入 0A000 点名通道；README / rtsql-docs 的计划期点名拒绝清单（README:343「out-of-bounds foreign-key forms（`ON DELETE` / `ON UPDATE SET DEFAULT`、`DEFERRABLE`-family characteristics）」）据此未列 MATCH。位置：sqlparser 0.44 的 FK AST（表级 `TableConstraint::ForeignKey` 与列级 `ColumnOption::ForeignKey`）无 MATCH 解析分支——`MATCH …` 声明由词法/解析层报错承载，不达计划臂（`src/parser/planner/ddl_dml.rs` 的 FK 声明矩阵只覆盖 `SET DEFAULT`（A2）与 `characteristics` 非空（A4）两类越界形态）。

语义背景：RTsql 已交付的 FK NULL 豁免行为等价标准默认语义 MATCH SIMPLE / MATCH NONE（任一 FK 列 NULL 即豁免，已交付并在全写口强制）；更严的 `MATCH FULL`（全部引用列非 NULL 才豁免）与 `MATCH PARTIAL` 语义未实现。MS65 proposal 的默认假设 A3（「MATCH 点名拒绝」，proposal R15 / S8 场景将 MATCH 与 SET DEFAULT / DEFERRABLE 并列「计划期点名拒绝」）按字面未达成——拒绝存在，但拒绝层级（解析层 vs 计划层）与报错文案（通用 Parse error vs 0A000 能力名点名）与假设不同。

根因：Confirmed（代码链 + 实跑）。上游依赖 sqlparser 0.44 的 FK 解析无 MATCH 分支；MS65 Iter001 计划期已如实核实在案并将 T4 断言定为「解析失败即可」（S8「MATCH 经解析层报错」），行为按此 accepted 收尾。

严重度：低。语句响亮失败（exit 3）、零副作用，无静默错误行为；不影响已交付 FK 能力（声明矩阵、五写口 23503、父侧处置、持久化）与 MS67 / MS68。剩余缺口有二：(1) 依赖方无法用 SQL 层拼写表达 MATCH FULL / PARTIAL 语义（能力缺口）；(2) 即使用户只想知悉拒绝原因，收到的也是通用 Parse error 而非点名能力缺口的友好报错（报错可读性缺口）。

## 影响

当前：None——语句响亮失败、零副作用，已交付 FK 行为与其他里程碑不受影响；无故障。

潜在（Inferred）：依赖方需要引用完整性的 MATCH FULL 语义（复合 FK 中「部分 NULL 放行」与「全 NULL 才放行」的差异）时，SQL 层无表达路径，只能应用层校验；用户拼写 MATCH 时得到的通用 Parse error 不指认能力缺口，增加排障成本。

## 事件记录

None。2026-12-06 用户文档同步探针中发现（文档清单与实跑的如实核对），未引发故障。

## 处置

2026-12-14 fixed → change `2026-12-08-recursive-query-match`（收尾合并 `85e51aa`，进入 master；目录全文在提交 `64a9bea`（收尾合并第二父的父提交），取回法 `git show 64a9bea:.agents/changes/2026-12-08-recursive-query-match/<path>`）：Iteration 000 `000-match-rejection` 交付本条预期的计划期点名拒绝面——解析入口前置 MATCH 扫描（新模块 `src/parser/fk_match.rs`，只在解析失败回退臂生效，不动 sqlparser 依赖与版本，即下方「报错可读性面」路径），`MATCH FULL` / `MATCH PARTIAL` / `MATCH SIMPLE` × 表级、列级内联、`ON DELETE` 前置组合九拒绝形态均以 0A000 能力名点名拒绝（消息点名具体拼写）、表不创建零副作用，同 Iteration 将 `parse_stage` 失败通道由裸 `String` 类型化为 `PlanFailure{message, sqlstate}`、能力类解析失败携 SQLSTATE 到达全部漏斗；验证为 `tests/foreign_key_test.rs` 增 4 用例（九拒绝形态矩阵 + 两控制组 + 拒绝零副作用）与 README.md / README.zh-CN.md / rtsql-docs/SKILL.md 三处计划期点名拒绝清单补 MATCH，收口回归与文档一致性终审经 Iteration 002 `002-closing-verification` Review accepted。`MATCH FULL` 的完整语义实现是 MS67 明确非目标（依赖方无此需求，非本条缺陷诉求的一部分——本条诉求是拒绝层级与报错可读性，已达成），后续落点见 MS67 Stable result。本项关闭按用户 goal 授权（2026-12-14「继续规划实施 MS67，要求遵守各种规范」，按公共规则 › 路由 autopilot 例外构成 MS67 范围内阶段推进授权；MS67 已交付收尾，其 Consumes 的两条 Issue 按调度路由关闭属 goal 完成标准环节）落笔；下方「解决路径」为登记时计划原文保留作历史，本次走其中的报错可读性面路径。

解决路径（届时 reopen 时走 improvements / milestone 规划，属新功能面，非 fix-batch）：

- 能力面：升级或定制 sqlparser 的 FK 解析分支使 MATCH 进入 AST（或前置语法预处理），随后扩展计划期 FK 声明矩阵——`MATCH FULL` 进计划期点名拒绝或实现语义、`MATCH PARTIAL` 点名拒绝；实现 FULL 需同步扩展 FK 门的 NULL 豁免规则（全部引用列非 NULL 才豁免，与现行为任一列 NULL 即豁免不同）并覆盖五写口与持久化面。
- 报错可读性面（独立于能力面、成本更低）：解析层报错不含 MATCH 字样，若前置预处理或升级解析器，可把 MATCH 拼写引导到 0A000 点名文案。

编号说明：顺延编号 ISS82（登记时 `.agents/issues/` 已有 ISS64–ISS81；归档编号 ISS01–ISS63 不复用）。

## 证据

- 实跑核验（2026-12-06，release 二进制 `/home/daivy/projects/RTsql/target/release/rtsql`，探针库 `/tmp/rtsql-iss82-probe/probe.db`）：
  - `rtsql new /tmp/rtsql-iss82-probe/probe.db` → exit 0。
  - `CREATE TABLE p(id INT PRIMARY KEY, v INT)` → `{"affected_rows":0}`，exit 0。
  - `CREATE TABLE c(id INT PRIMARY KEY, p_id INT, FOREIGN KEY (p_id) REFERENCES p(id) MATCH FULL)` → `{"error":"Parse error: sql parser error: Expected ',' or ')' after column definition, found: MATCH at Line: 1, Column 82"}`，exit 3——解析期通用报错，非 0A000 点名。
  - 同语句 `MATCH PARTIAL` → 同族 Parse error（`… found: MATCH at Line: 1, Column 83`），exit 3。
  - 对照组：去掉 MATCH 的同一表级 FK 声明 → `{"affected_rows":0}`，exit 0，声明成功；随后父表 `INSERT INTO p VALUES (1, 10)` exit 0——拒绝零副作用，已交付 FK 面不受影响。
- 机制在案：MS65 Iter001 T4 Investigation Facts（`git show 7e8563e:.agents/changes/2026-12-05-ms65-table-definition-evolution/iterations/001-foreign-keys/000-initial.md`：「`MATCH` 关键字在 sqlparser 0.44 的 FK 解析中**无分支**——`MATCH …` 声明在词法/解析层报错，不达计划臂」；T4 Required behavior 第 (6) 条「MATCH 子句由解析层报错承载」；S8「MATCH 经解析层报错（T4 断言）」）。
- 假设与交付差异在案：MS65 proposal（同上 `git show` 取回 `proposal.md`）R15「越界声明（SET DEFAULT / MATCH / DEFERRABLE / …）能力名点名拒绝」、S8 动作/结果将 MATCH 列入「计划期点名拒绝」；S9「NULL 豁免（MATCH SIMPLE，任一 FK 列 NULL 即豁免）」——已交付 NULL 豁免即 MATCH SIMPLE 默认语义。
- 文档面：`README.md:343`（计划期点名拒绝清单只列 `SET DEFAULT`、`DEFERRABLE` 族、跨附加库 FK、深度超限 CHECK，无 MATCH）；`03d2b87` 提交注记（「SET DEFAULT/DEFERRABLE 族计划期 0A000 点名（MATCH 在解析期被 sqlparser 拒绝，不列入计划期点名清单）」）。
- 查重：`grep -rln -i 'MATCH FULL|MATCH PARTIAL|MATCH 子句|MATCH SIMPLE' .agents/issues/ .agents/memory/improvements/` 无命中，本方向未登记过；`ls .agents/issues/` 最大编号 ISS81。
- 未确认项：MATCH 语义的完整标准行为面（FULL 对复合 FK 的逐行判定细节、PARTIAL 的匹配语义）未评估；sqlparser 后继版本是否已增加 MATCH 解析分支未调查（当前锁定 0.44.0）。
