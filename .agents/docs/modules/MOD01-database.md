# MOD01 数据库协调器

- **状态**：active
- **路径**：`src/database.rs`
- **职责**：协调数据库打开、会话、事务、checkpoint、备份与跨库路由的库级入口。
- **行为**：`open` 家族支持明文/加密、只读、`:memory:`、锁等待预算与 RepeatableRead/ReadCommitted/Serializable 隔离级别，打开期建立并推进事务 id 水位（读写打开经 WAL 恢复与站点水位，只读打开读站点水位并仅在观测水位为 0 时只读扫描活基表数据页版本头兜底，保持零写入且正常有站点不预扫），读写打开执行 WAL 恢复并完成已提交版本头提交标记对账，拒绝残缺、孤立或外来的库文件族。提供 SQL 执行、显式事务、预编译语句、参数绑定、行游标与调用方操作注册入口；默认 RepeatableRead 显式事务读 begin 快照、auto-commit 读为语句视图；RR/Serializable 事务的冲突毒化使后续语句、游标打开与提交返回 SQLSTATE `40001`，毒化提交沿回滚整笔收尾；显式事务句柄须归属当前库，丢弃、失败或取消后按终局回收清理；`commit` 返回 `CommitOutcome`（组决议已持久而成员未收敛为 `CommittedLocalPending`），WAL 粘性失败后写语句、`begin` 与 `commit` 返回该 WAL 错误、读语句继续。`checkpoint` 与 `close` 在会话闸门下暂停 WAL 刷盘并完成生命周期收口：存在未决事务组时返回 `PendingTransactionGroups` 且不截断 WAL，`close` 无论 checkpoint 结果均执行 WAL shutdown（单侧失败直接返回，两侧均失败合并为 `CloseFailed`）且不释放 advisory 文件锁——锁由打开的存储句柄持有并被全部 `Database` 克隆共享，随最后一个句柄丢弃或进程退出释放。库级写闸门同时提供独占与共享写持有的预算等待（同一 `DatabaseLocked` 面、无 SQLSTATE），写闸门在事务终态可见性更新或回收清理完成后交接；`backup_to` 在停写窗口内产出完整副本并返回窗口内逐基表行数取样，停写窗口与共享 DDL 互斥，单 `.db` 副本可独立以只读/读写打开。
- **边界**：不负责 SQL 解析、计划或执行器内部逻辑，也不定义页格式与 WAL 帧布局；这些由 MOD02、MOD03、MOD04、MOD05 与 MOD07 承担。
- **关联**：MOD02、MOD06、MOD07
