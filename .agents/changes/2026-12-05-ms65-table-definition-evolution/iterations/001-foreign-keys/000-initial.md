# Iteration 001 / Cycle 000: 单库外键（声明、五写口引用检查、父侧处置、持久化与边界）

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T4, T5, T6, T7
- Inherited scope: MS65 Scope 全部边界（proposal「明确不做」）；design D4–D9 的 FK 决议与 D13 错误面汇总；Iteration 000 已交付的 ALTER 计划臂骨架与目录尾段写入纪律（catalog-first + 失败补偿 + 提交点）；MS66 键编码语义与唯一性预检通道；MS63 声明式 CHECK 全部既有行为；语句边界持久纪律；写闸门与 DML 根事务回滚纪律。
- Excluded scope: `ADD CONSTRAINT` 携带 FK（保持点名拒绝，D5.5）；`ADD COLUMN` 带 FK（Iteration 003 T12）；RENAME 对 FK 父名的改写（Iteration 002）；跨库 FK（附加库父表点名拒绝）；FK 键列索引（D6 首版裁定——子表引用扫描走语句快照全表扫描）；`MATCH` / `DEFERRABLE` / `SET DEFAULT`（点名拒绝或词法层报错，A2–A4）；查询内存预算对 FK 波次扫描的计费接线（见 Risks and Notes——不静默截断为本 Iteration 的约束核心）。

**Objective**

单库外键全链经真实 SQL 入口可用：CREATE TABLE 列级/表级 `FOREIGN KEY … REFERENCES …` 按声明矩阵接受或点名拒绝；五写口（INSERT / UPSERT 两仲裁臂 / UPDATE 改 FK 列 / INSERT … SELECT / CALL `write_row`）对非 NULL 子行值执行父存在性检查（23503 点名约束与违反值、零副作用、NULL 豁免）；父行 DELETE/UPDATE 按 per-FK 声明策略处置（RESTRICT / NO ACTION 拒绝、CASCADE 波次级联含多级与自引用、SET NULL 含 NOT NULL 回滚），检查先于任何写；目录尾段持久、关闭重开与崩溃恢复一致、`schema`/`dump` 渲染、`restore` 重建生效；被引用父表 DROP/TRUNCATE 与 FK 键列 DROP COLUMN 依赖拒绝（2BP01）。

**Investigation Facts**

- Starting point: 基点 `master` `8de9e69` + Iteration 000 交付（本分支 `254a4e6`，工作区干净）。Iteration 000（T1–T3 CHECK 增删）最终 Act Response `reported`、Plan Review `accepted`（本 change `iterations/000-check-constraint-evolution/000-initial.md`）——交付了：`ALTER TABLE ADD/DROP CONSTRAINT … CHECK` 计划臂与执行器、`TableMeta.checks` 换入通道（`alter_add_check`/`alter_drop_check`，catalog-first + 补偿骨架）、`update_table_checks` 复用验证、测试夹具形态（lib 入口 + CLI 真二进制模块）。变更前验证结论沿用（来源 Iter000 Act Response「验证」节，覆盖未失效）：三批回归集 + `--lib` 612 passed 全绿；`tests/alter_constraint_evolution_test.rs` 6 passed。
- Current-State Evidence（全部经本 Cycle 计划期代码阅读确认，行号为 `254a4e6` 现场）：
  - **FK 现存拒绝臂**：CREATE TABLE 列级 `src/parser/planner/ddl_dml.rs:1188-1190`（`UnsupportedConstraint("FOREIGN KEY")`，列选项循环内）；表级 `ddl_dml.rs:1591-1593`（表约束分派循环内）；`ADD COLUMN` 带 FK `ddl_dml.rs:1793-1796`（**不动**——Iteration 003 T12）；`ADD CONSTRAINT` 携带 FK `ddl_dml.rs:2075-2077`（**保持拒绝**——D5.5，T4 不得放开）。
  - **AST 形态（sqlparser 0.44，源码核实）**：`TableConstraint::ForeignKey { name: Option<Ident>, columns: Vec<Ident>, foreign_table: ObjectName, referred_columns: Vec<Ident>, on_delete: Option<ReferentialAction>, on_update: Option<ReferentialAction>, characteristics: Option<ConstraintCharacteristics> }`；列级 `ColumnOption::ForeignKey { foreign_table, referred_columns, on_delete, on_update, characteristics }`（**无名**——自动名由命名通道分配）。`ReferentialAction { Restrict, Cascade, SetNull, NoAction, SetDefault }`；`ConstraintCharacteristics { deferrable, initially, enforced }`（任一 `Some` → 点名拒绝，A4）。`MATCH` 关键字在 sqlparser 0.44 的 FK 解析中**无分支**——`MATCH …` 声明在词法/解析层报错，不达计划臂（A3 的 MATCH 面由解析器承载；Act 在声明矩阵用例中按解析失败断言即可）。
  - **父表 schema 注册缺口（T4 关键接线）**：`plan_stage_impl` 的纯 CREATE TABLE 分支（`src/pipeline.rs:275-290`）**不经 `register_table`**，builder 无任何表通道——FK 父表判定输入必须新接线。语句级注入先例：ALTER TABLE 的 `table_has_live_rows` 直查注入（`pipeline.rs:359-380`）。判定通道已全部存在（`register_table_schema` `pipeline.rs:4693-4769` 注入）：`tables`（列名清单）、`primary_keys`（PK 列名）、`table_column_types`（`:4728-4735`）、`table_unique_columns`（`:4718-4726`，`Vec<Vec<usize>>` 位置条目，源自 `TableMeta.unique_indexes`）、`explicit_primary_keys`（`:4765-4767`）；PlanBuilder 字段 `src/parser/planner/mod.rs:166-209`。`extract_all_table_names`（`pipeline.rs:4489-4540`）对纯 CREATE TABLE 返回空——不可经该通道注册父表。
  - **引用目标判定基准（D5.2 + D17 交互）**：父表 `TableMeta.explicit_primary_key` + `pk_column`/`pk_index`（显式 PK = 全部可键控类型，MS66 派生键强制）或 `unique_indexes` 条目（位置段 INT 单列 + 扩展段非 INT 单列/组合，统一 `columns: Vec<usize>` 形态）。判定基准为**登记面**：无显式主键父表的首列 UNIQUE 形态在 001 按登记面判定为「无唯一声明」拒绝（行为自洽，A5 文本以登记承载为准——D17 决议），Iteration 003 T16 修复后自然放开；001 声明矩阵测试不覆盖该边角形态，无断言翻转。
  - **建表持久化通道**：`CreateTableNode`（`src/executor/plan.rs:586-606`）已携带 `checks: Vec<StoredCheck>`（MS63）与 `unique_constraints: Vec<Vec<String>>`（MS66）——T4 增设 `foreign_keys` 文本清单字段同型。建表执行器 `src/executor/create_table.rs:60-100`（隐式首列 PK 判定 `:74-83`；checks/unique_constraints 透传）→ `TableManager::create_table_with_constraints`（`src/storage/data/table_manager.rs:1313+`；签名追加尾参先例：MS63 checks 第六参、MS66 unique_constraints 第七参；legacy 包装 `create_table` `:1301-1311` 传空）。
  - **目录尾段编解码先例**：`CatalogRow`（`src/storage/catalog.rs:106-153`）——`unique_constraints` 节为当前末节（MS66）；序列化 `catalog.rs:1440-1560`、解析 `catalog.rs:1906-1940`；兼容读纪律：缺段读空、截断/损坏条目**整节读空不拒行**、仅非空写出（无 FK 表字节面与旧版逐字节一致）。FK 节按 D4 追加为**新末节**：`[u32 count | count × (u16 name_len | name | u16 col_count | col_count × u32 col_index | u16 parent_len | parent | u16 parent_col_count | parent_col_count × u32 parent_col | u8 on_delete | u8 on_update)]`；action 编码 0=Restrict / 1=NoAction / 2=Cascade / 3=SetNull。单字段更新通道模型：`update_table_checks`（`catalog.rs:896-920`，`catalog.lock` + `update_field_in_chain` 变长更新）。
  - **open 重建**：`open_or_init`（`table_manager.rs:1092-1259`）——checks 读回 `:1250-1252`、唯一节重建 `:1148-1209`；T4 在同函数无条件读回 FK 节进 `TableMeta.foreign_keys`。`TableMeta`（`table_manager.rs:564-609`）字段清单在手；**注意**：`TableMeta` 新增字段后，全部构造点编译器强制补齐——含 Iteration 000 新增的 `alter_add_check`/`alter_drop_check` 两处逐字段克隆换入点（`table_manager.rs:1883-1902`/`:1966-1985`）。Iter000 的「既有臂逐字节不变」Preserve 是该 Cycle 的执行依据，不约束本 Iteration；本 Iteration 对这两处的义务仅为**机械性字段补行**（`foreign_keys: old.foreign_keys.clone()`），行为零变化。
  - **五写口与 CHECK 门同位挂点**：`InsertExecutor` CHECK 门 `src/executor/insert.rs:563`（类型门后、serialize 前；字段 `:263-282`——`table_meta`、`table_manager: Option<Arc<TableManager>>` `:270`、`buffer_pool`、`tx_manager`、`checks`）；INSERT … SELECT（pipeline normalize 装配臂 `pipeline.rs:3149-3163` 构造 `InsertNode`）与 CALL `write_row`（`pipeline.rs:2966-3070` 直接构造 `PhysicalPlan::Insert`）**全部汇入 InsertExecutor**——一个门覆盖三写口。`UpsertExecutor` 两仲裁臂：insert/DO NOTHING 臂 `src/executor/upsert.rs:424`、DO UPDATE 合并臂 `:673`。`UpdateExecutor` CHECK 门 `src/executor/update.rs:459`（**无** `table_manager` 字段——T5 需构造注入）。直呼构造路径（`InsertExecutor::new` 默认 `table_manager: None`）对无 FK 表零开销直通。
  - **父存在性检查原语（全部已交付）**：`Value::derive_index_key`（`src/executor/value.rs:709`，统一派生入口）；`gate_unique_values`（`insert.rs:151-198`，类型门 + NULL 豁免 + NaN 拒绝）；`unique_duplicate_exists`（`insert.rs:203-232`——`search_all` 全候选 + `read_visible_row_values`（`insert.rs:123-150`）回表 + `key_columns_match`（`value.rs:1014`）值比对；FK 门为其**存在性变体**：命中值匹配候选即通过、全部不匹配 → 23503）；`derive_pk_key` / `derive_pk_key_legacy`（`insert.rs:60-81`）。MS66 哈希派生键下键命中 ≠ 值匹配，回表核验为既有纪律（D8）。
  - **错误漏斗**：`storage_error_sqlstate`（`pipeline.rs:2168-2174`）单点映射——新增 `ForeignKeyViolation` → 23503 与 `DependentObjectsExist` → 2BP01 两臂后，SQL DML 与 DDL 执行器错误经 `execute_executor` 终态漏斗（`pipeline.rs:2372-2377`，`Execution error: ` 前缀 + sqlstate）自动携带。**例外必须扩臂**：`write_row_execution_error`（`pipeline.rs:2197-2205`）只对 `CheckViolation` 取 sqlstate、其余走 `executor_creation_error`（仅 QueryMemoryExceeded 有分类）——CALL `write_row` 的 FK 违反要带 23503 必须把该 match 臂扩为 `CheckViolation | ForeignKeyViolation`（T5 Targets）。新错误变体模型：`CheckViolation { table, constraint, detail }`（`src/storage/error.rs:124-131`）；`DependentObjectsExist { object, dependents }` 同文件新增。
  - **父侧 DELETE 结构**：`DeleteExecutor`（`src/executor/delete.rs:14-41`）——两形态：单行（`key` + `pk_probe`，`search_all` + 探测值回表核验定位 `delete_row` `:165-193`）与全表（`scan_all` 枚举语句开始时点全部条目 `:151-159`）；一般 WHERE 谓词计划期点名拒绝（`build_delete`，`ddl_dml.rs`「DELETE requires primary key equality in WHERE clause」）——**受影响键值集合因此只有两形态：恰一行或全部可见行**。单行删除原语 `delete_row_at`（`delete.rs:202+`：墓碑、版本登记、链指针、PK/唯一/二级条目清理、WAL；注释明令「禁止复制墓碑/索引清理序」）；行键提取 `unique_keys_of_row`（`:60-103`，tuple 反序列化兼提）。语句中途失败沿 DML 根事务包裹整体回滚（`delete.rs:139-141` 注释）。
  - **父侧 UPDATE 结构**：`UpdateExecutor`（`update.rs:48-69`）——同两形态；CHECK 门 `:459`；`pk_assigned` 判定与 rekey 三分支 `:500-575`（条目随行 / 键位失键删旧 / rekey 删旧插新）；被引用列被赋值判定复用 `assigned_cols` 通道。
  - **语句快照扫描通道**：`DataScanExecutor::new(table_meta, buffer_pool, snapshot, predicate, scan_cap, tx_manager)`（`src/executor/data_scan.rs:123-156`）；Iteration 000 AddCheck 臂的存量行校验即此通道的现成调用形态（`src/executor/alter_table.rs:154-176`，snapshot None + tx_manager Some）。窄化在途 `ensure_readable` 拒绝（`data_scan.rs` 执行前检查）。
  - **渲染与 restore**：`create_table_sql`（`src/dump_restore.rs:235-286`）+ `render_table_body`（`:289-325`：组合 UNIQUE 段 `:300-315`、CHECK 段 `:316-322`、声明序）——T7 FK 段按 D12 追加在 CHECK 段之后；restore 经 plan_stage 重放 DDL（Iteration 000 T3 已验证该往返通道）。表级 FK 的 `ON DELETE SET NULL` / `ON UPDATE NO ACTION` 等子句 sqlparser 0.44 可解析（`parse_referential_action` `sqlparser parser/mod.rs:5017-5032`）。
  - **依赖拒绝挂点**：`TableManager::drop_table`（`table_manager.rs:3160-3181`：保留名守卫 → `get_table` → catalog 删除 → 内存移除 → 页释放）——父表依赖检查插在 `get_table` 之后、catalog 删除之前（零副作用）；`truncate_table`（`:3610`）同位。子表 DROP 走既有路径无残留（A7——FK 声明随表行删除消失）。
  - **测串行纪律与夹具先例**：M19 全部测试 `--test-threads=1`、单用例自带 `TempDir`；lib 入口 + CLI 真二进制模块形态沿 `tests/alter_constraint_evolution_test.rs`（Iteration 000 交付）；崩溃夹具沿 `tests/ddl_crash_recovery_test.rs` 既有通道。
- Code and Critical Path: 声明面：`build_create_table` 两提取臂 → `PlanBuilder` FK 通道（父表判定输入）→ `StoredForeignKey`（新文本结构）→ `CreateTableNode.foreign_keys` → 建表执行器（FK 父表 TOCTOU 复检 + 透传）→ `create_table_with_constraints` 新尾参 → `CatalogRow.foreign_keys` 尾段（D4 编解码）→ `TableMeta.foreign_keys`（open 重建）。执行面：五写口 FK 门（`insert.rs`/`upsert.rs`/`update.rs`，父 meta 经 TableManager 语句级解析）→ `search_all` + 回表核验 → `ForeignKeyViolation` 23503。父侧面：DELETE/UPDATE 执行器挂点（检查段先于写）→ 受影响键值集合物化 → 反查引用子表（TableManager 全表枚举 `foreign_keys.parent_table`）→ 子表语句快照扫描 → per-FK 处置（RESTRICT/NO ACTION 拒绝；CASCADE 波次 `delete_row_at` 复用；SET NULL 走 UPDATE 单行写路径）→ DML 根事务回滚兜底。边界面：`render_table_body` FK 段 → restore 重放声明臂；`drop_table`/`truncate_table` 依赖拒绝 → `DependentObjectsExist` 2BP01。状态所有权：FK 声明唯一权威在 `__tables` 行 FK 尾段，`TableMeta.foreign_keys` 是其内存投影；FK 无独立数据记录、无子表侧索引（D6）。

**Implementation Guidance**

- **FK 门父 meta 解析点 = 执行器构造期**（每语句一次）：子表 `table_meta.foreign_keys` 经构造期 `TableManager::get_table(parent)` 解析出父 `TableMeta` 快照（含被引用索引 Arc）。**禁止把 storage 对象（`Arc<TableMeta>`/`IndexManager`）装进 PhysicalPlan 节点**——plan 节点进缓存（DML 计划缓存），层向纪律与 `StoredCheck`「纯文本数据单元」注释同源；DDL 不进缓存但执行面统一按构造期解析。父 meta 取不到（父表不存在）在 T7 依赖拒绝交付后为不可达防御态 → `StorageError::Internal` 点名（不静默放行）。
- **FK 门位置 = 各写口 CHECK 门同位**（类型门后、serialize/写前）；先 NOT NULL / 类型门，后 FK 门（同 CHECK 门序）。子行 FK 列任一 NULL → 豁免整条 FK（A3，`gate_unique_values` 的 NULL 臂同语义）；复合 FK 部分 NULL 同豁免。
- **父侧两段纪律（T6 门序）**：检查段（受影响键值集合物化 → 反查子表 → 子表语句快照扫描 → RESTRICT/NO ACTION 判定）**先于本语句任何写**——违反零副作用；处置段（CASCADE 删除 / SET NULL 改写）在检查段全部通过后执行。**ON UPDATE CASCADE 的子行 FK 值改写必须排在父行改键写之后**——子行更新走 D8 门，新值在父索引可见后方可过闸（先改子行会被自己的门以 23503 拒绝）；整语句同一 DML 根事务，中途错误整体回滚，段内次序不影响原子性。ON DELETE CASCADE / SET NULL 的处置序相对父行写自由（子删除无父索引依赖、SET NULL 目标值 NULL 豁免）——按波次 worklist 一致形态执行。
- **波次 worklist（A6/D7）**：每波 = 引用行集合（RowId + 行值）→ 按各子行自身表的 FK 声明处置 → 新产生的引用行入下一波；已处置 RowId 集合去重（自引用/循环自然终止）。子行删除复用 `delete_row_at` 既有单行删除序（不新写第二套墓碑/索引维护序）；SET NULL 子行更新走 UPDATE 执行器单行语义（快照求值、类型门、rekey、CHECK 门）——复用形态由 Act 按先例裁量（共享提取或子执行器装配），义务边界：**不复制写路径序**。
- **子表引用扫描不设 `scan_cap`**：`scan_cap` 是静默截断语义（`data_scan.rs:221-233`，达上限即结束扫描）——引用扫描截断 = 漏处置行，正确性不可妥协；引用行集合全量物化（RowId + FK 列值，非整行）。内存面与 D6 全表扫描裁定一致（ewf 规模场景）；预算计费不在本 Iteration 接线（见 Risks and Notes）。
- **声明矩阵判定实现形态（T4）**：父表注册经 plan_stage 纯 CREATE TABLE 分支的语句级直查注入（ALTER `table_has_live_rows` 先例 `pipeline.rs:359-380` 同型）——从 `Statement::CreateTable` AST 收集 FK 父表名（去重、排除自引用），`get_table` 成功即 `register_table_schema` 注入；失败（父表不存在）保留拒绝判定在 `build_create_table` 矩阵内点名。自引用判定用语句内已提取的 PK/UNIQUE（`extract_primary_key` + 表级 UNIQUE 折叠既有产物），不查 catalog。附加库前缀父表 → 计划期能力名点名拒绝（单库 Non-goal；文案措辞 Act 裁量）。
- **FK 自动命名**：列级 FK 无名 → 自动名（`allocate_check_name` 既有通道复用，底名建议 `<table>_<col>_fkey` 同 PG 惯例——基准串属非实质 Act 裁量，占用追加 `_2` 纪律不变）；表级具名/未具名与 CHECK 提取臂同型（重名 → `InvalidConstraint` 建表期同文案族——约束名空间 CHECK 与 FK 共享）。

**Task Definitions**

### T4: FK 声明计划面与目录承载

- Requirement/Scenario: R5（S8）、R15 声明半面
- Depends on: None
- Targets: `src/parser/planner/ddl_dml.rs::build_create_table`（列级 `:1188-1190` 与表级 `:1591-1593` 两拒绝臂改提取臂 + 声明校验矩阵）；`src/pipeline.rs::plan_stage_impl`（纯 CREATE TABLE 分支父表 schema 注入，先例 `:359-380`）；`src/executor/plan.rs`（`StoredForeignKey` 文本结构 + `CreateTableNode.foreign_keys`）；`src/executor/create_table.rs`（透传 + 父表 TOCTOU 执行期复检臂）；`src/storage/data/table_manager.rs::create_table_with_constraints`（新尾参 + FK 节写入 + `TableMeta.foreign_keys` 装配）；`src/storage/data/catalog.rs`（`CatalogRow.foreign_keys` 尾段编解码 + open 读回）；`src/storage/data/table_manager.rs::open_or_init`（FK 节重建）
- Current behavior: 列级/表级 `FOREIGN KEY … REFERENCES …` 建表计划期 `UnsupportedConstraint("FOREIGN KEY")` 点名拒绝，零副作用；无任何 FK 目录承载。
- Required behavior: 声明矩阵通过 → FK 随建表持久（目录 FK 尾段 + `TableMeta.foreign_keys`，声明序）；矩阵逐条计划期点名拒绝零副作用——(1) 父表不存在（含附加库前缀点名）；(2) 被引用列组合不是父表显式 PK 或登记 UNIQUE（登记面判定，D17 交互）；(3) 子引用列数 ≠ 父列数、类型逐一不一致；(4) `ON DELETE/UPDATE SET DEFAULT` → 能力名拒绝（A2）；(5) `characteristics` 非空（DEFERRABLE/INITIALLY/ENFORCED）→ 能力名拒绝（A4）；未声明的 ON DELETE/ON UPDATE 默认 `NoAction`；(6) `MATCH` 子句由解析层报错承载（断言解析失败即可，A3）；(7) 列级 FK 自动命名、表级具名/未具名，约束名与 CHECK 共享命名空间（重名 `InvalidConstraint` 建表期同文案族）；自引用（引用本新表）按语句内 PK/UNIQUE 判定允许。关闭重开 `TableMeta.foreign_keys` 保持（open 读回）。`ADD CONSTRAINT` 携带 FK 维持拒绝（`:2075-2077` 不动）。
- Preserve: 无 FK 建表的 catalog 行字节面与输出逐字节不变（FK 节仅非空写出——MS66 节纪律）；既有 CHECK/UNIQUE 提取与编译趟零改动；`create_table_with_constraints` 既有调用点行为不变（legacy 包装传空清单）；隐式首列 PK 判定（`:74-83`）不动；FK 声明不建任何索引（D6）。
- Forbidden: 不放开 `ADD CONSTRAINT` FK 与 `ADD COLUMN` FK（后继 Iteration）；不实现 MATCH/DEFERRABLE/SET DEFAULT 语义；不动五写口（T5）与父侧处置（T6）；不新增 SQLSTATE 映射（T4 拒绝面全部走既有 PlanError 通道）。
- First test: 新建 `tests/foreign_key_test.rs::create_table_foreign_key_declaration_matrix`（lib API 真实入口）。RED 观察点：改前运行——`CREATE TABLE c (pid INT REFERENCES p (id))` 计划期被拒，测试失败于「声明成功」断言，即 RED 成立。命令：`cargo test --test foreign_key_test -- --test-threads=1`。
- GREEN condition: 成功路径（列级/表级/自引用/四策略声明）全绿；矩阵各拒绝面（父缺失/目标非唯一/列数/类型/SET DEFAULT/DEFERRABLE/附加库父表/重名）逐条断言错误文案与零副作用（拒绝后父表照常可写）全绿；`close()` 重开后再建子表引用同一父表成功（FK 节读回不破坏 catalog）。
- Verification: 同命令退出码 0；受影响回归集批次（见 Cycle Verification 表）串行全绿。持久读回的行为证明由 T5（重开后的门仍生效）与 T7（渲染/restore 往返）闭合；T4 自身验证面为声明矩阵与拒绝面。
- Stop when: FK 节写入破坏无 FK 表 catalog 字节面；或 open 读回与既有唯一节兼容读纪律冲突（旧行报错）——任一出现执行依据失效，返回 Plan。

### T5: 子表写口引用检查（五写口 FK 门）

- Requirement/Scenario: R6（S9、S10）、R15 执行半面
- Depends on: T4（`TableMeta.foreign_keys` 在场是门的存在前提）
- Targets: `src/executor/insert.rs`（FK 门 + 门共享实现 + `table_manager` 消费）；`src/executor/upsert.rs`（两仲裁臂同位门）；`src/executor/update.rs`（FK 列被赋值时门 + 构造注入 TableManager）；`src/pipeline.rs::create_executor_from_plan`（构造期父 meta 解析注入点）；`src/pipeline.rs::write_row_execution_error`（`CheckViolation | ForeignKeyViolation` 扩臂）；`src/storage/error.rs`（`ForeignKeyViolation { table, constraint, detail }` 新变体）；`src/pipeline.rs::storage_error_sqlstate`（23503 映射臂）
- Current behavior: 子行写入对 FK 值无任何检查——引用不存在的父值写入成功。
- Required behavior: 五写口对非 NULL 子行 FK 值执行父存在性检查——按子表每条 FK：任一 FK 列 NULL → 豁免（A3）；全非 NULL → 派生键（被引用父索引 = 显式 PK 用 `index_manager`、登记 UNIQUE 用对应 `UniqueIndexMeta.index`；`Value::derive_index_key` + `gate_unique_values` 同型类型门）→ `search_all` 全候选 + `read_visible_row_values` 回表 `key_columns_match` 核验被引用列值（`unique_duplicate_exists` 存在性变体——命中即通过，全部不匹配 → `ForeignKeyViolation` 点名约束与违反值，23503，零副作用整语句回滚）。UPDATE 仅 FK 列被赋值时门（未赋值行保持原值不重查）；UPSERT DO NOTHING 走 insert 臂、DO UPDATE 对合并行门（FK 列在 SET 清单时）；INSERT … SELECT 与 CALL `write_row` 经 InsertExecutor 同门自动覆盖。直呼构造（`table_manager: None`）对无 FK 表零开销直通。
- Preserve: CHECK 门位置与既有门序不变（FK 门在 CHECK 门同位或其后，先于 serialize/写）；无 FK 表五写口行为与字节面零变化（空 FK 清单直通）；23514 既有面不动；批量写中途违反整语句回滚（DML 根事务既有）；`evaluate_check_gate` 签名语义不动。
- Forbidden: 不建 FK 键列索引（D6）；不新增锁等待/重试/可见性机制（A10——父存在性按 `search_all` + 回表核验既有写路径纪律）；不动父侧 DELETE/UPDATE（T6）；FK 门不消费语句级缓存以外的新机制。
- First test: `tests/foreign_key_test.rs::fk_child_write_missing_parent_rejected_23503_side_effect_free`（依赖 T4 声明臂；建父表 + 子表后运行）。RED 观察点：T4 GREEN 后、T5 实现前运行——`INSERT INTO c VALUES (1, 999)`（父无 id=999）成功，测试失败于「违反写被拒」断言，即 RED 成立。同命令。
- GREEN condition: 引用存在成功 / 缺失 23503 点名约束与违反值 + 零副作用（行数与父表数据不变）/ NULL 豁免 / 复合部分 NULL 豁免 / 非 INT（TEXT）键同语义断言全绿；五写口逐口违反断言全绿（UPSERT 两臂、UPDATE 改 FK 列、INSERT SELECT 引入缺失值、`CALL write_row` 带 23503）。
- Verification: 同命令退出码 0；回归批次 B/C 全绿（write_row 面在 C）；受影响回归集其余批次全绿。
- Stop when: `write_row_execution_error` 扩臂后 CALL 面仍无法携带 23503（漏斗断点）；或 FK 门在 UPSERT 合并臂的合并行形态上无法取得类型完整行（门输入合同断裂）——返回 Plan。

### T6: 父行 DELETE/UPDATE 引用检查与处置（含 REPLACE / DO UPDATE 父突变入口）

- Requirement/Scenario: R7（S11–S15）、R15 父侧半面；REPLACE 冲突删除与 DO UPDATE 改被引用键为 R6/R7 联合不变量的同面入口（2026-12-05 Iteration 展开期计划补查发现的组合路径缺口——父行删除第三/第四入口，闭合决策见 Risks and Notes）
- Depends on: T4（声明面）、T5（子行 FK 门——CASCADE 改子行 FK 值与 SET NULL 更新经它过闸）
- Targets: `src/executor/delete.rs`（检查段 + 处置段挂点）；`src/executor/update.rs`（被引用键列改写检测 + 处置段）；`src/executor/upsert.rs`（Replace 冲突删除臂 `:986-1006` 与 DO UPDATE 合并臂的同面处置挂点）；`src/storage/data/table_manager.rs`（引用子表枚举辅助——按 `parent_table` 名反查全部基表 `foreign_keys`，语句级一次）；`src/storage/error.rs` / `src/pipeline.rs::storage_error_sqlstate`（23503 复用 T5 变体）
- Current behavior: 父行 DELETE/UPDATE 无引用检查——删除/改键被引用父行成功，留下悬空子行引用；`REPLACE INTO` 冲突删除（`upsert.rs:986-1006`，`delete_conflict_row` 逐行）与 DO UPDATE 改被引用键同样无检查。
- Required behavior: 两段纪律（Implementation Guidance）——检查段先于任何写：物化受影响父行被引用列值集合（单行形态 = 定位行值；全表形态 = 全部可见行值）；反查引用子表集合；对每张子表 × 每条指向本表的 FK 做一趟语句快照扫描（DataScanExecutor，不设 scan_cap），按 FK 列位 + `Value::equals` 集合成员比对（NULL 豁免）得引用行集合；RESTRICT / NO ACTION（含默认）引用行集合非空 → `ForeignKeyViolation` 23503 点名零副作用。处置段：CASCADE 删除引用子行（复用 `delete_row_at` 序），子行自身 FK 处置按同机制递归推进（波次 worklist、RowId 去重、循环安全）；ON UPDATE CASCADE 同步把子行 FK 值改为父行新值（排在父行改键写之后过 D8 门）；SET NULL 把子行 FK 列置 NULL（UPDATE 单行写路径语义），子列 NOT NULL → 既有 `NullConstraintViolation` → 整语句回滚（S13）。改键判定：被引用列在赋值清单且值变化（复用 `assigned_cols`）。**同一两段机制覆盖全部四个父突变入口**：DELETE 执行器两形态、UPDATE 改被引用键、`REPLACE INTO` 冲突行删除（检查段先于冲突删除与 insert；RESTRICT/NO ACTION 拒绝整个 REPLACE 语句零副作用，CASCADE/SET NULL 对冲突行处置后照常插入新行）、UPSERT DO UPDATE 对被引用键的改写（同 UPDATE 改键判定）。处置机制实现为可共享单元（三执行器消费同一检查/处置入口，不各自复制）。
- Preserve: 无引用时的 DELETE/UPDATE/UPSERT 行为与错误面逐字节不变（无 FK 消费者的表零新增开销——反查空集直通，Replace/DO UPDATE 既有臂路径与字节面不变）；一般谓词 WHERE 计划期拒绝面不变（两形态不变）；受影响回归集 `full_table_dml_test`、`dml_tombstone_abandon_window_test`、`upsert_test` 全绿（删除与冲突删除写路径未被复制或改变）；子行删除的约束执行面与显式 DELETE 一致（S12 边界——墓碑、索引清理、CHECK 门全走既有序）。
- Forbidden: 不实现延迟检查（A4）；不新增可见性机制或锁等待（A10）；SET NULL 不绕过 NOT NULL 门（既有错误面）；CASCADE 不新增独立恢复协议（Split signal 观察点——若波次判定迫使超出 D7 单语句事务边界的恢复设计，停止回报）；不复制墓碑/索引清理序（复用 `delete_row_at` / `delete_conflict_row` 既有序）。
- First test: `tests/foreign_key_test.rs::fk_parent_delete_and_update_action_matrix`（依赖 T4/T5）。RED 观察点：T5 GREEN 后、T6 实现前运行——`DELETE FROM p WHERE id=1`（子行引用 id=1，RESTRICT 声明）成功删除，测试失败于「有引用拒绝」断言，即 RED 成立。同命令。
- GREEN condition: RESTRICT / NO ACTION 有引用拒绝（23503、零副作用）与无引用成功断言全绿；CASCADE 单级/三级链/自引用树/循环安全断言全绿（级联后子行消失、墓碑面与显式 DELETE 同）；SET NULL 置 NULL 与 NOT NULL 回滚零副作用断言全绿；父 UPDATE 四策略（RESTRICT 拒 / CASCADE 同步改子值 / SET NULL / 不改键正常）断言全绿；未声明 ON UPDATE 默认 NO ACTION 断言全绿；REPLACE 冲突删除入口四策略断言（RESTRICT 拒零副作用 / CASCADE 处置后新行插入 / SET NULL 同 S13）与 DO UPDATE 改被引用键同 UPDATE 四策略断言全绿（用例组织 Act 裁量，同文件承载）。
- Verification: 同命令退出码 0；回归批次 A/B/D 全绿；S15 可见性用例（语句快照内判定，沿既有同句柄并发形态）全绿。
- Stop when: 波次处置需要超出 D7 单语句事务边界的独立恢复协议设计（Split signal——停止回报）；或子行删除/更新复用通道与既有写路径产生语义分叉（两套清理序）；或 REPLACE/DO UPDATE 入口的处置挂点无法在冲突删除/合并写之前取得检查段输入（门序断裂）——任一出现返回 Plan。

### T7: FK 持久化与边界面

- Requirement/Scenario: R8（S16、S17）
- Depends on: T4、T5、T6（行为面先在，往返与拒绝才有可观察对象）
- Targets: `src/dump_restore.rs::render_table_body`（FK 渲染段，D12）；`src/storage/data/table_manager.rs::drop_table` / `::truncate_table`（依赖拒绝臂）；`src/storage/error.rs` / `src/pipeline.rs::storage_error_sqlstate`（`DependentObjectsExist { object, dependents }` → 2BP01）；`src/parser/planner/ddl_dml.rs::build_alter_table` DropColumn 臂（FK 键列拒绝——计划期经 builder FK 通道判定）+ 对应执行臂防御复检
- Current behavior: FK 无渲染（dump 不含 FOREIGN KEY）；被引用父表可被 DROP/TRUNCATE（留下悬空子 FK）；FK 键列可被 DROP COLUMN（约束清单失列）。
- Required behavior: `schema`/`dump` 按声明序渲染 `CONSTRAINT "<名>" FOREIGN KEY ("<col>"…) REFERENCES "<父>" ("<pcol>"…)` + `ON DELETE/UPDATE <策略>`（仅非默认——`NoAction` 为默认省略渲染；Restrict/Cascade/SetNull 显式渲染）；无 FK 表输出逐字节不变。`close()` 重开、崩溃恢复（未 checkpoint 中断后重开——FK 声明随 catalog 重建，无独立数据记录，S16 边界）后声明与执行面一致；`rtsql dump` → `rtsql restore` 重建后门与处置照常生效。被引用父表 `DROP TABLE` / `TRUNCATE` → `DependentObjectsExist` 点名（object + dependents）2BP01 零副作用；FK 键列 `DROP COLUMN` → 点名拒绝零副作用；删子表允许且父表不受影响、无引用残留（A7）。
- Preserve: `create_table_sql` 对无 FK/无改名表输出逐字节不变；restore 失败分类（`RestoreFailure`）与 dump 渲染顺序（表 DDL → 行数据）不变；`DROP TABLE` 无依赖时的既有行为逐字节不变（依赖臂为前置检查，空集直通）；`DROP COLUMN` 既有窄化通道零改动（FK 拒绝在窄化启动之前）。
- Forbidden: 不实现 DROP 父表的级联删除或 SET NULL 处置（依赖拒绝是唯一形态，A7）；不改 `RestoreFailure` 分类；不动 RENAME 面（Iteration 002）。
- First test: `tests/foreign_key_test.rs::fk_persists_reopen_crash_restore_and_blocks_parent_drop`（依赖 T4–T6）。RED 观察点：T6 GREEN 后、T7 实现前运行——dump 输出不含 `FOREIGN KEY`（渲染断言失败）且 `DROP TABLE p` 成功（依赖拒绝断言失败），即 RED 成立。同命令。
- GREEN condition: 渲染断言（含 ON DELETE/UPDATE 非默认子句、默认省略）全绿；重开 / 崩溃夹具 / dump→restore 往返后门与处置生效断言全绿；父表 DROP/TRUNCATE 依赖拒绝（2BP01、零副作用）与子表 DROP 无残留断言全绿；FK 键列 DROP COLUMN 拒绝断言全绿。
- Verification: 同命令退出码 0；回归批次 D/E 全绿；真实 CLI 端到端一条：`rtsql new` → 建父表子表 → 违反插入 exit 3 含 23503 → 级联删除端到端 → `rtsql schema` 渲染含 FOREIGN KEY。
- Stop when: restore 重放对 FK 渲染产生与原声明不同的命名或顺序（往返断点需要新执行依据）；或依赖拒绝与既有 DROP/TRUNCATE 行为面冲突——返回 Plan。

**Invariants**

- FK 声明唯一权威：`__tables` 行 FK 尾段；`TableMeta.foreign_keys` 只经建表通道写入（001 无 ALTER FK 面）；兼容读纪律对旧行零感知（缺段读空、损坏整节读空不拒行）。
- 检查先于写：子行 FK 门在 serialize/写前；父侧检查段先于本语句任何写；违反零副作用可重试。
- 层向纪律：PhysicalPlan 节点不携带 storage 对象（父 meta 执行器构造期解析）；`StoredForeignKey` 为纯文本结构（D4 同 `StoredCheck` 形态）。
- 错误前缀漏斗：`Execution error: ` 单层唯一（既有漏斗）；23503/2BP01 只在 `storage_error_sqlstate` 单点新增映射；`write_row_execution_error` 扩臂为五写口同面的必要例外。
- 语句边界持久：建表含 FK 走既有 DDL 语句边界持久纪律；崩溃恢复面无新增记录类型（FK 随 catalog 页）。
- M19 测试纪律：全部串行（`--test-threads=1`），单用例自带 `TempDir` 现场。
- 写闸门与 DML 根事务回滚纪律沿用：FK 门与父侧处置都在语句写闸门持有窗口与根事务包裹内。

**Acceptance**

- S8：列级/表级/自引用声明成功且随建表持久（T4）；声明矩阵各越界形态逐条计划期点名拒绝零副作用（T4）；MATCH 经解析层报错（T4 断言）。
- S9：引用存在成功；缺失 23503 点名约束与违反值零副作用；NULL 与复合部分 NULL 豁免（T5）。
- S10：UPSERT（DO NOTHING / DO UPDATE / REPLACE）、UPDATE 改 FK 列、INSERT … SELECT、CALL `write_row` 五写口同一检查语义，违反零副作用整语句回滚（T5）。
- S11：RESTRICT / NO ACTION 有引用拒绝（23503）零副作用、无引用成功、两者行为一致（T6）。
- S12：CASCADE 逐层级联（三级链 + 自引用树 + 循环安全），子行删除走与显式 DELETE 相同写路径，中途错误整语句回滚（T6）；父突变四入口（DELETE / UPDATE 改键 / REPLACE 冲突删除 / DO UPDATE 改键）同一两段机制同面处置（T6）。
- S13：SET NULL 置 NULL；子列 NOT NULL 报错整语句回滚零副作用（T6）。
- S14：父 UPDATE 四策略 + 不改键正常 + 默认 NO ACTION（T6）。
- S15：引用检查按本语句快照可见性判定，与既有唯一性预检/删除定位纪律同面，不新增锁等待（T5/T6）。
- S16：重开 / 崩溃恢复 / dump→restore 往返后声明与执行面一致；渲染含 FOREIGN KEY（T7）。
- S17：父表 DROP/TRUNCATE 依赖拒绝（2BP01）、FK 键列 DROP COLUMN 拒绝、删子表无残留（T7）。
- 映射：R5→T4，R6→T5，R7→T6，R8→T4+T7，R15（001 内面：23503/2BP01 与声明拒绝通道）→T4+T5+T6+T7；S8–S17 全覆盖。

**Verification**

- 逐 scenario 最简直接判定（真实入口——lib API `Database::open` + `execute_sql`；CLI 真二进制）：
  - S8–S17：`cargo test --test foreign_key_test -- --test-threads=1`（退出码 0；断言 SQL 文本结果与错误文案/SQLSTATE——无判定层）。崩溃夹具沿 `tests/ddl_crash_recovery_test.rs` 既有通道形态在本文件内实现；CLI 端到端沿 `#[cfg(feature = "cli")]` 模块形态。
  - 受影响回归集（串行、每批一次独立调用、`--test-threads=1`，全部 0 failed）：
    - 批 A（删除/墓碑面）：`cargo test --test constraint_enforcement_test --test full_table_dml_test --test dml_tombstone_abandon_window_test -- --test-threads=1`
    - 批 B（写口面）：`cargo test --test upsert_test --test update_index_maintenance_test --test update_expression_test --test insert_select_test --test insert_column_list_test --test subset_insert_test -- --test-threads=1`
    - 批 C（CALL write_row 面）：`cargo test --test caller_operation_test --test caller_operation_tx_test -- --test-threads=1`
    - 批 D（恢复面）：`cargo test --test ddl_crash_recovery_test --test recovery_test --test recovery_e2e_test --test recovery_replay_convergence_test -- --test-threads=1`
    - 批 E（渲染/CLI 面）：`cargo test --test cli_test --test schema_persistence_test -- --test-threads=1`
    - lib：`cargo test --lib -- --test-threads=1`
  - 真实 CLI 端到端一条（T7）：命令与直接可观察输出（exit 3 + 23503、级联后行数、schema 渲染行）按 Task Verification 记录。
- 失败含义：任一批 failed → 按批内失败目标定向排查（四个故障域：声明面 / 写口门 / 父侧处置 / 持久化），不扩大。

**Gate 2 Readiness**

PASS——Step 5 十一项审查逐项通过：无 TBD/TODO；无未批准需求裁剪（R5–R8、R15 的 001 面全映射，S8–S17 全覆盖，RTM 无 Missing）；tasks/design 一致（D4–D9/D12/D13 ↔ T4–T7，Task Definition 与 design 决议逐条对齐——D5.5 的 ADD CONSTRAINT FK 维持拒绝、D6 不建索引、D7 两段与波次、D8 存在性变体、D9 改键检测、D12 渲染省略默认、D13 映射单点均已编码进 Required behavior/Preserve/Forbidden）；Current-State Evidence 全部来自 `254a4e6` 现场代码阅读与 sqlparser 0.44 源码核实（行号在手；MATCH 词法面、`extract_all_table_names` 缺口、`write_row_execution_error` 扩臂需求、`scan_cap` 截断语义、CREATE TABLE 分支不注册表——五处实施关键点为本 Cycle 新查证）；任务执行依据完整（四 Task 含 Targets/行为边界/First test/Stop when，依赖顺序声明 → 子行门 → 父侧 → 持久化与 Iteration Map 一致）；调用者、影响范围与测试入口已定位（声明臂 → 建表通道 → 目录尾段 → open 重建闭环；五写口门挂点行号在手；父侧两段挂点与复用原语在手；`TableMeta` 字段新增的构造点义务已点名）；无无关范围（ADD COLUMN FK、RENAME 面、FK 索引、预算计费均显式排除）；Iteration Map 已在 change `tasks.md` 覆盖全部 16 任务且通过平衡审计（001 不再拆分的审计记录在案）；只读本 Cycle 即可建立先行测试并执行（全部事实在 Investigation Facts 正文，无回读要求——Starting point 引用 Iter000 Act Response 与 accepted Review 仅作验证沿用来源）；非实质未知项已入 Risks and Notes（MATCH 断言形态、自动名基准串、附加库父表文案、复用形态裁量、错误文案措辞），不迫使 Act 决定接口或错误语义（两段纪律、ON UPDATE CASCADE 过闸序、无 scan_cap、层向禁令均为已定接口语义）；验证直接证明目标行为，跨特性场景（持久化往返、restore、崩溃、CLI）走真实入口，无身份证明机制与判定层。批准来源：autopilot 按用户 goal 指令派发，Gate 2 批准随派发注入（检查标准不降低）。Persisted Evidence：none（默认省略——Act Response 承载）。

**Risks and Notes**

- **REPLACE / DO UPDATE 父突变入口的缺口闭合决策（2026-12-05 Iteration 展开期）**：design D7 只点名 DELETE 臂与 UPDATE rekey 臂；计划期补查发现 `REPLACE INTO` 冲突删除（`upsert.rs:986-1006` `delete_conflict_row`）与 UPSERT DO UPDATE 对被引用键的改写是父行删除/改键的第三、第四入口——不覆盖则 REPLACE 父表即留下悬空子引用，R6（子行值必须存在）与 R7（父行删除处置）的联合不变量在该入口破口。决定：同一两段机制覆盖全部四个父突变入口（已编码进 T6 Required behavior 与 Acceptance）。被替代方案：(a) 留洞并文档化——否，等于 FK 维护不变量带已知例外，与 R6/R7 验收边界冲突；(b) 只在 REPLACE 上拒绝 FK 引用表（能力名拒绝）——否，REPLACE 对子表/无引用父表是既有正常面，一刀切拒绝扩大面且与 A7「依赖拒绝只用于 DROP/TRUNCATE」的形态纪律不一致。此为 BDD 组合路径扫描（声明与消费的配对）在 Iteration 展开期的补扫结果，不改变 goal 范围与验收边界——R7 的处置语义本就覆盖「父行删除/改键」的所有语句入口。
- **查询内存预算不接入 FK 波次扫描**：设计风险 2 的缓解措辞以「不静默截断」为约束核心——本 Iteration 以全量物化满足（不截断、超内存按既有分配失败语义报错回滚）；`QueryBudget` 计费通道需向 DML 执行器注水，属新机制，不在本 Iteration 范围（A10「不新增机制」同向）。ewf 数据量场景（规则/条目表）全表扫描可接受是 D6 的既有裁定基础。
- **MATCH 断言形态**：sqlparser 0.44 无 FK MATCH 分支——声明用例按解析失败断言（错误形态为 parse error 而非 PlanError）；若 Act 实测发现 MATCH 被解析进 AST（版本行为出入），按 `characteristics` 同面点名拒绝处理并在 Response 记录，不返回 Plan。
- **`TableMeta` 字段新增的波及面**：编译器强制补齐全部构造点（open/建表/三个 ALTER 换入方法）；对 Iteration 000 两处换入点仅为机械字段补行，行为零变化——不算对冻结 Cycle 的改写（Cycle 文档与结论不动，代码文件由后继 Iteration 的执行依据接管）。
- **非实质裁量留给 Act**：FK 自动名基准串（建议 `<table>_<col>_fkey` / `<table>_fkey` 族，占用追加纪律不变）；附加库父表拒绝文案；子行删除/更新复用形态（共享提取 vs 子执行器装配——义务边界是不复制清理序）；`ForeignKeyViolation` / `DependentObjectsExist` 的 detail 文案措辞；测试用例组织。
- **自引用 + ON UPDATE CASCADE 边角**：改自引用键的波次在同一表内推进——RowId 去重集合是终止性保证；若 Act 发现不可终止形态（理论上仅循环外键环可达，A6 已按去重终止），按 Stop when 返回。
- 已知不阻塞边界：restore 重放 FK DDL 的解析依赖 sqlparser 表级 FK 语法（已核实 `parse_referential_action` 在场）；`DependentObjectsExist` 的 dependents 渲染含表名清单（同 PG 习惯，措辞 Act 裁量）。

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
