# MS65 表定义演进

- Status: ready（硬前置 MS66 已交付——completed，收尾合并 `4e82aaf`；2026-12-05 运行状态同步，规划正文不变）
- Outcome: 表定义可以在建表之后演进：已有表能增加和删除 `CHECK` 约束、声明外键、重命名，`ALTER TABLE ADD COLUMN` 能带 `PRIMARY KEY`、`UNIQUE`、`FOREIGN KEY`。约束与外键在全部写入口生效并随库持久化；重命名由一条语句完成，不搬数据；外键与 `ADD COLUMN` 带约束在 MS66 交付的非 INT 键（默认 TEXT）上可用，引用被改名表的视图定义随改名更新。
- Rationale: 依赖方 ewf 的规则版本迁移需要这几项能力，ISS67 与 ISS68 是它的 P0。四项共用验证与诊断边界：改动面在 `ALTER TABLE` 的计划臂、目录约束节与写路径的约束执行，验证走 SQL 语句经真实入口，加关闭重开与语句崩溃边界。外键最重，2026-11-29 分析评为成本高；其余三项有已交付的先例——MS63 的约束持久化与存量行校验、`ADD COLUMN` 与 `DROP COLUMN` 的语句边界持久、`CREATE INDEX` 的回填。四项可以分别验收，合并的依据是用户 2026-12-04 对工作量与里程碑总数的要求，拆分信号留给执行期。硬前置为 MS66：用户 2026-12-04 裁定外键与 `ADD COLUMN` 带约束纳入 TEXT 键，键编码工作提前到 MS66，本阶段在 MS66 交付的键编码上交付。`RENAME TO` 有与 SQLite 的差分对照；`ADD CONSTRAINT` 与 `DROP CONSTRAINT` 在 SQLite 中不存在，没有差分对照。
- Dependencies: MS66
- Scope: `ALTER TABLE ADD CONSTRAINT … CHECK` 与 `DROP CONSTRAINT`，增加时按 PostgreSQL 语义先校验存量行，不满足则报错且表不变；单库外键的声明，父行被删除或更新时的引用检查与处置策略（支持 `RESTRICT`、`NO ACTION`、`CASCADE` 与 `SET NULL`），MVCC 可见性下的引用检查；`ALTER TABLE … RENAME TO …`，目标名已存在时拒绝且零副作用，成功后旧名不存在、新名指向原来的数据与索引，引用该表的视图定义同步更新，失败或崩溃后旧名与新名恰有一个存在；`ALTER TABLE ADD COLUMN` 带 `PRIMARY KEY`、`UNIQUE`、`FOREIGN KEY`，先检查存量行；错误面——删除不存在的约束、增加重名约束、违反时点名约束与值；约束增删、外键与重命名在语句边界持久，关闭重开后保持；计划缓存与 schema 版本失效，与其余 DDL 臂一致；`rtsql schema`、`rtsql dump` 的渲染与 `rtsql restore` 重建后生效；经 `ADD CONSTRAINT` 加入的约束与建表期约束在后续行为上没有差别。外键与 `ADD COLUMN` 带约束的键类型以 MS66 交付的键类型清单为限，含 TEXT；引用被改名表的视图随改名更新定义（用户 2026-12-04 裁定）。在需求阶段裁定：多条语句组成的迁移是否要求在一个显式事务内原子完成，默认不要求。
- Non-goals: 显式事务内的 `ALTER TABLE`，保持点名拒绝；附加库上的 DDL；列重命名与列类型变更；跨库外键；已有表上增删外键、`UNIQUE` 与 `PRIMARY KEY`，约束增删限 `CHECK`；MS66 交付的键类型清单之外的键类型（DECIMAL、BLOB 等）上的主键、唯一键与外键；触发器（I110）。
- Stable result: 表定义在建表后可以演进，外键可用。键相关的部分以 MS66 交付的键编码为基础，含 TEXT；触发器与其他约束种类的增删以此为落点。
- Related changes: None
- Consumes: ISS67、ISS68、I109、I112（余项：ADD COLUMN 带 PRIMARY KEY / UNIQUE / FOREIGN KEY）
- Split signals: 外键的级联策略与 MVCC 可见性需要独立设计时，把外键拆为独立里程碑，重命名与 CHECK 增删先成立；存量行校验或索引回填需要大表设计时拆出；需求裁定多条语句的迁移必须在一个显式事务内原子完成时，把显式事务内 DDL 拆为独立里程碑；MS66 交付的键编码路线不支持外键引用检查所需的等值查找时，停止并回报。
