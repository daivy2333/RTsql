# 设计：MS69 默认隔离与并发写正确性

## 背景

MS68 已交付可选 Serializable 隔离：显式事务读 begin 快照、首写校验全局写者 epoch、冲突以 SQLSTATE `40001` 中止并毒化整笔事务、auto-commit 写在 Serializable 下独占串行（合并 `6896eba`）。默认 RepeatableRead 仍保持历史无快照路径：`statement_snapshot` 对 RR 返回 `None`，显式事务不读 begin 快照，也不执行任何冲突判定；默认 auto-commit 写语句只取共享类写闸门，并发同行写可导致 `Key not found`、丢失更新或同一主键两条可见行（ISS85）；组提交成员路径 `commit_by_id` 只移出活跃集、不清 `tx_versions`（ISS86）。用户 2026-12-18 已选定方案 C（真实 RepeatableRead）。

## 目标与非目标

目标：

- 默认 RepeatableRead 具有唯一、自洽的隔离合同：显式事务读 begin 快照（扫描/索引/DML 读路径），不读未提交写，读己之写，同事务不出现新旧两版；默认 auto-commit 查询为语句视图。
- RR 显式事务基于过期快照写已提交变化时，以 SQLSTATE `40001` 中止并毒化整笔，后续语句、游标与 `COMMIT` 拒绝，`ROLLBACK` 成功，整笔可重试；互不相交的写不被全局中止（RR 不承诺防写偏斜）。
- 默认 RR（及 RC）auto-commit 写语句取独占写闸门并持至提交完成，消除 ISS85 的并发写破坏与重复可见行；路由附加目标与 `CALL` 写形态同判。
- 显式事务写闸门在终结可见性更新完成后交接，等待者不观察半提交/半中止状态。
- 组提交成员终结清理 `tx_versions`（ISS86），多文件组提交后各库账目为空。
- 基线测试、中英文 README、并发写/冲突率基准与合同一致；受影响回归与 M19 分批全量通过。

非目标（与 proposal 一致）：进程内并行多写者/跨进程多写者、自研 server 协议、事务终局/取消/DDL 可回滚、DDL 冲突判据、Serializable 判据改动、索引条目多版本化/墓碑索引保留、文件/WAL/恢复格式或数据迁移、语句级隔离级别入口、Lean 形式化（None，独立 Lean 路线 change 不动）、身份证明/判定层机制；不修改里程碑/全局 tasks/SNAPSHOT/模块条目/M/I/R/Issue（由后续收尾单元按同步清单处理）。

## 现状与证据（Current-State Evidence）

- 隔离级别与快照：`src/transaction/mod.rs:20-33` 定义 `IsolationLevel::{RepeatableRead(default), ReadCommitted, Serializable}`；`src/database.rs:1029-1038` 的 `statement_snapshot` 中 RR 返回 `None`、RC 返回 `statement_view`、Serializable 显式事务返回 `tx_snapshot(tx_id)`、auto-commit 返回 `statement_view(None)`。`src/transaction/snapshot.rs:20-98` 定义 `Snapshot::{new, statement_view, is_visible, is_visible_self, contains_active_tx}`。
- 事务账目：`src/transaction/manager.rs:54-75` 的 `TxRegistry { active, write_epoch, contexts, poisoned }` 与 `SerialContext { snapshot, begin_write_epoch }`；`begin`（`:105-136`）在所有隔离级别下都在同一写锁内读取活跃集/写者 epoch、登记每事务 begin 快照与 epoch；`commit`（`:143-190`）与 `abort_by_id`（`:219-247`）清理 contexts/poisoned 并清 `tx_versions`；`commit_by_id`（`:399-414`）清理 active/contexts/poisoned 并递增 `write_epoch`，但不清 `tx_versions`（ISS86）。`src/transaction/group.rs:185-222` 的 `commit_member` 顺序为 `CommitTxn` 追加等待 → `commit_mark_versions` → `commit_by_id`；组成员均经此路径。`src/transaction/group.rs:145-171` 的 `abort_member` 在 `abort_by_id` 前释放写闸门。
- 写闸门：`src/database.rs:1930-1974` 的 `acquire_write_gate`（独占）与 `acquire_write_gate_shared`（共享）按 `lock_wait_budget` 超时返回 `DatabaseLocked`（无 SQLSTATE）；`:1978-2014` 的持有注册表与 `release_tx_write_guards_for`。`src/pipeline.rs:621-648` 的 `AutoCommitWriteGate::acquire` 对 Serializable 取独占、对 RR/RC 取共享类；`:682` auto-commit 写叶与 `:968` 路由附加目标闸门消费该类。显式事务首写（`:1774-1790`）取得独占闸门并登记、持至事务终结；仅有 Serializable 做 `first_write_permitted` 全局 epoch 校验（`:1783-1789`）。
- 终结路径与释放顺序：`src/database.rs:1173-1207` 的 `commit_dispatch` 只在 `isolation == Serializable` 时延迟释放（`defer_release`）并把毒化提交走 `rollback`；RR/RC 在 `transaction_manager.commit` 之前释放写闸门（`:1191-1194`）。`commit_with_participants`（`:1216-1260`）只在 `defer_release` 时在收敛等待/中止后释放；`rollback`（`:1450-1483`）在参与者与主库中止之前释放（`:1457`）；`reclaim_implicit_tx`（`:1313-1360`）也在中止前释放（`:1329`）。
- RR 读路径缺口：`src/executor/data_scan.rs:358-388` 的 `superseder_suppresses` 对非墓碑新版本在 `commit_tx_id=None` 时返回 `false`（同事务未提交 UPDATE 不压制旧版本 → 新旧两版同时可见），墓碑分支只用 `create_tx_id == snapshot.tx_id || !snapshot.contains_active_tx(create_tx_id)`（对 begin 之后开始并提交的删除者会误压制旧版本，导致不可重复读）；`:530-550` 的槽级可见性检查使用 `is_visible`/`is_visible_self`。扫描/索引执行器已接收 `Option<Snapshot>`（`src/pipeline.rs:3462-3636` 的 Scan/DataScan/IndexScan/IndexScanAll/IndexRangeScan 构造臂；`src/executor/scan.rs`、`data_scan.rs`、`index_scan.rs`、`index_scan_all.rs`、`index_range_scan.rs`），但 RR 的 `statement_snapshot` 返回 `None` 使这些路径不启用快照。
- DML 读路径缺口：`UpdateExecutor`（`src/executor/update.rs:48-193,219-320,452-500`）、`DeleteExecutor`（`src/executor/delete.rs:15-174,319-470`）与 `UpsertExecutor`（`src/executor/upsert.rs:57-100,254-390,1047-1160`）不持有/消费快照；候选行来自 `index_manager.search/search_all/scan_all`，行值经 `read_tuple_from_data_page` 或 `read_visible_row_values`（`src/executor/insert.rs:123-143`）直接读取当前槽；整表形态用 `scan_all` 枚举当前索引条目。`src/pipeline.rs:3638-3760` 的四个 DML 构造臂不传递快照；auto-commit DML 臂（`:973-993`）以 `None` 构造执行器，in-tx 叶（`:1981-2013`）对附加参与者同样传 `None`（主库 `statement_snapshot(Some(tx_id))` 在 RR 下也是 `None`）。`InsertExecutor` 的重复键/FK 约束检查（`src/executor/insert.rs:203-260,523,541`）以当前索引/最新已提交状态判定。
- 错误面与毒化：`src/storage/error.rs:15-21,236-245` 定义 `StorageError::SerializationFailure` 与 `SERIALIZATION_FAILURE_SQLSTATE = "40001"` 及 `sqlstate()`；`src/pipeline.rs:1153-1173` 的 `serialization_conflict_error`/`serialization_poisoned_error`、`:2385-2399` 的 `storage_error_sqlstate` 映射 40001；`src/transaction/session.rs:34-40,68-99` 将 `StorageError` 文案与 `sqlstate` 透传为 `SqlError`，CLI 事务语句错误臂（`src/cli/mod.rs:1308-1325`）透传 SQLSTATE。`src/pipeline.rs` 的毒化检查目前仅在 `isolation == Serializable` 下启用（in-tx 叶 `:1755-1759`、打开游标 `:2503-2507`），`commit_dispatch` 毒化回滚判断同样仅在 Serializable（`src/database.rs:1177-1186`）。
- 锁定旧语义的基线测试：`tests/mvcc_tombstone_visibility_test.rs:409-433`（默认扫描看到未提交 insert）；`tests/tx_statement_test.rs:329-367`（同事务 UPDATE 后 SELECT 同时返回 `a` 与 `b`）；`tests/serializable_isolation_test.rs:235-253`（RR 跨语句看到新提交）、`:717-752`（RR 丢失更新两笔都提交、无 40001）；`tests/single_writer_guard_test.rs:62-128`（tx2 在 tx1 提交后读己写并累计）、`:155-194`/`:196-255`（排队/超时的 tx2 首写成功）。`README.md:326,373,439` 与 `README.zh-CN.md:326,373,439` 描述默认 RR；`benches/concurrent_bench.rs:50,94,147` 有 `concurrent_write`/`concurrent_mixed`/`concurrent_conflict` 基准组。

## 方案选择及前提

### 方案 C（用户已选定）：真实 RepeatableRead

在既有 MVCC 版本链、`Snapshot`、写闸门与 40001/毒化原语上实现 begin 快照读与过期快照写检测，默认 auto-commit 写独占串行，并修复组提交账目泄漏。替代方案（均为 2026-12-17 审计给出的被替代项，用户 2026-12-18 已选 C）：方案 B 将默认改为已有语句快照的 ReadCommitted，放弃默认 RepeatableRead 承诺；方案 A 仅改文档/级别名，不修行为。C 成立的前提：既有 `Snapshot` 与版本链可按事务 id 与活跃集判定可见性；显式事务与 auto-commit 写路径都能经写闸门串行化；页/WAL 格式无需变化。

### D1 默认 RR 快照映射与可见性

- `Database::statement_snapshot`：
  - `RepeatableRead` 显式事务（`Some(tx_id)`）返回 `TransactionManager::tx_snapshot(tx_id)`（begin 快照，`high_water=tx_id`，含自身写可见性）；auto-commit 读（`None`）返回 `statement_view(current_tx_id, 0, active)`。
  - `ReadCommitted` 保持 `statement_view(reader_tx_id)`；`Serializable` 保持显式 begin 快照 / auto-commit 语句视图；`None` 快照路径继续用于直接构造执行器的既有单测。
- `DataScanExecutor::superseder_suppresses`（快照存在时）：
  - 非墓碑新版本：`commit_tx_id=Some` 时按 `snapshot.is_visible(create, commit)` 判定压制；`commit_tx_id=None` 时仅当 `snapshot.is_visible_self(create, None)`（自身未提交写）压制旧版本；中止版本（`create_tx_id=0`）不压制。
  - 墓碑：自身删除（`create_tx_id == snapshot.tx_id`）压制；其余按 `snapshot.is_visible(create_tx_id, Some(commit_tx_id))`（等价于删除者已提交于快照之前）压制；快照之后开始/仍活跃的删除者不压制旧版本，保证并发删除不造成不可重复读。
- DML 读路径：`UpdateExecutor`/`DeleteExecutor`/`UpsertExecutor` 接收并消费语句快照（新增构造器注入点由 pipeline 传入）；候选行从索引/版本链解析出快照可见版本（`is_visible` 或 `is_visible_self`；跳过中止版本；墓碑按快照删除语义判定）。候选行在快照中无可见版本时视为不存在：按主键 UPDATE 返回既有 `KeyNotFound`，DELETE 影响 0 行，整表形态跳过；自身未提交写可见。`InsertExecutor` 的重复键/FK 约束检查保持对当前索引/最新已提交状态判定（约束失败错误面不变）。
- pipeline 穿线：auto-commit DML 臂在目标库隐式 `begin` 后取该目标库 `statement_snapshot(Some(tx_id))` 并传入 `create_executor_from_plan`；in-tx 叶按有效事务所属库（主库或参与库）取 `statement_snapshot(Some(effective_tx_id))`，不再向附加参与者传 `None`；查询/游标/CTAS/ANALYZE/`OperationContext::read_rows` 的既有快照调用点沿用统一 `statement_snapshot`。`participant_scan_snapshot` 随 RR 返回参与库 begin 快照。
- 前提：`TransactionManager::begin` 已为所有隔离级别记录每事务 `SerialContext { snapshot, begin_write_epoch }`（`:105-136`）；索引条目指向当前最新版本 rid，且版本链 `next_version` 可回溯到旧版本；I033 墓碑可见性判定在快照语义下可由 `Snapshot::is_visible` 统一表达。
- 被替代方案：不接入 DML（只修 SELECT 扫描）——不满足 "显式事务 begin 快照接入扫描/索引/DML 读路径"，且整表/单行 DML 会读最新值产生不一致；让 RR 显式事务也使用语句视图——变成 ReadCommitted，不是真实 RR；在 DataScan 槽级特殊处理新旧两版而不修 `superseder_suppresses`——漏掉索引/扫描共享受压逻辑与墓碑边界。均不选。

### D2 过期快照写冲突：行级版本校验（first-committer-wins）与 40001 毒化

- RR 不采用 Serializable 的全局 `write_epoch` 判据（`first_write_permitted` 仍只由 Serializable 消费），否则默认 RR 会与 Serializable 同判、在互不相交写/写偏斜场景全局中止，失去真实 RR 与 "RR 不防写偏斜" 合同。
- 行级规则：RR 显式事务执行写形状 DML（UPDATE/DELETE/UPSERT 对既有行的读取/修改路径）时，从索引 rid 沿版本链解析快照可见版本：
  - 最新（或链上第一个非中止）版本对快照可见（`is_visible` 或 `is_visible_self`）→ 以其为写基础正常执行；
  - 链上存在较新版本由其他事务创建/删除且对快照不可见，同时存在快照可见的旧版本 → 说明本事务基于过期快照写已被提交修改/删除的行：毒化该事务（`TransactionManager::poison(tx_id)`）并返回 `StorageError::SerializationFailure`（pipeline 映射 SQLSTATE `40001`，文案前缀 `serialization failure: `），整笔零提交效果；
  - 链上无快照可见版本（行在 begin 之后插入或 begin 之前已删）→ 按 D1 视为不存在，不产生 40001；
  - 中止（`create_tx_id=0`）版本跳过；普通约束失败（Duplicate key/CHECK/NOT NULL 等）保持既有错误面，不毒化、不转 40001。
- 毒化合同：RR 与 Serializable 共用 `is_poisoned` 检查点——`execute_stage_in_tx_routed_gated` 入口、`open_rows` 打开游标入口与 `commit_dispatch`；毒化事务任何语句/游标返回 `serialization_poisoned_error`（40001），`COMMIT` 走既有 `rollback` 整笔回滚并返回 `SerializationFailure`（sqlstate 40001），`ROLLBACK` 成功清理毒化与账面，调用方可用新事务整笔重试。普通语句失败不毒化。
- 前提：D3 保证写事务持独占闸门且终结可见性稳定后才交接，因此写入者在锁内观察到的较新版本必已完成提交或中止清理；行级判据依赖版本链头与索引映射（删除/改键后索引条目已移除的旧快照行不在本判据可达范围，见风险）。
- 被替代方案：复用 Serializable 全局写者 epoch（见上，拒绝）；提交时校验（太晚，执行器可能已报 `KeyNotFound` 或产生部分写；拒绝）；行锁/读写集/SSI 谓词集（超出本阶段范围且与 I103 并行写路线冲突；拆出未来阶段）。不选。

### D3 写闸门占有与可见性交接

- 显式事务首写继续取得独占写闸门并登记，持至事务终结；auto-commit 语句级 guard 继续持至语句返回（含其提交）。Read/DDL 不取闸门。
- 终结点释放顺序改为与可见性状态一致：单文件提交在 `TransactionManager::commit` 返回（成功完成 WAL 持久、版本 committed 标记、移出活跃集与 epoch 更新；失败返回亦释放守卫防残留）之后释放；组提交在 `commit_group` 成功且 `wait_group_members_resolved` 收敛之后释放，错误路径在中止 roster 之后释放；`rollback` 在参与者与主库 `abort` 清理完成后释放；`abort_member` 与 `reclaim_implicit_tx` 在 `abort_by_id` 尝试后释放。毒化 `COMMIT` 走 `rollback`，继承同一顺序。所有路径都释放（含错误返回）以维持 `write_gate → session_gate` 锁序与零残闸。
- 保留 `DatabaseLocked` 超时文案与 `sqlstate: None`；`write_epoch` 仅在版本记录过的事务成功移出活跃集时递增（MS68 既有规则）；组提交 5 秒收敛等待的既有超时语义不在本 change 改写（MS70 范围），仅保证释放前已尝试收敛/中止。
- 前提：独占写闸门在显式事务首写取得前无并发写者持有；可行等待者只阻塞在 `acquire_write_gate` 上；`TransactionManager::commit`/`abort_by_id` 的版本标记与活跃集移除顺序已固定（`:143-190`、`:219-247`）。
- 被替代方案：保持 RR/RC "释放先于提交/中止"（等待者可在提交标记或中止清理前进入，读到另一事务未提交版本，RR 行级判据会误判 40001 或丢失更新；拒绝）；只对 Serializable 延迟（MS68 现状，无法支撑 RR 过期写判据；拒绝）；在释放后再加全局轮询等待（引入判定层与延迟，不选）。

### D4 auto-commit 写独占串行（ISS85）

- `AutoCommitWriteGate` 对所有隔离级别（默认 RR、RC、Serializable）的写形状 auto-commit 语句一律取独占写闸门，覆盖主库叶（`src/pipeline.rs:682`）与路由附加目标（`:968`）；`CALL` 参与库写路径既有独占登记不变。写语句 guard 持至 `target_db.commit(tx)` 完成、函数返回；`acquire_write_gate_shared` 与 `AutoCommitWriteGate::Shared` 若无其他消费者则删除（clean cutover），避免保留第二套共享获取约定。
- 结果：默认/RC 并发 auto-commit 同行 UPDATE 串行等价（两条都成功、终值累加、SELECT 恰一行）；并发同主键 INSERT 串行化为一条成功一条 `Duplicate key`；无 `Key not found`、丢失更新或同一主键重复可见行。读语句不取闸门，auto-commit 读继续按 D1 语句视图。RC 除并发 auto-commit 写串行化与独占等待预算外不改变语句快照/可见性合同；默认 RR 的并发写满足契约且不产生 40001。
- 前提：同一 `Database` 句柄（含克隆）共享同一 `write_gate` 与事务管理器；ATTACH 附加库有独立闸门且目标闸门在 DML 臂先于 begin 取得；跨进程文件锁与单库文件独占边界不变。
- 被替代方案：只对 RR 独占、RC 保留共享（ISS85 标题与根因同样覆盖 RC，修复后留下同一数据损坏路径；不选）；只对 UPDATE/DELETE 独占（INSERT/UPSERT 同根因；不选）；行锁/并行多写者（I103 并行写与非本阶段目标；不选）。

### D5 组提交成员账目清理（ISS86）

- `TransactionManager::commit_by_id` 在成功移除活跃集、清理 context/poison、按既有规则递增 `write_epoch` 之后，执行 `tx_versions.write().await.remove(&tx_id)`；`NotFound` 等失败路径保持既有语义不清理。`commit_member` 在 `commit_by_id` 前已完成 `commit_mark_versions`，清理不会丢失提交标记所需条目；`tx_versions` 为纯内存账目，不影响 WAL 恢复。
- 前提：`commit_by_id` 唯一生产调用点仍是 `GroupCoordinator` 成员提交（`src/transaction/group.rs:215`）；`commit`/`abort_by_id` 清理规则保持不变。
- 被替代方案：只在 `commit_member` 调用点新增清理（`commit_by_id` 仍泄漏，其他调用者/测试路径不一致；拒绝）；在 `commit_mark_versions` 之前清（丢提交标记账目；拒绝）。

### D6 兼容、基线、基准与文档

- 保留身份：ReadCommitted 语句视图与 Serializable 保守全局 40001/毒化/写偏斜中止/多文件组中止不变；默认 DDL 立即语义、页/WAL/恢复/文件格式不变；普通约束错误与 `DatabaseLocked` 错误面不变。默认 RR 旧语义测试按新合同改写（见 tasks）。既有 `serializable_isolation_test` 中 RR 旧断言改写为真实 RR 行为；`single_writer_guard_test` 的 RR 队列/观察测试按 "先提交者保留、排队后写者 40001 毒化/回滚重试" 改写，仍保留闸门排队与超时证明。
- 基准：更新 `benches/concurrent_bench.rs`，保留读/写/混合组并让 `concurrent_conflict`/并发写组覆盖默认 RR auto-commit 独占串行吞吐与显式 RR 同行冲突重试率（记录成功/冲突重试计数或基准组），基准可编译并冒烟（`cargo bench --bench concurrent_bench -- --test`）。
- 文档：`README.md` 与 `README.zh-CN.md` 的 MVCC 特性行、`open_with_isolation` 入口行与 Known limitations 段落同步真实 RR 合同（显式 begin 快照、无脏读/不可重复读、同事务单版本、auto-commit 写串行、过期快照写 40001 毒化整笔重试、RR 不承诺防写斜、RC/Serializable 分流、无并行多写者/跨进程/DDL 串行化）。模块条目由后续 docs-maintainer 按下方清单同步，本 change 不直接改。
- 前提：goal 授权已批准默认行为变化；旧测试仅锁定被本次批准替换的语义；M19 分批全量覆盖跨模块回归。

### D7 责任边界与收尾同步清单

- 修改范围（按任务）：`src/database.rs`（statement_snapshot、commit/rollback/reclaim 释放顺序、毒化提交分流）；`src/transaction/manager.rs`（commit_by_id 清理、必要时 poison/快照访问辅助）；`src/transaction/group.rs`（abort_member 释放顺序）；`src/pipeline.rs`（auto-commit 写闸门类、毒化检查 RR 扩展、DML 快照取得/穿线、`storage_error_sqlstate` 沿用 40001）；`src/executor/data_scan.rs`（快照压制规则）；`src/executor/{update,delete,upsert,insert}.rs`（DML 快照行解析/过期写 40001 与毒化）；测试文件（新增 `tests/default_isolation_test.rs`、基线改写、manager/group 集成断言）；`benches/concurrent_bench.rs`；中英文 README。
- 保持：`Snapshot` 可见性公式、版本头/WAL/页格式、Serializable/RC 既有合同、DDL 执行臂、`DatabaseLocked` 错误文案、事务 id 单调不复用、组提交协议记录与恢复分类、普通约束错误面、既有读写接口签名（除内部 `pub(crate)` 共享闸门获取移除）。
- 禁止：引入全局 RR 写者 epoch 校验；行级锁/读写集/SSI/后台任务；改变索引树格式或数据迁移；新增判定层/身份证明机制/审计脚本；改模块条目/里程碑/全局状态/Issue；为测试新增绕过产品入口的专用协议。
- 收尾同步清单（供后续 docs-maintainer / experience-recorder 单元，不在本分支修改）：
  - `MOD01-database.md`：默认 RR 打开时 `statement_snapshot` 返回显式事务 begin 快照/auto-commit 语句视图；写闸门释放移动到终态可见性之后；RR 毒化 `COMMIT` 走回滚并返回 40001 分类；只读/内存/隔离级别入口边界。
  - `MOD02-pipeline.md`：所有隔离级别 auto-commit 写语句独占写闸门（含路由附加目标）；RR 毒化检查覆盖语句/游标/提交；DML 执行器接入语句快照；普通约束错误与 `DatabaseLocked` 分流不变。
  - `MOD04-executor.md`：扫描/索引/DML 读路径按快照解析版本链；同事务单版本与墓碑快照压制；DML 过期快照写 40001/毒化；插入约束检查保持最新状态。
  - `MOD06-transaction.md`：默认 RR 合同纳入 `IsolationLevel` 行为边界；全部终结路径清理 `tx_versions`（含 `commit_by_id`）；毒化生命周期覆盖 RR/Serializable；写闸门交接不变量。
  - `ISS85`、`ISS86`、`ISS87`：由 experience-recorder 按验证结果更新/关闭处置（本 change 产物记录实现与测试证据，不改 Issue 文件）。

## 行为规格

输入/输出与状态语义：

- 打开：`Database::open`/`open_with_isolation(path, RepeatableRead)` 必须提供真实 RR；ReadCommitted/Serializable 保持各自合同。默认 RR 显式事务：读 begin 快照（`high_water` = begin tx id，排除 begin 时活跃事务），写为自可见；auto-commit 读为语句视图（`high_water` = 语句开始时分配器当前值，排除活跃写）；auto-commit DML 为隐式事务 begin 快照（在独占闸门内取得）。
- 写与冲突：RR 显式事务过期快照写已有行 → 语句错误 `SqlError { message: "serialization failure: ...", sqlstate: Some("40001") }`，事务毒化；毒化后语句/游标/会话提交面均携 40001，`COMMIT` 回滚整笔并返回 `StorageError::SerializationFailure`（`StorageError::sqlstate() == Some("40001")`），`ROLLBACK` 成功；毒化事务终止路径清理毒化标记与账面。互不相交写不冲突；新插入行/已删行按快照不存在处理（UPDATE 缺行 `Key not found`、DELETE 影响 0）；普通约束错误保持既有文案与无 SQLSTATE。
- 并发写：所有隔离级别 auto-commit 写语句独占串行，写语句 guard 覆盖至提交完成；读不取闸门；超时仍 `DatabaseLocked`（`sqlstate: None`）。ACID 持久化/WAL 记录内容不变。
- 兼容：页格式、文件头、WAL 帧、checkpoint/恢复分类、DDL 立即语义、事务/组提交协议不变；无数据迁移或回滚数据脚本，回滚代码即恢复旧行为（已提交数据格式兼容）。

## 实现顺序与依赖

1. T1 默认 RR 快照接入与读路径（ISS87）：`statement_snapshot`、DataScan 压制/墓碑、DML 快照解析与 pipeline 穿线；产生可见性测试 RED→GREEN。前提：无。
2. T2 过期快照写冲突与闸门交接：依赖 T1 的行解析/快照穿线；加入过期写 40001/毒化、毒化检查覆盖 RR、终结闸门释放顺序与基线改写。前提：T1。
3. T3 组提交账目清理：独立小修，位于同一 `TransactionManager`/组路径；可在 T2 后验证，避免与 T1/T2 共享文件冲突。
4. T4 auto-commit 写独占串行（ISS85）：依赖 Iteration 000 的闸门交接与快照语义；改 `AutoCommitWriteGate`/路线目标闸门并补并发写测试。
5. T5 并发写/冲突率基准与残余基线收口：依赖 T4 行为确定；更新 `benches/concurrent_bench.rs` 与测试注释/旧语义残留审计。
6. T6 中英文 README、模块收尾同步清单与 M19 分批全量：依赖 T1–T5 全部代码/测试/基准；完成文档核对、受影响回归与全量分批验证。

## 验证设计

- 直接行为判定：库 API 真实入口断言 `SqlOutcome`（行集/affected）、`SqlError.sqlstate`、`TransactionSession` 返回、`DatabaseLocked` 文案与时序固定重复次数；CLI 真实子进程通过 `tx_statement_test` 验证 JSON 行输出；组提交积分通过路由多文件显式事务验证账目与 WAL/可见性；不建立判定层或身份证明机制。
- 易变性/时序类：并发 auto-commit 自增沿用固定轮次（如 10 轮）反复断言；排队/回滚交接类用例固定轮次取每轮结果并保持 `--test-threads=1`。
- 受影响回归集（Iteration 000 收尾，默认档）：`--lib`、`--bins`、`default_isolation_test`、`mvcc_tombstone_visibility_test`、`tx_statement_test`、`serializable_isolation_test`、`single_writer_guard_test`、`isolation_level_test`、`explicit_tx_test`、`concurrent_test`、`statement_cancellation_test`、`group_tx_session_test`、`group_commit_protocol_test`、`cross_db_dml_test`、`full_table_dml_test`、`upsert_test`。每批 8–12 目标、一次独立 `cargo test … -- --test-threads=1`，批间串行；不取全量锁（非全量档）。
- 收尾全量（Iteration 001 T6）：按 M19 执行器对实际 `tests/*.rs` 字典序分批（每批 8–12 目标，约 18 批含 lib/bins）、批间串行、每批 `--test-threads=1`；开始前以操作系统排他锁获取 `<git-common-dir>/full-test.lock` 并持至末批结束，记录直接/等待获得锁与各批 0 failed；预算理由：触及并发与生命周期原语并到达里程碑交付门槛。
- 基准：`cargo bench --bench concurrent_bench -- --test`（criterion 冒烟，不跑长基准）确认新组可编译执行。
- 文档人工核对：中英文 README 的 MVCC/入口/Known limitations 三处与行为规格逐条一致；模块收尾同步清单由后续单元读取。
- Lean：None（无形式化义务；本 change 不改 `formal/` 或 Lean 契约）。

## 风险与回滚

- 风险 1（行级冲突可达面）：索引条目为当前映射，删除或改键后的旧快照行在索引点查中不可达；整表数据页扫描与同键版本链可解析。设计中按既有索引边界处理并在 D1/D2 前提标注，若验收要求索引点查还原已删/改键旧行，需停止按 `replan` 处理，不偷加索引格式或隐藏兜底。
- 风险 2（快照穿线遗漏）：除 UPDATE/DELETE/UPSERT 外，FK 级联子操作、CALL `write_row`（仅插入，约束检查最新态）与跨库参与事务可能经过不同构造点；T1/T2 必须核对 `create_executor_from_plan` 所有 DML 臂与 `OperationContext` 读写通道，发现需改变接口/范围时按停止条件回报。
- 风险 3（闸门交接回归）：释放顺序移动触及提交/回滚/毒化/组中止/回收多条路径；任何路径漏释放会导致零预算 `DatabaseLocked` 或等待者卡死，过早释放会导致等待者看到未提交版本并误判 40001/丢失更新。以既有 queue/timeout 测试与新增并发/回滚测试约束；锁序仍为 `write_gate → session_gate`，不得持 `std::sync::Mutex` 跨 await（M13）。
- 风险 4（过期写判据误报）：写者持有独占闸门前可能观察到其他事务已提交但快照不包含的新版本；这正是 40001 意图；中止版本跳过避免回滚后误报。非冲突行必须保持原行为，普通约束错误不得转 40001。
- 风险 5（基线/文档漂移）：旧 RR 断言散布多个测试文件，可能遗漏；T5/T6 全量分批会暴露，若仅旧语义断言则按基线改写处理，若暴露产品缺陷则按缺陷流程回报，不扩范围。
- 风险 6（组提交收敛超时既有边界）：`wait_group_members_resolved` 5 秒超时后仍可能释放 gate 而成员未全收敛（MS60 既有合同），本 change 不改变；在 T6/风险中记录为 MS70 范围。
- 回滚：代码变更不涉及页/WAL/文件格式与数据迁移；回滚本次提交即可恢复旧隔离语义（测试/README/基准随代码回退）。未提交事务由既有回滚/回收处理；不提供升级/降级脚本。

## 2026-12-21 增补：ISS110 缺水位修复（Iteration 002）

关联：proposal R1/R2/R7（不新增/不裁剪 requirement）、change `tasks.md` T7–T8 与 Iteration 002、Cycle `iterations/002-iss110-missing-watermark/000-initial.md`、Iteration 001 / Cycle 000 Plan Review（`replan-required`）。ISS110 已由 Recorder 在 master 登记（`.agents/issues/ISS110-readonly-session-default-rr-empty-rows.md`，Status open，只读参考；本 change 不编辑 Issue 文件）；修复合入 master 后由 Recorder 关闭。

### 现状与根因（新证据）

- MS69 Iteration 000 T1（`966a071`）将默认 RR 的 `Database::statement_snapshot` 改为返回快照：显式事务返回 begin 快照（`Snapshot::new(tx_id, active)`，`high_water = tx_id`），auto-commit 返回 `statement_view`（`high_water = TransactionManager::current_tx_id()`；`src/database.rs:1029-1048`，`src/transaction/snapshot.rs:30-105`）。
- `Database::open_internal`/`assemble`（`src/database.rs:686-960`）只在 `OpenMode::ReadWrite` 分支恢复并 `transaction_manager.advance_past(max(wal_observed_max, site_watermark))`（`:856-902`）；`OpenMode::ReadOnly`（共享文件锁、`assert_no_pending_wal` 零写入）跳过恢复与分配器推进（`:799-808`、`:826`、`:856`），allocator 保持 0。于是只读会话默认 RR 的 auto-commit 语句视图 `high_water == 0` 过滤全部存量行，只读显式 `begin` 分配 id 1 后的 begin 快照仍低于存量行 `create_tx_id`（静态推导）；`RowCursor`（`src/pipeline.rs:2542`）、`ANALYZE TABLE`（`:4428`）、只读附加库扫描（`:3195`）、CLI `--readonly`、只读 ATTACH、`rtsql backup` 副本验证（`src/cli/lifecycle.rs:478-560`）同源。
- 同根因扩展（规划期新复现）：`Database::backup_to` 仅 `tokio::fs::copy(self.path(), dest)` 复制单一 `.db`（`src/database.rs:1791`），不复制 `.checkpoint`/`.wal`；`tests/fixtures/legacy/legacy_g1.db`/`legacy_g2.db` 也无伴生站点/WAL。读写打开时 `assemble` 先由 `WalWriter::open` 创建 `.wal`（`src/database.rs:826-846`）再执行恢复（`:856-876`），恢复经 `RecoveryResult::checkpoint_tx_watermark` 读取站点水位（`src/wal/recovery.rs:831-855`）；无站点/无 WAL 的副本与 legacy 样本、以及旧 16B 站点无 `tx_watermark`（`src/wal/checkpoint.rs:91-104`）或零水位/撕裂站点使 `site_watermark`/观测值为 `None`/0，allocator 仍为 0。所有缺少可恢复 tx-id 水位的打开路径都会隐藏存量行，且读写打开会把新事务 id 从 1 重新分配，与存量版本 `create_tx_id` 撞号，破坏快照可见性与事务 id 单调不复用前提。
- 动态证据（HEAD `97d45ad`）：Act M19 B01 首跑与复核 `backup_cli_test` 3 failed、已执行部分 126/3/0；`readonly_session_test` 7 passed / 8 failed；规划期定向复现：`backup_test backup_after_crash_tail_matches_reopened_truth` 0/1 failed（copy 只读 `count_rows` 得 0，期望 15）、`legacy_compat_test legacy_db_opens_queries_and_writes` 0/1 failed（`SELECT * FROM users` 得 `[]`，期望 3 行）、`table_statistics_test analyze_readonly_does_not_create_or_grow_files` 0/1 failed（ANALYZE 行数为 0）。修复前 B01 失败不构成全量通过。
- 约束面：`tests/diagnostics_wait_test.rs::file_page_read_records_io`（`:168-220`）依赖只读正常打开不预热数据页（打开后的查询须真实读文件页、Io > 0）；`tests/readonly_session_test.rs::r3_readonly_session_writes_nothing` 要求只读打开/查询/checkpoint/close 零字节写入与零伴生文件变化；`tests/encryption_test.rs::torn_magic_site_does_not_advance_watermark`（`:592-634`）只断言水位 `< 424242`；`tests/checkpoint_skip_test.rs` 使用 `watermark = 0` 哨兵站点且要求零工作 close 不改写站点/WAL 字节；`VersionHeader` 的 `DELETED_TX_ID = u64::MAX - 1` 与 `UNSET_TX_ID = u64::MAX` 是哨兵（`src/transaction/version_chain.rs:4-7,81-90`），墓碑/中止槽的 `commit_tx_id()` 返回 `Some(DELETED_TX_ID)`，不得直接纳入 max。

### D8（已采纳，M24 专家咨询）：打开期统一建立 tx-id 水位，复用现有快照映射

- **只读与读写共用打开期水位解析**：
  - 读取 `.checkpoint` 站点水位：明文/无 crypto 走 `read_site_file_anchored`，crypto 走 `read_site_file_anchored_with_cipher`（使用打开文件时派生的 cipher；`src/wal/checkpoint.rs:149-184`）。只读打开在既有 `validate_wal_pair`、`assert_no_pending_wal` 与 `table_manager.open_or_init` 完成之后读取，保持错钥 `InvalidKey`、未决 WAL 拒绝、外来/陈旧站点拒绝的错误优先级；读写打开保留既有恢复结果 `max(wal_observed_max, checkpoint_tx_watermark)`（`WalWriter::open` 已先创建 `.wal`，站点水位由恢复读取），不新增站点直读、不改变恢复/重放/站点写入协议。
  - 只读 `observed = site.tx_watermark.unwrap_or(0)`；读写 `observed = max(wal_observed_max, checkpoint_tx_watermark.unwrap_or(0))`。**仅当 `observed == 0` 时**扫描活基表数据页版本头兜底：遍历 `TableManager` 当前活基表（跳过 `CatalogKind::View`）沿 `TableMeta::data_page_head` 与 `SlottedPageRef::header().next_page_id` 走链（visited 环保护；`src/storage/data/table_manager.rs:687,920,3960,4032`），每槽负载长度 ≥ `VersionHeader::SIZE` 时解析版本头。纳入所有槽的 `create_tx_id`（含旧版本链、墓碑 deleter、未提交槽；`0` 为中止哨兵）；`commit_tx_id` 仅在 `!vh.is_deleted()` 且为有效 id 时纳入；`DELETED_TX_ID`/`UNSET_TX_ID` 永不进入水位（在 `version_chain.rs` 提供封装哨兵规则的 helper + 单测）。结构损坏槽（槽数越界/短槽/非法槽）按“不贡献 id、跳过/停止当前链”处理，不把既有“打开成功、查询报损坏页错误”变成打开失败；页面 I/O 与加密认证错误照常传播。
  - `transaction_manager.advance_past(observed)`：只读与读写均在打开完成前推进分配器；只读 auto-commit 的 `statement_view` `high_water = current_tx_id() == observed`，只读显式 `begin()` 分配 `observed + 1`（`Snapshot::new` 的 `high_water = tx_id` 高于全部存量 id），两者都看到存量已提交行且不与存量 id 撞号。`OpenMode::Memory` 不变（无存量页，保持从 0 起）。
  - 只读正常有非零站点水位时不扫描数据页（保留 `diagnostics_wait_test` 的只读不预热与打开成本）；缺站点/WAL 的打开（备份副本、legacy 样本、旧 16B/零水位/撕裂站点）才付出一次 O(活数据页) 只读扫描，不写任何字节、不引入缓存文件或格式。
- **复用现有 `statement_snapshot`/`statement_view` 映射，无只读特殊分支**：不改 `Snapshot::is_visible`/`is_visible_self`/`statement_view`/`is_statement_view`，不引入冻结高水位或 `MAX` high_water；只读写语句在 `readonly_rejection`（`src/pipeline.rs:1099-1112`，SQLSTATE 25006）先拒绝，不达 `insert.rs:248` 的 RC 回退分支；页级 `all_invisible_for`/`check_page_all_visible` 收到真实水位；`Database::backup_to` 仍产出单 `.db` 副本，副本只读/读写打开均通过页头扫描自洽建立水位。
- **承担范围（同根因一并修复）**：只读打开家族（`open_readonly`/`_with_key`/`_with_lock_wait`/`open_readonly_with_derived_key`）、CLI `--readonly`、只读 ATTACH、备份副本只读验证、只读显式事务/游标/ANALYZE；以及无站点/无 WAL 的读写打开（`backup_to` 副本、legacy G1/G2 固定样本、删除 `.wal` 仅留有效站点的库）。不另建 change、不推回路线重排（M23）。
- **成立前提**：只读共享锁排除写者且 `assert_no_pending_wal` 保证无未决事务；正常关闭/checkpoint 写入站点水位先于 WAL 截断；活基表数据页链覆盖全部可观察版本头槽；v1 站点无配对锚时信任其非零水位（外部手工替换陈旧 v1 站点可能导致水位偏低，记为残余风险；v2 站点由 `validate_wal_pair` 锚校验拒绝外来/陈旧站点）；被物理移除且站点/WAL 均丢失的历史 tx id 不可恢复，页扫描以最大可观察 id 为界（只影响已不存在版本的 id 复用，不影响可见性/约束正确性）。前提失效或需要改页格式/文件头/WAL/恢复协议/可见性公式时按停止条件返回 Plan。
- **被替代方案**：
  - (B) 只读冻结会话专用高水位（`high_water = u64::MAX` 或专用构造器）：不修读写缺水位（legacy/备份副本读写仍失败并撞号）；给 `Snapshot`/`TransactionManager::begin`/`statement_snapshot` 增加第二套可见性前提并需特殊注入；只读 tx id 仍从 1 起有 `is_visible_self`/活跃集撞号风险，`all_invisible_for` 失效。不选。
  - (C) 有站点推进 + 缺站点只读冻结、读写另做：同一根因两套机制、读写/只读不对称，复杂度最高。不选。
  - (D1) 缺水位时 allocator 从保留高段（如 `1 << 62`）起分配：无下界保证，无法覆盖更大历史 id，违反单调不复用前提。不选。
  - (D2) `backup_to` 随副本写 `.checkpoint` 站点或把水位写入 `.db` 头/页：违反文件头/页格式/checkpoint 行为与备份单 `.db` 产物 Non-goals，且不能修复 legacy 固定样本与手工复制 `.db`。不选。
  - (D3) 对只读会话跳过 `Snapshot::is_visible` 规则 2 或特殊放行：直接违反“不得放宽可见性规则/跳过隔离”，污染共用可见性路径。不选。
  - (D4) 只读打开无条件全页扫描：破坏 `diagnostics_wait_test::file_page_read_records_io`（只读不预热数据页）并使所有只读打开退化为全库 I/O。不选。
  - (D5) 延后到其他 change/Iteration 或改写 legacy/backup 断言：违反同根因随原 Issue 一并修复（公共规则 › 缺陷）与 M19 全量门要求，且掩盖产品回归。不选。
- **验证与回滚**：验证见 Iteration 002 Cycle 的 Task Definitions（T7 定向 RED/GREEN + 3 批受影响回归；T8 持 `<git-common-dir>/full-test.lock` 的 M19 分批全量完整重跑，修复前 B01 失败必须重跑而非补批）。回滚仅代码/测试，无页/WAL/文件格式变化或数据迁移，备份产物仍为单 `.db` 且兼容。
- **收尾同步清单增补（供后续 docs-maintainer / experience-recorder，不在本分支编辑项目文件）**：`MOD01-database.md`——打开期 allocator 水位建立（恢复 WAL/站点水位；只读与缺水位读写从站点/活数据页版本头恢复，缺水位兜底只在 `observed == 0`，只读零写入、正常有站点不预扫）；默认 RR 只读会话可见存量已提交行；`backup_to` 单 `.db` 副本仍可独立打开（只读/读写）。`MOD06-transaction.md`——事务 id 分配器 waterline 前提与哨兵排除（`DELETED_TX_ID`/`UNSET_TX_ID` 不入 max）；`Snapshot` 可见性公式不变。`MOD05-storage.md`——`TableManager` 提供活基表数据页版本头只读扫描供打开期水位恢复（内部支撑）。`ISS110`——记录修复文件/测试/验证结果供 Recorder 关闭（本轮只写 change 产物，不改 Issue 状态）。

## 2026-12-21 增补：ISS111 DDL 写闸门边界与既有窄化合同（Iteration 003）

关联：proposal R5/R7（不新增/不裁剪 requirement；R5 文字未修改，D9 界定其实现范围）、change `tasks.md` T8/T9/T10 与 Iteration 003、Cycle `iterations/003-iss111-ddl-shared-gate/000-initial.md`、Iteration 002 / Cycle 000 Plan Review（`replan-required`）。ISS111 已由 Recorder 在 master 登记（`.agents/issues/ISS111-ddl-exclusive-write-gate-conflicts-with-inflight-narrowing-contract.md`，Status open，只读参考；本 change 不编辑 Issue 文件）；修复合入 master 后由 Recorder 关闭。

### 现状与根因（新证据）

- MS69 Iteration 001 T4（提交 `97d45ad`）为修复 ISS85，把 `AutoCommitWriteGate` 统一为独占类并删除 `acquire_write_gate_shared`：`src/pipeline.rs:625-635`（仅持 `OwnedRwLockWriteGuard<()>`）、`:667-669`（主库叶对 `write_plan_kind(&plan).is_some()` 取独占）、`:953-954`（路由附加目标同型）。`write_plan_kind`（`:1114-1141`）的 15 个写变体单源同时被 `readonly_rejection`（`:1099-1112`，SQLSTATE 25006）与闸门消费，其中 9 个为 DDL 形状：CREATE TABLE、CREATE TABLE AS SELECT、CREATE INDEX、ALTER TABLE、DROP INDEX、TRUNCATE、CREATE VIEW、DROP VIEW、DROP TABLE；6 个为 DML/CALL：INSERT、UPSERT、INSERT SELECT、UPDATE、DELETE、CALL。T4 之前（`97d45ad^`）默认 RR/RC 的 auto-commit 写取共享类、Serializable 取独占（`AutoCommitWriteGate::acquire(db, isolation)`）；`acquire_write_gate_shared` 与 `acquire_write_gate` 同用 `lock_wait_budget` 并返回同一 `DatabaseLocked` 文案（无 SQLSTATE）。
- 既有 DDL 并发合同是已验收产品行为，不是旧默认语义残留：`tests/ddl_layout_publication_test.rs`（文件头归属 MS37 Iteration 006 T6/T7/T8，ISS25/ISS28/ISS29）与归档 MS37「同表布局窄化 DDL 串行化」、MS40（ISS39）「同表 ADD COLUMN 等待在途窄化、跨表不受影响、重开一致」规格：同表并发窄化 DDL 显式点名表拒绝（令牌在 `src/storage/data/table_manager.rs:3135-3145`）、拒绝不清除在途读拒绝（`NarrowingState::ensure_readable`，`:223-229`）、跨表 DDL 不受影响；ADD COLUMN/ADD CONSTRAINT/DROP CONSTRAINT/RENAME 经 `wait_out_same_table_narrowing`（`:2617-2634`，调用点 `:1884/:2433/:2528/:2671`）等待同表窄化；`CREATE INDEX` 回填在 `src/executor/create_index.rs:210` 调用 `ensure_readable`。
- 失败证据（HEAD `1979fbe`，Act Response 与 ISS111）：M19 分批全量 B04 首跑 `ddl_layout_publication_test` 17 passed / 2 failed / 0 ignored（`concurrent_same_table_ddl_is_refused` `:647` 失败、`add_column_waits_out_inflight_narrowing_and_reopen_matches` 辅助 `:812` 前结束）；单用例复核两例 0/1 failed（5.09s/5.10s，与默认 5000ms 写闸门等待预算一致），整批复核 108/2/0；B05–B18 未执行。两条失败均收到 `SqlError { message: "database is locked: write gate held by another writer: ...", sqlstate: None }`，在到达按表令牌拒绝/等待锚点之前就被全局独占闸门拦截。T7（ISS110）未改 `pipeline`/闸门/DDL，与该失败无关。
- 边界与依赖核查（静态）：DDL 执行器不递归进入 `pipeline` 或再取写闸门（`ALTER TABLE` 经 `transaction_manager.commit/abort`，CTAS 经 `transaction_manager`，`TRUNCATE` 的 `checkpoint()` 只取 `session_gate`）；`InsertSelect` 归一递归以 `WriteGatePolicy::Held` 不重取而 `CALL`/路由 DML 目标取独占；显式事务叶（`src/pipeline.rs:1772-1788`）对 `write_plan_kind` 首写取独占并登记至事务终结，显式事务内 DDL 仍为现有「部分立即生效/其余 0A000」语义（MS71 Non-goal）；`backup_to`（`src/database.rs:1747-1827`）在停写窗口持独占 `write_gate`（`:1790`）后 checkpoint + 单 `.db` 复制，依赖写闸门排除一切改页/目录语句（含 DDL）；`readonly_rejection` 先于闸门与写入；读形状与 `open_rows` 不取闸门。

### D9（已采纳，M24 专家咨询）：默认 RR/RC auto-commit DDL 恢复共享写闸门，DML/CALL 保持独占

- **采纳方案（方向 (a) 的共享 guard 变体）**：
  - 默认 `RepeatableRead` 与 `ReadCommitted`：6 个 DML/CALL 形状的 auto-commit 语句取**独占**写闸门（保持 ISS85/R5 数据面写串行）；9 个 DDL 形状取**共享**写闸门（与 DML/CALL 独占持有者、显式事务独占持有者及 `backup_to` 停写窗口互斥；DDL 之间恢复 T4 前按表并发，由既有 `NarrowingState`/令牌/等待/read-refusal 合同约束）。
  - `Serializable`：保持全部 15 个写形状取独占写闸门（MS68/R7 兼容，不改变既有保守串行行为）。
  - 显式事务首写叶（`src/pipeline.rs:1772-1788`）继续对任意写形状取独占并登记至事务终结；路由附加目标 DML 臂（`:953-954`）继续独占；`WriteGatePolicy::Held`（InsertSelect 归一递归）不重取；附加目标 DDL/CTAS 仍计划期拒绝。
  - 写形状单源不变：`write_plan_kind`/15 变体仍同时服务 `readonly_rejection`（25006 文案与 SQLSTATE 逐字保持）与闸门类别判定（由同一形状清单派生 DML/CALL 与 DDL 类别，不引入第二份易漂移的 15 臂清单）。
  - `Database` 恢复 `acquire_write_gate_shared`（同 `lock_wait_budget`、超时 `DatabaseLocked` 文案与 `sqlstate: None`，仅以 `read_owned()` 取共享 guard）；`AutoCommitWriteGate` 按「形状类别 + 会话隔离级别」持有共享或独占 guard（`OwnedRwLockReadGuard`/`OwnedRwLockWriteGuard`），guard 持至语句事务提交/回滚完成返回。
  - 不改 `NarrowingState`/令牌/等待/read-refusal 与 DDL 执行器；不改 `backup_to`、`readonly_rejection` 语义、显式事务内 DDL 语义（MS71）、快照/隔离级别语义、页/WAL/文件格式或数据迁移；既有 DDL 合同测试断言不变且转 GREEN。
- **R5 实现范围界定（不修改 proposal R5 正文）**：R5 写「默认 RepeatableRead（及 ReadCommitted）的 auto-commit 写语句取独占写闸门」，字面可覆盖 DDL；但 R5 的根因与验收子句（并发同行自增、同主键 INSERT、路由附加目标与 CALL 写形态、ISS85）全部是数据面写，且既有 MS37/MS40 已验收产品合同要求 RR/RC 的 DDL 之间按表并发与在途窄化拒绝/等待。本设计将 R5 的「写语句」在实现范围上界定为 6 个 DML/CALL 形状；9 个 DDL 形状在 RR/RC 取共享写闸门（仍受写闸门体系约束，不与独占持有者并行），Serializable 保持全形状独占；ISS85 关闭不受影响。若用户要求 R5 字面覆盖 DDL 独占，则 R5 与既有 DDL 并发产品合同直接冲突，需用户在需求层裁定，不在实现层静默改写 DDL 合同测试。
- **前提**：`97d45ad^` 的 RR/RC 共享 / Serializable 独占行为是 T4 前已验证基线；现有 DDL 合同测试代表已验收产品行为；`backup_to` 独占停写窗口与 DML/CALL 独占策略保持不变；DDL 执行器不递归取写闸门（静态核查）；`WriteGatePolicy::Held` 递归不重取；显式事务叶保持独占并登记。前提失效或需要改按表/分资源闸门、改显式事务 DDL 语义、改备份产物或测试断言时，停止并返回 Plan。
- **被替代方案**：
  - (b) 调整既有 DDL 并发测试合同以匹配独占闸门：需删除/改写 MS37/MS40 已验收产品合约断言（同表点名拒绝、读拒绝保持、跨表不受影响、ADD COLUMN 等待/重开一致），属为了让新实现通过而弱化既有产品合同；且会把 DDL 语义冲突降级为全局锁超时，拒绝。
  - (a0) DDL 完全不取写闸门：DDL 可与 auto-commit DML/CALL 独占写者、显式事务未提交写者并发改页/目录，并可在 `backup_to` 的 checkpoint + 单 `.db` 复制窗口内写入，破坏副本一致性；与「保证与 DML/显式事务/备份边界」目标冲突，拒绝。
  - (a2) 所有隔离级别（含 Serializable）的 DDL 取共享闸门：改变 T4 前/ MS68 的 Serializable 保守全局串行合同，扩大 R7 兼容验证面且无 ISS111 收益，不选。
  - (a3) 仅 `ALTER TABLE`/`CREATE INDEX` 共享，其余 DDL 维持独占：引入第二层 15 变体细分、改变 T4 前 RR/RC 其余 DDL 的既有并发行为；`DROP TABLE`/`TRUNCATE` 等无窄化检查的形状与在途窄化并发是既有暴露面而非 ISS111，不在本最小修复内混入，不选。
- **风险与边界**：
  - 全局闸门粒度：共享 DDL 持闸期间，所有 auto-commit DML/CALL 与显式事务首写按 `lock_wait_budget` 等待，超预算 `DatabaseLocked`（无 SQLSTATE）；这是 R5 独占 DML + 库级单写闸门的预期边界，不改按表/并行写架构（I103 非本 change 范围）。
  - 既有暴露面恢复：无 `NarrowingState` 检查的 DDL 形状（CREATE TABLE、CTAS、CREATE VIEW、DROP VIEW、DROP INDEX、DROP TABLE、TRUNCATE）与在途窄化并发、`rename_table` 跨表 FK 快照注释前提、detached spawn 取消窗口（MS70/ISS102）、`ALTER TABLE ADD CONSTRAINT` 前置扫描先触发 `ensure_readable` 拒绝而非等待，均为 T4 前既有行为或既有问题，不由 D9 新引入；若执行中复现为实质缺陷，按 M20/M23 报告 Issue 候选，不在 ISS111 最小修复内扩范围。
  - 验证必须覆盖共享/独占双向边界：DDL 在途时 DML/显式事务/备份按预算等待而非穿透（防止误实现为无 guard）；RR/RC 跨表 DDL 与同表语义恢复（既有两 RED 用例）；Serializable DDL 仍独占；只读 25006 15 形状不变；`InsertSelect` 递归与 CALL/路由路径无重取死锁；M13 不持 `std::sync::Mutex` 跨 await；锁序 `write_gate → session_gate` 不变。
- **验证与回滚**：验证见 Iteration 003 / Cycle 000 的 Task Definitions 与 Verification（T9 先行测试与定向回归；T10 README 核对；T8 修复后持 `<git-common-dir>/full-test.lock` 的 M19 分批全量完整重跑 18 批——当前 N=204 ⇒ 17 批×12 文件 + `--lib --bins`）。修复前 B01–B03 通过不构成修复后全量通过；写闸门分类改动进入 `src/pipeline.rs`/`src/database.rs` 核心入口，影响全部批次，必须全部重跑。回滚仅代码/测试/文档，无格式/WAL/数据迁移。
- **收尾同步清单增补（供后续 docs-maintainer / experience-recorder，不在本分支编辑项目级文档）**：`MOD02-pipeline.md`——auto-commit 写闸门按形状与隔离级别分派：默认 RR/RC 的 DML/CALL 独占串行、DDL 共享并与独占持有者互斥；Serializable 全部写形状独占；显式事务首写、路由附加 DML 目标、只读 25006 面保持不变；既有 DDL 按表在途窄化合同保持。`MOD01-database.md`——库级写闸门同时提供独占与共享预算等待（同一 `DatabaseLocked` 面），`backup_to` 停写窗口与共享 DDL 互斥。`MOD05-storage.md`——补记 `NarrowingState` 令牌/等待/read-refusal 合同在 RR/RC auto-commit DDL 并发下继续生效（DDL 不再被全局独占闸门提前拦截）。`README.md`/`README.zh-CN.md` 由 T10 在本分支同步后随收尾清单核对。`ISS111`——记录修复提交/测试/验证结果供 Recorder 在合入 master 后关闭；`ISS110` 仍按 D8 清单收口。

## 2026-12-21 增补：ISS112 崩溃恢复提交标记回填（Iteration 004）

### D10（已采纳，M24 专家咨询）：ISS112 修复——恢复期回填已提交事务的数据页版本头提交标记

- **根因（静态核对 + Plan Review 动态复现；精确引入提交待 T11 `git bisect` 确认）**：
  - 失败用例 `tests/recovery_committed_tombstone_test.rs::commit_after_midtx_checkpoint_survives_crash`（`:584-609`）：显式事务 `INSERT t(2,20)` + `DELETE t(1)` → 事务内 `db.checkpoint()` → `db.commit(tx)` → 崩溃（`wal_buffer.shutdown()` 后 drop，不 `close()`，脏页丢失）→ 重开 `COUNT(*)` 期望 1、实际 0（Plan Review 独立复现退出 101，0 passed / 1 failed / 0 ignored，`:609` left 0 / right 1）。
  - 事务内 checkpoint（`src/wal/checkpoint.rs:408-497`）步骤 2 `flush_all()` 把事务未提交版本刷盘（INSERT 版本 `create_tx_id=T, commit_tx_id=None`；DELETE 墓碑 `create_tx_id=T, commit_tx_id=DELETED_TX_ID`），步骤 2.5 补写 `BeginTxn` 标记，步骤 7 `rewrite_truncate(lsn)` 截掉该事务此前的 data records。随后 `TransactionManager::commit`（`src/transaction/manager.rs:143-197`）先持久化 WAL `CommitTxn`，再 `commit_mark_versions`（`:427-438`）只把 `commit_tx_id = Some(T)` 写进内存脏页；崩溃丢脏页后磁盘页头仍为 None。
  - 重开恢复（`src/wal/recovery.rs::full_recover_inner`）WAL 只剩 `BeginTxn`/`Checkpoint`/`CommitTxn` ⇒ `committed_tx_ids={T}`、`will_redo=false`、`redo_count=0`、`known_uncommitted_tx_ids` 空 ⇒ 不进入 `mark_uncommitted_aborted`/`rebuild_pk_indexes`，也没有对「WAL 已判提交但页头 None」的版本做任何写入。
  - 默认 RR（MS69 `966a071`）令 `statement_snapshot` 返回语句视图、`DataScanExecutor`/`superseder_suppresses`（`src/executor/data_scan.rs:358-390,540-557`）按 `Snapshot::is_visible`（规则 1 要求 `commit_tx_id = Some`）过滤：新插入行被过滤，DELETE 墓碑抑制旧行 ⇒ 整表计数 0。master `9a4bcdd` 默认 RR 无快照不检查提交标记，故通过；`git diff --stat 9a4bcdd f7020f4 -- src/wal` 为空 ⇒ `966a071` 暴露了基线已存在的恢复协议缺口；`859f00b`（不含 T9/T10）同样失败 ⇒ 非 T9/T10 引入，非既有 master 缺陷。静态收窄预期 `git bisect` 首个 bad = `966a071`（不作为已定位事实；由 T11 动态确认并写入 Act Response）。
  - 同根因第二路径：提交前页已因驱逐/`flush_all` 落盘（页头 None）而 WAL data records 仍在；恢复 `redo_count>0`，但 `redo_tuple_at_row_id`（`recovery.rs:245-373`）对已存在 slot 短路不重写版本头，同样留下未提交编码被默认 RR 过滤。修复必须同时覆盖 `redo_count==0` 与 `redo_count>0` 两条路径。
- **采纳方案（方向 A：恢复期提交标记对账/回填）**：
  - `src/wal/recovery.rs::full_recover_inner` 在 Step 2 redo 与 `persist_replayed_tails` 之后、Step 3 `mark_uncommitted_aborted` 与 Step 4 `rebuild_pk_indexes` 之前，对最终 `committed_tx_ids`（含 Step 1.25 组决议 promoted 成员）执行一次提交标记回填。`committed_tx_ids` 为空直接返回（clean open 零扫描、零额外成本）。
  - 扫描范围：`catalog().scan_tables()` 的活基表（跳过视图），沿 `data_page_head` 链遍历数据页；只读收集满足「原始 `commit_tx_id` 为未提交（`is_none()`）、creator 为真实事务号（排除 `0`/`UNSET_TX_ID`/`DELETED_TX_ID` 哨兵）且 `committed_tx_ids.contains(&creator)`」的非删除槽，闭包外经既有 `update_version_header_in_data_page` 写 `VersionHeader::commit(creator)`（`commit_tx_id = Some(create_tx_id)`，保留 `next_version`；不移动槽、不改 tuple 字节、不新增第二套提交编码）。闭包内不 await、不递归调用 BufferPool（M13）；损坏槽复用既有 `RecoverySkip` 报告（M22 无新增直写）；写失败映射 `WalError::RedoFailed` 使打开显式失败。
  - 哨兵排除集中在 `src/transaction/version_chain.rs`（哨兵常量唯一所有者）新增只读判定 helper（如 `committed_backfill_tx_id(&self) -> Option<u64>`），避免 `recovery.rs` 复制哨兵常量；复用现有 `VersionHeader::commit` 编码，不新增提交/墓碑编码。
  - 集合互斥：`known_uncommitted_tx_ids` 已 `retain(|id| !committed_tx_ids.contains(id))`；回填只认 `committed_tx_ids`，未提交/已中止事务（含回滚删除墓碑）由 `mark_uncommitted_aborted` 按既有条件中和，回填不得触碰；先 abort 后 commit 的既有「commit 胜出」规则一致。墓碑（`commit_tx_id = DELETED_TX_ID`）跳过不改写：已提交删除语义由 creator 可见性承载。
  - 重建门控默认保持 `redo_count > 0 || !known_uncommitted_tx_ids.is_empty()`，不因回填计数额外触发 `rebuild_pk_indexes`（mid-tx checkpoint 步骤 2 已把索引页与数据页一并刷盘，本序列磁盘索引即提交后状态；`rebuild_pk_indexes` 现有判活谓词已接受 `create ∈ committed_tx_ids`，无需改动）。若实施发现索引一致性风险或评审要求保守门控，须先返回 Plan 确认（不静默改变恢复性能/页分配面）。
  - 页可见性摘要与水位：回填只改 `commit_tx_id`，不改 `create_tx_id`/`min_create_tx_id`，不调用 `set_all_visible`；`max_data_page_tx_id`/`watermark_tx_id` 与 `advance_past` 结果不受影响；恢复幂等（未刷盘再次崩溃重跑一致；恢复后 `close()`/checkpoint 走完整九步刷出 Some 页头并截断 WAL；后续扫描跳过已提交槽）；只读打开不运行恢复且 `assert_no_pending_wal` 拒绝 pending WAL，边界保持；加密库经明文缓冲页/既有加密写盘路径，不触碰 WAL 帧 AAD/站点格式。
  - 不改 `Snapshot::is_visible`/`is_visible_self`/`statement_view` 映射，不改 `tests/recovery_committed_tombstone_test.rs`/`tests/recovery_unfinished_transaction_test.rs` 既有断言，不跳过恢复阶段，不改页/WAL/文件/站点格式或数据迁移；不改 DDL/写闸门/隔离级别/显式事务语义。
- **被替代方案（不采纳）**：
  - 方向 B（checkpoint/WAL 协议调整：保留未结束事务 data records 或新增提交意图/页列表记录）：v2 加密 WAL 帧以写入偏移 LSN 为 AAD，迁移/重编号记录破坏认证；新增记录类型改变 WAL 协议与旧版本互操作性，违反 R7「无需迁移」；即使重放也因 `redo_tuple_at_row_id` 短路不修页头；长事务期间 WAL 不可截断伤害 checkpoint 回收并影响既有 checkpoint/重放收敛测试。
  - 方向 C（提交路径同步刷页）：`CommitTxn` 已先持久化，崩溃窗口在持久化后、刷页前仍存在；若改为先刷提交标记再持久化 `CommitTxn` 会破坏未提交/中止事务页可被 `mark_uncommitted_aborted` 中和的语义；每事务刷盘吞吐/延迟代价高。
  - 方向 D（扫描/可见性侧把 `create_tx_id ∈ committed_tx_ids` 当已提交，或放宽 `Snapshot::is_visible`）：违反任务禁令与可见性不变量，引入第二套可见性事实来源；且不持久——后续 checkpoint 刷出 None 页头并截断 WAL 后数据永久不可见。
  - 改写既有测试断言/跳过恢复/把默认 RR 降级回无快照：全部禁止。
- **前提**：`committed_tx_ids`（Step 1.25 之后）是 WAL 提交权威；恢复先于任何读路径；`update_version_header_in_data_page` 只改页头不移动槽/不改 tuple 字节；现有 `RecoverySkip` 报告通道可复用；仅在 `committed_tx_ids` 非空时扫描。前提失效、需要改页/WAL/站点格式、改可见性公式或需要改 `rebuild_pk_indexes` 门控/恢复协议时，停止并返回 Plan。
- **风险与残余未知项**：
  - 提交-检查点并发窗口（专家静态推断，未复现）：`TransactionManager::commit` 在 WAL `CommitTxn` 持久化后释放 `session_gate`，随后才执行 `commit_mark_versions`；并发 `checkpoint_under_session_gate` 若在该窗口截断 `CommitTxn` 并刷出 None 页头，重开 WAL 无该事务号，方向 A 无从回填。T11 需静态核对并在可行时以定向测试判定该窗口是否可达：若确认可达且修复需要改变 commit/checkpoint 顺序或 `session_gate` 覆盖范围（并发与生命周期原语变化），按 M20/M23 报告 Issue 候选并停止返回 Plan，不在本最小修复内扩范围；若判定为理论窗口或不在 ISS112 最小范围，记录于 Act Response 供 Recorder 登记待确认。
  - 新增全表数据页扫描仅在恢复且 `committed_tx_ids` 非空时发生（clean open 零额外成本；崩溃恢复含已提交事务多一遍轻量页读，多数场景本已因 `redo_count>0`/known_uncommitted 触发 `rebuild_pk_indexes` 全表扫描）；未做基准，性能取舍记录为已知代价。
  - `redo_tuple_at_row_id` 短路行为不改（方向 A 在其后统一回填覆盖）；并发 DML 与 checkpoint 交错属既有并发面，不在本次扩展。
  - 旧受损夹具 `tests/recovery_committed_tombstone_test.rs::database_left_unopenable_by_old_recovery_opens` 不改，T11 回归确认回填不改变其打开结果。
- **验证与回滚**：验证见 Iteration 004 / Cycle 000 的 Task Definitions 与 Verification（T11 先导 RED：既有 `commit_after_midtx_checkpoint_survives_crash` 不改断言 + 同根因形态新增用例放既有测试文件保持 `tests/*.rs` N=204；GREEN 后 3 批受影响回归；T8 修复后持 `<git-common-dir>/full-test.lock` 完整重跑 M19 18 批：N=204 ⇒ 17 批×12 文件 + `--lib --bins`，批间严格串行、`--test-threads=1`、覆盖对账 missing/extra/duplicate 0；修复前 B01–B18 与 B06/B12 复核结果不构成修复后全量通过）。回滚仅代码/测试，无格式/WAL/数据迁移。
- **收尾同步清单增补（供后续 docs-maintainer / experience-recorder，不在本分支编辑项目级文档）**：`MOD06-transaction.md`/`MOD05-storage.md`——恢复期对 WAL 判定的已提交事务回填数据页版本头提交标记（`commit_tx_id = Some(create_tx_id)`，墓碑不改写，未提交/中止仍由既有中和路径处理）；`MOD01-database.md`——读写打开恢复在 redo 后完成提交标记对账，水位/只读边界不变；`ISS112`——记录 `git bisect` 定位结论、修复提交、测试与验证结果供 Recorder 在合入 master 后关闭；`ISS110`/`ISS111` 仍按 D8/D9 清单收口；并发提交-检查点窗口若经实施确认，按 Recorder 登记新 Issue 候选。
