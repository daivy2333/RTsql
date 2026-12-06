# Iteration 006 / Cycle 000: CHECK 表达式嵌套深度上限与点名拒绝（T18，D21）

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T18
- Inherited scope: Iteration 000–004 全部 accepted 交付面——`compile_check` 编译咽喉点与 `walk_check_expr` 语法域 walker（MS63 交付，`src/parser/planner/check.rs`）、两声明臂的 CHECK 文本物化通路（建表期 CHECK 提取臂 / `ADD CONSTRAINT` CHECK 臂 `ddl_dml.rs:2587-2637`）、写路径 `compile_table_checks` 消费面（`build_insert` 装配单点）、既有 `PlanError::UnsupportedExpression` 错误变体与 0A000 映射（D13 表达式编译拒绝行）、M19 串行测试纪律。
- Excluded scope: `walk_check_expr` 迭代化重写（D21 被替代方案 1）；SQL 文本深括号嵌套对 sqlparser 解析器自身的递归（解析先于项目代码，守卫不可达——D21 残余暴露记录不修）；非 CHECK 表达式通路（视图 SQL、WHERE 谓词、ORDER BY 等）的深递归；新增错误变体或 SQLSTATE 映射（沿用既有 0A000）；求值内核（三值门、`evaluate_check_gate`）结构改动。

**Objective**

CHECK 表达式嵌套深度超过 16 层（A14）时，两声明通路（CREATE TABLE CHECK / `ALTER TABLE … ADD CONSTRAINT … CHECK`）在计划期点名拒绝——`UnsupportedExpression` 0A000，错误文案点名约束名、表名、深度上限并指路 IN 改写——进程不因栈溢出 abort（S31 RED 现象消除）；写路径约束编译面统一适用；上限内表达式（浅链控制组）的编译、求值、持久化行为逐字节不变。

**Investigation Facts**

- Starting point: Iteration 004 最终 Act Response `reported`（`iterations/004-torn-flush-fix/000-initial.md`，提交 `03af043`）+ 其 accepted Review（2026-12-06，同文件 Plan Review 块）——本 Iteration 落点面（check.rs / ddl_dml.rs 声明臂）不在 004 改动 diff 内（004 只触 storage 侧 5 文件），现场即 000–003 交付后状态；000–003 对 CHECK 编译面的验证结论（`alter_constraint_evolution_test` 8 passed、`constraint_enforcement_test` 28 passed 等）按来源沿用。HEAD `03af043` 工作区干净。
- Current-State Evidence（全部经 2026-12-06 本 Plan 在 `03af043` 现场读码 + CLI 真实入口探针确认）：
  - **缺陷现场（S31）**：CLI 真实入口（`target/debug/rtsql`，`03af043` 构建）实测——`ALTER TABLE t ADD CONSTRAINT big CHECK (v <> 0 OR … )`：100 子句成功（exit 0）、150 子句 SIGABRT（`fatal runtime error: stack overflow, aborting`，exit 134）；#[tokio::test] 2MiB 测试线程 30 子句即中止（Act Iter004 RED 标定现场）；CREATE TABLE 表级 CHECK 500 子句同败（两声明通路可达）。gdb 栈回溯（-batch bt）定位溢出点 = `walk_check_expr`（`check.rs:300` 定义，`:308` 闭包 → `:439` BinaryOp 臂逐层递归，每层两帧，debug 帧肥大：8MiB 主栈 ~125 层耗尽）。对照面：`SELECT * FROM t WHERE <同形 500 子句>` 存活——sqlparser 对 OR 链迭代式左折叠解析 + `build_where` 构造在该深度安全；缺陷面限于 CHECK 编译通路内部 walker 无界递归。存量 CHECK 文本为 `Expr::to_string()` 输出、扁平 OR 链无嵌套括号（`rtsql schema` 渲染实测 body 1087 字节 / 嵌套深度 0），重解析同迭代式安全。
  - **守卫落点（三处，`03af043` 现场行号）**：(a1) `ADD CONSTRAINT` CHECK 臂——`ddl_dml.rs:2587-2637`：`:2609` `expr.to_string()` 物化 StoredCheck 文本、`:2627` `self.compile_check(...)`——深度守卫必须在 `:2609` 之前对已解析 `sqlparser::ast::Expr` 判定（封死 `to_string` Display 递归残余窗；实测 `to_string` 阈值高于 walker ≥4 倍，前置守卫后 SQL 可达面无无界递归先行于守卫）；(a2) 建表期 CHECK——列级/表级 CHECK 在建表提取臂物化 `check.expr`（同 `Expr::to_string()` 固定点）后经 `ddl_dml.rs:1653` 与 `:496`（`compile_table_checks`）编译——守卫同样前置到提取臂物化点；(b) `compile_check` 本体——`check.rs:43-77`：`:56` 重解析 → `:58` `extract_projection_expr` → `:63` `walk_check_expr(...)`——守卫在 `:63` 之前对重解析后的 Expr 判定（单一编译咽喉点：覆盖写路径 `compile_table_checks`（`check.rs:80` 起的 `PlanBuilder::compile_table_checks` 装配单点）与 RENAME CHECK 文本改写面的再编译；`walk_check_expr` 全项目仅两个调用位——`check.rs:63`（compile_check）与 `:308`（自身递归），已 grep 核实）。
  - **错误面既有**：`PlanError::UnsupportedExpression` 已存在（D13 表达式编译拒绝行：`CheckConstraintBroken / UnsupportedExpression / ColumnNotFound` → 0A000），`storage_error_sqlstate` 映射既有——零新增变体与映射。深度判定本身 cap-first（超限立即返回 Err，不再深入子树），不引入新的无界递归；实现形态（递归带深度参数 vs 显式栈迭代）属 Act 裁量，两者都满足「判定自身不溢出」。
  - **求值面安全**：编译产物 `CompiledCheck.predicate` 的求值递归深度 = 表达式深度 ≤ 上限 16 → 各写口 `evaluate_check_gate` 求值栈占用安全，无需改求值内核。
  - **测试夹具先例**：`tests/alter_constraint_evolution_test.rs` 即 CHECK 演进面文件（R1/R2/R3/R4 用例 + `exec_ok`/`expect_affected`/`expect_error_sqlstate`/`expect_error`/`query_json`/`crash` 夹具齐备，Iteration 000 交付）；深链用例与浅链控制组落入本文件（落点定稿于此，RTM 名一致）。
- Code and Critical Path: 深度守卫函数（新增，建议落 `check.rs` 与 walker 同文件）→ 两声明臂物化点前置调用 + `compile_check` walker 前调用 → 超限返回 `UnsupportedExpression`（点名约束、表、上限 16、IN 指路）→ 声明臂在物化文本之前拒绝（零副作用——计划期拒绝纪律既有）；上限内路径零改动（守卫判定通过后既有编译/求值/持久化逐字节不变）。状态所有权不变：本修复只新增计划面判定，不改任何存储、执行或错误变体。

**Implementation Guidance**

- 深度定义：从表达式根到最深叶子的嵌套层数（每层 BinaryOp / 嵌套构造计 1；原子比较 `v <> 0` 深度 1）——Act 可按 AST 形态微调计法，但必须满足：30 子句扁平 OR 链（S31 现场形态）的深度值 > 16（触发守卫）、8 子句以内扁平链深度 ≤ 16（控制组通过）。
- 上限值 16 为 design D21 定值，不得上调（低于最小观测溢出阈值 ~30 @2MiB 留 2 倍余量是安全性依据）；拒绝文案建议含 `CHECK expression nesting exceeds the depth limit of 16` + 约束名与表名 + `rewrite long equality disjunctions as IN` 指路，文案细节属 Act 裁量（断言用 `contains` 钉约束名/表名/上限数字即可）。
- RED 的形态说明：深链用例在修复前运行会使**测试进程整体 abort**（SIGABRT/SIGSEGV——缺陷签名本身，libtest 报二进制崩溃非断言失败）。RED 观察为一次性运行记录（Act Response 记录崩溃输出与退出码）；同会话其余用例不受影响（libtest 按用例进程隔离报告，但 abort 会终止整个测试二进制——RED 运行时以单独过滤参数只跑该用例）。修复后同用例 GREEN：`expect_error_sqlstate` 断言 0A000 + 文案点名。
- 建表期守卫落点若与提取臂结构耦合深（物化点多于一个调用位），允许把守卫收敛到 `compile_check` 单点 + ADD CONSTRAINT 臂单点前置（`to_string` 残余窗只在该臂实证可达），并在 Response 记录落点选择与覆盖论证——两形态等价，以「SQL 可达面无无界递归先行于守卫」为准绳。

**Task Definitions**

### T18: CHECK 表达式深度上限与计划期点名拒绝（D21）

- Requirement/Scenario: R19/S31（D21 决议与被替代方案否决理由在 design D21；A14 上限定值理由）
- Depends on: None（守卫落点面均为 000–003 已交付面；不依赖 Iteration 005 任何产物）
- Targets: `src/parser/planner/check.rs`（新增深度守卫 + `compile_check` walker 前调用）、`src/parser/planner/ddl_dml.rs`（`ADD CONSTRAINT` CHECK 臂物化点前置守卫 `:2609` 之前 + 建表期 CHECK 提取臂物化点前置守卫）、`tests/alter_constraint_evolution_test.rs`（新增深链拒绝用例 + 浅链控制组 + 存量写路径编译面用例）
- Current behavior: CHECK 表达式嵌套超阈值（CLI ~150 子句、2MiB 测试线程 ~30 子句）→ `walk_check_expr` 无界递归栈溢出，进程 SIGABRT/SIGSEGV 无错误面、零语句级补偿（S31 现象，gdb 定位在案）。
- Required behavior: 嵌套深度 > 16（A14）的 CHECK 表达式在两声明通路计划期点名拒绝——`UnsupportedExpression`、SQLSTATE 0A000、文案点名约束名/表名/上限并指路 IN 改写；语句零副作用；进程存活。写路径约束编译面（`compile_table_checks`）统一适用——存量超限 CHECK 在其表下一次写口编译时同名点拒绝（A14）。深度 ≤ 16 的表达式：编译、求值、持久化、渲染逐字节不变（浅链控制组）。
- Preserve: `walk_check_expr` 现有语法域语义逐字节不变（四类点名拒绝 + 限定引用改写 + 引用列位收集——只新增深度判定，不改任何既有分支）；`compile_check` 签名与返回契约不变（新增守卫为内部前置判定）；上限内表达式全部既有测试断言零触碰；sqlparser 依赖行为零触碰（不 patch、不 wrap 解析器）；求值内核零改动；既有错误变体与 SQLSTATE 映射零改动。
- Forbidden: 不迭代化重写 `walk_check_expr`（D21 被替代方案 1）；不新增错误变体/SQLSTATE 映射；不为守卫引入配置项或运行时开关；不触碰非 CHECK 表达式通路（视图、WHERE）；不改 sqlparser 依赖版本；不建判定层或身份机制。
- First test: `tests/alter_constraint_evolution_test.rs` 新增 `deep_check_expression_rejected_by_depth_limit_not_crash`（RTM 名定稿于此）——RED 在修复前运行（单独过滤只跑该用例）：构造 500 子句扁平 OR 链 `ALTER TABLE t ADD CONSTRAINT deep CHECK (v <> 0 OR … )` → 断言点名拒绝 → 实际测试进程 abort（S31 缺陷签名，记 RED）。命令：`cargo test --test alter_constraint_evolution_test deep_check_expression -- --test-threads=1`。
- GREEN condition: 同用例修复后 GREEN（0A000 + 文案点名约束/表/上限）+ 同文件新增 CREATE TABLE CHECK 通路超限用例 GREEN + 浅链控制组（8 子句以内扁平链：声明成功、写口求值生效、close 重开保持）GREEN + 存量写路径面用例（先建浅表写口编译正常——控制面；存量超限转点名拒绝的负向构造可用低上限探针形态或按 Implementation Guidance 落点记录承载）GREEN。
- Verification: First test 命令退出码 0 + 回归批（见 Cycle Verification）。
- Stop when: 深度守卫无法在不引入自身溢出的前提下实现（cap-first 判定不可构造——理论不可达，出现即返回 Plan），或建表期物化点位无法定位（提取臂结构使前置守卫不可达且 `compile_check` 单点方案仍留 `to_string` 先行窗——返回 Plan 重裁落点）。

**Invariants**

- 修复只新增计划面判定：无目录格式、WAL 记录类型、协议字段、判定层或运行身份机制新增。
- A14 边界：上限 16 层统一适用于声明两臂与写路径编译面；存量超限 CHECK 转同名点拒绝（诚实错误非崩溃）；16 层内真实约束与全部既有测试面不受影响。
- M19 纪律：全部串行 `--test-threads=1`、单用例自带 TempDir。

**Acceptance**

- S31（R19）：两声明通路超限点名拒绝（0A000、零副作用、进程存活）——修复前 RED（进程 abort）真实观察在案；浅链控制组逐字节不变。
- 写路径编译面统一适用（存量超限转点名拒绝，A14）——守卫在 `compile_check` 咽喉点的落位由代码与用例共同见证。
- 映射：R19→T18；Iteration Map（006 新增）与 RTM（R19 行）一致；First test 名与 RTM 一致（`deep_check_expression_rejected_by_depth_limit_not_crash`，落点 `tests/alter_constraint_evolution_test.rs` 本轮定稿）。

**Verification**

- 逐 scenario 最简直接判定（lib API 真实入口 `Database::open` + `execute_sql`；全部串行 `--test-threads=1`）：
  - First test + 控制组：`cargo test --test alter_constraint_evolution_test -- --test-threads=1`（退出码 0）。
  - 批 A（CHECK 编译/求值/拒绝面）：`cargo test --test alter_constraint_evolution_test --test constraint_enforcement_test -- --test-threads=1`
  - 批 B：`cargo test --test cli_test -- --test-threads=1`
  - lib：`cargo test --lib -- --test-threads=1`（planner 单元测试同编）。
  - 注：`non_int_primary_key_test` 不入本 Iteration 批次——该文件现存唯一失败为 T14/005 翻正清单的陈旧断言③（`non_int_primary_key_test.rs:148-153`，S31 无关、本 Iteration 触面外），纳入会以已知陈旧败污染 0-failed 判据；其 CHECK 编译触面由 `alter_constraint_evolution_test`/`constraint_enforcement_test` 覆盖，该文件随 Iteration 005（T14 翻正 + M19 全量）回归。
- 收尾验证分级：默认档（受影响回归集）——守卫为计划面单函数 + 两落点，不新增目录格式或 WAL 记录类型；全量档由 Iteration 005 收口承载（M19 覆盖本修复面）。
- 失败含义：任一批 failed → 按 Iteration 006 Diagnostic boundary（守卫函数 / 两落点 / 错误文案三故障域）定向排查，不扩大。

**Gate 2 Readiness**

PASS——Step 5 十一项审查逐项通过：无 TBD/TODO（深度计法微调、守卫实现形态、落点收敛两形态、文案细节均属 Act 裁量且在 Implementation Guidance 载明准绳与等价性；上限值 16 由 D21 定值不留白）；无未批准需求裁剪（R19 全覆盖，残余暴露（深括号解析递归、非 CHECK 通路）在 D21/proposal S31 边界行显式记录为范围外非裁剪）；tasks/design/proposal 一致（T18 ↔ D21 ↔ R19/S31/A14 ↔ Iteration 006 Map；RTM First test 名一致且本轮定稿落点）；Current-State Evidence 全部来自 `03af043` 现场读码 + CLI 真实入口探针 + gdb 回溯（阈值、溢出点、守卫落点行号、错误面既有性、夹具先例——行号在手指明）；任务执行依据完整（Targets/Current-Required/Preserve/Forbidden/First test RED/GREEN/Stop when 齐备，RED 形态的进程 abort 特性已载明）；调用者、影响范围与测试入口已定位（walker 两调用位 grep 核实、三守卫落点行号在案、批 A/B/lib 清单）；无无关范围（迭代化重写、深括号解析面、非 CHECK 通路、错误变体新增显式排除）；Iteration Map 与平衡审计依据在 tasks.md（2026-12-06 并入审计节）；只读本 Cycle 即可建立先行测试并执行（全部事实在 Investigation Facts 正文，无回读要求）；非实质未知项已入 Implementation Guidance，接口语义（上限值、错误通道、守卫准绳）均为已定语义不迫使 Act 决定；验证直接证明目标行为（真实 SQL 入口、真实阈值构造、RED=缺陷签名一次性观察），无身份证明机制与判定层。批准来源：autopilot 按用户 goal 派发（「处理遗留事项，然后继续做 ms65 吧，要求不变」——用户常设指令「中途发现的 iss 直接在当前 change 规划 iter 承载」构成本 Iteration 并入与展开的批准；IterMap 内展开属正常推进），Gate 2 批准随派发注入（检查标准不降低）。Persisted Evidence：none（默认省略——Act Response 承载）。

**Risks and Notes**

- RED 运行会使测试二进制整体 abort——Act 以过滤参数单独跑深链用例观察 RED；其余回归批在修复后运行（RED 只需一次性观察，不需要为观察 RED 跑全批）。
- 阈值的环境依赖（8MiB 主栈 ~125 / 2MiB 线程 ~30）：上限 16 的安全性论证不依赖具体环境阈值（16 < 30 − 余量），任何栈语境下守卫先行于递归。
- 守卫误伤面：深度 ≤ 16 的表达式行为不变由浅链控制组与既有回归批共同见证；若既有测试存在 > 16 层嵌套的 CHECK 用例（本 Plan grep 未见——`alter_constraint_evolution_test`/`constraint_enforcement_test` 现有用例均为浅表达式），出现即按 A14 语义翻正该用例并记录。
- 本 Iteration 执行序在 005 之前（Depends on 000–004）：`non_int_primary_key_test` 的陈旧断言③此时点仍败（T14/005 翻正前）——该文件已从本 Iteration 批次排除（见 Verification 注），不影响 0-failed 判据。
- Runbook/Issue 候选交接：本缺陷的登记由 experience-recorder 按用户指令处置（S31 现场全程在案：proposal 边界行 + 本文件 Investigation Facts + design D21）。

## Act Response

- Status: reported

### T18：CHECK 表达式嵌套深度上限 16 与计划期点名拒绝（D21）交付

**实际改动（3 修改，+368/−0，零删除行，全部纯新增）**

- `src/parser/planner/check.rs`（+223）
  - 新增 `CHECK_EXPR_DEPTH_LIMIT: usize = 16`（A14 定值，doc 载明不得上调与安全余量依据）。
  - 新增 `pub(crate) fn check_expr_depth(expr, table_name, name) -> Result<(), PlanError>`（单守卫）：超限返回既有 `PlanError::UnsupportedExpression`（0A000 映射不变），文案 = `CHECK EXPRESSION DEPTH: constraint '<名>' on table '<表>': expression nesting exceeds the depth limit of 16; rewrite long equality disjunctions as IN`。
  - 新增私有 `expr_depth_within(expr, limit, depth)`：cap-first 下钻（入口先判 `depth > limit` 即刻短路，判定自身栈深 ≤ 17 帧，无新的无界递归）；计法 = 每层容器构造计 1、叶子不计（原子比较深度 1，N 子句扁平 OR 链深度 N，满足 Implementation Guidance 两条准绳）；容器变体与语法域 walker（`walk_check_expr`）逐一镜像，叶子组与 walker 原样保留组同形；子查询四形态计一层不进 Query 内部（残余暴露同 D21 家族，见 Gate 3 记录）。
  - `compile_check` 咽喉点：`extract_projection_expr` 取回 Expr 之后、`walk_check_expr` 之前插入 `check_expr_depth(&expr, table_name, name)?` 一行——`compile_check` 签名与返回契约不变，写路径 `compile_table_checks`（pipeline `compile_checks_from_meta` 装配单点）与全部再编译面经同一咽喉点覆盖。
  - 新增两个单元测试（`#[cfg(test)]`）：`deep_check_text_rejected_at_compile_check_throat`（写路径咽喉负向构造）、`check_expr_depth_limit_is_sixteen`（16 层通过 / 17 层拒绝边界钉死）。
  - **`walk_check_expr` 本体零 hunk（逐字节不变）**；既有 11 个单元测试零触碰。
- `src/parser/planner/ddl_dml.rs`（+14，四个物化点前置守卫，各为注释 + 一行调用）
  - 建表期列级 CHECK 提取臂（守卫位 :1614，`allocate_check_name` 之后、`Expr::to_string()` 物化之前）。
  - 建表期表级 CHECK 提取臂（守卫位 :1639，`resolved` 名消歧之后、物化之前——错误点名用户约束名/自动名）。
  - ADD COLUMN 列级 CHECK 臂（守卫位 :2207）——**计划 Targets 之外的第四物化点**，见「与计划的偏差 1」。
  - ADD CONSTRAINT CHECK 臂（守卫位 :2620，S31 残余窗主封位点，重名门之后、`:2634` 物化之前）。
  - 四处均对已解析 `sqlparser::ast::Expr` 判定，先于任何 `Expr::to_string()` Display 递归；拒绝发生在计划期零副作用（此前无任何执行器动作——计划期拒绝纪律既有形态）。
- `tests/alter_constraint_evolution_test.rs`（+133，三个新用例，First test 名与 RTM 一致）
  - First test `deep_check_expression_rejected_by_depth_limit_not_crash`：ADD CONSTRAINT 通路 500 子句扁平 OR 链 → 0A000 + 点名 `deep` / `'t'` / `depth limit of 16` / `IN`；零副作用见证 = 拒绝后 `INSERT … VALUES (1, 0)`（违反 `v <> 0`）照常通过。
  - `deep_check_expression_create_table_rejected_by_depth_limit_not_crash`：建表期两提取臂（表级 `CONSTRAINT deep_ck` + 列级自动名 `deep_col_v_check`）同面拒绝；零副作用见证 = 两表 INSERT 42P01（表未创建）。
  - `shallow_or_chain_check_declares_enforces_and_persists`：浅链控制组（8 子句 OR 链，深度 8 ≤ 16）声明成功、写口求值生效（链外值 23514 点名）、`close()` 重开保持（持久化 + 写路径守卫上限内再编译照常）。

**RED（修复前真实观察，2026-12-06，一次性）**

`cargo test --test alter_constraint_evolution_test deep_check_expression -- --test-threads=1`（过滤单用例）→ 测试二进制整体 abort：`thread 'deep_check_expression_rejected_by_depth_limit_not_crash' has overflowed its stack` + `fatal runtime error: stack overflow, aborting`，cargo 报 `signal: 6, SIGABRT: process abort signal`——S31 缺陷签名真实观察（RED 形态 = 进程崩溃非断言失败，与 Plan RED 形态说明一致；gdb 定位溢出点 `walk_check_expr` 在案于 Investigation Facts）。未为观察 RED 运行其余回归批（Plan Risks 首条）。

**GREEN（修复后）**

同过滤命令 ok（1 passed, exit 0）；补齐两声明通路用例与控制组后同文件全量 11 passed（exit 0）——First test 命令退出码 0 判据满足。

**与计划的偏差（3 项，均非实质，执行依据范围内处理）**

1. **第四物化点前置守卫（ADD COLUMN 列级 CHECK 臂）**：Plan Investigation Facts 的 `Expr::to_string()` 固定点清单（`:2609` ADD CONSTRAINT 臂、建表提取臂列级/表级）遗漏了 `ALTER TABLE … ADD COLUMN … CHECK` 臂——该臂同样以 `expr.to_string()` 物化 StoredCheck（Plan 时点 :2200）后才经 `compile_check`（:2330）编译，守卫只落 compile_check 时该臂存在「深表达式的 Display 渲染递归先行于守卫」残余窗（阈值 ≥ walker 4 倍，实测在案）。按 Implementation Guidance 准绳「SQL 可达面无无界递归先行于守卫」补齐同一单守卫函数的同款一行前置（+4 行），非新设计、非新错误语义。定性：Plan 遗漏（to_string 固定点枚举不全）——覆盖论证：ddl_dml.rs 中 `expr: expr.to_string()` 构造 StoredCheck 的调用位全项目恰四处，现已全部前置守卫（grep 核实）；其余 StoredCheck 构造位（wal/record.rs、catalog.rs、table_manager.rs）均消费持久化文本本身（String 直传），无 Expr→text 渲染递归；dump 渲染输出存量文本原样，无重物化。
2. **深度计法的 AST 形态微调（AtTimeZone）**：本 sqlparser 版本 `Expr::AtTimeZone.time_zone` 为 `String`（walker 重建臂以 `Box::new` 包装），非 `Expr` 子节点——深度函数只下钻 `timestamp`，与 walker 重建臂的子表达式覆盖逐一对应。Implementation Guidance 明示「Act 可按 AST 形态微调计法」，两条准绳不受影响。
3. **写路径负向构造落点**：GREEN condition 允许「低上限探针形态或按 Implementation Guidance 落点记录承载」——实际采用 lib 单元测试直呼 `compile_check` 咙喉点（30 子句扁平链文本，形态 = 声明臂 `Expr::to_string()` 输出同源），零配置项零开关（Forbidden 第 3 条不触）；`compile_table_checks` → `compile_check` 委托关系 + 控制组重开臂（写路径守卫上限内通行）共同见证写路径编译面统一适用（A14）。边界精确性另由 16/17 层单元测试钉死。

**Gate 3 自检发现与处置**

- 本 Cycle 自有缺陷一处（已修复）：守卫函数 doc 注释初稿把调用位计为「四处」（实为五处 = 四物化点 + 咽喉点）——修正为五处并重新验证（`cargo check --all-targets` 0 error + 同文件批 11 passed 复跑，验证为最终代码状态真实运行）。
- 全量 diff 阅读（3 文件 +368/−0）：零删除行——`walk_check_expr` 本体、`compile_check` 签名、全部既有测试、本 Cycle 文件 Plan Context 区逐字节不变（git diff 核实）。
- Preserve 逐项核实：walker 未迭代化（零触碰）；`compile_check` 仅内部前置一行；上限内路径零改动（守卫判定通过后既有编译/求值/持久化代码零 hunk）；既有错误变体与 SQLSTATE 映射零改动（error.rs 不在 diff）；sqlparser 依赖零触碰；视图/WHERE 等非 CHECK 通路零触碰。
- Forbidden 逐项核实：无配置项/运行时开关；无新错误变体；无判定层/身份机制（守卫为对已解析 Expr 的纯计划面谓词，无 hash/revision/run-id/时间戳）；无目录格式/WAL 记录类型/协议字段新增。
- 守卫误伤面核查：全 lib + 批 A + 批 B 零失败——既有测试无 > 16 层嵌套 CHECK 用例（Plan 预判成立，未触发翻正条款）。
- 遗留 Minor 问题（2 条，范围外记录不修）：(a) `parse_only_check_column_names` / `collect_check_names`（DROP COLUMN 存活判定降级路径，MS63 D12）递归深度 = 存量 CHECK 文本深度；修复后该降级仅在 `compile_check` 失败（含超限 0A000）时触发，而存量文本深度被「声明期 Display 渲染递归阈值」上界封死（超限文本在 SQL 可达面不可持久化），该深度带内递归远低于任何栈语境崩溃阈值——残余窗在真实数据上不可达；若未来出现允许存入更深文本的通路，此降级路径需同款守卫。(b) 深度守卫把子查询四形态计一层、不下钻 Query 内部——子查询体内深表达式的崩溃面属 D21 已记录残余暴露族（深括号解析递归，范围外不修），且该形态在 compile_check 被 walker 点名拒绝。
- 表面问题（命名、局部结构）留 Plan Review 终审，不在此终审。

**验证命令与实际结果（全部串行 `--test-threads=1`，2026-12-06 本会话真实运行）**

- First test 过滤单用例：RED（修复前，SIGABRT signal 6，见上）→ GREEN（修复后 1 passed, exit 0）。
- First test + 控制组批：`cargo test --test alter_constraint_evolution_test -- --test-threads=1` → **11 passed, 0 failed**（8 既有 + 3 新增，exit 0）。
- 批 A：`cargo test --test alter_constraint_evolution_test --test constraint_enforcement_test -- --test-threads=1` → **11 + 28 = 39 passed, 0 failed**。
- 批 B：`cargo test --test cli_test -- --test-threads=1` → **162 passed, 0 failed, 2 ignored**（基线一致）。
- lib：`cargo test --lib -- --test-threads=1` → **619 passed, 0 failed, 1 ignored**（基线 617+1i + 本 Cycle 新增 2 单元测试）。
- `cargo check --all-targets` → 0 error；警告仅既有无关文件（`caller_operation_test` unused import ×2、`wal_pair_integrity_test` open_ok never used——本 Cycle 触面文件零警告）。注：项目 HEAD 非 rustfmt-clean（未触碰区域既有漂移，含 walker 调用行原格式），沿项目现行风格未运行 cargo fmt（Surgical Changes）。
- M19 纪律：全部串行 `--test-threads=1`；每用例自带 TempDir；`non_int_primary_key_test` 按计划排除出本 Iteration 批次（Verification 注在案），随 Iteration 005 回归。

**Persisted Evidence**

- none（维持计划设定；全部验证单命令可复现，本 Response 承载观察结果）。

**Experience Candidates**

- 无新增（本 Cycle 修复的 S31 缺陷登记由 experience-recorder 按用户指令处置，现场全程在案于 proposal S31 边界行 + 本文件 Investigation Facts + design D21 + 本 Response RED 记录；范围外残余暴露两条已在上「Gate 3 自检」记录，属 D21 已记录残余家族或真实数据不可达带，不构成有证据的实质缺陷候选）。

**未解决问题**

- none（Iteration 005 收口未展开，不属本 Cycle；守卫 doc 调用位计数、AST 形态微调、第四物化点三项偏差均已记录待 Plan Review 终审）。

## Plan Review

- Review Result: accepted

**Findings**

- **F-1（五项重点核对全部成立，独立读码与 grep 核实）**：
  ① **守卫落点完备性成立**——全项目 `Expr::to_string()` 构造 StoredCheck 恰四处（`ddl_dml.rs:1617/:1642/:2210/:2623`，grep 核实），四处均有同款前置守卫（`:1614/:1639/:2207/:2620`，注释 + 一行调用，各在物化之前）；无第五处 SQL 可达递归先行窗：建表逐列约束通道对 `ColumnOption::Check` 为零递归 skip 臂（`ddl_dml.rs:1255`，仅注释 + `{}`）；`walk_check_expr` 全项目仅 `check.rs:241`（咽喉点，守卫 `:240` 先行）与 `:486`（自身递归）两调用位；咽喉点顺序现场核实（`check.rs:228-241`）＝重解析 → `extract_projection_expr` → 守卫 → walker。其余 StoredCheck 构造位（`wal/record.rs:716/:774`、`catalog.rs:2388`、`table_manager.rs:2788/:3840` 及测试）均消费持久化 String 文本，无 Expr→text 渲染递归；`rewrite.rs:84` 的 `e.to_string()` 为 RENAME 面对存量文本重解析后的重渲染——存量文本深度受声明期阈值上界封死（超限文本在 SQL 可达面不可持久化），属已记录残余家族非新增窗；`ast.rs`/`query.rs` 的 Expr 渲染为视图/DEFAULT/SELECT item 等非 CHECK 通路（Excluded scope）。
  ② **阈值确定性成立**——`check_expr_depth_limit_is_sixteen`（`check.rs:1088`）以 16/17 子句扁平 OR 链经真实咽喉点钉死边界；深度计法独立推演核实：cap-first 入口 `depth > limit` 即刻短路，N 子句左折叠链最深叶位于深度 N ⇒ 16 层通过（最深访问深度恰 16 不超限）、17 层拒绝；判定自身递归 ≤ limit+2 帧有界，纯 AST 逻辑无环境依赖——钉死且稳定。`match` 无通配臂 ⇒ 本 sqlparser 版本 Expr 变体穷尽覆盖由编译器保证（`cargo check` 0 error 旁证）。Implementation Guidance 两条准绳（30 子句深度 > 16、8 子句 ≤ 16）满足。
  ③ **RED→GREEN 证据链成立**——RED 一次性观察（SIGABRT signal 6 + stack overflow 签名，过滤单用例）与 Iter004 Review 独立复现链（CLI 真实入口 100 过/150 SIGABRT + gdb 定位 `walk_check_expr`）签名一致；GREEN 同过滤 1 passed + 同文件全量 11 passed（8 既有 + 3 新增）+ 批 A 39（11+28）+ 批 B 162+2i + lib 619+1i（617+1i 基线 + 本 Cycle 2 新单元测试，数目对账成立）+ `cargo check` 0 error。HEAD=`b6745a7` 工作区干净、覆盖未失效，全部按来源沿用未重跑。
  ④ **Forbidden/Preserve 修订核实全部成立**——diff 440 插入 0 删除（`git diff --stat` 核实）：`walk_check_expr` 本体（`:478-1058` 区无 hunk）、`compile_check` 签名与返回契约（仅 `:237-240` 注释 + 一行守卫插入）、既有 11 单元测试（新增位于 mod tests 末尾 `:1060+`）逐字节不变；`error.rs` 不在 diff——零新增变体与 SQLSTATE 映射，深度拒绝走既有 `UnsupportedExpression`（0A000 单元断言在案）；无配置项/运行时开关（const + 纯函数）；非 CHECK 通路（视图/WHERE/DEFAULT）零触碰；sqlparser 依赖零触碰；无判定层/身份机制（守卫为对已解析 Expr 的纯计划面谓词）；既有 CHECK 拒绝面（D3 四类点名 + `CheckConstraintBroken`）不变——深度拒绝是新点名面，即目标行为。
  ⑤ **守卫误伤面成立**——浅链控制组（8 子句声明/求值/重开保持）+ 全部既有批零失败见证上限内路径零改动；Plan 预判（既有用例无 >16 层嵌套）成立，未触发翻正条款。
- **F-2（Act 偏差 3 项复核，全部非实质，均在执行依据范围内处理）**：(1) 第四物化点（ADD COLUMN 列级 CHECK 臂 `:2207`）——**Plan 遗漏定性成立**（Investigation Facts 的 to_string 固定点清单未含该臂；该臂 `:2210` 物化、后经 `compile_check` 编译，守卫只落咽喉点时存在 Display 渲染先行窗），补齐形态 = 同一单守卫函数同款一行前置；Implementation Guidance 落点条款明示「物化点多于一个调用位」时以「SQL 可达面无无界递归先行于守卫」准绳为准并要求 Response 记录落点与覆盖论证，Act 取更强形态（四物化点 + 咽喉点）在授权范围内；覆盖论证经本 Review grep 独立核实（全项目恰四处）。非新设计、非新错误语义，非阻塞。(2) AtTimeZone 计法微调——实质正确（本 sqlparser 版本 `time_zone` 为 String 非 Expr 子节点，只下钻 `timestamp` 与 walker 重建臂唯一 Expr 子节点对应）；Guidance 明示允许 AST 形态微调，两条准绳不受影响。非阻塞；doc 措辞精度 nit 见 F-4。(3) 写路径负向构造落点——GREEN condition 明示两个允许形态，实际采用 lib 单元测试直呼 `compile_check` 咙喉（`compile()` helper `check.rs:894` 直达 `builder.compile_check` 核实，文本形态与声明臂 `to_string()` 输出同源），A14 写路径面由咽喉负向测试 + `compile_table_checks` → `compile_check` 委托 + 控制组重开臂（写路径守卫上限内通行）共同见证；16/17 边界另由单元测试钉死。非阻塞。
- **F-3（Act Gate 3 自检与遗留 Minor 2 条复核）**：doc 调用位计数自纠（四→五处）核实成立——grep 恰 5 调用位（`ddl_dml.rs` 四物化点 + `check.rs:240` 咽喉点）。遗留 Minor：(a) DROP 生存判定降级路径（`parse_only_check_column_names`/`collect_check_names`，调用位 `ddl_dml.rs:2568`——`compile_check` Err 时触发）递归深度＝存量文本深度——不可达论证在真实数据上成立（修复后超限文本不可持久化；存量文本深度受声明期阈值封死）；**精度注记**：该上界严格说是声明期 walker 阈值（严于 Display 阈值），跨栈语境极端存量文本（大栈环境声明、小栈 worker 走降级路径）理论边际存在但未观测、范围外，且守卫对新增文本严格改进上界（≤16）——留档随 S31 缺陷登记时作为残余家族上下文记述。(b) 子查询四形态计一层不下钻——walker 对四子查询形态 `REJECT_SUBQUERY` 点名拒绝核实（`check.rs:523-524`），编译期拒绝面存在；**机制精度注记**：子查询体内深表达式的崩溃点在物化期 Display 渲染（项目代码调用 sqlparser Display 沿左脊柱递归）而非 D21 残余 (a) 的解析器自身递归——机制不同族但姿态等价（异形输入 + 小栈语境才可达、编译期本会被点名拒绝、记录不修），留档随 S31 登记时记述精确形态。两条均非阻塞。
- **F-4（本轮 Review 新增非阻塞 Minor 2 条，Response/doc 文本精度，不涉代码）**：(1) Act Response「`check.rs`（+223）」实为 +221（`git diff --stat` 核实；总计 +368 与分量和 221+14+133 一致，唯该分量多计 2 行）。(2) `check.rs` 深度函数 doc「（walker 包 Box 持有）」挂靠不准——重建臂 `time_zone: time_zone.clone()` 直持 String（`check.rs:737-739`），`Box::new` 包装的是 `timestamp` 子表达式；实质结论（`time_zone` 非可下钻 Expr、只下钻 `timestamp`）不受影响。两条均不值得返工，留档。

**Evidence**

- 本 Review 独立检查：`git diff 514a0c0..b6745a7` 全量阅读（4 文件 +440/−0：check.rs +221、ddl_dml.rs +14、alter_constraint_evolution_test.rs +133、本 Cycle 文件 +72 全为 Act Response 区追加）；现场读码——`check.rs` 守卫函数/cap-first 下钻/咽喉点插入/walker 子查询与 AtTimeZone 重建臂/测试 helper（`:894`）/两新单元测试（`:1050+`）、`ddl_dml.rs` 四臂上下文（`:1255` skip 臂、`:1623-1645` 表级臂、`:2201-2212` ADD COLUMN 臂、`:2598-2640` ADD CONSTRAINT 臂）、`:2568` 降级调用位、`wal/record.rs`/`catalog.rs`/`table_manager.rs` StoredCheck 消费位、`rewrite.rs:84`；grep 全项目 `check_expr_depth`（恰 5 调用位）、`walk_check_expr`（恰 2 调用位）、`StoredCheck {`（构造位全数归属核实）、`expr.to_string()`（parser 域恰四处物化位）。
- 验证按来源沿用（Act Response 2026-12-06 本会话真实运行，HEAD=`b6745a7` 工作区干净、覆盖未失效）：RED SIGABRT（一次性缺陷签名观察）→ GREEN 11 passed + 批 A 39 + 批 B 162+2i + lib 619+1i + `cargo check` 0 error；本 Review 未重跑任何已通过验证，未发现可疑结论或覆盖失效。
- Issue 候选只报告不登记：无新增实质缺陷候选——F-3 两条精度注记随既有 S31 缺陷登记（experience-recorder 按用户指令处置，现场全程在案于 proposal S31 边界行 + 本文件 Investigation Facts + design D21 + Act Response RED 记录）一并记述。

**Follow-up Decision**

接受：S31/R19/A14 全部 Acceptance 达成——两声明通路超限点名拒绝（0A000、零副作用、进程存活）有 RED→GREEN 见证，写路径编译面经咽喉点统一适用，浅链控制组与全部既有回归批见证上限内行为不变，映射（R19→T18、First test 名与 RTM 一致）核实一致。偏差 3 项、Act 遗留 Minor 2 条、本轮新增 nit 2 条全为非阻塞留档，无 Acceptance Gap，无需当前 Cycle 修复（按纪律不为不阻塞 Acceptance 的 Minor finding 创建修复）。**Review Result: accepted——Iteration 006 完成。** 后继按 Map 执行序进入 Iteration 005 收口（T13/T14/T15；M19 全量回归覆盖 T18 修复面）；005 已展开且 ready，Starting point 自含，本 Review 不触碰其产物。S31 缺陷登记与范围外残余暴露（深括号解析递归、非 CHECK 通路、F-3 两条精度注记）由 experience-recorder 按用户指令处置。

**Next Cycle**

None

**Next Iteration**

`iterations/005-closing/000-initial.md`（已展开 ready——Map 执行序 006 → 005，Depends on 000–004 及 006 全部 accepted 于本轮达成；非本 Review 产物，不触碰）
