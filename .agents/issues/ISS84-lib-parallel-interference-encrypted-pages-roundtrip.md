# `cargo test --lib` 默认并行执行下 `contiguous_flush_encrypted_pages_roundtrip` 可复现失败——并行执行互相干扰面（非产品缺陷），项目按 M19 串行纪律规避

- Status: closed
- Filed: 2026-12-08
- Source: MS67 change `2026-12-08-recursive-query-match` Iteration 001 / Cycle 000 Act Response（Status: reported，提交 `ea0c942`）「Experience Candidates」登记的 Issue 候选（候选原文注明「当前 change 范围外、有证据」，定性并行互扰非产品缺陷，「登记与否交 Recorder/用户裁定」）。登记依据：用户 goal 指令（2026-12-08，「继续规划实施 MS67，要求遵守各种规范」）按公共规则 › 路由 的 autopilot 例外构成 MS67 范围内阶段推进的显式授权，Act Response 报告的 Issue 候选按调度路由登记属 goal 完成的标准环节。
- Environment: Linux x86_64（WSL2）。证据 revision：change 分支 `changes/2026-12-08-recursive-query-match` @ `ea0c942` 的运行现场（2026-12-08 采集；属历史现场，不作为当前项目描述）；该用例所在 `src/storage/file_storage.rs` 不在 MS67 改动面全集内（Act Response Investigation Facts「改动面全集」）。登记时主仓库 master HEAD `5ae0757`（工作区干净）。本条核心变量是执行方式：`cargo test --lib` 默认并行度 vs `-- --test-threads=1`；采集记录未含 cargo/rustc 版本与实际并行线程数。

## 缺陷描述

预期：`storage::file_storage::tests::contiguous_flush_encrypted_pages_roundtrip`（加密页连续 flush roundtrip 单元测试）在任何执行方式下都应通过；按项目规范 M19，测试不依赖并行度、单用例自带独立现场，且所有测试调用本就 SHALL NOT 用默认并行度执行（`.agents/memory/project-model/M19-batched-full-regression.md`）。

实际：`cargo test --lib` 默认并行执行下该用例可复现失败——两次全量并行跑均 FAIL；同一用例单测隔离三次与 `-- --test-threads=1` 串行全量（621 passed / 0 failed / 1 ignored）均 GREEN。Act 据此定性为并行执行互相干扰、非产品缺陷。位置：`src/storage/file_storage.rs:2133`（行号按 `ea0c942` 现场）。

根因：Unconfirmed——并行下互扰的具体机制（争用的是共享现场、环境还是其他资源）证据未定位；Act 仅记录「并行执行下加密页 roundtrip 测试存在互相干扰面」，未做机制级确认。定性「非产品缺陷」的依据是隔离与串行全量均 GREEN，产品行为面未观察到缺陷。

## 影响

当前：None——项目全部测试按 M19 与公共规则 › 验证 的串行纪律执行（`--test-threads=1`），并行失败面在项目纪律下不会被触发；MS67 change 全部验证串行执行且 GREEN，未受影响。无用户、数据或服务影响。

潜在（Inferred）：任何不遵守 M19 串行纪律的执行方式（IDE 默认测试入口、外部工具默认并行度、直接 `cargo test --lib`）会得到该用例的假失败信号，引发不必要的定向排查；同时表明该用例在并行执行下存在未定位的共享干扰面，其现场形态与 M19「单用例自带独立现场、不依赖并行度」约束的差距未评估。

## 事件记录

- 2026-12-08，MS67 change `2026-12-08-recursive-query-match` Iteration 001 / Cycle 000（分支 @ `ea0c942`）验证期间：`cargo test --lib` 默认并行全量首跑 FAIL 于 `contiguous_flush_encrypted_pages_roundtrip`，第二次全量并行跑复现 FAIL（两次样本均 FAIL）。
- 定向排查（按公共规则 › 验证 异常定向审计路径）：单测隔离三次均 GREEN；`cargo test --lib -- --test-threads=1` 串行全量 GREEN（621 passed / 0 failed / 1 ignored）。定性：并行执行互相干扰、非产品缺陷，M19 串行纪律适用。
- 处置当时：未改测试或产品代码；MS67 验证记录以串行全量 GREEN 为准，不阻塞 change。候选交 Recorder/用户裁定，本条即该裁定的落点。
- 检测：cargo 原生输出点名该用例 FAIL。
- 恢复：以 `-- --test-threads=1` 串行复跑通过——这也是 M19 规定的唯一合法执行方式。

## 处置

2026-12-08 fixed → 轻量修复（master `66d47d8`，仅 `src/storage/file_storage.rs` 测试模块，+60/−7）：根因由 Unconfirmed 落定为 Confirmed——进程级测试计数器 `PAGE_WRITE_COUNT` 是全测试二进制共享的 static 且只计单页写（`write_page_blocking` 路径），`cargo test --lib` 默认并行下同文件其他用例的单页写落入本用例 reset 与读取之间的窗口即膨胀计数致假失败，与登记时两次并行 FAIL、隔离与串行均 GREEN 的证据形态一致，「非产品缺陷」定性成立；修复为本用例改用测试专用包装存储 `RunCountingStorage`（`src/storage/file_storage.rs:2135`）在实例内计数，断言收紧为 `write_page_run_calls == 1` 且 `write_page_calls == 0`（`contiguous_flush_encrypted_pages_roundtrip`，`src/storage/file_storage.rs:2178`），单用例自带独立现场、不依赖并行度，产品代码未动。验证结论（修复提交内实跑在案）：改前默认并行 RED（618 passed / 1 failed）→ 改后默认并行与串行全量均 619 passed / 0 failed / 1 ignored，目标用例隔离 GREEN。登记时三项未确认项随之落定：互扰机制已定位（进程级计数器窗口竞争）；「现场形态是否满足 M19『单用例自带独立现场』」已随迁移满足；默认并行度失败概率维持未量化（性质已明确为窗口竞争条件）。未解决（后续候选，不阻塞本条关闭）：同文件内其余依赖进程级计数器的用例未迁移（ISS84 两次并行全量未观察到其失败，暴露概率低，可按同模式后续轻量迁移）；`record_page_submit`/`PAGE_SYNC_COUNT` 与 io_uring 族计数器暴露面未评估。本项关闭按用户 goal 授权（2026-12-08「把实施过程中发现的iss纳入规划解决」，ISS84 已按轻量路径修复完成、按调度路由「Issue 已修复待关（轻量修复完成）」执行关闭）落笔，替代下方「修复归属：待裁定」。

- 当前规避（证据支持）：按 M19 串行纪律规避——M19 明文 SHALL NOT 用默认并行度跑任何测试调用（含单元测试与定向运行），公共规则 › 验证 同样要求所有测试串行执行；遵守纪律时该失败面不可触发。
- 对当前 change 的影响：无——MS67 Iteration 001 全部验证按 `--test-threads=1` 串行执行，GREEN 结论（含串行 lib 全量 621/0/1）不受两次并行 FAIL 影响；Act 已定性非产品缺陷，不阻塞 change。
- 修复归属：待裁定（用户决定是否为该用例定位互扰机制、补隔离现场，或仅维持 M19 串行纪律不再行动）。未并入任何 MSxx 或 change。

编号说明：顺延编号 ISS84（登记时 `.agents/issues/` 现存 ISS69、ISS70、ISS82、ISS83，git 历史最大编号 ISS83；已归档编号不复用）。

## 证据

- Act Response（来源全文）：`/home/daivy/projects/RTsql-changes/2026-12-08-recursive-query-match/.agents/changes/2026-12-08-recursive-query-match/iterations/001-recursive-query/000-initial.md`（分支 `changes/2026-12-08-recursive-query-match` @ `ea0c942`，Status: reported，2026-12-08）——「验证命令与实际结果」节 GREEN 末行注记（首次全量并行跑 `contiguous_flush_encrypted_pages_roundtrip` FAIL，经隔离三次与串行全量复跑均 GREEN）与「Experience Candidates」节（候选原文：两次全量并行跑均 FAIL，单测隔离三次与串行全量均 GREEN，定性并行互扰非产品缺陷，M19 串行纪律适用）。
- 串行全量 GREEN 在案：同 Act Response「验证命令与实际结果」：`cargo test --lib -- --test-threads=1` → 621 passed / 0 failed / 1 ignored。
- 缺陷位置在案：`src/storage/file_storage.rs:2133`（`contiguous_flush_encrypted_pages_roundtrip`，`ea0c942` 实读；MS67 改动面全集不含该文件）。
- 规避依据：`.agents/memory/project-model/M19-batched-full-regression.md`（「SHALL NOT 用默认并行度跑任何测试调用（含单元测试与定向运行）」「新增测试 SHALL 保持『单用例自带独立 TempDir 现场』形态」）；`.agents/runbooks/m19-batched-full-regression.md`（批内 `--test-threads=1` 执行配方）。
- 查重：`grep -rln -i 'contiguous_flush|并行.*干扰|互相干扰' .agents/issues/` 无命中，本方向未登记过；登记时目录最大编号 ISS83。
- 未确认项：互扰机制（并行下争用的具体共享现场/环境/资源）未定位；该用例现场形态是否满足 M19「单用例自带独立现场」约束未评估；默认并行度下的失败概率未量化（现有样本为两次全量并行跑均 FAIL）。
