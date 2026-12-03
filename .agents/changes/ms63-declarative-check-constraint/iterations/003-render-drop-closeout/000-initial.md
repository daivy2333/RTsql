# Iteration 003 / Cycle 000: 渲染往返、DROP COLUMN 连带与收尾验证——schema/dump 渲染、连带删除、恢复通道与全量收尾

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T8, T9, T10
- Inherited scope: MS63 Scope 全部（milestone `MS63-declarative-check-constraint.md`）；proposal.md 裁定 1–4 与附带语义决定；design.md D1–D8、D9、D12（Iteration 000/002 交付）与 D13（本次调查补记——DROP 连带的恢复通道必要机制）；Iteration 000/001/002 全部交付面继续有效——CHECK 编译单元（`compile_check`/`compile_table_checks`/`walk_check_expr` 语法域 walker）、CREATE TABLE 声明臂（D8：列级/表级提取、D1 命名消歧、建表期编译验证、表级 `CONSTRAINT name CHECK` 具名提取臂——restore 重放的消费面）、catalog 约束节持久化与 open 重建（D5）、`update_table_checks` 整体替换函数（T3 为本 Iteration 预留）、`TableMeta.checks` 与 `set_table_checks` 注入通道、三写口 + ALTER 存量行校验的 `evaluate_check_gate` 求值门、`CheckViolation`（23514）/`CheckConstraintBroken`（0A000）错误面。
- Excluded scope: README 文档、ADD COLUMN 带 PRIMARY KEY/UNIQUE/FOREIGN KEY（I112 其余）、`ALTER TABLE DROP CONSTRAINT` / `ADD CONSTRAINT`（保持点名拒绝——本 Iteration 不新增解除单条约束通道）、`__tables`/`__columns` 暴露约束清单、升级演练语料（D12 后续）、既有已报告 Issue 候选（CALL 实参不接受负数字面量——维持只报告，不在本 Iteration）、大表校验性能设计。

**Objective**

T8：`create_table_sql` 渲染持久化约束（`CONSTRAINT "<name>" CHECK (<expr>)`），`rtsql schema`、`rtsql dump`、交互 `.schema` 三个共用同一函数的通道输出约束；restore 经既有 plan_stage 重放渲染 DDL 重建约束（S10：dump→restore 后违反写入被拒、dump→restore→dump 幂等）；无 CHECK 表渲染输出逐字节不变。

T9：`ALTER TABLE DROP COLUMN` 删到被 CHECK 引用的列时连带删除约束、不引用的保留并继续生效（S12，proposal 裁定 2 CASCADE 语义）；存活判定按持久化文本的列引用集合（计划臂计算）；窄化布局、catalog 约束节、WAL `ColumnNarrowing` 意图记录与恢复发布通道（重放 Step 1.5 + checkpoint 截断前发布）全链携带存活清单——提交后、发布前崩溃重开不出现引用被删列的陈旧约束（砖化面，Iteration 002 补偿序处置的同型缺陷在此通道的预防）；无 CHECK 表的 DROP COLUMN 行为与 WAL/目录字节面逐字节不变。

T10：按 Iteration Plan 分级完成收尾验证（受影响回归集 + 端到端 + 全量套件分批）与 change 结构自检。

**Investigation Facts**

- Starting point: 分支 HEAD b631172（Iteration 002 复审 accepted 提交；产品代码与 84e1cb4 一致——b631172 仅写 Review 文档），工作区干净。沿用 Iteration 002 最终 Act Response 验证结论（2026-12-03 当次实跑，最终代码状态即当前状态，覆盖未变化）：`cargo build` 0 warning；alter_table_test 20、ddl_layout_publication_test 12、ddl_catalog_transactional_test 3、planner_test 122、constraint_enforcement_test 28、`--lib` 581 + 1 ignored，全部串行 `--test-threads=1` 全绿；更早的 Iteration 000 结论（56c8f52 面：constraint_enforcement_test 28、schema_persistence_test 9、upsert_test 36 等）按其 Response 注明沿用。000 Plan Review `Review Result: accepted`（16c8cdf）、001 复审 accepted（a8687e7）、002 复审 accepted（b631172）。本次新补基线（2026-12-03 实跑，HEAD b631172，串行 `--test-threads=1`，T8/T9 受影响但既有结论未覆盖的目标）：cli_test、cli_session_test、schema_persistence_test、legacy_compat_test、drop_persistence_test、ddl_crash_recovery_test、ddl_rewrite_consistency_test、statement_cancellation_test、wal_record_test、catalog_durability_test——结果见下方 Baseline 行。

  Baseline: 2026-12-03 实跑（HEAD b631172，10 目标一次调用批内串行 `--test-threads=1`，exit 0 全绿）：catalog_durability_test 4、cli_session_test 46、cli_test 162 + 2 ignored、ddl_crash_recovery_test 6、ddl_rewrite_consistency_test 9、drop_persistence_test 11、legacy_compat_test 16、schema_persistence_test 9、statement_cancellation_test 9、wal_record_test 14——合计 286 passed + 2 ignored，0 failed。

- Current-State Evidence（全部为当前分支实读确认）:

  T8 渲染与往返通道（`src/cli/lifecycle.rs`、`src/cli/session.rs`）:
  - `create_table_sql(table: &CatalogRow, columns: &[CatalogColumnRow]) -> String`（lifecycle.rs:1212–1262，`pub(crate)`）：列渲染序 PRIMARY KEY（仅 INTEGER，:1229–1234）→ AUTOINCREMENT（随 PK）→ NOT NULL → UNIQUE（仅 INTEGER）→ DEFAULT（日期族 `typed_datetime_literal`，:1244–1253）；表名 `quote_ident`（:1257–1261）；`quote_ident`（:1264–1266，恒双引号、内部 `"` 加倍）。**入参 `CatalogRow` 已携带 `checks: Vec<StoredCheck>`**（catalog.rs:144；`scan_tables` 反序列化链恢复，schema_persistence_test::check_constraint_survives_reopen 实证 `expr == "age > 0"` 即 `Expr::to_string()` 的 parse→Display 不动点）——渲染函数无需新数据通道。
  - 三调用点全部经 `scan_tables`（行含 checks）+ `scan_columns`（column_index 升序）进入：`rtsql schema`（lifecycle.rs:590）、`rtsql dump`（:662，随后逐表 INSERT 流）、交互 `.schema`（session.rs:851 `table_ddl_for_row` ← `meta_schema` :783–816，输出与 `rtsql schema` 逐字相同）——**单渲染点覆盖三通道**，session.rs 无需改动。
  - restore（lifecycle.rs:800–878）：目标空库校验 → `parse_stage` 全串解析（:837）→ 逐条 `plan_stage`（:846，完整 planner）→ `execute_stage`（:857，逐条 auto-commit）。渲染 DDL 的 `CONSTRAINT "name" CHECK (expr)` 由 sqlparser 解析为 `TableConstraint::Check { name: Some(_), .. }`，经 T2 交付的建表表级具名 CHECK 提取臂消费（D1 用户名）——**restore 侧零改动**，约束随 DDL 重建。
  - 测试面：tests/schema_persistence_test.rs（9 用例，文件级 `#![cfg(feature = "network")]`；:248 `check_constraint_survives_reopen` 为 R4 见证——open/close 真实通道 + expr 不动点实证）。Cargo default features = `["cli", "network", "crypto"]`（Cargo.toml:34）——集成测试默认全跑；新测试用 `#[cfg(all(feature = "network", feature = "cli"))]` 单用例门（CARGO_BIN_EXE 需 cli feature；alter_table_test 文件级双 feature 门为同型先例，本文件不动文件级门）。cli_test.rs（`run_cli` :28 真二进制；dump/restore 套件 :1283–1500+，`test_schema_unique_roundtrip` :1114、`test_dump_restore_roundtrip` :1309、全形状 :1407——既有 DDL 文本断言面）。cli_session_test.rs（`run_cli_stdin(dir, &["app"], input)` :98–103——stdin 驱动交互会话，`.schema` 断言入口）。

  T9 DROP COLUMN 全链:
  - 计划臂（`build_alter_table`，ddl_dml.rs:1706–1977，`&mut self`——Iter002 签名）：DropColumn 臂 :1933–1964——`IF EXISTS`（:1939）/`CASCADE` 旗标（:1944）点名拒绝（0A000；裁定 2 的「CASCADE 语义」是行为语义，SQL 旗标保持拒绝）；`column_list.iter().position` 定位列位（:1950–1953）；守卫矩阵：最后一列（:1955）/PK/UNIQUE/二级索引（计划臂与存储防护士双层）；构造 `AlterTableOp::DropColumn { column_name }`（:1964，全库构造点唯一）。builder 通道齐备：`self.table_checks`（持久化约束文本，`register_table_schema` 注入 pipeline.rs:4673，与 ADD COLUMN 臂 taken_names 种子同源）、`self.tables`（列名清单）、`self.table_column_types`（storage 类型，缺位 String(255) 兜底）——ADD COLUMN 编译趟 :1888–1922 为同通道消费先例。
  - 节点与消费者（全库枚举三点）：`AlterTableOp::DropColumn { column_name }`（plan.rs:624）；执行器解构（alter_table.rs:146）；plan_format 显示（plan_format.rs:276）。derive `Debug, Clone`。
  - 执行器（alter_table.rs:146–231）：回收在途隐式事务（:152）→ begin tx（:161）→ 语句作用域守卫（:166）→ `alter_drop_column(&table, column, tx_id, tx_manager, wal)`（:167–177）→ 提交（:180）→ `register_committed_narrowing`（:193，同步无让出点）→ 测试窗口 `pause_at_ddl_commit_window`（:201）→ `apply_column_drop`（:207）；失败 → abort + 守卫处置（:213–230）。
  - 存储（table_manager.rs）：`alter_drop_column`（:1617–1959）——防护士（列不存在/末列/PK/UNIQUE/二级索引，:1628–1664）→ 窄化令牌 `try_acquire`（:1670）+ `NarrowingGuard`（:1680）→ 被删列目录行快照（:1685–1696）→ `narrowed_meta(&old, removed)` 窄化布局（:1702）→ 数据面改写（逐行 DELETE/INSERT 经既有 DML 通道，:1723–1926）→ WAL 意图记录 `ColumnNarrowing { tx_id, table_name, removed_column_index, new_column_count }`（:1942–1950，改写成功后、提交前，与事务数据记录同次持久化）→ 返回 `PendingColumnDrop`（:1952–1958，含捕获布局 `narrowed_layout`）。`narrowed_meta`（:313–388）：布局推导单点（两调用点 :1702 与 :2062），`checks: old.checks.clone()` 逐字节继承（:384–386，MS63 注释明示「连带处置属 Iteration 003」）。`apply_column_drop`（:1982–2024）：幂等判据 = 目录广告列数（:1983–1990，唯一权威；相等 ⇒ 不改页不清令牌）→ `rewrite_column_rows_drop`（:1992）→ `publish_narrowed_table_row`（:2001——列数下调 + 二级列号平移 + **`flush_commit_point` 刷盘提交点**，catalog.rs:491–527：flush_all_except 先刷全部脏页、提交页最后）→ 捕获布局换入 `tables`（:2014）→ 清令牌 + 撤登记（:2021–2022）；目录步骤失败 → `keep_narrowing` + 语句仍返回成功（读者继续被明确拒绝）。
  - 恢复通道（**本次调查确立的 T9 关键机制**）：WAL 重放 Step 1.5（recovery.rs:947–969）按提交过滤意图记录 → `publish_column_narrowing(table, removed_index, new_count)`（table_manager.rs:2040–2068，幂等判据同列数）→ `rewrite_column_rows_drop` → `publish_narrowed_table_row` → `narrowed_meta` 重推导换入；checkpoint 截断 WAL 前调 `publish_committed_narrowings`（:2108–2126）经进程内 `CommittedNarrowing` 登记（:833–840，`register` :2085 同步捕获）走同一入口。**缺口：意图记录与登记均不携带存活清单，storage/wal 层按 M21 不得反向依赖 planning、无法从文本重算**——崩溃落在「提交完成 → apply_column_drop 完成」窗口时，重开发布只会继承旧 checks（`narrowed_meta` :384），目录约束节仍是引用被删列的陈旧清单 ⇒ 该表写入计划期 42703 点名失败（砖化，Iteration 002 A14 同型面的恢复通道变体）。⇒ D13（design.md 补记）：`ColumnNarrowing` 载荷尾部追加存活清单节（仅清单变化时写出）、`CommittedNarrowing` 与 `narrowed_meta` 同步携带、`publish_column_narrowing` 在 `publish_narrowed_table_row` 之前经 `update_table_checks` 应用（列数刷盘把约束节页一并发布——单发布点纪律不变）。
  - WAL 记录编解码（record.rs）：`ColumnNarrowing = 0x0A`（:70/:98/:149）；decode（:568–598）顺序读 `tx_id(8B) | u16 len+name | u32 | u32`，**读毕即返回、尾部剩余字节现被忽略**——可选尾段（`u16 count | count × (u16 name_len | name | u16 expr_len | expr)`，与 catalog D5 约束节同形）可在不破坏既有字段读取的前提下追加；encode（:406）；Display（:740–748）。WAL 帧有校验和——节存在但解析失败按 `IncompleteRecord` 显式失败（静默读空会丢存活清单；与 catalog 尾段「读空」宽容取向不同，帧完整性已由校验和保证）。
  - `update_table_checks(name, checks)`（catalog.rs:824–845）：整体替换、非刷盘、绝对赋值（重放幂等）、deserialize→mutate→serialize 既有模式——T3 文档注释明示 DROP COLUMN（本 Iteration）复用；**catalog.rs 本 Iteration 零改动**。
  - 存活判定的编译复用（check.rs）：`compile_check(table, columns, name, expr_text)`（:43–77）——`SELECT <expr>` 重解析 → `walk_check_expr` 语法域 walker（列引用按入参列名清单定位收集，未知列不收集不拒绝 :175–181；子查询/NOW/占位符/外表限定四类点名拒绝 :202–205）→ `build_where` 编译。**健康文本（SQL 可达的全部存量）按当前列清单编译必成功**（DDL 期对同一清单编译通过才持久化，D8/D12）→ `referenced_columns` 列位即引用集合。编译失败（仅 sqlparser 升级损坏文本，SQL 不可达）降级为 parse-only 名字收集：`parse_sql("SELECT <expr>")` 成功则极简永不拒绝的标识符收集（裸 `Identifier` + 目标表自限定的两段 `CompoundIdentifier`，大小写不敏感），按名字判定；连 parse 都失败 → 视同引用被删列（移除）——不可解析文本永不再可编译，保留它使该表写入永久被拒（砖化）而无任何执行价值，移除与 CASCADE 语义的保守向一致；该分支 SQL 层不可达（D12），仅直构 catalog 行的单测可达。

  测试面（T9/T10）:
  - tests/alter_table_test.rs（20 用例，`#![cfg(all(feature = "network", feature = "cli"))]`；夹具 `open_db`/`seed_two_col`（t(id INT PK, v INT) 三行）`/exec_ok`/`query_rows`/`expect_plan_error`/`to_response`/`expect_check_violation`（Iter002 增，消息点名 + 23514 断言））：DROP 套件 :432–584+（形状/守卫/持久/dump 往返 :513/:崩溃两态 :568——`db.buffer_pool.flush_all()` 崩溃模型）；Iter002 交付的 CHECK 用例与 helper 复用。
  - tests/ddl_layout_publication_test.rs（**T9 恢复通道用例的落点**——既有崩溃窗口模型齐备：`arm_ddl_commit_window` + `park_at_commit_window`（:162，语句真实停在「提交完成 → 目录应用」窗口）+ `crash`（:94，drop 句柄不 close）+ reopen；先例 `committed_narrowing_is_published_after_crash`（:293，重放 Step 1.5 发布实走）、`checkpoint_does_not_lose_unpublished_narrowing`（:375，checkpoint 截断通道）、`publication_is_idempotent_across_repeated_recoveries`（:346）；:489 `failed_add_column_with_check_leaks_no_constraint` 为 Iter002 A14 同型）。注意：正常完成的 DROP 语句在 `execute_sql` 返回时 `apply_column_drop` 已执行且列数刷盘已落盘——重开走幂等早退；**只有停在窗口内被放弃的语句**才让重放发布实做工作。
  - tests/drop_persistence_test.rs（「checkpoint 前崩溃时已完成 DROP 的两态一致」——WAL shutdown 不落 checkpoint 模型；T9 后为受影响回归：其重开断言须在带 CHECK 表场景下仍成立）。
  - tests/wal_record_test.rs（WAL 记录编解码目标——D13 载荷扩展的编解码往返用例落点）。
  - tests/ddl_crash_recovery_test.rs / ddl_rewrite_consistency_test.rs / ddl_catalog_transactional_test.rs / ddl_layout_publication_test.rs / statement_cancellation_test.rs：DROP 崩溃矩阵 / 改写一致性 / 目录窗口 / 布防窗口 / 放弃回收（共享 `alter_drop_column`–`apply_column_drop` 机制回归）。
  - tests/catalog_durability_test.rs（catalog 行更新链 durability）；tests/legacy_compat_test.rs（旧 dump 文本合同 :658–664——无 CHECK 渲染逐字节不变的直接见证）。

- Code and Critical Path:
  T8：`create_table_sql` 在列清单 join 后、右括号前追加 `", CONSTRAINT \"<name>\" CHECK (<expr>)"`（仅 `table.checks` 非空；名字 `quote_ident`、expr 原文插入）——三通道（schema/dump/.schema）同函数同输出；restore 重放该 DDL 经 T2 具名表级臂重建（零改动）；幂等依赖 `Expr::to_string()` 的 parse→Display 不动点（视图定义 `query.to_string()` 用时重解析同源先例；Iter000 reopen 测试实证 `age > 0`）。
  T9：SQL `ALTER TABLE t DROP COLUMN c` → plan_stage（注入 checks/列名/类型）→ `build_alter_table` DropColumn 臂（守卫不变 → 逐条存活判定：`compile_check` 列位集合为主、parse-only 名字收集为降级、不可解析移除 → `DropColumn { column_name, surviving_checks }`）→ 执行器（事务/守卫/提交序不变）→ `alter_drop_column(…, &surviving_checks)`：窄化布局携带存活（`narrowed_meta` 增 checks 参数）→ 数据改写 → WAL 意图记录（清单变化时载荷尾段携带存活）→ 提交 → 登记（携带存活）→ `apply_column_drop` 安装块：`rewrite_column_rows_drop` → （清单变化时）`update_table_checks(surviving)` → `publish_narrowed_table_row`（列数刷盘提交点一并发布约束节页）→ 换入布局 → 清令牌。崩溃重开 → Step 1.5 / checkpoint 发布 → `publish_column_narrowing(…, &surviving)`（意图记录/登记携带）→ 同序应用 → 布局 checks = 存活。写路径后续 INSERT/UPDATE 经 `register_table_schema` 注入存活清单 → `compile_table_checks` 对窄化后列清单编译——存活约束继续生效、被删约束消失。M21 层向：WAL/登记/窄化布局只持 `StoredCheck` 文本，无跨层环边。

**Implementation Guidance**

1. 实施顺序：T8（渲染 + 往返测试翻转）→ T9 计划臂（存活判定）→ 节点/执行器/存储/D13 通道 → T9 测试 → T10 收尾。T8 与 T9 无代码耦合（T8 渲染消费 `table.checks`，T9 改变其内容——T8 测试不受 T9 影响），顺序仅为 diff 可读性。每任务完成后 Gate 3 自检。
2. T8 渲染形态严格按 D11：`CONSTRAINT "<name>" CHECK (<expr 原文>)`，名字 `quote_ident`（既有 helper，不新建转义）；expr 原文直接插入（不重排序、不再引号）；多条约束按 `Vec` 声明序逐条渲染；无 CHECK 表一个字节都不多（前缀 `, ` 属约束段，空清单不触发）。`create_table_sql` 签名不变（`CatalogRow` 已携带 checks）；三个调用点零改动。
3. T9 存活判定：主路径复用 `self.compile_check(&table_name, &columns, &check.name, &check.expr)`（`columns` = 当前全列：`self.tables` 名单 + `self.table_column_types` 类型，String(255) 兜底先例同型）→ `referenced_columns` 含被删列位 ⇒ 移除。降级路径（`compile_check` Err）不得复制 walker：新增极简 parse-only 纯函数（check.rs 内，永不拒绝、只收集裸标识符 + 目标表自限定两段限定标识符的名字，比较 `to_lowercase`）；`parse_sql` 亦失败 ⇒ 该条移除（视同引用；Risks 记 defensive-unreachable）。存活清单保持声明序。`taken_names`/命名逻辑本任务不涉及（DROP 不新建约束）。
4. T9 通道接线：`DropColumn` 变体增 `surviving_checks: Vec<StoredCheck>`（仅文本——DROP 不求值，无需编译产物字段，与 AddColumn 的双清单形态不同是有意差异）；plan_format 模式解构同步。执行器原样透传 `&node.surviving_checks`。`alter_drop_column` 增参数；`narrowed_meta` 增 `checks: Vec<StoredCheck>` 参数（两调用点同步：正常路径传存活、恢复发布传意图携带清单）。WAL 载荷尾段：encode 在清单变化时追加节（判定 = 存活 ≠ 原清单；子集关系下长度相等即内容相等）、decode 在读毕既有字段后剩余 ≥2 字节才解析、节解析失败 `IncompleteRecord`；Display 补充清单计数。`apply_column_drop` 与 `publish_column_narrowing` 安装块内 `update_table_checks` 置于 `publish_narrowed_table_row` **之前**（列数刷盘 flush_all_except 把约束节页一并落盘——单发布点纪律）；调用门 = 目录行现清单 ≠ 存活清单（读 `scan_tables` 行的 `checks` 判定；相等不调——避免 catalog 链无谓增长，无 CHECK 表零触碰）。`PendingColumnDrop`/`CommittedNarrowing` 携带存活清单（来源 = 窄化布局 checks / 意图记录节）。
5. T9 测试：`alter_table_test` 正向面（连带移除 + 存活保留生效 + close/reopen 持久 + dump 不含被删约束）与 `ddl_layout_publication_test` 恢复通道面（CHECK 表 DROP 引用列 → `park_at_commit_window` 停窗 → `crash` → reopen → 被删约束消失、存活约束仍拒绝违反写入——`committed_narrowing_is_published_after_crash` 同型扩展）为必交付；`wal_record_test` 编解码往返（有节/无节/节损坏）为 D13 直接见证。测试串行 `--test-threads=1`，新用例独立 TempDir。
6. T10 收尾：默认档目标清单见 tasks.md Iteration 003 Verification boundary（基线与 000–002 结论沿用 + 本 Iteration GREEN 后收尾重跑受影响目标）；全量分批严格按 M19 runbook（`cargo test --lib --bins -- --test-threads=1` 首批；`ls tests/*.rs | sort` 字典序切批 8–12 目标；每批 `--test-threads=1`；每批记录退出码与 passed/failed/ignored 计数）；change 结构自检（tasks 状态与实际一致、design 与实现一致、Iteration/Cycle 文件齐全、Review Result 与流程状态一致）。
7. 验证走真实入口：T8 全部经真二进制（`CARGO_BIN_EXE_rtsql` 的 schema/dump/restore 与 stdin 会话）；T9 正向面经真实 SQL 入口、恢复面经真实崩溃模型（drop 句柄不 close + reopen）；不建判定层、不设身份证明机制（公共规则 › 行为约束）。

**Task Definitions**

### T8: schema/dump/.schema 渲染约束与 restore 往返

- Requirement/Scenario: R9（S10）；R11/S13 渲染面（无 CHECK 表输出逐字节不变）；R12/D4 渲染面（dump 渲染持久化原文）
- Depends on: None（Iteration 000 持久化交付面即全部前提）
- Targets: `src/cli/lifecycle.rs::create_table_sql`（唯一产品代码修改点）
- Current behavior: `rtsql schema` / `rtsql dump` / 交互 `.schema` 输出的 CREATE TABLE 只含列定义（PK/AUTOINCREMENT/NOT NULL/UNIQUE/DEFAULT），不渲染 CHECK——restore 重建的表无约束（S10 未达成）；带 CHECK 表与无 CHECK 表输出差异为零。
- Required behavior:
  - A. `create_table_sql` 在列清单后、右括号前按声明序追加每条约束 `, CONSTRAINT "<name>" CHECK (<expr>)`（名字经既有 `quote_ident`；expr 原文插入）；`table.checks` 为空时输出与现状逐字节一致。
  - B. 三通道可观察：`rtsql schema <db>` 每行含约束段；`rtsql dump <db>` 的 CREATE TABLE 行含约束段；交互会话 `.schema`（无参与带单表参数两形态）输出与 `rtsql schema` 逐字相同（同一函数）。
  - C. restore 往返：dump 文本经 `rtsql restore` 重建后约束生效（重建表上违反 INSERT 被 23514 点名拒绝、NULL/满足行成功）；dump→restore→dump 幂等（第二次 dump 的 CREATE TABLE 行与第一次逐字节相同）。
  - D. 列渲染序（PK → NOT NULL → UNIQUE → DEFAULT）、类型长名渲染（ISS12）、日期族 DEFAULT 字面量渲染不变。
- Preserve: 无 CHECK 表（含全部存量库、legacy 样本库）三通道输出逐字节不变；`quote_ident`/`column_type_sql`/`typed_datetime_literal`/`sql_literal` 零改动；restore 命令编排（空库校验、逐条执行、fail-fast、退出码）零改动；schema/dump 命令编排（视图过滤、数据链预检告警、INSERT 流）零改动。
- Forbidden: 不动 `session.rs`（`.schema` 经同一函数获得行为）；不渲染二级索引、视图、非 INTEGER PK/UNIQUE 之外的任何新元素；不给 expr 文本做任何归一化或重排；不改 `CatalogRow`/`StoredCheck`。
- First test: `tests/schema_persistence_test.rs` 新增 `check_rendered_in_schema_and_dump_roundtrip`（`#[cfg(all(feature = "network", feature = "cli"))]`——文件级门不动；真二进制：建带 CHECK 表 → `rtsql dump` stdout 断言 `CONSTRAINT "t_age_check" CHECK (age > 0)` → `rtsql restore` 到新库 → 违反 INSERT 被拒（23514 点名）→ 二次 dump 与首次 CREATE 行逐字节相同）——**RED 形态**：当前 dump 输出无 `CONSTRAINT` 子串，首断言失败。
- GREEN condition: First test 全流程 GREEN；`cli_session_test` 新增 `.schema` 用例（stdin 会话建 CHECK 表 + `.schema` 输出含 `CONSTRAINT "…" CHECK (…)`）GREEN；`rtsql schema` 断言（可并入 First test 或 cli_test 既有套件旁新增）GREEN；受影响回归（cli_test、cli_session_test、schema_persistence_test、legacy_compat_test、alter_table_test、catalog_durability_test）GREEN。
- Verification: `cargo test --test schema_persistence_test -- --test-threads=1`（渲染 + 往返 + 既有 9 用例）；`cargo test --test cli_session_test -- --test-threads=1`（.schema 用例 + 既有回归）；`cargo test --test cli_test -- --test-threads=1`（dump 文本面回归）；`cargo test --test legacy_compat_test -- --test-threads=1`（无 CHECK 渲染逐字节不变的合同见证）；全部串行。
- Stop when: 渲染形态迫使改动 `CatalogRow`/`StoredCheck` 或三个调用点签名 → 返回 Plan；restore 重放渲染 DDL 在计划期被拒（T2 具名臂不接受渲染文本）→ 返回 Plan；expr 不动点在所选测试表达式上不成立（二次 dump 文本漂移）且无法在 D11 形态内解决 → 返回 Plan。

### T9: DROP COLUMN 连带删除约束（含恢复通道 D13）

- Requirement/Scenario: R10（S12，裁定 2 CASCADE 语义）；R11/S13 的 DROP 面（无 CHECK 表行为与 WAL/目录字节面不变）；R4/R2 的连带面（存活约束持久化与持续生效）
- Depends on: T8 无依赖；本任务依赖 Iteration 000（持久化与编译单元）、Iteration 002（ALTER 臂形态与 `update_table_checks`）
- Targets: `src/parser/planner/ddl_dml.rs::build_alter_table` DropColumn 臂（存活判定 + 构造）、`src/parser/planner/check.rs`（parse-only 名字收集降级函数）、`src/executor/plan.rs::AlterTableOp::DropColumn`（增字段）、`src/executor/plan_format.rs`（模式解构同步）、`src/executor/alter_table.rs`（透传）、`src/storage/data/table_manager.rs::alter_drop_column` / `narrowed_meta` / `apply_column_drop` / `publish_column_narrowing` / `PendingColumnDrop` / `CommittedNarrowing` / `register_committed_narrowing`（存活清单携带与目录更新）、`src/wal/record.rs`（ColumnNarrowing 载荷尾段编解码与 Display）、`src/wal/recovery.rs`（Step 1.5 透传存活清单）
- Current behavior: DROP COLUMN 任意列不触碰约束——`narrowed_meta` 逐字节继承 `old.checks`（table_manager.rs:384–386），目录约束节、WAL 意图记录、恢复发布通道均不携带存活概念；删到被引用列后约束仍指向已删列：后续写入计划期编译该约束按窄化列清单解析 → 42703 点名失败（表砖化）；崩溃落在提交→发布窗口时重开发布同样继承陈旧清单（同型砖化）。
- Required behavior:
  - A. 计划臂存活判定：对 `self.table_checks` 每条按当前列清单 `compile_check`——`referenced_columns` 含被删列位 ⇒ 移除；编译 Err（SQL 不可达的损坏文本）降级 parse-only 名字收集按名判定（收集含被删列名 ⇒ 移除）；连解析都失败 ⇒ 移除（视同引用，defensive-unreachable）；存活清单保持声明序；SQL `CASCADE` 旗标与 `IF EXISTS` 保持既有点名拒绝。
  - B. 节点：`DropColumn { column_name, surviving_checks }`；plan_format 同步；无 CHECK 表存活清单为空。
  - C. 执行与目录：DROP 成功后——被引用约束从目录约束节与活布局移除、不引用的保留且继续生效（后续违反写入 23514 点名保留约束）；close/reopen 后同态（catalog 重建）；`.schema`/dump 渲染不含被删约束、保留约束照常渲染。
  - D. 恢复通道（D13）：WAL `ColumnNarrowing` 意图记录在存活清单 ≠ 原清单时载荷尾段携带存活清单（无 CHECK 表、未删到约束的 DROP 字节面逐字节不变）；`CommittedNarrowing` 登记与 `narrowed_meta` 派生布局同步携带；重放 Step 1.5 与 checkpoint 截断前发布两条通道在 `publish_narrowed_table_row` 之前经 `update_table_checks` 应用存活清单（目录行现清单 ≠ 存活时才调用）——提交后、发布前崩溃重开的库：被删约束不在目录与布局中、存活约束生效、写路径无 42703。
  - E. 无 CHECK 表的 DROP COLUMN：全链（计划、执行、窄化布局、WAL 记录、目录、恢复发布）行为与字节面逐字节不变。
- Preserve: DropColumn 既有守卫矩阵（末列/PK/UNIQUE/二级索引/`CASCADE` 旗标/`IF EXISTS`）与错误文本逐字节不变；`alter_drop_column` 既有门序（防护士 → 令牌 → 目录行快照 → 窄化布局 → 数据改写 → WAL 意图 → Pending 返回）相对位置不变（存活清单为参数传递与布局字段，非新步骤）；`apply_column_drop`/`publish_column_narrowing` 的列数幂等判据、目录步骤序、keep_narrowing 失败语义、清令牌/撤登记时机不变（约束节更新为插入步，列数刷盘仍是最后发布）；`update_table_checks` 零改动复用；WAL 意图记录的写入时机（改写成功后、提交前）与提交过滤语义不变；数据面改写、版本链、索引维护零触碰；`evaluate_check_gate` 求值面零触碰（DELETE/ALTER 不求值——生效性由后续 DML 的既有门见证）。
- Forbidden: 不动 ADD COLUMN 臂与 `alter_add_column`（002 交付面）；不动数据面改写循环与 `rewrite_column_rows_drop` 本体；不新增错误变体或 SQLSTATE 分支（节解析失败用既有 `WalError::IncompleteRecord`）；不改 catalog.rs；不给 `DROP CONSTRAINT`/`ADD CONSTRAINT` 任何新语义；不动 `parse_check_section`/catalog 尾段布局。
- First test: `tests/alter_table_test.rs` 新增 `drop_column_removes_referencing_check`（建表 `t (id INT PRIMARY KEY, age INT CHECK (age > 0), v INT)` + 额外保留约束 `CONSTRAINT keep_chk CHECK (v > 100)` → INSERT (1, -5, 200) 先被拒点名 `t_age_check`（见证约束生效）→ `ALTER TABLE t DROP COLUMN age` 成功 → INSERT (1, 200)（删列后合法行，满足 keep_chk）成功（约束已除名）→ INSERT (2, 50) 仍被 23514 点名 `keep_chk`（保留约束持续生效）→ close/reopen 同态 → dump 不含 `t_age_check`、含 `keep_chk`）——**RED 形态**：当前 DROP 后 `age > 0` 约束残留（指向已删列），后续合法 INSERT 被计划期拒绝（残留约束编译 ColumnNotFound 42703），成功断言失败。
- GREEN condition: First test + `alter_table_test` 多约束选择用例（删列只移除引用者，两条以上约束中仅部分引用被删列）+ `ddl_layout_publication_test` 恢复通道用例（CHECK 表 DROP 引用列 → `arm_ddl_commit_window` + `park_at_commit_window` 停在窗口 → `crash`（drop 句柄不 close）→ reopen → 存活约束拒绝违反写入、被删约束不再拦截——重放发布路径实走；同型先例 `committed_narrowing_is_published_after_crash`）+ `wal_record_test` 编解码用例（ColumnNarrowing 无节往返 = 字节不变见证；有节往返 = 存活清单还原；截断节 = `IncompleteRecord`）+ 无 CHECK 回归（alter_table_test 既有 DROP 套件、drop_persistence_test、ddl_catalog_transactional_test、ddl_layout_publication_test 既有用例、ddl_crash_recovery_test、ddl_rewrite_consistency_test、statement_cancellation_test、planner_test）+ `--lib` 全 GREEN。
- Verification: `cargo test --test alter_table_test -- --test-threads=1`（S12 全部分支 + 无 CHECK 回归）；`cargo test --test ddl_layout_publication_test -- --test-threads=1`（恢复通道经真实崩溃窗口模型）；`cargo test --test wal_record_test -- --test-threads=1`（D13 编解码）；`cargo test --test planner_test -- --test-threads=1`（计划臂回归）；`cargo test --test ddl_catalog_transactional_test --test ddl_crash_recovery_test --test ddl_rewrite_consistency_test --test statement_cancellation_test --test drop_persistence_test -- --test-threads=1`（共享机制回归，可分批）；`cargo test --lib -- --test-threads=1`；全部串行。
- Stop when: 存活判定无法在不复制语法域 walker 的前提下完成（降级函数迫使复制 `walk_check_expr` 主体）→ 返回 Plan；WAL 载荷无法以可选尾段扩展（既有 decode 结构迫使改帧格式或新增记录类型配对）→ 返回 Plan；`publish_column_narrowing` 无法在不改列数幂等判据与目录步骤序的前提下接入约束节更新 → 返回 Plan；恢复用例证明重放发布后布局 checks 与目录约束节不一致（D13 通道不足）→ 返回 Plan。

### T10: 收尾验证（受影响回归集 + 端到端 + 全量分批）

- Requirement/Scenario: change 收尾（R1–R12 的整合回归判定；S10/S12 端到端已由 T8/T9 用例承载）；R11/S13 change 级最终见证
- Depends on: T8, T9
- Targets: 测试执行与 change 结构自检（无产品代码）
- Current behavior: 不适用（收尾任务）
- Required behavior: tasks.md Iteration 003 Verification boundary 分级执行——(a) 受影响回归集全 GREEN（枚举见该条目；基线与 000–002 结论按公共规则 › 验证 沿用，本 Iteration GREEN 后对受影响目标收尾重跑）；(b) 全量套件按 M19 runbook 分批（`--lib --bins` 首批 + tests/*.rs 字典序切批 8–12 目标/批，批间批内全串行），全量 Gate = 全部批次 0 failed，各批记录 passed/failed/ignored；(c) change 结构自检通过（tasks 状态与实际完成一致、design 与已实现行为一致、Iteration 与 Cycle 文件齐全、`Review Result` 与流程状态一致）。
- Preserve: 验证判据以实际运行输出为准；不重复运行已通过的验证（公共规则 › 验证）；批次失败按批定位后回到对应模块诊断，不重跑无关批。
- Forbidden: 不新增验证脚本、判定层或 Evidence 工具；不为缩短耗时恢复并行。
- First test: 不适用（无先行测试——验证执行任务；T8/T9 用例即本 Iteration 的先行测试集）。
- GREEN condition: (a)+(b)+(c) 全部满足。
- Verification: 命令清单与判定方式写入 Act Response 验证节（各批计数）；全量结论注明分批执行方式（M19 强制）。
- Stop when: 全量批次出现失败且定位指向本 change 改动面 → 按对应任务返回修复（Gate 5）；失败定位指向本 change 之外的既有缺陷 → 报告 Issue 候选并按批隔离结论，不扩大本 Iteration。

**Invariants**

- M21 层向：`narrowed_meta`/`PendingColumnDrop`/`CommittedNarrowing`/WAL 意图记录只持 `StoredCheck` 文本；存活判定（编译与 parse-only 收集）只活 planner（check.rs / ddl_dml.rs）；不新增跨层环边。
- 无 CHECK 表全部行为与字节面逐字节不变（S13）：渲染输出、DROP 全链、WAL 记录载荷、目录页、恢复发布——由 T8 First test 的既有断言面、legacy_compat_test、T9 无 CHECK 回归集与全量分批共同承载。
- 单发布点纪律：约束节更新不刷盘，`publish_narrowed_table_row` 的列数刷盘仍是 DROP 目录收尾唯一提交点（flush_all_except 先刷全部脏页含约束节页、提交页最后）；WAL 意图记录保持「改写成功后、提交前、与事务数据同次持久化」时机。
- 既有守卫、门序、错误合同与错误文本逐字节不变；新增只追加（节点字段、函数参数、载荷尾段、存活判定趟、目录更新插入步）。
- 不引入身份证明机制、判定层、Evidence 工具；验证走真实二进制 / 真实 SQL / 真实崩溃模型入口（公共规则 › 行为约束）。
- 测试串行（M19：全部调用 `--test-threads=1`；全量分批按 runbook）；新增用例自带独立 TempDir，不依赖执行顺序与并发度。

**Acceptance**

- A16（R9/S10）: `rtsql schema`/`rtsql dump`/交互 `.schema` 渲染 `CONSTRAINT "<name>" CHECK (<expr>)`（声明序、quote_ident、仅非空）；`rtsql restore` 重建后约束生效（违反 23514 点名、NULL/满足行成功）；dump→restore→dump 幂等；无 CHECK 表三通道输出逐字节不变。Task: T8。测试: schema_persistence_test::check_rendered_in_schema_and_dump_roundtrip、cli_session_test 新增用例、legacy_compat_test 既有合同。
- A17（R10/S12）: DROP COLUMN 删到被引用列——被引用约束连带移除（目录 + 布局 + 渲染）、不引用约束保留且持续生效（23514 点名）、close/reopen 同态；恢复通道（重放 + checkpoint 发布）在提交→发布崩溃窗口后不残留陈旧约束、无 42703 砖化；无 CHECK 表 DROP 行为与 WAL/目录字节面不变。Task: T9。测试: alter_table_test::drop_column_removes_referencing_check 及配套、ddl_layout_publication_test 新增用例、wal_record_test 编解码用例、无 CHECK 回归集。
- A18（T10/R11 change 级）: 收尾验证完成——受影响回归集 GREEN、全量套件分批全部 0 failed（M19 方式注明）、change 结构自检通过。Task: T10。测试: Act Response 验证节各批计数。
- R9/R10 达成判定: A16 覆盖 proposal 需求 4（渲染 + restore 生效）与 S10 全部分支；A17 覆盖裁定 2（连带删除 CASCADE 语义）与 S12；tasks.md RTM R9 行首测（`schema_persistence_test::check_rendered_in_schema_and_dump_roundtrip`）、R10 行首测（`alter_table_test::drop_column_removes_referencing_check`）与本文件两个 First test 一致。

**Verification**

逐 scenario 最简直接判定（全部真实入口；命令串行 `--test-threads=1`）:

- S10 → `cargo test --test schema_persistence_test -- --test-threads=1`（真二进制 dump 断言约束段 → restore → 违反被拒 → 二次 dump 幂等）；`cargo test --test cli_session_test -- --test-threads=1`（交互 `.schema` 输出）；`cargo test --test legacy_compat_test -- --test-threads=1`（无 CHECK 渲染逐字节合同）。
- S12 → `cargo test --test alter_table_test -- --test-threads=1`（连带移除、保留生效、reopen 同态、dump 反映、无 CHECK 回归）；`cargo test --test ddl_layout_publication_test -- --test-threads=1`（崩溃窗口恢复通道：重放发布后存活约束生效、无砖化——真实窗口暂停 + drop 句柄不 close + reopen）。
- D13 载荷 → `cargo test --test wal_record_test -- --test-threads=1`（无节字节不变、有节往返、截断节 IncompleteRecord）。
- 共享机制回归 → planner_test、ddl_catalog_transactional_test、ddl_layout_publication_test、ddl_crash_recovery_test、ddl_rewrite_consistency_test、statement_cancellation_test、catalog_durability_test、constraint_enforcement_test、`--lib`（清单见 tasks.md Iteration 003 boundary；分批串行）。
- 收尾全量 → M19 runbook 分批（首批 `--lib --bins`；此后字典序 8–12 目标/批）；每批记录计数；全量 Gate = 全部批次 0 failed。
- change 结构自检 → tasks 状态、design 一致性、Iteration/Cycle 文件齐全、Review Result 一致（Act Response 记录结论）。

**Gate 2 Readiness**

PASS——Step 5 审查全部通过（无 TBD/TODO；无未批准需求裁剪——RTM R9/R10 行与本文件 First test 一致、无 Simplified 行；tasks/design/Cycle 三者一致——design.md 本次补记 D13 并把 wal/record.rs、wal/recovery.rs 纳入责任边界修改清单，tasks.md Iteration 003 Verification boundary 已按本次调查补全枚举与端到端判定；Current-State Evidence 来自当前分支实读与当次基线运行（Starting point Baseline 行）；Task Definition 含完整执行依据与变更范围（T8 A–D、T9 A–E 可观察行为 + Preserve/Forbidden 边界）；调用者、影响范围与测试入口已定位（`create_table_sql` 三调用点、`AlterTableOp::DropColumn` 三消费者、`narrowed_meta` 两调用点、恢复发布两通道汇合点、全部测试目标与落点）；范围未越界——不实施代码、不派发 Act、不创建后继 Iteration；Act 只读本文件与公共规则即可建立先行测试并开工，无需回读 Explorer/Analysis/前序 Cycle；非实质未知项（PendingColumnDrop 容器形态、目录清单判定的读取方式、测试表达式选形）留 Risks 不迫使 Act 决定接口或错误语义；验证直接判定目标行为、无身份证明机制与判定层）；Gate 1 由 change 立项时 autopilot goal 授权覆盖（proposal「需求来源与授权」）；本次展开由 autopilot 派发授权覆盖（Iteration 002 accepted 后按 Map 推进最后一个 Iteration，授权声明见派发指令）；design 闭合（D2/D10/D11 立项已定型；D13 为 D10 恢复通道的必要机制，本次调查确立并记入 design——载荷形态、判据与失败语义均已定，无遗留 TBD）；Persisted Evidence 省略（none——Act Response 足以承载，无四问可答项）。

**Risks and Notes**

- expr 文本 parse→Display 不动点：持久化文本本身是 `Expr::to_string()` 产物，视图定义「用时重解析」同源先例下 Idempotent 成立；若个别表达式形态在二次 dump 漂移，First test 幂等断言将暴露——选形覆盖二元比较、AND、IN 列表、自限定引用四种代表形态即可（S10 判定面），异形漂移属 D12 升级话题不在本 change。
- T9 计划臂 compile 主路径对全部 SQL 可达文本必成功（DDL 期同一清单编译通过才持久化）；降级 parse-only 路径与「不可解析即移除」均为 defensive-unreachable（D12），仅直构 catalog 行的单测可达——不为它建 SQL 级用例（Iteration 002 D12 豁免先例同型）。
- `publish_column_narrowing` 目录清单判定需要读 `scan_tables` 行的 `checks`（该函数已为列数判据扫描同一行——实现可合并为一次扫描或各读一次，非实质局部选择，以不动 `catalog_column_count` 既有合同为准）。
- `PendingColumnDrop` 携带存活清单的容器形态（独立字段 vs 复用 `narrowed_layout.checks`）为非实质局部选择；可观察要求以 Task Definition D 项为准。
- checkpoint 对「安装块中途失败」的意图重试与 `rewrite_column_rows_drop` 非幂等性的交互为**既有**潜在缺陷面（ms34/ms37 交付的机制，非本 change 引入；T9 插入步不改变其形态）——本次调查已按 Issue 候选报告（见计划交付），不在本 Iteration 处置。
- `.schema` 带附加库别名形态（`别名.表名`）经同一 `table_ddl_for_row` 获得行为，无附加 + CHECK 组合的特殊场景；不设专项用例（与 `rtsql schema` 同函数同输出）。
- 大表 DROP 全表改写开销为既有语义，本 Iteration 不做性能设计。
- 升级演练语料（sqlparser 升级破坏存量文本）不在本 change（design D12 已记录失败语义）。

## Act Response

- Status: reported

### 实际改动

T8/T9/T10 全部交付（+943/−18，14 文件：9 产品文件 + 5 测试文件；`catalog.rs` 与既有 ADD COLUMN 交付面零改动）。

**T8（渲染往返，R9/S10/A16）** `src/cli/lifecycle.rs::create_table_sql`：列清单 join 改经新私有函数 `render_table_body(table, &cols)`——`table.checks` 非空时按声明序逐条追加 `, CONSTRAINT "<name>" CHECK (<expr 原文>)`（名字经既有 `quote_ident`，expr 不归一化不重排），空清单不产出任何字符；签名不变，三个调用点（`rtsql schema` lifecycle.rs:590、`rtsql dump` :662、交互 `.schema` session.rs:851）零改动——单渲染点覆盖三通道；restore 经既有 plan_stage 重放消费 T2 具名表级提取臂（零改动）。`session.rs`、`CatalogRow`/`StoredCheck`、schema/dump/restore 命令编排零改动。

**T9（DROP COLUMN 连带删除约束 + D13 恢复通道，R10/S12/A17）**：

- 计划臂 `src/parser/planner/ddl_dml.rs::build_alter_table` DropColumn 臂：既有守卫矩阵（末列/PK/UNIQUE/二级索引/`IF EXISTS`/`CASCADE` 旗标点名拒绝）之后新增存活判定趟——`self.table_checks` 逐条按当前列清单（`self.tables` 名单 + `self.table_column_types` 类型、String(255) 兜底先例同型）`compile_check`，`referenced_columns` 含被删列位 ⇒ 移除；编译 Err 降级 parse-only 名字收集按名判定；连解析失败视同引用移除（defensive-unreachable，D12）；存活清单保持声明序；无 CHECK 表为空清单。
- `src/parser/planner/check.rs`：新增 `parse_only_check_column_names`（`SELECT <expr>` 重解析复用 `extract_projection_expr`，解析失败返回 None）+ `collect_check_names`（极简递归收集器：裸标识符 + 目标表自限定两段限定名，小写归一去重；不拒绝、不改写，与 `walk_check_expr` 无共享逻辑）+ `push_check_name`。
- `src/executor/plan.rs::AlterTableOp::DropColumn` 增 `surviving_checks: Vec<StoredCheck>`（纯文本，无编译产物字段——有意差异于 AddColumn 双清单）；`src/executor/plan_format.rs` 解构同步（Display 输出不变）；`src/executor/alter_table.rs` 原样透传 `alter_drop_column`。
- `src/storage/data/table_manager.rs`：`alter_drop_column` 增 `surviving_checks: &[StoredCheck]` 参数；`narrowed_meta` 增 `checks: Vec<StoredCheck>` 参数（窄化布局携带存活，替代克隆继承——两调用点同步：正常路径传存活、恢复发布传意图携带清单，未携带时传旧布局清单）；WAL 意图记录在存活清单 ≠ 原清单（子集关系下长度判据）时载荷尾段携带；`apply_column_drop` 安装块在 `rewrite_column_rows_drop` 之后、`publish_narrowed_table_row`（列数刷盘提交点）之前经 `update_table_checks` 安装存活清单（调用门 = 目录行现清单 ≠ `pending.narrowed_layout.checks`，相等不调；步骤失败 keep_narrowing 语义不变——插入步不改变列数刷盘仍是最后发布）；`publish_column_narrowing` 增 `surviving_checks: Option<&[StoredCheck]>` 参数（重放 Step 1.5 与 checkpoint 发布两通道汇合点）；`CommittedNarrowing` 增 `surviving_checks` 字段（登记取 `pending.narrowed_layout.checks`，与 WAL 意图同源）；`publish_committed_narrowings` 传 `Some(&intent.surviving_checks)`；新增私有 `catalog_table_checks` 读取 helper（`catalog_column_count` 合同未动，各读一次——Risks 已列非实质局部选择）。
- `src/wal/record.rs`：`ColumnNarrowing` 增 `surviving_checks: Option<Vec<StoredCheck>>`；encode 在 `Some` 时追加 `u16 count | count × (u16 name_len | name | u16 expr_len | expr)` 尾段（与 catalog D5 约束节同形）；decode 读毕既有字段后剩余 ≥2 字节才解析、节条目截断或节后有多余字节按 `IncompleteRecord` 显式失败；Display 仅 `Some` 时追加 `, surviving_checks=<n>`（`None` 形态逐字节不变）；模块文档补记。
- `src/wal/recovery.rs` Step 1.5：意图记录 `surviving_checks` 透传 `publish_column_narrowing`（`None` 不触碰约束节）。

**测试（13 个新用例 + 1 helper）**：`tests/schema_persistence_test.rs` 新增 `check_rendered_in_schema_and_dump_roundtrip`（T8 First test / S10 / A16：真二进制 dump 断言 4 条约束段含精确文本与声明序、`rtsql schema` 与 dump 的 CREATE 行逐字节相同、restore 后违反 INSERT 被 23514 点名、NULL/满足行成功、二次 dump CREATE 行逐字节幂等；表达式覆盖二元比较/AND/IN 列表/目标表自限定四种代表形态）与 `create_lines` helper；`tests/cli_session_test.rs` 新增 `schema_dot_command_renders_check_constraints`（`.schema` 无参与带单表参数两形态同行且含约束段）；`tests/alter_table_test.rs` 新增 `drop_column_removes_referencing_check`（T9 First test / S12 / A17：被拒 INSERT 零副作用见证、DROP 后约束除名、保留约束 23514 持续生效、close/reopen 同态、dump 不含被删约束且保留约束照常渲染）与 `drop_column_multi_check_selection`（多约束选择：仅引用者与混合引用者移除、保留者生效、dump 反映）；`tests/ddl_layout_publication_test.rs` 新增 `committed_narrowing_publishes_surviving_checks_after_crash`（恢复通道：CHECK 表 DROP 被引用列停窗 → 放弃 → 真实崩溃（drop 句柄不 close）→ 重开 → 目录约束节 = 存活清单、活布局同态、写路径无 42703、存活约束 23514 点名生效——`committed_narrowing_is_published_after_crash` 同型扩展）；`tests/wal_record_test.rs` 新增 4 用例（无节往返 = 字节面逐字节不变见证 + Display 形态不变；有节往返 = 条目逐一还原 + Display 计数；空清单节往返 = `Some([])` 与 `None` 可区分恰好多 2 字节；手工构造帧长自洽但条目截断 = `IncompleteRecord`）。

### 与计划的偏差

1. **WAL 记录字段形态为 `Option<Vec<StoredCheck>>`**（Plan 正文写「存活清单」未标 Option）：D13「仅清单变化时写出」的直接机械后果——尾段缺失必须与「空清单节」可区分，否则「带 CHECK 但未删到约束」的 DROP 崩溃重开时恢复发布会把目录清单误清空（decoded 空 ≠ 目录原清单 ⇒ 误调用 `update_table_checks` 清空）。`Some/None` 正是「携带/未携带」的编码：`None` 端语义 = 不触碰目录约束节。四种情形（无 CHECK / 未删到 / 部分删 / 全删）逐一核验正确；无 CHECK 表 `None` ⇒ 字节面逐字节不变（S13）。
2. **decode 对「节后多余字节」显式 `IncompleteRecord`**（Plan 只写「剩余 ≥2 字节才解析」）：节存在但消费不尽属载荷方言不符——与既有 `GroupVerdict::from_u8` 未知判定值显式失败先例同取向（旧二进制拒新方言），响亮失败优于静默错读；帧级 CRC 已保证完整性，该分支仅手工构造字节可达（测试见证截断方向）。
3. **`PendingColumnDrop` 复用 `narrowed_layout.checks` 承载存活清单**（独立字段为另一形态）：Risks 已列非实质局部选择——WAL 意图、进程内登记、窄化布局三处同源同一清单，不设第二容器。
4. **测试夹具自纠两处**（产品代码未动，先观察 RED 后修正再 GREEN，断言未弱化）：T8 First test 二次 dump 前库句柄未 drop 导致文件锁冲突（`close` 后补作用域 drop——既有用例同型注释）；恢复通道用例初稿误用共享常量 `DROP_SQL`（删 `w` 列，本用例表无该列，停窗锚点不可达）——改用本用例语句（删 `age`）后 RED 正确观察（重开后目录残留被删约束）。
5. **测试代码编译修正**（先行 RED 观察之前）：`lines()` 迭代项 `.cloned()` 改 `.map(str::to_string)`、声明序断言容器类型 `Vec<usize>`——纯测试代码修正，非行为变更。
6. **批次 1–2 重跑**（执行注记，非代码偏差）：会话因账号额度中断一次，恢复后的续跑循环批次标签从 3 起算，使原批次 1–2 的 22 个目标被重跑一遍——同一最终代码状态、同批次构成，两次结果一致（各 147/92 passed、exit 0）；全量 Gate 以任一次运行判定均成立，不构成验证增强性重跑的动机（M19 分批本身独立预算）。

### 阻塞交接

无。

### 阻塞恢复

无 Gate 5 阻塞。会话曾因账号 5 小时额度耗尽中断一次（平台限制，非任务失败）：恢复后重建现场——14 文件改动与分支状态（4bdb6e7）与中断前一致、`cargo build` 干净、无中断的 RED→实现中间态（T8/T9 两轮 RED→GREEN 循环均在中断前完整闭合）；中断前已完成的批次 0–2 为最终代码状态后实跑直接沿用，中断时正在写的批次 3 作废重跑，批次 4 起续跑。

### 自检

Gate 3 逐任务执行（每任务 GREEN 后即审读该任务 diff；Phase 4 对全量 diff 独立复读），无 Critical/Important 问题，无遗留 Minor：

- **T8**：渲染形态严格 D11（声明序、`quote_ident`、原文插入、空清单零字符）；三通道单渲染点（`session.rs` 未动）；restore 零改动消费既有具名臂；`CatalogRow`/`StoredCheck`/命令编排零改动；无 CHECK 输出逐字节不变由 legacy_compat_test（旧 dump 文本合同）+ cli_test dump 文本面 + 全量分批承载。
- **T9**：守卫矩阵、门序、错误文本零改动（diff 核对——守卫臂代码无文本变化）；`alter_drop_column` 既有步骤相对位置不变（存活清单为参数与布局字段，非新步骤）；`apply_column_drop`/`publish_column_narrowing` 列数幂等判据、目录步骤序、keep_narrowing 语义、清令牌/撤登记时机不变（约束节更新为插入步，列数刷盘提交点仍最后发布——单发布点纪律）；`update_table_checks` 零改动复用（`catalog.rs` 零改动——git status 证实）；WAL 意图记录写入时机与提交过滤语义不变；`evaluate_check_gate` 求值面零触碰；ADD COLUMN 臂/`alter_add_column`/`rewrite_column_rows_drop`/`parse_check_section` 零改动；无新增错误变体或 SQLSTATE 分支（复用 `WalError::IncompleteRecord`）。
- **存活判定**：主路径对 SQL 可达文本必成功（DDL 期对同一清单编译通过才持久化，D8/D12）；降级 parse-only 路径与「不可解析移除」为 defensive-unreachable，按 Risks 未建 SQL 级用例（Iteration 002 D12 豁免先例同型）；无 CHECK 表全链（计划空清单、布局空 ≡ 克隆、WAL 节不写、apply 调用门相等不调、恢复 `None` 不触碰）——由无 CHECK 回归集（alter_table_test 既有 DROP 套件、drop_persistence_test 11、ddl_catalog_transactional_test 3、ddl_layout_publication_test 既有 12、ddl_crash_recovery_test 6、ddl_rewrite_consistency_test 9、statement_cancellation_test 9、planner_test 122）与全量分批共同承载。
- **M21 层向**：WAL 记录、进程内登记、窄化布局只持 `StoredCheck` 文本；存活判定（编译 + parse-only）只活 planner（check.rs / ddl_dml.rs）；wal→storage::catalog 单向依赖与既有 `RowId` 同向，无跨层环边。
- **警告**：`cargo build` 0 代码警告；`cargo build --all-targets` 的 6 条警告全部来自未触碰的既有测试文件（wal_pair_integrity_test、caller_operation_test 的 dead_code/unused import）——非本次改动产生，按 Surgical Changes 不清理。
- 无身份证明机制、无判定层（验证全走真实二进制 / 真实 SQL / 真实崩溃窗口模型）；diff 无计划外修改。

### 验证

全部串行 `--test-threads=1`；档位 = Iteration Plan 默认档受影响回归集 + 全量套件分批（M19）。GREEN 结论均来自真实运行；除注明沿用外全部为最终代码状态当次实跑（2026-12-03，中断前后同一最终状态）。

**先行测试轨迹（RED，实现前当次实跑）**：

- T8：`cargo test --test schema_persistence_test check_rendered_in_schema_and_dump_roundtrip -- --test-threads=1` 失败——dump 输出无 `CONSTRAINT` 子串（`CREATE TABLE "t" ("id" INTEGER PRIMARY KEY, "age" INTEGER, "v" INTEGER, "s" TEXT);`），与 Plan RED 形态一致；`cargo test --test cli_session_test schema_dot_command_renders_check_constraints -- --test-threads=1` 同形态失败（`.schema` 输出无约束段）。
- T9：`cargo test --test alter_table_test drop_column_ -- --test-threads=1`——`drop_column_removes_referencing_check` 与 `drop_column_multi_check_selection` 失败于 DROP 后合法 INSERT（残留约束计划期拒绝，42703 砖化形态；既有 3 个 DROP 用例不受扰）；`cargo test --test ddl_layout_publication_test committed_narrowing_publishes_surviving_checks_after_crash -- --test-threads=1` 失败——重开后目录约束节仍为 `[t_age_check, t_keep_check]`（陈旧清单驻留，D13 缺口直接见证）。

**GREEN 后任务级验证（受影响回归集收尾重跑）**：

- `cargo build`：0 代码 warning。
- `cargo test --test schema_persistence_test -- --test-threads=1`：10 passed（既有 9 + First test）。
- `cargo test --test cli_session_test -- --test-threads=1`：47 passed（既有 46 + 新增 1）。
- `cargo test --test cli_test -- --test-threads=1`：162 passed + 2 ignored。
- `cargo test --test legacy_compat_test -- --test-threads=1`：16 passed（无 CHECK 渲染逐字节不变合同见证）。
- `cargo test --test alter_table_test -- --test-threads=1`：22 passed（既有 20 + 2）。
- `cargo test --test ddl_layout_publication_test -- --test-threads=1`：13 passed（既有 12 + 1）。
- `cargo test --test wal_record_test -- --test-threads=1`：18 passed（既有 14 + 4）。
- `cargo test --test planner_test -- --test-threads=1`：122 passed。
- `cargo test --test ddl_catalog_transactional_test --test ddl_crash_recovery_test --test ddl_rewrite_consistency_test --test statement_cancellation_test --test drop_persistence_test -- --test-threads=1`：3 + 6 + 9 + 9 + 11 passed。
- `cargo test --test catalog_durability_test --test constraint_enforcement_test -- --test-threads=1`：4 + 28 passed。
- `cargo test --lib -- --test-threads=1`：581 passed + 1 ignored。

**端到端 S10（最终代码状态显式重跑，真二进制入口）**：`cargo test --test schema_persistence_test check_rendered_in_schema_and_dump_roundtrip -- --test-threads=1`：1 passed——真二进制 dump（约束段断言）→ restore → 违反 INSERT 被 23514 点名 → 二次 dump CREATE 行逐字节幂等。S12 端到端由 `alter_table_test`（真实 SQL 入口 + close/reopen + 真二进制 dump 断言）与 `ddl_layout_publication_test`（真实停窗 + drop 句柄不 close 崩溃 + reopen）承载。

**全量套件分批（M19 强制方式，批次构成 = `ls tests/*.rs | sort` 字典序 11 目标/批、尾批 10，批间批内全串行）**：

- 首批 `cargo test --lib --bins -- --test-threads=1`：exit 0，lib 581 passed + 1 ignored（bins 无测试目标）。
- 集成 17 批（186 目标）：全部 exit 0、0 failed；逐批 passed/ignored：147、92、147、92、300+2i、125、109、183、92、89、76、128、237、79、136、146、141、160、74（第 1、2 批与重跑的第 3、4 批为同目标同状态两次一致结果——偏差 6）；合计 2314 passed + 2 ignored。
- 抽检关键目标批内实测：cli_test 162+2i、alter_table_test 22、catalog_durability_test 4、ddl_layout_publication_test 13、legacy_compat_test 16、schema_persistence_test 10、wal_record_test 18——受影响回归集目标在最终代码状态的批内运行全部 GREEN。
- **全量 Gate：全部批次 0 failed——通过。**

**change 结构自检**：tasks.md T8/T9/T10 条目与实际交付一致（T8 仅 lifecycle.rs ✓；T9 八个目标文件逐一对应 ✓；T10 无产品代码 ✓）；design.md D11/D13 与已实现行为一致（渲染形态、尾段格式 `u16 count | count × (u16 name_len | name | u16 expr_len | expr)`、仅清单变化写出、`IncompleteRecord` 失败语义、发布序先于列数刷盘）；Iteration 000–003 目录与 Cycle 文件齐全（各 `000-initial.md`）；`Review Result` 与流程状态一致（000/001/002 accepted，本 Cycle pending 待 Plan Review）。

### Persisted Evidence

未创建（Plan 设 none；Act Response 足以承载，无白名单情形命中）。

### Experience Candidates

None。

### 未解决问题

无。计划阶段已报告的两项 Issue 候选（`apply_column_drop` 中途失败重跑非幂等风险——ms34/ms37 既有机制需独立调查；CALL 实参不接受负数字面量）与本 Iteration 无关，按派发指令维持不登记、不处置。

## Plan Review

- Review Result: accepted

**Findings**

独立检查面：完整 diff（4bdb6e7..47c0359，产品+测试 14 文件 +943/−18 + 本 Cycle 文档）逐 hunk 独立阅读；关键符号对照当前分支实读核对（`create_table_sql`/`render_table_body`、DropColumn 计划臂全文、`compile_check`/`column_index_of` 坐标系、`parse_only_check_column_names`/`collect_check_names`、`narrowed_meta` 两调用点、`alter_drop_column` 签名与门序、`apply_column_drop` 全文、`publish_column_narrowing` 全文、`register_committed_narrowing`/`publish_committed_narrowings`、recovery.rs Step 1.5、record.rs encode/decode/Display/`read_string`、catalog.rs `update_table_checks`）；9 个新测试函数 + 1 helper 全文逐一阅读并与 Task Definition 对照；`column_name` 在计划臂 :1957 先行小写化——parse-only 名字比较大小写一致，无比较基线错位。

阻塞 Acceptance 的 finding：无。

非阻塞 Minor finding（4 项，均不要求修复）：

1. **Act Response「13 个新用例」计数有误（实际 9）**：Act Response 测试节标题写「13 个新用例 + 1 helper」，但其自身逐一枚举与 GREEN 计数（10=9+1、47=46+1、22=20+2、13=12+1、18=14+4）均为 9 个新测试函数（schema_persistence 1、cli_session 1、alter_table 2、ddl_layout_publication 1、wal_record 4）——「13」系把 wal_record 的 4 用例在 9 之外重复累加的叙述算术错误。测试节正文枚举、GREEN 各目标计数与 diff 实际全部一致，不影响任何 Acceptance 判定。偏差原因：Act 偏离（叙述精度），非验证或代码缺陷。
2. **decode 对「剩余恰 1 字节」静默按 None**（≥2 字节的方言不符才显式失败）：任何版本编码器产生的载荷剩余字节只可能是 0 或 ≥2（`None` 零字节、`Some` 至少 u16 count 两字节），帧校验和覆盖随机损坏——该分支不可达，仅防御形态观察。偏差原因：Plan 遗漏（Plan 只写「剩余 ≥2 字节才解析」，未规定 1 字节余量方向）。
3. **checkpoint 发布通道的存活清单携带由共享路径覆盖**：`publish_column_narrowing` 的 `Some` 分支（含相等门与安装序）由重放通道用例实走；checkpoint 调用点 `Some(&intent.surviving_checks)` 经代码审查核实（登记源 = `pending.narrowed_layout.checks`，与 WAL 意图同源）；无 CHECK 表专项 checkpoint 用例。Iteration Verification 已把新用例限定为重放通道，两通道汇合同一入口同一安装序，wal_record 编解码用例证明载荷还原——按计划验证面无缺口。偏差原因：Plan 有意限定（非遗漏）。
4. **执行注记叙述交叠**：阻塞恢复节「批次 0–2 直接沿用」与偏差 6「批次 1–2 重跑」表述交叠，但逐批计数可完整重建（19 个计数含 (147, 92) 两次、17 个唯一批次合计 2314 passed + 2i，与首批 `--lib --bins` 581+1i 独立；186 目标 = 16×11+10 吻合）：中断与续跑的批次构成与两次一致结果可对账。偏差原因：叙述精度，非验证缺陷。

6 项 Act 计划偏差逐项核实（均非实质偏离、不阻塞）：

1. **WAL 字段 `Option<Vec<StoredCheck>>`**——D13「仅清单变化时写出」的直接机械后果：尾段缺失必须与空清单节可区分，否则「带 CHECK 但未删到约束」的 DROP 崩溃重开时，decoded 空 ≠ 目录原清单会触发 `update_table_checks` 误清空。`Some`/`None` 正是「携带/未携带」编码，四种情形（无 CHECK/未删到/部分删/全删）逐一核验正确；`None` 兼容旧版本记录 ⇒ 字节面逐字节不变（S13）。分类：等价路径（Plan 正文未标 Option 属表述不完备，D13 语义本身要求可区分）。
2. **decode「节后多余字节 → `IncompleteRecord`」**——节存在但消费不尽属载荷方言不符，响亮失败与 D13「静默读空会丢存活清单」取向及既有 `GroupVerdict` 未知判定值显式失败先例一致；帧校验和下仅手工构造可达（截断方向有测试见证）。分类：机械必要后果（同一失败语义向「方言不符」方向的自然延伸）。
3. **`PendingColumnDrop` 复用 `narrowed_layout.checks`**——Plan Risks 预先列为非实质局部选择，实现取其中一形；WAL 意图、进程内登记、窄化布局三处同源同一清单。分类：预授权局部选择。
4. **两处测试夹具自纠**——最终测试代码核实：二次 dump 前 `restored.close()` 释放文件锁（注释在位）；恢复通道用例内联本表语句 `DROP COLUMN age`（共享 `DROP_SQL` 常量删 `w` 列不适用本表）。产品代码未动、断言未弱化（23514 点名、目录/布局同态、幂等、字节面断言全部在位）。分类：测试机械修正，非行为偏离。
5. **测试代码编译修正**（迭代项/容器类型）——纯测试代码，RED 观察前完成。分类：测试机械修正。
6. **批次 1–2 重跑**——账号额度中断的机械后果：同一最终代码状态、同批次构成、两次结果一致（各 147/92 passed、exit 0）；全量 Gate 以任一次判定均成立，非验证增强性重跑。分类：执行注记，非代码或验证偏离。

两项高风险面核实结论：

- **(a) D13 WAL 载荷扩展三消费通道——独立核实成立。** 重放 Step 1.5（recovery.rs 解构 `surviving_checks`、`committed_tx_ids` 提交过滤不变、`as_deref` 透传，`None` 不触碰约束节——旧版本记录同面）；checkpoint 发布（`publish_committed_narrowings` 传 `Some(&intent.surviving_checks)`）；正常 apply（`apply_column_drop` 安装块：`rewrite_column_rows_drop` 之后、`publish_narrowed_table_row` 之前，调用门 = 目录现清单 ≠ `narrowed_layout.checks`，相等不调）。既有守卫/门序/幂等判据/keep_narrowing 语义零改动经 diff 逐 hunk 核实：`alter_drop_column` 仅签名增参 + `narrowed_meta` 调用 + WAL append 字段（防护士、令牌、目录行快照、数据改写、意图记录写入时机相对位置全部不变）；`apply_column_drop`/`publish_column_narrowing` 列数幂等判据前置早退不变、目录步骤序仅插入约束节更新步、失败路径全部 `keep_narrowing` + return Ok、清令牌/撤登记时机不变；单发布点纪律不变（`update_table_checks` 不刷盘，`publish_narrowed_table_row` 列数刷盘 `flush_commit_point` 仍最后发布）。`catalog.rs` 零改动实证（`git diff` 为空）；`update_table_checks` 零改动复用（绝对赋值、重放幂等）；`narrowed_meta` 两调用点同步（正常传存活、恢复传意图携带清单、未携带传旧布局清单）。
- **(b) T8 渲染往返与 restore 重建合同——独立核实成立。** 渲染单点：唯一产品 hunk 为 `create_table_sql` 体内 join 改经 `render_table_body`；三调用点（lifecycle.rs:590/:662、session.rs:851）零改动，session.rs 不在 diff。渲染形态严格 D11：声明序逐条 `CONSTRAINT "<name>" CHECK (<expr 原文>)`、名字经既有 `quote_ident`、expr 不归一化、空清单零字符（无 CHECK 表输出逐字节不变——空循环体 + legacy_compat_test 旧 dump 文本合同 + cli_test dump 文本面共同承载）。restore 经 plan_stage 重放消费 T2 具名表级臂（ddl_dml.rs:1550 `TableConstraint::Check { name, expr }`，`name` Some → 用户名小写、重复名拒绝；渲染文本 `"keep_chk"` 为 sqlparser 引号 Ident 可消费）。具名臂消费与往返幂等由端到端用例直接见证：restore 后 23514 点名 `t_age_check`/`keep_chk`/`in_chk`、NULL/满足行成功、`rtsql schema` 与 dump CREATE 行逐字节相同、二次 dump CREATE 行逐字节幂等（二元比较/AND/IN 列表/自限定引用四种代表形态）。

验证声明核对：HEAD 即被测提交 47c0359、工作区干净——被覆盖代码在结论产生后未变化（只读 git 检查）；diff 与代码审查未发现与验证结论矛盾或可疑输出。按公共规则 › 验证 沿用 Act 全部 GREEN 结论并注明来源（Act Response 验证节，2026-12-03 当次实跑）：受影响回归集各目标计数与基线 + 新增用例数逐一吻合（schema_persistence 9→10、cli_session 46→47、alter_table 20→22、ddl_layout_publication 12→13、wal_record 14→18，其余持平），RED 轨迹与 Plan 定义的 RED 形态一致，全部不重跑。全量分批对账成立（Minor 4）。

**Evidence**

- diff：`git diff 4bdb6e7..47c0359`——产品+测试 14 文件 +943/−18（与 Act 声明一致）；`git diff 4bdb6e7..47c0359 -- src/storage/catalog.rs` 为空（零改动实证）。
- 关键实读：`src/cli/lifecycle.rs`::`render_table_body` 与三调用点；`src/parser/planner/ddl_dml.rs` DropColumn 臂全文（含 :1550 T2 具名臂、:1957 小写化）；`src/parser/planner/check.rs`::`compile_check`/`parse_only_check_column_names`/`collect_check_names`/`column_index_of`（referenced_columns 按入参列清单定位，与 `col_index` 同一坐标系；降级收集器与 `walk_check_expr` 无共享逻辑）；`src/storage/data/table_manager.rs`::`apply_column_drop`/`publish_column_narrowing` 全文、`narrowed_meta` 两调用点、`CommittedNarrowing`/`register_committed_narrowing`/`publish_committed_narrowings`；`src/wal/record.rs` encode/decode/Display/`read_string`（截断 → `IncompleteRecord`）；`src/wal/recovery.rs` Step 1.5；`src/storage/catalog.rs`::`update_table_checks`（未改动）。
- 测试实读：9 个新测试函数 + `create_lines` helper 全文（T8 往返、`.schema` 两形态、DROP 连带两用例、恢复通道、WAL 编解码 4 向）；夹具自纠两处最终形态核实（close 注释、内联 DROP 语句）。
- 结构实读：`iterations/000–003` 各 `000-initial.md` 齐全（`ls -R`）；分支提交链与派发指令一致（`git log`）；工作区干净（`git status`）。

**Follow-up Decision**

接受（accepted）：A16/A17/A18 全部满足——T8/T9 两个 First test 与配套用例、恢复通道用例、D13 编解码用例覆盖 Acceptance 全部分支；验证按 Iteration Plan 分级执行完毕（受影响回归集 + S10 真二进制端到端 + M19 全量分批全部 0 failed）；两项高风险面独立核实成立；6 项偏差全部非实质；4 项 Minor finding 不阻塞、不要求修复。无 Acceptance gap，无范围外新增实质缺陷（两项既有 Issue 候选维持只报告）。

change 结构自检（accepted 交付项）：PASS——(1) tasks.md T8/T9/T10 定义与实际交付一致（T8 仅 lifecycle.rs；T9 八个目标文件逐一在 diff；T10 无产品代码）；(2) design.md D11/D13 与已实现行为一致（渲染形态、尾段格式 `u16 count | count × (u16 name_len | name | u16 expr_len | expr)`、仅清单变化写出、`IncompleteRecord` 失败语义、发布序先于列数刷盘、Option 编码语义）；(3) Iteration 000–003 目录与 Cycle 文件齐全（各 `000-initial.md`，无 rework/replan Cycle）；(4) `Review Result` 与流程状态一致（000/001/002 accepted，本 Cycle 由本 Review 置 accepted）。RTM R9/R10 首测与本文件两个 First test 一致。本 Iteration 为 change 最后一个 Iteration，无剩余 Iteration。

**Next Cycle**

None

**Next Iteration**

None
