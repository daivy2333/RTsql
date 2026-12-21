# 默认 RepeatableRead/ReadCommitted 下并发 auto-commit 写同一行产生丢失更新、`Key not found` 与同一主键两条可见行

- Status: closed
- Filed: 2026-12-14
- Source: MS68 change worktree `/home/daivy/orca/workspaces/RTsql/2026-12-14-ms68-serializable-isolation` 的 `.agents/changes/2026-12-14-ms68-serializable-isolation/iterations/000-serializable-core/000-initial.md`「Investigation Facts」（`:30-31` 规划期并发复现）与「Risks and Notes」（`:204` 明确「默认级别 auto-commit 并发写缺陷（复现 4/5）只登记 Issue 候选，不在本 change 修复」）；同 change `design.md:46-47`（复现输出）、`:52`（共享闸门推断）、`:162`（风险 5）、`:12`（Iteration Excluded scope）。证据 worktree 提交 `e70731e`（基点 master `d73e848`，源码面与主仓库一致）。登记依据：用户 goal 2026-12-14「以agent派发的模式规划实施ms68，要求遵守各种规范，处理中途发现的iss」按公共规则 › 路由 autopilot 例外构成 MS68 范围内阶段推进的授权，Issue 候选登记属 goal 完成的标准环节；本单元只登记，不修复。
- Environment: Linux x86_64（WSL2），cargo 1.99.1（Plan Context 记录）。证据现场为 2026-12-14 规划期临时测试（已删除）在 change worktree 的运行输出，登记时未重跑。登记时主仓库 master `d73e848`，工作区干净。并发形态为同一 `Database` 句柄/克隆上的 `tokio::join!` 两条 auto-commit `UPDATE`（进程内多任务），不是跨进程。

## 缺陷描述

预期：默认隔离级别（`RepeatableRead` 默认 / `ReadCommitted`）下，同一库上的并发 auto-commit 写语句应串行等价：两条 `UPDATE t SET n=n+1` 都成功，终值 2，`SELECT id,n FROM t` 恰一行；同主键并发 INSERT 的第二条应以带 SQLSTATE 的唯一性冲突拒绝。

实际（`000-initial.md:30-31` 记录的输出）：
- 新库 8/8 轮：一条成功、另一条报 `Execution error: Key not found`，终值 1——一条语句异常失败且丢失更新。
- 同一库后 4 轮：两条都返回 Ok，但 `SELECT id,n FROM t` 返回两行同一主键 `[[1,1],[1,1]]`——同一主键出现两条可见行；终值不是串行等价结果。
- 同主键并发 INSERT：第二条稳定 `Execution error: Duplicate key`，无 SQLSTATE。唯一性拒绝本身符合预期，但错误没有 SQLSTATE 分类，调用方无法按类别处理。

位置/机制（代码事实，Confirmed）：
- `src/pipeline.rs:650-655` auto-commit 写叶对写形状计划只取共享类写闸门 `acquire_write_gate_shared()`，持至语句完成；共享类不排斥其他共享持有者，故并发 auto-commit 写语句之间不互斥。`src/pipeline.rs:935-938` 的路由 DML 附加目标同型取共享闸门。
- 独占类写闸门只在显式事务首写（`src/pipeline.rs:1714`）、参与目标（`:1742`）与 CALL 参与写（`:3188`）取得；`src/database.rs:1923-1950` 的持有注册表按事务 id 服务跨语句事务，不覆盖 auto-commit 单语句。
- 同一主键两条可见行属状态所有权/可见性错误：数据页/索引上同一主键的版本链在并发更新下被分叉或重复。具体竞态点（`Key not found` 的产生路径、重复可见行的写入/扫描路径）未做源码级确认。

根因：部分确认。闸门类别（共享而非独占）是代码事实；MS68 在 Serializable 下改为独占（T3）即预期规避该形态。两条故障输出的具体竞态机制 Unconfirmed——Plan Context 记录的是现象与闸门形态的关联，未定位到版本链/索引维护的具体代码路径。

定性：缺陷——默认隔离级别下的并发正确性与数据可见性缺陷（同一主键两条可见行属状态所有权/可见性错误）。与 MS68 的 Serializable 合同分开：Serializable 通过 auto-commit 写语句独占闸门规避该形态，但默认 RR/RC 不受该 change 保护，行为不因 Serializable 交付而修复。

严重度：高（默认级别可产生丢失更新与同一主键两条可见行；是否在 checkpoint/重开后持久保留未验证）。可达面为进程内多任务/多句柄并发写；跨进程多写不在进程内闸门覆盖范围（MS62 既有边界），不属本条新增面。

## 影响

当前：任何在默认级别下用同一 `Database` 句柄（含克隆）并发执行 auto-commit 写同一表/行的调用方都可能遇到：语句异常失败（`Key not found`）、丢失更新、同一主键两条可见行。上述错误均无 SQLSTATE（`storage_error_sqlstate` 只映射 53200/23514/23503/2BP01，`src/pipeline.rs:2310-2321`），调用方与 CLI 只能按文本判别。

潜在（Inferred）：重复可见行若被后续语句、索引重建、checkpoint 或备份消费，可能扩散为持久化重复或索引不一致；本次证据只覆盖语句后 `SELECT` 的现场，未验证持久化与重开行为。MS68 的 README 改动不得暗示默认级别已安全（`design.md:162` 风险 5）。

## 事件记录

None。2026-12-14 MS68 规划期并发复现中发现，未引发用户、数据或服务故障；未做异常恢复或回滚。

## 处置

同类排查（根因模式：默认级别下写语句只持共享类写闸门、并发写者不互斥）：
- `src/pipeline.rs:650-655` auto-commit 写叶（主库）——已复现（上述复现输出）。
- `src/pipeline.rs:935-938` 路由 DML 附加目标（auto-commit 形态）——同源代码形状，未单独复现，待确认。
- auto-commit CALL（`src/pipeline.rs:802-830` 叶取共享闸门；handler 主库写经 `OperationContext::write_row`，主库分支不取额外闸门、只对参与库取独占 `src/pipeline.rs:3161-3190`）——同源可达形态，未单独复现，待确认。
- `PreparedStatement::execute`（`src/database.rs:2106-2114`）收敛到 `execute_stage` 同一叶——不适用（非独立出现点，随主叶修复覆盖）。
- 显式事务 in-tx 首写与参与目标（`src/pipeline.rs:1714`、`:1742`、`:3188`）——不适用（独占闸门已互斥；显式事务在默认级别下的丢失更新/写偏斜是另一问题，见 MS68 规划复现 1/2 与 ISS70，不作为本根因出现点）。
- 读语句不取闸门（`src/pipeline.rs:640` 注释）——不适用。

修复归属与时机：目标文件 `src/pipeline.rs` 的 auto-commit 写臂落在活跃 change `2026-12-14-ms68-serializable-isolation` 的改动范围内（T3 按 isolation 分派该臂闸门类别），但该 change 的 Cycle Scope 明确排除本缺陷修复（`000-initial.md:12`、`:204`）。按公共规则 › 默认工作模式：若修复在该 change 活跃期间进行，应在其分支上增补 Iteration（不得与 T3 的闸门类别改动冲突）；若在其收尾合并后进行，则在 master 直接修复。由调度器决定时机。本单元只登记，未修复、未排期到 MSxx。

修复方向（供后续单元参考，未验证）：使默认级别下的 auto-commit 写语句互斥（例如独占写闸门或等价串行化），并定位同一主键两条可见行的版本链/索引维护竞态；`Duplicate key` / `Key not found` 的错误分类是否需要 SQLSTATE 单独裁定。

2026-12-18 用户批准新路线：scheduled → MS69（待实施）。

2026-12-21 关闭：已修复 → change `2026-12-21-ms69-default-isolation-concurrency`，合并提交 `1bcb203`。

- 修复提交与改动面：`97d45ad`（Iteration 001 T4/T5/T6）将 auto-commit 写闸门统一为独占并删除旧共享分派（`src/pipeline.rs` `AutoCommitWriteGate`、`src/database.rs` 删除 `acquire_write_gate_shared`），默认 RR/RC/Serializable 的 auto-commit 写语句互斥串行；`966a071`（Iteration 000 T1/T2）接入默认 RR begin 快照/语句视图与过期写 40001/毒化（`src/database.rs::statement_snapshot`、`src/executor/{insert,update,delete,upsert}.rs`、`src/pipeline.rs`）；`436b174`（Iteration 000 Cycle 001 T2-R1）补路由参与库 40001 传播毒化；`f7020f4`（Iteration 003 T9/D9）保持 6 个 DML/CALL 形状全隔离级别独占，仅 9 个 DDL 形状在默认 RR/RC 改回共享。最终 master 坐标：`src/pipeline.rs:626-653`（`AutoCommitWriteGate::{Shared,Exclusive}`/`acquire`）、`:1142-1198`（`WritePlanClass`/`WritePlanKind::takes_exclusive_gate`/`write_plan_kind`，`Data` 全隔离级别独占）、`:687-689` 与 `:980-982`（主库叶/路由附加目标取闸门）；`src/database.rs:1953-1996`（独占/共享 `acquire_write_gate*`）。
- 复现/回归用例与结果：`tests/default_concurrency_test.rs` 6 用例（`default_auto_commit_increments_are_serial` `:87`、`default_auto_commit_duplicate_insert_keeps_one_row` `:119`、`read_committed_auto_commit_writes_are_serial` `:177`、`routed_auto_commit_writes_are_serial` `:238`、`default_auto_commit_writes_exclude_each_other` `:294`、`default_auto_commit_write_times_out_behind_explicit_tx` `:371`）先行 RED 1 passed / 5 failed（`Key not found`、同主键两写均成功、写不互斥）→ 修复后 GREEN 6/0/0；`tests/statement_cancellation_test.rs::concurrent_statement_does_not_abort_other_statement_tx`（`:289`）按独占合同改写后 9/0/0；`tests/default_isolation_test.rs` 14/0/0、`tests/serializable_isolation_test.rs` 19/0/0（master 计数）。`default_auto_commit_duplicate_insert_keeps_one_row` 断言并发同主键恰一成功、另一条保留 `Duplicate key` 文案且 `sqlstate: None`：按已批准 R5 范围保持既有错误面，未新增该错误的 SQLSTATE 分类（`Key not found` 不再出现）。
- 相关验证记录：T4 受影响回归（M19 两批）B01 700/0/1、B02 124/0/0；最终树 T8 持锁重跑 M19 全量 18 批（N=204：17×12 文件 + `--lib --bins`）全部批次退出 0，合计 3186 passed / 0 failed / 3 ignored，覆盖对账 missing/extra/duplicate 全 0；相关批次 B05（`default_concurrency_test`/`default_isolation_test`）123/0/0、B14（`serializable_isolation_test`/`single_writer_guard_test`/`statement_cancellation_test`）174/0/0、B02（`caller_operation_test` 等）107/0/0、B03（`cross_db_dml_test` 等）321/0/2、B18（`--lib --bins`）631/0/1。

## 证据

- 合入后关闭证据（master `1bcb203`，代码/测试/README/benches 树与 Review accepted 的 `79db1c8` 无差异）：`src/pipeline.rs:626-653,687-689,980-982,1142-1198`；`src/database.rs:1059-1078,1953-1996`；`tests/default_concurrency_test.rs:87-417`、`tests/statement_cancellation_test.rs:289`、`tests/default_isolation_test.rs`（14 用例）、`tests/serializable_isolation_test.rs`（19 用例）；change 产物（合并提交第二父的父提交）：`git show 1bcb203^2^:.agents/changes/2026-12-21-ms69-default-isolation-concurrency/iterations/001-concurrent-write-and-delivery/000-initial.md`「Act Response」「Plan Review」与 `git show 1bcb203^2^:.agents/changes/2026-12-21-ms69-default-isolation-concurrency/iterations/004-iss112-committed-tombstone-recovery/000-initial.md`「验证」「Plan Review」（`1322cb0` 判 accepted）。

- 现象与输出：change worktree `/home/daivy/orca/workspaces/RTsql/2026-12-14-ms68-serializable-isolation/.agents/changes/2026-12-14-ms68-serializable-isolation/iterations/000-serializable-core/000-initial.md:30-31`（Investigation Facts；提交 `e70731e`，基点 `d73e848`）；同 change `/home/daivy/orca/workspaces/RTsql/2026-12-14-ms68-serializable-isolation/.agents/changes/2026-12-14-ms68-serializable-isolation/design.md:46-47`（复现全文）、`:52`（推断）、`:162`（风险 5）、`:12` 与 `:204`（排除 scope）。
- 代码位置：`src/pipeline.rs:650-655`（auto-commit 共享闸门）、`:935-938`（附加目标共享）、`:802-830`（CALL auto-commit 臂）、`:1714`/`:1742`/`:3188`（独占闸门点）、`:3161-3190`（CALL 主库写不取闸门、参与库独占）、`:2310-2321`（SQLSTATE 映射）、`:640`（读路径不取闸门）；`src/database.rs:1901`（共享闸门取得）、`:1923-1950`（持有注册表）；`src/transaction/manager.rs:55-111`（auto-commit 事务逐语句 begin/commit 账面）。
- 查重：`grep -rln -i 'Key not found\|并发.*自增\|同一主键.*两行\|重复可见\|auto-commit.*并发' .agents/issues/` 无命中；登记时目录最大编号 ISS84（现有 ISS69/ISS70/ISS82/ISS83/ISS84），本条顺延 ISS85。
- 未确认项：`Key not found` 与同一主键两条可见行的具体竞态机制与代码路径；故障是否在 checkpoint/重开后持久保留；路由附加目标与 CALL 形态能否复现；跨进程多写是否受影响（进程内闸门不覆盖，未测试）。
