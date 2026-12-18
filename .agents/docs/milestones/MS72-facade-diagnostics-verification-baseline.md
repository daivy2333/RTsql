# MS72 库门面、诊断与验证基线

- Status: planned
- Outcome: 库对外只承诺窄公开门面并具备可运行示例与版本策略；诊断覆盖库入口且遵守 M22；测试/验证文档与 M19 一致；固定墙钟与固定端口测试不再依赖偶发时序。
- Rationale: 自研 server 编码前需要稳定窄的库 API 与统一错误/诊断入口。审计发现公开面过宽、诊断接线缺口以及测试规则冲突和墙钟依赖，影响接入与回归可信度。
- Dependencies: MS71
- Scope: I119（窄公开门面 Database、Transaction、RowCursor、SqlOutcome、SqlError、Value/ColumnType、IsolationLevel、备份导出类型和调用方操作注册；0.x/1.0 兼容策略；最小示例与 API 文档；双错误类型收敛）；ISS105（库入口诊断绑定、task-local 跨 spawn_blocking 传播、消除违反 M22 的直写日志）；ISS104（按 M19 修订 runbook、诊断测试注释、README 测试命令）；ISS106（将固定 sleep、墙钟和固定端口用例改为同步锚点、注入存储、127.0.0.1:0 或端口 0 等确定性形态，保留真实 OS 锁的合理下界与宽松上界）。
- Non-goals: server 协议、权限与线上观测；服务端性能基准（MS78）；纯拆分巨型文件或层间循环（在自然改动点处理）。
- Stable result: server 与其他宿主可只依赖公开门面接入，诊断与测试验证基线可重复执行。
- Exit criteria: 公开模块边界与门面文档明确，示例可编译运行；诊断覆盖所有声明的库入口且无违反 M22 的直写日志；runbook、README 与测试注释与 M19 一致；ISS106 列出的计时/固定端口用例完成确定性改造并在受影响目标通过；ISS104、ISS105、ISS106 与 I119 处置关闭。
- Related changes: None
- Consumes: I119、ISS104、ISS105、ISS106
- Split signals: 若 task-local 传播需要重做异步运行时或诊断存储，拆出诊断子阶段；公开门面收窄若影响超过一个内部模块兼容面，先冻结门面清单再实施。
