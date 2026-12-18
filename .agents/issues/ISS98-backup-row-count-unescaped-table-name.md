# 备份与 CLI 行数取样用未转义双引号包裹表名，表名含双引号时查询错误

- Status: open
- Filed: 2026-12-18
- Source: `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`（只读静态审计，采集 revision `6b983a2`；当前 master `f18c6bb` 代码面一致）
- Environment: Linux x86_64（WSL2）。源码核对；未运行动态复现。

## 缺陷描述

预期：备份与 CLI 的行数比对应正确引用任意合法表名。

实际：`sample_table_rows`（`src/database.rs:1760-1781`）与 CLI 行数取样（`src/cli/lifecycle.rs:546-555`）用未转义双引号包裹表名；仓库已有正确 `quote_ident`（`src/dump_restore.rs:438-440`）。表名含双引号时生成的 `SELECT COUNT(*)` 语法错误，备份验证失败。

根因：Confirmed（源码）。

## 影响

表名含双引号的库在 `backup_to`/`rtsql backup` 的副本行数验证或 CLI 行数取样中报错，导致备份流程无法完成；行数比对无法覆盖合法标识符。

## 事件记录

None。只读审计发现，未引发已记录故障。

## 处置

同类排查：Not yet（登记时）。规划提案中归属导出、备份与格式代际兼容阶段（待用户批准后更新为 scheduled → MSxx）。

2026-12-18 用户批准新路线：scheduled → MS74（待实施）。

## 证据

- `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`「资源、编码与网络」「边界与失败路径」。
- 源码：`src/database.rs:1760-1781`；`src/cli/lifecycle.rs:546-555`；`src/dump_restore.rs:438-440`。
