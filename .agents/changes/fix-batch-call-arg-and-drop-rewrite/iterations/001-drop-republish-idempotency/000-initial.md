# Iteration 001 / Cycle 000: DROP COLUMN 目录发布重跑幂等收敛（ISS61；含 ISS62/ISS63 收敛门顺带覆盖见证）

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T3, T4, T5, T6（Iteration 001）
- Inherited scope: R2 全部场景（S2.1–S2.9）、R3（注入点）；design D2–D6；任务清单与验证边界（change `tasks.md` Iteration 001）；Iteration 000 交付的分支序前提（HEAD 0be2469，storage/wal/executor 面与基点 b51d6b9 逐字节一致）
- Excluded scope: 失败原子化/私有 undo log、checkpoint 九步内部「刷脏页成功后 WAL 截断前再失败」窗口的缺陷修复（ISS61 U2，proposal 明确不做——本 Cycle 仅以既有 WalFsync 故障夹具作为**测试工具**到达 ISS63 前置态，不修复该窗口自身）；存量损坏库的修复/检测；ISS60 面（Iteration 000 已关闭）；`write_row` 写路径与 I099

**Objective**

`apply_column_drop` 安装块任一目录步骤失败后，通道 A（checkpoint/backup 前置发布）与通道 B（重开 WAL Step 1.5）重跑从任意部分中间态收敛到目标终态；正常路径字节行为不变；陈旧意图（被后续合法 DDL 取代，含目标表已被整表 DROP）不改目录；W3b/W2 确定性复现 GREEN；旧格式（0x0A）意图记录 fallback 见证通过；ISS62/ISS63 的「顺带覆盖」以 RED→GREEN 用例兑现；受影响回归集与全量分批串行全绿。

**Investigation Facts**

- Starting point: change 分支 HEAD `0be2469`（Iteration 000 Cycle accepted；`git diff b51d6b9 0be2469 -- src/ tests/` 仅 `src/parser/planner/mod.rs` 与 `tests/caller_operation_test.rs` ⇒ storage/wal/executor 面与登记基点 b51d6b9 一致，分析文档与三份 Issue 条目的行号可直接沿用）。可沿用验证结论（覆盖未变化）：本 worktree 2026-12-03 计划阶段实跑 `ddl_catalog_transactional_test` 3 / `ddl_layout_publication_test` 13 / `drop_persistence_test` 11 / `ddl_crash_recovery_test` 6 全 0 failed；Iteration 000 Act 最终态实跑 `caller_operation_test` 15、`caller_operation_tx_test` 7、`--lib` 581 passed + 1 ignored（含 `wal::record` 编解码单元与 parser 面）；MS63 收尾 2026-12-03 全量分批 0 failed（覆盖 wal/check/integrity 各目标，其代码至今未变化）。
- Current-State Evidence（行号按 0be2469；Plan 本会话逐点读码核实，关键推演序另经三路独立推导与 `.agents/analysis/2026-12-03-apply-column-drop-rewrite-idempotency.md` 的 I1 交叉一致）：
  - **发布流两入口**：`apply_column_drop`（`src/storage/data/table_manager.rs:2004-2071`，语句提交点安装：列数门 :2005-2012 → `rewrite_column_rows_drop` :2014-2022 → 约束节门+更新 :2027-2047 → `publish_narrowed_table_row` :2048-2060 → 捕获布局换入 `tables` :2061-2064 → `clear_narrowing`+`forget_committed_narrowing` :2068-2069；任一步失败 `keep_narrowing` + `return Ok(())`）；`publish_column_narrowing`（同文件 :2091-2133，重跑唯一入口：列数相等门 :2099-2103 → 改写 :2107-2109 → 约束节（`Some` 时 :2110-2117）→ 列数下调 :2118-2120 → `narrowed_meta(&old, removed_index, checks)` 换活布局 :2121-2131）。通道 A：`publish_committed_narrowings` :2187-2208（checkpoint `database.rs:1597`、backup :1685 在截断 WAL 前调用，逐条发布成功才 `forget`）；通道 B：`recovery.rs:938-978` Step 1.5（对已提交意图逐条 `publish_column_narrowing`，失败 `WalError::RedoFailed` :972-977 上抛 ⇒ recover 失败 ⇒ 库拒开）。
  - **改写本体**：`rewrite_column_rows_drop`（`src/storage/catalog.rs:2207-2300`）——Pass 1 `delete_from_chain` 删「(表名, removed_index) 全部匹配」:2211-2220；Pass 2 沿链逐页收集 `column_index > removed_index` 的行、页内 add 全部新副本再 delete 旧副本（字节等长原位替换 :2264-2284，`add_slot` 页满早退 ⇒ 池内留双副本 :2268-2277）；全程只改缓冲池页、无 WAL、无补偿。调用方恰两处（table_manager.rs:2016、:2108）。`remove_column_row_at`（catalog.rs:563，ISS28 补偿）仅注释引用其删行语义，行为零依赖。
  - **目录页布局与刷盘序**：`TABLES_PAGE_ID=0`、`COLUMNS_PAGE_ID=1`（catalog.rs:40-42）。`flush_commit_point`（catalog.rs:303-308）= `flush_all_except(提交页)` → `flush_pages(提交页)`；`flush_claimed`（buffer_pool.rs:345-378）按页号**升序**、相邻页号差 1 的段（≥2 页走 `write_page_run`，单页走 `write_page`），失败从失败段起交还脏位 :368-370。`publish_narrowed_table_row`（catalog.rs:491-527）经 `update_field_in_chain` **先在池内**改表行列数再刷盘 ⇒ 刷盘失败时池内列数已新、磁盘旧；DROP 安装块的列数页（页 0）在 `flush_pages` **最后**写，列行页（页 1 起）在 `flush_all_except` 先写——「先落盘后失败」窗由此成立。
  - **池改写中途失败残留是页粒度落盘**：改写只动池页，磁盘只在刷盘边界看到**整页**映像 ⇒ 磁盘部分态 = 跨页平移边界（部分页已平移、部分未平移、被删列行所在页已写/未写两种）＋列数未下调；**页内双副本与序号有洞只存在于池内**（通道 A 重跑可见；`open_or_init` 重建的通道 B 布局遇洞态时列向量不可信——见 D4 step 5 依据）。
  - **重开布局构建**：`open_or_init`（table_manager.rs:929-1058）按目录列行排序（:957）、`truncate(广告列数)`（:962）构建列向量；`unique_roots` 数与合格 UNIQUE 列数不符 ⇒ 开库失败（:991-1009，INTEGER UNIQUE 损坏形态整库拒开的机制点）。`narrowed_meta`（:316-391）按位删除列/序位平移、身份资源（PK/unique/secondary 树 Arc、页链、narrowing 单元、自增单元）从旧布局携带。
  - **意图记录与登记**：`WalRecord::ColumnNarrowing`（0x0A，`src/wal/record.rs:152-166`）载荷 `tx_id|table(str)|removed_index(4)|new_count(4)|[可选存活 CHECK 尾段]`，编码 :415-436、解码 :588-641（`rest.len() >= 2` 启发式 + 严格满消费）；类型枚举 :60-85、`TryFrom` :87-108、`record_type` :212、`tx_id` :231、Display :783-795。登记 `CommittedNarrowing`（table_manager.rs:836-847，现仅 table/index/count/checks）经 `register_committed_narrowing` :2161-2173 同步登记（`PendingColumnDrop.removed_column: CatalogColumnRow` :611-630 已携带被删列全定义）。写入点唯一：`alter_drop_column` 改写成功后、提交前（:1958-1972）。
  - **恢复分类面**：`recovery.rs:829-873` 意图收集不因位点裁剪（:839、v1 臂 :859-861）；该 match 有 `_ => {}` 兜底（:871-872）⇒ **新增 V2 变体若不加显式收集臂将静默丢意图且编译不报错**——必须显式加臂并以 W3b GREEN 作功能见证。
  - **失败注入现状**：`IoFailPoint::{DataWrite, WalFsync}` 一次性、per-Database 槽（file_storage.rs:115-136，消费点 `write_page` :1191 与 `write_page_run` :1250，均在 `spawn_blocking` 系统调用之前；测试入口 `Database::arm_io_failure` database.rs:1923）。**FileStorage 不持有自身路径**（struct :56-94；open 系函数均收 `path: &Path`）。路径限定注入先例：`free_page_rebuild.rs`（HashSet 静态表 + arm/take 一次消费 :23-42）、`add_column_count_flush_window.rs`（HashMap<PathBuf, Arc<Gate>> 暂停点 :14-68）、executor 侧 `ddl_commit_window.rs`（:22-82）。页分配对空闲/新页先写零页（`append_to_chain` 页满 → `storage.allocate_page()` catalog.rs:945；走 `write_page` ⇒ 消费 failpoint）。
  - **W2 写序事实**：`update_field_in_chain` 等长原位、变长 append（catalog.rs:1220-1253）；CHECK 表 DROP 被引用列 ⇒ 约束节变短/变长走 append ⇒ 尾页满时分配页写零是**该会话首次数据页写**（此前改写/登记全在池内；WAL 追加不消费 DataWrite）——既有一次性 `DataWrite` 可确定性落在该写。
  - **测试夹具词汇**：`tests/ddl_layout_publication_test.rs`——`setup`（t(id,v,w) 30 行 + 对照表 u，:69-90）、`crash`（`wal_buffer.shutdown()` + drop 不 close，:94-99）、`db_path` :65、`observe`/`catalog_shape`/`read_rows` :101-155、`assert_narrowed`/`assert_unchanged` :228-288、恢复通道与 CHECK 存活清单用例 :293-386、幂等重开用例 :417、ADD COLUMN 补偿 failpoint 用例 :494-603。`tests/drop_persistence_test.rs`——`io_fail_switch_errors_without_touching_file` :300、`checkpoint_wal_sync_fault_drop_is_durable` :392-426（checkpoint fsync 故障 → 脏页已刷、WAL 未截断、崩溃重开的既证夹具形态）。WAL 手拼帧先例：`src/wal/record.rs` 测试 `group_prepare_frame_bytes_roundtrip` 起（:1025+）；`WALBuffer::append(WalRecord)` pub（buffer.rs:124），`WalRecord` 从 `rtsql::wal` 导出。
  - **新调查事实（本会话读码推演得出，修正/补全登记与分析文档）**：
    1. **W3b 损坏要求被删列不是末列**：现状重跑 Pass 1 按 `(表名, removed_index)` 删行，只有当某**幸存列**经平移占据了 removed_index 位（即存在原序号 > removed_index 的列）才会删错行；被删列是末列时重跑删空、平移为空、仅列数下调——**自愈**。既有夹具 `DROP_SQL` 删第三列 `w`（末列）在该序下不能 RED ⇒ W3b 夹具必须删**中间列**（如 `t(id INT PRIMARY KEY, v INT, w INT UNIQUE)` 删 `v`）。
    2. **ISS62 可达序核实**：`DROP COLUMN v`（发布成功）→ `ADD COLUMN x`（`update_table_column_count_ddl` 在语句提交点刷盘，catalog.rs:464-485 ⇒ 列行/列数已持久）→ 无 checkpoint 崩溃 ⇒ 重开磁盘 [id(0),w(1),x(2)] count 3、陈旧意图（目标 2）在 WAL ⇒ 现状重跑删掉序位 1 的 `w` 并把 count 错调到 2（`SELECT w` → 42703）。
    3. **ISS63 可达序修正（登记时未实测点的补证）**：普通 `DROP TABLE` 的目录删除**没有语句边界刷盘**（executor/drop_table.rs:57-61 → `drop_table` table_manager.rs:2620-2701 全程池内 + free-page 标记，仅 CTAS 建表路径有 `flush_all` pipeline.rs:1256）——删除持久化只经 checkpoint（同时截断 WAL、意图消失）或 checkpoint 内「刷脏页完成、fsync/截断未完成」窗。确定性构造 = 既有 `checkpoint_wal_sync_fault_drop_is_durable` 夹具形态：`DROP COLUMN v`（发布）→ `DROP TABLE t` → `arm_io_failure(WalFsync)` → `checkpoint()` Err（脏页含目录删除已刷、WAL 未截断）→ crash → reopen ⇒ Step 1.5 对已消失表：`catalog_column_count` 得 `None`（table_manager.rs:2147-2153）≠ 目标 ⇒ 现状空转序（改写谓词无匹配、`update_field_in_chain` 无匹配返回 None 不刷盘）走到 `get_table` ⇒ `TableNotFound`（:1339-1344）⇒ `RedoFailed` ⇒ **开库失败**；D4 收敛门在第 3 步返回、`get_table` 不可达 ⇒ 开库成功且 t 不存在。
    4. **列数相等门方向安全性**：同列数不同列集的陈旧态（如发布后再 DROP+ADD 抵平列数）经门 1 早退零改动——不 distinguish 但不改坏，行为安全，维持现状门。
    5. **收敛门的 ISS62/ISS63 覆盖机理**：v2 意图携带列名 ⇒ 按名删除在「名已不存在」时零删行 ⇒ 幸存行数 ≠ 目标列数 ⇒ 门返回成功（不下调、不动约束节、不换布局、不触 `get_table`）。v1（无列名）fallback 的「干净态按位定位」臂在「陈旧且目录已前进的干净态」下仍会按位误删（无列名不可分辨）——**行为不劣于现状**（现状 v1 重放在同态同样误删），D5 已把 v1 限定为只服务历史 WAL、无新写入方；本 change 的 ISS62/ISS63 见证走产品写入路径（v2 携名），不受此残余影响。
  - 变更前验证：全部可沿用以结论（上列；与本次改动面的覆盖关系——受影响回归集各目标在 storage/wal 代码未变化的 revision 上有当日实跑结论；Iteration 000 Act 的 `--lib` 结论覆盖 `wal::record` 单元与 file_storage 单元所在 lib 目标）。无新增补跑项：T3–T5 涉及的每个既有测试目标均存在「产生后覆盖范围未变化」的结论（公共规则 › 验证）。
- Code and Critical Path: `ALTER TABLE … DROP COLUMN`：executor（`alter_table.rs:146-238`，隐式事务改写 → 提交 → `register_committed_narrowing` :200-202 → commit-window 暂停点 :208-211 → `apply_column_drop` :214-217；**本 Cycle 零改动**）→ `alter_drop_column`（数据面改写 + V2 意图写入位 :1958-1972）→ 提交点安装块（上文）→ 失败 ⇒ `keep_narrowing`（读路径 `ensure_readable` fail-closed 保持）→ 重跑：通道 A `publish_committed_narrowings`（登记携带列名）/ 通道 B Step 1.5（V1/V2 双变体）→ `publish_column_narrowing`（**D4 决策序**）→ `rewrite_column_rows_drop`（**D2 幂等化**，返回收敛列定义）→ 收敛门 → 约束节 → 列数 → 活布局（**从收敛列定义推导**，身份资源携带）。WAL 面：`record.rs` 新类型 0x0E（0x0A 零改动）+ `recovery.rs` 分类/Step 1.5 双变体。注入面：新模块 + `file_storage.rs` 两消费点旁计数消费。

**Implementation Guidance**

- 执行序：T3（注入模块）→ T4（RED 组）→ T5（实现 GREEN，按 slice 推进）→ T6（收尾验证）。T5 内部 slice 序：(1) catalog 改写幂等化本体（T4 单元组 GREEN）；(2) `publish_column_narrowing` D4 决策序 + `apply_column_drop` 按名切换 + 登记穿线；(3) WAL 0x0E + recovery 双变体穿线（W3b/ISS62/ISS63 GREEN）；(4) v1 fallback（publish 层单元见证）。每 slice 完成即跑对应受影响目标（串行）。
- **T3 注入模块规格**：新模块 `src/storage/data_page_write_failpoint.rs`（mod.rs 注册），静态 `Mutex<Option<HashMap<PathBuf, u32>>>`（路径 → 剩余计数）；`arm_data_page_write_failpoint(path, nth)` 布防；`pub(crate)` 消费函数在该库每次数据页写入尝试处调用——**计数单位 = 消费点调用一次计 1**（`FileStorage::write_page` 一次调用计 1；`write_page_run` 一次调用计 1，失败时整段失败、脏位按既有 `flush_claimed` 段纪律交还）；计数到达 N 的那次调用在 `spawn_blocking` 系统调用之前返回 `StorageError::Io`（消息含 `injected io failure` 固定标记）并自清除条目；未布防/已消费/其他路径恒零影响。`FileStorage` 增持自身路径字段（open 系均已有 `path: &Path`），消费点置于 :1191/:1250 既有 `consume_io_failpoint` 旁；失败路径复用既有注入形态（`mark_write_failed`）。只接线主库 `FileStorage`（`:memory:`/MemoryStorage 无文件通道不受影响）；句柄/布防只携带路径与阈值。
- **T4 W3b 确定性构造**：会话 1 `CREATE TABLE t (id INT PRIMARY KEY, v INT, w INT UNIQUE)` + 数行 + `close()`（行落盘、WAL 截断）；会话 2 open → `arm_data_page_write_failpoint(path, N)` → `DROP COLUMN v` 断言 Ok（keep_narrowing 语义）→ `crash(db)`；会话 3 open（Step 1.5 重跑）→ 观察 → close；会话 4 open 断言终态。**N 钉住程序**：固定夹具下从 1 起逐次上调实跑，取「重开重跑产生损坏/开库失败」形态的确定 N（N 过小 ⇒ 失败落在列行页写之前 ⇒ 重开自愈、断言呈未损坏；N 过大 ⇒ 无写可失败、全量落盘、门 1 早退）；RED 输出本身即落点判据；Act Response 记录 N 与落点写（页号/调用序）。写序随运行变化或任何 N 都不能产生损坏 ⇒ Cycle 停止条件（D6 前提失效）。会话 3 前注入必已自清除（第 N 次写即消费）。
- **T4 W2 构造**：CHECK 表（约束引用被删列 ⇒ 存活清单变化）+ 会话 1 以长名多表填满 `__tables` 链尾页（数量按实跑钉住，同 N 纪律）→ 会话 2 `arm_io_failure(IoFailPoint::DataWrite)` → `DROP COLUMN v` 断言 Ok（失败落在约束节 append 分配页写零）→ `db.checkpoint()`（通道 A 重跑）→ 现状 RED：checkpoint 成功但目录已损坏（`SELECT w` 42703 / 重开形态错误）；GREEN：收敛（约束节、列行、列数一致，integrity clean）。
- **T4 ISS62/ISS63 构造**见 Current-State Evidence 新事实 2/3；ISS63 用既有 `arm_io_failure(IoFailPoint::WalFsync)` + `checkpoint()` Err 夹具形态（先例 drop_persistence_test:392-426），RED 断言 = `Database::open` 返回 Err（消息含 RedoFailed/publish narrowing 字样，Act 按实跑记录），GREEN 断言 = open 成功、t 不存在、integrity clean。
- **T5 改写本体语义**（D2 落实）：删除目标 = 「序号 == removed_index 且（携带名时）列名 == 携带名」的行；去重 = 同名列保**序号最小**副本；重排 = 幸存行按现行序号排序后规范连续化 0..n-1；字节已符合目标的行跳过写；返回收敛列定义（归一化后的 `CatalogColumnRow` 集）。干净态单次执行终态与旧实现逐字节一致（删同一行、平移同批行、跳过写不触页）。
- **T5 发布决策序**（D4 落实）：① 列数相等门（现行，S2.4 早退不变）→ ② 按名幂等改写 → ③ **收敛门**：改写返回的幸存列行数 ≠ 目标列数 ⇒ 直接 `Ok(())`（不下调列数、不动约束节、不换活布局、不触 `get_table`；判数以改写返回值为准，不二次扫描）→ ④ 约束节更新（现行门与序：清单变化时先于列数刷盘）→ ⑤ `publish_narrowed_table_row` 列数下调+刷盘（现行）→ ⑥ 活布局切换。`apply_column_drop` 结构不变（列数门/捕获布局安装/失败 `keep_narrowing` 语句仍成功），仅改写调用切换为按名入口（`pending.removed_column.column_name`）。
- **T5 活布局推导**：重跑入口（`publish_column_narrowing`）的活布局**一律从改写返回的收敛列定义推导**（columns/not_null/defaults 取收敛定义；pk 按列名定位；unique/secondary 序位按收敛定义以列名重算；树/根/页链/narrowing/自增等身份资源从既有 meta 携带；checks 取意图携带值或继承旧清单）。`apply_column_drop` 的正常路径仍安装捕获布局（ISS21 语义，不在本条范围）。
- **T5 WAL/恢复穿线**（D3 落实）：`WalRecordType::ColumnNarrowingV2 = 0x0E`（枚举 + `TryFrom` + 变体 + 编解码 + `record_type`/`tx_id`/Display 臂）；载荷 `tx_id(8)|table(str)|removed_index(4)|new_count(4)|dropped_column_name(str)|[可选存活 CHECK 尾段（形状同 0x0A：u16 count | count×(u16 name_len|name|u16 expr_len|expr)；rest≥2 才解析、严格满消费）]`；**0x0A 编码、解码、语义零改动**（既有 `--lib` wal::record 单元保持全绿）；`reader.rs:63` 值域注释同步。`alter_drop_column` 意图写入改发 V2（携 `removed_column.column_name`；0x0A 写入点退役）。`recovery.rs` 分类加 V2 显式收集臂（不得依赖 `_ => {}`——编译不拦截）；Step 1.5 双变体：V2 名义发布、V1 → 无名。登记 `CommittedNarrowing` 增被删列定义字段（至少列名；字段形态留 Act 非实质选择），`register_committed_narrowing`/`publish_committed_narrowings` 同步穿线。
- **T5 v1 fallback**（D5 落实）：无名载荷 + 行集干净态（该表列行数 == 广告列数且序号恰为 0..count-1 连续）⇒ removed_index 位行即被删列、按名删除；其余一切状态 ⇒ 只去重 + 规范重排 + 收敛门（不删行）。干净态判定读取面与既有扫描一致；该臂只服务历史 WAL。
- **方案选择记录（goal 派发条款，Plan 层新增选择的理由与被替代方案）**：
  1. 注入计数单位取「消费点调用」而非「按页」——与既有一次性槽消费形态同构、失败语义整体化、N 钉住简单；被替代：按页计数（run 内部分失败语义复杂、无验收增益）。
  2. W3b 夹具删中间列并含 UNIQUE INT 幸存列，不复用既有末列夹具——损坏机理要求平移列占据 removed_index 位（新事实 1），末列形态现状自愈不可 RED；UNIQUE 列同时行使收敛路径的 unique 序位重算与「INTEGER UNIQUE 形态整库拒开」防回归、RED 形态更强；被替代：复用 `DROP_SQL`（不可 RED）、最小 3 列 PK 表（不行使 unique 臂）。
  3. 重跑入口活布局一律从收敛列定义推导（见 Guidance），不按 design D4 step 5 字面的「本次是否删行」二分——等价性论证：干净态下推导结果与 `narrowed_meta(old)` 逐字段一致（列向量/pk/unique/secondary 按名定位同位、身份资源同一批 Arc、checks/tail 同源）⇒ 既有恢复回归可观察行为不变；被否理由：通道 B「删行且目录非干净」的组合态（跨页部分平移 + 被删列行所在页未写）下 `open_or_init` 重建的 old 含洞/重复序位，按位删除得错误布局——与 D4 step 5 自己的推导理由（old 不可信）冲突；统一推导是该理由的最小完备落实。实施中发现该解读仍不可行时属实质问题，返回 Plan。
  4. ISS63 见证经 checkpoint `WalFsync` 故障构造（新事实 3）——普通 DROP TABLE 无语句边界刷盘，登记推演的「已持久化 + 意图存活」组合只能经该窗到达；用既有夹具形态作为测试工具不属「checkpoint 九步窗缺陷修复」（该窗自身仍在明确不做清单）。
  5. S2.8 双层见证：WAL 层 v1 重放兼容锚（T4，变更前 GREEN——经 `wal_buffer.append` 直接追加 v1 `WalRecord::ColumnNarrowing`（tx 取本会话已提交事务）→ crash → reopen 断言干净态发布成功；先例：wal/record.rs 手拼帧测试）+ publish 层 fallback 单元见证（T5 slice 4，新接口分支按 TDD 先测后实现）；被替代：仅 WAL 层（fallback 决策逻辑无直接见证）或仅单元层（兼容回归锚弱）。

**Task Definitions**

### T3: R3 注入点——第 N 欂数据页写失败模块 + 自身单元测试

- Requirement/Scenario: R3（S2.2 的测试基础设施）
- Depends on: None
- Targets: `src/storage/data_page_write_failpoint.rs`（新模块，含 `#[cfg(test)]` 单元测试）、`src/storage/mod.rs`（注册）、`src/storage/file_storage.rs::FileStorage`（持有路径字段 + `write_page`/`write_page_run` 消费点旁接入）
- Current behavior: 一次性 `IoFailPoint::DataWrite`（per-Database 槽）只能在第一次数据页写前失败；无按库路径、按写序计数的注入能力；`FileStorage` 不持有自身路径
- Required behavior: 按 Guidance 规格落地——路径限定布防阈值 N、每次数据页写入尝试计数（消费点调用计 1）、第 N 次在系统调用前失败（`StorageError::Io` + `injected io failure` 标记）、一次消费自清除、默认不生效、句柄/布防只携带路径与阈值；模块单元测试覆盖默认不生效/路径限定/N−1 次放行 + 第 N 次失败/一次自清除四形态
- Preserve: 既有 `IoFailPoint` 槽结构、消费语义、错误标记逐字节不变（`io_fail_switch_errors_without_touching_file` 保持 GREEN）；加密/明文两构建下消费都在系统调用前；`mark_write_failed` 记账语义不变；`flush_claimed` 刷盘序与脏位交还纪律不变
- Forbidden: 注入点不携带任何运行身份（无 hash/指纹/revision/run-id/时间戳）；不改 buffer_pool 与既有 failpoint 机制；不做跨会话持久状态；`write_page_run` 失败不引入部分段成功语义的变化
- First test: 模块单元测试组先行（模块不存在 ⇒ 编译失败即 RED 现场），实现后 GREEN；既有 `drop_persistence_test` 保持 GREEN
- GREEN condition: 模块单元测试全绿；`cargo test --lib -- --test-threads=1` 0 failed（file_storage 单元在 lib 内）；`cargo test --test drop_persistence_test -- --test-threads=1` 0 failed
- Verification: 上述命令实跑输出记入 Act Response；`cargo check --all-features` 无新警告
- Stop when: `FileStorage` 无法在不改既有 `IoFailPoint` 语义的前提下接入路径计数消费（返回 Plan）

### T4: R2 先行测试组——W3b/W2/ISS62/ISS63 RED + 部分态收敛与 v1 兼容见证

- Requirement/Scenario: R2；S2.2（W3b RED）、S2.3（W2 RED）、S2.5（部分态收敛单元组）、S2.7（ISS62 + ISS63 防呆 RED）、S2.8（v1 WAL 层兼容锚，变更前 GREEN）、S2.9 断言内嵌于 W3b/W2 用例（语句成功返回）
- Depends on: T3
- Targets: `tests/ddl_layout_publication_test.rs`（W3b/W2/ISS62/ISS63/v1 重放五组新用例；既有用例不动）、`src/storage/catalog.rs` 测试模块（改写本体部分态单元组）
- Current behavior: 安装块中途失败后的重跑窗口在既有测试矩阵零覆盖（分析文档「测试、验证入口与影响面」结论）；现状重跑在 W3b/W2/ISS62/ISS63 序下损坏目录（新事实 1–3 的机理），改写本体对部分态非幂等
- Required behavior: 本 task 只建立测试基准，全部断言**目标行为**——W3b：崩溃重跑后会话 4 终态 = 列名/序号/列数正确（[id(0), w(1)] count 2）、查询正确、unique 约束仍强制、integrity 无 error（实现前 RED，损坏形态按实跑记录）；W2：checkpoint 通道重跑后约束节/列行/列数一致（RED：`SELECT w` 42703 或重开形态错误）；ISS62：陈旧意图重放后目录保持 [id, w, x] count 3（RED：w 丢失 count 错调）；ISS63：重开成功且 t 不存在（RED：`Database::open` Err）；单元组：双副本残留/序号有洞/跨页部分平移/已改写未平移各形态重跑收敛同一终态 + 干净态单次执行终态字节符合预期（部分形态现状碰巧收敛者按 GREEN 锚记录，RED 形态逐例记录损坏输出）；v1 重放：干净状态发布成功（变更前 GREEN，T5 后保持 GREEN）。W3b 的 N、W2 的填页表数按 Guidance 程序实跑钉住并记录
- Preserve: 既有用例与断言纪律逐字风格；单用例自带独立现场（M19）；tempdir 路径隔离布防键
- Forbidden: 不改任何产品代码；不创建 Evidence 目录；不为「使 RED 成立」改动夹具语义（写序不稳定即触发停止条件而非调夹具）
- First test: `cargo test --test ddl_layout_publication_test -- --test-threads=1` → W3b/W2/ISS62/ISS63 用例 RED（损坏现场 = ISS61/ISS62/ISS63 登记的未实证面之实证）、v1 重放用例 GREEN；`cargo test --lib catalog:: -- --test-threads=1` → 部分态单元组按形态 RED/GREEN
- GREEN condition: 不适用（本 task 交付 RED 基准与兼容锚）
- Verification: 上述命令实际输出（失败用例名、断言消息、损坏形态、N 与填页数的钉住记录）记入 Act Response
- Stop when: 任何 N 下 W3b 都不能产生损坏现场（写序不稳定或失败永远落在列行页写之前 ⇒ D6 前提失效，返回 Plan）；W2 的分配页写零不能成为会话首次数据页写（返回 Plan）；ISS63 RED 未观察到开库失败（可达序推演与实跑矛盾，返回 Plan）；`-?` 类 walker 交互面不在本 task，无

### T5: R2 实现——改写幂等化、发布流判据、WAL 0x0E、登记/恢复穿线、v1 fallback，GREEN

- Requirement/Scenario: R2；S2.1–S2.9 全部
- Depends on: T3, T4
- Targets: `src/storage/catalog.rs::rewrite_column_rows_drop`（幂等化 + 返回收敛列定义）、`src/storage/data/table_manager.rs::publish_column_narrowing`（D4 决策序 + 活布局推导）、`apply_column_drop`（按名入口，结构不变）、`alter_drop_column`（V2 意图写入）、`CommittedNarrowing`/`register_committed_narrowing`/`publish_committed_narrowings`（登记穿线）、`src/wal/record.rs`（0x0E 类型/变体/编解码/Display；0x0A 零改动）、`src/wal/recovery.rs`（V2 分类臂 + Step 1.5 双变体）、`src/wal/reader.rs`（:63 值域注释同步）
- Current behavior: 见 Current-State Evidence——发布判据单一「列数相等」且方向盲；改写按序号删行+平移、非幂等；意图记录无列名；登记无列名；恢复只识别 v1
- Required behavior: 按 Guidance 各条落实 D2–D5——①改写按名过滤/去重/规范重排/跳过写/返回收敛定义，任意部分中间态重跑收敛同一终态；②发布决策序含收敛门（幸存 ≠ 目标 ⇒ Ok 返回，不动列数/约束节/布局/`get_table`）；③重跑入口活布局从收敛列定义推导、身份资源携带；④0x0E 携 `dropped_column_name`、0x0A 零改动、reader 注释同步；⑤recovery 显式 V2 收集臂 + Step 1.5 双变体（V2 携名/V1 无名）；⑥登记携带被删列定义并穿线两通道；⑦v1 fallback 干净态按位定位按名删除、其余只规范化；⑧`apply_column_drop` 捕获布局安装与 `keep_narrowing` 语义（S2.9）逐点保持。T5 slice 4 的 fallback 单元见证先写（新入口参数分支：干净态定位删除成功 / 部分态不删只收敛）后实现
- Preserve: 「列数不得领先于列行」不变量（列数下调只在收敛门通过后）；干净态单次发布目录页终态与现行实现逐字节一致（S2.1）；首列/PK/UNIQUE/二级索引引用的改写前守卫矩阵；`narrowed_meta` 本体与捕获布局安装路径；checkpoint/backup 发布点序（reclaim → publish → …，database.rs:1597/:1685）；`remove_column_row_at` 行为与调用面（注释可随语义更新）；`delete_from_chain`/`update_field_in_chain`/`append_to_chain` 共享原语行为语义；0x0A 编解码与 D13 尾段启发式；语句成功 + `keep_narrowing`（S2.9）；fail-closed 读拒绝（S2.6）；WAL 面新类型追加纪律（0x0B/0x0C/0x0D 先例）
- Forbidden: 不做失败原子化/undo log；不触 checkpoint 九步内部窗的修复；不改 ISS60 面；不新增身份证明机制/判定层；不改 v1 解码面；不给收敛门加二次验证或审计链
- First test: T4 全组 RED 基准（已建）；T5 slice 4 的 fallback 单元见证先写先 RED
- GREEN condition: T4 全组 GREEN + fallback 单元见证 GREEN；受影响回归集（`ddl_catalog_transactional_test`、`ddl_layout_publication_test`、`drop_persistence_test`、`ddl_crash_recovery_test`、`ddl_rewrite_consistency_test`、`alter_table_test`、`wal_record_test`、`recovery_test`、`recovery_e2e_test`、`recovery_wal_convergence_test`、`group_recovery_test`、`constraint_enforcement_test`、`check_command_test`、`cargo test --lib`）串行各 0 failed
- Verification: 上述命令逐条实跑（`--test-threads=1`），输出记入 Act Response；S2.4 由既有 `publication_is_idempotent_across_repeated_recoveries`、S2.6/S2.9 由既有放弃/失败用例与 W3b/W2 内嵌断言承载
- Stop when: W3b 写序不稳定（N 随运行变化）；干净态单次执行出现与旧实现的字节差异（S2.1 断言失败）；V2 载荷与 0x0A 尾段启发式出现解码歧义（D3 前提失效）；收敛门无法在不触 `get_table` 的前提下表达 ISS63 形态；统一布局推导在任一既有恢复用例上产生可观察差异——任一成立即返回 Plan

### T6: R2 收尾验证——受影响回归集 + 全量分批串行

- Requirement/Scenario: R2 收尾档（change `tasks.md` Iteration 001 Verification boundary：触及 WAL 编码 0x0E/恢复通道/目录改写共享机制 ⇒ 全量分批预算第一类）
- Depends on: T5
- Targets: 无产品改动（纯验证 task）
- Current behavior: —
- Required behavior: ①受影响回归集定向先行（T5 的 GREEN condition 命令清单，串行）；②全量分批按 M19/`.agents/runbooks/m19-batched-full-regression.md`：目标 = 执行时实际 `ls tests/*.rs | sort` + `--lib --bins`，等分批次规则切批（每批 8–12），批内 `--test-threads=1`、批间严格串行，逐批记录退出码与 passed/failed/ignored，覆盖对账 missing/extra/duplicate = 0，目标数与 `test result:` 行数两口径写明；③change 结构自检输入：tasks 状态与实际完成一致、design 与已实现行为一致、Iteration/Cycle 文件齐全（核对结果写入 Act Response 供 Plan Review）；④ISS62/ISS63 见证核对输入：T4 两用例的 RED→GREEN 结论与终态断言在档（供 Review 核对登记处置栏「顺带覆盖」兑现）
- Preserve: 全程串行（批内批间）；不因耗时恢复并行；判定只用 cargo 退出码与原生输出摘要行（冒号后带一个空格的 `test result: ` 行）
- Forbidden: 不新增判定脚本/封装命令；不在失败后重试至通过（失败后偶发判定允许一次复核并注明首跑失败）
- First test: 不适用（验证 task）
- GREEN condition: 受影响回归集 0 failed 且全量每一批 0 failed
- Verification: 批次表与三项对账记入 Act Response；差额对基线逐项归因（M19 纪律）
- Stop when: 任一批 failed 且归因不明（按 M19 失败处理停止，不整轮重跑；与本次改动无关的失败按 change 纪律写入 Act Response 并停止）

**Invariants**

- 「列数不得领先于列行」：列数下调只在收敛门通过后执行；列行页先于列数页落盘的刷盘序不变。
- 正常路径（干净状态单次发布）最终目录页内容与现行实现逐字节一致；S2.4 幂等早退、S2.6 fail-closed 读拒绝、S2.9 语句成功 + `keep_narrowing` 语义逐点不变。
- 0x0A 编码/解码/语义零改动；0x0E 追加不破坏旧帧接受判据（CRC + `TryFrom` 白名单）。
- 注入纪律：路径限定、默认不生效、一次消费、无运行身份（R3 承诺）；注入失败不触碰库文件字节。
- 空间边界：本 Cycle 产品改动限于 catalog.rs 改写函数、table_manager.rs 发布流/登记/意图写入、wal/record.rs、wal/recovery.rs、wal/reader.rs 注释、file_storage.rs 路径持有与消费点、新注入模块及其 mod.rs 注册；测试改动限于 ddl_layout_publication_test.rs、catalog.rs 测试模块。executor 面零改动。

**Acceptance**

- S2.2（W3b）：注入第 N 次数据页写失败 + 崩溃 + 重开重跑后，目录收敛目标终态——列名 [id, w]、序号 0/1、列数 2、查询正确、unique 强制保持、integrity 无 error（T4 RED → T5 GREEN，`ddl_layout_publication_test` 用例）。
- S2.3（W2）：约束节 append 分配页写零失败 + checkpoint 通道重跑后收敛（约束节/列行/列数一致，integrity clean）（T4 RED → T5 GREEN）。
- S2.5：双副本/有洞/跨页部分平移/已改写未平移各部分态重跑收敛同一终态；干净态单次执行字节符合预期（catalog.rs 单元组）。
- S2.7（ISS62 形态）：陈旧意图 × 发布后 ADD → 重放不改写、不降列数、目录保持 [id, w, x] count 3（RED→GREEN）。S2.7（ISS63 形态）：陈旧意图 × 整表 DROP（经 checkpoint fsync 故障到达前置态）→ 重开成功、表不存在、integrity clean（RED→GREEN）。两用例即为 ISS62/ISS63 处置栏「由本 Iteration D4 收敛门顺带覆盖（待实施验证）」的兑现见证。
- S2.8：v1 意图 WAL 重放在干净状态正常发布（T4 兼容锚 GREEN 保持）+ publish 层 fallback 双分支单元见证（T5）。
- S2.1/S2.4/S2.6/S2.9：既有回归面（ddl_catalog_transactional / ddl_layout_publication 既有用例 / drop_persistence / ddl_crash_recovery / ddl_rewrite_consistency / alter_table）全绿。
- R3：注入模块单元四形态见证 + W3b/W2 确定性复现成立（N 与填页数钉住记录在档）。
- T6：受影响回归集 0 failed；全量分批逐批 0 failed + 三项对账 0。

**Verification**

- 逐 scenario 判定（全部串行 `--test-threads=1`；行为类 scenario 走真实入口——真实 SQL 语句、真实崩溃模拟（WAL shutdown + drop 不 close）、真实重开、真实 checkpoint）：
  - S2.2/S2.7(63)/S2.8/S2.9：`cargo test --test ddl_layout_publication_test -- --test-threads=1`（W3b/ISS63/v1 用例 + 既有恢复/放弃用例）。
  - S2.3/S2.7(62)：同上文件 W2/ISS62 用例；S2.3 的 checkpoint 通道经真实 `db.checkpoint()`。
  - S2.5：`cargo test --lib catalog:: -- --test-threads=1`（改写单元组）。
  - S2.1/S2.4/S2.6：`cargo test --test ddl_catalog_transactional_test -- --test-threads=1`、`cargo test --test drop_persistence_test -- --test-threads=1`、`cargo test --test ddl_crash_recovery_test -- --test-threads=1`、`cargo test --test ddl_rewrite_consistency_test -- --test-threads=1`。
  - WAL 面：`cargo test --test wal_record_test -- --test-threads=1`、`recovery_test`、`recovery_e2e_test`、`recovery_wal_convergence_test`、`group_recovery_test`、`constraint_enforcement_test`、`check_command_test`、`alter_table_test`、`cargo test --lib -- --test-threads=1`（含 0x0A/0x0E 编解码单元）。
  - 收尾：T6 全量分批（M19 配方，等分批次，逐批 0 failed）。
- 基线来源：本 Cycle Investigation Facts Starting point 列明的沿用结论（2026-12-03 当日实跑，storage/wal/executor 面覆盖未变化）。

**Gate 2 Readiness**

Gate 2 通过：plan Step 5 审查 11 项逐项通过——无 TBD/未批准裁剪（ISS63 可达序修正为调查补证而非需求变化；活布局统一推导为 D4 step 5 理由的最小完备落实，已按 goal 派发条款记录方案与被替代方案）；tasks/design/本 Cycle 一致（RTM 无 Missing、无 Simplified）；Current-State Evidence 来自本会话逐点读码核实与可沿用的当日实跑结论；调用者/影响面/测试入口已定位（改写调用方恰两处、意图写入点唯一、恢复分类面与消费点行号在档）；每任务含完整执行依据与先行测试；验证直接观察目标行为（真实入口 + cargo 原生输出），无身份证明机制与判定层。用户批准计划项由 goal 授权（autopilot 注入，2026-12-03：「Iteration 000 已 accepted（0be2469），按 tasks.md Iteration Map 展开最后一个 Iteration 001 属 goal 范围内的阶段推进；Gate 2 检查标准不降低」）覆盖，区别于跳过；无 BLOCKED 项。

**Persisted Evidence**

- Mode: none

**Risks and Notes**

- v1 fallback 残余边界：陈旧 v1 意图 × 目录已前进的干净态仍会按位误删（无列名不可分辨，收敛门不拦——删后幸存数可能恰等目标）。该行为**不劣于现状**（现状 v1 重放在同态同样误删），design D5 已限定 v1 只服务历史 WAL、无新写入方，且项目现状无在用库——记为已接受的 legacy 边界，不立 Issue 候选、不扩大实现（禁止为它加身份/比对机制）。
- ISS63 登记前提的修正记录：普通 DROP TABLE 目录删除无语句边界刷盘（新事实 3）——ISS63 条目「证据」节按 DDL 提交点刷盘序推演的可达性前提据此收窄为「checkpoint 窗内故障到达」；本 Cycle 的 RED→GREEN 见证即该收窄形态的实证。ISS63 条目自身的处置栏更新（登记面在主仓库）仍归 docs-maintainer。
- W3b 的 N 与 W2 的填页数为固定夹具下的实测常量：Act Response 必须记录取值与落点；若复跑不稳定即触发 T4/T5 停止条件，不得以调夹具迁就。
- 收敛门掩盖未来「不该跳过的发布」的顾虑（design 风险段）：门只在「列行数 ≠ 目标」时跳过，正常发布路径列行数恒等于目标——Act 自检关注点，Review 复核。
- 非实质未知项：`CatalogColumnRow` 携带字段在 V2 载荷与登记间的字段形态（全行 vs 列名）；W3b RED 的会话 3 内 42703 与会话 4 开库失败两种损坏观察断言的取舍；单元组各形态 RED/GREEN 的逐例归属（现状碰巧收敛的形态记 GREEN 锚）。均不影响接口或错误语义，Act 按 Investigation Facts 自行取舍。
- Iteration 000 Review Finding 1（F6 层序修正）与本 Iteration 无交互（CALL 计划面不在本 Cycle）。

## Act Response

- Status:

### 实际改动

### 验证

## Plan Review

- Review Result: pending
