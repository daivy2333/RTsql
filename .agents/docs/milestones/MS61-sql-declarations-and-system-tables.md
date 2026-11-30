# MS61 建表声明可信与系统表可查询

- Status: completed（2026-11-30。change `ms61-sql-declarations-and-system-tables` 已归档，全文在 git 历史中。Iteration 000–007 的 Review Result 均为 accepted——000 经 001-rework，004–007 为中途 ISS54–ISS57 增补轮，003 收尾全量回归经阻塞恢复：ISS57 由 007 修复后 S23 行重跑通过。四种静默声明（聚合函数带 `OVER`、`SERIAL` 与 `IDENTITY`、`TEMP` 表、BLOB 与 DECIMAL 主键）计划期点名拒绝；自增主键声明生效：分配不重复、持久化与恢复取值确定、显式值推进计数器、dump→restore 自增标记保持、显式 i64::MAX 首插后计数器置耗尽并点名溢出；`__tables` 与 `__columns` 可 `SELECT` 查询。收尾验证按 Iteration Plan 分级：003 全量分批执行（17 批 2800/0/3，对账 0/0/0、差额归因 +21）加 one-shot CLI 端到端 S1–S29 台账，其余 Iteration 默认档，理由入档）
- Outcome: 写进 DDL 的声明有确定结果：现在被静默接受的四种声明（聚合函数带 `OVER`、`SERIAL` 与 `IDENTITY`、`TEMP` 表、BLOB 与 DECIMAL 主键）在计划期点名拒绝；自增主键声明生效，分配的值不重复；`__tables` 与 `__columns` 可以用 `SELECT` 查询。
- Rationale: 三项共用改动面和验证面：都在计划层的建表声明与目录读写路径上，验收都走同一条真实入口（SQL 语句经 one-shot CLI 与 lib）。拒绝补齐必须先于自增落地：`SERIAL` 与 `IDENTITY` 先点名拒绝，再由自增把声明做成生效。按拆分规则三项可以各自独立验收；合成一个里程碑是用户 2026-11-29 的批次要求（两个左右），拆分信号见下。
- Dependencies: None
- Scope: 四种静默声明的计划期点名拒绝与复现，BLOB 与 DECIMAL 主键按「键编码实现之前拒绝」处置，固定现状的既有测试随之修改；自增主键，语法形态、计数器的持久化、恢复后的取值、回滚后已分配值是否复用在需求阶段裁定；系统表的外部列表示，以及系统表与用户表同名时的解析优先级。不承担旧库文件兼容：当前没有在用的库（用户 2026-11-29）。
- Non-goals: 窗口函数（I106）；非 INT 类型的键编码（I107），BLOB 与 DECIMAL 主键在它落地之前保持拒绝；声明式 CHECK 约束（I108）；临时表实现（I111）；`ADD COLUMN` 带约束（I112）。
- Stable result: 写进 DDL 的声明要么生效、要么被点名拒绝，不再有静默不生效的形态；自增主键可用于建表；工具与测试能用 SQL 读取表和列的定义。后续新增声明必须二选一，以本阶段为基线。
- Related changes: ms61-sql-declarations-and-system-tables（已完成收尾并归档，全文在 git 历史中）
- Consumes: ISS50、ISS51、ISS52、ISS53、I104、I105
- Split signals: 自增的语法形态或计数器语义需要独立的需求裁定时，把自增拆为独立里程碑；系统表的外部列表示需要分阶段演进，或牵涉写路径时，把系统表拆出；任何一项需要与其余两项无关的验证面才能判定完成时拆出。
