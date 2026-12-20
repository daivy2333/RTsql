# M25 Lean 验证的构建与并行纪律

- **范围**：`formal/` Lean 工作区的依赖获取、目标构建、全量验证、定理可信性复核与 Rust 对齐测试执行；适用于 plan、act、直接执行等涉及 Lean 目标验证的阶段。
- **规则**：Lean 目标按受影响集逐目标串行构建，不并发（一次只运行一个 `lake build` 目标，缓存获取不与构建并发）；`weakLeanArgs = ["-j", "1"]` 只约束单个 Lean 侧进程线程数，Lake 5.0.0 无 job 并发上限，项目并行度 1 通过逐目标串行落实；完整 `lake build`、工具链或 `lake-manifest.json` 变化、Mathlib 重构建属全量验证，执行前须取仓库级排他锁 `<git-common-dir>/full-test.lock` 并按项目 Runbook 等待策略执行；质量门 `autoImplicit=false`、`warningAsError=true`、`warn.sorry=true`，`sorry`、`admit`、未批准 `axiom` 与未经批准的 `native_decide` 不得报告为通过，导出定理用 `#print axioms` 复核；Rust 侧对齐测试沿用 M19 分批串行（每批 `--test-threads=1`、批间串行）；不新增包装脚本、判定层或身份证明机制。
- **依据**：用户 2026-12-20 goal 与 Runbook `.agents/runbooks/lean-workspace-deps-and-build.md`。
- **状态**：active
