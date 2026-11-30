# CALL 处理器经 `OperationContext::write_row` 写附加库不取参与库写闸门——CALL 写入与路由语句写入在附加文件上无互斥，单写者不变量在附加库参与事务路径缺失

- Status: closed
- Filed: 2026-11-30
- Source: act 于 MS62 change 002 Cycle 执行中发现（2026-11-30，提交 `1967454` 的 Act Response「Experience Candidates › Issue 候选」段；act 按规则只报告不登记，本条登记按用户 goal 指令授权，M23 常设规则）；缺陷形态归属本 change Iteration 001 的 backup 窗口面引入（002 单写者守卫只覆盖路由语句写路径、未触碰 `write_row`）
- Environment: Linux x86_64（WSL2）。证据代码 revision：MS62 change 分支 `changes/ms62-quiesced-backup-and-single-writer-guard` 提交 `1967454`（本文登记时读码复核所在 worktree HEAD；缺陷形态自 Iteration 001 已存在）

## 缺陷描述

预期（MS62 Iteration 002 落地的单写者合同）：库级写闸门互斥一切写形状——同一文件上同时只允许一个写者；经路由语句的附加库写入已在参与库自身闸门上预算等待取得并登记（键 = 参与事务 id，持至事务终结），CALL 操作处理器对同一附加文件的写入应同型受闸门约束。

实际：`OperationContext::write_row`（`src/pipeline.rs:2885` 起，CALL 操作处理器的引擎逐行写路径）为 CALL 开启附加库参与事务（`open_or_reuse_participant`）并推入参与事务记账守卫（`arm_participant_guard` → `implicit_tx_guard`，`pipeline.rs:2876`），但函数全程无参与库 `write_gate` 获取点——CALL 对附加文件的写入与显式事务路由语句对同一文件的写入之间无互斥，单写者合同在参与库文件上有缺口。

复现：未执行。依据为代码路径分析——CALL 附加库写互斥的端到端构造复杂，act 判定代码位置与本 Cycle README 收窄处置（F2）已构成证据；本条登记时读码复核成立（见证据节），未另行构造运行复现。

根因 Confirmed（act 诊断 + 本条登记时于 worktree `1967454` 独立读码一致）：002 单写者守卫（T9）只在两叶子入口挂闸门——语句叶 `execute_stage_routed_gated`（`pipeline.rs:504-505`）、显式事务叶 `execute_stage_in_tx_routed_gated`（主库 `:1519-1520` + 附加写目标参与库 `:1546-1548`）；CALL 处理器经 `OperationContext` 走 `write_row`，不经过这两叶。该路径的附加库参与事务机制为 Iteration 001 backup 窗口面已有形态，002 的守卫映射未覆盖它（002 未触碰 `write_row`）；`write_row` 内 `arm_participant_guard` 推入的是参与事务记账守卫（`implicit_tx_guard`）而非写闸门，参与库闸门不取。001 Review「无重入面」仅指不重入主库闸门，未覆盖参与库闸门缺取。act 判定修复需在 `write_row` 增加参与库闸门机制点、属新机制点，超出其 Cycle 目标面，按规则只报告不修复。

## 影响

当前：None——未爆发故障，缺陷由 002 执行中的代码路径审查发现。潜在：同一附加库文件上，CALL 操作处理器写入与显式事务路由语句写入并发时无互斥，可再现 002 前守卫观测确认的丢失更新/脏读形态（Inferred——T8 前守卫观测实测的是主库同形双写者脏读累积终值 20 vs 预期 10，附加文件同形未实测）；单写者不变量在附加库参与事务路径不成立。

## 事件记录

None。缺陷未爆发到运行故障——由 002 Cycle 执行中（2026-11-30，提交 `1967454` Act Response）的代码路径审查发现，act 按范围外实质缺陷规则只报告不修复；登记时读码复核定位成立。

## 处置

scheduled → 活跃 change ms62-quiesced-backup-and-single-writer-guard 增补 Iteration 解决（用户 goal 指令「遗留的几个问题全部在这轮工作进行解决」+ M23 常设规则；2026-11-30）。修复口径（act 判定）：在 `write_row` 为附加库参与事务增加参与库写闸门机制点，与路由路径同型——预算等待取得、登记持至事务终结、组路径释放遍历覆盖；路由语句写路径既有闸门行为不变。关闭由 recorder 按用户指令执行。

fixed → ms62-quiesced-backup-and-single-writer-guard 增补 Iteration 005 交付（2026-11-30，提交 `306c70f` T13：`OperationContext::write_row` 参与库写闸门——预算等待取得、登记持至事务终结，CALL 放弃自愈触发点补全；005 轮 Review Result accepted `07afd10`；单写者守卫测试族扩展 `call_attached_write_excludes_routed_in_tx_writer`、`abandoned_call_participant_gate_self_heals_on_next_call` 等，受影响批 5 目标 44/0 + lib 566/0/1）。change 已收尾归档，全文在 git 历史（merge `c728302` 谱系）。Status: open → closed（2026-11-30，用户 goal 指令授权关闭，登记与修复授权同源——中途 ISS 规则 goal 指令 + M23）。

## 证据

- Act Response（Experience Candidates › Issue 候选）：MS62 change worktree `.agents/changes/ms62-quiesced-backup-and-single-writer-guard/iterations/002-single-writer-guard/000-initial.md`，分支提交 `1967454`（2026-11-30）。
- 读码复核：本条登记时于 worktree `1967454` 独立读 `src/pipeline.rs`——`OperationContext::write_row` 定义体（`:2885` 起，签名 `:2886`）全程无 `acquire_write_gate` 调用、`arm_participant_guard` 推入 `implicit_tx_guard`（`:2876`）；对照路由路径闸门获取点语句叶 `:504-505`、显式事务叶 `:1519-1520`、附加写目标参与库 `:1546-1548`——与 act 定位逐点一致。
- 复现未执行：依据为代码路径分析（act 判定 + 登记复核），无运行复现输出。
- 关联条目：无同类已登记 Issue（`ls .agents/issues/` ISS44–ISS57 核对，附加库参与事务闸门面首条）。
