# Design — MS63 声明式 CHECK 约束

## 背景

`CHECK` 当前三处点名拒绝（列级 `ddl_dml.rs` `extract_column_constraints` 的 `ColumnOption::Check` 臂、表级 `build_create_table` 的 `TableConstraint::Check` 臂、`build_alter_table` ADD COLUMN 的 `ColumnOption::Check` 臂，均为 `UnsupportedConstraint`，0A000）。MS63 走声明式版（2026-11-29 分析第二次修订结论）：约束表达式按视图先例存 SQL 文本（`ddl_dml.rs` 视图定义 `query.to_string()`、`query.rs` 用时重解析的既有模式），catalog 表行尾段追加约束节，写入时引擎求值。裁定项结论见 proposal.md（裁定 1–4），此处不重复。

## 目标与非目标

- 目标：见 proposal「需求」1–6。
- 非目标：proposal「明确不做」全表。

## 决定

### D1 约束身份与命名（proposal 裁定 1）

持久化单元为具名约束 `StoredCheck { name: String, expr: String }`。表级 `CONSTRAINT name` 采用用户名；重复约束名建表计划期点名拒绝（S15）。列级与未命名的表级 CHECK 自动命名：`<table>_<col>_check`（列级）／`<table>_check`（表级无名列），已占用则追加 `_2`、`_3` 消歧。名字同时服务错误面、schema/dump 渲染与 restore 往返。

### D2 DROP COLUMN 连带删除（proposal 裁定 2）

引用判定按持久化文本的列引用集合（提取期同一 AST walker）。`DROP COLUMN` 时存活约束 = 不引用被删列者；损坏文本（编译失败）按文本引用判定同规则移除。结果不设通知通道，语义以本文件与 proposal 记录为准。

### D3 表达式语法域（proposal 裁定 3）

提取期对 sqlparser `Expr` 做 AST 预遍历：拒绝子查询三形态、非确定性函数（`NOW`，按函数名单点）、占位符全部形态；限定列引用仅接受目标表自身。其余表达式经既有 `build_expression` 编译面自然拒绝。编译面的既有错误合同（`UnsupportedExpression` 能力名、42703 等）不改变。

### D4 错误面（proposal 裁定 4）

- 新增 `StorageError::CheckViolation { table, constraint, detail }`：`detail` 渲染约束引用列的违反值（长值截断）。pipeline `storage_error_sqlstate` 单点新增映射 `23514`；求值错误（表达式求值 Err，如日期/DECIMAL/BLOB 跨类型比较的 `TypeMismatch`）经同一变体拒绝写入，`detail` 说明为求值失败——不静默放行。
- 新增 `PlanError::CheckConstraintBroken(String)`：持久化文本重解析/绑定失败时写入语句计划期点名拒绝（表、约束、原因），`sqlstate()` 映射 `0A000`（当前版本无法支持该文本）。库保持可打开，读不受影响；schema/dump 仍渲染原文。

### D5 catalog 持久化布局

表行尾段追加约束节（仅非空写出——无约束表字节面与旧版逐字节一致的既有风格）：

```text
[现有尾段 ... kind [+view_sql] + explicit_pk + [世代尾段] + [自增标记]]
新增：[仅非空时: u32 count | count × (u16 name_len | name | u16 expr_len | expr_bytes)]
写出顺序：世代尾段之后、自增标记之前
```

读取链：世代尾段后剩余 ≥4 字节 → 约束节（count 前缀，条目解析失败整节读空），随后剩余恰 1 字节读自增标记；剩余恰 1 字节 → 旧自增标记（旧行）；剩余 0 字节 → 两者皆无。旧行、新无约束行、新有约束行（含自增组合）五种形态互不歧义。`CatalogRow` 增 `checks: Vec<StoredCheck>`；缺段读空（S13 兼容语义，非迁移工程）。

### D6 编译架构（M21 层向契约约束下的产物归属）

存储层不得反向依赖 planning/execution（M21：新增代码不得引入新的跨层环边）。因此 `TableMeta`/`CatalogRow` 只携带文本（`Vec<StoredCheck>`，纯数据）；**编译产物只活在 plan 节点**：

- planner 新增 CHECK 编译单元（AST 预遍历 + 编译 helper，复用 `build_expression`／WHERE 谓词编译；`PredicateRef` 为 execution 层类型，planning → execution 允许）。
- `CompiledCheck { name: String, referenced_columns: Vec<usize>, predicate: PredicateRef }`；`referenced_columns` 供违反值渲染。
- 三个 plan 节点构造点装配同一 helper：
  1. planner `build_insert`（INSERT 与 UPSERT 声明流程）；
  2. pipeline `normalize_insert_select`（INSERT … SELECT 归一臂，core → planning 允许）；
  3. pipeline `write_row`（CALL 操作写路径——直构 `InsertNode`，必须同面装配，S8c）。
- plan 节点扩展：`InsertNode` / `UpsertNode` / `UpdateNode` / `AlterTableOp::AddColumn` / `AlterTableOp::DropColumn` 增 checks 字段。
- 元数据通道：`register_table_schema`（pipeline，schema 注入单点）增 `builder.set_table_checks(key, checks)`；写臂消费编译，只读臂不消费（零行为变化）。
- DML 计划不进 plan cache（既有）；预编译语句经 `schema_version` 失效透明重编译（既有）；无 CHECK 表的写语句装配空清单，路径零开销、可观察行为逐字节不变。

### D7 写路径求值门（门序与既有合同）

求值输入为类型完整、coerce 后的全宽行值（`Vec<Value>`），置于各执行器既有门序**之后、任何写入之前**：

- `InsertExecutor` 插入臂：一般类型门之后、serialize 之前，逐行求值；批量 INSERT 任一行违反 → Err，整语句经既有事务回滚全无（与 NOT NULL 既有回滚语义同面，S3 失败边界）。
- `UpdateExecutor`：Step 5 赋值落位、UNIQUE 碰撞预检与赋值列类型门之后、Step 7 写分支之前，全行（合并赋值后）求值；无 WHERE 全表形态逐行同门，任一行违反 → 整语句回滚（S7）。
- `UpsertExecutor`：插入臂（`InsertExecutor` 同位门序）与 DO UPDATE 合并行（既有预检之后、写之前）求值；DO NOTHING 不求值不写（S8）。
- 求值：`predicate.evaluate_ternary(row)`——`True` 继续、`Unknown` 满足（milestone 语义）、`False` → `CheckViolation`（`detail` = 引用列违反值）、`Err` → `CheckViolation`（`detail` = 求值失败原因）。
- DELETE 无求值（删除不可能违反 CHECK）。

### D8 CREATE TABLE 声明臂

`extract_column_constraints` 的 `ColumnOption::Check` 臂与 `build_create_table` 的表级 `Check` 臂从拒绝改为提取（表达式文本取 sqlparser `Expr::to_string()`——视图 `query.to_string()` 同源先例）；命名按 D1；重复名拒绝；**建表计划期逐条编译验证**（编译失败 = 建表点名拒绝，零副作用——声明期即验证，「要么生效、要么点名拒绝」）；`CreateTableNode` 增文本清单；`CreateTableExecutor` 透传；`create_table_with_constraints` 增参数写入 `TableMeta.checks` 与 catalog 行约束节。CTAS 维持现状（表约束既有拒绝不变）。

### D9 ADD COLUMN 带 CHECK（I112 CHECK 部分）

planner `build_alter_table` ADD COLUMN 臂：提取 CHECK（拒绝臂改提取）、按「现有列 + 新列」宽度编译验证；`AlterTableOp::AddColumn` 增 check 字段。`AlterTableExecutor`：先校验存量行——`DataScanExecutor::new` 以旧 meta + 语句快照枚举全部可见行，旧宽行手工补新列初值（DEFAULT/NULL）后按新宽求值；任一违反 → 点名错误零副作用（S11）；空表跳过校验。通过后调 `alter_add_column`（增约束追加参数）：列行写入 → **表行约束节更新**（新目录更新函数，deserialize→mutate→serialize 既有模式）→ 列数刷盘（提交点）的既有补偿序不变，任一步失败沿既有补偿通道幂等回退。

### D10 DROP COLUMN 连带（D2 的接线）

planner DropColumn 臂按 D2 计算存活约束 → `AlterTableOp::DropColumn` 增 `surviving_checks`；`alter_drop_column` 的窄化布局携带存活清单；`apply_column_drop`（提交后应用窗口）增表行约束节目录更新。

### D11 渲染往返

`create_table_sql`（schema/dump/.schema 渲染单点）追加：每条约束渲染 `CONSTRAINT "<name>" CHECK (<expr 原文>)`（名字经 `quote_ident`）。restore 经既有 plan_stage 重放，约束随 DDL 重建（S10）。列级声明渲染为表级（proposal 附带语义决定；dump→restore→dump 幂等）。

### D13 DROP COLUMN 连带的恢复通道（D10 的必要机制）

窄化发布有三条通道共享同一目录收尾：正常路径 `apply_column_drop`、WAL 重放 Step 1.5 的 `publish_column_narrowing`（recovery.rs）、checkpoint 截断前的 `publish_committed_narrowings`。后两条由 WAL `ColumnNarrowing` 意图记录驱动，记录现只携带 `removed_column_index` 与 `new_column_count`——storage/wal 层按 M21 不得反向依赖 planning，崩溃重开时**无法**从文本重算存活约束。若存活清单只活在进程内，提交后、发布前崩溃的库在重开时目录约束节仍是被删列的旧清单：`narrowed_meta` 继承旧 checks → 写路径计划期编译出 42703（表砖化，Iteration 002 补偿序处置的同型面）。

因此：`ColumnNarrowing` 记录载荷尾部追加存活约束清单节——`[u16 count | count × (u16 name_len | name | u16 expr_len | expr_bytes)]`，**仅当存活清单 ≠ 原清单**时写出（无 CHECK 表、以及未删到任何约束的 DROP，WAL 字节面与现状逐字节一致，S13）；解码端读完全部既有字段后剩余 ≥2 字节才解析该节，帧本身有校验和，节存在但解析失败按 `IncompleteRecord` 显式失败（静默读空会丢失存活清单——重开后砖化或静默丢约束，两者都比响亮失败差；与 catalog 尾段「读空」的宽容取向不同，WAL 帧有完整性校验，响亮失败不引入误拒面）。`CommittedNarrowing` 登记与 `narrowed_meta` 同步携带该清单；`publish_column_narrowing`（重放与 checkpoint 两通道汇合点）在 `publish_narrowed_table_row`（列数刷盘提交点，flush_all_except 先刷全部脏页）之前以 `update_table_checks` 应用清单节——列数刷盘把约束节页一并发布，单发布点纪律不变。被替代方案：(a) 新增兄弟 WAL 记录类型——重放需按 tx_id+表名配对两条记录，配对复杂度高于可选尾段；(b) 恢复期在 storage 层重解析文本过滤——M21 新增跨层环边，禁止；(c) 清单只登记进程内——崩溃窗口砖化（上文）。

### D12 破坏文本与升级

损坏文本仅可能由 sqlparser 升级引入（DDL 期编译通过才持久化）。行为见 D4：写入计划期点名拒绝，库可打开、读不受影响、dump 渲染原文（restore 重建该表时 DDL 阶段定位到语句拒绝）。升级演练语料不在本 change 范围（分析文档后续工作）。

## 需要修改的责任边界

- 修改：`src/parser/planner/ddl_dml.rs`（三拒绝臂改提取；build_insert/build_update 装配；ALTER 两臂）、planner 新增 CHECK 编译单元、`src/parser/error.rs`（新变体）、`src/executor/plan.rs`（节点扩展）、`src/executor/{create_table,insert,update,upsert,alter_table}.rs`（透传与求值门）、`src/storage/catalog.rs`（尾段）、`src/storage/data/table_manager.rs`（TableMeta/create/alter/apply/open）、`src/pipeline.rs`（通道、两处装配、SQLSTATE 单点）、`src/storage/error.rs`（新变体）、`src/cli/lifecycle.rs`（渲染）、`src/wal/record.rs` + `src/wal/recovery.rs`（D13：ColumnNarrowing 意图记录携带存活清单，Iteration 003 补记——D10 的恢复通道必要机制）。
- 保持：既有门序与错误文本（NOT NULL/键位/UNIQUE/类型门逐字节不变，CHECK 门在其后）；无 CHECK 表的全部行为（S13）；视图/CALL/组提交/备份机制。
- 禁止修改：plan cache 失效协议、占位符编号机制、事务/WAL/恢复路径、`storage_error_sqlstate` 的既有映射（只追加）。

## 实现顺序与依赖

1. planner 编译单元 + 声明臂（D8）——后续一切的前提。
2. catalog 尾段 + open 重建（D5）——持久化通道。
3. 元数据通道 + Insert/Upsert 求值门 + 错误面（D6/D7/D4）——第一个可观察闭环。
4. UPDATE / INSERT SELECT / write_row（D7 余下写口）。
5. ADD COLUMN（D9）——依赖 1–3。
6. 渲染（D11）与 DROP 连带（D10）——依赖 1–5 的存储布局定型。
7. 收尾验证。

## 风险

- sqlparser 升级破坏存量文本（D12 已定义失败语义；演练语料后续）。
- 大表 ADD COLUMN 全表校验开销（Split signals 预留拆分信号：需要独立大表校验设计时拆出，建表期 CHECK 不受影响）。
- CHECK 表达式中日期/DECIMAL/BLOB 跨类型比较为严格类型错误 → 求值错误点名拒绝（D4）；作者需写同族字面量，文档随 README 后续（不在本 change 强制面——错误信息自解释）。
- catalog 尾段为数据格式公共面变更 → 收尾验证按受影响回归集 + 全量分批预算（见 Iteration 003 Verification boundary）。

## 回滚

change 分支整体 revert 即回到 b52871a 行为；无数据迁移、无格式版本化（缺段读空），旧库文件在回滚版本下照常打开（约束节被旧版读为「世代尾段后剩余字节」，自增行读法兼容性以回滚版本的反序列化行为为准——不承担跨版本双向兼容，与 milestone「不承担旧库文件兼容」裁定一致）。
