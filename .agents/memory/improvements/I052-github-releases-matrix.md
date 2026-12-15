# I052 GitHub Releases 预编译矩阵

- **方向**：Releases + cargo-zigbuild 或 runner 原生矩阵 + 各平台 smoke（`rtsql --version` + 基础 CRUD）；x86_64-linux-gnu / musl 静态 / aarch64 / macOS；macOS 矩阵受阻可独立收口。纳入 milestone 前先确认真实分发对象和平台需求，不自动启用预编译矩阵。
- **依据**：无预编译产物分发（原 MS14-T01 组成项，2026-09-23 用户裁定「Release 也没必要」裁剪）；2026-10-18 本轮只登记方向、不授权发布；2026-11-24 用户取消暂缓。
- **影响**：多平台安装与分发成本；不改变产品行为。兼容性验证另见 I093。
- **状态**：proposed（2026-11-24 取消暂缓后纳入候选，未承诺实施、未排期、未纳入 milestone；2026-10-19 用户裁定优先级第 33 位；2026-12-15 用户确认分发与发布后置，待功能面成形后再启动，见 `.agents/analysis/2026-12-15-product-direction-and-server-protocol.md`）
