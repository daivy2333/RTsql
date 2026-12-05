# Iteration 002 / Cycle 000: 非 INT 单列 UNIQUE 与组合 UNIQUE

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T7, T8, T9
- Inherited scope: proposal 的 R1–R10 与 S1–S17、默认假设 A1–A5；design 的 D1–D10；Iteration 000 已交付的派生基座（`Value::derive_index_key` 切片形态组合可用、`canonical_key_bytes`、`key_columns_match`、`StorageError::InvalidKeyValue`）与计划期主键放开；Iteration 001 已交付的恢复显式性分支、`extract_index_keys_with_pk_value`、跨链按完整值判重形态、dump PK 渲染门、`pk_probe` 定位核验先例
- Excluded scope: 二级索引面（Iteration 003）、差分白名单/legacy fixture/全量回归（Iteration 004）

**Objective**

非 INT 单列 `UNIQUE` 与组合 `UNIQUE` 可声明、随库持久，并在全部写入口生效：重复拒绝零副作用、NULL 豁免、UPSERT 仲裁与 REPLACE 语义正确；崩溃恢复与 dump/restore 后唯一性保持；旧行（无扩展节）的 INT positional 唯一行为逐字节不变。

**Investigation Facts**

- Starting point: change 分支 HEAD `bd87561`（Iteration 001 Cycle 000 最终 Act Response，Plan Review: accepted——本轮写入）。已交付并可依赖（来源：Iteration 001 Cycle 000 Act Response 与 accepted Review，覆盖未变化）：统一派生入口 `Value::derive_index_key(columns, values)`（全 INT 既有编码、含非 INT 标签+长度+规范字节整体哈希、NULL→None、NaN→None，切片形态天然支持多列组合，`src/executor/value.rs`）、`canonical_key_bytes`、`key_columns_match`、`StorageError::InvalidKeyValue`；显式性分支先例（恢复 `extract_pk_key_for_value`、运行期 `derive_pk_key_legacy`）；回表核验先例（`read_visible_row_values`/`pk_value_matches` 于 `src/executor/insert.rs:116-160`、`pk_probe` 定位核验于 update/delete/index_scan）；恢复跨链按完整值判重形态（`rebuild_pk_indexes` PK 位，`recovery.rs:1783` 一带）；dump PRIMARY KEY 渲染门先例（`create_table_sql`，`explicit_primary_key || Int`）。验证结论沿用：lib 608 绿；恢复 22、工具面 11+162+2、定位 42 串行全绿；真实 CLI dump→restore→check 端到端通过。
- Current-State Evidence:
  - **T7 catalog 与承载面**
    - catalog 表行尾段读序：kind → explicit_primary_key（`catalog.rs:1439` 写、`:1737` 读）→ 二级世代尾段（`:1440`/`:1755`，缺失返回消费 0）→ 约束节（MS63，非空才写、`≥4` 字节判节、条目解析失败整节读空）→ 自增标记（MS61，true 末尾 1 字节、`:1457`/`:1762-1772` 五形态互不歧义判别）。D5 扩展唯一约束节追加在自增之后成为新末节；非空节至少 `4 + n×7` 字节（u32 count + n×(u32 root + u8 gen + u16 col_count + 列序号)），与旧 1 字节自增尾不歧义。
    - `CatalogRow`（`catalog.rs:117-140` 一带）现承载 `unique_roots: Vec<u32>`（MS23 尾段，positional 语义）与列行 `unique: bool` 标志；新增扩展节字段随行尾段编码（`:1389-1461` 总长与 `debug_assert` 同步扩展）。
    - 建表路径 `create_table_with_constraints`（`table_manager.rs:1204` 起）：qualifying 判据 `unique && Int && != pk_index`（`:1294`），逐列建专属树、root 写 `unique_roots`（`:1310`）；非 INT unique 标志列现不建索引（`:1287` 注释）。
    - 打开路径 `open_or_init`（`table_manager.rs:1091-1124`）：`unique_roots` 非空时按 qualifying 计数匹配（不符 → Internal error `:1109-1116`），按升序列序装配 `unique_indexes: Vec<(usize, Arc<IndexManager>)>`（`:523`）。两处合格判据（`open_or_init` 与 `rebuild_pk_indexes`）即 design 风险节记录的双实现——本 Iteration 都改为「旧 positional 规则 + 扩展节」同源。
    - 计划期点名拒绝：列级非 PK 非 INT UNIQUE（`ddl_dml.rs:1630` "UNIQUE (INT columns only)"）、组合 UNIQUE（`:1638` "composite UNIQUE (single-column UNIQUE only)"）、表级单列映射折叠列标志（`:1641-1662`）。放开后多列登记进 CreateTableNode 语义（列标志折叠只覆盖单列；组合需节点携带——`CreateTableNode`（`plan.rs`）列定义携 `unique` 标志，组合 UNIQUE 表级约束需新增携带位）。
    - 计划注册：`set_table_unique_columns`（`planner/mod.rs:404`）现 `Vec<usize>`；D6 要求扩展为携带列清单与列类型。消费点：UPSERT conflict target 门（`ddl_dml.rs:621`，`cols.contains(&pos)`）。
    - 承载形态统一为多列项（每项携列清单；positional 单列 = 单元素清单）——消费面单一循环路径，避免两套判定（同 design D4 备选否决逻辑）。结构选择（tuple 扩展 vs 新 struct）非实质，由 act 决定；判据是全部消费点按列清单派生与核验。
  - **T8 写路径面**
    - INSERT 唯一预检（`insert.rs:435-450`）：逐唯一列 `to_key` INT 字节查专属索引、NULL 豁免、非 NULL 不可键控值 `KeyTypeMismatch { expected: "INT" }`（2.4/Plan Review F1 语义，D7 要求 expected 按声明类型生成）。
    - UPSERT（`upsert.rs`）：DO NOTHING 仲裁 `:236-250`、`:329-341`（PK 经 `pk_duplicate_exists`、唯一列 `to_key` search）、DO UPDATE `:474-568`（unique_old_values 快照 + `:566-568` 换指）、REPLACE `:693-695`、`:760-773`、`:866`；conflict target 门 `ddl_dml.rs:610-630`。
    - UPDATE rekey 唯一维护（`update.rs:355-389`、`:555`）：unique_old_values 快照、旧键删除新键预检插入。
    - DELETE 唯一条目清理（`delete.rs:74` 快路径、`:101` 唯一键提取）。
    - 六写口汇聚：INSERT…SELECT 经 `normalize_insert_select` 归一 InsertNode（`pipeline.rs:636`）；`CALL write_row`（`pipeline.rs:2957` 起）经共享行写门（Iteration 000 已把 PK 门铺到六口，同型扩展唯一门）。
  - **T9 恢复与工具面**
    - 恢复 qualifying 集合（`recovery.rs:1550-1565`）：`unique && Int && != pk_index` 升序；`extract_index_keys_with_pk_value` 唯一位仍 `to_key`（`:463-472`，Iteration 001 注释已标注「Iteration 002 扩唯一约束时再动」）；`rebuild_pk_indexes` 唯一判重 `unique_entries: Vec<HashMap<Vec<u8>, RowId>>` 按键字节（`:1757` 一带）——改按完整值判重（同 PK 位本轮已交付的形态：碰撞值都建条目、同值跨链 RedoFailed）。
    - 回滚通道（`transaction/manager.rs:672`、`:741`）经 `extract_index_keys` 单一派生源——唯一位派生化后自动覆盖，签名不变（Iteration 001 同款核对）。
    - dump UNIQUE 渲染门（`lifecycle.rs:1245-1248`，Int only + 注释「Non-integer UNIQUE … never indexed」）；表级组合 UNIQUE 无渲染位（dump 现不输出表级约束）。`tests/cli_test.rs::non_integer_unique_stock_dump_roundtrips_without_the_constraint`（`:1797`）断言 UNIQUE 不渲染——行为翻转后期望随 D10 更新（归属本 task）；`test_dump_pk_rendering_matches_enforced_semantics`（隐式/INTEGER PK 形态）期望保持。
- Code and Critical Path: 声明链 DDL → 计划门放开 → create_table_with_constraints 建树 + catalog 扩展节；打开链 catalog 行 → open_or_init → TableMeta 多列唯一承载 → 计划注册；写链六写口 → 派生 + search_all 预检 + 条目维护；恢复链 WAL redo → qualifying 集合 → extract 唯一位 → 重建判重；工具链 catalog 行 → create_table_sql → dump → restore 重放建表。

**Task Definitions**

### T7: catalog 扩展唯一约束节与 TableMeta 多列唯一可用（含计划期放开）

- Requirement/Scenario: R2、R3 / S3、S4、S15（UNIQUE 放开部分）
- Depends on: None（派生基座与显式性分支已交付）
- Targets: `src/storage/catalog.rs`（`CatalogRow` 扩展节字段、编码 `:1389-1461`、解码尾段判别 `:1742-1774`）、`src/storage/data/table_manager.rs`（`create_table_with_constraints` qualifying 与建树 `:1285-1311`、`open_or_init` 装配 `:1091-1124`、`TableMeta.unique_indexes` 承载形态多列化 `:523` 及 clone/重排/丢弃列交互点 `:343-439`、`:1766`、`:1920-1991`）、`src/parser/planner/ddl_dml.rs`（点名拒绝移除 `:1619-1665`、组合 UNIQUE 携带进 `CreateTableNode`）、`src/parser/planner/mod.rs`（`table_unique_columns` 携带列清单与类型，D6）
- Current behavior: 非 INT 列级 UNIQUE 与组合 UNIQUE 计划期点名拒绝；唯一索引承载为单列位 `(usize, Arc<IndexManager>)`，qualifying = `INT ∧ unique ∧ 非 PK`；非 INT unique 标志列不建树不登记；catalog 无扩展唯一约束节。
- Required behavior: 列级非 INT UNIQUE 与组合 `UNIQUE(a, b)` 建表成功； qualifying 集合 = 旧 positional 规则 + 扩展节登记项（每项携列清单，positional 单列 = 单元素清单的统一多列形态）；建表为每个登记项建专属树并把 `u32 root | u8 generation | u16 col_count | col_count × u32 col_index` 追加在自增标记之后；打开按同一节装配；旧行（无节）解析与行为不变（`unique_roots` 段格式、位置与 positional 判据不变）；节缺失读空降级、条目截断整节读空（自增标记不误读，沿用五形态判别扩展）；计划注册携带列清单与列类型；UPSERT conflict target 单列门语义保持（组合组件列不自动成为合格 target）。T7 完成后 T8 之前存在「可声明、未生效」的 Iteration 内半态：非 INT 值写入仍走现 `KeyTypeMismatch "INT"` 面——两 task 同 Iteration 交付，半态不外泄。
- Preserve: all-INT positional 唯一的建树、`unique_roots` 序位、`update_unique_index_root` ordinal 语义（`catalog.rs:702-733`）逐字节；MS36 G1/G2 目录行兼容读；隐式首列主键通道；PK 面与 Iteration 000/001 全部已交付行为；计划期仍拒绝面（外键、ADD COLUMN 带约束、ALTER ADD CONSTRAINT，R9）文案与 SQLSTATE。
- Forbidden: 不改 `unique_roots` 段格式与位置；不改 B-Tree/页格式/WAL 格式；不动 PK 派生与判重；不新增身份证明机制。
- First test: 新增 `tests/non_int_unique_constraint_test.rs`：`create_table_non_int_and_composite_unique_declared_and_persisted`（`CREATE TABLE u(email TEXT UNIQUE)` 与 `CREATE TABLE c(a INT, b TEXT, UNIQUE(a,b))` 建表成功 → catalog 行读回扩展节（root/col_count/col_index 与声明一致）→ close 重开后 `TableMeta` 唯一索引在位（lib API 检查承载）→ 旧行为对照：仅 INT positional UNIQUE 表的字节面与打开行为不变）。catalog 单元（lib 测试内）：扩展节缺失读空降级、截断条目整节读空且自增标记不误读、非空节往返逐字段。命令 `cargo test --test non_int_unique_constraint_test -- --test-threads=1` 与 `cargo test --lib -- --test-threads=1`，先观察 RED（现状：建表即被点名拒绝；catalog 单元与字段同步建立）。
- GREEN condition: 新测试全绿；`constraint_enforcement_test`（既有 INT UNIQUE 面）、`catalog_durability_test`、`ddl_crash_recovery_test` 全绿。
- Verification: `cargo test --test non_int_unique_constraint_test --test constraint_enforcement_test --test catalog_durability_test --test ddl_crash_recovery_test -- --test-threads=1` 全绿。
- Stop when: 需要改 `unique_roots` 段格式/位置、页格式或 B-Tree 语义，或扩展节判别出现五形态之外的歧义形态时返回 Plan。

### T8: 非 INT 单列 UNIQUE 与组合 UNIQUE 在六个写口生效

- Requirement/Scenario: R2、R3 / S3、S4、S5；R8（NaN 键值面）
- Depends on: T7（承载与注册在位）
- Targets: `src/executor/insert.rs`（唯一预检 `:435-450` 与共享辅助）、`src/executor/upsert.rs`（DO NOTHING 仲裁 `:236-341`、DO UPDATE `:474-568`、REPLACE `:693-695`/`:760-866`）、`src/executor/update.rs`（rekey 唯一维护 `:355-389`、`:555`）、`src/executor/delete.rs`（唯一键提取 `:74`、`:101`）、`src/pipeline.rs`（`write_row` 写路径唯一门）
- Current behavior: 唯一预检逐单列 `to_key` INT 字节 `search` 首候选；非 NULL 不可键控值 `KeyTypeMismatch { expected: "INT" }`；组合 UNIQUE 无预检承载（T7 前不存在此类索引）。
- Required behavior: 唯一判定按登记项列清单经 `derive_index_key` 派生 + `search_all` 全候选 + 回表 `key_columns_match` 核验（D4）；任一键列 NULL → 不入索引不判定（A2）；NaN 键值 → `InvalidKeyValue` 点名拒绝（R8，变体已交付）；expected 文案按列声明类型生成（D7）；重复拒绝零副作用、批量中途违反整语句回滚（S5）；UPSERT 三形态对非 INT/组合唯一约束的仲裁与 REPLACE 语义正确（命中唯一键走对应分支）；UPDATE 改唯一列、DELETE、INSERT…SELECT、`CALL write_row` 同面；INT positional 唯一的可观察行为（错误面、affected、文案、NULL 豁免）不变（核验对 INT 键值一一对应恒真，由回归集锁定）。
- Preserve: UPSERT conflict target 单列门语义（组合组件列不自动合格，`ddl_dml.rs:610-630`）；UPSERT 既有仲裁优先序与 DO UPDATE 快照求值；删除/回滚唯一条目清理序与 `delete_exact` 语义；NULL 豁免；S9 型类型门面（键位/唯一位类型不匹配零副作用点名拒绝）。
- Forbidden: 不改 `IndexManager` 原语签名与 B-Tree 语义；不动 PK 预检与判重面；不把探测值机制扩到二级索引（Iteration 003）；不为唯一判定新增身份证明机制。
- First test: `tests/non_int_unique_constraint_test.rs` 追加：`non_int_unique_duplicate_rejected_side_effect_free`（R2 首测——S3 全序列：`'a@x'`、NULL、NULL、`'a@x'` 第四次拒绝、两 NULL 共存、拒绝零副作用行数不变）、`composite_unique_duplicate_and_null_semantics`（R3 首测——S4 全序列：`(1,'x')`、`(2,'x')`、`(1,NULL)`、`(1,NULL)` 成功、`(1,'x')` 拒绝）、六写口用例（S5：INSERT、UPSERT DO NOTHING/DO UPDATE/REPLACE、UPDATE 改唯一列、INSERT…SELECT、`CALL write_row` 各自重复拒绝/按语义处理）、NaN 键值 `InvalidKeyValue` 用例。命令 `cargo test --test non_int_unique_constraint_test -- --test-threads=1`，先观察 RED（现状：T7 后可声明但唯一性不生效，重复不拒）。
- GREEN condition: 新用例全绿；`upsert_test`、`constraint_enforcement_test`、`non_int_primary_key_test`、`update_index_maintenance_test` 全绿。
- Verification: `cargo test --test non_int_unique_constraint_test --test upsert_test --test constraint_enforcement_test --test non_int_primary_key_test --test update_index_maintenance_test -- --test-threads=1` 全绿。
- Stop when: 唯一判定需要改 `IndexManager` 原语、B-Tree 语义或 UPSERT 仲裁的既有语义序时返回 Plan。

### T9: 唯一约束的恢复重建与 dump/restore 渲染

- Requirement/Scenario: R2、R3、R7 / S3、S4、S10、S11
- Depends on: T7（扩展节格式与 qualifying 集合）、T8（写路径派生同源）
- Targets: `src/wal/recovery.rs`（qualifying 集合 `:1550-1565`、`extract_index_keys_with_pk_value` 唯一位 `:463-472`、`rebuild_pk_indexes` 唯一判重 `:1757` 一带）、`src/cli/lifecycle.rs`（UNIQUE 渲染门 `:1245-1248`、表级组合 UNIQUE 渲染位）、`src/transaction/manager.rs`（回滚通道经 `extract_index_keys` 自动覆盖——核对即可，预期零改动）
- Current behavior: 恢复 qualifying = `INT ∧ unique ∧ 非 PK`；唯一位 `to_key` 精确字节；唯一判重按键字节 HashMap（同键第二候选误报跨链重复）；dump 只渲染 INT 列级 UNIQUE，组合 UNIQUE 不渲染，非 INT UNIQUE 库 dump → restore 丢约束（`non_integer_unique_stock_dump_roundtrips_without_the_constraint` 断言此现状）。
- Required behavior: 恢复合格唯一集合 = 旧 positional 规则 + 扩展节（与 `open_or_init` 同源同节，闭合 design「两处合格判据」风险）；唯一键按登记项列清单经统一派生入口派生（唯一位换 `extract` 内派生，与 PK 位同型）；重建唯一判重按完整值比对（同 PK 位 Iteration 001 形态：碰撞值都建条目、同值跨链 `RedoFailed`、错误文案形态不变）；回滚通道经 `extract_index_keys` 自动获得派生化（签名语义零变化）；dump 渲染非 INT 列级 UNIQUE 与表级 `UNIQUE (a, b)`（隐式/INTEGER 形态输出逐字节不变）→ restore 重放建表后唯一性生效；`rtsql check` 无新 finding；`non_integer_unique_stock_dump_roundtrips_without_the_constraint` 期望按 D10 翻转更新（现断言「不渲染」，翻转后断言渲染 UNIQUE 且往返生效）。
- Preserve: INT positional 唯一重建行为逐字节（既有恢复回归集锁定）；`RedoFailed` 错误文案形态；dump 其余文本形态（列序、引号、NOT NULL/DEFAULT/CHECK 渲染序）；`rtsql check` 不派生键（D9）。
- Forbidden: 不改 WAL/页/catalog 行格式（扩展节由 T7 建立并消费，不新增节）；不动 PK 位派生与判重（Iteration 001 已交付）；不改 restore 重放机制。
- First test: `tests/non_int_unique_constraint_test.rs` 追加 `non_int_unique_survives_crash_recovery`（崩溃模拟按 runbook 配方：TEXT UNIQUE 与 `UNIQUE(a,b)` 表写入未 close → 中断 → 重开 → 重复拒绝、NULL 共存、等值命中）与 `dump_renders_non_int_unique_and_roundtrips`（真二进制 `CARGO_BIN_EXE_rtsql`：dump 断言 DDL 含列级与表级 UNIQUE → new → restore → 重复插入退出码非零、NULL 共存、`rtsql check` exit 0）。命令 `cargo test --test non_int_unique_constraint_test -- --test-threads=1`，先观察 RED（现状：恢复后非 INT 唯一不重建（重复不拒）、dump 无 UNIQUE 渲染）。
- GREEN condition: 新用例全绿；`recovery_replay_convergence_test`、`recovery_tail_persistence_test`、`wal_recovery_large_test`、`ddl_crash_recovery_test`、`cli_test`、`check_command_test`、`non_int_pk_recovery_test`、`non_int_pk_persistence_test` 全绿（`cli_test` 内翻转期望随本 task 更新）。
- Verification: `cargo test --test non_int_unique_constraint_test --test non_int_pk_recovery_test --test non_int_pk_persistence_test --test recovery_replay_convergence_test --test recovery_tail_persistence_test --test wal_recovery_large_test --test ddl_crash_recovery_test --test cli_test --test check_command_test -- --test-threads=1` 全绿；真实 CLI 端到端：`rtsql dump` → `rtsql restore` → 重复插入退出码非零、NULL 共存；`rtsql check` exit 0。
- Stop when: 渲染/恢复需要改 catalog 行格式（T7 节不够承载）或 restore 重放面时返回 Plan。

**Implementation Guidance**

- 实施序 T7 → T8 → T9：声明与承载先成立（T7 的 RED 是计划期拒绝），写路径在其上生效（T8），恢复与工具面最后闭合持久化（T9）；T9 的 qualifying 集合与 T7 的打开路径读同一节，两处判据同源后才有恢复验收。
- 承载形态统一为多列项后，全部消费点（六写口预检循环、UPDATE/DELETE 唯一维护、回滚通道唯一位）单一代码路径按列清单派生与核验，不保留「INT 单列专用」第二套循环（同 design D4 对两套判定路径的否决逻辑）；INT 单列在统一路径下行为不变由回归集锁定。
- catalog 尾段判别扩展沿用既有「缺失即降级、截断读空」惯例；新末节非空至少 `4 + n×7` 字节，与旧 1 字节自增尾形态不歧义——两种输入（缺失/截断）由 lib 单元测试固定（design 风险节既有要求）。

**Invariants**

- INT 键字节与既有行为逐字节不变；`unique_roots` 段格式、位置与 positional 判据不变；MS36 G1/G2 兼容读不变。
- 键派生单一来源：唯一列与 PK 共用 `Value::derive_index_key`；唯一相等性严格等于 `Value::equals`/`key_columns_match`；NaN 不入库为键值。
- NULL 豁免（A2）：任一键列分量为 NULL → 不入唯一索引、不参与判定。
- 旧行（无扩展节）行为 = 现状 flag-only positional；节缺失与截断均不 reject 行。
- 诚实输入路径既有行为受既有回归集锁定；现有错误变体与 SQLSTATE 面不变（本 Iteration 不新增错误变体）。
- 计划期仍拒绝面（外键、ADD COLUMN 带约束、ALTER ADD CONSTRAINT）保持 R9。

**Acceptance**

- S3：TEXT UNIQUE 表 `'a@x'`、NULL、NULL、`'a@x'` → 前三成功第四拒绝，两 NULL 共存，拒绝零副作用（`non_int_unique_duplicate_rejected_side_effect_free`）。
- S4：`UNIQUE(a,b)` → `(1,'x')`、`(2,'x')`、`(1,NULL)`、`(1,NULL)` 成功、`(1,'x')` 拒绝（`composite_unique_duplicate_and_null_semantics`）。
- S5：六写口对非 INT/组合唯一约束重复拒绝或按各自语义处理，零副作用，批量中途违反整语句回滚（六写口用例）。
- S10/S11：close 重开、崩溃恢复、dump/restore 往返后唯一性保持、NULL 共存、`rtsql check` 无新 finding（`non_int_unique_survives_crash_recovery`、`dump_renders_non_int_unique_and_roundtrips`）。
- 旧行兼容：无扩展节的既有 INT positional 唯一库建树、打开、恢复、dump 行为不变（既有回归集锁定）。

**Requirements Traceability Matrix（本 Iteration）**

| Requirement | Task | First Test |
|---|---|---|
| R2 非 INT 单列 UNIQUE | T7、T8、T9 | `non_int_unique_duplicate_rejected_side_effect_free`（`tests/non_int_unique_constraint_test.rs`） |
| R3 组合 UNIQUE | T7、T8、T9 | `composite_unique_duplicate_and_null_semantics`（`tests/non_int_unique_constraint_test.rs`） |
| R7（唯一约束持久化部分） | T9 | `non_int_unique_survives_crash_recovery`（`tests/non_int_unique_constraint_test.rs`） |

change 级 RTM（R1–R10 对 T1–T15 的完整映射）见 `../../tasks.md`。

**Verification**

- 声明与承载：`cargo test --test non_int_unique_constraint_test --test constraint_enforcement_test --test catalog_durability_test --test ddl_crash_recovery_test -- --test-threads=1`。
- 写路径：`cargo test --test non_int_unique_constraint_test --test upsert_test --test non_int_primary_key_test --test update_index_maintenance_test -- --test-threads=1`。
- 恢复与工具面：`cargo test --test non_int_unique_constraint_test --test non_int_pk_recovery_test --test non_int_pk_persistence_test --test recovery_replay_convergence_test --test recovery_tail_persistence_test --test wal_recovery_large_test --test cli_test --test check_command_test -- --test-threads=1`。
- Cycle 收口全档：`cargo test --lib -- --test-threads=1`（基线 608 + 本 Iteration 新增 lib 单元）；真实 CLI 端到端 dump → restore → check。
- 失败含义：任一目标未通过即视为 Acceptance 未满足，不进入下一 Iteration。

**Gate 2 Readiness**

Step 5 审查通过：无 TBD；无未批准需求裁剪；tasks/design/Cycle 一致（T7–T9 与 Iteration Plan 的 Tasks、Stable result、Verification boundary、Diagnostic boundary、Non-goals 逐项对应）；Investigation Facts 来自本轮对 catalog 尾段、承载面、六写口唯一循环、恢复 qualifying/判重、dump 渲染门的实际读码；每个任务含完整执行依据与已定位入口；验证走真实入口（建表/写入口语句级测试、崩溃模拟夹具、CLI 真二进制往返），无身份证明机制与判定层；Persisted Evidence 为 none。Split signals 评估：组合与单列 UNIQUE 共用同一扩展节格式、同一派生入口（`derive_index_key` 切片形态已组合可用）与同一套消费路径，无需分别设计——不合拆，与 tasks.md 平衡审计结论一致。BLOCKED：无。Gate 2 通过（goal 派发授权范围内检查点视为批准，检查标准不降低）。

**Risks and Notes**

- catalog 尾段六形态判别（无尾段 / 仅自增 / 仅约束节 / 仅扩展节 / 自增+约束节+扩展节组合 / 旧行单字节）是解析面主要风险：非空扩展节长度下限（`4 + n×7`）与旧 1 字节自增尾不歧义，但实现须沿用「缺失降级、截断读空」惯例并由两种输入单元测试固定；判别出现歧义形态即触发 T7 Stop when。
- `TableMeta.unique_indexes` 形态多列化波及 clone、DROP COLUMN 重排（`:343-439`、`:1766`）、ADD COLUMN 旧键重建（`:1920-1991`）等既有交互点——Targets 已列明；若暴露未列明的交互点，属 T7 范围内同类承载适配，按 Task Definition 边界处理，不需要返回 Plan。
- UPSERT conflict target 与组合 UNIQUE 的交集保持现单列门语义（Preserve 已锁定）；若差分测试暴露与 SQLite 的语义分歧，属 R10 白名单面（Iteration 004），不在本 Iteration 扩语义。
- 旧库静默错读风险不变（用户 2026-12-04 裁定不承担兼容）：旧版本建的含非 INT 键列索引的库不在支持范围。
- T7→T8 之间的 Iteration 内半态（可声明未生效、非 INT 值 `KeyTypeMismatch "INT"` 旧文案）只存在于 Act 执行窗口内，随 T8 交付消失；不单独验证。

## Act Response

- Status: reported

（本 Response 为 Cycle 000 的最新完整快照：上轮 T7/T8/T9 实施 + 用户 2026-12-05 批准的 Plan Review Follow-up 修复（F1/F2），不保留逐轮历史。）

### 实际改动

**T7 catalog 扩展唯一约束节、TableMeta 多列承载与计划期放开**

- `src/storage/catalog.rs`：`CatalogRow` 新增 `unique_constraints: Vec<CatalogUniqueConstraint>`（新增 `CatalogUniqueConstraint { root: u32, generation: u8, columns: Vec<u32> }`）；表行尾段在自增标记之后追加扩展唯一约束节（`u32 count | n × (u32 root | u8 generation | u16 col_count | col_count × u32 column)`，仅非空写出；缺段（旧行）读空降级、条目截断整节读空、列号 ≥ 表列数判非法不 reject 行）；新增 `update_unique_constraint_root`（按 ordinal 写回根页）；`publish_narrowed_table_row` 随删列平移扩展节键列序号（自检修复，见偏差 3）。
- `src/storage/data/table_manager.rs`：`TableMeta.unique_indexes` 由 `Vec<(usize, Arc<IndexManager>)>` 改为统一多列形态 `Vec<UniqueIndexMeta>`（携键列清单 + 目录槽位）；`create_table_with_constraints` 增尾参 `unique_constraints: Vec<Vec<String>>`，为列级非 INT UNIQUE 与组合 UNIQUE 各建专属树并登记扩展节，positional INT 唯一仍走 `unique_roots` 旧段（段格式与位置逐字节不变）；`open_or_init` 按「旧 positional 规则 + 扩展节」同源装配（越界列号点名 Internal error）；`narrowed_meta`/`converged_meta` 按列清单剔除或重排条目；ADD COLUMN 旧键重建改走统一派生。
- `src/parser/planner/ddl_dml.rs`：移除「UNIQUE (INT columns only)」与「composite UNIQUE (single-column UNIQUE only)」两处计划期点名拒绝；组合约束的列名清单（小写归一 + 列存在性校验）携带进 `CreateTableNode.unique_constraints`；表级单列 UNIQUE 仍折叠为列标志。
- `src/parser/planner/mod.rs`：`table_unique_columns` 改为 `HashMap<String, Vec<Vec<usize>>>`（每项携键列清单）；`resolve_conflict_target` 改按「单元素清单」判定可仲裁（组合组件列不自动合格，Preserve 保持）。
- `src/executor/plan.rs`/`create_table.rs`/`mod.rs`、`src/storage/data/mod.rs`、`src/storage/btree/index_manager.rs`：计划节点携组合约束清单并透传承载面、`UniqueIndexMeta` 导出、`CatalogRootSlot::UniqueConstraint` 新变体与根页写回路由。

**T8 六写口的唯一预检与条目维护**

- `src/executor/insert.rs`：新增三个共享辅助——`gate_unique_values`（键位门：任一键列 NULL → 豁免；值与声明类型不符 → `KeyTypeMismatch`（expected 按声明类型生成，D7）；NaN → `InvalidKeyValue`（R8））、`derive_unique_key`（维护通道派生，NULL 不入索引）、`unique_duplicate_exists`（`search_all` 全候选 + 回表 `key_columns_match` 核验，碰撞不误判）；INSERT 唯一预检与条目维护改走统一派生。
- `src/executor/update.rs`、`src/executor/upsert.rs`（DO NOTHING / DO UPDATE / REPLACE 三臂）、`src/executor/delete.rs`：唯一约束的碰撞预检与四分支条目维护改按键列清单派生 + 回表核验；旧行快照由「唯一列取值」改为整行快照（快照即旧键唯一来源）。
- `src/pipeline.rs`：`register_table_schema` 传递多列形态的唯一键列清单；`CALL write_row` 经 `InsertNode` 走同一条写路径（六写口共用同一预检）。
- `src/transaction/manager.rs`：回滚通道按多列形态取键列清单（`extract_index_keys` 单一派生源自动覆盖）。

**T9 恢复重建与 dump/restore 渲染**

- `src/wal/recovery.rs`：合格唯一集合 = 旧 positional 规则 + catalog 扩展节（与 `open_or_init` 同源同节，闭合 design「两处合格判据」风险）；唯一键按登记项列清单经统一派生入口派生并携键列完整值；跨链唯一判重按完整值比对（碰撞值都建条目、同值跨链仍 `RedoFailed`，错误文案形态不变）；根页写回按各条目槽位路由到各自目录段。
- `src/cli/lifecycle.rs`：`create_table_sql` 的 UNIQUE 渲染门放开（列级 UNIQUE 一律渲染），表级组合登记渲染为 `UNIQUE ("a", "b")`；无扩展登记的表输出逐字节不变。
- `tests/fixtures/legacy/README.md`：legacy 样本的预期结论随 D10 翻转更新（非整数主键与 `UNIQUE` 两份 dump 现恢复成功且约束生效；`NOT NULL` 一条仍失败）。

**Review Follow-up 修复（用户 2026-12-05 批准，本套快照的增量）**

- **F1（AG1/S5×S8）**：`src/executor/upsert.rs` 的 `apply_do_update` 在唯一条目预检循环入口、`gate_unique_values` 之前，对 FLOAT 声明的键列（单列唯一列与组合分量）按既有「FLOAT 列整数值无损升格」规则就地升格 `Value::Int(n) → Value::Float(n as f64)`，与同函数主键位升格、`InsertExecutor` 的 `coerced`、`UpdateExecutor` Step 4 同型；升格后的值进入键位门、碰撞预检（`search_all` + 回表核验）、CHECK 求值与序列化。旧行存量值已是 Float，升格只触及赋值改写列。
  - 先行测试 `tests/non_int_unique_constraint_test.rs` 新增两例：`float_unique_column_int_literal_promoted_in_do_update`（FLOAT 单列唯一：DO UPDATE 整数写入成功且值为 2.0；改到已占用值 `Duplicate key` 且零副作用）、`composite_float_component_int_literal_promoted_in_do_update`（含 FLOAT 分量的组合 UNIQUE 同面，双列改写 `(a, b) = (10, 1)` 命中已占用组合）。**RED 实测**：两例分别以 `key column 'ratio' expects FLOAT, got Int` / `key column 'b' expects FLOAT, got Int` 失败（与 Review 探针 P1/P5 现象一致）→ 修复后 **GREEN**。
- **F2（AG2）**：`tests/legacy_compat_test.rs` 两条翻转用例（`legacy_dump_with_non_integer_primary_key_restores_with_key`、`legacy_dump_with_non_integer_unique_restores_with_constraint`）的 CLI 调用改为与同文件既有用例一致的 `[db, sql]` 形式（去掉无此子命令的 `"query"` 实参），断言由恒真的 `assert_ne!(code, 0)` 收紧为 `assert_eq!(code, 3)` + `cli_error_message` 点名 `Duplicate key`。修正后应当即 GREEN——**实测立即 GREEN（16 passed, 0 failed），无产品缺陷**，与 Review 的 legacy 夹具回放结论吻合。
- **Minor 顺手处理**（Review Minor 第 1 条，改动同一测试文件）：`rejection_surface_unchanged_and_named_unique_folds` 补上测试名声称的折叠断言——夹具改用显式 `rid INTEGER PRIMARY KEY` 使 `a` 的折叠可观测，断言 `unique_roots` 恰 1 项（折叠走列标志 → positional 通道）且 `unique_constraints` 为空（不进扩展节）。行为本已正确，断言即绿。

### 与计划的偏差及原因

1. **恢复执行**：本 Cycle 的实施在上一轮 Act 中途停下（实现与先行测试已落在工作区、未提交、Act Response 未填）。该轮按恢复处理：先建立基线，再逐文件审阅 diff，补自检发现的两处缺陷，最后重跑全部验证收口。首测的 RED 观察沿用上一轮已记录的事实（计划期点名拒绝、dump 无 UNIQUE 渲染），该轮未重跑 RED 面。
2. **计划外格式改动回退**：上一轮执行 `cargo fmt` 时，rustfmt 沿模块树把 4 个本 Cycle 未触碰的文件（`alter_table.rs`/`index_scan.rs`/`nested_loop_join.rs`/`system_scan.rs`）一并重排，并在已触碰文件引入格式改动。按「只修改需求需要的内容」与 Gate 3「diff 无计划外修改」，这些格式改动全部回退（逐文件比对确认语义逐字节不变）。
3. **Gate 3 自检修复的两处缺陷**（均在计划范围内：容量面属 T8 键派生的执行依据内补齐；目录窄化面计划 Risks 已列为 T7 交互点）：全 INT 组合键越 32 字节键容量时 `derive_index_key` 返回 `None`，写路径把它当作 NULL 豁免 → 5 列及以上的组合 `UNIQUE` 声明后静默不生效（修复：越容量改走哈希形态，并保留「值与列类型不符 → 不可派生」的既有语义）；`ALTER TABLE DROP COLUMN` 后扩展唯一约束节的键列序号未随目录窄化平移 → 重开库时该节因列序号越界被整节读空，约束静默消失（修复：目录窄化发布点按删列序号平移，引用被删列的条目整体剔除——DDL 门已拒绝删键列）。
4. **legacy fixture README 的期望更新提前到本 Cycle**：T13（Iteration 004）名义承载「legacy fixture 期望更新」，但 design D10 显式点名 `tests/fixtures/legacy/README.md` 的三条范围外 restore 文案；改了行为而 README 仍写旧结论会与新断言矛盾，故随 T9 一并更新。差分白名单与全量回归仍留在 Iteration 004。
5. **既有测试期望翻转**（计划内，D10）：`tests/cli_test.rs` 的 `non_integer_unique_stock_dump_roundtrips_with_the_constraint`（原「不渲染 UNIQUE」翻转为渲染并生效）、`multi_table_restore_reports_the_partial_apply`（夹具改用仍被点名拒绝的 FOREIGN KEY，承载「靠后语句拒绝、部分生效」同一语义）、`tests/planner_test.rs` 的主键与 UNIQUE 拒绝面翻转、`tests/legacy_compat_test.rs` 两条 restore 期望翻转、其余夹具随 `create_table_with_constraints` 签名变化补参数。
6. **本轮（Follow-up 修复）无新偏差**：F1 修复落在 T8 Targets（`upsert.rs` DO UPDATE 臂）与既有 FLOAT 升格规则内；F2 属测试调用形式修正（Review 已定位）；顺手 Minor 限同一测试文件。折叠断言夹具增补显式 `rid` 主键列是为使折叠可观测的最小改动，断言面与测试名声称的语义一致。

### 自检发现、已修复内容与遗留 Minor 问题

- 已修复（上轮）：偏差 3 的两处静默失效缺陷（先行测试 RED → GREEN）；clippy 三处新增告警（`catalog.rs` `manual_contains`、`recovery.rs` `unused_enumerate_index` 与 `type_complexity` 类型别名 `UniqueDuplicateBuckets`、`create_table_with_constraints` 的 `too_many_arguments` 按项目既有约定加 allow）。
- 已修复（本轮）：F1（DO UPDATE 臂 FLOAT 唯一键列升格，先行测试 RED → GREEN）、F2（两条用例调用形式与断言收紧，修正后即 GREEN）、Review Minor 第 1 条（折叠断言补齐）。
- 本轮 Gate 3 全量 diff 自检：改动仅 `upsert.rs` 升格循环 + 三个测试文件的上述条目，无计划外修改；`cargo clippy --all-targets` 改动文件零新增告警；先行测试 RED/GREEN 均因目标原因失败/通过（RED 是键位门升格缺失，非夹具错误；GREEN 的碰撞分支以 `Duplicate key` 与零副作用双断言锁定）。
- 遗留 Minor（记录不处理，均不阻塞 Acceptance）：表级 UNIQUE 的列名比较沿用「标识符小写后与列名逐字比对」的既有约定（MS23 同款）——列名以大写引号声明时，表级 UNIQUE（含组合）计划期点名 `ColumnNotFound`，列级 UNIQUE 不受影响。扩展节列序号的越界校验由打开期 `open_or_init` 承担（打开即点名 Internal error），恢复重建路径未再重复校验——两者读同一节同一形态。`tests/fixtures/legacy/README.md` 的 `NOT NULL` 条目在新旧两个缩进层级各出现一次、引导句「三份范围外 dump」实际只剩一份（Review Minor 第 2 条，本轮未触及该文件）。Plan Context 把扩展节非空下限写作 `4 + n×7` 的笔误（Review 已判为 Plan 错误，实际 `4 + n×11`，不影响判别结论，留 Plan 处置）。`CatalogUniqueConstraint.generation` 恒写 0 无读取方（D5 预留格式字段）。唯一条目维护仍用按键原语 `update(key, rid)`/`delete(key)`，仅夹具构造的碰撞态下有歧义（Iteration 001 复核记录的残余同类）。

### 验证命令与实际结果

本轮实际运行（Review Follow-up Decision 指定的验证集，全部串行 `--test-threads=1`）：

- 先行测试 RED（修复前）：`cargo test --test non_int_unique_constraint_test -- float_unique_column_int_literal_promoted_in_do_update composite_float_component_int_literal_promoted_in_do_update` → 2 failed，文案 `Execution error: key column 'ratio' expects FLOAT, got Int` / `key column 'b' expects FLOAT, got Int`。
- T8 Verification：`cargo test --test non_int_unique_constraint_test --test upsert_test --test constraint_enforcement_test --test non_int_primary_key_test --test update_index_maintenance_test -- --test-threads=1` → 13 + 36 + 28 + 17 + 11 = **105 passed, 0 failed**（修复后，新测试文件含 2 个 F1 用例）。
- `cargo test --test legacy_compat_test -- --test-threads=1` → **16 passed, 0 failed**（F2 修正后即 GREEN）。
- Cycle 收口全档：`cargo test --lib -- --test-threads=1` → **612 passed, 0 failed, 1 ignored**。
- 真实 CLI 探针（`target/debug/rtsql` 本轮 `cargo build` 后实跑）：
  - P1 `f FLOAT UNIQUE`：`DO UPDATE SET f = 2` → affected_rows 1、**exit 0**、`SELECT` 见 `f = 2.0`（Float）；两行夹具下改到已占用值（2.0 被行 1 占用）→ `Execution error: Duplicate key`、**exit 3**、行数 2 与行 2 值 NULL 均不变（零副作用）。
  - P5 `UNIQUE(a, b)`（b FLOAT）：`DO UPDATE SET b = 2` → affected_rows 1、**exit 0**、b = 2.0；组合碰撞分支 `SET a = 10, b = 1`（(10, 1.0) 已占用）→ `Duplicate key`、**exit 3**、(20, 2.0) 不变。
- 静态检查：`cargo clippy --all-targets` 改动三文件（`upsert.rs`、`non_int_unique_constraint_test.rs`、`legacy_compat_test.rs`）零告警；`cargo build` 零警告。

沿用结论（来源与覆盖判断）：

- T7/T9 Verification 批未重跑（Review Follow-up Decision 未要求）。本轮 lib 改动仅 `apply_do_update` 唯一预检循环内的 FLOAT 键列升格（DO UPDATE 运行路径专属）：两批中能到达该路径的成员（`upsert_test`、`constraint_enforcement_test`、`non_int_unique_constraint_test`、`non_int_primary_key_test`、`update_index_maintenance_test`）已在本轮 T8 批重跑全绿；其余成员（catalog 编解码、恢复重建、dump/restore、check 面）覆盖路径与该函数不相交，覆盖未变化。来源：上轮 Act Response「验证命令与实际结果」节（HEAD `81f65a8` 运行，T7 批 49、T9 批 209、受影响既有批 262），本轮工作区相对该基点的 lib 增量仅 `upsert.rs` 一处。
- 真实 CLI dump → restore → check 端到端（上轮，最终代码态的 dump/restore/check 面）沿用——本轮改动不触及该面，且本轮 CLI 探针直接经真实入口复验了被改路径。

### Persisted Evidence

省略（Plan 设为 `none`；全部验证可低成本重跑，无白名单情形）。

### Experience Candidates

- Issue 候选：None 新增——F1 在当前 change 范围内（T8 Targets），已在本 Cycle 修复并由先行测试钉住，不构成范围外缺陷；F2 是测试自身调用形式错误，非产品缺陷。
- Runbook 候选：None——本轮命令均为既有测试命令与既有探针配方（Review Evidence 节的 P1/P5 面重复）。

### 未解决问题

- 二级索引面（CREATE INDEX 类型门放开、世代 2 派生、等值回表核验）——Iteration 003（T10、T11）。
- 差分白名单同步、legacy fixture 剩余期望项、全量回归收口——Iteration 004（T13、T14）。
- MS66 范围内的库模式 `dump`/`restore` 入口（ISS72，用户 2026-12-05 裁定并入 MS66）：已在 tasks.md 的 Map 列为 Iteration 004，收口顺延为 005。
- 用户文档（`README.md`/`README.zh-CN.md` 第 342 行的存量兼容段落仍写「非 `INT` `UNIQUE` 列不被强制、导出不渲染 `UNIQUE`」「非整数 `PRIMARY KEY` 范围外拒绝」）——按 Iteration 004 Non-goals 属 docs-maintainer 按用户指令处理，本 Cycle 未改。
- 遗留 Minor 五条（见自检节）。

## Plan Review

- Review Result: accepted

**Findings**

独立检查范围：修复增量 `git diff d81afe4..682fc35`（4 文件：本 Cycle 文件、`src/executor/upsert.rs` +12 行、`tests/legacy_compat_test.rs`、`tests/non_int_unique_constraint_test.rs` +108 行）逐块阅读，并对照上轮 Review 定位的上下文代码。不重复运行 act 已实际运行且覆盖未变化的验证（来源：本 Cycle Act Response「验证命令与实际结果」节；HEAD `682fc35` 与工作区一致，无重跑情形触发）。

1. **F1 复核通过（AG1 闭合）**。升格循环位于唯一条目预检循环入口（`upsert.rs:612-619`）、`gate_unique_values` 调用（`:623`）之前，逐条目键列清单升格，覆盖单列唯一列与组合分量；规则与同函数 PK 位（`:566-571`）、`InsertExecutor` 的 `coerced`（`insert.rs:433-439`）、`UpdateExecutor` Step 4（`update.rs:303-310`）同型——FLOAT 声明列 `Value::Int(n) → Value::Float(n as f64)`，NULL 不动。升格就地改写 `values`，下游全部按升格后值裁决：`derive_unique_key`（`:620-621`）、键位门（`:623`）、`unique_duplicate_exists` 探针（`:627-637`，回表 `key_columns_match` 对 Float↔Float 恒可比）、CHECK 求值（`:673`）、序列化（`:682`）。旧行存量值按声明类型序列化（Float/NULL），升格对未触及列恒为 no-op。两例先行测试的 RED 文案（`key column 'ratio'/'b' expects FLOAT, got Int`）与 `gate_unique_values` 的 `KeyTypeMismatch` 生成（`insert.rs:160-166`）一致，RED 因目标原因成立；GREEN 以 `Duplicate key` 与零副作用双断言锁定碰撞分支。

2. **F2 复核通过（AG2 闭合）**。两条翻转用例改为 `[db, sql]` 合法调用形式，断言收紧为 `assert_eq!(code, 3)` + `cli_error_message` 点名 `Duplicate key`；修正后 `legacy_compat_test` 16 passed（act 实测，沿用）——「恢复后主键与唯一约束生效」由真实 CLI 入口锁定，不再恒真。

3. **Minor 第 1 条复核通过**。`rejection_surface_unchanged_and_named_unique_folds` 夹具增补显式 `rid INTEGER PRIMARY KEY` 是使折叠可观测的最小改动：隐式首列主键通道下 `a` 即 pk 位，positional 判据 `!= pk_index` 不成立、`unique_roots` 必空；显式 rid 使 `a` 落 positional 根段。原断言面（FOREIGN KEY 点名拒绝、具名表级单列 UNIQUE 建表成功）全部保留无删除；新增断言（`unique_roots` 恰 1 项、`unique_constraints` 空）恰好钉住测试名声称的折叠语义，不影响原有断言面。

4. **验证沿用核对成立**。act 本轮重跑先行测试 RED（2 failed，KeyTypeMismatch 文案）、T8 批（13+36+28+17+11=105）、`legacy_compat_test` 16、lib 612、CLI P1/P5、clippy；计数与代码一致：新测试文件 13 = 11 + 2（F1 两例在 diff 中），lib 不变（无新增 lib 单元）。`git diff 81f65a8..682fc35 -- src/` 仅 `upsert.rs`，T7/T9 批成员覆盖路径与该增量不相交的沿用判断成立；CLI P1/P5 直接经真实入口复验被改路径。

5. **偏差分类**：本轮（Follow-up 修复）无新偏差；上轮偏差 1–5 的分类维持不变。

6. **Minor finding（不阻塞，不要求修复）**：
   - Act Response 自检节「改动仅 upsert.rs 升格循环 + 三个测试文件」的计数笔误：测试文件是两个（`legacy_compat_test.rs`、`non_int_unique_constraint_test.rs`），另一改动文件是本 Cycle 文件自身；diff 实际内容与声明一致。
   - `tests/fixtures/legacy/README.md`：`NOT NULL` 条目新旧两个缩进层级各一次、引导句「三份范围外 dump」实际只剩一份——留待 Iteration 005（T13 legacy fixture 面）顺手处理，不设专门 task。
   - Plan Context 三处把扩展节非空下限写作 `4 + n×7`（Investigation Facts、Implementation Guidance、Risks and Notes），实际为 `4 + n×11`（u32 count 4 + 每项 u32 root 4 + u8 generation 1 + u16 col_count 2 + 每列 u32 col_index 4）。**Plan 错误**，判别结论不受影响（非空节最短形态与 1 字节自增尾、约束节互不歧义；代码注释已是 `4 + n×11`）。Plan Context 不可改写，以本条为该算式的权威更正。
   - `CatalogUniqueConstraint.generation` 恒写 0 无读取方——D5 预留格式字段，维持。
   - 唯一条目维护仍用按键原语 `update(key, rid)`/`delete(key)`，仅夹具构造的碰撞态有歧义——Iteration 001 复核记录的残余同类，维持。

7. **Issue 候选**：None 新增。

**Evidence**

- diff：`git diff d81afe4..682fc35`（4 文件，逐块阅读）；`git diff 81f65a8..682fc35 -- src/ tests/`（仅 `upsert.rs` 与两个测试文件，支撑 T7/T9 批沿用判断）。
- 读码核对：`src/executor/upsert.rs:540-700`（PK 位升格、唯一循环升格与门序、一般类型门、CHECK、序列化）、`src/executor/insert.rs:146-226`（`gate_unique_values` 的 NULL 豁免/KeyTypeMismatch/NaN 与探针回表）、`src/executor/insert.rs:425-445`（`coerced` 升格同型）、`src/executor/update.rs:295-315`（Step 4 升格同型）、`tests/non_int_unique_constraint_test.rs`（F1 两例与折叠断言逐断言核对）、`tests/legacy_compat_test.rs:767-815`（F2 两例）。
- 沿用验证结论（来源：本 Cycle Act Response「验证命令与实际结果」节，HEAD 与工作区一致、覆盖未失效）：先行测试 RED 2 failed（KeyTypeMismatch 文案与探针一致）；T8 批 105 passed；`legacy_compat_test` 16 passed；lib 612 passed / 1 ignored；CLI P1/P5 成功分支 exit 0（值 2.0）、碰撞分支 exit 3 + `Duplicate key` + 零副作用；clippy 改动文件零告警。上轮已沿用的 T7/T9 批与真实 CLI dump → restore → check 端到端结论继续有效；上轮补跑探针中被 F1 触及的面（P1/P5）已由 act 本轮重跑翻转覆盖。

**Follow-up Decision**

`accepted`：AG1、AG2 均闭合（F1 升格与四站点同型并由先行测试钉住；F2 断言收紧后 GREEN），Acceptance 全部满足，无阻塞 finding；遗留均为 Minor。Iteration 002 完成，按 Map 展开 Iteration 003（二级索引面，T10、T11）。

**Next Cycle**

None

**Next Iteration**

../../iterations/003-secondary-index-surface/000-initial.md（T10、T11；已展开，Plan Context: ready）
