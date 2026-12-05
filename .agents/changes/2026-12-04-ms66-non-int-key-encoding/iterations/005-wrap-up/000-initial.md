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

- Status: pending

## Plan Review

- Review Result: pending
