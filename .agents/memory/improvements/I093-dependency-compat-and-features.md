# I093 依赖兼容升级与可选功能组合验证

- **方向**：按真实兼容、安全或维护需求逐项核对官方版本与变更，再用受影响测试验证；保留 Rust/Tokio 基础选型。原生 async trait 的可用性与 `dyn Executor` 兼容单独判断，不能仅按编译器支持就移除 async-trait。执行接口与绑定语义已随 MS32 归档，不为追新同时升级全部依赖。
- **依据**：`Cargo.toml` 的 sqlparser 0.44、Tokio features 与无 optional 声明的依赖共同组成当前构建；升级依赖与调整 feature 都可能影响 AST、错误面及已有调用者；本轮没有确认特定依赖漏洞或需要立即升级的版本。
- **影响**：长期维护与可选构建组合可能受版本变化影响；模块与 feature 边界的结论在 change `ms48-module-boundary-and-session-channels`（全文经 git 历史取回）。I095 负责需求驱动的依赖定制或替代，本条负责升级兼容与构建组合。
- **状态**：promoted（2026-10-28 随 MS42 交付 feature 组合的构建与行为验证部分；依赖升级兼容部分仍留本条未承诺，待具体升级理由；MS41 的目标平台没有需要改的依赖）
