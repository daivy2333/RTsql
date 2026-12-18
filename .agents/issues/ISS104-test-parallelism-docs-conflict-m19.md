# M19 测试并行度规则与 runbook、诊断测试注释、README 的命令说明冲突

- Status: open
- Filed: 2026-12-18
- Source: `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`（只读静态审计，采集 revision `6b983a2`；当前 master `f18c6bb` 代码面一致）
- Environment: Linux x86_64（WSL2）。文档与源码注释核对；未运行测试。

## 缺陷描述

预期：项目模型 `M19` 要求任何测试调用（含定向测试）使用 `--test-threads=1`，全量回归按目标分批执行；runbook、测试注释和 README 应给出一致命令。

实际：
- `.agents/runbooks/m19-batched-full-regression.md:12` 允许定向测试默认并行。
- `tests/diagnostics_wait_test.rs:9-10` 注释写默认并行度。
- `README.md:392` 给出 `cargo test --no-fail-fast`，未体现 M19 的串行/分批约束。
- 审计还指出与 M19 说明冲突的测试注释与文档。

根因：Confirmed（文档与源码注释）。

## 影响

开发者按 runbook/README/测试注释执行验证时可能违反 M19 的串行/分批约束，导致资源耗尽、结果不稳定或全量记录不可核对。

## 事件记录

None。只读审计发现，未引发已记录故障。

## 处置

同类排查：Not yet（登记时）。规划提案中归属公共门面、诊断与验证基线阶段（待用户批准后更新为 scheduled → MSxx）。

2026-12-18 用户批准新路线：scheduled → MS72（待实施）。

## 证据

- `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`「测试、验证入口与影响面」。
- 规则：`.agents/memory/project-model/M19-batched-full-regression.md`。
- 冲突位置：`.agents/runbooks/m19-batched-full-regression.md:12`；`tests/diagnostics_wait_test.rs:9-10`；`README.md:392`。
