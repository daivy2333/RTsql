# tasks — ms63-declarative-check-constraint

- Milestone: MS63 声明式 CHECK 约束
- 需求与裁定: `proposal.md`；设计决定 D1–D12: `design.md`
- 任务编号: change 内全局 T1–T10；每任务只归属一个 Iteration

## 任务清单

### T1: planner CHECK 编译单元与错误变体

- 内容: 新增 CHECK 编译单元（planner 内新模块）：sqlparser `Expr` 的语法域 AST 预遍历（拒绝子查询三形态、非确定性函数 `NOW`、占位符全部形态、外表限定列引用——D3）+ 编译 helper（复用 `build_expression`／WHERE 谓词编译面，列名→列位按给定列清单解析，返回 `CompiledCheck { name, referenced_columns, predicate }`——D6）+ 损坏文本编译路径（D4：`PlanError::CheckConstraintBroken`，`sqlstate()` 映射 0A000）。
- Targets: `src/parser/planner/` 新模块、`src/parser/error.rs`
- Iteration: 000

### T2: CREATE TABLE 声明臂与持久化透传

- 内容: `extract_column_constraints` 列级 CHECK 臂与 `build_create_table` 表级 CHECK 臂从拒绝改提取（D8）：表达式文本取 `Expr::to_string()`、命名按 D1（用户名/自动命名/重名拒绝 S15）、建表计划期逐条编译验证（编译失败点名拒绝零副作用）；`CreateTableNode` 增文本清单、`CreateTableExecutor` 透传、`create_table_with_constraints` 增参数写入 `TableMeta.checks` 与 catalog 行。
- Targets: `src/parser/planner/ddl_dml.rs`、`src/executor/plan.rs`、`src/executor/create_table.rs`、`src/storage/data/table_manager.rs`
- Iteration: 000

### T3: catalog 约束节持久化与 open 重建

- 内容: 表行尾段约束节（D5 布局：仅非空写出、世代尾段后自增标记前；读取链三形态互不歧义）；`CatalogRow.checks`；目录表行约束节更新函数（deserialize→mutate→serialize 既有模式，T7/T9 复用）；`open_or_init` 重建 `TableMeta.checks`（缺段读空）；序列化往返单元测试。
- Targets: `src/storage/catalog.rs`、`src/storage/data/table_manager.rs`
- Iteration: 000

### T4: 元数据通道、Insert/Upsert 求值门与错误面

- 内容: `register_table_schema` 增 `set_table_checks`（文本通道，D6）；`build_insert`（含 UPSERT 声明流程）装配编译 checks 到 `InsertNode`/`UpsertNode`；`InsertExecutor` 插入臂与 `UpsertExecutor` 两臂（插入臂 + DO UPDATE 合并行）求值门（类型门后、写入前；True 继续/Unknown 满足/False→`CheckViolation`/Err→`CheckViolation` 求值失败——D7；DO NOTHING 不求值不写）；`StorageError::CheckViolation { table, constraint, detail }` 与 `storage_error_sqlstate` 23514 单点映射（D4）。
- Targets: `src/pipeline.rs`、`src/parser/planner/ddl_dml.rs`、`src/executor/plan.rs`、`src/executor/insert.rs`、`src/executor/upsert.rs`、`src/storage/error.rs`
- Iteration: 000

### T5: UPDATE 求值门

- 内容: `build_update` 装配 checks 到 `UpdateNode`；`UpdateExecutor` 赋值落位与既有预检之后、Step 7 写分支之前全行求值（D7）；无 WHERE 全表形态逐行同门（任一行违反整语句回滚）。
- Targets: `src/parser/planner/ddl_dml.rs`、`src/executor/plan.rs`、`src/executor/update.rs`
- Iteration: 001

### T6: INSERT SELECT 归一与 CALL write_row 装配

- 内容: pipeline `normalize_insert_select` 与 `write_row` 两处直构计划点经同一编译 helper 装配 checks（D6 三构造点中的两处）；写违反行同门拒绝（S8b/S8c）。
- Targets: `src/pipeline.rs`
- Iteration: 001

### T7: ADD COLUMN 带 CHECK（I112 CHECK 部分）

- 内容: `build_alter_table` ADD COLUMN 臂拒绝改提取（按「现有列 + 新列」宽度编译验证）；`AlterTableOp::AddColumn` 增 check；`AlterTableExecutor` 存量行校验（`DataScanExecutor::new` 旧 meta + 语句快照全可见行、旧宽行补新列初值后求值，违反零副作用点名——D9）；`alter_add_column` 增约束追加参数，约束节更新进既有补偿序。
- Targets: `src/parser/planner/ddl_dml.rs`、`src/executor/plan.rs`、`src/executor/alter_table.rs`、`src/storage/data/table_manager.rs`
- Iteration: 002

### T8: schema/dump 渲染与 restore 往返

- 内容: `create_table_sql` 追加约束渲染 `CONSTRAINT "<name>" CHECK (<expr>)`（D11）；`rtsql schema`/`.schema`/dump 输出获得约束；restore 重放 DDL 重建约束（S10；dump→restore→dump 幂等）。
- Targets: `src/cli/lifecycle.rs`
- Iteration: 003

### T9: DROP COLUMN 连带删除约束

- 内容: planner DropColumn 臂按 AST 引用集合计算存活约束（D2：损坏文本按文本判定同规则）；`AlterTableOp::DropColumn` 增 `surviving_checks`；`alter_drop_column` 窄化布局携带存活清单；`apply_column_drop` 提交后窗口增表行约束节目录更新（D10）。
- Targets: `src/parser/planner/ddl_dml.rs`、`src/parser/planner/check.rs`（parse-only 降级收集）、`src/executor/plan.rs`、`src/executor/plan_format.rs`、`src/executor/alter_table.rs`、`src/storage/data/table_manager.rs`、`src/wal/record.rs` + `src/wal/recovery.rs`（D13 恢复通道，003 展开时补记）
- Iteration: 003

### T10: 收尾验证

- 内容: 受影响回归集分批串行（本 change 新增/修改测试 + 改动模块共享单测目标 + 真实入口端到端：dump/restore CLI 往返、schema 渲染、SQLSTATE 渲染）；全量套件分批预算（catalog 表行尾段属数据格式公共面，M19 配方：批间串行、批内 `--test-threads=1`）；change 结构自检。
- Targets: 测试执行（无产品代码）
- Iteration: 003

## Iteration Plan

### Iteration 000: 建表声明、持久化与 INSERT 执行闭环

- Tasks: T1, T2, T3, T4
- Depends on: None
- Stable result: 列级/表级 CHECK 可声明（含命名、语法域拒绝、重复名拒绝、建表期编译验证）、随 catalog 持久化、关闭重开恢复；INSERT 与 UPSERT（插入臂 + DO UPDATE 臂）执行约束——违反整语句零副作用并点名约束与违反值（SQLSTATE 23514），UNKNOWN 满足；无 CHECK 表可观察行为逐字节不变。既有三处 CHECK 拒绝见证测试翻转（建表两处在本 Iteration；ADD COLUMN 一处在 Iteration 002）。
- Verification boundary: 独立完成判据 = 本 Iteration 新增测试全 GREEN + 既有受影响目标（planner_test、constraint_enforcement_test、schema_persistence_test、upsert_test、subset_insert_test、insert_column_list_test、lib）GREEN；收尾验证分级 = 默认档受影响回归集（Iteration 内随时跑）；全量套件不在本 Iteration。
- Diagnostic boundary: 失败排查范围为 planner 编译单元、建表臂、catalog 序列化、Insert/Upsert 写门与错误漏斗；不涉及 UPDATE/ALTER/CLI 渲染。
- Non-goals: UPDATE 门（001）、INSERT SELECT/CALL（001）、ADD COLUMN（002）、渲染与 DROP 连带（003）。

### Iteration 001: 全写口覆盖

- Tasks: T5, T6
- Depends on: Iteration 000
- Stable result: UPDATE（含无 WHERE 全表）、INSERT … SELECT、CALL `write_row` 全部执行约束并同错误面；「所有经引擎写路径的写入执行约束」达成。
- Verification boundary: 默认档——新增用例 + update_expression_test、insert_select_test、full_table_dml_test、caller_operation_test、caller_operation_tx_test、single_writer_guard_test、group_tx_session_test（CALL/参与面共享路径，T6 触及 write_row）+ planner_test、lib（T5 触及 build_update/UpdateNode）GREEN。（001 展开时按调查补全枚举；基线 b52871a 同口径全绿 + 000 交付后全绿结论沿用。）
- Diagnostic boundary: 失败排查范围为 UpdateExecutor 门序、pipeline 两处装配点；不涉及 DDL/持久化（000 已稳定）。
- Non-goals: ADD COLUMN（002）、渲染与 DROP 连带（003）。

### Iteration 002: ADD COLUMN 带 CHECK

- Tasks: T7
- Depends on: Iteration 000（编译单元、持久化通道、求值语义）
- Stable result: `ALTER TABLE ADD COLUMN` 带 CHECK 按存量行校验（PostgreSQL 语义）——满足则约束随列生效，违反则零副作用点名错误；既有 ADD COLUMN CHECK 拒绝见证测试翻转。
- Verification boundary: 默认档——新增用例 + alter_table_test、ddl_layout_publication_test、ddl_catalog_transactional_test、planner_test、constraint_enforcement_test、lib GREEN。（002 展开时按调查补全枚举：planner_test 因 build_alter_table 计划臂触及；constraint_enforcement_test 因求值门/错误面共享实现（insert.rs 渲染列清单参数化）触及；基线 a8687e7 同口径全绿 + 000/001 交付后全绿结论沿用。）
- Diagnostic boundary: 失败排查范围为 ALTER 计划臂、存量行校验扫描、alter_add_column 补偿序；存量行校验的 MVCC 可见性判定复用 DataScanExecutor 既有语义，不自建可见性逻辑。
- Non-goals: ADD COLUMN 带 PRIMARY KEY/UNIQUE/FK（I112 其余）；大表校验性能设计（Split signals 预留）。

### Iteration 003: 渲染往返、DROP COLUMN 连带与收尾验证

- Tasks: T8, T9, T10
- Depends on: Iteration 000（存储布局）、Iteration 002（ALTER 臂形态定型）
- Stable result: schema/dump 渲染约束、restore 重建后约束生效、往返幂等（S10）；DROP COLUMN 连带删除被引用约束、其余保留（S12）；change 收尾验证完成。
- Verification boundary: 默认档受影响回归集（新增用例 + **受影响目标 GREEN**——003 展开时按调查补全枚举：T8 渲染面 = cli_test、cli_session_test、schema_persistence_test、legacy_compat_test（旧 dump 文本合同 = 无 CHECK 渲染逐字节不变的直接见证）、alter_table_test（既有 dump 断言）；T9 面 = planner_test、alter_table_test、drop_persistence_test、ddl_crash_recovery_test、ddl_rewrite_consistency_test、ddl_catalog_transactional_test、ddl_layout_publication_test、statement_cancellation_test、wal_record_test（D13 记录编解码）、catalog_durability_test；共享机制面 = schema_persistence_test、constraint_enforcement_test、--lib；基线 a8687e7 同口径全绿 + 000/001/002 交付后全绿结论沿用）+ 端到端纳入完成判据——S10 本质跨接口（CLI 文本 → 引擎 → catalog → 重开 → 求值），单测无法证明往返，经真实二进制入口（`CARGO_BIN_EXE_rtsql` 的 schema/dump/restore）判定，成本可承受（alter_table_test 既有同型先例）+ **收尾验证预算全量套件分批**——触发理由：catalog 表行尾段（T3）与 WAL `ColumnNarrowing` 记录载荷扩展（T9/D13）均属数据格式公共面（公共规则 › 验证 三情形之一，两处独立成立）；按 M19 配方分批（`--lib --bins` 首批、tests/*.rs 文件名字典序、8–12 目标/批、批间与批内全串行 `--test-threads=1`），全量 Gate = 全部批次 0 failed。
- Diagnostic boundary: 失败排查范围为渲染函数、DROP 存活计算、apply_column_drop 目录窗口；全量批次失败按批定位后回到对应模块诊断，不重跑无关批。
- Non-goals: 升级演练语料；`__tables`/`__columns` 暴露约束清单。

## 平衡审计

- Iteration 000 四任务聚合为一个可验证结果（INSERT 侧声明→持久化→执行闭环）；跨 parser/storage/executor/pipeline 四层不拆分——拆出的任何子集都不构成经 SQL 可验证的稳定结果（如仅 T3 持久化无声明臂则无 SQL 入口可到达）。审计结论：保留。
- Iteration 001 两任务同为「既有执行器/装配点补门」，故障域（写口覆盖）与 000（建闭环）分离、可独立验收。审计结论：保留。
- Iteration 002 单任务构成独立 ALTER 面结果，故障域（存量行校验 + DDL 补偿）独立。审计结论：保留。
- Iteration 003 三任务中 T8/T9 为外露语义面、T10 为收尾；渲染与 DROP 都依赖存储布局定型后才能验收，合并审计成立。审计结论：保留。
- 无过碎（每 Iteration 均有经真实入口可观察的稳定结果）；无过重（000 最重但为单一闭环结果，拆分将产生不可独立验证的中间态）。

## Requirements Traceability Matrix

| Requirement | Task | First Test |
|---|---|---|
| R1 建表列级/表级 CHECK 声明（含命名/重名拒绝） | T1, T2 | `planner_test::create_table_column_level_check_accepted`（RED 起点） |
| R2 写入执行、违反点名约束与违反值、SQLSTATE 23514 | T4 | `constraint_enforcement_test::check_violation_insert_rejected_named`（RED 起点） |
| R3 UNKNOWN（NULL 参与）视为满足 | T4 | `constraint_enforcement_test::check_null_operand_satisfies`（RED 起点） |
| R4 约束随库持久化、重开恢复 | T3 | `schema_persistence_test::check_constraint_survives_reopen`（RED 起点） |
| R5 UPDATE（含无 WHERE 全表）执行约束 | T5 | `update_expression_test::check_violation_update_rejected`（RED 起点） |
| R6 UPSERT / INSERT … SELECT / CALL write_row 执行约束 | T4, T6 | `upsert_test::check_violation_upsert_rejected`（RED 起点） |
| R7 语法域点名拒绝（子查询/NOW/占位符/外表限定） | T1 | `planner_test::check_subquery_rejected`（RED 起点） |
| R8 ADD COLUMN 带 CHECK 存量行校验 | T7 | `alter_table_test::add_column_check_validates_existing_rows`（RED 起点） |
| R9 schema/dump 渲染、restore 重建生效、往返幂等 | T8 | `schema_persistence_test::check_rendered_in_schema_and_dump_roundtrip`（RED 起点） |
| R10 DROP COLUMN 连带删除被引用约束 | T9 | `alter_table_test::drop_column_removes_referencing_check`（RED 起点） |
| R11 无 CHECK 表行为逐字节不变 | T4（空清单零开销） | 既有回归集 GREEN（S13 沿用基线 b52871a 全绿结论） |
| R12 损坏文本写入点名拒绝、库可打开 | T1 | lib 单测：编译 helper 坏文本路径 + `table_manager` 直构 catalog 行测试（损坏文本不可经 SQL 产生，单元级判定） |

无 Simplified 行：需求未裁剪；裁定项均为 Scope 内显式裁定（proposal），非需求简化。
