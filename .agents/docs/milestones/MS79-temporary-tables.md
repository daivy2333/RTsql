# MS79 临时表

- Status: planned
- Outcome: 支持会话范围临时表：生命周期绑定会话，名称解析与普通表隔离，写路径、事务、恢复与加密行为符合定义。
- Rationale: 2026-12-15 方向确定临时表早于触发器；临时表贴合 server 会话模型，是后续触发器与 SQL 全量的前置。
- Dependencies: MS77
- Scope: I111（TEMP/TEMPORARY 表的声明、会话级目录与数据生命周期、会话关闭清理、与显式事务/回滚/取消/隔离级别的关系、EXPLAIN/schema/dump 等入口的处理、持久化边界；需求阶段先裁定会话终止与崩溃恢复语义）。
- Non-goals: 触发器（MS80）；用户自定义语法；跨会话共享临时表；分布式与复制。
- Stable result: 临时表在单会话内可用于 SQL 流程，并在会话结束后不污染持久库；后续触发器可依赖会话对象模型。
- Exit criteria: 临时表创建、读写、事务提交回滚、取消、会话关闭与重开行为经真实入口与 CLI/server 会话测试验证；目录与 dump/backup 行为按合同处理；I111 处置关闭；受影响回归集按 M19 通过。
- Related changes: None
- Consumes: I111
- Split signals: 若临时表需要新目录行格式或改变文件格式，按 MS74 代际合同先处理格式版本；若与 server 会话重构耦合过大，先完成会话模型再实施。
