# Iteration 002 / Cycle 000: 单写者守卫复现与形态裁定

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T8, T9
- Inherited scope: MS62 R9/R10（proposal › 单写者节）与 design D8、D11 相关面。Iteration 001 已交付并可直接复用的基建：进程内写闸门 `Database::write_gate: Arc<tokio::sync::Mutex<()>>`（database.rs:352 起字段，assemble 唯一构造点）、`WriteGatePolicy::{Acquire, Held}` 两叶获取纪律（写形状在 `readonly_rejection` 消费点之后取闸门，InsertSelect 递归 `Held` 防重入，读计划不取）、`StorageError::DatabaseLocked` 错误族（storage/error.rs:13，Display `database is locked: {0}`）、busy-timeout 预算通道（`--busy-timeout`/`RTSQL_BUSY_TIMEOUT`/`Database::open_with_lock_wait`，`None` → 5000ms 默认）。Iteration 000 打开语义（配对校验、身份帧）与本 Iteration 无交集但受影响批一并回归。
- Excluded scope: 行级锁接线（`RowLockTable` 归 I103，design D8 已记录即处置，不改代码）；进程内多写者的其他形态（I103）；跨进程多写；`serve` 行为变化；「排队 vs 拒绝」之外的独立语义形态（条目 Split signals——出现时 Act 写拆出建议交调度器，不自行实施）；ISS44/F10（Iteration 003）；收尾全量（Iteration 004）。

**Objective**

同一库句柄上并发写事务得到确定合同，二选一并经测试锁定：

- **Branch A（守卫落地，D8 预裁定形态）**：T8 复现锁定当前「无守卫」行为（并发 begin 无闸门、commit 无首提交者胜出检测——双方成功、后提交者胜、先提交者更新静默丢失，以实际运行为准）；T9 落地守卫——显式写事务首个写语句持写闸门至事务终结（commit/rollback），第二个写事务的第一个写语句在写闸门排队，等待沿用既有锁等待预算，预算内前者提交后它继续（排队，S19 正面），超时点名 `DatabaseLocked` 族错误；RED→GREEN 测试锁定。
- **Branch B（复现推翻预裁定，S20 分支）**：复现实测表明并发写事务已有确定且安全的结论（守卫不必要），守卫不落地；T8 观测测试本身即交付物，合同（实测行为及其边界）写入 Act Response 与 README 双语。

无论 Branch A/B，`RowLockTable` 处置以 design D8 记录为准（R10——本 Review 核对，无行为测试）；README 双语随最终形态更新（两分支都需要落一段单写者/并发写合同文案）。

**Investigation Facts**

- Starting point: 分支 HEAD = `86b4a52`（Iteration 001 accepted——本提交内 Plan Review 结论；最终 Act Response 的改动与验证结论见该 Cycle › Act Response，覆盖 lib 565/0/1、受影响批 9 目标 78/0、CLI 真实子进程 6/6、no-crypto 零警告，产生后工作区未变化，直接沿用）。001 交付的写闸门语义：写形状语句（15 变体单源 `write_plan_kind`）在两叶入口取 `write_gate` 持至该语句完成；本 Iteration 在其上把「显式事务的写语句」改为持至事务终结，并把取闸门等待改为预算内等待。
- Current-State Evidence（本 Iteration 新涉及代码，HEAD=`86b4a52` 当次读取实测）：

  1. **begin/commit 路径（T8 复现对象）**：
     - `Database::begin`（database.rs:1072）→ `TransactionManager::begin`（src/transaction/manager.rs:88）：分配 tx_id → 追加 `BeginTxn` → 快照 → 入活跃集。**无任何闸门**、无并发写事务互斥。
     - 显式事务写语句：`Database::execute_in_tx`（database.rs:1390）→ `pipeline::execute_in_tx` → `execute_stage_in_tx` → `execute_stage_in_tx_routed`（pipeline.rs）——写形状计划在叶入口取 `write_gate`（001 交付，**语句作用域**，语句返回即释放）。
     - `Database::commit`（database.rs:1086）→ `commit_dispatch`（:1110）：参与注册表空 → `TransactionManager::commit`（manager.rs:113；session_gate 仅盖提交等待 :122；随后 `commit_mark_versions` 标 committed、出活跃集）——**无首提交者胜出/写写冲突检测**；非空 → `commit_with_participants`（:1128）组提交。
     - `Database::rollback`（database.rs:1347）：参与者先 `abort_member`、主库 `transaction_manager.abort` 收尾。
     - `Database` 是 `Clone`（子系统全 `Arc` 共享，`transaction_manager: Arc<TransactionManager>` :283、`write_gate` 克隆共享同一 `Arc`）——「同一库句柄并发」= 同一次 open 的多个克隆。
  2. **T8 复现的确定性序（无时序断言）**：tx1 begin → tx2 begin → tx1 `UPDATE t SET n = n + 10`（await 完成）→ tx2 同语句（await——语句经 001 语句闸门串行执行，但读走各自 begin 快照，读到 n=0）→ commit tx1 → commit tx2。预期当前行为：两个 begin 立即成功、两条 UPDATE 都成功、两个 commit 都成功、终值为单次增量（10）——tx1 的更新被 tx2 的同值版本覆盖而静默丢失。以实际运行为准；若实测与此不符（如已有冲突检测），即 Branch B 触发条件。
  3. **预算通道（T9 等待预算）**：`lock_wait: Option<Duration>` 当前只在打开时消费（`open_internal` → `construct_file_storage`，database.rs:659/:669），**`Database` 未保存该参数**——T9 需在打开时把预算存入新字段（打开家族全部构造臂同链装配，`write_gate` 字段同点先例）。语义沿既有通道：`None` → `DEFAULT_LOCK_WAIT` 5000ms（file_storage.rs:108）；`Some(0)` = 不额外等待（in-process 闸门即 `try_lock` 一次失败即超时；8ms 可见性下限是文件锁轮询细节，不适用进程内通知型 Mutex）；CLI `--busy-timeout`（毫秒，默认 5000，cli/mod.rs:124）/ `RTSQL_BUSY_TIMEOUT`（:392-397）→ `lock_wait` 既有穿线自动覆盖。
  4. **错误面（T9 超时合同）**：`StorageError::DatabaseLocked(String)`（storage/error.rs:13）。执行中 StorageError → SqlError 经 `executor_creation_error`（pipeline.rs:2087：裸文案、sqlstate None，53200 除外）→ CLI 语句错误面 `ExitStatus::Sql` → **exit 3**；打开期 DatabaseLocked → `open_error_status`（cli/mod.rs:942）→ `ExitStatus::Locked` → exit 4。**裁定（错误语义，非 TBD）**：T9 超时经既有语句错误漏斗以 `DatabaseLocked` 族文案点名（lib 面 `execute_in_tx`/写语句返回含 `database is locked: <点名义>` 的 SqlError；CLI 语句面 exit 3——退出码矩阵零新增类别，exit 4 保持打开期/会话获取语义）。理由：D8「与跨进程占用同一合同」指错误族与预算语义同源，而 exit 4 的现行权威面是打开期独占锁；在语句面另开 exit 4 需要新的分类通道，违反 001 已锁定的「退出码矩阵不新增类别」不变量。
  5. **守卫持有与释放点（T9 Branch A 机制落点，持有/释放纪律为实质合同，具体结构为非实质实现）**：
     - 持有：显式事务首个写形状语句（`execute_stage_in_tx_routed_gated` 叶，`Acquire` 路径）取得闸门 guard 后登记进按 tx_id 索引的会话注册表（结构先例：`in_tx_participants: Arc<Mutex<HashMap<u64, Vec<InTxParticipant>>>>`，database.rs 字段区）——后续同事务写语句命中注册表即直接进入（`Held` 同型防重入）；InsertSelect 递归已 `Held` 不重取，天然兼容。auto-commit 叶（`execute_stage_routed_gated`）每语句即完整事务：取闸门（预算等待）持至语句完成——语义同型，不登记。
     - 等待：两叶取闸门改预算内等待（`tokio::time::timeout(budget, write_gate.lock())`）；超时 → `DatabaseLocked` 族点名（Investigation Facts 4 的裁定面）。无竞争路径行为不变（timeout 包裹无竞争锁即时返回，25006 拒绝面在取闸门之前不变）。
     - 释放：`commit_dispatch` 单文件臂与 `commit_with_participants`（roster 全员——主库与各参与库各自持自己的闸门注册表，按各自 tx id 释放）、`rollback`（含参与者中止路径）——成功与失败路径都必须释放（guard drop 语义）。组提交的参与者写语句在参与库叶入口取参与库闸门并登记进参与库注册表——组路径释放覆盖全员。
  6. **`RowLockTable`（R10）**：src/transaction/row_lock.rs:10，仅 transaction/mod.rs:36 导出，src/ 内无生产调用点（当次 grep 实测）。处置 = design D8 记录（保持不接线、归 I103），不改代码，无行为测试。
  7. **受影响既有目标（当次在档）**：`tests/explicit_tx_test.rs`、`tests/tx_statement_test.rs`、`tests/concurrent_test.rs`、`tests/caller_operation_tx_test.rs`、`tests/prepared_statement_test.rs`、`tests/group_tx_session_test.rs`、`tests/dml_tx_id_test.rs`——显式事务/预编译/CALL/组提交写面全部汇入两叶；001 的 `tests/backup_test.rs`（S5/S6 闸门竞争场景）与 `tests/readonly_session_test.rs`（25006 面在取闸门点之前）同批回归。CALL 显式事务臂（pipeline.rs execute_stage_in_tx CALL 编排臂）经叶入口自动参与守卫纪律（CALL 为写形状、内部 `write_row` 直达执行器不回两叶——001 已核实的无重入面）。
  8. **001 场景与预算的交互**：001 的 S5/S6 测试在默认 5s 预算下运行（整文件 9.34s 含 4×20 重复，单窗口远小于预算），守卫引入预算等待后不受影响；backup 持闸门期间显式写事务将按预算排队或超时——与「与跨进程占用同一合同」一致（design D11 并发判定形态已声明）。

- Code and Critical Path:
  - `src/database.rs`：新字段（打开预算，构造臂同链装配）+ Branch A 新字段（写闸门持有注册表，Arc 克隆共享）+ `commit`/`commit_dispatch`/`commit_with_participants`/`rollback` 释放点。
  - `src/pipeline.rs`：两叶取闸门改预算等待；显式事务叶首写登记持有（Branch A）。
  - `tests/single_writer_guard_test.rs`（新，RTM R9 先行测试落点）：T8 观测测试 + Branch A 守卫 RED→GREEN 测试或 Branch B 合同锁定。
  - `README.md`/`README.zh-CN.md`：单写者合同段（形态随 Branch A/B 定）。

**Task Definitions**

### T8: 单写者复现（观测先行）——同句柄并发 begin + 同行写当前行为锁定

- Requirement/Scenario: R9 复现半；S20 判据输入。
- Depends on: None（001 写闸门已稳定，观测在 HEAD=`86b4a52` 现状上运行）。
- Targets: `tests/single_writer_guard_test.rs::concurrent_begin_write_observation`（新）。
- Current behavior: 同句柄并发显式写事务无任何互斥与冲突检测（Investigation Facts 1/2：begin 无闸门、语句闸门仅语句作用域、commit 无首提交者胜出）——后提交者胜、先提交者更新静默丢失，该行为无测试锁定。
- Required behavior: 观测测试按 Investigation Facts 2 的确定性序锁定当前行为：两个 begin 立即成功、两条同行 UPDATE 都成功、两个 commit 都成功、终值 = 后提交者写入（先提交者更新丢失）。断言以实际运行为准——若实测与 D8 预期不符（已有冲突检测/报错/串行化），测试改为锁定实测行为并在 Act Response 记录 Branch B 触发依据。
- Preserve: 测试只用公共 lib 入口（`Database::begin`/`execute_in_tx`/`commit`）；不修改任何 src/ 文件（本 task 纯观测）；夹具纪律沿 `backup_test.rs`（`close_and_release`、临时目录）。
- Forbidden: 不在本 task 预写守卫行为断言；不引入时序敏感断言（序为确定性 await 链）；不触碰 `RowLockTable`。
- First test: `cargo test --test single_writer_guard_test -- --test-threads=1` → `concurrent_begin_write_observation` 建立后首跑即锁定实测行为（观测测试的「先行」= 以首跑实际结果为锁定对象，属公共规则›验证 的变更前合法观察，非 RED/GREEN 形态）。
- GREEN condition: 测试稳定锁定实测行为（确定性序，首跑即过；若首跑与预期不符，以实测为准修正断言并记录——修正后稳定通过）。
- Verification: 同命令串行；结果与 D8 预期的符合/偏离结论写入 Act Response（Branch 判定依据）。
- Stop when: 实测行为既不符合 D8 预期也不构成「确定且安全的结论」（如出现非确定结果：同一序多次运行终值不同、commit 一成一败无解释、或观测到排队/拒绝语义）→ 按条目 Split signals 在 Act Response 写拆出建议交调度器，不自行裁定语义。

### T9: 守卫形态落地（Branch A）或合同确立（Branch B）

- Requirement/Scenario: R9 形态半 + R10 处置核对；S19（Branch A）/S20（Branch B）。
- Depends on: T8（Branch 判定与守卫必要性由 T8 复现结果决定）。
- Targets（Branch A）: `src/database.rs::Database`（打开预算新字段 + 写闸门持有注册表新字段 + `commit_dispatch`/`commit_with_participants`/`rollback` 释放点）、`src/pipeline.rs` 两叶闸门获取（预算等待 + 显式事务叶首写登记持有）、`README.md`/`README.zh-CN.md` 单写者合同段、`tests/single_writer_guard_test.rs` 守卫测试组。
- Targets（Branch B）: 仅 `tests/single_writer_guard_test.rs`（观测合同组补全）+ `README.md`/`README.zh-CN.md` 合同段；src/ 零修改。
- Current behavior: T8 锁定的实测现状（Branch A 预期 = 无守卫丢失更新形态；Branch B = 实测已确定安全）。
- Required behavior（Branch A，D8 预裁定形态）:
  1. 显式事务首个写形状语句取得 `write_gate` 并持至事务终结（commit/rollback 完成时释放，成功与失败路径同施）；同事务后续写语句复用持有不重取（防重入，`Held` 同型）；auto-commit 写语句每语句即完整事务，取闸门持至语句完成（语义同型）。
  2. 第二个写事务的第一个写语句在写闸门排队：预算内等待者在前者 commit/rollback 后继续执行（排队形态，S19 正面——先提交者的更新不再被覆盖，两事务效果按序全量落地）；超预算 → `DatabaseLocked` 族点名错误（Investigation Facts 4 裁定的错误面：lib SqlError 文案 `database is locked: <点名义>`、CLI 语句面 exit 3、退出码矩阵零新增）。
  3. 等待预算 = 打开时 `lock_wait` 存入新字段（`None` → 5000ms、`Some(0)` → 即时判定），沿既有 `--busy-timeout`/`RTSQL_BUSY_TIMEOUT` 通道自动覆盖 CLI。
  4. 无竞争与只读路径行为不变：25006 拒绝面（取闸门前）、读语句、`prepare_cursor_plan`、backup 窗口语义（S5/S6）、组提交面（成员各自闸门各自释放）逐字节不变。
  5. T8 观测测试按新合同更新（计划内测试更新，非实现偏离——守卫使确定性序中 tx2 的 UPDATE 阻塞，观测测试改为守卫语义序或由守卫测试组承接；原「无守卫丢失更新」见证保留在 git 历史与守卫测试的注释中）；更新点在本 Task Definition 声明，Act 不另行自由裁定断言面。
  6. README 双语新增单写者段：守卫语义（显式写事务持闸门至终结、排队、预算、超时错误面、auto-commit 同型）、与跨进程占用同一 busy-timeout 通道的关系；CLI surface 说明如有必要随文案对齐。
- Required behavior（Branch B，S20）: 守卫不落地、src/ 零修改；`single_writer_guard_test` 以观测测试组锁定实测合同（含边界：何种并发序安全、何种结论）；README 双语写入实测合同段；Act Response 记录复现推翻 D8 预裁定的依据与合同全文。R10 处置核对（`RowLockTable` 不接线）两分支同施：Review 核对 design D8 记录与代码现状一致即可，无行为改动。
- Preserve: 001 全部不变量（锁序 write_gate → session_gate 唯一、25006 面、backup 窗口语义、`ResumeOnDrop`、退出码矩阵）；显式事务只读语句与读游标不受守卫影响；组提交协议语义不变（守卫只在各库本地的闸门获取/释放纪律，不改 GroupPrepare/GroupDecision 序）。
- Forbidden: 不接线 `RowLockTable`；不新增 SQLSTATE 类别或退出码类别；不改 checkpoint 生命周期与九步；不为守卫引入打开家族之外的新预算接口（如新 env、新 CLI flag）；不实施「排队 vs 拒绝」之外的形态。
- First test（Branch A）: `tests/single_writer_guard_test.rs::second_write_tx_times_out_to_database_locked`（RED：预算 `Some(0)`/`RTSQL_BUSY_TIMEOUT=0` 下第二写事务首写语句预期 `DatabaseLocked` 族点名——当前实现返回 Ok，测试失败）+ `second_write_tx_queues_until_first_commits`（RED→GREEN：预算内第二写事务的写语句在第一个事务提交前不返回、提交后继续且两事务效果按序全量落地）。命令 `cargo test --test single_writer_guard_test -- --test-threads=1`。
- First test（Branch B）: 观测合同组按实测行为建立（同 T8 形态，src/ 未变故首跑即锁定）。
- GREEN condition（Branch A）: 上两测 + auto-commit 同型守卫测试 + 预算默认值/`Some(0)` 语义测试 GREEN；受影响回归集（本 Cycle Verification 列）全绿——001 的 S5/S6 与组提交、预编译、CALL、显式事务既有目标零断言变化（守卫不改变无竞争路径）。
- GREEN condition（Branch B）: 合同组稳定锁定；受影响回归集全绿（纯观测，src/ 未变）。
- Verification: `cargo test --test single_writer_guard_test --test explicit_tx_test --test tx_statement_test --test concurrent_test --test caller_operation_tx_test --test prepared_statement_test --test group_tx_session_test --test dml_tx_id_test --test backup_test --test backup_cli_test --test readonly_session_test -- --test-threads=1` + `cargo test --lib -- --test-threads=1`。时序敏感判定（排队/超时）声明固定重复 20 次取结果（公共规则›验证 允许形态；首跑失败一次复核判定偶发）；T8 观测序为确定性 await 链无时序断言，不设重复。README 双语段核对为最短人工步骤（构建 → 对照文案与 `--help` → 所见即文案）。
- Stop when: T8 复现表明需要「排队 vs 拒绝」之外的独立语义裁定（条目 Split signals）→ Act 在 Act Response 写明复现结果与拆出建议交调度器，T9 仅在预裁定形态内不执行实施部分；守卫落地需要修改组协议语义、checkpoint 生命周期或新增预算接口 → 返回 Plan；预算等待引入反向锁序或死锁（返回 Plan）。

**Invariants**

- 锁序全局唯一 `write_gate → session_gate`；守卫不引入任何反向获取点（commit 侧释放 guard 后才进既有 session_gate 等待，或释放顺序与获取顺序逆序局部完成——不得持 guard 取 session_gate 后再回取 guard）。
- 既有入口零回归：25006 只读拒绝面（文案逐字节）、预编译语句、CALL、组提交、busy-timeout 打开期行为、backup 窗口语义不变。
- 无竞争路径守卫零开销可观察差异（行为面）。
- `RowLockTable` 保持不接线。

**Acceptance**

- A12（R9/S19，Branch A）：守卫落地——第二写事务首写语句排队（预算内前者终结后继续、效果按序全量落地）或超预算 `DatabaseLocked` 族点名；RED→GREEN 测试锁定；丢失更新形态消除（守卫测试断言）。
- A13（R9/S20，Branch B）：复现实测确立确定合同，守卫不落地；合同入 Act Response 与 README 双语；观测测试组锁定。
- A14（R9/T8）：同句柄并发 begin + 同行写的复现观测测试在案（Branch A 时作为守卫前见证随后按新合同更新——更新点已声明）。
- A15（R10）：`RowLockTable` 处置与 design D8 记录及代码现状一致（Review 核对，无行为测试）。
- A16（README，两分支）：README 双语单写者/并发写合同段与落地形态一致、文案与行为一致。
- 映射：R9→T8+T9（A12/A13 二选一为交付形态）；R10→T9 处置核对（A15）；场景 S19/S20 → T9 Verification 列。

**Verification**

- 受影响回归集（Iteration 002 完成判据）：`cargo test --test single_writer_guard_test --test explicit_tx_test --test tx_statement_test --test concurrent_test --test caller_operation_tx_test --test prepared_statement_test --test group_tx_session_test --test dml_tx_id_test --test backup_test --test backup_cli_test --test readonly_session_test -- --test-threads=1` + `cargo test --lib -- --test-threads=1`；全部分批串行 `--test-threads=1`，计数单步管道读取。
- 时序敏感判定声明：排队/超时类测试内置固定重复 20 次取结果（计划声明允许形态）；首跑失败一次复核判定偶发，复核通过按通过处理并注记。
- 错误面真实入口：`DatabaseLocked` 族点名的 lib 面经测试断言；CLI 语句面 exit 3 经真实子进程观察（沿 `backup_cli_test` 夹具纪律，Branch A 需要）。
- 收尾验证分级沿 change Map（全量档在 Iteration 004），本 Iteration 不预算全量。

**Gate 2 Readiness**

PASS——Step 5 审查 11 项逐项通过：无 TBD/TODO（守卫持有注册表结构、超时点名义措辞为非实质实现选择且已给实质合同——持有/释放纪律、预算语义、错误族与退出码裁定均已写明；Branch A/B 双分支处置路径完整）；无需求裁剪（R9 双分支即 requirement 原文语义、R10 处置映射在案，RTM 无新增 Missing/Simplified）；tasks/design/Cycle 一致（D8 ↔ T8/T9；Split signals 落点按 tasks.md 备注重申）；Current-State Evidence 全部来自当次代码读取（HEAD=`86b4a52` 实测行号）与 001 沿用结论（已注明来源、覆盖未变化）；每 Task 含完整执行依据、双分支 GREEN 条件与停止条件；调用者/影响面/测试入口已定位（两叶、commit/rollback 释放点、组提交 roster 释放、CALL 直达执行器无重入面均当次核实）；无关范围零触碰（`RowLockTable` 不改代码）；Iteration Map 覆盖全部任务且收尾分级明确（004 全量档）；新 Act 只读公共规则 + 本 Cycle 即可建立第一个先行测试（T8 夹具、确定性序、真值断言面均已写明）；非实质未知项仅注册表结构与文案细节，不会迫使 Act 决定接口或错误语义；验证直接观察目标行为——守卫行为经 lib 测试与真实 CLI 子进程观察，时序类按声明固定重复，无身份证明机制、判定层或自引用验证。goal 派发授权覆盖本 Gate 的用户批准检查点（Gate 2 对新 Cycle 放行），检查标准未降低。

**Persisted Evidence**

（省略——none：命令、实际结果、修改文件和符号写入 Act Response 即可，无需论证。）

**Risks and Notes**

- T8 观测与 D8 预判的偏离即 Branch 信号：复现以首跑实际为准，预裁定可被推翻（tasks.md 条目与 design D8 均声明）；Branch B 不是失败路径，是 requirement 预设的二选一交付形态。
- 泄漏的显式事务（caller 弃 future 不 commit/rollback）在 Branch A 下持闸门至句柄离场——写者按预算得到 `DatabaseLocked` 而非永久阻塞（既有通道：显式事务本无自动回收，`reclaim_abandoned_implicit_transactions` 只盖隐式事务；不为本 Iteration 新增回收机制，预算上限即退化边界）。
- 预算等待包裹两叶取闸门：backup 窗口持闸门期间，写语句按预算排队或超时——与 001 的 S5/S6 测试兼容（窗口耗时远小于默认 5s），但 Act 修改 001 并发测试时不得改变其断言语义（守卫不应需要 001 断言变化；如确需变化即返回 Plan）。
- 组提交释放面：主库与参与库各自持各自闸门注册表——释放遍历 roster 全员（成员各自 tx id）；漏释放任一成员 = 实质缺陷（守卫测试须含跨文件显式事务用例覆盖）。
- `Some(0)` 预算的进程内语义（即时判定）与文件锁 8ms 可见性下限不同源，属通道语义的进程内表达，已在 Investigation Facts 3 裁定，不留给 Act。

## Act Response

- Status: reported

### 接手说明（前驱中断现场核实）

本 Cycle 由接手执行完成：前一次同 Cycle 派发因平台用量限额中断，遗留未提交工作现场且无 Act Response，前驱无任何可沿用的验证声明——一切结论由本次执行真实运行建立。接手核实结论：

- 前驱已择 **Branch A**（守卫落地）。src 改动形态与执行依据 Investigation Facts 5 的机制落点一致：`lock_wait_budget` + `in_tx_write_guards` 两字段（`assemble` 唯一构造点装配、`open_internal` 与两个 crypto 派生臂同链穿线）、`acquire_write_gate` 预算等待（`Some(0)` 即时判定、超时 `DatabaseLocked` 族点名）、两叶闸门获取改造（显式事务首写登记持有、登记命中防重入直入、auto-commit 叶语句作用域）、附加库参与闸门按参与 tx id 登记、`commit_dispatch` / `rollback` 终结释放单点。新测试文件 7 测，README 双语单写者段在档。
- 前驱完成度：编译通过、7/7 绿，但存在三处缺口（自检节 F1/F2/F3）由本次执行补齐；前驱中断于 rustfmt 自检阶段（其口径——仓库本就非全量 rustfmt-clean、只修新增行——合理，沿用）。
- T8 前守卫观测与 T9 RED 由本次执行在 7c19f46 临时克隆（只读主仓库建克隆、检出不带工作区改动的实施前状态）当轮建立，前驱注释记录的观测见证与本次复测逐项一致。

### 实际改动

**T8（复现观测先行）**
- `tests/single_writer_guard_test.rs::concurrent_begin_write_observation`（新）：守卫语义序观测（T9 Required behavior 5 声明的更新点）——tx1 begin → tx2 begin → tx1 UPDATE（守卫登记）→ commit tx1（终结释放）→ tx2 UPDATE（闸门已释预算内取得）→ tx2 事务内读（读己之写，20）→ commit tx2 → 全新 auto-commit 读终值（20，两事务效果按序全量落地）。守卫前原始见证（无守卫脏读累积形态）全文记录于本 Response 接手节与测试注释。

**T9（Branch A 守卫落地）**
- `src/database.rs`：`Database` 新增 `lock_wait_budget: Duration`（打开时从 `lock_wait` 解析，`None` → `DEFAULT_LOCK_WAIT` 5000ms，open 一次定型、克隆共享）与 `in_tx_write_guards: Arc<Mutex<HashMap<u64, OwnedMutexGuard<()>>>>`（事务 id → 持有的写闸门 guard，克隆共享同一 `Arc`）两字段，`assemble` 装配、三构造臂 `lock_wait` 穿线。新增 `acquire_write_gate`（`tokio::time::timeout` 包裹 `lock_owned`；超预算 `StorageError::DatabaseLocked` → `SqlError { message: "database is locked: write gate held by another writer: <path>", sqlstate: None }`——既有语句错误漏斗面）、`tx_write_gate_held`（防重入判定）、`register_tx_write_gate`（幂等登记，`or_insert` 兜底同事务病态并发首写）、`release_tx_write_gate`（取出即释放，guard drop 语义）、`release_tx_write_guards_for`（先主库后 roster 全员，组/单路径共用）。终结释放单点：`commit_dispatch`（取出清册后、进入提交路径前——先释放再进 session_gate 等待，锁序唯一）与 `rollback`（含参与者中止路径，释放先于中止）。
- **接手补齐**：`reclaim_implicit_tx` 新增第三条终结释放点（见自检节 F1）。
- `src/pipeline.rs`：auto-commit 叶 `execute_stage_routed_gated` 取闸门改 `acquire_write_gate` 预算等待（每语句即完整事务，持至语句完成）；显式事务叶 `execute_stage_in_tx_routed_gated` 改守卫语义——首个写形状语句预算等待取得并登记（持至事务终结）、登记命中直接进入（防重入）、语句级失败不中止事务（未登记即下条写重走预算等待）；附加写目标另在参与库自身闸门预算等待取得并登记进参与库注册表（`attached_participant` 携参与库句柄与参与 tx id，锁序主库 → 参与库全局一致）。
- `src/storage/file_storage.rs` / `src/storage/mod.rs`：`DEFAULT_LOCK_WAIT` 改 `pub(crate)` 并经 `storage` 单源再导出——进程内闸门等待与文件锁等待共用同一预算默认。
- `tests/single_writer_guard_test.rs`（新，7 测）：`second_write_tx_times_out_to_database_locked`（Some(0) 超时臂 + 语句级失败不中止事务 + 释放后重试）、`second_write_tx_queues_until_first_commits`（排队臂，默认预算，内置固定重复 20 次）、`auto_commit_write_times_out_while_tx_holds_gate`（auto-commit 同型 + rollback 释放）、`group_commit_releases_participant_gates` / `group_rollback_releases_participant_gates`（roster 全员释放，跨文件显式事务，Some(0) 下任一成员漏释放即失败）、`rollback_releases_write_gate_for_next_writer`（释放面不变量）、`concurrent_begin_write_observation`（T8）。
- `README.md` / `README.zh-CN.md`：新增「单写者会话 / Single-writer sessions」段——守卫语义、排队与超时错误面、预算通道（`--busy-timeout` / `RTSQL_BUSY_TIMEOUT` / `Database::open_with_lock_wait`，默认 5000 ms、`0` 进程内即时判定）、auto-commit 同型、跨文件事务（收窄后的路由写语句表述 + 操作处理器边界句，见自检节 F2）、跨进程竞争不变。

### 与计划的偏差（均非实质，无阻塞）

1. **T8 实测推翻 D8 机制预判（Branch 判定依据，计划预授权「以实际运行为准」）**：D8/Investigation Facts 2 预判「后提交者胜、先提交者更新静默丢失（终值 10）」；实测（7c19f46 现状）为 tx2 同行 UPDATE 读到 tx1 **未提交**版本（链头字节读无提交态过滤）——终值 20 = 双增量脏读累积。无互斥、无冲突检测的结论成立，「需守卫」判定不变 → Branch A；守卫合同（排队/超时/预算）不受复现机制细节影响。
2. **释放点超出计划枚举（接手补齐，调度授权明示范围内修复）**：计划枚举释放点为 `commit_dispatch` / `commit_with_participants` / `rollback`；实际补 `reclaim_implicit_tx`（放弃回收中止是 commit/rollback 之外的第三条事务终结路径，见自检节 F1）——终结释放纪律「成功与失败路径同施」的完成，非新设计。
3. **「CLI 语句面 exit 3 经真实子进程观察」验证面等价调整**：进程内闸门竞争在本地 CLI 结构性不可达——CLI 会话为单进程单串行写者，任何单进程 CLI 调用都无法产生两个并发写者；`serve` 面虽多连接共享闸门，但 wire 层逐条 auto-commit（无会话事务状态）且 PG 客户端无退出码语义，无法确定性脚本化。裁定实质（错误族 + 漏斗复用 + 退出码零新增）改由：lib 面错误文案断言（守卫测试）+ diff 结构核对（触及文件无 cli/、无 ExitStatus/process::exit 改动）+ 既有真实子进程 exit-3 断言引用（`group_tx_session_test` 语句失败 exit 3 等，在受影响批内绿）。exit 4 保持打开期语义不变（零触碰）。
4. **README 跨文件条款收窄**（F2，A16 文案与行为一致要求）：原文「写附加库的语句另取该文件闸门」超出现实现，收窄为「路由写语句」并补操作处理器写入的边界句（双语）。
5. **rustfmt 新增行手工修正 7 处**（新测试文件 4、database.rs 3、pipeline.rs 1）；仓库前存偏差（`src/cli/key_cache.rs`、`src/executor/*`、`src/storage/*` 各处、`database.rs:64` 等大面积非洁）不动——沿用前驱口径，只保证本 Cycle 新增行洁净。

### 自检发现（Gate 3）与已修复

- **F1（Important，已修复，RED→GREEN）：放弃回收路径守卫泄漏。** in_tx 叶登记按 tx_id 键，`execute_stage_in_tx_routed` 为 pub 面可被 CALL 操作处理器以 auto-commit CALL 内部事务 id 进入登记；该事务被放弃时回收走 `abort_by_id`，不经过 commit/rollback 释放点，写闸门 guard 永久残留——下一个写者按预算得到 `DatabaseLocked` 且永不自愈，既有放弃回收机制（MS34 交付、多处触发点维护）对写闸门失效。可达性核实：回收触发点中 CTAS/DML/CALL 臂的回收都在叶内闸门获取之后（闸门已残留时不可达）、backup 在取 write_gate 之后，仅 `checkpoint`（session_gate → 回收 → 后续步骤）是先于 write_gate 的公共触发点——泄漏后果为「checkpoint 可中止事务但不释放闸门」。修复：`reclaim_implicit_tx` 在中止前补 `release_tx_write_gate(tx_id)`（释放不阻塞、不取锁；中止失败保留登记项重试时释放幂等无害；直达执行器型隐式事务不登记守卫，查找即空零差异）。箱内回归 `reclaim_releases_write_gate_of_abandoned_in_tx_leaf_tx` 先 RED（回收中止事务但守卫残留断言失败）后 GREEN。
- **F2（Important 文案，已修复）：README 跨文件条款超claim。** `OperationContext::write_row` 开启附加库参与事务但不取参与库写闸门（001 已有形态，002 未触碰 `write_row`，不在 T9 映射目标内）——原条款按「语句」全覆盖表述与实现不符。修复：收窄为「路由写语句」+ 边界句（双语）；底层缺口作为 Issue 候选报告（见 Experience Candidates），修复属新机制点、超出本 Cycle 目标面。
- **F3（Minor 文案，已修复）：观测测试注释声称原始见证「全文保留在 git 历史」**——前驱从未提交，见证全文实际只存在于本 Response；注释改为指向 Act Response 记录 + 接手复测确认。
- **遗留 Minor（不处理，供 Review）：**
  - `in_tx_write_guards` 字段与 `register_tx_write_gate` doc 仍写「显式事务」——F1 补齐后该注册表实际承载一切经 in_tx 叶进入的事务（含 CALL handler 进入型隐式事务）；reclaim 处注释已写明，字段 doc 未跟随。
  - 泄漏显式事务持闸门至进程终结（计划 Risks 已接受的退化边界：写者按预算得到 `DatabaseLocked`，预算上限即保护）。
  - serve PG 面无法确定性观察进程内闸门超时（wire 层逐条 auto-commit、无会话事务状态）——与偏差 3 同源，记录备查。

### 验证命令与实际结果（全部 `--test-threads=1` 串行）

- **T8 前守卫观测（7c19f46 临时克隆）**：`cargo test --test pre_guard_observation_test -- --test-threads=1` → 观测序输出 `u1=Ok(AffectedRows(1)) u2=Ok(AffectedRows(1)) tx2_in_tx_read=20 c1=Ok(()) c2=Ok(()) final=20`；D8 预测断言（终值 10）失败——实测脏读累积（偏差 1），「无互斥需守卫」成立。
- **T9 RED 见证（同克隆）**：同命令 4 测 0 passed / 4 failed——`red_second_write_tx_times_out_to_database_locked`（Some(0) 下 tx2 首写返回 `Ok(AffectedRows(1))`）、`red_second_write_tx_queues_until_first_commits`（tx1 commit 前排队标记就绪）、`red_auto_commit_write_times_out_while_tx_holds_gate`（auto-commit 写返回 Ok）；失败面即前守卫现状。
- **接手后 GREEN（本 worktree）**：`cargo test --test single_writer_guard_test -- --test-threads=1` → **7/7 ok**（2.50s；排队测内置固定重复 20 次，首跑全绿无复核）。时序敏感判定按计划声明以固定重复取结果，无首跑失败。
- **F1 RED→GREEN**：`cargo test --lib reclaim_releases_write_gate -- --test-threads=1` → RED（`reclaim must release the write gate guard of the abandoned tx`，回收已中止事务但守卫残留）→ 补释放点 → **1/1 ok**。
- **受影响回归集（Iteration 002 完成判据批，最终态）**：`cargo test --test single_writer_guard_test --test explicit_tx_test --test tx_statement_test --test concurrent_test --test caller_operation_tx_test --test prepared_statement_test --test group_tx_session_test --test dml_tx_id_test --test backup_test --test backup_cli_test --test readonly_session_test -- --test-threads=1` → **11 目标 120/0**（分块 6/5/7/10/6/21/8/14/15/7/21；single_writer_guard_test 7 测、2.49s 时序签名与单跑一致）；`cargo test --lib -- --test-threads=1` → **566 passed / 0 failed / 1 ignored**（001 基线 565 + 本 Cycle reclaim 回归 1）。批内目标文件本 Cycle 零触碰（git 状态仅本 Cycle 7 文件）——「既有目标零断言变化」结构成立，批绿为无竞争路径行为不变的见证。
- **退出码矩阵零新增（偏差 3 的等价验证）**：diff 触及文件无 `src/cli/`，grep diff 无 `ExitStatus` / `process::exit` 代码改动（仅 README 文案提及退出码）；语句错误 → exit 3 漏斗由既有真实子进程断言覆盖（`group_tx_session_test` statement-failure exit 3、`cli_session_test` 多处 `Some(3)`——前者在受影响批内绿）。
- **README 人工核对（最短步骤：构建 → 对照文案与 `--help`）**：`./target/debug/rtsql --help` 所见 `--busy-timeout <MS>`（毫秒，默认 5000）与 `RTSQL_BUSY_TIMEOUT` 穿线，与单写者段预算通道文案一致；help 中「0 = 不额外等待（~8ms 可见性下限）」为文件锁语义、README 段「`0` 为进程内即时判定」为闸门语义，两文档各自明确区分，无矛盾。所见即文案。

### Acceptance 对照

- **A12 ✓（Branch A 守卫落地）**：排队正面（20 次固定重复，tx1 commit 前排队者不返回、commit 后继续、终值 30 两事务按序全量落地——丢失更新形态消除）、超预算 `DatabaseLocked` 族点名（Some(0) 超时臂 + 语句级失败不中止事务、释放后原事务重试成功）、auto-commit 同型、默认预算 None → 5000ms 由排队测（`Database::open`）覆盖；RED（临时克隆）→ GREEN（本 worktree）当轮建立；单文件/组提交/组回滚/rollback 四类释放面测试锁定。
- **A14 ✓（复现观测测试在案）**：`concurrent_begin_write_observation` 在案（守卫语义序 = T9 Required behavior 5 声明的更新点）；守卫前见证全文记录于本 Response 接手节与测试注释，接手以 7c19f46 临时克隆复测确认（脏读累积形态）。
- **A13 不适用**（Branch A 落地，R9 二选一交付形态取 A12）。
- **A15 ✓（R10 处置核对）**：`RowLockTable` 在 src/ 内仅 `row_lock.rs` 自身定义与 `transaction/mod.rs:36` 导出，零生产调用点，与 design D8 记录一致（不接线、归 I103）；本 Cycle 无行为改动。
- **A16 ✓（README 双语一致）**：双语单写者段与落地形态逐条一致（守卫语义、排队/超时、预算通道、auto-commit 同型、跨文件收窄条款 + 操作处理器边界句、跨进程不变），预算通道文案与 `--help` 所见一致。

**Invariants 核对**：锁序 `write_gate → session_gate` 唯一（终结释放先于提交等待/中止路径，acquire 在两叶 entry、先于 session_gate；无反向获取点）；25006 拒绝面（取闸门前）、预编译、CALL、组提交、busy-timeout 打开期、backup 窗口语义零触碰（批内 readonly_session/group_tx_session/backup/backup_cli 绿 + 相关文件零改动）；无竞争路径行为不变（受影响批零断言变化全绿）；`RowLockTable` 不接线。

Persisted Evidence：none（计划声明省略；前守卫观测与 RED 见证为一次性现场，命令与实际结果已完整录入本 Response，未创建 evidence 目录；临时克隆用毕已清理）。

Experience Candidates：

- **Issue 候选（当前 change 范围外、有证据，只报告不登记）**：`OperationContext::write_row`（src/pipeline.rs:2885 起）开启附加库参与事务（`open_or_reuse_participant`）但全程无参与库 `write_gate` 获取点——CALL 操作处理器对附加文件的写入与显式事务路由语句对同一文件的写入之间无互斥，单写者合同在参与库文件上有缺口。属 001 已有形态（002 未触碰 `write_row`；001 Review「无重入面」仅指不重入主库闸门），修复需在 `write_row` 增加参与库闸门机制点、超出本 Cycle 目标面。证据：代码位置 + 本 Cycle README 收窄处置（F2）。由用户指令 `experience-recorder` 登记处置。

未解决问题：无阻塞；遗留 Minor 见自检节。

## Plan Review

- Review Result: accepted

**Findings**

独立检查：`1967454` 完整 diff（8 文件，+743/−10）逐一读毕，Act Response 声明与代码逐项一致；Act 已报告且覆盖未失效的验证结论直接沿用（来源：本提交 Act Response 验证节，产生后工作区未变化——`git status` 洁净核对），不重跑。偏差分类与判定如下（全部非阻塞）：

1. **新证据（非阻塞）——T8 实测推翻 D8 机制预判**：实测（`7c19f46` 临时克隆，前驱观测与接手复测逐项一致）为 tx2 同行 UPDATE 读到 tx1 未提交版本（链头字节读无提交态过滤）→ 终值 20 = 双增量脏读累积，非 D8 预判「后提交者胜、先提交者更新静默丢失（终值 10）」。「无互斥、需守卫」结论不受机制细节影响 → Branch A 判定成立；守卫合同（排队/超时/预算）与复现机制解耦。计划已预授权「断言以实际运行为准」（T8 Task Definition）。证据质量核实：`7c19f46` 为已提交 revision，观测可复现；README 只描述守卫合同、不描述前守卫机制（无过时机制文案）；测试注释的机制描述（链头读、脏读累积 20）与实测一致；F3 勘误后见证位置声明准确（指向 Act Response + 复测，grep 无「git 历史」残留）。

2. **Plan 遗漏（非阻塞，接手授权范围内补齐）——第三条事务终结路径**：计划枚举释放点为 `commit_dispatch`/`commit_with_participants`/`rollback`，遗漏放弃回收路径（`reclaim_implicit_tx` → `abort_by_id`，不经 commit/rollback）。**F1 修复完备性判定：完备**——登记入口恰两处（pipeline.rs:1517-1520 主库 tx id、:1546-1548 参与库参与 tx id，均在 in_tx 叶，当次 grep 全仓核实无第三登记点）；终结路径全覆盖：①`commit_dispatch` 释放先于提交路径与 session_gate 等待（锁序不变量成立）；②`rollback` 释放先于中止与 `abort_member`；③`reclaim_implicit_tx` 释放先于 `abort_by_id`（F1 补齐；`abort_by_id` 唯一其他调用点 `group.rs:163` 发生在 commit_dispatch/rollback 释放之后，无泄漏窗口）；④Database 实例全克隆 drop（`OwnedMutexGuard` 随注册表 Arc drop，结构性释放）。其余 `transaction_manager.abort` 直调点（pipeline.rs:667/789/815/1231/1272、alter_table.rs:176）当次逐一核 context——全部服务于 auto-commit 内部事务（CALL 兜底、附加 DML 失败、CTAS 落行、ALTER 内部），不经 in_tx 叶登记，无 guard 可泄漏。CALL auto-commit 内部事务 id 经 in_tx 叶登记的放弃场景由回收路径覆盖（F1 箱内回归即此场景）；显式事务泄漏持闸门至句柄离场 = 计划 Risks 已接受退化边界（预算上限保护）。箱内回归 `reclaim_releases_write_gate_of_abandoned_in_tx_leaf_tx` 断言质量：注册表状态断言（held → not held）+ 零预算行为证明（被弃 +10 不落地、新写者 Some(0) 即时成功、终值 20）双重锁定。

3. **Plan 遗漏（非阻塞）——计划验证面「CLI 语句面 exit 3 经真实子进程观察」结构性不可达**：CLI 进程为单串行写者，单进程无法产生两个并发写者；serve wire 层逐条 auto-commit 且 PG 客户端无退出码语义，不可确定性脚本化。Act 的等价调整成立：裁定实质（`DatabaseLocked` 族文案、既有语句错误漏斗复用、退出码矩阵零新增）由 lib 面断言（守卫测试 `contains("database is locked")`）+ diff 结构核对（本次独立核实：触及文件无 `src/cli/`，diff 无 `ExitStatus`/`process::exit` 代码改动）+ 既有真实子进程 exit-3 断言（`group_tx_session_test`，受影响批内绿）三面覆盖；exit 4 打开期语义零触碰（无 `cli/` 改动即证）。

4. **Act 偏离（计划内更新点，非阻塞）——README 跨文件条款收窄（F2）**：原「写附加库的语句另取该文件闸门」超 claim（`OperationContext::write_row` 开启参与事务但不取参与库写闸门——001 既有形态，非 T9 目标面），收窄为「路由写语句」+ 操作处理器边界句，双语逐条一致——A16「文案与行为一致」的正确执行，非文案缺陷残留。

5. **遗留 Minor ×2 分类正确（非阻塞，不处理）**：①`in_tx_write_guards` 字段与 `register_tx_write_gate` doc 仍写「显式事务」——F1 后注册表实际承载一切经 in_tx 叶进入的事务（含 CALL handler 进入型），doc 滞后为纯注释问题；②泄漏显式事务持闸门至句柄离场——计划 Risks 已接受边界，Act Response 如实记录。均不阻塞 Acceptance。

6. **Issue 候选分类正确**：`write_row`（pipeline.rs:2885 起）附加库参与事务不取参与库写闸门——范围外实质缺陷（单写者合同在参与库文件有缺口），只报告不登记符合公共规则 › Iteration 与 Cycle 线程。ISS58 由并行 recorder 在主仓库**登记中**（本 Review 保持指针，不重复登记）；其 Iteration 处置由调度器在登记完成后的下次 Review 一并安排，不并入本 change Map（tasks.md 增补路径注记同构：登记 → 追增轮）。

7. **rustfmt 增量口径与零新增警告**：沿用 Act 当轮验证（新增行 7 处修正；警告基线 6 = 当前 6，均在未触碰的前存测试文件），产生后工作区未变化，直接沿用。T8 观测/RED 见证为一次性现场已完整录入 Act Response，Persisted Evidence none 判定合规（未建 evidence 目录）。

**Evidence**

- `git show 1967454` 全 diff 独立读毕（database.rs/pipeline.rs/file_storage.rs/storage/mod.rs/tests/README×2/Cycle 文件）；关键结构核实：`assemble` 三构造臂 `lock_wait` 穿线（diff hunk 逐一核对）、`acquire_write_gate` 超时臂（`tokio::time::timeout` + `Some(0)` 即时判定语义）、两叶获取改造、`InTxParticipant { db, tx_id }` 与 roster 释放遍历匹配、释放先于提交等待/中止路径的 hunk 位置。
- A12 ✓（RED 于 `7c19f46` 克隆 4 败 → GREEN 7/7 当轮；排队测固定重复 20 次首跑全绿；四类释放面测试锁定）；A13 不适用（Branch A）；A14 ✓；A15 ✓（`RowLockTable` 零生产调用点——本次独立 grep 核实：仅 `row_lock.rs` 自身与 `transaction/mod.rs:36` 导出）；A16 ✓（双语段逐条与实现一致 + `--help` 预算通道对照沿用）。
- 受影响批 11 目标 120/0、lib 566/0/1 沿用（来源：Act Response 验证节；批内目标文件本 Cycle 零触碰的 git 结构核对与本次 diff 阅读一致）。

**Follow-up Decision**

`accepted`——全部偏差非阻塞：①④为计划预授权/一致性要求的正确执行；②③为 Plan 遗漏的补齐与等价调整，实质合同（终结释放纪律、错误族/漏斗/退出码）均按计划不变量完成并经独立核实；⑤⑥⑦不触及 Acceptance。Iteration 002 完成（T8、T9 全部交付，Branch A 形态），无 Acceptance Gaps。

**Next Cycle**

None

**Next Iteration**

`.agents/changes/ms62-quiesced-backup-and-single-writer-guard/iterations/003-legacy-closure/000-initial.md`（Status: ready——本 Review 同批展开；Starting point 引用本 Iteration 最终 Act Response 与本 accepted Review，T10/T11 与 000–002 无代码交集）

