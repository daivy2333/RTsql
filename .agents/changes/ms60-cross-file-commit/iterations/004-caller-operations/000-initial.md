# Iteration 004 / Cycle 000: 调用方操作——操作注册表、CALL 语句面与提交归属（I099）

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T11、T12、T13（`tasks.md` 任务清单 Iteration 004 行；本 change 最后一个 Iteration）
- Inherited scope: 需求 R7、R9 相应面、R8、R12（`proposal.md`）；设计 D12、D13（`design.md`）；change 级约束——验证分级 Iteration 004 默认档受影响回归集（广批次，`tasks.md` Iteration 004 Verification boundary）、测试串行（构建 `-j 2`、`--test-threads=1`、批间串行）、可归因质量门（clippy all-targets 退出码 0、触及文件 fmt 0 差异）、`proposal.md`「明确不做」全表；Iterations 000–003 已交付成果零回退（ISS46/47 网络面、WAL 组记录/恢复判定/检查通道/checkpoint 门控/协调者原语、ISS48 断言同步、参与事务/组提交组回滚接线/守卫组合面——本 Iteration 只消费不改语义）。
- Excluded scope: 替换内建操作分发（无点名项——proposal A8，交付面为空，Split signal「增加操作先交付」）；操作工具集扩展 API（条件留下/去掉、多文件连接、约束校验——A10 Non-goal）；目录持久化操作（R7 明确不做）；网络服务上的操作注册面（serve 只暴露既有拒绝面）；CLI 会话注册 UX（A11）；附加 DDL/CTAS 拒绝解除；统一跨文件快照；位点格式与 `src/wal/**`；`src/cli/**` 与 `src/network/**` 产品代码（CALL 经既有分派与执行入口自然到达，零改动）。

**Objective**

调用方可注册具名异步操作并经 `CALL name(实参…)` 调用：lib API 在一个打开的 `Database` 上注册（有效期仅本次打开，不写目录），CALL 全链可用——实参限字面量与占位符（其余形态点名拒绝），计划期名字/arity 检查（未注册 42883），操作体获得最小工具集（按当前快照读行、经引擎写路径写行——NOT NULL/UNIQUE/类型门照常上抛），操作为 async 在 await 点让出；其写入与当前事务同一次提交：显式事务内 CALL 经参与机制并入组提交（T8/T9 机制消费）、auto-commit CALL 跨文件按组协议一次提交、单文件走既有路径（字节不变）；放弃回收沿守卫登记 + 既有触发点回收（R9）；serve 路径无注册面（空注册表 42883 点名拒绝）。视图/触发器/CHECK 不调用操作（机制性）。MS60 全范围完成；替换内建交付面为空（proposal A8）。

**Investigation Facts**

- Starting point: 分支 `changes/ms60-cross-file-commit` @ `63d74de`（工作树干净，本展开前零产品改动；下文行号全部对应 `63d74de` 本 Plan 当日逐文件实读）。Iterations 000–003 全部 accepted：000（ISS46/47，Review `cce1530`）；001（T3–T7 WAL 基础，Review `a11e617`）；002（ISS48，Review `71f366d`）；003（T8–T10 显式多文件事务与取消联动，交付 `8d61a37` + 修复轮 `2656680`，最终 Review `63d74de` accepted——`iterations/003-multi-file-tx/000-initial.md` Plan Review）。可沿用的验证结论（来源注明，覆盖未变化）：003 Act Response 当次真实运行——**首个全量全绿基线 2756 passed / 0 failed / 3 ignored 在档**（B0 lib/bins 556/0/1 + 文件批 B1–B15 合计 2200/0/2；`param_binding_test` 28 例随 B9 绿）、clippy all-targets 退出码 0（`pipeline.rs:301` 基线 1 条保留）、触及文件 fmt 0 差异。本 Iteration 的广批次回归以该基线为零回退参照。尚无调用方操作面（全仓 grep 无 register_operation/OperationContext）。Linux x86_64（WSL2），cargo/rustc 1.99.1；构建 `-j 2`、测试 `--test-threads=1`。
- Current-State Evidence（全部 2026-11-29 本 Plan @ `63d74de` 逐文件实读）：

**CALL 解析面（sqlparser 0.44）**

1. `sqlparser = "0.44"`（Cargo.toml :14）；`parse_sql`（`src/parser/ast.rs:7`）以 GenericDialect 解析。`CALL` 关键字**无方言门控**：sqlparser `parser/mod.rs:490` `Keyword::CALL => self.parse_call()`，`CALL name(args)` 与 `CALL name`（无括号）均解析为 `Statement::Call(Function)`（sqlparser `ast/mod.rs:1788`，Display `CALL {function}`）。`Function{name: ObjectName, args: Vec<FunctionArg>}`；实参臂 `FunctionArg::Unnamed(FunctionArgExpr::Expr(Expr))`；占位符 `?` 落 `Expr::Value(Value::Placeholder)`（`is_placeholder_value`，placeholder.rs :69-71）。解析器产品代码零改动即可获得 CALL 语句对象。
2. 现状 CALL 拒绝点：`PlanBuilder::build_plan`（`src/parser/planner/mod.rs:464`）catch-all `_ => Err(PlanError::UnsupportedStatement(unsupported_statement_name(stmt)))`（:609-611）→ 「Unsupported statement type: CALL」、SQLSTATE 0A000——T12 的 S12/S15 用例 RED 形态。前置分类器先例：`classify_transaction_statement` :58、`classify_attach_statement` :128（两者对 Call 均 `Ok(None)`，CALL 是普通语句非会话语句）。
3. 占位符遍历 `Walker::walk_statement`（`src/parser/placeholder.rs:212`）catch-all `_ => Ok(())`（:311）——CALL 实参位不被编号/计数 → 现状 `CALL op(?)` 得「期望 0 实际 N」参数个数错误（pipeline.rs :1655-1668 计划前拒绝）。既有函数实参遍历 `walk_function_args`（:550）与 `walk_function`（:565）可复用；编号改写 `?` → `__param_{i}`（`handle_value` :150、裸 `?` 臂 :189-199）；`count_placeholders` :77 与编号同一遍历规则。
4. plan cache：`is_cacheable(stmt) = matches!(stmt, Statement::Query(_))`（pipeline.rs :4246-4248）——CALL 恒不写缓存（put 侧 :372 被 is_cacheable 短路）；读侧 `execute_staged` :1581 仅空参文本键查询。CALL 无缓存污染面。

**计划面注入点与计划臂**

5. `plan_stage_impl`（pipeline.rs :242）臂结构：CTAS 臂 :254、DDL 臂 :266、CreateView :285、Analyze :295、`_` 通用臂 :317（views 注入 :323、CreateIndex/Drop 索引名注入 :326-334、AlterTable 行存在性 :337-358、`register_table` :359、stats :365、cache put :372）。表名提取 `extract_all_table_names`（:3777）catch-all `_ => Vec::new()`——Call → 空表集 → `register_table` no-op、`routed` 保持空。CALL 取**专用臂**（注入形态同 CreateIndex 先例 :326）。
6. `PlanBuilder`（planner/mod.rs :156）注入通道先例 `set_existing_index_names` :412-414——新增 `operations: HashMap<String, usize>`（name → arity）字段 + `set_operations` 同型（`new()` :278 初始化空）；计划期检查落 `build_plan` 新增 `Statement::Call(function)` 臂（消费注入名单，形态同 `build_create_index`）。
7. 名字归一：`object_name_to_table_name`（ast.rs :339，段 join "."、逐段小写）为注册表键形态；`object_name_parts` :347 保留分段（本面用 flat 键即可——操作注册无 attach 语义）。

**错误面**

8. `PlanError`（`src/parser/error.rs:7`）+ `sqlstate()` :148-166：现无 42883 映射（能力面 0A000 族、表 42P01、列 42703/42702、解析 42601、兜底 58000）；SQLSTATE 映射枚举测试 `planerror_sqlstate_mapping` 同文件 :175-220（新增变体须同步一行）。**新增变体 `UndefinedOperation(String)` → "42883"**（未注册名与 arity 不符共用——D12 单句「名字与 arity 检查（未注册 42883）」）；实参形态拒绝复用既有 `UnsupportedStatement` 能力名通道（0A000，`reject_attached_write` planner/mod.rs :442-449 同型先例），零新增变体。
9. INSERT 值数拒绝文案先例 `insert_count_error`（`src/parser/planner/ddl_dml.rs:185-190`）：`INSERT INTO '{t}' expects {n} values, got {m}`——操作写行**列数门**（事实 19）镜像此形态。

**执行面——两叶子与新臂落点**

10. `execute_stage_routed`（pipeline.rs :441）auto-commit 臂结构：`readonly_rejection` :451 → budget :458 → 列元数据 :462-463 → `match &plan`；DML 臂 :579-692——目标提取 :585-591 → `routed_db` :596 → 目标库只读复查 :597 → **reclaim 先于 begin** :604-609 → `transaction_manager.begin()` :613 → `implicit_tx_guard` :619 → executor :630（`tx_id=Some(tx)`、snapshot `None`）→ 失败 abort 整语句 :661-676 / 成功 `target_db.commit(tx)` :682 + `guard.disarm()`。CALL 臂镜像此结构（begin/守卫/reclaim 在主库；多目标写由操作上下文驱动）。
11. `execute_stage_in_tx_routed`（:1314）：只读拒绝 :1323 → 参与开启点 :1333-1339（`dml_write_target` + `routed.get` + `open_or_reuse_participant`）→ `match &plan`；DDL/CTAS/拒绝族臂 :1347-1411（全部保留）；InsertSelect :1412；`_` 通用臂 :1445-1477——tx id 分流 :1456-1459（附加目标 → 参与 tx id + snapshot `None`；主库 → 主 tx id + `statement_snapshot(Some(tx_id))`）。CALL 无单一写目标——参与开启在上下文逐写发生（机制同点）；臂本体 = 取 handler + 构造上下文 + 运行，无 begin/commit（会话事务拥有生命周期）。
12. `readonly_rejection`（:741-770）计划形状判据、防御臂 `_ => return None` :764——新增 `PhysicalPlan::Call(_) => "CALL"`（可达面：lib 调用方在只读打开的 `Database` 上注册操作后 CALL；CLI/serve 注册表恒空 → 计划期 42883 先于本点）。`is_row_producing`（:778-796）为**非行产语句白名单**（`matches!` 列表）——Call 必须显式加入（否则 `open_rows` 把 CALL 当行产语句放行，违反「非行语句在副作用之前拒绝」）。`dml_write_target`（:802）catch-all → Call 得 `None`——CALL 不触发顶部参与开启点（正确：参与在上下文内按写目标逐个发生）。
13. 机械臂清单（新增变体的平凡臂，编译驱动）：`plan_type_slots` :2197（DML/DDL 族 `=> Vec::new()` :2295-2305 同型加 Call）、`collect_scan_tables` :2358（Call 无扫描表）、`plan_output_names` :3421（`_ => None` 兜底——核实在案）、`get_plan_output_columns`（`src/parser/planner/query.rs:145`，Call → 空列）、`materialize_params` :1790（**语义臂非平凡**：Call 槽位物化）、EXPLAIN 渲染 plan_format.rs :29/:104（EXPLAIN 非 SELECT 在 planner :590-592 先拒——Call 不达渲染）。`create_executor_from_plan`（:2590）新增 Call 臂 = **防御性点名 Err**（「CALL 由语句编排臂执行」——正确流中编排臂驱动的是内部 Insert/Scan 子计划，Call 计划本体不达执行器构造；T13 前显式事务叶子误落此臂即 S13 的 RED 形态）。

**操作上下文的机制复用面（003 已接受交付，只消费不改）**

14. `routed_db` :2510-2518（RoutedTables → `(db, local_name)`）；`open_or_reuse_participant` :2525-2541（未登记 → 目标库 `transaction_manager.begin()` + 主库注册表登记；已登记复用同一参与 tx id）；`participant_scan_snapshot` :2543-2555（参与库自身 `statement_snapshot(Some(参与 tx id))`）；`create_executor_from_plan` 扫描臂 :2618-2742（快照解析 `.or(snapshot)` :2624 等 5 臂）与写臂 :2747-2804（Insert/Upsert/Update/Delete 逐臂 `routed_db` 取目标库资源 + `tx_id.expect`）。**上下文桥**：CALL 语句计划不含表引用（routed 空，事实 5）→ 上下文按运行时表名自解析，构造**单项 `RoutedTables`**（flat → `RoutedTable{db, local_name}`）传入 `create_executor_from_plan`——既有臂按既有合同解析库资源；执行器只收目标库自身 tx id（D10）。
15. 路由别名表可达性：`AttachRoute`（pipeline.rs :63-80，`dbs: HashMap<String, Arc<Database>>` 私有 + `is_registered`/`db_for_alias`）在 `plan_stage_impl` 参数可得（:246 `route: Option<&AttachRoute>`）而两执行叶子只收 `RoutedTables`——CALL 计划无表引用，别名表由 **CallNode 携带**：`route_dbs: Option<HashMap<String, Arc<Database>>>`，plan_stage_impl 的 Call 臂从 route 克隆快照（AttachRoute 增 pub(crate) 只读访问器）。CALL 恒不进缓存（事实 4）→ 快照无跨语句污染；`Database: Clone`（全 Arc 字段）克隆进节点无深拷贝。
16. 解析规则（操作 API 的 String 表名——运行时值无 AST 分段信息）：flat 名按 `.` 分段，**首段命中 `route_dbs` → 附加库**（余段 join 为 local_name）；否则主库 + 全 flat 名。未路由路径（`route_dbs: None`，如 lib `execute_sql` 直调）→ 全部按主库 flat 名（`o.u` → 主库表 "o.u" → `TableNotFound` 既有面——与未 ATTACH 语句的既有语义一致）。String 形态下带点字面主表名与 `alias.table` 不可区分——首段命中别名即按附加解析（Risks 在案）。
17. 提交/回滚归属（T9 已接受机制，键复用）：`commit_dispatch` database.rs :910-919（`take_in_tx_participants` 空 → 单文件既有路径逐字节不变；非空 → `commit_with_participants` :928-966 组提交 + `wait_group_members_resolved` :329-352 收敛等待 + `maybe_auto_checkpoint` 照常）；`rollback` :1147-1186（取出参与者 → `abort_member`（group.rs :145，pub(crate)）逐员既有中止、不写 `GroupDecision(abort)` → 主库既有 abort）。**auto-commit CALL 的写入集并入组**：上下文对附加写目标调 `open_or_reuse_participant(主库, 语句隐式主 tx id, entry)`——注册表以语句主 tx id 为键，臂尾 `database.commit(tx)` 自动组提交、失败 `database.rollback(tx)` 自动组回滚（D12「auto-commit → 语句隐式事务（跨文件时建组，同 D10 机制）」的落点，零新机制）。显式事务 CALL：同函数、键 = 会话事务 id（T8 现状通道，:1333-1339 同型）。
18. 守卫（放弃回收 R9）：`ImplicitTxGuard`（database.rs :253-282，armed Drop → `implicit_transactions` 登记 :279 → 各文件下一触发点 `reclaim_abandoned_implicit_transactions` :988 既有回收中止）；`MultiFileImplicitTxGuard` :292-314（固定 entries 组合封装，003 交付、本轮单元消费）。auto-commit CALL 臂武装主库守卫（DML 臂同型 :619）；**参与文件的守卫由上下文在开启参与事务时逐个武装**（上下文持有 `Vec<ImplicitTxGuard>` 随语句 future 存活——参与者惰性可知，无法预固定 entries；组合原语相同，见 Risks）。T12 单文件面主库守卫即覆盖放弃回收；T13 补参与文件守卫达多文件。
19. 写行执行通道：`PhysicalPlan::Insert(InsertNode{table_name, columns, values, param_slots})`（plan.rs :216-226）+ `create_executor_from_plan` Insert 臂 :2747-2759 → `InsertExecutor`（`src/executor/insert.rs:46`）——日期 coerce :130、FLOAT 升格 :141、NOT NULL :158、键位类型门 :172、PK 重复 :188、UNIQUE :206、一般类型门 :229 全在线，`tx_id` 进版本头 :256/WAL :278-286/`record_version` :289。**列数门必须在上下文**：InsertExecutor 逐行 zip schema（:130-134 截断）+ `pk_index` 直索引——宽度不足即越界，上下文先 `load_table_meta` 校验 `values.len() == 列数`（文案镜像 `insert_count_error` 形态，事实 9）。读行通道：DataScan/Scan 臂（:2636/:2618）+ 快照穿线（参与文件 :2543 现状通道；未参与附加文件维持主快照穿线——003 事实 8 现状口径）。
20. 完成标签：`SqlOutcome::AffectedRows(u64)`（`src/result.rs:32`）→ CLI 渲染（cli/mod.rs :1363-1365 `QueryPayload::Affected`）与协议 `to_response` 既有映射零新增面。CALL 的 AffectedRows = 本次执行**经上下文写行的引擎计数**（`write_row` 每行 1，上下文累加；handler 无第二返回通道——A10 最小面，见 Risks）。`ExecResult::AffectedRows`（executor/result.rs :8-14）为执行器既有返回形态。

**会话层挂接（零改动验证）**

21. CLI：`execute_statement`（cli/mod.rs :1251）普通语句路径 :1330-1338——`plan_stage_routed` → `tx_session.tx_id()` 有无分流 `execute_stage_in_tx_routed`/`execute_stage_routed`。CALL 计划/执行臂就位后自动到达；CLI 无注册通道 → 注册表恒空 → 计划期 42883（A11）。ATTACH/事务分类器对 Call `Ok(None)`（事实 2）→ CALL 走普通语句臂。
22. 网络 serve：`SqlHandler::execute`/`execute_for_pg`（`src/network/handler.rs:18/:38`）→ `Database::execute_sql`（database.rs :813）→ 同一管道；Extended prepare 面 `plan_prepared`（pipeline.rs :1723）→ `plan_stage_uncached`（:205）→ 同一 Call 计划臂。serve 的 `Database` 注册表恒空 → Simple 与 prepare 均 42883 点名拒绝（S15 serve 段 = 管道级拒绝的协议面见证，产品零改动）。
23. lib 事务路径：`Database::execute_in_tx[_with_params]`（database.rs :1190/:1201）→ `execute_stage_in_tx`（RoutedTables 恒空，003 事实沿用）——lib 显式事务 CALL 经此路径写主库表；跨文件显式 CALL 测试走路由在事务叶子（`plan_stage_routed` + `execute_stage_in_tx_routed`，`cross_db_dml_test.rs` 夹具先例 `routed_plan` :1249 区域）。
24. 组面测试缝（S13 取消变体夹具，003 交付在档）：暂停点 `arm_group_prepare_window`/`arm_group_decision_window`（`src/transaction/group_window.rs:75/:86`，按主库路径布防、一次消费、默认不生效）；`spawn` + `JoinHandle::abort` 取消形态（group_statement_matrix_test 先例）；WAL 直读断言 `wal_records`（group_tx_session_test 先例）。`GroupMember` group.rs :44、`GroupCoordinator::commit_group` :236（本 Iteration 零改动）。

**注册表落点与有效期**

25. 无既有运行时操作注册表面可复用（全仓 grep 无 register_operation/OperationContext 命中；标量函数 `REGISTRY` 为编译期常量 `src/executor/function.rs:21-46`，语句表达式面，值类型/生命周期与操作无共享——D13：操作是语句面不是函数面，T11 Preserve 其零变化）。Scope Control 优先序结论：注册表 = `Database` 新增一个 `Arc<Mutex<HashMap<String, RegisteredOperation>>>` 字段（最小新增；会话作用域注册表先例 = `AttachSession`/`in_tx_participants` :227 形态），`register_operation` 为唯一写入面。构造点：open 族构造子汇聚的单点初始化（Act 落位以实际构造函数为准——非实质）。
26. 有效期 per-open（A11 字面落点）：字段 open 时空、`Database: Clone` 句柄共享同一 Arc（同一次打开）、close 后实例弃 → 重开为新实例空注册表；注册为纯内存插入——不写目录、无伴生文件、无 WAL 记录（单元见证 + S12 重开 42883 集成见证）。

**Code and Critical Path**

T11（注册表）：`src/database.rs` 新增 `operations` 字段（:227 `in_tx_participants` 同型 Arc<Mutex<HashMap>>）+ `RegisteredOperation{arity, handler}` + `OperationHandler` 类型（`Arc<dyn Fn(OperationContext, Vec<Value>) -> Pin<Box<dyn Future<Output = Result<(), SqlError>> + Send>> + Send + Sync>`——语句 future Send 合同要求 handler future Send）+ `pub fn register_operation(&self, name: &str, arity: usize, handler: OperationHandler) -> Result<(), SqlError>`（键小写归一；重复名 → 点名 Err，不覆盖）+ pub(crate) 查询/快照助手（计划期 names+arity 快照、执行期 handler 取出）。类型公共面（OperationContext/OperationHandler）随 lib API 导出，pipeline 内部件保持 pub(crate)。

T12（CALL 语句面与桥）：placeholder.rs walker `Statement::Call` 臂（:311 catch-all 前，复用 `walk_function_args`）→ error.rs `UndefinedOperation`（42883 + 映射测试行）→ planner `operations` 字段 + `set_operations` + `build_plan` Call 臂（名字 flat 小写查注册表 → 未注册/arity 不符 `UndefinedOperation` 点名；实参白名单 `Unnamed(Expr(Value))`，`Value::Placeholder(__param_i)` → 槽位、其余 Value → 字面量经 `value_from_sqlparser`，其余形态 `UnsupportedStatement` 能力名 0A000；构造 CallNode）→ plan.rs `PhysicalPlan::Call(CallNode{name, args, param_slots, route_dbs})` + `CallParamSlot{position, param_index}`（占位符位计划期置 `Value::Null` + 槽）→ plan_stage_impl Call 专用臂（`set_operations(database 注册表快照)` → build_plan → route_dbs 快照回填）→ 机械臂（:778 Call 加入非行产列表、:741 `Call(_) => "CALL"`、:1790 Call 槽位物化、:2197/:3421/query.rs:145 平凡臂、:2590 防御 Err）→ `OperationContext`（owned 字段：主库 Arc、route_dbs、主 tx id、budget Arc、守卫容器、写行计数）+ `read_rows`/`write_row`（T12 解析 = 主库 flat 名）+ auto-commit Call 臂（reclaim → begin 主库 + 守卫 → handler → 成功 `database.commit`（单文件路径）+ disarm + AffectedRows(计数)；失败 `database.rollback` + disarm + 原错误）。CLI/网络零改动（事实 21/22）。

T13（事务归属）：CallNode.route_dbs 消费——上下文解析规则生效（事实 16）；附加写目标 → 单项 RoutedTables + `open_or_reuse_participant`（键 = 当前主 tx id）+ 参与守卫武装（`Vec<ImplicitTxGuard>`）；`execute_stage_in_tx_routed` 新增 Call 臂（:1445 前——handler + 会话 tx id + 语句快照上下文，无 begin/commit，失败 Err 事务保持活跃）；auto-commit 臂组提交/组回滚经 `database.commit/rollback` 现状分流自动生效（事实 17）；`tests/caller_operation_tx_test.rs`（S13 两态、S14 组提交/放弃回收/单文件见证、S15 serve TCP 42883）。

**Task Definitions**

### T11: 操作注册表与有效期边界

- Requirement/Scenario: R7 / S12（注册、有效期段）
- Depends on: None（Iteration 001 原语在档沿用；注册表自身零协议依赖）
- Targets: `src/database.rs`（`operations` 字段 + 构造点初始化 + `RegisteredOperation`/`OperationHandler`/`OperationContext` 类型定义与导出 + `register_operation` pub API + pub(crate) 查询/快照助手）；单元测试（database.rs `#[cfg(test)]`）
- Current behavior: 无任何运行时操作注册面（事实 25）；`Database` 克隆共享全部 Arc 字段（:175 `#[derive(Clone)]`）
- Required behavior: (a) `register_operation(name, arity, handler)` 登记成功，键为 name 小写归一；(b) 重复名登记 → `Err` 点名（已有注册不受影响，不覆盖）；(c) arity 存储并可经 pub(crate) 快照/查询面取得（T12 计划臂与执行臂消费）；(d) 有效期 per-open：同一次打开的克隆句柄共享注册表；close 后重开的新实例查询为空（集成见证在 T12 S12）；(e) 注册不写目录、无伴生文件、无 WAL 记录（纯内存插入）；(f) `OperationHandler` future 为 Send、`OperationContext` 字段全 owned/Arc（Send）——语句 future 的 Send 合同不破
- Preserve: `function.rs` REGISTRY 与标量函数面零变化（D13）；`Database` 既有字段、构造序列与 Clone 语义零变化（仅新增字段与初始化行）；`src/wal/**`、catalog、plan cache 零触碰；`in_tx_participants`/`pending_group_ids` 既有注册表语义不变
- Forbidden: 注册表持久化（目录/WAL/位点）；重复名覆盖语义；全局静态注册表（A11 被替代面）；非异步或非 Send 的 handler 形态；注册面以外的 `Database` pub API 扩增
- First test: `src/database.rs` 单元 `register_operation_registers_reports_duplicates_and_per_open_validity`——登记 → 快照回读（arity 相符）；同名再登记 expect Err；新开实例（临时目录第二文件或 `:memory:`）查询为空；注册后 `wal_pending_at_open()` 为 false 且 WAL 无新记录断言。RED = `register_operation` 符号不存在（编译失败——新 API，测试即规格；编译错误输出留档即为 RED 观察）。命令 `cargo test -j 2 --lib --bins -- --test-threads=1`（过滤运行该单元确认）
- GREEN condition: 同命令该单元绿且 lib/bins 批全绿（基线 556 passed / 0 failed / 1 ignored，新增单元使计数上行）
- Verification: 见下方 Verification 表 T11 行
- Stop when: open 族构造子无单点初始化位置（字段漂移风险无法以等价最小形态消除）；`OperationHandler` 的 Send/异步形态与语句 future Send 合同冲突

### T12: CALL 语句面与操作执行桥（auto-commit 单文件全链）

- Requirement/Scenario: R7 / S12、S15（非 serve 段）
- Depends on: T11
- Targets: `src/parser/placeholder.rs::walk_statement`（`Statement::Call(function)` 臂 → `walk_function_args`，:311 catch-all 前）；`src/parser/error.rs`（`UndefinedOperation(String)` 变体 + Display + `sqlstate()` 42883 + :175 映射测试行）；`src/parser/planner/mod.rs`（`operations` 字段 + `set_operations` + `build_plan` 的 `Statement::Call` 臂：名字/arity 检查 42883、实参形态白名单与 0A000 点名、占位符槽位、CallNode 构造）；`src/executor/plan.rs`（`PhysicalPlan::Call(CallNode)` + `CallNode{name, args, param_slots, route_dbs}` + `CallParamSlot{position, param_index}`）；`src/pipeline.rs`（plan_stage_impl `Statement::Call` 专用臂——`set_operations` 注入 + route_dbs 快照回填 + `AttachRoute` pub(crate) 只读访问器；机械臂：:778 is_row_producing、:741 readonly_rejection `Call(_) => "CALL"`、:1790 materialize_params Call 槽位臂、:2197 plan_type_slots、:3421 plan_output_names、query.rs :145 get_plan_output_columns、:2590 create_executor_from_plan 防御 Err；执行桥：`OperationContext` 的 read_rows/write_row——T12 解析 = 主库 flat 名 + 列数门 + 单项 RoutedTables 主库形态——与 auto-commit Call 执行臂）；`tests/caller_operation_test.rs` 新集成测试（S12 + S15 非 serve）
- Current behavior: `CALL …` → 「Unsupported statement type: CALL」（0A000，planner :609 catch-all）；`CALL op(?)` → 参数个数「期望 0 实际 N」（占位符不被编号，事实 3）；无任何 CALL 计划/执行面
- Required behavior: (a) `CALL name(字面量|占位符…)` 计划通过（注册名 + arity 相符）；空注册表/未注册名 → `UndefinedOperation` 点名 42883；arity 不符 → 同变体点名 42883（含期望/实际数）；实参含列引用/子查询/命名参/wildcard/非值表达式 → `UnsupportedStatement` 能力名点名 0A000；(b) auto-commit CALL 执行：handler 收到实参值（字面量直传、占位符经编号→槽位→物化）；`write_row` 经 InsertExecutor 全门（NOT NULL/PK 重复/UNIQUE/类型违反照常上抛——零副作用拒绝语义不变）；`read_rows` 按语句快照（RR `statement_snapshot(Some(tx))` → `None` 自写可见机制、RC 语句视图——与两叶子 `_` 臂同源解析）；成功 → 主库 begin/commit 既有单文件路径（`commit_dispatch` 空注册表分支——WAL 无组记录），返回 `AffectedRows(写行计数)`（CLI 渲染 Affected 既有映射）；失败 → 主库 rollback、原错误返回、守卫解除；(c) 操作为 async——CALL future 在 await 点丢弃即停；主库守卫武装 → 下一触发点回收（单文件放弃回收）；(d) 占位符实参全链成立（含 `execute_with_params` 通道个数校验通过）；(e) per-open 有效期集成见证（S12 重开 42883）；(f) `read_rows`/`write_row` 在 T12 只解析主库 flat 名——带附加别名前缀的名字按主库表名处理（TableNotFound 既有面；附加解析 T13 交付）
- Preserve: 两执行叶子既有臂逐字节（DML/DDL/InsertSelect/query/拒绝族臂零改动——Call 是新增臂，既有语句不进新臂）；`is_cacheable` 语义（CALL 恒不缓存，plan_cache_test 全绿）；占位符既有形态拒绝面（`?N`/命名/DDL/混用——walker 仅新增 Call 臂，`param_binding_test` 28 例绿）；标量函数词表与聚合面零变化（`function.rs` 零触碰）；EXPLAIN 面（Call 不达渲染）；`readonly_rejection` 判据形态（Call 为新增写形状臂）；`parser_test`/`planner_test`/`insert_select_test` 全绿
- Forbidden: 修改两叶子既有臂或 `create_executor_from_plan` 既有臂；CALL 进 plan cache；视图/触发器/CHECK 产生 CALL（机制性——不新增任何调用通道）；附加写目标参与（T13 范围）；改 `function.rs` REGISTRY；`src/cli/**`/`src/network/**` 产品代码；为 CALL 新增 WAL 记录类型或协议消息
- First test: `tests/caller_operation_test.rs` S12 用例 `registered_operation_call_writes_via_engine_and_expires_per_open`（lib 形态，临时目录两阶段）：`Database::open` → 建表 `t(id INT PRIMARY KEY, v STRING)` → `db.register_operation("add_row", 2, handler)`（handler 内 `ctx.write_row("t", vec![Value::Int(arg0), Value::String(arg1)])`）→ `db.execute_sql("CALL add_row(7, 'x')")` expect `Ok(AffectedRows(1))` → SELECT 见行 → 块作用域 drop（close）→ 重开 → `CALL add_row(8, 'y')` expect Err（sqlstate 42883）。**现状 RED**：首个 CALL 失败于「Unsupported statement type: CALL」。命令 `cargo test -j 2 --test caller_operation_test -- --test-threads=1`
- GREEN condition: 同命令全绿（S12 + S15 非 serve 用例：空注册表 CALL 42883〔lib + CLI 形态 `run_cli` 先例〕、未注册名 42883、arity 不符 42883、列引用/子查询实参 0A000 点名、占位符实参全链 `CALL op(?, ?)` 经 `execute_with_params`、操作内 UNIQUE/NOT NULL 违反照常上抛〔错误 sqlstate/文案为引擎既有门面〕、await 让出：spawn CALL + handler 内 yield 点 abort → 主库守卫登记 → 下一条写语句前回收〔重开无半途写〕）；`cargo test -j 2 --test parser_test --test planner_test --test param_binding_test --test plan_cache_test --test insert_select_test -- --test-threads=1` 全 0 failed；lib 批新单元绿
- Verification: 见下方 Verification 表 T12 行
- Stop when: sqlparser Call AST 形态与事实 1 不符（args 结构/Display 差异致实参提取不成立）；CallNode 携带 route_dbs 与 `PhysicalPlan` 既有 derive 合同冲突且无等价形态；上下文所有权与 handler future 的 Send/'static 冲突无最小解；占位符编号与物化在 CALL 位双重改写（编号后残遗漏槽）

### T13: 操作并入提交与拒绝面——显式事务、组提交、守卫与 serve 见证

- Requirement/Scenario: R7、R9 / S13、S14、S15（serve 段）
- Depends on: T12
- Targets: `src/pipeline.rs`（上下文附加解析生效：route_dbs 命中 → 单项 `RoutedTables` + `open_or_reuse_participant`（:2525，键 = 当前主 tx id）+ 参与守卫 `Vec<ImplicitTxGuard>` 武装（`Database::implicit_tx_guard` :974 pub(crate) 既有）；auto-commit 臂扩展（参与守卫收集——组提交/组回滚经 `database.commit/rollback` 现状分流自动生效，零新机制）；`execute_stage_in_tx_routed` 新增 `PhysicalPlan::Call` 臂（:1445 `_` 臂前——handler + 会话主 tx id + 主库语句快照上下文，无 begin/commit）；`tests/caller_operation_tx_test.rs` 新集成测试（S13、S14、S15 serve——TCP 夹具沿 pg_integration/pg_extended 先例）
- Current behavior: T12 后——显式事务内 CALL → `create_executor_from_plan` 防御 Err（T12 钉死的编排面点名错误）；auto-commit CALL 写附加别名目标 → 主库 TableNotFound（route_dbs 未消费）；多文件 CALL 放弃 → 仅主库守卫登记（参与文件写不回收）
- Required behavior: (a) S13 显式事务：会话事务内语句写 m.t + CALL 写 o.u（参与开启，`open_or_reuse_participant` 会话 tx id 键）→ COMMIT → 两文件全有（组提交记录面：主库 WAL 含 `GroupDecision(commit)`、两文件各含 `GroupPrepare` 与 `CommitTxn`——`wal_records` 直读）；决议前取消（`arm_group_prepare_window` + spawn + abort，group_statement_matrix 先例）→ 全体回滚；语句失败参与事务保持活跃（S1 语义镜像——CALL 内写失败同判）；(b) S14 auto-commit：CALL 操作写 m.t + o.u → 一次组提交两文件全有（同上记录面断言）；CALL future 中途丢弃 → 主库与参与文件 tx id 全部守卫登记 → 下一触发点回收（重开两文件无该写）；单文件写入 CALL 走既有路径（WAL 直读无组记录——字节见证）；(c) S15 serve：TCP 连接发 `CALL …` → ErrorResponse 42883（Simple 面；prepare 面同管道）；(d) 上下文解析规则生效（route-first；未路由路径主库 flat 名行为不变——T12 面零回退）
- Preserve: T8–T10 交付面零回退（参与注册表语义、`commit_dispatch`/`rollback` 分流、`open_or_reuse_participant` 每文件每事务一个、D10 tx-id 独立——附加执行器只收参与 tx id）；CLI/网络产品代码零改动；单文件 CALL 既有路径字节不变（T12 交付面）；`group_tx_session_test`/`group_statement_matrix_test`/`group_commit_protocol_test`/`group_recovery_test` 零改动全绿；`readonly_rejection` 优先级（Call 只读拒绝先于一切效果）；T7 暂停点语义（仅测试装载）
- Forbidden: 改 `commit_group`/unwind/暂停点语义或签名；给回滚写 `GroupDecision(abort)`；主库 tx id 进入附加文件任何记录/可见性判定（D10）；为回收新增专用协议字段或判定层（守卫登记 + 既有回收路径是既有可观察锚点）；注册表跨打开持久化；`src/cli/**`/`src/network/**`/`src/wal/**` 触碰
- First test: `tests/caller_operation_tx_test.rs` S13 用例 `operation_in_explicit_tx_commits_with_group_and_cancels_before_decision`（lib 路由形态，`routed_plan` 夹具先例：`plan_stage_routed` + AttachRoute 直构）：注册操作（写 o.u）→ 主库 `begin` → 路由执行 INSERT m.t → `execute_stage_in_tx_routed(db, call_plan, tx_id, &routed)` → `db.commit(tx)` → 重开两文件两行均在 + WAL 直读组记录；取消变体：`arm_group_prepare_window` 定位 + spawn commit + abort → unwind → 重开均无该写。**现状 RED**：CALL 计划在显式事务叶子落 T12 防御 Err。命令 `cargo test -j 2 --test caller_operation_tx_test -- --test-threads=1`
- GREEN condition: 同命令全绿（S13 两态 + S14 组提交/放弃回收/单文件见证 + S15 serve 42883）；既有见证批全 0 failed（见 Verification 表 T13 两行——003 交付面 + 内建语义 + 取消 + CLI 面批；network 批）
- Verification: 见下方 Verification 表 T13 行
- Stop when: route_dbs 快照在 plan_stage_impl 不可得（AttachRoute 访问器受阻）；显式事务臂的上下文构造与会话 tx 所有权冲突无等价形态；参与守卫 drop-登记与既有回收触发次序冲突（登记后无可达回收点）；auto-commit 组提交在语句隐式键下不成立（`commit_dispatch` 取出与会话显式键冲突——调查有误）

**Invariants**

- 五项内建语义保持（R8）：`function.rs` REGISTRY 与标量函数面零变化；聚合词表不变；`cross_db_query_test`（21）与 `cross_db_dml_test` 既有面全绿；视图/触发器/CHECK 不调用操作——机制性满足（视图展开走 `build_query` 永不构造 Call；引擎无触发器机制；CHECK 建表期点名拒绝〔MS23〕），不新增任何调用通道。
- 单文件可观察行为不变（R12）：注册表空路径（全部既有语句面）逐字节不变——既有臂零改动、新臂仅 Call 计划可达；plan cache 语义不变（CALL 恒不读写）；`parser_test`/`planner_test`/`param_binding_test`/`plan_cache_test`/`insert_select_test` 全绿。
- ISS45–48 与协议字节零回退：`src/network/**` 产品代码零触碰；CALL 的 serve 拒绝走既有 ErrorResponse 通道——42883 为新增 SQLSTATE 值，仅出现在 CALL 面，既有语句错误面字节不变；网络批全绿；`param_binding_test` 28 例绿。
- 有效期仅本次打开（R7/A11）：注册表 per-Database-instance 内存（克隆共享、close 即逝、重开为空）；注册不写目录、无伴生文件、无 WAL 记录；无全局静态表。
- tx-id 空间按库独立（D10）：auto-commit CALL 参与键 = 语句隐式主 tx id、显式 CALL 键 = 会话事务 id；附加文件执行器只收其自身参与 tx id；参与快照按参与库自身解析（:2543 现状通道）；未参与附加读维持主快照穿线现状（003 事实 8 口径）。
- 组协议合同不变：决议持久化即终局；组回滚不写 `GroupDecision(abort)`；T7 暂停点仅测试装载、不携带运行身份；`commit_group`/unwind 语义与签名零改动。
- 放弃回收沿既有机制（R9）：守卫析构登记 → 各文件下一写触发点/checkpoint 回收；不新增回收协议、专用字段或判定层。
- 测试全程串行（构建 `-j 2`、`--test-threads=1`、批间串行）；不新增身份证明机制或判定层；断言直读 WAL 文件/查询结果/错误 sqlstate/退出码。

**Acceptance**

1. T11 注册表面：注册/重名点名/arity/per-open 有效期/无持久化/克隆共享。映射 R7、T11、`src/database.rs` 单元。
2. T12 CALL 面：S12 全链（注册 → CALL 写行经引擎门 → 查询见证 → 重开 42883）、S15 非 serve 拒绝面（空注册表/未注册/arity 42883；实参形态 0A000 点名）、占位符实参全链、auto-commit 单文件提交既有路径、async 让出与单文件放弃回收。映射 R7、T12、`tests/caller_operation_test.rs`。
3. T13 事务归属面：S13 显式事务全有全无 + 决议前取消联动、S14 组提交 + 放弃回收 + 单文件字节见证、S15 serve 42883。映射 R7、R9、T13、`tests/caller_operation_tx_test.rs`。
4. 回归面（默认档广批次）：lib+bins、解析/计划/占位符/缓存批、cross_db 与显式事务批、CLI 会话批、取消批、003 组面批、network 批各自 failed 0；质量门（clippy all-targets 退出码 0——`pipeline.rs:301` 基线 1 条保留；触及文件 fmt 0 差异）；无 TODO/FIXME/unimplemented 残留。映射 `tasks.md` Iteration 004 Verification boundary、Invariants。

**Verification**

全部命令串行（`-- --test-threads=1`）；构建 `-j 2`。执行顺序：T11 单元 RED（编译）→ 实现 → GREEN → T12 RED → 实现 → T12 GREEN → T13 RED → 实现 → T13 GREEN → 质量门（先于回归批——001 Cycle Finding 1 时序教训）→ 广批次回归。零回退参照：003 基线 2756/0/3（各批 failed 0）。

| 目的 | 命令 | 通过条件 |
|---|---|---|
| T11 RED / GREEN | `cargo test -j 2 --lib --bins -- --test-threads=1` | RED：注册表单元符号缺失（编译失败，输出留档）；GREEN：新单元绿、lib/bins 批全绿（基线 556/0/1，计数上行） |
| T12 RED / GREEN | `cargo test -j 2 --test caller_operation_test -- --test-threads=1` | RED：S12 首个 CALL 失败于 Unsupported statement type: CALL（0A000）；GREEN：S12 + S15 非 serve 用例全绿 |
| T12 既有见证 | `cargo test -j 2 --test parser_test --test planner_test --test param_binding_test --test plan_cache_test --test insert_select_test -- --test-threads=1` | 全 0 failed（解析/计划/占位符/缓存/INSERT SELECT 既有面零回退） |
| T13 RED / GREEN | `cargo test -j 2 --test caller_operation_tx_test -- --test-threads=1` | RED：S13 失败于 T12 防御 Err；GREEN：S13/S14/S15 全绿（S14 组提交变体与 S15 serve 在 T12 后机制已成立——书写即 GREEN 用例如实在 Act Response 注明，失败按 First test 处置规则定位） |
| T13 003/内建见证 | `cargo test -j 2 --test cross_db_dml_test --test cross_db_query_test --test explicit_tx_test --test statement_cancellation_test --test tx_statement_test --test cli_session_test --test session_lifecycle_test --test attach_session_test --test readonly_session_test --test group_tx_session_test --test group_statement_matrix_test --test group_commit_protocol_test --test group_recovery_test -- --test-threads=1` | 全 0 failed（003 交付面 + R8 内建语义见证 + 取消 + CLI 面零回退） |
| T13 网络见证 | `cargo test -j 2 --test pg_extended_test --test pg_messages_test --test pg_protocol_test --test pg_integration_test --test network_protocol_test --test network_server_test -- --test-threads=1` | 全 0 failed（ISS45–47 零回退 + 协议错误面字节） |
| clippy 门 | `cargo clippy -j 2 --offline --locked --all-targets --message-format=short` | 退出码 0（`pipeline.rs:301` 基线 1 条保留；新触文件 0 告警） |
| fmt 门 | `rustfmt --check --edition 2021 --config skip_children=true <触及 src 文件清单> tests/caller_operation_test.rs tests/caller_operation_tx_test.rs` | 0 差异（先于回归批执行；`skip_children` 防递归误格式化复发） |
| 残留检查 | `grep -rn 'TODO\|FIXME\|unimplemented' <触及文件>` | 无输出 |

验证分级确认（`tasks.md` Iteration 004 已登记边界执行，不改档）：本 Plan 逐文件实读确认改动面为纯增量臂——两执行叶子既有臂、`create_executor_from_plan` 既有臂、`commit_dispatch`/`rollback`/`open_or_reuse_participant`/`participant_scan_snapshot` 等生命周期与参与机制全部只消费零改动；新增面 = placeholder walker Call 臂、planner Call 臂 + 注入字段、plan.rs Call 变体、plan_stage_impl Call 臂、机械平凡臂（is_row_producing/readonly_rejection/materialize_params/type_slots/output_names）、执行桥与两 Call 执行臂、database.rs 注册表字段。不触数据格式、不触恢复分类、不改任何既有分派臂的既有行为——「CALL 为纯增量语句臂」结论经调查成立，默认档广批次维持（不跑全量套件）。广批次清单已具化为上表（003 交付面批因 `commit_dispatch`/参与注册表为本 Iteration 直接消费面纳入受影响回归集，仍在默认档内；不计入 M19 全量分批——新测试文件使 `ls tests/*.rs` 计数变化不影响本档位）。若 Review 发现共享面回归，按 replan 升级档位并记录理由（`tasks.md` 既有条款）。

**Gate 2 Readiness**

PASS（2026-11-29）。计划审查逐项通过：无 TBD/TODO（注册表键与重复名语义、handler/上下文类型合同〔Send/owned〕、实参白名单与两类拒绝的 SQLSTATE〔42883 UndefinedOperation / 0A000 能力名〕、CallNode 槽位与物化、route_dbs 快照通道、上下文解析规则、auto-commit 键 = 语句隐式主 tx id、显式臂无 begin/commit、列数门在上下文、AffectedRows 机械计数——全部钉死）；无未批准裁剪（RTM R7/R9 行不变——替换内建交付面为空是 MS60 Scope 自身定义 + proposal A8，非本 Iteration 裁剪）；tasks/design/Cycle 一致（T11–T13 与 `tasks.md` 摘要逐条对应，D12/D13 为设计权威，任务边界细化〔上下文机制在 T12 落地、事务归属验收在 T13〕属「Plan 以当时的代码补齐细节」授权内，可验证结果未变）；Investigation Facts 来自 `63d74de` 本日逐文件实读（26 组行号级事实，含 sqlparser 0.44 源码核实），Iterations 000–003 已接受结论按沿用链引用（003 最终 Review `63d74de` accepted；消费面——commit_dispatch/参与注册表/守卫/暂停点/执行臂行号逐一在当前 revision 核实未变）；每任务含完整执行依据（Targets/Current/Required/Preserve/Forbidden/First test〔RED 形态具体到失败文案〕/GREEN/Stop when）；调用者、影响范围与测试入口已定位（两叶子臂落点 :441/:1314、机械臂逐点、CLI/serve/lib 三挂接零改动验证、新测试文件两枚与命令齐备）；无关范围未触碰（`src/cli/**`/`src/network/**`/`src/wal/**`/`function.rs`/T7 原语/既有臂全部列为 Preserve/Forbidden）；Iteration Plan 覆盖 T11–T13 且 Map 已登记（平衡审计在 `tasks.md`：三者一个稳定结果「增加操作可用且并入提交」）；新 Act 只读公共规则与本 Cycle 即可建立第一个先行测试（T11 单元的断言面、T12/T13 集成用例的语句序列、RED 文案、命令、夹具先例行号齐备，无需回读 Analysis 或前序 Iteration）；非实质未知项（构造点落位、上下文定义位置、槽位类型复用形态、handler 具体写法、防御 Err 文案）留在 Risks 且不涉及接口或错误语义；验证直接证明目标行为——S13/S14 走真实文件与真实句柄丢弃/取消、S15 走真实 TCP serve、WAL 断言直读文件、错误断言直读 sqlstate，无身份证明机制与判定层（暂停点沿验收先例）；验证分级经调查确认维持默认档广批次（纯增量结论 + 具化批次清单写入 Verification）；Persisted Evidence 省略（none——全部命令可低成本复现，测试用临时目录随测随建，四问无法回答 required 的项不存在）。批准来源：autopilot goal 注入（用户 goal「继续做下一个ms，把那两个新发现的iss在规划在内进行解决，另外后续在auto模式下发现的iss都直接登记后在当前存活change规划新iter进行解决，这是技能体系内允许的」构成 MS60 / change `ms60-cross-file-commit` 范围内阶段推进的显式授权，本展开〔Iteration 004 → 首个 Cycle〕的 Gate 2 批准检查点视为已批准，检查标准不降低）。SKIPPED：仓库级 `cargo fmt --check` 与 deny clippy（基点既红——ms58/ms59 与本 change Iterations 000–003 已确立的可归因质量门替代并被用户接受，授权来源同前五条 Gate 记录）。无 BLOCKED。

**Risks and Notes**

- `MultiFileImplicitTxGuard`（003 交付）的固定 entries 形态与惰性参与者不匹配：auto-commit CALL 的参与文件在 handler 运行中逐个开启，无法在臂入口预固定 entries——本 Iteration 的守卫机制 = 上下文持有的 `Vec<ImplicitTxGuard>`（同一底层原语的组合；语义等价：放弃时逐文件登记 → 各文件既有回收路径中止）。`MultiFileImplicitTxGuard` 本体保留 003 交付形态（单元消费 + `#[cfg_attr(not(test), allow(dead_code))]` 豁免）；若 Act 发现等价预知形态可改用——非实质形态选择，钉死语义 = 「语句全部 tx id 在放弃时登记回收」。
- 操作 API 表名为 String：带点字面主表名与 `alias.table` 不可区分（MS20 T2 的 AST 分段信息在运行时 String 上不存在）——解析规则取「首段命中别名即附加」。歧义仅在操作写/读带点名字且首段恰为已注册别名时出现；A11 最小面不建第二解析通道（如实边界，非裁剪）。
- 上下文构造形态（主库引用 vs Arc 克隆）与 `OperationContext`/`OperationHandler` 定义位置（pipeline.rs 内 vs 新模块 + re-export）为非实质选择——合同钉死：handler future Send、上下文字段全 owned/Arc、pipeline 内部件 pub(crate) 复用不升 pub。
- 操作内 `read_rows` 对参与文件：未参与（本语句未写）的附加文件按现状穿线主快照读（003 事实 8 现状口径）；已参与文件按参与快照——与语句读臂同规则，无新可见性语义。
- S14 组提交变体与 S15 serve 段在 T12 交付后机制即成立（`commit_dispatch` 参与分支 / auto-commit 臂 / 计划 42883）——T13 对应用例属「书写即 GREEN」（T10 先例）；失败时按 T13 First test 处置规则定位（T12/T13 交付面缺陷），不预设全绿。
- CLI 注册通道不存在（A11）：CLI 会话内 CALL 恒 42883——S15 的 CLI 形态用例即见证此面；操作只能在 lib 调用方注册。
- AffectedRows 语义：CALL 完成标签 = 经上下文写行的引擎计数（机械）；handler 无第二返回通道（A10 最小面——返回值 API 不设，避免无验收死面）。若用户后续要求 handler 自报计数，属接口扩展（新需求路径）。
- 操作并发：同一 `Database` 上的并发语句共享注册表 Arc——注册与 CALL 的并发交织不在验收面（单所有者嵌入式形态，A3/A11 语境）；注册表 Mutex 已保证内存安全。
- 留给 Act 的非实质选择汇总：`OperationContext`/`OperationHandler` 定义位置与命名、注册表快照访问器形态、`CallParamSlot` 复用 `ValueParamSlot`（row=0）或独立槽类型、defensive Err 文案（编排面点名）、S12/S13 handler 具体写法（读后写/直写）、参与守卫收集容器形态、测试内等待/轮询原语（`wait_active_empty` 先例形态授权自选）、新测试文件内用例命名（语义钉死面除外）。

## Act Response

- Status: reported

### 实际改动

**T11 操作注册表（`src/database.rs`）**

- `Database` 新增单字段 `operations: Arc<Mutex<HashMap<String, RegisteredOperation>>>`（`in_tx_participants` 同型；`assemble` 单点初始化——open 族全部构造经此汇聚，readonly/memory 臂同点）。
- 新类型：`RegisteredOperation{arity, handler}`、`OperationHandler`（`Arc<dyn Fn(OperationContext, Vec<Value>) -> Pin<Box<dyn Future<Output = Result<(), SqlError>> + Send>> + Send + Sync>`——语句 future Send 合同）、`OperationContext`（pub 结构、pub(crate) 字段全 owned/Arc：主库 `Arc<Database>`、`route_dbs: Option<HashMap<String, Arc<Database>>>`、`main_tx_id`、`budget: SharedBudget`、`guards: Arc<Mutex<Vec<ImplicitTxGuard>>>`、`armed_participants: Arc<Mutex<Vec<Arc<Database>>>>`、`arm_participants: bool`、`write_count: Arc<AtomicU64>`）。
- 新 API：`pub fn register_operation(&self, name, arity, handler) -> Result<(), SqlError>`（键小写归一、重复名点名 Err 不覆盖、纯内存插入）；`pub(crate) fn operations_snapshot()`（names+arity 快照）；`pub(crate) fn operation_handler(name)`（执行期取出）。
- 单元测试 `register_operation_registers_reports_duplicates_and_per_open_validity`（登记/重名/arity 快照/handler 取出/克隆共享/per-open 重开为空/WAL 字节不变）。

**T12 CALL 语句面与执行桥**

- `src/parser/placeholder.rs`：`walk_statement` 新增 `Statement::Call(function) => self.walk_function_args(...)` 臂（catch-all 前）——CALL 实参位占位符编号/计数与既有形态同源同序。
- `src/parser/error.rs`：新增 `UndefinedOperation(String)` 变体（Display 消息即全文、`sqlstate()` → `42883`）+ `planerror_sqlstate_mapping` 映射测试行。
- `src/parser/planner/mod.rs`：`PlanBuilder` 新增 `operations: HashMap<String, usize>` 字段 + `pub fn set_operations`（`set_existing_index_names` 同型注入通道）+ `build_plan` 新增 `Statement::Call` 臂 → 新方法 `build_call`（名字 flat 小写查快照 → 未注册/arity 不符 `UndefinedOperation` 42883 点名〔含期望/实际数〕；实参白名单 `Unnamed(Expr(Value))`——占位符位计划期置 `Value::Null` + `CallParamSlot` 槽、其余 `Value` 经 `value_from_sqlparser`、其余形态 `UnsupportedStatement("CALL ARGUMENT …")` 0A000 点名）。
- `src/executor/plan.rs`：`PhysicalPlan::Call(CallNode)` 变体 + `CallNode{name, args, param_slots, route_dbs}`（手工 `Debug`——`Database` 无 Debug，别名快照只打印别名名单）+ `CallParamSlot{position, param_index}`；`src/executor/mod.rs` 导出两类型。
- `src/pipeline.rs`：`plan_stage_impl` 新增 `Statement::Call` 专用臂（`set_operations(database.operations_snapshot())` → `build_plan` → `route_dbs = route.map(AttachRoute::dbs_snapshot)` 回填；CALL 恒不进 plan cache）；`AttachRoute` 新增 `pub(crate) fn dbs_snapshot()`；机械臂——`is_row_producing` 显式加 Call（非行产）、`readonly_rejection` 加 `Call(_) => "CALL"`（25006）、`materialize_params` 加 Call 槽位物化语义臂、`plan_type_slots`/`get_plan_output_columns`（query.rs）加 Call 平凡臂 `Vec::new()`、`create_executor_from_plan` 新增 Call 防御 Err（`StorageError::Internal("CALL should be executed by the statement orchestration arms")`）；`OperationContext` 工具集实现（`impl` 落 pipeline.rs，方法 pub）：`write_row`（解析规则 → 列数门〔`CALL write to '{t}' expects {n} values, got {m}` 镜像 `insert_count_error` 形态〕→ 附加目标 `open_or_reuse_participant`（键 = 主 tx id）+ auto-commit 语境参与守卫武装（`Arc::ptr_eq` 去重）→ 单项 `RoutedTables` + `InsertExecutor` 全门在线 → 计数累加）与 `read_rows`（DataScan 全宽 + 既有扫描臂快照穿线——已参与按参与库自身快照、未参与附加维持主快照穿线、主库按语句主 tx id 语句视图）；auto-commit CALL 编排臂（reclaim → begin 主库 → 主库守卫 → handler 取出〔防御性 42883 兜底〕→ 构造上下文运行 → 成功 `database.commit` + 全守卫解除 + `AffectedRows(写行计数)`；失败 `database.rollback` + 原错误返回 + 守卫解除〔回滚失败保持登记〕）。
- `tests/caller_operation_test.rs` 新集成测试 11 例（S12 全链 + 重开 42883、空注册表/未注册名/arity 42883、实参形态 0A000、占位符全链 `execute_with_params`、UNIQUE 门上抛零副作用、`read_rows` 工具集、await 让出丢弃 → 守卫登记 → 下一条写前回收 → 重开无半途写、只读 CALL 25006、CLI 形态 42883）。

**T13 事务归属**

- `src/pipeline.rs`：`execute_stage_in_tx_routed` 新增 `PhysicalPlan::Call` 臂（`_` 臂前——handler + 会话主 tx id + 主库语句快照上下文，无 begin/commit，失败原错误返回事务保持活跃）；auto-commit 臂的组提交/组回滚经 `database.commit/rollback` 现状分流自动生效（上下文 `write_row` 的参与开启即 T8 注册表登记，零新机制）。
- `tests/caller_operation_tx_test.rs` 新集成测试 7 例（S13 提交态〔组记录面 WAL 直读 + 重开两文件全有〕、S13 取消态〔`arm_group_prepare_window` + spawn commit + abort → unwind → 两文件无效、无 GroupDecision〕、S13 失败态〔CALL 内写失败 → 原错误返回事务保持活跃 → 回滚收口参与写消失〕、S14 组提交〔auto-commit CALL 写 o.u → 组记录面 + 重开见证〕、S14 route-first/未路由主库 flat 名〔42P01 点名 + 单文件字节见证——无组记录、有 CommitTxn〕、S14 放弃回收多文件〔写后挂起 handler → await 点丢弃 → 主库与参与 tx id 全部守卫登记 → 两文件下一写语句回收 → 重开无该写〕、S15 serve TCP 42883 点名）。

**保留面核实**：`function.rs` REGISTRY 零触碰；`src/cli/**`、`src/network/**`、`src/wal/**` 产品代码零触碰（`git diff --stat` 在档）；两执行叶子既有臂、`create_executor_from_plan` 既有臂、`commit_dispatch`/`rollback`/`open_or_reuse_participant`/`participant_scan_snapshot` 零改动（只消费）；`is_cacheable` 语义不变（CALL 恒不读写缓存）；占位符既有形态拒绝面不变（`param_binding_test` 28 例绿）。

### 与计划的偏差

1. **机械臂清单补点（编译驱动，非实质）**：新增 `PhysicalPlan::Call` 变体后除 Plan 事实 13 点名的臂外，另有三处穷尽 match 需要平凡臂——`src/executor/correlated.rs::inject_correlated_values`（Call 叶清单臂：CALL 实参为纯 Value 无表达式子树，不经相关参数注入链）、`src/executor/plan_format.rs::render_node`（叶清单臂）与 `describe`（`Call {name}` 点名行——EXPLAIN 非 SELECT 在计划期先拒，Call 不达渲染，平凡臂仅为穷尽）。Plan 调查已核实 `plan_output_names`（`_ => None`）与 `collect_scan_tables`（`_ => {}`）由既有兜底覆盖零改动——与预判一致。
2. **显式事务臂不武装守卫**：Plan Context T13 注记「参与守卫 `Vec<ImplicitTxGuard>` 武装」按 auto-commit 臂落地（`arm_participants: true`）；显式事务臂 `arm_participants: false`——显式事务无「语句放弃回收」语义（与两叶子 DML 臂无守卫同判；武装将使 S5 取消形态的参与 tx 被提前回收、与会话事务所有权冲突，违反 S13「语句失败参与事务保持活跃」）。守卫语义钉死面（Risks：「语句全部 tx id 在放弃时登记回收」）仅适用 auto-commit 隐式事务，本轮如实落地并记录。
3. **上下文共享面形态**：`guards`/`armed_participants`/`write_count` 以 `Arc` 由执行臂与 handler 两侧共同持有（Plan 合同「字段全 owned/Arc（Send）」的落地形态）——handler 按值消费 `OperationContext`，臂侧持克隆以在 handler 返回后读计数、解除守卫；CALL future 在 await 点丢弃时两侧 Arc 一起析构 → 守卫 Drop 登记。属 Risks 预留给 Act 的非实质形态选择。
4. **非实质文案/落位**（Risks 授权自选）：列数门文案 `CALL write to '{t}' expects {n} values, got {m}`；防御 Err 文案 `CALL should be executed by the statement orchestration arms`（经 `executor_creation_error` 呈现 `internal error: ` 前缀、`sqlstate: None`）；`OperationContext` 类型定义在 database.rs、方法实现在 pipeline.rs（同 crate 跨模块 impl）。
5. **TDD 全程 RED 形态如实观察**：T11 RED = 编译失败（`register_operation`/`operations_snapshot`/`operation_handler` 符号缺失，13 个编译错误在档）；T12 RED = S12 首个 CALL 失败于 `Plan error: Unsupported statement type: CALL`（0A000）——11 例全数以同因失败；T13 RED = S13 两态失败于防御 Err（`internal error: CALL should be executed by the statement orchestration arms`）。**S14 组提交变体与 S15 serve 用例为「书写即 GREEN」**（Plan Risks 预期，T10 先例）：`autocommit_call_group_commits_multi_file` 与 `serve_call_is_named_42883` 首跑即绿（T12 交付面成立），如实注明。

### 自检

- 测试资产侧修正（Gate 3 内完成，非产品缺陷）：`caller_operation_tx_test` 初版四处测试自身错误已修——no-arg 操作误用双实参 handler（索引越界）、`solo` 注册 arity 0 却以 2 实参调用、fixed-handler 行值断言不符、auto-commit 种子行误判为随回滚消失、放弃回收用例误用「写完即返回」handler（CALL 完整走完组提交，无弃点——改为写后 `pending` 挂起）；`caller_operation_test` 两处（`known` arity、UNIQUE 约束仅 INT 列）。修正后两文件全绿。
- 遗留 Minor（不阻塞，如实记录）：`OperationContext` 字段为 `pub(crate)` 而 `write_row`/`read_rows` 为 pub——lib API 面最小（A10）；`route_dbs` 在 `Debug` 中只呈现别名名单（`Database` 无 Debug 的诚实表示）。

### 验证

全部命令当次真实运行、串行（`-j 2` / `--test-threads=1`）；执行顺序：T11 RED → 实现 → GREEN → T12 RED → 实现 → T12 GREEN → T13 RED → 实现 → T13 GREEN → 质量门（先于回归批）→ 广批次。

| 批 | 命令 | 实际结果 |
|---|---|---|
| T11 RED | `cargo test -j 2 --lib --bins -- --test-threads=1` | 编译失败 13 errors（`register_operation` 等符号缺失，输出留档） |
| T11 GREEN | 同上 | lib 557 passed / 0 failed / 1 ignored（基线 556 上行 +1）、bins 0/0/0 |
| T12 RED | `cargo test -j 2 --test caller_operation_test -- --test-threads=1` | 11 failed / 0 passed——S12 首个 CALL 失败于 `Unsupported statement type: CALL`（0A000） |
| T12 GREEN | 同上 | 11 passed / 0 failed |
| T12 既有见证 | `cargo test -j 2 --test parser_test --test planner_test --test param_binding_test --test plan_cache_test --test insert_select_test -- --test-threads=1` | 全 0 failed（insert_select 10、param_binding 28〔ISS48 锚点全绿〕、parser 6、plan_cache 7、planner 107——合计 158） |
| T13 RED | `cargo test -j 2 --test caller_operation_tx_test -- --test-threads=1` | 5 failed / 2 passed——S13 失败于 `internal error: CALL should be executed by the statement orchestration arms`（防御 Err；S14 组提交变体与 S15 serve 书写即 GREEN 如实注明） |
| T13 GREEN | 同上 | 7 passed / 0 failed |
| clippy 门 | `cargo clippy -j 2 --offline --locked --all-targets --message-format=short` | 退出码 0；触及文件仅剩基线 1 条（`pipeline.rs:309`——基线 `:301`「match expression looks like matches!」经本 Cycle 触及文件净 +8 行移位，同一条）；`query.rs:3890`（left_deep_join_steps 复杂类型）为未触代码区既有告警——query.rs diff 恰 +2 行且不涉该函数；新触文件 0 告警 |
| fmt 门 | `rustfmt --check --edition 2021 --config skip_children=true <触及 10 个 src 文件 + 2 个新测试文件>` | 初检 3 处差异（database.rs handler 类型、pipeline.rs 两处）→ rustfmt 应用后复检 0 差异 |
| 残留检查 | `grep -rn 'TODO\|FIXME\|unimplemented' <触及 12 文件>` | 无输出 |
| B0 批 | `cargo test -j 2 --lib --bins -- --test-threads=1` | 557 / 0 / 1（全量最终态复跑） |
| T12 批 | `cargo test -j 2 --test caller_operation_test -- --test-threads=1` | 11 / 0 / 0（最终态复跑） |
| T13 批 | `cargo test -j 2 --test caller_operation_tx_test -- --test-threads=1` | 7 / 0 / 0（最终态复跑） |
| 003/内建见证批 | `cargo test -j 2 --test cross_db_dml_test --test cross_db_query_test --test explicit_tx_test --test statement_cancellation_test --test tx_statement_test --test cli_session_test --test session_lifecycle_test --test attach_session_test --test readonly_session_test --test group_tx_session_test --test group_statement_matrix_test --test group_commit_protocol_test --test group_recovery_test -- --test-threads=1`（13 目标；首跑输出捕获仅见 9 目标，缺漏 4 目标以同一判据单独补跑取数，批内串行口径不变） | 12 文件全 0 failed：attach 11、cli_session 46、cross_db_dml 19、cross_db_query 21、explicit_tx 21、group_commit_protocol 10、group_recovery 5、group_statement_matrix 7、readonly 15、session_lifecycle 7、statement_cancellation 9、tx_statement 21；**`group_tx_session_test` 7/8——`s7_sigterm_rolls_back_participants` 失败**（见下方定向审计） |
| 网络见证批 | `cargo test -j 2 --test pg_extended_test --test pg_messages_test --test pg_protocol_test --test pg_integration_test --test network_protocol_test --test network_server_test -- --test-threads=1` | 全 0 failed（network_protocol 5、network_server 0、pg_extended 10、pg_integration 6、pg_messages 14、pg_protocol 11——合计 46；ISS45–47 零回退 + 协议错误面字节） |

合计 978 passed / 1 failed / 1 ignored。唯一失败 `s7_sigterm` 定向审计（公共规则›验证 异常条款——「当前步骤失败」）：失败形态 = 期望 SIGTERM → exit 143，实际子进程经 EOF 收尾路径 exit 0（stderr `uncommitted transaction was rolled back at exit`）；**决定性实验：stash 本 Cycle 全部改动后在基点 `8fc9fed`（产品码与 003 accepted 基线一致）重跑同一测试，3 次运行 2 失败 1 通过**——该测试在基点即不稳定（信号时序竞态），非本 Cycle 引入；本 Cycle 对 `src/cli/**`、`src/network/**`、信号面 diff 为空（`git diff --stat` 在档）。按「禁止重试直至通过」未再重跑；按「证据足以支持当前结论后停止」停止排查。零回退参照：003 基线 2756/0/3 中本批清单所涉各文件当次全绿（group_tx_session_test 的 003 记录为当日全绿，现环境呈现时序不稳定——已在基点复现）。

### Experience Candidates

- **Issue 候选（本 change 范围外、有证据的实质缺陷）**：`tests/group_tx_session_test.rs::s7_sigterm_rolls_back_participants` 时序不稳定——SIGTERM 与 `drop(stdin)` 的 EOF 近同时到达子进程，biased select 期望 Term 臂（143）胜出，实际偶发走 EOF 收尾（exit 0），判定随环境负载漂移。证据：基点 `8fc9fed` 3 次运行 2 失败（本 Response「验证」段定向审计记录；003 当日记录为全绿）。是否登记 Issue、是否修测（kill 后延迟 drop stdin 或按信号确认同步）由 `experience-recorder` / 用户决定，Act 只报告不登记。

### 未解决问题

- `s7_sigterm_rolls_back_participants` 的不稳定性（上述候选）不影响本 Iteration 任何 Acceptance 面（该测试属 003 交付见证面，其文件其余 7 例当次全绿）；处置交 Plan Review 与 Recorder。

## Plan Review

- Review Result: accepted

**Findings**

独立检查（2026-11-29，diff `8fc9fed..e1663c0` 逐行读核——13 文件 +1929/−35，产品 diff 11 文件 + 2 新测试文件；行号对应 `e1663c0`）：

- **T11 注册表面成立**：`Database` 单字段 `operations: Arc<Mutex<HashMap<String, RegisteredOperation>>>`（`in_tx_participants` 同型）；初始化单点（全库唯一 `operations: Arc::new` 于 `assemble`——grep 核实 1 处，open 族全汇聚）；`register_operation`（database.rs :1523 区域）键小写归一、重名 `contains_key` 先查后插点名 Err 不覆盖、纯内存插入；`operations_snapshot`/`operation_handler` pub(crate)。单元 `register_operation_registers_reports_duplicates_and_per_open_validity` 断言面与计划 First test 一致（登记/重名不覆盖/arity 快照/handler 取出/克隆共享/per-open 重开为空/WAL 字节不变）。类型合同：`OperationHandler` future Send、`OperationContext` 字段全 owned/Arc。
- **T12 CALL 面成立**：placeholder walker `Statement::Call` 臂（catch-all 前，复用 `walk_function_args`）；`PlanError::UndefinedOperation` + `sqlstate()` 42883 + `planerror_sqlstate_mapping` 映射测试行；planner `operations` 字段 + `set_operations`（`set_existing_index_names` 同型）+ `build_call`（flat 小写查快照、未注册/arity 不符 42883 点名含期望/实际、实参白名单 `Unnamed(Expr(Value))`、占位符位计划期置 `Value::Null` + `CallParamSlot{position, param_index}`、其余形态 `UnsupportedStatement("CALL ARGUMENT …")` 0A000）；`PhysicalPlan::Call(CallNode{name, args, param_slots, route_dbs})` + 手工 `Debug`（`Database` 无 Debug，别名快照只打印别名名单——Act 自检 Minor 如实）；`plan_stage_impl` Call 专用臂（`set_operations` 注入 + `AttachRoute::dbs_snapshot()` pub(crate) 快照回填 + 恒不进 plan cache——臂内无 cache put，`is_cacheable`/cache put 路径 diff 零触碰核实）；机械臂全部在位——`is_row_producing` 显式加 Call（非行产白名单）、`readonly_rejection` `Call(_) => "CALL"`（25006）、`materialize_params` Call 槽位物化语义臂、`plan_type_slots`/`get_plan_output_columns`（query.rs）平凡臂；`OperationContext` 工具集（`write_row`：resolve 规则 → 列数门〔文案镜像 `insert_count_error`〕→ 附加目标 `open_or_reuse_participant` 键 = 主 tx id + auto-commit 语境参与守卫武装 `Arc::ptr_eq` 去重 → 单项 `RoutedTables` + `InsertExecutor` 全门 → 计数累加；`read_rows`：DataScan 全宽 + 已参与按参与库自身快照、未参与附加主快照穿线、主库语句主 tx id 语句视图）；auto-commit CALL 编排臂（reclaim → begin → 主库守卫 → handler 取出〔防御性 42883 兜底〕→ 运行 → 成功 `database.commit` + 全守卫解除 + `AffectedRows(计数)`；失败 `database.rollback` + 原错误 + 守卫解除〔回滚失败保持登记〕）；`create_executor_from_plan` Call 防御 Err（编排面点名）。
- **T13 提交归属成立**：显式事务臂（`execute_stage_in_tx_routed` `_` 臂前）——handler + 会话主 tx id + 主库语句快照上下文、无 begin/commit、失败 `?` 原错误返回事务保持活跃；auto-commit 臂组提交/组回滚经 `database.commit/rollback` 现状分流（`commit_dispatch`/`rollback`/`open_or_reuse_participant`/`participant_scan_snapshot` 零改动，只消费——diff hunks 逐一核实）；测试 7 例与 S13/S14/S15 对应（组提交 WAL 直读、决议前取消 unwind、失败保活、放弃回收多文件、route-first/未路由 flat 名字节见证、serve TCP 42883）。
- **零触碰面逐一复核成立**：`src/cli/**`、`src/network/**`、`src/wal/**`、`src/executor/function.rs` diff 为空（`git diff 8fc9fed..e1663c0 -- <路径>` 无输出）；两执行叶子既有臂、`create_executor_from_plan` 既有臂零改动（Call 均为新增独立臂插入）；`plan_output_names`/`collect_scan_tables` 零 hunks（既有兜底覆盖，偏差 1 预判一致）。
- **偏差 5 项逐项定性成立，全部非实质**：(1) 机械臂补点（correlated.rs 注入叶清单、plan_format.rs render/describe 穷尽臂）——编译驱动、注释钉死不可达理由，与计划机械臂清单同族；(2) 显式事务臂不武装守卫（`arm_participants: false`）——**Plan 遗漏的正确细化**：Plan Context T13 注记未区分两臂，而 S13「语句失败参与事务保持活跃」与显式事务所有权语义要求不武装（武装将使参与 tx 在语句 future 丢弃时被提前回收，违反 Acceptance），Act 的语义澄清与 Plan 自身 Risks 钉死的守卫语义（「语句全部 tx id 在放弃时登记回收」仅适用隐式事务）一致，验收面更准确；(3) 上下文 Arc 共享形态（guards/armed_participants/write_count 双侧 Arc）——Risks 预留的非实质选择，Send 合同满足；(4) 文案/落位自选——Risks 授权；(5) RED 形态如实（T11 编译 13 errors、T12 11 例同因、T13 防御 Err；S14 组提交变体/S15 serve 书写即 GREEN——Plan Risks 预期 + T10 先例，如实注明非隐瞒）。
- **s7_sigterm 偶发失败裁定（唯一失败，非本轮 Acceptance gap）**：失败形态 = 期望 143 实得 exit 0（EOF 收尾文案）；Act 定向审计 + 决定性实验（stash 后基点 `8fc9fed` 产品码 3 跑 2 失败 1 通过）定性基点既有不稳定测试，非本 Cycle 引入——CLI/session/信号面 diff 为空（本轮复核同判）。本 Review @ `e1663c0` 补充根因锚点调查（design D17）：产品信号安装窗口候选被证据排除（`src/cli/mod.rs:834-836` 信号源先于打开注册；注册前 SIGTERM → 默认处置杀死进程 = 143，不可能产出 exit 0），夹具 `kill()` 后立即 `drop(stdin)` 的并发 EOF 刺激成立（EOF mpsc waker 与 SIGTERM 自管道通知路径不对称——D17 全文）。该测试属 003 交付见证面，其文件其余 7 例当次全绿——**不构成 Iteration 004 Acceptance gap**；按 M23 + 用户 goal 常设规则已由 recorder 登记 ISS49（`master` @ `7d5833b`），修复由本 change 增补 Iteration 005 承载（本次 Review 同批交付）。验证边界如实记录：003/内建见证批该文件 7/8 的结果按上述裁定采信，不重跑（禁止重试至通过）。
- **Minor M1（不阻塞）——fmt 初检差异清单不完整（Act Response 记录面）**：Act fmt 行记「初检 3 处差异（database.rs handler 类型、pipeline.rs 两处）」，而 `query.rs` 基点（`8fc9fed`）本就非 rustfmt-clean（本 Review 实证：基点文件 `rustfmt --check` 报 7 处 hunks——import 序、:3664/:3689/:3812/:3829/:3885 区域行折行），最终 diff 中 query.rs 的整理化 hunks（numstat +18/−10，产品相关仅 Call 臂 +2 行）是 fmt 门要求「触及文件 0 差异」的机械产物——零语义（逐行核对均为既有内容的等价折行/import 重排，`query.rs:3890` clippy 告警所在 `left_deep_join_steps` 仅签名折行未涉语义）。定性与 Act clippy 行「query.rs diff 恰 +2 行」的语义口径一致，仅「3 处差异」计数不覆盖 query.rs——记录在案，无修复要求（Surgical Changes：质量门要求的触及文件格式化非无关清理）。
- **Minor M2（不阻塞，Act 自检已如实记录）**：`OperationContext` 字段 pub(crate) 而方法 pub（lib API 最小面）；`route_dbs` Debug 只呈现别名名单——A10/A11 语境下的诚实边界。

**Acceptance Gaps**

无。Acceptance 1（T11 注册表面）经单元与代码核实满足；Acceptance 2（T12 CALL 面）经 11 例集成 + 代码核实满足；Acceptance 3（T13 事务归属面）经 7 例集成 + 代码核实满足；Acceptance 4（回归面 + 质量门 + 残留）按 Act Response 当次真实运行采信（同代码状态 `e1663c0`、覆盖未变化，来源注明沿用）——B0 557/0/1、T12 批 11/0/0、既有见证 158/0/0、T13 批 7/0/0、003/内建见证批 12 文件全 0 failed（s7 一例按上述裁定处置）、网络见证批 46/0/0（ISS45–47 零回退）、clippy 退出码 0（基线 1 条移位同条 + 未触区既有告警核实）、fmt 复检 0、残留 grep 无输出。

**Evidence**

- 独立 diff 读核：`git diff --stat` / `--numstat` / 逐文件 `git diff 8fc9fed..e1663c0` 全量读毕（本节 Findings 行号锚点）；零触碰面空 diff 直查；query.rs 基点 rustfmt 状态实证（`git show 8fc9fed:src/parser/planner/query.rs` + `rustfmt --check`，exit 1 报 7 hunks）。
- 验证结论沿用来源：004 Act Response「验证」表全部 14 行（当次真实运行于 `e1663c0` 同代码状态；测试用临时目录随测随建，全部命令低成本可复现）——本 Review 未重复运行任何已通过验证（公共规则 › 验证：独立检查不含重复运行已沿用的验证）。
- s7 裁定证据：004 Act Response 定向审计（基点 `8fc9fed` 3 跑 2 失败 1 通过 + 信号面 diff 空）+ 本 Review 根因锚点调查（design D17 引用的 `src/cli/mod.rs:834-843`、`src/cli/session.rs:312/:369/:430`、`:42-49`、`:84-119`、`tests/group_tx_session_test.rs:560-597/:138-173` 行号级实读）+ ISS49 登记（`master` @ `7d5833b`，recorder 产物）。

**Follow-up Decision**

接受（`accepted`）：T11–T13 全部满足既有 Acceptance，5 项偏差均非实质（偏差 2 为 Plan 遗漏的正确细化、验收面更准确），仅 2 项 Minor finding 不阻塞；唯一验证失败 s7 经证据裁定为基点既有不稳定测试、不在本轮 Acceptance 面，修复已按 M23 + 用户常设规则增补 Iteration 005（T15/R15/S21）承载——不是本轮返工对象，不构成 rework/replan 事由。**Iteration 004 至此完成；本 change 的 Iteration Map 完成以增补的 ISS49 修复轮（Iteration 005）完成并 accepted 为准**——005 已展开 ready（`iterations/005-iss49-fix/000-initial.md`），Map 完成前 change 不进入收尾。

**Next Cycle**

None

**Next Iteration**

`iterations/005-iss49-fix/000-initial.md`（ISS49 修复增补轮——M23 + 用户 goal 常设规则，Map 纯追加；本轮 Review 同批展开 ready）
