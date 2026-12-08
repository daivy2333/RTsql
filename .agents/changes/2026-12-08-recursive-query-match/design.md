# Design — 2026-12-08-recursive-query-match

## 背景

两项成果（互不依赖，可分别交付/回退）：

1. **WITH RECURSIVE**（ISS69）：现状是 `consume_with`（`src/parser/planner/query.rs:1326-1330`）对 `with.recursive` 一律 `UnsupportedStatement("WITH RECURSIVE (recursive common table expressions)")`（0A000）。非递归 CTE 通道（MS25）：定义以顶层上下文构建计划、按声明序累积进 `cte_plans: Vec<CteDef>`；`pending_cte_names` 栈拒绝定义期自引用；引用点（FROM 基座 query.rs:507 / JOIN 右臂 query.rs:669 经 `resolve_cte_reference`）克隆定义计划为 `DerivedScanNode`，pipeline 构造期急切物化。sqlparser 0.44 已把 `WITH RECURSIVE` 完整解析进 AST（探针实证：`with.recursive=true`、别名列捕获、体为 SetOperation），拒绝发生在 RTsql 计划层。
2. **FK MATCH 族点名拒绝**（ISS82）：现状是 MATCH 族拼写（FULL/PARTIAL/SIMPLE）在 sqlparser 0.44 解析期以通用 Parse error 拒绝（`Expected ',' or ')' after column definition, found: MATCH`，SQLSTATE 42601 通用解析面），不达 RTsql 的 FK 声明校验矩阵，进不了 0A000 点名通道。目标：与 `SET DEFAULT`（`fk_resolve_action`，ddl_dml.rs:67-72）、`DEFERRABLE` 族（`fk_reject_characteristics`，ddl_dml.rs:88-102）同面——0A000、能力名点名、表不创建。

## 目标与非目标

见 proposal 需求 R1-R11 与 Non-goals 节。

## 调查实证（变更前验证，2026-12-08 实跑）

探针 crate `/tmp/ms67-plan-probe/`（sqlparser =0.44.0，offline，与仓库 Cargo.lock 同版本；一次性调查工具，不入仓库），实际运行结果：

| # | 探针 | 结果 |
|---|---|---|
| P1 | 表级 FK `MATCH FULL`（含列级内联、PARTIAL、SIMPLE、`ON DELETE CASCADE` 前置组合五种拼法） | 全部 `PARSE-ERR: Expected ',' or ')' after column definition, found: MATCH`——与 ISS82 记录一致；三种拼写、两种声明位、动作组合均为同一通用解析失败 |
| P2 | 对照（无 MATCH 的同构 FK） | PARSE-OK，FK 声明成功 |
| P3 | tokenizer 视图 | `MATCH` 词法化为 `Token::Word { value: "MATCH", keyword: Keyword::MATCH }`（0.44 关键字表含 MATCH 但 FK 解析无消费分支——parser/mod.rs:4861-4882 列级、:5110-5140 表级只走 `parse_constraint_characteristics` 即 DEFERRABLE 族）；token 流含 `Token::Whitespace`，token 级扫描必须跳过 |
| P4 | `Parser::with_tokens` 丢弃 `MATCH <kw>` 词对后重解析 | 解析通过但 **MATCH 身份彻底丢失**——sqlparser 0.44 FK AST（`TableConstraint::ForeignKey` / `ColumnOption::ForeignKey`）无任何可承载 MATCH 的槽位；任何「让语句解析通过」的改写必然丢失点名所需信息 |
| P5 | token 扫描判别：`Word(REFERENCES) … Word(MATCH)+Word(FULL|PARTIAL|SIMPLE)` 模式 | FK 声明五种拼法全部命中；`WHERE body MATCH 'full text'`、字符串字面量含 "MATCH FULL"、无 MATCH FK 全部不命中 |
| P6 | `WITH RECURSIVE` 三形态解析 | PARSE-OK；`recursive=true`、别名列捕获、体为 SetOperation（`SELECT 1 UNION ALL SELECT n+1 FROM t WHERE n < 5`） |

## 决定

### D1 递归 CTE 的计划形态：语句级节点 `RecursiveCteNode` + 步进引用标记 `RecurseRefNode`

- `consume_with` 逐定义判定（D4）：递归定义的体是 `SetOperation{op: Union, quantifier}`——左臂为锚点、右臂为递归部分，各自经既有 `build_set_operand`（顶层上下文合成 Query 复用 `build_query`）构建。锚点构建期 `pending_cte_names` 含本名（自引用维持既有拒绝）；递归部分构建期以新栈 `recursive_step_names` 放行：`resolve_cte_reference` 命中步进名时登记列绑定并返回 `PhysicalPlan::RecurseRef(RecurseRefNode{name, columns})` 标记节点（不克隆任何子计划——行集在执行期逐迭代注入）。
- 定义计划本体为 `PhysicalPlan::RecursiveCte(RecursiveCteNode{name, columns, anchor, step, all})`，注册进 `cte_plans`；引用点沿用 `resolve_cte_reference` 的既有形态（克隆定义计划包 `DerivedScanNode`）——消费面（外层 SELECT 列解析、WHERE 下推、JOIN 基座、投影裁剪、plan cache 克隆）零新机制，与非递归 CTE 通道逐字节同型。
- 执行期迭代求值（D3）按 `name` 把步进计划树中的 RecurseRef 原地替换为携带当前增量行集的同一节点（`rows: Option<Arc<Vec<Vec<Value>>>>`，替换纯函数穷举 `PhysicalPlan` 全变体——漏臂会静默空引用，穷举后编译期闭合），再经 `create_executor_from_plan` 构建步进执行器。
- 被替代方案：把引用点直接返回 RecursiveCte 节点（需扩展 pipeline 全部形状函数 + extract_column_indices 的每个消费臂，风险面大于包 DerivedScan 的复用形态；EXPLAIN 里 `DerivedScan → RecursiveCte` 的嵌套渲染可接受）。

### D2 新节点触碰面（MS64 WindowNode 先例同型）

`plan.rs`（两节点定义）→ `plan_format.rs`（describe + render_node 两臂：`RecursiveCte` 显 `RecursiveCte <名> (union=ALL|DISTINCT, columns=[…])` 并下探 anchor/step 两子树；RecurseRef 显 `RecurseRef <名>`）→ planner `get_plan_output_columns`（query.rs:148）→ pipeline `plan_type_slots` / `collect_scan_tables` / `plan_output_names` / `extract_column_indices`（RecursiveCte 臂：Unknown 槽 × columns.len()、下探两子树、列名直出）→ `create_executor_from_plan` 两臂（RecurseRef 有 rows → 逐行产出执行器；RecursiveCte → 新 `RecursiveCteExecutor`，经 `JoinRelatedConfig` 同型先例持有步进计划克隆 + database Arc + snapshot + routed + budget，逐迭代重建步进执行器）。plan cache：RecursiveCte 节点自包含（Clone），缓存语义与非递归 CTE 计划一致，零改动。

### D3 执行语义：锚点 + 逐迭代增量（SQLite 可观察行为对齐，差分可验）

- `UNION ALL`：`queue₀ = anchor 行`；第 k 轮 `delta_k = eval(step, ref := queue_{k-1})`；`delta_k` 空则停；产出序 = 锚点行先、各轮增量按产出序。每轮增量全部入账（工作 + 累计结果）。
- `UNION`：全局去重集 `seen`（锚点行入集），`queue₀` = 锚点行；第 k 轮产出行按 `seen` 过滤，新行入集并入下一队列；队列为空即不动点停止。行序 = 首现序（与 SetOperationExecutor 既有文档化行为同型）。
- 预算：沿用 `SharedBudget`（`row_bytes` 口径）——锚点行、各轮增量行、累计结果行、UNION 去重集分别入账，`charge` 超限即 `QueryMemoryExceeded`（53200）整句失败。无独立预算、无深度限制器（proposal 裁定 2）。
- 递归部分行形状 = RecursiveCte 列序（别名列表或锚点输出名，裁定 3）；锚点/递归部分输出列数与别名数互校（既有计数不符文案同型）。

### D4 `WITH RECURSIVE` 关键字宽容 + 递归定义边界面点名拒绝（proposal R6/R7、裁定 4/6/7）

- 逐定义判定：体为 `SetOperation{op: Union, quantifier: All→all=true | None|Distinct→false}` 且右臂恰一次自引用 → 递归；其余（体为 Select、体为 Union 但无自引用）→ 既有非递归通道逐字节不变（S10）。体顶层运算符非 UNION 族 → 点名拒绝。
- 步进计划构建后的计划树校验（全部 0A000 点名，消息含递归 CTE 名）：聚合/窗口/HAVING/DISTINCT/嵌套集合操作节点出现；自引用数 ≠ 1；RecurseRef 进入子查询容器（SemiJoin/AntiJoin/SubqueryEval/ScalarSubqueryFilter）或派生表子树；定义级 `ORDER BY`/`LIMIT`/`OFFSET`/`FETCH`（AST 判定）。锚点自引用 → 既有 `CTE '…' cannot reference itself`。
- 被替代方案：步进聚合逐迭代实现、定义级 ORDER BY/LIMIT 遍历语义（均为 Non-goal）、RecurseRef 放行进子查询（SQLite 同拒，差分面不可收敛）。

### D5 FK MATCH 点名拒绝：解析入口「先解析、失败后扫描」，不做 token 级改写

- 实证（P4）：sqlparser 0.44 FK AST 无 MATCH 槽位，任何让语句解析通过的 token 改写必然丢失 MATCH 身份——planner 端 FK 矩阵无法产出含 MATCH 的点名报错。**改写方案不可行，不实施**；sqlparser 不升级、不定制（Split signal 规避）。
- 落点：新模块 `src/parser/fk_match.rs` 提供扫描函数（tokenizer 输出上跳过 Whitespace，匹配 `Word(REFERENCES) … Word(MATCH) + Word(FULL|PARTIAL|SIMPLE)`，P5 实证判别精确）；`parse_sql`（src/parser/ast.rs:7）在 **sqlparser 解析失败时**运行扫描——命中则返回 `PlanError::UnsupportedConstraint("FOREIGN KEY MATCH FULL"|"FOREIGN KEY MATCH PARTIAL"|"FOREIGN KEY MATCH SIMPLE")`（0A000 点名拼写，`fk_resolve_action`/`fk_reject_characteristics` 同通道），未命中原样透出通用 Parse error。
- **SQLSTATE 通道前置事实（代码核实）**：`parse_stage`（pipeline.rs:151-161）把解析失败压平为 `String`，SQLSTATE 在各漏斗点硬编码 `PARSE_SQLSTATE = "42601"`（pipeline.rs:1608/2092/2190/2360 等五处 + cli/mod.rs:1401 传 `None`）——`UnsupportedConstraint` 从 `parse_sql` 直接返回会丢失 0A000。因此本决定含通道类型化：`parse_stage` 改返回 `Result<Vec<Statement>, PlanFailure>`（`From<PlanError>` 已按 `e.sqlstate()` 携带分类），漏斗点改用 `f.message`/`f.sqlstate`。字节级等价核对：真解析错误 `PlanFailure.message = "Parse error: <sqlparser 文本>"` 与现漏斗拼装逐字节一致；`Empty SQL` 以 `PlanFailure{message: "Parse error: Empty SQL", sqlstate: 42601}` 承载；CLI one-shot 漏斗（cli/mod.rs:1401，今日恒 `None`）对 42601 类保持 `None`、其余分类传 `Some`——真解析错误零回归，能力点名带分类。
- 「先解析、失败后扫描」保证：解析成功语句逐字节不变（R10 零回归面）；扫描只把「无论如何都失败」的语句的报错通道从 42601 通用解析改名为 0A000 点名能力。视图定义重解析共用 `parse_sql`：可存视图文本必为解析成功的 SELECT（不可能含 FK MATCH 形态），行为零变化。
- 被替代方案：(a) planner FK 矩阵内拒绝——不可达（语句到不了 planner）；(b) token 改写为 DEFERRABLE 族让既有 characteristics 拒绝面接住——报错点名 characteristics 不点名 MATCH，违反点名要求；(c) 无条件预扫描拒绝——引入「解析本可通过却拒绝」的假阳性面，被「先解析后扫描」排除。

### D6 验证设计（逐 scenario 最简直接判定）

- 递归查询全部 scenario 经真实入口：lib `Database::execute_sql` → `to_response`（window/cte 测试既有形态）；差分对真实 rusqlite 内存库行集（归一化后比较，`sql_differential_test.rs` 归一化思路、独立新文件不并入库——该库绑定固定种子数据集与白名单结构）；预算 scenario 经 `set_query_memory_limit` 配置后观察 53200 错误响应；EXPLAIN 断言渲染文本确定性。MATCH 经 `execute_sql` 断言错误消息 + SQLSTATE + 表未创建（拒绝后同名建表成功）。无身份证明机制、无判定层；所有测试串行 `--test-threads=1`（M19）。

## 风险

- 迭代求值在步进计划上逐轮重建执行器：树克隆每轮一次（静态小树，行集走 Arc），成本与既有派生表急切物化同量级；差分与预算测试覆盖正确性。
- 替换函数漏臂 → 静默空引用（错误结果）：穷举 match + 计划树校验（RecurseRef 恰 1 个）互为防线；差分测试覆盖 Filter/Projection/NLJ/下推形态。
- MATCH 扫描模式误命中：P5 判别 + 「先解析后扫描」双保险——解析成功的语句永不扫描。
- sqlparser 升级风险（MATCH 可能进入上游解析分支）：届时扫描自然不触发（解析已成功），点名面由上游行为接手——与 ISS82 未确认项「后继版本是否增加 MATCH 分支」的处置一致。

## 回滚

两交付互不依赖：Iteration 000（MATCH）回滚 = 还原 `parse_sql` 接线 + 删模块 + 文档行；Iteration 001（递归）回滚 = 还原 `consume_with` 拒绝臂 + 删新节点/执行器/测试。无持久化面、无目录变更、无数据迁移——回滚零残留。收口 Iteration 002 只含验证，无独立回滚面。

## 实现顺序与依赖原因

Iteration 000（MATCH）先行：改动面小（解析入口 + 文档），独立可交付，先收一个稳定成果；Iteration 001（递归）随后：planner → 节点/形状函数/EXPLAIN → 执行器/pipeline 臂 → 测试与差分，按依赖序；Iteration 002 收口：受影响回归集（默认档）全绿 + 文档一致性终审。000 与 001 无代码依赖（000 动 `src/parser/ast.rs`+新模块，001 动 `src/parser/planner/query.rs`+executor——`parse_sql` 与 `consume_with` 无调用边交叉）。
