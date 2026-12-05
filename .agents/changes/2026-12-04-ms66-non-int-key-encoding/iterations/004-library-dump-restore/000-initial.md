# Iteration 004 / Cycle 000: 库模式 dump/restore 入口——实现下沉核心模块与 CLI 转调

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T16, T17
- Inherited scope: proposal R11–R13、S18–S24 与默认假设 A6–A10（Gate 1 2026-12-05 批准，用户原话「批准」）；design D11（入口形态、下沉清单、备选否决）；Iteration 002 已交付的 dump 渲染面（`create_table_sql` 显式主键含非 INT（`explicit_primary_key` 判据）、列级 `UNIQUE`、`render_table_body` 组合 `UNIQUE` 与 CHECK、DEFAULT 字面量、`typed_datetime_literal` 日期族）；Iteration 000–003 已交付的键派生与唯一性强制（restore 重放 DDL 后约束在写路径生效的语义前提）
- Excluded scope: 流式导出写入器、整批原子导入、视图与附加库导出（proposal 明确不做）；CLI `dump`/`restore`/`schema` 的行为变更（R13 要求逐字节一致）；用户文档同步（`docs-maintainer` 按用户指令）；差分白名单、legacy fixture、全量回归（Iteration 005）；session.rs 自有的会话失败文案构造（不在 D11 下沉清单）

**Objective**

库使用者在关闭 `cli` feature 时可经 `Database::dump_sql` 导出（返回文本与 `rtsql dump` 标准输出逐字节一致，断链告警随返回值交付）并经 `Database::restore_sql` 按 CLI 语义导入空库；CLI 的 `dump`、`restore`、`schema` 与交互会话 `.schema` 转调同一实现，标准输出、stderr 告警、错误文案与退出码逐字节不变。

**Investigation Facts**

- Starting point: change 分支 Iteration 003 Cycle 000 之后（Plan Review: accepted——本轮写入）。可沿用的未失效结论（来源注明）：lib 612 passed / 1 ignored（Iteration 003 Cycle 000 Act Response，覆盖未变化）；T6/T9 交付的 dump 渲染经 `cli_test` 往返用例验证（Iteration 002 accepted Review 沿用链）；`cargo check --no-default-features --lib --tests` 变更前基线 exit 0（design 风险节记录，分支 `81f65a8`）。
- Current-State Evidence:
  - **导出链现状（全部在 `src/cli/lifecycle.rs`，`cli` feature 门控内）**
    - `dump`（`:606`）：编排（`resolve_db_path` + `execute_command_inner` + 信号面）→ `catalog.scan_tables()` 过滤 `CatalogKind::Table`（视图不进 dump）→ 逐表：`db.table_manager.data_chain_status` 预检，断链时两形态告警文本（terminal 页有/无，`:642-658`）写 stderr、继续导出可达部分 → `scan_columns` 按 `column_index` 升序 → `create_table_sql` 经 `emit_stdout` 写 stdout → `select_all_rows`（`:710`：`SELECT * FROM {quote_ident(t)}` 经 `parse_stage`/`plan_stage`/`execute_stage`，行经 `value_to_json` 转 JSON）→ 逐行 INSERT（Date/Timestamp→`typed_datetime_literal`、Blob→`blob_sql_literal`、其余→`sql_literal`；表名 `quote_ident`）逐条写 stdout（`emit_stdout`：文本 + `\n`）。
    - dump 错误面（全部 `ExitStatus::General`、exit 1）：`"failed to scan catalog: {e}"`、`"failed to inspect table {t}: {e}"`、`"failed to dump table {t}: {e}"`（parse/plan/execute/空语句臂共用）、`"unexpected response while dumping table {t}: {e:?}"`、`"write to stdout failed: {e}"`（`emit_stdout` 失败）。空库零输出、静默 exit 0。
    - `schema`（`:561`）：同编排；逐表 `scan_columns` → `create_table_sql` → `emit_stdout`；无链预检、无行导出。
    - 交互会话 `.schema`：`src/cli/session.rs:6` 引 `create_table_sql`，`:781-851` 消费（DDL 渲染复用同一函数）。
  - **导入链现状（`restore`，`:800`）**：编排同上 → 空库前置：`catalog.scan_tables()` 任一 `CatalogKind::Table` 行 → `General("{path} is not empty; restore requires an empty database")`（exit 1；`tests/cli_test.rs:1490` `test_restore_rejects_nonempty_target` 锁定 exit 1 与 stderr 承载）→ `read_restore_input`（文件/`-` 读 stdin；CLI 专属 I/O，留在 CLI）→ `parse_stage` 全串解析（失败 → `Sql("Parse error: {e}", None)`，exit 3，零执行）→ 逐条 `plan_stage`（失败 → `sql_failure_status(k, n, &e.to_string(), text, false, None)`）+ `execute_stage` auto-commit（失败 → `sql_failure_status(k, n, &error.message, text, false, None)`）→ `Sql(msg, None)` exit 3；成功静默 exit 0。部分生效语义由 `cli_test::multi_table_restore_reports_the_partial_apply`（`:1563`）与 `test_restore_fail_fast`（`:1517`："statement 3 of 4" + "previous statement(s) were committed" + 前两条重开可见）锁定。
  - **失败文案构造**：`sql_failure_message`（`src/cli/mod.rs:1505`，私有）：语句文本截断 200 字符 + `"..."`；`"statement {k} of {n} failed: {error}; statement: {display}"`；k > 1 且 auto-commit 语境追加 `"; previous statement(s) were committed"`。消费点：`mod.rs` 主漏斗（`:1437-1447`；Locked/InvalidKey 分支直接调用）、`lifecycle.rs` 的 restore/import/analyze（`:852`、`:865`、`:1436`、`:1667`、`:1744`）。`session.rs` 有自己的同形构造函数（`:512` 注释明确两者并存），不在下沉范围。
  - **渲染 helper（`lifecycle.rs` 内）**：`sql_literal`（`:762`）、`typed_datetime_literal`（`:784`）、`render_table_body`（`:1283`）、`quote_ident`（`:1311`）、`column_type_sql`（`:1347`，转发 `ColumnType::sql_name`）、`blob_sql_literal`（`:1324`）、`create_table_sql`（`:1212`，已 `pub(crate)`）。crate 内无 CLI 之外消费点。
  - **库面先例与类型**：`Database::backup_to`（`src/database.rs:1632`）为「库面方法 + CLI 子命令转调」先例；`Database::path()`（`:664`）、`is_readonly()`（`:649`）、`execute_sql`（`:1041`）、`get_table`（`:1031`）、`close`（`:1521`）。`SqlError { message: String, sqlstate: Option<String> }`（`src/result.rs:40`）。`execute_stage` 产出的 SqlError sqlstate 携带分类（READ_ONLY、`0A000`、`58000`、约束分类等）；`plan_stage` 的 PlanError 不携带 sqlstate。
  - **feature 门控布局**：`src/lib.rs` `#[cfg(feature = "cli")] pub mod cli;`；`database`/`parser`/`executor`/`pipeline`/`storage`/`result` 等模块无条件编译。Cargo features：`default = ["cli", "network", "crypto"]`；`cli = ["dep:clap", "dep:clap_complete", "dep:csv"]`。下沉代码不得引用 clap/csv/ExitStatus/emit_*；serde_json 为核心依赖（`result.rs` 已用）。`[[bin]] rtsql` `required-features = ["cli"]`。
  - **退出码与 SQLSTATE 渲染**：`ExitStatus::General` → 1、`Sql` → 3（`mod.rs:87-89`）；`Sql(msg, Some(code))` 才渲染行尾 SQLSTATE suffix——restore 现状全部传 `None`，转调后 CLI 必须继续传 `None`（不渲染 SQLSTATE）。
  - **测试门控惯例**：CLI 二进制测试整文件 `#![cfg(feature = "cli")]`（`string_index_sql_test` 先例）或 `#![cfg(all(feature = "network", feature = "cli"))]`（`cli_test`）；纯库面测试不加门（`non_int_pk_persistence_test` 先例）。`CARGO_BIN_EXE_rtsql` 依赖 `cli` feature 构建产物。
  - **断链夹具**：`cli_test::break_chain_at_head`（`test_dump_broken_chain_warns_and_continues` `:6165` 使用，断言 stderr 恰一行告警、stdout 纯 SQL、rc 0）为既有断链手段，S23 对照用例按同一手段构造。
- Code and Critical Path: 下沉目标 = 新建不受 feature 门控的核心模块（建议 `src/dump_restore.rs`；模块落点是非实质局部选择，约束：不依赖 `cli` feature 独有依赖、`pub(crate)` 实现项 + `DumpOutput` 公开可命名、`Database` 委托方法可见）。导出链：catalog 表序 → 链预检告警 → DDL 渲染 → SELECT 行集 → 字面量渲染 → 片段交调用方；导入链：空库判定 → 整段解析 → 逐条 plan/execute auto-commit → 失败即停。CLI 编排（resolve、`execute_command_inner`、信号面、stdin/文件读取、`ExitStatus` 映射、`emit_stdout`/`emit_stderr`）留在 cli 模块，改为转调。

**Task Definitions**

### T16: 库导出入口——渲染下沉核心模块，`Database::dump_sql` 与 CLI 转调（R11、R13 导出面）

- Requirement/Scenario: R11、R13 / S18、S23、S24
- Depends on: None（渲染面 Iteration 002 已交付）
- Targets: 新核心模块（如 `src/dump_restore.rs`）的导出实现与 `DumpOutput` 定义；`src/database.rs`（`Database::dump_sql` 委托方法）；`src/lib.rs`（模块登记与 `DumpOutput` 再导出）；`src/cli/lifecycle.rs`（`dump`/`schema` 改转调；渲染 helper 迁移后删除本地副本）；`src/cli/session.rs`（`.schema` 改引核心路径）；`src/cli/mod.rs`（`sql_failure_message` 若随 T16 先迁移则消费点转调）
- Current behavior: 库模式（关闭 `cli` feature）无任何导出入口；`cli` 模块持有全部渲染实现；`create_table_sql` 对 crate 外不可见。
- Required behavior: `Database::dump_sql(&self) -> Result<DumpOutput, SqlError>`，`DumpOutput { sql: String, warnings: Vec<String> }` 字段公开、库用户可经 crate 根或 database 模块路径命名；关闭 `cli` feature 时编译并可用。`sql` 与 `rtsql dump` 标准输出逐字节一致（catalog 表序、视图不进、CREATE + INSERT 逐条各带行尾换行）；空库 → 空 `sql`、零告警；断链告警文本与 CLI stderr 同形同源，按表序收集进 `warnings`，不进 `sql`。CLI `dump` 转调核心实现：stdout 逐片段字节不变（`emit_stdout` 文本 + `\n`）、告警仍走 stderr 且先于该表的 stdout 片段、退出码与错误文案逐字节不变（写失败 `General("write to stdout failed: {e}")` exit 1、表失败 `General("failed to dump table {t}: ...")` exit 1、扫描/链检失败同现状）；`schema` 与 `.schema` 输出逐字节不变（转调 `create_table_sql` 核心路径）。
- Preserve: 渲染文本逐字节不变（`create_table_sql`/`render_table_body`/`quote_ident`/`sql_literal`/`typed_datetime_literal`/`blob_sql_literal`/`column_type_sql` 逻辑原样迁移，不改词表与转义）；CLI 编排（resolve、`execute_command_inner`、信号面、`ExitStatus` 映射）不动；视图不进导出；链预检不阻断导出（可达部分继续）；只读句柄可导出（SELECT 面经既有只读门）；内存库 `dump`/`schema` 的 CLI 拒绝发生在编排层，保持不动。
- Forbidden: 不改 catalog/B-Tree/页格式；不动 restore/导入面（T17）；不加流式 API；不翻任何既有测试期望（本 Iteration 无行为翻转，CLI 期望失败 = 迁移失误）；不为一致性对照新增身份证明机制或两套行为对照。
- First test: 新增 `tests/library_dump_restore_test.rs`（不加 feature 门）：`library_dump_restore_roundtrip_keeps_non_int_keys`——建含非 INT 主键、TEXT `UNIQUE`、组合 `UNIQUE`、CHECK + DEFAULT 的表（含 NULL、日期族、BLOB 行），`dump_sql` → 新空库 `restore_sql` → close 重开 → 重复插入主键/唯一值拒绝、等值命中、`check` 无新 finding（R11 首测；RED = 新 API 编译失败）。`library_dump_matches_cli_dump_byte_for_byte`（`cli` 门控——独立门控文件或同文件内 `#[cfg(feature = "cli")]` 用例，按既有惯例）：同一库文件经真实 `rtsql dump` 与 `dump_sql` 导出，输出逐字节相等；空库 → 空 `sql`（S18、R13 首测）。断链对照断言（S23）内嵌：`break_chain_at_head` 手段构造后，`dump_sql` 的 `warnings` 与 CLI stderr 同文本、`sql` 不含告警、CLI 退出码 0。
- GREEN condition: 新用例全绿；`cli_test` 的 dump/schema 面用例、`legacy_compat_test`、`schema_persistence_test` 全绿且期望未变化。
- Verification: `cargo test --test library_dump_restore_test --test cli_test --test legacy_compat_test --test schema_persistence_test -- --test-threads=1` 全绿；`cargo check --no-default-features --lib --tests` exit 0（S24）。
- Stop when: 逐字节一致需要改渲染词表、catalog 读 API 或链告警文本时返回 Plan。

### T17: 库导入入口——`Database::restore_sql` 按 CLI 语义恢复，CLI 转调（R12、R13 导入面）

- Requirement/Scenario: R12、R13 / S19、S20、S21、S22、S24
- Depends on: T16（渲染与失败文案构造已下沉核心模块）
- Targets: 核心模块（restore 重放循环与失败文案构造；crate 内分类错误形态 `pub(crate)`）；`src/database.rs`（`Database::restore_sql` 委托方法，A9 错误面）；`src/cli/mod.rs`（`sql_failure_message` 迁移后 `sql_failure_status` 与主漏斗消费点转调，行为不变）；`src/cli/lifecycle.rs`（`restore` 改转调；`read_restore_input` 留在 CLI）
- Current behavior: 库模式无导入入口；restore 重放循环、空库判定与失败文案在 CLI 内；退出码分类由 `ExitStatus::General`/`Sql` 承载。
- Required behavior: `Database::restore_sql(&self, sql_text: &str) -> Result<(), SqlError>`：空库前置按基表判定（`CatalogKind::Table` 任一行即非空，视图不计）→ 整段 `parse_stage`（失败零执行）→ 逐条 `plan_stage` + `execute_stage` auto-commit → 首个失败即停，此前语句保持已提交。SqlError 面（A9）：非空目标 `message = "{path} is not empty; restore requires an empty database"`（path 取 db 自身 `path()`，与 CLI 文案同一构造）、`sqlstate = None`；解析失败 `message = "Parse error: {e}"`、`sqlstate = None`；第 k 条失败 `message = sql_failure_message(k, n, ...)`（plan 失败传 PlanError Display、execute 失败传 `error.message`，auto-commit 语境）、`sqlstate` 携带失败语句的分类——execute 失败转发既有 `SqlError.sqlstate`（Some/None 如实），plan 失败 PlanError 无分类 → `None`。CLI `restore` 转调核心实现：stdin/文件读取与编排不变；错误映射保持退出码与文案逐字节不变——非空目标 `General` exit 1、解析 `Sql(…, None)` exit 3、语句失败 `Sql(…, None)` exit 3（CLI 继续不渲染 SQLSTATE）；成功静默 exit 0。只读句柄：导入在第一条写语句失败，错误定位到该语句，库无变化。
- Preserve: 部分生效语义（逐条 auto-commit、失败即停、已执行保留——`multi_table_restore_reports_the_partial_apply` 与 `test_restore_fail_fast` 锁定）；空库判定「只有视图视为空」；k > 1 前缀注记 `"previous statement(s) were committed"`；语句文本 ≤200 字符截断形状；取消合同由「逐条 `execute_stage`」构造保证（A10，不设专门测试）；导入入口不另设事务门（A10：句柄上有未结显式事务时各语句结果与直接 `execute_sql` 相同）；dump 文本面之外的结果静默忽略。
- Forbidden: 不做整批原子；不改 CLI restore 退出码与文案；不动主漏斗/ATTACH/import/analyze 的失败文案消费语义（构造函数迁移后行为逐字节不变）；不动 `session.rs` 自有会话文案构造；不为恢复新增身份证明机制。
- First test: `tests/library_dump_restore_test.rs` 追加（均不加 feature 门）：`library_restore_rejects_nonempty_target`（R12 首测——含基表的库导入任意文本报错点名非空、库无变化；只有视图的库视为空、可正常导入）；解析失败零执行用例（两条语句、第二条语法错误 → 解析错误、`sqlstate` None、库仍空）；中途失败用例（三条语句、第二条违反主键约束 → message 含 `"statement 2 of 3 failed"`、第一条已提交第三条未执行、重开可见；`sqlstate` 为该约束分类）；只读句柄用例（`open_readonly` 导入 → 首条写语句失败、定位到该语句、库无变化）（S19–S22）。
- GREEN condition: 新用例全绿；`cli_test` restore 面用例（非空 exit 1、fail-fast exit 3 文案、partial apply、parse error、dump→restore 往返）全绿且期望未变化。
- Verification: 同 T16 命令集合；另 `cargo test --test library_dump_restore_test --no-default-features -- --test-threads=1`（S24：库面用例在关闭组合运行）。
- Stop when: 退出码/文案逐字节一致要求改变 A6/A9 已批准的入口形态或错误面时返回 Plan。

**Implementation Guidance**

- 实施序 T16 → T17：导出渲染与失败文案构造先下沉，导入重放循环消费同一构造函数；两任务共用同一次模块迁移，T17 的转调在 T16 布局上验收。
- 核心导出实现按 D11 把文本片段交给调用方：库入口把片段拼成 `sql`（每片段行尾 `\n`，与 `emit_stdout` 一致）、告警收集入 `warnings`；CLI 把 sql 片段逐条 `emit_stdout`、告警逐条 `emit_stderr`。闭包/回调的具体形态（两个闭包、单一 enum 分派或收集后返回）非实质，由 act 决定；判据是 CLI stderr 告警先于该表 stdout 片段（保持现有流内顺序）且两侧文本逐字节一致。
- CLI 对 restore 错误的分类映射：核心重放循环返回 `pub(crate)` 分类错误（非空/解析/第 k 条失败），`Database::restore_sql` 按 A9 摊平为 `SqlError`；CLI 消费分类形态映射 `ExitStatus`（`General`/`Sql(_, None)`），保证退出码 1/3 与文案逐字节不变。分类形态是 crate 内实现细节，不进库 API。
- 期望翻转不预期：本 Iteration 不改变任何可观察行为，既有测试期望全部保持；转调后出现期望失败属迁移失误，按 Stop when 处理，不翻期望。

**Invariants**

- R13：CLI `dump`/`restore`/`schema`/`.schema` 的 stdout、stderr、错误文案与退出码逐字节不变——「与 CLI 一致」由共用同一实现构造成立，不建两套行为对照。
- 渲染词表与转义规则逐字节不变；视图不进导出；链断告警不进导出文本（库面放 `warnings`，CLI 面 stderr）。
- 导入逐条 auto-commit、失败即停、已执行保留；空库判定视图不计；目标非空零变化。
- feature 门控边界：核心模块不依赖 clap/csv/ExitStatus；`--no-default-features` 构建（lib + tests）通过。
- 不新增 SQLSTATE 类别；CLI restore 不渲染 SQLSTATE（错误载荷继续 `None`）。

**Acceptance**

- S18：同一库经库导出与 `rtsql dump` 导出文本逐字节相等；库入口不写 stderr；空库返回空文本；视图不进导出（`library_dump_matches_cli_dump_byte_for_byte`）。
- S19：导出文本经库导入恢复进空库；重开后非 INT 主键与唯一约束（含组合）仍拒绝重复、等值命中；`check` 无新 finding；只读句柄导入首条写语句失败且库无变化（roundtrip 用例 + 只读用例）。
- S20：非空目标报错点名要求空库，目标库无变化；只有视图的库视为空（`library_restore_rejects_nonempty_target`）。
- S21：解析失败返回解析错误，零执行，库仍为空（解析失败用例）。
- S22：第 k 条失败的错误文案 `"statement k of n failed …"` 形状，前序已提交、后继未执行、重开可见（中途失败用例）。
- S23：断链库两通道导出同告警文本；库面随返回值、CLI 走 stderr 且 exit 0（对照用例内嵌断言）。
- S24：`--no-default-features` 构建与库面测试通过；CLI 对照测试按既有惯例加 `cli` 门。
- R13：CLI 转调后输出/退出码逐字节不变（`cli_test`、`legacy_compat_test`、`schema_persistence_test` 期望无变化全绿）。

**Requirements Traceability Matrix（本 Iteration）**

| Requirement | Task | First Test |
|---|---|---|
| R11 库模式导出 | T16 | `library_dump_restore_roundtrip_keeps_non_int_keys`（`tests/library_dump_restore_test.rs`；RED 是新 API 的编译失败） |
| R12 库模式导入 | T17 | `library_restore_rejects_nonempty_target`（`tests/library_dump_restore_test.rs`） |
| R13 CLI 复用同一实现 | T16、T17 | `library_dump_matches_cli_dump_byte_for_byte`（`cli` 门控对照测试） |

change 级 RTM（R1–R13 对 T1–T17 的完整映射）见 `../../tasks.md`。

**Verification**

- 库面 + CLI 回归（默认组合，串行）：`cargo test --test library_dump_restore_test --test cli_test --test legacy_compat_test --test schema_persistence_test -- --test-threads=1`。
- 关闭组合（S24）：`cargo check --no-default-features --lib --tests`；`cargo test --test library_dump_restore_test --no-default-features -- --test-threads=1`。
- 受影响邻接集：`non_int_pk_persistence_test`、`non_int_unique_constraint_test`（dump 渲染消费面）、`recovery_tail_persistence_test`（dump 链告警消费面）。
- Cycle 收口全档：`cargo test --lib -- --test-threads=1`（基线 612 + 本 Iteration 新增 lib 单元，如有）。
- 失败含义：任一目标未通过即 Acceptance 未满足；CLI 用例期望变化 = R13 破坏，返回 Plan。

**Gate 2 Readiness**

Step 5 审查通过：无 TBD；无未批准需求裁剪；tasks/design/Cycle 一致（T16/T17 与 Map Iteration 004 的 Tasks、Stable result、Verification boundary、Diagnostic boundary、Non-goals 逐项对应；入口形态按 A6、CLI 语义保留按 A7、告警与文本形态按 A8、错误面按 A9、取消与事务按 A10、下沉清单与转调点按 D11）；Investigation Facts 来自本轮对 `lifecycle.rs` 导出/导入/渲染全链（`:561`/`:606`/`:710`/`:762`/`:800`/`:1212`/`:1283`/`:1311`/`:1324`/`:1347`）、`mod.rs` 失败文案与退出码（`:87-89`/`:1489`/`:1505`）、`session.rs` `.schema` 消费点（`:6`/`:781-851`）、`database.rs` 库面先例与公共入口面（`:1632` `backup_to`、`:664` `path`）、`lib.rs`/Cargo features 门控布局、测试门控惯例与断链夹具（`cli_test::break_chain_at_head`）的实际读码；两个任务含完整执行依据与已定位入口（含错误文案逐字节清单与退出码映射）；验证走真实入口（库 API 调用、真实 CLI 进程对照、真实构建组合），无身份证明机制与判定层；Persisted Evidence 为 none。Split signals：导出与导入共用同一次模块下沉与失败文案构造，拆成两个迭代会让下沉做两遍——不合拆（与 tasks.md 平衡审计一致）。BLOCKED：无。Gate 2 通过（goal 派发授权范围内检查点视为批准，检查标准不降低）。

**Risks and Notes**

- 逐字节一致的脆弱点在渲染 helper 迁移途中的顺手重构：Preserve 明确逻辑原样迁移；转调后任何 `cli_test` 期望失败都按迁移失误处理（Stop when），不翻期望。
- 断链告警库面为返回值、CLI 为 stderr：两通道文本同一构造，S23 对照用例锁定；库入口本身不产生 I/O 副作用（A8）。
- `dump_sql` 的 SqlError 仅作错误通道（表失败/写失败文案原样承载），CLI 全部映射 `General` exit 1；库用户得到的 `message` 与 CLI stderr 一致，`sqlstate` 不作承诺（现状 dump 错误无分类）。
- `restore_sql` 在只读句柄上的失败定位依赖 `execute_stage` 既有只读门（READ_ONLY 分类），不新增前置检查；内存库句柄可导入（无文件语义依赖），与 CLI 内存库拒绝不冲突（拒绝发生在 CLI 编排层，保留）。
- 非空目标 message 的 path 取 `db.path()`：CLI 打开时传入的是 resolved path，两者一致；`:memory:` 句柄的 message 形状随 `path()` 显示，CLI 编排层拒绝在先，不受影响。
- 非空目标与解析失败的错误分类需要 CLI 区分 `General`（exit 1）与 `Sql`（exit 3）：核心返回 `pub(crate)` 分类错误、`restore_sql` 按 A9 摊平，CLI 消费分类形态——单一实现、两处映射，不产生两套判定。
- 旧库静默错读风险不变（A3 用户裁定不承担兼容）：本 Iteration 不涉及旧库检测。

## Act Response

- Status: reported

### 实际改动

**T16（R11/R13 导出面）**

- 新建 `src/dump_restore.rs`（不受 feature 门控，不依赖 clap/csv/ExitStatus/emit_*）：`pub struct DumpOutput { sql, warnings }`；`pub(crate) enum DumpFragment { Warning, Sql }` 片段流（告警先于所属表的 SQL 片段，流内顺序由片段序保持）；`dump_fragments`（导出编排自 `cli::lifecycle::dump` 原样迁移：catalog 表序、视图行不进、链预检不阻断——两形态告警文本逐字节同 CLI、`failed to scan catalog` / `failed to inspect table` 错误面逐字节）；`dump_sql_output`（库面拼装：SQL 片段各补行尾 `\n` 与 `emit_stdout` 一致、告警收进 `warnings`；空库 → 空 `sql` 零告警）；渲染 helper 原样迁移 `create_table_sql` / `render_table_body` / `quote_ident` / `column_type_sql` / `blob_sql_literal` / `sql_literal` / `typed_datetime_literal`；`select_all_rows` 迁移并把错误通道从 `ExitStatus` 换为 `SqlError`（四臂文案逐字节不变，sqlstate None——现状 dump 错误无分类）。
- `src/database.rs`：`Database::dump_sql` 委托方法（`SqlError` 仅作错误通道，A6）。
- `src/lib.rs`：`pub mod dump_restore;` + `pub use dump_restore::DumpOutput;`（crate 根可命名）。
- `src/cli/lifecycle.rs`：`dump` 改转调核心片段流（告警逐条 `emit_stderr`、SQL 片段逐条 `emit_stdout`、错误映射 `General(e.message)` exit 1）；`schema` 保持自身循环、`create_table_sql` 转核心路径；本地渲染 helper 副本删除；余留消费点（import_csv 的 `quote_ident`/`column_type_sql`/`sql_literal`、stats/profile 的 `column_type_sql`、本文件单元测试）经 `use crate::dump_restore::{...}` 转引；顶部未再使用的 `CatalogColumnRow`/`CatalogRow` 导入清理（测试模块自有导入不变）。
- `src/cli/session.rs`：`.schema` 改引 `crate::dump_restore::create_table_sql`（消费点零逻辑改动）。

**T17（R12/R13 导入面）**

- `src/dump_restore.rs`：`pub(crate) enum RestoreFailure { NonEmpty, Scan, Parse, Statement }` 分类形态（crate 内实现细节，不进库 API）+ `into_sql_error`（A9 摊平：NonEmpty/Scan/Parse 无分类，Statement 如实转发 sqlstate）；`ensure_restore_empty`（基表任一行即非空、视图不计；message path 取 `db.path()`，与 CLI resolved path 同一构造）；`restore_replay`（整段 `parse_stage` 失败零执行 → 逐条 `plan_stage`（失败 sqlstate None）+ `execute_stage` auto-commit（失败转发 `SqlError.sqlstate`）→ 首败即停；不渲染、结果静默忽略——自 `cli::lifecycle::restore` 原样迁移）；`sql_failure_message` 自 `cli::mod.rs` 原样迁移（≤200 字符截断、k>1 前缀注记两分支逐字节）。
- `src/database.rs`：`Database::restore_sql` 委托方法（A9 错误面：空库前置 → 重放，两段共用分类形态）。
- `src/cli/lifecycle.rs`：`restore` 改转调——空库检查（核心）先于 `read_restore_input` 的顺序保持、`read_restore_input` 留在 CLI；新增 `restore_exit_status` 分类映射（NonEmpty/Scan → `General` exit 1，Parse/Statement → `Sql(_, None)` exit 3，CLI 不渲染 SQLSTATE 同现状）。
- `src/cli/mod.rs`：`sql_failure_message` 改转调核心（主漏斗 `sql_failure_status` 与 Locked/InvalidKey 分支消费点签名与行为不变）。

**测试**

- 新建 `tests/library_dump_restore_test.rs`（7 用例；纯库面 5 例不加 feature 门，CLI 对照 2 例 `#[cfg(feature = "cli")]`）：`library_dump_restore_roundtrip_keeps_non_int_keys`（T16/R11 首测：TEXT 主键 + 列级 TEXT UNIQUE + 组合 UNIQUE + CHECK + 数值/日期族 DEFAULT + BLOB 的库导出 → 库导入 → close 重开——重复主键/唯一值/组合对拒绝、等值命中、DEFAULT 字面量与类型化日期等值命中、CHECK 继续强制、BLOB 保真、`check_integrity` 无 error 级 finding）、`library_dump_matches_cli_dump_byte_for_byte`（R13/S18：同一库文件真二进制 `rtsql dump` stdout 与 `dump_sql().sql` 逐字节相等、库入口零告警；空库两侧空文本）、`library_dump_broken_chain_warning_matches_cli_stderr`（S23：`break_chain_at_head` 夹具后库面 `warnings` 与 CLI stderr 同文本、点名 catalog 尾页与链终止页、`sql` 纯 SQL、可达行数两通道一致、CLI exit 0）、`library_restore_rejects_nonempty_target`（T17/R12/S20 首测：非空目标 message 与 CLI 同一构造、sqlstate None、目标无变化；建表→建视图→删基表构造 view-only 库视为空可导入）、`library_restore_parse_failure_executes_nothing`（S21：第二条语法错误 → 单层 `Parse error:` 前缀、sqlstate None、零执行）、`library_restore_statement_failure_stops_and_keeps_prefix`（S22：三条语句第二条主键重复 → `"statement 2 of 3 failed"` + 前缀已提交注记 + 语句文本引用、DuplicateKey 无分类如实 None、重开表存在且第三条未执行；CHECK 违反臂转发既有 23514 分类）、`library_restore_readonly_handle_fails_at_first_write`（S19：只读句柄 `statement 1 of 2 failed` 定位首条写语句、库无变化）。

### 与计划的偏差

1. **片段流采用「收集后返回」（`Vec<DumpFragment>`）**，而非两闭包：Implementation Guidance 明示「两个闭包、单一 enum 分派或收集后返回」形态非实质、由 act 决定，判据（stderr 告警先于该表 stdout 片段、两侧文本逐字节一致）满足。已知副作用：CLI dump 失败路径（`failed to dump table {t}` 等）不再保留此前表的已写 stdout 片段（迁移前为流内边导边写）——成功路径与告警路径的 stdout/stderr 逐字节不变，退出码与文案不变；无既有测试锁定失败路径的部分 stdout（`grep "failed to dump table" tests/` 零命中）。Stop when 未触发：渲染词表、catalog 读 API、链告警文本均未改动。
2. **T16/T17 的 RED 为同一次观察**：两任务首测共享同一测试文件，Rust 测试二进制整文件编译——首次运行 11 处编译错误（`dump_sql` ×5、`restore_sql` ×6，`no method found for struct Database`）即两任务 prescribed RED（Plan Context T16 明示「RED = 新 API 编译失败」）；实现分两波落盘（T16 导出面 → T17 导入面）后，按用例名前缀与全文件运行观察 GREEN。
3. **两处新用例期望修正**（新用例自身对既有引擎行为的误设，非既有期望翻转）：blob 查询面 `value_to_json` 渲染裸 hex（`"00"`，`X''` 包裹只在 dump 的 `blob_sql_literal` 面）；只读会话 `wal_buffer` 为 `None`（不可 shutdown，drop 释放句柄）。既有测试期望零翻转——本 Iteration 无行为变化，全部回归集期望原样全绿。

### 自检发现、已修复与遗留 Minor

- Gate 3（Preserve 机械检查）：迁移函数体与 HEAD 逐一程序化 diff——7 个渲染 helper 与 `sql_failure_message` 仅可见性差异（`pub(crate)`，计划要求的实现项可见性），函数体逐字节一致；`select_all_rows` 错误通道换型但四臂文案逐字节保持。
- Gate 3（警告面）：本轮引入的未使用导入已清理；`cargo check --all-targets` 余留 3 处警告经 `git stash` 对照证明全部为 HEAD 既有（caller_operation_test `Write`/`Child`、wal_pair_integrity_test `open_ok`），本轮改动零新警告。`cargo fmt --check` 不在 Verification 集，且基线树含数十文件既有格式偏差，按 Surgical Changes 未处理。
- 遗留 Minor（记录性）：`plan_stage` 实际返回携带 sqlstate 字段的 `PlanFailure`，Investigation Facts 记为「plan_stage 的 PlanError 不携带 sqlstate」；本 Cycle 按 A9 既定口径实现（plan 失败 sqlstate = None，与 CLI 现状载荷逐字节一致），PlanFailure 自身的分类信息未上浮。若后继 Iteration 需要为 plan 期失败提供分类，属 A9 口径变更，须返回 Plan，不属缺陷。
- 无 Critical/Important 遗留。

### 验证命令与实际结果（全部真实运行，`--test-threads=1` 串行）

- RED：`cargo test --test library_dump_restore_test` → 编译失败 11 处 `no method named 'dump_sql'/'restore_sql' found for struct 'Database'`（prescribed RED 形态）。
- GREEN：`cargo test --test library_dump_restore_test -- --test-threads=1` → 7 passed; 0 failed; 0.33s。
- 主验证集：`cargo test --test library_dump_restore_test --test cli_test --test legacy_compat_test --test schema_persistence_test -- --test-threads=1` → cli_test 162 passed / 2 ignored（127.76s）、legacy_compat_test 16 passed、library_dump_restore_test 7 passed、schema_persistence_test 10 passed，全部 0 failed——CLI dump/schema/restore 面期望零变化（R13）。
- S24：`cargo check --no-default-features --lib --tests` → exit 0（仅 HEAD 既有 wal_pair 警告）；`cargo test --test library_dump_restore_test --no-default-features -- --test-threads=1` → 5 passed; 0 failed（CLI 门控两用例按门编译排除）。
- 邻接集：`cargo test --test non_int_pk_persistence_test --test non_int_unique_constraint_test --test recovery_tail_persistence_test -- --test-threads=1` → 2 + 13 + 4 全部 passed（dump 渲染消费面与链告警消费面无回归）。
- Cycle 收口全档：`cargo test --lib -- --test-threads=1` → 612 passed / 1 ignored（与 Iteration 003 基线一致；迁移的 DDL 渲染/sql_literal 单元测试仍在 `cli` 模块原位，经转引路径运行，无新增 lib 单元）。

### Experience Candidates

None —— 无满足 Runbook（已验证可重复/高风险操作路径）或 Issue（change 范围外有证据实质缺陷）条件的发现；PlanFailure sqlstate 口径差异属计划内已批准错误面（见遗留 Minor），不构成范围外缺陷候选。

## Plan Review

- Review Result: accepted

**Findings**

独立阅读增量 `df870bc..a24544f`（8 文件：新建 `src/dump_restore.rs` 480 行、`tests/library_dump_restore_test.rs` 669 行，`lifecycle.rs`/`mod.rs`/`session.rs`/`database.rs`/`lib.rs`/Cycle 文件）与上下文代码（迁移前 `dump`/`restore`/`schema` 全文、`execute_command_inner`→`open_main_or_attach` 开库链、`Database::path` 存储、`sql_failure_status` 签名、`PlanFailure` 定义、`restore_exit_status` 映射），Act Response 声明与代码一致。偏差分类如下，全部非阻塞：

1. **偏差 ①（片段流「收集后返回」）——计划明示允许的形态选择，非 Act 偏离**。Implementation Guidance 原文列「收集后返回」为三种许可形态之一；判据「stderr 告警先于该表 stdout 片段、两侧文本逐字节一致」经代码核对成立（`dump` 消费片段序：`Warning`→`emit_stderr`、`Sql`→`emit_stdout`，片段序即流内序）。已知副作用复核：dump 失败路径不再保留此前表的已写 stdout 片段——`dump_fragments` 的错误文案与两形态链告警同旧 `dump` 逐字对照一致，成功/告警路径与退出码逐字节不变；本 Review 复核 `grep "failed to dump table" tests/` 零命中，无既有测试锁定失败路径的部分 stdout。Acceptance 不覆盖失败路径的部分 stdout 形态，非阻塞。
2. **偏差 ②（两处新用例期望修正）——新用例自身误设的修正，非既有期望翻转**。代码核对：blob 查询面断言裸 hex `"00"`（`library_dump_restore_test.rs:190-196`，`X''` 包裹只在 dump 的 `blob_sql_literal` 面）；只读用例注明只读会话 `wal_buffer` 为 `None`、以 `drop` 释放句柄（`:664-669`）。既有测试文件在增量中零改动（`git diff df870bc..a24544f --stat -- tests/` 仅新文件）——「期望零翻转」结构性成立，R13 的 CLI 回归全绿（cli_test 162 / legacy_compat 16 / schema_persistence 10）为真绿。
3. **偏差 ③（两任务共享同一次 RED 观察）——执行依据明示允许**。T16 First test 原文「RED = 新 API 编译失败」，两任务首测共居同一新建测试文件、Rust 测试二进制整文件编译，一次编译失败观察（11 处 `no method found`）同时构成两个 prescribed RED；GREEN 按用例名分任务观察。与计划无冲突。
4. **Minor finding（记录性）——Investigation Facts 对 `plan_stage` 错误载荷描述不精确（Plan 遗漏，非实质）**。实际 `PlanFailure { message, sqlstate: &'static str }`（`src/pipeline.rs:168-171`）携带分类，Investigation Facts 记为「plan_stage 的 PlanError 不携带 sqlstate」。本 Cycle 实现按 A9 既定口径（plan 失败 sqlstate = None），与 CLI 迁移前载荷（`sql_failure_status(..., None)`）逐字节一致——行为正确；冻结的 Plan Context 不改写，Act 已在自检记录。后继若需 plan 期分类属 A9 口径变更，须返回 Plan。
5. **新证据（现状核对发现，非本 Cycle 缺陷，承载进 Iteration 005 T13 既有范围）**：`tests/decimal_blob_test.rs` 的 `decimal_primary_key_is_rejected`（`:289-315`，列级+表级 DECIMAL 主键拒绝）与 `blob_primary_key_is_rejected`（`:481-510`，同型 BLOB）仍断言 MS61/ISS53 时代的旧拒绝面，与本 change Iteration 000 已交付并验收的放开面（`non_int_primary_key_test.rs:114-118` `k_dec`/`k_blob`，含 DECIMAL 规范等值与 BLOB 唯一性强制）冲突。本轮实测：`cargo test --test decimal_blob_test primary_key -- --test-threads=1` → 2 failed / 0 passed（两用例均在列级 `expect_err` 处 panic，建表已成功）。归因：两用例不在任何已交付 Iteration 的受影响回归集内，属 design D10「断言旧拒绝面的既有测试更新」（T13 点名范围）；T14 全量回归本是兜底机制，现由 T13 先行翻正。与 Iteration 004 的 Acceptance 无关（该 Iteration 未声明 decimal_blob_test 覆盖），非阻塞，不构成 Issue 候选（在 change 范围内由 T13 承载）。
6. **验证结论沿用**（来源：Act Response「验证命令与实际结果」，最终代码状态、串行真实运行，覆盖面与 Cycle Verification 清单一致，未失效）：GREEN 7 passed / 0.33s、主集 7+162+16+10 全绿、S24 `--no-default-features` check exit 0 + 库面 5 passed、邻接 2+13+4 全绿、lib 612 passed / 1 ignored 与 Iteration 003 基线一致。本轮独立读码未发现可疑点，不触发定向重跑；两道不可默认检查满足（完成声明背后有真实 GREEN 运行；本 Review 独立阅读完整 diff 并核对声明与代码一致——含 8 个迁移符号的程序化逐字节对照与四个消费点的行为面核对）。

Preserve 与公共面核对摘要（Evidence 节详列）：7 个渲染 helper 与 `sql_failure_message` 函数体逐字节一致（仅 `pub(crate)` 可见性，计划要求的实现项可见性）；`select_all_rows` 错误通道换 `SqlError` 但四臂文案逐字节；`ensure_restore_empty` 先于 `read_restore_input` 的顺序保持（含原注释意图）；`db.path()` 与 CLI resolved path 同一（`open_main_or_attach` 原样传递、`Database` 原样存储，无规范化）；`restore_exit_status` 对 Statement 臂 sqlstate 以 `..` 丢弃（CLI 载荷同现状 `None`，exit 3）；`DumpOutput` pub + crate 根再导出、实现项 `pub(crate)`、`dump_restore.rs` 导入面无 clap/csv/ExitStatus/emit_*；`DumpOutput`/`RestoreFailure` 公共面形态与 D11/A6–A9 逐项一致。

**Evidence**

- 代码核对：`src/dump_restore.rs` 全文（导入面、`DumpOutput`/`DumpFragment`/`RestoreFailure` 形态、`dump_fragments`/`dump_sql_output`/`ensure_restore_empty`/`restore_replay`/`sql_failure_message`）；`src/cli/lifecycle.rs` `dump`（`:611-648`）、`restore`（`:657-695`）、`restore_exit_status`（`:701-710`）、`schema`（`:562-603`，与迁移前逐字一致）、`read_restore_input` 留驻；`src/cli/mod.rs` `sql_failure_message` 转调（diff）；`src/cli/session.rs` `.schema` 改引核心路径（diff，零逻辑改动）；`src/database.rs` `dump_sql`/`restore_sql` 委托（`:1617-1642`）；`src/lib.rs` `pub mod dump_restore` + `pub use DumpOutput`（diff）。
- 程序化对照：迁移符号函数体 vs `df870bc` 原体——`sql_literal`/`typed_datetime_literal`/`create_table_sql`/`render_table_body`/`quote_ident`/`column_type_sql`/`blob_sql_literal`/`sql_failure_message` 8/8 在可见性归一后逐字节一致；`select_all_rows` 通道换型 diff 复核四臂文案逐字节保持。
- 测试核对：`tests/library_dump_restore_test.rs` 7 用例与 Acceptance S18–S24 逐项对应（roundtrip / byte-for-byte 真二进制对照 / broken-chain 双通道 / nonempty+view-only / parse 零执行 / statement 失败定位与 sqlstate 如实 / readonly）。
- 现状核对（为本 Review 与后继 Iteration 补查所跑，非重跑 Act 验证）：`cargo test --test decimal_blob_test primary_key -- --test-threads=1` → 2 failed（Findings 5）；`cargo test --test sql_differential_test -- --test-threads=1` → 13 passed / 0 failed / 4.16s（差分子集在 MS66 行为下零白名单外分歧，作 Iteration 005 起点事实）。
- 验证沿用：Act Response 验证节全部命令与结果（见 Findings 6），不重复运行。

**Follow-up Decision**

Acceptance 八面（S18–S24、R13）全部满足：库导出与 CLI stdout 逐字节相等有真实二进制对照用例、断链告警双通道同源、导入五面（非空含 view-only/解析零执行/语句失败定位/只读/往返）齐备、CLI 回归零翻转有结构性证明（既有测试文件零改动 + 回归集全绿）、`--no-default-features` 构建与库面用例通过；三项偏差均非阻塞且在计划许可内（①②③），一处 Minor 记录性、一处新证据已规划进 Iteration 005 T13；R11/R12/R13 首测映射齐全，RTM 与 Iteration Plan 保持不变。→ 接受本 Cycle，按 Map 展开 Iteration 005（收口：T13、T14）。

**Next Cycle**

None

**Next Iteration**

`iterations/005-wrap-up/000-initial.md`（本轮展开，T13、T14：差分白名单与 legacy fixture 同步、断言旧拒绝面的既有测试翻正、分批全量回归收口）
