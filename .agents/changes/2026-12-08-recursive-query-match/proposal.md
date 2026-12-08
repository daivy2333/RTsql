# Proposal — 2026-12-08-recursive-query-match（MS67：递归查询与外键 MATCH 声明点名拒绝）

- Milestone: MS67（`.agents/docs/milestones/MS67-recursive-query.md`，Status: ready）
- Consumes: ISS69（WITH RECURSIVE 能力缺失）、ISS82（FK MATCH 族声明计划期点名拒绝缺口）
- 依据：goal 注入（2026-12-08）——MS67 范围内阶段推进的显式授权（公共规则 › 阶段边界 autopilot 例外）。Gate 1 按 MS67 条目 Scope 与 Non-goals 视为用户已批准；Scope 中标注「需求阶段裁定」的决策点按公共规则 › 行为约束 goal 派发条款取全局最优解，本文「需求阶段裁定」节逐项记录所选方案、理由与被替代方案。批准不降低检查标准。
- 基点：master@5ae0757；分支 `changes/2026-12-08-recursive-query-match`。

## 需求

### 交付一：WITH RECURSIVE 递归查询（ISS69）

- R1 `WITH RECURSIVE <名> [(列别名)] AS (<锚点> UNION [ALL] <递归部分>) <外层查询>` 端到端可用：锚点部分先执行，递归部分迭代执行，结果与 SQLite 一致（差分验证）。
- R2 `UNION`（去重）形态在不动点停止：全局去重集锚定于锚点行，已产出行不再重入队列；成环输入有确定结果（首现序行集）。
- R3 递归执行纳入每语句查询内存预算：工作行、增量行、累计结果行与去重集全部入账；超限按既有 `QueryMemoryExceeded`（SQLSTATE 53200）整句失败，零副作用。`UNION ALL` 在成环输入上的上限即该预算（见裁定）。
- R4 `EXPLAIN <含递归 CTE 的查询>` 输出递归算子（确定性渲染）。
- R5 既有通道可用：外层派生表包裹、JOIN 基座、CTAS 物化源、INSERT SELECT 源、真子查询引用外层递归 CTE、同一语句内多定义（普通 CTE 引用递归 CTE 嵌入其计划）。
- R6 递归部分的边界面计划期点名拒绝（0A000）：递归部分内聚合 / 窗口 / HAVING / DISTINCT / 嵌套集合操作；自引用不在递归部分顶层 FROM/JOIN 位置（进入子查询容器或派生表）；自引用数 ≠ 1；定义级 ORDER BY / LIMIT / OFFSET / FETCH；递归体顶层运算符非 UNION 族。锚点自引用维持既有拒绝（`CTE '<名>' cannot reference itself`）。
- R7 `WITH RECURSIVE` 关键字对内容非递归的定义宽容（SQLite 对齐）：逐定义判定——体为 `UNION` 形态且递归部分恰一次自引用才走递归执行，否则按既有非递归 CTE 通道处理；`WITH RECURSIVE t AS (SELECT 1)` 成功。
- R8 与 SQLite 的差分测试：真实 rusqlite 内存库对同一递归查询行集比较（归一化后），白名单外分歧即失败。

### 交付二：外键 MATCH 族声明计划期点名拒绝（ISS82）

- R9 `FOREIGN KEY … REFERENCES … MATCH FULL` / `MATCH PARTIAL` / `MATCH SIMPLE` 声明（列级内联、表级、前置 `ON DELETE`/`ON UPDATE` 动作组合）计划期点名拒绝：SQLSTATE 0A000、报错点名拼写（`FOREIGN KEY MATCH FULL` 等）、零副作用（表不创建）。
- R10 无 MATCH 或 MATCH 不构成 FK 声明的语句行为不变：解析成功语句逐字节不变；今天按通用 Parse error 失败的非 FK 上下文 MATCH 拼写维持通用 Parse error。
- R11 文档一致：`README.md`、`README.zh-CN.md` 计划期点名拒绝清单与 `rtsql-docs/SKILL.md` 的拒绝面描述补上 FK `MATCH` 族；递归 CTE 从「拒绝面」改入「读面能力」。

## 场景草图（BDD）

格式：前置状态 → 动作 → 可观察结果；【边界】为失败/限制面。

### 递归查询

- S1（Happy，R1/R7）空库 → 建表 `edges(src INT, dst INT)` 插入链 1→2→3 → `WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT dst FROM edges JOIN walk ON src = walk.n) SELECT n FROM walk` → 返回 `[1, 2, 3]`（首现序），不动点停止。
- S2（Happy，R1）锚点 + 递归部分引用基表与 CTE 各一（图遍历）→ 行集与 SQLite 差分一致（递归查询差分套件）。
- S3（Happy，R2）成环输入（1→2→3→1）`UNION` 形态 → 迭代在去重集收敛处停止，返回去重后行集（首现序），不发散。
- S4（Happy，R5）同一 S2 查询分别经 `FROM (SELECT * FROM walk) d` 派生表、`walk JOIN edges`、CTAS、`INSERT INTO t SELECT ... FROM walk`、`WHERE id IN (SELECT n FROM walk)`、多定义 `WITH RECURSIVE walk AS (...), other AS (SELECT * FROM walk)` 消费 → 各通道结果与直接消费一致。
- S5（组合，R4）S1 查询包 `EXPLAIN` → 文本输出含 `RecursiveCte`（确定性渲染），执行零副作用。
- S6（Sad，R6）递归部分带聚合（`SELECT count(*) FROM walk`）、HAVING、DISTINCT、窗口函数、嵌套集合操作 → 各自计划期点名拒绝（0A000），消息点名递归 CTE 名。
- S7（Sad，R6）递归部分零次或多次自引用；自引用出现在子查询/派生表内；锚点自引用；定义级 `ORDER BY`/`LIMIT`；递归体顶层 `INTERSECT`/`EXCEPT` → 各自计划期点名拒绝。
- S8（Sad，R6）`WITH` 出现在子查询内（含 `WITH RECURSIVE`）→ 维持既有拒绝（`WITH inside a subquery is not supported`，Non-goal 不变）。
- S9（边界，R3）`UNION ALL` 形态 + 成环输入 + 配置查询内存上限 → 迭代在工作行/结果行入账超限时 `QueryMemoryExceeded`（53200）整句失败；同输入 `UNION` 形态正常收敛（对照）。
- S10（Edge，R7）`WITH RECURSIVE` 但全部定义非递归 → 全部按非递归通道成功。
- S11（Edge，R1）列别名列表（`WITH RECURSIVE q(id, parent) AS ...`）→ 输出列名取别名；别名数 ≠ 定义列数 → 既有计数不符点名拒绝；无别名列表 → 列名取锚点输出名。
- S12（Edge，R1）空锚点（锚点选择 0 行）→ 结果 0 行，递归不执行（一次锚点执行、零次递归迭代）。
- S13（兼容，R7/R10）不含 WITH 的全部既有查询、非递归 WITH 既有测试（`tests/cte_test.rs` 其余用例）、plan cache 行为零回归；`tests/cte_test.rs` R3-S1（`WITH RECURSIVE` 关键字拒绝）按 R7 改写。

### FK MATCH 点名拒绝

- S14（Sad，R9）表 `p(id INT PRIMARY KEY)` 存在 → `CREATE TABLE c(id INT PRIMARY KEY, p_id INT, FOREIGN KEY (p_id) REFERENCES p(id) MATCH FULL)` → 错误点名 `FOREIGN KEY MATCH FULL`、SQLSTATE 0A000；随后同名列建表成功（表未创建，零副作用）。列级内联、`MATCH PARTIAL`、`MATCH SIMPLE`、`ON DELETE CASCADE MATCH FULL` 组合同面。
- S15（Sad，R10/兼容）`SELECT * FROM t WHERE body MATCH 'x'`（非 FK 上下文）→ 维持今天通用 Parse error；`FOREIGN KEY (p_id) REFERENCES p(id)`（无 MATCH）→ 建表成功，FK 能力面零回归。
- S16（Happy，R11）三处文档的点名拒绝清单含 MATCH 族拼写，与实际拒绝面一致。

## 需求阶段裁定（goal 授权，全局最优；理由与被替代方案）

1. **UNION 去重与循环检测的默认行为** → 选定：`UNION` 全局去重集（锚点行入集），已见行不重入队列不重复产出 → 天然不动点终止，成环输入确定性收敛。被替代：显式循环检测器（新机制，超出里程碑「无需独立循环检测设计」的边界）；深度上限计数器（同上，且语义不如去重集精确）。与 SQLite 可观察行为一致，差分可验。
2. **UNION ALL 在成环输入上的上限（深度或行数）** → 选定：行数/内存上限经既有每语句查询内存预算承载（S9），无新增深度常数。理由：里程碑 Outcome 已声明「递归执行受每语句查询内存预算约束」；独立预算或深度限制是 Split signal（拆出条件）。被替代：固定迭代深度上限（新增魔法常数，且预算已给出确定失败面）。文档如实注明：成环输入请用 `UNION` 形态（SQLite 同类指引）。
3. **列类型推断** → 选定：不做计划期类型推断，递归 CTE 引用段类型保持未知（`TypeSlot::Unknown`），值类型由执行承载——与非递归 CTE/DerivedScan 通道现状一致。列名取列别名列表，缺省取锚点输出名。被替代：从锚点 SELECT 项推断声明类型（新机制，无非必须；差分不依赖声明类型）。
4. **递归部分内的聚合** → 选定：点名拒绝（默认，含窗口/HAVING/DISTINCT/嵌套集合操作同面）。理由：SQLite 同拒聚合；RTsql 无逐迭代聚合语义，静默忽略即静默错误结果。被替代：逐迭代聚合实现（语义面大、差分负担重、非依赖方所需）。
5. **显式 MATCH SIMPLE** → 选定：与 FULL/PARTIAL 同面点名拒绝，报错点名具体拼写。理由：里程碑默认；RTsql 已交付 FK 空值豁免即 MATCH SIMPLE 默认语义，显式拼写静默接受等于无效标记，诚实化原则下与 SET DEFAULT/DEFERRABLE 同面点名优于静默。被替代：SIMPLE 静默接受（与既交付语义等价但违反同面点名清单一致性）；SIMPLE 单独点名接受（报错清单出现双面，文档负担无收益）。

附加（同属 Scope 内边界面的默认裁定，理由同 4/5 的诚实化原则）：

6. 定义级 ORDER BY/LIMIT/OFFSET/FETCH 在递归定义上点名拒绝——SQLite 中它是遍历控制语义（MS67 Non-goal 显式排除），静默丢弃会让「用 LIMIT 限深」的 SQLite 用法无声失效。
7. 自引用仅可出现在递归部分顶层 FROM/JOIN 基座（SQLite 同约束：递归表不得入子查询）；实现面即拒绝 RecurseRef 进入子查询容器/派生表子树。

## 明确不做（Non-goals，继承 MS67 条目）

- 多个 CTE 相互递归（互相引用成环）；子查询内与嵌套定义内的 `WITH`（含 `WITH RECURSIVE`）。
- SQLite 特有 `ORDER BY`/`LIMIT` 遍历顺序控制语义。
- `MATCH FULL` 语义实现（写路径 NULL 豁免规则、目录持久化——ISS82 能力面，依赖方无此需求）。
- MATCH 穿过 sqlparser 的 token 级改写（调查实证其无法承载点名信息，见 design D5——不实施改写，不升级不定制 sqlparser）。
- sqlparser 升级或 fork。

## Gate 1 记录

- BDD 缺口扫描：完成（Happy S1-S5、Sad S6-S8/S14/S15、Edge S10-S12、组合 S4-S5/S13、错误/超时/取消/兼容 S9/S13/S15）。
- 场景缺口处理：需求阶段裁定五项 + 附加两项按 goal 授权取全局最优（上文裁定节，逐项记录被替代方案）；其余以 MS67 Scope/Non-goals 为边界，无未决缺口。
- 用户批准：goal 注入构成 MS67 Scope 与 Non-goals 范围内的 Gate 1 批准（autopilot 例外）；超出该范围的工作（Split signals 触发）停止并回报。
