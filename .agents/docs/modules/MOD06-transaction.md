# MOD06 事务与 MVCC

- **状态**：active
- **路径**：`src/transaction/`
- **职责**：维护事务生命周期、快照与版本可见性，以及多文件组提交协调。
- **行为**：事务 id 单调分配并按恢复水位推进；begin/commit/abort 以 WAL 为持久化来源，提交写 `CommitTxn` 并等待持久化。`IsolationLevel` 支持默认 RepeatableRead、ReadCommitted 与 Serializable：ReadCommitted 使用语句开始快照判定可见性；Serializable 显式事务使用 begin 快照（不读未提交写、可读己之写），只读事务不因并发提交中止，首写之前有写者提交时以 SQLSTATE `40001` 中止并毒化（后续语句与 COMMIT 均 `40001`、ROLLBACK 成功、整笔重试），毒化提交按组合同中止全部参与文件；版本链与墓碑守卫决定行可见性，回滚恢复版本与索引键。事务会话状态机约束 begin/commit/rollback 的合法顺序，会话错误保留既有文案并仅在串行化失败携 SQLSTATE `40001`；组提交协调多文件 prepare/decision/commit/unwind，并维护按库的未决集合。
- **边界**：不实现 SQL、算子或页编码；WAL 编码与恢复重放由 MOD07 负责，事务可见性规则之外的执行语义由 MOD04 承担。
- **关联**：MOD01、MOD05、MOD07
