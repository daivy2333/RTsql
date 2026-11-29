# 任务与 Iteration Plan

- 状态：已闭合，Gate 2 已通过（2026-11-29 初次规划，autopilot goal 注入授权）。
- 需求与场景：`proposal.md`。设计：`design.md`。
- 当前展开的 Iteration：005（ISS49 修复增补轮，`iterations/005-iss49-fix/000-initial.md`，ready，2026-11-29 追加展开——autopilot goal 注入授权 + M23 常设规则，见该 Cycle「Gate 2 Readiness」；Map 纯追加，000–004 不动；**本 change 收尾以全部 Iteration accepted 为条件，Map 完成以 005 accepted 为准**）。000 已完成（T1 + T2-R1 双 Cycle accepted，`Review Result: accepted` 见 `iterations/000-initial/001-rework.md`）；001 已完成（Cycle 000 accepted，`Review Result: accepted` 见 `iterations/001-wal-foundation/000-initial.md` Plan Review）；002 已完成（T14 accepted，`Review Result: accepted` 见 `iterations/002-iss48-fix/000-initial.md` Plan Review）；003 已完成（T8–T10 accepted，`Review Result: accepted` 见 `iterations/003-multi-file-tx/000-initial.md` Plan Review——ISS48 修复后首个全量全绿基线 2756/0/3 在档）；004 已完成（T11–T13 accepted，`Review Result: accepted` 见 `iterations/004-caller-operations/000-initial.md` Plan Review——s7_sigterm 偶发失败裁定为基点既有不稳定测试、非本轮 Acceptance gap，修复由 005 承载）。
- Split signal 处置（MS60 条目「提交协议需要先改预写日志格式时，先拆出基础阶段」已触发——前置分析 WAL 节结论）：Iteration Map 以 WAL 基础阶段（001）先于表露阶段（003、004）；跨文件提交与调用方操作用同一组崩溃、取消测试判断（S13 与 S2 共用注入机制），I099 不拆后续里程碑；替换内建操作无点名项，交付面为空（proposal A8，Split signal「增加操作先交付」）。

## 任务清单

| ID | 可验证结果 | 需求 / 场景 | 依赖 | Iteration |
|---|---|---|---|---|
| T1 | Simple Query 非整型 Float 经 JSON 往返保真（ISS46） | R10 / S18 | None | 000 |
| T2 | Simple RowDescription 列类型 OID 从声明列类型取得（ISS47） | R11 / S19 | None | 000 |
| T3 | WAL 组记录类型与 reader 白名单 | R4 / S2 | None | 001 |
| T4 | 恢复决议判定（准备未决 → 决议查询 → 补提交/中性化/显式失败） | R4 / S2、S3、S4 | T3 | 001 |
| T5 | 检查等待通道（write_batch 失败上抛，协议专用） | R6 / S9、S10 | None | 001 |
| T6 | checkpoint 组门控 | R5 / S8 | T3 | 001 |
| T7 | 协调者骨架与协议级崩溃/取消矩阵 | R1、R2 / S1–S5、S17 | T3、T4、T5、T6 | 001 |
| T8 | 显式事务附加库写入解除与参与事务（读己之写） | R3 / S1、S6 | T7 | 003 |
| T9 | COMMIT/ROLLBACK 组接线与会话收口、回收扩展 | R3、R9 / S1、S6、S7 | T8 | 003 |
| T10 | 语句级端到端崩溃/取消矩阵 | R1、R2、R12 / S2、S5、S10、S11 | T9 | 003 |
| T11 | 操作注册表与有效期边界 | R7 / S12 | T7 | 004 |
| T12 | CALL 语句面与操作执行桥 | R7 / S12、S15 | T11 | 004 |
| T13 | 操作并入提交与拒绝面、崩溃/取消 | R7、R9 / S13、S14、S15 | T12 | 004 |
| T14 | param_binding_test `$N` 断言与 MS59 交付意图同步（ISS48） | R14 / S20 | None | 002 |
| T15 | s7_sigterm 夹具退出刺激确定性化——SIGTERM 路径 10 连跑稳定（ISS49） | R15 / S21 | None | 005 |

每个任务的完整 Task Definition 写在所属 Iteration 的 Cycle 里。下表是全部任务的执行依据摘要；后续 Iteration 展开时，Plan 以当时的代码补齐细节。

## 任务执行依据摘要

### T1 Simple Query 非整型 Float 经 JSON 往返保真（ISS46）

- Targets：`src/network/pg_protocol.rs::json_to_value` Number 臂（:234-241，截断点 :239）；`tests/pg_extended_test.rs` 新增 S18 用例（端口段顺延，文件头注释同步）。
- Current：`as_i64` 未中即 `Value::Int(n.as_f64().unwrap_or(0.0) as i64)`——Float 1.5 → "1"，静默截断（ISS46）。
- Required：非整型 Number → `Value::Float(n.as_f64())`；DataRow `1.5`/`-0.25`、RowDescription 样本 701/8；NULL 仍 NULL；非 Float 的 Simple 响应字节不变；非有限 Float 沿 `value_to_json` 现状（JSON Null → DataRow NULL，不变性）。
- 边界保持：String/Bool/Null 臂与 `_` 回退臂不动（Bool 臂为 ms59 ISS45 修复成果）；JSON 协议与 Extended 路径不动。

### T2 Simple RowDescription 列类型 OID 从声明列类型取得（ISS47）

- Targets：`src/network/protocol.rs::Response::QueryResult`（增 `#[serde(skip)] columns: Vec<ColumnMeta>`）与 `to_response`（穿线 `SqlOutcome::Rows` 既有 `columns`）；`src/network/pg_protocol.rs::write_response` RowDescription 装配（:307-317 区域）；`tests/pg_extended_test.rs` 新增 S19 用例；ms59 ISS45 用例 id=3 RowDescription 断言 (0,0) → (16,1) 同根更新。
- **形态修订（2026-11-29，Cycle 000 Plan Review 裁定，Cycle 001 rework 实施）**：机制载体修订为 describe 链会话侧信道——`src/network/handler.rs` 新增 PG 执行方法（执行入口 `execute_sql` 不变，声明列经 `Database::prepare` + `PreparedStatement::describe` 独立取得，失败降级 None → 样本臂）；`src/network/connection.rs` 'Q' 臂接线；`src/network/pg_protocol.rs` 固有渲染方法逐列切换；`Response`/`SqlOutcome`/pipeline/database/pg_extended 零变化。理由与被替代方案见 `iterations/000-initial/001-rework.md` Background 与 Cycle 000 Plan Review（原载体 198 errors/86 文件穷尽面 + `SqlOutcome.columns` 值推导混染）。上行 Targets 中 `protocol.rs` 两点不再触及；Required/边界保持各行继续有效（其中「`column_type: Some` 的列」自本注记起指 describe 链声明类型，非 `SqlOutcome.columns` 字段值）。
- Current：Simple RowDescription 由首行样本 `json_to_value` 推导——Decimal/Blob/Date/Timestamp 经字符串往返后 OID 25（ISS47）；声明类型可得而首行 NULL 时 OID 0。
- Required：`column_type: Some` 的列 OID/size 取元数据表（与 `row_description_from_meta` 同表，已核实同值）；`None` 或列数不齐 → 样本臂回退（字节不变）；列名维持 `col{i}`；DataRow 字节不变；JSON 协议线零变化（serde skip）。
- 边界保持：Extended 路径（`row_description_from_meta` 消费者）不动；`SqlOutcome`/`ColumnMeta` 结构不动；类型不可得槽（聚合/表达式/派生列——`plan_type_slots` Unknown 槽）维持样本现状。

### T3 WAL 组记录类型与 reader 白名单

- Targets：`src/wal/record.rs`（`GroupPrepare = 0x0B`、`GroupDecision = 0x0C`：枚举、`WalRecord` 变体、serialize/deserialize_data、`record_type`/`tx_id`/Display；载荷见 design D7）；`src/wal/reader.rs`（类型域注释同步；帧嗅探以 CRC 为判据已兼容）。
- Current：类型表 0x01–0x0A；`0x0B+` → `InvalidRecordType`。
- Required：新类型 roundtrip 编解码正确（含加密密封帧路径）；既有 0x01–0x0A 编码与语义零改动（字节级见证：既有 record 单元测试不改一行）。
- 边界保持：`ColumnNarrowing` 编码零改动；恢复对未知类型仍显式失败（版本门槛语义不变）。

### T4 恢复决议判定

- Targets：`src/wal/recovery.rs` 分类循环与未决分支（design D8）；`WalError` 新变体（决议不可得点名组）；测试于 `src/wal/recovery.rs` `#[cfg(test)]` 与新集成测试文件。
- Current：分类循环 `GroupPrepare/GroupDecision` 落 `_ => {}` 被忽略；未提交一律中性化。
- Required：D8 全分支——prepared 映射登记、决议 commit → 并入 committed（走 redo/索引重建/tail 写回）、abort/无决议 → 中性化、主库 WAL 不可读/无记录 → 显式错误；无准备记录的事务行为逐字节不变；决议查询直读主库 WAL 文件（不打开主库 Database）；加密库用打开密钥解封。
- 边界保持：`redo_from` 门控、`redo_count > 0` 索引去信任、`mark_uncommitted_aborted` 既有语义不变。

### T5 检查等待通道

- Targets：`src/wal/buffer.rs`（`CommitWaiter` 结果槽、`flush_locked` 结果回写、新检查等待方法）；单元测试（write_batch 失败注入——`WalWriter` 失败面或 IoFailPoint 同型机制）。
- Current：`append_commit_and_wait` 无论成败唤醒后返回 Ok；`flush_locked` 失败丢弃整批仅留日志注释（:399-401）。
- Required：检查通道等待者按本次 `write_batch` 实际结果得 `Ok`/`Err`；既有 `append_commit_and_wait` 与普通等待者行为逐字节不变（含失败仍 Ok）；混合批失败时普通等待者 Ok、检查等待者 Err（design D9/D15 第三条）。
- 边界保持：诊断等待记账（Lock/Queue/Io/Schedule）语义不变；Group Commit 合并行为不变。

### T6 checkpoint 组门控

- Targets：per-db 未决组集合（协议原语模块维护，`src/database.rs` 或新模块挂接）；`src/database.rs::checkpoint_under_session_gate`（:1178-1207）门控检查；`src/wal/checkpoint.rs` 不动（位点格式不变——D4）。
- Current：checkpoint 无组概念；九步重写截断位点前记录。
- Required：未决组集合非空 → 跳过截断（准备/决议记录物理保留，S8 判据）；集合空 → 既有行为逐字节不变；自动水位 checkpoint（`maybe_auto_checkpoint`）同门控。
- 边界保持：零工作守卫三条件、`ResumeOnDrop`、回收先于 checkpoint 的既有顺序不变。

### T7 协调者骨架与协议级崩溃/取消矩阵

- Targets：`src/transaction/` 新模块（组注册表、`prepare`/`decide`/`commit_group`/`unwind` 原语、per-db 未决集合维护）；受控暂停点测试支撑两枚（design D11，`ddl_commit_window.rs` 先例）；新集成测试文件（两真实文件协议级矩阵）。
- Current：无组概念。
- Required：原语语句无关（入参 `Arc<Database>` + 事务 id，design D11）；S1–S5 协议级形态全绿——两文件正常组提交、四崩溃窗矩阵、参与者单独重开决议查询、主库不可读显式失败、取消两态（决议前 unwind 全体回滚 / 决议后完成）；`spawn_blocking` 写单元整体性由既有 `index_write_atomicity_test` 沿用（S17）。
- 边界保持：单文件事务（无注册参与者）不建组、不写组记录——既有提交路径逐字节不变（R12 协议级见证）。

### T8 显式事务附加库写入解除与参与事务

- Targets：`src/pipeline.rs::attached_write_in_tx_rejection`（:801-821）与 `execute_stage_in_tx_routed`（:1315 起）——拒绝臂解除、参与事务开启与复用、执行器按目标库事务运行；附加读臂可见性（参与事务 id / 无 tx，禁用主库 tx id——design D10）；`tests/cross_db_dml_test.rs` 既有拒绝用例按 R3 新语义重写 + 新增 S6 用例。
- Current：显式事务内附加写 0A000 拒绝（先于执行器构造）；附加读臂无事务上下文。
- Required：写目标命中附加路由 → 该文件参与事务（每逻辑事务每文件一个，跨语句存活）内执行；读己之写；tx-id 不跨库误用；附加 DDL/CTAS 拒绝不变；主库目标语句行为不变。
- 边界保持：只读拒绝面优先级不变；语句级失败语义（S1 失败边界）不变。

### T9 COMMIT/ROLLBACK 组接线与会话收口、回收扩展

- Targets：COMMIT 面——`TransactionSession::commit` / `Database::commit` 组检测与两阶段接线（调 T7 原语）；ROLLBACK 与 CLI 退出路径（`src/cli/mod.rs::finish`/`close_attached_databases` :1114-1129、`src/cli/session.rs` 收尾回滚）参与文件联动；auto-commit CALL 前置的守卫多文件登记面（与 T13 共用，本任务交付机制）。
- Current：COMMIT/ROLLBACK 仅主库单文件；CLI 收尾回滚仅主库。
- Required：S1/S6/S7 全绿——组两阶段提交、全员回滚、CLI 三退出路径联动覆盖参与者、组解决先于各文件 close。
- 边界保持：单库事务的 COMMIT/ROLLBACK/收尾行为与字节不变；close 失败点名形态不变。

### T10 语句级端到端崩溃/取消矩阵

- Targets：新集成测试（lib 管线真实文件 + CLI spawn 形态）。
- Current：无（T7 为协议级）。
- Required：S2 四窗在语句层复验（BEGIN + 两文件写入 + 各暂停点 + 句柄丢弃 + 重开）；S5 决议前后取消；S10 决议后参与者刷盘失败自愈；S11 单文件不变性回归面全绿（含「写盘失败仍 Ok」见证）。
- 边界保持：暂停点仅测试装载；不建判定层（断言直读文件/查询结果）。

### T11 操作注册表与有效期边界

- Targets：`src/database.rs`（注册表字段与 `register_operation` 形态 lib API；CALL 检查消费点留 T12）；单元测试。
- Current：无注册面（标量函数 `REGISTRY` 编译期常量，`src/executor/function.rs:21`——不动）。
- Required：注册/重复名处理/arity；有效期 per-open（close 后重开为空）；不写目录、无伴生文件。
- 边界保持：`function.rs` REGISTRY 与标量函数面零变化（设计 D13：操作是语句面不是函数面）。

### T12 CALL 语句面与操作执行桥

- Targets：parser/planner CALL 臂（解析、实参形态检查、计划期名字/arity 检查 42883）；执行臂与操作上下文（快照读行、引擎写路径写行；async 让出）；单元与集成测试（S12、S15）。
- Current：CALL 非法语句（解析拒绝）。
- Required：`CALL name(字面量|占位符…)` 全链；实参列引用/子查询点名拒绝；空注册表/未注册名 42883；操作内写入经引擎约束门（UNIQUE/NOT NULL/类型门照常上抛）；await 让出可取消。
- 边界保持：视图/触发器/CHECK 不产生 CALL（机制性满足 Non-goal）；标量函数词表不变。

### T13 操作并入提交与拒绝面、崩溃/取消

- Targets：CALL 执行臂与事务面接线（显式事务并入参与事务、auto-commit 跨文件建组/单文件既有路径）；auto-commit CALL 多文件守卫登记（T9 机制消费点）；网络 serve 路径拒绝面；测试（S13、S14、S15 serve 段）。
- Current：无。
- Required：S13（显式事务内 CALL 全有全无 + 取消联动）、S14（auto-commit CALL 组提交 + 放弃回收 + 单文件写入走既有路径）、S15 serve 拒绝面全绿。
- 边界保持：非 CALL 语句零变化；网络 Simple/Extended 面零变化（CALL 在 serve 被拒绝属新面，协议字节对既有语句不变）。

### T14 param_binding_test `$N` 断言与 MS59 交付意图同步（ISS48）

- Targets：`tests/param_binding_test.rs::t5_numbered_placeholder_form_is_rejected_by_name`（:117–132，`$1` 半段 :127–131 断言同步、`?1` 半段 :120–124 保留）与文件头见证面注释（:6）。
- Current：`$1` 半段 `expect_err("must reject $1")`（:128）实际收到 `Ok(1)`——确定性失败（B9 退出 101；ISS48 登记在册，根因 Confirmed）。
- Required：仅测试期望同步——`?1` 拒绝断言保留；`$1` 改为断言接受与显式索引语义（count 1、改写 `__param_0`，MS59 design D3）；文件头注释不再声称 `$N` 点名拒绝。产品代码零改动。
- 边界保持：`?N`/命名/DDL/混用拒绝面与 MS59 `$N` 语义不回退（`src/parser/**` 零触碰）；文件内其余 27 例不动。

### T15 s7_sigterm 夹具退出刺激确定性化（ISS49）

- Targets：`tests/group_tx_session_test.rs::s7_sigterm_rolls_back_participants`（:560–597——`kill` 后立即 `drop(stdin)` 的并发 EOF 刺激 :573–574 是裁定根因位）；夹具助手按需（`wait_cli` :138–173、`wait_until_lock_held` :177–192——只读参照或最小调整）。产品代码零改动为期望形态（design D17 根因裁定：产品信号安装窗口候选被证据排除——`src/cli/mod.rs:834-836` 先于打开注册，`src/cli/session.rs` 三处 select `biased` 信号分支在前；EOF mpsc waker 与 SIGTERM 自管道通知路径的不对称无法从产品侧锚定）。
- Current：`kill()` 后立即 `drop(stdin)`——SIGTERM 与 EOF 两个退出刺激同时在途、无顺序锚点；EOF waker 先被处理时子进程走 EOF 收尾（exit 0 + `uncommitted transaction was rolled back at exit`）而非信号路径（143），断言偶发失败。基点 `8fc9fed` 3 跑 2 败在档（ISS49，根因裁定见 design D17）。
- Required：stdin 写端保持打开跨 `kill()` 与 `wait_cli`（子进程退出观察后再处置）——SIGTERM 成为唯一退出触发；断言面不变（exit 143 + 重开两文件无未提交写）；GREEN 判据 = 修复后连续 10 次运行全绿（不稳定验证的计划判定方式条款），任何一次失败即 RED 回炉。
- 边界保持：MS58 信号合同零回退（SIGTERM→143 / SIGINT→130 映射 `src/cli/mod.rs:92`、信号退出路径回滚联动）；同文件其余 7 例与夹具其余部分不动；产品代码 `src/**` 零触碰（Act 若取得推翻 D17 裁定的产品面证据，按 Task Definition Stop when 返回 Plan，不得自行改产品）；不以 sleep 加大窗口或任何时序掩盖处置。

## Iteration Plan

### Iteration 000: ISS46/ISS47 网络域修复（增补轮）

- Tasks: T1, T2
- Depends on: None
- Stable result: Simple Query 路径 Float 保真（ISS46 关闭）与 RowDescription 声明类型 OID（ISS47 关闭，含 NULL 首行同根修正与 ISS45 用例断言更新）；JSON 协议与 Extended 路径零变化；非目标值 Simple 响应字节不变。
- Verification boundary: 默认档受影响回归集。`cargo test -j 2 --lib --bins -- --test-threads=1`；network 批（`pg_extended_test`、`pg_messages_test`、`pg_protocol_test`、`pg_integration_test`、`connection_limit_test`、`network_protocol_test`）；clippy all-targets 退出码 0 与所涉文件 fmt 不高于基线（可归因质量门）。不跑全量套件：修复限于 Simple 响应装配的识别臂与元数据来源，不改存储格式、锁原语与公共执行面（ms59 Iteration 001 D15 同型理由）。
- Diagnostic boundary: 失败时只查 `pg_protocol.rs::json_to_value`/`write_response` RowDescription 装配、`protocol.rs::to_response`/`Response`、新用例的期望字节构造。
- Non-goals: 协议域全部（001、003、004）；真实列名替换 `col{i}` 合成名；DataRow 值渲染变化。
- 排轮理由（goal 指令要求记录）：与协议域零耦合（网络响应装配 vs 存储协议）、最小风险先行交付用户可见缺陷修复、ms59 Iteration 001 同域先例可沿用；若后置，协议域任一轮阻塞都会拖延两个已登记 Issue 的关闭。

### Iteration 001: WAL 组记录、恢复判定与协调者骨架（基础阶段）

- Tasks: T3, T4, T5, T6, T7
- Depends on: None（与 000 互不依赖；Map 序在其后）
- Stable result: 两阶段协议的持久化与判定面可用——新 WAL 类型编解码、恢复决议判定（补提交/中性化/显式失败）、检查等待通道、checkpoint 组门控、语句无关协调者原语；两真实文件的协议级崩溃矩阵与取消两态全绿（S1–S5 协议级形态）；单文件行为不变（R12 协议级见证）。Split signal 第一问（WAL 格式先行）在本轮交付后闭合。
- Verification boundary: **分批全量套件（M19 配方，`.agents/runbooks/m19-batched-full-regression.md`）**。理由：WAL 记录格式是跨模块公共数据格式面，恢复分类与 checkpoint 门控被全部写面共享（公共规则 › 验证 全量预算情形一）。批内 `--test-threads=1`、`-j 2`；全量结论 = 各批 0 failed 并保留计数；另跑可归因质量门（clippy all-targets、所涉文件 fmt）。
- Diagnostic boundary: 失败时只查 `wal/record.rs` 编解码、`wal/recovery.rs` 分类与决议分支、`wal/buffer.rs` 等待通道、`database.rs` 门控点、事务组模块原语、暂停夹具与矩阵测试的两文件夹具。
- Non-goals: 语句层接线（0A000 解除、COMMIT/ROLLBACK 组面——003）；调用方操作（004）；位点格式变更；性能优化。

### Iteration 002: ISS48 测试断言同步修复（增补轮）

- Tasks: T14
- Depends on: None
- Stable result: `tests/param_binding_test.rs` 全绿（28 例）——`$1` 断言与 MS59 交付意图一致（接受 + `__param_0` 显式索引），`?1` 拒绝断言保留；全量分批的 `param_binding_test` 所在批（原 B9）恢复可达「failed 0」。ISS48 关闭。
- Verification boundary: 默认档受影响回归集。`cargo test -j 2 --test param_binding_test -- --test-threads=1` 全绿；`cargo test -j 2 --lib -- -- --test-threads=1` 模块单元零回退（placeholder 相关单元在 lib 批内）；clippy all-targets 退出码 0 与触及文件 fmt 0 差异（可归因质量门，同 000 先例）。不跑全量套件：纯测试期望同步、单文件、产品代码零改动，无格式/原语/公共面触碰；全量绿由下一轮 003 的全量分批自然见证（排轮理由：003 验证含全量分批，过期断言必须先修复——置于 003 之前）。
- Diagnostic boundary: 失败时只查 `tests/param_binding_test.rs` 同步断言与 MS59 交付语义的对照（`src/parser/placeholder.rs` 只读参照）。
- Non-goals: 产品代码任何改动（含 `src/parser/**`）；占位符方言其他面（`?N`/命名/DDL/混用拒绝面）；测试组织重排（超出 t5 与文件头注释）。

### Iteration 003: 显式多文件事务与取消联动（表露阶段一）

- Tasks: T8, T9, T10
- Depends on: Iteration 001（原语、记录面、门控）
- Stable result: 显式事务跨文件写入全链可用——附加目标写参与事务、读己之写、COMMIT 两阶段、ROLLBACK/退出全员回滚、auto-commit 守卫多文件登记机制；语句级崩溃四窗、取消两态、刷盘失败自愈端到端全绿；单文件可观察行为不变（S11）。
- Verification boundary: **分批全量套件（M19）**。理由：事务生命周期原语与恢复判定变化被全部写面与恢复面共享（公共规则 › 验证 全量预算情形一：并发与生命周期原语）；`cross_db_dml_test` 既有拒绝用例按 R3 重写属验收行为变更，需全量面核对无隐藏依赖。
- Diagnostic boundary: 失败时只查 `pipeline.rs` in-tx 臂与读臂 tx 语义、事务组模块接线、`cli/mod.rs` 收口顺序、`session.rs` 事务分派、T10 测试夹具。
- Non-goals: CALL 与操作注册（004）；附加 DDL/CTAS 解除；统一跨文件快照。

### Iteration 004: 调用方操作（表露阶段二，I099）

- Tasks: T11, T12, T13
- Depends on: Iteration 003（参与事务与组提交接线）
- Stable result: 调用方可注册具名异步操作并经 `CALL` 调用：等待点让出、写入并入当前事务（显式事务 / auto-commit 组提交 / 单文件既有路径）、有效期 per-open、拒绝面（未注册 42883、实参形态、serve 路径）齐备；视图/触发器/CHECK 不调用（机制性）。MS60 全范围完成；替换内建交付面为空（proposal A8）。
- Verification boundary: 默认档受影响回归集（广批次）：`cargo test -j 2 --lib --bins -- --test-threads=1`；parser/planner 相关批、`cross_db_dml_test`/`cross_db_query_test` 批、`statement_cancellation_test` 批、cli 会话批、network 批、新操作测试批；clippy all-targets 与所涉文件 fmt 门。不跑全量套件：CALL 为纯增量语句臂，既有解析/计划分派臂零改动，格式与生命周期原语未再触碰（001/003 已全量验证）；若 Review 发现共享面回归，按 replan 升级档位并记录理由。
- Diagnostic boundary: 失败时只查 CALL 解析/计划臂、操作上下文与写路径复用点、注册表生命周期、T13 接线与测试夹具。
- Non-goals: 替换内建分发（无点名项）；操作工具集扩展 API（过滤/连接/约束校验）；目录持久化操作。

### Iteration 005: ISS49 测试稳定性修复（增补轮）

- Tasks: T15
- Depends on: None（修复对象为既有测试夹具；与协议域零耦合。置于 004 之后是发现顺序——缺陷由 004 验证批暴露，ISS49 登记 `master` @ `7d5833b`）
- Stable result: `group_tx_session_test` 全文件稳定全绿——s7 SIGTERM 路径确定性 exit 143（stdin 跨 kill/wait_cli 保持打开，信号为唯一退出触发），10 连跑判定通过；CLI/session 信号面产品零改动，MS58 143/130 合同零回退。ISS49 关闭。
- Verification boundary: 默认档受影响回归集。s7 稳定性判定：`cargo test -j 2 --test group_tx_session_test s7_sigterm -- --test-threads=1` 连续 10 次（计划判定方式条款——不稳定验证的固定重复次数判定，任何一次失败即 RED）；全文件 `cargo test -j 2 --test group_tx_session_test --test cli_session_test -- --test-threads=1` 全绿；`cargo test -j 2 --lib -- -- --test-threads=1` 零回退；触及文件 clippy all-targets 退出码 0 与 fmt 0 差异、残留 grep。不跑全量套件：纯测试夹具确定性修复、产品代码零改动（D17 期望形态），无格式/原语/公共面触碰——ISS48 轮（002）同型理由；全量绿由 003 基线 2756/0/3 与 004 广批次在档结论承载（覆盖未变化时沿用）。
- Diagnostic boundary: 失败时只查 s7 夹具时序与断言面、`wait_cli`/`wait_until_lock_held` 夹具助手；产品信号面（`src/cli/mod.rs:834-842`、`src/cli/session.rs` 信号源与三处 select）只读参照——除非 Act 取得推翻 D17 根因裁定的实证（Stop when 返回 Plan）。
- Non-goals: 产品信号面任何语义变更；MS58 143/130 合同变更；sleep 加大窗口或任何时序掩盖；同文件其他用例与夹具的重排清理；其他 flaky 测试的泛化排查。

### 平衡审计

- 000：两缺陷同链同函数族（`json_to_value`/RowDescription 装配），一个内聚可验收结果（Simple 路径元数据与值保真），不拆。
- 001：五个任务共同形成「两阶段协议持久化与判定面」单一稳定结果，协议级矩阵是共同验收；拆散则任一子面无法独立证明全有或全无。不拆。
- 002：ISS48 修复为单一测试期望同步（一个断言面、一个文件、零产品代码），与 000 同型增补轮（M23 就地承载）；拆分无意义。不拆。
- 003：参与事务（T8）与提交/收口接线（T9）不可分——解除拒绝而无组提交面等于不可用；T10 是 003 验收的端到端判据非独立成果。不拆。
- 004：注册表（T11）无调用面则不可验收，CALL 臂（T12）无提交归属则违反 I099 核心，T13 是其验收面。三者一个稳定结果（「增加操作可用且并入提交」）。不拆。
- 005：ISS49 修复为单一测试夹具确定性化（一个刺激面、一个用例、零产品代码——D17 裁定），与 002 同型增补轮（M23 就地承载）。不拆。
- 跨模块不自动拆分：001 触及 wal/transaction/database 三模块但共同形成协议面（判定依据同前）。

## Requirements Traceability Matrix

| Requirement | Task | First Test |
|---|---|---|
| R1 | T7、T9、T10 | 协议级矩阵（T7，新集成测试：四崩溃窗 + 正常组提交）；语句级端到端（T10，S2 复验） |
| R2 | T7、T10 | 协议级取消两态（T7：决议前 unwind 全体回滚 / 决议后完成）；T10 语句级复验 |
| R3 | T8、T9 | `tests/cross_db_dml_test.rs` 重写用例：附加写在显式事务内并入组并提交（先写观察 RED——现状 0A000 拒绝） |
| R4 | T3、T4 | `record.rs` 单元：`GroupPrepare`/`GroupDecision` roundtrip；`recovery.rs` 单元：prepared-未决 → 决议 commit 补提交 / 无决议中性化 / 主库不可读显式失败 |
| R5 | T6 | 门控测试：未决组 checkpoint 截断不发生、组解决后恢复截断（WAL 长度/位点判据） |
| R6 | T5、T10 | `buffer.rs` 单元：write_batch 失败 → 检查等待者 Err、普通等待者 Ok；T10 复验 S9/S10 处置矩阵 |
| R7 | T11、T12、T13 | T12 集成：注册 → `CALL` 全链（S12）；T13：S13/S14/S15 |
| R8 | T8、T10、T13 | 既有 `tests/cross_db_query_test.rs`（21）与 `tests/cross_db_dml_test.rs`（17）保持 GREEN（内建语义见证；R3 重写用例除外） |
| R9 | T9、T13 | T9：CLI 退出活跃多文件事务 → 两文件均回滚（spawn 形态）；T13：S14 放弃回收 |
| R10 | T1 | `tests/pg_extended_test.rs::simple_query_float_column_roundtrips_over_tcp`（S18，先写 RED） |
| R11 | T2 | `tests/pg_extended_test.rs::simple_query_row_description_uses_declared_types_over_tcp`（S19，先写 RED） |
| R12 | T5、T6、T7、T10 | 既有回归面保持 GREEN：`statement_cancellation_test.rs`（9）、`index_write_atomicity_test.rs`（5）、wal/recovery 单元、cli 批；「写盘失败仍 Ok」见证（T5 单元 + T10） |
| R14 | T14 | 既有 B9 失败即 RED 现场（`t5_numbered_placeholder_form_is_rejected_by_name`，基点 `3a484f4` 与 master 双重复现——ISS48）；GREEN = 同步断言后 `cargo test -j 2 --test param_binding_test` 全绿（28 例）+ lib 批零回退 |
| R15 | T15 | RED = ISS49 不稳定现场（基点 `8fc9fed` 3 跑 2 失败 1 通过，004 Act Response 定向审计在档）；GREEN = 夹具修复后 `cargo test -j 2 --test group_tx_session_test s7_sigterm -- --test-threads=1` 连续 10 次全绿（计划判定方式条款）+ group_tx_session_test/cli_session_test/lib 批零回退 |

Scenario、Design、代码位置和 Iteration 分别由场景草图（S1–S21）、`design.md`、Task Definition 的 Targets 和上方 Iteration Plan 承载。无 Missing；无 Simplified——R11 的 NULL 首行同根修正与 ISS45 用例断言更新是修复面定义的组成部分（proposal A14，非裁剪）；R14 为纯测试期望同步（产品代码零改动是需求本体，非裁剪）；R15 为纯测试夹具确定性修复（产品代码零改动为 D17 裁定的期望形态，非裁剪）；替换内建交付面为空是 MS60 Scope 自身定义（「按需求批准时点名的项交付」，无点名项）+ Split signal「增加操作先交付」，非本 change 裁剪。

## Gate 记录

- Gate 1：PASS（2026-11-29）。批准来源：autopilot goal 注入（授权声明见派发指令；用户 goal 原文存 `proposal.md` Gate 记录）。检查标准照常执行：BDD 缺口扫描完成；场景缺口以 A1–A15 默认假设补齐（goal 语境全局最优替代逐条询问，逐条可否决）；场景草图 S1–S19 齐备；change 目录与分支建立（基点 master @ `b7636ba`）。无 SKIPPED、无 BLOCKED。
- Gate 2：PASS（2026-11-29）。批准来源：autopilot goal 注入——本 change 的 Gate 2 用户批准检查点视为已批准，检查标准不降低。计划审查 11 项逐条通过（无 TBD/TODO；无未批准裁剪〔A14 同根修正面在 R11 内显式定义〕；tasks/design/proposal 三者一致〔D1–D14 ↔ A1–A14 ↔ T1–T13 逐条对照〕；Current-State Evidence 来自 `b7636ba` 当日逐文件实读——json_to_value/write_response/pg_messages 双 OID 表/recovery 分类/flush_locked 失败语义/checkpoint 门控/pipeline 拒绝臂/Database pub API/`plan_type_slots` 血统，及 `git diff ca50e82..b7636ba -- src/` 为空的沿用合法性核实；每任务含完整执行依据摘要；调用者、影响范围与测试入口已定位〔含 `execute_stage_in_tx_routed`/`Database::begin` pub 测试缝核实〕；无关范围未触碰〔milestone Status、master 项目级产物不动〕；Iteration Plan 覆盖全部 13 任务并通过平衡审计〔四轮各为内聚可验收结果，审计理由逐轮记录〕，收尾验证分级明确〔001/002 全量分批、000/003 默认档，理由入档〕；新 Act 只读公共规则与 Cycle 000 即可建立先行测试〔缺陷链行号、RED 形态、命令、守护面核查齐备〕；非实质未知项留在 Cycle Risks〔CALL 臂内部结构、检查通道方法签名形态等留给 Act〕；验证直接证明目标行为、崩溃/取消 scenario 走真实文件与真实句柄丢弃、无身份证明机制与判定层〔暂停点沿 ddl_commit_window 验收先例，仅测试装载不携带运行身份〕）；RTM 无 Missing / 无 Simplified；设计闭合（行为差异、接口、错误语义与关键选择已定，D1–D15，无接口/错误语义 TBD）；Cycle 000 与 tasks/design 一致；Persisted Evidence 省略（none，Act Response 足以承载，四问无法回答 required 的项不存在）。SKIPPED：仓库级 `cargo fmt --check` 与 deny clippy（基点既红——ms58/ms59 已确立的可归因质量门替代并被用户接受，授权来源同前两 Gate）。无 BLOCKED。
- 增补（2026-11-29，Iteration 001 Cycle 000 Plan Review 交付）：ISS48（`.agents/issues/ISS48-param-binding-test-stale-dollar-n-assertion.md`，根因 Confirmed——MS59 行为变更后集成测试断言未同步）按 M23 + 用户 goal 常设规则并入本 change 承载修复：新 Iteration 002（T14 / R14 / S20），原 002/003 顺延为 003/004（重编号零成本——两轮均未展开；003 的验证含全量分批，过期断言必须先修复）。授权视为已批准（goal 注入 + M23 常设规则），本轮 Gate 2 结论见 `iterations/002-iss48-fix/000-initial.md`； ISS48 修复轮验证取默认档、不跑全量（理由入档：全量绿由 003 全量分批自然见证）。
- 增补（2026-11-29，Iteration 004 Cycle 000 Plan Review 交付）：ISS49（`.agents/issues/ISS49-group-tx-session-s7-sigterm-eof-race.md`，根因两项候选——Plan @ `e1663c0` 调查裁定候选 (b) 夹具同步缺口成立、候选 (a) 产品信号安装窗口被证据排除，见 design D17）按 M23 + 用户 goal 常设规则并入本 change 承载修复：新 Iteration 005（T15 / R15 / S21），Map 纯追加不重编号（000–004 已全部展开或完成，无顺延对象）。授权视为已批准（goal 注入 + M23 常设规则），本轮 Gate 2 结论见 `iterations/005-iss49-fix/000-initial.md`；ISS49 修复轮验证取默认档 + 10 连跑稳定性判定、不跑全量（理由入档：纯测试夹具修复、产品零改动，ISS48 轮同型）。**本 change 的 Map 完成以 Iteration 005 accepted 为准。**
