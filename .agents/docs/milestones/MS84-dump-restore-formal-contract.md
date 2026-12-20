# MS84 导出恢复渲染与前置契约

- Status: planned
- Outcome: MOD09 dump_restore 的 SQL 字面量与标识符转义往返、列类型名、建表 DDL 渲染、恢复前置空库判定与失败停止语义具有 Lean 契约模型与定理，并与恢复流程的纯渲染/前置断言对齐；以 MS74 的导出、备份与格式兼容合同为基线。
- Rationale: DumpRestore 的渲染与恢复前置状态自成故障域，且 MS74 正在定义 dump/restore 的值保真、失败与部分提交语义；先等该合同成立再冻结模型，避免锁定将被修订的现状。与纯函数批次分离是因为其依赖 MS74 且验证面是 SQL 文本与恢复停止语义。
- Dependencies: MS82, MS74
- Scope: `Formal.DumpRestore`：SQL 字面量、标识符双引号转义与类型化日期的往返契约；`CREATE TABLE` 渲染的列序/约束序/属性序与可解析性；恢复目标空库前置拒绝与解析失败零执行、第 k 条失败保留已成功前缀的抽象停止语义；失败分类消息映射。对齐现有 `tests/library_dump_restore_test.rs` 的往返/非空拒绝/失败语义与 CLI dump/restore 的纯渲染断言；值保真与一致快照边界以 MS74 合同为准。
- Non-goals: 一致快照与并发一致性的实现（MS74）；catalog/数据页读取、SELECT 执行、CLI/stdin/文件 IO 与大输出性能；磁盘事务持久性；Rust 产品行为修改（对齐发现的缺陷按 M20 流程另行登记与承载）。
- Stable result: dump/restore 的纯渲染、转义与前置/停止语义有稳定模型和定理，后续格式或导出合同变化以该模型和对齐测试为回归落点。
- Exit criteria: `Formal.DumpRestore` 定理全部陈述并证明，无 `sorry`/`admit`/未批准 `axiom`；字面量/标识符/DDL 属性序与恢复前置/停止语义有固定向量与属性测试，对应 Rust 对齐在 `tests/library_dump_restore_test.rs` 及 CLI dump/restore 纯渲染断言通过，并覆盖至少一个拒绝路径与边界实例；README 记录假设（含 SQL 字面量解析规则与 `Expr` 渲染不动点假设）与未覆盖范围；MS74 合同已成立并作为基线。验证：受影响目标局部构建 `lake build Formal.DumpRestore`；完整 `lake build` 属全量验证，执行前取仓库级锁 `<git-common-dir>/full-test.lock` 并按项目 Runbook 等待策略执行；Rust 侧差分/属性对齐测试按 M19 分批、每批 `--test-threads=1`、批间串行。
- Related changes: `2026-12-20-lean-formal-verification`
- Consumes: None
- Split signals: 若 MS74 改变恢复失败/部分提交语义导致停止语义需要重新设计，等待 MS74 收尾后再冻结；若 SQL 文本渲染与恢复前置状态机不能形成同一稳定结果，拆为渲染与恢复前置两部分。实施 Iteration 003 当前因 MS74 未合并与 ISS96/ISS97/ISS98 open 处于 draft 阻塞态，解阻按 Replan Cycle 协议重定基线后再过 Gate 2。
