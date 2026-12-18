# MS69 默认隔离与并发写正确性

- Status: planned
- Outcome: 默认隔离级别具有唯一明确合同并生效：RepeatableRead 显式事务读取 begin 快照、不读未提交写、同事务不出现新旧两版；默认 auto-commit 写语句按独占写闸门串行；并发同行写不丢失更新、不出现同一主键两条可见行；组提交成员的事务账目在终结时清理。
- Rationale: 默认隔离是所有读写与后续 server 并发合同的基线。当前 README 声称默认 RepeatableRead，但默认路径无快照，ISS85 记录并发 auto-commit 写损坏，ISS86 记录组提交账目残留；用户 2026-12-18 选定方案 C（真实 RepeatableRead）。
- Dependencies: MS68
- Scope: 按方案 C 实现默认 RepeatableRead：显式事务 begin 快照接入扫描/索引/DML 读路径，auto-commit 写取独占写闸门，基于过期快照的写以 SQLSTATE 40001 中止并毒化整笔重试（RR 不承诺防写偏斜）；修复 ISS85 并发 auto-commit 写与同一主键重复可见行根因；修复 ISS86 组提交 `commit_by_id` 账目残留；同步更新锁定旧语义的基线测试、中英文 README 与并发写/冲突率基准。
- Non-goals: Serializable 合同（MS68）；进程内并行多写者、跨进程多写者；自研 server 协议；完整性能基准套件（MS78）。
- Stable result: 默认 RepeatableRead/ReadCommitted 行为与文档一致，默认并发 auto-commit 写串行等价，后续事务、错误与 API 合同以此为前提。
- Exit criteria: 用户选定的方案 C 已记录；默认路径无脏读、无不可重复读、无同事务新旧两版（对应既有基线测试改写并绿灯）；两条并发 auto-commit 同行自增均成功、终值串行等价、SELECT 恰一行；ISS85、ISS86、ISS87 的修复有真实入口回归并关闭；受影响回归集按 M19 串行分批通过；中英文 README 描述一致。
- Related changes: None
- Consumes: ISS85、ISS86、ISS87
- Split signals: 若默认 RR 快照接入需要改动执行器/索引多面且难以在单阶段收口，可按显式事务读路径与并发写闸门拆分；若冲突检测扩展为行级/谓词集则拆出；ISS86 若与 MS68 合并冲突，可在其收尾合并后作为独立小修提前处理。
