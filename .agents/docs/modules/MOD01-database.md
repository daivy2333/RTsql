# MOD01 数据库协调器

- **状态**：active
- **路径**：`src/database.rs`
- **职责**：协调数据库打开、会话、事务、checkpoint、备份与跨库路由的库级入口。
- **行为**：`open` 家族支持明文/加密、只读、`:memory:`、锁等待预算与 RepeatableRead/ReadCommitted/Serializable 隔离级别，打开时执行 WAL 恢复并拒绝残缺、孤立或外来的库文件族。提供 SQL 执行、显式事务、预编译语句、参数绑定、行游标与调用方操作注册入口；Serializable 事务的冲突毒化使后续语句、游标打开与提交返回 SQLSTATE `40001`，毒化提交沿回滚整笔收尾；`checkpoint` 与 `close` 在会话闸门下暂停 WAL 刷盘并完成生命周期收口。库级写闸门区分独占与共享写持有（Serializable auto-commit 写取独占类），冲突按锁等待预算返回 `DatabaseLocked`；`backup_to` 在停写窗口内产出完整副本并返回窗口内逐基表行数取样。
- **边界**：不负责 SQL 解析、计划或执行器内部逻辑，也不定义页格式与 WAL 帧布局；这些由 MOD02、MOD03、MOD04、MOD05 与 MOD07 承担。
- **关联**：MOD02、MOD06、MOD07
