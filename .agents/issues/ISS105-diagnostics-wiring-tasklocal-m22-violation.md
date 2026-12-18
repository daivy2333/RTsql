# 诊断接线存在未绑定库入口、task-local 不跨 spawn_blocking、直写日志违反 M22

- Status: open
- Filed: 2026-12-18
- Source: `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`（只读静态审计，采集 revision `6b983a2`；当前 master `f18c6bb` 代码面一致）
- Environment: Linux x86_64（WSL2）。源码审计结论；未运行动态复现；具体接线点未在分析中逐项列行号，修复前需定位。

## 缺陷描述

预期：统一分级诊断门面覆盖所有库入口；后台 `spawn_blocking` 等执行路径继续传播会话诊断上下文；日志输出遵守 M22（统一诊断门面，不直写日志绕过）。

实际（只读审计，Confirmed 结论但具体点位待调查）：诊断存在部分库入口未绑定；task-local 语句/诊断上下文不跨 `spawn_blocking`；存在直写日志违反 M22。位置：`src/diagnostics.rs` 会话诊断门面及 `src/database.rs` 库入口、M22 规则；具体未绑定入口与直写日志点见审计表格「诊断」行，修复前需按门面接线面逐一查找。

根因：Confirmed（审计核对）；具体出现点待修复前调查。

## 影响

部分库入口的查询无法按会话配置观测，跨 `spawn_blocking` 的语句阶段/等待统计缺失或错位，直写日志绕过统一诊断配置与脱敏；服务端观测面（I117）复用诊断门面前需要先修正。

## 事件记录

None。只读审计发现，未引发已记录故障。

## 处置

同类排查：Not yet（登记时）。规划提案中归属公共门面、诊断与验证基线阶段（待用户批准后更新为 scheduled → MSxx）。

2026-12-18 用户批准新路线：scheduled → MS72（待实施）。

## 证据

- `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`「已确认事实、推断与未确认项」诊断行、「关键文件」。
- 规则：`.agents/memory/project-model/M22-unified-diagnostics-interface.md`。
- 代码入口：`src/diagnostics.rs`（SESSION 诊断门面）、`src/database.rs` 库入口。
