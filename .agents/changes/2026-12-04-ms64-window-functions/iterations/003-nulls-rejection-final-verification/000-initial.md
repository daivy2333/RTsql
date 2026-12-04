# Iteration 003 / Cycle 000-initial: 顶层 ORDER BY NULLS 点名拒绝与收尾验证

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T15, T16
- Inherited scope: MS64 Scope 全部（`.agents/docs/milestones/MS64-window-functions.md`）；Iteration 000–002 全部产物为既有基座（窗口名单判定/提取、WindowNode + WindowExecutor 排名/聚合/偏移三族求值、ROWS 帧全矩阵、装配分支与同规格校验、EXPLAIN 与 pipeline 各臂、混排守卫、000/001/002 拒绝矩阵与翻转面、差分 Q8/Q9/Q10、窗口 ORDER BY NULLS 拒绝）。本 Iteration 在该基座上承载顶层 ORDER BY NULLS 缺陷面（ISS66 处置面）并执行 change 收尾验证。
- Excluded scope: `NULLS FIRST/LAST` 排序语义本身（只点名拒绝，不实现——proposal「明确不做」）；窗口 ORDER BY NULLS（000 已拒绝，本 Cycle 只复核不动，文案零改动）；产品级全局文档。

**Objective**

顶层（含复合语句尾）`ORDER BY … NULLS FIRST/LAST` 计划期点名拒绝（42601 点名文案，静默忽略缺陷面闭合，ISS66 处置落地）；无限定词的全部既有 ORDER BY 行为零变化；窗口 ORDER BY NULLS 既有拒绝逐字节不变；change 全部受影响回归集分批串行收尾验证通过（默认档，全量套件不预算）。

**Investigation Facts**

- Starting point: 分支 `changes/2026-12-04-ms64-window-functions`，HEAD 6fdb980（Iteration 002 accepted——最终 Act Response 的实际改动、验证结论与 accepted Review 见 `../002-rows-frame/000-initial.md`，以下只列本 Iteration 新涉及的增量事实）。既有验证基线（沿用，6fdb980 最终代码状态全量串行实测）：window_function_test 19、sql_differential_test 13、aggregate_extension_test 41、aggregate_test 21、scalar_function_test 32、e2e_test 27、query_memory_test 13、lib 600 passed / 1 ignored。
- Current-State Evidence（行号按 6fdb980，均为本 Cycle 创建时当次代码阅读）:
  - 顶层 ORDER BY 键装配（缺陷点 1）：`src/parser/planner/query.rs:3208-3272`——`build_query` 的 `OrderByExpr → OrderByColumn` 闭包，三个产出点（聚合输出行表达式键 :3221-3233、JOIN 布局表达式键 :3247-3263、裸列键 :3266-3272），闭包只读 `o.expr` 与 `o.asc`；`o.nulls_first`（sqlparser 0.44 `ast::OrderByExpr.nulls_first`）零读取 → 带限定词静默按默认 NULL 位置排序（ISS66 复验：`ORDER BY id` / `NULLS FIRST` / `NULLS LAST` 输出逐项相同、exit 0）。
  - 复合语句尾 ORDER BY（缺陷点 2）：`src/parser/planner/query.rs:1142-1160`——`build_set_operation` 尾 ORDER BY 闭包（键 ∈ 复合输出列名，裸名限制），同只读 `o.asc`/`o.expr`，`nulls_first` 零读取 → 同一静默忽略面。R9 要求「顶层 ORDER BY NULLS 限定词不静默忽略」，复合尾同为语句顶层 ORDER BY，须一并拒绝，否则缺陷面在同型路径残留。
  - 全仓库 `OrderByExpr` 排序装配点仅此两处（grep 核对）：其余 order_by 消费为聚合键预扫描 `query.rs:1958`（读 `ob.expr`）、wrap 投影条件 `query.rs:2979`（`extract_column_name` 判定）、has_window 基座条件 `query.rs:1722`、`SortExecutor` 消费 `OrderByColumn`（`src/executor/sort.rs`）——均不读 nulls_first，不在缺陷面。
  - 拒绝文案先例（窗口侧，本 Cycle 逐字节保持）：`src/parser/planner/window.rs:286-288`——`"NULLS FIRST/LAST is not supported in the window ORDER BY of '{name}'"`（`PlanError::ParseError`）；锁定断言 `tests/window_function_test.rs:472-486`（RANK OVER … NULLS FIRST / NULLS LAST → contains "NULLS"，42601）。顶层无窗口函数名上下文，文案定型 `"NULLS FIRST/LAST is not supported in ORDER BY"`（同族句式、点名限定词；被否变体：附排序键表达式文本——键文本已在语句中，诊断无增量）。
  - 错误通道：`PlanError::ParseError` → `"Parse error: {msg}"`，SQLSTATE 42601（`src/parser/error.rs:85,161`）。
  - 既有翻转面排查：`grep -rn 'NULLS' tests/` 命中仅 window_function_test 的窗口侧拒绝锁与 002 帧面——无任何既有测试断言顶层 NULLS 静默成功行为，无换面需求；先行测试为新增断言（RED = 当前静默返回排序行集、exit 0）。
  - 守卫位置：两处闭包体首语句 `if o.nulls_first.is_some() { return Err(PlanError::ParseError(...)) }`——先于任何键形态分派（聚合行键/布局键/裸列键），单点覆盖全部键路径；`nulls_first: None`（不带限定词）时守卫不触发，既有行为零变化。窗口查询的顶层 ORDER BY 同经 `query.rs:3208` 装配 → 同守卫覆盖；窗口 OVER 内部 ORDER BY 的 NULLS 由 `extract_window_call`（window.rs:286）先行拒绝——两条路径均无静默点。
- Code and Critical Path: 数据流 = `build_query` / `build_set_operation` ORDER BY 闭包（新增守卫）→ `PlanError::ParseError`（42601）计划期拒绝；不触及 `SortNode`/`SortExecutor`/`sort.rs`、`extract_window_call`（window.rs 零改动）、投影/聚合/窗口装配。纯计划期判定：无状态变化、无执行期新路径、并发边界不涉及；错误路径 = 限定词在场即拒绝（先于键校验与列解析）。

**Task Definitions**

### T15: 顶层 ORDER BY NULLS FIRST/LAST 点名拒绝（ISS66 缺陷面）

- Requirement/Scenario: R9（E13）；R7 窗口侧复核面。
- Depends on: None
- Targets: `src/parser/planner/query.rs`（`build_query` ORDER BY 闭包首语句守卫、`build_set_operation` 尾 ORDER BY 闭包首语句守卫——两处同文案）、`tests/window_function_test.rs`（新测试 `top_level_order_by_nulls_qualifier_is_named_rejected`）。
- Current behavior: 顶层与复合尾 `ORDER BY … NULLS FIRST/LAST` 接受但限定词无效——按默认 NULL 位置排序成功返回（exit 0，静默；ISS66 复验记录：三种写法输出逐项相同）。
- Required behavior: `OrderByExpr.nulls_first = Some(_)` 时计划期点名拒绝——文案 `"NULLS FIRST/LAST is not supported in ORDER BY"`（`PlanError::ParseError`，42601），普通查询与复合语句尾同文案同 SQLSTATE；不带限定词的全部既有 ORDER BY 行为逐值不变；窗口 ORDER BY NULLS 既有文案与锁定断言（window.rs:286-288、tests :472-486）逐字节不变。
- Preserve: `sort.rs`/`SortExecutor` 不动；window.rs 不动；无限定词 ORDER BY 全部键路径（裸列/限定列/JOIN 布局键/聚合行表达式键/复合尾键）行为不变；`o.asc` 语义不变；既有 ORDER BY 错误面（ColumnNotFound、复合尾限定符 42P01 等）不变。
- Forbidden: 不实现 NULLS 排序语义；不改窗口侧 NULLS 拒绝文案；不新增其他拒绝形态（守卫只在 `nulls_first.is_some()` 触发）。
- First test: `tests/window_function_test.rs::top_level_order_by_nulls_qualifier_is_named_rejected`（新测试；RED：`SELECT id FROM t ORDER BY id NULLS FIRST` 当前静默返回行集，断言拒绝即失败——实现前实测观察；命令 `cargo test --test window_function_test top_level_order_by_nulls -- --test-threads=1`）。
- GREEN condition: 新测试全绿——普通查询 NULLS FIRST 与 NULLS LAST 拒绝（文案 contains "NULLS FIRST/LAST is not supported in ORDER BY"、42601）、复合尾形态 `UNION … ORDER BY id NULLS FIRST` 同拒绝、无限定词对照查询仍正常返回排序结果；窗口侧 NULLS 锁（:472-486）复核绿；`cargo test --test window_function_test -- --test-threads=1` 全绿（19 + 1 = 20）。
- Verification: 同上命令全绿；拒绝形态、复合尾形态与无限定词对照在同一测试内走真实入口（`Database::execute_sql`）断言行集或错误响应。
- Stop when: sqlparser 对某形态的 `nulls_first` 落点与假设不符，或守卫位置与既有键分派次序产生可见行为交互（如某既有断言依赖限定词与键错误的报错次序）——记录实际形态并返回 Plan。

### T16: 收尾验证（受影响回归集分批串行）

- Requirement/Scenario: 全部 requirement 的收尾判据（公共规则 › 验证 默认档；tasks.md Iteration 003 Verification boundary）。
- Depends on: T15
- Targets: 无产品代码改动（纯验证任务；本 Iteration 的代码变更面由 T15 承载并被其先行测试覆盖）。
- Current behavior: 002 末（6fdb980）八目标全绿（计数见 Starting point）；T15 合入后 window_function_test 增至 20。
- Required behavior: 分级批次全部有当次实跑计数且 0 failed——批次（目标名字典序，批内与批间串行，M19）：①`aggregate_extension_test` ②`aggregate_test` ③`ctas_test` ④`cte_test` ⑤`derived_scan_alias_test` ⑥`e2e_test` ⑦`cargo test --lib` ⑧`query_memory_test` ⑨`scalar_function_test` ⑩`sql_differential_test` ⑪`window_function_test`。其中 ⑪ 沿用 T15 的 GREEN 运行（T16 零代码改动，同一最终代码状态、同串行口径——不重复运行，计数取 T15 验证记录）。
- Preserve: 不放宽档位；不并行；失败目标保留并按 Iteration 003 Diagnostic boundary 定向排查，不重跑已通过批次。
- Forbidden: 不为收尾新增脚本、判定层或专用命令；全量套件不预算（分级结论见本 Cycle Verification）。
- First test: 不适用（验证任务，无代码变更即无先行测试对象；本 Iteration 变更面的先行测试由 T15 承载）。
- GREEN condition: 11 目标全部有 passed/failed 计数且 0 failed（⑪ 为 T15 同代码状态沿用计数）；任一 failed → 按 Diagnostic boundary 定向排查后再判。
- Verification: 各目标 `cargo test --test <name> -- --test-threads=1`（lib 用 `cargo test --lib -- --test-threads=1`），执行顺序 = 批次序；计数逐目标写入 Act Response。
- Stop when: 任一目标失败且按 Diagnostic boundary 无法定位到本 change 改动面，或失败暴露计划未覆盖的行为面——停止并返回 Plan。

**Invariants**

- 除 T15 两处守卫（仅 `nulls_first.is_some()` 时触发）外，一切既有 SQL 面（错误文案、SQLSTATE、行结果、排序行为）逐字节不变；无限定词查询与 000–002 全部既有查询零变化。
- 窗口侧 NULLS 拒绝（window.rs:286-288）与 000–002 全部拒绝矩阵、翻转断言逐字节保持。
- 诊断只观察（M22）；六层依赖方向不破坏（M21）；测试全部串行（M19，`--test-threads=1`）。
- 不新增身份证明机制、判定层、专用 CLI 或审计器；验证走既有 `cargo test` 集合。

**Acceptance**

- C1（R9/T15）：`top_level_order_by_nulls_qualifier_is_named_rejected`——普通查询 `ORDER BY id NULLS FIRST` / `NULLS LAST` 计划期点名拒绝（42601，文案 contains "NULLS FIRST/LAST is not supported in ORDER BY"）；复合语句尾 `UNION … ORDER BY id NULLS FIRST` 同拒绝；无限定词对照查询正常返回排序结果——两装配点（build_query / build_set_operation）覆盖，静默缺陷面闭合。
- C2（R9/T15 复核面）：窗口 ORDER BY NULLS 既有拒绝文案与锁定断言（window_function_test :472-486）保持绿——文案逐字节不变。
- C3（T16）：收尾验证批次 11 目标全部计数齐全且 0 failed（⑪ 为 T15 同状态沿用计数）。
- 映射：C1→R9/T15（First Test 与 tasks.md RTM R9 行一致）；C2→R7 窗口侧既有锁复核；C3→T16（tasks.md Iteration 003 Verification boundary）。

**Verification**

- C1/C2：`cargo test --test window_function_test -- --test-threads=1` 全绿——真实入口（`Database::execute_sql`），断言拒绝文案、SQLSTATE、复合尾形态、无限定词对照、窗口侧既有锁。
- C3（收尾验证分级结论，确认 tasks.md Iteration 003 Verification boundary 维持）：默认档 = 受影响回归集——本 change 新增/改写的全部测试目标、改动所在模块与其他模块共享的单元测试目标（`cargo test --lib`）、经过改动模块真实入口的端到端目标（aggregate/scalar 守卫面、cte/ctas/derived 源通道），合计 11 目标（一批 8–12 内）。全量套件不预算——改动面核验：未触及数据格式、编码、并发与生命周期原语（存储/WAL 零改动；AggregateState 复用；共享文件 query.rs/pipeline.rs/plan_format.rs 均为守卫内增量分支且既有路径逐字节保持），未到发布门槛，用户未显式要求；与 tasks.md 既有分级记录一致，本轮确认维持。
- 执行方式：M19 分批串行（批内 `--test-threads=1`、批间顺序、目标名字典序）；验证失败保留当前任务，不执行下游任务。

**Gate 2 Readiness**

PASS——Step 5 审查 11 项全部通过（无 TBD；无未批准裁剪——NULLS 排序语义为 proposal「明确不做」非裁剪；tasks/design/Cycle 一致；Current-State Evidence 来自 6fdb980 当次代码阅读与 002 沿用基线；T15 两装配点、文案、错误通道、守卫位置与 T16 批次、分级、沿用规则全部闭合；调用者/影响面/测试入口已定位；无无关范围；Iteration Plan 不变；Act 只读本 Cycle 与公共规则即可建立先行测试并执行；非实质未知项仅存 Risks；验证走真实入口且无身份机制）。批准依据：goal 授权声明（按 Review 结果展开 Iteration 003 时 Gate 1 与计划获批、ready 置位在授权内，批准不降低检查标准）；RTM R9 行 task/First Test 与本 Cycle 一致，无 Missing、无 Simplified。

**Risks and Notes**

- 复合尾键受既有裸名限制（键 ∈ 复合输出列名）：带限定词的复合尾拒绝测试用裸列键形态，与 E13 场景同面；限定符键在复合尾已先落 42P01（既有面，不在本 Cycle 范围）。
- 守卫先于键形态分派：同时带 NULLS 且键本身非法（不存在列等）的语句报 NULLS 拒绝而非列错误——限定词检查在先属计划期静态面，无既有断言依赖该次序冲突形态；若实测发现相反依赖，按 T15 Stop when 返回 Plan。
- 窗口查询与顶层 NULLS 组合：窗口 OVER 内 NULLS 由 extract_window_call 先拒绝（SELECT 项分类阶段），顶层 ORDER BY NULLS 由本 Cycle 守卫拒绝（ORDER BY 装配阶段）——两处独立、均点名，无静默路径；组合语句报先到者。
- T16 第 ⑪ 项沿用 T15 的 window_function_test 运行不构成「重跑已通过验证」：T16 无代码改动，同一最终代码状态一次运行同时服务 T15 GREEN 与收尾批次，计数不重复采集。

## Act Response

- Status: reported

### 实际改动

产品代码（分支 `changes/2026-12-04-ms64-window-functions`，基点 0f8e893；共 2 文件 101+，零删除）：

- `src/parser/planner/query.rs`（T15，+20 行）：两处装配点守卫，均在 ORDER BY 键闭包体首语句、先于任何键形态分派——
  - `build_query` 顶层 ORDER BY 键闭包（守卫后行号 3218 起）：`if o.nulls_first.is_some() { return Err(PlanError::ParseError("NULLS FIRST/LAST is not supported in ORDER BY".to_string())) }`——先于聚合行键（compile_aggregate_row_expr）/JOIN 布局键（resolve_order_by_layout_key）/裸列键三分派，单点覆盖全部键路径；`nulls_first: None`（不带限定词）时守卫不触发。
  - `build_set_operation` 复合语句尾 ORDER BY 闭包（守卫后行号 1146 起）：同文案同错误通道，先于键解析与限定符 42P01 判定——复合尾与普通查询同为语句顶层排序，静默面不残留同型路径。
  - 文案两处逐字节相同：`"NULLS FIRST/LAST is not supported in ORDER BY"`（`PlanError::ParseError` → "Parse error: " 前缀，SQLSTATE 42601，`src/parser/error.rs` 既有通道零改动）。
- `tests/window_function_test.rs`（T15 先行测试，+81 行）：新增 `top_level_order_by_nulls_qualifier_is_named_rejected`——普通查询 `ORDER BY id NULLS FIRST` / `NULLS LAST` 点名拒绝断言（文案 contains + 42601）、复合尾 `SELECT id FROM t UNION SELECT id FROM t ORDER BY id NULLS FIRST` 同文案同 SQLSTATE、无限定词 ASC/DESC 对照查询正常返回排序结果（1,2,3,4,5 / 5,4,3,2,1）；全部走真实入口 `Database::execute_sql`。

窗口侧零改动：`src/parser/planner/window.rs`、`src/executor/sort.rs` 未触碰（diff 核对），窗口 ORDER BY NULLS 既有拒绝文案与锁定断言逐字节保持。

### 与计划的偏差

无实质偏差。一处过程说明（非偏差）：T15 首次 GREEN（20 passed）后，rustfmt 收口本 Cycle 新增段的一处漂移（测试内数组字面量换行，空白等价改动），该收口覆盖了首轮 GREEN 所涉测试代码——按公共规则 › 验证（被覆盖代码在结论产生后变化）在最终代码状态重跑该目标一次，最终 GREEN 计数取最终一轮实跑；该轮同时服务 T16 ⑪（T16 零代码改动，与计划的沿用规则一致，计数未重复采集）。守卫位置、文案、错误通道、测试名与计划处方逐项一致。

### 自检发现

- Gate 3（T15→T16 逐任务）：T15 diff 全量核对——仅两处守卫 + 一个新测试，无计划外修改；守卫只读 `o.nulls_first`、只在 `is_some()` 触发（不新增其他拒绝形态，Forbidden 逐项遵守）；`o.asc` 语义、既有键路径、既有错误面（ColumnNotFound、复合尾限定符 42P01）未触碰。窗口侧 NULLS 锁（`:472-486`）与 000–002 全部拒绝矩阵、翻转断言在 20 passed 全绿中复核保持（C2）。T16 十一目标全部有当次实跑计数且 0 failed。
- 计划 Risks 预判实测成立：守卫先于键校验的报错次序无既有断言依赖（11 目标回归全绿，零冲突形态）；sqlparser `nulls_first: Option<bool>` 落点与假设一致（`ast/query.rs:1154` 当次核对）。
- `cargo build` 无本 Cycle 引入警告；rustfmt 本 Cycle 新增代码漂移清零（1 处已收口）；存量漂移（`planner/query.rs:2559`（原 2551，因本次插入 +8 行偏移）、`pipeline.rs`、`cli/key_cache.rs`、`executor/mod.rs:115`、`database.rs`、`executor/alter_table.rs`、`window_function_test.rs:72/79/92/138` 等，均先于本 Cycle，002 Act Response 已点名）未触碰。
- 遗留 Minor 问题：无新增。未解决问题：无。范围外实质缺陷：无（11 目标回归与差分网零白名单外分歧，Split signals 未触发）。

### 验证

全部串行（`--test-threads=1`）；完成声明基于最终代码状态实跑。

- 先行测试 RED（实现写入工作区之前实测）：`cargo test --test window_function_test top_level_order_by_nulls -- --test-threads=1` → 失败：`[top-level nulls-first] 须点名拒绝，实际返回 QueryResult { rows: [[1],[2],[3],[4],[5]] }`（0 passed / 1 failed）——限定词静默忽略缺陷面按计划预期复现。
- T15 GREEN（最终代码状态）：`cargo test --test window_function_test -- --test-threads=1` → **20 passed / 0 failed**（002 末 19 + 新 1；含新测试拒绝形态/复合尾/对照查询、窗口侧 NULLS 既有锁、000–002 全部既有用例）。
- T16 收尾验证批次（目标名字典序，批内与批间串行，M19）：
  1. `cargo test --test aggregate_extension_test -- --test-threads=1` → **41 passed / 0 failed**
  2. `cargo test --test aggregate_test -- --test-threads=1` → **21 passed / 0 failed**
  3. `cargo test --test ctas_test -- --test-threads=1` → **17 passed / 0 failed**
  4. `cargo test --test cte_test -- --test-threads=1` → **14 passed / 0 failed**
  5. `cargo test --test derived_scan_alias_test -- --test-threads=1` → **26 passed / 0 failed**
  6. `cargo test --test e2e_test -- --test-threads=1` → **27 passed / 0 failed**
  7. `cargo test --lib -- --test-threads=1` → **600 passed / 0 failed / 1 ignored**
  8. `cargo test --test query_memory_test -- --test-threads=1` → **13 passed / 0 failed**
  9. `cargo test --test scalar_function_test -- --test-threads=1` → **32 passed / 0 failed**
  10. `cargo test --test sql_differential_test -- --test-threads=1` → **13 passed / 0 failed**（Q1–Q10 + 白名单自检 + 等价变换组 + 固定期望，零白名单外分歧）
  11. `window_function_test` → **20 passed / 0 failed**（沿用 T15 同一代码状态 GREEN 轮计数，未重复运行）
- Acceptance 映射：C1 = 新测试（普通 NULLS FIRST/LAST 拒绝 + 复合尾 UNION 形态同拒绝 + 无限定词对照正常——build_query 与 build_set_operation 两装配点覆盖，静默缺陷面闭合）；C2 = 窗口侧 NULLS 锁在 20 passed 中保持绿（window.rs 文案零改动）；C3 = 上列 11 目标计数齐全且 0 failed（⑪ 为 T15 同状态沿用计数）。计数与 tasks.md RTM R9 行 First Test 一致，无 Missing、无 Simplified。
- Persisted Evidence：Mode none（按默认省略，未创建 evidence 目录）。
- Experience Candidates：None。
- Issue 候选：None（范围外未发现实质缺陷）。

## Plan Review

- Review Result: accepted

**Findings**

独立检查（完整 diff `0f8e893..b8c23d8`，merge-base 核验 0f8e893 为祖先、3 文件 151+/0-，与 Act 声明改动面一致）：

1. 代码与声明一致性：产品代码仅 `query.rs` 两处守卫（+20）与 `window_function_test.rs` 新测试（+81），`window.rs`/`sort.rs` 未出现在 diff；change 产物 +50 为本 Cycle Act Response 本体。无计划外修改、无死代码；新增注释的编号引用风格与代码库既有先例（如 change 2026-10-03-practical-core-gaps T6 注记）一致。
2. 守卫位置独立核验：两守卫均为闭包体首语句——`build_set_operation`（query.rs:1150）先于 `extract_column_name` 与限定符 42P01 判定（:1155-1160）；`build_query`（query.rs:3228）先于聚合行键（:3237 `compile_aggregate_row_expr`）/JOIN 布局键（:3271-3285 `resolve_order_by_layout_key`）/裸列键（:3289-3294）三分派。`o.asc` 语义（`unwrap_or(true)`）与既有键路径未触碰。
3. 文案与错误通道：两处守卫文案逐字节相同 `"NULLS FIRST/LAST is not supported in ORDER BY"`；`PlanError::ParseError` → `"Parse error: {msg}"`（`src/parser/error.rs:85`）→ SQLSTATE 42601（`error.rs:161`），通道零改动。
4. 缺陷面闭合穷举核验：全仓库 `nulls_first` 读取点恰 3 处——window.rs:286（窗口 ORDER BY 既有拒绝，本次零改动）+ 两新守卫；`OrderByColumn` 构造点恰 4 处（query.rs:1162/3247/3278/3290，全部位于两守卫闭包之内；plan_format.rs:548 为单元测试夹具构造、:296 为 EXPLAIN 渲染读取，均不消费 `OrderByExpr`）；`Query.order_by` 其余消费点不构成静默路径——query.rs:1730/2177 为布尔条件、:1966 聚合键预扫描只读 `ob.expr`、:2987 wrap 投影判定、:3659 no-FROM 整句拒绝 ORDER BY；窗口 `spec.order_by` 的 order_keys 装配（window.rs:303）被 :285 拒绝先行覆盖；函数内 ORDER BY（aggregate.rs:236、expression.rs:633）为整形态点名拒绝。同型静默面无残留，Plan Context「全仓库装配点仅此两处」经独立 grep 复核成立。
5. 测试独立阅读：新测试走真实入口（`Database::execute_sql` → `to_response`，helper 经 tests/window_function_test.rs:20 自 `rtsql::network::protocol` 导入），断言文案 contains + 42601、复合尾 UNION 形态同拒绝、无限定词 ASC/DESC 对照（1..5 / 5..1）——C1 两装配点均覆盖；窗口侧 NULLS 锁（:472-486）复核在位，C2 成立。
6. 验证结论沿用：RED（静默返回行集，0 passed/1 failed）、T15 GREEN（window 20）、T16 十一批次计数（41/21/17/14/26/27/lib 600/13/32/差分 13/window 20）全部沿用 Act Response 并注明来源——被覆盖代码在结论产生后未变化（HEAD b8c23d8 即被测最终状态，工作树干净，只读 git 核对）；计数与 002 末基线对账：window 19→20（+1 新测试）、其余八目标零漂移。无公共规则 › 验证 重跑触发情形，未复跑。
7. 偏差分类（1 项，非阻塞）：Plan 遗漏（已由 Iteration 003 计划自补、gate 通过）——change 级 design D8 的机制注记只点名 `build_query` 装配处，实现按本 Cycle gate-passed 计划覆盖两装配点（复合尾同为语句顶层 ORDER BY，R9「不静默忽略」的最小完整实现）；行为契约（顶层 NULLS 限定词计划期点名拒绝）与 design 一致，无 Acceptance 影响。
8. Act 自检声明核对：fmt 收口后按「被覆盖代码在结论产生后变化」规则在最终状态重跑 window_function_test 一次——处置符合公共规则 › 验证，非偏差；守卫只读 `nulls_first`、只在 `is_some()` 触发，不新增其他拒绝形态（Forbidden 逐项遵守）。

**Evidence**

- 文件与符号：`src/parser/planner/query.rs:1150-1154`（`build_set_operation` 守卫）、`:3228-3232`（`build_query` 守卫）、`tests/window_function_test.rs:1545-1620`（`top_level_order_by_nulls_qualifier_is_named_rejected`）、`src/parser/error.rs:85,161`（错误通道）、`src/parser/planner/window.rs:286-288`（窗口侧既有文案，未改）。
- 命令与沿用结论：RED/GREEN/十一批次计数来源 = 本 Cycle Act Response › 验证（最终代码状态 b8c23d8 实跑）；沿用依据见 Findings 6。
- diff 界定：`git diff 0f8e893..b8c23d8`（merge-base = 0f8e893）。

**Follow-up Decision**

Acceptance C1（两装配点实测覆盖，静默缺陷面闭合）、C2（窗口侧锁逐字节保持）、C3（11 目标计数齐全且 0 failed）全部满足，无 Acceptance gap；唯一 finding 非阻塞且无需修复（见 Findings 7）；Issue 候选 None、Experience Candidates 沿用 Act None。Review Result = accepted——本 Iteration（change 最后一个 Iteration）完成，无后继 Iteration 展开；收尾验证分级（默认档 11 目标）已按 tasks.md Iteration 003 Verification boundary 执行完毕。

**Next Cycle**

None

**Next Iteration**

None
