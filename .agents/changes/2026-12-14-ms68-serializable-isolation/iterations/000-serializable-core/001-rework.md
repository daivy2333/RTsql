# Iteration 000 / Cycle 001: 毒化事务游标读取闭合

## Plan Context

- Status: ready
- Cycle Type: rework

**Cycle Scope**

- Change tasks: T2（repair item T2-R1）
- Acceptance gaps: A4 / R4（S8）/ design D3：Serializable 冲突毒化事务经 `Database::open_rows_in_tx` 与 `Database::open_rows_in_tx_with_params` 仍可打开游标并读出 begin 快照行，而不是返回 SQLSTATE `40001`。
- Repair items: T2-R1
- Inherited scope: proposal 的 R1–R7、R9、R10（R8 属后续 Iteration）；design 的 D1–D8、D10–D12 既有合同；父 Cycle 000 已交付且未变化的 T1–T4 行为（`TxRegistry` 原子账面与 begin 快照、首写 epoch 校验、毒化/回滚/COMMIT 合同、Serializable 写闸门延迟释放、T3 独占 auto-commit、T4 会话/CLI/SQLSTATE 透传与中英文 README）。这些行为在本 Cycle 只保持，不重新实现。
- Excluded scope: 多文件组中止（T5/Iteration 001）、收尾全量（T6）、新增功能或入口、默认 RR/RC 行为变化、跨文件快照一致性、DDL 串行化、并行多写者、既有 Issue 候选 ISS85/ISS86/ISS109 的修复、父 Review 的 40001 常量重复 Minor。
- Applicable M: M13（async 路径不持 `std::sync::Mutex` 跨 `.await`）；M19（单目标或分批验证各自独立调用、`--test-threads=1`、批间串行；本 Cycle 为受影响回归，不跑全量，不取仓库级锁）。

**Objective**

Serializable 显式事务被串行化冲突毒化后，经公开游标打开入口 `Database::open_rows_in_tx` 与 `Database::open_rows_in_tx_with_params` 发起的任何语句立即返回携带 SQLSTATE `40001` 的既有毒化错误，不返回游标、不读取任何行、无副作用；非毒化 Serializable 事务游标仍读 begin 快照，auto-commit 游标与 RR/RC 游标行为逐字节不变。

**Background**

父 Cycle 000 在提交 `3616f10` 报告 `reported`，交付 T1、T3、T4 与 T2 的执行叶校验/毒化/提交合同；Plan Review 按 R4 与 A4 复核时实跑发现验收缺口：`pipeline::open_rows` 是 `open_rows_in_tx` 的直接执行通道，仅调用 `statement_snapshot(tx_id)` 并构造执行器，不经过带毒化检查的 `execute_stage_in_tx_routed_gated`，因此毒化事务仍可经游标读取。根因分类为 Plan 遗漏（T2 Targets 只列 in-tx 执行叶，未列游标打开点）；修复需要新的 repair item 与目标函数，故在本 Iteration 建立 rework Cycle，Iteration Plan 不变。

**Investigation Facts**

- Starting point: 本 worktree 位于分支 `changes/2026-12-14-ms68-serializable-isolation`，HEAD `3616f10`（父 Cycle Act 提交），工作区干净；父 Cycle 受影响回归集结果沿用（`--lib` 625 passed / 0 failed / 1 ignored，`serializable_isolation_test` 16 passed / 0 failed，其余列于父 Act Response 验证节）。父 Cycle Plan Context 的并发复现与验证结论未失效部分直接沿用。
- Current-State Evidence（Plan Review 实读代码与一次定向复现）：
  - `src/database.rs:1104-1120`：`Database::open_rows_in_tx` / `open_rows_in_tx_with_params` 直接委托 `pipeline::open_rows(self, sql, params, Some(tx.id()))`。
  - `src/pipeline.rs:2497-2527`：`open_rows` 依次执行 `prepare_cursor_plan`（`:2440`）→ `readonly_rejection` → `is_row_producing` → `database.statement_snapshot(tx_id)`（`:2517`）→ `create_executor_from_plan`；全程没有 `is_poisoned` 检查。
  - `src/database.rs:1029-1039`：Serializable 下 `statement_snapshot(Some(tx_id))` 返回 `transaction_manager.tx_snapshot(tx_id)`；`src/transaction/manager.rs:315-323` 的 `poison` 只登记毒化集合，不移除 begin 快照账面，因此毒化事务的 `tx_snapshot` 仍为 `Some`。
  - `src/pipeline.rs:1756-1763`：`execute_stage_in_tx_routed_gated` 首行已有 Serializable 毒化检查并返回 `serialization_poisoned_error(tx_id)`；`src/pipeline.rs:1169-1176` 为该错误 helper（固定前缀 `serialization failure: ` 与 `SERIALIZATION_FAILURE_SQLSTATE`，`src/pipeline.rs:1153`）。该检查不在 `open_rows` 路径上。
  - 公开的其余显式事务入口 `Database::execute_in_tx`（`src/database.rs:1496`）、`Database::execute_in_tx_with_params`（`:1507`）、`PreparedStatement::execute_in_tx`（`:2175`）都经 `execute_stage_in_tx` → `execute_stage_in_tx_routed_gated`，已有毒化检查；仅游标打开两个入口绕过。`tests/result_consumption_test.rs:290,314,337,362` 使用 `open_rows_in_tx` / `_with_params`，当前无 Serializable 毒化覆盖。
  - Plan Review 定向复现（临时测试文件已删除，工作区干净）：Serializable 库建 `t(1,0)`，tx1/tx2 begin，tx1 `UPDATE t SET n=1` 并提交，tx2 `execute_in_tx("UPDATE t SET n=2 ...")` 返回 SQLSTATE `40001` 毒化后，`db.open_rows_in_tx("SELECT n FROM t WHERE id = 1", &tx2)` 返回 `Ok(cursor)`，`cursor.next_batch(10)` 返回 `Ok([[Int(0)]])`；期望为 `Err(SqlError { sqlstate: Some("40001"), ... })`。命令：`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test zz_plan_review_tmp -- --test-threads=1 --nocapture`，唯一用例失败于 `poisoned tx opened a cursor and read: Ok([[Int(0)]])`。
- 已确认的实现约束：`open_rows` 同时服务 auto-commit（`tx_id: None`）与显式事务（`Some`）；只有 `Serializable` 且毒化事务需要拒绝；毒化错误文案与 SQLSTATE 由既有 helper 固定；无其他未决未知项。

**Implementation Guidance**

1. 在 `src/pipeline.rs::open_rows` 中，对 `tx_id: Some(id)` 且 `database.isolation == IsolationLevel::Serializable` 且 `database.transaction_manager.is_poisoned(id).await` 返回 `Err(serialization_poisoned_error(id))`。检查放在 `prepare_cursor_plan(...).await?` 成功之后、`readonly_rejection` / `is_row_producing` / `statement_snapshot` / `create_executor_from_plan` 之前：与 in-tx 执行叶先于只读拒绝的相对次序一致，并保留解析/计划错误的既有优先级。
2. 复用现有 `serialization_poisoned_error` 与 `is_poisoned`；不新增错误文案、不重复定义 SQLSTATE 常量；不取写闸门、不改 `statement_snapshot`、不引入新锁或新字段。
3. 在 `tests/serializable_isolation_test.rs` 新增用例覆盖毒化后的 `open_rows_in_tx` 与 `open_rows_in_tx_with_params`（返回 40001、不产生游标或行、ROLLBACK 成功清理）、以及非毒化 Serializable 事务游标经 begin 快照可正常读取。不把临时复现文件重建为常驻夹具。
4. 只改 `open_rows` 毒化分支与上述测试；不改执行器树、`Snapshot`、WAL、组提交、CLI、README，不处理范围外 Issue。

**Task Definitions**

### T2-R1: 毒化 Serializable 事务的游标打开入口返回 SQLSTATE 40001

- Requirement/Scenario: R4（S8）、A4；design D3；来源父 Cycle 000 Plan Review。
- Depends on: None（继承父 Cycle 已交付的毒化账面与错误 helper）。
- Targets: `src/pipeline.rs::open_rows`；`tests/serializable_isolation_test.rs`。
- Current behavior: `Database::open_rows_in_tx` / `open_rows_in_tx_with_params` → `pipeline::open_rows` 对 `Some(tx_id)` 直接取 `statement_snapshot` 并构造执行器，无 `is_poisoned` 检查；毒化 Serializable 事务可打开游标并读到 begin 快照的旧行（实测 `Ok([[Int(0)]])`）。
- Required behavior:
  - Serializable 下，毒化事务经 `Database::open_rows_in_tx` 或 `open_rows_in_tx_with_params` 打开游标返回 `SqlError { message: "serialization failure: transaction <id> was aborted by a serialization conflict; roll back and retry the transaction", sqlstate: Some("40001") }`（与 in-tx 执行叶同一 `serialization_poisoned_error`），不返回游标、不读取行、不构造执行器。
  - 检查在 `prepare_cursor_plan` 之后、`readonly_rejection` / `is_row_producing` / `statement_snapshot` / 执行器构造之前；解析和计划失败的既有错误优先级与 `execute_in_tx` 一致。
  - 非毒化 Serializable 事务经 `open_rows_in_tx` 仍按 begin 快照读取；auto-commit 游标（`tx_id: None`）与 RR/RC 游标行为逐字节不变。
- Preserve: `statement_snapshot` 语义；非毒化路径的只读拒绝与 `STREAMING_REQUIRES_ROWS` 拒绝；游标执行错误面；既有毒化错误文案与 SQLSTATE；默认级别全部行为。
- Forbidden: 改执行器树、`Snapshot` 可见性公式、WAL、组提交、CLI 或 README；新增或改写 40001 错误文案/常量；在 `open_rows` 取写闸门；修复 ISS85/ISS86/ISS109 或父 Review 的 Minor；扩大到多文件（T5）。
- Test: `tests/serializable_isolation_test.rs` 新增 `serializable_conflicted_tx_poisoned_open_rows_returns_40001`：
  - 场景：Serializable 库建表，tx1/tx2 begin，tx1 首次写并提交；tx2 首次写返回 40001 毒化；随后分别调用 `open_rows_in_tx` 与 `open_rows_in_tx_with_params` 均返回 `Err` 且 `sqlstate == Some("40001")`、消息以 `serialization failure: ` 开头并点名 tx2 id；tx2 `rollback` 成功且毒化清除；另起非毒化 Serializable 事务打开游标读到 begin 快照值。
  - RED：`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test serializable_isolation_test serializable_conflicted_tx_poisoned_open_rows_returns_40001 -- --test-threads=1` 失败（当前返回 `Ok(cursor)` 并读出旧行）。
  - GREEN：同命令通过；同一文件整目标通过。
  - 失败含义：游标入口漏毒化检查、检查误拒非毒化事务或错误不是 40001。
- Additional verification: 受影响游标回归 `tests/result_consumption_test.rs`（`open_rows_in_tx` / `_with_params` 既有行为）。若实现同时触及共享助手或 `src/database.rs`，追加 `--lib`。

**Invariants**

- 默认 RepeatableRead 与 ReadCommitted 的全部可观察行为不变（快照、闸门、错误文案与 SQLSTATE）。
- 毒化事务的唯一错误面保持既有 `serialization_poisoned_error` 文案与 SQLSTATE `40001`；`DatabaseLocked` 仍无 SQLSTATE。
- 锁序 `write_gate → session_gate` 与既有闸门持有纪律不变；游标打开不新增闸门。
- 不引入身份/运行归属机制、判定层或测试专用协议。

**Acceptance**

- 父 Cycle A4 的语句面闭合：毒化 Serializable 事务经公开游标入口（含参数版本）打开查询返回 SQLSTATE 40001，不产生游标、行或副作用；ROLLBACK 成功清理并允许整笔重试。
- 非毒化 Serializable 事务游标读取 begin 快照；auto-commit 与 RR/RC 游标行为不变。
- 父 Cycle 的 A1–A3、A5–A10 结论沿用不变，不重验未变化范围。

**Verification**

- 新用例为真实入口执行：`Database::open_with_isolation(Serializable)` + `execute_in_tx` + `open_rows_in_tx` / `open_rows_in_tx_with_params` 的返回值与行集，不建立判定层。
- 受影响回归（默认档、非全量、不取仓库级全量锁）：`cargo test --test serializable_isolation_test -- --test-threads=1`、`cargo test --test result_consumption_test -- --test-threads=1`；每批独立调用、批间串行。若代码落点超出 `pipeline::open_rows` 或触及共享 helper，按实现说明追加 `--lib`。
- 失败即保留当前任务并回报，不重跑全量。

**Gate 2 Readiness**

PASS（无 BLOCKED，无 SKIPPED）。父 Cycle 000 已 PASS 且未变化的维度沿用；本 Cycle 只补 Acceptance gap T2-R1 的目标、测试与验证边界，需求与设计不变。用户批准来源：本次派发 goal 注入覆盖 MS68 范围内的计划与返工产物；无方案分叉。R4/A4 映射：T2-R1 → `serializable_conflicted_tx_poisoned_open_rows_returns_40001`（另由既有 `serializable_conflicted_tx_poisons_until_rollback` 覆盖执行面）。

**Risks and Notes**

- 检查只对 `tx_id: Some` + Serializable + 毒化生效；`open_rows` 的 auto-commit 路径与 RR/RC 路径不得产生新分支行为。
- 解析/计划在检查之前，非法 SQL 保持既有 parse/plan 错误优先级（与 `execute_in_tx` 一致）。
- 范围外既有 Issue ISS85（默认级别 auto-commit 并发同行写）、ISS86（组提交 `commit_by_id` 泄漏 `tx_versions`）、ISS109（UPDATE→DELETE 回滚重复索引条目）不在此修复。
- 父 Review 记录的 40001 字面量重复 Minor 不在本 Cycle 处理。
- Persisted Evidence 省略（`none`）：新增用例与受影响回归的实际命令/结果写入 Act Response 即可。

## Act Response

- Status: reported
- 完成的 repair item：T2-R1

### 实际改动

- T2-R1：`src/pipeline.rs::open_rows` 在 `prepare_cursor_plan` 成功后、`readonly_rejection` / `is_row_producing` / `statement_snapshot` / `create_executor_from_plan` 之前，对 `tx_id: Some(id)` 且 `database.isolation == IsolationLevel::Serializable` 且 `transaction_manager.is_poisoned(id).await` 返回既有 `serialization_poisoned_error(id)`；不构造执行器、不取写闸门，auto-commit（`None`）与 RR/RC 路径无新增分支。`tests/serializable_isolation_test.rs` 新增 `expect_cursor_serialization_failure` 与 `serializable_conflicted_tx_poisoned_open_rows_returns_40001`：毒化事务经 `open_rows_in_tx` 与 `open_rows_in_tx_with_params` 均返回 `Err`（SQLSTATE `40001`、消息以 `serialization failure: ` 开头并点名事务 id），不留副作用；`rollback` 清理毒化并整笔重试成功；非毒化 Serializable 事务经游标仍读 begin 快照。

### 与计划的偏差

无。改动限定在 Targets 两文件，复用既有 `is_poisoned` 与 `serialization_poisoned_error`；未触及执行器树、Snapshot、WAL、组提交、CLI 或 README。

### 自检

- 按 review › 清单任务级短表逐项核对 T2-R1：需求符合（R4/S8、A4、design D3，两个公开游标入口均经 `open_rows` 覆盖，检查次序与执行叶一致）、先行测试与 GREEN 证据、diff 全在计划内、错误/边界/状态与资源生命周期正确、无新增警告、无身份证明机制或判定层。
- 已修复：无，本轮首次实现即通过自检。
- 遗留 Minor：无本 Cycle 引入项；父 Review 记录的 `StorageError::sqlstate()` 40001 字面量重复 Minor 按 Excluded scope 未处理。

### 验证

- TDD RED：实现前执行 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test serializable_isolation_test serializable_conflicted_tx_poisoned_open_rows_returns_40001 -- --test-threads=1`，结果 FAILED（`0 passed; 1 failed; 16 filtered out`，`poisoned open_rows_in_tx: expected SQLSTATE 40001, got Ok(cursor)`）。
- TDD GREEN：实现后同命令通过（`1 passed; 0 failed; 16 filtered out`）。
- 受影响回归集（默认档，非全量，不取 `full-test.lock`；每批独立调用、`--test-threads=1`、批间串行）：
  - `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test serializable_isolation_test -- --test-threads=1`：17 passed; 0 failed; 0 ignored
  - `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test result_consumption_test -- --test-threads=1`：16 passed; 0 failed; 0 ignored
- 未追加 `--lib`：代码落点仅 `pipeline::open_rows`，未修改共享助手或 `src/database.rs`。
- Acceptance 覆盖：A4 的游标入口由新用例直接覆盖；非毒化 Serializable begin 快照与自动提交/RR/RC 不变由同一用例与既有 `serializable_isolation_test` 用例覆盖。父 Cycle A1–A3、A5–A10 结论沿用（未变化范围不重验）。

### Experience Candidates

None

### 未解决问题

无本 Cycle 范围内的阻塞或未完成项；ISS85、ISS86、ISS109 与父 Review 的 40001 字面量重复 Minor 在范围外，保持未处理。

## Plan Review

- Review Result: accepted

**Findings**

- 修复一致（偏差原因：无；父 Cycle 缺口为 Plan 遗漏）：本 Cycle 提交 `52aba27` 的 diff 为 `00cdf45..52aba27`，仅 3 个文件——`src/pipeline.rs` +9、`tests/serializable_isolation_test.rs` +115、Cycle 文件 +35；与 Act Response 声明一致，无计划外修改。`src/pipeline.rs::open_rows`（`:2504-2511`）在 `prepare_cursor_plan`（`:2440`）之后、`readonly_rejection` / `is_row_producing` / `statement_snapshot` / `create_executor_from_plan` 之前，对 `tx_id: Some(id)` 且 `database.isolation == IsolationLevel::Serializable` 且 `is_poisoned(id)` 返回既有 `serialization_poisoned_error(id)`；不构造执行器、不取写闸门、不新增错误文案/常量/锁/字段。auto-commit（`tx_id: None`）与 RR/RC 路径不进入该分支。
- 优先级次序与执行叶一致：`execute_in_tx_with_params`（`src/pipeline.rs:1665-1718`）亦在解析/计划/参数物化后进入 `execute_stage_in_tx_routed_gated`，后者先毒化检查（`:1756-1763`）再只读拒绝；`open_rows` 同为解析/计划后毒化、再只读拒绝/行产判定。非法 SQL 与计划错误保持既有优先级。
- A4 / R4（S8）/ design D3 闭合：`Database::open_rows_in_tx`（`src/database.rs:1104-1110`）与 `open_rows_in_tx_with_params`（`:1113-1120`）均委托 `pipeline::open_rows`；新用例 `serializable_conflicted_tx_poisoned_open_rows_returns_40001`（`tests/serializable_isolation_test.rs:524`）经 Serializable 真实文件入口：tx1/tx2 begin → tx1 写并提交 → tx2 首写 40001 毒化 → 两个公开游标入口均 `Err`（SQLSTATE `40001`、`serialization failure: ` 前缀、点名 tx2 id，`Ok(_) => panic` 杜绝返回游标、无行/副作用）→ `rollback` 成功且毒化清理 → 整笔重试成功；另验证非毒化 Serializable 事务在并发 auto-commit 提交后经游标仍读 begin 快照（2）而提交后 visible 值为 5，tx3 只读提交成功。父 Cycle A1–A3、A5–A10 涉及代码未改动（diff 只在 `open_rows` 新增分支并新增测试），结论沿用成立。
- 验证沿用（来源：Act Response 提交 `52aba27` 的验证节；HEAD `52aba27`，`git status` 干净，覆盖代码未变化，按规划评审规则不重复运行）：RED `cargo test --test serializable_isolation_test serializable_conflicted_tx_poisoned_open_rows_returns_40001 -- --test-threads=1` 首跑 0 passed / 1 failed / 16 filtered out（`expected SQLSTATE 40001, got Ok(cursor)`）；GREEN 同命令 1 passed / 0 failed；受影响回归 `serializable_isolation_test` 17 passed / 0 failed / 0 ignored、`result_consumption_test` 16 passed / 0 failed / 0 ignored（各批独立调用、`--test-threads=1`、批间串行，未取全量锁）。Act 未追加 `--lib` 的理由成立（未改共享助手或 `src/database.rs`）。Plan 独立阅读 diff、调用链与测试后未发现需要补跑的覆盖疑点。
- 非阻塞 Minor（偏差原因：Act 偏离，既有）——父 Review 记录的 `src/storage/error.rs::sqlstate()` 40001 字面量与 `pipeline::SERIALIZATION_FAILURE_SQLSTATE` 重复，按 Excluded scope 未处理，行为与测试一致，不阻塞 Acceptance；本 Cycle 未新增 Minor、无新增 Issue 候选。身份证明机制检查：diff 无 Hash/指纹、revision pin、run-id、session/execution ID、peer/host pin、worktree freeze、artifact manifest、日志链或专用判定层；测试只读真实入口返回值、行集与 SQLSTATE。证据省略（`none`），无需 Evidence 目录。

**Evidence**

- 评审范围：`git diff 00cdf45..52aba27 --stat`（3 files, +159/-0）与完整 diff；`src/pipeline.rs:2497-2540`（`open_rows`）、`:2440-2492`（`prepare_cursor_plan`）、`:1652-1763`（`execute_in_tx_with_params` + 执行叶毒化检查）、`:1776-1792`（首写校验）、`:1160-1177`（错误 helper）、`src/database.rs:1090-1120`（四个游标入口）、`src/transaction/manager.rs:315-323`（`is_poisoned`/`poison`）。
- 测试与验证：`tests/serializable_isolation_test.rs:260-276`（`expect_cursor_serialization_failure`）、`:524-617`（新用例 3 个场景段）；Act Response 验证节记录的 RED/GREEN 与两批受影响回归实际计数（如上沿用）。
- 父 Cycle 结论沿用：Iteration 000 / Cycle 000 Plan Review 的 A1–A3、A5–A10 结论与 `3616f10` 核对记录；本 Cycle 代码未触及相应路径。

**Follow-up Decision**

- `accepted`：唯一缺口 A4 的公开游标入口已闭合且不影响其他 Acceptance；无阻塞项，无未声明的范围扩张，无需当前 Cycle 修复或后继 rework/replan Cycle。
- 按 tasks.md 既有 Iteration Plan 展开下一 Iteration `001-cross-file-and-release`（T5/T6）；Iteration Plan 保持不变。

**Next Cycle**

None

**Next Iteration**

`.agents/changes/2026-12-14-ms68-serializable-isolation/iterations/001-cross-file-and-release/000-initial.md`
