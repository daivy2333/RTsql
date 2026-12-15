# I053 crates.io 发布（cargo install 可用）

- **方向**：crates.io 元数据 + 发布流程，使 `cargo install rtsql` 可用；发布不可逆性与名额届时确认。未纳入 milestone 时不发布、不占用包名。
- **依据**：未发布 crates.io（原 MS14-T01 组成项，2026-09-23 用户裁定「暂时不发布」）；2026-10-18 本轮不授权发布或占用包名；2026-11-24 用户取消暂缓。
- **影响**：依赖管理下的安装路径与版本分发；不改变库行为。
- **状态**：proposed（2026-11-24 取消暂缓后纳入候选，未承诺实施、未排期、未纳入 milestone；2026-10-19 用户裁定优先级第 34 位；2026-12-15 用户确认分发与发布后置，待功能面成形后再启动，见 `.agents/analysis/2026-12-15-product-direction-and-server-protocol.md`）
