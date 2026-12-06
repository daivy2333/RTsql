# Iteration 002 / Cycle 001: RENAME 已提交意图窗口的同名守卫（rework）

## Plan Context

- Status: ready
- Cycle Type: rework

**Cycle Scope**

- Change tasks: T8, T9, T10（rework 属本 Iteration 既有范围；repair item 映射 T10 的恢复收敛域）
- Acceptance gaps: R11/S23「崩溃后旧名与新名恰有一个存在且**全语义**」的同名重建角落——已提交改名意图存续期内（checkpoint 截断前）以旧名重建表/视图后，恢复收敛与 checkpoint 发布把**崩溃持久的重建对象**错改写为改名目标名，redo 名翻译把重建表的数据记录解析到错误表（design D18；来源：2026-12-06 Plan Review 独立读码发现）。
- Repair items: T10-R1（`TableManager` pending 名守卫 + `create_table_with_constraints` 守卫）、T10-R2（CREATE VIEW 与 RENAME TO 执行器 TOCTOU 守卫）、T10-R3（恢复 Step 1.5b 收敛后重登记）、T10-R4（角落先行测试与守卫断言）
- Inherited scope: Cycle 000 交付的全部行为面（S18–S24 既有断言保持绿）；六步改写序与逆序补偿、意图先行持久、幂等收敛语义、checkpoint 门控两调用点、`Database.views` 协调点、文本改写固定点（D10/D11）；名称空间共享纪律（A8）；错误面单点（D13）；M19 测试纪律。
- Excluded scope: 列重命名、附加库 DDL、显式事务内 RENAME、多表形态（Non-goal 不变）；窄化意图通道（0x0A/0x0E——其发布门控既有幂等闸非本缺陷面，零改动）；Iteration 000 的 CHECK 刷盘（其自身 rework Cycle 承载）；Iteration 003/004 全部内容。

**Objective**

已提交改名意图存续期内（checkpoint 截断前，含跨重开），旧名不可被 CREATE TABLE / CREATE VIEW / RENAME TO 复用——诚实化拒绝零副作用并点名 pending 状态；checkpoint 收敛撤回登记后名字释放、同名重建放行；恢复收敛与 redo 名翻译在单谱系输入上保持 R11/S23 两态语义（崩溃后恰有一个名字且全语义）；既有 S18–S24 全部断言与回归集保持绿。

**Background**

2026-12-06 Plan Review（Cycle 000）独立读码发现：`converge_rename`（恢复 Step 1.5b 与 checkpoint `publish_committed_renames` 两路共用）按「行名 == old ∨ new」定位目标行；`rename_column_rows(old,new)` 按名收集、视图行扫描按内容匹配、`resolve_name` 按意图序全量折叠——全部以「同名即同谱系」为前提。已提交改名意图在 checkpoint 截断前存续于 WAL 与 `committed_renames` 登记；此窗口内 CREATE TABLE / CREATE VIEW 以旧名重建（CREATE 是提交点刷盘型 DDL，崩溃也持久）后：① 恢复路径——崩溃重开，收敛把持久化的重建表错改写为目标名（列行/视图行/表行三面），翻译把重建表提交的数据记录落到错误表；② checkpoint 路径——**无崩溃**，`publish_committed_renames` 在活系统上直接发生同样的错改写。violates R11/S23「全语义」。收敛侧按名解析在结构上不可消歧（catalog 行无谱系字段）→ 守卫方向（D18）：pending 意图存续期内拒绝同名复用，登记 + 恢复重登记 + checkpoint 撤回构成守卫的生命周期。偏差分类：**Plan 遗漏**（BDD 组合路径缺口——RENAME × 同名重建〔flush 型 DDL〕× 崩溃/checkpoint 的多步状态转换未入场景集）；Act 交付与 Cycle 000 执行依据一致（S23 两态夹具真实通过），缺口在计划场景覆盖，不在实现忠实度。

**Investigation Facts**

- Starting point: Cycle 000 最终 Act Response `reported`（`12362e7`，HEAD，工作区干净）——T8/T9/T10 交付面与验证结论沿用（rename 8 用例 + 改写单元 4 + 批 A–E + FK 7 + lib 617 全绿；来源：Cycle 000 Act Response「验证」节，2026-12-06 Plan Review 核对后沿用，工作区自 Act 运行后无变化）。
- Current-State Evidence（全部经 2026-12-06 Plan Review 在 `12362e7` 现场读码确认）：
  - **歧义现场**：`converge_rename`（`table_manager.rs`，Cycle 000 新增）——`scan_tables().await?.into_iter().find(|r| r.table_name == old || r.table_name == new)`；随后 `update_table_foreign_keys_parent`（子表 FK）、`rewrite_check_qualifier` + `update_table_checks`（按在场行名定位）、视图行扫描 `rewrite_view_table_refs` + `update_view_row_sql`、`rename_column_rows(old,new)`（`catalog.rs`，按名收集整链）、`rename_table_row(old,new)`（`update_field_in_chain` 按名定位）——五面全部按名解析；内存换入 `tables.get(old)`。
  - **登记生命周期**：`committed_renames: Mutex<HashMap<String, CommittedRename>>`（`table_manager.rs:1077`，键 = 旧名）；`register_committed_rename`（执行器臂事务提交后同步调用，`alter_table.rs` rename 臂）；`forget_committed_rename`（收敛成功后）；`publish_committed_renames`（`:3321`，checkpoint 会话门 `database.rs:1607` + 备份窗口 `:1729` 两调用点，失败不截断）。恢复 Step 1.5b（`recovery.rs:1081-1113`）收敛**不重登记**——重开后的新会话注册表为空（守卫连续性缺口，T10-R3 补）。
  - **redo 名翻译**：`resolve_name`（`recovery.rs:1299-1310`）单跳折叠（意图序表遍历，链式 map 自环否决在案）；`redo_record` 三臂（Insert/Delete/Update）表名解析——折叠输入在守卫关闭同名复用后天然单谱系。
  - **守卫三入口（现状形态）**：`create_table_with_constraints`（`table_manager.rs:1479`，保留名守卫后重复名检查臂——Cycle 000 Investigation Facts 记载双检形态）；CREATE VIEW 执行器 TOCTOU（`src/executor/create_view.rs:55-62`：`get_table ∨ views.contains` → `DuplicateTable`）；RENAME TO 执行器 TOCTOU（`alter_table.rs` rename 臂：`get_table(new) ∨ views.contains(new)` → `DuplicateTable`）。
  - **崩溃模型与既有夹具**：`crash()` 形态（`wal_buffer.shutdown()` + drop 不 close ⇒ WAL 落盘、脏页丢失）——`tests/rename_table_test.rs:426-429`；DROP 类「checkpoint 前崩溃 ⇒ 语句丢失」既有语义由 `tests/drop_persistence_test.rs` 头注与用例锚定（D18 载明改名→删新名序列不属本缺陷）；S23 两态夹具（态 A 意图窗口 `arm_rename_intent_window`、态 B 完成后崩溃）在 `tests/rename_table_test.rs:431-541`。
  - **错误面**：D13 表——RENAME 目标冲突走计划期 `InvalidQuery` + 执行期 `DuplicateTable`，无 SQLSTATE 映射；本守卫拒绝沿同一「无映射（现状一致）」行。
- Code and Critical Path: `TableManager` 新只读守卫助手（`committed_renames` 键集合查询）→ 三入口接入（建表重复名臂 / CREATE VIEW TOCTOU / RENAME TO TOCTOU）→ 恢复 Step 1.5b 收敛成功后 `register_committed_rename` 重登记 → checkpoint `publish_committed_renames` 收敛撤回（既有）释放名字 → 先行测试（RED → GREEN）→ 回归。状态所有权：pending 意图唯一权威 = WAL 记录 + `committed_renames` 登记投影；守卫只消费投影，不改 WAL 协议。

**Implementation Guidance**

- 守卫是**只读查询 + 拒绝**，不改意图写入、收敛、发布、截断任何既有行为；无第二恢复协议（公共规则 › 行为约束与 Cycle 000 Forbidden 继承）。
- 守卫键 = 登记键 = 旧名集合：`CREATE TABLE t` / `CREATE VIEW t` 的名字与 `RENAME TO` 目标名命中键集合即拒绝；改名目标名与登记**值**（新名）的冲突由既有唯一性检查承载（新名是活名，已有拒绝面），不重复把值集合并入守卫。
- 拒绝零副作用：三入口各自在现有检查臂内、任何目录写/事务开始之前拒绝（建表在重复名检查臂同位；两 TOCTOU 在既有 `DuplicateTable` 检查同位）。
- 错误信息点名名字与 pending 状态（如「table name 't' is awaiting rename convergence; run checkpoint to release it」措辞族——精确文案属 Act 裁量）；错误变体可新增专用 `StorageError` 变体或复用既有诚实化通道，语义边界 = 拒绝 + 点名 + 零副作用 + 无 SQLSTATE 映射，变体命名与挂接点属非实质裁量。
- Step 1.5b 重登记必须在 `converge_rename` 成功返回后、下一意图收敛前逐条进行（同步，无让出窗口语义不新增——登记是内存 Mutex 操作）。
- 非实质裁量留给 Act：守卫助手签名与命名、错误变体形态、测试断言文案、用例组织（本 Iteration 测试入 `tests/rename_table_test.rs` 既有文件）。

**Task Definitions**

### T10-R1: pending 改名名守卫——`TableManager` 助手与建表入口

- Requirement/Scenario: R11/S23 全语义半面（D18）
- Depends on: None（Cycle 000 交付面直接在场）
- Targets: `src/storage/data/table_manager.rs`（新只读守卫助手——`committed_renames` 键集合查询；`create_table_with_constraints` 重复名检查臂接入守卫）；`src/executor/create_table.rs` 如错误变体经执行臂上抛所需的最小挂接（仅变体通道，无逻辑）
- Current behavior: 改名提交后、checkpoint 前，CREATE TABLE 以旧名重建成功（无任何守卫）——此后恢复收敛/checkpoint 发布错改写重建表（D18 缺口）。
- Required behavior: `committed_renames` 键（旧名）非空且包含目标名时，CREATE TABLE 计划执行路径诚实化拒绝零副作用（错误点名名字与 pending 收敛状态）；登记为空或不含目标名时行为逐字节不变；checkpoint 收敛撤回后同名重建放行。
- Preserve: 建表既有全部拒绝面与错误文案（保留名、重复名、附加库、声明矩阵）逐字节不变；`create_table` 提交点刷盘时序零改动；`committed_renames` 的登记/撤回时机零改动。
- Forbidden: 不改意图写入与 WAL 协议；不改收敛与发布逻辑；不动窄化通道；不给视图/索引等非表名空间加守卫（视图名守卫归 T10-R2 的 CREATE VIEW 入口）。
- First test: `tests/rename_table_test.rs` 新增守卫用例的建表半面断言（与 T10-R4 共用用例，RED 由 T10-R4 统一观察——本 task GREEN 以 T10-R4 用例的守卫断言通过为准）。
- GREEN condition: T10-R4 用例中「pending 期内建表拒绝 + checkpoint 后放行」断言全绿。
- Verification: 同 T10-R4 命令；回归批（见 Cycle Verification）。
- Stop when: 守卫需要区分「改名谱系的旧名」与「同名但非 pending 的其他状态」（登记键语义不够用）——返回 Plan。

### T10-R2: pending 改名名守卫——CREATE VIEW 与 RENAME TO 执行器 TOCTOU 入口

- Requirement/Scenario: R11/S23 全语义半面（A8 名称空间共享——视图与表同名空间）
- Depends on: T10-R1（守卫助手在场）
- Targets: `src/executor/create_view.rs`（TOCTOU 臂接入守卫）；`src/executor/alter_table.rs`（rename 臂 TOCTOU 接入守卫）
- Current behavior: CREATE VIEW / RENAME TO 的 TOCTOU 复检只查活表与视图注册表——pending 旧名不是活名，两入口放行同名创建/改名目标。
- Required behavior: 两入口 TOCTOU 同位加守卫——目标名命中 pending 键集合 → 诚实化拒绝零副作用；未命中行为逐字节不变。
- Preserve: `create_view.rs:61` 先例的检查序与 `DuplicateTable` 面零改动（守卫为加性前置）；rename 臂既有拒绝面（同名 no-op、TOCTOU、附加库、in-tx）逐字节不变。
- Forbidden: 同 T10-R1。
- First test: 同 T10-R4 用例的视图/RENAME 目标半面断言。
- GREEN condition: T10-R4 用例对应断言全绿。
- Verification: 同 T10-R4 命令；回归批。
- Stop when: 同 T10-R1。

### T10-R3: 恢复 Step 1.5b 收敛后重登记（跨重开守卫连续性）

- Requirement/Scenario: R11/S23 全语义半面（重开后 WAL 意图截断前守卫必须继续有效）
- Depends on: T10-R1（登记结构在场）
- Targets: `src/wal/recovery.rs`（Step 1.5b：`converge_rename` 成功返回后 `register_committed_rename(old, new)` 重登记）
- Current behavior: 重开后恢复收敛已提交意图，但新会话 `committed_renames` 为空——同名复用在「rename → 重开 → CREATE TABLE 旧名 → 崩溃 → 再重开」序列中不受守卫（旧意图仍在 WAL，第二次恢复的收敛再次歧义）。
- Required behavior: 恢复收敛成功的每条意图进入新会话登记——此后至 checkpoint 截断前，同名复用被守卫拒绝；checkpoint 发布收敛后撤回（既有）释放名字。
- Preserve: Step 1.5b 收敛语义与顺序零改动（只在成功返回后加同步登记）；未提交意图不登记（既有 `committed_tx_ids` 过滤不变）；登记为纯内存操作，不引入新的持久化面。
- Forbidden: 不改 WAL 记录格式与恢复协议结构；不改 checkpoint 截断条件。
- First test: 同 T10-R4 用例的「重开后再守卫」半面断言（rename → 崩溃 → 重开〔守卫生效〕→ CREATE TABLE 旧名拒绝）。
- GREEN condition: 对应断言全绿。
- Verification: 同 T10-R4 命令；回归批 B（恢复面）。
- Stop when: 重登记与既有恢复会话收敛判定冲突（如收敛失败路径的登记状态不可判定）——返回 Plan。

### T10-R4: 角落先行测试与守卫断言（RED → GREEN）

- Requirement/Scenario: R11/S23 全语义半面（D18 现象的可观察见证）
- Depends on: T10-R1、T10-R2、T10-R3（守卫与重登记在场后 GREEN；RED 在三者实现前运行）
- Targets: `tests/rename_table_test.rs`（新用例：守卫三入口 + checkpoint 释放 + 跨重开守卫 + 崩溃角落）
- Current behavior: `ALTER TABLE t RENAME TO t2` 成功 → `CREATE TABLE t` 成功（应拒）→ 崩溃 → 重开：恢复收敛把重建表错改写（查询 `t` 缺席/列行错乱/数据落到 `t2`），「重建表完好」断言失败即 RED；checkpoint 路径变体（rename → CREATE TABLE t → 显式 checkpoint）无崩溃即错改写，同 RED。
- Required behavior: GREEN 断言面——① pending 期内 CREATE TABLE / CREATE VIEW / RENAME TO t 三入口拒绝（点名 pending 状态、零副作用：`t2` 照常可用）；② 显式 checkpoint 后同名重建放行且数据完好；③ rename → 崩溃 → 重开（守卫经 T10-R3 生效）→ CREATE TABLE t 拒绝、`t2` 全语义、再崩溃 → 再重开仍全语义；④ 既有 S18–S24 用例全绿。
- Preserve: 既有 8 用例断言逐字节不变（态 B 用例前置段不受本修复影响——无同名重建序列）。
- Forbidden: 不新建测试文件（沿 Iteration 既有文件）；不为守卫建判定层或注入点（守卫行为经真实 SQL 入口断言）。
- First test: `tests/rename_table_test.rs` 新用例（lib API 真实入口）。RED 观察点：T10-R1/R2/R3 实现前运行——「CREATE TABLE t 必须被拒绝」断言失败于建表成功（或其后的崩溃重开错改写断言失败），即 RED 成立。命令：`cargo test --test rename_table_test -- --test-threads=1`。
- GREEN condition: ①–④ 全部断言绿。
- Verification: 同命令退出码 0；受影响回归集（Cycle 000 Verification 五批 + FK 7）串行全绿。
- Stop when: 守卫拒绝与既有用例（如 S19 冲突面）出现断言交叉冲突需改既有断言——返回 Plan（既有断言不可改）。

**Invariants**

- 意图通道结构不变：无第二恢复协议、无新 WAL 记录类型、意图写入/收敛/发布/截断行为零改动（守卫是纯消费面）。
- 窄化意图通道（0x0A/0x0E）行为与字节面零改动。
- 名称空间共享（A8）：pending 旧名的拒绝覆盖表名与视图名两空间；活名冲突仍走既有唯一性面。
- 错误面：守卫拒绝无 SQLSTATE 映射（D13「无映射」行）；既有拒绝面与文案逐字节不变。
- 恢复收敛幂等语义不变（已新名跳过/仍旧名重做/陈旧意图零触碰）——守卫关闭同名复用后收敛输入天然单谱系。
- M19 测试纪律：全部串行，单用例自带 TempDir。

**Acceptance**

- S23-补充（R11 全语义半面）：已提交改名意图存续期内（checkpoint 前，含跨重开）旧名重建被三入口诚实拒绝零副作用；checkpoint 收敛后名字释放、重建放行且数据完好；崩溃角落序列（rename → 同名重建〔在守卫下不可达〕/ rename → 崩溃 → 重开 → 同名重建〔拒绝〕）重开后改名表与全库语义完好（T10-R1/R2/R3/R4）。
- 既有 S18–S24 全部断言保持绿（Cycle 000 交付面零行为变化——守卫只对 pending 名命中路径生效）。
- 映射：R11（全语义半面）→ T10-R1/R2/R3/R4；Iteration Map 不变。

**Verification**

- 逐 scenario 最简直接判定（真实入口——lib API `Database::open` + `execute_sql` + 真实崩溃语义夹具）：
  - 守卫与角落：`cargo test --test rename_table_test -- --test-threads=1`（退出码 0；断言错误文案点名 pending、checkpoint 后放行、崩溃重开查询结果——无判定层）。
  - 受影响回归集（串行、每批一次独立调用、`--test-threads=1`，全部 0 failed——沿 Cycle 000 Verification 批次表）：
    - 批 A：`cargo test --test alter_table_test --test ddl_layout_publication_test --test alter_constraint_evolution_test --test schema_persistence_test --test drop_persistence_test -- --test-threads=1`
    - 批 B：`cargo test --test ddl_crash_recovery_test --test recovery_test --test recovery_e2e_test --test recovery_replay_convergence_test --test recovery_wal_convergence_test -- --test-threads=1`
    - 批 C：`cargo test --test view_test --test sql_differential_test --test legacy_compat_test -- --test-threads=1`
    - 批 D：`cargo test --test checkpoint_test --test checkpoint_command_test --test checkpoint_skip_test --test checkpoint_redo_reduction_test --test wal_auto_checkpoint_test --test wal_record_test -- --test-threads=1`
    - 批 E：`cargo test --test cli_test -- --test-threads=1`
    - FK 面：`cargo test --test foreign_key_test -- --test-threads=1`
    - lib：`cargo test --lib -- --test-threads=1`
- 失败含义：任一批 failed → 按 Iteration 002 Diagnostic boundary（运行期改写 / 恢复收敛 / 文本改写 + 本 Cycle 守卫面）定向排查，不扩大。

**Gate 2 Readiness**

PASS——Step 5 十一项审查逐项通过：无 TBD/TODO；无未批准需求裁剪（本 Cycle 只完成 R11/S23 既有 Acceptance 的全语义半面——守卫不引入新成果，rework 纪律）；tasks/design 一致（D18 ↔ T10-R1/R2/R3/R4；Iteration Map 不变）；Current-State Evidence 全部来自 `12362e7` 现场读码（歧义五面按名解析、登记生命周期三函数与两调用点、守卫三入口现状、崩溃模型先例、恢复 Step 1.5b 现场——行号在手）；任务执行依据完整（四 repair item 含 Targets/行为边界/First test/Stop when，RED 由 T10-R4 在实现前统一真实观察）；调用者、影响范围与测试入口已定位（三入口守卫位置 = 各自既有检查臂同位；重登记点 = Step 1.5b 成功返回后）；无无关范围（窄化通道、WAL 协议、checkpoint 截断条件、其他 Iteration 显式排除）；Iteration Map 不变、repair items 属 Iter002 既有 Acceptance（平衡审计依据在 Background）；只读本 Cycle 即可建立先行测试并执行（全部事实在 Investigation Facts 正文）；非实质未知项已入 Implementation Guidance（错误文案、变体命名、用例组织），不迫使 Act 决定接口或错误语义（守卫键语义、拒绝零副作用、无 SQLSTATE、重登记时机均为已定接口语义）；验证直接证明目标行为（真实 SQL 入口 + 真实崩溃语义），无身份证明机制与判定层。批准来源：autopilot 按用户 goal 指令派发，Gate 2 批准随派发注入（检查标准不降低）。Persisted Evidence：none（默认省略——Act Response 承载）。

**Risks and Notes**

- 拒绝窗口的用户可见性：checkpoint 前 pending 名不可复用是诚实化拒绝（错误信息指路 checkpoint）；窗口大小 = WAL 截断周期（auto-checkpoint 存在），与窄化登记先例同型权衡，D18 已记录备选否决理由。
- 多意图链（t→t2→u 在同一窗口）：登记键集合 = {t, t2}，两旧名均守卫；收敛发布按登记遍历（HashMap 序）——`converge_rename` 幂等性使序无关（Cycle 000 已核对），守卫不引入序依赖。
- 守卫拒绝与 S19 既有冲突断言的交叉：S19 用例无 rename 前置（登记为空），守卫不命中——既有断言不受影响；若实测交叉按 T10-R4 Stop when 返回 Plan。
- 静态推导声明：本缺口由 Plan Review 读码静态推导确认（结构证据充分：五面按名解析 + 三入口无守卫 + 登记/重开生命周期核实），未实测运行；RED 用例即首次运行见证——若实测与推导不符（守卫外存在未知消歧机制），按 Stop when 返回 Plan 并修订 D18。
- 已知不阻塞边界：改名→删新名→崩溃序列不属本缺陷（DROP 类既有丢失语义，`drop_persistence_test.rs` 锚定，D18 载明）。

## Act Response

- Status: reported

**实际改动**（6 文件，+181/−0，全加性；worktree `2026-12-05-ms65-table-definition-evolution`，分支 `changes/2026-12-05-ms65-table-definition-evolution`）

- T10-R1（pending 改名名守卫——助手与建表入口）：
  - `src/storage/error.rs`：新增 `StorageError::PendingRenameName(String)`，Display = `name '{0}' is awaiting rename convergence; run checkpoint to release it`（点名名字 + pending 状态 + 指路 checkpoint，措辞族按 Plan 示例）。无 SQLSTATE 映射——`pipeline.rs storage_error_sqlstate` 的 catch-all `_ => None` 零改动，D13「无映射」行成立。
  - `src/storage/data/table_manager.rs`：新增只读守卫助手 `pub fn name_is_pending_rename(&self, name: &str) -> bool`（`committed_renames` 键集合 `contains_key`，Mutex 同步读，纯消费面）；`create_table_with_constraints` 在保留名守卫与重复名检查臂之后、PK 校验与任何目录写之前接入守卫（重复名检查臂同位），命中即 `PendingRenameName` 拒绝。
  - `src/executor/create_table.rs`：零改动（Plan 的条件项——错误变体经 `Result` 通道原样上抛，无需最小挂接）。
- T10-R2（CREATE VIEW 与 RENAME TO 的 TOCTOU 同位接入）：
  - `src/executor/create_view.rs`：既有 TOCTOU `DuplicateTable` 复检之前加性前置守卫（既有检查序与错误面逐字节不变）；`node.view_name` 命中 pending 键集合即拒绝（A8 名称空间共享——视图名与表名同面闭合）。
  - `src/executor/alter_table.rs` rename 臂：同名 no-op 判定之后、既有 TOCTOU 复检之前加性前置守卫（no-op 面与 `DuplicateTable` 面零改动）；守卫位于 `reclaim_abandoned_implicit_transactions` 与事务开始之前——拒绝零副作用（零事务、零目录写）。
- T10-R3（恢复 Step 1.5b 收敛后重登记）：
  - `src/wal/recovery.rs` Step 1.5b：`converge_rename` 成功返回（含陈旧意图零触碰 Ok）后逐条 `register_committed_rename(old_name, new_name)`——跨重开守卫连续性；登记在既有 `committed_tx_ids` 过滤之后（未提交意图不登记，过滤臂零改动），纯内存操作；收敛失败路径经 `?` 以 `RedoFailed` 上抛、不登记（Stop when 条件不命中）。登记解释：收敛成功 = Ok 返回（含零触碰陈旧意图）——陈旧意图的旧名在 checkpoint 截断前同样不可复用（其 WAL 意图仍在，复用会重现同型按名歧义），与 Required behavior「收敛成功的每条意图进入新会话登记」一致。
- T10-R4（角落先行测试）：
  - `tests/rename_table_test.rs`：新增 2 用例 + 文件头场景映射 3 行（同文件加性文档，既有 8 用例断言零触碰——diff 0 删除见证）。
  - `rename_pending_name_guard_blocks_reuse_until_checkpoint`（GREEN ①②）：pending 期内三入口（CREATE TABLE / CREATE VIEW / RENAME TO 目标）拒绝且断言错误文案点名 pending 状态、逐入口零副作用（t 缺席 42P01、t2 行数与行内容不变）；显式 checkpoint 后同名重建放行、t2 数据完好、重建 t 为空表。
  - `rename_guard_survives_crash_reopen_until_checkpoint`（GREEN ③）：rename → 崩溃 → 重开（恢复收敛 + T10-R3 重登记）→ 同名重建拒绝、t2 全语义（INSERT 照常）→ 再崩溃 → 再重开仍全语义（两行数据、旧名缺席）；checkpoint 后名字释放、重建放行、关闭重开保持。

**与计划的偏差**

- 无实质偏差。非实质裁量记录（Plan Implementation Guidance 预留）：① 守卫助手命名 `name_is_pending_rename`；② 错误变体 `PendingRenameName(String)` 与文案（Plan 示例措辞族内）；③ 守卫助手未走 async（Mutex 同步读，与 `register_committed_rename` 同型）；④ alter_table.rs 守卫臂 `new_name.clone()`（冷路径，与 Cycle 000 已留档的 `new_name_copy` 克隆 Minor 同族）。

**自检发现与遗留**

- 自检修复：T10-R2 首版 alter_table.rs 守卫拒绝行超宽——rustfmt check 定位后立即折行（纯格式，token 不变），修复后对本受影响范围定向复跑 `rename_table_test` 仍 10 passed（终态复跑在案）。
- 遗留 Minor（不修复，留档）：① 上述 `new_name.clone()` 冷路径克隆；② 触碰的五源文件存在大量既有非 fmt-clean 区域（历史现场，Preserve 纪律未整理；rustfmt diff 确认本次新增片段 fmt-clean）。
- Gate 3 逐项：需求符合（三入口守卫 + 重登记 + 测试断言面与 Task Definition 一致；Preserve 面零触碰——既有拒绝面、错误文案、意图写入/收敛/发布/截断、窄化通道 0x0A/0x0E、WAL 协议、checkpoint 截断条件均零改动）；code quality（+181/−0 全加性，无计划外修改，无新增警告，无身份证明机制与判定层，测试经真实 SQL 入口断言守卫行为）。

**验证**（全部串行 `--test-threads=1`，真实运行）

- RED（实现前）：`cargo test --test rename_table_test guard -- --test-threads=1` → 2 FAILED——两用例均失败于计划的 RED 观察点：「CREATE TABLE t 必须被拒绝」断言失败于建表成功（`expected Error naming "awaiting rename convergence", got AffectedRows { count: 0 }`），D18 现象（pending 旧名可同名重建）真实见证。
- GREEN：`cargo test --test rename_table_test -- --test-threads=1` → **10 passed; 0 failed**（既有 8 用例 = S18–S24 断言全绿 + 新增 2 用例）；格式折行后终态复跑同结果。
- 受影响回归集（0 failed）：批 A 6+22+18+11+10；批 B 6+6+3+3+5；批 C 16+14+19；批 D 6+9+6+2+11+21；批 E 162 passed + 2 ignored；FK 7；lib 617 passed + 1 ignored。
- 附加：`cargo check`（触碰文件重编）零新增警告；rustfmt --check 确认新增片段 fmt-clean（既有偏差未触碰）。

**Experience Candidates**：None（本 Cycle 未发现范围外实质缺陷，无新的可重复高风险操作路径）。

**未解决问题**：None（守卫拒绝窗口的用户可见性 = checkpoint 截断周期，Plan Risks 已载权衡；`src/executor/create_table.rs` 零改动为条件项成立的核实记录）。

## Plan Review

**Findings**

独立阅读增量 `b401208..7881b71`（7 文件 +219/−1；src/tests 侧 6 文件 +181/−0 全加性，与 Act Response 自述一致；第 7 文件为本 Cycle 产物自身，−1 为 Act Response Status 占位行替换——Act 只写自己的区域，Plan Context 未触碰）与相关上下文代码，四个重点全部核对成立，无实质偏差、无 Plan 遗漏/错误、无 Act 偏离、无现状变化或新证据冲突：

1. **守卫接入点语义（T10-R1）——确认**。`create_table_with_constraints`（`table_manager.rs:1479`）内守卫位于保留名守卫（`:1495-1498`）与重复名检查臂（`:1500-1506`）之后、PK 校验（`:1518`）与首个副作用页分配（`:1525`）之前——与 Task Definition 相对序一致，拒绝零副作用成立（守卫前仅读锁与 Mutex 读）。错误面：`PendingRenameName` Display 点名名字 + pending 状态 + 指路 checkpoint（`error.rs` 新变体）；`storage_error_sqlstate`（`pipeline.rs:2270-2281`）catch-all `_ => None` 零改动（pipeline.rs 不在 diff），D13「无映射」行成立。附带核实（非偏差、方向正确）：CTAS 入口（`pipeline.rs:1348`）与 legacy `create_table` 委托（`:1433`）同经 `create_table_with_constraints`——守卫对全部建表通道一致生效，覆盖略宽于 Plan 点名的三入口且无行为冲突（回归全绿见证），不构成 Acceptance 偏离。
2. **守卫覆盖闭合（T10-R2/R3）——确认**。三入口：CREATE TABLE（执行器 + CTAS 同经守卫臂）；CREATE VIEW 守卫在 TOCTOU 复检与 `insert_view_row`（首个写 `:95-99`）之前（`create_view.rs:46-74`）；RENAME TO 守卫在同名 no-op 判定（`:212-214`）后、TOCTOU 复检、`reclaim_abandoned_implicit_transactions` 与事务开始（`:247-256`）之前（`alter_table.rs:215-228`）——拒绝零事务零目录写。登记生命周期闭合：执行器提交后登记（既有 `:284`）→ Step 1.5b `converge_rename` 成功返回后逐条重登记（`recovery.rs:1113-1119`；`committed_tx_ids` 过滤臂 `:1101-1103` 零改动；失败路径 `?` → `RedoFailed` 不登记）→ checkpoint `publish_committed_renames` 收敛后 `forget` 释放（`table_manager.rs:3341-3355`，既有）。跨重开连续性成立：重开时 WAL 意图未截断 → Step 1.5b 幂等收敛 + 重登记；Act 对「零触碰陈旧意图同样登记」的解释成立——陈旧意图的旧名复用会重现同型按名歧义（其 WAL 意图仍在），与 Required behavior「收敛成功的每条意图进入新会话登记」一致。守卫纯消费面：WAL 协议、窄化通道 0x0A/0x0E（`recovery.rs:1030-1078` 上下文零触碰）、checkpoint 截断条件零改动；`resolve_name` 翻译 vec 与登记同循环同源填充（`:1091-1121`），守卫关闭同名复用后翻译输入单谱系。
3. **T10-R4 断言面——诚实，确认**。RED 两用例真实失败于计划的观察点（「CREATE TABLE t 必须被拒绝」断言之建表成功 `AffectedRows { count: 0 }`），D18 现象直接见证。GREEN 断言经真实 SQL 入口（`execute_sql` → `Response`）：错误文案 needle `awaiting rename convergence` 逐入口断言；零副作用逐入口验证（`t` 缺席 42P01 经 `expect_table_not_found`、`t2` 行数行内容经 `query_rows`）；checkpoint 释放后放行且数据完好；跨重开序列（rename → crash → reopen 守卫生效 → 拒绝 → `t2` INSERT 照常 → 再 crash → 再 reopen 仍全语义 → checkpoint → 重建 → 重开保持）与 Acceptance ①–④ 一致。夹具诚实、无判定层、无注入点（M19 串行 + TempDir 在场）。
4. **Preserve 纪律——确认**。src/tests 增量 +181/−0 全加性零删除；既有 8 用例断言零触碰（diff 仅文件头场景映射 3 行 + 新增 2 用例）；意图通道/WAL 协议/窄化通道 0x0A/0x0E/checkpoint 截断条件零改动；`create_table.rs` 零改动为 Plan 条件项成立的核实记录（错误变体经 `Result` 通道原样上抛）。

验证沿用（公共规则 › 验证，来源：Act Response「验证」节；工作区自 Act 运行后干净、HEAD = `7881b71`，被覆盖代码未变化）：RED 2 FAILED 于计划观察点、`rename_table_test` 10 passed（含格式折行后终态复跑）、回归五批（A 67/B 23/C 49/D 55/E 162+2i）+ FK 7 + lib 617 全 0 failed、`cargo check` 零新增警告——结论与代码、diff 一致，无重跑情形（异常定向审计清单不命中）。

Minor finding（非阻塞，留档不修复）：① alter_table.rs 守卫臂 `new_name.clone()` 冷路径克隆（Act 自检已记录）；② 触碰五源文件的既有非 fmt-clean 区域（历史现场，Preserve 纪律未整理，本次新增片段 fmt-clean）。非实质裁量 4 项（助手命名/错误变体与文案/守卫助手同步 Mutex/冷路径 clone）均在 Plan Implementation Guidance 预留范围内。

**Evidence**

- diff：`git diff b401208..7881b71`（全文独立阅读；src/tests +181/−0，产物文件 −1 为 Status 占位）。
- 代码现场：`table_manager.rs:1479-1525`（建表守卫序）、`:3311-3355`（登记/forget/publish 生命周期）、`:3332-3334`（守卫助手）、`alter_table.rs:205-256`（rename 臂守卫序）、`create_view.rs:46-99`（视图守卫序）、`recovery.rs:1091-1121`（Step 1.5b 重登记与过滤臂）、`pipeline.rs:2270-2281`（SQLSTATE catch-all）、`:1348`（CTAS 同经守卫臂）、`tests/rename_table_test.rs:20-72`（夹具）+ `:543-660`（新增 2 用例）。
- 验证结论沿用 Act Response（来源与覆盖见上文）。

**Acceptance Gaps**

（无——本节按模板删除。S23-补充与既有 S18–S24 全部满足：三入口拒绝/释放放行/跨重开守卫/角落序列语义经断言与回归双重见证。）

**Follow-up Decision**

接受（`accepted`）：既有 Acceptance 全部满足且无阻塞项；仅存 Minor finding，按公共规则不为风格/局部裁量创建修复。偏差分类：Plan 遗漏 0、Plan 错误 0、Act 偏离 0、现状变化 0、新证据 0。Issue 候选：None（无范围外实质缺陷）。Iteration 002 完成；按 Map 展开 Iteration 003（T11/T12/T16）——首个 Cycle 已创建并通过 Gate 2（`iterations/003-add-column-constraints/000-initial.md`，Status: ready；Starting point 引用本 Cycle 最终 Act Response 与本 Review，新涉及代码已现场补查：ADD COLUMN 计划矩阵/执行臂/`alter_add_column` 骨架、UNIQUE 双轨登记与 open 一致性、CREATE INDEX 回填契约、FK 尾段与 D5 复用挂点、断言翻正两处、`name_is_pending_rename` 交互核实无交叉）。

**Next Cycle**

None

**Next Iteration**

.agents/changes/2026-12-05-ms65-table-definition-evolution/iterations/003-add-column-constraints/000-initial.md

- Review Result: accepted
