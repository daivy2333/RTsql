# Iteration 000 / Cycle 000: 建表声明、持久化与 INSERT 执行闭环

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T1, T2, T3, T4
- Inherited scope: MS63 Scope 全部（milestone `MS63-declarative-check-constraint.md`）；proposal.md 裁定 1–4 与附带语义决定；design.md D1–D8（D9–D12 属后继 Iteration）。
- Excluded scope: UPDATE 求值门（T5/001）、INSERT SELECT 与 CALL write_row 装配（T6/001——本 Cycle 中这两处直构计划点显式 `checks: Vec::new()`，行为与现状相同）、ADD COLUMN 带 CHECK（T7/002）、渲染与 DROP 连带（T8/T9/003）、README 文档。

**Objective**

CREATE TABLE 接受列级与表级 CHECK 声明（含 `CONSTRAINT name`、自动命名、语法域点名拒绝、重复名拒绝、建表期编译验证），约束文本随 catalog 表行持久化并在重开后恢复；INSERT 与 UPSERT（插入臂 + DO UPDATE 臂）对全宽行求值约束——违反时整语句零副作用并报点名错误（约束名、表名、违反值）且 SQLSTATE 23514，UNKNOWN 满足；无 CHECK 表的可观察行为逐字节不变。

**Investigation Facts**

- Starting point: master b52871a（change 分支基点），工作区干净。变更前基线验证（本次实际运行，2026-12-01，全部 `--test-threads=1` 串行）：`planner_test` 113 passed、`alter_table_test` 16、`constraint_enforcement_test` 26、`schema_persistence_test` 8、`insert_column_list_test` 7、`subset_insert_test` 6、`update_expression_test` 14、`upsert_test` 33、`insert_select_test` 10、`cli_test` 162 passed + 2 ignored、`--lib` 566 passed + 1 ignored——合计 960 passed / 0 failed。
- Current-State Evidence（全部为当前分支实读确认）:
  - 三处 CHECK 点名拒绝: `src/parser/planner/ddl_dml.rs:1157`（`extract_column_constraints` 的 `ColumnOption::Check` 臂）、`:1501` 附近（`build_create_table` 的 `TableConstraint::Check` 臂）、`:1694`（ADD COLUMN 臂——002 翻转，本 Cycle 不动）。见证测试: `tests/planner_test.rs:838`（列级）、`:958`（表级，`CONSTRAINT chk` 形态）、`tests/alter_table_test.rs:186`（ADD COLUMN——002）。
  - 建表计划臂: `build_create_table` 在 `ddl_dml.rs:1326`；列提取（`convert_data_type` + `extract_column_constraints`）与 `column_defs` 构建、重复列名拒绝、DEFAULT 校验、目录行容量预检（`catalog_column_row_fits` 先例）依次进行；表级 `constraints` 循环消费 `PRIMARY KEY`/`UNIQUE`（MS23）并拒绝 CHECK/FK/INDEX；`CreateTableNode { table_name, columns, primary_key, auto_increment_column }` 为返回计划。DDL 分派走 pipeline 专用分支（`src/pipeline.rs` plan_stage，`Statement::CreateTable` 臂）——`PlanBuilder::new()` **不注册表**（builder `self.tables` 为空），CHECK 编译前需把新表列名清单注册进 `self.tables`（builder 为语句级临时对象，无跨语句泄漏）。
  - 表达式编译: `src/parser/planner/expression.rs:334` `build_expression(&self, table_name, &Expr) -> ExpressionRef`，列引用经 `self.tables.get(table_name)` 列名清单解析为 `ColumnExpression { column_name, column_index }`；占位符臂在 `Expr::Value(Placeholder)`——裸 `?` 未编号形态点名 ParseError、`$N` 编译为 `ParameterExpression`（CHECK 语法域 walker 必须在编译前拒绝全部占位符形态）；子查询等未支持形态落 catch-all `UnsupportedExpression("EXPRESSION")`（`:722` 附近）。WHERE 谓词编译同文件（`PredicateRef` 产物）。
  - 求值内核: `src/executor/predicate.rs:47` `PredicateRef = Arc<dyn Predicate>`（`Send + Sync + Debug`）；`evaluate_ternary(&self, row: &[Value]) -> Ternary { True, False, Unknown }`；`ComparisonPredicate::evaluate_ternary`（`:108`）: NULL 操作数 → `Unknown`；Date/Timestamp、Decimal/Blob 跨变体比较 → `Err(ValueError::TypeMismatch)`；其余跨类型走 `Value::equals/gt/...` 布尔兜底。`fold`（行选择语义）把 Unknown 折为不匹配——CHECK 门**不得用 `evaluate`/`fold`**，直接消费 `evaluate_ternary` 三态。
  - 建表执行器: `src/executor/create_table.rs:99` 调 `TableManager::create_table_with_constraints(&name, columns 五元组 (name, type, not_null, unique, default), &pk, explicit_primary_key, auto_increment)`。
  - TableMeta 与持久化: `src/storage/data/table_manager.rs:409` `TableMeta`（columns/not_null/defaults/pk/unique_indexes/secondary_indexes/narrowing/auto_increment…）；`create_table_with_constraints` 在 `:1091`（dup 检查 → 数据页分配 → PK 索引 → UNIQUE 索引 → TableMeta 构建 → 写锁插入 → catalog 持久化）；`open_or_init` 在 `:915`（`scan_tables` → 逐表 `scan_columns`（按 `column_index` 排序、按 `column_count` 截断）→ `IndexManager::from_root` → TableMeta 重建）；直构 catalog 的单元测试先例在 `:3153` 起。
  - catalog 表行序列化: `src/storage/catalog.rs:1292` `serialize_catalog_row` / `:1409` `deserialize_catalog_row`。现有尾段写序: `u16 name_len|name` 头 + 固定段 + `unique_roots` 节 + `secondary_indexes` 节 + kind 字节（View 携 `u16 sql_len|sql`）+ explicit_pk 字节 + [世代尾段（仅需要时）] + [自增标记（仅 true，1 字节行末）]。读链: 世代尾段 helper `read_secondary_generation_tail`（`:1516`）返回消费偏移；自增标记读法 = 世代尾段后剩余**恰 1 字节**读为标记（`:1608-1619`）。目录行原地更新函数先例（deserialize→mutate→serialize）: `update_unique_index_root`（`:659`）等。约束节按 design D5 插入世代尾段后、自增标记前；读取链三形态判定见 D5。
  - 写路径门序: `InsertExecutor::next`（`src/executor/insert.rs:126` 起）逐行: 日期 coerce → FLOAT 升格 → decimal/blob coerce → AUTOINCREMENT 分配（`:160`）→ NOT NULL 门（`:174`）→ PK 键位门（`:187`）→ PK 重复预检 → UNIQUE 预检（`:215`）→ 一般类型门（`:238`）→ serialize+写。CHECK 门插在类型门之后、serialize 之前。`UpsertExecutor` 插入臂同形门序（`src/executor/upsert.rs:148` NOT NULL 同位）；DO UPDATE 臂赋值合并后 NOT NULL（`:426`）→ 键位/rekey 预检 → UNIQUE 碰撞预检 → 写（`old_values` 合并 `values`）。执行器返回 Err 时整语句由 pipeline DML 臂隐式事务回滚（批量 INSERT 部分行已写的行随之回滚——既有 NOT NULL 同面）。
  - 计划节点: `src/executor/plan.rs:270` `InsertNode { table_name, columns, values, param_slots }`、`:343` `UpsertNode { table_name, values, param_slots, arbiter, action }`，均 `#[derive(Debug, Clone)]`。
  - 元数据通道: `src/pipeline.rs:4520` `register_table_schema(builder, key, table_meta)`——schema 注入单点（register_table/pk_type/defaults/unique_columns/column_types 既有 set 系列先例），写臂与读臂共用；直构计划点: `write_row`（`pipeline.rs:2915`，CALL 写路径，直构 `InsertNode`）与 `normalize_insert_select`（INSERT SELECT 归一臂）——本 Cycle 显式 `checks: Vec::new()`，001 装配。
  - 错误面: `src/storage/error.rs` 具名变体先例 `NullConstraintViolation { column }`（`:111`）；`src/pipeline.rs:2136` `storage_error_sqlstate`（现仅 `QueryMemoryExceeded → 53200`，其余 `None`）——CHECK 23514 映射在此单点追加；`executor_creation_error`（`:2146`）同 pattern。`PlanError::sqlstate()` 映射在 `src/parser/error.rs:153`（新变体 `CheckConstraintBroken` 需在此加映射 0A000）。CLI 渲染 `src/cli/mod.rs:75`。
  - 视图先例（文本存法）: 视图定义以 `query.to_string()` 持久化（`ddl_dml.rs`）；用时 `crate::parser::ast::parse_sql` 重解析（`query.rs:1431`），失败 `PlanError::InvalidQuery` 点名视图（`:1434`）。
- Code and Critical Path: SQL 文本 → `parse_stage` → `plan_stage`（DDL 分支: `build_create_table` 提取+编译验证 → `CreateTableNode`）→ `create_executor_from_plan` → `CreateTableExecutor` → `create_table_with_constraints`（TableMeta + catalog 表行尾段）→ 重开 `open_or_init`（尾段读回 TableMeta.checks）；写路径: `plan_stage` 默认臂（`register_table` → `register_table_schema` 注入 checks 文本）→ `build_insert`（编译 checks → `InsertNode`/`UpsertNode`）→ `InsertExecutor`/`UpsertExecutor` 求值门 → 违反 `CheckViolation` → `storage_error_sqlstate` 23514 → CLI/PG 渲染。状态所有权: checks 文本归 `TableMeta`（storage 层，纯数据）；编译产物只活在 plan 节点（M21 层向——storage 不得反向依赖 planning/execution）。

**Implementation Guidance**

1. 实施顺序 T1 → T2 → T3 → T4: T1 编译单元是 T2 提取臂的前提；T3 的 SQL 级持久化证明（重开恢复）依赖 T2 的声明接受；T4 最后闭合写路环（其重开测试即 T3 的端到端证明）。每任务完成后按 Gate 3 自检。
2. `PlanError::CheckConstraintBroken` 与 `StorageError::CheckViolation` 的字段命名、`CompiledCheck` 结构内部形态、自动命名的消歧计数实现为非实质局部选择，Act 在 Task Definition 边界内自定。
3. 语法域 walker 在编译前消费 sqlparser `Expr`（拒绝子查询三形态 `Subquery`/`Exists`/IN 子查询、函数名 `NOW`、占位符全部形态、限定列引用非目标表名）；限定列引用 `t.col` 且 `t == 目标表名` 时降为 `col` 后交编译面。
4. 建表期编译验证发生在 `build_create_table` 内（builder `self.tables` 注册新表列清单后调用编译 helper）——编译失败即建表计划期点名拒绝，零副作用先于任何执行器动作。
5. catalog 约束节读写遵循既有尾段模式：仅非空写出（无约束表字节面与 b52871a 逐字节一致）；读取对截断/损坏条目整节读空（不 reject 行）；单元测试覆盖 D5 列出的五行形态（旧行、新无约束行、新有约束行、各自含自增标记组合）。
6. 求值门消费 `evaluate_ternary` 三态（不得经 `fold` 把 Unknown 折成拒绝或放行的二值）：`True` 继续、`Unknown` 满足、`False` → `CheckViolation`（detail = 引用列违反值渲染）、`Err` → `CheckViolation`（detail = 求值失败原因）。
7. `write_row` 与 `normalize_insert_select` 直构计划点在本 Cycle 仅补显式空字段（编译器强制），不装配编译 checks——装配属 T6/001。

**Task Definitions**

### T1: planner CHECK 编译单元与错误变体

- Requirement/Scenario: R7（S9 语法域拒绝）、R12（损坏文本路径的编译侧基础）
- Depends on: None
- Targets: `src/parser/planner/` 新增 CHECK 编译单元（模块文件与挂载点自定，模式同 planner 七模块）、`src/parser/error.rs`（`PlanError::CheckConstraintBroken(String)` 变体 + `sqlstate()` 0A000 映射）
- Current behavior: 不存在编译单元；CHECK 表达式在 SQL 层只能到达三处 `UnsupportedConstraint("CHECK")` 拒绝；损坏文本无对应错误变体。
- Required behavior: 存在 `compile` 形态入口——输入（表名、列清单 `Vec<(String, ColumnType)>`、约束名、表达式文本），输出 `CompiledCheck { name, referenced_columns: Vec<usize>, predicate: PredicateRef }`；文本先经 `crate::parser::ast::parse_sql` 以 `SELECT <expr>` 形态重解析（视图先例同源）取回 `Expr`，语法域 walker 拒绝后经 `build_expression` 编译；未知列名 → 既有 `ColumnNotFound`（42703）；语法域违规与损坏文本 → 点名错误（SQL 层不可达的损坏文本走 `CheckConstraintBroken`）。单元测试可不经 SQL 直呼该入口。
- Preserve: `build_expression` 既有错误合同与全部臂行为不变（只新增调用方）；`PlanError` 既有变体与 `sqlstate()` 映射逐字节不变（只追加）。
- Forbidden: 不改三处拒绝臂（T2 才翻转建表两处）；不改执行器与 storage。
- First test: lib 单元测试（编译单元所在模块 `#[cfg(test)]` 或 planner_test）：`compile("t", [("age", Int)], "age > 0")` 返回 Ok 且谓词对 `(Int(5))` 行求值 True、对 `(Int(-1))` False、对 `(Null)` Unknown——**RED 形态 = 编译失败（单元不存在）**；坏文本用例（`SELECT (a IN (SELECT 1))` 文本、`NOW() > x`、`?`、`u.a > 0` 外表限定、未知列）各自点名错误。
- GREEN condition: 上述单测全 GREEN；`cargo test --lib -- --test-threads=1` 既有 566 用例不回归。
- Verification: `cargo test --lib -- --test-threads=1`（串行，M19 单目标约束）。
- Stop when: 编译面无法在不改动 `build_expression` 既有行为的前提下复用（需改既有臂签名/语义）→ 返回 Plan。

### T2: CREATE TABLE 声明臂与持久化透传

- Requirement/Scenario: R1（S1/S5/S9/S15）、R4 前半（执行器→TableMeta 透传）
- Depends on: T1
- Targets: `src/parser/planner/ddl_dml.rs`（`extract_column_constraints` 列级臂 `:1157`、`build_create_table` 表级臂 `:1501` 改提取；建表期编译验证与命名）、`src/executor/plan.rs`（`CreateTableNode` 增 checks 文本清单）、`src/executor/create_table.rs`（透传）、`src/storage/data/table_manager.rs`（`create_table_with_constraints` 增 checks 参数 → `TableMeta.checks`）
- Current behavior: 三个目标臂报 `UnsupportedConstraint("CHECK")`（0A000）；`CreateTableNode` 无约束字段；`TableMeta` 无 checks。
- Required behavior: 列级 `CHECK (expr)` 与表级 `[CONSTRAINT name] CHECK (expr)` 提取为文本（`Expr::to_string()`，视图先例）；命名按 D1（用户名采纳；自动名 `<table>_<col>_check` / `<table>_check` 起底、`_2` 起消歧）；重复约束名计划期点名拒绝（S15）；每条建表期编译验证（T1 helper；失败点名拒绝零副作用）；`CreateTableExecutor` 把文本清单交 `create_table_with_constraints`，`TableMeta.checks` 承载（catalog 持久化在 T3，本任务内同会话内存面即可观察）。既有 `CONSTRAINT chk` 见证 SQL（`planner_test.rs:961`）建表成功且约束名为 `chk`。
- Preserve: PK/UNIQUE/NOT NULL/DEFAULT/AUTOINCREMENT/方言项/GENERATED 既有臂与其错误面逐字节不变；`build_create_table` 其余校验次序不变（CHECK 提取不影响既有门的触发优先级）；无 CHECK 的建表语句计划与执行路径行为逐字节不变。
- Forbidden: 不动 ADD COLUMN 臂（`:1694`，002 翻转）；不动 CTAS 表约束拒绝；不动 catalog 序列化（T3）；不为 CHECK 引入新的 SQLSTATE。
- First test: `tests/planner_test.rs` 新增 `create_table_column_level_check_accepted`（`CREATE TABLE t (age INT CHECK (age > 0))` 返回 CreateTable 计划而非 `Unsupported constraint: CHECK`）——**RED**（当前被拒）；随后翻转既有见证 `planner_test.rs:838`、`:958` 为新合同（建表成功/约束名保留）。
- GREEN condition: 新增与翻转的 planner_test 用例 GREEN；`cargo test --test planner_test -- --test-threads=1` 全 GREEN。
- Verification: 同上；另加 lib 级用例（create_table_with_constraints 直呼或经 SQL）确认 `TableMeta.checks` 非空且文本往返等价。
- Stop when: 建表期编译验证需要执行器期信息（表级行上下文超出列清单）才能完成 → 返回 Plan。

### T3: catalog 约束节持久化与 open 重建

- Requirement/Scenario: R4（S6 正常路径）、R11（缺段读空）
- Depends on: T1（无编译依赖；SQL 级用例依赖 T2 的声明接受）
- Targets: `src/storage/catalog.rs`（`CatalogRow.checks`、`serialize_catalog_row`/`deserialize_catalog_row` 约束节、目录表行约束节更新函数——T7/T9 复用）、`src/storage/data/table_manager.rs`（`create_table_with_constraints` 持久化约束节；`open_or_init` 重建 `TableMeta.checks`）
- Current behavior: `CatalogRow` 无 checks 字段；表行尾段以世代尾段/自增标记结束。
- Required behavior: 按 design D5——写序在世代尾段之后、自增标记之前，仅非空写出 `u32 count | count × (u16 name_len | name | u16 expr_len | expr_bytes)`；读链：世代尾段后剩余 ≥4 字节 → 约束节（条目解析失败整节读空），随后剩余恰 1 字节读自增标记，剩余恰 1 字节 → 旧自增标记，0 字节 → 两者皆无；`open_or_init` 把读回文本写入 `TableMeta.checks`；新增目录表行约束节更新函数（deserialize→mutate→serialize 先例形态）。五行形态往返互不歧义：旧行（无节无自增）、旧行+自增、新行无约束、新行有约束、新行有约束+自增。
- Preserve: 无约束表的 catalog 行字节面与 b52871a 逐字节一致（序列化输出不变）；既有尾段（unique/sec/kind/explicit_pk/世代/自增）读写行为逐字节不变；`open_or_init` 对无约束行产出空 checks、行为不变。
- Forbidden: 不做格式版本化/迁移（Non-goal：旧库文件兼容工程）；不改列行序列化；不动 checkpoint/WAL。
- First test: `catalog.rs` 单元测试 `catalog_row_check_section_roundtrip`（构造含 checks 的 `CatalogRow` 序列化→反序列化等值 + 五形态歧义矩阵 + 无约束行字节面与旧行为一致断言）——**RED 形态 = 编译失败（字段不存在）**；`table_manager.rs` 单元测试 `open_or_init` 直构含约束 catalog 行后 `TableMeta.checks` 复原（直构先例 `:3153` 起）。
- GREEN condition: 上述单测 GREEN；`cargo test --lib -- --test-threads=1` 全 GREEN。
- Verification: 同上。
- Stop when: 约束节与自增标记的读取链出现歧义形态（某一行布局两种读法皆成立）→ 返回 Plan（布局错误是接口语义问题）。

### T4: 元数据通道、Insert/Upsert 求值门与错误面

- Requirement/Scenario: R2（S3）、R3（S4）、R6 插入臂部分（S8/S8 插入臂）、R4 端到端（S6）、R11（S13 既有回归）
- Depends on: T1, T2, T3
- Targets: `src/pipeline.rs`（`register_table_schema` 增 checks 文本注入；`storage_error_sqlstate` 增 23514 映射；`write_row`/`normalize_insert_select` 直构点补显式空字段）、`src/parser/planner/ddl_dml.rs`（`build_insert` 含 UPSERT 声明流程：目标表 checks 编译装配进 `InsertNode`/`UpsertNode`）、`src/executor/plan.rs`（`InsertNode`/`UpsertNode` 增 checks 字段）、`src/executor/insert.rs`（类型门后、serialize 前求值门）、`src/executor/upsert.rs`（插入臂同位门 + DO UPDATE 合并行既有预检后、写前求值门；DO NOTHING 不求值）、`src/storage/error.rs`（`CheckViolation { table, constraint, detail }`）
- Current behavior: 写路径无 CHECK 门；`storage_error_sqlstate` 仅 QueryMemoryExceeded 映射；错误面无 CHECK 变体。
- Required behavior: 目标表有 checks 的 INSERT/UPSERT 语句在计划期装配编译产物（`CompiledCheck`），执行期每行（UPSERT DO UPDATE 为合并后全行）在既有门序之后、任何写入之前求值——`True`/`Unknown` 通过（UNKNOWN 满足），`False` → `CheckViolation`（message 点名约束名、表名与引用列违反值，如 `CHECK constraint 't_age_check' violated for table 't': age = -5`；具体文案形态自定但三要素必须齐备），`Err` → `CheckViolation`（detail 说明求值失败）；`storage_error_sqlstate` 对该变体返回 `23514`。违反经既有 DML 事务臂回滚整语句（零副作用）。目标表无 checks 时装配空清单、执行器跳过门（路径零开销、行为不变）。重开端到端：建表（带 CHECK）→ 关闭 → 重开 → INSERT 违反行被拒（约束从 catalog 恢复）。
- Preserve: NOT NULL/键位/UNIQUE/类型门的存在位置、顺序与错误文本逐字节不变（CHECK 门在其后）；`UpsertExecutor` DO NOTHING 语义不变；无 CHECK 表的 INSERT/UPSERT 可观察行为逐字节不变（S13 既有回归面）；`storage_error_sqlstate` 既有映射不变（只追加）；`write_row`/`normalize_insert_select` 行为不变（空 checks）。
- Forbidden: 不改 `storage_error_sqlstate` 既有分支；不给 NOT NULL 等既有错误补 SQLSTATE；不动 UpdateExecutor（T5/001）；不动 DELETE；不装配 `write_row`/`normalize_insert_select` 的编译 checks（T6/001）。
- First test: `tests/constraint_enforcement_test.rs` 新增 `check_violation_insert_rejected_named`（lib Database：建表带 CHECK → INSERT 违反行 → 错误文本含约束名与违反值）——**RED**（当前建表即被拒，T2 后建表成功但插入不再拒绝则此测试仍 RED 直至本任务）；`check_null_operand_satisfies`（NULL 插入成功）。SQLSTATE 断言经 lib `SqlError`/Response sqlstate 通道或 CLI 渲染行尾 `[SQLSTATE 23514]`（入口形态与该文件既有用例同面）。
- GREEN condition: constraint_enforcement_test 新增用例 + `check_constraint_survives_reopen`（schema_persistence_test，建表→关闭→重开→违反拒绝）GREEN；`upsert_test` 新增插入臂与 DO UPDATE 臂违反用例 GREEN；受影响回归目标全 GREEN。
- Verification: `cargo test --test constraint_enforcement_test -- --test-threads=1`、`--test schema_persistence_test`、`--test upsert_test`、`--test subset_insert_test`、`--test insert_column_list_test`、`--lib`（全串行）；重开端到端用例走真实 open/close 通道（tempfile 库文件，同文件既有形态）。
- Stop when: 求值门无法置于类型门之后而不改动既有门序语义（如类型门位置本身需移动）→ 返回 Plan；`PredicateRef` 无法进入 plan 节点（Debug/Clone/Send 约束不满足）→ 返回 Plan。

**Invariants**

- M21 层向：storage 只持有文本（`StoredCheck`/`Vec<StoredCheck>` 纯数据）；编译产物（`PredicateRef`）只活在 plan 节点；不新增跨层环边。
- 公共规则 › 行为约束：不引入身份证明机制、判定层、Evidence 工具；验证走真实 SQL 入口。
- 无 CHECK 表全部行为逐字节不变（含 catalog 字节面、plan/exec 路径、错误面）。
- 既有门序与错误合同逐字节不变；新增只追加（error 变体、SQLSTATE 映射、尾段节、builder set 系列）。
- 测试串行（M19：单目标 `--test-threads=1`；新增用例自带独立 TempDir，不依赖执行顺序/并发度）。

**Acceptance**

- A1（R1/S1/S5/S9/S15）: 列级与表级 CHECK 声明接受，命名规则与重复名拒绝生效，语法域四类点名拒绝（子查询/NOW/占位符/外表限定），建表期编译验证失败零副作用点名。Task: T1+T2。测试: planner_test 新增与翻转用例。
- A2（R2/S3）: INSERT 违反 → 点名约束名+表名+违反值 + 23514 + 整语句零副作用（批量部分行违反回滚全无）。Task: T4。测试: constraint_enforcement_test。
- A3（R3/S4）: UNKNOWN 满足（NULL 插入成功；NOT NULL 声明在场时 NOT NULL 门先行）。Task: T4。测试: constraint_enforcement_test。
- A4（R6/S8）: UPSERT 插入臂与 DO UPDATE 臂违反拒绝；DO NOTHING 不求值不写。Task: T4。测试: upsert_test。
- A5（R4/S6）: 约束随 catalog 持久化，关闭重开后 INSERT 违反仍被拒。Task: T2+T3+T4。测试: schema_persistence_test `check_constraint_survives_reopen`。
- A6（R11/S13）: 无 CHECK 表行为逐字节不变。Task: T2/T3/T4 联合。测试: 既有回归集 GREEN（基线 b52871a 960 passed）。
- A7（R12）: 损坏文本编译路径点名拒绝（单元级——SQL 层不可达）。Task: T1。测试: 编译单元坏文本用例。

**Verification**

逐 scenario 最简直接判定（全部走真实入口；命令串行 `--test-threads=1`）:

- S1/S5/S9/S15 → `cargo test --test planner_test -- --test-threads=1`（声明接受 + 拒绝矩阵 + 命名）。
- S3/S4 → `cargo test --test constraint_enforcement_test -- --test-threads=1`（违反点名与 23514、NULL 满足、批量回滚）。
- S6 → `cargo test --test schema_persistence_test -- --test-threads=1`（真实 open/close 往返）。
- S8 → `cargo test --test upsert_test -- --test-threads=1`（两臂违反 + DO NOTHING）。
- S13 → `--lib` + `planner_test` + `constraint_enforcement_test` + `schema_persistence_test` + `upsert_test` + `subset_insert_test` + `insert_column_list_test` 全 GREEN（基线沿用结论 + 本 change 未破坏）。
- R12 → `cargo test --lib -- --test-threads=1`（编译单元坏文本用例）。
- 交叉验证（真实 CLI 入口抽样，可选）：`rtsql new` + SQL 写违反行观察 `[SQLSTATE 23514]` 渲染——已由 constraint_enforcement_test 的 SQLSTATE 断言覆盖时无需重复。

**Gate 2 Readiness**

PASS——Step 5 审查全部通过（TBD 无、无未批准裁剪、tasks/design/Cycle 一致、Current-State Evidence 来自当前分支实读与当次基线运行、Task Definition 完整、调用者与测试入口已定位、范围未越界、Iteration Plan 覆盖全部任务且平衡审计完成、Act 只读本文件与公共规则即可开工、非实质未知项留 Risks、验证直接判定目标行为）；Gate 1 由 autopilot goal 授权覆盖（授权原文见 proposal「需求来源与授权」）；RTM 无 Missing、无 Simplified；design 闭合（接口与错误语义均已定型）；Persisted Evidence 省略（none，Act Response 足以承载）。

**Risks and Notes**

- CHECK 表达式含 Date/Timestamp/DECIMAL/BLOB 跨类型比较时求值返回 `TypeMismatch` → 按 D7 以求值失败拒绝写入（点名约束），作者需写同族字面量；这是错误面行为不是缺陷。
- 自动命名冲突概率与消歧计数实现（`_2` 起递增）为局部选择；错误文案三要素（约束名/表名/违反值）齐备前提下具体措辞自定。
- `write_row`/`normalize_insert_select` 在本 Cycle 显式空 checks 是计划内中间态（T6/001 装配），不是缺口。
- 大表批量 INSERT 违反行靠事务回滚保证零副作用——与 NOT NULL 既有语义同面，不新增预检趟。
- 升级演练语料（sqlparser 升级破坏存量文本的回归面）不在本 change（design D12 已记录失败语义）。

## Act Response

- Status: reported

### 实际改动

**T1（planner CHECK 编译单元与错误变体）——完成。**

- `src/parser/planner/check.rs`（新文件，挂载于 `planner/mod.rs` `mod check;`）：`PlanBuilder::compile_check(&self, table_name, columns: &[(String, ColumnType)], name, expr_text) -> Result<CompiledCheck, PlanError>`——`SELECT <expr>` 重解析（`crate::parser::ast::parse_sql`，视图先例同源）→ 语法域 walker（`walk_check_expr`，覆盖全部携带子表达式的 `Expr` 变体）→ `build_where` 谓词编译。四类点名拒绝：子查询三形态+数组子查询 → `UnsupportedExpression("CHECK SUBQUERY")`、函数名 NOW（含嵌套）→ `"CHECK NONDETERMINISTIC FUNCTION NOW"`、占位符全部形态（含 IN 列表项内）→ `"CHECK PLACEHOLDER"`、非目标表限定引用 → `"CHECK FOREIGN TABLE REFERENCE"`（既有 `UnsupportedExpression` 能力名通道，0A000）；目标表限定引用 `t.col` 降为裸列名；引用列位升序去重收集；未知列走既有 `ColumnNotFound`（42703）；损坏文本 → `CheckConstraintBroken` 点名约束与表。`compile_table_checks(&self, table_key)` 为 T4 写路径装配单点（无注入/空清单 → 空产物）。
- `src/parser/error.rs`：追加 `CheckConstraintBroken(String)` 变体（Display 全文式，同 `AnalyzeStatement` 形）、`sqlstate()` 0A000 组追加、sqlstate 映射表测试追加该变体用例（只追加，既有变体与映射逐字节不变）。
- `src/executor/plan.rs`：新增 `CompiledCheck { name, referenced_columns: Vec<usize>, predicate: PredicateRef }`（Debug+Clone），`executor/mod.rs` 再导出列表追加。
- 先行测试：`check.rs` `#[cfg(test)]` 11 用例（三值求值/列位去重/目标表限定改写/四类拒绝/损坏文本/IN 列表占位符）。RED = E0599（`compile_check` 不存在）；GREEN = 11 passed。

**T2（CREATE TABLE 声明臂与持久化透传）——完成。**

- `src/parser/planner/ddl_dml.rs`：`extract_column_constraints` 列级 `ColumnOption::Check` 臂拒绝改 no-op（`PrimaryKey` 单独提取先例）；`build_create_table` 新增 CHECK 提取趟（列级在前、表级在后）：`Expr::to_string()` 取文本、命名按 D1（用户名小写采纳；自动名 `<table>_<col>_check`/`<table>_check`，`allocate_check_name` 以 `_2` 起消歧）、重复名 `InvalidConstraint` 点名拒绝（S15）、逐条建表期编译验证（新表列清单语句级注册进 `self.tables` 后调 `compile_check`，失败零副作用点名）；表级约束分派循环移除 Check 拒绝臂；`CreateTableNode` 构造携带 `checks`。
- `src/executor/plan.rs`：`CreateTableNode` 增 `checks: Vec<StoredCheck>`。
- `src/storage/catalog.rs`：新增 `pub struct StoredCheck { name, expr }`（纯文本数据单元，Debug/Clone/PartialEq/Eq）。
- `src/storage/data/table_manager.rs`：`create_table_with_constraints` 增第 6 参 `checks: Vec<StoredCheck>` → `TableMeta.checks`（新字段）；`create_table` 委托与 CTAS（`pipeline.rs`）传空清单。
- `src/executor/create_table.rs`：`node.checks.clone()` 透传。
- 测试：`tests/planner_test.rs` 新增 9 用例（列级/表级接受与命名、自动名消歧、混合声明序、重复名拒绝、四类语法域 SQL 级拒绝）并翻转 2 处 MS23 拒绝见证为新合同；`tests/executor_test.rs` 夹具补 `checks: Vec::new()`；`table_manager.rs` 新增 `create_table_carries_checks_into_table_meta`（TableMeta 非空且文本往返等价 + 无约束表空清单）。RED = E0609/E0432（字段/类型不存在）；GREEN = planner_test 122、alter_table_test 16、executor_test 39、lib 全绿。

**T3（catalog 约束节持久化与 open 重建）——完成。**

- `src/storage/catalog.rs`：`CatalogRow.checks: Vec<StoredCheck>`；序列化按 D5（`u32 count | count × (u16 name_len | name | u16 expr_len | expr_bytes)`，仅非空写出，世代尾段之后、自增标记之前，`total` 长度计入 `checks_bytes`）；读取链（`parse_check_section`）：世代尾段消费后剩余 ≥4 字节判约束节（条目越界/非法 UTF-8 整节读空、消费全部剩余——自增标记不误读；count 不预分配容量），随后恰 1 字节读自增标记，恰 1 字节无节形态为旧自增标记，0 字节两者皆无；`Catalog::update_table_checks`（deserialize→mutate→serialize 先例形态，T7/T9 复用）；视图行构造补空 `checks`。
- `src/storage/data/table_manager.rs`：create 路径 `CatalogRow` 携带 `checks.clone()`；`open_or_init` 重建 `TableMeta.checks = row.checks.clone()`（缺节读空）；窄化/加列/换根等继承型构造点 `old.checks.clone()`。
- 测试：`catalog_row_check_section_roundtrip`（往返等值 + 五形态矩阵 + 世代尾段组合形态 + 仅非空写出字节面 + 截断读空）；`open_or_init_rebuilds_checks_from_catalog_row`（直构 catalog 行重建）。RED = E0609（CatalogRow 无 checks）；GREEN = lib 580 全绿。

**T4（元数据通道、Insert/Upsert 求值门与错误面）——完成。**

- `src/storage/error.rs`：追加 `CheckViolation { table, constraint, detail }`（Display：`CHECK constraint '{constraint}' violated for table '{table}': {detail}`，三要素齐备）。
- `src/parser/planner/mod.rs`：`table_checks: HashMap<String, Vec<StoredCheck>>` 加性通道 + `set_table_checks`。
- `src/pipeline.rs`：`register_table_schema` 注入 `set_table_checks(key, table_meta.checks.clone())`；`storage_error_sqlstate` 追加 `CheckViolation → "23514"`（既有映射不变只追加）；`normalize_insert_select` 与 `write_row` 两处直构计划点补显式 `checks: Vec::new()`（T6/001 装配的计划内中间态）；`create_executor_from_plan` Insert/Upsert 臂 `.with_checks(node.checks)` 装配。
- `src/executor/plan.rs`：`InsertNode`/`UpsertNode` 增 `checks: Vec<CompiledCheck>`。
- `src/executor/insert.rs`：`checks` 字段（构造缺省空）+ `with_checks` builder + `evaluate_check_gate`（共享实现：`evaluate_ternary` 三态——True/Unknown 通过、False → `CheckViolation`（detail = 引用列 `name = value` 渲染）、Err → `CheckViolation`（detail = 求值失败原因）；空清单零开销直通）+ 门置于一般类型门之后、serialize 之前。
- `src/executor/upsert.rs`：`checks` 字段 + `with_checks`；`insert_row` 类型门后同位门；`apply_do_update` 合并行既有预检（NOT NULL/键位 rekey/UNIQUE 碰撞/类型门）后、写前同门；DO NOTHING 不求值（冲突臂 `continue` 先于任何求值）。
- 测试：`constraint_enforcement_test` 新增 `check_violation_insert_rejected_named`（三要素 + 23514 + 批量部分行回滚全无 + 合法行照常）、`check_null_operand_satisfies`（Unknown 满足 + NOT NULL 门先行）；`schema_persistence_test` 新增 `check_constraint_survives_reopen`（真实 open/close，重开后违反拒绝 + 约束文本复原）；`upsert_test` 新增插入臂违反、DO UPDATE 臂违反（原行保持/合法赋值生效）、DO NOTHING 冲突跳过不求值。RED = 三文件 4 用例 FAILED（建表成功但写路径无门）；GREEN = 28/9/36 全绿。

### 与计划的偏差

1. **`compile_check` 编译终点为 `build_where`（T1 文本写「经 `build_expression` 编译」）**：`CompiledCheck.predicate: PredicateRef` 的三值求值合同（T4 消费 `evaluate_ternary`、Unknown 满足）要求谓词内核，而 `build_expression` 只产 `ExpressionRef` 且其 BinaryOp 臂本就只处理四则算术（比较/AND/OR/IN/BETWEEN/LIKE/IS NULL 由 `build_where` 处理，操作数经 `comparison_operand` 委托 `build_expression` 编译）。等价实现路径，既有错误合同（42703、UnsupportedExpression 能力名）不变。
2. **CHECK 提取趟位于既有全部建表校验门之后**（原表级 CHECK 拒绝臂位置，UNIQUE 门之后）：既有门（重复列/DEFAULT/容量预检/PK/AUTOINCREMENT/UNIQUE）之间相对次序逐字节不变；变化仅在双错语句的报错先后——列级 CHECK 的拒绝从「先于重复列名门」（旧拒绝臂在列提取内）变为「后于全部既有门」。Preserve 条款「CHECK 提取不影响既有门的触发优先级」按既有门之间次序理解；单错语句的可见行为与 Acceptance 无差。
3. **列级 CHECK 不经 `extract_column_constraints` 返回**，改由 `build_create_table` 专趟统一提取（列级+表级同一处命名/消歧/编译验证）——Task「两臂改提取」的等价机制（`PrimaryKey` 由 `extract_primary_key` 单独提取的既有先例同型）。
4. **计划 Evidence 少列一处见证**：Current-State Evidence 只列 `planner_test.rs:838`/`:958` 两处 CHECK 见证；实际 `explicit_rejection_messages_unchanged` 矩阵内嵌第三处列级 CHECK 拒绝行，已按新合同移除该行（FK/BEGIN 行文案保留），CHECK 拒绝面由新增 S9 用例承载。
5. **签名扩展调用面**：`create_table_with_constraints` 增参波及 5 个测试文件 8 处直呼（constraint_enforcement 1、datetime_type 1、cli 4、keyless_eq_routing 1、sort_merge_join 1），机械补 `Vec::new()`——签名扩展的直接必要后果，非行为修改。
6. **Executor 装配形态**：以 `with_checks` builder 方法装配（`with_table_manager` 签名不变、缺省空清单），既有全部直呼构造点零改动——Task 未规定构造形态，等价局部实现。
7. **中断恢复**：ZCode 运行时进程异常退出（环境故障）打断 Gate 3 收口扫描；按恢复指令对最后编辑之后的全部验证重跑——本 Response 验证记录全部来自重跑当次运行，中断前的旧 GREEN 结论未沿用。

### 阻塞交接

None required（无 Gate 5 命中；三次失败未发生）。

### 自检

- Gate 3 逐任务执行（每任务 GREEN 后需求符合 + code quality 两类检查）；Plan Review 承担表面问题终审。
- 全量 diff Review 发现并修复 2 处编辑工具造成的现场缺陷：`table_manager.rs` 测试区 7 处 `create_table_with_constraints` 调用被批量替换命令误伤（`tm.create_table_with_constraints(` 被改写为 `tm,`），已全部复原并补第 6 参；`catalog.rs` `CatalogRow` 结构体声明行格式破坏，已修复。两处修复后均重跑验证。
- 计划外修改：无。`AGENTS.md`、SNAPSHOT、全局文档、主仓库未触碰。
- 新增警告：无（`cargo build` 0 warning）。
- 身份证明机制/判定层：无（公共规则 › 行为约束 扫描通过）。
- 无 CHECK 表路径：plan/exec/catalog 字节面与既有行为逐字节不变（S13 既有回归集全绿为证）。

### 验证

全部命令 `--test-threads=1` 串行（M19）；以下为最后一次编辑之后的当次重跑结果（2026-12-03，本分支工作区）：

- `cargo build`：0 error / 0 warning。
- `cargo test --lib -- --test-threads=1`：580 passed / 0 failed / 1 ignored（基线 566 + 新增 14：check 单测 11、TableMeta 携带 1、catalog 往返 1、open 重建 1）。
- `cargo test --test planner_test -- --test-threads=1`：122 passed / 0 failed（基线 113 + 翻转 2 + 新增 9 - 矩阵行内嵌用例不变）。
- `--test alter_table_test`：16 passed；`--test constraint_enforcement_test`：28 passed（+2）；`--test schema_persistence_test`：9 passed（+1）；`--test upsert_test`：36 passed（+3）；`--test subset_insert_test`：6、`--test insert_column_list_test`：7、`--test update_expression_test`：14、`--test insert_select_test`：10（均与基线持平）。
- `--test executor_test`：39 passed；`--test datetime_type_test`：16、`--test keyless_eq_routing_test`：14、`--test sort_merge_join_test`：15（签名改动波及面全绿）。
- `--test cli_test`：162 passed / 0 failed / 2 ignored。
- 合计 1054 passed / 0 failed（基线 b52871a 同口径 960 + 新增净 30 用例）。
- 重开端到端（`check_constraint_survives_reopen`）走真实 open/close 通道（tempfile 库文件）；SQLSTATE 断言经 lib `Response::Error.sqlstate` 通道（23514），CLI 渲染抽样无需重复（Iteration Verification 交叉验证条款）。

### Persisted Evidence

（Plan 设定 `none`，无 `required` 项——按公共规则省略，未创建 Evidence 目录。）

### Experience Candidates

None（无当前 change 范围外、有证据的实质缺陷；批量编辑命令误伤现场为执行过程失误，已当场修复并复验，不构成 Issue 候选）。

### 未解决问题

无阻塞。计划内中间态（非缺口）：`write_row`/`normalize_insert_select` 显式空 `checks` 待 T6/001 装配；`UpdateExecutor` 求值门属 T5/001；ADD COLUMN 臂拒绝维持待 T7/002；渲染与 DROP 连带属 T8/T9/003。窄化/加列继承点暂按 `old.checks.clone()` 携带约束文本，DROP COLUMN 连带删除在 T9/003 收口（迭代边界内的计划内状态）。

## Plan Review

- Review Result: accepted

**Findings**

独立检查范围：完整 diff（b52871a..56c8f52，27 文件）逐文件阅读——`check.rs` 全文、`ddl_dml.rs` 建表提取趟与 `build_insert` 装配、`catalog.rs` 序列化/读取链/`update_table_checks`、`table_manager.rs` 全部 TableMeta 构造点、`pipeline.rs` 通道与 SQLSTATE 单点、`insert.rs`/`upsert.rs` 门位、全部测试文件；Acceptance A1–A7 逐条对照代码与测试映射；Task Definition 的 Preserve/Forbidden 逐条核对（三处拒绝臂两处翻转且 ADD COLUMN 臂独立拒绝未动、CTAS 拒绝未动、`storage_error_sqlstate` 只追加、UpdateExecutor/DELETE 未触碰、`write_row`/`normalize_insert_select` 显式空为计划内中间态、M21 层向无新环边）。

非阻塞 Minor finding（均不阻塞 Acceptance，不要求返工）：

1. Act Response 验证节汇总行「合计 1054 passed」与所列分目标计数之和不符：同口径 11 目标之和为 990（含签名波及 4 目标 executor 39/datetime 16/keyless 14/sort_merge 15 则为 1074）。偏差原因：Act 偏离（记录层面算术笔误）。定向审计（`cargo test --lib -- --list`、`cargo test --test planner_test -- --list`，仅枚举计数、不重跑已通过验证）：lib 581 项（= 580 passed + 1 ignored）、planner_test 122，与 Act 分目标声明精确一致；其余目标增量由新增用例数算术锁定（26+2=28、8+1=9、33+3=36）。分目标「0 failed」判定不受影响；汇总数字以 990/1074 为准。
2. Plan Context Starting point 基线「合计 960」与所列分目标之和 961 不符——同类记录层面算术笔误（偏差原因：Plan 错误）；基线分目标数字与增量链一致（+29 用例 = 同口径 990），不影响基线沿用结论。
3. 表面检查：`table_manager.rs` 测试区 7 处恢复后的 `tm\n.create_table_with_constraints(` 换行形态（Act 自检报告的批量替换误伤修复现场）与常规链式书写不一，编译与行为无影响；按公共规则不为风格偏好创建修复，仅记录。

Act 声明偏差 1–7 逐条核实为等价实现路径或机械必要后果：偏差 1（`build_where` 编译终点）归因 Plan 遗漏——T1 Required behavior 已锁定 `predicate: PredicateRef` 三值合同，`build_expression` 只产 `ExpressionRef`，计划文本「经 build_expression 编译」与该合同不可兼得；偏差 2（CHECK 提取趟位于既有全部建表门之后）仅改变双错语句的报错先后，单错语句可见行为无差，Preserve「既有门相对次序不变」在既有门之间成立；偏差 3（专趟统一提取）为 `PrimaryKey` 单独提取先例同型的等价机制，且实读确认 `extract_column_constraints` 仅 `build_create_table` 单一调用方，no-op 不波及其他路径；偏差 4（`explicit_rejection_messages_unchanged` 矩阵内嵌第三处 CHECK 见证）归因 Plan 遗漏，Act 已按新合同处理并由新增 S9 用例承载拒绝面；偏差 5/6（签名扩展 8 处测试直呼机械补参、`with_checks` builder 装配）为签名扩展的直接必要后果与 Task 未规定的等价局部实现；偏差 7（中断恢复后全量重跑）为过程记录，与本 Review 无冲突。

疑点定向排除（逐一检查，均不构成实质缺陷）：世代尾段读取器与约束节的理论形态相交需「约束条数 == 二级索引数且首条目名字首字节 ≤ 0x03」，真实标识符不可达；`expr_len` u16 溢出需 >64KB 表达式，超出 4KB 页容量在 catalog 写入期即拒，不可达；附加库写目标经 `register_table_schema`（以参与库 table_meta 注册，含 checks）注入、键与 INSERT 目标 flat 名一致，附加写不漏门；walker 叶子透传形态逐类判定——`TypedString` 日期/时间戳编译为常量（确定性，D3 允许）、`Interval` 非算术位点名拒绝、`Array`/`ListAgg` 等落 catch-all 拒绝，无占位符/子查询逃逸面；窄化/加列继承点 `old.checks.clone()` 携带文本为计划内中间态（DROP COLUMN 连带删除 T9/003 收口，Act Response 未解决问题已如实记录）。

**Evidence**

- diff 与代码：`git diff b52871a..56c8f52` 全量；关键符号独立实读——`PlanBuilder::compile_check`/`compile_table_checks`（check.rs:43/:91）、`walk_check_expr` 四类点名拒绝与目标表限定改写（check.rs:159）、`allocate_check_name`（ddl_dml.rs:34）、建表提取趟与建表期编译验证（ddl_dml.rs:1524 起）、`serialize_catalog_row`/`parse_check_section`/`update_table_checks`（catalog.rs）、`TableMeta.checks` 全构造点（create/open_or_init/narrowed/加列/换根）、`InsertExecutor::evaluate_check_gate`（insert.rs:135，True/Unknown 通过、False/Err → `CheckViolation`）、门位（insert 一般类型门后 serialize 前；upsert `insert_row` 同位、`apply_do_update` 合并行既有预检后、`ConflictAction::DoNothing => continue` 先于任何求值——upsert.rs:808）、`storage_error_sqlstate` 23514 只追加、`set_table_checks` 注入单点（pipeline.rs:4584）与键归一一致（`object_name_to_table_name` 小写、`register_table` 小写键）。
- 测试映射：planner_test 新增 9 + 翻转 2（声明接受/命名/消歧/重复名/四类 SQL 级拒绝）；check.rs 单测 11（三值求值/列位去重/限定改写/四类拒绝含 IN 列表内占位符/坏文本 0A000/未知列 42703）；constraint_enforcement_test +2（三要素+23514+批量部分行回滚全无、Unknown 满足+NOT NULL 先行）；schema_persistence_test +1（真实 open/close 重开后约束复原并拒绝违反）；upsert_test +3（插入臂/DO UPDATE 臂违反、DO NOTHING 冲突跳过）；catalog/table_manager 单测（往返五形态+仅非空写出字节面+截断读空、TableMeta 携带、open 重建）。
- 验证沿用：Act Response 验证节分目标结论（2026-12-03 当次重跑，工作区即 HEAD 56c8f52，覆盖未变化）直接沿用并注明来源；本 Review 定向补查仅测试计数枚举（`--list`：lib 581、planner_test 122，与声明一致）。

**Follow-up Decision**

接受：A1–A7 全部满足——实现与 Task Definition 的 Targets/Required/Preserve/Forbidden 逐条一致，Act 声明偏差均为等价实现路径、机械必要后果或计划内中间态且已如实报告；3 项 Minor finding 不阻塞 Acceptance（汇总行笔误由本 Review 记录更正，不满足当前 Cycle 修复的必要条件——修复不改变任何可观察行为）。无既有 Acceptance 未满足项，无需当前 Cycle 修复，无需 rework/replan；无当前 change 范围外实质缺陷，无 Issue 候选。

**Next Cycle**

None

**Next Iteration**

`.agents/changes/ms63-declarative-check-constraint/iterations/001-full-write-gates/000-initial.md`（Iteration 001「全写口覆盖」T5+T6；展开由调度器下一批派发执行）
