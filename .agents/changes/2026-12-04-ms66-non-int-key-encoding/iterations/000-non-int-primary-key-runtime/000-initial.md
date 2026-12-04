# Iteration 000 / Cycle 000: 非 INT 单列主键运行期可用

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T1, T2, T3, T4
- Inherited scope: proposal 的 R1–R10 与 S1–S17、默认假设 A1–A5；design 的 D1–D10
- Excluded scope: 恢复与持久化（Iteration 001）、唯一约束与组合 UNIQUE（Iteration 002）、二级索引面（Iteration 003）、白名单与全量回归（Iteration 004）

**Objective**

文本等非 INT 类型可声明为单列主键；写入按 32 字节派生键入索引并强制唯一性；主键等值查询走索引并回表核验；INT 键字节与现有行为逐字节不变。

**Investigation Facts**

- Starting point: 基点 `master` 提交 `87434ec`，change 分支 `changes/2026-12-04-ms66-non-int-key-encoding`。当前 `Value::to_key()` 只对 `Value::Int` 返回键；非 Int 键位是无键行。变更前验证未运行（本 Cycle 的先行测试即变更前观察）。
- Current-State Evidence:
  - 键与节点：键定长 32 字节（`src/storage/page_format/key.rs:4`）；叶槽条目 32 字节键加 6 字节 RowId（`src/storage/btree/node.rs:211`）；`LeafNode::insert` 允许重复键（`src/storage/btree/node.rs:195`），`IndexManager::delete_exact` 在重复键中只删指定条目（`src/storage/btree/index_manager.rs:552`）。
  - 派生面：`to_key`（`src/executor/value.rs:395`）仅 Int；`secondary_index_key`（`:412`）对 String 用 `fixed32_string_key`，其余类型与 NULL 返回 None；`derive_secondary_index_key`（`:674`）按世代拼接，超 32 字节返回 None；`secondary_range_bounds`（`:699`）算范围哨兵。
  - 计划期拒绝：非 INTEGER 显式主键 `src/parser/planner/ddl_dml.rs:1501`；非 INT 列 UNIQUE `:1620`、`:1645`；组合 UNIQUE `:1633`；AUTOINCREMENT 门 `:1519` 排在主键门之后；错误变体 `PlanError::UnsupportedConstraint` 映射 SQLSTATE 0A000（`src/parser/error.rs:56`、`:166`）。
  - 写路径门序（INSERT）：日期 coerce → FLOAT 升格 → DECIMAL/BLOB coerce → AUTOINCREMENT → NOT NULL → 键位类型门 `KeyTypeMismatch`（`src/executor/insert.rs:262`）→ PK 重复预检 `search` 命中即 `DuplicateKey`（`:279`）→ UNIQUE 预检（`:297`）→ 一般类型门 `ColumnTypeMismatch`（`:320`）→ CHECK（`:345`）→ 写入（`:364`）→ 索引条目（`:398`、`:405`、`:412`）。
  - UPDATE rekey：`src/executor/update.rs:396-419` 按 `pk_assigned` 与 `to_key()` 三分支（未赋值 `update`；None 删旧键；同键 `update`；新键先 `delete` 再 `insert`）；唯一索引四分支 `:428-451`；二级索引 `delete_exact` + `insert` `:462-479`。
  - DELETE：定位 `search`（`src/executor/delete.rs:141`）→ 墓碑写（`:177`）→ `record_version`（`:205`）→ 补链指针（`:214`）→ 清索引条目（`:228`、`:233`、`:240`）。
  - UPSERT：`prepare_row` 键位门（`src/executor/upsert.rs:166`）、`arbitrate`（`:186`）、`insert_row` 预检（`:266`、`:278`）、`apply_do_update` rekey 碰撞预检（`:457`）、`delete_conflict_row` 清理（`:765`）。
  - `CALL write_row` 归一为 `PhysicalPlan::Insert` 并复用 `InsertExecutor`（`src/pipeline.rs:2957`、`:3043`、`:3050`），无独立写路径。
  - 计划面路由：`extract_pk_from_where_gated`（`src/parser/planner/query.rs:3899`）在 `pk_type_known_non_int`（`:3889`）为真时返回 None；`has_non_keyable_pk_literal_leg`（`:3794`）按 `to_key().is_none()` 判定；`is_simple_pk_equality`（`:3716`）为真且取到键时产 `PhysicalPlan::IndexScan`（`:2401`）；`src/executor/scan.rs:69` 的 `is_keyless` 按键列类型非 Int 回退数据页。
  - 索引执行器：`IndexScanExecutor` 用 `search` 取单个 RowId 后读行返回，不核验（`src/executor/index_scan.rs:69`、`:73`）。
  - 反向映射：`IndexManager::row_to_key` 在 `from_root` 打开后为空（`src/storage/btree/index_manager.rs:255`）；`find_key_by_row_id`（`:758`）在写闸门内读。
  - 错误面：`KeyTypeMismatch` Display 为 `key column '{column}' expects {expected}, got {actual}`（`src/storage/error.rs:94`）；`DuplicateKey` 为 `Duplicate key`（`:88`）；`storage_error_sqlstate` 只分类 `QueryMemoryExceeded` 与 `CheckViolation`（`src/pipeline.rs:2159`），键位错误无 SQLSTATE。
  - `auto_increment_derive` 取键前 8 字节按大端 i64 求最大（`src/storage/data/table_manager.rs:670`）。
- Code and Critical Path: 计划期 `build_create_table` → `create_table_with_constraints` 建 PK 树 → 写执行器派生键并预检 → `IndexManager` 写单元落条目与反向映射 → 计划面 `IndexScan` 读路径。派生入口是这条链上写路径、计划面与后续恢复的共同前提。

**Task Definitions**

### T1: 键派生基座与核验原语

- Requirement/Scenario: R4、R8 / S2、S8
- Depends on: None
- Targets: `src/executor/value.rs`（`to_key`、`secondary_index_key`、`derive_secondary_index_key` 同文件）、`src/storage/error.rs`
- Current behavior: 只有 Int 派生键；无规范字节、无稳定哈希、无 NaN 判定、无回表核验原语；键位错误面没有 NaN 的表达。
- Required behavior: 新增统一派生入口，按索引键列类型集合决定形态——全部键列为 Int 时字节与现有单列及世代 1 编码逐字节一致；含任一非 INT 键列时返回 1 字节形状标签加 15 字节保留加 FNV-1a 128 位哈希；任一分量 NULL 返回 None。新增按 design D3 表的规范字节函数，NaN 返回 None。新增按 `Value::equals` 逐列比对的核验原语。新增 `StorageError::InvalidKeyValue { column, reason }`，Display 点名列与原因。
- Preserve: `to_key`、`secondary_index_key`、`derive_secondary_index_key`、`secondary_range_bounds` 的签名与字节；INT 单列与 INT 组合键字节；`auto_increment_derive` 的前 8 字节大端前提。
- Forbidden: 不改 `Key` 的 32 字节定长；不改 B-Tree 节点布局与页格式；不新增依赖；不使用 `DefaultHasher`。
- First test: `src/executor/value.rs` 内 `#[cfg(test)]` 新增单元测试：INT 单列与组合键字节与既有编码逐字节相等；每种非 INT 类型的规范字节固定向量；FNV-1a 128 固定向量；构造碰撞输入下 `key_columns_match` 仍能区分两值；NaN 规范字节为 None；NULL 派生为 None。命令 `cargo test --lib value:: -- --test-threads=1`，先观察 RED。
- GREEN condition: 新增单元测试全绿，`value.rs` 既有测试（含 `secondary_index_key_preserves_int_bytes`、`composite_key_orders_prefix_before_next_int`、`legacy_single_column_derivation_matches_secondary_index_key`）保持绿。
- Verification: `cargo test --lib -- --test-threads=1` 全绿。
- Stop when: 需要改 `Key` 定长、改节点布局或新增依赖时返回 Plan。

### T2: 计划期放开非 INT 显式主键并建树

- Requirement/Scenario: R1、R9 / S1、S15
- Depends on: T1
- Targets: `src/parser/planner/ddl_dml.rs`（`build_create_table` 的主键类型门 `:1501`）、`src/storage/data/table_manager.rs`（`create_table_with_constraints` 的 PK 树建立 `:1259`）
- Current behavior: 显式主键声明类型非 Int 时以 `UnsupportedConstraint("NON-INTEGER PRIMARY KEY")` 计划期拒绝；AUTOINCREMENT 门在其后。
- Required behavior: 显式主键声明类型为可键控类型（Int、String、Date、Timestamp、Bool、Float、Decimal、Blob）时建表成功，PK 树照常建立；AUTOINCREMENT 仍要求 INTEGER 主键，声明在非 INT 主键上时以现有文案点名拒绝；`FOREIGN KEY`、`ADD COLUMN` 带 `PRIMARY KEY`/`UNIQUE`、`ALTER TABLE ADD CONSTRAINT` 的拒绝面不变。
- Preserve: 拒绝面错误变体与 SQLSTATE；AUTOINCREMENT 门与主键门的相对次序；隐式首列主键通道（A1）。
- Forbidden: 不放开组合主键；不放开外键与 `ADD COLUMN` 带约束；不改 catalog 表行格式。
- First test: 新增 `tests/non_int_primary_key_test.rs`：`create_table_text_primary_key_accepted`、`create_table_all_keyable_types_accepted`、`autoincrement_on_non_int_pk_still_rejected`；并把 `tests/constraint_enforcement_test.rs` 的 `create_table_non_integer_pk_rejected_side_effect_free` 改为断言建表成功且唯一性生效。命令 `cargo test --test non_int_primary_key_test -- --test-threads=1`，先观察 RED。
- GREEN condition: 新测试与改写后的既有测试全绿；`legacy_non_integer_pk_table_still_usable` 保持绿。
- Verification: `cargo test --test non_int_primary_key_test --test constraint_enforcement_test -- --test-threads=1` 全绿。
- Stop when: 建表路径需要改 catalog 行格式或需要为非 INT 主键新增持久标记时返回 Plan（design D5 假定不需要）。

### T3: 六个写口的键位门、重复预检与索引维护

- Requirement/Scenario: R1、R8 / S1、S5、S8、S9、S13、S14、S16、S17
- Depends on: T1、T2
- Targets: `src/executor/insert.rs`、`src/executor/upsert.rs`、`src/executor/update.rs`、`src/executor/delete.rs`、`src/storage/data/table_manager.rs`（键派生调用点）
- Current behavior: 键位门只对 Int 键列生效且 `expected` 硬编码 `INT`；PK 重复预检用 `search` 单键命中即判重复；非 Int 键位是无键行，不预检、不入索引；UPDATE rekey 按 `to_key()` 三分支；DELETE 用定位键删 PK 条目。
- Required behavior: 键位值可派生键时，派生键后用 `search_all` 取全部候选，逐候选读回可见行并用核验原语比对，命中即 `DuplicateKey`；写入后按派生键插索引条目；UPDATE rekey 按新派生键删旧插新且碰撞预检同样核验；DELETE 与 REPLACE 冲突行清理按派生键删除且只删本行条目。键位值类型与列声明类型不符时按现有 `KeyTypeMismatch` / `ColumnTypeMismatch` 拒绝，`expected` 为列声明类型名。NaN 键值以 `InvalidKeyValue` 点名拒绝。NULL 键位保持无键行。
- Preserve: 门序（NOT NULL → 键位门 → PK 重复 → UNIQUE → 一般类型门 → CHECK → 写入 → 索引条目）；`delete_exact` 只删指定条目；索引写单元与写侧闸门；放弃回收的键释放契约；隐式首列主键下非 INT 首列仍允许重复（S17）。
- Forbidden: 不改 WAL 记录格式；不改页格式；不改 `IndexManager` 写单元边界；不引入并行写者。
- First test: `tests/non_int_primary_key_test.rs` 追加：六写口重复拒绝零副作用、UPDATE 改键成功与碰撞、DELETE 后同值可重插、NaN 拒绝、键位类型不匹配拒绝、NULL 键位无键行、并发同键一方成功一方重复、取消后无半写条目。命令 `cargo test --test non_int_primary_key_test -- --test-threads=1`，先观察 RED。
- GREEN condition: 新测试全绿；`key_type_conformance_test`、`write_type_conformance_test`、`update_index_maintenance_test`、`upsert_test`、`keyless_row_test` 保持绿。
- Verification: `cargo test --test non_int_primary_key_test --test key_type_conformance_test --test write_type_conformance_test --test update_index_maintenance_test --test upsert_test --test keyless_row_test -- --test-threads=1` 全绿。
- Stop when: 需要改 WAL 记录格式、页格式或写单元边界时返回 Plan。

### T4: 计划面等值路由与索引执行器核验

- Requirement/Scenario: R1、R4 / S1、S2
- Depends on: T1、T3
- Targets: `src/parser/planner/query.rs`（`pk_type_known_non_int` `:3889`、`has_non_keyable_pk_literal_leg` `:3794`、`extract_pk_from_where_gated` `:3899`、`extract_pk_from_where` `:3952`）、`src/executor/scan.rs`（`is_keyless` `:69`）、`src/executor/index_scan.rs`
- Current behavior: 键列类型非 Int 时计划期分流到数据页臂；`IndexScanExecutor` 取单个 RowId 后直接读行返回，不核验。
- Required behavior: 键列可派生键时主键等值谓词路由到 `IndexScan`；`IndexScanExecutor` 改为 `search_all` 取全部候选并逐个读回可见行核验，只返回匹配行；键列不可派生时保持数据页臂；`EXPLAIN` 反映实际计划。
- Preserve: `has_pk_equality` 的 Eq/AND 递归与 OR 保守 false；占位符腿不算字面量腿；派生表别名与系统目录的主键注册形态。
- Forbidden: 不新增主键范围路由；不改 `IndexScanAll` 与 `IndexRangeScan` 的二级索引语义（Iteration 003 处理）。
- First test: `tests/non_int_primary_key_test.rs` 追加 `text_pk_equality_uses_index_scan`（EXPLAIN 含 IndexScan 且结果正确）与 `hashed_key_collision_equality_returns_only_matching_row`（构造碰撞输入）；`tests/keyless_eq_routing_test.rs` 中断言旧分流行为的用例改为新路由预期。命令 `cargo test --test non_int_primary_key_test --test keyless_eq_routing_test -- --test-threads=1`，先观察 RED。
- GREEN condition: 新测试与改写后的 `keyless_eq_routing_test` 全绿。
- Verification: `cargo test --test non_int_primary_key_test --test keyless_eq_routing_test -- --test-threads=1` 全绿；真实 CLI 端到端：`rtsql <db> "CREATE TABLE t(code TEXT PRIMARY KEY, v INT); INSERT INTO t VALUES ('A',1); SELECT v FROM t WHERE code='A';"` 与 `EXPLAIN` 输出核验。
- Stop when: 需要改计划缓存键或新增注册表字段时返回 Plan（design D6 假定不需要新增缓存机制）。

**Invariants**

- INT 键字节、INT 索引的范围访问与 AUTOINCREMENT 派生不变。
- 键相等性严格等于 `Value::equals`；DECIMAL 按规范形、BLOB 按字节、`-0.0` 归一为 `0.0`、NaN 不可作键值。
- NULL 键位保持无键行与 `UNIQUE` 豁免。
- 隐式首列主键通道不变（A1）。
- 所有经索引的等值与唯一性判定都回表核验。
- 现有错误变体与 SQLSTATE 面不变，本 Iteration 只新增 `InvalidKeyValue`。
- 写路径门序与违反零副作用契约不变。

**Acceptance**

- S1：TEXT 主键建表、插入、重复拒绝零副作用、等值查询走索引（`EXPLAIN` 显示索引扫描）。
- S2：构造碰撞输入下等值查询只返回匹配行，唯一性不误判。
- S5（主键部分）：六个写口对重复主键都拒绝且零副作用。
- S8（主键部分）：Date、Timestamp、Bool、Float、DECIMAL、BLOB 主键唯一性与等值正确；DECIMAL `1.0` 与 `1.00` 同值；`-0.0` 与 `0.0` 同值；NaN 写入点名拒绝。
- S9：键位类型不匹配按现有类型门点名拒绝。
- S13：UPDATE 改键碰撞零副作用，改成新值后旧键查不到、新键可查。
- S14：DELETE 后同值可重插。
- S15（主键部分）：非 INT 主键不再计划期拒绝；外键、`ADD COLUMN` 带约束、`ALTER TABLE ADD CONSTRAINT` 仍点名拒绝；AUTOINCREMENT 在非 INT 主键上仍拒绝。
- S16：并发同键一方成功一方重复；取消后无半写索引条目。
- S17：未声明主键的表首列为 TEXT 时仍允许重复。

**Requirements Traceability Matrix（本 Iteration）**

| Requirement | Task | First Test |
|---|---|---|
| R1 | T2、T3、T4 | `create_table_text_primary_key_accepted`、`text_pk_equality_uses_index_scan` |
| R4 | T1、T3、T4 | `hashed_key_collision_equality_returns_only_matching_row`、value.rs 碰撞单元测试 |
| R8 | T1、T3 | value.rs 规范字节与 NaN 单元测试、`nan_key_value_rejected` |
| R9 | T2 | `create_table_all_keyable_types_accepted`、`autoincrement_on_non_int_pk_still_rejected` |

change 级 RTM（R1–R10 对 T1–T14 的完整映射）见 `../../tasks.md`。

**Verification**

- 派生基座：`cargo test --lib -- --test-threads=1`，观察 value.rs 单元测试与既有测试全绿。
- 计划期与写路径：`cargo test --test non_int_primary_key_test --test constraint_enforcement_test --test key_type_conformance_test --test write_type_conformance_test --test update_index_maintenance_test --test upsert_test --test keyless_row_test -- --test-threads=1`。
- 计划面路由：`cargo test --test keyless_eq_routing_test -- --test-threads=1`。
- 真实入口端到端：`cargo build` 后用 `rtsql <db>` 执行建表、插入、重复插入、等值查询与 `EXPLAIN`，直接观察输出与退出码。
- 失败含义：任一目标未通过即视为 Acceptance 未满足，不进入下一 Iteration。

**Gate 2 Readiness**

Step 5 审查通过；RTM 无 Missing，无 Simplified；设计闭合；Cycle 与 tasks、design 一致；Persisted Evidence 为 none。BLOCKED：无。三项待确认已由用户 2026-12-04 裁定：不实现旧库兼容路径（原 T12 删除）；新增 `StorageError::InvalidKeyValue` 并把 CREATE INDEX 类型门放开到全部可键控类型。Gate 2 通过（用户 2026-12-04 批准计划）。

**Risks and Notes**

- FNV-1a 128 的具体实现、形状标签取值、辅助函数命名与放置位置由 Act 决定，不影响可观察行为。
- `tests/support/index_key_encoding.rs` 是评估用原型，不进入产品库，本 Iteration 不引用。
- 碰撞测试需要能构造同派生键的两个不同值；Act 可用固定输入加测试专用钩子，或选取已知碰撞前缀。
- 旧库静默错读：用户 2026-12-04 裁定不承担前后兼容，本阶段不实现旧库检测；旧版本建的含非 INT 键列索引的库用新代码打开时等值查询可能静默漏行。MS36 的 G1/G2 旧库样本只有 INT 主键且无二级索引，不受影响。

## Act Response

- Status: pending

## Plan Review

- Review Result: pending
