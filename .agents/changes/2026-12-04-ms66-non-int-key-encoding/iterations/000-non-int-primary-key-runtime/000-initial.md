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

- Status: reported

### 实际改动

**T1 键派生基座与核验原语**

- `src/executor/value.rs`：新增 `Value::derive_index_key(columns, values)`（D1 统一入口：全 INT 键列逐字节承载既有单列/世代 1 编码，含非 INT 键列产出 1 字节形状标签 + 15 字节保留 + FNV-1a 128 哈希；NULL 分量、列数不配对、NaN 返回 None）；模块级 `HASHED_KEY_LABEL = 0x01`、`fnv1a128`（偏移基 `0x6c62272e07bb0142_62b821756295c58d`、素数 `2^88+2^8+0x3b`，固定向量锁定）、`key_type_tag`、`canonical_key_bytes`（D3 规范字节：TEXT UTF-8、BLOB 原始、Date i32 BE、Timestamp i64 BE、Bool 1 字节、Float 位模式 BE 且 `-0.0` 归一、DECIMAL 规范形系数 i128 BE + scale、Int i64 BE；NaN → None）、`key_columns_match`（D4 核验原语，按 `Value::equals` 逐列）。既有 `to_key`/`secondary_index_key`/`derive_secondary_index_key`/`secondary_range_bounds` 签名与字节未动。
- `src/storage/error.rs`：新增 `StorageError::InvalidKeyValue { column, reason }`，Display `invalid key value for column '{column}': {reason}`；SQLSTATE 面不变（无映射）。
- 首测：value.rs `#[cfg(test)]` 新增 8 个单元测试（INT 既有编码逐字节相等、各类型规范字节固定向量、FNV 固定向量、哈希布局与类型标签进哈希输入、DECIMAL 1.0/1.00 同键、NULL 分量 None、NaN None、`key_columns_match` 区分碰撞值）。RED 观察为测试目标编译失败（API 不存在，39 个 E0425/E0599），实现后 GREEN。途中 FNV 偏移基常量抄写错误（`227e` vs `272e`）被固定向量测试当场拦截，修正后通过——固定向量先于实现独立计算，验证了测试的判错能力。

**T2 计划期放开非 INT 显式主键并建树**

- `src/parser/planner/ddl_dml.rs` `build_create_table`：删除「显式主键必须 INTEGER」计划期门（`UnsupportedConstraint("NON-INTEGER PRIMARY KEY")`），改为记录 `pk_declared_type`；AUTOINCREMENT 门在原位置显式承载「INTEGER only」前提（主键列声明类型非 INT 或非主键列时以既有文案 `AUTOINCREMENT (INTEGER PRIMARY KEY columns only)` 拒绝，错误面与相对次序不变）。隐式首列主键通道（A1）与外键/`ADD COLUMN` 带约束/`ALTER TABLE ADD CONSTRAINT` 拒绝面未动。
- `src/storage/data/table_manager.rs`：无需改动——`create_table_with_constraints` 的 PK 树建立本就无条件（由新测试 S15 证实）。
- 首测：新增 `tests/non_int_primary_key_test.rs`（`create_table_text_primary_key_accepted`、`create_table_all_keyable_types_accepted`（含 S15 拒绝面断言）、`autoincrement_on_non_int_pk_still_rejected`）。RED：三用例全失败（建表被拒）。`tests/constraint_enforcement_test.rs` 的 `create_table_non_integer_pk_rejected_side_effect_free` 改写为 `create_table_non_integer_pk_accepted`（六类型建表成功 + INTEGER/隐式通道保持）。

**T3 六个写口键位门、重复预检与索引维护**

- `src/executor/insert.rs`：新增共享辅助 `derive_pk_key`、`derive_pk_key_legacy`（A1/S17 显式性分支：隐式首列主键一律 `to_key` 既有语义）、`value_matches_column`、`gate_pk_value`（NULL 放行、变体不符 `KeyTypeMismatch` expected=声明类型名、NaN → `InvalidKeyValue`）、`pk_value_matches`（消费 `key_columns_match`）、`read_visible_row_values`（墓碑/`SlotNotFound` → None）、`pk_duplicate_exists`（D4：`search_all` + 逐候选回表核验；不可读/墓碑候选保持修复前 search 命中语义判重复——MS21 2.6 REPLACE 容忍臂清理契约与取消回收测试锁定该语义）。INSERT 键位门换用显式性分支 + `gate_pk_value`，重复预检换 `pk_duplicate_exists`，索引条目按派生键。
- `src/executor/update.rs`：SET 键列门按显式性分支（显式走 `gate_pk_value` + 核验碰撞预检，隐式保持既有 INT 门）；coerce（日期族/DECIMAL/BLOB/FLOAT 升格）移到键位门之前（INT 主键 coerce 恒等，可观察行为不变）；Step 7 四分支派生键改 `derive_pk_key_legacy`。
- `src/executor/upsert.rs`：`prepare_row`/`apply_do_update` 键位门按显式性分支（DO UPDATE 的 FLOAT 升格移到门之前）；`arbitrate` PK 两臂改 `search_all` + 回表核验（不可读候选按冲突处理）；`insert_row` 预检核验化；PK 条目写入/维护/rekey 全部派生化；`delete_conflict_row` PK 条目删除改 `delete_exact(key, rid)` 只删本行条目。
- `src/executor/delete.rs`：PK 条目删除由歧义 `delete(key)` 改 `delete_exact(key, rid)`（INT 主键删除的条目与修复前逐字节相同）。
- `src/storage/data/table_manager.rs` `alter_drop_column` 重写两腿：DELETE 腿旧 PK 条目按派生键 `delete_exact`、INSERT 腿新条目按派生键插入（均带显式性分支）。首测 `text_pk_table_rewritable_after_drop_column`：RED（重写后索引条目悬在墓碑槽上，全表 DELETE 清掉悬空条目而存活行不可达），修复后 GREEN。
- `src/parser/planner/ddl_dml.rs` `resolve_conflict_target`：`ON CONFLICT (pk)` 目标不再要求 INT 声明主键——非 INT 主键已有索引条目且执行器仲裁按值核验（`upsert_test::replace_dangling_slot_entry_removed_by_hit_key` 因此要求仲裁保留不可读候选命中语义）。
- 首测：`non_int_primary_key_test.rs` 追加 9 用例（六写口重复拒绝零副作用、全类型唯一性与相等、NaN 执行器级拒绝、键位类型不匹配 expected=声明类型、NULL 无键行、UPDATE 改键成功与碰撞零副作用、DELETE 后重插、UPSERT/REPLACE 三形态、并发同键、取消后索引自洽）。RED：9 失败（唯一性不强制等），GREEN 后全绿。

**T4 计划面等值路由与索引执行器核验**

- `src/executor/plan.rs`：`IndexScanNode` 新增 `pk_probe: Option<Value>`。
- `src/parser/planner/query.rs`：`pk_type_known_non_int` 前提改「不可派生键」（显式主键全部可键控类型不再分流，隐式非 INT 首列仍分流，S17）；`extract_pk_from_where` 按注册键列声明类型经统一派生入口派生（显式主键或 INT 列；隐式与未注册回退 `to_key`），UPDATE/DELETE 计划臂因此获得非 INT 主键定位能力；新增 `extract_pk_probe_from_where`/`extract_pk_probe_from_where_gated`（定位键 + 探测值形态，SELECT 臂专用）；`has_non_keyable_pk_literal_leg` 的字面量可键控性改按派生判定（显式主键仅 NULL 字面量不可派生）；`IndexScan` 构造携带 `pk_probe: Some(literal)`。
- `src/pipeline.rs`：`IndexScan` 执行器装配注入 `with_pk_probe(node.pk_probe)`。
- `src/executor/index_scan.rs`：新增探测值形态——`search_all` 全候选逐个读回可见行按 `Value::equals` 核验只返回匹配行（快照臂/非快照臂读回与既有逐字节同型，结果物化后逐 `next()` 产出）；`None` 探测值保持旧单候选形态（直呼构造行为不变）。
- 首测：`text_pk_equality_uses_index_scan`（EXPLAIN 含 `IndexScan t`、结果正确、WHERE 形态 UPDATE/DELETE 可达）与 `hashed_key_collision_equality_returns_only_matching_row`（lib 级条目移植构造碰撞态——FNV-1a 128 下诚实输入不可构造碰撞，计划 Risks and Notes 授权测试专用钩子，实际采用夹具移植而非产品钩子）。RED：前者失败（数据页臂无 IndexScan、WHERE DML 计划期拒绝）；后者当时经数据页臂即绿——路由正确性由前者的 EXPLAIN 断言锁定，两者同夹具形状，T4 后碰撞查询实际走核验后的索引路径并保持绿。`keyless_eq_routing_test` 无需改写：其全部夹具为隐式键列或 lib 直建（`explicit_primary_key=false`）表，旧分流预期在新前提下依然成立（与计划「改写旧分流用例」的预期不同，见偏差）。

### 与计划的偏差及原因

1. **T2 改写既有测试的唯一性断言移至 T3**：T2 First test 要求 `create_table_non_integer_pk_rejected_side_effect_free` 改写为「建表成功且唯一性生效」，但唯一性强制是 T3 写路径的行为；T2 后先断言建表成功（S15 面），T3 补齐重复拒绝断言（T3 期间同文件由新用例覆盖六写口重复拒绝）。两任务 Verification 命令在其各自边界全绿。
2. **T3 每任务先测中未列的三个计划范围内修复**（均先测后改，RED→GREEN）：
   - `alter_drop_column` 重写腿按 `to_key` 派生，在非 INT 主键表上丢失条目维护（T3 Targets 列明 `table_manager.rs` 键派生调用点）；
   - `resolve_conflict_target` 的 INT 前提翻转（「非 INT 主键无索引条目」前提不再成立，UPSERT (pk) 目标形态是 S16 的可达面）；
   - 隐式首列主键通道的显式性分支（S17/A1）：T3 初版实现把唯一性强制扩散到隐式非 INT 首列表，`create_table_non_integer_pk_accepted` 与 `legacy_non_integer_pk_table_still_usable` 当场失败暴露，分支修复后恢复。
3. **T3 中 `keyless_eq_routing_test` 未按计划改写**：计划预期「断言旧分流行为的用例改为新路由预期」，实际该文件全部夹具是隐式键列/lib 直建表（`explicit_primary_key=false`），旧分流预期在新前提下本就成立，逐条核对后无需改动。
4. **UPDATE 键位门与 coerce 的次序**：既有次序是键位门在前、coerce 在后；统一门按声明类型裁决值变体，要求门看 coerce 对齐后的值（否则 DATE/DECIMAL/FLOAT 主键的合法 UPDATE 被误拒），故 coerce 移到门之前。INT 主键 coerce 恒等，既有错误面逐字节保持（`key_type_conformance_test` 全绿证实）。
5. **重复预检/仲裁对不可读候选的语义**：D4 字面是「读回可见行按值比对」，但 MS21 2.6 的 REPLACE 悬空条目清理契约（`upsert_test` 在 T3 保持绿清单内）要求不可读候选保持修复前「search 命中即冲突/重复」语义；按值核验只改变可读候选的裁决（碰撞正确性），不可读候选语义逐字节保持。
6. **T1 RED 观察形态**：静态类型语言下新 API 不存在，RED 表现为测试目标编译失败（39 个错误），非断言失败；固定向量先经 Python 独立计算后写入测试。

### 自检发现、已修复内容与遗留 Minor 问题

- 已修复（见上）：FNV 偏移基常量抄写错误、隐式通道唯一性扩散回归、DROP COLUMN 重写条目维护缺失、REPLACE 悬空条目契约回退、NULL 键位探针测试夹具的两处测试自身错误（`expect_count` 探针改 not-found 断言；窄化后 INSERT 列数）。
- 遗留 Minor（记录不处理，均不阻塞 Acceptance）：
  - `table_manager.rs` 放弃回收的键位无键判定（`values[pk_index].to_key().is_none()`）把显式非 INT 主键行归为无键链头——回收提前停止、旧版本多保留（保守方向，无正确性损失）；放弃回收统一派生是 Iteration 001（T5）范围。
  - 哈希碰撞态下 UPDATE/DELETE 的定位（`search` 首候选）与 PK 条目 `update` 原语是值无关的——诚实 SQL 不可构造碰撞，该形态只在夹具/损坏态可达；彻底修复需把探测值穿入 `UpdateNode`/`DeleteNode`（计划面结构改动），本 Iteration 未做，候选问题登记见 Experience Candidates。
  - 显式非 INT 主键表上 NULL 键位行不入索引，全表扫描的索引枚举臂看不到该行——与 INT 主键表既有语义同族（INT 表 NULL 键位行同样仅数据页臂可见），按 A2 文档化语义归一。

### 验证命令与实际结果

- `cargo test --lib value:: -- --test-threads=1`：T1 红（编译失败 39 错）→ 绿（22 passed）。
- `cargo test --lib -- --test-threads=1`：**608 passed, 0 failed, 1 ignored**（T1 与 Cycle 收口各跑一次，均绿）。
- `cargo test --test non_int_primary_key_test -- --test-threads=1`：T2 红（3 failed）→ T3 红（9 failed）→ T4 红（1 failed）→ 绿（**16 passed**）。
- `cargo test --test non_int_primary_key_test --test constraint_enforcement_test -- --test-threads=1`（T2 Verification）：28 + 3 全绿。
- `cargo test --test non_int_primary_key_test --test key_type_conformance_test --test write_type_conformance_test --test update_index_maintenance_test --test upsert_test --test keyless_row_test -- --test-threads=1`（T3 Verification）：8/4/13→14/11/36/13 全绿（途中 `upsert_test::replace_dangling_slot_entry_removed_by_hit_key` 失败暴露不可读候选语义回退，按偏差 5 修复后 36 passed）。
- `cargo test --test non_int_primary_key_test --test keyless_eq_routing_test -- --test-threads=1`（T4 Verification）：**16 + 14 passed, 0 failed**。
- 受影响回归集串行全档（Cycle 收口）：`non_int_primary_key_test`(16) + `constraint_enforcement_test`(28) + `key_type_conformance_test`(8) + `write_type_conformance_test`(13) + `update_index_maintenance_test`(11) + `upsert_test`(36) + `keyless_row_test`(13) + `keyless_eq_routing_test`(14)，全部 0 failed。
- 真实 CLI 端到端（`cargo build` 后 `rtsql new <db>` + 逐语句，观察输出与退出码）：
  - `CREATE TABLE t(code TEXT PRIMARY KEY, v INT)` → `{"affected_rows":0}`，exit 0；
  - `INSERT INTO t VALUES ('A',1)` → `{"affected_rows":1}`，exit 0；
  - `INSERT INTO t VALUES ('A',2)` → `Execution error: Duplicate key`，exit 3（非零）；
  - `SELECT v FROM t WHERE code='A'` → `{"rows":[[1]]}`，exit 0；
  - `EXPLAIN SELECT v FROM t WHERE code='A'` → `IndexScan t (key=01000000000000000000000000000000e378…)`（哈希派生键：标签 `01` + 15 零保留 + FNV-128），exit 0。

### Persisted Evidence

省略（Plan 设为 `none`；所有验证命令可低成本重跑，无白名单情形）。

### Experience Candidates

- Issue 候选（只报告不登记）：哈希碰撞态下 UPDATE/DELETE 定位与 PK 条目 `update` 原语的值无关性——定位用 `search` 首候选、`update(key, rid)` 在同键多行下歧义；诚实 SQL 不可达（碰撞需夹具或损坏态），彻底修复需计划面把探测值穿入 `UpdateNode`/`DeleteNode`。证据：本 Response「遗留 Minor」第二条与 `src/executor/update.rs`/`src/executor/delete.rs` 当前实现。建议 Iteration 002（唯一约束）或专门处置时由 Recorder 登记。
- Runbook 候选：None（本轮验证命令均为既有测试命令的单次执行，无可登记的高风险可重复操作路径）。

### 未解决问题

- 断言旧拒绝面的既有测试（`planner_test.rs` 三处、`legacy_compat_test.rs:770`、`decimal_blob_test.rs` 四处、`cli_test.rs` 两个 dump 用例、`tests/fixtures/legacy/README.md` 三条文案）与 SQLite 差分白名单（`sql_differential_test.rs::KNOWN_DIVERGENCES`）尚未随行为翻转更新——change 级任务 T13（Iteration 004）的范围，不在本 Iteration Verification 命令清单内。
- 放弃回收与 `truncate_table` 的统一派生对齐、恢复重建、dump/restore 渲染——Iteration 001（T5、T6）范围。
- 唯一约束与组合 UNIQUE——Iteration 002；二级索引面——Iteration 003。

## Plan Review

- Review Result: accepted

**Findings**

独立检查范围：`git diff master...HEAD` 全量 diff（src 12 文件 + tests 2 文件）逐块阅读；Act Response 声明逐项与代码核对；关键常量与向量独立复算。不重复运行 act 已实际运行且覆盖未变化的验证（来源：本 Cycle Act Response「验证命令与实际结果」节；本轮只做只读核对）。

1. **Act 声明与代码一致性——全部属实**：
   - T1：`derive_index_key` 布局（标签 `0x01` + 15 保留 + FNV-1a 128 于 `key_bytes[16..]`）、FNV 偏移基/素数常量与四个固定向量、TEXT 'ab' 带标签分量的布局哈希，经 Python 独立复算逐项吻合（含 `0x28f3cdf7a14ff78c1bf56fc016539088`）；`canonical_key_bytes` 与 D3 表一致（`-0.0` 归一、NaN → None、DECIMAL 规范形 + scale）；`key_columns_match` 按 `Value::equals` 逐列。`InvalidKeyValue` 变体与 Display 与声明一致（`src/storage/error.rs`）。
   - T2：计划期「必须 INTEGER」门已删除，AUTOINCREMENT 门显式承载 INTEGER only（`ddl_dml.rs`，文案与次序不变）；`create_table_with_constraints` 的 PK 树建立经读码证实无条件（`table_manager.rs:1263` 一带）——「无需改动」声明成立。
   - T3：六写口显式性分支、`gate_pk_value`（expected = 声明类型名，INT 文案逐字节）、`pk_duplicate_exists`（不可读/墓碑候选判重复）、`delete.rs` 早退（`:147-149`）保证 `delete_exact` 的 rid 恒有值、`alter_drop_column` 两腿派生化、`resolve_conflict_target` 放开——与声明一致。
   - T4：`pk_probe` 链路（`plan.rs` → `pipeline.rs:3294` 注入 → `index_scan.rs` search_all 核验臂）、`pk_type_known_non_int` 前提改「不可派生」、探测值提取与门一致——与声明一致。碰撞测试经 lib 条目移植构造碰撞态，路由正确性由同夹具形状的 EXPLAIN 断言锁定。
2. **偏差分类**（全部非阻塞，不影响 Acceptance）：
   - 偏差 1（T2 唯一性断言移至 T3）：**Plan 遗漏**——T2 First test 把 T3 的写路径行为并入断言；act 按任务边界拆分正确。
   - 偏差 2（三项范围内修复：`alter_drop_column` 重写腿、`resolve_conflict_target`、隐式通道扩散回归）：**Plan 遗漏**——Targets 已列 `table_manager.rs` 调用点但未列明三处交互；均先测后改、RED→GREEN、范围在 T3 Targets 内。
   - 偏差 3（`keyless_eq_routing_test` 未改写）：**Plan 错误**——计划预期与夹具事实不符；本轮独立核对该文件夹具（隐式键列与 lib 直建 `explicit=false`，`tests/keyless_eq_routing_test.rs:155`），旧分流预期在新前提下成立，act 逐条核对后不改写是正确处置。
   - 偏差 4（UPDATE coerce 移到键位门前）：**Plan 遗漏**——既有门序与统一门的交互未列明；INT coerce 恒等、错误面保持（`key_type_conformance_test` 绿）。
   - 偏差 5（不可读候选保持 search 命中语义）：**Plan 遗漏**——D4 字面与 MS21 2.6 REPLACE 清理契约的冲突未在设计中裁决；语义选择有锁定测试，已作为文档化语义记录在 Act Response。
   - 偏差 6（RED 为编译失败）：静态类型语言新 API 的预期形态，非实质。
3. **Minor finding（非阻塞，不要求当前 Cycle 修复）**：
   - `src/pipeline.rs:4985` 注释仍引用旧名 `extract_pk_from_where_gated`（本 diff 将函数更名为 `extract_pk_probe_from_where_gated` 后未同步）——文档陈旧；T15 触碰 pipeline.rs 时顺手更正，或留 Iteration 004 T13。
   - UPDATE rekey None 臂 `delete(key)` 与全表臂按 key 重查的值无关性：与 Issue 候选同类，已并入 T15 执行依据（见 Next Iteration），不在本 Cycle 修复。
4. **Act 报告的 Issue 候选判定**（碰撞态下 UPDATE/DELETE 定位与 PK 条目 `update` 原语值无关性）：**实质缺陷**——读码证实单行定位 `search(key)` 首候选（`update.rs:141`、`delete.rs:141`）、全表臂按 key 重查（`update.rs:124-128`）、`update(key, rid)` 原语按键字节（`index_manager.rs:724`），碰撞态下可产生错行更新/删除与漏处理。**不阻塞本 Iteration Acceptance**：S2 边界只覆盖等值查询与唯一性判定（已核验），S13 预置条件无碰撞，S12（含「重复派生键下删除只删指定条目」）属 Iteration 001 验收。诚实 SQL 在 FNV-1a 128 下不可构造碰撞（夹具/损坏态可达）。**处置**：按用户 goal「中途发现的 iss 直接在当前 change 规划 iter 承载」并入 Iteration 001（新 task T15，写入其执行依据；S12 使 DELETE 定位核验成为 001 的必要条件，UPDATE 定位与全表臂为同类缺陷同机制承载）。登记与否由 experience-recorder 按用户指令处理，本轮只报告不登记。
5. **覆盖核对**：断言旧拒绝面的既有测试（`planner_test` 三处、`legacy_compat_test.rs:770`、`decimal_blob_test` 四处、`cli_test` dump 用例、fixtures README、差分白名单）不在 Iteration 000 验证清单内，属 T13（Iteration 004）——与计划一致，非 Acceptance gap；其中 `test_dump_pk_rendering_matches_enforced_semantics` 夹具为隐式直建表，经核对在 001 渲染门改造下期望保持。

**Evidence**

- diff：`git diff master...HEAD -- src/ tests/`（18 文件，逐块阅读）。
- 独立复算：FNV-1a 128 偏移基/素数/向量与布局哈希（Python，逐项吻合）。
- 读码核对：`src/executor/{value,insert,update,upsert,delete,index_scan,plan}.rs`、`src/storage/{error.rs,data/table_manager.rs,btree/index_manager.rs}`、`src/parser/planner/{ddl_dml,query}.rs`、`src/pipeline.rs`、`tests/non_int_primary_key_test.rs`（16 用例与 RTM 命名一致）、`tests/keyless_eq_routing_test.rs`（夹具前提核对）。
- 沿用验证结论（来源：本 Cycle Act Response，覆盖未变化）：lib 608 绿；受影响回归集 8 文件串行全绿；真实 CLI 端到端（含 EXPLAIN 哈希键）通过。

**Follow-up Decision**

接受（`accepted`）：既有 Acceptance（S1、S2、S5/S8 主键部分、S9、S13、S14、S15 主键部分、S16、S17）全部满足且经独立代码核对，无 Acceptance gap；六项偏差全部非实质（Plan 遗漏/Plan 错误各归位，act 处置正确）；两个 Minor finding 不阻塞且已有承载位置（pipeline.rs 注释随 T15，值无关定位并入 T15）；Issue 候选按用户 goal 并入 Iteration 001（T15），tasks.md 与 Iteration 001 Cycle 执行依据已落笔。修复仍受当前执行依据约束的有限修复情形不存在——无需当前 Cycle 修复。

**Next Cycle**

None

**Next Iteration**

`../../001-persistence-recovery-tools/000-initial.md`（Iteration 001：非 INT 主键的持久化、恢复与工具面——T5、T6、T15；Plan Context: ready）

