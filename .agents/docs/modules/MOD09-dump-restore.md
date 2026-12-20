# MOD09 导出与恢复

- **状态**：active
- **路径**：`src/dump_restore.rs`
- **职责**：提供库模式的 SQL 导出与恢复入口，并作为 CLI `dump`/`restore`/`schema` 的共同实现。
- **行为**：`Database::dump_sql` 输出表 DDL、行数据与断链告警，与 `rtsql dump` 逐字节一致。`Database::restore_sql` 按 CLI 语义把 dump 恢复进空库，目标非空时点名拒绝；`cli` feature 关闭时库接口仍可用。
- **边界**：不管理 CLI 参数、输出格式或文件锁；DDL 生成、解析与行写入复用 MOD03、MOD04 与 MOD05 能力，CLI 入口由 MOD10 提供。
- **关联**：MOD01、MOD03、MOD10
