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
