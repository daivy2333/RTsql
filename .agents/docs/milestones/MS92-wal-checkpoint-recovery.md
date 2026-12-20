# MS92 WAL Checkpoint 与恢复状态机

- Status: planned
- Outcome: MOD07 wal 的 checkpoint 安全规则、恢复事务分类（含组决议判定与错误面）与 WAL 缓冲等待/批完成抽象协议具有 Lean 状态机模型与定理；与故障注入/集成场景测试对齐。
- Rationale: WAL 协议状态机是 WAL 模块的第二组独立成果，依赖 MS89 的编解码契约与 MS91 的组提交决议模型，并以 MS70 的事务终局/取消合同及 MS68/MS69 合并后的基线为前提；故障域为 checkpoint 顺序与恢复分类规则，区别于字节编解码。
- Dependencies: MS82, MS89, MS91
- Scope: `Formal.Wal` 协议部分：`checkpoint_protocol_safety`（LSN 捕获后读水位、先刷脏页、为未结束事务补 BeginTxn、截断保留 `[lsn..)`、位点重置、零工作早退）、恢复分类步骤（Begin/Commit/Abort、GroupPrepare/GroupDecision 决议判定、未决事务与组决议提升/保持/错误面）、WAL 缓冲追加/组提交等待/批完成抽象协议；覆盖与 MS91 组协议、MS90 事务状态的交互规则。对齐 `tests/checkpoint_test.rs`、`tests/checkpoint_skip_test.rs`、`tests/wal_buffer_test.rs`、`tests/wal_integration_test.rs`、`tests/recovery_*`、`tests/group_recovery_test.rs` 的场景与故障注入断言。
- Non-goals: 文件/fsync/truncate/页读写等 I/O 实现、实际持久化与掉电/撕裂写等价、重放页与索引重建、加密封帧、后台刷盘循环/定时/取消调度、实际内存分配；MS70 实现；Rust 产品行为修改（对齐发现的缺陷按 M20 流程另行登记与承载）。
- Stable result: checkpoint 与恢复分类规则可独立验证，持久化与恢复相关后续变更拥有稳定状态机基线。
- Exit criteria: 前置条件：MS70 与 MS68/MS69 合并后的事务/组终局合同及 MS89/MS91 契约可用；定理全部证明，无 `sorry`/`admit`/未批准 `axiom`，零工作早退、决议前失败/取消、决议后成员失败、组决议错误面等分支均有独立定理与场景；故障注入/集成场景对齐通过但不声称持久化/崩溃等价；README 记录 I/O/崩溃恢复边界；边界：MOD07 属抽象状态机类模块，只声明「模型在假设范围内满足定理 + 场景测试对齐」，不得声称实现已被验证。验证：受影响目标局部构建 `lake build Formal.Wal`（完整模块目标）；完整 `lake build` 属全量验证，执行前取仓库级锁 `<git-common-dir>/full-test.lock` 并按项目 Runbook 等待策略执行；Rust 侧差分/属性对齐测试按 M19 分批、每批 `--test-threads=1`、批间串行。
- Related changes: None
- Consumes: None
- Split signals: 若 checkpoint 安全规则与恢复分类/缓冲协议形成两个独立稳定结果，拆分；若 MS70 取消/组等待合同改变状态迁移，等待其收尾；若恢复分类需要额外事务/存储状态耦合难以在单阶段收口，拆出恢复分类并重定依赖。
