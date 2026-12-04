# WITH RECURSIVE 被计划期点名拒绝——依赖方 ewf 的引用图遍历、环检测与阻塞传播需要递归查询（依赖方能力需求，非本仓行为缺陷）

- Status: open
- Filed: 2026-12-04
- Source: 依赖方项目 ewf（`/home/daivy/projects/ewf-cli`）的能力需求登记。登记依据：用户指令 2026-12-04（原话：「之前我们不是只传递了两个iss么，尽管有些路径这边可以进行补充，但是最好还是都传递到数据库那一侧，因为那个数据库也是我在做，这些工作迟早都会做」）+ ewf 项目规范 `M03-rtsql-capability-requests.md`。需求分析正文：`/home/daivy/projects/ewf-cli/.agents/analysis/2026-12-04-rtsql-interface-and-ewf-data-model.md`。本条是能力缺失登记，不是本仓已有行为的缺陷指控。
- Environment: Linux x86_64（WSL2）。证据代码 revision：master `d42a1a9`（登记时 HEAD）；sqlparser 0.44.0。本条未实跑任何命令，结论来自源码与文档阅读。

## 缺陷描述

预期（依赖方需求）：ewf 需要引用完整性查询（谁引用它、引用在哪、引用者是否已归档）、依赖图与环检测、阻塞传播（某任务阻塞影响哪些迭代与里程碑）。这些是递归遍历，条目挂在 ref 上，跨项目跨 ref 总览时规模会增长。

实际：`consume_with` 的拒绝面包含 `WITH RECURSIVE`（含内容非递归的形态），以及子查询内 `WITH`、嵌套定义内 `WITH`（`src/parser/planner/query.rs:1305-1317`，语句级消费点 `:1483-1487`）。非递归 `WITH` 可用，递归形态在计划期拒绝。

可达性：CLI 与库模式均可发出 `WITH RECURSIVE`，计划期拒绝，零副作用。

根因：Confirmed（代码链）。`WITH` 消费只支持非递归定义，注册表按声明序累积、引用点克隆定义计划为 `DerivedScanNode`（`query.rs:225-227`）。

严重度（对依赖方）：低。ewf 当前可读出边表后在应用层遍历，条目规模百量级，成本可忽略。

## 影响

当前：None——ewf 尚未实现，无故障。

潜在（Inferred）：引用图、环检测与阻塞传播只能在应用层实现；跨项目跨 ref 的总览规模增大后，图遍历的往返与内存成本随边数增长，且无法在 SQL 层做深度限制与剪枝。

## 事件记录

None。需求在 ewf 设计阶段调查中发现，未引发故障。

## 处置

待用户处置（用户 2026-12-04 表示会在本仓处理）。ewf 侧当前规避方式：边表 `(from_id INTEGER, to_id INTEGER, kind TEXT)` 加应用层内存遍历，不阻塞 ewf 自身实施。

编号说明：顺延编号 ISS69（登记时 `.agents/issues/` 已有 ISS64–ISS68）。

## 证据

- 拒绝位置：`src/parser/planner/query.rs:1305-1317`（`with.recursive` → `UnsupportedStatement("WITH RECURSIVE (recursive common table expressions)")`）、`:1483-1487`（语句级消费与拒绝面）、`:225-227`（CTE 注册表语义）。
- 文档：`rtsql-docs/SKILL.md:268`（计划期拒绝清单含 recursive CTEs）。
- 需求正文：`/home/daivy/projects/ewf-cli/.agents/analysis/2026-12-04-rtsql-interface-and-ewf-data-model.md`（「引用图与环检测」节：无递归 CTE、无窗口函数，图遍历必须在 ewf 代码里做）。
- 查重：`grep -rn -i -E 'recursive|递归' .agents/memory/improvements/ .agents/docs/milestones/ .agents/docs/tasks.md` 无命中，本方向未登记。
- 未确认项：拒绝现场未独立实跑（仅代码链）；递归 CTE 是否需要 `UNION ALL` 形态、深度限制与循环检测语义未评估。
