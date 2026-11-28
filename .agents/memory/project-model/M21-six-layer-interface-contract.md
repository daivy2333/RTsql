# M21 六层公共接口与状态归属契约

- **分类**：architecture
- **范围**：入口 / 核心 / 规划 / 执行 / 存储 / 事务六层的公共接口面、状态归属与依赖方向
- **不变量**：
  - 六层划分：入口（`cli/`、`network/`、`main.rs`——CLI 进程退出码与四格式输出合同；lib 面 `rtsql::cli::run()` 供 bin 装配；network 的 `Server::new`/`shutdown_token`、`network::protocol::to_response`、PgProtocol/JsonProtocol）、核心（`database.rs`、`pipeline.rs`、`plan_cache.rs`、`result.rs`、`profiling.rs`）、规划（`parser/` 七模块）、执行（`executor/`）、存储（`storage/`、`wal/`）、事务（`transaction/`）；各层对外公共接口面与词表归属的逐项清单见归档 change `2026-10-28-ms42-module-boundaries` 的 `design.md` §5（全文经 git 历史取回）
  - 入口层消费核心与各层 pub 面，不被任何层引用（network、cli 均为叶子）
  - 会话级可变状态统一归 `Database` 协调器所有（`Arc` 共享，克隆共享全部可变态）
  - `plan_cache` 读写独占 pipeline；`schema_version` 单点递增在 pipeline `bump_schema_version`；克隆共享、open 归零、不持久化
  - `wal_buffer` 是唯一「三层持有入口」的字段，归属仍为 Database
  - `views` 注册表归 Database，planner 持有注入快照副本（非共享 Arc）；`io_failpoint` 打开期定型，主库 FileStorage 与 WalWriter 共享同一单元，ATTACH 附加库各自独立
  - 会话级后台对象（WALBuffer 后台 flush/Notify、WalWriter 句柄与水位、TransactionManager 内部登记、BufferPool 并发结构、IndexManager 写侧闸门）归属其宿主管理器，生命周期随 `Database` 实例
  - ATTACH 会话状态归入口层 CLI（`AttachSession`）
  - 允许依赖方向：入口 → 核心 → {规划, 执行} → {存储, 事务, 持久化}；规划 → 执行；result 与 profiling 为零环跨切面
  - 现存依赖环保留，处置为拆 crate 前置约束；新增代码不得引入新的跨层环边
  - 词表归属遗留（`Value`、`ColumnType` 同名双定义、`PhysicalPlan`、`datetime`）的调整属 crate 拆分 change 的专项设计
- **证据**：归档 change `2026-10-28-ms42-module-boundaries` 的 `design.md` §5（六层接口、状态归属裁定、依赖方向与环清单）与其 Iteration 003 Plan Review（实施后代码事实的逐项核对）；全文经 git 历史取回
- **状态**：active
