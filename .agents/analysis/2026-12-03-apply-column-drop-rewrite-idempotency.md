# apply_column_drop 安装块中途失败后 checkpoint 重跑非幂等 rewrite_column_rows_drop 的目录损坏风险

> 采集日期: 2026-12-03
> Captured revision: b51d6b9（master，MS63 合入后）
> See also: [future-work-priority-and-dependencies](future-work-priority-and-dependencies.md)

来源：ms63 change（`8822fbb` 第二父，Iteration 003 计划阶段报告的 Issue 候选 2，原文见 `git show 8822fbb^2^:.agents/changes/ms63-declarative-check-constraint/iterations/003-render-drop-closeout/000-initial.md` :158/:257）。报告方声明其为 ms34/ms37 既有机制、非 MS63 引入、「失败原子性与重试真实可达性未实测」。本文完成该独立调查。

## 目标与范围

微观调查一个失败面：`apply_column_drop` 的目录安装块（提交点之后）中途失败 → `keep_narrowing` 保留登记 → 后续 checkpoint / 重开重放重跑非幂等的 `rewrite_column_rows_drop` → 目录列定义损坏。回答七组问题：机制还原、失败面枚举、可达性判定、后果评估、既有防线与测试、实质缺陷判定与处置选项、与既有 Issue/change 产物的交叉核对。只读调查，未修改产品代码；未新增测试代码。

## 已确认事实、推断与未确认项

### 事实（代码位置均在 b51d6b9）

**F1 机制还原——两条重跑通道共用一个入口。**

- 数据面改写（`alter_drop_column`）逐行 DELETE/INSERT 经隐式事务提交，改写成功后、提交前写 WAL 意图记录 `ColumnNarrowing`（0x0A，MS63 D13 起载荷尾段可携带存活 CHECK 清单）：`src/storage/data/table_manager.rs:1947-1972`。
- 提交后执行器同步登记（`register_committed_narrowing`，`src/executor/alter_table.rs:200-202` → `table_manager.rs:2161-2173`），再调 `apply_column_drop`（`alter_table.rs:214-217` → `table_manager.rs:2004-2071`）。
- `apply_column_drop` 安装块：幂等判据 = 目录广告列数（`:2005-2012`）→ `rewrite_column_rows_drop`（`:2014-2022`）→（清单变化时）`update_table_checks`（`:2027-2047`）→ `publish_narrowed_table_row`（列数下调 + 二级列号平移 + 列数页刷盘，`:2048-2060`）→ 捕获布局换入 `tables`（`:2061-2064`）→ 清令牌 + 撤登记（`:2068-2069`）。**任一目录步骤失败 ⇒ `keep_narrowing()` + `return Ok(())`——语句仍返回成功，登记保留**（`:2009/:2020/:2038/:2044/:2058`）。
- 重跑通道 A（进程内）：checkpoint / backup 在截断 WAL 前调 `publish_committed_narrowings`（`src/database.rs:1597/:1685` → `table_manager.rs:2187-2208`），逐条经 `publish_column_narrowing` 发布，成功才 `forget`。
- 重跑通道 B（重开）：WAL 重放 Step 1.5 在重放之前按提交过滤意图记录并调同一 `publish_column_narrowing`（`src/wal/recovery.rs:839/:859-861/:938-978`）。
- `publish_column_narrowing`（`table_manager.rs:2091-2133`）的幂等判据同样是目录列数（`:2099-2103`）：相等 ⇒ 直接返回不改页；不等 ⇒ 重跑「改写列行 → 约束节更新 → 下调列数 → 换活布局」。

**F2 「第二次执行会删错行」自述注释的位置与语义。** 原文在 `src/storage/data/table_manager.rs:2076-2079`（`publish_column_narrowing` 的文档注释）：「判据必须在改写列行**之前**——`rewrite_column_rows_drop` **非幂等**（第二次执行会删错行），幂等性由**本调用方**保证，不改它本身」。catalog.rs 侧对应语义注释在 `src/storage/catalog.rs:560-562`（`remove_column_row_at` 复用其删行语义的说明）。该非幂等性的 ms37 设计依据见归档 change `2026-10-25-ms37-defect-ledger-closure` 的 `design.md` 与 Iteration 006 计划（`git show eddffdc:openspec/changes/archive/2026-10-25-ms37-defect-ledger-closure/...`）：判据用 `__tables` 行 `column_count` 且必须在改写之前判定（Iteration 006 :90/:120），A22 主张「重复发布得到相同结果」，`rewrite_column_rows_drop` 本体被显式冻结（「幂等性由调用方保证，不改它本身」）。

**F3 `rewrite_column_rows_drop` 本体（`catalog.rs:2207-2300`）逐页写、无日志、无补偿。**

- Pass 1：`delete_from_chain` 删除（表名，removed_index）匹配的列行（`:2210-2220`）。
- Pass 2：沿链逐页，收集该表 `column_index > removed_index` 的行，**同页内先 add 全部新副本再 delete 旧副本**（字节等长替换，`:2264-2284`）；页内 add 中途失败（`add_slot` 页满）⇒ 错误返回时**已 add 的新副本留在页上、旧副本未删**（`:2269-2277` 的早退序）⇒ 同页出现重复序号。跨页则按链序逐页平移，中途失败 ⇒ 前面页已平移、后面页未平移。
- 全程只改缓冲池页，无 WAL 记录（WAL 记录类型全集 `src/wal/record.rs:60-77` 无 catalog 类）、无 undo/补偿。目录持久化完全依赖后续刷盘。

**F4 目录刷盘序与失败残留。** `publish_narrowed_table_row`（`catalog.rs:491-527`）与 `update_table_column_count_ddl`（`:464-485`）经 `flush_commit_point`（`:303-308`）落盘：先 `flush_all_except(提交页)`——把**池内所有脏页（含 Pass 2 已平移的列行页）**按页号升序写出（`src/storage/buffer_pool.rs:321-337`、`flush_claimed` 升序切段 `:345-374`），失败时从失败段起交还脏位（`:368-370`）；提交页（表行列数所在页，页号 0）最后刷（`flush_pages :297-316`，失败交还脏位）。关键点：`publish_narrowed_table_row` 的 `update_field_in_chain` **先在池内**把表行列数改为新值、再刷盘（`:498-524`）——刷盘失败时**池内列数已是新值**。`update_table_checks`（`:824-845`）非刷盘；清单节变长走 append+delete 两步非原子路径（`update_field_in_chain` `:1245-1253`，中途失败留双副本，`scan_tables` 按 `collapse_newest_same_name` 折叠保留最新 logical_id 副本，`:340-345`）。

**F5 重跑门读取的是池内脏状态。** `catalog_column_count` → `scan_tables` → `scan_chain` 经缓冲池读页（`catalog.rs:340-345`、`table_manager.rs:2147-2153`）⇒ 进程内重跑的门看到的是**池内**（含失败残留）的列数，不是磁盘值。`open_or_init` 重开时 `cols.truncate(count)` 只防「列行多于广告数」，列行少于广告数时按剩余列行构建布局（`table_manager.rs:951-962`）；`unique_roots` 数与合格 UNIQUE 列数不符时**开库直接失败**（`:991-1009`）。

**F6 失败注入点语义。** `IoFailPoint::{DataWrite, WalFsync}` 一次性、自清除，armed 值在**同型下一次写入的系统调用之前**失败（`src/storage/file_storage.rs:115-136`，消费点 `:1191/:1250`）；`DataWrite` 只在数据页写入消费——池内修改、WAL 追加（`WalFsync` 独立）不消费。测试注入入口 `Database::arm_io_failure`（tests/drop_persistence_test.rs:311 用例形态）。页分配对空闲页先写零页（`file_storage.rs:1296-1316`，走 `write_page` ⇒ 消费 failpoint）。

**F7 失败窗口内的进程内读是 fail-closed。** `keep_narrowing` 保留在途窄化状态（`NarrowingState.published=true`，`table_manager.rs:157-159/:286-288`），全部读/写执行器路径经 `ensure_readable` 点名拒绝该表（executor/scan.rs:107、update.rs:156、upsert.rs:404 等 11 处），直到发布成功清除。发布成功换入的活布局取自捕获/重推导的布局（列定义正确），与目录行内容无关。

**F8 既有 Issue 台账无同域现行条目。** `.agents/issues/` 现行 17 条（ISS44–ISS59）均与 narrow/rewrite 无关（grep `narrow|rewrite|幂等|drop` 无命中）。最近的同机制缺陷是 **ISS28**（「失败的 DDL 语句其目录面变更在后续刷盘落地」，`git show eddffdc:.agents/issues/ISS28-failed-ddl-catalog-change-flushes-later.md`）：2026-10-26 经 ms37 Iteration 006（DDL 提交点统一模型）关闭，处置方向 = **修订既有域**——承认窄化 DDL 的目录发布是提交之后的幂等步骤（ms37 design.md :310 对 `ddl-catalog-transactional` 的修订记录）。ISS28 的范围是「失败语句的目录变更经后续成功刷盘**落地**」（ADD COLUMN 形态，补偿机制覆盖）；本候选的范围是「重跑**非幂等改写**把目录改错」——同一提交点机制的另一失败面，**未被 ISS28 的处置覆盖**。ISS25（崩溃-重开按位置错读）同日关闭，其窗口是「apply 从未执行」，重放从干净状态单次改写，安全。

### 推断（标注依据）

**I1 重跑损坏的确切形态（推断，由 F3+F4 代码序直接推出，未运行实证）。** 以 `t(id INT PK, v INT, w INT)`、`DROP COLUMN v`（removed_index=1）为例，目录列行 id(0)/v(1)/w(2)、count=3：

- 第一次改写完成（列行 id(0)/w(1)）而列数仍广告 3 ⇒ 重跑：Pass 1 删除「ordinal=1」的行——此刻该行是 **w 的定义**（已被平移到 1）⇒ 删错行；Pass 2 平移 ordinal>1（无）；发布把 count 下调到 2。最终目录：count=2、列行仅 [id(0)]。
- Pass 2 跨页部分平移后重跑：删错行 + 剩余行**再次平移**，列行序号相对数据面错位两格。
- 页内 `add_slot` 中途失败残留（同页双副本）后重跑：Pass 1 按 ordinal 匹配会**同时删掉**旧未平移行与已平移到同序号的新行（`delete_from_chain` 删除全部匹配）。

**I2 后果为「重开时炸弹」（推断，依据 F5/F7）。** 失败窗口内：该表读被拒（fail-closed，可观察）；进程内重跑成功后目录已损坏但活布局正确 ⇒ 进程内查询**依然正确**；损坏在**下一次重开**才显形：`open_or_init` 按损坏目录构建布局 ⇒ 被删错的列名 42703（Column not found）、其后各列按位错读（上一列的值呈现在下一列名下）、写入静默落到错误逻辑列；行宽（数据面 n-1 值）与布局（n-2 列）不符的解码行为未确认。被删错列恰为 INTEGER UNIQUE（非 PK）时，`unique_roots` 计数失配 ⇒ **整库拒绝打开**（F5，`table_manager.rs:1002-1009`）。

**I3 `check_integrity` 对该损坏盲（推断，依据 integrity.rs:87-159 的检查面）。** 其目录检查仅 = `scan_tables`/`scan_columns` 可反序列化（:103-121）+ 逐表数据链/索引树；损坏后的目录行完全良构 ⇒ 无 error 级发现。唯一可能暴露点是重开时 F5 的 unique_roots 失配（那发生在 `open_or_init`，早于任何 integrity 检查）。

### 未确认项

**U1 全链条未运行实证。** 各失败窗口的确定性复现需要超出既有测试夹具的注入能力，本次按只读授权未新增测试代码，全部结论来自代码序推演（见「可达性判定」）。特别地，I1 的删错行、I2 的 42703/错位读、行宽失配的具体解码行为（报错 vs 静默截断）均未实测。

**U2 checkpoint 九步内部「刷脏页成功后 WAL 截断前再失败」的窗口**（截断已发生而列数页未持久 → 意图已随截断丢失的 ISS25 形变体）属相邻失败面，本次未深查，边界外记录。

## 调用链与数据流

```
ALTER TABLE t DROP COLUMN v
  └ executor/alter_table.rs:155-237
      alter_drop_column（数据面改写 + WAL 意图，tx 内）
      commit（仅 WAL 组提交，不刷数据页——src/transaction/manager.rs:110-146）
      register_committed_narrowing（同步登记）
      apply_column_drop（提交点安装块）
          ├ catalog_column_count ──Err──→ keep_narrowing, Ok   [良性:未触页]
          ├ rewrite_column_rows_drop ──Err──→ keep_narrowing, Ok   [W1:池内部分平移]
          ├ update_table_checks ──Err──→ keep_narrowing, Ok       [W2:池内已平移,列数旧]
          ├ publish_narrowed_table_row ──Err──→ keep_narrowing, Ok
          │     [刷盘前失败=W3a:池内已平移+池内列数已新 → 自愈]
          │     [刷盘中失败=W3b:部分页已落盘,列数页未落盘]
          └ 成功 → 换布局 → 清令牌 → 撤登记
重跑通道 A: checkpoint/backup（database.rs:1597/:1685）
  └ publish_committed_narrowings → publish_column_narrowing
      门 = 目录列数（读池内脏状态）: 相等→早退（自愈）；不等→重跑非幂等改写   [损坏点]
重跑通道 B: 崩溃 → reopen → WAL Step 1.5（recovery.rs:938-978）
  └ publish_column_narrowing 门读磁盘状态   [W3b 崩溃后在此重跑 → 磁盘目录损坏]
```

## 边界与失败路径（失败面枚举 + 可达性判定）

按安装块步骤逐一枚举失败残留与重跑结局（状态记法：池内/磁盘 × 列行平移程度 × 广告列数）：

| # | 失败点 | 真实 IO 可达性 | failpoint 可达性 | 重跑门读数 | 重跑结局 |
|---|---|---|---|---|---|
| 0 | `catalog_column_count` 读失败 | 页读 IO 错 | 无读 failpoint | 未触页 | 干净重装，安全 |
| 1 | 改写 Pass 1 中途 | 链页读错 / 驱逐写错 | 仅池满驱逐时 | 列数旧 | Pass1 未删目标行 ⇒ 重跑删对行，**自愈** |
| 2 | 改写 Pass 2 跨页中途（W1） | 同上，窄 | 同上（需 >100 页池压，容量硬编码 `database.rs:801`） | 列数旧 | **删错行 + 二次平移** |
| 3 | 改写页内 add_slot 失败 | 页满（非 IO） | 同上 | 列数旧 | 删除全部同序号匹配行（双副本齐删） |
| 4 | `update_table_checks` 失败（W2） | append 路径分配页写零失败 / 驱逐写错 | **可**：CHECK 表 + 表行加长 + 空闲页分配消费 armed failpoint | 列数旧 | **删错行** |
| 5 | `publish_narrowed_table_row` 刷盘前失败（W3a） | 表行页读错/驱逐错 | 窄 | 列数**已新**（池内） | 早退，刷盘后自愈 |
| 6 | 刷盘中途失败（W3b） | **ENOSPC/EIO 真实可达**：升序刷页，列行页（页号 1）先于数据页落盘，其后某页写失败 ⇒ 平移列行已在磁盘、列数页（页号 0，排除集）未刷 | **不可**：armed 一次性在**第一次写**（页号最小的目录页）前失败 ⇒ 目录全未落盘 ⇒ 崩溃重开从干净状态单次改写，安全 | 进程存活：池内已新 ⇒ 自愈；**崩溃**：磁盘旧 ⇒ Step 1.5 重跑 ⇒ **磁盘目录损坏** |
| 7 | `update_table_checks` 双副本残留（append 成功 delete 失败） | delete 步驱逐/读错 | 窄 | 列数旧（折叠保留最新副本不改列数） | **删错行** |

**可达性总结（回答任务问题 3）：**

- 真实触发通道存在且物理自洽，集中在三类：(a) W3b——安装块刷盘中途 IO 失败（磁盘满是经典成因）后进程死亡（掉电/被杀），重开重放重跑；(b) W1——改写中段的驱逐写/链页读失败后进程存活，checkpoint 重跑；(c) W2——CHECK 表约束节更新的分配页写零失败后 checkpoint 重跑。均为「真实 IO 错误 + 恰好落在窄窗口」，概率低但非测试专属；不依赖任何测试夹具。
- **登记的再消费时机**：下一次 checkpoint（显式 `CHECKPOINT`、自动阈值、`close()`）、`backup_to`、或进程死亡后的重开 Step 1.5。发布成功才撤登记；发布失败时 checkpoint 在截断 WAL 前返回错误（`database.rs:1597` 的 `?`），意图不丢。
- **重开路径不修复半改写状态**：`rebuild_free_page_set` 只读收集链页（读失败整体放弃，`catalog.rs:375-403`）；`open_or_init` 只按目录构建；唯一的「修复性」重写就是 Step 1.5 的重跑本身——而它正是损坏执行者。
- **既有 failpoint 无法确定性复现损坏**（这是「未实证」的原因，非「不可达」的证据）：一次性 `DataWrite` 在第一次写前失败，恰好保护了 W3b 所需的「先落盘后失败」序（目录页号 0/1 最小、最先写）；W1 需 >100 页池压下驱逐命中脏页的 LRU 细节；W2 需表行加长 + 表链尾页满 + 空闲页分配三条件叠加。三者都需新增测试代码才能确定性构造，超出本次授权。

## 判定

**构成实质缺陷**（› 公共规则 Plan 调查定义：影响行为、错误语义、状态所有权、Acceptance 全部命中）：

- **行为/错误语义**：单条已提交且用户看到成功的 DDL，在特定 IO 失败序列后于重开时把表砖化（42703/错位读），错误发生在失败语句之后的无辜重开点，用户不可见不可防。
- **状态所有权**：目录列行是列定义的唯一权威（重开布局唯一来源），其改写无日志无补偿且非幂等，唯一防线（列数门）对「改写已发生、列数未下调」的状态盲——门的判据与被防护的失败面错位。
- **Acceptance**：ms37 A22「重复发布得到相同结果」在部分发布状态下不成立；SNAPSHOT「DDL 目录事务化：……被放弃或失败的 DDL 不留目录面变更」的表述与「发布失败后登记驱动的重发布」并存张力（ms37 已把该域修订为「提交后的幂等步骤」方向，本缺陷是该修订依赖的幂等性承诺在失败窗口漏底）。
- **严重级别**：中低概率 × 高影响 × 静默——概率受窄窗口与多重巧合限制；影响含整库拒绝打开（UNIQUE 列形态）与静默数据错位；`check_integrity` 盲、无恢复路径（删错的列名永久丢失，目录损坏后无任何机制可还原正确列定义——只能从 dump/备份重建）。fail-closed 读拒绝（F7）显著缩小了进程内暴露面，是现行设计最重要的既有防线。

**最小复现路径（需新增测试代码方能确定性构造，未实证）**：W3b 形态——建 CHECK 表多行 → armed `DataWrite` 前置于一个**在列行页落盘之后**才失败的注入点（现有点不支持，需多写计数注入）→ `DROP COLUMN` 语句成功返回 → 进程崩溃（drop 句柄不 close）→ reopen → Step 1.5 重跑 → close → 再 reopen → 断言 42703/错位读。W2 形态——CHECK 表 + 预填满 `__tables` 链尾页 + armed `DataWrite` → DROP → 语句成功（失败落在约束节分配页写零）→ `checkpoint` → reopen 断言目录列行缺失。

## 测试、验证入口与影响面

**既有防线覆盖（均为已读代码确认，未运行）：**

- `tests/ddl_catalog_transactional_test.rs::failed_drop_column_leaves_catalog_unchanged`（:237）只测改写**前**守卫拒绝（PK/末列/二级索引引用）；`completed_drop_column_aligns_catalog_and_rows`（:296）测成功路径 + integrity clean。安装块中途失败无覆盖。
- `tests/ddl_layout_publication_test.rs`：恢复通道用例（:293/:322/:417/:446）全部走「停窗放弃/崩溃 ⇒ apply 从未执行 ⇒ 从干净状态单次改写」；failpoint 用例（:494/:560）全部是 **ADD COLUMN** 提交点失败补偿。安装块失败后重跑无覆盖。
- `tests/drop_persistence_test.rs`（:301/:347）与 `tests/ddl_crash_recovery_test.rs`：checkpoint 刷盘失败/DDL 成功后崩溃的两态矩阵，不触及安装块失败窗口。
- 结论：**候选 2 的失败窗口在既有测试矩阵中零覆盖**——与 ms63 计划阶段「需独立调查」的判断一致。

**交叉核对结论（任务问题 5/7）：**

- ISS28 关闭处置（修订域语义 + ADD COLUMN 补偿）不覆盖本候选：ISS28 处理「失败语句的目录变更**落地**」（落地后目录与数据面一致），本候选是「落地**过程重跑**把目录改**错**」（目录与数据面矛盾）。ISS25/ISS22/ISS24 均已在 ms37/ms34 批次关闭，窗口不同。
- ms37 Iteration 006 设计显式冻结 `rewrite_column_rows_drop` 本体（「幂等性由调用方保证，不改它本身」），并把幂等判据刻意置于改写之前——本缺陷正是该判据在「改写已部分/全部完成而判据值未变」状态下的漏底，属 ms37 设计边界的既有欠账，非 MS63 引入（MS63 D13 插入的约束节更新步反而**扩大**了 W2 窗口：多了一个列数下调前可失败的目录步骤）。
- ms34 引入 PendingColumnDrop/apply_column_drop 时的声明「被放弃或失败的 DDL 不留目录面变更」此后已被 ms37 修订为「提交后的幂等发布」——本候选即该幂等承诺的例外面。

**处置选项（供用户裁定，按改动面/风险排序）：**

1. **改写幂等化（推荐方向）**：`rewrite_column_rows_drop` 改为按**链序**收集该表全部列行、按**被删列名**（而非序号）过滤、再按位置规范重排 ordinal（内容与目标一致的行跳过写）。任意部分中间状态（含跨页部分平移、页内双副本）下重跑收敛到同一终态；唯一不可逆点是删错行已发生之后（无补救）。改动面：catalog.rs 单函数 + 意图记录/登记需携带被删列名（`ColumnNarrowing` 载荷有 D13 可选尾段先例，或由 `scan_columns` 按序号定位在门通过后提取）。需重新审视 ms37 的「不改它本身」冻结决定。风险：改写本体是 ISS21 依赖的共享机制，需全量 DROP 回归。
2. **调用方判据补强（最小改动，覆盖 W2/完整改写后的重跑，不覆盖 W1 跨页部分平移）**：`publish_column_narrowing` 的门从「列数相等」扩为「列数相等 **或** 目录无 (表, removed_index) 匹配且无 >removed_index 未平移行」的列行状态检查。改动面：table_manager.rs 单函数。残余风险：W1/页内双副本状态无法用廉价判据识别，仍需选项 1 兜底。
3. **失败原子化（不推荐）**：改写前固定全部受影响页映像、失败回滚池内状态。等价于给目录做私有 undo log，与「目录无 WAL」的既有架构相悖，改动面与风险最大。
4. **缩小窗口的配套项（可与 1/2 组合）**：W3b 的磁盘半状态源于「列行页升序先于列数页落盘」与「失败后进程可继续存活/崩溃自由」的组合；把安装块重跑从 checkpoint 通道前移到**失败检测点**（安装块失败时立即在同一调用栈内重试一次发布，失败再 keep_narrowing）可将多数窗口收敛到单次 IO 失败半径内，但 W3b+崩溃形态仍需选项 1/2 的幂等化兜底。

若确认处置：按最小成本路径并入 fix-batch change（缺陷记录由 experience-recorder 按用户指令登记，本调查不登记 Issue）。

## 关键文件

- `src/storage/data/table_manager.rs`——apply_column_drop :2004、publish_column_narrowing :2091、publish_committed_narrowings :2187、NarrowingState/Guard :150/:245、open_or_init :929（truncate :962、unique_roots :991）
- `src/storage/catalog.rs`——rewrite_column_rows_drop :2207、publish_narrowed_table_row :491、update_table_checks :824、flush_commit_point :303、update_field_in_chain :1166、delete_from_chain :1083、scan_tables :340、页号常量 :40/:42
- `src/database.rs`——checkpoint_under_session_gate :1577（发布点 :1597）、backup_to :1632（:1685）、池容量 100 :801
- `src/wal/recovery.rs`——意图收集 :839/:859、Step 1.5 发布 :938-978
- `src/executor/alter_table.rs`——登记/暂停/安装 :200-217
- `src/storage/buffer_pool.rs`——flush_pages :297、flush_all_except :321、flush_claimed 升序切段 :345
- `src/storage/file_storage.rs`——IoFailPoint :115-136、allocate_page 写零 :1296
- 测试：`tests/ddl_catalog_transactional_test.rs`、`tests/ddl_layout_publication_test.rs`、`tests/drop_persistence_test.rs`、`tests/ddl_crash_recovery_test.rs`
- 历史：`git show eddffdc:.agents/issues/ISS28-failed-ddl-catalog-change-flushes-later.md`（关闭状态）；`git show 8822fbb^2^:.agents/changes/ms63-declarative-check-constraint/iterations/003-render-drop-closeout/000-initial.md` :158/:257（候选原文）；ms37 归档 `git show eddffdc:openspec/changes/archive/2026-10-25-ms37-defect-ledger-closure/`（design 幂等边界与 A22）
