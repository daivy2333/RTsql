# 陈旧窄化意图 × 发布后合法 DDL × 崩溃重开——重开 Step 1.5 重放被后续 DDL 取代的窄化意图，列数相等门方向盲致无辜列被删、列数错调（机制 Confirmed：代码序推演；爆发未实证）

- Status: closed
- Filed: 2026-12-03
- Source: fix-batch change 规划阶段 Issue 候选（调查新发现，候选载体：change 分支 proposal.md 场景 S2.7「现状（代码序推演）……另报 Issue 候选」与 design.md D4 收敛门顺带效果句；立项提交 15672ba）+ 登记时代码序逐点核对（master `e3180f7`）；登记依据用户裁定（2026-12-03）原话：「可以合做一个change然后规划解决掉吧」（批准 ISS60/ISS61 合入 fix-batch change 解决；本条为该 change 规划期连带新发现，经 autopilot 按状态路由派发登记）
- Environment: Linux x86_64（WSL2）。证据代码 revision：master `e3180f7`（登记时 HEAD；产品代码自 ISS60/ISS61 登记基点 `b51d6b9` 起未变化——`git diff b51d6b9 HEAD -- src/ tests/` 为空，登记时复核）

## 缺陷描述

预期：WAL 窄化意图记录（`WalRecord::ColumnNarrowing`）是「已提交待发布」的暂记——目标目录状态在意图存活期内被后续合法 DDL 取代（该窄化发布成功后再 `ADD COLUMN`，或再 `DROP` 另一列）后，陈旧意图应当失效，重开时不得再对已前进的目录执行改写与列数下调。

实际（代码序推演，各步指针经登记核对）：意图记录存活至 checkpoint 截断；窄化发布成功后未 checkpoint 即崩溃 ⇒ 重开 `recover` 收集全部已提交意图、不因位点裁剪（`src/wal/recovery.rs:839`、`:860`），Step 1.5 对每条已提交意图逐条重发（`src/wal/recovery.rs:938-978`）⇒ `publish_column_narrowing`（`src/storage/data/table_manager.rs::publish_column_narrowing`，:2091）的唯一发布判据「目录列数 == 意图目标列数」（:2098-2104）方向盲：无法区分「尚未发布（应发布）」与「已发布且被后续 DDL 取代（应跳过）」，后一形态因列数不等落「未发布」臂 ⇒ `rewrite_column_rows_drop`（`src/storage/catalog.rs::rewrite_column_rows_drop`，:2207）按陈旧 `removed_column_index` 删行+平移——把无辜列的定义删掉 ⇒ `publish_narrowed_table_row`（catalog.rs:491）把列数错调到陈旧目标值 ⇒ 目录列定义与列数损坏，与数据面矛盾。进程内登记通道无此形态（发布成功即 `forget_committed_narrowing` 撤记，table_manager.rs）；陈旧性只经 WAL 意图记录跨重启显形。

触发序：`ALTER TABLE … DROP COLUMN` 发布成功（语句内安装或前次恢复发布）→ 无 checkpoint（意图记录未随 WAL 截断消失）→ 合法 DDL 再改变列数（`ADD COLUMN` 或再 `DROP` 另一列）→ 进程异常终止 → reopen。

实证边界（如实）：机制 Confirmed——代码序推演 + 「判据单一 / 收集不裁剪 / 发布成功即撤记」的代码事实核对（登记时逐点复核上列指针）；爆发与损坏形态未实证——未运行、未复现，损坏的具体形态（删错哪一列、错调后读面表现）为 Inferred。

谱系与差异（不重复 ISS61 正文）：与 ISS61（`.agents/issues/ISS61-apply-column-drop-republish-non-idempotent-rewrite.md`）同属窄化发布机制（ms34/ms37 引入的「提交后幂等发布」域、发布判据单一「目录列数相等」）。差异在触发窗口：ISS61 是安装块失败窗口内的登记驱动重跑（改写已发生、列数未下调的部分中间态；失败面 W0–W7 以「安装块中途失败」为前提）；本条是发布成功后意图记录在 WAL 中存活、被后续合法 DDL 取代后的陈旧重放（目录处于干净态但已前进）——不需要任何存储 IO 失败，未被 ISS61 的 W0–W7 覆盖；亦非 ISS28（失败语句补偿落地，已归档）。调查方（fix-batch plan）声明为 ISS61 调查的连带新发现（S2.7「调查新发现……另报 Issue 候选」）。

## 影响

当前：None——未爆发故障。潜在（Inferred）：损坏后目录列定义与数据面错位，表现同 ISS61 影响面——被删错列名 42703（Column not found）、其后各列按位错读、写入静默落到错误逻辑列、被删错列恰为 INTEGER UNIQUE（非 PK）时 `unique_roots` 计数失配整库拒绝打开；错误发生在意图发布成功之后的无辜重开点，用户不可见不可防。触发窗口 = 意图发布成功后至下一次 checkpoint 截断之间发生后续合法 DDL、且之后进程未及 checkpoint 即异常终止；不需 IO 失败（窗口性质宽于 ISS61 的「真实 IO 错误恰落窄窗口」），但需多要素交叠。checkpoint 的触发时机策略（定时/定量/关闭时）未核实，不据此收窄或放大概率评估。严重级别：高影响 × 静默，概率中低（Inferred，依据窗口要素交叠）。

## 事件记录

None。缺陷为 fix-batch change 规划阶段代码序推演发现（ms34/ms37 既有机制欠账，非新引入），未爆发故障。

## 处置

已由 fix-batch change Iteration 001 D4 收敛门顺带覆盖（待实施验证）。design D4 决策序第 3 步收敛门（改写后幸存列行数 ≠ 意图目标列数 ⇒ 不下调列数、不换活布局、不动约束节，直接返回成功）的顺带效果声称使「意图已被后续合法 DDL 取代」的状态（发布成功后再 ADD/再 DROP 另一列）不再被陈旧意图改坏；场景 S2.7（防呆）承载该行为的 RED→GREEN 见证，change tasks.md Iteration 001 stable result 含「陈旧意图不再改目录」。change 收尾后随 ISS60/ISS61 一并更新本栏。

change 引用：`fix-batch-call-arg-and-drop-rewrite`（分支 `changes/fix-batch-call-arg-and-drop-rewrite`；立项提交 15672ba = proposal/design/tasks，计划提交 4b455ac = Iteration 000 Cycle 000-initial）。change 目录随收尾退出主分支——收尾合并后取回方式 `git show <merge>^2:.agents/changes/fix-batch-call-arg-and-drop-rewrite/<文件>`（第二父），分支存在期间 `git show changes/fix-batch-call-arg-and-drop-rewrite:<路径>`。

验证兑现并关闭（2026-12-03）：处置栏「待实施验证」已验证——D4 收敛门顺带覆盖见证真实兑现：RED 陈旧意图（目标 2）× 目录已前进（[id, w, x] count 3）重放删掉序位 1 的 w、count 错调 2（实测 `Shape { columns: ["id", "x"], column_count: 2 }`）→ GREEN 重放不改写、不降列数，目录保持 [id, w, x] count 3、integrity clean（用例 `stale_intent_after_catalog_advance_keeps_published_columns`，`tests/ddl_layout_publication_test.rs`；act `06c6b12`）；Iteration 001 Review Result accepted `d7eda31` 核实 RED/GREEN 与本条缺陷形态、触发序逐点一致。登记未确认项「全链条未运行实证」由本 RED→GREEN 补实。处置指针：fixed → fix-batch-call-arg-and-drop-rewrite。change 已收尾合回主分支（merge `86fc6d6`），change 目录退出主分支、分支已删除，全文在 merge 第二父血统——上方「`git show <merge>^2:<文件>`」取回式按实际谱系修正：第二父为收尾删除提交 `6b9cc33`，文件在其父（`86fc6d6^2^` = `d7eda31`）。Status: open → closed（2026-12-03，用户 goal 指令，autopilot 派发 experience-recorder 执行；登记与修复授权同源——原话「可以合做一个change然后规划解决掉吧」）。

## 证据

- 候选载体（change 分支）：`git show 15672ba:.agents/changes/fix-batch-call-arg-and-drop-rewrite/proposal.md`（场景 S2.7）与同 commit `design.md`（D4 收敛门顺带效果句）；`git show 4b455ac:.agents/changes/fix-batch-call-arg-and-drop-rewrite/tasks.md`（Iteration 001 stable result「陈旧意图不再改目录」）。
- 代码指针（2026-12-03 登记，master `e3180f7`，逐点核实）：意图收集不因位点裁剪 `src/wal/recovery.rs:839-860`；Step 1.5 发布循环与 `WalError::RedoFailed` 映射 `src/wal/recovery.rs:938-978`（映射 :973-976）；列数相等判据 `src/storage/data/table_manager.rs:2098-2104`；改写 `src/storage/catalog.rs:2207`；列数下调 `src/storage/catalog.rs:491`；进程内发布成功撤记 `src/storage/data/table_manager.rs` `forget_committed_narrowing`。
- 谱系条目：`.agents/issues/ISS61-apply-column-drop-republish-non-idempotent-rewrite.md`（同机制不同触发窗口；差异判定见缺陷描述节）。
- 交叉核对：`.agents/issues/` 现行条目 grep `narrow|recovery|drop.column|重开|重放|RedoFailed|TableNotFound` 仅命中 ISS61（谱系条目自身），无同主题在册条目，无重复登记。
- 未确认项（unconfirmed）：全链条未运行实证——「发布成功 + 后续 DDL + 无 checkpoint 异常终止 + 重开」序与损坏形态均为代码序推演；确定性复现待 fix-batch change Iteration 001 T4 防呆用例（S2.7 RED）落地，届时以该 RED 输出补实本条实证边界。
