# dump/restore 丢失 NaN 与 ±Inf：可空列静默变 NULL，NOT NULL 列恢复失败

- Status: open
- Filed: 2026-12-18
- Source: `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`（只读静态审计，采集 revision `6b983a2`；当前 master `f18c6bb` 代码面一致）
- Environment: Linux x86_64（WSL2）。源码与文档核对；未运行动态复现。

## 缺陷描述

预期：`dump_sql`/`restore_sql` 与 `rtsql dump`/`restore` 应保留可存储值；导出后再恢复到当前库，FLOAT 列的 `NaN`/`±Inf` 不应改变或丢失。

实际：dump 渲染经 `value_to_json`（`src/result.rs:82-106`），`NaN`/`Inf` 映射为 JSON `null`，随后被写成 SQL `NULL` 字面量；恢复时 `NOT NULL` 列因此失败，可空列被静默改为 NULL（审计「导出备份」「边界与失败路径」）。涉及 `src/dump_restore.rs:49-149`。

根因：Confirmed（源码/文档）。值编码不能表达非有限浮点数。

## 影响

含 `NaN`/`±Inf` 的数据经过 dump→restore 发生静默数据损坏（可空列）或恢复失败（NOT NULL 列）；备份/迁移链路的类型保真合同不成立。

## 事件记录

None。只读审计发现，未引发已记录故障。

## 处置

同类排查：Not yet（登记时）。规划提案中归属导出、备份与格式代际兼容阶段（待用户批准后更新为 scheduled → MSxx）。

2026-12-18 用户批准新路线：scheduled → MS74（待实施）。

## 证据

- `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`「资源、编码与网络」「调用链或数据流」「边界与失败路径」。
- 源码：`src/result.rs:82-106`；`src/dump_restore.rs:49-149`。
- 关联：I115（NDJSON 类型编码需区分 NULL 与 NaN/±Inf）。
