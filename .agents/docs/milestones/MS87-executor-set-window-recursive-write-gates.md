# MS87 执行器集合、窗口、递归与写路径约束门

- Status: planned
- Outcome: MOD04 executor 的高级算子与写路径约束选择具有 Lean 契约模型与定理，并与差分/属性测试对齐：DISTINCT 与集合运算代数及内存账本、窗口排名/帧/偏移、递归 CTE 不动点与增量语义、写入约束门序与错误优先级、upsert 分支与零副作用拒绝。
- Rationale: 高级算子与写路径约束是执行器模块的第二组独立成果，依赖 MS86 的三值/值/聚合/日期语义内核；其验证面包含递归不动点、窗口帧与写门序等独立故障域，和内核分阶段交付。
- Dependencies: MS82, MS86
- Scope: `Formal.Executor` 高级部分：`distinct_set_operation_algebra`、`window_rank_frame_offset_contract`、`recursive_fixpoint_contract`、`write_gate_error_precedence`；包括 DISTINCT 首现序、UNION/UNION ALL/INTERSECT/EXCEPT 与预算净额、窗口分区排序/ranking/帧/lag/lead、递归锚点与步进/增量/预算耗尽无部分结果、行值强制转换与 AUTOINCREMENT/NOT NULL/PK/UNIQUE/CHECK/FK 门序、upsert PK/唯一键仲裁与 DO NOTHING/DO UPDATE/REPLACE 分支。对齐 `tests/select_distinct_test.rs`、`tests/set_operations_test.rs`、`tests/window_function_test.rs`、`tests/sql_differential_test.rs`、`tests/recursive_differential_test.rs` 及约束/外键/upsert/键类型测试。所建模的 DISTINCT、集合运算、窗口分区与递归去重等相等/去重语义以 ISS107 修复后的契约为准（IEEE 相等：NaN ≠ NaN、-0.0 = 0.0；哈希输入映像 -0.0 归一为 +0.0），不把修复前哈希不一致行为固化为定理前提。
- Non-goals: 触发器及未来写路径扩展（MS80）；存储页/WAL 持久化与 I/O 副作用（模型只作抽象无写入）；执行器内部实现与性能；Rust 产品行为修改（对齐发现的缺陷按 M20 流程另行登记与承载）。
- Stable result: 执行器高级语义与写路径约束门契约定型，后续行为扩展（如触发器、临时表）在同一映射与定理面更新。
- Exit criteria: 四组定理全部证明，无 `sorry`/`admit`/未批准 `axiom`，递归终止以有限输入/预算前提陈述，窗口与集合定理覆盖空集与边界高值；固定向量/属性测试与 SQLite 差分（`sql_differential_test`、`recursive_differential_test` 白名单）及对应 Rust 测试通过；写门序拒绝路径有独立零副作用定理与样例；README 记录前提与不可声称范围。验证：受影响目标局部构建 `lake build Formal.Executor`（完整模块目标）；完整 `lake build` 属全量验证，执行前取仓库级锁 `<git-common-dir>/full-test.lock` 并按项目 Runbook 等待策略执行；Rust 侧差分/属性对齐测试按 M19 分批、每批 `--test-threads=1`、批间串行。
- Related changes: None
- Consumes: ISS107
- Split signals: 若集合/窗口与递归/写门序形成两个独立工作量或故障域，拆为两个里程碑；若 SQLite 白名单出现新分歧需要裁定，停止并回报；若 MS80 触发器改变写路径顺序，后续 change 同步重定本模型契约。
