# 设计：MS68 可串行化隔离

## 背景

依赖方 ewf 在事务内批量执行状态迁移，需要存储层保证并发正确性。当前仓库只有 RepeatableRead（默认）与 ReadCommitted（`src/transaction/mod.rs:27-32`），serializable 未实现（ISS70）；I103 的 L2 写者闸门已由 MS62 交付，L3 行级冲突检测并入本阶段。

MS62 的写闸门（`src/database.rs:362`，`write_gate: Arc<RwLock<()>>`）在显式事务的**首条写语句**才独占持有，此前的读不在保护内；auto-commit 写语句只取共享类（`src/pipeline.rs:650`、`src/pipeline.rs:934`），互不排斥。因此并发正确性没有保证，冲突检测的形态必须由实跑复现决定（MS68 Rationale）。

## 目标与非目标

目标：

- `Database::open_with_isolation` 可请求 `IsolationLevel::Serializable`；该级别下并发事务结果等价于某个串行顺序。
- 无法串行化的事务在首条写语句中止，点名并携 SQLSTATE 40001；整笔事务回滚，调用方重试。
- 显式事务与 auto-commit 语句两种形态都覆盖；多文件显式事务的中止沿 MS60 组中止合同。
- 默认隔离级别行为不变。

非目标（与 proposal 一致）：并行多写者、跨进程多写、默认级别变更、分布式事务、语句级隔离入口、行级/表级读写集与 SSI、跨文件快照一致性、DDL 的串行化保证、CLI 打开参数。

## 现状与证据（Current-State Evidence）

### 代码路径

- 隔离级别：`src/transaction/mod.rs:20-32`（`IsolationLevel` 仅 RR/RC）；打开入口 `src/database.rs:559`（`open_with_isolation`）、默认 `src/database.rs:549`（RR）。
- 语句快照：`src/database.rs:1015-1030`（`statement_snapshot`）——RR 返回 `None`（扫描按最新已提交）；RC 返回语句视图 `Snapshot::statement_view(allocator current, reader, active)`。快照构造在 `src/transaction/snapshot.rs`（`Snapshot::new` 事务快照；`is_visible`/`is_visible_self`/`contains_active_tx`）。
- 事务账面：`src/transaction/manager.rs:55-111`（`active_tx_ids: RwLock<HashSet<u64>>`、`begin`：分配 id → WAL BeginTxn → 读活跃集 → 插入自身 → 构造 `Snapshot::new`；提交 `commit` 在 `commit_mark_versions` 后移除活跃并清 `tx_versions`）；组路径 `commit_by_id`（`src/transaction/manager.rs:297`）只移除活跃集。
- 写闸门：`src/database.rs:1875-1918`（`acquire_write_gate` 独占 / `acquire_write_gate_shared` 共享，均按 `lock_wait_budget` 超时返回 `DatabaseLocked`）；显式事务守卫登记 `in_tx_write_guards`（`src/database.rs:1930-1950`），`commit_dispatch`/`rollback` 入口释放（`src/database.rs:1151-1160`、`1395-1420`）。
- 两叶闸门点：auto-commit 叶 `src/pipeline.rs:650-655`（共享）；显式事务叶 `src/pipeline.rs:1705-1716`（首写独占并登记，持至事务终结）；附加目标闸门 `src/pipeline.rs:934-936`。
- 提交路径：`Database::commit` → `commit_dispatch`（先取参与清单并释放写闸门，再 `TransactionManager::commit`：WAL CommitTxn + 刷盘等待 → `commit_mark_versions` → 移出活跃集 → 清 `tx_versions`；组路径 `commit_with_participants` 两阶段提交后 `wait_group_members_resolved`）。
- 语句错误面：`SqlError { message, sqlstate }`（`src/result.rs:35-43`）；`StorageError` 单点 SQLSTATE 映射 `storage_error_sqlstate`（`src/pipeline.rs:2310-2321`）；会话事务 `TransactionSession::{begin,commit,rollback}` 返回 `Result<(), String>`（`src/transaction/session.rs:48-78`），CLI 事务语句错误臂不透传 SQLSTATE（`src/cli/mod.rs:1310-1326`）。
- 用户可见描述：`README.md:326`、`README.md:439`；`README.zh-CN.md:326`、`README.zh-CN.md:439`。

### 并发复现（规划期实跑，采集后删除临时测试）

命令：

```
CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test plan_repro_ms68 -- --test-threads=1 --nocapture
```

临时测试用 lib 真实入口（`Database::open` / `begin` / `execute_in_tx` / `commit` / `execute_sql`），结果：

1. **显式事务丢失更新**：`t(1,1)`；tx1/tx2 begin 后各读 `n=1`；tx1 `UPDATE t SET n=2` + commit；tx2 `UPDATE t SET n=2` + commit。观察 `reads=(1,1) w1_ok=true c1_ok=true w2_ok=true c2_ok=true final=2`——两笔都提交，串行等价应为 3。
2. **显式事务写偏斜**：`(1,0),(2,0)`；tx1 读 `id=2`、tx2 读 `id=1`；tx1 写 `id=1=1`、tx2 写 `id=2=1`；tx1 先提交。观察 `final=[1,1]`——两个写都提交，`n1+n2<=1` 被破坏。
3. **RR 显式事务无快照**：tx begin 读 `n=0`；auto-commit `UPDATE n=5`；tx 再读。观察 `before=0 after_interleaved_commit=5`——同一事务跨语句看到新提交。
4. **auto-commit 并发同行自增**（每条语句独立事务，`tokio::join!` 两条 `UPDATE t SET n=n+1`）：新库 8 轮每轮一条成功、另一条失败 `Execution error: Key not found`（`final=1`）；同一库 8 轮中后 4 轮两条都返回 `Ok`，但 `SELECT id,n FROM t` 返回 **两行同一主键** `[[1,1],[1,1]]`，终值不是串行等价结果。
5. **auto-commit 同主键并发插入**：第二条稳定返回 `Execution error: Duplicate key`（结果符合唯一性拒绝，但错误无 SQLSTATE 分类）。

结论（驱动设计）：

- 显式写事务被独占闸门串行化，但**读阶段不受保护**，因此丢失更新与写偏斜在现行合同下真实发生；冲突检测必须在读与首写之间建立判据。
- auto-commit 写语句只持共享闸门，并发同行写会破坏版本链/索引维护（`Key not found`、重复可见行）——Serializable 下必须改为独占持有。
- 既有 commit 在释放闸门**之后**才写 WAL 并标记版本；冲突判据若依赖提交序号，必须在闸门释放前完成可见性更新，否则等待中的写者会基于旧账面通过校验。

## 选择及前提

前提 P1：单进程、单库句柄内的并发（`Database` 的文件锁排除跨进程写；ATTACH 附加库各有独立句柄与抖动面）。P2：写操作已在两条叶入口集中（`src/pipeline.rs:650`、`1705`），语句执行只有这两个叶子。P3：`Snapshot` 已支持事务快照与语句视图，且执行器树已按 `Option<Snapshot>` 消费快照（RC 路径验证过带快照的 DML）。P4：事务 id 单调、不复用（`advance_past`）。

### D1 冲突检测机制：begin 快照 + 全局写者 epoch 的首写校验（选中）

- 每条 Serializable 显式事务在 `begin` 时记录 `(begin snapshot, begin write epoch)`；epoch 是"已提交的写事务计数"，与活跃事务集合放在**同一把锁**内（`TxRegistry { active, write_epoch }`），`begin` 原子读取两者。
- 首条写语句在**取得独占写闸门之后、执行之前**校验：若当前 `write_epoch != begin_write_epoch`，说明 begin 之后有写事务已提交（其写对 begin 快照不可见），该事务被中止并返回 40001，不执行任何写。
- 校验通过即意味着 begin 以来没有任何提交；事务从此刻持独占闸门到提交，期间不会有其他提交，因此它的 begin 快照恒等于当前已提交状态，事务等价于在提交前瞬间串行执行。

被替代方案：

- **全局串行闸（begin 即独占写闸门，含全部读语句）**：实现最小，但任何事务都不会"无法串行化"，40001 与中止/重试合同变成不可达，不满足 MS68 的中止语义；且读语句也排队，阻塞面更大。不选。
- **行级/表级读写集校验（OCC 读写集）**：读集必须覆盖计划树之外的内部读源（外键父表、唯一索引探测、目录、CASCADE 子表扫描等），漏一个读源就失去可串行化；改动面横跨全部扫描执行器与管道。成本与不可证实性都高于本阶段目标。不选。
- **SSI 依赖图（PostgreSQL 式）**：需要逐行 rw 依赖与危险结构判定，远超单迭代可验证范围。不选。
- **全局串行闸 + 保留 40001 作为锁超时映射**：把 `DatabaseLocked` 改写成 40001 会破坏既有超时合同（MS62）。不选。

代价：判据保守——begin 之后**任何**写者提交都会导致后写者中止，即使两者数据不相交；允许误中止（PostgreSQL SSI 同样有假阳性），由调用方重试消化。

### D2 时点：首条写语句（闸门内、执行前）

- 不在提交时校验：复现 4 表明基于过期快照的写会在执行器内部失败（`Key not found`），提交时才发现已经产生语句级错误与脏中间态。
- 不在后台检测：没有额外监视任务，检测点固定在首写（与既有闸门取得点同点），语义可预测。
- 检出后事务进入毒化状态（D3/R4），不回退语句级重试。

### D3 冲突处置：先提交者胜

- 已提交事务的效果不回滚；尚未写入的后来者中止（它的 begin 快照已过期）。
- 合并了"冲突即中止"的时序性质：中止发生在后写者的首写语句，而非对方提交瞬间。
- 毒化合同：首写返回 40001 后，该事务的后续语句（含读）立即返回 40001；`COMMIT` 执行既有组回滚路径并返回 40001；`ROLLBACK` 正常成功。调用方必须整笔重试。

### D4 中止的 SQLSTATE：40001

- 新增 `StorageError::SerializationFailure(String)`（Display：`serialization failure: ...`）与 `StorageError::sqlstate()`；`storage_error_sqlstate` 单点映射 40001。
- 语句面：`SqlError { message: "serialization failure: ...", sqlstate: Some("40001") }`；会话面：`TransactionSession` 三方法改为返回 `Result<(), SqlError>`（错误文案不变，40001 只出现在串行化失败）；CLI 事务语句错误臂透传 sqlstate；库提交面：`Database::commit` 返回 `SerializationFailure`。
- SQLSTATE 常量在 pipeline 单点定义（与 `READ_ONLY_SQLSTATE` 同型），不在多处散写字符串。

### D5 语句级隔离级别入口：不提供

- 隔离级别仍在打开时固定（MS09 D4 既有设计），`open_with_isolation` 是唯一入口。理由：依赖方需求只要求库级请求；语句级切换需要解析器、会话状态与每条语句的计划/执行分派，收益为零。备选：支持 `SET TRANSACTION ISOLATION LEVEL`（不选，无需求）。

### D6 快照语义

- Serializable 显式事务：每条语句（含 INSERT … SELECT 源物化、游标）使用 **begin 快照**（`Snapshot::new(tx_id, active_at_begin)`）；读己之写由 `is_visible_self` 保证。
- Serializable auto-commit 语句：使用**语句视图**（复用 RC 的 `Snapshot::statement_view`），单条语句读到一致状态；写语句因持有独占闸门（D7）其读天然稳定，不需要额外快照。
- RR/RC 分支不变。

### D7 与写闸门、排队、超时的关系

- Serializable 下 auto-commit **写**语句取独占闸门（RR/RC 保持共享，MS62 D15 合同不变）；读语句不取闸门（快照保证一致性，不扩大阻塞面）。
- 显式事务首写取独占闸门并持到事务终结（既有）；Serializable 下**释放推迟到提交可见性更新之后**：版本标记 committed + 移出活跃集 + epoch 递增在同一关键区完成后才释放，保证等待中的写者读到的是已递增的账面；`maybe_auto_checkpoint` 之前释放（checkpoint 不改变可见性）。
- 闸门等待超时仍为 `DatabaseLocked`（既有文案、无 SQLSTATE、CLI exit 3）；数据冲突为 40001。两者可同时发生：先超时后重试可能转为 40001（快照已过期），必须回滚重开事务。

### D8 写者 epoch 与活跃集合的原子账面

- `active_tx_ids: RwLock<HashSet<u64>>` 替换为 `registry: RwLock<TxRegistry { active: HashSet<u64>, write_epoch: u64 }>`。
- `begin`：一次写锁内读取 epoch 与活跃 id 清单、插入自身，再构造快照——快照与 begin epoch 一致。
- 提交（`TransactionManager::commit` 与组路径 `commit_by_id`）：先标记版本 committed，再在同一写锁内移出活跃集；若该事务记录过版本，`write_epoch += 1`。中止只移出活跃集、不递增。
- 所有退出路径（`commit` / `commit_by_id` / `abort_by_id`）同时清理每事务账面（快照 + begin epoch）与毒化标记。
- 前提：`commit_mark_versions` 先于移出活跃集（既有顺序）；组路径的成员提交在 `commit_member` 中同序，`wait_group_members_resolved` 观察到"已移出活跃集"即意味着 epoch 已递增（同一关键区）。

### D9 多文件显式事务

- 冲突域取主库的 write epoch：首写语句在主库叶取得主库闸门后校验；无论该语句的目标是主库还是附加表，主库叶都先行（锁序主库 → 参与库不变）。
- 检出冲突时主库叶在触碰参与库之前中止；`COMMIT` 的毒化路径复用 `Database::rollback`，按 MS60 合同对主库与全部参与文件执行既有组中止（`abort_member`），不写 `GroupDecision(abort)`。
- 跨文件快照一致性仍沿用 MS20 边界（附加库按自身快照）；本阶段只承诺"多文件中止沿组合同"，不承诺跨文件可串行化。前提 P1。

### D10 DDL 边界

- DDL 保持既有立即语义（显式事务内的 CREATE TABLE/VIEW 立即生效、不回滚；ALTER/TRUNCATE 等在事务内已点名拒绝）。DDL 不递增写者 epoch，不进入冲突判据；并发 DDL 与 Serializable 事务并存时，schema 变化经既有 `bump_schema_version` 使计划失效，事务的下一条语句按新 schema 重规划。此边界写入 Risks，并由 README 不承诺 DDL 串行化。

### D11 会话错误类型

- `TransactionSession::{begin,commit,rollback}` 返回 `Result<(), SqlError>`：文案不变（`transaction already active`、`no active transaction`），sqlstate 仅串行化失败为 `Some("40001")`。替代方案：保留 `Result<(), String>` 并增加并行 API（不选：两套约定）；不向会话面透传 40001（不选：违反 R4 的 SQLSTATE 要求）。

### D12 验证策略

- 常驻测试只断言目标级别合同与"默认级别不变"（不把默认级别的丢失更新/写写异常固化为契约——复现输出只作 Current-State Evidence 与 Issue 候选证据）。
- 任务内红灯/绿灯走 lib 真实入口（`open_with_isolation` + SQL 文本 + `begin/execute_in_tx/commit`），并发场景用顺序 await 或 `tokio::join!` 固定重复次数（时序敏感类）。
- 收尾全量按 M19 分批、每批 `--test-threads=1`；改动触及并发与生命周期原语，符合全量预算情形。

## 行为规格

输入/输出：

- `IsolationLevel` 新增 `Serializable`；`open_with_isolation(path, Serializable)` 正常返回 `Database`；`isolation` 字段为 `Serializable`。
- Serializable 显式事务：`begin` 记录快照与 epoch；`execute_in_tx` 的读按 begin 快照；首写校验失败时该语句 `Err(SqlError{sqlstate: Some("40001")})`，事务毒化；毒化后任何语句 `Err(40001)`；`commit` 回滚并 `Err(StorageError::SerializationFailure)`（`sqlstate()` = 40001）；`rollback` 成功。
- Serializable auto-commit 写语句：取独占闸门；成功后照常提交；等待超时照旧 `DatabaseLocked`。
- Serializable auto-commit 读语句：语句视图。

错误与兼容：

- 默认 RR/RC 的错误文案、SQLSTATE、闸门类别、释放顺序、快照行为逐字节不变（`TransactionSession` 返回类型变化是编译期 API 变化，错误文案与 CLI 可观察行为不变）。
- Serializable 冲突文案固定前缀 `serialization failure: `，点名事务 id；测试断言 SQLSTATE 与前缀，不锁定完整措辞。

## 责任边界

- 修改：`src/transaction/mod.rs`（枚举）、`src/transaction/manager.rs`（账面、epoch、毒化、快照访问）、`src/transaction/session.rs`（错误类型）、`src/database.rs`（`statement_snapshot`、`begin`、`commit_dispatch`）、`src/pipeline.rs`（两叶闸门与校验、SQLSTATE 映射）、`src/storage/error.rs`（新变体）、`src/cli/mod.rs`（事务语句错误 sqlstate）、`README.md`/`README.zh-CN.md`、新增 `tests/serializable_isolation_test.rs`。
- 保持：执行器树、`Snapshot` 可见性公式、WAL 记录格式与组提交协议、DDL 语义、MS60 组中止/恢复、`DatabaseLocked` 文案与退出码矩阵、RR/RC 路径的闸门类别与释放顺序、各类库文件的格式。
- 禁止：引入读写集/行锁/SSI 依赖图；把读写负载改成默认串行；在默认级别启用 40001；改写既有 SQLSTATE（25006/23514/23503/2BP01/53200）；把 DDL 纳入冲突判据；为身份或运行归属新增指纹/run-id 类机制；改 `TransactionSession` 的错误文案。

## 风险与回滚

- 风险 1：`TxRegistry` 账面改造影响既有退出路径（`AlreadyCommitted`/`AlreadyAborted`/`NotFound` 错误面、组路径清理）。缓解：账面读写集中、既有错误分支保留；`--lib` 与事务/组回归目标在任务内验证。
- 风险 2：begin 快照进入显式事务 DML 后，若 epoch 判据漏判（例如某条写路径不取闸门），会出现 `Key not found` 或重复行。缓解：首写校验与闸门取得同点；任务测试覆盖显式/auto-commit/附加目标三种写入口；发现写入口遗漏按停止条件回报。
- 风险 3：组提交的分段提交段是 detached 任务，"移出活跃集"与 epoch 递增必须同关键区；否则等待者可能用旧 epoch 通过校验。缓解：D8 的单锁设计 + T5 的多文件用例。
- 风险 4：保守判据在热点表上放大重试；调用方需整笔重试。缓解：design 明示；依赖方按 40001 重试。
- 风险 5：默认级别 auto-commit 并发写异常（复现 4/5）不修，只登记 Issue；在 README 描述 serializable 时不得暗示默认级别已安全。
- 回滚：Serializable 是新增可选级别，删除变体与分支即回到现状；默认级别无行为变化，无数据/格式迁移。

## 实现顺序与依赖

1. 账面与快照（T1）：枚举、`TxRegistry`、每事务账面、`statement_snapshot` 两臂——其余任务都以它为前提。
2. 冲突校验与中止合同（T2）：epoch 校验、毒化、40001、提交期闸门释放顺序——依赖 T1 的账面。
3. auto-commit 形态（T3）：两叶闸门类别与附加目标闸门——依赖 T1；与 T2 独立（不取 epoch）。
4. 会话面与文档（T4）：`TransactionSession` 类型化错误、CLI 透传、README——依赖 T2 的错误类型。
5. 多文件中止（T5）：毒化提交的组回滚——依赖 T2。
6. 收尾验证（T6）：受影响回归 + M19 分批全量——依赖全部实现任务。

## 验证设计

- 任务内：新增 `tests/serializable_isolation_test.rs` 的定向用例；`--lib` 的 manager/session 单元测试；每目标 `--test-threads=1`。
- 场景判定一律看真实入口的结果（语句返回值与 SQLSTATE、行集、`DatabaseLocked` 文案、事务能否继续使用），不建立判定层。
- 跨任务/端到端：S2/S3 的重试闭环、S5 的固定重复、S7 的多文件组中止由该集成测试文件承载；ITERATION 001 的收尾按 M19 分批全量。
