# Iteration 003 / Cycle 000: 二级索引面——世代 2 派生、等值核验与范围关闭

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T10, T11
- Inherited scope: proposal 的 R1–R13 与 S1–S24（本 Iteration 验收锚为 R4 二级索引面、R5、R6 与 S6、S7）；design 的 D1–D6、D10；Iteration 000 已交付的哈希派生基座（`Value::derive_index_key` 全 INT/含非 INT 分派、`derive_hashed_index_key` 的 `HASHED_KEY_LABEL` + FNV-1a 128 位形态与固定向量、`canonical_key_bytes`、`key_columns_match`）与 `IndexScanExecutor` 的 `pk_probe` 回表核验臂；Iteration 001/002 已交付的恢复统一派生、`SecondaryIndexMeta::derive_key` 消费面与 catalog 世代尾段承载
- Excluded scope: 库模式 `dump`/`restore` 入口（Iteration 004）；差分白名单、legacy fixture、全量回归（Iteration 005）；`value_from_sqlparser` 字面量集合扩展（Date/Timestamp/DECIMAL/BLOB 等值字面量不经索引探针，走扫描回退——与 Iteration 000 已接受的 PK 探针同面）

**Objective**

CREATE INDEX 接受全部可键控列类型；含非 INT 键列的新索引按世代 2（哈希派生）建树与维护，超容量值入树；二级索引等值查询回表核验，哈希碰撞不产生错误结果；含非 INT 键列的索引不做范围路由，范围谓词回退扫描加过滤且 `EXPLAIN` 可观察；INT 索引的键字节、范围访问与 gen-0/gen-1 派生语义不变。

**Investigation Facts**

- Starting point: change 分支 HEAD `682fc35`（Iteration 002 Cycle 000 最终 Act Response，Plan Review: accepted——本轮写入）。已交付并可依赖（来源：Iteration 002 Cycle 000 Act Response 与 accepted Review，覆盖未变化）：统一派生入口 `Value::derive_index_key`（`src/executor/value.rs:703-736`，全 INT 既有编码；含非 INT 或越容量组合 → `derive_hashed_index_key` `:741-759`：1 字节 `HASHED_KEY_LABEL` 0x01 + 15 字节保留 + FNV-1a 128 位，无容量上限）；`canonical_key_bytes` 覆盖全部类型（NaN→None）；`key_columns_match` 多列回表比对（`insert.rs` 消费先例）；`IndexScanExecutor` 的 `pk_probe` 核验臂（`index_scan.rs`，`search_all` + 可见行 + `Value::equals`）。验证结论沿用：lib 612 passed / 1 ignored；T8 批 105、legacy 16 串行全绿；真实 CLI P1/P5 通过。
- Current-State Evidence:
  - **T10 计划臂、世代赋值与承载**
    - `build_create_index`（`src/parser/planner/ddl_dml.rs:2283`）：类型门 `:2395-2410` 只放行 `Int | String(_)`，其余 `INDEX ON UNSUPPORTED COLUMN '<col>' (only INT and string columns)`；世代赋值 `:2435-2442`：单列 String → 0，否则 1；全 INT >4 列拒绝 `MULTI-COLUMN INDEX EXCEEDS 32-BYTE KEY`（`:2429-2434`，仅 all_int 触发；混型组合无列数门）。修饰面拒绝矩阵（UNIQUE/CONCURRENTLY/IF NOT EXISTS/USING/INCLUDE/NULLS DISTINCT/PARTIAL）与库级重名拒绝在本门之前，不受影响。
    - catalog 承载（无格式改动）：`CatalogSecondaryIndex.generation` 为 u8（`catalog.rs:159`）；世代尾段按 `generation != 0 || extra_columns 非空` 才写（`:1573-1583`，`buf.push(entry.generation)` 单字节）；读取 `read_secondary_generation_tail`（`:1596-1629`）对取值无校验。gen 2 的写出、重开读回、`open_or_init` 装配全部走既有路径。
    - 执行器回填（TOCTOU 面，机制不变）：`backfill_tree`（`src/executor/create_index.rs:121-226`）遍历数据页链对非墓碑链尾无条件建条目（含活跃未提交版本；其回滚由 MS21 T2-d 扩展的 abort_cleanup 二级清理兜底——两向一致）；键经 `SecondaryIndexMeta::derive_row_key`（`table_manager.rs:87-103`）→ `Value::derive_secondary_index_key`；回填失败旧树页 best-effort 释放、登记未发生，零副作用。
    - 派生单一源（gen-2 臂一处生效）：写路径 `SecondaryIndexMeta::derive_key` 消费点 `insert.rs:633`、`update.rs:363/:616`、`delete.rs:112`、`upsert.rs:483/:526/:791/:854`；恢复 `recovery.rs:495`（`extract_index_keys`）；ADD/DROP COLUMN 重建 `table_manager.rs:2108/:2234`。`derive_secondary_index_key`（`value.rs:674-693`）现只有世代 0（单列 `secondary_index_key`：Int `to_key` / String `fixed32_string_key` ≤30 字节，超长 None 不入树）与世代 1（`append_ordered_component` 有序拼接，放不下 None）两臂。
  - **T11 读路面**
    - 等值路由：`route_secondary_index`（`query.rs:3942`）→ `explain_index`（`:4552`）：前缀覆盖全键且全 Eq 时 `full_equality` → `SecondaryRoute::Equality { index_name, key }`（`:4633` 经 `derive_secondary_index_key(&types, &prefix_values, index.generation)` 派生——探针值 `prefix_values` 与键列位 `positions` 在此在位）→ `PhysicalPlan::IndexScanAll`（`query.rs:2441-2453`）。前缀不覆盖全键时走范围臂或放弃路由。
    - 执行器：`IndexScanAllExecutor`（`index_scan_all.rs`）`search_all` 取全部候选后逐 RowId 读可见行直接返回——无回表核验；`IndexScanAllNode`（`src/executor/plan.rs`）现携 `table_name/key/columns/projection/index_name`，无探针与键列位；`index_name: None` 是 PK 树上的既有构造路径（节点注释锁定逐字节不变）。核验先例：`pk_probe`。
    - 范围路由：`range_order_usable`（`query.rs:4765-4771`）按世代：gen 0 → 全 String、gen 1 → 恒真、其余 false；`needs_omitted_scan`（`:4759`）同区域。世代 2 在现状公式下已不可路由范围；D6 要求判据改「全部键列为 Int」——与类型集合显式同源，同时关闭旧 gen-0（全 String）与旧 gen-1（混型）的范围臂。这两类索引在受支持库中不可达（D10：现有旧库样本二级索引计数 0；仓内测试运行期经计划臂建索引，T10 后得 gen 2），行为与现状可达状态等价。
    - EXPLAIN：`IndexScanAll` 渲染 `IndexScanAll <t> (key=<hex>, index=<名>, columns=[…])`、`IndexRangeScan` 渲染 `IndexRangeScan <t> (index=…, columns=[…][, omitted=scan])`（`plan_format.rs:143-166`）——渲染代码零改动，路由变化直接可观察（S6 的 EXPLAIN 断言面）。
    - 字面量探针面：`value_from_sqlparser`（`src/parser/value.rs:8-30`）只产 Int/String/Null/Bool；Date/Timestamp/DECIMAL/BLOB 等值字面量 → `UnsupportedValue` → 路由放弃（`query.rs:2437-2440`）→ 扫描回退，结果正确。
  - **受影响既有测试面**
    - `tests/string_index_sql_test.rs:154` 断言类型门拒绝文案——T10 放开后该断言翻转。
    - `tests/index_range_routing_test.rs`：`string_range_includes_overlong`（`:304`，字符串范围含超长值走 `IndexRangeScan` + omitted=scan）与 `composite_equality_names_index` 内「超长组合字面量不路由 IndexScanAll」（`:281-282`）——前者随 R5 翻转，后者随 gen-2 哈希派生翻转（超长值可派生 → IndexScanAll 命中）。INT 范围/等值断言（`assert_int_range` 等）不变。
    - `tests/string_secondary_index_test.rs` 直呼构造 `SecondaryIndexMeta`（`generation: 0`，`:89-101`）钉 gen-0 语义（超长值不入树 `:194`、回填、重开、legacy 库）——不经计划臂，D5 世代语义不变，期望保持，是 T10 的 Preserve 证明。
    - `secondary_index_test`、`secondary_index_equality_test`、`composite_index_runtime_test`、`string_index_runtime_test`、`composite_index_lifecycle_test`：等值/回填/重开/生命周期面，按翻转后实际行为核对期望。
- Code and Critical Path: 声明链 CREATE INDEX → `build_create_index` 类型门与世代赋值 → `CreateIndexNode` → `CreateIndexExecutor` 建树回填（`derive_row_key` → gen 2 哈希）→ catalog 尾段登记；写链六写口 → `derive_key` 条目维护（gen 2 自动覆盖）；恢复/重建链 → 同一派生源；读链 WHERE → `route_secondary_index` → Equality（gen 2 键 + 探针核验）/ Range（仅全 INT）/ 扫描回退；持久链 catalog 尾段 gen 2 → 重开装配 → 派生同源。

**Task Definitions**

### T10: CREATE INDEX 类型门放开与世代 2 派生（R6 写入面）

- Requirement/Scenario: R6 / S7（二级索引列部分）
- Depends on: None（哈希基座 `derive_hashed_index_key` 已交付）
- Targets: `src/parser/planner/ddl_dml.rs`（`build_create_index` 类型门与世代赋值）、`src/executor/value.rs`（`derive_secondary_index_key` 增世代 2 臂）、`src/storage/data/table_manager.rs`（`SecondaryIndexMeta::derive_row_key`——核对即可，预期零改动）、`src/executor/create_index.rs`（回填——核对即可，经 `derive_row_key` 自动覆盖）
- Current behavior: CREATE INDEX 只接受 INT 与字符串列，其余类型 `INDEX ON UNSUPPORTED COLUMN` 点名拒绝；单列字符串索引世代 0（有序转义，超长值不入树）、其余世代 1（有序拼接，放不下 None 不入树）；FLOAT/Bool/Date/Timestamp/DECIMAL/BLOB 单列与含非 INT 分量的组合列不可建索引。
- Required behavior: 类型门放开到全部可键控列类型（与 Iteration 000 `create_table_all_keyable_types_accepted` 同集合：Int、String、Float、Bool、Date、Timestamp、DECIMAL、BLOB；普通二级索引列无键位门——NaN 值派生 None 不入树、不报错）；世代赋值改为按键列类型集合：全部键列 Int → 1（既有编码；>4 列拒绝保持），任一非 INT 键列 → 2（转发 `derive_hashed_index_key`，与 `derive_index_key` 含非 INT 分支同型）；CREATE INDEX 不再产出世代 0；gen-2 索引的超容量值（编码超 32 字节的长字符串、任意长度 BLOB）经哈希键入树，NULL 不入树；写路径六写口、恢复、回填、ADD/DROP COLUMN 重建经单一派生源自动覆盖；catalog 尾段对 gen 2 写出与重开读回正确；gen-2 索引 close 重开后等值派生同源、条目维护正常。
- Preserve: gen-0/gen-1 派生字节逐字节不变（旧臂保留）；既有 INT 索引键字节与范围访问不变；`MULTI-COLUMN INDEX EXCEEDS 32-BYTE KEY` 拒绝面（全 INT >4 列）不变且不扩到混型组合（哈希无容量上限，不加新门）；修饰面拒绝矩阵与库级重名拒绝不变；NULL 不入树；回填失败零副作用与 abort_cleanup 兜底机制不变；`rtsql check` 不派生键（D9）。
- Forbidden: 不改 B-Tree/页/WAL/catalog 格式；不动 `derive_index_key`/`derive_hashed_index_key` 已交付语义与固定向量测试；不动 PK/UNIQUE 面与六写口唯一门；不为回填或世代判定新增身份证明机制。
- First test: 新增 `tests/non_int_secondary_index_test.rs`：`create_index_accepts_all_keyable_types_and_assigns_generation_two`——FLOAT/Bool/Date/Timestamp/DECIMAL/BLOB/TEXT 单列与含非 INT 分量组合各 `CREATE INDEX` 成功，lib API 读回 `TableMeta.secondary_indexes` 断言世代 2；全 INT 组合与单列 INT 断言世代 1。命令 `cargo test --test non_int_secondary_index_test -- --test-threads=1`，先观察 RED（现状：新类型建索引点名拒绝；TEXT 单列世代为 0）。
- GREEN condition: 新测试全绿（含一条 close→reopen 后 gen-2 等值命中与维护正常的持久用例）；`string_index_sql_test`（类型门翻转期望更新后）、`secondary_index_test`、`composite_index_runtime_test` 全绿。
- Verification: `cargo test --test non_int_secondary_index_test --test string_index_sql_test --test secondary_index_test --test composite_index_runtime_test --test string_secondary_index_test -- --test-threads=1` 全绿。
- Stop when: 世代 2 需要改 catalog 格式、B-Tree 语义或 `derive_hashed_index_key` 固定向量时返回 Plan。

### T11: 二级索引等值回表核验、非 INT 键列不做范围、超容量等值命中（R4、R5、R6 读取面）

- Requirement/Scenario: R4（二级索引等值核验面）、R5 / S6、R6 / S7（等值命中部分）
- Depends on: T10（世代 2 索引在库）
- Targets: `src/parser/planner/query.rs`（`SecondaryRoute::Equality` 携探针值与键列位；`range_order_usable` 改「全部键列为 Int」）、`src/executor/plan.rs`（`IndexScanAllNode` 核验输入字段）、`src/executor/index_scan_all.rs`（候选回表核验）、`src/pipeline.rs`（节点字段到执行器接线）
- Current behavior: `IndexScanAllExecutor` `search_all` 后逐候选直接读行返回，无核验；`range_order_usable` 按世代判别（gen 0 全 String、gen 1 恒真）；`SecondaryRoute::Equality` 只携键字节，执行器无探针。
- Required behavior: 二级索引等值（`index_name` 命中的路由路径）候选逐个读回可见行并按键列值清单核验（`key_columns_match`，D4——核验对世代统一执行，不按碰撞可能性分支），只返回键列值与探针一致的行；夹具构造的同键异值碰撞态下，不同值各自等值只命中自己那一行，无漏行、无误增行；`range_order_usable` 改「全部键列为 Int」——含非 INT 键列的索引（含旧 gen-0/gen-1 形态）范围谓词回退扫描加过滤，结果不变，`EXPLAIN` 不出现 `IndexRangeScan`（S6）；全 INT 索引的范围路由、`omitted_scan` 补偿与 `omitted=scan` 渲染不变；超容量长字符串等值走 `IndexScanAll`（`index=<名>` 可观察）并命中；NULL 等值与不可派生探针维持扫描回退；`index_name: None` 的 PK 树既有构造路径行为逐字节不变。
- Preserve: `IndexScanExecutor` 的 `pk_probe` 核验臂（Iteration 000 交付）；快照臂与非快照臂的可见版本解析与 `narrowing.ensure_readable` 拒绝面；`secondary_range_bounds` 哨兵编码与 gen 0/1 范围端点派生（保留臂）；`needs_omitted_scan` 对全 INT 组合的既有判定；EXPLAIN 渲染函数零改动。
- Forbidden: 不动 `IndexManager` 原语与 B-Tree 语义；不为核验新增身份证明机制；不扩 `value_from_sqlparser` 字面量集合；不动 PK 路由面（`extract_pk_probe_from_where_gated` 等）。
- First test: `tests/non_int_secondary_index_test.rs` 追加：`over_capacity_secondary_index_equality_hits`（R6 首测——>30 字节 TEXT 值与 BLOB 值入树；TEXT 超容量值等值查询 EXPLAIN 断言 `IndexScanAll` 含 `index=`，命中且不截断）；`non_int_key_column_range_stays_scan`（R5 首测——TEXT 单列与混型组合索引上 `>`/`BETWEEN` 的 EXPLAIN 无 `IndexRangeScan`，结果与扫描基线一致；同表全 INT 索引范围仍路由 `IndexRangeScan`）；`secondary_equality_collision_returns_only_matching_row`（夹具在二级索引树直接插入同键异值条目构造碰撞态——Iteration 000/001 先例：FNV-1a 128 位碰撞不可求解获得；两值各自 SQL 等值只返回探针匹配行）。命令同 T10，先观察 RED（碰撞态无核验时等值返回两行；非 INT 键列范围在翻转后的索引上仍出现 `IndexRangeScan` 或组合超长值等值不路由——以 T10 后实际面记录 RED 现象）。
- GREEN condition: 新用例全绿；`index_range_routing_test`（字符串范围与超长组合等值期望翻转后）、`secondary_index_equality_test`、`string_index_runtime_test` 全绿。
- Verification: `cargo test --test non_int_secondary_index_test --test index_range_routing_test --test secondary_index_equality_test --test string_index_runtime_test --test composite_index_runtime_test -- --test-threads=1` 全绿；`EXPLAIN` 断言内嵌于上述用例（S6 的可观察面）。
- Stop when: 等值核验需要改 `IndexManager` 原语、快照语义或范围哨兵编码时返回 Plan。

**Implementation Guidance**

- 实施序 T10 → T11：世代 2 派生先让写入面（建树、回填、六写口、恢复、重建）成立，读路面（核验与范围关闭）在其上验收；`derive_secondary_index_key` 的世代 2 臂实现为转发 `derive_hashed_index_key`，规划器等值派生（`query.rs:4633`）与写路径共用同一臂。
- 等值核验的探针值与键列位在规划期在位（`explain_index` 的 `prefix_values`/`positions`），经 `SecondaryRoute::Equality` → `IndexScanAllNode` 新字段 → 执行器核验；字段形态（Option、单独 struct 或成对字段）非实质，由 act 决定，判据是 `index_name: None` 的既有构造路径逐字节不变、核验复用 `key_columns_match`。
- 既有测试期望翻转只限 T10/T11 改变的行为面（类型门文案、字符串/混型范围路由、超长组合字面量等值路由）；直呼构造 gen 0 的语义测试（`string_secondary_index_test`）期望保持。

**Invariants**

- INT 键字节、INT 索引范围访问与 `omitted_scan` 行为逐字节不变；gen-0/gen-1 派生语义不变。
- 键派生单一来源：二级索引、主键与唯一约束共用派生基座；NULL 不入树；普通二级索引列无键位门（NaN 不入树不报错）。
- 世代 2 哈希键不保序：范围谓词不得使用派生键字节序（S6 边界）；超容量值不截断、列不加长度上限（S7 边界）。
- 候选可见性解析（快照/非快照臂）与在途窄化拒绝面不变。
- 未路由查询与 `index_name: None` 构造路径的扫描回退行为不变。

**Acceptance**

- S7（二级索引列）：长字符串与 BLOB 作二级索引列，值入树（R6 写入面）；TEXT 超容量值等值查询走 `IndexScanAll` 命中，键值不截断、列不加长度上限（`over_capacity_secondary_index_equality_hits`）。
- S6：非 INT 键列上的范围谓词不走索引范围扫描，结果与扫描基线一致，`EXPLAIN` 无 `IndexRangeScan`（`non_int_key_column_range_stays_scan`）。
- R4（二级索引面）：哈希碰撞下等值查询只返回探针匹配行（`secondary_equality_collision_returns_only_matching_row`）。
- 类型与世代面：全部可键控列类型建索引成功并按世代 2 登记；INT 索引面与 gen-0/gen-1 语义不变（`create_index_accepts_all_keyable_types_and_assigns_generation_two` + `string_secondary_index_test` 锁定）。
- 持久面：gen-2 索引 close 重开后等值命中与条目维护同源（`non_int_secondary_index_test` 内重开用例）。

**Requirements Traceability Matrix（本 Iteration）**

| Requirement | Task | First Test |
|---|---|---|
| R6 超容量值入树与等值命中 | T10、T11 | `over_capacity_secondary_index_equality_hits`（`tests/non_int_secondary_index_test.rs`） |
| R5 非 INT 键列范围回退 | T11 | `non_int_key_column_range_stays_scan`（`tests/non_int_secondary_index_test.rs`） |
| R4（二级索引等值核验部分） | T11 | `secondary_equality_collision_returns_only_matching_row`（`tests/non_int_secondary_index_test.rs`） |

change 级 RTM（R1–R13 对 T1–T17 的完整映射）见 `../../tasks.md`。

**Verification**

- 写入面与世代：`cargo test --test non_int_secondary_index_test --test string_index_sql_test --test secondary_index_test --test composite_index_runtime_test --test string_secondary_index_test -- --test-threads=1`。
- 读取面与路由：`cargo test --test non_int_secondary_index_test --test index_range_routing_test --test secondary_index_equality_test --test string_index_runtime_test --test composite_index_runtime_test -- --test-threads=1`。
- Cycle 收口全档：`cargo test --lib -- --test-threads=1`（基线 612 + 本 Iteration 新增 lib 单元）。
- 失败含义：任一目标未通过即视为 Acceptance 未满足，不进入下一 Iteration。

**Gate 2 Readiness**

Step 5 审查通过：无 TBD；无未批准需求裁剪；tasks/design/Cycle 一致（T10/T11 与 Map 的 Iteration 003 Tasks、Stable result、Verification boundary、Diagnostic boundary、Non-goals 逐项对应；世代赋值按 D5「按键列类型集合」，范围判据按 D6「全部键列为 Int」，核验按 D4「统一回表不分支」）；Investigation Facts 来自本轮对计划臂与世代赋值、catalog 世代尾段读写、回填与 TOCTOU 兜底、六写口/恢复/重建派生消费点、等值与范围路由、执行器与 EXPLAIN 渲染、字面量探针转换、受影响测试断言面的实际读码；每个任务含完整执行依据与已定位入口；验证走真实入口（SQL 语句级等值/范围查询与 EXPLAIN 断言、lib 世代读回），无身份证明机制与判定层；Persisted Evidence 为 none。Split signals 评估：T10（写入面派生）与 T11（读路面核验与路由）共用同一世代臂与同一派生源，拆开会两改 `derive_secondary_index_key` 的消费面——不合拆，与 tasks.md 平衡审计结论一致。BLOCKED：无。Gate 2 通过（goal 派发授权范围内检查点视为批准，检查标准不降低）。

**Risks and Notes**

- 哈希碰撞固定输入不可求解获得：碰撞用例按既有「夹具构造碰撞态」模式在索引树直接插入同键异值条目（Iteration 000/001 先例），SQL 面只观察核验行为；夹具碰撞态下按键维护原语（`update(key, rid)`/`delete(key)`）的既有歧义残余不变（002 Review 已记录同类）。
- 世代赋值翻转使运行期新建的单列字符串索引从 gen 0 变 gen 2、混型组合从 gen 1 变 gen 2：`string_index_sql_test` 类型门断言（`:154`）、`index_range_routing_test` 字符串范围断言（`:304`）与超长组合等值断言（`:281`）翻转；若暴露未列明的断言面，属同批行为翻转的期望更新，按 Task Definition 边界处理，不返回 Plan。
- `range_order_usable` 改类型条件后，旧 gen-0（全 String）与旧 gen-1（混型）的范围臂在受支持库中不可达（D10：现有旧库样本二级索引计数 0；仓内测试运行期建索引经新赋值），行为与现状可达状态等价；死臂是否清理属非实质局部改动，由 act 决定。
- Date/Timestamp/DECIMAL/BLOB 等值字面量不经索引探针（`value_from_sqlparser` 集合不扩）——等值走扫描回退、结果正确，与 Iteration 000 已接受的 PK/UNIQUE 同面；S7 的「走索引命中」断言针对探针可表达的类型（TEXT 超容量值为 R6 首测主体）。
- FLOAT 键列哈希输入用 `-0.0 → +0.0` 归一后的位模式（D3）；写入通道的既有升格面（INSERT `coerced`、DO UPDATE PK/唯一位、一般类型门）保证存储值为 Float，等值探针按 Float 派生即可命中。
- 旧库静默错读风险不变（用户 2026-12-04 裁定不承担兼容）：旧版本建的含非 INT 键列索引的库不在支持范围。

## Act Response

- Status: reported

### 实际改动

**T10（R6/S7 写入面：类型门放开与世代 2 派生）**

- `src/parser/planner/ddl_dml.rs` `build_create_index`：声明类型门从 `Int | String(_)` 放开到「类型已登记」——`ColumnType` 全部八个变体（Int、String、Float、Bool、Date、Timestamp、DECIMAL、BLOB）都可建普通二级索引；防御臂拒绝文案改为 `INDEX ON UNSUPPORTED COLUMN '<col>' (column type is not registered)`（SQL 面现不可达：全部登记类型放行）。世代赋值改为按键列类型集合：`all_int → 1`、任一非 INT 键列 `→ 2`；CREATE INDEX 不再产出世代 0。全 INT >4 列的 `MULTI-COLUMN INDEX EXCEEDS 32-BYTE KEY` 拒绝门、修饰面拒绝矩阵与库级重名拒绝未动。
- `src/executor/value.rs` `derive_secondary_index_key`：新增世代 2 臂，转发 `derive_hashed_index_key`（与 `derive_index_key` 含非 INT 分支同型）；世代 0/1 两臂逐字节未动。写路径六写口、恢复 `extract_index_keys`、ADD/DROP COLUMN 重建经 `SecondaryIndexMeta::derive_key` 单一派生源自动覆盖（消费点零改动）。
- catalog 承载零格式改动：gen 2 经既有世代尾段（`generation != 0` 才写）写出与读回，重开装配走既有路径（测试断言）。

**T11（R4/R5/R6 读取面：等值核验、范围关闭、超容量等值命中）**

- `src/parser/planner/query.rs`：`SecondaryRoute::Equality` 增携 `probe_positions`（索引键列在基表行中的位置，即 `explain_index` 的 `positions`）与 `probe_values`（`prefix_values`）；构造 `IndexScanAllNode` 时装配 `SecondaryEqualityProbe`。`range_order_usable` 判据改为 `generation == 1 && 全部键列为 Int`（详见偏差 2）。`merge_column` 新增纯单值等值快路径：`lowers/uppers` 为空且恰一个 Eq 时只做值/列类型严格配对（`probe_value_matches_column`：Int/String/Float/Bool 同型配对，NULL 与异型不路由回退扫描），不经有序编码——30 字节有序上限只约束范围哨兵臂；多等值、带范围端点的列仍走既有 `strictest`/`secondary_range_bounds` 通道（矛盾区间、补扫判定不变）。
- `src/executor/plan.rs`：`IndexScanAllNode` 增 `secondary_probe: Option<SecondaryEqualityProbe>`；新 struct `SecondaryEqualityProbe { column_positions, probe_values }`。`index_name: None` 的既有构造路径字段恒 `None`，行为逐字节不变。
- `src/executor/index_scan_all.rs` `IndexScanAllExecutor`：`probe` 字段 + `with_secondary_probe`；候选循环统一为「读可见行（快照/非快照臂语义与原一致）→ 探针在场时按 `key_columns_match` 比对键列值清单 → 只返回一致行」。探针 `None` 时行为与原实现一致；核验对世代统一执行，不按碰撞可能性分支（D4）。
- `src/pipeline.rs`：`IndexScanAll` 装配臂把 `node.secondary_probe` 注入执行器。
- `src/executor/mod.rs`：`SecondaryEqualityProbe` 加入 `plan` re-export 清单。

**测试**

- 新增 `tests/non_int_secondary_index_test.rs`（5 用例）：`create_index_accepts_all_keyable_types_and_assigns_generation_two`（T10 首测：7 类非 INT 单列 + 混型组合世代 2、INT 单列/组合世代 1）、`gen2_index_survives_reopen_with_equality_and_maintenance`（close→reopen 世代读回、等值派生同源、INSERT/UPDATE/DELETE 维护）、`over_capacity_secondary_index_equality_hits`（T11/R6 首测：30 字节共享前缀的两条超长 TEXT 与 BLOB 值入树、NULL 不入树、超长等值 EXPLAIN 命中 `IndexScanAll index=idx_txt` 且不截断、BLOB 等值扫描回退结果正确）、`non_int_key_column_range_stays_scan`（T11/R5 首测：TEXT 单列与混型组合索引范围不走索引且行集与基线一致、同表全 INT 索引仍路由 `IndexRangeScan idx_n`）、`secondary_equality_collision_returns_only_matching_row`（T11/R4 首测：夹具把 B 行条目再插到 key('A') 下构造同键异值碰撞态，两值各自等值只返回探针匹配行）。
- 既有测试期望翻转（全部属 T10/T11 行为翻转面，见偏差 4）：`string_index_sql_test`（FLOAT/BOOLEAN 建索引翻转为成功并断言世代 2、`name > 'a'` 范围翻转为扫描回退、超长等值 4 处 `assert_data_scan` 翻转为 `assert_named_index`）、`secondary_index_test`（BOOLEAN 拒绝翻转为世代 2 接受并保持既有 INT 面）、`index_range_routing_test`（`string_range_includes_overlong` 翻转为扫描回退、`composite_equality_names_index` 超长组合等值翻转为 `IndexScanAll` 命中）、`string_index_runtime_test`（5000 字符等值翻转为走索引命中；`assert_data_scan` 助手随之无引用，删除）、`composite_index_lifecycle_test`（7 个用例的世代断言 1/0→2、树内条目期望改按世代 2 哈希派生（NULL 分量行不入树、超长行入树）、混型前缀等值 EXPLAIN 翻转为扫描回退；INT 单列世代 1 与「有序编码非旧 to_key」断言保持）。

### 与计划的偏差

1. **`merge_column` 等值快路径（新增机制，Target 文件内）**：Plan Required behavior 要求「超容量长字符串等值走 `IndexScanAll` 并命中」，但既有 `merge_column` 把 Eq 值转成有序界经 `secondary_range_bounds` 编码——30 字节上限使超长探针、类型不配对（含 Float/Bool 字面量）在派生之前即放弃路由，世代 2 派生臂无法触及。快路径是 Required behavior 的必要机制，位于 Target 文件声明的路由区；Implementation Guidance 明确字段与形态细节由 act 决定。世代 0/1 行为经派生容量门保持（超长探针在 gen-0/gen-1 派生处返回 None → 仍不路由），既有断言面（`name = 1`、`name = NULL` 等不路由）逐项保持。
2. **`range_order_usable` 实现为 `generation == 1 && 全部键列为 Int`，而非纯类型判据**：纯「全部键列为 Int」会把 `index_range_routing_test::legacy_int_range_stays_scan`（直呼构造 gen-0 INT 索引，期望未被列为翻转面）变为范围可路由，且 `secondary_range_bounds` 的有序编码（Int 符号翻转）与 gen-0 树内 `to_key` 字节不一致，会产生错误哨兵与错误结果——plan 未要求该类行为变化。加世代 1 合取后：gen-0 全 String 与 gen-1 混型的范围臂按 D6 关闭（受支持库不可达，D10），gen-1 全 INT 范围路由不变，gen-0 INT 形态不变；对计划臂可达状态与纯类型判据等价（T10 后 all-Int ⇒ gen 1）。
3. **T11 先行测试 RED 现象按实际面记录（Plan 预留了该记录义务）**：碰撞用例 RED 为预期形态（等值返回两行）；超容量等值 RED 为 `DataScan`（快路径缺失）；范围用例在 T10 后大部分断言已 GREEN（世代公式已使 gen-2 不可范围路由），其 RED 只相对 T10 前基线成立。混型组合范围查询（`n > 0`）因同表全 INT `idx_n` 合法承载而整体出现 `IndexRangeScan`——非混型索引被使用；首测断言改为「混型索引不被点名使用 + 行集与基线一致」，R5/S6 的可观察面由 TEXT 单列用例（无 INT 索引可承载）锁定。
4. **授权批内的既有期望翻转清单**：Plan 列明的三处之外，按 Risks and Notes「同批行为翻转的期望更新」处理了：`secondary_index_test::create_index_on_non_int_column_rejected`（BOOLEAN 接受）、`string_index_runtime_test::default_and_overflow_row_hits_string_index`（超长等值走索引）、`string_index_sql_test::string_index_prefix_nul_capacity_and_cross_boundary_update`（超长等值 4 处走索引）、`composite_index_lifecycle_test` 全部 7 个用例（世代/树内容/范围路由面）。翻转后的期望全部有新行为验证背书，无断言降级。

### 自检发现、已修复与遗留 Minor

- Gate 3（T10）：首轮验证暴露 3 处期望翻转（集合内 `secondary_index_test` BOOLEAN 拒绝、`string_index_sql_test` 类型门与范围两处），按同批翻转处理后集合全绿；`string_secondary_index_test` 直呼构造 gen-0 语义 6 用例原期望保持全绿（D5 Preserve 证明）。
- Gate 3（T11）：首轮验证暴露 `string_index_runtime_test` 与 `string_index_sql_test` 超长等值的 `assert_data_scan` 断言（快路径使超长探针可路由），翻转为 `assert_named_index` 后全绿；行级「不串值」「计数」断言保持，构成不截断的行为证明。
- 遗留 Minor（不阻塞，与 002 Review 已记录同类）：夹具构造的碰撞态下，二级索引按键维护原语（`update(key, rid)`/`delete(key)`）对「同键多条目」的既有歧义残余不变；本 Cycle 未在碰撞态上执行维护操作，维护语义由既有 Iteration 承载。
- 遗留 Minor（记录性）：`probe_value_matches_column` 现只列 Int/String/Float/Bool 配对——SQL 字面量集（`value_from_sqlparser`）现不产 Date/Timestamp/DECIMAL/BLOB 值，此类等值走扫描回退且结果正确；若未来扩字面量集合，该函数是唯一需要同批放行的点（安全失败方向：不放行即回退扫描）。
- `cargo build` 无新警告；删除的 `assert_data_scan`（string_index_runtime_test）与 `unsupported_column_message`（string_index_sql_test）均因断言翻转后无引用。

### 验证命令与实际结果（全部真实运行，`--test-threads=1` 串行）

- T10 先行 RED：`cargo test --test non_int_secondary_index_test` → `CREATE INDEX idx_f ON m (f) failed: Plan error: Unsupported statement type: INDEX ON UNSUPPORTED COLUMN 'f' (only INT and string columns)`（2 FAILED）。
- T10 实现后新测试 GREEN（2 passed），随后 T11 首测 RED：碰撞用例等值返回两行（`left: [[1,1],[2,2]]`）、超容量等值 `DataScan`（快路径缺失）；范围用例断言按偏差 3 调整后锁定。
- 写入面与世代（T10 Verification，最终代码状态）：`cargo test --test non_int_secondary_index_test --test string_index_sql_test --test secondary_index_test --test composite_index_runtime_test --test string_secondary_index_test -- --test-threads=1` → 5/5/27/8/6 全部 `ok. N passed; 0 failed`。
- 读取面与路由（T11 Verification，最终代码状态）：`cargo test --test non_int_secondary_index_test --test index_range_routing_test --test secondary_index_equality_test --test string_index_runtime_test --test composite_index_runtime_test -- --test-threads=1` → 6/7/5/3/12 全部 `ok. N passed; 0 failed`（`secondary_index_equality_test` 含 36 秒网络面用例）。
- 受影响邻接集（非 Verification 清单、经改动真实入口）：`composite_index_lifecycle_test` 7 passed / 0 failed（最终代码状态）。
- Cycle 收口全档：`cargo test --lib -- --test-threads=1` → `612 passed; 0 failed; 1 ignored`（与 Iteration 002 基线一致，本 Iteration 未新增 lib 单元；固定向量与 gen-0/gen-1 单元测试未动全绿）。
- `cargo build`：无警告输出（仅环境级 `~/.cargo/config` deprecated 提示，非本 change 引入）。

### Persisted Evidence

未创建（Plan 设为 `none`；无白名单触发情形，验证结论可由上述命令低成本重跑）。

### Experience Candidates

None（未发现 change 范围外、有证据的实质缺陷；未产生新的可复用高危操作路径——测试命令均为 Plan Context 已载明的既有形态）。

### 未解决问题

无阻塞。Iteration 004（ISS72 库模式 dump/restore）与 Iteration 005（收口）未展开，待 Plan Review 后由 Plan 展开。

## Plan Review

- Review Result: accepted

**Findings**

独立阅读增量 `b851103..c0d5311`（src 七文件 + tests 七文件）与上下文代码（`explain_index`/`merge_column`/`strictest_*`/`needs_omitted_scan` 路由全链、`derive_secondary_index_key`/`derive_hashed_index_key`/`key_columns_match`、`IndexScanAllExecutor` 可见性与探针臂、`pipeline` 装配臂、`legacy_int_range_stays_scan` 直呼构造、`value_from_sqlparser` 字面量集），Act Response 声明与代码一致。偏差分类如下，全部非阻塞：

1. **偏差 1（`merge_column` 等值快路径）——Act 偏离，必要机制**。Required behavior 要求「超容量长字符串等值走 `IndexScanAll` 并命中」，既有 `merge_column` 把 Eq 折入有序界经 `secondary_range_bounds` 编码，30 字节上限使超长探针（及 Float/Bool 等类型不配对探针）在派生之前即放弃路由，世代 2 派生臂无法触及——快路径是该项 Required behavior 的必要机制，位于 Target 文件声明的路由区。失败方向安全：配对不匹配（含 NULL）返回 `None` → 不路由 → 扫描回退，结果不变；世代 0/1 行为经派生容量门保持（超长探针在 `derive_secondary_index_key` 世代 0/1 臂返回 `None` → 仍不路由）。多等值、带范围端点的列仍走既有 `strictest`/矛盾区间通道。既有不路由断言面（`string_index_unrouted_predicates_stays_scan` 回退臂：`name = 1`、`name = NULL` 等）保持全绿。
2. **偏差 2（`range_order_usable` 实现为 `generation == 1 && 全部键列为 Int`）——Act 偏离，对 Plan 速记的必要精化**。纯「全部键列为 Int」类型判据会为直呼构造的 gen-0 INT 索引（`legacy_int_range_stays_scan`，期望未被列为翻转面）打开范围臂，且 `secondary_range_bounds` 的 Int 符号翻转哨兵编码与 gen-0 树内 `to_key` 字节不一致，产生错误哨兵与错误结果——与 Task Definition Preserve「全 INT 索引的范围路由不变」直接冲突，Plan 速记与 Preserve 存在张力，Act 取 Preserve 侧正确。合取后：计划臂可达状态（T10 后 all_int ⇒ gen 1）与纯类型判据等价（gen-1 全 INT 可路由不变、gen-2 不可路由不变）；gen-0 全 String 与 gen-1 混型的范围臂按 D6 关闭（受支持库不可达，D10）；gen-0 INT 形态行为不变（该测试未改动且保持全绿，即 Preserve 证明）。
3. **偏差 3（T11 先行测试 RED 按实际面记录）——Plan 预留义务的执行**（Task Definition 明确「以 T10 后实际面记录 RED 现象」）。混型组合范围断言改为「混型索引不被点名使用（`!contains("index=idx_mix")`）+ 行集与建索引前基线一致」合理：同表全 INT `idx_n` 可合法承载 `n > 0` 的范围路由；R5/S6 的可观察面由 TEXT 单列用例（无其他索引可承载）锁定（EXPLAIN 无 `IndexRangeScan`/`IndexScanAll` + 基线行集）。
4. **偏差 4（授权批内的既有期望翻转）——全部落在 Plan Risks and Notes 预授权的「同批行为翻转的期望更新」内**，逐项核对有新行为验证背书、无断言降级：
   - `secondary_index_test`：BOOLEAN 拒绝 → 世代 2 接受，新增世代读回断言 + 布尔等值行数断言 + 既有 INT 索引面保持（强化）。
   - `string_index_runtime_test`：超长等值 `assert_data_scan` → `assert_named_index`，行级精确值断言保持（不截断的行为证明）；删除的 `assert_data_scan` 确无残留引用。
   - `string_index_sql_test`：BOOLEAN/FLOAT 建索引翻转为成功并断言世代 2 + 等值行数正确；4 处超长等值翻转为 named index，行级「不串值」断言保持；`name > 'a'` 翻转为扫描回退；删除的 `unsupported_column_message` 确无残留引用。
   - `composite_index_lifecycle_test`（7 用例）：世代断言 1/0→2；树内容期望按世代 2 哈希派生重算（NULL 分量行不入树，与 `derive_hashed_index_key` 的 `value.rs:753` NULL→None 一致；超长行入树，期望条目数 3→4、1→2）；混型前缀等值 EXPLAIN 翻转为扫描；INT 单列世代 1 有序键断言保持，并新增「哈希键 ≠ 旧转义编码」`assert_ne`。**与 catalog 尾段「零格式改动」声明一致**：diff 不含 `src/storage/catalog.rs`；gen 2 经既有世代尾段单字节承载（`generation != 0` 写出条件，读取无取值校验），生命周期用例断言的是经既有 catalog API 读回的世代值与树内容，非格式。
   - `index_range_routing_test`：超长组合等值翻转为 `IndexScanAll` 命中并新增行数断言（强化）；`string_range_includes_overlong` 翻转为扫描；`legacy_int_range_stays_scan` 未改动（见偏差 2）。

5. **验证结论沿用**（来源：Act Response「验证命令与实际结果」，最终代码状态、串行真实运行，覆盖面与 Iteration 003 Verification boundary 清单一致，未失效）：T10 集合 5/5/27/8/6 全绿；T11 集合 6/7/5/3/12 全绿；邻接 `composite_index_lifecycle_test` 7 全绿；lib 612 passed / 0 failed / 1 ignored（与 Iteration 002 基线一致，固定向量与 gen-0/gen-1 单元未动）。先行 RED 有记录（T10 类型门 2 FAILED；T11 碰撞等值返回两行、超容量等值 `DataScan`）。本轮独立读码未发现可疑点，不触发定向重跑；两道不可默认检查满足（完成声明背后有真实 GREEN 运行；本 Review 独立阅读完整 diff 并核对声明与代码一致）。

Minor finding（非阻塞，记录性）：

- Act Response「自检」节标题写为「自检发现、已修复与遗留 Minor」，与模板标题词不同，内容完整——表面偏差，不要求修正。
- `probe_value_matches_column` 现列 Int/String/Float/Bool——与 `value_from_sqlparser` 实际字面量集（Number→Int/Float、SingleQuotedString、Null、Boolean）精确同面；Date/Timestamp/DECIMAL/BLOB 字面量 → `UnsupportedValue` → 扫描回退且结果正确（与 Iteration 000 已接受的 PK 探针同面）。未来扩字面量集合时该函数是唯一需同批放行的点（Act 已记录，失败方向安全）。
- 碰撞态夹具的移植条目只存在于测试进程内 tempdir，无持久副作用；按键维护原语在碰撞态的既有歧义残余不变（002 Review 已记录同类），本 Cycle 未在碰撞态执行维护操作。

无阻塞 Acceptance 的 finding；无 change 范围外的实质缺陷，无 Issue 候选。

**Evidence**

- 代码核对：`src/parser/planner/query.rs`（`explain_index` full_equality 与探针装配、`merge_column` 快路径、`probe_value_matches_column`、`range_order_usable`、`needs_omitted_scan` 未动）；`src/parser/planner/ddl_dml.rs`（类型门 `is_some()` 放开 + 防御臂文案、`generation = if all_int { 1 } else { 2 }`、all_int >4 列拒绝门未动）；`src/executor/value.rs`（世代 2 臂转发、世代 0/1 臂逐字节未动、`derive_hashed_index_key` NULL→None、`key_columns_match` 按 `Value::equals` 逐列）；`src/executor/index_scan_all.rs`（快照/非快照臂可见性语义保持、探针 `None` 时行为不变、`index_name: None` 构造路径字段恒 `None`）；`src/pipeline.rs` 装配臂；`src/executor/plan.rs` `SecondaryEqualityProbe`。
- 测试核对：新增 `tests/non_int_secondary_index_test.rs` 5 用例与 Acceptance 五面逐项对应（世代面、重开持久面、超容量命中面、范围回退基线面、碰撞核验面；碰撞夹具前置经 `search_all` len 2 断言）；翻转用例逐项核对（见 Findings 4）。
- 验证沿用：Act Response 验证节全部命令与结果（见 Findings 5），不重复运行。

**Follow-up Decision**

Acceptance 五面（S7 二级索引列、S6、R4 二级索引等值核验、类型与世代面、持久面）全部满足，五个首测用例断言与 Required behavior 逐项对应；四项偏差均为非阻塞，且偏差 1 为必要机制、偏差 2 为必要精化、偏差 3/4 在 Plan 预授权内；Iteration Plan 保持不变。→ 接受本 Cycle，按 Map 展开 Iteration 004。

**Next Cycle**

None

**Next Iteration**

`iterations/004-library-dump-restore/000-initial.md`（本轮展开，T16、T17：库模式 dump/restore 入口）
