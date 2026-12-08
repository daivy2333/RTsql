# Iteration 002 / Cycle 000: 收口验证与文档一致性终审

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T11, T12（本 Iteration 全部任务）
- Inherited scope: MS67 Scope 两个交付的收口——受影响回归集（默认档，分级见 change `tasks.md` Iteration Plan 002）全绿 + 三处文档点名拒绝清单与实际拒绝面逐项一致 + change 结构自检；前序 Iteration 000/001 的 accepted Review 与其 Act Response 验证结论为本文 Starting point 的沿用依据。
- Excluded scope: 任何产品代码行为面变更（本 Iteration Non-goal）；`cte_test::self_reference_rejected` 断言收紧（001 Review F1 后续建议，001 Review Follow-up 已裁定「不纳入本 change」，见 Risks）；issue 登记（Recorder 职责）；milestone/SNAPSHOT/tasks 全局文档同步与 change 收尾（docs-maintainer 职责）；sqlparser 升级/fork。

**Objective**

本 change 最终状态（HEAD 5203f0c 代码面）上：受影响回归集（已批 16 共享目标 + 2 新增文件，共 18 目标）以真实运行或注明来源的沿用结论确认全绿；001 Review F4 的定义级 OFFSET/FETCH 拒绝臂补两枚低成本见证用例（R6 要求面 + T10 文档已声明面，当前无测试钉死）；`README.md` / `README.zh-CN.md` / `rtsql-docs/SKILL.md` 三处点名拒绝清单与实际拒绝面逐项一致；change 结构自检四项通过——change 达到可交付收尾状态。

**Investigation Facts**

- Starting point: worktree `/home/daivy/projects/RTsql-changes/2026-12-08-recursive-query-match`，分支 `changes/2026-12-08-recursive-query-match` @ 5203f0c，工作区干净（本文行号与事实按此 revision 实读核实，2026-12-08）。5203f0c 仅含 001 Cycle 文件增补（`git show --stat`：1 file，无代码/测试改动）——代码与测试终态 = ea0c942（001 Act 提交）。基点 5ae0757 为 HEAD 祖先（`git merge-base --is-ancestor` 验证）。Iteration 000/000-initial 与 001/000-initial 的 Act Response 均 reported、Plan Review 均 accepted（沿用依据，来源注明于下）。
- Current-State Evidence:
  - **实际改动面（`git diff --stat 5ae0757..HEAD`，验证已批档位适用性）**：产品代码 16 文件——`src/parser/`（ast.rs、mod.rs、fk_match.rs 新建）、`src/parser/planner/`（query.rs、mod.rs、subquery.rs）、`src/executor/`（plan.rs、plan_format.rs、recursive_cte.rs 新建、mod.rs、correlated.rs）、`src/pipeline.rs`、`src/cli/`（mod.rs、session.rs）、`src/dump_restore.rs`；测试 5 文件（recursive_query_test.rs 新建 593 行、recursive_differential_test.rs 新建、cte_test.rs、foreign_key_test.rs、query_memory_test.rs 增补）；文档 3 文件。**无 src/storage、无数据格式/编码/并发与生命周期原语变更、无迁移面**——全部为编译期强制适配的内部 Rust 接口。已批默认档（全量套件不触发）三情形逐一核对均不满足，档位维持不变，无需调整 Iteration Plan。
  - **回归目标存在性（`ls tests/` 实读）**：已批 16 共享目标全部存在——parser_test、planner_test、pipeline_test、plan_cache_test、cte_test、set_operations_test、explain_test、window_function_test、foreign_key_test、insert_select_test、ctas_test、derived_scan_alias_test、subquery_test、view_test、query_memory_test、sql_differential_test；两新增目标 recursive_query_test、recursive_differential_test 在位；默认 features 含 `cli`+`network`+`crypto`（Cargo.toml:34），全部目标可按既有命令形态运行。
  - **各目标验证时效（只读 git + 前序 Act Response 对照，决定运行/沿用划分）**：
    - **T11 必须运行（14 目标）**：`foreign_key_test`/`parser_test`/`pipeline_test`/`planner_test` 最后绿于 e43f5f0（仅 000 代码）——001 触碰 pipeline.rs/planner/query.rs 后覆盖代码已变化（被覆盖文件变化即结论失效，不问行级相关性）；`ctas_test`/`derived_scan_alias_test`/`insert_select_test`/`plan_cache_test`/`set_operations_test`/`sql_differential_test`/`subquery_test`/`view_test`/`window_function_test` 本 change 从未运行；`recursive_query_test` 因本 Cycle 增补见证用例而需重跑（文件变更后原结论不再覆盖现状态）。
    - **沿用（4 目标 + lib，来源：iterations/001-recursive-query/000-initial.md Act Response › 验证，@ ea0c942，代码与测试自该结论后未变化——5203f0c 仅文档）**：`recursive_differential_test` 6 passed、`query_memory_test` 16 passed、`cte_test` 14 passed、`explain_test` 10 passed、`cargo test --lib -- --test-threads=1` 621 passed/0 failed/1 ignored（覆盖改动模块内部单测——fk_match 判别矩阵、parse_stage 类型化单测在内）。本 change 新增测试文件与增补文件之外无 src 改动，沿用结论的覆盖未失效。
  - **001 Review Findings F4 现状（探针实跑，2026-12-08，`target/debug/rtsql` one-shot @ HEAD 代码）**：定义级拒绝臂四臂齐备（`build_recursive_cte_definition`，query.rs），其中 OFFSET/FETCH 无测试见证。探针两条语句均命中臂：
    - `WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT dst FROM edges JOIN walk ON src = walk.n OFFSET 1) SELECT n FROM walk` → `"Plan error: Unsupported statement type: recursive CTE 'walk': definition-level OFFSET is not supported"`，sqlstate `0A000`；
    - 同形 `FETCH FIRST 1 ROWS ONLY` → `... definition-level FETCH is not supported`，sqlstate `0A000`。
    两语句均被 sqlparser 0.44 解析至定义级字段（`cte.query.offset`/`fetch`）——臂可达，见证用例可落地。**裁定：F4 纳入 T11**（依据见 Task Definition T11 与 Risks）。
  - **见证用例落点形态（tests/recursive_query_test.rs 实读）**：既有同型用例 `recursive_part_rejections_definition_order_by`（:400）与 `recursive_part_rejections_definition_limit`（:415）——形态为 `tempdir` + `Database::open` + `seed_chain` + `assert_recursive_rejected(&db, "<递归定义 UNION ALL 尾接定义级子句>", "walk")` + `db.wal_buffer.as_ref().unwrap().shutdown().await`；助手 `assert_recursive_rejected`（:264-275）断言错误消息含 CTE 名且 `sqlstate == Some("0A000")`。文件现 21 用例全绿（001 Act Response）。文件头 cfg：`#![cfg(all(feature = "network", feature = "cli"))]`。
  - **T12 文档锚点现状（HEAD 实读，2026-12-08）**：
    - `README.md:343`：FK 越界清单行含 "`MATCH FULL` / `MATCH PARTIAL` / `MATCH SIMPLE` spellings"——在位；
    - `README.zh-CN.md:343`：同面中文行——在位；
    - `rtsql-docs/SKILL.md` Read 行（能力表，~259）："`WITH` (CTE) including `WITH RECURSIVE`" 完整能力描述——递归定义形状、UNION 全局去重集不动点（首现序、成环输入用 UNION）、UNION ALL 增量产出与 53200 预算面、递归部分拒绝清单（聚合/窗口/HAVING/DISTINCT/嵌套集合操作/子查询或派生表内自引用/definition-level `ORDER BY`/`LIMIT`/`OFFSET`/`FETCH`）——在位（T10 产物）；该拒绝清单**明确声明 definition-level OFFSET/FETCH**，与 F4 见证形成文档-行为闭环；
    - `rtsql-docs/SKILL.md` Schema 行（~263）：FK 越界形态含 MATCH 三拼写——在位；
    - `rtsql-docs/SKILL.md` Refused 段（~268）：行首 recursive CTEs 已移除；FK 越界部分 MATCH 三拼写与 SET DEFAULT/DEFERRABLE 族并列——在位；其余拒绝项（QUALIFY、named WINDOW、GROUPS/offset RANGE frames、排名函数显式 frames、`NULLS FIRST`/`NULLS LAST`、NTILE/FIRST_VALUE/CUME_DIST 等、qualified wildcards、triggers、writes to views、非可存类型）逐项在位。
  - **001 Review F1 现状**：非递归 WITH 自引用错误通道已由 prepass 42P01 变为 planner 点名 58000（`Invalid query: CTE 'x' cannot reference itself`——001 Review 定向审计实跑证实）；`cte_test::self_reference_rejected` 宽松断言（`contains("cte")`）在新通道下保持绿（cte_test 14 passed 含它）。
  - **已批清单外的解析漏斗共享目标（盘点，不纳入运行集）**：`cli_test.rs`、`cli_session_test.rs`（:532/:548 42601 类无 sqlstate 断言、:1311 parse 摘要含 "Parse error"）、`prepared_statement_test.rs`（:399-422 prepared/direct 解析错误 sqlstate 一致性）、`library_dump_restore_test.rs`、`pg_messages_test.rs`、`e2e_test.rs`、`table_alias_resolution_test.rs`、`explicit_tx_test.rs`、`full_table_dml_test.rs`、`cli_main_profiling_test.rs` 均含 "Parse error" 相关断言。其断言面：(a) 42601 类字节等价行为——000 Plan Review 逐漏斗代码级独立复核通过（真解析错误 message = 单层 `"Parse error: "` + sqlparser 原文，42601 类 sqlstate 通道不变）；(b) 能力点名新通道（0A000 → `Some` 渲染）——design D5 声明的行为面变化，经 `foreign_key_test` 真实入口（`execute_sql`）九形态矩阵见证；(c) General 类渲染（cli_test:6294）——000 diff 未触碰其路径。PG wire 漏斗不在 000 改动面（diff 无 PG 协议文件）。
- Code and Critical Path: 本 Cycle 无产品代码改动面。数据流不变：`SQL 文本 → parse_sql（ast.rs + fk_match 失败臂扫描）→ plan_stage/build_plan → planner/executor → to_response`。T11 的观测面 = 18 个测试目标的真实入口运行；T12 的观测面 = 三文档文件 + `.agents/changes/2026-12-08-recursive-query-match/` 结构。T11 唯一写入 = tests/recursive_query_test.rs 增两见证用例（纯测试文件追加，src/ 零触碰）。

**Implementation Guidance**

- 执行序：T11 先行（见证用例落地 → 观测 GREEN → 两批次回归），T12 随后（对已验证绿面做文档一致性终审与结构自检）——文档一致性核对以行为见证为参照，T11 未收口前 T12 的「文档 ↔ 实际拒绝面」结论不成立。
- 运行/沿用划分固定不得扩大：沿用仅限 Investigation Facts 列明的 4 目标 + lib；其余目标一律真实运行。禁止为「增强信心」重跑沿用目标（公共规则 › 验证）。
- 批内失败处理：按该批内目标定位（Iteration Plan 002 Diagnostic boundary）；偶发判定允许一次复核（须在 Act Response 注明首跑失败）；非偶发失败指向产品缺陷 → Stop 返回 Plan。
- 见证用例不设 RED 阶段：行为已存在（探针实证臂可达），属变更前 GREEN 的见证测试（纯测试追加，无产品变更——TDD 重构分支同型：改前 GREEN、改后 GREEN）；若写入后 RED，即拒绝臂失效的实质发现 → 停止返回 Plan。

**Task Definitions**

### T11: 受影响回归集执行 + 定义级 OFFSET/FETCH 见证用例（F4）

- Requirement/Scenario: R1-R10 全部回归面；R6 定义级 OFFSET/FETCH 面（S7 族，001 Review F4 补见证）
- Depends on: None
- Targets: `tests/recursive_query_test.rs`（增两见证用例）；运行目标全集 = Investigation Facts「T11 必须运行（14 目标）」清单
- Current behavior: 14 目标未在终态验证（9 个从未运行、4 个 000 后失效、recursive_query_test 增补后需重跑）；递归定义级 OFFSET/FETCH 拒绝臂无测试见证
- Required behavior:
  1. `tests/recursive_query_test.rs` 增 `recursive_part_rejections_definition_offset` 与 `recursive_part_rejections_definition_fetch` 两用例——形态逐字节同型 :400/:415（tempdir + `Database::open` + `seed_chain` + `assert_recursive_rejected` + wal shutdown），SQL 分别为探针验证的两条（`OFFSET 1` / `FETCH FIRST 1 ROWS ONLY` 尾接递归体 UNION ALL 之后）；doc 注释标明 R6-S7/001 Review F4 见证性质。
  2. 两用例立即 GREEN（消息点名 `walk` + 0A000）；文件合计 23 passed（21 既有 + 2 新增）。
  3. Batch 1（8 目标）与 Batch 2（6 目标）全绿（命令与预期见 Verification）。
  4. 沿用结论注明来源写入 Act Response（4 目标 + lib，来源 001 Act Response @ ea0c942）。
- Preserve: `tests/recursive_query_test.rs` 既有 21 用例逐字节不动；`src/` 全部文件零改动；沿用目标不重跑；测试串行 `--test-threads=1`（M19）
- Forbidden: 不修改产品代码；不新增测试框架/夹具/判定层；不把批次失败重试至通过（偶发判定仅一次复核并注明）；不运行全量套件（已批默认档不触发，三情形不满足）
- First test: 两见证用例即先行测试（变更前 GREEN 路径——臂已存在且探针实证可达）：写入后运行 `cargo test --test recursive_query_test -- --test-threads=1 recursive_part_rejections_definition_offset recursive_part_rejections_definition_fetch`，预期 2 passed；RED = 拒绝臂失效（与探针矛盾）→ Stop 返回 Plan
- GREEN condition: 同命令 2 passed；随后 `cargo test --test recursive_query_test -- --test-threads=1` → 23 passed
- Verification: 
  - Batch 1：`cargo test --test ctas_test --test derived_scan_alias_test --test foreign_key_test --test insert_select_test --test parser_test --test plan_cache_test --test planner_test --test pipeline_test -- --test-threads=1` → 全部 passed / 0 failed；
  - Batch 2：`cargo test --test recursive_query_test --test set_operations_test --test sql_differential_test --test subquery_test --test view_test --test window_function_test -- --test-threads=1` → 全部 passed / 0 failed（其中 recursive_query_test 计 23）；
  - 失败含义：对应目标覆盖面出现回归，按批内目标定位。
- Stop when: 见证用例 RED；任一批次失败定位指向产品代码实质缺陷（非测试自身问题）；两批次出现同一符号域失败（跨目标共因）——返回 Plan

### T12: 三处文档一致性终审 + change 结构自检

- Requirement/Scenario: R11（S16 终审）；公共规则 › 验证 change 结构自检
- Depends on: T11（文档一致性以 T11 收口的已验证行为面为参照）
- Targets: `README.md`、`README.zh-CN.md`、`rtsql-docs/SKILL.md`（核对为主；发现清单行与实际拒绝面不符时最小修正该行并记录）；`.agents/changes/2026-12-08-recursive-query-match/`（结构自检，只读核对）
- Current behavior: 四处 MATCH 清单行在位、SKILL.md Read 行 WITH RECURSIVE 能力描述在位、Refused 段 recursive CTEs 已移除（Investigation Facts 2026-12-08 实读）——终审逐项复核
- Required behavior:
  1. **MATCH 面核对**：`grep -n 'MATCH FULL' README.md README.zh-CN.md rtsql-docs/SKILL.md` → 四处命中（README.md:343 一处、README.zh-CN.md:343 一处、SKILL.md Schema 行 + Refused 段 FK 部分两处），三拼写齐全，与 `foreign_key_test` 九形态矩阵见证的实际拒绝面（0A000 点名、表不创建）一致。
  2. **递归面核对**：`grep -c 'recursive CTEs' rtsql-docs/SKILL.md` → 0；`grep -n 'WITH RECURSIVE' rtsql-docs/SKILL.md` → Read 行能力描述在位；Read 行拒绝清单逐项对照实际拒绝矩阵（recursive_query_test 12 项拒绝 + F4 见证的 definition-level OFFSET/FETCH）：聚合、窗口、HAVING、DISTINCT、嵌套集合操作、子查询/派生表内自引用、definition-level ORDER BY/LIMIT/OFFSET/FETCH——文档声明与测试见证一一对应；Read 行能力描述（UNION 不动点/UNION ALL 增量/成环用 UNION 指引/53200）对照 query_memory_test 与 recursive_differential_test 见证一致。
  3. **Refused 段其余项与文档 diff 范围**：Refused 段其余拒绝项（QUALIFY/named WINDOW/GROUPS·offset RANGE frames/排名函数显式 frames/NULLS FIRST·LAST/NTILE 族/qualified wildcards/triggers/writes to views/非可存类型）逐项在位（人工逐行）；`git diff 5ae0757..HEAD -- README.md README.zh-CN.md rtsql-docs/SKILL.md` → 仅含本 change 计划内文档改动（两 README 各一行 FK 清单 + SKILL.md Read 行/Schema 行/Refused 段 FK 部分与 recursive CTEs 移除），无范围外文档变更。
  4. **change 结构自检（四项）**：
     - tasks 状态与实际完成一致：T1-T3 → iterations/000-match-rejection/000-initial.md（Act reported + Review accepted）；T4-T10 → iterations/001-recursive-query/000-initial.md（Act reported + Review accepted）；T11/T12 → 本文件（Review 待本 Cycle 完成）；无任务悬空；
     - design 与已实现行为一致：D1 ↔ plan.rs 两节点 + query.rs `consume_with`/`recursive_definition_shape`；D2 ↔ plan_format describe/render 两臂 + pipeline 形状函数臂 + `create_executor_from_plan` 两臂；D3 ↔ recursive_cte.rs 迭代求值/去重集/预算入账；D4 ↔ `build_recursive_cte_definition` 定义级拒绝 + `validate_recursive_step` 步进校验 + 逐定义宽容；D5 ↔ fk_match.rs 扫描 + ast.rs 失败回退臂 + pipeline.rs `PlanFailure` 类型化通道 + cli/session/dump_restore 漏斗适配；D6 ↔ 真实入口测试 + 差分 + 串行纪律（逐项 grep/read 对照，Act Response 记一句话结论）；
     - Iteration 与 Cycle 文件齐全：`ls .agents/changes/2026-12-08-recursive-query-match/iterations/*/` → 000-match-rejection、001-recursive-query、002-closing-verification 三目录各含 000-initial.md；
     - Review Result 与流程状态一致：000/001 Cycle 的 `Review Result: accepted`、本 Cycle `pending`（grep 证实），无 archived 语义残留。
- Preserve: 文档除核对修正行外逐字节不动；不修改产品代码与测试
- Forbidden: 不动 milestone/SNAPSHOT/tasks 全局文档与 change 收尾（docs-maintainer 职责，Plan Review accepted 后由调度器派发）；不登记 issue；不在 SKILL.md 增删能力行（若发现能力面缺失 → Stop 返回 Plan，不属文档行修正）
- First test: 文档/结构面无先行测试（公共规则 › 验证：纯文档核对无从建立测试）；核对步骤即上列 grep/diff 命令
- GREEN condition: 核对清单 1-4 全过；发现项（如有）已最小修正并在 Act Response 记录修正行
- Verification: 上列命令 + 人工逐行核对（最短操作：逐行读 Refused 段与 Read 行，直接可观察结果 = 声明项在位且与行为见证对应）；人工项一句话记入 Act Response
- Stop when: 文档描述与实际行为矛盾且超出清单行修正范围（能力面/拒绝面缺失或错位）→ 返回 Plan

**Invariants**

- 产品代码（`src/`）在本 Iteration 零改动；无行为面变更（Iteration Plan 002 Non-goals）。
- M19 串行纪律：批内批间 `--test-threads=1`、批次按字典序先后；沿用结论须注明来源与 revision；禁止重复运行已通过验证。
- 不新增身份证明机制、判定层或测试框架（公共规则 › 行为约束）。
- 文档修正仅限「清单行与实际拒绝面不符」的最小修正；其余行逐字节不动（Surgical Changes）。

**Acceptance**

- A1（T11）：14 运行目标两批次全绿；4 目标 + lib 沿用绿结论注明来源（001 Act Response @ ea0c942，覆盖未变化）；受影响回归集（18 目标）在终态全绿。
- A2（R6/S7 族/F4/T11）：`recursive_part_rejections_definition_offset`/`_fetch` 两用例 GREEN（消息点名递归 CTE 名 + 0A000）；recursive_query_test 23 passed；R6 定义级四形态（ORDER BY/LIMIT/OFFSET/FETCH）全部有测试见证。
- A3（R11/S16/T12）：三文档 MATCH 面四处命中且与实际拒绝面一致；SKILL.md Read 行递归能力与拒绝清单与测试见证一一对应；Refused 段 recursive CTEs 移除且其余项在位；文档 diff 范围仅计划内改动。
- A4（T12）：change 结构自检四项通过（tasks ↔ Iterations、design D1-D6 ↔ 符号、Cycle 文件齐全、Review Result 一致）。
- 映射：R1-R10 回归面 → T11；R6 OFFSET/FETCH 面 → T11（F4）；R11 → T12（终审；T3/T10 为半面前序）；结构自检 → T12；RTM 见 change `tasks.md`（无 Missing/Simplified 行）。

**Verification**

- T11 见证用例：`cargo test --test recursive_query_test -- --test-threads=1 recursive_part_rejections_definition_offset recursive_part_rejections_definition_fetch` → 2 passed（变更前 GREEN 路径，自动）。
- T11 Batch 1 / Batch 2：Task Definition T11 Verification 字段两条命令，全部 passed / 0 failed（真实入口，自动）。
- T11 沿用项：不运行；Act Response 注明来源（iterations/001-recursive-query/000-initial.md Act Response › 验证，@ ea0c942，代码与测试自此未变化）与结论（recursive_differential 6 / query_memory 16 / cte 14 / explain 10 / lib 621）。
- T12 核对：grep 命令组 + `git diff 5ae0757..HEAD -- README.md README.zh-CN.md rtsql-docs/SKILL.md` + 人工逐行（自动命令判定为主，人工项一句话记录）。
- 全部判定直接观察命令输出与文档文本；无判定层、无身份证明机制。

**Gate 2 Readiness**

PASS——Step 1-5 审查全部通过（无 TBD/TODO；RTM 无 Missing、无 Simplified；tasks/design/Cycle 一致，F4 见证纳入为 T11 行为项、F1 明示排除并记录理由，均不动 Map；Current-State Evidence 来自 HEAD 实读 + git diff 盘点 + 探针实跑 + 000/001 accepted 结论沿用〔均注明来源〕；运行/沿用划分与批次序已钉死，Act 无需决定验证方式；调用方与测试入口已定位；范围无蔓延——唯一写入为两见证用例；Act 以公共规则 + 本文即可开工，无需回读 design/proposal/前序 Cycle；非实质未知仅余「文档行号漂移」「批次偶发失败复核」置于 Risks；验证直指目标行为、跨接口 scenario 走真实入口）。Persisted Evidence: none（默认省略——Act Response 足以承载命令与实际结果）。用户批准依 goal 注入（MS67 Scope 内 autopilot 例外，批准不降低检查标准）。

**Risks and Notes**

- **F4 纳入依据（裁量记录）**：R6 需求文本明确列「定义级 ORDER BY / LIMIT / OFFSET / FETCH」（proposal），T10 产出的 SKILL.md Read 行拒绝清单亦声明 definition-level OFFSET/FETCH——T12 的「文档 ↔ 实际拒绝面」一致性链对该面当前无测试见证钉死（001 Review F4）；代码臂存在且探针实证可达，见证成本为既有文件内两枚同型用例（零产品改动）。纳入使 R6 四形态全部有见证，直接支撑 A3 的文档-行为闭环。被替代：不列入——则 T12 对 OFFSET/FETCH 面只能以探针式人工核对背书，见证链弱于同面其余三形态，且该防御臂未来回归无测试拦截；两案权衡后按「低成本补齐用户要求面见证」选定纳入。
- **F1 排除理由（裁量记录）**：001 Review F1 的后续建议（收紧 `self_reference_rejected` 断言钉死 planner 点名通道）已被该 Review Follow-up 显式裁定「不纳入本 change」（范围外可选项）；本 change 无 Acceptance 引用该形态的错误通道（宽松断言在新通道下绿，回归面不受影响）；goal 的 issue 处置指令路由至独立工作流。T11/T12 不实施收紧，仅在本节记录通道现状（prepass 42P01 → planner 58000，方向与 MS25 文档化点名面一致）。
- **批次规模偏离记录**：已批「8–12 目标/批」按 16 目标估计给出；T11 实际运行目标 14 个（沿用划分 + 见证增补后），按字典序连续切分为 8+6——第二批 6 个低于下限。理由：字典序连续性优先于规模区间（跨批乱序会破坏「批内批间」顺序语义），8+6 使两批规模均衡且各批内含目标数适中；14 个目标无法切成两个 8-12 批。Map 结构与档位不变。
- **已批清单外的解析漏斗共享目标**（cli_test/cli_session_test/prepared_statement_test/library_dump_restore_test/pg_messages_test/e2e_test/table_alias_resolution_test/explicit_tx_test/full_table_dml_test/cli_main_profiling_test）：其断言面为 42601 类字节等价（000 Review 逐漏斗代码级复核）与 General 类渲染（未触碰路径）；能力点名新通道经 foreign_key_test 真实入口九形态见证。按已批档位「范围外目标不运行」不纳入；若批次运行出现解析漏斗异常征兆，按公共规则 › 验证 异常定向审计延伸至对应目标，不预先全量扩档。
- 文档行号按 5203f0c 采集；漂移以 grep 关键词重定位（非实质）。
- lib 结论（621 passed @ ea0c942）承载改动模块内部单测的沿用面；T11 不重跑 lib（不在已批运行集，且覆盖未变化——重跑即被禁止的重复验证）。

## Act Response

- Status: reported

### 实际改动

- `tests/recursive_query_test.rs`：在 `recursive_part_rejections_definition_limit` 之后插入两枚 F4 见证用例，既有 21 用例逐字节不动，`src/` 零改动：
  - `recursive_part_rejections_definition_offset`——`OFFSET 1` 尾接递归体 `UNION ALL` 之后，`assert_recursive_rejected(&db, …, "walk")` 断言消息点名 CTE 名 + SQLSTATE 0A000；doc 注释标明 R6-S7 / 001 Review F4 见证性质（SKILL.md 拒绝清单已声明面）。
  - `recursive_part_rejections_definition_fetch`——`FETCH FIRST 1 ROWS ONLY` 同型。
- 其余文件无改动。

### 验证

- 先行测试（变更前 GREEN 路径，Plan Context 规定见证用例不设 RED）：`cargo test --test recursive_query_test -- --test-threads=1 recursive_part_rejections_definition_offset recursive_part_rejections_definition_fetch` → **2 passed; 0 failed**（真实运行）。
- `cargo test --test recursive_query_test -- --test-threads=1` → **23 passed; 0 failed**（21 既有 + 2 新增，A2 满足；R6 定义级四形态 ORDER BY/LIMIT/OFFSET/FETCH 全部有测试见证）。
- Batch 1（M19 串行，字典序）：`cargo test --test ctas_test --test derived_scan_alias_test --test foreign_key_test --test insert_select_test --test parser_test --test plan_cache_test --test planner_test --test pipeline_test -- --test-threads=1` → 8 目标全部 **ok / 0 failed**；各目标计数按命令字典序对应运行序：ctas 17、derived_scan_alias 26、foreign_key 11、insert_select 12、parser 6、plan_cache 17、planner 7、pipeline 122。
- Batch 2（同上）：`cargo test --test recursive_query_test --test set_operations_test --test sql_differential_test --test subquery_test --test view_test --test window_function_test -- --test-threads=1` → 6 目标全部 **ok / 0 failed**：recursive_query 23、set_operations 21、sql_differential 15、subquery 46、view 19、window_function 20。两批合计 14 运行目标全绿（A1 运行面满足）。
- 沿用（不重跑；来源：`iterations/001-recursive-query/000-initial.md` Act Response › 验证，@ ea0c942）：`recursive_differential_test` 6 passed、`query_memory_test` 16 passed、`cte_test` 14 passed、`explain_test` 10 passed、`cargo test --lib -- --test-threads=1` 621 passed / 0 failed / 1 ignored。覆盖未变化复核：`git diff --stat ea0c942..eac62d2` 仅 2 个 change iterations `.md` 文件、无代码/测试改动；本 Cycle 唯一代码面写入为 `tests/recursive_query_test.rs`（不在沿用目标内）。受影响回归集 18 目标在终态全绿（运行 14 + 沿用 4）。
- T12 MATCH 面：`grep -n 'MATCH FULL' README.md README.zh-CN.md rtsql-docs/SKILL.md` → 四处命中（README.md:343、README.zh-CN.md:343、SKILL.md:263 Schema 行、SKILL.md:268 Refused 段），三拼写齐全；与 `foreign_key_test` 九形态矩阵（Batch 1 内 11 passed）见证的 0A000 点名拒绝一致。
- T12 递归面：`grep -c 'recursive CTEs' rtsql-docs/SKILL.md` → 0；`grep -n 'WITH RECURSIVE' rtsql-docs/SKILL.md` → :260 Read 行在位。Read 行拒绝清单逐项对照测试见证一一对应：aggregates / window / HAVING / DISTINCT / nested set operations / subquery·derived table 内自引用 / definition-level `ORDER BY`·`LIMIT`·`OFFSET`·`FETCH`（后两臂由本 Cycle 新增用例钉死）；能力描述（UNION 全局去重不动点·首现序·成环输入用 UNION、UNION ALL 增量产出 + 53200 预算）与 recursive_query_test `union_cycle_terminates_with_dedup`（本轮 23 内绿）、recursive_differential_test（沿用 6）、query_memory_test（沿用 16）一致。
- T12 Refused 段（人工逐行，一句话结论）：SKILL.md:268 全文实读——行首 recursive CTEs 已移除；QUALIFY、named WINDOW、`GROUPS`/offset `RANGE` frames、排名函数显式 frames、`NULLS FIRST`/`NULLS LAST`、NTILE/FIRST_VALUE/CUME_DIST 族、qualified wildcards、triggers、writes to views、非可存类型、FK 越界（SET DEFAULT / DEFERRABLE 族 / MATCH 三拼写 / 跨附加库）、CHECK 深度 >16、显式事务内 ALTER TABLE 逐项在位，无范围外变动。
- T12 文档 diff 范围：`git diff 5ae0757..HEAD -- README.md README.zh-CN.md rtsql-docs/SKILL.md` → 3 文件 5 行改动（SKILL.md Read 行 / Schema 行 / Refused 行，两 README 各一行 FK 清单），全部为本 change 计划内文档改动（A3 满足）。
- change 结构自检四项（A4 满足）：
  1. tasks ↔ Iterations：T1-T3 → `000-match-rejection`（Review Result: accepted，:157）；T4-T10 → `001-recursive-query`（accepted，:304）；T11/T12 → 本 Cycle（Review pending，待 Plan Review）；无悬空任务。
  2. design D1-D6 ↔ 符号逐项在位：D1 ↔ plan.rs `RecursiveCte(RecursiveCteNode)`（plan.rs:113/:1249）+ query.rs `consume_with`/`recursive_definition_shape`；D2 ↔ plan_format describe/render 两臂 + pipeline 形状臂 + `create_executor_from_plan` 调用点（pipeline.rs:959/:1033）；D3 ↔ `recursive_cte.rs`（executor/mod.rs:49/:119 `RecursiveCteExecutor`）；D4 ↔ query.rs `build_recursive_cte_definition`/`validate_recursive_step`；D5 ↔ fk_match.rs 扫描 + ast.rs 失败臂（ast.rs:4 `foreign_key_match_spelling`）+ pipeline.rs `PlanFailure` 类型化通道（cli/session.rs:505、cli/mod.rs:1357/:1400、dump_restore.rs:165/:520/:526 parse_stage 漏斗）；D6 ↔ 真实入口测试见证（recursive_query 23 / foreign_key 11 / recursive_differential 6 / query_memory 16）+ M19 串行纪律本轮两批实跑。
  3. Cycle 文件齐全：`iterations/000-match-rejection`、`001-recursive-query`、`002-closing-verification` 三目录各含 `000-initial.md`（ls 实证）。
  4. Review Result 一致：000/001 accepted、002 pending，无 archived 语义残留。

### 自检（Gate 3）

- T11 需求符合：R6 定义级四形态全部有见证；既有用例逐字节未动（插入式追加）；`git status` 仅 `tests/recursive_query_test.rs` 一处修改，src/ 零触碰；串行纪律遵守；无新增框架/夹具/判定层。Code quality：diff 仅两用例，编译零新警告，断言真实拒绝行为（消息点名 + 0A000），非错误原因通过。无 Critical/Important；无遗留 Minor。
- T12：核对清单 1-4 全过；四处 MATCH 行、Read 行、Refused 段均与实际拒绝面一致，未发现不符，无文档修正行；产品代码与测试零改动。

### 与计划的偏差

无实质偏差。非实质记录：两用例插入位置选在定义级家族内（ORDER BY/LIMIT 之后），Plan Context 未钉死位置；批内输出以 `grep -E '^(Running|test result)'` 通用工具单步管道过滤查看，判定仍直接观察 test result 行，无判定层。

### Experience Candidates

None——无可重复高风险操作超出 M19 已载纪律；无 change 范围外实质缺陷发现。

### 未解决问题

None。

## Plan Review

- Review Result: accepted

**Findings**

独立检查完成（本 Review @ 8e3921b，工作区干净）：diff eac62d2..8e3921b 仅 `tests/recursive_query_test.rs` 纯插入 +32 行（既有 21 用例逐字节未动，0 删除行）与本 Cycle 文件 Act 区域填充（Plan Context 未触碰）；`src/` 零改动。

- **F-A（Minor，非阻塞，Act 偏离——记录错位）**：Act Response Batch 1 声明「各目标计数按命令字典序对应运行序」不成立。cargo 多目标实际运行序与命令行序不同（本轮定向审计实测同为 pipeline → plan_cache → planner），Act 按命令行序归属计数导致三目标轮转错位：plan_cache 记 17（实为 7）、planner 记 7（实为 122）、pipeline 记 122（实为 17）。多集计数完全一致、8 目标全部 ok / 0 failed——绿结论与 A1 不受影响；正确计数已在本 Review › Evidence 固化，冻结后以本 Review 为准。属验证记录的归属错误，非产品或测试缺陷，不构成 Issue 候选。
- **F-B（属实，非实质偏差两条核对通过）**：两用例插入位置在定义级家族内（ORDER BY/LIMIT 之后、top_level_intersect_except 之前）——Plan Context 未钉死位置，属实；批内输出经 `grep -E '^(Running|test result)'` 通用工具单步管道过滤、判定直读 test result 行——无判定层，属实。
- **F-C（属实，Act Response 其余声明与代码/产物逐一相符）**：F4 两见证用例 SQL 与 Plan Context 探针逐字一致、形态与 :400/:415 同型、助手断言为消息点名 CTE 名 + SQLSTATE 0A000 的真实拒绝见证（非错误原因通过）；产品臂在位（query.rs:1463/:1468 definition-level OFFSET/FETCH，判定 `cte.query.offset`/`cte.query.fetch`）；T12 四处 MATCH 行（README.md:343、README.zh-CN.md:343、SKILL.md:263、SKILL.md:268）三拼写齐全；`recursive CTEs` 计数 0；SKILL.md:260 Read 行拒绝清单与 recursive_query_test 12 枚拒绝用例（含本 Cycle OFFSET/FETCH 两枚）一一对应；文档 diff 5ae0757..HEAD 为 3 文件 5 行、全部计划内；沿用 4 目标 + lib 计数与静态统计一致。

无阻塞 Acceptance 的 finding；无 Acceptance Gaps。

**Evidence**

- diff 与产物核对：`git diff --name-only eac62d2..8e3921b` → 仅测试文件 + 本 Cycle 文件；测试文件 diff 纯插入（+32/-0）；Cycle 文件 diff 仅 Act 区域（`- Status: ` → `reported` + 正文）。
- F-A 定向审计（触发：Act 计数与静态测试函数计数矛盾，按公共规则 › 验证 异常定向审计执行，非重复验证）：`cargo test --test plan_cache_test --test planner_test --test pipeline_test -- --test-threads=1` @ 8e3921b 实跑 → Running 序 pipeline → plan_cache → planner；pipeline_test 17 passed / 0 failed、plan_cache_test 7 passed / 0 failed、planner_test 122 passed / 0 failed。Batch 1 八目标计数多集 {17,26,11,12,6,7,122,17} 与静态计数多集完全一致，全绿成立。
- 其余计数核对（静态 `#[test]`/`#[tokio::test]` 计数 vs Act 记录）：Batch 2 recursive_query 23 / set_operations 21 / sql_differential 15 / subquery 46 / view 19 / window_function 20 逐项一致；沿用目标 recursive_differential 6 / query_memory 16 / cte 14 / explain 10 一致；foreign_key 11（含 cfg(cli) 模块内用例，默认 features 含 cli）一致。
- 沿用覆盖复核（只读 git）：`git diff --name-only ea0c942..eac62d2` → 仅 2 个 change iterations `.md`，无代码/测试改动——001 Act Response @ ea0c942 的 4 目标 + lib 结论覆盖未失效，沿用成立。
- T12 核对（本 Review 独立重跑 grep/diff）：MATCH FULL 四处命中且三拼写齐全；`grep -c 'recursive CTEs' rtsql-docs/SKILL.md` → 0；SKILL.md:260 Read 行含完整递归能力描述与拒绝清单（含 definition-level `ORDER BY`/`LIMIT`/`OFFSET`/`FETCH`）；`git diff 5ae0757..HEAD -- README.md README.zh-CN.md rtsql-docs/SKILL.md` → 3 文件 5 行，正文为两 README FK 清单行 + SKILL.md Read/Schema/Refused 三行，全部计划内。
- 结构自检（本 Review 独立复核）：D1 ↔ plan.rs:113/:1249；D2 ↔ plan_format.rs:85/:442 两臂 + pipeline.rs:959/:1033 `create_executor_from_plan` 调用点；D3 ↔ src/executor/recursive_cte.rs（mod.rs:119 导出）；D4 ↔ query.rs consume_with:1326 / recursive_definition_shape:1389 / build_recursive_cte_definition:1436 / validate_recursive_step:5271（四定义级臂 :1453-:1470）；D5 ↔ fk_match.rs + ast.rs:4 `foreign_key_match_spelling` + pipeline.rs:145-151 `PlanFailure`/`parse_stage`；D6 ↔ 真实入口测试见证 + M19 两批实跑——全部在位。Review Result 链：000 accepted（:157）、001 accepted（:304）、本 Cycle 本 Review 写入 accepted；无 archived 残留。

**Follow-up Decision**

Acceptance A1-A4 全部满足：A1——14 运行目标两批次全绿（多集一致 + F-A 三目标定向审计实跑证实；4 目标 + lib 沿用注明来源、覆盖未变化复核成立）；A2——两枚 F4 见证用例 GREEN（2 passed + 文件 23 passed，Act 真实运行 @ 本提交内容），R6 定义级四形态全部有测试见证；A3——三文档 MATCH 面四处命中、Read 行拒绝清单与测试见证一一对应、Refused 段 recursive CTEs 移除且其余项在位、文档 diff 仅计划内改动；A4——结构自检四项独立复核通过。F-A 为记录性 Minor finding：Act Response 已随本 Review 冻结，正确计数在本 Review › Evidence 固化，修复仅为一行记录改写、不构成新执行依据需求，按公共规则记录 finding 并返回 accepted，不创建修复。Issue 候选：None。

**change 结构自检最终结论（收尾前置条件）**

1. tasks 状态与实际完成一致：T1-T3 → 000-match-rejection、T4-T10 → 001-recursive-query（均 Act reported + Review accepted）、T11/T12 → 本 Cycle（Act reported + 本 Review accepted）——无悬空任务。2. design 与已实现行为一致：D1-D6 ↔ 符号逐项在位（Evidence 列明）。3. Iteration 与 Cycle 文件齐全：三 Iteration 目录各含 000-initial.md。4. Review Result 与流程状态一致：000/001/002 均 accepted，无 archived 语义残留。

**收尾状态**

本 Iteration 完成；Iteration Map 无剩余 Iteration。全部 task（T1-T12）完成；Next Cycle: None；Next Iteration: None。change 已达收尾条件——收尾由调度器派发 docs-maintainer 执行（本 Review 不执行收尾、不合并、不动全局文档）。

**Next Cycle**

None

**Next Iteration**

None
