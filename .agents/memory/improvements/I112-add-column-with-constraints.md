# I112 ADD COLUMN 带约束

- **方向**：`ALTER TABLE ADD COLUMN` 允许带 `PRIMARY KEY`、`UNIQUE`、`CHECK`、`FOREIGN KEY`：按 PostgreSQL 语义先检查存量行，不满足则报错。
- **依据**：这四种现在都被点名拒绝（`src/parser/planner/ddl_dml.rs:1586-1604`；2026-11-29 实测 `UNIQUE in ADD COLUMN`、`CHECK in ADD COLUMN`，0A000）。
- **影响**：`ADD COLUMN` 的存量行校验。依赖关系：`CHECK` 与外键要先等 I108、I109；`UNIQUE` 目前限 INT 列（I107）。用法少见，优先级低。
- **状态**：promoted（余项 ADD COLUMN 带 PRIMARY KEY/UNIQUE/FOREIGN KEY 于 2026-12-04 经 MS65 表定义演进批准纳入，随 ISS67、ISS68、I109 同阶段交付，以当时的键支持为限、默认限 INT，非 INT 键随 MS66；CHECK 部分已随 MS63 交付——change `ms63-declarative-check-constraint`，收尾合并 8822fbb；原登记 2026-11-29 用户确认，来源分析 `.agents/analysis/2026-11-29-engineering-directions-and-user-defined-semantics.md`「点名拒绝的放开评估」节）
