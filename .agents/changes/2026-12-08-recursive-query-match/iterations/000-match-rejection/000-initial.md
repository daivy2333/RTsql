# Iteration 000 / Cycle 000: FK MATCH 族声明计划期点名拒绝

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T1, T2, T3（本 Iteration 全部任务）
- Inherited scope: MS67 Scope 交付二的点名拒绝面（0A000、表不创建、文档清单一致）；design D5 全文为本 Cycle 执行依据的实现事实与方案。
- Excluded scope: WITH RECURSIVE（Iteration 001）；`MATCH FULL`/`MATCH PARTIAL` 语义实现（Non-goal）；sqlparser 升级/定制/patch；token 级改写（调查实证不可行，design D5）；收尾回归集（Iteration 002）。

**Objective**

`FOREIGN KEY … REFERENCES … MATCH FULL|PARTIAL|SIMPLE` 声明（列级内联、表级、前置 ON DELETE/ON UPDATE 组合）在解析入口得到 0A000 点名拒绝（消息点名具体拼写），真解析错误与解析成功语句的行为/文案/SQLSTATE 逐字节不变，三处文档点名拒绝清单补上 MATCH 族。

**Investigation Facts**

- Starting point: worktree master@5ae0757（分支 `changes/2026-12-08-recursive-query-match`）。变更前行为已实跑核实（2026-12-08 探针，sqlparser =0.44.0 offline，`/tmp/ms67-plan-probe/`，一次性工具不入仓库）：MATCH 三拼写 × 表级/列级内联/`ON DELETE CASCADE` 前置组合五拼法全部 `Parse error: sql parser error: Expected ',' or ')' after column definition, found: MATCH`（即 ISS82 记录）；无 MATCH 对照 PARSE-OK。该现状即先行测试的 RED 依据——`FOREIGN KEY MATCH FULL` 消息断言在现代码必然失败。
- Current-State Evidence:
  - 解析入口：`src/parser/ast.rs:7-10` `parse_sql` → `sqlparser::Parser::parse_sql(&GenericDialect, sql)`，`map_err(|e| PlanError::ParseError(e.to_string()))`。生产调用方：`src/pipeline.rs`（parse_stage :151、其余漏斗 :1608/:2092/:2190/:2360）、`src/cli/mod.rs:1397`、`src/dump_restore.rs:165/:526`、`src/cli/lifecycle.rs:1074`、`src/parser/planner/query.rs:1444`（视图定义重解析）、`src/parser/planner/check.rs:230/:339`（CHECK 文本重解析）。视图/CHECK 重解析的文本入库前必为解析成功语句，重解析恒成功——扫描不触发，行为零变化。
  - SQLSTATE 通道（必须随本任务类型化）：`parse_stage`（pipeline.rs:151-161）把 `PlanError::ParseError(msg)` 压为裸 `msg`、其余压为 Display，返回 `Result<Vec<Statement>, String>`；空语句集返回 `Err("Empty SQL")`。五处漏斗硬编码 `PARSE_SQLSTATE="42601"`（pipeline.rs:161 定义；使用点 :1612 `execute_in_tx_with_params`、:2092 `execute_inner` 主臂、:2190 预编译臂、:2237 `parameter_count_mismatch`（与本任务无关，不动）、:2360 带参计划臂）；`cli/mod.rs:1401` 恒传 `ExitStatus::Sql(msg, None)`。`PlanFailure{message, sqlstate}`（pipeline.rs:168-193）已存在且 `From<PlanError>` 按 `e.sqlstate()` 携带分类（`UnsupportedConstraint` → "0A000"，error.rs:159-179）；`PlanError::ParseError` 的 Display 前缀即 `"Parse error: "`（error.rs:85）。
  - 点名通道先例：`PlanError::UnsupportedConstraint(&'static str)` → Display `"Unsupported constraint: {what}"`（error.rs:138），`From<PlanError>` message = `"Plan error: {e}"`（pipeline.rs:183-186）——与 FK 矩阵既有面（`fk_resolve_action` ddl_dml.rs:61-86 SET DEFAULT、`fk_reject_characteristics` :88-102 DEFERRABLE 族）同形。
  - tokenizer：`sqlparser::tokenizer::Tokenizer::new(&GenericDialect{}, sql).tokenize()` 返回 `Vec<Token>`（含 `Token::Whitespace`，必须跳过）；`MATCH`/`FULL`/`PARTIAL`/`SIMPLE` 均为 `Token::Word`（keyword: Keyword::…，探针 P3/P5 实证）；扫描按 `Word.value` 的大写比较判定，不依赖 keyword 枚举。
  - 测试入口：`tests/foreign_key_test.rs` 已有 `expect_error_sqlstate(db, sql, needle, sqlstate)`（:48-64，断言 message contains + `SqlError.sqlstate`）与 `expect_error`（:67-76）；既有 SET DEFAULT/DEFERRABLE 拒绝用例在 `create_table_foreign_key_declaration_matrix`（:866-885 一带）。测试经 `Database::execute_sql` 真实入口。
- Code and Critical Path: 数据流 `SQL 文本 → parse_sql（ast.rs，本任务插入扫描）→ Vec<Statement> → plan_stage → build_plan → 执行`。本任务改动点：新模块 `src/parser/fk_match.rs`（纯函数，输入 &str，输出 Option<&'static str>）；`ast.rs::parse_sql` 失败回退臂；`pipeline.rs::parse_stage` 签名 `String` → `PlanFailure` 与五漏斗适配；`src/parser/mod.rs` 挂模块。扫描与 planner/executor 无调用边；`consume_with`（query.rs:1320-1372）本任务不触碰。

**Task Definitions**

### T1: 解析入口 MATCH 点名拒绝 + parse_stage 类型化通道

- Requirement/Scenario: R9（S14）、R10（S15）、R11 半面
- Depends on: None
- Targets: `src/parser/fk_match.rs`（新建）、`src/parser/mod.rs`（模块声明）、`src/parser/ast.rs::parse_sql`、`src/pipeline.rs::parse_stage` 与五处漏斗（:1608/:2092/:2190/:2360 及 `Empty SQL` 形态；:2237 `parameter_count_mismatch` 不动）
- Current behavior: MATCH 拼写语句 → sqlparser 通用 Parse error（42601，`"Parse error: sql parser error: Expected ',' or ')' after column definition, found: MATCH …"`）；`parse_stage` 失败返回 `String`，漏斗硬编码 42601
- Required behavior: 解析失败时扫描命中 → `PlanError::UnsupportedConstraint("FOREIGN KEY MATCH FULL"|"FOREIGN KEY MATCH PARTIAL"|"FOREIGN KEY MATCH SIMPLE")`，经 `PlanFailure` 到达各漏斗，`SqlError{message: "Plan error: Unsupported constraint: FOREIGN KEY MATCH FULL", sqlstate: Some("0A000")}`；扫描未命中 → 现状通用 Parse error；解析成功路径零变化
- Preserve: 真解析错误漏斗输出逐字节不变（现拼装 `"Parse error: " + sqlparser 文本` = `PlanFailure.message`）；`Empty SQL` 消息 `"Parse error: Empty SQL"` + 42601 不变；CLI one-shot（cli/mod.rs:1401）对 42601 类保持 `ExitStatus::Sql(_, None)`、其余分类传 `Some(f.sqlstate)`；`parameter_count_mismatch` 与 CHECK/视图重解析路径不动；scan 函数不在解析成功路径运行
- Forbidden: 不改 sqlparser 依赖与版本；不改 `fk_resolve_action`/`fk_reject_characteristics`（FK 矩阵）；不动 planner；扫描不做语句类型判定以外的上下文推断（只按 P5 模式：跳过 Whitespace 后 `Word(REFERENCES)` 之后任意距离出现 `Word(MATCH)+Word(FULL|PARTIAL|SIMPLE)` 即命中，区分三个 static 返回）
- First test: `tests/foreign_key_test.rs` 新增 `fk_match_full_named_rejection_zero_side_effect`（RED）：`CREATE TABLE p(id INT PRIMARY KEY, v INT)` 成功后执行 `CREATE TABLE c(id INT PRIMARY KEY, p_id INT, FOREIGN KEY (p_id) REFERENCES p(id) MATCH FULL)`，`expect_error_sqlstate(&db, sql, "FOREIGN KEY MATCH FULL", "0A000")`——现代码报通用 Parse error（消息不含 needle）→ RED；`cargo test --test foreign_key_test -- --test-threads=1 fk_match`（M19 串行）
- GREEN condition: 同命令通过；`parse_sql` 失败回退臂 + fk_match 扫描 + parse_stage 类型化就位；模块内单测（判别矩阵：五种 FK 拼法命中并返回对应 static；`SELECT * FROM t WHERE body MATCH 'full text'`、字符串字面量含 "MATCH FULL"、`REFERENCES` 后无 MATCH 的 FK、无 REFERENCES 的 `MATCH FULL` 词对——全部 `None`）全绿
- Verification: `cargo test --test foreign_key_test --test parser_test --test pipeline_test -- --test-threads=1`（受影响回归集首批）；SQLSTATE/消息断言来自真实 `execute_sql`；失败含义：消息或分类不符即通道接线错误
- Stop when: 漏斗点出现无法字节级等价的拼装差异（真解析错误文案变化）→ 返回 Plan；扫描在解析成功语句上触发 → 返回 Plan（设计前提失效）

### T2: MATCH 端到端矩阵与零回归控制组

- Requirement/Scenario: R9（S14 全形态）、R10（S15）、R9 零副作用半面
- Depends on: T1
- Targets: `tests/foreign_key_test.rs`（`create_table_foreign_key_declaration_matrix` 邻位增补）
- Current behavior: 全部 MATCH 形态通用 Parse error；控制组现状即目标（无 MATCH FK 建表成功、非 FK 上下文 MATCH 通用 Parse error）
- Required behavior: 九个拒绝用例（FULL/PARTIAL/SIMPLE × 表级、列级内联、`ON DELETE CASCADE MATCH FULL` 组合）各自 `expect_error_sqlstate(needle="FOREIGN KEY MATCH <拼写>", "0A000")`；零副作用断言：拒绝后 `CREATE TABLE c(id INT PRIMARY KEY, p_id INT, FOREIGN KEY (p_id) REFERENCES p(id))`（同名、无 MATCH）成功且 `INSERT INTO p VALUES (1,10)` + `INSERT INTO c VALUES (1,1)` 子写通过 FK 门；控制组：无 MATCH FK 成功；`SELECT * FROM t WHERE body MATCH 'x'` 维持 `expect_error(db, sql, "Parse error")`（needle 不含 MATCH 点名）——两条控制组先写（变更前 GREEN，锁现状），T1 后必须仍绿
- Preserve: 既有声明矩阵用例（SET DEFAULT/DEFERRABLE/类型不符/附加库）逐字节不动
- Forbidden: 不新增测试框架/夹具；全部用例独立 `TempDir` 现场（文件头既有约定）、串行
- First test: 控制组两条先写并跑 `cargo test --test foreign_key_test -- --test-threads=1 fk_match` 观测变更前 GREEN；拒绝矩阵九条在 T1 后 RED→GREEN 过渡（T1 完成时同批全绿）
- GREEN condition: 九拒绝 + 两控制 + 零副作用用例全绿
- Verification: 同 First test 命令；失败含义：某形态未命中扫描或分类/消息错位
- Stop when: 控制组用例在 T1 后转红（回归面破裂）→ 返回 Plan

### T3: 文档点名拒绝清单补 MATCH

- Requirement/Scenario: R11（S16）
- Depends on: T1（拒绝面就位后文档如实描述）
- Targets: `README.md:343`、`README.zh-CN.md:343`、`rtsql-docs/SKILL.md:263`（Schema 行越界 FK 形态清单）与 `:268`（Refused 段 FK 部分）
- Current behavior: 三处清单只列 `SET DEFAULT`、`DEFERRABLE` 族、跨附加库 FK、深嵌套 CHECK
- Required behavior: 三处 FK 越界形态清单补 `MATCH` 族拼写（`MATCH FULL` / `MATCH PARTIAL` / `MATCH SIMPLE`）；其余文档行（含 recursive CTEs 字样，属 Iteration 001 的 T10）不动
- Preserve: 除四处清单行外的文档内容逐字节不动（Surgical Changes）
- Forbidden: 不在本文档任务中移除 "recursive CTEs"（Iteration 001 T10 的面）；不改 README 其他行
- First test: 文档面无先行测试（公共规则 › 验证：纯文档修改无从建立测试）；核对步骤：`grep -n 'MATCH' README.md README.zh-CN.md rtsql-docs/SKILL.md` 确认四处清单行各含 MATCH 且行数变化符合预期
- GREEN condition: grep 输出四处清单行均含 MATCH；人工核对（一句话记入 Act Response）：清单文字与 T1 实际拒绝面一致
- Verification: grep + 人工核对（最短操作：逐行读四处清单行，直接可观察结果 = MATCH 已列且不与递归行混淆）
- Stop when: 清单行上下文与调查锚点偏移（行号漂移）→ 按 grep 重新定位后继续，内容面不变；文档结构矛盾 → 返回 Plan

**Invariants**

- 解析成功语句的行为、错误文案、SQLSTATE 全通道逐字节不变（R10 零回归面）。
- 真解析错误（非 MATCH）的消息与分类不变。
- `SET DEFAULT`/`DEFERRABLE` 族既有拒绝面与文档清单不变。
- 不新增身份证明机制、判定层或测试框架（公共规则 › 行为约束）。
- 所有测试串行 `--test-threads=1`（M19）；单用例独立 TempDir。

**Acceptance**

- A1（R9/S14/T2）：九形态 × 点名消息 + 0A000 全部成立——`fk_match` 用例组。
- A2（R9/T2）：零副作用成立——拒绝后同名表可建、FK 门正常。
- A3（R10/S15/T2）：两条控制组在变更前后均绿（先 GREEN 后保持）。
- A4（R10/T1）：`parser_test.rs`、`pipeline_test.rs` 既有用例零修改通过（真解析错误字节等价的证据）。
- A5（R11/S16/T3）：四处清单行含 MATCH。
- 映射：R9→T1/T2、R10→T1/T2、R11→T3（Iteration 000 半面）；RTM 见 change `tasks.md`。

**Verification**

- S14/A1/A2：`cargo test --test foreign_key_test -- --test-threads=1 fk_match`（真实入口 execute_sql；自动）。
- S15/A3：同命令内控制组两条（自动）。
- A4：`cargo test --test parser_test --test pipeline_test -- --test-threads=1`（自动）。
- S16/A5：grep + 人工逐行核对（人工项：一句话记入 Act Response）。
- 全部判定直接观察命令输出/文档文本；无判定层。

**Gate 2 Readiness**

PASS——Step 1-5 审查全部通过（无 TBD；RTM 无 Missing/Simplified；tasks/design/Cycle 一致；Current-State Evidence 来自实际代码阅读 + 2026-12-08 探针实跑；调用方与测试入口已定位；范围无蔓延；Iteration Plan 全覆盖并过平衡审计；Act 以公共规则 + 本文即可开工；非实质未知仅余「文档行号漂移」置于 Risks；验证直指目标行为）。用户批准依 goal 注入（MS67 Scope 内 autopilot 例外，批准不降低检查标准）。

**Risks and Notes**

- README/SKILL.md 行号锚点按 master@5ae0757 采集；若 HEAD 漂移以 grep 关键词重定位（非实质）。
- CLI one-shot 对能力类失败新增 SQLSTATE 渲染是本设计的行为面变化（`ExitStatus::Sql` 第二载荷 Some）——由 proposal/design 明示（M22：用户可见面变化不得静默吸收）；CLI 渲染层的 suffix 呈现不在本任务改动面（渲染逻辑既有）。
- 扫描函数对多语句串（`parse_sql` 返回 Vec 的输入）按全文扫描——多语句串在漏斗点本就 `multi_statement_rejected`，扫描只影响解析失败串的报错通道，无行为风险。

## Act Response

- Status: reported

### 实际改动

- 新建 `src/parser/fk_match.rs`：`foreign_key_match_spelling(sql: &str) -> Option<&'static str>`——P5 判别（跳过 `Whitespace` 后，`Word(REFERENCES)` 之后任意距离出现 `Word(MATCH)+Word(FULL|PARTIAL|SIMPLE)` 相邻词对即命中；按 `Word.value` 大小写不敏感比较，不依赖 keyword 枚举；非词法 token 打断 MATCH 相邻性、不打断 REFERENCES 判别窗口；tokenizer 自身失败返回 `None`）。模块内单测两枚：判别矩阵命中半面（五种 FK 拼法 + 小写变体）、不命中半面（FTS 式 `MATCH`、字符串字面量含 "MATCH FULL"、REFERENCES 后无 MATCH 的声明、无 REFERENCES 的 MATCH FULL 词对）。
- `src/parser/mod.rs`：挂 `pub mod fk_match;`。
- `src/parser/ast.rs::parse_sql`：失败回退臂——sqlparser 解析失败时运行扫描，命中返回 `PlanError::UnsupportedConstraint("FOREIGN KEY MATCH FULL"|"FOREIGN KEY MATCH PARTIAL"|"FOREIGN KEY MATCH SIMPLE")`，未命中原样透出 `ParseError`；解析成功路径不运行扫描。
- `src/pipeline.rs`：`parse_stage` 返回类型 `String` → `PlanFailure`（真解析错误 message = `"Parse error: <sqlparser 文本>"`，经既有 `PlanFailure::from`，与旧漏斗拼装逐字节一致；空语句集 = `PlanFailure{message: "Parse error: Empty SQL", sqlstate: "42601"}`）；`PARSE_SQLSTATE` 改 `pub(crate)`（`parameter_count_mismatch`（:2240）不动、照常沿用）；四处漏斗改用 `failure.message`/`failure.sqlstate`——`execute_in_tx_with_params`、`execute_inner` 主臂、`plan_prepared`、`prepare_cursor_plan`。
- `src/cli/mod.rs`（one-shot `run_sql`）：42601 类保持 `ExitStatus::Sql(_, None)`，其余分类传 `Some(f.sqlstate)`（Preserve 条款；MATCH 点名现携 0A000 渲染，渲染逻辑既有）。
- `src/cli/session.rs`（会话漏斗，与计划的偏差 1）：`TextFailure::Parse` 载荷 `String` → `PlanFailure`；`execute_text` 与会话失败渲染同 one-shot 合同——42601 类 `None`、其余分类 `Some`。
- `src/dump_restore.rs::restore_replay`：`RestoreFailure::Parse.message` 直接取 `f.message`（真解析错误与 Empty SQL 逐字节等价）。
- `tests/foreign_key_test.rs`：邻接既有声明矩阵新增 4 用例——`fk_match_full_named_rejection_zero_side_effect`（T1 先行测试 + 零副作用）、`fk_match_spelling_declaration_matrix`（九形态 + 表未创建见证）、控制组 `non_fk_match_keeps_generic_parse_error`、`fk_match_control_without_spelling_succeeds`；既有用例（含 (9) MATCH 经解析层报错断言）逐字节未动。
- 文档（T3）：`README.md:343`、`README.zh-CN.md:343`、`rtsql-docs/SKILL.md:263`（Schema 行）与 `:268`（Refused 段 FK 部分）四处 FK 越界形态清单补 `MATCH FULL` / `MATCH PARTIAL` / `MATCH SIMPLE` 拼写；其余行逐字节未动（:268 行首 recursive CTEs 未动，属 Iteration 001 T10）。

### 与计划的偏差

1. `src/cli/session.rs` 漏斗（`execute_text` :905 → `TextFailure::Parse` → 渲染 :561）在 Plan Context 漏斗清单之外（Investigation Facts 生产调用方列表未含），类型化后不编译——按可直接定位的必要后果适配，合同取 `cli/mod.rs:1401` Preserve 条款同形；真解析错误退出形态逐字节等价（`"Parse error: " + 裸文本`、sqlstate `None`），能力点名携 `Some("0A000")`。
2. `src/pipeline.rs` 内部单测两枚编码旧 `String` 合同（`parse_stage_invalid_sql_returns_raw_parser_error`、`parse_stage_empty_sql_returns_empty_error`），随 `parse_stage` 合同变更为必要后果改写为类型化断言（前者更名 `parse_stage_invalid_sql_returns_typed_parse_failure`，断言单层前缀 + sqlstate 42601）。A4 保护的两集成文件（`parser_test.rs`、`pipeline_test.rs`）零修改通过。
3. `src/dump_restore.rs::select_all_rows`（:165）与 `src/cli/lifecycle.rs`（:1074）未改动：`PlanFailure` 的 Display 即 `message`，编译照旧；两处 SQL 为内部生成的 `SELECT * FROM <quote_ident 表>`，解析恒成功（与视图/CHECK 重解析同一论证），防御分支若触发会在包裹文本内多出规范 `Parse error: ` 前缀——不可达面，无可观察行为差异，不构成 Preserve 条款所指漏斗字节等价义务。
4. 文件格式：工作区 master 本就存在大范围 rustfmt 漂移（HEAD 基线 528 处，仓库无 rustfmt 配置）；本 Cycle 对改动文件做「新增漂移清零」（cli/mod.rs import 分组、dump_restore.rs match 臂收拢、fk_match.rs 两处 assert、pipeline.rs 一处 assert_eq），既有漂移一律未清理（Surgical Changes）；按文件计数核对，改动文件漂移数与 HEAD 基线持平。

### Gate 3 自检（逐任务）

- T1 PASS：目标文件/符号全部落地；扫描只在解析失败路径运行（`map_err` 回退臂，解析成功语句零变化）；判别矩阵单测全绿；`parameter_count_mismatch`、`fk_resolve_action`/`fk_reject_characteristics`、planner、sqlparser 依赖与版本零改动；真解析错误漏斗输出字节等价（类型化单测断言前缀与 42601；parser/pipeline/planner 集成面零修改通过）。构建无新增警告（仅既有 caller_operation_test/wal_pair_integrity_test 两未触碰测试文件的存量告警）。
- T2 PASS：九形态 needle + 0A000 全部成立；零副作用成立（拒绝后同名表可建、父写与子写通过 FK 门）；两控制组变更前 GREEN（RED 观察轮实跑：4 用例 2 passed / 2 failed，控制组在通过侧）与变更后 GREEN；既有声明矩阵用例未动；独立 TempDir、串行执行。
- T3 PASS：`grep -n 'MATCH'` 证实四处清单行各含 MATCH；人工逐行核对（S16/A5 人工项）：四处清单文字与 T1 实际拒绝面一致——三拼写均点名、与 `SET DEFAULT`/`DEFERRABLE` 族并列同清单、recursive CTEs 字样未动。

### 验证（真实运行）

- RED（变更前实跑）：`cargo test --test foreign_key_test -- --test-threads=1 fk_match` → 2 passed / 2 failed；失败消息 `expected error containing "FOREIGN KEY MATCH FULL", got: Parse error: sql parser error: Expected ',' or ')' after column definition, found: MATCH at Line: 1, Column 84`（与 Plan Context 起点探针一致）。
- GREEN（实现后）：同命令 → 4 passed（named / matrix / 两控制组）。
- 模块单测（最终状态）：`cargo test --lib -- --test-threads=1 parse_stage fk_match` → 5 passed。
- 受影响回归集（最终状态）：`cargo test --test foreign_key_test --test parser_test --test pipeline_test --test planner_test -- --test-threads=1` → 11 + 6 + 17 + 122 全部 passed（A4：parser_test/pipeline_test 零修改通过；planner_test 为 Iteration Plan 验证边界内 parse_sql 公共入口共享目标）。
- 全量 lib（格式收尾前实跑）：`cargo test --lib -- --test-threads=1` → 621 passed / 0 failed / 1 ignored；格式收尾只动排版，定向复跑上两条确认结论未失效。
- A5：`grep -n 'MATCH' README.md README.zh-CN.md rtsql-docs/SKILL.md` → 四处清单行各含 MATCH；`grep -n 'recursive CTEs' rtsql-docs/SKILL.md` → :268 行首未动。
- 格式核对：`cargo fmt -- --check` 对 HEAD 基线 worktree 逐文件计数比对，改动文件漂移数与基线持平，本 Cycle 未新增漂移。

### Experience Candidates

None

### 未解决问题

None（收口回归与文档终审属 Iteration 002 T11/T12，照计划执行）

## Plan Review

- Review Result: accepted

**Findings**

独立检查方式：完整阅读 `git diff 11df485..e43f5f0`（12 files，+444/−54）并对照 Act Response 逐项核对；未发现声明与代码不符、输出可疑或 diff 与声明偏离，无重跑情形（公共规则 › 验证），Act 已覆盖且结论未失效的验证全部沿用（来源：本 Cycle Act Response › 验证）。

1. **九拒绝形态 + 两控制组与里程碑 Scope 一致（核对通过）**：`tests/foreign_key_test.rs::fk_match_spelling_declaration_matrix` 恰为 FULL/PARTIAL/SIMPLE × 表级 / 列级内联 / `ON DELETE CASCADE` 前置九个 `expect_error_sqlstate(needle="FOREIGN KEY MATCH <拼写>", "0A000")`；父表照常可写 + 同名（无 MATCH）表重建成功为表不创建见证。`fk_match_full_named_rejection_zero_side_effect` 另含拒绝后同名建表 + 父写子写过 FK 门。SIMPLE 同面点名是 proposal 需求裁定 5（MS67 默认），边界内。两控制组断言形状正确：非 FK 上下文 MATCH 断言含 `"Parse error"` 且不含 `"FOREIGN KEY MATCH"`；无 MATCH FK 建表成功。
2. **真解析错误字节等价（代码级独立复核通过，含 Empty SQL 与 42601 通道）**：旧通道 = `parse_stage` 解出 `PlanError::ParseError` 内层裸文本（sqlparser 原文），漏斗拼 `"Parse error: "` 前缀；新通道 = `PlanFailure::from` 的 `ParseError` 专用臂取 `e.to_string()`（`src/pipeline.rs:184-187`），而 `PlanError::ParseError` Display 本身即单层 `"Parse error: "`（`src/parser/error.rs:85`）——不叠加 `Plan error: `，两路逐字节一致。Empty SQL 旧漏斗输出 `"Parse error: Empty SQL"` + 42601，新 `PlanFailure` 同值。四个 pipeline 漏斗（:1609/:2089/:2187/:2361）`Some(failure.sqlstate.to_string())` 对真解析错误 = 旧 `Some(PARSE_SQLSTATE)`；CLI one-shot（`src/cli/mod.rs:1399-1408`）与会话（`src/cli/session.rs:564-573`）对 42601 保持 `None`（与旧 `None` 等价），能力点名携 `Some("0A000")`——即 design D5 声明的行为面变化，非回归。多语句拒绝不经 `parse_stage` 失败路径，未触碰。
3. **`parameter_count_mismatch` 合同不变（核对通过）**：`PARSE_SQLSTATE` 仅 `const` → `pub(crate) const`，:2240 使用点 diff 未触碰；`fk_resolve_action` / `fk_reject_characteristics`、planner、sqlparser 依赖与版本均不在 diff 中。既有声明矩阵用例（含 (9) MATCH `is_err()` 断言）逐字节未动，变更前后均通过（该断言只断言失败，不锁消息）。
4. **T3 四处文档行与实际拒绝面一致（核对通过）**：`README.md:343`、`README.zh-CN.md:343`、`rtsql-docs/SKILL.md:263`（Schema 行越界形态括注）与 `:268`（Refused 段 FK 部分）均只在 FK 越界清单内补 `MATCH FULL`/`MATCH PARTIAL`/`MATCH SIMPLE` 拼写；`:268` 行首 `recursive CTEs` 未动（Iteration 001 T10 之面，T3 Forbidden 遵守）；其余文档内容不在 diff 中。清单文字与 T1 实际拒绝面（三拼写点名、0A000、同清单并列 SET DEFAULT/DEFERRABLE 族）一致。
5. **四项偏差分类（均非实质，不阻塞）**：
   - 偏差 1（session.rs 适配）＝ **Plan 遗漏**：Investigation Facts 生产调用方列表漏列 `src/cli/session.rs:913` 的 `parse_stage` 调用点（漏斗清单只覆盖 pipeline.rs 内部五处 + cli/mod.rs）。类型化后不编译，Act 按可直接定位的必要后果适配，合同取 cli/mod.rs Preserve 条款同形——处理正确；真解析错误退出形态逐字节等价（代码核对第 2 条），能力点名携分类与 one-shot 一致。
   - 偏差 2（pipeline.rs 内部两单测改写）＝ **Plan 遗漏**：Plan 未点名 src 内部单测编码旧 `String` 合同；A4 保护对象（`tests/parser_test.rs`、`tests/pipeline_test.rs`）经 diff 核实零修改，A4 本身成立。改写为 `parse_stage` 合同变更的必要后果，断言方向（单层前缀 + 42601）与字节等价结论一致。
   - 偏差 3（dump_restore.rs:165 / lifecycle.rs:1074 未适配）＝ 处理正确的边界情形：两处经 `PlanFailure` Display（= message）编译不变；SQL 为内部生成 `SELECT * FROM <quote_ident>`，解析恒成功，防御分支不可达；若触发仅包裹文本内多出规范前缀，不构成 Preserve 条款漏斗义务。非实质。
   - 偏差 4（rustfmt）＝ 非实质：改动文件新增漂移清零、既有漂移未清理，符合 Surgical Changes 与「不清理无关代码」。
   - 无 Act 偏离、无现状变化、无新证据类偏差。
6. **Minor findings（不阻塞，不要求修复）**：Act Response 记载 `execute_text` 行号 :905，实际 :913（Act 自身编辑导致的行号漂移，历史记载微差）；扫描窗口为「REFERENCES 之后任意距离」（T1 Forbidden 明文规定的 P5 模式），理论上解析失败且恰含该词序的非 FK 语句会走点名通道——只改报错通道、语句本就失败，属 design D5 既定取舍，非缺陷。
7. **验证结论沿用与静态一致性核对**：Act 报告的计数与代码状态逐一相符——`foreign_key_test` 11 / `parser_test` 6 / `pipeline_test` 17 / `planner_test` 122 个测试函数（`#[test]`/`#[tokio::test]` 计数）与回归集报告一致；lib 过滤 `parse_stage fk_match` 恰解析为 5 个测试（`parse_stage_*` 三枚 + `parser::fk_match::tests` 两枚按模块路径命中）；`fk_match` 过滤在 RED 轮 4 用例中 2 passed（两控制组）/ 2 failed（两拒绝用例）与用例结构一致。RED→GREEN 时序为单次 Act 提交内的过程记载，代码终态与全部断言形状与之相容，按环境默认可信沿用。
8. **Issue 候选**：None。

**Evidence**

- 独立阅读：完整 diff `11df485..e43f5f0`（12 files）；`src/parser/fk_match.rs` 判别逻辑（Whitespace 跳过、REFERENCES 判别窗口、MATCH+拼写相邻词对、非词法 token 打断相邻性、tokenizer 失败返回 None）与 T1 Forbidden 规定的 P5 模式逐条相符；`src/parser/ast.rs::parse_sql` 失败回退臂（解析成功路径不运行扫描）。
- 代码核对：`src/pipeline.rs:150-193`（parse_stage 类型化 + `From<PlanError>` ParseError 专用臂）、:1609/:2089/:2187/:2361 四漏斗、:2240 parameter_count_mismatch 未动；`src/parser/error.rs:85`（ParseError Display 单层前缀）与 sqlstate 映射（ParseError→42601、UnsupportedConstraint→0A000）；`src/cli/mod.rs:1399-1408`、`src/cli/session.rs:500-511/:564-573/:916`、`src/dump_restore.rs:525-530`、`src/dump_restore.rs:165` 与 `src/cli/lifecycle.rs:1074`（偏差 3 论证）。
- 文档核对：四处清单行 diff；`grep` 佐证（`:268` 行首 recursive CTEs 在位）。
- 沿用 Act Response 验证结论（来源：本 Cycle Act Response › 验证；静态核对无矛盾，未重跑）：RED 2 passed/2 failed、GREEN fk_match 4 passed、lib 过滤 5 passed、回归集 11+6+17+122 全绿、全量 lib 621 passed/0 failed/1 ignored（格式收尾前）、A5 grep 四处行。

**Follow-up Decision**

接受（accepted）：A1–A5 全部满足（证据见上），四项偏差全部非实质且已按必要后果正确处理，无需当前 Cycle 修复——不创建后继 Cycle，Iteration Plan（tasks.md Iteration 000 条目）保持不变。TDD、范围、字节等价不变量与 Surgical Changes 均未破坏。

**Next Cycle**

None（本 Cycle 完成；Iteration 000 的 Acceptance 已全部满足，无 rework/replan）

**Next Iteration**

`.agents/changes/2026-12-08-recursive-query-match/iterations/001-recursive-query/`（Iteration Map 下一逻辑 Iteration，T4–T10；目录与首个 Cycle 文件未展开——按 goal 授权由调度器依本 Review Result 派发展开，本 Review 不创建其产物）
