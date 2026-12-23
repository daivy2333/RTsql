# tasks — 任务与里程碑路线

路线叙述、依赖关系图、平衡与拆分审计，以及与 change 的同步规则。Milestone 条目各自成文于 `.agents/docs/milestones/`，运行状态由 `docs-maintainer` 按用户指令同步；路线结构由 `milestone-planner` 规划与调整。进行中、待办与阻塞由各 `MSxx` 的 Status 与活跃 change 表达，完成叙事只写在对应 `MSxx` 的 Status 一处。

## 路线叙述

初版后统一路线：2026-09-24 规划；2026-10-01 用户批准重排（功能补齐前置、性能优化殿后独立，均无硬前置，编号与执行序无关）；2026-10-19 用户批准底层设计批 MS30–MS32 前置。2026-10-23 性能批 MS22 退出本图、退回 improvements（候选见 `.agents/memory/improvements/`）；MS45–MS60 已完成。2026-11-29 用户新增 MS61–MS62，均无硬前置，建议序 MS61 在前。2026-12-01 用户新增 MS63–MS64，均无硬前置，建议序 MS63 在前；I107 与 I102 先做只读评估，结论作为下一批路线输入。2026-12-04 用户新增 MS65–MS68，纳入依赖方 ewf 全部 7 条能力需求：ISS67、ISS68、I109 与 I112 余项组成 MS65；I107 组成 MS66；ISS69 组成 MS67；ISS70 与 I103 的冲突检测部分组成 MS68；ISS71 经实跑确认已由 MS60 交付，不立项。建议序 MS66 → MS65 → MS67 → MS68：用户 2026-12-04 裁定 MS65 的外键与 ADD COLUMN 带约束纳入 TEXT 键，键编码提前到 MS66，MS66 成为 MS65 的硬前置；MS67/MS68 仍无硬前置，序自由；I107 改为随 MS66 立项，取代与 I102 同批只读评估，I102 的只读评估保留。2026-12-05 依赖方登记库模式 `dump`/`restore` 入口（ISS72），用户裁定并入 MS66（同属 `dump`/`restore` 工具面、共用往返验证，且是四个未完成阶段里唯一开工的，交付最早）。2026-12-07 用户裁定 ISS82（外键 `MATCH` 族声明计划期点名拒绝）并入 MS67（同在计划层，只取点名拒绝面，`MATCH FULL` 语义列为非目标）。

2026-12-18 用户依据 `.agents/analysis/2026-12-15-product-direction-and-server-protocol.md` 与 `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md` 调整产品方向：RTsql 为开源通用异步关系型数据库，嵌入式库 API、CLI、自研 server 三入口共享同一引擎；不预设应用场景，不以上线服务或商业分发为目标，不按最小集合裁剪，已列方向最终都做，分发后置；放弃 PostgreSQL/MySQL 线协议、SQL 方言与系统表兼容，旧 PG/JSON 服务退役；自研 server v1 使用 HTTPS + HTTP/JSON、NDJSON 流式结果，多库注册表、用户/角色/库表列权限、TLS、基本审计、显式会话/事务句柄（TTL、取消、幂等），管理面停写备份与格式升级，行级安全后置；库 API 1.0 前只承诺窄公开门面；文件格式建立代际兼容与升级合同。同日批准新增 MS69–MS81：MS69 默认隔离与并发写正确性（用户选定方案 C 真实 RepeatableRead）；MS70 事务终局、持久化与取消合同；MS71 显式事务 DDL 与错误合同（用户选定完整可回滚 DDL）；MS72 库门面、诊断与验证基线；MS73 存储与加密畸形输入边界；MS74 导出、备份与格式代际兼容合同；MS75 自研 Server 协议、会话事务与旧协议退役；MS76 服务端身份、权限与传输安全；MS77 多库注册表、管理面与在线备份；MS78 服务端与组件性能基准基线；MS79 临时表；MS80 触发器；MS81 跨进程多写者。2026-12-17 审计问题登记为 ISS87–ISS106；原 I115–I120、I110、I111、I114 与 I101 服务端余项按对应阶段纳入；I121 复制/高可用、I102、I113、I103 并行部分与分发发布等留在 D-candidates。

2026-12-20 用户 goal 指令授权新增 MS82–MS97：依据 `.agents/analysis/2026-12-20-lean-formal-verification-applicability.md` 与用户三项前提（`formal/` 引入 Mathlib；契约模型 + 定理 + 差分/属性测试对齐；先做模块适用性评估再排期），将 13 个模块的 Lean 形式化验证排入路线。分层：MS82 先行建立 `formal/` 工作区与 `Formal.Shared` 共享契约层（单负责人、无硬前置，ready）；其余按模块分组并行：MS83 纯函数与决策（Result/TableStats/Diagnostics/Cli），MS84 导出恢复（依 MS74），MS85 解析规则核，MS86–MS87 执行器语义内核与高级算子/写路径，MS88/MS93 存储格式编解码与 BTree/页可见性（依 MS73/MS74），MS89/MS92 WAL 编解码与 checkpoint/恢复协议（依 MS73），MS90–MS91 事务可见性与会话、组提交两阶段协议，MS94 网络纯编解码与映射（依 MS75 协议定稿与旧协议退役）；MS95 数据库写闸门与备份前置、MS96 管道入口决策与错误合同为跨模块协调器，MS97 全量 `lake build` 与全模块对齐映射收口。除 MS82 ready 外新增条目因前置未收尾均为 planned；MS68/MS69（及 MS70/MS71）合并会改变 Transaction/Database/Pipeline 契约基线，条目已写明重定基线前置。ISS107（Value 相等/哈希不一致）修复由本 Lean change 的专门 Iteration 承载（M23）；MS82 消耗 ISS107 并冻结共享 `Value` 契约为修复后语义（IEEE 相等、-0.0 哈希归一 +0.0、NaN Eq 自反性例外显式假设），MS86/MS87 的相等/去重/分组建模同用此基线。MOD01/02/06/07 等抽象状态机只声明「模型在假设范围内满足定理 + 场景测试对齐」，不声称实现已验证；各里程碑 Exit criteria 写明受影响目标局部 `lake build Formal.<Module>`、Rust 对齐测试按 M19 分批（每批 `--test-threads=1`、批间串行）；完整 `lake build` 属全量验证，须取仓库级锁 `<git-common-dir>/full-test.lock` 并按项目 Runbook 等待策略执行。

2026-12-20 Lean 路线落点：MS82（`formal/` 工作区与 `Formal.Shared`）与 MS83（`Formal.Result`/`Formal.TableStats`/`Formal.Diagnostics`/`Formal.Cli`）已在 change `2026-12-20-lean-formal-verification` 分支交付并 accepted（提交 `5d42115`、`f0bb985`），尚未合并 master，MS 状态保持 active；MS85 Iteration 004 已过 Gate 2 置 ready，无外部阻塞前置；MS84 因 MS74 未合并与 ISS96/ISS97/ISS98 open 处于 draft 阻塞，解阻按 Replan Cycle 协议重定基线后再过 Gate 2。外部前置映射（MS68/69/70 → Iteration 009–011/014/015、MS71 → Iteration 015、MS73 → Iteration 007/008、MS74 → Iteration 003/007、MS75 → Iteration 013）以 change 的 `tasks.md` 为权威，本文件不复制。

<!-- arc: 1bcb203 --> MS69 完成叙事已归档 (2026-12-21)：change `2026-12-21-ms69-default-isolation-concurrency` 收尾并合入 master，MS70 硬前置已满足；归档条目原文见 `git show 1bcb203:.agents/docs/milestones/MS69-default-isolation-concurrency.md`。
<!-- arc: 5a83b9c --> MS70 完成叙事已归档 (2026-12-23)：change `2026-12-21-ms70-transaction-durability-cancellation` 收尾并合入 master（MS69 → MS70 链闭合，MS71 仍 planned、本次不立项）；归档条目原文见 `git show acd3d4e:.agents/docs/milestones/MS70-transaction-durability-cancellation.md`。

## 依赖关系图

```
MS23 约束面 ──(唯一索引/约束语义)──→ MS24 写面
MS23 ──(索引基建)──→ MS21 DDL/二级索引
MS18 one-shot 性能 ──(checkpoint 策略面)──→ MS26 运行形态 ──(存储后端)──→ MS27 存储演进
MS25 SQL 读面 · MS20 ATTACH 跨库（独立，序自由）
MS30 语义绑定层 ──(绑定结果/参数定型输入)──→ MS31 类型化 API
MS32 执行资源契约（无硬前置，建议序 MS30 后避开 JOIN 同面并发改动）
全部功能带（MS28/MS29/MS20-T02/MS27）──→ 底层设计批（MS30–MS32，2026-10-19 批准）
MS33 持久化失败与 DROP 边界（无硬前置）──→ MS34 取消与事务收尾 ✓
MS33 ──→ MS35 空闲页跨重启复用
MS33 ──→ MS36 历史库与 dump 兼容
MS37 缺陷台账收口（无前置）──→ MS38 索引键编码与字符串索引 ──→ MS39 组合索引与范围访问
MS40 Join 算法补全与 ADD COLUMN 目录面两条缺陷（无硬前置；Join 与 ISS39、ISS40 分 change；建议序 MS37 后）
MS41 构建与兼容验证基线 ✓（macOS 未运行，用户决定不再等待）
MS42 可组合模块边界 ✓ ──→ MS43 异步服务状态协作 ✓ ──→ MS44 统一分级诊断 ✓
MS45 主命令 profiling 不再因索引扫描中止 ✓（无前置）
MS46 无键行版本链进入 GC ✓（无前置）
MS47 类型化批量写入入口的去留 ✓（无前置；建议序 MS45、MS46 之后）
MS48 模块边界与会话通道收口 ✓（无前置）
MS49 诊断上报与比较指标 ✓（无前置；建议序 MS48 后）
MS50 结果消费与值类型 ✓（无前置）
MS51 查询代价与 JOIN 重排 ✓（无前置）
MS52 撕裂树与跨进程访问的去留 ✓（无前置）
MS53 复制、分配与行锁 ✓（无前置；建议序 MS49 后）
MS52 ──→ MS54 脏页批量写与 I/O 后端 ✓
MS55 索引页空间与锁 ✓（无前置；建议序 MS52 后）
MS56 加密库伴生文件的机密性 ✓（无前置）
MS57 加密库的密钥缓存与输入通道 ✓（无前置；建议序 MS56 后）
MS58 命令行长会话 ✓（无前置）
MS59 网络服务会话 ✓（无前置；建议序 MS58 后）
MS60 跨文件一次提交与调用方操作 ✓（无前置；建议序 MS58、MS59 后）
MS61 建表声明可信与系统表可查询 ✓（无硬前置；建议序在 MS62 之前）
MS62 停写备份与单写者守卫 ✓（无硬前置）
MS63 声明式 CHECK 约束 ✓（无硬前置；建议序在 MS64 之前）
MS64 窗口函数 ✓（无硬前置）
MS66 非 INT 键编码 ✓（无硬前置；MS65 的硬前置）
MS65 表定义演进 ✓（硬前置 MS66）
MS66 ──(键编码与非 INT 键基础)──→ MS65
MS67 递归查询与外键 MATCH 声明点名拒绝 ✓（无硬前置）
MS68 可串行化隔离 ✓（无硬前置）
MS68 ──→ MS69 默认隔离与并发写正确性 ✓ ──→ MS70 事务终局、持久化与取消合同 ✓ ──→ MS71 显式事务 DDL 与错误合同 ──→ MS72 库门面、诊断与验证基线
MS73 存储与加密畸形输入边界（无硬前置）· MS74 导出、备份与格式代际兼容合同（无硬前置）
MS70 ──→ MS75 自研 Server 协议、会话事务与旧协议退役
MS71 ──→ MS75
MS72 ──→ MS75
MS75 ──→ MS76 服务端身份、权限与传输安全
MS74 ──→ MS77 多库注册表、管理面与在线备份
MS76 ──→ MS77
MS75 ──→ MS78 服务端与组件性能基准基线
MS76 ──→ MS78
MS77 ──→ MS79 临时表 ──→ MS80 触发器
MS74 ──→ MS81 跨进程多写者
MS77 ──→ MS81
MS82 Formal 工作区与共享契约层（无硬前置）
MS82 ──→ MS83 纯函数与决策模块形式化
MS82 ──→ MS84 导出恢复渲染与前置契约 · MS74 ──→ MS84
MS82 ──→ MS85 解析规则核
MS82 ──→ MS86 执行器语义内核 ──→ MS87 执行器集合、窗口、递归与写路径约束门
MS82 ──→ MS88 存储格式与编解码契约 · MS73 ──→ MS88 · MS74 ──→ MS88
MS82 ──→ MS89 WAL 记录与位点编解码 · MS73 ──→ MS89
MS82 ──→ MS90 事务可见性与会话状态机 · MS68/MS69/MS70 ──→ MS90
MS82 ──→ MS91 组提交两阶段协议 · MS89/MS90 ──→ MS91
MS82 ──→ MS92 WAL Checkpoint 与恢复状态机 · MS89/MS91 ──→ MS92
MS82 ──→ MS93 存储 BTree 与页可见性 · MS88/MS90 ──→ MS93
MS82 ──→ MS94 网络协议纯编解码与映射 · MS75 ──→ MS94
MS82 ──→ MS95 数据库写闸门与备份前置 · MS68/MS69/MS70/MS90/MS91 ──→ MS95
MS82 ──→ MS96 管道入口决策与错误合同 · MS68/MS69/MS70/MS71/MS85/MS88/MS90 ──→ MS96
MS83/MS84/MS85/MS87/MS92/MS93/MS94/MS95/MS96 ──→ MS97 Formal 全量构建与对齐收口
```

## 平衡与拆分审计

- 每阶段保持一个可独立验收的稳定结果：功能批（MS18–MS29）、底层设计批（MS30–MS32）、持久化与写面（MS33–MS36）、查询与索引（MS37–MS40）、构建与模块边界（MS41–MS48）、诊断与性能定向优化（MS49–MS55）、加密（MS56–MS57）、长会话与服务入口（MS58–MS59）、跨文件提交（MS60）、SQL 声明可信（MS61）、备份与写事务守卫（MS62）、声明式约束（MS63）、窗口函数（MS64）。
- 已完成的性能阶段均为「先测量再决定」：MS52–MS55 的结论包含「保留原实现」这一合法结局，后续阶段不得把未证实的收益算进自己的范围。
- MS58–MS60 按入口与故障域拆分：命令行长会话（CLI 层）、网络服务会话（协议与连接生命周期）、跨文件提交（持久化协议）。三者可用同一组附加库回归面相互验证，但不合并为一个里程碑。
- I097（io_uring 建环复用）不重开 MS54 的比较；I098/I099 同属 MS60，因为调用方操作要加入同一次提交。
- MS61–MS62 按 SQL 层/运行层拆分：MS61 承载 ISS50–ISS53、I104、I105（共用计划层建表声明与目录读写，验证面为 SQL 经真实入口）；MS62 承载 I101 与单写者守卫复现（验证面为真实文件、真实进程与并发）。五项均可独立验收，合并为两个是用户 2026-11-29 的数量要求，拆分信号记在条目里；两个里程碑都不承担旧库文件兼容（当前无在用库）。
- MS63–MS64 按写路径声明约束与读面分析能力拆分：MS63 承载 I108 与 I112 的 CHECK 部分（建表声明、目录持久化与写入校验，验证面为写入结果与报错）；MS64 承载 I106（计划层聚合解析与读面执行，验证面为与 SQLite 查询结果差分）。两者无代码依赖，合并成一批是用户 2026-12-01 的裁定（两个里程碑），拆分信号记在条目里；I112 其余部分等 I107、I109；I107 与 I102 工作量未估算，先做只读评估，不设里程碑。
- MS65–MS68 按故障域划分，承载 ewf 全部 7 条能力需求：表定义演进（DDL 目录与写路径约束）、非 INT 键编码（索引与磁盘格式）、递归查询（查询计划与执行）、可串行化隔离（事务与快照）。用户 2026-12-04 裁定依赖方需求全部纳入且总数控制在 3–4 个；7 条落在 4 个故障域（保持边界的最少数量），MS65↔MS66 有键编码硬依赖，其余两两独立；MS65 合并四项可分别验收能力，拆分信号记在条目里。I112 余项并入 MS65，I103 行级冲突检测并入 MS68，与所在阶段共用机制；ISS71 经实跑确认已由 MS60 交付，不立项；纳入 MS68 需修订 MVCC 可见性「Serializable 非目标」表述（原 M10，2026-12-04 归档），用户批准 MS68 即同意修订。2026-12-04 用户裁定 MS65 外键与 ADD COLUMN 带约束纳入 TEXT 键，键编码提前到 MS66，MS66 成为 MS65 硬前置，建议序改为 MS66 → MS65；两者各自仍只形成一个阶段成果，不合并、不拆分。2026-12-05～06 执行期，建表首列 UNIQUE 登记修正、目录变长更新提交点刷盘 torn-flush 修复、深层 CHECK 表达式深度上限三个缺陷按用户指令并入 MS65 的 change，以新增 Iteration 承载（任务编号顺延不重排，收口 Iteration 依赖全部），不另立里程碑。
- ISS72（库模式 `dump`/`restore` 入口）并入 MS66，不另立阶段：用户 2026-12-05 裁定它与 MS66 同属 `dump`/`restore` 工具面、共用往返验证，随四个未完成阶段中唯一开工的 MS66 最早交付；MS66 由此承载键编码与库模式工具入口两项成果，并入依据是用户要求并入已有阶段，拆分信号记在条目里。

- ISS82（外键 `MATCH` 族声明计划期点名拒绝）并入 MS67，不另立阶段：用户 2026-12-07 裁定它与 MS67 同在计划层，改动面为外键声明校验矩阵及其之前的解析入口，验证走真实入口拒绝结果；现状 `MATCH` 声明由 sqlparser 在解析期以通用 Parse error 拒绝，不达计划期。处理范围只取点名拒绝面，`MATCH FULL` 语义列为 MS67 非目标（其改动面涉及外键门 NULL 豁免、写入口与目录持久化，属已完成 MS65 的故障域；ISS82 记录依赖方当前无此需求）。递归查询与 `MATCH` 点名拒绝互不依赖，可分别交付和回退；并入依据是用户要求并入已有阶段，拆分信号记在条目里。

- MS69–MS81 按 2026-12-17 审计阶段建议与故障域划分，承载 2026-12-15 方向与审计缺陷：MS69 单独承载默认隔离与 ISS85/ISS86/ISS87（方案 C 翻转既有基线，需独立）；MS70 聚合事务终局、持久化、取消、写闸门与 BufferPool（同一集成结果）；MS71 承载用户选定完整可回滚 DDL 与 SQLSTATE/错误脱敏（拆分信号在条目中）；MS72 聚合公开门面、诊断与验证基线；MS73/MS74 按畸形输入资源边界、导出/备份/格式兼容拆为两个独立故障域（无硬前置，可与 P2a 并行）；MS75–MS78 按协议与会话事务、身份权限安全、多库管理面、性能基准拆分（基准独立，避免测量与功能交付混同）；MS79–MS81 按临时表、触发器、跨进程多写者拆分（后两者需先做设计验证）。依赖边见依赖关系图，无环且所有编号存在。

- MS82–MS97 是 2026-12-20 goal 授权的 Lean 形式化验证路线，依据 `.agents/analysis/2026-12-20-lean-formal-verification-applicability.md` 与用户三项前提。按模型形态与故障域分组：MS82 先行共享工作区/共享契约且单负责人；MS83 合并 Result/TableStats/Diagnostics/Cli 四个纯函数与决策小模块，共用固定向量与属性测试形态，各保留独立 `Formal.<Module>` 目标，拆分信号记在条目；MS84 导出恢复依赖 MS74；MS85 解析规则核独立；MS86–MS87 分执行器语义内核与高级算子/写路径两阶段；MS88–MS93 分离存储格式编解码与 BTree/页可见性，MS89–MS92 分离 WAL 编解码与 checkpoint/恢复协议，MS90–MS91 分离事务可见性/会话与组提交协议，各阶段可独立构建验收作为检查点；MS94 网络薄面等 MS75 协议定稿与旧协议退役后建模；MS95/MS96 为跨模块协调器；MS97 在仓库级全量锁下完成全量 `lake build` 与全模块对齐映射收口。依赖无环且编号均存在；MS68/MS69/MS70/MS71/MS73/MS74/MS75 为相关基线前置；每条里程碑写明局部构建、全量锁与 M19 分批串行验证。MOD01/02/06/07 只声明模型在假设范围内满足定理 + 场景测试对齐，不声称实现已验证。ISS107 修复由 Lean 实施 change 的专门 Iteration 承载（M23）；MS82 与 MS86/MS87 的 Consumes 包含 ISS107，MS82 冻结共享 `Value` 契约时以修复后语义为准。
- Lean 形式化验证路线（MS82–MS97）按模型形态与故障域分组（理由见上一条），暂停/恢复约定：依赖未合并里程碑的迭代保持 draft 阻塞，前置合并后按 Replan Cycle 协议重定基线再过 Gate 2 才进入 Act；`formal/` 与 ISS107 修复随 change `2026-12-20-lean-formal-verification` 合并进 master 时，再同步 `formal/` 的模块条目、受影响模块边界与 SNAPSHOT，并同步对应里程碑状态。

<!-- arc: a61891f --> 11 段已归档 (2026-10-20)：MS18-MS21、MS23-MS29 已完成里程碑段（用户指令「做完了的不管时间长短也都进行归档」；MS22/MS30-MS32 planned 保留；各段 Status/Outcome/Scope 原文经 git show a61891f:.agents/docs/tasks.md 取回）

<!-- arc: 4190580 --> 「最近完成」段已归档 (2026-10-20)：2026-09-25～2026-10-15 十九批完成记录（用户指令「最近完成也可以清理，没必要保留」；各批原文经 git show 4190580:.agents/docs/tasks.md 取回，权威记录在各归档 change carrier；完成状态摘要见各 `MSxx` 的 Status 与「依赖关系图」的 ✓ 标记）
<!-- arc: 0a08b14 --> 7 段已归档 (2026-10-25)：MS30 / MS31 / MS32 / MS33 / MS34 / MS35 / MS36 已完成里程碑段（用户指令「把已经做完的ms和issue，I条目等等都归档了吧，直接做就行」；MS22 superseded 保留；MS30–MS33 的完成态原文经 git show 0a08b14:.agents/docs/tasks.md 取回；MS34–MS36 的完成态原文自 0a08b14 之后进入工作区，随本次归档所在提交以 diff 形式可取回——git show <该提交> -- .agents/docs/tasks.md；完成摘要仍见各 `MSxx` 的 Status 与「依赖关系图」的 ✓ 标记）

<!-- arc: 08e474c --> 9 段已归档 (2026-10-30)：MS22（superseded，退回 improvements）/ MS37 / MS38 / MS39 / MS40 / MS41 / MS42 / MS43 / MS44（MS37–MS44 于 2026-10-26～2026-10-30 全部 completed，对应 change 已归档；用户指令「把已经做完的、排期的、关闭的都清理归档一下」；段原文经 git show 08e474c:.agents/docs/tasks.md 取回；完成摘要仍见各 `MSxx` 的 Status 与「依赖关系图」的 ✓ 标记）

<!-- arc: 6ad789a --> 5 段已归档（2026-11-18，按新规范移除文件级状态段与路线叙述）：顶部「最后更新」摘要、「路线图结构」段、「D-candidates」段、「长期方向」段、依赖关系图后的执行序叙述段，以及「进行中」「已承诺待办」「阻塞」三段，全文见 `git show 6ad789a:.agents/docs/tasks.md`。

<!-- arc: 2026-11-28-init-upgrade --> MS45–MS60 条目已拆为 `.agents/docs/milestones/MS45-*.md` 至 `MS60-*.md`（2026-11-28 按新规范迁移，正文迁入条目文件，本文件只留路线叙述、依赖图、审计与同步规则）。

## D-candidates

- I121 复制与高可用：待自研 server 单进程多用户稳定、备份/恢复/升级合同成立及跨进程多写者设计验证后再评估；当前不设里程碑。
- I102 WAL 分段：待增量备份、时间点恢复或连续归档需求成立时重评。
- I113 用户自定义语法：待真实下游需求出现，先验证现有 `CALL` 是否足够。
- I103 进程内并行多写者（并行写部分）：待真实并发写负载数据与读写集/冲突机制明确后重评。
- 行级安全：在用户、角色与权限基线（MS76）完成后按需求评估，不进入第一版。
- 分发与发布相关工作（I051 CI、I052 GitHub Releases、I053 crates.io）与 I058 man 页：功能面成形后再启动，继续后置。
- 可维护性债务（巨型文件、层间循环、公开测试钩子与死代码）：不单独开纯拆分 change，在自然改动点处理。

## 与 change 的同步规则

- 已批准的 change 在 `.agents/changes/` 中管理；change 收尾（Review Result 为 `accepted`）后，`docs-maintainer` 将结果同步到对应 milestone 的 Status 与 Related changes。
- milestone 的成果、稳定基线、依赖调整由 `milestone-planner` 执行；本文件不保存未批准想法。
- 已完成 change 的全文保留在 git 历史中（收尾合并提交的第二父），不在工作区重复保留。
- **MSxx 编号与状态取值**：按 `milestone-planner` 技能的 `milestone-template.md` 执行——编号递增且不复用已删除编号，状态枚举为 `planned`/`ready`/`active`/`completed`/`superseded`，阻塞由所属 change 的 Cycle 状态承载，MS 层不设 `blocked`。
- 实施单位是 change：每个 change 内按 Iteration 与 Cycle 组织任务，任务编号在 change 的 `tasks.md` 与 Cycle 文件中分配，不在本文件登记。
