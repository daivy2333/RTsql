# Proposal — MS63 声明式 CHECK 约束

- Change: `ms63-declarative-check-constraint`
- Milestone: MS63（Status: ready；Consumes I108、I112 的 CHECK 部分）
- 分支: `changes/ms63-declarative-check-constraint`（调度器基于 master b52871a 预建）

## 需求来源与授权

用户 goal 原文（autopilot 派发注入）：「开始计划实施ms63吧，要求遵守各种规范，中途发现的iss按照规范在当前change规划iter解决」。

Gate 1（需求、BDD、场景、范围和 change 获批）由 autopilot 派发的授权声明覆盖，视为已批准（非跳过）：授权范围为 milestone MS63 条目的 Scope / Non-goals / Split signals；超出该范围的方案视为扩大 goal 范围、未批准。Scope 内列出的待裁定项由本计划按全局最优解裁定（见下节），milestone 已写明默认值且无更优理由时采用默认值。

本次是规划派发：Plan 完成后终止，不调用 Act；实施阶段发现的缺陷由后续派发按公共规则 › 轻量工作 最小成本路径并入本 change 增补 Iteration。

## 需求

`CHECK` 约束可用：

1. 建表时声明的**列级与表级** `CHECK` 写进库文件（catalog 表行），之后所有经引擎写路径的写入（INSERT、UPSERT、INSERT … SELECT、UPDATE 含无 WHERE 全表、CALL `write_row`）都执行它。
2. 违反时报点名错误并指出**约束与违反值**；错误分类携带 SQLSTATE `23514`（裁定 4）。
3. `ALTER TABLE ADD COLUMN` 带 `CHECK`：先校验存量行（PostgreSQL 语义），不满足则报错；满足则约束随列持久化生效。
4. 约束随库文件持久化：关闭重开后恢复生效；`rtsql schema`、`rtsql dump` 渲染约束，`rtsql restore` 重建后约束生效。
5. 表达式结果为 UNKNOWN（NULL 参与）时视为满足。
6. 解析或绑定失败的持久化文本（仅可能由 sqlparser 升级引入）：拒绝该表写入并点名（错误带约束名与原因），库仍可打开，读不受影响——「声明要么生效、要么点名拒绝」基线（MS61）扩展到约束。

## 需求阶段裁定项（goal 注入授权范围内，全局最优解）

### 裁定 1：约束命名（`CONSTRAINT name`）——支持

- **选择**：表级 `CONSTRAINT name CHECK (expr)` 采用用户名（重复约束名建表时点名拒绝）；列级 CHECK 与未命名的表级 CHECK 自动生成稳定名 `<table>_<col>_check`（多列/表级形态用 `<table>_check` 起底，重名追加序号消歧）。
- **理由**：sqlparser 0.44 表级臂原生携带 `Option<Ident>` 名（零解析成本）；错误合同要求「指出约束」，稳定可引用的约束身份是前提；`rtsql schema`/dump 渲染与往返需要名字保形。
- **被替代方案**：(a) 忽略用户名、全部自动命名——丢弃用户声明即不诚实（MS61 基线）；(b) 不设名字、错误以表达式文本指认——同一表达式两处声明无法区分，错误信息冗长。

### 裁定 2：`DROP COLUMN` 删到被 CHECK 引用的列——连带删除约束（CASCADE 语义）

- **选择**：删除列时，引用该列的 CHECK 一并从目录与内存布局移除；不引用该列的 CHECK 保留。引用判定按持久化文本的列引用集合（AST 级判定），编译失败（损坏文本）的约束同样按文本判定并随被删列移除。
- **理由**：本 change 沿用 milestone Non-goals——`ALTER TABLE ... DROP CONSTRAINT` 保持点名拒绝，即不存在解除单条约束的通道。若 `DROP COLUMN` 对被引用列点名拒绝（RESTRICT），该列成为「无通道可解除约束的不可删列」，表被锁死；若保留约束，后续每次写入被永久拒绝，表被砖化。连带删除是被删列语义的自然延伸（列消失，以其为参照的约束主体消失），与 PostgreSQL CASCADE 行为一致，不构成「声明静默不生效」（约束的主体已不存在）。DROP 结果不设通知通道（RTsql 无 notice 面），语义记录于本文件与 design。
- **被替代方案**：(a) 点名拒绝（RESTRICT）——制造不可解开的锁死状态；(b) 保留约束——每次写入点名失败，表不可写。两者都比连带删除更差。本裁定不触发 Split signals（是 Scope 内明示的裁定项，不需要独立里程碑承载独立需求裁定）。

### 裁定 3：约束表达式允许的语法范围——编译面语法域 + 点名拒绝子查询与非确定性函数

- **选择**：CHECK 表达式按现有值表达式编译面（planner `build_expression` / WHERE 谓词同源）编译，额外在提取时点名拒绝：
  - 子查询（`Expr::Subquery` / `Expr::Exists` / IN 子查询形态）；
  - 非确定性函数（当前标量注册表中即 `NOW()`；命名拒绝，未来注册表扩充时按同名单点收紧）；
  - 占位符（裸 `?`、`$N`、命名形态——DDL 内占位符既有拒绝面的 CHECK 补充）；
  - 外表限定的列引用（`t.col` 仅当 `t` 等于目标表名时接受）。
- 其余未支持构造按既有编译面自然拒绝（既有具名错误面不变）。
- **理由**：CHECK 是单表行不变量（2026-11-29 分析「CHECK 约束的两版取舍」结论）；跨表/跨库检查是外键或应用层职责（Non-goals：外键 I109）；非确定性函数使同一行的约束结果依赖求值时刻，违反约束语义的确定性；占位符使约束依赖语句参数。
- **被替代方案**：(a) 允许标量子查询做跨表检查——范围膨胀为外键半成品，违反 Non-goals；(b) 仅依赖编译面 catch-all、不加具名拒绝——错误信息不指认违规原因，违背「错误面可操作」。

### 裁定 4：违反时 SQLSTATE——23514（采用 milestone 默认值）

- **选择**：新增 `StorageError` 变体（`CheckViolation { table, constraint, detail }` 形态），违反错误点名约束名、表名与违反值（引用列的值渲染）；pipeline `storage_error_sqlstate` 单点映射 `23514`（PG `check_violation`）。
- **理由**：milestone 默认值，与 PG 一致；CHECK 是本 change 新交付的错误面，按「错误面可操作」特性给分类码。既有错误面（NOT NULL 等）不加分类（用户未点名，不扩大范围）。
- **被替代方案**：(a) 沿用无分类通道（sqlstate None）——丢失 PG 协议按类携带 SQLSTATE 的可操作性；(b) 顺带给 NOT NULL 补 23502——扩大范围，未获点名。

### 附带语义决定（记录于 design.md）

- 求值错误（如表达式内跨类型比较的 `TypeMismatch`）：点名约束的求值错误并拒绝写入（错误带约束名），不静默放行——与「要么生效、要么点名拒绝」一致。
- 列级与表级 CHECK 统一存为表行尾段的具名约束清单；`schema`/dump 渲染统一为表级 `CONSTRAINT name CHECK (expr)`（语义等价；与原 DDL 文本可能有形态差——同 MS62 隐式键渲染偏差先例，按语义面保真，dump→restore→dump 幂等）。
- 约束求值在写入前置门序中位于一般类型门之后（求值输入为类型完整、coerce 后的全宽行值），违反即整语句经既有事务回滚零副作用（与 NOT NULL 既有回滚语义同面）。

## 场景草图

前置约定：表存在性、列名、类型名均按既有计划期拒绝面；以下只列 CHECK 相关新增行为。每场景含前置状态、动作、可观察结果与失败边界。

| # | 前置 | 动作 | 可观察结果 | 失败边界 |
|---|---|---|---|---|
| S1 | 无表 | `CREATE TABLE t (age INT CHECK (age > 0))` | 建表成功；约束进 catalog | 表达式编译失败（S9）→ 计划期点名拒绝，零副作用 |
| S2 | S1 | `INSERT` 满足行（age=5） | 成功 | — |
| S3 | S1 | `INSERT` 违反行（age=-5） | 错误：点名约束 `t_age_check`、表 `t`、违反值 `age = -5`；SQLSTATE 23514；整语句零副作用（批量 INSERT 部分行违反同样经事务回滚全无） | — |
| S4 | S1 | `INSERT` NULL（age=NULL） | 成功（UNKNOWN 视为满足；NOT NULL 声明存在时 NOT NULL 门先行拒绝） | — |
| S5 | 表级 `CONSTRAINT chk CHECK (a > b)`，a,b INT | `INSERT (2,1)` 成功；`INSERT (1,2)` 违反点名 `chk` | 成功/错误 | — |
| S6 | S1 表 | 关闭重开库 | `INSERT` 违反行仍被拒绝（约束随 catalog 恢复） | 存量文本损坏（不可达产生，升级场景）→ 该表写入计划期点名拒绝，库可打开、读不受影响 |
| S7 | S1 表 | `UPDATE` 使行违反 | 错误点名约束与违反值，行保持原值；无 WHERE 全表 UPDATE 同面（任一行违反 → 整语句回滚） | — |
| S8 | S1 表 | UPSERT 插入臂违反 → 拒绝；DO UPDATE 合并行违反 → 拒绝；DO NOTHING 不求值不写 | 成功/错误 | — |
| S8b | S1 表 | `INSERT … SELECT` 源行违反 | 整语句拒绝（归一后经 Insert/Upsert 执行器同门） | — |
| S8c | S1 表 | CALL 操作 `write_row` 写违反行 | 拒绝（与 SQL INSERT 同门） | — |
| S9 | 无表 | `CREATE TABLE t (a INT CHECK (a IN (SELECT …)))` / `CHECK (NOW() < x)` / `CHECK (?)` / `CHECK (u.a > 0)`（u 为外表） | 建表计划期点名拒绝：子查询 / 非确定性函数 / 占位符 / 外表限定 | — |
| S10 | S1 表 | `rtsql schema t` / `rtsql dump` | 约束渲染为 `CONSTRAINT "t_age_check" CHECK (age > 0)`；dump→restore 重建后 S3 行为恢复；dump→restore→dump 幂等 | — |
| S11 | 有存量行的表（含满足/违反行） | `ALTER TABLE t ADD COLUMN c INT CHECK (c > 0)` | 存量行按「旧宽行 + 新列 DEFAULT/NULL 填充」求值：全满足 → 成功且约束生效；任一违反 → 点名错误，零副作用（目录与布局不变）；空表 → 成功 | — |
| S12 | S1 表 | `ALTER TABLE t DROP COLUMN age` | DROP 成功；`t_age_check` 连带移除（裁定 2）；不引用该列的其他 CHECK 保留并继续生效 | — |
| S13 | 无 CHECK 表（旧库现场） | 全部既有行为 | 逐字节不变（无 CHECK 的表不进入任何新门；空约束清单零开销） | MS63 不承担旧库文件兼容工程（用户 2026-11-29 裁定沿用；缺段读取为空清单） |
| S14 | S1 表 | 语句取消 / 显式事务内失败 | 沿既有事务收尾语义（CHECK 门在写入前，取消域内无行写入；事务内失败回滚本语句） | — |
| S15 | 重复约束名 | `CREATE TABLE t (a INT, CONSTRAINT c CHECK (a > 0), CONSTRAINT c CHECK (a < 9))` | 计划期点名拒绝重复约束名 | — |
| S16 | CHECK + 既有约束组合 | NOT NULL + CHECK、UNIQUE + CHECK、AUTOINCREMENT + CHECK 同表/同列声明 | 既有门序保持（NOT NULL → 键位 → UNIQUE → 类型门 → CHECK）；全部生效 | — |
| S17 | S1 表 | 经 PG 网络协议 / 交互会话写违反行 | 错误按类携带 SQLSTATE（既有渲染面；SQLSTATE 23514 单点新增） | — |

## 明确不做（Non-goals，承 milestone）

- 操作版 CHECK（应用级断言，与声明式并存，未排期）。
- 外键（I109）。
- `ALTER TABLE ADD CONSTRAINT` 与 `DROP CONSTRAINT`（保持点名拒绝——本 change 不新增解除单条约束的通道；被引用列经裁定 2 的连带删除通道退出）。
- `ADD COLUMN` 带 PRIMARY KEY / UNIQUE / FOREIGN KEY（I112 其余部分，受 I107、I109 约束）。
- 非 INT 键编码（I107）、窗口函数（MS64）。
- 旧库文件兼容工程（缺段自然读空，不做迁移与格式版本化）。
- `__tables` / `__columns` 系统表暴露约束清单（自省面由 schema/dump 渲染承载）。
- 列级/表级声明形态的文本保真渲染（统一表级渲染，语义保真）。
- 既有 NOT NULL 等错误面的 SQLSTATE 补分类。
