# MS65 表定义演进 — Tasks

- Change: `2026-12-05-ms65-table-definition-evolution`
- 需求与场景见 `proposal.md`（R1–R19、S1–S31、A1–A14），决定见 `design.md`（D1–D21）

## Task 清单

| Task | 结果 | Requirement | Scenario |
|---|---|---|---|
| T1 | `ALTER TABLE ADD CONSTRAINT … CHECK` 计划臂与执行器可用：具名/自动命名、重名拒绝、表达式编译拒绝面、存量行校验、catalog-first 持久化、TableMeta 换入、写口即时生效 | R1、R3、R4、R15 | S1–S4、S7 |
| T2 | `ALTER TABLE DROP CONSTRAINT` 计划臂与执行器可用：按名删除、不存在点名拒绝、零数据面副作用、其余约束保留 | R2、R4、R15 | S5、S6 |
| T3 | 约束增删持久化与渲染面：关闭重开保持、`schema`/`dump` 渲染、`restore` 重建生效、经 ADD CONSTRAINT 加入的约束与建表期约束写口行为无差别 | R3、R4 | S7 |
| T4 | FK 声明计划面与目录承载：CREATE TABLE 列级/表级 FK 接受、声明期校验矩阵（父表/引用列/类型/越界形态）、目录尾段 + `TableMeta.foreign_keys`、持久化通道 | R5、R15 | S8 |
| T5 | 子表写口引用检查：INSERT / UPSERT / UPDATE / INSERT … SELECT / CALL `write_row` 五写口 FK 门（父索引派生 + `search_all` + 回表核验）、NULL 豁免、23503 点名零副作用 | R6、R15 | S9、S10 |
| T6 | 父行 DELETE/UPDATE 引用检查与处置（含 REPLACE 冲突删除与 DO UPDATE 改被引用键入口——2026-12-05 Iteration 展开期闭合的组合路径缺口）：RESTRICT / NO ACTION 拒绝、CASCADE 波次级联（含多级与自引用）、SET NULL（NOT NULL 回滚）、语句快照可见性、受影响键值集合一趟扫描、四父突变入口同一两段机制 | R7、R15 | S11–S15 |
| T7 | FK 持久化与边界面：关闭重开、崩溃恢复一致、`schema`/`dump` 渲染 FOREIGN KEY、`restore` 重建生效、父表 DROP/TRUNCATE 依赖拒绝（2BP01）、FK 键列 DROP COLUMN 拒绝、删子表无残留 | R8、R15 | S16、S17 |
| T8 | `ALTER TABLE … RENAME TO` 计划臂与执行器：目标冲突拒绝（TOCTOU 复检）、零数据搬移、目录六步改写序（D10）、`tables` 键迁移、同名 no-op、失败补偿 | R9 | S18、S19 |
| T9 | RENAME 引用同步：视图定义（catalog 行 + 内存注册表）AST 改写、CHECK 限定引用改写、子表 FK 父名改写、渲染新名 | R10 | S20–S22、S24 |
| T10 | RENAME 崩溃边界与持久化：`TableRename` WAL 意图记录（0x0F）接线（类型白名单/帧嗅探/版本门槛抬门/恢复收敛/checkpoint 门控登记）、崩溃夹具见证两态、关闭重开保持 | R11 | S23、S24 |
| T11 | `ADD COLUMN` 带 PRIMARY KEY / UNIQUE：存量行校验、唯一索引回填、PK 身份迁移（空表主路径）、错误面点名、持久化往返 | R12 | S25 |
| T12 | `ADD COLUMN` 带 FOREIGN KEY：声明校验矩阵复用、存量行引用存在性校验、目录登记、写口生效（复用 T5 门）、持久化往返 | R13 | S26 |
| T13 | 计划缓存与 schema 版本失效对账：预编译语句与缓存计划在各 DDL 臂后透明重规划、旧计划不复活（收口专项验证，各臂随 Iteration 先行覆盖） | R14 | S27 |
| T14 | 差分白名单、legacy fixture 与既有测试更新：RENAME TO 与 SQLite 差分对照场景（语义一致子集）、legacy fixture 期望验证（旧行字节面不变）、旧拒绝面断言翻正（四处清单，2026-12-06 Iter004 Review 现场定稿：`alter_table_test.rs:204-215` ADD COLUMN UNIQUE/PK 拒绝断言〔Iter003 已翻正——断言移入 add_column_constraint_test，本处核实保持〕、`non_int_primary_key_test.rs:137-146` ADD COLUMN PK/UNIQUE 形态〔Iter003 已翻正——NULL PK 校验拒绝 + UNIQUE 豁免放行断言在位，核实保持〕、`non_int_primary_key_test.rs:148-153` ADD CONSTRAINT CHECK 拒绝断言〔**唯一现存陈旧项**——Iter000 放开面起陈旧，干净 HEAD b545e30 stash 实测同败，翻正为成功 + 约束生效断言〕、`foreign_key_test.rs:929-935` ADD COLUMN FK 断言〔Iter003 已翻正——NULL 初值豁免成功断言在位，核实保持〕） | R16 | S28 |
| T15 | 全量档收口：M19 分批串行全量回归（catalog 格式触面——FK 尾段 + RENAME 意图记录）逐批 0 failed、批次表与三项对账 | R16 | S28 |
| T16 | 建表期首列 UNIQUE 登记守卫修正（2026-12-05 并入缺陷）：无显式主键表非 INT 首列声明的 UNIQUE（列级与表级单列折叠）经扩展唯一约束节登记、五写口强制、UPSERT 冲突目标生效、重开与 restore 保持；INT 位置段与 open qualifying 谓词不动（D17）；存量库不追溯（A13）；UPSERT 显式冲突目标仲裁面单列条目优先路由（2026-12-06 Review 修订执行依据扩入——upsert.rs Column 臂，见 Iter003 Cycle 000 Plan Review） | R17 | S29 |
| T17 | 目录变长更新提交点刷盘 torn-flush 修复（2026-12-06 并入缺陷）：`update_field_in_chain` 变长形态家族提交点两相序修订——删除页后置提交序（D20），任意中途崩溃后重开表行要么语句前状态要么语句后状态；就地形态、`insert_table` 纯追加路径与 `flush_commit_point` 本体语义不变 | R18 | S30 |
| T18 | CHECK 表达式嵌套深度上限与点名拒绝（2026-12-06 Iter004 Review 并入缺陷）：两声明臂文本物化点前置深度守卫 + `compile_check` walker 前守卫（D21，上限 16 层 A14）——超限 `UnsupportedExpression` 0A000 点名约束/表/上限并指路 IN 改写，进程不 abort；上限内编译、求值、持久化逐字节不变；写路径约束编译面统一适用（存量超限 CHECK 转同名点拒绝，A14） | R19 | S31 |

## Iteration Plan

### Iteration 000: CHECK 约束增删

- Tasks: T1, T2, T3
- Depends on: None
- Stable result: `ALTER TABLE ADD CONSTRAINT … CHECK` 与 `DROP CONSTRAINT` 可用——存量行校验、错误面、语句边界持久、关闭重开、`schema`/`dump`/`restore` 全链与建表期约束无差别；ALTER 计划臂三变体扩展骨架成型（`AddCheck`/`DropConstraint` 先落，RENAME 变体复用）。
- Verification boundary: 新增约束增删测试文件（计划面拒绝矩阵、存量行校验、写口生效、持久化往返、崩溃零半状态）；受影响回归集（`alter_table_test`、`ddl_layout_publication_test`、`constraint_enforcement_test`、`schema_persistence_test`、`cli_test`〔schema/dump 渲染〕、`legacy_compat_test`）串行全绿；真实 CLI 一条 ADD CONSTRAINT + 违反写 + `rtsql schema` 渲染端到端。收尾验证按默认档（受影响回归集——CHECK 增删不新增目录格式，约束节通道 MS63 已交付）。
- Diagnostic boundary: `build_alter_table` 两个新臂、`AlterTableOp` 两变体、`AlterTableExecutor` 两臂、`update_table_checks` 通道、`TableMeta.checks` 换入。失败在这五处定位，不涉及 WAL 记录、恢复通道与写口门本体。
- Non-goals: FK、RENAME、ADD COLUMN 带约束、差分与全量收口。

### Iteration 001: 单库外键

- Tasks: T4, T5, T6, T7
- Depends on: Iteration 000（ALTER 计划臂扩展骨架不阻塞本 Iteration，但共享的目录尾段写入纪律与测试夹具沿用其验证结论）
- Stable result: 单库外键全链可用——CREATE TABLE 声明（列级/表级、四种处置策略、越界形态点名拒绝）、五写口子行引用检查（23503 点名零副作用、NULL 豁免）、父行 DELETE/UPDATE 引用检查与处置（RESTRICT / NO ACTION / CASCADE 波次 / SET NULL）、语句快照可见性、目录尾段持久 + 恢复一致 + 渲染 + restore、父表 DROP/TRUNCATE 与 FK 列 DROP COLUMN 依赖拒绝。
- Verification boundary: 新增 FK 测试文件（声明矩阵、五写口、处置策略矩阵、级联多级与自引用、可见性、持久化往返、崩溃恢复、依赖拒绝）；受影响回归集（`constraint_enforcement_test`、`insert_test` 族、`upsert_test`、`update_index_maintenance_test`、`full_table_dml_test`、`delete` 相关、`caller_operation_test`、`insert_select` 相关、`ddl_crash_recovery_test`、`recovery` 相关、`cli_test`、`schema_persistence_test`）串行全绿；真实 CLI 建父表子表 + 违反插入 + 级联删除端到端。收尾验证按默认档。
- Diagnostic boundary: FK 声明提取臂与校验矩阵、目录尾段编解码、`TableMeta.foreign_keys` 装载、五写口 FK 门、DELETE/UPDATE 父侧引用检查与波次处置、`storage_error_sqlstate` 映射。失败按声明面 / 写口门 / 父侧处置 / 持久化四个故障域定位。
- Non-goals: FK 键列索引（D6 首版裁定）、跨库 FK、RENAME 对 FK 的改写（Iteration 002）、ADD COLUMN 带 FK（Iteration 003）。
- Split signals: 若波次级联或可见性判定需要独立的恢复协议设计（超出 D7 单语句事务边界），停止并回报——对应里程碑 Split signal「外键的级联策略与 MVCC 可见性需要独立设计时拆为独立里程碑」。

### Iteration 002: ALTER TABLE RENAME TO

- Tasks: T8, T9, T10
- Depends on: Iteration 001（子表 FK 声明面先行——RENAME 改写 FK 父名字段依赖目录尾段在场）
- Stable result: `RENAME TO` 全链可用——目标冲突拒绝、零数据搬移、旧名 42P01 新名全语义（数据/PK/唯一/二级索引）、引用同步三面（视图定义、CHECK 限定引用、子表 FK 父名）、`TableRename` WAL 意图记录 + 恢复收敛（崩溃后旧名与新名恰有一个存在）、渲染与 restore 同步、语句边界持久。
- Verification boundary: 新增 rename 测试文件（成功路径、冲突拒绝、视图/CHECK/FK 同步、崩溃夹具两态、关闭重开、dump/restore 往返）；受影响回归集（`alter_table_test`、`ddl_layout_publication_test`、`ddl_crash_recovery_test`、`wal` 恢复相关、`checkpoint` 相关、视图相关（`view` 族）、`cli_test`、`schema_persistence_test`、`drop_persistence_test`）串行全绿；真实 CLI rename + 旧名失败 + 新名查询 + `rtsql schema` 渲染端到端。收尾验证按默认档。
- Diagnostic boundary: `build_alter_table` RENAME 臂、`rename_table` 六步改写与补偿、`TableRename` 记录编解码与恢复收敛、checkpoint 门控登记、视图/CHECK 文本 AST 改写。失败按运行期改写 / 恢复收敛 / 文本改写三个故障域定位。
- Non-goals: 列重命名、附加库 DDL、显式事务内 RENAME（随 ALTER 族保持拒绝）、`RENAME TABLE a TO b` 多表形态（sqlparser 单表形态）。

### Iteration 003: ADD COLUMN 带约束与建表期 UNIQUE 登记修正

- Tasks: T11, T12, T16
- Depends on: Iteration 001（T5 的 FK 门——ADD COLUMN 带 FK 的写口生效复用；目录尾段写入纪律）
- Stable result: `ALTER TABLE ADD COLUMN` 带声明可用——PRIMARY KEY / UNIQUE（存量行校验、唯一索引回填、PK 身份迁移）、FOREIGN KEY（存量行引用存在性校验、写口生效、目录登记）；建表期首列 UNIQUE 登记守卫修正——无显式主键表非 INT 首列声明的 UNIQUE 全链强制（扩展节登记、五写口、UPSERT 冲突目标、重开、restore），守卫本意（免冗余树）按 `explicit_primary_key` 判据收窄（D17）；持久化往返与渲染同步。
- Verification boundary: 新增 add-column 约束测试文件（存量校验各形态、回填与唯一性生效、PK 迁移、FK 存量校验与写口、持久化往返）；T16 新增 RED 用例入 `tests/non_int_unique_constraint_test.rs`（首列 TEXT 重复拒绝——列级与表级折叠同面、重开保持、UPSERT 冲突目标生效、三个控制面〔INT 首列/非首列/组合〕不变）；受影响回归集（`alter_table_test`、`ddl_layout_publication_test`、`constraint_enforcement_test`、`non_int_unique_constraint_test`、`unique`/`secondary_index` 相关、`create_index` 相关（回填先例）、`schema_persistence_test`、`cli_test`）串行全绿。收尾验证按默认档——T16 不升全量档：登记路径一行守卫修复，唯一强制机制（`unique_indexes` 预检 + 回表核验）已被 MS66 全量档覆盖，扩展节持久化读回通道亦为 MS66 既有面。
- Diagnostic boundary: ADD COLUMN 约束矩阵放开点、存量行校验装配、唯一索引回填通道、PK 身份迁移（catalog 根槽位 + `pk_column`/`pk_index`）、FK 登记通道、`create_table_with_constraints` UNIQUE 登记守卫（`:1422-1426` 扩展段条件——INT 位置段 `:1391` 与 open qualifying 谓词 `:1163` 有意不动，见 D17）。失败在声明矩阵 / 校验 / 回填迁移 / 登记守卫四个故障域定位。
- Non-goals: 已有表增删 UNIQUE/PK/FK（`ADD CONSTRAINT` 限 CHECK 的 Non-goal 不变——本 Iteration 只放开 ADD COLUMN 伴随声明）、列类型变更、存量库追溯强制（A13）。

### Iteration 004: 目录变长更新 torn-flush 修复（2026-12-06 并入）

- Tasks: T17
- Depends on: Iteration 000–003 中受影响面——Iteration 000 rework 交付的 `update_table_checks_ddl`（暴露家族成员，其崩溃夹具用例是本修复的回归集）；受控暂停点门禁机制先例（`ddl_commit_window.rs` / `add_column_count_flush_window.rs` / `data_page_write_failpoint.rs`）；000–003 的目录面验证结论（折叠语义、提交点纪律）
- Stable result: `update_field_in_chain` 变长形态家族（`append_secondary_index` / `publish_narrowed_table_row` / `update_table_checks_ddl`）的提交点刷盘在任意中途崩溃后重开，表行要么保持语句前状态、要么保持语句后状态（D20 删除页后置序）——表定义不再因两相刷盘中途崩溃而丢失；就地形态、`insert_table` 纯追加路径、`flush_commit_point` 本体语义逐字节不变。
- Verification boundary: 新增崩溃窗口用例（跨页形态——删除页 ≠ 新副本页——受控暂停于提交点两相之间 → 崩溃 → 重开表行存续：修复前 RED、修复后 GREEN；双副本中途态由折叠语义承载的静态语义注记与既有折叠测试沿用；就地形态与 `insert_table` 控制面不变断言）；受影响回归集（`alter_constraint_evolution_test`、`ddl_layout_publication_test`、`ddl_crash_recovery_test`、`schema_persistence_test`、create_index/二级索引相关、`alter_table_test`、`cli_test`）串行全绿。收尾验证按默认档——本修复不新增目录格式或 WAL 记录类型（提交点刷盘通道既有，触面为 storage 内部写序）。
- Diagnostic boundary: `update_field_in_chain` 返回形态、家族入口提交页集合组装、提交点两相序、新增受控暂停点模块。失败按「写序组装 / 暂停点 / 折叠收敛」三个故障域定位。
- Non-goals: WAL 意图通道、延迟删除协议、表行格式演进（D20 被替代方案）；数据页（非目录页）写序；`scan_tables` 折叠语义改动。

### Iteration 005: 收口

- Tasks: T13, T14, T15
- Depends on: Iteration 000–004 及 006 全部 accepted（2026-12-06 Iter004 Review 扩入 006——收口在全部功能 Iteration 之后执行，M19 全量回归覆盖 T18 修复面；编号不重排，执行序 006 → 005，见派发指令与 Map 纪律注记）
- Stable result: 差分白名单与 legacy fixture 期望与新行为一致（RENAME TO 与 SQLite 语义一致子集对照无白名单外分歧）；旧拒绝面断言全部翻正；全量回归分批串行通过。
- Verification boundary: 与 SQLite 差分测试（RENAME 场景对照）；legacy fixture 恢复期望验证；按 `.agents/runbooks/m19-batched-full-regression.md` 的分批串行全量回归（执行时实际 `tests/*.rs` 文件数〔Iter004 展开时点 197 个 + `--lib --bins`〕，等分批次规则，批内 `--test-threads=1`），每批 0 failed，批次表 + 覆盖对账（missing 0 / extra 0 / duplicate 0）+ 总数对账。收尾验证按**全量档**：本 change 新增 FK 目录尾段与 `TableRename` WAL 记录类型，触及 catalog 格式与 WAL 帧面这类跨模块公共面（公共规则 › 验证 全量档情形一；沿 MS66 全量档先例）。
- Diagnostic boundary: 差分白名单条目、legacy fixture README 与期望、旧拒绝面测试断言、全量回归批次归因。
- Non-goals: 功能改动（发现缺陷按并入纪律走当前 Iteration 的 repair 或 rework Cycle）、用户文档同步（由 docs-maintainer 按用户指令处理）。

### Iteration 006: CHECK 表达式深度上限（2026-12-06 并入）

- Tasks: T18
- Depends on: Iteration 000–004 全部 accepted（守卫落点的声明臂与 `compile_check` 编译面均为此前 Iteration 已交付面；不依赖 005 的任何产物）
- Stable result: 深层 CHECK 表达式（嵌套 > 16 层，A14）在两声明通路（CREATE TABLE CHECK / `ADD CONSTRAINT CHECK`）计划期点名拒绝（`UnsupportedExpression` 0A000，点名约束/表/上限并指路 IN 改写），进程不因栈溢出 abort；写路径约束编译面统一适用；上限内表达式编译、求值、持久化逐字节不变。
- Verification boundary: 新增深链拒绝用例（两声明通路超限拒绝 + 浅链控制组声明/求值/持久化不变 + 存量写路径编译面超限点名拒绝）入 `tests/alter_constraint_evolution_test.rs`（RED = 深链用例使测试进程 abort——缺陷签名一次性观察，S31 现场；GREEN = 同用例断言点名拒绝）；受影响回归集（`alter_constraint_evolution_test`、`constraint_enforcement_test`、`non_int_primary_key_test`、`cli_test`〔schema 渲染面〕）串行全绿。收尾验证按默认档——守卫为计划面单函数 + 两落点，无目录格式、WAL 记录类型或执行面变化。
- Diagnostic boundary: 深度守卫函数、两声明臂落点、`compile_check` 落点、错误文案。失败在四处定位，不涉及 sqlparser 解析、求值内核与目录面。
- Non-goals: `walk_check_expr` 迭代化重写（D21 被替代方案 1）；SQL 文本深括号嵌套的解析器自身递归（解析发生在项目代码之前，守卫不可达——D21 残余暴露记录不修）；非 CHECK 表达式通路（视图 SQL、WHERE）的深递归；错误变体新增（沿用既有 `UnsupportedExpression`）。

## 平衡与拆分审计

- **Iteration 000 与 001 分开**：约束增删（目录清单维护 + 存量行校验）与外键（新目录尾段 + 写口门 + 父侧处置）是不同故障域——前者的验证是语句级与持久化往返，后者新增写口门与级联执行两个执行面；拆开后失败排查范围不重叠。000 也为 001 热身 ALTER 计划臂骨架。
- **Iteration 001 内 T4–T7 不再拆分**：FK 声明、子行门、父侧处置、持久化共用同一目录尾段与同一套夹具，拆开会留「声明了不生效」或「生效了不持久」的半态；四个任务在宽恕范围内按依赖顺序（声明 → 子行门 → 父侧 → 持久化边界）可独立验证。FK 最重（2026-11-29 分析评为成本高），单 Iteration 承载与里程碑「外键最重」的预估一致；Split signal 已在 Map 记录。
- **Iteration 002（RENAME）独立**：目录改写 + WAL 意图记录 + 恢复收敛是恢复面独有的故障域，与 FK 的执行面无耦合；放在 FK 之后使其一次覆盖全部文本改写面（含 FK 父名）。
- **Iteration 003（ADD COLUMN 带约束）独立**：依赖 001 的 FK 门与目录面，但故障域（存量行校验 + 回填迁移）独立可验证；带 PK / UNIQUE / FK 三形态共用存量校验骨架，一个 Iteration 交付。
- **Iteration 003 并入 T16（2026-12-05）**：用户文档同步执行者实跑发现的实质缺陷（无显式主键表首列单列 UNIQUE 声明不被强制）按用户指令并入——goal「要求不变」沿用用户对 MS66 的指令原话「中途发现的 iss 直接在当前 change 规划 iter 承载」。落 003 依据：同一故障域（约束声明 → 唯一索引登记 → 写口强制），验证边界与 003 既有回归集重合（`constraint_enforcement_test`、unique 相关本就在列）；001 已最重（FK）不再加重且域不合，002（RENAME）域不合，000 Cycle 已 ready 冻结不可扩（CHECK 增删域，rework/replan 均不得引入新成果），004 收口不混功能改动；003 并入前仅两任务偏轻，T16 补齐工作量且不破坏内聚结果。Iter000 Cycle 000 的已 ready Plan Context 不含本任务（不可改写纪律），修复随 003 展开进入执行依据。
- **Iteration 004（torn-flush 修复）独立成 Iteration（2026-12-06 并入）**：用户指令「把发现的那个iss纳入规划解决」——b545e30 Review 定性的家族性缺陷（`update_field_in_chain` 变长形态 + `flush_commit_point` 两相序的中途崩溃暴露，本 change 交付面 `update_table_checks_ddl` 跨页形态在暴露窗内）经 Iter003 Review 独立读码复核成立、TDD 可行性裁定可行（受控暂停点先例齐备、诚实 RED 可构造）。不并入 003 的原因：003 当前 Cycle 已有 T16 仲裁面修订修复在途，再扩入跨故障域（storage 写序）修复会使单 Cycle 双目标违背聚合审计——一次一件事；不并入收口的原因：收口不混功能改动（Map 纪律）。新建 004（任务编号顺延 T17，既有 Iteration 不重编号），收口顺延 005 并依赖全部。
- **Iteration 006（CHECK 表达式深度上限）独立成 Iteration（2026-12-06 Iter004 Review 并入）**：Act RED 夹具标定报告的栈溢出候选经 Iter004 Review 独立复现与定位（CLI 真实入口阈值 100/150 + gdb 回溯定位于 `walk_check_expr`，S31/D21）后裁定小面修复（深度上限 → 点名拒绝，单守卫函数 + 两落点 + 单编译咽喉点，TDD RED 为缺陷签名一次性观察）——按用户常设指令「中途发现的 iss 直接在当前 change 规划 iter 承载」增补 006，不另建 fix-batch。不并入 005 的原因：收口不混功能改动（Map 纪律）；不并入 004 的原因：004 当前 Cycle 已 reported 待 Review，跨故障域（表达式编译面 vs storage 写序）再扩入违背单 Cycle 单目标聚合审计。编号不重排（006 追加为最高号，派发指令载明），005 的 Depends on 扩入 006——执行序 006 → 005，保证 M19 全量回归覆盖 T18 修复面。006 与 005 的 Cycle 本轮（Iter004 Review）一并展开：006 执行依据完全来自已交付面（无需等待任何后继产物），005 执行依据不依赖 006 的结果（对账面/翻正面/批次规则均既有），两 Cycle 可安全先后就绪。
- **Iteration 005 只承载对账与回归**，不混功能改动（MS66 Map 纪律同型）；陈旧断言（non_int_primary_key_test.rs:148-153，2026-12-06 Iter003 Review 并入）随 T14 翻正清单承载——不另建 fix-batch（同清单同性质，一处承载）。
- 没有把「FK 声明面」单独成 Iteration：声明面单独完成不形成可观察的稳定结果（声明了没有执行面 = 不可验收），并入 001。
- 每个 Iteration 有独立稳定结果、独立验证判据与明确诊断范围；依赖只指向更早 Iteration；全部任务各归属恰一个 Iteration。

## Requirements Traceability Matrix

| Requirement | Task | First Test |
|---|---|---|
| R1 ADD CONSTRAINT CHECK | T1 | `alter_add_check_validates_existing_rows_and_enforces_writes`（Iteration 000；RED = 现拒绝臂下语句失败） |
| R2 DROP CONSTRAINT | T2 | `alter_drop_constraint_removes_and_names_missing`（Iteration 000） |
| R3 ADD CONSTRAINT 与建表期无差别 | T1、T3 | `added_check_matches_table_level_check_across_writes_dump_restore`（Iteration 000） |
| R4 约束增删持久 | T1、T2、T3 | `added_check_matches_table_level_check_across_writes_dump_restore`（Iteration 000；2026-12-05 Review 同步——持久半面（重开/渲染/restore/移除后消失）由 T3 用例承载，原行名 `check_constraints_persist_across_reopen_and_crash` 未建成实际用例） |
| R5 FK 声明 | T4 | `create_table_foreign_key_declaration_matrix`（Iteration 001） |
| R6 子表写口引用检查 | T5 | `fk_child_write_missing_parent_rejected_23503_side_effect_free`（Iteration 001） |
| R7 父行 DELETE/UPDATE 处置 | T6 | `fk_parent_delete_and_update_action_matrix`（Iteration 001） |
| R8 FK 持久化与边界 | T4、T7 | `fk_persists_reopen_crash_restore_and_blocks_parent_drop`（Iteration 001） |
| R9 RENAME TO | T8 | `alter_rename_table_switches_names_zero_data_movement`（Iteration 002） |
| R10 RENAME 引用同步 | T9 | `rename_updates_views_checks_and_child_fk`（Iteration 002） |
| R11 RENAME 崩溃边界 | T10 | `rename_crash_boundary_leaves_exactly_one_name`（Iteration 002） |
| R12 ADD COLUMN 带 PK/UNIQUE | T11 | `add_column_pk_unique_existing_rows_checked_and_backfilled`（Iteration 003） |
| R13 ADD COLUMN 带 FK | T12 | `add_column_fk_existing_rows_checked_and_enforced`（Iteration 003） |
| R14 计划缓存失效 | T8、T9、T10、T13 | `prepared_statement_replans_after_alter_evolution`（Iteration 005 对账；各臂随 Iteration 先行覆盖） |
| R15 错误面 | T1、T4、T5、T6、T7 | `fk_violation_23503_and_constraint_error_faces`（Iteration 001；000/003 各自面随 T1/T11 验证） |
| R16 差分与全量收口 | T14、T15 | `rename_sqlite_differential_consistent_subset`（Iteration 005）+ M19 批次表 |
| R17 首列 UNIQUE 强制（无显式主键，2026-12-05 并入） | T16 | `first_column_unique_without_explicit_pk_enforced`（`tests/non_int_unique_constraint_test.rs`，Iteration 003；RED = 缺陷态重复插入成功使拒绝断言失败——2026-12-05 实测探针 exit 0，见 S29/D17） |
| R18 变长目录更新崩溃安全（2026-12-06 并入） | T17 | `variably_sized_catalog_update_crash_midpoint_keeps_table_row`（Iteration 004；RED = 跨页形态暂停于提交点两相之间崩溃重开后表定义丢失使存续断言失败；用例名与落点在 Iteration 004 展开期 Cycle 定稿，见 S30/D20） |
| R19 深层 CHECK 表达式点名拒绝（2026-12-06 Iter004 Review 并入） | T18 | `deep_check_expression_rejected_by_depth_limit_not_crash`（`tests/alter_constraint_evolution_test.rs`，Iteration 006；RED = 深链用例使测试进程 abort（S31 缺陷签名一次性观察——CLI 真实入口 150 子句 SIGABRT 独立复现在案）；GREEN = 同用例断言 `UnsupportedExpression` 0A000 点名拒绝 + 浅链控制组不变，见 S31/D21/A14） |

无 `Missing` 映射；无需求简化（R1–R19 全覆盖）。
