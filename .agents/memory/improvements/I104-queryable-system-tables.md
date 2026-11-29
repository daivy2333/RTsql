# I104 可查询的系统表

- **方向**：让 `__tables` 与 `__columns` 可以被 `SELECT`，或提供等价的自省视图，供工具链和 ORM 读取表与列的定义。
- **依据**：目录结构已在（`src/storage/catalog.rs`）；`SELECT * FROM __tables` 现在返回 42P01（2026-11-29 实测）；自省只有 CLI 的 `schema` 子命令与 `.schema` 元命令。保留名守护只负责拒绝同名用户表（`src/storage/data/table_manager.rs:930-933`）。
- **影响**：需要定义列的外部表示（类型、可空性、默认值），以及系统表与用户表同名时的解析优先级。成本没有评估。
- **状态**：proposed（2026-11-29 用户确认登记；未承诺实施、未排期；来源分析 `.agents/analysis/2026-11-29-engineering-directions-and-user-defined-semantics.md`「功能缺口清单」节；未参与 2026-10-19 逐项排序）
