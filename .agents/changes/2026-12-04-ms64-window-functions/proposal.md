# Proposal — MS64 窗口函数

- Source: MS64（`.agents/docs/milestones/MS64-window-functions.md`，Status: ready，Consumes: I106）。
- Goal: 带 `OVER` 的函数调用有标准语义——分区、排序与帧决定结果；排名函数不再点名拒绝；聚合函数带 `OVER` 不再拒绝；范围外形态点名拒绝，不静默忽略。

## 需求清单（Approved Requirements List）

| # | Requirement | 内容 |
|---|---|---|
| R1 | 排名函数 | `ROW_NUMBER` / `RANK` / `DENSE_RANK` 带 `OVER ([PARTITION BY …] [ORDER BY …])`，标准语义：每输入行恰一行输出；RANK 同键并列同名次有跳跃，DENSE_RANK 无跳跃；无 ORDER BY 时整分区为一组 peer（输入行序）。 |
| R2 | 聚合函数带 OVER | `COUNT(*)` / `COUNT(c)` / `SUM` / `AVG` / `MIN` / `MAX` / `GROUP_CONCAT` 带 `OVER`；默认帧：无 ORDER BY = 整分区，有 ORDER BY = `RANGE UNBOUNDED PRECEDING` 到 `CURRENT ROW`（含 peer 组，累计形态）；显式写 `RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW` 与默认帧同语义。MS61 为 ISS50 加的聚合带 OVER 点名拒绝（SELECT 项路径）及其测试（`tests/aggregate_extension_test.rs` S1–S3）随本阶段改为生效语义。 |
| R3 | 偏移函数 | `LAG(expr[, offset[, default]])` / `LEAD(expr[, offset[, default]])`：offset 为非负整数字面量（0 合法 = 当前行），越界取 default（缺省 NULL）；无 ORDER BY 时按输入行序取偏移。 |
| R4 | ROWS 帧 | 显式 `ROWS BETWEEN <start> AND <end>`，边界支持 `UNBOUNDED PRECEDING` / `<n> PRECEDING` / `CURRENT ROW` / `<n> FOLLOWING` / `UNBOUNDED FOLLOWING`；聚合窗口按帧逐行求值（滑窗）。`GROUPS` 帧、带偏移的 `RANGE` 帧点名拒绝（MS64 Non-goals）。 |
| R5 | EXPLAIN | `EXPLAIN` 输出包含窗口算子行，确定性直出分区键、排序键、函数与帧参数；同一计划两次渲染逐字节一致。 |
| R6 | 查询内存预算 | 窗口算子接入每语句查询内存预算（物化行、分区键、窗口结果列驻留入账）；超限按既有 `query memory limit exceeded` + SQLSTATE 53200 点名失败；默认不限制（limit 0）时零行为差异。 |
| R7 | 范围外形态点名拒绝 | 清单外窗口函数（`NTILE`、`FIRST_VALUE`、`CUME_DIST` 等）；`QUALIFY` 子句（当前静默忽略，本阶段改为点名拒绝）；`WINDOW` 命名窗口子句与 `OVER <name>` 引用；`GROUPS` 帧；带偏移 `RANGE` 帧；窗口 ORDER BY 的 `NULLS FIRST/LAST`；排名/偏移函数调用带显式帧子句；窗口调用出现在 WHERE / GROUP BY 键 / HAVING / 顶层 ORDER BY 键 / no-FROM SELECT / 真子查询（IN/EXISTS/标量）上下文；标量函数带 OVER（保持既有文案与测试）；窗口查询与 GROUP BY / HAVING 组合（沿既有「无聚合函数」守卫文案）。全部 42601/0A000 族点名，零行返回，不静默忽略。 |
| R8 | 读面通道等权 | 窗口查询在 FROM 派生表、CTE、视图定义、CTAS 源、INSERT SELECT 源中与顶层同权生效（经典 top-N-per-group 形态：外层 WHERE 过滤派生表中的窗口列）。 |
| R9 | 顶层 ORDER BY NULLS 限定词 | `ORDER BY … NULLS FIRST/LAST`（顶层）当前被静默忽略（`sqlparser::ast::OrderByExpr.nulls_first` 全仓库无消费点，排序按默认 NULL 位置产出——与 ISS50 同类的静默丢弃缺陷面）。本 change 增补 Iteration 承载：改为计划期点名拒绝。窗口 ORDER BY 的 NULLS FIRST/LAST 拒绝在 R7 内先行落地。 |

## BDD 缺口扫描

Happy Path / Sad Path / Edge Case / 组合路径 / 错误与兼容性全部扫描；场景草图见下节。显式接受的缺口：

- 窗口查询与 `GROUP BY`/`HAVING` 组合（窗口作用在聚合输出上）本阶段点名拒绝，不支持（非 MS64 Scope 清单；沿既有守卫文案）。
- 真子查询（IN/EXISTS/标量）上下文的窗口调用点名拒绝（与 DISTINCT 量化词的上下文规则同型：顶层与 FROM 派生通道消费）。
- no-FROM SELECT 中的窗口调用点名拒绝（单行虚拟输入无分区语义面）。
- 排名/偏移函数带显式帧子句点名拒绝（帧只作用于聚合窗口函数；SQLite 对该形态接受并忽略——差分子集排除该形态，选择点名拒绝的替代方案与理由见 design D7）。
- 窗口 ORDER BY 可空键的 NULL 位置沿 `sort.rs` 既有规则（ASC 尾部），与 SQLite（ASC 头部）为已知分歧，差分子集排除可空窗口排序键（既有白名单 `ORD-NULL-ORDERING` 同一边界，不新增白名单条目）。

## 场景草图

前置状态约定：`CREATE TABLE t (id INTEGER PRIMARY KEY, g INT, v INT)`，行 (1,1,10) (2,1,20) (3,2,30) (4,2,30)（id=3 与 id=4 的 v 并列，构造 peer）。每场景默认经 `Database::execute_sql` 真实入口。

### Happy Path

- **S1 排名·分区序列**（R1）：`SELECT id, ROW_NUMBER() OVER (PARTITION BY g ORDER BY id) FROM t` → 4 行，每分区内 1..2 连续。
- **S2 排名·并列**（R1）：`RANK() OVER (ORDER BY v)` → 10,20,30,30；`DENSE_RANK()` → 10,20,30,30 且无跳跃（并列名次相同，下一不同名次不空号）。
- **S3 聚合·累计**（R2）：`SELECT id, SUM(v) OVER (ORDER BY id) FROM t` → 10,30,60,90（默认帧累计）。
- **S4 聚合·peer**（R2）：`SUM(v) OVER (ORDER BY v)` → 10,30,90,90（id=3/4 并列同帧值，peer 组整体入帧）。
- **S5 聚合·整分区**（R2）：`COUNT(*) OVER (PARTITION BY g)` → 每行 2；`AVG/MIN/MAX/GROUP_CONCAT/COUNT(v)` 同型。
- **S6 偏移**（R3）：`LAG(v, 1, 0) OVER (ORDER BY id)` → 0,10,20,30；`LEAD(v) OVER (ORDER BY id)` → 20,30,30,NULL。
- **S7 ROWS 帧**（R4）：`SUM(v) OVER (ORDER BY id ROWS BETWEEN 1 PRECEDING AND CURRENT ROW)` → 10,30,50,60（滑窗）；`ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING` = 整分区值。
- **S8 混合投影**（R1/R2）：裸列 + 窗口项 + 别名窗口项（`SELECT id, ROW_NUMBER() OVER (ORDER BY id) AS rn FROM t`）→ 表头/行序正确。
- **S9 表达式嵌窗**（R1/R2）：`SELECT SUM(v) OVER (ORDER BY id) - LAG(v, 1, 0) OVER (ORDER BY id) FROM t` → 表达式在窗口输出行上求值。
- **S10 别名排序与 LIMIT**（R1）：`SELECT id, ROW_NUMBER() OVER (ORDER BY id DESC) AS rn FROM t ORDER BY rn LIMIT 2` → rn 1,2；LIMIT 不截断窗口输入（全 4 行参与排名）。
- **S11 派生表通道**（R8）：`SELECT id FROM (SELECT id, ROW_NUMBER() OVER (PARTITION BY g ORDER BY v DESC) rn FROM t) d WHERE rn = 1` → 每组 top-1；CTE 同型生效。
- **S12 EXPLAIN**（R5）：`EXPLAIN SELECT ROW_NUMBER() OVER (PARTITION BY g ORDER BY id) FROM t` → 计划树含 Window 行，直出分区/排序/函数参数。
- **S13 空表**（R1）：空表窗口查询 → 0 行（与聚合空输入单行相区别）。
- **S14 差分**（R1–R4）：`tests/sql_differential_test.rs` 新增窗口查询组——RTsql 与 SQLite 同种子数据、同查询，归一化后行集相等。

### Sad Path / Edge / 组合（点名拒绝与边界）

- **E1 清单外函数**（R7）：`NTILE(2) OVER (ORDER BY id)`、`FIRST_VALUE(v) OVER (…)`)、`CUME_DIST() OVER (…)` → 0A000 点名函数名，零行。
- **E2 QUALIFY**（R7）：`SELECT id FROM t QUALIFY ROW_NUMBER() OVER (ORDER BY id) = 1` → 计划期点名拒绝（当前静默忽略返回全部行——先行测试 RED 观察）。
- **E3 命名窗口**（R7）：`SELECT ROW_NUMBER() OVER w FROM t WINDOW w AS (ORDER BY id)` → WINDOW 子句与 `OVER w` 点名拒绝。
- **E4 GROUPS / 偏移 RANGE**（R7）：`ROWS`→`GROUPS` 改拼、`RANGE BETWEEN 1 PRECEDING AND CURRENT ROW` → 点名拒绝。
- **E5 标量带 OVER**（R7）：`SELECT upper('a') OVER ()` → 保持既有文案拒绝（`tests/scalar_function_test.rs` R1/S2 断言不动、跑绿）。
- **E6 聚合行上下文 OVER**（R7）：聚合查询 HAVING 内 `COUNT(*) OVER () > 0` → 保持既有「OVER + aggregate」文案（`tests/aggregate_extension_test.rs` S3、`tests/aggregate_test.rs` S26 control 2 断言不动、跑绿）。
- **E7 HAVING/GROUP BY 守卫次序**（R7）：非聚合查询 `SELECT a FROM t HAVING COUNT(*) OVER () > 0` → 既有「HAVING … without aggregate functions」文案先行（`tests/aggregate_test.rs` S25 form 2 断言不动、跑绿）。
- **E8 上下文拒绝**（R7/R9）：窗口调用在 WHERE / GROUP BY 键 / 顶层 ORDER BY 键 / no-FROM SELECT / IN 子查询 → 各点名拒绝；聚合查询 + 窗口 SELECT 项 + GROUP BY → 既有 GROUP BY 守卫文案；隐式聚合与窗口混排（`SELECT COUNT(*), ROW_NUMBER() OVER () FROM t`，无 GROUP BY 的聚合查询含窗口项）→ 点名拒绝（窗口不作用于聚合输出，本阶段边界）。
- **E9 偏移参数**（R3）：`LAG(v, -1)`、`LAG(v, 'x')` → 点名拒绝（offset 须非负整数字面量）。
- **E10 帧参数**（R4）：`ROWS BETWEEN 'x' PRECEDING AND …`、`ROWS BETWEEN 1 PRECEDING AND 2 PRECEDING`（end 越过 start）→ 点名拒绝。
- **E11 内存预算**（R6）：`RTSQL_QUERY_MEMORY_BYTES` 足够小时窗口查询 → `query memory limit exceeded` + 53200；默认（未设置）行为不变。
- **E12 MS61 翻转**（R2）：`tests/aggregate_extension_test.rs` S1（纯聚合带 OVER）、S2（混排裸列）、S3（HAVING 聚合 OVER 保持拒绝）——S1/S2 改写为生效断言（S3 原样保留）；`tests/e2e_test.rs` ROW_NUMBER 0A000 断言改写为生效断言。
- **E13 顶层 NULLS 限定词**（R9）：`SELECT id FROM t ORDER BY id NULLS FIRST` → 计划期点名拒绝（当前静默忽略——先行测试 RED 观察）。

## 明确不做（Non-goals，全部点名拒绝，不静默忽略）

- `QUALIFY` 子句。
- `WINDOW` 子句（命名窗口）与 `OVER <name>` 引用。
- `GROUPS` 帧。
- 带偏移的 `RANGE` 帧（`RANGE` 仅支持 `UNBOUNDED PRECEDING` 到 `CURRENT ROW`）。
- 清单之外的窗口函数（`NTILE`、`FIRST_VALUE`、`CUME_DIST` 等）。
- 窗口查询与 `GROUP BY` / `HAVING`（聚合输出上的窗口）组合。
- 真子查询（IN/EXISTS/标量）与 no-FROM SELECT 中的窗口调用。
- `NULLS FIRST/LAST` 的排序实现（只点名拒绝，不实现该排序语义）。

## Gate 1 记录

- BDD 缺口扫描完成（上节）；场景草图存在（上节）。
- 需求与范围批准：goal 派发授权声明（autopilot 转载用户指令原文）「本 goal 指令构成本次执行中全部『用户批准』检查点的批准（含 Gate 1 需求/BDD/场景/范围/change 获批、计划获批与 Gate 2 通过后的 ready 置位）；批准不降低检查标准；任何扩大 goal 范围或改变验收边界的选择视为未批准」。函数清单按 MS64 Scope 默认清单确认（条目原文「默认即上面的清单」）。
- MS64 Split signals 保持有效：差分测试出现需逐项裁定的与 SQLite 分歧 → 停止并回报（已写入 Iteration 000/001/002 差分任务的 Stop when）。
