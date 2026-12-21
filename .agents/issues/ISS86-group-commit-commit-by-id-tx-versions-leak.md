# 组提交成员路径 `commit_by_id` 移出活跃集后不清 `tx_versions`，每笔多文件事务提交永久残留版本账目

- Status: closed
- Filed: 2026-12-14
- Source: MS68 change worktree `/home/daivy/orca/workspaces/RTsql/2026-12-14-ms68-serializable-isolation` 的 `.agents/changes/2026-12-14-ms68-serializable-isolation/iterations/000-serializable-core/000-initial.md`「Investigation Facts」（`:41-42`：`commit_by_id` 只移出活跃集、不清 `tx_versions`；`commit_member` 调用链）与「Risks and Notes」（`:205`：「组提交路径：`commit_by_id` 当前不清 `tx_versions`（既有行为）……该既有泄漏作为 Issue 候选回报，不在本 Cycle 顺带修改」）；同 change `design.md:26`（组路径只移除活跃集）、`:112-113`（所有退出路径清理每事务账面）。证据 worktree 提交 `e70731e`（基点 master `d73e848`，源码面与主仓库一致）。登记依据：用户 goal 2026-12-14「以agent派发的模式规划实施ms68，要求遵守各种规范，处理中途发现的iss」按公共规则 › 路由 autopilot 例外构成 MS68 范围内阶段推进的授权，Issue 候选登记属 goal 完成的标准环节；本单元只登记，不修复。
- Environment: Linux x86_64（WSL2），cargo 1.99.1（Plan Context 记录）。证据为源码实读；本条未运行动态复现。登记时主仓库 master `d73e848`，工作区干净；组提交生产路径为 `Database::commit_with_participants`（`src/database.rs:1170-1205`）。

## 缺陷描述

预期：每个把事务移出活跃集的事务终结路径，都同时清空该事务在 `tx_versions` 中的版本账目。`commit` 与 `abort_by_id` 已有此清理；`commit_by_id` 作为同类终结路径也应一致。

实际：`src/transaction/manager.rs:297-305` 的 `commit_by_id` 只在 `active_tx_ids.write().await` 中 `remove(&tx_id)`，随后直接返回——全函数没有 `tx_versions.write().await.remove(&tx_id)`。其唯一生产调用点是组提交决议后段的成员终结 `src/transaction/group.rs:185-229`（`commit_member`：`CommitTxn` 追加并检查等待 → `commit_mark_versions` → `commit_by_id` → 注销未决组登记，`:215` 调 `commit_by_id`），由 `Database::commit_with_participants`（`src/database.rs:1170-1205`）在每笔多文件显式事务提交时使用。因此每笔成功的组提交都会把每个成员（含主库）的 `tx_versions` 条目——`HashMap<String, HashSet<RowId>>`，按事务 id 键控——永久留在 `TransactionManager` 内存中，直到进程退出。

该条目没有后续可达清理点：事务 id 单调分配且跨重开不复用（`advance_past`，`src/transaction/manager.rs:292-294`），后续事务不会覆盖或消费这些条目；对同一 id 再调 `commit`/`abort_by_id` 会先在活跃集移除处返回 `AlreadyCommitted`/`AlreadyAborted`/`NotFound`，走不到清理语句。`commit_by_id` 的 doc 注释仍写「for testing error cases」（`:296`），实际生产路径已在用，注释与使用面不一致。

根因：Confirmed（源码实读）——终结路径缺少清理语句，非竞态。`tx_versions` 的读取点（`commit_mark_versions` `:308-325`、`abort_cleanup_versions` `:337` 起、`discard_tx_version_tables` `:212-246`）都按 id 定向读取，已终结事务的残留条目不参与提交/回滚判定，也不影响 WAL 恢复（`tx_versions` 是纯内存在场状态）。

定性：缺陷——事务终结路径的状态所有权/账面泄漏，造成与已提交行数成正比的无界内存增长；不影响数据正确性，严重度低。判定为实质缺陷的依据：组提交是生产可达路径（`Database::commit_with_participants`），清理缺失是确定性的，且无后续可达清理点；不是测试夹具、一次性脚本或仅错误路径的问题。

## 影响

当前：None——未观察到用户可见故障、数据错误或服务影响；MS68 change 的设计已显式要求其新账面清理独立于 `tx_versions`（`000-initial.md:205`），不阻塞该 change。

潜在（Inferred）：长期运行且频繁使用多文件事务（尤其每个事务写多行）的进程内存持续增长，泄漏量与已提交事务的写入行数成正比；`tx_versions()` / `get_tx_versions()` 诊断与测试访问器返回陈旧条目，可能误导排查（例如等待账面清空的断言会失效）。既有测试只覆盖 `commit` 的清理（`tests/mvcc_commit_test.rs:175` `test_tx_versions_cleared_after_commit`），没有 `commit_by_id` 清理断言，回归不可见。

## 事件记录

None。2026-12-14 MS68 规划期源码调查发现，未引发故障。

## 处置

同类排查（根因模式：事务终结时移出活跃集但不清 `tx_versions`）：
- `src/transaction/manager.rs:297-305` `commit_by_id`——已复现（源码实读 + 生产调用点 `src/transaction/group.rs:215`；本条缺陷本体）。
- `src/transaction/manager.rs:110-148` `commit`——不适用（`:147` 清）。
- `src/transaction/manager.rs:176-201` `abort_by_id`——不适用（`:198` 清）。
- `src/transaction/manager.rs:212-246` `discard_tx_version_tables`——不适用（按表定向移除活跃事务条目，非事务终结路径）。
- `src/database.rs:1258` `reclaim_implicit_tx` → `abort_by_id`——不适用（继承清理）。
- 组提交失败/中止路径：`abort_member` → `abort_by_id` 清；决议前段失败的成员保留在活跃集，属活跃账面——不适用。
- 恢复路径：`tx_versions` 仅内存，无恢复重建——不适用。
- 其他移除活跃集的写入点：`grep -rn 'active.remove\|active_tx_ids.write' src/` 只有 `begin`（插入）、`commit`、`abort_by_id`、`commit_by_id` 四处——除本条外均已覆盖。

修复归属与时机：`commit_by_id` 同时是活跃 change `2026-12-14-ms68-serializable-isolation` T1 的目标函数（该 change 要在 `commit` / `commit_by_id` / `abort_by_id` 清理每事务账面，`000-initial.md:86`；并明确本泄漏不在本 Cycle 修，`:205`）。为避免与 T1 并行修改同一函数，建议在该 change 收尾合并后于 master 另案修复，或由调度器决定在其分支上增补 Iteration；T1 的账面清理不得依赖 `tx_versions` 被清空。修复点为在 `commit_by_id` 成功移出活跃集后执行 `self.tx_versions.write().await.remove(&tx_id)`，并补一条 `commit_by_id` 清理断言（现有 `tests/mvcc_commit_test.rs:175` 只覆盖 `commit`）。本单元只登记，未修复。

2026-12-18 用户批准新路线：scheduled → MS69（待实施）。

2026-12-21 关闭：已修复 → change `2026-12-21-ms69-default-isolation-concurrency`，合并提交 `1bcb203`。

- 修复提交与改动面：`966a071`（Iteration 000 T3）修改 `src/transaction/manager.rs::commit_by_id`（master `:405-424`）：在 `registry.active.remove` 等登记清理并释放 registry 写锁后执行 `self.tx_versions.write().await.remove(&tx_id)`（与 `commit`/`abort_by_id` 同序；`NotFound` 分支不触碰账目），并更新函数 doc；新增库内单测 `transaction::manager::tests::commit_by_id_clears_tx_versions`（`:1309`）；`tests/group_tx_session_test.rs` 新增端到端用例 `group_commit_cleans_member_tx_versions`（`:794`）。
- 复现/回归用例与结果：T3 RED：`cargo test --lib -- --test-threads=1` 624 passed / 2 failed（`commit_by_id_clears_tx_versions` 断言 `tx_versions` 非空）、`tests/group_tx_session_test.rs` 8 passed / 1 failed（组提交后主库 `tx_versions` 非空）；修复后 GREEN：`--lib` 626/0/1、`group_tx_session_test` 9/0/0；Plan Review 在 `436b174` 独立复跑 `cargo test --lib commit_by_id_clears_tx_versions` 1 passed / 0 failed（626 filtered out）。
- 相关验证记录：T3 受影响回归 B01 716/0/1；T2-R1 后 B01 717/0/1、B02 126/0/0；最终树 T8 M19 18 批全量 3186 passed / 0 failed / 3 ignored、覆盖对账 0/0/0；相关批次 B07（含 `group_tx_session_test`/`group_commit_protocol_test`/`group_recovery_test`）89/0/0、B18（`--lib --bins`，含 `commit_by_id_clears_tx_versions`）631/0/1。

## 证据

- 合入后关闭证据（master `1bcb203`，代码/测试/README/benches 树与 Review accepted 的 `79db1c8` 无差异）：`src/transaction/manager.rs:405-424,1309-1335`；`tests/group_tx_session_test.rs:794`；change 产物（合并提交第二父的父提交）：`git show 1bcb203^2^:.agents/changes/2026-12-21-ms69-default-isolation-concurrency/iterations/000-default-rr-contract/000-initial.md`「Act Response」「验证」「Plan Review」与 `iterations/000-default-rr-contract/001-rework.md`「Plan Review」、`iterations/004-iss112-committed-tombstone-recovery/000-initial.md`「验证」。

- 泄漏事实：`src/transaction/manager.rs:297-305`（`commit_by_id` 全文，无 `tx_versions` 清理；doc 注释 `:296`）、`:147`（`commit` 清理）、`:198`（`abort_by_id` 清理）、`:308-325`（`commit_mark_versions` 定向读）、`:292-294`（`advance_past`，id 不复用）、`:212-246`（`discard_tx_version_tables`）、`:337`（`abort_cleanup_versions`）。
- 生产调用点：`src/transaction/group.rs:185-229`（`commit_member`，`:215` 调 `commit_by_id`）；`src/database.rs:1151-1168`（`commit_dispatch` 分流）、`:1170-1205`（`commit_with_participants` 组路径与收敛等待）。
- 规划期在案：change worktree `/home/daivy/orca/workspaces/RTsql/2026-12-14-ms68-serializable-isolation/.agents/changes/2026-12-14-ms68-serializable-isolation/iterations/000-serializable-core/000-initial.md:41-42`、`:205`；同 change `/home/daivy/orca/workspaces/RTsql/2026-12-14-ms68-serializable-isolation/.agents/changes/2026-12-14-ms68-serializable-isolation/design.md:26`、`:112-113`。提交 `e70731e`（基点 `d73e848`），登记时 master HEAD `d73e848`。
- 查重：`grep -rln -i 'tx_versions\|组提交.*泄漏\|账面.*泄漏\|leak' .agents/issues/` 无命中；登记时目录最大编号 ISS84，本条顺延 ISS86。
- 未确认项：泄漏的实际内存量（未测量）；修复后是否需要为组提交补端到端断言；除当前源码枚举的四处活跃集变更点外是否还有未见的终结路径。
