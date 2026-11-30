# auto-commit 路由 DML 写附加目标不取目标库写闸门——语句叶闸门点只取主库闸门，单写者不变量在附加库 auto-commit 路由路径缺失（仅 lib 跨主句柄共享附加 Arc 构造可达）

- Status: closed
- Filed: 2026-11-30
- Source: plan 于 MS62 change Iteration 005 增补展开时发现（2026-11-30，提交 `33efff9`：design D13「报告不并入（D13 边界）」段 + `iterations/005-iss58-call-participant-write-gate/000-initial.md` Risks 段；plan 按规则只报告不登记，本条登记按用户 goal 指令授权，M23 常设规则）；缺陷形态归属本 change Iteration 001 引入形态（附加库参与事务面）、002 守卫未覆盖该路径（参与库闸门点只落显式事务叶）
- Environment: Linux x86_64（WSL2）。证据代码 revision：MS62 change 分支 `changes/ms62-quiesced-backup-and-single-writer-guard` 提交 `33efff9`（本文登记时读码复核所在 worktree HEAD；单写者合同自 Iteration 002 落地，002 的参与库闸门获取点只在显式事务叶）

## 缺陷描述

预期（MS62 Iteration 002 落地的单写者合同）：库级写闸门互斥一切写形状——同一附加库文件上同时只允许一个写者；显式事务内路由语句对附加库写入已在参与库自身闸门上预算等待取得并登记（键 = 参与事务 id，持至事务终结），auto-commit 路由 DML 写同一附加目标应同型受该文件闸门约束。

实际：写闸门获取点全仓仅三处（登记时 `git grep` 穷举 `33efff9:src/` 核实，`database.rs` 原语定义除外）——语句叶 `execute_stage_routed_gated`（`src/pipeline.rs:480`）闸门点 `:505` 只取**主库**闸门；显式事务叶 `execute_stage_in_tx_routed_gated`（`:1494`）主库 `:1519-1520` + 附加写目标参与库 `:1546-1548`。auto-commit 路由 DML 的附加目标处理在其 DML 臂（`:746` 起）经 `routed_db` 取 `target_db`，执行 `reclaim_abandoned_implicit_transactions`（`:754`）+ `transaction_manager.begin`（`:763`）+ `implicit_tx_guard`（`:769`，参与事务记账守卫）开隐式参与事务后写附加库，全程无 `target_db.acquire_write_gate`——附加目标库的写闸门在 auto-commit 路由路径不获取，该路径写入与其他主句柄对同一附加文件的写入（含持参与库闸门的显式事务路由写者）之间无互斥。

可达条件（如实）：仅 lib 侧跨主句柄共享同一附加 `Arc<Database>` 的构造可达——`AttachRoute` 为公开 API（`pipeline.rs:64`，`dbs_snapshot()` 可把附加库克隆进任意主句柄的路由面），两个主句柄各自的语句只经各自主库闸门串行，互不经过对方闸门；同句柄内全部语句（含本路径）经同一把主库闸门串行，句柄内无并发窗口；CLI/serve 单句柄单进程，不可达。

复现：未执行。构造需 lib 跨句柄共享附加 Arc，代码路径论证已构成证据（闸门调用点全仓穷举 + 路径走读）；本条登记时读码复核成立（见证据节），未另行构造运行复现。

根因 Confirmed（design D13 判定 + 本条登记时于 worktree `33efff9` 独立读码一致）：002 单写者守卫（T9）的参与库闸门获取点只落在显式事务叶（`:1546-1548`）；auto-commit 语句叶的附加库参与事务机制为本 change Iteration 001 backup 窗口面引入形态，002 守卫映射未覆盖该路径——语句叶闸门点 `:505` 只取主库闸门，DML 臂附加目标处理未增参与库闸门。与 ISS58 同族同机制（单写者不变量在附加库路径的覆盖缺口）但入口不同（auto-commit 路由 DML vs CALL `write_row`），design D13 按「报告不并入」边界只报告；不并入 ISS58 条目（入口不同的两个登记面，ISS58 已有独立处置线由 005 修复中），新开条目互相关联。

## 影响

当前：None——未爆发故障，缺陷由 005 增补展开调查中发现。潜在（Inferred）：两个 lib 主句柄共享同一附加库时，各自 auto-commit 路由 DML 写该库无互斥，可产生与 002 前守卫观测同型的并发写危害（丢失更新/脏读——T8 前守卫观测实测为主库同形双写者脏读累积终值 20 vs 预期 10，附加文件同形未实测）；该路径写入与持参与库闸门的显式事务路由写者之间亦无互斥（一方取闸门一方不取，互斥失效）；单写者不变量在附加库 auto-commit 路由路径不成立。CLI/serve 现场不可达（单句柄单进程）。

## 事件记录

None。缺陷未爆发到运行故障——由 plan 于 Iteration 005 增补展开（2026-11-30，提交 `33efff9`）调查中发现，design D13 与 005 Risks 按规则只报告不登记；登记时读码复核定位成立。

## 处置

scheduled → 活跃 change ms62-quiesced-backup-and-single-writer-guard 增补 Iteration 解决（用户 goal 指令「遗留的几个问题全部在这轮工作进行解决」+ M23 常设规则；2026-11-30）。与 ISS58（同 change Iteration 005 修复中）同族不同入口，修复口径由增补 Iteration 的 plan 调查裁定（同型参照：参与库闸门获取点延伸覆盖 auto-commit 路由附加目标路径）。关闭由 recorder 按用户指令执行。

fixed → ms62-quiesced-backup-and-single-writer-guard 增补 Iteration 006 交付（2026-11-30，提交 `6f45e20` T14：auto-commit 路由 DML 附加目标写闸门——design D14 语句级共享持有类别，附加目标臂持目标库闸门；006 轮 Review Result accepted `21024fa`，change 终审 Review Result accepted `b5ccbec`；单写者守卫测试族扩展 `auto_commit_routed_dml_excluded_while_participant_gate_held`、`auto_commit_routed_dml_excluded_while_call_participant_gate_held`、`auto_commit_routed_dml_release_leaves_no_residual_gate`，交付 diff 3 文件 +405）。change 已收尾归档，全文在 git 历史（merge `c728302` 谱系）。Status: open → closed（2026-11-30，用户 goal 指令授权关闭，登记与修复授权同源——中途 ISS 规则 goal 指令 + M23）。关联条目 ISS58 同日关闭。

## 证据

- design D13「报告不并入（D13 边界）」段：MS62 change worktree `.agents/changes/ms62-quiesced-backup-and-single-writer-guard/design.md`（提交 `33efff9`，2026-11-30）。
- Iteration 005 Cycle Risks 段：同 worktree `iterations/005-iss58-call-participant-write-gate/000-initial.md`「Risks and Notes」首条（「同族第三面，只报告不并入」）。
- 读码复核：本条登记时于 worktree `33efff9` 独立核对 `src/pipeline.rs`——`git grep` 全仓 `acquire_write_gate`/`register_tx_write_gate` 调用点（src/，除 `database.rs` 原语定义）仅 `:505`/`:1519-1520`/`:1546-1548` 三处；语句叶闸门点在 `write_plan_kind(&plan).is_some()` 条件下只取主库闸门；DML 臂 `:746` `routed_db` → `:754` `reclaim_abandoned_implicit_transactions` → `:763` `begin` → `:769` `implicit_tx_guard`，无闸门；`AttachRoute`（`:64`）公开结构与 `dbs_snapshot()` 构成跨句柄共享面——与 design D13 / 005 Risks 定位逐点一致。
- 复现未执行：构造需 lib 跨句柄共享附加 Arc；依据为代码路径论证（穷举 + 走读），无运行复现输出。
- 关联条目：ISS58（`.agents/issues/ISS58-call-write-row-missing-participant-write-gate.md`，Status: closed）——同族同机制、入口不同，互相关联。
