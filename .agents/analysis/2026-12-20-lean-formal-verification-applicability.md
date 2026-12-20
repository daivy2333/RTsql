# RTsql 模块 Lean 形式化验证适用性评估

> 采集日期: 2026-12-20
> Captured revision: 2e5b76f14aee84d9f54581a0b9a5d17b315d7eaf（master，工作区干净；本文只读采集，不修改产品代码）
> See also: [业务功能面、代码架构审计与开发阶段分析](2026-12-17-business-surface-and-architecture-audit.md), [开源方向与自研 Server 协议](2026-12-15-product-direction-and-server-protocol.md)

## 目标与范围

为 RTsql 的 13 个模块（MOD01–MOD13，来自 `.agents/docs/modules/`）评估模块级 Lean 4 形式化验证的适用面、最小可验证契约、候选定理、Rust 实现对齐方式、Mathlib 依赖需求、`formal/` 工作区落地要求、目标依赖与并行分组、可复用测试 oracle、风险与不可声称范围，供 `milestone-planner` 排期和 `plan` 建 change 直接复用。

用户已裁定的三项前提（本文只在前提下评估，不另提替代路线）：

- 依赖策略：`formal/` 工作区引入 Mathlib。
- 验证深度：契约模型 + 定理 + 差分/属性测试对齐。
- 模块范围：先做适用性评估再据结论排期；CLI 与网络等 IO 为主模块只覆盖其纯逻辑部分。

评估基准与约束：

- 项目入口信息以 [`.agents/docs/SNAPSHOT.md`](../docs/SNAPSHOT.md) 为准：RTsql v0.2.0，Rust 2021 edition，sqlparser-rs 0.44。
- 路线取 [`.agents/docs/tasks.md`](../docs/tasks.md) 与 `.agents/docs/milestones/` 现状；本次不评价路线取舍。
- 环境事实（派发提供，未重复探测）：Lean 4.37.1、Lake 5.0.0 位于 `/home/daivy/.elan/bin`；网络可达 github.com 与 release.lean-lang.org；磁盘可用约 827G；内存 7GB（可用约 3GB）；CPU 32 线程；本机无 Mathlib 缓存、无 `lake-manifest.json`。本地实际执行 `lean --version` / `lake --version` 复核为 Lean 4.37.1、Lake 5.0.0。
- 并行变更：MS68（可串行化隔离）在独立 worktree `/home/daivy/orca/workspaces/RTsql/2026-12-14-ms68-serializable-isolation`（分支 `changes/2026-12-14-ms68-serializable-isolation`，基线提交已前进到 `928feac`）实施中，改动面为 `src/transaction/`、`src/database.rs`、`src/pipeline.rs`、`src/storage/error.rs` 与 `tests/serializable_isolation_test.rs`。本文只引用这些模块的公开行为面（写闸门、隔离级别、事务会话 API）；不修改该 worktree，不对该变更实施期结论下断言。其落地后的契约基线须由后续 change 重新对照。
- 范围边界：只做文档评估。未运行任何项目 `cargo test`、`cargo build`、`clippy`、fuzz 或 benchmark；未建立 `formal/` 工作区；未引入或构建 Mathlib。本地只做了版本查询、Git 元数据抓取（临时目录 `/tmp/mathlib-meta`）和 `/tmp` 下 Lean 选项小样本验证（已删除）。
- 答案索引：Q1、Q2、Q4、Q5、Q6 与推断/未确认项见「已确认事实、推断与未确认项」；Q3、Q7 见「测试、验证入口与影响面」；Q8 与失败路径见「边界与失败路径」。

## 已确认事实、推断与未确认项

### 环境与工具链事实

- [已确认] 本地 `lean --version` 输出 `Lean (version 4.37.1, x86_64-unknown-linux-gnu, commit 6be762c...)`；`lake --version` 输出 `Lake version 5.0.0-src+6be762c (Lean version 4.37.1)`。
- [已确认] Mathlib4 仓库存在 tag `v4.37.1`（`git ls-remote --tags https://github.com/leanprover-community/mathlib4.git` 命中 `refs/tags/v4.37.1`）；该 tag 的 `lean-toolchain` 为 `leanprover/lean4:v4.37.1`，与本地工具链一致。
- [已确认] Mathlib4 `v4.37.1` 的 `lakefile.lean` 设置 `fixedToolchain := true`、`platformIndependent := true`、`restoreAllArtifacts := true`，并声明依赖 `batteries`、`Qq`、`aesop`、`proofwidgets`、`importGraph`、`LeanSearchClient`、`plausible`；`lake-manifest.json` 另含 `Cli@v4.37.0`。其 `README.md` 记载缓存命令 `lake exe cache get`（缓存损坏时可 `lake clean` 或 `rm -rf .lake` 后重试，强制重下用 `lake exe cache get!`）。
- [已确认] 本地 Lean 4.37.1 实测：`set_option autoImplicit false` 加 `set_option warningAsError true` 时，`theorem ... := by sorry` 被报告为 `error: declaration uses 'sorry'`，因此「`sorry` 作为失败条件」可由 Lean 原生选项实现，无需包装脚本。
- [已确认] 本地 `lake --help` / `lake build --help` 未暴露 jobs/线程数选项（`lake build -j 1` 报 `unknown short option '-j'`）；Lake 5.0.0 的内部并发限制方式未确认，需在 `formal/` 初始化 change 中查证并写入 Runbook。

### Q1 逐模块适用性判定

判定标准：纯逻辑、状态机、不变量、数据结构、错误语义、解析/计划规则可建模；IO、网络、UI、FFI、性能、并发调度、进程/文件生命周期与真实加解密必须留在普通测试。结论分「适用」「部分适用」；所有模块均有明确排除面。

| 模块 | 结论 | 适合形式化的边界与符号位置 | 必须留在普通测试的排除面 |
|---|---|---|---|
| MOD01 database（`src/database.rs`） | 部分适用 | 写闸门准入/持有状态机（`write_gate`、`acquire_write_gate`、`acquire_write_gate_shared`、`tx_write_gate_held`、`register_tx_write_gate`、`release_tx_write_gate`、`commit_dispatch` / `rollback` 的守卫释放序）；参与库登记表每逻辑事务每库至多一个（`in_tx_participants` 的 get/register/take）；`has_pending_groups` 门控；打开模式与只读/内存约束；`backup_to` 前置拒绝与 `BackupSummary::total_rows` | 文件 advisory 锁、WAL/恢复/checkpoint 磁盘 I/O、备份 `fs::copy` 与 fsync、KDF/加密、Tokio 定时与调度公平性、future 取消/崩溃一致性、诊断耗时采集 |
| MOD02 pipeline（`src/pipeline.rs`、`src/plan_cache.rs`） | 部分适用 | 入口决策表：`readonly_rejection` + `write_plan_kind`（15 个写变体）、`is_row_producing`、`dml_write_target`、`multi_statement_rejected`、`parse_stage` 空 SQL 42601、显式事务 DDL 拒绝集（`execute_stage_in_tx_routed_gated` 的 0A000 各臂）、`storage_error_sqlstate`、`PlanError::sqlstate`；计划缓存键归一化 `normalize_sql_key`、`is_cacheable`、`bump_schema_version`、`plan_cache.clear` 策略；隐式 DML 事务包裹与失败回滚的抽象顺序（DML 臂 `begin`/`commit`/`rollback`） | sqlparser 解析本身、计划构建/代价/执行器内部、执行器创建与执行效果、异步 ATTACH 打开与跨库路由 I/O、DashMap 内部并发、事务提交 WAL 持久化、查询内存预算实际分配、诊断计时 |
| MOD03 parser（`src/parser/`） | 适用（规则内核） | 占位符计数/按 SQL 文本序编号/幂等/形态拒绝（`placeholder.rs`：`count_placeholders`、`assign_placeholder_indices`、`placeholder_index`、`Walker`）；事务与 ATTACH 语句分类（`planner/mod.rs`：`classify_transaction_statement`、`classify_attach_statement`）；关联外层引用判定（`binding.rs::is_outer_reference`）；CHECK 深度守卫与语法域拒绝/改写（`check.rs`：`check_expr_depth`、`walk_check_expr`、`compile_check`）；FK MATCH 词法点名（`fk_match.rs::foreign_key_match_spelling`、`ast.rs::parse_sql` 的失败后扫描）；RENAME 视图/CHECK 文本定点改写（`rewrite.rs`）；DEFAULT 声明期校验（`ddl_dml.rs::validate_default_value`）；`PlanError::sqlstate` 分类表 | sqlparser 0.44 的 tokenizer/parser/AST `Display` 本身（外部依赖行为不作 Lean 证明对象）、全部规划器分支与优化器、目录查询、错误文案逐字节格式、分配与性能 |
| MOD04 executor（`src/executor/`） | 适用（纯语义内核） | SQL 三值谓词（`predicate.rs`：`Ternary`、`fold`、`ComparisonPredicate::evaluate_ternary`、`LogicalPredicate::evaluate_ternary`、`LikePredicate`、`like_match`、`IsNullPredicate`、`NotPredicate`）；`Value` 相等/序/算术/小数规范形（`value.rs`：`Value::equals`、`gt/lt/ge/le`、`add/div/lt_agg`、decimal canonical）；日期时间日历与写入强制转换（`datetime.rs`：`parse_date`、`format_date`、`parse_timestamp`、`format_timestamp`、`trunc_ts`、`datediff`、`add_months_ymd`、`add_interval_to_date/ts`、`coerce_datetime_write`）；聚合累加器（`aggregate.rs`：`AggregateState::{new,update,finalize}`）；排序比较器与稳定性（`sort.rs::compare_values`）；去重/集合/窗口/递归 CTE（`distinct.rs`、`set_operation.rs`、`window.rs`、`recursive_cte.rs`）；约束门与写入决策（`insert.rs` 的 `gate_pk_value`/`gate_unique_values`/`value_matches_column`、`upsert.rs::prepare_row`/`arbitrate`、`evaluate_check_gate`、`foreign_key.rs` 的 action 矩阵）；查询内存账本（`query_budget.rs::QueryBudget::{charge,release}`） | 页/行 I/O、索引树维护写入、WAL 与版本元数据修改、异步执行器驱动与取消、真实字节/内存分配、错误文案、性能、连接顺序代价校准（MOD12 只建模算法）、SQL 规划 |
| MOD05 storage（`src/storage/`） | 适用（格式/抽象不变量） | 槽页布局与槽操作（`page_format/slotted_page.rs`：`SlottedPageHeader`、`slot_payload_in_bounds`、`add_slot_inner`、`delete_slot`、`update_slot_in_place`、`free_space`）；元组编解码（`page_format/tuple.rs`：`compute_tuple_size`、`serialize_tuple`、`deserialize_tuple_width`、`deserialize_tuple`、`overlay_row_defaults`）；溢出定位符/分块/页校验（`page_format/overflow.rs`：`encode_locator`、`decode_locator`、`chunk_plan`、`build_overflow_page`、`parse_overflow_page`）；`Key` 的 32 字节定长相等/序（`page_format/key.rs`）；文件头编解码与拒绝规则（`file_header.rs::encode/decode`）；页可见性摘要哨兵（`page_visibility.rs::PageVisibilityInfo::all_invisible_for`）；目录行编解码与二级索引 generation 尾段（`catalog.rs`：`serialize_catalog_row`、`deserialize_catalog_row`、`serialize_catalog_column_row`、`deserialize_catalog_column_row`、`write_secondary_generation_tail`、`read_secondary_generation_tail`）；目录链遍历环处理抽象；BTree 抽象有序多重映射（`btree/btree.rs`、`btree/node.rs` 的 split/merge/redistribute 与 `MIN_KEYS = 46`）；页/树校验判据（`integrity.rs`：`check_data_page`、`check_tree_page`） | FileStorage 页读写、advisory 锁、AES-256-GCM/Argon2id 加密与 KDF 耗时、BufferPool 驱逐/刷盘/取消与异步调度、页分配/释放持久化与崩溃恢复、目录多页链实际写入 I/O、BTree 页面装载 I/O、损坏页注入测试本身 |
| MOD06 transaction（`src/transaction/`） | 适用（可见性/状态机） | 快照可见性（`snapshot.rs`：`Snapshot::new`、`statement_view`、`is_visible`、`is_visible_self`）；版本头生命周期与标记优先级（`version_chain.rs`：`VersionHeader::{new,commit,mark_deleted,mark_aborted,to_bytes,from_bytes}`，删除哨兵在 `commit` 中保留）；事务 id 单调分配与恢复推进（`tx_id.rs::TransactionId::{allocate,current,advance_past}`）；事务会话状态机与错误文案（`session.rs::TransactionSession::{begin,commit,rollback}`）；`TransactionState`（`manager.rs`）；组提交两阶段协议（`group.rs`：`GroupCoordinator::commit_group` 的准备落册→逐成员 `GroupPrepare`→主库 `GroupDecision`→分离 `commit_member`；取消守卫与终局规则）；页可见性摘要与快照判定（`page_visibility.rs`） | WAL 追加/刷盘/决议扫描 I/O、Tokio 锁/超时/取消 Drop 调度/分离 task 执行时序、磁盘版本链写入与页/索引恢复、崩溃恢复收敛时间、实际 `HashSet`/`RwLock` 实现；MS68 实施期改动结论（合并后重定基线） |
| MOD07 wal（`src/wal/`） | 适用（编码/协议状态机） | 记录类型映射与全变体编解码（`record.rs`：`WalRecordType` 0x01–0x0F、`WalRecord::{serialize,deserialize,serialize_with_lsn,deserialize_with_lsn}`）；帧布局与 CRC 错误分类；位点长度/格式分类（`checkpoint.rs`：`decode_loaded`、`parse_plain_site`、`CheckpointSite`）；checkpoint 九步协议的安全性规则（`CheckpointManager::checkpoint`：LSN 捕获后取水位、先刷脏页、为未结束事务补 `BeginTxn`、重写截断保留 `[lsn..)`、位点重置 0、零工作早退条件）；WAL 缓冲等待/批完成抽象协议（`buffer.rs::{append,append_commit_and_wait,append_and_wait_checked,do_flush}`）；恢复事务分类（`recovery.rs::full_recover` Step 1 与 1.25：Begin/Commit/Abort、GroupPrepare/GroupDecision 决议判定与错误面） | 文件读写/fsync/truncate I/O、AES-GCM 封帧与头盐配对、畸形长度上限的实际内存分配行为（只建模有界性命题，执行留给测试）、后台刷盘循环/定时/取消调度、redo 页与索引重建 I/O、掉电与撕裂写时序 |
| MOD08 diagnostics（`src/diagnostics.rs`） | 适用（观察/聚合纯函数） | 配置门控（`DiagnosticsConfig`、`ModuleSet::contains`、`Collect`）；事件上限保留最新与 `dropped` 计数、摘要上限丢弃最旧、SQL 文本截断 80 字符；`ScopeEnd`→`Severity` 映射（`severity_for`）；调用/独占耗时与等待累计（`WaitTotals::merge`、`StageNode::exclusive`、`close_stage` 的 Compute 扣减）；`render` 输出形状；`segment_metrics` 吞吐与最近秩 p95（`rank = (95n+99)/100`） | 真实 `Instant`/`Duration` 采集、task-local 阶段栈与跨任务等待槽、`Arc<Mutex>` 并发、语句丢弃/取消异步行为、Linux `ru_maxrss` FFI、stderr 输出副作用、性能开销、以及「不改变 SQL 结果/错误文本/SQLSTATE」的集成性质 |
| MOD09 dump_restore（`src/dump_restore.rs`） | 适用（字面量/DDL 渲染） | 字面量转义与标识符引号（`quote_ident`、`sql_literal`、`typed_datetime_literal`、`blob_sql_literal`）；列类型 SQL 名（`page_format::ColumnType::sql_name`）；建表 DDL 渲染顺序与可解析性（`create_table_sql`、`render_table_body`）；恢复前置空库判定（`ensure_restore_empty`）；失败分类与消息构造（`RestoreFailure`、`sql_failure_message`） | catalog/数据页读取、`select_all_rows` 执行、CLI/stdin/文件 I/O、断链告警依赖的真实数据页链状态、一致快照缺失（现状缺陷，不在模型证明范围）、与 CLI 子进程输出逐字节比较、大输出性能 |
| MOD10 cli（`src/cli/`、`src/main.rs`） | 部分适用 | 输出渲染纯函数（`cli/render.rs`：`render`、`render_rows`、`render_table`、`render_delimited`、`csv_escape`、`tsv_escape`、`truncate_cell`、`value_to_text`）；退出码映射（`cli/mod.rs::ExitStatus`→`ExitCode`，0/1/2/3/4/5/128+signal）；错误渲染分叉（`render_error`）；CSV 导入类型转换（`cli/lifecycle.rs::{csv_value,csv_field_guess}`）与分析纯函数（`compute_stats_rows`、`round2`、`json_number`、`column_min_max`、`column_percentiles`、`reservoir_sample`、`top_k_string`）；密钥缓存记录编解码/过期判定/文件名边界（`cli/key_cache.rs::{encode_record,decode_record,classify_expiry,cache_file_name}`）；纯路径解析规则（`cli/resolve.rs::resolve_db_path`） | clap 参数与环境变量解析、文件系统读写/原子改名/权限、Argon2id 密钥派生、信号与进程退出、TTY 检测、交互 REPL 会话、`serve` 启动、系统时钟、子进程生命周期、数据库锁与备份动作 |
| MOD11 network（`src/network/`） | 部分适用（纯编解码/映射；PG 协议按方向退役） | 类型化结果→响应映射（`protocol.rs::to_response`）；Request/Response 形状；PG 消息编码器（`pg_messages.rs`：`data_row`、`command_complete`、`error_response`、`row_description` 等帧布局）；`map_error_to_sqlstate` 映射表；PG Extended 纯解析/嗅探/切块（`pg_extended.rs`：`read_bind_payload`、`decode_parameter`、`sniff_parameter`、`chunk_rows`、`declared_oid`）；PG portal/statement 生命周期纯状态（若该协议保留） | TCP accept/读写、连接数信号量、优雅停机令牌、AsyncRead/Write 帧读取、TLS/认证（当前缺失，属新 server 范围）、超时/背压/网络生命周期、旧 PG 协议退役决定 |
| MOD12 table_stats（`src/table_stats.rs`） | 适用 | 会话统计汇总（`summarize`：`row_count`、`null_count`、`ndv`，缺列按 NULL、NULL 不入 ndv、`Value` 规范相等）；左深连接代价与叶序选择（`join_order::{order_cost,choose_left_deep_order}`、`LeafCard`、`EqEdge`、`LeftDeepChoice`：≤8 叶、连通性合法性、checked 算术溢出、最小代价与平手保序） | `Mutex` 并发与 `Database` 克隆共享、`ANALYZE` SQL 执行/计划缓存失效/IO、统计估计准确度与性能、查询执行本身 |
| MOD13 result（`src/result.rs`；`RowCursor` 方法实现在 `src/pipeline.rs`） | 适用（小面） | `value_to_json` 值分类映射（有限浮点、NaN/±Inf→Null、Date/Timestamp DA5 字符串、Decimal/Blob 字符串、Null/Bool/Int/String 保持）；`SqlOutcome`/`ColumnMeta`/`SqlError` 数据形状；`RowCursor::next_batch` 的可观察批次状态机（`max == 0` 不推进；错误被记住并在后续调用重复返回同一错误；非行结果转错误；耗尽后空批） | 执行器构造与取行 I/O、serde_json 数字格式与浮点最短表示、事务提交/回滚机制、错误消息文本细节、CLI/网络具体渲染 |

### Q2 适用模块的最小可验证契约与候选定理

以下定理为「陈述先行」候选，不含证明；每条均给出前置条件与结论，避免「前提即结论」型空命题。类型/函数名为模型草案名，落地时以 `formal/` 模块定义为准。

**MOD01 / `Formal.Database`**
- 契约：输入为打开模式（读写/只读/内存）、闸门请求（共享/独占/超时预算）、显式事务 id、终止操作（commit/rollback）与备份请求；状态为闸门持有者集合、每事务持有登记表、参与库登记表、待决组集合；输出为许可或 `DatabaseLocked` 错误；终止路径先释放本事务及参与者闸门再进入可能失败的提交/回滚；备份在只读、内存、待决组非空或目标已存在时零副作用拒绝。
- `gate_mutual_exclusion`：∀ 抽象执行轨迹，若某时点独占持有者存在，则同时刻无共享持有者；若共享持有者数 > 0，则独占获取不立即成功 ⇒ 任一时刻共享与独占互不共存。
- `tx_gate_single_owner_and_release`：前置事务 `t` 首次写形状语句成功登记独占 guard ⇒ 同 `t` 后续写不再重取（防重入）且 `t` 的登记至多一个；`commit_dispatch`/`rollback` 入口调用释放序后 `t` 及全部参与库登记表均不含 `t`，即使后续提交/回滚失败亦然。
- `backup_precondition_rejection`：前置只读打开、内存模式、待决组非空或目标路径已存在任一成立 ⇒ `backup_to` 返回错误且不创建/改写目标文件（模型以「无文件效果」抽象）；前置全部不成立且窗口正常完成 ⇒ `BackupSummary::total_rows` 等于各基表行数之和。
- `participant_registry_uniqueness`：前置同一逻辑事务对同一参与库多次触发写 ⇒ 注册表保持每库至多一项且复用同一参与 tx id；取出后清空，重建后不残留旧项。

**MOD02 / `Formal.Pipeline`**
- 契约：输入为 `PhysicalPlan` 形状、数据库只读标志、语句数、显式事务上下文、错误值；输出为允许执行/拒绝类型、SQLSTATE 分类、计划缓存命中或失效；多语句在计划前拒绝；显式事务内 DDL 拒绝集有明确名单；写形状分类、行产分类、DML 目标分类彼此一致。
- `write_shape_classification_relations`：∀ `PhysicalPlan` 变体 `p`，`write_plan_kind p ≠ none ↔ ¬is_row_producing p`（对模型中列出的 15 个写变体），且 `dml_write_target p = some t ⇒ write_plan_kind p = some _`；读形状两函数均给 `none`。结论是分类表互洽而非单个函数重述。
- `readonly_rejection_soundness`：∀ `db`,`p`，`readonly_rejection(db,p) ≠ none ↔ db.is_readonly ∧ write_plan_kind(p) = some k`；拒绝时返回 SQLSTATE `25006` 且消息点名 `k`，不进入执行/写闸门。
- `storage_sqlstate_table_total`：∀ `StorageError` 变体，`storage_error_sqlstate` 恰在 `QueryMemoryExceeded`/`CheckViolation`/`ForeignKeyViolation`/`DependentObjectsExist` 上返回 `Some 53200/23514/23503/2BP01`，其余返回 `None`；`PlanError::sqlstate` 对全变体返回固定表值（含 parse 42601、表 42P01、列 42703、歧义 42702、未定义操作 42883、其余兜底 58000）。
- `explicit_tx_ddl_rejection_matrix`：前置显式事务中执行 `CreateTableAsSelect | Analyze | CreateIndex | DropIndex | AlterTable | Truncate` 之一 ⇒ 在产生任何写入/执行器副作用之前返回 SQLSTATE `0A000`；`CreateTable | DropTable | CreateView | DropView` 不在该拒绝集（按现状立即执行、不回滚）；DML 目标在附加库时按路由进入参与事务。
- `placeholder_gate_before_plan`：前置解析得到 >1 语句 ⇒ 返回单结果路径错误且不写缓存/不执行；前置占位符计数 ≠ 参数个数 ⇒ 返回参数个数错误且不计划；`is_cacheable` 仅对 `Query` 为真，DDL/DML 不缓存。

**MOD03 / `Formal.Parser`**
- 契约：输入为 SQL 文本或 sqlparser AST；输出为占位符改写后的 AST + 计数、语句分类结果、检查约束编译结果或 `PlanError`；拒绝路径包括 DDL 内占位符、混合 `?` 与 `$N`、`$0`、非法占位符形态、超深 CHECK、CHECK 内子查询/NOW/占位符/外表限定、非法 ATTACH 路径、不支持的事务边界子句。
- `assign_placeholder_order_count_consistency`：前置语句只含可接受的裸 `?` 与已编号 `__param_i` 标记（或只含 `$N` 一致形态）且不含 DDL 占位符 ⇒ `assign_placeholder_indices` 返回 `Ok n` 时，改写后的每个 `?` 位按遍历序获得 0..n-1 的连续索引（`$N` 则改写为 `N-1` 且计数为已见最大 N），且 `count_placeholders` 与 `n` 相同；重复调用满足 `assign(assign s) = Ok(s', n)`（幂等）。
- `placeholder_rejection_matrix`：前置语句在 DDL 位置（CTAS/视图源/索引列）出现占位符，或 `$0`，或同语句混用裸 `?` 与 `$N`，或出现 `?N`/`:name`/`@name` ⇒ 分配模式返回 `PlanError::ParseError` 且不产生可执行计划；前置稀疏 `$N`（如 `$2` 无 `$1`）且无混合 ⇒ 接受，计数为最大 N。注：错误返回时允许已发生的部分 AST 改写，不承诺「失败原子性」（实现 `Walker` 先遍历先改写），调用方丢弃语句。
- `fk_match_named_rejection`：∀ SQL 文本 `s`，若 `parse_sql(s)` 失败且 `foreign_key_match_spelling(s) = some cap`，则 `parse_sql(s) = Err (UnsupportedConstraint cap)`；若 `parse_sql(s)` 成功，则扫描器不被调用；非 FK 上下文（`WHERE body MATCH 'x'`、字符串字面量、无 `REFERENCES`、`REFERENCES` 后无 `MATCH FULL|PARTIAL|SIMPLE`）返回 `none`（归纳 token 流的相邻词对状态机）。
- `check_depth_and_domain_rejection`：前置 CHECK 表达式可重解析且含深度 > 16 的容器嵌套 ⇒ `compile_check` 返回 `UnsupportedExpression`（点名 `CHECK EXPRESSION DEPTH`），且在 depth ≤ 16 时递归 walker 有界；若表达式含子查询、函数 `NOW`、占位符或非目标表的限定列引用 ⇒ 返回对应 `UnsupportedExpression` 能力名，不产生 `CompiledCheck`。
- `classify_transaction_attach_total`：对干净 `BEGIN/COMMIT/ROLLBACK` 返回对应 `Some kind`；带 modes/modifier/chain/savepoint/`SET TRANSACTION`/`SAVEPOINT` 等返回点名 `TransactionStatement` 错误；`ATTACH` 仅接受单引号字符串路径且别名小写归一，其余路径表达式返回 `AttachStatement` 错误；非这两类语句返回 `None`。`is_outer_reference inner outer listed = (!listed) || (!inner && outer)` 作为单点谓词可供后续分类证明引用。

**MOD04 / `Formal.Executor`**
- 契约：输入为行集（原生 `Value` 列表）、谓词/表达式树、聚合/窗口/递归/集合操作描述、约束集合与写候选行；输出为满足 SQL 三值逻辑的行集/结果值，或约束/类型错误；写路径按既定门序在零副作用前提上拒绝，成功时每行恰好写一次。
- `three_valued_logic_and_like`：∀ 非错误行求值，`fold(evaluate_ternary p row) = (evaluate_ternary p row == True)`；对 `Not`/`And`/`Or` 满足三值真值表、双重否定与德摩根；比较任一 NULL 操作数返回 `Unknown`；`IsNull` 不返回 `Unknown`；`like_match v p` 当且仅当 `p`（`%` 匹配任意序列、`_` 匹配单字符，无转义）按模式语言匹配 `v`（对 `v`/`p` 长度归纳）。
- `value_eq_order_contract`：`Value::equals` 自反（对非 NaN 值）、对称；`Int`/`Float` 混合按提升后数值比较；Decimal 相等当且仅当规范形 `(coefficient, scale)` 相同；`gt/lt/ge/le` 在兼容类型上构成与 `equals` 一致的总序/严格序（对 NULL 或类型不匹配返回错误）。**待裁定缺口**：当前 `PartialEq` 对浮点用 `a == b`（`-0.0 == 0.0` 为真、NaN 不自反），而 `Hash` 用 `to_bits()`（`-0.0` 与 `0.0` 哈希不同），`HashSet<Value>` 路径（DISTINCT/聚合/集合）与该等式契约可能不一致；定理须以修正后的统一契约为准或显式列出例外（见未确认项）。
- `decimal_arithmetic_and_canonical`：前置系数/标度在模型整数范围内且不溢出 ⇒ `cmp_decimal` 与有理数 `c1/10^s1` 比较一致；`canonical_decimal` 保持数值并给出唯一规范形；`Value::add`/`div` 的整数/浮点提升、整除截断与除零返回 `Null` 与模型定义一致；若实现用交叉乘法可能溢出，则前置须含无溢出界或模型/实现两侧改为安全算法（对齐测试覆盖边界）。
- `aggregate_state_fold`：∀ 有序输入值序列 `vs`，`AggregateState::new` 经逐项 `update` 后 `finalize` 的结果等于契约折叠：`CountStar = |vs|`；`Count = #{v≠Null}`；`Sum/ Avg/ Min/ Max` 跳过 NULL，空集 `Sum/Avg/Min/Max = Null`，`Avg` 在计数 >0 时为和/计数（浮点 `Float`）；`Count/Sum/Avg(DISTINCT)` 按相等去重且跳过 NULL；`GroupConcat` 按输入序拼接非 NULL 文本，空集 `Null`。前提取值有限且不溢出；浮点求和顺序依赖输入序，不声称交换律。
- `distinct_set_operation_algebra`：∀ 有限行列表 `l,r`（行相等取 `Value` 等式且 Hash 与 Eq 一致的前提下），`DistinctExecutor` 输出为 `l` 的首现去重序；`Union all = l ++ r`；`Union = dedup(l ++ r)`；`Intersect = dedup(l) 中出现在 r 集合的行`（首现序）；`Except = dedup(l) 中不在 r 集合的行`（首现序）。同时预算账本的 `charge`/`release` 净额非负且不超过语句上限（失败返回 `QueryMemoryExceeded` 前无部分输出）。
- `window_rank_frame_offset_contract`：前置分区键与排序键求值无错误、输入有限 ⇒ 输出行数与输入相同且按输入行序排列；每个分区内 `RowNumber = 稳定排序位置 + 1`、`Rank = 1 + 严格更小排序键的起始位置`（peer 同 rank，后续跳号）、`DenseRank` 为 peer 组累计计数；默认/RANGE 帧覆盖当前 peer 组及之前全部 peer，ROWS 帧按位置界裁剪到分区边界且空帧不产生幽灵行；`Lag/Lead` 越界返回默认表达式或 NULL。
- `recursive_fixpoint_contract`：前置锚点与步进算子对有限输入可执行、预算足够且存在第 k 轮增量/新行集合为空 ⇒ `UNION ALL` 输出等于 `A ++ Δ1 ++ ... ++ Δk-1`（每轮把递归引用替换为上一轮增量），`UNION` 输出等于按首现序保留新增行的累积列表；若预算耗尽则返回 `QueryMemoryExceeded` 且无部分结果；不声称无界情形终止（无终止性前提时只能给条件定理）。
- `write_gate_error_precedence`：前置一行值经 coerce（日期族强制解析、FLOAT 升格、DECIMAL/BLOB 转换）→ AUTOINCREMENT → NOT NULL → PK/UNIQUE 键位门（NULL 豁免、类型不符 `KeyTypeMismatch`、NaN `InvalidKeyValue`）→ CHECK（`True`/`Unknown` 通过，`False` 或求值错误 `CheckViolation`）→ FK → 冲突仲裁；任一门失败时错序固定且未发生页/索引/WAL 写入；全部通过时插入/更新/删除/upsert 动作与声明语义一致（Upsert 优先 PK 后唯一索引、DO NOTHING/DO UPDATE/REPLACE 分支、DO UPDATE 合并值来源 Literal/Excluded/Old 与 NOT NULL/键/CHECK 预检零副作用）。门序与错误优先级是模型结论，I/O 效果只作抽象「无写入」。
- `datetime_calendar_contract`：`parse_date` 与 `format_date` 在 0001-01-01..9999-12-31 的合法日期集合上互逆并执行闰年规则；`days_from_civil`/`civil_from_days` 互逆（区间内）；`parse_timestamp` 接受 `YYYY-MM-DD[ T]HH:MM:SS[.f{1..6}]`、拒绝时区与 >6 位小数、纯日期为午夜；`format_timestamp` 仅当微秒非零输出 6 位小数；`trunc_ts`/`trunc_date`/`datediff`/`add_months_ymd`/`add_interval_to_*` 按日历截断/月锚定/溢出拒绝契约，写入 `coerce_datetime_write` 对同族值/NULL/可解析字符串放行、异族与非法值返回 `InvalidDateTime`。

**MOD05 / `Formal.Storage`**
- 契约：输入为页字节/槽操作/值行与列 schema/键字节/文件头 64 字节/目录行字节/抽象 BTree 命令；输出为规范化字节、解码值、布尔判据或结构化错误；布局不变量贯穿所有写操作；损坏输入显式拒绝而非静默截断或越界。
- `tuple_codec_roundtrip_and_bounds`：前置 `values.length = schema.length`、每个值的变体与 schema 兼容且字符串/字节长度编码不超 u32 ⇒ `serialize_tuple` 返回 `written = compute_tuple_size(values, schema)` 且 `deserialize_tuple_width(buf[..written], schema) = Ok(values, schema.length)`，`deserialize_tuple` 对精确宽度同意；窄行缺尾补 `Null` 并返回实际宽度（DEFAULT overlay 由调用方施加），宽行忽略尾项，但中途截断/未知 tag 返回错误；验证 `buf` 不足时返回错误不 panic（除长度不等断言外的前置排除）。
- `slotted_page_slot_invariants`：前置页头 `slot_count ≤ MAX_PAGE_SLOTS` 且现有槽负载落在数据区 ⇒ `add_slot` 成功 iff `free_space ≥ Slot::SIZE + data.length`，成功后 `slot_count` 加一、`free_space_offset` 加 `data.length`、新槽索引与负载区间合法且旧槽内容不变；失败（页满/槽数越界）零字节变更。`delete_slot i` 在 `i < slot_count` 时删除第 i 槽、后续槽前移保持逻辑内容有序、`slot_count` 减一；`update_slot_in_place` 成功 iff logical_id 存在且长度相等且负载在界内，成功时页头不变；`free_space` 在槽数越界时返回 0。
- `overflow_locator_and_chunk_plan`：`encode_locator`/`decode_locator` 在 `total_len`/`first_page` 任意 u32 上互逆；`is_overflow_ref` 仅匹配长度 ≥9 且首字节 `0xFF`；`chunk_plan n` 满足 `sum = n`、每块 `1..=4080`、页数 `ceil(n/4080)`（n=0 为空表）；`parse_overflow_page` 拒绝错误页类型或载荷长 > 4080，合法页返回 `(next_page, payload)` 且载荷切片落在页内。
- `key_fixed32_order_and_encoding_contract`：`Key::cmp` 为 32 字节全 `data` 的字典序全序，`PartialEq` 同步为全 `data` 相等；`deserialize(serialize k)` 保留 `full_data`；`Key::new(bytes)` 表示「左对齐、尾部补零到 32 字节」的等价类，因此 `Key::new(b"a") = Key::new(b"a\0")`、`as_bytes()` 在反序列化后可能因尾零推断而短于原字节——模型必须显式刻画该等价关系，键派生编码须保证不同值不因尾零填充碰撞（测试 `tests/index_key_encoding_evaluation_test.rs` 仅评估候选布局，非生产 oracle）；`Value::derive_index_key` 的 INT 分支与 generation 1 编码保序、含非 INT 或超 32 字节组合键走带标签 FNV-1a 哈希且碰撞需由行值复核（`unique_duplicate_exists` / `pk_duplicate_exists` 契约，非纯键单射）。
- `file_header_validation_matrix`：∀ 64 字节 `buf`，`decode` 成功 iff magic=`RTSQLDB\0`、`1 ≤ version ≤ 2`、flags 仅含构建支持位（crypto 构建允许 bit0，no-crypto 掩码 0）、`page_size = 4096`、加密分支 salt 非零且 KDF 参数合法、v1 明文 salt 全零、reserved 12 字节全零、v2 明文 salt 可非零；成功时各字段按 LE 解码且 `decode(encode h)` 对支持的头返回 `Ok h`；非法输入返回对应 `HeaderError` 分类而非 panic。
- `catalog_row_roundtrip_and_generation_tail`：前置合法 `CatalogRow`/`CatalogColumnRow`（generation 在支持域、字符串/序号在编码界内）⇒ 编解码往返保持字段；尾段仅在任一索引 generation ≠0 或存在 extra 列时写出，旧行无尾段解码为 generation 0/空 extras；尾段截断/不匹配按现状容错规则处理（模型须明确「缺省 0」而非严格错误，防止把现状容错当损坏拒绝）；`scan_chain`/`delete_from_chain` 的 visited 集合保证环输入在有限步内终止，不无限循环（终止不等于正确恢复，截断本身记录为缺陷）。
- `btree_ordered_multimap_model`：抽象模型状态为 `Key ↦ RowId 多重集`；`insert`, `delete_exact`, `search_all`, `scan_all` 的正确性：`search_all k` 返回模型中 `k` 的全部 RowId（多重集相等），`scan_all` 按 `Key` 全序输出全部条目（同键内部次序允许任意/按实现），`delete_exact(k,r)` 仅移除一个精确 `(k,r)`，不存在时返回错误且状态不变；split/merge/redistribute 保持条目多重集与有序性，且合并后的节点在 `2*MIN_KEYS - 1 ≤ max_capacity`（`MIN_KEYS = 46`，叶最大 92/内部节点 97）条件下可容纳；不声称每步删除后所有节点都满足最小占用（除非模型显式包含 rebalancing 后置条件）。注：`node.rs` 的 `LeafNode::min_keys`/`InternalNode::min_keys` 返回 48，与 `btree.rs::MIN_KEYS = 46` 不一致，生产路径未调用（仅 `node.rs:1837` 测试断言 48），模型以 46 为权威常量并不要采用这两个方法。
- `page_visibility_fast_path_soundness`：前置 `PageVisibilityInfo` 的 `min_create_tx_id` 确为页内全部槽的最小创建 id（`MIN_CREATE_UNKNOWN` 表示未知）⇒ `all_invisible_for hw = true` 蕴含页内每个槽的 `create_tx_id > hw`，因此快速路径跳过与逐行判定等价；`min_create_tx_id = MIN_CREATE_UNKNOWN` 时恒返回 `false`（回退逐行，不制造整页不可见假象）。

**MOD06 / `Formal.Transaction`**
- 契约：输入为事务 id/活跃集/高水位、版本头字段、会话命令、组提交成员与阶段事件；输出为可见性布尔、合法性/错误、版本头字节/状态、组提交结果与终局；核心不变量为 id 单调唯一、快照可见性规则、删除哨兵不被提交覆盖、组决议终端性与决议前可回滚。
- `snapshot_visibility_rule`：∀ 快照 `(tx_id, hw, active)` 与版本元数据 `(create, commit)`，`is_visible` 为真 iff `commit = some c ∧ create ≤ hw ∧ create ∉ active`；`is_visible_self` 为真 iff `create = tx_id ∧ commit = none`；`statement_view(hw, self, active)` 中 `self = 0` 不会与任何真实创建者 id（>0）碰撞，故自动提交语句看不到并发活跃写者、能看到语句开始前已提交的更高 id；`Snapshot::new` 的 `hw = tx_id`。
- `version_header_lifecycle`：∀ 版本头 `h` 与 `k`：`h.commit(k).commit_tx_id = if h.is_deleted then deleted_sentinel else some k`（删除标记优先）；`h.mark_deleted().is_deleted = true`；`h.mark_aborted().is_deleted = true` 且创建 id 置 0、链指针保持；`from_bytes(h.to_bytes()) = some h`，短于 22 字节返回 `none`；aborted 版本不因 `is_deleted` 误抑制前驱链（由可见性/扫描契约另行给出）。
- `tx_id_allocator_monotonic_unique`：∀ 顺序化的 `allocate`/`advance_past` 事件序列，`allocate` 返回严格递增正整数且互不重复；`advance_past(m)` 后所有后续 `allocate > m` 且当前值不下降；并发调用按原子 CAS 线性化到序化规格（不建模内存序硬件细节，以 SeqCst 抽象）。
- `session_state_machine_contract`：会话状态 `idle | active(t)`；`begin` 在 `active` 返回 `"transaction already active"` 且状态保持 `active`，在 `idle` 成功转入 `active(新事务)` 或失败保持 `idle`；`commit`/`rollback` 在 `idle` 返回 `"no active transaction"` 且状态保持；在 `active(t)` 先取出句柄再调用数据库，因此无论数据库提交/回滚成功或失败，会话终态均为 `idle`，后续终止命令返回 `"no active transaction"`（句柄丢失是现状契约的一部分，模型显式记录，不能误写成失败保留 active）。
- `group_commit_two_phase_contract`：前置成员都有 WAL 通道（否则在登记前返回 `NoWalChannel`）；协议状态：
  1. 未决组登记先于成员 `GroupPrepare` 追加；任一 prepare 失败/决议前取消 ⇒ 全体成员经本地 `AbortTxn`/版本回滚路径 unwind 并注销未决组，返回 `PrepareFailed`/`DecisionFailed`，不写 `GroupDecision(abort)`；
  2. 主库 `GroupDecision(Commit)` 持久化成功即终局 ⇒ 此后不再返回错误，外部 future 丢弃不取消已派发的成员提交段；
  3. 决议后成员 `CommitTxn` 追加/等待失败 ⇒ 跳过该成员本地提交并保留其未决组登记（由恢复决议判定自愈）；成功后完成标记、出活跃集并注销；
  4. 组 id 在进程内单调唯一（原子自增线性化）。模型只证明抽象协议状态迁移，不证明持久化与崩溃恢复等同（对齐留给普通测试/缺口）。
- `isolation_level_public_contract`：`RepeatableRead` 与 `ReadCommitted` 的公开可见性语义按当前 `Database::open_with_isolation` / `statement_snapshot` 合同建模（RC 每语句取 `statement_view`；默认级别当前 master 的执行路径可见性行为在待办审计中有已知缺口，且 MS68/MS69 将改变该面）——本定理基线只能标记为「待 MS68 合并后重定」，不锁定现状实现的缺陷行为。

**MOD07 / `Formal.Wal`**
- 契约：输入为 `WalRecord`、LSN、字节缓冲、位点文件前缀、恢复记录序列；输出为规范化帧字节、解码值/错误、位点分类、checkpoint 截断与保留决策、恢复分类集合；错误语义要求损坏/不完整/未知类型/校验失败可判定且不静默跳过。
- `wal_record_codec_roundtrip_and_errors`：∀ `WalRecord`（字符串/字节长度 ≤ u32::MAX）与 LSN，`deserialize(serialize(r)) = Ok(r, 5 + body_len)`，`deserialize_with_lsn(serialize_with_lsn(r, lsn)) = Ok(lsn, r, total_len)`；首字节等于 `record_type(r)`，长度字段为 body 长度 LE；输入 <5 字节、`5 + len > buf.len()`、未知 type 分别返回 `IncompleteRecord`/`InvalidRecordType`；篡改内容/CRC 返回 `ChecksumMismatch`；`WalRecordType` 对 0x01–0x0F 全映射且其余拒绝。
- `checkpoint_site_classification`：∀ `loaded` 满足 `len ≥ 16 ∧ prefix.len = min(len, 88)`，`decode_loaded` 行为符合长度分派表：以 `RTs1` 开头且 `len = 56`/`88` 走对应 v1/v2 解封（失败返回鉴权/格式错误），以 `RTs1` 开头但长度非 56/88 返回 `none`；无魔数且 `len = 56` 解析为 v2 明文位点（前 32B 为配对锚，后 24B 为 LSN/timestamp/watermark）；其余明文按 `min(prefix.len,24)` 解析，`len ∈ 16..23` 水位为 `none`，`≥24` 取三字段 LE；不存在或短于 16 字节返回 `none`。
- `checkpoint_protocol_safety`：抽象状态含 WAL 帧序列、位点、脏页集合、未结束事务集合、LSN 水位；前置零工作条件不满足 ⇒ 成功 checkpoint 满足：所有脏页在写位点前已刷盘；位点写入的 `lsn = 捕获时当前 LSN` 且 `tx_watermark` 在 LSN 捕获之后读取（故任意已分配且 Begin 落于前缀的事务 id ≤ watermark，或其 Begin 在重放尾部被观测）；未结束事务在 `lsn` 后补写 `BeginTxn`，这些帧在 `rewrite_truncate(lsn)` 后保留；截断前先写位点、截断保留 `[lsn..)`、最后位点重置 0 并重置写入/字节计数。前置 `pending_wal_at_open = false ∧ write_count = 0 ∧ no dirty pages` ⇒ 早退返回 0 且不写位点/不截断（并提升已完成的释放完成号，仅抽象保留）。

**MOD08 / `Formal.Diagnostics`**
- 契约：输入为配置（详情/模块集/采集项/上限）、阶段树与时长、摘要序列；输出为过滤后的阶段统计、保留事件/摘要、渲染字符串与聚合指标；上限与过滤不改变原始观察数据（纯观察边界）。
- `event_and_summary_limits`：前置写入 N 条事件且上限 L ⇒ 保留 `min(N,L)` 条且为最新 L 条，`dropped = max(0, N-L)`（N>L 时）；前置保留 M 条摘要且上限 S ⇒ 摘要是最新 `min(M,S)` 条、最旧被丢弃；L/S = 0 时保留 0 条，不产生越界。
- `stage_stats_and_wait_accounting`：∀ 阶段树，按 `(module, name)` 聚合的 `StageStat.count/inclusive_total/exclusive_total/waits` 等于遍历中对应节点求和；`ModuleSet::Only` 排除的节点自身不入统计但其子节点仍按自身类别递归收集；阶段闭合时 `Compute = saturating(exclusive - waits.wait_total)`，`WaitTotals` 合并逐类别相加；`render(detail=Off)` 返回空串，`Summary` 仅输出汇总行，`Full` 追加保留事件行且格式前缀为 `diagnostics `。
- `segment_metrics_arithmetic`：前置摘要列表非空且 `total` 为有限时长 ⇒ `throughput_rows_per_sec = some (sum rows / wall)` 当 `wall = max(start+total) - min(start) > 0`，否则 `none`；`slow_p95` 等于耗时排序后下标 `rank-1`，其中 `rank = ceil(0.95*n) = (95*n + 99) / 100`（n>0），对 n=1..秩边界验证 `1 ≤ rank ≤ n`；空列表返回 `(none, none)`。
- `observer_does_not_alter_sql`：属于跨模块效应性质，不作为纯聚合函数定理留给 Lean；由既有集成测试保证（见 Q7），模型只约束观察数据/渲染纯函数。

**MOD09 / `Formal.DumpRestore`**
- 契约：输入为 JSON 引擎值/标识符字符串/列与目录元数据/恢复目标状态/失败类型；输出为可解析 SQL 字面量、双引号标识符、确定性 DDL 文本、恢复前置错误或失败分类；拒绝路径在写入前判定。
- `sql_literal_and_quote_roundtrip`：∀ 可表示 JSON 值（Null/Bool/i64 范围 Number/有限 f64/String）与任意字符串 `s`：`sql_literal` 输出为 `NULL`/`TRUE|FALSE`/数值文本/单引号包裹且内部 `'` 加倍；存在解析器 `parseLiteral`（与 planner 字面量规则一致的抽象）使 `parseLiteral(sql_literal v) = v`；`quote_ident s` 以双引号包裹并把内部 `"` 翻倍，逆解析 `unquoteIdent(quote_ident s) = s`；`typed_datetime_literal` 对非 Null 字符串加 `DATE`/`TIMESTAMP` 前缀并转义，Null 原样走 `sql_literal`；`blob_sql_literal` 对 String 十六进制输出 `X'...'`。
- `create_table_sql_render_contract`：∀ 合法表元数据，`create_table_sql` 的输出结构为 `CREATE TABLE "<表>" (<列定义>, [UNIQUE (...)]*, [CONSTRAINT "<名>" CHECK (...)]*, [CONSTRAINT "<名>" FOREIGN KEY (...) REFERENCES ...]*)`，列定义按输入列序、约束按输入登记序/声明序，列属性序列 PK→AUTOINCREMENT→NOT NULL→UNIQUE→DEFAULT，标识符经 `quote_ident`，CHECK 表达式原文保留（依赖 `Expr::to_string` 不动点假设）；空约束表输出逐字节退化到列清单。
- `restore_preconditions_and_stop_semantics`：前置目标目录含任一 `CatalogKind::Table` 行 ⇒ `ensure_restore_empty` 返回 `NonEmpty`，在解析/执行任何语句前终止；目标仅视图/空 ⇒ 进入重放；整段解析失败 ⇒ `Parse`，执行 0 条；第 k 条执行失败 ⇒ 保留已成功前 k-1 条（auto-commit 前缀）、后续不执行，返回 `Statement(k)` 对应消息。这是抽象目标状态机结论，不证明磁盘事务持久性。

**MOD10 / `Formal.Cli`**
- 契约：输入为格式枚举、列名/行值/受影响行数、退出状态、CSV 字段与声明类型、缓存记录/时钟结果/身份字节；输出为文本、JSON 形状、退出码、解析值或过期分类；纯函数不读 I/O/环境/时钟。
- `render_format_contract`：`render Rows` 的 JSON 输出恰有 `columns`/`rows` 字段且行列保持输入顺序；`render AffectedRows` JSON 为 `{"affected_rows":N}`；table 格式每单元格经 `truncate_cell`（字符数 >64 时前 61 字符加 `...`，不撕裂 UTF-8 字符）；CSV 转义当且仅当字段含 `,`、`"`、`\n`、`\r` 时加引号并把内部 `"` 翻倍（RFC 4180 可逆）；TSV 将 `\` 先翻倍再将 `\t`/`\n`/`\r` 转为字面反斜杠序列且解码可逆；NULL 渲染为空串、Bool 为 `true/false`。
- `exit_status_and_error_render`：`ExitStatus` 到 `ExitCode` 的映射为固定表：Success=0、General=1、Usage=2、Sql=3、Locked=4、InvalidKey=5、Signaled(s) = 128+s（1≤s≤127）；`render_error` 对 Success/Signaled 无输出；对 JSON 格式输出含 `error` 与可选 `sqlstate` 的单行对象，对文本格式在有 SQLSTATE 时追加 ` [SQLSTATE code]`，无 SQLSTATE 时不追加，消息文本不被改写。
- `key_cache_record_expiry_contract`：∀ salt/key/expires_at，`decode_record(encode_record r) = Ok r`（77 字节固定布局 `RTk1`+version1+32+32+u64 LE）；长度/魔数/版本不符返回 `Err`；`classify_expiry(expires, Ok now) = Valid ↔ expires > now`，`= Expired ↔ expires ≤ now`，`Err(()) = NoClock`；`cache_file_name identity = some name` iff `2*len ≤ 255`，`name` 为小写十六进制且长度=2*len、映射单射。
- `csv_import_pure_contract`：`csv_value(field, String)=String(field)`、空字段对非 String 列为 Null、对 String 列为空串；Int/Float 解析失败返回点名错误；Bool 仅不区分大小写的 `true/false`；`csv_field_guess` 按 i64→f64→String 顺序且空为 Null（浮点 NaN/Inf 的接受边界与 Rust `parse::<f64>` 一致，不证明数值舍入）。分析纯函数（`compute_stats_rows`）的行数/NULL 数/distinct 与百分比/分位数秩规则可独立陈述，浮点 `round2` 仅作测试性质不纳入强定理。

**MOD11 / `Formal.Network`**
- 契约：输入为 `SqlOutcome`/`SqlError`、值行、PG 字段、Bind 负载字节、参数文本与 OID、错误枚举；输出为 `Response`、PG 帧字节、`(severity, sqlstate)` 对、参数值与切片；纯函数仅编码/解码/映射，不含套接字。
- `to_response_total_mapping`：`to_response(Ok Rows{columns,rows}) = QueryResult`，其行按 `value_to_json` 逐值映射（列元数据按现状不进入 QueryResult，契约显式记录损失）；`to_response(Ok AffectedRows n) = AffectedRows n`；`to_response(Err e) = Error{message=e.message, sqlstate=e.sqlstate}`（字段逐值保留）；总函数对所有输入返回确定响应。
- `pg_message_frame_invariants`：每个 `pg_messages` 编码器输出首字节为消息类型、随后 i32 BE 长度等于 `4 + payload.len`、负载按协议字段编码（C 字符串 NUL 结尾、`data_row` 列计数 i16 BE、NULL 列长 -1、非 NULL 列长为正文本字节长度）；`error_response` 以最终 0 结束且含 S/V/C/M 字段编码；`map_error_to_sqlstate` 对所有 `NetworkError` 变体返回固定 `(severity, code)` 表（ProtocolParse/Execution→42000、Io/ProtocolWrite→58000、SqlParse→42601）。
- `pg_extended_pure_parsing`：`read_bind_payload` 对格式计数/参数计数/负长度 NULL/截断返回 `some/none` 与安全边界（截断或越界不 panic，返回 none）；`chunk_rows(rows, max)`：`max ≤ 0` 时返回全部与空余量，`max > 0` 时首批长度 = `min(max, len)`、余量 = 剩余且拼回原列表；`decode_parameter` 按声明 OID 表解码、失败返回点名错误，`sniff_parameter` 顺序 Int→Float→Bool→Date→Timestamp→String 且总是成功。
- 注意：旧 PostgreSQL 协议按方向退役（`2026-12-15` 分析）；若协议代码保留则优先只证明帧编码/错误映射这两个薄面，不把协议会话状态机作为首批目标。

**MOD12 / `Formal.TableStats`**
- 契约：输入为列名、有限值行集、叶基数与等值边、书写叶序；输出为列统计（行数/NULL 数/NDV）或左深叶序选择（估计序与代价 / `Insufficient`）；不修改持久化状态。
- `summarize_stat_identities`：∀ 列名 `cs`、行集 `rs`，`summarize cs rs` 每列满足 `row_count = |rs|`、`null_count + non_null = |rs|`、`null_count = #(缺列或 Null)`、`ndv = |非 NULL 值的规范相等类集合|`，因此 `ndv ≤ row_count - null_count`；两个 `Value` 在 `Value` 相等（含 Decimal 规范形与 ±0.0 规则）下相等的值只计一个 NDV；空行集输出全 0（row_count=0、null=0、ndv=0），缺行元素按 NULL 计数。
- `order_cost_soundness`：前置叶名互异且 `order` 是 `leaves` 的一个排列、边端点均引用已声明叶 ⇒ `order_cost(...) = some c` 当且仅当「从首叶开始每一步新叶都与已放置前缀存在连接边」且所有 `checked` 乘法/加法不溢出，且 `c` 等于逐步 `(left_rows*left_weight + right.rows*2 + (left_rows*right.rows / max(ndv_max,1)))` 之和；否则返回 `none`（非法/溢出）；`order.len() < 2` 返回 `some 0`。
- `choose_left_deep_optimal_deterministic`：前置叶数 ≤8、书写序代价不溢出、存在至少一个合法排列且代价有限 ⇒ `choose_left_deep_order` 返回 `Estimated order cost`，满足：(a) `order` 是书写序的排列；(b) `order` 合法（连通）且代价等于 `order_cost order`；(c) 对所有合法排列 `p`，`cost ≤ cost(p)`；(d) 代价相同者取索引序列字典序最小（平手保书写序当书写序本身最优）。若叶数 >8 或书写序代价溢出或不存在合法排列 ⇒ 返回 `Insufficient`（不构造次优序）。
- `stats_session_only`：模型状态无目录/WAL 写入转移；统计只随当前会话存在，`ANALYZE` 的可见行计数等于当前快照可见行数（执行与可见性留给 MOD04/MOD06/集成测试对齐）。

**MOD13 / `Formal.Result`**
- 契约：输入为 `Value`、批次请求上限 `max`、行游标状态；输出为 JSON 可表示值、批次行或粘性 `SqlError`；`value_to_json` 对非有限浮点显式降级为 Null，日期族按 DA5 字符串，`SqlOutcome`/`ColumnMeta`/`SqlError` 字段保留。
- `value_to_json_contract`：∀ `Value`，`value_to_json` 为确定映射：Int/String/Null/Bool 原样；有限 `Float f` 若可表示为 JSON Number 则数值相等；非有限 `Float`（NaN/±Inf）映射 Null；Date(d) 映射 String(formatDate d) 且对合法日历范围 `parseDate(formatDate d) = some d`；Timestamp 同理映射 DA5 字符串且格式往返（有符号/零小数位规则）；Decimal 与 Blob 映射其 `Display` 字符串。
- `row_cursor_batch_state_machine`：游标状态含粘性错误槽 `error : Option SqlError` 与底层执行器状态；(a) `error = some e` 时任意 `max` 返回 `Err e` 且不调用执行器，后续调用仍返回同一 `e`；(b) `error = none ∧ max = 0` 返回空批且不推进执行器；(c) 执行器返回非行结果时以 `"streaming consumption received a non-row result"` 错误进入粘性错误态，不产出部分行；(d) 执行器返回 `Err` 时转换为带 `storage_error_sqlstate` 分类的 `SqlError` 并粘性保存，后续重复返回同一分类；(e) 到达 `None` 后保留列元数据 `columns` 不变。
- `outcome_shapes`：`SqlOutcome::Rows` 同时携带 `ColumnMeta` 与原生行；`ColumnMeta.column_type = none` 表示不可得（不伪造）；`SqlError.sqlstate = none` 表示未分类，字段不被清空/补默认。

**MOD10 / `Formal.Cli` 补充与边界**：JSON/渲染/exit/key cache 的纯函数可对齐；进程生命周期、TTY、信号和文件 I/O 不列入定理（只能声明模型自洽 + 集成测试差距）。

### Q4 Mathlib 依赖需求

**需要的能力（按模块）**

- 列表/序列与字节串：占位符遍历顺序、转义/引号、槽页/元组/帧编解码、WAL record 字段顺序、PG 帧布局、CSV/TSV 往返。需要 `List`/`Array`/`String`（字符/字节）、`List.length`/`append`/`map`/`reverse`、`List.Perm`（去重/置换）、`List.Nodup`；Mathlib 候选模块（v4.37.1 已确认路径存在）：`Mathlib.Data.List.Basic`、`Mathlib.Data.List.Perm.Basic`（导入前以 `lake env lean` 验证具体声明名）。
- 多重集/集合与去重：DISTINCT、集合运算、聚合 DISTINCT、表统计 NDV、目录/索引条目集合。需要 `Multiset`/`Finset` 或基于 `List.Perm` 的模型；Mathlib 候选：`Mathlib.Data.Multiset.Basic`、`Mathlib.Data.Finset.Basic`。
- 算术与序：整数/自然数运算、除法取整与余数（`chunk_plan`、排序秩、p95 rank、成本除法与溢出界）、溢出/上界命题、线性不等式、有限决策表。核心 `Nat`/`Int`/`UInt8`/`BitVec` 足够；Mathlib 主要提供 `linarith`（`Mathlib.Tactic.Linarith` 已确认存在）与集合/列表引理；核心战术 `simp`、`rfl`、`cases`、`induction`、`decide`、`omega` 承担大部分。无需拓扑、分析、代数几何等重库。
- 决策表/有限枚举：SQLSTATE 映射表、读写形状分类、语句分类、文件头字段校验、退出码映射、错误 SQLSTATE 映射。优先用 `decide` / 穷举 `cases` 证明「全变体覆盖 + 无矛盾」，不引入额外 tactic 依赖。
- 可选：`Mathlib.Tactic.Ring`/`NormNum` 仅在有整数/乘法恒等式需要时按文件引入；`aesop` 会带入额外依赖，非必要不默认使用。
- CRC32：`record.rs` 用外部 `crc32fast`；Lean 模型可只证明帧字段布局与错误分类（把 CRC 作为具体函数或外部假设），若要证明 CRC32 多项式正确性需额外位运算定义，不建议列入首批（除非后续有需求）。

**版本兼容与获取方式**

- [已确认] Lean 本地为 4.37.1；Mathlib4 存在匹配 tag `refs/tags/v4.37.1`，其 `lean-toolchain` 正是 `leanprover/lean4:v4.37.1`，因此应固定 `mathlib4` 的 `v4.37.1` tag（或其后 `lake-manifest.json` 解析出的精确 rev），不得使用 `main` 或 `master` 浮点引用。Mathlib 侧 `fixedToolchain := true` 也要求工具链完全一致；若未来升级 Lean 版本，必须同步切换 Mathlib tag 并触发全量重建（属全量验证，需 `<git-common-dir>/full-test.lock`）。
- [已确认] Mathlib `v4.37.1` 的 `lake-manifest.json` 固定了 8 个依赖包（batteries、Qq、aesop、proofwidgets、importGraph、LeanSearchClient、plausible、Cli）。`formal/lake-manifest.json` 必须提交并锁定这些传递依赖；首次 `lake update` 需要网络，后续构建在缓存就绪后可离线（前提是 `.lake/packages` 与预编译 oleans 已存在）。
- [已确认] 获取预编译缓存：在 Mathlib 依赖已拉取后运行 `lake exe cache get`（Mathlib v4.37.1 README 第 58/76–83 行；损坏时按 README 清理后重试或 `cache get!`）。缓存落在 `formal/.lake/`（不提交，需在 Runbook 记录清理/重建/离线保留方式）。
- [推断] 磁盘与内存开销：本机 827G 可用磁盘足够；Mathlib 源码 + 依赖 checkout + 预编译 `.olean/.ilean` 缓存预计占用约 8–15 GB（首次下载/解压可能有临时峰值；具体数值须在首次执行 `lake exe cache get` 后实测并写入 Runbook，不把估计当验收数字）。内存方面：7GB 物理内存/约 3GB 可用，不能从源码构建 Mathlib（官方/常识上完整 Mathlib 编译需远高于 7GB 内存且耗时巨大），因此必须使用预编译 cache，且 `formal/` 中只按需导入少量 Mathlib 模块（禁止 `import Mathlib` 全量伞形导入）；单目标 `lake build Formal.<Module>` 预计峰值约 1–2.5 GB（推断，需首次实测），若超过 3GB 需进一步拆分模块或减少导入。
- [未确认] Lake 5.0.0 的并行作业限制方式：本地 CLI 无 `-j` 选项；按项目 M19/Lean 技能要求，并发必须计入项目上限（默认 1）。初始化 change 必须查证 Lake 配置（`lakefile.toml` / 环境变量 / Runbook）能否将内部 job 并发降为 1，并用实际命令确认；在未确认前以「逐目标串行、单模块构建」作为默认执行纪律，不运行会并行触发多目标的全量构建。

### Q5 `formal/` 工作区落地要求

落点根目录固定为仓库根下 `formal/`（唯一 Lake 工作区，不按模块拆分多个项目）：

```text
formal/
  lean-toolchain              # leanprover/lean4:v4.37.1（固定）
  lakefile.toml               # package formal；defaultTargets = ["Formal"]；require mathlib（tag/rev 固定）
  lake-manifest.json          # 提交，锁定 Mathlib 及其传递依赖精确 rev
  .gitignore                  # 忽略 .lake/
  README.md                   # 模块↔目标↔定理↔假设↔对齐↔检查命令映射
  Formal.lean                 # 可选总入口，import 全部目标（仅完整 lake build 用）
  Formal/
    Shared/                   # 共享基础层（见 Q6）
      Basic.lean
      Value.lean
      Sql3VL.lean
      Bag.lean
      Codec.lean
      StateMachine.lean
    Result.lean               # Formal.Result（MOD13）
    TableStats.lean           # Formal.TableStats（MOD12）
    Parser.lean               # Formal.Parser（MOD03），可拆子文件 Formal/Parser/*.lean
    Executor.lean             # Formal.Executor（MOD04）
    Storage.lean              # Formal.Storage（MOD05）
    Transaction.lean          # Formal.Transaction（MOD06）
    Wal.lean                  # Formal.Wal（MOD07）
    Diagnostics.lean          # Formal.Diagnostics（MOD08）
    DumpRestore.lean          # Formal.DumpRestore（MOD09）
    Cli.lean                  # Formal.Cli（MOD10）
    Network.lean              # Formal.Network（MOD11）
    Database.lean             # Formal.Database（MOD01）
    Pipeline.lean             # Formal.Pipeline（MOD02）
```

- `lean-toolchain`：`leanprover/lean4:v4.37.1`；与本地 elan 工具链匹配。工具链二进制不入库。
- `lakefile.toml`：包名 `formal`（或项目约定名），`defaultTargets = ["Formal"]`；`[[require]]` 引入 `mathlib`（git URL `https://github.com/leanprover-community/mathlib4.git`，`rev = "v4.37.1"`，或 manifest 中的精确提交）；`lean_lib Formal` 根为 `Formal`，子模块通过 globs 纳入。Lean 选项至少 `autoImplicit = false` 与 `warningAsError = true`（本地已验证 `warningAsError` 把 `sorry` 变 error；TOML 中 Lake `leanOptions` 的具体写法在初始化时用 `lake build` 验证）。不新增包装脚本/判定层；检查命令直接使用 Lake。
- `lake-manifest.json`：随 `formal/` 提交，锁定 Mathlib 与全部传递依赖 rev；修改工具链或 manifest 视同全量验证，启动前获取 `<git-common-dir>/full-test.lock`（按项目 Runbook 等待策略）。
- 目录与目标命名：每个项目模块一个稳定目标 `Formal.<Module>`，其中 `<Module>` 用 PascalCase 与 MOD 主题对应（`Result`、`TableStats`、`Parser`、`Executor`、`Storage`、`Transaction`、`Wal`、`Diagnostics`、`DumpRestore`、`Cli`、`Network`、`Database`、`Pipeline`）。子文件（如 `Formal/Parser/Placeholder.lean`）必须是同一 `lean_lib Formal` 内的模块，通过 `Formal.Parser` 目标聚合导入；局部检查用 `lake build Formal.<Module>`，完整 `lake build` 仅在受影响集覆盖全部目标或 manifest/工具链/共享层变化时执行。`Formal.Shared.*` 不属于模块目标，改动它时受影响集包含所有导入者。
- `formal/README.md` 映射表字段（必须覆盖）：模块（`MODxx` + Rust 路径）、Lean 目标（`Formal.<Module>`）、契约或定理（定理名与一句话陈述；可列子文件/符号）、假设（前置条件、取值域/边界、外部依赖假设如 sqlparser/CRC/无溢出）、实现对齐方式（可执行模型/差分测试/属性测试/仅模型自洽 + 落点 Rust 测试文件与差距）、检查命令（`lake build Formal.<Module>`、相关 `cargo test ... --test ... -- --test-threads=1` 与测试/向量更新方式）。README 另记工具链、Mathlib rev、缓存获取/离线方式、`sorry`/axiom 失败条件、未覆盖范围与假设变更流程；每次行为边界变化时同一 change 更新 README、契约、定理和对齐测试，不得只改 Rust 实现沿用旧证明。

### Q6 Lean 目标依赖关系、共享层与并行分组

共享层（位于 `Formal.Shared`，是全项目契约词汇的唯一定义处；修改它意味着跨模块受影响集）：

1. `Shared.Basic`：`Option`/`Result`/`Ordering`/有限表与基础引理、字节序列（`List UInt8` 或 `ByteArray`）长度/拼接基础、有限决策表辅助。
2. `Shared.Value`：统一值域抽象（Null/Int/Float/Bool/Text/Date/Timestamp/Decimal/Blob 及边界标记）、相等/规范形/比较/序的共享契约；所有涉及 `Value` 的模块（Result、Executor、Storage、TableStats、DumpRestore、Cli、Network）都导入它。**必须先解决 Q2 指出的 `Value` Eq/Hash 不一致（-0.0/NaN）**，否则 Executor 集合类与 TableStats 的定理基于不同等式会导致共享层矛盾。
3. `Shared.Sql3VL`：`Ternary` 与与/或/非、NULL 语义、行过滤折叠；Executor 谓词、CHECK 约束、窗口/连接过滤共享。
4. `Shared.Bag`：基于 `List`/`Multiset`/`Finset` 的行多重集、去重（首现序）、行相等；Executor DISTINCT/集合/聚合、TableStats NDV、Recursive 共享。
5. `Shared.Codec`：长度前缀/小端整数/字节序列编解码与错误分类组合子；Storage 元组/溢出/目录、WAL record/位点、CLI key cache、Network PG/JSON 帧共享（CRC 可作为外部具体函数或后续扩展）。
6. `Shared.StateMachine`：状态轨迹、可达性/不变量、两步协议/终局和资源账本辅助定义；Transaction 快照/会话/组协议、WAL buffer/checkpoint、Database 写闸门与参与者表、Diagnostics 上限/摘要状态机共享。

模块级依赖方向（箭头 = 导入；层内不循环）：

```text
Shared.Basic / Value / Sql3VL / Bag / Codec / StateMachine
    ├─ Result
    ├─ TableStats (Value, Bag, Basic)
    ├─ Parser (Basic + decision helpers；可独立于 Value)
    ├─ Executor (Value, Sql3VL, Bag, Basic)
    ├─ Storage (Value, Codec, Bag, Basic)
    ├─ Transaction (StateMachine, Basic；可见性 id/序)
    ├─ Wal (Codec, StateMachine, Basic)
    ├─ Diagnostics (StateMachine, Basic)
    ├─ DumpRestore (Value, Codec, Basic)
    ├─ Cli (Value, Codec, Basic)
    └─ Network (Value, Codec, Basic)
Wal + Transaction ──→ Wal 恢复分类/组协议（可在各自目标内或共享小型状态层）
Terminal/Database/Pipeline ──→ Transaction + Parser + Storage error 分类 + StateMachine
```

可并行推进的分组与建议执行序：

- **P0（前置，单负责人）**：Mathlib 缓存/工作区初始化 + `Shared.Basic` / `Value` / `Sql3VL` / `Bag` / `Codec` / `StateMachine` 定义与最小引理；先裁定 `Value` Hash/Eq 模型契约。Phase 0 期间不并行编写模块证明，避免共享词汇反复变更。
- **P1（可并行，依赖 Shared）**：
  - 纯决策/编码小目标：`Formal.Result`、`Formal.TableStats`、`Formal.Diagnostics`、`Formal.DumpRestore`、`Formal.Cli`（渲染/exit/key cache 面）、`Formal.Network`（帧/映射面）、`Formal.Parser`（占位符/分类/FK/CHECK 规则）。
  - 独立代数内核：`Formal.Executor`（谓词/3VL/Value/日期时间/聚合状态）、`Formal.Storage`（槽页/元组/溢出/Key/文件头/目录行 codec）、`Formal.Wal`（record/帧/位点分类）、`Formal.Transaction`（Snapshot/VersionHeader/TxId/Session 状态机）。
- **P2（依赖 P1 语义内核）**：`Formal.Executor` 的窗口/递归 CTE/集合/约束写门；`Formal.Storage` 的 BTree 抽象模型/页可见性；`Formal.Transaction` 的组提交协议（及页可见性共享）；`Formal.Wal` 的 checkpoint 协议/恢复分类/缓冲等待协议。
- **P3（依赖多个模块）**：`Formal.Database`（写闸门/终止释放/参与注册表/备份前置）依赖 Transaction/StateMachine；`Formal.Pipeline`（入口决策表/SQLSTATE/缓存/隐式事务边界）依赖 Parser 分类、Storage/Executor 错误分类与 StateMachine；最后 `Formal.lean` 汇总与全量 `lake build`（在锁下执行一次，仅受影响的阶段检查单目标）。
- 建议首批落地顺序（按价值/成本/对齐强度）：P0 → Parser + Result + TableStats + Diagnostics + DumpRestore + Storage codec + Executor 3VL/Value/日期 + WAL record/site + Transaction snapshot/session/version → P2 算法与协议 → P3 协调器与全量。MS68/MS69 合并后再冻结 Transaction/Database/Pipeline 契约；PG 协议按退役方向可最后做或只做编码/映射薄面。

### 推断

- [推断] 在预编译 Mathlib cache 可用且限制导入面的前提下，Lean 验证的主要瓶颈是契约/定理设计与对齐测试维护，不是本地内存；若误用 `import Mathlib` 或从源码编译 Mathlib，7GB 内存会直接成为阻塞，应避免。
- [推断] 差分 oracle 最强的部分是 `tests/sql_differential_test.rs` 与 `tests/recursive_differential_test.rs`（独立 SQLite 实现），可支撑 Executor/递归 CTE 端到端对齐；但 SQLite 与 RTsql 在 NULL 排序、严格类型、除法/溢出等有意分歧，需保持白名单边界，不能把 SQLite 结果当成 Lean 模型的全部定义。
- [推断] 状态机类模块（MOD01/02/06/07/08）的 Lean 结论大多是「模型在抽象协议层满足不变量」，若没有额外的可执行模型或故障注入差分，不能排除交付并发/IO 实现与抽象模型之间的偏差；对齐手段应明确标为「模型自洽 + 场景测试」，而非声称实现验证。
- [推断] 若采用「Lean 可执行模型生成固定测试向量 + Rust 测试消费」的方式，可避免 Rust 测试运行时依赖 Lean 工具链，同时减少手工双写漂移；向量文件与再生成命令需纳入 `formal/README.md` 与 Runbook，由审查确认未手改向量。

### 未确认项

1. **未做 Lean 专家咨询**：本次任务约束禁止派发子代理/专家 worker，未调用 `lean` 专家；Q4/Q5 中关于 Mathlib 缓存大小、Lake 5.0.0 内部并发控制、TOML `leanOptions` 具体写法等依据 Lean 技能与本地工具链探测得出，待后续 change 初始化工作区时用实际 `lake` 命令确认。
2. [未确认] Mathlib `v4.37.1` 首次拉取与 `lake exe cache get` 的实际磁盘占用、下载时间、单目标峰值内存；当前只有估计（8–15GB 磁盘、1–2.5GB 内存/进程），需实测写入 Runbook。
3. [未确认] Lake 5.0.0 是否可通过 lakefile/环境变量限制内部 job 并发为 1；本地 CLI 无 `-j` 选项，需在初始化时查证。
4. [未确认] `Value` 的 `PartialEq`（浮点 `==`）与 `Hash`（`to_bits`）在 `-0.0`/NaN 上不一致是否已造成用户可见缺陷：代码阅读确认两者语义不一致（`src/executor/value.rs:329` 对 `:356`），`HashSet<Value>` 用于 DISTINCT/集合/DISTINCT 聚合（`distinct.rs`、`set_operation.rs`、`aggregate.rs`、`window.rs`）；实际错误样例与影响面未运行复现。需后续 `plan`/复核判断是否登记为 Issue。
5. [未确认] MS68（可串行化隔离）在独立 worktree 实施中的最终写闸门/隔离级别/提交协议行为；本文所有 MOD01/02/06 相关契约以 master `2e5b76f` 的公开面为准，合并后必须重定基线。MS69 默认 RR 行为变更同样会改变可见性基线。
6. [未确认] PG 协议退役的代码删除时点：若删除，MOD11 只需保留新自研 server 的纯编解码/JSON 映射；若暂保留，按 Q2/Q3 的薄面评估。
7. [未确认] `sqlparser-rs 0.44` 升级/方言变化对 `rewrite.rs`、`check.rs` 重解析-重渲染不动点（`Expr::to_string()`）与 CHECK 持久化文本的影响；模型把该行为列为外部假设，未作形式化覆盖。
8. [未确认] `node.rs` 的 `LeafNode::min_keys`/`InternalNode::min_keys` 返回 48 与 `btree.rs::MIN_KEYS = 46` 不一致（仅测试引用 48，生产 rebalancing 用 46）：是否作为清理项在相关 change 顺手修正由 `plan` 决定；模型不要引用这两个方法作为最小占用常量。
9. [未确认] `tests/index_key_encoding_evaluation_test.rs` 是否意在作为生产 `Value::derive_index_key` 的长期回归 oracle：初读其引用 `tests/support/index_key_encoding.rs` 的候选布局并断言布局属性，并未直接断言生产 `Value::derive_index_key`（除 Key/SlottedPage 类型消费）；需在 P1 对齐测试设计时确认其定位。

## 调用链或数据流

### 模块间调用与数据流主线

```text
入口（CLI / 库 API / 网络）
  → Database（MOD01）：打开/会话/事务/写闸门/备份/checkpoint
      → TransactionSession（MOD06）
          → pipeline（MOD02）：parse_stage → plan_stage → execute_stage / execute_in_tx
              → parser（MOD03）：placeholder 编号/分类 → PlanBuilder/CHECK 编译（纯规则）
              → executor（MOD04）：Predicate/Value/日期/聚合/窗口/集合/递归 → 写执行器门序
                  → storage（MOD05）：tuple/page/overflow/BTree/目录/可见性摘要
                      → BufferPool/FileStorage（IO，排除）
                  → storage.error → pipeline SQLSTATE 映射
              → transaction（MOD06）：Snapshot/VersionHeader/TransactionManager 生命周期/组提交协议
          → wal（MOD07）：WALBuffer 追加/刷盘/checkpoint 位点/恢复分类
      → diagnostics（MOD08）：pipeline/executor/wal/storage 的观察事件与等待
  → result（MOD13）：SqlOutcome/SqlError/RowCursor/value_to_json
      → cli（MOD10）render/输出/退出码
      → network（MOD11）协议响应帧
  → dump_restore（MOD09）：catalog 扫描 + 执行 SELECT + 字面量/DDL 渲染 / restore 重放
  → table_stats（MOD12）：ANALYZE 可见行汇总 + 连接叶序选择（计划期调用）
```

### 三个关键状态机（模型骨架）

1. **数据库写闸门/事务终局（MOD01+MOD06）**：状态 = `(gate_shared_count, exclusive_owner, tx_held, in_tx_participants, pending_groups)`；事件 = `acquire_shared(tx?)`、`acquire_exclusive(tx)`、`register_tx_gate`、`release_tx_gate`、`commit/rollback`、`backup`；约束 = 共享与独占互斥、显式事务首写取得独占并保持至终局、终局入口先释放再执行可能失败的持久化步骤、未决组存在时 checkpoint 跳过/backup 拒绝。MS68/MS69 可能改变事件集合（序列化冲突/毒化等），模型需在合并后扩展。
2. **组提交两阶段（MOD06 `group.rs`）**：`Open → Registered(group, members) → Preparing → Prepared(all) → DecisionCommitted` 或 `Open/Preparing → Unwound(aborted, unregistered)`；`DecisionCommitted` 为吸收态（不再失败），提交段逐成员 `Committed(member)`/`PendingRetained(member)`；`PrepareFailed/DecisionFailed` 只发生在决议前且触发全员 unwind；`NoWalChannel` 在登记前拒绝；未决组登记先于 prepare、注销后于成员终局。
3. **WAL checkpoint 与恢复（MOD07）**：WAL 帧序列 + 位点 + 未结束事务；checkpoint 步骤 = 早退判定 → 捕获 LSN → 读 watermark → flush dirty → 为未结束写 `BeginTxn@≥lsn` → fsync → 写位点(lsn, watermark) → 写 `Checkpoint` 记录 → 重写截断保留 `[lsn..)` → 写位点(0, watermark) → 重置计数；恢复分类 = 扫描全部记录建 `all_tx_ids/committed/aborted/prepared/group decisions` → 计算 uncommitted → 对 `uncommitted ∩ prepared` 查主库决议（commit 提升到 committed；abort/无决议保持 uncommitted；扫描错误返回 `GroupDecisionUnavailable`）→ 发布已提交窄化/改名意图 → 仅重放位点后的已提交数据/按 row_id 落位 → 重建索引/写回 tail。模型只覆盖规则与不变量，文件 I/O 与重放效果留给测试。

### Q3 实现对齐方式（归属模块与落点）

（测试资产的断言面与 oracle 可用性详表见 Q7；此处只给对齐方式与落点。）

- **可执行 Lean 模型 + 固定测试向量/属性测试**（纯输入→输出或小状态机，最适合）：
  - `MOD13 Result`：`value_to_json` 值分类/日期转换；落点 `src/result.rs` 单元测试与 `tests/result_consumption_test.rs`（值映射面向 `tests/result_consumption_test.rs` / `tests/network_protocol_test.rs` 的 JSON 边界补充）。
  - `MOD12 TableStats`：`summarize`/`order_cost`/`choose_left_deep_order`；落点 `src/table_stats.rs` 模块内测试（纯函数）+ `tests/table_statistics_test.rs`（ANALYZE/EXPLAIN 集成交叉）。
  - `MOD03 Parser`：占位符编号/计数/拒绝矩阵、分类函数、FK MATCH 扫描、CHECK 深度/域拒绝、RENAME 改写固定点；落点 `tests/param_binding_test.rs`（标记顺序/形态拒绝）、`tests/planner_test.rs`、`tests/foreign_key_test.rs`（FK MATCH 点名）、`tests/alter_constraint_evolution_test.rs`（CHECK 深度）；纯单元可置于 `src/parser/**` 测试模块。
  - `MOD04 Executor`：3VL/LIKE/Value 比较/日期日历/聚合状态/集合/窗口/递归/预算；落点 `tests/predicate_test.rs`、`tests/value_test.rs`、`tests/sort_test.rs`、`tests/aggregate_test.rs`、`tests/aggregate_extension_test.rs`、`tests/window_function_test.rs`、`tests/set_operations_test.rs`、`tests/select_distinct_test.rs`、`tests/join_test.rs`、`tests/sort_merge_join_test.rs`、`tests/constraint_enforcement_test.rs`、`tests/foreign_key_test.rs`、`tests/upsert_test.rs`、`tests/key_type_conformance_test.rs`；跨语言端到端用 `tests/sql_differential_test.rs` 与 `tests/recursive_differential_test.rs` 作为独立 SQLite oracle。
  - `MOD05 Storage`：元组 codec/槽页/溢出/Key/文件头/目录 codec、BTree 抽象模型；落点 `tests/structural_property_test.rs`（元组往返、BTreeMap 模型、版本链模型）、`tests/file_header_test.rs`、`tests/legacy_compat_test.rs`、`tests/overflow_page_test.rs`、`tests/write_path_slot_bounds_test.rs`、`tests/btree_test.rs`、`tests/btree_split_test.rs`、`tests/btree_merge_test.rs`、`tests/data_page_bounded_read_test.rs`；`tests/index_key_encoding_evaluation_test.rs` 仅作为键编码设计评估材料，不作生产 oracle。
  - `MOD07 WAL`：record/帧/位点分类、checkpoint 规则、恢复分类；落点 `tests/wal_record_test.rs`（扩展到全部 0x01–0x0F 变体）、`tests/checkpoint_test.rs`、`tests/checkpoint_skip_test.rs`、`tests/wal_buffer_test.rs`、`tests/wal_writer_test.rs`、`tests/group_recovery_test.rs` 及 `tests/recovery_*` 场景。
  - `MOD08 Diagnostics`：上限/过滤/统计/等待账本/渲染/segment_metrics；落点 `tests/diagnostics_facade_test.rs`、`tests/diagnostics_comparison_test.rs`（纯函数属性测试可并入这两文件或 `src/diagnostics.rs` 测试）。
  - `MOD09 DumpRestore`：字面量/标识符转义往返、DDL 渲染、restore 前置与失败停止；落点 `tests/library_dump_restore_test.rs`（往返/字节一致/非空拒绝/解析失败零执行/语句失败保留前缀）、`tests/cli_test.rs` dump/restore 片段。
  - `MOD10 Cli`：render 四格式/退出码/错误渲染/CSV 转换/key cache 记录与过期；落点 `src/cli/render.rs`、`src/cli/key_cache.rs` 模块内测试 + `tests/cli_test.rs` 渲染/退出/转义片段 + `tests/import_input_surface_test.rs`。
  - `MOD11 Network`：响应映射/PG 帧编码/错误 SQLSTATE 映射/PG extended 解析；落点 `tests/network_protocol_test.rs`、`tests/pg_messages_test.rs`、`src/network/pg_extended.rs` 模块内纯函数测试（`tests/pg_extended_test.rs` 是 TCP 集成）。
- **只能声明模型自洽 + 写明差距**（抽象协议/并发/IO 边界，无法在现行 Rust 测试中直接与 Lean 模型自动比对）：
  - `MOD01 Database`：写闸门/终止释放/参与注册表/备份前置；仅有场景测试（`tests/single_writer_guard_test.rs`、`tests/backup_test.rs`、`tests/readonly_session_test.rs`、`tests/busy_timeout_test.rs`、`tests/group_tx_session_test.rs`、`tests/checkpoint_skip_test.rs`），不覆盖全部交错；模型声明互斥/释放不变量，实现对齐证据限制为这些场景 + 审查。
  - `MOD02 Pipeline`：入口编排/隐式事务边界/缓存失效是模型自洽；决策表部分可用属性测试对齐（`tests/pipeline_test.rs`、`tests/plan_cache_test.rs`、`tests/tx_statement_test.rs`、`tests/readonly_session_test.rs` 与 SQL 差分），但 async/IO/缓存并发/DashMap 不建模。
  - `MOD06 Transaction`：组提交协议/事务管理器并发状态机模型自洽，场景测试（`tests/group_commit_protocol_test.rs` S1/S2/S3/S4/S5/S12 等 + `tests/group_tx_session_test.rs` + `tests/group_recovery_test.rs`）只提供部分对齐；Snapshot/VersionHeader/TxId/Session 纯状态机可用模块内单测 + 属性测试对齐；注意 `tests/structural_property_test.rs` 的版本链串行模型与审计记录的默认隔离现状，MS68/MS69 后需重定。
  - `MOD07 WAL`：checkpoint 协议/恢复分类/缓冲等待语义为模型自洽 + 现有故障注入/集成测试（`tests/wal_buffer_test.rs`、`tests/wal_integration_test.rs`、`tests/recovery_*`、`tests/group_recovery_test.rs`），不能从有限 I/O 场景推出全时序/崩溃等价。
  - `MOD08 Diagnostics`：采集/等待时序（Instant/task-local/跨任务回写/取消）不建模；仅纯函数部分对齐，集成层用 `tests/diagnostics_statement_test.rs`、`tests/diagnostics_wait_test.rs`，模型不声称「不影响 SQL 结果」的运行时证明。
  - `MOD10 Cli`：进程生命周期/信号/REPL/文件密钥缓存持久化仅场景测试（`tests/cli_test.rs`、`tests/cli_session_test.rs`、`tests/cli_main_profiling_test.rs`），模型只自洽纯函数。
  - `MOD11 Network`：TCP server 帧流/连接生命周期/背压仅集成测试（`tests/network_server_test.rs`、`tests/pg_protocol_test.rs`、`tests/pg_extended_test.rs`、`tests/connection_limit_test.rs`、`tests/serve_test.rs`），纯编码/映射才与模型对齐。
- 对齐落地约定：Lean 可执行定义可生成固定向量（JSON/CSV/fixtures）供 Rust 测试读取；生成命令与向量再验证路径写入 `formal/README.md` 与 Runbook，Rust 测试运行时不依赖 Lean 工具链；没有可执行模型或向量比对的模块，在 README 中标注「模型自洽，仅场景测试」，不写成「实现已验证」。

## 边界与失败路径

### Q8 风险与不可声称范围

**模型与实现漂移的检测手段**

1. `formal/README.md` 维护「Rust 模块路径与符号 ↔ `Formal.<Module>` ↔ 定理 ↔ 假设 ↔ 对齐测试/命令」映射；行为边界变化时同一 change 更新契约、定理、对齐测试与 README（Lean 技能规则）。`plan`/`act` 的 Task Definition 写明受影响目标集与检查命令；代码评审按映射表检查 Rust 符号变更是否触发对应目标与测试。
2. 受影响集重查：`lake build Formal.<Module>` 通过不等于未受影响；共享层 `Formal.Shared.*` 或工具链/manifest 变化时扩大到全部导入目标，完整 `lake build` 按全量验证加锁。Rust 行为边界变化但契约/定理未更新时，禁止沿用旧证明作为新行为依据。
3. 对齐测试必须在 Rust 侧实际运行；可执行模型向量再生成后，测试仍需核对边界/拒绝路径的期望值，不接受仅「模型自洽」覆盖 IO/并发/错误文案的部分。证明可信性检查：`#print axioms`/构建配置禁止 `sorry`/`admit`/未批准 `axiom`/`native_decide` 等绕过；`set_option warningAsError true` 已本地验证可把 `sorry` 变 error。检验 `autoImplicit false` 等选项避免隐式变量掩盖定理陈述错误。
4. 漂移的自动触发靠现有构建/测试入口，不新增身份证明机制/包装判定脚本/哈希清单（项目行为约束禁用）。向量文件若使用，视为普通测试数据，不引入 `run-id`/哈希锁。

**模型空洞化（把实现逐行翻译）的防范**

- 定理先行：先写契约与可证伪的定理陈述（含前置、结论），再建模与证明；不允许先抄实现再找可证性质。
- 模型独立于 Rust 实现：使用抽象数据结构（`List`/`Multiset`/有限映射/抽象状态机）而非 Rust 内存布局/字段逐行镜像；存储编解码只保留布局规格，BTree 用有序多重映射模型而不是页面槽操作翻译。
- 前提可满足且结论非重述：禁止 `P → P`、把结果写进假设、以恒真谓词或空范围让定理空泛成立；每条定理应附可满足性见证/边界实例（模型 `example` 或执行向量至少覆盖一个满足前提的输入），错误/拒绝路径要有独立定理（如 `..._rejected`、`..._zero_side_effect`）。
- 证明可信性审查：禁用 `sorry`/`admit`/未批准 `axiom`；检查 `#print axioms`；不引入 `unsafe`/FFI/外部生成实现；`native_decide` 需明确批准且不能用于大范围替代；避免自动隐式变量与宽松选项掩盖陈述。审查清单可复用 lean 技能 `references/review.md`。

**无实现对齐证据时不得声称的结论**

- 不得把「Lean 模型满足定理」表述为「RTsql 生产模块行为正确」或「全部模块已验证」；没有差分/属性/精化证据时只能声称「模型在假设范围内满足定理」。
- 不得覆盖：IO/文件与磁盘布局持久化（仅编解码模型对齐）、操作系统 advisory 锁与文件生命周期、AES-GCM/Argon2id 真实加解密与 KDF 资源限制、async 调度/取消时序/并发线性化（仅抽象状态机）、崩溃恢复收敛与掉电原子性、网络 TCP/HTTP/TLS/认证/连接限制与背压、CLI 进程/信号/TTY/REPL、性能/内存估计与基准、sqlparser 0.44 解析器行为、错误文案逐字节（除显式建模的映射表）、serde_json 浮点格式、WAL CRC32 外部实现正确性（除非另行建模）。
- 特定缺口：`Value` 的 `PartialEq`/`Hash` 不一致在修正或显式例外前，不得声称 DISTINCT/集合/DISTINCT 聚合与 `Value` 相等语义一致；`node.rs::min_keys()=48` 与 `MIN_KEYS=46` 不得混用；MS68 实施期与 MS69 默认隔离合同未定前，不得对隔离级别做最终结论；PG 协议退役前不得把其协议状态机结论外推到新自研 server 协议。
- 对齐边界结论：抽象模型 + 差分/属性测试只保证模型定理与「测试样例上实现与模型一致」，不保证未测输入；只有代码生成或精化证明（本次未采用且成本高）才能改变该边界。

**本次不做、需登记为后续工作的项目**

1. 初始化 `formal/` 工作区（`lean-toolchain`、`lakefile.toml`、`lake-manifest.json`、`Formal/` 骨架、`formal/README.md`）与 Mathlib `v4.37.1` 缓存获取/离线 Runbook；实测磁盘/内存与 Lake 并发限制。
2. 按 P0–P3 实施各模块模型、定理与证明（首批 P0+P1，再 P2/P3）；为可执行模型建立固定向量与 Rust 对齐测试；每次变更更新映射与假设。
3. 处理发现项：`Value` 的 Eq/Hash 不一致（含 -0.0/NaN 对 DISTINCT/聚合/集合的影响，需复现后按流程决定 Issue/修复）；`node.rs::min_keys` 与 `btree.rs::MIN_KEYS` 常量不一致清理评估；`tests/index_key_encoding_evaluation_test.rs` 的生产 oracle 定位确认。
4. `dump` 无一致快照等现状缺陷不属于 Lean 范围，按路线/Issue 流程处理；`formal/` 不替代端到端/IO/崩溃恢复/安全测试。
5. 对旧 PG 协议按退役方向确认删除范围；若保留，再决定 Q2/Q3 的薄面目标是否排期。
6. 对齐测试需要新增的 Rust 测试文件/属性测试扩展与向量文件，由 `plan` 在 change 中明确落点与命令；本文不预先创建测试或修改代码。
7. MS68/MS69 合并后重新核对 Transaction/Database/Pipeline 契约与基线，必要时由 plan 修订本文结论（作为实施输入而非 Acceptance）。

## 测试、验证入口与影响面

### Q7 现有测试与验证入口中可复用为 oracle 的资产

判定口径：「直接 oracle」= 断言面直接对比同一语义的独立结果（SQLite、逻辑模型、往返规范、固定表）或可直接作为 Lean 可执行模型对照的纯函数输入/输出；「场景/集成」= 真实入口端到端行为测试，可验证不变量在给定场景成立，但不能穷举抽象模型状态。

| 测试文件 | 断言面 | 可直接当 Lean 模型 oracle？与限制 |
|---|---|---|
| `tests/sql_differential_test.rs` | RTsql 与 rusqlite（SQLite）对固定种子数据集执行白名单查询（投影/WHERE/JOIN/聚合/标量子查询/IN-EXISTS/CTE/集合/排序/窗口 ranking/聚合/ROWS 帧/非 INT 键/等价变换/固定 ORDER+AGGREGATE 期望），归一化行集逐行比较；白名单四元组分类并有自检 | **直接 oracle（端到端）**：适合对齐 Executor 3VL/连接/聚合/窗口/集合/排序/递归外 SQL 语义；限制：`cfg(feature = "network")`，排除 CAST/裸除法/跨类型/可空 ORDER BY（NULL 位置为已知白名单差异 `ORD-NULL-ORDERING`），数值归一到 f64，不暴露算子中间态 |
| `tests/recursive_differential_test.rs` | RTsql 与 SQLite 对递归 CTE（图遍历、树、循环 UNION 收敛、多定义、通道包装）行集比较；白名单初始为空 | **直接 oracle（端到端）**：适合对齐 `RecursiveCteExecutor` 的 UNION/UNION ALL 不动点语义；`cfg(all(feature = "network", feature = "cli"))`，只覆盖 INT 数据与固定查询 |
| `tests/structural_property_test.rs` | (1) 元组 `compute_tuple_size`/`serialize_tuple`/`deserialize_tuple(_width)` 固定矩阵、长字符串 65535/65536 边界、固定种子随机往返；(2) `IndexManager` 插入/重复键/删除后 `search_all`/`scan_all` 与 `BTreeMap` 逻辑模型一致；(3) 显式事务提交/回滚多阶段可见行集与串行模型一致 | **直接 oracle（属性级）**：(1)(2) 直接对齐 MOD05 codec/BTree 模型；(3) 对齐 MOD06 可见性模型，但锁定当前 master 默认语义，MS68/MS69 后需重定；`cfg(feature = "network")` |
| `tests/index_key_encoding_evaluation_test.rs` | 评估候选键布局：signed int 保序、string 完整回读/排序、固定 32 字节容量、页布局/记录前缀与文件读取次数测量；引用 `tests/support/index_key_encoding.rs` 候选实现与 `rtsql::Value`/`Key`/`SlottedPage` | **否（设计评估/性能证据）**：不是生产 `Value::derive_index_key` 的直接断言 oracle；只可提取属性定义作为建模参考，勿把它当实现对齐基准 |
| `tests/value_test.rs`、`tests/predicate_test.rs` | `Value` equals/gt/lt/ge/le、as_float/as_bool/NULL 错误与跨类型 Int/Float；谓词列/常量表达式、比较/AND/OR 真值、NULL→Unknown、三值 AND/OR 真值表（部分） | **直接 oracle（局部）**：可用于 MOD04 基础语义对照，但覆盖不完整（缺 LIKE、Decimal 规范形、Float NaN/-0.0、Hash 一致性、CASE/CAST/算术/INTERVAL），需属性测试扩展 |
| `tests/sort_test.rs`、`tests/aggregate_test.rs`、`tests/aggregate_extension_test.rs`、`tests/window_function_test.rs`、`tests/set_operations_test.rs`、`tests/select_distinct_test.rs`、`tests/join_test.rs`、`tests/sort_merge_join_test.rs`、`tests/group_by_expr_test.rs` | SQL 端到端断言排序（含 NULL 末尾）、聚合（COUNT/SUM/AVG/MIN/MAX、DISTINCT 聚合、GROUP_CONCAT、NULL/空集）、窗口（RANK/DENSE_RANK/ROW_NUMBER/分区/帧/LAG/LEAD）、集合（UNION/UNION ALL/INTERSECT/EXCEPT）、DISTINCT、JOIN（NULL 键/多条件/空侧）；`sort_merge_join_test.rs` 直接比较 sort-merge 与 hash join 多重集及 signed zero 行为 | **直接 oracle（端到端/算子）**：可对齐 MOD04 对应模型；SQL 层测试不暴露所有内部中间态，部分断言为具体输出样例；`sort_merge_join_test.rs` 提供 join 算子间交叉 oracle；需注意这些测试以既有期望锁定行为，契约变更时同步更新 |
| `tests/constraint_enforcement_test.rs`、`tests/foreign_key_test.rs`、`tests/upsert_test.rs`、`tests/key_type_conformance_test.rs`、`tests/non_int_unique_constraint_test.rs`、`tests/alter_constraint_evolution_test.rs`、`tests/explicit_tx_test.rs`、`tests/tx_statement_test.rs`、`tests/mvcc_commit_test.rs`、`tests/mvcc_abort_test.rs`、`tests/mvcc_record_test.rs`、`tests/mvcc_tombstone_visibility_test.rs`、`tests/version_chain_test.rs`、`tests/isolation_level_test.rs`、`tests/single_writer_guard_test.rs`、`tests/group_commit_protocol_test.rs`、`tests/group_recovery_test.rs`、`tests/group_tx_session_test.rs` | 约束门序与错误（NOT NULL/UNIQUE/CHECK/FK/PK 类型/NaN、侧效应为零）、Upsert 仲裁与分支、显式事务提交/回滚/语句失败存活、MVCC 可见性与版本链、隔离级别 RC 行为、写闸门单写者守卫、组提交场景（S1/S2 窗/取消/决议后/S3/S4/S5/S12）、组恢复 | **部分直接 oracle**：约束/upsert/CHECK 可用于 MOD04 写门模型对齐（含错误 priority、零副作用）；CHECK 深度拒绝在 `alter_constraint_evolution_test.rs:482,521,536,554`；FK MATCH 点名在 `foreign_key_test.rs:943`；事务/MVCC/隔离/组协议测试是**场景对齐**而非全模型 oracle，且审计指出 `mvcc_tombstone_visibility_test.rs`、`tx_statement_test.rs`、`single_writer_guard_test.rs` 锁定旧基线语义，MS68/MS69 后需评审更新；`structural_property_test.rs` 可补强版本链模型 |
| `tests/parser_test.rs`、`tests/planner_test.rs`、`tests/param_binding_test.rs`、`tests/foreign_key_test.rs`（FK MATCH 段）、`tests/alter_constraint_evolution_test.rs`（CHECK 深度段）、`tests/subquery_alias_binding_test.rs`、`tests/planner_test.rs` | 解析基本语句/错误；计划器结构、名称/别名/歧义/错误 SQLSTATE；占位符 AST 级计数、文本序编号、混合/DDL 拒绝、参数绑定；FK MATCH 点名拒绝；CHECK 深度/like 与约束编译；关联绑定边界 | **直接 oracle（规则核）**：`param_binding_test.rs` 的 `marker_order`/编号断言可直接对照占位符模型；planner 测试覆盖错误码/拒绝面；CHECK/FK 拒绝可用于分类/编译规则对齐；不含全部 AST 变体与 sqlparser 内部 |
| `tests/file_header_test.rs`、`tests/legacy_compat_test.rs`、`tests/overflow_page_test.rs`、`tests/write_path_slot_bounds_test.rs`、`tests/data_page_bounded_read_test.rs`、`tests/index_page_ownership_test.rs`、`tests/index_page_ownership_stack_overflow_test.rs`、`tests/btree_test.rs`、`tests/btree_split_test.rs`、`tests/btree_merge_test.rs`、`tests/table_manager_test.rs`、`tests/storage_test.rs`、`tests/free_page_lifecycle_test.rs`、`tests/catalog_bounded_read_test.rs`、`tests/catalog_durability_test.rs` | 文件头 v1/v2 编解码与垃圾/截断/未知 flag/错页大小/加密头往返；旧代际 G1/G2/G3 打开/写回升级；溢出边界/链/恢复；槽页面损坏写路径有界失败与不触碰邻槽；数据页/索引页有界读；BTree split/merge/redistribute/根收缩/复用；目录/表管理基础；自由页生命周期与崩溃重建 | **混合**：前四类中格式/编解码/布局边界断言可直接对照 MOD05 模型；BTree 行为测试与 `structural_property_test.rs` 的 BTreeMap 模型为直接/属性 oracle；`free_page_lifecycle_test.rs`、`storage_test.rs`、`catalog_durability_test.rs`、`table_manager_test.rs` 主要为 I/O/持久化/生命周期场景，不属于纯模型 oracle |
| `tests/wal_record_test.rs`、`tests/wal_pair_integrity_test.rs`、`tests/wal_buffer_test.rs`、`tests/wal_writer_test.rs`、`tests/wal_integration_test.rs`、`tests/wal_handle_test.rs`、`tests/checkpoint_test.rs`、`tests/checkpoint_skip_test.rs`、`tests/checkpoint_redo_reduction_test.rs`、`tests/wal_auto_checkpoint_test.rs`、`tests/recovery_test.rs`、`tests/recovery_e2e_test.rs`、`tests/recovery_replay_convergence_test.rs`、`tests/recovery_wal_convergence_test.rs`、`tests/recovery_unfinished_transaction_test.rs`、`tests/recovery_committed_tombstone_test.rs`、`tests/recovery_error_surface_test.rs`、`tests/group_recovery_test.rs` | WalRecord 各类型序列化/反序列化/不完整/非法类型/LSN+CRC 往返与篡改；v2 WAL 身份帧配对；buffer 追加 LSN/容量刷盘/组提交/关闭；writer 写/fsync/截断；checkpoint 位点读写/零工作跳过/重做减少；恢复重放与未完成事务/组决议/错误面；重放收敛 | **混合**：`wal_record_test.rs` 的编解码/CRC/错误断言为**直接 oracle**（当前文件需确认覆盖全部 0x01–0x0F 记录，含 ColumnNarrowingV2/TableRename/GroupPrepare/GroupDecision/DbIdentity）；`wal_buffer_test.rs`/`checkpoint_test.rs` 是协议行为场景；`recovery_*`、`wal_integration_test.rs` 为故障注入/集成分支，支持不变量但不能替代抽象模型证明；`wal_pair_integrity_test.rs`/`legacy_compat_test.rs` 可支撑格式兼容边界 |
| `tests/diagnostics_facade_test.rs`、`tests/diagnostics_comparison_test.rs`、`tests/diagnostics_statement_test.rs`、`tests/diagnostics_wait_test.rs` | 统计/收集开关、Detail Off/Summary/Full、模块过滤、根耗时非父子相加、event_limit/dropped、summary_limit 丢最旧、SQL 截断 80、Record 无身份字段；pre_measured 摘要无交付、p95 最近秩、吞吐零墙钟、比较指标不混入结果；语句阶段归属/缓存命中跳过/错误保留文本；等待类别/并发 SQL 隔离 | **前两者含直接 oracle**：facade/comparison 的配置/上限/渲染/segment_metrics 断言可直接对照 MOD08 纯函数；statement/wait 测试为运行时/计时场景，不作纯模型 oracle |
| `tests/library_dump_restore_test.rs`、`tests/cli_test.rs`（dump/restore/render/exit 片段）、`tests/import_input_surface_test.rs`、`tests/result_consumption_test.rs`、`src/result.rs` 测试、`src/cli/render.rs` 测试、`src/cli/key_cache.rs` 测试 | 库/CLI dump→restore 往返（非 INT 主键、类型/默认值/FK/CHECK、转义表名）、库与 CLI dump 逐字节一致、断链警告文本、非空目标拒绝、解析失败零执行、语句失败保留已提交前缀、只读失败；CLI 四格式/CSV 转义/退出码/SQLSTATE 渲染/多语句 fail-fast；import CSV 类型转换；RowCursor 批次/空批/列元数据/非行拒绝；`value_to_json` 映射；render 表格截断/转义/JSON；key cache 77B 记录/过期/文件名/权限 | **混合**：`src/result.rs`/`src/cli/render.rs`/`src/cli/key_cache.rs` 模块内测试与 `result_consumption_test.rs` 为**直接纯函数 oracle**；`library_dump_restore_test.rs` 往返/拒绝语义为直接流程断言；`cli_test.rs` 进程级输出/退出码为 E2E 场景（可校验渲染/退出表但不作为模型唯一证据）；`import_input_surface_test.rs` 可支撑 CSV 纯函数 |
| `tests/network_protocol_test.rs`、`tests/pg_messages_test.rs`、`tests/pg_protocol_test.rs`、`tests/pg_extended_test.rs`、`tests/network_server_test.rs`、`tests/connection_limit_test.rs`、`tests/serve_test.rs`、`src/network/pg_extended.rs` 内测试 | JSON Request/Response serde 往返；PG 消息帧字节布局与字段/`map_error_to_sqlstate` 表；TCP 上 PG Simple/Extended 握手、`$N` 参数、预编译/portal、错误/行描述；连接上限/服务器/Ping；PG extended 纯解析与参数嗅探单元测试 | **直接 oracle（前两者/模块内纯解析）**：`network_protocol_test.rs`、`pg_messages_test.rs` 与 `pg_extended.rs` 的纯函数测试可对照 MOD11 模型；`pg_protocol_test.rs`/`pg_extended_test.rs`/`network_server_test.rs`/`serve_test.rs`/`connection_limit_test.rs` 为 TCP/IO 场景，非模型 oracle；旧 PG 退役前优先级降低 |
| `tests/backup_test.rs`、`tests/backup_cli_test.rs`、`tests/readonly_session_test.rs`、`tests/busy_timeout_test.rs`、`tests/database_file_lock_test.rs`、`tests/single_writer_guard_test.rs`、`tests/group_tx_session_test.rs`、`tests/checkpoint_skip_test.rs`、`tests/pipeline_test.rs`、`tests/plan_cache_test.rs`、`tests/prepared_statement_test.rs`、`tests/schema_persistence_test.rs` | 备份一致副本/前置拒绝/并发写入等待/恢复；只读打开/写拒绝/锁冲突；busy timeout；文件锁；单写者/显式事务写闸门；组事务会话；未决组 checkpoint 跳过；pipeline 阶段/缓存命中/DDL 清缓存/DML 不缓存；预编译语句重规划；schema 持久化 | **场景 oracle**：可验证 MOD01/MOD02 的前置拒绝/部分顺序/缓存规则；不能证明闸门互斥/并发交错/持久化终止协议的全部状态；`single_writer_guard_test.rs` 等部分测试锁定旧语义，MS68 合并后重定；`src/diagnostics.rs` 无内联测试，测试集中在 `tests/diagnostics_*` |
| `tests/sql_differential_test.rs` 等之外：`tests/cli_test.rs` 非 dump 段、`tests/cli_session_test.rs`、`tests/cli_main_profiling_test.rs`、`tests/e2e_test.rs`、`tests/runtime_test.rs`、`tests/cache_perf_test.rs`、`tests/ms53_*_measure.rs`、`tests/encryption_test.rs`、`tests/recovery_*` 等 | 真实进程/信号/TTY/调试分析/性能测量/加解密/持久化/恢复端到端 | **不作 Lean 模型 oracle**（IO/FFI/性能/进程生命周期/场景）；可作为对应模块的普通测试回归，不得据此声称抽象模型已证明实现 |

补充：上述文件的运行均需遵守项目 M19 分批/串行约束（每目标 `--test-threads=1`，批间串行）；`tests/sql_differential_test.rs` 与 `tests/structural_property_test.rs` 依赖 `network` feature，递归差分还依赖 `cli` feature，计划命令时写入 Task Definition/README。

### 现有验证入口基线

- Rust 入口：Cargo 测试（lib/bin/集成测试文件），受 M19 分批执行规则约束；本评估未运行任何 Rust 测试。
- Lean 入口（待落地）：`lake build Formal.<Module>` 局部检查；完整 `lake build` 或改动 `lean-toolchain`/`lake-manifest.json`/共享层时按全量验证获取 `<git-common-dir>/full-test.lock`；并发按项目 Runbook（默认 1）并查证 Lake 控制方式；检查失败以 Lake 原生退出状态与 `warningAsError` 输出判定。当前不存在 `formal/` 目录、Lake 配置或 `formal/README.md`（本次不创建）。

## 关键文件

- 项目入口与规则：`.agents/docs/SNAPSHOT.md`、`.agents/docs/tasks.md`、`.agents/docs/modules/MOD01-database.md` … `MOD13-result.md`、`.agents/memory/project-model/M13-async-execution-principles.md`、`M19-batched-full-regression.md`、`M22-unified-diagnostics-interface.md`、`M23-autopilot-defect-in-place.md`、`AGENTS.md`。
- 模块实现关键文件（按 MOD）：
  - MOD01：`src/database.rs`（`Database`、写闸门原语、`commit_dispatch`、`backup_to`、`BackupSummary`、`pending_group_ids`、`in_tx_participants`）。
  - MOD02：`src/pipeline.rs`（`readonly_rejection`、`write_plan_kind`、`is_row_producing`、`dml_write_target`、`storage_error_sqlstate`、`is_cacheable`、`execute_stage*`）、`src/plan_cache.rs`（`PlanCache`、`normalize_sql_key`）。
  - MOD03：`src/parser/placeholder.rs`、`src/parser/fk_match.rs`、`src/parser/ast.rs`、`src/parser/rewrite.rs`、`src/parser/error.rs`、`src/parser/planner/{mod.rs,check.rs,binding.rs,ddl_dml.rs}`。
  - MOD04：`src/executor/{predicate.rs,value.rs,datetime.rs,aggregate.rs,sort.rs,distinct.rs,set_operation.rs,window.rs,recursive_cte.rs,query_budget.rs,insert.rs,upsert.rs,update.rs,delete.rs,foreign_key.rs}`。
  - MOD05：`src/storage/page_format/{slotted_page.rs,tuple.rs,overflow.rs,key.rs,row_id.rs}`、`src/storage/{file_header.rs,page_visibility.rs,catalog.rs,integrity.rs}`、`src/storage/btree/{btree.rs,node.rs,index_manager.rs}`。
  - MOD06：`src/transaction/{snapshot.rs,version_chain.rs,tx_id.rs,session.rs,group.rs,manager.rs}`。
  - MOD07：`src/wal/{record.rs,checkpoint.rs,buffer.rs,recovery.rs,reader.rs,writer.rs}`。
  - MOD08：`src/diagnostics.rs`。
  - MOD09：`src/dump_restore.rs`。
  - MOD10：`src/cli/{render.rs,key_cache.rs,lifecycle.rs,resolve.rs,mod.rs}`、`src/main.rs`。
  - MOD11：`src/network/{protocol.rs,pg_messages.rs,pg_protocol.rs,pg_extended.rs,error.rs,handler.rs}`。
  - MOD12：`src/table_stats.rs`。
  - MOD13：`src/result.rs`、`src/pipeline.rs`（`RowCursor::next_batch`）。
- 可复用测试与验证入口：`tests/sql_differential_test.rs`、`tests/recursive_differential_test.rs`、`tests/structural_property_test.rs`、`tests/sql`/模块对应测试文件（见 Q7 表）、`tests/fixtures/`（旧代际兼容夹具）、`.agents/runbooks/m19-batched-full-regression.md`（M19 分批执行配方）。
- 关联分析（相对链接）：[业务功能面、代码架构审计与开发阶段分析](2026-12-17-business-surface-and-architecture-audit.md)、[开源方向与自研 Server 协议](2026-12-15-product-direction-and-server-protocol.md)；相关里程碑条目 `.agents/docs/milestones/MS68-serializable-isolation.md` 至 `MS81-cross-process-multi-writer.md`（仅作方向背景，本文不评价其实现）。
- 支持本评估的临时环境事实：`/tmp/mathlib-meta`（临时浅层 Git 元数据，非项目文件，可删除；README/基线记录已在本文件，不依赖其保留）。
