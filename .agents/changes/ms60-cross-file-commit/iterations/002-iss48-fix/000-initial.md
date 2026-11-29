# Iteration 002 / Cycle 000: ISS48 测试断言同步修复——param_binding_test `$N` 断言与 MS59 交付意图对齐

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T14（`tasks.md` 任务清单 Iteration 002 行）
- Inherited scope: R14 / S20（`proposal.md` 增补需求，权威缺陷记录 ISS48）；change 级约束——测试串行（构建 `-j 2`、`--test-threads=1`）、可归因质量门（clippy all-targets 退出码 0、触及文件 fmt 0 差异）、`proposal.md`「明确不做」全表；MS59 交付语义为意图权威（其归档 design D3，取证命令见 Investigation Facts）；Iteration 000/001 已交付成果零回退（本轮仅触及 `tests/param_binding_test.rs`，与已交付面零文件交集）。
- Excluded scope: 产品代码任何改动（含 `src/parser/**`——ISS48 定性为测试策略级实质缺陷，产品行为是 MS59 交付的意图行为）；占位符方言其他面（`?N`/命名/DDL/混用拒绝面——既有拒绝用例不动）；全量套件（验证边界已分级，理由见 Verification boundary）；语句层接线与调用方操作（003/004）。

**Objective**

`tests/param_binding_test.rs` 28 例全绿：t5 的 `$1` 半段断言从旧拒绝面同步为 MS59 交付的意图行为（接受 + 显式索引），`?1` 拒绝断言保留，文件头见证面注释与 MS59 后现实一致；全量分批的 `param_binding_test` 所在批（原 B9）恢复可达「failed 0」——为 003 的全量验证解除阻塞。ISS48 关闭。

**Investigation Facts**

- Starting point: 分支 `changes/ms60-cross-file-commit` @ 本 Review 提交（Iteration 001 Cycle 000 已 accepted，T3–T7 交付在 `3ee8702`）。缺陷与产物基线：
  - 失败现场已双重复现：MS60 全量分批 B9（Act Response 验证表，退出 101、27 passed / 1 failed、单例复核确定性）+ Act `git stash -u` 后基点 `3a484f4` 同文案复现（先于本 Cycle）；master `b7636ba` 为缺陷引入时点（ISS48 Environment 字段）。
  - 本 Plan 独立复核（只读 git，2026-11-29）：`git diff b7636ba..3ee8702 -- src/parser/ tests/param_binding_test.rs` 为空——change 分支全程未触及缺陷面，失败与本 change 全部改动零文件/语义交集；`499b293`（MS59 合并，父 `91f11ac`/`9308991`）第二父血统含 MS59 归档产物。
- Current-State Evidence（2026-11-29 本 Plan 实读，行号对应 worktree 当前状态；`tests/param_binding_test.rs` 与 master `b7636ba` 逐字节一致——上条零触碰已核实）：
  1. `tests/param_binding_test.rs`（649 行，28 个测试函数——B9 计数 27+1 吻合）：t5 `t5_numbered_placeholder_form_is_rejected_by_name` 位于 :117–132。`?1` 半段 :120–124：`parse_one("SELECT a FROM t WHERE a = ?1")` → `expect_err("must reject ?1")` + 错误串含 `?1` 断言——**仍成立，保留**。`$1` 半段 :127–131：`parse_one("SELECT a FROM t WHERE a = $1")` → `expect_err("must reject $1")`（:128，失败点）——实际收到 `Ok(1)`，确定性 RED。测试注释 :119「`?N` / `$N` 点名拒绝——只支持一套位置式方言」`$N` 半句过期。
  2. 同文件文件头见证面注释 :6：「`?N`/`$N` 形态点名拒绝」（T5 见证描述行）——`$N` 半句过期，属同步面。
  3. `src/parser/placeholder.rs`（只读参照，本轮零改动）：模块文档 :13——`$N` 显式索引形态改写 `__param_{N-1}`（N ≥ 1），参数个数 = 已见最大 N；`dollar_positional_number` :113（`$<digits>` 文本匹配）；改写臂 :164–190（`$N` → `__param_{N-1}`，混用裸 `?` 与 `$N` 点名拒绝）；既有混用拒绝助手 `is_mixed_form_error` :870-873（`'?'` + `'$N'` 双点名）。
  4. 模块单元见证 :877 `dollar_n_rewrites_to_explicit_index`（:876-886）：`SELECT name FROM t WHERE id = $1` → `expect("$1 must be accepted")` → count 1 → 改写文本 `__param_0`——**MS59 交付意图的同文件内权威形态**（同步断言照此形态书写）。
  5. MS59 design D3（意图语义权威，取证 `git show 499b293^2^:.agents/changes/ms59-network-service-session/design.md`）：「实现：`Walker::handle_value` 新增分支——文本匹配 `$<digits>`（N ≥ 1）时改写为 `__param_{N-1}`（显式索引），计数取已见最大 N；同一语句混用裸 `?` 与 `$N` → 计划期点名拒绝（42601 文案族）；`?N` / `:name` / `@name` 与 DDL 内占位符的拒绝面不变」。其调查事实「现有测试没有锚定 `$N` 拒绝文案的断言」即同步缺口所在——MS59 同步了模块单元、漏掉本集成测试（ISS48 根因，Confirmed）。
  6. 验证配方：`cargo test -j 2 --test param_binding_test -- --test-threads=1`（目标批）；`cargo test -j 2 --lib -- --test-threads=1`（lib 批 @ `3ee8702` = 554 passed / 0 failed / 1 ignored，Act Response B0 行；placeholder 单元在批内）。环境：Linux x86_64（WSL2），cargo/rustc 1.99.1，worktree target/ 热。
- Code and Critical Path: 本轮唯一触及文件 = `tests/param_binding_test.rs`（t5 用例体 :119–131 + 文件头注释 :6）。无产品路径、无调用链变化：`assign_placeholder_indices`（`src/parser/placeholder.rs::97` 起）行为按 MS59 D3 既有现实不动，测试期望向其对齐。

**Task Definitions**

### T14: param_binding_test `$N` 断言与 MS59 交付意图同步（ISS48）

- Requirement/Scenario: R14 / S20
- Depends on: None
- Targets: `tests/param_binding_test.rs::t5_numbered_placeholder_form_is_rejected_by_name`（用例体 :119–131）；同文件文件头见证面注释 :6。测试名与用例组织（保留单用例 / 拆分两用例 / 改名）为非实质选择留给 Act，唯一硬要求：同步后测试文件不再含「`$N` 被点名拒绝」的过期声称（:6 注释与 :119 注释同步）。
- Current behavior: t5 `$1` 半段 `expect_err("must reject $1")`（:128）实际收到 `Ok(1)`——确定性失败（B9 退出 101；单例复核与基点归因双重复现）。
- Required behavior: 仅测试期望同步——(a) `?1` 半段拒绝断言逐字保留（`expect_err("must reject ?1")` + 错误串含 `?1`）；(b) `$1` 半段改为断言接受与显式索引语义：`assign_placeholder_indices` 返回 `Ok(1)`（count 1），语句改写含 `__param_0`（形态照模块单元 :877 `dollar_n_rewrites_to_explicit_index`——同文件内既有权威写法）；(c) 文件头 :6 与用例 :119 注释同步为 MS59 后现实（`?N` 点名拒绝保留；`$N` 接受并显式索引；混用点名拒绝）。
- Preserve: `src/parser/**` 与全部产品代码零改动；`?N`/`:name`/`@name`/DDL/混用拒绝面与 MS59 `$N` 语义不回退（模块单元 :877 等 554 项 lib 单元零回退）；文件内其余 27 例不动；MS59 design D3 意图语义为唯一对齐权威。
- Forbidden: 修改任何 `src/**` 文件；削弱或删除 `?1` 拒绝断言；改动混用/DDL/键位拒绝用例；为「让测试变绿」引入产品行为变化或测试特判；触碰其他 Iteration 交付面。
- First test: RED 已在册，无需重建——ISS48 双重复现即 TDD Bug 分支的复现测试与 RED 观察（B9 批退出 101 单例确定性失败 + `git stash -u` 基点 `3a484f4` 同文案复现，来源：Iteration 001 Cycle 000 Act Response 验证表 B9 行与 ISS48 证据节）。修复前可选复核命令 `cargo test -j 2 --test param_binding_test -- --test-threads=1 t5_numbered_placeholder_form_is_rejected_by_name`（预期单例失败于 :128 `expect_err`）。
- GREEN condition: 同命令（不带过滤）28 例全绿（0 failed）；`cargo test -j 2 --lib -- --test-threads=1` 基线计数不回退（@ `3ee8702` = 554 passed / 0 failed / 1 ignored）、placeholder 模块单元全绿。
- Verification: 见下方 Verification 表 T14 行。
- Stop when: 同步后的断言在产品现状下仍失败（即产品行为与 MS59 D3 意图不一致——产品回归，返回 Plan 处置，不得改产品代码迁就）；`$1` 改写语义与模块单元 :877 断言冲突（调查失实，返回 Plan）。

**Invariants**

- 产品代码零改动：`src/**` 在本 Iteration 不出现于 diff。
- MS59 交付语义权威：`$N` 接受 + 显式索引（D3）；`?N`/命名/DDL/混用拒绝面不回退；同步方向 = 测试期望 → 产品现实，绝不反向。
- 测试期望同步不掩盖产品缺陷：若断言失败暴露产品回归，按 Stop when 返回 Plan，不以放宽断言方式消化。
- 测试全程串行（构建 `-j 2`、`--test-threads=1`——M19）；不新增身份证明机制或判定层。

**Acceptance**

1. T14 同步面：`cargo test -j 2 --test param_binding_test -- --test-threads=1` 28 例全绿——`?1` 拒绝断言保留、`$1` 断言接受（count 1 + `__param_0`）、注释同步。映射 R14、T14、S20。
2. 回归面：lib 批零回退（554/0/1 基线计数不回退，placeholder 单元在批内）。映射 R14 边界保持、Invariants。
3. 质量门：clippy all-targets 退出码 0、触及文件 fmt 0 差异。映射 change 级可归因质量门约束。

**Verification**

全部命令串行执行（`-- --test-threads=1`）；构建一律 `-j 2`（M19）。

| 目的 | 命令 | 通过条件 |
|---|---|---|
| RED（已在册，沿用不重跑） | 来源：Iteration 001 Cycle 000 Act Response B9 行 + ISS48 证据节（双重复现） | `$1` 半段确定性失败于 :128（`Ok(1)`）——本 Iteration 修复对象 |
| T14 GREEN | `cargo test -j 2 --test param_binding_test -- --test-threads=1` | 28 passed / 0 failed（含同步后的 t5） |
| 回归面 | `cargo test -j 2 --lib -- --test-threads=1` | 0 failed、passed ≥ 554（基线计数不回退）、ignored 1 |
| clippy 门 | `cargo clippy -j 2 --offline --locked --all-targets --message-format=short` | 退出码 0（`pipeline.rs:301` 基线 1 条保留；触及文件 0 告警） |
| fmt 门 | `rustfmt --check --edition 2021 tests/param_binding_test.rs` | 0 差异 |

验证档位分级理由（收尾验证分级）：默认档受影响回归集——纯测试期望同步、单测试文件、产品代码零改动、无格式/原语/公共面触碰（公共规则 › 验证 默认档）。**不跑全量套件**：全量绿由下一轮 003 的全量分批自然见证（其验证边界为 M19 分批全量）；本轮全量与 003 全量重复覆盖同一状态，且 003 排在本轮之后必须经过该批——理由随本 Iteration Plan 入档（`tasks.md` Iteration 002 Verification boundary）。

**Gate 2 Readiness**

PASS（2026-11-29）。批准来源：autopilot goal 注入 + M23 常设规则（用户 goal 原话「后续在auto模式下发现的iss都直接登记后在当前存活change规划新iter进行解决，这是技能体系内允许的」——本增补 Iteration 的创建与 Gate 2 批准检查点视为已批准，检查标准不降低）。计划审查逐项通过：无 TBD/TODO（同步形态具体到断言与注释行号，`$1` 期望照模块单元 :877 权威写法钉死）；无未批准裁剪（R14 为纯测试期望同步，产品代码零改动是需求本体；RTM 无 Missing、无 Simplified）；tasks/design/proposal 一致（T14/R14/S20 三处同步登记，tasks.md Map 重编号完成）；Investigation Facts 来自当次实读与只读取证（测试现状 :117–132、模块单元 :877、MS59 D3 归档正文、零触碰核实）；任务含完整执行依据（RED 已在册 + GREEN 条件 + 命令 + Stop when）；影响范围与测试入口已定位（单文件单用例，无产品调用链）；无关范围未触碰（`src/**` 全列为 Forbidden）；验证直接证明目标行为（同文件既有权威形态对照，无判定层）；Persisted Evidence 省略（none——全部命令可低成本复现，四问无法回答 required 的项不存在）。SKIPPED：仓库级 `cargo fmt --check` 与 deny clippy（基点既红，可归因质量门替代——授权来源同前两 Gate）。无 BLOCKED。

**Risks and Notes**

- 本轮 GREEN 后全量套件才恢复「每批 failed 0」可达性——该见证属 003 的全量分批验证边界，不在本轮 Acceptance 内（排轮理由：003 验证含全量分批，过期断言必须先修复）。
- 测试名 `t5_numbered_placeholder_form_is_rejected_by_name` 与同步后内容（`$1` 接受断言）语义不再完全贴合：改名/拆分为非实质选择留给 Act（Targets 行已载明唯一硬要求）。
- ISS48 的系统性教训（变更后断言未同步的集成测试覆盖缺口）已由 Recorder 在 ISS48 条目记载；本轮不重复登记。
- 留给 Act 的非实质选择汇总：t5 的命名与用例组织；注释措辞（事实行已钉死）。

## Act Response

- Status: reported

### 实际改动

唯一触及文件 `tests/param_binding_test.rs`（+7/−8；`git diff --stat` 仅此一文件，`src/**` 零触碰）。T14 全部完成：

- t5 用例改名 `t5_numbered_placeholder_form_is_rejected_by_name` → `t5_numbered_placeholder_qn_rejected_dollar_n_accepted`（Plan Targets 授权的非实质选择；保留单用例，测试总数 28 不变）。
- `$1` 半段（原 :127–131）由 `expect_err("must reject $1")` 改为断言 MS59 D3 交付意图：`assign_placeholder_indices(&mut stmt).expect("$1 must be accepted")`（count = 1）+ `stmt.to_string().contains("a = __param_0")`（谓词位改写容器断言，同文件 t4 既有权威写法；语义照模块单元 `dollar_n_rewrites_to_explicit_index` :877——expect Ok + count 1 + `__param_0`）。
- `?1` 半段（:120–125）拒绝断言逐字保留（`expect_err("must reject ?1")` + 错误串含 `?1`——diff 中为未变更上下文行）。
- 用例注释 :119 同步：「`?N` / `$N` 点名拒绝——只支持一套位置式方言。」→「`?N` 点名拒绝、`$N` 接受并改写显式索引；混用裸 `?` 与 `$N` 仍点名拒绝（MS59 D3）。」并给 `$1` 半段新增注释「个数取已见最大 N，改写为显式索引 `__param_0`」。
- 文件头见证面注释 :5 同步：「`?N`/`$N` 形态点名拒绝」→「`?N` 形态点名拒绝、`$N` 接受并改写显式索引」。
- 全文件 `$N` 过期声称清零（grep 复核：仅存两处同步后注释，均无「`$N` 被点名拒绝」声称）。

### 与计划的偏差

全部非实质、在执行依据内：

1. 行号微漂移：文件头 `$N` 过期半句实位于 :5（Plan 记 :6）；t5 用例体实跨 :117–133（Plan 记 :117–132）。目标文本无歧义，同步面与 Plan 指定完全重合。
2. 「混用点名拒绝」事实落位：Plan (c) 事实集含混用点名拒绝，但本文件无混用用例（grep 证实），故写入用例注释（真实产品事实，`placeholder.rs` 模块单元 `is_mixed_form_error` :870–873 见证）而非文件头见证列表——见证头条目一律对应本文件用例，避免制造新的「注释声称超出本文件测试」漂移（ISS48 同型风险）。
3. 改写文本断言采用 `stmt.to_string()` 容器断言（含 `a = __param_0`）而非模块单元的 `selection_placeholder_text` 精确等值——Plan 钉死语义为「语句改写含 `__param_0`」（容器语义），且 `selection_placeholder_text` 是 `placeholder.rs` 测试模块内部助手、集成测试不可达；集成文件内既有权威写法即 t4 的 `to_string()` 容器断言。
4. 测试名与用例组织（Plan 明示留给 Act）：保留单用例 + 改名（见实际改动第 1 条）。

### 自检

- Gate 3（需求符合）：(a)(b)(c) 逐项落地；`src/**`、其余 27 例、`?N`/命名/DDL/混用拒绝面零触碰；禁止项（改 `src/**`、削弱 `?1` 断言、测试特判、触碰其他 Iteration 交付面）逐项未违反；Gate 证据覆盖 Task Definition 通过条件（见验证节）。
- Gate 3（代码质量）：diff 无计划外修改（两处 hunk 均在 Plan 指定同步面内）；无新增告警（clippy 触及文件 0 条）；GREEN 非错误原因通过——RED（`expect_err` 收 `Ok(1)`）→ GREEN（断言翻转后产品现实满足）证明断言同步是失败消除的唯一变量。
- Gate 4：Verification 表 5 行全部真实运行满足（见验证节）；Persisted Evidence `none`（计划既定，全部命令可低成本复现）。
- change 结构自检：tasks.md 任务表无逐任务状态字段，本 Cycle 状态由 Act Response 承载（Iteration 001 前例 `3ee8702` 同型，未触碰 tasks.md）；design D16 与已实现行为一致；Iteration 002 / Cycle 000 文件齐全；Plan Review 保持 `pending` 未触碰。
- 自检发现并修复：无。遗留 Minor：无。

### 验证

全部串行（`-j 2`、`--test-threads=1`，M19）。环境：Linux x86_64（WSL2），cargo/rustc 1.99.1，worktree target/ 热。

| 目的 | 命令 | 实际结果 |
|---|---|---|
| RED 复核（改动前） | `cargo test -j 2 --test param_binding_test -- --test-threads=1 t5_numbered_placeholder_form_is_rejected_by_name` | `panicked at tests/param_binding_test.rs:128:55: must reject $1: 1`——`expect_err` 收 `Ok(1)`，与 Plan Current behavior 一致；0 passed / 1 failed / 27 filtered out |
| T14 GREEN | `cargo test -j 2 --test param_binding_test -- --test-threads=1` | 退出 0；28 passed / 0 failed / 0 ignored（含同步后 `t5_numbered_placeholder_qn_rejected_dollar_n_accepted`） |
| 回归面 | `cargo test -j 2 --lib -- --test-threads=1` | 退出 0；554 passed / 0 failed / 1 ignored——基线计数不回退（`@3ee8702` = 554/0/1），placeholder 模块单元（含 `dollar_n_rewrites_to_explicit_index`）在批内全绿 |
| clippy 门 | `cargo clippy -j 2 --offline --locked --all-targets --message-format=short` | 退出 0；`pipeline.rs:301` 基线 1 条保留；触及文件 0 告警（其余告警均在未触及既有文件） |
| fmt 门 | `rustfmt --check --edition 2021 tests/param_binding_test.rs` | 退出 0——0 差异 |

Acceptance 1/2/3 全部满足。未跑全量套件（验证档位默认档，Plan Verification boundary 既定理由：全量绿由 Iteration 003 全量分批自然见证）。

### Experience Candidates

None。

### 未解决问题

None。

## Plan Review

- Review Result: pending
