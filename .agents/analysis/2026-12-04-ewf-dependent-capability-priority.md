# ewf 依赖方能力需求优先级

> 采集日期: 2026-12-04
> Captured revision: master `d42a1a9`；活跃分支 `changes/2026-12-04-ms64-window-functions`（窗口函数，未合回）
> 范围: 只列依赖方 ewf 需要 RTsql 优先解决的条目与能力，以及 ewf 侧当前的规避方式。各条目的实现范围以对应 ISS/I 条目为准，本文不重新定义。
> See also: [后续工作的优先级与依赖分析](future-work-priority-and-dependencies.md)（本仓自身优先级，并列关系，本文不覆盖）；ewf 侧需求分析 `/home/daivy/projects/ewf-cli/.agents/analysis/2026-12-04-rtsql-interface-and-ewf-data-model.md`
> 本文未运行任何命令，条目状态来自文件读取。

## 目标与范围

ewf 是 RTsql 的依赖方：Rust 实现，path 依赖本仓，以库模式嵌入，不使用 CLI 一次性调用与 `serve`。本文回答两个问题：ewf 需要哪些能力，按什么顺序对 ewf 最重要。

ewf 第一阶段按“不依赖未交付能力”设计，因此除 P0 外都不阻塞 ewf 起步；P0 影响 ewf 后续的规则版本迁移。

## 优先级清单

| 优先级 | 条目 | 能力 | ewf 侧现状 | 对 ewf 的影响 |
|---|---|---|---|---|
| P0 | ISS67 | `ALTER TABLE RENAME TABLE`（表名原子切换） | 无可用规避 | 阻塞规则版本迁移的表切换 |
| P0 | ISS68 | `ALTER TABLE ADD/DROP CONSTRAINT`（已有表增删 CHECK） | 无可用规避 | 与 ISS67 叠加后迁移无路径 |
| P1 | I107 | 非 INT 键编码（非 INT 主键、非 INT 列 UNIQUE、组合 UNIQUE） | 应用层校验编号唯一性 | 不阻塞；数据库层保证是后续目标 |
| P1 | I109 | 单库外键 | 应用层维护引用完整性 | 不阻塞 |
| P2 | ISS69 | `WITH RECURSIVE` | 边表加应用层遍历 | 不阻塞；条目规模增大后需要 |
| P2 | ISS70 | serializable 隔离级别 | 版本列乐观锁 | 不阻塞 |
| P3 | ISS71 | 跨文件事务（显式事务内写附加库） | 单库多 ref，不用 `ATTACH` 写路径 | 不阻塞；与单库规模上限相关 |
| 观察 | MS64 窗口函数 | 窗口函数 | 不使用 | 非必需；编号空洞与阻塞传播的分析查询可能受益 |

建议顺序：P0 两条同批（同一迁移路径）；P1 两条可独立排期；P2 与 P3 按本仓自身节奏。

## ewf 侧的规避方式

- **编号唯一性**：单写者闸门让写入串行，应用层查重是安全的。
- **引用完整性**：应用层维护，不依赖 `FOREIGN KEY`。
- **图遍历**：读出边表后内存遍历，条目规模百量级。
- **并发**：版本列加 `UPDATE ... WHERE id = ? AND version = ?`。
- **分库**：单库多 ref，条目表带项目与 ref 列。
- **迁移**：规则版本先用应用层或表重建表达，不做表名切换。

## 不需要的能力

避免误判，ewf 当前不需要：跨库外键；CLI 一次性调用作为主路径；`serve` 与网络暴露；加密数据库；触发器（I110）；临时表（I111）；用户自定义语法（I113）。

## 未确认项

- 各条目的实现成本与排期由本仓评估，本文不含估算。
- ewf 侧需求来自设计阶段分析，尚未实现验证。
- P0 两条是否合并为一个 change 由本仓决定。
- 与 [后续工作的优先级与依赖分析](future-work-priority-and-dependencies.md) 并列：该文档采集于 2026-10-27，其中的 `improvements.md` 与 `openspec/changes` 路径已随仓库演进变化，排期时以当前条目为准。

## 关键文件

- `.agents/issues/ISS67-alter-table-rename-table-not-supported.md` 至 `.agents/issues/ISS71-no-cross-file-transaction.md`。
- `.agents/memory/improvements/I107-non-int-key-encoding.md`、`.agents/memory/improvements/I109-single-database-foreign-key.md`。
- ewf 侧：`/home/daivy/projects/ewf-cli/.agents/analysis/2026-12-04-rtsql-interface-and-ewf-data-model.md`。
