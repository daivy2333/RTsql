# Design — ms62-quiesced-backup-and-single-writer-guard

## 背景

两项独立能力 + 三项遗留收口：停写备份（I101 前半）与单写者守卫（MS62 Outcome 后半）验证面都在 SQL 层之下（真实文件、真实进程、并发）；打开时残缺/孤立 WAL 检测是备份可信的前提（runbook file-pair-backup-boundary 实测：孤立 98KB `.wal` 被静默忽略、未 checkpoint 态只拷 `.db` 静默不完整）。ISS44 已由 MS58 修复（验证收口）、F10 是 MS61 遗留文案族（代码对齐）。基点 master `fd6bb7b`，无旧库兼容负担（用户 2026-11-29）。

## 目标与非目标

目标：R1–R15（proposal；R14 为注记性条目）。非目标：proposal「明确不做」节；`serve` 运行期备份、在线备份（I102）、进程内多写者（I103）、行锁接线、v1 兼容面变化、auto-commit 路由 DML 附加目标的跨主句柄闸门面（D13 报告不并入）。

## 决定

### D1 配对身份锚 = v2 格式头的 32 字节盐

`src/storage/file_header.rs`：`FORMAT_VERSION` 1 → 2。v2 新库（明文与加密）创建时盐均写 32 字节随机值（`rand::rngs::OsRng`；加密库本就随机，明文库从恒零改为随机）；盐兼任文件族配对锚（pair id）。decode 规则版本化：v1 头维持「明文盐必须全零」（`ReservedNonZero` 既有面），v2 头取消该约束；`current()`/`current_encrypted()` 写 version 2。加密判定仍以 `FLAG_ENCRYPTED` 位为准，KDF 只对加密库消费盐——明文 v2 的随机盐不进入任何派生路径；`OpenSecret::Derived` 的盐比对只发生在加密分支（`file_storage.rs:567`），不受影响。

- 备选 1：header 扩展新字段（加长 header 或改 reserved 区语义）——改 `HEADER_SIZE` 动摇「页偏移 = HEADER_SIZE + N×page_size」全局面，改 reserved 区与加密 KDF 参数冲突；否。
- 备选 2：身份锚放 catalog meta 行——bootstrap 落盘时序与首次打开崩溃窗口会产生「身份帧已写、锚未持久」的假阳性孤立拒绝（调查记录见 Iteration 000 Cycle 文件 Investigation Facts）；否。
- 备选 3：不做配对锚、仅文档化孤立风险——I101 明确要求「打开时发现同基名孤立 WAL 报错，不静默忽略」，文档化不满足 requirement；否。

### D2 WAL 身份帧（新记录类型，非文件头）

`src/wal/`：新增 `WalRecordType::DbIdentity 0x0D`（载荷 = 32B 配对锚）。写入时机两处：`WalWriter::open` 发现 WAL 文件为空（len 0）时立即追加身份帧（v2 锚；v1 锚为 `None` 时写无载荷的兼容帧？——否：v1 不写帧，保持字节面不变）；`rewrite_truncate` 重写时在文件头部前置身份帧（现有实现把后缀移到偏移 0，头部前置不改变「内嵌 LSN 语义不变」契约，后缀帧字节原样保留）。读取侧：`WalReader` 遇身份帧跳过（不进 records 序列）；恢复与 `assert_no_pending_wal` 之前由打开路径统一校验（D4）。类型白名单与帧嗅探沿 GroupPrepare 0x0B/GroupDecision 0x0C 先例登记；加密库身份帧与普通帧同样密封（`SEALED_FRAME_MAGIC` 分派在类型嗅探之前，天然兼容）。

- 备选：WAL 文件固定头——动摇「LSN = 写入时文件偏移」与 `rewrite_truncate` 后缀搬移语义，读写两侧全部偏移推导要加基址；否。

### D3 位点记录携带配对锚

`src/wal/checkpoint.rs`：v2 明文位点 24B → 56B（前置 32B 锚）；v2 加密位点 sealed body 同步扩展（AAD 版本串升级，如 `rtsql.checkpoint.site.v2`）。读取沿用长度前缀容错（「16/24 字节旧位点仍可读」先例）：56/88B 按含锚解析，16/24B 按 v1 解析。位点写入点唯一（`write_checkpoint_site`），九步序不变。

### D4 打开路径配对校验与错误面

`src/database.rs::assemble`：构造 FileStorage 后、WAL 打开/恢复前统一校验（读写与只读同面）：

1. WAL 非空 → 首帧为身份帧且锚 ≠ 头盐 → 点名拒绝（错误含两个路径）；首帧非身份帧且库为 v2 → 视同孤立拒绝（v2 库的合法 WAL 恒以身份帧开头；v1 库跳过全部检查）。
2. 位点存在且含锚 ≠ 头盐 → 点名拒绝（v1 位点对 v1 库跳过；v1 位点对 v2 库 = 外来，拒绝）。
3. 残缺 WAL（R1）：现有 `read_all` 撕裂尾部显式失败面保留，错误消息补 WAL 路径点名；以刻画测试锁定。

错误映射为 `StorageError::WalError`（携路径文案）沿既有开库失败面（CLI 渲染 SQLSTATE 与退出码 3/5 既有矩阵），不新增 SQLSTATE 类别。WAL 空文件 + 无位点 = 合法新态。`:memory:` 与 ATTACH 附加库路径：内存库无文件无 WAL，天然跳过；附加库打开走同一 assemble，检查自动生效。

### D5 备份窗口与 `Database::backup_to`

`src/database.rs`：`pub async fn backup_to(&self, dest: &Path) -> Result<BackupSummary>`。序：

1. 守卫：`is_readonly()` / 内存模式 → 点名拒绝；`has_pending_groups()` → 点名拒绝（此时 checkpoint 会整体跳过截断，单拷 `.db` 不完整——proposal S9）；dest 已存在 → 点名拒绝（S10）。
2. 取 `write_gate`（D6）→ 取 `session_gate`（既有 `checkpoint_under_session_gate` 同一把）→ `quiesce_for_checkpoint`。
3. 既有九步（回收、窄化发布、`CheckpointManager::checkpoint`——含零工作守卫：干净库无截断也无脏页，副本同样完整）。
4. `tokio::fs::copy(self.path, dest)`（字节级拷贝，物理文件 = 头 + 页，无逻辑外字节）。
5. 停写窗口内取样逐表行数（`table_manager.catalog().scan_tables()` 枚举基表（kind=Table，视图不参与计数与比对）+ `SELECT COUNT(*)`，经既有执行通道——窗口内读语句不取任何闸门，天然可执行）填 `BackupSummary`。
6. `resume_after_checkpoint` + 释放两把闸门（`ResumeOnDrop` 先例：future 被丢弃时恢复刷盘循环，S4）。

并发语义：写语句在 `execute_stage_routed`/`execute_stage_in_tx_routed` 入口（计划分类后）取 `write_gate` → 备份持锁期间写语句在入口等待（S5，不产生脏页，副本无撕裂风险）；提交路径在 session_gate 等待（既有行为）；锁序 write_gate → session_gate 与语句路径（write_gate → commit 内 session_gate）一致，无死锁（S6）。读语句与只读打开不取写闸门，不受阻（S21）。

- 备选：仅持 session_gate + paused（不引入写闸门）——调查确认执行中语句的页写不受 session_gate 约束（`transaction/manager.rs:122` 只盖提交等待），窗口内 auto-commit DML 可先脏页后阻塞提交，缓冲池驱逐可把脏页写向 `.db`，与拷贝竞态产生撕裂副本，且该竞态不可确定性测试；否。

### D6 写闸门与分类谓词

`Database` 新字段 `write_gate: Arc<tokio::sync::Mutex<()>>`（克隆共享）。计划分类谓词从 `readonly_rejection`（`src/pipeline.rs:851`）的 15 写变体单源抽出（`Insert/Upsert/InsertSelect/Update/Delete/CreateTable/CreateTableAsSelect/CreateIndex/AlterTable/DropIndex/Truncate/CreateView/DropView/Call/DropTable`），`readonly_rejection` 改为消费同一谓词（25006 拒绝面逐字节不变）。获取点：`execute_stage_routed`（:472 主入口臂与 :707 routed DML 目标库守卫臂所在函数）与 `execute_stage_in_tx_routed`（:1443）在计划构造后、执行器创建前；预编译语句经 `execute_with_params`/`execute_in_tx_with_params` 汇入同两函数，自动覆盖。读游标 `prepare_cursor_plan`（:2032，:2096 为其只读守卫调用点）只产读计划，不取闸门。

### D7 CLI `rtsql backup` 装配

`src/cli/mod.rs` `Command::Backup { db, dest }` + 分派臂 + `lifecycle::backup_db`：`resolve_existing_db` 源 → `execute_command_inner`（读写打开 = advisory 独占锁；占用即 `DatabaseLocked` → exit 4，S8）→ `db.backup_to(dest)`（dest 裸名沿 `resolve_db_path` 落 `$RTSQL_HOME/db/`，含 `/` 直开；已存在拒绝）→ 验证段：`execute_command_inner_mode` 只读打开副本（`check_db` 同形态，缺 `.wal` 时 `assert_no_pending_wal` 直通）→ `check_integrity`（复用 `src/cli/lifecycle.rs:332` 渲染）+ 逐表 `SELECT COUNT(*)` 与 `BackupSummary` 比对 → 成功输出一行汇总（表数/行数/完整性），不一致退出非 0 并点名差异表。加密库钥穿线沿既有 `--key`/`--password-file`/`RTSQL_KEY` 通道（S7）。

### D8 单写者守卫：复现优先，形态预裁定为排队 + 预算

> **修订注记（2026-11-30，Iteration 004 / Cycle 002-rework 阻塞裁定）**：本决定确定的守卫形态「排队 + 既有锁等待预算 → 点名错误」不变；持有结构经 D15 精化为持有类别语义——显式事务首写**登记持有 = 独占类**（本决定原意的持至终结互斥不变），auto-commit 叶**语句级持有 = 共享类**（语句之间不互斥、对独占持有与备份窗口排队/超时，本决定未排查到的进程内协议交互面修正）。裁定理由与被替代方案见 D15。

Iteration 002 复现先行（T8）：观测测试锁定同句柄并发 `begin()` + 同行写的当前行为（代码调查预期：`TransactionManager::begin` 无闸门、commit 无首提交者胜出检测——双方成功、后提交者胜、先提交者更新静默丢失；以实际运行为准）。守卫落地（T9）形态预裁定：**排队**——第二个写事务的第一个写语句在写闸门排队（复用 D6 闸门，显式事务首个写语句持有闸门至 commit/rollback；auto-commit DML 每语句即完整事务，语义同型），等待沿用既有锁等待预算（`--busy-timeout`/`RTSQL_BUSY_TIMEOUT`/lib 通道，默认 5000ms），超时 `DatabaseLocked` 族点名错误（与跨进程占用同一合同）。理由：拒绝形态会把「两个会话同一句柄」的既有嵌入用法变成硬错误，且排队与产品既有 busy-timeout 语义同源；行级锁（`RowLockTable`）接线属 I103 非目标。复现推翻预裁定时（S20 分支）：守卫不落地，合同记录于 Act Response 与 README，Acceptance 以「确定结论」为判据。`RowLockTable` 处置（R10）：保持不接线、归 I103，design 记录即处置，不改代码。若复现表明需要超出「排队 vs 拒绝」的独立语义裁定（Split signals），在 Iteration 002 的 Act Response/Review 中写明拆出建议，回报调度器。

### D9 F10：write_target_refs 透过顶层 EXPLAIN

`src/pipeline.rs::register_table`（:4569）：`write_target_refs` 匹配顶层 `Statement::Explain { statement, .. }` 时改判内层语句（INSERT → 1；UPDATE/DELETE/CreateIndex/AlterTable/Truncate → MAX；其余 → 0）。效果：`EXPLAIN <写语句>` 抽取出的写目标 ref 不再被读源虚拟注册拦截 → 系统名写目标落既有 `get_table` 42P01 面，与未包裹逐字节同面（S23）；写目标为真实表时注册成功 → `build_plan` Explain 臂 0A000 守卫不变。`EXPLAIN CREATE TABLE __tables`：`extract_all_table_names` 对非 CTAS CreateTable 产空 refs → 守卫先于 MS61 保留名守卫，维持 0A000；与未包裹（保留名守卫文案）分属两层，记录差异不扩展对齐——对齐它需要把内层语句完整计划提前到 EXPLAIN 守卫之前，波及全部非 SELECT 包裹形态的错误优先序，与一个 Minor finding 的体量不成比例（MS61 Review F10 处置同判）。

### D10 ISS44：零代码修复，验证收口

代码事实：MS58 T1（`0887ee3`）已删除 `src/profiling.rs` 与全部调用点，`RTSQL_PROFILING` 在 src 无任何读取点（grep 证据见 Iteration 003 Cycle 文件）；两份翻转测试在位。本轮执行：受影响批（两测试文件）+ 一次真实 CLI 探针（S22 两态对比），闭环依据（修复提交、测试、探针结果）写入 Act Response；ISS44 条目状态翻转由调度器按「登记 → 处置」流程交 experience-recorder，不由本 change 改写条目。两份 openspec 规格已随 init 升级退出工作区，闭环不涉及规格改写。

### D11 验证分级

- 各 Iteration：受影响回归集（新增/修改测试 + 改动模块共享单测目标 + 经改动模块真实入口的 e2e）。
- 收尾（Iteration 004）按全量档执行 M19 分批：改动触及跨模块公共面（`.db` 格式头 v2、WAL 帧序列、位点格式、打开路径——数据格式与生命周期原语）+ 到达里程碑门槛，两类预算情形同时成立（公共规则 › 验证）；配方沿 `.agents/runbooks/m19-batched-full-regression.md`（等分批次规则、`--test-threads=1`、`--lib --bins` 单独批、单步管道读计数、覆盖对账）。并发类验证（S5/S6/S19）属时序敏感：测试内置固定重复次数取结果的判定方式写在通过条件中，属计划声明的允许重复形态。

### D12 风险与回滚

- 格式 v2 使 MS62 后创建的库不能被 MS62 前二进制打开（NewerVersion 拒绝）——单向前滚，无在用库（用户 2026-11-29），接受并写入 README 兼容注记。
- WAL 身份帧扩大 WAL 字节面：恢复、组协议、密封帧、位点过滤四处消费面在受影响回归集中逐面锁定；`rewrite_truncate` 头部前置改变空 WAL 初态字节——checkpoint 测试断言按新字节面更新（Plan 预先声明，属计划内测试更新非实现偏离）。
- 写闸门引入新的等待点：CALL 操作、显式事务、预编译语句全部汇入两入口，受影响批覆盖；锁序单一（write_gate → session_gate），无反向获取点（backup_to 是唯一同时持两把的路径且顺序一致）。
- 回滚：整个 change 在独立分支，主分支基点不动；格式 v2 无存量数据（无在用库），revert 即完全回滚。

### D13 ISS58：`write_row` 参与库写闸门（与路由参与闸门同型）+ CALL 放弃自愈触发点

> **修订注记（2026-11-30，D15 裁定）**：参与闸门登记持有为**独占类**（持至终结的互斥本意不变，D15 类别分派）；释放面由四族终结路径扩为五族——组取消 unwind（`PreparePhaseGuard::drop → unwind_members → abort_member`）为 002 漏列的终结路径，其释放补全归 D15/R5。

`OperationContext::write_row`（`src/pipeline.rs:2885` 起）附加目标分支（现 :2925-2938：`open_or_reuse_participant` 开参与事务 + auto-commit 语境 `arm_participant_guard` 记账守卫）补参与库写闸门机制点，形态与 `execute_stage_in_tx_routed_gated` 附加写目标点（:1546-1548）逐项同型：`participant_db.acquire_write_gate()` 预算等待（`lock_wait_budget`；超预算 `DatabaseLocked` 族点名）→ `participant_db.register_tx_write_gate(participant_tx_id, guard)` 按参与事务 id 登记 → `tx_write_gate_held` 防重入（同事务后续 write_row 或路由写语句命中即直进——显式事务内 CALL 与路由语句共享参与事务 id，键 = 主事务 id，天然互认）→ 持至事务终结。主库分支（`Arc::ptr_eq` 命中）零改动——CALL 语句已在叶入口（:504-505）持主库闸门，主库 write_row 写路径被其覆盖。锁序沿「自身主库闸门 → 参与库闸门」既有全局单向序，无反向获取点。

释放面复用 002 四族终结路径，零新增释放机制：①组提交（`commit_dispatch` :1139 `release_tx_write_guards_for` roster 遍历——CALL 参与事务经 `open_or_reuse_participant` 已登记 roster）；②组回滚（:1388 同构）；③放弃回收（auto-commit CALL 守卫析构登记参与事务 id → 参与库 `reclaim_implicit_tx` 的 F1 释放点覆盖）；④注册表随 Database 实例析构。**第二缺口（本轮调查发现，随本决定补齐）**：③的回收触发点在 CALL-only 重复路径不可达——回收触发点清单（CALL 臂 :651 只及主库、DML 臂 :754 及目标库、checkpoint/backup/auto-checkpoint 及自身实例）中无「CALL 参与路径触发参与库回收」点；闸门落地后若 CALL 于行中放弃，参与库闸门残留且后续同文件 CALL 全部预算超时，直至某个路由 DML/checkpoint/backup 触及该附加文件才自愈。补齐：write_row 参与路径在参与闸门获取前对参与库执行既有 `reclaim_abandoned_implicit_transactions`（镜像 DML 臂 :754「回收先于本语句写」纪律；空登记零成本直通）——闸门获取点纪律的一部分，不改 CALL begin/commit/守卫武装生命周期语义。

- 备选 1：write_row 语句级作用域持闸门（每行获取/释放）——两次 write_row 之间参与库闸门空窗，同文件其他主句柄写者可插入 CALL 行间（CALL 参与事务全程未提交），单写者不变量出现行间缺口；且与 ISS58 处置口径「同型——登记持至事务终结」不符；否。
- 备选 2：CALL 臂统一对 route_dbs 逐库回收——触及 CALL 编排臂生命周期结构（超出闸门获取点边界，本 change Stop 条件排除）；write_row 参与路径就地触发更局部且与 :754 同构；否。
- 备选 3：不做（ISS58 保持 open）——用户 goal「遗留的几个问题全部在这轮工作进行解决」+ 条目处置 scheduled 指向本 change；否。

**报告不并入（D13 边界）**：auto-commit 路由 DML 写附加目标不经目标库闸门（闸门获取点仅 :505 主库叶、:1519 主库显式叶、:1547 参与库显式叶三处）——同一「写附加文件不取该文件闸门」缺口，但仅在 lib 多主句柄共享附加 `Arc<Database>` 的构造下可达（同句柄全部语句经主库闸门串行；CLI/serve 单句柄单进程，CALL 注册表为空）。超出 ISS58 登记面（CALL/write_row）与本轮 goal 遗留清单，作为 Issue 候选在 Iteration 005 交付中报告，是否增补归用户/调度器裁定；本 Iteration 的互斥验收对「取闸门的路由写者」（显式事务参与路径）成立。

### D14 ISS59：auto-commit 路由 DML 附加目标写闸门（语句级作用域，与叶纪律同源）

> **修订注记（2026-11-30，D15 裁定）**：语句级作用域不变；作用域持有为**共享类**（D15）——对登记独占持有（显式事务参与闸门、CALL 参与闸门）仍排队/超时（A22/A23 面逐点成立），auto-commit 语句之间共享（恢复该面进程内既有多写者形状，同 D15 主库叶裁定）。

D13 报告面已登记为 ISS59（2026-11-30，处置 scheduled → 本 change 增补 Iteration 006）。修复点：auto-commit 叶 `execute_stage_routed_gated`（`src/pipeline.rs:480`）的 DML 臂（Insert/Upsert/Update/Delete 匹配头，现 :730 起；InsertSelect :604 归一后以 `WriteGatePolicy::Held` 递归恰一次进入本臂）在 `routed_db`（:746）取 `target_db`、只读拒绝（:749）与既有回收触发点（:754）之后、`begin`（:763）之前补目标库写闸门获取点：`Arc::ptr_eq(target_db, database)` 命中（主库目标）零改动；附加目标 `target_db.acquire_write_gate().await?` 预算等待（目标库自身 `lock_wait_budget`；超预算 `DatabaseLocked` 族点名经既有语句错误漏斗），guard 为 DML 臂局部绑定持至本语句事务终结——臂内全部终结路径（成功 `target_db.commit` :831 → `commit_dispatch`；执行错误 abort :819；执行器构造失败 abort :788）完成后随臂作用域释放；abort 失败残留事务由既有登记→回收路径处理，闸门无残留。主库目标零改动是行为契约的一部分：主库闸门已由叶 :504-505 持有，无条件获取将与非重入 Mutex 自锁（主库 auto-commit DML 既有回归集锁定该契约）。

**形态裁定与 002/005 的差异（goal 派发全局最优条款记录）**：不进持有注册表、不做 `tx_write_gate_held` 防重入。理由：注册表服务「跨语句存续的事务」（显式事务 :1519-1520、CALL 参与事务 :2947-2949——事务跨语句才需要按 tx id 登记并在终结路径遍历释放）；本路径 auto-commit 事务生灭于单语句内，「持至终结」由语句级作用域直接达成——互斥窗口 = 事务全程、终结即释放、放弃零残留，可观察行为与登记形态逐点等价。登记形态反而要求在两条 `transaction_manager.abort` 直连路径（:788/:819，不经 `Database::rollback` 的释放单点 :1381）新增显式释放调用，漏一即残闸至实例析构。防重入不需要：单语句至多一次进入 DML 臂（InsertSelect 归一递归唯一），附加目标闸门为本语句首次获取。回收次序核验（任务裁定要求）：DML 臂 :754 回收先于新闸门获取——被放弃的上一条隐式语句残留（含 005 CALL 放弃经 F1 `reclaim_implicit_tx` 释放的参与闸门残闸）在本语句排队前自愈，不自锁不可达；空登记 drain 空零成本直通。锁序「自身主库闸门 → 参与库闸门」全局单向不变（叶先取主库、臂后取附加）。

- 备选 1：照搬 002/005 持有注册表登记形态（按臂内 tx id 登记 + 终结释放）——见上：abort 直连路径需新增释放点、漏一即永久残闸，可观察行为无增益；否。
- 备选 2：叶入口 :504 处按 `dml_write_target` 解析附加目标取闸门——回收点 :754 在臂内，叶取闸门将先于回收排队（自愈序倒置，「残闸后排队不自锁」缺口复现）；且 Held 递归需同步防重入、搅动 CTAS/DDL 附加目标拒绝面；否。
- 备选 3：不做（ISS59 保持 open）——用户 goal「遗留的几个问题全部在这轮工作进行解决」+ 条目处置 scheduled 指向本 change；否。

### D15 写闸门持有类别精化（Iteration 004 / Cycle 002-rework 阻塞裁定）：Mutex → RwLock 双类持有 + 组取消 unwind 释放补全

**裁定来源**：002-rework 全量续跑 4 处确定性失败（B04/B07/B14，各三轮同签名，父 Cycle Act Response 在案）——002 落地的写闸门语句级互斥 × master 既有进程内并发协议冲突。Plan 逐流独立核验（四流机制见后继 Cycle Investigation Facts）后按 goal 全局最优条款裁定；Split signals 预警的本情形经判据两侧论证**非用户级分叉**（两侧可兼得，论证见下）。

**逐流机制（当前代码实测）**：

1. `ddl_layout_publication_test` flow1（:687 夹具 panic）/flow2（:522）：语句类别 = auto-commit DDL（叶 :504-505 语句级持闸至语句结束）。停锚夹具令先发 DROP 停于提交窗口（闸门随语句滞留）→ 后发 DDL 在叶获取点预算超时 `DatabaseLocked` → MS40 窄化等待锚与 ISS29 在途令牌拒绝面不可达。MS40 协议（窄化等待 + ISS29 拒绝）本身就是 DDL 面的协调机制，写闸门不得在此面先行拦截。
2. `group_commit_protocol_test::s5_cancel_before_decision`（:568）：成员显式事务经 in-tx 叶（:1543-1544）登记闸门；决议前取消走 `PreparePhaseGuard::drop → unwind_members → abort_member → transaction_manager.abort_by_id` 直连——释放点全集（commit_dispatch :1139、rollback :1388、reclaim_implicit_tx :1260〔仅隐式登记簿〕、注册表随实例析构）未覆盖该终结路径 → 参与库登记 guard 泄漏、写闸门滞锁 → 后续参与者 auto-commit INSERT 预算超时。机制为**终结释放纪律缺口**（非语句并发冲突）。
3. `statement_cancellation_test::concurrent_statement_does_not_abort_other_statement_tx`（:320）：语句类别 = 两条 auto-commit DML 同句柄并发（克隆 `Arc<Database>`，「多连接共享一个 `Arc<Database>`」服务器同形）。A 持语句级闸门执行中 → B 叶获取点排队至 A 提交释放 → B 完成时 A 已出活跃集 → 断言失败。`ImplicitTxGuard` 仅放弃时登记（drop-armed，database.rs:405-413）→ B 的回收不触及执行中 A——失败纯由串行化改变交错，非回收误伤。

**决定（双件套，缺一不成立）**：

- **R4 闸门持有类别精化**：`write_gate` 原语 `tokio::sync::Mutex<()>` → `tokio::sync::RwLock<()>`（同 tokio "sync" feature 在位，零新增依赖），按持有类别分派：
  - **独占类（write）**：备份窗口（`backup_to` 全程持锁——S5 排他与 S6 排序语义不变）；一切**登记持有**（显式事务首写 :1543、显式事务路由参与 :1571、CALL `write_row` 参与 :2972——持至终结的互斥不变，T8/A12/A19-A21 面）。
  - **共享类（read）**：**语句级持有**（auto-commit 叶 :505 写形状语句、auto-commit 路由 DML 目标 :780——持至语句结束的作用域不变）。语句之间不互斥（恢复 MS33/34 并发语句形状与 MS40 DDL 协议可达性），对独占持有与备份窗口仍排队/超时（A12/A22 面、S5/S6 面逐点不变）。
  - 公平性依赖：tokio `RwLock` 写优先（待决 write 阻塞新 read）——S5/S6 的固定 20 轮循环即时 policing，语义不符即失败暴露（失败处理纪律兜底）。`Some(0)` 即时判定语义对两类同等成立。
- **R5 组取消 unwind 释放补全**：`abort_member`（`src/transaction/group.rs:145-165`）在 `abort_by_id` 前补 `member.db.release_tx_write_gate(member.tx_id)`——镜像 reclaim 纪律（database.rs:1255-1260「释放先于中止、幂等」）；`Database::rollback` 组分流已先释放（:1388），幂等无害。零新增释放机制，属 002 终结释放纪律对漏列终结路径的补全；unwind 编排（spawn/时序/清册）与 `abort_by_id` 语义零改动。

**判据两侧论证（裁定有效性）**：

- 守卫危害侧（必须保持）：T8 显式事务对 = 独占×独占，排队互斥零丢失更新不变（`second_write_tx_times_out_to_database_locked` / `second_write_tx_queues_until_first_commits` / `concurrent_begin_write_observation` 期望 GREEN 文本零改）；A12 auto-commit×显式事务 = 共享×独占，排队/点名不变（`auto_commit_write_times_out_while_tx_holds_gate`）；A19–A24 附加库两族不变（参与登记独占 vs 语句共享的互斥关系与改前逐点等价）；S5/S6 备份窗口独占与排序不变。零丢失更新危害面全部保持。
- 既有协议侧（必须恢复）：四协议测试**文本零改动**转 GREEN——flow1/2/4 由共享类恢复可达性，flow3 由 R5 恢复会话可用性；合同本体零放弃，机制更新全部在 `src/` 侧。
- 两侧同时满足 → 本裁定属 goal 范围内方案选择（MS62 条目 Outcome「守卫形态由复现结果决定」+ Split signals 预警授权），不构成用户级分叉。

**被替代方案（全局最优记录）**：

- 备选 1（闸门范围收窄至显式写事务首写、auto-commit 不取闸门，dispatch 候选 (a)）：直接推翻 A12 接受面（`auto_commit_write_times_out_while_tx_holds_gate` 契约 auto-commit 对显式事务登记持有排队/点名）与 S5/S6（备份窗口排他、在途 DML 排序——执行期脏页逃逸窗口）；否。
- 备选 2（auto-commit/DDL 臂豁免，dispatch 候选 (b)）：仅修复 DDL×DDL 面，flow4（DML×DML）不触及；DDL 豁免使备份窗口内 DDL 可脏页（S5 合同覆盖面收窄）且 DDL 对显式事务登记持有不再互斥（新语义变更）；否。
- 备选 3（获取点后移/条件化，dispatch 候选 (c)）：后移至提交段使执行期脏页逃逸备份窗口（D5 备选分析已否同型）；条件化需持有者可见性，Mutex 无此能力且引入第二协调机制违背单一原语；否。
- 备选 4（接受全局串行 + 适配四协议测试）：把 MS40/MS60/MS33 里程碑合同语义改写回写进既有测试面，超出 goal「别的要求不变」范围；act 已按 RED 即适配条款 (c) 正确拒绝该方向；否。
- 备选 5（拆出至 002/005/006 已 accepted 轮归属）：三轮重开代价最大，且与用户「遗留的几个问题全部在这轮工作进行解决」直接相悖；否。

**风险**：共享类语句并发写共享缓冲池/WAL——master 既已支持的进程内形状（MS33/34 前提在案），非新并发面；RwLock 双 guard 类型迁移的 API 形态非实质（双方法或类别参数由 act 择一记录）；`tx_write_gate_held` 防重入、InsertSelect `Held` 递归策略、`ptr_eq` 主库回落分支（S25e 契约）零改动。

## 实现顺序

Iteration 000（配对身份 + 打开检测）→ 001（备份：D5–D7，验证打开副本依赖 000 的打开语义）→ 002（单写者：D8，复用 D6 写闸门）→ 003（遗留收口：D9/D10，独立）→ 005（ISS58 增补轮：D13，依赖 002 闸门基建与释放面）→ 006（ISS59 增补轮：D14，依赖 002 闸门基建，005 交付面为互斥对象与测试基线）→ 004（收尾全量）。000/001 有依赖（打开路径字节面）；002 依赖 001 的写闸门基建；003 独立可并行但按序执行；005 依赖 002 的闸门/注册表/回收释放面；006 依赖 002 的闸门原语（只消费）并复用 005 的共享附加 Arc 测试先例；004 最后。
