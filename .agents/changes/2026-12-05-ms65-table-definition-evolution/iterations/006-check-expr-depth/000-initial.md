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
