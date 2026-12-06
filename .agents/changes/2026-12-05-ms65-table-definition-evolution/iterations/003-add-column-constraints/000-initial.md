# Iteration 003 / Cycle 000: ADD COLUMN 带约束与建表期首列 UNIQUE 登记修正

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T11, T12, T16
- Inherited scope: Iteration 000–002 已 accepted 交付面——ADD COLUMN 带 CHECK 的存量行校验骨架与约束节追加（MS63 Iter002）、FK 声明矩阵与五写口门及父侧处置（Iteration 001）、RENAME 全链与 pending 改名名守卫三入口 + Step 1.5b 重登记（Iteration 002 含 rework）、catalog 尾段写入纪律与列数提交点单发布点、D13 错误面单点、A8 名称空间共享、M19 测试纪律。
- Excluded scope: `ALTER TABLE ADD CONSTRAINT` 非 CHECK 形态（Non-goal 不变——本 Iteration 只放开 ADD COLUMN 伴随声明）、列类型变更、存量库追溯强制（A13）、窄化通道改动、差分白名单/legacy fixture/全量收口（Iteration 004——其残余断言翻正职责保留，见 Implementation Guidance 翻正面边界）。

**Objective**

`ALTER TABLE ADD COLUMN` 可伴随声明落地：PRIMARY KEY / UNIQUE（存量行校验、唯一索引回填、PK 身份迁移）与 FOREIGN KEY（存量行引用存在性校验、目录登记、五写口生效），不满足报错表不变零副作用，通过后持久化往返与渲染同步；建表期首列 UNIQUE 登记守卫修正——无显式主键表非 INT 首列声明的单列 UNIQUE（列级与表级折叠同面）全链强制（扩展节登记、五写口、UPSERT 冲突目标、重开、restore），显式主键首列仍跳过（免冗余树本意保留，D17）；既有回归面与三控制面（INT 首列/非首列/组合）保持绿。

**Investigation Facts**

- Starting point: Iteration 002 最终 Act Response `reported`（`iterations/002-rename-to/001-rework.md`，提交 `7881b71`，HEAD 工作区干净）——其 accepted Review（2026-12-06）核对结论沿用：pending 名守卫三入口接入点、覆盖闭合、断言面、全加性 Preserve 纪律全部核实成立；验证结论（rename 10 passed + 回归五批 + FK 7 + lib 617 全绿）按来源沿用。Iteration 001 FK 面（五写口门、D5 矩阵、FK 尾段编解码）与 Iteration 000 CHECK 面（存量校验骨架、约束节追加、列数提交点纪律）结论沿用各自 accepted Review；工作区自各验证运行后未变化。
- Current-State Evidence（全部经 2026-12-06 本 Plan 在 `7881b71` 现场读码确认；**行号为分支现场值**——design D17 引用的 `:1391`/`:1422-1426`/`:1163` 为 master `1b1a33b` 旧值，已按分支重定位）：
  - **ADD COLUMN 计划臂**：`src/parser/planner/ddl_dml.rs:2131-2296`——约束矩阵 `:2159-2196`：`Unique { is_primary: true }` → `UnsupportedConstraint("PRIMARY KEY in ADD COLUMN")`（`:2164-2170`）、`Unique { is_primary: false }` → `UnsupportedConstraint("UNIQUE in ADD COLUMN")`（`:2171-2175`）、`ForeignKey` → `UnsupportedConstraint("FOREIGN KEY in ADD COLUMN")`（`:2184-2188`）、dialect 点名拒绝、CHECK 已放开收集（MS63 先例 `:2176-2183`——命名复用 `allocate_check_name` + `taken_names` 种子取既有清单）；NOT NULL/DEFAULT 提取 `:2199-2209`；`AlterTableOp::AddColumn` 现载 `column_name/column_type/not_null/default_value/checks/compiled_checks`（`:2303`）。
  - **ADD COLUMN 执行器臂**：`src/executor/alter_table.rs:52-130`——类型映射 `:62-76`；MS63 Iter002 存量行校验先例 `:77-113`（`DataScanExecutor` 语句快照 + 逐行 `evaluate_check_gate`，置于 spawn 之前＝违反零副作用失败；窄化在途时扫描 `ensure_readable` 明确拒绝）；目录写段 spawn 任务纪律 `:114-130`（语句 future 只等结果通道，丢弃不取消任务）。
  - **`alter_add_column`**：`src/storage/data/table_manager.rs:1842-2010`——窄化等待循环 `:1856-1871`（`add_column_must_wait()` `:1867`）→ 写锁 → 列行 `insert_column_row`（`:1896`；col_row `unique: false` 硬编码 `:1889`）→ CHECK 约束节追加 `update_table_checks`（`:1907-1927`，纯脏页不刷盘）→ **列数提交点** `update_table_column_count_ddl`（`:1938-1941`——提交点刷盘发布链上全部脏页＝单发布点，CHECK 节由此一并发布，MS63 D9 纪律）→ flush window 钩子 `:1957` → 放弃回退 `:1962-1976`（`rollback_abandoned_add_column`）→ 活布局换入 `:1978+`（新 TableMeta 逐字段继承 `pk_column/pk_index/explicit_primary_key/unique_indexes/foreign_keys`）。补偿 `compensate_column_add`（`:1897/:1915/:1943`，幂等——列行 + 列数 + 约束节三面回退）。
  - **建表 UNIQUE 登记双轨（T16 修复点）**：`create_table_with_constraints`（`src/storage/data/table_manager.rs:1479`）——INT 位置段守卫 `:1569`（`unique ∧ Int ∧ idx != pk_index` → `unique_roots` 段）；扩展段守卫 `:1601-1604`（`unique ∧ 非 Int ∧ idx != pk_index` → 扩展登记，`:1604` 单列去重）；组合约束无守卫 `:1609-1620`。`explicit_primary_key` 已是函数入参（`:1484`）。open 侧：positional qualifying 谓词 `:1255-1262`（`unique ∧ Int ∧ idx != pk_index`）+ 计数一致性 Internal error `:1263-1270`（`unique_roots.len()` 必须等于 qualifying 数）；扩展节无条件读回 `:1284-1305`（越界列序号报 Internal）。**open 一致性校验 ⇒ ALTER 加列的 UNIQUE 登记必须按同型双轨落段（INT 新列进 `unique_roots` 段、非 INT 新列进扩展段），段落错配会在重开时报 Internal error——这是接口语义，不是裁量。**
  - **隐式 PK 语义**：`src/executor/create_table.rs:70-79`（无 primary_key → 首列充当）；`explicit_primary_key = node.primary_key.is_some()`（`:176` 传入）。显式 PK 强制 = MS66 派生键 + `gate_pk_value`（全部可键控类型）；隐式 INT 首列 = legacy `to_key` + `pk_duplicate_exists`；隐式非 INT 首列 = keyless 行（MS66 A1/S17 定案语义，不动）。
  - **回填先例**：`register_secondary_index`（`table_manager.rs:3754-3815`）契约（MS21 D5）——树先建 + 全量回填，登记一次；登记前失败零副作用、可重试；catalog 节追加 + TableMeta 换入同一函数完成。CREATE INDEX 回填失败处理先例在 `src/executor/create_index.rs`（`table_manager.rs:1773` 注释锚点）。
  - **FK 面（T12 复用）**：计划矩阵 `src/parser/planner/ddl_dml.rs:1714`（提取函数）/`:2036`（`StoredForeignKey` 构造）；执行期父表 TOCTOU + 列解析 `src/executor/create_table.rs:98-180`（父表 `get_table` 复检、自引用按本表列清单解析、`CatalogForeignKey` 列序号形态）；目录 FK 尾段 `src/storage/catalog.rs:220`（行字段）+ `:1702`/`:1741-1850`（编解码，非空才写出——旧行字节面零感知）；`update_table_foreign_keys_parent`（`catalog.rs:1148`，RENAME 父名改写通道——按名逐字段更新形态先例）；写口门消费 `TableMeta.foreign_keys`（`insert.rs:282`、`upsert.rs:76`；pipeline 计划臂注入 `pipeline.rs:4874` `set_table_foreign_keys`——ALTER 换入后新语句自动拾取）；父依赖检查 `referencing_foreign_keys`（`pipeline.rs:453`）。**ADD COLUMN 无既有 FK 追加通道——T12 新增**（沿 `update_field_in_chain` 变长/就地两形态，`update_table_foreign_keys_parent` 同族）。
  - **写口唯一消费**：`TableMeta.unique_indexes` 五写口唯一预检（`insert.rs:535/:648`、`upsert.rs:290-830`）与 UPSERT 冲突目标仲裁——登记即强制，消费面零改动自动拾取。
  - **断言翻正面（仅两处，grep 全 tests/ 核实）**：`tests/alter_table_test.rs:204-215` `add_column_constraint_declarations_rejected`（UNIQUE/PRIMARY KEY 两行 expect_plan_error）；`tests/non_int_primary_key_test.rs:137-146`（TEXT PRIMARY KEY/TEXT UNIQUE 两行 expect_error，同用例其余控制断言不动）。`planner_test.rs` 无 ADD COLUMN 约束拒绝断言（`:134` 为普通加列）；「FOREIGN KEY in ADD COLUMN」拒绝无既有测试断言。
  - **守卫交互（Iter002 rework 交付面核实）**：`name_is_pending_rename`（`table_manager.rs:3332-3334`）只拦「新建对象名命中 pending 旧名键集合」；ADD COLUMN 按活名定位目标表、不新建名字——守卫与 ADD COLUMN/登记路径无交叉，本 Iteration 不触碰该守卫。
  - **T16 测试落点**：`tests/non_int_unique_constraint_test.rs`（MS66 文件，13 用例；helpers `expect_error/expect_affected/query_scalar/expect_count`）——First test 新增于此（Map RTM 载明）。
- Code and Critical Path: 计划矩阵放开（`ddl_dml.rs`）→ 执行臂存量行校验装配（`alter_table.rs` AddColumn 臂，MS63 先例同位——spawn 之前零副作用失败）→ `alter_add_column` 扩展（树分配 + 全量回填 → 列行旗标 / unique 段 / FK 尾段 / pk 字段脏页 → 列数提交点单发布 → 活布局换入；补偿链扩展覆盖新增目录面）→ 写口自动拾取（`unique_indexes`/`foreign_keys` 消费面零改动）→ 先行测试（RED → GREEN）→ 断言翻正（两处）→ 回归。T16 独立小径：扩展段守卫收窄一行条件 + First test。状态所有权：目录权威 = catalog 表行/列行；内存投影 = TableMeta；写口门与 UPSERT 仲裁只消费投影。

**Implementation Guidance**

- T16 按 D17 只收窄扩展段守卫：`:1601-1604` 条件改为 `unique ∧ 非 INT ∧ (idx != pk_index ∨ !explicit_primary_key)`——隐式主键表（`!explicit_primary_key`）首列非 INT UNIQUE 登记扩展条目（`vec![idx]`，`:1604` 单列去重照常）；显式主键首列仍跳过。INT 位置段 `:1569` 与 open 谓词 `:1259` **有意不动**（D17 被替代方案 1 否决理由：两处谓词一致承载存量库 `unique_roots` 计数一致性校验，改动使修复前创建的库 open 报 Internal error，A13 破口）。
- T11/T12 共享 MS63 校验骨架：存量行校验一律在 spawn 之前完成（违反零副作用失败，错误点名约束与违反值）；通过后的树回填沿 CREATE INDEX 契约（先建后登记、失败零副作用可重试）；新增目录面（列行 `unique` 旗标、unique 段根、FK 尾段、pk 字段）全部置于列数提交点之前，由 `update_table_column_count_ddl` 提交点一并发布（单发布点纪律，不建第二持久化协议/不建 WAL 意图）；`compensate_column_add` 与 `rollback_abandoned_add_column` 扩展覆盖新增目录面。
- UNIQUE 登记段落按 open 一致性双轨落段（见 Investigation Facts 加粗项——接口语义）：INT 新列（`idx = count_before ≠ pk_index`）追加 `unique_roots`；非 INT 新列追加扩展登记。PK 迁移后新列即 PK 列，唯一性由 PK 树承载，不另登记 unique 条目。
- PK 迁移沿三先例拼装：新树 `IndexManager::new` + 全量回填（CREATE INDEX）；catalog 表行字段更新（`pk_column/pk_index/index_root_page_id`——`update_field_in_chain` 两形态，`rename_table_row` 先例）；旧 PK 树页释放（`drop_table` 释放先例）。迁移窗口在同一写锁任务内，提交点一并发布（design 风险 4 的窗口一致性由此承载）。
- 断言翻正边界：只翻 Investigation Facts 列出的两处 ADD COLUMN 拒绝断言（随臂翻正是放开矩阵的必要后果，属 T11 变更范围）；翻正方式（该用例改造为保留 dialect 拒绝面、或翻正行移入新验收文件）属 Act 裁量；`non_int_primary_key_test.rs` 同用例其余控制断言（FK 父表缺失、ADD CONSTRAINT CHECK 拒绝）不动。Iteration 004 的 T14 保留其余旧拒绝面断言翻正职责（legacy fixture、差分对照），不在本 Cycle 扩界。
- 错误面沿用 D13 单点现状：存量校验违反走既有错误族点名（PK/UNIQUE 重复与 NULL、FK 引用缺失各有既有文案族），无新增 SQLSTATE 映射要求；精确文案属 Act 裁量。
- 非实质裁量留给 Act：新测试文件名（建议 `tests/add_column_constraint_test.rs`，Map Verification boundary 措辞「新增 add-column 约束测试文件」）、用例组织、辅助函数拆分、守卫收窄条件的布尔表达形式、PK 迁移辅助函数形态。

**Task Definitions**

### T16: 建表期首列 UNIQUE 登记守卫收窄（D17）

- Requirement/Scenario: R17/S29（A13 边界、D17 决定）
- Depends on: None
- Targets: `src/storage/data/table_manager.rs::create_table_with_constraints` 扩展登记条件（`:1601-1604`）；`tests/non_int_unique_constraint_test.rs`（新增 First test）
- Current behavior: 无显式主键表非 INT 首列 UNIQUE（列级与表级单列折叠同通路）声明被接受、`schema` 渲染 UNIQUE，但 `idx != pk_index` 守卫（`:1601-1604`）使登记被静默跳过——旗标不进 `TableMeta.unique_indexes`，五写口唯一预检与 UPSERT 冲突仲裁失明（重复 INSERT 成功；S29 实测 RED 现场见 proposal）。
- Required behavior: 隐式主键表（`!explicit_primary_key`）首列非 INT UNIQUE 登记扩展条目（建树 + 扩展节随 catalog 表行持久）→ 各写口重复写 Duplicate key 拒绝零副作用、NULL 豁免、UPSERT 冲突目标生效（DO NOTHING affected 0）、`close()` 重开与 `dump`→`restore` 保持强制；显式主键首列仍跳过（免冗余树）；INT 位置段 `:1569` 与 open 谓词 `:1259` 行为逐字节不变（存量库计数一致性校验不受影响，A13）。
- Preserve: INT 首列隐式主键强制面（含 `KeyTypeMismatch`）、非首列与组合 UNIQUE 既有强制面逐字节不变；legacy 行 flag-only open 语义（A13）；open 扩展节无条件读回（`:1284-1305`）；`schema` 渲染旗标面（既有，不变）。
- Forbidden: 不动 INT 位置段守卫 `:1569` 与 open qualifying 谓词 `:1259`；不做 open 通道登记回填（A13）；不改 `value.rs::to_key` / `insert.rs` keyless-row 语义（D17 被替代方案 2 否决）；不触碰五写口唯一预检与 UPSERT 仲裁消费面。
- First test: `tests/non_int_unique_constraint_test.rs` 新增 `first_column_unique_without_explicit_pk_enforced`——RED 在修复前运行：`CREATE TABLE tu (name TEXT UNIQUE, v INT)` 后重复 INSERT 断言拒绝 → 失败于插入成功（缺陷态真实观察；分支现场与 master `1b1a33b` 同态——`:1601-1604` 守卫未变）。命令：`cargo test --test non_int_unique_constraint_test first_column -- --test-threads=1`。
- GREEN condition: 用例全绿——列级与表级折叠同面重复 INSERT/UPDATE 拒绝零副作用、UPSERT 冲突目标 DO NOTHING affected 0、`close()` 重开保持、`dump`→`restore` 保持、INT 首列/非首列/组合三控制面断言不变。
- Verification: First test 命令退出码 0 + 回归批（见 Cycle Verification）。
- Stop when: 收窄条件在隐式首列场景仍不登记（列级/表级折叠通路与预期不符），或修复后新建表 open 报计数失配——返回 Plan。

### T11: ADD COLUMN 带 PRIMARY KEY / UNIQUE

- Requirement/Scenario: R12/S25（A11 判定与回填边界）
- Depends on: None（与 T16 无耦合；执行序 T16 → T11 → T12 仅为 D5 判定基准先行与骨架复用）
- Targets: `src/parser/planner/ddl_dml.rs` ADD COLUMN 约束矩阵（`:2164-2175` UNIQUE/PK 拒绝臂放开 + UNIQUE 提取）；`src/executor/alter_table.rs::AlterTableExecutor` AddColumn 臂（`:52-130`——存量行唯一性/NULL 校验装配，MS63 先例同位）；`src/storage/data/table_manager.rs::alter_add_column`（`:1842-2010`——树分配 + 全量回填、列行 `unique` 旗标、双轨段落登记、PK 身份迁移、补偿链扩展）；`tests/alter_table_test.rs:204-215` 与 `tests/non_int_primary_key_test.rs:137-146` 既有拒绝断言随臂翻正
- Current behavior: `ADD COLUMN … PRIMARY KEY / UNIQUE` 计划期 `UnsupportedConstraint` 点名拒绝；`alter_add_column` 列行 `unique` 恒 false（`:1889`）、无 unique 树分配、无 PK 迁移（新 TableMeta 继承旧 PK 身份）。
- Required behavior: 计划期接受 UNIQUE（列级；表级 ADD COLUMN 无表约束语法面，不适用）与 PRIMARY KEY 声明 → 执行臂存量行校验（新列初值 = 声明 DEFAULT 或 NULL：UNIQUE 重复违反、PK NULL 或重复违反 → 报错表不变零副作用；空表零行自然通过；DEFAULT 单值 × 多行必然违反按校验判定，A11 不特判）→ 通过后：UNIQUE 建专属树 + 全量回填（先建后登记，失败零副作用）+ 列行 `unique` 旗标 + 按类型双轨落段（INT → `unique_roots` 追加；非 INT → 扩展登记）——写口唯一预检与 UPSERT 冲突目标自动拾取；PRIMARY KEY 做 PK 身份迁移（`pk_column/pk_index` 指向新列、新 PK 树回填后 catalog 表行根槽位与根页更新、旧 PK 树页释放、写口 PK 门在新列生效——空表主路径）；持久化往返（重开唯一性保持、`schema` 渲染 UNIQUE/主键、restore 重建生效）。
- Preserve: MS63 CHECK 路径逐字节（compiled_checks 校验装配、约束节追加、补偿三面、放弃回退、flush window）；窄化等待循环与 `add_column_must_wait`；列数提交点单发布点纪律；**无约束 ADD COLUMN 路径行为逐字节不变**；显式事务 in-tx 拒绝面、附加库 DDL 拒绝面；既有 NOT NULL/DEFAULT 面。
- Forbidden: 不改五写口 FK 门与父侧处置（T12 复用不扩界）；不做大表增量回填设计（A11）；不改 MS66 键编码与派生入口；不动 INT 位置段 unique 登记守卫 `:1569` 与 open 谓词 `:1259`（T16 边界同源）；不放开 `ALTER TABLE ADD CONSTRAINT` 非 CHECK 形态。
- First test: 新测试文件（建议 `tests/add_column_constraint_test.rs`）`add_column_pk_unique_existing_rows_checked_and_backfilled`——RED 在实现前运行：`ALTER TABLE t ADD COLUMN c INT UNIQUE` 断言成功且唯一性生效 → 失败于 `UnsupportedConstraint` 计划期拒绝。命令：`cargo test --test add_column_constraint_test -- --test-threads=1`。
- GREEN condition: S25 断言全绿——空表带 PK 成功且写口唯一性在新列生效（重复拒绝零副作用）、带 UNIQUE NULL 豁免唯一生效、非空 DEFAULT 重复拒绝表不变、NULL PK 拒绝、重开/`schema`/restore 保持。
- Verification: First test 命令 + 回归批（见 Cycle Verification）。
- Stop when: PK 迁移需要新持久化协议（根槽位/根页无法经 `update_field_in_chain` 既有形态更新），或存量校验需要语句快照之外的并发判定——返回 Plan。

### T12: ADD COLUMN 带 FOREIGN KEY

- Requirement/Scenario: R13/S26（D5 矩阵复用、A11）
- Depends on: T11（ADD COLUMN 约束骨架与测试文件先行——同一计划臂/执行臂/`alter_add_column` 顺序演进）；T16（D5 引用目标判定基准含首列 UNIQUE——「父表无显式主键 + 首列 UNIQUE」形态修复后自然可引用，D17 交互后果）
- Targets: `src/parser/planner/ddl_dml.rs`（`:2184-2188` FK 拒绝臂放开 + FK 提取 + D5 矩阵复用）；`src/executor/alter_table.rs` AddColumn 臂（存量行引用存在性校验装配——父表解析沿 `create_table.rs:98-180` 先例形态）；`src/storage/data/table_manager.rs::alter_add_column`（FK 尾段登记 + `TableMeta.foreign_keys` 换入）；`src/storage/catalog.rs`（FK 尾段追加通道——`update_table_foreign_keys_parent` `:1148` 同族新通道，`update_field_in_chain` 两形态）
- Current behavior: `ADD COLUMN … REFERENCES` 计划期 `"FOREIGN KEY in ADD COLUMN"` 点名拒绝；`alter_add_column` 无 FK 面（新 TableMeta 继承旧 `foreign_keys`）。
- Required behavior: 计划期按 D5 矩阵复用校验（父表存在、被引用列组合为父表显式 PK 或登记 UNIQUE〔含 T16 修复后的首列 UNIQUE〕、列数一致、类型逐一一致；不满足计划期点名拒绝）→ 执行臂存量行新列初值引用存在性校验（NULL 豁免沿 FK 门既有语义；缺失 → 报错表不变零副作用）→ FK 尾段追加随列数提交点发布 → `TableMeta.foreign_keys` 换入 → 五写口门自动拾取（复用 T5 门，23503 点名零副作用）→ 持久化往返（重开、`schema` 渲染 FOREIGN KEY、restore 重建生效）；RENAME 的 FK 父名改写通道对新增 FK 行自动适用（结构一致）。
- Preserve: T5 写口门与父侧 DELETE/UPDATE 处置零改动（复用不复制）；FK 尾段编解码兼容读纪律（旧行零感知）；`update_table_foreign_keys_parent` 零改动；显式事务/附加库拒绝面。
- Forbidden: 不改 D5 矩阵判定语义本身（只复用放开 ADD COLUMN 入口）；不新增处置策略形态；不动窄化通道；不做跨库/延迟约束。
- First test: 同新测试文件 `add_column_fk_existing_rows_checked_and_enforced`——RED 在实现前运行：`ALTER TABLE c ADD COLUMN pid INT REFERENCES p(id)` 断言成功且写口生效 → 失败于计划期拒绝。
- GREEN condition: S26 断言全绿——空表/非空表成功、存量 DEFAULT 引用缺失拒绝表不变、写口 23503 点名零副作用、重开/渲染/restore 保持。
- Verification: First test 命令 + 回归批（见 Cycle Verification）。
- Stop when: FK 尾段追加无法经既有变长/就地更新形态承载（需要新行格式）——返回 Plan。

**Invariants**

- 无约束 ADD COLUMN 路径与 MS63 CHECK 路径行为逐字节不变；列数提交点单发布点纪律——新增目录面全部经该提交点发布，无第二持久化协议（不建 WAL 意图、不建判定层）。
- 窄化通道与 `add_column_must_wait` 交互零改动；D17 的 INT 位置段 `:1569` 与 open 谓词 `:1259` 不动（存量库 A13）。
- A11：存量初值 = DEFAULT 或 NULL；回填全量、无增量设计；非空表带 PK 按校验判定不特判。A13：open/存量库零追溯。
- 五写口 FK 门、父侧处置、D5 矩阵语义、MS66 键编码零改动（复用不复制）。
- 显式事务 in-tx ALTER 拒绝、附加库 DDL 拒绝不变；Iter002 pending 名守卫交付面零触碰（交互已核实为无交叉）。
- M19 测试纪律：全部串行 `--test-threads=1`、单用例自带 TempDir。

**Acceptance**

- S25（R12）：`ADD COLUMN` 带 PK/UNIQUE——存量行校验（不满足报错表不变零副作用）、唯一索引回填、PK 身份迁移（空表主路径）、写口唯一性生效、持久化往返（T11 First test + 变体）。
- S26（R13）：`ADD COLUMN` 带 FK——声明矩阵复用、存量行引用存在性校验、目录登记、写口 23503 生效、持久化往返（T12）。
- S29（R17）：首列 UNIQUE（无显式主键）全链强制 + 三控制面逐字节不变 + 存量库不追溯（T16；First test RED 观察缺陷态）。
- 断言翻正恰为两处 ADD COLUMN 拒绝断言；其余既有断言零触碰全绿。
- 映射：R12→T11、R13→T12、R17→T16；Iteration Map 与 RTM 不变（First test 名与 RTM 一致）。

**Verification**

- 逐 scenario 最简直接判定（真实入口——lib API `Database::open` + `execute_sql` → `Response`；全部串行 `--test-threads=1`）：
  - 新增用例 + T16：`cargo test --test add_column_constraint_test --test non_int_unique_constraint_test -- --test-threads=1`（退出码 0；断言拒绝文案点名、写口生效、重开/restore 保持——无判定层）。
  - 批 A（ALTER/DDL/持久化）：`cargo test --test alter_table_test --test ddl_layout_publication_test --test schema_persistence_test --test non_int_primary_key_test --test ddl_crash_recovery_test -- --test-threads=1`
  - 批 B（约束/唯一/索引）：`cargo test --test constraint_enforcement_test --test secondary_index_test --test non_int_secondary_index_test --test composite_index_lifecycle_test --test update_index_maintenance_test -- --test-threads=1`
  - FK 面：`cargo test --test foreign_key_test -- --test-threads=1`
  - 批 C：`cargo test --test cli_test -- --test-threads=1`
  - lib：`cargo test --lib -- --test-threads=1`
- 收尾验证分级：默认档（受影响回归集）——本 Iteration 不新增跨模块公共面（FK 尾段与 `TableRename` 已在 001/002 交付；UNIQUE 段落登记沿既有节通道），T16 不升全量档（Map 载明：唯一强制机制已被 MS66 全量档覆盖）。
- 失败含义：任一批 failed → 按 Iteration 003 Diagnostic boundary（声明矩阵 / 校验 / 回填迁移 / 登记守卫四故障域）定向排查，不扩大。

**Gate 2 Readiness**

PASS——Step 5 十一项审查逐项通过：无 TBD/TODO；无未批准需求裁剪（R12/R13/R17 全覆盖，A11/A13 边界为 proposal 已批准默认假设）；tasks/design 一致（T11/T12/T16 ↔ D17 与 Iteration 003 Map；RTM First test 名一致）；Current-State Evidence 全部来自 `7881b71` 现场读码（计划矩阵、执行臂、alter_add_column、双轨登记与 open 一致性、回填/FK 通道先例、断言翻正面、守卫交互——行号在手指明；design D17 旧行号已重定位并注明）；任务执行依据完整（三 task 含 Targets/行为边界/First test RED/GREEN/Stop when，执行序 T16→T11→T12 与依赖注记）；调用者、影响范围与测试入口已定位（写口消费面、pipeline 注入点、断言翻正两处、测试落点三文件）；无无关范围（ADD CONSTRAINT 非 CHECK、窄化通道、差分收口显式排除；守卫交互核实无交叉）；Iteration Map 不变、平衡审计依据在 tasks.md（2026-12-05 并入审计节）；只读本 Cycle 即可建立先行测试并执行（全部事实在 Investigation Facts 正文，无回读要求）；非实质未知项已入 Implementation Guidance（文件名、文案、用例组织、翻正方式），接口语义（双轨段落、单发布点、D5 复用、A11/A13）均为已定语义不迫使 Act 决定；验证直接证明目标行为（真实 SQL 入口 + 真实重开/restore），无身份证明机制与判定层。批准来源：autopilot 按用户 goal 指令派发（「继续做 ms65，要求不变」），Gate 2 批准随派发注入（检查标准不降低）。Persisted Evidence：none（默认省略——Act Response 承载）。

**Risks and Notes**

- PK 迁移窗口一致性（design 风险 4）：沿 drop_table 释放先例 + CREATE INDEX 回填契约 + 列数提交点拼装；仅空表/满足校验的表可达（A11——实际仅空表或单行表可过），数据面窗口小。
- UNIQUE 登记段落错配风险：INT 新列若误入扩展段（或反之），重开即 Internal error——First test 与批 A 的 schema_persistence/重开用例直接见证；错配属实现缺陷非接口未定。
- 非 INT PK 键类型：显式 PK 全可键控类型强制（MS66 派生键）——`ADD COLUMN … PRIMARY KEY` 非 INT 列同语义（S25 边界「非 INT 类型同语义」）；keyless 行语义不因 PK 迁移改变（新列即显式 PK，走派生键通道）。
- 存量行校验的窄化在途交互：沿 MS63 先例（扫描 `ensure_readable` 明确拒绝零副作用，用户重试）；不新增等待语义。
- design D17 引用的行号（`:1391`/`:1422-1426`/`:1163`）为 master `1b1a33b` 旧值——本 Cycle 全部按分支 `7881b71` 重定位（`:1569`/`:1601-1604`/`:1255-1270`），不回改 design（历史现场，Activity 记录边界）。

## Act Response

- Status: blocked

**阻塞交接**（2026-12-06，Gate 5——T16 Gate 4 验证步发现 Task Definition 内部冲突；T11/T12 未开始）

### Blocker：T16 UPSERT 显式冲突目标面（Required behavior 与 Forbidden 在实际代码上不可同时满足）

- 现象（真实运行）：守卫收窄后，First test 断言 `INSERT INTO tu VALUES ('a', 9) ON CONFLICT (name) DO NOTHING` 返回 `Error { message: "Execution error: Duplicate key" }` 而非 affected 0；同表无目标形态 `ON CONFLICT DO NOTHING`（All 臂）affected 0 通过——缺陷精确定界到显式目标路由。
- 根因（代码定位）：`src/executor/upsert.rs` `arbitrate` 的 `ConflictArbiter::Column(idx)` 臂（:322 起）在 `idx == self.pk_index` 时路由 PK 臂，经 `derive_pk_key_legacy`（`src/executor/insert.rs:60-66`）——隐式 PK 走 `to_key()`（仅 Int，MS66 A1 keyless 语义）→ TEXT 值得 None → 空命中返回 → 语句落普通插入 → 唯一预检（`unique_indexes` 循环 :429/:535）拒绝。T16 登记首次产生 `unique_indexes` 含 `[pk_index]` 单列条目的形态（INT 位置段 `:1569` 与收窄前扩展段守卫均跳 `idx == pk_index`）：该列唯一性由自有树承载而非（空的）PK 树，Column 臂的 PK 路由对本面失准。
- 与执行依据的冲突：T16 Required behavior 明列「UPSERT 冲突目标生效（DO NOTHING affected 0）」（GREEN condition 同）；Forbidden 明令「不触碰五写口唯一预检与 UPSERT 仲裁消费面」，Targets 仅守卫与测试文件。Investigation Facts 前提「登记即强制，消费面零改动自动拾取」对唯一预检循环与 All 臂成立、对显式目标仲裁路径不成立（该路径不经 `unique_indexes` 循环而按 `idx == pk_index` 二分路由）。达成 Acceptance 所需工作超出 Task Definition 可执行边界——命中 Gate 5「Task Definition 无法覆盖达到既有 Acceptance 所需的工作」。按派发指令 Act 未实施修复、不自行改设计。
- 供 Plan 决策的最小修复形态（未实施）：Column 臂在存在单列条目 `entry.columns == [idx]` 时改经该条目仲裁——`:357-376` 对 `idx != pk_index` 已实现同型逻辑（`gate_unique_values` + `search_all` + 回表核验，MS66 D4/D7），复用即可，否则维持 PK 臂。面保持论证：收窄前任何表不可能有 `[pk_index]` 条目（两段守卫皆跳），该分支只影响本 Cycle 新登记面；计划期 `resolve_conflict_target`（ddl_dml.rs:606-631，`is_pk || is_unique` 判定）零改动。被否决替代：计划期把 pk+unique 列改投 All 臂会改变其他约束的 DO NOTHING/DO UPDATE 仲裁语义（Preserve 破口）。
- 影响：T16 GREEN condition 的 UPSERT 冲突目标子句未达成；T11、T12 未开始（执行序 T16 → T11 → T12）；批 A/B/FK/cli/lib 其余全部绿（见验证记录），Blocker 解除前本 Cycle Gate 4 不可达成。

### Issue 候选（范围外，只报告不登记）

`tests/non_int_primary_key_test.rs:148-153`（`create_table_all_keyable_types_accepted` 尾段）断言 `ALTER TABLE k_int ADD CONSTRAINT ck CHECK (v > 0)` 被点名拒绝——本 change Iteration 000 已放开 ADD CONSTRAINT CHECK（001-rework 交付 `alter_add_check`/`alter_drop_check` 刷盘面），该断言自 Iter000 起陈旧；经 stash 实测在干净 HEAD `b545e30` 同样 FAILED（`Expected Error containing "ALTER TABLE ADD CONSTRAINT", got AffectedRows { count: 0 }`），非本 Cycle 改动所致。此前未发现的原因：Iter000 与 Iter002 的验证批次清单均不含 non_int_primary_key_test。影响：本 Cycle 验证批 A 含此文件——Blocker 解除后批 A 仍无法全绿。Plan Context「同用例其余控制断言（……ADD CONSTRAINT CHECK 拒绝）不动」的前提在分支 HEAD 失实。建议并入：与 T11 断言翻正同文件同性质（Iteration 000 放开面的翻正遗留），Plan 可经 rework 将其并入 T11 翻正边界（按 Iter000 交付面翻正为成功 + 约束生效断言），或另行 fix-batch 承载。

### 已完成 / 部分完成 / 未开始

- T16 部分完成：扩展段守卫收窄已实施（`create_table_with_constraints` 扩展段条件改 `idx != pk_index ∨ !explicit_primary_key` + 注释；INT 位置段与 open 谓词逐字节未动）；First test 已建立；除 UPSERT 显式目标子句外全部目标面 GREEN。Gate 3 部分执行（自检发现 Blocker 即停）；Gate 4 未通过。
- T11 未开始；T12 未开始。

### 修改文件与工作区状态

- `src/storage/data/table_manager.rs`（扩展段守卫收窄 + 注释，唯一代码改动）
- `tests/non_int_unique_constraint_test.rs`（新增 First test `first_column_unique_without_explicit_pk_enforced`——含阻塞断言，提交后即为复现现场与恢复时的先行测试）
- 分支 `changes/2026-12-05-ms65-table-definition-evolution`，本 Cycle 全部改动已提交（hash 见提交记录）。

### 验证记录（真实运行，全部 `--test-threads=1` 串行）

- RED（实现前）：`cargo test --test non_int_unique_constraint_test first_column` → FAILED 于重复 INSERT 断言 `Expected Error containing "Duplicate key", got AffectedRows { count: 1 }`——缺陷态真实观察，与 Task Definition 预测观察点及 2026-12-05 探针一致。
- 守卫收窄后同命令：FAILED 于 UPSERT 显式目标断言（即 Blocker）；其前各断言通过——重复 INSERT 拒绝零副作用、NULL 豁免、UPSERT All 臂 DO NOTHING affected 0、目录登记面（tu/tf 各扩展条目 [0]、positional 段空）、显式 PK 首列控制（双段空、PK 通道拒绝）、INT 隐式首列控制（双段空、PK 通道拒绝）。
- 回归（含本 Cycle 改动）：non_int_unique_constraint_test 13 passed/1 failed（失败即 Blocker 断言）；批 A——alter_table 22 / ddl_layout 6 / schema_persistence 18 / ddl_crash_recovery 6 全绿，non_int_primary_key_test 16/17（1 failed = 上列 Issue 候选，干净 HEAD 实测同败）；批 B——constraint_enforcement 28 / secondary_index 7 / non_int_secondary_index 5 / composite_index_lifecycle 27 / update_index_maintenance 11 全绿；FK 7 全绿；cli 162（2 ignored）全绿；lib 617（1 ignored）全绿。

### 与计划的偏差（非实质，已记录）

- First test 未含 UPDATE 唯一拒绝直接断言：keyless 行表（隐式非 INT 首列）UPDATE 带 WHERE 计划期点名拒绝（PK 探测提取不可得，ddl_dml.rs:3078-3090 既有语义）、无 WHERE 全表形态在 keyless 行上为 no-op（实测 `AffectedRows(0)`）——UPDATE 写口对本面不可达；该拒绝面由既有 `six_write_ports_enforce_non_int_and_composite_unique`（显式 PK 表，本 Cycle 未触碰）继续承载，本 test 以同样经由登记树定位行的 UPSERT DO UPDATE / REPLACE 面补强写口证据（该两断言位于阻塞断言之后，待恢复后观察）。
- First test 补 UPSERT 无目标（All 臂）探针：把 Blocker 精确定界到显式目标路由（All 臂零改动拾取成立）。
- 测试组织裁量（执行依据预留）：控制面/登记面/dump→restore 断言并入单个 First test。

### 恢复条件

1. 用户或 Plan 对 Blocker 处置：将 upsert.rs Column 臂「单列条目优先」修复并入本 Cycle（修订 Targets/Forbidden 后继续当前 Cycle）或创建 rework Cycle 承载；Act 按修订后执行依据从阻塞点恢复，先行测试沿用提交在案的 First test（覆盖未变化部分注明来源），阻塞断言翻绿后补跑 T16 Verification 与受影响批。
2. Issue 候选（陈旧断言）处置决定批 A 可否全绿：并入 T11 翻正边界或另行承载，由 Plan 决定。
3. Persisted Evidence：none（维持计划设定；阻塞现场由提交的失败 First test 承载，单命令可低成本复现，不建 Evidence 目录）。

## Plan Review

- Review Result: pending

**Findings**

独立检查范围：阻塞现场增量（提交 `e128cad`，两文件——`table_manager.rs` 扩展段守卫收窄 + First test）逐行阅读；根因独立复核（读码 + Act 报告逐条比对）；torn-flush 候选与陈旧断言候选独立复核（见 Evidence 与 Follow-up Decision）。

根因复核成立：`src/executor/upsert.rs::arbitrate` 的 `ConflictArbiter::Column(idx)` 臂（:322-356）在 `idx == self.pk_index` 时路由 PK 通道，经 `derive_pk_key_legacy`（`src/executor/insert.rs:62-71`——显式臂统一派生、隐式臂 `to_key()` 仅 Int）对 keyless TEXT 行得 `None` → 返回空命中 → 语句落普通插入 → `unique_indexes` 预检循环（insert.rs:535/:648）拒绝。MS66 单列条目仲裁臂（upsert.rs:357-396：`entry.columns == [idx]` 查找 + `gate_unique_values` + `search_all` + 回表核验）已实现，是可复用的同型逻辑。`resolve_conflict_target`（ddl_dml.rs:606-631）对「pk + 单列 UNIQUE」形态经 `is_pk` 接受，零改动成立；All 臂（upsert.rs:259-321）遍历 `unique_indexes` 含 `[pk_index]` 条目——与 Act 的无目标 DO NOTHING affected 0 观察吻合。面保持论证独立核实成立：收窄前任何表不可能有单列 `[pk_index]` 条目——INT 位置段守卫（table_manager.rs:1569）与收窄前扩展段守卫均跳 `idx == pk_index`，组合路径只收 ≥2 列（单列表级 UNIQUE 在 ddl_dml.rs:1618-1641 折叠为列标志，`unique_cols.len() > 1` 才进组合清单）；open 侧（table_manager.rs:1274/:1297）只回读持久节；restore 重放建表路径同守卫；T11 未来面亦安全（ADD COLUMN 新列 idx = count_before ≠ pk_index；PK 迁移列不登记 unique 条目——Plan Context 既有裁定）。

偏差分类：**Plan 遗漏 1（阻塞 Acceptance）**——T16 Task Definition 自相矛盾：计划期调查只追到「登记即强制，消费面零改动自动拾取」，该前提对唯一预检循环与 UPSERT All 臂成立，未追到 UPSERT 显式冲突目标 `Column(idx)` 臂按 `idx == pk_index` 二分路由、不经 `unique_indexes` 循环消费 `[pk_index]` 条目形态的路径。Required behavior「UPSERT 冲突目标生效」与 Forbidden「不触碰 UPSERT 仲裁消费面」在实际代码上不可同时满足。Act 的 Gate 5 阻塞交接成立；Act 未实施越权修复、按最小形态记录后交回 Plan，处置正确。Act Response 其余自报偏差（UPDATE 面不可达、All 臂探针、测试组织）均非实质且记录属实。

Issue 候选复核（范围外，维持只报告不登记）：

1. `tests/non_int_primary_key_test.rs:148-153` ADD CONSTRAINT CHECK 拒绝断言陈旧——Act 的 stash 实测（干净 HEAD `b545e30` 同败）核实成立；本 Review 核对 tasks.md 确认 Iter000/002 验证批次清单均不含该文件（陈旧未暴露原因成立），属 Iter000 放开面的翻正遗留。处置：并入收口 Iteration 翻正清单（tasks.md T14 行已同步，见 Follow-up Decision）。
2. torn-flush 家族候选（b545e30 Review 定性）——本 Review 独立读码复核成立（见 Evidence）；经 TDD 可行性裁定**可行**（受控暂停点先例齐备、诚实 RED 可构造），按用户指令「把发现的那个iss纳入规划解决」并入本 change 新增 Iteration 004（T17）——proposal R18/S30、design D20、tasks.md Iteration 004 已增补，收口顺延 Iteration 005；本轮不展开 004 的 Cycle（等 003 accepted 后按 Map 展开）。

**Acceptance Gaps**

- S29（R17）UPSERT 冲突目标子句未达成：`ON CONFLICT (name) DO NOTHING` 得 `Duplicate key` 而非 affected 0（阻塞断言在案，单命令复现：`cargo test --test non_int_unique_constraint_test first_column -- --test-threads=1`）；其后重开与 dump→restore 断言未观察。
- T11、T12 未开始——S25（R12）、S26（R13）未交付（执行序 T16 → T11 → T12 的后继任务）。

**Evidence**

- 代码：upsert.rs :257-399（arbitrate 两臂全文）、insert.rs :62-71（`derive_pk_key_legacy`）、table_manager.rs :1566-1656（双轨登记守卫现场——扩展段已收窄）与 :1274/:1297（open 回读）、ddl_dml.rs :1618-1641（单列折叠）与 :606-631（`resolve_conflict_target`）。
- torn-flush 复核：catalog.rs :347-395（`insert_table` 与 `flush_commit_point` 两相序）、:933-958（`append_secondary_index`）/ :580（`publish_narrowed_table_row`）/ :1002（`update_table_checks_ddl`）家族入口同型、:1541-1629（`update_field_in_chain` 变长形态——`append_to_chain` :1620 新副本落链尾[页满时落新分配页、缓存脏页]、`delete_named_copies_except` :1627 旧副本删除脏页）、buffer_pool.rs :297-337（`flush_pages`/`flush_all_except` 写穿 storage——两相之间崩溃 ⇒ 删除已持久、新副本与前尾链接未落盘，暴露窗成立）；就地形态（catalog.rs:1595-1618 等长）与崩溃于成功返回后无暴露；`update_table_column_count_ddl`（:553）列数定长值更新走就地形态无暴露。受控暂停点先例：`src/executor/ddl_commit_window.rs`、`src/storage/add_column_count_flush_window.rs`、`src/storage/data_page_write_failpoint.rs`（路径限定 + 一次消费 + 默认不生效 + 不携带运行身份）与消费夹具（tests/ddl_layout_publication_test.rs:98 `crash()`、:166 park、:741 用例全形）。
- 沿用 Act Response 未失效结论：RED 观察、收窄后局部 GREEN 断言清单、回归批次（批 A/B/FK/cli/lib）——HEAD = Act 提交 `e128cad`、工作区干净、覆盖未变化；本 Review 未重跑任何已通过验证。

**Follow-up Decision**

留在当前 Cycle 修复（沿 MS66 Cycle 002 F1/F2 先例——有限修复受当前执行依据约束的修订形态）：Acceptance 未满足的根因是 T16 执行依据的 Plan 遗漏，非 Act 偏离或现状变化；修复目标单一且已定位（Column 臂路由优先级），Act 的最小修复形态经独立复核可行，Act 可裁量等价形态；不需要新调查或新 Cycle 执行上下文。**修订执行依据**（Plan Context 不可改写，本节为最新完整执行依据，与 T16 Task Definition 冲突处以本节为准）：

- T16 Targets 扩入 `src/executor/upsert.rs::arbitrate` 的 `ConflictArbiter::Column(idx)` 臂：**存在单列条目 `entry.columns == [idx]` 时优先经该条目仲裁**（复用 :357-396 既有实现）；无单列条目时维持现有路由（`idx == pk_index` → PK 臂；`idx != pk_index` 且无条目 → Internal error 原样）。原 Forbidden 行「不触碰五写口唯一预检与 UPSERT 仲裁消费面」就此修订为：唯一预检循环（insert.rs:535/:648）、All 臂（upsert.rs:259-321）、PK 臂本体、`derive_pk_key_legacy`、`resolve_conflict_target` 逐字节不动——Column 臂只允许「单列条目优先 + 原路由兜底」这一处路由顺序改动。面保持论证（记录在案，见 Findings）：收窄前 `[pk_index]` 单列条目不存在，条目优先分支只影响本 Cycle 新登记面；既有面（显式 PK 首列、隐式 INT 首列、非首列、组合）行为逐字节不变。
- 先行测试：沿用提交在案的 First test 失败断言（`ON CONFLICT (name) DO NOTHING` 得 Duplicate key）——即该仲裁面修复的 RED，观察点已锁定，无需新用例；恢复后该断言翻绿，其后的重开与 dump→restore 断言补跑观察。
- 恢复条件：Act 从阻塞点恢复当前 Cycle——完成 T16 剩余 GREEN 条件（仲裁面翻绿、重开/restore 补观察、T16 Verification 全批）→ T11 → T12；验证分级不变（默认档）。
- 批 A 判绿口径：`non_int_primary_key_test.rs:148-153` 恢复后预期仍败（已知陈旧断言，翻正归收口 T14）；批 A 判定 = 该断言外全部用例通过，且 :148-153 败因与 Issue 候选定性一致（Expected ADD CONSTRAINT 拒绝，got AffectedRows(0)）。
- 同步处置（授权来源：用户指令「把发现的那个iss纳入规划解决」+「要求不变」，按前置规则 10 执行）：陈旧断言并入收口（Iteration 005）T14 翻正清单；torn-flush 并入新增 Iteration 004（T17，R18/S30/D20），收口顺延 Iteration 005（Depends on 000–004 全部）；Iteration 004 本轮不展开。

**Next Cycle**: None（当前 Cycle 修复，不创建后继 Cycle）

**Next Iteration**: None（Iteration 003 未 accepted）
