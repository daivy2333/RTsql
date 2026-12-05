# Iteration 000 / Cycle 000: CHECK 约束增删（ADD CONSTRAINT / DROP CONSTRAINT）

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T1, T2, T3
- Inherited scope: MS65 Scope 全部边界（proposal「明确不做」）；MS63 声明式 CHECK 全部既有行为；MS66 键编码语义；ALTER 族 in-tx 拒绝与直包臂时序。
- Excluded scope: FK（Iteration 001）、RENAME（002）、ADD COLUMN 带约束（003）、差分白名单与全量收口（004）。

**Objective**

`ALTER TABLE … ADD CONSTRAINT <名> CHECK (<expr>)` 与 `ALTER TABLE … DROP CONSTRAINT <名>` 经真实 SQL 入口可用：存量行校验（不满足报错且表不变）、错误面与建表期同族、语句边界持久、关闭重开保持、`schema`/`dump` 渲染、`restore` 重建生效；经 `ADD CONSTRAINT` 加入的约束在五写口的行为与建表期约束无差别。

**Investigation Facts**

- Starting point: 变更前基点 `master` `8de9e69`（本 change 分支同一提交检出，工作区干净）。当前 `ALTER TABLE` 是单操作白名单：`ADD CONSTRAINT` / `DROP CONSTRAINT` / `RENAME` 全部落计划期拒绝臂，语句失败文案 `ALTER TABLE ADD CONSTRAINT (first version supports ADD COLUMN / DROP COLUMN only)` 形态、零副作用。CHECK 机制全链已交付（MS63）：目录尾段持久、五写口执行、ADD COLUMN 带 CHECK 存量行校验、DROP COLUMN 连带删约束。变更前验证结论（沿用，未重跑）：MS66 收尾全量 18 批 0 failed（对 193 个测试文件 + lib/bins，master `4e82aaf` 之后 `8de9e69` 仅改 `.agents` 文档，测试面未变化——来源：MS66 milestone Status 与主仓库 master HEAD 提交说明）。
- Current-State Evidence（全部经本 Cycle 计划期代码阅读确认，行号为 `8de9e69` 现场）：
  - 计划臂：`PlanBuilder::build_alter_table`（`src/parser/planner/ddl_dml.rs:1695-2022`）——IF EXISTS / ONLY / 多操作三点名拒绝（`:1710-1724`）；表存在性经 builder 注册通道（`:1733-1737`，直呼构造防御臂）；AddColumn 臂 `:1740-1919`（约束声明矩阵 `:1771-1805`、容量预检 `:1831-1859`、CHECK 编译趟 `:1882-1911`）；DropColumn 臂 `:1921-2008`（存活 CHECK 清单 `:1956-2001`）；其余操作拒绝臂 `:2010-2015`（能力名 `alter_operation_name` `:2690-2722`）。
  - AST 形态（sqlparser 0.44）：`AlterTableOperation::AddConstraint(TableConstraint)`（`TableConstraint::Check { name: Option<Ident>, expr: Box<Expr> }`）；`AlterTableOperation::DropConstraint { if_exists: bool, name: Ident, cascade: bool }`。
  - 命名与重名：`allocate_check_name`（`ddl_dml.rs:36-50`，占用追加 `_2`/`_3`）；建表期具名重名拒绝 `PlanError::InvalidConstraint("duplicate CHECK constraint name '{user}' on table '{table_name}'")`（`:1553-1557`）；ADD COLUMN 臂的 `taken_names` 种子取 builder 通道 `self.table_checks`（`:1762-1766`）——`register_table_schema` 注入 `builder.set_table_checks(key, table_meta.checks.clone())`（`src/pipeline.rs:4741`）。
  - 编译单元：`PlanBuilder::compile_check(&table_name, &[(列名, ColumnType)], &name, &expr_text)`（`src/parser/planner/check.rs:43-77`）——四类语法域拒绝 + 未知列 42703 + 损坏文本 `CheckConstraintBroken` 0A000；`parse_only_check_column_names` 降级通道（DROP 臂先例 `:1988-1995`）。
  - 执行器：`AlterTableExecutor`（`src/executor/alter_table.rs`）——AddColumn 臂的存量行校验先例 `:85-113`（`DataScanExecutor::new(old_meta, buffer_pool, None, None, None, Some(transaction_manager))` 语句快照扫描 + `InsertExecutor::evaluate_check_gate(compiled_checks, &full_row, table_name, &wide_columns)`，违反值渲染含新宽列位；校验在写任何目录页之前）；ADD 加列走 spawn + oneshot 任务形态 `:116-144`（语句 future 丢弃不取消目录写任务）。DropColumn 臂 `:146-239`（隐式事务——本 Cycle 的 DROP CONSTRAINT **不需要**隐式事务，见 T2）。
  - 目录与持久化通道：`TableManager::alter_add_column`（`src/storage/data/table_manager.rs:1628-1799`）——catalog-first + 失败补偿 + 提交点纪律的完整先例（约束节更新失败补偿 `:1693-1713`：`update_table_checks` 部分生效时先恢复旧清单再回退列数与列行）；`Catalog::update_table_checks(table, checks)`（`src/storage/catalog.rs:896+`，`update_field_in_chain` 变长跨页更新——本 Cycle 直接复用，无需新 catalog 方法）；`TableMeta.checks`（`table_manager.rs:613`）。
  - 写口生效通道：INSERT / UPSERT / UPDATE / INSERT … SELECT / `write_row` 的 CHECK 门在计划期从 `TableMeta.checks` 经 `compile_table_checks` 装配（`check.rs:91-130`；pipeline `:3151-3163` INSERT SELECT 臂、INSERT/UPSERT/UPDATE 建计划时同源）——`TableMeta.checks` 换入后写口自动生效，无需改写口代码。
  - 渲染：`create_table_sql` / `render_table_body`（`src/dump_restore.rs:235-332`）——CHECK 约束按声明序渲染 `CONSTRAINT "<name>" CHECK (<expr 原文>)`（`:324-330`）；`rtsql schema` / `dump` / `.schema` 同一单源；restore 重放走建表具名表级提取臂（`ddl_dml.rs:1528-1571`）重建。
  - 失效与拒绝：ALTER 直包臂执行后 `bump_schema_version`（`src/pipeline.rs:563-571`，成功与失败都清）；显式事务内 `PhysicalPlan::AlterTable` 执行期 0A000（`pipeline.rs:1667-1671` 附近）。
  - 错误面：`StorageError::CheckViolation { table, constraint, detail }` → 23514（`storage_error_sqlstate` 单点 `pipeline.rs:2168-2174`）；`PlanError::InvalidConstraint` / `UnsupportedStatement` / `UnsupportedConstraint` 通道既有。
- Code and Critical Path: 计划臂（`ddl_dml.rs::build_alter_table`）→ `AlterTableOp` 新变体（`src/executor/plan.rs:648-682`）→ `AlterTableExecutor` 新臂（`alter_table.rs`）→ `TableManager` 两个新方法（`table_manager.rs`，镜像 `alter_add_column` 的 catalog-first + 补偿骨架）→ `Catalog::update_table_checks`（复用）→ `TableMeta` 换入（`TableManager.tables: RwLock<HashMap<String, Arc<TableMeta>>>`）→ 写口门（不改）与渲染（不改）。状态所有权：目录约束节唯一权威在 `__tables` 行尾段；`TableMeta.checks` 是其内存投影；CHECK 无索引承载、无数据页改动。

**Implementation Guidance**

- `AlterTableOp::AddCheck` 携带双清单（`StoredCheck` 文本 + `CompiledCheck` 编译产物）——AddColumn 的 `checks`/`compiled_checks` 双字段形态同型；`DropConstraint` 只携带名字（无编译产物，与 DropColumn 的 `surviving_checks` 纯文本形态同理由）。
- ADD CONSTRAINT 的存量行校验**直接在本语句执行器内联执行**（先例 `alter_table.rs:85-113` 形态），不走 spawn 任务——校验失败必须发生在任何目录写之前；目录写段是否入 spawn 任务由 Act 按先例骨架裁量（AddColumn 入 spawn 的动机是长目录写不随语句丢弃取消；ADD CONSTRAINT 的目录写只有一次 `update_table_checks`，两种形态都可接受，行为语义不变）。
- 顺序纪律（Task 内不变量）：编译拒绝（计划期）→ 存量行校验（执行器、先于任何写）→ catalog 约束节更新（catalog-first、失败补偿恢复旧清单）→ TableMeta 换入。
- `taken_names` 种子必须来自 builder 通道既有约束清单（`self.table_checks`）——保证 ALTER 期新约束名与建表期/此前 ALTER 期加入的全部约束消歧。

**Task Definitions**

### T1: ADD CONSTRAINT … CHECK 计划臂与执行器可用

- Requirement/Scenario: R1（S1–S4）、R3/R4（S7 的写口与持久半面）、R15（S3/S4 错误面）
- Depends on: None
- Targets: `src/parser/planner/ddl_dml.rs::build_alter_table`（新 `AddConstraint` 匹配臂）；`src/executor/plan.rs::AlterTableOp`（新 `AddCheck` 变体）；`src/executor/alter_table.rs::AlterTableExecutor::next`（新臂）；`src/storage/data/table_manager.rs`（新方法 `alter_add_check` 形态——命名可等价，职责 = catalog-first 约束节追加 + 补偿 + TableMeta 换入）
- Current behavior: `ALTER TABLE <t> ADD CONSTRAINT … CHECK (…)` 在计划期被拒（`ALTER TABLE ADD CONSTRAINT (first version supports ADD COLUMN / DROP COLUMN only)`），零副作用。
- Required behavior: 具名/未具名 CHECK 约束可加入——未具名自动名 `<table>_check`（占用追加 `_2`）；具名与既有约束重名 → `InvalidConstraint` 点名（建表期同文案族）计划期拒绝；表达式按当前列清单编译（四类语法域拒绝 / 未知列 42703 / 损坏文本 0A000，计划期零副作用）；存量行校验（快照扫描逐行求值新约束，`True`/`Unknown` 满足、`False` 与求值失败 23514 点名约束与违反值，空表直通，校验先于任何写）；通过后目录约束节追加（声明序尾部）+ `TableMeta.checks` 换入；此后五写口对该约束即时生效；`AddConstraint` 携带非 CHECK 的 `TableConstraint`（Unique/ForeignKey/Index/FulltextOrSpatial/PrimaryKey 形态）→ `UnsupportedConstraint` 能力名点名拒绝零副作用。
- Preserve: 单操作白名单纪律（多操作 / IF EXISTS / ONLY 拒绝不变）；显式事务内 0A000 拒绝；`bump_schema_version` 经直包臂既有调用（本任务不新增失效点）；无 CHECK 表的字节面不变（`update_table_checks` 仅在约束变更时调用）；既有 AddColumn/DropColumn 两臂行为逐字节不变；写口门与 CHECK 编译单元本体不改。
- Forbidden: 不动 FK/RENAME 相关任何代码（后续 Iteration）；不修改 `evaluate_check_gate` / `compile_check` 签名与语义；不引入新 SQLSTATE 映射（R15 的 23514/23503 映射点只在 FK Iteration 触碰）；不给 ADD CONSTRAINT 加 IF NOT EXISTS 等修饰（sqlparser 该形态无此修饰面，若出现走 UnsupportedConstraint 通道）。
- First test: 新建 `tests/alter_constraint_evolution_test.rs::alter_add_check_validates_existing_rows_and_enforces_writes`（lib API 真实入口 `Database::open` → execute SQL）。测试主断言为成功路径与执行面（加约束成功、违反写 23514、满足写通过）。RED 观察点：改前运行该测试——ADD CONSTRAINT 语句在计划期被拒，`execute` 返回错误，测试失败于「加约束成功」断言，即 RED 成立。命令：`cargo test --test alter_constraint_evolution_test -- --test-threads=1`。
- GREEN condition: 成功路径断言全绿（加约束成功、违反写 23514、满足写通过、`SELECT` 确认 schema 与数据在失败路径零变化）；同文件 S2–S4 断言（存量违反零副作用、重名拒绝、四类编译拒绝）全绿。
- Verification: `cargo test --test alter_constraint_evolution_test -- --test-threads=1` 退出码 0；受影响回归集批次（见 Cycle Verification 表）串行全绿；真实 CLI 端到端一条：`rtsql new` → 建表插数 → `rtsql <db> "ALTER TABLE t ADD CONSTRAINT c1 CHECK (v > 0)"` → 违反 INSERT 报错含 23514 → `rtsql schema <db>` 渲染含 `CONSTRAINT "c1" CHECK`。
- Stop when: `update_table_checks` 通道无法承载追加（变长更新返回结构性错误）；存量行校验在空表或全满足表上误报；TableMeta 换入后写口未拾取新约束（编译通道断裂）——三者任一出现即执行依据失效，返回 Plan。

### T2: DROP CONSTRAINT 计划臂与执行器可用

- Requirement/Scenario: R2（S5、S6）、R4、R15
- Depends on: T1（同一 `AlterTableOp` 扩展与同文件臂；`DropConstraint` 的目录移除通道以 T1 的追加通道先行为前提）
- Targets: `src/parser/planner/ddl_dml.rs::build_alter_table`（新 `DropConstraint` 匹配臂）；`src/executor/plan.rs::AlterTableOp`（新 `DropConstraint { name }` 变体）；`src/executor/alter_table.rs`（新臂）；`src/storage/data/table_manager.rs`（新方法——catalog-first 约束节移除 + 补偿 + TableMeta 换入）
- Current behavior: `ALTER TABLE <t> DROP CONSTRAINT <名>` 计划期被拒，零副作用。
- Required behavior: 按名精确移除一条 CHECK 约束——名字不在该表约束清单 → `InvalidConstraint` 点名拒绝零副作用；存在 → 目录约束节移除（其余约束保留、声明序不变）+ `TableMeta.checks` 换入；此后写口不再执行该约束、其余约束照常；零数据面改动（无行重写、无索引改动、无隐式事务）；`DROP CONSTRAINT IF EXISTS` → `UnsupportedStatement` 点名拒绝（A12，与 ALTER 既有修饰面诚实化纪律一致）；`DROP CONSTRAINT … CASCADE` → `UnsupportedStatement` 点名拒绝（DropColumn CASCADE 同面纪律）。
- Preserve: 同 T1 的 Preserve 全项；`schema`/`dump` 渲染在移除后不再含该约束、仍含其余约束（渲染段声明序单源，无需改渲染代码——验证面）；DROP COLUMN 的连带删约束通道不受影响（两通道都只是约束清单维护，共存）。
- Forbidden: 同 T1；不实现 IF EXISTS 放开；不给 DROP CONSTRAINT 附加查找语义（不按表达式文本匹配，只按名）。
- First test: `tests/alter_constraint_evolution_test.rs::alter_drop_constraint_removes_and_names_missing`。测试主断言为「删除成功 + 目标约束失效 + 其余约束保留」。RED 观察点：改前运行——DROP CONSTRAINT 在计划期被拒，测试失败于「删除成功」断言，即 RED 成立。同命令。
- GREEN condition: 删除成功 + 后续写不再被拒 + 其余约束仍拒 + 重名不存在拒绝零副作用 + IF EXISTS/CASCADE 修饰拒绝，断言全绿。
- Verification: 同 T1 命令与回归集；真实 CLI 端到端一条：删除 S1 加入的 `c1` → 违反 INSERT 通过 → `rtsql schema` 渲染不含 `c1`。
- Stop when: 移除后 `TableMeta.checks` 与目录节不一致（换入通道断裂）；或移除影响非目标约束——任一出现返回 Plan。

### T3: 建表期等价性与持久化往返闭合

- Requirement/Scenario: R3、R4（S7、S1 的持久半面）
- Depends on: T1、T2
- Targets: 验证任务——主承载面为 `src/dump_restore.rs::render_table_body`（已渲染 CHECK，` :324-330`，预期零改动）、restore 计划臂（`ddl_dml.rs:1528-1571` 建表具名提取臂，预期零改动）、写口编译通道（`compile_table_checks`，预期零改动）；若验证发现断点（如 ADD CONSTRAINT 加入的约束经 dump → restore 后丢失或重名冲突），修复落点按断点归属（渲染 / restore / 换入通道）最小修复
- Current behavior: 建表期约束的渲染、restore 重建、写口执行全链已交付（MS63）；ADD CONSTRAINT 加入的约束尚不存在（T1 前不可验证）。
- Required behavior: 经 `ADD CONSTRAINT` 加入的约束与建表期约束在以下各面无差别——五写口执行（违反 23514 零副作用）、`close()` 重开保持、`rtsql schema`/`dump` 渲染 `CONSTRAINT "名" CHECK (原文)`、`rtsql restore` 重建后同样生效、渲染 → restore 幂等（二次 dump 文本稳定）；经 `DROP CONSTRAINT` 移除后各面同步消失。
- Preserve: 无 CHECK 表与建表期约束表的 `create_table_sql` 输出逐字节不变；restore 空库前置与逐条 auto-commit 语义不变。
- Forbidden: 不改 restore 失败分类（`RestoreFailure`）；不改 dump 渲染顺序（表 DDL → 行数据）。
- First test: `tests/alter_constraint_evolution_test.rs::added_check_matches_table_level_check_across_writes_dump_restore`。测试主断言为「ADD CONSTRAINT 加入的约束与建表期对照约束在写口/重开/渲染/restore 往返逐项等价」。RED 观察点：T1/T2 前运行——ADD CONSTRAINT 语句在计划期被拒，测试失败于第一个 ALTER 断言，即 RED 成立（建表期对照半面是既有基线，RED 由 ALTER 半面承担）。同命令。
- GREEN condition: 建表期对照与 ADD CONSTRAINT 对照两组断言（写口违反、重开、schema 渲染、dump → restore 往返、二次 dump 幂等）逐项相等，全绿。
- Verification: 同 T1 命令与回归集；CLI 真二进制往返：`rtsql dump` 输出重定向文件 → `rtsql restore` 进新库 → 重放违反写断言 23514。
- Stop when: restore 重放对 ADD CONSTRAINT 约束产生与建表期不同的命名或顺序（渲染/恢复面断点需要新的执行依据）——返回 Plan。

**Invariants**

- 目录约束节唯一权威：`__tables` 行尾段；`TableMeta.checks` 只经 catalog-first 写成功后换入；任何失败路径目录面与内存面同时保持旧值（补偿先例 `alter_add_column` `:1693-1713`）。
- 语句边界持久纪律：ADD/DROP CONSTRAINT 成功后即持久候选（buffer pool 页变更 + 既有 checkpoint 通道），关闭重开可见；失败零副作用可重试。
- 单操作白名单 + 修饰面诚实化 + in-tx 0A000 三条 ALTER 族纪律对全部新臂成立。
- 错误前缀漏斗纪律：`Execution error: ` 单层唯一赋予（既有漏斗，不新增前缀点）。
- M19 测试纪律：全部测试串行（`--test-threads=1`），单用例自带 `TempDir` 现场。

**Acceptance**

- S1：非空表加具名/自动名 CHECK 成功，违反写被拒（23514 点名约束与违反值）、满足写通过（T1）。
- S2：存量行违反 → 23514 报错零副作用（schema 与数据双零变化）；空表直通（T1）。
- S3：重名 → `InvalidConstraint` 计划期拒绝零副作用（T1）。
- S4：子查询/NOW/占位符/外表限定列/未知列 → 逐条计划期拒绝（T1，编译单元既有面）。
- S5：按名删除成功，目标约束失效、其余约束保留（T2）。
- S6：不存在 → 点名拒绝零副作用；IF EXISTS / CASCADE 修饰拒绝（T2）。
- S7：ADD CONSTRAINT 加入的约束经关闭重开、`schema`/`dump` 渲染、`restore` 重建后与建表期约束行为无差别；移除后各面同步消失（T3）。
- 映射：R1→T1，R2→T2，R3→T1+T3，R4→T1+T2+T3，R15（000 内半面：23514 与 InvalidConstraint 通道）→T1+T2；S1–S7 全覆盖，S8–S28 属后继 Iteration。

**Verification**

- 逐 scenario 最简直接判定（真实入口——lib API `Database::open` + `execute`；CLI 真二进制）：
  - S1–S6：`cargo test --test alter_constraint_evolution_test -- --test-threads=1`（退出码 0，断言 SQL 文本结果与错误文案/SQLSTATE——无判定层）。
  - S7：同文件往返用例 + CLI 真二进制往返（`rtsql dump` 重定向 → `rtsql restore` → 重放违反写）。
  - 受影响回归集（串行、每批一次独立调用、`--test-threads=1`）：`cargo test --test alter_table_test --test ddl_layout_publication_test -- --test-threads=1`；`cargo test --test constraint_enforcement_test --test schema_persistence_test -- --test-threads=1`；`cargo test --test cli_test --test legacy_compat_test -- --test-threads=1`。三批各自 0 failed。
  - 真实 CLI 端到端两条（T1、T2 各一）：命令与直接可观察输出（报错文案含 SQLSTATE、schema 渲染行）按 Task Verification 记录。
- 失败含义：任一批 failed → 按批内失败目标定向排查（Diagnostic boundary），不扩大。

**Gate 2 Readiness**

PASS——Step 5 十一项审查逐项通过（无 TBD/TODO；无未批准裁剪——R1–R16 全映射；tasks/design 一致（D1/D2/D3 ↔ T1/T2）；Current-State Evidence 全部来自 `8de9e69` 现场代码阅读（行号在手，未发现失效）；任务执行依据完整（三 Task 含 Targets/行为边界/First test/Stop when）；调用者、影响范围与测试入口已定位（计划臂→执行器→TableManager→catalog 通道闭环，写口与渲染零改动由结构承载）；无无关范围；Iteration Map 覆盖全部 15 个任务且通过平衡审计、收尾分级明确（000–003 默认档、004 全量档）；只读本 Cycle 即可建立先行测试并执行（无需回读 Explorer/Analysis——本 change 无前置 Explorer，全部事实在 Investigation Facts 正文）；非实质未知项已入 Risks and Notes（spawn 形态裁量、错误文案细节措辞），不迫使 Act 决定接口或错误语义；验证直接证明目标行为、跨特性场景（持久化往返、restore）走真实入口，无身份证明机制与判定层）。批准来源：autopilot 按用户 goal 指令派发，Gate 2 批准随派发注入（检查标准不降低）。Persisted Evidence：none（默认省略——Act Response 承载）。

**Risks and Notes**

- `update_table_checks` 对「无 CHECK 表首次追加」的变长更新路径：尾段从无到有（`update_field_in_chain` 追加形态）——该路径已被 MS63 建表期写入覆盖过（建表即带约束的表），ALTER 期首追加属同一编码函数的不同调用形态；若首追加出现容量或布局问题，先例补偿臂（`checks_changed` 分支）已具备恢复面。
- 存量行校验的窄化窗口：表在途窄化时 `DataScan` 经 `ensure_readable` 明确拒绝（先例行为）——ADD CONSTRAINT 沿用，不新增等待机制。
- 非实质裁量留给 Act：执行器目录写段是否入 spawn 任务（Guidance 已定两可）；自动名基准串与建表期 `<table>_check` 的统一（按 T1 Required behavior 文案为准）；测试文件内用例组织。
- 已知不阻塞边界：`AddConstraint` 携带 `TableConstraint::PrimaryKey` 形态（sqlparser 有此变体）也走 `UnsupportedConstraint` 能力名拒绝——与「ADD CONSTRAINT 限 CHECK」Non-goal 一致。

## Act Response

- Status: reported

### 实际改动

- `src/executor/plan.rs`（纯追加）：`AlterTableOp` 新增 `AddCheck { checks: Vec<StoredCheck>, compiled_checks: Vec<CompiledCheck> }`（T1，双清单同型 AddColumn）与 `DropConstraint { name: String }`（T2，纯按名无编译产物）两变体。
- `src/parser/planner/ddl_dml.rs`（纯追加）：`build_alter_table` 新增两匹配臂——`AddConstraint`：`TableConstraint::Check` 提取（`taken_names` 种子取 builder 通道 `self.table_checks`；具名重名 → `InvalidConstraint("duplicate CHECK constraint name '<名>' on table '<表>'")` 建表期同文案族；未具名 `allocate_check_name("<table>_check")` 占用追加 `_2`；按当前列清单 + `self.table_column_types` 注入类型经 `compile_check` 计划期编译趟，语法域四类/未知列 42703/损坏文本 0A000 零副作用），非 CHECK 形态（Unique/PrimaryKey/ForeignKey/Index/FulltextOrSpatial）→ `UnsupportedConstraint` 能力名点名拒绝；`DropConstraint`：`IF EXISTS` / `CASCADE` → `UnsupportedStatement` 点名拒绝（A12），未知名 → `InvalidConstraint("CHECK constraint '<名>' not found on table '<表>'")` 计划期拒绝零副作用（文案措辞为 Risks and Notes 预留的 Act 裁量）。
- `src/executor/alter_table.rs`（纯追加）：两执行臂——`AddCheck`：存量行校验内联先于任何写（`DataScanExecutor` 语句快照逐行 + `InsertExecutor::evaluate_check_gate`，AddColumn 先例 `:85-113` 同型；窄化在途经 `ensure_readable` 拒绝）→ 目录写段 spawn + oneshot 调 `alter_add_check`；`DropConstraint`：spawn + oneshot 调 `alter_drop_check`（零数据面）。ADD/DROP COLUMN 既有两臂逐字节未动（终态 diff 该文件零删除行）。
- `src/storage/data/table_manager.rs`（纯追加）：新方法 `alter_add_check` / `alter_drop_check`——`alter_add_column` 骨架同型：窄化等待 → `tables` 写锁 + `add_column_must_wait` 重查 → `Catalog::update_table_checks` catalog-first（失败补偿恢复旧清单，缓冲池页变更无存储 IO；接收端已关闭回退不换入）→ `TableMeta` 整体克隆仅替换 `checks` 换入（列布局/键/索引/narrowing 逐字段保持）。无新 catalog 方法。
- `src/executor/plan_format.rs`（纯追加）：EXPLAIN 渲染两新臂（穷尽匹配编译所需，见偏差 1）。
- `tests/alter_constraint_evolution_test.rs`（新建）：lib 用例三条（T1 `alter_add_check_validates_existing_rows_and_enforces_writes`、T2 `alter_drop_constraint_removes_and_names_missing`、T3 `added_check_matches_table_level_check_across_writes_dump_restore`）+ CLI 真二进制用例三条（`#[cfg(feature = "cli")]` 模块：T1/T2 端到端各一 + S7 dump→restore 往返）。

### 与计划的偏差

1. `plan_format.rs` 渲染臂：计划 Targets 未列该文件（Investigation Facts 未含）；新枚举变体的穷尽 match 编译所需，EXPLAIN 渲染形态属非实质，在执行依据范围内处理。
2. T3 First test 的 RED 观察点定义在「T1/T2 前运行」——act 按 task 顺序执行，T3 用例创建时 T1/T2 已 GREEN，计划形态的 RED 不可复现；等价 RED 已由 T1/T2 先行测试在同一 ALTER 计划期拒绝断言上真实观察到（T1 RED：`ALTER TABLE emp ADD CONSTRAINT adult CHECK (age >= 18)` 计划期拒绝；T2 RED：`ALTER TABLE p DROP CONSTRAINT tight` 计划期拒绝）。T3 用例首跑 3 failed 均为用例自身缺陷（见偏差 5），产品面（渲染/restore/写口）未发现断点，T3 零产品改动——与 Plan「预期零改动」一致。
3. change `tasks.md` RTM R4 行 First test 名为 `check_constraints_persist_across_reopen_and_crash`，与 Cycle Task Definition T3 用例名不同；R4 持久保持半面（重开/渲染/restore/移除后消失）由 T3 用例完整承载。用例命名差异属非实质，RTM 为计划产物 Act 未动。
4. design D1 草图 `AddCheck { name, expr, compiled }` 标量形态，实现为双清单 `AddCheck { checks, compiled_checks }`——按 Plan Context Implementation Guidance（双清单同型 AddColumn）执行，执行依据优先于设计草图措辞。
5. 实施中修复的两处均为本 Cycle 新建用例自身缺陷（非产品缺陷）：T3 用例在 restore 后先插入 `(5,9)` 再取二次 dump 导致幂等断言误报（改为 restore 后立即 dump）；两条 CLI 用例缺 `rtsql new` 前置（one-shot SQL 不隐式建库——CLI 报 `database 'app' does not exist; create it first`）。

### 阻塞交接

None。

### 阻塞恢复

None。

### 自检

- Gate 3 每 task GREEN 后执行；Gate 4 按「验证」节逐项满足后标记完成。T1/T2/T3 全部完成。
- 实施自纠一处：T1 编辑曾把 AddColumn 臂既有 match 尾三行意外重排缩进（行为无关），全量 diff Review 发现后恢复为与基点逐字节一致；终态 diff 全部为纯追加（401 insertions / 0 deletions），ADD/DROP COLUMN 既有臂字节面不变。
- 遗留 Minor（不阻塞，交 Plan Review 终审）：
  1. 兜底拒绝文案 `first version supports ADD COLUMN / DROP COLUMN only`（`alter_operation_name` 兜底臂）对 RENAME 等其余操作已事实过时（现支持三种操作）；本轮 Preserve 纪律未动，Iteration 002 RENAME 落在该臂时自然修订。
  2. `alter_operation_name` 中 `AddConstraint` / `DropConstraint` 两臂因新匹配臂接管而语义性不可达（编译与警告面无影响）；按不蔓延纪律未清理。
- 不变量逐项核对：单操作白名单（多操作/IF EXISTS/ONLY 拒绝在 op 分派前，未动）；修饰面诚实化（DROP CONSTRAINT IF EXISTS/CASCADE 点名拒绝）；in-tx 0A000（pipeline 既有拒绝点未动）；`bump_schema_version` 走 ALTER 直包臂既有调用点；无 CHECK 表字节面不变（`update_table_checks` 仅在约束变更语句触发）；`evaluate_check_gate`/`compile_check` 签名与语义未动；无新增 SQLSTATE 映射（23514/42703/0A000 均走既有单点）；错误前缀漏斗未新增前缀点；顺序纪律（编译拒绝→存量行校验→catalog 更新→TableMeta 换入）在两臂成立。

### 验证

（全部串行 `--test-threads=1`；完成声明基于以下真实运行）

- 先行测试 RED（T1）：`cargo test --test alter_constraint_evolution_test -- --test-threads=1` → 1 failed，失败点 `ALTER TABLE emp ADD CONSTRAINT adult CHECK (age >= 18)` → `Plan error: Unsupported statement type: ALTER TABLE ADD CONSTRAINT (first version supports ADD COLUMN / DROP COLUMN only)`——与 Plan Context 预测的 RED 形态逐字一致。实现后同命令 1 passed（GREEN）。
- 先行测试 RED（T2）：同命令 → `alter_drop_constraint_removes_and_names_missing` 1 failed，失败点 `ALTER TABLE p DROP CONSTRAINT tight` 计划期拒绝；T1 用例保持 ok。实现后同命令 2 passed（GREEN）。
- T3：同命令首跑 3 failed（两处用例自身缺陷，偏差 5），修复后 6 passed（3 lib + 3 CLI），0 failed。
- 受影响回归集三批 + lib（每批一次独立串行调用，全部 0 failed）：
  - `cargo test --test alter_table_test --test ddl_layout_publication_test -- --test-threads=1` → alter_table_test 22 passed；ddl_layout_publication_test 18 passed。
  - `cargo test --test constraint_enforcement_test --test schema_persistence_test -- --test-threads=1` → constraint_enforcement_test 28 passed；schema_persistence_test 10 passed。
  - `cargo test --test cli_test --test legacy_compat_test -- --test-threads=1` → cli_test 162 passed（2 ignored）；legacy_compat_test 16 passed。
  - `cargo test --lib -- --test-threads=1` → 612 passed（1 ignored）。
- 缩进修正后的定向审计（终态重跑）：`cargo test --test alter_constraint_evolution_test --test alter_table_test -- --test-threads=1` → 6 passed / 22 passed。其余批次覆盖的代码路径在缩进修正后未变化（`alter_table.rs` 终态 diff 零删除行、既有两臂与基点逐字节一致），覆盖范围未变化，既有结论沿用。
- CLI 真二进制端到端（进入上述 6 用例真实运行）：ADD CONSTRAINT → 违反 INSERT exit 3 且 stderr 含 `23514` 与 `c1` → `rtsql schema` 渲染含 `CONSTRAINT "c1" CHECK (v > 0)`；DROP CONSTRAINT → 此前违反 INSERT exit 0 → `rtsql schema` 不含 `c1`；`rtsql dump` → `rtsql restore` 进新库 → 重放违反写 exit 3 含 `23514` 与 `c1`。S7 的 close 重开/渲染/restore 等价与二次 dump 幂等由 lib 用例 T3 断言。

### Persisted Evidence

none（默认省略——Plan Context 未设 required，本 Cycle 无白名单情形；全部验证记录由本 Response 承载）。

### Experience Candidates

None（实施中无 change 范围外的实质缺陷发现；无新的已验证、可重复或高风险操作路径）。

### 未解决问题

- RTM R4 行 First test 命名与实际 T3 用例不一致（偏差 3）——建议 Plan Review 时由 Plan 同步 RTM 措辞（计划产物，Act 未动）。
- Minor 两项见「自检」（兜底文案过时、`alter_operation_name` 死臂）——均不阻塞 Acceptance，留 Plan Review 裁量。

## Plan Review

- Review Result: accepted

**Findings**

独立阅读增量 `efd4d30..254a4e6`（纯追加 401 行 + 测试 566 行 + Cycle 文档；唯一删除行为本文件 Act Response 的占位行）与上下文代码，Act Response 声明与代码逐项一致。偏差分类（全部非阻塞）：

1. plan_format.rs 渲染臂未入 Investigation Facts/Targets——**Plan 遗漏**（未预见新枚举变体的穷尽 match 编译要求）。非实质：EXPLAIN 渲染形态属非实质实现选择，Act 在执行依据范围内处理，行为无影响。
2. T3 First test 的 RED 观察点按「T1/T2 前运行」定义——**Plan 遗漏**（未考虑 task 顺序使该形态不可复现）。等价 RED 已由 T1/T2 先行测试在同一 ALTER 计划期拒绝断言上真实观察到（TDD 铁律对每次产品变更均有先行 RED 满足；T3 零产品改动，其用例断言首跑失败由用例自身缺陷承担，见 5）。
3. RTM R4 行 First test 名 `check_constraints_persist_across_reopen_and_crash` 与实际用例不符——**Plan 错误**（RTM 单元命名了未建成的用例名；R4 持久半面实际由 T3 用例完整承载）。已由 Plan 同步 RTM 单元为实际用例名（tasks.md，本 Review 提交内）。
4. design D1 草图 `AddCheck { name, expr, compiled }` 标量形态与实现双清单不符——**Plan 错误**（草图措辞；Plan Context Implementation Guidance 的双清单形态为权威执行依据且已正确执行）。已由 Plan 同步 D1 措辞为已实现形态（design.md，本 Review 提交内）。
5. 两处测试自身缺陷修复（restore 后立即取二次 dump；CLI 用例补 `rtsql new` 前置）——**诚实自纠核实通过**：读 T3 用例确认二次 dump 在 restore 后、任何写入前取得（幂等断言语义保持完整——restore 重建的库 dump 必须与源 dump 逐字节一致）；两条 CLI 用例均有 `rtsql new` 前置且断言 exit 0。两处均为用例缺陷而非产品缺陷的判断与代码现场吻合。

非阻塞 Minor finding（不创建修复，记录留档）：

- M1：兜底拒绝文案 `first version supports ADD COLUMN / DROP COLUMN only` 对 RENAME 等其余操作事实过时。裁定：留待 Iteration 002——T8 把 RENAME 落在该臂，文案自然修订；本 Cycle Preserve 纪律（既有臂逐字节不变）正确地未动它。
- M2：`alter_operation_name` 的 `AddConstraint`/`DropConstraint` 两臂因新匹配臂接管而语义不可达。裁定：同 M1 留待 Iteration 002 同区修订；非本次改动产生的孤儿（函数仍被兜底臂消费，仅两臂失去调用路径），不触发 Surgical Changes 清理义务。
- M3（Review 独立观察）：T1 用例断言 23514 与约束名点名，未断言违反值文本——违反值渲染由 MS63 `evaluate_check_gate` 既有通道承载（本 Cycle 零改动），且 `constraint_enforcement_test` 回归批（28 passed）持续覆盖该渲染面。不构成 Acceptance 缺口。

重点核对结论（全部通过）：

- **存量行校验先于任何写**：AddCheck 臂内联 `DataScanExecutor`（语句快照，经 `transaction_manager` 注入）+ `evaluate_check_gate` 逐行求值完成后才 spawn 目录写任务；签名与调用序核对一致（`insert.rs:356` 四参形态，AddCheck 无新列不补位——与 AddColumn 先例唯一实质差异即此处，正确）；窄化在途由 `ensure_readable` 拒绝（先例行为，Plan Risks 预告）。
- **catalog-first 失败补偿与窄化等待**：`alter_add_check`/`alter_drop_check` 与 `alter_add_column` 骨架逐段同型——锁外窄化等待 → `tables` 写锁 → `add_column_must_wait` 重查循环 → `update_table_checks` 失败补偿恢复旧清单（保留原始错误）→ `outcome.is_closed()` 回退不换入 → 全字段保持仅换 `checks`（narrowing 令牌与自增计数器共享同一状态单元同型）。纯约束节变更无列行/列数提交点，单目录写无排序窗口——与先例的提交点纪律不冲突（先例提交点为列布局专用）。
- **错误面**：具名重名文案与建表期 `:1553-1557` 逐字同型；未具名 `allocate_check_name` 与建表期共用；未知名拒绝文案为 Plan 预留的 Act 裁量（建表期无对应形态，无「同文案」基准）；`taken_names` 种子取 builder 通道 `table_checks`（含建表期列级 CHECK 全量，`register_table_schema` 注入单源）。
- **DROP 后重加同名**：T2 用例断言成立（重加立即生效）。
- **语句级并发纪律**：写闸门（MS62）按写形状语句持至语句完成，ALTER 校验段与目录写段同一持锁窗口，存量校验与窄化的交错窗口由既有闸门 + `add_column_must_wait` 重查闭合，无新增竞态。
- **直包臂继承**：`bump_schema_version`（`pipeline.rs:563-570` 成功失败都清）与 in-tx 0A000（`pipeline.rs:1667-1671`）对新两臂结构性生效，未新增失效点。
- **验证结论沿用**：Act 报告的 RED→GREEN、三批回归集、lib 612、缩进自纠后定向重跑（`alter_table.rs` 终态零删除行、既有臂逐字节一致——覆盖未变化）全部沿用，未重跑（工作区自 Act 运行后无变化，git 只读核对确认）。

**Evidence**

- `git diff efd4d30..254a4e6`：`plan.rs` +11、`plan_format.rs` +14、`ddl_dml.rs` +109、`alter_table.rs` +75、`table_manager.rs` +192、测试 +566；代码合计 401 行纯追加（与 Act 自述一致）。
- 关键现场：`alter_table.rs:146-218`（两新臂，校验先于 spawn）；`table_manager.rs:1801-1995`（两新方法，补偿与 is_closed 回退段）；`ddl_dml.rs:2010-2119`（两计划臂）；`ddl_dml.rs::allocate_check_name:37-52` 与建表期提取臂 `:1540-1570` 同型对照；`insert.rs:356`（gate 签名）；`pipeline.rs:563-570/1667-1671`（直包臂继承）；`database.rs:350-370`（写闸门）。
- Act Response「验证」节全部结论沿用（来源注明，覆盖未失效）。

**Follow-up Decision**

接受：S1–S7 全部 Acceptance 条件有真实运行证据且与代码一致；五项偏差与三条 Minor 均非阻塞；无产品缺陷。Iteration 000 完成。

**Next Cycle**

None。

**Next Iteration**

`iterations/001-foreign-keys/000-initial.md`（已展开，Gate 2 通过后 ready）。
