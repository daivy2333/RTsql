# MS97 Formal 全量构建与对齐收口

- Status: planned
- Outcome: `formal/` 的 `Formal` 总目标导入全部 13 个模块目标，完整 `lake build` 在仓库级锁下通过；`formal/README.md` 完整记录 MOD01–MOD13 的模块↔目标↔定理↔假设↔对齐测试/命令↔不可声称范围；全部目标无 `sorry`/`admit`/未批准 `axiom`；全部声明的 Rust 差分/属性对齐测试按 M19 分批通过，且明确区分「模型在假设范围内满足定理 + 场景测试对齐」与未覆盖的 IO/并发/协议/加密面。
- Rationale: 跨模块共享契约与全量构建只有全部模块目标落地后才构成单一稳定结果；工具链、manifest 或共享层变化会影响全部导入目标，需以完整构建和全量对齐矩阵收口，确认模块间无循环依赖、无遗漏映射。
- Dependencies: MS83, MS84, MS85, MS87, MS92, MS93, MS94, MS95, MS96
- Scope: `Formal.lean` 总入口导入全部模块目标；完整 `lake build` 在仓库级锁下执行一次并记录结果；全目标公理/`sorry` 审计与警告视为错误的检查；`formal/README.md` 全模块映射表、假设清单、未覆盖范围与各抽象状态机模块边界声明完备；全部对齐测试目标按 M19 分批回归；模块目标依赖无环与共享层影响面复核。
- Non-goals: 声称 RTsql 实现已被验证或全部行为已覆盖；IO/文件与磁盘持久化、advisory 锁、真实加解密/KDF、async 调度/取消时序、崩溃恢复收敛、TCP/HTTP/TLS/认证/会话、CLI 进程/信号/TTY、性能基准、sqlparser 行为与错误文案逐字节等排除面；新增功能或为对齐补业务代码（发现的缺陷按 M20 流程另行登记与承载）；CI/分发/身份证明机制。
- Stable result: 仓库存在可一次全量构建与全量对齐回归的 Lean 形式化验证基线；行为边界变化在对应 change 中按 README 映射同步更新契约、定理与对齐测试，工具链/清单/共享层变化触发全量构建并按锁串行执行。
- Exit criteria: 全部前置模块里程碑已完成并 accepted；`Formal` 总目标完整 `lake build` 在取 `<git-common-dir>/full-test.lock` 且按项目 Runbook 等待策略后通过一次并记录实际结果，无 `sorry`/`admit`/未批准 `axiom`；README 对 MOD01–MOD13 的目标、定理、假设、对齐测试/命令、未覆盖范围与缺口逐项完整；全部对齐测试按 M19 分批、每批 `--test-threads=1`、批间串行通过；每个模块边界声明明确，MOD01/02/06/07 只声明「模型在假设范围内满足定理 + 场景测试对齐」，不得声称实现已被验证。验证：受影响目标局部构建仍按 `lake build Formal.<Module>` 执行；完整 `lake build` 属全量验证，仅在取仓库级锁 `<git-common-dir>/full-test.lock` 并按项目 Runbook 等待策略后执行；Rust 侧差分/属性对齐测试按 M19 分批、每批 `--test-threads=1`、批间串行。
- Related changes: None
- Consumes: None
- Split signals: 若完整 `lake build` 在本机内存预算下不可行，按共享层导入面缩减模块依赖或缩减导入 Mathlib 子模块并回报，不跳过全量收尾；若发现跨模块循环依赖或缺失映射，定位到对应模块里程碑重定，不新开包装判定层；若全量对齐测试暴露生产缺陷，按 M20 流程另行承载。
