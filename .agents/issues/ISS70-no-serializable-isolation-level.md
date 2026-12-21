# 没有 serializable 隔离级别——依赖方 ewf 的状态迁移乐观并发控制只能靠应用层版本列（依赖方能力需求，非本仓行为缺陷）

- Status: closed
- Filed: 2026-12-04
- Source: 依赖方项目 ewf（`/home/daivy/projects/ewf-cli`）的能力需求登记。登记依据：用户指令 2026-12-04（原话：「之前我们不是只传递了两个iss么，尽管有些路径这边可以进行补充，但是最好还是都传递到数据库那一侧，因为那个数据库也是我在做，这些工作迟早都会做」）+ ewf 项目规范 `M03-rtsql-capability-requests.md`。需求分析正文：`/home/daivy/projects/ewf-cli/.agents/analysis/2026-12-04-rtsql-interface-and-ewf-data-model.md`。本条是能力缺失登记，不是本仓已有行为的缺陷指控。
- Environment: Linux x86_64（WSL2）。证据代码 revision：master `d42a1a9`（登记时 HEAD）；sqlparser 0.44.0。本条未实跑任何命令，结论来自源码与文档阅读。

## 缺陷描述

预期（依赖方需求）：ewf 的 Cycle 状态、任务级状态与条目生命周期动作在事务内批量执行，需要防止丢失更新与写偏斜。多个 agent 会话并发推进同一 change 时，状态迁移的并发正确性应由存储层保证。

实际：`IsolationLevel` 只有 `RepeatableRead`（默认）与 `ReadCommitted`（`src/transaction/mod.rs:27-32`）；README:433 写明 serializable isolation 不提供。隔离级别在可见性判定中按这两级分派（`src/database.rs:1010-1011`）。

可达性：库模式 `Database::open_with_isolation` 只接受这两级；调用方无法请求更强隔离。

根因：Confirmed（代码链与文档）。MVCC 提供 Repeatable Read 默认与 Read Committed 可选，serializable 未实现。

严重度（对依赖方）：低。ewf 可用版本列加 `UPDATE ... SET ... WHERE id = ? AND version = ?` 做乐观并发控制；单写者闸门已让写事务串行化，冲突窗口有限。

## 影响

当前：None——ewf 尚未实现，无故障。

潜在（Inferred）：并发正确性依赖应用层约定；批量归档这类多行事务在 Repeatable Read 下仍可能出现写偏斜，需要 ewf 自己定义冲突检测与重试语义。

## 事件记录

None。需求在 ewf 设计阶段调查中发现，未引发故障。

## 处置

2026-12-21 fixed → change `2026-12-14-ms68-serializable-isolation`（收尾合并 `6896eba`，进入 master；change 产物目录已随收尾删除，全文在提交 `142548d`（收尾合并第二父的父提交 `6896eba^2^`），取回法 `git show 6896eba^2^:.agents/changes/2026-12-14-ms68-serializable-isolation/<文件>`；里程碑 `.agents/docs/milestones/MS68-serializable-isolation.md` 已 completed）：`Database::open_with_isolation` 可请求 Serializable（`src/transaction/mod.rs:35`），显式事务在 begin 取快照、读己之写、不读未提交写；begin 之后有写者提交时，后到者首写以 SQLSTATE `40001` 中止并毒化整笔，后续语句、会话面、COMMIT 与游标打开入口均点名返回 `40001`，`ROLLBACK` 成功后可整笔重试；只读事务不因并发提交中止，auto-commit 写语句取独占写闸门串行等价；多文件显式事务冲突中止沿 MS60 组合同（两文件一起中止、无部分写、WAL 无 `GroupDecision(Abort)`）；默认 `RepeatableRead` / `ReadCommitted` 行为不变，中英文 README 的隔离级别描述与已知限制已同步。验证为 `tests/serializable_isolation_test.rs` 18 用例（含毒化事务游标入口 40001 与多文件组中止）、受影响跨文件回归 8 批合计 103 passed / 0 failed、M19 分批全量 18 批（203 目标）合计 3137 passed / 0 failed / 3 ignored；Exit criteria 逐条验证见 MS68 条目。

ewf 侧当前规避方式：版本列乐观锁加冲突重试，不阻塞 ewf 自身实施。

相邻条目（不是重复）：`I103-in-process-multi-writer.md` 是进程内多写者方向，其 L3 是行级冲突检测（先提交者胜或冲突即中止），与本条的可串行隔离诉求相关但范围不同。

编号说明：顺延编号 ISS70（登记时 `.agents/issues/` 已有 ISS64–ISS69）。

2026-12-18 路线同步：scheduled → MS68（活跃 change 实施中）。

## 证据

- 位置：`src/transaction/mod.rs:20-32`（隔离级别枚举与语义注释）、`src/database.rs:1010-1011`（可见性分派）、`src/database.rs:549`、`:559`（打开入口）。
- 文档：README:325（MVCC 段）、README:433（Known limitations：serializable isolation is not）。
- 需求正文：`/home/daivy/projects/ewf-cli/.agents/analysis/2026-12-04-rtsql-interface-and-ewf-data-model.md`（「并发与事务」节：没有 serializable，乐观并发控制需要 ewf 自己加版本列）。
- 查重：`grep -rn -i -E 'serializable|可串行|隔离级别|isolation' .agents/memory/improvements/ .agents/docs/milestones/ .agents/docs/tasks.md` 无命中，本方向未登记。
- 未确认项：Repeatable Read 下丢失更新与写偏斜的实际表现未实跑；serializable 与 I103 的 L3 行级冲突检测哪条路径更合适未评估。
