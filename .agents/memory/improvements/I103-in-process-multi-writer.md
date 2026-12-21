# I103 进程内多写者

- **方向**：同一个库句柄上的多个写事务，分两级。L2 是进程内写者闸：第二个写事务排队串行，落点在 `Database::begin()` 与 auto-commit 路径的 begin 调用，闸的持有期覆盖整个写事务，取消与失败路径必须释放闸。L3 是行级冲突检测：先提交者胜或冲突即中止，另有唯一索引的并发插入仲裁、目录写路径串行、DDL 与 DML 并发的语义。L3 等真实并发写负载数据再做。跨进程多写不做。
- **依据**：SNAPSHOT 声明不提供多写者并发模型，所以这是方向而不是缺陷。`Database::begin()` 不检查是否已有活跃写事务（`src/database.rs:938-940`、`src/transaction/manager.rs:87-103`）；版本记录只按事务记账，没有写-写冲突检测（`src/transaction/manager.rs:236` `record_version`）；索引写侧有 `write_gate` 串行化的先例（`src/storage/btree/index_manager.rs:165`）。原定前置「MS60 收尾之后」已于 2026-11-29 满足。
- **影响**：事务开始路径、取消与失败路径、L3 涉及的 MVCC 可见性判定与唯一索引。它与单写者守卫是同一问题的两种答案：守卫是第二个写事务到来时拒绝且不等待，L2 是排队；两者先后实施会改两次语义，先定语义再动手。并发 `Database::begin()` 的实际后果还没有复现，复现结果是定先后顺序的依据。
- **状态**：promoted（L2 写者闸门 2026-11-30 随 MS62 交付——库级写闸门独占/共享双持有类别，第二写事务排队、超时 `DatabaseLocked`；L3 行级冲突检测 2026-12-04 并入 MS68 可串行化隔离，2026-12-21 随 MS68 收尾交付——Serializable 下冲突事务以 SQLSTATE `40001` 中止并整笔重试，未放开并行多写者；并行多写者部分仍未承诺、未排期，仍在 D-candidates；原登记 2026-11-29 用户确认，来源分析 `.agents/analysis/2026-11-29-engineering-directions-and-user-defined-semantics.md`「多写并发」节；2026-12-18 用户批准路线，并行多写者部分列入 D-candidates，未排期）
