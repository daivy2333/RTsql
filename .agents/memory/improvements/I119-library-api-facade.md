# I119 库公共 API 门面与接入材料

- **方向**：1.0 前收敛对外库公共门面，只承诺 `Database`、`Transaction`、`RowCursor`、`SqlOutcome`、`SqlError`、`Value`/`ColumnType`、`IsolationLevel`、备份/导出类型和调用方操作注册等正式入口；`executor`、`parser`、`storage`、`pipeline` 等内部模块不纳入兼容承诺。建立 0.x 阶段允许破坏但必须记录变更说明、1.0 后按语义化版本发布的策略；补充库 API 使用示例、并发使用约定、feature 组合说明和最小公开示例，替代当前只有 `examples/bench_minimal.rs` 的状态。
- **依据**：2026-12-15 用户确认方向；分析 `.agents/analysis/2026-12-15-product-direction-and-server-protocol.md` 决策记录 12。现状 `src/lib.rs` 公开大量内部模块并重导出类型，`examples/` 仅一个基准示例；仓库版本为 0.2.0，`cli`/`network`/`crypto` 为可选 feature（`Cargo.toml`）。
- **影响**：`src/lib.rs` 公共导出面与门面模块、API 文档与示例、下游宿主（如 `ewf`）的接入方式、0.x→1.0 兼容策略；内部模块重构不再需要为未被承诺的公开路径保稳。
- **状态**：promoted（2026-12-15 用户确认方向，来源分析 `.agents/analysis/2026-12-15-product-direction-and-server-protocol.md`；2026-12-18 用户批准路线，纳入 MS72）
