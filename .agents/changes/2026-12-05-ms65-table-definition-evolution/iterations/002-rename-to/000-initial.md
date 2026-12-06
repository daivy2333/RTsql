# Iteration 002 / Cycle 000: ALTER TABLE RENAME TO（零数据搬移、六步目录改写、引用同步、WAL 意图记录与恢复收敛）

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T8, T9, T10
- Inherited scope: MS65 Scope 全部边界（proposal「明确不做」）；design D10–D12 的 RENAME 决议与 D13 错误面汇总、D14 缓存失效由结构承载；Iteration 000 交付的 ALTER 计划臂骨架（`AlterTableOp` 变体模式、直包臂 + `bump_schema_version`、in-tx 0A000 拒绝）与 Iter000 Review M2 遗留（`alter_operation_name` RENAME 死臂——T8 同区自然修订）；Iteration 001 交付的 FK 目录尾段（`CatalogForeignKey`/`ForeignKeyMeta`/编解码与 open 读回）、`referencing_foreign_keys` 反查、`fk_parent_column_names` 渲染解析表、目录变长更新通道先例（`update_table_checks`）；写闸门与语句边界持久纪律；M19 测试纪律。
- Excluded scope: 列重命名（`RenameColumn`/`ChangeColumn` 保持点名拒绝）；附加库 DDL；显式事务内 RENAME（随 ALTER 族 0A000 保持，本 Iteration 只确认继承不扩面）；`RENAME TABLE a TO b` 多表形态（`Statement::RenameTable`——保持既有拒绝面）；视图自身重命名；触发器（引擎无此概念）；Iteration 003 的 ADD COLUMN 带约束与 Iteration 004 的差分白名单收口。

**Objective**

`ALTER TABLE <旧名> RENAME TO <新名>` 全链经真实 SQL 入口可用：零数据搬移（数据页、树根、页链、索引条目全部不动）；目标冲突（表 + 视图名称空间共享，A8）计划期点名拒绝 + 执行器 TOCTOU 复检；同名 no-op（A8）；六步目录改写序（子表 FK 父名 → 本表 CHECK 文本 → 视图行 SQL → `__columns` 行 → `__tables` 行提交点 → 内存换入）按 D10 执行，`TableRename` 0x0F WAL 意图记录先行持久 + 恢复幂等收敛（任一崩溃点重开后旧名与新名**恰有一个**存在且全语义）；视图定义（catalog 行 + 内存注册表）、CHECK 限定引用、子表 FK 父名三面引用同步；渲染与 restore 自动取新名；语句边界持久、关闭重开保持。

**Investigation Facts**

- Starting point: 基点 `master` `8de9e69` + Iteration 000（`254a4e6`，CHECK 增删）+ Iteration 001（`5b02a76`，单库外键全链）。Iteration 001 最终 Act Response `reported`、Plan Review `accepted`（本 change `iterations/001-foreign-keys/000-initial.md`，2026-12-05）——交付了 FK 声明矩阵与目录尾段（`StoredForeignKey`/`CatalogForeignKey`/`ForeignKeyMeta`、`parse_foreign_key_section`/`parse_ext_auto_fk_forms`、open 读回越界守卫）、五写口 FK 门（`src/executor/foreign_key.rs` `ForeignKeyGate`）、父侧两段机制、`referencing_foreign_keys` 反查、`drop_table`/`truncate_table` 依赖拒绝（`DependentObjectsExist` 2BP01）、FK 渲染段与 `fk_parent_column_names` 父列名解析表（`create_table_sql` 第三参）。变更前验证结论沿用（来源 Iter001 Act Response「验证」节，覆盖未失效）：FK 7 用例 + 五批回归 + lib 612 全 0 failed；已知唯一失败 `non_int_primary_key_test::create_table_all_keyable_types_accepted` 为 HEAD 既有陈旧断言（Issue 候选在案，由 Iteration 004 T13 承载，与本 Iteration 无关）。
- Current-State Evidence（全部经本 Cycle 计划期代码阅读确认，行号为 `5b02a76` 现场）：
  - **RENAME 现状**：`AlterTableOperation::RenameTable` 落 `build_alter_table` catch-all 拒绝臂（`src/parser/planner/ddl_dml.rs:2545-2549`，文案 "ALTER TABLE {} (first version supports ADD COLUMN / DROP COLUMN only)"）；`alter_operation_name` 已有 `RenameTable => "RENAME"` 死臂（`ddl_dml.rs:3249`，Iter000 M2 遗留）。sqlparser 0.44：`AlterTableOperation::RenameTable { table_name: ObjectName }`（sqlparser `src/ast/ddl.rs:125`），Display 渲染 `RENAME TO {table_name}`（`:266-268`）——单表形态；目标名为 `ObjectName`，可携带附加库限定段（须 `reject_attached_write` 点名，ALTER 目标先例 `ddl_dml.rs:2120-2122`）。`Statement::RenameTable`（MySQL 多表形态）保持既有拒绝面（Non-goal）。
  - **ALTER 计划臂骨架**：`AlterTableOp` 变体集（`src/executor/plan.rs:653-689`：AddColumn/DropColumn/AddCheck/DropConstraint）；RENAME 为零数据面目录操作，新增 `AlterTableOp` 变体后经 `AlterTableNode` → `AlterTableExecutor` 新臂 → 直包臂（`pipeline.rs:615-624`，`bump_schema_version` 执行后清缓存——计划缓存失效由结构承载，D14）→ in-tx 执行期 0A000 拒绝（`pipeline.rs:1719-1723`）全部自动继承。计划期表存在性经 `register_table` 通道（缺失 42P01 自然上抛，`pipeline.rs:4608-4611` 注释在案）；builder 拥有 `self.tables`（列清单）与 `self.views`（`src/parser/planner/mod.rs:250-254`，`set_views` `:491`，pipeline plan 阶段从 `Database.views` 注入）——目标名冲突计划期检查的两路输入齐备（名称空间共享 A8）。
  - **WAL 记录谱系与抬门点（T10）**：`WalRecordType` 至 `ColumnNarrowingV2 = 0x0E`（`src/wal/record.rs:60-93`，0x0E 注释明载「追加纪律逐次抬门」先例）；`TryFrom<u8>` 门拒绝 0x0F（`record.rs:112`）；版本门槛单元测试显式断言 `WalRecordType::try_from(0x0F).is_err()`（`record.rs:1246-1253`）——接入时翻正。`WalRecord` 变体 + 载荷编解码同文件；恢复期意图分类先例：narrowing 意图收集（`src/wal/recovery.rs:902-930` 把 `ColumnNarrowing`/`ColumnNarrowingV2` 归入 `narrowing_intents`）+ 已提交意图发布（`recovery.rs:1017-1064` → `TableManager::publish_column_narrowing` `src/storage/data/table_manager.rs:2815`）。checkpoint 门控先例：`register_committed_narrowing`（`table_manager.rs:2892`，同步登记防「已提交未登记」窗口）+ `committed_narrowings` map（`:1073`）+ `publish_committed_narrowings` 调用点 `database.rs:1597`（open）与 `:1714`（checkpoint/backup 会话门内、quiesce 前收敛）。意图记录写入与数据面同事务持久先例：`alter_drop_column` 执行臂（`src/executor/alter_table.rs:280-345`——语句隐式事务 + WAL 意图 + 提交 + 登记未收敛 + 提交点后目录应用）。
  - **catalog 名字出现面（六步改写对象，全部在 `src/storage/catalog.rs`）**：`matches_catalog_row_name` 读行载荷首字段（`:2220-2229`）——`__tables` 行名、`__columns` 行首字段即 `table_name`（布局注释 `:2231-2238`），按名定位更新可行；按名变长更新通用通道 `update_field_in_chain`（`:1309`，私有）+ 公共包装先例 `update_table_checks`（`:967`）；FK 尾段 `parent_table` 为结构化字段（`CatalogForeignKey`，001 交付编解码）——直接改字段值无文本解析（D11）；CHECK 文本在表行约束节（`StoredCheck.expr`）；视图行为 kind=View 行、`view_sql` 字段（`insert_view_row` `:517` 区域）——引用旧名的视图需**扫描**改写（行定位名是视图名，不是被引用表名；`update_field_in_chain` 按名定位不适用于此面，需新增扫描通道公共包装），不引用旧名的行零字节改动。渲染：`create_table_sql`/`render_table_body`（`src/dump_restore.rs:246+`）读 catalog 行自动取新名（D12 单源）；`fk_parent_column_names` 按父表名扫描列行——rename 后自动新名，渲染通道零改动。
  - **视图注册表（内存面）**：`Database.views: Arc<RwLock<HashMap<String, ViewMeta>>>`（`src/database.rs:301`）；`ViewMeta { sql: String, columns: Vec<String> }`（`:257-260`）——步骤 7 更新引用旧名视图的 `sql` 字段（`columns` 为视图输出列名清单，不含表名，RENAME 不触碰，A8/D11）。
  - **内存换入面（步骤 7）**：`TableManager.tables: RwLock<HashMap<String, Arc<TableMeta>>>`——键迁移 = 重建 `TableMeta`（`meta.name` 换新名，机械字段保持先例 `table_manager.rs:1977-1985` 等 swap-in 点同型）+ 新名 insert + 旧名 remove；全部子表 `TableMeta.foreign_keys[].parent_table` 换入（消费表投影重建——`alter_*` swap-in 先例的机械克隆形态）；`bump_schema_version` 由直包臂继承。
  - **TOCTOU 与错误面**：执行器期重名复检先例 `create_view.rs:61` `DuplicateTable`；`create_table_with_constraints` 双检（`table_manager.rs:1488`/`:1684`）。错误变体在位：`DuplicateTable`/`TableNotFound`（`src/storage/error.rs`）；同名 no-op 判定输入为计划期 old==new（A8——成功返回零目录触碰）。损坏文本诚实化点名同族先例：`CheckConstraintBroken`（error.rs）。
  - **崩溃夹具与差分基础设施**：崩溃夹具通道 `tests/ddl_crash_recovery_test.rs`（001 崩溃用例同文件形态在 `tests/foreign_key_test.rs` T7 用例）；差分测试文件 `tests/sql_differential_test.rs` 在位（Iteration 004 T14 消费，本 Iteration 不改）；本 Iteration 新测试文件 `tests/rename_table_test.rs`。
- Code and Critical Path: 计划面：`build_alter_table` 新 `RenameTable` 提取臂（目标名归一、附加库拒绝、计划期冲突检查〔`self.tables` + `self.views`〕、同名 no-op 判定、`alter_operation_name` 死臂修订）→ `AlterTableOp::RenameTable { new_name }` → 执行器臂（TOCTOU 复检 `DuplicateTable`）→ `TableManager::rename_table`（六步：意图记录〔T10 接入前的挂点桩位〕→ 子表 FK 父名 → CHECK 文本 → 视图行 sql → `__columns` 行 → `__tables` 行提交点 → 内存换入；catalog.lock + 写闸门全程；任一步失败补偿回退已改写行〔幂等——字段已旧名跳过〕）。恢复面：`WalRecordType::TableRename = 0x0F` + `WalRecord::TableRename { tx_id, old_name, new_name }` 编解码 → TryFrom 抬门 + 版本门槛测试翻正 → recovery 意图收集/发布（幂等收敛：表行已新名 → 校验性跳过；仍旧名 → 重做步骤 2–6）→ checkpoint 门控登记/发布同型。状态所有权：表名唯一权威在 `__tables` 行（提交点）与 `__columns` 行（先行改写）；FK 尾段 `parent_table`、CHECK `expr`、视图行 `view_sql` 是引用面的权威存储；`Database.views` 与 `TableMeta.name`/`foreign_keys` 是内存投影；意图记录是恢复通道的收敛输入。零数据面：数据页、树根、页链、索引条目全部不动（R9）。

**Implementation Guidance**

- **六步改写序不可重排**（D10 已定接口语义）：`__columns` 行先行、`__tables` 行提交点收尾——表行先行会产生「新名表行 + 旧名列行」中间态，open `open_or_init` 按名找不到列行即表损坏；意图记录（T10 接入后）先于步骤 2 任何目录改写持久并等待写盘（语句首个持久动作），封死「改写已落盘而意图丢失」窗口。T8/T9 交付期间步骤 1 为挂点桩位（无记录写入）——中间态崩溃窗口由 T10 在本 Iteration 内闭合，Iteration Acceptance 在 T10 后统一判定（与 Iter001 T4 声明先行、T7 持久化收尾同型）。
- **补偿回退幂等**：执行中目录写错误 → 按已完成步骤逆序回退（字段已旧名则跳过）+ 提交点未达则意图随 WAL 自然失效（T10 接入后语义；T8/T9 期间无意图记录，补偿即全量回退）；旧名保留零半状态由 T10 崩溃夹具见证两态。
- **文本改写固定点（D11）**：视图 `view_sql` 与 CHECK `expr` 均重解析（`parse_sql`）→ AST 定向替换（视图 SQL 的表引用名 == 旧名、CHECK 复合标识符第一段 == 旧名 → 新名）→ `Display` 重渲染 → 回写；FK 尾段为结构化字段直接改值。不引用旧名的文本零改动（字节面不变）；token 级子串替换禁止（撞名误伤，A9）；重解析失败的损坏文本按 `CheckConstraintBroken` 同族诚实化点名（SQL 层不可达，仅防御）。
- **同名 no-op（A8）**：计划期 old==new 判定成立 → 直接成功返回（零目录触碰、零意图记录、`bump_schema_version` 照常执行）——S19 断言面。
- **冲突拒绝两道**：计划期 builder 通道（`self.tables.contains(new) || self.views.contains(new)` → 计划错误点名——名称空间共享 A8）；执行器 TOCTOU 复检（`create_view.rs:61` 先例同型 → `DuplicateTable`）。目标名附加库限定段计划期 `reject_attached_write` 点名（ALTER 目标先例同型）。
- **视图行扫描改写通道**：新增公共包装（`update_field_in_chain` 按名定位不适用——引用匹配在行内容 `view_sql` 上）；扫描全部 kind=View 行 → 重解析 → 命中旧名引用才回写。内存侧同步更新 `Database.views` 对应条目（执行器臂协调——`TableManager` 不持有 views）。
- **非实质裁量留给 Act**：`AlterTableOp::RenameTable` 字段形态（`new_name: String` 归一小写）；`rename_table` 的目录改写辅助函数拆分；意图记录载荷文本编码细节（沿 0x0E 载荷纪律：`tx_id(8)|old(str)|new(str)`）；错误文案措辞；测试用例组织（三 Task 同文件 `tests/rename_table_test.rs` 承载）。

**Task Definitions**

### T8: RENAME TO 计划臂与执行器（六步骨架、冲突拒绝、同名 no-op、内存换入与补偿）

- Requirement/Scenario: R9（S18、S19）
- Depends on: None（FK 目录面由 Iter001 已交付）
- Targets: `src/parser/planner/ddl_dml.rs::build_alter_table`（`RenameTable` 提取臂 + 计划期冲突检查 + 同名 no-op + 目标附加库拒绝；`alter_operation_name` RENAME 死臂自然修订）；`src/executor/plan.rs`（`AlterTableOp::RenameTable` 变体）；`src/executor/alter_table.rs`（rename 臂：TOCTOU 复检 + 调用 `rename_table` + `Database.views` 内存面协调挂点）；`src/storage/data/table_manager.rs::rename_table`（新方法：`__columns` 行改写 → `__tables` 行提交点 → 内存 tables 键迁移 + meta.name + 失败补偿回退；意图写入挂点桩位）；`src/storage/catalog.rs`（`__columns` 行 `table_name` 改写与 `__tables` 行改名公共包装——`update_field_in_chain` 通道）
- Current behavior: `ALTER TABLE … RENAME TO` 计划期 catch-all 点名拒绝（UnsupportedStatement），零副作用。
- Required behavior: 计划臂提取目标名（小写归一）——目标与旧名相同 → 计划期即 no-op 形态（执行臂直接成功，`bump_schema_version` 照常）；目标名与任何基表或视图冲突 → 计划期点名拒绝零副作用；目标名带附加库限定段 → 点名拒绝。执行期：TOCTOU 复检（`DuplicateTable`）→ `__columns` 行 `table_name` 改写（本表每列一行，按名定位变长更新）→ `__tables` 行 `table_name` 改写（提交点）→ 内存换入（新名 insert/旧名 remove/`meta.name` 更新，`TableMeta` 机械字段保持）→ `bump_schema_version`（直包臂继承）。成功后：新名全语义（数据/PK/唯一/二级索引查询与写入不变——数据面零触碰）；旧名任何语句 42P01 面（register_table 通道自然拒绝）；行数与行内容不变（零数据搬移见证）；`schema` 渲染新名（catalog 行已改自动生效）。任一步目录写失败 → 补偿回退已改写行（幂等——已旧名跳过），旧名保留零半状态。in-tx 0A000 与直包臂清缓存随 AlterTable 臂继承（确认面，无新增代码义务）。
- Preserve: 无 RENAME 语句的 ALTER 四变体（AddColumn/DropColumn/AddCheck/DropConstraint）行为与错误面逐字节不变；数据页、树根、页链、索引条目零触碰（R9）；`create_table_sql`/`render_table_body` 渲染通道零改动（新名由 catalog 行自动承载）；既有拒绝面（列重命名、`RENAME TABLE` 多表、in-tx、附加库写）不变。
- Forbidden: 不实现引用同步三面（T9）；不实现 WAL 意图记录与恢复收敛（T10——挂点桩位除外）；不动视图 `columns` 清单；不改 open `open_or_init` 重建序。
- First test: 新建 `tests/rename_table_test.rs::alter_rename_table_switches_names_zero_data_movement`（lib API 真实入口）。RED 观察点：改前运行——`ALTER TABLE t RENAME TO t2` 计划期被拒（UnsupportedStatement），测试失败于「rename 成功 + 新名可查」断言，即 RED 成立。命令：`cargo test --test rename_table_test -- --test-threads=1`。
- GREEN condition: rename 成功后新名查询/写入全语义 + 旧名 TableNotFound + 行数行内容不变 + `rtsql schema` 渲染新名 + 关闭重开保持（T10 意图接入前的重开保持由 catalog 行提交点承载）断言全绿；冲突拒绝（基表名/视图名）+ 同名 no-op 成功 + 附加库目标拒绝断言全绿。
- Verification: 同命令退出码 0；受影响回归批 A 全绿（见 Cycle Verification 表）。
- Stop when: 六步改写需要触碰数据页或索引条目（执行依据失效）；或 `__columns` 行按名定位更新与 `matches_catalog_row_name` 首字段语义冲突（列行定位失配）——返回 Plan。

### T9: RENAME 引用同步（视图定义、CHECK 限定引用、子表 FK 父名、渲染新名）

- Requirement/Scenario: R10（S20–S22、S24 渲染/restore 半面）
- Depends on: T8（六步骨架与提交点在位）
- Targets: `src/storage/data/table_manager.rs::rename_table`（步骤 2–4 接入：子表 FK 父名改写、本表 CHECK 文本改写、视图行扫描改写；补偿范围扩展覆盖步骤 2–4）；`src/storage/catalog.rs`（FK 尾段 `parent_table` 字段改写公共包装 + 视图行 `view_sql` 扫描改写公共包装 + CHECK 文本改写包装——`update_table_checks` 先例同型）；`src/executor/alter_table.rs`（rename 臂 `Database.views` 内存同步——引用旧名视图的 `ViewMeta.sql` 更新）；文本改写共享单元（重解析 + AST 定向替换 + 重渲染——D11；落点 Act 裁量，如 `src/parser/` 或 dump_restore 邻位共享模块）
- Current behavior: T8 交付后 rename 不触碰引用面——子表 FK 尾段 `parent_table`、本表 CHECK `expr`、视图 `view_sql` 中的旧名引用保持旧名（悬空引用：旧名消失后视图查询失败、子表 FK 门父解析 Internal、CHECK 编译不受影响但限定引用失配）。
- Required behavior: 六步序完整——(2) 全部子表 FK 声明 `parent_table == 旧名` 的条目改写为新名（目录尾段字段级 + 内存消费表 `TableMeta.foreign_keys` 投影换入；`referencing_foreign_keys(旧名)` 反查通道定位消费面）；(3) 本表 CHECK `expr` 限定引用改写（重解析 → 复合标识符第一段 == 旧名替换 → 重渲染回写；不引用旧名零字节改动；重解析失败诚实化点名防御）；(4) 视图行 `view_sql` 扫描改写（kind=View 行逐行重解析，表引用名 == 旧名 → 回写新名；不引用旧名的视图行与全部视图 `columns` 清单零字节改动）；内存 `Database.views` 对应 `ViewMeta.sql` 同步。成功后：视图查询走新名且定义文本已新名（重开见证）；CHECK 约束在 rename 后照常生效（违反写仍 23514）；子表 FK 门照常工作（父解析走新名——INSERT 引用存在成功、RESTRICT 拒绝、CASCADE 处置照常，23503/处置面与 001 交付一致）；`schema`/`dump` 渲染新名与更新后的 CHECK/视图定义（单源自动生效）；dump → restore 往返保持。
- Preserve: 不引用旧名的视图行/CHECK 文本字节面不变；视图 `columns` 清单零触碰（A8/D11）；FK 尾段结构化字段无文本解析（D11）；子表 FK 门的门序与错误面零改动（001 交付纪律）；CHECK 编译通道零改动（文本改写后经既有编译趟自然生效）。
- Forbidden: 不做 token 级文本替换（A9）；不触碰视图列名行；不改 T5/T6 的 FK 门与处置机制；不动 001 交付的 catalog FK 编解码字节面（改写经既有变长更新通道）。
- First test: `tests/rename_table_test.rs::rename_updates_views_checks_and_child_fk`（依赖 T8）。RED 观察点：T8 GREEN 后、T9 实现前运行——rename 成功但视图查询/子表 FK 门走旧名失败（视图 42P01、FK 门 Internal），测试失败于「引用面照常工作」断言，即 RED 成立。同命令。
- GREEN condition: 视图定义同步（查询 + 文本 + 重开）断言全绿；CHECK 限定引用同步（约束仍生效 + 不引用旧名的 CHECK 字节不变）断言全绿；子表 FK 父名同步（目录尾段新名 + 门照常 + RESTRICT/CASCADE 面）断言全绿；dump→restore 往返 + 渲染断言全绿。
- Verification: 同命令退出码 0；受影响回归批 A/C 全绿（见 Cycle Verification 表）。
- Stop when: AST 定向替换无法在 sqlparser 0.44 的 `Query`/`Expr` 固定点覆盖视图 SQL 或 CHECK 表达式的全部旧名引用形态（改写面不完备——需新执行依据）；或视图行扫描改写与 catalog 行变长更新通道冲突（字节面破坏）——返回 Plan。

### T10: RENAME 崩溃边界与持久化（TableRename 0x0F 意图记录、抬门、恢复收敛、checkpoint 门控）

- Requirement/Scenario: R11（S23、S24 持久半面）
- Depends on: T8、T9（六步序完整后意图与收敛才有完整对象）
- Targets: `src/wal/record.rs`（`WalRecordType::TableRename = 0x0F` 追加 + `WalRecord::TableRename { tx_id, old_name, new_name }` 变体 + 载荷编解码 + `TryFrom<u8>` 抬门 + 版本门槛测试翻正 `:1246-1253`）；`src/wal/reader.rs`（帧嗅探/类型白名单同步——0x0E 先例位置）；`src/wal/recovery.rs`（意图收集 + 已提交意图发布通道——`narrowing_intents` 先例 `:902-930`/`:1017-1064` 同型）；`src/storage/data/table_manager.rs::rename_table`（步骤 1 桩位替换为真实意图写入——语句首个持久动作、追加并等待写盘）+ 恢复收敛方法（幂等：表行已新名 → 步骤一致性校验跳过；仍旧名 → 重做步骤 2–6）+ checkpoint 门控（`register_committed_narrowing` `:2892` / `publish_committed_narrowings` `database.rs:1597`/`:1714` 先例同型登记「已提交未收敛」意图）；`src/executor/alter_table.rs`（提交后登记未收敛意图——窄化先例 `:318-324` 同型）
- Current behavior: 0x0F 在 `TryFrom<u8>` 版本门槛显式拒绝（`InvalidRecordType`），单元测试断言 `try_from(0x0F).is_err()`；恢复通道只有窄化意图（0x0A/0x0E）；T8/T9 交付的 rename 无意图记录——提交点前崩溃留旧名（安全态但无「已改写未提交点」中间态收敛能力），checkpoint 截断无 RENAME 意图门控。
- Required behavior: `TableRename` 意图与语句同一持久化落地（先于步骤 2 任何目录改写、等待写盘）；重放读到意图 → 按当前 catalog 状态幂等收敛——表行已新名 → 只做列行/FK/CHECK/视图行一致性校验（已新名跳过）；表行仍旧名 → 重做步骤 2–6；收敛后旧名与新名**恰有一个**存在且全语义。checkpoint 截断前先完成收敛或保留意图（登记「已提交未收敛」——同步登记防窗口，先例同型）。崩溃夹具见证两态：表行提交点前中断（旧名在、全语义）与提交点后/收敛前中断（恢复收敛到恰有一个名字）。既有 0x01–0x0E 记录的编码、解码、语义零改动（追加纪律）；关闭重开保持 rename 后状态；dump → restore 往返不受意图记录影响（意图只活在 WAL，restore 重放 DDL）。
- Preserve: 0x0A/0x0E 窄化意图通道行为与字节面零改动；checkpoint 既有九步序不变（RENAME 收敛点并入既有 `publish_committed_narrowings` 发布位同型）；`DbIdentity` 帧、GroupPrepare/Decision 面零改动；既有 wal/recovery 回归全绿。
- Forbidden: 不改既有记录类型编码与语义；不为 RENAME 引入第二套恢复协议（复用意图收集/发布/checkpoint 门控既有结构）；意图记录不携带数据面载荷（纯目录面文本）；不动 M19 恢复测试既有断言面（新两态夹具入新测试文件）。
- First test: `tests/rename_table_test.rs::rename_crash_boundary_leaves_exactly_one_name`（依赖 T8/T9）。RED 观察点：T9 GREEN 后、T10 实现前运行——崩溃夹具在提交点窗口中断后重开，断言「恰有一个名字且全语义」所需的状态/收敛能力不存在（中间态不可收敛或无意图可依），测试失败，即 RED 成立（夹具形态沿 `tests/ddl_crash_recovery_test.rs` 既有通道，暂停注入沿 `ddl_commit_window` 先例）。同命令。
- GREEN condition: 崩溃夹具两态各自重开后恰有一个名字且全语义断言全绿；版本门槛测试翻正（`try_from(0x0F).unwrap() == TableRename`）+ 0x0F 编解码往返断言全绿；checkpoint 门控（截断前收敛）断言全绿；关闭重开 + dump→restore 往返断言全绿；既有 wal/recovery/checkpoint 回归全绿。
- Verification: 同命令退出码 0；受影响回归批 B/D/E 全绿（见 Cycle Verification 表）；真实 CLI 端到端一条（见 Cycle Verification）。
- Stop when: 意图记录与六步改写无法在同一次持久化中落地（事务边界断裂——Split signal 形态：需要独立恢复协议设计时停止回报）；或收敛判定需要触碰数据面（零数据搬移前提失效）——任一出现返回 Plan。

**Invariants**

- 六步改写序不可重排：`__columns` 行先于 `__tables` 行提交点；意图记录（T10 接入后）先于步骤 2 任何目录改写持久。任一崩溃点 → 恢复收敛到旧名与新名恰有一个存在（S23）。
- 零数据搬移：数据页、树根、页链、索引条目全部不动（R9）——验证以行数/行内容查询见证。
- 名称空间共享：基表与视图同名冲突（A8）；同名 no-op 成功（A8）。
- 文本改写固定点：重解析 + AST 定向替换 + `Display` 重渲染；不引用旧名的文本零字节改动；禁 token 级替换（A9/D11）。
- catalog.lock 与语句级写闸门全程持有（与并发 ALTER 交错的既有串行纪律；RENAME 不借用 narrowing 令牌——D10 备选否决在案）。
- 层向纪律：意图记录只持文本（`old_name`/`new_name`）；plan 节点不携带 storage 对象。
- 显式事务内 RENAME 拒绝（0A000，随 ALTER 族继承）；错误面单点：`DuplicateTable`/`TableNotFound` 既有变体，SQLSTATE 映射只在 `storage_error_sqlstate` 单点（RENAME 面无新增 SQLSTATE——计划期拒绝走 PlanError 通道）。
- 缓存失效由结构承载：`bump_schema_version` 直包臂继承（D14）——旧名计划全清封死复活窗口。
- M19 测试纪律：全部串行（`--test-threads=1`），单用例自带 `TempDir` 现场。

**Acceptance**

- S18：rename 成功零数据搬移（行数/行内容不变）、新名全语义（数据/PK/唯一/二级索引）、旧名 42P01 面（T8）。
- S19：目标名冲突（基表/视图名称空间）计划期 + TOCTOU 两道拒绝零副作用；同名 no-op 成功（T8）。
- S20：视图定义同步——catalog 视图行与内存 `ViewMeta.sql` 更新、视图查询走新名、不引用旧名的视图字节不变（T9）。
- S21：CHECK 限定引用同步——约束照常生效、不引用旧名的 CHECK 字节不变（T9）。
- S22：子表 FK 父名同步——目录尾段 + 内存投影、FK 门与处置照常（T9）。
- S23：崩溃两态——任一崩溃点重开后旧名与新名恰有一个存在且全语义；意图记录幂等收敛（T10）。
- S24：关闭重开保持、checkpoint 门控（截断前收敛）、dump → restore 往返、`schema`/`dump` 渲染新名（T9/T10）。
- 映射：R9→T8，R10→T9，R11→T10；S18–S24 全覆盖（R14 计划缓存失效面由直包臂 `bump_schema_version` 结构承载，Iteration 004 T13 对账）。

**Verification**

- 逐 scenario 最简直接判定（真实入口——lib API `Database::open` + `execute_sql`；CLI 真二进制）：
  - S18–S24：`cargo test --test rename_table_test -- --test-threads=1`（退出码 0；断言 SQL 文本结果、错误文案与 SQLSTATE、行数与渲染文本——无判定层）。崩溃夹具沿 `tests/ddl_crash_recovery_test.rs` 既有通道形态在本文件内实现（`ddl_commit_window` 暂停注入先例）；CLI 端到端沿 `#[cfg(feature = "cli")]` 模块形态。
  - 受影响回归集（串行、每批一次独立调用、`--test-threads=1`，全部 0 failed）：
    - 批 A（ALTER/DDL/渲染面）：`cargo test --test alter_table_test --test ddl_layout_publication_test --test alter_constraint_evolution_test --test schema_persistence_test --test drop_persistence_test -- --test-threads=1`
    - 批 B（恢复面）：`cargo test --test ddl_crash_recovery_test --test recovery_test --test recovery_e2e_test --test recovery_replay_convergence_test --test recovery_wal_convergence_test -- --test-threads=1`
    - 批 C（视图/差分基础设施面）：`cargo test --test view_test --test sql_differential_test --test legacy_compat_test -- --test-threads=1`
    - 批 D（checkpoint/WAL 面）：`cargo test --test checkpoint_test --test checkpoint_command_test --test checkpoint_skip_test --test checkpoint_redo_reduction_test --test wal_auto_checkpoint_test --test wal_record_test -- --test-threads=1`
    - 批 E（CLI 面）：`cargo test --test cli_test -- --test-threads=1`
    - lib：`cargo test --lib -- --test-threads=1`
  - 真实 CLI 端到端一条（T10）：`rtsql new` → 建表插行 → `ALTER TABLE … RENAME TO …` → 旧名查询报错（42P01 面）→ 新名查询行数不变 → `rtsql schema` 渲染新名 → 关闭重开保持；直接可观察输出按 Task Verification 记录。
- 失败含义：任一批 failed → 按批内失败目标定向排查（三个故障域：运行期改写 / 恢复收敛 / 文本改写，见 Map Iter002 Diagnostic boundary），不扩大。

**SQLite 差分对照（RENAME 有差分面——Iteration 004 T14 白名单的前置说明）**

- 一致子集（本 Iteration 按此实现）：`ALTER TABLE … RENAME TO` 单表形态（sqlparser 单表 AST）；零数据搬移；旧名消失后引用报错（SQLite "no such table" ≈ RTsql 42P01 面——SQLSTATE 属方言面）；视图引用文本同步（SQLite ≥ 3.25 默认 `legacy_alter_table=OFF` 同语义——重写引用旧名的视图定义文本；RTsql 无触发器故触发器面无对应）；子表 FK 父引用跟随（SQLite schema 内部重写父引用 ≈ RTsql FK 尾段结构化字段改写）；被改表自身 CHECK 约束随表走。
- 差异面（白名单承载，T14 收口）：错误文案与 SQLSTATE 方言面（SQLite 无 SQLSTATE）；RTsql CHECK 表达式可含表名限定引用（SQLite CHECK 不可能跨表引用——限定引用改写为 RTsql 扩展，无 SQLite 对应面）；`PRAGMA legacy_alter_table=ON` 旧形态不实现（RTsql 恒新语义）；同名 rename 的逐字节行为按 A8 裁定（RTsql no-op 成功；与 SQLite 若有出入属白名单登记面）。

**Gate 2 Readiness**

PASS——Step 5 十一项审查逐项通过：无 TBD/TODO；无未批准需求裁剪（R9–R11 的 002 面全映射，S18–S24 全覆盖，RTM R9/R10/R11 行与本 Cycle Task 一致）；tasks/design 一致（D10 六步序/意图先行/幂等收敛/checkpoint 门控、D11 文本改写固定点、D12 渲染单源、D13 错误面、D14 缓存失效由结构承载——逐条编码进 Required behavior/Preserve/Forbidden/Implementation Guidance）；Current-State Evidence 全部来自 `5b02a76` 现场代码阅读与 sqlparser 0.44 源码核实（行号在手；catch-all 拒绝臂、0x0F 版本门槛测试断言位、恢复意图收集/发布先例行号、checkpoint 门控调用点、视图行扫描面与 `update_field_in_chain` 按名定位的适用边界、builder `views` 通道——七处实施关键点为本 Cycle 新查证）；任务执行依据完整（三 Task 含 Targets/行为边界/First test/Stop when，T8 骨架 → T9 引用同步 → T10 意图与收敛的依赖序与 Map 一致，中间态窗口在 Implementation Guidance 载明由 Iteration Acceptance 统一判定）；调用者、影响范围与测试入口已定位（计划臂 → 执行器臂 → `rename_table` → catalog 三类更新通道 → 内存换入闭环；恢复面四处先例行号在手）；无无关范围（列重命名、多表形态、in-tx、附加库、触发器、差分收口均显式排除）；Iteration Map 已在 change `tasks.md` 覆盖全部 17 任务且 Iter002 平衡审计在案（恢复面独有故障域）；只读本 Cycle 即可建立先行测试并执行（全部事实在 Investigation Facts 正文，无回读要求——Starting point 引用 Iter001 Act Response 与 accepted Review 仅作验证沿用来源）；非实质未知项已入 Risks and Notes（意图载荷编码细节、文本改写共享单元落点、错误文案、测试组织、视图 SQL 解析形态的 sqlparser 行为出入——按 MATCH 先例在 Risks 预置处置），不迫使 Act 决定接口或错误语义（六步序、意图先行、幂等收敛语义、同名 no-op、名称空间共享、文本固定点均为已定接口语义）；验证直接证明目标行为，跨特性场景（崩溃两态、checkpoint 门控、dump/restore、CLI）走真实入口，无身份证明机制与判定层。批准来源：autopilot 按用户 goal 指令派发，Gate 2 批准随派发注入（检查标准不降低）。Persisted Evidence：none（默认省略——Act Response 承载）。

**Risks and Notes**

- **T8/T9 中间态崩溃窗口**：意图记录（步骤 1）与引用同步（步骤 2–4）按 Task 序分轮落地，T8 交付期间崩溃留旧名（安全态）；Iteration Acceptance（S23）在 T10 后统一判定——与 Iter001 T4→T7 持久化收尾同型，不构成 Acceptance gap 的中间态。
- **视图 SQL 与 CHECK 表达式的 sqlparser 解析形态**：视图 `view_sql` 是存储的原始 SQL 文本（`ViewMeta.sql`），重解析走 `parse_sql` 既有通道（001 restore 重放同源）；CHECK `expr` 重解析沿 MS63 编译趟同源。若实测发现某存储文本形态重解析失败（版本行为出入），按损坏文本诚实化点名路径处置并在 Response 记录，不返回 Plan——SQL 层不可达前提与 001 MATCH 先例同型。
- **死代码顺带清理（Iter001 Review M4 承接）**：`render_table_body` 内 `action_sql` 闭包孤儿（`src/dump_restore.rs`）——T9 渲染区同文件工作时自然删除（属本次 change 孤儿清理，不扩范围）；`alter_operation_name` RENAME 死臂由 T8 自然修订（Iter000 M2 遗留，在 T8 Targets 内）。
- **`Statement::RenameTable` 多表形态**：sqlparser 独立语句变体（MySQL 方言）——保持既有拒绝面（catch-all 或显式 UnsupportedStatement 均可），Map Non-goal 在案。
- **checkpoint 门控的登记结构**：`committed_narrowings` map 以表名为键——RENAME 意图登记若复用同名结构需处理「意图期间表名已变」的键语义（收敛以意图载荷 `old_name`/`new_name` 为准）；登记结构形态（复用扩展 vs 并行 map）属 Act 裁量，义务边界：截断前先收敛或保留意图、登记与提交之间无让出窗口（先例 `:318-324` 同型）。
- **非实质裁量留给 Act**：`AlterTableOp::RenameTable` 字段形态；意图载荷文本编码细节（沿 0x0E 载荷纪律）；`rename_table` 内部辅助拆分；错误文案措辞；测试用例组织（三 Task 同文件承载）。
- 已知不阻塞边界：dump → restore 往返在意图记录接入后不受影响（意图只活在 WAL，restore 重放 DDL 走计划臂）；`fk_parent_column_names` 渲染解析表按父表名扫描——rename 后父表行已新名，解析自动一致。

## Act Response

- Status: reported

### 实际改动

**T8（R9/S18–S19）计划臂与执行器、六步骨架**
- `src/executor/plan.rs`：`AlterTableOp::RenameTable { new_name: String }` 变体（小写归一目标名；同名 = 计划期 no-op 形态）。
- `src/parser/planner/ddl_dml.rs::build_alter_table`：`RenameTable` 提取臂——目标拍平小写、`reject_attached_write` 点名（限定段命中注册别名时拒绝）、计划期冲突两道（基表 `existing_table_names.contains` → `"table 'x' already exists"`；视图 `self.views.contains_key` → `"view 'x' already exists"`，CREATE VIEW 重名面同源）；同名跳过冲突检查。`alter_operation_name` RENAME 死臂移除（Iter000 M2 修订）；catch-all 兜底文案同步现有支持面（Iter000 M1 修订，无测试断言该文案，零回归）。
- `src/parser/planner/mod.rs`：`existing_table_names: HashSet<String>` 加性通道 + `set_existing_table_names`（`existing_index_names` 先例同型）。
- `src/pipeline.rs`（plan_stage ALTER 臂）：基表名清单收集注入（`scan_tables` 过滤 kind=View；扫描失败 58000 诚实化上抛——A3 纪律）+ RENAME TO 目标名的附加库标记（限定段首段命中注册别名时 `mark_attached_table`；目标不是 ALTER 表引用，register_table 路由不覆盖）。
- `src/executor/alter_table.rs`：`RenameTable` 执行器臂——同名 no-op 直接成功；TOCTOU 复检（`create_view.rs:61` 先例：`get_table(new)` ∨ `views.contains(new)` → `DuplicateTable`）；目录写段 spawn + oneshot（DropConstraint 臂纪律）。
- `src/storage/catalog.rs`：`rename_table_row(old, new)`（`__tables` 链按名定位单行变长更新，`update_field_in_chain` 通道；幂等——已新名 None）；`rename_column_rows(old, new)`（`__columns` 链整链收集 + 逐行删旧槽/新负载落链尾，bulk 重写先例 `rewrite_column_rows_drop` 同型；他表行零字节改动）。
- `src/storage/data/table_manager.rs::rename_table`：六步骨架（窄化等待 → 写锁 → `add_column_must_wait` 重查 → 同名防御 → 步 5 列行 → 步 6 表行提交点 → 步 7 内存换入）；补偿回退（步 6 失败逆序回退步 5；outcome 关闭全量回退；幂等——已旧名跳过）；内存换入机械字段逐字段保持（alter_add_check swap-in 同型）。

**T9（R10/S20–S22）引用同步三面**
- `Cargo.toml`：sqlparser 启用 `visitor` 特性（原生 AST 遍历；derive 只加 trait impl，解析/Display 运行时行为零变化）。
- `src/parser/rewrite.rs`（新）：文本改写共享单元（D11 固定点）——`rewrite_view_table_refs`（`VisitorMut::pre_visit_table_factor`：单段 ObjectName == 旧名；函数名/列名不经该节点不误伤）与 `rewrite_check_qualifier`（`pre_visit_expr`：CompoundIdentifier 第一段 == 旧名；`SELECT <expr>` 包装重解析）；不引用旧名返回 None（零字节回写）；重解析失败 Err 诚实化；自带 4 单元测试。
- `src/storage/catalog.rs`：`update_table_foreign_keys_parent(child, old, new)`（FK 尾段结构化字段直接改值，D11 无文本解析；无命中 None）+ `update_view_row_sql(view, new_sql)`（kind=View 行 sql 整体替换）。
- `table_manager::rename_table` 步 2–4 接入 + 补偿扩展（视图行 → CHECK → 子表 FK 逆序）；步 7 子表 FK 内存投影换入（自引用经 `fk_fixed` 集合承载）；outcome 携带 (视图名, 新文本) 清单；执行器臂同步 `Database.views`（TableManager 不持有 views——Plan Context 载明的协调点）。
- `src/dump_restore.rs`：`action_sql` 闭包孤儿删除（Iter001 Review M4 承接；渲染 match 零改动）。

**T10（R11/S23–S24）意图记录、恢复收敛、checkpoint 门控**
- `src/wal/record.rs`：`WalRecordType::TableRename = 0x0F`（追加纪律）+ `WalRecord::TableRename { tx_id, old_name, new_name }`（载荷 `tx_id(8)|old(str)|new(str)`，0x0E 载荷纪律同型，无数据面载荷）+ TryFrom 抬门 + Display 臂 + 变体级 roundtrip 单元测试 + 版本门槛测试翻正（0x0F 放行、0x10 拒绝）。
- `src/wal/reader.rs`：格式判别值域注释 0x01-0x0F 同步（0x0D/0x0E 先例；判别逻辑本身走 TryFrom 零改动）。
- `src/storage/data/table_manager.rs`：`CommittedRename` 登记 + `register_committed_rename`（同步登记，提交间无让出点）/`forget`/`publish_committed_renames`（checkpoint 截断前收敛）；`converge_rename(old, new)` 幂等收敛（按 catalog 现状逐面收敛：子表 FK → CHECK〔按在场行名定位，旧/新名皆可〕→ 视图行 → 列行 → 表行 → 内存换入；目录既无旧名也无新名 = 陈旧意图零触碰）；`rename_table` 步 1 真实意图写入（`append_and_wait_checked` 语句首个持久动作，等待写盘，失败零目录触碰）+ 意图窗口暂停点调用（`pause_at_rename_intent_window`）。
- `src/wal/recovery.rs`：改名意图显式收集臂（LSN 序，不因位点裁剪，W3b 先例纪律）+ Step 1.5b（重放前：已提交意图逐条 `converge_rename`；**redo 名翻译**——已提交意图序表折叠解析，重放记录表名按最终名解析；折叠模型对改名回退 t→t2→t 成立，链式 map 不成立〔改名回退下 map 值自环〕）；`redo_record` 加 `committed_renames` 参数 + 三臂表名折叠（get_table、PkVersionMaps 键、错误文案统一最终名）。
- `src/database.rs`：`publish_committed_renames` 并入 checkpoint 会话门（:1607 区域）与备份窗口（与窄化发布同序，失败不 quiesce/不截断）；持久视图注册表加载点移到恢复之后（收敛改写视图 sql 后再扫描；同一单次扫描、更晚读点）。
- `src/executor/alter_table.rs`：RENAME 臂改隐式事务形态（DropColumn 臂先例：reclaim → begin → guard → spawn 六步 → commit → 同步登记 → 内存视图同步；失败路径 abort + 守卫处置）。
- `src/executor/ddl_commit_window.rs`：`arm_rename_intent_window`/`pause_at_rename_intent_window`（路径限定 + 一次消费 + 默认不生效；与 DDL 提交窗口同构、键空间独立）——S23 态 A 注入点（测试支撑，非身份证明机制）。

**测试**：`tests/rename_table_test.rs`（新，8 用例：S18 零数据搬移全语义、S19 冲突/no-op、S19 CLI 附加库目标拒绝、S20–S22 引用三面、S23 态 A/态 B、S24 checkpoint+restore 往返、CLI 端到端一条）。

### 与计划的偏差

1. **T10 先行测试时序（诚实记录，非 Iter001 T6 形态的重复）**：实现先于 RED 观察完成（工作区未提交导致无法按文件 stash 出 T9 终态）。为不重复该形态，RED 以**受控摘除实验**真实观察：临时摘除意图写入与 Step 1.5b 收敛（= T9 终态现场），三连跑确认——态 B `rename_crash_after_commit_point_converges_to_new_name` 失败于重开后 `"Table 't2' not found"`（收敛能力缺席，即 Task Definition RED 观察点），态 A 通过（安全面对照）；随后恢复实现跑 GREEN。两次摘除/恢复均以标记注释进行并全部移除，终态 diff 无实验残留。
2. **计划期基表冲突检查需要新 builder 通道**：Plan 预期「builder 拥有 self.tables 与 self.views——两路输入齐备」，实测 `self.tables` 只含本语句引用注册（register_table 通道），不含全库基表——基表冲突面按 `existing_index_names` 先例新增 `existing_table_names` 加性通道 + plan_stage 收集注入（同一冲突检查位置不变，输入通道为等价实现形态）。
3. **附加库目标标记落点**：plan_stage ALTER 臂内联标记（非 `mark_attached_ddl_targets`——该函数只在 CREATE/DROP TABLE 分支调用，ALTER 走通用臂不经它）。CREATE/DROP 先例同型语义。
4. **outcome 载荷扩展**：`Result<()>` → `Result<Vec<(String, String)>>`（改名视图清单）——Database.views 同步的传输面；Plan Context 载明执行器臂协调 views，通道形态为 Act 裁量。
5. **views 注册表加载点移动**：Plan 未指明；收敛改写视图行后，恢复前加载会持旧文本快照（重开视图查询失败）。移到恢复之后 = 同一扫描更晚读点（非实质，行为更正确）。
6. **ALTER 族计划期新增一次 catalog 扫描**（基表名清单收集）——只读、每 ALTER 一次（批 A 全绿见证无回归）。
7. **redo 名翻译**：Plan Context 未载明（Investigation Facts 无此面）；重放按表名解析目标表，改名前提交的记录携带旧名，不翻译则重放 RedoFailed（基本崩溃夹具即触发）。折叠模型在恢复通道内实现（复用意图收集/发布既有结构，非第二套恢复协议）。
8. **S19 冲突文案断言面**：测试按 CREATE VIEW 重名面断言 `already exists`（计划期）；执行器 TOCTOU 为 `DuplicateTable`（`duplicate table: x`）——两道各自既有面，未新增文案。
9. **S18 断言面校准**：PK/UNIQUE 重复经新名断言既有 `Duplicate key` 文案（写口既有面，rename 零改动）。

### 自检发现与修复（Gate 3）

- DropConstraint 既有注释被 RenameTable 臂插入截断（注释归属错位）→ 已复位。
- `build_pk_version_maps` 既有 `.entry(clone())` 被 sed 批量替换误改 → 已恢复原文（recovery.rs 该处 diff 归零）。
- 提取臂注释误指 `mark_attached_ddl_targets` → 已改为实际落点（plan_stage ALTER 臂内联标记）。
- 测试自身缺陷 2 项：T9 用例 nonneg 断言取值 `(3, 0)` 先触发 pos 约束 → 改 `(-3, 5)`；T9 CASCADE 处置后重开视图行数期望 2 → 实为 1（CASCADE 已删 id=2）→ 按处置后现实断言；态 A 夹具 advisory 锁持有（语句任务 + 内层目录写任务双持有）→ abort + join + 放行后重试打开（锁释放即确定性同步信号）。

### 验证（全部真实运行，`--test-threads=1`）

- 新测试：`cargo test --test rename_table_test -- --test-threads=1` → **8 passed; 0 failed**（含 CLI 2 条真二进制）。
- 改写单元：`cargo test --lib parser::rewrite -- --test-threads=1` → **4 passed; 0 failed**。
- 批 A（ALTER/DDL/渲染）：alter_table 6 + alter_constraint 22 + ddl_layout 18 + schema_persistence 11 + drop_persistence 10 → **全 0 failed**（T8 后、T10 后各一轮）。
- 批 B（恢复面）：ddl_crash_recovery 6 + recovery 6 + recovery_e2e 3 + recovery_replay_convergence 3 + recovery_wal_convergence 5 → **全 0 failed**（T10 后与 diff 修正后各一轮）。
- 批 C（视图/差分基础设施）：view 16 + sql_differential 14 + legacy_compat 19 → **全 0 failed**。
- 批 D（checkpoint/WAL）：checkpoint 6 + checkpoint_command 9 + checkpoint_skip 6 + checkpoint_redo_reduction 2 + wal_auto_checkpoint 11 + wal_record 21 → **全 0 failed**；`wal::record` lib 单元 12 passed（含 0x0F roundtrip 与门槛翻正）。
- 批 E（CLI）：cli_test **162 passed; 2 ignored; 0 failed**。
- FK 面：`foreign_key_test` **7 passed**（T9 触碰 FK 门邻面定向）。
- lib 全量：`cargo test --lib -- --test-threads=1` → **617 passed; 0 failed; 1 ignored**（HEAD 既有已知失败 `non_int_primary_key_test::create_table_all_keyable_types_accepted` 未在本批范围；lib 无失败——该断言在 tests/ 集成面，Iter001 记录的失败现场以 Iter004 T13 承载为准）。
- 编译：`cargo build --features cli` 零 error 零 warning（含新文件）。

### Persisted Evidence

- 省略（`none`——Plan Context 默认；全部判定由上述测试命令与 Act Response 承载，可低成本重跑）。

### Experience Candidates

- **Issue 候选（只报告不登记）**：`ALTER TABLE ADD/DROP CONSTRAINT … CHECK` 的目录写无语句级刷盘——`alter_add_check`/`alter_drop_check`（Iter000 交付，`src/storage/data/table_manager.rs`）经 `update_table_checks` 只留脏页，语句成功返回后、close/checkpoint 前崩溃 ⇒ 约束静默丢失。与既有 DDL 持久纪律（create_table/ADD COLUMN 的提交点有序刷盘，「DDL 成功返回前有序落盘」）不一致。证据：本 Cycle 态 B 夹具首版实测——ADD CONSTRAINT 成功 + 崩溃重开后 CHECK 不生效（`Execution error` 期望 23514 实得 AffectedRows），测试以改名前干净重开落盘绕开（`tests/rename_table_test.rs::rename_crash_after_commit_point_converges_to_new_name` 前置段即复现路径）。建议并入后继 fix-batch 或 Iteration 004 收口（`alter_add_check`/`alter_drop_check` 补 `flush_commit_point`，create_table 先例同型；不在本 Cycle 范围，未改动）。
- Runbook 候选：None（一次性夹具机制，无可复用操作路径）。

### 未解决问题

- 无阻塞。遗留 Minor（Plan Review 终审裁量）：执行器臂 `new_name_copy` 克隆形态；ALTER 族计划期扫描的额外成本面；意图窗口注入点属测试支撑（路径限定 + 一次消费，默认零行为变化，未构成身份证明机制——可观察锚点仅为夹具同步信号）。

## Plan Review

- Review Result: rework-required

**Findings**

独立阅读增量 `4a9509a..12362e7`（20 文件 +2239/−53）与上下文代码（`table_manager.rs`、`catalog.rs`、`recovery.rs`、`record.rs`、`rewrite.rs`、`alter_table.rs`、`database.rs`、`pipeline.rs`、`ddl_dml.rs` 全文核对），Act Response 声明与代码逐项一致；Act 报告的验证结论全部沿用（来源：Cycle 000 Act Response「验证」节——rename 8 + 改写单元 4 + 批 A–E + FK 7 + lib 617 全 0 failed；工作区自 Act 运行后无变化，git 只读核对确认）。五项重点核对结论（全部通过）：

1. **六步目录改写序与补偿、TOCTOU 两道、同名 no-op 零目录触碰**：`rename_table`（`table_manager.rs`）六步序与 D10 逐面一致——意图写入（`append_and_wait_checked`，语句首个持久动作，失败零目录触碰）→ 子表 FK 父名 → CHECK 文本 → 视图行 → `rename_column_rows`（列行先行）→ `rename_table_row`（提交点）→ 内存换入；补偿逆序（视图 → CHECK → 子表 FK）且步 6 失败先回退列行；`rename_column_rows` 部分失败可经逆序重调完整回退（按名收集天然幂等）；`outcome.is_closed()` 在提交点后的回退分支完整。同名 no-op 在计划臂（跳过冲突检查）、执行器臂（直接成功）与 `rename_table` 防御臂三处零目录触碰、零意图记录；TOCTOU 执行器复检（`get_table(new) ∨ views.contains(new)` → `DuplicateTable`）与计划期两道（基表 `existing_table_names` + 视图 `self.views`）覆盖名称空间共享（A8）。
2. **`rewrite.rs` 共享改写单元与 visitor 特性**：视图改写只命中 `TableFactor::Table` 单段名（函数名/列名不经该节点）；CHECK 改写只命中 `CompoundIdentifier` 第一段（`t.t` 末段不触碰——单测在案）；不引用旧名返回 `None` 零字节回写；`SELECT <expr>` 包装重解析与取回形态自洽，异常形态诚实报错。`visitor` 特性只加 `VisitMut` trait 与 derive impl（Cargo.lock 新增 `sqlparser_derive`），解析/Display 运行时零变化——批 C（view 16 + sql_differential 14 + legacy_compat 19）全绿沿用见证。
3. **`TableRename` 0x0F 编解码、抬门、Step 1.5b、redo 名翻译**：追加纪律（0x0E 零改动）、载荷 `tx_id(8)|old(str)|new(str)`（0x0E 纪律同型、无数据面载荷）、TryFrom 抬门 + 版本门槛测试翻正（0x10 拒绝）+ 变体级 roundtrip（普通与带 LSN 双形态）；reader 值域注释同步（判别逻辑走 TryFrom 零改动）。Step 1.5b 显式收集臂（不因位点裁剪）+ 已提交过滤 + 逐条 `converge_rename`（五面独立幂等：已新名跳过/仍旧名重做/陈旧意图零触碰）核实成立。**redo 名翻译裁定：必要且方向正确**——不翻译则改名前提交记录重放 RedoFailed（态 B 夹具直接依赖）；折叠模型（意图序表单遍）对改名回退 t→t2→t 核实成立，链式 map 自环论证正确。**但发现同名重建角落的歧义缺口**（见阻塞 finding）——翻译与收敛共用「同名即同谱系」前提，缺口修复落 rework，不否定该偏差的必要性与单谱系正确性。
4. **checkpoint 门控两调用点与 views 后载**：`publish_committed_renames` 并入 checkpoint 会话门（`database.rs:1607` 区域）与备份窗口（`:1729`），与窄化发布同序、失败不 quiesce/不截断；视图注册表加载点移到恢复之后（偏差 5）——同一单次扫描更晚读点，修复了恢复前加载持旧文本快照的缺陷，行为更正确。
5. **受控摘除实验的 RED 证据链**：摘除对象（意图写入 + Step 1.5b 收敛 = T9 终态现场）与 RED 观察点（态 B 失败于重开 `Table 't2' not found`、态 A 通过对照）与 Task Definition T10 的 RED 定义一致；终态源码与 diff 无实验标记残留（本 Review grep 核对：唯一「摘除」出现在 Act Response 正文）。两次摘除/恢复以标记注释进行并全部移除的自述与终态一致。

偏差九项分类（全部非阻塞）：

1. T10 先行测试时序（实现先于 RED，经受控摘除实验真实观察）——**Act 偏离·记录性**：与 Iter001 T6 的「读码论证」形态不同，本轮 RED 是真实三连跑观察（态 B 失败于收敛缺席 + 态 A 对照），TDD 证明目的真实补齐；「工作区未提交无法 stash 出 T9 终态」的成因诚实记录。非阻塞。
2. `existing_table_names` 加性 builder 通道——**Plan 遗漏**（Investigation Facts 误判 `self.tables` 覆盖全库基表；实测只含本语句引用注册）。非实质：`existing_index_names` 先例同型加性通道，冲突检查位置与语义不变；pipeline 注入含扫描失败 58000 诚实化上抛（A3 纪律）。核实通过。
3. 附加库目标标记落点内联（`mark_attached_ddl_targets` 只在 CREATE/DROP 分支调用）——**Plan 遗漏**（未查明该函数调用面）。非实质：语义同型、目标名限定段拒绝语义不变。核实通过。
4. outcome 载荷 `Result<Vec<(String,String)>>`（改名视图清单）——**Plan 载明的协调点之通道形态**，Act 裁量范围。非实质。
5. views 注册表加载点后移——**Plan 遗漏**（未指明恢复前快照陈旧）。行为更正确，非实质。
6. ALTER 族计划期新增一次只读 catalog 扫描——**实现成本面**，批 A 全绿见证无回归。非实质。
7. redo 名翻译——**Plan 遗漏**（Investigation Facts 无此面）。必要且方向正确（见重点 3）；同名角落缺口落 rework。
8. S19 冲突文案断言面（计划期 `already exists` / 执行器 `DuplicateTable` 两道各自既有面）——**Plan 措辞**，非实质。
9. S18 断言面校准（PK/UNIQUE 重复断言既有 `Duplicate key` 文案）——非实质。

自检修复四项核实：注释归属复位、`build_pk_version_maps` 误改恢复（recovery.rs 该处 diff 归零）、提取臂注释落点、两处测试取值/夹具同步（T9 nonneg 取值改 `(-3,5)`、CASCADE 重开行数期望 2→1、态 A advisory 锁同步信号）——逐项与代码现场吻合，诚实且正确。

**阻塞 Acceptance 的实质 finding（本 Review 新发现，Plan 遗漏——组合路径缺口）**：

已提交改名意图（checkpoint 截断前存续于 WAL 与 `committed_renames` 登记）存续期内，以旧名重建对象（CREATE TABLE / CREATE VIEW——提交点刷盘型 DDL，崩溃也持久）后，恢复 Step 1.5b 与 checkpoint `publish_committed_renames`（无崩溃也触发）两路的 `converge_rename` 按「行名 == old ∨ new」定位目标行——同名重建后行歧义不可解：收敛把**崩溃持久的重建表**（列行/视图行/表行三面）错改写为改名目标名，`resolve_name` 把重建表提交的数据记录解析到错误表；重开后守卫缺位使「rename → 重开 → 重建旧名 → 崩溃」序列同样中招（Step 1.5b 收敛不重登记，新会话注册表为空）。违反 R11/S23「恰有一个名字且**全语义**」。偏差分类依据：S23 场景前置只含「RENAME 执行路径受控中断」，本角落是其外的多步状态转换组合（RENAME × 同名重建 × 崩溃/checkpoint）——场景集遗漏（BDD 组合路径扫描缺口），Act 交付与执行依据一致；修复需要新守卫面（建表/建视图/RENAME 目标三入口 + 恢复重登记）、新 Task Definition 与 Gate 2 → 按分类表落 `rework-required`（同 Iteration `001-rework.md`，Iteration Plan 不变）。修复方向已闭合并写入 design D18（pending 名守卫；被替代方案：收敛侧谱系消歧〔结构不可行〕、RENAME 提交点刷盘〔六步多行无单提交页，刷盘中途失败留不可收敛目录态〕、翻译 LSN 门控〔只修半面〕）。附带核对：改名→删新名→崩溃序列**不属本缺陷**——DROP 类「checkpoint 前崩溃 ⇒ 语句丢失」是既有崩溃模型的文档化语义（`drop_persistence_test.rs` 头注与用例锚定），意图通道使已提交 RENAME 在该模型下持久正是 R11 本意。

非阻塞 Minor finding（不创建修复，记录留档）：

- M1：`ddl_commit_window` 的 RENAME 意图窗口注入点——测试支撑（路径限定 + 一次消费 + 默认零行为），与既有 `ddl_commit_window` 同构、键空间独立；可观察锚点仅为夹具同步信号，不构成身份证明机制（无验证归属/判定用途）。留档。
- M2：执行器臂 `new_name_copy` 克隆形态、ALTER 族计划期扫描成本（偏差 6）。留档。
- M3：`rename_table_row`/六步各目录写无语句级刷盘——**非缺陷**：RENAME 的崩溃持久由意图 + 收敛通道承载（D10 设计使然），与本 change 之前确立的「DROP 类语句 checkpoint 前可丢失」异质持久模型并存一致（`drop_persistence_test.rs` 文档化）。留档备查。
- M4：态 B 用例前置段注释载明 ADD CONSTRAINT 刷盘绕开（clean reopen）——随 Iter000 rework（T3-R1）落地后注释事实过时，允许该 rework 同文件注释同步（已写入其 Plan Context Risks）。

**Issue 候选定性（Act Experience Candidates 报告项，本轮裁定）**

`ALTER TABLE ADD/DROP CONSTRAINT … CHECK` 目录写无语句级刷盘——**定性：Iteration 000 既有 Acceptance 的未满足项**（非超出验收边界的新缺陷）。依据：① 代码核实成立——`alter_add_check`/`alter_drop_check`（`table_manager.rs:2018`/`:2111`）经 `update_table_checks`（`catalog.rs:967`，返回页不刷盘）只留脏页，而刷盘先例族四入口（create_table `catalog.rs:360-381`、`update_table_column_count_ddl`、`publish_narrowed_table_row`、`append_secondary_index`）全部提交点刷盘；Act 态 B 夹具首版实测（约束静默丢失）与代码一致。② R4「约束增删在语句边界持久」与 design 背景「走既有 DDL 语句边界持久纪律」、D2「沿 `alter_add_column` 纪律」（该纪律含提交点刷盘）共同界定「语句边界持久」= 崩溃安全的语句边界持久；Iter000 Cycle invariant「持久候选（buffer pool 页变更 + 既有 checkpoint 通道）」措辞弱于该纪律，属 Plan 起草缺口，不构成用户批准的弱化。③ 丢失的是已提交语句的完整效果，超出任何可接受语义。**落位 (a)：Iteration 000 内创建 rework Cycle** `iterations/000-check-constraint-evolution/001-rework.md`（T3-R1：提交点有序刷盘，create_table 先例同型；Gate 2 ready）。(b) 否决理由：与 Iteration 003 的回填/迁移/登记守卫不同故障域，验证边界（崩溃窗口往返 vs 存量校验/回填）不重合；004 Non-goals 排除功能改动且 Map 自身纪律规定缺陷走所属 Iteration 的 repair/rework。Iter000 Cycle 000 已 `accepted`（冻结）故不能当前 Cycle 修复，rework 是唯一承载路径（MS66 Iter005 先例同型）。登记由 experience-recorder 按用户指令后续处理，本 Review 只报告与落位。

**Acceptance Gaps**

- R11/S23 全语义半面：同名重建角落（上节阻塞 finding）——恢复收敛/checkpoint 发布对崩溃持久的重建对象错改写、redo 翻译错表、跨重开守卫缺位。证据：`converge_rename` 的 `find(|r| r.table_name == old || r.table_name == new)` 与五面按名解析（`table_manager.rs` converge 段）；`resolve_name` 全量折叠（`recovery.rs:1299-1310`）；三入口无 pending 守卫（`create_table_with_constraints` 重复名臂、`create_view.rs:55-62`、rename 执行器 TOCTOU）；Step 1.5b 收敛后无重登记（`recovery.rs:1081-1113`）。既有 S23 两态夹具场景本身不受影响（无同名重建序列，用例绿）。
- 既有 Acceptance 其余全部满足：S18–S22、S24 与 R9/R10 交付面无 gap（五项重点核对通过 + 验证结论沿用）。

**Evidence**

- `git diff 4a9509a..12362e7` 全量阅读：`table_manager.rs`（rename_table 六步 + converge_rename + 登记/发布）、`catalog.rs`（rename_table_row/rename_column_rows/update_table_foreign_keys_parent/update_view_row_sql 四通道）、`rewrite.rs`（全文 + 4 单测）、`record.rs`（0x0F 追加/编解码/抬门/roundtrip）、`recovery.rs`（收集臂/Step 1.5b/resolve_name/三臂翻译）、`reader.rs`（注释）、`alter_table.rs`（rename 臂：no-op/TOCTOU/隐式事务/提交后登记/views 同步）、`ddl_commit_window.rs`（意图窗口）、`database.rs`（两调用点 + views 后载）、`pipeline.rs`（基表名收集 + 附加库标记）、`ddl_dml.rs`（提取臂/M1/M2）、`mod.rs`（加性通道）、`plan.rs`/`plan_format.rs`（变体/EXPLAIN）、`tests/rename_table_test.rs`（8 用例全文：S18–S24 + CLI 2 条）。
- 关键现场行号：`table_manager.rs:2018`/`:2111`（Iter000 缺口）、`catalog.rs:967`（update_table_checks 无刷盘）、`catalog.rs:360-381`（create_table ordered flush 先例）、`recovery.rs:1081-1113`（Step 1.5b）、`recovery.rs:1299-1310`（resolve_name）、`table_manager.rs:1077`（committed_renames）、`create_view.rs:55-62`（TOCTOU 先例）、`tests/drop_persistence_test.rs:1-10`（DROP 类崩溃语义锚定）。
- 沿用验证结论（来源 Cycle 000 Act Response，工作区无变化）：rename 8 passed、改写单元 4 passed、批 A–E + FK 7 + lib 617 全 0 failed、`cargo build --features cli` 零 warning。

**Follow-up Decision**

`rework-required`：① 阻塞 finding（同名重建 × 收敛/翻译歧义）违反 R11/S23 全语义，修复需要新守卫面与重登记（新 Task Definition + Gate 2）——超出当前 Cycle 有限修复边界；Act 交付本身与执行依据一致（九项偏差全部非阻塞、五项重点核对通过、验证真实），实现忠实度不构成返工原因，返工对象是计划场景缺口。② Issue 候选定性为 Iter000 既有 Acceptance 未满足项，落位 (a) 并已建 `iterations/000-check-constraint-evolution/001-rework.md`（T3-R1，Gate 2 ready）。两个 rework Cycle 均不改 Iteration Map（repair item 本地编号）；**Iteration 003 本轮不展开**——Map 纪律「当前 Iteration 只有 Review Result 为 accepted 后才能完成并展开下一 Iteration」，002 完成待其 rework Cycle accepted。Minor 四项不修复留档。

**Next Cycle**

`iterations/002-rename-to/001-rework.md`（T10-R1/R2/R3/R4：pending 改名名守卫——`TableManager` 助手 + 建表入口、CREATE VIEW 与 RENAME TO TOCTOU 入口、恢复 Step 1.5b 重登记、角落先行测试；Plan Context ready，Gate 2 PASS）。

**Next Iteration**

None（Iteration 002 未完成——待 `001-rework.md` accepted 后按 Map 展开 `iterations/003-add-column-constraints/000-initial.md`）。
