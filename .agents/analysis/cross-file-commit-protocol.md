# 跨文件一次提交协议：现状与设计空间

> Snapshot: [SNAPSHOT](../docs/SNAPSHOT.md)
> Captured revision: ca50e82（工作区 `src/` 与 be20a3e 逐字节一致；be20a3e 仅新增 ISS46/47 两个 issues 文档，属网络域，不在本分析范围）
> Captured at: 2026-11-29
> See also: [multi-file-owner-commit](multi-file-owner-commit.md)（2026-11-24 需求讨论记录，revision 6824b3a）

状态：MS60 立项前置只读分析（用户 goal「继续做下一个ms，把那两个新发现的iss在规划在内进行解决」授权范围内）。纯静态读码，本次未运行任何测试；文中所有结论来自 `ca50e82` 的实际代码。前次讨论记录回答了「要什么」，本文回答「现在是什么、协议空间有什么、WAL 是否要先改」。

## 目标与范围

MS60（`.agents/docs/milestones/MS60-cross-file-commit.md`，Scope = I098、I099）Rationale 要求立项前做一次提交协议的只读分析。本文回答四个问题：

1. **现状事实**：多文件写入的路由与提交边界、单文件提交路径、`spawn_blocking` 内停不掉的操作清单。
2. **崩溃一致性**：两文件先后提交的崩溃窗口枚举；「全有或全无」需要什么；WAL 格式是否需要变更（MS60 Split signals 明确问了这一点）。
3. **调用方操作介入点**：等待点让出在哪、取消合同的现状、「加入这次提交」的挂接面与五项内建语义的现有落点。
4. **设计空间与建议**：协议选项对比、建议边界与被替代方案、可作回归面的现有测试。

Non-goals（遵 MS60 条目，分析不越界）：不设计写入目录、不对下一个打开者生效的调用方操作；不涉及视图/触发器/CHECK 默认调用调用方操作；不涉及网络服务上的附加库会话、另一个进程进入已打开的缓冲池。网络域缺陷 ISS45–ISS47 与本分析无关，不纳入。

## 已确认事实、推断与未确认项

### A. 多文件写入现状：会话注册与两段限定名路由

- **附加库注册在 CLI 会话层，不在 `Database` 上**。`AttachSession { dbs: HashMap<String, Arc<Database>> }`（`src/cli/mod.rs:1139-1141`）由 `execute_command_inner_mode` 在取消边界之外持有（`src/cli/mod.rs:1098-1108`），全部退出路径（正常结束、SQL/输出错误、信号）经 `close_attached_databases` 逐个 `close()` 再关主库（`src/cli/mod.rs:1114-1129`）。`attach_database` 做重复别名检查、路径存在性前置、主库同源参数打开（`src/cli/mod.rs:1168-1208`）。
- **库路径拒绝 ATTACH 与事务语句**：`PlanBuilder::build_plan` 在计划期拒绝（`src/parser/planner/mod.rs:460-480`，`PlanError::AttachStatement` / `TransactionStatement`）。ATTACH 是 CLI 会话注册语句，lib 执行路径无注册表。
- **计划期路由判定**：`AttachRoute`（别名小写 → 库实例，`src/pipeline.rs:62-80`）、`RoutedTables = HashMap<限定扁平名, RoutedTable{db, local_name}>`（`src/pipeline.rs:47-55`）。`register_table` 对两段限定名取附加库 catalog 本地名注册，三段及以上点名拒绝（`src/pipeline.rs:4086-4141`）。
- **执行期按路由取库**：`routed_db(routed, database, table_name)`（`src/pipeline.rs:2484-2493`）。扫描臂按节点取目标库的缓冲池与事务管理器——附加库必须用自己的 `transaction_manager`（tx-id 空间按库独立，`src/pipeline.rs:2521-2525` 注释 design D6）；Scan/DataScan/IndexScan 等读臂见 `src/pipeline.rs:2558-2597`。
- **DML 根事务绑定目标库**：写目标经 `routed_db` 选定 `target_db`，事务、守卫、abort、commit 全在目标库上（`src/pipeline.rs:578-691`）：`target_db.transaction_manager.begin()`（612）、`target_db.implicit_tx_guard(tx_id)`（618）、失败 `target_db.transaction_manager.abort(...)`（661-674）、成功 `target_db.commit(tx)`（681）。
- **`InsertSelect` 臂**：只读/显式事务守卫前置 → 源完整物化为原生 Value 行（`materialize_insert_select_source`，`src/pipeline.rs:840-875`）→ 归一为既有 Insert/Upsert（`normalize_insert_select`，881-916）→ 递归进 DML 臂（576）。源快照取自主库（`database.statement_snapshot(None)`，554）。
- **CTAS 臂**：主库专属混合臂 `execute_ctas_routed`（`src/pipeline.rs:542-548`、927 起）；附加目标在计划期拒绝（`mark_attached_ddl_targets`，3976-3988；`reject_attached_write`，`src/parser/planner/mod.rs:443-452`）。顺序固定：回收 → 目标已存在守卫 → 物化 → 类型推导 → 建表 → `flush_all` → 隐式事务落行（design D5；`flush_all` 先于任何数据 WAL 记录，使崩溃后「残留 schema 完整的空表」成为唯一可达形态）。
- **显式主库事务进行中，附加库写入 0A000 拒绝**：`attached_write_in_tx_rejection`（`src/pipeline.rs:801-821`），消费点在 `execute_stage_in_tx_routed`（1327）。附加库 DDL 同样拒绝。
- **可持久对象不得引用附加表**：`register_view_definition_tables` 对 CREATE VIEW 定义中的附加引用计划期点名拒绝（`src/pipeline.rs:4012-4044`）。
- **网络服务无附加库会话**：`Server` 每连接一个任务、共用一个 `Database`（`src/network/server.rs:53-72`）；MS59 Non-goals 明确服务连接上的附加库会话与跨库查询排除。

**跨文件写入的提交边界结论（事实）**：当前没有任何一条语句写两个文件。跨文件语句（INSERT INTO o.u SELECT ... / 跨文件 JOIN 源）都是「读面路由 + 目标单文件事务」——源先物化，目标库单独 begin/commit。多文件修改组 = 多条独立 auto-commit 语句的先后序列，每条各自在目标文件提交。历史规格（git 历史 6824b3a 的 `openspec/specs/cross-db-dml/spec.md`「每文件独立提交……系统 SHALL NOT 宣称跨文件原子提交」；openspec/ 整体已于 768c0f9 删除，全文在父提交）明文不承诺跨文件原子性。

### B. 单文件提交路径

- **begin**（`src/transaction/manager.rs:87-103`）：分配 tx id → WAL 缓冲追加 `BeginTxn`（manager.rs:90-93）→ 记入活跃集 → 构造快照。
- **执行期逐行追加数据记录**：Insert/Update/Delete 执行器在写每行时 `wal.append(WalRecord::Insert/Update/Delete{...})`（`src/executor/insert.rs:278-279`、`src/executor/update.rs:337-338`、`src/executor/delete.rs:256-257`）——数据记录先于提交进入 WAL 缓冲，定时器可能把它们先刷到磁盘；未提交事务的数据记录在恢复时被中性化。
- **commit**（`src/transaction/manager.rs:110-150`）：取会话闸门 `wal.session_gate().lock().await`（122，只覆盖等待，不含之后的版本标记）→ 追加 `CommitTxn{tx_id, timestamp}`（133）→ `append_commit_and_wait(tx_id)`（134，等待持久化）→ 返回后 `commit_mark_versions`（138）→ 出活跃集（141-144）。
- **`append_commit_and_wait`**（`src/wal/buffer.rs:141-196`）：登记 commit 等待者 + 发 `pending_tx` → 唤醒刷盘循环 → 在 `Notify` 上等待。多个并发事务合并到同一次 fsync（Group Commit）。等待分类 Lock/Queue 归诊断（MS44）。
- **刷盘循环**：`start_flush_loop` spawn 独立 tokio 任务（`src/wal/buffer.rs:199-208`），定时器/通知驱动（212-245）；`flush_gate` 串行化刷盘，`paused` 供 checkpoint 暂停。
- **`flush_locked`**（`src/wal/buffer.rs:336-426`）：取走缓冲 → `write_batch`（写 + fsync 在 `spawn_blocking` 内，`src/wal/writer.rs:306` 起）→ **`write_batch` 失败仍唤醒等待者**（399-401 注释「Log error but don't panic」、423-425 notify）→ `append_commit_and_wait` 返回 `Ok(())`。即：提交路径可能报告成功而该次 fsync 实际失败，事务随后照常标记 committed。这是既有单文件行为（SNAPSHOT「取消与超时结果约定」与 wal 模块边界行均有记载），跨文件协议的「决议已持久」判定不能只依赖 commit 返回 Ok。
- **会话闸门与 checkpoint 位点**：`Database::commit` 成功后到水位检查（`src/database.rs:806-827`）；`checkpoint_under_session_gate` 持会话闸门跨「回收被放弃事务 → 发布已提交窄化 → 暂停刷盘循环 → 九步重写截断」（`src/database.rs:1178-1207`）；`close()` = 同前缀 + `wal.shutdown()`，不恢复循环（1122-1128）；公开 `checkpoint()` 用 `ResumeOnDrop` 保证取消时恢复循环（1158-1168、1224-1251）。位点文件 24B 明文 = `lsn + timestamp + tx_watermark`（16B 旧格式兼容），或 56B 密封记录（`src/wal/checkpoint.rs:16-18, 37-44`）。`rewrite_truncate` 保留位点之后的后缀字节、覆写头部（`src/wal/writer.rs:207-246`）——**位点之前的 WAL 记录在 checkpoint 后物理消失**，这是跨文件协议必须处理checkpoint 交互的机制根源。
- **恢复边界（每文件独立、打开时运行）**：`Database::open` ReadWrite 模式对**本文件**运行 `RecoveryManager::full_recover`（`src/database.rs:566-630`）。恢复分类覆盖全部记录（不因位点裁剪，`src/wal/recovery.rs:776-807`）：有 `Commit/CommitTxn` 即 committed；位点之后（`lsn >= redo_from`，748-752）的 committed 数据记录位置寻址重放（849-877，失败显式 `RedoFailed`）；未提交事务 `mark_uncommitted_aborted` 中性化（886）；`redo_count > 0` 时索引去信任——PK/唯一/二级三索引从最终数据页重建 + catalog 根写回（888-892 + SNAPSHOT wal 模块行）；窄化意图先于重放发布（816-847）；tx id 分配器推进过 `max(WAL 观察最大 id, 位点水位)`（`src/database.rs:591-613`）。

### C. `spawn_blocking` 内停不掉的操作清单

tokio blocking 任务在 JoinHandle 被丢弃后仍会跑完（`src/storage/btree/index_manager.rs:439-441` 注释明确引用该语义）。一旦进入下列闭包，调用方停止驱动**不能**停止它们；它们只能整体完成或整体未开始：

| 模块 | 操作 | 位置 |
|---|---|---|
| FileStorage | 页读 `read_page` | `src/storage/file_storage.rs:1133-1142` |
| FileStorage | 页写 `write_page`（含 `write_all_at`） | `src/storage/file_storage.rs:1166/1185` |
| FileStorage | 连续页批写 `write_page_run` | `src/storage/file_storage.rs:1228/1235` |
| FileStorage | 新页分配 `set_len` / 加密零页写 | `src/storage/file_storage.rs:1291-1306` |
| FileStorage | 文件 `sync_all` | `src/storage/file_storage.rs:1333-1339` |
| WalWriter | `write_record` / `fsync` / `truncate_to` / `rewrite_truncate` / `write_batch`（写+fsync） | `src/wal/writer.rs:128, 172, 187, 211, 306` |
| IndexManager | `insert`（结构变更+根发布+反向映射同一写单元，写侧闸门串行化） | `src/storage/btree/index_manager.rs:453` |
| IndexManager | `delete`（同写单元） | `index_manager.rs:500` |
| IndexManager | `delete_exact` | `index_manager.rs:559` |
| IndexManager | `update_row_id`（rekey） | `index_manager.rs:731/761` |
| IndexManager | `scan_all` 全量枚举 | `index_manager.rs:922-923` |
| IndexManager | `IndexManager::new`（树装载） | `index_manager.rs:923`；`src/storage/data/table_manager.rs:968-997, 2860-2865, 3355-3367`；`src/wal/recovery.rs:1342-1377` |
| CreateIndex | 空树构造 | `src/executor/create_index.rs:73` |

### D. 取消合同现状

- **「语句 future 不再被驱动是唯一取消事件」**（SNAPSHOT「取消与超时结果约定」行；行为由 `tests/statement_cancellation_test.rs` 9 个测试承载）：提交前放弃不提交；提交已完成但结果未送达视为已提交；显式事务被放弃不代客回滚；放弃后会话继续可用。
- **让出点与回收**：执行器逐行推进，行间都是 await 点——future 在此被丢弃即停。语句作用域守卫 `ImplicitTxGuard`（`src/database.rs:829-837`；DML 臂接线 `src/pipeline.rs:614-618`，CTAS 933-941）随 future 析构把 tx id 登记进库属登记表，由三个触发点回收（下一条隐式写语句之前 `src/pipeline.rs:600-608`、`checkpoint_under_session_gate` 之前 `src/database.rs:1187-1190`、自动 checkpoint 判定之前）：走既有中止路径（`AbortTxn` 记录、墓碑化、索引条目还原、出活跃集；`src/database.rs:849-909`）。
- **提交阶段的取消形态（与跨文件协议直接相关）**：
  - `CommitTxn` **尚未追加**时放弃：数据记录可能已在 WAL（定时器刷出），恢复按未提交中性化 → 不提交。停得下来。
  - `CommitTxn` **已追加**后放弃：刷盘循环是独立任务，不依赖语句 future，`CommitTxn` 照常落盘 → 提交成立（「提交已完成但结果未送达视为已提交」）。停不下来，但结果确定。
- **网络入口的取消源**：`CancelRequest` 干净关闭连接（`src/network/connection.rs:70`）；`serve` 停机 drain abort 全部连接任务（`src/network/server.rs:69-72`）——在途语句 future 被丢弃，同一合同适用。

### E. 五项内建语义的现有落点（I099 挂接面对应能力）

| 内建语义 | 现有落点 | 备注 |
|---|---|---|
| 1. 按一次快照读 | `Snapshot`（`src/transaction/snapshot.rs`）、`statement_snapshot`（`src/database.rs:703`）、RR 默认 None 逐字节等价、RC `statement_view` | **跨文件无统一快照（推断，见下）**：一个快照对象（主库的）穿线给全部扫描节点，但各扫描用所在库自己的事务管理器与缓冲池；tx-id 空间按库独立 |
| 2. 写行 | Insert/Upsert 执行器 + `ColumnTypeMismatch`/NOT NULL/UNIQUE 写入门 | 目标库资源绑定 |
| 3. 按条件留下/去掉行 | Update/Delete（WHERE 谓词、墓碑 + `superseder_suppresses`） | 同上 |
| 4. 多文件连接 | 同一执行器树内跨库扫描（`routed_db` 逐节点取库）经 Hash/SMJ/NLJ 连接 | 已验收（`tests/cross_db_query_test.rs` 21 测试） |
| 5. 唯一和非空拒绝 | 写路径约束门 + 恢复两态（SNAPSHOT「约束执行」「恢复」行） | 引擎持有，不可替换项 |

**调用方操作现状挂接面**：标量函数是编译期常量表 `REGISTRY`（`src/executor/function.rs:21`），`is_scalar_function`/`check_scalar_function` 只读，无注册入口。lib 入口 `Database::execute_sql`（`src/database.rs:736`）→ pipeline；无任何回调/UDF/插件面。会话作用域状态的既有先例是 `AttachSession`（CLI 层持有、语句间保持、退出统一收口）——MS60「有效期仅对本次打开有效」的裁定下，这是调用方操作注册表的天然形态学样。

### 推断（静态读码得出，未运行验证）

1. **跨文件快照不统一**：同一条跨文件语句中，主库表与附加库表各按自己库的版本链与事务管理器做可见性判定，传入的快照对象是主库语句快照；两库 tx-id 空间独立，故「同一时刻的跨文件一致视图」今天没有机制保证，靠「附加库写均为 auto-commit、语句间串行」间接成立。I098 内建语义 1「按一次快照读」若要求跨文件严格一致，协议需为此扩面（组内读视图或组提交序号）；若按现状字面（单文件一次快照）则已满足——**这是 plan 需要裁定的语义边界**。
2. **WAL 刷盘失败下的提交成功**（B 节已引）：`write_batch` 失败被吞、commit 仍 Ok。单文件语义下这是「提交声明基于尽力持久化」的既有缺口；跨文件协议若声称「决议已持久」，要么在协议路径收紧该失败面（把 `write_batch` 失败传回等待者），要么接受同样缺口并在协议文档中如实声明。
3. **组提交的 fsync 成本**：主本决议两阶段（见设计空间）每组至少 3 次 fsync（prepare、决议、参与者提交），组提交合并可摊薄但下限高于现状的每文件 1 次。

### 未确认项

1. **提交单元**：「一次提交」指一条语句（隐式事务），还是也包含显式多文件事务（需解除 0A000 拒绝面）？I098 文本「一次提交覆盖该所有者已经打开的这些文件」两种读法都通。影响路由面、事务面与拒绝面的改动量，plan/用户需裁定。
2. **组成员定义**：按「本语句修改触及的文件」组卷，还是按「所有者打开的全部文件」组卷（空修改文件 trivially 一致，实质等价于前者+注册开销）。
3. **主本选择**：主库固定充当协调者/决议持有人是否足够（单所有者嵌入式形态下没有理由不选主库，但需 plan 确认）。
4. **位点格式是否需要扩**：取决于 checkpoint 门控设计（见设计空间选项 A 的约束 3），若「决议前禁止参与者 checkpoint 未决准备记录」用纯内存门控即可，位点格式可不动；若要求跨重启的组状态，位点要加组 epoch 字段（24B → 变长）。

## 调用链或数据流

### 现状跨文件语句链（INSERT INTO o.u SELECT ...）

```
CLI 会话/one-shot（AttachSession 持有 o 库）
  → execute_statement → 管道 plan_stage_routed（register_table：o.u 命中 → RoutedTables{"o.u" → (o库, "u")}）
  → execute_stage_routed
      ├─ InsertSelect 臂：主库 statement_snapshot → create_executor_from_plan(源)
      │     └─ 源扫描臂：主库表走主库 bp/txm，o.t 走 o 库 bp/txm（读，无事务）
      │   物化全部源行 → normalize 为 Insert 计划
      └─ DML 臂：routed_db → target_db = o 库
            o.transaction_manager.begin()（o 的 WAL: BeginTxn）
            Insert 执行器逐行：o 的 bp 写页 + o 的 WAL append 数据记录 + o 的索引写单元(spawn_blocking)
            o.commit(tx)（o 的 WAL: CommitTxn → append_commit_and_wait → fsync → 版本标 committed）
```

崩溃点任意：只有 o 一个文件有未决状态，恢复单文件自洽——**不存在半提交跨文件窗口，因为根本没有跨文件提交**。

### 多文件修改组的现状链（两条语句）

```
S1: INSERT INTO m.t ...  → m 库 begin/写/commit（m 的 CommitTxn fsync = m 的原子提交点）
S2: INSERT INTO o.u ...  → o 库 begin/写/commit（o 的 CommitTxn fsync = o 的原子提交点）
崩溃在 S1 与 S2 之间：m 留下、o 没有（或 S2 先于 S1 时反之）——部分提交即现状承诺的边界
```

单文件提交内部的崩溃窗口（协议复用的基础事实）：

```
写行（数据记录进 WAL 缓冲，可能被定时器先刷盘）
  → CommitTxn 追加（会话闸门内）
  → append_commit_and_wait → 刷盘循环 write_batch+fsync
  → [崩溃点 C-before：CommitTxn 未持久 → 恢复按未提交中性化 → 未提交]
  → [崩溃点 C-after：CommitTxn 已持久 → 恢复 redo → 已提交]
  → 版本标记/出活跃集（内存态，崩溃无关）
```

**CommitTxn 帧的 fsync 完成是单文件提交的原子点**；数据记录先刷盘无害（未提交中性化兜底）。

## 边界与失败路径

### 崩溃窗口枚举（两文件先后提交，现状）

设语句 S1 写文件 A、S2 写文件 B，均 auto-commit。崩溃时刻 ∈ {S1 提交点前, S1 提交点后 S2 提交点前, S2 提交点后} × {各自 WAL 刷盘状态}，恢复后状态组合只有三种：(A 有 B 无)、(A 无 B 无——两段都在提交点前)、(A 有 B 有)。**「A 无 B 有」与「半提交」并存不可免**：这正是 MS60 Outcome 要消除的组合。注意「A 无 B 无」在现状下只在「两段都未到提交点」时出现；S1 回滚（约束失败等）时 A 无 B 有同样可能。

### 「全有或全无」需要什么（协议必须补的机制）

1. **组卷与准备记录**：提交开始前固定参与者集合（哪些文件的本轮 tx 参与本次组提交），每个参与者在自己的 WAL 记录「本 tx 属于组 G，已就绪」。这是新 WAL 记录面。
2. **全局决议的持久位置**：必须有且仅有一个决议（commit/abort），且任何参与者在恢复时能读到它。位置选项见设计空间。
3. **参与者恢复的决议判定**：`Recovery::full_recover` 现在只读本文件——prepared-无决议的 tx 需要跨文件读决议（或每个文件自带决议副本）。
4. **checkpoint 门控**：`rewrite_truncate` 会物理丢弃位点前记录；参与者存在未决准备记录时，其 checkpoint 不能截掉准备记录；决议持有人侧同理（决议未被全部参与者确认前不得截断）。当前 `checkpoint_under_session_gate` 无组概念。
5. **取消联动（不崩溃路径）**：协调者 future 在阶段间被丢弃时，已持久准备记录的 tx 必须走向确定终局：无决议 → 引擎主动 unwind（abort 各参与者、清准备状态）；决议已持久 → 完成提交（沿用「提交已完成但结果未送达视为已提交」）。
6. **commit 成功信号的可信度**：B 节 `write_batch` 失败仍 Ok 的既有行为，协议的「决议已持久」判定需要面对（收紧或声明）。

### WAL 格式是否需要变更（MS60 Split signals 的直接回答）

**需要，且是追加式变更，应先拆基础阶段。**依据：

- 新记录类型是必需面：准备记录与决议记录（或给 `CommitTxn` 扩组字段）都是新编码。先例：`ColumnNarrowing = 0x0A`（`src/wal/record.rs:33-36`）——「新类型追加，既有 0x01–0x09 的编码与语义零改动」，事务作用域记录与 `CommitTxn` 同一次持久化落地的模式可直接复用。
- Reader 必须认识新类型：`WalRecordType::try_from` 白名单（`src/wal/record.rs:39-57`）不认识即 `InvalidRecordType`，恢复失败。格式嗅探以 CRC 为判据（`src/wal/reader.rs:53-129`），新类型不破坏逐帧嗅探，但 `reader.rs:63` 注释的「合法 type 值域 (0x01-0x09)」已被 0x0A 超越，扩类型时需同步——歧义偏移判定集合随类型表增长，属实现细节非阻塞。
- **兼容性代价**：旧二进制读新 WAL（含新类型）→ `InvalidRecordType` → 打不开。跨文件组提交启用后的库文件，旧版本 RTsql 无法恢复——这是版本门槛，plan 应把它写进验收或迁移考虑。
- 位点格式（24B/56B）**不一定**要动：若组状态门控用「有未决准备记录就不截断」的运行时门控（引擎在会话内知道组状态），位点保持现格式；只有要求「崩溃后重启时无需跨文件读即可判定组状态」才需要位点扩字段。选项 A 的默认形态不需要。

## 设计空间与建议

### 选项对比

**选项 A：主本决议两阶段提交（primary-decision 2PC）**

主库（所有者的主 Database）充当协调者与决议持有人。阶段 1：各参与者 WAL 追加准备记录（组 id + 本 tx）并随组 fsync；阶段 2：主库 WAL 追加组决议记录（组 id、参与者清单、commit）并 fsync——这是全局提交点；然后各参与者追加各自 `CommitTxn`（携带组 id）并 fsync；全部持久后语句才返回成功。

崩溃结果矩阵（P = 参与者数，含主库自己作为参与者之一或另有本体事务）：

| 崩溃点 | 主库 WAL | 参与者 WAL | 恢复结果 |
|---|---|---|---|
| 全部准备前 | 无决议 | 无准备 | 全体回滚 ✓ |
| 准备已落、决议未落 | 无决议 | 有准备 | 参与者恢复读到「准备无决议」→ 查主库决议亦无 → 全体回滚 ✓ |
| 决议已落、部分参与者提交点前 | 有决议 | 部分有提交 | 未决参与者恢复时读主库决议 = commit → 补提交（redo）✓ |
| 全部提交后 | 有决议 | 全部提交 | 全体提交 ✓ |

- 取消联动：协调者 future 在阶段间被丢弃（不崩溃）→ 无决议时引擎 unwind（各参与者 abort、准备状态清除——停得下来的全部停下）；决议已 fsync → 完成提交，结果确定。`spawn_blocking` 内的页写与索引写单元照旧停不掉、整体落地——与 I098「保持停不掉」一致。
- 对恢复路径的影响：参与者 `full_recover` 增加「prepared 且无本地提交 → 只读打开主库 WAL 查决议」分支（`WalReader::read_all_with_lsn` 已具备任意位置读能力；只读打开走共享锁，不与排他锁冲突；单所有者假设下崩溃后主库被他人先打开的窗口极窄，作为失败路径点名即可）。主库恢复无新逻辑（决议是它自己的 WAL 记录）。
- 对 checkpoint 的影响：会话内门控（有未决组不 checkpoint 该组文件）即可，位点格式不动。
- 工作量量级：WAL 类型 + 恢复分支 + checkpoint 门控 + 管道协调者 = MS60 全部四个改动面中最重的一条协议主线；建议按下述两段拆分。

**选项 B'：全员决议副本（每个参与者都写决议记录）**

每阶段把决议写进所有文件。崩溃窗口：决议写到 A 未写到 B 时，B 单独恢复看不到决议 → 回滚，而 A 提交 → 违反全有或全无；修复仍需 B 恢复时读 A（跨文件读），于是比选项 A 多记录不省机制。单所有者场景无可用收益。**被 A 支配。**

**选项 C：补偿式（各自提交 + 组重开时检测补偿）**

各文件照旧独立提交但带共同组 id，组全员再次打开时引擎检测不完整组并补做缺失方。要补做就得在提交前把完整修改集冗余持久（另一份日志），该冗余自身又有崩溃窗口；严格全有或全无不可证明，只能「尽力收敛」。**不满足 Outcome，弃。**

**选项 D：不改协议，仅交付取消联动与操作挂接（范围收缩）**

现状提交边界保持，I099 挂接面与取消联动单独交付。不满足 MS60 Outcome 的「崩溃后每个文件都留下这次修改，或者每个文件都没有」。**不作为 MS60 交付形态；其内容恰好构成选项 A 基础阶段之外的第二阶段的一部分。**

### 建议边界与被替代方案

- **建议**：选项 A，并按 MS60 Split signals 拆两阶段——
  - **基础阶段**（先行）：WAL 新记录类型（准备/决议，或 CommitTxn 扩组字段）+ reader/恢复分支 + checkpoint 组门控 + 组提交协调者骨架 + WAL 刷盘失败面在协议路径的收紧（推断 2）+ 崩溃/取消注入测试。此阶段交付后即可回答 Split signal 第一问，且不改变任何单文件语句的可观察行为。
  - **表露阶段**（后行）：语句级组卷（跨文件写语句/显式多文件事务的裁定落地）、取消联动接线、调用方操作注册表与「加入这次提交」挂接（I099，增加操作先交付，替换内建按点名项）。
- **被替代方案**：B'（记录冗余无机制收益）、C（不可证明）、D（不满足 Outcome，仅作阶段切分素材）。
- **需 plan/用户裁定的语义点**（未确认项 1–4）：提交单元（语句 vs 显式多文件事务）、组成员口径、主本固定为主库、位点是否扩格式（建议不扩，用会话内门控）。
- 供给 plan 的既有实现复用清单：会话作用域注册表先例 `AttachSession`（操作注册表同形）；事务作用域 WAL 记录与提交同批持久先例 `ColumnNarrowing`；`ResumeOnDrop` 取消恢复先例（协调者 unwind 接线同形）；`IoFailPoint`/`ddl_commit_window`/`add_column_*_wait` 受控暂停点先例（崩溃/取消注入测试直接可仿）；`WalReader::read_all_with_lsn` 任意位置读（决议查询）。

## 测试、验证入口与影响面

**本次分析为纯静态读码，未运行任何测试或基准。**以下为 plan 可用的回归面与验证入口：

- **MS58 已验收命令行会话行为**（回归面）：`tests/cli_session_test.rs`、`tests/session_lifecycle_test.rs`、`tests/attach_session_test.rs`（11 测试：注册/重复别名/关闭边界）。
- **MS59 已验收网络服务行为**（回归面，MS60 不得回退其 Non-goals 边界）：`tests/serve_test.rs`（17）、`tests/pg_extended_test.rs`。
- **跨文件现状行为**（协议改造的首要回归面）：`tests/cross_db_dml_test.rs`（17）、`tests/cross_db_query_test.rs`（21，含跨文件连接 = 内建语义 4）。
- **取消合同**：`tests/statement_cancellation_test.rs`（9）；**索引写单元原子性**：`tests/index_write_atomicity_test.rs`（5）。
- **WAL/恢复面**：`src/wal/` 各文件 `#[cfg(test)]` 单元测试 + SNAPSHOT「受控 I/O 失败开关」（`IoFailPoint::{DataWrite, WalFsync}`）与受控暂停点夹具（`ddl_commit_window.rs`、`add_column_*`）——协议的崩溃窗口测试可直接仿制。
- 测试执行约束：174 个 `tests/*.rs` 分批串行（project-model M19；`--test-threads=1`）。
- 影响面（改动将触及）：`src/transaction/manager.rs`（commit/abort 加组形态）、`src/wal/record.rs + reader.rs + recovery.rs`（类型与决议判定）、`src/wal/checkpoint.rs` + `src/database.rs`（门控）、`src/pipeline.rs`（DML/CTAS 臂协调者接线、0A000 拒绝面的调整取决于提交单元裁定）、`src/cli/mod.rs`（会话收口顺序）、`src/executor/insert|update|delete.rs`（准备记录挂点）。

## 关键文件

| 文件 | 符号/事实 |
|---|---|
| `src/cli/mod.rs` | `execute_command_inner_mode`（1098-1108）、`AttachSession`（1139-1151）、`close_attached_databases`（1114-1129）、`attach_database`（1168-1208） |
| `src/pipeline.rs` | `AttachRoute`/`RoutedTables`/`RoutedTable`（47-80）、DML 臂（578-691）、`attached_write_in_tx_rejection`（801-821）、`materialize_insert_select_source`（840-875）、`execute_ctas_routed`（927 起）、`routed_db`（2484-2493）、`register_table`（4086-4141） |
| `src/parser/planner/mod.rs` | `reject_attached_write`（443-452）、ATTACH/事务语句计划期拒绝（460-480） |
| `src/transaction/manager.rs` | `begin`（87-103）、`commit`（110-150，会话闸门 122）、`abort_by_id`（176-201） |
| `src/database.rs` | `statement_snapshot`（703）、`execute_sql`（736）、`commit`（806-827）、`implicit_tx_guard`（835）、`reclaim_abandoned_implicit_transactions`（849-874）、`close`（1122-1128）、`checkpoint`（1158-1168）、`checkpoint_under_session_gate`（1178-1207）、打开恢复（566-630） |
| `src/wal/buffer.rs` | `session_gate`（109）、`append_commit_and_wait`（141-196）、刷盘循环（199-245）、`flush_locked` 失败仍唤醒（399-425） |
| `src/wal/writer.rs` | `write_record`（128）、`fsync`（172）、`rewrite_truncate`（207-246）、`write_batch`（306） |
| `src/wal/record.rs` | 类型表 0x01–0x0A（23-57）、`ColumnNarrowing` 追加先例（33-36, 95-109） |
| `src/wal/reader.rs` | 新旧格式 CRC 嗅探（53-129）、密封帧（162-199） |
| `src/wal/checkpoint.rs` | 位点 24B/56B 格式（16-18, 37-44） |
| `src/wal/recovery.rs` | 分类不裁剪（776-807）、`redo_from`（748-752）、重放与未提交中性化（849-886）、`rebuild_pk_indexes`（1287 起） |
| `src/storage/file_storage.rs` | 页 I/O `spawn_blocking`（1133-1340）、`DEFAULT_LOCK_WAIT`（104）、`try_lock_with_backoff`（175） |
| `src/storage/btree/index_manager.rs` | 写单元注释（439-444）、`insert`/`delete`/`delete_exact`/`update_row_id`（453/500/559/731） |
| `src/executor/function.rs` | `REGISTRY` 常量表（21）、无注册入口（47-56） |
| `src/network/server.rs` / `connection.rs` | 连接任务 abort（69-72）、`CancelRequest`（70） |
| `.agents/analysis/multi-file-owner-commit.md` | 2026-11-24 需求讨论记录（前次分析） |
| `.agents/docs/milestones/MS60-cross-file-commit.md` | 本分析的立项条目 |
