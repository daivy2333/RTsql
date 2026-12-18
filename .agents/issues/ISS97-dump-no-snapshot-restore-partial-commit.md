# dump_sql 无一致快照，restore_sql 逐条提交失败后保留已提交前缀

- Status: open
- Filed: 2026-12-18
- Source: `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`（只读静态审计，采集 revision `6b983a2`；当前 master `f18c6bb` 代码面一致）
- Environment: Linux x86_64（WSL2）。源码核对；未运行动态复现。

## 缺陷描述

预期：导出应读取一致的数据快照，或在文档中明确导出的一致性与并发限制；恢复失败后的目标库状态与部分提交语义应有明确合同。

实际：
- `dump_sql` 逐表 `execute_stage` 读取（`src/dump_restore.rs:49-149`），无一致快照；并发写入可在表间或表内造成混合版本结果。
- `restore_sql` 逐条 auto-commit（`src/dump_restore.rs:519-549`），中途失败保留已提交前缀；调用方无法从一次失败推断目标库已恢复到哪一点。
- 现有文档未凝练这两个合同。

根因：Confirmed（源码行为）；实际并发下的不一致输出未动态复现。

## 影响

并发写入期间导出可能得到跨表/跨行不一致的 dump；恢复失败留下半完成库，若调用方直接重试会触发目标非空拒绝或数据冲突。备份、迁移与服务端管理升级依赖一致导出/恢复合同。

## 事件记录

None。只读审计发现，未引发已记录故障。

## 处置

同类排查：Not yet（登记时）。规划提案中归属导出、备份与格式代际兼容阶段（待用户批准后更新为 scheduled → MSxx）。

2026-12-18 用户批准新路线：scheduled → MS74（待实施）。

## 证据

- `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`「资源、编码与网络」「调用链或数据流」「边界与失败路径」。
- 源码：`src/dump_restore.rs:49-149`、`:519-549`。
