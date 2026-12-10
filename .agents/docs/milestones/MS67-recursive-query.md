# MS67 递归查询与外键 MATCH 声明点名拒绝

- Status: ready
- Outcome: `WITH RECURSIVE` 可用：锚点部分与递归部分的结果与 SQLite 一致，递归在不动点停止，成环输入有确定结果，递归执行受每语句查询内存预算约束。外键声明中的 `MATCH` 族拼写得到计划期点名拒绝（0A000），与 `SET DEFAULT`、`DEFERRABLE` 族同面，文档的计划期点名拒绝清单与之一致。
- Rationale: 依赖方 ewf 的引用图遍历、环检测与阻塞传播需要递归查询，目前只能在应用层读出边表后内存遍历（ISS69，依赖方 P2）。用户 2026-12-04 裁定依赖方需求全部纳入。故障域与其他阶段无关：改动面在计划层的 CTE 解析与自引用，以及新的递归执行算子；验证走与 SQLite 的差分加真实入口。需要新的递归执行器和计划期对自引用的支持，规模预计与 MS64 窗口函数相当；此前没有评估。2026-12-07 用户裁定 ISS82 并入本阶段，并入依据是用户要求并入已有阶段，拆分信号记在条目里。ISS82 的现状是外键 `MATCH FULL` / `MATCH PARTIAL` 声明由 sqlparser 在解析期以通用 Parse error 拒绝，不达计划期的外键声明校验矩阵；本阶段只处理点名拒绝面，改动面在该校验矩阵及其之前的解析入口，与递归查询同在计划层，验证走真实入口的拒绝结果。两项成果互不依赖，可以分别交付和回退。
- Dependencies: None
- Scope: `WITH RECURSIVE` 的定义与消费，递归部分引用自身；`UNION` 与 `UNION ALL` 两种形态；递归执行纳入每语句查询内存预算与超限失败语义；`EXPLAIN` 输出递归算子；经派生表、JOIN 等既有通道可用；与 SQLite 的差分测试。在需求阶段裁定：`UNION` 去重与循环检测的默认行为；`UNION ALL` 在成环输入上的上限，深度或行数；列类型推断；递归部分内的聚合是否点名拒绝，默认拒绝。外键 `MATCH` 族声明（`MATCH FULL` / `MATCH PARTIAL`）与 `SET DEFAULT`、`DEFERRABLE` 族同面的计划期点名拒绝（0A000、表不创建）；README 与用户文档的计划期点名拒绝清单补上 `MATCH`。显式 `MATCH SIMPLE` 的处置同样在需求阶段裁定，默认与 `FULL`、`PARTIAL` 同面点名拒绝。
- Non-goals: 多个 CTE 相互递归；子查询内与嵌套定义内的 `WITH`；SQLite 特有的用 `ORDER BY`、`LIMIT` 控制遍历顺序的语义；`MATCH FULL` 语义实现（ISS82 的能力面，ISS82 记录当前依赖方无此需求）。
- Stable result: 图遍历、环检测这类递归查询可以在库内完成；`WITH` 的消费面从非递归扩展到递归，之后放开子查询内与嵌套定义内的 `WITH` 以此为落点。外键 `MATCH` 族声明与既有越界形态同面点名拒绝，文档清单与拒绝矩阵一致；之后实现 `MATCH FULL` 语义以此为落点。
- Exit criteria: 锚点部分与递归部分的结果与 SQLite 差分一致，`UNION` 与 `UNION ALL` 两种形态均有覆盖；递归在不动点停止，成环输入有确定结果，递归执行受每语句查询内存预算约束且超限时失败；`EXPLAIN` 输出递归算子，递归查询经派生表、JOIN 等既有通道可用；外键 `MATCH` 族声明在计划期点名拒绝（0A000、表不创建），与 `SET DEFAULT`、`DEFERRABLE` 族同面，README 与用户文档的计划期点名拒绝清单含 `MATCH`
- Related changes: None
- Consumes: ISS69、ISS82
- Split signals: 递归执行需要独立的内存预算与深度限制设计时拆出；循环检测语义需要独立裁定时拆出；与 SQLite 的差分出现需要逐项裁定的分歧时，停止并回报，不扩大范围；`MATCH` 进入计划层需要升级或定制 sqlparser 时拆出，它影响全部语句的解析面；需求阶段裁定要实现 `MATCH FULL` 语义时拆出，改动面进入写路径与目录持久化。
