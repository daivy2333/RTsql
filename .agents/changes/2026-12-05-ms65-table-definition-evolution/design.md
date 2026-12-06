# MS65 表定义演进 — Design

- Change: `2026-12-05-ms65-table-definition-evolution`
- 需求与场景见 `proposal.md`（R1–R19、S1–S31、A1–A14）。本文件记录关键技术选择、替代方案与理由；选择理由随 change 归档，是长期决策的权威记录。

## 背景（当前行为 → 目标行为）

当前：`ALTER TABLE` 计划臂单操作白名单（AddColumn / DropColumn，`src/parser/planner/ddl_dml.rs:1695-2022`），`RenameTable` / `AddConstraint` / `DropConstraint` 落拒绝臂；`FOREIGN KEY` 建表计划期点名拒绝（列级 `:1188`、表级 `:1591`）；`ADD COLUMN` 带 PRIMARY KEY / UNIQUE / FOREIGN KEY 点名拒绝（`:1773-1804`）。FK 无目录承载、无执行、无渲染。

目标：四项能力交付——CHECK 约束增删、单库外键（声明 + 引用检查 + 处置策略）、`RENAME TO`、`ADD COLUMN` 带约束——全部经真实 SQL 入口生效、随库持久化、走既有 DDL 语句边界持久纪律。

机制基座（MS63 + MS66 已交付，直接复用）：`StoredCheck` 目录尾段 + `update_table_checks` 变长更新、`compile_check` / `CompiledCheck`、五写口 `evaluate_check_gate`、存量行校验先例（ALTER ADD COLUMN 带 CHECK：DataScan 快照扫描 + 新约束三值门）、`gate_unique_values` 键位门、`search_all` + `read_visible_row_values` + `key_columns_match` 回表核验、`Value::derive_index_key` 统一派生入口、`alter_add_column` 的 catalog-first + 补偿 + 提交点纪律、`ColumnNarrowing` WAL 意图记录 + 恢复发布通道、`bump_schema_version` 单点失效。

## 决定

### D1 ALTER 计划臂扩展形态

`AlterTableOp`（`src/executor/plan.rs:648`）新增三变体：`AddCheck { checks, compiled_checks }`（双清单——文本清单随目录约束节持久、编译产物供执行器对存量行求值；2026-12-05 Iter000 Review 同步为已实现形态，单条同源同序）、`DropConstraint { name }`、`RenameTable { new_name }`。拒绝矩阵保持单操作白名单纪律——多操作 / `IF EXISTS` / `ONLY` / `CASCADE` 修饰逐一点名拒绝（既有 `:1710-1724` 同型），`AddConstraint` 携带非 CHECK 的 `TableConstraint`（Unique / ForeignKey / PrimaryKey / Index / FulltextOrSpatial）点名拒绝（能力名，A12）。

- 备选：为 RENAME 另立 `PhysicalPlan` 直包变体。否——RENAME 与 CHECK 增删同属 ALTER 语句族，共享直包臂的 in-tx 拒绝（0A000 先于副作用）与 `bump_schema_version` 时序，拆开会复制这两条纪律；新增 `AlterTableOp` 变体是纯扩展。
- 理由：MS23 首版的单操作白名单注释即预留扩展位（「first version supports」）；三变体全部落在同一计划臂函数内编译期校验（表存在性经 builder 注册通道既有防御臂）。

### D2 约束增删的目录与持久化通道

复用 MS63 全套：`StoredCheck`（文本）+ 目录约束节 `update_table_checks`（`update_field_in_chain` 变长跨页更新先例）+ `TableMeta.checks` 换入（新 meta 克隆旧树/页指针，`alter_add_column` 换入先例同型）。执行器在 `AlterTableExecutor` 新增两臂：

- `AddCheck`：存量行校验（先例复用：`DataScanExecutor` + 语句快照 + `evaluate_check_gate` 逐行求值新约束，违反值渲染按当前列清单）→ catalog-first 约束节追加（失败零副作用）→ TableMeta 换入。catalog-first + 失败补偿沿 `alter_add_column` 纪律；成功经 ALTER 直包臂既有 `bump_schema_version`。
- `DropConstraint`：按名从 `TableMeta.checks` 与目录约束节移除（无数据面改动、无索引改动——CHECK 无承载索引）。

- 备选：ADD CONSTRAINT 建新索引承载。否——CHECK 无索引承载（三值求值门），与建表期约束同构。
- 备选：DROP CONSTRAINT 走 DROP COLUMN 的隐式事务重写。否——CHECK 约束不是行数据，目录清单移除即完成；隐式事务重写是列布局变更专用。
- 理由：「经 ADD CONSTRAINT 加入的约束与建表期约束行为无差别」（R3）由同一存储通道 + 同一写口编译点（`compile_table_checks` 从 `TableMeta.checks` 编译）结构性保证，不是行为模拟。

### D3 ADD CONSTRAINT 存量行校验语义

沿 MS63 Iter002 先例逐字节同面：语句快照取全部可见行；逐行补齐类型门后只求值新约束（既有约束由写口门持续维护、不重评）；`True` / `Unknown`（NULL）满足、`False` 与求值失败点名 `CheckViolation` 23514；空表直通；校验在写任何目录页之前（违反 = 零副作用）。

### D4 FK 目录承载

`CatalogRow` 新尾段 `foreign_keys`（追加在 MS66 扩展唯一约束节之后成为新末节；仅非空写出、缺段读空、截断/损坏条目整节读空不拒行——checks 节与 unique_constraints 节的既有兼容纪律同型）：

```text
[u32 count | count × (u16 name_len | name | u16 col_count | col_count × u32 col_index |
 u16 parent_len | parent | u16 parent_col_count | parent_col_count × u32 parent_col |
 u8 on_delete | u8 on_update)]
```

`TableMeta` 新增 `foreign_keys: Vec<ForeignKeyMeta>`（open 重建；无 FK 表与旧行读空）。action 编码 u8：0=Restrict / 1=NoAction / 2=Cascade / 3=SetNull（`SetDefault` 声明期已拒绝，不入库）。

- 备选：FK 每约束独立 catalog 行（视图行式）。否——CHECK/UNIQUE/二级索引全部走表行尾段（约束与表定义同生命周期、随 `create_table_with_constraints` 一次写入、`update_table_checks` 通道可整体更新），引入第三种持久化形态只增加恢复与打开路径的分叉。
- 理由：最小新增格式面（一个尾段），与三代尾段兼容读纪律一致。

### D5 FK 声明计划面

CREATE TABLE 列级（`ColumnOption::ForeignKey`，`ddl_dml.rs:1188`）与表级（`TableConstraint::ForeignKey`，`:1591`）两处拒绝臂改为提取臂，产出 `StoredForeignKey`（文本结构化字段，非表达式文本）。声明期校验矩阵：

1. 父表存在（含自引用；计划期经 builder 表注册通道 + 语句级 get_table 复核——TOCTOU 由执行器复检臂闭合，create_table 先例）。
2. 被引用列组合必须是父表显式 PRIMARY KEY 或（组合）UNIQUE 声明（A5；从父表 `TableMeta` 判定——`pk_column`/`unique_indexes` 覆盖判定）。
3. 子引用列数与父列数一致；类型逐一一致（声明类型等值比较）。
4. `ON DELETE` / `ON UPDATE` 各自取值 ∈ {RESTRICT, NO ACTION, CASCADE, SET NULL}；未声明默认 `NO ACTION`（即时检查——A4）；`SET DEFAULT` / `MATCH` / `DEFERRABLE` 点名拒绝（A2–A4）。
5. `AddConstraint` 携带 FK → 点名拒绝（范围外）；`ADD COLUMN` 带 FK 走 Iteration 003（T12）。

FK 列允许 NULL（A3 豁免语义）；FK 列不自动建索引（D6）。`CreateTableNode` 携带 FK 清单进 `create_table_with_constraints` 持久化（CHECK 同型通道）。

### D6 子表引用检查不建索引（首版裁定）

父行删除/更新时的子表引用扫描走语句快照全表扫描（`DataScanExecutor` 通道），不做 FK 键列索引。

- 备选：声明 FK 时自动在子表 FK 列建二级索引，引用扫描走索引等值。否——首版不扩当前实现（Scope Control 方案优先序：复用已有实现 > 原生能力 > 新增最小代码；全表扫描已满足正确性，索引是性能扩展）；且自动索引会与「已有表上增删 UNIQUE/PK」的 Non-goal 相邻产生新的目录面交互。
- 理由：依赖方 ewf 数据量场景（规则/条目表）全表扫描可接受；将来加 FK 列索引属独立扩展。
- 成本控制：单条父表 DELETE/UPDATE 语句内先物化受影响父行键值集合（一次定位趟），再对每张引用子表做**一趟**扫描比对集合成员（`HashSet` 键控），不是每删一行扫一遍子表（D7）。

### D7 父行 DELETE/UPDATE 引用检查与级联机制

DELETE 臂与 UPDATE 的 rekey 臂（改被引用键时）在**写第一行之前**执行引用检查：

1. 物化本语句受影响父行键值集合（WHERE 匹配的可见行在被引用列上的值——复用 DELETE 既有定位通道）。
2. 反查引用表集合：枚举 catalog 全部基表的 `foreign_keys`（`parent_table == 本表`），语句级一次。
3. 对每张引用子表 × 每个 FK 声明：一趟语句快照扫描子表，按 FK 列位比对集合成员（`Value::equals` 逐列；NULL 豁免按 A3）得引用行集合（RowId + 行值）。
4. 处置：
   - `RESTRICT` / `NO ACTION`：引用行集合非空 → `ForeignKeyViolation` 23503（点名约束、父表与引用值），零副作用。
   - `CASCADE`：对引用行集合逐行执行子表删除（走既有 `delete_row_at` 写路径——墓碑、版本登记、PK/唯一/二级条目清理、WAL），子行自身的 FK 处置按同机制递归推进（波次 worklist：每波收集新引用行集合并处置，已处置 RowId 不重复处置——循环引用自然终止，A6）；级联删除的子行若再被孙表引用，按孙表 FK 的策略处置。级联中途任何错误 → 整语句回滚（既有 DML 事务臂）。
   - `SET NULL`：对引用行集合逐行把 FK 列置 NULL（走既有 UPDATE 写路径单行语义——快照求值、类型门、rekey/索引维护、CHECK 门），子列 NOT NULL → 既有 `NullConstraintViolation` → 整语句回滚（S13）。
5. 检查先于任何写：违反零副作用（与 NOT NULL / CHECK 门同门序纪律）。

- 备选：逐父行删除时逐行检查。否——O(父×子) 嵌套扫描 + 中途违反已产生部分删除（虽可回滚，但引用检查先行的门序纪律更一致）。
- 备选：引用检查挂 `TransactionManager` 提交点（延迟到提交统一检查）。否——即时检查 + 语句边界回滚与本仓全部约束执行纪律同面；延迟检查需要新的提交点协议（Scope Control：不扩）。
- MVCC 可见性（A10/R7）：子表引用扫描经语句快照（`statement_snapshot` 通道——本事务自身未提交写可见）；父行存在性检查（D8）按写路径可见行回表核验。不新增锁等待或重试。

### D8 子表写口引用检查

`InsertExecutor` / `UpsertExecutor`（两仲裁臂）/ `UpdateExecutor`（FK 列被赋值时）在 CHECK 求值门同位插入 FK 门：逐条 FK 声明，取子行 FK 列值——任一 NULL → 豁免（A3）；全非 NULL → 对父表 `TableMeta` 的被引用索引（PK 或 UNIQUE 条目）派生键（`Value::derive_index_key` + `gate_unique_values` 同型类型门）→ `search_all` 全候选 + 回表 `key_columns_match` 核验（`unique_duplicate_exists` 的存在性变体——找到值匹配候选即通过，全部不匹配 → 23503）。INSERT … SELECT 与 CALL `write_row` 经既有归一通道进入同门（MS66 六写口先例）。

- 备选：父存在性只查父表 PK 索引 `search`（不回表）。否——MS66 哈希派生键下键命中不等于值匹配，必须回表核验（既有唯一性预检同纪律）。
- 错误面：`StorageError::ForeignKeyViolation { table, constraint, detail }`，`storage_error_sqlstate` 单点映射 23503；detail 渲染 FK 列违反值（`render_check_violation_values` 同型）。

### D9 UPDATE 父键的挂点与子表 FK 列更新的复用

父表 UPDATE 检测「被引用键列被赋值且值变化」→ 走 D7 步骤 1–4（受影响键值集合 = 旧值集合；CASCADE 波次按新值同步改子行 FK 值——子行更新走 D8 门先核验新值可引用，SET NULL 同 D7.4）。子行 FK 列被 UPDATE 改值 → D8 门（新值存在性）。UPDATE 的 CHECK 门既有位置保持。

### D10 RENAME 目录改写序、意图记录与恢复收敛

RENAME 是纯目录操作：数据页、树根、页链、索引条目全部不动（R9 零数据搬移）。改写序（catalog.lock 串行化全程）：

1. **意图记录先行持久**：WAL 新记录 `TableRename`（0x0F，载荷 `旧名 | 新名`；0x0F 当前在读取器版本门槛中显式拒绝（`src/wal/record.rs:1246-1253` 断言 `try_from(0x0F).is_err()`）——接入即按 `ColumnNarrowingV2` 0x0E 的「追加纪律逐次抬门」先例同步抬门，类型白名单 / 帧嗅探 / 版本门槛三处一并更新），追加并等待写盘（语句首个持久动作）。此时未改任何目录页。
2. 子表 FK 声明父名改写（各子表表行 `foreign_keys` 尾段，`update_field_in_chain` 变长更新）。
3. 本表 CHECK 文本限定引用改写（表行约束节）。
4. 视图行 `view_sql` 改写（引用旧名的视图逐行）。
5. `__columns` 行 `table_name` 改写（本表每列一行，逐行 `update_field_in_chain`）。
6. `__tables` 行 `table_name` 改写（**提交点**——新名落盘）。
7. 内存换入：`TableManager.tables` 键迁移（新名 insert + 旧名 remove，meta.name 更新）、`Database.views` 引用视图的 `ViewMeta.sql` 更新；`bump_schema_version`（直包臂既有）。

崩溃收敛（恢复通道，`recovery.rs` 发布通道先例）：重放读到 `TableRename` 意图 → 按当前 catalog 状态幂等收敛——表行已新名 → 只需确保列行/FK/CHECK/视图行一致性校验（重放剩余步骤同幂等形态：字段已新名则跳过）；表行仍旧名 → 重做步骤 2–6。checkpoint 门控：登记「已提交未收敛」意图（`register_committed_narrowing` 先例同型）——checkpoint 截断前先完成收敛或保留意图。

执行中失败（目录写错误）→ 补偿回退已改写行（幂等回退——字段已旧名则跳过）+ 意图记录随 WAL 自然失效（提交点未达；意图记录仅在「已提交未收敛」登记后参与 checkpoint 决策）→ 旧名保留零半状态（S23 两态边界由崩溃夹具见证）。

- 备选：不改名 catalog 行、内存别名表。否——持久化与多会话一致性不成立，且 dump/restore 渲染无法单源。
- 备选：先表行后列行（表行先行会短暂出现「新名表 + 旧名列行」→ open `open_or_init` 按 column_count 找不到列行 → 表损坏）。否——列行先行 + 表行提交点是唯一让「任一崩溃点 → 恢复收敛到恰有一个名字」的序；意图记录先于一切改写持久，封死「改写已落盘而意图丢失」的窗口。
- 备选：RENAME 借用 narrowing 令牌。否——无数据改写窗口；与并发 ADD/DROP COLUMN 的交错由 catalog.lock + 语句级写闸门共享持有承载；同表 ALTER 族语句本就经 in-tx 拒绝与直包臂串行。
- 目标名冲突检查：计划期 builder 通道（表集合 + 视图注册表快照——名称空间共享纪律 A8）+ 执行器 TOCTOU 复检臂（create_view 先例）→ `DuplicateTable`。

### D11 RENAME 文本改写机制

视图 `view_sql`（`Query::to_string()` 固定点）与 CHECK `expr`（`Expr::to_string()` 固定点）重解析（`parse_sql`）→ AST walk 定向替换（限定引用第一段 == 旧名 / 表引用名 == 旧名 → 新名）→ `Display` 重渲染 → 回写。FK 尾段是结构化字段直接改字段值（无文本解析）。改写失败的损坏文本按 `CheckConstraintBroken` 同族诚实化点名（A9——SQL 层不可达，仅防御）。不引用旧名的文本零改动（字节面不变）。

- 备选：token 级文本替换。否——子串撞名误伤（A9）。
- 视图列名清单（`ViewMeta.columns`）不含表名，RENAME 不触碰视图列名行（A8）。

### D12 渲染与 restore

`create_table_sql`（`src/dump_restore.rs:235`）新增 FK 渲染段：表体尾部按声明序 `CONSTRAINT "<name>" FOREIGN KEY ("<col>"…) REFERENCES "<parent>" ("<pcol>"…)` + `ON DELETE/UPDATE <action>`（仅非默认声明——NO ACTION 为默认省略渲染，保形最小字节面；RESTRICT/CASCADE/SET NULL 显式渲染）。无 FK 表输出逐字节不变。`rtsql schema` / `dump` / `.schema` 同一单源自动生效；restore 重放经计划臂重建（D5 消费臂）。CHECK 渲染既有段不变；RENAME 后渲染自动取新名（catalog 行已改）。

- 备选：FK 渲染带列级内联 REFERENCES。否——存储形态是表级结构化清单，统一表级渲染声明序与恢复序同源；列级声明在渲染时归一为表级（PG dump 同型），恢复经表级提取臂。

### D13 错误面与 SQLSTATE 汇总

| 面 | 通道 | SQLSTATE |
|---|---|---|
| FK 违反（子写 / 父删改） | `StorageError::ForeignKeyViolation { table, constraint, detail }`（新） | 23503（`storage_error_sqlstate` 单点新增映射） |
| CHECK 违反 | 既有 `CheckViolation` | 23514（不变） |
| SET NULL 撞 NOT NULL | 既有 `NullConstraintViolation` | 无映射（现状保持——最小差异） |
| DROP CONSTRAINT 不存在 / ADD CONSTRAINT 重名 | `PlanError::InvalidConstraint`（与建表期重名同通道） | 无映射（现状一致） |
| 表达式编译拒绝 | 既有 `CheckConstraintBroken` / `UnsupportedExpression` / `ColumnNotFound` | 0A000 / 42703（不变） |
| ADD CONSTRAINT 带非 CHECK、SET DEFAULT / MATCH / DEFERRABLE、引用目标不满足 | `PlanError::UnsupportedConstraint`（能力名点名） | 无映射（现状一致） |
| RENAME 目标冲突 | 计划期 `InvalidQuery` + 执行期 `DuplicateTable`（TOCTOU 复检） | 无映射（现状一致） |
| 父表 DROP/TRUNCATE 依赖拒绝、FK 列 DROP COLUMN 拒绝 | `StorageError::DependentObjectsExist { object, dependents }`（新） | 2BP01（单点新增映射） |

### D14 计划缓存与 schema 版本失效

三新操作全走 `PhysicalPlan::AlterTable` 直包臂——既有 `bump_schema_version` 调用点覆盖（成功与失败都清的既有时序）；FK 建表走 `CreateTable` 臂既有调用点。不新增失效点（R14 由结构承载，验证见 T13）。

### D15 责任边界

- 修改：`ddl_dml.rs`（计划臂三变体 + CREATE TABLE FK 提取 + ADD COLUMN 约束矩阵放开）、`plan.rs`（`AlterTableOp` 三变体 + `CreateTableNode`/`AddColumnNode` FK 字段 + `StoredForeignKey`）、`alter_table.rs`（三臂 + 存量校验）、`insert.rs` / `upsert.rs` / `update.rs` / `delete.rs`（FK 门与父侧处置）、`table_manager.rs`（`alter_add_check` / `alter_drop_constraint` / `rename_table` + FK 尾段装载 + 建表期 UNIQUE 登记守卫收窄 `:1422-1426`，D17）、`catalog.rs`（FK 尾段编解码 + rename 相关字段更新通道）、`wal/record.rs` / `recovery.rs`（`TableRename` 记录 + 收敛）、`database.rs`（views 同步）、`dump_restore.rs`（FK 渲染）、`pipeline.rs`（`storage_error_sqlstate` 两映射 + FK 计划注入通道）、`error.rs`（两新变体）、`create_table.rs`（FK 持久化接线）。
- 保持：显式事务 in-tx 拒绝面（ALTER 族全形态）、附加库 DDL 拒绝、`bump_schema_version` 单点、既有 CHECK/UNIQUE 执行面、写闸门纪律、catalog 尾段兼容读纪律（旧行零感知）、M19 串行测试纪律、`create_table_sql` 无 FK/无改名表的逐字节输出。
- 禁止修改：MS66 键编码与派生入口语义、narrowing 令牌机制、组提交协议、只读路径执行器语义（FK 只新增写口门与目录面）。

### D16 实现顺序与依赖原因

Iteration 000（CHECK 增删）→ 001（FK）→ 002（RENAME）→ 003（ADD COLUMN 带约束）→ 004（收口）：

- CHECK 增删最轻且是 ALTER 计划臂扩展的切入点（三变体中先落两个，RENAME 变体复用同一骨架）。
- FK 先于 RENAME：RENAME 必须改写子表 FK 声明（R10），FK 目录面先行让 RENAME 一次交付完整改写面（含 FK 字段），避免 RENAME 拆两次交付。
- ADD COLUMN 带约束最后：带 FK 依赖 Iteration 001 的 FK 门（D8）；带 UNIQUE/PK 依赖回填与 PK 身份迁移（独立机制，与 FK 无耦合但共享 Iteration 001 验证过的目录面）。
- 收口独立：差分白名单 / fixture / 全量档不混功能改动（MS66 Map 纪律同型）。
- T16（2026-12-05 并入）随 Iteration 003 交付：建表期首列 UNIQUE 登记守卫修正与 ADD COLUMN 带约束同属「约束声明 → 唯一索引登记 → 写口强制」故障域；修复后 FK 引用目标判定（D5 矩阵第 2 条）的判定基准自然含首列 UNIQUE（D17 交互后果）。

### D17 建表期首列 UNIQUE 登记守卫修正（2026-12-05 并入缺陷）

现象（实测 RED，master `1b1a33b` debug 构建，/tmp 探针库）：无显式主键表首列声明的单列 UNIQUE 不被强制——列级 `CREATE TABLE tu (name TEXT UNIQUE, v INT)` 与表级 `CREATE TABLE tu (name TEXT, v INT, UNIQUE(name))`（计划期折叠为列标志，同一登记通路）声明被接受、`rtsql schema` 渲染 UNIQUE，重复 INSERT exit 0；重开保持不强制；`ON CONFLICT (name) DO NOTHING` 对重复值 affected_rows 1（冲突目标未生效）。控制组：INT 首列重复 exit 3（拒绝）、非首列 TEXT UNIQUE 重复 exit 3、组合 UNIQUE 重复 exit 3。与 MS66 Outcome「声明了键的列一定有唯一性检查」相悖；用户文档（`a26a783`）已按实测行为如实记述该边界，产品修复后文档简化不在本 change 范围。

机制（create 路径登记守卫过宽）：

- 无显式主键时执行器以首列充当 PK（`src/executor/create_table.rs:74-83` implicit-PK 既有语义）→ `pk_index = 0`。
- `create_table_with_constraints` 两条单列 UNIQUE 登记路径都以 `idx != pk_index` 为守卫：INT 位置段（`table_manager.rs:1391`）与扩展段（`:1422-1426`）。守卫本意（注释 `:1382-1383`）：「PK-declared UNIQUE consumes the PK index's existing uniqueness (no second tree)」——已被 PK 树强制唯一的列不重复登记第二棵树。该前提只在「该列唯一性确由 PK 通道强制」时成立：显式主键（全部可键控类型，MS66 派生键 + `gate_pk_value` 强制）与隐式 INT 首列（legacy `to_key` + `pk_duplicate_exists` 强制）。
- 隐式非 INT 首列是 keyless 行（`Value::to_key` 仅 Int——`value.rs:395-405`；`insert.rs:482-483`「非 INT 首列一律无键行、重复合法」为 MS66 A1/S17 定案的 legacy 语义）——守卫前提不成立，声明旗标被静默丢弃，不进 `TableMeta.unique_indexes`，五写口唯一性预检与 UPSERT 冲突仲裁（同消费登记面）全部失明。组合 UNIQUE 走 `unique_constraints` 参数无守卫（`:1431-1442`），不受影响——与实测一致。

决定（Scope Control 方案优先序，全局最优）：**只收窄扩展段守卫**——`:1422-1426` 条件改为 `unique ∧ 非 INT ∧ (idx != pk_index ∨ !explicit_primary_key)`：首列（idx == pk_index）仅当 PK 通道确不强制（隐式主键表）才登记扩展条目；显式主键首列仍跳过（免冗余树本意保留）。INT 位置段（`:1391`）与 open 侧 qualifying 谓词（`:1163`）**有意不动**：INT 首列已由隐式 PK 通道强制无缺口；两处谓词一致承载存量库 `unique_roots` 计数一致性校验，改动会使修复前创建的库在 open 时报「roots/qualifying 计数不匹配」Internal error。修复后建表 → 扩展节随 catalog 表行持久，open 无条件读回（`:1188-1209`），重开自动强制；catalog 列行 `unique` 旗标既有持久，无格式变化；写口预检与 UPSERT 仲裁消费 `TableMeta.unique_indexes`，零改动自动拾取；restore 重放建表路径自然生效。

被替代方案：

1. 同步放宽 INT 位置段守卫——否：INT 首列（隐式/显式）已强制，第二棵树纯冗余；open 谓词必须同步改，存量库计数校验直接失败——无收益纯风险。
2. 隐式首列通道对非 INT 也派生键强制（扩 `derive_pk_key_legacy`）——否：触碰 MS66 A1/S17 定案的 legacy keyless-row 语义，波及 insert/upsert/update/delete 定位、executor scan 分流、planner 门全线，爆炸半径远超缺口；缺口本就是「声明的旗标没接到 MS66 建好的扩展唯一约束机制」，把旗标接上即是修复。
3. open 时对存量行回填登记——否：open 是读 + 恢复通道不做运行时写；存量库可能已含重复数据，回填树直接失败；沿 MS66 R5-S4 legacy-open flag-only 纪律（A13）。

存量边界与交互后果：修复前创建的库直接打开保持现状（A13，沿 MS66 legacy-open 纪律）；`dump`→`restore` 副本经当前建表路径自然获得强制（MS66 存量兼容先例同型）。FK 引用目标判定（D5 矩阵第 2 条）消费 `unique_indexes`：修复后「父表无显式主键 + 首列 UNIQUE」形态自然可被引用——001 执行期间判定基准为登记面（该形态拒，行为自洽，A5 文本「UNIQUE 声明」以登记承载为准），003 修复后放开；001 声明矩阵测试不覆盖该边角形态，无断言翻转。

### D18 RENAME 已提交意图窗口的同名守卫（2026-12-06 Iter002 Review 并入缺陷）

现象（Iter002 Plan Review 独立读码发现，静态推导 + 结构证据，未实测运行）：已提交改名意图在 checkpoint 截断前存续于 WAL 与 `committed_renames` 登记（`src/storage/data/table_manager.rs:1077`）中。此窗口内以旧名重建对象——`CREATE TABLE` / `CREATE VIEW`（CREATE 是提交点刷盘型 DDL，`catalog.rs:360-381` ordered flush，崩溃也持久）——之后恢复 Step 1.5b（`src/wal/recovery.rs:1081-1113`）与 checkpoint `publish_committed_renames`（`database.rs:1607`/`:1729`，**无崩溃也触发**）两路的 `converge_rename` 按「行名 == old ∨ new」定位目标行（`scan_tables().find`），同名重建后行歧义不可解：收敛把**持久化的**重建表（列行 `rename_column_rows(old,new)`、引用旧名的视图行、表行 `rename_table_row(old,new)`）错改写为改名目标名；redo 名翻译 `resolve_name`（`recovery.rs:1299-1310`）按意图序全量折叠，把重建表提交的数据记录解析到错误表。违反 R11/S23「恰有一个名字且全语义」——恢复通道主动破坏了崩溃持久的已提交状态。

机制根源：catalog 行无谱系身份，`converge_rename` 与 `rename_column_rows`/视图行扫描全部按名解析——收敛侧无法区分「改名谱系的旧名行」与「重建对象的同名行」；翻译侧无 LSN 门控与谱系概念。

决定（守卫方向）：pending 改名意图存续期内**拒绝同名复用**。`committed_renames` 登记（键 = 旧名，`register_committed_rename` 语句提交后同步登记、checkpoint 发布收敛后 `forget` 释放名字）+ 恢复 Step 1.5b 收敛成功后**重登记**（跨重开守卫连续性——WAL 意图截断前重开仍须守卫）。守卫三入口：`create_table_with_constraints` 重复名检查臂、CREATE VIEW 执行器 TOCTOU 臂（`src/executor/create_view.rs:55-62` 区域）、RENAME TO 执行器 TOCTOU 臂（`src/executor/alter_table.rs` rename 臂）——命中 pending 名 → 诚实化拒绝零副作用（错误信息点名名字与「改名收敛未完成」状态；沿 D13「无映射（现状一致）」行，不新增 SQLSTATE；错误变体命名属 Act 裁量）。checkpoint 收敛撤回后名字释放，同名重建放行。

被替代方案：

1. 收敛侧谱系消歧（LSN 门控 / 行身份比对）——否：catalog 行无谱系字段，`rename_column_rows` 按名收集、视图扫描按内容匹配，结构上不可消歧。
2. RENAME 提交点刷盘（六步页有序刷盘）+「表行已新名 ⇒ 全步跳过」收敛——否：六步是多行改写，无单提交页；刷盘中途失败留下「部分步骤已落盘 + 意图未提交」的不可收敛目录态（建表/窄化先例的提交点刷盘作用于单行提交面，无等价形态）；且 redo 翻译歧义不随之消失。
3. redo 翻译 LSN 门控（只折叠 LSN 大于记录的意图）——否：只修翻译半面；收敛半面（checkpoint 路径与恢复路径）歧义仍在。守卫关闭同名复用后翻译输入天然单谱系，无需叠加门控（不为同一运行叠加双重机制）。

改名→删新名→崩溃序列**不属本缺陷**：DROP 类语句「checkpoint 前崩溃 ⇒ 语句丢失、语句前状态成立」是既有崩溃模型的文档化语义（`tests/drop_persistence_test.rs` 头注与 `drop_table_crash_before_checkpoint_keeps_rows` 锚定）；意图通道使已提交 RENAME 在该模型下持久（R11 本意），与 DROP 类丢失语义并存一致。

### D19 ADD/DROP CONSTRAINT 的语句提交点刷盘（2026-12-06 Iter002 Review 定性：Iter000 既有 Acceptance 未满足项）

现象（Iter002 Act 报告 Issue 候选 + 本 Review 代码核实成立）：`alter_add_check`/`alter_drop_check`（`src/storage/data/table_manager.rs:2018`/`:2111`）经 `Catalog::update_table_checks`（`catalog.rs:967`，返回 `Option<PageId>` 不刷盘）只留脏页——语句成功返回后、close/checkpoint 前崩溃 ⇒ 已提交约束静默丢失。与先例族不一致：`create_table`（`catalog.rs:360-381` ordered flush）、`update_table_column_count_ddl`（ADD/DROP COLUMN 提交点）、`publish_narrowed_table_row`、`append_secondary_index`（CREATE INDEX 提交点）全部提交点刷盘。`update_table_checks` 的既有消费面（ADD COLUMN 带 CHECK、DROP COLUMN 连带删约束）由同语句的列数提交点刷盘覆盖，唯独 ALTER 期约束增删无任何提交点——崩溃半面与 R4「语句边界持久」及 design 背景「走既有 DDL 语句边界持久纪律」不符（Iter000 Cycle invariant「持久候选（buffer pool 页变更 + 既有 checkpoint 通道）」措辞弱于该纪律，属 Plan 起草缺口；以 design 背景与本条为准）。

决定：`alter_add_check`/`alter_drop_check` 补语句提交点刷盘——catalog 侧新增「更新 + 提交点有序刷盘」一体的公共包装（`update_table_column_count_ddl` 形态同型），提交页集合按 `update_field_in_chain` 两种更新形态（同长就地 / 变长落链尾）与 create_table ordered-flush 先例（含新副本落新页时的前尾页链接字节）组装；补偿回退、outcome 关闭回退、窄化等待纪律逐字节不变；`update_table_checks` 既有签名与其余消费面零改动（ADD COLUMN 带 CHECK / DROP COLUMN 连带删约束继续由列数提交点覆盖）。被替代：WAL 意图通道——否：约束增删是单行目录写，提交点刷盘是既有最小机制（意图通道为六步多行改写专用，D10）。由 Iter000 rework Cycle（`iterations/000-check-constraint-evolution/001-rework.md`，T3-R1）承载。

### D20 目录变长更新提交点刷盘的 torn-flush 修复（2026-12-06 Iter003 Review 并入缺陷）

现象（b545e30 Review 定性 + Iter003 Review 独立读码复核成立）：`update_field_in_chain` 变长形态（`src/storage/catalog.rs:1541`——`append_to_chain` :1620 新副本落链尾，页满时落新分配页且**缓存脏页不写穿**；`delete_named_copies_except` :1627 旧副本删除产生脏页）+ `flush_commit_point`（:390-395，两相：`flush_all_except` 其余脏页先写穿 storage、`flush_pages` 提交页殿后）组合存在暴露窗：进程恰在两相之间崩溃 ⇒ 旧副本删除页已持久、新副本页与前尾链接字节未落盘 ⇒ 重开链扫描零副本（`scan_tables` 同名折叠无折叠对象）⇒ 表定义整体丢失，违反 `flush_commit_point` doc「the commit row is either absent (statement视同未发生) or fully consistent」在 update 形态下的语义（absent ≠ 未发生——旧态已被破坏）。影响家族（全部 `update_field_in_chain` 变长 + 提交点刷盘入口）：`append_secondary_index`（MS21 既有，:933）、`publish_narrowed_table_row`（既有，:580）、`update_table_checks_ddl`（本 change Iter000 rework 交付面，:1002——其跨页形态使本 change 交付面落入暴露窗，这是并入本 change 的关联依据）。无暴露面：就地形态（:1595-1618 等长更新，单页提交点两相原子）；崩溃发生于语句成功返回后（提交相已完成即全量落盘）；`update_table_column_count_ddl`（:553，列数为定长字段值更新走就地形态）。旧无刷盘行为经 eviction/checkpoint 任意序落盘暴露更差，本修复严格改进该路径排序，非回归。

决定（Scope Control 方案优先序，全局最优）：**提交点段内序修订——旧副本删除页后置**。`update_field_in_chain` 返回值扩载删除变更页清单（`delete_named_copies_except` 已知其修改页），家族提交点调用把提交页集合修订为「提交页在前、删除页殿后」的单次有序序列：`flush_all_except` 排除集 = 提交集 ∪ 删除页（两相之间崩溃 ⇒ 删除与新副本均未落盘 ⇒ 旧态完整 = 语句视同未发生）；`flush_pages` 按序写 [新副本页, prev_tail(新页时), 删除页…]（提交页已落、删除页未落的中途态 = 磁盘双副本存续 ⇒ `scan_tables` 同名折叠取最新 = 新态可见）。两个中途态均安全，doc 语义在 update 形态恢复。就地形态返回单页无删除页，序列退化为现状逐字节同形；`insert_table` 纯追加无删除页，零改动；`flush_commit_point` 本体签名与两相语义零改动（调用方组装序列）。家族四入口同步（`update_table_checks_ddl` / `append_secondary_index` / `publish_narrowed_table_row` / `update_table_column_count_ddl`——末者就地形态实际行为不变，仅随载体签名）。

被替代方案：

1. WAL 意图通道——否：单行目录写，提交点刷盘是既有最小机制（D19 同裁定）；意图通道为多行改写专用（D10）。
2. 删除滞后协议（内存保留旧副本、提交后异步删除）——否：引入新的延迟工作机制，超越最小修复；双副本内存窗已由折叠语义承载，缺的只是持久写序修订。
3. 表行 copy-on-write 单页化——否：新行格式，波及兼容读纪律与 A13 存量库面，爆炸半径远超缺口。
4. 「提交前两相合一」（删除页与提交页混入同一无序刷盘）——否：丢失段内序保证（删除页先于新副本落盘的形态正是缺陷本体）；本决定的殿后序即其可行形态，故并入决定本体而非独立备选。

TDD 可行性裁定（Iter003 Review，可行）：受控暂停点先例齐备——`ddl_commit_window.rs` / `add_column_count_flush_window.rs` / `data_page_write_failpoint.rs` 均为「路径限定 + 一次消费 + 默认不生效 + 不携带运行身份」测试支撑，消费夹具（`crash()` + park + 重开断言）在 `tests/ddl_layout_publication_test.rs` 全形成型。诚实 RED 构造：布防提交点两相之间的暂停点 → 构造跨页形态变长更新（目标表行处于链中间页或增量超尾页剩余空间 ⇒ 删除页 ≠ 新副本页）→ 停住后崩溃（不 close）→ 重开断言表行存续 ⇒ 修复前 RED（行丢失）、修复后同测试 GREEN（删除页未落盘、旧副本存续）。跨页形态的确定性触发构造（填充链使目标行离尾、增量尺寸相对页容量标定）与用例落点由 Iteration 004 展开期 Cycle 载明。

### D21 CHECK 表达式嵌套深度上限（2026-12-06 Iter004 Review 并入缺陷）

现象（Iter004 Review 独立复现与定位，S31 有全程现场）：深层 OR 链 CHECK 表达式使进程栈溢出 abort——CLI 真实入口 `CHECK (v <> 0 OR … )` 100 子句成功、150 子句起 SIGABRT（exit 134，core dump，无错误面）；#[tokio::test] 2MiB 测试线程 30 子句即中止（Act RED 夹具标定现场，同一夹具 3 子句正常）；gdb 栈回溯定位溢出点 = `walk_check_expr`（`src/parser/planner/check.rs:300` 定义，`:308` 闭包 → `:439` BinaryOp 臂逐层递归——每层两帧、debug 构建帧肥大，8MiB 主栈 ~125 层、2MiB 线程 ~30 层耗尽）；两声明通路均可达（CREATE TABLE 表级 CHECK 500 子句同败）；对照面 `SELECT … WHERE` 同形 500 子句存活——sqlparser 对 OR 链是迭代式左折叠解析、`build_where` 构造在该深度安全，缺陷面限于 CHECK 编译通路内部的 walker 无界递归（`compile_check` 的 `SELECT <expr>` 重解析同通路）。

决定（Scope Control 方案优先序，全局最优）：**深度上限 + 计划期点名拒绝**。上限 16 层（A14）：低于最小观测溢出阈值（~30 层 @2MiB）留 2 倍余量，上限内 walker 栈占用上界 ~1MB（debug）在全部现实施栈语境安全。守卫两处落点：(a) 两声明臂的 CHECK 文本物化点（`Expr::to_string()` 之前——ADD CONSTRAINT 臂 `ddl_dml.rs:2609` 附近、CREATE TABLE CHECK 提取臂同面）对已解析 Expr 做深度判定，超限即拒绝，封死 `to_string` 自身 Display 递归的残余窗（实测 `to_string` 阈值高于 walker ≥4 倍，守卫前置后 SQL 文本可达面无任何无界递归先行于守卫）；(b) `compile_check` 内 walker 调用之前同一守卫（单一编译咽喉点，覆盖写路径 `compile_table_checks` 既有消费面——ADD COLUMN 带 CHECK / 建表期约束——与 RENAME CHECK 文本改写面的再编译）。深度判定本身 cap-first（超限立即返回，不再深入），不引入新的无界递归；walker 内防御性深度参数属 Act 裁量可选。错误面：既有 `PlanError::UnsupportedExpression`（0A000，D13 表达式编译拒绝行）点名约束名、表名、深度上限与 IN 改写指路（`v NOT IN (…)` 是长等值析取的自然等价形态，IN 求值迭代式不占递归深度）。上限内表达式编译、求值、持久化逐字节不变（求值递归深度 ≤ 上限，安全）。

被替代方案：

1. `walk_check_expr` 迭代化（显式栈重写）——否：语法域 walker 结构重写，波及四类点名拒绝与限定引用改写逻辑，爆炸半径远超缺口；递归在深度上限内是安全的，不需要消灭递归本身。
2. 编译面专用大栈线程——否：为缺陷路径新增执行环境特例，测试线程（2MiB）语境仍暴露，不是修复。
3. 不设上限、仅文档化——否：进程 abort 无错误面（SIGABRT 连语句级错误补偿都不经过），违反错误语义诚实化纪律。

存量边界（A14）：上限统一适用于写路径编译面——修复前已存的超限 CHECK 在其表的下一次写口约束编译时转为同名点拒绝（诚实错误、表不损坏；无界递归对这些表本来就是每次写都在阈值边缘，点名拒绝严格改进）。16 层内真实约束不受影响；`legacy_compat_test` 的存量样本全部为浅表达式，不触面。

残余暴露（记录不修，范围外）：(a) SQL 文本深括号嵌套对 sqlparser 解析器自身的递归——发生在任何项目代码之前，守卫不可达（与 S31 现象不同面：S31 由 BinaryOp 链触发，解析迭代式安全）；(b) 非 CHECK 表达式通路（视图 SQL、WHERE）的同族深递归阈值更高且未观测到缺陷。两者留 Issue 正文随 Recorder 登记时记述，不在本 change 修复。

## 风险

1. **RENAME 意图记录是新增 WAL 记录类型**——帧嗅探/类型白名单/checkpoint 门控/恢复重放四处接线，遗漏任一处会在旧版本位点或恢复路径上出错。缓解：`ColumnNarrowingV2` 0x0E 追加先例逐步对照；T10 用崩溃夹具见证意图持久前后两态。
2. **FK 波次级联在大引用集上的内存占用**——引用行集合物化受查询内存预算约束（`QueryBudget` 计费面）；预算超限按既有失败语义（53200）报错回滚，不静默截断。
3. **catalog 变长更新链（RENAME 六步）中途失败的补偿面**——每步幂等（字段已目标值则跳过）+ 意图记录收敛兜底；补偿逻辑与收敛逻辑同源（同一函数两个调用点），避免两套实现漂移。
4. **`ADD COLUMN PRIMARY KEY` 的 PK 身份迁移**——旧 PK 树释放、新树回填、catalog 根槽位与 `pk_column` 更新的窗口一致性；仅空表/满足校验的表可达（A11），数据面窗口小；沿 `drop_table` 三类索引释放与 `CREATE INDEX` 回填先例拼装。
5. **差分对照面**——SQLite 的 ALTER TABLE RENAME 语义与 PG 有差（视图跟随开关、FK 引用跟随）；差分场景选语义一致子集，分歧按白名单纪律分类，不静默。

## 回滚

各 Iteration 独立可验证；任一 Iteration 失败阻塞时，已完成 Iteration 的能力面独立成立（CHECK 增删不依赖 FK；FK 不依赖 RENAME；ADD COLUMN 带约束依赖 FK 门但可降级为只交付 PK/UNIQUE 部分——按 replan 纪律处理，不在本计划预裁）。目录格式新增尾段与 WAL 记录类型对旧库零影响（兼容读纪律），无迁移负担；回滚即回退代码，库文件不需要回滚。
