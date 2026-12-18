# 多处测试依赖固定 sleep/墙钟或固定端口，存在不稳定风险（实际 flake 率未测量）

- Status: open
- Filed: 2026-12-18
- Source: `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`（只读静态审计，采集 revision `6b983a2`；当前 master `f18c6bb` 代码面一致）
- Environment: Linux x86_64（WSL2）。源码与测试核对；实际 flake 率与运行耗时未测量。

## 缺陷描述

预期：测试以确定性同步点/锚点或注入存储判定时序，网络测试使用 `127.0.0.1:0` 或预绑定 listener，CLI `serve` 支持端口 0 并输出实际地址；耗时只作下界/宽松上界而非精确墙钟断言。

实际（审计「测试、验证入口与影响面」）：多处用例依赖固定 sleep、耗时断言或固定端口，例如 `tests/statement_cancellation_test.rs:49,920-950`、`tests/cli_test.rs:748,799,867,889`、`tests/e2e_test.rs:1285,1369`、`tests/serve_test.rs:566,586,868,905,949`、`tests/backup_test.rs:64-135,250-350`、`tests/plan_cache_test.rs:104-121`、`tests/concurrent_test.rs:425-441`、`tests/single_writer_guard_test.rs:228-240`、`tests/attach_session_test.rs:218-224`。

根因：Confirmed（测试代码形态）；实际 flake 率未测量（未知）。

## 影响

并行/负载或慢机器上测试可能偶发失败或耗时断言抖动，降低全量验证可信度；concurrent/端口用例的失败可能掩盖真实并发问题。修复策略见审计「计时与固定端口去抖」。

## 事件记录

None。当前无已观察到的具体失败记录。

## 处置

同类排查：Not yet（登记时）。规划提案中归属公共门面、诊断与验证基线阶段（待用户批准后更新为 scheduled → MSxx）。

2026-12-18 用户批准新路线：scheduled → MS72（待实施）。

## 证据

- `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`「测试、验证入口与影响面」「未确认项」。
- 测试文件：上述行号列表。
