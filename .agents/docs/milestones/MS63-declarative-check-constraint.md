# MS63 声明式 CHECK 约束

- Status: completed（2026-12-03。change `ms63-declarative-check-constraint` 已收尾归档，全文在 git 历史中（收尾合并 8822fbb）。Iteration 000–003 的 Review Result 均为 accepted，无 rework/replan Cycle。声明式 CHECK 约束交付：建表列级与表级 CHECK（用户具名 CONSTRAINT、自动命名、重名拒绝；语法域计划期点名拒绝——子查询/NOW/占位符/外表限定列引用；损坏文本拒绝写入、库仍可打开）经编译单元 `src/parser/planner/check.rs` 验证后写进 catalog 表行约束节，随库持久化、关闭重开恢复；INSERT、UPSERT（插入臂与 DO UPDATE 臂）、UPDATE（含无 WHERE 全表）、INSERT … SELECT、CALL `write_row` 全部写口执行约束——违反整语句零副作用并点名约束与违反值（SQLSTATE 23514），表达式 UNKNOWN 视为满足；`ALTER TABLE ADD COLUMN` 带 CHECK 按存量行校验（PostgreSQL 语义），违反零副作用点名；`DROP COLUMN` 连带删除被引用约束、其余保留，存活清单经 WAL `ColumnNarrowing` 尾段与恢复通道在崩溃后保持；`rtsql schema`/`.schema`/dump 渲染约束、restore 重建后生效、dump→restore→dump 幂等；无 CHECK 表行为逐字节不变。收尾验证按 Iteration Plan 分级：003 全量档（catalog 表行尾段与 WAL 载荷扩展属数据格式公共面）——受影响回归集 GREEN + S10 真二进制端到端 + M19 分批全量（lib 首批 + 集成 17 批 186 目标）全部 0 failed，其余 Iteration 默认档）
- Outcome: `CHECK` 约束可用：建表时声明的列级与表级 `CHECK` 写进库文件，之后的写入都执行它，违反时报点名错误并指出约束与违反值；`ALTER TABLE ADD COLUMN` 带 `CHECK` 先校验存量行，不满足则报错。`CHECK` 不再是点名拒绝的能力。
- Rationale: CHECK 是引擎职责，与调用方操作机制无关。设计结论已有（2026-11-29 分析第二次修订）：走声明式版，不走操作版；表达式按视图先例存 SQL 文本；解析或绑定失败时拒绝该表写入并点名，库仍可打开。改动面集中在建表声明、目录持久化与写路径的行校验，验证走 SQL 语句经真实入口。I112 的 CHECK 部分并入本阶段：它与建表期 CHECK 共用同一套声明、持久化与校验，单独成阶段没有独立的稳定结果。不与 MS64 合并：两者改动面与故障域不同。
- Dependencies: None
- Scope: 建表时的列级与表级 `CHECK`；约束的目录持久化与关闭重开后的恢复；所有经引擎写路径的写入执行约束；违反时的固定错误与错误分类；`rtsql schema`、`rtsql dump` 的约束渲染与 `rtsql restore` 重建后约束生效；`ALTER TABLE ADD COLUMN` 带 `CHECK`，按 PostgreSQL 语义先检查存量行，不满足则报错。表达式结果为 UNKNOWN 时视为满足。在需求阶段裁定：约束是否支持命名（`CONSTRAINT name`）；`DROP COLUMN` 删到被 CHECK 引用的列时，拒绝还是连带删除约束；约束表达式允许的语法范围，默认拒绝子查询与非确定性函数；违反时的 SQLSTATE，默认取 23514。不承担旧库文件兼容，沿用用户 2026-11-29「当前没有在用的库」的裁定。
- Non-goals: 操作版 CHECK（把调用方操作绑定到表或列做应用级断言，与声明式版并存，未排期）；外键（I109）；`ALTER TABLE ADD CONSTRAINT` 与 `DROP CONSTRAINT`，保持点名拒绝；I112 的其余部分——ADD COLUMN 带 PRIMARY KEY、UNIQUE、FOREIGN KEY，分别受 I107、I109 约束；非 INT 键编码（I107）；窗口函数（MS64）。
- Stable result: 写进 DDL 的 `CHECK` 约束随库文件持久化，在所有写入口生效；解析或绑定失败时不会静默不生效。MS61 的「声明要么生效、要么点名拒绝」基线扩展到约束，后续的 ADD COLUMN 带约束与外键以此为落点。
- Related changes: ms63-declarative-check-constraint（已完成收尾并归档，全文在 git 历史中，收尾合并 8822fbb）
- Consumes: I108、I112（仅 CHECK 部分）
- Split signals: 约束命名或 `DROP COLUMN` 与被引用约束的关系需要独立的需求裁定时，把该裁定拆为独立里程碑；`ADD COLUMN` 带 `CHECK` 的存量行校验需要独立的大表校验设计时，把它拆出，建表期 CHECK 先成立。
