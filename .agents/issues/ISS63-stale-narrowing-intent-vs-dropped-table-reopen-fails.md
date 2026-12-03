# 陈旧窄化意图 × 整表已 DROP × 崩溃重开——重开 Step 1.5 对已消失表发布窄化，TableNotFound→RedoFailed 使库拒绝打开（机制 Confirmed：代码序推演；爆发未实证）

- Status: closed
- Filed: 2026-12-03
- Source: fix-batch change 规划阶段 Issue 候选（调查新发现，候选载体：change 分支 design.md D4 收敛门顺带效果句明示「或表已被整表 DROP」形态；立项提交 15672ba；与 ISS62 同批同机制姊妹候选）+ 登记时代码序逐点核对（master `e3180f7`）；登记依据用户裁定（2026-12-03）原话：「可以合做一个change然后规划解决掉吧」（批准 ISS60/ISS61 合入 fix-batch change 解决；本条为该 change 规划期连带新发现，经 autopilot 按状态路由派发登记）
- Environment: Linux x86_64（WSL2）。证据代码 revision：master `e3180f7`（登记时 HEAD；产品代码自 ISS60/ISS61 登记基点 `b51d6b9` 起未变化——`git diff b51d6b9 HEAD -- src/ tests/` 为空，登记时复核）

## 缺陷描述

预期：窄化意图的目标表已被整表 `DROP TABLE` 后，重开重放应把陈旧意图视为失效（目标已消失，无可发布对象），不得阻断库打开。

实际（代码序推演，各步指针经登记核对）：重开 Step 1.5 对已提交意图逐条重发（`src/wal/recovery.rs:938-978`）⇒ `publish_column_narrowing`（`src/storage/data/table_manager.rs::publish_column_narrowing`，:2091）对已消失表：判据读取 `catalog_column_count` 得 `None`（该函数对无目录行返回 None，table_manager.rs:2147-2153）⇒ `None != Some(意图目标列数)`，列数相等门通过 ⇒ `rewrite_column_rows_drop`（catalog.rs:2207）谓词无匹配行空转成功 ⇒ `publish_narrowed_table_row`（catalog.rs:491）经 `update_field_in_chain`（catalog.rs:1166）无匹配行静默无页可写返回成功 ⇒ 走到活布局切换 `get_table`（table_manager.rs:2123）⇒ tables map 无该表 ⇒ `StorageError::TableNotFound`（table_manager.rs:1339-1344）⇒ Step 1.5 `map_err` 为 `WalError::RedoFailed`（recovery.rs:973-976）⇒ `?` 上抛 ⇒ recover 失败 ⇒ 库拒绝打开。门通过后各中间步骤均无早退错误点，失败点确在 `get_table`（空转序为登记时代码核实）。

触发序：`ALTER TABLE … DROP COLUMN` 发布成功 → 无 checkpoint（意图记录存活）→ `DROP TABLE` 整表删除（其目录变更已持久化）→ 进程异常终止 → reopen。

实证边界（如实）：机制 Confirmed——代码序推演 + 「空转无早退点、失败点在 get_table」的代码事实核对（登记时逐点复核上列指针）；爆发未实证——未运行、未复现。

谱系与差异（不重复 ISS61 正文）：与 ISS61（`.agents/issues/ISS61-apply-column-drop-republish-non-idempotent-rewrite.md`）同属窄化发布机制（ms34/ms37 引入、发布判据单一「目录列数相等」）；触发窗口与 ISS62 同类——发布成功后陈旧意图经 WAL 存活跨重启重放，区别于 ISS61 的失败窗口重跑，未被 ISS61 的 W0–W7 覆盖。与姊妹条目 ISS62（`.agents/issues/ISS62-stale-narrowing-intent-vs-later-ddl-replay-corrupts-catalog.md`）的差异在后果形态：ISS62 目标表仍在、目录被改坏（静默数据损坏）；本条目标表已消失、无页被改（改写与列数步骤对该表均为空转），后果是重开失败（可用性故障、用户可见）。两候选同机制不同后果，分别登记。

## 影响

当前：None——未爆发故障。潜在（Inferred）：崩溃前存在「DROP COLUMN 发布成功 → 同表 `DROP TABLE` → 无 checkpoint」序时，下一次重开失败；且失败自锁——意图记录只在 checkpoint 截断时消失，而截断以库成功打开后的 checkpoint 为前提，每次重开重复同一失败（是否存在失败态下的其他清除路径未核实）。库不可打开属可用性中断，用户可见（区别于 ISS62 的静默损坏）；本形态不改坏任何数据页，修复依赖人工介入（WAL 处理或备份恢复）。严重级别：高影响 × 用户可见，概率低（Inferred，依据多要素交叠）。

## 事件记录

None。缺陷为 fix-batch change 规划阶段代码序推演发现（ms34/ms37 既有机制欠账，非新引入），未爆发故障。

## 处置

已由 fix-batch change Iteration 001 D4 收敛门顺带覆盖（待实施验证）。design D4 收敛门顺带效果句明示「或表已被整表 DROP」形态——收敛门（改写后幸存列行数 ≠ 意图目标列数 ⇒ 直接返回成功，不下调列数、不换活布局）在该形态下于 `get_table` 之前返回，TableNotFound 不再可达（D4 机制推演，待实施验证）；change tasks.md Iteration 001 stable result 含「陈旧意图不再改目录」。change 收尾后随 ISS60/ISS61/ISS62 一并更新本栏。

change 引用：`fix-batch-call-arg-and-drop-rewrite`（分支 `changes/fix-batch-call-arg-and-drop-rewrite`；立项提交 15672ba = proposal/design/tasks，计划提交 4b455ac = Iteration 000 Cycle 000-initial）。change 目录随收尾退出主分支——收尾合并后取回方式 `git show <merge>^2:.agents/changes/fix-batch-call-arg-and-drop-rewrite/<文件>`（第二父），分支存在期间 `git show changes/fix-batch-call-arg-and-drop-rewrite:<路径>`。

验证兑现并关闭（2026-12-03）：处置栏「待实施验证」已验证——D4 收敛门顺带覆盖见证真实兑现；见证前置态经 checkpoint WalFsync 故障夹具窗到达（调查补证：普通 DROP TABLE 目录删除无语句边界刷盘，登记时按 DDL 提交点刷盘序推演的可达性前提据此收窄为「checkpoint 窗内故障到达」，夹具窗说明按登记保留）；RED 开库失败实测 `Database::open` Err `WalError("WAL redo failed: publish committed column narrowing of table 't': table not found: t")`——失败点 `get_table`，与本条「空转无早退点、失败点确在 get_table」核实一致 → GREEN 收敛门在 `get_table` 之前返回：开库成功、t 不存在、对照表完好、integrity clean（用例 `stale_intent_over_dropped_table_does_not_block_reopen`，`tests/ddl_layout_publication_test.rs`；act `06c6b12`）；Iteration 001 Review Result accepted `d7eda31` 核实兑现。登记未确认项「全链条未运行实证」由本 RED→GREEN 补实，其余按登记保留。处置指针：fixed → fix-batch-call-arg-and-drop-rewrite。change 已收尾合回主分支（merge `86fc6d6`），change 目录退出主分支、分支已删除，全文在 merge 第二父血统——上方「`git show <merge>^2:<文件>`」取回式按实际谱系修正：第二父为收尾删除提交 `6b9cc33`，文件在其父（`86fc6d6^2^` = `d7eda31`）。Status: open → closed（2026-12-03，用户 goal 指令，autopilot 派发 experience-recorder 执行；登记与修复授权同源——原话「可以合做一个change然后规划解决掉吧」）。

## 证据

- 候选载体（change 分支）：`git show 15672ba:.agents/changes/fix-batch-call-arg-and-drop-rewrite/design.md`（D4 顺带效果句：「意图已被后续合法 DDL 取代」的状态（发布成功后再 ADD/再 DROP 另一列，**或表已被整表 DROP**）不再被陈旧意图改坏）。
- 代码指针（2026-12-03 登记，master `e3180f7`，逐点核实）：Step 1.5 发布循环与 `WalError::RedoFailed` 映射 `src/wal/recovery.rs:938-978`（映射 :973-976）；判据 None 语义 `catalog_column_count`（`src/storage/data/table_manager.rs:2147-2153`，注释「None = 该表没有目录行」）；空转无早退：`rewrite_column_rows_drop` 谓词过滤（`src/storage/catalog.rs:2207`）、`update_field_in_chain` 无匹配返回 None 页（`src/storage/catalog.rs:1166`）；失败点 `get_table` → `StorageError::TableNotFound`（`src/storage/data/table_manager.rs:1339-1344`，调用点 :2123）。
- 姊妹条目与谱系：`.agents/issues/ISS62-stale-narrowing-intent-vs-later-ddl-replay-corrupts-catalog.md`（同机制不同后果）；`.agents/issues/ISS61-apply-column-drop-republish-non-idempotent-rewrite.md`（同机制不同触发窗口）。
- 交叉核对：`.agents/issues/` 现行条目 grep `narrow|recovery|drop.column|重开|重放|RedoFailed|TableNotFound` 仅命中 ISS61（谱系条目自身），无同主题在册条目，无重复登记。
- 未确认项（unconfirmed）：全链条未运行实证——触发序与「失败自锁」均为代码序推演；触发前置「整表删除已持久化（目录页已刷盘）而窄化意图记录仍在 WAL」的组合可达性按 DDL 提交点刷盘序推演，登记时未逐一实测 DROP TABLE 的刷盘点；确定性复现待 fix-batch change Iteration 001 实施后按 D4 形态补验。
