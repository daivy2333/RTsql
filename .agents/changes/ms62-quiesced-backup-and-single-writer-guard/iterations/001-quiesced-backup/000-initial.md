# Iteration 001 / Cycle 000: 停写备份与备份验证

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T5, T6, T7
- Inherited scope: MS62 R5–R8（proposal › B 节）与 design D5–D7、D11/D12 相关面；Iteration 000 已交付的打开语义（v2 配对校验、身份帧、残缺点名、`annotate_wal_read_error`）——备份副本的打开验证走该检测面（S12）；v1 库备份可用且副本为 v1（无锚，位点 v1 字节面，R4 边界不变）。
- Excluded scope: 单写者守卫与行锁处置（Iteration 002）、遗留收口（003）、收尾全量（004）；`rtsql serve` 运行期备份、在线/增量备份（I102）、目标已存在覆盖、ATTACH 附加库备份、`--no-verify` 开关（proposal 场景缺口声明 2：备份默认自带验证）。

**Objective**

`Database::backup_to` 与 `rtsql backup` 两入口可用：停写窗口（写闸门 + 会话闸门 + quiesce）内产出单一 `.db` 完整字节副本并返回窗口内逐表行数取样；CLI 完成备份即验证（副本只读打开 + `check_integrity` 无 error + 逐表行数比对），不一致/占用/边界拒绝非零退出并点名；README 双语备份段与实现一致。S1–S12 可自动化场景有测试锁定，CLI 面经真实子进程入口观察。

**Investigation Facts**

- Starting point: 分支 HEAD = `fc16099`（Iteration 000 accepted，Review 结论与证据见该 Cycle `Plan Review`）。沿用结论（产生后工作区未变化）：lib 564/0/1、受影响批 8 目标 68/0、`wal_pair_integrity` 7/7、CLI 真实入口拒绝面实测。Iteration 000 交付与备份直接相关的面：`FileStorage::pair_anchor()`（v1→None）、WAL 身份帧 0x0D（空 WAL 追加 + `rewrite_truncate` 前置 + 密封信封）、位点 56B 明文/88B 密封（AAD v2）、`validate_wal_pair` 打开期校验、残缺尾部 `WAL '<path>' incomplete or corrupt` 点名。副本打开验证将消费这些面：副本目录含外来伴生按 R2/R3 打开点名（S12），干净副本（单一 `.db`）直通。
- Current-State Evidence（本 Iteration 新涉及代码，HEAD=`fc16099` 当次读取实测）：

  1. **停写窗口基建（`src/database.rs`）**：
     - `Database` 字段：`wal_buffer: Option<Arc<WALBuffer>>`（:271，仅 ReadWrite Some）、`checkpoint_manager`（:280）、`mode: OpenMode`（私有，`ReadWrite/ReadOnly/Memory` :36-40；`is_readonly()` :606——ReadOnly true、Memory false）；`path: PathBuf` + `path()` 访问器（内存会话占位值 `":memory:"`）；`has_pending_groups()` :1564（pub(crate)，未决组集合非空）。
     - `checkpoint()`（:1490）：`ResumeOnDrop::arm` → `checkpoint_under_session_gate()` → 成功路径 `resume_after_checkpoint` + disarm；future 被丢弃时 Drop 臂恢复刷盘循环（S4 取消安全的既有先例，`ResumeOnDrop` :1675-1699）。
     - `checkpoint_under_session_gate()`（:1510）：无 manager（只读/内存）早退 Ok → `session_gate().lock()`（`WALBuffer::session_gate` buffer.rs:117，持至函数尾）→ `reclaim_abandoned_implicit_transactions` → `publish_committed_narrowings` → `has_pending_groups()` 非空 → Ok 整体跳过（位点/WAL 字节不动）→ `quiesce_for_checkpoint()`（buffer.rs:369）→ `manager.checkpoint(current_tx_id)`。
     - `CheckpointManager::checkpoint`（checkpoint.rs:402）九步：0 零工作早退（`!pending_wal_at_open && write_count==0 && !has_dirty_pages` → 提升已完成释放 + return 0）；1 捕获 LSN；1b 读分配器水位；2 `flush_all` 脏页全落盘（失败丢弃释放）；3 fsync WAL；4 时间戳；5 写位点（lsn,ts,watermark）；6 追加 Checkpoint 记录；7 `rewrite_truncate(lsn)`；8 写位点 0；9/9b 重置写入/字节计数。**备份依赖事实**：步骤 2 完成后 `.db` 即 checkpoint-clean 完整态；零工作早退路径磁盘已是 clean 态——两种路径的 `.db` 拷贝同样完整（design D5 零工作守卫核查成立）。v2 库 checkpoint 后 WAL = 身份帧 + Checkpoint 标记（000 交付的 `rewrite_truncate` 前置保证）。
  2. **写语句执行面（`src/pipeline.rs`，T5 闸门插入点）**：全部 6 个执行入口收敛到两叶 `execute_stage_routed`（:462）与 `execute_stage_in_tx_routed`（:1434）；`readonly_rejection`（:851，pub(crate)）现持 **15 写变体臂**（Insert/Upsert/InsertSelect/Update/Delete/CreateTable/CreateTableAsSelect/CreateIndex/AlterTable/DropIndex/Truncate/CreateView/DropView/Call/DropTable → 25006 `cannot execute {kind} in a read-only session`）+ 防御臂 `_ => None`；调用点 4 处：:472（execute_stage_routed 入口）、:707（同函数内 routed DML 目标库守卫，ATTACH 面）、:1443（execute_stage_in_tx_routed 入口）、:2096（`prepare_cursor_plan` :2032 内——只产读计划）。预编译 `execute_with_params`（:124）/`execute_in_tx_with_params`（:1359）汇入两叶。**design D6 记述勘误（不影响获取语义）**：D6 称「:707 CTAS routed 臂」——实际 :707 为 routed DML 目标库只读守卫臂；D6 称「14 写变体」——实际 15 臂，以枚举清单为准。闸门获取语义不变：两叶入口、`readonly_rejection` 之后、执行器创建之前；读计划与 `prepare_cursor_plan` 不取闸门。
  3. **行数取样面**：`db.table_manager.catalog()` → `scan_tables()`（storage/catalog.rs:325，返回 `__tables` 页链 `Vec<CatalogRow>` 基表行）；视图存于 `Database::views`（ViewMeta map，不进 catalog）——天然不参与枚举与计数；系统表 `__tables`/`__columns` 为读源虚拟注册（MS61），非 catalog 物理行。计数经既有执行通道 `db.execute_sql("SELECT COUNT(*) FROM <表>")` 返回单行单值（parser 支持引号标识符，ast.rs quote_style：引号与裸名解析同值）；窗口内读语句不取任何闸门，quiesce（刷盘循环暂停）不阻塞读执行——`execute_stage_routed` 读臂无闸门消费点（已核实）。
  4. **CLI 装配面（`src/cli/mod.rs` + `src/cli/lifecycle.rs`）**：`Command` enum（:143，clap derive 子命令，`Checkpoint` doc 即「外部备份前的干净同步点」）+ `execute_command` 分派臂（:450 起 `lifecycle::*` 调用族）+ `args.busy_timeout: Option<u64>`（:128）→ `lock_wait: Option<Duration>`（:386，env 回退 `busy_timeout_from_env`）。`execute_command_inner`（:952）→ `execute_command_inner_mode`（:1068，readonly/in_memory 标志）→ `open_with_env`：读写打开 = advisory 独占锁 + lock_wait 预算（预算耗尽 `StorageError::DatabaseLocked`，file_storage.rs:191/:316）→ `open_error_status`（:927）→ `ExitStatus::Locked` → **exit 4**。退出码矩阵（:83-98）：Success 0 / General 1 / Usage 2 / Sql 3 / Locked 4 / InvalidKey 5 / Signaled 128+n。`check_db`（lifecycle.rs:315）：`resolve_existing_db`（:1108，缺失拒绝）→ readonly 打开（共享锁 + lock_wait）→ `check_integrity(&db.buffer_pool, &db.table_manager)` → findings 逐行渲染（error/info + 页号）+ 汇总行 → `error_count()>0` → `General`（exit 1）——backup 验证段复用此形态与渲染函数（:332 起）。`resolve_db_path`（cli/resolve.rs:30）：裸名 → `$RTSQL_HOME/db/<名>.db`，含 `/` 直开。密钥通道：`--key`/`--password-file`/`RTSQL_KEY`（既有穿线，S7）。
  5. **README**：`README.md` + `README.zh-CN.md` 双语在位；备份相关现只有 checkpoint 子命令与手工拷贝路径（runbook `file-pair-backup-boundary` 记录其静默不完整风险），需与两入口新行为及 000 检测行为对齐。
  6. **测试锚点**：CLI 真实子进程先例 `tests/check_command_test.rs`、`tests/checkpoint_command_test.rs`；跨进程占用面 `tests/database_file_lock_test.rs`；lib 夹具纪律（`close_and_release`、临时目录）沿 `tests/wal_pair_integrity_test.rs`；加密形态沿 `tests/encryption_test.rs`（`Database::open_with_key`）；25006 拒绝面既有锁定 `tests/readonly_session_test.rs`。

- Code and Critical Path:
  - `src/database.rs`：新增 `write_gate: Arc<tokio::sync::Mutex<()>>` 字段（各构造臂装配点克隆共享：读写臂、内存臂、只读臂同构造链）；新增 `backup_to` 方法与 `BackupSummary`；写形状分类谓词单源抽出 + `readonly_rejection` 改消费（25006 面逐字节不变）。
  - `src/pipeline.rs`：两叶入口对写形状计划取 `write_gate`。
  - `src/cli/mod.rs` + `src/cli/lifecycle.rs`：`Command::Backup { db, dest }` + 分派臂 + `backup_db`。
  - `README.md`/`README.zh-CN.md`：备份段修订。
  - 新测试：`tests/backup_test.rs`（lib 形态）、`tests/backup_cli_test.rs`（子进程形态）。

**Task Definitions**

### T5: `Database::backup_to` 停写窗口与写闸门

- Requirement/Scenario: R5；S2/S3/S4/S5/S6/S9/S10（S7 加密面经字节拷贝天然成立，加密断言归 T6 CLI）。
- Depends on: None（窗口基建全部在位；000 打开语义已稳定）。
- Targets: `src/database.rs::Database`（`write_gate` 字段 + 构造点接线）、`src/database.rs::backup_to`（新）与 `BackupSummary`（新）、`src/pipeline.rs::readonly_rejection` + 写形状分类谓词（单源抽出）、`src/pipeline.rs::execute_stage_routed`/`execute_stage_in_tx_routed`（写计划闸门获取）。
- Current behavior: 无备份入口；写语句执行无进程内写闸门；checkpoint 窗口只覆盖 checkpoint 自身（session_gate + quiesce），无「拷贝 + 取样」延伸窗口；`checkpoint_under_session_gate` 对未决组整体静默跳过。
- Required behavior:
  - `pub async fn backup_to(&self, dest: &Path) -> Result<BackupSummary, StorageError>`，序：
    1. 守卫（任何一步零文件副作用）：`is_readonly()` → 点名拒绝；内存模式（`path()` 为 `":memory:"` 占位）→ 点名拒绝；`has_pending_groups()` → 点名拒绝（此时 checkpoint 整体跳过，单拷 `.db` 不完整，S9）；`dest` 已存在 → 点名拒绝不覆盖（S10）。错误经既有 `StorageError` 面返回点名文案（变体选择沿 database.rs 既有映射先例），不新增 SQLSTATE 类别。
    2. 取 `write_gate` → 取 `session_gate`（与 `checkpoint_under_session_gate` 同一把 `WALBuffer::session_gate`）→ 回收 → 窄化发布 → pending-group 复判 → `quiesce_for_checkpoint` → 九步（含零工作守卫——两种路径副本均完整）。
    3. `tokio::fs::copy(self.path(), dest)`（字节级，副本 = 头 + 页单一 `.db`）。
    4. 窗口内逐表行数取样：`scan_tables()` 枚举基表 + `SELECT COUNT(*)`（既有执行通道）填 `BackupSummary`（基表名 → 行数；视图与系统表不参与）。
    5. `resume_after_checkpoint` → 释放两把闸门。quiesce 之后的任何错误路径先 resume 再返回；`ResumeOnDrop::arm` 覆盖 future 丢弃（S4）。
  - 写闸门：写形状计划在两叶入口（`readonly_rejection` 消费点之后同点）取 `write_gate`，持至该语句执行完成；分类谓词从 `readonly_rejection` 单源抽出（15 变体清单为准），`readonly_rejection` 改为消费同一谓词，25006 拒绝面（文案、SQLSTATE、触发集合）逐字节不变；读计划与 `prepare_cursor_plan` 不取闸门。备份持锁期间写语句在入口等待、不产生脏页（S5）；窗口开始时已在执行中的 auto-commit DML 先完成提交、backup 排其后（S6，语句路径锁序 write_gate → commit 内 session_gate 与 backup 一致，无死锁）。
  - `BackupSummary` 具体形态（struct/容器）属非实质选择留给 Act；实质约束：含逐基表行数且可被 T6 验证段比对消费。
- Preserve: 只读/内存/未决组/dest 存在四类拒绝零文件副作用与零部分产物（S9/S10）；`checkpoint_under_session_gate` 既有消费点（`close`/显式 `checkpoint`/自动水位）行为逐字节不变；九步内部顺序与位点契约不动；v1 库 backup 可用（副本 v1、位点 v1 字节面）；锁序全局唯一 `write_gate → session_gate`，无反向获取点；`ResumeOnDrop` 取消恢复语义（S4）；副本打开走 000 检测面且干净副本直通（S12 正面）。
- Forbidden: 不改九步内部与位点写入契约；不为备份改 checkpoint 生命周期（窗口延伸只在 `backup_to` 内组合既有原语）；不给 `prepare_cursor_plan` 或读路径加闸门；不新增身份证明机制或判定层。
- First test: `tests/backup_test.rs::backup_to_produces_complete_copy_under_concurrent_write`（RED）：源库写基线行 → 启动 `backup_to` 并在窗口内并发发起 INSERT（同句柄另一任务）→ 断言副本（`open_readonly` 打开，走 000 检测面）含基线行、不含窗口内并发行，Summary 行数 = 窗口态；备份返回后该 INSERT 落地、源库可见。命令 `cargo test --test backup_test -- --test-threads=1`。
- GREEN condition: 上测 + S9 三类拒绝 + S10 dest 存在 + S4 取消恢复（丢弃 future → 刷盘循环恢复、后续写可见）+ S6 提交等待顺序 GREEN；`readonly_session_test` 全目标零断言变化（25006 面不变见证）。
- Verification: `cargo test --test backup_test --test readonly_session_test --test wal_pair_integrity_test -- --test-threads=1` + lib 批；S5/S6 并发判定按本 Cycle Verification 声明的固定重复次数（20 次）取结果；S2（kill -9 尾部态）以「重开源库观测行数」为真值基准，备份副本行数比对同一真值。
- Stop when: 窗口组合需要改动 checkpoint 生命周期或九步内部（→ 按条目 Split signals 写拆出建议交调度器，不自行实施）；出现反向锁序（session_gate → write_gate）获取点（返回 Plan）；谓词抽出改变 25006 任何文案或触发集合（返回 Plan）；窗口内读语句需要新闸门消费点才能执行（返回 Plan）。

### T6: CLI `rtsql backup` 子命令与备份验证

- Requirement/Scenario: R6/R7；S1/S2/S3/S7/S8/S10/S12。
- Depends on: T5。
- Targets: `src/cli/mod.rs::Command`（`Backup { db, dest }` 变体 + doc）与 `execute_command` 分派臂、`src/cli/lifecycle.rs::backup_db`（新）。
- Current behavior: 无 backup 子命令；外部备份依赖 `rtsql checkpoint` + 手工拷贝（runbook 在档的静默不完整风险形态）；源被占用时无备份入口可走。
- Required behavior: `rtsql backup <db> <dest>`：
  1. `resolve_existing_db` 源（缺失 → 既有面 exit 1）→ `execute_command_inner`（读写打开 = advisory 独占锁 + lock_wait；占用 → `DatabaseLocked` → **exit 4** 点名，S8）→ work 闭包内 `db.backup_to(dest_resolved)`（dest 裸名沿 `resolve_db_path`，含 `/` 直开；已存在 → backup_to 点名拒绝 → exit 1，S10）。
  2. 验证段（同命令内，默认执行，无 `--no-verify`）：备份成功后对副本 `execute_command_inner_mode` 只读打开（走 000 打开检测面——副本目录恰有外来 `.wal`/`.checkpoint` 按 R2/R3 点名拒绝，S12）→ `check_integrity`（复用 `check_db` 渲染函数）无 error 级 finding + 逐表 `SELECT COUNT(*)` 与 `BackupSummary` 比对 → 成功输出一行汇总（表数/总行数/完整性确认）；任一不成立 → 非零退出（General 1）并点名差异（差异表名与两侧行数）。
  3. 加密源：钥沿既有 `--key`/`--password-file`/`RTSQL_KEY` 通道穿线，副本验证同钥；错钥验证按既有 `InvalidKey` 面 exit 5（S7 失败边界）。
  - 副本验证失败时源库与副本文件均不再改动（副本残留磁盘，重跑因目标存在拒绝，S3 同面）。
- Preserve: 退出码矩阵不新增类别（占用 4、验证失败 1、钥 5、Usage 2）；既有子命令行为与文案零触碰；`--help` 输出含 backup 用法；dest 解析沿 `resolve_db_path` 裸名语义。
- Forbidden: 不为 `serve` 运行期备份开通道；不覆盖已存在 dest；不新增 SQLSTATE/退出码类别；不加 `--no-verify`。
- First test: `tests/backup_cli_test.rs::backup_locked_source_exits_4`（RED：子进程 A 以 `rtsql` 持源库 → `rtsql backup` 子进程 exit 4 且 stderr 点名源路径）+ `backup_cli_test.rs::backup_verifies_integrity_and_row_counts`（RED→GREEN：干净库含两表数据 → `rtsql backup` exit 0 + stdout 一行汇总；S1 全链路）。命令真实子进程（沿 `check_command_test` 先例）。
- GREEN condition: 上两测 + S1 干净路径 + S7 加密备份/错钥失败 + S10 目标存在 + S12 副本遇外来伴生（`--readonly` 副本打开面）GREEN。
- Verification: CLI 真实子进程入口为本 Iteration 完成判据的一部分（跨进程锁、退出码、stdout/stderr 面只能经真实入口观察——公共规则›验证 端到端类）；`cargo test --test backup_cli_test --test check_command_test --test database_file_lock_test -- --test-threads=1`。
- Stop when: 占用拒绝面无法经既有 `DatabaseLocked` 通道表达（返回 Plan）；验证段需要新的退出码/SQLSTATE 类别（返回 Plan）；副本只读打开绕不开 000 检测面产生误拒（返回 Plan——意味着备份产物与打开语义不兼容，实质问题）。

### T7: README 双语备份段修订

- Requirement/Scenario: R8。
- Depends on: T6（文案以落地行为为准）。
- Targets: `README.md`、`README.zh-CN.md` 备份相关段。
- Current behavior: README 无 `backup` 子命令说明；文件族配对规则与 000 新检测行为未记载；手工恢复路径无「副本即位点态」说明；无 v2 兼容注记。
- Required behavior: 双语新增/修订四块：① `rtsql backup` 用法（含目标解析语义与「默认自带验证」）；② 验证语义（副本只读打开 + integrity + 行数比对；失败非零退出点名差异）；③ 文件族配对规则（`.db`/`.wal`/`.checkpoint` 三件绑定；外来/残缺伴生打开点名——000 检测行为；孤立/拼错位不被静默信任）；④ 手工恢复路径（副本 `.db` 放回原位随源 `.wal` 重放自洽——备份窗口强制 checkpoint 保证副本即位点态）+ v2 兼容注记（MS62 后创建的库不能被更早二进制打开，design D12）。文案与 `--help` 及实际行为一致；双语对应段语义一致。
- Preserve: 既有段落不做无关改写；两份 README 对应段内容同步。
- Forbidden: 不承诺 Non-goal 行为（serve 运行期备份、增量备份、目标覆盖）。
- First test: 人工核对步骤（RTM R8 行）：构建 `rtsql` → 逐条执行 README 备份段样例命令 → 所见输出与文案一致（Iteration 验证记录一句话）。
- GREEN condition: 双语段齐全、样例可执行、与 `--help` 一致。
- Verification: 人工最短步骤（构建 → 执行样例 → 比对输出）；行为面已由 T5/T6 自动验证覆盖。
- Stop when: 文案需要描述计划外行为才能自洽（返回 Plan）。

**Invariants**

- 既有入口零回归：`close`/显式/自动 checkpoint、25006 只读拒绝面（文案逐字节）、ATTACH、预编译语句、CALL、busy-timeout 通道行为不变（受影响批锁定）。
- 打开语义不回退：副本与源库打开都走 000 检测面；备份产物是「打开即合法」的单一 `.db`（无伴生依赖）。
- 锁序全局唯一 `write_gate → session_gate`；`backup_to` 是唯一同时持两把的路径且顺序与语句路径一致，无反向获取点。
- v1 库备份可用且副本为 v1（无锚、不写身份帧）；v2 库副本携带 v2 头与身份帧语义（副本 WAL 为 checkpoint 后的「身份帧 + Checkpoint 标记」态或空）。
- 加密封：副本为字节级拷贝（同密文）；验证以同钥打开；`ResumeOnDrop`/恢复语义不被备份路径削弱。
- 诊断只观察：备份路径不产生诊断事件语义变化。

**Acceptance**

- A6（R5/S2/S5）：`backup_to` 在并发写下产出完整副本——副本打开（000 检测面）含窗口态全部基线行、Summary 行数 = 窗口态；kill -9 尾部态备份行数 = 含尾部事务真值；窗口内并发写在入口等待、备份返回后落地。
- A7（R5/S9/S10）：readonly/`:memory:`/未决组/dest 已存在四类点名拒绝，零覆盖、零部分产物、零文件副作用。
- A8（R5/S4/S6）：备份 future 被丢弃 → 刷盘循环恢复、源库后续写可见（部分副本残留不被信任）；窗口开始时在途 auto-commit DML 先提交，无死锁。
- A9（R6/S8）：源被占用（含 `rtsql serve` 运行期间）→ exit 4 点名；目标解析沿 `resolve_db_path`。
- A10（R7/S1/S3/S7/S12）：CLI 备份自带验证——干净库 exit 0 + 汇总行；integrity error/行数不一致/副本遇外来伴生/错钥 → 非零退出点名；副本打开走 000 检测面；备份中途被杀的残留目标重跑被拒（S3）。
- A11（R8）：README 双语备份段与实现一致、样例可执行、含配对规则与 v2 兼容注记。
- 映射：R5→T5；R6→T6；R7→T5+T6；R8→T7；场景 S1–S12 → 各 Task Verification 列（S11 手工恢复由 README 步骤 + S12 拒绝面组合覆盖，RTM 已声明不设独立 requirement 行）。

**Verification**

- 受影响回归集（Iteration 001 完成判据）：`cargo test --lib -- --test-threads=1`（database/pipeline/wal/checkpoint/storage 单测）+ `cargo test --test backup_test --test backup_cli_test --test wal_pair_integrity_test --test readonly_session_test --test checkpoint_test --test checkpoint_command_test --test database_file_lock_test --test busy_timeout_test --test check_command_test -- --test-threads=1`。全部分批串行 `--test-threads=1`，计数单步管道读取。
- CLI 真实子进程入口为完成判据的一部分：跨进程占用（exit 4）、退出码、stdout/stderr 面只经真实 `rtsql` 子进程观察（沿 `check_command_test` 先例）。
- 并发类（S5/S6/S4）判定方式计划声明：测试内置固定重复次数 20 次取结果（时序敏感类允许重复形态，公共规则›验证）；首跑失败后一次复核判定偶发，复核通过按通过处理并注记。
- 加密面（S7）：默认 crypto feature 下 `backup_test`/`backup_cli_test` 加密用例；no-crypto 编译面 `cargo check --no-default-features` 零警告 + 受影响用例 cfg 跳过不误报。
- 收尾验证分级沿 change Map（全量档在 Iteration 004），本 Iteration 不预算全量。

**Gate 2 Readiness**

PASS——Step 5 审查 11 项逐项通过：无 TBD/TODO（`BackupSummary` 具体形态、标识符引用方式为非实质选择且已给实质约束与消费面要求）；无需求裁剪（R5–R8 全映射，RTM 无新增 Missing/Simplified——本 Iteration 范围内的映射行与 change tasks.md RTM 一致）；tasks/design/Cycle 一致（D5–D7 ↔ T5–T7；design D6 两处记述偏差——「:707 CTAS 臂」实为 routed DML 目标库守卫臂、「14 写变体」实为 15 臂——已在本 Cycle Investigation Facts 以实测为准修正，不影响获取语义与变体清单）；Current-State Evidence 全部来自当次代码读取（HEAD=`fc16099` 实测行号）；每 Task 含完整执行依据与停止条件；调用者/影响面/测试入口已定位（备份守卫错误变体选择属非实质局部路由，消息点名为实质要求已写明）；无关范围零触碰；Iteration Map 覆盖全部任务且收尾分级明确（004 全量档）；新 Act 只读公共规则 + 本 Cycle 即可建立第一个先行测试（T5 First Test 的夹具、断言面、真值基准均已写明）；非实质未知项仅 `BackupSummary` 形态与引用方式，不会迫使 Act 决定接口或错误语义；验证直接观察目标行为——副本完整性行为类场景优先真实入口，跨进程/退出码面必须真实子进程，无身份证明机制、判定层或自引用验证。goal 派发授权覆盖本 Gate 的用户批准检查点，检查标准未降低。

**Persisted Evidence**

（省略——none：命令、实际结果、修改文件和符号写入 Act Response 即可。）

**Risks and Notes**

- S5 并发写判定对调度敏感：断言「备份返回后写落地 + 副本无该行」，不断言等待内部时序；固定重复次数取结果已声明。
- 窗口内 `SELECT COUNT(*)` 走完整 pipeline：当前读臂无闸门消费点（已核实）；若未来读路径加闸门点会死锁——T5 Stop 条件覆盖。
- `checkpoint_under_session_gate` 的 session_gate 锁守卫持至函数尾：`backup_to` 复用该函数则窗口随其返回结束（拷贝/取样需在函数内完成）或内联展开同序原语——组合方式（复用 vs 内联）属等价实现路径，Act 择一记录；约束是「回收/窄化发布/pending-group 判定/quiesce/九步序不变」+「quiesce 后错误路径先 resume」。
- S2 真值基准：以备份前重开源库（恢复重放后）的观测行数为真值，副本与源双边比对同一真值，不引入第二真值源。
- `backup_to` 只处理主库文件（ATTACH 附加库备份是 Non-goal）；附加库打开状态下主库备份语义不受影响（未决组经守卫拒绝，已决组不阻断）。
- 加密库 backup 需持钥会话（`open_with_key` 读写打开）；`backup_to` 本身不接触钥（字节拷贝），钥只在打开与副本验证段消费。

## Act Response

- Status: reported

### 实际改动

**T5（`Database::backup_to` 停写窗口与写闸门）**
- `src/database.rs`：`Database` 新增 `pub(crate) write_gate: Arc<tokio::sync::Mutex<()>>` 字段（`session_stats` 之后、`encryption_key` 之前），`assemble` 唯一构造点装配（读写/只读/内存三臂同构造链，克隆共享同一 `Arc`）。新增 `pub struct BackupSummary { pub table_rows: BTreeMap<String, u64> }` + `total_rows()`（ViewMeta 之后）。新增 `pub async fn backup_to(&self, dest: &Path) -> Result<BackupSummary>`（`checkpoint_under_session_gate` 之后）：四守卫（readonly / `:memory:` / 未决组 / dest 已存在——`StorageError::ExecutionError` 点名，任何一步零文件副作用）→ 取 `write_gate` → `ResumeOnDrop::arm` → 取 `WALBuffer::session_gate` → `reclaim_abandoned_implicit_transactions` → `publish_committed_narrowings` → 未决组复判（复判命中同文案拒绝，零文件副作用）→ `quiesce_for_checkpoint` → `manager.checkpoint` 九步原样消费（零工作早退路径不动，两态副本均完整）→ `tokio::fs::copy(self.path(), dest)` 字节级拷贝 → `sample_table_rows()`（私有 helper：`catalog().scan_tables()` 基表枚举 + `table_row_count` 经既有执行通道 `SELECT COUNT(*) FROM "<表>"`）→ `resume_after_checkpoint` → `disarm`（quiesce 之后任何错误路径先 resume 再返回；session 闸门在 resume 前随内层作用域释放）。箱内单测 `backup_to_rejects_pending_groups_without_side_effects`（S9 未决组臂——`register_pending_group` 为 `pub(crate)`，外部测试不可达）。
- `src/pipeline.rs`：写形状分类单源 `write_plan_kind(plan) -> Option<&'static str>`（15 臂自 `readonly_rejection` 逐字迁移，防御臂与注释原样保留）；`readonly_rejection` 改为消费该单源——25006 文案、SQLSTATE、触发集合逐字节不变。两叶 `execute_stage_routed` / `execute_stage_in_tx_routed` 改为公开委托壳 + 私有 `_gated` 实现体（公开签名不变）；`WriteGatePolicy::{Acquire, Held}`——写形状计划在 `readonly_rejection` 消费点之后同点取 `database.write_gate`、guard 随函数作用域持至语句执行完成；InsertSelect 归一递归两处（两叶各一）以 `Held` 进入（外层已持闸门，tokio Mutex 非重入不得重取）；读计划与 `open_rows`（`prepare_cursor_plan`）不取闸门。锁序全局唯一 `write_gate → session_gate`（语句路径 commit 侧同序；CALL handler 经 `OperationContext::write_row` → `create_executor_from_plan` 直达执行器不回两叶——执行前核读确认无重入面）。
- 新增 `tests/backup_test.rs`（5 测，全部先行建立并观察 RED）：`backup_to_produces_complete_copy_under_concurrent_write`（First test，S5/A6，内置固定重复 20 次）、`backup_after_crash_tail_matches_reopened_truth`（S2，真值=重开源库观测行数）、`backup_to_rejects_readonly_memory_and_existing_dest_without_side_effects`（S9 三类 + S10）、`backup_to_future_drop_recovers_flush_loop`（S4/A8，20 次，dest 出现后 abort → 超时护栏内写落地）、`backup_yields_to_inflight_autocommit_dml_without_deadlock`（S6/A8，20 次，summary=基线+1 双侧一致）。

**T6（CLI `rtsql backup` 子命令与备份验证）**
- `src/cli/mod.rs`：`Command::Backup { db, dest }` 变体（doc 即「停写窗口 + 默认自带验证 + 非零退出点名」语义）+ `execute_command` 分派臂 + `lifecycle_db_target` 归组（`:memory:` 全局守卫自动覆盖 exit 2）；口令通道落既有 `_` 臂（`--key`/`--password-file`/`RTSQL_KEY` 自动穿线）。退出码矩阵零新增类别。
- `src/cli/lifecycle.rs`：`integrity_finding_lines(&IntegrityReport)` 渲染单源抽出（`check_db` 改消费，输出逐字节不变）；新增 `backup_db(db, dest, key, lock_wait)`：`resolve_existing_db` 源（缺失既有面 exit 1）→ dest 沿 `resolve::resolve_db_path`（裸名集中存储、含 `/` 直开）→ 阶段 1 `execute_command_inner` 读写打开（占用经 `open_error_status` 既有 `DatabaseLocked` 面 **exit 4**），work 闭包 `db.backup_to(dest)`，失败 `General("backup failed: {e}")` exit 1、成功经 `Arc<Mutex<Option<_>>>` 槽位带出 `BackupSummary` → 阶段 2 `execute_command_inner_mode` 副本只读打开（走 000 打开检测面——外来/残缺伴生按既有面点名拒绝）→ `verify_backup_copy`：`check_integrity`（error 级 finding 行 stdout 渲染 + General 点名计数）→ 副本表集合比对（副本多出的表点名）→ 逐表 `SELECT COUNT(*)` 比对（`backup verification failed: table '<t>' row count mismatch: backup N, copy M`）→ 成功恰一行 `backup ok: <N> tables, <M> rows, integrity verified` exit 0。验证失败源库与副本零改动（副本残留磁盘，重跑因目标存在拒绝）。
- 新增 `tests/backup_cli_test.rs`（6 测，全部先行建立并观察 RED，真实子进程沿 `check_command_test` 夹具纪律）：`backup_locked_source_exits_4`（First test，S8/A9：in-process 持锁 + `RTSQL_BUSY_TIMEOUT=0` → exit 4 点名源路径，副本零产生）、`backup_verifies_integrity_and_row_counts`（First test，S1/A10 全链路：双表 8 行 → exit 0 一行汇总含 `2 tables`/`8 rows`/`integrity`，副本独立 `rtsql check` 干净）、`backup_dest_exists_exits_1_and_rerun_is_refused`（S10 + S3：预置 sentinel 零覆盖点名 + 真实产物重跑被拒）、`backup_verification_rejects_foreign_companion_next_to_copy`（S12：外来谱系 `.wal` 拼副本名 → exit 1 `foreign or orphan` 点名副本路径，副本残留、重跑同面）、`backup_encrypted_source_and_wrong_key_matrix`（S7，cfg crypto：同钥 exit 0 + 汇总行、错钥 exit 5 且副本零产生）、`help_lists_backup_usage`（Preserve：`--help` 含 backup）。

**T7（README 双语备份段修订）**
- `README.md` / `README.zh-CN.md` 对应段同步修订四块：① `rtsql backup` 用法（源独占锁 + 停写窗口语义、dest 裸名/路径解析、已存在拒绝不覆盖、默认自带验证无跳过开关、两条样例命令）；② 验证语义（副本只读打开走 000 检测面 + integrity 扫描 + 逐表行数比对、成功恰一行汇总 exit 0、失败 exit 1 点名 finding 或差异表与两侧行数、失败副本残留重跑被拒、锁 4 / 钥 5 / 同钥穿线、视图不参与计数）；③ 文件族配对规则 enforcement（配对锚 = 头盐、外来谱系 WAL / 外来陈旧位点 / 残缺尾部打开点名、孤立或拼错名不静默信任、备份副本单一 `.db` 无伴生依赖）；④ 手工恢复路径（副本 `.db` 放回原名随源 `.wal` 重放自洽——备份窗口强制 checkpoint 保证副本即位点态；文件族规则继续适用）+ v2 兼容注记（旧二进制按 newer file version 拒绝；加密副本同密文同钥）。CLI surface 表双语各增 `backup` 行（退出码矩阵与解析语义）；既有风险测量表与 schema 持久段零改写（schema 段尾句 backup 建议随新入口对齐——双语同改）。

### 与计划的偏差（均非实质，无阻塞）

1. **窗口组合方式选「内联展开同序原语」**：`checkpoint_under_session_gate` 的 session 闸门持至函数尾，拷贝/取样须在窗口内完成；Plan Risks 预授权「复用 vs 内联」两择。回收 → 窄化发布 → 未决组复判 → quiesce → 九步序与该函数逐项一致；九步经 `manager.checkpoint` 原样消费，未触其内部与位点契约。
2. **`BackupSummary` 具体形态**：struct + `BTreeMap<String, u64>` + `total_rows()`（Plan 声明非实质留给 Act；T6 验证段按同名基表比对 + 汇总行消费，实质约束满足）。
3. **守卫错误变体选 `StorageError::ExecutionError`**（Display 无前缀载体，点名文案完整直达；Gate 2 已注明变体选择属非实质局部路由，消息点名为实质要求）。
4. **写形状单源以 `write_plan_kind -> Option<&'static str>` 落位**（返回 kind 名，`readonly_rejection` 与闸门各自消费同一判定）；`readonly_rejection` doc 原文「13 个写变体」计数陈旧，随抽出改为不计数的「写变体」表述——实测 15 臂以清单为准（Plan Investigation Facts 对 design D6 同一面已勘误）。
5. **CLI 两阶段摘要传递**：work 闭包返回面为 `ExitStatus`，验证段需要窗口内逐表行数——摘要经 `Arc<Mutex<Option<Result<BackupSummary, String>>>>` 槽位带出（`execute_command_inner` await 到 work 结束后读取；Task Definition 未指定传递方式，非实质装配选择）。
6. **InsertSelect 归一递归的闸门处理**：两叶递归点若复取闸门即自死锁（tokio Mutex 非重入）——Task Definition 的「两叶入口取闸门持至语句完成」以 `WriteGatePolicy::Held` 落地：外层 InsertSelect 调用取闸门并持至整条语句（含归一后的写）完成，递归不重取。语义与执行依据一致（写形状在入口等待、无脏页、无死锁），实现形态为等价局部选择。

### 自检发现（Gate 3）与已修复

- 首次 T6 实现编译失败（`src/cli/lifecycle.rs` `Arc` 未导入，2 错）——实施期编译错误，改 `std::sync::Arc` 全路径后消除，未进入验证。
- 完整 diff 自查：8 文件全部落在 T5/T6/T7 目标面（database.rs、pipeline.rs、cli/mod.rs、cli/lifecycle.rs、两份 README、两个新测试文件），无计划外修改、无调试残留、无身份证明机制或判定层。
- 既有面零触碰核对：`check_db` 输出经渲染单源抽取后逐字节不变（check_command_test 11/11 零断言变化见证）；`checkpoint_under_session_gate` 及其三个既有消费点零触碰；25006 面逐字节不变（readonly_session_test 15/15 零断言变化见证）。
- 遗留 Minor：`verify_backup_copy` 的 integrity error / 行数不一致两臂为防御实现，无可自动化直达场景——副本与验证在同一条命令内紧邻，字节级拷贝后不一致需磁盘级损坏注入；GREEN condition 声明的可自动化面（S12 外来伴生）已锁定，两臂文案经实现核对与 Acceptance A10 表述一致。不构成 Acceptance gap。

### 验证命令与实际结果（全部 `--test-threads=1` 串行）

- T5 RED：`cargo test --test backup_test -- --test-threads=1` → 编译失败 **7 错**（`no method named 'backup_to' found for struct 'Database'`，tests 3 处 + lib 单测同因）。
- T5 GREEN：同命令 → **5/5 ok**（9.34s；S5/S2/S4/S6 四个并发/时序类均为内置固定重复 20 次形态，首跑全绿，无复核）。
- S9 未决组臂：`cargo test --lib backup_to_rejects_pending_groups -- --test-threads=1` → **1/1 ok**。
- 25006 面见证：`cargo test --test readonly_session_test -- --test-threads=1` → **15/15 ok**（零断言变化）。
- T6 RED：`cargo test --test backup_cli_test -- --test-threads=1` → **0 passed / 6 failed**（`backup` 子命令缺失：clap `unexpected argument` / `unrecognized subcommand`，exit 2）。
- T6 GREEN：同命令 → **6/6 ok**（1.70s；占用 exit 4 点名源路径、S1 一行汇总、S10/S3、S12 `foreign or orphan` 点名、S7 加密/错钥 exit 5、`--help` 含 backup，全部真实子进程观察）。
- T7 人工核对（Task Definition 最短步骤：构建 → 逐条执行 README 备份段样例 → 比对输出）：`rtsql new demo` + 建表插 2 行后，`rtsql backup demo demo-backup` → stdout `backup ok: 1 tables, 2 rows, integrity verified`、EXIT=0，副本落位 `$RTSQL_HOME/db/demo-backup.db`（裸名解析所见即文案）；路径版样例 → 同一行汇总 EXIT=0；重跑同命令 → stderr `backup failed: backup destination already exists: /tmp/.../demo.db`、EXIT=1（JSON 渲染面）；副本独立 `rtsql check` → `check ok: 4 pages scanned, no corruption found` EXIT=0；副本 `SELECT COUNT(*) FROM t` → 2。所见与双语四块文案一致；`--help` 面由 `help_lists_backup_usage` 自动见证。
- 受影响回归集（Iteration 001 完成判据批）：`cargo test --lib -- --test-threads=1` → **565 passed / 0 failed / 1 ignored**（Iteration 000 基线 564 + 本 Cycle 新增 pending-group 单测）；`cargo test --test backup_test --test backup_cli_test --test wal_pair_integrity_test --test readonly_session_test --test checkpoint_test --test checkpoint_command_test --test database_file_lock_test --test busy_timeout_test --test check_command_test -- --test-threads=1` → **9 目标 78/0**（backup_cli 6、backup 5、busy_timeout 18、check_command 11、checkpoint_command 6、checkpoint 2、database_file_lock 8、readonly_session 15、wal_pair_integrity 7）。
- no-crypto 编译面：`cargo check --no-default-features` → 零警告（仅环境级 cargo `config` 弃用提示，非代码）。
- 沿用结论：Starting point 引用 Iteration 000 最终 Act Response（fc16099）与 accepted Review（9acaaf1）——其覆盖代码被本 Cycle 改动触及的面（database.rs 打开语义、WAL 配对面）已由本批受影响集（lib + wal_pair_integrity + readonly_session）当轮重新覆盖，无未失效沿用项被跳过。

### Acceptance 对照

- A6 ✓（First test 20 次固定重复：副本含窗口态基线、无窗口内并发行、Summary=窗口态、备份返回后写落地；S2 尾部态副本行数 = 重开源库真值 15）。
- A7 ✓（readonly / `:memory:` / 未决组 / dest 已存在四类点名拒绝，零覆盖、零部分产物、零文件副作用——外部测试三类 + 箱内单测未决组臂 + CLI dest sentinel 零覆盖）。
- A8 ✓（S4：dest 出现后 abort → 20 次重复刷盘循环恢复、超时护栏内写落地可见；S6：20 次重复在途 auto-commit DML 先提交、backup 排其后、summary=4 双侧一致、无死锁）。
- A9 ✓（CLI 真实子进程：源被占用 exit 4、stderr 点名源路径与 `database is locked`；dest 裸名解析经 README 人工样例落位 `$RTSQL_HOME/db/` 实证、路径直开经测试实证）。
- A10 ✓（干净库 exit 0 + 汇总行 + 副本独立 check 干净；副本外来伴生 `foreign or orphan` 点名 exit 1、残留重跑被拒；dest 已存在/重跑点名 exit 1 零覆盖；错钥 exit 5；副本打开全程走 000 检测面；`serve` 运行期占用与普通会话占用同走 advisory 独占锁通道——同一 `DatabaseLocked` 面）。
- A11 ✓（双语四块齐全、样例命令当轮真实执行输出与文案一致、`--help` 含 backup、v2 兼容注记与配对规则在档）。

Persisted Evidence：none（Plan 声明省略；未创建 evidence 目录）。

Experience Candidates：无（本 Cycle 无 change 范围外实质缺陷发现，无可登记 Runbook 路径）。

未解决问题：无阻塞；遗留 Minor 见自检节。

## Plan Review

- Review Result: accepted

**Findings**

独立检查：完整阅读 `86b4a52` diff（9 文件：database.rs、pipeline.rs、cli/mod.rs、cli/lifecycle.rs、两份 README、backup_test.rs、backup_cli_test.rs、本 Cycle 文件），逐项核对 Act Response 声明与代码一致；Act 已报告且覆盖未失效的验证结论直接沿用（来源：本 Cycle Act Response › 验证命令与实际结果——lib 565/0/1、受影响批 9 目标 78/0、readonly_session 15/15、check_command 11/11、CLI 真实子进程 6/6、no-crypto 零警告；被覆盖代码在本结论产生后未变化）。按九个重点的检查结果：

1. **窗口序（重点①）**：`backup_to`（database.rs:1595 起）守卫四类 → `write_gate.lock()` → `ResumeOnDrop::arm` → `session_gate().lock()` → 回收 → 窄化发布 → 未决组复判 → `quiesce_for_checkpoint` → `manager.checkpoint(|| current_tx_id)`（与 `checkpoint_under_session_gate` :1567 同一闭包形态，九步原样消费）→ `tokio::fs::copy` → `sample_table_rows` → `resume_after_checkpoint` → `disarm`——与 design D5/D6 声明逐项一致。错误路径 resume 先于返回；`resume_after_checkpoint` 幂等（buffer.rs:382 仅清 paused 标志），quiesce 之前失败路径调用无害。窗口阻塞面核实：新写语句在两叶入口等 `write_gate`（pipeline.rs 两叶），提交在 session_gate 等（transaction/manager.rs:122），`close`/显式 checkpoint/自动水位经 `checkpoint_under_session_gate` 等 session_gate（database.rs:1533）——全部与窗口同序或仅单闸门，无反向获取点；读语句与只读打开不取闸门不受阻。与 SNAPSHOT 记载的九步持有面交互成立。
2. **WriteGatePolicy::Held（重点②）**：两公开壳默认 `Acquire`；InsertSelect 归一递归两处以 `Held` 进入（pipeline.rs 递归点），外层 guard 持至整条语句完成，tokio Mutex 非重入下无自死锁；CALL 编排臂经 `OperationContext::write_row` 直达执行器不回两叶（无重入面），且 CALL 计划本身在叶入口取闸门覆盖其内部写。既有写路径零影响：公开签名不变、读计划与 `prepare_cursor_plan` 不取闸门、readonly_session_test 15/15 零断言变化（25006 面逐字节不变的见证）。
3. **占用判定与 busy-timeout（重点③）**：`backup_db`（lifecycle.rs）传 `lock_wait` 进 `execute_command_inner` → 读写打开 advisory 独占锁 → 预算耗尽 `StorageError::DatabaseLocked`（file_storage.rs:191）→ `open_error_status` → `ExitStatus::Locked` → exit 4。`--busy-timeout`/`RTSQL_BUSY_TIMEOUT` → `lock_wait` 既有通道（cli/mod.rs:124/:392）自动覆盖。`backup_locked_source_exits_4` 以 `RTSQL_BUSY_TIMEOUT=0` 真实子进程实测 exit 4 点名源路径。
4. **副本验证链（重点④）**：阶段 2 `execute_command_inner_mode(&dest, key, true, false, …)`——readonly=true/in_memory=false（签名核实 mod.rs:1081），副本打开走 000 检测面 → `check_integrity` 经 `integrity_finding_lines` 渲染单源（`check_db` 改消费同一函数，check_command_test 11/11 零断言变化见证输出逐字节不变）→ 副本表集合比对（多出的表点名）→ 逐表行数比对（点名差异表与两侧计数）→ 非零退出。dest 解析沿 `resolve_db_path`；sentinel 零覆盖测试 + 真实产物重跑被拒（S3 同面）。S12 外来伴生：外来谱系 `.wal` 拼副本名 → exit 1 `foreign or orphan` 点名副本路径（R2/R3 打开期拒绝面实测）。
5. **加密面（重点⑤）**：`key` 参数穿线两阶段（备份开库 + 副本验证开库）；同钥 exit 0 / 错钥 exit 5 矩阵实测（`InvalidKey` 既有面）；副本为字节级拷贝同密文。56B/88B 位点与 v2 头由 Iteration 000 交付、本 Cycle 未触其编解码（lib 批 + wal_pair_integrity 7/7 受影响集重盖）。
6. **未决组拒绝臂（重点⑥）**：初始守卫 + 窗口内复判（窄化发布后、quiesce 前）双层；箱内单测 `register_pending_group(7)` → 点名拒绝零副作用，注销后备份成功（`register_pending_group` pub(crate) 故落箱内——合理）。组协议窗口语义核实：auto-commit DML 触发的组提交全程持 `write_gate`（语句叶入口覆盖至 commit），窗口期间无法插入；显式事务 COMMIT 的 `commit_group` 准备段不经 write_gate，理论可与窗口交错——但该暴露面与既有 `checkpoint()`/`close()` 路径逐字节同构（`checkpoint_under_session_gate` 同样的「复判 → quiesce → 九步」序，未决组登记先于准备记录追加的截断窗口在 ms60 已按先落册后落记录处置），属既有路径继承而非本 Cycle 引入；且暂停期准备记录由恢复后刷盘同批承载（buffer.rs:240 注记），无新增截断风险。非阻塞、非本 change 范围，作为观察记录（见下）。
7. **取样面（重点⑦）**：`sample_table_rows` 在窗口内拷贝后执行——`scan_tables()` 枚举 `kind == Table` 基表，视图（ViewMeta 不进 catalog）与系统表（读源虚拟注册）天然不参与；Summary = 窗口态由 First test 断言（summary=5、窗口内并发行落库后源=6、副本=5）见证。并发 20 次固定重复 × 3 场景判定充分：断言全部落在可观察结果（副本行数、Summary、备份返回后写落地、无死锁超时护栏），不断言内部时序，符合计划声明的判定形态。
8. **遗留 Minor 分类（重点⑧）**：`verify_backup_copy` 的 integrity-error / 行数不一致两防御臂无可注入面——副本与验证同命令紧邻，字节级拷贝后不一致需磁盘级损坏注入。分类为「防御实现 + 非 Acceptance gap」正确：A10 的可自动化面（S12 外来伴生、S10/S3、错钥）已全部锁定，两臂文案与 A10 表述一致。记录质量合格（自检节写明原因与覆盖边界）。接受为遗留 Minor，不要求返工。
9. **README（重点⑨）**：双语四块文案与实现逐条核对一致——汇总行格式（`backup ok: <N> tables, <M> rows, integrity verified`）与 `verify_backup_copy` 格式串一致；exit 1/4/5 矩阵、dest 解析语义、默认自带验证无跳过开关、配对规则 enforcement、手工恢复路径（窗口强制 checkpoint 保证副本即位点态）、v2 兼容注记均与代码及 design D12 一致；CLI surface 表补行与退出码矩阵一致；样例可执行性由 Act 当轮真实执行见证（T7 人工核对记录）。

**偏差分类**：Act Response 记录的六项偏差全部核实为非实质——①内联展开同序原语（Plan Risks 预授权「复用 vs 内联」两择，序逐项一致）；②`BackupSummary` 形态（Plan 声明非实质留给 Act，实质约束满足）；③守卫错误变体 `ExecutionError`（Gate 2 注明非实质局部路由，点名实质要求满足）；④`write_plan_kind -> Option<&'static str>` 等价单源 + doc 计数陈旧随改（Plan Investigation Facts 对同一面已先勘误，15 臂以清单为准）；⑤摘要槽位 `Arc<Mutex<Option<_>>>`（装配细节，Task Definition 未指定）；⑥`Held` 防重入（语义与执行依据一致）。**无 Plan 遗漏、Plan 错误、Act 偏离、现状变化或新证据构成的实质偏差；无阻塞 finding。**

**非阻塞观察（非本 change 范围）**：发现 6 所述显式事务 COMMIT 准备段与停写窗口的理论交错面，与既有 checkpoint 路径同构、先于本 change 存在，不构成本 Cycle 的 Issue 候选登记条件（无新缺陷引入）；如后续需要硬化（如组准备段纳入写闸门），属 ms60 组协议域的独立工作，此处仅记录。

**Evidence**

- diff 检查：`git diff 9acaaf1..86b4a52`（9 文件全文阅读）；`src/database.rs:1595-1700`（backup_to/sample_table_rows/table_row_count/箱内单测）、`src/pipeline.rs`（WriteGatePolicy/两叶 gated 壳/递归 Held/write_plan_kind）、`src/cli/lifecycle.rs`（integrity_finding_lines/backup_db/verify_backup_copy/copy_row_count）、`src/cli/mod.rs`（Backup 变体/分派/lifecycle_db_target/open_error_status :942/execute_command_inner_mode :1081）、`src/wal/buffer.rs:369-399`（quiesce/resume 幂等）、`src/wal/checkpoint.rs:402-460`（九步/零工作早退）、`src/transaction/manager.rs:88-140`（begin 无闸门/commit session_gate）、`src/transaction/group.rs:242-280`（先落册后落记录）、`src/storage/error.rs:13`（DatabaseLocked Display）。
- 验证结论沿用：本 Cycle Act Response › 验证命令与实际结果（当轮真实运行，被覆盖代码产生后未变化）——backup_test 5/5（含 20 次固定重复 ×4 场景）、backup_cli_test 6/6（真实子进程）、readonly_session 15/15、check_command 11/11、lib 565/0/1、受影响批 9 目标 78/0、no-crypto 零警告、README 样例人工执行输出记录。

**Follow-up Decision**

接受（accepted）：A6–A11 全部满足且有当次运行证据；九项重点检查无实质偏差；六项偏差均非实质且符合 Plan 预授权或等价实现边界；一项遗留 Minor（两防御臂无可注入面）分类正确、不构成 Acceptance gap、不要求返工。Iteration 001 完成，展开 Iteration 002（单写者守卫复现与形态裁定）。

**Next Cycle**

None

**Next Iteration**

.agents/changes/ms62-quiesced-backup-and-single-writer-guard/iterations/002-single-writer-guard/000-initial.md
