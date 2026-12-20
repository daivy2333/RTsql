# MS91 组提交两阶段协议

- Status: planned
- Outcome: MOD06 transaction 的组提交两阶段协议具有抽象状态机模型与定理：成员在登记前检查 WAL 通道，未决组登记先于成员 prepare，决议前失败/取消全员回滚并注销且不写 abort 决议，决议成功为终局，决议后成员提交失败保留未决登记供恢复判定自愈，组 id 进程内唯一；与场景测试对齐。
- Rationale: 组提交协议是事务模块的第二组独立成果，涉及多成员与 WAL 决议交互，故障域与快照/会话状态机不同；依赖 MS89 的 WAL 记录契约与 MS90 的版本/事务状态契约，并以 MS70 的事务终局/取消合同与 MS68/MS69 合并后的写闸门基线为前提。
- Dependencies: MS82, MS89, MS90
- Scope: `Formal.Transaction` 组提交部分：`group_commit_two_phase_contract`；覆盖 NoWalChannel 前置拒绝、未决组登记与注销顺序、prepare/decision 失败与取消的全员 unwind、GroupDecision(Commit) 终局性、决议后成员提交失败保留未决登记与跳过本地提交、成员完成出活跃集、组 id 单调唯一、与版本头/事务 id 契约的交互。对齐 `tests/group_commit_protocol_test.rs` 的场景、`tests/group_tx_session_test.rs` 与 `tests/group_recovery_test.rs` 的组决议场景。
- Non-goals: 持久化写盘/崩溃恢复等价与重放实现（MS92 与普通测试）；Tokio 调度、取消竞态与真实 I/O 时序；分布式事务；MS70 实现；Rust 产品行为修改（对齐发现的缺陷按 M20 流程另行登记与承载）。
- Stable result: 组提交协议的抽象状态迁移与终局/回滚不变量稳定，WAL 恢复分类与数据库未决组门控可依赖该协议模型。
- Exit criteria: 前置条件：MS68、MS69、MS70 合并后的写闸门与事务终局合同为基线，MS89/MS90 契约可用；定理全部证明，无 `sorry`/`admit`/未批准 `axiom`，每个决议前/决议后/失败/取消分支有边界实例；场景对齐接入组提交/恢复对应测试并通过，模型不声称崩溃恢复等价；README 记录假设与缺口；边界：MOD06 属抽象状态机类模块，只声明「模型在假设范围内满足定理 + 场景测试对齐」，不得声称实现已被验证。验证：受影响目标局部构建 `lake build Formal.Transaction`（完整模块目标）；完整 `lake build` 属全量验证，执行前取仓库级锁 `<git-common-dir>/full-test.lock` 并按项目 Runbook 等待策略执行；Rust 侧差分/属性对齐测试按 M19 分批、每批 `--test-threads=1`、批间串行。
- Related changes: None
- Consumes: None
- Split signals: 若 MS70 的终局/取消合同改变组终局定义，等待其收尾再冻结；若组提交协议与 WAL 恢复分类需要共享状态层且无法在各自目标保持边界，拆出共享状态层并重定依赖；若取消/调度时序超出抽象协议，记录为场景测试缺口，不扩大状态机。
