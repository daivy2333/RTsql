# I112 ADD COLUMN 带约束

- **方向**：`ALTER TABLE ADD COLUMN` 允许带 `PRIMARY KEY`、`UNIQUE`、`CHECK`、`FOREIGN KEY`：按 PostgreSQL 语义先检查存量行，不满足则报错。
- **依据**：这四种现在都被点名拒绝（`src/parser/planner/ddl_dml.rs:1586-1604`；2026-11-29 实测 `UNIQUE in ADD COLUMN`、`CHECK in ADD COLUMN`，0A000）。
- **影响**：`ADD COLUMN` 的存量行校验。依赖关系：`CHECK` 与外键要先等 I108、I109；`UNIQUE` 目前限 INT 列（I107）。用法少见，优先级低。
- **状态**：promoted（仅 CHECK 部分——2026-12-01 经 MS63 批准纳入并随 change `ms63-declarative-check-constraint` 交付，收尾合并 8822fbb，交付面见 MS63 条目 Status；其余部分 ADD COLUMN 带 PRIMARY KEY/UNIQUE/FOREIGN KEY 仍未承诺、未排期，分别受 I107（非 INT 键编码）与 I109（单库外键）约束，保留本条；原登记 2026-11-29 用户确认，来源分析 `.agents/analysis/2026-11-29-engineering-directions-and-user-defined-semantics.md`「点名拒绝的放开评估」节）
