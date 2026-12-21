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
