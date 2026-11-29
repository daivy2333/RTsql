# Iteration 001 / Cycle 000: AUTOINCREMENT 自增主键生效

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T5（change `tasks.md` Iteration 001）
- Inherited scope: MS61 Scope 与 Non-goals（`proposal.md`）；design D5–D7 决定（含 2026-11-29 D6 渲染补记）；Iteration 000 已落地的拒绝面原样保持——SERIAL（Custom 分支 42601）、IDENTITY 两变体（Generated 臂 0A000）、非 INTEGER 主键类型门（0A000）不动，AUTOINCREMENT 的消费臂改造不回退它们；既有错误通道词表与 SQLSTATE 映射保持。
- Excluded scope: 系统表（Iteration 002）、收尾全量回归（003）、非聚合 HAVING 静默忽略（增补 Iteration 004/ISS54）；计数器持久化、SERIAL/IDENTITY 语义生效、B-Tree max 下探优化（Iteration 001 Non-goals）；窗口函数/键编码/CHECK/临时表实现/ADD COLUMN 约束（MS61 Non-goals）；无关代码清理。

**Objective**

`INTEGER PRIMARY KEY AUTOINCREMENT` 全链路生效：建表成功并把标记持久化进 catalog（S11 前半）；INSERT 省略该列与显式 NULL 主键位均分配互不相同的递增值（S11、S13）；显式值被接受且其后的自动分配严格大于它（S12）；非 PK 列 AUTOINCREMENT 与 TEXT PK 组合按既定顺序点名拒绝（S14）；close→reopen 后计数器从已提交表内容推导，已提交值不再分配（S15）；回滚语义按 D7 裁定（S16）；upsert 含 NULL 主键位走分配后既有仲裁（S17）；i64 上界点名错误、语句零副作用（S23）；catalog 尾段 compat 读与跨重启标记保持（S24）；dump→restore 往返标记保持（S27，本 Cycle 补查新涉及的 DDL 渲染面）。

**Investigation Facts**

- Starting point: 分支 `changes/ms61-sql-declarations-and-system-tables`，HEAD `3cce00b`，工作区干净。Iteration 000 Review Result `accepted`（本 change `iterations/000-initial/001-rework.md` Plan Review）：受影响回归批 10 目标 326 passed 0 failed + `cli_session_test` 46 passed 0 failed；CLI 端到端 S1/S3 两形态、S4–S6、S9–S10、S7 双进程逐一真实运行通过（来源：`001-rework.md` Act Response 验证段，`3cce00b` 本会话真实运行；覆盖未变化，沿用并经 Plan Review 独立核对 diff）。与本 Iteration 相关的现状：`AUTOINCREMENT` 走 `extract_column_constraints` 的 `DialectSpecific(_)` 点名拒绝臂（42601 `Unsupported constraint: dialect-specific column options`）——即 proposal S11 标注的 RED 观察点。变更前行为（S11–S17 全部不生效）：AUTOINCREMENT 建表被拒；无自增分配面。构建/测试串行配方按 `.agents/runbooks/m19-batched-full-regression.md`；进程内 close→reopen 按 `.agents/runbooks/in-process-reopen-testing.md`（tempdir 下文件路径、显式 close、作用域外重开）。
- Current-State Evidence:
  - **声明面**：sqlparser 0.44 GenericDialect 把 `AUTOINCREMENT`（SQLite 拼写）解析为 `ColumnOption::DialectSpecific(vec![Token::make_keyword("AUTOINCREMENT")])`（sqlparser `parser/mod.rs:4895-4903`，`dialect_of!(self is SQLiteDialect | GenericDialect)`）；MySQL 拼写 `AUTO_INCREMENT` 同通道解析为含 `"AUTO_INCREMENT"` 的同型 vec（`parser/mod.rs:4887-4893`）。消费点：`extract_column_constraints`（`src/parser/planner/ddl_dml.rs:1134-1190`）的 `ColumnOption::DialectSpecific(_)` 臂（现址 :1162-1167）对全部方言项返回 `UnsupportedConstraint("dialect-specific column options")`。既有拒绝见证：`tests/planner_test.rs::test_create_table_dialect_specific_rejected`（:875-889，用 MySQL 拼写 `AUTO_INCREMENT`，断言含 `Unsupported constraint: dialect-specific`）——该见证用例保持原样（MySQL 拼写维持拒绝）。
  - **列约束枚举与表节点**：`ColumnConstraint`（`src/executor/plan.rs:506-513`，`#[derive(Debug, Clone)]`，现有 NotNull/Unique/DefaultValue(Value) 三变体）由 `extract_column_constraints` 产出、装入 `ColumnDef.constraints`（`build_create_table` 列提取循环 `ddl_dml.rs:1356-1368`）。`CreateTableNode`（`plan.rs:517-524`）现有 `table_name/columns/primary_key` 三字段；装配点 `ddl_dml.rs:1518-1522`。
  - **校验顺序（S14 顺序固定）**：`build_create_table`（`ddl_dml.rs:1291` 起）流程 = 附加写拒绝 → 视图重名 → TEMP 拒绝（Iteration 000 落地）→ LIKE/CLONE/CTAS → 列定义提取（:1356）→ 重复列名（:1370）→ DEFAULT 校验（:1381）→ catalog 页容量预检（:1396）→ PK 提取 `extract_primary_key`（:1424）→ PK 类型门（:1432-1441，无条件 `data_type != ColumnType::Int` → `NON-INTEGER PRIMARY KEY`）→ 表级 CHECK/FK/Index 拒绝（:1445）→ UNIQUE 策略（:1463）→ 节点装配（:1518）。AUTOINCREMENT 位置/类型校验的新插入点：PK 类型门之后（:1441 后）——TEXT PK + AUTOINCREMENT 先落类型门（S14 第二形态），随后位置校验拒绝「未声明为该表主键的列」（S14 第一形态；含隐式首列主键表——`INTEGER PRIMARY KEY` 必须是显式声明，create 路径的隐式首列主键在执行器侧推导，见下）。
  - **执行器与隐式主键**：`CreateTableExecutor::next`（`src/executor/create_table.rs:27-90`）——`node.primary_key` 为 None 时取首列作 pk（:73-84），随后调 `create_table_with_constraints(&name, columns, &pk, node.primary_key.is_some())`（:86-91）。
  - **持久化面**：`create_table_with_constraints`（`src/storage/data/table_manager.rs:923-1110`）——签名 `(name, columns, pk, explicit_primary_key)`；内部构建 `TableMeta`（:1028-1051）与 `CatalogRow`（:1057-1067）并持久化。`CatalogRow`（`src/storage/catalog.rs:97-124`）尾段演进模式：unique_roots → secondary_indexes → kind(+view_sql) → explicit_primary_key（1 字节，compat 读，序列化推送 `catalog.rs:1344`、反序列化 `:1576-1580`）→ 次级索引世代尾段（**变长**，仅当存在 generation≠0 或 extra columns 时写出，`write_secondary_generation_tail` :1366-1378；读取按剩余字节推断，`read_secondary_generation_tail` :1381-1417——len<4 或 count 与索引数不符即保持世代 0）。**兼容性事实（本 Iteration 的格式语义关键）**：explicit_primary_key 之后已有变长世代尾段，新尾段字节不能插在 explicit_primary_key 与世代尾段之间——旧行（有世代尾段、无新字节）在该位置的字节是世代尾段 count 的低位，会误读；新字节必须追加在世代尾段之后（行末），读取顺序 = kind → explicit_primary_key → 世代尾段（按既有推断消费并返回消费偏移）→ 剩余恰 1 字节时读为 auto_increment（缺失或剩余 0 读 false；旧行在 explicit_primary_key 后只有 0 字节或完整世代尾段两种形态，不存在 1 字节形态，推断无歧义）。CatalogRow 构造点（编译器引导补字段）：`catalog.rs:399`（视图行插入，false）、`:1590`（反序列化）、`:2153`/`:2347`（测试 sample_row/filler_row）、`table_manager.rs:1057`（create 路径，取新参数）、`:3211`（测试）、`cli/lifecycle.rs:1599`（测试 helper）。
  - **TableMeta 与恢复**：`TableMeta`（`table_manager.rs:385-424`）。构造点 8 处：clone helper（:366，alter_drop_column 布局副本）、`open_or_init` 读回（:861）、`create_table_with_constraints`（:1028）、`alter_add_column`（:1249）、`replace_index_manager`（:1981）、`replace_recovery_indexes`（:2035）、`register_secondary_index`（:2110）、`take_secondary_index`（:2173）。同表重建路径（clone helper、alter_add_column、replace_* 三处、register/take_secondary_index）全部从 `old.*` 重建字段——自增共享单元须 Arc clone 共享（同一张表的布局副本共享同一计数器，narrowing 先例同型）；新建路径（create、open_or_init）给全新未推导单元。
  - **分配面**：`InsertExecutor::next`（`src/executor/insert.rs:118-321`）逐行门序 = 日期族 coerce（:130）→ FLOAT 升格（:141）→ DECIMAL/BLOB coerce（:148）→ NOT NULL 门（:156-164）→ pk_value 取位（:166）→ INT 键位类型门（:172-180）→ 键派生 + DuplicateKey 预检（:186-198）→ UNIQUE 预检（:206-221）→ 一般写入类型门（:229-249）→ serialize + 写行（:251-268）→ PK 索引插入（:294-299）。`UpsertExecutor::prepare_row`（`src/executor/upsert.rs:110-151`）镜像同序（日期 coerce → FLOAT 升格 → DECIMAL/BLOB coerce → NOT NULL 门 :132-138 → INT 键位门 :140-148），冲突仲裁 `arbitrate`（:157-231）在 prepare 之后。分配插入点（两处同位）：DECIMAL/BLOB coerce 之后、NOT NULL 门之前——分配产出的 Int 值使自增表主键位不再见 NULL（NOT NULL 门、键位门、键派生全部按分配后值工作）。Int 键编码 = `Value::Int(n).to_key()` 的 8 字节大端（`src/executor/value.rs:395-400`）；负值键的字节序与数值序不一致，推导必须逐键解码取数值最大（D7），不能依赖 scan_all 的键升序取末位。`IndexManager::scan_all`（`src/storage/btree/index_manager.rs:580-582`，async）返回 `Vec<(Vec<u8>, RowId)>`，前 8 字节即 i64 大端。InsertSelect 免改：`normalize_insert_select`（`src/pipeline.rs:1001`）产出普通值行走同一 `InsertExecutor::with_table_manager`（`:1194`、`:3115`）。
  - **dump 渲染面（S27 必要面，本 Cycle 补查新涉及）**：`create_table_sql`（`src/cli/lifecycle.rs:1034-1076`）是 DDL 文本的唯一渲染源，消费面三处——`rtsql schema`（:412）、`rtsql dump`（:484）、会话 `.schema` 元命令（`src/cli/session.rs:851`）；现有规则：仅 INTEGER 声明 PK 渲染 ` PRIMARY KEY`（:1048-1050）。restore 重放 dump 文本（`lifecycle.rs:676-692` 经 plan/execute stage 逐语句执行 CREATE/INSERT）——标记要保持，dump DDL 必须渲染 `AUTOINCREMENT`，否则 restore 后标记丢失。
- Code and Critical Path: 建表 = parse（sqlparser，GenericDialect）→ `pipeline::plan_stage` → `PlanBuilder::build_plan` → `build_create_table`（约束提取含新 `ColumnConstraint::AutoIncrement` → PK 提取/类型门 → 位置校验 → `CreateTableNode.auto_increment_column`）→ `CreateTableExecutor` → `create_table_with_constraints`（CatalogRow 尾段 + TableMeta 单元）→ catalog 持久化。插入 = `InsertExecutor::next` / `UpsertExecutor::prepare_row` 分配臂（查共享单元；None 先经 PK 索引 scan_all 推导）→ coerce 后值替换/推进 → 既有门序照旧。重开 = `open_or_init` 读 catalog 尾段 → TableMeta 新字段（全新未推导单元）→ 首次分配惰性推导。错误经 pipeline 漏斗携带 SQLSTATE 到 CLI 渲染；分配溢出为新 StorageError 变体（见 T5-c）。

**Implementation Guidance**

- 执行顺序：T5-a（声明面与计划校验，RED 起步）→ T5-b（持久化与恢复，依赖 T5-a 的节点字段）→ T5-c（分配面，依赖 T5-b 的 TableMeta 字段）→ T5-d（dump 渲染与端到端，依赖 T5-b 的 catalog 标记）。T5-a 与 T5-b 可在 T5-c 之前各自 GREEN（建表成功 + 标记读回），分配面最后接入。
- `ColumnConstraint::AutoIncrement` 无携带值（表级至多一列、位置校验后必为 PK 列——列名从 constraints 扫描得出，不必存名）。
- D6 通道照走：planner 识别 → `CreateTableNode.auto_increment_column: Option<String>`（值为 PK 列名）→ 执行器校验等于主键列（不等时 `StorageError::Internal`，内部一致性防御）→ `create_table_with_constraints` 新参数（`auto_increment: bool`，参数序在 `explicit_primary_key` 之后）→ CatalogRow 尾段 → `open_or_init` 读回。
- 计数器单元的内部表示（`Option<i64>` 未推导/就绪/耗尽三分或等价形态）属非实质选择，留给 Act；可观察语义以下列 Task Definition 为准。

**Task Definitions**

### T5-a: 声明面——AUTOINCREMENT 消费与计划期校验（R7 前半、S14）

- Requirement/Scenario: R7；S11（建表成功）、S14（两拒绝形态）
- Depends on: None
- Targets: `src/executor/plan.rs::ColumnConstraint`（新增 `AutoIncrement` 变体）、`::CreateTableNode`（新增 `auto_increment_column: Option<String>`）；`src/parser/planner/ddl_dml.rs::extract_column_constraints`（`DialectSpecific` 臂消费 AUTOINCREMENT）、`::build_create_table`（PK 门后位置校验 + 装配新字段）
- Current behavior: `AUTOINCREMENT` 落 `DialectSpecific(_)` 臂被点名拒绝（42601 `dialect-specific column options`）；`AUTO_INCREMENT`（MySQL 拼写）同臂同样拒绝
- Required behavior: token 列表含 keyword `AUTOINCREMENT`（SQLite 拼写）→ 产出 `ColumnConstraint::AutoIncrement`，不再拒绝；其余方言 token（含 `AUTO_INCREMENT`）维持既有 `UnsupportedConstraint("dialect-specific column options")`（42601）。`build_create_table` 在 PK 类型门之后：column_defs 中存在 AutoIncrement 约束列时——该列须等于 `primary_key`（`extract_primary_key` 产物），否则 `UnsupportedConstraint("AUTOINCREMENT (INTEGER PRIMARY KEY columns only)")`（0A000）；相等（即声明 PK 列、且类型门已保证 Int）→ `CreateTableNode.auto_increment_column = Some(pk列名)`。无 AutoIncrement 列 → `None`。S14 顺序固定：`id TEXT PRIMARY KEY AUTOINCREMENT` 报 `NON-INTEGER PRIMARY KEY`（类型门在前），`id INT AUTOINCREMENT`（未声明 PK）报 `AUTOINCREMENT (INTEGER PRIMARY KEY columns only)`
- Preserve: `AUTO_INCREMENT`（MySQL 拼写）既有拒绝与 `tests/planner_test.rs::test_create_table_dialect_specific_rejected` 见证用例逐字节不变；SERIAL（Custom 分支）、IDENTITY（Generated 臂）Iteration 000 拒绝面不动；NOT NULL/UNIQUE/DEFAULT/CHECK/FK 既有臂不动；无 AutoIncrement 的建表计划逐字节不变（`auto_increment_column: None` 不改变既有输出形状的语义）
- Forbidden: 不在本 Iteration 消费 SERIAL/IDENTITY；不放松 PK 类型门；不改 `extract_primary_key`
- First test: 新建 `tests/auto_increment_test.rs`，`autoincrement_pk_allocates_distinct_values`（S11 形态：`CREATE TABLE t(id INTEGER PRIMARY KEY AUTOINCREMENT, b TEXT)` + 两行省略列插入 + `SELECT id ORDER BY id` 断言 `[1],[2]`——本 task 完成前 RED 现场为建表 0A000 拒绝，即先行 RED 观察）。S14 用例 `tests/planner_test.rs` 新增 `autoincrement_declaration_is_position_and_type_checked`（两形态断言，先运行观察 RED——当前两形态均报 dialect-specific 文案）。命令：`cargo test --test auto_increment_test -- --test-threads=1`（新建后）与 `cargo test --test planner_test -- --test-threads=1`
- GREEN condition: 新用例绿；S11 建表成功且计划含标记（结构断言 `CreateTableNode.auto_increment_column == Some("id")`）；S14 两形态按固定顺序拒绝；planner_test 既有用例（含 :884 方言项拒绝见证）零回归
- Verification: 上述两命令；失败含义：token 形状与调查事实不符（DialectSpecific vec 非单 keyword）→ 打印解析产物（`{:?}`）并返回 Plan
- Stop when: `AUTOINCREMENT` 解析产物不是 `DialectSpecific` 单 keyword vec，或 `extract_primary_key` 产物结构与位置校验假设不符——返回 Plan

### T5-b: 持久化与恢复——catalog 尾段与 TableMeta 单元（R7 标记、S24）

- Requirement/Scenario: R7（标记持久化）；S24（compat 读 + 跨重启保持）、S27 前半（标记经 catalog 往返）
- Depends on: T5-a（`CreateTableNode.auto_increment_column` 字段存在）
- Targets: `src/storage/catalog.rs::CatalogRow`（新增 `auto_increment: bool`）、`::serialize_catalog_row`（尾段追加）、`::deserialize_catalog_row`（compat 读）、`::read_secondary_generation_tail`（返回消费偏移或等价机制）；`src/storage/data/table_manager.rs::create_table_with_constraints`（新参数 `auto_increment: bool`，参数序在 `explicit_primary_key` 之后；CatalogRow/TableMeta 装配）、`::open_or_init`（读回）、TableMeta 全部构造点补字段；`src/executor/create_table.rs::CreateTableExecutor::next`（校验 `auto_increment_column == primary_key` 后传参）
- Current behavior: CatalogRow 无自增段；TableMeta 无自增字段
- Required behavior: 尾段格式（追加在世代尾段之后，行末 1 字节，`1` = true）：写侧 `serialize_catalog_row` 在 `write_secondary_generation_tail` 之后 push 自增字节，`total` 计算与布局 doc 注记同步；读侧顺序 = kind → explicit_primary_key（既有）→ 世代尾段（既有推断逻辑，消费偏移可知）→ 剩余恰 1 字节读为自增标记（缺失/false），旧行（该位置 0 字节或完整世代尾段）读 false——**不得**把该字节插在 explicit_primary_key 与世代尾段之间（调查事实：旧行该位置是世代尾段 count 低位，会误读）。`open_or_init` 读回 `TableMeta.auto_increment: bool` 与全新未推导共享单元；create 路径从新参数写入。执行器校验 `node.auto_increment_column != node.primary_key` 时 `StorageError::Internal`（防御，planner 已保证相等）
- Preserve: 世代尾段既有写出条件与推断语义不变（`read_secondary_generation_tail` 的防御分支保持）；非自增表的 catalog 行字节面（不含新尾段时）与既有行完全一致——新尾段仅自增表写出（false 不写、读缺省 false，与「缺段读 false」的 compat 模式一致）；`catalog.rs` 既有单测（roundtrip/legacy 读 false/世代尾段混合形）全部保持并新增自增段覆盖
- Forbidden: 不改既有尾段顺序；不给 false 写出尾段字节（避免行膨胀）；不动 `matches_catalog_row_name` 与其他读路径
- First test: `src/storage/catalog.rs` 测试模块新增 `catalog_row_auto_increment_roundtrip`（true 往返）与 `legacy_row_without_auto_increment_reads_false`（截断旧行 compat 读 false；含「世代尾段 + 无自增字节」混合形断言），先运行观察 RED（编译失败或断言失败均属 RED 现场）。命令：`cargo test --lib storage::catalog -- --test-threads=1`（若 lib 测试过滤形态不同，以 `cargo test --lib -- catalog_row_auto_increment -- --test-threads=1` 等价过滤执行）
- GREEN condition: 新旧 catalog 单测全绿；`tests/table_manager_test.rs`、`tests/schema_persistence_test.rs`、`tests/legacy_compat_test.rs` 零回归
- Verification: 上述命令；失败含义：世代尾段推断与新读序冲突（某混合形断言失败）→ 核对消费偏移机制并返回 Plan
- Stop when: 世代尾段的写出条件使「剩余恰 1 字节」推断出现歧义形态（调查事实之外的旧行形状）——返回 Plan

### T5-c: 分配面——Insert/Upsert 分配与计数器推导（R7/R8/R9、S11–S17、S23）

- Requirement/Scenario: R7、R8、R9；S11–S13、S15–S17、S23
- Depends on: T5-b（TableMeta 自增字段与单元存在）
- Targets: `src/storage/data/table_manager.rs::TableMeta`（新增 `auto_increment: bool` 与共享单元字段，形态 `Arc<Mutex<...>>`——内部表示留给 Act，可观察语义以本定义为准）；`src/executor/insert.rs::InsertExecutor::next`（分配臂）、`src/executor/upsert.rs::UpsertExecutor::prepare_row`（分配臂）；溢出错误变体（`src/storage/error.rs::StorageError` 新变体，如 `AutoIncrementOverflow { table }`，渲染 `AUTOINCREMENT counter overflow for table '{table}'`）
- Current behavior: 自增表（T5-a/b 后）主键位 NULL 落「无键行」既有路径；无分配面
- Required behavior: 分配臂（两执行器同位：DECIMAL/BLOB coerce 之后、NOT NULL 门之前）在 `table_meta.auto_increment == true` 时对主键位值分派——`Value::Null` → 取分配值 `Value::Int(next)` 替换；`Value::Int(v)` → 计数器推进 `next = max(next, v+1)`（checked；v+1 溢出即计数器耗尽）；其他变体不触碰（后续 INT 键位门照旧拒绝）。分配值获取：单元未推导时先推导——`index_manager.scan_all()` 逐键解码前 8 字节大端 i64 取数值最大，next = max+1（checked_add 溢出 → 单元置耗尽）；空树 → 1。分配时 next 越过 `i64::MAX`（含耗尽态分配尝试）→ `StorageError::AutoIncrementOverflow`（S23 点名错误、语句零副作用——分配发生在该行任何写入之前，同语句先行行已写入的按既有逐行语义保留）。会话内计数器单调不回退；未提交分配值的复用许可按 D7/S16（重启推导后允许等于 n，硬约束是表内两行不重复 + 已提交值不重分配）
- Preserve: 非自增表插入/upsert 行为逐字节不变（`auto_increment == false` 时分配臂整体不可达，门序、错误优先级、既有文案不变）；自增表上非主键位的 NULL/类型门行为不变；`coerce_datetime_write`/FLOAT 升格/DECIMAL-BLOB coerce 既有语义不变（分配在其后，被分配值是合法 Int）
- Forbidden: 不持久化计数器值；不改 MVCC/回滚协议；不动 B-Tree 结构（推导走既有 scan_all）；不给 `create_table_with_constraints` 之外的表开分配
- First test: `tests/auto_increment_test.rs` 新增 `counter_derives_from_table_max_after_reopen`（S15/S16：建表插 2 行 → close → reopen → 插 1 行断言 id=3；变体：显式 10 后 reopen 断言下一分配 11）与 `explicit_values_advance_counter`（S12/S13：显式 10 被接受，随后省略列分配 11；显式 NULL 主键位分配下一值）——先运行观察 RED（当前编译失败或断言失败）。命令：`cargo test --test auto_increment_test -- --test-threads=1`
- GREEN condition: 新用例绿；同文件 S11/S14 断言保持；`tests/upsert_test.rs` 新增或该文件内补 S17 断言（`INSERT … ON CONFLICT DO NOTHING` 含 NULL 主键位 → 分配后仲裁，`DO UPDATE` 形态同面）后全绿；`tests/insert_column_list_test.rs`、`tests/insert_select_test.rs`、`tests/subset_insert_test.rs`、`tests/key_type_conformance_test.rs`、`tests/write_type_conformance_test.rs` 零回归（InsertSelect 归一臂走同一通道的行为覆盖）
- Verification: 上述命令；失败含义：分配值重复或推导遗漏已提交行 → 核对 scan_all 解码与单元时序并返回 Plan
- Stop when: scan_all 返回的键字节布局与前 8 字节解码假设不符，或分配点门序与调查事实冲突（NOT NULL 门先于 coerce 完成等）——返回 Plan

### T5-d: dump 渲染与端到端往返（R7/S27）

- Requirement/Scenario: R7；S27（dump→restore 标记保持）
- Depends on: T5-b（catalog 标记在库）
- Targets: `src/cli/lifecycle.rs::create_table_sql`（自增表渲染 ` AUTOINCREMENT`）
- Current behavior: DDL 渲染不自增（该形态此前不可达）
- Required behavior: `table.auto_increment == true` 时在 PK 列的 ` PRIMARY KEY` 之后追加 ` AUTOINCREMENT`（渲染产物 `CREATE TABLE "t" ("id" INTEGER PRIMARY KEY AUTOINCREMENT, …)`，引号风格沿既有 quote_ident）；restore 重放该 DDL 经 T5-a 消费臂重建标记——往返闭合。非自增表输出逐字节不变（false 不渲染）
- Preserve: 非自增表的 `.schema`/`dump` 输出逐字节不变；`column_type_sql` 既有渲染不动（D8 转发改造属 Iteration 002）；design 禁止条款「改动 `.schema`/`dump` 的输出格式」按其意图（既有面无谓变更）执行——自增表是新声明面，其 DDL 必须渲染声明才能被 restore 重放恢复，此为本 Cycle 记录的方案决定（见 Risks and Notes）
- Forbidden: 不改 dump/restore 的语句回放协议（`lifecycle.rs:676-692` 既有逐语句 plan/execute 不动）；不改 `quote_ident`/类型名渲染
- First test: `tests/auto_increment_test.rs` 新增 `dump_restore_preserves_autoincrement_marker`（文件级：tempdir 库建自增表插行 → `Database` 级 dump 产物或 CLI 文本断言含 `AUTOINCREMENT` → 对第二库 restore → 再插入断言分配值接续已提交最大值 + 1）；先运行观察 RED。命令：`cargo test --test auto_increment_test -- --test-threads=1`
- GREEN condition: 新用例绿；`tests/schema_persistence_test.rs`、`tests/cli_session_test.rs`（`.schema` 复用同一渲染源）零回归
- Verification: 上述命令 + one-shot CLI 端到端（见 Cycle Verification 的 S27 行）；失败含义：渲染位置或 restore 消费断链 → 核对 DDL 文本与解析产物并返回 Plan
- Stop when: dump 产物结构使 DDL 无法无损承载声明（调查事实之外）——返回 Plan

**Invariants**

- 全部新行为以「声明生效」为界：非自增表、非 AUTOINCREMENT 方言项、SERIAL/IDENTITY、五类型 PK 矩阵行为逐字节不变（Iteration 000 accepted 面不回退）。
- 计数器不写入任何持久结构（D7）；自增表在已提交状态任意两行主键值不重复；已提交值在重启推导后不再分配。
- catalog 尾段演进遵守「旧行 compat 读免费」：缺段读 false，既有行字节面不变。
- 测试串行执行（`--test-threads=1`），不引入判定层或身份证明机制。
- 发现新的实质缺陷不就地修复：登记候选写入 Act Response（Experience Candidates），按 goal G2 路径处置。

**Acceptance**

- A1（R7/S11）：自增表建表成功、标记持久化、两行省略列插入分配 1、2 递增不重复（T5-a/T5-b/T5-c）。
- A2（R7-R9/S12–S13）：显式 Int 值被接受且其后自动分配严格大于它；显式 NULL 主键位被分配，不再落无键行（T5-c）。
- A3（R7/S14）：非 PK 列 AUTOINCREMENT 报 `AUTOINCREMENT (INTEGER PRIMARY KEY columns only)`（0A000）；TEXT PK 组合先报 `NON-INTEGER PRIMARY KEY`——顺序固定（T5-a）。
- A4（R8/S15–S16）：close→reopen 后分配值 = 已提交最大 + 1（空表从 1）；回滚场景分配值 ≥ n 且大于全部已提交值，表内两行不重复（T5-c）。
- A5（R7/S17）：upsert 含 NULL 主键位先分配后走既有仲裁，DO NOTHING 与 DO UPDATE 同面（T5-c）。
- A6（R8/S23）：计数器越过 i64::MAX 点名错误 `AUTOINCREMENT counter overflow for table '{table}'`，语句零副作用，不回绕为负（T5-c）。
- A7（R7/S24、S27）：旧行 compat 读 false；新表标记跨重启保持；dump→restore 往返标记保持且分配接续（T5-b/T5-d）。
- A8（回归）：Iteration 001 验证边界内全部目标 0 failed（T5-a–T5-d 各自命令 + 受影响回归集）。
- 映射：A1→T5-a/b/c（auto_increment_test S11 断言）；A2→T5-c（explicit_values_advance_counter）；A3→T5-a（planner_test S14 用例）；A4→T5-c（counter_derives_from_table_max_after_reopen）；A5→T5-c（upsert_test S17 断言）；A6→T5-c（溢出用例，`auto_increment_test.rs` 内 `autoincrement_counter_overflow_is_named_error`）；A7→T5-b/T5-d（catalog 单测 + dump_restore_preserves_autoincrement_marker）；A8→全部。

**Verification**

- 逐 scenario 最简直接判定（自动命令，串行）：
  - S11–S17、S23 → `cargo test --test auto_increment_test -- --test-threads=1`（新文件承载 S11/S12/S13/S15/S16/S23 断言；S17 断言落 `tests/upsert_test.rs`）。
  - S14 → `cargo test --test planner_test -- --test-threads=1`。
  - S24 → `cargo test --lib -- catalog_row_auto_increment legacy_row_without_auto_increment -- --test-threads=1`（catalog 单测）。
  - S27 → `cargo test --test auto_increment_test -- --test-threads=1`（dump_restore 用例）+ 下方 CLI 端到端。
  - 受影响回归批（一批一次调用）：`cargo test --test auto_increment_test --test planner_test --test upsert_test --test insert_column_list_test --test insert_select_test --test subset_insert_test --test key_type_conformance_test --test write_type_conformance_test --test alter_table_test --test table_manager_test --test schema_persistence_test --test legacy_compat_test --test catalog_durability_test --test decimal_blob_test --test constraint_enforcement_test --test default_declaration_test --test executor_test -- --test-threads=1`。
  - CLI 端到端（真实入口，完成判据一部分；`cargo build --bin rtsql` 后以 `target/debug/rtsql` 执行，断言退出码与输出文本）：S11 建表+两行插入+SELECT（`:memory:`）→ id 1、2；S12 显式 10 后再插 → 11；S14 两拒绝形态 → 0A000 点名文案；S15 重启链：临时目录文件库两进程——进程 1 建表插 2 行退出，进程 2 再插 1 行 SELECT 断言 3；S27 dump→restore：进程 1 建自增表插 2 行，`rtsql dump <db>` 输出含 `AUTOINCREMENT`，`rtsql restore <db2>`（stdin 管道，单步管道属现成通用工具用法）后进程 3 向 db2 再插行断言接续 3。
  - 通过依据：每批 cargo 退出码 0 且 `test result:` 摘要 failed 计数为 0；CLI 各调用退出码与文本符合上列断言；输出长时只保留能判断结果的行。
- 沿用规则：Iteration 000 的回归结论不沿用入本批（本 Iteration 修改 TableMeta 构造与 catalog 行格式，受影响面重跑是计划内回归，非重复验证）；S14 的两形态 RED 观察可沿用 T5-a First test 首跑。

**Gate 2 Readiness**

Gate 2 全部 PASS（2026-11-29）：Step 5 审查 11 项逐项通过（无 TBD/TODO；无未批准裁剪——dump 渲染面是 T5 既有行为承诺「dump→restore 自增标记保持」的必要面，由本 Cycle 补查定位并载入执行依据，非范围扩大；tasks.md Iteration Map 与 design D5–D7（含 D6 渲染补记、D9 为 004 增补新增不涉本 Cycle）一致；Current-State Evidence 出自本轮 Plan 独立读码（HEAD `3cce00b`）与 Iteration 000 未失效验证结论，行号逐一核对；四个执行依据完整含 Targets/行为/Preserve/Forbidden/First test/GREEN/Stop when；调用者、影响面与测试入口已定位（TableMeta 8 构造点、CatalogRow 7 构造点、分配点门序、世代尾段兼容性关键事实、create_table_sql 三消费面）；无无关范围；Iteration Map 覆盖完整、平衡审计不受影响、收尾分级沿用 Iteration 001 验证边界（默认档 + CLI 端到端入完成判据）；Act 只读公共规则与本文件即可建立先行测试；非实质未知项全部留在 Risks and Notes；验证直接判定且无身份机制/判定层）；RTM 无 Missing、无 Simplified（R7/R8/R9 映射不变，新增行见 tasks.md RTM；S27 映射随本 Cycle 登记）；设计闭合（尾段位置、校验顺序、分配点、溢出通道均已定）；Persisted Evidence none。计划批准依据：goal 派发授权声明（Gate 2 检查点按注入范围视为批准，检查标准未降低）。无 BLOCKED、无 SKIPPED。

**Risks and Notes**

- catalog 尾段与世代尾段的兼容性是本 Iteration 唯一的格式语义风险：调查事实已确认「显式 PK 字节后存在变长世代尾段」，新字节位置（行末、世代尾段之后）与读序（世代尾段先消费、剩余恰 1 字节读标记）由 T5-b 固定；T5-b Stop when 覆盖意外行形状。
- S16 的「分配值可等于 n」是许可性语义（D7 裁定）：测试断言硬约束（两行不重复 + 大于全部已提交值），不断言「必然复用」——PK 索引是否随 MVCC 回滚收缩属内部行为，两种内部形态都满足 Acceptance。
- 计数器单元内部表示（未推导/就绪/耗尽三分或等价）为非实质选择，留给 Act；溢出行为的可观察面由 T5-c 固定。
- 推导成本：每 open 每自增表首次分配一次 O(树规模)（D7 性能备注）；不触发于纯 SELECT。可接受，不在本 change 优化。
- alter 路径（add/drop column、索引替换）共享同一单元 Arc——共享是对齐 narrowing 先例的同表状态语义；本 Iteration 验证不含 alter 自增表组合（ALTER TABLE 与自增的交互无既有合同、无对应 requirement），组合行为不纳入 Acceptance（诊断边界： alter 路径回归失败若与共享单元相关，返回 Plan）。
- 本 Iteration 无 `required` Persisted Evidence（Mode: none）：命令、结果与符号写入 Act Response 即可。
- Act Response 的 Experience Candidates 记录发现的实质缺陷候选（G2 路径）；普通测试失败与 Minor finding 不登记。

## Act Response

- Status: reported

### 实际改动

**T5-a 声明面**

- `src/executor/plan.rs`：`ColumnConstraint` 新增 `AutoIncrement` 变体（无携带值）；`CreateTableNode` 新增 `auto_increment_column: Option<String>`；`to_schema_column` 的约束匹配补 `AutoIncrement => {}`（标记不经列 schema 携带）。
- `src/parser/planner/ddl_dml.rs`：`extract_column_constraints` 的 `DialectSpecific(tokens)` 臂改为——tokens 恰为单 `AUTOINCREMENT` keyword（`Token::Word(word)` 且 `word.keyword == Keyword::AUTOINCREMENT`，sqlparser 0.44 的 `DialectSpecific` 载荷是 `Token::Word` 不是 `Token::Keyword` 变体）→ 产出 `ColumnConstraint::AutoIncrement`；其余方言 token（含 MySQL 拼写 `AUTO_INCREMENT`）维持既有 `UnsupportedConstraint("dialect-specific column options")`。`build_create_table` 在 PK 类型门之后插入位置校验：AutoIncrement 列必须等于 `extract_primary_key` 产物，否则 `UnsupportedConstraint("AUTOINCREMENT (INTEGER PRIMARY KEY columns only)")`（0A000）；相等则装配 `auto_increment_column = Some(pk 列名)`。

**T5-b 持久化面**

- `src/storage/catalog.rs`：`CatalogRow` 新增 `auto_increment: bool`；`serialize_catalog_row` 在 `write_secondary_generation_tail` **之后**行末 push 1 字节（仅 true 写，false 不写——非自增行字节面与旧版一致），`total` 计入；`read_secondary_generation_tail` 改为返回消费字节数 `usize`（防御分支返回 0，成功返回 `off`，防御语义不变）；`deserialize_catalog_row` 读序 = kind → explicit_primary_key → 世代尾段（按消费偏移）→ 剩余恰 1 字节读为标记（缺失/非 1 读 false）；视图行（`insert_view_row`）与测试 `sample_row` 夹具补 `auto_increment: false`。
- `src/storage/data/table_manager.rs`：`TableMeta` 新增 `auto_increment: bool` 与 `auto_increment_counter: Arc<Mutex<AutoIncrementCounter>>`（三分形态 `Unseeded | Ready(next) | Exhausted`，非实质内部表示按 Plan 留给 Act 的授权选定）；8 个构造点补字段——clone helper、alter_add_column、replace_index_manager、replace_recovery_indexes、register_secondary_index、take_secondary_index 六个同表重建路径共享 `old.auto_increment_counter.clone()`（narrowing 先例同型），create 与 open_or_init 给全新 `Unseeded` 单元；`create_table_with_constraints` 新参数 `auto_increment: bool`（参数序在 `explicit_primary_key` 之后），CatalogRow 装配；legacy wrapper `create_table` 传 false。
- `src/executor/create_table.rs`：`CreateTableExecutor::next` 校验 `auto_increment_column != primary_key` 时 `StorageError::Internal`（防御），以 `node.auto_increment_column.is_some()` 传参。
- 编译器引导补参（全部传 `false`，行为不变）：`src/pipeline.rs:1150` CTAS 调用点、`src/cli/lifecycle.rs` 测试夹具 `table()`、`tests/sort_merge_join_test.rs`、`tests/cli_test.rs`（4 处）、`tests/constraint_enforcement_test.rs`、`tests/datetime_type_test.rs`、`tests/keyless_eq_routing_test.rs`、`tests/executor_test.rs`（2 处 `CreateTableNode` 夹具）、`src/storage/data/table_manager.rs` 测试模块（7 处调用 + 1 处 CatalogRow 字面量）。

**T5-c 分配面**

- `src/storage/data/table_manager.rs`：`AutoIncrementCounter` 枚举 + `auto_increment_advance_from` helper；`TableMeta` 新增 `pub(crate) async fn auto_increment_assign(&self, pk_value)`（`Value::Null` → 分配返回 `Some(v)`；`Value::Int(v)` → 推进返回 `None`；其他变体 `None` 不触碰）、私有 `auto_increment_allocate`（Unseeded 先推导 + 二次加锁吸收并发安装；Exhausted/越过 i64::MAX → `AutoIncrementOverflow`）、`auto_increment_advance`（`next = max(next, v+1)` checked，溢出置 Exhausted 不报错；Unseeded 先推导——不推导的会话内小显式值会把计数器锁在已提交大值之下）、`auto_increment_derive`（`scan_all` 逐键取前 8 字节大端 i64 数值最大，`next = max+1`，空树 → `Some(1)`，max = i64::MAX → `None` 耗尽）。
- `src/storage/error.rs`：`StorageError::AutoIncrementOverflow { table }`，Display `AUTOINCREMENT counter overflow for table '{table}'`（执行期既有 None-SQLSTATE 通道，映射不改）。
- `src/executor/insert.rs`：`InsertExecutor::next` 分配臂——DECIMAL/BLOB coerce 之后、NOT NULL 门之前（同位）；`if table_meta.auto_increment` 门控。
- `src/executor/upsert.rs`：`prepare_row` 改 async（唯一调用点 `:765` 补 `.await`），同位分配臂插在 DECIMAL/BLOB coerce 之后、NOT NULL 门之前，分配先于仲裁；前置门 doc 注记同步。

**T5-d dump 渲染面**

- `src/cli/lifecycle.rs`：`create_table_sql` 在 INTEGER PK 列的 ` PRIMARY KEY` 之后按 `table.auto_increment` 追加 ` AUTOINCREMENT`（引号/类型渲染不动；非自增表输出逐字节不变）。

**测试**

- 新建 `tests/auto_increment_test.rs`（6 用例）：`autoincrement_pk_allocates_distinct_values`（S11）、`explicit_values_advance_counter`（S12/S13）、`counter_derives_from_table_max_after_reopen`（S15/S16 含显式 10 变体）、`autoincrement_counter_overflow_is_named_error`（S23 边界可分配 + 点名溢出 + 零副作用）、`dump_restore_preserves_autoincrement_marker`（S27，dump/restore 子进程 + stdin 管道）、`rollback_allocation_stays_above_committed`（A4 回滚硬约束）。
- `tests/planner_test.rs`：新增 `autoincrement_declaration_is_position_and_type_checked`（S14 两形态顺序）、`autoincrement_plan_carries_auto_increment_column`（计划标记结构断言）。
- `tests/upsert_test.rs`：新增 `upsert_null_pk_slot_allocates_before_arbitration`（S17，DO NOTHING / DO UPDATE / 无冲突三面）。

### 与计划的偏差

1. **（Plan 遗漏，非实质）`create_table_with_constraints` 调用者清单不全**：Plan Context 列出执行器 + legacy wrapper + table_manager 测试 7 处；实际另有 CTAS（`pipeline.rs:1150`）与 4 个测试文件 7 处调用、`executor_test.rs` 2 处 `CreateTableNode` 夹具。编译器引导定位（T5-b Target 本就注明「编译器引导补字段」），全部传 `false`，非自增行为面不变。
2. **（实现缺陷，先行测试抓到后当轮修复）空树推导语义合并**：初版 `auto_increment_derive` 返回 `max.and_then(checked_add)`，把「空树 max=None」与「max=i64::MAX 耗尽」合并为 `None`——空表首次分配被误判耗尽直接报溢出（auto_increment_test 首轮 4 例全 RED）。修正为 `match max { None => Some(1), Some(m) => m.checked_add(1) }`，两种 None 语义显式分岔。
3. **（First test 断言与执行依据冲突，按执行依据修正断言）S17 期望值**：初版断言无冲突路径分配 id=3（期待丢弃分配值复用）；实现给出 id=4。Task Definition 明文「会话内计数器单调不回退；未提交分配值的复用许可按 D7/S16（重启推导后允许等于 n）」且 Forbidden 不改回滚协议——DO NOTHING/DO UPDATE 丢弃的分配值不复用是执行依据语义，修正断言为 4 并注明分配序（1 落行、2/3 丢弃、4 落行）。
4. **（First test 之外的补充用例，GREEN 条目要求承载）** `autoincrement_plan_carries_auto_increment_column`：GREEN 条目要求「计划含标记（结构断言 `CreateTableNode.auto_increment_column == Some("id")`）」，该断言需新字段存在才可编译（编译失败形态会阻塞同文件其余用例的 RED 观察），随实现同一变更引入；RTM 尾注允许 First test 命名/承载微调。
5. **（A4 验收覆盖增补）`rollback_allocation_stays_above_committed`**：A4 文本含「回滚场景分配值 ≥ n 且大于全部已提交值，表内两行不重复」，named First test 未含回滚子句；补一条进程内验证（无产品代码变更，T5-c 实现已过 RED→GREEN）。进程内无 BEGIN/ROLLBACK SQL 语句通道（`0A000` 既有拒绝），走 `Database::begin/execute_in_tx/rollback`（explicit_tx_test 同通道）。
6. **（执行环境）行号漂移**：Plan Context 行号基于 `3cce00b`，实现按符号定位，未依赖行号；非实质。
7. **（验证采集缺陷，非行为失败）回归批首跑输出未捕获**：受影响回归批第一次后台运行命令漏 `2>&1`，cargo 退出 0 但摘要未被观察——无观察即无结论，整批复跑一次完成采集（非重复增强信心）。另有批量补参脚本在 7 处带尾逗号调用点产生 `false,,` 编译错误，当场逐处修正后批次才可运行。

### 自检发现（Gate 3）

- 已修复：偏差 2（空树推导）、偏差 3（S17 断言）、偏差 5（A4 回滚覆盖）、批量补参双逗号（7 处）。
- 遗留 Minor：无。
- Preserve 逐项核对：`AUTO_INCREMENT` 见证用例逐字节未动（`test_create_table_dialect_specific_rejected` 在 planner_test 112/0 中保持绿）；SERIAL（Custom 分支）、IDENTITY（Generated 臂）、TEMP、非 INTEGER PK 类型门四个 Iteration 000 拒绝面零改动；世代尾段写出条件与推断语义不变（仅返回值新增）；非自增表 catalog 行字节面不变（false 不写尾段）；非自增表插入/upsert 分配臂不可达；`AUTO_INCREMENT` 拼写维持拒绝；无身份证明机制、无判定层。

### 验证命令与实际结果（全部真实运行，串行）

1. **T5-a RED**：`cargo test --test auto_increment_test --test planner_test -- --test-threads=1` → auto_increment_test `autoincrement_pk_allocates_distinct_values` FAILED（`Plan error: Unsupported constraint: dialect-specific column options` 0A000，建表拒绝即计划点名的 RED 现场）；planner_test 单独跑 110 passed + `autoincrement_declaration_is_position_and_type_checked` FAILED（两形态均报 dialect-specific 文案）。
2. **T5-a GREEN**：`cargo test --test planner_test -- --test-threads=1` → **112 passed 0 failed**（新增 2 用例绿；方言拒绝见证与 NULL/COMMENT 见证保持）。
3. **T5-b RED**：`cargo test --lib -- catalog_row_auto_increment legacy_row_without_auto_increment -- --test-threads=1` → 编译失败 `E0609 no field auto_increment`（计划允许的 RED 形态）。
4. **T5-b GREEN**：同过滤命令 → **2 passed 0 failed**（558 filtered）；`cargo test --test table_manager_test --test schema_persistence_test --test legacy_compat_test -- --test-threads=1` → **16/0、8/0、6/0**。
5. **T5-c RED**：`cargo test --test auto_increment_test --test upsert_test -- --test-threads=1` → auto_increment_test 4 FAILED（分配断言：ids 落 NULL 无键行）；upsert_test `upsert_null_pk_slot_allocates_before_arbitration` FAILED（`SELECT id WHERE code=2` left Null）。
6. **T5-c GREEN**：derive 修正后 `cargo test --test auto_increment_test …` → 4/0；S17 断言按执行依据修正后 upsert_test **33 passed 0 failed**；insert 族零回归一批 `--test insert_column_list_test --test insert_select_test --test subset_insert_test --test key_type_conformance_test --test write_type_conformance_test -- --test-threads=1` → **7/0、10/0、8/0、6/0、33/0**（InsertSelect 归一臂走同一通道的行为覆盖）。
7. **T5-d RED**：`cargo test --test auto_increment_test dump_restore_preserves_autoincrement_marker -- --test-threads=1` → FAILED（dump 产物 `CREATE TABLE "t" ("id" INTEGER PRIMARY KEY, "b" TEXT);` 缺 AUTOINCREMENT）。
8. **T5-d GREEN**：`cargo test --test auto_increment_test -- --test-threads=1` → 5/0（当时 5 用例）；`cargo test --test schema_persistence_test --test cli_session_test -- --test-threads=1` → **8/0、46/0**（`.schema` 复用同一渲染源零回归）。
9. **受影响回归批（Iteration Plan 点名 17 目标，一批一次调用，`--test-threads=1`）**：`cargo test --test auto_increment_test --test planner_test --test upsert_test --test insert_column_list_test --test insert_select_test --test subset_insert_test --test key_type_conformance_test --test write_type_conformance_test --test alter_table_test --test table_manager_test --test schema_persistence_test --test legacy_compat_test --test catalog_durability_test --test decimal_blob_test --test constraint_enforcement_test --test default_declaration_test --test executor_test -- --test-threads=1` → cargo 退出 0，17 条 `test result:` 摘要全部 **0 failed**，合计 **331 passed**（16,5,4,26,8,14,39,7,10,8,16,112,8,6,6,33,13；无 FAILED 行）。该批之后仅 auto_increment_test 增补 1 用例（A4 回滚，test 文件局部），该目标以补跑结果为准：`cargo test --test auto_increment_test -- --test-threads=1` → **6 passed 0 failed**；其余 16 目标改动面未变化，批内结论沿用。
10. **CLI 端到端（`cargo build --bin rtsql` 后 `target/debug/rtsql` 真实入口，断言退出码与输出文本）**：
    - S11（`:memory:` 会话 4 语句 stdin 管道）：退出码 0，输出 `{"affected_rows":0} {"affected_rows":1} {"affected_rows":1} {"columns":["id"],"rows":[[1],[2]]}`。
    - S12（`:memory:`：显式 10 → 再插 → 点查）：退出码 0，`{"rows":[[11]]}`。
    - S14（one-shot 两形态）：两形态退出码均 3，stderr 含 `NON-INTEGER PRIMARY KEY` + `0A000` 与 `AUTOINCREMENT (INTEGER PRIMARY KEY columns only)` + `0A000`。
    - S15（临时目录文件库两进程：`rtsql new` → 进程 1 会话建表插 2 行 EOF 退出 → 进程 2 会话再插 1 行 + 点查）：两进程退出码均 0，进程 2 输出 `{"rows":[[3]]}`。
    - S27（进程 1 建自增表插 2 行 → `rtsql dump` 退出 0 且产物含 `CREATE TABLE "t" ("id" INTEGER PRIMARY KEY AUTOINCREMENT, "b" TEXT);` → `rtsql new` 第二库 → `rtsql restore <db2> -` stdin 管道退出 0 → 进程 3 向 db2 再插行点查）：退出码均 0，`{"rows":[[3]]}`（分配接续已提交最大 + 1）。

### Acceptance 满足情况

- A1（S11）✓ 用例 + CLI；A2（S12/S13）✓；A3（S14 顺序固定）✓ 用例 + CLI 两形态；A4（S15/S16 含回滚硬约束）✓ 两用例 + CLI；A5（S17 DO NOTHING/DO UPDATE 同面）✓；A6（S23 点名溢出 + 零副作用 + 不回绕）✓（边界值 i64::MAX 可分配，其后分配点名）；A7（S24 compat 读/跨重启 + S27 往返）✓（catalog 单测 2 例 + dump_restore 用例 + CLI）；A8（验证边界内 0 failed）✓（第 9、10 条）。

### Persisted Evidence

- none（Plan 设定；命令与结果如上，无白名单情形）。

### Experience Candidates

- None（本 Cycle 未发现 change 范围外的实质缺陷；沿用既有 Runbook 两件——`m19-batched-full-regression.md` 的串行分批纪律与 `in-process-reopen-testing.md` 的 close→reopen 夹具，均按配方一次成功，不构成新候选）。

### 未解决问题

- 无阻塞。待 Plan Review 独立核对完整 diff（Act 自检不能替代）。

## Plan Review

- Review Result: accepted

**Findings**

独立检查完成：完整阅读 `c47d5ed` diff（20 文件，+957/−22），Act Response 声明与代码逐项核对一致；派发注记的六个关注点全部核实。

偏差分类（对照 Act Response「与计划的偏差」1–7）：

1. 偏差1（调用者清单不全）——**Plan 遗漏**，非阻塞：`create_table_with_constraints` 实际调用面比 Plan Context 多 CTAS 与 4 个测试文件 7 处、`executor_test.rs` 2 处夹具；编译器引导定位、全部传 `false`，行为面不变。记为流程学习项，无需修复。
2. 偏差2（空树推导误判耗尽，先行测试抓到后当轮修复）——**非阻塞**：初版 `max.and_then(checked_add)` 合并「空树 None」与「i64::MAX 耗尽 None」两种语义；修正后 `auto_increment_derive` 显式 `match max { None => Some(1), Some(m) => m.checked_add(1) }`（已读码确认），TDD 流程按预期工作。
3. 偏差3（S17 断言 3→4）——**Act 偏离**（初版断言与执行依据冲突后按执行依据修正），非阻塞，**不是测试放水**：Task Definition T5-c 明文「会话内计数器单调不回退；未提交分配值的复用许可按 D7/S16（重启推导后允许等于 n）」且 Preserve 禁改 MVCC/回滚协议——DO NOTHING/DO UPDATE 是非回滚丢弃，会话内不复用；id=4（1 落行、2/3 丢弃、4 落行）是执行依据语义，初版断言期待复用才是偏离。测试注释已注明分配序。
4. 偏差4（结构断言用例随实现引入）——非阻塞：GREEN 条目本就要求计划标记结构断言，该断言需新字段可编译；RTM 尾注允许承载微调。
5. 偏差5（A4 回滚用例增补）——非阻塞：A4 文本含回滚硬约束，named First test 未覆盖；无产品代码变更，`rollback_allocation_stays_above_committed` 断言「回滚行消失、表内无重复、分配值大于全部已提交值」与 A4 一致。
6. 偏差6（行号漂移）——非实质，Act 按符号定位。
7. 偏差7（回归批首跑输出未捕获，整批复跑一次）——**验证采集缺陷，符合公共规则›验证 复核条款**：首跑无观察即无结论（cargo 退出 0 但摘要不可见），不存在「已通过的验证被重复」；一次复核完成采集并已在 Response 注明。非阻塞。

六项关注点独立核实（读 diff + 只读 grep，不重跑 Act 已通过验证）：

- ① **catalog 尾段位置兼容性**：serialize 在 `write_secondary_generation_tail` 之后行末 push 标记字节（仅 true 写，`total` 计入，`debug_assert` 校验）；`read_secondary_generation_tail` 改返回消费字节数（防御分支返回 0、推断语义不变）；deserialize 读序 = kind → explicit_primary_key → 世代尾段（按消费偏移）→ 剩余恰 1 字节读标记（值非 1 读 false）。旧行在 explicit_primary_key 之后只有 0 字节或完整世代尾段（≥4 字节）两种形态，不存在 1 字节剩余——推断无歧义；G 格式（含世代尾段）旧行与截断旧布局行读 false 已有单测覆盖（`catalog_row_auto_increment_roundtrip` 混合形往返、`legacy_row_without_auto_increment_reads_false` 三形态）。G1/G2/G3 旧格式读路径兼容成立。
- ② **Arc 计数器单元共享闭合**：六个同表重建路径全部 `old.auto_increment_counter.clone()`——`narrowed_meta` helper、`alter_add_column`、`replace_index_manager`、`replace_recovery_indexes`、`register_secondary_index`、`take_secondary_index`；create 与 `open_or_init` 全新 `Unseeded` 单元。与 narrowing 先例同型，闭合。
- ③ **upsert `prepare_row` 改 async 调用面**：grep 确认全文件唯一调用点（`Executor::next` 内 :780）已补 `.await`，无其他调用者；错误面优先级由镜像门序结构性保持。
- ④ **两种 None 分岔与溢出零副作用**：分岔见偏差2；`auto_increment_allocate` 在锁内先行推进、错误返回先于该行任何写入；`auto_increment_advance` 显式 i64::MAX 插入成功（溢出置 Exhausted 不报错）、其后分配点名 `AutoIncrementOverflow`；测试断言溢出插入零副作用（表内行数不变）。
- ⑤ **S17 断言修正授权**：见偏差3，属执行依据语义而非放水。
- ⑥ **首跑复跑合规**：见偏差7。

非阻塞 Minor finding：

- M1：`table_manager.rs` 六处重建路径结构体字面量中 4 处在 `auto_increment_counter: old.auto_increment_counter.clone(),` 后多出一行空行（表面格式，不影响行为与编译）。
- M2：Plan Context 调用者清单不全（偏差1 的 Plan 侧根因），后继 Iteration 展开时调用面盘点以编译器引导为底、人工清单为辅。

**Acceptance Gaps**

（无——A1–A8 全部满足：测试文件与断言逐一读码核对存在且与 Acceptance 映射一致；验证结论沿用 Act Response 第 9、10 条——受影响回归批 17 目标 331 passed 0 failed、auto_increment_test 补跑 6/0、CLI 端到端 S11/S12/S14/S15/S27 全过，来源 `c47d5ed` Act Response，覆盖未变化。）

**Evidence**

- 完整 diff：`git show c47d5ed`（20 文件逐一阅读）；关键符号核对——`CatalogRow.auto_increment`、`serialize/deserialize_catalog_row` 尾段顺序、`read_secondary_generation_tail` 返回值、`TableMeta.auto_increment_assign/allocate/advance/derive`、`AutoIncrementCounter` 三分形态、六个重建路径 clone、`InsertExecutor::next`/`UpsertExecutor::prepare_row` 分配臂同位（DECIMAL/BLOB coerce 后、NOT NULL 门前）、`create_table_sql` 渲染臂、`extract_column_constraints` AUTOINCREMENT 消费臂与 `build_create_table` 位置校验。
- `tests/auto_increment_test.rs` 6 用例、`tests/planner_test.rs` 新增 2 用例、`tests/upsert_test.rs` S17 用例断言与 Acceptance 映射逐一核对。
- 验证结论沿用（公共规则›验证）：Act Response 第 1–10 条全部真实运行记录，本 Review 未重跑任何已通过验证。

**Follow-up Decision**

接受：既有 Acceptance 全部满足，全部偏差非阻塞，无需当前 Cycle 修复、无需 rework/replan。M1 为表面格式 Minor，不构成返工理由（公共规则›迭代 Review 分类：只有不阻塞 Acceptance 的 Minor finding → accepted）。

**Iteration Plan Update**

（无——Map 不变。）

**Next Cycle**

None

**Next Iteration**

`iterations/002-system-tables/000-initial.md`（Status: ready，Gate 2 PASS；同一提交展开）
