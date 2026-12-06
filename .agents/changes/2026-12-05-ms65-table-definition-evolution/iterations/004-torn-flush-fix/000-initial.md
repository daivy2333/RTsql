# Iteration 004 / Cycle 000: 目录变长更新提交点刷盘 torn-flush 修复（T17，D20 删除页后置序）

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T17
- Inherited scope: Iteration 000–003 全部 accepted 交付面——`update_table_checks_ddl` 提交点有序刷盘与崩溃夹具先例（000-rework T3-R1，`alter_constraint_evolution_test`）、`append_secondary_index`（MS21）/`publish_narrowed_table_row` 既有提交点先例、`add_column_commit_ddl`（003 交付，本 Cycle 纳入家族同步面）、受控暂停点三先例与消费夹具（`ddl_layout_publication_test.rs` 的 `crash()`/park 形态）、`scan_tables` 同名折叠语义、M19 串行测试纪律、catalog 尾段兼容读纪律。
- Excluded scope: WAL 意图通道、延迟删除协议、表行 copy-on-write 单页化（D20 被替代方案 1–3）；数据页（非目录页）写序；`scan_tables`/`collapse_newest_same_name` 折叠语义改动；就地形态、`insert_table` 纯追加路径、`flush_commit_point` 本体语义改动（Preserve 边界逐字节零改动）；`update_table_checks_ddl`/`add_column_commit_ddl` 的调用方分流与补偿通道改动。

**Objective**

`update_field_in_chain` 变长形态家族的提交点刷盘序按 D20 修订为「提交页前置、删除页殿后」：任意中途崩溃后重开，目标表行要么保持语句前状态、要么保持语句后状态——表定义不再因提交点两相刷盘中途崩溃而丢失（S30 RED→GREEN 见证）；就地形态、`insert_table` 纯追加路径与折叠语义逐字节不变（控制面断言 + 既有回归零触碰）。

**Investigation Facts**

- Starting point: Iteration 003 最终 Act Response `reported`（`iterations/003-add-column-constraints/000-initial.md`，提交 `94c2813`，14 文件 +1725/−273）+ 其 accepted Review（2026-12-06，同文件「Plan Review（最终）」块）——核对结论沿用：T16 仲裁臂/T11 回填与 PK 迁移/T12 FK 尾段全部核实成立；验证结论（批 A/B/FK/cli/lib 全绿，唯一败 `non_int_primary_key_test.rs:148-153` 已知陈旧断言归收口 T14）按来源沿用。HEAD `94c2813` 工作区干净。
- Current-State Evidence（全部经 2026-12-06 本 Plan 在 `94c2813` 现场读码确认；**行号为分支现场值**——design D20 引用的行号为其写入时现场，已按现值重定位，不回改 design）：
  - **机制本体**：`update_field_in_chain`（`src/storage/catalog.rs:1802-1898`）——等长就地形态（:1856-1888，单页写回、返回 `Some(page)`、无删除页）；变长形态（:1890-1898）= `append_to_chain`（:1560-1625：链尾 `add_slot`；页满时 `allocate_page` 新页并回写前尾页 header `next_page_id` 链接字节 `[5..9]`；**新页停留缓存为脏页不写穿**）+ `delete_named_copies_except`（:1895 起：逐页删除同名旧副本，`to_delete` 非空的页即其修改页——当前返回 `Result<()>`，**修改页清单已知但被丢弃**）。当前返回类型 `Result<Option<PageId>>` 只载新副本页。
  - **两相提交点**：`flush_commit_point`（catalog.rs:390-395）= 相 1 `flush_all_except(commit_pages)`（buffer_pool.rs:321-337，排除集外全部脏页写穿 storage）→ 相 2 `flush_pages(commit_pages)`（:297-318，按序写穿）。doc（:384-389）「the commit row is either absent (statement视同未发生) or fully consistent」。**暴露窗**：变长更新的删除页属相 1「其余脏页」——进程恰在两相之间崩溃 ⇒ 旧副本删除已持久、新副本页与前尾链接字节未落盘 ⇒ 重开 `scan_tables`（:427-433）同名零副本（`collapse_newest_same_name` :1961 无折叠对象）⇒ 表定义整体丢失，doc 语义在 update 形态不符（absent ≠ 未发生——旧态已破坏）。
  - **折叠收敛（中途态安全性，静态语义注记用）**：`collapse_newest_same_name` 取同名最高 logical_id。同页追加（旧副本同在尾页）新槽 id 更大 ⇒ 取新态；跨页落**新分配页**时新副本槽 id 从低重排 ⇒ 双副本中途态取**旧态**（= 语句前状态，安全方向）。两态均自洽完整；折叠语义零改动，本修复只保证「中途崩溃必落在其中一态」。
  - **家族提交点调用位（六位，`94c2813` 现场）**：`insert_table`（:347，提交 :380——纯追加无删除页，零改动确认位）；`update_table_column_count_ddl`（:553，提交 :571——列数定长值更新走就地形态无删除页，实际行为不变，仅随载体签名）；**`add_column_commit_ddl`（:589，提交 :628-633——003 新交付，节追加/pk 字段变化使行变长，变长形态可能位）**；`publish_narrowed_table_row`（:755，提交 :801）；`append_secondary_index`（:1194，提交 :1216）；`update_table_checks_ddl`（:1263，提交 :1290——000-rework 交付面）。design D20 的家族枚举写于 `add_column_commit_ddl` 存在之前（三面 + 列数载体）；R18「变长形态家族」的 requirement 语义覆盖全部变长提交点位，本 Cycle 同步面 = 全部六位（四变长可能位行为修订 + 列数载体签名随动 + insert_table 零改动确认）。
  - **受影响面各自的暴露论证**：`update_table_checks_ddl`——CHECK 文本追加/移除使表行变长；表行副本页（尤其链中间页/离尾页）≠ 链尾页时新副本落链尾或新页 ⇒ 删除页 ≠ 提交页（S30 现象面：长表达式 `ADD CONSTRAINT CHECK`；000-rework 崩溃夹具用例是本修复的回归集）。`append_secondary_index`——目录节追加同理（MS21 既有；大表行上 CREATE INDEX）。`publish_narrowed_table_row`——窄化发布改写表行，类型变化使序列化长度变化时走变长形态（既有）。`add_column_commit_ddl`——带约束加列的节追加使行变长，跨页形态同窗且丢失面 = 整个表行（003 Review F-3 记录在案）。
  - **受控暂停点先例（三处，纪律同型「路径限定 + 一次消费 + 默认不生效 + 不携带运行身份」）**：`src/executor/ddl_commit_window.rs`（DROP COLUMN 提交→目录应用窗，`CommitWindowGate` reached/release/park）；`src/storage/add_column_count_flush_window.rs`（列数刷盘后暂停，`table_manager.rs:2148` 消费——db_path 在手）；`src/storage/data_page_write_failpoint.rs`（第 N 次数据页写失败，`FileStorage::write_page` :1206/:1276 消费——`self.path` 在手）。**关键现场事实：`Catalog` 结构（catalog.rs:254-262）不持库路径**（仅 buffer_pool + storage + roots + lock），`flush_commit_point` 无路径可达——暂停点布防键形态见 Implementation Guidance（不为该门扩 Catalog 结构字段为默认裁定，退化形态允许并记录理由）。
  - **消费夹具先例**：`tests/ddl_layout_publication_test.rs:98` `crash()`（wal shutdown + drop 不 close）、:166 park 形态、:741 用例全形；catalog.rs 单元测试 `suffocate_page`（满页构造）+ `reopen_tables` 先例（:3747 全页重定位持久测试、:3787 折叠测试）——SQL 侧构造不可达时的承载形态。
  - **既有接受窗口边界**：暂停于两相之间时相 1 已把辅助脏页（列行页、树页）写穿——「辅助面已落、表行旧态」与无约束 ADD COLUMN 列数提交点的既有 ISS28 族窗口同语义（MS37 已接受，无约束路径今亦同窗），不属本修复对象；RED/GREEN 断言对象 = 表行存续与表可查询。
- Code and Critical Path: `delete_named_copies_except` 返回修改页清单 → `update_field_in_chain` 返回值扩载（提交页 + 删除页清单）→ 六个提交点调用位把提交页集合组装为「提交页前置、删除页殿后」的单次有序序列传入 `flush_commit_point`（本体签名与两相语义零改动——调用方组装）→ 相 1 排除集 = 全序列（两相之间崩溃 ⇒ 删除与新副本均未落盘 ⇒ 旧态完整 = 语句视同未发生）→ 相 2 序内删除页殿后（提交页已落、删除页未落中途态 = 磁盘双副本 ⇒ 折叠取一 ⇒ 语句前/后状态皆自洽）→ 新增受控暂停点模块（测试支撑）→ RED 夹具（布防两相间 + SQL 侧跨页构造 + 停住崩溃 + 重开断言表行存续）→ GREEN → 就地/纯追加控制断言 → 回归。状态所有权：目录权威 = catalog 表行链；本修复只改 storage 内部**写序组装**，不改任何更新语义、格式或协议。

**Implementation Guidance**

- `delete_named_copies_except` 已知其修改页（`to_delete` 非空的页）——返回值扩载该清单（`Result<Vec<PageId>>` 同型）。**删除页与提交页求交时交集页归提交段**（同页新副本与删除同一次落盘原子）；最终序列 = 提交页… + 删除页（去交集后）… 单次传入 `flush_commit_point`。
- `update_field_in_chain` 返回类型扩载（struct/tuple 携带提交页 + 删除页清单）；非提交点调用位（恢复通道、RENAME 改写、窄化等 catalog 内部其余调用）机械适配只取提交页；或新增 tracked 变体仅供提交点位、原签名保留——两形态等价，Act 裁量。
- 暂停点模块命名与布防键形态属 Act 裁量（建议 `src/storage/catalog_commit_flush_window.rs`，建议停住点 = `flush_commit_point` 两相之间——全部家族成员共享的唯一边界点）。布防纪律沿三先例：默认不生效 + 一次消费 + 不携带运行身份（无 hash/指纹/revision/run-id/时间戳）；路径限定因 Catalog 不持路径而不可达时，**全局一次门可接受**（理由记录入 Act Response：M19 串行纪律下一次消费已消除抢占，不为测试支撑扩 Catalog 结构字段）。
- RED 夹具（真实 SQL 入口优先）：`Database::open`（TempDir）→ `CREATE TABLE t` → SQL 侧填充 `__tables` 链（若干带长 CHECK 文本的填充表，使目标行离尾）→ 布防暂停点 → `ALTER TABLE t ADD CONSTRAINT … CHECK`（长表达式，S30 现象面 = `update_table_checks_ddl`）→ `reached` 锚点观察停住 → `crash()`（不 close）→ 重开断言 t 存续（可查询 + 列形状）。**跨页形态的确定性由 RED 本身自证**：构造若落同页（删除页 = 提交页），修复前中途崩溃不产生行丢失 ⇒ RED 不触发 ⇒ 调整填充规模/表达式长度重标定；SQL 侧构造不可达时沿 catalog.rs 单元测试先例（`suffocate_page` + 直接调用 family entry + drop 不 flush 模拟崩溃 + `reopen_tables` 断言）承载同一判定——两形态都不建判定层。
- GREEN 断言强度：**存续断言（表可查询 + 列形状 + 约束面为语句前或语句后自洽态）是唯一判据**；不得把「折叠取新态」设为判据（跨页新页槽 id 重排使双副本中途态折叠方向为旧态——旧态即安全态；判据写「语句前或语句后完整态」）。
- 文档同步：`flush_commit_point` doc（:384-389）语义注记随修复事实更新（update 形态恢复「absent = 视同未发生」语义，删除页殿后序一句说明）；家族入口 doc 是否加刷盘序说明属 Act 裁量。

**Task Definitions**

### T17: 变长目录更新提交点刷盘删除页后置序（D20）

- Requirement/Scenario: R18/S30（D20 决议与被替代方案否决理由在 design D20，本 Cycle 不复制正文——执行事实已全部载于上方 Investigation Facts）
- Depends on: None（受影响面 000–003 已全部 accepted；`add_column_commit_ddl` 为 003 交付面，本 Cycle 纳入家族同步）
- Targets: `src/storage/catalog.rs::delete_named_copies_except`（返回修改页清单）、`::update_field_in_chain`（返回值扩载）、六个提交点调用位的提交页集合组装（`insert_table` :380 零改动确认 / `update_table_column_count_ddl` :571 载体随动 / `add_column_commit_ddl` :628-633 / `publish_narrowed_table_row` :801 / `append_secondary_index` :1216 / `update_table_checks_ddl` :1290——修订为提交页前置、删除页殿后）、新增受控暂停点模块、`tests/ddl_layout_publication_test.rs`（新增崩溃窗口用例 + 就地/纯追加控制断言）
- Current behavior: 变长形态更新（`append_to_chain` 新副本 + `delete_named_copies_except` 旧副本删除脏页）的提交点刷盘把删除页置于相 1「其余脏页」——进程恰在 `flush_commit_point` 两相之间崩溃 ⇒ 旧副本删除持久、新副本页与前尾链接未落盘 ⇒ 重开同名零副本、表定义丢失（S30 现象）；doc「absent = 视同未发生」在 update 形态不符。
- Required behavior: 提交集组装修订为「提交页前置、删除页殿后」的单次有序序列——相 1 `flush_all_except` 排除集 = 提交集 ∪ 删除页（两相之间崩溃 ⇒ 删除与新副本均未落盘 ⇒ 旧态完整 = 语句视同未发生）；相 2 `flush_pages` 序内删除页殿后（提交页已落、删除页未落中途态 = 磁盘双副本 ⇒ 折叠取一 ⇒ 语句前/后状态皆自洽）。六个提交点位同步：四个变长可能位行为修订；`update_table_column_count_ddl` 就地形态实际行为不变仅随签名；`insert_table` 纯追加零改动确认。任意中途崩溃后重开目标表行存续（S30 用例 RED→GREEN）；就地形态与纯追加路径行为逐字节不变。
- Preserve: `flush_commit_point` 本体签名与两相语义零改动（调用方组装序列）；`insert_table` 逐字节零改动；`update_table_column_count_ddl` 就地形态行为不变；**`update_table_checks_ddl` 的调用方 `alter_add_check`/`alter_drop_check` 主路径/补偿臂/outcome-closed 回退分流零改动**（000-rework 刚交付面——本 Cycle 只动 catalog 侧刷盘序组装，补偿通道非刷盘 `update_table_checks` 族零触碰）；**`add_column_commit_ddl` 的原子闭包（列数与新面同次行改写）与其调用方（`alter_add_column` 分流谓词、补偿链、放弃回退）零改动**（003 刚交付面）；`collapse_newest_same_name`/`scan_tables` 折叠语义零改动；就地形态返回序列退化为现状逐字节同形；数据页写序、WAL 协议、checkpoint 门控、`data_page_write_failpoint` 等既有注入点零改动。
- Forbidden: 不建 WAL 意图通道、延迟删除协议、表行 copy-on-write 单页化（D20 被替代方案 1–3）；不改 `scan_tables`/折叠语义；不改 `update_field_in_chain` 更新语义本身（定位、no-op 契约、页损坏错误面）；不为暂停点门引入运行身份（hash/指纹/revision/run-id/时间戳）；不新增目录格式、WAL 记录类型或判定层。
- First test: `tests/ddl_layout_publication_test.rs` 新增 `variably_sized_catalog_update_crash_midpoint_keeps_table_row`（RTM 名定稿于此，落点定稿于本文件）——RED 在修复前运行：布防暂停点 → SQL 侧跨页构造（填充链使目标表行离尾）→ `ALTER TABLE t ADD CONSTRAINT … CHECK`（长表达式）停住于提交点两相之间 → `crash()` 不 close → 重开断言 t 存续 → 失败于表定义丢失（S30 RED）。命令：`cargo test --test ddl_layout_publication_test variably_sized -- --test-threads=1`。
- GREEN condition: 同用例修复后 GREEN（重开 t 存续、可查询、约束面为语句前或语句后自洽态）+ 就地形态与 `insert_table` 控制断言不变 + 折叠既有测试沿用全绿。
- Verification: First test 命令退出码 0 + 回归批（见 Cycle Verification）。
- Stop when: 删除页清单无法从 `delete_named_copies_except` 可靠取得（修改页集在收集后丢失），或暂停点无法在两相之间确定性停住（窗口不可观测），或 SQL 侧与单元测试两侧都构造不出跨页形态——返回 Plan。

**Invariants**

- 两相序修订只影响 storage 内部写序组装：不新增目录格式、WAL 记录类型、协议字段或判定层（提交点刷盘通道既有）。
- D20 语义：任意中途崩溃 ⇒ 重开为语句前完整态（删除与新副本均未落盘或双副本折叠取一）或语句后完整态（提交相完成）——表定义不再因两相刷盘中途崩溃丢失。
- 既有接受窗口不扩大不缩小：相 1 辅助面（列行/树页）先行的 ISS28 族窗口语义保持（无约束 ADD COLUMN 路径同窗既有）；本修复不触碰该窗口。
- M19 纪律：全部串行 `--test-threads=1`、单用例自带 TempDir。

**Acceptance**

- S30（R18）：跨页形态崩溃窗口用例 RED→GREEN——布防两相间暂停 + 跨页形态更新 + 停住崩溃 + 重开表行存续（可查询、约束面自洽）；修复前 RED（表定义丢失）真实观察在案。
- 家族同步面：六个提交点位按 D20 序组装（四个变长位修订、列数载体签名随动、`insert_table` 零改动确认）；`add_column_commit_ddl`（003 交付面）在同步面内（R18 家族语义覆盖，003 Review F-3 关联记录）。
- 控制面：就地形态（等长更新）、崩溃于语句成功返回后、`insert_table` 纯追加路径行为逐字节不变（控制断言 + 既有回归零触碰）。
- 映射：R18→T17；Iteration Map 与 RTM 不变（RTM 载明「用例名与落点在 Iteration 004 展开期 Cycle 定稿」——本轮定稿：`tests/ddl_layout_publication_test.rs::variably_sized_catalog_update_crash_midpoint_keeps_table_row`）。

**Verification**

- 逐 scenario 最简直接判定（真实入口优先——lib API `Database::open` + `execute_sql` + `crash()` 夹具；全部串行 `--test-threads=1`）：
  - First test + 控制断言：`cargo test --test ddl_layout_publication_test -- --test-threads=1`（退出码 0）。
  - 批 A（目录/崩溃/持久化/ALTER 面，含 000-rework 崩溃两向与 003 新通道回归）：`cargo test --test alter_constraint_evolution_test --test ddl_crash_recovery_test --test schema_persistence_test --test alter_table_test --test add_column_constraint_test -- --test-threads=1`
  - 批 B（索引/折叠面，CREATE INDEX 回填与二级索引注册先例）：`cargo test --test secondary_index_test --test non_int_secondary_index_test --test composite_index_lifecycle_test --test update_index_maintenance_test -- --test-threads=1`
  - 批 C：`cargo test --test cli_test -- --test-threads=1`
  - lib：`cargo test --lib -- --test-threads=1`（catalog 单元测试含折叠/重定位先例与暂停点模块同编）。
  - 注：批 A 较 Map Verification boundary 增补 `add_column_constraint_test` 一项——Map 三面枚举写于 `add_column_commit_ddl` 交付之前，该通道纳入家族同步面后其 GREEN 回归属本 Iteration 验证边界的完成（非扩界：R18 家族语义覆盖）。
- 收尾验证分级：默认档（受影响回归集）——本修复不新增目录格式或 WAL 记录类型（Map 载明：触面为 storage 内部写序）。
- 失败含义：任一批 failed → 按 Iteration 004 Diagnostic boundary（写序组装 / 暂停点 / 折叠收敛三故障域）定向排查，不扩大。

**Gate 2 Readiness**

PASS——Step 5 十一项审查逐项通过：无 TBD/TODO（跨页构造标定与暂停点键形态均有明确裁定路径与 Stop when 兜底，非接口未定）；无未批准需求裁剪（R18 全覆盖，家族同步面按 requirement 语义完成枚举——Map 三面枚举为写入时现场，已在正文注明不回改）；tasks/design 一致（T17 ↔ D20 与 Iteration 004 Map；RTM First test 名一致且本轮定稿落点）；Current-State Evidence 全部来自 `94c2813` 现场读码（机制本体、两相序、六调用位、折叠方向、暂停点先例与 Catalog 无路径事实、夹具先例、既有窗口边界——行号在手指明，D20 旧行号已重定位并注明）；任务执行依据完整（Targets/Current-Required 行为/Preserve/Forbidden/First test RED/GREEN/Stop when 齐备）；调用者、影响范围与测试入口已定位（六位调用点、非提交点内部调用位、批 A/B/C/lib 清单）；无无关范围（WAL 意图/延迟删除/行格式/数据页写序/折叠语义显式排除，两处刚交付面的 Preserve 边界逐项列明）；Iteration Map 不变、平衡审计依据在 tasks.md（2026-12-06 并入审计节）；只读本 Cycle 即可建立先行测试并执行（全部事实在 Investigation Facts 正文，无回读要求）；非实质未知项已入 Implementation Guidance（暂停点模块命名与布防键形态、返回类型扩载两形态、doc 同步幅度、填充标定），接口语义（序列组装规则、交集归提交段、存续判据强度、既有窗口边界）均为已定语义不迫使 Act 决定；验证直接证明目标行为（真实 SQL 入口 + 真实崩溃 + 真实重开；RED 自证跨页构造），无身份证明机制与判定层（暂停点沿三先例纪律，不携带运行身份）。批准来源：autopilot 按用户 goal 指令派发（「处理遗留事项，然后继续做 ms65 吧，要求不变」——IterMap 内展开后继 Iteration 属正常推进），Gate 2 批准随派发注入（检查标准不降低）。Persisted Evidence：none（默认省略——Act Response 承载）。

**Risks and Notes**

- 折叠方向注记（静态语义，随 Cycle 交付）：跨页落新分配页的双副本中途态，`collapse_newest_same_name` 取旧态（新页槽 id 从低重排，最高 logical_id 落在旧副本）——语句前状态，安全方向；判据不依赖方向。
- 相 1 辅助面窗口（列行/树页先行落盘）为既有 ISS28 族接受语义，本修复不动、不扩大不缩小；RED/GREEN 断言对象限于表行存续。
- 暂停点布防键形态（路径不可达时的全局一次门）为测试支撑形态选择，非实质；Act 记录所选形态与理由。
- SQL 侧跨页构造的填充规模标定：RED 本身自证构造成功；不触发即按 Implementation Guidance 重标定，两次标定不成按 Stop when 返回 Plan。
- 触碰两处刚交付面（`update_table_checks_ddl` 000-rework、`add_column_commit_ddl` 003）：Preserve 边界已逐项列明；调用方与补偿面零改动由批 A（`alter_constraint_evolution_test` 崩溃两向 + `add_column_constraint_test` 全用例）与 diff Review 共同见证。

## Act Response

- Status: reported

### T17：变长目录更新提交点刷盘删除页后置序（D20）交付

**实际改动（3 修改 + 1 新增，+292/−21）**

- `src/storage/catalog.rs`
  - `delete_named_copies_except`：返回类型 `Result<()>` → `Result<Vec<PageId>>`——`to_delete` 非空的修改页在逐页改写成功后收集（链序），其余逻辑逐字节不变。
  - 新增私有结构 `CatalogFieldUpdate { commit_page: Option<PageId>, delete_pages: Vec<PageId> }`；`update_field_in_chain` 改为薄 wrapper（**原签名保留**，只取 `commit_page`——全部非提交点消费面〔恢复通道 ×4、`rollback_abandoned_add_column` ×6、`update_table_tail`/`update_table_root`/`update_unique_index_root`/`update_unique_constraint_root`/`update_secondary_index_root`/`update_table_checks`/`remove_secondary_index`/`rename_table_row`/`update_table_foreign_keys_parent`/`update_view_row_sql`〕零适配改动）；实现体移入新 `update_field_in_chain_tracked`（同一实现体，三个出口分别承载 no-op `None`/就地 `Some(page)`+空清单/变长 `Some(new_page)`+删除页清单——定位、no-op 契约、页损坏错误面逐字节不变）。
  - 新增关联函数 `assemble_commit_flush_sequence(commit_pages, delete_pages)`：提交页前置（既有 prev_tail 判据与顺序原样保持）、删除页殿后（`!sequence.contains` 去交集——交集页归提交段）；`delete_pages` 为空时序列与既有形态逐字节同形。
  - 五个提交点调用位改走 tracked + 组装：`update_table_column_count_ddl`（就地形态，序列 = `[page]` 与既有逐字节同形）、`add_column_commit_ddl` 与 `update_table_checks_ddl`（prev_tail 判据原样，序列追加删除页）、`publish_narrowed_table_row` 与 `append_secondary_index`（序列 = `[page]` + 删除页）。各站 updater 闭包体零字节改动。
  - `flush_commit_point`：本体签名与两相语义零改动，仅两相之间插入受控暂停点调用（默认不生效）+ doc 补 D20 序说明；新增 doc 级 D20 注记。
  - `insert_table`：**零改动**（diff 无 hunk——纯追加路径零改动确认位成立）。
- `src/storage/catalog_commit_flush_window.rs`（新增）：两相之间受控暂停点（测试支撑）——`CatalogCommitFlushGate { reached, release }` + `arm_catalog_commit_flush_window()` + `pause_at_catalog_commit_flush_window()`。**布防键形态 = 全局单槽门**（Plan 允许的退化形态，理由记录：`Catalog` 结构不持库路径〔catalog.rs :254-262，仅 buffer_pool + storage + roots + lock〕，`flush_commit_point` 无路径可达；M19 串行纪律下一次消费消除抢占，不为测试支撑扩 Catalog 结构字段）。纪律沿三先例：默认不生效 + 一次消费 + 不携带运行身份（无 hash/指纹/revision/run-id/时间戳）。
- `src/storage/mod.rs`：`pub mod catalog_commit_flush_window;` 一行（字母序位）。
- `tests/ddl_layout_publication_test.rs`（纯新增 168 行，零删除行）：First test `variably_sized_catalog_update_crash_midpoint_keeps_table_row`（定稿落点与 RTM 名一致）+ `park_at_catalog_commit_flush` 辅助 + `MIDPOINT_FILLER_TABLES`（177，实测钉住）。

**RED（修复前真实观察，2026-12-06）**

`cargo test --test ddl_layout_publication_test variably_sized -- --test-threads=1` → FAILED 于重开存续断言：`table 't' vanished from the catalog (the stale-copy deletion reached disk while the new copy did not)`——S30 现象（删除旧副本已落盘、新副本未落盘 ⇒ 表定义丢失）真实复现。RED 本身自证跨页构造成立（夹具锚：`tables_chain_tail_free` → 尾页 ≠ 页 0 且 free < 64 ⇒ 变长 append 必分配新页，删除页 = 页 0 ∉ 既有提交集 {新副本页, prev_tail}）。

**实现（D20 两相序）**

提交点调用位组装「提交页前置、删除页殿后」单次有序序列传入 `flush_commit_point`：相 1 `flush_all_except` 排除集 = 提交集 ∪ 删除页（两相之间崩溃 ⇒ 删除与新副本均未落盘 ⇒ 旧态完整 = 语句视同未发生）；相 2 `flush_pages` 序内删除页殿后（提交页已落、删除页未落中途态 = 磁盘双副本 ⇒ `collapse_newest_same_name` 折叠取一 ⇒ 语句前/后自洽态）。折叠语义零改动；状态所有权不变（本修复只改 storage 内部写序组装，无目录格式/WAL 记录类型/协议字段/判定层新增）。

**GREEN**

同命令修复后 ok（1 passed）；重开 t 存续（可查询 + 列形状 `[W2_PK, v]` + column_count 2 + 约束面语句前空/语句后 `big` 皆判通过——判据不依赖折叠方向）、填充表存续、close 干净。

**与计划的偏差（非实质，执行依据范围内处理）**

1. **RED 夹具崩溃机制**：Plan Context 设计为「布防暂停点 → reached 停住 → crash()（不 close）→ 重开」。实际采用「停住 → 布防一次性 `IoFailPoint::DataWrite` → 放行 + 丢弃语句 future → crash(db) → 重试重开」。原因（现场发现，两步都是真实观察）：(a) 直接 drop 不 close 不可达——语句的目录写任务（`alter_add_check` 经 pipeline 持 oneshot sender 的 spawn 任务）停在门上持有库文件 Arc，advisory 锁不释放，重开被 `DatabaseLocked` 拒（完整 5000ms 锁预算耗尽实测）；(b) 仅放行走既有放弃路径会让相 2 经仍存活的缓冲池写穿——磁盘变全提交态，不再是中点。一次性 DataWrite 使相 2 首次页写**真实失败**（本文件 W2/W3b 既有真实 I/O 失败注入点，非替身断言），语句经既有错误补偿路径收尾（缓冲池回退、零存储 IO）并释放锁——磁盘现场恰为「相 1 已落盘、相 2 零落盘」= 中点崩溃；重试重开沿 `rename_crash_before_commit_point` 先例（内层任务收尾 + 锁释放后首次打开成功 = 恢复同步信号）。两相之间停住的暂停点本体按计划交付并消费（`reached` 锚点真实停住）。
2. **跨页构造配方**：Plan Context 建议「长 CHECK 文本填充表」——实际沿 W2 夹具配方（长 PK 名抬高 t 副本所需 + 短名填充表 + 尾页锚断言），177 张实测钉住。首轮构造（t 与全部填充表同在页 0、尾页 = 页 0）RED 不触发——**旧副本页 = prev_tail 时删除页本就在既有提交集内、窗口不暴露**（RED 自证机制按 Implementation Guidance 生效，实测暴露了这一前提）；重标定为链撑过页 0（t 旧副本留页 0 非尾页）。页号不连续（每张填充表各带一个数据页、`__columns` 链页交错分配），锚只钉判据（尾页 ≠ 页 0、free < 64）不钉页号字面值。
3. **暂停点布防键**：全局单槽门（Plan 允许的退化形态）——理由见上「实际改动」。任务其余要素（模块命名建议 `catalog_commit_flush_window.rs`、停住点 = 两相之间、三先例纪律）按建议采纳。

**Gate 3 自检发现与处置**

- 本 Cycle 自有夹具缺陷一处（已修复）：诊断探针曾误入既有 `w2_constraint_section_alloc_failure_converges_via_checkpoint_rerun` 夹具（全量 replace 命中同名锚点行）——即刻原样恢复，最终 diff 零删除行逐字节见证（W2 区域与 HEAD 逐字节一致），无残留（PROBE/TEMP grep 零命中）。
- Preserve 边界逐项核实（diff 全文阅读 + hunk 定位）：`flush_commit_point` 本体签名与两相语义零改动（仅暂停钩子 + doc）；`insert_table` 零 hunk；`alter_add_check`/`alter_drop_check` 调用方与补偿通道零 hunk（`table_manager.rs` 不在 diff）；`add_column_commit_ddl` 原子闭包（updater 体）零字节改动；`collapse_newest_same_name`/`scan_tables` 零 hunk；`data_page_write_failpoint` 等既有注入点零触碰；就地形态序列退化与现状逐字节同形（列数站序列 = `[page]`）。
- Forbidden 逐项核实：无 WAL 意图通道/延迟删除协议/copy-on-write；无折叠语义改动；无运行身份机制；无目录格式/WAL 记录类型/判定层新增；既有接受窗口（相 1 辅助面先行）不扩大不缩小——删除页从相 1「其余脏页」移入有序序列，辅助面窗口语义不变。
- 遗留 Minor 问题：无。

**验证命令与实际结果（全部串行 `--test-threads=1`，2026-12-06 本会话真实运行）**

- First test 单用例：RED（修复前）→ FAILED 于表定义丢失（S30，见上）；GREEN（修复后）→ ok。
- `cargo test --test ddl_layout_publication_test -- --test-threads=1` → **19 passed, 0 failed**（含就地/纯追加/崩溃既有控制面与 W2/W3b 既有夹具）。
- 批 A：`cargo test --test alter_constraint_evolution_test --test ddl_crash_recovery_test --test schema_persistence_test --test alter_table_test --test add_column_constraint_test -- --test-threads=1` → **8+6+10+21+3 = 48 passed, 0 failed**（000-rework 崩溃两向 + 003 新通道回归在内）。
- 批 B：`cargo test --test secondary_index_test --test non_int_secondary_index_test --test composite_index_lifecycle_test --test update_index_maintenance_test -- --test-threads=1` → **27+5+7+11 = 50 passed, 0 failed**。
- 批 C：`cargo test --test cli_test -- --test-threads=1` → **162 passed, 0 failed, 2 ignored**（基线一致）。
- lib：`cargo test --lib -- --test-threads=1` → **617 passed, 0 failed, 1 ignored**（基线一致；catalog 单元折叠/重定位先例与暂停点模块同编全绿）。
- `cargo check` → 0 警告（仅环境级 cargo config deprecation 提示，非代码）。

**Persisted Evidence**

- none（维持计划设定；全部验证单命令可复现，本 Response 承载观察结果）。

**Experience Candidates**

- Runbook 候选 1 条：**「目录提交点两相刷盘中途崩溃」夹具配方**——两相窗口注入点的正确到达方式（暂停点布防 + 停住 + 一次性 `IoFailPoint::DataWrite` + 放行 + 丢弃语句 future + 重试重开），及两条已验证的不可达路径（直接 drop 不 close ⇒ 内层任务持 Arc 不释放 advisory 锁；仅放行 ⇒ 相 2 写穿成全提交态）。已端到端验证成功（RED→GREEN 全程），可重复（本文件 First test 即可复现全流程），本项目崩溃窗口夹具族可复用。证据：本 Response「与计划的偏差 1」与 First test 用例 doc。建议由 experience-recorder 收录为 Runbook。
- Issue 候选 1 条（当前 change 范围外，只报告不登记）：**深层 OR 链 CHECK 表达式栈溢出**——`CHECK (v <> 0 OR v <> 1 OR … )` 30 子句（约 300 字节）在本会话 RED 夹具标定中真实触发 `has overflowed its stack / fatal runtime error: stack overflow, aborting`（#[tokio::test] 运行时；3 子句同形态正常）。位置在表达式计划/校验面（catalog 写路径之外），非本 Cycle 触面；用户输入长表达式可复现。证据：本 Response「跨页构造配方」偏差记录；复现 = 把 First test 的 `CHECK_CLAUSES` 形态调回 30 子句。建议并入建议：交 experience-recorder 登记 Issue，由 Plan 评估是否并入收口 Iteration 005 或另开 fix-batch（修法方向：表达式 AST 构建或校验的递归深度，与本次 torn-flush 修复无耦合）。

**未解决问题**

- none（Iteration 005 收口未展开，不属本 Cycle；上列 Issue 候选按只报告纪律留 Recorder/Plan 处置）。

## Plan Review

- Review Result: accepted

**Findings**

- **F-1（非阻塞 Minor，Plan 遗漏——中途态叙事精度）**：`publish_narrowed_table_row` / `append_secondary_index` 两站（四变长位中未跟踪 prev_tail 的两站——各站既有提交集组成 `[page]` 原样保持，Task Definition 的「prev_tail 判据原样」按 Act Response 明示只适用于两 tracked 站）在「旧副本不在尾页 ∧ 尾页满分配新页」子 case 的两相之间中途态：prev_tail 链接字节归相 1「其余脏页」先落盘、新副本页未落——重开链含 dangling link 至零页。独立读码核实该中途态**可观察结果仍为「语句视同未发生」**：旧副本页在链序上先于零页被扫描命中（`scan_chain` 顺链遍历，catalog.rs:1672 起）；零页解析为空终止页（slot_count 0 / next_page_id 0——`check_catalog_page_slot_count` :1743 仅查槽数越界，通过、遍历终止）；零尾页后续追加安全（`add_slot_inner` slotted_page.rs:365 起：零头页 = 0 槽 / free_offset 0，正常落位隐式初始化，读写均不报错）。故 D20 可观察不变式（表行存续、语句前/后完整态、表定义不丢失）在全部四变长位成立；Task Definition「两相之间崩溃 ⇒ 删除与新副本均未落盘 ⇒ 旧态完整」的字节级机制叙事在两 tracked 站逐字成立、在两 untracked 站经上述旁路可观察等价成立。该子 case 修复前行为 = 行消失（删除页也在相 1），修复后严格改进。定性：Plan 遗漏（中途态叙事把 tracked 站机制泛化到全家族）——非阻塞，记录不返工（为两站补 prev_tail 跟踪属超出本 Cycle Acceptance 的行为扩展，可观察语义已满足；留档供后续家族面参考）。
- **F-2（Act 偏差 3 项复核，全部非实质，均在执行依据范围内处理）**：(1) 崩溃机制改用一次性 `IoFailPoint::DataWrite`——`arm_io_failure` 为既有真实 I/O 失败注入点（`src/database.rs:1967` 定义，W2/W3b 同款，不在本 diff）；两条不可达路径论证与代码一致（语句目录写任务停在门上持 Arc 不释放 advisory 锁 ⇒ 直接 drop 不 close 重开被 `DatabaseLocked` 拒；仅放行走放弃路径 ⇒ 相 2 经存活缓冲池写穿成全提交态），夹具磁盘现场 = 「相 1 已落、相 2 零落」的诚实中点，真实 I/O 失败非替身断言；(2) 跨页构造重标定（长 PK 名配方 177 张 + 尾页锚断言钉判据不钉页号）——首轮构造失败恰暴露「旧副本页 = prev_tail 时删除页本就在既有提交集内、窗口不暴露」前提，为修复有效性的反面见证，RED 自证机制按 Implementation Guidance 生效（两次标定不成即 Stop when 的约束未被触及）；(3) 暂停点布防键全局单槽门——Plan 允许的退化形态，理由核实成立（`Catalog` 结构 :254-262 仅 buffer_pool + storage + roots + lock 不持路径，现场核实；M19 串行纪律一次消费消除抢占）。模块纪律核实：一次消费（`ARMED.lock().unwrap().take()`）、默认不生效（未布防立即返回，产品行为零变化）、不携带运行身份（句柄仅 reached/release，无 hash/指纹/revision/run-id/时间戳）、调用点 = `flush_commit_point` 两相之间精确单点。
- **F-3（Preserve 边界与六调用位逐项核实，全部成立）**：diff 全文阅读（5 文件 +432/−21）+ 现场读码——`flush_commit_point` 本体签名与两相语义零改动（仅暂停钩子 + doc）；`insert_table` 零 hunk（零改动确认位成立）；`alter_add_check`/`alter_drop_check` 调用方与补偿通道零触碰（`table_manager.rs` 不在 diff）；`add_column_commit_ddl` 原子闭包 updater 体零字节改动（diff 仅触调用与返回处理）；`collapse_newest_same_name`/`scan_tables` 零 hunk；`data_page_write_failpoint` 等既有注入点零触碰；测试文件 168 行纯新增零删除；本 Cycle 文件 Plan Context 区零删除行（+67 全为 Act Response 追加——git diff 核实）。六调用位逐一核对：`update_table_column_count_ddl` 序列 = `[page]` 与既有逐字节同形（就地形态）；`add_column_commit_ddl`/`update_table_checks_ddl` prev_tail 判据（`page != prev_tail` push）原样保留；`publish_narrowed_table_row`/`append_secondary_index` 序列 = `[page]` + 删除页（各站既有提交集组成原样）；各站 updater 闭包体零字节改动。`assemble_commit_flush_sequence` 语义核实：提交页前置（既有顺序原样）、删除页按链序殿后、`!sequence.contains` 求交——**交集页归提交段正确**（同页新副本追加与旧副本删除合并为同一次页写原子生效）；`delete_pages` 为空 ⇒ 序列与既有形态逐字节同形。非提交点消费面零适配核实：wrapper 保留原签名 `Result<Option<PageId>>`，21 处 wrapper 调用位零改动（grep 核实），tracked 变体仅 5 提交点位 + wrapper 委托消费；编译与 lib 全绿为旁证。
- **F-4（RED→GREEN 证据链核实，成立）**：RED 观察（`table 't' vanished from the catalog (the stale-copy deletion reached disk while the new copy did not)`）与 S30 现象逐字吻合；RED 自证跨页构造（锚断言 tail ≠ 页 0 ∧ free < 64——判据钉住、页号不钉）；GREEN 判据不依赖折叠方向（约束面空或恰 `["big"]` 皆判通过 + 列形状 + 可查询 + 填充表存续）。验证结论按来源沿用（HEAD = Act 提交 `03af043`、工作区干净、被覆盖代码未变化——公共规则 › 验证 重跑情形不命中）：First test RED→GREEN、`ddl_layout_publication_test` 19/19、批 A 48（8+6+10+21+3）、批 B 50（27+5+7+11）、cli 162+2i、lib 617+1i、`cargo check` 0 警告。本 Review 独立检查 = diff 全文阅读 + 现场读码 + 本轮探针（见 F-5），未重跑 Act 已覆盖验证。
- **F-5（Issue 候选落位裁定：范围外实质缺陷成立 → 裁定并入 Iteration 006）**：Act 报告的深层 OR 链 CHECK 表达式栈溢出候选经本 Review 独立复现与定位成立——CLI 真实入口探针（`03af043` 二进制、/tmp 探针库）：100 子句成功（exit 0）/ 150 子句 SIGABRT（`fatal runtime error: stack overflow, aborting`，exit 134，无错误面）；CREATE TABLE 表级 CHECK 500 子句同败（两声明通路可达）；对照 `SELECT … WHERE` 同形 500 子句存活（sqlparser OR 链迭代式解析 + 谓词构造安全——缺陷面限于 CHECK 编译通路）；gdb 栈回溯定位溢出点 = `walk_check_expr`（`check.rs:300`，`:308` 闭包 → `:439` BinaryOp 臂逐层递归）。**裁定：小面修复**（深度上限 16 层 → 计划期点名拒绝 `UnsupportedExpression` 0A000——单守卫函数 + 两声明臂物化点前置 + `compile_check` 咽喉点落位；walker 全项目仅两调用位已 grep 核实；TDD RED = 缺陷签名一次性观察、易构造）——按用户常设指令「中途发现的 iss 直接在当前 change 规划 iter 承载」（goal「要求不变」）**增补 Iteration 006（T18）**，收口 005 编号不动、Depends on 扩入 006（执行序 006 → 005，编号不重排——派发指令载明）。proposal/design/tasks 同步：R19/S31/A14/D21/T18/RTM R19 行/T14 四处清单现场定稿（三处已随 Iter003 翻正核实保持、③ 号 `non_int_primary_key_test.rs:148-153` 为唯一现存陈旧项留 005 翻正）。残余暴露（SQL 文本深括号嵌套的解析器自身递归、非 CHECK 通路深递归）在 D21/S31 记录为范围外不修。登记由 experience-recorder 按用户指令处置。
- **F-6（Runbook 候选核实，合理）**：「目录提交点两相刷盘中途崩溃」夹具配方（暂停点布防 + 停住 + 一次性 DataWrite + 放行 + 丢弃语句 future + 重试重开，含两条已验证不可达路径）——端到端验证成功、单命令可复现（First test 即配方全流程）、本项目崩溃窗口夹具族可复用——留 experience-recorder 按用户指令收录。

**Evidence**

- diff：`git diff 9a16ce5..03af043`（5 文件 +432/−21——catalog.rs 机制与六位、`catalog_commit_flush_window.rs` 新模块、mod.rs 一行、测试 168 行纯新增、Cycle 文件 Act Response 追加）全文阅读。
- 现场读码：`scan_chain`/`check_catalog_page_slot_count`（零页解析）、`SlottedPage::add_slot_inner`（零页落位）、`collapse_newest_same_name`（:2063 折叠取最高 lid）、`insert_table` 提交段（:370-383 零 hunk 佐证）、`Catalog` 结构（:254-262 无路径）、`arm_io_failure`（database.rs:1967 既有）、wrapper/tracked 调用位（21 + 5 + 1 委托）、`walk_check_expr` 调用位（2 处）、`bump_schema_version` 调用位（pipeline.rs :677/:696/:707/:718/:737/:744）。
- 本轮探针（真实入口）：CLI 100/150/500 子句阈值 + CREATE TABLE 通路 + SELECT 对照 + gdb bt 35 帧 + schema 渲染存量文本形态（/tmp 探针库，全程未触主仓库与工作区）。
- 沿用来源：Act Response 验证节全部结论（HEAD `03af043` 干净、覆盖未失效）；000–003 批次结论（③ 号陈旧败的归因链）。

**Follow-up Decision**

Acceptance 全部满足：S30 RED→GREEN 见证在案、家族同步面六调用位按 D20 序组装核实、控制面（就地形态/`insert_table`/折叠语义/两处刚交付面）逐字节不变核实、映射一致（RTM 名与落点定稿吻合）；偏差 3 项全非实质、Preserve/Forbidden 逐项成立；无既有 Acceptance 未满足项 → **accepted**，Iteration 004 完成。按 Map 展开后继（本轮交付）：(1) 增补 **Iteration 006 / Cycle 000**（T18 CHECK 表达式深度上限，Gate 2 ready——执行序下一 Iteration，F-5 裁定）；(2) 展开 **Iteration 005 / Cycle 000**（收口 T13/T14/T15，Gate 2 ready——Depends on 扩入 006，006 accepted 后执行；005 执行依据不依赖 006 结果，两 Cycle 可安全先后就绪）；(3) proposal/design/tasks 同步完成。不实施代码、不创建 Evidence、不收尾 change。

**Next Cycle**

None

**Next Iteration**

`iterations/006-check-expr-depth/`（T18——执行序先）；`iterations/005-closing/`（收口——006 accepted 后执行；编号不重排，执行序由 Depends on 表达）。两目录与首个 Cycle 均为本 Review 产物，Gate 2 ready。
