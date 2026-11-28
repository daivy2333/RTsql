# M01 整体系统架构与数据流

- **分类**：architecture
- **范围**：整个数据库系统的分层与数据流
- **不变量**：
  - SQL 文本 → 解析（sqlparser）→ 计划（PlanBuilder，计划缓存只用于 SELECT）→ 物理计划 → 管道 → 火山执行器树 → 存储（BufferPool → 页守卫 → B-Tree → SlottedPage）
  - 分层依赖方向：入口 → 核心 → {规划, 执行} → {存储, 事务, 持久化}；规划 → 执行；新增代码 SHALL NOT 引入新的跨层环边（现存环与处置约束见 M21）
  - 物理计划节点集合以 `src/executor/plan.rs` 的枚举为准
- **证据**：`src/database.rs`, `src/pipeline.rs`, `src/executor/plan.rs`, `src/parser/planner/`
- **状态**：active
