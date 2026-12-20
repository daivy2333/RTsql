# MS90 事务可见性与会话状态机

- Status: planned
- Outcome: MOD06 transaction 的快照可见性、版本头生命周期、事务 id 分配与会话状态机具有 Lean 契约模型与定理；以 MS68/MS69/MS70 合并后的默认隔离、事务终局与取消合同为基线重新定契约，不锁定旧默认隔离行为。
- Rationale: 事务可见性与会话状态机是事务模块的纯状态机核心，独立于组提交协议；MS68/MS69 将改变默认隔离与写闸门/提交契约，MS70 改变终局与取消合同，必须先以合并后的实现基线重定可见性与会话契约。故障域为状态机不变量与状态迁移，验证以纯状态机属性测试 + 场景对齐为主。
- Dependencies: MS82, MS68, MS69, MS70
- Scope: `Formal.Transaction` 可见性与会话部分：`snapshot_visibility_rule`（快照可见性 iff 已提交且在窗口内且不在活跃集、自可见、语句视图）、`version_header_lifecycle`（提交/删除哨兵优先/中止标记/字节往返与短输入拒绝）、`tx_id_allocator_monotonic_unique`（顺序化分配与推进单调唯一）、`session_state_machine_contract`（idle/active、重复 begin、无活跃事务、提交/回滚无论数据库成败后会话终态与错误文案）、`isolation_level_public_contract`（按 MS68/MS69 合并后公开隔离合同建模，ReadCommitted/RepeatableRead/Serializable 的语句快照语义）。对齐合并后更新的 MVCC/版本链/事务语句/隔离级别与属性测试场景。
- Non-goals: 组提交两阶段协议（MS91）；WAL 持久化与崩溃恢复 I/O；Tokio 取消/超时调度与并发线性化细节、HashSet/RwLock 实现；页可见性摘要快速路径（MS93）；MS68/MS69/MS70 的实现；跨进程多写者（MS81）；Rust 产品行为修改（对齐发现的缺陷按 M20 流程另行登记与承载）。
- Stable result: 事务快照、版本头、id 与会话状态机契约在 MS68/MS69/MS70 基线上稳定，组提交协议与数据库写闸门模型可依赖该状态契约。
- Exit criteria: 前置条件成立：MS68、MS69、MS70 已收尾合并，相关实现与测试已完成重定基线；五组定理全部证明，无 `sorry`/`admit`/未批准 `axiom`，状态机不变量/迁移错误/删除哨兵/短字节边界有反例与见证；固定向量与纯状态机属性测试接入合并后对应的 Rust 测试并通过，场景测试用于对齐而非穷举；README 记录公开隔离合同基线与假设；边界：MOD06 属抽象状态机类模块，只声明「模型在假设范围内满足定理 + 场景测试对齐」，不得声称实现已被验证。验证：受影响目标局部构建 `lake build Formal.Transaction`（本阶段覆盖可见性与会话导入面）；完整 `lake build` 属全量验证，执行前取仓库级锁 `<git-common-dir>/full-test.lock` 并按项目 Runbook 等待策略执行；Rust 侧差分/属性对齐测试按 M19 分批、每批 `--test-threads=1`、批间串行。
- Related changes: None
- Consumes: None
- Split signals: 若 MS68/MS69/MS70 合并后可见性或会话合同需要多个独立契约，按快照/版本链与事务 id/会话拆分；若取消/句柄语义超出状态机可抽象范围，记录假设并把实时性留给普通测试；若跨进程多写者（MS81）改变 id/快照协议，后续 change 同步重定。
