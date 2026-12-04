# 显式事务内写附加库被拒（SQLSTATE 0A000）——依赖方 ewf 若按项目或 ref 分库则跨库写入无原子性（依赖方能力需求，非本仓行为缺陷）

- Status: closed
- Filed: 2026-12-04
- Source: 依赖方项目 ewf（`/home/daivy/projects/ewf-cli`）的能力需求登记。登记依据：用户指令 2026-12-04（原话：「之前我们不是只传递了两个iss么，尽管有些路径这边可以进行补充，但是最好还是都传递到数据库那一侧，因为那个数据库也是我在做，这些工作迟早都会做」）+ ewf 项目规范 `M03-rtsql-capability-requests.md`。需求分析正文：`/home/daivy/projects/ewf-cli/.agents/analysis/2026-12-04-rtsql-interface-and-ewf-data-model.md`。本条是能力缺失登记，不是本仓已有行为的缺陷指控。
- Environment: Linux x86_64（WSL2）。证据代码 revision：master `d42a1a9`（登记时 HEAD）；sqlparser 0.44.0。本条未实跑任何命令，结论来自源码与文档阅读。

## 缺陷描述

预期（依赖方需求）：ewf 集中管理各项目各分支的产物。若按项目或按 ref 拆分库文件，跨库的写入（例如归档动作同时改主 ref 的墓碑与归档 ref 的条目）需要原子提交。

实际：`BEGIN` 内写附加库在触行前以 SQLSTATE `0A000` 拒绝；每个文件独立提交，语句失败不回滚此前已提交语句（包括触及其他文件的语句）；附加库只接受查询与 DML，DDL 在计划期拒绝（README:252-267、`rtsql-docs/SKILL.md:252`）。附加库 DDL 拒绝点在 `src/parser/planner/mod.rs:474-483`（`reject_attached_write`），五处 DDL 调用见 `src/parser/planner/ddl_dml.rs:1367-1369`、`:1738-1740`、`:2046-2048`、`:2079-2081`、`:2365-2367`。

可达性：CLI 与库模式均可发出 `BEGIN; INSERT INTO o.t ...`，计划期拒绝，零副作用。

根因：Confirmed（文档与部分代码链）。跨文件一次提交的组决议协议已存在（MS60），但显式事务跨文件写入未放开；附加库 DDL 仍是一期只读的拒绝面。

严重度（对依赖方）：低。ewf 用单库多 ref 设计规避，条目表带项目与 ref 列即可。

## 影响

当前：None——ewf 尚未实现，无故障。

潜在（Inferred）：ewf 被迫单库承载全部项目全部 ref；单库体积与全表扫描成本随项目数增长（RTsql 全表扫描目前慢于 SQLite，1k 行 297 µs 对比 98 µs，README:410），且无法按项目做物理隔离或独立备份。

## 事件记录

None。需求在 ewf 设计阶段调查中发现，未引发故障。

## 处置

待用户处置（用户 2026-12-04 表示会在本仓处理）。ewf 侧当前规避方式：单库多 ref，不使用 `ATTACH` 写路径，不阻塞 ewf 自身实施。

closed 2026-12-04（用户指令「允许处理遗留的事情」）：本条前提不成立。显式事务内写附加库已由 MS60 跨文件一次提交交付（归档 change `ms60-cross-file-commit`，design D10「显式事务参与面」把 0A000 解除与参与事务列为需求本体；`git show adf2b00^:.agents/changes/ms60-cross-file-commit/design.md` 取回），交付先于本条登记。登记时依据的 `README.md:263` 与 `rtsql-docs/SKILL.md:252`、`:266` 是过期表述，已于 2026-12-04 同步（commit 34ed996）。定性：fixed → change（MS60，非本条触发）。仍成立的相邻边界：附加库上的 DDL 在计划期拒绝（现行设计，README「DDL stays local」未过期）。

相邻条目（不是重复）：`I103-in-process-multi-writer.md`（进程内多写者）、`I102-wal-segmentation.md`（提到跨文件一次提交的恢复决议判定）、`I109-single-database-foreign-key.md`（明确跨库外键不做）。

编号说明：顺延编号 ISS71（登记时 `.agents/issues/` 已有 ISS64–ISS70）。

## 证据

- 行为来源：README:252-267（跨库会话与无跨文件事务）、`rtsql-docs/SKILL.md:252`。
- 代码位置：`src/parser/planner/mod.rs:474-483`（附加库写拒绝）、`src/parser/planner/ddl_dml.rs` 五处 DDL 调用、`src/pipeline.rs:1568-1574`（参与事务登记与附加写目标的闸门预算）。
- 需求正文：`/home/daivy/projects/ewf-cli/.agents/analysis/2026-12-04-rtsql-interface-and-ewf-data-model.md`（「跨项目跨分支」节：不要按项目分库，`ATTACH` 跨文件写入在 `BEGIN` 内被 `0A000` 拒绝）。
- 查重：`grep -rn -i -E '跨文件|cross-file|ATTACH' .agents/memory/improvements/ .agents/docs/milestones/` 命中 I110、I102、I109、I077，均为其他主题的边界提及，无跨文件事务方向登记。
- 未确认项：显式事务内附加库写入拒绝的代码位置未定位（行为依据 README 与 rtsql-docs）；放开跨文件事务与 MS60 组决议协议、I103 的边界未评估；单库规模上限未测。
- 2026-12-04 关闭验证（CLI 实跑，`target/debug/rtsql` 构建于 2026-12-04 15:19；构建至验证时点 master 的提交均为文档提交，代码与 `4e840c5` 一致）：临时目录两库 `ATTACH` 后四组探针——`BEGIN` 内写附加库、写主库、`COMMIT`，两库均落地（主库 2 行、附加库 1 行）；写附加库后 `ROLLBACK`，附加库无新行；写附加库后主库语句失败（PK 重复），整事务回滚、附加库无新行，报错点名 `previous statement(s) were not committed`；`BEGIN` 内对附加库 `CREATE TABLE` 仍 0A000（现行设计）。
- 归档 MS60 设计依据：`git show adf2b00^:.agents/changes/ms60-cross-file-commit/design.md`（D10 显式事务参与面；Iteration 003 多文件事务）。
- 过期文档同步：commit 34ed996（README 两份跨库会话两条、`rtsql-docs/SKILL.md` `:252`、`:266`）。
