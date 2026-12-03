# Iteration 001 / Cycle 000: 全写口覆盖——UPDATE 求值门与 INSERT SELECT / CALL write_row 装配

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T5, T6
- Inherited scope: MS63 Scope 全部（milestone `MS63-declarative-check-constraint.md`）；proposal.md 裁定 1–4 与附带语义决定；design.md D1–D7、D12（D8 已由 Iteration 000 交付；D9–D11 属后继 Iteration）；Iteration 000 全部交付面继续有效——CHECK 编译单元（`compile_check`/`compile_table_checks`/`CompiledCheck`）、CREATE TABLE 声明臂、catalog 约束节持久化与 open 重建、`TableMeta.checks` 与 `set_table_checks` 通道、`InsertExecutor`/`UpsertExecutor` 求值门、`CheckViolation`（23514）错误面。
- Excluded scope: ADD COLUMN 带 CHECK（T7/002）、schema/dump 渲染与 DROP COLUMN 连带（T8/T9/003）、收尾验证（T10/003）、README 文档、附加库带 CHECK 目标的专项新用例（机制与主库同源，既有附加回归目标 GREEN 承载）。

**Objective**

UPDATE（单行与无 WHERE 全表形态）、INSERT … SELECT（归一 Insert 与 Upsert 两臂）、CALL `write_row` 全部对「类型完整、coerce 后的全宽行」执行 CHECK 三值求值门——违反行拒绝：点名约束与违反值、SQLSTATE 23514、整语句经既有事务回滚零副作用；UNKNOWN 满足。达成 proposal 需求 1「所有经引擎写路径的写入执行约束」（与 Iteration 000 的 INSERT/UPSERT 合计覆盖需求 1 列举的全部五个写口）。无 CHECK 表全部行为逐字节不变。

**Investigation Facts**

- Starting point: 分支 HEAD 16c8cdf（Iteration 000 Cycle 000 Review accepted 提交；产品代码与 56c8f52 一致——该提交仅写 Review 文档），工作区干净。沿用 Iteration 000 Act Response 验证结论（2026-12-03 当次重跑，本分支工作区，覆盖未变化）：`cargo build` 0 warning；`--lib` 580 passed + 1 ignored；planner_test 122、alter_table_test 16、constraint_enforcement_test 28、schema_persistence_test 9、upsert_test 36、subset_insert_test 6、insert_column_list_test 7、update_expression_test 14、insert_select_test 10、executor_test 39、datetime_type_test 16、keyless_eq_routing_test 14、sort_merge_join_test 15、cli_test 162 + 2 ignored——全绿（基点 b52871a 同口径 960）。000 的 Plan Review 独立核对了实现与 Task Definition 一致性（`Review Result: accepted`，16c8cdf）。本次新补基线（2026-12-03 实跑，HEAD 16c8cdf，全部 `--test-threads=1`）：full_table_dml_test 11 passed、caller_operation_test 11 passed、caller_operation_tx_test 7 passed、single_writer_guard_test 18 passed、group_tx_session_test 8 passed / 0 failed。
- Current-State Evidence（全部为当前分支实读确认）:

  T5（UPDATE）:
  - `build_update`（`src/parser/planner/ddl_dml.rs:2390`）: `extract_table_name` → `reject_view_write` → `validate_table` → WHERE 形态判定（无 WHERE → `key: None` 全表形态；带 WHERE → `extract_pk_from_where`）→ 逐赋值解析（Placeholder 臂 → `ParameterExpression`、Literal/TypedString 日期臂、Identifier NULL/列引用臂、子查询三形态点名拒绝、其余 `build_expression` 编译）→ 构造 `UpdateNode { table_name, key, assignments }`（`:2520`，全库唯一字面构造点）。目标表 schema 与 checks 文本已由 plan_stage `register_table` → `register_table_schema` 语句级注入（pipeline.rs:268/:380 → :4798/:4825）——与 `build_insert` 消费 `compile_table_checks` 的注册通道完全同源（build_insert 装配先例 ddl_dml.rs:427）。
  - `UpdateNode`（`src/executor/plan.rs:439`）: `{ table_name, key: Option<Key>, assignments: Vec<UpdateAssignment> }`，`#[derive(Debug, Clone)]`，现无 checks 字段。测试面三处引用均为 `UpdateNode { assignments, .. }` 模式（tests/planner_test.rs:2623/:2635/:2649），增字段不破坏。
  - `UpdateExecutor`（`src/executor/update.rs:47`）: `new` 7 参（`#[allow(clippy::too_many_arguments)]`），字段 `table_meta/buffer_pool/tx_manager/key/assignments/tx_id/schema/executed/wal_buffer`。`next`（`:95`）: `Some(key)` 单行路径；`None` 全表形态 `index_manager.scan_all()`（`:112`）枚举语句开始时点全部索引键、逐键 `update_row`、行数汇总——CHECK 门置入 `update_row` 后全表形态自动逐行同门，任一行 Err → `next` 上抛 → pipeline DML 根事务整体回滚（既有中途失败语义，full_table_dml_test S24「全表 rekey 中途碰撞回滚全部已写行」同面既有见证）。
  - `update_row`（`:127`）门序: Step 1 索引定位（`KeyNotFound`）→ Step 2 旧元组读回（`narrowing.ensure_readable`，M20 全宽自愈）→ Step 3 赋值右值解析（表达式对旧行快照求值）→ Step 4 per-assignment 门（NOT NULL → PK 键列类型门 + rekey 碰撞预检 → 日期/DECIMAL/BLOB coerce）→ unique 旧值快照与二级旧键派生 → Step 5 赋值落位（`:250`，`values[col_idx] = raw`）→ UNIQUE 碰撞预检（`:268`）→ 赋值列一般类型门（`:291`，FLOAT 无损升格就地改写 `values`）→ **serialize（`:317`）→ 写页/WAL（`:325-346`）→ 版本登记 → Step 7 PK/UNIQUE/二级索引维护（`:353-455`）**。CHECK 门插入点 = 类型门循环结束（`:314`）之后、serialize（`:317`）之前——此刻 `values` 即「赋值落位、coerce、FLOAT 升格后」的类型完整全宽行，满足 design D7 求值输入合同，且先于任何写入。
  - 门实现复用: `InsertExecutor::evaluate_check_gate(checks, row, table_meta)`（`src/executor/insert.rs:134`，`pub(crate)` 三态门——True/Unknown 通过、False → `CheckViolation`（detail = 引用列违反值渲染）、Err → `CheckViolation`（求值失败 detail）；upsert.rs:319/:527 两臂同型调用先例）。`with_checks` builder 先例: insert.rs:121、upsert.rs:116。
  - 执行器装配点: `create_executor_from_plan` Update 臂（pipeline.rs:3329）`UpdateExecutor::new(...)`——照同函数 Insert/Upsert 臂先例追加 `.with_checks(node.checks)`。

  T6（INSERT SELECT 归一与 CALL write_row）:
  - `normalize_insert_select`（pipeline.rs:1080）: 纯函数 `(&InsertSelectNode, rows: Vec<Vec<Value>>) -> Result<PhysicalPlan, String>`，物化行拼全宽（行宽不符 String 点名）后归一 `UpsertNode`（`:1100`，`checks: Vec::new()` 显式空、注释「T6/001 装配」）或 `InsertNode`（`:1111`，同）。两个调用臂: `execute_stage_routed` auto-commit 臂（`:627`）与 `execute_stage_in_tx_routed` 显式事务臂（`:1680`），两处作用域均有 `database` 与 `routed`；归一产物递归进 DML 臂 → `create_executor_from_plan` Insert/Upsert 臂 `.with_checks(node.checks)` 消费——checks 装配进节点即达执行器，执行链零改动。
  - `write_row`（pipeline.rs:2923，`impl OperationContext` :2873）: CALL 操作写路径。`resolve_table` → 目标库 `get_table` 取 `table_meta`（`:2929`，附加写目标在 `:2956-2993` 开参与事务/闸门并构造 routed）→ 行宽门 → 直构 `InsertNode { table_name: routed_key, columns: Vec::new(), values: vec![row], param_slots: Vec::new(), checks: Vec::new() }`（`:2994-3002`，注释「T6/001 装配」）→ `create_executor_from_plan` → `InsertExecutor`（000 已带门）。`table_meta`（含 `checks` 文本、`columns` 列名+类型、`pk_column`）在构造点作用域内。
  - pipeline 侧编译装配路径（两直构点共用、不新建通道）: 取目标 `Arc<TableMeta>`（write_row 已在作用域；normalize 调用臂用 `load_table_meta(routed, database, table_name)`——pipeline.rs:3090，routed 感知，与执行器臂取 meta 同一 helper）；空清单直通空产物（零 builder 构造）；非空经临时 `PlanBuilder::new()` + `register_table_schema(&mut builder, key, &table_meta)`（pipeline.rs:4539 私有 fn，pipeline 内可直呼；其内部 `register_table` + `set_table_checks` 注入与写臂消费通道同源，以 `table_meta.name` 为 key 的调用先例 :4674/:4714）+ `builder.compile_table_checks(key)`（check.rs:91）。walker/编译逻辑零复制。
  - 错误面: 编译失败（`PlanError`；损坏文本 `CheckConstraintBroken` 0A000——SQL 层不可达，仅 sqlparser 升级场景 D12）在两路径必须点名拒绝语句（「要么生效、要么点名拒绝」基线）：write_row 返回 `SqlError`（带 `PlanError::sqlstate()`；同函数既有 `executor_creation_error` 映射同型）；normalize 调用臂现仅行宽不符 String 错误（`SqlError { message, sqlstate: None }`），编译失败经该臂上抛时携带 0A000 为一致形态。
  - 测试面: `tests/caller_operation_test.rs` 有 `write_two_args_handler(table)` 夹具（`ctx.write_row` 两实参写行）、`db.register_operation(name, arity, handler)` + `db.execute_sql("CALL ...")` 用例形态、`expect_sqlstate` 断言 helper 与「操作内 UNIQUE 违反照常上抛」先例——S8c 新用例自然落点；`caller_operation_tx_test.rs`（显式事务 CALL 面）、`single_writer_guard_test.rs`（write_row 参与面）为共享路径回归见证。`tests/insert_select_test.rs` 夹具经 SQL 通道建表（`:140-154`），测试内可自建带 CHECK 目标表；归一两臂均有既有用例形态可循（`select_conflict_actions` 为 ON CONFLICT 归一 Upsert 臂先例）。`tests/update_expression_test.rs` / `tests/full_table_dml_test.rs` 均有 `to_response`/`Response` 断言夹具与错误/行保持断言先例。
- Code and Critical Path:
  - T5: SQL `UPDATE` → plan_stage（`register_table` 注入 checks 文本）→ `build_update`（新增 `compile_table_checks` 装配 → `UpdateNode.checks`）→ `create_executor_from_plan` Update 臂（`.with_checks`）→ `UpdateExecutor::update_row` 类型门后、serialize 前对全宽行 `evaluate_ternary` 三值求值 → 违反 `CheckViolation` → `storage_error_sqlstate` 23514 → 整语句既有事务回滚。状态所有权不变：checks 文本归 `TableMeta`（storage 纯数据），编译产物只活在 `UpdateNode`/`UpdateExecutor`（M21 层向）。
  - T6: `INSERT … SELECT` → `build_insert_select`（`InsertSelectNode`，计划臂不装配——D6 构造点归属 pipeline）→ 源物化 → normalize 调用臂装配编译 checks → `normalize_insert_select` 携带产物归一 `InsertNode`/`UpsertNode` → 既有 Insert/Upsert 执行器门（000）→ 违反 23514 回滚。CALL → `OperationContext::write_row`（构造点装配）→ `InsertNode.checks` → `InsertExecutor` 门（000）。两处装配共用「取 TableMeta → `register_table_schema` 注入 → `compile_table_checks`」同一路径。

**Implementation Guidance**

1. 实施顺序 T5 → T6：T5 纯 planner/executor 面（全部通道 000 已交付，风险最低）；T6 复用 T5 确立的装配与错误映射形态。每任务完成后按 Gate 3 自检。
2. T5：`UpdateNode` 增 `checks: Vec<CompiledCheck>`（derive 与既有节点一致）；`build_update` 在构造节点前 `self.compile_table_checks(&table_name.to_lowercase())?` 装配（镜像 build_insert:427 单点形态）；`UpdateExecutor` 增私有 `checks` 字段（`new` 缺省空清单）+ `pub fn with_checks` builder（insert.rs:121 先例——既有直呼构造点零改动）；求值门调用 `InsertExecutor::evaluate_check_gate(&self.checks, &values, &self.table_meta)?`，置于赋值列类型门循环之后、serialize 之前——不复制三态逻辑、不改 `update_row` 既有门序相对位置。
3. T6：两直构点的编译装配经同一路径——`normalize_insert_select` 保持纯函数、签名携带装配产物（调用臂编译后传入；具体签名形态自定）；`write_row` 在 `InsertNode` 构造点直接填装配产物。空清单直通；编译失败按 Investigation Facts 错误面点名拒绝。两处（normalize 产出两节点 + write_row 一节点）`checks: Vec::new()` 计划内中间态注释随装配移除。
4. 门位语义（两任务共同）：求值门在任何写入之前；违反错误三要素（约束名/表名/违反值）与 23514 由 `evaluate_check_gate`/`CheckViolation`/`storage_error_sqlstate` 既有实现承载，不改写不复制。
5. 装配位置遵循 design D6 既定构造点（pipeline normalize 调用臂与 write_row，计划臂 `build_insert_select` 不装配）；该归属为设计已定型项，不作为本 Cycle 方案选择重开。

**Task Definitions**

### T5: UPDATE 求值门（含无 WHERE 全表形态）

- Requirement/Scenario: R5（S7）、R3 的 UPDATE 面（UNKNOWN 满足——共享三值门自动承载）
- Depends on: None（Iteration 000 交付面即全部前提；T5 先于 T6 为实施序）
- Targets: `src/executor/plan.rs::UpdateNode`（增 checks 字段）、`src/parser/planner/ddl_dml.rs::build_update`（装配）、`src/executor/update.rs::UpdateExecutor`（checks 字段 + `with_checks` + 求值门）、`src/pipeline.rs::create_executor_from_plan` Update 臂（`.with_checks(node.checks)`）
- Current behavior: UPDATE（单行与无 WHERE 全表）不执行 CHECK——带 CHECK 表的 UPDATE 可把行改成违反状态并落盘；`UpdateNode`/`UpdateExecutor` 无 checks。
- Required behavior: 目标表有 checks 的 UPDATE 计划期装配编译产物；执行期每命中行在「赋值落位 + UNIQUE 碰撞预检 + 赋值列类型门（含 FLOAT 升格）之后、serialize 与任何写入之前」对合并后全宽行求值——`True`/`Unknown` 通过，`False` → `CheckViolation`（点名约束+表+引用列违反值，SQLSTATE 23514），`Err` → `CheckViolation`（求值失败 detail）。单行形态违反 → 错误上抛、原行保持（整语句回滚）。无 WHERE 全表形态逐行同门，任一行违反 → 整语句回滚（语句内先行已写行一并回滚，全部行保持原值）。`UPDATE SET col = NULL`（列无 NOT NULL）→ Unknown 满足照常成功。表级 CHECK（多列引用）对合并行求值——只 SET 其中一列使合并行违反同样拒绝。无 CHECK 表：装配空清单、门直通，可观察行为逐字节不变。
- Preserve: `update_row` 既有门序（NOT NULL → 键列类型门/rekey 预检 → coerce → UNIQUE 碰撞预检 → 类型门 FLOAT 升格）位置、顺序与错误文本逐字节不变（CHECK 门在其后）；Step 7 PK 三分支/UNIQUE/二级索引维护不变；全表形态 `scan_all` 枚举、可见性快照与行数汇总不变；`UpdateNode` 既有字段与测试面 `..` 模式兼容；`UpdateExecutor::new` 既有 7 参签名不变（builder 追加）；`KeyNotFound` 等既有错误面不变。
- Forbidden: 不动 DELETE；不动 `InsertExecutor`/`UpsertExecutor`（000 交付）；不改 `evaluate_check_gate` 三态实现与 `CheckViolation` Display；不给既有错误补 SQLSTATE；不动 plan cache 失效协议与占位符机制。
- First test: `tests/update_expression_test.rs` 新增 `check_violation_update_rejected`（建表带 CHECK → INSERT 合法行 → `UPDATE ... SET age = -1 WHERE id = 1` → `Response::Error` 点名约束名与 `age = -1`、SQLSTATE 23514、行值保持原值）——**RED 形态**：当前 UPDATE 把行改为 -1 成功（带 CHECK 建表 000 已可用），断言失败。
- GREEN condition: 上述用例 + 全表回滚用例（full_table_dml_test：多行表 SET 表达式使后行违反，断言全部行保持原值）+ 合并行求值用例（表级 CHECK `a > b`，只 SET `b` 使合并行违反 → 拒绝）+ NULL 满足用例 GREEN；`cargo test --test update_expression_test -- --test-threads=1`（既有 14 + 新增）与 `--test full_table_dml_test -- --test-threads=1`（既有 11 + 新增）全 GREEN。
- Verification: `cargo test --test update_expression_test -- --test-threads=1`（单行违反点名/行保持/23514、合并行求值、NULL 满足）；`cargo test --test full_table_dml_test -- --test-threads=1`（全表形态走真实 UPDATE 入口、中途回滚见证）；`cargo test --test planner_test -- --test-threads=1`（build_update 计划面回归，沿用 122 + 既有结论口径）。
- Stop when: CHECK 门无法置于类型门之后而不移动既有门序相对位置 → 返回 Plan；全表形态无法逐行消费共享门（需复制门逻辑才能覆盖）→ 返回 Plan。

### T6: INSERT SELECT 归一装配与 CALL write_row 装配

- Requirement/Scenario: R6 的 S8b（INSERT … SELECT 归一 Insert/Upsert 两臂）与 S8c（CALL write_row）
- Depends on: T5（实施序——装配与错误映射形态确立；无代码依赖）
- Targets: `src/pipeline.rs::normalize_insert_select`（签名携带装配产物；`:1100`/`:1111` 两节点装配）、两调用臂装配（`execute_stage_routed` InsertSelect 臂 :627、`execute_stage_in_tx_routed` InsertSelect 臂 :1680）、`src/pipeline.rs::OperationContext::write_row`（:2994 构造点装配）、pipeline 侧编译装配路径（新增局部 helper 或既有 `register_table_schema` + `compile_table_checks` 直呼组合—— Investigation Facts 既定路径）
- Current behavior: 两直构计划点显式 `checks: Vec::new()`（000 计划内中间态）——带 CHECK 表的 INSERT … SELECT 与 CALL write_row 写入不被约束拦截，违反行可落盘。
- Required behavior: 两直构点经 `compile_table_checks` 同源路径装配目标表编译 checks；归一 Insert/UpsertNode 与 write_row 的 InsertNode 携带产物，经既有 Insert/Upsert 求值门执行。S8b 归一 Insert 臂：INSERT … SELECT 源行违反 → 整语句拒绝点名+23514、目标表零净变化；合法源行照常插入。S8b 归一 Upsert 臂：INSERT … SELECT … ON CONFLICT DO UPDATE 合并行违反 → 拒绝、原行保持。S8c：CALL handler 经 `write_row` 写违反行 → `SqlError` 消息含约束名、SQLSTATE 23514、行未写入；写合法行 → 成功落行。持久化文本编译失败（SQL 层不可达，D12）：语句在装配期点名拒绝（write_row 错误带 sqlstate 0A000；normalize 调用臂同面携带）。无 CHECK 表：空清单直通、两路径行为逐字节不变。
- Preserve: `normalize_insert_select` 物化拼装、行宽门行为与既有 String 错误文本不变；两调用臂事务语义（auto-commit gated / 显式事务内不另开提交点）不变；`write_row` 参与事务开启、写闸门、预算、行宽门既有序不变（装配不前移既有门、不新增副作用、不改 `routed` 构造）；`InsertSelectNode` 结构与 `build_insert_select` 计划臂不装配（D6 构造点归属）不变；无 CHECK 表 CALL/INSERT SELECT 回归面（caller_operation_test 11、caller_operation_tx_test 7、single_writer_guard_test 18、group_tx_session_test 8、insert_select_test 10）GREEN。
- Forbidden: 不动 `build_insert_select`（计划臂）；不动 Insert/Upsert 执行器与 `evaluate_check_gate`（000 交付）；不改 `register_table_schema` 本体（只消费）；不改 `CheckViolation`/`storage_error_sqlstate`；不动 CTAS 与组提交/守卫机制。
- First test: `tests/insert_select_test.rs` 新增归一 Insert 臂违反用例（测试内建带 CHECK 目标表 → `INSERT INTO tgt SELECT` 违反行 → Error 点名+23514、目标表行数不变）——**RED 形态**：当前写入成功（空清单直通）；`tests/caller_operation_test.rs` 新增 S8c 用例（建带 CHECK 表 → `register_operation` 绑 `write_two_args_handler` → CALL 写违反行 → `expect_sqlstate` 23514 且消息含约束名、行缺席；CALL 写合法行成功）——**RED 形态**：当前写入成功。
- GREEN condition: 上述用例 + 归一 Upsert 臂用例（ON CONFLICT DO UPDATE 合并行违反、原行保持）GREEN；`cargo test --test insert_select_test -- --test-threads=1`（既有 10 + 新增）与 `--test caller_operation_test -- --test-threads=1`（既有 11 + 新增）全 GREEN。
- Verification: `cargo test --test insert_select_test -- --test-threads=1`（归一两臂经真实 INSERT … SELECT 入口）；`cargo test --test caller_operation_test -- --test-threads=1`（CALL 经真实注册+CALL 入口）；回归面 `--test caller_operation_tx_test`、`--test single_writer_guard_test`、`--test group_tx_session_test`（write_row 共享路径与 CALL 会话面既有见证）。
- Stop when: normalize 调用臂无法在不改两臂事务语义的前提下取得目标 `TableMeta`（routed 键与 `node.table_name` 失配等）→ 返回 Plan；装配迫使 `write_row` 参与事务/闸门次序变化 → 返回 Plan。

**Invariants**

- M21 层向：storage 只持文本（`StoredCheck`）；编译产物（`PredicateRef`）只活在 plan 节点与执行器字段；pipeline → planning 调用方向与既有 normalize 先例同向，不新增跨层环边。
- 无 CHECK 表全部行为逐字节不变（S13）：本 Iteration 触及的全部路径（UPDATE、INSERT SELECT、CALL write_row）既有回归目标 GREEN。
- 既有门序与错误合同逐字节不变；新增只追加（`UpdateNode`/`UpdateExecutor` 字段、`with_checks`、装配点、计划内中间态注释移除）。
- 违反错误三要素与 23514 由 000 既有实现承载（`evaluate_check_gate`/`CheckViolation`/`storage_error_sqlstate`），不复制不改写。
- 不引入身份证明机制、判定层、Evidence 工具；验证走真实 SQL/CALL 入口（公共规则 › 行为约束）。
- 测试串行（M19：单目标 `--test-threads=1`）；新增用例自带独立 TempDir/夹具，不依赖执行顺序与并发度。

**Acceptance**

- A8（R5/S7）: UPDATE 单行与无 WHERE 全表形态执行约束——违反点名约束+违反值+23514、行保持/整语句回滚零副作用；表级 CHECK 对合并行求值；Unknown（NULL）满足。Task: T5。测试: update_expression_test、full_table_dml_test 新增用例。
- A9（R6/S8b）: INSERT … SELECT 归一 Insert 臂与 Upsert 臂（ON CONFLICT DO UPDATE 合并行）执行约束——违反整语句拒绝点名+23514、目标零净变化/原行保持。Task: T6。测试: insert_select_test 新增用例。
- A10（R6/S8c）: CALL `write_row` 写违反行拒绝点名（与 SQL INSERT 同门、23514）、合法行成功。Task: T6。测试: caller_operation_test 新增用例。
- A11（R11/S13 本 Iteration 面）: 无 CHECK 表的 UPDATE / INSERT … SELECT / CALL 行为逐字节不变。Task: T5+T6 联合。测试: 既有回归目标 GREEN（000 结论沿用 + 本次新补基线）。
- 需求 1 达成判定: A2/A4（000，INSERT/UPSERT 两臂）+ A8/A9/A10 合计覆盖 proposal 需求 1 列举的全部写口（INSERT、UPSERT、INSERT … SELECT、UPDATE 含无 WHERE 全表、CALL `write_row`）——「所有经引擎写路径的写入执行约束」在本 Iteration 闭环。

**Verification**

逐 scenario 最简直接判定（全部真实入口；命令串行 `--test-threads=1`）:

- S7 → `cargo test --test update_expression_test -- --test-threads=1`（单行违反点名/行保持/23514、合并行求值、NULL 满足）+ `cargo test --test full_table_dml_test -- --test-threads=1`（全表 SET 表达式使后行违反、断言全部行保持原值——中途回滚见证）。
- S8b → `cargo test --test insert_select_test -- --test-threads=1`（归一 Insert 臂违反拒绝+目标零净变化；ON CONFLICT DO UPDATE 归一臂合并行违反+原行保持）。
- S8c → `cargo test --test caller_operation_test -- --test-threads=1`（CALL 违反行 23514 点名+行缺席；合法行成功）。
- S13 → `cargo test --test update_expression_test -- --test-threads=1`、`--test full_table_dml_test`、`--test insert_select_test`、`--test caller_operation_test`、`--test caller_operation_tx_test`、`--test single_writer_guard_test`、`--test group_tx_session_test`、`--test planner_test`、`--lib` 全 GREEN（无 CHECK 表回归面；000 已跑目标沿用其分目标结论，本 Iteration 收尾时对受影响目标重跑）。
- 编译失败路径（D12，SQL 层不可达）: 不设专项 SQL 用例——装配点对 Err 的传播为机械上抛，其行为由编译单元既有单测（000，check.rs 坏文本用例）与 build_insert 同型路径承载。

**Gate 2 Readiness**

PASS——Step 5 审查全部通过（无 TBD/TODO；无未批准需求裁剪；tasks/design/Cycle 三者一致——tasks.md Iteration 001 验证边界已按本次调查补全 CALL 面共享路径目标枚举；Current-State Evidence 来自当前分支实读与当次基线运行；两 Task Definition 含完整执行依据与变更范围；调用者、影响范围与测试入口已定位；范围未越界——不实施、不展开 002/003；Act 只读本文件与公共规则即可建立先行测试并开工；非实质未知项留 Risks；验证直接判定目标行为、无身份证明机制与判定层）；Gate 1 由 change 立项时 autopilot goal 授权覆盖（proposal「需求来源与授权」）；本次展开由 autopilot 派发授权覆盖（Iteration 000 accepted 后按 Map 推进，授权声明见派发指令）；RTM 无 Missing、无 Simplified（R5 首测 `update_expression_test::check_violation_update_rejected` 与本 Task Definition First test 一致）；design 闭合（D6/D7 接口与错误语义已定型，本 Cycle 无新设计决定）；Persisted Evidence 省略（none——Act Response 足以承载，无四问可答项）。

**Risks and Notes**

- 全表 UPDATE 中途违反的回滚依赖 pipeline DML 根事务既有语义（full_table_dml_test S24「全表 rekey 中途碰撞回滚全部已写行」同面既有见证）；CHECK 门不新增预检趟，与大表批量语义同面。
- 附加库带 CHECK 目标（routed UPDATE/INSERT SELECT/CALL 写）：装配与消费键空间同源（000 Review 已核对附加写经 `register_table_schema` 注入不漏门）；本 Iteration 不新增附加+CHECK 专项用例，既有附加回归目标 GREEN 承载——如 Act 实施中发现 routed 键失配（Task Definition Stop 条件），返回 Plan。
- normalize 调用臂的编译失败错误通道现仅行宽不符 String 形态（sqlstate None）；编译失败需携带 0A000——具体携带机制（SqlError 构造形态）为非实质局部选择，可观察要求以 Task Definition 为准。
- `evaluate_check_gate` 消费者从两执行器扩为三（Update 复用）——`pub(crate)` 可见性已满足，无接口变化。
- 升级演练语料（sqlparser 升级破坏存量文本）不在本 change（design D12 已记录失败语义）。

## Act Response

- Status: reported

### 实际改动

T5（UPDATE 求值门）与 T6（INSERT SELECT 归一装配 + CALL write_row 装配）全部交付，Task Definition 各项 Required behavior 达成：

- `src/executor/plan.rs::UpdateNode`：新增 `checks: Vec<CompiledCheck>` 字段（MS63 D6/D7 注释；测试面 `UpdateNode { assignments, .. }` 模式兼容）。
- `src/parser/planner/ddl_dml.rs::build_update`：构造节点前 `compile_table_checks(&table_name.to_lowercase())?` 单点装配（镜像 build_insert:427 形态）；节点携带产物。
- `src/executor/update.rs::UpdateExecutor`：私有 `checks` 字段（`new` 缺省空清单）+ `pub fn with_checks` builder（insert.rs:121 先例同型）；`update_row` 在赋值列类型门循环（FLOAT 升格）之后、serialize 之前调用 `InsertExecutor::evaluate_check_gate(&self.checks, &values, &self.table_meta)?`——共享三态门零复制，既有门序相对位置不变；单行与无 WHERE 全表形态（`scan_all` 逐行 `update_row`）自动同门。
- `src/pipeline.rs::create_executor_from_plan` Update 臂：`.with_checks(node.checks)` 追加（Insert/Upsert 臂先例同型）。
- `src/pipeline.rs::normalize_insert_select`：签名增第三参 `checks: Vec<CompiledCheck>`（保持纯函数），归一 `UpsertNode`/`InsertNode` 携带产物；两处计划内中间态注释移除。
- `src/pipeline.rs` 两调用臂装配：`execute_stage_routed_gated` InsertSelect 臂与 `execute_stage_in_tx_routed_gated` InsertSelect 臂在源物化之后、normalize 之前经 `compile_pipeline_checks` 装配；编译失败经既有 SqlError 通道携带 `sqlstate()` 点名拒绝（事务语义不变，无新提交点）。
- `src/pipeline.rs::OperationContext::write_row`：`InsertNode` 构造点经 `compile_checks_from_meta(&table_meta, &routed_key)` 就地装配（作用域内 meta，不重复取表）；中间态注释移除。
- `src/pipeline.rs` 新增两个装配 helper（load_table_meta 旁）：`compile_checks_from_meta`（空清单直通空产物零 builder 构造；非空经临时 `PlanBuilder::new()` + `register_table_schema` + `compile_table_checks`，与执行器消费通道同源，walker/编译零复制）与 `compile_pipeline_checks`（routed 感知取表 + 编译，直接返回 SqlError）。
- 测试：`tests/update_expression_test.rs` 新增 3 用例（单行违反点名/23514/行保持、表级 CHECK 合并行求值拒绝 + 合法赋值成功、NULL 满足）；`tests/full_table_dml_test.rs` 新增 `s23_full_table_update_check_violation_rolls_back_all`（全表 SET 表达式使后行违反，首行已写随整语句回滚、全部行保持原值，全表合法 UPDATE 照常生效）；`tests/insert_select_test.rs` 新增 2 用例（归一 Insert 臂违反整语句拒绝点名+23514+目标零净变化+合法源行照常插入、归一 Upsert 臂 ON CONFLICT DO UPDATE 合并行违反拒绝+原行保持+合法 DO UPDATE 生效）；`tests/caller_operation_test.rs` 新增 S8c 用例（CALL 写违反行 SqlError 点名+23514+行缺席、合法行落行）。

Review Follow-up 修复（Plan Review finding 1/2，Follow-up Decision 修复目标 1/2）：

- `src/pipeline.rs::write_row_execution_error`（新增私有纯函数，紧邻 `executor_creation_error`）：write_row 执行循环错误映射单点——仅 `StorageError::CheckViolation` 经既有 `storage_error_sqlstate` 单点分类 23514（裸文案为 CALL 写面既有约定；SQL DML 臂为 `Execution error: ` 前缀 + 23514，`execute_executor` 同面），其余全部错误（含 QueryMemoryExceeded）原样经 `executor_creation_error`——既有错误合同逐字节不变恢复（QueryMemoryExceeded 前缀 + 53200 与 SQL DML 面同面）。首次实现的全错误宽分类（`storage_error_sqlstate` 整体分流，QueryMemoryExceeded 被 `Some("53200")` 臂拦截丢前缀）与「与 SQL DML 臂同面」失实注释已移除，helper 文档按面如实描述（finding 2 措辞更正）。
- `src/pipeline.rs` tests 模块新增 `write_row_execution_error_preserves_existing_contract`：三分支锁窄分支合同——CheckViolation 裸文案 + 23514；QueryMemoryExceeded `Execution error: ` 前缀 + 53200；其余错误裸文案无分类。

### 与计划的偏差

1. **write_row 执行循环错误通道补全及其修复轨迹**（偏差原因：Plan 遗漏——Investigation Facts 记载了编译失败通道，未记载执行错误通道，Act 识别该缺口正确且为 A10/S8c 的机械必要；Act 偏离——首次实现形状引入未声明副作用）：write_row 的 `executor.next()` 循环此前只走 `executor_creation_error`（CheckViolation 落 `sqlstate: None`），为使 S8c 的 23514 可达补全错误通道时，首次实现以 `storage_error_sqlstate` 对全部错误整体分流——QueryMemoryExceeded 被 `Some("53200")` 臂拦截，丢失既有 `Execution error: ` 前缀（Plan Review finding 1 定性为阻塞 A11 的实质偏离；Act Response 此前对该形状「非 CheckViolation 错误逐字节不变（含 QueryMemoryExceeded 前缀与 53200）」的表述与代码矛盾，本节为如实更正）。已按 Follow-up Decision 收窄为仅 CheckViolation 分类：非 CheckViolation 全部错误恢复 `executor_creation_error` 既有映射逐字节不变，窄分支合同由先行测试 RED（实测丢前缀）→ 修复 GREEN 锁定。
2. **先行测试 seam 为 helper 单测而非黑盒 CALL 用例**（等价局部实现与验证落点自择）：CALL 执行循环内的 `QueryMemoryExceeded` 经公共入口不可达——该错误唯一产生点是 `QueryBudget::charge`（query_budget.rs:107），全部调用点为驻留算子（sort/join/aggregate/distinct/set_operation 等），`InsertExecutor`（write_row 执行循环内的执行器）及其装配臂无任何计费点——黑盒 CALL 用例无法在执行循环内复现该窄分支，构造它需给写路径新增计费（产品行为变更，超出 Follow-up Decision 修复目标，不实施）。全局最优路径：映射先逐字节抽取为行为保持的私有 helper（TDD 重构分支——改前 GREEN 沿用 Act Response 前次 caller_operation_test 结论，抽取后重跑 GREEN 保持：S8c CheckViolation 臂与 UNIQUE 违反错误循环路径经真实 CALL 入口覆盖），在 helper seam 上以单测复现窄分支并观察真实 RED（`left: "query memory limit exceeded (limit 100 bytes)"`——丢前缀），再收窄映射至 GREEN。目标行为、断言内容与验收边界不变。
3. **compile_pipeline_checks 直接返回 SqlError**：`load_table_meta` 返回 `storage::Result`（StorageError 无 `From → PlanError`），取表失败按 write_row 既有 42P01 形态显式映射（`Table '{}' not found`）——Investigation Facts 已预留「SqlError 构造形态为非实质局部选择」，取全局最优即与同函数既有映射同型。
4. **normalize 调用臂装配位置**：置于源物化之后、normalize 之前——既有只读（25006）/源求值错误门优先级不变，CHECK 编译为归一前最后一道计划期门；Task Definition 未固定该顺序，两位置可观察结果相同。
5. **S8c 测试违反值取 `0` 而非负值**：CALL 实参白名单只收裸 `Expr::Value` 字面量，`-3` 解析为 UnaryOp 形态被既有 0A000 点名拒绝（既有能力边界，非本 change 范围）——测试取值适配，产品代码未动。

### 阻塞交接

无。

### 阻塞恢复

无。

### 自检

Gate 3 逐任务执行，无 Critical/Important 问题，无遗留 Minor：

- T5：diff 与 Task Definition Targets 逐项一致；`update_row` 既有门序（NOT NULL → 键列门/rekey 预检 → coerce → UNIQUE 预检 → 类型门 FLOAT 升格）位置与文本未动（diff 仅追加 CHECK 门调用）；Step 7 三分支/UNIQUE/二级索引维护、`scan_all` 枚举与行数汇总未动；`UpdateExecutor::new` 7 参签名不变；DELETE/Insert/Upsert 执行器/`evaluate_check_gate` 三态实现/`CheckViolation` Display 未动。先行测试 RED（`Expected Error, got AffectedRows { count: 1 }`）→ 实现后 GREEN，证明目标行为。
- T6：`normalize_insert_select` 物化拼装、行宽门与 String 错误文本未动；两调用臂事务语义不变（auto-commit gated / 显式事务内不另开提交点）；`write_row` 参与事务开启、写闸门、预算、行宽门次序不变（装配为纯编译、无副作用、在既有门之后）；`build_insert_select` 计划臂未动；`register_table_schema` 本体只消费；CTAS/组提交/守卫机制未动。三用例先行 RED（CLI 两用例 exit 0 违实行落盘、CALL 用例 `Ok(AffectedRows(1))`）→ 实现后 GREEN。
- Review Follow-up 修复：diff 范围仅 `src/pipeline.rs`（helper + 循环 `Err` 臂单行委托 + tests 模块单测）；收窄后非 CheckViolation 全部错误与 MS63 前合同逐字节同型（`executor_creation_error` 本体未动）；`storage_error_sqlstate`/`execute_executor`/SQL DML 面未触碰（query_memory_test 既有三入口前缀 + 53200 断言 GREEN 承载）；CheckViolation 臂由单测与 S8c 集成用例双重锁定；先行测试 RED 观察的是真实缺陷行为（实测丢前缀），非错误原因通过；helper 抽取为行为保持重构（抽取后 caller_operation_test GREEN 保持）。
- 无新增警告（`cargo build` 干净）；diff 无计划外修改；无身份证明机制与判定层。

### 验证

串行 `--test-threads=1`；收尾档位 = Iteration Plan 默认档受影响回归集。

本次修复后当次实跑（2026-12-03，最终代码状态，覆盖 write_row 错误循环改动面与新增单测）：

- `cargo build`：0 warning。
- `--lib`：581 passed + 1 ignored（580 基线 + 新增窄分支合同单测，全量串行重跑）。
- `--test caller_operation_test`：12 passed（S8c CheckViolation 23514 点名 + UNIQUE 违反错误循环路径经真实 CALL 入口）。
- `--test caller_operation_tx_test`：7 passed；`--test single_writer_guard_test`：18 passed；`--test group_tx_session_test`：8 passed（write_row 共享路径与 CALL 会话面）。
- `--test query_memory_test`：12 passed（三入口 `Execution error: ` 前缀 + 53200 既有断言不受影响——SQL DML 面未触碰的直接见证）。
- 先行测试轨迹：单测建后对首次实现宽分类实跑 RED（`assertion left == right failed: 超限 SHALL 保持既有前缀；left: "query memory limit exceeded (limit 100 bytes)"`），映射收窄后同测试 GREEN。

沿用既有结论（前次全量重跑，2026-12-03 当次实跑，HEAD c31b6df 工作区干净；本次修复仅触及 write_row 错误循环与 pipeline tests 模块，下列目标被覆盖代码未变化）：

- `--test update_expression_test`：17 passed（既有 14 + 新增 3）。
- `--test full_table_dml_test`：12 passed（既有 11 + 新增 1）。
- `--test insert_select_test`：12 passed（既有 10 + 新增 2）。
- `--test planner_test`：122 passed（build_update 计划面回归）。
- 编译失败路径（D12，SQL 层不可达）：按 Iteration Plan 不设专项 SQL 用例——装配点对 Err 为机械上抛（`compile_table_checks` → SqlError 携带 sqlstate），行为由 000 编译单元既有单测与 build_insert 同型路径承载。
- A11（无 CHECK 表逐字节不变）：无 CHECK 表 CALL 面（caller_operation_test / caller_operation_tx_test / single_writer_guard_test / group_tx_session_test）本次修复后重跑全 GREEN；CALL 执行循环 QueryMemoryExceeded 窄分支由新增单测逐字节锁合同（前缀 + 53200）；UPDATE / INSERT SELECT 面结论沿用且覆盖未变化。

### Persisted Evidence

未创建（Plan 设 none；Act Response 足以承载，无白名单情形命中）。

### Experience Candidates

- Issue 候选（当前 change 范围外，只报告不登记）：CALL 实参白名单不接受负数字面量——`CALL op(-1)` 被计划期以 0A000「CALL ARGUMENT (only literal values and placeholders are supported)」点名拒绝（`src/parser/planner/mod.rs::build_call` 只收 `Expr::Value`；`-1` 解析为 UnaryOp 形态），而 SQL INSERT VALUES/UPDATE SET 同值合法。本 Cycle S8c 用例撰写时实证（`tests/caller_operation_test.rs` 先以 `CALL add_row(1, -3)` 撰写被拒，改用 `0`）。是否属缺陷由用户裁定后经 experience-recorder 登记。

### 未解决问题

无。

## Plan Review

- Review Result: pending

**Findings**

独立检查范围：完整 diff（510ce29..c31b6df，9 文件）逐文件阅读——update.rs 门位与字段、plan.rs `UpdateNode`、ddl_dml.rs `build_update` 装配、pipeline.rs 两调用臂 / normalize 签名 / write_row 装配与执行循环 / 两 helper / `create_executor_from_plan` Update 臂、四个测试文件新增用例全文；关键符号在 HEAD 工作区（= c31b6df，工作区干净）实读核对——`evaluate_check_gate`（insert.rs:134，三态合同与 000 一致、未被改动）、`update_row` 门位（update.rs:334，赋值列类型门循环之后、serialize 之前；单行与全表形态共用 `update_row` 单点同门）、`compile_table_checks`（check.rs:91，缺/空清单直通）、`TableNotFound`（error.rs:36/:110/:173，42P01）、write_row 既有 42P01 形态（pipeline.rs:2925）、SQL DML 执行错误面 `execute_executor`（pipeline.rs:2336）、`normalize_insert_select` 全部调用面（仅 :636/:1696 两臂，均已装配）；A8–A11 逐条对照代码与测试映射；M21 层向核对（pipeline 内 `PlanBuilder::new()` 为既有先例 :265 等，`PlanError` 已导入 :23——无新跨层边）；提交范围核对（除本 Cycle 文档外恰为 8 个产品/测试文件，无越界改动）。

阻塞 Acceptance 的 finding（1 项）：

1. **write_row 执行循环错误映射改变既有 QueryMemoryExceeded 错误合同，且 Act Response 偏差 1 表述与代码不符**（偏差原因：Act 偏离——实现形状引入未声明的副作用；Plan 遗漏——Investigation Facts 未记载执行循环错误通道，Act 识别该缺口本身正确且为 A10 必要）。
   - 代码事实：新映射 `match storage_error_sqlstate(&e)`（pipeline.rs:3045）对 `QueryMemoryExceeded` 命中 `Some("53200")` 分支，产出 `SqlError { message: e.to_string(), sqlstate: 53200 }`——丢失 `executor_creation_error` 既有 QueryMemoryExceeded 臂的 `Execution error: ` 前缀（pipeline.rs:2172，`format!("Execution error: {e}")` + 53200）；旧代码该循环对全部执行错误走 `executor_creation_error`（diff 删除行 `Err(e) => return Err(executor_creation_error(e))`）。SQL DML 执行面（`execute_executor`，pipeline.rs:2336）对同错误保持前缀 + 53200——write_row 的 CALL 面成为唯一丢失该前缀的执行错误出口。
   - 声明不符：Act Response 偏差 1「非 CheckViolation 错误经 `executor_creation_error` 面逐字节不变（含 QueryMemoryExceeded 前缀与 53200）」与代码矛盾——QueryMemoryExceeded 被 `Some` 分支拦截，不再经 `executor_creation_error`，前缀未保留。
   - 影响面：违反本 Cycle Invariant「既有门序与错误合同逐字节不变；新增只追加」；A11「无 CHECK 表……CALL 行为逐字节不变」在该窄分支（CALL write_row 执行期内存超限）不成立。既有测试未覆盖该分支（query_memory_test:285 断言的前缀文案走 SQL DML 面，不受影响、仍绿），回归全绿不能作为该面未变的证据。
   - 定性：影响错误语义——实质问题，阻塞 A11 的逐字节不变；A10 所需的 CheckViolation → 23514 拦截本身是 Required behavior 的机械必要后果（方向正确），仅拦截形状超出必要范围。

非阻塞 Minor finding（不要求返工）：

2. write_row 新增代码注释「与 SQL DML 臂同面」不精确——SQL DML 面为前缀 + 23514，CALL 面为裸文案 + 23514（裸文案是 CALL 面既有约定，选择本身正确）；随 finding 1 修复一并更正措辞，不单独构成修复目标。
3. 测试计数核对：新增用例数与 Act 声明精确一致（update_expression +3、full_table_dml +1、insert_select +2、caller_operation +1；lib 无新增、580 口径与 000 一致），各目标计数算术自洽。

Act 声明偏差 1–4 逐项核实：偏差 1 的方向（执行循环错误通道补全）为 A10 的机械必要后果，但其实现形状产生 finding 1 的实质偏离——部分必要后果 + 部分实质偏离；偏差 2（`compile_pipeline_checks` 直接返回 SqlError、取表失败 42P01）为等价路径——映射与 write_row 既有 42P01 形态逐字同型（`Table '{}' not found` + `PlanError::TableNotFound`），Plan 已预留「SqlError 构造形态为非实质局部选择」；偏差 3（装配位于源物化之后、normalize 之前）为等价路径——Task Definition 未固定位置，两种次序可观察结果相同（均先于任何写入的语句期拒绝，仅双错语句报错先后不同）；偏差 4（S8c 违反值取 0）为测试侧机械适配——实读 `build_call`（planner/mod.rs:719）确认实参白名单仅收 `Expr::Value`（占位符特判），`-3` 的 UnaryOp 形态落既有 0A000 拒绝臂，产品代码未动，Act 事实表述准确。

Issue 候选核实（只报告不登记，非本 change 范围）：CALL 实参白名单不接受负数字面量——`build_call` 仅 `Expr::Value` 与占位符两臂，其余（含 UnaryOp 负号形态）报 `UnsupportedStatement("CALL ARGUMENT (only literal values and placeholders are supported)")`；SQL INSERT VALUES / UPDATE SET 经表达式编译面接受同值。Act 的事实表述与代码一致；缺陷裁定与登记由用户经 experience-recorder 处理。

疑点定向排除（逐一检查，不构成缺陷）：全表 UPDATE 逐行同门经 `update_row` 单点成立（`scan_all` → `update_row`，s23 用例承载中途回滚）；InsertSelect 臂新错误路径与相邻 normalize 行宽错误路径结构同形（物化后直接返回，无额外预算释放面）；两调用臂事务语义未动（错误经本臂返回，无新提交点）；`evaluate_check_gate` 三态实现、`CheckViolation` Display、`storage_error_sqlstate` 既有映射均未改动（diff 无 insert.rs/upsert.rs/storage/error.rs 改动）；Forbidden 逐条核对成立（`build_insert_select` 计划臂、Insert/Upsert 执行器、`register_table_schema` 本体、CTAS、组提交/守卫、plan cache/占位符均未触碰）。

**Acceptance Gaps**

- A11（部分）：无 CHECK 表 CALL write_row 执行循环的 QueryMemoryExceeded 错误文案丢失既有 `Execution error: ` 前缀（sqlstate 53200 保留）——逐字节不变在该分支不成立；证据见 finding 1。A8、A9、A10 与 A11 其余面全部满足（代码与测试映射逐条核对成立；测试 GREEN 结论沿用 Act Response 验证节，HEAD 未变化）。

**Evidence**

- diff 与代码：`git show c31b6df` 全量；pipeline.rs:2159（`storage_error_sqlstate` 两分类）、:2170（`executor_creation_error` 前缀臂）、:2336（`execute_executor` 执行面前缀 + 分类）、:2925（write_row 既有 42P01 形态）、:3014（write_row 装配）、:3036-3053（执行循环新映射）、:3138/:3154（两 helper）、:632/:636/:1692/:1696（两调用臂）；update.rs:59/:93/:334（字段/builder/门位）；plan.rs:449（`UpdateNode.checks`）；ddl_dml.rs:2523（`build_update` 装配）与 :427（`build_insert` 镜像）；check.rs:91（`compile_table_checks`）；error.rs:36/:110/:173；planner/mod.rs:719（`build_call`）。
- 测试映射：update_expression_test 新增 3（单行违反点名/23514/行保持、表级合并行违反 + 合法赋值、NULL 满足）、full_table_dml_test 新增 s23（全表中途回滚、行保持、全表合法照常）、insert_select_test 新增 2（归一 Insert 臂拒绝 + 零净变化 + 合法源行、归一 Upsert 臂合并行违反 + 原行保持 + 合法 DO UPDATE）、caller_operation_test 新增 S8c（违反行 23514 点名 + 行缺席、合法行落行）——与 A8/A9/A10 逐条对应；既有 CALL 错误用例仅断言消息文本（caller_operation_test:252），与新映射无冲突。
- 验证沿用：Act Response 验证节分目标 GREEN 结论（2026-12-03 当次实跑，HEAD c31b6df、工作区干净，覆盖未变化）直接沿用并注明来源；本 Review 定向检查为代码/diff 实读与声明核对，未重跑已通过验证。

**Follow-up Decision**

既有 Acceptance A11 在窄分支未满足，但修复完全受当前执行依据约束（T6 Required behavior 的 S8c 23514 + Preserve/Invariants 的既有错误合同逐字节不变），无需新 Current-State Evidence、无需重拆 repair item、无需重过 Gate 2——留在当前 Cycle 修复，`Review Result` 保持 `pending`，不创建后继 Cycle。修复目标（Act 恢复当前 Cycle 后执行）：

1. write_row 执行循环错误映射收窄为仅 `StorageError::CheckViolation` 走 23514 分类（裸文案保持 CALL 面既有约定），其余全部错误（含 QueryMemoryExceeded）原样经 `executor_creation_error`——恢复既有错误合同逐字节不变。
2. 同步更正 Act Response 偏差 1 表述与代码注释（finding 1 声明不符 + finding 2 措辞），按面如实描述。
3. 覆盖 Act Response 为最新完整快照；重跑受影响验证（串行）：`cargo build`、`--test caller_operation_test`、`--test single_writer_guard_test`、`--test group_tx_session_test`（S8c 断言为 contains 形态，预期保持 GREEN）。
4. 完成后由 Plan 覆盖本 Review 重新判断。

**Next Cycle**

None

**Next Iteration**

None
