# Iteration 001 / Cycle 000: 非 INT 主键的持久化、恢复与工具面

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T5, T6, T15
- Inherited scope: proposal 的 R1–R10 与 S1–S17、默认假设 A1–A5；design 的 D1–D10；Iteration 000 已交付的派生基座、显式性分支与运行期写路径/计划面行为
- Excluded scope: 唯一约束与组合 UNIQUE（Iteration 002）、二级索引面（Iteration 003）、差分白名单/legacy fixture/全量回归（Iteration 004）

**Objective**

非 INT 主键在崩溃恢复、关闭重开与 dump/restore 后保持唯一性与等值命中；放弃回收按统一派生归类；碰撞态（夹具构造）下 UPDATE/DELETE 按探测值定位与核验、只作用匹配行；`rtsql check` 无新 finding。

**Investigation Facts**

- Starting point: change 分支 HEAD `d198817`（Iteration 000 Cycle 000 最终 Act Response，Plan Review: accepted——本轮写入）。已交付并可依赖（来源：Iteration 000 Cycle 000 Act Response，覆盖未变化）：`Value::derive_index_key` 统一派生入口（全 INT 键列逐字节既有编码；含非 INT 键列 1 字节标签 + 15 保留 + FNV-1a 128；NULL/列数不配对/NaN → None）、`canonical_key_bytes`、`key_columns_match`、`StorageError::InvalidKeyValue`；`derive_pk_key_legacy` 显式性分支（`explicit_primary_key` 判据）与 `gate_pk_value`、`pk_duplicate_exists`、`read_visible_row_values`、`pk_value_matches` 共享辅助（`src/executor/insert.rs`）；六写口派生化与 `delete_exact` 条目维护；计划面 `pk_type_known_non_int` 前提改「不可派生」、`extract_pk_probe_from_where(_gated)`（SELECT 臂专用）、`IndexScanNode.pk_probe` 与执行器 search_all 回表核验。验证结论沿用：lib 608 绿；受影响回归集（non_int_primary_key 16、constraint 28、key_type 8、write_type 13、update_index 11、upsert 36、keyless_row 13、keyless_eq_routing 14）串行全绿；真实 CLI 端到端（建表/插入/重复拒绝/等值/EXPLAIN 哈希键）通过。
- Current-State Evidence:
  - **T5 恢复面**
    - `extract_pk_key`（`src/wal/recovery.rs:365`）：反序列化后 `pk_value.to_key()`——非 Int 返回 None；统一派生的改造落点。显式性分支判据用 `TableMeta.explicit_primary_key`（`src/storage/data/table_manager.rs:514`，catalog 行读回 `:1142`）。
    - `extract_index_keys`（`recovery.rs:392`）：PK 位用 `to_key`，唯一列位与二级位各自派生——本 Iteration 只改 PK 位（唯一列仍 INT `to_key` 精确字节，Iteration 002 扩唯一约束时再动）。
    - `build_pk_version_maps`（`recovery.rs:445`）：按 `extract_pk_key` 结果分 keyed/keyless 桶（keyless 键为 tuple 原始字节，`recovery.rs:1220` 同型）——派生入口改后自动覆盖，桶形态不动。
    - redo Insert（`recovery.rs:1232-1240`）：`extract_pk_key` None → `RedoFailed "insert redo: table '<t>' PK extraction failed"`——统一派生后可派生类型不再触发（design D8）。redo Update（`:1291`、`:1311`）同面；redo Delete（`:1356`、`:1377`）同用 `extract_pk_key`。
    - `rebuild_pk_indexes`（`recovery.rs:1480`）：跨链主键判重用 `entries: HashMap<Vec<u8>, RowId>` 按键字节判重（`:1729` 命中即 `RedoFailed "duplicate PK across chains"`）——哈希派生键下两个不同值的碰撞键相同，会被误判跨链重复、恢复失败；D8 要求按完整 PK 值判重（`Value::equals`）。同值跨链仍报错（真实重复）。唯一列判重（`:1739`）本 Iteration 不动。`derive_old_row_id` 已按 tuple 字节比对（`:1308` 调用），保持。
    - 放弃回收：`keyless_chain_heads`（`table_manager.rs:721` 起，判定 `:854` `values[self.pk_index].to_key().is_none()`）把显式非 INT 主键行归为无键链头——回收提前停止、旧版本多保留（保守方向，Iteration 000 Act Response 遗留 Minor 第一条）。改显式性分支（显式走统一派生，隐式保持 `to_key`）。
    - 回滚/墓碑通道：`restore_tombstone_index_entries`（`src/transaction/manager.rs:629`）与 `read_prev_index_keys`（`:710`）都经 `extract_index_keys` 单一派生源——改派生入口即覆盖，两函数本体无需改动。
    - `truncate_table`（`table_manager.rs:3216`）：整树重建为空树（PK/唯一/二级各新建空树后 swap），无键派生位点——无需改动（Iteration Plan 的「`truncate_table` 走统一派生」由「无派生」满足）。
  - **T6 工具面**
    - `create_table_sql`（`src/cli/lifecycle.rs:1212`）：PRIMARY KEY 渲染门 `col.column_name == table.pk_column && matches!(col.column_type, ColumnType::Int)`（`:1229`，AUTOINCREMENT 随 PK 门追加 `:1231`）；该门的历史理由（计划期拒绝非 INTEGER PK DDL，见 `:1221-1225` 注释）已由 Iteration 000 T2 移除。UNIQUE 渲染门 `:1241`（Int only）不动（Iteration 002 T9）。dump 为纯 DDL 渲染（数据不进 dump 文本），restore 经 plan_stage 重放 `CREATE TABLE`，由 T2 放开面建表，运行期唯一性由已交付写路径强制。
    - 关闭重开：PK 树根随 catalog 持久（建表路径 `with_catalog_context(CatalogRootSlot::PrimaryKey)`，`table_manager.rs:1263` 一带）；键是写时派生的字节形态，重开无键重算需求；计划面 `primary_key_types`/`explicit_primary_keys` 注册来自 catalog 行（`row.explicit_primary_key`，`table_manager.rs:1142`）——重开后计划期派生与等值路由自动可用（S10 走已交付路径）。
    - `rtsql check`：不派生键（design D9；`src/storage/integrity.rs` 无 `to_key`），页级校验对 38 字节叶条目不变——「无新 finding」是验证项而非改动项。
    - `tests/cli_test.rs::test_dump_pk_rendering_matches_enforced_semantics`（`:1663`）夹具为 lib 直建隐式主键表（`explicit=false`）——渲染门改造按 `explicit_primary_key` 判据后其期望保持；`non_integer_unique_stock_dump_roundtrips_without_the_constraint`（`:1797`）断言 UNIQUE 不渲染——001 不动，期望保持。
  - **T15 定位核验（承载 Cycle 000 报告的 Issue 候选）**
    - 单行 UPDATE/DELETE 定位 `search(key)` 首候选（`src/executor/update.rs:141`、`src/executor/delete.rs:141`）——碰撞态下定位与 WHERE 值无关，可能更新/删除共享派生键的错误行。
    - 全表形态 `scan_all()` 枚举 `(key, rid)` 后逐条以 key **重新** search（`update.rs:124-128`；delete 全表臂同型）——碰撞键的第二个条目再次定位到首候选行（重复处理同行、漏处理他行）。
    - UPDATE rekey 的 `update(key, new_rid)` 原语（`index_manager.rs:724`，按键字节更新反向映射）与 rekey None 臂 `delete(key)`（`update.rs` Step 7 `None =>` 分支）同为值无关——同机制一并核验化。
    - 计划面：`build_update`/`build_delete`（`src/parser/planner/ddl_dml.rs:2526`、`:2677`）只携带定位键；T4 已交付 `extract_pk_probe_from_where`（`query.rs:4057`，门与派生与 `extract_pk_from_where` 一致）可复用为「定位键+探测值」提取；`UpdateNode`/`DeleteNode`（`src/executor/plan.rs`）无探测值字段。
    - 执行器核验辅助已具备：`read_visible_row_values`、`pk_value_matches`（`src/executor/insert.rs`）。
    - 可达性：FNV-1a 128 下诚实 SQL 不可构造碰撞——只能夹具移植构造（Iteration 000 T4 模式，`tests/non_int_primary_key_test.rs:603`）或损坏态。S12 的「删除只删指定条目」使 DELETE 定位核验成为本 Iteration 验收的必要条件；UPDATE 定位与全表臂为同类缺陷同机制承载（用户 goal：中途发现的 iss 并入当前 change 规划 iter）。
- Code and Critical Path: 恢复链 WAL redo → `build_pk_version_maps` / `rebuild_pk_indexes` → 索引树；放弃回收 `gc_table` → `keyless_chain_heads` → `delete_committed_old_versions`；回滚链 abort → `restore_tombstone_index_entries` / `read_prev_index_keys`（经 `extract_index_keys`）；工具链 catalog 行 → `create_table_sql` → dump 文本 → restore 重放建表；定位链 plan `UpdateNode`/`DeleteNode` → pipeline 装配 → executor search_all + 值核验。

**Task Definitions**

### T5: 恢复与放弃回收按统一派生重建索引

- Requirement/Scenario: R7 / S11、S12
- Depends on: None（派生基座与显式性分支已由 Iteration 000 交付）
- Targets: `src/wal/recovery.rs`（`extract_pk_key`、`extract_index_keys` 的 PK 位、`rebuild_pk_indexes` 跨链主键判重）、`src/storage/data/table_manager.rs`（`keyless_chain_heads`）
- Current behavior: 恢复与放弃回收按 `to_key` 派生——显式非 INT 主键行不入键桶、redo 报 PK extraction failed、重建缺条目、被归无键链头；重建跨链判重按键字节，碰撞值误报 `duplicate PK across chains` 恢复失败。
- Required behavior: 显式主键表恢复时 PK 键按统一派生入口派生（隐式通道保持 `to_key`，判据同运行期 `derive_pk_key_legacy`）；redo Insert/Update/Delete 不再对可派生类型报 PK extraction failed；重建后每行条目按派生键正确建立，跨链主键判重按完整 PK 值比对（`Value::equals`）——碰撞值两行都建条目、同值跨链仍 `RedoFailed`；放弃回收把显式非 INT 主键行按派生键归类键控链头（既有多版本回收语义对其成立）；崩溃恢复后等值命中与唯一性与运行期一致（S11），重建后碰撞两行共存、按值删除只删指定行（S12）。
- Preserve: WAL 记录格式与页格式；keyless 桶 tuple 字节键形态；`derive_old_row_id` 的 tuple 字节比对；MS37 扫描跳过报出；唯一列判重（INT 精确字节）与二级索引重建路径；对真实损坏形态的 `RedoFailed` 错误面；`restore_tombstone_index_entries` / `read_prev_index_keys` 语义（经单一派生源自然获得）。
- Forbidden: 不改唯一列合格判据与唯一重建（Iteration 002）；不改二级索引派生与重建；不改 WAL 记录格式、catalog 行格式、keyless 桶键形态；不新增身份证明机制。
- First test: 新增 `tests/non_int_pk_recovery_test.rs`：`non_int_pk_survives_crash_recovery`（进程内崩溃模拟夹具按 runbook `in-process-crash-simulation.md`：显式 TEXT PK 表写入多行未 close → 中断 → 重开 → 等值命中、重复插入 `DuplicateKey`、表内行数不变）；碰撞态重建用例（写入 'A'/'B' 两行 → flush 落盘 → 夹具移植 'B' 条目到 key('A') 下 → redo 重建 → 两行都在、按值 `DELETE WHERE code='B'` 只删 B 行、A 行可查、B 值可重插）。命令 `cargo test --test non_int_pk_recovery_test -- --test-threads=1`，先观察 RED（现状：恢复后等值漏行/重复不拒、重建对非 INT 主键行缺条目、碰撞判重误报）。
- GREEN condition: 新测试全绿；既有恢复面保持——`recovery_replay_convergence_test`、`recovery_tail_persistence_test`、`wal_recovery_large_test`、`ddl_crash_recovery_test` 全绿。
- Verification: `cargo test --test non_int_pk_recovery_test --test recovery_replay_convergence_test --test recovery_tail_persistence_test --test wal_recovery_large_test --test ddl_crash_recovery_test -- --test-threads=1` 全绿。
- Stop when: 需要改 WAL 记录格式、catalog 行格式或 keyless 桶键形态时返回 Plan。

### T6: 关闭重开与 dump/restore 保持非 INT 主键

- Requirement/Scenario: R7 / S10
- Depends on: None（与 T5 同 Iteration；共享夹具时后置执行）
- Targets: `src/cli/lifecycle.rs`（`create_table_sql` 的 PRIMARY KEY 渲染门）、`tests/non_int_pk_persistence_test.rs`（新增往返用例）
- Current behavior: dump 只对 INTEGER PK 列渲染 PRIMARY KEY（`lifecycle.rs:1229` 门）；非 INT 显式主键表 dump 后 restore 丢主键声明，往返后唯一性不生效。
- Required behavior: 显式主键（catalog `explicit_primary_key` 为真）的 PK 列一律渲染 PRIMARY KEY（含非 INT 类型；AUTOINCREMENT 追加逻辑随 PK 门不变——AUTOINCREMENT 门序保证非 INT 主键不可能带 AUTOINCREMENT）；dump → restore 往返后建表成功且新写入的唯一性与等值在运行期生效；隐式通道（explicit=false）与 INTEGER 形态的输出逐字节不变；`rtsql check` 对含非 INT 键的库无新 finding。
- Preserve: INTEGER 与隐式形态的 dump 输出逐字节（`test_dump_pk_rendering_matches_enforced_semantics` 期望保持）；NOT NULL/DEFAULT/CHECK 渲染序与形态；列序、引号与表体形态；UNIQUE 渲染门（Int only，Iteration 002 T9）；`non_integer_unique_stock_dump_roundtrips_without_the_constraint` 现有期望。
- Forbidden: 不渲染 UNIQUE；不改 dump 文本其余部分与 restore 重放机制；不改 catalog 行格式。
- First test: 新增 `tests/non_int_pk_persistence_test.rs`：`close_reopen_keeps_non_int_pk`（显式 TEXT PK 表写入 → `close()` → 重开 → 等值命中、重复拒绝）与 `dump_restore_roundtrip_keeps_non_int_pk`（写库 → `rtsql dump` → 断言 DDL 含 `"code" TEXT PRIMARY KEY` 形态 → restore 新库 → 重复插入 `DuplicateKey`、等值命中）；`rtsql check` 无新 finding 断言。命令 `cargo test --test non_int_pk_persistence_test -- --test-threads=1`，先观察 RED（当前 dump 丢 PRIMARY KEY、restore 后无唯一性）。
- GREEN condition: 新测试全绿；`cli_test`、`check_command_test` 全绿。
- Verification: `cargo test --test non_int_pk_persistence_test --test cli_test --test check_command_test -- --test-threads=1` 全绿；真实 CLI 端到端：`rtsql dump` → `rtsql restore` → 重复插入退出码非零、等值查询命中、`rtsql check` exit 0。
- Stop when: 渲染需要改 catalog 行格式或 restore 重放面时返回 Plan。

### T15: 碰撞态下 UPDATE/DELETE 定位与条目维护按探测值核验

- Requirement/Scenario: R4 / S2、S12（承载 Iteration 000 Cycle 000 Act Response「Experience Candidates」报告的 Issue 候选；用户 goal 指令「中途发现的 iss 直接在当前 change 规划 iter 承载」）
- Depends on: None（T4 的 `extract_pk_probe_from_where` 与共享核验辅助已交付）
- Targets: `src/executor/plan.rs`（`UpdateNode`/`DeleteNode` 探测值字段）、`src/parser/planner/ddl_dml.rs`（`build_update`/`build_delete` 改用探测值提取并携带）、`src/parser/planner/query.rs`（探测值提取对 DML 臂的可用形态）、`src/pipeline.rs`（装配注入）、`src/executor/update.rs`、`src/executor/delete.rs`（定位核验）
- Current behavior: 单行形态 `search(key)` 首候选定位，定位与 WHERE 值无关；全表形态按枚举 `(key, rid)` 逐条以 key 重新 search——碰撞态下错误行被更新/删除，或同行重复处理、他行漏处理；rekey 的 `update(key, rid)` 原语与 rekey None 臂 `delete(key)` 值无关。
- Required behavior: 单行 UPDATE/DELETE 定位改为 `search_all` 全候选 + 回表核验（`pk_value_matches` 比对 PK 位值），只作用于值匹配行——碰撞态下非匹配行不受扰、条目不误删；全表形态按枚举条目自身 rid 处理（不按 key 重查），每行恰处理一次；rekey 路径的条目维护按核验后的行身份执行（`delete_exact`/`update` 只作用本行条目）；定位未命中维持现有零副作用（DELETE affected 0 / UPDATE `KeyNotFound`）面；无碰撞路径（诚实输入）下受影响行数、错误面与现状逐字节一致。
- Preserve: 全表 UPDATE 的旧行快照求值语义与 DML 根事务回滚；DELETE 墓碑写/版本登记/链指针/条目清理序与放弃窗口契约；`delete_exact(key, rid)` 只删指定条目；隐式首列主键通道行为不变（定位核验不改变其无键行语义）；占位符腿不算字面量腿（探测值提取沿用同一门）。
- Forbidden: 不改 `IndexManager` 原语签名与 B-Tree 语义（`search`/`search_all`/`update`/`delete_exact`/`delete`）；不改 WAL/页格式；不把探测值机制扩到二级索引（Iteration 003）；不为碰撞态新增身份证明机制或专用协议。
- First test: `tests/non_int_primary_key_test.rs` 追加碰撞态用例：条目移植构造 key('A') 指向两行（T4 夹具模式）→ `UPDATE t SET v = 9 WHERE code = 'B'` 只更新 B 行（A 行 v 不变）→ `DELETE FROM t WHERE code = 'B'` 只删 B 行（A 行可查、条目在位）→ 全表 `UPDATE t SET v = 0`（无 WHERE）两行各恰一次 → 全表 DELETE 清两行。命令 `cargo test --test non_int_primary_key_test -- --test-threads=1`，先观察 RED（现状首候选定位误更新/误删）。
- GREEN condition: 新用例全绿；`update_index_maintenance_test`、`keyless_eq_routing_test`、`non_int_primary_key_test` 既有用例保持绿。
- Verification: `cargo test --test non_int_primary_key_test --test update_index_maintenance_test --test keyless_eq_routing_test -- --test-threads=1` 全绿。
- Stop when: 定位核验需要改 `IndexManager` 原语或 B-Tree 语义时返回 Plan。

**Invariants**

- INT 键字节与既有行为逐字节不变；隐式首列主键通道（A1）在恢复、放弃回收、dump/restore、定位全链保持 `to_key` 语义。
- 键派生单一来源：运行期与恢复/回收/工具共用统一派生入口；显式性分支判据一致（`TableMeta.explicit_primary_key`）。
- NULL 键位保持无键行；keyless 桶 tuple 字节键形态不变。
- 键相等性严格等于 `Value::equals`；NaN 不入库为键值。
- 碰撞态修复不引入身份证明机制；诚实输入路径的行为逐字节保持（既有回归集锁定）。
- 现有错误变体与 SQLSTATE 面不变（本 Iteration 不新增错误变体）。

**Acceptance**

- S11：进程内崩溃模拟写入非 INT 主键行未 close → 重开 → 等值命中、重复拒绝、表内行数与崩溃前一致（`non_int_pk_survives_crash_recovery`）。
- S12：碰撞态经 redo 重建后两行共存；按值删除只删指定行；剩余行可查；同值可重插。
- S10：close 重开后唯一性与等值保持；`rtsql dump` → `rtsql restore` 往返后建表成功、唯一性生效；`rtsql check` 无新 finding。
- 放弃回收：显式非 INT 主键表的回收按派生键归类键控链头（R7/T5 稳定结果）。
- R4/T15：碰撞态下按值 UPDATE/DELETE 只作用匹配行；全表形态每行恰一次；无碰撞路径行为不变。

**Requirements Traceability Matrix（本 Iteration）**

| Requirement | Task | First Test |
|---|---|---|
| R4（碰撞定位核验部分） | T15 | 碰撞态 UPDATE/DELETE 用例（`tests/non_int_primary_key_test.rs` 追加） |
| R7 | T5、T6 | `non_int_pk_survives_crash_recovery`（`tests/non_int_pk_recovery_test.rs`） |

change 级 RTM（R1–R10 对 T1–T15 的完整映射）见 `../../tasks.md`。

**Verification**

- 恢复与放弃回收：`cargo test --test non_int_pk_recovery_test --test recovery_replay_convergence_test --test recovery_tail_persistence_test --test wal_recovery_large_test --test ddl_crash_recovery_test -- --test-threads=1`。
- 工具面：`cargo test --test non_int_pk_persistence_test --test cli_test --test check_command_test -- --test-threads=1`。
- 定位核验：`cargo test --test non_int_primary_key_test --test update_index_maintenance_test --test keyless_eq_routing_test -- --test-threads=1`。
- 真实 CLI 端到端：`rtsql dump` → `rtsql restore` → 重复插入退出码非零、等值命中；`rtsql check` exit 0。
- 失败含义：任一目标未通过即视为 Acceptance 未满足，不进入下一 Iteration。

**Gate 2 Readiness**

Step 5 审查通过：无 TBD；无未批准需求裁剪；tasks/design/Cycle 一致（T15 并入已在 tasks.md 记录依据）；Investigation Facts 来自本轮对恢复、回收、工具、定位链的实际读码；每个任务含完整执行依据与已定位入口；验证走真实入口（崩溃模拟夹具、CLI 往返、语句级测试），无身份证明机制与判定层；Persisted Evidence 为 none。T15 的并入依据：用户 goal 指令「中途发现的 iss 直接在当前 change 规划 iter 承载」（autopilot 派发授权范围内），S12 验收使其成为本 Iteration 必要条件。BLOCKED：无。Gate 2 通过（goal 派发授权范围内检查点视为批准，检查标准不降低）。

**Risks and Notes**

- 恢复测试的碰撞态构造依赖条目移植夹具：移植后必须显式 flush（WAL shutdown/flush 与 buffer pool 落盘）再触发恢复，否则重建输入不含移植条目——夹具写法由 act 决定，判据是重建后两行都在。
- `rebuild_pk_indexes` 判重改按完整值比对后容器选择（值→rid 结构、值核验辅助）非实质，由 act 决定；可观察判据：碰撞值两行都建条目、同值跨链仍 `RedoFailed`。
- 旧库静默错读风险不变（用户 2026-12-04 裁定不承担兼容）：旧版本建的含非 INT 键列索引的库不在支持范围。
- `keyless_chain_heads` 修复方向是把显式非 INT 主键行从无键链头改为键控链头——回收覆盖面从「保守多保留」回到正常语义；若回归测试暴露回收边界用例失败，按 S12/S11 边界定位，不扩大改动。
- `tests/support/index_key_encoding.rs` 评估用原型仍不进入产品库。

## Act Response

- Status: reported

### 实际改动

**T5 恢复与放弃回收按统一派生重建索引**

- `src/wal/recovery.rs`：`extract_pk_key` 改经新增的 `extract_pk_key_for_value` 显式性分支（显式主键按 `Value::derive_index_key` 按声明类型派生，隐式通道保持 `to_key`，判据同运行期 `derive_pk_key_legacy`）——redo Insert/Update/Delete 三臂与 `build_pk_version_maps` 预扫经同一入口，可派生类型不再落 keyless 桶、不再报 `PK extraction failed`；`extract_index_keys` 重构为委托新增的 `extract_index_keys_with_pk_value`（同一次反序列化兼提 PK 键与 PK 完整值，类型别名 `ExtractedIndexKeysWithPkValue` 镜像既有 `ExtractedIndexKeys`），事务管理器回滚通道（`restore_tombstone_index_entries`/`read_prev_index_keys`）签名与语义零变化；`rebuild_pk_indexes` 跨链主键判重由键字节 `HashMap<Vec<u8>, RowId>` 改为按键字节分组、按完整 PK 值 `Value::equals` 判重（`HashMap<Vec<u8>, Vec<(Value, RowId)>>`）——碰撞值两行都建条目，同值跨链仍 `RedoFailed "duplicate PK across chains"`（错误文案逐字节不变）；INT 主键键值一一对应，判重面与逐字节键判重一致。唯一列判重（INT 精确字节）与二级重建路径未动；`derive_old_row_id`、MS37 扫描跳过报出、WAL/页格式未动。
- `src/storage/data/table_manager.rs` `keyless_chain_heads`：键控判定按显式性分支（显式主键可派生即为键控链头，隐式保持 `to_key`；NULL/NaN 不可派生仍归无键链头）——放弃回收对显式非 INT 主键行走索引链语义（Iteration 000 遗留 Minor 第一条收口）。
- 首测：新增 `tests/non_int_pk_recovery_test.rs`（`non_int_pk_survives_crash_recovery`、`rebuilt_index_keeps_both_rows_and_value_delete_targets_matching_row`、`gc_reclaims_old_versions_of_explicit_text_pk_rows`；崩溃模拟按 runbook 配方 `wal_buffer.shutdown()` + drop）。RED：前两用例在等值命中断言失败（恢复后等值漏行、重建缺条目），第三用例改前即绿（钉住回收稳定结果，见偏差 4）。GREEN 后 3 passed。

**T6 关闭重开与 dump/restore 保持非 INT 主键**

- `src/cli/lifecycle.rs` `create_table_sql`：PRIMARY KEY 渲染门改 `table.explicit_primary_key || matches!(col.column_type, ColumnType::Int)`——显式主键列一律渲染（含非 INT 类型），隐式通道（explicit=false）与 INTEGER 形态输出逐字节不变；AUTOINCREMENT 追加逻辑随 PK 门不变；UNIQUE 渲染门（Int only）未动。
- 首测：新增 `tests/non_int_pk_persistence_test.rs`（`close_reopen_keeps_non_int_pk`、`dump_restore_roundtrip_keeps_non_int_pk`；后者经 `CARGO_BIN_EXE_rtsql` 真二进制完成 dump 断言 DDL 含 `"code" TEXT PRIMARY KEY` → new → restore → 重复插入退出码非零且文案含 Duplicate → 等值命中 `rows [[2]]` → `rtsql check` exit 0）。RED：dump 用例失败（输出 `"code" TEXT` 无 PRIMARY KEY），close_reopen 改前即绿（见偏差 4）。GREEN 后 2 passed。

**T15 碰撞态下 UPDATE/DELETE 定位与条目维护按探测值核验**

- `src/executor/plan.rs`：`UpdateNode`/`DeleteNode` 新增 `pk_probe: Option<Value>`（构造点仅 ddl_dml 两处；tests 均为 rest-pattern 不受扰）。
- `src/parser/planner/query.rs`：`extract_pk_probe_from_where` 改 `pub(crate)` 供 DML 臂消费；原「仅派生定位键」的 `extract_pk_from_where` 生产调用面归零后删除（门与派生与探测值形态逐字节一致，孤儿清理），相关注释引用同步改指探测值提取；`extract_pk_probe_from_where_gated` 注释同步去旧名。
- `src/parser/planner/ddl_dml.rs` `build_update`/`build_delete`：定位键提取改 `extract_pk_probe_from_where`（定位键 + 探测值），提取不可得维持既有点名拒绝文案逐字节；节点携带 `pk_probe`。
- `src/pipeline.rs`：Update/Delete 执行器装配注入 `.with_pk_probe(node.pk_probe)`；顺手更正 Iteration 000 Plan Review 指名的 `register_system_catalog` 注释旧函数名（Minor finding 3 的约定动作）。
- `src/executor/update.rs`：新增 `pk_probe` 字段与 `with_pk_probe` 装配器；单行定位拆为 `update_row(key, probe)`——探测值在位走 `search_all` 全候选 + `read_visible_row_values`/`pk_value_matches` 回表核验只接受值匹配行（无匹配维持 `KeyNotFound`），探测值缺席保持 `search` 首候选逐字节（直呼构造行为不变）；主体拆为 `update_row_at(key, old_row_id, exact)`——`exact` 时 PK 条目维护经新增单点 `reindex_pk_entry` 走 `delete_exact(key, old_row_id)` + `insert`（非赋值臂、同键换指臂、rekey 异键臂与 rekey-None 臂的删除均按本行 rid 精确执行；rekey-None exact 臂单独 `delete_exact`），非 exact 保持既有 `update`/`delete` 歧义原语逐字节；全表臂改为按枚举条目自身 rid 直接进入 `update_row_at`（不按 key 重查），每行恰一次。旧行快照求值、门序、WAL、唯一/二级维护、DML 根事务回滚面未动（回滚兼容性经读码核对 + 回归绿证实，见自检）。
- `src/executor/delete.rs`：同型改造——`pk_probe` 字段与装配器、`delete_row(key, probe)` 探测核验定位（无匹配 → affected 0 既有零副作用面）、`delete_row_at(key, row_id)` 承载既有墓碑/登记/链指针/`delete_exact` 清理序（逐字节未动），全表臂按条目自身 rid 处理。
- 首测：`tests/non_int_primary_key_test.rs` 追加 `collision_state_update_delete_locate_by_probe_value`（条目移植构造 key('B') 等值块 [rb, ra]、`search` 首候选确定性落在 'A' 行，夹具前置双断言锁定；单行 UPDATE/DELETE 只作用值匹配行、A 行条目在位、B 值可重插、全表 UPDATE 两行各恰一次、全表 DELETE 清两行）。RED：UPDATE 断言失败 `[("A", 9), ("B", 2)]`（首候选误更新 'A' 行）。GREEN 后全文件 17 passed。

### 与计划的偏差及原因

1. **T5 碰撞态重建夹具形态调整**（计划 Risks 授权「夹具写法由 act 决定，判据是重建后两行都在」）：计划文本「移植 'B' 条目到 key('A') 下 → redo 重建」的组合不可同时成立——重建只信任数据页、从元组按统一派生键重建，移植的索引条目不进重建输入，诚实元组下重建必然产出诚实键（移植碰撞态被重建抹平）。夹具改为：移植后 `close()` 落盘（移植树页随 checkpoint 持久）→ 重开消费盘上树保持碰撞态 → 该会话写入新行产生 WAL 记录 → 崩溃 → 下次打开触发 redo 重建。计划的可观察判据全部保持：重建后各行都在、按值删除只删指定行、剩余行可查、同值可重插、重复拒绝。
2. **碰撞判重的可验证面**：跨链判重的「碰撞值误报 `duplicate PK across chains`」在诚实元组下不可构造（不同值必得不同派生键），「同值跨链仍 RedoFailed」的非 INT 形态亦无诚实构造通道（运行期重复拒绝使同值行无法经 WAL 产生，直写 WAL 需伪造记录格式、越出测试边界）。实现按 `Value::equals` 承载，其 INT 形态（同键字节 ⇔ 同值）与逐字节键判重行为完全一致，由既有恢复回归集（22 用例含 INT 主键库）锁定；非 INT 碰撞/同值面以读码核对记录，非测试构造。
3. **T15 碰撞夹具移植方向调整**：计划文本「条目移植构造 key('A') 指向两行 → UPDATE/DELETE WHERE code='B'」不可执行——移植 'B' 条目到 key('A') 后 key('B') 无候选，WHERE code='B' 的计划期派生键为 key('B')，探测核验无从命中该行（修复前后 affected 恒 0 / KeyNotFound，断言「只更新 B 行」无法成立）。等价调整为移植 **'A' 条目到 key('B') 下**——key('B') 指向两行且 `search` 二分等值命中确定性落在移植条目（'A' 行，等值块序 [rb, ra]），计划全部 SQL 文本与断言逐字保持（只更新 B 行、A 行 v 不变、只删 B 行、A 行可查、条目在位、B 值可重插、全表两行各恰一次）。夹具前置以 `search_all` 序 + `search` 首候选双断言锁定。属执行依据内的等价验证调整（Task Definition 的断言与目标行为未变），非实质。
4. **两个改前即绿的首测用例**（runbook「改前即通过，测试用于钉住」纪律）：`gc_reclaims_old_versions_of_explicit_text_pk_rows`——`keyless_chain_heads` 分类修复在纯显式 TEXT 主键表的可观察回收面上与现状一致（修复前无键链经 keyless 臂、修复后经索引臂，净回收量相同，既有判据 `commit_tx_id` 规则不变），用例钉住回收稳定结果；`close_reopen_keeps_non_int_pk`——重开臂（catalog 持久 PK 树根 + 计划期注册）由 Iteration 000 已交付路径承载，用例钉住 S10 重开臂。RED 观察完整落在其余四个用例的计划断言点上。
5. **`extract_pk_from_where` 孤儿清理**：DML 臂改用探测值提取后该函数生产调用面归零（仅余自身定义），按「清理由本次改动产生的孤儿」删除（其门与派生即探测值形态的子集，行为无变化）；`has_non_keyable_pk_literal_leg` 注释、`extract_pk_probe_from_where_gated` 注释、ddl_dml 注释同步改指现名。计划的 Targets 包含 query.rs「探测值提取对 DML 臂的可用形态」，清理是该改造的直接后果。

### 自检发现、已修复内容与遗留 Minor 问题

- 已修复：lib 全量首跑未按串行纪律执行（并行下 `storage::file_storage::tests::contiguous_flush_encrypted_pages_roundtrip` 偶发失败，单跑即绿）——按验证纪律以 `--test-threads=1` 重跑全绿（608 passed），此后全部验证串行；clippy 对本 diff 新增两处发现并修复（`extract_index_keys_with_pk_value` 复杂返回类型加类型别名、新测试文件 `&dir.path()` 双引用），改动文件零新增警告（`cargo build` 零警告；clippy 基线对照经 `git stash` 核对，其余告警均为既有）。
- 回滚兼容性核实（exact 条目维护不破坏 DML 根事务回滚）：`abort_cleanup_versions` A 趟按 `find_key_by_row_id(new_rid)`（exact 路径 `insert` 已设反向映射）分桶，非 rekey 快路径 `update(key, prev)` 还原面与现状一致；rekey-to-NULL 臂（无反向映射）经 B 趟墓碑还原通道按 prev 元组派生旧键回插——读码核对（`transaction/manager.rs:337-535`）+ `update_index_maintenance_test` 等回滚回归全绿证实。
- 遗留 Minor（记录不处理，均不阻塞 Acceptance）：`update_row_at` 签名后遗留一个空行（表面，Plan Review 终审）；碰撞态 + 事务中止组合下回滚仍走 `update`/`delete` 歧义原语——`IndexManager` 原语签名与 B-Tree 语义属 Forbidden，诚实输入不可达（碰撞需夹具构造后中止），与 T15 已修复面同族；偏差 2 所述非 INT 同值跨链恢复拒绝面无诚实测试构造通道。

### 验证命令与实际结果

- T5 首测：`cargo test --test non_int_pk_recovery_test -- --test-threads=1`：RED（2 failed：等值漏行/重建缺条目断言）→ GREEN（3 passed）。
- T5 Verification（实现后与 Cycle 收口各一次，均绿）：`cargo test --test non_int_pk_recovery_test --test recovery_replay_convergence_test --test recovery_tail_persistence_test --test wal_recovery_large_test --test ddl_crash_recovery_test -- --test-threads=1` → 3+6+3+3+7 = **22 passed, 0 failed**。
- T6 首测：`cargo test --test non_int_pk_persistence_test -- --test-threads=1`：RED（dump 用例失败：DDL 无 PRIMARY KEY）→ GREEN（2 passed）。
- T6 Verification（实现后与 Cycle 收口各一次，均绿）：`cargo test --test non_int_pk_persistence_test --test cli_test --test check_command_test -- --test-threads=1` → **11 passed + 162 passed（2 ignored 既有）+ 2 passed**。
- T15 首测：`cargo test --test non_int_primary_key_test collision_state_update_delete_locate_by_probe_value -- --test-threads=1`：夹具前置首轮校准（等值块插入位次实测为 upper-bound，修正移植序列后前置断言过）→ RED（UPDATE 后 `[("A", 9), ("B", 2)]` ≠ 期望 `[("A", 1), ("B", 9)]`，首候选误更新）→ GREEN。
- T15 Verification（实现后与 Cycle 收口各一次，均绿）：`cargo test --test non_int_primary_key_test --test update_index_maintenance_test --test keyless_eq_routing_test -- --test-threads=1` → **17 + 14 + 11 = 42 passed, 0 failed**。
- Cycle 收口最终代码态全档：组一/组二/组三如上（22 + 175 + 42，全部 0 failed）；`cargo test --lib -- --test-threads=1` → **608 passed, 0 failed, 1 ignored**（与 Iteration 000 基线一致）。
- 构建与静态检查：`cargo build` 零警告；`cargo clippy --all-targets` 改动文件零新增 lint（基线经 `git stash` 对照核对）。
- 真实 CLI 端到端：`dump_restore_roundtrip_keeps_non_int_pk` 以真二进制（`CARGO_BIN_EXE_rtsql`）完成 `rtsql dump` → `rtsql new` → `rtsql restore` → 重复插入退出码非零（文案含 "Duplicate"）→ 等值查询命中 `rows [[2]]` → `rtsql check` exit 0。

### Persisted Evidence

省略（Plan 设为 `none`；全部验证可低成本重跑，无白名单情形）。

### Experience Candidates

- Issue 候选：None 新增——Iteration 000 报告的「碰撞态下 UPDATE/DELETE 定位与 PK 条目 `update` 原语值无关性」Issue 候选已由本 Cycle T15 修复（证据：本 Response 实际改动 T15 节与 `collision_state_update_delete_locate_by_probe_value` RED→GREEN）；其登记与关闭由 experience-recorder 按用户指令处理。
- Runbook 候选：None（本轮命令均为既有测试命令执行，无可登记的高风险可重复操作路径）。

### 未解决问题

- 唯一约束与组合 UNIQUE——Iteration 002；二级索引面——Iteration 003；差分白名单/legacy fixture/全量回归——Iteration 004（`extract_pk_from_where` 删除后若有差分用例按名引用将随 T13 面更新）。
- 非 INT 同值跨链的恢复拒绝面、碰撞态+中止组合的回滚歧义（见自检遗留 Minor）——诚实输入不可达，留待真实损坏态或后续需要时处置。

## Plan Review

- Review Result: accepted

**Findings**

独立检查范围：`git diff 4d6ef29..bd87561`（本 Cycle 增量，13 文件）逐块阅读；Act Response 声明逐项与 HEAD `bd87561` 代码核对。不重复运行 act 已实际运行且覆盖未变化的验证（来源：本 Cycle Act Response「验证命令与实际结果」节；HEAD 与工作区未变化，无重跑情形触发）。

1. **Act 声明与代码一致性——全部属实**：
   - T5：`extract_pk_key_for_value` 显式性分支判据 `TableMeta.explicit_primary_key` 与运行期 `derive_pk_key_legacy` 同判据同入口（`recovery.rs:390`、`insert.rs:60`）；redo Insert/Update/Delete 三臂与 `build_pk_version_maps` 预扫（`recovery.rs:587`、`:1255`、`:1277`、`:1336`、`:1401`、`:1422`）经 `extract_pk_key` 同一入口；`extract_index_keys` 委托 `extract_index_keys_with_pk_value`，事务管理器回滚通道（`transaction/manager.rs:672`、`:741`）调用旧 4 元组签名，零变化属实；跨链主键判重按键字节分组、组内按 `Value::equals`（`recovery.rs:1783-1800`），同值跨链 `RedoFailed` 文案逐字节不变，碰撞值两行都建条目（插入循环 `:1824` 按 per_key 展开）；`(Some(key), Some(pk_value))` 元组模式安全——key 为 Some 蕴含反序列化成功、pk_value 必为 Some；`keyless_chain_heads` 显式性分支（`table_manager.rs:854-867`）与 NULL/NaN 归无键链头语义一致。
   - T6：渲染门 `explicit_primary_key || Int`（`lifecycle.rs:1229` 一带），UNIQUE 渲染门（Int only）未动；AUTOINCREMENT 追加随 PK 门序不变。
   - T15：`UpdateNode`/`DeleteNode.pk_probe` 新增、构造点仅 ddl_dml 两处；`build_update`/`build_delete` 改 `extract_pk_probe_from_where`、提取不可得维持既有点名拒绝文案逐字节；单行定位 `search_all` 全候选 + `read_visible_row_values`/`pk_value_matches` 回表核验、无匹配维持 `KeyNotFound`/affected 0；全表臂按枚举条目自身 rid 直接进入 `*_row_at`（不按 key 重查）；exact 臂条目维护 `delete_exact(key, old_rid)` + `insert`（含 rekey-None 单独 `delete_exact`），直呼构造（probe 缺席）保持既有歧义原语逐字节（`update.rs` reindex_pk_entry else-if 分支、`delete.rs` delete_row_at 承载既有清理序）；`extract_pk_from_where` 生产调用面归零删除属实（全库 grep 无残留；`query.rs:5481` 单元测试经 `build_plan` 活路径仍有效）。
   - Iteration 000 遗留 Minor（`pipeline.rs` 注释旧函数名）已随本 Cycle 顺手更正（diff 中 `:4989` 处）。
2. **偏差分类**（全部非阻塞，不影响 Acceptance）：
   - 偏差 1（T5 重建夹具形态）：**Plan 遗漏**——计划「移植 'B' 条目到 key('A') → redo 重建」在恢复语义下不可同时成立：`rebuild_pk_indexes` 只信任数据页、从元组按派生键重建（读码证实），移植索引条目不进重建输入，诚实元组下重建必然产出诚实键。Act 调整为「移植 → close 落盘碰撞树 → 重开会话新写 WAL → 崩溃 → 重建」；计划可观察判据全部保持（重建后各行都在、按值删除只删指定行、剩余行可查、同值可重插、重复拒绝），且 Risks 节已预授权「夹具写法由 act 决定，判据是重建后两行都在」。
   - 偏差 2（碰撞判重可验证面）：**现状约束（不可构造）**——FNV-1a 128 下不同值必得不同派生键、同值双行被运行期唯一性拒绝无法经诚实 WAL 产生，「同值跨链 RedoFailed」的非 INT 形态无诚实测试通道。实现按 `Value::equals`，INT 形态（同键字节 ⇔ 同值）与逐字节键判重行为完全一致，由既有恢复回归集（22 用例含 INT 主键库）锁定。非 Act 偏离；残余为文档化覆盖边界，非缺陷。
   - 偏差 3（T15 移植方向翻转）：**Plan 遗漏**——计划「移植 'B' 条目到 key('A') 下 → WHERE code='B'」不可执行：移植后 key('B') 无候选，计划期定位键由 WHERE 值派生为 key('B')，`search_all` 为空，修复前后 affected 恒 0，「只更新 B 行」断言不可能成立（定位链读码证实）。Act 翻转为移植 'A' 条目到 key('B') 下——全部计划 SQL 文本与断言逐字保持，夹具前置双断言（`search_all` 序 [rb, ra] + `search` 首候选 = 'A' 行）锁定缺陷确定性可达，RED 观察 `[("A",9),("B",2)]` 证实首候选误更新 'A' 行。等价调整成立，判据与断言一致。
   - 偏差 4（两用例改前即绿）：**非 Act 偏离**。`gc_reclaims_old_versions_of_explicit_text_pk_rows`——读码证实 `gc_table` 第一趟索引臂对索引在册行已沿链回收全部已提交旧版本（`delete_committed_old_versions(rid, None)`，`table_manager.rs:749-751`），分类分支仅对不在索引的存活槽触发，诚实态下净回收量相同，改前即绿的声明与代码一致；`close_reopen_keeps_non_int_pk` 重开臂由 Iteration 000 已交付路径承载。两用例按「改前即通过，测试用于钉住」纪律钉住稳定结果，RED 观察完整落在其余四个用例的计划断言点上。
   - 偏差 5（`extract_pk_from_where` 孤儿清理）：**计划直接后果**——Targets 已列 query.rs「探测值提取对 DML 臂的可用形态」，生产调用面归零后删除符合「清理由本次改动产生的孤儿」。
3. **Minor finding（非阻塞，不要求修复）**：
   - `update.rs:234` `update_row_at` 签名后遗留一个空行（Act 自检已报告，独立核对属实；表面）。
   - `query.rs:5481` 单元测试名 `test_extract_pk_from_where_reversed` 仍引用已删除函数名（测试本体经 `build_plan` 活路径仍有效；命名陈旧）。
   - `tests/keyless_eq_routing_test.rs:6`、`:348`、`:373` 注释仍按旧名 `extract_pk_from_where` 指称机制（历史 RED 预测描述；文档陈旧）。
   - 按公共规则不为表面 Minor 创建修复，记录不处理；可随 Iteration 004 T13 文档面顺手清理。
4. **Act 自检遗留两项判定——均非实质缺陷，不并入后继 Iteration**：
   - 非 INT 同值跨链恢复拒绝面：诚实输入不可构造（偏差 2），实现行为正确（`Value::equals`），无任何后继 Iteration 可使其诚实可达——无工作可承载，留文档化残余。
   - 碰撞态 + 事务中止组合回滚走歧义原语：诚实输入不可达（碰撞需夹具构造后中止），`IndexManager` 原语签名与 B-Tree 语义属 T15 Forbidden 面，与 T15 已修复面同族但残余部分不可诚实构造；002–004（唯一约束、二级索引、收口）无使其可达的面。不并入后继 Iteration；是否登记 Issue 由 experience-recorder 按用户指令处理，本轮只报告。
5. **Issue 候选处置**：Iteration 000 Cycle 000 报告的「碰撞态下 UPDATE/DELETE 定位与 PK 条目 `update` 原语值无关性」Issue 候选——经 T15 修复**属实**（代码核实 + `collision_state_update_delete_locate_by_probe_value` RED→GREEN 证据）。**已修复待关闭**，供后续 experience-recorder 按用户指令关闭时引用。本轮无新增 Issue 候选。

**Evidence**

- diff：`git diff 4d6ef29..bd87561`（13 文件，逐块阅读）。
- 读码核对：`src/wal/recovery.rs`、`src/storage/data/table_manager.rs`（含 `gc_table`/`keyless_chain_heads`/`delete_committed_old_versions` 全文）、`src/cli/lifecycle.rs`、`src/executor/{update,delete,plan,insert}.rs`、`src/parser/planner/{ddl_dml,query}.rs`、`src/pipeline.rs`、`src/transaction/manager.rs`（回滚通道调用点）、`src/storage/btree/index_manager.rs`（`delete_exact` 在位）、`tests/non_int_pk_recovery_test.rs`、`tests/non_int_pk_persistence_test.rs`、`tests/non_int_primary_key_test.rs`（新增用例与夹具逐断言核对）。
- 沿用验证结论（来源：本 Cycle Act Response「验证命令与实际结果」节，HEAD 未变化、覆盖未失效）：恢复面 22、工具面 11+162+2、定位面 42 串行全绿；lib 608；`cargo build` 零警告、clippy 改动文件零新增；真实 CLI dump→restore→check 端到端通过。

**Acceptance Gaps**

无（S10、S11、S12、放弃回收、R4/T15 定位核验全部满足且经独立代码核对）。

**Follow-up Decision**

接受（`accepted`）：既有 Acceptance 全部满足，五项偏差均为执行依据内等价调整、不可构造残余或计划直接后果，三个 Minor finding 不阻塞；Act 自检遗留两项均非实质缺陷且无诚实可达通道，不并入后继 Iteration。修复仍受当前执行依据约束的有限修复情形不存在——无需当前 Cycle 修复。

**Next Cycle**

None

**Next Iteration**

`../../002-non-int-unique-constraints/000-initial.md`（Iteration 002：非 INT 单列 UNIQUE 与组合 UNIQUE——T7、T8、T9；Plan Context: ready）
