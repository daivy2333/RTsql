# Iteration 001 / Cycle 000: ISS45 Simple Query Bool 保真

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T10
- Inherited scope: 需求 R11 与场景 S20（`proposal.md` 2026-11-28 增补）；设计 D16（`design.md`）；change 级约束——可归因质量门（D14）、验证分级（D15）、测试串行（M19）、`proposal.md`「明确不做」全表（含 Simple/JSON 行为行的 ISS45 收窄）。
- Excluded scope: Extended Query 路径（`pg_extended.rs`）、JSON 协议通道（`JsonProtocol` 与 `Response`/`Request` 词表）、ISS45 之外的往返缺陷（Float 非整型截断、Decimal/Blob/Date 的 RowDescription OID 样本退化等）、serve 入口与停机（Iteration 002）、ISS45 Issue 文件本身的关闭（Recorder 职责，change 收尾后处理）。

**Objective**

BOOL 列经 PG Simple Query（'Q'）读回正确形态：DataRow 文本 `t`/`f`（NULL 仍 NULL）、RowDescription 样本值 Bool → OID 16 / size 1——ISS45 缺陷关闭；非 Bool 值的 Simple 响应字节逐字节不变（既有见证批全绿）；JSON 协议与 Extended Query 路径零变化。受影响回归集全绿。

**Investigation Facts**

- Starting point: 分支 `changes/ms59-network-service-session` @ `5957001`，工作树干净；产品代码与 `e060d16`（Iteration 000 最终 Act Response）逐字节相同（`git diff e060d16..5957001 -- src/ tests/` 为空，本增补已核实）。Linux x86_64（WSL2），cargo/rustc 1.99.1；构建一律 `-j 2`，测试一律 `-- --test-threads=1`（M19）。变更前验证结论沿用 Iteration 000 Act Response（2026-11-28 当次真实运行，同一产品代码，覆盖未变化）：lib+bins 540 passed / 0 failed / 1 ignored；network 批 `pg_extended_test`/`pg_messages_test`/`pg_protocol_test`/`pg_integration_test`/`connection_limit_test`/`network_protocol_test` = 6/14/11/6/3/5 全 0 failed；clippy all-targets 退出码 0（`pipeline.rs:301` 基线 1 条，`pg_protocol.rs`/`pg_extended_test.rs` 0 条）；fmt 基线 `pg_protocol.rs` 0、`pg_extended_test.rs` 0。
- Current-State Evidence:

**缺陷链（全部逐文件实读，行号对应 `5957001`）**

1. 引擎 BOOL 列 SELECT 产出 `Value::Bool`：`src/result.rs:82` `value_to_json` 有 `Value::Bool(b) => serde_json::Value::Bool(b)` 臂（:99 附近），且 `tests/sql_differential_test.rs:94` 的 `JsonVal::Bool(b) => NormVal::Num(...)` 归一化规则证明 JSON 通道返回 Bool 值——JSON `Bool` 只能来自引擎 `Value::Bool`，引擎产出已证实。
2. 第一跳正确：`to_response`（`src/network/protocol.rs:70`）把 `SqlOutcome::Rows` 逐值 `value_to_json`（:72–77）——Bool → JSON `true`，本跳无损。
3. 第二跳丢型：`PgProtocol::write_response`（`src/network/pg_protocol.rs:294`）的 QueryResult 臂把 JSON 值经 `json_to_value`（`src/network/pg_protocol.rs:232`）转回 `Value` 再渲染——RowDescription 列样本取 `rows[0]` 逐值转换（:307–317），DataRow 逐值转换（:319–323）。`json_to_value` 只识别 Number / String / Null，`_ => Value::Null` 回退臂（:244，注释点名 bool）把 JSON boolean 丢成 `Value::Null`。
4. 渲染结果：`pg_messages::data_row` 的 Null 臂 → 长度 -1（应得 Bool 臂 `t`/`f`）；`pg_messages::row_description` sample-value 的 Null 臂 → OID 0 / size 0（应得 Bool 臂 OID 16 / size 1）。
5. `json_to_value` 是 `PgProtocol` 私有 fn，全仓唯一消费者是 `write_response` 的上述两处——新增识别臂的影响面严格限于 Simple PG 路径。
6. Extended 路径隔离（design D12）：`pg_extended.rs` 用 `SqlOutcome::Rows` 的原生 `Value` 直出 `data_row`，不经 `value_to_json`/`json_to_value` 往返，Bool 已保真——本缺陷只在 Simple 路径。
7. 守护面核查（逐文件实读，2026-11-28）：S1 见证例 `simple_query_bytes_unchanged_and_terminate_closes_cleanly`（`tests/pg_extended_test.rs:213`）62 字节断言的查询是 `SELECT 1`（Int）；`pg_protocol_test` 行映射用例用 Number（`json!(1..4)`）；`pg_integration_test` 全部为错误分类与 startup；`pg_messages_test` 为 builder 字节。tests/ 全目录 grep 无任何 Bool Simple 字节断言——**修复不要求改写任何既有守护用例，S1 的 62 字节见证在修复后继续逐字节成立**（Bool 修复只改变含 JSON boolean 值的 Simple 响应）。

**Code and Critical Path**

修复点单臂单函数：`json_to_value`（`pg_protocol.rs:232–246`）新增 `serde_json::Value::Bool(b) => Value::Bool(b)` 识别臂（置于 `_` 回退臂之前），回退臂注释同步收窄。下游全部复用既有实现：`pg_messages::data_row` Bool 臂 → 文本 `t`/`f`；`pg_messages::row_description` sample-value Bool 臂 → OID 16 / size 1（Extended 路径已在用同表）。数据流：引擎 `Value::Bool` → `to_response`/`value_to_json`（JSON `true`，不动）→ `json_to_value`（新增臂）→ `Value::Bool` → 既有渲染。无状态、无并发、无错误路径变化。

**Task Definitions**

### T10: Simple Query Bool 经 JSON 往返保真（ISS45）

- Requirement/Scenario: R11 / S20
- Depends on: None
- Targets: `src/network/pg_protocol.rs::json_to_value`（新增 Bool 识别臂、回退臂注释收窄）；`tests/pg_extended_test.rs` 新增 `simple_query_bool_column_returns_t_f_over_tcp`（端口 15539，该段在文件头注释已声明）
- Current behavior: BOOL 列经 Simple Query 'Q'：DataRow 值一律 NULL（长度 -1），RowDescription 样本值 OID 0 / size 0（`json_to_value` `_` 回退臂丢型，ISS45）。
- Required behavior: `json_to_value` 识别 `serde_json::Value::Bool` → `Value::Bool`；DataRow 渲染 `t`/`f`、RowDescription 样本 OID 16 / size 1（复用 pg_messages 既有 Bool 臂）；NULL 输入仍 NULL（DataRow 长度 -1、样本 OID 0，不被修复成 `f`）；除 Bool 值渲染外 Simple 响应字节逐字节不变；JSON 协议与 Extended 路径零变化。
- Preserve: `json_to_value` 的 Number / String / Null 臂行为不变（含 Number 臂对非整型 Float 的现状截断——ISS45 外缺陷不动）；`Response`/`Request` 词表、`to_response`、`value_to_json`、`JsonProtocol` 不动；`pg_messages` 既有 builder 字节不动；`pg_extended.rs` 不动；SQLSTATE/错误路径、启动协商、库执行语义不动。
- Forbidden: `json_to_value` 之外的产品行为变更；ISS45 之外的往返缺陷修复（Float 截断、Decimal/Blob/Date 样本 OID 退化等）；Simple 路径任何非 Bool 值的字节变化；Extended Query 路径与 JSON 协议的任何改动。
- First test: `tests/pg_extended_test.rs::simple_query_bool_column_returns_t_f_over_tcp`（沿用文件既有 `start_test_server` / `spawn_server` / `simple_query` / `read_message` 助手）：建表 `b(id INT PRIMARY KEY, flag BOOL)` + INSERT (1, TRUE) / (2, FALSE) / (3, NULL)（Simple 通道）→ 对 id=1/2/3 各发 `Q` `SELECT flag FROM b WHERE id = N` → 断言 id=1 DataRow `t` + RowDescription 样本 OID 16 / size 1、id=2 `f` + OID 16、id=3 DataRow 长度 -1 + 样本 OID 0 → `X` 干净断开。命令 `cargo test -j 2 --test pg_extended_test -- --test-threads=1`：先写后跑，现状 RED（DataRow -1 ≠ 期望 `t`/`f`、OID 0 ≠ 16），既有 6 例通过。
- GREEN condition: 同命令 7 passed / 0 failed（基线 6 + 新增 1）；`cargo test -j 2 --lib --bins -- --test-threads=1` 540 passed / 0 failed / 1 ignored；network 批 6 目标全 0 failed（`pg_extended_test` 7）；clippy all-targets 退出码 0；`pg_protocol.rs` / `pg_extended_test.rs` fmt 0 差异。
- Verification: 见下方 Verification 表。
- Stop when: 修复需要改动 `json_to_value` 之外的产品代码（`Response` 词表、`value_to_json`、`pg_messages`）才能满足断言；引擎 BOOL 列 SELECT 不产出 `Value::Bool`（与 `sql_differential_test` 的 `JsonVal::Bool` 归一化矛盾——说明调查有误）；既有 network 测试批出现失败（说明存在未识别的 Bool 字节依赖，守护面核查有误）。

**Invariants**

- 非 Bool 值的 Simple 响应字节逐字节不变：S1 62 字节见证例（`SELECT 1`）与 `pg_protocol_test` / `pg_integration_test` / `pg_messages_test` 既有断言全部继续成立。
- NULL 语义不变：NULL 值 DataRow 仍长度 -1、RowDescription 样本仍 OID 0。
- JSON 协议通道与 `Response`/`Request` 词表零变化；Extended Query 路径零变化。
- SQLSTATE/错误路径、启动协商、库执行语义零变化；`json_to_value` 除新增 Bool 臂外其余臂行为不变。
- M13（异步执行原则）、M15（命名）、M19（测试串行）不变；不新增任何性能观察面；不引入身份证明机制或判定层。

**Acceptance**

1. S20：BOOL 列经 'Q' 读回 `t`/`f`/NULL，RowDescription 样本 Bool → OID 16 / size 1、NULL → OID 0。映射 R11、T10、`tests/pg_extended_test.rs::simple_query_bool_column_returns_t_f_over_tcp`。
2. 非 Bool Simple 字节不变：既有 network 批全绿（含 S1 62 字节逐字节断言）。映射 R11 边界、Invariants、`pg_integration_test` / `pg_protocol_test` / `pg_messages_test` / `pg_extended_test` 既有 6 例。
3. JSON 与 Extended 零变化：`network_protocol_test` 5 例、`connection_limit_test` 3 例全绿；`pg_extended.rs` 与 `JsonProtocol` 无 diff。映射 Invariants。
4. 质量门：clippy all-targets 退出码 0；所涉文件 fmt 不高于基线（`pg_protocol.rs` 0、`pg_extended_test.rs` 0）；无 TODO/FIXME/unimplemented 残留。映射 D14、Invariants。

**Verification**

全部命令串行执行，带 `-- --test-threads=1`；构建一律 `-j 2`。

| 目的 | 命令 | 通过条件 |
|---|---|---|
| T10 RED | `cargo test -j 2 --test pg_extended_test -- --test-threads=1`（新增用例后） | 新用例失败（现状 DataRow NULL / OID 0），既有 6 例通过 |
| T10 GREEN | 同命令 | 7 passed / 0 failed |
| 库单元批 | `cargo test -j 2 --lib --bins -- --test-threads=1` | 退出码 0，failed 0（基线 540 passed / 1 ignored） |
| network 批 | `cargo test -j 2 --test pg_extended_test --test pg_messages_test --test pg_protocol_test --test pg_integration_test --test connection_limit_test --test network_protocol_test -- --test-threads=1` | 退出码 0，各目标 failed 0（`pg_extended_test` 7、其余 14/11/6/3/5） |
| 调用点闭合 | `cargo clippy -j 2 --offline --locked --all-targets --message-format=short` | 退出码 0 |
| clippy/fmt 不新增 | 上一条输出接 `grep -E '^src/(network/|result)\.'`；`rustfmt --check --edition 2021 src/network/pg_protocol.rs tests/pg_extended_test.rs` | clippy 仅 `pipeline.rs:301` 基线 1 条；两文件 fmt 0 差异 |
| 残留检查 | `grep -rn 'TODO\|FIXME\|unimplemented' src/network tests/pg_extended_test.rs` | 无输出 |

**Gate 2 Readiness**

PASS（2026-11-28）。计划审查 11 项逐条通过（无 TBD；无未批准裁剪；tasks/design/Cycle 三者一致；Current-State Evidence 来自 `5957001` 逐文件实读与 Iteration 000 Act Response 的当次基线运行〔产品代码相同，只读 git 核对 `git diff e060d16..5957001 -- src/ tests/` 为空〕；T10 含完整执行依据；调用者〔`json_to_value` 私有、唯一消费点 `write_response`〕、影响范围〔仅 Simple 路径含 JSON boolean 值的响应〕与测试入口〔`pg_extended_test` 端口 15539〕已定位；无关范围未触碰；Iteration Plan 覆盖全部任务〔T10 → 001，T6–T9 → 002〕并通过平衡审计〔单一缺陷修复为一个内聚可验收结果〕；新 Act 只读公共规则与本 Cycle 即可建立先行测试〔缺陷链、行号、RED 形态、命令齐备〕；非实质未知项留在 Risks；验证直接证明目标行为、scenario 走真实 TCP，无身份证明机制与判定层）；RTM 无 Missing / 无 Simplified（R11 → T10 → `simple_query_bool_column_returns_t_f_over_tcp`）；设计闭合（D16：修复臂、行为变化边界、两个被替代方案）；Persisted Evidence 省略（none，Act Response 足以承载）。批准来源：autopilot goal 注入——用户追加指令「那个iss可以在当前change新开iter进行解决」（goal「那就继续计划实施ms59吧」同一会话）。SKIPPED：仓库级 `cargo fmt --check` 与 deny clippy（基点既红，D14 可归因质量门替代，授权来源同 Iteration 000 Gate 2）。无 BLOCKED。

**Risks and Notes**

- 相邻缺陷维持现状：`json_to_value` Number 臂把非整型 Float 截断为 Int（如 Float 1.5 → "1"）、Decimal/Blob/Date/Timestamp 经字符串往返后 RowDescription 样本 OID 退化为 25——均为 ISS45 登记范围之外的往返缺陷，本 Cycle 不触碰；已按公共规则作为 Issue 候选在计划交付中报告（只报告不登记，Recorder 职责），见 `design.md` D16 与 tasks.md T10 摘要。
- RowDescription 样本值语义（现状即如此，非本修复引入）：Simple 路径列类型 OID 由首行样本决定——单行查询时即该行的值；引擎列强类型，无混合类型行集，Bool 样本 OID 16 是修复后的正确形态。
- 留给 Act 的非实质选择：Bool 识别臂在 match 中的书写位置（`_` 之前即可）；TCP 测试断言的构造方式（复用文件内 frame / read_message 助手）；INSERT 语句的书写形态。
- 变更前验证沿用来源：Iteration 000 Act Response（2026-11-28 当次真实运行 @ `e060d16`，产品代码与本 Cycle 起点 `5957001` 相同，只读 git 核对）——lib 540/0/1、network 批 6/14/11/6/3/5、clippy all-targets exit 0、fmt 基线。T10 触碰的 `pg_protocol.rs` / `pg_extended_test.rs` 在该结论产生后未变化，沿用合法；GREEN 后按 Verification 表重跑受影响批。

## Act Response

- Status: reported

### 实际改动

T10 完成，Objective 与 Acceptance 1–4 逐项落地；Persisted Evidence 按计划省略（none）。

- `src/network/pg_protocol.rs`（T10）：`json_to_value` 在 `_` 回退臂之前新增 `serde_json::Value::Bool(b) => Value::Bool(*b)` 识别臂（行注释 `MS59 ISS45：Simple 路径 Bool 保真`）；`_` 回退臂注释由 `(bool, object, array)` 收窄为 `(object, array)`。Number / String / Null 三臂逐字节未动；函数其余部分与全部调用点（`write_response` 的 RowDescription 样本与 DataRow 两处）未动。
- `tests/pg_extended_test.rs`（T10）：新增 S20 验收 `simple_query_bool_column_returns_t_f_over_tcp`（端口 15539）——真实 TCP：3.0 握手 → Simple 通道建表 `b(id INT PRIMARY KEY, flag BOOL)` + INSERT (1, TRUE)/(2, FALSE)/(3, NULL) → 对 id=1/2/3 各发 `Q` `SELECT flag FROM b WHERE id = N` → 断言 id=1 DataRow `t` + RowDescription 样本 OID 16 / size 1、id=2 `f` + OID 16、id=3 DataRow 长度 -1 + 样本 OID 0 / size 0 → `X` 干净断开（EOF）。新增两个载荷解析助手 `first_field_oid_size` / `single_column_value`（按 PG 3.0 布局独立解析，不引用实现代码，沿 S1 62 字节见证例同风格）；文件头模块文档补 S20（ISS45）条目。既有 6 例零改写。

### 与计划的偏差

- 无实质偏差。计划留白项落地：TCP 断言构造方式（新增两个载荷解析助手，Risks 明确留给 Act）；INSERT 语句用 `VALUES` 形态（计划同样留白）。
- 执行细节（非实质）：新增测试初稿有超长行，`rustfmt --edition 2021 tests/pg_extended_test.rs` 就地格式化后复验（fmt 0 差异），GREEN 在格式化后代码上重跑确认（该文件格式化前本就 0 差异，rustfmt 只触及本次新增行）。

### 自检

- Gate 3（T10）：修复单臂单函数，全量 diff 仅 Targets 两文件；`Response`/`Request` 词表、`to_response`、`value_to_json`、`JsonProtocol`、`pg_messages`、`pg_extended.rs` 零触碰（diff 证实）；Number 臂对非整型 Float 的现状截断保持原样（ISS45 外缺陷不动，Forbidden 遵守）；NULL 语义有正向断言钉死（id=3：DataRow None + 样本 (0,0)），不会被修复成 `f`；非 Bool Simple 字节不变由 S1 62 字节见证例与 network 批全绿证明；先行测试 RED 形态与计划预测一致（id=1 RowDescription (0,0) ≠ (16,1)），测试只会在 Bool 识别存在时通过——GREEN 无法因错误原因成立。
- 无自检修复项，无遗留 Minor 问题；未发现 change 范围外的实质缺陷（Risks 中已由 Plan 交付报告的相邻往返缺陷维持现状，本 Cycle 无新发现）。
- 全量 diff 自检：`git diff` 显示 2 个文件——产品代码 1 行新增 + 1 行注释收窄，测试纯新增（约 100 行）+ 文件头 1 句文档；无计划外修改、无孤儿、无新增 TODO/FIXME/unimplemented、无身份证明机制或判定层（断言直接读真实 TCP 字节）。

### 验证

全部命令串行（`-j 2` / `--test-threads=1`），在分支 `changes/ms59-network-service-session` 本 worktree 真实运行；变更前基线沿用 Iteration 000 Act Response（2026-11-28 当次真实运行，产品代码相同、覆盖未变化，Plan Context 已注明沿用合法性）。

| 目的 | 结果 |
|---|---|
| T10 RED（新增用例后、修复前） | `cargo test -j 2 --test pg_extended_test -- --test-threads=1`：新用例 FAILED（`id=1 RowDescription left: (0, 0), right: (16, 1)`），既有 6 例通过——与计划 RED 形态一致 |
| T10 GREEN | 同命令：`7 passed; 0 failed`（格式化后复跑仍 7 passed，结论锚定最终代码状态） |
| 库单元批 | `cargo test -j 2 --lib --bins -- --test-threads=1`：`540 passed; 0 failed; 1 ignored`（与基线一致），退出码 0 |
| network 批 | `cargo test -j 2 --test pg_extended_test --test pg_messages_test --test pg_protocol_test --test pg_integration_test --test connection_limit_test --test network_protocol_test -- --test-threads=1`：7 / 14 / 11 / 6 / 3 / 5，六目标全 `0 failed`，退出码 0（S1 62 字节见证例继续逐字节成立） |
| clippy | `cargo clippy -j 2 --offline --locked --all-targets --message-format=short`：退出码 0；过滤 `^src/(network/|result)\.` 为 0 条（所涉文件 0 条，不高于基线）；`pipeline.rs:301` 基线 1 条保留 |
| fmt | `rustfmt --check --edition 2021 src/network/pg_protocol.rs tests/pg_extended_test.rs`：0 差异 |
| 残留 | `grep -rn 'TODO\|FIXME\|unimplemented' src/network tests/pg_extended_test.rs`：无输出 |

### Experience Candidates

None（无满足白名单的新候选；相邻往返缺陷候选已由 Plan 交付报告，非本 Act 新发现）。

## Plan Review

- Review Result: accepted

**Findings**

复审对象：Cycle diff `b015b71..4cefba7`（3 文件：`src/network/pg_protocol.rs` +2/-1、`tests/pg_extended_test.rs` +99/-1、本 Cycle 文件 Act Response 区块 +37/-1），全部独立阅读，产品代码与测试逐行核对，不以 Act 自检代替独立检查。

- 修复面（核实通过）：`json_to_value`（`src/network/pg_protocol.rs:232–247`）新增 Bool 识别臂 `serde_json::Value::Bool(b) => Value::Bool(*b)`（:243，行注释 `MS59 ISS45：Simple 路径 Bool 保真`）位于 `_` 回退臂（:245）之前；Number（:234–241，含非整型 Float 截断现状 :239）/ String（:242）/ Null（:244）三臂逐字节未动；回退臂注释按计划由 `(bool, object, array)` 收窄为 `(object, array)`。全部调用点（`write_response` 的 RowDescription 样本 :314 与 DataRow :321）不在 diff 中，未变。Plan Risks 报告的两个范围外候选——Number 臂 Float 截断、Decimal/Blob/Date/Timestamp 样本 OID 退化——未被触碰，无借机修复。偏差分类：无 Plan 遗漏、Plan 错误、Act 偏离、现状变化或新证据；Act 报告的两项留白落地（助手构造、INSERT `VALUES` 形态）与 rustfmt 执行细节均为计划明留的非实质选择，测试侧格式化、实现零变化。
- R11 行为语义（独立读代码核实）：下游全部复用既有 `pg_messages` Bool 臂——`data_row` Bool → 文本 `t`/`f`、长度 1（`src/network/pg_messages.rs:170–175`），Null → 长度 -1（:192–195）；`row_description` 样本 Bool → OID 16 / size 1（:102/:116），Null → OID 0 / size 0（:103/:117）。S1 62 字节见证例 `simple_query_bytes_unchanged_and_terminate_closes_cleanly`（`tests/pg_extended_test.rs:214`，查询 `SELECT 1` 为 Int）不在 diff 中，逐字节断言继续成立。`pg_extended.rs`、`protocol.rs`（`to_response`）、`result.rs`（`value_to_json`）、`JsonProtocol` 均不在 diff——JSON 协议通道与 Extended Query 路径零变化。NULL 语义由 id=3 正向断言钉死（DataRow None + 样本 (0,0)），不会被修复成 `f`。
- S20 先行测试真实性（独立核实 wire 形态）：`simple_query_bool_column_returns_t_f_over_tcp`（`tests/pg_extended_test.rs:518`）用端口 15539（文件头注释 :17 声明端口段 15533–15539，全仓 grep 无其他 15539 使用）；复用既有 `start_test_server`（:18）/ `spawn_server`（:26）/ `handshake`（:165）/ `simple_query`（:174，读到 ReadyForQuery，返回含 'T'/'D'/'C'/'Z'）/ `TERMINATE_MESSAGE`（:135）助手。两个新助手 `first_field_oid_size`/`single_column_value` 按 PG 3.0 布局独立解析，与 `pg_messages` builder 布局逐字段核对一致（RowDescription：字段名 cstr → table OID 4 → col attr 2 → type OID 4 → type size 2；DataRow：count 2 → len 4 → 文本字节），不引用实现代码。断言内容与 Plan Context S20 的 RED 依据一致：修复前 `_` 回退臂把 JSON boolean 丢成 Null，机械产生样本 (0,0) 与 DataRow -1，首个失败断言即 id=1 RowDescription (0,0) ≠ (16,1)——与 Act 报告的 RED 形态吻合；测试在 Bool 识别缺失时不可能通过，GREEN 无法因错误原因成立。断言三行形态（id=1 `t`+(16,1)、id=2 `f`+(16,1)、id=3 None+(0,0)）与 S20 场景、Acceptance 1 逐项对应。
- 范围闭合（核实通过）：`git diff --name-only b015b71..4cefba7` 恰为 3 文件；Cycle 文件 diff 全部落在 Act Response 区块，Plan Context 与 Plan Review 区块未动；Iteration Map、proposal/design 正文、其他测试文件零触碰；既有 6 例零改写（测试 diff 为文档行 1 处修订 + 纯新增）。
- 表面检查（Gate 3 面）：无死代码、无新增 TODO/FIXME/unimplemented、无身份证明机制或判定层（断言直接读真实 TCP 字节）；助手命名与文件内既有风格一致。
- 未发现新的 change 范围外实质缺陷。Plan 交付时已报告的两个相邻往返缺陷候选（`json_to_value` Number 臂非整型 Float 截断；Decimal/Blob/Date/Timestamp 经字符串往返后 RowDescription 样本 OID 退化）维持只报告不登记状态，本 Cycle 无新证据，状态无变化。

**Evidence**

- 独立检查：diff `b015b71..4cefba7` 三文件全读；`json_to_value` 全函数与两处调用点、`pg_messages::row_description`/`data_row` 的 Bool/Null 臂、新测试全函数与五个助手、文件头端口声明逐行实读；端口 15539 全仓 grep 无冲突；只读 git 核对 HEAD = `4cefba7`、工作树干净（`git status --short` 无输出）。
- 沿用 Act 验证（2026-11-28 当次真实运行于本分支同一代码状态 `4cefba7`，覆盖未变化）：T10 RED（新用例失败 `id=1 RowDescription left: (0, 0), right: (16, 1)`，既有 6 例通过）、GREEN `pg_extended_test` 7 passed / 0 failed、lib+bins 540 passed / 0 failed / 1 ignored、network 批 7/14/11/6/3/5 六目标全 0 failed（S1 62 字节见证例继续成立）、clippy all-targets 退出码 0（所涉文件 0 条，`pipeline.rs:301` 基线 1 条保留）、`pg_protocol.rs`/`pg_extended_test.rs` rustfmt 0 差异、TODO/FIXME/unimplemented grep 无输出。
- 本 Review 未重跑测试套件：无结论与代码、diff 或其他证据矛盾，被覆盖代码在结论产生后未变化（HEAD = `4cefba7`，只读 git 核对），无公共规则 › 验证 列出的重跑情形。

**Follow-up Decision**

无。T10 按 Task Definition 完成，Acceptance 1–4（S20 行为语义、非 Bool Simple 字节不变、JSON/Extended 零变化、质量门）全部满足，无遗留 Acceptance gap，无需当前 Cycle 修复，无需 rework/replan。范围外实质缺陷候选维持 Plan 交付时的报告状态（见 Findings 末条），登记由 Recorder 按用户指令处理。

**Iteration 001 完成判断**

Iteration 001 既有 Acceptance 全部满足，Review Result 为 `accepted`，Iteration 001 完成。

**Next Cycle**

None

**Next Iteration**

`### Iteration 002: serve 入口、优雅停机与文档`（change `tasks.md` Iteration Map 既有，T6–T9）。按派发指令本 Review 不展开该目录与 Cycle 文件，不收尾 change，不更新 milestones/tasks/SNAPSHOT；展开与收尾属后继授权范围。
