# 生产库导出测试布防/故障注入入口，依赖方可按路径停滞写路径或注入存储故障

- Status: open
- Filed: 2026-12-22
- Source: MS70 change `2026-12-21-ms70-transaction-durability-cancellation` 的 Iteration 002（`iterations/002-tx-handle-and-cancel-terminality/000-initial.md`）Plan Review Findings 1 / F1（`:369-373`）、修复记录 F1（`:317-328`，修复提交 `49bcc8e`）与复审 R1（`:394`，复审提交 `437d15d`；Plan Review accepted `:452`）：MS70 新引入的 `src/transaction/commit_window.rs` 因公开可达的按路径停顿原语被判阻塞并按 `#[cfg(test)] pub(crate)` 收口；同类既有模块在本次 Review 中顺带暴露。生产构建产物核实由调度器在 MS70 change worktree 完成；由用户 goal「以agent派发的形式继续规划处理，要求遵守各种规范，处理中途发现的iss」按 M20/M23 goal 注入授权派发 `experience-recorder` 登记。
- Environment: Linux x86_64（WSL2）；rustc/cargo 1.99.1；证据现场为 MS70 change worktree `/home/daivy/projects/RTsql-changes/2026-12-21-ms70-transaction-durability-cancellation`（分支 `changes/2026-12-21-ms70-transaction-durability-cancellation`，基点 master `8b587c4`，HEAD `b96aa85`，采集时工作树干净），生产构建产物 `target/debug/librtsql.rlib`（316,049,990 bytes，mtime 2026-12-22 21:25:50 +0800）；静态源码与生产库符号复核，未动态复现。

## 缺陷描述

预期：测试支撑的暂停点/故障注入布防入口仅在测试构建可达（如 `#[cfg(test)]` 模块 + `pub(crate)`，或 dev-only 特性/dev crate），生产库 `librtsql.rlib` 不应导出可被依赖 crate 调用的布防或故障注入符号；未布防时对执行路径零行为，但布防能力本身不应成为生产公开 API。

实际：`src/executor/ddl_commit_window.rs`、`src/transaction/group_window.rs`、`src/storage/free_page_rebuild.rs` 等测试支撑模块以 `pub mod` 编入生产库（`src/executor/mod.rs:19`、`src/transaction/mod.rs:9`、`src/storage/mod.rs:1,2,7,12,16`），其布防函数为 `pub fn`。在 MS70 change worktree 的生产构建产物上执行派发指定命令
`nm -C target/debug/librtsql.rlib | grep -oE 'rtsql::[a-z_:]+::arm[a-z_]+' | sort -u`
实际输出 **9 项**（派发说明称 10 项，本次复核未找到第 10 个匹配该正则的模块级 `pub fn arm_*`）：

1. `rtsql::executor::ddl_commit_window::arm_ddl_commit_window` —— `src/executor/ddl_commit_window.rs:58`，经 `pub mod ddl_commit_window;`（`src/executor/mod.rs:19`）导出。
2. `rtsql::executor::ddl_commit_window::arm_rename_intent_window` —— `src/executor/ddl_commit_window.rs:93`，同模块导出。
3. `rtsql::storage::add_column_count_flush_window::arm_add_column_count_flush_window` —— `src/storage/add_column_count_flush_window.rs:44`，经 `pub mod add_column_count_flush_window;`（`src/storage/mod.rs:1`）导出。
4. `rtsql::storage::add_column_narrowing_wait::arm_add_column_narrowing_wait` —— `src/storage/add_column_narrowing_wait.rs:44`，经 `pub mod add_column_narrowing_wait;`（`src/storage/mod.rs:2`）导出；同模块另有 `pub fn disarm_add_column_narrowing_wait`（`:57`）。
5. `rtsql::storage::catalog_commit_flush_window::arm_catalog_commit_flush_window` —— `src/storage/catalog_commit_flush_window.rs:56`，经 `pub mod catalog_commit_flush_window;`（`src/storage/mod.rs:7`）导出；该入口为全局单槽（无路径参数）。
6. `rtsql::storage::data_page_write_failpoint::arm_data_page_write_failpoint` —— `src/storage/data_page_write_failpoint.rs:29`，经 `pub mod data_page_write_failpoint;`（`src/storage/mod.rs:12`）导出。
7. `rtsql::storage::free_page_rebuild::arm_free_page_rebuild_fault` —— `src/storage/free_page_rebuild.rs:27`，经 `pub mod free_page_rebuild;`（`src/storage/mod.rs:16`）导出。
8. `rtsql::transaction::group_window::arm_group_decision_window` —— `src/transaction/group_window.rs:86`，经 `pub mod group_window;`（`src/transaction/mod.rs:9`）导出。
9. `rtsql::transaction::group_window::arm_group_prepare_window` —— `src/transaction/group_window.rs:75`，同模块导出。

按同一根因模式检索全仓，生产构建产物还导出以下公开类型上的 `pub fn arm_*` 方法（未被上述正则覆盖）与配套控制函数：

- `rtsql::database::Database::arm_io_failure` —— `src/database.rs:2481`，`pub fn` 位于公开 `pub struct Database`（`src/lib.rs:5` `pub mod database;`），nm 符号 `<rtsql::database::Database>::arm_io_failure`；一次消费的 I/O 故障开关（`IoFailPoint::DataWrite`/`WalFsync`），测试用于注入主库数据页写或 WAL fsync 失败。
- `rtsql::storage::btree::index_manager::IndexManager::arm_write_pause` —— `src/storage/btree/index_manager.rs:299`，`pub fn` 位于公开且被 `storage` 重导出的 `IndexManager`（`src/storage/btree/mod.rs:14`、`src/storage/mod.rs:26-29`），nm 符号 `<rtsql::storage::btree::index_manager::IndexManager>::arm_write_pause`；返回公开 `WritePauseHandle`（`:92-138`，含 `arrivals`/`release`/`disarm`），在写单元到达指定位置时停住直到放行。
- `rtsql::storage::add_column_narrowing_wait::disarm_add_column_narrowing_wait` —— `src/storage/add_column_narrowing_wait.rs:57`，`pub fn` 从全局 `ARMED` map 摘除指定路径的布防；nm 已导出。

可达性与影响：上述布防入口中，除 `arm_catalog_commit_flush_window` 为全局单槽、`Database::arm_io_failure` 按 `&self` 绑定主库、`IndexManager::arm_write_pause` 按索引实例绑定外，其余按数据库/主库路径作为键。布防后该库下一次对应操作——DROP COLUMN 目录应用、RENAME 意图、ADD COLUMN 计数刷盘、ADD COLUMN 写目录前、目录提交两相刷盘之间、数据页写失败、空页重建、组提交 prepare/decision——会停在受控窗口直到测试放行（`release()`/`disarm`）或注入存储故障；未布防时为零行为。生产库导出这些入口，意味着**任何依赖 rtsql 的 crate 都能在生产进程中调用公开 API，停住数据库写/提交路径或注入存储故障**；`tests/` 下的集成测试作为外部 crate 已直接使用这些公开路径（见「证据」）。

根因：Confirmed（源码位置与生产构建产物符号双重确认）——测试支撑暂停点/故障注入点以「生产库公开 API」形式提供（`pub mod` + `pub fn` / 公开类型上的 `pub fn`），而非「仅测试构建可达」。本缺陷非 MS70 引入：各模块文件头显示来自更早的 change（`src/executor/ddl_commit_window.rs:1-11` 为 change `2026-10-24-open-defect-batch-storage-ddl-legacy-evidence` Iteration 003 / ISS25；`src/transaction/group_window.rs:1-14` 为 change `ms60-cross-file-commit`；`src/storage/free_page_rebuild.rs:1-12` 为 MS35 `free-page-lifecycle` R3；`src/storage/catalog_commit_flush_window.rs:1-12` 为 MS65 Iter004；`src/storage/data_page_write_failpoint.rs:1-9` 为 change `fix-batch-call-arg-and-drop-rewrite` Iteration 001 / T3 / R3），在 MS70 Iteration 002 Review 中因同类新模块 `src/transaction/commit_window.rs` 被判阻塞（F1）而顺带暴露；属范围外实质缺陷。

## 影响

- 任何依赖 rtsql 的 crate 均可经公开模块/公开类型调用布防入口，在生产进程中按路径或全局槽停住下一次写/提交/组提交/索引写路径（直至调用 `release()`，未放行则相关语句/事务无限期停滞，持有写闸门或会话闸门）；或注入一次性存储故障（数据页写失败、WAL fsync 失败、空页重建读失败）使事务/操作报错或中止。
- `disarm_add_column_narrowing_wait` 与各 gate 的 `reached`/`release` 方法同为公开测试支撑面，可被外部 crate 观察或操纵内部测试状态。
- 未布防时零行为；当前未观察到线上事故或动态触发记录。风险来自公开 API 面本身：生产嵌入方误用、依赖链中的任意 crate 可停写/注错，以及测试支撑契约被当作生产公共 API 维护（与 MS72 / I119 窄公开门面方向冲突）。
- 既有 `tests/` 集成测试（外部 crate）以这些公开入口作为确定性夹具，修复时迁移范围覆盖 executor/transaction/storage 及 Database/IndexManager 相关测试。

## 事件记录

None。

## 处置

同类排查（根因模式：测试支撑暂停点/故障注入入口以生产库公开 API 提供，而非仅测试构建可达；登记时在 MS70 worktree HEAD `b96aa85` 做 `nm` 与源码只读核对，未修改产品代码/测试）：

- **已复现（生产构建导出符号 + 源码 `pub mod`/`pub fn` 双重确认）**：
  - 上列 9 个模块级 `pub fn arm_*`（`ddl_commit_window` 2、`add_column_count_flush_window` 1、`add_column_narrowing_wait` 1、`catalog_commit_flush_window` 1、`data_page_write_failpoint` 1、`free_page_rebuild` 1、`group_window` 2）：均由指定 `nm` 命令在生产 `librtsql.rlib` 中检出，模块声明为 `pub mod`，函数为 `pub fn`；对应源码行见「缺陷描述」。
  - `Database::arm_io_failure`（`src/database.rs:2481`）与 `IndexManager::arm_write_pause`（`src/storage/btree/index_manager.rs:299`）：公开类型上的 `pub fn`，nm 符号在生产 `librtsql.rlib` 中检出；外部集成测试可直接调用（`tests/commit_failure_test.rs:160` 等经 `db.arm_io_failure`；`tests/index_write_atomicity_test.rs:170` 经 `db.get_table("t")` → `table.index_manager.arm_write_pause`，`src/database.rs:1193`/`src/storage/data/table_manager.rs:668` 均为 `pub`）。同根因出现点，按根因模式检索一并标为已复现；是否纳入同一承载由 `plan` 裁定。
  - `disarm_add_column_narrowing_wait`（`src/storage/add_column_narrowing_wait.rs:57`）：`pub fn` 且 nm 已导出，可移除全局布防表条目；与 `arm_add_column_narrowing_wait` 同属公开测试支撑面。
  - 说明：派发说明称指定 `nm` 命令得到 10 个生产导出的布防入口，本次复核该命令实际输出 9 项；按同根因扩大到公开类型方法后，生产导出的 `arm_*` 入口共 11 项（9 个模块级函数 + 2 个公开类型方法），另有 1 个公开 `disarm_*` 函数。
- **待确认（`pub mod` 测试支撑模块暴露本身是否构成独立问题）**：
  - `src/storage/free_page_rebuild.rs` 经 `pub mod free_page_rebuild;`（`src/storage/mod.rs:16`）暴露，除 `arm_free_page_rebuild_fault` 外模块本身在公开路径下；其 `pub mod` 暴露本身是否需独立处理（例如模块整体 `#[cfg(test)]`/私有化）待后续修复时确认。
  - `src/executor/ddl_commit_window.rs`（`src/executor/mod.rs:19`）与 `src/transaction/group_window.rs`（`src/transaction/mod.rs:9`）的 `pub mod` 暴露本身：除布防函数外还公开 `CommitWindowGate`/`GroupWindowGate` 结构及 `reached`/`release` 方法；该模块/类型公开面是否构成独立问题待确认。
  - 同类 `pub mod` 测试支撑模块 `add_column_count_flush_window`（`src/storage/mod.rs:1`）、`add_column_narrowing_wait`（`:2`，含公开 `AddColumnNarrowingWaitGate`/`reached_count`/`release`/`disarm_add_column_narrowing_wait`）、`catalog_commit_flush_window`（`:7`，含公开 `CatalogCommitFlushGate`/`reached`/`release`）、`data_page_write_failpoint`（`:12`）：模块及门/句柄类型本身的关闭粒度（仅收窄 `arm_*` 还是连同模块/类型一并 `#[cfg(test)]`）待确认。
  - `IndexManager` 公开重导出的 `WritePauseHandle`/`WritePausePosition` 及 `WritePauseHandle::{arrivals, release, disarm}`（`src/storage/btree/mod.rs:14`、`src/storage/mod.rs:26-29`、`src/storage/btree/index_manager.rs:92-138`）是否随 `arm_write_pause` 一并收口，待确认。
- **不适用（生产构建不可达）**：
  - `src/transaction/commit_window.rs`：`src/transaction/mod.rs:6-7` 为 `#[cfg(test)] pub(crate) mod commit_window;`，`CommitWindowGate`、`arm_commit_before_durable`（`:81`）、`arm_commit_after_durable`（`:92`）、`pause_before_durable`（`:86`）、`pause_after_durable`（`:97`）均为 `pub(crate)`，且生产提交路径调用均带 `#[cfg(test)]`（`src/transaction/manager.rs:347-348,357-358,437-438,478-479`、`src/transaction/group.rs:219-220,240-241`）；生产 `librtsql.rlib` 中 `nm` 对 `rtsql::transaction::commit_window|arm_commit_(before|after)_durable|pause_(before|after)_durable` 计数为 0。此即 MS70 Iteration 002 F1 的已修复先例，不属于本 Issue 待修清单，不改动。
  - `src/wal/writer.rs:420-423` 的 `WalWriter::arm_test_batch_fault`：`#[cfg(test)] pub(crate)`，生产 `librtsql.rlib` 中 `nm` 匹配 `arm_test_batch_fault` 计数为 0，不适用。
  - 其它内部 `arm` 辅助（如 `src/database.rs:504` `pub(crate) fn arm`、`src/pipeline.rs:3422` 私有 `arm_participant_guard`、`src/storage/buffer_pool.rs` 测试模块内私有 `arm_gate`、`src/storage/btree/index_manager.rs:141` 私有 `pause_at`）：不属于外部依赖 crate 可调用的公开布防 API，不适用。

承载与状态：

- `Status: open`；本 Issue 先登记，不按严重度/优先级分类搁置；当前不修改产品代码、测试或 MS70 change，修复未实施。
- 归属：非 MS70 引入的既有范围外实质缺陷；MS70 Iteration 003 Plan Context（`iterations/003-commit-checkpoint-race/000-initial.md:65`）明确既有 `executor::ddl_commit_window` 等先例不属本 seam，不在当前 change 修复。按 M20 登记，按 M20/M23 承载闭环由后续 `plan` 排期裁定。
- M20 落点规则：根因是「公开门面过宽」，横跨 executor/transaction/storage 三层的**公开 API 面收窄**。按 M20「落在存储/索引层的由存储域后续 change 承载、落在 DDL 目录面的由 DDL 目录面的后续 change 承载」与 MS72（`Status: planned`，Scope 含 I119「窄公开门面 Database、Transaction、RowCursor、…」）既定方向，处置指针指向 `scheduled → MS72`；同时指向 `scheduled → MS71`（`Status: planned`，Scope 含「主要错误类别 SQLSTATE」与显式事务错误合同，涉及 DDL 提交点错误面）。
- M23 落点：若在后续某个 autopilot 推进的 change 中被实施，可由该 change 追加 Iteration 就地承载（届时处置指针为 `fixed → change <该 change>`，由 `plan`/`act` 按 M23 记录）。
- 两个 M20 指针并存，由 `plan` 在排期时裁定采用哪一个，**登记方不自行排除**；是否走 M23 后续 change 就地承载同由 `plan` 裁定。本 Issue 保持 `open`，修复完成后由 Recorder 按用户指令在合入 master 后关闭。
- 修复方向（建议而非结论）：把测试支撑模块整体改为 `#[cfg(test)]` 模块 + crate 内可见（`pub(crate)`）的 `arm_*`/`pause_*`/gate 类型，并把依赖这些公开布防入口的集成测试迁入 `#[cfg(test)] mod tests`（参照 MS70 F1 对 `commit_window.rs` 的处理：7 个用例迁入内联测试，`tests/commit_cancellation_test.rs` 保留不依赖 `commit_window` 的部分）；或迁到独立 dev-only 特性/dev crate，使生产 lib 不再导出布防入口。迁移时不得改变用例语义与确定性，不得以删除测试覆盖替代；`Database::arm_io_failure`、`IndexManager::arm_write_pause`、`disarm_add_column_narrowing_wait` 及公开 gate/handle 类型是否随同收口由 `plan` 在修复规划中确认。
- 不在本条目范围内（以免后续误扩）：不涉及 WAL/页/文件格式、恢复协议、隔离语义、公开业务 API 的语义变更；不做测试夹具重写；不动 `src/transaction/commit_window.rs`（已由 MS70 收口）。
- 待 `plan` 裁定：承载 change/Iteration 与 MS71/MS72/M23 指针选择；额外出现点（`Database::arm_io_failure`、`IndexManager::arm_write_pause`、`disarm_add_column_narrowing_wait`、公开 gate/handle 类型）是否纳入同一承载；集成测试迁移范围；是否同步相关模块条目或文档。

## 证据

- MS70 change worktree `/home/daivy/projects/RTsql-changes/2026-12-21-ms70-transaction-durability-cancellation`（分支 `changes/2026-12-21-ms70-transaction-durability-cancellation`，基点 master `8b587c4`，HEAD `b96aa85`，采集时工作树干净）：
  - `.agents/changes/2026-12-21-ms70-transaction-durability-cancellation/iterations/002-tx-handle-and-cancel-terminality/000-initial.md:369-373`（Plan Review Findings 1：`commit_window` 以 `pub mod` 导出、`arm_commit_*` 为 `pub fn`，构成生产可达的按路径停顿原语，判阻塞并给出收口要求）；`:317-328`（F1 修复记录：`#[cfg(test)] pub(crate)` 收口、RED/GREEN `nm` 与 7 个用例迁入内联测试）；`:394`（复审 R1 关闭 F1，核验生产 `nm` 无匹配、调用点均 `#[cfg(test)]`）；`:452`（Iteration 002 Plan Review accepted）。
  - `.agents/changes/2026-12-21-ms70-transaction-durability-cancellation/iterations/003-commit-checkpoint-race/000-initial.md:65`：Additional verification 明确「既有 `executor::ddl_commit_window` 等先例不属本 seam」。
- 生产构建产物与 `nm` 复核（命令在 MS70 change worktree 根目录执行；产物 `target/debug/librtsql.rlib` 316,049,990 bytes，mtime 2026-12-22 21:25:50 +0800；`nm` 对 `lib.rmeta`/`lib.rmeta-link` 报告 `no symbols` 不影响 rlib 目标符号输出）：
  - 指定命令输出（**实际 9 项**）：
    ```text
    $ nm -C target/debug/librtsql.rlib | grep -oE 'rtsql::[a-z_:]+::arm[a-z_]+' | sort -u
    rtsql::executor::ddl_commit_window::arm_ddl_commit_window
    rtsql::executor::ddl_commit_window::arm_rename_intent_window
    rtsql::storage::add_column_count_flush_window::arm_add_column_count_flush_window
    rtsql::storage::add_column_narrowing_wait::arm_add_column_narrowing_wait
    rtsql::storage::catalog_commit_flush_window::arm_catalog_commit_flush_window
    rtsql::storage::data_page_write_failpoint::arm_data_page_write_failpoint
    rtsql::storage::free_page_rebuild::arm_free_page_rebuild_fault
    rtsql::transaction::group_window::arm_group_decision_window
    rtsql::transaction::group_window::arm_group_prepare_window
    ```
  - 公开类型方法与配套 `disarm` 符号：
    ```text
    $ nm -C target/debug/librtsql.rlib 2>/dev/null | grep -E 'arm_io_failure|arm_write_pause|disarm_add_column_narrowing_wait'
    0000000000000000 T rtsql::storage::add_column_narrowing_wait::disarm_add_column_narrowing_wait
    0000000000000000 T <rtsql::storage::btree::index_manager::IndexManager>::arm_write_pause
    0000000000000000 T <rtsql::database::Database>::arm_io_failure
    ```
  - 模块声明与布防函数源码位置：
    ```text
    $ grep -n 'pub mod' src/executor/mod.rs src/transaction/mod.rs src/storage/mod.rs
    src/executor/mod.rs:19:pub mod ddl_commit_window;
    src/transaction/mod.rs:8:pub mod group;
    src/transaction/mod.rs:9:pub mod group_window;
    src/storage/mod.rs:1:pub mod add_column_count_flush_window;
    src/storage/mod.rs:2:pub mod add_column_narrowing_wait;
    src/storage/mod.rs:4:pub mod btree;
    src/storage/mod.rs:6:pub mod catalog;
    src/storage/mod.rs:7:pub mod catalog_commit_flush_window;
    src/storage/mod.rs:10:pub mod data;
    src/storage/mod.rs:12:pub mod data_page_write_failpoint;
    src/storage/mod.rs:16:pub mod free_page_rebuild;
    src/storage/mod.rs:17:pub mod integrity;
    src/storage/mod.rs:20:pub mod page_format;
    src/storage/mod.rs:23:pub mod page_visibility;

    $ grep -nE '^pub fn arm_' src/executor/ddl_commit_window.rs src/storage/add_column_count_flush_window.rs src/storage/add_column_narrowing_wait.rs src/storage/catalog_commit_flush_window.rs src/storage/data_page_write_failpoint.rs src/storage/free_page_rebuild.rs src/transaction/group_window.rs
    src/executor/ddl_commit_window.rs:58:pub fn arm_ddl_commit_window(path: &Path) -> Arc<CommitWindowGate> {
    src/executor/ddl_commit_window.rs:93:pub fn arm_rename_intent_window(path: &Path) -> Arc<CommitWindowGate> {
    src/storage/add_column_count_flush_window.rs:44:pub fn arm_add_column_count_flush_window(path: &Path) -> Arc<AddColumnCountFlushGate> {
    src/storage/add_column_narrowing_wait.rs:44:pub fn arm_add_column_narrowing_wait(path: &Path) -> Arc<AddColumnNarrowingWaitGate> {
    src/storage/catalog_commit_flush_window.rs:56:pub fn arm_catalog_commit_flush_window() -> Arc<CatalogCommitFlushGate> {
    src/storage/data_page_write_failpoint.rs:29:pub fn arm_data_page_write_failpoint(path: &Path, nth: u32) {
    src/storage/free_page_rebuild.rs:27:pub fn arm_free_page_rebuild_fault(path: &Path) {
    src/transaction/group_window.rs:75:pub fn arm_group_prepare_window(primary_db_path: &Path) -> Arc<GroupWindowGate> {
    src/transaction/group_window.rs:86:pub fn arm_group_decision_window(primary_db_path: &Path) -> Arc<GroupWindowGate> {

    $ grep -nE 'pub fn arm_' src/database.rs src/storage/btree/index_manager.rs
    src/database.rs:2481:    pub fn arm_io_failure(&self, point: IoFailPoint) {
    src/storage/btree/index_manager.rs:299:    pub fn arm_write_pause(&self, position: WritePausePosition) -> WritePauseHandle {

    $ grep -nE '^pub fn disarm_' src/storage/add_column_narrowing_wait.rs
    57:pub fn disarm_add_column_narrowing_wait(path: &Path) {
    ```
  - 已修复先例 `src/transaction/commit_window.rs` 对照：
    ```text
    $ grep -n -B1 'mod commit_window' src/transaction/mod.rs
    6-#[cfg(test)]
    7:pub(crate) mod commit_window;

    $ grep -nE '^pub\(crate\) (async )?fn (arm_commit|pause_)' src/transaction/commit_window.rs
    81:pub(crate) fn arm_commit_before_durable(db_path: &Path) -> Arc<CommitWindowGate> {
    86:pub(crate) async fn pause_before_durable(wal_path: &Path) {
    92:pub(crate) fn arm_commit_after_durable(db_path: &Path) -> Arc<CommitWindowGate> {
    97:pub(crate) async fn pause_after_durable(wal_path: &Path) {

    $ nm -C target/debug/librtsql.rlib 2>/dev/null | grep -cE 'rtsql::transaction::commit_window|arm_commit_(before|after)_durable|pause_(before|after)_durable'
    0
    $ nm -C target/debug/librtsql.rlib 2>/dev/null | grep -c 'arm_test_batch_fault'
    0
    ```
    `src/transaction/manager.rs:347-348,357-358,437-438,478-479` 与 `src/transaction/group.rs:219-220,240-241` 的 `pause_before_durable`/`pause_after_durable` 调用前均带 `#[cfg(test)]`（`grep -n -B1` 核对）；该先例来自 MS70 Iteration 002 F1 修复提交 `49bcc8e`（复审接受 `437d15d`），不属于本 Issue 待修清单。
- 外部 crate 可达性证据（`tests/` 集成测试以 `use rtsql::...` 直接调用公开入口）：`tests/backup_test.rs:22`、`tests/caller_operation_tx_test.rs:22`、`tests/commit_cancellation_test.rs:17`、`tests/commit_failure_test.rs:15,160`、`tests/ddl_layout_publication_test.rs:19,35,38-47,520`、`tests/ddl_rewrite_consistency_test.rs:21`、`tests/free_page_lifecycle_test.rs:21`、`tests/group_commit_protocol_test.rs:13`、`tests/group_statement_matrix_test.rs:19`、`tests/rename_table_test.rs:446`、`tests/serializable_isolation_test.rs:19`、`tests/index_write_atomicity_test.rs:4,170`、`tests/non_int_primary_key_test.rs:855`；`IndexManager::arm_write_pause` 经 `src/database.rs:1193 pub async fn get_table` 与 `src/storage/data/table_manager.rs:668 pub index_manager` 在外部测试中取得实例。
- 各模块来源文件头：`src/executor/ddl_commit_window.rs:1-11`（change `2026-10-24-open-defect-batch-storage-ddl-legacy-evidence` Iteration 003 / ISS25 的 DROP COLUMN 提交—目录应用窗口）；`src/storage/add_column_count_flush_window.rs:1-5`；`src/storage/add_column_narrowing_wait.rs:1-7`；`src/storage/catalog_commit_flush_window.rs:1-12`（MS65 Iter004 / T17 / D20）；`src/storage/data_page_write_failpoint.rs:1-9`（change `fix-batch-call-arg-and-drop-rewrite` Iteration 001 / T3 / R3）；`src/storage/free_page_rebuild.rs:1-12`（MS35 `free-page-lifecycle` R3）；`src/transaction/group_window.rs:1-14`（change `ms60-cross-file-commit` Iteration 001 / Cycle 000 / T7）；`src/database.rs:2475-2483`（MS33 Iteration 001 / T2.1 受控 I/O 失败开关）；`src/storage/btree/index_manager.rs:92-138,294-304`（MS34 Iteration 000 / ISS20 / D4 写侧暂停点）。
- 查重与编号：登记时 `.agents/issues/` 最大编号为 ISS114（`ISS114-do-update-missing-decimal-blob-coercion.md`），无同主题 Issue，无 ISS115 历史删除记录；本条目为 ISS115。未修改其它 Issue（ISS88/89/90/92/93/94/102/109/113/114 仍 `open`）、项目级 docs/milestones/modules/M/I/R/SNAPSHOT/Runbook 或产品代码。
- 未确认项：`pub mod` 测试支撑模块及公开 gate/handle 类型暴露本身是否构成独立问题；`Database::arm_io_failure`、`IndexManager::arm_write_pause`、`disarm_add_column_narrowing_wait` 是否纳入同一承载；承载 change/Iteration 与 MS71/MS72/M23 指针选择，均待 `plan` 裁定。
