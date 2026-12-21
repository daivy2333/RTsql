# Iteration 003 / Cycle 000: 修复 ISS111——默认 RR/RC auto-commit DDL 恢复共享写闸门与修复后 M19 全量

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T9, T10, T8
- Inherited scope: proposal R5（默认 RR/RC auto-commit DML/CALL 写独占串行与 ISS85 保持；D9 界定 DDL 共享写闸门范围，R5 正文不改）与 R7（兼容、既有测试与 M19 分批全量通过、页/WAL/文件格式无需迁移），以及 R1–R4/R6 的既有行为不变量；Iteration 000（accepted 默认 RR 合同）、Iteration 001（T4/T5/T6 已交付的写闸门模型/基准/README 与模块边界同步清单）、Iteration 002（T7 已交付并满足的 ISS110 缺水位修复；T8 的修复后全量门因 ISS111 阻塞移交本 Iteration）；design D9（ISS111 采纳方案、R5 实现范围界定、前提、被替代方案、风险与收尾同步清单）；ISS111（master 已登记、Status open，只读参考）；既有 MS37/MS40 DDL 在途窄化并发产品合同（`tests/ddl_layout_publication_test.rs` 与 `tests/ddl_rewrite_consistency_test.rs` 等既有测试）。
- Excluded scope: 改写/弱化/删除既有 DDL 并发产品合同测试断言（`concurrent_same_table_ddl_is_refused`、`add_column_waits_out_inflight_narrowing_and_reopen_matches` 及既有断言不改）；让 DDL 完全不取写闸门；改变显式事务内 DDL 语义（MS71）；把无窄化检查的 DDL 形状与在途窄化并发、`rename_table` 跨表 FK 快照竞态或 detached spawn 取消窗口纳入本次修复；按表/分资源写闸门或并行多写者（I103）、跨进程写；改变 Serializable 保守判据或让 Serializable DDL 共享；修改 `NarrowingState`/令牌/`wait_out_same_table_narrowing`/`ensure_readable` 语义、DDL 执行器或 `backup_to` 产物形态；改页格式/文件头/WAL/恢复/checkpoint/可见性公式或数据迁移；新增依赖/身份证明机制/判定层/专用脚本/`evidence/`；返工 T7/ISS110 或弱化其测试；编辑项目级产物（milestones、全局 tasks、模块条目、M/I/R、SNAPSHOT、Issue）——`README.md`/`README.zh-CN.md` 由 T10 在 change 分支同步，项目级条目由后续收尾按 D7/D9 清单同步。
- Applicable M:
  - M13（async 执行风格）：async 路径不持 `std::sync::Mutex` 跨 `.await`；闭包内禁止 `.await`（FnOnce 非 async 编译期强制）；BufferPool 闭包内禁止递归调用其他 BufferPool 方法；BTree 写操作通过 `BTree::from_root()` + `spawn_blocking` 隔离。
  - M19（测试执行与验证命令）：全量回归验证 SHALL 分批执行：测试目标（`--lib`/`--bins` 与各集成测试文件）按确定性顺序分组，每组一次独立的 `cargo test … --test … -- --test-threads=1` 调用，批间顺序执行、同一时刻只有一批在跑；SHALL NOT 用一次无目标过滤的全量调用跑完（无论串行还是默认并行度），SHALL NOT 用默认并行度跑任何全量批次。批大小按机器能力调整（经验值 8–12 个目标/批）；分组顺序固定（如目标名字典序），保证覆盖可核对、不重不漏。单次目标验证（`--test <name>`、单独 `--lib` 等非分批运行）同样使用 `--test-threads=1` 串行执行；SHALL NOT 用默认并行度跑任何测试调用（含单元测试与定向运行）。新增测试 SHALL 保持「单用例自带独立 TempDir 现场」形态，不依赖并行度，也不得引入对执行顺序、并发度或批次边界的假设。验证记录中的全量结论 SHALL 注明分批执行方式并保留各批的 passed/failed 计数；全量 Gate 等价于「全部批次各自 0 failed」，缺一批不得声明全量通过。
  - M20（范围外缺陷的承载闭环约束）：实施或探索中发现的、当前 change 范围外的实质缺陷，SHALL 走完整承载闭环——登记 Issue（`experience-recorder`）→ 建 change（`plan`）→ 实施修复（`act`）→ 收尾（`docs-maintainer`）；SHALL NOT 只做等级分类（严重度、优先级）后搁置。承载落点按缺陷所在层确定；发现方只报告与移交，不在当前 change 内扩范围修复；当前 change 的验收面只覆盖本 change 范围内的行为；autopilot goal 驱动自动调度下同一批实施产出的实质缺陷按 M23 就地承载。
  - M22（模块向统一诊断报告信息的接口约定）：诊断经单一门面模块（`rtsql::diagnostics`）收发；各模块不得新增 `eprintln!`/`println!` 直写出口。数据模型与采集接线沿用 `rtsql::diagnostics` 既有门面；诊断只观察，不改变 SQL 结果、错误文本与 SQLSTATE；错误继续走 `Result` 返回值（错误不是诊断事件）；SQLSTATE 三源分类不变。
  - M23（自动调度中途缺陷的就地承载约束）：autopilot goal 驱动派发工作（含 change 规划与实施）中途发现的当前 change 范围外实质缺陷，由 `experience-recorder` 直接登记 Issue 后，不为该缺陷另建 change、不推回路线重排，由 `plan` 在当前 change 的 Iteration Map 追加新 Iteration 承载修复（发现后追加，不预建）；`autopilot` 按正常状态路由推进至 Review accepted。缺陷超出该承载方式（需新需求裁定、修改已批准 Acceptance 或扩大 goal 范围）时，子代理停止并回报用户决定，不自动扩权。
  - M24（领域判断分叉的专家决策路径）：遇到需要领域判断的分叉（语义选择、契约形式、模型结构、验证策略、对齐方式、工具取舍等）时不上问用户，改为按 `plan` 技能的 `references/expert-consultation.md` 咨询对应只读专家，采用专家建议作为决策依据；调用方负责核实建议、作出决定，并把所选方案、理由与被替代方案记录进既有产物（design、Task Definition、Review Findings 或 Act Response）。专家只返回建议，不修改项目文件、不推进流程；仍然停下回报用户的只有四类：扩大 goal 范围、不可逆操作或数据迁移、修改已批准 Acceptance、触及跨模块公共面且确需用户拍板。

**Objective**

修复 ISS111 并重开 MS69 全量验收门：默认 `RepeatableRead`/`ReadCommitted` 的 6 个 DML/CALL 形状（INSERT、UPSERT、INSERT SELECT、UPDATE、DELETE、CALL）auto-commit 语句继续取独占写闸门串行（ISS85 保持）；9 个 DDL 形状（CREATE TABLE、CREATE TABLE AS SELECT、CREATE INDEX、ALTER TABLE、DROP INDEX、TRUNCATE、CREATE VIEW、DROP VIEW、DROP TABLE）恢复共享写闸门，使 DDL 之间按既有按表在途窄化/令牌/等待/read-refusal 合同并发（同表并发窄化显式点名拒绝、拒绝不清除在途读拒绝、ADD COLUMN/ADD CONSTRAINT/DROP CONSTRAINT/RENAME 等待同表窄化、CREATE INDEX 回填 read-refusal、跨表不受影响、重开一致），同时 DDL 仍与 DML/CALL 独占持有者、显式事务独占持有者及 `backup_to` 停写窗口互斥；`Serializable` 保持全部 15 个写形状独占；显式事务首写叶、路由附加目标 DML 臂、`readonly_rejection`（25006）与 `WriteGatePolicy::Held` 递归不重取保持；同步中英文 README 写闸门适用面；修复后在最终树上持仓库级排他锁完整重跑 M19 分批全量（当前 N=204 ⇒ 17 批 × 12 文件 + `--lib --bins` = 18 批），全部批次 0 failed、覆盖对账无缺口，形成 ISS111 关闭证据。

**Investigation Facts**

- Starting point: worktree `/home/daivy/projects/RTsql-changes/2026-12-21-ms69-default-isolation-concurrency`，分支 `changes/2026-12-21-ms69-default-isolation-concurrency`，HEAD `1979fbe`（T7/ISS110 已提交；工作区在本 Plan 提交前干净）；master 基点 `9a4bcdd`；ISS111 在 master 登记（`.agents/issues/ISS111-ddl-exclusive-write-gate-conflicts-with-inflight-narrowing-contract.md`，Status open，只读参考）；Iteration 002 / Cycle 000 Plan Review 判 `replan-required`（T7 满足；T8 被 ISS111 阻塞），按 M23 追加本 Iteration 003 并展开本 Cycle。当前 `ls tests/*.rs | sort` N=204；T7 的定向 RED/GREEN 与 T7-B01–B03 通过结果沿用 Iteration 002 Act Response（覆盖未失效）；T8 的 B01–B03 通过（150/0/0、107/0/0、321/0/2）产生于修复前代码，不构成修复后全量通过。
- Current-State Evidence（代码坐标 HEAD `1979fbe`）：
  - 写闸门与写形状分类：`src/database.rs:362` 定义 `write_gate: Arc<tokio::sync::RwLock<()>>`；`:1950-1968` 的 `acquire_write_gate` 以 `lock_wait_budget` 包裹独占 `write_owned()`，超时返回 `StorageError::DatabaseLocked("write gate held by another writer: <path>")`（`src/storage/error.rs:12-13`，经 pipeline 映射 `sqlstate: None`）；`97d45ad` 已删除 `acquire_write_gate_shared`，其 `97d45ad^:src/database.rs:1949-1967` 版本用同一预算/文案/`sqlstate: None` 仅改 `read_owned()`。`src/pipeline.rs:616-621` 定义 `WriteGatePolicy::{Acquire, Held}`（`Held` 仅用于 InsertSelect 归一递归）；`:625-635` 的 `AutoCommitWriteGate` 当前仅持 `OwnedRwLockWriteGuard<()>`、`acquire(db)` 无隔离级别/形状区分（`97d45ad^:src/pipeline.rs` 中为按隔离级别分派的 Shared/Exclusive 枚举）。`:639-669` 的 `execute_stage_routed_gated` 先 `readonly_rejection(database, &plan)`，再对 `policy == Acquire && write_plan_kind(&plan).is_some()` 取独占；`:953-954` 路由附加目标 DML 臂同取独占。`:1099-1112` 的 `readonly_rejection` 在只读会话返回 25006；`:1114-1141` 的 `write_plan_kind` 为 15 写变体单源（6 个 DML/CALL + 9 个 DDL）。`:767-810` 的 InsertSelect 归一后以 `WriteGatePolicy::Held` 递归；`:819+` 的 CALL 编排臂按 `write_plan_kind` 取独占并对附加目标按主库→参与库顺序取目标闸门；`:1333+` 的 `execute_ctas_routed` 不递归进入 pipeline。显式事务叶 `:1741-1788` 先 `readonly_rejection`，再对 `write_plan_kind(&plan).is_some() && !tx_write_gate_held(tx_id)` 取独占并 `register_tx_write_gate` 持至事务终结（`:1815-1817` 参与库同型）；显式事务内 DDL 行为现状（CREATE/DROP TABLE/VIEW 立即执行、CTAS/CREATE INDEX/DROP INDEX/ALTER TABLE/TRUNCATE/ANALYZE 0A000）在 `:1828-1915`，本 Iteration 不改。
  - 既有 DDL 在途窄化机制与合同：`src/storage/data/table_manager.rs:151-229` 的 `NarrowingState`（`owner` 令牌、`published` 读拒绝标志、`try_acquire`/`publish_narrowing`/`clear_narrowing`/`ensure_readable`）；`alter_drop_column` 在 `:3135-3145` 取令牌失败返回 `table '{}' already has an in-flight ALTER TABLE DROP COLUMN; concurrent narrowing DDL refused`，`:3185` 发布，`:3505+` 的 `apply_column_drop` 清除/发布；`wait_out_same_table_narrowing` 在 `:2617-2634`，调用点 `:1884`（ADD COLUMN）、`:2433`（ADD CONSTRAINT）、`:2528`（DROP CONSTRAINT）、`:2671`（RENAME）。`src/executor/create_index.rs:210` 回填逐行调用 `ensure_readable`；读/DML 执行器 `ensure_readable` 调用点见 `scan.rs:107`、`data_scan.rs:400`、`index_scan.rs:102`、`index_scan_all.rs:90`、`index_range_scan.rs:194`、`update.rs:539,572`、`delete.rs:122`、`upsert.rs:649,983`。`ALTER TABLE ADD CONSTRAINT` 在 `src/executor/alter_table.rs:294-323` 先做 `DataScanExecutor` 存量校验，因此已发布窄化窗口内会先命中 `ensure_readable` 拒绝而非等待；`DROP CONSTRAINT`/`RENAME` 到达等待路径；`CREATE TABLE`/CTAS/`CREATE VIEW`/`DROP VIEW`/`DROP INDEX`/`DROP TABLE`/`TRUNCATE` 不读取 `NarrowingState`（既有行为，非 ISS111 新增）。
  - 既有产品合同测试与来源：`tests/ddl_layout_publication_test.rs:1-30` 文件头归属 MS37 Iteration 006（ISS25/ISS28/ISS29）；`:634-706` 的 `concurrent_same_table_ddl_is_refused` 断言同表第二条 `DROP COLUMN` 点名 `'t'` 且含 `refused`/`in-flight`、在途读拒绝保持、跨表 `ALTER TABLE u DROP COLUMN w` 成功、放行后第一条发布（列数 2、列 `id,w`）；`:876-1011` 的 `add_column_waits_out_inflight_narrowing_and_reopen_matches`（辅助 `park_until_add_column_narrowing_wait` `:791`、`assert_add_column_still_waiting` `:819`）来自 MS40 Iteration 001（ISS39）规格，断言同表 ADD COLUMN 到达 `arm_add_column_narrowing_wait` 锚点、目录不变、`SELECT * FROM t` 点名拒绝、跨表 `u`/`s` ADD COLUMN 成功、放行后 ADD/DROP 均成功且进程内与重开一致。两用例是已验收产品合同，不是 MS69 之前的旧默认语义残留；T4 前默认 RR/RC auto-commit 写取共享类，两用例成立（专家核对归档规格；当前两次运行均在到达 DDL 语义前被 `DatabaseLocked` 拦截）。
  - 失败现场与同类排查（Act Response、ISS111）：B04 首跑 `ddl_layout_publication_test` 17 passed / 2 failed / 0 ignored、退出 101；单用例复核两例 0/1 failed（5.09s/5.10s）、整批复核 108/2/0；B05–B18 未执行。`create_index` 回填拒绝、`ADD/DROP CONSTRAINT` 与 `RENAME` 窄化等待、`add_column` 等断言在两失败用例中未到达或静态预测同源（复核待本 Iteration 测试动态确认）；`tests/ddl_rewrite_consistency_test.rs` 读拒绝/跨表读/放弃用例与 `tests/rename_table_test.rs::rename_crash_before_commit_point_keeps_old_name` 因 B04 中止/B05–B18 未执行，静态不取独占闸门或只在无并发窗口执行；`DROP TABLE`/`TRUNCATE` 等无窄化检查 DDL 形状的既有暴露面记录在 D9 风险，不属 ISS111 必要修复范围。
  - 备份/显式事务/只读/锁序边界：`backup_to`（`src/database.rs:1747-1827`）在 `:1790` 取独占 `write_gate` 后（`write_gate → session_gate` 锁序）执行回收/发布/checkpoint 九步/单 `.db` `tokio::fs::copy`（`:1817` 附近）与行数取样，共享 DDL 必须与其互斥以保证副本一致；显式事务持有独占 guard 时（`src/database.rs` commit/rollback/reclaim 释放单点），auto-commit DDL 若取共享 guard 将按 `lock_wait_budget` 等待/超时 `DatabaseLocked`（sqlstate None）并零副作用，事务终结释放后重试成功；`readonly_rejection` 先于两叶闸门获取与 `open_rows` 闸门（`:2529`），只读会话不取闸门；`TRUNCATE` 内部 `Database::checkpoint()` 只取 `session_gate`，无反向取 `write_gate`；DDL 执行器不递归进入 pipeline/不重新取写闸门（静态核对），`InsertSelect` 递归 `Held` 不重取；`WriteGatePolicy::Held` 与显式事务叶 `:1934` 同型。锁序保持 `write_gate → session_gate`，不新增 `std::sync::Mutex` 跨 await（M13）。
  - 动态证据与测试入口（沿用 Act Response / ISS111；Plan 未重跑、未取全量锁、未改产品/测试）：T9 RED 现有两例命令 `cargo test --test ddl_layout_publication_test <test_name> -- --test-threads=1`（默认 5s 预算）；现有 DDL 合同目标 `ddl_layout_publication_test`/`ddl_rewrite_consistency_test`/`rename_table_test`/`alter_table_test`/`alter_constraint_evolution_test`/`truncate_test`/`ctas_test`；闸门/等待目标 `default_concurrency_test`、`serializable_isolation_test`、`single_writer_guard_test`、`explicit_tx_test`、`busy_timeout_test`、`statement_cancellation_test`、`caller_operation_test`、`insert_select_test`、`backup_test`、`backup_cli_test`、`readonly_session_test`、`diagnostics_wait_test`、`encryption_test`。
  - M24 专家咨询（规划期）：按 M24 向只读 `code-review` 专家咨询（Orca worker dispatch `ctx_d706264e4e7f` / task `task_88e1477af6fb`；`--worktree path:` 当前 change worktree、`--agent omp`，未传 model/effort；专家未修改项目文件、未运行 cargo；临时 spec `/tmp/ms69-iss111-expert-spec.md` 与报告 `/tmp/ms69-iss111-expert-report.md` 已读取核实后删除，worker 已释放）。采纳结论（D9）：方向 (a) 共享 guard 变体（RR/RC 6 个 DML/CALL 独占、9 个 DDL 共享；Serializable 全部独占；显式事务/路由目标/只读/备份边界保持；恢复 `acquire_write_gate_shared` 与 `AutoCommitWriteGate` 两类持有；`write_plan_kind` 15 变体单源复用）；既有两 DDL 用例是 MS37/MS40 产品合同，方向 (b) 属弱化合同，拒绝；无 guard 破坏 DML/显式事务/备份边界，拒绝；全级别共享与仅窄化 DDL 共享亦拒绝。R5 文字未改，D9 界定其实现范围（见 Risks and Notes）。
  - 相应测试落点与不变量：新增/强化测试全部放既有文件，不新增 `tests/*.rs`（保持 N=204、M19 批次表不变）；既有 `tests/ddl_layout_publication_test.rs` 两用例不改断言；只读 15 写形状 25006 由既有 `readonly_session_test::r4_readonly_session_rejects_every_write_plan_shape`、`caller_operation_test`、`insert_select_test` 等锁定；`InsertSelect` 归一递归、CALL/路由附加目标保持既有 `caller_operation_test`/`cross_db_dml_test`/`insert_select_test` 合同，不得重取锁死锁。

**Implementation Guidance**

1. 顺序固定为 T9 → T10 → T8：T9 先确认既有两 RED 用例（HEAD `1979fbe` 已观测 0/1 failed，约 5s；若实现前代码未变可沿用并记录），新增同源/闸门边界测试后观察其 RED（同源 DDL 语义用例）或保持类 GREEN（边界/备份/Serializable 用例，防止误实现为 DDL 无 guard 或 Serializable 共享），再实现 D9 闸门分类与共享获取，重跑 RED→GREEN 与 T9 三批定向回归；T10 在 T9 行为定稿后同步 README；T8 在 T9/T10 最终树就绪后执行一次完整 M19 持锁全量。
2. T9 闸门实现约束（行为与责任边界，不规定变量名/局部拆分）：
   - `write_plan_kind`/15 变体保持写形状单源：`readonly_rejection`（25006 文案与 SQLSTATE 逐字不变、先于闸门/写入）与闸门类别判定从同一形状清单派生（6 个 DML/CALL vs 9 个 DDL），不要维护第二份可能漂移的 15 臂清单；读形状仍返回无（读不取闸门）。
   - 主库 auto-commit 叶 `execute_stage_routed_gated`：`RepeatableRead`/`ReadCommitted` 下 DML/CALL 取独占、DDL 取共享；`Serializable` 下全部 15 写形状取独占；guard 持至语句事务提交/回滚完成返回；`WriteGatePolicy::Held` 递归不重取；`readonly_rejection` 仍先于闸门。
   - 路由附加目标 DML 臂（`:953-954`）保持独占（DDL/CTAS 附加目标仍计划期拒绝）；显式事务首写叶（`:1772-1788`）保持任意写形状独占并登记至终结（含既有 Serializable 首写校验，不改显式事务内 DDL 现有语义）；CALL/CTAS 不产生嵌套重取。
   - `Database` 恢复 `acquire_write_gate_shared`：与 `acquire_write_gate` 同样的 `lock_wait_budget` 预算等待、`DatabaseLocked` 文案与 `sqlstate: None`，仅取共享 `read_owned` guard；`AutoCommitWriteGate` 持有共享或独占 guard 并按「形状类别 + 会话隔离级别」分派。
   - 不改 `NarrowingState`/令牌/等待/`ensure_readable` 与 DDL 执行器、不改 `backup_to`、快照/隔离级别、`DatabaseLocked` 映射、页面/WAL/恢复/文件格式；不得在持有共享 guard 的语句内部再次申请同一库写闸门或反向取 `session_gate` 后取 `write_gate`（锁序固定 `write_gate → session_gate`，M13 不持 `std::sync::Mutex` 跨 await）。
3. T9 测试落点与新增用例（全部放既有测试文件以保持 N=204；每个用例独立 TempDir、确定性锚点/`yield_now`，不用墙钟 sleep 判定）：
   - 既有 RED 用例不改断言（`tests/ddl_layout_publication_test.rs`）：`concurrent_same_table_ddl_is_refused`、`add_column_waits_out_inflight_narrowing_and_reopen_matches`。
   - 新增同源待确认类用例（`tests/ddl_layout_publication_test.rs`；用 `Database::open_with_lock_wait(..., IsolationLevel::RepeatableRead, None, Some(Duration::ZERO))` 或等效零预算使 RED 即时，避免依赖 5s 预算）：`create_index_during_inflight_narrowing_is_refused_by_narrowing`（在途窄化暂停时 `CREATE INDEX` 返回点名 `'t'` 的 `ensure_readable` 拒绝而非 `DatabaseLocked`，放行后 CREATE INDEX 成功）；`add_constraint_during_inflight_narrowing_is_refused_by_narrowing`（暂停期间 `ALTER TABLE t ADD CONSTRAINT ... CHECK (...)` 命中 `ensure_readable` 点名拒绝，放行后成功）；`drop_constraint_waits_out_inflight_narrowing`（先建命名 CHECK，暂停 DROP COLUMN，用既有 `arm_add_column_narrowing_wait` 证明 DROP CONSTRAINT 停在等待锚点且目录不变，放行后两语句成功；RENAME 共用同一等待 helper，不单独重复）。
   - 新增闸门边界/回归类用例（防止实现成 DDL 无 guard / Serializable 共享）：`ddl_shared_gate_blocks_dml_explicit_tx`（`tests/ddl_layout_publication_test.rs` 或 `tests/default_concurrency_test.rs`；DDL 在途暂停时零预算 auto-commit DML `INSERT` 返回 `DatabaseLocked` 且 `sqlstate: None`；显式事务首写持独占时零预算 auto-commit DDL 返回 `DatabaseLocked` 且回滚后重试成功）；`backup_waits_for_inflight_auto_commit_ddl`（`tests/backup_test.rs`；DDL 在途暂停时 `backup_to` future 保持 pending 且不产生目标文件，放行后备份成功、只读副本行数等于窗口基线、源库行数不变）；`serializable_auto_commit_ddl_stays_exclusive`（`tests/serializable_isolation_test.rs` 或同文件；Serializable 零预算库暂停一条 DDL 时跨表 DDL 返回 `DatabaseLocked`，放行后重试成功）。这些用例在 HEAD 独占下为保持类 GREEN（错误实现为无 guard/全级别共享时转 RED），新增测试仍须在实现前运行并记录实际结果。
   - T9 定向回归（修复后、进入 T10/T8 前；M19 3 批，每批一次独立调用、`--test-threads=1`、批间串行、`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`、stdin `/dev/null`，不取全量锁）：
     - T9-B01（10）：`ddl_layout_publication_test`、`ddl_rewrite_consistency_test`、`ddl_catalog_transactional_test`、`ddl_crash_recovery_test`、`alter_table_test`、`alter_constraint_evolution_test`、`rename_table_test`、`truncate_test`、`ctas_test`、`statement_cancellation_test`。
     - T9-B02（10）：`default_concurrency_test`、`default_isolation_test`、`serializable_isolation_test`、`single_writer_guard_test`、`isolation_level_test`、`explicit_tx_test`、`concurrent_test`、`caller_operation_test`、`caller_operation_tx_test`、`cross_db_dml_test`。
     - T9-B03（9）：`backup_test`、`backup_cli_test`、`readonly_session_test`、`insert_select_test`、`busy_timeout_test`、`database_file_lock_test`、`group_tx_session_test`、`diagnostics_wait_test`、`encryption_test`。
     逐批记录退出码与 passed/failed/ignored；任一失败按失败含义停止修复并记录（已知 open ISS109 若命中按既有 M19 处置：整批复核一次、不修复、不登记新 Issue）。
4. T10 文档同步：先读取两版 README 的写闸门/隔离相关段落（Single-writer sessions 段、MVCC 特性行与 Known limitations 行），按 D9 准确改写（DML/CALL 所有隔离级别独占串行；RR/RC auto-commit DDL 取共享写闸门、与 DML/CALL/显式事务/备份停写窗口互斥而 DDL 间按既有按表 DDL 并发合同；Serializable 全部写形状含 DDL 独占；读不取闸门；DDL 不在快照隔离保证内）；两版语义一致、不夸大也不弱化现有保证；只改文档，不改项目级条目/模块条目（在 Act Response 记录 D7/D9 同步清单核对结论供后续收尾）。
5. T8 全量协议：按实际 `ls tests/*.rs | sort` 计算 N；当前 N=204，B=ceil(204/12)=17，short=17×12−204=0 ⇒ B01–B17 各 12 文件（字典序切片）、B18 `--lib --bins`，共 18 批。开始前 `exec 9>"$(git rev-parse --git-common-dir)/full-test.lock"; flock 9`（当前 `/home/daivy/projects/RTsql/.git/full-test.lock`），锁被占用时按 Runbook 阻塞等待至释放或用户取消，等待期间不启动测试；持锁至末批结束，成功/失败/取消/中断释放；不创建 PID/租约/out-of-tree 状态文件；记录「全量验证：直接获得锁 / 等待后获得锁；结果……」。每批独立 `cargo test --test <f1> ... --test <fk> -- --test-threads=1 < /dev/null`（`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`），B18 `cargo test --lib --bins -- --test-threads=1 < /dev/null`；批间严格串行、同一时刻只有一批；禁止无目标过滤全量调用或默认并行度；逐批记录退出码与 `^test result: `（冒号后带一个空格）计数；覆盖对账以执行时实际文件集合为基准 missing/extra/duplicate 全 0；全部退出码 0 且 failed 0 才可声明通过；必须完整重跑 B01–B18（含修复前已通过的 B01–B03 与未执行的 B04–B18），不得只从 B04 补跑。若 T9/T10 未新增独立测试文件，N=204 不变；若实际 N 变化按规则重算并在 Act Response 记录。
6. 失败处理：某批 failed 先按 M19 Runbook 单用例复核、再整批复核一次并记录首跑/复核；已知 open ISS109（`explicit_tx_test::rollback_of_update_then_delete_restores_pre_update_version` 偶发重复索引条目）按既有处置（整批复核一次、不修复、不登记新 Issue）；若失败明确是旧默认语义测试残留（R7 已批准范围，目前无已知项），记录改前/改后并更新断言/注释后重跑受影响批次；若失败源于本次写闸门/共享语义或暴露产品缺陷/范围外实质问题，停止并按 M20/M23 报告 Issue 候选，不改 DDL 产品合同断言、不扩范围修复；不启动第二个全量；不与 Lean 路线并发 cargo。若出现共享 guard 嵌套取锁死锁、需要改 DDL 执行器/显式事务 DDL 语义/备份产物，停止并回报 Plan。

**Task Definitions**

### T9: 修复 ISS111：默认 RR/RC auto-commit DDL 恢复共享写闸门（保持 DML/CALL 独占与并发边界）

- Requirement/Scenario: R5（ISS85 数据面写独占串行保持；D9 界定 RR/RC DDL 共享写闸门范围）、R7（兼容、既有 DDL 产品合同与 Serializable/只读/备份边界、M19 全量）；ISS111；design D9。
- Depends on: Iteration 000（默认 RR 合同）；Iteration 001（T4/T5/T6 已交付的写闸门模型/基准/文档）；Iteration 002（T7 已交付的 ISS110 修复，不返工）。
- Targets: `src/database.rs`（恢复 `acquire_write_gate_shared`；更新 `write_gate`/`acquire_write_gate` 的持有类说明；不改 `backup_to` 停写窗口）；`src/pipeline.rs`（`AutoCommitWriteGate` 共享/独占两持有类与按形状类别+隔离级别分派；`write_plan_kind` 15 变体单源派生 DML/CALL 与 DDL 类别，`readonly_rejection` 25006 面与文案不变；主库叶 `:667-669` 按类别+隔离级别取对应 guard；路由附加目标 DML 臂 `:953-954` 保持独占；显式事务叶 `:1772-1788` 保持任意写形状独占与登记；`WriteGatePolicy::Held` 递归不重取；不改显式事务内 DDL 行为、毒化/首写校验）；测试目标：`tests/ddl_layout_publication_test.rs`（既有两用例不改断言 + 同源/闸门边界新例）、`tests/default_concurrency_test.rs` 或同文件（DML/显式事务 vs DDL 共享边界）、`tests/backup_test.rs`（备份等待在途 DDL）、`tests/serializable_isolation_test.rs` 或同文件（Serializable DDL 保持独占）。
- Current behavior: 主库叶与路由附加目标对全部 `write_plan_kind` 写形状（含 9 个 DDL 形状）在所有隔离级别取独占写闸门（`src/pipeline.rs:625-635,667-669,953-954`）。默认 RR/RC 下第一条 `ALTER TABLE ... DROP COLUMN` 停在提交窗口/窄化在途时持独占 guard，第二条同表/跨表 DDL 在到达 DDL 令牌拒绝（`table_manager.rs:3135-3145`）或窄化等待锚点（`:2617-2634`）前等待写闸门 5s 预算耗尽返回 `DatabaseLocked`（`sqlstate: None`）；既有 `ddl_layout_publication_test` 两用例失败（17/2/0）；`CREATE INDEX`、ADD/DROP CONSTRAINT、RENAME 同源被提前拦截（静态/待测试确认）。`acquire_write_gate_shared` 已删除，`AutoCommitWriteGate` 仅独占。
- Required behavior:
  - 默认 RR/RC：6 个 DML/CALL 形状 auto-commit 仍取独占写闸门（ISS85 并发自增/同主键插入/路由附加目标/CALL 写串行保持），9 个 DDL 形状取共享写闸门；DDL 持共享期间与 DML/CALL 独占、显式事务独占、`backup_to` 停写窗口互斥（超预算 `DatabaseLocked`，文案与 `sqlstate: None` 保持），DDL 之间可并发并由既有按表 `NarrowingState` 令牌/等待/read-refusal 合同约束。
  - Serializable：全部 15 写形状（含 DDL）保持独占；显式事务首写叶对任意写形状保持独占并登记至事务终结（显式事务内 DDL 现有行为不变）；路由附加目标 DML 臂保持独占；`WriteGatePolicy::Held`（InsertSelect 归一递归）不重取；CALL/CTAS 无嵌套重取。
  - `write_plan_kind`/15 变体单源同时服务 `readonly_rejection`（15 形状只读 25006 文案/SQLSTATE 不变，先于闸门/写入）与闸门类别；`acquire_write_gate_shared` 与 `acquire_write_gate` 共用预算等待/错误面；`AutoCommitWriteGate` 共享/独占 guard 持至语句事务提交/回滚完成返回。
  - 既有 DDL 合同恢复且断言不改：`concurrent_same_table_ddl_is_refused`（同表点名拒绝、在途读拒绝保持、跨表不移、放行发布）与 `add_column_waits_out_inflight_narrowing_and_reopen_matches`（ADD COLUMN 等待锚点、目录不变、跨表 ADD COLUMN、重开一致）GREEN；`CREATE INDEX` 回填在窄化在途时被 `ensure_readable` 点名拒绝、`ALTER TABLE ADD CONSTRAINT` 前置扫描命中 `ensure_readable` 点名拒绝、`DROP CONSTRAINT`（及共用 helper 的 RENAME）按等待锚点等待、放行后成功；闸门边界测试确认 DDL 在途阻塞 DML/显式事务首写、显式事务独占阻塞 DDL、`backup_to` 等待在途 DDL、Serializable DDL 仍独占；`readonly_rejection` 15 形状保持。
- Preserve: Iteration 000 的 A1–A9（默认 RR 快照/过期写 40001/毒化/COMMIT 回滚/写闸门终态释放/组账目/RC/Serializable）；Iteration 001 T4/T5/T6 已交付的 DML/CALL 独占并发写合同、基准与中英文 README（T10 仅更新写闸门适用面表述，不弱化 ISS85/R5 保证）；Iteration 002 T7/ISS110 修复与测试；`Snapshot`/`statement_snapshot`/`statement_view` 映射、RC/Serializable 分流、`DatabaseLocked` 文案/无 SQLSTATE、只读 25006 面、显式事务内 DDL 语义、`backup_to` 单 `.db` 产物与停写窗口、页/WAL/恢复/文件格式、`NarrowingState` 机制；既有测试不删除/弱化（本任务不改既有断言）。
- Forbidden: 不改写/弱化/删除既有 DDL 并发测试断言与既有产品合同测试；不让 DDL 完全不取写闸门；不把 DDL 纳入快照/冲突判据或改 `Snapshot` 可见性；不改 `NarrowingState`/令牌/等待/`ensure_readable` 语义或 DDL 执行器；不改显式事务内 DDL 语义（MS71）；不改 `backup_to`/页格式/文件头/WAL/恢复/checkpoint/数据迁移；不改 `readonly_rejection` 15 形状或 25006 语义；不引入第二份 15 臂形状清单；不新增依赖/身份证明机制/判定层/专用脚本/`evidence/`/测试文件（保持 `tests/*.rs` N=204）；不改 README（属 T10）、项目级文档/Issue；不触碰 Lean 路线 worktree 或并发跑 cargo；不新增直写输出（M22）。
- Test:
  - 既有 RED（HEAD `1979fbe`，Act Response/ISS111 已观测；实现前代码未变可沿用并核对）：`cargo test --test ddl_layout_publication_test concurrent_same_table_ddl_is_refused -- --test-threads=1` → 0 passed / 1 failed（退出 101，约 5.09s，`:647` 得 `DatabaseLocked`）；`cargo test --test ddl_layout_publication_test add_column_waits_out_inflight_narrowing_and_reopen_matches -- --test-threads=1` → 0 passed / 1 failed（退出 101，约 5.10s，辅助 `:812` 前以 `DatabaseLocked` 结束）。两条断言不得修改。
  - 新增先行/回归用例（既有文件；独立 TempDir；零等待预算用于新 RED/边界用例；实现前运行并记录；同源语义用例须观察 RED，边界/备份/Serializable 保持类须记录 GREEN 或按预期转 RED）：
    - `tests/ddl_layout_publication_test.rs`: `create_index_during_inflight_narrowing_is_refused_by_narrowing`（RED：暂停 DROP COLUMN 后 `CREATE INDEX` 被闸门 `DatabaseLocked`；GREEN：返回点名 `'t'` 且含 `being modified`/`in-flight`/`read refused` 的窄化拒绝，放行后 CREATE INDEX 成功）；`add_constraint_during_inflight_narrowing_is_refused_by_narrowing`（RED：`ADD CONSTRAINT` 被闸门拦截；GREEN：命中 `ensure_readable` 点名拒绝，放行后成功）；`drop_constraint_waits_out_inflight_narrowing`（RED：`DROP CONSTRAINT` 被闸门提前结束；GREEN：到达 `arm_add_column_narrowing_wait` 锚点、目录不变、放行后成功）；`ddl_shared_gate_blocks_dml_explicit_tx`（保持类 GREEN；暂停 DDL 时零预算 auto-commit INSERT 返回 `DatabaseLocked`/`sqlstate: None`，显式事务首写持独占时零预算 auto-commit DDL 返回 `DatabaseLocked`，回滚后重试成功）。
    - `tests/backup_test.rs`: `backup_waits_for_inflight_auto_commit_ddl`（保持类 GREEN；暂停 DDL 时 `backup_to` future 不完成且不产生目标文件，放行后备份成功、副本只读行数等于基线、源库行数不变）。
    - `tests/serializable_isolation_test.rs`（或 `tests/ddl_layout_publication_test.rs`）：`serializable_auto_commit_ddl_stays_exclusive`（保持类 GREEN；零预算 Serializable 下暂停 DDL 时跨表 DDL 返回 `DatabaseLocked`，放行后重试成功）。
  - GREEN 与定向回归：上述既有两例转 GREEN、新增用例全 GREEN；随后 T9-B01/B02/B03 三批（每批一次独立 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test ... -- --test-threads=1 < /dev/null`，批间串行、不取全量锁）全部退出码 0 且 failed 0；逐批记录 passed/failed/ignored。
  - 失败含义：既有 RED 未复现说明测试/夹具失效或修复前代码变化；GREEN 仍为 `DatabaseLocked`（DDL 仍独占）或出现 `read refused` 失败于其它路径；跨表 DDL 未成功、在途读拒绝丢失、ADD COLUMN 未等待或重开不一致；DML/CALL 独占串行回归（ISS85 测试失败）、显式事务/路由/CALL/InsertSelect 行为回归、只读 25006 丢失、DDL 无 guard 或 Serializable DDL 变共享；死锁/锁序问题；定向回归任一 failed。
- Additional verification: 结构自检——`git diff` 仅覆盖 D9 允许文件（`src/database.rs`、`src/pipeline.rs`、既有测试）；`tests/*.rs` 仍 204；无格式/WAL/页面变更、无新依赖/身份证明/判定层/`evidence/`；M13 不持 `std::sync::Mutex` 跨 await；M22 无新增直写输出。

### T10: 中英文 README 写闸门适用面同步与模块边界核对

- Requirement/Scenario: R7（中英文 README 描述与实际合同一致、S16 文档部分）；design D9；ISS111 文档闭合。
- Depends on: T9（写闸门行为定稿）。
- Targets: `README.md`（`Single-writer sessions` 段、MVCC 特性行 `:326`、Known limitations 行 `:439` 等写闸门/隔离表述）；`README.zh-CN.md`（对应中文段落 `:238-246`、`:326`、`:439` 等）；只读核对 `.agents/docs/modules/MOD01-database.md`、`MOD02-pipeline.md`、`MOD05-storage.md` 与 D7/D9 同步清单，不修改项目级文件。
- Current behavior: 两版 README 当前写「Auto-commit write statements at every isolation level take an exclusive write gate and run serially」/「所有隔离级别的 auto-commit 写语句取独占写闸门串行」以及单写者段「write statements serialize on an in-process write gate」，未区分 DML/CALL 与 DDL；T9 后对 RR/RC DDL（共享写闸门）不再准确。
- Required behavior: 两版 README 同步准确描述：所有隔离级别的 auto-commit DML/CALL 写取独占写闸门串行（并发同行自增/同主键插入保证与 `DatabaseLocked` 保持）；默认 RR/RC 的 auto-commit DDL 取共享写闸门，与 DML/CALL 独占写者、显式事务及备份停写窗口互斥，DDL 之间的并发遵循既有按表 DDL 合同；Serializable 的全部 auto-commit 写语句（含 DDL）取独占写闸门；读语句不取闸门；DDL 仍不在 Repeatable Read/Serializable 快照保证内；显式事务持闸门、跨文件路由、busy-timeout/退出码等既有描述保持准确。中英文语义一致，不新增未实现承诺、不删除既有保证。
- Preserve: 其他行为/兼容/恢复/备份/加密/CLI 文档不变；不改产品代码或测试；不改项目级文档/模块条目/Issue；D7/D9 同步清单的模块条目由后续 docs-maintainer 同步，本任务只核对并在 Act Response 记录结论。
- Forbidden: 编辑 `.agents/docs/`、milestones、全局 tasks、SNAPSHOT、M/I/R、Issue；改产品代码/测试/格式；新增文档或身份证明/判定层；仅改中文或仅改英文导致双版漂移。
- Test: 纯文档不含可执行测试（公共规则 TDD 例外）；GREEN 判据为人工逐条核对：`git diff -- README.md README.zh-CN.md` 只含上述写闸门适用面同步，两版语义一致，逐条对照 D9 的 4 点（DML/CALL 独占、RR/RC DDL 共享且与独占持有者互斥、Serializable 含 DDL 独占、读不取闸门）无遗漏/夸大；`git diff --name-only` 不含项目级文件与代码。失败含义：双版不一致、仍称 RR/RC DDL 独占、误称 DDL 可与 DML/显式事务/备份并行、或误称 Serializable DDL 共享。
- Additional verification: 核对并记录模块边界同步清单（`MOD01-database.md`/`MOD02-pipeline.md`/`MOD05-storage.md` 的 D9 增补）供后续 docs-maintainer；无需运行 cargo。

### T8: 修复后 M19 分批全量重跑与收尾（承接 T6 全量门）

- Requirement/Scenario: R7（S16 全量部分、S17 持久化/恢复兼容；MS69 Exit criteria 受影响回归与全量通过）；design D9 验证与回滚；ISS110/ISS111 验证闭环。
- Depends on: T9（写闸门修复与定向回归定稿）、T10（README 同步完成；全量在最终树执行）。
- Targets: 产品代码/测试不新增；全量验证覆盖当前 change 分支工作区实际全部 `tests/*.rs` 与 `--lib --bins`（计划时 N=204；若实际 N 变化按实际重算）；全量锁 `/home/daivy/projects/RTsql/.git/full-test.lock`（`$(git rev-parse --git-common-dir)/full-test.lock`）；不新增独立测试文件（保持 N=204）；仅在明确属 R7 批准旧默认语义残留时按失败处理改写对应测试并记录（目前无已知项；DDL 产品合同断言不得改）。
- Current behavior: 修复前 T8 已执行 B01–B03 通过（150/0/0、107/0/0、321/0/2）、B04 失败（`ddl_layout_publication_test` 2 failed，B04 已执行部分 108/2/0）、B05–B18 未执行；D9/T9 修复后尚未重跑全量。当前分支 `ls tests/*.rs | sort` N=204，B=ceil(204/12)=17、short=0 ⇒ B01–B17 各 12 文件 + `--lib --bins` = 18 批（若 N 变化按实际重算）。
- Required behavior:
  - 开始前在同一 shell 会话第一批前获取仓库级排他锁 `exec 9>"$(git rev-parse --git-common-dir)/full-test.lock"; flock 9`（当前 `/home/daivy/projects/RTsql/.git/full-test.lock`），占用时按 Runbook 阻塞等待至释放或用户取消，等待期间不启动任何测试；锁持至末批结束，成功/失败/取消/中断释放；记录「全量验证：直接获得锁 / 等待后获得锁；结果……」；不创建 PID/心跳/租约/out-of-tree 状态文件，不把锁写入工作区/版本库；不启动第二个全量；不与 Lean 路线并发 cargo。
  - 按执行时实际 `ls tests/*.rs | sort` 计算 N、B=ceil(N/12)、short=B×12−N；当前 N=204 ⇒ short=0，B01–B17 各 12 个文件（字典序切片），B18 `--lib --bins`；共 18 批。每批一次独立调用 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test <f1> ... --test <f12> -- --test-threads=1 < /dev/null`，B18 `cargo test --lib --bins -- --test-threads=1 < /dev/null`；批间严格串行、同一时刻只有一批在跑；禁止无目标过滤全量调用或默认并行度。必须完整重跑全部 18 批（含修复前已通过的 B01–B03 与 B04–B18），不得只从 B04 补跑或沿用修复前 B01–B03 结果。
  - 逐批记录批号、目标清单、cargo 退出码与 `^test result: `（冒号后带一个空格）passed/failed/ignored 计数；覆盖对账以执行时实际文件集合为基准求 missing/extra/duplicate（须全 0），注明目标数（204 文件 + lib/bins 批 = 205 目标）与摘要行数（206 条：204 文件各 1 条 + lib/bin 各 1 条）口径；全部批次退出码 0 且 failed 0 才可声明全量通过，缺批不得声明通过。
  - 失败处理：某批 failed 先按 M19 Runbook 单用例复核、再整批复核一次并记录首跑失败与复核结果（复核通过按通过处理并注明）；仍失败则停止保留当前任务；已知 open ISS109（`explicit_tx_test::rollback_of_update_then_delete_restores_pre_update_version` 偶发重复索引条目）按既有处置（整批复核一次、不修复、不登记新 Issue）；若明确是 R7 批准旧默认语义残留，记录改前/改后并更新断言/注释后重跑受影响批次；若暴露产品缺陷/范围外实质问题或 DDL 合同回归，停止并按 M20/M23 报告 Issue 候选，不改 DDL 产品合同断言、不扩范围修复。
  - 收尾记录：Act Response 汇总 T9 的 RED/GREEN、新增测试与 T9-B01–B03 定向回归、T10 README 核对结论、T8 锁获取结果、完整 18 批批次表（批号/目标/退出码/passed/failed/ignored）、覆盖对账三项、目标/摘要行口径、已知失败复核（如有）；记录 ISS111 修复文件/根因/验证证据供 Recorder 在合入 master 后关闭，同时保留 ISS110 修复证据；确认 README/模块同步清单与修复后合同一致；不创建 `evidence/`。
- Preserve: T7/ISS110 修复与 Iteration 000/001 交付；D9 修复与 T10 README 交付；既有测试不删除/弱化；不修改项目级产物；Persisted Evidence 省略（none）；Lean None。
- Forbidden: 不弱化/跳过/改写测试断言（尤其 DDL 产品合同两用例）；不删批、不并行跑批、不用无目标过滤全量调用、不伪造/漏记计数、不在锁等待期间启动测试；不沿用修复前 B01–B03 通过结论；不新增依赖/脚本/判定层/身份证明机制/`evidence/`；不改 `.agents/docs/`、milestones、全局 tasks、SNAPSHOT、M/I/R、Issue；不扩范围修复 Issue 候选；不改写已交接 Cycle。
- Test:
  - 全量 M19 分批执行（T8 主体）：通过条件为锁已获取并记录、全部 18 批退出码 0 且 failed 0、覆盖对账 missing/extra/duplicate 全 0、完整批次表与合计写入 Act Response、目标/摘要行口径写明；命令按 Implementation Guidance 第 5 条（`--test-threads=1`、`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`、stdin `/dev/null`、批间串行）。
  - 复用：T9 定向 RED/GREEN 与 T9-B01–B03 在 T8 不改 T9/T10 代码/测试/文档时可沿用并注明来源；T8 全量覆盖最终工作树（若 T8 因旧语义改写测试则对受影响目标/批次重跑并覆盖最终代码）；T7 的 ISS110 定向结论沿用 Iteration 002 Act Response，但必须被 T8 18 批全量重新覆盖。
  - 失败含义：锁未获得/未持到末批、批次缺失/重复/未覆盖、计数缺失或任一 failed、未完整重跑（只补 B04 或沿用修复前 B01–B03）、或出现未解释产品缺陷/范围外问题。
- Additional verification: 结构自检——最终 `git diff` 不触及页格式/文件头/WAL 记录/恢复重放/`CheckpointManager::checkpoint` 九步/`Database::backup_to` 产物形态/显式事务 DDL 语义/项目级文档；`tests/*.rs` 实际清单 N=204 与批次覆盖对账；无 `evidence/`；README 与修复后合同核对结论与模块同步清单记录写入 Act Response。

**Invariants**

- 写闸门类别与互斥：默认 RR/RC 的 6 个 DML/CALL auto-commit 形状取独占（ISS85/R5 数据面串行保持）；9 个 DDL 形状取共享（与 DML/CALL 独占、显式事务独占、`backup_to` 停写窗口互斥；DDL 之间按既有按表 `NarrowingState` 令牌/等待/read-refusal 合同）；Serializable 全部 15 写形状保持独占；显式事务首写叶保持任意写形状独占并登记至终结（不改变显式事务内 DDL 现有语义）；路由附加目标 DML 臂保持独占；`WriteGatePolicy::Held` 递归不重取；读形状与 `open_rows` 不取闸门。
- 形状单源与只读面：`write_plan_kind` 15 写变体单源同时服务 `readonly_rejection`（25006 文案与 SQLSTATE 逐字不变、先于闸门/写入）与闸门类别判定；不得以第二份形状清单漂移；只读会话拒绝 15 写形状且零写入保持；`DatabaseLocked` 文案与 `sqlstate: None` 保持。
- DDL 合同恢复且不弱化：既有 `ddl_layout_publication_test` 两用例断言不改并转 GREEN；在途读拒绝（`ensure_readable` 点名表）、同表令牌拒绝、`wait_out_same_table_narrowing` 等待、`CREATE INDEX` 回填 read-refusal、跨表 DDL 不受影响、ADD COLUMN 等待与重开一致保持；`ALTER TABLE ADD CONSTRAINT` 前置扫描先 `ensure_readable` 拒绝、DROP CONSTRAINT/RENAME 等待路径保持；既有产品合同测试不删除/弱化。
- 备份与兼容：`backup_to` 停写窗口仍持独占 `write_gate`、锁序 `write_gate → session_gate`、副本单 `.db` 一致，在途共享 DDL 与备份互斥；页格式/文件头/WAL/恢复/checkpoint/快照/隔离级别/显式事务内 DDL/数据迁移不变；无新依赖/身份证明机制/判定层/专用脚本/`evidence/`；M13（不持 `std::sync::Mutex` 跨 await）、M19（`--test-threads=1`、独立 TempDir、全量分批并持仓库级排他锁）、M22（无新增直写）遵守；项目级产物不在 change 分支编辑（README 属 T10 本分支交付）。
- 迭代边界：Iteration 000/001/002 已交付行为与测试（含 T7/ISS110）保持；已交接 Cycle 与 Plan Context 不被改写；不改写 DDL 产品合同测试或既有 R5 数据面写保证。

**Acceptance**

- R5/R7（T9；ISS111；design D9）：默认 RR/RC auto-commit 6 个 DML/CALL 形状仍独占串行（`default_concurrency_test` 等 ISS85 测试 0 failed），9 个 DDL 形状恢复共享写闸门：既有 `concurrent_same_table_ddl_is_refused` 与 `add_column_waits_out_inflight_narrowing_and_reopen_matches` 不改断言转 GREEN；新增同源用例确认 `CREATE INDEX`/`ADD CONSTRAINT` 在在途窄化时命中 `ensure_readable` 点名拒绝、`DROP CONSTRAINT` 到达窄化等待锚点，放行后成功；新增边界用例确认 DDL 在途阻塞 auto-commit DML 与显式事务首写（`DatabaseLocked`/`sqlstate: None`）、显式事务独占阻塞 auto-commit DDL、`backup_to` 等待在途 DDL、Serializable DDL 仍独占；只读 15 写形状 25006 面不变；T9-B01–B03 三批定向回归全部退出码 0 且 failed 0。
- R7（T10）：`README.md` 与 `README.zh-CN.md` 写闸门/隔离相关表述与 D9 一致（DML/CALL 独占；RR/RC DDL 共享并与独占持有者互斥；Serializable 含 DDL 独占；读不取闸门；DDL 不在快照保证内），两版一致且不夸大/不弱化；未改项目级文件；模块边界同步清单核对结论记录于 Act Response。
- R7（T8；全量门）：在最终树上持 `<git-common-dir>/full-test.lock` 完整重跑 M19 分批全量（按执行时实际 `tests/*.rs` 计算 N；当前 N=204 ⇒ B=17、17 批 × 12 文件 + `--lib --bins` = 18 批；若 N 变化按规则重算），全部批次退出码 0 且 failed 0；覆盖对账 missing/extra/duplicate 全 0；每批独立 `cargo test … -- --test-threads=1 < /dev/null`、批间串行；完整批次表（目标、退出码、passed/failed/ignored）、锁获取结果、目标/摘要行口径写入 Act Response；修复前 B01–B03 通过不替代重跑；已知 ISS109/旧语义残留按失败处理记录；未发现未解释失败或新 Issue 候选；ISS111 修复证据记录供 Recorder 关闭。
- 非回归：Iteration 000 A1–A9、Iteration 001 T4/T5/T6 交付（DML/CALL 独占串行、基准、README 保证）、Iteration 002 T7/ISS110 修复全部保持；`Snapshot`/`statement_snapshot` 映射与 RC/Serializable/40001/毒化/显式事务 DDL 语义保持；M13/M19/M22 遵守；无新增编译警告（仅既有环境弃用提示可记录）；无身份证明/判定层/专用脚本/`evidence/`；Persisted Evidence 省略（none）；Lean None。

**Verification**

- 任务内判定：T9 按 Task Definition 的 Test——既有两 RED 用例（HEAD `1979fbe` 已观测 0/1 failed，约 5.09s/5.10s）不改断言转 GREEN；新增同源/边界/备份/Serializable 用例按预期 RED/GREEN；T9-B01（10 目标）、T9-B02（10 目标）、T9-B03（9 目标）三批各一次独立调用、`--test-threads=1`、批间串行、`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`、stdin `/dev/null`，全部 0 failed。T10 按 Task Definition 的 Test——两版 README 人工逐条对照 D9 与 `git diff` 检查。T8 按 Task Definition 的 Test——持锁 M19 分批全量（18 批；每批独立调用、批间串行、`--test-threads=1`、stdin `/dev/null`、记录退出码与计数、覆盖对账）。
- 跨任务/端到端：真实 lib/CLI 入口判定写闸门与 DDL 合同——`Database::execute_sql`/`execute_in_tx` 的 `SqlOutcome`/`SqlError`（含 `sqlstate`）/`DatabaseLocked` 文案、`Database::open_with_lock_wait`、`arm_ddl_commit_window`/`arm_add_column_narrowing_wait` 锚点、`Database::backup_to` 副本只读打开查行、DDL 执行后重开校验；不以墙钟 sleep 判定，新增测试均独立 TempDir、确定性场景；既有测试不弱化。
- M19 全量协议（T8）：锁路径 `<git-common-dir>/full-test.lock`（当前 `/home/daivy/projects/RTsql/.git/full-test.lock`），命令 `exec 9>"$(git rev-parse --git-common-dir)/full-test.lock"; flock 9`（阻塞等待至释放或用户取消；第一批前获取、持至末批、成功/失败/取消/中断释放；记录直接/等待）；实际 `ls tests/*.rs | sort` 得 N，B=ceil(N/12)，前 B×12−N 批 11 文件、其余 12 文件（当前 N=204 ⇒ 0 批 11 + 17 批 12），`--lib --bins` 单独批（B18）；每批一次独立 cargo 调用、`--test-threads=1`、批间串行、stdin `/dev/null`、`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`；逐批记录退出码与 `^test result: ` 计数；覆盖对账 missing/extra/duplicate 全 0；全量必须覆盖修复后最终树全部批次（B01–B18 全跑，不只补 B04 或沿用修复前结果）。
- 失败处理：按 M19 Runbook 单批复核一次并记录首跑失败；已知 open ISS109 不修复；旧默认语义断言仅在 R7 批准范围记录后更新并重跑受影响批次（目前无已知项）；产品缺陷/范围外问题停止并按 M20/M23 报告；DDL 合同断言不改；不启动第二个全量；不与 Lean 路线并发 cargo；锁被占用按 Runbook 等待，无法加锁或用户取消按停止条件停止。
- 验证记录：Act Response 写明实际命令、T9 RED/GREEN 与新增用例结果、T9-B01–B03 各批 passed/failed/ignored、T10 README 核对与 diff 结论、T8 锁获取结果与 18 批批次表/覆盖对账/目标与摘要行口径、T7 与 ISS110 的沿用结论、ISS111 修复证据与任何失败复核；Persisted Evidence 省略（none），不创建 `evidence/`。Lean：None（无形式化义务；不触 `formal/` 或 Lean 契约）。

**Gate 2 Readiness**

PASS（无 BLOCKED，无 SKIPPED）。审批来源：派发 goal 注入第 1 条（本次 goal 指令构成本次执行中「用户批准」检查点的批准；不扩大 goal 范围、不降低 Gate 2 检查标准）；M23 就地承载 ISS111 已由当前 change 的 Iteration Map 追加 Iteration 003 承载（不另建 change、不推回路线重排）；领域判断分叉（DDL 是否应进入 auto-commit 独占写闸门）已按 M24 向只读 `code-review` 专家咨询并采纳结论（design D9 与被替代方案已记录；临时报告已删除、worker 已释放）；范围与 proposal R5/R7、design D9、MS69 条目 Scope/Exit criteria 及 ISS111 处置范围一致；R5 文字未修改，D9 明确实现范围界定（见 Risks and Notes 供用户否决）；Iteration 000/001/002 已交付的 RTM 行沿用其既有结论；本 Iteration 受影响/新增 RTM 如下，无 `Missing`、无需求简化、既有 Persisted Evidence 为 none。Step 7 审查：无 TBD/TODO、无未批准需求裁剪、tasks/design/Cycle 一致、Current-State Evidence 来自实际代码与既有记录、Task Definitions 自包含、调用者/影响面/测试入口已定位、未改无关范围、Iteration Plan 覆盖全部任务并通过平衡审计、收尾验证分级明确、无身份证明/判定层。

| Requirement | Task | Test |
|---|---|---|
| R5（默认 RR/RC auto-commit DML/CALL 独占串行、ISS85；D9 界定 DDL 共享） | T4（交付保持）、T9 | `default_concurrency_test`（6 既有）、`single_writer_guard_test`、`concurrent_test`、`caller_operation_test`、`cross_db_dml_test`（T9-B02）；新增 `ddl_shared_gate_blocks_dml_explicit_tx` |
| R7（兼容、只读/Serializable/恢复/文档/全量） | T7（交付保持）、T9、T10、T8 | `ddl_layout_publication_test`（既有 2 RED 不改断言 + 新增 `create_index_during_inflight_narrowing_is_refused_by_narrowing`、`add_constraint_during_inflight_narrowing_is_refused_by_narrowing`、`drop_constraint_waits_out_inflight_narrowing`、`ddl_shared_gate_blocks_dml_explicit_tx`）、`ddl_rewrite_consistency_test`、`serializable_isolation_test`（+ `serializable_auto_commit_ddl_stays_exclusive`）、`backup_test`（+ `backup_waits_for_inflight_auto_commit_ddl`）、`readonly_session_test`、`encryption_test`、`diagnostics_wait_test`、T9-B01–B03；README 双语文档核对（T10）；T8 持锁 M19 分批全量（当前 N=204 ⇒ 18 批）全部 0 failed |
| R1/R2（ISS110 修复保持） | T7（已交付保持） | `readonly_session_test`（20/0/0）、`backup_cli_test`（6/0/0）、`backup_test`、`legacy_compat_test`、`table_statistics_test`、`diagnostics_wait_test`（沿用 Iteration 002 Act Response；T8 全量重跑覆盖） |
| R3/R4/R6（RR 冲突/毒化、写闸门交接、组账目保持） | T2/T3/T4（交付保持）、T9 | `default_isolation_test`、`serializable_isolation_test`、`single_writer_guard_test`、`explicit_tx_test`、`group_tx_session_test`、`statement_cancellation_test`（T9-B02/B03） |
| ISS111 | T9、T10、T8 | 既有两 DDL 合同用例不改断言转 GREEN；新增同源/边界/备份/Serializable 用例；T8 M19 18 批全量 0 failed + 覆盖对账 0；ISS111 关闭证据入 Act Response |

**Risks and Notes**

- R5 实现范围假设（公开，供用户否决）：R5 正文「auto-commit 写语句取独占写闸门」字面含 DDL；D9 按 ISS85 根因/验收子句与既有 MS37/MS40 产品合同将 RR/RC 独占范围界定为 6 个 DML/CALL 形状，9 个 DDL 形状取共享写闸门（仍与独占持有者/备份互斥），Serializable 保持全形状独占。若用户要求 R5 字面覆盖 DDL 独占，则与既有已验收 DDL 并发合同冲突，需用户在需求层裁定；当前按 M24 专家建议与 goal 授权推进，不静默改写 DDL 合同测试。
- 全局闸门粒度：共享 DDL 持闸期间所有 auto-commit DML/CALL 与显式事务首写按 `lock_wait_budget` 等待、超预算 `DatabaseLocked`（无 SQLSTATE）；这是库级单写闸门 + R5 独占 DML 的预期边界，不引入按表/并行写架构（I103 非本 change 范围）。
- 既有暴露面恢复（非 ISS111 新增，不阻塞）：无 `NarrowingState` 检查的 DDL 形状（CREATE TABLE/CTAS/CREATE VIEW/DROP VIEW/DROP INDEX/DROP TABLE/TRUNCATE）与在途窄化并发、`rename_table` 跨表 FK 快照注释前提、detached spawn 取消窗口（MS70/ISS102）、`ALTER TABLE ADD CONSTRAINT` 前置扫描先 `ensure_readable` 拒绝而非等待；若执行中复现实质缺陷按 M20/M23 报告 Issue 候选，不在本 Iteration 扩范围。
- 测试夹具与动态判定：新增同源/边界用例用零写闸门等待预算（`Database::open_with_lock_wait(..., Some(Duration::ZERO))`）使 RED 即时，既有两 RED 用例保持默认配置与断言不变；备份阻塞与 DDL 等待用既有锚点/`yield_now` 轮询，不依赖墙钟 sleep；每个用例独立 TempDir、`--test-threads=1` 安全。
- B05–B18 未执行目标可能暴露其它同源 DDL 并发断言或旧默认语义残留：T8 全量门会首次执行这些目标；若出现 DDL 合同回归或产品缺陷，按失败处理停止并回报 Plan/Issue 候选，不改 DDL 合同断言；若明确属 R7 批准的旧默认语义残留（目前无已知项）按记录改前/改后并重跑受影响批次。
- 锁与并发约束：T8 全量开始前取 `/home/daivy/projects/RTsql/.git/full-test.lock`（`flock 9` 阻塞等待策略按 `m19-batched-full-regression.md`），持有至 B18 结束；不启动第二个全量；不与 Lean 路线并发 cargo；不得在锁等待期间启动测试；M19 每批 8–12 目标、批间串行、`--test-threads=1`。
- 既有 open `ISS109`（`explicit_tx_test::rollback_of_update_then_delete_restores_pre_update_version` 偶发重复索引条目）：已执行批次未命中，全量若命中按既有处置（整批复核一次、不修复、不登记新 Issue）。
- ISS110/ISS111 的 Issue 文件与状态由 Recorder 维护（本 change 不修改）；Act Response 记录两份修复的文件/根因/验证证据供合入 master 后关闭；README/模块同步清单由 T10 与后续 docs-maintainer 按 D9/D7 清单同步。
- M24：D9 已咨询只读 `code-review` 专家并记录采纳结论/被替代方案；实施中若前提失效（需改 DDL 执行器/显式事务 DDL 语义/按表闸门/备份产物/测试断言或暴露新设计分叉），停止并返回 Plan 按 M24 重新咨询，不自行扩权。
- 停止条件：同一验证点连续失败 3 次或同一问题连续修复 3 次未解决按公共规则停止并回报；锁被占用按 Runbook 等待至释放或用户取消，无法加锁或用户取消按停止条件停止，不启动第二个全量。

## Act Response

- Status: blocked

### 实际改动

**T9（已完成，Gate 3 / Gate 4 通过；ISS111 修复）**

- `src/database.rs`：恢复 `Database::acquire_write_gate_shared`（`OwnedRwLockReadGuard`，同一 `lock_wait_budget`、同一 `"write gate held by another writer: <path>"` 的 `DatabaseLocked` 文案与 `sqlstate: None` 漏斗面）；更新 `write_gate` 字段与 `acquire_write_gate` 注释（默认 RR/RC 的 6 个 DML/CALL auto-commit 形状、显式事务、路由附加目标 DML 臂与 `backup_to` 停写窗口取独占；RR/RC 的 9 个 DDL auto-commit 形状取共享；Serializable 全部 15 写形状独占）。未改 `backup_to`、显式事务持有/释放注册表、锁序 `write_gate → session_gate`。
- `src/pipeline.rs`：
  - `write_plan_kind` 仍为 15 写变体单源，返回 `WritePlanKind { name, class }`（`WritePlanClass::{Data, Ddl}`）：6 个 DML/CALL 形状（INSERT、UPSERT、INSERT SELECT、UPDATE、DELETE、CALL）归 `Data`，9 个 DDL 形状（CREATE TABLE、CREATE TABLE AS SELECT、CREATE INDEX、ALTER TABLE、DROP INDEX、TRUNCATE、CREATE VIEW、DROP VIEW、DROP TABLE）归 `Ddl`；不另建第二份形状清单。
  - `readonly_rejection` 消费 `kind.name`，15 形状的 25006 文案与 SQLSTATE 逐字不变，仍先于闸门/写入。
  - `AutoCommitWriteGate` 恢复 `Shared`（`OwnedRwLockReadGuard`）/`Exclusive`（`OwnedRwLockWriteGuard`）两持有类，`acquire(db, isolation, kind)` 按形状类别 + 会话主库隔离级别分派：`Data` 全隔离级别独占；`Ddl` 仅 `Serializable` 独占、默认 RR 与 RC 共享。守卫随语句作用域持至语句事务提交/回滚完成返回。
  - 主库叶 `execute_stage_routed_gated` 经 `write_plan_kind(&plan)` 分派；`WriteGatePolicy::Held`（InsertSelect 归一递归）仍不重取；路由附加目标 DML 臂经同一 `write_plan_kind` 分类保持独占；显式事务首写叶与参与库登记仍取独占并持至事务终结，显式事务内 DDL 语义与 `first_write_permitted` 校验未改；CALL/CTAS 不产生嵌套重取。
- 测试（全部落在既有文件，`tests/*.rs` 保持 N=204；既有 DDL 合同两用例断言逐字未改）：
  - `tests/ddl_layout_publication_test.rs`：`setup` 抽出 `setup_with_lock_wait(dir, lock_wait)`（`open_with_lock_wait(..., RepeatableRead, None, lock_wait)`，`None` 与原 `Database::open` 等价；新用例使用 `Some(Duration::ZERO)`）；新增 `ddl_shared_gate_blocks_dml_explicit_tx`、`create_index_during_inflight_narrowing_is_refused_by_narrowing`、`add_constraint_during_inflight_narrowing_is_refused_by_narrowing`、`drop_constraint_waits_out_inflight_narrowing`。
  - `tests/serializable_isolation_test.rs`：新增 `serializable_auto_commit_ddl_stays_exclusive` 与 `park_at_commit_window` 辅助/imports。
  - `tests/backup_test.rs`：新增 `backup_waits_for_inflight_auto_commit_ddl` 与 `park_at_commit_window` 辅助/imports。
- 未修改 `NarrowingState`/令牌/等待/`ensure_readable`、DDL 执行器、`backup_to`、`readonly_rejection` 语义、显式事务内 DDL 语义、页/WAL/恢复/checkpoint/文件格式、项目级产物；无新依赖、身份证明机制、判定层、专用脚本或 `evidence/`。

**T10（已完成，人工核对通过；README 同步）**

- `README.md` 与 `README.zh-CN.md` 同步（仅此两文档改动）：
  - `Single-writer sessions` / `单写者会话` 段：显式事务首写独占并持至终结；auto-commit DML/CALL 六形状在所有隔离级别独占串行（并发同行自增、同主键并发插入一成一 `Duplicate key`）；默认 RR/RC 的 auto-commit DDL 九形状取共享写闸门，与 auto-commit DML/CALL、显式事务首写、`backup` 停写窗口互斥，DDL 之间按既有按表窄化合同并发（同表在途窄化按既有合同拒绝或等待、拒绝读该表、跨表不受影响）；Serializable 全部 auto-commit 写语句含 DDL 独占；路由附加目标改为 DML 写语句独占。
  - MVCC 特性行与 `Known limitations` / `已知限制` 段同步相同区分，保留 RR begin 快照/40001 毒化/ROLLBACK、RC 语句视图、Serializable 保守全局首写判据、`DatabaseLocked`、读不取闸门（Known limitations 保留）与 DDL 不在 RR/Serializable 保证内等既有保证。
- 核对方式与结果：读取 `git diff -- README.md README.zh-CN.md` 逐条对照 design D9 的四点（DML/CALL 全隔离级别独占、RR/RC DDL 共享且与独占持有者互斥、Serializable 含 DDL 独占、读不取闸门）与既有 D7/D8 保证；两版语义一致，无遗漏、无夸大（未声称 DDL 可绕过 DML/显式事务/备份或承担快照隔离）。
- 模块边界同步清单（供后续 `docs-maintainer`，本分支未编辑项目级文件）：核对当前 `MOD01-database.md`、`MOD02-pipeline.md`、`MOD05-storage.md` 仍描述 D9 之前合同，需按 design D9「收尾同步清单增补」更新——`MOD02`：auto-commit 写闸门按形状+隔离级别分派（默认 RR/RC 的 DML/CALL 独占、DDL 共享并与独占持有者互斥；Serializable 全写形状独占；显式事务首写、路由附加 DML 目标、只读 25006 面不变；既有按表窄化合同保持）；`MOD01`：库级写闸门同时提供独占与共享预算等待（同一 `DatabaseLocked` 面），`backup_to` 停写窗口与共享 DDL 互斥；`MOD05`：`NarrowingState` 令牌/等待/read-refusal 合同在 RR/RC auto-commit DDL 并发下继续生效。
- `ISS111` 关闭证据（供后续 `experience-recorder` 在合入 master 后关闭）：修复见 T9 `src/database.rs` 的 `acquire_write_gate_shared` 与 `write_plan_kind` 类别派生、`src/pipeline.rs` 的 `AutoCommitWriteGate` 分派；测试证据见下「验证」T9 RED/GREEN、三批定向回归与 T8 B04/B14/B01 通过记录；未编辑 Issue 文件。

**T8（受阻；未完成，已记录 Issue 候选）**

- 产品代码/测试未新增改动（T8 仅执行验证）；在最终树（T9/T10 改动之后）执行 M19 18 批；B12 暴露前置产品回归（非 T9 引入），按失败处理停止并保留任务，实际完整批次表与失败复核见下。

### 与计划的偏差

- T9 新增测试落点按 Task Definition 允许范围放在既有文件（`serializable_isolation_test.rs` 与 `backup_test.rs` 各自新增 1 用例，`ddl_layout_publication_test.rs` 新增 4 用例），`tests/*.rs` 保持 N=204；`setup` 抽出 `setup_with_lock_wait` 为等价打开封装（`None` 保持原行为）。
- T9 验证期间 `readonly_rejection` 仅改为读取 `kind.name`，25006 文案/SQLSTATE 不变；现有 `DDL` 合同两用例断言未改且转 GREEN。
- T8 首跑 B06（`e2e_test::e5_concurrency_lock_journey` 时间竞态）与 B12（`recovery_committed_tombstone_test::commit_after_midtx_checkpoint_survives_crash` 确定性失败）非零退出，cargo 在首个失败目标后中止该批后续目标；按 M19 Runbook 单用例复核与整批复核一次后：B06 复核通过按通过计并记录首跑失败；B12 复核仍失败，停止 T8（T8 未完成）。
- 流程偏差（如实记录）：T9 失败后的两个定向单用例复核（`e2e_test::e5_concurrency_lock_journey` 与 `recovery_committed_tombstone_test::commit_after_midtx_checkpoint_survives_crash`）曾被编排在同一时刻的两条工具调用中并发启动，违反 M19 顺序执行约束；后续所有调用与 T8 18 批、B06/B12 整批复核均严格单次串行，未并行启动。
- T8 主轮 18 批在 `exec 9>$(git rev-parse --git-common-dir)/full-test.lock; flock -n 9` 成功直接获锁后完整走完 B01–B18 并释放锁；按 M19 失败处理执行的 B06/B12 整批复核是定向复核（不在 18 批主轮内），在锁释放后进行，两批复核均单次独立 `cargo test … -- --test-threads=1` 串行调用。
- 基线诊断：为区分 B12 失败是否由 T9 引入，临时 `git stash` 后在当前 worktree 分离检出 master 基点 `9a4bcdd` 运行同一单用例（结果 1 passed / 0 failed），再恢复分支 `changes/2026-12-21-ms69-default-isolation-concurrency` 与工作区（`git diff` 与备份逐字一致，`git status` 7 个改动文件）；未访问或修改主仓库 `/home/daivy/projects/RTsql` 工作区与 Lean worktree。
- 未改 `Plan Context` 与 `Plan Review`；未创建 `evidence/`（Persisted Evidence 省略，none）。

### 阻塞交接

- Discovered at: T8 / M19 分批全量 B12（`tests/recovery_committed_tombstone_test.rs::commit_after_midtx_checkpoint_survives_crash`）/ Gate 4（触发 Gate 5）。
- Expected vs Actual：Plan 预期最终树 18 批（N=204，B=17，short=0；B01–B17 各 12 文件 + B18 `--lib --bins`）全部退出码 0 且 failed 0、覆盖对账 missing/extra/duplicate 全 0。实际锁直接获得并持至 B18 结束；16 批退出 0 且 0 failed（B01–B05、B07–B11、B13–B18，其中 B03 2 ignored、B18 1 ignored）；B06 首跑退出 101、已执行 2 目标 32 passed / 1 failed / 0 ignored、后 10 目标未执行；B12 首跑退出 101、已执行 6 目标 81 passed / 1 failed / 0 ignored、后 6 目标未执行。B06 单用例复核 1/0/0、整批复核 12 目标 195/0/0（退出 0，首跑失败按 Runbook 计通过并保留记录）；B12 单用例复核 0/1/0（退出 101）与整批复核 6 目标 81/1/0（退出 101）仍失败，B12 尾 6 目标（`recovery_e2e_test`、`recovery_error_surface_test`、`recovery_replay_convergence_test`、`recovery_tail_persistence_test`、`recovery_test`、`recovery_unfinished_transaction_test`）未执行。全量 Gate 未通过。
- B12 失败定位与根因证据：失败用例 `commit_after_midtx_checkpoint_survives_crash` 在 `tests/recovery_committed_tombstone_test.rs:609` 断言 `count(&db, "t") == 1` 得 `left: 0, right: 1`（报错文案 `only the inserted row survives`），单用例复核退出 101（0.03s 级别，稳定复现），整批复核同点同失败（`recovery_committed_tombstone` 前 5 目标通过、17 passed / 1 failed）；用例流程为第一次打开 `CREATE TABLE t/u` + `INSERT t(1,10)` 后正常关闭，第二次打开显式事务 `INSERT t(2,20)` + `DELETE t(1)` → 事务内 `db.checkpoint()` → `commit(tx)` → `crash(db)`（`wal_buffer.shutdown()` 后 drop，不 close），重开后 `SELECT COUNT(*) FROM t` 得到 0。基线对照：在未包含 T9 改动的分支 HEAD `859f00b`（先暂存 T9/T10 工作区全部 7 个改动文件）运行同一单用例仍退出 101（0 failed 以外同 `left: 0/right: 1`）；在 master 基点 `9a4bcdd` 运行同一单用例通过（1 passed / 0 failed / 0 ignored）。因此该失败是 MS69 分支既有提交（`966a071`..`1979fbe`，Iteration 000–002 范围）引入的确定性产品回归，非 T9 写闸门改动引入，也非 R7 批准的旧默认语义断言；修复需改产品代码（可能涉及默认 RR 快照/commit/checkpoint/恢复路径），不在当前 Iteration 003 的 T9/T10/T8 执行依据与停止条件内。
- B06 首跑失败记录：`e2e_test::e5_concurrency_lock_journey` 在 `tests/e2e_test.rs:970` 断言 `elapsed >= 800ms`，首跑记录 `elapsed: 20.593352ms`，是 `hold_lock` 后台线程尚未取得文件锁时 CLI 已打开成功的时间竞态；单用例复核与整批复核均通过（B06 整批 195/0/0）。该用例属既有时间敏感夹具，与 T9 写闸门无关，按 M19 复核通过计通过并记录首跑失败；同 ISS106 类测试不稳风险，未登记新 Issue。
- Impact: T8 M19 全量门未满足；18 批中 1 批确定性失败（B12）且其尾 6 目标未执行，另有 B06 首跑偶发失败（复核通过）；全量未达到全部批次 0 failed，不能声明 T8/全量通过。T9（ISS111 修复）与 T10（README 同步）本身通过定向 RED/GREEN、三批定向回归与最终全量中受影响目标（B04/B14/B01 等含新增用例）验证。
- Completed/Partial/Not started：T9 全部完成（实现、先行 RED→GREEN、三批定向回归）；T10 全部完成（中英文 README 同步与人工逐条核对、模块同步清单核对记录）；T8 部分完成（锁获取/释放、18 批执行、B06 复核通过、B12 首跑/复核/基线对照与批次表/对账记录），T8 全量门未完成、B12 后 6 目标未执行、收尾未通过；未创建 `evidence/`，未编辑项目级产物。
- Resume condition: 调度器按 M20/M23 派 `experience-recorder` 登记 B12 确定性回归 Issue；由 `plan` 决定承载位置（在既有 change 追加 Iteration/Cycle 或按路线安排修复），修复须保留默认 RR 快照/40001 合同与恢复语义，不得弱化既有测试断言；修复后重新完整重跑 B12 及受影响目标，并在最终树重新完整执行 M19 18 批全量（全部退出码 0、failed 0、覆盖对账 0、持锁至末批）后由 `plan` Review 当前 Cycle；T9/T10 既有结论在代码/测试未变部分可沿用。

### 自检

- Gate 3 任务级短表（T9/T10）：
  - 需求符合：默认 RR/RC 6 个 DML/CALL 形状独占串行保持（ISS85/R5），9 个 DDL 形状恢复共享写闸门并与 auto-commit DML/CALL、显式事务首写、`backup_to` 停写窗口互斥；Serializable 全部 15 写形状独占；显式事务首写/路由附加 DML 目标/`WriteGatePolicy::Held` 递归/只读 25006 与 `DatabaseLocked` 错误面保持；`NarrowingState`/DDL 执行器/备份产物/页 WAL 格式不变；测试覆盖 D9 验证矩阵全项（既有两 RED 不改断言转 GREEN；CREATE INDEX/ADD CONSTRAINT/DROP CONSTRAINT 同源语义；DML/显式事务与共享 DDL 互斥；备份等待；Serializable DDL 独占；M13/锁序；只读 25006 由定向回归与既有用例覆盖）。
  - 测试：T9 同源新用例实现前观察 RED（3 个均以 `DatabaseLocked` 错误失败），边界/备份/Serializable 用例实现前观察保持类 GREEN 并实现后仍 GREEN；既有两 RED 在实现后转 GREEN（断言不动）。测试走真实 lib 入口（`Database::open_with_lock_wait`/`execute_sql`/`execute_in_tx`/`backup_to`/`open_readonly`、`arm_ddl_commit_window`/`arm_add_column_narrowing_wait` 真实锚点），无墙钟 sleep 判定，每例独立 `TempDir`，零预算用于确定性失败，无默认并行度；M13（未新增跨 await `std::sync::Mutex`）、M19（`--test-threads=1`）、M22（无新增 `println!`/`eprintln!`）遵守。
  - 计划内/代码：diff 仅计划允许文件（`src/database.rs`、`src/pipeline.rs`、既有测试、两份 README）；无新增依赖/身份证明机制/判定层/专用脚本/`evidence/`；无编译警告（仅既有 `~/.cargo/config` 弃用提示）；锁序 `write_gate → session_gate` 与 `WriteGatePolicy` 不重取保持；`readonly_rejection` 文案/SQLSTATE 逐字保持；`write_plan_kind` 为 15 变体单源，未引入第二份 15 臂清单。
  - 自检发现与处理：无 Critical/Important 发现；`backup_test.rs` 新测试变量 `mut` 警告在首次编译后删除；无遗留 Minor（B12 为范围外前置产品回归，已按阻塞交接记录；B06 首跑时序问题按 Runbook 复核并记录）。
- T10 自检：README 中英文语义一致、diff 仅涉及 D9 写闸门适用面三处段落；未改项目级文件/模块条目/Issue；模块同步清单核对结论见实际改动 T10。
- T8 结构自检：`git diff` 未触及页格式/文件头/WAL 记录/恢复重放/`CheckpointManager::checkpoint` 九步/`Database::backup_to` 产物形态/显式事务内 DDL 语义/项目级文档；`tests/*.rs` N=204；未创建 `evidence/`；未改 `Plan Context`/`Plan Review`；工作区最终仅 7 个改动文件 + 本 Act Response 所在 Cycle 文件待提交。

### 验证

环境：Linux x86_64 WSL2；cargo/rustc 1.99.1；所有测试调用使用 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`、`--test-threads=1`、stdin `/dev/null`，批间串行；定向测试未取全量锁，T8 全量按 M19 取仓库级排他锁。

- T9 既有 RED（实现前，HEAD `859f00b` 工作区含新测试）：
  - `cargo test --test ddl_layout_publication_test concurrent_same_table_ddl_is_refused -- --test-threads=1` → 退出 101，0 passed / 1 failed（5.07s，`tests/ddl_layout_publication_test.rs:647` 得 `database is locked: write gate held by another writer`，`sqlstate: None`）。
  - `cargo test --test ddl_layout_publication_test add_column_waits_out_inflight_narrowing_and_reopen_matches -- --test-threads=1` → 退出 101，0 passed / 1 failed（5.08s，辅助 `:812` 前得 `DatabaseLocked`）。
- T9 新增用例实现前：
  - `cargo test --test ddl_layout_publication_test create_index_during_inflight_narrowing_is_refused_by_narrowing -- --test-threads=1` → 退出 101，0 passed / 1 failed（0.09s，`CREATE INDEX` 被 `DatabaseLocked` 拦截而非 `ensure_readable` 点名拒绝）。
  - `cargo test --test ddl_layout_publication_test add_constraint_during_inflight_narrowing_is_refused_by_narrowing -- --test-threads=1` → 退出 101，0 passed / 1 failed（0.11s，`DatabaseLocked`）。
  - `cargo test --test ddl_layout_publication_test drop_constraint_waits_out_inflight_narrowing -- --test-threads=1` → 退出 101，0 passed / 1 failed（0.08s，`DROP CONSTRAINT` 在窄化等待锚点前结束，`DatabaseLocked`）。
  - 保持类用例实现前（均退出 0）：`ddl_shared_gate_blocks_dml_explicit_tx` 1/0/0（0.10s）；`serializable_auto_commit_ddl_stays_exclusive` 1/0/0（0.02s）；`backup_waits_for_inflight_auto_commit_ddl` 1/0/0（0.30s）。
- T9 GREEN（实现后，同命令逐条独立调用）：
  - 既有两用例：`concurrent_same_table_ddl_is_refused` 1/0/0（1.03s）、`add_column_waits_out_inflight_narrowing_and_reopen_matches` 1/0/0（0.11s），断言未改。
  - 同源新增用例：`create_index_during_inflight_narrowing_is_refused_by_narrowing` 1/0/0（0.10s，返回点名 `'t'`/`in-flight`/`read refused` 的窄化拒绝）、`add_constraint_during_inflight_narrowing_is_refused_by_narrowing` 1/0/0（0.08s，同型点名拒绝）、`drop_constraint_waits_out_inflight_narrowing` 1/0/0（0.09s，到达 `arm_add_column_narrowing_wait` 锚点、目录不变、放行后两 DDL 成功且约束移除）。
  - 边界/备份/Serializable 用例：`ddl_shared_gate_blocks_dml_explicit_tx` 1/0/0（0.08s，DDL 在途阻塞 auto-commit DML 与显式事务首写 `DatabaseLocked`/`sqlstate: None`；显式事务独占阻塞 auto-commit DDL，回滚后重试成功）、`serializable_auto_commit_ddl_stays_exclusive` 1/0/0（0.01s）、`backup_waits_for_inflight_auto_commit_ddl` 1/0/0（0.02s，等待期间不产出目标文件，放行后备份成功、副本 5 行、源库 5 行）。
- T9 定向回归（T9-B01–B03，每批一次独立 `cargo test … -- --test-threads=1`、批间串行、不取全量锁）：
  - T9-B01（10 目标：`ddl_layout_publication_test`、`ddl_rewrite_consistency_test`、`ddl_catalog_transactional_test`、`ddl_crash_recovery_test`、`alter_table_test`、`alter_constraint_evolution_test`、`rename_table_test`、`truncate_test`、`ctas_test`、`statement_cancellation_test`）：退出 0；10 条摘要行，逐目标 passed 19 个/…（日志摘要行依次为 11、21、17、3、6、23、9、10、9、7），合计 **116 passed / 0 failed / 0 ignored**。
  - T9-B02（10 目标：`default_concurrency_test`、`default_isolation_test`、`serializable_isolation_test`、`single_writer_guard_test`、`isolation_level_test`、`explicit_tx_test`、`concurrent_test`、`caller_operation_test`、`caller_operation_tx_test`、`cross_db_dml_test`）：首跑退出 101，7 条摘要行，合计 **91 passed / 1 failed / 0 ignored**；失败为已知 open ISS109 `explicit_tx_test::rollback_of_update_then_delete_restores_pre_update_version`（`explicit_tx_test` 20/1/0，后 3 目标未执行）。按既有处置单用例复核 `explicit_tx_test rollback_of_update_then_delete_restores_pre_update_version` → 退出 101，0/1/0（`left: [[Number(1),String("a")],[Number(1),String("a")]]`，与 ISS109 已知重复索引条目一致）；整批复核（10 目标一次独立调用）→ 退出 0，10 条摘要行依次 15、7、10、19、6、14、21、9、19、18，合计 **138 passed / 0 failed / 0 ignored**，按 Runbook 复核通过并记录首跑/复核与 ISS109。
  - T9-B03（9 目标：`backup_test`、`backup_cli_test`、`readonly_session_test`、`insert_select_test`、`busy_timeout_test`、`database_file_lock_test`、`group_tx_session_test`、`diagnostics_wait_test`、`encryption_test`）：退出 0；9 条摘要行，依次 6、7、18、8、6、15、9、12、20，合计 **101 passed / 0 failed / 0 ignored**。
- T10 人工核对：`git diff -- README.md README.zh-CN.md` 仅含三处段落同步；逐条对照 D9 四点与既有 D7/D8 保证，两语言一致、无遗漏/弱化/夸大；`git diff --name-only` 不含 `.agents/docs/`、milestones、全局 tasks、SNAPSHOT、M/I/R、Issue；模块同步清单核对结论已记录于 T10（待后续 docs-maintainer 更新 MOD01/MOD02/MOD05）。
- T8 M19 分批全量（执行时实际 `ls tests/*.rs | sort` N=204，B=ceil(204/12)=17，short=0；B01–B17 各 12 文件 + B18 `--lib --bins` = 18 批）：
  - 全量验证：直接获得锁（`exec 9>"$(git rev-parse --git-common-dir)/full-test.lock"`，`flock -n 9` 成功；路径 `/home/daivy/projects/RTsql/.git/full-test.lock`），锁持至 B18 结束；结果：**未通过**——B06 首跑失败（复核通过）、B12 首跑与整批复核均失败，12 批退出 0、2 批退出 101，末 6 目标未执行；B18 结束后 `flock -u 9` + 关闭 fd 释放锁，后续探测锁文件可用。主轮 18 批前 `pgrep -fa 'cargo (test|build)'` 为空（未与 Lean 路线并发 cargo）。
  - 批次表（首跑主轮；目标按清单顺序）：

    | 批号 | 目标清单 | 退出码 | 摘要行 | passed/failed/ignored |
    |---|---|---|---|---|
    | B01 | add_column_constraint_test, aggregate_extension_test, aggregate_output_shape_test, aggregate_test, alter_constraint_evolution_test, alter_table_test, attach_session_test, auto_increment_test, backup_cli_test, backup_test, btree_merge_test, btree_scale_test | 0 | 12 | 151/0/0 |
    | B02 | btree_split_test, btree_test, busy_timeout_test, cache_perf_test, caller_operation_test, caller_operation_tx_test, catalog_bounded_read_test, catalog_durability_test, chain_join_test, check_command_test, checkpoint_command_test, checkpoint_redo_reduction_test | 0 | 12 | 107/0/0 |
    | B03 | checkpoint_skip_test, checkpoint_test, cli_main_profiling_test, cli_session_test, cli_test, composite_index_lifecycle_test, composite_index_runtime_test, concurrent_test, connection_limit_test, constraint_enforcement_test, cross_db_dml_test, cross_db_query_test | 0 | 12 | 321/0/2 |
    | B04 | crypto_off_build_test, ctas_test, cte_test, data_page_bounded_read_test, database_file_lock_test, datetime_function_test, datetime_type_test, ddl_catalog_transactional_test, ddl_crash_recovery_test, ddl_layout_publication_test, ddl_rewrite_consistency_test, decimal_blob_test | 0 | 12 | 131/0/0 |
    | B05 | default_concurrency_test, default_declaration_test, default_isolation_test, default_precheck_test, derived_scan_alias_test, diagnostics_comparison_test, diagnostics_facade_test, diagnostics_statement_test, diagnostics_wait_test, dml_tombstone_abandon_window_test, dml_tx_id_test, drop_persistence_test | 0 | 12 | 123/0/0 |
    | B06 | drop_table_free_test, e2e_test, encryption_test, executor_test, explain_test, explicit_tx_test, expression_e2e_test, file_header_test, file_storage_io_test, foreign_key_test, free_page_lifecycle_test, full_table_dml_test | 101 | 2 | 32/1/0（`e2e_test::e5_concurrency_lock_journey` 失败，后 10 目标未执行） |
    | B06 复核 | 同 B06 12 目标一次独立调用 | 0 | 12 | 195/0/0（复核通过，按 Runbook 计通过并记录首跑失败） |
    | B07 | gc_test, group_by_expr_test, group_commit_protocol_test, group_recovery_test, group_statement_matrix_test, group_tx_session_test, hash_join_build_side_test, import_input_surface_test, index_key_encoding_evaluation_test, index_manager_test, index_page_ownership_stack_overflow_test, index_page_ownership_test | 0 | 12 | 88/0/0 |
    | B08 | index_range_routing_test, index_read_bounded_read_test, index_write_atomicity_test, insert_column_list_test, insert_select_test, isolation_level_test, join_output_resolution_test, join_reorder_test, join_test, key_type_conformance_test, keyless_eq_routing_test, keyless_row_test | 0 | 12 | 109/0/0 |
    | B09 | legacy_compat_test, library_dump_restore_test, limit_test, memory_db_test, ms53_allocator_measure, ms53_copy_measure, mvcc_abort_test, mvcc_commit_test, mvcc_record_test, mvcc_tombstone_visibility_test, nested_loop_join_test, network_protocol_test | 0 | 12 | 83/0/0 |
    | B10 | network_server_test, no_from_select_test, non_int_pk_persistence_test, non_int_pk_recovery_test, non_int_primary_key_test, non_int_secondary_index_test, non_int_unique_constraint_test, order_by_alias_sort_test, outer_join_test, overflow_page_test, param_binding_test, parser_test | 0 | 12 | 134/0/0 |
    | B11 | pg_extended_test, pg_integration_test, pg_messages_test, pg_protocol_test, pipeline_test, plan_cache_test, plan_exec_test, planner_test, predicate_test, prefetch_test, prepared_statement_test, projection_expression_test | 0 | 12 | 248/0/0 |
    | B12 | projection_test, pushdown_test, query_memory_test, readonly_session_test, recovery_bounded_read_test, recovery_committed_tombstone_test, recovery_e2e_test, recovery_error_surface_test, recovery_replay_convergence_test, recovery_tail_persistence_test, recovery_test, recovery_unfinished_transaction_test | 101 | 6 | 81/1/0（`recovery_committed_tombstone_test::commit_after_midtx_checkpoint_survives_crash` 失败，后 6 目标未执行） |
    | B12 复核 | 同 B12 12 目标一次独立调用 | 101 | 6 | 81/1/0（同点同失败；后 6 目标仍未执行） |
    | B13 | recovery_wal_convergence_test, recursive_differential_test, recursive_query_test, release_durability_precondition_test, release_path_bounded_read_test, rename_table_test, result_consumption_test, runtime_test, scalar_function_test, scalar_subquery_comparison_test, schema_persistence_test, secondary_index_equality_test | 0 | 12 | 135/0/0 |
    | B14 | secondary_index_test, select_distinct_test, self_join_test, serializable_isolation_test, serve_test, session_lifecycle_test, set_operations_test, single_writer_guard_test, sort_merge_join_test, sort_test, sql_differential_test, statement_cancellation_test | 0 | 12 | 174/0/0 |
    | B15 | storage_test, string_index_runtime_test, string_index_sql_test, string_secondary_index_test, structural_property_test, subquery_alias_binding_test, subquery_test, subset_insert_test, sync_loader_test, system_table_test, table_alias_resolution_test, table_manager_test | 0 | 12 | 163/0/0 |
    | B16 | table_statistics_test, truncate_test, tx_statement_test, typed_api_test, typed_batch_write_test, update_expression_test, update_index_maintenance_test, upsert_test, value_test, version_chain_test, view_test, visibility_test | 0 | 12 | 168/0/0 |
    | B17 | wal_auto_checkpoint_test, wal_buffer_test, wal_handle_test, wal_integration_test, wal_pair_integrity_test, wal_record_test, wal_recovery_large_test, wal_writer_test, window_function_test, write_failure_state_test, write_path_slot_bounds_test, write_type_conformance_test | 0 | 12 | 108/0/0 |
    | B18 | `--lib --bins`（lib + bin 两条摘要） | 0 | 2 | 630/0/1（lib 630/0/1、bin 0/0/0） |

  - 主轮合计（首跑 18 批）：**2986 passed / 2 failed / 3 ignored**，190 条 `test result:` 摘要行；16 批退出 0，B06/B12 退出 101。复核后：B06 补齐 12 目标 **195/0/0**；B12 复核仍 **81/1/0**（6 条摘要行）。
  - 失败明细：B06 首跑 `e2e_test::e5_concurrency_lock_journey`（`tests/e2e_test.rs:970` `waiter should have blocked until release (elapsed: 20.593352ms)`），单用例复核通过、整批复核通过；B12 首跑与复核 `recovery_committed_tombstone_test::commit_after_midtx_checkpoint_survives_crash`（`:609` `assertion left == right failed: only the inserted row survives; left: 0, right: 1`），基线 `859f00b` 同样失败、master `9a4bcdd` 通过。
  - 覆盖对账（执行时实际文件集合 N=204 为基准）：
    - 批次分组/计划清单：204 个文件在 B01–B17 各 12 个字典序切片中恰好出现一次，B18 为 `--lib --bins`；分组清单 missing 0 / extra 0 / duplicate 0。
    - 实际执行覆盖：主轮 B06 尾 10 目标与 B12 尾 6 目标因 cargo 首个失败中止未执行；B06 整批复核补齐其 10 目标后，仍缺 B12 的 6 个目标（`recovery_e2e_test`、`recovery_error_surface_test`、`recovery_replay_convergence_test`、`recovery_tail_persistence_test`、`recovery_test`、`recovery_unfinished_transaction_test`）→ 执行覆盖 missing **6** / extra **0** / duplicate **0**（重复为复核目的，不计入清单重复）；因此不得声明全量覆盖完整。
    - 口径：完整目标数 = 204 个文件目标 + `--lib --bins` 批（lib、bin 两目标）= **205 目标**；完整摘要行 = 204 个文件各 1 条 + lib 1 条 + bin 1 条 = **206 条**（冒号后带一个空格的 `^test result: `）。主轮实际 190 条摘要行（188 个文件目标 + lib/bin 2 条）；B06 复核新增 10 条（补齐原未执行的 10 文件目标）⇒ 不同目标已执行 **198 个文件目标 + lib/bin = 199 目标 / 200 条摘要行**；B12 6 个目标未执行 ⇒ 缺 6 目标 / 6 条摘要行。
  - 既有 open `ISS109`：T9-B02 首跑命中，整批复核通过（见上）；T8 B06 的 `explicit_tx_test` 在复核中通过；不修复、不登记新 Issue。未发现其他未解释失败。
- Persisted Evidence：省略（none），未创建 `evidence/` 目录。
- Lean：None（未改 `formal/` 或 Lean 契约；未触碰 Lean worktree）。

### Experience Candidates

- Issue（当前 Cycle 范围外实质产品回归，按 M20/M23 交 `experience-recorder` 登记，编号由 Recorder 分配）：`tests/recovery_committed_tombstone_test.rs::commit_after_midtx_checkpoint_survives_crash`（`:584-609`）在 MS69 分支确定性失败——第一次打开建 `t(id PK, v)` 插 `(1,10)` 后正常关闭；第二次打开显式事务 `INSERT t(2,20)` + `DELETE t(1)` → 事务内 `db.checkpoint()` → `commit(tx)` → `crash(db)`（`wal_buffer.shutdown()` 后 drop）→ 重开 `SELECT COUNT(*) FROM t` 得 `left: 0`、期望 `right: 1`（已插入行与删除行都不可见/不存在）。复现：单用例复核 0/1 failed（退出 101，`:609`），B12 整批复核 81/1 failed（退出 101），未含 T9 改动的分支 HEAD `859f00b` 同样 0/1 failed，master `9a4bcdd` 同用例 1/0 passed；说明引入点在 `966a071`..`1979fbe`（MS69 Iteration 000–002）而非 Iteration 003 T9/T10。相关路径：`src/database.rs::checkpoint`/`checkpoint_under_session_gate`、`src/transaction/manager.rs` 提交/快照/`statement_view`、`src/storage/buffer_pool.rs` 可见性快路径、`src/pipeline.rs` RR 快照映射与恢复路径；需由修复承载单元定位根因并补确定性回归。证据记录于本 Act Response 阻塞交接与验证；未创建 `evidence/`。
- Runbook：None（M19 分批与持锁操作按既有 Runbook 执行，无新增可复用操作流程候选）。
- 已知测试不稳观察（不单独登记 Issue）：`tests/e2e_test.rs::e5_concurrency_lock_journey` 首跑 20.59ms 时间竞态失败、复核两次通过，与既有 open ISS106 的固定 sleep/墙钟风险同类；按 M19 Runbook 计通过并保留记录。

### 未解决问题

- T8 全量门被 `recovery_committed_tombstone_test::commit_after_midtx_checkpoint_survives_crash` 确定性失败阻塞（B12 复核仍 81/1/0、尾 6 目标未执行），需按 M20/M23 登记 Issue 并决定承载修复与最终树完整重跑 18 批；当前 Cycle 不能声明 T8 完成。
- 既有 open `ISS109`（`explicit_tx_test::rollback_of_update_then_delete_restores_pre_update_version` 偶发重复索引条目）在 T9-B02 首跑命中、复核通过；按既有处置不修复、不登记新 Issue，继续 open。
- 中英文 README 已同步；`MOD01-database.md`/`MOD02-pipeline.md`/`MOD05-storage.md` 等模块条目与 `ISS111`/`ISS110` 关闭由后续 `docs-maintainer`/`experience-recorder` 按 design D9/D8 清单同步（本分支未编辑项目级产物）。
- 需用户/Plan 决定事项：`commit_after_midtx_checkpoint_survives_crash` 回归的承载位置与修复范围（超出本 Iteration 003 既定 T9/T10/T8 执行依据，不自行扩权修复）。

## Plan Review
