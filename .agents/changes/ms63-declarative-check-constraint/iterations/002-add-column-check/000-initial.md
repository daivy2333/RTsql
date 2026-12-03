# Iteration 002 / Cycle 000: ADD COLUMN 带 CHECK——存量行校验、约束持久化与补偿序扩展

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T7
- Inherited scope: MS63 Scope 全部（milestone `MS63-declarative-check-constraint.md`）；proposal.md 裁定 1–4 与附带语义决定；design.md D1–D7、D9、D12（D8/D5/D6/D7 已由 Iteration 000 交付；D10/D11 属 Iteration 003）；Iteration 000/001 全部交付面继续有效——CHECK 编译单元（`compile_check`/`compile_table_checks`/`CompiledCheck`）、CREATE TABLE 声明臂（D8：`StoredCheck` 提取、D1 命名消歧、建表期逐条编译验证）、catalog 约束节持久化与 open 重建（D5）、`update_table_checks` 更新函数（T3 为本 Iteration 预留）、`TableMeta.checks` 与 `set_table_checks` 通道、`InsertExecutor`/`UpsertExecutor`/`UpdateExecutor` 三写口 `evaluate_check_gate` 求值门、`CheckViolation`（23514）错误面、write_row 错误合同收窄（`write_row_execution_error`）。
- Excluded scope: schema/dump 渲染与 restore 往返（T8/003）、DROP COLUMN 连带删除约束（T9/003）、收尾验证（T10/003）、README 文档、ADD COLUMN 带 PRIMARY KEY/UNIQUE/FOREIGN KEY（I112 其余——既有拒绝臂保持不动）、大表校验性能设计（Split signals 预留）、升级演练语料（D12 后续工作）。

**Objective**

`ALTER TABLE ADD COLUMN` 带 `CHECK` 按存量行校验（PostgreSQL 语义）：计划臂从点名拒绝改提取（按「现有列 + 新列」宽度编译验证，失败计划期点名拒绝零副作用）；执行器在发出任何目录面变更之前对全部可见存量行求值新约束（旧宽行补新列初值后按新宽求值）——任一违反零副作用点名错误（约束 + 表 + 违反值含新列、SQLSTATE 23514）；通过后约束随列持久化（catalog 约束节 + 活布局）并在既有补偿序内更新——任一步失败目录面零泄漏（ISS28 同纪律扩展到约束节）。既有 ADD COLUMN CHECK 拒绝见证翻转，R8/S11 达成。无 CHECK 表的 ADD/DROP COLUMN 行为逐字节不变。

**Investigation Facts**

- Starting point: 分支 HEAD a8687e7（Iteration 001 Cycle 000 复审 accepted 提交；产品代码与 7121292 一致——a8687e7 仅写 Review 文档），工作区干净。沿用 Iteration 001 最终 Act Response 验证结论（2026-12-03 当次实跑，最终代码状态即当前状态，覆盖未变化）：`cargo build` 0 warning；`--lib` 581 passed + 1 ignored；caller_operation_test 12、caller_operation_tx_test 7、single_writer_guard_test 18、group_tx_session_test 8、query_memory_test 12；update_expression_test 17、full_table_dml_test 12、insert_select_test 12、planner_test 122。沿用 Iteration 000 Act Response 结论（56c8f52 面，被覆盖代码未变化）：constraint_enforcement_test 28、schema_persistence_test 9、upsert_test 36 等。000 Plan Review 独立核对 `Review Result: accepted`（16c8cdf）；001 复审 `Review Result: accepted`（a8687e7）。本次新补基线（2026-12-03 实跑，HEAD a8687e7，全部串行 `--test-threads=1`）：alter_table_test 16 passed、ddl_layout_publication_test 11 passed、ddl_catalog_transactional_test 3 passed、planner_test 122 passed、constraint_enforcement_test 28 passed、`--lib` 581 passed + 1 ignored——全绿。
- Current-State Evidence（全部为当前分支实读确认）:

  计划臂（`build_alter_table`，ddl_dml.rs:1706–1925）:
  - ADD COLUMN 臂 :1748–1871：约束矩阵循环 :1768–1797 逐 option 点名拒绝——`ColumnOption::Check(_)` → `UnsupportedConstraint("CHECK in ADD COLUMN")`（0A000，:1782–1784）；`Unique{is_primary:true/false}` / `ForeignKey` / `DialectSpecific` 拒绝臂保持不动（I112 其余）。随后 `convert_data_type`（:1798）→ NOT NULL/DEFAULT 提取（:1800–1810）→ `validate_default_value` 归一（:1813–1818，日期族经 `coerce_datetime_write` 验证后以 String 目录形态、Float 列 Int 字面量升格归一）→ catalog 容量预检 probe（:1823–1849，`to_schema_column` + `catalog_column_row_fits`）→ NOT NULL 无 DEFAULT 非空表计划期点名拒绝（:1852–1864，`self.table_has_live_rows` 通道）→ 构造 `AlterTableOp::AddColumn`（:1865–1870，全库唯一构造点）。多操作 / IF EXISTS / ONLY / IF NOT EXISTS 修饰与附加库写（`reject_attached_write` :1739）拒绝臂不变。
  - 建表臂 CHECK 提取先例（:1524–1584，T2 交付）：`StoredCheck { name, expr: expr.to_string() }`；命名 `allocate_check_name(&base, &mut taken_names)`（:35–48，`<table>_<col>_check` 起底、`_2`/`_3` 消歧）；提取趟置于一切既有校验门之后；编译趟 `self.tables.insert(table_name, column_names)` 语句级临时注册 + 逐条 `self.compile_check(&table_name, &column_types[..], &check.name, &check.expr)`（:1580–1583）——column_types 经 `to_schema_column().data_type`（storage ColumnType）。
  - `compile_check`（check.rs:43–77）：签名 `(table_name, columns: &[(String, ColumnType)], name, expr_text)`——`SELECT <expr>` 重解析 → 语法域 walker（子查询三形态 / `NOW` / 占位符 / 外表限定四类点名拒绝 + 目标表自身限定降裸列名 + 列位收集）→ `self.build_where(table_name, &rewritten)` 谓词编译（未知列 42703 等既有合同）。**列引用按 `self.tables` 注册清单解析（非入参 columns）**——ADD COLUMN 臂编译新约束前必须把 `self.tables` 条目扩展为「现有列名 + 新列名」（plan_stage `register_table` 已注入现有清单；builder 为语句级临时对象，无跨语句泄漏）。损坏文本走 `CheckConstraintBroken`（0A000，SQL 层不可达——提取期编译即验证，D12）。
  - 既有约束注入通道：plan_stage → `register_table_schema`（pipeline.rs:4673 `builder.set_table_checks(key, table_meta.checks.clone())`）——builder `self.table_checks` 含目标表现有约束文本（命名消歧 taken_names 种子来源）、`self.table_column_types` 含现有列 storage 类型（`compile_table_checks` check.rs:91–118 消费先例）。ALTER 语句同样经该通道注入（与 `build_insert` 同源）。
  - `AlterTableOp::AddColumn`（plan.rs:612–617，`#[derive(Debug, Clone)]`）：现 `{ column_name, column_type, not_null, default_value }`。全库引用点仅三处——构造（ddl_dml.rs:1865）、执行器解构（alter_table.rs:52，全字段）、plan_format 模式（plan_format.rs:268，`..` 模式——增字段不受影响）。`CompiledCheck`（plan.rs:308–315，`{ name, referenced_columns, predicate }`）已为 Insert/Upsert/Update 三节点字段类型（derive 一致）。

  执行器（alter_table.rs）:
  - AddColumn 臂 :52–104：planner ColumnType → storage ColumnType 映射（String → String(255)）→ spawn 独立任务调 `alter_add_column(&table_name, &column_name, storage_type, not_null, default_value, &path, tx)`（oneshot 回报；语句 future 被丢弃不取消任务）→ `rx.await`。ALTER 仅 auto-commit 可达（显式事务内 pipeline.rs:1660–1664 D13 0A000 拒绝）；执行成功后 `bump_schema_version`（pipeline.rs:563–571）。
  - 存量行校验插入点 = spawn 之前（`next()` 内同步 await）：`table_manager.get_table(&node.table_name)`（table_manager.rs:1332–1338，返回 `Result<Arc<TableMeta>>`）→ `DataScanExecutor::new(old_meta, buffer_pool.clone(), None, None, None, Some(transaction_manager.clone()))`（data_scan.rs:123–160 六参签名；pipeline auto-commit Scan 臂同型构造先例 pipeline.rs:3263–3276——快照 auto-commit 为 None、tx_manager 为 `Some(db.transaction_manager.clone())`）→ 循环 `next()` 收 `ExecResult::Row`：旧宽行，声明 DEFAULT 经 `deserialize_row` → `overlay_row_defaults`（tuple.rs:452–470）**原样覆盖、无 coerce**——即 ALTER 后任何读者（含 UPDATE 门）对同一窄行将看到的值形态。逐行补新列初值（节点 `default_value` 或 `Value::Null`，同样不 coerce——与 ALTER 后读回覆盖形态一致）后求值新约束；空表零行自然通过（S11 空表分支无需特判）。
  - 求值门复用：`InsertExecutor::evaluate_check_gate(checks, row, table_meta)`（insert.rs:134–159，`pub(crate)`；update.rs:314 消费先例）——True/Unknown 过、False → `CheckViolation`、Err → `CheckViolation`（求值失败 detail）。**违反值渲染边界**：`render_check_violation_values`（insert.rs:164–182）按 `table_meta.columns.get(idx)` filter_map——传旧 meta 时新列列位（= 旧宽，超出 `columns` 长度）的值**会被丢弃**，而 S11 违反恰恰常见于新列（DEFAULT 0 + `CHECK (c > 0)` 的存量行违反 `c = 0`）⇒ 渲染必须覆盖新宽列位（渲染列清单参数化委托或扩列 meta——三态求值逻辑零复制不变；容器形态非实质局部选择）。
  - 违反错误通道：校验失败在 spawn 之前直接 `?` 上抛 → `execute_executor`（pipeline.rs:2354–2359）`Execution error: ` 前缀 + `storage_error_sqlstate` 23514——与 DML 写违反同面；此刻未 spawn 任务、未写任何目录页/数据页 = 零副作用（S11）。
  - 在途窄化交互：DataScanExecutor `narrowing.ensure_readable()`（data_scan.rs:394）——窄化在途时校验扫描明确拒绝，语句零副作用失败（与一切窄化窗口读同面）；`alter_add_column` 自身 `wait_out_same_table_narrowing`（:1485–1503）在 spawn 后照常等待。

  存储补偿序（`alter_add_column`，table_manager.rs:1351–1478）:
  - 既有序：循环 wait_out_same_table_narrowing → 写锁 → 列行写入 `catalog.insert_column_row`（失败 → `compensate_column_add`）→ **列数刷盘提交点** `catalog.update_table_column_count_ddl(count_before + 1)`（失败 → compensate；提交点注释 :1405–1414——列数为目录广告唯一权威，重开库永不广告未落盘的列）→ `pause_at_add_column_count_flush_window`（测试支撑 :1428–1432，`arm_add_column_count_flush_window` 布防）→ 接收端已关闭回退 `rollback_abandoned_add_column` → 活布局换入（TableMeta 逐字段重建 :1450–1472，`checks: old.checks.clone()`——:1468–1470 MS63 注释明示「ADD COLUMN 带 CHECK 属 Iteration 002 范围」）。
  - `compensate_column_add`（:1517–1527）：先 `restore_table_column_count_no_flush` 降列数、再 `remove_column_row_at` 移除列行——只改缓冲池页、不做存储 IO、幂等、补偿失败保留语句原始失败（ISS28 纪律 :1505–1516：先降列数 ⇒ 孤儿列行不可见）。
  - `catalog.update_table_checks(name, checks)`（catalog.rs:797–818）：deserialize→mutate→serialize 既有模式（`update_field_in_chain`），返回 `Option<PageId>`、**不刷盘**（对照 `append_secondary_index` :763–788 显式 `flush_commit_point`）——纯缓冲池页变更；T3 文档注释 :790–793 明示 ADD COLUMN 带 CHECK（本 Iteration）与 DROP COLUMN（003）复用。
  - T7 序（design D9 定型）：列行写入 → **表行约束节更新**（`update_table_checks`，old.checks + 新约束）→ 列数刷盘（提交点一并发布两变更——约束节更新必须先于提交点，单发布点纪律）→ 窗口 → 活布局换入 `old.checks + 新约束`。任一步失败沿补偿通道回退，且补偿须**先恢复约束节（旧清单）→ 再降列数 → 再移除列行**：陈旧约束驻留表行与列数无关、重开即生效，引用不存在列的约束使该表写入计划期 42703 点名失败（砖化面）——与 ISS28 同理（失败语句目录面变更不得随下一次成功刷盘泄漏）；先恢复约束节 ⇒ 恢复完成后只剩既有 ISS28 已处置的列可见性窗口。
  - 无 CHECK 路径字节面不变：不带约束时不调 `update_table_checks`、活布局换入 `checks = old.checks.clone()`（现状）、补偿序列为现状两步。

  测试面:
  - tests/alter_table_test.rs（16 用例，`#![cfg(all(feature = "network", feature = "cli"))]`；夹具 `open_db`/`seed_two_col`/`exec_ok`/`query_rows`/`expect_plan_error`/`to_response`）：`seed_two_col` = `t(id INT PRIMARY KEY, v INT)` 三行 (1,10)(2,20)(3,30)。见证 `add_column_constraint_declarations_rejected`（:188–198）——CHECK 案例已于 Iteration 000（56c8f52）摘除，现仅 UNIQUE/PK 两项，002 翻转 = CHECK 自拒绝臂改提取后新增正向用例（RTM R8 首测落点）；既有先例：DEFAULT 背填（:108）、NOT NULL+DEFAULT 非空表（:136）、NOT NULL 无 DEFAULT 拒绝含零副作用断言（:165–184）、跨重启持久与 dump→restore（:202）。
  - tests/ddl_layout_publication_test.rs（11 用例）：`failed_add_column_is_compensated`（:423–456）——`db.arm_io_failure(IoFailPoint::DataWrite)` 真实写盘失败注入（中间步骤均不刷盘，失败落于提交点）+ `close`（checkpoint flush——未补偿的池内变更此刻落盘）+ 重开断言目录恢复；补偿序扩展的同型见证落点（带 CHECK 的失败 ADD COLUMN 重开后约束不泄漏）；`successful_add_column_still_adds_the_column`（:460–481）「补偿不得误伤成功路径」对照先例；布防 API `arm_add_column_count_flush_window` / `arm_add_column_narrowing_wait`（:38–42）。
  - tests/ddl_catalog_transactional_test.rs（3 用例）：DROP COLUMN 目录事务窗口面（共享机制回归）。
  - constraint_enforcement_test（28）：000 建立的写违反 SQL 面见证——求值门/错误面共享实现（insert.rs）若被触及（渲染参数化），本目标属受影响回归。
  - planner_test（122）：计划臂回归（`build_alter_table` 触及）。

- Code and Critical Path:
  SQL `ALTER TABLE t ADD COLUMN c INT CHECK (expr)` → plan_stage（`register_table_schema` 注入现有 checks/列名/类型）→ `build_alter_table` ADD COLUMN 臂（矩阵 UNIQUE/PK/FK/Dialect 拒绝不变；CHECK 提取：`Expr::to_string()` 文本 + `allocate_check_name` 消歧（taken 种子 = builder 既有 checks）→ `self.tables` 扩展「现有 + 新列」→ `compile_check` 编译——失败计划期点名拒绝零副作用）→ `AlterTableNode { operation: AddColumn { …, checks 文本 + 编译产物 } }` → `AlterTableExecutor::next`（spawn 前存量行校验：`get_table` 旧 meta → `DataScanExecutor` 语句快照全可见行 → 逐行补新列初值 → 新约束三值求值——违反 `CheckViolation` 上抛零副作用）→ `alter_add_column`（列行写入 → `update_table_checks` 约束节 → 列数刷盘提交点 → 活布局 checks + 新）→ `AffectedRows(0)` + `bump_schema_version`；任一步失败沿补偿通道回退零泄漏。M21 层向：编译产物只活计划节点与执行器字段；存储只持文本（`StoredCheck`）。

**Implementation Guidance**

1. 实施顺序：计划臂（CHECK 提取 + 编译）→ 节点字段 → 执行器存量行校验 → 存储约束追加参数与补偿序扩展 → 测试翻转与新增。每任务完成后 Gate 3 自检。
2. 计划臂：矩阵循环的 `Check` 臂改收集（其余拒绝臂原样）；CHECK 提取 + 编译趟置于既有校验门（类型转换 / DEFAULT 校验 / 容量预检 / NOT NULL 无 DEFAULT 拒绝）全部之后——建表臂「既有门先于 CHECK 趟、相对次序不变」先例同型（:1531–1532）；同一列多条 CHECK option 逐条提取（建表臂 `for option` 同型）。`taken_names` 种子取 builder `self.table_checks` 既有清单，命名复用 `allocate_check_name`（不复制 helper）；编译前把 `self.tables` 条目扩展为「现有列名 + 新列名」，列类型清单 = 既有 storage 类型（`self.table_column_types`）+ 新列 `to_schema_column().data_type`。
3. 执行器校验：spawn 之前；行初值填充 = 节点 `default_value` 或 `Value::Null`（不 coerce——与 ALTER 后读回覆盖同形态，UPDATE 门对同一行将看到同一值）；只求值新约束清单（存量行数据不变，既有约束由三写口门持续维护，不重评）；违反错误三要素与 23514 由既有实现承载（`evaluate_check_gate` 复用或参数化委托，三态逻辑零复制）——违反值渲染必须覆盖新宽列位（新列违反值不得从 detail 丢失）；求值 Err → `CheckViolation`（求值失败 detail）不静默放行。
4. 存储：`alter_add_column` 增约束追加参数（`StoredCheck` 文本；无 CHECK 时行为与现状逐字节一致）；约束节更新置于列行写入之后、列数刷盘之前（单发布点纪律——提交点一并落盘）；活布局换入携带 `old.checks + 新约束`；补偿扩展为「先恢复约束节旧清单 → 再降列数 → 再移除列行」（池内变更、无 IO、幂等，ISS28 纪律同型）；无 CHECK 路径不触发约束节更新与补偿扩展分支。
5. 验证走真实 SQL 入口；ALTER 违反错误面与 DML 写违反同面（`Execution error: ` 前缀 + 23514 由 `execute_executor`/`storage_error_sqlstate` 既有通道承载）——按 001 write_row 收窄先例，本 Iteration 不新增错误分类分支。

**Task Definitions**

### T7: ADD COLUMN 带 CHECK——存量行校验与约束持久化

- Requirement/Scenario: R8（S11）；R7 的 ADD COLUMN 面（提取期语法域编译拒绝）；R12 的 ADD COLUMN 面（损坏文本不可经 SQL 产生——提取期编译即验证）；R11 的 ALTER 面（无 CHECK 表行为不变）
- Depends on: None（Iteration 000/001 交付面即全部前提）
- Targets: `src/parser/planner/ddl_dml.rs::build_alter_table` ADD COLUMN 臂（CHECK 提取 + 编译 + 节点构造）、`src/executor/plan.rs::AlterTableOp::AddColumn`（增 checks 字段：文本清单 + 编译产物清单，同源同序）、`src/executor/alter_table.rs::AlterTableExecutor`（spawn 前存量行校验）、`src/storage/data/table_manager.rs::alter_add_column` + `compensate_column_add`（约束追加参数、约束节更新、补偿扩展、活布局换入）、`src/executor/insert.rs::evaluate_check_gate` / `render_check_violation_values`（仅当渲染列清单需参数化——三态语义与 Display 不动）
- Current behavior: `ALTER TABLE ADD COLUMN … CHECK` 计划期 `UnsupportedConstraint("CHECK in ADD COLUMN")` 0A000 点名拒绝（ddl_dml.rs:1782–1784）——约束无法经 ADD COLUMN 声明（R8 未达成）；`alter_add_column` 无约束参数、活布局换入 `checks: old.checks.clone()`、补偿只回退列数与列行。
- Required behavior:
  - A. 计划臂：CHECK option 从拒绝改提取——`StoredCheck { name: allocate_check_name("<table>_<col>_check", taken 种子=既有 checks), expr: expr.to_string() }`；按「现有列 + 新列」宽度逐条 `compile_check` 编译验证，失败（语法域四类点名拒绝 / 未知列 42703 / 坏文本 `CheckConstraintBroken` 0A000）= 计划期点名拒绝零副作用；UNIQUE / PRIMARY KEY / FOREIGN KEY / DialectSpecific 拒绝臂与全部既有校验门（重复列 / 类型 / DEFAULT 校验 / 容量预检 / NOT NULL 无 DEFAULT 非空拒绝）次序与文本不变，CHECK 趟在其后。
  - B. 节点：`AddColumn` 携带新约束文本清单与编译产物清单（同源同序；derive 与现有一致；plan_format `..` 模式不受影响；无 CHECK 时两清单为空）。
  - C. 执行器存量行校验（spawn 之前）：旧 meta + 语句快照全可见行 → 逐行补新列初值（DEFAULT / NULL，不 coerce）→ 只求值新约束三值门——True / Unknown 过；False → `CheckViolation` 点名约束 + 表 + 违反值（渲染含新列），SQLSTATE 23514，零副作用（未 spawn、未写任何目录页 / 数据页）；Err → `CheckViolation`（求值失败 detail）。空表零行自然通过。
  - D. 持久化与生效：校验通过 → `alter_add_column` 带约束追加——列行写入 → `update_table_checks`（old.checks + 新约束）→ 列数刷盘提交点 → 活布局换入 checks + 新约束；成功后带 CHECK 列的违反 INSERT 被拒（23514 点名）、NULL / 满足行成功、关闭重开约束仍生效（catalog 约束节重建）。
  - E. 失败回退：任一步失败（列行写入 / 约束节更新 / 列数刷盘）→ 补偿回退（先恢复约束节旧清单 → 降列数 → 移除列行；池内、幂等）——失败后下一次成功刷盘不泄漏本语句任何目录面变更（列与约束均不可见，ISS28 同纪律）；无 CHECK 路径行为逐字节不变。
- Preserve: 既有校验门次序与错误文本逐字节不变（CHECK 趟最末）；UNIQUE/PK/FK/DialectSpecific 拒绝臂不动；`alter_add_column` 既有门序（窄化等待 → 写锁 → 列行 → 列数刷盘提交点 → 窗口 → 换入）相对位置不变（约束节更新为插入步，提交点仍最后发布）；`compensate_column_add` 池内 / 无 IO / 幂等 / 不成为新失败源纪律不变；`evaluate_check_gate` 三态语义、`CheckViolation` Display、`storage_error_sqlstate` 既有映射不变（只消费 / 参数化渲染列清单）；`AlterTableOp::AddColumn` 既有字段与 plan_format `..` 模式兼容；ALTER 显式事务拒绝（D13）与附加库只读拒绝不变。
- Forbidden: 不动 DROP COLUMN 臂与 `apply_column_drop`（003，T9）；不动渲染 `create_table_sql`（003，T8）；不给 UNIQUE/PK/FK 增加任何执行语义（I112 其余保持点名拒绝）；不改 `evaluate_check_gate` 三态逻辑复制面（不复制到第二份实现）；不动列数刷盘提交点纪律、`wait_out_same_table_narrowing`、测试支撑布防 API；不动既有校验门次序；不给 ALTER 面新增 SQLSTATE 分类分支或错误变体。
- First test: `tests/alter_table_test.rs` 新增 `add_column_check_validates_existing_rows`（`seed_two_col` → `ALTER TABLE t ADD COLUMN c INT DEFAULT 0 CHECK (c > 0)` → `Response::Error` 消息含约束名 `t_c_check` 与违反值 `c = 0`、SQLSTATE 23514 → 零副作用断言：随后无 CHECK 加列仍成功）——**RED 形态**：当前计划期 `UnsupportedConstraint("CHECK in ADD COLUMN")` 0A000 拒绝（消息不含 `t_c_check`、非 23514），断言失败。
- GREEN condition: 上述用例 + 存量行满足路径用例（三行表 `ADD COLUMN c INT CHECK (c > 0)` 无 DEFAULT → 成功；`INSERT` 违反行（c = -5）拒绝点名 + 23514；`INSERT` NULL 行成功；close/reopen 后违反行仍被拒）+ 空表用例（空表带 CHECK 加列成功且约束生效）+ 编译拒绝用例（`CHECK (NOW() < c)` / 子查询形态计划期点名拒绝能力名、零副作用）+ 补偿用例（ddl_layout_publication_test：带 CHECK ADD COLUMN + `arm_io_failure(IoFailPoint::DataWrite)` 失败 → close/reopen → 列缺席且新约束未泄漏——无该约束时合法的写入照常成功）+ 无 CHECK 回归 GREEN；`cargo test --test alter_table_test -- --test-threads=1`（既有 16 + 新增）、`--test ddl_layout_publication_test`（既有 11 + 新增）、`--test ddl_catalog_transactional_test`、`--test planner_test`、`--test constraint_enforcement_test`、`--lib` 全 GREEN。
- Verification: `cargo test --test alter_table_test -- --test-threads=1`（S11 违反点名 / 零副作用 / 满足路径 / 持久化重开 / 空表 / 编译拒绝，全部经真实 SQL 入口）；`cargo test --test ddl_layout_publication_test -- --test-threads=1`（补偿零泄漏经真实 IO 失败注入 + close/reopen 入口）；`cargo test --test ddl_catalog_transactional_test -- --test-threads=1`（目录窗口共享机制回归）；`cargo test --test planner_test -- --test-threads=1`（计划臂回归）；`cargo test --test constraint_enforcement_test -- --test-threads=1` 与 `cargo test --lib -- --test-threads=1`（求值门 / 错误面共享实现回归）。
- Stop when: 存量行校验无法在不复制三态求值逻辑的前提下消费既有门（需第二份三态实现）→ 返回 Plan；约束节更新无法置于列行写入与列数刷盘之间而不改既有补偿通道纪律 → 返回 Plan；违反值渲染含新列迫使改 `CheckViolation` Display 或既有错误文本 → 返回 Plan；存量行校验迫使 ALTER 参与显式事务或改变既有事务拒绝面 → 返回 Plan。

**Invariants**

- M21 层向：storage 只持文本（`StoredCheck`）；编译产物（`CompiledCheck`/`PredicateRef`）只活在 `AlterTableOp::AddColumn` 字段与 `AlterTableExecutor` 局部；不新增跨层环边。
- 无 CHECK 表全部行为逐字节不变（S13）：本 Iteration 触及的全部路径（ADD COLUMN、DROP COLUMN、既有校验门、补偿序）既有回归目标 GREEN。
- 既有门序、错误合同与提交点纪律逐字节不变；新增只追加（节点字段、约束追加参数、约束节更新步、补偿扩展步、CHECK 提取趟）。
- 违反错误三要素与 23514 由 000 既有实现承载（`evaluate_check_gate`/`CheckViolation`/`storage_error_sqlstate`），不复制不改写。
- 单发布点纪律：约束节更新不刷盘，列数刷盘仍是唯一提交点；补偿保持池内 / 无 IO / 幂等 / 不成为新失败源。
- 不引入身份证明机制、判定层、Evidence 工具；验证走真实 SQL / IO 注入 / close-reopen 入口（公共规则 › 行为约束）。
- 测试串行（M19：单目标 `--test-threads=1`）；新增用例自带独立 TempDir/夹具，不依赖执行顺序与并发度。

**Acceptance**

- A12（R8/S11）: ADD COLUMN 带 CHECK 按存量行校验——任一违反零副作用点名错误（约束 + 表 + 违反值含新列、23514）；全满足则成功且约束随列生效（含持久化与关闭重开恢复）；空表成功。Task: T7。测试: alter_table_test 新增用例。
- A13（R7/R12 的 ADD COLUMN 面）: 提取期语法域编译拒绝（子查询 / NOW / 占位符 / 外表限定）计划期点名拒绝零副作用；损坏文本不可经 SQL 产生（提取期编译即验证）。Task: T7。测试: alter_table_test 新增用例。
- A14（ISS28 纪律扩展面）: 带 CHECK 的 ADD COLUMN 任一步失败零目录面泄漏——重开后列与约束均不可见，写路径不受陈旧约束影响。Task: T7。测试: ddl_layout_publication_test 新增用例。
- A15（R11/S13 本 Iteration 面）: 无 CHECK 表的 ADD COLUMN / DROP COLUMN / 全部既有 ALTER 行为逐字节不变。Task: T7 联合。测试: alter_table_test、ddl_layout_publication_test、ddl_catalog_transactional_test、planner_test、--lib GREEN（000/001 结论沿用 + 本次新补基线）。
- R8 达成判定: A12 + A13 + A14 合计覆盖 proposal 需求 3（「先校验存量行，不满足则报错；满足则约束随列持久化生效」）与场景 S11 全部分支；tasks.md RTM R8 行首测与本 Task Definition First test 一致（`alter_table_test::add_column_check_validates_existing_rows`）。

**Verification**

逐 scenario 最简直接判定（全部真实入口；命令串行 `--test-threads=1`）:

- S11 → `cargo test --test alter_table_test -- --test-threads=1`（违反行点名 + 违反值含新列 + 23514 + 零副作用；满足路径成功 + 后续 INSERT 违反被拒 + NULL 成功；close/reopen 后约束仍生效；空表成功）。
- S13（ALTER 面）→ `cargo test --test alter_table_test -- --test-threads=1`、`--test ddl_layout_publication_test`、`--test ddl_catalog_transactional_test`、`--test planner_test`、`--lib` 全 GREEN（无 CHECK 表回归面；000/001 已跑目标沿用其分目标结论，本 Iteration 收尾时对受影响目标重跑）。
- S9 的 ADD COLUMN 面 → `alter_table_test` 编译拒绝用例（NOW / 子查询形态计划期点名拒绝，断言能力名与零副作用）。
- 补偿零泄漏（ISS28 扩展）→ `ddl_layout_publication_test` 新增用例（`arm_io_failure` 真实写盘失败 → close → reopen → 列缺席 + 约束不泄漏行为断言）。
- 编译失败路径（D12，SQL 层不可达）: 不设专项 SQL 用例——提取期编译对 Err 的传播为机械上抛，行为由 000 编译单元既有单测（check.rs 坏文本用例）与建表臂同型路径承载。

**Gate 2 Readiness**

PASS——Step 5 审查全部通过（无 TBD/TODO；无未批准需求裁剪；tasks/design/Cycle 三者一致——tasks.md Iteration 002 验证边界已按本次调查补全枚举：planner_test 因 `build_alter_table` 臂触及、constraint_enforcement_test 因求值门/错误面共享实现触及；Current-State Evidence 来自当前分支实读与当次基线运行；Task Definition 含完整执行依据与变更范围（A–E 五项可观察行为 + Preserve/Forbidden 边界）；调用者、影响范围与测试入口已定位（构造/解构/plan_format 三引用点、执行器 spawn 前插入点、补偿序三失败点、四测试目标）；范围未越界——不实施、不派发 Act、不展开 003；Act 只读本文件与公共规则即可建立先行测试并开工，无需回读 Explorer/Analysis/前序 Cycle；非实质未知项（渲染参数化容器形态、约束追加参数形态）留 Risks 不迫使 Act 决定接口或错误语义；验证直接判定目标行为、无身份证明机制与判定层）；Gate 1 由 change 立项时 autopilot goal 授权覆盖（proposal「需求来源与授权」）；本次展开由 autopilot 派发授权覆盖（Iteration 001 accepted 后按 Map 推进，授权声明见派发指令）；RTM 无 Missing、无 Simplified（R8 首测 `alter_table_test::add_column_check_validates_existing_rows` 与本 Task Definition First test 一致）；design 闭合（D9 接口与错误语义已定型——补偿序扩展的恢复次序为本 Cycle 按 ISS28 纪律补明的实现事实，非新设计决定；无新设计选择）；Persisted Evidence 省略（none——Act Response 足以承载，无四问可答项）。

**Risks and Notes**

- 校验通过与活布局换入之间的并发写窗口：窗口内写入行为旧宽（新列概念值 NULL）→ 新约束求值 Unknown → 满足——无违反缺口；语句级互斥由 `alter_add_column` 写锁与窄化等待承载（现状机制，本 Iteration 不新增并发控制）。
- 窄化在途时校验扫描经 `ensure_readable` 明确拒绝 → 语句零副作用失败，用户重试（与一切窄化窗口读同面；不为 ALTER 增加等待前置）。
- 违反值渲染覆盖新宽的实现形态（渲染列清单参数化委托 vs 扩列 meta 构造）与 `alter_add_column` 约束追加参数形态（`Option<StoredCheck>` vs 空清单语义）均为非实质局部选择，可观察要求以 Task Definition 为准。
- 大表全表校验开销为 D9 既定语义（Split signals 预留独立设计拆分），本 Iteration 不做性能设计、不加分批校验。
- 附加库无 ADD COLUMN 面（`reject_attached_write` 既有拒绝）——无附加 + CHECK 组合场景。
- 升级演练语料（sqlparser 升级破坏存量文本）不在本 change（design D12 已记录失败语义）。

## Act Response

- Status: <reported | blocked>

### 实际改动

### 与计划的偏差

### 阻塞交接

### 阻塞恢复

### 自检

### 验证

### Persisted Evidence

### Experience Candidates

### 未解决问题

## Plan Review

- Review Result: pending

**Findings**

**Acceptance Gaps**

**Evidence**

**Follow-up Decision**

**Iteration Plan Update**

**Next Cycle**

**Next Iteration**
