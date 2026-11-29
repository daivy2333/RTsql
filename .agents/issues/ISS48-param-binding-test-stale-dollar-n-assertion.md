# param_binding_test t5 的 $1 拒绝断言过期——未随 MS59 交付的 $N 接受行为同步，全量套件自 MS59 合并起必红

- Status: closed
- Filed: 2026-11-29
- Source: MS60 Iteration 001 Cycle 000 Act Response（全量分批 B9 首次暴露 + `git stash -u` 基点归因；Experience Candidates 登记）
- Environment: 主仓库 master @ b7636ba（Rust / cargo test；缺陷自 MS59 合并 `499b293` 起在主分支可见）

## 缺陷描述

`tests/param_binding_test.rs::t5_numbered_placeholder_form_is_rejected_by_name`（:118–132）同时断言 `?1` 与 `$1` 被 `assign_placeholder_indices`（`src/parser/placeholder.rs`）点名拒绝（用例注释「`?N` / `$N` 点名拒绝——只支持一套位置式方言」）。`?1` 半段（:120–124）仍成立；`$1` 半段（:127–131）的 `expect_err`（:128）实际收到 `Ok(1)`。

根因（Confirmed）：`$N` 显式索引形态在 MS59（change `ms59-network-service-session` Iteration 000 T1，design D3，依据 proposal A7b——PG 协议参数引用语法）被有意改为接受并改写 `__param_{N-1}`；模块内单元用例同步更新（`src/parser/placeholder.rs:877` `dollar_n_rewrites_to_explicit_index` 断言「$1 must be accepted」），但锚定旧拒绝面的这个集成测试未同步——过期断言。MS59 design D3 的调查事实曾记「现有测试没有锚定 `$N` 拒绝文案的断言」，该调查覆盖模块测试、漏掉了此集成测试，正是同步缺口所在。

- 预期：测试断言与 MS59 交付的意图行为一致——`?1` 点名拒绝保留，`$1` 断言接受与显式索引行为。
- 实际：`$1` 半段断言旧拒绝行为，确定性失败（B9 退出 101，单例复核仍失败）。
- 位置：`tests/param_binding_test.rs:127–131`（失败点 :128 `expect_err("must reject $1")`）。

定性：测试策略级实质缺陷，非产品行为缺陷——产品行为（`$N` 接受）是 MS59 交付的意图行为。实质性在于两点：变更后断言未同步的系统性缺口（MS59 同步了模块单元用例、漏掉锚定旧拒绝面的集成测试），以及 MS59 收尾验证分批（lib 与 bins、network、serve 真实 TCP、cli_test 分派面）与 MS60 前序批次均未覆盖 `param_binding_test.rs` 所在批，全量套件自 MS59 合并起必红、阻塞一切全量档验证——超出「普通测试失败」的偶发范畴。

## 影响

当前：`tests/param_binding_test.rs` 确定性失败，全量套件自 MS59 合并起必红；全量分批的 `param_binding_test` 所在批（MS60 B9）无法达到「failed 0」字面通过条件，一切全量档验证被阻塞。
潜在：过期的点名拒绝断言与 MS59 交付意图相悖，后续以该测试为参考的占位符方言面判断会被误导。

## 事件记录

None——MS60 Iteration 001 全量分批（B9）首次执行到该批暴露，未在发布面爆发。

2026-11-29 修复收尾：change `ms60-cross-file-commit` Iteration 002 T14 交付修复——断言同步为 MS59 D3 意图语义（`$1` 接受并改写显式索引 `__param_0`，`?1` 拒绝断言保留）；验证入口 `cargo test -j 2 --test param_binding_test -- --test-threads=1` 28 例全绿，`param_binding_test` 所在全量分批批随之恢复可达 failed 0，由 Iteration 003 全量分批首个全量全绿基线 2756/0/3 见证。

## 处置

scheduled → ms60-cross-file-commit：并入当前存活 change 增补 Iteration 承载修复（用户 2026-11-29 goal 常设规则 + M23）。修复 = 同步过期断言为 MS59 交付的意图行为：`?1` 拒绝断言保留、`$1` 改为接受与索引断言；具体形态由该 Iteration 的 Plan 定。

2026-11-29 关闭（用户 goal 指令，autopilot 派发 experience-recorder 执行）：修复由 change `ms60-cross-file-commit` 交付并收尾——Iteration 002 Review Result accepted（`71f366d`，独立检查确认 `$1` 半段新断言与 MS59 D3 意图一致、产品代码零改动不变量成立），MS60 Status: completed（2026-11-29），change 已归档，全文在合并提交 `7dbb444` 第二父血统（`7dbb444^2^` = `7027bb4`）。处置指针：fixed → ms60-cross-file-commit。

## 证据

- ms60 change 分支 `changes/ms60-cross-file-commit` @ `3ee8702` Act Response `iterations/001-wal-foundation/000-initial.md` 验证表 B9 行（:283）：退出 101、27 passed / 1 failed、单例复核确定性、`git stash -u` 后基点 `3a484f4` 同文案复现（先于本 Cycle，与本轮改动零文件/语义交集）；Experience Candidates 登记（:291）、本 Cycle 不修复不登记的裁定（:295）。
- 测试现场：master @ b7636ba `tests/param_binding_test.rs:118–132`（`?1` 半段 :120–124、`$1` 失败点 :128）。
- 产品意图行为：MS59 归档 design.md D3（全文在合并提交 `499b293` 第二父血统：`git show 499b293^2^:.agents/changes/ms59-network-service-session/design.md`）；`src/parser/placeholder.rs` 模块单元用例 :877 `dollar_n_rewrites_to_explicit_index`。
- MS59 收尾验证边界：`.agents/docs/milestones/MS59-network-service-session.md` Status（受影响回归分批、不跑全量）。
