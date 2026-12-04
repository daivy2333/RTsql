# ALTER TABLE RENAME TABLE 被计划期点名拒绝——依赖方 ewf 的规则版本迁移需要表名原子切换，而 DROP 是剩余崩溃窗口（依赖方能力需求，非本仓行为缺陷）

- Status: open
- Filed: 2026-12-04
- Source: 依赖方项目 ewf（`/home/daivy/projects/ewf-cli`）的能力需求登记。登记依据：用户指令 2026-12-04（原话：「那就向rtsql提交iss吧，我会在那个仓库处理的」）+ ewf 项目规范 `M03-rtsql-capability-requests.md`（需要 RTsql 承担更多功能责任时向本仓登记 Issue，不在依赖方侧复制实现或绕过限制）。需求分析正文：`/home/daivy/projects/ewf-cli/.agents/analysis/2026-12-04-rtsql-interface-and-ewf-data-model.md`。本条是能力缺失登记，不是本仓已有行为的缺陷指控。
- Environment: Linux x86_64（WSL2）。证据代码 revision：master `d42a1a9`（登记时 HEAD）；sqlparser 0.44.0。本条未实跑任何命令，结论来自源码与文档阅读。

## 缺陷描述

预期（依赖方需求）：ewf 的规则集带版本号与生效起点，状态值用 `CHECK (status IN (...))` 表达；规则集变更需要新增表并把新表切换为当前表。这要求表名可原子重命名。

实际：`ALTER TABLE` 计划臂是单操作白名单（AddColumn / DropColumn），其余操作形态点名拒绝（`src/parser/planner/ddl_dml.rs:1702-1704` 注释、拒绝臂 `:2021-2027`）。`RenameTable` 落在拒绝臂，能力名由 `alter_operation_name` 给出（`:2719`）。

可达性：CLI 与库模式均可发出 `ALTER TABLE ... RENAME TO ...`，在计划期被拒，零副作用。

根因：Confirmed（代码链）。`ALTER TABLE` 首版只实现 ADD / DROP COLUMN 两臂（`ddl_dml.rs:1702-1704`）；本仓分析文档已记录 ALTER TABLE 只有两臂、列重命名与 ALTER COLUMN 类型未匹配（`.agents/analysis/2026-11-29-engineering-directions-and-user-defined-semantics.md:406`），但未登记表重命名方向。

严重度（对依赖方）：中。替代路径都不可用——双表并存加视图不可行（视图只读，DML 被拒，见 `rtsql-docs/SKILL.md:263`）；`DROP` 旧表不可行（`DROP` 是本仓剩余崩溃窗口，README:126）。

## 影响

当前：None——ewf 尚未实现，无故障。

潜在（Inferred）：ewf 的规则版本迁移在当前 SQL 面上没有可用路径，规则版本只能停留在查询维度而无法落到 schema；这是 ewf 事实面（状态、引用、生命周期）设计的阻塞项之一。

## 事件记录

None。需求在 ewf 设计阶段调查中发现，未引发故障。

## 处置

待用户处置（用户 2026-12-04 表示会在本仓处理）。与 ISS68 同一迁移路径的两项能力，建议同批评估。

编号说明：本条原拟 ISS64，登记时发现 ms64 窗口函数分支的候选已占用 ISS64（QUALIFY 子句静默忽略）、ISS65（命名 WINDOW 子句静默忽略）、ISS66（ORDER BY NULLS 限定静默忽略），故改号 ISS67。

## 证据

- 拒绝位置：`src/parser/planner/ddl_dml.rs:1702-1704`（单操作白名单）、`:2021-2027`（拒绝臂）、`:2694-2722`（`alter_operation_name`，RENAME 在 `:2719`）。
- 约束条件：`DROP` 崩溃窗口 README:126；视图只读 `rtsql-docs/SKILL.md:263`。
- 需求正文：`/home/daivy/projects/ewf-cli/.agents/analysis/2026-12-04-rtsql-interface-and-ewf-data-model.md`（「状态枚举」「数据模型映射约束」两节）。
- 查重：`ls .agents/issues/` 为空（ISS01–ISS63 已归档）；`grep -rli 'rename|add constraint|drop constraint|重命名' .agents/memory/improvements/ .agents/docs/milestones/ .agents/analysis/` 命中 I101（写静默备份）、`usability-gap-cli-form.md`（伴生文件重命名配对）、`2026-11-29-engineering-directions-and-user-defined-semantics.md:406`（ALTER TABLE 只有两臂），均非表重命名方向，无重复登记。
- 未确认项：拒绝现场未独立实跑（仅代码链）；ewf 侧需求来自设计阶段分析，尚未实现验证；是否需要 `RENAME TABLE` 之外的原子切换原语（例如 `ALTER TABLE ... SWAP`）未评估。
