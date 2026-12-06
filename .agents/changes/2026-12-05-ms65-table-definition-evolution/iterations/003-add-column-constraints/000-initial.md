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

- Status: reported

**Act Response 覆盖说明**：本 Response 为当前 Cycle 的最新完整快照——含上轮 Gate 5 阻塞交接（保留）、用户指令下的阻塞恢复记录与本轮续做结果（T16 剩余 + T11 + T12 全部交付）。

### 阻塞恢复记录（2026-12-06）

- 恢复指令来源：autopilot 按用户 goal「处理遗留事项，然后继续做 ms65 吧，要求不变」派发的 Iter003 Cycle000 续做；执行依据 = Plan Review 区 Follow-up Decision（提交 `542a5eb`，`Review Result: pending`，要求 Act 继续当前 Cycle）。恢复前置核实：无后继 Cycle、Review Result 仍为 `pending` ✓。
- 恢复点：T16 仲裁面修复从阻塞断言继续——先行测试沿用提交在案的 First test 失败断言（修订执行依据第 2 点），现场复跑确认仍 RED（`cargo test --test non_int_unique_constraint_test first_column -- --test-threads=1` → FAILED 于 `:811` 观察点 `Expected AffectedRows(0) … got Duplicate key`）；工作区自阻塞前结论产生后未变化（HEAD `542a5eb` 干净），其余沿用结论按来源注明。
- 原阻塞交接（保留，已解除）：T16 UPSERT 显式冲突目标 `ON CONFLICT (name)` 得 `Duplicate key` 而非 affected 0——根因 `upsert.rs::arbitrate` Column 臂 `idx == pk_index` 二分路由经 `derive_pk_key_legacy` 对 keyless TEXT 行得 None 空命中落普通插入被唯一预检拒；Act 未越权修复、按最小形态记录交回 Plan；T11/T12 当时未开始；Issue 候选（`non_int_primary_key_test.rs:148-153` ADD CONSTRAINT CHECK 拒绝断言陈旧）已由 Plan 并入收口 T14（批 A 判绿口径随之确立）。

### T16 剩余：UPSERT Column 臂「单列条目优先」修复（修订执行依据）

- RED（现场复跑，2026-12-06）：上列观察点真实失败，与 Plan Review 锁定观察点一致。
- 实现：`src/executor/upsert.rs::arbitrate` 的 `ConflictArbiter::Column(idx)` 臂改为「单列唯一条目 `entry.columns == [idx]` 存在时优先经该条目仲裁（MS66 :357-396 既有实现原样复用——`gate_unique_values` + `search_all` + 回表核验）；无条目维持原路由（`idx == pk_index` → PK 臂原样；`idx != pk_index` 无条目 → Internal error 原文案）」。修订 Forbidden 核实：唯一预检循环（insert.rs:535/:648）、All 臂、PK 臂本体（`derive_pk_key_legacy` 在 ± 行出现 0 次——纯上下文行）、`derive_pk_key_legacy`、`resolve_conflict_target` 逐字节不动；Column 臂仅此一处路由顺序改动（diff 双 hunk 均在 :321-406 区间，`gate_unique_values` 行的 -/+ 为条目仲裁块原样搬移）。
- GREEN：First test 全绿（`ON CONFLICT (name) DO NOTHING` affected 0 翻绿），其后上轮未观察断言本轮全部真实观察通过——DO UPDATE 经唯一目标命中（v=30）、REPLACE 删旧插新、表级折叠同面 `tf`、登记面（tu/tf 扩展条目 [0]、positional 段空）、两控制面（显式 PK 首列双段空走 PK 通道拒绝、INT 隐式首列双段空走 PK 通道拒绝）、close 重开保持、dump→restore 保持（真二进制，dump 渲染 `"name" TEXT UNIQUE`）。T16 全批 14 passed。
- Gate 3 自检修复（测试观察面缺陷，非产品缺陷）：First test 控制面 2 创建 `ti` 后误用控制面 1 扫描的旧 `rows`（不含 `ti`）——补一次 `scan_tables()`（镜像控制面 1 形态）。该段位于原阻塞断言之后、此前从未被观察，属首轮补观察暴露的本 Cycle 自有测试缺陷。

### T11：ADD COLUMN 带 PRIMARY KEY / UNIQUE（R12/S25）

- RED（实现前真实观察）：`cargo test --test add_column_constraint_test -- --test-threads=1` 两用例分别 FAILED 于计划预测观察点——`UNIQUE in ADD COLUMN` / `PRIMARY KEY in ADD COLUMN`（0A000）。
- 实现：
  - 计划臂（`src/parser/planner/ddl_dml.rs` ADD COLUMN 约束矩阵）：`Unique { is_primary: true }` → `primary_key` 标志、`Unique { is_primary: false }` → `unique` 标志提取（拒绝臂放开）；UNIQUE 旗标进容量预检探针（PK 不经列行旗标——create_table 先例）；`AlterTableOp::AddColumn` 增 `unique`/`primary_key` 字段（`src/executor/plan.rs`；plan_format 渲染臂 `..` 解构零改动）。
  - 执行臂（`src/executor/alter_table.rs` AddColumn 臂，MS63 先例同位 spawn 之前）：存量行校验——全部存量行初值相同（DEFAULT 或 NULL）⇒ 判据 = live 行数与初值空性：UNIQUE 非 NULL × ≥2 行 → `DuplicateKey`；PK NULL × ≥1 行 → `NullConstraintViolation`（既有错误族，D13）；键类型非法由计划期 DEFAULT 校验前置排除；空表零行自然通过；窄化在途沿 `DataScanExecutor` 扫描语义拒绝。
  - 存储臂（`src/storage/data/table_manager.rs::alter_add_column`）：树分配（`spawn_blocking IndexManager::new`）+ 全量回填（写锁内，先建后登记 CREATE INDEX 契约；失败走 `abort_add_column_trees` 零副作用出口——未触目录面、树页 best-effort 释放、错误经结果通道传播）；UNIQUE 双轨落段（INT 新列 → positional `unique_roots` 追加 + `CatalogRootSlot::Unique` 槽；非 INT 新列 → 扩展节条目 + `CatalogRootSlot::UniqueConstraint` 槽——open 一致性谓词同形）；列行 `unique` 旗标；PK 身份迁移（新 PK 树回填 + catalog 表行 `pk_column/pk_index/index_root_page_id/explicit_primary_key` 同闭包更新 + 旧 PK 树页提交后 best-effort 释放——放弃路径不释放）；活布局换入（unique_indexes 追加、pk 四字段条件换入）。
  - 提交点：带约束语句走新目录通道 `catalog::add_column_commit_ddl`——列数与新增目录面（扩展唯一条目 / positional 根 / pk 身份 / FK 条目）在**同一次 `update_field_in_chain` 行改写**里原子承载，刷盘沿 `update_table_checks_ddl` 的 T3-R1 prev_tail 判据；无约束语句仍走 `update_table_column_count_ddl`（路径与现状逐字节一致）。
  - 补偿链：`compensate_column_add` 与 `rollback_abandoned_add_column` 扩展——语句前目录面快照（`AddColumnSectionSnapshot`，catalog 行原文）+ 四个非刷盘恢复通道（unique 双轨节 / pk 身份 / FK 尾段），恢复序前置（先面后数后列行，MS63 D9/T7 序同型）；`None` 全空时补偿序列与现状逐字节一致。
- 断言翻正两处（计划列出的翻正面）：`tests/alter_table_test.rs` 删除 `add_column_constraint_declarations_rejected`（两断言随臂失效，验收面移入新文件——翻正方式裁量内的「移入新验收文件」形态，注释留痕）；`tests/non_int_primary_key_test.rs:136-147` 翻正为存量校验面（TEXT PK 无 DEFAULT × 非空 → `NOT NULL` 拒绝；TEXT UNIQUE NULL 初值豁免成功）；`:148-153` 陈旧断言按批 A 判绿口径不动。
- GREEN：`add_column_pk_unique_existing_rows_checked_and_backfilled` + `add_column_pk_migrates_identity_and_enforced` 全绿——空表加列成功、写口唯一性生效（重复拒绝零副作用 / NULL 豁免 / UPSERT `ON CONFLICT (b)` 冲突目标拾取——T16 修复面在 ADD COLUMN 登记上的见证）、同表 INT positional + TEXT 扩展双轨登记面、非空 DEFAULT 重复拒绝表不变零副作用（拒绝后可继续加列的零副作用证明）、单行 DEFAULT 通过、NULL PK 拒绝、PK 身份迁移（catalog `pk_column == "id"`、旧隐式首列身份让位、写口 PK 门在新列、重开保持）、dump 渲染 `UNIQUE`/`PRIMARY KEY` + restore 重建生效（真二进制）。

### T12：ADD COLUMN 带 FOREIGN KEY（R13/S26）

- RED（实现前真实观察）：`add_column_fk_existing_rows_checked_and_enforced` FAILED 于 `FOREIGN KEY in ADD COLUMN`（0A000）。
- 实现：
  - 计划臂：列级 `ColumnOption::ForeignKey` 收集 + D5 矩阵复用——helpers 提升（`ParentSchema` / `fk_column_types_match` / `fk_resolve_action` / `fk_reject_characteristics` → 模块级；`registered_schema` 闭包 → 方法 `fk_registered_parent_schema`；建表臂同一实现，行为零变化）：附加库前缀拒绝 / 父表存在（自引用 = 本表，ALTER 目标已在 builder）/ 被引用组合 = 父显式单列 PK 或登记 UNIQUE（缺省 = 父显式单列 PK）/ 列数与类型族一致 / actions 与 characteristics 能力面；自动名 `<table>_<col>_fkey`（命名种子 = 既有 FK 名 + CHECK 名——约束名空间共享）。
  - pipeline（`src/pipeline.rs` ALTER plan-stage 臂）：ADD COLUMN FK 父表 schema 语句级注入（CREATE TABLE 纯建表分支 `:291` 先例同型——AST 收集父表名、`get_table` 成功即 `register_table_schema`；失败保留计划臂矩阵点名；自引用排除）。
  - 执行臂：父表 TOCTOU 复检 + 父列序号解析（create_table 建表臂先例同型）+ 存量行引用存在性校验（NULL 豁免 A3；非 NULL × ≥1 行 → 初值经父表被引用索引 `fk_parent_index` + `parent_row_exists` 核验——两助手 `pub(crate)` 化复用，键派生入口与写口门同源）；`CatalogForeignKey` 列序号形态下发。
  - 存储臂：FK 尾段随提交点闭包追加（`add_column_commit_ddl` 增 `append_foreign_keys`）；换入 `TableMeta.foreign_keys`（`ForeignKeyMeta` 列序号形态）——写口 FK 门与父侧处置自动拾取；补偿/回退覆盖 FK 尾段恢复（越界子列重开砖化面同防）。
- 断言翻正第三处（偏差，见下）：`tests/foreign_key_test.rs:929-935` Iter001 时代的「`ADD COLUMN` 带 FK 维持拒绝」断言随臂翻正为空表 NULL 豁免成功断言（`expect_affected`）。
- GREEN：S26 断言全绿——空子表加列成功、写口 23503 点名零副作用、NULL 豁免、存量 DEFAULT 引用缺失拒绝表不变零副作用、矩阵拒绝面（父表缺失 / 被引用列无 PK·UNIQUE / 类型族失配）计划期点名、拒绝后同表可继续加列、close 重开 FK 门保持、dump 渲染 `REFERENCES "p"` + restore 重建生效。

### 与计划的偏差（非实质，已记录）

1. **新目录面折叠进提交点闭包**（T11/T12 共同形态）：计划 Investigation Facts 的写序为「列行旗标 / unique 段 / FK 尾段 / pk 字段脏页 → 列数提交点单发布」——独立先写面会在「新面 + 旧列数」中间行副本经常规刷盘路径（eviction/checkpoint）提前落盘时命中重开砖化面（扩展节越界 Internal、`unique_roots` 计数失配 Internal、`pk_index` 越界——open 侧无守卫）。落位为新通道 `add_column_commit_ddl`（面与列数同一次行改写，无中间行副本），单发布点纪律的更严格形态；无约束路径走原通道逐字节不变。等价局部实现（执行依据内），不改验收边界。
2. **回填落位 `alter_add_column` 私有助手**：CREATE INDEX 的 `backfill_tree` 不可直接复用（键派生形态不同：secondary generation 键 vs MS66 声明类型键；且 executor→storage 反向依赖不可取）——新私有助手沿窄化改写扫描同型（链尾 live 行、指向者抑制）+ DEFAULT overlay 宽 schema 读回（CREATE INDEX T3-a 契约同源）+ `Value::derive_index_key` 统一派生（单列 INT 与 `to_key` 逐字节一致）；回填在写锁内执行（较 CREATE INDEX 无锁回填的登记间隙更紧，Plan Investigation Facts 即定位于 alter_add_column 内）。
3. **断言翻正第三处**：Investigation Facts「『FOREIGN KEY in ADD COLUMN』拒绝无既有测试断言」失准——`foreign_key_test.rs:929-935` 存有 Iter001 断言。同性质翻正（ADD COLUMN 矩阵放开的必要后果，与计划内两处同类、翻正方式裁量同源），S26 达成的必要工作；Acceptance「恰两处」的前提（只有两处）失准，实际翻正三处。
4. **D5 helpers 提升**：嵌套定义提升为模块级/方法（等价重构；行为零变化由 FK 批全绿见证）。
5. **First test 首轮夹具修正**（测试自身缺陷，非产品缺陷）：`add_column_constraint_test` 首轮三处——UPSERT 探针行 `(1, 9)` 撞隐式首列主键通道（改 `(11, 1)` 使 b 冲突而 a 新鲜）；dump 在 db2 持锁时运行（改为先 shutdown；T16 先例是对独立 stock 库 dump）；dump 类型名断言 `INT` → `INTEGER`（渲染面既有行为）。
6. **fmt**：全部新增区域 fmt-clean（逐文件与 HEAD 基线差异数核对）；既有非 fmt-clean 区域 Preserve 未整理；提升/新增引起的既有差异位置平移（含原样搬移的 `resolve_action` 等非 fmt 形态随迁）；一处既有非 fmt 块内一行加 `.clone()` 使块内换行点形态变化（`compile_columns.push` 行——Preserve 不重排既有块）。

### 自检发现与遗留 Minor

- Critical / Important：无。
- Minor 留档（不阻塞）：① `AUTOINCREMENT` 表 ADD COLUMN PK 迁移语义未定义（Task Definition 未涉及；实现继承共享计数器单元，分配落新 pk 位——不特判）；② 带多类约束语句对存量行做两次语句快照扫描（CHECK 与 unique/pk/FK 各一次——DDL 冷路径，清晰性优先）；③ `alter_add_column` 参数达 11 个（既有 `too_many_arguments` allow 内）；④ executor 校验快照与 spawn 之间的并发写窗口为 MS63 CHECK 校验同位先例的既有 accepted 形态（本 Cycle 不关闭）；⑤ `add_column_commit_ddl` 文档与 `restore_table_foreign_keys_no_flush` 命名在 `None` 全空路径下的语义注释已写明（无行为歧义）。
- Issue 候选（范围外）：None——上轮两项候选已由 Plan 处置（陈旧断言 → 收口 T14；torn-flush → Iter004）；本轮新发现的第三处陈旧断言已随 T12 翻正（偏差 3），无新增范围外缺陷。

### 验证记录（真实运行，全部 `--test-threads=1` 串行）

- RED×3：T16 仲裁面（First test `:811` Duplicate key，现场复跑）；T11（`UNIQUE/PRIMARY KEY in ADD COLUMN` 0A000）；T12（`FOREIGN KEY in ADD COLUMN` 0A000）——均在实现前真实观察。
- 新增用例 + T16 批：`cargo test --test add_column_constraint_test --test non_int_unique_constraint_test -- --test-threads=1` → 3 passed + 14 passed，0 failed。
- 批 A：`cargo test --test alter_table_test --test ddl_layout_publication_test --test schema_persistence_test --test non_int_primary_key_test --test ddl_crash_recovery_test -- --test-threads=1` → alter_table 21 / ddl_layout 18 / schema_persistence 10 / ddl_crash_recovery 6 全绿；non_int_primary_key 16 passed / 1 failed——唯一败 = `create_table_all_keyable_types_accepted` 的 `:148-153` 既有陈旧断言，败因 `Expected Error containing "ALTER TABLE ADD CONSTRAINT", got AffectedRows { count: 0 }` 与批 A 判绿口径定性逐字一致（判定 = 该断言外全部通过）✓。
- 批 B：`cargo test --test constraint_enforcement_test --test secondary_index_test --test non_int_secondary_index_test --test composite_index_lifecycle_test --test update_index_maintenance_test -- --test-threads=1` → 28 / 7 / 5 / 27 / 11 全绿 0 failed。
- FK 面：`cargo test --test foreign_key_test -- --test-threads=1` → 7 passed（第三处翻正后）。
- 批 C：`cargo test --test cli_test -- --test-threads=1` → 162 passed / 2 ignored。
- lib：`cargo test --lib -- --test-threads=1` → 617 passed / 1 ignored。
- `cargo check`：0 error、0 新警告；触碰文件新增区域 rustfmt --check 干净（既有区域差异与 HEAD 基线一致）。

### Persisted Evidence

- none（维持计划设定；全部验证单命令可复现，Act Response 承载观察结果）。

### Experience Candidates

- None（无可登记的已验证可重复高风险操作；范围外缺陷无新增——三项既有候选均已由 Plan/收口处置落位）。

### 未解决问题

- 无阻塞。Iteration 004（torn-flush T17）/ 005（收口，含 `:148-153` 翻正）已入 Map 未展开，不归本 Cycle。
