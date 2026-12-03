# apply_column_drop 安装块中途失败后重跑非幂等 rewrite_column_rows_drop——列数幂等判据对「改写已发生、列数未下调」盲，目录列定义损坏风险（重开 42703/错位读/UNIQUE 形态整库拒开；机制 Confirmed，损坏形态未实证）

- Status: closed
- Filed: 2026-12-03
- Source: ms63 change Iteration 003 计划阶段 Issue 候选（候选原文：`git show 8822fbb^2^:.agents/changes/ms63-declarative-check-constraint/iterations/003-render-drop-closeout/000-initial.md` Risks 段与「未解决问题」段；报告方声明为 ms34/ms37 既有机制、非 MS63 引入、「失败原子性与重试真实可达性未实测」）+ 独立微观调查 `.agents/analysis/2026-12-03-apply-column-drop-rewrite-idempotency.md`；登记依据用户裁定（2026-12-03）原话：「可以合做一个change然后规划解决掉吧」——两项确证缺陷并入一个 fix-batch change
- Environment: Linux x86_64（WSL2）。证据代码 revision：master `b51d6b9`（登记时 HEAD；产品代码自 ms63 收尾合并 `8822fbb` 起未变化——`git diff 8822fbb HEAD -- src/ tests/` 为空，登记时复核）

## 缺陷描述

预期（ms37 A22 + `src/storage/data/table_manager.rs:2076-2079` 注释原文）：窄化目录发布是 DDL 提交点之后的幂等步骤——`rewrite_column_rows_drop` 本体非幂等（「第二次执行会删错行」），幂等性由调用方保证：`publish_column_narrowing` 以目录列数相等为判据、且必须在改写之前判定。

实际：`apply_column_drop`（`table_manager.rs:2004-2071`）提交点安装块中任一目录步骤（改写/约束节更新/列数下调/刷盘）失败 ⇒ `keep_narrowing` + `return Ok(())`——语句仍返回成功，登记保留；登记再消费时机（通道 A：checkpoint/backup 前置发布 `database.rs:1597/:1685`；通道 B：重开 WAL 重放 Step 1.5 `recovery.rs:938-978`）的幂等判据只有目录列数，对「改写已部分/全部完成而列数未下调」的状态盲 ⇒ 门不等 ⇒ 重跑非幂等改写：Pass 1 按 (表名, removed_index) 删行会删掉已被平移占位的错误列行（如 removed_index=1 时误删 w 的定义），Pass 2 对剩余行二次平移——目录列定义损坏。改写本体（`src/storage/catalog.rs:2207-2300`）逐页写、无 WAL 记录、无 undo/补偿；且判据读池内脏状态（F5），`check_integrity` 对损坏后目录盲（I3）。

失败面枚举 W0–W7（分析文档表格）：真实 IO 可达窗口集中在 W3b（安装块刷盘中途 IO 失败——列行页升序先于列数页落盘——后进程死亡，重开重放重跑 ⇒ 磁盘目录损坏）、W1（改写中段驱逐写/链页读失败后进程存活，checkpoint 重跑）、W2（CHECK 约束节 append 路径分配页写零失败后 checkpoint 重跑，MS63 D13 扩大该窗口）；均为「真实 IO 错误 + 恰好落在窄窗口」，概率低但非测试专属、不依赖测试夹具。既有 failpoint（一次性 `DataWrite`）无法确定性复现损坏——这是「未实证」的原因，非「不可达」的证据。

实证边界（如实）：机制根因 Confirmed（代码序 + ms37 design 显式冻结「幂等性由调用方保证，不改它本身」的设计决定）；损坏形态（删错行/二次平移/双副本齐删）与后果 Inferred（代码序推演）；全链条未运行实证（确定性复现需超出既有夹具的注入能力，见证据节未确认项）。

与 ISS28 的关系：同属 DDL 提交点目录发布机制（ms37 修订后的「提交后幂等发布」域）的失败面，窗口不同——ISS28（已归档，Status: closed，fixed → ms37 defect ledger closure）是「失败语句的目录变更经后续成功刷盘**落地**」（ADD COLUMN 形态，补偿机制覆盖，落地后目录与数据面一致）；本条是「发布失败后重跑**非幂等改写**把目录改**错**」（目录与数据面矛盾），未被 ISS28 的处置覆盖，不并入、独立条目。

## 影响

当前：None——未爆发故障。潜在（Inferred，依据 F5/F7）：失败窗口内该表读被 `ensure_readable` fail-closed 拒绝（现行设计最重要的既有防线，进程内暴露面小）；损坏在下一次重开才显形——被删错列名 42703（Column not found）、其后各列按位错读（上一列的值呈现在下一列名下）、写入静默落到错误逻辑列；被删错列恰为 INTEGER UNIQUE（非 PK）时 `unique_roots` 计数失配 ⇒ 整库拒绝打开；错误发生在失败语句之后的无辜重开点，用户不可见不可防；无恢复路径（删错的列名永久丢失，只能从 dump/备份重建）。严重级别：中低概率 × 高影响 × 静默。

## 事件记录

None。缺陷为 ms63 Iteration 003 计划阶段调查发现（ms34/ms37 既有机制欠账，非 MS63 引入），未爆发故障。

## 处置

scheduled → 已批准并入 fix-batch change（待规划）（用户裁定 2026-12-03 原话：「可以合做一个change然后规划解决掉吧」；与 ISS60 同批）。分析文档给出四个处置选项供规划裁定（按推荐序：1 改写幂等化——按列名过滤重排、任意部分中间状态收敛，需重新审视 ms37 冻结决定并做全量 DROP 回归；2 调用方判据补强——最小改动，覆盖 W2/完整改写后重跑，不覆盖 W1；3 失败原子化——不推荐；4 失败检测点前移——可与 1/2 组合缩小窗口）。最终方案由 fix-batch change 规划裁定；change 立项并交付后由后续登记更新本栏为 fixed → change。

fixed → fix-batch-call-arg-and-drop-rewrite Iteration 001 交付（2026-12-03，act `06c6b12`，最终方案取分析文档选项 1（改写幂等化）并按 design D2–D6 扩展：`rewrite_column_rows_drop` 幂等化——按名过滤、同名去重保最小序号、规范连续化、返回收敛列定义，任意部分中间态重跑收敛同一终态；`publish_column_narrowing` 落 D4 决策序含收敛门——幸存列行数 ≠ 目标 ⇒ 不下调列数、不动约束节、不换布局、不触 `get_table`；WAL 意图新增 `ColumnNarrowingV2` 0x0E 携被删列名（0x0A 编码/解码/语义零改动）；recovery V2 显式收集臂 + Step 1.5 双变体；登记携被删列定义穿线两通道。Iteration 001 Review Result accepted `d7eda31`，登记面覆盖确认——机制面（「列数相等判据对『改写已发生、列数未下调』盲」+「改写本体非幂等」）由幂等化与收敛门直接关闭；真实 IO 可达面 W3b（注入第 2 次数据页写失败后崩溃重开，RED 删错列 `Shape { columns: ["id"], column_count: 2 }` → GREEN 收敛 [id, w] count 2、unique 强制保持、integrity 无 error）与 W2（约束节分配页写零失败 + checkpoint 通道重跑，RED `1 unique roots but 0 qualifying UNIQUE columns` 整库拒开 → GREEN 收敛 integrity clean）确定性 RED→GREEN，RED 形态与登记后果逐字对应；W1 重入状态面由部分态单元组承载（双副本/有洞/跨页部分平移重跑收敛同一终态）。登记未确认项 U1「全链条未运行实证」由 W3b/W2 确定性 RED→GREEN 补实；验证受影响回归集 14 目标 + 全量分批 17 批串行合计 2916 passed / 0 failed / 3 ignored）。change 已收尾合回主分支（merge `86fc6d6`），change 目录退出主分支、全文在 merge 第二父血统（`86fc6d6^2^` = `d7eda31`）。Status: open → closed（2026-12-03，用户 goal 指令，autopilot 派发 experience-recorder 执行；登记与修复授权同源——原话「可以合做一个change然后规划解决掉吧」）。未确认项按登记保留：U2（checkpoint 九步内部「刷脏页成功后 WAL 截断前再失败」窗口）属 change proposal 明确不做清单（本 change 仅以既有 WalFsync 故障夹具作测试工具到达 ISS63 前置态，不修复该窗口自身），关闭针对登记缺陷面，不拔高为已解决。

## 证据

- 调查正文：`.agents/analysis/2026-12-03-apply-column-drop-rewrite-idempotency.md`（机制 F1–F8、失败面 W0–W7 枚举与可达性判定、后果推断 I1–I3、未确认项 U1/U2、处置选项；行号按 `b51d6b9`）。
- 候选原文：`git show 8822fbb^2^:.agents/changes/ms63-declarative-check-constraint/iterations/003-render-drop-closeout/000-initial.md`（Risks 段「checkpoint 对『安装块中途失败』的意图重试与 `rewrite_column_rows_drop` 非幂等性的交互为既有潜在缺陷面」+ 计划交付报告）。
- ms37 设计冻结与 A22 依据：`git show eddffdc:openspec/changes/archive/2026-10-25-ms37-defect-ledger-closure/`（design.md 幂等边界修订记录、Iteration 006 计划 :90/:120）。
- ISS28 归档正文：`git show eddffdc:.agents/issues/ISS28-failed-ddl-catalog-change-flushes-later.md`（Status: closed 2026-10-26，fixed → ms37；同机制不同失败面的关系判定见缺陷描述）。
- 既有测试零覆盖（读码确认，未运行）：`tests/ddl_catalog_transactional_test.rs`（只测改写前守卫拒绝与成功路径）、`tests/ddl_layout_publication_test.rs`（恢复用例全部「apply 从未执行」形态、failpoint 用例全部 ADD COLUMN 补偿）、`tests/drop_persistence_test.rs`、`tests/ddl_crash_recovery_test.rs`——安装块中途失败后重跑窗口无覆盖。
- 交叉核对：`.agents/issues/` 现行条目 grep `drop|narrow|rewrite|幂等|idempot` 仅命中 ISS48/ISS49 无关字样（占位符「改写」、测试夹具 Rust `drop`），无同主题在册条目，无重复登记。
- 未确认项（unconfirmed）：U1 全链条未运行实证——W3b/W1/W2 的确定性复现需新增测试代码（多写计数注入/池压构造/三条件叠加），损坏后行宽失配的具体解码行为（报错 vs 静默截断）未实测；U2 checkpoint 九步内部「刷脏页成功后 WAL 截断前再失败」窗口属相邻失败面，未深查，边界外记录。
