# 目录页链 chain_head 无环检测，scan_chain 遇环静默截断

- Status: open
- Filed: 2026-12-18
- Source: `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`（只读静态审计，采集 revision `6b983a2`；当前 master `f18c6bb` 代码面一致）
- Environment: Linux x86_64（WSL2）。源码核对；运行表现未测量。

## 缺陷描述

预期：目录页链出现自环或跨页环时应显式报错并点名页/环；打开库或扫描目录不能静默返回截断结果。

实际：目录 `chain_head` 无 visited 环检测，`scan_chain` 遇环 `break` 静默截断（`src/storage/catalog.rs:483-507,1582-1595,1672-1707`）。

根因：Confirmed（源码）。

## 影响

损坏目录页链可让打开/查询看到不完整表定义或行数据而不报错，导致静默数据缺失或后续写入基于截断目录；损坏输入要求显式失败（同类见 `ISS99`、`ISS100`）。

## 事件记录

None。只读审计发现，未引发已记录故障。

## 处置

同类排查：Not yet（登记时）。规划提案中归属存储与加密畸形输入边界阶段（待用户批准后更新为 scheduled → MSxx）。

2026-12-18 用户批准新路线：scheduled → MS73（待实施）。

## 证据

- `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`「资源、编码与网络」「边界与失败路径」。
- 源码：`src/storage/catalog.rs:483-507`、`:1582-1595`、`:1672-1707`。
