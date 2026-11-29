# Iteration 000 / Cycle 000: ISS46/ISS47 网络域修复

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T1、T2
- Inherited scope: 需求 R10、R11 与场景 S18、S19（`proposal.md`）；设计 D14（`design.md`）；change 级约束——可归因质量门（clippy all-targets 退出码 0、所涉文件 fmt 不高于基线）、验证分级 Iteration 000 默认档（`tasks.md` Iteration Plan）、测试串行（M19：`-j 2` 构建、`--test-threads=1`）、`proposal.md`「明确不做」全表。
- Excluded scope: 协议域全部（Iteration 001–003）；真实列名替换 `col{i}` 合成名；DataRow 值渲染变化；Extended Query 路径（`pg_extended.rs` 与 `row_description_from_meta` 消费面）；JSON 协议线格式；ISS46/47 之外的一切往返行为（含非有限 Float 渲染）；ISS46/47 Issue 文件本身的关闭（Recorder 职责，change 收尾后处理）。

**Objective**

ISS46 关闭：FLOAT 列经 PG Simple Query（'Q'）读回小数形态（1.5 → `1.5`、-0.25 → `-0.25`），RowDescription 样本 Float → OID 701 / size 8；NULL 仍 NULL。ISS47 关闭：声明列类型可得的列，Simple RowDescription OID/size 取声明类型（Decimal 1700 / Blob 17 / Date 1082 / Timestamp 1114，size 对应元数据表），首行样本 NULL 不再退化为 (0,0)（ms59 ISS45 用例 id=3 断言随同根更新为 (16,1)，DataRow 仍 NULL）；类型不可得槽与 DataRow 值字节不变；JSON 协议线零变化。非目标值 Simple 响应字节不变（既有见证批全绿）。

**Investigation Facts**

- Starting point: 分支 `changes/ms60-cross-file-commit` @ `b7636ba`（基点 master，工作树干净）；`git diff ca50e82..b7636ba -- src/` 为空（2026-11-29 本 Cycle 创建时已核实）——MS59 最终 Act Response（2026-11-28 当次真实运行 @ ms59 分支最终代码状态，产品代码与本 Cycle 起点相同，ms59 归档全文 `499b293` 第二父血统）的变更前验证结论可沿用：lib+bins 540 passed / 0 failed / 1 ignored；network 批 `pg_extended_test`/`pg_messages_test`/`pg_protocol_test`/`pg_integration_test`/`connection_limit_test`/`network_protocol_test` = 8/14/11/6/3/5 全 0 failed；clippy all-targets 退出码 0（`pipeline.rs:301` 基线 1 条，`pg_protocol.rs`/`pg_extended_test.rs` 0 条）；fmt 基线 `pg_protocol.rs` 0、`pg_extended_test.rs` 0、`protocol.rs` 0。Linux x86_64（WSL2），cargo/rustc 1.99.1；构建一律 `-j 2`，测试一律 `-- --test-threads=1`（M19）。
- Current-State Evidence（全部 2026-11-29 逐文件实读 @ `b7636ba`）：

**缺陷链（ISS46）**

1. Simple 路径两跳 JSON 转换：`to_response`（`src/network/protocol.rs:70`）逐值 `value_to_json`（`src/result.rs:82`，本跳无损：Float 1.5 → JSON number 1.5；Float NaN/Inf → JSON Null——result.rs:87-98 有意映射）→ `PgProtocol::write_response`（`src/network/pg_protocol.rs:295`）经 `json_to_value`（:232）转回 `Value` 再渲染。
2. `json_to_value` Number 臂（:234-241）：`as_i64` 未中即 `Value::Int(n.as_f64().unwrap_or(0.0) as i64)`（:239）——1.5 → `Value::Int(1)` → DataRow "1"；-0.25 → `Value::Int(0)`（Rust `as i64` 向零截断）。Bool 识别臂 :243（ms59 ISS45 修复成果）、String :242、Null :244、`_` 回退 :245-246。
3. 渲染复用既有臂：`pg_messages::data_row` Float 臂（`src/network/pg_messages.rs:165-170`，`f.to_string()` → `1.5`）；`row_description` 样本 Float 臂（:105 `701i32` / :117 区域 size 8）。**修复后无需新增任何渲染代码。**
4. `json_to_value` 为 `PgProtocol` 私有 fn，全仓唯一消费者是 `write_response` 的 RowDescription 样本（:314）与 DataRow（:321）两处——影响面严格限于 Simple PG 路径。Extended 路径用原生 `Value` 直出（不经此往返）。
5. 守护面核查（ms59 Iteration 001 已逐文件实读、本 Cycle 抽查复核）：`pg_extended_test` 既有 8 例（含 ISS45 的 S20；端口段头注释已声明 15533–15540）、`pg_protocol_test`（Number 用例 `json!(1..4)` 整型）、`pg_integration_test`、`pg_messages_test` 无任何非整型 Float 字节断言——修复不要求改写任何既有用例。

**缺陷链与修复面（ISS47）**

1. `SqlOutcome::Rows` 已携带 `columns: Vec<ColumnMeta>`（`src/result.rs:27-30`；`ColumnMeta { name, column_type: Option<ColumnType> }`，:18-21）——`to_response` 的模式 `Ok(SqlOutcome::Rows { rows, .. })`（protocol.rs:72）把它**丢弃**。
2. `Response::QueryResult { rows }`（protocol.rs:36-40）derive `Serialize, Deserialize`；JSON 线由 `JsonProtocol::write_response`（protocol.rs:135-151 区域 `serde_json::to_vec(response)`）产出。增字段必须不进 JSON 线：`#[serde(skip)]`（序列化跳过、反序列化取 `Default`——`Vec<ColumnMeta>` 有 Default，**不要求 `ColumnMeta` 实现 serde trait**）。
3. `QueryResult` 构造点全仓仅两处：`to_response`（protocol.rs:72）与 protocol.rs 单元测试（:194）；match 点 `pg_protocol.rs:303` 与 protocol.rs 单元测试——改动面封闭，编译器强制穷尽。
4. Simple RowDescription 装配（pg_protocol.rs:307-317）：列名合成 `col{i}`（:310-311，**保持不变**——真实列名不在 ISS47 登记面）；样本经 `json_to_value` 后交 `row_description`（`pg_messages.rs:75-139`）。
5. **OID 映射同表已逐行核实**：样本版 `row_description`（Int 23/4、String 25/-1、Float 701/8、Bool 16/1、Null 0/0、Date 1082/4、Timestamp 1114/8、Decimal 1700/-1、Blob 17/-1）与元数据版 `row_description_from_meta`（`pg_messages.rs:321-365`）对同型值产出**完全相同**的 (OID, size)——故「声明可得 → 元数据表」的切换只改变样本推导**错误**的字节：字符串往返四类（样本 String 25 → 声明 1700/17/1082/1114）与 NULL 首行（样本 0/0 → 声明值）。
6. 声明类型可得性血统（`plan_type_slots`，`src/pipeline.rs:2171-2255` 已实读）：表扫描投影（含列别名——槽取底层列名）、Filter/Sort/Limit/Distinct 传播、Join 输出解析均可得；Aggregate/表达式/派生表/子查询求值槽 → `Unknown` → `column_type: None` → 回退样本臂（字节不变）。ISS47 修复面 = 声明可得形态；类型不可得槽维持现状（R11 原文边界）。
7. ms59 ISS45 用例 `simple_query_bool_column_returns_t_f_over_tcp`（`tests/pg_extended_test.rs:518`）：id=3 断言 DataRow None + 样本 (0,0)——(0,0) 正是本缺陷要消除的样本推导行为；T2 将其 RowDescription 断言更新为 (16,1)（DataRow None 断言不变）。该用例是本缺陷的同根见证，更新属 R11 定义面（proposal A14）。
8. DataRow 值字节不变性：四类值 `value_to_json` → JSON String → `json_to_value` String 臂 → `Value::String` → `data_row` String 臂——T2 不触碰该链，字节恒等（Date DA5 文本、Decimal/Blob `Display` 文本均与修复前逐字节相同）。

**Code and Critical Path**

T1 单点：`json_to_value` Number 臂（`pg_protocol.rs:234-241`）——非整型分支改产出 `Value::Float`。数据流：引擎 `Value::Float` → `value_to_json`（JSON number）→ `json_to_value`（新分支 `Value::Float`）→ 既有 `data_row`/`row_description` Float 臂。无状态、无并发、无错误路径变化。

T2 三点：`Response::QueryResult` 增 `columns` 字段（serde skip）→ `to_response` 穿线 → `write_response` RowDescription 装配逐列切换来源（`column_type: Some` → 与 `row_description_from_meta` 同表的 (OID, size)；`None`/列数不齐/空 rows → 既有样本臂与既有早退路径不动）。DataRow 链路、命令完成标签、ReadyForQuery、错误路径全部不动。

**Task Definitions**

### T1: Simple Query 非整型 Float 经 JSON 往返保真（ISS46）

- Requirement/Scenario: R10 / S18
- Depends on: None
- Targets: `src/network/pg_protocol.rs::json_to_value`（Number 臂非整型分支）；`tests/pg_extended_test.rs` 新增 `simple_query_float_column_roundtrips_over_tcp`（端口 15541，文件头注释段声明顺延为 15533–15541）
- Current behavior: FLOAT 列经 'Q'：DataRow 值向零截断为整型文本（1.5 → `1`、-0.25 → `0`）；RowDescription 样本经 Number 臂变 Int → OID 23 / size 4（ISS46）。
- Required behavior: Number 臂 `as_i64` 未中 → `Value::Float(n.as_f64().unwrap_or(0.0))`；DataRow `1.5` / `-0.25`（既有 `data_row` Float 臂 `f.to_string()`），RowDescription 样本 Float → 701 / 8；NULL 输入仍 NULL（DataRow 长度 -1）；非整型 JSON Number 之外的一切响应字节不变（含非有限 Float：`value_to_json` 产 JSON Null → DataRow NULL——现状保持，非本任务对象）。
- Preserve: `json_to_value` 的 String / Bool（ms59 ISS45 成果）/ Null 臂与 `_` 回退臂逐字节不动；`Response`/`Request` 词表、`to_response`、`value_to_json`、`JsonProtocol` 不动；`pg_messages` 既有 builder 字节不动；`pg_extended.rs` 不动；SQLSTATE/错误路径、启动协商不动。
- Forbidden: `json_to_value` 之外的产品行为变更；T1 不触碰 `Response`/`write_response` 装配（T2 领地，避免同 Cycle 两任务交叉改写）；Simple 路径任何非 Float 值的字节变化；Extended/JSON 路径任何改动。
- First test: `tests/pg_extended_test.rs::simple_query_float_column_roundtrips_over_tcp`（复用 `start_test_server`/`handshake`/`simple_query`/`read_message` 助手与 S20 的载荷解析助手风格）：Simple 通道建 `f(id INT PRIMARY KEY, v FLOAT)` + INSERT (1, 1.5) / (2, -0.25) / (3, NULL) → 对 id=1/2/3 各发 `Q` `SELECT v FROM f WHERE id = N` → 断言 id=1 DataRow `1.5` + RowDescription (701, 8)、id=2 `-0.25` + (701, 8)、id=3 DataRow NULL；id=3 的 RowDescription 不断言（NULL 首行样本 OID 属 T2 面）→ `X` 干净断开。命令 `cargo test -j 2 --test pg_extended_test -- --test-threads=1`：先写后跑，现状 RED（`1.5` 处得 `1`、OID 23 ≠ 701），既有 8 例通过。
- GREEN condition: 同命令 9 passed / 0 failed（基线 8 + 新增 1）；`cargo test -j 2 --lib --bins -- --test-threads=1` 退出码 0 failed（沿用基线计数不回退）；network 批六目标全 0 failed；clippy all-targets 退出码 0；`pg_protocol.rs` / `pg_extended_test.rs` fmt 0 差异。
- Verification: 见下方 Verification 表。
- Stop when: 修复需要改动 `json_to_value` 之外的产品代码；引擎 FLOAT 列 SELECT 不产出 `Value::Float`（与 `result.rs` 测试矛盾——调查有误）；既有 network 批出现失败（存在未识别的字节依赖）。

### T2: Simple RowDescription 列类型 OID 从声明列类型取得（ISS47）

- Requirement/Scenario: R11 / S19
- Depends on: T1（同文件 `pg_protocol.rs` 与同测试文件，顺序执行避免交叉改写；T2 的 RowDescription 断言以 T1 的 Float 臂在位为前提）
- Targets: `src/network/protocol.rs::Response::QueryResult`（增 `#[serde(skip)] columns: Vec<ColumnMeta>`）与 `to_response`（穿线）；`src/network/pg_protocol.rs::write_response` RowDescription 装配（:307-317）；`tests/pg_extended_test.rs` 新增 `simple_query_row_description_uses_declared_types_over_tcp`（端口 15542，头注释顺延）；既有 `simple_query_bool_column_returns_t_f_over_tcp` id=3 RowDescription 断言 (0,0) → (16,1)
- Current behavior: RowDescription 列类型 OID 由首行样本运行时类型推导——Decimal/Blob/Date/Timestamp 列（`value_to_json` 渲染为 JSON String → `Value::String`）OID 25（ISS47）；声明类型可得而首行 NULL 时 OID 0 / size 0。
- Required behavior: `write_response` 装配逐列：`columns[i].column_type` 为 `Some` → (OID, size) 取元数据表（与 `row_description_from_meta` 同表同值，`pg_messages.rs:321-365`）；`None` 或 `columns.len() != rows[0].len()` → 既有样本臂（字节不变）；空 rows 早退路径（`SELECT 0` 无 RowDescription）不变；列名 `col{i}` 合成不变；DataRow 值链路不动（字节恒等）；JSON 线零变化（serde skip；`response_error_json_omits_none_sqlstate` 等既有 JSON 形态测试不改）。
- Preserve: `SqlOutcome`/`ColumnMeta`/`ColumnType` 结构与 `row_description_from_meta` 不动；Extended 路径不动；`data_row` 及 DataRow 渲染链不动；除 RowDescription (OID, size) 外 Simple 响应字节不变。
- Forbidden: 真实列名替换；`plan_type_slots`/`resolve_type_slots` 改动；聚合/表达式槽的类型虚构；`ColumnMeta` 加 serde derive（skip 语义下不需要）；T1 已落地的 Float 臂回退。
- First test: `tests/pg_extended_test.rs::simple_query_row_description_uses_declared_types_over_tcp`：Simple 通道建 `mix(id INT PRIMARY KEY, d DECIMAL, bl BLOB, dt DATE, ts TIMESTAMP, flag BOOL)` + 两行——(1, 1.50, x'48', '2026-01-02', '2026-01-02 03:04:05', TRUE) / (2, NULL, NULL, NULL, NULL, NULL) → Case A（id=1 非空首行）：`SELECT d, bl, dt, ts FROM mix WHERE id = 1` 断言 RowDescription 逐列 (1700,-1)/(17,-1)/(1082,4)/(1114,8) 且 DataRow 文本字节同现状；Case B（id=2 NULL 首行）：`SELECT flag FROM mix WHERE id = 2` 断言 RowDescription (16,1) + DataRow NULL；Case C（回退见证）：`Q` `SELECT 1` 断言 (23,4) 不变 → `X`。命令同 T1：先写后跑，现状 RED（Case A 得 25、Case B 得 (0,0)），既有用例通过（ms59 ISS45 用例此时仍 (0,0) 断言——其更新与实现同提交批，更新后该用例 GREEN）。
- GREEN condition: 同命令 10 passed / 0 failed（8 基线 + T1 + T2）；lib+bins / network 批 / clippy / fmt 条件同 T1。
- Verification: 见下方 Verification 表。
- Stop when: serde skip 在 `Response` 上不可行（反序列化路径编译失败且无法用 `#[serde(default)]` 等标准形态解决——需返回 Plan）；`ColumnMeta` 穿线需要改 `SqlOutcome` 或 `pg_extended.rs`；既有 JSON 形态测试出现字节变化；列数不齐形态在真实结果中可复现（调查有误——`SqlOutcome` 不变量被破坏）。

**Invariants**

- 非 Float/非目标列的 Simple 响应字节逐字节不变：S1 62 字节见证例（`SELECT 1`）与 `pg_protocol_test`/`pg_integration_test`/`pg_messages_test` 既有断言全部继续成立；T2 落地后 `SELECT 1` 的 RowDescription 仍 (23,4)（`column_type: None` → 样本臂）。
- NULL 语义不变：NULL 值 DataRow 仍长度 -1；DataRow 值渲染链零变化。
- JSON 协议线零变化（serde skip；既有 JSON 形态测试零改写）；Extended Query 路径零变化。
- ms59 ISS45 的 Bool 臂修复成果不被回退（Bool 识别臂、其用例 DataRow 断言保持）。
- SQLSTATE/错误路径、启动协商、库执行语义零变化；不新增身份证明机制或判定层。

**Acceptance**

1. S18：FLOAT 列 'Q' 读回 `1.5`/`-0.25`/NULL，RowDescription 样本 Float → (701,8)。映射 R10、T1、`simple_query_float_column_roundtrips_over_tcp`。
2. S19：声明类型可得列 RowDescription (1700,-1)/(17,-1)/(1082,4)/(1114,8)/(16,1)（含 NULL 首行）；`SELECT 1` 回退 (23,4)；DataRow 字节不变。映射 R11、T2、`simple_query_row_description_uses_declared_types_over_tcp` 与 ISS45 用例 id=3 更新后 GREEN。
3. 非 Float 值与类型不可得槽的 Simple 字节不变：既有 network 批全绿（含 S1 62 字节逐字节断言与 JSON 形态测试）。映射 Invariants、R11 边界。
4. 质量门：clippy all-targets 退出码 0；`pg_protocol.rs`/`pg_extended_test.rs`/`protocol.rs` fmt 不高于基线（三文件基线均 0）；无 TODO/FIXME/unimplemented 残留。映射 tasks.md Iteration Plan 000 验证边界、Invariants。

**Verification**

全部命令串行执行，带 `-- --test-threads=1`；构建一律 `-j 2`。

| 目的 | 命令 | 通过条件 |
|---|---|---|
| T1 RED | `cargo test -j 2 --test pg_extended_test -- --test-threads=1`（新增 S18 用例后、修复前） | S18 失败（DataRow `1` ≠ `1.5`、OID 23 ≠ 701），既有 8 例通过 |
| T1 GREEN | 同命令 | 9 passed / 0 failed |
| T2 RED | 同命令（新增 S19 用例后、T2 实现前） | S19 失败（Case A OID 25 ≠ 1700；Case B (0,0) ≠ (16,1)），其余通过（ISS45 用例此瞬间仍旧断言 GREEN） |
| T2 GREEN（含 ISS45 用例更新） | 同命令 | 10 passed / 0 failed |
| 库单元批 | `cargo test -j 2 --lib --bins -- --test-threads=1` | 退出码 0，failed 0（不回退沿用基线 540 passed / 1 ignored） |
| network 批 | `cargo test -j 2 --test pg_extended_test --test pg_messages_test --test pg_protocol_test --test pg_integration_test --test connection_limit_test --test network_protocol_test -- --test-threads=1` | 退出码 0，各目标 failed 0（`pg_extended_test` 10、其余 14/11/6/3/5） |

注：T1 RED/GREEN 行的 `pg_extended_test` 通过数依次为 9（8 基线 + S18）、10（+S19 与 ISS45 用例更新）；表中 T2 GREEN 行即最终态。
| clippy | `cargo clippy -j 2 --offline --locked --all-targets --message-format=short` | 退出码 0（`pipeline.rs:301` 基线 1 条保留） |
| fmt 门 | `rustfmt --check --edition 2021 src/network/pg_protocol.rs src/network/protocol.rs tests/pg_extended_test.rs` | 0 差异 |
| 残留检查 | `grep -rn 'TODO\|FIXME\|unimplemented' src/network tests/pg_extended_test.rs` | 无输出 |

**Gate 2 Readiness**

PASS（2026-11-29）。计划审查 11 项逐条通过（无 TBD；无未批准裁剪；tasks/design/Cycle 三者一致；Current-State Evidence 来自 `b7636ba` 逐文件实读与 ms59 最终 Act Response 沿用基线〔`git diff ca50e82..b7636ba -- src/` 为空已核实，覆盖未变化〕；T1/T2 含完整执行依据〔缺陷链、行号、RED 形态、GREEN 条件、命令齐备〕；调用者〔`json_to_value` 私有、唯一消费点 `write_response`；`QueryResult` 构造点仅 2 处〕、影响范围〔Simple 路径 Float 值与 RowDescription 元数据〕与测试入口〔`pg_extended_test` 端口 15541/15542，头注释顺延〕已定位；无关范围未触碰；Iteration Plan 覆盖全部 13 任务并通过平衡审计；新 Act 只读公共规则与本 Cycle 即可建立先行测试；非实质未知项〔T2 装配的内部结构形态〕留在 Risks；验证直接证明目标行为、scenario 走真实 TCP，无身份证明机制与判定层）；RTM 无 Missing / 无 Simplified（R10 → T1 → S18 用例；R11 → T2 → S19 用例）；设计闭合（D14：修复臂、行为变化边界、被替代方案）；Persisted Evidence 省略（none，Act Response 足以承载）。批准来源：autopilot goal 注入（授权声明：本 change 的 Gate 1/Gate 2 用户批准检查点视为已批准，检查标准不降低）。SKIPPED：仓库级 `cargo fmt --check` 与 deny clippy（基点既红，可归因质量门替代，ms58/ms59 先例，授权来源同前两 Gate）。无 BLOCKED。

**Risks and Notes**

- T2 的 serde skip 语义已按 serde 标准语义核实（skip 字段序列化跳过、反序列化取 Default，不要求字段类型实现 serde trait）；若 Act 发现本仓 serde 版本行为差异（编译错误），属 Stop when 首条，返回 Plan 而非自行改 `ColumnMeta` derive。
- RowDescription 样本值语义（现状即如此）：Simple 路径 OID 推导基准是**首行**样本；T2 落地后声明可得列不再依赖首行，类型不可得列维持首行推导（如聚合列首行 NULL → (0,0)）——现状边界，非本修复对象。
- `SELECT 1`（S1 见证）的 `column_type` 为 `None`（表达式槽，`plan_type_slots` Unknown）——回退臂保证其 (23,4) 不变；该结论来自 `plan_type_slots` 逐行实读，若 Act 发现该形态实际可得声明类型（调查有误），按 Stop when 处置并回报，不得静默改断言。
- ms59 ISS45 用例的断言更新方向只有一种（(0,0) → (16,1)）；其 DataRow None 断言与 `t`/`f` 断言不得改动。
- 留给 Act 的非实质选择：T2 装配的内部结构（逐列循环内的 match 形态、元数据表查表函数是否内联）；TCP 断言构造方式（复用文件内助手）；INSERT 语句书写形态；T1 分支的 match 书写位置。
- 变更前验证沿用来源：ms59 最终 Act Response（2026-11-28 当次真实运行，产品代码与本 Cycle 起点相同——`git diff ca50e82..b7636ba -- src/` 为空，只读 git 核对）；GREEN 后按 Verification 表重跑受影响批。

## Act Response

- Status: blocked

### 阻塞交接（Gate 5：实际代码与 Task Definition 存在实质冲突——范围）

- 发现位置：T2 实施步（Phase 3 第 3 步，`Response::QueryResult` 增 `#[serde(skip)] columns` 字段）；Gate 5。
- Plan 预期：Investigation Fact 3——「`QueryResult` 构造点全仓仅两处；match 点 `pg_protocol.rs:303` 与 protocol.rs 单元测试——改动面封闭，编译器强制穷尽」；T2 Targets 限 `protocol.rs`、`pg_protocol.rs`、`tests/pg_extended_test.rs` 三文件。
- 实际情况（编译器证据）：临时加入字段后 `cargo check -j 2 --offline --locked --all-targets --keep-going --message-format=short` 实测 **198 errors（193 E0027 穷尽模式缺 `columns` + 5 E0063 构造缺字段），波及 86 个文件，全部在 `tests/`**。src 侧仅 3 处（`pg_protocol.rs:305` 模式、`protocol.rs:74` `to_response` 构造、`protocol.rs:196` 测试模式），均可机械修正。E0063 五处为 `tests/pg_protocol_test.rs` ×4 与 `tests/executor_test.rs` ×1。
- 影响：不修这 86 个测试文件，T2 GREEN 条件不可能满足——network 批的 `pg_protocol_test`（4 处构造点编译失败）与 change 级质量门 clippy `--all-targets`（86 文件编译失败）都不可运行。修正本身机械（模式补 `..`、构造补 `columns: Vec::new()`，零行为变化），但会把本 Cycle 改动面从 3 文件扩到约 89 文件，超出 Task Definition Targets 与 Gate 2「无关范围未触碰」的记载依据。
- 未擅自处置的理由：goal 授权声明——超出当前 Cycle 执行依据（Task Definition / Excluded scope）的工作视为未批准，停止并在 Act Response 中回报；且穿线形态存在设计备选（(a) 接受机械穷尽面并修订执行依据；(b) 独立 variant 仅 Simple 路径消费以避免穷尽面——`to_response` 保持现状、PG 会话改用新转换器；(c) Protocol trait 形态——触碰 `pg_extended.rs`，命中原 Stop-when 第 2 条），形态选择属 Plan/design 裁量，Act 不自行补全设计。
- 恢复条件：Plan 审定 T2 穿线形态（Plan Review 要求当前 Cycle 有限修复并修订执行依据，或创建 rework/replan Cycle）。T1 已完成且独立成立，不受本阻塞影响；T2 先行测试已就绪（RED 已按计划形态确认，且与具体实现形态无关——断言在线字节），恢复后可直接进入实施。
- 临时诊断编辑已全部精确回退；工作区仅含 T1 修复与 T1/T2 先行测试（见下）。

### 实际改动

- T1（ISS46，完成）：
  - `src/network/pg_protocol.rs::json_to_value` Number 臂：非整型分支 `Value::Int(n.as_f64().unwrap_or(0.0) as i64)` → `Value::Float(n.as_f64().unwrap_or(0.0))`（+ISS46 注释，6 行 diff）。String/Bool（ms59 ISS45 成果）/Null/`_` 回退臂逐字节未动；`Response`/`to_response`/`value_to_json`/`JsonProtocol`/`pg_messages`/`pg_extended.rs` 未动。
  - `tests/pg_extended_test.rs` 新增 `simple_query_float_column_roundtrips_over_tcp`（端口 15541，头注释端口段顺延 15533–15541、场景清单补 ISS46）：id=1 DataRow `1.5` + RowDescription (701,8)、id=2 `-0.25` + (701,8)、id=3 DataRow NULL（RowDescription 不断言，按计划属 T2 面）；`X` 干净断开。
- T2（ISS47，先行测试就绪，实施阻塞）：
  - `tests/pg_extended_test.rs` 新增 `simple_query_row_description_uses_declared_types_over_tcp`（端口 15542，头注释顺延 15533–15542）与载荷解析助手 `all_field_oid_sizes`/`data_row_columns`：Case A（id=1 非空首行）DataRow 文本字节断言（`1.50`/`48`/`2026-01-02`/`2026-01-02 03:04:05`）+ RowDescription 逐列 (1700,-1)/(17,-1)/(1082,4)/(1114,8)；Case B（id=2 NULL 首行）(16,1) + DataRow NULL；Case C `SELECT 1` 回退 (23,4)；`X` 干净断开。
  - 实现三处（字段、`to_response` 穿线、`write_response` 装配切换）与 ISS45 用例 id=3 断言 (0,0)→(16,1) 更新：未开始。

### 与计划的偏差

1. T2 测试 DDL 用 `DECIMAL(4,2)` 替代 Task Definition 书写的 `d DECIMAL`：本方言 DECIMAL 必须带精度（`Parse error: DECIMAL requires precision`，`src/parser/planner/ddl_dml.rs:36`），属计划留给 Act 的「INSERT 语句书写形态」非实质选择。首次 RED 因此在 DataRow 缺失处失败（非计划形态），修正后 RED 与计划完全一致。
2. T2 实施未执行（见阻塞交接）。

### 自检

- T1 Gate 3：diff 仅 Number 臂 else 分支与测试新增；需求符合（R10/S18 目标行为完整：DataRow 小数形态、RowDescription (701,8)、NULL 语义、非 Float 字节不变由既有 8 例含 S1 62 字节见证保证）；先行测试 RED→GREEN 证明目标行为；无计划外修改、无新增 clippy 告警、fmt 0 差异、无残留标记。
- 实质发现（阻塞原因）：Plan Investigation Fact 3「改动面封闭」与实际不符——`tests/` 下 `Response::QueryResult` 穷尽式模式与构造点遍布 86 文件（静态 grep 约 200 处，编译器实测 198 errors 相符）。分类归 Plan Review 裁定（Plan 遗漏/Plan 错误）。
- 诊断方法说明：为取得编译器证据，曾临时加入字段并机械补齐 src 三处以越过 fail-fast（`--keep-going` 取全量错误），随即全部精确回退；`git diff` 确认工作区仅含上述 T1/T2 测试改动，protocol.rs 与 HEAD 一致。

### 验证

全部真实运行，构建 `-j 2`、测试 `--test-threads=1`（M19）。

| 目的 | 命令 | 实际结果 |
|---|---|---|
| T1 RED | `cargo test -j 2 --test pg_extended_test -- --test-threads=1` | 新例失败于 id=1 RowDescription `(23,4) ≠ (701,8)`，8 passed / 1 failed——与计划 RED 形态一致 |
| T1 GREEN | 同命令 | 9 passed / 0 failed |
| 库单元批 | `cargo test -j 2 --lib --bins -- --test-threads=1` | 540 passed / 0 failed / 1 ignored（基线计数不回退） |
| network 批 | `cargo test -j 2 --test pg_extended_test --test pg_messages_test --test pg_protocol_test --test pg_integration_test --test connection_limit_test --test network_protocol_test -- --test-threads=1` | 9/14/11/6/3/5 全 0 failed |
| clippy 门 | `cargo clippy -j 2 --offline --locked --all-targets --message-format=short` | 退出码 0；所涉文件 `pg_protocol.rs`/`pg_extended_test.rs`/`protocol.rs` 0 告警（全量告警均在未触碰文件，`pipeline.rs` 1 条与基线记载一致） |
| fmt 门 | `rustfmt --check --edition 2021 src/network/pg_protocol.rs src/network/protocol.rs tests/pg_extended_test.rs` | 0 差异 |
| 残留检查 | `grep -rn 'TODO\|FIXME\|unimplemented' src/network tests/pg_extended_test.rs` | 无输出 |
| T2 RED | `cargo test -j 2 --test pg_extended_test -- --test-threads=1` | S19 失败于 Case A RowDescription `[(25,-1),(25,-1),(25,-1),(25,-1)] ≠ [(1700,-1),(17,-1),(1082,4),(1114,8)]`（Case A DataRow 字节断言先通过），9 passed / 1 failed——与计划 RED 形态一致（ISS45 用例旧断言此瞬间仍 GREEN） |
| T2 冲突证据 | `cargo check -j 2 --offline --locked --all-targets --keep-going --message-format=short`（临时字段态） | 198 errors / 86 个 `tests/` 文件（193 E0027 + 5 E0063）；回退后 `git diff --stat` 仅 `pg_protocol.rs` 6 行 + `pg_extended_test.rs` +189 行 |

未运行：T2 GREEN 及其后验证（实施阻塞，未开始）。变更前基线沿用 ms59 最终 Act Response（Starting point 记载，覆盖未变化部分）。

### Experience Candidates

None（DECIMAL 精度语法属一次性语句书写事实；T2 穷尽面发现是计划产物核对事项，非 Runbook/Issue 候选）。

### 未解决问题

- T2 穿线形态待 Plan 裁定（见阻塞交接）：86 文件机械穷尽面修正 vs 独立 variant 等避免穷尽面的形态。裁定前不实施，ISS47 保持未修复（先行测试 RED 即现状见证）。
- Persisted Evidence：none（Plan 设省略；阻塞证据两条命令可低成本复现，未建 evidence 目录）。

## Plan Review

- Review Result: rework-required

**Findings**

1. **Plan 错误（Investigation Fact 3 失实——阻塞根因）**：「`QueryResult` 构造点全仓仅两处；match 点 `pg_protocol.rs:303` 与 protocol.rs 单元测试——改动面封闭，编译器强制穷尽」与实际不符。独立复现（本 Review @ `4a355b3`，临时加字段 + 机械补齐 src 三处后 `cargo check -j 2 --offline --locked --all-targets --keep-going --message-format=short`）：**198 errors（193 E0027 + 5 E0063），波及 86 个文件，全部在 `tests/`（src 侧 0），E0063 分布 `pg_protocol_test` ×4 + `executor_test` ×1**——与 Act 交接逐位一致，静态 grep（约 200 处）与之相符。Fact 3 的「全仓仅两处」调查方法（grep src/ 范围）遗漏 `tests/` 全量穷尽面，Gate 2 记载「调用者……已定位」随之失实。诊断编辑已精确回退，工作树干净（`git status --porcelain` 空、`git diff` 空）。
2. **Plan 错误（本 Review 新发现——Fact 6/D14 映射规则同族失实）**：Fact 6「Aggregate/表达式槽 → Unknown → `column_type: None` → 回退样本臂」与 D14 规则「`column_type: Some` → 元数据表」把 `SqlOutcome.columns` 的 `Some` 当作「声明类型可得」。实际该字段由查询臂 `attach_column_metadata`（`src/pipeline.rs:2051-2076`，`_ =>` 查询臂 :726 调用）装配，`derive_types_from_rows`（:2075、:2093）对 Unknown 槽做**值推导兜底**——`SELECT 1` 的槽经推导为 `Some(Int)` 而非 None。若按原形态穿线 `SqlOutcome.columns`，值推导槽会被一并切到元数据表，在两个角落改变非目标字节：(α) Unknown 槽首行 NULL + 后续行一致非 NULL——现状样本 (0,0) → 推导 OID；(β) Unknown 槽 Int/Float 混值且首行 Int——现状 (23,4) → (701,8)。违反既有边界（tasks.md T2「`plan_type_slots` Unknown 槽维持样本现状」、本 Cycle Invariants「类型不可得槽字节不变」、Acceptance 3）。即：即便没有 86 文件穷尽面，原形态也无法按原样满足既有 Acceptance——rework 必须换声明 only 列源，而非仅扩 Targets。Cycle 000 Plan Context 不改写，本条留档。
3. **Act 无偏离（正确行为）**：Gate 5 停止、临时诊断编辑精确回退、blocked 交接——符合执行约束与 goal 授权边界（不擅自扩大执行依据）。T1 交付独立核实通过：diff `b33667b..4a355b3` 中 Number 臂 else 分支精确改 `Value::Float(n.as_f64().unwrap_or(0.0))`（:238-241 + ISS46 注释），String（:244）/Bool（:245，ms59 ISS45 成果在位）/Null（:246）/`_`（:247）臂逐字节未动；`write_response` 装配（:305-330）与 `Response`/`to_response` 未触碰（T1 Forbidden 遵守）；S18/S19 用例断言与 PG 3.0 wire 布局一致，范围闭合（全 diff 仅 `pg_protocol.rs` + `pg_extended_test.rs` + change 文档）；T1 GREEN/lib 540/network 批/clippy/fmt 结论沿用 Act Response（当次真实运行 @ 同代码状态 `4a355b3`，覆盖未变化；最终态编译由 T2 RED 行真实运行覆盖——10 用例 9 passed + 预期 RED 1）。
4. **非阻塞 Minor（Act 已自报，核实认可）**：S19 用例 DDL `d DECIMAL(4,2)` 替代计划书写的 `d DECIMAL`——本方言 DECIMAL 必须带精度（`src/parser/planner/ddl_dml.rs:36`），属计划留给 Act 的语句书写非实质选择；首次 RED 形态差异已由 Act 修正，最终 RED 与计划一致。不构成返工项。
5. **形态裁定**：T2 穿线形态取**复用 MS59 describe 链的会话侧信道**（`Database::prepare` → `PreparedStatement::describe` → `describe_plan_columns` → `declared_column_metadata`，声明 only）——见 Next Cycle 与 `001-rework.md` Background（被替代方案 (a) 字段+穷尽面、(b) 独立 variant 消费混染列、(c) trait 形态、(d) 新增 describe 入口的裁定理由全文在该处）。Goal 派发语境按 › Scope Control 方案优先序取全局最优；本裁定是 A7「最小臂」与 D 系列约束下的机制形态选择，验收边界零变化——非范围变更，故为 rework 非 replan。

**Acceptance Gaps**

- R11 / S19（ISS47）未实施：Simple RowDescription 声明类型 OID/size 与 NULL 首行声明 OID 未落地。证据：S19 用例 RED 在位（Case A `[(25,-1)×4] ≠ [(1700,-1),(17,-1),(1082,4),(1114,8)]`、Case B `(0,0) ≠ (16,1)`——Cycle 000 Act Response T2 RED 行当次运行 @ `4a355b3`）；实现三处与 ISS45 用例 id=3 断言更新未开始（Act Response「实际改动」第 2 节）。
- T1 部分（R10/S18，Acceptance 1）已闭合：S18 用例 GREEN（9/0 中的 passed 项）+ 上述 diff 独立核实。Acceptance 3/4 的 T2 依赖部分随 rework 闭合。

**Evidence**

- T1 diff 核实：`git diff b33667b..4a355b3` 全文（src 6 行 + 测试 189 行 + change 文档）；`json_to_value` 全函数（`pg_protocol.rs:232-249`）；`--stat` 范围闭合。
- 阻塞复现（本 Review 当次运行 @ `4a355b3`）：`cargo check -j 2 --offline --locked --all-targets --keep-going --message-format=short`（临时字段态）→ 退出码 101，error 行计数 198；`error[E0027]` 193、`error[E0063]` 5；error 文件去重 86（src 0 / tests 86）；E0063：`tests/executor_test.rs` ×1、`tests/pg_protocol_test.rs` ×4。回退：`git restore src/network/protocol.rs src/network/pg_protocol.rs` → 工作树干净。
- 新调查事实（@ `4a355b3` 逐处实读）：`attach_column_metadata` 值推导兜底（`pipeline.rs:2051-2076`，查询臂调用点 :726）；describe 链（`pipeline.rs:2019-2044` 声明 only、`database.rs:1064-1079` prepare 同源错误面文档 :1060-1063、`database.rs:1367-1374` describe、`PreparedDescription.columns: Option<Vec<ColumnMeta>>` :1292-1299、`plan_prepared` :1697 同 parse_stage/多语句拒绝）；双 OID 表同值（`pg_messages.rs:98-121` vs :340-350，modifier -1/format 0 一致）；调用者血统（`row_description` 产品调用仅 `pg_protocol.rs:320`；`row_description_from_meta` 仅 `pg_extended.rs:701`）；Simple 调用链（`connection.rs:81-86`、`handler.rs:14-31`、`server.rs:48`）。
- 沿用结论（注明来源）：T1 RED/GREEN、lib 540、network 批 9/14/11/6/3/5、clippy 0、fmt 0、T2 RED——Cycle 000 Act Response 验证表（2026-11-29 当次真实运行 @ 本代码状态）；变更前基线——Cycle 000 Starting point（ms59 最终 Act Response 沿用链）。

**Follow-up Decision**

创建 rework Cycle 而非当前 Cycle 修复：T2 的失败是执行依据本身失实（Targets 的封闭面断言 + 列源语义），Act 恢复当前 Cycle 无法在原 Task Definition 内实施——需要新的 Current-State Evidence（describe 链与列源混染事实）、新 repair item 执行依据（新 Targets/Preserve/Forbidden/Stop-when）与重新 Gate 2，符合 rework-required 判据（iteration-planning › Review 分类第二行）。T1 已闭合、不重做；Iteration Plan 与验收边界零变化（形态机制选择不属目标/范围/验收/验证方式变化——非 replan）。后继 Cycle：`iterations/000-initial/001-rework.md`（Status: ready，Gate 2 PASS，批准来源 goal 注入同授权链）。design D14 与 tasks.md T2 摘要已附本日形态修订注记（原文保留，Map 结构未动）；design.md 机制载体与实现的一致性在 change 收尾自检时以注记为准。

**Next Cycle**

`iterations/000-initial/001-rework.md`（rework，承载 T2-R1——ISS47 既有验收，T1 不重做）

**Next Iteration**

None（Iteration 000 未完成——待 Cycle 001 Review Result 达成最终结论后按 Map 决定）

