# Iteration 005 / Cycle 000: 收口——差分白名单与 fixture 同步、分批全量回归

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T13, T14
- Inherited scope: proposal R1–R13、S1–S24 与默认假设 A1–A10（Gate 1 2026-12-04 与 2026-12-05 批准）；design D1–D11（D10：旧库与既有测试——「断言旧拒绝面的既有测试与 legacy fixture 期望随行为翻转更新」「与 SQLite 差分白名单按新行为同步」）；Iteration 000–004 已交付的全部行为与测试面（各 Iteration accepted Review；Iteration 004 最终 Act Response `a24544f`：库导出/导入入口与 CLI 转调落地，lib 612 passed / 1 ignored，CLI 回归面零翻转）
- Excluded scope: `src/` 产品代码改动（收口 Iteration 不改功能语义）；用户文档同步（`docs-maintainer` 按用户指令）；proposal/design 的需求、范围或验收边界变更；T13 清单外的既有期望漂移处置（见 Risks——发现即阻塞交接，不现场扩范围）

**Objective**

既有测试期望与 legacy fixture README 和新行为一致（T13 点名的旧拒绝面翻正 + README 三处同步）；差分网覆盖新键面且白名单结构完整（RTM R10 First test「白名单结构自检与新增用例」闭合）；分批串行全量回归每批 0 failed，为 change 收尾提供全量档验证。

**Investigation Facts**

- Starting point: change 分支 Iteration 004 Cycle 000 之后（Plan Review: accepted——本轮写入）。可沿用的未失效结论（来源注明）：`sql_differential_test` 13 passed / 0 failed（Iteration 004 Plan Review 现状核对实测，`--test-threads=1`，4.16s——差分子集在 MS66 行为下零白名单外分歧）；`tests/decimal_blob_test.rs` 两个主键用例 2 failed（同一 Review 实测，翻正用例的变更前 RED 现场）；lib 612 / cli_test 162+2 ignored / legacy_compat 16 / schema_persistence 10 / library_dump_restore 7（Iteration 004 Act Response）。
- Current-State Evidence:
  - **差分网结构（`tests/sql_differential_test.rs`，文件头 `#![cfg(feature = "network")]`）**：白名单 `KNOWN_DIVERGENCES`（`:169`）为 `(查询 ID, 分歧描述, 原因分类, 规避方式)` 四元组数组，分类仅 `known-semantic-difference`（`CLASS_KNOWN`）/`suspected-product-defect`（`CLASS_DEFECT`）两值；结构自检用例 `whitelist_entries_are_fully_classified`（`:181`）锁定四字段齐全与分类合法；`diff_one`（`:398`）命中白名单 → 记录性断言后跳过行集比较，未命中 → 归一化行集 `assert_eq!`（分歧 panic 带双方摘要）；查询组按 `const QN: &[&str]` + `qn_*` 测试函数模式注册（现存 Q1–Q10；MS64 增组先例 Q8/Q9/Q10 各带「子集纪律」注释），`diff_group(eng, group, queries)` 以 `Q{group}-{序号}` 生成查询 ID；共享种子引擎 `build_engines()`/`seed_statements()`（4 表：users/orders/shipments 为 INTEGER PRIMARY KEY + items 无键，约 1020 行）。现有子集不含任何非 INT 键面 DDL（seed 仅 INTEGER PRIMARY KEY，grep 核对）——现有 13 用例在分支上零分歧。
  - **差分新组的预期分歧候选**：SQLite 非 INTEGER PRIMARY KEY 允许 NULL 键值（SQLite quirk：PK 不蕴含 NOT NULL）且 NULL 互不冲突；RTsql TEXT PRIMARY KEY 的 NULL 键为无键行（accepted、不入索引，`key_type_conformance_test::insert_null_key_stays_accepted_keyless` 锁定）。NULL 键插入两侧都接受——NULL 键行的行数/等值可见性是 Q11 的**预期分歧候选**：结果集分歧时按白名单协议处理（四字段条目 + 分类 + 规避方式），`suspected-product-defect` 条目按 proposal A4 分诊报告、不得静默白名单。双侧都拒绝的形态（重复键）不进差分子集（子集纪律：只跑双方都接受的语句；重复拒绝语义由 `non_int_primary_key_test` 等定向用例承载，非差分面）。
  - **旧拒绝面翻正点（变更前 RED 已实测）**：`tests/decimal_blob_test.rs` 两用例当前 FAILED：`decimal_primary_key_is_rejected`（`:289` 列级、`:301` 表级 DECIMAL 主键 `expect_err`，断言文案 `NON-INTEGER PRIMARY KEY` + 建表零副作用）、`blob_primary_key_is_rejected`（`:482` 列级、`:497` 表级同型）。MS61/ISS53 语境（文件内注释 `:272-276`）：当年病灶是「DECIMAL/BLOB 主键被接受但不生效（`to_key()` 为 None、重复可插）」，修复走计划期拒绝；MS66 Iteration 000 已按 R1/S15 放开为「接受且派生键强制」（`non_int_primary_key_test.rs:114-118`：`k_dec DECIMAL(10,2) PRIMARY KEY`、`k_blob BLOB PRIMARY KEY` 建表插入成功；`:224-291`：DECIMAL 1.0 与 1.00 规范同值、BLOB 唯一性强制）。**翻正必须保留 ISS53 防护意图**：断言「建表成功 + 同键第二次插入被点名拒绝（Duplicate 文案）」，不得只翻成接受。值层事实保持：`Value::decimal(150,2).to_key() == None`、`Value::Blob.to_key() == None` 两断言现仍为真（MS66 键派生走新基座函数，不经 `to_key`——两用例的失败点在 DDL 门不在值层），保留原断言；文件内其余用例（VARBINARY 长度拒绝、legacy_g1 往返、BLOB dump→restore 往返等）与键面无关，不动。
  - **保持拒绝面（不动清单，R9/S15）**：FOREIGN KEY（列级/表级，`planner_test.rs:945/:1150`）；`ADD COLUMN` 带 PK/UNIQUE/CHECK（`alter_table_test.rs:205-213`、`non_int_primary_key_test.rs:127-137`，文案 `PRIMARY KEY in ADD COLUMN`/`UNIQUE in ADD COLUMN`）；`ALTER TABLE ADD CONSTRAINT`（`non_int_primary_key_test.rs:135-137`）；AUTOINCREMENT 非 INT 主键与裸 `id INT AUTOINCREMENT`（`non_int_primary_key_test.rs:156-166`，文案 `AUTOINCREMENT (INTEGER PRIMARY KEY columns only)`）；INT 键值型面（float/string/bool 入 INT 主键/UNIQUE 点名拒绝，`key_type_conformance_test.rs` 全部用例、`constraint_enforcement_test.rs:663/:691`）；NOT NULL（`constraint_enforcement_test.rs:60-148`、`legacy_compat_test.rs:818`）。以上全部保持现状，已随 Iteration 000–004 回归全绿。
  - **legacy fixture README 现状（`tests/fixtures/legacy/README.md`；测试侧已同步完毕，README 是 T13 唯一未同步的 fixture 面）**：`:54-64` 预期结论段——引导句「三份范围外 dump」过时（非整数主键与非整数 UNIQUE 两份已随 MS66 翻转为恢复成功，只剩 `legacy_dump_null_in_not_null.sql` 一份仍恢复失败）；`:61-63`（新式详条：退出码 3 + `statement k of n` 定位）与 `:64`（旧式短条）是同一 NOT NULL 期望的重复条目。`:200-202` 已知限制条「`dump` 对非整数 `UNIQUE` 列无条件渲染 `UNIQUE` 导致的「旧库 → dump → 新库 restore」被拒（既有行为，见 change design D9）」描述 MS36 时代行为——MS66 后 restore 已接受该面（`legacy_compat_test.rs:787` `legacy_dump_with_non_integer_unique_restores_with_constraint` 全绿）。三处清理的授权依据：Iteration 002 Plan Review Findings（「`NOT NULL` 条目新旧两个缩进层级各一次、引导句「三份范围外 dump」实际只剩一份——留待 Iteration 005（T13 legacy fixture 面）顺手处理，不设专门 task」）；`:200-202` 条为本轮 Review 现状核对新识别，与引导句同属「README 与新行为一致」的 T13 正文。测试侧三夹具用例已翻正（`:756` 主键、`:787` UNIQUE 翻正；`:818` NOT NULL 保持拒绝），不动。
  - **全量回归执行方式（runbook `.agents/runbooks/m19-batched-full-regression.md`，M19 纪律——正文以 runbook 为权威，此处只列执行锚点）**：B00 = `cargo test --lib --bins -- --test-threads=1`；随后 `ls tests/*.rs | sort` 文件名字典序分批，**等分规则**：文件数 N、文件批数 B = ceil(N/12)，前 `B×12−N` 批各 11 个、其余各 12 个（每批规模 ∈ {11, 12}，落在 8–12）；每批一次独立调用 `cargo test --test <f1> ... -- --test-threads=1`，批间严格串行、不同时多批；逐批记录退出码与 passed/failed/ignored（计数一步管道 `cargo test ... 2>&1 | grep -E "^test result: "`——冒号后带一个空格，无空格会命中模块名 `result` 的单元测试行）；覆盖对账 missing/extra/duplicate 全 0（基准 = 执行时实际文件集合）；失败处理按 runbook（首失败后批内后续目标不执行 → 整批复核；复核通过按通过处理并注明首跑失败）。当前分支 193 个 `tests/*.rs`（master 187 + 本 change 新增 6：`library_dump_restore_test`、`non_int_pk_persistence_test`、`non_int_pk_recovery_test`、`non_int_primary_key_test`、`non_int_secondary_index_test`、`non_int_unique_constraint_test`）⇒ 按等分规则 B = ceil(193/12) = 17 个文件批（11 批 × 11 + 6 批 × 12 = 193）+ B00 = **18 批**；执行时以实际 `ls tests/*.rs | sort` 重算并重新对账。ignored 基数：cli_test 2 个长期 `#[ignore]`（`calibration_recovery_time`、`diagnostic_wal_parse`）+ lib 1 个。总数对账：旧基线（runbook 最近实例 MS52 2026-11-17）已失效，差额按 runbook「基线失效的处理」以实际结果逐项归因（本 change 新增 6 文件用例数 + 既有文件增量，如 T13 翻正不改变用例数、差分 +1 用例），不得为对上基线调整判据；runbook 环境节实践（`CARGO_TERM_COLOR=never`、清理注入的 `CARGO_TARGET_DIR`、低内存主机编译作业数与不并发多批）按 runbook 原文执行。
  - **执行环境口径**：全部命令在工作区 `/home/daivy/projects/RTsql-changes/2026-12-04-ms66-non-int-key-encoding` 的 change 分支最终状态上运行；T14 在 T13 全部落地后开始（全量跑最终状态，避免两轮全量）。
- Code and Critical Path: 本 Iteration 只写 `tests/decimal_blob_test.rs`（两用例翻正）、`tests/sql_differential_test.rs`（Q11 追加组 + `KNOWN_DIVERGENCES` 按需条目）、`tests/fixtures/legacy/README.md`（三处同步）；产品代码 `src/` 零改动。T14 为只读执行 + Act Response 批次表记录，不改仓库文件（runbook 回滚节：分批过程不修改仓库）。

**Task Definitions**

### T13: 差分白名单、legacy fixture 与断言旧拒绝面的既有测试更新（R9、R10 / S15）

- Requirement/Scenario: R9（放开面与仍拒绝面共存）、R10（差分白名单同步）/ S15（计划期面边界）
- Depends on: None（行为面 Iteration 000–004 已交付并验收）
- Targets: `tests/decimal_blob_test.rs` 的 `decimal_primary_key_is_rejected` 与 `blob_primary_key_is_rejected` 两用例及其注释；`tests/sql_differential_test.rs`（`const Q11` + `q11_*` 测试函数 + `KNOWN_DIVERGENCES` 按需条目）；`tests/fixtures/legacy/README.md` `:54-64` 引导句与 NOT NULL 重复条目、`:200-202` 已知限制条
- Current behavior: decimal_blob 两用例断言旧拒绝面，当前 FAILED（变更前 RED 已实测 2 failed / 0 passed）；README 三处描述与 MS66 后行为不一致（引导句计数、NOT NULL 重复条目、D9 已知限制条）；差分子集不含非 INT 键面，R10 对新行为无证据。
- Required behavior:
  - (a) 翻正：两用例改为断言 DECIMAL/BLOB 主键**列级与表级形态**建表成功（`AffectedRows`/无错误）、同键第二次插入被点名拒绝（错误文本含 Duplicate 语义文案，与 `non_int_primary_key_test` 的重复断言同源）、值层 `to_key() == None` 断言原样保留；用例注释更新为「MS61/ISS53 拒绝 → MS66 接受且派生键强制（防护意图：接受必须伴随唯一性强制）」。文件内其余用例与断言不动。
  - (b) README 同步：`:54-55` 引导句改为「三份非整数键 dump 中两份已随 MS66 放开恢复成功，仅 NOT NULL 一份仍恢复失败」同义表述；删除 `:64` 旧式重复条目（保留 `:61-63` 详条）；`:200-202` 已知限制条更新为当前行为（非整数 UNIQUE 的旧库→dump→新库 restore 已随 MS66 打通，可引用 MS66 design D10），不改动样本来源、再生步骤、G1/G2 结构记录。
  - (c) 差分网新增 Q11 组：`const Q11: &[&str]` + `q11_non_int_keys` 测试函数（`build_engines()` 共享种子上先以 `execute` 面灌入两表 DDL + 种子插入——TEXT PRIMARY KEY 表与 TEXT UNIQUE 表，非空键若干 + UNIQUE 列 NULL 两个，形态沿 Q1–Q10 的子集纪律注释注明排除面），再 `diff_group(&eng, 11, Q11)` 跑等值/计数/聚合比较查询。全部语句两引擎都接受；既有排除规则继续适用（重复键拒绝形态、DATE/TIMESTAMP 类型列、可空 ORDER BY 键、裸除法等）。结果分歧时按白名单协议登记四字段条目并注明规避方式；`suspected-product-defect` 分类按 proposal A4 分诊报告，不得静默白名单。无分歧则在 Q11 注释记录「Q11 零分歧」事实、白名单零新增。
- Preserve: 保持拒绝面清单全部不动（见 Current-State Evidence「保持拒绝面」）；`sql_differential_test` 既有 Q1–Q10 查询与注释、归一化函数（`norm_rt`/`norm_sq`/`normalize`）、`diff_one`/`diff_group` 机制、白名单既有条目 `ORD-NULL-ORDERING` 不动（Q11 为纯追加）；README 的样本来源表、再生步骤、G2 节、其余已知限制不动；`legacy_compat_test` 三夹具用例已翻正，不动；`non_int_primary_key_test` 的放开面断言不动。
- Forbidden: 不改 `src/` 产品代码；不为使全量通过而放宽 T13 清单外的任何既有断言；不改差分归一化规则；不把双侧都拒绝的形态塞进差分子集；不新增身份证明机制或判定层；白名单只增不改（`ORD-NULL-ORDERING` 不动）。
- First test: RED 已实测（Iteration 004 Plan Review：`cargo test --test decimal_blob_test primary_key -- --test-threads=1` → 2 failed，翻正用例的变更前失败现场；翻正后该命令即为 GREEN 判定）。Q11 为新增观测组（无产品代码变更），首跑 GREEN（行集一致）或按白名单协议登记后的记录性通过即成立，无 RED 义务。
- GREEN condition: `cargo test --test decimal_blob_test --test sql_differential_test -- --test-threads=1` 全绿（decimal_blob 8 用例、sql_differential_test 14 用例 = 13 + q11）。
- Verification: `cargo test --test decimal_blob_test --test sql_differential_test --test legacy_compat_test -- --test-threads=1` 全绿；README 目视核对（人工，最短步骤：读 `:50-65` 与 `:198-202`，确认无重复条目、引导句计数与已知限制条描述与当前行为一致；结果一句话记入 Act Response）。
- Stop when: 差分 Q11 出现 `suspected-product-defect` 类分歧（差分网抓到疑似缺陷）——按 A4 停止并报告，不静默白名单、不修产品代码，返回 Plan；翻正时发现表级非 INT 主键形态实际被拒（与 Iteration 000 已验收交付面冲突）——停止返回 Plan。

### T14: 全量回归与收口验证（全部 R）

- Requirement/Scenario: 全部 requirement / 全部 scenario（收尾验证，全量档）
- Depends on: T13（全量在 T13 翻正后的最终状态上运行，只跑一轮）
- Targets: 只读执行 + Act Response 批次表记录；不改任何仓库文件
- Current behavior: 本 change 尚无全量回归结论；T13 点名测试翻正前全量必有 decimal_blob 2 failed。
- Required behavior: 按 runbook `.agents/runbooks/m19-batched-full-regression.md` 完成分批串行全量回归：B00（`cargo test --lib --bins -- --test-threads=1`）+ 文件批（执行时按实际 `ls tests/*.rs | sort` 以等分规则切分，参考值 17 批）；**每批退出码 0 且 `test result:` 摘要 failed = 0**；覆盖对账 missing/extra/duplicate 全 0（基准 = 执行时实际文件集合）；批次表（批号、目标清单、退出码、passed/failed/ignored 三计数）与总数归因（目标数 vs `test result:` 行数两个口径都写明；新增 6 文件 + 既有文件增量逐项归因，基线已失效按实际归因）写入 Act Response；ignored 计数与基数口径写明（lib 1 + cli_test 2）。
- Preserve: M19 纪律（一次无目标过滤的 `cargo test` 不作为全量结论；批内 `--test-threads=1`；批间严格串行，同一时刻只有一批在跑）；runbook 失败处理（首失败后整批复核；复核通过按通过处理并注明首跑失败；与本次改动无关的失败不修产品代码迁就全量——按 runbook 写入 Act Response 并停止）。
- Forbidden: 不为全量通过新增或修改测试与产品代码；不建判定层（计数只用一步通用管道，判定只看 cargo 退出码与原生输出）；缺一批不得声明全量通过；不重复运行已通过批次。
- First test: 无先行测试（验证执行任务，无行为变更；T13 GREEN 是其前置状态）。
- GREEN condition: 全部批次 0 failed 且覆盖对账三项为 0；批次表完整可复算。
- Verification: 执行本身即验证（runbook 操作步骤 1–3 + 批计划与对账节）；失败含义：任一批 failed > 0 或对账非 0 → Acceptance 未满足，按 runbook 失败处理与 Stop when 处理。
- Stop when: 任一批出现 T13 清单外的失败（现状偏离或未知缺陷）——按 runbook 单独复核后仍失败的，写入 Act Response（失败用例名、批号、症状）并阻塞交接；同一问题三次失败按公共规则 › 三次失败 停止反思，不开始第四次同类盲试；失败归因到本 change 已交付行为时返回 Plan。

**Invariants**

- 收口 Iteration `src/` 零改动；期望更新只发生在 T13 点名的两个用例、差分追加组与 README 三处。
- 白名单条目四字段齐全、分类值合法（`whitelist_entries_are_fully_classified` 锁定）；`suspected-product-defect` 条目只按 A4 分诊报告。
- 全量结论 = 每批各自 0 failed（M19）；基线失效按实际结果归因，不为对上基线调整判据。
- 保持拒绝面（FOREIGN KEY、ADD COLUMN 带约束、ALTER TABLE ADD CONSTRAINT、AUTOINCREMENT 非 INT、INT 键值型面、NOT NULL）随全量回归保持全绿（S15 边界）。

**Acceptance**

- A-T13-a：`decimal_primary_key_is_rejected`/`blob_primary_key_is_rejected` 翻正后全绿，断言「接受（列级+表级）+ 同键重复拒绝 + 值层 `to_key()` 事实保持」（R9/S15；ISS53 防护意图保留；变更前 RED 已实测）。
- A-T13-b：README 与当前行为一致——引导句计数正确、NOT NULL 单条目（Iteration 002 Review 记录的两处清理闭合）、已知限制条不再描述已翻转的旧行为（T13 范围，R10/D10 同源）。
- A-T13-c：差分 Q11 组全绿且 `whitelist_entries_are_fully_classified` 保持全绿；白名单外分歧为零（或分歧已按协议登记/报告）（R10；RTM First test「白名单结构自检与新增用例」闭合）。
- A-T14：分批串行全量回归每批退出码 0、failed = 0；覆盖对账 0/0/0；批次表与总数归因入 Act Response（全部 R；收尾验证全量档——本 change 触及键编码、catalog 格式、恢复与导出入口这类跨模块公共面）。

**Requirements Traceability Matrix（本 Iteration）**

| Requirement | Task | First Test |
|---|---|---|
| R9 放开面与仍拒绝面共存 | T13 | `decimal_primary_key_is_rejected`/`blob_primary_key_is_rejected` 翻正用例（`tests/decimal_blob_test.rs`；RED = 翻正前 2 failed，已实测） |
| R10 差分白名单同步 | T13 | `q11_non_int_keys` + `whitelist_entries_are_fully_classified`（`tests/sql_differential_test.rs`） |
| R1–R13 全量 | T14 | 分批全量回归批次表（runbook m19；验证执行任务，无单一首测） |

change 级 RTM（R1–R13 对 T1–T17 的完整映射）见 `../../tasks.md`。

**Verification**

- T13 集：`cargo test --test decimal_blob_test --test sql_differential_test --test legacy_compat_test -- --test-threads=1`（串行）全绿；README 目视核对一句话记录。
- T14：runbook m19 分批全量（B00 + 文件批，执行时重算批计划；每批 `--test-threads=1`，批间严格串行；逐批计数 + 覆盖对账 + 总数归因）。
- 收尾验证分级：**全量档**——本 change 触及键编码、catalog 格式、恢复与导出入口这类跨模块公共面（公共规则 › 验证 三预算情形第一类）；分批串行、每批 0 failed、runbook 路径 `.agents/runbooks/m19-batched-full-regression.md`。
- 失败含义：任一目标未通过即 Acceptance 未满足；非 T13 范围失败按 T14 Stop when 阻塞交接。

**Gate 2 Readiness**

Step 5 审查通过：无 TBD；无未批准需求裁剪；tasks/design/Cycle 一致（T13/T14 与 Map Iteration 005 的 Tasks、Stable result、Verification boundary（全量档、分批串行、每批 0 failed、runbook 路径）、Diagnostic boundary（差分白名单条目、legacy fixture README 与相关测试断言、全量回归批次）、Non-goals 逐项对应；翻正方向按 design D10「断言旧拒绝面的既有测试与 legacy fixture 期望随行为翻转更新」；差分同步按 D10 与 R10，RTM First test「白名单结构自检与新增用例」由 Q11 + 结构自检承载）；Investigation Facts 来自本轮实际读码与实测（差分网 13 passed 现状、decimal_blob 2 failed 现状、README 三处偏差定位行号、保持拒绝面清单、runbook 等分规则与 18 批参考计算、6 个新增测试文件清单）；两个任务含完整执行依据（翻正的 ISS53 防护意图、差分子集纪律与白名单协议、批次算法、对账口径与失败处理指针）；验证走真实入口（测试二进制真实运行、README 人工目视最短步骤）；无身份证明机制与判定层；Persisted Evidence 为 none（批次表进 Act Response）。Split signals：T13 是 T14 全量绿的必要前置（不翻正则全量必红），两任务同属收口稳定结果、与 Map 一致，不合拆。BLOCKED：无。Gate 2 通过（goal 派发授权范围内检查点视为批准，检查标准不降低）。

**Risks and Notes**

- 差分 Q11 的 NULL 键行可见性是已知分歧候选面：SQLite TEXT PK 允许 NULL 且 NULL 互不冲突，RTsql NULL 键为无键行——结果集分歧按白名单协议处理；若落入 `suspected-product-defect`（RTsql 侧结果错误），按 A4 停止并报告，不在本 Cycle 修产品代码。
- 全量回归耗时：cli_test 单文件 128s 量级（Iteration 004 实测），18 批预计小时级串行；批内失败后的整批复核拉长尾批耗时，属 runbook 预期内。
- 全量可能暴露 T13 清单外的未知旧期望漂移（其他历史测试断言已翻面行为的残留）：按 T14 Stop when 阻塞交接返回 Plan，不现场扩 T13 范围（扩大范围须 replan，不在本轮授权内）。
- decimal_blob 翻正只动两个点名用例与注释；文件内其余用例（VARBINARY 长度拒绝、legacy_g1 往返、BLOB 往返等）不受影响。
- README 人工核对是一次性目视（无自动判定工具），按公共规则 › 验证 的人工分支：最短操作 + 直接可观察结果，一句话记入验证记录。
- T14 只跑一轮全量（T13 之后）；不安排「先跑一遍看基线再跑一遍」的两轮全量。

## Act Response

- Status: blocked

### 实际改动（T13 全部完成）

1. `tests/decimal_blob_test.rs`——`decimal_primary_key_is_rejected` 与 `blob_primary_key_is_rejected` 两用例翻正（计划 Required behavior (a)）：
   - 列级与表级两形态均断言建表成功（`expect`），随后同键第二次插入断言被点名拒绝（`err.message.contains("Duplicate key")`，与 `non_int_primary_key_test` 的重复断言同源），并断言拒绝零副作用（`SELECT COUNT(*)` 仍为 1——ISS53 病灶「重复可插」不再成立，防护意图保留）。
   - 值层断言原样保留：decimal 用例首行 `Value::decimal(150,2).to_key() == None`；blob 用例尾部 `blob.to_key() == None` 与 `secondary_index_key(ColumnType::Blob) == None`。
   - 两用例注释更新为「MS61/ISS53 计划期拒绝 → MS66 接受且派生键强制（防护意图：接受必须伴随唯一性强制）」。文件内其余 6 用例零改动。
2. `tests/fixtures/legacy/README.md`——三处同步（计划 Required behavior (b)）：
   - `:54-55` 引导句改为「三份非整数键 dump 中两份已随 MS66 放开恢复成功（见 D10），仅 `NOT NULL` 一份仍恢复失败」；
   - 删除旧式重复条目（原 `:64` 短条），保留新式详条（退出码 3 + `statement k of n` 定位）——Iteration 002 Plan Review 记录的两处清理闭合；
   - `:199-204` 已知限制条更新为当前行为：`dump` 渲染非整数 `UNIQUE` 后「旧库 → dump → 新库 restore」已随 MS66 放开、恢复成功且约束生效（引用 MS66 change design D10 与锁定用例 `legacy_dump_with_non_integer_unique_restores_with_constraint`），不再列入「不覆盖」。样本来源、再生步骤、G1/G2 结构记录未动。
3. `tests/sql_differential_test.rs`——Q11 组纯追加（计划 Required behavior (c)）：`const Q11_SEED`（TEXT PRIMARY KEY 表 `nk` 非空键 3 + NULL 键 2；TEXT UNIQUE 表 `nu` 非空键 3 + UNIQUE 列 NULL 2，全部语句两引擎都接受，经 execute 面灌入）+ `const Q11`（12 条计数/单行聚合五件套/等值/IS NULL/IS NOT NULL/GROUP BY/跨表 JOIN 查询）+ `q11_non_int_keys` 测试函数；子集纪律注释齐全（NULL 键分歧候选、重复键拒绝形态排除、DATE/TIMESTAMP、可空排序键、裸除法排除）。`KNOWN_DIVERGENCES` 零新增（`ORD-NULL-ORDERING` 未动），归一化与 diff 机制未动。

`src/` 零改动（`git status`：仅上述 3 个 tests 文件）。保持拒绝面清单（FOREIGN KEY、ADD COLUMN 带约束、ALTER TABLE ADD CONSTRAINT、AUTOINCREMENT 非 INT、INT 键值型面、NOT NULL）相关文件零触碰。

### 与计划的偏差

- T13 无偏差。翻正实跑确认：翻正前 RED 现场复测 2 failed / 0 passed（两用例均因建表成功返回 `AffectedRows` 而失败，与 D10「接受且派生键强制」一致）；翻正后 GREEN 8 passed。
- Q11 首跑零分歧、白名单零新增——「无分歧」分支成立，注释已记录首跑结论（2026-12-05，`--test-threads=1`）。
- T14 按计划执行至 B08 阻塞（见阻塞交接）：批计划与参考值一致（执行时实测 193 文件 ⇒ 17 个文件批：前 11 批各 11 + 后 6 批各 12，+ B00 = 18 批；批内无重复）。

### 自检发现

- Gate 3（T13）：翻正断言完整覆盖计划要求（接受 + Duplicate 点名 + 零副作用 + 值层保持）；Q11 为纯追加；无新增警告；测试不因错误原因通过（重复断言必须命中 Error，行数断言防「拒绝但已插入」）。无 Critical/Important 遗留。
- B06 首跑 `explicit_tx_test::rollback_of_update_then_delete_restores_pre_update_version` 失败（`tests/explicit_tx_test.rs:615`，回滚后行集 `[[1,a],[1,a]]` vs 期望 `[[1,a]]`）；单测复核与整批复核均通过，按 runbook 通过处理并注明首跑失败（Issue 候选 2，见 Experience Candidates）。

### 阻塞交接（T14 / Gate 5）

- **发现偏差的位置**：task T14「每批退出码 0 且 `test result:` 摘要 failed = 0」；步骤 B08；Gate 4（T14 验证未满足）→ Gate 5 阻塞。
- **Plan 预期 vs 实际**：Plan 预期 18 批全部 0 failed（依据：Iterations 000–004 各面定向回归全绿、差分子集零分歧、`index_page_ownership_test` 自 MS42 未改且 MS52 2026-11-17 全量通过）。实际：B08 首跑 `index_page_ownership_test::merged_index_page_enters_the_allocatable_set_once` 失败（`tests/index_page_ownership_test.rs:290`，症状：删除 200 行种子中的 150 行后 `release_completion_limit()` 仍为 0——「删除必须至少释放一个合并页」不成立）；单测隔离复核失败、整批复核同点失败——同一验证点 3 次失败，确定性复现（非偶发、非批内顺序依赖），按公共规则 › 三次失败 与派发指令「任一批非 0 failed 即停止后续批」停止，B09–B17 未执行。
- **影响**：Acceptance A-T14 未满足（193 文件全量档缺 B08 复核补齐与其后 9 批；已执行且通过的批次为 B00–B07 + B08 未过）；change 收尾（docs-maintainer）不能开始。
- **归因上下文（只读定向审计，供 Plan 分诊）**：
  - 该测试文件自 MS42（`8333458`）未改，与 master 完全一致（`git diff master HEAD -- tests/index_page_ownership_test.rs` 为空）；最近一次记录在案的全量通过为 MS52 2026-11-17。
  - master 侧 `c421b4a`（2026-11-24，MS55「记下分隔槽与数据槽可移除字节为 0，保持现有槽格式」）在该次全量之后改过 `src/storage/btree/index_manager.rs`（+72 行），且该提交已在本分支基座内——master 先在回归为主要假设。
  - 本 change 分支对 `index_manager.rs` 的 diff 仅 12 行且不触及 merge/release/free_page/allocate 路径；但分支对 `src/executor/delete.rs`、`src/storage/data/table_manager.rs` 等 28 个 `src/` 文件有键编码相关改动，分支引入假设未排除。
  - 区分两个假设需在主仓库 master 复跑该单测——超出本派发「不触碰主仓库」边界，未执行。
- **任务状态盘点**：T13 完成（Gate 3、Gate 4 通过）；T14 部分完成——B00–B07 共 8 批通过（B06 经复核通过）、B08 三次失败阻塞、B09–B17 共 9 批未开始。
- **修改文件与工作区状态**：仅 T13 的 3 个 tests 文件修改（本 Response 一并写入）；测试自身临时产物随用例清理，仓库无其他改动。已通过 Gate：T13 Gate 3/4；T14 无 Gate 通过（未完成）。
- **Persisted Evidence**：none required——失败可低成本复现（见恢复条件中的单测命令，秒级），症状与逐批计数已完整记录于本 Response；未创建 evidence/ 目录。
- **恢复条件（交用户/Plan）**：
  1. 用户授权后在主仓库 master 复跑 `cargo test --test index_page_ownership_test merged_index_page_enters_the_allocatable_set_once -- --test-threads=1` 判定归因（master 失败 ⇒ 先在回归；master 通过 ⇒ 本 change 引入）。
  2. 归因本 change ⇒ 返回 Plan：收口 Iteration 不承载功能修复，需新执行依据（replan Cycle 或新 change/Iteration）。
  3. 归因 master 先在 ⇒ 作为范围外实质缺陷按 Issue 处置（`experience-recorder` 登记）；本 change A-T14 的完成判据（全量每批 0 failed）如何对待该测试由 Plan 重新裁定后，Act 从 B08 复核补齐起继续（不重跑已通过批次）。
  4. 另：B06 偶发失败（候选 2）建议由 Recorder 独立分诊，不阻塞本 change。

### 验证命令与实际结果

- T13 翻正 RED（变更前现场，翻正前实跑）：`cargo test --test decimal_blob_test primary_key -- --test-threads=1` → `2 failed; 0 passed`（两用例 panic 原因均为建表成功 `AffectedRows`）。
- T13 翻正 GREEN：`cargo test --test decimal_blob_test -- --test-threads=1` → `8 passed; 0 failed`。
- Q11 首跑：`cargo test --test sql_differential_test q11 -- --test-threads=1` → `1 passed; 0 failed`（12 条查询零分歧，白名单零新增）。
- T13 验证集：`cargo test --test decimal_blob_test --test sql_differential_test --test legacy_compat_test -- --test-threads=1` → decimal_blob `8 passed; 0 failed`；sql_differential `14 passed; 0 failed`（13 + q11）；legacy_compat `16 passed; 0 failed`。
- README 人工目视（一句话）：读 `:50-65` 与 `:195-204`——引导句计数正确（两份恢复成功、仅 NOT NULL 一份失败）、NOT NULL 仅剩详条一处无重复、已知限制条描述当前行为并引用 D10 与锁定用例，样本来源/再生步骤/G1/G2 未动。
- T14 全量回归（runbook m19，`CARGO_TERM_COLOR=never`、`-j 2`、无注入 `CARGO_TARGET_DIR`、批内 `--test-threads=1`、批间串行；计数管道 `grep -E "^test result: "`）：

| 批 | 目标数 | 退出码 | passed | failed | ignored | 备注 |
|---|---|---|---|---|---|---|
| B00 | lib+bins（2 目标） | 0 | 612 | 0 | 1 | bins 0 用例；ignored = lib 1 |
| B01 | 11 | 0 | 148 | 0 | 0 | |
| B02 | 11 | 0 | 95 | 0 | 0 | |
| B03 | 11 | 0 | 300 | 0 | 2 | cli_test 162/0/2（126.69s）；ignored = `calibration_recovery_time`、`diagnostic_wal_parse` |
| B04 | 11 | 0 | 130 | 0 | 0 | |
| B05 | 11 | 0 | 109 | 0 | 0 | |
| B06 首跑 | 7/11 | 101 | 128 | 1 | 0 | explicit_tx_test 首跑失败；其后 4 目标未执行 |
| B06 单测复核 | 1 | 0 | 1 | 0 | 0 | 通过 |
| B06 整批复核 | 11 | 0 | 183 | 0 | 0 | 复核通过按通过处理（首跑失败已注明） |
| B07 | 11 | 0 | 92 | 0 | 0 | |
| B08 首跑 | 2/11 | 101 | 5 | 1 | 0 | index_page_ownership_test 失败；其后 9 目标未执行 |
| B08 单测复核 | 1 | 非 0 | 0 | 1 | 0 | 仍失败 |
| B08 整批复核 | 2/11 | 101 | 5 | 1 | 0 | 同点失败 → 三次失败规则停止 |
| B09–B17 | 105 | 未执行 | — | — | — | 阻塞即停（派发指令） |

- 覆盖对账（部分）：批计划生成时 duplicate 0、extra 0；已完整执行文件 77（B01–B07）+ 部分执行 2（B08 前两目标）；**missing 114**（B08 余 9 + B09–B17 共 105）——A-T14 未满足的直接口径。已通过批次小计：**1669 passed / 0 failed / 3 ignored**。
- 目标数与摘要行数口径：18 批计划 = 193 文件 + lib/bins 两目标；每文件批一次调用各产出与批内目标数相同的摘要行（B00 产出 2 行）。总数归因待全量完成后由最终批次表承载（本 change 新增 6 文件 + Q11 使 sql_differential 13→14；旧基线 MS52 已失效，按 runbook 以实际结果归因）。

### Experience Candidates

- **Issue 候选 1（阻塞缺陷本身，范围外）**：`index_page_ownership_test::merged_index_page_enters_the_allocatable_set_once`（IPO R1 库级形态）在分支 HEAD 确定性失败——200 行种子删除 150 行后无任何合并页释放（`release_completion_limit()` 保持 0）；3 次独立运行同点失败（B08 首跑 / 单测隔离 / 整批复核）。测试自 MS42 未改、MS52 2026-11-17 全量通过，master `c421b4a`（2026-11-24）晚于该次全量改过 `index_manager.rs`。归因 master 先在 vs 本 change 引入未定（见阻塞交接）。证据：本 Response 阻塞交接与 `/tmp/ms66_b08.log`、`/tmp/ms66_b08_rerun.log`。建议：需新执行依据或新 change，返回 Plan 分诊。
- **Issue 候选 2（偶发，范围外）**：`explicit_tx_test::rollback_of_update_then_delete_restores_pre_update_version` B06 首跑失败（回滚后残留 update 版本行 `[[1,a],[1,a]]` vs `[[1,a]]`，`tests/explicit_tx_test.rs:615`），单测复核与整批复核均通过——单次偶发观察，可能为 MVCC 可见性竞态或环境噪声。证据：`/tmp/ms66_b06.log`。建议交 `experience-recorder` 独立分诊（单次偶发可能不达 Issue 门槛，由 Recorder/用户裁定）。

### 未解决问题

- T14 全量回归未完成（B08 阻塞、B09–B17 未执行），A-T14 未满足。
- B08 失败归因（master 先在 vs 本 change 引入）未定——需要主仓库侧一次复跑（用户授权）或 Plan 另行裁定分诊路径。
- 用户文档同步（`README.md`/`README.zh-CN.md` 存量兼容段落）保持 Non-goals：`docs-maintainer` 按用户指令处理。

## Plan Review

- Review Result: rework-required

**Findings**

1. 阻塞 finding（A-T14 未满足，偏差分类：Plan 遗漏 + 新证据）：B08 `index_page_ownership_test::merged_index_page_enters_the_allocatable_set_once` 三次同点确定性失败。Act 阻塞交接成立，Gate 5 停止与三次失败规则执行正确。归因已完成（本轮主仓库实测，派发授权的窄诊断）：master 同命令 GREEN（`1 passed; 0 failed`，0.07s，退出码 0）——「master 先在回归」（MS55 `c421b4a` 改 `index_manager.rs`）假设证伪；测试文件 `git diff master HEAD` 为空；缺陷由本 change 引入。
2. 根因（定位到可执行修复，详见 `001-rework.md` Investigation Facts 与 design D12）：Iteration 001（`bd87561`，T15/D7）为消除哈希碰撞下的歧义删除，把 PK 通道四个调用点（`delete.rs:292`、`update.rs:207` exact 臂、`upsert.rs:926` values 臂、`table_manager.rs:2164` 放弃回收）从重平衡 `delete` 切到 `delete_exact`——碰撞正确性动机成立，但 `delete_exact` 沿用 MS21 为二级/唯一通道设定的「不重平衡、不改根」契约（`btree.rs:1287` 删槽后恒 `Ok(None)`；`index_manager.rs:557` 契约注释），PK 树失去欠载合并与页释放。树级 IPO 用例走 `BTree::delete` 直驱故在分支通过（B08 首跑 5 passed 含之），唯库级 SQL 入口用例暴露。Plan 遗漏的两面记录在案：Iteration 001 的受影响回归集未含 `index_page_ownership_test`（DELETE 原语切换应触达 IPO 面）；收口 Iteration 声明 `src/` 零改动时未复查已交付面的此交互。全量档验证按设计抓住它——A-T14 的价值正在于此。
3. 「删除静默无效」备择机制已排除：B00 lib 612 passed（含 `delete_exact` 单元）与 B01–B07 的 affected-rows 断言面（`full_table_dml_test`、`constraint_enforcement_test`、`explicit_tx_test` 等）全绿；失败用例内 150 条 DELETE 无 Error。失败机制唯一化为「删除生效但树不合并」。
4. 非阻塞 Minor：Act Response 中 B08「整批复核」实际只重跑了已执行的 2/11 目标（对照 B06 的整批复核为全批 11 目标，口径不一致）——B08 将在本 rework 中整批复核（11 目标），无残留影响，不构成偏差追责。
5. B06 偶发（explicit_tx :615 首跑失败、复核通过）沿用 Act 处置（runbook 通过处理并注明首跑失败）；Issue 候选 2 交 `experience-recorder` 独立分诊，本 Review 不追踪。
6. Act 声明独立核对一致：T13 三文件 diff 规模与内容声明相符（decimal_blob 87 行、sql_differential 63 行纯追加含 Q11、legacy README 23 行）；`index_manager.rs` 本 change diff 仅 `CatalogRootSlot::UniqueConstraint` 枚举扩展 + match 分支（10 行），不触 merge/release——Act 归因上下文的事实声明全部核实。

**Acceptance Gaps**

- A-T14：分批全量回归未完成——B08 首跑/复核失败（`release_completion_limit()` 保持 0，`tests/index_page_ownership_test.rs:289-293`）；B09–B17 未执行；覆盖对账 missing 114；已通过批次 B00–B07 小计 1669 passed / 0 failed / 3 ignored（沿用）。A-T13 三项已满足且保持（无 gap）。

**Evidence**

- 主仓库归因（本轮实测，master `c9124df`，工作区 src/tests 干净）：`cargo test --test index_page_ownership_test merged_index_page_enters_the_allocatable_set_once -- --test-threads=1` → `test result: ok. 1 passed; 0 failed; 0 ignored; 4 filtered out; finished in 0.07s`，退出码 0。
- 分支三次失败沿用 Cycle 000 Act Response（`e643206`：B08 首跑 / 单测隔离复核 / 整批复核同点失败）——覆盖未变化，不重跑。
- 代码证据：`src/storage/btree/btree.rs:1287`（delete_exact 恒 `Ok(None)`）对照 `:453`（delete 重平衡链）与 `:631-676`（merge_leaves 产出方释放 + 完成标记 `:670`）；`src/storage/btree/index_manager.rs:557`（「never rebalances and never changes the root」契约注释）对照 `:502-546`（delete 的根发布 + `complete_free_release(&[old_root])` 序）；四个切换点 `delete.rs:292`、`update.rs:207`、`upsert.rs:926`、`table_manager.rs:2164`（master 侧均为 `delete`，`bd87561` diff 与 `87434ec` 对照逐点核对）。

**Follow-up Decision**

`rework-required`：A-T14 未满足，且修复需要新执行依据——父 Cycle Plan Context 明令 `src/` 零改动（Excluded scope/Forbidden），修复涉及 BTree 重平衡机制的新 Task Definition、新调查事实与 Gate 2 重新评估，不属于「当前执行依据内的有限修复」（iteration-planning › Review 分类 第二行）。授权依据：用户 goal 指令「中途发现的 iss 直接在当前 change 规划 iter 承载」——缺陷修复以本地 repair item（T14-R1/T14-R2）承载于本 Iteration，不新建 fix-batch change、不修改 Iteration Map；方案选择按行为约束 › 全局最优解条款记录于 design D12（选定方案、理由与三个被替代方案）。是否登记 Issue 由 `experience-recorder` 按用户指令处理：候选 1 归因已闭合（本 change 引入，修复随 `001-rework` 交付），本 Review 只报告不登记。

**Iteration Plan Update**

None（rework-required 不修改 Iteration Plan；T14-R1/T14-R2 为本地 repair item，不进全局 task 清单。）

**Next Cycle**

`iterations/005-wrap-up/001-rework.md`（Cycle Type: rework；父 Cycle = 本文件；Plan Context 已 ready，Gate 2 结论见其 Gate 2 Readiness 节。）

**Next Iteration**

None（Iteration 005 为 Map 最后一个 Iteration 且未完成；后继展开以本 rework Cycle 的 accepted 为前提。）
