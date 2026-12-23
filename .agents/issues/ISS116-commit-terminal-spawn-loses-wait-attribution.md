# 提交终局移入 tokio::spawn 后 WAL flush 等待诊断归属丢失（Category::Queue 恒 0）

- Status: closed
- Filed: 2026-12-22
- Source: MS70 change `2026-12-21-ms70-transaction-durability-cancellation` 的 Iteration 004（`iterations/004-close-lock-and-delivery/000-initial.md`）Act Response（Status: blocked，提交 `9a9341b`）「与计划的偏差」「验证」「Issue 候选（M23；本 change 引入的实质缺陷）」与「阻塞交接」：B06 批 `diagnostics_wait_test::commit_wait_classes_present` 三次退出 101；由用户 goal「以agent派发的形式继续规划处理，要求遵守各种规范，处理中途发现的iss」按 M20/M23 goal 注入授权派发 `experience-recorder` 登记。
- Environment: Linux x86_64（WSL2）；rustc 1.99.1 (58cf8f9c3 2026-10-13) / cargo 1.99.1 (5f94df478 2026-08-27)；证据现场为 MS70 change worktree `/home/daivy/projects/RTsql-changes/2026-12-21-ms70-transaction-durability-cancellation`（分支 `changes/2026-12-21-ms70-transaction-durability-cancellation`，基点 master `8b587c4d1612202063ee83034baef628cb6d76bd`，采集时 HEAD `9a9341b1561f21c04d1e3a1da2dd3c9e083183f6`，工作树干净；回归引入提交 `85bb14e40d6dfb3d2f6c81f70e2558b49da5b78e`；全量最终树冻结于 `b92e4b2`）；主仓库 master `a4963d7242ebe2923b186fc693c258e3fdf38f31`；全量验证按 M19 分批串行（`--test-threads=1`）并持仓库级排他锁 `/home/daivy/projects/RTsql/.git/full-test.lock`。证据形态：既有回归测试失败现象 + 源码/提交核对；登记阶段未修改产品代码、未重跑验证。

## 缺陷描述

预期：语句执行期间（含提交终局阶段）发生的等待应按 `Category` 计入该语句的诊断摘要（`WaitTotals` 的 `Lock`/`Queue`/`Io`/`Schedule`），与 M22 统一门面约定一致——「诊断覆盖库入口且遵守统一门面」，诊断只观察、不改变 SQL 结果、错误文本与 SQLSTATE；提交终局移入子任务后，发起提交的语句仍应看到 `Wal::commit` 阶段的四类等待记录。

实际：`src/diagnostics.rs:663-666` 声明 tokio task-local `STATEMENT_STAGES: Arc<Mutex<StageStack>>`；`with_statement_stages`（`:853-857`）经 `STATEMENT_STAGES.scope(Arc::new(Mutex::new(StageStack::default())), f)` 建立绑定。等待与阶段统计入口一律经 `STATEMENT_STAGES.try_with(...)` 访问：`wait_timing_start`（`:920-922`）、`record_wait`（`:926-932`，`try_with` 在 `:927`）、`record_page_read`（`:962-968`）、`current_wait_slot`（`:975-983`）等；**task-local 不存在时 `try_with` 返回 `Err`，调用方以 `.ok()` / `let _ =` 静默丢弃该条统计**。

MS70 change Iteration 002 T4–T6 的提交 `85bb14e` 把提交终局移入 `tokio::spawn` 子任务：`TransactionManager::commit_terminal_owned`（`src/transaction/manager.rs:400`）在 `:480` 创建 `oneshot` 通道、`:481` 执行 `tokio::spawn(async move {`、`:482` 在子任务内调用 `prepared.wait(&wal_for_task).await`。`PreparedCommit::wait`（`src/wal/buffer.rs:577-590`）在 `:578` 取 `queue_start = crate::diagnostics::wait_timing_start()`，等待 `self.notify.notified().await` 后在 `:589` 调用 `crate::diagnostics::record_wait(Category::Queue, queue)`。由于 `STATEMENT_STAGES` 是 tokio task-local，不传播到 `tokio::spawn` 新任务，`wait_timing_start()` 在该子任务内返回 `None`，`:580-590` 的 `if let Some(start)` 分支不进入，`Category::Queue` 等待不计入发起该 INSERT 的语句摘要，**恒为 0ns**。

既有回归测试 `tests/diagnostics_wait_test.rs::commit_wait_classes_present`（`:65-130`）断言 `Wal::commit` 阶段 `Category::Lock`（`:89-92`）、`Category::Queue`（`:93-96`）、`Category::Io`（`:97-100`）均 `> Duration::ZERO`、`Schedule <= wait_total`（`:101-104`），且这些等待只出现在该 INSERT 语句摘要（`:108`、`:116-129`）。实际失败于 `:93`：

```text
the commit stage waits for the flush to release it: WaitTotals { by_category: [157.005µs, 1.778µs, 0ns, 1.966291ms, 22.673µs], pages: 0 }
```

其中 `Queue=0ns`，`Lock`/`Io`/`Schedule` 正常记录。

归属：**回归由 MS70 change 自身引入，非既有缺陷**——`tests/diagnostics_wait_test.rs` 与 `src/diagnostics.rs` 相对 master 未改（`git diff master -- tests/diagnostics_wait_test.rs src/diagnostics.rs` 输出为空；Act Response 亦记录 `git diff master...HEAD -- tests/diagnostics_wait_test.rs src/diagnostics.rs` 为空）；change worktree 中 `git log -S 'let (result_tx, result_rx)' -- src/transaction/manager.rs` 唯一定位到 `85bb14e`。根因：Confirmed（源码与提交核实 + 三次测试失败现象一致）——提交终局子任务未继承/重建 `STATEMENT_STAGES` 作用域，等待记账在任务边界处被 `try_with` 静默丢弃。

## 影响

- 诊断归属在**跨任务边界**系统性丢失：MS70 要求的提交终局路径上，WAL flush 等待（`Category::Queue`）不再计入发起语句摘要，M22 的「诊断覆盖库入口且遵守统一门面」在 `tokio::spawn`/新任务边界出现观测缺口。凡是被移入子任务后发生的同形态等待（提交终局 WAL flush、以及同形态的其它等待/阶段记账）都可能同样丢失；具体出现点需由修复 Iteration 按根因模式检索确认（见「处置」，本条目登记方不自行下结论）。
- 确定性回归阻塞验证：MS70 change Iteration 004 T10 的 M19 分批全量回归在 B06 批失败；此前 B00–B05 合计 1453 passed / 0 failed / 3 ignored；B06 首跑已执行 4 目标 37 passed / 1 failed 后停止，B06 余下 7 目标与 B07–B18 未运行，覆盖对账未闭合，全量 Gates/A2 未满足，需修复后在新最终树重新完整执行。
- 不改变 SQL 结果、错误文本与 SQLSTATE，也不构成数据持久性/隔离性故障；诊断只观察。当前未观察到线上事故或服务/数据影响，动态现象仅来自测试回归。

## 事件记录

- 2026-12-22，MS70 change Iteration 004 T10 在仓库级排他锁下按 M19 分批执行全量回归（最终树冻结于 `b92e4b2`，`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`，各目标 `--test-threads=1 < /dev/null`、逐目标独立、批间严格串行）：
  - B00–B05 通过：1453 passed / 0 failed / 3 ignored（57 条 `test result:` 行）。
  - B06 首跑退出 **101**：已执行 4 目标——`diagnostics_comparison_test` 8 passed / 0 failed / 0 ignored + `diagnostics_facade_test` 10/0/0 + `diagnostics_statement_test` 14/0/0 + `diagnostics_wait_test` 5 passed / 1 failed / 0 ignored（合计 37 passed / 1 failed / 0 ignored）；失败用例 `commit_wait_classes_present`（`tests/diagnostics_wait_test.rs:93`）；B06 余下 7 目标与 B07–B18 未运行。
  - 单用例复核：`cargo test --test diagnostics_wait_test commit_wait_classes_present -- --exact --test-threads=1 < /dev/null` 退出 **101**（`0 passed; 1 failed; 0 ignored; 5 filtered out`）。
  - B06 整批复核：同一 B06 命令退出 **101**（同 4 条摘要：8/0/0 + 10/0/0 + 14/0/0 + 5/1/0）。
  - 同一验证点连续失败 **3 次**（首跑、单用例复核、整批复核），命中停止条件「同一验证点连续失败 3 次」，未开始第 4 次同类尝试；冻结后未改代码/测试/文档，工作树在失败前后均为空。覆盖对账：执行时基准 `ls tests/*.rs | sort` = 206，已触及 59/206（B01–B05 55 + B06 前 4），其余 147 未运行，missing/extra/duplicate 完整对账未完成、未闭合。
- 触发与根因：触发为提交终局执行到 `PreparedCommit::wait` 的 WAL flush 等待；根因 Confirmed（`src/transaction/manager.rs:481` 的 `tokio::spawn` 子任务无 `STATEMENT_STAGES` 绑定，`src/wal/buffer.rs:578-589` 内 `wait_timing_start()` 返回 `None`、`record_wait(Category::Queue, …)` 未执行；`tests/diagnostics_wait_test.rs:93` `Queue=0ns` 与 `Lock`/`Io`/`Schedule` 正常记录一致）。
- 检测：测试断言失败。恢复：无需人工恢复（用例自带独立 `TempDir`）；无持久化日志，现场记录见 Iteration 004 Act Response。

## 处置

同类排查：Not yet（登记时不自行排查/下结论）。修复 Iteration 实施前须按根因模式检索全部出现点并逐项标记已复现/待确认/不适用：核对所有在 `tokio::spawn`/新任务中运行且经 `STATEMENT_STAGES.try_with` 采集的诊断入口（`wait_timing_start`、`record_wait`、`record_page_read`、`current_wait_slot`、阶段记账等）或依赖 `STATEMENT_STAGES` 作用域的路径（含提交终局、组提交、WAL 刷盘等待及其他实际可达点位），不得只修当前失败测试覆盖的一处；检索结论写入修复方 Act Response/Evidence，由 Recorder 按用户指令补入本条目处置。

承载与关闭（两个处置指针并存，均不自行排除，由 `plan` 裁定）：

- **M23 就地承载（主指针）**：`fixed → change 2026-12-21-ms70-transaction-durability-cancellation`。该回归由 MS70 change 自身引入，按 M23「不为该缺陷另建 change、不推回路线重排；由 `plan` 在当前 change 的 Iteration Map 追加一轮新 Iteration 承载修复」；承载 Iteration 由 `plan` 在修复规划中裁定（本条目登记方不预先指定编号/不预建目录），修复落地后随 MS70 change 合入 master。本 Issue 保持 `open`（修复未实施）；修复完成并随 MS70 change 合入 master 后，由 Recorder 按用户指令关闭并写处置指针。
- **相关方向指针（对照既有 Issue，非重复单）**：`scheduled → MS72`（ISS105 已由 MS72 列为 Consumes；MS72 `Status: planned`，Scope/Consumes 含 ISS105）。`ISS105`（`.agents/issues/ISS105-diagnostics-wiring-tasklocal-m22-violation.md`）的范围是「库入口诊断绑定、task-local 跨 `spawn_blocking` 传播、消除违反 M22 的直写日志」等 task-local 跨线程/跨 spawn 传播机制类问题；本条是 **MS70 change 引入的具体回归**，两者不重叠、不重复开单，不并入 ISS105，也不改动 ISS105 状态或 MS72 排期。若本条的修复采用跨任务作用域传递的通用方案，需与 ISS105/MS72 的方向对齐（避免两套并存机制），但是否需要调整 MS72 由 `plan` 在修复规划中确认，本条目登记方不自行裁定；本条目的主承载仍按 M23 就地处理。

修复方向（建议，不下结论）：让提交终局在子任务中发生的等待仍能计入发起语句的诊断摘要——例如调用方在 `tokio::spawn` 前捕获 `STATEMENT_STAGES` 的 `Arc`，子任务内以 `STATEMENT_STAGES.scope(arc, …)` 重新建立作用域；或由子任务回传等待时长、由调用方在自己的 task-local 中记录；或把等待计量移到调用方任务。**不得弱化既有诊断断言（`commit_wait_classes_present` 等）、不得把 `try_with` 的静默丢弃改成别的掩盖方式。** 具体方案、承载 Iteration 与实现粒度由 `plan` 在修复规划中裁定。

不在本条目范围内（以免后续误扩）：不涉及诊断语义变更、SQL 结果与错误文本变更、M22 门面重构、ISS105 的整体改造、ISS106（固定 sleep/墙钟用例）的范围；不改变 MS70 已确认的终局/持久化合同与错误面。

2026-12-23 关闭（按用户指令；fixed → 提交 `5131c4e`（Iteration 006 T12，M23 追加 Iteration 承载），随 MS70 合入 master 的合并提交 `41f4935`，里程碑 `.agents/docs/milestones/MS70-transaction-durability-cancellation.md` Status: completed/Exit criteria）。提交终局移入 `tokio::spawn` 后 WAL flush 等待诊断归属丢失已修复：诊断门面（`src/diagnostics.rs`）新增不透明语句作用域捕获/恢复 helper（`StatementStageScope`/`capture_statement_scope`/`with_statement_scope`），`commit_terminal_owned` 与 `commit_group` 的子任务恢复发起语句的阶段绑定；Queue 等待起点改在调用方提交点捕获；新增确定性回归 `commit_queue_wait_attributed_to_issuing_statement`（修复前 RED：`Queue=0ns`；修复后 GREEN，`tests/diagnostics_wait_test.rs` 整文件 7 passed / 0 failed / 0 ignored，既有 `commit_wait_classes_present` 断言不改转 GREEN）。该修复只覆盖 task-local 不跨 `tokio::spawn` 这一子面，不覆盖 ISS105 的未绑定库入口、`spawn_blocking` 传播与直写日志面，故 ISS105 保持 open；`alter_table.rs`/`data_scan.rs` 既有 detached spawn 属范围外既有观察项，未扩范围（见 Iteration 006 Act Response）。最终树验证：持仓库级排他锁完成 M19 分批全量 19 批 / 208 目标，逐批退出 0、0 failed，合计 3252 passed / 0 failed / 3 ignored，覆盖对账 missing/extra/duplicate 全 0（批次表见 `git show 41f4935^2^:.agents/changes/2026-12-21-ms70-transaction-durability-cancellation/iterations/006-diagnostics-wait-attribution/000-initial.md` Act Response「验证」节）。

## 证据

- **源码位置（主仓库工作区与 MS70 change worktree 的 `src/diagnostics.rs`、`tests/diagnostics_wait_test.rs` 一致，相对 master 未改）**：
  ```text
  $ nl -ba src/diagnostics.rs | sed -n '663,666p;853,857p;920,932p;962,983p'
  663  task_local! {
  666      static STATEMENT_STAGES: Arc<Mutex<StageStack>>;
  853  pub(crate) fn with_statement_stages<F>(f: F) -> impl std::future::Future<Output = F::Output>
  857      STATEMENT_STAGES.scope(Arc::new(Mutex::new(StageStack::default())), f)
  920  pub(crate) fn wait_timing_start() -> Option<Instant> {
  921      STATEMENT_STAGES.try_with(|_| Instant::now()).ok()
  926  pub(crate) fn record_wait(category: Category, duration: Duration) {
  927      let _ = STATEMENT_STAGES.try_with(|stack| {
  962  pub(crate) fn record_page_read(duration: Duration) {
  963      let _ = STATEMENT_STAGES.try_with(|stack| {
  975  pub(crate) fn current_wait_slot() -> Option<(WaitSlot, Option<u64>)> {
  976      STATEMENT_STAGES
  977          .try_with(|stack| {
  ```
  `tests/diagnostics_wait_test.rs:65-130`：`#[tokio::test] async fn commit_wait_classes_present()`；Lock 断言 `:89-92`、Queue 断言 `:93-96`（失败位于 `:93`）、Io 断言 `:97-100`、Schedule 断言 `:101-104`、摘要唯一/不泄漏断言 `:108`、`:116-129`。

- **MS70 change 引入提交与 spawn 位置（change worktree）**：
  ```text
  $ git log --oneline -S 'let (result_tx, result_rx)' -- src/transaction/manager.rs
  85bb14e fix(ms70): 事务句柄不可伪造与回收、提交取消终局与写闸门零泄漏（Iteration 002 T4-T6）
  $ git show 85bb14e --format='%H %s' --no-patch
  85bb14e40d6dfb3d2f6c81f70e2558b49da5b78e fix(ms70): 事务句柄不可伪造与回收、提交取消终局与写闸门零泄漏（Iteration 002 T4-T6）
  $ grep -n 'commit_terminal_owned\|let (result_tx, result_rx)\|tokio::spawn\|prepared.wait' src/transaction/manager.rs
  400:    pub(crate) async fn commit_terminal_owned(
  480:        let (result_tx, result_rx) = tokio::sync::oneshot::channel();
  481:        tokio::spawn(async move {
  482:            let wait_result = prepared.wait(&wal_for_task).await;
  $ grep -n 'wait_timing_start\|record_wait' src/wal/buffer.rs
  578:        let queue_start = crate::diagnostics::wait_timing_start();
  589:                crate::diagnostics::record_wait(Category::Queue, queue);
  ```
  `src/transaction/manager.rs:480-500` 显示 `tokio::spawn` 子任务内执行 `prepared.wait(&wal_for_task).await` 与 `finish_commit_terminal(...)`；`src/wal/buffer.rs:577-590` 显示 `PreparedCommit::wait` 在子任务中取 `wait_timing_start()`、等待通知并 `record_wait(Category::Queue, queue)`。

- **测试与诊断实现相对 master 零改动（change worktree `9a9341b`，工作树干净）**：
  ```text
  $ git diff master -- tests/diagnostics_wait_test.rs src/diagnostics.rs | wc -c
  0
  $ git merge-base master HEAD
  8b587c4d1612202063ee83034baef628cb6d76bd
  ```
  Act Response 另记录冻结树 `b92e4b2` 时 `git diff master...HEAD -- tests/diagnostics_wait_test.rs src/diagnostics.rs` 为空。

- **B06 失败现场（MS70 change worktree `.agents/changes/2026-12-21-ms70-transaction-durability-cancellation/iterations/004-close-lock-and-delivery/000-initial.md`，提交 `9a9341b`）**：
  - 「与计划的偏差」`:144-145`：T10 在 B06 第 4 目标 `diagnostics_wait_test` 失败后停止，首跑/单用例复核/整批复核均退出 101，同一验证点连续失败 3 次；测试与 `src/diagnostics.rs` 相对 master 零改动；MS70 Iteration 002 提交 `85bb14e` 在 `commit_terminal_owned` 中以 `tokio::spawn` 启动终局任务（`src/transaction/manager.rs:480-482`），`PreparedCommit::wait` 的 Queue 计时在子任务内取 `wait_timing_start()`（`src/wal/buffer.rs:578-589`），`Category::Queue` 不记录（恒 0ns），Lock/Io/Schedule 正常。
  - 「验证」`:171-176`：B06 首跑已执行 4 目标 8/0/0 + 10/0/0 + 14/0/0 + `diagnostics_wait_test` 5 passed / 1 failed / 0 ignored（37/1/0），后续 7 目标未执行；B06 失败原文 `tests/diagnostics_wait_test.rs:93` `WaitTotals { by_category: [157.005µs, 1.778µs, 0ns, 1.966291ms, 22.673µs], pages: 0 }`（首跑 `[156.556µs, 1.736µs, 0ns, 1.734979ms, 17.695µs]`）；单用例复核命令与退出 101；整批复核退出 101；B00–B05 合计 1453 passed / 0 failed / 3 ignored；B07–B18 未执行；覆盖对账 59/206、未闭合。
  - 「Issue 候选（M23；本 change 引入的实质缺陷）」`:188` 与「阻塞交接」`:192-199`：确认该回归由本 change 引入、根因在提交终局子任务无 `STATEMENT_STAGES` 绑定，建议 M23 登记并由 Plan 裁定承载、修复后在新最终树重跑 M19 全量。
- **查重与编号**：登记时 `.agents/issues/` 现有最大编号为 `ISS115`（`ISS115-production-lib-exports-test-arming-fault-injection.md`），无同主题 Issue，`git log --all -- '.agents/issues/ISS116*'` 无记录；本条目为 `ISS116`，不复用已删除编号。登记未修改其它 Issue（`ISS88/89/90/92/93/94/102/109/113/114/115` 等仍 `open`）、项目级 docs/milestones/modules/M/I/R/SNAPSHOT/Runbook 或产品代码；未创建 `evidence/`、判定层或身份证明机制。
- **未确认项**：跨任务边界受影响等待点的完整清单（由修复 Iteration 按根因模式检索，见「处置」）；修复方案的具体实现与承载 Iteration 由 `plan` 裁定；若采用通用跨任务作用域方案，是否需调整 MS72/ISS105 方向由 `plan` 裁定。
