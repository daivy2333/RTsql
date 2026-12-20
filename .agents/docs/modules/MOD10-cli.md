# MOD10 CLI

- **状态**：active
- **路径**：`src/cli/`、`src/main.rs`
- **职责**：提供命令行入口，包括 one-shot 查询、生命周期子命令、交互会话与常驻服务启动。
- **行为**：支持多语句 fail-fast、四种输出格式（table/json/csv/tsv）、退出码 0/1/2/3/4/5 与 SQLSTATE 渲染、锁冲突退出 4 及两阶段信号优雅停机。生命周期与分析子命令覆盖 new/list/schema/dump/restore/import/delete/checkpoint/check/backup/stats/sample/profile；`rtsql <db>` 提供交互会话与首批元命令，`rtsql serve` 启动常驻网络入口。加密密钥通道、派生密钥限期缓存与 `key set/remove/status` 由 CLI 接线。
- **边界**：不实现 SQL 引擎、存储协议或网络协议；通过库 API、导出/恢复与网络模块完成业务，仅负责参数、呈现与进程生命周期。
- **关联**：MOD01、MOD08、MOD09、MOD11
