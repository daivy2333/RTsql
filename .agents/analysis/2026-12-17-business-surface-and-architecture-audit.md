# RTsql 业务功能面、代码架构审计与开发阶段分析

> 采集日期: 2026-12-17
> Captured revision: 6b983a2d14e7d4eb1ba0b4d88529d8b8df1fac04
> See also: [开源方向与自研 Server 协议](2026-12-15-product-direction-and-server-protocol.md), [工程方向与用户定义语义](2026-11-29-engineering-directions-and-user-defined-semantics.md)

## 目标与范围

用户先要求对项目业务功能面与代码架构做只读审计；随后三名只读专家（`code-review`、`testing`、`backend`）分别核对审计结论与修复边界、测试复现策略、事务共享合同及后续开发方向。本文合并两次结果，作为该主题的单一分析文档。

核对基线：`master` @ `6b983a2d14e7d4eb1ba0b4d88529d8b8df1fac04`，工作区干净；首次审计捕获于 `852ad92`，两者之间只有文档提交，代码面一致。现状描述以 `.agents/docs/SNAPSHOT.md` 为准。

MS68 活跃 change 位于独立 worktree `/home/daivy/orca/workspaces/RTsql/2026-12-14-ms68-serializable-isolation`（分支 `changes/2026-12-14-ms68-serializable-isolation`，Act 进行中）。本文只把其里程碑与规划文档视为已批准方向，不包含其未提交实现；主工作区在本轮没有活跃 change。

方法为只读静态核对源码、测试与文档；未运行构建、测试、clippy、fuzz 或 benchmark。专家按各自问题独立回答，未投票；临时报告按专家咨询规则不保存。本文不修改需求、不登记 Issue/M/I/R、不改变里程碑与任务状态；处置建议和待裁定项在用户决定后由 `plan` 或 `milestone-planner` 承载。

## 已确认事实、推断与未确认项

**业务功能面与覆盖现状**

| 功能面 | 现状 | 主要缺口或风险 |
|---|---|---|
| SQL 读面（JOIN、聚合、窗口、递归 CTE、子查询、集合、CTE） | 覆盖广，差分、递归、窗口和 E2E 测试较多 | 默认隔离无快照，影响所有读面的一致性 |
| 写面、约束、DDL、索引 | 约束执行、持久化、崩溃恢复测试较强 | 显式事务内 DDL 语义分裂；SQLSTATE 覆盖不全；ISS85 |
| 存储、B-Tree、页、溢出、完整性 | 有界读取与损坏点名的单元测试较多 | BufferPool 取消丢状态；畸形 WAL/KDF/目录资源无界 |
| MVCC、WAL、恢复、组提交 | 崩溃恢复与组协议测试多 | 默认 RR 无快照；WAL 提交失败被吞；提交取消窗口；ISS86；组等待超时 |
| ATTACH、跨库 | 查询、DML、组提交测试存在 | 依赖并发与组提交合同；远程路径边界需在新 server 设计 |
| 备份、加密、dump/restore | backup、加密、旧格式兼容测试较强 | dump 非一致快照且 NaN/Inf 丢失；backup 行数取样未转义；KDF 参数无界 |
| CLI、REPL、生命周期 | 真实子进程 E2E、多输出格式、信号与锁测试 | 计时/固定端口测试；`close` 锁文档不符；M19/README 冲突 |
| 网络（PG/JSON） | PG Simple/Extended 有真实 TCP 测试 | PG 无认证/TLS/会话/取消、帧长无界；已决定退役 |
| 诊断 | 4 个测试文件覆盖门面、等待、指标 | 部分库入口未绑定；task-local 不跨 `spawn_blocking`；直写日志违反 M22 |
| 库 API | 打开家族、事务、参数、游标、预编译、备份、dump/restore 齐全 | 公开面过宽、双错误类型、Transaction 无 RAII、`begin` 恒 Ok、测试钩子公开 |

**隔离与并发**

- `Database::statement_snapshot`（`src/database.rs:1015-1030`）：`RepeatableRead` 返回 `None`，`ReadCommitted` 返回语句视图。`DataScanExecutor`/`ScanExecutor` 无快照时跳过可见性判断或直读当前槽（`src/executor/data_scan.rs:534-554`、`src/executor/scan.rs:110-145`）。`TransactionManager::begin` 构造了快照（`src/transaction/manager.rs:87-103`），但 `execute_in_tx` 只传 `tx.id()`（`src/database.rs:1441-1447`），执行路径未消费该快照。
- 现有基线测试锁定了无快照语义：`tests/mvcc_tombstone_visibility_test.rs:409-433`（未提交 insert 对默认路径扫描可见）、`tests/tx_statement_test.rs:329-367`（同事务 UPDATE 后 SELECT 同时返回旧值 `a` 和新值 `b`）、`:369-389`（显式事务 CREATE TABLE 在 ROLLBACK 后仍存在）、`tests/single_writer_guard_test.rs:82-130,202-255`（先 begin 的 tx2 在 tx1 提交后仍写成功并累计至终值 20/30）。README:326 宣称 “Repeatable Read by default”，与实现矛盾。
- 默认 auto-commit 写语句取共享写闸门（`src/pipeline.rs:645-655`），路由附加目标同样取共享（`:932-939`），共享持有者互不排斥。ISS85 记录规划期实跑结果：并发同行 UPDATE 出现丢失更新、`Key not found`、同一主键两条可见行；同主键并发 INSERT 第二条返回 `Duplicate key` 且无 SQLSTATE。
- 显式事务首写取独占写闸门并登记（`src/pipeline.rs:1710-1744`、`src/database.rs:1930-1940`），但 `commit_dispatch` 在进入任何可失败操作前释放主库与参与库 guard（`src/database.rs:1145-1160`），`rollback` 也在入口释放（`:1395-1408`）；注释明确这是既有设计。真正提交发生在 `TransactionManager::commit`：写 `CommitTxn`、等待持久化、标 committed、移出活跃集、清 `tx_versions`（`src/transaction/manager.rs:110-149`）。
- 多文件组提交经 `GroupCoordinator` 两阶段与成员任务 `commit_member`（`src/transaction/group.rs:185-229`）调用 `commit_by_id`（`src/transaction/manager.rs:297-305`）；`wait_group_members_resolved`（`src/database.rs:522-545`）最多轮询 5 秒并丢弃超时结果，调用点 `:1191-1196` 仍返回 `Ok` 并尝试自动 checkpoint。`commit_by_id` 只移出活跃集、不清 `tx_versions`（ISS86，低严重度内存泄漏）。

**事务生命周期、提交持久化与 DDL**

- `Transaction::new`（`src/transaction/manager.rs:33`）与 `Snapshot::new`（`src/transaction/snapshot.rs:27`）公开；`execute_in_tx`、`commit`、`rollback` 只取 `tx.id()`，不校验事务是否活跃、属于当前库或未被消费。`TransactionManager::begin` 无失败分支，`Database::begin()` 恒 `Ok` 单独不构成缺陷。`commit(tx)`/`rollback(tx)` 按值消费句柄且 `Transaction` 无 `Drop`，失败或取消后句柄丢失、活跃事务与写闸门残留。
- `WALBuffer::append_commit_and_wait`（`src/wal/buffer.rs:149-204`）对普通等待者恒返回 `Ok(())`，`flush_locked` 只向检查等待者回写 `write_batch` 实际结果（`:495-535`）。这是既有承诺：`SNAPSHOT.md:102` 记载，`src/wal/buffer.rs:774-799` 有测试；组提交已使用 `append_and_wait_checked`。单文件提交沿用普通等待，与 `Database::commit` 的持久化承诺不一致。
- 未决组存在时 `checkpoint_under_session_gate` 返回 `Ok(())` 并跳过九步（`src/database.rs:1616-1618`），测试已锁定；`backup_to` 对未决组显式拒绝。门控本身是保护组恢复证据的刻意设计，缺陷是返回结果无法区分“完成 checkpoint”与“跳过”。
- `close()`（`src/database.rs:1528-1534`）只执行 checkpoint 与 WAL shutdown，不显式释放文件锁；`README.md:382` 的 release the file lock 与实现不符，锁随文件句柄引用释放。
- 显式事务内 DDL：`CreateTable`、`DropTable`、`CreateView`、`DropView` 立即执行且不随回滚撤销；`CreateIndex`、`DropIndex`、`AlterTable`、`Truncate`、CTAS 以 `0A000` 拒绝（`src/pipeline.rs:1755-1818`）。`rollback` 只收集仍能 `get_table` 成功的表元数据（`src/database.rs:1414-1427`），`abort_cleanup_versions` 遇缺失表报错（`src/transaction/manager.rs:337-353`）；先写表再 `DROP TABLE` 再 `ROLLBACK` 可让回滚失败、事务留活跃集。
- BufferPool 页写：`claim_dirty_for_write` 先复制页、置 `write_in_flight`、清 `dirty`，再在调用方 `await` 写盘（`src/storage/buffer_pool.rs:51-60`）；`evict_one` 持有 `clock_hand` 写锁跨 `await`（`:169-250`）；`flush_pages`/`flush_claimed` 只在错误返回路径恢复脏位（`:297-375`）；实际写盘经 `spawn_blocking`（`src/storage/file_storage.rs:1191-1254`）。取消 future 时恢复路径不执行、阻塞写不停止，页可停在 clean + in_flight。

**资源、编码与网络**

- WAL 旧格式 `len`、新格式 `len`、密封帧 `body_len` 直接 `vec![0u8; ...]`，未对照文件剩余大小或上限（`src/wal/reader.rs:114-125,145-154,180-190`）。KDF 参数允许 `m_kib` 至 `2^24`（16 GiB）、`t`/`p` 无上界，`derive_key` 使用 `expect`（`src/storage/crypto.rs:36-56`），现有单测还把 `1<<24` 断言为合法（`:186-203`）。目录 `chain_head` 无 visited 环检测，`scan_chain` 遇环 `break` 静默截断（`src/storage/catalog.rs:483-507,1582-1595,1672-1707`）。
- `storage_error_sqlstate` 只映射 `53200`、`23514`、`23503`、`2BP01`（`src/pipeline.rs:2310-2322`）；`DuplicateKey`、`KeyNotFound`、非空、类型门、锁等待、事务、组提交、备份、dump 等错误为 `None`，部分错误文案携带本地路径或页号。`value_to_json`（`src/result.rs:82-106`）把 `NaN`/`Inf` 映射为 JSON `null`，`DECIMAL`/`BLOB`/日期时间为无类型字符串；`Response::QueryResult` 只有 rows、无列类型；`execute_sql` 全量收集行，流式能力在 `RowCursor`。
- `dump_sql` 逐表 `execute_stage` 读取，无一致快照（`src/dump_restore.rs:49-149`）；`restore_sql` 逐条 auto-commit、失败保留已提交前缀（`:519-549`）；`backup_to` 的 `sample_table_rows` 与 CLI 行数取样用未转义双引号包裹表名（`src/database.rs:1760-1781`、`src/cli/lifecycle.rs:546-555`，正确的 `quote_ident` 在 `src/dump_restore.rs:438-440`）。
- 网络入口 `SqlHandler::execute`/`execute_for_pg` 每条请求直接调用 `Database::execute_sql`，无会话事务或用户身份（`src/network/handler.rs:15-57`）。`ATTACH` 在库 planner 被拒绝（`src/parser/planner/mod.rs:560-574`），仅 CLI 会话分派；`dump`/`restore`/`backup` 是库/CLI 生命周期接口，不是 SQL 语句；现有网络 handler 不可经这些入口触达本地文件，路径边界风险只存在于新 server 的设计。旧 PG `serve` 当前仍默认构建且无认证/TLS，按长度直接分配、无界连接队列和负长度转 `usize` 对它是真实可达输入问题；按方向退役，不补 PG 认证/TLS/会话。

**复核后的处置分级与阶段建议（建议性质，待用户裁定）**

| 类别 | 项 |
|---|---|
| 真实正确性/契约缺陷，server 基础前必须处理 | 默认 RR 无快照（脏读、不可重复读、同事务新旧两版）；默认 auto-commit 写只取共享闸门（ISS85）；显式事务写闸门在提交/回滚完成前释放；BufferPool 写盘 future 取消丢 `dirty`/`write_in_flight`；WAL 单文件提交写盘失败仍返回成功；显式事务内 DDL 分裂，DROP TABLE 后回滚可能失败并留活跃事务；`Transaction` 可伪造且丢弃不回收；未决组 checkpoint 与组等待结果不可区分；`close` 与 README 锁描述不一致；SQLSTATE 分类不全且错误携带路径；dump/restore 丢失 NaN/Inf、无一致快照，备份行数取样未转义表名；畸形 WAL/KDF/目录链无界分配、长耗时或静默截断 |
| 真实但严重度较低或非独立缺陷 | ISS86 `commit_by_id` 不清 `tx_versions`（确定性内存泄漏，不影响数据正确性）；`begin()` 恒 `Ok`；`TransactionState::Committed/Aborted` 无赋值点；未决组 checkpoint 的跳过本身是正确安全门控 |
| 既有承诺或被测试锁定的旧行为，改变前需先定合同 | 默认 RR 无快照；WAL 普通等待者恒 `Ok`；显式事务内 CREATE/DROP TABLE/VIEW 立即生效不回滚；未决组时 checkpoint 静默跳过 |
| 退役面，不修 | PG 无认证/TLS、PG 帧长与负长度分配、PG Simple/Extended 行为差异、旧 JSON 协议和旧 PG 专属测试；新 server 不复用；删除前旧 `serve` 不应暴露远程 |
| 可维护性债务，在自然改动点处理 | 巨型文件、planner/storage/transaction/wal 的层间循环、公开测试钩子与死代码；公开 API 门面应在 server 编码前收窄，不单独开纯拆分 change |

阶段顺序建议：

| 阶段 | 内容 | 建议退出条件 |
|---|---|---|
| P0 | 完成并合并 MS68 Serializable，范围不改 | 现有验收通过；默认级别行为未被该 change 改变 |
| P1 | 用户裁定默认隔离语义后，在 MS68 合并后的 master 另立 change 实现默认隔离与 ISS85；ISS86 在 MS68 合并后立即小修或并入同批独立 Iteration | 默认路径无脏读、无不可重复读；并发 auto-commit 同行写不丢更新、不出现同主键两行；旧基线测试与中英文 README 更新；补并发写与冲突率基准 |
| P2a | 引擎事务终止、持久化、取消、生命周期、错误、DDL 与 API 门面收敛 | 提交只在确认 WAL 持久、版本标记与活跃集移除后成功；失败、取消与组超时有明确终局或结果未知；BufferPool 取消不丢脏状态；事务句柄不可伪造且有回收；`close` 释放文件锁；SQLSTATE 覆盖主要类别且客户端消息脱敏；显式事务 DDL 合同单一；server 只依赖窄公开门面 |
| P2b | 存储与文件格式、备份与导出边界；与 P2a 不共享文件时可独立推进 | WAL 帧长、KDF 参数、目录环等畸形输入在有界资源内显式失败，不 panic、不无界分配、不静默截断；dump/restore 对 NaN/±Inf 不静默变 NULL，明确快照与部分成功语义；备份转义修复；文件头 v1/v2 与目录 G1/G2/G3 兼容矩阵、升级前备份校验固化 |
| P3 | 自研 server v1 并退役旧 PG 入口 | HTTPS+JSON/NDJSON、会话/事务句柄与 TTL、取消、提交/回滚幂等、多库注册表、用户/角色/库表列权限、TLS、基本审计、资源上限与背压、管理面停写备份/格式升级都有真实回环入口的合同测试；普通 SQL 会话不接受服务器本地路径；旧 PG `serve` 与旧协议测试退出 |
| P4 | SQL 与引擎功能全量 | 临时表先于触发器；用户自定义语法按真实需求；跨进程多写者与复制/HA 在 server 单进程多用户稳定、备份/恢复/升级合同成立之后 |

默认隔离方案：

- 方案 C（推荐）：实现真实 RR——显式事务在 `begin` 取快照并在全部扫描/索引路径使用，自身写可见；auto-commit 写取独占写闸门；显式事务基于过期快照写已提交变化时以 40001 中止并毒化整笔事务，首提交者胜，整笔重试。复用 MS68 的快照、写者 epoch、毒化与 SQLSTATE 原语，不要把 Serializable 的全局判据直接当 RR 必需语义；RR 不防写偏斜。会改变 `mvcc_tombstone_visibility_test`、`tx_statement_test`、`single_writer_guard_test` 的既有期待，需用户批准行为变更并重写基线。
- 方案 B：默认改为已有语句快照的 `ReadCommitted`，并同步修 ISS85 与文档。立即消除脏读，行为改动小于完整 RR，但放弃“默认 Repeatable Read”承诺，跨语句不可重复读，需同步改写 README 与所有默认 RR 描述。
- 方案 A：只改 README 或把默认级别改名，不修行为。零行为变化，但默认路径仍可脏读、同事务见到两版、并发 auto-commit 写丢更新或产生重复可见行；仅适合用户明确暂缓行为修复时的临时标注。

需要用户或规划裁定的合同事项：

1. 默认隔离语义选择（C 为推荐，B、A 为备选）及实施时机（建议在 MS68 合并后另立 change，不并入 MS68）。
2. 显式事务内 DDL：v1 拒绝全部 DDL（小改动、推荐）还是实现完整可回滚 DDL（独立大设计）。
3. 提交/回滚结果与幂等：三态结果（本地已应用、明确未提交、结果未知）、幂等结果保留期、是否承诺跨重启；区分语句取消/执行超时与事务或会话 TTL 超时。现有引擎合同是显式事务内语句超时不自动回滚、事务保持活跃，方向中的“超时回滚并释放写闸门”应落在 server 事务/会话 TTL 层。
4. JSON v1 类型编码：`NULL` 与 `NaN`/`±Inf`、`DECIMAL` 精度、`BLOB` 字节、`DATE`/`TIMESTAMP`、64 位整数精度、未知表达式列类型。
5. server v1 路径与权限边界：普通 SQL 会话不接受服务器本地路径；`ATTACH` 禁用或仅允许服务端注册别名；`dump`/`restore`/`backup`/`upgrade` 作为受权限保护的管理 API 与路径白名单；数据库加密密钥归服务端配置/密钥管理，与用户登录认证分离。

**推断**

- 显式事务写闸门提前释放、BufferPool 取消丢状态、组提交忽略 5 秒超时、auto-commit 提交取消与恢复结论相反，四项的源码路径确定，但实际运行时故障形态与频率未动态复现。提交取消场景下，`CommitTxn` 已落盘后 `reclaim_implicit_tx` 写 `AbortTxn`，而恢复优先 `committed_tx_ids`，运行期与重开结论可能相反，属源码推断。
- 畸形 WAL、KDF 参数和目录环的实际 OOM、挂起或静默截断表现未验证；资源上限的具体数值未确定。
- 真实 RR 下独占 auto-commit 写与冲突重试对吞吐和重试率的影响未测量；HTTP/JSON 协议开销是否可接受仍是待测假设。
- 是否有外部调用方依赖默认脏读、显式事务内立即 DDL、restore 逐条部分提交、`close` 不释放锁或旧 PG 协议，暂无证据。

**未确认项**

- 前述五项待用户或规划裁定的事项尚无结论。
- MS68 的最终未提交实现未审计；合并后需对照其实际改动确认冲突面与可复用原语。
- server v1 的协议路径与字段、认证令牌算法与期限、权限对象粒度、审计字段、幂等结果保留期等方向文档已列的“没聊透的问题”仍未冻结。
- 计时型与固定端口用例的实际 flake 率、畸形输入的运行时表现，以及本次复核涉及的动态行为，均未测量。

## 调用链或数据流

- 默认可见性：`Database::execute_sql` / `execute_in_tx` → `statement_snapshot`（RR 返回 `None`，RC 返回 `Snapshot::statement_view`）→ 执行器按 `Option<Snapshot>` 消费；无快照时 `DataScanExecutor` 跳过可见性判断、`ScanExecutor` 直读当前槽。`TransactionManager::begin` 生成的事务快照未进入执行路径。
- 写闸门与提交：auto-commit 写与路由附加目标取共享闸门；显式首写取独占并登记。`commit_dispatch`/`rollback` 入口先释放 guard；随后单文件进入 `TransactionManager::commit`（`CommitTxn` → 等待 → `commit_mark_versions` → 移出活跃集 → 清 `tx_versions`），多文件进入 `commit_with_participants` 两阶段与成员任务 `commit_member`，由 `wait_group_members_resolved` 有界轮询（超时结果丢弃）。
- WAL 等待：普通 waiter 在 `flush_locked` 中无结果槽，被唤醒后 `append_commit_and_wait` 返回 `Ok(())`；检查 waiter（组协议）接收 `write_batch` 实际结果。
- BufferPool 写盘：`claim_dirty_for_write` 清脏并置在途 → 调用方 `await` 存储写盘（`spawn_blocking`）→ 正常情况下清除在途；错误路径 `restore_dirty_from` 恢复；future 被丢弃时无恢复分支。
- 显式事务 DDL：执行臂直接运行 CREATE/DROP TABLE/VIEW，其余 DDL 返回 `0A000`；回滚按仍存在表元数据构造映射，`abort_cleanup_versions` 对缺失表报错。
- 导出、备份与网络：`dump_sql` 逐表 `execute_stage` 读取后经 `value_to_json` 写 SQL 字面量；`backup_to` 停写窗口后取样行数；`SqlHandler` 每请求 `execute_sql`，`ATTACH`/导出/备份不经该入口。

## 边界与失败路径

- 默认隔离：未提交写可见、语句间可见新提交、同事务 UPDATE 后可见新旧两版；`begin()` 快照与执行路径脱节。
- 默认写并发：共享闸门不互斥 → 丢失更新、`Key not found`、同主键两条可见行；唯一键拒绝无 SQLSTATE。
- 显式提交/回滚与组提交：guard 在真正提交或中止前释放，其他写者可在窗口内进入（推断）；组提交决议持久后若成员 5 秒内未收敛，调用方仍收到 `Ok`；每笔组提交在 `tx_versions` 残留条目（ISS86）。
- 持久化与取消：单文件提交 WAL 写盘失败仍返回成功并标 committed；auto-commit future 在 `CommitTxn` 持久化后、活跃集移除前丢弃时，回收写 `AbortTxn` 与恢复优先 `committed_tx_ids` 可能给出相反结论（推断）；显式句柄按值消费、无 `Drop`，失败或取消后句柄丢失、活跃事务与写闸门残留。
- BufferPool 取消：页停在 clean + in_flight，后续 flush 跳过；驱逐可能卡死直至 `BufferPoolFull`，写盘失败时丢数据。
- DDL：显式事务内部分 DDL 立即生效且不可回滚、部分被拒绝；先写表再 `DROP TABLE` 再 `ROLLBACK` 可能回滚失败并留活跃事务；restore 逐条 auto-commit，失败保留已提交前缀。
- 组/checkpoint：未决组时 `checkpoint()`/`close()` 返回 `Ok(())` 但跳过 quiesce、刷脏与 WAL 截断；`shutdown` 不传播 flush 失败；调用方无法区分是否完成。
- 文件与资源：WAL 帧长度直接决定分配大小；KDF 参数无上限且 `expect`；目录 `chain_head` 无环检测、`scan_chain` 遇环静默截断。
- 导出备份：NaN/±Inf 写入 dump 变 `NULL`，`NOT NULL` 列 restore 失败、可空列静默改值；dump 无一致快照；备份行数取样在表名含双引号时查询错误；部分错误文案携带路径或页号。
- 网络与路径：旧 PG `serve` 无认证/TLS、长度字段决定分配、连接队列无界；它按方向退役，露出或删除前不应作为可用远程入口。当前 `ATTACH`/导出/备份不经 `SqlHandler` 可达；新 server 若把客户端输入映射为本地路径或直接暴露库接口，会成为新的访问边界风险。
- 测试过程：M19 与 runbook、诊断测试注释、README 并行度描述冲突；多处计时/固定端口用例依赖墙钟；旧基线测试把未提交可见、同事务双版本、立即 DDL、16 GiB KDF 参数和 `Response::Error` 空臂当作通过条件。

## 测试、验证入口与影响面

- 现场：`tests/*.rs` 201 个，80 个带 `cfg(feature = "network")`，108 个引用 `network::protocol`，60 个含 `Duration`/`sleep` 引用；按 M19 每批 8–12 目标计算，全量为 17 个文件批加 `--lib --bins` 批共 18 批，需持 `<git-common-dir>/full-test.lock`。`.agents/runbooks/m19-batched-full-regression.md:12` 允许定向测试默认并行、`tests/diagnostics_wait_test.rs:9-10` 注释写默认并行度、`README.md:392` 给 `cargo test --no-fail-fast`，均需按 M19 修订。本次复核未运行任何测试。
- 必须先有确定性 RED 的缺口与测试形态：
  - ISS85 并发同行写：复用 `TableMeta::index_manager.arm_write_pause` 让第一个 UPDATE 停在索引写中途，零锁预算下第二个写语句应被独占闸门拒绝（`DatabaseLocked`），当前共享闸门会进入；另补无暂停点的 `tokio::join!` 集成回归，断言恰一行且终值串行等价。同主键并发 INSERT 加强为断言失败方 `Duplicate key` 及确定 SQLSTATE、唯一行值与成功方一致。
  - 显式事务写闸门与提交取消：多文件路径复用 `group_window::arm_group_prepare_window`；单文件提交/回滚窗口目前没有暂停点，建议新增路径限定、一次消费、默认不生效、仅暴露 `reached()`/`release()` 的最小窗口（沿用 `group_window` 形态），覆盖 guard 释放后、`CommitTxn` 持久化前后、标 committed 前与活跃集移除前，以及回滚路径。断言第二写者被排除、取消后运行期与重开一致（`CommitTxn` 已持久化视为已提交，不得再被 `AbortTxn` 回滚；持久化前取消不提交）。
  - BufferPool 取消：用现有 `AsyncStorage` trait 注入阻塞写存储，丢弃 `flush_all`/`flush_pages`/`evict_one` future 后断言 `has_dirty_pages()` 保留、后续 flush 写出最新字节、驱逐不被卡死。
  - 资源边界：WAL 文件夹具构造声明长度超过文件剩余与超过上限的帧（含密封帧），断言显式错误且不巨量分配；KDF 先在纯校验层 `validate_kdf_params` 断言超限 `m_kib`/`t`/`p` 拒绝，再测 `FileHeader::decode` 返回专门参数错误，避免 RED 阶段真跑 16 GiB；目录用真实损坏页构造自环/跨页环，公共 `Database::open` 应拒绝并点名页/环，`chain_head` 保留模块内防御单测。
  - ISS86：`TransactionManager::commit_by_id` 后断言活跃集无该 id、`get_tx_versions` 与 `tx_versions()` 不含该键；组提交集成路径在活跃集清空后断言两库账目为空，多轮提交后有界。
  - 组等待超时与 checkpoint：先由 `plan` 定返回结果合同；用 `arm_group_prepare_window` 加参与者 `IoFailPoint::WalFsync` 失败制造真实未决组，断言 `checkpoint()`/`close()` 给出明确状态或错误且文件字节不变，放行并提交完成后恢复；超时分支把有界等待提成接受 `Duration` 的内部 helper，用零时长断言超时结果被返回而非丢弃。
- 需随行为或合同修复翻转、收紧的断言：`tests/mvcc_tombstone_visibility_test.rs:409-433`、`tests/tx_statement_test.rs:329-389`、`tests/single_writer_guard_test.rs:82-130,202-255`、`tests/visibility_test.rs:121-160`、`src/storage/crypto.rs:186-203`、`tests/non_int_primary_key_test.rs:681-702`、`src/database.rs` 未决组 checkpoint 单测与 `tests/group_statement_matrix_test.rs` 未决组用例。
- 计时与固定端口去抖：把 `tests/statement_cancellation_test.rs:49,920-950`、`tests/cli_test.rs:748,799,867,889`、`tests/e2e_test.rs:1285,1369`、`tests/serve_test.rs:566,586,868,905,949`、`tests/backup_test.rs:64-135,250-350`、`tests/plan_cache_test.rs:104-121`、`tests/concurrent_test.rs:425-441`、`tests/single_writer_guard_test.rs:228-240`、`tests/attach_session_test.rs:218-224` 的固定 sleep 或耗时断言替换为锚点轮询、受控同步点或注入存储；真实 OS 锁等待留在集成层，用下界断言与宽松上界；网络测试改用 `127.0.0.1:0` 或预绑定 listener，CLI `serve` 支持端口 0 并输出实际地址。
- 验证分级：L0 `--lib` 单元与纯边界；L1 确定性回归（真实文件 + TempDir，单目标 `--test-threads=1`）；L2 真实入口集成（CLI 子进程、信号、锁、ATTACH/恢复、HTTP/TLS、权限矩阵）；L3 M19 分批全量（收尾门禁，持全量锁）；L4 benchmark/fuzz/soak 仅作测量与诊断，不作功能门禁。修复每个缺口先记录对应 RED，再改实现观察 GREEN，并运行受影响调用者目标（含 `single_writer_guard_test`、`explicit_tx_test`、`isolation_level_test`、`group_*`、`statement_cancellation_test`、`wal_*`、`recovery_*`、`catalog_bounded_read_test`、`encryption_test`、`backup_test` 等）。
- server 基线起点：先冻结单一协议、错误、SQLSTATE、类型编码、会话/事务/幂等/取消与权限规范，再建真实回环 HTTP(S) + 真实 `Database` 的垂直切片：协议与 NDJSON 类型/错误 → 会话事务/TTL/断连回滚/幂等 → 认证/TLS/令牌 → 权限矩阵与本地文件操作封禁 → 多库注册表/管理备份/格式升级 → CLI 远程与 curl/Python 脚本薄 e2e。旧 PG 测试、旧 JSON enum 测试和注释掉的 `tests/network_server_test.rs` 不作为新 server 基线；当前没有真实 server 测试入口，需在 P3 新建。

## 关键文件

- 规则与现状：`README.md`、`.agents/docs/SNAPSHOT.md`、`.agents/memory/project-model/M13-async-execution-principles.md`、`M19-batched-full-regression.md`、`M20-defect-carrying-closure.md`、`M22-unified-diagnostics-interface.md`、`M23-autopilot-defect-in-place.md`、`.agents/runbooks/m19-batched-full-regression.md`、`.agents/issues/ISS70-no-serializable-isolation-level.md`、`ISS85-default-isolation-auto-commit-concurrent-row-write.md`、`ISS86-group-commit-commit-by-id-tx-versions-leak.md`、`.agents/docs/milestones/MS68-serializable-isolation.md`。
- 方向与历史分析：`.agents/analysis/2026-12-15-product-direction-and-server-protocol.md`、`2026-11-29-engineering-directions-and-user-defined-semantics.md`。
- 隔离、事务、WAL：`src/transaction/mod.rs`、`src/transaction/manager.rs`、`src/transaction/snapshot.rs`、`src/transaction/session.rs`、`src/transaction/group.rs`、`src/transaction/group_window.rs`、`src/database.rs`、`src/pipeline.rs`、`src/wal/buffer.rs`、`src/wal/reader.rs`、`src/wal/recovery.rs`。
- 存储、类型与网络：`src/storage/buffer_pool.rs`、`src/storage/file_storage.rs`、`src/storage/error.rs`、`src/storage/crypto.rs`、`src/storage/file_header.rs`、`src/storage/catalog.rs`、`src/result.rs`、`src/parser/error.rs`、`src/parser/planner/mod.rs`、`src/network/handler.rs`、`src/network/server.rs`、`src/network/pg_protocol.rs`、`src/network/pg_extended.rs`、`src/network/protocol.rs`。
- 导出、备份与 CLI：`src/dump_restore.rs`、`src/cli/lifecycle.rs`、`src/cli/mod.rs`、`src/cli/serve.rs`。
- 测试与夹具：`tests/mvcc_tombstone_visibility_test.rs`、`tests/tx_statement_test.rs`、`tests/single_writer_guard_test.rs`、`tests/statement_cancellation_test.rs`、`tests/non_int_primary_key_test.rs`、`tests/index_write_atomicity_test.rs`、`tests/visibility_test.rs`、`tests/group_commit_protocol_test.rs`、`tests/group_tx_session_test.rs`、`tests/group_statement_matrix_test.rs`、`tests/backup_test.rs`、`tests/catalog_bounded_read_test.rs`、`tests/cli_test.rs`、`tests/e2e_test.rs`、`tests/serve_test.rs`、`tests/legacy_compat_test.rs`、`tests/network_server_test.rs`、`tests/diagnostics_wait_test.rs`。
