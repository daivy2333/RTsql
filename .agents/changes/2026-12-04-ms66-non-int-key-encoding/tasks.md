# MS66 非 INT 键编码 — Tasks

- Change: `2026-12-04-ms66-non-int-key-encoding`
- 需求与场景见 `proposal.md`，决定见 `design.md`

## Task 清单

| Task | 结果 | Requirement | Scenario |
|---|---|---|---|
| T1 | 键派生基座与核验原语可用：统一派生入口、规范字节、稳定哈希、NaN 判定、回表核验辅助 | R4、R8 | S2、S8 |
| T2 | 非 INT 显式主键在计划期可声明并建树 | R1、R9 | S1、S15 |
| T3 | 六个写口对非 INT 主键执行键位门、重复预检与索引维护 | R1、R8 | S1、S5、S8、S9、S13、S14、S16、S17 |
| T4 | 主键等值查询走索引并回表核验；无键判定改为「不可派生」 | R1、R4 | S1、S2 |
| T5 | 恢复与放弃回收按统一派生重建索引，重复判定按完整值 | R7 | S11、S12 |
| T6 | 关闭重开与 dump/restore 保持非 INT 主键与唯一性 | R7 | S10 |
| T7 | catalog 扩展唯一约束节与 TableMeta 多列唯一可用 | R2、R3 | S3、S4 |
| T8 | 非 INT 单列 UNIQUE 与组合 UNIQUE 在六个写口生效，含 UPSERT 仲裁与 REPLACE | R2、R3 | S3、S4、S5 |
| T9 | 唯一约束的恢复重建与 dump/restore 渲染 | R2、R3、R7 | S3、S4、S10、S11 |
| T10 | CREATE INDEX 类型门放开，二级索引按世代 2 派生 | R6 | S7 |
| T11 | 二级索引等值回表核验，含非 INT 键列的索引不做范围 | R4、R5、R6 | S6、S7 |
| T13 | 差分白名单、legacy fixture 与断言旧拒绝面的既有测试更新 | R9、R10 | S15 |
| T14 | 全量回归与收口验证 | 全部 | 全部 |
| T15 | 碰撞态下 UPDATE/DELETE 定位与条目维护按探测值核验（承载 Iteration 000 Cycle 000 报告的 Issue 候选，用户 goal 指令并入当前 change 规划 iter） | R4 | S2、S12 |
| T16 | 库导出入口可用：导出渲染下沉核心模块，`Database::dump_sql` 返回与 `rtsql dump` 逐字节一致的文本与断链告警；CLI `dump` 与 `schema` 转调同一实现 | R11、R13 | S18、S23、S24 |
| T17 | 库导入入口可用：`Database::restore_sql` 按 CLI 语义恢复进空库；CLI `restore` 转调同一实现 | R12、R13 | S19、S20、S21、S22、S24 |

## Iteration Plan

### Iteration 000: 非 INT 单列主键运行期可用

- Tasks: T1, T2, T3, T4
- Depends on: None
- Stable result: 文本等非 INT 类型可声明为单列主键；写入按派生键入索引并强制唯一性；主键等值查询走索引并回表核验；INT 键字节与现有行为不变。
- Verification boundary: 派生基座单元测试；非 INT 主键的写入、唯一性、等值、rekey、删除、并发与取消测试；受影响回归集（`constraint_enforcement_test`、`key_type_conformance_test`、`keyless_row_test`、`keyless_eq_routing_test`、`write_type_conformance_test`、`update_index_maintenance_test`、`upsert_test`）串行全绿；真实 CLI 端到端一条建表加写入加等值查询。收尾验证按默认档（受影响回归集）。
- Diagnostic boundary: 派生函数与哈希、计划期主键门、六个写口的键位门与预检、计划面等值路由与索引执行器。失败时在这四处定位，不涉及恢复与 catalog 格式。
- Non-goals: 恢复重建、dump/restore 渲染、唯一约束、二级索引、旧库处理。

### Iteration 001: 非 INT 主键的持久化、恢复与工具面

- Tasks: T5, T6, T15
- Depends on: Iteration 000
- Stable result: 非 INT 主键在关闭重开、崩溃恢复与 dump/restore 后保持唯一性与等值命中；放弃回收与 `truncate_table` 走统一派生；碰撞态（夹具构造）下 UPDATE/DELETE 按探测值定位与核验，只作用匹配行。
- Verification boundary: 进程内崩溃模拟（runbook `in-process-crash-simulation.md`）与重开测试；`rtsql dump` → `rtsql restore` 往返；`rtsql check` 无新 finding；碰撞态 UPDATE/DELETE 定位核验测试；受影响回归集（`recovery_replay_convergence_test`、`recovery_tail_persistence_test`、`wal_recovery_large_test`、`ddl_crash_recovery_test`、`cli_test`、`check_command_test`、`update_index_maintenance_test`）串行全绿。收尾验证按默认档。
- Diagnostic boundary: WAL 恢复的派生与重建（含 `rebuild_pk_indexes` 跨链判重）、`build_pk_version_maps` 分桶、放弃回收的三条通道、`create_table_sql` 渲染、计划面 `UpdateNode`/`DeleteNode` 的探测值定位链。
- Non-goals: 唯一约束、二级索引、旧世代索引处理。

### Iteration 002: 非 INT 单列 UNIQUE 与组合 UNIQUE

- Tasks: T7, T8, T9
- Depends on: Iteration 001
- Stable result: 非 INT 单列 `UNIQUE` 与组合 `UNIQUE` 可声明并在全部写入口生效；NULL 豁免；随库持久、恢复重建与 dump/restore 保持。
- Verification boundary: 唯一约束的六写口、UPSERT 仲裁与 REPLACE、恢复重建、dump/restore 往返测试；catalog 尾段的缺失与截断两种输入单元测试；受影响回归集串行全绿。收尾验证按默认档。
- Diagnostic boundary: catalog 扩展唯一约束节的序列化与解析、`TableMeta` 唯一索引承载、写路径唯一预检、恢复的合格唯一列集合、`create_table_sql` 渲染。
- Non-goals: 二级索引面、旧世代索引处理。
- Split signals: 组合 `UNIQUE` 的多列键派生与单列非 INT `UNIQUE` 在写路径或恢复上需要分别设计时，拆为两个 Iteration，单列先成立。

### Iteration 003: 二级索引面

- Tasks: T10, T11
- Depends on: Iteration 002
- Stable result: CREATE INDEX 接受全部可键控列类型；含非 INT 键列的索引按世代 2 派生，等值查询回表核验，超容量值入树；含非 INT 键列的索引不做范围访问。
- Verification boundary: 二级索引等值与超容量值测试、范围路由测试、`EXPLAIN` 断言；受影响回归集（`secondary_index_test`、`secondary_index_equality_test`、`index_range_routing_test`、`string_index_sql_test`、`string_secondary_index_test`、`composite_index_runtime_test`）串行全绿。收尾验证按默认档。
- Diagnostic boundary: CREATE INDEX 类型门与世代赋值、二级索引派生与核验、范围路由判定。
- Non-goals: 收口与全量回归。

### Iteration 004: 库模式 dump/restore 入口

- Tasks: T16, T17
- Depends on: Iteration 002（T6、T9 交付的 `dump` 渲染面：非 INT 主键与唯一约束）
- Stable result: 库使用者在关闭 `cli` feature 时可经 `Database::dump_sql` 导出、经 `Database::restore_sql` 导入，文本与语义和 CLI 一致；CLI 的 `dump`、`restore`、`schema` 转调同一实现，输出逐字节不变。
- Verification boundary: 新增库面测试文件（不加 feature 门）在默认组合与 `--no-default-features` 组合下通过；CLI 对照测试断言库导出与 `rtsql dump` 的输出逐字节相等；`cargo check --no-default-features --lib --tests` 通过（变更前基线：分支 `81f65a8`，exit 0）；受影响回归集（`cli_test`、`legacy_compat_test`、`schema_persistence_test`、`non_int_pk_persistence_test`、`non_int_unique_constraint_test`）串行全绿。收尾验证按默认档：改动不触及数据格式、编码或并发与生命周期原语。
- Diagnostic boundary: 核心模块的导出渲染与重放循环、`Database` 的两个委托方法、CLI 的转调点（`dump`、`restore`、`schema`、`.schema`）、feature 门控边界。
- Non-goals: 流式导出写入器；整批原子导入；视图与附加库的导出；用户文档同步（由 `docs-maintainer` 按用户指令处理）。
- Split signals: 导出或导入需要独立设计时（例如调用方需要流式输出，或导入要改为整批原子），拆为两个迭代或另立变更，先交付不变的一侧。

### Iteration 005: 收口

- Tasks: T13, T14
- Depends on: Iteration 004
- Stable result: 差分白名单与 legacy fixture 期望与新行为一致；全量回归串行通过。
- Verification boundary: 与 SQLite 差分测试；legacy fixture 恢复期望更新；按 `.agents/runbooks/m19-batched-full-regression.md` 的分批串行全量回归，每批 0 failed。收尾验证按全量档：本阶段触及键编码、catalog 格式与恢复这类跨模块公共面。
- Diagnostic boundary: 差分白名单条目、legacy fixture README 与相关测试断言、全量回归批次。
- Non-goals: 用户文档同步（由 `docs-maintainer` 按用户指令处理）。

## 平衡与拆分审计

- Iteration 000 与 001 拆开：运行期（写路径与计划面）与崩溃恢复是不同故障域，验证方式分别是语句级测试与崩溃模拟，拆开后失败时排查范围不重叠。
- T15 并入 Iteration 001：碰撞态定位核验的机制属计划面/写执行器（Iteration 000 故障域），但其验收锚点是 S12「重复派生键下删除只删指定条目」，该场景在本 Iteration 经恢复重建构造碰撞态；且用户 goal 指令要求中途发现的 Issue 并入当前 change 规划 iter 承载。机制修复与恢复验收同 Iteration 交付，避免 S12 在缺失定位核验时必然失败的半态。
- Iteration 002 单列与组合 `UNIQUE` 合并：两者共用 catalog 扩展唯一约束节与同一套多列键派生，拆开会重复改同一段序列化与恢复代码；拆分信号记在条目里。
- Iteration 003 独立：二级索引的世代与范围关闭是索引面独有的故障域，与主键和唯一约束的写路径无耦合。
- Iteration 004 独立：改动面在 CLI 与库 API 的边界（模块下沉、两个委托方法、转调点），与二级索引面（索引存储与计划路由）的故障域不同，可分别验收。放在收口之前，收尾的全量回归因此覆盖库面入口。
- Iteration 004 含两个任务：导出与导入各自可独立验证——导出以与 CLI 输出逐字节相等为判据，导入以语义用例为判据——共用同一次模块下沉，拆成两个迭代会让下沉做两遍。
- Iteration 005 只承载白名单、fixture 与全量回归，不混入功能改动。
- 没有把键派生基座单列为 Iteration：它是纯函数基座，单独完成不形成可观察的稳定结果，并入 Iteration 000。
- 2026-12-05 并入库模式 `dump`/`restore` 入口（ISS72，并入依据与用户原话见 `proposal.md`「裁定来源」）：新增 Iteration 004，原 Iteration 004「收口」顺延为 005，`Depends on` 随之改为 Iteration 004；Iteration 003「二级索引面」编号不变。迭代 000–002 的 Cycle 文件已冻结，其中出现的「Iteration 004」指顺延前的收口迭代（T13、T14），以本 Map 为准。

## Requirements Traceability Matrix

| Requirement | Task | First Test |
|---|---|---|
| R1 非 INT 单列主键 | T2、T3、T4、T5、T6 | `create_table_text_primary_key_accepted`（Iteration 000） |
| R2 非 INT 单列 UNIQUE | T7、T8、T9 | `non_int_unique_duplicate_rejected_side_effect_free`（Iteration 002） |
| R3 组合 UNIQUE | T7、T8、T9 | `composite_unique_duplicate_and_null_semantics`（Iteration 002） |
| R4 派生键与回表核验 | T1、T3、T4、T11、T15 | `hashed_key_collision_equality_returns_only_matching_row`（Iteration 000） |
| R5 范围谓词回退 | T11 | `non_int_key_column_range_stays_scan`（Iteration 003） |
| R6 二级索引超容量值入树 | T10、T11 | `over_capacity_secondary_index_equality_hits`（Iteration 003） |
| R7 持久化、恢复、check、dump/restore | T5、T6、T9 | `non_int_pk_survives_crash_recovery`（Iteration 001） |
| R8 键相等语义与 NaN | T1、T3 | `nan_key_value_rejected`（Iteration 000） |
| R9 计划期放开与仍拒绝面 | T2、T13 | `create_table_all_keyable_types_accepted`（Iteration 000） |
| R10 差分白名单同步 | T13 | `sql_differential_test` 白名单结构自检与新增用例（Iteration 005） |
| R11 库模式导出 | T16 | `library_dump_restore_roundtrip_keeps_non_int_keys`（Iteration 004；RED 是新 API 的编译失败） |
| R12 库模式导入 | T17 | `library_restore_rejects_nonempty_target`（Iteration 004） |
| R13 CLI 复用同一实现 | T16、T17 | `library_dump_matches_cli_dump_byte_for_byte`（Iteration 004，`cli` 门控的对照测试） |
