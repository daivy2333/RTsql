# Iteration 000 / Cycle 000: 单文件 Serializable 合同

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T1, T2, T3, T4
- Inherited scope: proposal 的 R1–R7、R9、R10；design 的 D1–D8、D10–D12；MS68 的 Scope 中单文件部分与 `Database::open_with_isolation` 入口。
- Excluded scope: 多文件组中止（T5/Iteration 001）、收尾全量（T6）、默认级别 auto-commit 并发写缺陷修复（Issue 候选，另案）、并行多写者、语句级隔离入口、DDL 串行化、跨文件快照一致性。

**Objective**

单库句柄上的 Serializable 合同完整可用并自证：级别可打开；显式事务读 begin 快照；begin 之后有写者提交时后写者首写以 SQLSTATE 40001 中止、事务毒化、回滚可整笔重试；auto-commit 写语句按独占闸门串行等价；默认 RR/RC 行为不变；会话提交面携 40001；README 与实际行为一致。

**Investigation Facts**

- Starting point: 主仓库 master `d73e848`（只读）；本 worktree `/home/daivy/orca/workspaces/RTsql/2026-12-14-ms68-serializable-isolation`，分支 `changes/2026-12-14-ms68-serializable-isolation` 已检出，基点 `d73e848`。工作区起始干净；无 `target/` 构建缓存（首次测试构建约 35s）。工具链 cargo 1.99.1。
- 规划期并发复现（临时测试文件已删除，输出如下；本轮不需要重跑）：

```
CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test plan_repro_ms68 -- --test-threads=1 --nocapture
```

  - 显式事务丢失更新：`t(1,1)`，tx1/tx2 各读 1，tx1 写 2 并提交，tx2 写 2 并提交 → `reads=(1,1) w1_ok=true c1_ok=true w2_ok=true c2_ok=true final=2`（串行等价应为 3）。
  - 显式事务写偏斜：`(1,0),(2,0)`，tx1 读 id=2、tx2 读 id=1，各自写对方读过的行，tx1 先提交 → `final=[1,1]`（不变量 `n1+n2<=1` 被破坏）。
  - RR 显式事务无快照：begin 读 0；auto-commit 写 5；再读 → `before=0 after_interleaved_commit=5`。
  - auto-commit 并发同行自增（`tokio::join!` 两条 `UPDATE t SET n=n+1`）：新库 8/8 轮一条成功、另一条 `Execution error: Key not found`（终值 1）；同一库后 4 轮两条都 Ok 但 `SELECT id,n FROM t` 返回两行同一主键 `[[1,1],[1,1]]`。
  - auto-commit 同主键并发插入：第二条稳定 `Execution error: Duplicate key`（无 SQLSTATE）。

- Current-State Evidence（全部为本次实际阅读的代码）：
  - `src/transaction/mod.rs:20-32` — `IsolationLevel { RepeatableRead(default), ReadCommitted }`；`Default` 派生，打开时固定（`src/database.rs:299` 注释与字段 `isolation: IsolationLevel`）。
  - `src/database.rs:549-559` — `open` 委托 `open_with_isolation(path, RepeatableRead)`；`open_with_isolation` 接受任意 `IsolationLevel`。
  - `src/database.rs:1015-1030` — `statement_snapshot(reader_tx_id)`：RR → `None`；RC → `Snapshot::statement_view(allocator current, reader_tx_id.unwrap_or(0), active)`。消费点：`src/pipeline.rs:1826`（in-tx INSERT SELECT 源）、`src/pipeline.rs:1919`（in-tx 通用臂，含 DML）、`src/pipeline.rs:1031`（auto-commit 查询臂）、`src/pipeline.rs:1308`（CTAS 源）、`src/pipeline.rs:2434`（游标）、`src/pipeline.rs:4290`（ANALYZE 扫描）、`src/pipeline.rs:3055-3064`（参与库扫描快照）、`src/pipeline.rs:3269`（CALL 操作上下文）。
  - `src/transaction/snapshot.rs` — `Snapshot::new(tx_id, active_tx_ids)`（事务快照，`high_water = tx_id`）；`statement_view(high_water, self_tx_id, active)`；`is_visible` / `is_visible_self` / `contains_active_tx`。执行器按 `Option<Snapshot>` 消费（`src/executor/data_scan.rs:537-553` 等）。
  - `src/transaction/manager.rs:55-111` — `TransactionManager { tx_id_allocator, active_tx_ids: RwLock<HashSet<u64>>, tx_versions: RwLock<HashMap<u64, HashMap<String, HashSet<RowId>>>>, wal_buffer }`；`begin`：分配 id → WAL `BeginTxn` → 读活跃集 → 插入自身 → `Snapshot::new(tx_id, active)`（读活跃集与插入分两次取锁）。
  - `src/transaction/manager.rs:110-165` — `commit`：WAL `CommitTxn` + `append_commit_and_wait`（持 session gate）→ `commit_mark_versions` → 活跃集移除（`AlreadyCommitted` 面）→ 清 `tx_versions`。
  - `src/transaction/manager.rs:176-205` — `abort_by_id`：WAL `AbortTxn` → `abort_cleanup_versions` → 活跃集移除（`AlreadyAborted` 面）→ 清 `tx_versions`。
  - `src/transaction/manager.rs:297-304` — `commit_by_id`（组提交成员路径）：只移出活跃集（`NotFound` 面），不清 `tx_versions`；`src/transaction/manager.rs:308-325` — `commit_mark_versions` 逐 RowId 写 `commit_tx_id`。
  - `src/transaction/group.rs:190-230` — `commit_member`：`CommitTxn` 检查等待 → `commit_mark_versions` → `commit_by_id`；`commit_group` 的决议后段以 `tokio::spawn` 分离执行；`wait_group_members_resolved`（`src/database.rs:522-545`，5s 有界轮询）只观察"活跃集为空"。
  - `src/database.rs:1875-1918` — 写闸门预算等待：独占 `acquire_write_gate()` 与共享 `acquire_write_gate_shared()`，超预算 `StorageError::DatabaseLocked("write gate held by another writer: <path>")` → `SqlError { sqlstate: None }`。
  - `src/database.rs:1923-1950` — `tx_write_gate_held` / `register_tx_write_gate` / `release_tx_write_gate`（`in_tx_write_guards: Arc<Mutex<HashMap<u64, OwnedRwLockWriteGuard<()>>>>`）。
  - `src/pipeline.rs:646-655` — auto-commit 叶：写形状取**共享**闸门，持有至语句函数返回（DML 分支的 `target_db.commit(tx)` 在函数内完成）；读计划不取。
  - `src/pipeline.rs:1705-1716` — in-tx 叶：写形状且本事务未持闸门 → `acquire_write_gate()` 独占并 `register_tx_write_gate(tx_id, guard)`（持至事务终结）；`WriteGatePolicy::Held` 的递归调用不重取。
  - `src/pipeline.rs:934-936` — auto-commit 路由 DML 的附加目标闸门：目标库取**共享**；`src/pipeline.rs:1741-1743` — in-tx 附加目标取**独占**。
  - `src/database.rs:1151-1200` — `commit_dispatch`：先 `take_in_tx_participants` + `release_tx_write_guards_for`（释放先于提交）→ 单文件 `transaction_manager.commit` + `maybe_auto_checkpoint`，或组路径 `commit_with_participants`（`commit_group` + `wait_group_members_resolved` + `maybe_auto_checkpoint`）。
  - `src/database.rs:1225-1235` — `reclaim_implicit_tx` 也是一条事务终结路径（释放闸门 → 中止）；auto-commit 语句的作用域守卫只在语句 future 被放弃时触发。
  - `src/pipeline.rs:2310-2321` — `storage_error_sqlstate` 单点映射（53200/23514/23503/2BP01，其余 None）；`src/pipeline.rs:2326-2337` `executor_creation_error`、`src/pipeline.rs:2345-2352` `write_row_execution_error`。
  - `src/result.rs:25-43` — `SqlOutcome::{Rows, AffectedRows}`、`SqlError { message, sqlstate: Option<String> }`。
  - `src/transaction/session.rs:48-78` — `TransactionSession::{begin,commit,rollback} -> Result<(), String>`；错误文案即合同（`transaction already active`、`no active transaction`）。
  - `src/cli/mod.rs:1308-1327` — 事务语句错误臂 `Err(message) => Err(StatementFailure::Sql(message, None))`（不透传 SQLSTATE）。
  - `README.md:326`、`README.md:439`、`README.zh-CN.md:326`、`README.zh-CN.md:439` — 当前声称 serializable 不可用。
  - 既有测试夹具：`tests/isolation_level_test.rs`（RC，`#![cfg(feature = "network")]` 仅因 `to_response`）；`tests/single_writer_guard_test.rs`（写闸门、`SqlOutcome` 直读、`Database::open_with_lock_wait`）；`tests/cross_db_dml_test.rs:1436-1449`（`parse_sql` + `plan_stage_routed` + `execute_stage_routed` 的 lib 路由夹具）。

- 已确认的实现约束：
  - 写闸门与 `TransactionManager` 都是每 `Database` 实例一份；克隆句柄共享 `Arc`；ATTACH 附加库是独立实例（各自闸门/账面）。
  - 事务 id 单调分配、`advance_past` 保证跨重开不复用；auto-commit 语句各自 begin/commit。
  - 普通语句失败不中止显式事务（既有语义），`TransactionManager` 当前不检查语句是否存在/活跃就接受 `execute_in_tx(tx_id)`。
  - 既有 `Database::execute_in_tx` 只传 `tx_id`，不传 `Transaction`；in-tx 读快照只能按 `tx_id` 查表获得。

**Implementation Guidance**

1. 任务顺序 T1 → T2 → T3 → T4。T1 的账面/枚举是其余任务的前置；T4 依赖 T2 的 `StorageError::SerializationFailure`。
2. 账面改造只动 `TransactionManager` 内部，保留既有错误面：`AlreadyCommitted`、`AlreadyAborted`、`NotFound` 的触发条件与文案不变。`active_transactions()` 仍是只读访问器（组等待、回收、RC 语句视图都消费它）。
3. 冲突判据只使用 `TxRegistry.write_epoch`，不引入读写集、行锁、后台检测。首写校验点固定在 `src/pipeline.rs:1705-1716` 的闸门取得之后、`register_tx_write_gate` 之前；校验失败时 guard 直接 drop（不登记），不得把闸门留在毒化事务名下。
4. 毒化标记随 `abort_by_id` / `commit` / `commit_by_id` 清理；毒化检查在 in-tx 叶第一行（先于只读拒绝与写闸门），保证毒化事务不排队、不产生任何副作用。
5. Serializable 的写闸门释放推迟：单文件路径在 `transaction_manager.commit` 返回后、`maybe_auto_checkpoint` 之前释放；组路径在 `wait_group_members_resolved` 返回后、`maybe_auto_checkpoint` 之前释放；失败路径也要释放。锁序 `write_gate → session_gate` 不变。
6. auto-commit 叶的闸门类别按 `database.isolation` 分派（Serializable → 独占，其余 → 共享）；`WriteGatePolicy::Held` 的递归不重取。附加目标闸门用会话主库的 `isolation` 判定（与主库同点）。
7. 测试集中在新文件 `tests/serializable_isolation_test.rs`（无 feature 门控，用 `SqlOutcome`/`SqlError` 直读，夹具仿 `tests/single_writer_guard_test.rs`）；manager/session 单测留在各自 `#[cfg(test)]` 模块。不要重建规划期的临时复现文件——其输出已记在本 Plan Context，常驻测试只断言目标合同与"默认级别不变"。
8. 不修改执行器树、`Snapshot` 可见性公式、WAL 记录格式、组提交协议、DDL 语义；不做顺带清理或格式化。

**Task Definitions**

### T1: Serializable 级别、begin 快照与原子事务账面

- Requirement/Scenario: R1（S1、S13）、R2（S1、S4）、R9 的默认不变部分（S9）；proposal S10。
- Depends on: None
- Targets: `src/transaction/mod.rs::IsolationLevel`；`src/transaction/manager.rs::TransactionManager`（`TxRegistry { active: HashSet<u64>, write_epoch: u64 }`、每事务账面 `SerialContext { snapshot: Snapshot, begin_write_epoch: u64 }`、`begin`、`tx_snapshot`、`commit`、`commit_by_id`、`abort_by_id`）；`src/database.rs::statement_snapshot`。
- Current behavior: 没有 `IsolationLevel::Serializable`（compile RED）；RR 显式事务的每条语句 `statement_snapshot` 返回 `None`，跨语句读到新提交（复现 3：`before=0 after_interleaved_commit=5`）；`begin` 分两次取锁读活跃集与插入自身。
- Required behavior:
  - `IsolationLevel` 增加 `Serializable` 变体（非 default）；`Database::open_with_isolation(path, Serializable)` 成功，`db.isolation == Serializable`，auto-commit 与显式事务读写照常。
  - `begin` 在**一次** `registry` 写锁内读取 `active` 与 `write_epoch`、插入自身，然后构造 `Snapshot::new(tx_id, active)`，并登记每事务账面 `(snapshot, begin_write_epoch)`。
  - Serializable 下 `statement_snapshot(Some(tx_id))` 返回该事务的 begin 快照（克隆）；`statement_snapshot(None)` 返回 `Snapshot::statement_view(current_tx_id, 0, active)`（与 RC 语句视图同型）。RR → `None`、RC → 语句视图，均逐字节不变。
  - 每事务账面在 `commit` / `commit_by_id` / `abort_by_id` 全部移除；`write_epoch` 仅在"该事务记录过版本且成功移出活跃集"时 +1（T1 只建立字段与递增点，不消费判据）。
  - 既有错误面（`AlreadyCommitted` / `AlreadyAborted` / `NotFound`）触发条件与文案不变。
- Preserve: RC 语句视图语义；RR `None` 语义；`Transaction` 公开 API 与 `snapshot()` 访问器；`active_transactions()` 只读语义；WAL `BeginTxn`/`CommitTxn` 顺序与 session gate 归属。
- Forbidden: 不改 `Snapshot` 的可见性公式；不改执行器树；不引入读写集/行锁/后台任务；不改 `Database::begin` 签名。
- Test: `tests/serializable_isolation_test.rs` 新增 `serializable_level_opens_and_commits`、`serializable_tx_reads_its_begin_snapshot`、`serializable_tx_reads_its_own_writes`、`serializable_commits_before_begin_are_visible`、`repeatable_read_keeps_latest_commit_visibility`、`serializable_empty_transactions_clean_up`；`src/transaction/manager.rs` 单测 `tx_serial_context_removed_on_commit_and_abort`、`write_epoch_advances_only_for_versioned_commits`。
  RED：未加变体时 compile FAIL（`IsolationLevel::Serializable` 不存在）；加变体后 `serializable_tx_reads_its_begin_snapshot` 失败（第二次读得 5，期望 0）。
  GREEN：`CARGO_TERM_COLOR=never cargo test --test serializable_isolation_test -- --test-threads=1` 全绿；`cargo test --lib -- --test-threads=1` 全绿。
  失败含义：快照未生效、账面未清理或默认级别语义被改动。
- Additional verification: 无。

### T2: 首写冲突校验、40001 中止与毒化合同

- Requirement/Scenario: R3（S2、S3）、R4（S8）、R5（S4）、R7（S6）、R9（S9）。
- Depends on: T1
- Targets: `src/transaction/manager.rs`（`write_epoch` / `begin_write_epoch` 校验、毒化集合与清理）；`src/pipeline.rs::execute_stage_in_tx_routed_gated`（毒化检查、闸门取得后的首写校验、SQLSTATE 常量与错误文案）、`src/pipeline.rs::storage_error_sqlstate`；`src/storage/error.rs::StorageError`（`SerializationFailure` + `sqlstate()`）；`src/database.rs::commit_dispatch`（毒化提交的回滚 + `SerializationFailure`；Serializable 的闸门延迟释放）。
- Current behavior: 首写不校验，两笔都提交（复现 1/2）；`commit_dispatch` 先释放写闸门再写 WAL/标记版本；`StorageError` 无串行化变体，`storage_error_sqlstate` 无 40001。
- Required behavior:
  - Serializable 显式事务的首条写形状语句在取得独占闸门后、`register_tx_write_gate` 之前校验 `tx.begin_write_epoch == registry.write_epoch`；不相等 → 不登记 guard（直接 drop）→ 标记该 tx 毒化 → 返回 `SqlError { message: "serialization failure: transaction <id> conflicts with a transaction committed after it began; retry the transaction", sqlstate: Some("40001") }`；语句零写入。
  - 毒化事务：in-tx 叶入口第一行检查，任何语句返回 `SqlError { message: "serialization failure: transaction <id> was aborted by a serialization conflict; roll back and retry the transaction", sqlstate: Some("40001") }`。
  - 毒化事务 `commit`：执行既有回滚路径（主库 + 参与清单，见 `rollback`），返回 `StorageError::SerializationFailure("transaction <id> was aborted by a serialization conflict")`；`StorageError::sqlstate()` 对变体返回 `Some("40001")`；`storage_error_sqlstate` 映射 40001。
  - 毒化事务 `rollback`：成功，清理毒化与事务账面。
  - Serializable 提交的闸门释放：单文件在 `transaction_manager.commit` 返回后、`maybe_auto_checkpoint` 前释放；组路径在 `wait_group_members_resolved` 后、`maybe_auto_checkpoint` 前释放；提交失败路径同样释放。RR/RC 的"释放先于提交"顺序不变。
  - 非 Serializable 路径不产生 40001。
- Preserve: `DatabaseLocked` 文案与 `sqlstate: None`；语句级失败不中止事务（普通错误）；`commit_dispatch` 组路径两阶段协议与 `maybe_auto_checkpoint` 顺序合同；`ROLLBACK`/`reclaim_implicit_tx` 的闸门释放纪律。
- Forbidden: 提交时延后校验（必须首写）；行级读写集；把 `DatabaseLocked` 改成 40001；改 executors；改 WAL。
- Test: `tests/serializable_isolation_test.rs`：`serializable_lost_update_aborts_later_writer`、`serializable_write_skew_aborts_later_writer`、`serializable_sequential_writers_both_commit`、`serializable_read_only_tx_survives_concurrent_commit`、`serializable_conflicted_tx_poisons_until_rollback`、`serializable_gate_timeout_stays_database_locked_then_conflict`、`repeatable_read_never_reports_serialization_failure`、`serializable_duplicate_key_keeps_transaction_alive`。
  RED：`serializable_lost_update_aborts_later_writer` 失败（第二笔写返回 `Ok`、终值 2、无 40001）。
  GREEN：同一命令全绿；断言点包括 `err.sqlstate == Some("40001")`、先提交者终值保持、毒化后 SELECT 与 COMMIT 均 40001、ROLLBACK 成功、重试得到串行等价终值（丢失更新重试后 3）。
  失败含义：冲突未检出、毒化合同不闭合或闸门释放顺序导致等待者读到旧账面。
- Additional verification: S6 的"先超时后冲突"路径必须在同一用例内覆盖：预算 `Some(0)` 打开、tx1 持闸门时 tx2 写 → `DatabaseLocked`；tx1 提交后 tx2 原事务重试 → 40001；回滚后新事务成功。

### T3: auto-commit 形态的串行化

- Requirement/Scenario: R6（S5）、R7（S6）。
- Depends on: T1
- Targets: `src/pipeline.rs::execute_stage_routed_gated`（写形状闸门类别按 isolation 分派）、`src/pipeline.rs` DML 分支附加目标闸门（`src/pipeline.rs:934-936`）。
- Current behavior: auto-commit 写语句取共享闸门；并发同行自增出现 `Key not found`（新库 8/8 轮）或同一主键重复可见行（同一库后 4 轮），终值非串行等价。
- Required behavior: Serializable 下 auto-commit 写形状语句取**独占**闸门（含附加目标），持至语句完成（含其 `commit`）；并发同行自增两条都成功、终值 2、`SELECT` 恰一行；默认 RR/RC 仍取共享闸门（行为不变）；读语句仍不取闸门。
- Preserve: MS62 D15 共享类语义（默认级别）；`WriteGatePolicy::Held` 不重取；`DatabaseLocked` 文案。
- Forbidden: 把读语句纳入闸门；改 in-tx 首写独占语义；为 auto-commit 引入 epoch 校验。
- Test: `tests/serializable_isolation_test.rs`：`serializable_auto_commit_increments_are_serial`（同一库 10 轮重置后 `tokio::join!` 两条自增；每轮断言两条 `Ok`、`SELECT id,n FROM t` 恰一行 `(1,2)`）、`serializable_auto_commit_write_times_out_to_database_locked`（预算 0，tx1 持闸门，auto-commit 写 → `DatabaseLocked`；tx1 提交后同语句成功）。
  RED：`serializable_auto_commit_increments_are_serial` 失败（至少一轮出现 Err 或终值 ≠ 2 或行数 ≠ 1）。
  GREEN：同一命令全绿。
  失败含义：闸门类别未按 isolation 分派，或附加目标仍取共享类。
- Additional verification: 无。

### T4: 会话面 SQLSTATE 与用户可见文档

- Requirement/Scenario: R4 的会话面（S8）、R10。
- Depends on: T2
- Targets: `src/transaction/session.rs::TransactionSession`；`src/cli/mod.rs` 事务语句错误臂（`src/cli/mod.rs:1308-1327`）；`README.md:326`、`README.md:439`、`README.zh-CN.md:326`、`README.zh-CN.md:439`。
- Current behavior: 会话三方法返回 `Result<(), String>`，CLI 事务语句错误臂传 `sqlstate: None`；README 声称不支持 serializable。
- Required behavior:
  - `TransactionSession::{begin,commit,rollback}` 返回 `Result<(), SqlError>`：`transaction already active` / `no active transaction` 的 message 逐字节不变、`sqlstate: None`；串行化失败时 message 为 `StorageError::SerializationFailure` 的 Display、`sqlstate: Some("40001")`。
  - CLI 事务语句错误臂把 `sqlstate` 透传给 `StatementFailure::Sql`；非 40001 路径可观察行为与退出码不变。
  - README 两处（MVCC 特性行与 Known limitations）改为：Serializable 可经库 API `Database::open_with_isolation` 请求；冲突判据保守（事务 begin 之后有写者提交即中止）、SQLSTATE 40001、整笔事务重试；默认 RepeatableRead 不变；多写者并行与跨进程多写仍不提供。
- Preserve: 会话错误文案；CLI 退出码矩阵与非 40001 文案；`TransactionSession::is_active`/`tx`/`tx_id` API。
- Forbidden: 改错误文案；给 CLI 新增隔离级别打开参数；顺带改 README 其它段。
- Test: `src/transaction/session.rs` 单测 `session_errors_keep_existing_messages`（begin 两次、空 commit/rollback 的 message 与 sqlstate None）、`commit_of_conflicted_tx_reports_sqlstate_40001`（Serializable 库：session begin → 另一事务写并提交 → session 事务写得到 40001 → `session.commit` 返回 `SqlError { sqlstate: Some("40001") }` 且 `is_active() == false`）；`tests/serializable_isolation_test.rs` 不重复会话面。命令：`cargo test --lib -- --test-threads=1`。
  RED：编译失败（返回类型变更后旧断言 `err == "..."` 不兼容为预期 RED 的一部分）；`commit_of_conflicted_tx_reports_sqlstate_40001` 在 T2 未落地前得到 `Ok` 或 `sqlstate: None`。
  GREEN：`cargo test --lib -- --test-threads=1` 与 `cargo test --test cli_session_test -- --test-threads=1` 全绿。
  失败含义：SQLSTATE 未透传或既有文案被改动。
- Additional verification: 人工核对 README 中英文两版与实际合同一致（保守判据、40001、整笔重试、默认级别不变）。

**Invariants**

- 默认 RepeatableRead 与 ReadCommitted 的所有可观察行为不变：快照类别、闸门类别、释放顺序、错误文案、SQLSTATE、退出码。
- 锁序全局唯一 `write_gate → session_gate`；不得在持 session gate 时取 write gate。
- `AlreadyCommitted` / `AlreadyAborted` / `NotFound` 的触发条件与文案不变。
- 事务 id 单调、不复用；`active_tx_ids` 的语义仍是"当前活跃事务"。
- 组提交两阶段协议、`GroupPrepare`/`GroupDecision` 记录、恢复分类不变。
- 40001 只由串行化冲突产生；`DatabaseLocked` 仍无 SQLSTATE。
- 不引入身份/运行归属机制、判定层或测试专用协议。

**Acceptance**

- A1（R1、S1、S13）：`open_with_isolation(Serializable)` 可用；开始前已提交的数据可见；auto-commit 与显式事务可正常读写提交。
- A2（R2、S1、S4）：Serializable 显式事务的两次读之间发生其他事务提交，第二次读仍得到 begin 快照的值；读己之写可见。
- A3（R3、S2、S3）：丢失更新与写偏斜脚本中，后写者的首写返回 40001；先提交者的效果完整保留（丢失更新终值 2，重试后 3；写偏斜终态不破坏不变量）。
- A4（R4、S8）：40001 后该事务的 SELECT 与 COMMIT 均返回 40001、ROLLBACK 成功、整笔无副作用、重试成功。
- A5（R5、S4）：只读 Serializable 事务在并发提交下不中止并读到 begin 快照。
- A6（R6、S5）：Serializable 下并发 auto-commit 自增 10 轮均两条成功、终值 2、恰一行。
- A7（R7、S6）：预算 0 下等待闸门仍是 `DatabaseLocked`；随后重试的冲突是 40001。
- A8（R9、S9）：RepeatableRead 下同一丢失更新脚本两笔都提交、无 40001。
- A9（R10）：README 中英文描述与实际合同一致。
- A10（R4 会话面）：`TransactionSession` 对毒化事务的 commit 返回 sqlstate 40001 且会话已清空。

**Verification**

- 任务内判定：每目标 `CARGO_TERM_COLOR=never cargo test --test <target> -- --test-threads=1`；`--lib` / `--bins` 单独批次。所有断言读取真实入口返回值、SQLSTATE、行集或 `DatabaseLocked` 文案。
- 跨任务/端到端：`tests/serializable_isolation_test.rs` 全部用例覆盖 S1–S6、S8–S13；时序敏感用例（auto-commit 并发自增）固定 10 轮取每轮结果。
- 受影响回归集（本 Iteration 收尾，默认档）：`--lib`、`--bins`、`serializable_isolation_test`、`isolation_level_test`、`explicit_tx_test`、`single_writer_guard_test`、`concurrent_test`、`tx_statement_test`、`cli_session_test`、`statement_cancellation_test`。批间串行、每批 `--test-threads=1`；不取仓库级全量锁（非全量档）。
- 不重复规划期复现（结论已在本 Plan Context）；不建 Evidence 目录。

**Gate 2 Readiness**

PASS（无 BLOCKED，无 SKIPPED）。计划用户批准来源：派发 goal 注入第 1 条；scope 与 MS68 条目一致。RTM 见下：

| Requirement | Task | Test |
|---|---|---|
| R1 | T1 | `serializable_level_opens_and_commits`、`repeatable_read_keeps_latest_commit_visibility` |
| R2 | T1 | `serializable_tx_reads_its_begin_snapshot`、`serializable_tx_reads_its_own_writes`、`serializable_commits_before_begin_are_visible` |
| R3 | T2 | `serializable_lost_update_aborts_later_writer`、`serializable_write_skew_aborts_later_writer`、`serializable_sequential_writers_both_commit` |
| R4 | T2, T4 | `serializable_conflicted_tx_poisons_until_rollback`、`commit_of_conflicted_tx_reports_sqlstate_40001`（lib 单测） |
| R5 | T2 | `serializable_read_only_tx_survives_concurrent_commit` |
| R6 | T3 | `serializable_auto_commit_increments_are_serial` |
| R7 | T2, T3 | `serializable_gate_timeout_stays_database_locked_then_conflict`、`serializable_auto_commit_write_times_out_to_database_locked` |
| R8 | T5（Iteration 001） | `serializable_multifile_conflict_aborts_whole_group`（下一 Iteration） |
| R9 | T1, T2 | `repeatable_read_never_reports_serialization_failure`、`repeatable_read_keeps_latest_commit_visibility`、`isolation_level_test` 回归 |
| R10 | T4 | 人工核对 README 两版（附加验证） |

R8 的 Test 列指向下一 Iteration 的用例名（已在 tasks.md 的 T5 与 Iteration Plan 定义），不是 Missing：本 Iteration 不承担该 requirement。

**Risks and Notes**

- 风险 1（账面改造）：`TxRegistry` 替换活跃集合影响 `commit_by_id`/组等待/回收读取点。若既有错误面或组等待出现回归，按停止条件回报，不得用兼容分支掩盖。
- 风险 2（判据漏检）：若有写路径不经过两叶闸门（例如新增的 CALL 操作内部绕过 `write_row`），首写校验不会触发。执行中发现该形态时停止并按 replan 处理，不临时加判定层。
- 非实质未知项：错误文案措辞（只固定 `serialization failure: ` 前缀与 SQLSTATE）；`SerialContext` 的容器类型（现有 `RwLock<HashMap<…>>` 先例即可）。
- 已知边界（不在本 Cycle）：DDL 不进入冲突判据；跨文件快照一致性沿用 MS20；默认级别 auto-commit 并发写缺陷（复现 4/5）只登记 Issue 候选，不在本 change 修复。
- 组提交路径：`commit_by_id` 当前不清 `tx_versions`（既有行为）。T1/T2 的账面清理必须独立于该字段，不得依赖它被清空；该既有泄漏作为 Issue 候选回报，不在本 Cycle 顺带修改。

## Act Response

- Status: reported

### 实际改动

- T1：`src/transaction/mod.rs` 的 `IsolationLevel` 新增 `Serializable`（非默认）并补充枚举文档；`src/transaction/manager.rs` 以 `TxRegistry { active, write_epoch, contexts, poisoned }` 替换 `active_tx_ids`，新增 `SerialContext { snapshot, begin_write_epoch }`，`begin` 在单次写锁内读取活跃集与写者 epoch、插入自身并登记账面，新增 `tx_snapshot` / `write_epoch` / `first_write_permitted` / `poison` / `is_poisoned`，`commit` / `commit_by_id` / `abort_by_id` 清理账面（`write_epoch` 仅在事务记录过版本且成功移出活跃集时 +1，组路径同规则）；`src/database.rs::statement_snapshot` 在 Serializable 下为显式事务返回 begin 快照、为 auto-commit 返回语句视图（抽出 `statement_view` 复用），RR/RC 分支不变。
- T2：`src/storage/error.rs` 新增 `StorageError::SerializationFailure(String)` 与 `sqlstate()`（40001）；`src/pipeline.rs` 新增 `SERIALIZATION_FAILURE_SQLSTATE`、`serialization_conflict_error`、`serialization_poisoned_error`，`execute_stage_in_tx_routed_gated` 入口增加毒化检查、取得独占闸门后登记前做首写 epoch 校验（失败 drop guard、毒化事务、语句零写入），`storage_error_sqlstate` 映射 40001；`src/database.rs::commit_dispatch` / `commit_with_participants` 让毒化事务 COMMIT 走既有 `rollback` 并返回 `SerializationFailure`，Serializable 写闸门延迟到提交可见性更新 / 组收敛后、`maybe_auto_checkpoint` 前释放（成功与失败路径），新增 `release_group_write_gates`，RR/RC 释放顺序不变。
- T3：`src/pipeline.rs` 新增 `AutoCommitWriteGate`，auto-commit 写形状语句按 `database.isolation` 分派闸门类别（Serializable 独占，RR/RC 共享），附加目标闸门同判；`_guard` 具名字段消除未读取字段警告并保持 RAII 持有。
- T4：`src/transaction/session.rs` 的 `TransactionSession::{begin,commit,rollback}` 改为返回 `Result<(), SqlError>`，固定文案保持 `sqlstate: None`，`StorageError` 经 `session_storage_error` 保留 Display 文本并透传 `sqlstate()`；`src/cli/mod.rs` 事务语句错误臂改为 `StatementFailure::Sql(error.message, error.sqlstate)`；`README.md` 与 `README.zh-CN.md` 的 MVCC 特性行及 Known limitations 两处同步 Serializable 合同；`tests/serializable_isolation_test.rs` 新增 16 个集成用例，`src/transaction/manager.rs` 新增 2 个单测，`src/transaction/session.rs` 新增 2 个单测并更新既有断言。

### 与计划的偏差

无实质偏差。T1–T3 代码与 `tests/serializable_isolation_test.rs` 为上一轮留在 worktree 的本 Cycle 既有产物，本轮逐项核对后沿用，仅修复 `AutoCommitWriteGate` 的新增 `dead_code` 警告并补齐 `IsolationLevel` 文档；T4 按 Task Definition 补齐。README 在 T4 列出的四点外补充“DDL 不在可串行化保证内”，对应 design D10 与 R10 的描述一致性。

### 自检

- 按 Gate 3 任务级清单逐项核对 T1–T4：需求符合、先行测试与 GREEN 证据、计划内改动、错误/边界/状态与生命周期正确、无新增警告、无身份证明机制或判定层。
- 已修复：`AutoCommitWriteGate` 的 `dead_code` 警告（具名 `_guard` 字段）；`IsolationLevel` 枚举文档补齐 Serializable；T4 既有 session 单测断言随返回类型改为 `.message` 与 `sqlstate: None`。
- 遗留 Minor：无。

### 验证

- TDD RED：新增 T4 用例后执行 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --lib -- --test-threads=1`，编译失败（`Result<(), String>` 无 `message` / `sqlstate` 字段，15 errors），符合 T4 预期 RED；实现后 GREEN。
- 受影响回归集（默认档，非全量，不取 `full-test.lock`；每批独立调用、`--test-threads=1`、批间串行）：
  - `--lib`：625 passed; 0 failed; 1 ignored
  - `--bins`：0 passed; 0 failed
  - `--test serializable_isolation_test`：16 passed; 0 failed
  - `--test isolation_level_test`：9 passed; 0 failed
  - `--test explicit_tx_test`：首跑 20 passed; 1 failed（既有用例 `rollback_of_update_then_delete_restores_pre_update_version`，回滚后点查返回两行同主键）；按不稳定验证规则复核该用例单跑通过（1 passed; 0 failed），按复核通过处理并注明首跑失败
  - `--test single_writer_guard_test`：18 passed; 0 failed
  - `--test concurrent_test`：10 passed; 0 failed
  - `--test tx_statement_test`：21 passed; 0 failed
  - `--test cli_session_test`：47 passed; 0 failed
  - `--test statement_cancellation_test`：9 passed; 0 failed
- README 人工核对：中英文两版的 MVCC 特性行与 Known limitations 行均与实际合同一致（保守判据、SQLSTATE 40001、整笔重试、默认 RepeatableRead 不变、并行多写者与跨进程多写不提供、DDL 不保证）。
- Acceptance 覆盖：A1–A8、A10 由 `serializable_isolation_test` 与 `--lib` 用例直接覆盖；A9 由上述人工核对确认。

### Experience Candidates

- Issue：默认 RepeatableRead 下 auto-commit 并发同行写缺陷（新库 `tokio::join!` 两条自增出现 `Key not found`，同库出现同一主键重复可见行；证据见本 Cycle Plan Context `Investigation Facts`）。当前 change 范围外，未修复。
- Issue：组提交成员路径 `TransactionManager::commit_by_id` 只移出活跃集、不清 `tx_versions`，组提交后版本条目残留（既有行为，`src/transaction/manager.rs`；证据见本 Cycle Plan Context `Risks and Notes`）。当前 change 范围外，未修复。
- Issue（疑似非确定性缺陷）：`tests/explicit_tx_test.rs::rollback_of_update_then_delete_restores_pre_update_version` 首跑在 RepeatableRead 回滚 update+delete 后点查返回两行 `(1,"a")`，单用例复核通过；根因未确认，证据为本 Cycle 验证记录。当前 change 范围外，未修复。

### 未解决问题

- `explicit_tx_test` 首跑失败现象未定位根因（复核通过）；如后续复现需按缺陷流程排查。
- 无本 Cycle 范围内的阻塞或未完成项。

## Plan Review

- Review Result: rework-required

**Findings**

- 阻断项（偏差原因：Plan 遗漏）——R4/A4/D3 的“毒化事务无处可用（含读）”未在公开游标入口成立。`Database::open_rows_in_tx`（`src/database.rs:1104-1110`）与 `Database::open_rows_in_tx_with_params`（`:1113-1120`）委托 `pipeline::open_rows`（`src/pipeline.rs:2497-2527`）；后者在 `prepare_cursor_plan`（`:2440`）后只做只读拒绝、行产出检查、`statement_snapshot(tx_id)`（`:2517`）与 `create_executor_from_plan`，没有 `is_poisoned` 检查。Serializable 下 `statement_snapshot(Some(tx_id))` 返回留存的 begin 快照（`src/database.rs:1029-1039`，`poison` 只登记毒化集合不移除账面，`src/transaction/manager.rs:315-323`），故毒化事务可打开游标读取旧行。T2 的毒化检查只落在 `execute_stage_in_tx_routed_gated` 首行（`src/pipeline.rs:1756-1763`）；`Database::execute_in_tx`、`execute_in_tx_with_params`、`PreparedStatement::execute_in_tx` 均经该叶，唯有游标入口绕过。Act 按 T2 Targets 实施，缺口来自 Plan 的 Targets 只列执行叶、未列 `open_rows`（Plan Context Investigation Facts 已记录游标是 `statement_snapshot` 消费点），因此需要新 repair item 与目标函数，不能留在当前 Cycle 作为无需新执行依据的修复。定向复现见 Evidence，实际输出 `Ok([[Int(0)]])`，期望 SQLSTATE `40001`。
- 非阻塞 Minor（偏差原因：Act 偏离，局部重复）——`src/storage/error.rs:236-241` 的 `StorageError::sqlstate()` 直接返回 `Some("40001")`，而 `src/pipeline.rs:1153` 已定义 `SERIALIZATION_FAILURE_SQLSTATE = "40001"`；design D4 要求 SQLSTATE 常量在 pipeline 单点定义、不多处散写字符串。行为与现有测试一致，不阻塞 Acceptance，本 Cycle 不要求修复。
- 声明一致与范围：Act 提交 `3616f10` 的 11 个文件与 Act Response 逐项一致（`src/transaction/{mod,manager,session}.rs`、`src/storage/error.rs`、`src/database.rs`、`src/pipeline.rs`、`src/cli/mod.rs`、`README.md`、`README.zh-CN.md`、新增 `tests/serializable_isolation_test.rs` 与 Cycle 记录）。T1–T3 实现与 T4 会话/CLI/README 同步经独立阅读核对：16 个集成用例与 manager 2 个、session 2 个单测均在对应位置；默认 RR/RC 分支未改动其快照、闸门类别与释放顺序；README 两版 `:326` 与 `:439` 的 Serializable 描述与实际合同一致（保守判据、40001、整笔重试、默认级别不变、DDL 不保证）。分支 diff 中 `AGENTS.md` 来自既有模板同步提交 `928feac`，规划产物来自 `e70731e`，均非 `3616f10` 的产品改动。未发现身份证明机制、判定层或任务之外的功能扩张。
- 验证沿用：父 Act Response 的受影响回归集结论（`--lib` 625 passed / 0 failed / 1 ignored、`--bins` 0/0、`serializable_isolation_test` 16/0、`isolation_level_test` 9/0、`single_writer_guard_test` 18/0、`concurrent_test` 10/0、`tx_statement_test` 21/0、`cli_session_test` 47/0、`statement_cancellation_test` 9/0；`explicit_tx_test` 首跑 20/1 后按不稳定规则复核通过）覆盖的代码未变化，按验证规则沿用，不重复运行。Plan Review 只对 Act 未覆盖的新增疑点（毒化事务游标入口）补了一次定向实跑，并在完成后删除临时测试文件、恢复工作区干净。
- Issue 候选去重（独立核对实际代码与主仓库 Issue 条目）：Act 报告的三项均与既有 Issue 同一根因，不产生新候选。候选 1（默认 RepeatableRead 下 auto-commit 并发同行写）对应 ISS85：同一 `tokio::join!` 自增复现与共享类写闸门机制，当前 T3 只对 Serializable 改独占，默认级别未变；候选 2（`commit_by_id` 不清 `tx_versions`）对应 ISS86：当前 `commit_by_id`（`src/transaction/manager.rs:400-416`）仍只清活跃集/账面/毒化，不清 `tx_versions`，T1 账面清理独立于该字段；候选 3（`explicit_tx_test::rollback_of_update_then_delete_restores_pre_update_version` 回滚后重复行）对应 ISS109：同一测试与同一现象，ISS109 已以 `HashSet` 迭代顺序导致 `restore_tombstone_index_entries` 重复还原索引条目定位根因，首跑偶发失败与复核通过吻合。三项均在当前 change 范围外，不登记项目级 Issue 文件。

**Acceptance Gaps**

- A4 / R4（S8）/ design D3 未满足：毒化 Serializable 事务经公开游标入口 `Database::open_rows_in_tx` / `Database::open_rows_in_tx_with_params` 仍返回游标并读到 begin 快照行，而不是返回携带 SQLSTATE `40001` 的毒化错误；与 `Database::execute_in_tx` 的语句面行为不一致。
- A1–A3、A5–A10 已满足；A9 由两版 README 独立核对确认。

**Evidence**

- 评审范围：`git diff d73e848..3616f10`，Act 提交 `3616f10`；逐文件核对 `src/transaction/mod.rs`、`src/transaction/manager.rs`、`src/transaction/session.rs`、`src/storage/error.rs`、`src/database.rs`、`src/pipeline.rs`、`src/cli/mod.rs`、`README.md`、`README.zh-CN.md`、`tests/serializable_isolation_test.rs`。
- 缺口代码路径：`src/database.rs:1104-1120`（游标入口委托 `open_rows`）、`src/pipeline.rs:2440-2492`（`prepare_cursor_plan` 无检查）、`src/pipeline.rs:2497-2527`（`open_rows` 无 `is_poisoned`，`statement_snapshot` 在 `:2517`）、`src/database.rs:1029-1039`（Serializable in-tx 快照取账面）、`src/transaction/manager.rs:315-323`（毒化集合）、`:236-247`（中止路径清理毒化）、`src/pipeline.rs:1756-1763`（执行叶毒化检查）、`src/pipeline.rs:1169-1176`（毒化错误 helper）、`src/database.rs:1450-1483`（`rollback`）、`tests/result_consumption_test.rs:290,314,337,362`（既有游标用例，无 Serializable 毒化覆盖）。
- 定向实跑（Plan Review）：临时测试 `tests/zz_plan_review_tmp.rs` 复现 Serializable 毒化（tx1 写并提交 → tx2 首写 40001 毒化）后调用 `db.open_rows_in_tx("SELECT n FROM t WHERE id = 1", &tx2)`。命令 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test zz_plan_review_tmp -- --test-threads=1 --nocapture`，结果 FAILED：`poisoned tx opened a cursor and read: Ok([[Int(0)]])`（期望 `Err` 且 `sqlstate == Some("40001")`）。临时文件已在运行后删除，`git status --short` 为空。
- 沿用验证来源：父 Act Response「验证」节（受影响回归集、每批 `--test-threads=1`、批间串行、未取全量锁）；`git show --stat 3616f10` 核对改动文件；README 两版 `:326`、`:439` 实读。
- 身份证明机制检查：diff 中无 Hash/指纹、revision pin、run-id、session/execution ID、peer/host pin、artifact manifest 或日志链；测试使用真实入口返回值和行集。

**Follow-up Decision**

- `rework-required`：A4 的公开语句面未闭合，属于 Plan 遗漏（T2 Targets 未包含 `pipeline::open_rows`）；修复需要建立 repair item `T2-R1` 并补充目标、当前代码状态与验证边界，不能在当前 Cycle 以既有 Task Definition 直接修补。
- 需求、设计、范围与 Iteration Plan 均不变，不触发 replan；在当前 Iteration 目录创建下一 Cycle 承载 T2-R1，父 Cycle 由此冻结。新 Cycle 复用父 Cycle 未变化的已验证结论，只补游标入口的毒化检查与新用例/受影响游标回归。

**Next Cycle**

`.agents/changes/2026-12-14-ms68-serializable-isolation/iterations/000-serializable-core/001-rework.md`

**Next Iteration**

None
