# group_tx_session_test s7_sigterm 偶发走 stdin EOF 收尾路径——SIGTERM 与 EOF 两条退出路径竞态（根因待修复轮裁定）

- Status: closed
- Filed: 2026-11-29
- Source: MS60 Iteration 004 Cycle 000 Act Response（003/内建见证批唯一失败 + 定向审计与基点归因决定性实验；Experience Candidates 登记）
- Environment: Linux x64（WSL2），Rust / cargo；发现现场 change 分支 `changes/ms60-cross-file-commit` @ `e1663c0`，复现基点 `8fc9fed`（产品码与 003 accepted 基线一致）；复现命令 `cargo test -j 2 --test group_tx_session_test -- --test-threads=1`

## 缺陷描述

`tests/group_tx_session_test.rs::s7_sigterm_rolls_back_participants`（:560，Iteration 003 T9 引入该测试文件时的 S7 用例——CLI 三退出路径联动的信号面见证，信号夹具沿 `tests/cli_session_test.rs` :760-830 先例）对 SIGTERM 退出路径的断言非确定性失败。

- 预期：子进程收到 SIGTERM 后走信号路径退出，退出码 143（:577-583 断言 `Some(143)`），参与文件事务经信号路径回滚。
- 实际：偶发子进程经 stdin EOF 收尾路径 exit 0，stderr 含 `uncommitted transaction was rolled back at exit`——EOF 路径的回滚本身仍执行，失败差异在退出码与路径见证。
- 竞态窗口（测试侧现场）：:573 `libc::kill(SIGTERM)` 与 :574 `drop(stdin)` 背靠背执行——信号送达与 EOF 到达子进程近同时，两条退出路径的胜出顺序随环境负载漂移。

根因：Unconfirmed——Act 假设（Inferred）为信号与 EOF 结束竞态，候选根因二者其一，待修复轮 Plan 调查裁定：

1. 测试夹具信号同步缺口：kill 后立即 `drop(stdin)`，子进程在处理信号前观察到 EOF 并走收尾路径；修复方向为 kill 后延迟 drop stdin 或按信号确认同步。
2. 产品信号接线竞态：SIGTERM 处理器存在安装窗口，窗口内信号丢失，回滚靠 exit 时 EOF 兜底完成。

非偶发环境噪音的决定性归因：stash 本 Cycle 全部改动后在基点 `8fc9fed` 连续 3 次运行同一测试，2 失败 1 通过（高复发率、非确定性）；本 Cycle 对 `src/cli/**`、`src/network/**` 与信号面的产品 diff 为空——缺陷非 Iteration 004 引入。所在 003/内建见证批（13 目标）合计 199 通过 / 1 失败，唯一失败即本例，同文件其余 7 例当次全绿。

定性：测试稳定性缺陷或产品信号接线竞态，二者其一——实质性在于它确定性破坏全量验证的「各批 failed 0」判据，且按公共规则›验证「禁止重试直至通过」不得靠重跑掩盖，超出「普通测试失败」偶发范畴；具体根因归类（测试面或产品面）留待修复轮调查。

## 影响

当前：MS60 Iteration 004 验证合计 978 passed / 1 failed / 1 ignored，唯一失败即本例——「各批 failed 0」判据被偶发失败破坏，全量档验证的通过判定被阻塞（不得重跑掩盖）。
不影响：Iteration 004 任何 Acceptance 面（Act Response 定性——该测试属 003 交付见证面）；观察到的失败形态中 EOF 路径回滚仍执行，未爆发用户可见数据或功能故障。

## 事件记录

None——MS60 Iteration 004 回归批验证期间发现，未在发布面爆发。

2026-11-29 修复收尾：change `ms60-cross-file-commit` Iteration 005 T15 交付修复——按夹具信号同步缺口处置：stdin 写端保持打开跨 kill/wait_cli（`tests/group_tx_session_test.rs::s7_sigterm_rolls_back_participants` 夹具），SIGTERM 成为子进程唯一退出刺激，产品代码零改动；GREEN 判据连续 10 次运行全绿逐次在档，Plan Review 独立重跑 2/2 佐证。

## 处置

scheduled → ms60-cross-file-commit：并入当前存活 change 增补 Iteration 承载修复。修复 = 消除竞态：或修产品信号接线的安装窗口、或修测试夹具的信号同步点，以修复轮 Plan 调查对根因的裁定为准（本条两项根因假设均 unconfirmed）。

登记依据：用户 2026-11-29 goal 常设规则（「后续在 auto 模式下发现的 iss 都直接登记后在当前存活 change 规划新 iter 进行解决」）+ M23（goal 派发实施期间发现的实质缺陷候选由 experience-recorder 直接登记）。2026-11-29 由 autopilot 派发 experience-recorder 登记为 ISS49。

2026-11-29 关闭（用户 goal 指令，autopilot 派发 experience-recorder 执行）：修复由 change `ms60-cross-file-commit` 交付并收尾——Iteration 005 Review Result accepted（`792719f`，独立读核全量 diff 恰 2 文件、10 连跑记录自洽并独立重跑 2/2），MS60 Status: completed（2026-11-29），change 已归档，全文在合并提交 `7dbb444` 第二父血统（`7dbb444^2^` = `7027bb4`）。处置指针：fixed → ms60-cross-file-commit。

## 证据

- Act Response：change 分支 `changes/ms60-cross-file-commit` @ `e1663c0` `iterations/004-caller-operations/000-initial.md`——验证表 003/内建见证批行（`group_tx_session_test` 7/8）、定向审计段（基点 `8fc9fed` 3 次运行 2 失败 1 通过、`src/cli/**`/`src/network/**`/信号面 diff 空、「禁止重试直至通过」未再重跑）、Experience Candidates 段（信号竞态候选）。
- 测试现场：`tests/group_tx_session_test.rs:560-583`（kill :573、`drop(stdin)` :574、退出码断言 :577-583；文件头注释 :4 列明 EOF、SIGTERM 双退出路径）；夹具 `spawn_cli_stdin` :124（piped stdin）。
- 测试文件引入来源：同 change `iterations/003-multi-file-tx/000-initial.md` T9（`tests/group_tx_session_test.rs` 新集成测试文件——S1/S6/S7/S9/R12，S7 即三退出路径联动）。
