# 显式事务内 DDL 语义分裂，DROP TABLE 后回滚可能失败并留下活跃事务

- Status: open
- Filed: 2026-12-18
- Source: `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`（只读静态审计，采集 revision `6b983a2`；当前 master `f18c6bb` 代码面一致）
- Environment: Linux x86_64（WSL2）。源码与既有测试核对；未运行动态复现。

## 缺陷描述

预期：显式事务内 DDL 应有单一、可预测的事务语义：要么全部拒绝并保持事务活跃，要么全部随事务提交/回滚；回滚不得失败或遗留活跃事务。

实际：
- `CreateTable`、`DropTable`、`CreateView`、`DropView` 在显式事务内立即执行且不随回滚撤销；`CreateIndex`、`DropIndex`、`AlterTable`、`Truncate`、CTAS 以 `0A000` 拒绝（`src/pipeline.rs:1755-1818`）。既有测试 `tests/tx_statement_test.rs:369-389` 锁定显式事务 `CREATE TABLE` 在 `ROLLBACK` 后仍存在。
- `rollback` 只收集仍能 `get_table` 成功的表元数据（`src/database.rs:1414-1427`），`abort_cleanup_versions` 遇缺失表报错（`src/transaction/manager.rs:337-353`）。因此先写表、再 `DROP TABLE`、再 `ROLLBACK` 可让回滚失败，活跃集移除路径不完整，事务留活跃。

根因：Confirmed（源码与既有测试）。DDL 执行臂绕过事务回滚机制，回滚清理假设目标表仍存在。

## 影响

显式事务内部分 DDL 不可回滚导致数据库对象与事务预期不一致；特定序列（写后 DROP 表再 ROLLBACK）会使回滚报错并把事务和写闸门留在活跃状态，后续语句/连接继续受阻。README 与用户文档未明确该合同。

## 事件记录

None。只读审计发现，未引发已记录故障。

## 处置

同类排查：Not yet（登记时）。规划提案中归属显式事务 DDL 合同阶段（待用户批准后更新为 scheduled → MSxx）；合同选项（v1 全部拒绝 vs 完整可回滚 DDL）需需求阶段裁定。

2026-12-18 用户批准新路线：scheduled → MS71（待实施，按用户裁定实现完整可回滚 DDL）。

## 证据

- `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`「事务生命周期、提交持久化与 DDL」「边界与失败路径」。
- 源码：`src/pipeline.rs:1755-1818`；`src/database.rs:1414-1427`；`src/transaction/manager.rs:337-353`。
- 测试：`tests/tx_statement_test.rs:369-389`。
