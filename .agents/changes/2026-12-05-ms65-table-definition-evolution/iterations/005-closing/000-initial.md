# Iteration 005 / Cycle 000: 收口——计划缓存对账、旧拒绝面翻正、差分与全量档（T13/T14/T15）

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T13, T14, T15
- Inherited scope: Iteration 000–004 全部 accepted 交付面（CHECK 增删、FK 全链、RENAME TO、ADD COLUMN 带约束、首列 UNIQUE 修正、torn-flush 修复）与其验证结论；Iteration 006（T18，执行序在本 Iteration 之前——`Depends on: Iteration 000–004 及 006 全部 accepted`，2026-12-06 Iter004 Review 扩入）交付的深度守卫面随本 Iteration 的 M19 全量档一并覆盖；M19 分批串行纪律（`.agents/runbooks/m19-batched-full-regression.md`：`--lib --bins` 单独成批、文件名字典序、等分批次规则「剩余 ≤ 12 则取剩余，否则取 11」、批内 `--test-threads=1`、批间顺序、逐批退出码 + 摘要计数、覆盖对账 missing/extra/duplicate）；`sql_differential_test` 白名单纪律（白名单外分歧即失败，不存在无条件跳过路径）；legacy fixture 固定输入纪律（`tests/fixtures/legacy/README.md`——真实旧构建字节、运行时不做版本/哈希比对）。
- Excluded scope: 功能改动（收口不混功能改动——发现缺陷按并入纪律走 repair/rework 或按用户并入指令增补后继 Iteration）；用户文档同步（docs-maintainer 按用户指令处理）；Issue 登记/关闭（experience-recorder 按用户指令处置）；新增差分场景之外的 sql_differential_test 结构重写。

**Objective**

对账与收尾三面：T13——各新 DDL 臂（ADD/DROP CONSTRAINT、RENAME TO、ADD COLUMN 带约束、CREATE TABLE 带 FK）后预编译语句与缓存计划透明重规划、旧计划不复活（S27 用例见证 R14 结构承载）；T14——RENAME TO 与 SQLite 差分对照场景（语义一致子集，无白名单外分歧）、legacy fixture 期望验证（旧行字节面不变）、四处旧拒绝面断言清单核清（一处现存陈旧项翻正）；T15——M19 分批串行全量回归（全量档）每批 0 failed + 批次表 + 覆盖对账 + 总数对账。

**Investigation Facts**

- Starting point: Iteration 004 最终 Act Response `reported`（`iterations/004-torn-flush-fix/000-initial.md`，提交 `03af043`）+ 其 accepted Review；Iteration 006 Cycle 000 已展开 ready（`iterations/006-check-expr-depth/000-initial.md`，2026-12-06 同一 Review 展开——本 Cycle 执行起点为其 accepted 之后，T18 修复面进入 M19 覆盖）。000–004 的回归结论按来源沿用（各 Iteration Verification boundary 内批次全绿在案）。
- Current-State Evidence（全部经 2026-12-06 本 Plan 在 `03af043` 现场读码确认；T18 落点面〔check.rs/ddl_dml.rs〕不与本 Iteration 三个 task 的目标面重叠）：
  - **T13 对账面**：`bump_schema_version`（`src/pipeline.rs:549`）调用点为全部 DDL 臂的执行后单点——`CreateTable/DropTable` `pipeline.rs:677`、`CreateIndex/DropIndex` `:696`、**`AlterTable` `:701-709`（`:707`）**、`Truncate` `:718`、`CreateView/DropView` `:737`、`CTAS` `:744`；执行后清缓存「成功后与失败后都清」时序既有（`:676` 注释）。本 change 四类新臂全部路由于既有臂：ADD/DROP CONSTRAINT、RENAME TO、ADD COLUMN 带约束经 `PhysicalPlan::AlterTable`（`:701`）；CREATE TABLE 带 FK 经 `PhysicalPlan::CreateTable`（`:665`）——R14 的结构承载无新增失效点（D14）。对账形态：预编译语句（`prepare` 通道——`tests/prepared_statement_test.rs` 既有面）与缓存计划（`tests/plan_cache_test.rs`、`tests/pipeline_test.rs` 既有面）在各新臂执行后重执行同语句 → 结果反映新 schema。RTM First test `prepared_statement_replans_after_alter_evolution` 落点定稿 `tests/prepared_statement_test.rs`（新用例：prepare → 逐臂 DDL（ADD CONSTRAINT / DROP CONSTRAINT / RENAME TO / ADD COLUMN 带 UNIQUE）→ 同一预编译语句重执行断言新 schema 生效 + 旧语义不复活；RENAME 后旧名形态、ADD CONSTRAINT 后新约束门面逐断言）。
  - **T14 四处清单现场（`03af043` 读码 + 000–003 验证背书）**：① `alter_table_test.rs:204-215`——ADD COLUMN UNIQUE/PK 拒绝断言已随 Iter003 翻正（头注载明两断言移入 `add_column_constraint_test.rs`；该文件在 Iter003 批 A 21 passed）——本 Cycle 核实保持（批内跑绿即可，无改写）；② `non_int_primary_key_test.rs:137-146`——ADD COLUMN PK（存量 NULL 校验拒绝 "NOT NULL"）与 UNIQUE（NULL 初值豁免 `expect_affected`）断言已随 Iter003 翻正在位（该文件 Iter003 跑 16/17，唯一下列③）——核实保持；③ **`non_int_primary_key_test.rs:148-153`——唯一现存陈旧项**：`expect_error(&db, "ALTER TABLE k_int ADD CONSTRAINT ck CHECK (v > 0)", "ALTER TABLE ADD CONSTRAINT")`——ADD CONSTRAINT CHECK 自 Iter000（T1）放开，此断言自该时点起陈旧（干净 HEAD b545e30 stash 实测同败，Iter003 Review 并入记录在案；Iter004 时点该文件在回归批中仍红同因）。翻正方向：改 `expect_affected`（语句成功零数据面）+ 追加约束生效断言（违反写 `INSERT v = -1` → 23514 点名 `ck`、满足写通过）+（如该文件夹具允许）重开保持半断言；④ `foreign_key_test.rs:929-935`——ADD COLUMN FK 断言已随 Iter003 翻正（`expect_affected … REFERENCES p (id)` 空表 NULL 初值豁免成功在位；该文件 Iter001/003 批 7 passed）——核实保持。
  - **T14 差分面**：`tests/sql_differential_test.rs`（`#![cfg(feature = "network")]` 门）——RTsql（lib API `:memory:`）vs rusqlite in-memory，固定种子数据集、归一化行集（BOOL→0/1、f64 数值、稳定行排序）逐行比较；白名单条目结构 = 查询 ID + 分歧描述 + 原因分类 + 规避方式（现有条目如 `ORD-NULL-ORDERING`）；白名单外分歧使测试失败。RENAME 语义一致子集场景（S28）：建父表/子表（FK）/视图 → `ALTER TABLE … RENAME TO` → 旧名查询失败（42P01 面）、新名数据/约束/索引全语义、视图跟随可查询且结果一致、子表 FK 父名改写后引用检查照常、目标冲突拒绝——两侧行为对照（SQLite 现代 default `legacy_alter_table=off` 同样改写视图与子 FK 定义——场景选择 stay 在行为对照面，不比 DDL 文本）；分歧按白名单纪律分类，不静默。
  - **T14 legacy fixture 面**：`tests/fixtures/legacy/`（G1/G2 旧构建真实字节 + legacy dump 文本，README 载明样本来源与各样本预期结论，`tests/legacy_compat_test.rs` 运行时复制到临时目录打开/恢复断言）——本 change 的 FK 尾段（缺段读空）与 CHECK 约束节（MS63 既有）均按「旧行字节前缀 + 新段追加行尾」兼容读纪律，不触 legacy 样本字节面；T14 验证 = `legacy_compat_test` 批绿 + `git diff` 空于 `tests/fixtures/legacy/`（样本字节零改动）。
  - **T15 全量档批次**：执行时点实测 `ls tests/*.rs | wc -l` = **197**（Iter004 展开时点；T18 若新增文件则按执行时实际数）+ `--lib --bins` 单独一批；等分规则：文件名字典序、「剩余 ≤ 12 则取剩余，否则取 11」；逐批 `2>&1 | grep -E "^test result: "` 一步管道计数（冒号后带空格的行）；对账三件：批次表（每批退出码 + passed/failed/ignored）、覆盖对账（执行前后 `ls tests/*.rs | sort` diff——missing 0 / extra 0 / duplicate 0）、总数对账（对前一收尾基线差额逐项归因——本 change 基线为 MS66 收尾基线 + 各 Iteration 新增用例数，Act 按实际计数归因）。
- Code and Critical Path: T13 用例只新增测试（无产品改动——失效结构已由既有 bump 单点承载）；T14 改一处断言（`non_int_primary_key_test.rs:148-153`）+ 新增差分场景（`sql_differential_test.rs`，feature 门内）+ 三处核实保持（零改写，跑绿见证）；T15 纯验证执行。三个 task 无产品代码变更——本 Iteration 是对账与回归 Iteration（Map 纪律）。

**Task Definitions**

### T13: 计划缓存与 schema 版本失效对账（R14/S27）

- Requirement/Scenario: R14/S27（D14——结构承载：新臂全部路由既有 DDL 臂 bump 单点，无新增失效点）
- Depends on: None（目标面为 000–004 已交付臂；执行序在 006 之后不影响本 task 事实）
- Targets: `tests/prepared_statement_test.rs`（新增 `prepared_statement_replans_after_alter_evolution`）
- Current behavior: 各新 DDL 臂（ADD/DROP CONSTRAINT、RENAME TO、ADD COLUMN 带约束、CREATE TABLE 带 FK）执行后经既有臂 `bump_schema_version` 全清（成功与失败都清，`pipeline.rs:707`/`:677`）；该语义未被本 change 的逐臂验证以「预编译语句跨臂重规划」形态显式见证（各臂随 Iteration 先行覆盖的是语句级行为）。
- Required behavior: 预编译语句在各新臂执行后重执行透明反映新 schema——ADD CONSTRAINT 后新约束门生效、DROP CONSTRAINT 后门消失、RENAME TO 后旧名计划不复活（新名语义 + 旧名 42P01）、ADD COLUMN 带 UNIQUE 后新列唯一性生效；用例全绿即对账完成（结构承载不变式由代码现场背书，无产品改动）。
- Preserve: 产品代码零改动（本 task 只新增测试）；`bump_schema_version` 时序与其注释语义零触碰；既有 prepared_statement/plan_cache 用例零触碰。
- Forbidden: 不为对账新增失效点、判定层或身份机制；不改 pipeline 臂结构。
- First test: `tests/prepared_statement_test.rs` 新增 `prepared_statement_replans_after_alter_evolution`——变更前先跑应 GREEN（结构已交付，本用例是见证非缺陷复现；若 RED 即真实缺陷，按阻塞交接返回 Plan）。命令：`cargo test --test prepared_statement_test prepared_statement_replans -- --test-threads=1`。
- GREEN condition: 同用例 GREEN（逐臂断言如 Required behavior）。
- Verification: First test 命令退出码 0 + 该文件既有用例同批全绿。
- Stop when: 任一臂重执行未反映新 schema（真实失效缺口）——阻塞交接返回 Plan（按并入纪律评估 repair 或增补 Iteration）。

### T14: 差分白名单、legacy fixture 与断言翻正清单（R16/S28 半面）

- Requirement/Scenario: R16/S28（RENAME 差分对照 + legacy fixture + 四处翻正清单）
- Depends on: T13（同 Iteration 内顺序执行；无产物依赖——事实独立）
- Targets: `tests/non_int_primary_key_test.rs:148-153`（翻正）、`tests/sql_differential_test.rs`（新增 RENAME 差分场景）、`tests/alter_table_test.rs` 与 `non_int_primary_key_test.rs:137-146`、`foreign_key_test.rs:929-935`（核实保持——跑绿见证，零改写）
- Current behavior: ③ 号断言仍期望 ADD CONSTRAINT CHECK 被拒绝（陈旧——语句现成功，该文件跑 16/17）；差分测试无 RENAME 场景；legacy fixture 与 ①②④ 号为已交付翻正/既有状态。
- Required behavior: ③ 翻正为 `expect_affected` 成功 + 约束生效断言（违反写 23514 点名 `ck`、满足写通过；如夹具允许加重开保持）；差分文件新增 RENAME 语义一致子集场景（父/子 FK/视图 → RENAME → 旧名失败/新名全语义/视图跟随/冲突拒绝，双侧对照，白名单外分歧即失败）；`legacy_compat_test` 批绿 + `tests/fixtures/legacy/` git diff 为空；①②④ 经批内跑绿核实保持。
- Preserve: 既有差分场景与白名单条目零触碰（新增场景不改既有归一化与白名单结构）；既有差分子集边界纪律（类型门、排序、LIKE 等头注边界）不越；legacy fixture 字节零改动；①②④ 零改写。
- Forbidden: 不为对照一致性修改产品行为（分歧只能白名单化或调整场景到一致子集）；不改差分测试的 feature 门与归一化内核；不迁移 legacy 样本。
- First test: 翻正③——`cargo test --test non_int_primary_key_test -- --test-threads=1`：变更前 16/17（③ 现存败 = 变更前真实观察，沿 Iter003/004 结论）；翻正后同命令 17/17 GREEN。差分场景：`cargo test --test sql_differential_test -- --test-threads=1`（feature 门开）新增场景 GREEN。
- GREEN condition: ③ 翻正后该文件全绿；差分新增场景 GREEN 且既有场景全绿；legacy 批绿 + fixture diff 空；①②④ 所在文件批内全绿。
- Verification: 上述命令退出码 0 + Iteration Verification 的对应批次。
- Stop when: RENAME 场景在 rusqlite 侧出现非白名单可分类的行为分歧（场景超出语义一致子集且无法收敛）——阻塞交接返回 Plan 重选场景集。

### T15: M19 分批串行全量回归（R16/S28 收尾档）

- Requirement/Scenario: R16/S28（全量档收尾——本 change 新增 FK 目录尾段与 `TableRename` WAL 记录类型触 catalog 格式与 WAL 帧面，全量档情形一）
- Depends on: T13、T14（全量在其后——翻正与新场景进入全量计数）；Iteration 006 accepted（Depends on 扩入——T18 修复面纳入覆盖）
- Targets: 全部 `tests/*.rs` + `--lib --bins`（按 `.agents/runbooks/m19-batched-full-regression.md` 配方执行）
- Current behavior: 各 Iteration 受影响回归集全绿在案（000–004）；无本 change 全量结论。
- Required behavior: 等分批次串行全量——每批退出码 0、failed 0；批次表 + 覆盖对账（missing 0 / extra 0 / duplicate 0）+ 总数对账（对 MS66 收尾基线 2171/0/2〔该基线对当时工作区有效，已失效——Act 按 runbook 归因纪律用实际新增用例数归因差额〕）。
- Preserve: runbook 配方零偏离（批内 `--test-threads=1`、批间顺序、一步管道计数、无判定层）；不改任何测试与产品代码（纯执行——T13/T14 交付后）。
- Forbidden: 不为全量新增脚本、封装命令或判定层；不并行批次；不为缩短耗时恢复并行。
- First test: 第 1 批（`cargo test --lib --bins -- --test-threads=1`）——先行执行见证配方可用。
- GREEN condition: 全部批次 0 failed + 三件对账齐全。
- Verification: 批次表逐批记录（runbook 步骤 3 形态）。
- Stop when: 任一批 failed——按失败域归因（T18 修复面 → 006 diagnostic boundary；其余 → 对应 Iteration diagnostic boundary），阻塞交接不掩盖。

**Invariants**

- 本 Iteration 无产品代码变更（对账与回归 Iteration——Map 纪律「收口不混功能改动」）。
- M19 纪律全程：`--test-threads=1`、批间顺序、等分批次、无判定层。
- 差分白名单纪律：白名单外分歧即失败，分歧必须分类记录，不静默。
- 既有验证结论沿用纪律：000–004 各批结论按来源沿用（HEAD 覆盖未失效部分），本 Iteration 只补未覆盖面（差分场景、翻正③、全量）。

**Acceptance**

- S27（R14）：预编译语句跨四新臂透明重规划用例 GREEN——旧计划不复活见证。
- S28 半面（R16）：RENAME 差分场景无白名单外分歧；legacy fixture 期望保持（批绿 + 字节 diff 空）；四处清单核清（③ 翻正绿、①②④ 核实保持）。
- S28 收尾档（R16/T15）：M19 全量每批 0 failed + 批次表 + 覆盖对账 + 总数对账。
- 映射：R14→T13、R16→T14/T15（RTM 行在案：`prepared_statement_replans_after_alter_evolution` Iteration 005 对账 + `rename_sqlite_differential_consistent_subset` + M19 批次表——First test 名与落点本轮定稿）。

**Verification**

- 逐 scenario 最简直接判定（串行 `--test-threads=1`）：
  - T13：`cargo test --test prepared_statement_test -- --test-threads=1`（退出码 0）。
  - T14：`cargo test --test non_int_primary_key_test -- --test-threads=1` + `cargo test --test sql_differential_test -- --test-threads=1`（feature 门开）+ `cargo test --test legacy_compat_test -- --test-threads=1` + `git diff --stat tests/fixtures/legacy/`（空输出）。
  - T15：按 runbook 全量批次（执行时实际文件数等分；`--lib --bins` 首批）。
  - 收尾验证分级：**全量档**（T15 即全量执行本身；T13/T14 目标批已含其中）。
- 失败含义：按失败域归因（差分分歧 → 差分场景边界；翻正失败 → 翻正清单；全量批次失败 → 对应 Iteration 的 Diagnostic boundary），阻塞交接不掩盖。

**Gate 2 Readiness**

PASS——Step 5 十一项审查逐项通过：无 TBD/TODO（批次划分按 runbook 确定性算法在执行时计算——197 为 Iter004 时点实测数，执行时以实际 `ls` 为准，属 runbook 既有纪律非未知项；RENAME 差分场景集已定语义一致子集清单，SQLite 侧行为差异的处置路径〔白名单或收敛场景〕有明确纪律）；无未批准需求裁剪（R14/R16 全覆盖——S27/S28 各半面映射在 Acceptance）；tasks/design 一致（T13/T14/T15 ↔ Iteration 005 Map ↔ D14/R16；T14 四处清单与 tasks.md T14 行同源）；Current-State Evidence 全部来自 `03af043` 现场（bump 单点行号、四处清单逐处现场状态与验证背书来源、差分文件结构、legacy fixture 纪律、runbook 规则、197 实测数）；任务执行依据完整（三 task 的 Targets/Current-Required/Preserve/Forbidden/First test/GREEN/Stop when 齐备——T15 为纯执行任务，First test = 首批执行）；调用者与测试入口已定位（prepared_statement_test 差分文件 legacy 文件均在案）；无无关范围（无产品改动、白名单结构重写排除、文档同步排除）；Iteration Map 一致（005 Depends on 已扩入 006，执行序 006 → 005 载明）；只读本 Cycle 即可执行（全部事实在 Investigation Facts 正文）；非实质未知项入 Risks and Notes（SQLite 侧场景收敛细节、全量差额归因的具体计数）；验证直接证明目标行为（真实入口测试 + runbook 配方计数），无身份证明机制与判定层。批准来源：autopilot 按用户 goal 派发（「处理遗留事项，然后继续做 ms65 吧，要求不变」；收口 Iteration 展开与 Depends on 扩入为派发指令载明的正常推进），Gate 2 批准随派发注入（检查标准不降低）。Persisted Evidence：none（默认省略——Act Response 承载批次表与对账）。

**Risks and Notes**

- 差分场景的 SQLite 侧行为差（视图跟随开关、FK 引用跟随）由语义一致子集选择承载；若实测出现不可分类分歧，按 Stop when 阻塞交接，不静默白名单化。
- 全量总数对账的基线：MS66 收尾基线（2171/0/2）对本工作区已失效，差额归因按 runbook 纪律以「新增文件用例数 + 既有文件增量」逐项归因——具体计数以执行时实际为准，非实质未知。
- T18（006）若在执行中返回 Plan 或阻塞，本 Iteration 的执行顺延（Depends on 未满足），已展开的 Cycle 文件不失效。
- `sql_differential_test` 的 `#![cfg(feature = "network")]` 门：执行命令需在 feature 门开启的既有命令形态下运行（沿该文件既有执行方式，Act 按文件头注确认命令）。
- Runbook 候选交接（来自 Iter004 Act Response Experience Candidates）：「目录提交点两相刷盘中途崩溃」夹具配方——已由 Act 在 Act Response 交接，本 Iteration 不处置（experience-recorder 按用户指令收录）。

## Act Response

- Status: reported

### T13：计划缓存与 schema 版本失效对账（R14/S27/D14）——见证交付

**实际改动**

- `tests/prepared_statement_test.rs`（+109，纯新增一个用例，既有 14 用例零触碰）：新增 First test `prepared_statement_replans_after_alter_evolution`（名与 RTM 一致）——臂前 prepare（`INSERT INTO t VALUES (?, ?)` 与 `SELECT * FROM t`），逐臂 DDL 后重执行同一预编译语句：
  - ADD CONSTRAINT 臂：满足写通过；违反写经臂前计划 23514 点名 `ck`（旧语义不复活）；违反写零副作用。
  - DROP CONSTRAINT 臂：先前被拒值经同一预编译语句通过（移除语义生效）。
  - RENAME TO 臂：旧名计划重执行 42P01 且与直接执行错误面一致（旧计划不复活）；新名 prepare 可用且语义生效。
  - ADD COLUMN 带 UNIQUE 臂：臂前 SELECT 计划重执行反映新列（三列）；新列唯一性拒绝重复值。
- 产品代码零改动（计划 Preserve：失效结构由既有 `bump_schema_version` 单点承载，用例为对账见证非缺陷复现）。

**First test 结果**

变更前首跑 GREEN（1 passed, exit 0）——见证形态如 Plan 预期（若 RED 即真实缺陷的分支未触发）；整文件批 15 passed / 0 failed（14 既有 + 1 新增）。

### T14：差分白名单、legacy fixture 与断言翻正清单（R16/S28）

**实际改动（本 Cycle 工作区 3 文件 +267/−8）**

- 翻正③（唯一现存陈旧项）：`tests/non_int_primary_key_test.rs`——`expect_error(… "ALTER TABLE ADD CONSTRAINT")` 陈旧拒绝断言替换为 `expect_affected(…, 0)` 成功零数据面 + 违反写 `INSERT INTO k_int VALUES (2, -1, NULL)` 断言 `23514` 与消息点名 `'ck'` + 满足写 `INSERT INTO k_int VALUES (3, 2, NULL)` 通过（`expect_affected(…, 1)`）；同步更新两处行内注释（翻正的必要后果，原「翻正归收口 T14」待办语义消除）。
- 差分场景：`tests/sql_differential_test.rs`（+137，纯新增一节）——`rename_sqlite_differential_consistent_subset`（名与 RTM 一致）：REN_SEED（父表 + 二级索引 + 子表 inline FK + 视图）双引擎同文灌入 → RENAME TO 双侧成功 → 旧名查询双侧失败（RTsql 侧断言 42P01）→ 新名数据/索引行集对照（`REN-DATA`/`REN-INDEX`）→ 新名 PK 重复双侧拒绝 → 视图跟随行集对照（`REN-VIEW`）→ rename 后写入视图过滤面保持（`REN-VIEW-FILTER`）→ 子表 FK 缺父双侧拒绝/满足写双侧通过（`REN-CHILD`）→ 目标冲突（基表名/视图名）双侧拒绝 → 冲突拒绝零副作用（`REN-AFTER-CONFLICT`）。行集对照全部走共享 `diff_one` 通道，白名单外分歧即失败。
- 核实保持①②④（零改写，跑绿见证）：① `alter_table_test` 21 passed、② `non_int_primary_key_test:137-146`（同文件翻正后批内全绿）、④ `foreign_key_test` 7 passed。
- legacy fixture：`legacy_compat_test` 16 passed + `git diff --stat tests/fixtures/legacy/` 空输出（样本字节零改动）。

**变更前真实观察（翻正③，2026-12-06 本会话实跑）**

`cargo test --test non_int_primary_key_test -- --test-threads=1` → **16 passed / 1 failed**，唯一失败 = ③ 所在 `create_table_all_keyable_types_accepted`（ADD CONSTRAINT CHECK 语句现已成功，陈旧 `expect_error` 断言失败）——与 Iter003/004 沿用结论一致，实际行为与新行为相符确认后才翻正。翻正后同命令 **17 passed / 0 failed**（即翻正即 GREEN，一次通过，无重试）。

**差分结果**

RENAME 场景首跑 GREEN，**零分歧、白名单零新增**（`KNOWN_DIVERGENCES` 保持唯一既有条目 `ORD-NULL-ORDERING`）；整文件批 15 passed / 0 failed（14 既有场景 + 1 新增）——S28 半面「语义一致子集内无白名单外分歧」达成。SQLite 侧 `PRAGMA foreign_keys = ON` 为场景配置（每连接默认 OFF，RTsql 默认强制——对齐引用检查面，头注载明，非归一化放宽）；既有 feature 门、归一化内核、白名单结构零触碰。

### T15：M19 分批串行全量回归（R16/S28 收尾全量档）

**执行配方（runbook `m19-batched-full-regression.md` 零偏离）**

- 执行时点实测 `ls tests/*.rs | wc -l` = **197**（与 Plan Investigation Facts 一致）；等分批次规则：B = ceil(197/12) = 17，前 7 批各 11 + 后 10 批各 12（7×11 + 10×12 = 197），`--lib --bins` 单独成首批——**18 批**。批内 `--test-threads=1`，批间严格串行，逐批一次独立调用，计数一步管道（`grep -E "^test result: "`，冒号后带空格模式）。

**批次表（逐批 cargo 退出码 + passed/failed/ignored 实数，2026-12-06 本会话真实运行）**

| 批 | 目标 | 退出码 | passed | failed | ignored |
|---|---|---|---|---|---|
| B00 | `--lib --bins`（lib + bins 两行） | 0 | 619 + 0 | 0 | 1（lib 长期测量用例） |
| B01 | add_column_constraint … btree_merge（11） | 0 | 144 | 0 | 0 |
| B02 | btree_scale … check_command（11） | 0 | 97 | 0 | 0 |
| B03 | checkpoint_command … connection_limit（11） | 0 | 268 | 0 | 2（cli_test 长期 #[ignore]） |
| B04 | constraint_enforcement … ddl_catalog_transactional（11） | 0 | 153 | 0 | 0 |
| B05 | ddl_crash_recovery … diagnostics_wait（11） | 0 | 125 | 0 | 0 |
| B06 | dml_tombstone … file_header（11） | 0 | 176 | 0 | 0 |
| B07 | file_storage_io … hash_join_build_side（11） | 0 | 93 | 0 | 0 |
| B08 | import_input_surface … join_output_resolution（12） | 0 | 95 | 0 | 0 |
| B09 | join_reorder … mvcc_abort（12） | 0 | 91 | 0 | 0 |
| B10 | mvcc_commit … non_int_unique_constraint（12） | 0 | 84 | 0 | 0 |
| B11 | order_by_alias_sort … plan_exec（12） | 0 | 153 | 0 | 0 |
| B12 | planner … recovery_error_surface（12） | 0 | 244 | 0 | 0 |
| B13 | recovery_replay_convergence … schema_persistence（12） | 0 | 113 | 0 | 0 |
| B14 | secondary_index_equality … statement_cancellation（12） | 0 | 158 | 0 | 0 |
| B15 | storage … table_manager（12） | 0 | 163 | 0 | 0 |
| B16 | table_statistics … visibility（12） | 0 | 168 | 0 | 0 |
| B17 | wal_auto_checkpoint … write_type_conformance（12） | 0 | 108 | 0 | 0 |

无任何一批失败，无复核、无重跑、无筛选重试；每批退出码 0、摘要行 failed 0。

**三件对账**

1. **批次表**：如上，18 批齐全（B00 产出 2 条摘要行 = lib + bins；文件批各产出与目标数相等的 1 条）。
2. **覆盖对账**：执行前后 `ls tests/*.rs | sort` 的 `diff` 为空——**missing 0 / extra 0 / duplicate 0**（197 文件各恰好一次：11×7 + 12×10 = 197 算术自洽）。
3. **总数对账**：两口径——**198 个测试目标**（197 文件 + lib/bins 一批）/ **199 条 `test result:` 行**（197 文件各一条 + lib + bins）；合计 **3052 passed / 0 failed / 3 ignored**。基线 2171/0/2 对本工作区已失效（Plan Risks 在案），按 runbook 基线失效纪律以实际计数逐项归因：
   - **本 change 贡献 +41**（基点 master `8de9e69` → 本 Cycle 工作区，按 `#[test]`/`#[tokio::test]` 逐文件计数）：新增测试文件 4 个共 31 例（add_column_constraint 3 + alter_constraint_evolution 11 + foreign_key 7 + rename_table 10）+ 既有测试文件净增 3（alter_table_test −1〔两陈旧 ADD COLUMN 拒绝断言移出〕、ddl_layout_publication_test +1〔T17〕、non_int_unique_constraint_test +1、prepared_statement_test +1〔T13 本 Cycle〕、sql_differential_test +1〔T14b 本 Cycle〕；non_int_primary_key_test 0——翻正在既有用例内改写，用例数不变）+ src 单元测试 +7（check.rs +2〔T18〕、rewrite.rs +4〔新增文件〕、wal/record.rs +1〔TableRename 记录类型〕）。
   - 其余差额 +840（3052 − 2171 − 41）属基线时点之后、本 change 基点之前并入 master 的其他 change 交付，不在本 change 归因范围（git 历史承载）。
   - ignored 3 = lib `contiguous_dirty_page_write_measure`（长期测量用例，Iter000 执行记录在案）+ cli_test `calibration_recovery_time`/`diagnostic_wal_parse`（runbook 记载长期 #[ignore]）——均与本次改动无关。

**Gate 3 自检发现与处置**

- 全量 diff 阅读（3 文件 +267/−8，本 Cycle 全部改动）：三处改动均落在 Task Definition Targets 内——prepared_statement_test +109 纯新增一节（既有 14 用例零触碰，批内 15/15 见证）、sql_differential_test +137 纯新增一节（既有场景/白名单/归一化零触碰，批内 15/15 见证）、non_int_primary_key_test +21/−8 仅③断言块与两处行内注释；产品代码、pipeline 臂结构、`bump_schema_version` 时序零触碰（src/ 不在 diff）。
- 不变量逐项核实：收口 Iteration 零功能改动 ✓（diff 无 src 文件）；M19 纪律全程（串行、等分、无判定层——计数只用一步通用管道）✓；差分白名单纪律（零静默白名单化，零新增条目）✓；既有验证结论沿用（000–004/006 各批按来源沿用，本 Iteration 只补差分场景、翻正③、全量三面）✓。
- Forbidden 逐项核实：无为对账新增失效点/判定层/身份机制；无为对照一致性修改产品行为；未改差分 feature 门与归一化内核；未迁移 legacy 样本。
- 静态检查：`cargo check --all-targets` 0 error；警告仅既有无关文件（caller_operation_test unused import ×2、wal_pair_integrity_test `open_ok` never used——与 Iter006 Response 记载的既有集合一致），本 Cycle 三个触面文件零警告。
- 遗留 Minor 问题：none。
- 表面问题（命名、局部结构）留 Plan Review 终审。

**与计划的偏差（3 项，均非实质，执行依据范围内处理）**

1. **翻正③现场行号漂移**：Plan Investigation Facts 记 `non_int_primary_key_test.rs:148-153`，现场（HEAD `085fa22`）为 146–151——内容锚点唯一（`ALTER TABLE k_int ADD CONSTRAINT ck CHECK (v > 0)` + needle `"ALTER TABLE ADD CONSTRAINT"`），可直接定位，属 Iter004 时点后的行号漂移。
2. **翻正③可选重开保持半断言未取**：Plan 允许「如该文件夹具允许」——该文件全部用例为单次 `Database::open`、无重开先例，引入重开形态属夹具扩展而非断言翻正的必要内容；约束重开持久性由 `alter_constraint_evolution_test` 既有重开臂（S2 close 重开保持，Batch B01 本批 11 passed 见证）承载，本处不重复。
3. **T13 新用例落点形态**：Plan 场景清单要求四臂逐断言，实际用例把「ADD CONSTRAINT 后新约束门面」见证为臂前预编译 INSERT 计划重执行被 23514 拦截（比直接执行断言更强——直接见证「臂前旧计划重执行透明反映新 schema」本体），RENAME/ADD COLUMN/DROP CONSTRAINT 臂形态与计划清单逐一对应；落点、命令、名与 RTM 一致。

**验证命令与实际结果（全部串行 `--test-threads=1`，2026-12-06 本会话真实运行）**

- T13：`cargo test --test prepared_statement_test prepared_statement_replans -- --test-threads=1` → 1 passed（首跑 GREEN）；整文件 → **15 passed / 0 failed**。
- T14 翻正：`cargo test --test non_int_primary_key_test -- --test-threads=1` → 变更前 **16/1**（③ 陈旧败）→ 翻正后 **17/0**。
- T14 差分：`cargo test --test sql_differential_test rename_sqlite -- --test-threads=1` → 1 passed（首跑 GREEN，零分歧零新增白名单）；整文件 → **15 passed / 0 failed**。
- T14 核实保持：alter_table_test **21/0**、foreign_key_test **7/0**、non_int_primary_key_test **17/0**（②随翻正批）。
- T14 legacy：`cargo test --test legacy_compat_test -- --test-threads=1` → **16/0**；`git diff --stat tests/fixtures/legacy/` → 空输出。
- T15：18 批批次表如上，合计 **3052 / 0 / 3**；覆盖对账 diff 空；总数对账与归因如上。
- T13/T14 目标批已含于全量（T15 全量档覆盖）：B12 含 prepared_statement_test 15、B10 含 non_int_primary_key_test 17、B14 含 sql_differential_test 15、B09 含 legacy_compat_test 16、B01 含 alter_table_test 21、B07 含 foreign_key_test 7——批量与定向批完全一致（同 HEAD、同工作区，无中途改动）。

**Persisted Evidence**

- none（维持计划设定；批次表与三件对账已在本 Response 正文，全部命令单步可复现）。

**Experience Candidates**

- None（M19 执行沿既有 runbook 零新形态；无范围外实质缺陷观察——全量 18 批零失败，无新增 Runbook/Issue 候选）。

**未解决问题**

- none（本 change 最后一个 Iteration 的收口三面全部达成；S27/S28 各半面与全量档 Acceptance 全部满足，等待 Plan Review 终审）。

## Plan Review

- Review Result: accepted

**独立检查范围与来源**

- 增量 `085fa22..727ccc5` 全量阅读（4 文件 +381/−8：`prepared_statement_test.rs` +109、`sql_differential_test.rs` +137、`non_int_primary_key_test.rs` +21/−8、本 Cycle 文件 +114）；上下文产物与代码——runbook `m19-batched-full-regression.md`（等分批次规则/覆盖与总数对账/基线失效纪律/一步管道计数）、`sql_differential_test.rs` 头注与白名单结构、`Cargo.toml`（default features）、src 侧 FK 强制面、proposal R14/R16/S27/S28、tasks/design、全部 Cycle 状态行、主仓库 MS66 milestone Status（只读核对基线出处）。工作区 HEAD=`727ccc5` 干净——被覆盖代码自 Act 运行后未变化，重跑情形不命中，全部验证按来源沿用，本 Review 未重跑任何已通过验证。

**Findings**

- **F-1（五项重点核对全部成立，独立读码/复算核实）**：
  ① **T14 翻正③成立**——diff 独立阅读：陈旧 `expect_error(…, "ALTER TABLE ADD CONSTRAINT")` 断言替换为 `expect_affected(…, 0)` 成功零数据面 + 违反写 `INSERT INTO k_int VALUES (2, -1, NULL)` 双断言（`sqlstate == 23514` 点名 + 消息含 `'ck'`）+ 满足写 `INSERT INTO k_int VALUES (3, 2, NULL)` `expect_affected(…, 1)`；两处行内注释同步更新（原「翻正归收口 T14」待办语义消除，属翻正必要后果）。断言面与 Plan Required behavior（`expect_affected` + 23514 点名 `ck` + 满足写通过）逐项一致。翻正前实跑 16/1（唯一失败 = ③ 陈旧 `expect_error`）为 Act 本会话真实观察，与 Iter003/004 在案结论（干净 HEAD `b545e30` stash 实测同败、Iter004 回归批仍红同因）一致；翻正后 17/0 与 B10 批内计数一致；②号（137-146 ADD COLUMN PK/UNIQUE 断言）在 diff 上下文在场未触碰，①④号文件批绿（21/0、7/0）见证保持——四处清单核清。
  ② **T13 见证语义成立**——新用例全文独立阅读：臂前 `prepare`（INSERT + SELECT）→ 四臂逐一重执行同一预编译语句：ADD CONSTRAINT 臂（满足写通过 + 臂前计划违反写 23514 点名 `ck` + `after_gate` 行数断言零副作用）、DROP CONSTRAINT 臂（先前被拒值 −7 经同一计划通过 = 移除语义经旧计划生效）、RENAME TO 臂（旧名计划 42P01 且 `error_message` 与直接执行逐字相等 = 旧计划不复活且错误面同源；新名 `prepare` 语义生效）、ADD COLUMN UNIQUE 臂（臂前 SELECT 计划重执行反映三列 = 透明重规划本体 + 新列唯一性拒绝重复值）。「臂前预编译计划跨新臂重执行被 23514 拦截/透明反映新 schema」直接见证 R14/S27 的失效对账本体，形态强于 Plan 场景清单的直接执行断言（Guidance 授权更强形态）；缓存计划半面由既有 plan_cache/pipeline 面在全量批次覆盖（Plan Context 载明）。First test GREEN-first 与 Task Definition 预期（见证非缺陷复现，RED 即真实缺陷的分支未触发）一致；整文件 15 = 14 既有 + 1 新增（属性计数独立复核：14 `#[tokio::test]` + 1 flavor 变体）。
  ③ **差分场景配置诚实性成立**——场景头注载明 `PRAGMA foreign_keys = ON` 为 SQLite 侧场景配置（每连接默认 OFF，RTsql 默认强制——非归一化放宽）；独立核实 RTsql 侧无 PRAGMA 语句通道、FK 门为无条件强制（`ForeignKeyGate` 无开关），GREEN 运行本身（orphan insert 双侧拒绝断言）即 RTsql 强制的行为见证。`KNOWN_DIVERGENCES` 保持唯一既有条目 `ORD-NULL-ORDERING`（diff 零新增白名单条目）；既有场景/归一化内核/feature 门零触碰（diff 纯新增一节）；`#![cfg(feature = "network")]` 且 network 在 default features（`default = ["cli", "network", "crypto"]`），既有执行方式成立。场景面与 proposal S28 定义逐项对应（旧名失败/新名数据与索引/PK 重复拒绝/视图跟随/rename 后写入过滤面/子表 FK 照常/目标冲突拒绝/冲突零副作用），行集对照全部走共享 `diff_one` 通道。
  ④ **全量批次与对账复算全部成立**——(a) 等分规则独立复算：runbook 等分规则（MS36 D10 形态）B = ceil(197/12) = 17，前 (B×12−N)=7 批各 11 + 其余 10 批各 12 = 197 ✓，与批次表 B01–B07/B08–B17 分组一致；+ B00 lib/bins = 18 批 ✓。(b) 批边界独立抽查：字典序位置 11 = `btree_merge`（B01 末）、22 = `check_command`（B02 末）、67 = `file_storage_io`（B07 首）、77 = `hash_join_build_side`（B07 末）、78 = `import_input_surface`（B08 首）、89 = `join_output_resolution`（B08 末）、90/101 = `join_reorder`/`mvcc_abort`（B09）、102/113 = `mvcc_commit`/`non_int_unique_constraint`（B10）、126/137 = `planner`/`recovery_error_surface`（B12）、150/161 = `secondary_index_equality`/`statement_cancellation`（B14）——与批次表逐批吻合。(c) 算术复算：文件批 passed 合计 2433 + lib 619 = 3052 ✓；ignored = lib 1 + cli_test 2 = 3 ✓；目标/摘要行两口径 198/199 ✓（runbook 载明两数各自成立的同型）。(d) **+41 归因独立复算恰好成立**：属性计数（`#[test]`/`#[tokio::test]` 同法同基）`8de9e69` → HEAD 增量恰 41，逐文件分解与 Act 清单逐项一致——新文件 4 个 31 例（add_column_constraint 3 + alter_constraint_evolution 11 + foreign_key 7 + rename_table 10）、既有净增 3（alter_table −1、ddl_layout_publication +1、non_int_unique +1、prepared_statement +1、sql_differential +1、non_int_primary_key 0——翻正在既有用例内改写）、src +7（check.rs +2、rewrite.rs +4、wal/record.rs +1）。**基点之后交付全部计入本 change 的核实成立**：worktree 自 `8de9e69` 分叉，其后全部提交属本 change ⇒ 基点态总量 = 3052 − 41 = 3011；`+840`（3011 − 2171）全部落在基线时点 → 基点区间的 master 侧，属其他 change 交付（git 历史承载）——归因结构正确。旁证：base 197 文件 = MS66 收尾 193 文件 + 本 change 恰好 4 个新测试文件。
  ⑤ **三件对账与 runbook 纪律成立**——批次表 18 批逐批退出码 0 + failed 0（Act 2026-12-06 本会话真实运行，按来源沿用）；覆盖对账 diff 空 = missing 0 / extra 0 / duplicate 0（197 文件各恰一次）；总数对账按 runbook 基线失效纪律以实际计数逐项归因（不为对上基线调整判据），ignored 3 项归因在案（lib 长期测量 + cli_test 长期 `#[ignore]` ×2，与改动无关）；批内 `--test-threads=1`、批间顺序、等分批次、一步通用管道计数（`grep -E "^test result: "`）、无复核无重跑（首跑全绿无失败复核场景）、无判定层、无身份机制——runbook 配方零偏离。T13/T14 目标批已含于全量的声明经批内文件归属抽查成立（alter_table∈B01、foreign_key∈B07、legacy_compat∈B09、non_int_primary_key∈B10、prepared_statement∈B12、sql_differential∈B14，同 HEAD 同工作区）。
- **F-2（Act 偏差 3 项复核，全部非实质）**：(1) 翻正③现场行号 146–151 vs Plan 记载 148–153——**现状变化**（Iter004 时点后行号漂移），内容锚点唯一可直接定位，非阻塞。(2) 可选重开保持半断言未取——Plan「如该文件夹具允许」条款内的合理裁量：该文件无重开夹具先例，引入重开属夹具扩展非断言翻正必要内容，重开持久性由 `alter_constraint_evolution_test` 既有重开臂承载（B01 批内 11 passed 见证），不重复建设；非阻塞。(3) T13 见证形态取强——Guidance 落点准绳授权更强形态，落点/命令/名与 RTM 一致；非阻塞。偏差分类：现状变化 1、执行依据条款内裁量 2；无 Plan 错误、无 Act 偏离需要返工。
- **F-3（本轮 Review 新增非阻塞 Minor 1 条，Plan 文档精度，不涉代码）**：Plan Context T15 与 Act Response 将基线 2171/0/2 标注为「MS66 收尾基线」——与在案记录不符：runbook 载明 2171/0/2 是 MS34 收尾实例（2026-10-24，134 目标）的数字；主仓库 MS66 milestone Status 只记「18 批（B00–B17）0 failed，193 文件对账 0/0/0」，未记 passed 总数，属 Plan 起草时的数字引用错位（**Plan 错误**——文字标注精度）。不影响归因结论：Plan 自身已声明该基线对本工作区失效、Act 按 runbook 失效纪律走实际计数逐项归因，+41/+840 链条与基线数值无关（任何基线数字下「其余差额属基点之前其他 change」的归因都成立，见 F-1④ 的分支点论证）。不值得为文档精度返工，留档；收尾后如需精确基线可由 git 历史与 runbook 实例表复原。
- **F-4（change 结构自检，逐项成立）**：(1) **文件齐全**——Map 全部 7 个 Iteration（000–006）目录与 Cycle 文件在案（000 含 001-rework、002 含 001-rework，共 12 文件），无缺失。(2) **Review Result 与流程状态一致**——000-initial accepted、000-rework accepted、001 accepted、002-initial rework-required（其后 002-rework accepted 完成 Iteration 002，链路一致）、003 accepted、004 accepted、006 accepted、005 Act `reported` + 本 Review 前 `pending`；无悬空 pending、无冻结后改写痕迹。(3) **tasks 状态与实际完成一致**——T1–T12、T16–T18 由 accepted Iteration 承载；T13/T14/T15 本 Cycle 全部交付；RTM R1–R19 全部有 Task 与 First test 映射且 First test 实际存在（R14 → `prepared_statement_replans_after_alter_evolution`、R16 → `rename_sqlite_differential_consistent_subset` + M19 批次表，均在本 Cycle diff/Response 在案）；无 Missing、无 Simplified。(4) **design 与已实现行为一致**——本 Cycle 零产品改动（diff 无 src 文件，收口不混功能改动不变式成立），design D14（结构承载 + T13 见证验证）与 D 风险 5（差分语义一致子集、分歧按白名单纪律不静默）与本 Cycle 交付面逐条对应；此前 Iteration 的 design 一致性由各自 accepted Review 在案。(5) tasks.md 的 Iteration Plan、平衡审计、RTM 与全部 Cycle 产物交叉一致。

**Evidence**

- 本 Review 独立检查：`git diff 085fa22..727ccc5` 全量阅读；`ls tests/*.rs | sort` 197 文件与批边界位置抽查（11 个边界位置）；测试属性计数复算（base `8de9e69` 与 HEAD 同法对比，逐文件 delta 与 Act 归因逐项核对）；目标文件批内归属抽查（6 文件位置号）；白名单条目 grep（`KNOWN_DIVERGENCES` 唯一条目）；`Cargo.toml` default features；src 侧 `PRAGMA`（零命中）与 FK 门（`ForeignKeyGate` 无条件）读码；全部 Cycle 文件 Status/Review Result 行 grep；runbook 全文；主仓库 `.agents/docs/milestones/MS66-non-int-key-encoding.md` Status 只读核对（基线出处）。
- 验证按来源沿用（Act Response 2026-12-06 本会话真实运行，HEAD=`727ccc5` 即 Act 提交且工作区干净、覆盖未失效）：T13 首跑 GREEN + 整文件 15/0；T14 翻正前 16/1 → 翻正后 17/0；差分首跑 GREEN 零分歧零新增白名单 + 整文件 15/0；legacy 16/0 + fixture diff 空；M19 全量 18 批合计 3052/0/3 + 覆盖对账空。本 Review 未重跑任何已通过验证，未发现可疑结论或覆盖失效，无定向审计触发情形。
- Issue 候选只报告不登记：无新增实质缺陷候选（全量 18 批零失败、差分零白名单外分歧）。Runbook 候选：无新增（M19 沿既有配方零新形态）。

**Follow-up Decision**

接受：S27/S28 全部 Acceptance 达成——预编译语句跨四新臂透明重规划见证 GREEN（旧计划不复活：42P01 同面 + 23514 拦截 + 移除/加列语义经旧计划生效）；RENAME 差分语义一致子集零白名单外分歧、白名单零新增；legacy fixture 批绿 + 字节 diff 空；四处旧拒绝面清单核清（③ 翻正绿、①②④ 保持）；M19 全量档 18 批 0 failed + 批次表 + 覆盖对账（0/0/0）+ 总数对账（+41 本 change 逐项归因精确成立、+840 基点前其他 change 归因结构成立）。偏差 3 项非实质，F-3 一条文档精度 Minor 留档，无 Acceptance Gap，无需当前 Cycle 修复。**Review Result: accepted——Iteration 005 完成。** Next Iteration: None——Map 全部 7 个 Iteration（执行序 000→001→002→003→004→006→005）accepted 在案，**本 change 具备收尾条件**。收尾交接（用户审计本 Review 后按指令执行，本 Review 不实施）：(a) **docs-maintainer**——主分支上 MS65 milestone Status → completed（交付四能力 + 并入缺陷修复 T16/T17/T18 + 全量档 18 批 3052/0/3 收尾）、tasks.md 依赖图与 milestone Status 同步、SNAPSHOT 按收尾流程同步，change 目录 `git rm` + `--no-ff` merge 回 master + 删分支（收尾授权覆盖 merge）；(b) **experience-recorder**（按用户指令处置）——缺陷登记/关闭清单终态：首列 UNIQUE 登记缺陷（Iter003 T16 修复，含 UPSERT 仲裁面修订）、陈旧断言 ×4（Iter003/005 翻正）、CHECK 刷盘（Iter000 rework T3-R1）、同名守卫缺口（Iter002 rework T10-R1..R4）、torn-flush 家族（Iter004 T17，用户指令）、深层 CHECK 栈溢出（S31，Iter006 T18，含 F-3 两条精度注记与残余暴露记录〔深括号解析递归、非 CHECK 通路、降级路径与子查询计法精度注记〕）；Runbook 候选：「目录提交点两相刷盘中途崩溃」夹具配方（Iter004）+ IoFailPoint 崩溃夹具用法。本 Review 未新增候选。

**Next Cycle**

None

**Next Iteration**

None（Map 全部 Iteration 完成，change 具备收尾条件）

