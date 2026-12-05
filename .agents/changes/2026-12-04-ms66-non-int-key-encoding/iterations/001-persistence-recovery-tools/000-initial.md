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
