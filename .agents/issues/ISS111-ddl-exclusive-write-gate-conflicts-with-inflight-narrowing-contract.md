# auto-commit 独占写闸门覆盖 DDL，与既有 DDL 在途窄化并发合同冲突

- Status: closed
- Filed: 2026-12-21
- Source: MS69 change worktree `/home/daivy/projects/RTsql-changes/2026-12-21-ms69-default-isolation-concurrency` 的 `.agents/changes/2026-12-21-ms69-default-isolation-concurrency/iterations/002-iss110-missing-watermark/000-initial.md`「Act Response」（Status: blocked，提交 `1979fbe`）「阻塞交接」「验证」「Experience Candidates」；由用户 goal 2026-12-21「以agent派发的形式继续规划处理，要求遵守各种规范，处理中途发现的iss」按 M20/M23 派发 `experience-recorder` 登记。
- Environment: Linux x86_64（WSL2），cargo/rustc 1.99.1。证据现场为 MS69 change worktree `/home/daivy/projects/RTsql-changes/2026-12-21-ms69-default-isolation-concurrency`（分支 `changes/2026-12-21-ms69-default-isolation-concurrency`，基点 master `9a4bcdd`，HEAD `1979fbe`，引入提交 `97d45ad`）。主仓库 master `225e830` 不含 MS69 改动，本缺陷仅存在于未合并的 MS69 分支；测试目标 `tests/ddl_layout_publication_test.rs`（`#![cfg(feature = "network")]`），验证为 M19 串行分批（`--test-threads=1`、`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`、stdin `/dev/null`），全量验证持仓库级排他锁 `/home/daivy/projects/RTsql/.git/full-test.lock`。

## 缺陷描述

预期（既有 DDL 在途窄化并发合同）：

- `tests/ddl_layout_publication_test.rs::concurrent_same_table_ddl_is_refused`：第一条 `ALTER TABLE t DROP COLUMN v` 停在「提交完成 → 目录应用」窗口内时，同表第二条 `ALTER TABLE t DROP COLUMN w` 被显式点名拒绝（错误点名表 `'t'` 且含 `refused` 或 `in-flight`），拒绝不清除第一条的在途读拒绝（读该表仍被点名拒绝），不留目录面变更；跨表 `ALTER TABLE u DROP COLUMN w` 不受影响；放行后第一条完成并发布窄化。
- `tests/ddl_layout_publication_test.rs::add_column_waits_out_inflight_narrowing_and_reopen_matches`：第一条 `ALTER TABLE t DROP COLUMN w` 停在提交窗口内时，同表 `ALTER TABLE t ADD COLUMN m INT` 停在同表窄化等待锚点（`arm_add_column_narrowing_wait`）而不是失败，期间目录不变；跨表 `ALTER TABLE u ADD COLUMN extra INT` 与 `ALTER TABLE s ADD COLUMN extra INT` 可正常执行；放行后 DROP 与 ADD 均成功，进程内读取与关闭重开状态一致。

实际（Confirmed）：MS69 Iteration 001 T4 令 auto-commit 写形状语句一律取独占写闸门，DDL 形状也被该闸门拦截。`ddl_layout_publication_test` 17 passed / 2 failed / 0 ignored，两个失败用例均收到 `SqlError { message: "database is locked: write gate held by another writer: ...", sqlstate: None }` 而非各自的 DDL 语义：

- `concurrent_same_table_ddl_is_refused`（`tests/ddl_layout_publication_test.rs:634`，失败断言 `:647`）：第二条同表 `ALTER TABLE t DROP COLUMN w` 返回 `DatabaseLocked` 错误文本，不含 `'t'`，未到达 DDL 在途令牌拒绝；后续在途读拒绝（`:662`）与跨表 DDL（`:684`）断言未到达。
- `add_column_waits_out_inflight_narrowing_and_reopen_matches`（`tests/ddl_layout_publication_test.rs:876`，辅助 panic `:812`）：`ALTER TABLE t ADD COLUMN m INT` future 在到达同表窄化等待锚点前已结束并返回 `DatabaseLocked`；后续跨表 ADD COLUMN（`:925`、`:972`）与重开一致性断言未到达。

位置与根因（源码坐标，Confirmed，MS69 change worktree `97d45ad`/`1979fbe`）：

- MS69 T4（提交 `97d45ad`）把 `src/pipeline.rs` 的 auto-commit 写闸门统一为独占类：`src/pipeline.rs:625-635`（`AutoCommitWriteGate` 结构体与 `acquire` 调用 `db.acquire_write_gate()`；`97d45ad` 前为按隔离级别分派的 Shared/Exclusive 枚举）、`:667-669`（主库叶对全部 `write_plan_kind(&plan).is_some()` 的 auto-commit 写计划取独占闸门，持至语句完成）、`:953-954`（路由附加目标同型）。超预算经 `src/database.rs:1950-1967`（`acquire_write_gate`，默认 5000ms 等待预算）返回 `DatabaseLocked`（`src/storage/error.rs:12-13` 文案 `database is locked: {0}`，即 `database is locked: write gate held by another writer: <path>`；`src/pipeline.rs:2402-2417` 映射无 SQLSTATE）。
- `write_plan_kind`（`src/pipeline.rs:1114-1141`）的写形状分类包含全部 DDL 形状：`:1123-1126`（CREATE TABLE、CREATE TABLE AS SELECT、CREATE INDEX、ALTER TABLE）及 `:1127-1130`、`:1135`（DROP INDEX、TRUNCATE、CREATE VIEW、DROP VIEW、DROP TABLE）；`readonly_rejection`（`:1099-1108`）与两叶写闸门消费同一判定。
- 既有 DDL 在途窄化合同依赖 DDL 自身的发布/窄化机制而非写闸门：`NarrowingState`（`src/storage/data/table_manager.rs:151-229`，含 `try_acquire`/`publish_narrowing`/`clear_narrowing`/`ensure_readable`）；同表并发窄化 DDL 的令牌拒绝在 `alter_drop_column`（`:3135-3145`），在途发布在 `:3185`；ADD COLUMN/ADD CONSTRAINT/DROP CONSTRAINT/RENAME 的同表窄化等待在 `wait_out_same_table_narrowing`（`:2617-2634`，调用点 `:1884`、`:2433`、`:2528`、`:2671`）；`CreateIndexExecutor` 回填读在 `src/executor/create_index.rs:210` 调用 `ensure_readable()`。两套机制语义重叠：第一条 DDL 停在提交窗口/窄化在途期间持有全局独占写闸门，任何第二条 auto-commit 写/DDL 在到达 DDL 自身的按表令牌拒绝或按表等待锚点之前，就先在写闸门排队超时。

引入来源：MS69 change `2026-12-21-ms69-default-isolation-concurrency` 的 Iteration 001 / T4（提交 `97d45ad`，分支 `changes/2026-12-21-ms69-default-isolation-concurrency`）。该 change 尚未合并进 master（master `225e830` 不含 MS69 改动）。T4 之前默认 RR/RC 的 auto-commit 写闸门为共享类（Serializable 为独占类），两个用例在默认隔离级别下可通过；本冲突随 T4 将 auto-commit 写闸门统一为独占并覆盖 DDL 形状引入。

## 影响

- DDL 并发语义与既有产品合同断言不一致：同表并发窄化 DDL 的显式拒绝、拒绝后保留在途读拒绝、跨表 DDL 不受影响、ADD COLUMN 等待同表在途窄化后重开一致等既有合同在默认隔离级别下不再成立，错误面退化为全局写闸门等待超时 `DatabaseLocked`（无 SQLSTATE），调用方无法按 DDL 语义区分冲突类型。
- 阻断 MS69 的全量验收门：T8 M19 分批全量在 B04 失败（`ddl_layout_publication_test` 17 passed / 2 failed / 0 ignored），B05–B18 未执行，无法声明全部批次 0 failed。
- 潜在（静态推导）：任何 auto-commit 写语句（含 DML 与其它 DDL 形状）与停在提交窗口或长耗时的 `ALTER TABLE DROP COLUMN` 窄化改写并发时，都先在全局独占写闸门排队并可能在默认 5000ms 预算耗尽后 `DatabaseLocked`，即使目标表不同也不例外。无数据损坏或迁移影响：失败语句在闸门等待阶段即返回，未产生副作用。

## 事件记录

- 2026-12-21 MS69 Iteration 002 T8 M19 分批全量 B04 首跑（直接获得仓库级排他锁 `/home/daivy/projects/RTsql/.git/full-test.lock`）：B01–B03 通过（passed/failed/ignored = 150/0/0、107/0/0、321/0/2）；B04 退出 101，前 9 个目标（`crypto_off_build_test`…`ddl_crash_recovery_test`）通过，随后 `ddl_layout_publication_test` 17 passed / 2 failed / 0 ignored，cargo 在首个失败目标后中止本批，`ddl_rewrite_consistency_test` 与 `decimal_blob_test` 未执行；B04 已执行 10 个测试目标合计 108 passed / 2 failed / 0 ignored（10 条 `^test result: ` 摘要行）；失败后锁随 shell 退出释放，B05–B18 未启动。
- 2026-12-21 失败处理（按 M19）：单用例复核 `concurrent_same_table_ddl_is_refused` → 0 passed / 1 failed（退出 101，5.09s）；单用例复核 `add_column_waits_out_inflight_narrowing_and_reopen_matches` → 0 passed / 1 failed（退出 101，5.10s）；B04 整批 12 目标复核一次 → 同样 108 passed / 2 failed / 0 ignored（10 条摘要行，退出 101，`ddl_layout_publication_test` 同两例失败；后两个目标仍因失败中止未执行）。首跑与复核均失败，非偶发。
- 触发与根因：Confirmed（源码坐标与失败输出相互印证；单用例耗时约 5.09s/5.10s 与默认 5000ms 写闸门等待预算一致）。检测：M19 分批全量 B04。恢复：失败语句在闸门等待阶段返回，无数据恢复需要；停止当前全量并登记 Issue，待 `plan` 处置后从 B04 起重跑受影响目标并完整重跑 M19 18 批全量（全部退出码 0、failed 0、覆盖对账全 0、持锁至末批）。

## 处置

同类排查（根因模式：MS69 T4 的 auto-commit 独占写闸门按 `write_plan_kind` 覆盖 DDL 形状，与 DDL 自身的在途窄化令牌/等待/读拒绝合同语义重叠；第一条 DDL 持全局独占写闸门期间，第二条 auto-commit 写/DDL 先等闸门 5s 超时 `DatabaseLocked`，到不了 DDL 语义）：

- `tests/ddl_layout_publication_test.rs::concurrent_same_table_ddl_is_refused`（`:634`，失败于 `:647`）——**已复现**（B04 首跑、单用例复核、整批复核均失败）。同用例内未到达的后续断言：在途读拒绝（`:662`，读形状不取写闸门，静态不受影响）与跨表 `ALTER TABLE u DROP COLUMN w`（`:684`，静态同样被全局独占闸门拦截，未单独观测）——**待确认**。
- `tests/ddl_layout_publication_test.rs::add_column_waits_out_inflight_narrowing_and_reopen_matches`（`:876`，辅助 panic `:812`）——**已复现**（B04 首跑、单用例复核、整批复核均失败）。同用例内未到达的后续断言：t 窄化在途期间跨表 `ALTER TABLE u ADD COLUMN extra INT`（`:925`）与 `ALTER TABLE s ADD COLUMN extra INT`（`:972`）——静态同样被全局独占闸门拦截，**待确认**。
- 其余会被独占写闸门拦到的 DDL 形状（`write_plan_kind` `src/pipeline.rs:1123-1135`）：
  - `ALTER TABLE` 其它形态（ADD CONSTRAINT、DROP CONSTRAINT、RENAME TO）：均调用 `wait_out_same_table_narrowing`（`src/storage/data/table_manager.rs:2433,2528,2671`），合同预期等待同表窄化；T4 下在途窄化 DDL 持独占闸门期间会先等闸门超时——**待确认**（静态同源；无既有测试覆盖，未动态复现）。
  - `CREATE INDEX`：`CreateIndexExecutor` 回填读调用 `table_meta.narrowing.ensure_readable()`（`src/executor/create_index.rs:210`），合同预期窄化在途时明确拒绝；T4 下 auto-commit CREATE INDEX 先在叶取独占闸门，无法到达 `ensure_readable`——**待确认**（静态同源；无既有测试覆盖，未动态复现）。
  - `CREATE TABLE`、`CREATE TABLE AS SELECT`、`DROP TABLE`、`TRUNCATE`、`CREATE VIEW`、`DROP VIEW`、`DROP INDEX`：执行器不读取 `NarrowingState`（仅经 `write_plan_kind` 取闸门）；现有测试无与之并发的 DDL 在途合同断言；其被 T4 全局串行化是否属于预期属下方待裁定方向——**不适用**（无既有 DDL 在途合同冲突断言）。
- 其余断言 DDL 并发/发布/窄化语义的测试目标：
  - `tests/ddl_layout_publication_test.rs` 其余 17 用例——**不适用**（B04 已通过；均为单语句停窗/放弃/崩溃重开，无第二条并发写或 DDL）。
  - `tests/ddl_rewrite_consistency_test.rs`（`read_during_narrowing_in_flight_is_refused` `:843`、`read_after_narrowing_completes_returns_narrowed_rows` `:884`、`read_of_other_table_during_narrowing_is_unaffected` `:926`，及 abandoned-drop 用例 `:662`、`:743`）——**待确认**（B04 因 cargo 在首个失败目标后中止未执行该目标；静态核对：停窗期间仅执行读形状 SELECT 或先 drop DDL future 释放闸门后再写，不取写闸门，预期不受影响）。
  - `tests/ddl_catalog_transactional_test.rs`、`tests/ddl_crash_recovery_test.rs`——**不适用**（B04 已通过；无并发 DDL 在途断言）。
  - `tests/rename_table_test.rs::rename_crash_before_commit_point_keeps_old_name`（`:440`，单语句停窗后 abort 并崩溃）——**待确认**（B05–B18 未执行；静态核对：无第二条并发写/DDL 在闸门持有期间执行，abort 丢弃语句 future 即释放闸门）。
  - `tests/statement_cancellation_test.rs::abandoned_alter_table_drop_column_is_reclaimed`（`:372`）——**不适用**（B03 已通过；放弃 DDL future 后闸门随析构释放，再执行后续写语句）。
  - `tests/alter_table_test.rs`、`tests/alter_constraint_evolution_test.rs`、`tests/ctas_test.rs`、`tests/composite_index_lifecycle_test.rs`、`tests/non_int_primary_key_test.rs` 等 DDL 目标——**不适用**（已执行批次通过或仅串行 DDL/无并发在途断言；`non_int_primary_key_test` 等 B05–B18 未执行目标静态无并发 DDL 在途断言；`truncate_test.rs`、`secondary_index_test.rs`、`schema_persistence_test.rs` 等未执行目标同样无并发 DDL 在途断言）。
  - 写闸门等待面测试 `tests/default_concurrency_test.rs`、`tests/serializable_isolation_test.rs`、`tests/single_writer_guard_test.rs`、`tests/busy_timeout_test.rs`、`tests/statement_cancellation_test.rs`——**不适用**（B02/B03 已通过；断言的 `DatabaseLocked` 面为 DML/CALL/显式事务持闸门等待，不涉及 DDL 在途窄化合同）。
- 只读形状与写形状的闸门归属边界：`write_plan_kind`（`src/pipeline.rs:1114-1141`）15 个写变体（INSERT/UPSERT/INSERT SELECT/UPDATE/DELETE、CREATE TABLE、CTAS、CREATE INDEX、ALTER TABLE、DROP INDEX、TRUNCATE、CREATE VIEW、DROP VIEW、CALL、DROP TABLE）在 auto-commit 主库叶（`:667-669`）与路由附加目标（`:953-954`）取独占闸门，显式事务首写（`:1772-1788`）与参与目标取独占并登记至事务终结；读形状（Scan/DataScan/IndexScan/索引范围/Join/Filter/Aggregate/Window/Sort/Limit/Projection/Distinct/SetOperation/RecursiveCte/Explain/Analyze/SingleRow 等）落 `None` 不取闸门（`Analyze` 不在写清单内，只读会话允许且不取闸门；`open_rows` 游标不取闸门）。DDL 在途窄化读拒绝由 `NarrowingState::ensure_readable`（`src/storage/data/table_manager.rs:223-229`）承担，不依赖写闸门。

承载与状态：

- 承载方式：由 MS69 change `2026-12-21-ms69-default-isolation-concurrency` 承载修复——由 `plan` 在该 change 的 Iteration Map 追加新 Iteration（不另建 change、不推回路线重排，符合项目模型 M23）；当前 `Status: open`。
- 两个待裁定的处置方向（本登记单元不裁定该选择；由 `plan` 按 M24 咨询只读专家后决定并记录于该 change 的 design/Task Definition）：
  - (a) DDL 不进入 auto-commit 独占写闸门（写闸门仅覆盖 DML/CALL，DDL 继续走既有按表在途窄化/发布/拒绝合同，并保证与 DML 的并发边界）。
  - (b) 调整既有 DDL 并发测试合同以匹配新闸门语义（保留 DDL 全形状取独占闸门，改写 `concurrent_same_table_ddl_is_refused` 与 `add_column_waits_out_inflight_narrowing_and_reopen_matches` 对同表/跨表 DDL 并发与等待的断言）。
- 修复后需从 B04 起重跑受影响目标并完整重跑 M19 分批全量（B01–B18 全部批次退出码 0 且 failed 0、覆盖对账全 0、持锁至末批），再交 `plan` Review；本单元未修改产品代码、测试、change 产物或项目级文档，仅登记 Issue。

2026-12-21 关闭：已修复 → change `2026-12-21-ms69-default-isolation-concurrency`，合并提交 `1bcb203`。

- 修复提交与改动面：`f7020f4`（Iteration 003 T9/T10/D9）恢复 `src/database.rs::acquire_write_gate_shared`（master `:1978-1996`，与独占同一 `lock_wait_budget`、同一 `DatabaseLocked` 文案与 `sqlstate: None`）；`src/pipeline.rs` 将 `write_plan_kind` 扩为 `WritePlanKind { name, class }`（`:1142-1198`）并按 `WritePlanClass::{Data,Ddl}` 分派：6 个 DML/CALL 形状全隔离级别独占、9 个 DDL 形状默认 RR/RC 共享、Serializable 全 15 形状独占（`AutoCommitWriteGate::{Shared,Exclusive}` `:626-653`，`takes_exclusive_gate` `:1160-1165`）；`readonly_rejection` 文案/SQLSTATE、显式事务首写、路由附加 DML 臂、`backup_to` 停写窗口、`NarrowingState`/DDL 执行器均不变；`README.md`/`README.zh-CN.md` 同步写闸门适用面。
- 复现/回归用例与结果：既有 `tests/ddl_layout_publication_test.rs::concurrent_same_table_ddl_is_refused`（`:646`）与 `add_column_waits_out_inflight_narrowing_and_reopen_matches`（`:888`）断言未改，修复前各 0 passed / 1 failed（约 5.07s/5.08s，`DatabaseLocked`）→ 修复后各 1/0/0；同源新增 `create_index_during_inflight_narrowing_is_refused_by_narrowing`（`:1101`）、`add_constraint_during_inflight_narrowing_is_refused_by_narrowing`（`:1136`）、`drop_constraint_waits_out_inflight_narrowing`（`:1172`）修复前 RED（`DatabaseLocked`）→ 修复后 GREEN；边界用例 `ddl_shared_gate_blocks_dml_explicit_tx`（`:1030`）、`tests/serializable_isolation_test.rs::serializable_auto_commit_ddl_stays_exclusive`（`:953`）、`tests/backup_test.rs::backup_waits_for_inflight_auto_commit_ddl`（`:448`）GREEN；`tests/ddl_layout_publication_test.rs` 全文件 23/0/0（Plan Review 在 `f7020f4` 独立复跑）。
- 相关验证记录：T9-B01 116/0/0、T9-B02 首跑 91/1/0（已知 open ISS109）→ 整批复核 138/0/0、T9-B03 101/0/0；最终树 T8 M19 18 批全量 3186 passed / 0 failed / 3 ignored、覆盖对账 0/0/0；相关批次 B04（含 `ddl_layout_publication_test`/`ddl_crash_recovery_test`/`ddl_catalog_transactional_test`）131/0/0、B14（`serializable_isolation_test`/`single_writer_guard_test`/`statement_cancellation_test`）174/0/0、B01（`backup_test`）151/0/0、B02（`caller_operation_test` 等）107/0/0、B12（`readonly_session_test`）116/0/0。

## 证据

- 合入后关闭证据（master `1bcb203`，代码/测试/README/benches 树与 Review accepted 的 `79db1c8` 无差异）：`src/pipeline.rs:626-653,1142-1198`、`src/database.rs:1978-1996`；`tests/ddl_layout_publication_test.rs:646,888,1030,1101,1136,1172`；`tests/serializable_isolation_test.rs:953`；`tests/backup_test.rs:448`；change 产物：`git show 1bcb203^2^:.agents/changes/2026-12-21-ms69-default-isolation-concurrency/iterations/003-iss111-ddl-shared-gate/000-initial.md`「Act Response」「Plan Review」与 `iterations/004-iss112-committed-tombstone-recovery/000-initial.md`「验证」「Plan Review」（`1322cb0` 判 accepted）。

- Act Response：`/home/daivy/projects/RTsql-changes/2026-12-21-ms69-default-isolation-concurrency/.agents/changes/2026-12-21-ms69-default-isolation-concurrency/iterations/002-iss110-missing-watermark/000-initial.md`「Act Response」（Status: blocked；提交 `1979fbe`）的「阻塞交接」「验证」「Experience Candidates」。记录的命令与结果：M19 B04 首跑 `ddl_layout_publication_test` 17 passed / 2 failed / 0 ignored、B04 已执行部分 108 passed / 2 failed / 0 ignored、退出 101；单用例复核 `concurrent_same_table_ddl_is_refused` 0/1 failed（5.09s）、`add_column_waits_out_inflight_narrowing_and_reopen_matches` 0/1 failed（5.10s）；B04 整批复核 108/2/0（退出 101）；失败后锁释放，B05–B18 未执行；失败消息为 `SqlError { message: "database is locked: write gate held by another writer: ...", sqlstate: None }`。
- 失败测试现场（MS69 change worktree，HEAD `1979fbe`）：`tests/ddl_layout_publication_test.rs:634-706`（`concurrent_same_table_ddl_is_refused`，失败断言 `:647`）、`:876-1011`（`add_column_waits_out_inflight_narrowing_and_reopen_matches`，辅助 panic `:812`；未到达断言 `:925`、`:972`）。
- 源码坐标（MS69 change worktree，提交 `97d45ad`/`1979fbe`）：`src/pipeline.rs:625-635,667-669,953-954,1099-1108,1114-1141,1772-1788`；`src/database.rs:1950-1967`；`src/storage/error.rs:12-13`；`src/pipeline.rs:2402-2417`；`src/storage/data/table_manager.rs:151-229,1884,2433,2528,2617-2634,2671,3135-3145,3185`；`src/executor/create_index.rs:210`。
- 引入提交与 master 基线：MS69 change 分支 `changes/2026-12-21-ms69-default-isolation-concurrency` 的 `97d45ad`（Iteration 001 / T4）修改 `AutoCommitWriteGate` 与两叶闸门取得；主仓库 master `225e830`（基点 `9a4bcdd`）不含该 change。
- 查重：现有 Issue 无 auto-commit 独占写闸门与 DDL 在途窄化并发合同冲突条目；登记时 `.agents/issues/` 最大编号 ISS110，本条为 ISS111。相关既有条目均不同：ISS85（默认级别 auto-commit 共享闸门并发写损坏，已由 MS69 承载）、ISS88（显式事务写闸门在提交完成前释放，归属 MS70）、ISS91（显式事务内 DDL 语义分裂，归属 MS71）。
- 未确认项：B05–B18 未执行目标中是否还存在同根因的 DDL 并发断言；上述两失败用例内未到达的跨表 DDL 断言未单独动态观测；`CREATE INDEX`、`ALTER TABLE ADD CONSTRAINT`/`DROP CONSTRAINT`/`RENAME` 在在途窄化期间被独占闸门拦截仅静态确认；`tests/ddl_rewrite_consistency_test.rs` 与 `tests/rename_table_test.rs` 未执行（B04 中止 / B05–B18 未启动）。
