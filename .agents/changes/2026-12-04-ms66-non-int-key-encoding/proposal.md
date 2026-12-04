# MS66 非 INT 键编码 — Proposal

- Change: `2026-12-04-ms66-non-int-key-encoding`
- Branch: `changes/2026-12-04-ms66-non-int-key-encoding`（基点 `master` 提交 `87434ec`）
- Milestone: MS66 非 INT 键编码（Status: ready），硬前置无；MS65 表定义演进依赖本阶段
- Gate 1: PASS（用户 2026-12-04 批准全部需求 R1–R10、场景 S1–S17 与默认假设 A1–A5）

## 背景

数据库层目前只对 INT 单列强制唯一：`Value::to_key()` 只对 `Value::Int` 返回 32 字节键（`src/executor/value.rs:395`），非 Int 值是无键行，不入索引、不做重复检查。计划期拒绝非 INTEGER 显式主键（`src/parser/planner/ddl_dml.rs:1501`），非 INT 列 `UNIQUE` 与组合 `UNIQUE` 同样点名拒绝。字符串二级索引的键在完整转义长度不超过 32 字节时入树，超出则整个值不入树。

依赖方 ewf 的编号是文本，唯一性作用域是项目、ref、条目类型与编号的组合；MS65 的外键与 `ADD COLUMN` 带约束也要求非 INT 键可用。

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

## 默认假设（用户 2026-12-04 批准）

- **A1** 隐式首列主键通道不变，只有显式 `PRIMARY KEY` / `UNIQUE` 声明才建非 INT 键索引与唯一性检查。
- **A2** NULL 键位语义不变：不入索引、不参与唯一性；组合 `UNIQUE` 任一分量为 NULL 即不参与判定。
- **A3** 不承担旧库文件兼容（用户 2026-12-04 裁定：当前属早期开发阶段，不考虑前后兼容）：不实现旧库检测、重建或点名拒绝；旧版本建的含非 INT 键列索引的库不在支持范围。MS36 已交付的 G1/G2 旧格式兼容读不变。
- **A4** 非 INT 键列范围谓词统一回退全表扫描加过滤，放弃短字符串二级索引与组合索引已交付的范围加速（含 MS38/MS39 的范围访问），查询结果不变。
- **A5** 键相等性按 `Value::equals`；DECIMAL 按规范形、BLOB 按字节、`-0.0` 归一为 `0.0`；NaN 作键值写入点名拒绝。

## 明确不做

- 变长键、节点布局与 B-Tree 磁盘格式改动；项目模型 M03 不修订。
- 非 INT 键的范围扫描与索引顺序。
- 旧库文件兼容。
- 外键、`ALTER TABLE ADD CONSTRAINT`/`DROP CONSTRAINT`、`ADD COLUMN` 带 `PRIMARY KEY`/`UNIQUE`/`FOREIGN KEY`（MS65）。
- 全文与空间索引；性能承诺。

## 裁定来源

- 键编码路线、范围谓词处置、二级索引超容量值处置、键相等语义：用户 2026-12-04 确认采纳调查建议（定长 32 字节派生键加回表核验；范围谓词统一回退全表扫描；超容量值派生键入树加回表核验；相等性按 `Value::equals` 且 NaN 点名拒绝）。
- 类型清单覆盖全部类型含 DECIMAL 与 BLOB：用户 2026-12-04 裁定。
- 旧库兼容不承担：沿用用户 2026-11-29「当前没有在用的库」的裁定。
