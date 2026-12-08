# Iteration 001 / Cycle 000: WITH RECURSIVE 递归查询端到端

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T4, T5, T6, T7, T8, T9, T10（本 Iteration 全部任务）
- Inherited scope: MS67 Scope 交付一（WITH RECURSIVE 端到端、UNION/UNION ALL、不动点停止、成环确定结果、预算约束、EXPLAIN 递归算子、五通道消费、差分一致、边界面点名拒绝、关键字宽容）；proposal 需求阶段裁定 1-7 与附加裁定为已批准决策，本 Cycle 照此执行不重开裁定；design D1-D4/D6 的实现事实与方案已并入本文 Investigation Facts 与 Task Definitions（Act 无需回读 design）。
- Excluded scope: 相互递归（多定义互相引用成环）；子查询内/嵌套定义内 `WITH`（含 `WITH RECURSIVE`，S8 维持既有拒绝）；SQLite `ORDER BY`/`LIMIT` 遍历顺序控制语义；步进聚合/窗口/HAVING/DISTINCT 语义（全部 Non-goal）；sqlparser 升级/fork；FK MATCH 面（Iteration 000 已完成）；受影响回归集收尾与文档一致性终审（Iteration 002 T11/T12）。

**Objective**

`WITH RECURSIVE <名> [(列别名)] AS (<锚点> UNION [ALL] <递归部分>) <外层查询>` 端到端可用：UNION 形态不动点停止（全局去重集、首现序）、UNION ALL 按迭代增量产出、成环输入有确定结果（UNION）或按既有查询内存预算超限失败 53200（UNION ALL）、递归边界面计划期点名拒绝（0A000）、`EXPLAIN` 输出递归算子、五通道（派生表/JOIN 基座/CTAS/INSERT SELECT/真子查询/多定义）消费结果一致，行集与 rusqlite 内存库差分一致；`tests/cte_test.rs` 回归基线按 R7 更新，其余既有测试零回归。

**Investigation Facts**

- Starting point: worktree `/home/daivy/projects/RTsql-changes/2026-12-08-recursive-query-match`，分支 `changes/2026-12-08-recursive-query-match` @ a412e36，工作区干净（本文所有行号按此 revision 实读核实，2026-12-08）。变更前行为：`WITH RECURSIVE` 任何形态在 `consume_with`（`src/parser/planner/query.rs:1326-1330`）被 `PlanError::UnsupportedStatement("WITH RECURSIVE (recursive common table expressions)")` 拒绝（Display `"Unsupported statement type: …"`、SQLSTATE 0A000——error.rs:87-89/:163）；测试见证 `tests/cte_test.rs:237-250` `recursive_keyword_rejected` 断言两条语句拒绝——按 R7/S13 在 T7 重写。非递归 WITH 通道（MS25）全量可用且本 Iteration 保持逐字节不变。
- Current-State Evidence（Plan 于 a412e36 实读；沿用 Iteration 000 结论已注明来源）:
  - **沿自 Iteration 000（来源：000 Cycle Act Response/Plan Review accepted，覆盖未变化）**：`parse_stage` 已返回 `Result<Vec<Statement>, PlanFailure>`（pipeline.rs:150）；`PlanError → PlanFailure` 经 `From` 按 `e.sqlstate()` 携带分类（error.rs:159-179，000 之前已存在）——001 的新计划失败到达全部漏斗无需再改漏斗；`QueryMemoryExceeded → Some("53200")` 分类在 pipeline.rs:2312（000 之前已存在，000 验证未覆盖该面亦未触碰）。
  - **错误通道（对 tasks.md T4 的关键补全，error.rs 实证）**：`UnsupportedStatement(String)` → Display `"Unsupported statement type: {name}"`（error.rs:87-89）、sqlstate `"0A000"`（:163）——本 Iteration 全部新点名拒绝的唯一合法通道；`InvalidQuery(msg)` → Display `"Invalid query: {msg}"`（:90）、sqlstate 落 `_ => "58000"` 兜底（:176）。S6/S7 要求 0A000，故步进校验/形态拒绝必须走 `UnsupportedStatement`；锚点自引用（`resolve_cte_reference` :1384-1389，InvalidQuery `"CTE '…' cannot reference itself"` 58000）与别名计数不符（:1355-1362 同通道）按 R6「维持既有拒绝」不动。
  - **consume_with**（query.rs:1320-1372）：:1321-1325 子查询内 WITH 拒绝（`"WITH inside a subquery is not supported"`，S8 不变）；:1326-1330 `with.recursive` 一律拒绝（本 Iteration 移除、改逐定义判定）；:1332-1336 嵌套定义内 WITH 拒绝（不变）；:1337 名字小写归一；:1338-1342 `pending_cte_names` push/build/pop 严格配对；:1347 `derived_output_columns` 取列名；:1348-1363 别名列表计数校验与覆盖（`"CTE '{}' declares {} column aliases but its query produces {} columns"`）；:1365-1369 `cte_plans.push(CteDef{name, columns, plan})`。
  - **resolve_cte_reference**（query.rs:1378-1421）：pending 命中 → 自引用拒绝；`cte_plans` 命中 → 克隆定义计划包 `DerivedScanNode{subquery, alias=effective, columns, projection: Vec::new()}`（:1412-1420）+ `register_table`（:1409）+ `register_binding_scope(effective, columns, None, None)`（:1411，类型/可空 = None——裁定 3 未知类型通道同型）。调用点：FROM 基座 query.rs:507、JOIN 右臂 query.rs:669-670（均置于 `validate_table` 之前，CTE 名遮蔽同名基表）。
  - **构建入口**：`build_query` 的 WITH 消费点 query.rs:1501-1503（body 分派之前）；CTAS `ddl_dml.rs:2069→2074`、INSERT SELECT `ddl_dml.rs:527→535`、子查询 `subquery.rs:53/:136/:234` 与 `query.rs:569`、EXPLAIN `planner/mod.rs:650→672` 全部经 `build_query`——语句级 `cte_plans` 对 S4 全通道结构可见。
  - **build_set_operand**（query.rs:1276-1310）：`Select` 分支合成零 ORDER BY/LIMIT 的 `Query`（:1281-1290）复用 `build_query`——D1 锚点/递归部分构建同型复用点。**量化词映射先例**（query.rs:1223-1233）：`(Union, All)→(Union, true)`、`(Union, None|Distinct)→(Union, false)`、`(Intersect|Except, All)` 与 ByName 族（:1243-1250）点名拒绝；集合分支列数校验 :1257-1263；`SetOperationNode{left, right, op, all, columns=左列名}` 构造 :1265-1271。
  - **PlanBuilder**（planner/mod.rs）：`cte_plans` :245、`pending_cte_names` :248、`building_subquery` :226、`building_from_derived` :231；`new()` :318-349——新字段 `recursive_step_names: Vec<String>` 须在此初始化。`CteDef{name, columns, plan}`（mod.rs:306-314，derive Clone）。
  - **PhysicalPlan**（executor/plan.rs:24-125，40 变体，derive(Debug, Clone)）；`DerivedScanNode`（plan.rs:1153-1165）；`SetOperationNode`（:1220-1231）；`WindowNode`（:1021-1029，MS64 「output_columns 字段直出」先例）。新节点 `RecursiveCteNode`/`RecurseRefNode` 加入枚举后，下列穷举 match 编译强制补臂：`get_plan_output_columns`（query.rs:148-292，无 wildcard 尾）、`plan_format.rs::render_node`（:27-105）与 `describe`（:108-438，模块文档 :8-10 明示编译强制承诺）、`plan_type_slots`（pipeline.rs:2693-2807，无 wildcard 尾）。
  - **非穷举形状函数（wildcard 尾——臂为防御/同型，非编译强制；对 tasks.md T5 表述的精确化）**：`collect_scan_tables`（pipeline.rs:2857-2900，`_ => {}` :2898；且不下探 DerivedScan 子树）、`plan_output_names`（:4292-4360，`_ => None` :4358；DerivedScan 臂 :4304 列名直出）、`extract_column_indices`（:4429-4653，`_ => Err(ExecutionError)` :4652；DerivedScan 臂 :4599 `(indices, String::new())`）。外层查询路径上 RecursiveCte 节点恒处 `DerivedScan.subquery` 之下（resolve_cte_reference 包裹形态），这三者在既有消费路径不会直达 RecursiveCte——新增臂为直接形态的防御/同型。
  - **plan_format 渲染先例**：SetOperation :424-433（`SetOperation [UNION ALL] (columns=[…])`）；EXPLAIN 执行面 pipeline.rs:4189-4196 只渲染不构造内层执行器（`Explain` 臂）——递归计划零执行副作用。
  - **执行器范式**：`Executor` trait（executor_trait.rs：`async fn next() -> Result<Option<ExecResult>>`）；构造范式 `new(...)` + `with_budget(SharedBudget)`（unlimited 默认）：SetOperationExecutor（set_operation.rs:43-66）、DistinctExecutor（distinct.rs:32-45）。**UNION 去重与入账同型先例**（set_operation.rs）：drain 逐行 `charge(row_bytes)`（:69-85）；`UNION` 去重 `HashSet<Vec<Value>>`（NULL==NULL、首现序文档化 :12-16）、重复行 `release`（:102-113）。**逐迭代重建执行器同型先例**：SubqueryEvalExecutor（subquery_eval.rs:27-51 持 `database: Arc<Database>`、`snapshot: Option<Snapshot>`、`routed_tables: Arc<RoutedTables>`、步进计划、`budget: SharedBudget`；:123/:203 调 `crate::pipeline::create_executor_from_plan` 重建）；anti_join.rs:305 同。pipeline 内 `Arc<Database>` 获取 = `Arc::new(database.clone())`（pipeline.rs:670 等多处）；`JoinRelatedConfig`（join_related_config.rs:11-33）持 `right_plan + database: Option<Arc<Database>>` 同型。
  - **create_executor_from_plan**（pipeline.rs:3362-4203）：签名 `(plan: PhysicalPlan, database: &Database, tx_id: Option<u64>, snapshot: Option<Snapshot>, routed: &RoutedTables, budget: &SharedBudget) -> CreateExecutorFuture`（Box::pin async move；budget Arc 克隆 :3370-3371）。DerivedScan 臂 :4087-4120——子执行器构造后逐行 `charge` 物化、完成 `release(charged)`、交 `DerivedScanExecutor::new(rows, projection)`：RecursiveCte 节点作为其 subquery 时被整体 drain（急切物化，与非递归 CTE 消费形态一致）；SetOperation 臂 :4157-4182（两臂递归构造 + with_budget）；Distinct :4138-4155；Window :3723-3751。
  - **预算**（executor/query_budget.rs）：`QueryBudget{limit, used}`；`charge` :100-110（`limit==0 || bytes==0` 短路零开销；超限回退本次入账返回 `StorageError::QueryMemoryExceeded`）；`release` :113-118；`SharedBudget = Arc<QueryBudget>` :122；`unlimited_budget` :125；`row_bytes` :31（非字符串/DECIMAL 16B、字符串与 BLOB 16+len）。语句级实例三点构造：pipeline.rs:659/:1750/:2433（`Arc::new(QueryBudget::new(database.query_memory_limit()))`）——同一实例穿透 create_executor_from_plan 到执行器；`set_query_memory_limit`（database.rs:1355，pub）；53200 断言先例 database.rs:2297。
  - **测试范式**：cte_test.rs——`#![cfg(all(feature = "network", feature = "cli"))]`、`Database::open` + `execute_sql` + `to_response`（network::protocol）真实入口、helpers `exec_ok`/`query_rows`/`error_msg`（:24-46）、独立 TempDir/`db_path`；`recursive_keyword_rejected` :237-250 为唯一 RECURSIVE 面（重写对象）。query_memory_test.rs——`#![cfg(feature = "cli")]`、lib 面 `SqlOutcome::Rows`（rows_of :19-25）、`VALUE_BYTES=16` const :14、CLI 子进程 helper（:43-77，`RTSQL_QUERY_MEMORY_BYTES` env）。sql_differential_test.rs——rusqlite `Connection`、`norm_rt`/`norm_sq`/`normalize`（:100-122，行集稳定排序消除无 ORDER BY 行序差）、`KNOWN_DIVERGENCES` 四元组白名单 + 结构自检（:193-209）——T8 独立新文件不并入该库（该库绑定固定种子数据集与白名单结构，design D6）。explain_test.rs——EXPLAIN 行 `lines.iter().any(|l| l.contains(…))` 断言形态（:94/:127）。rusqlite = "0.31" 已在 [dev-dependencies]（Cargo.toml:28）。
  - **文档现状**（T10 锚点，a412e36 实读）：`rtsql-docs/SKILL.md` 能力表 Read 行（:260 一带）含 "non-recursive `WITH` (CTE)"；Refused 段（:268 一带）行首 "recursive CTEs" 领起（Iteration 000 已在该段 FK 部分补 MATCH 拼写，其余未动）；README.md/README.zh-CN.md 无 recursive 字样（grep 实证——T10 不动两 README）。
- Code and Critical Path: 数据流 `SQL 文本 → parse_sql（ast.rs；000 的 MATCH 扫描只在解析失败臂，查询路径不变）→ plan_stage/build_plan（mod.rs:550）→ build_query（WITH 消费 :1501）→ consume_with 逐定义判定 → 递归定义装配（锚点构建 → 步进构建[recursive_step_names 放行 RecurseRef] → 步进计划树校验 → RecursiveCte 注册进 cte_plans）→ FROM/JOIN 钩子 resolve_cte_reference 克隆 DerivedScan(RecursiveCte) → plan cache（节点自包含 Clone，执行期行集不入计划树——缓存克隆安全，与非递归 CTE 同语义）→ create_executor_from_plan（DerivedScan 臂急切物化 → RecursiveCte 臂构造 RecursiveCteExecutor → drain）→ 行集 → to_response。执行期迭代：每轮 k 把步进计划树中 RecurseRef 原地替换为携 `queue_{k-1}` 行集的同节点（纯函数穷举 PhysicalPlan 全变体，漏臂编译期闭合）→ `create_executor_from_plan` 重建步进执行器 → drain 增量 → `all` 分派（ALL：queue=delta，空则停；DISTINCT：全局 seen 过滤、新行入集入队，空队停）。产出序 = 锚点行先、各轮增量按产出序；UNION 行序 = 首现序。改动面全集：planner/mod.rs（字段）、planner/query.rs（consume_with/resolve_cte_reference/get_plan_output_columns）、executor/plan.rs（两节点+两变体）、executor/plan_format.rs（两臂）、executor/recursive_cte.rs（新）、executor/mod.rs（导出）、pipeline.rs（create_executor_from_plan 两臂 + 四形状函数臂）、tests/recursive_query_test.rs（新）、tests/recursive_differential_test.rs（新）、tests/query_memory_test.rs（增补）、tests/cte_test.rs（R3-S1 重写）、rtsql-docs/SKILL.md（两处）。

**Implementation Guidance**

- 编译闭合链决定任务序：T4 落地 plan.rs 两变体即触发 `get_plan_output_columns`/`plan_format`/`plan_type_slots` 穷尽臂缺失——穷举编译强制臂可在 T4 内连带补齐（T5 的行为锁定与 wildcard 面独立验证）；T6 依赖 T4 节点；T7/T8/T9 依赖 T6；T10 最后（拒绝面稳定后如实描述）。TDD 时序：每任务的 First test 先行 RED，对应实现任务落地后 GREEN。
- 判定机制（D1/D4 语义，接口级）：递归候选判定 = 右臂 AST 表位扫描（右臂 FROM/JOIN 表位出现本名 ≥1 次 → 递归路径；0 次 → 整定义走既有非递归通道逐字节，S10）；计数（≠1）与位置（子查询容器/派生表子树）enforcement = 步进计划构建后的计划树校验。定义级 ORDER BY/LIMIT/OFFSET/FETCH 与体顶层运算符非 UNION 族 = 构建前 AST 判定（`cte.query` 的 `order_by`/`limit`/`offset`/`fetch` 字段直查——`Query` 字段形态见 query.rs:1281-1290 合成形）。多违规并存时任一点名拒绝先触发即可，不锁定优先序。
- 消息形态：新拒绝消息须点名递归 CTE 名与拒绝原因（聚合/HAVING/DISTINCT/窗口/集合操作/自引用数量/自引用位置/ORDER BY/LIMIT/OFFSET/FETCH/顶层运算符）；具体文案由 Act 在 `UnsupportedStatement` 载荷内定（变量命名与文案细节非实质）。
- 步进/锚点输出宽度与声明列数（别名列表或锚点列数）不符 → 既有计数不符通道（InvalidQuery 同型文案，S11 既有拒绝语义），不在 R6 的 0A000 边界面内。

**Task Definitions**

### T4: planner 递归定义消费、步进标记与边界面点名拒绝

- Requirement/Scenario: R1（S1/S11/S12 计划面）、R2、R6（S6/S7/S8 计划面）、R7（S10 判定面）
- Depends on: None
- Targets: `src/executor/plan.rs`（`RecursiveCteNode{name, columns, anchor, step, all}` 与 `RecurseRefNode{name, columns, rows: Option<Arc<Vec<Vec<Value>>>>}` 新节点 + 枚举两变体，derive(Debug, Clone)）、`src/parser/planner/mod.rs`（PlanBuilder 字段 `recursive_step_names: Vec<String>` + `new()` 初始化）、`src/parser/planner/query.rs::consume_with`、`::resolve_cte_reference`、`::get_plan_output_columns`（穷举臂）
- Current behavior: `with.recursive` 任何形态 `UnsupportedStatement("WITH RECURSIVE (recursive common table expressions)")`（query.rs:1326-1330）；非递归 WITH 通道全量可用
- Required behavior:
  1. 移除 :1326-1330 一律拒绝，改逐定义判定；判定臂外的既有非递归语句行为逐字节不变。
  2. 逐定义判定：体 `SetExpr::SetOperation{op: Union, quantifier ∈ {None, Distinct, All}}` 且右臂 AST 表位含本名 → 递归路径（`all = quantifier == All`）；体为 `SetExpr::Select`，或体为 Union 但右臂零自引用 → 既有非递归通道逐字节（S10）；体为 `SetOperation{op: Intersect|Except}` 或 quantifier ByName 族 → `UnsupportedStatement` 点名拒绝（0A000，消息含 CTE 名）。
  3. 锚点构建：`pending_cte_names` 含本名（自引用 → 既有 `InvalidQuery` 消息/分类不变）；`build_set_operand` 同型合成构建。
  4. 递归部分构建：`recursive_step_names` 含本名；`resolve_cte_reference` 在 pending 检查之后、`cte_plans` 查找之前加步进名臂——命中步进名 → `register_table`/`register_binding_scope` 同型登记（列名 = 声明列）→ 返回 `PhysicalPlan::RecurseRef(RecurseRefNode{name, columns, rows: None})`（不克隆任何子计划）；构建后 pop（push/pop 严格配对）。锚点自引用不受此臂影响（锚点构建期 `recursive_step_names` 为空）。
  5. 定义级 AST 拒绝（递归定义构建前）：`cte.query.order_by` 非空 / `limit.is_some()` / `offset.is_some()` / `fetch.is_some()` → `UnsupportedStatement`（0A000，消息含 CTE 名）。
  6. 步进计划树校验（构建后，全部 `UnsupportedStatement` 0A000、消息含 CTE 名）：`Aggregate`/`Window`/`Having`/`Distinct`/`SetOperation` 节点出现于步进子树；RecurseRef 计数 ≠ 1；RecurseRef 位于 SemiJoin/AntiJoin/SubqueryEval/ScalarSubqueryFilter/DerivedScan 子树内。
  7. 宽度互校：锚点输出列数或步进输出列数 ≠ 声明列数 → 既有计数不符通道（InvalidQuery 同型文案）。
  8. 列别名列表沿用 :1348-1363 既有校验与覆盖；无别名 → 列名取锚点输出名。
  9. 注册：`cte_plans.push(CteDef{name, columns, plan: PhysicalPlan::RecursiveCte(…)})`；引用点克隆/包 DerivedScan 沿用 :1390-1420 既有形态零改动。
- Preserve: 非递归 WITH 全通道逐字节不变（cte_test.rs 其余用例零修改全绿）；子查询内 WITH 拒绝（:1321-1325）与嵌套定义内 WITH 拒绝（:1332-1336）不变；锚点自引用消息/分类不变；别名计数不符文案/通道不变；`build_query`/`build_set_operand`/`build_set_operation_node` 既有装配零改动
- Forbidden: 不改 sqlparser 依赖与版本；不实现步进聚合/窗口/HAVING/DISTINCT 语义、定义级 ORDER BY/LIMIT 遍历语义、相互递归、子查询内 WITH（全部 Non-goal）；不在锚点构建期放行自引用；不改 FK MATCH 面（Iteration 000 产物）
- First test: `tests/recursive_query_test.rs` 新建 `linear_chain_union_all_matches_sqlite`（S1/R1）：建 `edges(src INT, dst INT)` 插链 1→2→3，`WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT dst FROM edges JOIN walk ON src = walk.n) SELECT n FROM walk` 断言 `rows == [[1],[2],[3]]`——现代码报 `Unsupported statement type: WITH RECURSIVE …` → RED。命令：`cargo test --test recursive_query_test -- --test-threads=1 linear_chain`（M19 串行；文件头 cfg/helper 形态沿 cte_test.rs）
- GREEN condition: 同命令通过；`recursive_part_rejections_*` 拒绝矩阵与 `recursive_keyword_permissive_nonrecursive_content`（T7 文件随任务增长）全绿
- Verification: `cargo test --test recursive_query_test --test cte_test -- --test-threads=1`；失败含义：判定臂放行/拒绝错位或非递归通道回归
- Stop when: sqlparser 0.44 AST 无法承载某判定形态或递归体形态超出已列枚举（体/量化词形态与 D1 假设不符）→ 返回 Plan；步进引用计数/位置无法在计划树上可靠判定 → 返回 Plan

### T5: 形状函数与 EXPLAIN 渲染臂

- Requirement/Scenario: R4（S5）、R1（外层列名/类型槽面）
- Depends on: T4（变体存在；穷举编译强制臂可与 T4 同编译闭合，行为验证随本任务收口）
- Targets: `src/executor/plan_format.rs::describe`/`::render_node`；`src/parser/planner/query.rs::get_plan_output_columns`；`src/pipeline.rs::plan_type_slots`/`::collect_scan_tables`/`::plan_output_names`/`::extract_column_indices`
- Current behavior: 变体不存在（T4 落地后编译强制面缺失；三形状函数 wildcard 尾不编译报错）
- Required behavior: `describe`：`RecursiveCte <名> (union=ALL|DISTINCT, columns=[…])` 确定性直出、`RecurseRef <名>`；`render_node`：RecursiveCte 下探 anchor、step 两子树（先 anchor 后 step），RecurseRef 无子树；`get_plan_output_columns`：两变体 → `node.columns`；`plan_type_slots`：两变体 → `vec![TypeSlot::Unknown; columns.len()]`（裁定 3）；`collect_scan_tables`：RecursiveCte 下探两子树、RecurseRef 叶；`plan_output_names`：两变体 → `Some(columns)`；`extract_column_indices`：两变体 → 列名→索引映射 + 空表名（DerivedScan 臂 :4599 同型）
- Preserve: 既有变体渲染/形状逐字节不变（explain_test.rs、cte_test.rs 既有用例全绿）
- Forbidden: 不改既有臂文本；不新增 EXPLAIN 判定层
- First test: `explain_shows_recursive_operator`（T7 文件，S5/R4）：S1 查询包 `EXPLAIN` → 断言输出行含 `RecursiveCte` 且执行零副作用（现代码 RED——语句被拒）
- GREEN condition: 同用例通过；EXPLAIN 同计划两连渲染输出一致（确定性）
- Verification: `cargo test --test explain_test --test recursive_query_test -- --test-threads=1`；失败含义：渲染臂文本漂移或形状函数臂错位
- Stop when: 渲染需要超出节点字段直出的信息 → 返回 Plan

### T6: RecursiveCteExecutor 与 create_executor_from_plan 两臂

- Requirement/Scenario: R1（S1/S12 执行面）、R2（S3）、R3（S9 承载面）、R5（通道执行承载）
- Depends on: T4, T5
- Targets: `src/executor/recursive_cte.rs`（新建 `RecursiveCteExecutor` + RecurseRef 替换纯函数）、`src/executor/mod.rs`（`pub mod recursive_cte;` + `pub use`，:64-83 既有导出形态）、`src/pipeline.rs::create_executor_from_plan`（RecurseRef/RecursiveCte 两臂）
- Current behavior: 变体不可执行（create_executor_from_plan match 穷尽，两臂缺失不编译）
- Required behavior:
  1. RecurseRef 臂：`node.rows` 为 `Some` → 逐行产出执行器（`DerivedScanExecutor::new(rows, Vec::new())` 同型——步进行形状 = RecursiveCte 列序，无二次投影）；`None` → `StorageError::Internal` 防御臂（计划期 RecurseRef 恒 None，行集只由执行器替换注入）。
  2. RecursiveCte 臂：构造 `RecursiveCteExecutor`——持步进计划克隆、`name`、`columns`、`all`、`database: Arc<Database>`（`Arc::new(database.clone())`）、`snapshot`、`routed: Arc::new(routed.clone())`、`budget`；经既有 DerivedScan 包裹被急切 drain（:4087-4120 消费形态不变）。
  3. 替换纯函数：穷举 `PhysicalPlan` 全变体（match 编译闭合），把步进树中本名 RecurseRef 原地替换为 `rows: Some(Arc<queue>)` 的同节点；无 RecurseRef 子树原样返回。
  4. 迭代求值（D3）：锚点执行一次并入账/产出；UNION ALL——`delta_k = eval(step, ref := queue_{k-1})`，空则停，产出序 = 锚点先、增量按轮产出序；UNION——全局去重集 `seen`（锚点行入集），产出行按 seen 过滤，新行入集并入队，空队即不动点停止，行序 = 首现序（SetOperationExecutor 文档化行为同型）。空锚点 → 0 行、零次迭代（S12）。
  5. 预算入账（D3/R3）：锚点行、各轮增量行、累计结果行、UNION 去重集行分别 `budget.charge(row_bytes)`；超限 → `StorageError::QueryMemoryExceeded`（53200 经 pipeline.rs:2312）整句失败零副作用。
  6. 每轮步进执行器经 `crate::pipeline::create_executor_from_plan(替换后步进计划, &database, None/tx, snapshot.clone(), &routed, &budget)` 重建（subquery_eval.rs:123/:203 同型；M13：async 路径不持 `std::sync::Mutex` 跨 `.await`、闭包内无 `.await`）。
- Preserve: budget 为语句级同一 SharedBudget（pipeline 三构造点注入原样穿透）；`limit=0` 默认零开销（charge 短路 query_budget.rs:101-103）；既有算子入账面零改动；DerivedScan 急切物化语义不变；plan cache 克隆安全（节点自包含，行集不入计划树）
- Forbidden: 不新增独立预算/深度限制器/循环检测器（proposal 裁定 1/2）；不改 SharedBudget/row_bytes 口径；不在执行器内缓存跨语句状态
- First test: `union_cycle_terminates_with_dedup`（T7 文件，S3/R2）：成环输入 1→2→3→1 UNION 形态 → 断言收敛且行集 `[[1],[2],[3]]` 首现序（现代码 RED——语句被拒）
- GREEN condition: 同用例通过；S1/S4/S12 通道用例（T7 文件）全绿
- Verification: `cargo test --test recursive_query_test -- --test-threads=1`；失败含义：迭代语义/停止条件/预算臂错位
- Stop when: 逐迭代重建与 M13 冲突、budget 穿透无法到达执行器、或替换函数出现无法穷举表达的结构 → 返回 Plan

### T7: 递归端到端测试与既有回归改写

- Requirement/Scenario: R1（S1/S2/S11/S12）、R2（S3）、R4（S5）、R5（S4）、R6（S6/S7/S8）、R7（S10/S13）
- Depends on: T4, T5, T6（实现完成后 GREEN；先行测试按各任务 First test 时序提前）
- Targets: `tests/recursive_query_test.rs`（新建）；`tests/cte_test.rs::recursive_keyword_rejected`（:237-250 重写）
- Current behavior: recursive_query_test.rs 不存在；cte_test.rs :237-250 断言两条 `WITH RECURSIVE` 语句拒绝（消息含 "RECURSIVE"）
- Required behavior:
  - `linear_chain_union_all_matches_sqlite`（S1，T4 先行）、`union_cycle_terminates_with_dedup`（S3，T6 先行）、`explain_shows_recursive_operator`（S5，T5 行为锁定，另断言 EXPLAIN 后零副作用）。
  - `graph_traversal_join_base`（S2）：锚点 + 递归部分引用基表与 CTE 各一（小图遍历），行集按手算期望断言；与 SQLite 的一致性由 T8 差分承担。
  - `channels_derived_join_ctas_insert_select_subquery`（S4）：同一递归 CTE 经派生表包裹 / JOIN 基座 / CTAS 物化 / INSERT SELECT / IN 子查询 / 多定义嵌入消费，各通道行集与直接消费一致。
  - 拒绝矩阵 `recursive_part_rejections_*`（S6/S7）：聚合 / HAVING / DISTINCT / 窗口 / 嵌套集合操作 / 自引用零次 / 自引用多次 / 自引用入子查询或派生表 / 定义级 ORDER BY / 定义级 LIMIT / 体顶层 INTERSECT·EXCEPT——各断言消息含递归 CTE 名 + SQLSTATE 0A000；锚点自引用条目断言既有 InvalidQuery 消息（`cannot reference itself`）。
  - `with_inside_subquery_still_rejected`（S8）：子查询内 `WITH` / `WITH RECURSIVE` 维持 `"WITH inside a subquery is not supported"`。
  - `recursive_keyword_permissive_nonrecursive_content`（S10）：`WITH RECURSIVE t AS (SELECT 1)` 成功；`WITH RECURSIVE` 多定义全非递归成功。
  - `column_alias_list_and_defaults`（S11）：别名列表生效（输出列名取别名）；别名数 ≠ 定义列数 → 既有计数不符点名拒绝。
  - `empty_anchor_zero_rows`（S12）：锚点 0 行 → 结果 0 行。
  - cte_test.rs 重写（S13）：`recursive_keyword_rejected` 两条语句改为成功断言（R7）；该文件其余用例逐字节不动（零回归见证）。
- Preserve: cte_test.rs 其余用例逐字节不动；全部用例独立 TempDir、串行 `--test-threads=1`；断言只锚定用户可见行集/错误消息/SQLSTATE/EXPLAIN 文本
- Forbidden: 不新增测试框架/夹具；不采样内部状态
- First test: 各用例在对应实现任务落地前 RED（语句被拒），落地后 GREEN——时序按 T4/T5/T6 的 First test 字段
- GREEN condition: recursive_query_test.rs 全绿 + cte_test.rs 全绿
- Verification: `cargo test --test recursive_query_test --test cte_test -- --test-threads=1`；失败含义：对应 scenario 语义偏离
- Stop when: 某 scenario 判定需要差分套件而 T8 未就位 → 并入 T8 执行，不阻塞本文件自足用例

### T8: SQLite 差分套件

- Requirement/Scenario: R8
- Depends on: T6
- Targets: `tests/recursive_differential_test.rs`（新建）
- Current behavior: 文件不存在；既有差分网 sql_differential_test.rs 绑定固定种子数据集与白名单结构、不含递归查询
- Required behavior: 独立差分文件——RTsql（lib 真实入口 `execute_sql` → `to_response` 行集）与 rusqlite `Connection`（内存库）对同一语句行集比较；覆盖：链式遍历、树形遍历、成环 UNION 收敛、多定义、通道包裹（派生表/JOIN/子查询）；无 ORDER BY 行集按稳定排序归一（normalize 思路沿 sql_differential_test.rs :117-122）；白名单机制同型四元组且初始为空——任何分歧即失败（预期零分歧）
- Preserve: 不改 sql_differential_test.rs；rusqlite 已是 dev-dependency（Cargo.toml:28）
- Forbidden: 不并入既有差分库；不为差分新增判定层
- First test: `graph_traversal_matches_sqlite`（RTM 首测）：小图（链 + 分叉）行集差分——T6 前 RED（语句被拒）
- GREEN condition: 全部差分用例双侧行集（归一后）一致
- Verification: `cargo test --test recursive_differential_test -- --test-threads=1`；失败含义：RTsql 与 SQLite 可观察行集分歧（白名单外即语义缺陷）
- Stop when: 白名单外分歧归因为语义裁定缺失（非实现缺陷）→ 返回 Plan

### T9: 预算测试

- Requirement/Scenario: R3（S9）
- Depends on: T6
- Targets: `tests/query_memory_test.rs`（增补）
- Current behavior: 文件只含既有算子预算用例，无递归形态
- Required behavior:
  - `union_all_cycle_exceeds_budget_53200`（S9）：成环输入（1→2→3→1）UNION ALL 形态 + `db.set_query_memory_limit(<小上限>)`（database.rs:1355）→ 错误响应断言 SQLSTATE 53200（sqlstate 断言先例 database.rs:2297；消息/响应形态沿 query_memory_test.rs 既有 helper）+ 零副作用（失败后目标表行数不变）。
  - `union_cycle_within_budget_converges`（S9 对照）：同输入 UNION 形态同上限内正常收敛。
  - `recursive_default_zero_limit_succeeds`：默认 `limit=0` 路径递归查询成功（:80 既有默认面用例同型）。
- Preserve: 既有预算用例逐字节不动；`VALUE_BYTES=16` 口径常量沿用（:14）
- Forbidden: 不新增内存采样；不改预算 API
- First test: `union_all_cycle_exceeds_budget_53200` 在 T6 落地前写 → RED（语句被拒，非超限错误）；T6 后 GREEN
- GREEN condition: 三用例全绿
- Verification: `cargo test --test query_memory_test -- --test-threads=1`；失败含义：预算入账面缺失或 53200 分类断裂
- Stop when: UNION 对照在上限内不收敛（去重集语义失效）→ 返回 Plan

### T10: 文档递归面

- Requirement/Scenario: R11（S16 后半）
- Depends on: T4-T6（能力面与拒绝面稳定后如实描述）
- Targets: `rtsql-docs/SKILL.md` 能力表 Read 行（:260 一带，现文 "non-recursive `WITH` (CTE)"）与 Refused 段（:268 一带，行首 "recursive CTEs"）
- Current behavior: Read 行只列 non-recursive WITH；Refused 段以 recursive CTEs 领起
- Required behavior: Read 行 WITH 条目更新为含 `WITH RECURSIVE` 的能力描述（UNION/UNION ALL 形态与不动点停止简述；成环输入请用 UNION 形态的指引——proposal 裁定 2 的文档要求；递归部分边界面拒绝清单随行文写入）；Refused 段移除行首 recursive CTEs，其余拒绝项（window forms/QUALIFY/qualified wildcards/triggers/非可存类型等）逐字节保留
- Preserve: 两处之外的文档内容逐字节不动；Iteration 000 已补的 MATCH 拼写与 FK 拒绝面文字不动（同段）
- Forbidden: 不动 README.md/README.zh-CN.md（grep 实证无 recursive 条目）；不新增无关文档
- First test: 文档面无先行测试（公共规则 › 验证：纯文档修改无从建立测试）；核对步骤 `grep -n 'recursive\|RECURSIVE' rtsql-docs/SKILL.md`
- GREEN condition: grep 证实 Read 行含 WITH RECURSIVE、Refused 段无 recursive CTEs、其余拒绝项在位；人工核对一句话记入 Act Response（描述与实际能力/拒绝面一致）
- Verification: grep + 人工逐行核对（最短操作：逐行读两处，直接可观察结果 = 能力已列、拒绝已移除）
- Stop when: 文档结构与调查锚点偏移 → grep 关键词重定位后继续，内容面不变；描述与实际行为矛盾 → 返回 Plan

**Invariants**

- 非递归 WITH 全通道、无 WITH 全部查询、plan cache 行为零回归（S13）；cte_test.rs 其余用例零修改全绿。
- 新拒绝面全部 SQLSTATE 0A000（`UnsupportedStatement` 通道）且消息点名递归 CTE 名；锚点自引用维持既有 `InvalidQuery` 消息与分类；列别名计数不符维持既有通道与文案。
- 预算口径单源 `row_bytes`；无独立预算、无深度限制器、无循环检测机制；超限整句失败零副作用（`QueryMemoryExceeded` 53200）。
- 列类型不做计划期推断（`TypeSlot::Unknown`，值类型由执行承载——裁定 3）；列名 = 别名列表，缺省锚点输出名。
- EXPLAIN 渲染确定性（节点字段直出，两连渲染逐字节一致）且零执行副作用。
- M13：async 路径不持 `std::sync::Mutex` 跨 `.await`、闭包内禁止 `.await`。
- 不新增身份证明机制、判定层或测试框架（公共规则 › 行为约束）；所有测试串行 `--test-threads=1`（M19）、单用例独立 TempDir。

**Acceptance**

- A1（R1/S1/S2/S11/S12/T4/T6/T7）：链式遍历、图遍历、列别名列表、空锚点端到端成立，行集与手算期望一致——recursive_query_test.rs。
- A2（R2/S3/T6/T7）：UNION 成环输入不动点收敛、首现序确定结果。
- A3（R3/S9/T6/T9）：UNION ALL 成环超限 53200 整句失败零副作用；UNION 对照收敛；默认零上限路径不变。
- A4（R4/S5/T5/T7）：EXPLAIN 输出含 `RecursiveCte`、确定性、零副作用。
- A5（R5/S4/T4/T6/T7）：派生表/JOIN/CTAS/INSERT SELECT/子查询/多定义六通道消费结果一致。
- A6（R6/S6/S7/S8/T4/T7）：拒绝矩阵全 0A000 点名（消息含 CTE 名）；S8 既有拒绝不变；锚点自引用既有拒绝不变。
- A7（R7/S10/S13/T4/T7）：关键字宽容逐定义判定；cte_test.rs 重写后全文件全绿。
- A8（R8/T8）：差分套件全绿、零白名单分歧。
- 映射：R1→T4/T6/T7/T8、R2→T4/T6/T7、R3→T6/T9、R4→T5/T7、R5→T4/T6/T7、R6→T4/T7、R7→T4/T7、R8→T8；R9/R10 属 Iteration 000（已完成 accepted）、R11→T10（本 Iteration 半面）+ T12（Iteration 002 终审）。RTM 见 change `tasks.md`（无 Missing/Simplified 行）。

**Verification**

- S1/S3/S4/S10/S11/S12：`cargo test --test recursive_query_test -- --test-threads=1`（真实入口 execute_sql→to_response；自动）。
- S2：recursive_query_test.rs 手算行集断言（自动）+ T8 差分半面。
- S5：`explain_shows_recursive_operator`（EXPLAIN 文本断言；自动）。
- S6/S7/S8：recursive_query_test.rs 拒绝矩阵（消息 + SQLSTATE 断言；自动）。
- S9：`cargo test --test query_memory_test -- --test-threads=1` 增补三用例（`set_query_memory_limit` + 错误响应断言；自动）。
- R8：`cargo test --test recursive_differential_test -- --test-threads=1`（rusqlite 双侧行集归一比较；自动）。
- S13：`cargo test --test cte_test -- --test-threads=1`（既有 + 重写；自动）。
- S16 后半（T10）：grep + 人工逐行核对（人工项一句话记入 Act Response）。
- 收尾验证分级：本 Iteration 不做收尾——受影响回归集与文档一致性终审属 Iteration 002（tasks.md Iteration Plan 分级记录在案：默认档、全量套件不预算）；本 Cycle 每任务只运行其 Verification 字段命令与直接受影响共享目标（cte_test/explain_test/query_memory_test 随任务运行）。
- 全部判定直接观察命令输出/文档文本；无判定层、无身份证明机制。

**Gate 2 Readiness**

PASS——Step 1-5 审查全部通过（无 TBD/TODO；RTM 无 Missing、无 Simplified；tasks/design/Cycle 一致且两处 Task Definition 层精确化已记录〔错误通道 0A000=UnsupportedStatement、形状函数穷举面〕不影响 Map；Current-State Evidence 来自 a412e36 实读 + Iteration 000 accepted 结论沿用〔已注明来源〕；调用方、影响范围与测试入口已定位；范围无蔓延；Iteration Plan 全覆盖 T4-T10 且平衡审计在案；Act 以公共规则 + 本文即可建立首个先行测试并执行，无需回读 design/proposal/前序 Cycle；非实质未知仅余「文档/测试行号漂移」「拒绝文案具体措辞」「多违规优先序」置于 Implementation Guidance/Risks；验证直指目标行为、跨接口 scenario 走真实入口）。Persisted Evidence: none（默认省略——Act Response 足以承载）。用户批准依 goal 注入（MS67 Scope 内 autopilot 例外，批准不降低检查标准）。

**Risks and Notes**

- 对 tasks.md 的两处 Task Definition 层精确化（不影响 Map 结构，不修订 tasks.md）：(1) T4 未点名错误变体——已按 error.rs 实证把 0A000 面钉在 `UnsupportedStatement`（`InvalidQuery` 落 58000 兜底，不满足 R6）；(2) T5 所列四个 pipeline 形状函数中仅 `plan_type_slots` 编译穷举强制，`collect_scan_tables`/`plan_output_names`/`extract_column_indices` 有 wildcard 尾且外层路径不直达 RecursiveCte（恒被 DerivedScan 包裹）——其臂为防御/同型性质，非行为必需。
- 相互递归（Non-goal）的失败形态：a 的定义构建期引用尚未注册的 b → 走既有 `cte_plans` 未命中 → 基表缺失路径（42P01）——既有行为自然拒绝，无需新机制。
- 每轮树克隆成本与既有派生表急切物化同量级（design 风险节在案）；差分与预算测试覆盖正确性。
- 迭代轮数无显式上限——预算入账给出确定失败面（裁定 2）；UNION 形态由去重集保证终止（裁定 1）。
- 文档/测试行号锚点按 a412e36 采集；漂移以 grep 关键词重定位（非实质）。
- rusqlite 0.31 行值归一沿 NormVal 思路（整数/文本为主数据面；REAL 精度按既有 f64 归一）。
- EXPLAIN 渲染 RecurseRef 行只含 CTE 名（rows 字段不渲染）——无行数据泄漏面。

## Act Response

- Status: reported

### 实际改动

**实现（T4/T5/T6，一次编译闭合落地——`create_executor_from_plan` 穷举 match 使 T4 两变体无法脱离 T6 两臂编译，三任务 First test 先行 RED 后统一实现，见「与计划的偏差」第 5 条）**

- `src/executor/plan.rs`：新节点 `RecursiveCteNode{name, columns, anchor, step, all}`、`RecurseRefNode{name, columns, rows: Option<Arc<Vec<Vec<Value>>>>}`（均 derive(Debug, Clone)）+ 枚举两变体（附 cache 安全性文档：行集不入计划树）。
- `src/parser/planner/mod.rs`：`PlanBuilder.recursive_step_names` 字段 + `new()` 初始化。
- `src/parser/planner/query.rs`：
  - `consume_with` 移除 `with.recursive` 一律拒绝，改逐定义判定（判定臂外既有非递归代码逐字节保留）；子查询内 WITH / 嵌套定义内 WITH 拒绝不变。
  - 新增 `recursive_definition_shape`（逐定义判定：Union + 右臂表位含本名 → 递归（`all = quantifier == All`）；Select 体 / 零自引用 → S10 非递归通道；INTERSECT/EXCEPT 顶层 / ByName 族 → `UnsupportedStatement` 0A000 点名）。
  - 新增 `build_recursive_cte_definition`（定义级 ORDER BY/LIMIT/OFFSET/FETCH 点名拒绝 → 锚点构建[push/pop `pending_cte_names`] → 声明列[别名列表沿用既有计数校验与文案] → 步进构建[push/pop `recursive_step_names`] → `validate_recursive_step` 步进树校验 → 自引用计数 ≠1 拒绝 → 步进宽度互校 → 注册 `RecursiveCte` CteDef）。
  - 新增自由函数 `count_step_table_references`（sqlparser `visit_relations` 平台原生遍历，下探派生表/表达式子查询全部表位）、`synthesize_operand_query`、`validate_recursive_step`（聚合/窗口/HAVING/DISTINCT/嵌套集合操作点名拒绝；RecurseRef 入 SemiJoin/AntiJoin/SubqueryEval/ScalarSubqueryFilter/DerivedScan 容器点名拒绝；嵌套 RecursiveCte 子树不进入）。
  - `resolve_cte_reference` 步进名臂（置于 pending 检查之后、`cte_plans` 查找之前；`register_table`/`register_binding_scope` 同型登记；引用处列别名清单拒绝同型；返回 `RecurseRef{rows: None}`，不克隆子计划）。
  - `get_plan_output_columns` 两穷举臂（声明列直出）。
- `src/executor/plan_format.rs`：`describe` 臂 `RecursiveCte <名> (union=ALL|DISTINCT, columns=[…])`、`RecurseRef <名>`（rows 不渲染）；`render_node` RecursiveCte 下探 anchor→step、RecurseRef 叶。
- `src/executor/recursive_cte.rs`（新建）：`RecursiveCteExecutor`（锚点一次执行入账产出；逐轮 `replace_recurse_ref` 克隆替换 + `create_executor_from_plan` 重建步进执行器；UNION ALL 空增量即停、UNION 全局去重集 `HashSet<Vec<Value>>` 不动点停止、首现序；空锚点零迭代；budget 按 `SetOperationExecutor` 入账形态 + 队列副本按轮 charge/release）；`replace_recurse_ref` 纯函数（穷举全变体，嵌套 RecursiveCte 不下探，本名匹配）。
- `src/executor/mod.rs`：`mod recursive_cte` + `RecursiveCteExecutor` 导出 + plan.rs 两节点导出。
- `src/pipeline.rs`：`create_executor_from_plan` RecurseRef 臂（Some rows → `DerivedScanExecutor::new(rows, Vec::new())`；None → `StorageError::Internal` 防御）与 RecursiveCte 臂（构造执行器 + `with_budget`，`Arc::new(database.clone())`/`Arc::new(routed.clone())` 穿透）；`plan_type_slots` 两穷举臂（Unknown 槽，裁定 3）；`collect_scan_tables`/`plan_output_names`/`extract_column_indices` 防御臂；**prepass 修复**——`extract_all_query_table_names` 把定义名先于定义体提取入 `visible`（偏差 1）。
- `src/parser/planner/subquery.rs`：`get_subquery_first_column` 两臂（偏差 2）。
- `src/executor/correlated.rs`：`inject_correlated_values` 两叶臂（偏差 3）。

**测试（T7/T8/T9）**

- `tests/recursive_query_test.rs`（新建，21 用例）：S1 链式（T4 First test）、S3 成环 UNION 首现序（T6 First test）、S5 EXPLAIN 算子+确定性+零副作用（T5 First test）、S2 图遍历 JOIN 基座、S4 六通道（派生表/JOIN/CTAS/INSERT SELECT/IN 子查询/多定义）、S6/S7 拒绝矩阵 12 用例（聚合/HAVING/DISTINCT/窗口/嵌套集合操作/自引用多次/入子查询/入派生表/定义级 ORDER BY/定义级 LIMIT/顶层 INTERSECT·EXCEPT 各断言 0A000 点名；锚点自引用断言既有 `cannot reference itself` 58000）、S8 子查询内 WITH 保持、S10 关键字宽容四形态（含右臂零自引用成功见证）、S11 别名列表+计数不符、S12 空锚点。
- `tests/recursive_differential_test.rs`（新建，6 用例）：链+分叉（T8 First test）、树形 UNION、成环 UNION 收敛、多定义、通道包裹三形态；白名单四元组机制初始为空，RTsql（`execute_sql`→`to_response`）与 rusqlite 行集稳定排序归一比较，零分歧。
- `tests/query_memory_test.rs`（增补三用例）：`union_all_cycle_exceeds_budget_53200`（INSERT SELECT + 上限 256 → 53200 + dst 零写入，T9 First test）、`union_cycle_within_budget_converges`（同上限 UNION 收敛首现序）、`recursive_default_zero_limit_succeeds`（无环输入默认零上限）。
- `tests/cte_test.rs`：`recursive_keyword_rejected` 重写为两条语句成功断言（其余用例逐字节未动——diff 删除行全部位于该函数，11 行；其余 13 用例零修改全绿）。

**文档（T10）**

- `rtsql-docs/SKILL.md`：Read 行 `non-recursive WITH (CTE)` 更新为 `WITH (CTE) including WITH RECURSIVE` 能力描述（递归定义形状、UNION 不动点/UNION ALL 增量、成环用 UNION 指引、超限 53200、递归部分拒绝清单、非递归定义全表面保留）；Refused 段移除行首 `recursive CTEs, `，其余拒绝项逐字节未动。

### 与计划的偏差及原因

1. **prepass 必要补面（pipeline.rs `extract_all_query_table_names`）**：Plan Context 记载「`WITH RECURSIVE` 任何形态在 `consume_with` 被 0A000 拒绝」经 RED 观察证伪——定义体内含自引用的形态被语句级表名预注册先拦截为 42P01（提取器把递归定义体内的自引用名当基表）。修复 = 定义名先于定义体提取入 `visible`（3 行移位 + 注释）。可直接定位的最小必要补面，非递归行为不变（前向引用仍走既有 42P01；`cte_test` 全绿含 `multi_def_forward_ref`）。
2. **`get_subquery_first_column` 两臂（subquery.rs）**：该形状函数不在 Plan 列举的编译强制面（有 `_` 尾），但行为必需——自引用入 IN 子查询的右支计划 RecurseRef 落 `_` 尾臂误报 "multiple columns"，加臂后 S7 该项按 0A000 容器拒绝。
3. **`inject_correlated_values` 两叶臂（correlated.rs）**：Plan Context 记其有 wildcard 尾，实为穷举 match（编译强制）；新增两叶臂（递归定义无相关参数占位，叶处理）。
4. **`recursive_step_names` 元素类型 `(String, Vec<String>)`**（Plan 写 `Vec<String>`）：等价局部实现——RecurseRefNode 需要声明列构造，与名字同栈随 push/pop 携带；配对纪律不变。
5. **T4/T5/T6 一次编译闭合落地**：`create_executor_from_plan` 为穷举 match（T6 Current behavior 自证「两臂缺失不编译」），Plan 的「编译闭合链」按三形状函数估计，实际含该函数与 correlated.rs；三个 First test（linear_chain/union_cycle/explain）均先行写齐并观察 RED（语句被拒），实现一次落地后 GREEN；逐任务 Gate 3 在 GREEN 后按各自目标范围执行。
6. **T7 拒绝矩阵「自引用零次」的落位**：T4 判定臂规定右臂零自引用走 S10 成功通道（R7），计划树层 `count != 1` 的零臂经逐定义判定不可达（防御代码保留）；S7 的零自引用面以 `recursive_keyword_permissive_nonrecursive_content` 的零自引用成功用例见证，多次自引用以 `recursive_part_rejections_self_reference_multiple` 0A000 见证。
7. **测试夹具**：edges 表需要重复 src 的用例带显式 `eid INT PRIMARY KEY`（无显式主键表首列 INT 隐式唯一键会拒绝重复 src 入库）——夹具细节，非实质。

### 自检发现、已修复与遗留 Minor

- 已修复（Gate 3 过程中）：HAVING 拒绝形状改为聚合+GROUP BY+HAVING（纯 GROUP BY 无聚合先被既有 ParseError 拒绝，到不了步进校验）；`recursive_default_zero_limit_succeeds` 初稿误用成环图 + UNION ALL + 零上限（无界遍历挂起——UNION ALL 终止前提是无环，测试改为链式图）；`recursive_cte.rs` 一处 fmt 与 `get_plan_output_columns` 臂/导出清单格式。
- 修复后重跑受影响验证，全部 GREEN（见下）。
- 遗留 Minor（不阻塞，供 Plan Review 终审）：
  1. `tests/cte_test.rs::recursive_keyword_rejected` 函数名仍为 "rejected" 而行为已改为成功断言（按 Task Definition 以该函数为重写锚点保留名字；改名与否交 Plan Review 裁定）。
  2. `validate_recursive_step` 尾臂 `_ => Ok(0)`（planner 内部函数非编译强制面）——未来新增容器变体会被静默跳过校验；代码注释已注明防御性质。
  3. 右臂为括号化 Query 的形态（`UNION ALL (SELECT … FROM t)`）进入递归路径后落在既有「Parenthesized set operation operands are not supported」ParseError（42601）——与非递归 UNION 操作数既有拒绝逐字节一致，不在拒绝矩阵清单内。

### 验证命令与实际结果

RED（实现前，全部 `--test-threads=1`）：`cargo test --test recursive_query_test` → 20 failed / 1 passed（`with_inside_subquery_still_rejected` 保持用例设计即双向绿）；`--test recursive_differential_test` → 5 failed / 1 passed（白名单自检）；`--test query_memory_test` → 3 failed / 13 passed；`--test cte_test` → 1 failed（重写用例）/ 13 passed。失败面：无自引用形态 `Unsupported statement type: WITH RECURSIVE …` 0A000（与 Plan Context 记载一致）；自引用形态 `Table 'walk' not found` 42P01（prepass 拦截——偏差 1 根因）。

GREEN（实现后，全部 `--test-threads=1`）：

- `cargo test --test recursive_query_test -- --test-threads=1` → **21 passed; 0 failed**
- `cargo test --test recursive_differential_test -- --test-threads=1` → **6 passed; 0 failed**（白名单零分歧）
- `cargo test --test query_memory_test -- --test-threads=1` → **16 passed; 0 failed**
- `cargo test --test cte_test -- --test-threads=1` → **14 passed; 0 failed**
- `cargo test --test explain_test -- --test-threads=1` → **10 passed; 0 failed**
- `cargo test --lib -- --test-threads=1` → **621 passed; 0 failed; 1 ignored**
- `cargo build` → 0 error，无新增警告（首次全量 lib 并行跑出的 `contiguous_flush_encrypted_pages_roundtrip` FAIL 经隔离三次与串行全量复跑均 GREEN，定性为并行执行互相干扰——M19 串行纪律适用，非产品缺陷，见 Issue 候选）

T10 人工核对（一句话）：`rtsql-docs/SKILL.md` Read 行逐行读——WITH RECURSIVE 能力描述（UNION/UNION ALL 语义、不动点/增量产出、成环输入用 UNION 指引、53200 超限面、递归部分拒绝清单）与 recursive_query_test/query_memory_test 已验证行为一致；Refused 段其余拒绝项逐字节在位；`grep -c "recursive CTEs" rtsql-docs/SKILL.md` = 0，两 README recursive 计数 = 0（未动）。

Persisted Evidence: none（默认省略——Act Response 与测试文件足以承载；未设 required）。

### Experience Candidates

- Issue 候选（当前 change 范围外、有证据）：`cargo test --lib` 默认并行执行下 `storage::file_storage::tests::contiguous_flush_encrypted_pages_roundtrip` 可复现失败（两次全量并行跑均 FAIL），单测隔离三次与 `-- --test-threads=1` 串行全量均 GREEN——并行执行下加密页 roundtrip 测试存在互相干扰面。证据引用本 Act Response 验证节；M19 已规定串行，本项目内按 M19 执行即可规避，登记与否交 Recorder/用户裁定。

### 未解决问题

None（Split signals 未触发：递归执行使用既有语句级 SharedBudget 与去重集语义，无独立内存预算/深度限制设计；循环检测语义由裁定 1 全局去重集承载；差分零白名单分歧，无与 SQLite 需逐项裁定的分歧）。

## Plan Review

- Review Result: accepted

**Findings**

独立检查方式：完整阅读 diff 4411473..ea0c942（15 文件，+1955/−30）与对应工作区代码，逐条核对 Act Response 声明、S1-S13 场景覆盖、拒绝矩阵、UNION/预算语义与差分白名单；Act 的 GREEN 验证结论按公共规则 › 验证 沿用（HEAD=ea0c942、工作区干净、覆盖未变化）。发现如下，全部非阻塞。

- F1（偏差 1 的伴生可观察行为变化，Plan 遗漏 + Act 声明不精确）：prepass 修复（`extract_all_query_table_names` 定义名先于定义体入 `visible`）改变了**非递归** WITH 自引用形态的可观察错误通道——修复前 prepass（`register_table`，pipeline.rs:5121，在 `build_plan` 之前运行）把定义体内自引用名当基表拦截为 42P01 "Table 'x' not found"（机制由 Act RED 实录同源证实：递归自引用形态在 consume_with 放行后即被 42P01 拦截）；修复后到达 planner `pending_cte_names`，报 `Invalid query: CTE 'x' cannot reference itself`（58000）。定向审计实跑证实现状（CLI one-shot，见 Evidence）。定性：超出 T4 Preserve「非递归 WITH 全通道逐字节不变」的字面，但（a）拒绝/接受结果类不变（计划期拒绝、零副作用）；（b）修复后通道恰是 MS25 文档化的点名拒绝面（pending_cte_names，R3-S2「定义内自引用点名拒绝」），修复消除的是 prepass 42P01 对该文档面的遮蔽，方向与设计一致；（c）无 Acceptance 引用该形态的错误通道，`cte_test::self_reference_rejected`（宽松断言 `contains("cte")`）两态均绿，无测试钉死任一通道。Act 声明「非递归行为不变」不精确（前向引用不变属实，自引用错误通道已变）——记入本 Finding，不阻塞。后续处置建议（非要求）：调度器可用轻量路径收紧 `self_reference_rejected` 断言钉死现可达的点名拒绝；不纳入本 change。
- F2（形状函数盘点不完整，Plan 遗漏）：`get_subquery_first_column`（偏差 2，行为必需——否则自引用入 IN 子查询被误报 "multiple columns" 而非 0A000 容器拒绝）与 `inject_correlated_values`（偏差 3，实为穷举 match 编译强制）未列入 Plan Context 的触碰面清单。两处修复均为同型最小补臂，已读代码核实。非阻塞。
- F3（零自引用 + 非 UNION 顶层运算符的判定序）：`recursive_definition_shape` 在自引用计数检查**之前**拒绝 INTERSECT/EXCEPT 顶层与 ByName 族，故 `WITH RECURSIVE t AS (SELECT 1 INTERSECT SELECT 2)`（零自引用）走 0A000 点名拒绝而非非递归通道。这与 Task Definition T4 行为项 2、design D4「体顶层运算符非 UNION 族 → 点名拒绝」一致——R6/R7 的张力已由获批执行依据裁定，Act 遵循执行依据，非 Act 偏离；测试 `recursive_part_rejections_top_level_intersect_except` 用的正是零自引用形态，覆盖一致。
- F4（OFFSET/FETCH 拒绝臂无直接测试见证）：R6 要求定义级 OFFSET/FETCH 点名拒绝，代码臂存在（`build_recursive_cte_definition` 四臂齐备）；但 S6/S7 场景文本只列 ORDER BY/LIMIT，测试矩阵未含 OFFSET/FETCH 用例——与场景/RTM（「定义级 ORDER BY 等」）一致，属场景面之外的防御臂，不构成 Acceptance 缺口。
- F5（预算入账口径核实）：UNION 幸存行携带 drain 流入账 + 结果/去重集补入账（双重计入，保守方向——提前失败安全）；队列副本逐轮 `charge(queue_bytes)`/`release` 配对无泄漏；重复行 `release`；`RecurseRef` 臂 `DerivedScanExecutor::new((*rows).clone(), …)` 的深拷贝未入账，但与 drain 已入账的同一逻辑增量行重合，无净漏账面。`rows_bytes` 为 query_budget.rs:36 既有函数（本 diff 未触碰 query_budget.rs，row_bytes 口径零改动）。UNION 去重复用 `HashSet<Vec<Value>>`（Value 手工 Eq/Hash，set_operation.rs:13 文档化 NULL==NULL——单一 NULL 语义源），首现序与 SetOperationExecutor 同型。逐迭代重建经 `create_executor_from_plan`（`snapshot.clone()`、语句级同一 `SharedBudget` Arc 经 `with_budget(budget.clone())` 穿透、tx_id/routed 透传）——与 D3/T6 要求一致。
- F7 项偏差分类（全部非阻塞，无 Acceptance 缺口）：
  | 偏差 | 分类 | 判定 |
  |---|---|---|
  | 1. prepass `extract_all_query_table_names` 补面 | Plan 遗漏（Plan Context「任何形态被 consume_with 拒绝」被 RED 证伪——prepass 先拦截；伴生 F1） | 必要、最小（3 行移位+注释）、非递归主面不变；非阻塞 |
  | 2. `get_subquery_first_column` 两臂 | Plan 遗漏（行为必需面未盘点） | 同型补臂；非阻塞 |
  | 3. `inject_correlated_values` 两叶臂 | Plan 遗漏（穷举面误记 wildcard 尾） | 编译强制叶臂；非阻塞 |
  | 4. `recursive_step_names` 元素类型 `(String, Vec<String>)` | Act 偏离（等价局部实现） | 非实质（局部结构，不影响可观察行为/责任边界）；非阻塞 |
  | 5. T4/T5/T6 一次编译闭合落地 | Act 偏离（任务时序） | 三个 First test 均先行 RED 实录，TDD 时序保持；非阻塞 |
  | 6. 「自引用零次」落位 S10 成功见证 | Plan 内部张力（S7 文本 vs R7/T4 裁定），Task Definition 已裁定，Act 遵循执行依据 | 计划树层零臂为防御代码（不可达）；见证方式合理；非阻塞 |
  | 7. 夹具 `eid INT PRIMARY KEY` | Act 偏离（夹具细节） | 隐式首列唯一键拒绝重复 src 的既有行为所致；非实质 |
- Minor 三项处置：
  1. `cte_test::recursive_keyword_rejected` 函数名保留而行为为成功断言——**接受保留**：doc 注释已明示 MS67 重写语义，改名属外观性 churn 且需重跑 cte_test 维持 Gate 4 诚实性，无 Acceptance 必要性；误导风险由注释缓解。
  2. `validate_recursive_step` 尾臂 `_ => Ok(0)`——**接受**：非编译强制面的防御臂，注释已注明；编译强制面（`replace_recurse_ref`、pipeline/形状函数臂）均为穷举，漏臂风险由编译闭合承载。
  3. 括号化右臂落既有 ParseError——**接受**：与非递归 UNION 操作数既有拒绝逐字节一致，不在 R6 矩阵清单内，面一致。
- Issue 候选评估：`cargo test --lib` 默认并行下 `contiguous_flush_encrypted_pages_roundtrip` FAIL（两次并行 FAIL、隔离三次与串行全量 GREEN）——证据链成立（命令与结果已录 Act Response 验证节；本 diff 未触碰 src/storage，缺陷在 change 范围外成立）。维持「只报告不登记」，登记由调度器派发 Recorder 裁定；M19 串行纪律已规避项目内影响。

**Acceptance Gaps**

A1-A8 逐项对照代码与测试核实，全部满足，无缺口：

- A1（S1/S2/S11/S12）：`linear_chain_union_all_matches_sqlite`、`graph_traversal_join_base`（基表+CTE 双源，行集断言）、`column_alias_list_and_defaults`（别名生效经外层 `SELECT k` 名字解析见证 + 别名计数不符 58000 + 步进宽度不符）、`empty_anchor_zero_rows`。
- A2（S3）：`union_cycle_terminates_with_dedup` 首现序断言 + 差分 `cycle_union_converges_matches_sqlite`。
- A3（S9）：`union_all_cycle_exceeds_budget_53200`（53200 + 固定消息 + dst 零写入）、`union_cycle_within_budget_converges`（同上限 256B 对照）、`recursive_default_zero_limit_succeeds`（无环默认零上限）。
- A4（S5）：`explain_shows_recursive_operator`（`RecursiveCte` + `RecurseRef walk` 名单列、两连渲染逐字节一致、EXPLAIN 后真实执行结果不变）。
- A5（S4）：`channels_derived_join_ctas_insert_select_subquery` 六通道（派生表/JOIN/CTAS/INSERT SELECT/IN 子查询/多定义）与直接消费对照一致。
- A6（S6/S7/S8）：12 项拒绝（聚合/HAVING/DISTINCT/窗口/嵌套集合操作/自引用多次/入子查询/入派生表/定义级 ORDER BY/定义级 LIMIT/顶层 INTERSECT·EXCEPT——各断言消息含 CTE 名 + 0A000 `UnsupportedStatement`；锚点自引用两形态断言既有 `cannot reference itself` 58000）；`with_inside_subquery_still_rejected` 两形态既有消息不变。
- A7（S10/S13）：`recursive_keyword_permissive_nonrecursive_content` 四形态（单定义/多定义全非递归/UNION 零自引用/UNION 零自引用引真实基表）；`cte_test::recursive_keyword_rejected` 重写诚实——原两条被拒语句改为成功断言且行值断言，其余 13 用例 diff 零触碰。
- A8：差分 6 用例（链+分叉/树形 UNION/成环 UNION/多定义/通道包裹三形态），`KNOWN_DIVERGENCES` 初始为空 + 结构自检，归一仅稳定排序（类型映射 Bool→0/1 与 SQLite 整数对齐，数据面纯 INT），无语义分歧被吸收。

Iteration Plan 保持不变（无 replan 要素）。

**Evidence**

- diff 全读：`git diff 4411473..ea0c942`（15 文件）；关键符号实读：query.rs（consume_with/recursive_definition_shape/build_recursive_cte_definition/resolve_cte_reference 步进臂/count_step_table_references/validate_recursive_step/get_plan_output_columns 臂）、recursive_cte.rs 全文、pipeline.rs 两执行臂 + 四形状臂 + prepass、plan.rs/plan_format.rs/subquery.rs/correlated.rs/mod.rs。
- 定向审计（异常复核，非重复已过验证）：`target/debug/rtsql`（ea0c942 构建）one-shot 对空库执行 `WITH cte AS (SELECT v FROM cte) SELECT * FROM cte` → `{"error":"...Plan error: Invalid query: CTE 'cte' cannot reference itself...","sqlstate":"58000"}`——证实 F1 现状通道为 planner 点名拒绝；修复前通道（42P01）由 Act Response RED 实录（同提取器行为，`Table 'walk' not found`）+ 代码机制链（register_table 先于 build_plan，pipeline.rs:272/276 同序）推定。
- 沿用验证（来源：Act Response 验证节，工作区干净、覆盖未变化）：recursive_query_test 21 绿、recursive_differential_test 6 绿、query_memory_test 16 绿、cte_test 14 绿、explain_test 10 绿、`cargo test --lib -- --test-threads=1` 621 绿、cargo build 0 error。
- 交叉引用核查：`replace_recurse_ref` 仅 recursive_cte.rs、`validate_recursive_step` 仅 query.rs、`rows_bytes` query_budget.rs:36 既有、Value 手工 Eq/Hash（value.rs:329/:352/:356）与 set_operation.rs:13 NULL 语义文档。

**Follow-up Decision**

接受（accepted）：A1-A8 全部由代码与测试真实满足，七项偏差均非阻塞（Plan 遗漏为主，Act 偏离均为非实质局部选择且 TDD 时序保持），三项 Minor 按 Findings 处置（保留/接受/接受），无既有 Acceptance 未满足项，无需当前 Cycle 修复，无需 rework/replan——无任何 finding 达到「实现不达标、Act 偏离计划或 Plan 遗漏需要新执行依据」的门槛。F1 的后续断言收紧建议与 Issue 候选登记均为范围外可选项，交调度器/用户裁定，不构成本 Iteration 的完成条件。

**Next Cycle**

None

**Next Iteration**

Iteration 002（收口验证与文档一致性终审，tasks.md Map 在案，T11/T12）——按 goal 注入由调度器另行派发后展开（`iterations/002-<收口>/000-initial.md` 尚不存在，本 Review 不创建、不展开）；Starting point 展开时优先引用本 Cycle 最终 Act Response 的改动、验证结论与本 accepted Review。
