# Iteration 000 / Cycle 001: ISS47 RowDescription 声明类型 OID（rework：describe 链侧信道形态）

## Plan Context

- Status: ready
- Cycle Type: rework

**Cycle Scope**

- Change tasks: T2（本地 repair item T2-R1）；T1 不在本 Cycle 范围（Cycle 000 已交付并经 Plan Review 独立核实，不重做）。
- Acceptance gaps: R11 / S19（ISS47）未实施——Simple RowDescription 声明类型 OID/size 与 NULL 首行声明 OID 未落地；既有验收 = Iteration 000 Acceptance 的 T2 部分（Cycle 000 Plan Context 原文，不改写）。
- Repair items: T2-R1——Simple RowDescription 声明列类型经 MS59 describe 链侧信道取得并逐列切换 OID/size 源（含 ISS45 用例 id=3 断言同根更新 A14）。
- Inherited scope: 需求 R11 与场景 S19 全文；change 级约束——可归因质量门（clippy all-targets 退出码 0、所涉文件 fmt 不高于基线）、验证分级 Iteration 000 默认档、测试串行（M19：`-j 2` 构建、`--test-threads=1`）、`proposal.md`「明确不做」全表；T1 已交付形态零回退（ISS46 Number 臂 Float、S18 用例）；T2 先行测试既有状态（S19 用例 RED 在位、ISS45 用例 (0,0) 旧断言在位——其更新属本 Cycle 实现批）。
- Excluded scope: 协议域全部（Iteration 001–003）；真实列名替换 `col{i}` 合成名；DataRow 值渲染变化；Extended Query 路径（`pg_extended.rs` 与 `row_description_from_meta` 消费面）；JSON 协议线格式；`Response`/`SqlOutcome`/`ColumnMeta`/`ColumnType` 词表任何变更（本形态裁定明确不做——见 Background）；`pipeline.rs`/`database.rs` 改动（describe 链原样复用）；新增 Database/pipeline describe SQL 入口；ISS46/47 Issue 文件本身的关闭（Recorder 职责，change 收尾后处理）。

**Objective**

ISS47 关闭（R11/S19）：Simple Query（'Q'）RowDescription 逐列——声明类型可得槽 OID/size 取元数据表（Decimal 1700/-1、Blob 17/-1、Date 1082/4、Timestamp 1114/8、Bool 16/1、Int 23/4、String 25/-1、Float 701/8），NULL 首行不再退化 (0,0)；声明类型不可得槽（聚合/表达式/派生槽，含 `SELECT 1`）维持既有样本臂字节不变；DataRow 值字节不变；JSON 协议线与 Extended 路径零变化；非目标 Simple 响应字节不变。ms59 ISS45 用例 id=3 RowDescription 断言 (0,0) → (16,1) 同根更新（proposal A14，DataRow 仍 NULL）。

**Background**

- 需求来源：ISS47（`.agents/issues/ISS47-rowdescription-sample-oid-degrades-to-text.md`）→ R11/S19，MS60 增补轮（用户 2026-11-29 指令「把那两个新发现的iss在规划在内进行解决」）。
- 父 Cycle（000-initial）阻塞史：原执行依据（design D14 字段形态——`Response::QueryResult` 增 `#[serde(skip)] columns` 并穿线 `SqlOutcome.columns`）在实施步实测 `Response::QueryResult` 穷尽模式与构造点遍布 86 个 `tests/` 文件（编译器 198 errors：193 E0027 + 5 E0063；Cycle 000 Act Response 当次运行，本 Review 于 `4a355b3` 独立复现同数），超出 Task Definition Targets（3 文件）；Act Gate 5 停止并精确回退（工作树仅 T1 + 测试两文件，已核实）。
- 偏差分类（Cycle 000 Plan Review 裁定）：Investigation Fact 3「改动面封闭」失实 = Plan 错误。此外本 Review 复核发现同族第二处失实：Fact 6 / D14 的映射规则把 `SqlOutcome.columns` 的 `column_type: Some` 当作「声明类型可得」——实际该字段经 `attach_column_metadata` 的 `derive_types_from_rows` 值推导兜底（`src/pipeline.rs:2051-2076`），Unknown 槽（表达式/聚合）在值可推导时也带 Some。原形态按「Some → 元数据表」切换会把值推导槽一并切走，在两个角落形态改变非目标字节：(α) Unknown 槽首行 NULL + 后续行一致非 NULL——现状样本 (0,0)，切换后为推导 OID；(β) Unknown 槽 Int/Float 混值且首行 Int——现状 (23,4)，切换后 (701,8)。这违反既有边界（tasks.md T2「`plan_type_slots` Unknown 槽维持样本现状」、Cycle 000 Invariants「类型不可得槽字节不变」、Acceptance 3）。rework 不恢复原形态。
- 本 Cycle 形态裁定（goal 派发语境全局最优，公共规则 › Scope Control 方案优先序）：**复用 MS59 已验收的 describe 链作为声明列类型侧信道**——`Database::prepare(sql)` → `PreparedStatement::describe()` → `describe_plan_columns` → `declared_column_metadata`（声明 only 语义：`ResolvedType::Declared → Some`，Unknown/Conflicted → None，无值推导）——经 `PgConnectionHandler` 'Q' 臂以参数供给 `PgProtocol` 渲染；`Response`、`SqlOutcome`、pipeline、database、pg_extended、JSON 线全部零变化。被替代方案：(a) QueryResult 字段 + 机械穷尽面（~89 文件；除改动面爆炸外还携带上述 (α)/(β) 语义缺陷——SqlOutcome.columns 混染，若再经 SqlOutcome 增字段修正则双面爆炸）；(b) 独立 variant/新转换器仅 Simple 路径消费（避开穷尽面，但 Act 候选以 SqlOutcome.columns 为源，继承值推导混染；其「会话换转换器」的合理内核被本形态吸收）；(c) Protocol trait 形态（pub trait 签名变更波及 JsonProtocol 与泛型 `ConnectionHandler`，无额外收益，且邻接 `pg_extended.rs`）；(d) 新增 Database/pipeline describe SQL 入口（`plan_stage` cached 形态）——复用优先序下不如既有 `prepare`+`describe`：后者已验收、文档明示「语句面与 `Database::execute_sql` 一致：单语句、多语句拒绝、解析与计划错误面同源」（`src/database.rs:1060-1063`）。成本记录：每条 Simple 'Q' 多一次未缓存 plan（describe 链走 `plan_stage_uncached`，不经 plan cache）——Simple 路径非热路径，接受，不做缓存优化。
- design D14 与 tasks.md T2 摘要的机制载体已被本裁定修订（附日期注记，原文保留）；验收边界、验证方式与 Iteration Map 零变化——本 Cycle 为 rework 非 replan。

**Investigation Facts**

- Starting point: 分支 `changes/ms60-cross-file-commit` @ `4a355b3`（工作树干净）。T1 已交付：ISS46 Number 臂非整型 → `Value::Float`（`src/network/pg_protocol.rs:238-241`）+ S18 用例 GREEN（`pg_extended_test` 9 passed / 0 failed——Cycle 000 Act Response 当次真实运行 @ 同代码状态，Plan Review 已独立核对 diff：臂改动精确、String/Bool/Null/`_` 臂未动、范围闭合 2 代码文件）。T2 先行测试在位 RED：S19 用例失败于 Case A `[(25,-1)×4] ≠ [(1700,-1),(17,-1),(1082,4),(1114,8)]`、9 passed / 1 failed（Cycle 000 Act Response T2 RED 行当次运行 @ 同代码状态，测试文件此后未变）；ISS45 用例 id=3 (0,0) 旧断言 GREEN。lib 540 passed / 1 ignored 基线、network 批 9/14/11/6/3/5 全 0 failed（同源沿用）。构建一律 `-j 2`、测试一律 `--test-threads=1`（M19）。Linux x86_64（WSL2），cargo/rustc 1.99.1。
- Current-State Evidence（全部 2026-11-29 本 Review @ `4a355b3` 逐处实读）：

**Simple 'Q' 调用链（渲染装配点）**

1. `PgConnectionHandler::handle` 'Q' 臂（`src/network/connection.rs:81-86`）：`handle_query` → `SqlHandler::execute(request)` → trait `write_response(&mut stream, &response)`。server 只装配 `PgConnectionHandler`（`src/network/server.rs:48`）；泛型 `ConnectionHandler`（connection.rs:11-40）消费 `handler.execute` + trait `write_response`（JSON 协议消费者，本 Cycle 不动）。
2. `SqlHandler::execute`（`src/network/handler.rs:14-31`）：`database.execute_sql(&sql)` → `to_response(outcome)`。`to_response` 的 `{ rows, .. }` 丢弃 `SqlOutcome.columns`（`src/network/protocol.rs:72`）——该丢弃点保持现状（本形态不从 SqlOutcome 取列，值推导混染不入渲染）。
3. Simple RowDescription 装配（`src/network/pg_protocol.rs:304-330`）：`rows.is_empty()` → `command_complete("SELECT 0")` 早退（保持）；否则 `col{i}` 合成（:310-311）+ 首行样本 `json_to_value`（:316）→ `pg_messages::row_description`（:320）→ 逐行 `data_row`。

**describe 链（复用对象，全部既有，零改动）**

4. `Database::prepare(sql)`（`src/database.rs:1064-1079`，pub）：`plan_prepared` 急切计划，返回自持 `PreparedStatement`。`plan_prepared`（`src/pipeline.rs:1697`）与执行路径同走 `parse_stage`（Empty SQL/解析错误同源）+ 多语句拒绝 + 占位符编号。
5. `PreparedStatement::describe()`（`src/database.rs:1367-1374`，pub）：`resolve_plan`（版本戳命中复用自持计划，失配透明 re-plan）+ `describe_plan_columns(&self.db, &plan)` → `PreparedDescription { param_count, columns: Option<Vec<ColumnMeta>> }`（:1292-1299，pub）。非行语句 `columns = None`。
6. `describe_plan_columns`（`src/pipeline.rs:2019-2029`，pub(crate)）：`is_row_producing` → `get_plan_output_columns` → `plan_type_slots` → `resolve_type_slots(database, &RoutedTables::new(), …)` → `declared_column_metadata`（`src/pipeline.rs:2032-2044`）——**声明 only**：`ResolvedType::Declared(column_type) → Some`，Unknown/Conflicted/越界 → None，无值推导兜底。与 `attach_column_metadata`（查询臂装配，:2051-2076，带 `derive_types_from_rows` 值推导）形成对照——后者是 `SqlOutcome.columns` 混染的来源，本形态不消费它。计划路径 `plan_stage_uncached`（:205-211）不读写 plan cache——describe 不污染执行缓存。describe 全程只读计划与目录、不执行语句、无副作用（MS59 Extended Describe 同链已验收）。网络 serve 无附加库会话（proposal「明确不做」），空 `RoutedTables` 足够。
7. 失败安全性：prepare 或 describe 任一 `Err`（解析错误/多语句/计划失败等，错误面与执行同源）→ 侧信道取 `None` → 渲染回退既有样本臂 → 与今日字节逐一致。形态正确性**不依赖 prepare/execute 语义等价性证明**——降级路径即现状行为。

**OID/size 映射表（单源约束）**

8. 样本版 `row_description`（`src/network/pg_messages.rs:75-138`）与元数据版 `row_description_from_meta`（:321-365）对同型值产出完全相同 (OID, size)，type modifier -1、format 0 亦一致；from_meta 的 `None` 槽 → (0,0)。Int (23,4)、String (25,-1)、Float (701,8)、Bool (16,1)、Null (0,0)、Date (1082,4)、Timestamp (1114,8)、Decimal (1700,-1)、Blob (17,-1)。因此声明切换的净字节变化恰为 ISS47 缺陷面：四类字符串往返列（样本 String 25 → 声明 1700/17/1082/1114）与 NULL 首行声明列（(0,0) → 声明值）。
9. 调用者血统：`row_description` 产品调用者仅 `pg_protocol.rs:320`（Simple 装配，本 Cycle 切换对象）；`row_description_from_meta` 产品调用者仅 `pg_extended.rs:701`（Extended Describe，不动）。两者均为 pub API 且有单元测试——`row_description` 切换后失去产品调用者仍保留（既有 pub API，非本 change 创建，不移除；其字节断言测试继续有效）。

**先行测试现状**

10. S19 用例 `simple_query_row_description_uses_declared_types_over_tcp`（`tests/pg_extended_test.rs`，端口 15542）：Case A（id=1 非空首行）DataRow 文本字节断言（`1.50`/`48`/`2026-01-02`/`2026-01-02 03:04:05`）+ RowDescription [(1700,-1),(17,-1),(1082,4),(1114,8)]；Case B（id=2 NULL 首行）(16,1) + DataRow NULL；Case C `SELECT 1` (23,4)（现状 GREEN）。载荷解析助手 `all_field_oid_sizes`/`data_row_columns` 在位；文件头端口段注释已顺延 15533–15542。
11. ISS45 用例 `simple_query_bool_column_returns_t_f_over_tcp` id=3 RowDescription 断言 (0,0)（旧断言 GREEN）——更新为 (16,1) 与实现同批；其 DataRow None 与 `t`/`f` 断言不动。

**Code and Critical Path**

T2-R1 三点：

- `src/network/handler.rs`：新增 PG 专用执行方法（现有 `execute` 保持不动——泛型 ConnectionHandler/JSON 消费者），形如 `execute_for_pg(&self, request) -> (Response, Option<Vec<ColumnMeta>>)`：SQL 请求执行仍走 `self.database.execute_sql(&sql)`（库执行入口不变）；声明列独立取 `self.database.prepare(&sql)` → `.describe().await` → `PreparedDescription.columns`，prepare 或 describe 任一 `Err` → `None`；Ping/无 SQL 请求 → 既有 Response 原样 + `None`。
- `src/network/connection.rs::PgConnectionHandler::handle` 'Q' 臂（:81-86）：改调新方法，将声明列作为参数传给 PgProtocol 新渲染入口；其余消息分派（'X'/Extended/其他字节）不动。
- `src/network/pg_protocol.rs`：新增固有渲染方法，形如 `write_response_with_columns(&mut self, stream, &Response, Option<&[ColumnMeta]>)`——与 trait `write_response` 共用装配体；QueryResult 臂按 Task Definition 规则逐列切换；trait 方法委托 `None`（泛型/JSON 消费者字节不变）；DataRow/CommandComplete/ReadyForQuery/Error 臂共用不变。
- `src/network/pg_messages.rs`：仅允许提取共用查表助手（见 Implementation Guidance 单源约束）；`row_description`/`row_description_from_meta`/`data_row` 对外字节零变化。

**Implementation Guidance**

- 实施顺序：RED 基线沿用（可复跑一次复核）→ handler 侧信道 → connection 接线 → pg_protocol 渲染切换 → ISS45 用例 id=3 断言更新（与渲染切换同批，不提前单独改）→ GREEN + 质量门。
- 单源表约束：声明 (OID,size) 查表必须与 `row_description_from_meta` 同源。首选：从 from_meta 提取共用查表助手（`pub(crate)`，from_meta 内部委托它——对外字节与其消费者不变）；等价替代：以首行样本合成 `Option<ColumnType>`（Null → None）后整表交 `row_description_from_meta` 装配（字节与样本臂逐一致——String/Decimal 参数槽被 from_meta 的通配臂忽略）。不得在第三处复制映射表。
- describe 侧信道每条 'Q' 独立调用（prepare → describe → 语句对象即弃），不引入会话级缓存、不记录语句历史或任何运行身份。
- `row_description`/`row_description_from_meta`/`data_row` 既有函数签名与字节行为不变（提取助手属内部重构，行为逐字节等价，其既有单元测试不改一行）。

**Task Definitions**

### T2-R1: Simple RowDescription 声明类型 OID 侧信道落地（ISS47 既有验收）

- Requirement/Scenario: R11 / S19（repair item → 原 T2，Cycle 000 Task Definition T2 的既有 Acceptance）
- Depends on: None（T1 已交付为前提——Float 臂在位，Cycle 000 Act Response + Plan Review diff 核实）
- Targets: `src/network/handler.rs`（新增 PG 执行方法）；`src/network/connection.rs::PgConnectionHandler::handle`（'Q' 臂接线）；`src/network/pg_protocol.rs`（固有渲染方法 + QueryResult 装配逐列切换）；`src/network/pg_messages.rs`（仅限提取共用查表助手，行为不变）；`tests/pg_extended_test.rs`（ISS45 用例 id=3 断言 (0,0) → (16,1)）
- Current behavior: Simple RowDescription 全列由首行样本经 JSON 往返值推导——Decimal/Blob/Date/Timestamp 列（`value_to_json` 渲染 JSON String → `Value::String`）OID 25（ISS47 缺陷）；声明类型可得而首行 NULL → (0,0)；`SELECT 1` 样本 (23,4)；`SELECT 0` 无 RowDescription。
- Required behavior: 声明列类型经 describe 链侧信道逐列生效——`declared[i].column_type = Some(ct)` 且 `declared.len() == rows[0].len()` → 该列 (OID, size) 取元数据表（与 `row_description_from_meta` 同表同值：Int (23,4)、String (25,-1)、Float (701,8)、Bool (16,1)、Date (1082,4)、Timestamp (1114,8)、Decimal (1700,-1)、Blob (17,-1)）；`declared[i].column_type = None`、`declared` 整体为 `None`（prepare/describe 失败或非行语句降级）或列数不齐 → 该列/整组回退既有样本臂（首行 `json_to_value` 推导——`SELECT 1` 仍 (23,4)，字节不变）；空 rows → `command_complete("SELECT 0")` 早退不变；列名 `col{i}` 合成、table OID 0、column attr 0、type modifier -1、format code 0 不变；DataRow 逐字节不变；命令完成标签、ReadyForQuery、ErrorResponse 路径不变；JSON trait 路径字节不变。ISS45 用例 id=3 RowDescription → (16,1)（DataRow 仍 NULL）。
- Preserve: `Response` 枚举与 serde JSON 线零变化（不增字段/变体/属性）；`SqlOutcome`/`ColumnMeta`/`ColumnType` 结构零变化；`pipeline.rs`/`database.rs` 零变化（describe 链原样调用）；`pg_extended.rs` 零变化；`row_description_from_meta` 对外字节与消费者零变化；`SqlHandler::execute`（既有方法）零变化；T1 成果（Number 臂 Float + S18 用例）零回退；ISS45 Bool 臂（`json_to_value` :245）与其 DataRow/`t`/`f` 断言零变化；`row_description`/`data_row` builder 对外字节零变化。
- Forbidden: 真实列名替换 `col{i}`；从 `SqlOutcome.columns` 取列做 OID 切换（值推导 Some 非声明类型）；新增 Database/pipeline describe SQL 入口；Protocol trait 签名变更；`plan_type_slots`/`resolve_type_slots` 改动；聚合/表达式槽类型虚构；会话级 describe 缓存或任何身份/运行记录机制；`SELECT 0` 早退移除；`ColumnMeta` 加 serde derive。
- First test: 沿用既有 `tests/pg_extended_test.rs::simple_query_row_description_uses_declared_types_over_tcp`（父 Cycle 建立并确认 RED，不重建）。基线：`cargo test -j 2 --test pg_extended_test -- --test-threads=1` = 9 passed / 1 failed——S19 失败于 Case A RowDescription `[(25,-1)×4] ≠ [(1700,-1),(17,-1),(1082,4),(1114,8)]`、Case B `(0,0) ≠ (16,1)`（Cycle 000 Act Response T2 RED 行当次真实运行 @ 同代码状态；测试文件此后未变，Plan Review 已核对）。实施前可复跑一次复核基线（不计为重复验证——父 Cycle 结论沿用前的现状确认）。
- GREEN condition: 同命令 10 passed / 0 failed（8 基线 + T1 S18 + T2 S19；ISS45 用例更新后 GREEN）；`cargo test -j 2 --lib --bins -- --test-threads=1` 540 passed / 0 failed / 1 ignored（基线计数不回退）；network 批六目标全 0 failed（`pg_extended_test` 10、`pg_messages_test` 14、`pg_protocol_test` 11、`pg_integration_test` 6、`connection_limit_test` 3、`network_protocol_test` 5）；clippy all-targets 退出码 0（`pipeline.rs:301` 基线 1 条保留，新触文件 0 告警）；所涉文件 fmt 0 差异；无 TODO/FIXME/unimplemented 残留。
- Verification: 见下方 Verification 表。
- Stop when: describe 链对某真实 SELECT 形状返回列数与结果不齐且可复现（调查有误——返回 Plan）；落地后发现聚合/表达式/派生槽（含 (α) 首行 NULL + 后续一致非 NULL、(β) Int/Float 混值形态）字节发生变化（声明 only 语义被破坏——实现取错列源；纠回后仍异常则返回 Plan）；需要改 `Response`/`SqlOutcome`/`pipeline.rs`/`database.rs`/`pg_extended.rs` 才能实现（执行依据失效）；ISS45 用例更新后无法以 (16,1) 达到 GREEN（Bool 声明穿线失败）；既有 network 批出现未识别的字节依赖失败。

**Invariants**

- 非 Float/非目标列的 Simple 响应字节逐字节不变：S1 62 字节见证例（`SELECT 1`）与 `pg_protocol_test`/`pg_integration_test`/`pg_messages_test` 既有断言全部继续成立；T2-R1 落地后 `SELECT 1` 的 RowDescription 仍 (23,4)。
- 声明 only 边界：OID 切换仅消费 describe 链声明类型；值推导类型（`SqlOutcome.columns` 兜底 Some）不参与；Unknown/Conflicted 槽维持样本臂字节（父 Cycle Plan Review (α)/(β) 角落不变）。
- NULL 语义不变：DataRow NULL 仍长度 -1；DataRow 值渲染链零变化。
- JSON 协议线与 Extended Query 路径零变化；`Response` 词表零变化。
- ms59 ISS45 Bool 臂成果与 Cycle 000 ISS46 Float 臂成果不回退；SQLSTATE/错误路径、启动协商、库执行语义零变化（执行入口 `execute_sql` 不动）；不新增身份证明机制或判定层。

**Acceptance**

1. S19：声明类型可得列 RowDescription (1700,-1)/(17,-1)/(1082,4)/(1114,8)/(16,1)（含 NULL 首行）；`SELECT 1` 回退 (23,4)；DataRow 字节不变。映射 R11、T2-R1、既有 S19 用例 GREEN + ISS45 用例更新后 GREEN。（Iteration 000 Acceptance 2 的 T2 部分——本 Cycle 验收缺口）
2. 非 Float 值与类型不可得槽的 Simple 字节不变：既有 network 批全绿（含 S1 62 字节逐字节断言与 JSON 形态测试）。映射 Invariants、R11 边界。（Iteration 000 Acceptance 3）
3. T1 部分（S18/ISS46）已满足——Cycle 000 Act Response 当次验证 + Plan Review 独立 diff 核实；本 Cycle 不重做，仅随 network 批回归见证（`pg_extended_test` 10 passed 含 S18）。（Iteration 000 Acceptance 1，已闭合）
4. 质量门：clippy all-targets 退出码 0；所涉文件 fmt 不高于基线（`pg_protocol.rs`/`pg_extended_test.rs`/`pg_messages.rs`/`handler.rs`/`connection.rs` 中本次触及者 0 差异）；无 TODO/FIXME/unimplemented 残留。映射 tasks.md Iteration Plan 000 验证边界、Invariants。（Iteration 000 Acceptance 4）

**Verification**

全部命令串行执行（`-- --test-threads=1`）；构建一律 `-j 2`（M19）。

| 目的 | 命令 | 通过条件 |
|---|---|---|
| RED 基线（沿用，可一次复核） | `cargo test -j 2 --test pg_extended_test -- --test-threads=1` | S19 失败（Case A [(25,-1)×4]≠目标、Case B (0,0)≠(16,1)），9 passed / 1 failed |
| GREEN | 同命令 | 10 passed / 0 failed |
| 库单元批 | `cargo test -j 2 --lib --bins -- --test-threads=1` | 退出码 0，540 passed / 0 failed / 1 ignored（基线计数不回退） |
| network 批 | `cargo test -j 2 --test pg_extended_test --test pg_messages_test --test pg_protocol_test --test pg_integration_test --test connection_limit_test --test network_protocol_test -- --test-threads=1` | 退出码 0，各目标 failed 0（10/14/11/6/3/5） |
| clippy 门 | `cargo clippy -j 2 --offline --locked --all-targets --message-format=short` | 退出码 0（`pipeline.rs:301` 基线 1 条保留；新触文件 0 告警） |
| fmt 门 | `rustfmt --check --edition 2021 <本次触及的 src/network 文件> tests/pg_extended_test.rs` | 0 差异 |
| 残留检查 | `grep -rn 'TODO\|FIXME\|unimplemented' src/network tests/pg_extended_test.rs` | 无输出 |

T1 既有 GREEN 结论沿用（Cycle 000 Act Response 验证表，同代码状态）；本 Cycle 最终态由上表 GREEN/network 批覆盖（S18 用例随 `pg_extended_test` 10 passed 见证不回退）。变更前基线沿用 Cycle 000 Starting point（ms59 最终 Act Response 沿用链，`git diff ca50e82..b7636ba -- src/` 为空已核实）。

**Gate 2 Readiness**

PASS（2026-11-29）。计划审查逐项通过：无 TBD；无未批准裁剪（验收沿用 Iteration 000 原文，ISS45 用例更新为 A14 既有定义面）；tasks/design/Cycle 一致（design D14 与 tasks.md T2 摘要已附本日形态修订注记〔原文保留〕，Iteration Map 结构未动）；Investigation Facts 来自 `4a355b3` 本 Review 当日逐处实读（'Q' 调用链、`prepare`/`describe`/`describe_plan_columns` 签名与声明 only 语义、双 OID 表同值、调用者血统、先行测试现状）与当次运行证据（阻塞复现 198 errors/86 files）；T2-R1 含完整执行依据（目标行为、逐列字节规则、降级语义、RED 沿用位置、GREEN 条件、命令、Stop when）；调用者（`row_description`/`row_description_from_meta` 产品调用点各一）、影响范围（Simple RowDescription 元数据 + ISS45 用例断言）与测试入口（既有 S19 用例端口 15542）已定位；无关范围未触碰（Response/SqlOutcome/pipeline/database/pg_extended/JSON 线全部列为 Preserve）；新 Act 只读公共规则与本 Cycle 即可实施（Background 自含裁定与被替代方案，无需回读父 Cycle——父 Cycle 仅作证据来源标注）；非实质选择（渲染方法命名、trait 委托 vs 内联、查表助手提取 vs 样本合成整表装配、语句书写形态）留在 Implementation Guidance/Risks 且不影响接口或错误语义；验证直接证明目标行为、scenario 走真实 TCP（S19 用例既有）、无身份证明机制与判定层；RTM 不变（R11 → T2/T2-R1 → 既有 S19 用例）；设计闭合（形态裁定 + 被替代方案 + (α)/(β) 边界已定，无接口/错误语义 TBD）；Persisted Evidence 省略（none——Act Response 足以承载，全部命令可低成本复现）。批准来源：autopilot goal 注入（与 Cycle 000 同授权链：本 Plan Review 与 rework Cycle 创建及 Gate 2 达成视为已批准，检查标准不降低）。SKIPPED：仓库级 `cargo fmt --check` 与 deny clippy（基点既红，可归因质量门替代，ms58/ms59/Cycle 000 先例，授权来源同前）。无 BLOCKED。

**Risks and Notes**

- prepare+describe 成本：每条 Simple 'Q' 多一次未缓存 parse+plan。Simple 路径非热路径；describe 失败降级安全（None → 今日字节）；不做缓存或复用优化（超出最小臂，禁令覆盖）。
- (α)/(β) 角落形态（Unknown 槽首行 NULL + 后续行一致非 NULL；Int/Float 混值首行 Int）在声明 only 形态下字节不变——Act 若观察到此类槽字节变化即声明语义被破坏，按 Stop when 处置，不得静默调整断言。
- `row_description` 切换后失去产品调用者（仅其单元测试继续覆盖）：既有 pub API、非本 change 创建——保留原样，不移除不改字节（移除属无关清理，禁止）。
- 声明覆盖面与 Extended Describe 同源（`plan_type_slots` 血统）：表扫描投影（含列别名）、Filter/Sort/Limit/Distinct 传播、Join 输出可得；聚合/表达式/派生表/子查询求值槽 None → 样本臂——与 R11 边界一致，非缺陷。
- 留给 Act 的非实质选择：渲染方法与 handler 侧信道方法的命名；trait `write_response` 委托 vs 装配体内联的内部形态；查表助手提取 vs 样本值合成 `Option<ColumnType>` 整表装配（两者字节等价，取其一）；测试内语句书写形态。

## Act Response

- Status: reported

### 实际改动

T2-R1 按 Task Definition 落地，4 文件（+166/-58）：

1. `src/network/handler.rs`（+44）：新增 `SqlHandler::execute_for_pg(&self, Request) -> (Response, Option<Vec<ColumnMeta>>)`——SQL 执行走既有 `self.database.execute_sql(&sql)`（库入口零变化）；声明列独立取 describe 链：`database.prepare(&sql)` → `PreparedStatement::describe()` → `PreparedDescription.columns`；prepare 或 describe 任一 `Err` → `None`（降级即现状渲染）；Ping/无 SQL 请求 → 既有 Response 原样 + `None`。既有 `SqlHandler::execute` 原样保留（泛型 ConnectionHandler/JSON 消费者零变化）。
2. `src/network/connection.rs::PgConnectionHandler::handle`（'Q' 臂，+13/-2）：改调 `execute_for_pg`，声明列以参数传入新渲染入口 `write_response_with_columns`；'X'、Extended 消息字节与未知字节拒绝面不动。
3. `src/network/pg_protocol.rs`（+120/-38）：新增固有方法 `PgProtocol::write_response_with_columns(&mut self, stream, &Response, Option<&[ColumnMeta]>)`，承载原 trait `write_response` 全部装配体；QueryResult 臂逐列切换——`declared_columns.filter(|d| d.len() == rows[0].len())` 后逐槽 `column_type = declared[i].column_type`（Some 槽取元数据表），回退槽经新私有助手 `sample_declared_type`（首行 JSON 值 → `Option<ColumnType>`：Null → None；String/Decimal 参数槽占位，被 `row_description_from_meta` 通配臂忽略，不进渲染字节）合成样本等价类型，整表统一交 `pg_messages::row_description_from_meta`（OID/size 单源表）；DataRow、`SELECT {n}` 标签、'SELECT 0' 早退、ReadyForQuery、Error/Pong/AffectedRows 臂逐字节不变。trait `write_response` 签名零变化，改为一行委托 `write_response_with_columns(stream, response, None)`（JSON 消费者字节不变）。
4. `tests/pg_extended_test.rs`（ISS45 用例 id=3）：RowDescription 断言 (0,0) → (16,1)（DataRow NULL 断言不动），函数 doc 与 id=3 注释同步为声明语义。

先行测试沿用父 Cycle S19 用例（`tests/pg_extended_test.rs::simple_query_row_description_uses_declared_types_over_tcp`，端口 15542），未重建；实施前按 Verification 表复核 RED 一次（见验证表首行）。

### 与计划的偏差

均为 Implementation Guidance / Risks and Notes 明示留给 Act 的非实质选择，渲染字节与计划完全一致：

1. 单源表实现取「等价替代」臂：以首行样本合成 `Option<ColumnType>`（Null → None）后整表交 `row_description_from_meta` 装配，未从 from_meta 提取共用查表助手——故 Targets 中 `src/network/pg_messages.rs` 零改动（Task Definition 对该文件为许可性表述「仅允许提取」，非义务）。两方案计划明示字节等价，取其一；单源约束仍满足（唯一 OID 查表在 from_meta，未新增第三处副本）。
2. describe 侧信道按响应形态取：仅在 `to_response` 产出 `Response::QueryResult` 时调用 prepare+describe（Task Description 原文按 SQL 请求统一取列）；非查询臂（DDL/Ping/Error）不消费声明列，渲染行为与无条件取列等价，少一次无效 parse+plan。空 rows（'SELECT 0' 早退）在 handler 层不可见行数，照常取列，早退行为不变。

### 自检

- Gate 3 逐文件 diff 审阅（独立读 diff，不以编译代替）：改动面 = Targets 4 文件（`pg_messages.rs` 零改动，见偏差 1）；Preserve 面 `protocol.rs`/`pipeline.rs`/`database.rs`/`result.rs`/`pg_extended.rs`/`executor/value.rs` 逐一 `git diff --quiet` 全部干净；`Response`/`SqlOutcome`/`ColumnMeta`/`ColumnType` 词表零变化；`row_description`/`row_description_from_meta`/`data_row` 签名与字节零变化（其既有单元测试随 `pg_messages_test` 14 passed 见证）；ISS46 Float 臂与 ISS45 Bool 臂（`json_to_value`）未触碰，S18 用例随批 GREEN——T1 成果零回退。
- 自检发现 1 处 fmt 差异（pg_protocol.rs `row_description_from_meta` 调用可收单行），rustfmt 修正后复检触及文件 0 差异。无 Critical/Important 问题，无遗留 Minor。
- Stop when 逐项核对：describe 列数与结果列数未见不齐实例（S19 Case A 四列命中声明路径）；`SELECT 1`（23,4）回退、S1 62 字节见证例及全部既有 network 断言 GREEN——(α)/(β) 角落与类型不可得槽字节未变化，声明 only 语义未被破坏；无需要改 Preserve 文件的情形；ISS45 用例以 (16,1) 达到 GREEN。

### 验证

全部串行（`--test-threads=1`、构建 `-j 2`，2026-11-29 当次真实运行）：

| 目的 | 命令 | 实际结果 |
|---|---|---|
| RED 基线复核 | `cargo test -j 2 --test pg_extended_test -- --test-threads=1` | 9 passed / 1 failed，S19 失败于 Case A `[(25,-1)×4] ≠ [(1700,-1),(17,-1),(1082,4),(1114,8)]`（与 Cycle 000 Act Response 记录逐一致）——实施前 |
| GREEN | 同命令 | 10 passed / 0 failed（8 基线 + S18 + S19；ISS45 用例更新后 GREEN） |
| 库单元批 | `cargo test -j 2 --lib --bins -- --test-threads=1` | 退出码 0；540 passed / 0 failed / 1 ignored（基线计数不回退） |
| network 批 | `cargo test -j 2 --test pg_extended_test --test pg_messages_test --test pg_protocol_test --test pg_integration_test --test connection_limit_test --test network_protocol_test -- --test-threads=1` | 退出码 0；10/14/11/6/3/5 全 0 failed |
| clippy 门 | `cargo clippy -j 2 --offline --locked --all-targets --message-format=short` | 退出码 0；触及文件 0 告警（`pipeline.rs` 基线 1 条保留，其余基线告警均在未触及文件） |
| fmt 门 | `rustfmt --check --edition 2021`（触及 4 文件 + `pg_messages.rs`） | 修正 1 处后 0 差异 |
| 残留检查 | `grep -rn 'TODO\|FIXME\|unimplemented' src/network tests/pg_extended_test.rs` | 无输出 |

T1（S18/ISS46）既有 GREEN 结论沿用（Cycle 000 Act Response 验证表，同代码状态），本 Cycle 由 network 批 `pg_extended_test` 10 passed 随批见证不回退。Acceptance 1–4 逐项满足：S19 声明列 (1700,-1)/(17,-1)/(1082,4)/(1114,8)/(16,1)（含 NULL 首行）、`SELECT 1` 回退 (23,4)、DataRow 字节不变；既有 network 断言全绿；质量门全过。

## Plan Review

- Review Result: accepted
- Reviewed: 2026-11-29，diff `17e08ad..fa41856`（@ `fa41856`，工作树干净），Plan 独立阅读全部代码与 diff，不以 Act 自检代替。

### 独立检查结果

1. **形态符合裁定**（逐项对照 Plan Context Code and Critical Path）：
   - `handler.rs` `execute_for_pg`：库执行入口 `execute_sql` 不变；声明列独立走 `prepare` → `describe` → `PreparedDescription.columns`；prepare/describe 任一 `Err` → `None` 失败安全；Ping/无 SQL 请求 → 既有 Response 原样 + `None`；既有 `SqlHandler::execute` 原样保留（diff 臂级核对）。
   - `connection.rs` 'Q' 臂：改调 `execute_for_pg`，以 `declared_columns.as_deref()` 传入渲染入口；'X'/Extended/未知字节分派零触碰（diff 仅 'Q' 臂与其注释）。
   - `pg_protocol.rs`：`write_response_with_columns`（pub(crate) 固有方法）承载原 trait `write_response` 全部装配体——diff hunk 分析确认装配体唯一切换点为 QueryResult 列装配，其余臂逐字迁移；trait 方法一行委托 `None`；Some 槽取 `declared[i].column_type`，回退槽经私有助手 `sample_declared_type` 合成（Null → None），整表统一 `row_description_from_meta` 装配。
   - 单源约束：唯一 (OID, size) 表在 `row_description_from_meta`（本区间 `pg_messages.rs` 零改动），未新增第三处映射副本。
2. **零变化面独立复核**：`pg_messages.rs`、`protocol.rs`（`Response` 词表）、`result.rs`（`ColumnMeta`/`SqlOutcome`）、`pipeline.rs`、`database.rs`、`pg_extended.rs`、`executor/value.rs`（`ColumnType`）逐文件 `git diff --quiet` 全部干净；`row_description`/`row_description_from_meta`/`data_row` 本区间零改动，逐臂读表核实同值（Int (23,4)、String (25,-1)、Float (701,8)、Bool (16,1)、Null (0,0)、Date (1082,4)、Timestamp (1114,8)、Decimal (1700,-1)、Blob (17,-1)；from_meta String/Decimal 参数槽通配忽略、None → (0,0)、type modifier -1、format 0、table OID/attr 0）。
3. **(α)/(β) 角落与 Preserve**：回退槽经 `sample_declared_type` 逐值复刻旧样本臂——其内部即调用同一 `json_to_value`，逐 variant 对应上表，字节等价由构造成立；`to_response` 丢弃 `SqlOutcome.columns` 的现状保持（`protocol.rs` 零改动），值推导 Some 不进渲染，声明 only 语义成立；ISS45 Bool 臂与 ISS46 Float 臂（`json_to_value`）未出现在 diff 中；`SELECT 0` 早退、`col{i}` 合成、`SELECT {n}` 标签、ReadyForQuery、Error/AffectedRows/Pong 臂原样；trait `write_response` 调用者面独立核实——仅 JSON 泛型 `ConnectionHandler`（connection.rs:34），Extended 路径无 `write_response` 调用者（`pg_extended.rs` 零改动），JSON 消费者字节不变成立。
4. **S19 与先行测试真实性**：S19 用例独立读——Case A DataRow 文本字节断言（`1.50`/`48`/`2026-01-02`/`2026-01-02 03:04:05`）+ RowDescription [(1700,-1),(17,-1),(1082,4),(1114,8)]、Case B (16,1) + NULL DataRow、Case C `SELECT 1` (23,4) 回退，真实 TCP 入口（端口 15542）；测试文件本区间 diff 恰为 ISS45 用例 id=3 断言 (0,0) → (16,1) 与注释同步，DataRow NULL 断言不动。RED 基线沿用 Cycle 000 记录 + Act 实施前复核 9/1 一致（测试文件自此未变）。
5. **范围闭合**：本区间 diff 恰 5 文件（4 代码/测试 + 本 Cycle 文件 Act Response 填写）；`000-initial.md`、`tasks.md`、`design.md`、`proposal.md` 零触碰，Iteration Map 未动；工作树干净。

### Findings（均非阻塞）

1. 验证时序（Plan 遗漏，Minor）：Verification 表未显式规定 fmt 修正与测试批的先后；Act 在 fmt 检查步修正 `pg_protocol.rs` 单处收行（空白级、语义零变化）后未重跑测试批，GREEN/lib/network/clippy 结论的产生代码与最终 `fa41856` 存在空白差异。按公共规则 › 验证 异常定向审计条款，本 Review 于最终态当次定向复核：`pg_extended_test` GREEN 10 passed / 0 failed（2.14s）、clippy all-targets 退出 0 且触及文件 0 告警、`rustfmt --check` 5 文件 0 差异、TODO/FIXME/unimplemented 残留 0——疑点闭合。lib 540/0/1 与 network 批六目标沿用 Act 当次结论（来源：本 Cycle Act Response 验证表，@ `fa41856` 代码状态；覆盖代码与最终态差异仅为上述空白收行，无语义影响机制，最终态全目标编译与真实 TCP 端到端 GREEN 已见证）。后续 Verification 表按执行顺序排列门类，避免同类错位。
2. Act 偏差定性（2 项，均非实质，与 Act Response 一致）：
   - 单源表取 Implementation Guidance「等价替代」臂（首行样本合成 `Option<ColumnType>` 整表交 from_meta，未提取共用查表助手）：字节等价已由检查 2 逐臂核实成立；`pg_messages.rs` 零改动（Task Definition 对该文件为许可性表述「仅允许提取」，非义务）；单源约束保持。成立。
   - describe 侧信道仅 `Response::QueryResult` 时取：非查询臂渲染不消费声明列（装配体仅 QueryResult 臂使用 declared），渲染行为与无条件取列等价，非查询路径少一次 parse+plan；空 rows 早退在渲染层保持。成立。

### Acceptance Gaps

None。

### Acceptance 核对

1. S19 声明列 (1700,-1)/(17,-1)/(1082,4)/(1114,8)/(16,1)（含 NULL 首行）、`SELECT 1` 回退 (23,4)、DataRow 字节不变——GREEN 10/0（最终态当次复核）+ 测试断言独立核实。满足。
2. 非 Float 值与类型不可得槽 Simple 字节不变——network 批全绿（Act 当次，沿用并注明来源）+ 回退槽逐值等价核实 + S1 62 字节见证例随批。满足。
3. T1 部分（S18/ISS46）——Cycle 000 已闭合（Act Response 当次验证 + Cycle 000 Plan Review 独立核实）；S18 用例随 `pg_extended_test` 10 passed 最终态复核见证不回退。满足。
4. 质量门——clippy all-targets 退出 0、触及文件 0 告警；fmt 触及文件 0 差异；残留 0（均最终态当次复核）。满足。

### Issue 候选

None。

### 结论

- Next Cycle: None。
- **Iteration 000 完成**：T1（Cycle 000，ISS46）+ T2（T2-R1，本 rework Cycle，ISS47）覆盖 Iteration 000 全部 Task Definition，四项 Acceptance 全部满足。
- Next Iteration: Iteration 001（WAL 基础）按 Iteration Map 待展开——本 Review 不展开（本次职责限于 T2-R1 复审；展开待后续指令）。
- 不收尾 change、不更新 milestones/tasks/SNAPSHOT（同上边界）。
