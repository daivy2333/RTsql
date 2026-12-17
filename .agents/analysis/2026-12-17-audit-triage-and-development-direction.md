# 审计复核、处置分级与开发阶段建议

> 采集日期: 2026-12-17
> Captured revision: 6b983a2d14e7d4eb1ba0b4d88529d8b8df1fac04
> See also: [业务功能面与代码架构审计](2026-12-17-business-surface-and-architecture-audit.md), [开源方向与自研 Server 协议](2026-12-15-product-direction-and-server-protocol.md), [工程方向与用户定义语义](2026-11-29-engineering-directions-and-user-defined-semantics.md)

## 目标与范围

用户要求确定审计发现的问题如何处置，以及后续数据库开发方向。本文记录三名只读专家（`code-review`、`testing`、`backend`）分别对修复边界、测试复现策略、事务与共享合同及阶段顺序的结论，以及调用方对照源码的核对结果。专家按各自问题独立回答，未投票；临时报告按专家咨询规则不保存，本文只保留采纳的结论、依据和未确认项。

核对基线为 `master` @ `6b983a2d14e7d4eb1ba0b4d88529d8b8df1fac04`，工作区干净。审计捕获于 `852ad92`，两者之间只有文档提交（`git diff --stat 852ad92..HEAD` 只新增审计文档），代码面一致。现状描述以 `.agents/docs/SNAPSHOT.md` 为准。

MS68 活跃 change 位于独立 worktree `/home/daivy/orca/workspaces/RTsql/2026-12-14-ms68-serializable-isolation`（分支 `changes/2026-12-14-ms68-serializable-isolation`，Act 进行中）。本次只将其里程碑和规划文档视为已批准方向，未读取其未提交源码 diff，MS68 不在复核范围。

方法为只读静态核对源码、测试与文档；未运行构建、测试、clippy、fuzz 或 benchmark。本文不修改需求、不登记 Issue/M/I/R、不改变里程碑与任务状态。下列处置建议、阶段顺序和待裁定项需经用户决定后，由 `plan` 或 `milestone-planner` 承载。

## 已确认事实、推断与未确认项

**复核新增的已确认事实**

- 默认隔离的现有基线不止“未提交 insert 可见”：
  - `tests/tx_statement_test.rs:329-367`（`in_tx_select_after_update_yields_both_versions`）断言显式事务 UPDATE 后同事务 SELECT 同时返回旧值 `a` 和新值 `b`，注释写明 snapshot-free scan。
  - `tests/tx_statement_test.rs:369-389`（`in_tx_ddl_survives_rollback`）断言显式事务内 CREATE TABLE 在 ROLLBACK 后仍存在。
  - `tests/single_writer_guard_test.rs:82-130`（`concurrent_begin_write_observation`）与 `:202-255`（`second_write_tx_queues_until_first_commits`）要求先 `begin` 的 tx2 在 tx1 提交后写成功并累计到终值 20/30。这两条依赖无 begin 快照的现状；实现真实 RR 后需要重写，或在合同里明确采用其他快照时机。
- `src/database.rs:1145-1160` 的 `commit_dispatch` 注释写明“终结释放单点——先释放主库与全员写闸门 guard，再进入提交路径（释放先于任何可失败操作）”。写闸门提前释放是既有设计决定，不是遗漏。
- `Transaction::new`（`src/transaction/manager.rs:33`）与 `Snapshot::new`（`src/transaction/snapshot.rs:27`）公开可构造；`execute_in_tx`、`commit`、`rollback` 只取 `tx.id()`，不校验该 id 是否活跃、属于当前库或已被消费。`TransactionManager::begin`（`src/transaction/manager.rs:87-103`）没有可失败分支，`Database::begin()` 恒 `Ok` 单独不构成正确性缺陷。
- `WALBuffer::append_commit_and_wait`（`src/wal/buffer.rs:149-204`）对普通等待者恒返回 `Ok(())` 是被记录和测试锁定的旧承诺：`SNAPSHOT.md:102` 载明该行为，`src/wal/buffer.rs:774-799` 有对应断言；`append_and_wait_checked` 已为组提交提供检查等待。问题在于单文件提交沿用它，与“提交成功即持久化”的对外声明不一致。
- 未决组存在时 `checkpoint_under_session_gate` 返回 `Ok(())` 并跳过九步（`src/database.rs:1616-1618`）是保护组恢复证据的刻意门控，测试已锁定；`backup_to` 对未决组显式拒绝。缺陷在返回结果无法区分“完成 checkpoint”和“跳过”，不在门控本身。
- `close()`（`src/database.rs:1528-1534`）只执行 checkpoint 与 WAL shutdown，不显式释放文件锁；`README.md:382` 声称 release the file lock，与实现不符，锁实际随文件句柄的最后一个引用释放。
- 测试现场：`tests/*.rs` 共 201 个，80 个带 `cfg(feature = "network")`，108 个引用 `network::protocol`，60 个含 `Duration` 或 `sleep` 引用。按 M19 每批 8–12 目标计算，当前全量为 17 个文件批加 `--lib --bins` 批，共 18 批。M19 要求所有测试调用使用 `--test-threads=1`，但 `.agents/runbooks/m19-batched-full-regression.md:12` 允许定向测试默认并行，`tests/diagnostics_wait_test.rs:9-10` 的注释也写默认并行度，`README.md:392` 给出 `cargo test --no-fail-fast`，三处与 M19 冲突。
- 现有断言把旧行为或弱判据固化为基线：`tests/mvcc_tombstone_visibility_test.rs:409-433`（默认路径未提交可见）、`tests/visibility_test.rs:121-160`（`Response::Error { .. } => {}` 空臂使 DELETE 报错也算通过）、`src/storage/crypto.rs:186-203`（`m_kib = 1<<24` 断言为合法）、`tests/non_int_primary_key_test.rs:681-702`（并发同键 INSERT 只断言恰一方成功和行数 1，不校验错误类别）。

**对审计事实的更正**

- 审计称“远程可经 `ATTACH`、dump/restore/backup 触及本地文件”，这不是现有网络入口的可达漏洞：`src/network/handler.rs:15-57` 的 `SqlHandler` 只调用 `Database::execute_sql`；`ATTACH` 在库与计划入口被拒绝（`src/parser/planner/mod.rs:560-574`），只有 CLI 会话分派且不进入库 planner；`dump_sql`、`restore_sql`、`backup_to` 是库和 CLI 生命周期接口，不是 SQL 语句。风险成立条件是后续自研 server 把客户端输入映射为服务器路径或直接暴露这些接口，属于新 server 的设计边界。
- 旧 PG `serve` 仍是当前默认构建中的真实未认证网络服务，审计列出的按网络长度分配和无界排队对它真实可达。处置结论是在退役前禁用远程暴露或加输入上限，不投入 PG 认证、TLS、会话功能。

**复核后的处置分级与阶段建议（建议性质，待用户裁定）**

处置分级：

| 类别 | 项 |
|---|---|
| 真实正确性/契约缺陷，server 基础前必须处理 | 默认 RR 无快照，出现脏读、不可重复读与同事务新旧两版；默认 auto-commit 写只取共享闸门（ISS85）；显式事务写闸门在提交/回滚完成前释放；BufferPool 写盘 future 取消丢 `dirty`/`write_in_flight`；WAL 单文件提交写盘失败仍返回成功；显式事务内 DDL 分裂，DROP TABLE 后回滚可能失败并留活跃事务；`Transaction` 可伪造且丢弃不回收；未决组时 checkpoint 与组等待结果不可区分；`close` 与 README 锁描述不一致；SQLSTATE 分类不全且错误携带路径；dump/restore 丢失 NaN/Inf、无一致快照，备份行数取样未转义表名；畸形 WAL/KDF/目录链无界分配、长耗时或静默截断 |
| 真实但严重度较低或非独立缺陷 | ISS86 `commit_by_id` 只移出活跃集不清 `tx_versions`，确定性内存泄漏、不影响数据正确性；`begin()` 恒 `Ok`；`TransactionState::Committed/Aborted` 无赋值点；未决组 checkpoint 的跳过本身是正确的安全门控 |
| 既有承诺或被测试锁定的旧行为，改变前需先定合同 | 默认 RR 无快照；WAL 普通等待者恒 `Ok`；显式事务内 CREATE/DROP TABLE/VIEW 立即生效不回滚；未决组时 checkpoint 静默跳过 |
| 退役面，不修 | PG 无认证/TLS、PG 帧长与负长度分配、PG Simple/Extended 行为差异、旧 JSON 协议和旧 PG 专属测试；新 server 不复用这些实现；删除前旧 `serve` 不应暴露远程 |
| 可维护性债务，在自然改动点处理 | 巨型文件、planner/storage/transaction/wal 的层间循环、公开测试钩子与死代码；公开 API 门面应在 server 编码前收窄，不需要单独开纯拆分 change |

阶段顺序建议：

| 阶段 | 内容 | 建议退出条件 |
|---|---|---|
| P0 | 完成并合并 MS68 Serializable，范围不改 | 现有验收通过；默认级别行为未被该 change 改变 |
| P1 | 用户裁定默认隔离语义后，在 MS68 合并后的 master 另立 change 实现默认隔离与 ISS85；ISS86 在 MS68 合并后立即小修或并入同批独立 Iteration | 默认路径无脏读、无不可重复读；并发 auto-commit 同行写不丢更新、不出现同主键两行；旧基线测试与中英文 README 更新；补并发写与冲突率基准 |
| P2a | 引擎事务终止、持久化、取消、生命周期、错误、DDL 与 API 门面收敛 | 提交只在确认 WAL 持久、版本标记与活跃集移除后成功；失败、取消与组超时有明确终局或结果未知；BufferPool 取消不丢脏状态；事务句柄不可伪造且有回收；`close` 释放文件锁；SQLSTATE 覆盖主要类别且客户端消息脱敏；显式事务 DDL 合同单一；server 只依赖窄公开门面 |
| P2b | 存储与文件格式、备份与导出边界；与 P2a 不共享文件时可独立推进 | WAL 帧长、KDF 参数、目录环等畸形输入在有界资源内显式失败，不 panic、不无界分配、不静默截断；dump/restore 对 NaN/±Inf 不静默变 NULL，明确快照与部分成功语义；备份转义修复；文件头 v1/v2 与目录 G1/G2/G3 兼容矩阵、升级前备份校验固化 |
| P3 | 自研 server v1 并退役旧 PG 入口 | HTTPS+JSON/NDJSON、会话/事务句柄与 TTL、取消、提交/回滚幂等、多库注册表、用户/角色/库表列权限、TLS、基本审计、资源上限与背压、管理面停写备份/格式升级都有真实回环入口的合同测试；普通 SQL 会话不接受服务器本地路径；旧 PG `serve` 与旧协议测试退出 |
| P4 | SQL 与引擎功能全量 | 临时表先于触发器；用户自定义语法按真实需求；跨进程多写者与复制/HA 在 server 单进程多用户稳定、备份/恢复/升级合同成立之后 |

默认隔离的三个方案与影响：

- 方案 C（推荐）：实现真实 RR——显式事务在 `begin` 取快照并在全部扫描/索引路径使用，自身写可见；auto-commit 写取独占写闸门；显式事务基于过期快照写已提交变化时以 40001 中止并毒化整笔事务，首提交者胜，整笔重试。复用 MS68 的快照、写者 epoch、毒化与 SQLSTATE 原语，但不要直接把 Serializable 的全局判据当作 RR 必需语义；RR 不防写偏斜。会改变 `mvcc_tombstone_visibility_test`、`tx_statement_test`、`single_writer_guard_test` 的既有期待，需用户批准行为变更并重写基线。
- 方案 B：默认改为已有语句快照的 `ReadCommitted`，并同步修 ISS85 与文档。立即消除脏读，行为改动小于完整 RR，但放弃“默认 Repeatable Read”承诺，跨语句不可重复读，需同步改写 README 与所有默认 RR 描述。
- 方案 A：只改 README 或把默认级别改名，不修行为。零行为变化，但默认路径仍可脏读、同事务见到两版、并发 auto-commit 写丢更新或产生重复可见行；只能作为用户明确暂缓行为修复时的临时标注。

需要用户或规划裁定的合同事项：

1. 默认隔离语义选择（C 为推荐；B、A 为备选）及实施时机（建议在 MS68 合并后另立 change，不并入 MS68）。
2. 显式事务内 DDL：v1 拒绝全部 DDL（小改动、推荐）还是实现完整可回滚 DDL（独立大设计）。
3. 提交/回滚结果与幂等：三态结果（本地已应用 / 明确未提交 / 结果未知）、幂等结果保留期、是否承诺跨重启；区分语句取消/执行超时与事务或会话 TTL 超时。现有引擎合同是显式事务内语句超时不自动回滚、事务保持活跃，方向中的“超时回滚并释放写闸门”应落在 server 事务/会话 TTL 层。
4. JSON v1 类型编码：`NULL` 与 `NaN`/`±Inf`、`DECIMAL` 精度、`BLOB` 字节、`DATE`/`TIMESTAMP`、64 位整数精度、未知表达式列类型。
5. server v1 路径与权限边界：普通 SQL 会话不接受服务器本地路径；`ATTACH` 禁用或仅允许服务端注册别名；`dump`/`restore`/`backup`/`upgrade` 作为受权限保护的管理 API 与路径白名单；数据库加密密钥归服务端配置/密钥管理，与用户登录认证分离。

**推断**

- 显式事务写闸门提前释放、BufferPool 取消丢状态、组提交忽略 5 秒超时、auto-commit 提交取消与恢复结论相反，四项的源码路径确定，但实际运行时的故障形态与发生频率未动态复现。提交取消场景下 `CommitTxn` 已落盘时 `reclaim_implicit_tx` 写 `AbortTxn`，而恢复优先 `committed_tx_ids`，运行期与重开结论可能相反，属于源码推断。
- 畸形 WAL、KDF 参数和目录环的实际 OOM、挂起或静默截断表现未验证；资源上限的具体数值未确定。
- 真实 RR 下独占 auto-commit 写与冲突重试对吞吐和重试率的影响未测量；HTTP/JSON 协议开销是否可接受也仍是待测假设。
- 是否有外部调用方依赖默认脏读、显式事务内立即 DDL、restore 逐条部分提交、`close` 不释放锁或旧 PG 协议，暂无证据。

**未确认项**

- 前述五项待用户或规划裁定的事项尚无结论：默认隔离语义；显式事务内 DDL 采拒绝还是事务化；提交/回滚幂等结果保留期与跨重启承诺、语句超时与事务 TTL 的边界；JSON v1 类型编码；server v1 的路径与权限边界。
- MS68 的最终未提交实现未审计；合并后需对照其实际改动重新确认冲突面与可复用原语。
- server v1 的协议路径与字段、认证令牌算法与期限、权限对象粒度、审计字段、幂等结果保留期等方向文档已列的“没聊透的问题”仍未冻结。
- 计时型与固定端口用例的实际 flake 率、畸形输入的运行时表现、本次复核涉及的动态行为均未测量。

## 调用链或数据流

- 默认可见性：`Database::execute_sql` / `Database::execute_in_tx` → `Database::statement_snapshot`（`src/database.rs:1015-1030`）。RR 返回 `None`，RC 返回 `Snapshot::statement_view`。执行器按 `Option<Snapshot>` 消费：`DataScanExecutor` 在 `None` 时跳过可见性判断（`src/executor/data_scan.rs:534-554`），`ScanExecutor` 无快照时直读当前槽（`src/executor/scan.rs:110-145`）。`TransactionManager::begin` 在 `src/transaction/manager.rs:87-103` 构造了事务快照，但 `execute_in_tx` 只把 `tx.id()` 传入 pipeline（`src/database.rs:1441-1447`），该快照在执行路径未被消费。
- 写闸门：auto-commit 写语句在 `execute_stage_routed_gated` 取得共享写闸门（`src/pipeline.rs:645-655`），路由附加目标同样取共享（`src/pipeline.rs:932-939`）；显式事务首写取独占并登记（`src/pipeline.rs:1710-1744`，`src/database.rs:1930-1940`）。`commit_dispatch` 在真正提交前释放主库与参与库 guard（`src/database.rs:1151-1160`），`rollback` 在入口同样释放（`src/database.rs:1395-1408`），之后才进入 `TransactionManager::commit` 的 `CommitTxn`、等待、`commit_mark_versions`、移出活跃集与清 `tx_versions`（`src/transaction/manager.rs:110-149`）。
- 组提交：`commit_with_participants` 走 `GroupCoordinator` 两阶段，成员在分离任务中经 `commit_member`（`src/transaction/group.rs:185-229`）调用 `commit_by_id`（`src/transaction/manager.rs:297-305`）；`wait_group_members_resolved`（`src/database.rs:522-545`）轮询 5 秒并丢弃超时结果，调用点 `:1191-1196` 继续返回 `Ok` 并尝试自动 checkpoint。
- WAL 提交等待：`TransactionManager::commit` → `WALBuffer::append_commit_and_wait`（`src/wal/buffer.rs:149-204`）。普通 waiter 的 `result` 字段为 `None`，`flush_locked` 只向检查 waiter 回写 `write_batch` 实际结果（`src/wal/buffer.rs:495-535`），普通 waiter 被唤醒后返回 `Ok(())`。
- BufferPool 页写：`claim_dirty_for_write` 在 `await` 前复制页、置 `write_in_flight`、清 `dirty`（`src/storage/buffer_pool.rs:51-60`）；`evict_one` 持有 `clock_hand` 写锁跨写盘 `await`（`:169-250`）；`flush_pages` 与 `flush_claimed` 只在错误返回路径调用 `restore_dirty_from`（`:297-375`）。`FileStorage::write_page` / `write_page_run` 内部使用 `spawn_blocking`（`src/storage/file_storage.rs:1191-1254`），丢弃外层 future 不等于阻塞写被取消。
- 显式事务内 DDL：显式事务执行臂对 `CreateTable`、`DropTable`、`CreateView`、`DropView` 直接执行并立即生效，其余 `CreateIndex`、`DropIndex`、`AlterTable`、`Truncate`、CTAS 以 `0A000` 拒绝（`src/pipeline.rs:1755-1818`）。`rollback` 只收集当前仍能 `get_table` 成功的表元数据（`src/database.rs:1414-1427`）；`abort_cleanup_versions` 对缺失表报错（`src/transaction/manager.rs:337-353`）。
- 导出、备份与关闭：`dump_sql` 逐表走 `execute_stage`，没有写闸门或一致快照（`src/dump_restore.rs:49-149,160-190`），值经 `value_to_json`（`src/result.rs:82-106`）处理；`backup_to` 的行数取样 `sample_table_rows` 用未转义的表名拼 `SELECT COUNT(*)`（`src/database.rs:1760-1781`）；`close()` 只做 checkpoint 与 WAL shutdown（`src/database.rs:1528-1534`）。
- 网络入口：`SqlHandler::execute` 与 `execute_for_pg` 每条请求调用 `Database::execute_sql`（`src/network/handler.rs:15-57`），没有会话事务或用户身份；库 planner 拒绝 `ATTACH`（`src/parser/planner/mod.rs:560-574`）。

## 边界与失败路径

- 默认隔离边界：默认 RR 无快照 → 其他事务未提交写可见、同事务语句间可见新提交、同事务 UPDATE 后 SELECT 可同时返回旧版与新版；`begin()` 快照与执行路径脱节。
- 默认写并发边界：auto-commit 写只持共享闸门，共享持有者互不排斥 → 并发同行 UPDATE 出现丢失更新、`Key not found` 或同一主键两条可见行（ISS85）；唯一键拒绝无 SQLSTATE。
- 显式提交/回滚边界：guard 在真正提交或中止前释放 → 其他写者可进入同一库/表参与提交或回滚窗口（源码推断）；组提交在决议持久后返回前仅等 5 秒且忽略超时 → 成员可能尚未收敛而调用方已拿到 `Ok`。
- 持久化与取消边界：单文件提交 WAL 写盘失败仍返回 `Ok(())` 并标记 committed、移出活跃集；auto-commit future 在 `CommitTxn` 持久化后、活跃集移除前被丢弃时，回收路径写 `AbortTxn`，恢复按 `committed_tx_ids` 优先，运行期与重开可能相反（推断）；显式 `commit(tx)`/`rollback` 按值消费句柄且无 `Drop`，取消或失败后句柄丢失、活跃事务与写闸门残留。
- BufferPool 取消边界：认领时清 `dirty` 与置在途，future 被丢弃时无恢复 → 页停在 clean + in_flight，后续 flush 跳过，驱逐可能卡死直至 `BufferPoolFull` 或写盘失败时丢数据；底层 `spawn_blocking` 仍可能在取消后完成写。
- DDL 边界：显式事务内部分 DDL 立即生效且不可回滚，部分被拒绝；先写某表再 `DROP TABLE` 再 `ROLLBACK` 时缺表元数据导致 abort 失败、事务留活跃集。restore 逐条 auto-commit，失败保留已提交前缀。
- 组提交与 checkpoint 边界：`commit_by_id` 每笔多文件提交在 `tx_versions` 留下条目（ISS86）；未决组存在时 `checkpoint()`/`close()` 返回 `Ok(())` 但跳过 quiesce、刷脏与 WAL 截断，`shutdown` 也不传播 flush 失败；外部无法从返回值区分。
- 文件与资源边界：WAL 旧格式 `len`、新格式 `len`、密封帧 `body_len` 直接 `vec![0u8; ...]`，未对照文件剩余大小或上限（`src/wal/reader.rs:114-125,145-154,180-190`）；KDF 允许 `m_kib` 至 `2^24`（16 GiB）且 `t`/`p` 无上界，`derive_key` 使用 `expect`（`src/storage/crypto.rs:36-56`）；目录 `chain_head` 无环检测，`scan_chain`/相关路径遇环 `break` 静默截断（`src/storage/catalog.rs:483-507,1582-1595,1672-1707`）。
- 导出备份边界：`NaN`/`±Inf` 经 `value_to_json` 变 JSON `null`，dump 中成为 SQL `NULL`，`NOT NULL` 列 restore 失败，可空列静默改值；dump 无一致快照；`restore` 部分成功；备份行数取样表名含双引号时查询错误；部分错误文案携带本地路径或页号。
- 网络与路径边界：旧 PG `serve` 无认证/TLS、长度字段直接决定分配、队列无界；它按方向将退役，露出期间是真实 DoS 面。`ATTACH`/dump/restore/backup 目前不经 `SqlHandler` 可达，新 server 若把路径参数或这些库接口直接暴露给普通会话，会成为新的本地文件访问边界问题。
- 文档与测试边界：M19 与 runbook、诊断测试注释、README 并行度描述冲突；若干计时/固定端口用例依赖墙钟；基线测试把未提交可见、事务内双版本、立即 DDL、非法 KDF 上限和错误即通过等现状固定为通过条件。

## 测试、验证入口与影响面

- 现场与验证入口：`tests/*.rs` 201 个；按 M19 全量为 18 批（17 个文件批 + `--lib --bins`），每批 `--test-threads=1`、批间串行，全量或同等开销验证需持 `<git-common-dir>/full-test.lock`；当前 `.agents/runbooks/m19-batched-full-regression.md` 未写具体加锁命令，且第 12 行与 M19 冲突。本次复核未运行任何测试。
- 必须先有确定性 RED 的缺口与建议形态：
  - ISS85 并发同行写：复用 `TableMeta::index_manager.arm_write_pause` 让第一个 UPDATE 停在索引写中途，第二个写语句在零锁预算下应被独占闸门拒绝（`DatabaseLocked`），当前共享闸门会进入（RED）；补无暂停点的 `tokio::join!` 集成回归断言恰一行、终值串行等价。同主键并发 INSERT 加强断言失败方为 `Duplicate key`（及确定的 SQLSTATE）且唯一行值正确。
  - 显式事务写闸门与提交取消：多文件路径可复用 `group_window::arm_group_prepare_window`；单文件提交/回滚窗口目前没有暂停点，建议新增路径限定、一次消费、默认不生效、仅暴露 `reached()`/`release()` 的最小窗口（沿用 `group_window` 形态），分别覆盖“写闸门释放后、CommitTxn 持久化前/后、版本标 committed 前/活跃集移除前”以及 rollback 同理位置。断言第二写者被排除、取消后运行期与重开结果一致（`CommitTxn` 已持久化应视为已提交，不得再由 `AbortTxn` 回滚；持久化前取消不提交）。
  - BufferPool 取消：用现有 `AsyncStorage` trait 注入阻塞写内存存储，丢弃 `flush_all`/`flush_pages`/`evict_one` future 后断言 `has_dirty_pages()` 保留、后续 flush 能写最新字节、驱逐不被卡死（当前 RED）。
  - 资源边界：WAL 文件字节夹具构造声明长度超过文件剩余及超过上限的帧（含密封帧），断言显式错误且不巨量分配；KDF 先在纯校验层 `validate_kdf_params` 断言超限 `m_kib`/`t`/`p` 拒绝，再测 `FileHeader::decode` 返回专门参数错误，避免 RED 阶段真跑 16 GiB；目录用真实损坏页构造自环/跨页环，公共 `Database::open` 应拒绝并点名页/环，`chain_head` 保留模块内防御单测。
  - ISS86：`TransactionManager::commit_by_id` 后断言活跃集无该 id、`get_tx_versions` 为空；组提交集成路径在活跃集清空后断言两库 `tx_versions` 为空，多轮重复后有界性。
  - 组等待超时与 checkpoint：先由 `plan` 定返回结果合同；可用 `arm_group_prepare_window` + 参与者 `IoFailPoint::WalFsync` 失败制造真实未决组，断言 `checkpoint()`/`close()` 给出明确状态或错误且文件字节不变，放行并完成提交后恢复；超时分支把有界等待提成接受 `Duration` 的内部 helper，在单测用零时长断言超时结果被返回而非丢弃。
- 需随行为或合同修复翻转/收紧的既有断言：`tests/mvcc_tombstone_visibility_test.rs:409-433`、`tests/tx_statement_test.rs:329-389`、`tests/single_writer_guard_test.rs:82-130,202-255`、`tests/visibility_test.rs:121-160`、`src/storage/crypto.rs:186-203`、`tests/non_int_primary_key_test.rs:681-702`、`src/database.rs` 未决组 checkpoint 单测与 `tests/group_statement_matrix_test.rs` 的未决组用例。
- 计时与固定端口去抖：把 `tests/statement_cancellation_test.rs:49,920-950`、`tests/cli_test.rs:748,799,867,889`、`tests/e2e_test.rs:1285,1369`、`tests/serve_test.rs:566,586,868,905,949`、`tests/backup_test.rs:64-135,250-350`、`tests/plan_cache_test.rs:104-121`、`tests/concurrent_test.rs:425-441`、`tests/single_writer_guard_test.rs:228-240`、`tests/attach_session_test.rs:218-224` 的固定 sleep/耗时断言换成锚点轮询、受控同步点或注入存储；真实 OS 锁等待（`busy_timeout`）留在集成层，用下界断言与宽松上界；网络测试改用 `127.0.0.1:0` 或预绑定 listener，CLI `serve` 支持端口 0 并输出实际地址。先修正 runbook、`diagnostics_wait_test.rs` 注释与 README 的 M19 文档冲突。
- 验证分级建议：L0 `--lib` 单元/纯边界；L1 确定性回归（真实文件 + TempDir，单目标 `--test-threads=1`）；L2 真实入口集成（CLI 子进程、信号、锁、Attach/恢复、HTTP/TLS、权限矩阵）；L3 M19 分批全量（收尾门禁，持全量锁）；L4 benchmark/fuzz/soak 留给测量与诊断，不作功能门禁。修复每个缺口先记录对应 RED，再改实现观察 GREEN，并运行受影响调用者目标。
- server 基线起点：先冻结单一协议、错误、SQLSTATE、类型编码、会话/事务/幂等/取消与权限规范，再建真实回环 HTTP(S) + 真实 `Database` 的垂直切片测试：协议与 NDJSON 类型/错误 → 会话事务/TTL/断连回滚/幂等 → 认证/TLS/令牌 → 权限矩阵与本地文件操作封禁 → 多库注册表/管理备份/格式升级 → CLI 远程与 curl/Python 脚本薄 e2e。旧 PG 测试、旧 JSON enum 测试和注释掉的 `tests/network_server_test.rs` 不作为新 server 基线。当前没有真实 server 测试入口，需在 P3 新建。

## 关键文件

- 规则与现状：`README.md`、`.agents/docs/SNAPSHOT.md`、`.agents/memory/project-model/M19-batched-full-regression.md`、`M13`、`M20`、`M22`、`M23`、`.agents/runbooks/m19-batched-full-regression.md`、`.agents/issues/ISS70-no-serializable-isolation-level.md`、`ISS85-default-isolation-auto-commit-concurrent-row-write.md`、`ISS86-group-commit-commit-by-id-tx-versions-leak.md`、`.agents/docs/milestones/MS68-serializable-isolation.md`。
- 审计与方向：`.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`、`2026-12-15-product-direction-and-server-protocol.md`、`2026-11-29-engineering-directions-and-user-defined-semantics.md`。
- 隔离、事务、WAL：`src/transaction/mod.rs`、`src/transaction/manager.rs`、`src/transaction/snapshot.rs`、`src/transaction/session.rs`、`src/transaction/group.rs`、`src/transaction/group_window.rs`、`src/database.rs`、`src/pipeline.rs`、`src/wal/buffer.rs`、`src/wal/reader.rs`、`src/wal/recovery.rs`。
- 存储、类型与网络：`src/storage/buffer_pool.rs`、`src/storage/file_storage.rs`、`src/storage/error.rs`、`src/storage/crypto.rs`、`src/storage/file_header.rs`、`src/storage/catalog.rs`、`src/result.rs`、`src/parser/error.rs`、`src/parser/planner/mod.rs`、`src/network/handler.rs`、`src/network/server.rs`、`src/network/pg_protocol.rs`、`src/network/pg_extended.rs`、`src/network/protocol.rs`。
- 导出、备份与 CLI：`src/dump_restore.rs`、`src/cli/lifecycle.rs`、`src/cli/mod.rs`、`src/cli/serve.rs`。
- 测试与夹具：`tests/mvcc_tombstone_visibility_test.rs`、`tests/tx_statement_test.rs`、`tests/single_writer_guard_test.rs`、`tests/statement_cancellation_test.rs`、`tests/non_int_primary_key_test.rs`、`tests/index_write_atomicity_test.rs`、`tests/visibility_test.rs`、`tests/group_commit_protocol_test.rs`、`tests/group_tx_session_test.rs`、`tests/group_statement_matrix_test.rs`、`tests/backup_test.rs`、`tests/catalog_bounded_read_test.rs`、`tests/cli_test.rs`、`tests/e2e_test.rs`、`tests/serve_test.rs`、`tests/legacy_compat_test.rs`、`tests/network_server_test.rs`、`tests/diagnostics_wait_test.rs`。
