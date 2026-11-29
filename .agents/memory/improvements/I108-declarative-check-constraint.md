# I108 声明式 CHECK 约束

- **方向**：声明式 `CHECK`：约束表达式写进 catalog 的表行尾随段，写入时由引擎求值，违反时报带约束名、列名和违反值的固定错误。表达式按视图先例存 SQL 文本；解析或绑定失败时拒绝该表写入并点名，库仍可打开，不静默不生效。
- **依据**：`CHECK` 现在被点名拒绝（`src/parser/planner/ddl_dml.rs:1139`、`:1406`、`:1598`；2026-11-29 实测 0A000）。catalog 表行尾随段已经是「追加一段、老行读缺省」的结构（`src/storage/catalog.rs:1279-1283`），再加一段约束表达式与它同型。不走操作版（把调用方操作绑定到表或列）：那需要另建绑定声明面，错误分类也交给应用作者；操作版适合做应用级断言，与本条并存。
- **影响**：catalog 序列化、插入与更新路径的行校验、`ALTER TABLE ADD COLUMN` 带约束（I112）、`rtsql schema` 的输出、旧库兼容。
- **状态**：proposed（2026-11-29 用户确认登记；未承诺实施、未排期；来源分析 `.agents/analysis/2026-11-29-engineering-directions-and-user-defined-semantics.md`「CHECK 约束的两版取舍」节；未参与 2026-10-19 逐项排序）
