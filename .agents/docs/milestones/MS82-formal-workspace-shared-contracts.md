# MS82 Formal 工作区与共享契约层

- Status: active
- Outcome: 仓库具备唯一的 `formal/` Lean 4 工作区与固定工具链、Mathlib 依赖锁定、预编译缓存获取与离线可重复路径，以及 `Formal.Shared` 的共享契约层；值域、三值逻辑、行多重集与去重、编解码组合子和状态机辅助定义成为所有模块目标的唯一共享词汇，`Value` 相等/规范形/序与哈希一致性前提被明确记录（Float 相等按 IEEE，`-0.0` 哈希归一为 `+0.0`，NaN 的 Eq 自反性例外）。
- Rationale: 所有模块模型都依赖同一套共享值域与契约词汇，且共享层与工具链一旦变化会影响全部模块目标；必须先独立建立并可复现地验证，避免模块并行期间共享契约反复变更。Mathlib 依赖与工作区初始化是各模块目标的前置。
- Dependencies: None
- Scope: `formal/` 工作区初始化（固定 Lean 4.37.1 工具链、Lake 包配置、Mathlib v4.37.1 精确锁定、`.lake/` 忽略规则、README 的模块↔目标↔定理↔假设↔对齐↔检查命令映射骨架）；Lean 质量选项禁用隐式变量、`sorry` 与未批准公理并把警告视为错误；Mathlib 预编译缓存的首次获取、离线复用与清理重建流程及实测资源记录（随实施 change 的运行文档落盘）；`Formal.Shared` 的 Basic、Value、Sql3VL、Bag、Codec、StateMachine 定义与最小引理；共享 `Value` 相等/规范形/比较/序与去重契约先行冻结：Float 相等按 IEEE（NaN ≠ NaN，-0.0 = 0.0），哈希输入映像按 `canonical_key_bytes` 契约把 -0.0 归一为 +0.0，NaN 的 Eq 自反性例外作为显式假设记录。
- Non-goals: 各模块 `Formal.<Module>` 的模型、定理与对齐测试（后续里程碑）；从 Mathlib 源码编译完整库；完整 `lake build` 总入口（MS97）；CI 流水线与分发；Rust 产品行为修改（含 ISS107 的修复，由实施 change 的专门 Iteration 承载；其他实施中发现的缺陷按 M20 流程另行登记与承载）。
- Stable result: 后续所有模块目标可依赖固定的工具链、锁定的 Mathlib 版本、可重复的缓存获取方式和稳定的 `Formal.Shared` 契约词汇；共享契约变化的影响面可按依赖导入关系统一重查。
- Exit criteria: `formal/` 工作区文件与锁定清单提交，README 映射表骨架与假设清单建立；Lean 4.37.1 与 Mathlib v4.37.1 工具链一致，缓存获取与离线复用流程经实际执行记录，磁盘/内存/耗时实测值记录；`autoImplicit false` 与 `warningAsError true` 下 `sorry` 被拒绝经实际命令验证；`Formal.Shared` 各子目标（Basic、Value、Sql3VL、Bag、Codec、StateMachine）逐一局部构建通过且无 `sorry`/`admit`/未批准 `axiom`；共享 `Value` 契约的相等/哈希前提明确写入 README 并有最小引理覆盖：Float 相等按 IEEE（NaN ≠ NaN，-0.0 = 0.0），哈希输入映像按 `canonical_key_bytes` 契约把 -0.0 归一为 +0.0，NaN 的 Eq 自反性例外作为显式假设记录；该共享契约与修复后实现一致，Rust 侧修复不在 MS82 Scope，仍按 Non-goals 排除 Rust 行为修改，由实施 change 的专门 Iteration 承载。验证：共享层受影响子目标逐目标串行局部构建（`lake build Formal.Shared.<Name>`）；完整 `lake build` 属全量验证，执行前取仓库级锁 `<git-common-dir>/full-test.lock` 并按项目 Runbook 等待策略执行，不在局部检查中触发；本阶段无 Rust 侧对齐测试，后续模块的 Rust 侧差分/属性对齐测试按 M19 分批、每批 `--test-threads=1`、批间串行。
- Related changes: `2026-12-20-lean-formal-verification`
- Consumes: ISS107
- Split signals: 若 Mathlib 预编译缓存在本机资源下无法获取或 Lake 并发限制无法确认，停止并回报，不降级为从源码编译；若工作区初始化与共享契约冻结不能在同一阶段形成单一稳定结果，可拆为工作区初始化与共享契约冻结两阶段；若修复后实现与共享 `Value` 契约（IEEE 相等、-0.0 哈希归一为 +0.0、NaN 的 Eq 自反性例外）不一致，停在契约冻结前回报。
