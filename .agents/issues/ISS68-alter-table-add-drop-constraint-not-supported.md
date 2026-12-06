# ALTER TABLE ADD CONSTRAINT / DROP CONSTRAINT 被计划期点名拒绝——依赖方 ewf 无法在已有表上增删 CHECK 约束，规则版本变更只能重建表（依赖方能力需求，非本仓行为缺陷）

- Status: closed
- Filed: 2026-12-04
- Source: 依赖方项目 ewf（`/home/daivy/projects/ewf-cli`）的能力需求登记。登记依据：用户指令 2026-12-04（原话：「那就向rtsql提交iss吧，我会在那个仓库处理的」）+ ewf 项目规范 `M03-rtsql-capability-requests.md`。需求分析正文：`/home/daivy/projects/ewf-cli/.agents/analysis/2026-12-04-rtsql-interface-and-ewf-data-model.md`。本条是能力缺失登记，不是本仓已有行为的缺陷指控。
- Environment: Linux x86_64（WSL2）。证据代码 revision：master `d42a1a9`（登记时 HEAD）；sqlparser 0.44.0。本条未实跑任何命令，结论来自源码与文档阅读。

## 缺陷描述

预期（依赖方需求）：ewf 的状态值严格枚举，用 `CHECK (status IN (...))` 在数据库层强制；规则集带版本与生效起点，规则集变更需要在已有表上增删或替换 CHECK 约束。

实际：`CHECK` 只能在 `CREATE TABLE` 时声明（列级与表级提取趟 `src/parser/planner/ddl_dml.rs:1525-1534`，编译单元 `src/parser/planner/check.rs`）。`ALTER TABLE` 是单操作白名单（AddColumn / DropColumn），`AddConstraint` 与 `DropConstraint` 落在拒绝臂（`ddl_dml.rs:2021-2027`，能力名见 `:2696` 与 `:2703`）。已有表因此无法增删约束。

可达性：CLI 与库模式均可发出 `ALTER TABLE ... ADD CONSTRAINT ...`，在计划期被拒，零副作用。

根因：Confirmed（代码链）。`ALTER TABLE` 首版只实现 ADD / DROP COLUMN 两臂（`ddl_dml.rs:1702-1704`）；MS63 交付的声明式 CHECK 只覆盖建表期与 `ADD COLUMN` 带 CHECK 的存量行校验，未覆盖已有表上的约束增删。

严重度（对依赖方）：中。与 ISS67 叠加后，ewf 的规则版本迁移没有可用路径：改约束必须重建表，重建后的表名切换又被 ISS67 阻塞。

## 影响

当前：None——ewf 尚未实现，无故障。

潜在（Inferred）：ewf 的状态枚举只能按单一规则版本固定在表定义里，规则带版本与生效起点退化为查询维度约定；规则集变更需要整表重建，迁移成本随数据量增长。

## 事件记录

None。需求在 ewf 设计阶段调查中发现，未引发故障。

## 处置

待用户处置（用户 2026-12-04 表示会在本仓处理）。与 ISS67 同一迁移路径的两项能力，建议同批评估。
- 2026-12-06 closed，fixed → change `2026-12-05-ms65-table-definition-evolution`（收尾合并 `b20371e`；目录全文在提交 `7e8563e`，取回法 `git show 7e8563e:.agents/changes/2026-12-05-ms65-table-definition-evolution/<path>`）：交付 = Iteration 000 `000-check-constraint-evolution`——`ALTER TABLE ADD CONSTRAINT … CHECK` 与 `DROP CONSTRAINT` 计划臂（`src/parser/planner/ddl_dml.rs:2597`、`:2676`、`:2701`）；具名/自动命名、存量行校验（23514）、提交点刷盘持久（rework Cycle 修复增删约束的提交点刷盘缺口，即 ISS78）、`schema`/dump 渲染与 restore 重建。关闭依据：用户 2026-12-06 经 archivist 清理确认串联——MS65 条目 Status 写明已交付本条能力，`open` 与事实不符。
- 核验（2026-12-06，master `d59ff14`）：grep 确认计划臂符号在场（`ddl_dml.rs:2597`、`:2676`、`:2701`）；`tests/alter_constraint_evolution_test.rs` 在场（grep 计 19 个测试函数，含 `alter_add_check_validates_existing_rows_and_enforces_writes`、`alter_add_check_persists_across_crash_before_checkpoint`、`alter_drop_check_persists_across_crash_before_checkpoint`）。验证结论沿用 MS65 change 产物（收尾验证全量档分批串行 18 批 0 failed，master `b20371e`；此后没有改动 `src/`、`tests/` 的提交，覆盖未变化，不重跑）。

相邻条目（不是重复）：`I112-add-column-with-constraints.md` 是 ADD COLUMN 带约束（CHECK 部分已随 MS63 交付，其余受 I107 与 I109 约束）；`I109-single-database-foreign-key.md` 是单库外键方向。本条是已有表上的约束增删，与两者范围不同。

编号说明：本条原拟 ISS65，登记时发现 ms64 窗口函数分支的候选已占用 ISS64–ISS66，故改号 ISS68。

## 证据

- 拒绝位置：`src/parser/planner/ddl_dml.rs:1702-1704`（单操作白名单）、`:2021-2027`（拒绝臂）、`:2696` 与 `:2703`（ADD CONSTRAINT / DROP CONSTRAINT 能力名）。
- 现有 CHECK 面：`src/parser/planner/check.rs:1-11`、`:19-24`、`:38-42`（谓词内核与四类拒绝形态）；`ddl_dml.rs:1182-1187`、`:1525-1534`（提取与命名）；`tests/ddl_layout_publication_test.rs:321-333`、`:558-576`（DROP COLUMN 连带删除约束、ADD COLUMN 带 CHECK 存量校验）。
- 需求正文：`/home/daivy/projects/ewf-cli/.agents/analysis/2026-12-04-rtsql-interface-and-ewf-data-model.md`（「状态枚举」节：CHECK 可用但 `ALTER TABLE` 一次一个操作、`DROP COLUMN` 连带删除引用该列的约束、`DROP` 是剩余崩溃窗口）。
- 查重：`ls .agents/issues/` 为空（ISS01–ISS63 已归档）；improvements 与 milestones 中无已有表约束增删方向。
- 未确认项：拒绝现场未独立实跑（仅代码链）；ewf 侧需求来自设计阶段分析，尚未实现验证；`DROP CONSTRAINT` 是否需要与 `DROP COLUMN` 相同的连带语义未评估。
