# MS66 非 INT 键编码 — Design

## 背景

键是定长 32 字节（`src/storage/page_format/key.rs`），叶槽条目 32 字节键加 6 字节 RowId（`src/storage/btree/node.rs:211`）。`Value::to_key()` 只对 `Value::Int` 返回键（`src/executor/value.rs:395`），非 Int 值是无键行：不入索引、不做重复检查。计划期拒绝非 INTEGER 显式主键（`src/parser/planner/ddl_dml.rs:1501`）、非 INT 列 `UNIQUE`（`:1620`、`:1645`）与组合 `UNIQUE`（`:1633`）。

调查确认的现状约束：

- 唯一索引根在 catalog 表行里只存根页号，列序号靠 `__columns` 的 `unique && Int && != pk_index` 升序重算（`src/storage/catalog.rs:1418`、`src/storage/data/table_manager.rs:1086`、`src/wal/recovery.rs:1518`）。改变合格列集合会让旧根全部错位。
- 索引等值路径不回表比对完整值：`IndexScanExecutor`（`src/executor/index_scan.rs:69`）、`IndexScanAllExecutor`（`:84`）、`IndexRangeScanExecutor`（`:196`）拿到 RowId 后直接读行返回。
- 范围访问依赖 32 字节键的字典序：`secondary_range_bounds`（`src/executor/value.rs:699`）算哨兵，`IndexRangeScanExecutor` 用 `omitted_scan` 补回派生键为空的行（`src/executor/index_range_scan.rs:107`）。
- 放弃回收与恢复都以「键可由行值直接派生」为前提：`extract_pk_key`、`extract_index_keys`（`src/wal/recovery.rs:365`、`:392`）、`read_prev_index_keys`、`restore_tombstone_index_entries`（`src/transaction/manager.rs:710`、`:629`）。
- `TableMeta::auto_increment_derive` 取键的前 8 字节按大端 i64 求最大（`src/storage/data/table_manager.rs:670`），硬前提是「主键键 = i64 大端字节」。
- `src/executor/scan.rs:69` 的 `is_keyless` 与 `src/parser/planner/query.rs:3889` 的 `pk_type_known_non_int` 都把「键列非 Int」当作「全表无键行」。
- `check_integrity` 不派生键、不校验键与行值一致（`src/storage/integrity.rs` 全文无 `to_key`）。
- `rtsql dump` 只渲染 INT 主键与 INT `UNIQUE`，二级索引不进 dump 文本（`src/cli/lifecycle.rs:1222`、`:1237`、`:606`）。

## 目标与非目标

目标：非 INT 类型可作单列主键与 `UNIQUE`，组合 `UNIQUE` 可用；声明了键的列一定有唯一性检查；主键等值查询走索引；键派生随库持久并覆盖恢复、`rtsql check`、`rtsql dump`/`restore`。库使用者在关闭 `cli` feature 时可经库接口导出与导入，CLI 复用同一实现（ISS72，D11）。

非目标：变长键与节点布局改动；非 INT 键的范围扫描与索引顺序；旧库文件兼容；外键与 `ADD COLUMN` 带约束（MS65）；全文与空间索引；性能承诺；流式导出、整批原子导入、视图导出、CLI `dump`/`restore`/`schema` 的行为变更（库模式入口范围）。

## 决定

### D1 键派生：全部 INT 走现有编码，含非 INT 走哈希派生

统一派生入口按索引的键列类型集合决定形态，不按单个值决定：

- 全部键列为 `Int`：字节与今天完全一致（单列 `to_key()` 的 8 字节大端；组合键沿用 `derive_secondary_index_key` 世代 1 的翻转符号位分量）。INT 索引的键字节、范围访问与 `auto_increment_derive` 全部不变。
- 含任一非 INT 键列：32 字节派生键 = 1 字节形状标签 + 15 字节保留 + 128 位稳定哈希，不保序。

理由：范围访问已由 A4 放弃，有序编码在非 INT 键上没有查询价值，却要承担容量上限与逐类型排序语义（DECIMAL 跨 scale、Float 归一、BLOB 变长）。单一哈希形态覆盖全部类型、无容量上限、核验路径统一。

备选：保留短值有序编码、仅超容量值用哈希。否决理由：同一索引内两种形态并存，旧库索引对长值不完整，需要按世代区分 `omitted_scan` 补偿，规则与验证面都翻倍。

### D2 稳定哈希在仓库内实现

实现 FNV-1a 128 位哈希，输入为 D3 的规范字节，输出 16 字节；派生键布局与哈希算法写入本 change 并由固定向量单元测试锁定。

理由：键字节随库持久，算法必须跨版本稳定。`std::collections::hash_map::DefaultHasher` 不保证跨版本稳定；`crc32fast` 只有 32 位；不新增依赖。

### D3 规范字节与键相等性

哈希输入按列类型取规范字节，键相等性严格等于 `Value::equals`：

| 类型 | 规范字节 |
|---|---|
| TEXT | UTF-8 字节 |
| BLOB | 原始字节 |
| Date | i32 大端 |
| Timestamp | i64 大端 |
| Bool | 1 字节（0/1） |
| Float | `-0.0` 归一为 `+0.0` 后的 8 字节位模式大端；NaN 不可作键值 |
| DECIMAL | `canonical_decimal` 的系数 i128 大端加 scale 1 字节 |
| Int | i64 大端（仅组合键内部使用） |

组合键按列序拼接「1 字节类型标签 + 4 字节长度 + 规范字节」后整体哈希，避免分量边界歧义。

NULL：任一键列分量为 NULL 时不派生键，保持现有无键行与 `UNIQUE` 豁免语义（A2）。

### D4 等值与唯一性判定一律回表核验

所有经索引的等值查找与唯一性预检改为：`search_all(派生键)` 取全部候选 RowId，逐个读回可见行，按 `Value::equals` 比对键列，命中即为目标行或重复键。

理由：哈希碰撞下同一派生键对应多行；不核验会误判重复、漏行或返回错行。核验对全部非 INT 键统一执行，不按是否可能碰撞分支。

备选：只在派生键为哈希形态时核验。否决理由：两套判定路径更容易漏改。

### D5 索引世代与 catalog

- 二级索引：`CatalogSecondaryIndex.generation` 新增取值 `2`，表示含非 INT 键列的哈希派生；`0` 与 `1` 语义不变。CREATE INDEX 按键列类型集合赋值。
- 主键：单列，派生形态由 `__columns` 的列类型推导，不加标记。旧库不可能含非 INT 显式主键（计划期一直拒绝）。
- 唯一约束：新增表行尾段「扩展唯一约束节」，位于 `auto_increment` 之后，条目为 `u32 root | u8 generation | u16 col_count | col_count × u32 col_index`。非 INT 单列 `UNIQUE` 与组合 `UNIQUE` 登记在该节；旧行无该节，唯一索引仍按现有 positional 规则解释，`unique_roots` 段与合格列判据不变。

理由：`unique_roots` 的位置序语义是隐式的，扩展合格列集合会让旧根整体错位。追加尾段沿用 catalog 既有「缺失即降级」的解析约定，旧代码读新库时忽略尾段。

### D6 计划面

- `range_order_usable` 增加「全部键列为 Int」条件；含非 INT 键列的索引只产 `SecondaryRoute::Equality`，不产 `Range`。
- `pk_type_known_non_int`、`has_non_keyable_pk_literal_leg`、`extract_pk_from_where_gated` 与 `src/executor/scan.rs` 的 `is_keyless` 前提由「键列非 Int」改为「键列不可派生键」。NULL 键位仍是无键行。
- 主键等值可路由 `IndexScan`；执行器改为 `search_all` + 核验。
- `table_unique_columns` 扩展为携带列清单与列类型（组合 `UNIQUE` 需要）；`primary_key_types` 保持单列。
- 计划缓存失效沿用 `bump_schema_version`，不新增机制。

### D7 写路径与错误面

- 键位类型门与 `UNIQUE` 门的 `expected` 文案按列声明类型生成，不再硬编码 `INT`；错误变体仍为 `StorageError::KeyTypeMismatch` 与 `ColumnTypeMismatch`，SQLSTATE 面不变（当前为 `None`）。
- 新增 `StorageError::InvalidKeyValue { column, reason }`，用于 NaN 作键值的点名拒绝。
- 六个写口（INSERT、UPSERT 三形态、UPDATE 改键、INSERT … SELECT、`CALL write_row`）共用同一派生与预检；索引条目写入、rekey、删除改用新派生函数；`delete_exact(key, rid)` 语义不变。
- `auto_increment_derive` 仍只对 INT 主键生效；AUTOINCREMENT 声明门保持「INTEGER PRIMARY KEY only」。

### D8 恢复与重建

- `extract_pk_key`、`extract_index_keys` 改用统一派生入口；`build_pk_version_maps` 的 keyed 桶按派生键分桶、桶内按完整值区分（`derive_old_row_id` 已按 tuple 字节比对，保持）。
- `rebuild_pk_indexes` 的主键与唯一重复判定按完整值比对；合格唯一列集合改为「旧 positional 规则 + 扩展唯一约束节」。
- redo 的 Insert/Update 分支不再对可派生类型报 `PK extraction failed`。

### D9 工具面

- `create_table_sql` 渲染非 INT `PRIMARY KEY`、非 INT 列级 `UNIQUE` 与表级 `UNIQUE (a, b)`；dump → restore 往返后唯一性生效。
- `rtsql check` 不派生键，页级校验对 38 字节叶条目不变，本阶段不改；确认新索引树不产生新 finding。

### D10 旧库与既有测试

- 不实现旧库兼容路径（用户 2026-12-04 裁定：当前属早期开发阶段，不考虑前后兼容）。旧版本建的、含非 INT 键列索引的库不在支持范围，本阶段不实现检测、重建或点名拒绝。
- MS36 已交付的 G1/G2 目录行代际兼容读不变：现有旧库样本只有 INT 主键、唯一根计数 0、二级索引计数 0，不受新派生影响。
- 断言旧拒绝面的既有测试与 legacy fixture 期望随行为翻转更新：`tests/constraint_enforcement_test.rs` 的 `create_table_non_integer_pk_rejected_side_effect_free`、`tests/cli_test.rs` 的 `test_dump_pk_rendering_matches_enforced_semantics` 与 `non_integer_unique_stock_dump_roundtrips_without_the_constraint`、`tests/fixtures/legacy/README.md` 记录的三条范围外 restore 失败文案。
- 与 SQLite 差分白名单（`tests/sql_differential_test.rs` 的 `KNOWN_DIVERGENCES`）按新行为同步。

### D11 库模式 dump/restore 入口

- 入口是 `Database` 的两个方法：`dump_sql(&self) -> Result<DumpOutput, SqlError>`，`DumpOutput { sql: String, warnings: Vec<String> }`；`restore_sql(&self, sql_text: &str) -> Result<(), SqlError>`。
- 实现下沉到不受 feature 门控的核心模块，`cli::lifecycle` 的 `dump`、`restore`、`schema` 与交互会话的 `.schema` 改为转调。下沉的函数：`create_table_sql` 与 `render_table_body`、`quote_ident`、`sql_literal`、`typed_datetime_literal`、`blob_sql_literal`、`select_all_rows`、restore 的重放循环、逐条执行的失败文案构造（`src/cli/mod.rs` 的 `sql_failure_message`）。
- 导出：核心按 catalog 表序逐表产出文本片段并交给调用方提供的输出闭包，同时收集断链告警文本。库入口把片段拼成 `sql`；CLI 逐片段写 stdout，写失败 exit 1，告警写 stderr、退出码 0。
- 导入：空库前置按基表判定，视图不计 → 整段 `parse_stage`，解析失败零执行 → 逐条 `plan_stage` 加 `execute_stage`，各自 auto-commit → 首个失败即停。错误 `message` 与 CLI 失败文案出自同一构造函数；`sqlstate` 是失败语句的分类，解析失败与非空目标为 `None`。

理由：`Database::backup_to` 是库面操作加 CLI 子命令转调的既有先例；`ColumnType::sql_name` 是渲染词表下沉核心、CLI 转发的既有先例。CLI 与库共用一份实现，「与 CLI 一致」由构造成立，不需要两套行为对照。

备选与否决理由：

- 独立函数模块（如 `rtsql::dump::dump(&db)`），不挂 `Database`：与 `backup_to` 先例不一致。
- 库内直接写 stderr 输出告警：库入口产生调用方无法控制的副作用。
- 导入整批原子（单事务，失败全部回滚）：改变 CLI 现行语义，部分生效已被 `multi_table_restore_reports_the_partial_apply` 锁定，超出「与 CLI 一致」的范围。
- 流式写入器：当前调用方只需要完整文本，出现需要时再扩。

### D12 PK 通道精确删除恢复重平衡（rework，Iteration 005）

- 背景：T15/D7 为消除哈希派生键碰撞下的歧义删除，把 PK 通道四个调用点（`DELETE` 单行与全表、`UPDATE` exact 臂、`UPSERT` values 臂、放弃回收）从重平衡 `delete` 切到 `delete_exact`；而 `delete_exact` 沿用 MS21 为二级/唯一通道设定的「不重平衡、不改根」契约（`BTree::delete_exact` 删槽后恒 `Ok(None)`），PK 树因此失去欠载合并与页释放——IPO R1/R2 在真实 SQL 入口失败（`merged_index_page_enters_the_allocatable_set_once`），master 同点 GREEN（归因本 change 引入）。
- 决定：PK 通道新增「重平衡的精确删除」原语。`BTree` 层：槽级精确删除语义不变（`(key, rid)` 缺失 `KeyNotFound`、同键他行条目与其反向映射不动、候选子树集合下探保持），删除叶欠载时复用既有 `handle_leaf_underflow`（兄弟富余再分配 / `merge_leaves` 合并，释放与释放完成标记仍由合并产出方恰一次发出），根收缩经 MergeInfo 传播返回 new_root。`IndexManager` 层：镜像 `delete()` 的发布序——write_gate 内 btree 调用 → 写暂停点（结构变更后、根发布前）→ 新根发布 → `sync_root_to_catalog` → 有根变更时 `complete_free_release(&[old_root], &anchors)` → row_to_key 条件清理（D5 逻辑保持）。五个 PK 调用点切换到新原语（第五点为 UPDATE 键位 NULL exact 臂，rework Cycle 002 补齐，见本决定末段）；二级/唯一通道继续走非重平衡 `delete_exact`，可观察行为不变。
- 理由：恢复且仅恢复被本 change 改变的通道的基线行为——T15 的碰撞正确性与 IPO 的空间回收/归属不变量同时成立，二级/唯一的 MS21 既有契约不受扰动。
- 备选与否决理由：
  - `delete_exact` 本体直接重平衡（二级/唯一树一并开始合并）：改变 MS21 起已接受的「不重平衡不改根」契约，扩大可观察行为变化与回归面，超出「恢复被本 change 改变的通道」的必要范围。
  - 调用点按候选数分流（单候选取 `delete`、多候选取 `delete_exact`）：每次删除多一遍全候选枚举；同一通道两种结构行为（碰撞态欠载不合并）；分流与在位守卫逻辑在四个调用点复制。
  - 仅修 `DELETE` 一点：UPDATE/UPSERT/放弃回收三点同源回归不修，同一缺陷经其他入口复现；恢复歧义 `delete` 会重新引入 T15 要消除的碰撞误删风险。
- rework Cycle 002 补齐（2026-12-05）：T15 的切换实际覆盖五个 PK 调用点——第五点是 `src/executor/update.rs:546-550` 键位赋 NULL 的 exact 臂（UPDATE 将 PK 列赋 NULL 且 exact 定位，gc_test S7 形态可达）；Cycle 001 修复只切换四点，该臂残留非重平衡 `delete_exact`。裁定（Cycle 001 Review）：行级语义正确、KeyNotFound 面不变、不违反任何既有 Acceptance，后果限于该窄路径欠载叶不合并不释放——相对 master（该臂原为重平衡 `delete`）失去重平衡，属 D12 缺陷家族的残留不一致。按用户 goal 指令「中途发现的 iss 直接在当前 change 规划 iter 承载」（该指令直接覆盖 Review 处置清单第 4 项的「由用户决定」），该臂切 `delete_exact_rebalancing`，五个 PK 调用点全部收拢到 D12 原语；先行 RED 用例经真实 SQL 入口构造（`UPDATE … SET <PK 列> = NULL` 诱发欠载合并，断言 `release_completion_limit() > 0` 与 IPO R1/R2，`tests/index_page_ownership_test.rs` 新增用例，IPO 夹具与断言通道同构）。被替代方案与否决理由：另建最小 fix-batch change、仅登记 Issue 延后——均被用户指令排除（点名当前 change 规划 iter 承载、不延后）；不修——同族四点已修，残留不一致。验证按受影响回归集默认档：单调用点原语替换，D12 机制与四调用点已被 Cycle 001 全量档覆盖（1953 passed / 0 failed），已过批次按定向集零翻转沿用。

## 风险

- **核验遗漏**：任一索引读路径漏掉回表核验都会在碰撞时产生错误结果。缓解：核验集中在统一派生与查找辅助函数内，测试用构造碰撞的固定输入覆盖等值、唯一性、删除与恢复四条路径。
- **catalog 尾段解析**：追加节位于 `auto_increment` 之后，解析要能区分「节缺失」与「节存在但截断」。缓解：缺失即降级为旧形态，截断按现有尾段惯例处理，并在单元测试中固定两种输入。
- **两处合格唯一列判据**：`open_or_init` 与 `rebuild_pk_indexes` 各自实现同一判据。本阶段把扩展唯一约束节作为唯一新增来源，两处都读同一节。
- **范围能力回退**：含非 INT 键列的索引不再支持范围访问，结果不变但 `EXPLAIN` 与访问路径变化（A4 已批准）。
- **恢复重建覆盖面**：恢复重建、放弃回收、`truncate_table` 三条路径都要改用统一派生，漏一处会在崩溃后产生不一致索引。
- **旧库静默错读**：不实现旧库检测，旧版本建的含非 INT 键列索引的库用新代码打开时，等值查询可能静默漏行。用户 2026-12-04 裁定不承担兼容，风险记录在案。
- **模块下沉的转调遗漏**：`create_table_sql` 与失败文案构造在 CLI 内另有消费点（`schema`、`.schema`、主命令与 ATTACH 的失败文案）。漏改一处会让 CLI 输出漂移。缓解：既有 CLI 测试集（`cli_test`、`legacy_compat_test`、`schema_persistence_test`）进入回归，另加一条「库导出与 CLI 导出逐字节相等」的对照测试。
- **feature 关闭组合下的依赖方向**：核心模块引用 `cli` 内部项时，关闭 `cli` feature 的构建失败。缓解：`cargo check --no-default-features --lib --tests` 与关闭组合下的库面测试进入验证；变更前基线已通过（分支 `81f65a8`，exit 0）。
- **导出的内存占用**：现状逐表物化全部行，D11 不改变。

## 回滚

change 分支不合并即回滚。catalog 扩展唯一约束节是追加尾段，旧代码读新库时忽略；派生键形态由索引世代与列类型决定，不改 B-Tree 节点布局与页格式。

## 实现顺序

键派生基座 → 计划期放开与建表 → 写路径 → 计划面等值与核验（运行期可用）→ 恢复与工具面（持久化可用）→ 唯一约束与组合 `UNIQUE` → 二级索引面 → 库模式 `dump`/`restore` 入口 → 收口。依赖原因：派生基座是所有写路径、计划面与恢复的共同前提；运行期先于恢复，便于把崩溃面与逻辑面分开定位；库模式入口依赖迭代 002 交付的 `dump` 渲染（非 INT 主键与唯一约束），放在收口之前，使全量回归覆盖它。
