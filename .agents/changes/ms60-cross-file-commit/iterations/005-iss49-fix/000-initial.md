# Iteration 005 / Cycle 000: ISS49 修复——s7_sigterm 夹具退出刺激确定性化

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T15（`tasks.md` 任务清单 Iteration 005 行）
- Inherited scope: R15（`proposal.md`）；design D17（`design.md`，根因裁定与修复形态权威）；S7 的 MS58 信号合同（SIGTERM→143 / SIGINT→130、信号退出路径回滚联动参与文件——已验收 Stable result，本轮保持面）；change 级约束——测试串行（构建 `-j 2`、`--test-threads=1`、批间串行）、可归因质量门（触及文件 clippy all-targets 退出码 0、fmt 0 差异）；Iterations 000–004 已交付成果零回退。
- Excluded scope: 产品信号面任何语义变更（`src/**` 零触碰——D17 期望形态；Act 取得推翻裁定的实证时按 Stop when 返回 Plan）；MS58 143/130 合同变更；sleep 加大窗口或任何时序掩盖；`tests/group_tx_session_test.rs` 同文件其余 7 例与共用夹具的重排清理；其他 flaky 测试的泛化排查；ISS49 的登记与状态管理（recorder 权威——`master` @ `7d5833b` 已登记，本轮只修复）。

**Objective**

`tests/group_tx_session_test.rs::s7_sigterm_rolls_back_participants` 从偶发失败变为确定性通过：SIGTERM 成为子进程唯一退出刺激（夹具删除「kill 后立即 drop stdin」的并发 EOF 刺激），断言面不变（exit 143 + 重开两文件均无未提交写），修复后连续 10 次运行全绿（GREEN 判据）；`group_tx_session_test` 全文件、`cli_session_test` 与 lib 批零回退；产品代码 `src/**` 零改动。

**Investigation Facts**

- Starting point: 分支 `changes/ms60-cross-file-commit` @ Plan 交付提交（产品码 = `e1663c0`，本轮交付前的当前代码状态；下文行号全部对应 Plan @ `e1663c0` 逐文件实读）。Iterations 000–004 全部 accepted（004 最终 Review 见 `iterations/004-caller-operations/000-initial.md` Plan Review）。可沿用的验证结论（来源注明）：004 Act Response——s7 偶发失败的定向审计与决定性实验（stash 后基点 `8fc9fed` 产品码 3 次运行 2 失败 1 通过；本 Cycle 产品面 `src/cli/**`、`src/network/**`、`src/wal/**` diff 为空）；003 基线 2756/0/3 全绿在档。缺陷登记：ISS49（`.agents/issues/ISS49-group-tx-session-s7-sigterm-eof-race.md`，`master` @ `7d5833b`，处置 scheduled → 本 Iteration）。Linux x86_64（WSL2），cargo/rustc 1.99.1；构建 `-j 2`、测试 `--test-threads=1`。

- Current-State Evidence（全部 2026-11-29 本 Plan @ `e1663c0` 逐文件实读；根因裁定权威 = design D17）：

**失败现场（s7_sigterm_rolls_back_participants，`tests/group_tx_session_test.rs:560-597`）**

1. 夹具序列：spawn（piped stdin，:124-136）→ 写入 `ATTACH 'o' AS o; BEGIN; INSERT INTO t VALUES (3,'c'); INSERT INTO o.u VALUES (5,'z');` 并 flush（:565-568）→ `wait_until_lock_held(o.db)` 锚定参与者已开（:571——顺序 stdin 处理保证 BEGIN 与 INSERT t 已先行）→ `sleep(300ms)` 窗口垫（:572）→ `libc::kill(child.id(), SIGTERM)`（:573）→ **紧接 `drop(stdin)`**（:574）→ `wait_cli`（:576，:138-173——60s deadline 轮询 try_wait，超时 kill+panic）→ 断言 exit 143（:577-583）+ 重开两文件无该写（:585-596）。
2. 失败形态（004 Act Response 定向审计在档）：期望 143，实际 exit 0 且 stderr 含 `uncommitted transaction was rolled back at exit`——子进程走了 **EOF 收尾路径**（`rollback_at_exit`，`src/cli/session.rs:281` → :596-606 提示文案 :602；`src/cli/mod.rs:1444` 为 one-shot 同文案）而非信号路径（Term 分支 → `ExitStatus::Signaled(15)` → 128+15=143，`src/cli/mod.rs:92` 映射）。
3. 复现与归属：基点 `8fc9fed`（产品码与 003 accepted 基线一致）3 跑 2 失败 1 通过——基点既有不稳定，非 004 引入（004 对 cli/network/wal/信号面 diff 为空）。ISS49 登记（recorder，`master` @ `7d5833b`）。

**候选 (a) 产品信号安装窗口——证据排除（design D17）**

4. 信号源安装点：`execute_session_command`（`src/cli/mod.rs:821`）在打开主库**之前**创建一对持久信号源（:834-835 `os_signal(Interrupt)`/`os_signal(Terminate)`，design D7 注释「先于打开创建……两对流之间的信号不丢失」），stdin 读线程 :836 `spawn_stdin_reader()`；打开窗口的信号竞争由 :838-843 `open_with_env` 的专用 `tokio::select!`（sigterm/sigint 分支）覆盖。
5. 注册前到达的 SIGTERM：`os_signal`（`src/cli/session.rs:110-119`）内 `tokio::signal::unix::signal(sig)` 注册 libc handler；注册前到达 → **默认处置 = 进程被 SIGTERM 杀死 → shell 观察 143**——与断言一致，不可能产出观察到的 exit 0。观察到的 exit 0 只有在 handler 已安装（信号被记录而非致死）时可达。候选 (a) 因此被排除为失败根因。
6. 注册失败形态：`Err(_) => Box::new(NeverSignal)`（:115-118）——永不触发的替代品。若 SIGTERM 流注册失败，子进程对 SIGTERM 无响应，靠 EOF 退出——该形态在本夹具下为「永不 143」，但 s7 在基点多次通过证明注册在正常环境成立，NeverSignal 非本竞态根因。

**信号优先语义与通知路径不对称（竞态机制）**

7. 主循环三处 `tokio::select!` 全部 `biased` 且信号分支在前：语句执行 :312-319、EOF 收尾执行 :369-376、等待输入 :430-439（sigterm → sigint → input）。biased 语义 = 每次唤醒按书写顺序轮询，多分支同时就绪时在先者胜——**信号通知已进入 tokio `Signal` 流时信号分支必胜**。
8. 通知到达机制不对称（竞态窗口本体）：EOF 事件路径 = 读线程 `read_line` 返回 0 → `sender.send(InputEvent::Eof)` 进无界 mpsc channel（`session.rs:42-49`）→ channel waker **直接**唤醒任务（无 epoll 参与）；SIGTERM 路径 = signal-hook handler 写自管道 → epoll → tokio I/O driver 下一次 reactor 轮询 → `Signal` 流 waker → 任务唤醒（`session.rs:84-96` `OsSignalSource::wait` → `stream.recv()`；:110-119 `os_signal`）。夹具 `kill()` 与 `drop(stdin)` 背靠背（:573-574）时两个刺激同时在途：EOF waker 先于信号通知被 reactor 处理，主循环在 :430-439 的等待输入 select 以 Eof 分支返回 → `eof_seen = true` → EOF 收尾 exit 0。产品侧不存在锚定「内核在途信号通知顺序」的诚实手段——任何产品侧「等一等再选」都是时序掩盖（禁止同款）。
9. 信号路径本身已验证正确：s7 在基点与 004 各有通过运行；MS58 Stable result（143/130 映射 :92、信号退出路径回滚联动参与文件）为已验收合同，本轮零触碰。

**夹具确定性化依据**

10. `wait_cli`（:138-173）60s deadline 轮询 `try_wait`，超时 kill + panic（:164-167）——stdin 保持打开时，若信号路径断裂（含 NeverSignal 形态），子进程不会自行退出 → **确定性 RED（超时 panic）而非挂死或漂移**：夹具修复同时增强了对信号面断裂的检测力。
11. `wait_until_lock_held`（:177-192）已锚定 ATTACH/BEGIN/INSERT 尝试完成（参与者文件锁可观察）；:572 的 300ms sleep 是窗口垫——本轮非修复机制，保持或以确定性锚点替代均可（非实质，见 Risks）。
12. 先例参照：SIGTERM 夹具沿 `tests/cli_session_test.rs` :760-830 先例形态（004 文件头注释在案）；同文件 s7 的 EOF 变体 `s7_interactive_eof_rolls_back_participants`（:525-555）不受影响——其退出刺激本就是 EOF，无竞态。

**Code and Critical Path**

T15 触及面 = `tests/group_tx_session_test.rs::s7_sigterm_rolls_back_participants` 单用例（:560-597）：删除 :574 的「kill 后立即 `drop(stdin)`」——stdin 写端保持打开跨 `kill()` 与 `wait_cli`（子进程退出观察后再处置，`wait_cli` 内部 `child.wait()` 已收尸；写端句柄随函数作用域析构即可）；信号成为唯一退出触发 → 确定性 143。断言面、夹具助手、其余 7 例零改动。产品代码 `src/**` 零改动（D17 期望形态；`src/cli/**` 只读参照）。

**Task Definitions**

### T15: s7_sigterm 夹具退出刺激确定性化——SIGTERM 路径 10 连跑稳定

- Requirement/Scenario: R15 / S21
- Depends on: None（修复对象为既有测试夹具；产品码基线 = `e1663c0`）
- Targets: `tests/group_tx_session_test.rs::s7_sigterm_rolls_back_participants`（:560-597——根因位 :573-574 背靠背 kill/drop）
- Current behavior: `kill()` 后立即 `drop(stdin)`——SIGTERM 与 EOF 两个退出刺激同时在途、无顺序锚点；EOF waker 先被处理时子进程走 EOF 收尾（exit 0 + `uncommitted transaction was rolled back at exit`）而非信号路径（143），断言偶发失败（基点 `8fc9fed` 3 跑 2 败在档——ISS49；004 验证批同现 1 例）
- Required behavior: stdin 写端保持打开跨 `kill()` 与 `wait_cli`（子进程退出观察后再处置）——SIGTERM 成为唯一退出触发；断言面不变（exit 143 + stderr 不断言 EOF 收尾文案 + 重开两文件均无未提交写）；连续 10 次运行全绿
- Preserve: 断言面不放宽不删除（143、两文件重开无写）；MS58 信号合同零回退（SIGTERM→143 / SIGINT→130 映射 `src/cli/mod.rs:92`、信号退出路径回滚联动）；同文件其余 7 例与共用夹具助手（`spawn_cli_stdin`/`wait_cli`/`wait_until_lock_held`/`wal_records`/`session_fixture`）零改动（`wait_cli` 60s deadline 兜底语义保留——信号路径断裂 → 超时 panic = 确定性 RED）；产品代码 `src/**` 零触碰
- Forbidden: sleep 加大窗口或任何时序掩盖（:572 既有 300ms sleep 保持原值或移除均可，但不得作为修复机制加大）；产品代码任何改动；修改同文件其他用例；放宽/删除断言；为判定新增脚本、封装命令或判定层（10 连跑直接逐次运行测试命令，输出即判定）
- First test: 该测试的不稳定性即 RED 现场——证据：基点 `8fc9fed` 3 次运行 2 失败 1 通过（004 Act Response「验证」段定向审计记录）+ 004 验证批当次失败 1 例；ISS49 登记在档。修复判据 = 连续 10 次 `cargo test -j 2 --test group_tx_session_test s7_sigterm -- --test-threads=1` 全绿（公共规则 › 验证「计划判定方式」条款——不稳定验证的固定重复次数判定）；**任何一次失败即 RED 回炉**（返回修复，不解释性通过）
- GREEN condition: 10 连跑全绿；且 `cargo test -j 2 --test group_tx_session_test --test cli_session_test -- --test-threads=1` 全绿（全文件 + CLI 会话面零回退）+ `cargo test -j 2 --lib -- -- --test-threads=1` 零回退（基线 557/0/1，004 Act Response 最终态在档，覆盖未变化沿用）
- Verification: 见下方 Verification 表
- Stop when: 修复后 10 连跑仍有失败（不稳定未消除——夹具方案不成立，返回 Plan 重新裁定；同一问题三次失败按公共规则 › 三次失败 停止）；Act 取得推翻 design D17 根因裁定的产品面实证（如信号注册缺失或安装窗口竞态的直接证据）需要产品改动（返回 Plan，不得自行改 `src/**`）；`wait_until_lock_held`/`wait_cli` 夹具助手自身成为失败源（需要修改共用夹具时返回 Plan 定边界——当前 Preserve 零改动）

**Invariants**

- MS58 Stable result 零回退：SIGTERM→143 / SIGINT→130（`src/cli/mod.rs:92` 128+signum 映射）；信号退出路径回滚联动参与文件；信号源先于打开注册（`src/cli/mod.rs:834-836`）。
- 产品代码零改动（D17 期望形态）：`src/**` 全部零触碰——含 `src/cli/**`；测试资产改动限于 `tests/group_tx_session_test.rs` 的 s7 SIGTERM 用例。
- 断言即合同：exit 143 与两文件重开无未提交写的断言不放宽、不删除、不解释性通过；10 连跑任何一次失败即 RED。
- 测试全程串行（构建 `-j 2`、`--test-threads=1`、批间串行）；不为判定新增脚本、封装命令、专用参数或判定层——10 连跑 = 同一测试命令直接逐次运行。

**Acceptance**

1. s7 确定性：修复后 `s7_sigterm_rolls_back_participants` 连续 10 次运行全绿（计划判定方式条款）；断言面与修复前逐字一致（143 + 两文件无写）。映射 R15、T15、S21。
2. 回归面（默认档）：`group_tx_session_test` 全文件（8 例）、`cli_session_test`（46，004 Act Response 在档计数）全绿；lib 批 557/0/1 零回退（004 最终态结论沿用，覆盖未变化）。映射 R15、`tasks.md` Iteration 005 Verification boundary。
3. 保持面：产品 `src/**` 零触碰（`git diff --stat` 无 src 行）；MS58 信号合同零回退（由 1/2 的 143 断言与 cli_session_test 面见证）。映射 design D17、Invariants。
4. 质量门：触及文件（本轮至多 `tests/group_tx_session_test.rs` 一个）clippy all-targets 退出码 0、fmt 0 差异、残留 grep（TODO/FIXME/unimplemented）无输出。映射 `tasks.md` Iteration 005 Verification boundary。

**Verification**

全部命令串行（`-- --test-threads=1`）；构建 `-j 2`。执行顺序：夹具修复（无先行测试可写——RED 现场即既有不稳定证据，见 First test）→ s7 10 连跑 → 全文件/CLI/lib 回归批 → 质量门 → 残留检查。

| 目的 | 命令 | 通过条件 |
|---|---|---|
| s7 稳定性判定（GREEN 判据） | `cargo test -j 2 --test group_tx_session_test s7_sigterm -- --test-threads=1` 连续运行 10 次 | 10/10 全绿；任何一次失败 = RED 回炉（失败首跑在验证记录注明，按不稳定验证判定方式条款处置） |
| 全文件 + CLI 会话批 | `cargo test -j 2 --test group_tx_session_test --test cli_session_test -- --test-threads=1` | 全 0 failed（group_tx_session 8 例含 s7；cli_session 46 例——MS58 会话/信号面零回退） |
| lib 零回退 | `cargo test -j 2 --lib -- -- --test-threads=1` | 557 passed / 0 failed / 1 ignored（004 Act Response 最终态基线沿用） |
| clippy 门 | `cargo clippy -j 2 --offline --locked --all-targets --message-format=short` | 退出码 0（触及文件 0 告警；`pipeline.rs` 基线与 `query.rs:3890` 既有告警结论沿 004 Act Response 注明来源） |
| fmt 门 | `rustfmt --check --edition 2021 --config skip_children=true tests/group_tx_session_test.rs` | 0 差异 |
| 零触碰核查 | `git status --short` + `git diff --stat`（Act 提交前的工作树改动） | 仅 `tests/group_tx_session_test.rs` 一个文件；`src/**` 无行 |
| 残留检查 | `grep -n 'TODO\|FIXME\|unimplemented' tests/group_tx_session_test.rs` | 无输出 |

验证分级确认（`tasks.md` Iteration 005 已登记边界执行，不改档）：纯测试夹具确定性修复、产品代码零改动，无格式/原语/公共面触碰——默认档不跑全量（ISS48 轮同型理由）；全量绿由 003 基线 2756/0/3 与 004 广批次在档结论承载。s7 的 10 连跑是计划写明的判定方式（不稳定类验证的固定重复次数判定），不属于「禁止重复运行已通过验证」的范畴；其余验证通过一次即为通过。

**Gate 2 Readiness**

PASS（2026-11-29）。计划审查逐项通过：无 TBD/TODO（根因裁定、修复形态、GREEN 判据 N=10、Preserve/Forbidden、触及面单文件全部钉死）；无未批准裁剪（R15 无 Missing/Simplified——`tasks.md` RTM 注记行）；tasks/design/proposal/Cycle 一致（T15 摘要 ↔ D17 ↔ R15/S21 ↔ 本 Task Definition 逐条对应；修复形态裁定与被替代方案全文在 D17，本 Cycle 不复制正文只引用结论与行号锚点）；Investigation Facts 来自 `e1663c0` 本日逐文件实读（12 组行号级锚点：夹具序列 :560-597、安装点 `src/cli/mod.rs:834-843`、三处 biased select `session.rs:312/369/430`、通知路径不对称 :42-49 vs :84-119、`wait_cli` deadline :138-173、EOF 文案 :602/:1444），失败现场与基点实验证据沿 004 Act Response 与 ISS49 登记（来源注明，覆盖未变化）；每任务含完整执行依据（RED 形态 = 既有不稳定证据，GREEN = 10 连跑，Stop when 覆盖裁定推翻与夹具助手波及两个分支）；调用者、影响范围与测试入口已定位（单用例单文件，回归批清单齐备）；无关范围未触碰（`src/**`、同文件其余 7 例、夹具助手全部列为 Preserve/Forbidden）；Iteration Plan 覆盖 T15 且 Map 已登记（平衡审计在 `tasks.md`：单一刺激面单一用例零产品代码，与 002 同型不拆）；新 Act 只读公共规则与本 Cycle 即可执行（修复点 :573-574、判据、命令、基线计数齐备，无需回读 Analysis 或前序 Cycle——D17 结论已内联必要部分）；非实质未知项（:572 sleep 保持或移除、stdin 句柄处置写法）留在 Risks 且不涉及接口或错误语义；验证直接证明目标行为——10 连跑逐次运行真实测试命令、回归批直跑、零触碰核查直读 diff，无身份证明机制与判定层；验证分级默认档已登记（不跑全量理由入档）；Persisted Evidence 省略（none——全部命令可低成本复现，四问无法回答 required 的项不存在）。批准来源：autopilot goal 注入（用户 goal「……后续在auto模式下发现的iss都直接登记后在当前存活change规划新iter进行解决，这是技能体系内允许的」+ M23 常设规则，构成 ISS49 增补 Iteration 创建与展开的显式授权，Gate 2 批准检查点视为已批准，检查标准不降低）。SKIPPED：仓库级 `cargo fmt --check` 与 deny clippy（基点既红——可归因质量门替代，授权来源同本 change 前六条 Gate 记录）。无 BLOCKED。

**Risks and Notes**

- 根因裁定的证据边界：候选 (a) 的排除基于「exit 0 只有在 handler 已安装时可达」的机制推理 + 基点复现，非信号级仪器观测——若 Act 在修复后 10 连跑仍见失败，优先怀疑方向是裁定不完整（Stop when 第一条），不是加大 sleep。
- :572 的 300ms sleep 非本轮修复机制：保持原值（最小 diff）或移除（`wait_until_lock_held` 已锚定）均为可接受形态——非实质选择留给 Act，禁止加大。
- stdin 句柄处置写法（保持绑定至函数尾 vs `wait_cli` 返回后 drop）非实质；钉死语义 = SIGTERM 到 `wait_cli` 返回期间子进程 stdin 写端保持打开。
- 修复后该用例对「EOF 与信号近同时到达」的真实世界场景不再覆盖（夹具只锚定信号路径）——EOF 路径由同文件 `s7_interactive_eof_rolls_back_participants`（:525-555）独立覆盖，合同面无缺口；两路径优先级合同（信号优先）本就属于 MS58 已验收语义，产品 select `biased` 信号分支在前在档。
- 10 连跑耗时估计：单跑 ≈ 数秒（夹具含 300ms sleep + 子进程启动），10 次在批内串行可承受。

## Act Response

- Status: reported

**实际改动**

- `tests/group_tx_session_test.rs::s7_sigterm_rolls_back_participants`（唯一触及文件，+2/-1，`src/**` 零改动——D17 期望形态达成）：删除 `kill(SIGTERM)` 后立即的 `drop(stdin)`（原 :574，根因位），stdin 写端保持绑定至函数作用域尾——SIGTERM 到 `wait_cli(child)` 返回（子进程已收尸）期间子进程 stdin 写端保持打开，SIGTERM 成为唯一退出刺激（Risks 钉死语义）；新增 2 行注释在原 drop 位钉死「stdin 保持打开」意图与竞态机制（ISS49），防回归。:572 的 300ms sleep 保持原值未动（Forbidden：未作为修复机制加大）。断言面逐字不变（143 + 两文件重开无未提交写）；夹具助手与其余 7 例零改动。

**与计划的偏差**

1. lib 批命令笔误修正（非实质，等价调整）：Verification 表命令 `cargo test -j 2 --lib -- -- --test-threads=1` 双 `--` 分隔符使 libtest 将第二个 `--` 当作过滤器——实际运行结果 0 passed / 558 filtered out / 0.00s（零测试执行，判定无法满足）。等价修正为单 `--` 形式 `cargo test -j 2 --lib -- --test-threads=1` 重跑，通过条件（557/0/1）当场满足。同一验证目标、同一判定基线，仅命令语法修正。
2. 无其他偏差。RED 现场按 First test 条款以现状确认代替重建：修复前首跑即失败（见验证记录），与在册不稳定证据一致。

**自检发现与遗留**

- 无 Critical / Important 问题。
- Minor（范围外既有状态，报 Plan Review 知悉，不在本 Cycle 处置）：clippy all-targets 对未触及测试文件报告既有告警——`tests/join_reorder_test.rs` 3 条（lifetime 可省略 / contains 效率 / useless format!）、`tests/caller_operation_test.rs` 2 条（:16 `Write`、:18 `Child` unused import）。本 Cycle diff 仅 +2/-1 单测试文件，不可能引入他文件 unused import——先于本 Cycle 存在（004 交付态即含 caller_operation_test.rs），属 Excluded scope（其他测试泛化排查）与 Surgical Changes 范围外。触及文件 `tests/group_tx_session_test.rs` 自身 clippy 0 告警。

**验证命令与实际结果**（全部串行：构建 `-j 2`、`--test-threads=1`）

1. 现状确认（修复前，RED 重建豁免——在册证据 ISS48/ISS49 + 基点 3 跑 2 败）：`cargo test -j 2 --test group_tx_session_test s7_sigterm -- --test-threads=1` → **FAILED**，`assertion left == right failed: left: Some(0) right: Some(143)`，stderr 含 `uncommitted transaction was rolled back at exit`——与 004 定向审计在档失败形态逐字一致（EOF 收尾路径胜出），失败可复现当场确认。
2. GREEN 判定（修复后，计划判定方式条款 N=10 逐次直跑）：

   | 轮次 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 |
   |---|---|---|---|---|---|---|---|---|---|---|
   | exit / result | 0 / 1 passed 0 failed | 0 / 1 passed | 0 / 1 passed | 0 / 1 passed | 0 / 1 passed | 0 / 1 passed | 0 / 1 passed | 0 / 1 passed | 0 / 1 passed | 0 / 1 passed |

   **10/10 全绿**（单次 0.45–0.47s），无一次失败，无首跑失败复核情形。
3. 全文件 + CLI 会话批：`cargo test -j 2 --test group_tx_session_test --test cli_session_test -- --test-threads=1` → group_tx_session **8 passed / 0 failed**（含 s7 两变体）、cli_session **46 passed / 0 failed**——MS58 会话/信号面零回退。
4. lib 零回退：修正命令（见偏差 1）→ **557 passed / 0 failed / 1 ignored**（20.89s）——004 Act Response 最终态基线逐字一致。
5. clippy 门：`cargo clippy -j 2 --offline --locked --all-targets --message-format=short` → 退出码 **0**；触及文件 grep 计数 **0** 告警；`pipeline.rs` 基线与 `query.rs:3890` 既有告警结论沿 004 Act Response 注明来源；范围外既有告警见自检 Minor。
6. fmt 门：`rustfmt --check --edition 2021 --config skip_children=true tests/group_tx_session_test.rs` → 退出码 0，**0 差异**。
7. 零触碰核查：`git status --short` → 仅 ` M tests/group_tx_session_test.rs`；`git diff --stat` → 1 file changed, +2/-1；`src/**` 无行。
8. 残留检查：`grep -n 'TODO\|FIXME\|unimplemented' tests/group_tx_session_test.rs` → 无输出（exit 1）。

**Acceptance 对照**

1. s7 确定性：10/10 连续全绿，断言面与修复前逐字一致——达成（R15 / T15 / S21）。
2. 回归面默认档：全文件 8/8 + CLI 46/46 + lib 557/0/1——零回退，达成。
3. 保持面：`src/**` 零触碰（diffstat 见证）；MS58 合同由 143 断言与 cli_session_test 面见证——达成（D17）。
4. 质量门：触及文件 clippy 0 告警 / fmt 0 差异 / 残留 grep 无输出——达成。

**Persisted Evidence**：省略（Plan 既定 `none`，全部命令可低成本复现）。

**Experience Candidates**：None。ISS49 已由 recorder 登记（`master` @ `7d5833b` 只读引用），本 Cycle 无新实质缺陷、无可登记的 Runbook 路径（一次性夹具修复 + 既有串行命令沿 Runbook/计划在册）。

**未解决问题**：无阻塞。范围外既有 clippy 告警见自检 Minor，留 Plan Review 处置判断。

## Plan Review

- Review Result: accepted

**Findings**

独立检查（本 Review 完整读取 `754b4bf..956e38f` diff 与 `956e38f` 当前代码；偏差分类并入下述各项）：

1. D17 形态符合（验证结论，非阻塞）：唯一代码改动为 `tests/group_tx_session_test.rs` 单 hunk（+2/−1）——基点 `drop(stdin);` 位于 `assert_eq!(rc, 0, "kill(SIGTERM) failed")` 之前，现删除该行，`stdin` 绑定存活至函数作用域尾，stdin 写端保持打开跨 `kill()` 与 `wait_cli(child)`（子进程收尸后句柄随作用域析构）；原 drop 位新增 2 行注释钉死「SIGTERM 是唯一退出刺激」意图防回归。D17 修复形态三要素（写端保持打开、信号唯一刺激、`wait_cli` 60s deadline 断裂 → 确定性 RED）逐一成立；`wait_cli` 与全部夹具助手不在任何 hunk 内。
2. 断言面与夹具面逐字不变（验证结论，非阻塞）：143 断言、两文件重开无未提交写断言、doc 注释、:571 `wait_until_lock_held`、:572 `sleep(300ms)` 与基点 `754b4bf` 逐字一致（Forbidden sleep 掩盖核查——值未变且非修复机制）；同文件 `s7_interactive_eof_rolls_back_participants` 自身的 `drop(stdin); // EOF` 保持原样（EOF 本是其退出刺激，无竞态）；其余 7 例零改动；`src/**` 零行——diff 恰 2 文件（本 Cycle 文件 + 测试文件），范围闭合。
3. GREEN 判定真实性抽查通过（非阻塞）：Act Response 的 10 连跑记录自洽——10 个独立运行结果逐次在列（exit 0 / 1 passed / 0 failed；`7 filtered out` 与全文件 8 例计数吻合），单次时长 0.45–0.47s 呈自然波动，无批量伪造迹象；本 Review 于 `956e38f` 同代码状态独立重跑同命令 2 次（见 Evidence）2/2 全绿，佐证当前确定性。
4. 偏差 1（lib 命令双 `--` 分隔符）归类 **Plan 遗漏**（非阻塞 Minor）：Verification 表原命令 `cargo test -j 2 --lib -- -- --test-threads=1` 系计划笔误——第二个 `--` 被 libtest 当作过滤器使判定空转（0 run / 558 filtered）；Act 等价修正为单 `--` 属同一验证目标、同一判定基线（557/0/1 当场满足）的语法修正，非实质。
5. 偏差 2（RED 以现状确认代替重建）合规：First test 条款明文「该测试的不稳定性即 RED 现场——证据在档」；Act 额外当场复现在册失败形态（Some(0) vs Some(143) + EOF 收尾文案），超出条款要求，如实记录。
6. Minor（范围外既有状态，记录不处置、不构成 Issue）：clippy all-targets 对 `tests/join_reorder_test.rs`（3 条）与 `tests/caller_operation_test.rs`（2 条 unused import）的既有告警——只读 git 证实两文件均不在本 diff（最后触碰分别 `1e802bd`、`e1663c0`，皆早于本 Cycle 基点 `754b4bf`），单文件 +2/−1 diff 不可能引入他文件告警；属本 Cycle Excluded scope 与 Surgical Changes 范围外；普通 lint 非实质缺陷（公共规则 › 记录边界——Minor finding 不创建 Issue）。

**Evidence**

- 独立复检（本 Review @ `956e38f`，当前代码状态）：`cargo test -j 2 --test group_tx_session_test s7_sigterm -- --test-threads=1` 串行 2 次 → 均 ok，1 passed / 0 failed / 7 filtered out，单次 0.47s。
- 沿用结论（Act Response 于同一代码状态真实运行，覆盖未变化）：s7 10 连跑 10/10 全绿（计划判定方式条款）；group_tx_session 8/8 + cli_session 46/46（MS58 会话/信号面零回退）；lib 修正命令 557/0/1（004 最终态基线逐字一致）；clippy all-targets exit 0、触及文件 0 告警；fmt 0 差异；残留 grep 无输出。
- Map 闭合（只读核查）：Iteration 000（终态 `000-initial/001-rework.md` accepted）、001/002/003/004（各自 `Review Result: accepted`）全部 accepted，本轮 005 为 Map 最后一轮；RTM 覆盖全部已定义 requirement——R1–R12、R14、R15（R13 在编号中不存在，proposal/design/tasks 三处皆无此号）；T1–T15 全部落地。

**Follow-up Decision**

接受（accepted）：Acceptance 四项全部满足——s7 确定性（10/10 沿用 + 2/2 独立复检，断言面逐字不变）；回归默认档（8/8 + 46/46 + 557/0/1 沿用）；保持面（`src/**` 零行 diff 直查见证、MS58 143 断言与 cli_session 面见证、`wait_cli` 零改动）；质量门（触及文件 clippy 0 / fmt 0 / 残留 0 沿用）。全部 finding 均为非阻塞 Minor，无 Acceptance Gap，无需当前 Cycle 修复，不创建 rework/replan。

**Next Cycle**

None

**Next Iteration**

None——Iteration 005 完成，change `ms60-cross-file-commit` 全部 Iteration（000–005）完成：Map 六轮全 accepted，T1–T15 全落地，RTM 全部已定义 requirement（R1–R12、R14、R15）闭环，具备收尾条件（收尾与全局产物同步属 docs-maintainer 职责，不在本 Review 范围）。
