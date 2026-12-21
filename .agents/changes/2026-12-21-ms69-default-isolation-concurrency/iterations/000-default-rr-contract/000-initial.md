# Iteration 000 / Cycle 000: 默认 RepeatableRead 快照、过期写合同与组账目清理

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T1, T2, T3
- Inherited scope: proposal 的 R1–R4、R6 及 R7 中与默认 RR 合同/基线改写/兼容相关的部分；design 的 D1–D3、D5、D7；MS69 条目 Scope 中显式事务 begin 快照、扫描/索引/DML 读路径、过期快照写 40001/毒化、写闸门交接、组提交成员账目清理部分；ISS87、ISS86 与 ISS85 根因中的写闸门交接/可见性闭合相关部分。
- Excluded scope: T4（默认/RC auto-commit 独占闸门与 ISS85 并发写数据损坏修复，Iteration 001）、T5（并发写/冲突率基准）、T6（中英文 README、模块同步与 M19 分批全量）；并行多写者/跨进程多写；DDL 回滚与 DDL 冲突判据；索引条目多版本化/删除或改键旧快照行的索引重建；server 协议；Lean 路线 change；文件/WAL/页格式与数据迁移。

**Applicable M**

- M13（async 执行风格）：async 路径不持 `std::sync::Mutex` 跨 `.await`；闭包内禁止 `.await`（FnOnce 非 async 编译期强制）；BufferPool 闭包内禁止递归调用其他 BufferPool 方法；BTree 写操作通过 `BTree::from_root()` + `spawn_blocking` 隔离。
- M19（测试执行与验证命令）：全量回归验证 SHALL 分批执行：测试目标（`--lib`/`--bins` 与各集成测试文件）按确定性顺序分组，每组一次独立的 `cargo test … --test … -- --test-threads=1` 调用，批间顺序执行、同一时刻只有一批在跑；SHALL NOT 用一次无目标过滤的全量调用跑完（无论串行还是默认并行度），SHALL NOT 用默认并行度跑任何全量批次。批大小按机器能力调整（经验值 8–12 个目标/批）；分组顺序固定（如目标名字典序），保证覆盖可核对、不重不漏。单次目标验证（`--test <name>`、单独 `--lib` 等非分批运行）同样使用 `--test-threads=1` 串行执行；SHALL NOT 用默认并行度跑任何测试调用（含单元测试与定向运行）。新增测试 SHALL 保持「单用例自带独立 TempDir 现场」形态，不依赖并行度，也不得引入对执行顺序、并发度或批次边界的假设。验证记录中的全量结论 SHALL 注明分批执行方式并保留各批的 passed/failed 计数；全量 Gate 等价于「全部批次各自 0 failed」，缺一批不得声明全量通过。
- M20（范围外缺陷的承载闭环约束）：实施或探索中发现的、当前 change 范围外的实质缺陷，SHALL 走完整承载闭环——登记 Issue（`experience-recorder`）→ 建 change（`plan`）→ 实施修复（`act`）→ 收尾（`docs-maintainer`）；SHALL NOT 只做等级分类（严重度、优先级）后搁置。承载落点按缺陷所在层确定；发现方只报告与移交，不在当前 change 内扩范围修复；当前 change 的验收面只覆盖本 change 范围内的行为。
- M22（模块向统一诊断报告信息的接口约定）：诊断经单一门面模块（`rtsql::diagnostics`）收发；各模块不得新增 `eprintln!`/`println!` 直写出口。数据模型与采集接线沿用 `rtsql::diagnostics` 既有门面；诊断只观察，不改变 SQL 结果、错误文本与 SQLSTATE；错误继续走 `Result` 返回值（错误不是诊断事件）；SQLSTATE 三源分类不变。
- M23（自动调度中途缺陷的就地承载约束）：autopilot goal 驱动派发工作（含 change 规划与实施）中途发现的当前 change 范围外实质缺陷，由 `experience-recorder` 直接登记 Issue 后，不为该缺陷另建 change、不推回路线重排，由 `plan` 在当前 change 的 Iteration Map 追加新 Iteration 承载修复（发现后追加，不预建）；`autopilot` 按正常状态路由推进至 Review accepted。缺陷超出该承载方式（需新需求裁定、修改已批准 Acceptance 或扩大 goal 范围）时，子代理停止并回报用户决定，不自动扩权。
- M24（领域判断分叉的专家决策路径）：遇到需要领域判断的分叉（语义选择、契约形式、模型结构、验证策略、对齐方式、工具取舍等）时不上问用户，改为按 `plan` 技能的 `references/expert-consultation.md` 咨询对应只读专家，采用专家建议作为决策依据；调用方负责核实建议、作出决定，并把所选方案、理由与被替代方案记录进既有产物（design、Task Definition、Review Findings 或 Act Response）。专家只返回建议，不修改项目文件、不推进流程；仍然停下回报用户的只有四类：扩大 goal 范围、不可逆操作或数据迁移、修改已批准 Acceptance、触及跨模块公共面且确需用户拍板。

**Objective**

默认 RepeatableRead 的显式事务核心合同成立：begin 快照贯穿扫描/索引/DML 读路径，无脏读、无不可重复读、同事务不出现新旧两版；基于过期 begin 快照写已提交变化时以 SQLSTATE `40001` 中止并毒化整笔，后续语句/游标/提交拒绝、回滚可重试，互不相交写仍可提交；显式事务写闸门在提交/中止可见性更新完成后交接；组提交成员 `commit_by_id` 清理 `tx_versions`；ReadCommitted 与 Serializable 既有合同保持；对应旧语义测试改写与新增测试通过。

**Investigation Facts**

- Starting point: 本 worktree `/home/daivy/projects/RTsql-changes/2026-12-21-ms69-default-isolation-concurrency`，分支 `changes/2026-12-21-ms69-default-isolation-concurrency` 已检出，基准 master `9a4bcdd`（含 MS68 收尾合并 `6896eba` 与后续 `905ebba`/`3d5cd9c`/`9a4bcdd`）；规划前工作区干净，当前无 change 产物目录（本 Cycle 创建）。仓库有 202 个 `tests/*.rs` 文件（另有 `tests/fixtures`、`tests/support`）。本规划阶段只读静态核对源码与既有测试/文档，未运行构建、测试或基准；Gate 2 所需 RED/GREEN 证据由 Act 按 M19 分批与单目标 `--test-threads=1` 规则取得。
- 隔离与快照现状：
  - `src/transaction/mod.rs:20-33`：`IsolationLevel::{RepeatableRead(default), ReadCommitted, Serializable}`；文档明示 RR 保持 `statement_snapshot = None`/无快照扫描。
  - `src/database.rs:1029-1049`：`statement_snapshot(reader_tx_id)` 对 RR 返回 `None`，RC 返回 `statement_view(reader_tx_id)`，Serializable 显式事务返回 `tx_snapshot(tx_id)`、auto-commit 返回 `statement_view(None)`；`statement_view` 取活跃集与 `current_tx_id()` 构造 `Snapshot::statement_view(current, reader_tx_id.unwrap_or(0), active)`。
  - `src/transaction/snapshot.rs:20-98`：`Snapshot { tx_id, high_water, active_tx_ids }`；`Snapshot::new(tx_id, active)` 的 `high_water = tx_id`；`is_visible(create, commit)` 要求已提交、`create <= high_water`、`create` 不在活跃集；`is_visible_self(create, commit)` 仅 `create == tx_id && commit.is_none()`；`contains_active_tx`。
  - `src/transaction/manager.rs:54-75,105-136`：`TxRegistry { active, write_epoch, contexts: HashMap<u64, SerialContext { snapshot, begin_write_epoch }>, poisoned }`；`begin` 对**所有隔离级别**在同一写锁内读取活跃集与 `write_epoch`、生成 `Snapshot::new(tx_id, active)`、登记 `SerialContext` 与活跃集；`tx_snapshot`/`write_epoch`/`first_write_permitted`/`poison`/`is_poisoned`（`:287-324`）。`commit`/`abort_by_id` 清理 `contexts`/`poisoned` 与 `tx_versions`（`:143-190`、`:219-247`）。
  - 结果：RR 显式事务已有 begin 快照账面但 `statement_snapshot` 不返回它；扫描/索引/DML 执行器拿不到快照，默认读路径无快照。
- 可见性执行路径现状：
  - `src/executor/data_scan.rs:358-388`：`superseder_suppresses(vh, snapshot, active_tx_ids)` 对非墓碑新版本在 `commit_tx_id` 为 `None` 时返回 `false`（自身未提交新版本不压制旧版本 → 同事务 UPDATE 后同时产出旧槽与新槽）；墓碑分支对快照使用 `vh.create_tx_id() == s.tx_id() || !s.contains_active_tx(vh.create_tx_id())`（删除者 id 大于 `high_water` 但未在活跃集时被错误视为已提交删除 → 并发删除后旧行被隐藏，破坏可重复读）；`None` 分支按 `active_tx_ids` 扫描开始视图。
  - `src/executor/data_scan.rs:530-550`：槽级可见性使用 `snapshot.is_visible(vh.create_tx_id(), vh.commit_tx_id()) || snapshot.is_visible_self(...)`；墓碑槽本身在 `:530` 跳过。页面级快路径使用 `page_vis.all_visible` / `all_invisible_for(snapshot.high_water())`。
  - `src/executor/scan.rs`（整表 PK 枚举）、`index_scan.rs`、`index_scan_all.rs`、`index_range_scan.rs` 已接收 `Option<Snapshot>`：有快照时从索引 rid 调 `BufferPool::find_visible_version`（`src/storage/buffer_pool.rs:426-620`）沿 `VersionHeader.next_version()` 回溯到首个 `is_visible || is_visible_self` 的版本；无快照时直接读当前槽。`src/pipeline.rs:3462-3636` 的 Scan/DataScan/IndexScan/IndexScanAll/IndexRangeScan 构造臂把 `snapshot` 传入。
  - `src/transaction/version_chain.rs:16-89`：`VersionHeader { create_tx_id, commit_tx_id, next_version }`；`commit()` 保留 `DELETED_TX_ID` 墓碑哨兵；`mark_aborted()` 置 `create_tx_id=0`、`commit_tx_id=DELETED_TX_ID`；`is_deleted()` 判定哨兵。`BufferPool::find_visible_version` 对中止版本（create=0）不满足可见性并沿链后移。
- DML 读路径缺口：
  - `src/executor/update.rs:144-193,219-320,452-500`：`UpdateExecutor` 无 snapshot 字段；单行形态用 `index_manager.search`/`search_all(pk_probe)` 定位并 `read_visible_row_values` 回表核验，整表形态用 `index_manager.scan_all()` 枚举当前索引条目；写路径直接 `read_tuple_from_data_page` 读最新槽的值求表达式并生成 `VersionHeader::new(tx_id, None).with_next_version(old_row_id)`。
  - `src/executor/delete.rs:135-174,319-360,385-470`：同样无 snapshot，索引定位/整表 `scan_all`，删除写墓碑槽并清理索条目。
  - `src/executor/upsert.rs:57-100,254-390,1047-1160`：冲突仲裁用 `search_all` + `read_visible_row_values`（无快照）读当前槽；DO UPDATE/REPLACE 直接复用写路径。
  - `src/executor/insert.rs:123-143`：`read_visible_row_values` 以 `read_tuple_from_data_page` 读当前槽，仅过滤墓碑/不可读槽；重复键/FK 约束检查（`:203-260,523,541`）对当前索引/最新已提交状态判定。
  - `src/pipeline.rs:3638-3760`：四个 DML 构造臂（Insert/Upsert/Update/Delete）不向执行器传 `snapshot`；`:973-993` auto-commit DML 臂在 `target_db` 上 `begin` 隐式事务后以 `None` 快照构造执行器；`:1981-2013` in-tx 叶对附加参与者 `attached_participant_tx` 也传 `(participant_tx_id, None)`，主库调用 `database.statement_snapshot(Some(tx_id))`（RR 当前恒 `None`）。`OperationContext::write_row`（`:3214-3310`）仅构造 Insert 且传 `None` 快照；`OperationContext::read_rows`（`:3320-3390`）用主库 `statement_snapshot(Some(main_tx_id))`。
- 写闸门与终结路径现状：
  - `src/database.rs:1930-1974`：`acquire_write_gate` 独占、`acquire_write_gate_shared` 共享，均 `timeout(lock_wait_budget, RwLock…)`，超时返回 `SqlError { message: "database is locked: write gate held by another writer: <path>", sqlstate: None }`；`:1978-2014` `in_tx_write_guards` 注册表、`register_tx_write_gate`（幂等）、`release_tx_write_gate`、`release_tx_write_guards_for`（主库 + participants）。
  - `src/pipeline.rs:621-648`：`AutoCommitWriteGate` 对 `Serializable` 取独占、对 `RepeatableRead | ReadCommitted` 取共享；`:682` auto-commit 写形状语句在叶入口取得（`write_plan_kind(&plan).is_some()`），作用域持至语句返回；`:968` 路由附加目标按 `database.isolation` 取值。读计划不取闸门。
  - `src/pipeline.rs:1774-1790`：显式事务首写（`!tx_write_gate_held(tx_id)`）总是 `acquire_write_gate()` 独占并 `register_tx_write_gate`；仅在 `isolation == Serializable` 时校验 `first_write_permitted`，失败则 drop guard、`poison(tx_id)`、返回 40001。`:1812-1820` 附加参与者登记独占；`release_tx_write_gates_for`/`release_group_write_gates` 释放。
  - `src/database.rs:1173-1207`：`commit_dispatch` 仅 `Serializable` 毒化提交走 `rollback` 并返回 `SerializationFailure`；`defer_release = isolation == Serializable`；非 Serializable 在 `transaction_manager.commit` **之前**释放 guards；`commit_with_participants`（`:1216-1262`）仅 `defer_release` 时在收敛等待/中止后释组 guards。`rollback`（`:1450-1483`）在参与者/主库中止前释放（`:1457`）；`reclaim_implicit_tx`（`:1313-1360`）在中止前释放（`:1329`）；`group.rs:145-171` 的 `abort_member` 在 `abort_by_id` 前释放。`wait_group_members_resolved`（`src/database.rs:522-545`）有界 5 秒轮询活跃集。
  - 结果：RR/RC 显式事务的等待写者可能在提交标记/活跃集移除或中止清理完成前取得闸门；T1 启用快照、D2 引入行级过期写判据后，该窗口会让等待者看到未提交/半清理版本并误判或读错值。
- 毒化与错误面现状：
  - `src/storage/error.rs:15-21,236-245`：`StorageError::SerializationFailure(String)` Display `serialization failure: {0}`；`SERIALIZATION_FAILURE_SQLSTATE = "40001"`；`sqlstate()` 映射到 40001。
  - `src/pipeline.rs:1151-1173`：`serialization_conflict_error(tx_id)` / `serialization_poisoned_error(tx_id)` 均带 `sqlstate: Some("40001")`；`:2385-2399` `storage_error_sqlstate` 将 `SerializationFailure` 映射 40001，普通错误映射保持（53200/23514/23503/2BP01，其余 None）。
  - 毒化检查目前仅对 Serializable：in-tx 叶 `src/pipeline.rs:1755-1759`；`open_rows` `:2500-2507`；`commit_dispatch` `src/database.rs:1177-1186`。`TransactionManager::poison`/`is_poisoned` 在 `manager.rs:315-324`，`commit`/`abort_by_id`/`commit_by_id` 清理 `poisoned`（`:175-187`、`:236-247`、`:404-413`）。
  - `src/transaction/session.rs:34-40,68-99`：`TransactionSession::{begin,commit,rollback}` 返回 `Result<(), SqlError>`，`session_storage_error` 转发 StorageError 文案与 `sqlstate()`；`src/cli/mod.rs:1308-1325` 事务语句错误臂透传 message/sqlstate。
- 组提交账目现状：
  - `src/transaction/manager.rs:399-414`：`commit_by_id` 计算 `tx_has_versions`、移除活跃集、按有版本递增 `write_epoch`、清 `contexts`/`poisoned`，**不清理** `tx_versions`（唯一缺失清理的终结路径；`commit` `:143-190` 与 `abort_by_id` `:219-247` 均清理）。事务 id 单调、`advance_past` 保证跨重开不复用，泄漏条目无后续清理点。
  - `src/transaction/group.rs:185-222`：`commit_member` 顺序为 `append_and_wait_checked(CommitTxn)` → `commit_mark_versions`（读 `tx_versions` 写 `commit_tx_id`）→ `commit_by_id` → 注销未决组；`group.rs:313-318` 对 roster 全员（主库 + participants）逐个调用 `commit_member`；因此每笔多文件组提交在每个成员库遗留 `tx_versions` 条目。
- 既有基线/文档/基准证据：
  - `tests/mvcc_tombstone_visibility_test.rs:409-433`：`default_path_uncommitted_insert_visible_baseline` 断言默认扫描看得到其他事务未提交 insert。
  - `tests/tx_statement_test.rs:329-367`：`in_tx_select_after_update_yields_both_versions` 断言 CLI 显式事务 UPDATE 后 SELECT 同时返回 `a` 与 `b`。
  - `tests/serializable_isolation_test.rs:235-253`：`repeatable_read_keeps_latest_commit_visibility` 断言 RR 跨语句看到新提交（5）；`:717-752`：`repeatable_read_never_reports_serialization_failure` 断言 RR 丢失更新两笔都成功提交、终值 2。
  - `tests/single_writer_guard_test.rs:62-128`：`concurrent_begin_write_observation` 中 tx2 在 tx1 提交后写成功并读回 20；`:155-194`：`second_write_tx_times_out_to_database_locked` 预算 0 下 tx2 超时 DatabaseLocked，tx1 提交后 tx2 原事务重试成功累计 30；`:196-255`：`second_write_tx_queues_until_first_commits`（20 轮）tx2 排队至 tx1 提交后写成功、终值 30；`:412-438`：`rollback_releases_write_gate_for_next_writer`；`:349-409` 组提交/组回滚释放参与库闸门。
  - `README.md:326,373,439`、`README.zh-CN.md:326,373,439`：默认 RR 特性行/打开入口/Serializable 限制段；`benches/concurrent_bench.rs:50,94,147`：`bench_concurrent_write`/`bench_concurrent_mixed`/`bench_concurrent_conflict`（当前基准未区分默认 RR 独占串行与过期写冲突率）。
- 已确认约束：`Database` 克隆共享同一 `Arc` 状态（write_gate、transaction_manager、buffer_pool）；ATTACH 附加库为独立 `Database` 实例（独立闸门/管理器/id 空间）；M13 禁止跨 await 持 `std::sync::Mutex`；机器内存约 7.6 GiB，不得并行启动多个 cargo 构建/测试批次；规划阶段不重跑既有 MS68 已交付验证结论，新增验证由 Act 执行。

**Implementation Guidance**

1. 任务顺序 T1 → T2 → T3：T1 建立快照映射/穿线与可见性解析；T2 在同一 DML 行解析点接入过期写检测、40001 毒化与闸门释放顺序；T3 独立修 `commit_by_id` 账目清理。
2. `Database::statement_snapshot` 的 RR 分支：`Some(tx_id)` 返回 `transaction_manager.tx_snapshot(tx_id)`；`None` 返回 `Some(self.statement_view(None).await)`。RC 与 Serializable 分支不改。DML 执行器收到的 `Option<Snapshot>` 以 `None` 作为既有直接构造/单测兼容路径，以 `Some` 启用快照解析。
3. 快照行解析放在执行器共享辅助面（可落在 `src/executor/insert.rs` 或等价共享位置），统一供 Update/Delete/Upsert 的 key/scan_all/search_all 候选与写前读值使用；不要复制多套行可见性判定。Insert 的重复键/FK 约束检查维持最新已提交状态，不移入快照过滤。
4. `DataScanExecutor::superseder_suppresses` 仅修改 `Some(snapshot)` 分支：非墓碑已提交新版本按 `s.is_visible(create, commit)` 压制，未提交新版本仅 `s.is_visible_self(create, None)` 压制；墓碑自身删除压制，其他按 `s.is_visible(create, Some(commit_tx_id))`（等价删除者已提交于快照之前）压制；`create_tx_id == 0` 中止版本永不压制；`None` 旧分支保持不变。
5. 过期写检测仅在解析出“已有快照可见旧版本 + 较新非可见版本由其他事务提交/删除”时触发；触发时先 `poison(tx_id)` 再返回 `StorageError::SerializationFailure`，pipeline 现有错误映射给 SQLSTATE 40001。RR 不调用 `first_write_permitted`；Serializable 的全局校验保持原样且仍只对 Serializable 生效。
6. 毒化检查点：在 `execute_stage_in_tx_routed_gated` 的首行与 `open_rows` 的 `tx_id` 检查处，将条件从仅 Serializable 扩为 RR 与 Serializable；`commit_dispatch` 的毒化回滚分支同样扩为 RR 与 Serializable。`ROLLBACK` 保持成功并清理毒化。
7. 闸门交接：将提交/中止后的释放统一移到终态可见性完成之后（含错误返回路径），`commit_dispatch` 单文件、`commit_with_participants` 组路径、`rollback`（参与者与主库中止后）、`abort_member`、`reclaim_implicit_tx`；锁序保持 `write_gate → session_gate`，指针/幂等/release 不取锁语义不变。不要在本 Cycle 改 `AutoCommitWriteGate` 的隔离级别分派（属 T4）。
8. T3：`commit_by_id` 在 registry 写锁释放后清理 `tx_versions`（与 `commit`/`abort_by_id` 同序）；不改变 `NotFound` 错误分支、`write_epoch` 递增规则与 `commit_mark_versions` 顺序；更新其过期 doc 注释。
9. 测试真实入口优先：新用例集中在 `tests/default_isolation_test.rs`（lib API + `SqlOutcome`/`SqlError` 直读，`TransactionSession` 真实调用），CLI 真实入口用 `tests/tx_statement_test.rs`；manager/group 单测各自保留；每个用例独立 `TempDir`，不依赖执行顺序/并行度；测试只断言行为、SQLSTATE、错误前缀、行集与计数，不新增判定层、身份证明机制或专用测试协议。
10. 发现范围外实质缺陷（例如其他写路径遗漏、需要索引多版本或改接口）时停止并按 M20/M23/停止条件回报，不扩范围修补。

**Task Definitions**

### T1: 默认 RepeatableRead 快照接入与读路径可见性

- Requirement/Scenario: R1（S1、S2、S7 读/缺行部分、S17 持久化兼容中的默认读路径）、R2（S3）；design D1；ISS87。
- Depends on: None
- Targets: `src/database.rs::statement_snapshot`；`src/executor/data_scan.rs::DataScanExecutor::superseder_suppresses` 与 `DataScanExecutor::next` 快照可见性分支；`src/executor/update.rs`、`src/executor/delete.rs`、`src/executor/upsert.rs` 的候选行解析与读值路径（含 key/search_all/scan_all 与 `read_visible_row_values` 消费点）；`src/executor/insert.rs` 共享行解析辅助（如在此加入）与 `read_visible_row_values` 保持约束检查最新态；`src/pipeline.rs::create_executor_from_plan` 的 DML 构造臂（`Insert/Upsert/Update/Delete`）与 `execute_stage_routed_gated` DML 臂、`execute_stage_in_tx_routed_gated` 通用臂的快照取得/穿线；`src/pipeline.rs::participant_scan_snapshot` 消费点。
- Current behavior:
  - 默认 RR 的 `statement_snapshot` 对显式事务与 auto-commit 均返回 `None`；显式事务第二次 SELECT 看到语句之间提交的新值；auto-commit SELECT 看得到其他事务未提交的 insert；`DataScanExecutor` 在快照缺失下跳过可见性判断或在快照路径下不压制自身未提交新版本（同事务 UPDATE 后同时返回新旧两版），墓碑分支对 begin 之后开始的删除者误压制旧版本；DML 执行器不接收快照，整表/单行 UPDATE、DELETE 与 UPSERT 读当前最新槽，整表形态枚举当前索引条目（begin 后新插入行会被一并处理）。
  - 锁定旧行为的测试当前失败断言：`mvcc_tombstone_visibility_test.rs:409-433`、`tx_statement_test.rs:329-367`、`serializable_isolation_test.rs:235-253`。
- Required behavior:
  - `statement_snapshot` 在 `RepeatableRead` 下：`Some(tx_id)` 返回该事务的 begin 快照（`TxRegistry` 中已登记的 `SerialContext.snapshot`）；`None` 返回 `Snapshot::statement_view(current_tx_id, 0, active)`。RC 保持语句视图（`reader_tx_id` 自身身份）；Serializable 保持显式 begin 快照 / auto-commit 语句视图；`None` 快照直构执行器路径保留原有语义。
  - `DataScanExecutor` 在快照存在时：同事务未提交新版本压制旧版本（同事务 UPDATE 后只产出自身新版本）；其他事务已提交且对快照可见的新版本压制旧版本；其他事务未提交/快照不可见的新版本不压制旧版本（读到快照旧值）；中止版本（create=0）永不压制；墓碑仅删除者自身或删除者提交于快照之前时压制旧版本，begin 之后开始/仍活跃的删除者不压制旧版本；快照中不可见的槽与墓碑槽不产出；读己之写可见。
  - DML 写前读路径（Update/Delete/Upsert）在收到快照时按版本链解析快照可见版本：自身未提交写可见；其他事务未提交/begin 之后提交版本不可见；中止版本跳过；墓碑按上述删除可见性语义视为行已删/仍可见。候选行在快照中无可见版本时视为不存在：按主键 UPDATE 返回既有 `Key not found`，按主键 DELETE 影响 0 行，整表 UPDATE/DELETE 跳过该行；整表形态不处理 begin 之后插入的行；自身写范围内的行按自身新值继续。
  - Insert 的重复键/FK 约束检查保持对当前索引/最新已提交状态判定，错误文案与 SQLSTATE 不变。
  - pipeline 快照穿线：auto-commit DML 臂在 `target_db` 的隐式事务 `begin` 之后以该库 `statement_snapshot(Some(tx_id))` 传给 `create_executor_from_plan`；in-tx 通用臂按有效事务所属库（主库或参与库 `attached_participant_tx`）取 `statement_snapshot(Some(effective_tx_id))` 并传入；Scan/DataScan/IndexScan/IndexScanAll/IndexRangeScan 沿用既有穿线，`participant_scan_snapshot` 随 RR 返回参与库 begin 快照；查询/游标/CTAS/ANALYZE/`read_rows` 的现有 `statement_snapshot` 调用点自动获得新映射。
  - 默认库的并发 auto-commit 读不读未提交写；已提交于语句开始前的行对后续语句可见。
- Preserve: `Snapshot` 可见性公式 `is_visible`/`is_visible_self`/`contains_active_tx` 不改；RC 语句视图与 Serializable 显式/auto-commit 分流逐项保持；DDL 立即语义；索引/WAL/页/VersionHeader 格式；`UpdateExecutor`/`DeleteExecutor`/`UpsertExecutor`/`InsertExecutor` 无快照（`None`）构造的既有直调用行为；普通约束错误面；读语句不取写闸门；跨文件快照一致性沿用 MS20 边界。
- Forbidden: 不实现过期写冲突检测或毒化（T2 范围）；不改 `AutoCommitWriteGate` 分派/写闸门语义；不引入索引条目多版本化、删除行墓碑索引保留或改键旧条目重建；不改页/WAL/恢复格式；不改 Insert 约束检查为快照过滤；不改 `statement_snapshot` 签名或新增语句级隔离级别入口；不以测试专用协议/判定层替代真实入口断言。
- Test:
  - 新增 `tests/default_isolation_test.rs`：`default_tx_reads_begin_snapshot_across_commits`、`default_tx_reads_own_writes_only_after_update`、`default_tx_point_lookup_and_scan_agree_on_snapshot`、`default_tx_update_skips_rows_inserted_after_begin`、`default_auto_commit_query_excludes_uncommitted_writes`、`default_auto_commit_query_sees_committed_rows`。
  - 改写既有基线：`tests/mvcc_tombstone_visibility_test.rs::default_path_uncommitted_insert_visible_baseline` → `default_path_uncommitted_insert_is_invisible`（断言默认扫描为空）；`tests/tx_statement_test.rs::in_tx_select_after_update_yields_both_versions` → `in_tx_select_after_update_yields_new_version_only`（断言只返回 `b`）；`tests/serializable_isolation_test.rs::repeatable_read_keeps_latest_commit_visibility` → `repeatable_read_keeps_begin_snapshot`（断言交错提交后第二次读仍为 0）。同步更新这些测试与文件头/段注释中的旧语义描述。
  - RED 命令与预期：`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test default_isolation_test -- --test-threads=1` 应因断言失败（第二次读得到 5 而非 0；同事务 UPDATE 后读到 a/b 两行；快照外新行被整表更新；auto-commit 读到未提交 insert 等）而红；`cargo test --test mvcc_tombstone_visibility_test -- --test-threads=1`、`cargo test --test tx_statement_test -- --test-threads=1`、`cargo test --test serializable_isolation_test -- --test-threads=1` 各因改写后的基线断言而红。
  - GREEN 命令与通过条件：同一组命令（每目标独立调用、`--test-threads=1`）全部 0 failed。
  - 失败含义：RR 快照映射未接入、DataScan 压制/墓碑语义错误、DML 读路径仍读最新槽或过早筛掉快照外行、pipeline 穿线遗漏（含参与库），或破坏 RC/Serializable 既有分流。
- Additional verification: 无额外人工项。

### T2: 过期快照写冲突 40001/毒化与写闸门可见性交接

- Requirement/Scenario: R3（S4、S5、S6、S7 边界、S8、S15）、R4（S12）；design D2、D3；兼容 R7 中既有 Serializable/RC 与错误面保持部分。
- Depends on: T1
- Targets: `src/executor/update.rs`、`src/executor/delete.rs`、`src/executor/upsert.rs` 的快照行解析过期判断与 `TransactionManager::poison` 调用；`src/executor/insert.rs` 共享解析辅助（如持有冲突判定）; `src/pipeline.rs::execute_stage_in_tx_routed_gated`（毒化检查扩至 RR、Serializable 全局校验保留）、`open_rows` 毒化检查、`storage_error_sqlstate` 沿用 40001 映射；`src/database.rs::commit_dispatch`（RR 毒化提交回滚、终结释放时序）、`commit_with_participants`、`rollback`、`reclaim_implicit_tx`、`acquire_write_gate`/`release_tx_write_guards_for`/`release_group_write_gates`; `src/transaction/group.rs::abort_member` 释放时序；`src/transaction/manager.rs` 既有 poison 清理检查（不新增清理缺口）。
- Current behavior:
  - RR 显式事务在 `statement_snapshot` 修复后仍无过期写判定：begin 之后其他事务提交修改同一行时，后写者按快照旧值或当前最新槽写入并提交（`tests/serializable_isolation_test.rs:717-752` 当前断言两笔都成功提交、终值 2）；没有 `40001` 毒化流程（毒化检查与 `commit_dispatch` 毒化分支只对 Serializable 生效）。
  - RR/RC 显式事务写闸门在 `commit_dispatch`/`rollback`/`abort_member`/`reclaim_implicit_tx` 中于提交标记或中止清理之前释放；等待写者可在另一事务版本尚未标记 committed/尚未清理时进入。
  - `tests/single_writer_guard_test.rs:62-128,155-194,196-255` 按旧 RR 语义期望排队/超时后 tx2 写成功。
- Required behavior:
  - 过期写判定（D2）：在 DML 写路径按快照解析候选行时，若从当前索引 rid 沿版本链发现较新版本（含墓碑删除）由其他事务创建且对快照不可见，同时存在快照可见的旧版本，则判定基于过期快照写已提交变化：`poison(tx_id)` 并返回 `StorageError::SerializationFailure`（pipeline 映射为 SQLSTATE `40001`、文案前缀 `serialization failure: `）；语句零提交效果，先前同语句/事务已产生的未提交版本随毒化事务终结整笔回滚，不对外可见。中止版本（create=0）跳过；无快照可见版本的候选行按 T1 视为不存在（不触发 40001）；普通约束失败（Duplicate key/CHECK/NOT NULL/类型门等）保持既有错误文案与 SQLSTATE，不毒化。互不相交行的写（含两事务各读对方行后写自己行的写偏斜形态）可提交，不因其他行提交而 40001。
  - 毒化合同：RR 与 Serializable 在 in-tx 执行叶首行、`open_rows` 打开游标入口、`commit_dispatch` 入口均检查 `is_poisoned`；毒化事务后续 SELECT/DML 与游标打开返回 `serialization_poisoned_error`（SQLSTATE `40001`）；`COMMIT` 执行既有 `rollback` 清理主库与参与参与者并返回 `StorageError::SerializationFailure`（`sqlstate() == Some("40001")`）；`ROLLBACK` 成功并清理毒化/账面；`TransactionSession` 的 commit 透传 40001（`session_storage_error`），CLI 事务语句路径保持既有透传；调用方回滚后新事务整笔重试得到串行等价结果，先提交者效果保留。
  - 闸门可见性交接（D3）：单文件提交在 `transaction_manager.commit` 返回（成功完成版本标记/活跃集移除/epoch 更新；失败返回亦释放 guard）后释放 guard，再执行 `maybe_auto_checkpoint`；组提交成功在 `wait_group_members_resolved` 收敛后释放 roster 全员（与既有 Serializable 顺序同型并覆盖所有隔离级别），组提交失败在 abort roster 后释放；`rollback` 在 participants 与主库 abort 清理完成后释放主库与参与者 guard（含错误路径不遗留 guard）；`abort_member`/`reclaim_implicit_tx` 在 abort 尝试后释放。等待者在获得独占闸门后能看到已提交版本或已中止清理状态，不再观察到另一事务提交前/中止前的半状态；RR 等待后写同一已修改行得到 40001 并可回滚重试，写不同行/未改动行成功；`DatabaseLocked` 超时文案与 `sqlstate: None` 不变；锁序 `write_gate → session_gate` 保持不变。
  - Serializable 的全局 `first_write_permitted` 判据、写偏斜 40001、跨文件组中止与游标毒化行为保持；RC 不引入 40001 毒化；本 Cycle 不改 `AutoCommitWriteGate` 的共享/独占分派（T4 范围）。
- Preserve: Serializable 保守全局判据与既有错误面；RC 语句视图与无 40001；`DatabaseLocked` 文案/sqlstate/退出码映射；锁序与释放幂等/不取锁语义；`AlreadyCommitted`/`AlreadyAborted`/`NotFound` 触发条件与文案；DDL 立即语义；页/WAL/恢复与版本头格式；事务 id 单调不复用；毒化标志在全部终结路径（commit/commit_by_id/abort_by_id）清理。
- Forbidden: 不用 `write_epoch` 全局判据替代 RR 行级判据（不使 RR 变成 Serializable）；不因任意提交中止互不相交写/写偏斜；不引入行锁/读写集/SSI/谓词集；不在提交时或后台任务才校验冲突；不把普通约束错误转 40001；不在提交/中止可见性完成前释放显式事务写闸门；不改索引/WAL/页格式；不改 `commit_dispatch` 组提交协议与 `DatabaseLocked` 文案。
- Test:
  - 新增 `tests/default_isolation_test.rs`：`default_tx_lost_update_stale_write_aborts_40001`、`default_tx_stale_row_from_auto_commit_returns_40001`、`default_tx_conflicted_poisons_statements_cursor_and_commit`、`default_tx_poisoned_session_commit_reports_40001`、`default_tx_disjoint_writes_both_commit`、`default_tx_update_of_row_inserted_after_begin_is_absent`、`default_queued_write_after_rollback_reads_committed_state`（固定轮次重复）。
  - 改写既有基线：`tests/serializable_isolation_test.rs::repeatable_read_never_reports_serialization_failure` → `repeatable_read_reports_serialization_failure_for_stale_write`（tx2 写 Err `40001`、COMMIT/rollback 语义、tx1 效果保留、回滚后重试终值 3）；`tests/single_writer_guard_test.rs::concurrent_begin_write_observation`、`second_write_tx_times_out_to_database_locked`、`second_write_tx_queues_until_first_commits` 改为在保留闸门排队/超时证明的同时断言过期写 `40001`/毒化/回滚及新事务重试串行等价（`queue_round` 保留 20 轮固定重复）。同步更新注释中的旧语义。
  - RED 命令与预期：`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test default_isolation_test -- --test-threads=1` 应因过期写返回 `Ok`/无 `40001`、毒化后 SELECT/游标/COMMIT 未拒绝、session commit 无 40001 等失败；`cargo test --test serializable_isolation_test -- --test-threads=1`、`cargo test --test single_writer_guard_test -- --test-threads=1` 因改写后的 RR 契约断言失败。
  - GREEN 命令与通过条件：`default_isolation_test`、`serializable_isolation_test`、`single_writer_guard_test` 各自独立调用、`--test-threads=1` 全部 0 failed。
  - 失败含义：过期行判据未触发/误触发、毒化检查未覆盖 RR 或提交未回滚、闸门释放顺序错误导致等待者读半状态或卡死、Serializable/RC/DatabaseLocked 既有面回归。
- Additional verification: 无额外人工项（受影响回归目标见 Verification）。

### T3: 组提交成员 `commit_by_id` 账目清理

- Requirement/Scenario: R6（S13）；design D5；ISS86。
- Depends on: None
- Targets: `src/transaction/manager.rs::commit_by_id`（及所在测试模块）；`tests/group_tx_session_test.rs` 多文件组提交集成用例（调用点 `src/transaction/group.rs::commit_member` 仅核对不改时序）。
- Current behavior:
  - `commit_by_id`（`src/transaction/manager.rs:399-414`）移除活跃集、按 `tx_has_versions` 递增 `write_epoch`、清理 `contexts`/`poisoned`，但不移除 `tx_versions` 条目；`commit`/`abort_by_id` 清理。`commit_member`（`group.rs:185-222`）在主库与全部参与者上经 `commit_by_id` 终结，每笔成功组提交在每个成员库残留该事务 `tx_versions` 条目；事务 id 单调不复用，无后续清理。
- Required behavior:
  - `commit_by_id` 在成功移除活跃集、清理 `contexts`/`poisoned` 并释放 `registry` 写锁之后，清理 `tx_versions` 中该 `tx_id` 条目（与 `commit`/`abort_by_id` 同顺序规则）；`tx_id` 不在活跃集时仍返回既有 `TransactionError::NotFound` 且不改动 `tx_versions`。既有 `write_epoch` 递增规则（仅 `tx_has_versions` 为真时 +1）与 `transaction_manager.get_tx_versions`/`tx_versions()` 读数一致。
  - 多文件组提交（主库 + 至少一个参与库，显式事务写入并 `commit`）返回并收敛后，两库 `active_transactions()` 与 `tx_versions()` 均为空；连续两轮组提交后仍为空（无增长）；版本 committed 标记、WAL 记录（GroupPrepare/GroupDecision/CommitTxn）与重开可见性不变。
  - 更新 `commit_by_id` 过期 doc 注释（不再仅为测试错误用例）。
- Preserve: `commit`/`abort_by_id` 清理；`commit_mark_versions` 在 `commit_by_id` 之前的组提交顺序；`write_epoch` 递增规则；`TransactionError::NotFound`/`AlreadyCommitted`/`AlreadyAborted` 错误面；`tx_version_tables` 在事务活跃期的回滚读面；WAL/组提交协议与恢复结论；`tx_versions` 纯内存语义。
- Forbidden: 不在 `commit_mark_versions` 之前清除条目；不改组提交两阶段协议/WAL 记录/恢复；不改变 `commit_by_id` 错误条件/文案；不引入跨模块清理或全局扫描兜底；不修改无关 manager 方法。
- Test:
  - 新增 manager 单测（`src/transaction/manager.rs` `#[cfg(test)]`）`commit_by_id_clears_tx_versions`：begin → `record_version` → `commit_by_id` → 断言 `active_transactions`/`tx_versions()`/`get_tx_versions(tx_id)` 为空且 `tx_snapshot(tx_id)` 为 `None`；另断言不存在 id 的 `commit_by_id` 仍返回 `Err`。
  - 新增 `tests/group_tx_session_test.rs::group_commit_cleans_member_tx_versions`：主库 + 附加库显式事务各写一行并组提交，等待成员退出活跃集后断言两库 `active_transactions()` 与 `tx_versions()` 为空；重复一轮仍为空；重开两库行可见/数据一致。
  - RED 命令与预期：`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --lib -- --test-threads=1` 因 `commit_by_id_clears_tx_versions` 断言 `tx_versions` 非空失败；`cargo test --test group_tx_session_test -- --test-threads=1` 因新集成用例成员账目非空失败。
  - GREEN 命令与通过条件：同一两条命令（`--test-threads=1`）全部 0 failed。
  - 失败含义：账目未清理、清理早于 `commit_mark_versions`、错误分支被改动或组提交恢复/可见性回归。
- Additional verification: 无额外人工项。

**Invariants**

- 默认行为变化仅限本 Cycle T1–T3 合同：默认 RR 显式事务读 begin 快照、过期写 40001/毒化、同事务单版本、写闸门终态交接与组账目清理；ReadCommitted 语句视图与 Serializable 保守全局判据/毒化/跨文件组中止保持；T4 的 auto-commit 独占闸门属下一 Iteration，本 Cycle 不改 `AutoCommitWriteGate` 分派。
- `Snapshot` 可见性公式、页/文件/VersionHeader/WAL 记录与恢复分类不改；事务 id 单调不复用；`active_transactions`/`tx_versions` 仍是权威可观察状态；`write_epoch` 仅版本化提交成功移出活跃集时递增。
- 锁序全局唯一 `write_gate → session_gate`；不持 `std::sync::Mutex` 跨 `.await`（M13）；写闸门 guard 只在终态可见性完成后释放且所有路径（含错误）都释放，无残闸；释放幂等且不取锁。
- `AlreadyCommitted`/`AlreadyAborted`/`NotFound` 触发条件与文案不变；`DatabaseLocked` 文案与 `sqlstate: None` 不变；40001 只由 Serializable 全局冲突与 RR 过期快照写/毒化产生，普通约束失败不产生 40001；`TransactionSession`/CLI 仅透传既有 SQLSTATE 语义。
- 不引入身份/运行归属机制、判定层、专用校验脚本或测试绕过入口；所有测试 `--test-threads=1`、独立 `TempDir`、不依赖批次/执行顺序；不修改里程碑/全局 tasks/SNAPSHOT/模块条目/M/I/R/Issue/README（README 属 T6）。
- DDL 立即语义、跨文件快照一致性 MS20 边界、组提交 5 秒收敛等待既有语义、索引条目当前映射（删除/改键旧快照行索引点查不可达）在本 Cycle 不变。

**Acceptance**

- A1（R1，S1、S2、S17）：默认 RR 显式事务 begin 快照跨提交稳定；未提交写不可见；读己之写；同事务 UPDATE 后仅返回新值；CLI 真实入口同断言；回滚/重开数据一致。
- A2（R2，S3）：默认 auto-commit 查询排除未提交 insert，提交后可见；RC/Serializable 快照分流不被改变。
- A3（R1，S7 读/缺行）：DML 读路径使用快照：整表 UPDATE/DELETE 跳过 begin 后插入的行；按主键 UPDATE 快照外行返回既有 `Key not found`、DELETE 影响 0 行且无 40001；Insert 约束错误面不变。
- A4（R3，S4、S6、S15）：过期快照写（显式事务提交或 auto-commit 提交造成）返回 SQLSTATE 40001 并毒化；先提交者效果保留；回滚后重试得到串行等价终值；普通约束错误不转 40001 且事务保持可用。
- A5（R3，S5）：互不相交写/写偏斜形态不因其他提交被全局中止，两笔都提交且效果保留。
- A6（R3，S8）：毒化 RR 事务的后续语句与游标打开返回 40001；`COMMIT` 回滚整笔并返回 40001 分类；`ROLLBACK` 成功；`TransactionSession` commit 透传 40001。
- A7（R4，S12）：显式事务写闸门在提交/中止可见性更新后交接；预算耗尽仍为 `DatabaseLocked`（无 SQLSTATE）；排队/回滚后等待写者读到最终提交或回滚状态，不出现半提交/未清理版本误读、卡死或残闸。
- A8（R6，S13）：`commit_by_id` 清理 `tx_versions`；多文件组提交后两库活跃集与 `tx_versions` 为空、重复提交无增长、WAL/重开可见性不变。
- A9（R7，S14、S15、S16 基线部分）：受影响的旧语义测试已按新合同改写；Serializable/RC/错误面基线目标在本 Cycle 受影响回归集中通过；README/基准/M19 全量收尾由 Iteration 001 T5–T6 覆盖。

**Verification**

- 任务内判定：按 Task Definition 的 Test 命令执行，每目标独立 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test <target> -- --test-threads=1`；`--lib`/`--bins` 单独调用 `--test-threads=1`；所有断言只看真实入口返回的 `SqlOutcome`/`SqlError.sqlstate`/错误前缀、行集、affected count、`DatabaseLocked` 文案或事务状态访问器的目标事实，不新增判定层。
- 跨任务/端到端：`tests/default_isolation_test.rs` 覆盖 S1–S8 的 lib 入口与 session 面；`tests/tx_statement_test.rs` 用真实 CLI 子进程覆盖 S2/S3；`tests/single_writer_guard_test.rs` 覆盖 S12 排队/超时/回滚交接；`tests/serializable_isolation_test.rs` 覆盖 Serializable 兼容（S14）；`tests/group_tx_session_test.rs` 覆盖 S13 组账目。时序敏感用例固定轮次（`queue_round` 20 轮、新增队列/回滚固定重复）逐轮断言，不依赖墙钟阈值判定。
- 受影响回归集（本 Iteration 收尾，默认档，不取仓库级全量锁）：`--lib`、`--bins`、`default_isolation_test`、`mvcc_tombstone_visibility_test`、`tx_statement_test`、`serializable_isolation_test`、`single_writer_guard_test`、`isolation_level_test`、`explicit_tx_test`、`concurrent_test`、`statement_cancellation_test`、`group_tx_session_test`、`group_commit_protocol_test`、`cross_db_dml_test`、`full_table_dml_test`、`upsert_test`。按 M19 分批（每批 8–12 目标、一次独立调用、`--test-threads=1`、批间严格串行）；批结果为 0 failed 才通过。
- 本 Cycle 规划阶段只做静态源码/文档核对，未运行测试或基准；Act 执行上述 RED→GREEN 与受影响回归，并在 Act Response 记录命令、各批 passed/failed/ignored 计数与失败复核（如有）。Persisted Evidence 默认省略（none），不创建 Evidence 目录；全量 M19 与 README 核对在 Iteration 001 T6 执行。

**Gate 2 Readiness**

PASS（无 BLOCKED，无 SKIPPED）。审批来源：派发 goal 注入第 1 条（用户批准检查点）覆盖计划审批；范围与 MS69 条目 Scope/Exit criteria 及用户 2026-12-18 方案 C 裁定一致，无扩大 goal 范围；用户显式批准不降低 Gate 检查标准。RTM 如下（无 Missing；R5 与 R7 中基准/README/全量 Test 列指向 Iteration 001 的 T4–T6，已在该 Iteration Plan 与 design 定义）：

| Requirement | Task | Test |
|---|---|---|
| R1 | T1 | `default_tx_reads_begin_snapshot_across_commits`、`default_tx_reads_own_writes_only_after_update`、`default_tx_point_lookup_and_scan_agree_on_snapshot`、`default_tx_update_skips_rows_inserted_after_begin`、`default_path_uncommitted_insert_is_invisible`、`in_tx_select_after_update_yields_new_version_only`、`repeatable_read_keeps_begin_snapshot` |
| R2 | T1 | `default_auto_commit_query_excludes_uncommitted_writes`、`default_auto_commit_query_sees_committed_rows` |
| R3 | T2 | `default_tx_lost_update_stale_write_aborts_40001`、`default_tx_stale_row_from_auto_commit_returns_40001`、`default_tx_conflicted_poisons_statements_cursor_and_commit`、`default_tx_poisoned_session_commit_reports_40001`、`default_tx_disjoint_writes_both_commit`、`default_tx_update_of_row_inserted_after_begin_is_absent`、`repeatable_read_reports_serialization_failure_for_stale_write` |
| R4 | T2（auto-commit 等待面 T4/Iteration 001） | `default_queued_write_after_rollback_reads_committed_state`、`second_write_tx_times_out_to_database_locked`、`second_write_tx_queues_until_first_commits`；`default_auto_commit_write_times_out_behind_explicit_tx`（下一 Iteration） |
| R5 | T4（Iteration 001） | `default_auto_commit_increments_are_serial`、`default_auto_commit_duplicate_insert_keeps_one_row`、`read_committed_auto_commit_writes_are_serial`、`routed_auto_commit_writes_are_serial`（下一 Iteration） |
| R6 | T3 | `commit_by_id_clears_tx_versions`（lib 单测）、`group_commit_cleans_member_tx_versions` |
| R7 | T1, T2, T3, T5（Iteration 001）, T6（Iteration 001） | 基线改写用例与 `isolation_level_test`/`explicit_tx_test`/`group_*` 回归；`cargo bench --bench concurrent_bench -- --test`（下一 Iteration）；README 两版人工核对 + M19 分批全量（下一 Iteration） |

**Risks and Notes**

- 风险 1（行级判据与索引映射边界）：索引条目指向当前最新 rid，删除或改键后旧索引条目已移除，快照点查可能不可达 begin 时的旧行（整表数据页扫描按版本链可保留旧行）；这是既有索引映射边界，本 Cycle 不扩为索引多版本化/墓碑索引保留。若测试/验收要求索引点查还原已删/改键旧行，停止并回报 replan，不隐藏兜底。
- 风险 2（DML 穿线遗漏）：`Update/Delete/Upsert` 的 key、probe、整表 `scan_all`、`read_visible_row_values` 候选核验以及主库/参与库两条路径都需消费快照；FK 级联子操作与 `CALL write_row`（仅 Insert，约束检查最新态）需核对不误用旧语义。执行中发现需改变接口/行为边界时停止回报，不临时加分支糊住。
- 风险 3（闸门交接回归）：释放顺序改动涉及单文件、组提交、组回滚、毒化提交、回收五类路径；漏释放会让零预算写立刻 `DatabaseLocked` 或等待者永不唤醒，释放过早让等待者读半状态并误报 40001。以 `single_writer_guard_test`、`statement_cancellation_test`、`group_*` 与新增回滚交接用例约束；发现残留 guard 或死锁按停止条件回报。
- 风险 4（毒化/错误面扩散）：把 Serializable 毒化检查扩展到 RR 时不得改变 RC/Serializable 既有错误文案、`DatabaseLocked` 无 SQLSTATE、普通约束错误不毒化；`TransactionSession`/CLI 仅透传 `StorageError::sqlstate()`，不新造错误分类。
- 风险 5（基线残留）：旧默认 RR 断言可能散布于未列出的测试文件；本 Cycle 受影响回归集若命中旧语义断言，按 T1/T2 的基线改写原则更新并在 Act Response 记录；若暴露非预期产品行为/缺陷，按 M20/M23 与停止条件回报，不扩范围静默修补。
- 非实质未知项：共享行解析辅助的放置/命名、错误文案细节（测试只锁 `serialization failure: ` 前缀与 SQLSTATE `40001`）、具体测试文件内辅助函数名；T4 再决定移除 `acquire_write_gate_shared`/`AutoCommitWriteGate::Shared` 的清理面。
- 已知边界（不在本 Cycle）：auto-commit 写独占串行（ISS85 数据损坏修复）与并发测试留 Iteration 001 T4；README/基准/全量收尾留 T5–T6；DDL 不参与冲突判据；跨文件快照一致性沿用 MS20；组提交 5 秒收敛超时既有语义不改（MS70）；进程内并行多写者/跨进程多写者与 Lean 路线不在本 change。

## Act Response

- Status: reported

### 实际改动

完成 T1、T2、T3（Iteration 000 / Cycle 000 全部任务），代码与测试改动如下：

- `src/database.rs`：`statement_snapshot` 在 `RepeatableRead` 下显式事务返回 begin 快照（`tx_snapshot`）、auto-commit 返回语句视图；`commit_dispatch` 毒化回滚分支扩至 RR 与 Serializable，单文件提交在 `transaction_manager.commit` 返回后释放主库写闸门；`commit_with_participants` 所有隔离级别均在收敛/中止后释放 roster 全员写闸门；`rollback` 与 `reclaim_implicit_tx` 在参与者/主库 abort 尝试后释放写闸门（含错误路径，幂等）；`open_with_isolation` 与 `isolation` 文档同步。
- `src/transaction/snapshot.rs`：`Snapshot` 增加私有 `statement_view` 标志与 `is_statement_view()`，区分 RC 语句视图与事务 begin 快照（可见性公式 `is_visible`/`is_visible_self`/`contains_active_tx` 不变）。
- `src/transaction/manager.rs`：`commit_by_id` 在释放 `registry` 写锁后清理 `tx_versions`（与 `commit`/`abort_by_id` 同序；`NotFound` 分支不触碰账目），更新过期 doc 注释；新增单测 `commit_by_id_clears_tx_versions`。
- `src/transaction/group.rs`：`abort_member` 将写闸门释放移到 `abort_by_id` 尝试之后。
- `src/transaction/mod.rs`：`IsolationLevel::RepeatableRead` 文档更新为真实 RR 合同。
- `src/executor/insert.rs`：新增共享快照行解析辅助 `RowLookup`、`lookup_row_for_write`、`resolve_row_lookup`（版本链回溯、中止版本跳过、墓碑删除语义、`Stale` 判定、begin 快照毒化 40001、RC 语句视图回退链头）；`read_visible_row_values` 保持 Insert 约束与 FK 检查的最新已提交态语义。
- `src/executor/update.rs`、`src/executor/delete.rs`、`src/executor/upsert.rs`：新增 `snapshot` 字段与 `.with_snapshot()` 注入点；单行定位/探测核验、整表 `scan_all`、FK 消费者路径与写前读值按快照解析候选行（快照外行按不存在处理；过期写抛 40001/毒化；自身写可见）；Upsert 冲突仲裁保持既有悬空 `SlotNotFound` 条目容忍臂；Insert 执行器不改约束检查。
- `src/executor/data_scan.rs`：`superseder_suppresses` 按 D1 实现快照压制（已提交可见新版本压制；未提交新版本仅自身写压制；中止版本不压制；墓碑仅自身删除或删除者提交于快照前压制）；快照读不再使用页级 `all_visible` 跳过逐行可见性判断。
- `src/storage/buffer_pool.rs`：`find_visible_version` 移除 `all_visible` 快速跳过（该摘要只记录页版本已提交，不携带快照 high_water/活跃集，不能证明另一快照可见）；保留 `all_invisible_for` 快路径与 `set_all_visible` 惰性登记。
- `src/pipeline.rs`：in-tx 叶与 `open_rows` 的毒化检查扩至 RR/Serializable；auto-commit DML 臂与 in-tx 通用臂（含附加参与者）按有效事务所属库取 `statement_snapshot` 并传给 `create_executor_from_plan`；DML 构造臂（Insert/Upsert/Update/Delete）穿线快照；`participant_scan_snapshot` 对路由表统一取目标库自身快照（已登记参与事务取参与 tx 快照；未登记/auto-commit 读取目标库语句视图）；`execute_executor`/`RowCursor::next_batch` 对 `SerializationFailure` 保留 `serialization failure: ` 固定前缀并映射 SQLSTATE 40001；旧 RR `None` 注释同步。
- 测试：新增 `tests/default_isolation_test.rs`（13 个用例：T1 六项读/可见性/整表 DML 跳过、T2 七项过期写/毒化/游标/会话/写偏斜/缺行/回滚后排队）；改写既有基线 `tests/mvcc_tombstone_visibility_test.rs::default_path_uncommitted_insert_is_invisible`、`tests/tx_statement_test.rs::in_tx_select_after_update_yields_new_version_only`、`tests/serializable_isolation_test.rs::repeatable_read_keeps_begin_snapshot` 与 `repeatable_read_reports_serialization_failure_for_stale_write`；改写 `tests/single_writer_guard_test.rs::concurrent_begin_write_observation`、`second_write_tx_times_out_to_database_locked`、`second_write_tx_queues_until_first_commits`（保留排队/超时证明），并同步该文件两处旧默认无快照可见性断言（`attached_read_unaffected_while_participant_gate_held`、`attached_reads_unaffected_while_call_holds_gate`）；新增 `tests/group_tx_session_test.rs::group_commit_cleans_member_tx_versions`；`tests/explicit_tx_test.rs` 仅更新注释中的旧 `snapshot-less` 描述。

未修改 README、模块条目、里程碑、全局 tasks、SNAPSHOT、M/I/R、Issue 与 `.agents/` 下其他文档（按派发边界留给 Iteration 001 T6 / 收尾单元）；未创建 Evidence 目录（Plan 默认 none）。

### 与计划的偏差

- T1/T2 额外修复页级可见性快路径：`DataScanExecutor::next` 对快照读不再采用 `all_visible` 跳过，`BufferPool::find_visible_version` 移除同一跳过路径。原因：`all_visible` 摘要由另一快照扫描时建立，不携带当前快照的 high_water 与活跃集；启用 RR begin 快照后，`default_tx_reads_begin_snapshot_across_commits` 暴露旧快照经该快路径读到提交后新值（实际 5，期望 0）。修复后快照读始终按逐行/版本链可见性判断，`set_all_visible` 惰性登记与 `all_invisible_for` 保留。
- T1/T2 路由表扫描快照扩展：`participant_scan_snapshot` 对未登记参与事务（auto-commit 读或显式事务只读附加表）改为取目标库自身 `statement_snapshot(None)`。原因：各文件事务 id 空间独立，主库 high_water/活跃集会把附加表已提交行误判不可见；`--lib` 中 `cli::session::tests::detach_close_failure_keeps_alias` 首跑失败暴露（附加表 count 为 0 而非 2），修复后通过。跨文件快照一致性仍沿用 MS20 边界。
- T2 RC 区分：`Snapshot` 增加 `statement_view` 标志（`Snapshot::statement_view` 构造置真，`Snapshot::new` 置假）。过期写 `Stale` 解析对 begin 快照执行毒化并返回 `StorageError::SerializationFailure`（40001），对 RC 语句视图保持无 40001 并回退到链头最新版本（保持 RC 既有 DML 最新槽行为与索引/版本链一致；RC 显式事务持独占闸门，正常路径不出现该回退）。所选方案依据任务 T2 Preserve「RC 不引入 40001 毒化」与 D2 行级判据；未改变 Snapshot 可见性公式。
- T2 错误文案前缀：`execute_executor` 与 `RowCursor::next_batch` 对 `StorageError::SerializationFailure` 不套既有 `Execution error: ` 前缀，直接透传 `serialization failure: ...` 与 SQLSTATE 40001，以满足 T2 固定文案前缀合同；其他执行错误保持既有前缀。既有 Serializable 冲突错误仍在执行器前产生，不受影响。
- T1 边界测试补充：`default_tx_reads_begin_snapshot_across_commits` 增加一次新快照 auto-commit 读后再断言旧事务仍读 begin 快照，覆盖上述页级快路径隔离点。
- T2 基线残留改写：除 Task Definition 点名的三个 `single_writer_guard_test` 用例外，同文件 `attached_read_unaffected_while_participant_gate_held` 与 `attached_reads_unaffected_while_call_holds_gate` 原断言「未提交写对并发默认路径读可见」不属于新合同，按 Risk 5 改写为未提交写不可见并保留「读不被写闸门阻塞」的证明。
- T3 附带修正：`UpsertExecutor::match_conflict_candidate` 在快照分支保留悬空索引条目（起点 `SlotNotFound`）的既有冲突容忍语义，避免 REPLACE 悬空条目夹具被快照解析误判为「快照外不存在」而走到 PK 预检 `Duplicate key`（Batch 2 复核暴露）。属快照接入的必要兼容修复，不改变普通行行为。

### 自检

- 闸门顺序：单文件提交、组提交成功/失败、`rollback`、`abort_member`、`reclaim_implicit_tx` 的写闸门释放均在提交/中止可见性清理完成后执行，错误路径不遗留 guard；锁序 `write_gate → session_gate` 未变；无 `std::sync::Mutex` 跨 `.await`（M13）。
- 快照语义：扫描、索引点查与 DML 写前读路径对同一 begin 快照一致；同事务 UPDATE 后仅产出新版本；墓碑删除者 begin 之后提交不压制旧版本；中止版本跳过；DDL 立即语义、页/WAL/VersionHeader 格式、组提交协议与事务 id 单调性未改。
- 错误面：普通约束失败（Duplicate key 等）保持既有文案与无 SQLSTATE、不毒化；`DatabaseLocked` 文案与 `sqlstate: None` 不变；40001 只由 Serializable 全局冲突与 RR 过期快照写/毒化产生；`TransactionSession` 透传既有 SQLSTATE。
- 已修复自检/回归发现：`--lib` 的 `cli::session::tests::detach_close_failure_keeps_alias` 因路由表快照跨 id 空间误判失败（见偏差，已修复）；`upsert_test::replace_dangling_slot_entry_removed_by_hit_key` 因快照仲裁丢失悬空条目容忍失败（见偏差，已修复）；页级 `all_visible` 跨快照泄漏（见偏差，已修复）。
- 无新增编译警告；未引入身份证明机制、判定层、专用校验脚本或测试绕过入口；所有新增用例自带独立 `TempDir`，不依赖执行顺序/并行度。遗留 Minor：无。

### 验证

环境：Linux x86_64 WSL2，Rust 2021 / cargo；所有调用均 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`、`--test-threads=1`，批次间严格串行；本 Cycle 为受影响回归集（默认档），按计划未运行无目标过滤的全量调用，未取仓库级全量锁（全量留 Iteration 001 T6）。RED/GREEN 与回归实际结果：

- T1 RED（先行测试改写完成、实现前）：`cargo test --test default_isolation_test -- --test-threads=1` → 0 passed / 6 failed（跨提交读 5 非 0、同事务产出 `a/b` 两行、点查 100 非 10、整表 UPDATE affected 2 非 1、auto-commit 读未提交与未提交更新等）；`--test mvcc_tombstone_visibility_test` → 10 passed / 1 failed；`--test tx_statement_test` → 20 passed / 1 failed；`--test serializable_isolation_test` → 17 passed / 1 failed。
- T1 GREEN：上述四目标分别 6 / 11 / 21 / 18 passed，0 failed。
- T2 RED（新增 T2 测试与基线改写后、实现前）：`cargo test --test default_isolation_test -- --test-threads=1` → 8 passed / 5 failed（过期写返回 Ok 非 40001、会话/游标/毒化未拒绝、回滚排队任务 `Key not found`）；`--test serializable_isolation_test` → 17 passed / 1 failed；`--test single_writer_guard_test` → 13 passed / 5 failed（3 个改写用例 + 2 个旧可见性断言）。
- T2 GREEN：`default_isolation_test` 13 passed / 0 failed；`serializable_isolation_test` 18 passed / 0 failed；`single_writer_guard_test` 18 passed / 0 failed。
- T3 RED：`cargo test --lib -- --test-threads=1` → 624 passed / 2 failed（`commit_by_id_clears_tx_versions` 断言 `tx_versions` 非空；`cli::session::tests::detach_close_failure_keeps_alias` 暴露路由快照跨 id 空间问题）；`--test group_tx_session_test` → 8 passed / 1 failed（新用例 round 0 主库 `tx_versions` 非空）。
- T3 GREEN：`cargo test --lib -- --test-threads=1` → 626 passed / 0 failed / 1 ignored；`cargo test --test group_tx_session_test -- --test-threads=1` → 9 passed / 0 failed / 0 ignored。

受影响回归集（M19 分批，每批一次独立调用、`--test-threads=1`、批间串行；8 目标/批，共 2 批）：

| 批次 | 目标 | 退出码 | passed | failed | ignored |
|---|---|---|---|---|---|
| B01 | `--lib`、`--bins`、`default_isolation_test`、`isolation_level_test`、`mvcc_tombstone_visibility_test`、`serializable_isolation_test`、`single_writer_guard_test`、`tx_statement_test` | 0 | 626+0+13+9+11+18+18+21 = **716** | **0** | 1（lib 长期 ignored） |
| B02 | `concurrent_test`、`cross_db_dml_test`、`explicit_tx_test`、`full_table_dml_test`、`group_commit_protocol_test`、`group_tx_session_test`、`statement_cancellation_test`、`upsert_test` | 0（复核） | 10+19+21+12+10+9+9+36 = **126** | **0** | 0 |

- B02 首跑（最终代码）在 `explicit_tx_test::rollback_of_update_then_delete_restores_pre_update_version` 失败（20 passed / 1 failed，点查返回两行 `[[1,"a"],[1,"a"]]`），后续目标未执行；该现象与仓库既有 open ISS109（显式事务 UPDATE→DELETE 回滚按 `HashSet` 顺序重复还原索引条目，非本 change 引入）一致。按 M19 不稳定验证规则复核一次整批：8 目标全部通过（上表 B02，退出码 0，126 passed / 0 failed），按复核通过记录首跑失败。
- 开发过程中的中间回归失败记录：B02 首次复核曾在 `upsert_test::replace_dangling_slot_entry_removed_by_hit_key` 失败（35 passed / 1 failed，`Duplicate key`），已按偏差修复该快照仲裁兼容问题，单独复跑 `upsert_test` 36 passed / 0 failed，随后最终 B02 复核全部通过。
- 验证后仅做注释/缩进清理（`src/pipeline.rs` 注释与匹配缩进、`tests/explicit_tx_test.rs` 注释），无行为变化，未重跑已通过覆盖。

结论：受影响回归 2 批共 16 目标 / 842 passed / 0 failed / 1 ignored，支持 A1–A9（A9 的 Iteration 001 基准/README/全量部分按计划未在本 Cycle）；所有旧语义基线改写用例与新增用例通过。

### Experience Candidates

None（本轮无新增候选；验证命中的既有偶发失败对应已登记 open Issue ISS109，非本 change 引入，见未解决问题）。

### 未解决问题

- 既有 open Issue `ISS109-update-delete-rollback-duplicate-index-entries`（显式事务 UPDATE→DELETE 回滚按 `HashSet` 顺序重复还原索引条目，使 `explicit_tx_test::rollback_of_update_then_delete_restores_pre_update_version` 偶发失败）：本 change 范围外、非本 change 引入，本 Cycle 未修复；B02 首跑命中、整批复核通过，已按 ISS109 文档与 M19 不稳定验证规则记录，留给既有承载流程。
- Iteration 001 的 T4（默认/RC auto-commit 独占串行与 ISS85 修复）、T5（基准）、T6（中英文 README、模块同步与 M19 分批全量）按计划未在本 Cycle 实施；README、模块条目、Issue 处置与全局状态同步留给后续单元。

## Plan Review

- Review Result: rework-required

**Findings**

- F1（阻塞，Acceptance Gap A4/A6；偏差原因：Plan 遗漏 + Act 实现缺口）——跨文件路由显式事务的参与库过期写冲突只毒化参与库事务，未毒化逻辑主事务：
  - 静态路径：`src/pipeline.rs:1820` 先经 `open_or_reuse_participant`（`:3155-3166`）在附加库 `begin` 参与事务，`:1827-1832` 才取得参与库独占闸门；并发写者持闸门期间参与事务 begin 快照已固定，闸门释放后的写可命中过期 begin 快照。in-tx 通用臂 `:2003-2028` 以参与 `tx_id`/参与库快照构造 DML 执行器（执行器持有参与库 `TransactionManager`）；`src/executor/insert.rs:232-257` 的 `resolve_row_lookup` 对 `Stale` 调 `tx_manager.poison(tx_id)`，只毒化参与库事务。主库入口检查 `src/pipeline.rs:1765-1771`、`:2519-2527` 与 `src/database.rs:1178-1189` 只查主库 manager/主 tx id；`commit_by_id`/`abort_by_id`（`src/transaction/manager.rs:405-424` 等）清除参与毒化且不检查，组提交不消费该标志。
  - 动态复现（Plan Review 临时集成测试，运行后已删除未提交；主库与附加库均默认 RR：tx2 在附加库持独占闸门写 `u(1,0)→5` 未提交；主库 tx1 发起路由 `UPDATE o.u ...` 在等待参与闸门期间开启参与事务并快照旧值；提交 tx2 释放闸门后路由语句返回 `40001`）：观测到 `participant_poisoned=true main_poisoned=false subsequent_select_ok=true commit_ok=true commit_result=Ok(())`。即语句虽返回 40001，后续主库语句/游标仍可用、`Database::commit` 成功组提交（同一逻辑事务先前写会被提交），R3/A4/A6 的“毒化整笔事务、后续语句/游标/COMMIT 拒绝 40001、COMMIT 回滚整笔”在参与库路由组合路径未成立。
  - 分类依据：父 Task Definition/Test 清单只定义主库毒化检查点与单文件场景，闭合该缺口需要新增参与库毒化→逻辑主事务传播的 Current-State Evidence、repair item T2-R1、跨文件用例与 Gate 2 维度复核；故按 rework-required 建立后继 Cycle。
- F2（声明一致，已核对）——Act 提交 `966a071` 改动面与 Act Response 清单一致：修改 `src/database.rs`、`src/pipeline.rs`、`src/executor/{data_scan,insert,update,delete,upsert}.rs`、`src/storage/buffer_pool.rs`、`src/transaction/{manager,group,mod,snapshot}.rs`；新增 `tests/default_isolation_test.rs`，改写 6 个既有测试文件；未改 README、模块条目、里程碑、全局 tasks、SNAPSHOT、M/I/R、Issue，未创建 Evidence 目录。静态计数与自述一致：新增 13 用例、`--lib` 626、B01 合计 716、B02 合计 126、总计 842 passed / 0 failed / 1 ignored 算术自洽。Plan Review 独立复跑：`default_isolation_test` 13 passed / 0 failed；`group_tx_session_test` 9 passed / 0 failed；`--lib commit_by_id_clears_tx_versions` 1 passed / 0 failed（626 filtered out）。父 Cycle 其余回归沿用 Act Response（覆盖范围未失效）；未运行全量。
- F3（偏差记录，非阻塞）——Act Response「与计划的偏差」6 项均有实际代码/测试证据且技术成立：`all_visible` 跨快照摘要泄漏修复（`data_scan.rs`/`buffer_pool.rs`，A1 必要条件）、`participant_scan_snapshot` 路由表统一目标库自身快照（修复跨 id 空间误判，保留 MS20 只读边界）、`Snapshot::statement_view` 标志（RC 无 40001）、`SerializationFailure` 固定前缀（T2 文案合同）、边界测试补充与既有可见性断言基线改写、Upsert 悬空条目容忍。无未声明修改；未引入身份证明机制、判定层或专用校验脚本；未发现 M13/M22 违反。
- F4（ISS109 判定核对，非阻塞）——B02 首跑失败 `explicit_tx_test::rollback_of_update_then_delete_restores_pre_update_version` 与既有 open ISS109 的 `abort_cleanup_versions` 按 `HashSet` 顺序重复还原索引条目根因一致；`966a071` 未改 `abort_cleanup_versions`/`restore_tombstone_index_entries` 及 `explicit_tx_test` 断言（仅改注释），非本 change 引入的判定成立；无需登记新 Issue。
- F5（非阻塞 Minor，无本轮动作）——`default_queued_write_after_rollback_reads_committed_state` 的 50ms sleep/try_recv 排队证明沿用既有 `single_writer_guard_test::queue_round` 形态（ISS106 既有范围）；`Snapshot::is_statement_view` 为 re-export 类型的公开方法（可收窄为 `pub(crate)`）；`default_tx_lost_update_stale_write_aborts_40001` 约束失败后立即 rollback，未继续同事务语句。均不阻塞 Acceptance。

**Acceptance Gaps**

- A4、A6（R3/S4、S6、S8 的跨文件路由组合路径）：路由参与库过期写冲突的语句返回 `40001`，但逻辑主事务（主库 `transaction_manager.is_poisoned(main_tx_id)`）未毒化，后续主库语句与 `open_rows_in_tx` 仍成功，`Database::commit` 仍成功组提交并可能提交先前语句写；需要整笔毒化、后续语句/游标/提交 40001 拒绝、COMMIT 中止主库与全部参与者并返回 40001 分类。

**Evidence**

- 静态证据：`src/pipeline.rs:1818-1832,2003-2028,3155-3166`；`src/executor/insert.rs:160-257`；`src/pipeline.rs:1765-1771,2519-2527`；`src/database.rs:1173-1189,1442-1476`；`src/transaction/manager.rs:315-322,399-424`。
- 动态复现：临时集成测试（`tests/zz_review_probe_test.rs`，运行后删除、未提交）`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test zz_review_probe_test -- --test-threads=1` 输出 `PROBE: participant_poisoned=true main_poisoned=false subsequent_select_ok=true commit_ok=true commit_result=Ok(())`。
- 定向复跑（Act 提交 `966a071` 工作区干净）：`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test default_isolation_test -- --test-threads=1` → 13 passed / 0 failed；`cargo test --test group_tx_session_test -- --test-threads=1` → 9 passed / 0 failed；`cargo test --lib commit_by_id_clears_tx_versions -- --test-threads=1` → 1 passed / 0 failed（626 filtered out）。编译无新增 Rust 警告（仅有 cargo 配置弃用提示）。
- 沿用：Act Response 的 RED/GREEN 与受影响回归 2 批（B01 716/0/1、B02 126/0/0，总计 842/0/1）及偏差记录（覆盖范围未变化，未重复全量）；Act Response 的 ISS109 记录与既有 Issue 文档一致。

**Follow-up Decision**

判 `rework-required`：既有 Acceptance A4/A6 在跨文件路由组合路径未满足，且补齐缺口需要新的 Current-State Evidence、repair item T2-R1、跨文件用例和 Gate 2 复核，超出“当前 Cycle 有限修复”范围（父 Plan Context/T2 Task Definition 的毒化检查点只覆盖主库 manager 与单文件场景）。Iteration Plan、design、proposal 与 Acceptance 不变；按 rework 协议在同一 Iteration 目录创建 `001-rework.md`，由其自包含地给出参与库毒化传播的修复契约与验证。

**Next Cycle**

`.agents/changes/2026-12-21-ms69-default-isolation-concurrency/iterations/000-default-rr-contract/001-rework.md`

**Next Iteration**

None
