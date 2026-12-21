# DO UPDATE 未对 DECIMAL/BLOB 做写强制转换，与 UPDATE 路径不一致

- Status: open
- Filed: 2026-12-21
- Source: Lean change `2026-12-20-lean-formal-verification`（worktree `/home/daivy/projects/RTsql-changes/2026-12-20-lean-formal-verification`，分支 `changes/2026-12-20-lean-formal-verification`，HEAD `5de08fc`，尚未合并 master）Iteration 007（MS87 Executor 集合、窗口、递归与写路径约束门）Plan Context `/home/daivy/projects/RTsql-changes/2026-12-20-lean-formal-verification/.agents/changes/2026-12-20-lean-formal-verification/iterations/007-ms87-set-window-recursive-write-gates/000-initial.md:63`「已发现观察（Issue 候选，记录不改产品）」与 `:158`「Risks and Notes · 写门模型边界风险」；规划期现状核对发现并记入该 Iteration Plan Context。由用户 goal 2026-12-21「以agent派发的形式继续规划处理，要求遵守各种规范，处理中途发现的iss」按 M20/M23 派发 `experience-recorder` 登记。
- Environment: Linux x86_64（WSL2），rustc/cargo 1.99.1；主仓库 master `586d3d5`（缺陷位于 `src/executor/upsert.rs`），Lean 分支 `5de08fc` 同型存在。证据形态：静态源码核对，未动态复现。

## 缺陷描述

缺陷性质：已确认（静态源码核对；动态未复现）。

语法可达性：本仓库支持的是 `INSERT ... ON CONFLICT ... DO UPDATE SET`（含 `INSERT ... SELECT ... ON CONFLICT ... DO UPDATE` 与路由附加目标上的 upsert）；MySQL `ON DUPLICATE KEY UPDATE` 在计划期点名拒绝（`src/parser/planner/ddl_dml.rs:619-622`、`tests/planner_test.rs:1799-1814`），不进入执行器。下文「DO UPDATE」指该可达形态。

预期：`UPDATE` 与 DO UPDATE 对 DECIMAL/BLOB 赋值走同一写强制转换 `coerce_decimal_blob_write`（`src/executor/value.rs:192-238`）：DECIMAL 列 Null 放行、Decimal 按列 precision/scale 拟合（丢弃位非零或位数超限拒绝 `ColumnTypeMismatch`）、Int 按 (n, 0) 拟合、String 解析后拟合、Float/其他拒绝；BLOB 列仅接受 Null/Blob，其余拒绝 `ColumnTypeMismatch`。同一赋值在两条写路径上的接受集合、归一后存储形态、错误类别与门序应一致。

实际：`src/executor/upsert.rs::apply_do_update`（`:632`）逐赋值只调用 `coerce_datetime_write`（`:679`），**未调用 `coerce_decimal_blob_write`**；其后的一般类型门（`:780-803`）仅按值变体放行任意 `Value::Decimal`（匹配任意 `ColumnType::Decimal { .. }`）与 `Value::Blob`，不拟合 precision/scale、不解析字符串/整数。按实际代码确认，形态是「不做转换」而非「转换规则不同」。对照与具体差异：

- 对照写路径：`src/executor/update.rs::update_row_at_impl`（`:553`）Step 4 逐赋值调用 `coerce_datetime_write`（`:621`）后调用 `coerce_decimal_blob_write`（`:625`）；FK 检查段预演 `preview_assigned_row`（`:327-363`）在 `:351` 同样调用。`src/executor/insert.rs::InsertExecutor::next`（`:556-580`）在 `:572` 调用同型转换；`src/executor/upsert.rs::prepare_row`（`:273-294`）在 `:288` 调用，故 upsert 无冲突插入臂与 REPLACE 重插臂已覆盖，仅 DO UPDATE 臂缺失。
- DECIMAL 数值字面量：plan 期 `literal_for_column`（`src/parser/planner/ddl_dml.rs:985-1021`）把 Number 解析为 `Value::Decimal`（保留源 scale，不按列精度拟合）。DO UPDATE 跳过 coercion，原样序列化写入（`src/storage/page_format/tuple.rs:212-218`）。对 DECIMAL(10,2) 列：`SET d = 1` / `SET d = 1.5` 在 UPDATE 经拟合得 `1.00`/`1.50`，在 DO UPDATE 写入 scale 0/1 的 `1`/`1.5`；`SET d = 1.234` 或超出 precision 的值在 UPDATE 被 `coerce_decimal_blob_write` 拒绝（零副作用），在 DO UPDATE 通过一般类型门写入，绕过列 precision/scale 约束。
- DECIMAL 字符串/绑定参数：`SET d = '1.50'` 在 UPDATE 经解析拟合并成功，在 DO UPDATE 因未调用 `coerce_decimal_blob_write`，到一般类型门以 `ColumnTypeMismatch` 拒绝（`String` 不匹配 `Decimal`）。绑定参数经 `materialize_params`（`src/pipeline.rs:2395-2420`）物化为 `UpsertValueExpr::Literal`，`Value::String` / `Value::Int` 同样不会被转换。
- BLOB：`coerce_decimal_blob_write` 的 Blob 分支仅接受 Null/Blob，与 DO UPDATE 一般类型门的可接受值集合相同；差异在门序与调用点缺失——UPDATE 在 Step 4（`:621-626`）完成 coercion，早于 PK/唯一碰撞预检（`:721-750`），DO UPDATE 的一般类型门（`:780-803`）位于 PK/唯一碰撞预检（`:700-778`）之后。同一非法 BLOB 赋值与其他键/唯一冲突并存时错误优先级不同；根因同为 DO UPDATE 未调用该 coercion。
- FK 检查段同源缺口：`preview_do_update_row`（`src/executor/upsert.rs:231-266`）同样只做 datetime coercion 与 Float 升格，未调用 `coerce_decimal_blob_write`，与 UPDATE 的 `preview_assigned_row`（`:327-363`，`:351` 调用）不一致；该函数仅用于 FK 消费者存在时的只读预演，不是持久化写路径。

## 影响

- 同一语义在 UPDATE 与 DO UPDATE 两条写路径上行为分叉：UPDATE 经 `coerce_decimal_blob_write` 强制转换，DO UPDATE 不做该转换。
- DECIMAL 列：DO UPDATE 可写入超过声明 precision/scale 的 `Value::Decimal`（UPDATE 会拟合或拒绝），破坏列声明不变量并可能使显示、dump/导出或后续读取结果偏离；数值字面量未经 scale 归一导致存储形态与 SELECT 输出不同（如 `1` 与 `1.00`）；UPDATE 可接受的 String/部分绑定参数赋值在 DO UPDATE 被 `ColumnTypeMismatch` 拒绝。
- BLOB 列：可接受值集合与 UPDATE 相同，但类型门位置后移，与键/唯一冲突并存时错误优先级不同；FK 检查段预演对 DECIMAL/BLOB 赋值与 UPDATE 不一致。
- 当前未观察到线上事故；为静态源码确认的确定性行为分叉，影响限于 DO UPDATE 写路径。

## 事件记录

None。

## 处置

同类排查（根因模式：写路径执行 upsert/INSERT/UPDATE 时缺少对 DECIMAL/BLOB 值的 `coerce_decimal_blob_write` 强制转换，或未保持与 UPDATE 相同的 coercion 门序；登记时在 master `586d3d5` 与 Lean 分支 `5de08fc` 做只读静态核对，未动态复现，未修改产品代码/测试）：

- **主项：`UpsertExecutor::apply_do_update`——已复现（静态源码确认，未动态复现）**：`src/executor/upsert.rs:632`，`:679` 仅 `coerce_datetime_write`，`:780-803` 一般类型门放行任意 Decimal/Blob；与 `src/executor/update.rs:553/621-626` 的 UPDATE 写路径分叉（DECIMAL 接受集合/拟合/精度、String 与参数赋值、BLOB 错误门序）。
- **FK 检查段 `preview_do_update_row`——已复现（静态，同主项）**：`src/executor/upsert.rs:231-266` 仅 datetime coercion + Float 升格，未调用 `coerce_decimal_blob_write`；对照 `update.rs:327-363`（`:351` 调用）。
- **DO NOTHING（冲突跳过）——不适用**：`UpsertExecutor::next` 冲突且 `DoNothing` 直接 `continue`，不写值；无冲突路径走 `prepare_row`（`:288` 已 coercion）→ `insert_row`。
- **无冲突插入臂 / REPLACE 重插——不适用**：`prepare_row`（`:273-294`，coercion 在 `:288`）覆盖插入值；`insert_row`（`:483`）只消费 `prepared`。
- **批量/多行 upsert——已复现（静态，同主项）**：`UpsertExecutor::next` 对 `self.values` 逐行循环；多行中任一冲突行命中 `apply_do_update`，与主项同一函数、同一缺失调用。
- **`INSERT ... SELECT ... ON CONFLICT ... DO UPDATE`——已复现（静态，同主项）**：auto-commit（`src/pipeline.rs:791-825`）与显式事务（`:1949-1995`）都经 `normalize_insert_select`（`:1342-1389`）把 upsert 形态归一为 `PhysicalPlan::Upsert`（`:1363`），走同一 `UpsertExecutor::apply_do_update`；源行插入臂已由 `prepare_row` 转换，冲突更新的字面量/参数赋值仍缺失 coercion。
- **路由附加目标上的 upsert——已复现（静态，同主项）**：`dml_write_target`（`src/pipeline.rs:1259-1266`）覆盖 `PhysicalPlan::Upsert`；附加目标经 `routed_db` 与同一 `create_executor_from_plan` 的 `PhysicalPlan::Upsert` 臂（`:3764-3790`）构造目标库 `UpsertExecutor`，执行同一 `apply_do_update`；显式事务跨库路径（`:2056-2068`）同型。
- **MySQL `ON DUPLICATE KEY UPDATE`——不适用**：`src/parser/planner/ddl_dml.rs:619-622` 计划期点名拒绝（`ON DUPLICATE KEY UPDATE is not supported`），不可达执行器。
- **其它写路径 coercion 调用点**：
  - `InsertExecutor::next`（`src/executor/insert.rs:556-580`，`:572`）——不适用（已调用 coercion；覆盖普通 INSERT）。
  - `InsertSelect` 的 INSERT 臂——不适用（`normalize_insert_select` 无 upsert 时归一为 `PhysicalPlan::Insert`（`pipeline.rs:1372`），走 InsertExecutor）；其 DO UPDATE 臂见上一项，已复现（静态，同主项）。
  - `CALL` 写形状——不适用（`OperationContext::write_row`（`src/pipeline.rs:3315-3425`）构造 `PhysicalPlan::Insert`（`:3394`）并经 `InsertExecutor` 全门含 coercion；auto-commit `CALL` 与显式事务内 `CALL`（`:2005-2033`）同走该函数）。注：现有 `CALL` 写行测试未覆盖 DECIMAL/BLOB，见测试覆盖项。
  - `UpdateExecutor::update_row_at_impl` 与 `preview_assigned_row`（`src/executor/update.rs:553/621-626`、`:327-363`）——不适用（已调用 coercion；覆盖 UPDATE 单行/全表与 FK CASCADE/SET NULL 经 `UpdateExecutor`（`src/executor/foreign_key.rs:720-760`）的处置写）。
  - 显式事务内写——Insert/Update/CALL 经 `execute_stage_in_tx_routed_gated`（`src/pipeline.rs:1799`）→ `create_executor_from_plan`（`:2056`）复用同一执行器，已调用 coercion（不适用）；显式事务内 upsert DO UPDATE 仍走 `apply_do_update`（已复现，静态，同主项）。
  - CTAS——`execute_ctas_routed` 最终经 `InsertExecutor`（`src/pipeline.rs:1551`）落行，已调用 coercion（不适用）。
- **upsert 的 Rust 对齐测试覆盖——已复现（静态检索确认覆盖缺口，缺陷行为无既有测试锁定）**：`src/executor/upsert.rs` 无 `#[cfg(test)]` 模块；`tests/upsert_test.rs`（36 个测试）无 `DECIMAL`/`BLOB` 提及，无 DECIMAL/BLOB DO UPDATE 用例；`tests/decimal_blob_test.rs`（8 个测试）仅覆盖 INSERT 写 coercion、比较、重开与 schema/dump，无 `UPDATE` / `ON CONFLICT` / `DO UPDATE` / `REPLACE INTO`；其余含 DECIMAL/BLOB 的测试（`tests/non_int_primary_key_test.rs`、`tests/non_int_secondary_index_test.rs`、`tests/pg_extended_test.rs`）无 DECIMAL/BLOB 列的 DO UPDATE 赋值用例（`non_int_primary_key_test.rs` 的 DO UPDATE 用 TEXT 主键表 `t`，DECIMAL/BLOB 表只做 PK 仲裁；`non_int_unique_constraint_test.rs` 的 DO UPDATE 用例列是 TEXT/FLOAT）。当前无测试锁定 DO UPDATE 的 DECIMAL/BLOB 写入行为。

承载与状态：

- `Status: open`；本 Issue 先登记，不按严重度/优先级分类搁置。
- 承载方式：按公共规则 › 缺陷 与项目模型 M20/M23 走承载闭环——先由本 Issue 登记，后续由 `plan` 裁定承载落点并进入修复（按 M20 建 change 或按 M23 在当前 goal change 追加 Iteration；发现方不在当前 change 扩范围修复）。本缺陷属 Executor/upsert 写路径面，与 Lean 里程碑的相邻排期由 `milestone-planner` 统一裁定。
- 当前 Lean change `2026-12-20-lean-formal-verification`（尚未合并 master）的 Iteration 007 Excluded scope 明确不改 Rust 产品实现；其 Plan Context 要求 T8-R4 按现状建模、README 记录该边界并把差异登记为 Issue 候选，若后续修复改变 `apply_do_update` 行为需按 Risks and Notes 重定写门契约（Replan）。本 Issue 不要求在当前 Iteration 扩范围修复。
- 待 `plan` 裁定：修复承载 change/Iteration、DECIMAL/BLOB coercion 调用与 `preview_do_update_row` 对齐、BLOB 门序对齐、回归测试补齐范围，以及是否同步相关模块条目或文档。

## 证据

- 来源：Lean change `2026-12-20-lean-formal-verification`（worktree `/home/daivy/projects/RTsql-changes/2026-12-20-lean-formal-verification`，分支 `changes/2026-12-20-lean-formal-verification`，HEAD `5de08fc`，尚未合并 master）Iteration 007 Plan Context `/home/daivy/projects/RTsql-changes/2026-12-20-lean-formal-verification/.agents/changes/2026-12-20-lean-formal-verification/iterations/007-ms87-set-window-recursive-write-gates/000-initial.md:63`「已发现观察（Issue 候选，记录不改产品）」与 `:158`「Risks and Notes · 写门模型边界风险」。
- 源码坐标（只读核对；master `586d3d5` 行号，Lean 分支 `5de08fc` 同型 `src/executor/upsert.rs:567/:614/:715`）：`src/executor/upsert.rs:231-266`（`preview_do_update_row`）、`:273-294`（`prepare_row`，`:288` 调用 coercion）、`:483`（`insert_row`）、`:632`（`apply_do_update`）、`:679`（仅 `coerce_datetime_write`）、`:700-779`（PK/唯一碰撞预检）、`:780-803`（一般类型门）；`src/executor/update.rs:327-363`（`preview_assigned_row`，`:351` 调用 coercion）、`:553`（`update_row_at_impl`）、`:621-626`（datetime + `coerce_decimal_blob_write`）；`src/executor/insert.rs:556-580`（`:572` 调用 coercion）；`src/executor/value.rs:192-238`（`coerce_decimal_blob_write`）；`src/storage/page_format/tuple.rs:212-218`（Decimal 原样序列化）；`src/parser/planner/ddl_dml.rs:619-622`（MySQL `ON DUPLICATE KEY UPDATE` 计划期拒绝）、`:985-1021`（`literal_for_column`）；`src/pipeline.rs:1259-1266`（`dml_write_target`）、`:1342-1389`（`normalize_insert_select`）、`:1551`（CTAS `InsertExecutor`）、`:1799`/`:2056-2068`（显式事务分发）、`:2395-2420`（`materialize_params`）、`:3315-3425`（`write_row` 经 `InsertExecutor`）、`:3764-3790`（`UpsertExecutor` 构造）。
- 测试覆盖检索（静态）：`tests/upsert_test.rs` 无 `DECIMAL`/`BLOB` 提及（36 个测试）；`tests/decimal_blob_test.rs` 无 `UPDATE`/`ON CONFLICT`/`DO UPDATE`/`REPLACE INTO` 语句（8 个测试）；`src/executor/upsert.rs` 无 `#[cfg(test)]`；`tests/planner_test.rs:1799-1814` 锁定 `ON DUPLICATE KEY UPDATE` 计划期拒绝。
- 证据形态：静态源码与测试文本核对；未动态复现，未运行 cargo test/lake build，未修改产品代码、测试、change 产物或主仓库其它文件。
- 查重：登记时 `.agents/issues/` 最大编号为 ISS113（`ISS113-commit-checkpoint-race-missing-commit-mark-backfill.md`），无同主题 Issue，无 ISS114 历史记录；本条目使用 ISS114。相邻但不重复：ISS109（UPDATE/DELETE 回滚重复索引条目，属索引维护面而非写 coercion）。
