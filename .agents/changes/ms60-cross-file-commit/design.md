# 跨文件一次提交与调用方操作：设计

- 状态：Gate 2 已通过（2026-11-29，见 `tasks.md` Gate 记录）
- 需求与场景：`proposal.md`（R1–R12、R14、R15、S1–S21）
- 立项前置分析：`.agents/analysis/cross-file-commit-protocol.md`（现状事实、崩溃窗口枚举、spawn_blocking 清单、协议空间——本文件消费其结论，不复制枚举正文）
- 行号基准：master @ `b7636ba`（`src/` 与分析 revision `ca50e82` 逐字节一致，本 plan 已核实）

## 背景与现状

当前没有任何一条语句写两个文件：跨文件语句（`INSERT INTO o.u SELECT …`、跨文件 JOIN 源）都是「读面路由 + 目标单文件事务」——源先物化，目标库单独 begin/commit（`src/pipeline.rs` DML 臂 578–691，`routed_db` 2484–2493）。多文件修改组 = 多条独立 auto-commit 语句的先后序列，崩溃窗口「A 有 B 无」与半提交并存（前置分析 D 节）。单文件提交的原子点是 `CommitTxn` 帧的 fsync 完成（`append_commit_and_wait`，`src/wal/buffer.rs:141-196`）；`flush_locked`（buffer.rs:336-426）在 `write_batch` 失败时**丢弃整批记录**并照常唤醒等待者、返回 Ok——提交声明基于尽力持久化（SNAPSHOT 记载的既有缺口）。恢复分类覆盖全部记录不因位点裁剪（`src/wal/recovery.rs:776-807`），未提交事务中性化、`redo_count > 0` 索引去信任重建；checkpoint 九步重写会物理丢弃位点前记录（`rewrite_truncate`，`src/wal/writer.rs:207-246`），这是未决组必须门控截断的机制根源。显式主库事务进行中附加库写入被 0A000 拒绝（`attached_write_in_tx_rejection`，pipeline.rs:801-821，消费点 1327）。

## 目标与非目标

目标：R1–R12、R14、R15（`proposal.md`）。核心机制 = 主本决议两阶段提交（选项 A，前置分析设计空间），按 Split signal 拆 WAL 基础阶段与语句/操作表露阶段；ISS46/47 修复为独立网络域轮；ISS48 修复为独立解析域增补轮（纯测试期望同步，D16——Iteration 002）；ISS49 修复为独立会话测试域增补轮（测试夹具确定性化，D17——Iteration 005）。

非目标：`proposal.md`「明确不做」全表。

## 决定

### D1 提交单元 = 事务（proposal A1）

被替代方案与理由见 proposal A1。落点：显式事务（CLI `TransactionSession` / lib `Database::begin/commit/rollback/execute_in_tx`）是跨文件组提交的用户面；auto-commit CALL 的多文件写入集构成隐式多文件事务（D11）；单文件事务（无论隐式显式）不建组、走既有路径。

### D2 组成员 = 写参与者（A2）

组 = 本事务发生过写入的文件集合（主库有写则主库也是参与者之一）。只读附加文件不写准备记录、不入门控。决议记录的参与者清单 = 该写参与者集合。

### D3 主库固定协调者与决议持有人（A3）

协调状态（组注册表：组 id → 参与者清单与状态）在主库 `Database` 实例上；决议记录只写主库 WAL。参与者恢复的决议判定按准备记录携带的主库路径直读主库 WAL 文件（`WalReader`，不打开主库 `Database`、不取主库排他锁——S4 边界）。

### D4 位点格式不变，会话内门控（A4）

per-db 未决组集合（`Mutex<HashSet<group_id>>` 形态，随协议原语维护：准备落册、决议/中止出册）挂在各 `Database`；`checkpoint_under_session_gate`（`src/database.rs:1178-1207`）在集合非空时跳过截断（S8 判据 = 准备/决议记录物理保留）。崩溃恢复自描述：未决记录物理存活 + 恢复扫描判定（A4 被替代方案全文见 proposal）。

### D5 跨文件快照维持现状口径（A5）

不建统一跨文件快照。附加扫描臂可见性按其所在库自身事务管理器；逻辑事务内参与文件读走参与事务（D10），非参与文件读维持现状（无 tx）。

### D6 刷盘失败面收紧限协议路径（A6）

`WALBuffer` 新增检查等待通道（D9）；既有 `append_commit_and_wait` 行为逐字节不变。组协议三处持久化等待（准备/决议/参与者提交记录）全部走检查通道：`Err` 的处置矩阵见 R6。

### D7 WAL 组记录编码（R4）

追加两个类型，`ColumnNarrowing 0x0A` 先例（`src/wal/record.rs:33-36, 95-109`）：

- `GroupPrepare = 0x0B`：`group_id: u64 + tx_id: u64 + primary_path: String(2B len)`。写于参与者文件，数据记录之后、决议之前。
- `GroupDecision = 0x0C`：`group_id: u64 + verdict: u8(1=commit, 2=abort) + [tx_id: u64]…`（参与者 tx 清单）+ `timestamp: u64`。只写于主库。
- 参与者提交复用既有 `CommitTxn`（决议后追加，带检查等待）——不新增第三类型；组归属由「同一事务此前存在 `GroupPrepare`」表达。

既有 `0x01`–`0x0A` 编码与语义零改动；`WalRecordType::try_from` 白名单（record.rs:39-57）与 reader 帧嗅探（CRC 判据，`src/wal/reader.rs:53-129`）同步认识新类型；reader 注释中的「合法 type 值域」随表更新（歧义偏移判定集合随类型表增长，非阻塞）。加密库：组记录随所在文件 WAL 密封帧落地（同 key 策略下参与文件与主库同源密钥，`attach_database` 主库同源参数先例），决议查询用打开密钥解封主库 WAL（`WalReader::open_with_cipher` 路径）。

### D8 恢复判定（R4）

`full_recover` 分类循环（recovery.rs:776-807）新增两臂：`GroupPrepare{tx_id, …}` → 登记该文件的未决准备映射 `tx_id → (group_id, primary_path)`；`GroupDecision` → 主库自身分类不需动作（决议非事务生命周期记录，主库自己的参与事务靠自身 `CommitTxn` 分类）。既有的「uncommitted = all − committed − aborted」之后新增分支：uncommitted ∩ prepared → 决议查询（直读主库 WAL 全量帧，按 group_id 找 `GroupDecision`）——找到 commit → 并入 `committed_tx_ids`（走既有 redo / 索引重建 / tail 写回）；找到 abort 或无决议 → 既有中性化；主库 WAL 不可读/无该组记录 → 新显式错误（`WalError` 新变体，点名组 id 与主库路径，S4）。无准备记录的事务不触发查询（R4/R12 不变性）。

### D9 检查等待通道（R6/D6）

`CommitWaiter` 增结果槽（`write_batch` 结果回写：Ok 或该次 `WalError`），`flush_locked` 在唤醒前按本次 `write_batch` 实际结果回写。新公开方法形如 `append_and_wait_checked(&self, records/token…)`——组协议专用；既有 `append_commit_and_wait` 保持「无论成败唤醒后返回 Ok」逐字节不变（其等待者结果槽置 Ok 语义即现状）。注意：一次刷盘批可混组协议记录与普通记录——失败时**整批丢弃**是现状（flush_locked 取走缓冲后写失败不回灌），检查通道让组协议等待者感知失败并按矩阵处置；普通等待者维持 Ok（现状承诺）。协议原语在收到准备/决议 `Err` 时不得再推进（准备失败 → abort 决议；决议失败 → 按无决议 unwind）。

### D10 显式事务参与面（R3）

- 写目标命中附加路由时，在该附加 `Database` 开启参与事务（其自身 `transaction_manager.begin()`，每文件每逻辑事务一个，登记进主库组注册表），语句执行器在该文件的事务内运行（该文件的页池/WAL/索引）。
- 逻辑事务内附加读臂：参与文件用其参与事务 id 做可见性（读己之写）；**不得**使用主库 tx id（tx-id 空间按库独立，误用会读到无关提交状态）；非参与文件维持现状（无 tx）。
- COMMIT（`TransactionSession::commit` / `Database::commit` 检测组注册表非空）→ 两阶段：各参与者 `GroupPrepare` + 检查等待 → 主库 `GroupDecision(commit)` + 检查等待 → 各参与者 `CommitTxn` + 检查等待 → 各自 `commit_mark_versions`/出活跃集。主库自身有写则主库按同序作为参与者之一。
- ROLLBACK / 会话退出活跃事务 → 各参与者既有 `abort_by_id`（`AbortTxn` + 版本还原）+ 主库同；组注册表清册。
- 附加 DDL / CTAS 目标拒绝不变；语句级失败语义不变（失败语句回滚其参与文件的事务面——主库语句回滚主库、附加语句回滚该文件参与事务——事务保持活跃，S1 失败边界）。

### D11 协调者骨架与测试缝（Iteration 001 交付形态）

组协议原语收在 `src/transaction/` 新模块（组注册表、prepare/decide/commit/unwind、per-db 未决集合），**语句无关**：入参为参与者句柄（`Arc<Database>` + 已开启事务 id）。测试缝已核实可用（pub 面）：任一 `Database` 实例的 `begin()` + `execute_in_tx` 产生未决写入（`database.rs:795/1035`；附加库实例同 API）——两真实文件 + 协调者原语即可驱动 S2/S5 全矩阵；语句层接线（D10）属于 Iteration 003。受控暂停点新增两枚（组准备持久后/决议前、决议持久后/参与者提交前），形态沿 `ddl_commit_window.rs` / `add_column_*_wait.rs` 先例：路径限定、一次消费、默认不生效、仅测试装载、不携带运行身份——非身份证明机制，既有验收先例。

### D12 CALL 语句面与操作桥（R7/D13）

- 解析/计划：新语句臂 `CALL name(args)`；实参限字面量与占位符（列引用/聚合/子查询点名拒绝，proposal A9）；计划期对执行库的注册表做名字与 arity 检查（未注册 42883）。
- 执行：CALL 臂构造操作上下文——快照读行（当前语句/事务快照）与写行（复用引擎写路径：类型门、NOT NULL、UNIQUE 全在线）；操作为 async（await 点即让出），其写行走所在文件的事务面：显式事务内 → 参与事务（D10）；auto-commit → 语句隐式事务（跨文件时建组，同 D10 机制；单文件走既有路径）。放弃回收：auto-commit CALL 各参与文件挂语句作用域守卫（`ImplicitTxGuard` 同形，R9）。
- 注册表：`Database` 实例字段，`register_operation(name, arity, handler)` 形态 lib API；有效期 per-open；不写目录。网络 serve 与 CLI 的注册表默认空 → CALL 一律 42883（A11）。

### D13 I099 交付面（A8/A10）

增加操作全量交付（R7）；替换内建分发不预建（无点名项 → 无验收面 → 死代码；Split signal「增加操作先交付」）。操作工具集 = 读行 + 写行（A10）。

### D14 ISS 修复形态（A7）

- T1（ISS46）：`json_to_value` Number 臂非整型走 `Value::Float(n.as_f64())`（`src/network/pg_protocol.rs:234-241`，截断点 :239）。下游 `pg_messages::data_row` Float 臂既有（渲染 `1.5`），`row_description` 样本 Float 臂既有（701/8）。非有限 Float 沿 `value_to_json` 现状（JSON Null → Null），字节不变。
- T2（ISS47）：`Response::QueryResult` 增 `columns: Vec<ColumnMeta>` 带 `#[serde(skip)]`（JSON 线零变化；skip 字段不参与序列化/反序列化，`Vec<ColumnMeta>` 有 Default）；`to_response` 从 `SqlOutcome::Rows` 既有 `columns` 字段穿线（该字段今天被 `to_response` 的 `{ rows, .. }` 模式丢弃）；`write_response` RowDescription 逐列：`column_type: Some` → 元数据表（与 `row_description_from_meta` 同表，`pg_messages.rs:321-365` 已核实同表同值）；`None` 或列数不齐 → 既有样本臂回退。列名维持 `col{i}` 合成（真实列名不在 ISS47 登记面，改即超出）；DataRow 渲染路径不动。声明/样本 OID 映射已逐表核实同值——字节变化恰好是 ISS47 缺陷面（四类 OID 25 → 真实 OID）加 NULL 首行同根修正（A14）；ms59 ISS45 用例 id=3 断言 (0,0) → (16,1) 更新。
- 被替代：整体去 JSON 往返（原生 Value 直出）——协议边界重构 + 非有限 Float 渲染发散风险，proposal A7。
- **形态修订（2026-11-29，Cycle 000 Plan Review 裁定，Iteration 000 / Cycle 001 rework 实施）**：T2 机制载体由「`Response::QueryResult` 增 `#[serde(skip)] columns` 穿线 `SqlOutcome.columns`」修订为「复用 MS59 describe 链（`Database::prepare` + `PreparedStatement::describe` → `describe_plan_columns`，声明 only）经 `PgConnectionHandler` 'Q' 臂会话侧信道供给 `PgProtocol` 渲染」。裁定依据：原载体实测 198 errors/86 tests 文件穷尽面（Fact 3 失实），且 `SqlOutcome.columns` 含 `derive_types_from_rows` 值推导兜底、`Some` ≠ 声明可得（Fact 6 失实，(α)/(β) 角落字节越界）；修订形态 `Response`/`SqlOutcome`/pipeline/database/pg_extended/JSON 线全部零变化，降级路径（prepare/describe 失败 → None → 样本臂）即现状字节。验收边界、验证方式与被替代记录（本条上文 + proposal A7）不变；理由与被替代方案全文见 `iterations/000-initial/001-rework.md` Background。

### D15 风险记录

- **版本门槛**：含组记录的库文件旧版 RTsql `InvalidRecordType` 打不开（recovery.rs 全量记录分类对未知类型同样失败）。如实呈现在模块文档与 R4，不建迁移。
- **fsync 下限**：组提交每组 ≥ 3 次组内 fsync（准备/决议/参与者提交），组提交合并摊薄但下限高于现状每文件 1 次——如实存在，不做优化（proposal 明确不做）。
- **混合批失败语义**：检查通道感知的是「本批失败」；组协议记录与普通记录同批失败时普通提交者维持 Ok（现状），组协议按矩阵中止——不对称是现状承诺（R12）与协议安全（R6）各自正确的组合，写入 D9 供 Review 对照。
- **主库路径自描述**：准备记录携带主库路径为打开时字面路径；会话中 rename 主库文件后崩溃的窗口内决议查询按记录路径失败 → S4 显式失败（不静默）。
- **加密**：附加库同源密钥策略（MS58 `attach_database`）下决议查询用打开密钥；密钥不匹配 → 解封失败 → S4 显式失败路径。

### D16 ISS48 修复形态（R14，增补轮 Iteration 002）

`tests/param_binding_test.rs::t5_numbered_placeholder_form_is_rejected_by_name` 的 `$1` 拒绝断言与 MS59 交付意图同步：`?1` 半段拒绝断言逐字保留，`$1` 半段改为断言接受与显式索引（count 1、改写 `__param_0`——形态照 `placeholder.rs` 模块单元 :877 既有权威写法），文件头见证面注释同步；产品代码零改动。裁定依据：产品行为（`$N` 接受 + 显式索引）是 MS59 design D3 的交付意图（模块单元已同步、集成测试遗漏——ISS48 根因 Confirmed），修复方向只能是测试期望向产品现实对齐，绝不反向。被替代：修改 `assign_placeholder_indices` 恢复旧拒绝面（推翻 MS59 已交付行为，破坏 Extended Query 参数面）；放宽/删除 `$1` 断言（掩盖而非同步）。验证默认档（param_binding_test + lib 批回归 + 质量门），不跑全量——全量绿由 003 的全量分批自然见证（理由入 Iteration Plan）。

### D17 ISS49 修复形态（R15，增补轮 Iteration 005）

`tests/group_tx_session_test.rs::s7_sigterm_rolls_back_participants` 的偶发失败（exit 0 而非 143，ISS49）根因裁定与修复形态。裁定依据（Plan @ `e1663c0` 当日逐行实读）：

- **候选 (a) 产品信号安装窗口——证据排除**：SIGINT/SIGTERM 信号源在打开阶段之前创建（`src/cli/mod.rs:834-836`，design D7 注释「一对持久信号源先于打开创建」），打开窗口由 :839-842 的专用 select 覆盖；信号源注册前到达的 SIGTERM 走默认处置——进程被杀死，shell 观察到 143（128+15），与断言一致，不可能产出观察到的 exit 0。观察到的 exit 0 只有在 handler 已安装（信号被记录而非致死）时可达。
- **候选 (b) 夹具同步缺口——成立**：主循环三处 `tokio::select!` 全部 `biased` 且信号分支在前（`src/cli/session.rs:312-319`、:369-376、:430-439）——信号通知已进入 tokio `Signal` 流时信号分支必胜。竞态窗口在通知到达机制的不对称：EOF 事件经无界 mpsc channel 的 waker 直接唤醒任务（`session.rs:36-49` 读线程 → channel），而 SIGTERM 经 signal-hook 自管道 → epoll → I/O driver → `Signal` 流 waker（`session.rs:84-96`，:110-119 `os_signal`），延迟到 runtime 下一次 reactor 轮询才可见。夹具 `kill()` 后立即 `drop(stdin)`（`tests/group_tx_session_test.rs:573-574`）——两个退出刺激同时在途、无顺序锚点，EOF waker 先于信号通知被处理时 Eof 分支胜出 → `rollback_at_exit` EOF 收尾（exit 0，`src/cli/mod.rs:1444` / `session.rs:602`）。产品侧无法锚定内核在途信号的通知顺序——任何产品侧「等一等再选」都是时序掩盖，不存在诚实的修复点。
- **修复形态（全局最优）**：测试侧确定性化——stdin 写端保持打开跨 `kill()` 与 `wait_cli`（子进程退出观察后再处置），SIGTERM 成为唯一退出触发；信号路径断裂时 `wait_cli` 60s deadline 超时 panic（:164-167）= 确定性 RED。不改断言面（143、两文件重开无写）。
- **被替代**：(i) sleep 加大窗口——掩盖不消除不确定性（禁止）；(ii) 产品侧重排（sigprocmask/signalfd/回滚后再查信号）——无法锚定内核在途顺序，且 MS58 已验收的 143/130 合同与信号优先 select 语义本就正确，改动即回退已验收行为；(iii) 只断言 stderr 文案区分路径——退出码才是合同判别面。
- **产品代码零改动**为本轮期望形态；MS58 Stable result（信号退出码 143/130、信号路径回滚）零回退。验证默认档受影响回归集 + s7 连续 10 次全绿判定（不稳定验证的计划判定方式条款，公共规则 › 验证），不跑全量（理由：单测试夹具确定性修复、产品零改动——ISS48 轮 D16 同型理由）。

## 风险与回滚

- 风险：恢复判定分支与既有中性化/redo 的交互（补提交的事务 `redo_from` 门控——准备记录被门控保住、位点先于准备，`lsn >= redo_from` 成立）；Review 时对照 S2 四窗断言。
- 风险：0A000 解除后 `cross_db_dml_test` 既有拒绝用例（S1 `attached_dml_in_active_tx_rejected_and_main_rolled_back`）按新语义重写——行为变更是本 change 需求本体（R3），用例更新在 Task Definition 显式登记。
- 回滚：Iteration 边界即回滚边界——000（网络两文件）、002（ISS48 测试期望同步）与协议域轮（001、003、004）互不依赖，任一轮 rework 不回滚他轮；WAL 新类型一旦有库文件写入即不可简单回退（版本门槛），001 之前的代码回滚安全，001 合入后回滚需按 R4 语义评估。

## 实现顺序及依赖原因

1. **Iteration 000（ISS 修复）**：独立网络域，零协议依赖，最小风险先行交付（排轮理由见 tasks.md）。
2. **Iteration 001（WAL 基础阶段）**：格式 + 恢复 + 门控 + 检查通道 + 协调者原语与协议级崩溃/取消矩阵——Split signal 的直接回答；不改任何单文件语句可观察行为（R12）。
3. **Iteration 002（ISS48 测试断言同步，增补轮）**：与协议域零耦合（纯测试期望同步、产品代码零改动），置于 003 之前——003 的验证含全量分批，过期断言必须先修复（M23 就地承载，2026-11-29 Plan Review 增补）。
4. **Iteration 003（多文件事务）**：依赖 001 的原语与记录面——0A000 解除、参与事务、COMMIT/ROLLBACK/收口接线、语句级端到端崩溃/取消。
5. **Iteration 004（调用方操作）**：依赖 003 的参与面与组提交——注册表、CALL 臂、工具集、提交归属与拒绝面。
