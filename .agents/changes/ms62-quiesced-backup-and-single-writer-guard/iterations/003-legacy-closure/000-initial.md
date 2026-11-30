# Iteration 003 / Cycle 000: 遗留收口——ISS44 验证闭环与 F10 同面对齐

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T10, T11
- Inherited scope: MS62 R11/R12（proposal › 遗留收口节）与 design D9/D10/D11 相关面。Starting point 引用 Iteration 002 最终 Act Response 的改动与验证结论及 accepted Review（本分支 HEAD = `1967454`，002 Plan Review 同提交交付）：受影响批 11 目标 120/0、lib 566/0/1、零新增警告（stash 基线对比），产生后工作区未变化，环境与构建基线直接沿用。003 与 000–002 无代码交集（change `tasks.md` 003 条目声明）；测试纪律沿 change 全局：串行 `--test-threads=1`、计数单步管道读取、并发/探针类不适用（本 Iteration 无时序敏感判定）。
- Excluded scope: ISS44 条目文件改写与状态翻转（experience-recorder 职责，用户指令触发）；ISS58（write_row 参与库闸门旁路——并行 recorder 登记中，处置由调度器另行安排，不在本 change Map）；`EXPLAIN CREATE TABLE __tables` 两层文案对齐（design D9 已裁定记录不改）；openspec 规格改写（文件已随 init 升级退出工作区）；收尾全量（Iteration 004）。

**Objective**

- **T10（ISS44 零代码验证收口）**：`RTSQL_PROFILING` 设置与未设置两态行为一致有当次运行证据——受影响批（`cli_main_profiling_test`、`diagnostics_statement_test`）GREEN + 一次真实 CLI 两态探针（主命令 SQL 会话 + import 子命令）stdout/stderr/退出码逐字节一致；ISS44 闭环依据（修复提交、批结果、探针两态结果）完整写入 Act Response。
- **T11（F10 对齐，design D9）**：`EXPLAIN` 包裹写语句的系统名写目标计划期拒绝与未包裹逐字节同面（42P01 `Table '<系统名>' not found`），六族（INSERT/UPDATE/DELETE/CREATE INDEX/ALTER/TRUNCATE）同面测试锁定；包裹与未包裹写目标为真实表时 0A000 守卫面不变；`EXPLAIN CREATE TABLE __tables` 差异按 D9 记录维持不改。

**Investigation Facts**

- Starting point: 分支 HEAD = `1967454`（Iteration 002 accepted）。本 Iteration 首次触及的代码仅 `src/pipeline.rs::register_table` 的 `write_target_refs` 判定（T11 单点）；T10 零代码修改（纯验证收口）。两任务共享「遗留缺陷闭合」验收形态（Map 平衡审计结论）。

- Current-State Evidence（HEAD=`1967454` 当次读取实测）：

  **T10 面：**
  1. ISS44 条目（`.agents/issues/ISS44-legacy-three-stage-profiling-exit.md`，`Status: open`）指向的缺陷本体已被 MS58 T1 修复：`0887ee3` 是 HEAD 祖先（本次 `git merge-base --is-ancestor 0887ee3 HEAD` 核实为真），该提交整删 `src/profiling.rs` 与全部调用点（提交 stat：lib/pipeline/两索引扫描执行器/database/cli/diagnostics 去参 + 两测试文件翻转改名）。
  2. 当前 src/ 无任何 `RTSQL_PROFILING` 读取点（grep 零命中），`src/profiling.rs` 不存在（当次 `ls` 核实）——缺陷本体不可达，本轮无代码可改。
  3. 既有翻转测试在位（受影响批）：`tests/cli_main_profiling_test.rs`（两态无影响断言组）、`tests/diagnostics_statement_test.rs`（`legacy_*` 组断言无旧三段计时表输出）。
  4. 探针真实入口：CLI 主命令（`rtsql <db> "<sql>"`）与 import 子命令（`Command::Import`，src/cli/mod.rs:169 → `import_csv`，src/cli/lifecycle.rs:906）——ISS44 条目指名的两条旧出口消费面。探针步骤（最短、所见即判定，T10 Task Definition 给全）。
  5. 闭环依据落点：Act Response 记录修复提交（`0887ee3`）、受影响批命令与结果、探针两态命令与逐字节比对结果；ISS44 条目状态翻转归 experience-recorder（不由本 change 改写条目）。

  **T11 面：**
  1. `register_table`（src/pipeline.rs:4652）：`write_target_refs` 匹配**顶层** `stmt`（:4669-4677）——`Statement::Insert` → `1`；`Update/Delete/CreateIndex/AlterTable/Truncate` → `usize::MAX`；`_ => 0`。`Statement::Explain` 当前落 `_ => 0`。写目标豁免语义：ref 序号 < 写目标数（Insert）或全部（五族）的 ref 跳过系统名虚拟注册分支，直落 `get_table` 42P01 面；其余 ref 为读源，系统名虚拟注册（:4728-4734）。
  2. 流程序（包裹形态）：`plan_stage_impl` 无 Explain 专用臂 → catch-all 臂（:338）→ `register_table`（:380）→ `build_plan`（:387）→ planner Explain 臂守卫（src/parser/planner/mod.rs:583-613，非 Query 内层报 `EXPLAIN of non-SELECT statements`，0A000）。**注册先于守卫**——register_table 的 42P01（:4748-4752 Err 分支）可先于 0A000 到达，这是同面化的机制前提。
  3. 现状（RED 面）：`extract_all_table_names` 对 `Explain` 取**内层**语句 refs（pipeline.rs:4270），ref 序与内层语句自身次序一致；顶层 `Explain` 的 `write_target_refs = 0` 使内层全部 ref 按「读源」判定 → 六族系统名写目标命中虚拟注册分支（`ref_pos >= 0` 恒真）→ 注册成功 → build_plan → 0A000 `EXPLAIN of non-SELECT statements`。未包裹同语句：六族系统名写目标 → 42P01 `Table '__tables' not found: {e}`（:4748-4752，与包裹面将产出的文案同分支同名同错误串——`get_table(flat)` 失败，flat 名一致）。`EXPLAIN CREATE TABLE __tables`：非 CTAS CreateTable 的 refs 为空（:4270 提取契约）→ `register_table` 早退 Ok（:4660）→ 0A000——与未包裹（MS61 保留名守卫文案）分属两层，D9 记录不改。嵌套 `EXPLAIN EXPLAIN …` 被 planner 点名拒绝（`explain_modifiers_rejected_and_desc_accepted` 锁定）——单层改判即完备。
  4. 目标行为（GREEN 面）：`write_target_refs` 对顶层 `Statement::Explain { statement, .. }` 改判**内层**语句——内层 `Insert` → `1`；`Update/Delete/CreateIndex/AlterTable/Truncate` → `usize::MAX`；其余 → `0`。效果：六族系统名写目标 ref 跳过虚拟注册 → 42P01 与未包裹逐字节同面；六族真实表写目标注册成功 → 0A000 守卫不变（真实入口仍先注册成功再落守卫）；读源系统名（如 `EXPLAIN INSERT INTO real_t SELECT * FROM __tables` 的 ref 1）维持虚拟注册，行为不变；`EXPLAIN CREATE TABLE __tables` 维持 0A000（D9 记录面）。
  5. 既有锁定（当次在档，变更后必须全绿）：`tests/explain_test.rs::explain_dml_rejected`（真实表包裹 INSERT/UPDATE/DELETE → 0A000）、`::explain_ddl_rejected`（包裹 CREATE TABLE/DROP → 0A000）、`::explain_plan_error_not_exempt`、`::explain_modifiers_rejected_and_desc_accepted`（嵌套/修饰拒绝）；`tests/system_table_test.rs::write_targets_keep_plan_time_rejection`（未包裹六族 42P01，:100-120 形态：sqlstate 42P01 + 文案 starts_with `Table '__tables' not found`）、未包裹 INSERT 42P01（:247-258）、`att.__tables` 无别名限定名 42P01（附加限定名面不变）。
  6. 新测试落点（RTM R12 First Test）：`tests/system_table_test.rs::explain_wrapped_write_targets_match_unwrapped_surface`——六族 `EXPLAIN` 包裹形态逐一与同夹具未包裹同语句对照断言（sqlstate 与错误文案逐字节相等；未包裹语句失败零副作用，对照安全）。RED = 现状 0A000（同面断言失败）；GREEN = 修复后 42P01 同面。

- Code and Critical Path:
  - `src/pipeline.rs::register_table` 的 `write_target_refs` match（:4669-4677）——T11 唯一修改点（新增一个 `Statement::Explain { statement, .. }` 匹配臂，对内层语句套用既有六族分类；不触碰虚拟注册分支本体、extraction 次序契约、planner Explain 守卫）。
  - `tests/system_table_test.rs`——T11 新测试落点（既有测试零断言变化）。
  - T10：无 src/tests 修改；探针只用构建产物与临时目录。

**Implementation Guidance**

- T11 修改形态建议（非实质细节留给 Act）：`write_target_refs` match 新增臂 `Statement::Explain { statement, .. } => match statement.as_ref() { Statement::Insert { .. } => 1, Statement::Update { .. } | … | Statement::Truncate { .. } => usize::MAX, _ => 0 }`，或等价的单层辅助判定——一层改判即完备（嵌套 Explain 被 planner 拒绝，Investigation Facts T11-3）。
- 两任务无依赖，按 T10 → T11 顺序执行即可（T10 纯验证先行，降低同批诊断面）。

**Task Definitions**

### T10: ISS44 零代码验证收口——受影响批 + 真实 CLI 两态探针，闭环依据入 Act Response

- Requirement/Scenario: R11；S22。
- Depends on: None（与 000–002 无代码交集）。
- Targets: 无代码目标（纯验证收口）；产物落 Act Response。
- Current behavior: 缺陷本体已被 `0887ee3` 修复（src/ 零 `RTSQL_PROFILING` 读取点）；既有翻转测试在档 GREEN；两态真实入口行为一致性尚无当次运行证据。
- Required behavior: ①受影响批当轮重跑 0 failed（`cli_main_profiling_test` + `diagnostics_statement_test`）；②真实 CLI 两态探针：同一临时库、同一组调用（一条主命令 SQL 会话 + 一次 import 子命令），`RTSQL_PROFILING` 未设置与 `RTSQL_PROFILING=1` 两态的 stdout、stderr、退出码逐字节一致；③闭环依据（修复提交 `0887ee3`、批命令与结果、探针命令与两态比对结果）完整写入 Act Response。
- Preserve: 零代码修改（src/、tests/ 均不触碰）；ISS44 条目文件不改写（翻转归 recorder）；探针只用通用工具（直接运行与观察，`diff`/单步管道比对，不建判定层脚本）。
- Forbidden: 不为探针写脚本/封装命令；不修改任何测试断言（受影响批 GREEN 是现状锁定非新断言）；不改 ISS44 条目文件。
- First test: 变更前 GREEN 形态（零代码变更无 RED）——`cargo test --test cli_main_profiling_test --test diagnostics_statement_test -- --test-threads=1` → 0 failed；随后探针（步骤见 Verification）。既有翻转测试由 MS58 建立后覆盖未变化（`0887ee3` 之后 src/ 的 profiling 面零改动——本次 Review 已核实），当轮重跑即当次观察。
- GREEN condition: 受影响批 0 failed 且探针两态三通道（stdout/stderr/退出码）逐字节一致。
- Verification:
  1. `cargo build --bin rtsql`（成功无警告即用现有产物亦可）。
  2. 临时目录 `rtsql new` 建库 → 主命令：`rtsql <db> "CREATE TABLE t (id INT, name TEXT); INSERT INTO t VALUES (1,'a')"`（或同面最小会话）+ import：`rtsql import <db> --csv <小csv文件> --table t` 形态的两步调用，各在「未设置」与「`RTSQL_PROFILING=1`」两态执行。
  3. 两态 stdout、stderr、退出码逐字节比对（直接观察或 `diff` 单步管道）——一致即通过；**任何差异 = 不通过**（见 Stop when）。
  4. 结果三行式（命令、两态观察、结论）写入 Act Response。
- Stop when: 探针两态出现任何差异（stdout、stderr 或退出码不一致）→ 本 Iteration 诊断边界只允许「无差异」结论，出现差异即返回 Plan 重新调查（不得改代码解释差异、不得自行归因）；import 子命令参数面与上述形态不符时按 `rtsql import --help` 实际面取最小等价调用，不影响判定结构。

### T11: F10 对齐——`write_target_refs` 透过顶层 EXPLAIN + 六族 42P01 同面测试 + real_t 0A000 不变锁定

- Requirement/Scenario: R12；S23。
- Depends on: None（与 T10 无代码交集）。
- Targets: `src/pipeline.rs::register_table` 的 `write_target_refs` match（:4669-4677，新增 `Statement::Explain` 臂）、`tests/system_table_test.rs::explain_wrapped_write_targets_match_unwrapped_surface`（新）。
- Current behavior: 六族系统名写目标的 `EXPLAIN` 包裹形态 → 内层 refs 全按读源判定 → 系统名虚拟注册成功 → `EXPLAIN of non-SELECT statements`（0A000）；未包裹同语句 → 42P01 `Table '__tables' not found: {e}`——同面写语句两套错误面（MS61 Review F10 缺陷族）。
- Required behavior: 顶层 `Explain` 的 `write_target_refs` 改判内层语句（Insert → 1；Update/Delete/CreateIndex/AlterTable/Truncate → `usize::MAX`；其余 → 0）后：①六族 `EXPLAIN <写> __tables` → 42P01，sqlstate 与文案与未包裹逐字节同面；②`EXPLAIN <写> real_t`（真实表）→ 维持 0A000 `EXPLAIN of non-SELECT statements`（注册成功后落 planner 守卫——`explain_test` 既有锁定全绿不变）；③未包裹六族 42P01 面不变（`write_targets_keep_plan_time_rejection` 等既有断言零变化）；④读源系统名与附加限定名面不变；⑤`EXPLAIN CREATE TABLE __tables` 维持 0A000（D9 记录面，不改不对齐）。
- Preserve: `register_table` 其余全部逻辑（附加库路由分支、视图豁免、系统名虚拟注册分支本体、extraction 次序契约）零触碰；`build_plan`/planner Explain 守卫零触碰；未包裹面与保留名守卫面逐字节不变；SQLSTATE 映射零新增类别。
- Forbidden: 不扩展对齐到 `EXPLAIN CREATE TABLE __tables` 两层文案（D9 裁定）；不触碰 `extract_all_table_names`；不为包裹面新增计划臂或守卫例外；不修改 `explain_test` 既有断言。
- First test: `tests/system_table_test.rs::explain_wrapped_write_targets_match_unwrapped_surface`——六族逐一同面断言（对照未包裹同语句的 `SqlError.message` 与 sqlstate 逐字节相等）。命令 `cargo test --test system_table_test -- --test-threads=1`。RED：修复前该测试失败（实际面 = 0A000 `EXPLAIN of non-SELECT statements`，同面断言不成立）；随后实施修复 → GREEN。
- GREEN condition: 新测试 GREEN + 既有 `system_table_test` 全目标 GREEN（零断言变化）+ `explain_test` 全目标 GREEN（真实表 0A000 锁定不变）。
- Verification: `cargo test --test system_table_test --test explain_test --test cli_main_profiling_test --test diagnostics_statement_test -- --test-threads=1`（T10/T11 共用批，串行）+ `cargo test --lib -- --test-threads=1`（`pipeline.rs` 内嵌单测随改动面回归）。全绿即通过；失败按目标行为归因，行为偏离执行依据即停止。
- Stop when: 六族中任一族的 `EXPLAIN` 包裹形态在 parser 层不可解析（先于计划面失败）→ 返回 Plan（S23 断言面依赖六族全部可包裹，sqlparser 0.44 GenericDialect 走通用 `parse_statement` 路径，当次判断可解析，以 RED 首跑实测为准）；修复需要触碰 `register_table` 以外代码（守卫提前、extraction 改动、新计划臂）→ 返回 Plan；同面断言出现非 0A000/42P01 的第三种面 → 返回 Plan。

**Invariants**

- T11 变更范围 = `write_target_refs` 判定单点（一个匹配臂）；错误语义只沿既有 `get_table` 42P01 面与 planner 0A000 守卫两层面表达，零新增 SQLSTATE/文案类别。
- 未包裹六族 42P01、`CREATE TABLE __tables` 保留名守卫、附加限定名 42P01、真实表包裹 0A000——四个既有面逐字节不变。
- 测试串行 `--test-threads=1`；零新增编译警告（沿用 002 基线 6 对比口径，新告警即停）。
- T10 零代码修改；ISS44 条目文件零触碰。

**Acceptance**

- A17（R11/S22 → T10）：受影响批（`cli_main_profiling_test`、`diagnostics_statement_test`）当轮 0 failed；真实 CLI 两态探针（主命令 + import）stdout/stderr/退出码逐字节一致；闭环依据三要素（修复提交、批结果、探针结果）在 Act Response 完整可查。
- A18（R12/S23 → T11）：六族包裹系统名 42P01 与未包裹逐字节同面（新测试 RED→GREEN 锁定）；包裹/未包裹真实表 0A000 守卫不变（`explain_test` 全绿）；未包裹面不变（`system_table_test` 全绿零断言变化）；`EXPLAIN CREATE TABLE __tables` 差异维持 D9 记录面（Review 核对零改动）。
- 映射：R11→T10（A17）；R12→T11（A18）；First Test 映射沿 change `tasks.md` RTM（R11 行 = 既有翻转测试组 + S22 探针；R12 行 = 本 Cycle 新测试名）。

**Verification**

- 受影响回归集（Iteration 003 完成判据）：`cargo test --test system_table_test --test explain_test --test cli_main_profiling_test --test diagnostics_statement_test -- --test-threads=1` + `cargo test --lib -- --test-threads=1`，分批串行、计数单步管道读取。
- 真实入口（T10 探针 + T11 经 `Database::execute_sql`/`plan_stage` 的行为测试均为真实入口）：探针按 T10 Task Definition 步骤执行，所见即判定。
- 收尾验证分级沿 change Map（全量档在 Iteration 004），本 Iteration 不预算全量。

**Gate 2 Readiness**

PASS——Step 5 审查 11 项逐项通过：无 TBD/TODO（T11 修改形态、测试落点、断言对照形态均已写明，匹配臂具体写法为非实质实现选择；T10 步骤与判定结构完整）；无需求裁剪（R11/R12 按 proposal 原文语义映射，RTM 无新增 Missing/Simplified）；tasks/design/Cycle 一致（D9/D10 ↔ T11/T10；003 条目 Verification boundary 与本 Cycle Verification 列一致）；Current-State Evidence 全部来自当次代码读取与 git 只读核实（HEAD=`1967454` 实测：`0887ee3` 祖先关系、src/ 零 `RTSQL_PROFILING`、流程序注册先于守卫、既有锁定清单在档）；每 Task 含完整执行依据、RED/GREEN 条件（T10 为变更前 GREEN 形态）与停止条件；调用者/影响面/测试入口已定位（register_table 单点、catch-all 臂流程序、planner 守卫位置、探针两入口 cli/mod.rs:169 与 lifecycle.rs:906）；无关范围零触碰（ISS44 条目、openspec、D9 记录面均排除）；Iteration Map 覆盖全部任务且收尾分级明确（004 全量档）；新 Act 只读公共规则 + 本 Cycle 即可建立第一个先行测试（T11 新测试的六族清单、对照断言形态、既有锁定位置均已写明；T10 探针步骤可直接执行）；非实质未知项仅匹配臂写法与探针最小会话形态，不会迫使 Act 决定接口或错误语义；验证直接观察目标行为——T11 经 lib 真实入口测试锁定，T10 经真实 CLI 两态探针观察，无身份证明机制、判定层或自引用验证。goal 派发授权覆盖本 Gate 的用户批准检查点（Gate 2 对新 Cycle 放行），检查标准未降低。

**Persisted Evidence**

（省略——none：命令、实际结果、修改文件和符号写入 Act Response 即可，无需论证。探针输出为可低成本复跑的单命令观察，不满足 Evidence 白名单。）

**Risks and Notes**

- 探针差异 = 返回 Plan 信号（诊断边界，T10 Stop when 已写明）；出现差异时 Act 保留现场命令与输出原文于 Act Response，便于 Plan 重调查。
- 包裹 `CREATE INDEX` 的重名索引名检查不注入（catch-all 臂 :347 按顶层 stmt 判定，顶层为 Explain 不注入）——F10/S23 范围仅系统名写目标，重名包裹面不在断言内，不得扩大。
- `EXPLAIN` 包裹六族的 parser 可解析性以 RED 首跑实测为准（sqlparser 0.44 通用语句路径，判断可解析）；不可解析即 Stop（T11 Stop when）。
- ISS44 条目翻转、ISS58 登记/处置均归 experience-recorder（用户指令触发）；本 change 产物不预写其结论。

## Act Response

- Status: reported

### 实际改动

**T10（ISS44 零代码验证收口）**：零代码改动（src/、tests/ 均未触碰，全量 diff 仅 T11 两文件）；ISS44 条目文件只读未改写。闭环依据三要素：

1. **修复提交**：`0887ee3` 为本分支 HEAD（`3cbb978`）祖先——本次 `git merge-base --is-ancestor 0887ee3 HEAD` 实测为真；当次 `grep -rn RTSQL_PROFILING src/` 零命中、`src/profiling.rs` 不存在（当次 `ls` 实测）——缺陷本体不可达。
2. **受影响批**：`cargo test --test cli_main_profiling_test --test diagnostics_statement_test -- --test-threads=1` → 10 passed + 14 passed，**0 failed**（串行；最终态复见于收尾批）。
3. **真实 CLI 两态探针**（见验证节两轮结果）：`RTSQL_PROFILING` 未设置与 `RTSQL_PROFILING=1` 两态三通道（stdout/stderr/退出码）逐字节一致——import 消费面错误退出路径与成功完成路径各取一轮。

**T11（F10 对齐）**：

- `tests/system_table_test.rs::explain_wrapped_write_targets_match_unwrapped_surface`（新，本文件 :134-176 形态）：六族（INSERT/UPDATE/DELETE/ALTER TABLE/TRUNCATE/CREATE INDEX）`EXPLAIN` 包裹形态逐一与同夹具未包裹同语句对照，`plan_stage` 真实入口断言 sqlstate 与错误文案 `assert_eq!` 逐字节相等；既有测试零断言变化。
- `src/pipeline.rs::register_table` 的 `write_target_refs` match（:4673 起新增单臂）：`Statement::Explain { statement, .. }` 改判内层语句——内层 `Insert` → `1`；`Update/Delete/CreateIndex/AlterTable/Truncate` → `usize::MAX`；其余 → `0`。虚拟注册分支本体、extraction 次序契约、planner Explain 守卫零触碰。

### 与计划的偏差（均非实质，无阻塞）

1. **T10 探针库形态**：Task Definition 写「同一临时库」；两步调用均改库状态，两态先后跑同一物理库会让第二态结果因库状态差异而不同（与 profiling 无关的假差异，直触「任何差异 = 不通过」停止条件）。取全局最优等价结构：同一临时目录内 `rtsql new` 建两个全新同名库（每态一库），同一组调用各跑一态——两态之间唯一变量为 `RTSQL_PROFILING`。判定结构不变（三通道逐字节比对）。
2. **T10 import 参数面**：计划形态 `rtsql import <db> --csv <csv> --table t` 与实际面不符，按 Task Definition 预授权以 `rtsql import --help` 实际面取最小等价调用：`rtsql import <db> t <csv> --csv`（位置参数）。判定结构不变。
3. **T10 探针两轮**：首轮 CSV（`1,a`）与主命令已插行撞主键，import 走错误退出路径（两态一致通过）；为使旧三段计时出口的成功完成路径也被观察，第二轮以非冲突 CSV（`2,b`）同结构再取一组（成功路径，两态一致）。两轮均为探针输入形态选择（Task Definition 留给 Act 的非实质项），非已通过验证的重复运行。

### 自检发现（Gate 3）与遗留 Minor

- 无 Critical/Important 发现。全量 diff 自查：改动面恰为 T11 两文件（pipeline.rs 单臂 + 新测试），无计划外修改；T10 零代码成立。
- 遗留 Minor（不处理，供 Review）：`tests/system_table_test.rs` 前存 rustfmt 偏差 9 处（:182 起，MS61 既有代码因本 Cycle 插入行号下移）不修——沿用 002 口径只保证新增行洁净（`rustfmt --check` 实测：`src/pipeline.rs` 全文件洁，新测试块 :134-176 无偏差项）。

### 验证命令与实际结果（全部 `--test-threads=1` 串行）

- **T11 RED（先行测试，修复前）**：`cargo test --test system_table_test explain_wrapped_write_targets_match_unwrapped_surface -- --test-threads=1` → **FAILED**：INSERT 族 `wrapped/unwrapped sqlstate must match byte-for-byte: left: "0A000", right: "42P01"`——现状包裹面 0A000，与 Investigation Facts 预判逐项一致；包裹形态六族均可解析至计划面（首族抵达断言）。
- **T11 GREEN（修复后单跑）**：同命令 → **1 passed / 0 failed**（六族循环全量走完，任一族不同面即以族名 panic）。
- **T10 探针首轮**（临时目录两库、调用组 `rtsql new` / `rtsql <db> "CREATE TABLE t (id INT, name TEXT); INSERT INTO t VALUES (1,'a')"` / `rtsql import <db> t <csv> --csv`，`env -u RTSQL_PROFILING` vs `env RTSQL_PROFILING=1`，逐调用捕获 stdout/stderr/退出码后 `diff` 逐通道比对）：9 通道比对全部 **IDENTICAL**；import 面 `{"error":"import row 1 of 1 failed: Execution error: Duplicate key"}` + 退出码 3（错误路径，两态一致）。
- **T10 探针第二轮**（同结构、CSV `2,b`）：9 通道比对全部 **IDENTICAL**；import 面 `{"affected_rows":1}` + 退出码 0（成功路径，两态一致）；主命令面 `{"affected_rows":0}` `{"affected_rows":1}` + 退出码 0，`rtsql new` 面空输出 + 退出码 0，两态一致。
- **受影响回归集（Iteration 003 完成判据批，最终态）**：`cargo test --test system_table_test --test explain_test --test cli_main_profiling_test --test diagnostics_statement_test -- --test-threads=1` → **4 目标 41/0**（10 + 14 + 10 + 7；system_table_test 7 测含新测试，explain_test 10 测含 `explain_dml_rejected`/`explain_ddl_rejected`/`explain_plan_error_not_exempt`/`explain_modifiers_rejected_and_desc_accepted` 真实表 0A000 锁定全绿——既有断言零变化）。
- **lib**：`cargo test --lib -- --test-threads=1` → **566 passed / 0 failed / 1 ignored**（与 002 基线逐项一致）。
- **零新增警告（002 stash 基线口径）**：stash 改动后基线构建与恢复后当前构建各取 `^warning` 行集合，`diff` 为空（两侧均仅 `/home/daivy/.cargo/config` 弃用提示一处，非本仓代码）。
- **T10 闭环事实当次实测**：`git merge-base --is-ancestor 0887ee3 HEAD` → 真；`grep -rn RTSQL_PROFILING src/` → 零命中；`ls src/profiling.rs` → 不存在。

### Acceptance 对照

- **A17 ✓（R11/S22 → T10）**：受影响批当轮 0 failed（10+14）；两态探针三通道逐字节一致（错误与成功两路径各一轮）；闭环依据三要素（修复提交 `0887ee3` 祖先关系、批结果、探针两轮结果）完整录入本 Response。
- **A18 ✓（R12/S23 → T11）**：六族包裹系统名 42P01 与未包裹逐字节同面（新测试 RED→GREEN 锁定）；真实表包裹 0A000 守卫不变（explain_test 10/10 绿，零断言变化）；未包裹面不变（system_table_test 全绿零断言变化）；`EXPLAIN CREATE TABLE __tables` 维持 0A000（diff 核对：内层 `_ => 0` 臂保持，无任何针对该面的改动或断言——D9 记录面零触碰）。

**Invariants 核对**：变更范围 = `write_target_refs` 单匹配臂 + 新测试（diff 恰此两处）；错误语义仅沿既有 `get_table` 42P01 面与 planner 0A000 守卫两层面表达，零新增 SQLSTATE/文案类别；未包裹六族 42P01、`CREATE TABLE __tables` 保留名守卫、`att.__tables` 附加限定名 42P01、真实表包裹 0A000 四个既有面逐字节不变（批绿 + 零断言变化 + diff 结构核对）；测试全串行；零新增警告；T10 零代码、ISS44 条目零触碰。

Persisted Evidence：none（计划声明省略；探针为可低成本复跑的单命令观察，命令与实际结果已完整录入本 Response，未创建 evidence 目录）。

Experience Candidates：None（本 Cycle 无范围外实质缺陷发现；探针两态零差异，ISS44 闭环本身即缺陷已修复的见证，条目处置归 recorder）。

未解决问题：无阻塞；遗留 Minor 见自检节。

## Plan Review

- Review Result: accepted

**Findings**

独立检查 = `git show eb88da2` 完整 diff（3 文件 +109：Cycle 52、pipeline.rs 14、system_table_test.rs 43）逐 hunk 读毕 + 现行代码读核（HEAD=`eb88da2`，工作区洁净，覆盖未变化）。Act 已报告且覆盖未失效的验证结论直接沿用并注明来源（RED/GREEN、受影响批 41/0、lib 566/0/1、探针两轮 9 通道 IDENTICAL——来源：Act Response 验证节；不重跑）。

1. **T11 单匹配臂改判正确性成立**：pipeline.rs 改动为单 hunk（:4673 起 +14 行 = 注释 6 行 + `Statement::Explain { statement, .. }` 匹配臂 8 行），臂体与 Task Definition Required behavior 逐项一致——内层 `Insert` → `1`；`Update/Delete/CreateIndex/AlterTable/Truncate` → `usize::MAX`；其余 → `_ => 0`；与顶层既有六族分类同族同序同语义。虚拟注册分支本体（`ref_pos >= write_target_refs` + 系统名判定）、`extract_all_table_names` 的 Explain 内层递归契约（:4270）、planner Explain 臂 0A000 守卫（parser/planner/mod.rs，非 Query 内层 → `EXPLAIN of non-SELECT statements`）经现行代码读核全部在位且 diff 零触碰。嵌套 `EXPLAIN EXPLAIN` 落内层 `_ => 0`，与改判前行为逐字节一致（内层非 Query 恒 0A000，单层改判即完备的预判成立）；`EXPLAIN CREATE TABLE __tables` 面零改动（内层 CreateTable → `_ => 0`、非 CTAS refs 为空 → `register_table` 早退 → 0A000）——A18 的 D9 记录面维持成立。
2. **同面断言质量成立**：新测试六族循环 SQL 清单与既有 `write_targets_keep_plan_time_rejection` 同族同文；`assert_eq!` 对 sqlstate 与 message 逐字节锁定；未包裹对照 Ok 即 panic（计划期失败零副作用的对照安全性成立）；`plan_stage` 真实入口。RED 实证（INSERT 族 left "0A000" / right "42P01"）与 Investigation Facts 预判机制链（注册先于守卫）逐点一致。real_t 0A000 锁定由 `explain_test` 既有四测承担——文件不在 diff（零断言变化独立核实），批内 10/10 绿（沿用）。
3. **T10 零代码改动成立**：diff 中 src 改动全部属 T11 单臂，无其他 src/tests 改动；ISS44 条目文件不在 diff。计数声明独立核实：`system_table_test` 7 / `explain_test` 10 / `cli_main_profiling_test` 10 / `diagnostics_statement_test` 14（grep 实测），与「受影响批 24/0」（10+14）及收尾批「4 目标 41/0」一致；T10 闭环三要素（`0887ee3` 祖先、src 零 `RTSQL_PROFILING`、`profiling.rs` 不存在）为 Act 当次实测且 HEAD 未变，沿用。
4. **偏差三项全部非阻塞，分类如下**：①全新库分态——**Plan 遗漏**（Task Definition「同一临时库」未考虑两态先后执行同库的库状态漂移假差异；该假差异直触「任何差异 = 不通过」停止条件，Act 的「同目录两全新库」为全局最优等价结构：两态间唯一变量 = `RTSQL_PROFILING`，判定结构不变）；②import 参数形态——**Plan 错误**（计划写的调用形态与实际 CLI 面不符；Task Definition 预授权「按 `--help` 实际面取最小等价调用」，Act 在预授权内执行，判定结构不变）；③探针两轮——**Plan 遗漏**（有利方向：计划探针结构仅覆盖 import 错误退出路径，旧三段计时出口的成功完成路径未被观察；第二轮为不同输入形态、不同消费路径的首次观察，非已通过验证的重复运行）。
5. **遗留 Minor（不处理）**：`system_table_test.rs` 前存 rustfmt 偏差 9 处（MS61 既有代码因插入行号下移）——沿用 002 增量口径（只保证新增行洁净），不阻塞。
6. **范围外 Issue 候选**：本 Cycle 范围内无新增（003 两任务为遗留收口面；write_row 参与库闸门旁路已由 recorder 登记为 ISS58，本 Review 同批为其展开 Iteration 005，不重复报告）。

**Evidence**

- diff 结构核实：`git show eb88da2`（3 文件 +109，hunk 定位逐一核对）；`git diff 3cbb978..HEAD --stat` 与 Act 声明一致。
- 现行代码读核：`write_target_refs` 新臂与既有分类（pipeline.rs :4669-4690 现行）、虚拟注册分支（ref_pos 判定 + 系统名拦截）、extraction Explain 递归（:4270）、planner 守卫（parser/planner/mod.rs :583-613）。
- 计数实测：四测试文件 `#[tokio::test]`/`#[test]` 计数 7/10/10/14。
- 沿用（来源注明）：RED/GREEN 单跑、收尾批 41/0、lib 566/0/1、探针两轮 9 通道 IDENTICAL、零新增警告（stash 基线对比）、闭环三要素——全部来自 Act Response 验证节，HEAD 未变化、覆盖未变化，按公共规则 › 验证 沿用不重跑。
- A17 ✓ / A18 ✓（Act Response Acceptance 对照与 diff、代码、沿用结论逐项一致）。

**Follow-up Decision**

`accepted`——A17/A18 全部成立，Acceptance Gaps 无（本节按模板省略）；偏差三项均为 Plan 侧遗漏/错误且 Act 处置正确（等价结构、预授权取面、有利方向补观察），实质合同（同面 42P01、0A000 守卫不变、两态零差异、闭环三要素）全部按执行依据达成；Minor 一项不触及 Acceptance。Iteration 003 完成（T10、T11 交付）。

**Next Cycle**

None

**Next Iteration**

`.agents/changes/ms62-quiesced-backup-and-single-writer-guard/iterations/005-iss58-call-participant-write-gate/000-initial.md`（Status: ready——本 Review 同批展开；用户 goal 2026-11-30 续派增补已登记 ISS58，插入 003 之后、004 之前，change `tasks.md` Map/T13/RTM R15/004 Depends 与 proposal R15/S24、design D13 同批更新。005 与 000–003 无代码交集面依赖 002 闸门基建，Starting point 引用 002/003 最终 Act Response 与 accepted Review）

