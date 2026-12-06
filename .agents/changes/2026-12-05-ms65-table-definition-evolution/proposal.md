# MS65 表定义演进 — Proposal

- Change: `2026-12-05-ms65-table-definition-evolution`
- Branch: `changes/2026-12-05-ms65-table-definition-evolution`（基点 `master` 提交 `8de9e69`）
- Milestone: MS65 表定义演进（Status: ready，硬前置 MS66 已交付——收尾合并 `4e82aaf`）
- Gate 1: PASS（本 change 由 autopilot 按用户 goal 指令派发；用户 goal 指令构成本次执行中 Gate 1「需求、BDD、场景、范围与 change 获批」的批准——批准不降低检查标准。BDD 场景缺口扫描已完成，需求阶段待裁定项全部按里程碑条目写明的默认值裁定并在「默认假设」节记录裁定与依据，用户显式接受的缺口无——全部缺口经默认假设补齐。原话锚点：goal「继续规划实施 ms66……」后被用户 2026-12-05 新指令「处理遗留事项，然后继续做 ms65 吧，要求不变」替代指向本 change；「要求不变」= 遵守项目全部规范。执行中发现的 iss 按同一指令精神并入当前 change 规划 Iteration 承载——规划期未发现需要并入的 iss（ISS67/ISS68 是本 change 消耗的缺陷记录，规划期以消费关系覆盖）；2026-12-05 用户文档同步执行者实跑发现实质缺陷（无显式主键表首列单列 UNIQUE 声明不被强制），经本 plan 独立复核确认（读码 `table_manager.rs:1391`/`:1422` 守卫 + CLI 探针 RED 复现，证据见 S29 与 design D17）后按并入指令并入为 R17/S29/A13/T16/Iteration 003；该缺陷不登记 Issue，收尾时由用户指令处置）

## 背景

`ALTER TABLE` 目前是单操作白名单（AddColumn / DropColumn）：`RenameTable`、`AddConstraint`、`DropConstraint` 全部落计划期拒绝臂（`src/parser/planner/ddl_dml.rs:2010-2015`，能力名由 `alter_operation_name` 给出，`ADD CONSTRAINT` / `DROP CONSTRAINT` / `RENAME` 已有名）。`FOREIGN KEY` 在建表计划期点名拒绝（列级 `ddl_dml.rs:1188`、表级 `:1591`）；`ADD COLUMN` 的约束声明矩阵里 UNIQUE / FOREIGN KEY / PRIMARY KEY 各自点名拒绝（`:1773-1804`），CHECK 已随 MS63 放开（收集 + 编译 + 存量行校验）。

MS63 交付的声明式 CHECK 基座（`StoredCheck` 目录尾段、`CompiledCheck` 计划期编译、五写口 `evaluate_check_gate` 求值门、`ALTER TABLE ADD COLUMN` 带 CHECK 存量行校验、`DROP COLUMN` 连带删约束）与 MS66 交付的非 INT 键编码（全部可键控类型主键/UNIQUE、派生键 + 回表核验、`search_all` 全候选 + `key_columns_match` 比对、世代 2 派生入口）是本 change 直接复用的机制基座。依赖方 ewf 的规则版本迁移需要：已有表增删 CHECK、表名原子切换、以及数据库层外键（ISS67 / ISS68 是它的 P0 能力缺失登记）。

约束执行现状：UNIQUE 已在全部写口生效（MS66）；CHECK 同面（MS63）；FOREIGN KEY 完全不存在（声明期拒绝，无目录承载、无执行、无渲染）。

## 目标

表定义可以在建表之后演进：已有表能增加和删除 CHECK 约束、声明外键、重命名；`ALTER TABLE ADD COLUMN` 能带 `PRIMARY KEY`、`UNIQUE`、`FOREIGN KEY`。约束与外键在全部写入口生效并随库持久化；重命名由一条语句完成、不搬数据；引用被改名表的视图定义随改名更新。外键与 `ADD COLUMN` 带约束的键类型以 MS66 交付的键类型清单为限。

条目 Non-goals 中「DECIMAL、BLOB 等」括注早于 MS66 交付：MS66 已放开全部可键控类型（TEXT、DECIMAL、BLOB、Float、Bool、Date、Timestamp）作主键与 UNIQUE。按派发裁定，以 MS66 交付的键类型清单为准（含 DECIMAL、BLOB），不改里程碑条目正文，此处记一笔。

## 需求

| ID | 需求 |
|---|---|
| R1 | `ALTER TABLE … ADD CONSTRAINT <名> CHECK (<expr>)` 可用：先校验存量行，不满足报错且表不变；与既有约束重名点名拒绝；表达式编译拒绝面与建表期一致 |
| R2 | `ALTER TABLE … DROP CONSTRAINT <名>` 可用：按名删除 CHECK 约束；约束不存在点名拒绝；零数据面副作用，其余约束保留 |
| R3 | 经 `ADD CONSTRAINT` 加入的约束与建表期约束行为无差别：全部写口（INSERT / UPSERT / UPDATE / INSERT … SELECT / CALL `write_row`）执行、`schema`/`dump` 渲染、`restore` 重建生效、关闭重开保持 |
| R4 | 约束增删在语句边界持久：成功后关闭重开保持；失败零副作用可重试 |
| R5 | 单库外键声明可用：CREATE TABLE 列级与表级 `FOREIGN KEY … REFERENCES … (…)`，处置策略支持 `RESTRICT`、`NO ACTION`、`CASCADE`、`SET NULL`（ON DELETE 与 ON UPDATE 各自声明）；越界形态点名拒绝（A2–A5） |
| R6 | 子表写口引用检查：INSERT / UPSERT / UPDATE / INSERT … SELECT / CALL `write_row` 写入子行时，非 NULL 的 FK 值必须在父表被引用列存在（NULL 豁免按 A3）；违反报 23503 并点名约束与违反值，零副作用 |
| R7 | 父行 DELETE / UPDATE 引用检查与处置：`RESTRICT` / `NO ACTION` 存在引用行时拒绝（23503）零副作用；`CASCADE` 级联删除引用子行（含多级与自引用链，循环安全）；`SET NULL` 将引用子行的 FK 列置 NULL（子列 NOT NULL → 报错整语句回滚）；引用检查在 MVCC 可见性下进行（A12 裁定：与既有语句快照纪律同面） |
| R8 | FK 持久化面：目录尾段持久、关闭重开保持、崩溃恢复一致、`schema`/`dump` 渲染 FOREIGN KEY、`restore` 重建生效；被引用父表 `DROP TABLE` / `TRUNCATE` 点名拒绝（A7）；FK 键列 `DROP COLUMN` 点名拒绝 |
| R9 | `ALTER TABLE … RENAME TO <新名>`：目标名已存在拒绝且零副作用；成功后旧名不存在（查询 42P01）、新名指向原数据与索引（数据页、树根、页链全部不动——零数据搬移）；同名 no-op（A8） |
| R10 | RENAME 引用同步：引用该表的视图定义同步更新（catalog 行与内存注册表；改名后视图可查询且结果一致）；CHECK 约束文本中的表限定引用改写；子表 FK 声明中的父表名改写；`schema`/`dump` 渲染新名 |
| R11 | RENAME 失败或崩溃后旧名与新名恰有一个存在：WAL 意图记录 + 恢复收敛（D10）；语句边界持久、关闭重开保持 |
| R12 | `ALTER TABLE ADD COLUMN` 带 `PRIMARY KEY` / `UNIQUE`：先检查存量行，不满足报错且表不变；通过后唯一索引回填、PK 身份迁移（带 PK 时）、写口唯一性生效、持久化往返 |
| R13 | `ALTER TABLE ADD COLUMN` 带 `FOREIGN KEY`：先检查存量行引用存在性，不满足报错且表不变；通过后声明登记、写口生效、持久化往返 |
| R14 | 计划缓存与 schema 版本失效与既有 DDL 臂一致：执行后全清 + 版本戳递增；预编译语句与缓存计划透明重规划，旧计划不复活 |
| R15 | 错误面：FK 违反 SQLSTATE 23503 点名约束与值；CHECK 违反沿用 23514；删除不存在约束、加重名约束走既有 `InvalidConstraint` 通道点名（与建表期重名同面）；越界声明（SET DEFAULT / MATCH / DEFERRABLE / 引用目标不满足 / ADD CONSTRAINT 带 UNIQUE/PK/FK）能力名点名拒绝零副作用 |
| R16 | `RENAME TO` 与 SQLite 差分对照（语义一致子集场景行为一致）；legacy fixture 期望同步；收尾验证按全量档（M19 分批串行——本 change 新增 FK 目录尾段属 catalog 格式触面） |
| R17 | 无显式主键表首列声明的单列 `UNIQUE`（列级与表级单列折叠同面）被强制：任意可键控类型首列的重复写被各写口拒绝（Duplicate key）、NULL 豁免、关闭重开保持、`restore` 重建生效、UPSERT 冲突目标生效；INT 首列既有隐式主键强制面、非首列与组合 UNIQUE 既有强制面逐字节不变；存量库（修复前创建）直接打开不追溯强制（A13） |
| R18 | 目录变长更新的提交点刷盘不留 torn-flush 暴露窗（2026-12-06 并入缺陷）：`update_field_in_chain` 变长形态家族（`append_secondary_index` / `publish_narrowed_table_row` / `update_table_checks_ddl`）在提交点两相刷盘的任意中途崩溃后重开，表行要么保持语句前状态、要么保持语句后状态（D20 删除页后置序），不出现表定义丢失；就地形态、崩溃于成功返回后的既有行为与 `insert_table` 纯追加路径逐字节不变 |
| R19 | 深层 CHECK 表达式不使进程崩溃（2026-12-06 Iter004 Review 并入缺陷）：CHECK 表达式嵌套深度超过上限（A14）时计划期点名拒绝（`UnsupportedExpression` 0A000 通道，错误点名约束、表与上限并指路 IN 改写），进程不因栈溢出 abort；声明面覆盖 CREATE TABLE CHECK 与 `ADD CONSTRAINT CHECK` 两通路及写路径约束编译面；上限内表达式（含浅链控制面）编译、求值、持久化行为逐字节不变 |

## 场景草图

### S1 ADD CONSTRAINT 成功路径
- 前置：非空表 `t`，存量行全部满足目标 CHECK。
- 动作：`ALTER TABLE t ADD CONSTRAINT c1 CHECK (…)`；随后 INSERT 违反行、UPDATE 制造违反。
- 结果：加约束成功；此后违反写被拒（23514 点名 `c1` 与违反值）、满足写正常。
- 边界：自动命名（`<table>_check` 占用追加 `_2`）与具名同面。

### S2 ADD CONSTRAINT 存量行违反
- 前置：非空表 `t`，存量有违反目标 CHECK 的行。
- 动作：`ALTER TABLE t ADD CONSTRAINT c2 CHECK (…)`；随后任意读。
- 结果：报错点名约束与违反值（沿 ADD COLUMN 带 CHECK 先例的错误面），表 schema 与数据零变化；空表加约束直通。
- 边界：UNKNOWN（NULL）满足；失败后可重试。

### S3 ADD CONSTRAINT 重名
- 前置：`t` 已有约束 `c1`（建表期或 ALTER 期加入）。
- 动作：`ALTER TABLE t ADD CONSTRAINT c1 CHECK (…)`。
- 结果：计划期点名拒绝（`InvalidConstraint`，与建表期重名同文案族），零副作用。

### S4 ADD CONSTRAINT 表达式编译拒绝
- 前置：表 `t` 存在。
- 动作：分别加含子查询 / `NOW()` / 占位符 / 外表限定列 / 未知列的 CHECK。
- 结果：逐条计划期点名拒绝（与建表期四类拒绝同面 + 未知列 42703），零副作用。

### S5 DROP CONSTRAINT 成功
- 前置：`t` 有约束 `c1`、`c2`。
- 动作：`ALTER TABLE t DROP CONSTRAINT c1`；随后制造 `c1` 形与 `c2` 形的写。
- 结果：删除成功；`c1` 形写不再被拒，`c2` 形写仍被拒；`schema` 渲染只剩 `c2`。
- 边界：列级自动名约束同面可删。

### S6 DROP CONSTRAINT 不存在
- 前置：`t` 无约束 `nope`。
- 动作：`ALTER TABLE t DROP CONSTRAINT nope`。
- 结果：点名拒绝零副作用；`IF EXISTS` 修饰按 A12 点名拒绝。

### S7 约束持久化往返
- 前置：`t` 经 ADD CONSTRAINT 加入 `c1`，有数据。
- 动作：`close()` 重开；INSERT 违反 / 满足各一条；`rtsql dump` → `rtsql restore` 到新库；重放同样写。
- 结果：两种往返后约束仍执行、渲染含 `CONSTRAINT "c1" CHECK (…)`、restore 重建生效。
- 边界：语句崩溃边界不留半状态（目录节写入沿 catalog-first + 补偿先例）。

### S8 FK 声明面
- 前置：父表 `p(id INT PRIMARY KEY, v TEXT)`；子表候选列类型各异。
- 动作：列级与表级 FK 声明成功路径；父列无 PK/UNIQUE 声明；引用列数不一致；类型不一致；`ON DELETE SET DEFAULT`；`MATCH` 子句；`DEFERRABLE`；引用不存在父表。
- 结果：成功路径建表成功且渲染含 FOREIGN KEY；各越界形态逐条计划期点名拒绝（能力名 / 引用目标指因），零副作用。
- 边界：自引用（同表）声明允许。

### S9 子行插入引用检查
- 前置：`p(id INT PRIMARY KEY)`、`c(id INT, pid INT REFERENCES p(id))`。
- 动作：INSERT 引用存在 / 不存在 / NULL / 复合 FK 部分 NULL。
- 结果：存在成功；不存在 23503 点名约束与违反值、零副作用；NULL 豁免（MATCH SIMPLE，任一 FK 列 NULL 即豁免）。
- 边界：非 INT（TEXT）键列同语义（MS66 派生键 + 回表核验）。

### S10 子行写口全覆盖
- 前置：S8/S9 的父表与子表。
- 动作：UPSERT（DO NOTHING / DO UPDATE / REPLACE）、UPDATE 改 FK 列为缺失值、INSERT … SELECT 引入缺失值、`CALL write_row` 同形。
- 结果：每条写口同一引用检查语义；违反零副作用、整语句回滚。
- 边界：批量写中途违反整语句回滚。

### S11 父删除 RESTRICT / NO ACTION
- 前置：`c` 有引用 `p(id=1)` 的行。
- 动作：`DELETE FROM p WHERE id=1`（两种策略各一）；`DELETE FROM p WHERE id=2`（无引用）。
- 结果：有引用拒绝 23503 零副作用；无引用成功；`RESTRICT` 与 `NO ACTION` 行为一致（即时检查，无延迟语义——A4）。

### S12 父删除 CASCADE
- 前置：三级链 `a ← b ← c`（各自 ON DELETE CASCADE）+ 自引用表 `s(pid REFERENCES s(id))` 树。
- 动作：删除 `a` 的一行 / `s` 的中间节点。
- 结果：级联逐层删子行；自引用链级联到叶；循环引用（若可构造）不无限递归；级联子行的自身 FK 处置逐层生效；整语句一个事务，中途错误全回滚。
- 边界：级联删除走与显式 DELETE 相同的写路径（墓碑、索引清理、约束执行）。

### S13 父删除 SET NULL
- 前置：`c.pid REFERENCES p(id) ON DELETE SET NULL`，子行有引用。
- 动作：删除父行；变体：子表 `pid` 声明 NOT NULL。
- 结果：引用子行 `pid` 置 NULL；NOT NULL 变体报错（沿既有 NOT NULL 违反面）整语句回滚零副作用。

### S14 父 UPDATE 引用检查
- 前置：S11–S13 各前置。
- 动作：`UPDATE p SET id=… WHERE id=1`（改被引用键）按各 ON UPDATE 策略。
- 结果：RESTRICT/NO ACTION 拒绝；CASCADE 同步改子行 FK 值；SET NULL 同 S13 语义；不改键的 UPDATE 正常。
- 边界：ON UPDATE 未声明时默认 NO ACTION（即时检查，与 ON DELETE 默认一致）。

### S15 MVCC 可见性
- 前置：`p`/`c` 有数据，会话 A 与 B 并发（同句柄并发语句或显式事务 RR/RC）。
- 动作：A 的语句快照内判定引用；B 未提交的父删除 / 子删除并存。
- 结果：引用检查按本语句快照可见性判定（子侧扫描经语句快照；父存在性按写路径可见行核验）——与既有唯一性预检/删除定位纪律同面；不新增锁等待与重试。
- 边界：恢复重开后判定一致；不构造依赖执行序的判定。

### S16 FK 持久化往返
- 前置：含 FK 的库已写入数据。
- 动作：`close()` 重开；FK 写违反 / 满足各一条；父删除按策略；崩溃模拟（未 checkpoint 中断）后重开；`rtsql dump` → `rtsql restore` 后重放。
- 结果：全部往返后声明与执行面一致；渲染含 FOREIGN KEY；`restore` 重建生效。
- 边界：崩溃后 FK 声明随 catalog 重建一致（声明是纯目录面，无独立数据记录）。

### S17 父表 DROP / TRUNCATE 与 FK 列 DROP COLUMN
- 前置：S9 的父表与子表。
- 动作：`DROP TABLE p`；`TRUNCATE p`；`ALTER TABLE c DROP COLUMN pid`；`DROP TABLE c`。
- 结果：前三者点名拒绝（依赖对象拒绝，零副作用）；`DROP TABLE c` 允许且 `p` 不受影响、无引用残留。
- 边界：删除子表后父表删除恢复自由。

### S18 RENAME 成功路径
- 前置：`old` 表有数据、显式 PK、UNIQUE、二级索引。
- 动作：`ALTER TABLE old RENAME TO new`；`SELECT * FROM old`；`SELECT/INSERT` 经 `new`；等值查询与索引扫描；`close()` 重开重复。
- 结果：旧名 42P01；新名数据行值全等；PK/唯一/二级索引语义不变（等值走索引、唯一性生效）；数据页与树根不动（零数据搬移）；关闭重开保持。
- 边界：同名 `RENAME TO` 自身成功 no-op（A8）。

### S19 RENAME 目标冲突
- 前置：`new` 已存在（表或视图各一）；`old` 有数据。
- 动作：`ALTER TABLE old RENAME TO new`。
- 结果：拒绝（表名与视图共享名称空间），零副作用——`old` 原样可用、`new` 原样可用。

### S20 RENAME 视图同步
- 前置：视图 `v AS SELECT … FROM old …`。
- 动作：`ALTER TABLE old RENAME TO new`；`SELECT * FROM v`；`rtsql schema`/`dump` 渲染。
- 结果：视图可查询且结果与改名前一致；定义文本含 `new`；渲染同步。
- 边界：不引用 `old` 的视图定义逐字节不变。

### S21 RENAME 约束文本同步
- 前置：`old` 有含表限定引用的 CHECK（`CHECK (old.x > 0)` 形态存原文）。
- 动作：`ALTER TABLE old RENAME TO new`；写口触发该约束。
- 结果：约束文本限定引用改写为 `new.x`，写口照常执行；渲染同步。
- 边界：裸列名 CHECK 不受影响；仅子串撞名的文本不被误改（AST 定向替换，A9）。

### S22 RENAME FK 父名同步
- 前置：`c.pid REFERENCES p(id)`。
- 动作：`ALTER TABLE p RENAME TO p2`；子表插入引用存在 / 缺失值；删除 `p2` 行。
- 结果：子表 FK 引用检查指向 `p2`（存在成功 / 缺失 23503）；父侧处置照常。
- 边界：`schema`/`dump` 渲染子表 FK 含 `p2`。

### S23 RENAME 崩溃边界
- 前置：`old` 有数据；RENAME 执行路径布防受控中断（意图记录持久前后两态各一）。
- 动作：中断后重开；查询两个名字；`rtsql check`。
- 结果：旧名与新名恰有一个存在、数据可查、完整性无 error；收敛方向符合 D10（意图已持久 → 收敛到新名；未持久 → 旧名）。
- 边界：RENAME 中途失败的语句零副作用（补偿回退）。

### S24 RENAME 持久化往返
- 前置：S20/S21/S22 完成后的库。
- 动作：`close()` 重开；`rtsql dump` → `rtsql restore` 到新库。
- 结果：新名与全部文本改写保持；restore 后行为一致。

### S25 ADD COLUMN 带 PRIMARY KEY / UNIQUE
- 前置：空表 / 非空表各一（存量行新列初值 = DEFAULT 或 NULL）。
- 动作：`ALTER TABLE t ADD COLUMN c INT PRIMARY KEY` / `… UNIQUE`；变体：非空表 DEFAULT 初值重复、NULL PK。
- 结果：空表带 PK 成功（PK 身份迁移到新列——`pk_column`/`pk_index`/根槽位更新，旧 PK 语义消失；后续写口唯一性在 `c` 上生效）；带 UNIQUE 成功（NULL 豁免、唯一性生效、持久化）；存量行校验不满足 → 报错表不变。
- 边界：非 INT 类型同语义（MS66 键清单内）。

### S26 ADD COLUMN 带 FOREIGN KEY
- 前置：父表 `p`；子表 `c` 空表 / 非空表。
- 动作：`ALTER TABLE c ADD COLUMN pid INT REFERENCES p(id)`；变体：非空表 DEFAULT 初值引用缺失。
- 结果：存量初值满足 → 成功且写口引用检查生效（复用 R6 通道）、持久化往返；不满足 → 报错表不变。
- 边界：渲染含 FOREIGN KEY、restore 重建。

### S27 计划缓存与 schema 版本失效
- 前置：预编译语句（`prepare`）与缓存计划各引用 `old`/`t`。
- 动作：RENAME / ADD / DROP CONSTRAINT 后执行同一预编译语句与同文本语句。
- 结果：透明重规划，结果反映新 schema；旧计划不复活（既有 `bump_schema_version` 单点语义）。

### S28 差分与全量收口
- 前置：RENAME 语义一致子集场景（改名后旧名失败 / 新名成功 / 视图跟随 / 冲突拒绝）。
- 动作：RTsql 与 rusqlite 同场景对照；M19 分批串行全量回归。
- 结果：对照一致（无白名单外分歧——若 SQLite 方言形态产生分歧按白名单纪律分类记录）；全量每批 0 failed；legacy fixture 期望不变或同步后有据。

### S29 首列 UNIQUE 无显式主键表（2026-12-05 并入缺陷，R17）
- 前置：实测 RED 现场（master `1b1a33b` debug 构建，/tmp 探针库）：`CREATE TABLE tu (name TEXT UNIQUE, v INT)`（列级）与 `CREATE TABLE tu (name TEXT, v INT, UNIQUE(name))`（表级折叠同通路）声明被接受、`rtsql schema` 渲染 `UNIQUE`、重复 `INSERT` exit 0；`close()` 重开后仍 exit 0；`ON CONFLICT (name) DO NOTHING` 对重复值 affected_rows 1（冲突目标未生效）。控制组：INT 首列 UNIQUE 重复 exit 3（隐式主键 legacy 通道恰好强制）、非首列 TEXT UNIQUE 重复 exit 3、组合 `(a,b)` UNIQUE 重复 exit 3。
- 动作：修复后重复 `INSERT`、UPSERT 冲突目标命中、`UPDATE` 制造重复；`close()` 重开与 `dump`→`restore` 往返。
- 结果：各写口 `Duplicate key` 拒绝零副作用；UPSERT 冲突目标生效（DO NOTHING affected_rows 0）；重开与 restore 后强制保持；INT 首列、非首列、组合三个控制面行为逐字节不变；`schema` 渲染不变（旗标既有）。
- 边界：存量库直接打开保持现状（A13）；首列 INT 隐式主键的既有拒绝面（含 `KeyTypeMismatch`）不变。

### S30 变长目录更新崩溃中途两相窗（2026-12-06 并入缺陷，R18）
- 前置：目标表行处于目录链中间页（或增量使新副本落新页）——删除页 ≠ 新副本页的跨页形态；提交点两相之间布防受控暂停点（路径限定 + 一次消费 + 默认不生效 + 不携带运行身份，三先例同型）。
- 动作：执行变长形态目录更新（如长表达式 `ALTER TABLE … ADD CONSTRAINT CHECK` 使表行载荷跨页重定位）；语句停在提交点两相之间时崩溃（不 close）；重开。
- 结果：表行存续——语句前状态完整（删除页未落盘、旧副本在），表可查询、约束面一致；修复前同测试 RED（重开后表定义丢失）。另一中途态（提交页已落、删除页未落 = 磁盘双副本）由 `scan_tables` 同名折叠取最新收敛为新态，静态语义 + 既有折叠测试承载。
- 边界：就地形态（等长更新）与崩溃于语句成功返回后的行为不变；`insert_table` 纯追加路径零改动；`update_table_column_count_ddl` 列数就地形态不在暴露面。

### S31 深层 CHECK 表达式点名拒绝（2026-12-06 Iter004 Review 并入缺陷，R19）
- 前置：实测 RED 现场（2026-12-06 Iter004 Review 独立复现，CLI 真实入口 + /tmp 探针库）：`CHECK (v <> 0 OR v <> 1 OR …)` 链——100 子句成功、150 子句起进程 `fatal runtime error: stack overflow, aborting`（SIGABRT，exit 134，无任何错误面）；#[tokio::test] 2MiB 测试线程 30 子句即中止（Act RED 夹具标定现场）；gdb 栈回溯定位溢出点 = `walk_check_expr`（`src/parser/planner/check.rs:300`，`:308` 闭包 → `:439` BinaryOp 臂逐层递归）；CREATE TABLE 表级 CHECK 500 子句同败（两声明通路可达）；对照面：`SELECT … WHERE` 同形 500 子句存活（解析迭代式 OR 链 + 谓词构造在该深度安全——缺陷面限于 CHECK 编译通路的 walker）。
- 动作：声明 `ADD CONSTRAINT deep CHECK (<超限表达式>)` 与 `CREATE TABLE d (v INT, CHECK (<超限表达式>))`；随后浅链控制组（上限内表达式）声明、求值、持久化往返。
- 结果：超限声明计划期点名拒绝（0A000，错误含约束名、表名、深度上限与 IN 改写指路），进程存活、零副作用；上限内表达式行为逐字节不变。
- 边界：修复前已存的超限 CHECK 在其表的下一次写口约束编译时转为同一点名拒绝（诚实错误非崩溃，A14）；解析器对深括号嵌套的自身递归不在本缺陷修复面（S31 现象由 BinaryOp 链触发，非括号嵌套）。

## 明确不做

- 显式事务内的 `ALTER TABLE`（保持点名拒绝 0A000——含新增三操作形态）。
- 附加库上的 DDL（保持点名拒绝）。
- 列重命名与列类型变更。
- 跨库外键。
- 已有表上增删外键、`UNIQUE` 与 `PRIMARY KEY`——`ADD CONSTRAINT` / `DROP CONSTRAINT` 限 CHECK（`ADD CONSTRAINT` 携带 UNIQUE/PK/FK 形态点名拒绝）。
- MS66 交付键类型清单之外的键类型上的主键、唯一键与外键。
- 触发器（I110）。
- FK 键列索引优化（首版子表引用检查走语句快照全表扫描，见 design D6/D7；不扩当前实现）。
- 多条语句迁移的单事务原子性（A1——条目默认：不要求；显式事务内 ALTER 保持拒绝）。

## 默认假设（需求阶段待裁定项，按里程碑条目默认裁定）

| ID | 假设 | 依据 |
|---|---|---|
| A1 | 多条语句组成的迁移不要求在一个显式事务内原子完成；显式事务内 `ALTER TABLE` 保持点名拒绝 | 里程碑 Scope 原文默认「不要求」；Non-goals 显式保持拒绝 |
| A2 | FK 处置策略支持清单 = `RESTRICT` / `NO ACTION` / `CASCADE` / `SET NULL`；`SET DEFAULT`（ON DELETE / ON UPDATE）声明点名拒绝（能力名通道，0A000 族） | Scope 列举四种；SET DEFAULT 在清单外——诚实化拒绝优于静默接受不生效 |
| A3 | `MATCH` 子句（FULL/PARTIAL/SIMPLE）声明点名拒绝；NULL 语义取 MATCH SIMPLE——任一 FK 列为 NULL 即豁免该行引用检查（含复合 FK 部分 NULL） | PG 默认 MATCH SIMPLE；拒绝子句本身保持「声明面最小」，语义按默认取值记录在案 |
| A4 | `DEFERRABLE` / `INITIALLY DEFERRED` 点名拒绝；`RESTRICT` 与 `NO ACTION` 均为即时检查（无延迟语义差异） | Scope 未含延迟约束；PG 中 NO ACTION 可延迟、本系统无延迟机制，两者落地行为一致 |
| A5 | 引用目标约束要求：被引用列组合必须是父表显式 PRIMARY KEY 或（组合）UNIQUE 声明；子引用列数与父列数一致、类型逐一一致；不满足计划期拒绝；自引用（同一表）允许 | PG 语义（被引用列须有唯一约束）；MS66 键清单内的类型一致即可 |
| A6 | CASCADE 实现为波次（worklist）迭代：每波收集引用行集合并处置，已处置行不重复处置——循环引用自然终止；级联子行删除走既有 DELETE 写路径；级联中途错误整语句回滚 | Scope 要求级联策略；循环终止性与崩溃一致性属设计决策（design D7） |
| A7 | 被引用父表 `DROP TABLE` / `TRUNCATE` 点名拒绝（依赖对象拒绝）；FK 键列 `DROP COLUMN` 点名拒绝；删除子表允许且不留引用残留 | Scope 未列父表删除的处置策略——PG 依赖对象拒绝是唯一不自相矛盾的默认（允许 DROP 父表会留下指向缺失父表的子 FK，子表全部写口失效）；TRUNCATE 同理（等价于物理级父行全删） |
| A8 | `ALTER TABLE t RENAME TO t` 同名成功 no-op；RENAME 目标名与既有表或视图冲突 → 拒绝（表名与视图共享名称空间纪律）；RENAME 不触碰视图列名行 | PG 同名 no-op；名称空间纪律为本仓既有不变量（CREATE VIEW TOCTOU 复检面） |
| A9 | RENAME 文本改写按 AST 重解析定向替换（限定引用第一段 / 引用表名恰为旧名 → 新名），不做全局文本替换；重解析失败（SQL 层不可达形态）按 `CheckConstraintBroken` 同族诚实化点名 | CHECK/视图文本是 `Expr::to_string()` / `Query::to_string()` 固定点（MS63/MS21 先例）；全局替换会误伤子串撞名 |
| A10 | FK 检查可见性裁定：子表引用扫描经语句快照可见行（DataScan / 事务管理器通道）；父存在性按写路径既有 `search_all` + 回表核验可见行纪律（与唯一性预检同面）；不新增锁等待、重试或可见性机制 | 里程碑「MVCC 可见性下的引用检查」的最小一致落地；与本仓无锁读 + 写路径核验的既有架构同面 |
| A11 | `ADD COLUMN` 带 PRIMARY KEY / UNIQUE / FK 的存量行初值 = 既有 ADD COLUMN 语义（声明 DEFAULT 或 NULL）；校验不满足报错零副作用；唯一索引回填沿用 CREATE INDEX 全量回填先例，不要求大表增量设计（Split signal 不触发）；非空表带 PRIMARY KEY 按存量行校验结果判定（DEFAULT 单值 × 多行必然违反 → 实际仅空表或单行表可过——按校验判定不做特判） | Scope「先检查存量行」原文；PG 语义同型 |
| A12 | `DROP CONSTRAINT IF EXISTS` 与 `ADD CONSTRAINT` 修饰面按 ALTER 既有诚实化纪律点名拒绝（`IF EXISTS` 全线拒绝先例） | `build_alter_table` 对 IF EXISTS / ONLY / CASCADE 修饰逐一点名拒绝的既有纪律 |
| A13 | 修复前创建的存量库直接打开不追溯强制首列 UNIQUE（legacy 行 flag-only 语义，沿 MS66 R5-S4 既有纪律）；`dump`→`restore` 副本经当前建表路径自然获得强制（MS66 存量兼容先例同型）；open 通道不做运行时登记回填 | MS66 已定 legacy-open flag-only 纪律；open 是读 + 恢复通道不做运行时写；存量库可能已含重复数据，回填树会直接失败；用户文档（a26a783）已按实测行为记述该边界，产品修复后文档简化由 docs-maintainer 另行处理 |
| A14 | CHECK 表达式嵌套深度上限 = 16 层（BinaryOp/嵌套结构深度，D21 定值理由：低于最小观测溢出阈值 ~30 层〔2MiB 测试线程〕留 2 倍余量，上限内 walker 栈占用上界 ~1MB debug 构建安全）；超限声明点名拒绝（0A000）非崩溃；上限统一适用于声明两臂与写路径约束编译面——修复前已存的超限 CHECK 在其表下一次写口编译时转为同名点拒绝（诚实错误，不迁移不豁免，walk 无界递归对存量表同样致命）；长等值析取用 IN 改写（求值迭代式，不占递归深度） | 缺陷本体是进程 abort 无错误面（S31 现场）；点名拒绝是唯一与本仓错误语义诚实化纪律一致的最小修复（D21）；16 层嵌套覆盖真实约束形态，等值析取长链有 IN 等价改写通道 |

## 裁定来源与范围锚点

- 派发授权：autopilot 按用户 goal 指令派发；Gate 1/2 批准随派发注入，检查标准不降低；超出 goal 范围（修改 MS65 条目 Scope/Non-goals/Split signals、扩大到 MS65 之外）视为未批准。
- 范围边界：以 `.agents/docs/milestones/MS65-table-definition-evolution.md` 的 Scope / Non-goals / Split signals 为准（规划期未触发 Split signals——A11 裁定回填不做大表设计、FK 级联与 MVCC 的设计已并入本 change 无需独立里程碑、A1 裁定不要求单事务原子、MS66 键编码等值查找能力已交付）。
- 键类型清单：以 MS66 交付清单为准（含 TEXT、DECIMAL、BLOB、Float、Bool、Date、Timestamp）；条目 Non-goals 括注早于交付，不改条目正文。
- 消耗的缺陷记录：ISS67（RENAME 不支持）、ISS68（ADD/DROP CONSTRAINT 不支持）——本 change 交付后由用户指令处置关闭（规划期只消费不登记不关闭）。
- 收尾验证分级：本 change 新增 FK 目录尾段与 RENAME 意图记录，触及 catalog 格式与 WAL 记录这类跨模块公共面——收口 Iteration 按全量档（沿 MS66 的 M19 分批串行先例）；各 Iteration 默认档受影响回归集。
- 并入授权（2026-12-05）：用户文档同步执行者实跑发现的建表期首列 UNIQUE 缺陷按用户并入指令并入本 change——goal「要求不变」沿用用户对 MS66 的指令「中途发现的 iss 直接在当前 change 规划 iter 承载」；经本 plan 独立复核（读码 + CLI 探针 RED 复现，S29/D17）后落 R17/S29/A13/T16/Iteration 003；不升全量档（登记路径修复，唯一强制机制已被 MS66 全量覆盖）。
- 并入授权（2026-12-06）：用户补充指令「把发现的那个iss纳入规划解决」——torn-flush 家族候选（b545e30 Review 定性：`update_field_in_chain` 变长形态 + `flush_commit_point` 两相刷盘的中途崩溃暴露，本 change 交付面 `update_table_checks_ddl` 跨页形态在暴露窗内）经 Iter003 Review 独立读码复核成立、TDD 可行性裁定可行（受控暂停点三先例齐备、诚实 RED 可构造）后并入 R18/S30/T17/D20/Iteration 004，收口顺延 Iteration 005；本轮不展开 004 的 Cycle（等 003 accepted 后按 Map 展开）。同批陈旧断言候选（`non_int_primary_key_test.rs:148-153`，Iter000 放开面翻正遗留）并入收口 T14 翻正清单，不登记 Issue、不另建 fix-batch。
- 并入授权（2026-12-06 Iter004 Review）：用户常设指令「中途发现的 iss 直接在当前 change 规划 iter 承载」（goal「要求不变」同义）——Act RED 夹具标定报告的深层 OR 链 CHECK 表达式栈溢出候选，经 Iter004 Review 独立复现与定位（CLI 真实入口 100/150 子句阈值 + gdb 回溯定位于 `walk_check_expr`，S31 现场）后裁定小面修复（深度上限 → 点名拒绝，D21），并入 R19/S31/A14/T18/Iteration 006；收口 Iteration 005 编号不动、Depends on 扩入 006（执行序 006 → 005），Map 编号不重排（派发指令载明）。登记由后续 experience-recorder 处置。
