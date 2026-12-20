# MS95 数据库写闸门与备份前置

- Status: planned
- Outcome: MOD01 database 的写闸门准入/互斥/持有释放、每事务参与库登记唯一性、未决组门控与备份前置拒绝具有 Lean 状态机模型与定理；以 MS68/MS69/MS70 合并后的写闸门、隔离与事务终局合同为基线重定；与场景测试对齐。
- Rationale: 数据库模块是跨模块协调器，连接事务可见性/写闸门/组提交与备份前置；故障域为数据库级准入与资源账本。MS68/MS69 改变写闸门与隔离基线、MS70 改变终局/取消/写闸门释放时机，必须先以合并后的契约为基线建模，否则模型会锁定将被推翻的现状。只做抽象协议模型与场景对齐，不把 IO/并发调度写成已验证。
- Dependencies: MS68, MS69, MS70, MS82, MS90, MS91
- Scope: `Formal.Database`：`gate_mutual_exclusion`（共享与独占不共存）、`tx_gate_single_owner_and_release`（显式事务首次写登记独占 guard、防重入、至多一个、commit/rollback 入口先释放即使后续失败）、`participant_registry_uniqueness`（每逻辑事务每库至多一项、复用与清除、重建不残留）、`backup_precondition_rejection`（只读/内存/未决组非空/目标已存在拒绝且零文件副作用、成功时总行数为各基表之和的抽象模型）、`has_pending_groups` 门控、打开模式与只读/内存约束；与 MS90 事务状态、MS91 组协议交互。对齐 `tests/single_writer_guard_test.rs`、`tests/backup_test.rs`、`tests/readonly_session_test.rs`、`tests/busy_timeout_test.rs`、`tests/group_tx_session_test.rs`、`tests/checkpoint_skip_test.rs` 的场景断言。
- Non-goals: 文件 advisory 锁、WAL/恢复/checkpoint 磁盘 I/O、备份 `fs::copy`/fsync/真实行数校验实现、KDF/加密、Tokio 定时与调度公平性、future 取消/崩溃一致性、诊断耗时采集；跨进程多写者（MS81）与后续行为变化需在对应 change 更新模型；Rust 产品行为修改（对齐发现的缺陷按 M20 流程另行登记与承载）。
- Stable result: 数据库级写闸门、参与登记与备份前置的抽象不变量在合并后事务基线上稳定，后续写路径或备份行为变化有明确模型落点。
- Exit criteria: 前置条件：MS68、MS69、MS70 已收尾合并，写闸门/隔离/终局合同与对应测试已重定；四组定理全部证明，无 `sorry`/`admit`/未批准 `axiom`，互斥/防重入/释放序/登记唯一/备份拒绝与成功边界各有见证与反例；场景测试对齐通过并明确不覆盖全部交错；README 记录只模型自洽+场景对齐的差距；边界：MOD01 属抽象状态机类模块，只声明「模型在假设范围内满足定理 + 场景测试对齐」，不得声称实现已被验证。验证：受影响目标局部构建 `lake build Formal.Database`；完整 `lake build` 属全量验证，执行前取仓库级锁 `<git-common-dir>/full-test.lock` 并按项目 Runbook 等待策略执行；Rust 侧差分/属性对齐测试按 M19 分批、每批 `--test-threads=1`、批间串行。
- Related changes: None
- Consumes: None
- Split signals: 若 MS68/MS69/MS70 合并后写闸门事件集合显著扩展（如序列化冲突/毒化）使互斥与释放模型需重新设计，按事件层拆分或重定前提；若备份前置模型与写闸门模型无法共享同一状态边界，拆分；若 MS81 跨进程多写者改变数据库级协调语义，后续 change 重定建模范围。
