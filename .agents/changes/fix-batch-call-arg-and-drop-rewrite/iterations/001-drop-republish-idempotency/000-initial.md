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

- Status: reported

### 实际改动

产品代码（全部在 Invariants 空间边界内；executor 面零改动）：

- `src/storage/data_page_write_failpoint.rs`（新模块，T3/R3/D6）：静态 `Mutex<Option<HashMap<PathBuf, u32>>>`（路径→剩余阈值）；`arm_data_page_write_failpoint(path, nth)` 布防；`consume_data_page_write_failpoint`（pub(crate)）每次数据页写尝试调用一次计 1，第 N 次在系统调用前失败并自清除；`INJECTED_DATA_PAGE_WRITE_MARKER = "injected io failure"`；未布防/已消费/其他路径恒零影响；句柄只携带路径与阈值，无运行身份。含 4 个单元测试（默认不生效/路径限定/N−1 放行+第 N 次失败/一次自清除）。
- `src/storage/mod.rs`：`pub mod data_page_write_failpoint` 注册。
- `src/storage/file_storage.rs`（T3）：`FileStorage` 增自身 `path: PathBuf` 字段（三个构造点 `open_with_lock_io_failpoint` / `open_readonly_with_lock` / `open_with_secret` 打开期定格）；`write_page` 与 `write_page_run` 的既有 `consume_io_failpoint` 旁各接一个写序消费点——`write_page` 一次调用计 1、`write_page_run` 一次调用计 1（失败整段失败，脏位按既有 `flush_claimed` 段纪律交还，无部分段成功语义）；既有 `IoFailPoint` 槽结构/消费语义/错误标记逐字节未动；`mark_write_failed` 记账语义未动。
- `src/storage/catalog.rs`（T5 slice 1，D2/D5）：`rewrite_column_rows_drop` 幂等化——签名增 `removed_column_name: Option<&str>`、返回收敛列定义 `Vec<CatalogColumnRow>`（按最终序号升序）；单遍收集解析该表列行（解析失败诚实报错，与读侧 `scan_columns` 同面）；删除目标 = 序号一致 ∧（携带名一致 ∨ 无名干净态按位）；同名去重保序号最小副本；幸存行按现行序号排序规范连续化 0..n-1；字节已符合目标的行跳过写；页内操作序对齐旧实现（先删目标行与去重输家，再逐页 add 新副本按新序号升序 + delete 旧副本）⇒ 干净态单次执行落盘字节与旧实现一致（S2.1）；新增 `rows_are_clean_for_positional_delete`（v1 fallback 干净态判定）。测试模块新增改写单元组 4 用例（双副本/有洞/跨页部分平移/干净态）+ fallback 双分支见证 2 用例；既有测试零改动（6 处调用点机械补名参数）。
- `src/storage/data/table_manager.rs`（T5 slice 2/3，D4/D3）：`publish_column_narrowing` 落实 D4 决策序——①列数相等门（现行）→ ②按名幂等改写 → ③收敛门（幸存列行数 ≠ 目标 ⇒ `Ok(())`，不下调列数、不动约束节、不换布局、不触 `get_table`；判数以改写返回值为准）→ ④约束节更新（现行门与序）→ ⑤列数下调刷盘（现行）→ ⑥活布局一律从收敛列定义推导；新增 `converged_meta`（columns/not_null/defaults 取收敛定义、pk 按名定位、unique/secondary 按名重算序位并保持升序/创建序、身份资源从既有 meta 携带；干净态与 `narrowed_meta` 逐字段一致）；`apply_column_drop` 结构不变、改写调用切换按名入口；`alter_drop_column` 意图写入切发 `ColumnNarrowingV2`（携 `removed_column.column_name`；0x0A 写入点退役）；`CommittedNarrowing` 增 `dropped_column: CatalogColumnRow` 字段，`register_committed_narrowing` / `publish_committed_narrowings` 同步穿线。
- `src/wal/record.rs`（T5 slice 3，D3）：`WalRecordType::ColumnNarrowingV2 = 0x0E`（枚举 + `TryFrom`）；`WalRecord::ColumnNarrowingV2` 变体（载荷 `tx_id(8)|table(str)|removed_index(4)|new_count(4)|dropped_column_name(str)|[可选存活 CHECK 尾段，形状同 0x0A：rest≥2 才解析、严格满消费]`）；encode/decode/`record_type`/`tx_id`/Display 臂；**0x0A 编码、解码、语义零改动**；既有 `test_group_record_type_slots` 的「0x0E 未分配」断言随本类型追加按纪律移至 0x0F（0x0B/0x0C/0x0D 先例同型）。
- `src/wal/recovery.rs`（T5 slice 3）：意图分类加 V2 **显式**收集臂（不依赖 `_ => {}` 兜底；W3b RED→GREEN 即本臂功能见证）；Step 1.5 双变体 match——V2 携 `dropped_column_name` 名义发布、V1 传 `None` 走 fallback 臂；失败面/错误文案零改动。
- `src/wal/reader.rs`：:63 值域注释 `(0x01-0x0C)` → `(0x01-0x0E)` 同步（0x0D 先例同型补记）。

测试：

- `tests/ddl_layout_publication_test.rs`（T4）：五组新用例——W3b（`w3b_nth_write_failure_rerun_converges_to_target_state`）、W2（`w2_constraint_section_alloc_failure_converges_via_checkpoint_rerun`）、ISS62 形态（`stale_intent_after_catalog_advance_keeps_published_columns`）、ISS63 形态（`stale_intent_over_dropped_table_does_not_block_reopen`）、v1 兼容锚（`v1_intent_replay_publishes_on_clean_catalog`）+ 夹具助手（`tables_chain_tail_free` 链尾页探测、长 PK 名表、牺牲表供空闲页）；既有 13 用例逐字未动。
- `tests/wal_record_test.rs`（T5 slice 3）：V2 编解码 3 用例（无节往返字节面/有节逐条往返/节截断 IncompleteRecord）；既有 0x0A 四用例零改动。

### 与计划的偏差

1. **W3b 的 N 钉住 = 2**（计划授权 Act 实跑钉住）。固定夹具（`t(id PK, v INT, w INT UNIQUE)` + 30 行、close 后布防）下写序 = 第 1 次调用为连续段 `write_page_run([1..4])`（列行页+数据页+索引页升序）、第 2 次为列数页（页 0，排除集后单独 `flush_pages`）。N=1：第 1 次失败 ⇒ 磁盘全旧 ⇒ 重开重跑自愈（会话 3/4 断言全过，实测）；**N=2：第 2 次失败 ⇒ 列行新、列数旧 ⇒ 重跑删错行**（损坏现场，双跑形态一致，钉住）；N=3：语句 2 次写后照常发布，未消费的布防按路径驻留静态表、在会话 3 的 redo 写时触发（开库 Err，形态与 N=2 不同——布防跨崩溃驻留是静态表语义的既定面，钉住值 N=2 下第 N 次写消费自清除、无跨会话残留）。落点写：页 0（列数页，`flush_pages` 单页调用）。
2. **W2 夹具补牺牲表**（计划前提的落点修正，语义不变）。实证发现 `allocate_page` 的**新页**路径只 `set_len` 扩展、不经 `write_page` 写零（file_storage.rs :1346-1372）；「分配页写零」只发生在**空闲页复用**路径（:1309-1319）。计划 W2 前提「约束节 append 分配页写零 = 首次数据页写」只在会话存在空闲页时成立。修正：会话 1 增建牺牲表（建+插 1 行+DROP，随 close 的 checkpoint 持久化删除）⇒ 会话 2 重开时其页由重建归入自由列表 ⇒ 约束节 append 弹出空闲页 → `write_page` 写零 → 注入落点恰为计划指定位置。填充表数实测钉住 **87**（88 张溢出换页、夹具锚显式校验尾页剩余 < 64 字节）；t 表用长 PK 名（`W2_PK`）抬高其更新副本所需（~70 字节 > 尾页剩余），使「尾页放不下任何目录行副本」不依赖字节算术巧合。修正后 RED 现场与登记机理精确一致（见验证节）。
3. **ISS63 夹具取空表 t**。带行形态会把「已删表的已提交改写记录的 redo 重放」引入 GREEN 路径——`redo_record` 的 Insert/Delete 臂对缺失表 `get_table` → `RedoFailed`（recovery.rs :1133-1142，K05「不跳过不丢弃」纪律，既有设计行为），该 redo 容忍度不在本 change 空间边界（recovery.rs 改动限分类臂 + Step 1.5）。空表使 RED（Step 1.5 对已消失表 publish 失败拒开）与 GREEN（收敛门在 `get_table` 之前返回）都精确落在 ISS63 机理上；RED 断言形态与计划一致（开库 Err，消息含 publish committed column narrowing / table not found）。
4. **v1 兼容锚夹具 = 真实 DDL + 直添 0x0A 陈旧意图**。计划字面夹具（仅直添 v1 意图）下 WAL 无数据面记录、磁盘行保持三宽而目录已窄，行读解码错位（首跑实测 `row 0 got [1, 2]`）——夹具残缺而非重放语义。真实 DDL 给出历史 v1 WAL 的实际形状（改写记录 + 0x0A 意图）；直添意图在其后（目录已收敛 ⇒ 列数门幂等早退），0x0A 解码/分类/Step 1.5 臂均被真实执行。
5. **slice 4 的 fallback 分支随 slice 1 一并实现**（等价实现路径）。D5 语义（无名臂）是改写本体签名的组成部分，与 Some 臂同体落地；「先写先 RED」的两半归属——部分态不删分支的行为变更 RED 已由 T4 单元组承载（旧实现重跑误删，实测 3 例 RED），干净态按位删除分支是旧行为的保形（旧签名本就按位删），其见证为 GREEN 锚（同 S2.8 WAL 层锚的「变更前 GREEN」性质）。双分支见证用例在实现后补写并全绿。
6. **单元测试调用点机械适配**：T4 单元组 6 处调用点在 slice 1 签名变更时补名参数（`Some("v")` / `Some("c2")`），断言内容零改动。
7. **W3b 会话 4 断言笔误修正**（自检发现）：N 探针期发现会话 4 插入写成 3 值（收敛后表为 2 列，42601）——改为 `VALUES (1000, 9999)`。该修正只影响 N=1/N=3 探针观察，不影响钉住的 N=2 RED 现场定位。

### 自检发现、已修复与遗留 Minor

- 已修复：上列偏差 7；W2 首版夹具注入落点错位（落在发布刷盘 = W3a 自愈形态，测试意外 GREEN）——诊断定位后按偏差 2 修正，修正后 RED 落回登记机理。
- 诊断期间的临时插桩（file_storage.rs eprintln）全部撤除；其间一次 `git checkout` 误撤 T3 对 file_storage.rs 的接线，已按原实现逐字重建（最终 diff 与首次实现一致，重建后 T3 全部验证重跑通过）。
- 收敛门「掩盖不该跳过的发布」关注点（design 风险段）复核：门只在改写返回幸存数 ≠ 目标时跳过；正常发布路径（干净态单次）幸存数恒等于目标——受影响回归集与全量分批全绿佐证。非阻塞。
- 遗留 Minor（记录不处理）：①v1 fallback 干净态判定未含「列行数 == 广告列数」分量——广告列数不在改写本体读取面内；差异只影响「行集连续但与广告列数不符」的预存损坏态下无名臂的归属，两臂均保持「列数不得领先于列行」不变量，v1 只服务历史 WAL。②已接受的 legacy 残余（陈旧 v1 意图 × 目录已前进的干净态仍按位误删）维持计划裁定（Risks 节，不劣于现状）。
- Issue 候选：None（redo 对已删表已提交记录 RedoFailed 为 K05 文档化设计行为；W2 的「新页分配不写零」为 allocate_page 既有设计语义，均非缺陷）。

### 验证

全部串行 `--test-threads=1`；完成声明基于当次实跑。

**T3（GREEN）**：`cargo test --lib data_page_write_failpoint -- --test-threads=1` → 4 passed 0 failed；`cargo test --lib -- --test-threads=1` → 585 passed 0 failed 1 ignored；`cargo test --test drop_persistence_test -- --test-threads=1` → 11 passed 0 failed；`cargo check --all-features` 无新代码警告（仅环境 cargo config 弃用提示）。

**T4（RED 基线，均为当次实跑观察）**：

- W3b（N=2）：`cargo test --test ddl_layout_publication_test w3b_nth -- --test-threads=1` → FAIL：`session 3 (after the rerun): the catalog columns must converge to [id, w], got Shape { columns: ["id"], column_count: 2, rows: [] }`——重跑删掉平移列 w、count 错调 2。双跑形态一致（写序稳定）。
- W2（87 张填充表）：FAIL 于会话 3 重开：`the reopen after the checkpoint rerun must succeed: Internal("table 't': catalog row has 1 unique roots but 0 qualifying UNIQUE columns")`——checkpoint 通道 A 重跑删掉平移列 w，UNIQUE 根数失配整库拒开。
- ISS62 形态：FAIL：`the stale intent must not lower the advanced column count, got Shape { columns: ["id", "x"], column_count: 2 }`——陈旧意图重放删 w、count 错调 2。
- ISS63 形态：FAIL 于 `Database::open`：`the reopen must not be blocked by a stale intent over a dropped table: WalError("WAL redo failed: publish committed column narrowing of table 't': table not found: t")`。
- v1 兼容锚：**变更前 GREEN**（保形锚）。
- 单元组（`cargo test --lib catalog::tests::rewrite -- --test-threads=1`）：跨页部分平移 FAIL（`got [("c0", 0), ("c1", 1), ("c4", 3), ("c5", 4)]`——c3 被误删）；双副本形态 FAIL（重跑后 `got [("id", 0)]`）；有洞形态 FAIL（重跑后 `got [("id", 0)]`）；干净态单次 GREEN 锚。合计 1 passed / 3 failed。
- N 与填页数钉住记录：W3B_FAIL_ON_WRITE = 2（边界探针 N=1 自愈 / N=3 会话 3 redo 触发，见偏差 1）；W2_FILLER_TABLES = 87（88 溢出；夹具锚校验尾页剩余 < 64 字节）。

**T5（GREEN，slice 后当次实跑）**：单元组 + fallback 见证 `cargo test --lib catalog::tests:: -- --test-threads=1` → 47 passed 0 failed；V2 编解码 `cargo test --test wal_record_test column_narrowing -- --test-threads=1` → 7 passed 0 failed；`cargo test --test ddl_layout_publication_test -- --test-threads=1` → **18 passed 0 failed**（W3b/W2/ISS62/ISS63 RED→GREEN，v1 锚保持 GREEN，既有 13 用例保持 GREEN）。

**T5 受影响回归集（GREEN condition 全清单，串行逐条实跑，全部 0 failed）**：

| 目标 | 结果 |
|---|---|
| ddl_catalog_transactional_test | 3 passed / 0 failed |
| ddl_layout_publication_test | 18 passed / 0 failed |
| drop_persistence_test | 11 passed / 0 failed |
| ddl_crash_recovery_test | 6 passed / 0 failed |
| ddl_rewrite_consistency_test | 9 passed / 0 failed |
| alter_table_test | 22 passed / 0 failed |
| wal_record_test | 21 passed / 0 failed |
| recovery_test | 3 passed / 0 failed |
| recovery_e2e_test | 6 passed / 0 failed |
| recovery_wal_convergence_test | 5 passed / 0 failed |
| group_recovery_test | 5 passed / 0 failed |
| constraint_enforcement_test | 28 passed / 0 failed |
| check_command_test | 11 passed / 0 failed |
| `cargo test --lib` | 591 passed / 0 failed / 1 ignored |

`cargo check --all-features`：无新代码警告。lib 相对 Iter000 Act（581+1）增量 +10 = 注入模块 4 + 改写单元组 4 + fallback 见证 2；wal_record_test 18→21 = V2 编解码 3；ddl_layout_publication_test 13→18 = 五组新用例。

**T6 全量分批（M19 配方，等分批次规则）**：目标 = 执行时实际 `ls tests/*.rs | sort`（186 个文件）+ `--lib --bins` ⇒ 188 个目标；文件批数 B = ceil(186/12) = 16（前 6 批各 11、后 10 批各 12，6×11+10×12=186），`--lib --bins` 单独成 B00 ⇒ **17 批**。批内 `--test-threads=1`、批间严格串行、同刻仅一批。

| 批 | 目标 | 退出码 | passed/failed/ignored |
|---|---|---|---|
| B00 | --lib --bins | 0 | 591+0 / 0 / 1（两条 result 行：lib 591/0/1 + bins 0/0/0） |
| B01 | aggregate_extension … btree_split（11） | 0 | 147 / 0 / 0 |
| B02 | btree_test … checkpoint_redo_reduction（11） | 0 | 95 / 0 / 0 |
| B03 | checkpoint_skip … cross_db_dml（11） | 0 | 300 / 0 / 2 |
| B04 | cross_db_query … ddl_layout_publication（11） | 0 | 130 / 0 / 0 |
| B05 | ddl_rewrite_consistency … dml_tx_id（11） | 0 | 109 / 0 / 0 |
| B06 | drop_persistence … free_page_lifecycle（11） | 0 | 183 / 0 / 0 |
| B07 | full_table_dml … index_page_ownership_stack_overflow（12） | 0 | 93 / 0 / 0 |
| B08 | index_page_ownership … keyless_eq_routing（12） | 0 | 110 / 0 / 0 |
| B09 | keyless_row … network_protocol（12） | 0 | 79 / 0 / 0 |
| B10 | network_server … recovery_bounded_read（12） | 0 | 151 / 0 / 0 |
| B11 | plan_cache_test … recovery_bounded_read（12） | 0 | 244 / 0 / 0 |
| B12 | recovery_e2e_test … scalar_subquery_comparison（12） | 0 | 102 / 0 / 0 |
| B13 | schema_persistence … sql_differential（12） | 0 | 154 / 0 / 0 |
| B14 | statement_cancellation … table_alias_resolution（12） | 0 | 166 / 0 / 0 |
| B15 | table_manager_test … view_test（12） | 0 | 169 / 0 / 0 |
| B16 | visibility_test … write_type_conformance（12） | 0 | 93 / 0 / 0 |

合计 **2916 passed / 0 failed / 3 ignored**（lib 1 个长期 ignored + B03 `cli_test` 的 2 个长期 `#[ignore]` 校准/诊断用例，与既有基线口径一致）。两口径：目标数 188（186 文件 + lib + bins）= `test result:` 行数 188（B00 两条 + 186 文件各一条）。

三项对账：批次表与执行时实际文件集合逐项比对（执行后重新生成）⇒ **missing 0 / extra 0 / duplicate 0**（186 个文件各出现恰好一次）。

**ISS62/ISS63 见证核对输入（供 Review 核对登记处置栏「顺带覆盖」兑现）**：

- ISS62：RED = 陈旧意图（目标 2）× 目录已前进（[id, w, x] count 3）重放删掉序位 1 的 w、count 错调 2（`Shape { columns: ["id", "x"], column_count: 2 }`）；GREEN = 重放不改写、不降列数：目录 [id, w, x] count 3、行 [id, id×10, NULL] × 30、integrity clean。
- ISS63：RED = 陈旧意图 × 整表 DROP（经 checkpoint WalFsync 故障到达「脏页已刷、WAL 未截断」前置态）⇒ `Database::open` Err `RedoFailed: publish committed column narrowing of table 't': table not found: t`；GREEN = 收敛门在 `get_table` 之前返回：开库成功、t 不存在、对照表完好、integrity clean。

**change 结构自检输入（供 Plan Review）**：tasks.md T1–T6 与两 Iteration 实际完成一致（T1/T2 = Iteration 000 accepted `0be2469`；T3–T6 = 本 Cycle）；design D1–D6 与已实现行为一致（D4 step 5 按 Plan Context 方案选择 3 的记录替代执行——活布局一律从收敛列定义推导；D5 干净态判定的分量简化记为遗留 Minor ①）；`iterations/000-initial/`、`iterations/001-drop-republish-idempotency/000-initial.md` 文件齐全，Iteration 000 Review Result `accepted`，本 Cycle Act Response `reported`、Plan Review `pending`。

Persisted Evidence：Mode none（无 required 项；全部验证可低成本重跑，未创建 evidence 目录）。

Experience Candidates：None（W3b/W2 构造方法已自文档化固化在测试注释内；M19 执行与既有 runbook 一致，无新流程；无当前 change 范围外的实质缺陷发现）。

未解决问题：None（遗留 Minor 两项见自检节，均不阻塞 Acceptance）。

## Plan Review

- Review Result: accepted

**Findings**

独立检查（完整阅读 Iteration 001 范围 diff `0be2469` → `06c6b12`、逐符号核对最终代码、核对 Act Response 声明与代码一致、沿用 Act 当次实跑验证结论）完成，既有 Acceptance 全部满足；发现均为非阻塞 Minor finding：

1. **七项 Act 偏差逐项独立核实——全部非阻塞**。
   - 偏差 1（W3b N=2 钉住）：计划授权程序内执行；落点写（第 1 次 = 连续段 `write_page_run([1..4])`、第 2 次 = 页 0 经 `flush_pages` 单页调用最后落盘）与 `flush_commit_point`（`flush_all_except(提交页)` → `flush_pages(提交页)`）及页号刷盘序事实一致；N=1 自愈 / N=3 跨会话驻留触发的边界探针记录完整且与布防静态表语义自洽。计划内授权执行，非偏差。
   - 偏差 2（W2 夹具补牺牲表）：**Plan 遗漏**——计划前提「分配页写零」未区分 `allocate_page` 两路径（空闲页复用经 `write_page` 写零，`file_storage.rs` :1315-1340；新页仅 `set_len` 扩展 :1355-1371，加密新页另路）。Act 修正与代码事实精确一致，注入落点语义与计划指定位置不变，夹具锚（尾页剩余 < 64 字节 + 长 PK 名抬高副本所需）使落点确定性成立。非阻塞。
   - 偏差 3（ISS63 夹具取空表）：夹具形态选择，隔离 ISS63 自身机理（带行形态会把已删表 redo 重放的 K05 既有失败机制引入见证），理由成立且 RED/GREEN 断言形态与计划一致。非实质。
   - 偏差 4（v1 锚夹具 = 真实 DDL + 直添 0x0A）：**Plan 遗漏**——计划字面夹具（仅直添意图）下 WAL 无数据面记录，磁盘行宽与已窄目录错位是夹具残缺而非重放语义（Act 首跑实测 `row 0 got [1, 2]` 的归因经代码核对成立）。Act 修正保留 S2.8 见证语义且覆盖更完整（0x0A 解码/分类/Step 1.5 臂经真实路径执行）。非阻塞。
   - 偏差 5（slice 4 fallback 并入 slice 1）：等价实现路径。行为变更部分的先行 RED 由 T4 单元组承载（实现前实测 3 failed——跨页部分平移/双副本/有洞重跑误删现场）；fallback 双分支见证在档全绿。Cycle 级 TDD 先行测试要求满足（T4 全组 RED 基准先于 T5 实施），slice 内部顺序属非实质执行细节。
   - 偏差 6（6 处单元调用点机械补名参数）：diff 核对 removed 行无任何既有断言变更，断言内容零改动。非实质。
   - 偏差 7（会话 4 插入笔误修正）：自检发现并修复，仅影响 N=1/N=3 探针观察，不影响钉住的 N=2 RED 现场定位。非实质。
   - 误 checkout 重建事件：最终 diff 含 T3 全部接线（三构造点 `path: PathBuf` 字段、`write_page`/`write_page_run` 两消费点、run 整段失败 + 脏位交还语义），与首次实现声明一致，重建后 T3 验证重跑结论在档。
2. **Plan 遗漏（新发现，非阻塞）：Invariants 空间边界与 T5 Verification 自相矛盾**。空间边界写「测试改动限于 ddl_layout_publication_test.rs、catalog.rs 测试模块」，但同 Cycle T5 的 Verification 已要求「含 0x0A/0x0E 编解码单元」（wal_record_test 面）。Act 增补 `tests/wal_record_test.rs` 3 用例 + 既有类型门槛断言按 0x0B/0x0C/0x0D 先例移门（0x0E → 0x0F）是 Verification 映射的必要落实且已在 Act Response 申报。责任在 Plan，非 Act 偏离。
3. **Act 偏离 design D5 字面（遗留 Minor ①，非阻塞，Review 复核维持）**：`rows_are_clean_for_positional_delete` 未含「行数 == 广告列数」分量（D5 干净态定义的字面成分之一）。差异只在「序号连续但与广告列数不符」的预存损坏态 × 无名（v1）意图组合下显形（如旧二进制在 W3b 窗遗留的部分态：行 [id,w] 连续、广告 3、v1 意图重放——design 版本幸存 [id,w] == 目标 2 门过收敛，实现版按位删 w 后幸存 1 ≠ 2 门拦，w 丢失但列数不降）。非 Acceptance 项（S2.5 单元组走携名路径、S2.8 锚走干净态）；仅历史 WAL（无新写入方）；存量损坏恢复是 proposal 明确不做；行为不劣于现状（现状 v1 重放同态同样丢列且额外错调列数使目录自洽性地掩盖丢失）。Act 已如实记录，design D5 的完备性论证句（「其余一切状态……落『只规范化』臂后由收敛门兜底」）相对实现有一处过强，以本 Finding 为权威记录（Plan Context 冻结不改写）。
4. **三项重点核实面结论（派发指令指定）**：
   - **(a) ISS61 登记面覆盖——确认**。机制面（「列数相等判据对『改写已发生、列数未下调』盲」+「改写本体非幂等」）由 D2 幂等化 + D4 收敛门直接关闭（代码核对：删除目标 = 序号 ∧ 名匹配；同名去重保最小序号；规范连续化；收敛门判数取改写返回值且置于约束节/列数/布局/`get_table` 之前）；真实 IO 可达面 W3b/W2 各有确定性 RED→GREEN（RED 形态与登记后果逐字对应：W3b 删错列 `Shape { columns: ["id"], column_count: 2 }`、W2 `1 unique roots but 0 qualifying UNIQUE columns` 整库拒开）；W1 的重入状态面由部分态单元组承载（双副本/有洞/跨页部分平移重跑收敛同一终态，与通道 A 重跑同代码路径）；登记 U1「全链条未运行实证」由本 Cycle RED 观测补实；U2（checkpoint 九步窗）维持 proposal 明确不做，边界未被扩大（WalFsync 夹具仅作测试工具）。
   - **(b) ISS62/ISS63 顺带覆盖见证——真实兑现**。ISS62：RED（陈旧意图重放删 w 错调 `Shape { columns: ["id", "x"], column_count: 2 }`）与 GREEN（[id, w, x] count 3、行 [id, id×10, NULL] × 30、integrity clean）与条目缺陷形态/触发序逐点一致；ISS63：RED（`Database::open` Err `RedoFailed: publish committed column narrowing of table 't': table not found`——失败点 `get_table`，与登记「空转无早退点、失败点确在 get_table」的核实一致）与 GREEN（收敛门在 `get_table` 之前返回：开库成功、t 不存在、对照表完好、integrity clean）与条目机理一致。两用例即为条目处置栏「待实施验证」的兑现见证；两处登记面更新（open → fixed）归 docs-maintainer。ISS63 前置态收窄（普通 DROP TABLE 无语句边界刷盘 ⇒ 可达形态 = checkpoint WalFsync 窗）按计划 Risks 预记录执行，属调查补证而非需求变化。
   - **(c) 正常路径字节承诺——成立**。代码核对：干净态单次发布的删除集（v@1 单行）与旧 `delete_from_chain` 页内操作同形（collect lids → `modify_page` → `delete_slot_by_logical_id`，:1083-1143）；改写集（w@2→@1）页内 add 新副本 + delete 旧副本、页内按（新序号, logical_id）升序与旧 Pass 2 同序同排；序号已符合目标的行跳过写（干净态被删列之前各行不触页，与旧行为一致）⇒ 触页集合与页内字节序与旧实现一致。0x0A 编码/解码臂零改动（diff 核实仅增 V2 臂）+ 既有 0x0A 四用例零改动全绿；v1 锚 GREEN 保持。受影响回归集与全量分批（Act 当次实跑，合计 2916 passed / 0 failed / 3 ignored，对账 missing/extra/duplicate = 0）佐证正常路径终态与既有回归面无差异。
5. **表面检查（Gate 3 遗留面）**：无死代码、无调试残留（Act 申报诊断期 eprintln 插桩已撤除，diff 无残留）、注释命名与文件内先例一致（`converged_meta` 镜像 `narrowed_meta` 形态、注入模块注释沿 `free_page_rebuild`/`add_column_count_flush_window` 先例纪律）。收敛门「掩盖不该跳过的发布」关注点（design 风险段）复核：门仅以改写返回幸存数 ≠ 目标触发，正常发布路径幸存数恒等于目标（删恰一目标行）；`apply_column_drop` 安装路径不经该门（语句自身新鲜 DDL、目录干净、结构未变）——非阻塞。
6. **Issue 候选：None**。Act 自检两项（K05 redo 对已删表已提交记录拒开、`allocate_page` 新页路径不写零）经代码核对均为文档化设计行为，非缺陷；Finding 3 的 v1 残余在 change 产物内已有权威记录且属存量损坏边界，不另立条目。

**Evidence**

- 独立阅读 diff（`0be2469` → `06c6b12`，Iteration 001 代码范围 `049228c` → `06c6b12`）：11 文件 1650+/102-，与 Invariants 空间边界的差异仅 Finding 2 所述 wal_record_test（Plan 自身 Verification 所要求）；executor 面零改动经 diff 核实。关键符号独立核对：`src/storage/data_page_write_failpoint.rs` 全文（静态表/布防/消费/自清除/无运行身份/4 单元形态）；`src/storage/file_storage.rs`（三构造点 path 字段、两消费点位于既有 `consume_io_failpoint` 旁、run 整段失败、`allocate_page` 两路径）；`src/storage/catalog.rs`（`rewrite_column_rows_drop` 幂等化全文、`rows_are_clean_for_positional_delete`、旧 `delete_from_chain` 对照、改写单元组 4 + fallback 双分支 2 用例）；`src/storage/data/table_manager.rs`（`converged_meta`、`publish_column_narrowing` D4 六步序、`apply_column_drop` 按名入口结构未变、`alter_drop_column` V2 写入、`CommittedNarrowing.dropped_column` 与两通道穿线）；`src/wal/record.rs`（0x0E 枚举/TryFrom/变体/编解码/Display/tx_id 臂，0x0A 臂零改动）；`src/wal/recovery.rs`（V2 显式收集臂不依赖 `_ => {}` 兜底、Step 1.5 双变体、失败面零改动）；`src/wal/reader.rs` :63 值域注释；五组集成用例与夹具锚。
- 验证结论沿用 Act Response（当次实跑、串行 `--test-threads=1`，最终代码状态即结论基线）：T3（模块 4 passed、`--lib` 585、drop_persistence 11）；T4 RED 基准（W3b/W2/ISS62/ISS63 RED 现场与单元组 1 passed/3 failed、N=2 与填页 87 钉住记录）；T5 GREEN（单元组 47、V2 编解码 7、publication 18、受影响回归集 14 目标全 0 failed，含 `--lib` 591/0/1）；T6 全量分批 17 批逐批 exit 0、合计 2916/0/3、三项对账 0/0/0。数字对账自洽（lib 581→591 = +4 注入 +4 改写 +2 fallback；wal_record 18→21 = +3；publication 13→18 = +5）。核对公共规则 › 验证 定向审计触发条件：结论与代码/diff 无矛盾、被覆盖代码在结论产生后未变化（HEAD `06c6b12` 即结论基线，工作区干净）、无可疑输出——均不成立，未重复运行。
- ISS61 登记面对照：主仓库 `.agents/issues/ISS61-apply-column-drop-republish-non-idempotent-rewrite.md`（缺陷面 W3b/W1/W2、后果形态、U1/U2）逐点核对见 Finding 4(a)。ISS62/ISS63 条目（`ISS62-stale-narrowing-intent-vs-later-ddl-replay-corrupts-catalog.md`、`ISS63-stale-narrowing-intent-vs-dropped-table-reopen-fails.md`）缺陷形态与两用例 RED/GREEN 逐点对照见 Finding 4(b)。

**Follow-up Decision**

接受（accepted）。既有 Acceptance（S2.1–S2.9、R3 注入纪律与确定性复现、T6 收尾分级验证）全部满足：核心机制（D2 幂等改写、D4 决策序与收敛门、D3 V2 穿线、D5 fallback、D6 注入点）经独立代码核对与 Act 当次实跑佐证；Act 报告的七项偏差、自检两项与误 checkout 事件逐项独立核实，全部非阻塞；两项 Plan 遗漏（Finding 2/3 的前提部分）与一处 D5 字面偏离（Finding 3）已在本 Review 记录权威结论，无当前 Cycle 修复项，无 rework/replan 事由。本 Iteration 为 change 最后一个 Iteration，无后继展开项。

**Next Cycle**

None

**Next Iteration**

None
