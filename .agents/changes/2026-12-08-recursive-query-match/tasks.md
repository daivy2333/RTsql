# Tasks — 2026-12-08-recursive-query-match

任务与逻辑 Iteration 全集。RTM 与场景映射见文末；Task Definition 级执行依据在当前展开 Iteration 的 Cycle 文件中，后续 Iteration 在其 Cycle 展开时补齐。

## 任务清单

### Iteration 000 — FK MATCH 族声明计划期点名拒绝（交付二，独立交付/回退）

- T1 解析入口 MATCH 点名拒绝：新模块 `src/parser/fk_match.rs`（token 扫描，跳过 Whitespace，命中返回能力名 static）；`src/parser/mod.rs` 挂模块；`src/parser/ast.rs::parse_sql` 接「sqlparser 解析失败 → 扫描命中 → `UnsupportedConstraint("FOREIGN KEY MATCH FULL|PARTIAL|SIMPLE")`，未命中原样透出」；`parse_stage` 返回类型化失败 `PlanFailure` 并适配五处漏斗点（design D5 SQLSTATE 通道，字节级等价核对表在 T1 执行依据）。单测（模块内，tokenizer 级判别矩阵：五种 FK 拼法命中、FTS/字面量/无 MATCH 不命中）。
- T2 MATCH 端到端验证（`tests/foreign_key_test.rs` 增补，紧邻既有 SET DEFAULT 拒绝用例）：三拼写 × 表级/列级内联/ON DELETE 组合 → 点名消息 + 0A000 + 表未创建（拒绝后同名建表成功）；控制组：无 MATCH FK 成功、FTS 式 MATCH 维持通用 Parse error。
- T3 文档点名清单：`README.md:343`、`README.zh-CN.md:343`、`rtsql-docs/SKILL.md:263`（Schema 行越界形态）与 `:268`（Refused 段 FK 部分）补 MATCH 族。

### Iteration 001 — WITH RECURSIVE 递归查询（交付一，独立交付/回退）

- T4 planner 递归定义消费：`consume_with` 逐定义判定（design D4）；`recursive_step_names` 步进栈 + `resolve_cte_reference` RecurseRef 臂；`RecursiveCteNode`/`RecurseRefNode` 装配（`src/parser/planner/query.rs`、`src/executor/plan.rs`）；步进计划树校验（聚合/窗口/HAVING/DISTINCT/嵌套集合操作、自引用数 ≠ 1、RecurseRef 入子查询容器/派生表、定义级 ORDER BY/LIMIT/OFFSET/FETCH、体顶层非 UNION——全部点名拒绝）。
- T5 形状函数与 EXPLAIN：`plan_format.rs` describe/render 两臂；`get_plan_output_columns`（query.rs）、`plan_type_slots`/`collect_scan_tables`/`plan_output_names`/`extract_column_indices`（pipeline.rs）新变体臂。
- T6 执行器与 pipeline 臂：`src/executor/recursive_cte.rs`（`RecursiveCteExecutor`：D3 迭代求值、RecurseRef 原地行集替换纯函数、SharedBudget 全程入账）；`create_executor_from_plan` 的 RecurseRef/RecursiveCte 两臂（pipeline.rs）。
- T7 递归端到端测试（新 `tests/recursive_query_test.rs`）：S1-S8、S10-S13 全覆盖（链式遍历、成环 UNION 收敛、通道矩阵 S4、EXPLAIN S5、拒绝矩阵 S6-S7、宽容关键字 S10、别名列表 S11、空锚点 S12、既有回归改写 S13——`tests/cte_test.rs` R3-S1 按新行为重写）。
- T8 SQLite 差分（新 `tests/recursive_differential_test.rs`）：rusqlite 内存库同语句行集差分（链式、树形、成环、多定义、通道包裹），归一化比较；已知分歧白名单化（如行序差异按稳定排序归一）。
- T9 预算测试（`tests/query_memory_test.rs` 增补）：S9——UNION ALL 成环输入配上限 → 53200 整句失败；同输入 UNION 对照收敛；limit=0 默认路径零开销不变。
- T10 文档递归面：`rtsql-docs/SKILL.md:260`（Read 行补 WITH RECURSIVE）与 `:268`（Refused 段移除 recursive CTEs、保留其余）；递归部分边界面拒绝清单随行文写入。

### Iteration 002 — 收口验证与文档一致性终审（默认档收尾）

- T11 受影响回归集执行（分级见 Iteration Plan）：新增/修改测试 + 改动模块共享目标 + 真实入口端到端，串行分批。
- T12 一致性终审：三处文档点名拒绝清单与实际拒绝面逐项核对（MATCH 已补、recursive CTEs 已移出、FK 矩阵其余项未动）；change 结构自检（tasks 状态与实际完成一致、design 与已实现行为一致、Cycle 文件齐全）。

## Iteration Plan

### Iteration 000: FK MATCH 族声明计划期点名拒绝（0A000、表不创建、文档清单一致）

- Tasks: T1, T2, T3
- Depends on: None
- Stable result: MATCH 族三拼写全形态计划期点名拒绝（0A000），解析成功语句与既有拒绝面零回归，三处文档点名清单含 MATCH——ISS82 点名拒绝面闭合，可独立交付/回退。
- Verification boundary: 新增单测与 `tests/foreign_key_test.rs` 增补全绿 + 受影响回归集（`parser_test.rs`、`planner_test.rs`、`foreign_key_test.rs`、`pipeline_test.rs`——`parse_sql` 是全部语句的公共入口）；全量套件不预算（理由见 Iteration 002 分级记录）。
- Diagnostic boundary: 失败排查限于 `src/parser/fk_match.rs` 扫描逻辑、`parse_sql` 接线、测试断言；不涉及 planner/executor。
- Non-goals: MATCH FULL/PARTIAL 语义实现；token 改写（design D5 实证不可行）。

### Iteration 001: WITH RECURSIVE 递归查询（与 SQLite 差分一致、预算约束、EXPLAIN 可见）

- Tasks: T4, T5, T6, T7, T8, T9, T10
- Depends on: None（与 Iteration 000 无代码依赖，可交换顺序；Map 序按工作量升排）
- Stable result: `WITH RECURSIVE` 端到端可用（UNION/UNION ALL、不动点停止、成环确定结果、预算超限 53200、EXPLAIN 递归算子、五通道消费），行集与 SQLite 差分一致；`tests/cte_test.rs` 回归基线更新。
- Verification boundary: 新增三测试文件 + 两文件增补全绿（端到端真实入口 + rusqlite 差分 + 预算）；受影响回归集 = CTE/查询计划/执行共享目标（见 Iteration 002 分级）；全量套件不预算。
- Diagnostic boundary: 失败按层隔离——计划形状（planner 校验臂）、迭代语义（执行器 + 差分）、预算（query_memory 用例）、形状渲染（EXPLAIN 用例）。
- Non-goals: 相互递归、子查询/嵌套 WITH、SQLite 遍历控制语义、步进聚合语义。

### Iteration 002: 收口验证与文档一致性终审

- Tasks: T11, T12
- Depends on: Iteration 000, Iteration 001
- Stable result: 受影响回归集全绿 + 文档/拒绝面/结构自检通过，change 可交付收尾。
- Verification boundary（收尾验证分级——默认档）：本 change 新增/修改的全部测试；改动所在模块与其他模块共享的单元目标——`parser_test.rs`、`planner_test.rs`、`pipeline_test.rs`、`plan_cache_test.rs`、`cte_test.rs`、`set_operations_test.rs`、`explain_test.rs`、`window_function_test.rs`（形状函数共享消费方）、`foreign_key_test.rs`、`insert_select_test.rs`、`ctas_test.rs`、`derived_scan_alias_test.rs`、`subquery_test.rs`、`view_test.rs`（query.rs 共享装配）、`query_memory_test.rs`、`sql_differential_test.rs`（parse_sql 公共入口）——按 M19 分批串行（批内批间 `--test-threads=1`，8–12 目标/批，字典序）。**全量套件不触发**：改动面为 planner CTE 通道、单一新执行器与解析入口点名面，无跨模块公共数据格式/并发原语变更，未到发布或迁移门槛，用户未要求——三情形皆不满足；若 rework/replan 途中触发任一情形，由当时 Iteration Plan 记录理由后按 M19 预算。
- Diagnostic boundary: 回归失败按批次内目标定位；文档不一致按清单逐项修正。
- Non-goals: 无新行为面。

## 平衡审计

- Iteration 000：单成果（点名拒绝面）、独立验证（FK/解析测试）、独立诊断域（parser 入口）——内聚，不与 Iteration 001 合并（两成果独立交付/回退是里程碑条目载明要求）。
- Iteration 001：单成果（递归查询端到端可用）覆盖 planner/节点/执行器/测试五个 task——聚合依据：T4-T6 共同构成「递归可用」这一个可验证结果，拆开则中间态无独立可验收行为（只有 planner 无执行器 = 计划形状不可执行）；测试三文件（T7/T8/T9）验证域不同（端到端/差分/预算）但同属「递归语义正确」验收面，与实现同 Iteration 交付保持见证一致。工作量与 MS64 窗口函数（单 Iteration 交付新节点+执行器+测试）相当。
- Iteration 002：纯验证收口，无行为变更——满足「首个 Iteration 不得承载整个 change」与收尾分级显式化要求，不与 001 合并（001 的验收是差分一致，002 的验收是回归集与文档一致性，验证域不同）。
- 依赖序：000 ↔ 001 无依赖（可并行/交换）；002 依赖两者。

## Requirements Traceability Matrix

| Requirement | Task | First Test |
|---|---|---|
| R1 递归端到端/与 SQLite 一致 | T4, T6, T7, T8 | `recursive_query_test.rs::linear_chain_union_all_matches_sqlite`（RED→GREEN）；差分 `recursive_differential_test.rs` |
| R2 UNION 不动点/成环确定结果 | T4, T6, T7 | `recursive_query_test.rs::union_cycle_terminates_with_dedup` |
| R3 查询内存预算/53200 | T6, T9 | `query_memory_test.rs` 增补 `union_all_cycle_exceeds_budget_53200` |
| R4 EXPLAIN 递归算子 | T5, T7 | `recursive_query_test.rs::explain_shows_recursive_operator` |
| R5 五通道消费 | T4, T6, T7 | `recursive_query_test.rs::channels_derived_join_ctas_insert_select_subquery` |
| R6 递归边界面点名拒绝 | T4, T7 | `recursive_query_test.rs::recursive_part_rejections_*`（聚合/多引用/容器内引用/定义级 ORDER BY 等） |
| R7 关键字宽容/多定义 | T4, T7 | `recursive_query_test.rs::recursive_keyword_permissive_nonrecursive_content`；`cte_test.rs` R3-S1 重写 |
| R8 SQLite 差分套件 | T8 | `recursive_differential_test.rs::graph_traversal_matches_sqlite` |
| R9 MATCH 三拼写点名拒绝/零副作用 | T1, T2 | `foreign_key_test.rs` 增补 `fk_match_full_named_rejection_zero_side_effect`（先 RED） |
| R10 非 FK MATCH/解析成功语句零回归 | T1, T2 | `foreign_key_test.rs` 增补 `non_fk_match_keeps_generic_parse_error`、控制组用例 |
| R11 文档清单一致 | T3, T10, T12 | 文档核对（T12 终审；无自动化断言——文档面） |

无 Simplified 行；无 Missing 行。
