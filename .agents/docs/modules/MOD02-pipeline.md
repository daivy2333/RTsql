# MOD02 SQL 执行管道

- **状态**：active
- **路径**：`src/pipeline.rs`、`src/plan_cache.rs`
- **职责**：编排 SQL 从解析、计划到执行的语句级流程，并管理缓存与事务归属。
- **行为**：解析、计划、执行三阶段串联；参数化执行、预编译计划、查询行游标与多语句拒绝走同一入口。DML 按语句包裹隐式事务并在失败时回滚，DML 执行器接入语句快照；DDL 执行后通过 schema 版本戳失效计划缓存；CTAS 与 INSERT … SELECT 由混合臂完成。默认 RepeatableRead/ReadCommitted 下 auto-commit 写语句按形状分派写闸门：DML/CALL 取独占串行，DDL 取共享并与独占持有者互斥（DDL 之间按既有按表在途窄化合同并发）；Serializable 下全部写形状取独占，显式事务首写与路由附加 DML 目标保持独占，只读会话的 SQLSTATE `25006` 写形状拒绝面不变。RR/Serializable 下显式事务首写冲突以 SQLSTATE `40001` 中止并毒化（零写入），毒化检查覆盖后续语句、游标打开与提交，普通约束错误与 `DatabaseLocked` 分流不变。ATTACH 限定名按路由把语句分派到附加库，`CALL` 在等待点让出并加入本次提交或跨文件组。auto-commit 隐式事务提交按提交点划分取消终局并与重开恢复一致（提交点前取消/失败回滚清理，提交点后取消由终局任务完成）；组提交决议已持久而成员未收敛时以 `commit committed; local convergence pending: <tx ids>` 错误结果（无 SQLSTATE）暴露，WAL 粘性失败后写语句返回 WAL 错误而读语句继续。
- **边界**：不实现语法与名称解析、算子执行或页级存储；不提供 CLI 渲染与网络协议。计划缓存只做内存级计划复用，不持久化。
- **关联**：MOD03、MOD04、MOD05、MOD06、MOD07
