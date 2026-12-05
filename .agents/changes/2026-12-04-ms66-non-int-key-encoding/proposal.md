# MS66 非 INT 键编码 — Proposal

- Change: `2026-12-04-ms66-non-int-key-encoding`
- Branch: `changes/2026-12-04-ms66-non-int-key-encoding`（基点 `master` 提交 `87434ec`）
- Milestone: MS66 非 INT 键编码（Status: ready），硬前置无；MS65 表定义演进依赖本阶段
- Gate 1: PASS（用户 2026-12-04 批准全部需求 R1–R10、场景 S1–S17 与默认假设 A1–A5）
- Gate 1（2026-12-05 并入库模式 `dump`/`restore` 入口，ISS72）: PASS（用户 2026-12-05 批准 R11–R13、场景 S18–S24 与默认假设 A6–A10，原话「批准」）。并入依据是用户 2026-12-05 的指令，原话「开始审计，并把iss72正式计划到当前change」

## 背景

数据库层目前只对 INT 单列强制唯一：`Value::to_key()` 只对 `Value::Int` 返回 32 字节键（`src/executor/value.rs:395`），非 Int 值是无键行，不入索引、不做重复检查。计划期拒绝非 INTEGER 显式主键（`src/parser/planner/ddl_dml.rs:1501`），非 INT 列 `UNIQUE` 与组合 `UNIQUE` 同样点名拒绝。字符串二级索引的键在完整转义长度不超过 32 字节时入树，超出则整个值不入树。

依赖方 ewf 的编号是文本，唯一性作用域是项目、ref、条目类型与编号的组合；MS65 的外键与 `ADD COLUMN` 带约束也要求非 INT 键可用。

库模式没有 `dump`/`restore` 入口（ISS72）：`dump` 与 `restore` 是 `cli` 模块内的 `pub(super)` 异步函数（`src/cli/lifecycle.rs:606`、`:800`），`cli` 模块受 `cli` feature 门控（`src/lib.rs:3-4`）。库使用者关闭 `cli` feature 时模块不编译；开启时这两个函数与它们依赖的渲染函数（`create_table_sql`、`select_all_rows`、`sql_literal`、`typed_datetime_literal`）对 crate 外不可见或为私有。依赖方 ewf 以库模式嵌入，需要在库接口上完成与 CLI 一致的导出导入往返。

## 目标

非 INT 类型可以作主键和唯一键，组合 `UNIQUE` 可用；声明了键的列一定有唯一性检查，主键等值查询走索引。键保持 32 字节定长（M03 不变），不修改节点布局与 B-Tree 磁盘格式。

## 需求

| ID | 需求 |
|---|---|
| R1 | 非 INT 单列主键可声明，唯一性在全部写入口生效，主键等值查询走索引 |
| R2 | 非 INT 单列 `UNIQUE` 可声明并生效，NULL 豁免 |
| R3 | 组合 `UNIQUE` 可声明并生效 |
| R4 | 非 INT 键值派生 32 字节键入树；等值与唯一性判定回表比对完整值，碰撞不产生错误结果 |
| R5 | 非 INT 键列上的范围谓词不走索引，回退全表扫描加过滤，结果不变 |
| R6 | 编码超过 32 字节的值（长字符串、BLOB）在二级索引中改为派生键入树加回表核验 |
| R7 | 键派生随库持久；关闭重开、崩溃恢复、索引重建、`rtsql check`、`rtsql dump`/`restore` 覆盖非 INT 键 |
| R8 | 键相等性按现有 `Value::equals`；NaN 作键值写入点名拒绝 |
| R9 | 计划期放开非 INT 主键、`UNIQUE`、组合 `UNIQUE`；外键、`ADD COLUMN` 带约束、`ALTER TABLE ADD CONSTRAINT` 仍点名拒绝 |
| R10 | 与 SQLite 差分测试白名单同步 |
| R11 | 库模式导出：`Database` 提供导出入口，关闭 `cli` feature 时可用；返回的 SQL 文本与 `rtsql dump` 的标准输出逐字节一致 |
| R12 | 库模式导入：`Database` 提供导入入口，把导出文本恢复进空库；语义与 `rtsql restore` 一致——目标须为空库、整段先解析、逐条自动提交、失败即停并定位到语句、已执行语句保留 |
| R13 | CLI 复用同一实现：`rtsql dump` 与 `rtsql restore` 转调库面实现，标准输出、stderr 告警、错误文案与退出码与现状逐字节一致 |

## 场景草图

### S1 文本主键
- 前置：空库。
- 动作：`CREATE TABLE t(code TEXT PRIMARY KEY, v INT)`；插入 `('A',1)`、`('B',2)`；再插入 `('A',3)`；`SELECT v FROM t WHERE code='A'`。
- 结果：建表成功；前两行成功；第三行报重复键错误，表内仍两行；查询返回 1 行，`EXPLAIN` 显示索引扫描。
- 边界：重复拒绝零副作用，无新行、无索引残留。

### S2 派生键碰撞
- 前置：表 `t(code TEXT PRIMARY KEY)` 已存在。
- 动作：写入两个不同值，其派生键相同；分别按两个值做等值查询；再插入其中一个值。
- 结果：两次等值查询各返回自己那一行；重复插入报重复键错误。
- 边界：碰撞不得造成漏行、误判重复或误判不重复。

### S3 非 INT UNIQUE
- 前置：空库。
- 动作：`CREATE TABLE u(email TEXT UNIQUE)`；插入 `'a@x'`、`NULL`、`NULL`、`'a@x'`。
- 结果：前三次成功，第四次报重复键错误；两行 NULL 共存。
- 边界：NULL 不参与唯一性判定，与现状一致。

### S4 组合 UNIQUE
- 前置：空库。
- 动作：`CREATE TABLE c(a INT, b TEXT, UNIQUE(a,b))`；插入 `(1,'x')`、`(2,'x')`、`(1,NULL)`、`(1,NULL)`、`(1,'x')`。
- 结果：前四次成功，第五次报重复键错误。
- 边界：任一分量为 NULL 的行不参与唯一性判定。

### S5 全写入口
- 前置：`t(code TEXT PRIMARY KEY, v INT)` 有一行 `('A',1)`。
- 动作：分别经 INSERT、UPSERT（DO NOTHING / DO UPDATE / REPLACE）、UPDATE 改键列、INSERT … SELECT、`CALL write_row` 写入已存在的 `'A'` 或把键改成 `'A'`。
- 结果：每条路径都拒绝重复或按各自语义处理，违反唯一性时报错且零副作用。
- 边界：批量写入中途违反时整条语句回滚。

### S6 范围谓词
- 前置：`t(code TEXT PRIMARY KEY)` 有多行，含编码超过 32 字节的值。
- 动作：`WHERE code > 'A'`、`WHERE code BETWEEN 'A' AND 'M'`、`ORDER BY code`。
- 结果：结果与 SQLite 一致；`EXPLAIN` 不出现索引范围扫描。
- 边界：范围谓词不得使用派生键的字节序。

### S7 超容量值
- 前置：空库。
- 动作：长字符串（编码超过 32 字节）与 BLOB 分别作主键、唯一键、二级索引列；等值查询；重复插入。
- 结果：等值查询走索引并命中；重复插入报重复键错误。
- 边界：不得截断键值，不得给列加长度上限。

### S8 类型覆盖
- 前置：空库。
- 动作：Date、Timestamp、Bool、Float、DECIMAL、BLOB 各作主键与唯一键；DECIMAL 写入 `1.0` 与 `1.00`；Float 写入 `-0.0` 与 `0.0`；Float 写入 NaN。
- 结果：各类型唯一性与等值查询正确；DECIMAL 两个值视为同一值；两个 Float 值视为同一值；NaN 写入点名拒绝。
- 边界：NaN 不得入库为键值。

### S9 键位类型不匹配
- 前置：`t(code TEXT PRIMARY KEY)`。
- 动作：`INSERT INTO t(code) VALUES (1)`。
- 结果：按现有类型门点名拒绝，零副作用。
- 边界：错误文本与 SQLSTATE 沿用现有面。

### S10 持久化
- 前置：含非 INT 主键、唯一键、二级索引的库已写入数据。
- 动作：`close()` 后重开；等值查询；重复插入；`rtsql dump` 后 `rtsql restore` 到新库；重开后重复插入。
- 结果：唯一性仍生效、等值命中；dump → restore 后键与唯一性保持。
- 边界：重开不得依赖内存中的反向映射。

### S11 崩溃恢复
- 前置：含非 INT 键的库，写入后未 `close()`。
- 动作：按现有进程内崩溃模拟夹具中断；重开；等值查询；重复插入；`rtsql check`。
- 结果：索引重建后唯一性与等值查询一致；`rtsql check` 不报错。
- 边界：恢复不得把碰撞的不同值判成重复。

### S12 重建与删除路径
- 前置：含非 INT 键的库，存在派生键相同的两行。
- 动作：触发 redo 后索引重建；删除其中一行；查询剩余行；重新插入被删的值。
- 结果：重建后两行都在；删除只删指定条目；剩余行仍可查；同值可重新插入。
- 边界：重复派生键下 `delete_exact` 不得删错条目。

### S13 UPDATE 改键
- 前置：`t(code TEXT PRIMARY KEY)` 有 `('A',1)`、`('B',2)`。
- 动作：`UPDATE t SET code='B' WHERE code='A'`；`UPDATE t SET code='C' WHERE code='A'`。
- 结果：第一条报重复键错误且零副作用；第二条成功后旧键 `'A'` 查不到、`'C'` 可查。
- 边界：改键失败不得留下旧键或新键的半写条目。

### S14 DELETE 与版本链
- 前置：`t(code TEXT PRIMARY KEY)` 有 `('A',1)`。
- 动作：删除该行；重新插入 `('A',9)`；在有墓碑与旧版本的场景下重复插入。
- 结果：删除后同值可重新插入；版本链与墓碑下键释放正确。
- 边界：未提交或已放弃语句的键不得抑制前驱版本。

### S15 计划期面
- 前置：空库。
- 动作：声明非 INT 主键、非 INT `UNIQUE`、组合 `UNIQUE`；声明 `FOREIGN KEY`、`ADD COLUMN` 带 `PRIMARY KEY`/`UNIQUE`、`ALTER TABLE ADD CONSTRAINT`。
- 结果：前三者建表成功；后三者点名拒绝。
- 边界：拒绝面文案与 SQLSTATE 保持现有形态。

### S16 并发与取消
- 前置：`t(code TEXT PRIMARY KEY)`。
- 动作：两个并发语句插入同一键值；一条写入语句在索引写侧被取消。
- 结果：一方成功、另一方报重复键错误；取消后不留半写索引条目，键全部释放。
- 边界：取消域与存储域的键释放契约保持。

### S17 隐式首列主键
- 前置：空库。
- 动作：`CREATE TABLE i(code TEXT, v INT)`（未声明主键）；插入两行相同 `code`。
- 结果：两行都成功，与今天一致。
- 边界：隐式首列主键通道不因本变更改变。

### S18 库导出与 CLI 一致
- 前置：一个库，含非 INT 主键表、TEXT `UNIQUE` 表、组合 `UNIQUE` 表、带 `CHECK` 与 `DEFAULT` 的表，各有若干行，含 NULL、日期族与 BLOB 值。
- 动作：同一库文件分别经库导出入口与 `rtsql dump` 导出。
- 结果：两份文本逐字节相等。
- 边界：库入口不写 stderr；空库返回空文本；视图不进导出，与 CLI 现状一致。

### S19 库导入往返
- 前置：S18 的导出文本；一个新建的空库。
- 动作：经库导入入口恢复；关闭重开；重复插入主键值与唯一键值；`rtsql check`。
- 结果：恢复成功；行数据与源库等价；重开后非 INT 主键与唯一约束（含组合）仍拒绝重复；`check` 无新 finding。
- 边界：只读句柄上的导入在第一条写语句失败，错误定位到该语句，库无变化。

### S20 非空目标
- 前置：目标库已有一张基表。
- 动作：经库导入入口导入任意文本。
- 结果：返回错误，点名目标非空、要求空库。
- 边界：目标库无变化；只有视图、没有基表的库视为空，与 CLI 现状一致。

### S21 解析失败
- 前置：空库；文本两条语句，第二条有语法错误。
- 动作：导入。
- 结果：返回解析错误；第一条语句也未执行，库仍为空。
- 边界：整段先解析，零执行。

### S22 中途失败
- 前置：空库；文本三条语句，第二条违反主键或唯一约束。
- 动作：导入；关闭重开。
- 结果：错误文案写明 `statement 2 of 3 failed` 并带该条语句文本；第一条已提交，第三条未执行；重开后第一条仍在。
- 边界：文案与 `rtsql restore` 的失败文案同一形状。

### S23 断链告警
- 前置：某表的数据页链不完整（按既有夹具手段构造）。
- 动作：分别经库导出入口与 `rtsql dump` 导出。
- 结果：两者都导出可达部分，并给出同一条告警文本。
- 边界：库入口把告警随返回值交给调用方；CLI 把告警写到 stderr，退出码 0。

### S24 关闭 cli feature
- 前置：以 `--no-default-features` 构建库与测试目标。
- 动作：运行只依赖库接口的导出导入测试。
- 结果：构建通过，测试通过。
- 边界：库面测试文件不加 feature 门；与 CLI 二进制对照的测试按既有惯例加 `cli` 门，只在默认组合运行。

## 默认假设（用户 2026-12-04 批准）

- **A1** 隐式首列主键通道不变，只有显式 `PRIMARY KEY` / `UNIQUE` 声明才建非 INT 键索引与唯一性检查。
- **A2** NULL 键位语义不变：不入索引、不参与唯一性；组合 `UNIQUE` 任一分量为 NULL 即不参与判定。
- **A3** 不承担旧库文件兼容（用户 2026-12-04 裁定：当前属早期开发阶段，不考虑前后兼容）：不实现旧库检测、重建或点名拒绝；旧版本建的含非 INT 键列索引的库不在支持范围。MS36 已交付的 G1/G2 旧格式兼容读不变。
- **A4** 非 INT 键列范围谓词统一回退全表扫描加过滤，放弃短字符串二级索引与组合索引已交付的范围加速（含 MS38/MS39 的范围访问），查询结果不变。
- **A5** 键相等性按 `Value::equals`；DECIMAL 按规范形、BLOB 按字节、`-0.0` 归一为 `0.0`；NaN 作键值写入点名拒绝。

## 默认假设（2026-12-05 并入库模式入口，用户 2026-12-05 批准）

- **A6** 入口形态：`Database` 的两个方法——`dump_sql(&self) -> Result<DumpOutput, SqlError>`（`DumpOutput { sql, warnings }`）与 `restore_sql(&self, sql_text: &str) -> Result<(), SqlError>`。实现放在不受 feature 门控的核心模块，CLI 转调。先例是 `Database::backup_to`（库面方法，CLI 子命令转调）。
- **A7** CLI 现行语义原样保留：导入逐条自动提交、失败即停、已执行语句保留，不做整批原子；视图不进导出。
- **A8** 导出返回完整文本，不提供流式写入器。库入口不写 stderr，断链告警随返回值交给调用方；CLI 保持逐语句写 stdout。
- **A9** 错误面：导入失败的 `message` 与 CLI 失败文案由同一构造函数产生；`sqlstate` 携带失败语句的分类，解析失败与非空目标为 `None`。CLI 的渲染保持现状，restore 失败不渲染 SQLSTATE。
- **A10** 取消与并发沿语句级合同：导入 future 在某条语句执行中被丢弃时，此前的语句已提交，该条按语句级取消合同处理；由「逐条 `execute_stage`」的构造保证，不设专门测试。导入入口不另设事务门：句柄上有未结显式事务时，各语句的结果与直接调用 `execute_sql` 相同。

## 明确不做

- 变长键、节点布局与 B-Tree 磁盘格式改动；项目模型 M03 不修订。
- 非 INT 键的范围扫描与索引顺序。
- 旧库文件兼容。
- 外键、`ALTER TABLE ADD CONSTRAINT`/`DROP CONSTRAINT`、`ADD COLUMN` 带 `PRIMARY KEY`/`UNIQUE`/`FOREIGN KEY`（MS65）。
- 全文与空间索引；性能承诺。
- 库模式入口范围内不做：流式导出写入器；整批原子的导入；视图与附加库的导出；CLI `dump`、`restore`、`schema` 的行为变更。
- 用户文档（README、rtsql-docs）里库面入口的说明，由 `docs-maintainer` 按用户指令同步。

## 裁定来源

- 键编码路线、范围谓词处置、二级索引超容量值处置、键相等语义：用户 2026-12-04 确认采纳调查建议（定长 32 字节派生键加回表核验；范围谓词统一回退全表扫描；超容量值派生键入树加回表核验；相等性按 `Value::equals` 且 NaN 点名拒绝）。
- 类型清单覆盖全部类型含 DECIMAL 与 BLOB：用户 2026-12-04 裁定。
- 旧库兼容不承担：沿用用户 2026-11-29「当前没有在用的库」的裁定。
- 并入本阶段与本变更：用户 2026-12-05 裁定库模式入口并入本阶段、不另立阶段；原话「开始审计，并把iss72正式计划到当前change」。
- 入口形态与语义（A6–A10）：plan 按本阶段范围「可观察行为与 CLI 一致、CLI 复用同一实现」给出的默认方案，用户 2026-12-05 批准，原话「批准」。
- Issue 候选 4（`src/executor/update.rs:546-550` 键位 NULL exact 臂未切 `delete_exact_rebalancing`——D12 第五调用点残留，Cycle 001 Review 报告并列入 Recorder 处置清单第 4 项「由用户决定」）并入本 change 收口 Iteration 以 rework Cycle 002 承载：用户 2026-12-05 goal 指令「继续规划实施 ms66，要求遵守各种规范，中途发现的 iss 直接在当前 change 规划 iter 承载」直接覆盖该「由用户决定」项——本轮执行中发现的实质缺陷并入当前 change、不另建 fix-batch、不延后。
