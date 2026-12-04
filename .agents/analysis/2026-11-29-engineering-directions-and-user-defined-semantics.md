# 后续工程方向、用户定义语义与依赖本地化

> Snapshot: [SNAPSHOT](../docs/SNAPSHOT.md)
> Captured revision: 9ae2a73（首轮，master，工作区干净）；修订复核 revision: 8d4474d（2026-11-29 同日第二次修订，行号锚点与状态表述按此复核）
> Captured at: 2026-11-29
> See also: [后续工作的优先级与依赖分析](future-work-priority-and-dependencies.md)、[跨文件提交协议](cross-file-commit-protocol.md)、[多文件所有者提交分析](multi-file-owner-commit.md)

2026-11-29 会话的产出：四个改进方向（增量热备、多写并发、sqlparser 依赖本地化、单写者守卫）的依据与排序；一个用户提出的新方向（用户定义语义与可组合操作）的可行性评估；RTsql 相对标准数据库的功能面清点与点名拒绝面清单；以及每一条点名拒绝的放开成本评估。同日第二次修订按 `8d4474d` 复核，纠正了错漏与矛盾，改动清单见文末[修订记录](#修订记录)。

决策汇总：

| 决策 | 内容 | 落点 |
|---|---|---|
| 增量热备 | 走停写备份路径：停写 → 强制 checkpoint → 记 lsn 作 manifest → 拷 `.db` → 恢复写。停写覆盖到拷贝结束，`.wal` 没有新增记录，不需要拷 WAL 和校验 lsn 连续。同批交付备份验证入口。触发入口按三种打开者分别定义，`serve` 目前没有入口 | A 档，停写形态无外部依赖；`serve` 入口待定 |
| 单写者守卫 | 先写并发 `begin` 的复现测试，按实际后果定守卫形态；`RowLockTable` 接线或删除。守卫与多写 L2 是同一问题的两种答案（拒绝或排队），先定语义 | A 档；形态待复现结果 |
| sqlparser | 不 fork、不改源码，两条理由不变。语义 IR 隔离层原先被定为「约束表达式持久化」的前置，该前提已修正：约束表达式按视图先例存 SQL 文本，不需要 IR 序列化。IR 隔离层改为触发式，触发前用升级演练测试兜住 | 原判 A 档「做」；建议本轮不做，待确认 |
| 依赖本地化 | 基础零件类不 fork；语义实现类按"是否有 IR 层无法表达的语义需求"评估 | 判据见"依赖本地化" |
| 多写 | 先做 L2（进程内写者闸），排在 MS60 收尾之后；L3 等真实并发写负载数据。MS60 已于 2026-11-29 收尾，L2 的前置已满足 | B 档 / C 档 |
| 用户定义语义 | Level A 按 MS60 Iteration 004 的七条完成定义交付，已随 MS60 交付（2026-11-29）；Level B（语法扩展）暂不做 | 已交付 |
| CHECK 约束 | 走声明式版（catalog 存约束表达式），不走去操作版。理由见"CHECK 约束的两版取舍" | 待排期 |
| 点名拒绝 | 多数保持拒绝；可低成本放开的有四类，逐条见"点名拒绝的放开评估" | 待决 |

本文只提供决策依据，不创建实施任务、不改变现有路线或条目状态，也不替任何候选定义行为合同。

## 目标与范围

本次回答十四个问题：

1. 增量热备当前缺什么，可行路径有哪几条？
2. 多写并发在现有代码上缺哪几块？
3. sqlparser 是否值得本地化改源码？
4. 依赖本地化的一般判据是什么？
5. 用户设想的"用户定义语义"机制在现有路线里是什么位置？
6. "像原生语法一样解析"这一层具体要做什么、成本落在哪里？
7. 定义的生命周期与所有权如何落地？Rust 侧有什么陷阱？
8. 命名冲突如何解决？`$` 前缀是否可用？
9. 多库附加时的名称解析规则是什么？
10. 相对标准数据库，RTsql 已有哪些功能、还缺哪些？
11. 现有"点名拒绝"面覆盖哪些能力，分几条通道？
12. 每一条点名拒绝放开的技术障碍与成本是什么？
13. 这一轮做到什么程度最好，停止条件是什么？
14. 缺口按什么顺序补？

范围限于 RTsql 单仓库。复用本次会话已读的项目规则、路线、里程碑、活跃 change、I098/I099 条目，以及定向读取的解析层、事务层、WAL 层、备份 runbook、依赖清单、键编码与 planner 拒绝面。性能结论来自本次实际运行的基准，其余为静态核对。

**未做**：没有实现任何代码，没有运行产品测试、fmt 或 clippy，没有重新测量除 `pipeline_stages_bench` 以外的基准，没有设计操作注册表的 API 签名。第二次修订只做了只读核对（`grep`、`git log`、读源码片段），同样没有运行测试、基准、fmt 或 clippy。

## 路线总览

排序不是串行队列。技术前置、建议先后与启动条件分别说明。

| 方向 | 档位 | 前置 | 本轮做不做 | 完成定义所在节 |
|---|---|---|---|---|
| 增量热备（停写备份） | A | 无外部依赖；`serve` 触发入口待定 | 做 | [增量热备](#增量热备) |
| 备份可验证性 | A | 与热备同批 | 做 | [增量热备](#增量热备) |
| 孤儿 `.wal` 检测 | A | 与热备同批 | 做 | [增量热备](#增量热备) |
| 单写者显式守卫 | A | 并发 `begin` 的复现测试 | 做（先复现，后定形态） | [多写并发](#多写并发) |
| `RowLockTable` 处置 | A | 与守卫同批 | 做 | [多写并发](#多写并发) |
| sqlparser 语义 IR 隔离层 | A | 无 | 原判「做」；前提修正后建议不做，待确认 | [依赖本地化](#依赖本地化) |
| 可查询系统表 | A | 无 | 做 | [功能缺口清单](#功能缺口清单) |
| 用户定义语义 Level A | A | MS60 Iteration 004，已交付 | 已交付 | [用户定义语义](#用户定义语义) |
| 多写 L2（进程内写者闸） | B | MS60 收尾，已完成 | 不做 | [多写并发](#多写并发) |
| WAL 分段化 | B | 排在热备之后 | 不做 | [增量热备](#增量热备) |
| 序列 / 自增 | B | 无 | 可做，低优先 | [点名拒绝的放开评估](#点名拒绝的放开评估) |
| 触发器 | B | MS60 Iteration 004，已交付 | 不做 | [点名拒绝的放开评估](#点名拒绝的放开评估) |
| 键编码（变长键 B-Tree 或哈希键 + 碰撞检测） | 未定档 | 工作量未估算 | 未定 | [点名拒绝的放开评估](#点名拒绝的放开评估) |
| 窗口函数 `OVER` | 未定档 | 工作量未估算 | 未定 | [点名拒绝的放开评估](#点名拒绝的放开评估) |
| 多写 L3（行级冲突检测） | C | 需先有 L2 + 真实负载数据 | 不做 | [多写并发](#多写并发) |
| 依赖本地化改源码 | C | 出现 IR 层无法表达的语义需求 | 不做 | [依赖本地化](#依赖本地化) |
| 用户定义语法 Level B | C | 应用侧出现无法表达的领域语义 | 不做 | [用户定义语义](#用户定义语义) |

## 增量热备

推荐路径是停写备份：从强制 checkpoint 到拷贝结束一直停写。它交付的是全量基准备份，不是增量；真增量以 WAL 分段化为前提，见本节末。

### 现状事实

| 事实 | 位置 | 对方向的影响 |
|---|---|---|
| 备份边界实测矩阵：干净关闭后只拷 `.db` 完整；**未 checkpoint 态只拷 `.db` 得 1 行（真值 938 行）且打开无报错**；成对拷 `.db`+`.wal` 完整；只重命名主文件则尾部丢失且孤立 `.wal` 被静默忽略 | [file-pair-backup-boundary.md](../runbooks/file-pair-backup-boundary.md)（2026-09-26 实测，master @ bc1d18d） | 运行中单文件拷贝是静默残缺，不是可用热备；热备必须成对或有更强机制 |
| 该矩阵是"先快照两份再测"，未覆盖"先拷 `.db`、拷 `.wal` 期间数据库继续写"的竞态 | 同上，适用范围与步骤 4 | 成对拷贝本身非原子；撕裂 WAL 对 replay 的结果未定义 |
| WAL 是单个持续增长文件，checkpoint 时 `rewrite_truncate` 原地截断；`src/wal/` 无 segment / rotate / archive 概念 | `src/wal/writer.rs`、`src/wal/buffer.rs`、`src/wal/checkpoint.rs` | 真增量（只传新 segment）缺 WAL 分段化这一前提 |
| 恢复入口打开库后自动重放 WAL；`.checkpoint` 携带 lsn（明文 24B / 加密 56B） | `src/wal/recovery.rs:662` `recover`、`src/wal/checkpoint.rs` | base image + WAL 尾巴是合法可打开的库；缺的是备份编排，不是文件格式 |
| 结构完整性校验已存在 | `src/storage/integrity.rs` `check_integrity` | 备份可验证性可直接复用，不需新建校验机制 |
| CLI 有 `dump` / `restore` / `checkpoint`，无 `backup` 子命令 | `src/cli/mod.rs:143-245` | 现存备份路径只有逻辑导出与 checkpoint；冷备靠手工拷文件 |
| 读写打开持独占文件锁，只读打开持共享锁 | `src/storage/file_storage.rs:254`、`:429` | `serve` 运行期间，另一个进程无法打开库做 checkpoint；备份必须由持有库的进程触发 |
| SQL 层没有 `CHECKPOINT` 语句；checkpoint 只由 CLI 子命令、lib API `checkpoint()`、自动水位和 `close()` 触发 | `src/parser/` 无 `Statement::Checkpoint`；`src/cli/mod.rs:189` | 经网络连接的客户端无法请求 checkpoint |

### 可行路径

| 路径 | 机制 | 停写 | 代码量 | 外部依赖 |
|---|---|---|---|---|
| 停写备份（原称 pg_basebackup 式） | 停写 → checkpoint → 拷 `.db` → 恢复写 | 覆盖到拷贝结束 | 小 | 无 |
| 在线备份（不停写） | 备份模式 + 起点标记 + 备份期间的 WAL 尾巴 | 否 | 未估算；先要有稳定的 WAL 段 | 无 |
| 在线页级 COW 快照 | `.db` 引入双槽 commit slot，拷贝时切换 | 否 | 大（改文件格式 + 迁移） | 无 |
| 文件系统快照 | btrfs / ZFS / LVM snapshot | 否 | 极小 | 依赖 FS |
| 逻辑热备 | 已有 `dump` / `restore` | 否 | 零（已有） | 无，但慢且丢物理布局 |

推荐停写备份作默认路径：实现要点是停写、强制一次 checkpoint、记录 `.checkpoint` 的 lsn 作 manifest、拷 `.db`、恢复写。它与 pg_basebackup 的差别在停写：pg_basebackup 不停写，靠 WAL 段保留或流式传输补齐备份期间的写入（[PostgreSQL 文档](https://www.postgresql.org/docs/current/app-pgbasebackup.html)）；RTsql 的 WAL 是单个原地改写的文件（`src/wal/writer.rs:207` `rewrite_truncate`），不停写就没有稳定的 WAL 段可拷，所以停写必须覆盖到拷贝结束。停写期间 `.wal` 没有新增记录，原方案里的「拷 `.wal`、校验两端 lsn 连续」没有对象。文件系统快照在支持的机器上零代码且更优。README 与 runbook 当前把 `dump` / `restore` 列为"首选备份路径"，这个措辞误导——逻辑导出在几十万行的库上比拷文件慢一个数量级，它是跨版本迁移手段，不是日常备份手段。

WAL 分段化（固定大小 segment + 归档目录）是真增量的前提，排在热备路径之后。

### 触发入口

停写和 checkpoint 必须由持有库的进程执行。三种打开者各自的入口：

| 打开者 | 入口 | 现状 |
|---|---|---|
| 嵌入式调用方（lib） | 应用在进程内停写、调用 `checkpoint()`、拷贝，或由新增的进程内备份 API 完成 | 没有备份 API |
| 命令行（库没有被其他进程打开） | `rtsql backup` 子命令：打开库、checkpoint、拷贝 | 子命令未实现 |
| `rtsql serve` | 只能在 serve 进程内触发：外部进程被独占锁挡住，SQL 层没有 `CHECKPOINT` 语句 | 没有入口，形态需要设计决定 |

`serve` 入口的候选有两条：经网络连接可执行的 checkpoint 类语句；或由 serve 进程注册的内建操作。后者与现行决定冲突：CLI 与 serve 没有操作注册通道，`CALL` 恒为 42883（`tests/caller_operation_test.rs:374`），选它就要改这条决定。

### 完成定义

1. 停写备份：停写 → 强制 checkpoint → 记录 lsn → 拷 `.db` → 恢复写。入口按「触发入口」的三种打开者分别定义，`serve` 的入口先做设计决定
2. 备份验证入口：在副本上打开、跑 `check_integrity`、比对行数或校验和
3. 孤儿 `.wal` 检测：打开时发现同基名孤立 WAL 报错，不静默忽略

第 2 项与第 1 项必须同批交付——备份静默残缺目前没有任何检测手段，单独交付备份功能只会让残缺备份更容易被信任。

## 多写并发

### 现状事实

| 事实 | 位置 | 对方向的影响 |
|---|---|---|
| `Database::begin()` 不检查是否已有活跃写事务，直接委托 `transaction_manager.begin()` | `src/database.rs:938-940`、`src/transaction/manager.rs:87-103` | 单写者属性是涌现的设计假设，**这一层没有守卫** |
| 会话状态机 `TransactionSession` 的第二次 `begin` 报 `transaction already active` | `src/transaction/session.rs:50` | 缺口只在直接调用 `Database::begin()` 的路径 |
| `begin()` 的实际动作：分配 tx id → WAL 追加 `BeginTxn` → 快照活跃集 → 插入活跃集 | `src/transaction/manager.rs:87-103` | 并发 begin 会拿到两个 tx id 各自进入活跃集，无报错 |
| 版本记录只按 tx 记账，无写-写冲突检测 | `src/transaction/manager.rs:236` `record_version` | 同一 key 出现两个未提交版本时，可见性判定无定义结果；这是多写 L3 要补的那一处 |
| `RowLockTable` 在 `src/transaction/mod.rs:36` 导出，全仓库除自身模块外零引用 | `src/transaction/row_lock.rs` | 行锁机制存在但未接线；MS53 结论为"行锁测量后保留现有 RowLockTable"（[MS53](../docs/milestones/MS53-copy-allocation-row-lock.md)） |
| WAL 文件写经 `Arc<Mutex<File>>` 串行 | `src/wal/writer.rs:31` | 存储层已有串行点，但它不是写事务级的显式互斥 |
| 索引写侧有 `write_gate` 串行化先例 | `src/storage/btree/index_manager.rs` | 进程内写者闸有现成语义先例可循 |

### 缺口

L2 与 L3 的分界不在"能不能同时发起"，而在冲突怎么处理：L2 排队串行，L3 并行 + 冲突仲裁。

L2 需要加一把全局写者闸（SQLite 模型），落点在 `begin()` 与 auto-commit 臂的 `begin` 调用两处。要点：闸的持有期必须覆盖整个写事务（含 auto-commit 臂），否则退化为半串行；取消与语句失败路径必须释放闸，否则死锁。MVCC 读不受影响。

L3 的成本在版本链语义：两个事务同时插同一主键 → 链上两个未提交版本 → 现有的可见性判定（`is_visible` / `is_visible_self`、`superseder_suppresses`）没有定义好的结果。需要 first-committer-wins 或 abort-on-conflict 策略、唯一索引的并发插入仲裁、目录写路径全局串行、DDL 与 DML 并发的语义定义。

L2 排在 MS60 收尾之后：MS60 改的是「显式事务内附加库写」的语义边界，该边界未定则多写语义无从定义。MS60 已于 2026-11-29 收尾，这个前置已满足。

### 与守卫的关系

单写者守卫（`begin()` 加显式检查）是 A 档。`Database::begin()` 无检查已核实，但并发写事务的后果没有复现：同一主键出现重复、更新丢失、或只是写偏斜，三者对应的处置不同。先写一个并发 `begin` 的复现测试，按结果定守卫的形态和优先级。

守卫与 L2 是同一问题的两种答案：第二个写事务开始时，守卫是拒绝且不等待（见[边界与失败路径](#边界与失败路径)），L2 是排队。先后实施会改两次语义，先定语义再动手。

## 依赖本地化

### 依赖清单与许可

| 依赖 | 许可 | 传递闭包 |
|---|---|---|
| sqlparser 0.44 | Apache-2.0（非 MIT 双许可），26,809 行 Rust，只依赖 `log` | 2 |
| tokio | MIT | 4 |
| clap / clap_complete | MIT OR Apache-2.0 | 4 |
| serde / serde_json | MIT OR Apache-2.0 | 6 / 5 |
| thiserror / rand / crc32fast / libc / argon2 | MIT OR Apache-2.0 | 2 |
| aes-gcm | Apache-2.0 OR MIT | 2 |
| dashmap | MIT | 2 |
| csv | Unlicense/MIT | 2 |

全部 permissive，法律层无障碍。传递依赖闭包 165 个包（含 dev-dependencies，rusqlite 是主要贡献者）。sqlparser 的 `Cargo.toml` 在 `~/.cargo/registry/src/*/sqlparser-0.44.0/`。

### 判据

以"这个 crate 是否构成你产品的语义一部分"分三类：

| 类别 | 成员 | 结论 | 理由 |
|---|---|---|---|
| 基础零件 | tokio、serde、serde_json、clap、clap_complete、thiserror、rand、crc32fast、dashmap、libc、csv、argon2、aes-gcm | **不 fork** | 共识层。tokio 的多平台多运行时适配、serde 的 derive 生态、clap 的补全生成，自维护不现实；fork 即退出生态，失去安全补丁与平台适配 |
| 语义实现 | sqlparser | **暂不 fork** | 性能理由不成立（见下）；需求侧逐条对照后，改源码必要性为零。保留 `[patch.crates-io]` 作为将来可切换的中间态 |
| 对比参照 | `third_party/redb` | **读，不改，不依赖** | 读参照源码，不改、不依赖；仓库已经这么做 |

技术机制三档：`[patch.crates-io]` 指本地路径（保留上游版本号，可随时切回，日常仍能吃上游修复）→ workspace member + path 依赖（自定发版节奏）→ `cargo vendor`（只做离线可复现构建，不改源码）。

### sqlparser 的结论

不 fork 有两条独立理由。

**性能不成立。** 本次实际运行 `cargo bench --bench pipeline_stages_bench -- --warm-up-time 1 --measurement-time 3`（release，Linux x86_64 WSL2，criterion 0.5）：

| 阶段 | 区间 | 占整条管道 |
|---|---:|---:|
| `parse_stage` | 3.13–3.22 µs | 24% |
| `plan_stage_uncached` | 8.12–8.32 µs | 63% |
| `execute_stage`（预编译计划） | 1.64–1.70 µs | 13% |

RTsql 自己的 planner 比整个 sqlparser 贵 2.6 倍。该样本是简单 SELECT，真实查询中 planner 与执行的占比只会更高。要优化，优化 planner 自有代码（`src/parser/planner/*.rs` 共 11,806 行，`8d4474d`）。

**需求逐条对照后改源码必要性为零。** 想要的改动与是否必须改源码：

| 想要的 | 必须改 sqlparser 源码吗 |
|---|---|
| 拒绝面错误信息更精确（点名不支持的构造） | 否——planner 层做，`UnsupportedStatement` 机制现成 |
| AST 里带附加库限定名 | 否——`ObjectName(pub Vec<Ident>)` 已支持复合名 |
| RTsql 特有语法 | 否——RTsql 现在是标准 SQL，无特有语法需求 |
| 减少 AST 克隆开销 | 否——parse 不是热点 |

### 隔离层

planner 7 个模块中 6 个直接 `use sqlparser::ast::*`（`8d4474d` 复核，`binding.rs` 除外），没有中间表示层。sqlparser 是 0.x 版本，0.44 → 0.45 改 AST 形状是常规操作，那次升级会同时打断 6 个文件。

解法：在 `src/parser/ast.rs` 之后补一层自有语义 IR，planner 只消费 IR，sqlparser AST 的形态变化被限制在转换层。转换层必须覆盖 sqlparser 已有的全部拒绝面（`UnsupportedStatement` / `UnsupportedExpression` 的能力名、42703 / 42P01 分类），漏一条即丢失现有错误合同。

成本与触发条件（第二次修订补充）：隔离层要把 planner 对 sqlparser AST 的全部匹配改到 IR 上，量接近重写前端；收益只在升级 sqlparser 时兑现，新增一种语句要改转换层、IR、planner 三处。更便宜的做法是先补升级演练：把被拒语句的能力名与 SQLSTATE、一组视图定义做成固定语料测试，升级时由测试暴露破坏。出现第二种前端、要扩展语法（Level B）、或某次升级的修复成本明显超过演练成本时，再做隔离层。

附带收益：`sqlparser 0.44` 已原生支持 `CALL`（`Statement::Call(Function)`，`sqlparser-0.44.0/src/ast/mod.rs:1788`；parser 在 `src/parser/mod.rs:5602-5609` 把 `Expr::Function` 转成该语句，实参为 `Vec<FunctionArg>`），MS60 Iteration 004 的 T12 不需要修改解析器（已交付：CALL 专用臂在 `src/pipeline.rs:329`，解析器未改）。`Parser::with_tokens(Vec<Token>)` 也是公开 API（`src/parser/mod.rs:360`），将来若做语法扩展，token 级改写可行，不必 fork。

## 用户定义语义

用户提出的方向：让数据库支持手动定义的语义与关键字，这些定义由基本语义组装而成，可像原生语法一样被解析调用；不同附加库可各自拥有自己的特殊语义。

### 概念分层

这个机制包含两个性质不同的层，区分它们是评估其余问题的前提。

| | Level A：后解析语义分派 | Level B：解析前语法扩展 |
|---|---|---|
| 形态 | `CALL op_name(arg)` | `SELECT $op_name(x) FROM t` |
| 解析器是否需要改 | 否 | 是（token 级改写或语法扩展） |
| 绑定与类型检查是否需要改 | 需要（planner 层） | 需要，且需新增用户关键字分支 |
| 现状 | 已随 MS60 Iteration 004 交付（2026-11-29） | 未立项 |
| 现有依赖支持 | sqlparser 0.44 原生支持 `CALL` | `Parser::with_tokens` 公开，token 级改写可行 |

### Level A：已随 MS60 Iteration 004 交付

MS60 条目 Scope 已写明"调用方操作：增加操作本轮须可用；替换内建操作按需求批准时点名的项交付；有效期仅对本次打开有效"，对应三个任务：

| 任务 | 内容 | 落点 |
|---|---|---|
| T11 | 操作注册表与有效期边界：`register_operation` 形态 lib API；注册/重复名处理/arity；有效期 per-open；不写目录、无伴生文件 | `src/database.rs` |
| T12 | `CALL` 语句面与操作执行桥；实参列引用/子查询点名拒绝；未注册名 42883；操作上下文（快照读行、引擎写路径写行；async 让出） | parser/planner 臂 |
| T13 | 操作并入提交与拒绝面：显式事务内 `CALL` 全有全无 + 取消联动；auto-commit 跨文件建组 | 事务组接线 |

"由基本语义组装出新语义"这一诉求在 Level A 已被覆盖：T12 的操作上下文提供"按一次快照读行"与"经引擎写路径写行"两项原语，操作在这些原语之上组装，产出与内建操作同类的结果。

I099 中更激进的一半是"替换内建语义"——"替换「按一次快照读、写行、按条件留下或去掉行、多文件连接、唯一和非空拒绝」这五项中的某一项"，同样在 MS60 范围内。

### Level B：语法扩展

让用户定义的名称在表达式位置像原生函数一样被解析，至少需要三处新增分支：词法（识别用户关键字的专用形态，与既有 token 区分开）、语法（进入表达式产生式的 primary / prefix / postfix 各位）、绑定与类型（参数类型、返回类型，与列、聚合、子查询的交互）。

主要成本落在错误面与安全面，代码量不是主要部分：

- 错误分类要新增"未知用户关键字"一类，与既有 42703（列未定义）/ 42P01（表未定义）区分。当前 planner 的拒绝面是逐类命名（`UnsupportedStatement` / `UnsupportedExpression` 携带能力名），新增一类要一路贯通到 PG 协议错误响应与 CLI 渲染
- 组合语义意味着用户写的是小型解释器，其内部错误如何归属（数据库错误 vs 用户错误）尚未定
- 让应用能改变语法，扩大了数据库的攻击面：调用方本已能传数据，现在能传语法
- 调试链路变长：一条 `SELECT` 出错，可能是内建语义错，也可能是用户组装的语义错

实现路线三选一：

| 路线 | 做法 | 评价 |
|---|---|---|
| token 级改写 | 词法分析后扫描用户关键字 token，改写为规范标记，再 `Parser::with_tokens(tokens).parse_statements()` | **推荐**。不需要 fork 解析器。风险：改写必须位置感知，不得触碰字符串字面量、dollar-quoted string 与注释 |
| sqlparser AST 扩展 | fork 或 patch sqlparser，加用户关键字节点 | 需要维护 26,809 行 Apache-2.0 代码，收益不匹配 |
| 文本级预处理 | 扫原文替换 | 最脆弱，会误伤字面量与注释。不推荐 |

走 token 级改写时，用户关键字的词法形态由该路线决定，不宜先于设计拍定。

### 生命周期、所有权与 Rust 陷阱

I099 条目原文："有效期未定：只对这一次调用有效，还是写入目录后对下一个打开者也有效；未定之前不排期。"MS60 条目 Scope 已裁定交付范围为"有效期仅对本次打开有效"，Non-goals 含"写入目录、对下一个打开者生效的调用方操作"。

**生命周期 = `Database` 句柄的生命周期**。定义随该次打开存在，不落盘、不进目录、无伴生文件。

Rust 侧的形态：

- 注册表存于 `Database` 内的共享容器（`Arc<RwLock<HashMap<..>>>` 或 DashMap）。`Database` 是廉价克隆句柄（全 `Arc` 字段 + `PathBuf`），注册表随之共享
- 定义本身是闭包或 trait 对象，用 `Arc` 持有，随注册表 drop 时自动释放。生命周期不需要手动管理，且不会出现 use-after-free
- 重复名处理：T11 已列为交付要求（"注册/重复名处理/arity"）。方向是同名注册报错点名，不静默覆盖——与 RTsql 全线的点名式错误面一致

**引用环陷阱**：操作闭包若捕获 `Arc<Database>`，而注册表存于 `Database` 内部，形成 Arc 环，句柄永不 drop。两条解法：

1. 不捕获，操作上下文在调用时传入——T12 的"操作上下文（快照读行、引擎写路径写行）"正是这个设计，闭包只拿受控能力，不拿库句柄
2. 捕获 `Weak<Database>`，调用时 `upgrade()`

以第 1 条为主、第 2 条为辅：能力传入使操作无法越过引擎约束门（UNIQUE / NOT NULL / 类型门照常上抛），这与 T12 的 Required 一致。

若将来要持久化：

| 方案 | 代价 |
|---|---|
| 写入目录（catalog），如 PostgreSQL 的 `CREATE FUNCTION` | 引入 DDL 语义、目录迁移、版本兼容；加密库中操作体是明文代码，构成新的泄漏面 |
| 写入伴生文件 | 与"per-open 有效"的语义冲突；需要加密与版本管理 |
| 应用启动时重新注册 | 零持久化成本；与嵌入式部署模型契合 |

MS60 已把前两项列为 Non-goal。保持 per-open 的理由：嵌入式单文件部署的应用在启动时重新注册，与该形态最契合。"定义必须跨重启"若成为真实需求，应作为独立里程碑立项。

### 命名与多库路由

`$` 已被占位符占用：sqlparser 把 `$` + 任意内容词法化为 `Token::Placeholder`（`sqlparser-0.44.0/src/tokenizer.rs:1156`）；RTsql 方言中 `$N` 是 PG 位置式参数（改写为 `__param_{N-1}`），裸 `?` 与 `$N` 不得混用，`?N` / `:name` / `@name` 点名拒绝（`src/parser/placeholder.rs` 模块文档头）；该语义是 MS59 T1 的交付物，MS60 Iteration 002（T14）刚把 `$1` 的测试断言同步过去。

**以 `$` 作用户定义关键字前缀会与既有占位符方言直接冲突**，须在 Level B 设计时改选其他形态（例如 `!`、`@@`，或双 token 形式 `OP name(...)`）。

Level A 不需要 sigil：`CALL` 本身是保留字，提供独立的语法上下文；操作名活在独立命名空间，与表名、列名、函数名互不冲突。sigil 只有在 Level B 才成为必需。

内建名称与用户名称共用一个命名空间，不做前缀隔离——否则 I099 的"替换内建操作"无法表达。注册时若占用内建名，走显式的替换通道并记录，不静默生效。调用时若内建名已被替换，解析到替换后的实现，且错误信息能区分"未注册"与"已注册但调用失败"。

多库路由沿用 RTsql 既有的两段限定名机制（`AttachRoute` + `db_for_alias`，`src/pipeline.rs`；`extract_table_name` 处理复合名，`src/parser/ast.rs`）：

| 场景 | 规则 |
|---|---|
| 限定名 `alias.op(...)` | 路由到该附加库的操作注册表；别名未注册 → 点名报错（42P01 类） |
| 限定名指向的库没有该操作 | 点名报错，指出该库未定义此操作，不回退到其他库 |
| 非限定名 `op(...)` | 在当前会话可见的注册表集合中查找 |
| 两个可见库定义了同名操作 | 报错点名，指出冲突的库与别名，不静默选择 |

最后一条与"只要有一个库里有相符的特殊语义就自动解析调用"不同，理由有三：与 RTsql 既有错误面哲学相反（全线点名而非静默），静默挑选制造"看起来成功但走错实现"的缺陷（与备份矩阵中"只拷 `.db` 打开无报错却少了 937 行"同类）；歧义真实存在；限定名已能表达全部意图。折中方案：非限定名在唯一匹配时直接调用，多于一个匹配时报错点名并列出候选。

操作在哪个库注册、在哪个库执行、算进哪次提交，是三个不同的问题。MS60 T13 已定方向是显式事务内 `CALL` 属同一次提交、全有全无、取消联动；操作从 B 库注册却在 A 库执行时的归属，T13 的交付设计里是否已明确未核对。

### 差异化价值与风险

用户定义函数与过程本身不独特：PostgreSQL（20 余年）、MySQL、DuckDB（Python / JS / Rust UDF）、SurrealDB 都提供。Compose 式领域语义在任何应用框架层都能做。

有区分度的是三点，且都在 Level A 已覆盖的范围内：

1. **操作与内建操作属同一次提交**，且提交可跨多个文件。PostgreSQL 的函数在事务里，但不参与"跨文件原子提交"这一层；MS60 的组提交协议让操作与写入共享同一决议
2. **操作可以替换内建语义**（I099 的五项内建操作）。这是层次倒置——数据库允许应用重新定义"写一行"是什么意思。SQLite 的自定义函数、PostgreSQL 的 `CREATE OPERATOR` 只到"扩展"不到"替换"
3. **注册由应用而非 DBA 完成**：无 DDL、无目录、per-open 生命周期。与单文件嵌入式部署模型契合，PostgreSQL 式的 `CREATE FUNCTION` 在这个形态下过重

风险：

- **数据库从确定性组件变成承载用户代码的运行时。** 行为不再只由数据库版本决定，还由注册了什么决定；同一份 SQL 在不同打开者下可能语义不同。这对可复现性和审计是实质影响
- **调试链路变长**，且失败语义需要归属规则（内建错 vs 用户错）
- **与安全面的张力**：RTsql 已有加密、注入拒绝面（占位符点名拒绝）、SQLSTATE 分类；允许调用方改变语义，等于让调用方影响解析与执行路径

### 完成定义与停止规则

MS60 Iteration 004 的七条完成定义如下，做完即停。交付面以 MS60 条目 Status 为准，下列七条与实际交付的差异未逐条核对：

1. `register_operation` 注册表（lib API）：重复名处理、arity 校验、per-open 生命周期
2. `CALL name(...)` 语句全链——sqlparser 0.44 已原生支持 `Statement::Call`，不碰解析器
3. 实参形态检查：只接受字面量与占位符，列引用 / 子查询点名拒绝
4. 操作上下文：快照读行 + 经引擎写路径写行；写入照常过 UNIQUE / NOT NULL / 类型门
5. 提交归属：显式事务内 `CALL` 与内建操作同一次提交、全有全无、取消联动
6. 拒绝面：未注册名 42883、空注册表、serve 路径拒绝
7. 命名空间规则定死：内建名与用户名共用命名空间、同名报错不静默覆盖、限定名 `alias.op` 路由、非限定名唯一匹配才自动调用

明确不做：持久化（写目录）、语法扩展（Level B）、视图 / 触发器 / CHECK 调用用户操作。

停止规则：

> **当应用侧能在不碰解析器的前提下，表达它需要的全部领域语义，就停在这里。**

这条规则比"做到 Level A"有用——它可检验。检验方法：拿真实需求（例如票据项目的领域规则）只用 004 的能力表达一遍。表达得出来，就不要动语法。

阶梯：

```
Level A     应用定义操作，调用方主动 CALL              ← 已随 004 交付
Level A+    引擎自动调用操作（触发器）                  ← 未立项
Level B     用户定义语法被原生解析                     ← 暂不
```

Level A+ 的第一位是触发器：引擎在写入的特定时机自动调用操作，复用同一套注册表与提交归属。CHECK 约束不在这条线上，走声明式版，理由见[CHECK 约束的两版取舍](#check-约束的两版取舍)；操作版的 CHECK 只是应用级断言，与声明式版并存，排在后面。外键是独立工程，与操作机制无关，另立线。

## 功能缺口清单

### 已有

| 面 | 覆盖 | 位置 |
|---|---|---|
| 语句分派 | `AlterTable`、`Analyze`、`AttachDatabase`、`Commit`、`CreateIndex`、`CreateTable`、`CreateView`、`Delete`、`Drop`、`Explain`、`Insert`、`Query`、`ReleaseSavepoint`、`Rollback`、`Savepoint`、`SetTransaction`、`StartTransaction`、`Truncate`、`Update` | `src/parser/planner/*.rs` 匹配的 `Statement::` 变体 |
| 表 | CREATE TABLE（PK / UNIQUE / NOT NULL / DEFAULT）、DROP TABLE、TRUNCATE | `src/parser/planner/ddl_dml.rs` |
| 列变更 | ALTER TABLE 仅 ADD COLUMN / DROP COLUMN；其余 ALTER 变体点名拒绝 | 同上，:1564 / :1687 为支持臂 |
| 索引 | CREATE INDEX（单列 / 组合、非唯一 + 唯一）、DROP INDEX | 同上 |
| 视图 | CREATE VIEW / DROP VIEW；可 SELECT（展开为 DerivedScan）；写入点名拒绝（`reject_view_write`） | `src/parser/planner/mod.rs:473` |
| 标量函数 | 21 个内建：字符串 6（UPPER / LOWER / LENGTH / SUBSTR / REPLACE / TRIM）+ 数学 4（ABS / ROUND / FLOOR / CEIL）+ 日期时间 11（NOW / DATE / YEAR / MONTH / DAY / HOUR / MINUTE / SECOND / DATE_TRUNC / DATEDIFF） | `src/executor/function.rs:21` `REGISTRY`（编译期常量，无注册入口） |
| 聚合 | COUNT / SUM / AVG / MIN / MAX / GROUP_CONCAT，支持 DISTINCT | `src/parser/planner/aggregate.rs:471` |
| DML | INSERT（列清单 / DEFAULT / UPSERT / REPLACE）、INSERT SELECT、UPDATE、DELETE | `src/parser/planner/ddl_dml.rs` |
| 查询 | JOIN 三态、集合运算、非递归 CTE、派生表、标量子查询、聚合扩展、别名排序 | `src/parser/planner/` |
| 事务 | BEGIN / COMMIT / ROLLBACK；SAVEPOINT / RELEASE SAVEPOINT；RR / RC 两级隔离 | `src/transaction/` |
| 类型 | INT / FLOAT / BOOL / TEXT / DATE / TIMESTAMP / DECIMAL / BLOB / NULL | `src/storage/page_format/` |
| 其他 | EXPLAIN、ANALYZE、ATTACH / DETACH、加密（Argon2id + AES-256-GCM）、checkpoint、dump / restore、诊断门面 | `src/` |
| 协议 | PG Simple + Extended Query 全消息面 | `src/network/` |

### 缺口

按"是否有点名拒绝"分两类。点名拒绝是设计选择（有明确的错误消息与能力名）；未匹配是尚未进入支持面。

| 功能 | 类别 | 说明与位置 |
|---|---|---|
| `CALL` 调用方操作 | 已交付（2026-11-29） | MS60 Iteration 004 交付；sqlparser 0.44 原生支持 `Statement::Call`，专用计划臂在 `src/pipeline.rs:329`。SQL 层存储过程仍未实现 |
| SQL 层用户定义函数 | 未实现 | 标量函数是编译期常量表，无注册入口（`src/executor/function.rs:21`）。MS60 T11 交付的是供 `CALL` 调用的操作注册表，不是表达式位置的函数 |
| 触发器 | 未实现 | sqlparser 的 `DisableTrigger` / `EnableAlwaysTrigger` / `EnableReplicaTrigger` 三个 ALTER 变体被点名拒绝（`ddl_dml.rs:2394-2405`），无 CREATE TRIGGER |
| 窗口函数 `OVER` | 部分拒绝，部分静默忽略 | 排名类函数（`ROW_NUMBER`、`RANK`）被点名拒绝；聚合函数带 `OVER` 时子句被静默丢弃，返回普通聚合的单行结果（2026-11-29 实测：3 行两个分区返回 1 行）。标量函数带 `OVER` 在 `expression.rs:609` 被拒绝，聚合函数没有对应检查 |
| 临时表 | 被静默忽略 | `TEMP` / `TEMPORARY` 不报错，表按普通表持久化，新进程能读到其中的行（2026-11-29 实测） |
| 序列 / 自增 | 三种声明三种结果 | `AUTOINCREMENT` 被点名拒绝；`SERIAL` 被接受，但列被建成字符串类型；`GENERATED … AS IDENTITY` 被接受，但是普通可空 INT，不插入该列时得到 NULL；`CREATE SEQUENCE` 走语句兜底被拒绝（2026-11-29 实测） |
| MERGE | 点名拒绝 | 走语句 catch-all |
| 系统表可查询 | 未实现 | `__tables` / `__columns` 被守护不可 SELECT（`src/storage/data/table_manager.rs:931` 等三处），也无 `information_schema` 等价物；目录自省只有 CLI `schema` 子命令与 `.schema` 元命令 |
| CHECK 约束 | 点名拒绝 | `UnsupportedConstraint("CHECK")`（`ddl_dml.rs:1139`、`:1406`、`:1598`） |
| 外键 | 点名拒绝 | `UnsupportedConstraint("FOREIGN KEY")`（`ddl_dml.rs:1142`、`:1409`） |
| 非 INTEGER 主键 | 点名拒绝 | `UnsupportedConstraint("NON-INTEGER PRIMARY KEY")`（`ddl_dml.rs:1396`）；实际放行 Int 之外的 Decimal 与 Blob，见"放开评估" |
| 非 INT 列 UNIQUE | 点名拒绝 | `UnsupportedConstraint("UNIQUE (INT columns only)")`、`"composite UNIQUE (single-column UNIQUE only)"`（`ddl_dml.rs:1437`、`:1450`） |
| 表级 INDEX / KEY | 点名拒绝 | `UnsupportedConstraint("INDEX/KEY")`（`ddl_dml.rs:1412`） |
| FULLTEXT / SPATIAL 索引 | 点名拒绝 | `UnsupportedConstraint("FULLTEXT/SPATIAL")`（`ddl_dml.rs:1415`） |
| ADD COLUMN 带约束 | 点名拒绝 | PRIMARY KEY / UNIQUE / CHECK / FOREIGN KEY in ADD COLUMN（`ddl_dml.rs:1588-1606`） |
| 方言特定列选项 | 点名拒绝 | `DialectSpecific(_)` → `"dialect-specific column options"`（`ddl_dml.rs:1145`） |
| 列重命名 / ALTER COLUMN 类型 | 未匹配 | ALTER TABLE 只有 ADD / DROP COLUMN 两臂（`ddl_dml.rs:1564`、`:1687`） |
| 附加库上的 DDL | 点名拒绝 | `reject_attached_write`（`src/parser/planner/mod.rs:461`）现存五处调用，全在 DDL：建表、改表、删表、清空、建索引（`src/parser/planner/ddl_dml.rs:1268`、`:1554`、`:1746`、`:1779`、`:2065`）。附加库上的 DML 写入路径已不再调用它，随 MS60 Iteration 003 交付 |
| 写入视图 | 点名拒绝 | `reject_view_write`（`src/parser/planner/mod.rs:473`） |

缺口聚成两块。**可编程层**——过程、SQL 层用户函数、触发器——由用户定义语义机制填，MS60 Iteration 004 是第一级切片。**声明式约束层**——CHECK、外键——与操作机制无关，是纯引擎职责。另有独立缺口**可查询系统表**：标准数据库有 `information_schema.tables` / `columns` 供工具链和 ORM 自省，RTsql 现在只有 CLI 层的 `schema` 子命令与 `.schema` 元命令。

### 点名拒绝面（按通道）

| 通道 | 变体 | 载荷 | SQLSTATE |
|---|---|---|---|
| 语句 | `PlanError::UnsupportedStatement(String)` | 被拒能力名 | 0A000 |
| 表达式 | `PlanError::UnsupportedExpression(String)` | 被拒能力名 | 0A000 |
| 建表约束 | `PlanError::UnsupportedConstraint(&'static str)` | 固定字符串 | 建表约束专用通道 |

**语句通道**

- 顶层 catch-all（`src/parser/planner/mod.rs:634`）：未被任何 `Statement::` 臂匹配的语句，走 `unsupported_statement_name(stmt)` 取 sqlparser `Display` 的首词作为能力名（`src/parser/ast.rs:15`）。空文本回落 `"STATEMENT"`。MERGE、CREATE PROCEDURE 等走此路径；`CALL` 已有专用臂（`src/pipeline.rs:329`、`src/parser/planner/mod.rs:628`），不走 catch-all
- 写入附加库：`"WRITE TO ATTACHED DATABASE (attached databases are read-only)"`（`mod.rs:461-464`，现仅 DDL 调用）
- 写入视图：`"WRITE TO VIEW (views are read-only)"`（`mod.rs:473-476`）

**表达式通道**

| 能力名 | 位置 | 覆盖的表达式种类 |
|---|---|---|
| `"COLUMN REFERENCE"` | `expression.rs:75` | 不在绑定作用域内的列引用形态 |
| `"EXPRESSION"` | `expression.rs:722` | 值表达式 catch-all |
| `"PREDICATE"` | `expression.rs:908` | WHERE 谓词 catch-all |
| `"COMPARISON OPERATOR {op}"` | `expression.rs:790` | 不支持的比较运算符 |

**建表约束通道**

见"缺口"表中各 `UnsupportedConstraint` 取值。

**占位符方言的拒绝面**（独立于 planner，`src/parser/placeholder.rs` 模块文档头）：非裸命名形态 `?N` / `:name` / `@name` 点名拒绝；裸 `?` 与 `$N` 不得混用；DDL 语句内的占位符（CTAS / 视图源 / 索引列位）点名拒绝；标识位维持 sqlparser 既有 parse 拒绝面（解析期即拒绝，不静默）。

### 点名拒绝的放开评估

放开的前提是"放开后语义仍然诚实"。静默失效的约束比明确拒绝更糟——这与备份矩阵中"只拷 `.db` 打开无报错却少了 937 行"是同一类问题。

放开前必须知道的三条存储层事实：

| 事实 | 位置 | 影响 |
|---|---|---|
| B-Tree 键定长 32 字节（`MAX_KEY_LEN = 32`）；`to_key()` 只对 `Int` 返回键，String / Float / Bool / Null / Date / Timestamp / Decimal / Blob 全部返回 `None` | `src/executor/value.rs:395-405`、`src/storage/page_format/key.rs:4` | 主键与唯一索引的键空间实际只有 Int |
| B-Tree 叶子槽条目定长 38 字节（`MAX_KEY_LEN + RowId::SIZE`），键写进 `data[..32]`、row_id 写进 `data[32..]` | `src/storage/btree/node.rs:211-219` | 键宽写进了节点布局，不是软性长度上限；变长键要改节点布局与磁盘格式 |
| 二级索引另有一条派生路径 `secondary_index_key` / `derive_secondary_index_key`：Int 同 `to_key`，String 走 `fixed32_string_key`（转义后 ≤ 32 字节才入树，超限返回 `None` 即不入树） | `src/executor/value.rs:412`、`src/storage/data/table_manager.rs:99` | 字符串可入二级索引，但长度受限；超限静默不入树（既有语义） |
| 键位值拿不到键时，行照存但不索引、无重复检查（SQLite NULL-PK 先例）；非 Int 键列的值类型不匹配走 `KeyTypeMismatch` 点名拒绝 | `src/executor/insert.rs:168-220` | 唯一索引若拿不到键，唯一性对该值不成立 |

逐条评估：

| 拒绝项 | 技术障碍 | 放开成本 | 判断 |
|---|---|---|---|
| CHECK 约束 | 声明式版需表达式求值管线 + catalog 存表达式；操作版复用 004 的注册表与上下文，但需新增"操作绑定到表/列"的声明面 | 声明式中等；操作版表面上低，实际要重新发明约束绑定 | **走声明式版**。理由见"CHECK 约束的两版取舍" |
| FOREIGN KEY | 跨表引用完整性 + 父行删除/更新的级联或限制策略 + MVCC 可见性判定 + 跨库外键语义 | 高 | **单库外键独立立项**；跨库外键明确不做——它会与 MS60 的跨文件组提交协议纠缠 |
| 非 INTEGER PRIMARY KEY | 引擎已能处理无键表（行不索引、扫描走数据页），放开语法等于允许声明一个**不生效的主键**：无唯一性、无点查 | 语法放开为零，语义代价高 | **不放开**。要放开就得先做变长键 B-Tree 或哈希键 + 碰撞检测，那是存储层工程，详见本节「可放开候选清单」下的说明 |
| 非 INT 列 UNIQUE | 唯一索引走 `to_key()`，只有 Int 有键；字符串超 32 字节时 `None` → 静默不入索引 → **唯一性静默失效** | 中高（哈希键 + 碰撞检测） | **不放开**，除非先解决键编码。否则会引入一类新的静默失败 |
| 组合 UNIQUE | 同上，多列拼接后 32 字节更紧张 | 高 | **不放开** |
| ADD COLUMN 带约束 | 存量行可能不满足新约束 | 中 | **可做**，按 PostgreSQL 语义先检查存量行，不满足则报错。优先级低（该用法少见） |
| 表级 INDEX / KEY、方言列选项 | MySQL 方言兼容层 | 低 | **保持拒绝**。RTsql 走标准 SQL 路线，错误信息已点名 |
| FULLTEXT / SPATIAL | 需要独立的全文/空间索引引擎 | 高 | **明确不做** |
| MERGE | 源查询 + 条件匹配 + 多动作分支 | 中高 | **保持拒绝**。UPSERT（`ON CONFLICT`）已覆盖大部分需求 |
| CREATE TRIGGER | 需要触发时机（BEFORE/AFTER × INSERT/UPDATE/DELETE）+ WHEN 条件 + 触发体 | 中 | **未立项**（Level A+ 的第一位，前置 004 已交付），复用同一套注册表与提交归属 |
| CREATE PROCEDURE / SQL 层函数 | 需要持久化代码体 + 目录迁移 + 版本兼容；加密库中代码体明文泄漏 | 高 | **不做**。I099 的"有效期未定"就是这条；per-open 方案已够用 |
| 序列 / 自增 | 需要 per-table 计数器 + 分配时原子递增（事务 id 分配器可作先例） | 低 | **值得做**。常见需求，成本低 |
| 临时表 | 需要会话级表空间 + 会话结束清理 + 不写 catalog | 中 | **可做，低优先** |
| 窗口函数 `OVER` | 分区、排序、帧（ROWS/RANGE）、多窗口函数、QUALIFY | 高 | **价值高，独立立项**。分析类查询的标准件，缺口清单里价值最高的一项 |
| 可查询系统表 | 目录结构已在，只需放开守护并定义列的外部表示 | 低 | **值得做**。生态缺失里最具体、成本最低的一块 |

`NON-INTEGER PRIMARY KEY` 的拒绝条件放行了 `Decimal` 与 `Blob`（`ddl_dml.rs:1390-1394`），但 `to_key()` 对这两类同样返回 `None`（`src/executor/value.rs:403`），它们的「主键」和 Text 一样不生效，差别只在计划期放不放行。放行是 2026-11-14 的提交 `415f0b5`（「让 NUMERIC、字节别名和 BLOB 主键沿用已有类型规则」）有意加的，`tests/decimal_blob_test.rs:453-476` 把「声明 BLOB 主键、值不产生键」固定成了合同；而 `ddl_dml.rs:1382-1387` 的注释写明这条拒绝是为了拦住「声明了却不生效的主键」。两者冲突，修之前要先选：像 TEXT 一样拒绝，或把键做出来。这条已列入候选清单。实测重复的 BLOB 与 DECIMAL 主键值都能两次插入成功。

### CHECK 约束的两版取舍

**声明式版**：`CREATE TABLE t (age INT CHECK (age > 0))` → 约束表达式写进 catalog 的表行尾随段 → 写入时引擎求值。

**操作版**：应用启动时注册一个返回 bool 的操作，再声明"这张表的这一列要过这个检查" → 引擎写入时调用该操作。

| 维度 | 声明式版 | 操作版 |
|---|---|---|
| 约束随谁走 | 库文件 | 应用 |
| 约束语义由谁定义 | 数据库版本 | 注册它的代码 |
| 向后兼容 | catalog 尾随段追加，老行读为空，天然兼容 | 不涉及 |
| 新增持久化结构 | 需要（约束表达式段） | 不需要 |
| 新增绑定面 | 不需要（表达式自带列引用） | 需要（操作 → 表/列 的绑定 API） |
| 错误分类 | 引擎掌控，可给固定 SQLSTATE | 应用作者决定，质量不可控 |
| 跨表 / 跨库检查 | 做不到 | 做得到 |
| 是否进 MS60 跨文件组提交协议 | 不进（单文件内） | 跨文件检查要进 |
| 求值落点 | insert / update 执行器的行校验段（`coerced` 之后） | 同 |

**取舍结论：走声明式版。**

1. catalog 加段有现成先例。表行尾随段已是"追加 + 老行读缺省"的结构（`src/storage/catalog.rs:1271-1283`）：`u8 kind` → View 携带 `u16 sql_len | sql_bytes` → `u8 explicit_primary_key` → 二级索引世代尾段。再追加一段 `u32 count | count × (u16 expr_len | expr_bytes | u8 flags)` 与已有段同型，老库读出 count 0，天然向后兼容。约束持久化不是新机制，是加一段。
2. 操作版并没有更便宜。它要新增"操作绑定到表/列"的声明面——操作体是通用闭包，引擎必须知道检查哪几列、传什么值，等于把"约束绑定"这个概念重新发明一遍，只是把表达式换成闭包。
3. 操作版的独有价值不属于 CHECK。跨表、跨库、需要外部输入的检查，声明式 CHECK 做不到，操作版能做到——但这些是触发器、外键或应用层的职责。CHECK 是单表列不变量。
4. 声明式 CHECK 是单文件内的，不进 MS60 的跨文件组提交协议；操作版的跨文件检查会把组提交协议复杂化（"库 A 的操作检查了库 B 的未提交数据"这类时序问题）。
5. 错误语义与 RTsql 现有点名式错误面一致：违反时由引擎抛固定错误（带约束名、列名、违反值），不由应用闭包自由发挥。

操作版不是废的，它是「应用级断言」的需求：约束随应用版本走，不随库文件走。它需要的注册表与操作上下文已随 MS60 Iteration 004 交付，是否排期未定。它是另一件事，不能替代声明式 CHECK。

### 约束表达式存什么：依赖已经是文件格式的一部分

声明式 CHECK 要持久化约束表达式。存什么决定了 sqlparser 是不是文件格式的一部分。

**这个耦合在 RTsql 里已经存在了，在视图上。** 视图定义以 `query.to_string()` 持久化（`src/parser/planner/ddl_dml.rs:1938`）——sqlparser 自己的 `Display` 输出；查询时再 `parse_sql` 重解析（`src/parser/planner/query.rs:1449`）。后果：

- sqlparser 的 `Display` 输出是文件内容。渲染变化会改变同一张表的目录行字节。
- sqlparser 的语法必须能解析回自己写出的文本。升级后若语法或渲染变化，旧库里的视图定义可能重解析失败。
- 当前的降级策略是查询级失败，不是打开级失败：重解析失败返回 `PlanError::InvalidQuery`（"view 'x' definition did not re-parse as a query"），库仍能打开，其他表仍可用（`query.rs:1450-1454`）。

这给 CHECK 表达式三条出路：

| 存法 | 后果 |
|---|---|
| 表达式文本 | 依赖 sqlparser 的语法与解析语义。旧表达式在新版解析器下可能解析失败，需要定「解析失败怎么办」。不能照搬视图的查询级降级：约束不生效是静默失败，应改为拒绝该表写入并点名，库仍可打开 |
| sqlparser AST 的序列化 | 把 sqlparser 0.x 的 AST 结构变成文件格式的一部分，最脆弱 |
| 自有 IR 的序列化 | 读取期不再依赖 sqlparser。代价是 IR 成为文件格式：IR 每次调整都要带格式版本和迁移，`rtsql schema` 还需要 IR 转 SQL 的渲染器 |

选表达式文本（第二次修订，原判断是「第三种是正解」）。依据：

1. SQLite 的表、视图、触发器都存 SQL 文本。`sqlite_schema.sql` 的定义是「执行它能重建该对象的那条语句」（[SQLite 文档](https://www.sqlite.org/schematab.html)）。文本是嵌入式引擎的常见做法。
2. 自有 IR 序列化把文件格式绑在 RTsql 自己的 IR 演进上，IR 的变化比 SQL 文本语法快得多。
3. 视图已经采用文本存法，出问题时按查询级失败降级（`src/parser/planner/query.rs:1451-1454`）。CHECK 沿用同一存法，只改失败语义。

IR 隔离层的定位不变：它仍然只是「防止依赖升级打断编译」的手段，不是「往 catalog 里持久化解析器产物」的前置。视图与 CHECK 的重解析风险改由两件事兜住：定义好的失败语义，以及升级演练（一组按旧版渲染的视图与约束文本，升级后必须仍能解析）。

### 可放开候选清单（未排期）

以下条目在本次评估中判定为"可以放开"或"值得做"，作为后续排期的候选输入。**本文不排期、不承诺顺序、不创建任务。**

| 候选 | 归类 | 前置 / 条件 |
|---|---|---|
| 可查询系统表（`__tables` / `__columns`） | 可放开，成本低 | 需定义列的外部表示与与用户表同名的解析优先级 |
| 序列 / 自增 | 可放开，成本低 | per-table 计数器；事务 id 分配器可作先例 |
| ADD COLUMN 带约束 | 可放开，成本中 | 按 PostgreSQL 语义先检查存量行，不满足则报错 |
| CHECK 约束（声明式版） | 值得做 | 约束表达式按视图先例存 SQL 文本，解析失败时拒绝该表写入并点名；catalog 尾随段追加；写入时求值。不需要 IR 隔离层先行 |
| 触发器 | 值得做 | 前置 MS60 Iteration 004 已交付；复用同一套注册表与提交归属 |
| Decimal / Blob 主键的去留 | 待决定 | 像 TEXT 一样拒绝，或把键做出来；现行合同固定在 `tests/decimal_blob_test.rs:453-476` |
| 键编码（变长键 B-Tree 或哈希键 + 碰撞检测） | 未评估 | 解开非 INT 主键、非 INT 列 UNIQUE、组合 UNIQUE 三条拒绝的共同前提；两条路线的工作量都未估算 |
| IR 隔离层 | 触发式 | 第二种前端、语法扩展（Level B）、或某次升级的修复成本明显超过演练成本时再做 |
| 窗口函数 `OVER` | 值得做，价值最高 | 分区、排序、帧、QUALIFY；工作量大，独立立项 |
| 单库外键 | 值得做 | 跨表引用完整性 + MVCC 可见性 + 级联策略；跨库外键明确不做 |
| 临时表 | 可做，低优先 | 会话级表空间 + 会话结束清理 + 不写 catalog |
| CHECK 约束（操作版） | 后置 | 前置 MS60 Iteration 004 已交付；作为「应用级断言」，与声明式版并存不替代 |

保持拒绝的条目及理由见"点名拒绝的放开评估"表。其中两条值得单独记一笔：

- **TEXT / VARCHAR 主键**确实已被点名拒绝（`NON-INTEGER PRIMARY KEY` 覆盖它）。但把 planner 那行拒绝删掉不等于放开这个能力——引擎给不了：`to_key()` 对 String 返回 `None`，行会照存但不进主键索引、无重复检查，`PRIMARY KEY` 变成一句空话。真正实现要按"定键编码方案（变长键 B-Tree 或哈希键 + 碰撞检测）→ 改节点布局与磁盘格式 → 改唯一性判定 → 最后才去掉 planner 的拒绝"这个顺序走，属存储层工程，不在语法层决策范围
- **`NON-INTEGER PRIMARY KEY` 放行 Decimal / Blob 的不一致**来历与两条出路见上文说明，已列入上表；按引擎实际能力应收紧为一致口径

## 附录

### 调用链与数据流

**备份相关路径**

```
close() → checkpoint_under_session_gate（回收 → 窄化发布 → 组门控 → quiesce → 九步重写）
        → wal_buffer.shutdown
        → .db 自洽，.wal 截断至 21 B，.checkpoint 记录 lsn

打开恢复路径
Database::open → wal::recovery::recover(db_path)
                → 读 .wal（无 .wal 则跳过）
                → 读 .checkpoint 取 lsn 过滤
                → 分类已提交/未提交 → 重放数据记录 → 重建索引 → 写回 tail
```

备份编排可以在 close 与 open 之间（库没有被打开），也可以由持有库的进程停写后执行（见「触发入口」）；两种情况恢复侧都无需改动。

**写事务路径**

```
Database::begin → transaction_manager.begin
                 → 分配 tx id → WAL 追加 BeginTxn → 快照活跃集 → 插入活跃集
                 （无并发写事务检查）

execute_stage_routed（auto-commit 臂）
  → 目标库 begin → implicit_tx_guard → create_executor_from_plan(Some(tx_id))
  → 失败 abort 整语句 / 成功 target_db.commit(tx)

execute_stage_in_tx_routed（显式事务臂）
  → 只读拒绝 → 附加写拒绝 → DDL/CTAS 拒绝 → statement_snapshot(Some(tx_id))
  → create_executor_from_plan → 失败返回 Err 但事务保持活跃
```

多写守卫的落点是 `begin()` 与 auto-commit 臂的 `begin` 调用两处；版本链冲突检测的落点是 `record_version` 之后的可见性判定。

**解析与计划路径**

```
SQL 文本
  → sqlparser::Parser::parse_sql(&GenericDialect, sql) → Vec<Statement>
  → placeholder::rewrite（裸 ? / $N → __param_{i}，DDL 内点名拒绝）
  → planner::*（绑定、名字解析、脱糖、约束校验）→ PhysicalPlan
  → create_executor_from_plan → 执行器
```

IR 隔离层插在 sqlparser AST 与 planner 之间：planner 只消费 IR，sqlparser AST 的形态变化被限制在转换层。

### 边界与失败路径

| 场景 | 待明确的失败语义 |
|---|---|
| 停写备份 | 停写覆盖到拷贝结束则不存在拷贝竞态；不停写的在线备份需要备份模式与起点标记，撕裂 WAL 的 replay 结果未定义。加密库的 `.wal` 与 `.checkpoint` 为密封格式，拷贝本身不需要额外处理，但校验需用同一密钥 |
| 停写备份 | 备份期间仍有活跃事务时 checkpoint 的行为需确认；`checkpoint_under_session_gate` 持有会话闸门，备份编排不得绕过 |
| 停写备份 | `serve` 运行期间没有进程内触发入口：外部进程被独占锁挡住，SQL 层无 `CHECKPOINT` 语句；入口形态待设计决定 |
| 备份验证 | `check_integrity` 的分级结论（error / info）需区分"结构完整但内容残缺"——后者是备份静默残缺的形态，结构校验可能不报 |
| 多写 L2 | 写者闸的持有期必须覆盖整个写事务（含 auto-commit 臂），否则退化为半串行；取消与语句失败路径必须释放闸，否则死锁 |
| 多写 L3 | 版本链出现两个未提交头时，可见性判定（`is_visible` / `is_visible_self`、`superseder_suppresses`）需给出确定结果，否则读侧行为未定义 |
| IR 隔离层（若做） | 转换层必须覆盖 sqlparser 已有的全部拒绝面（`UnsupportedStatement` / `UnsupportedExpression` 的能力名、42703 / 42P01 分类），漏一条即丢失现有错误合同 |
| 升级演练 | 语料必须覆盖被拒语句的能力名与 SQLSTATE、视图定义、约束表达式；任一条解析结果或错误合同变化即失败 |
| 单写者守卫 | 并发写事务的实际后果未复现：主键重复、更新丢失或写偏斜，对应不同处置 |
| 单写者守卫 | 守卫的拒绝文案与错误类别需与既有事务错误面一致；守卫本身不得引入新的可见等待点；与多写 L2（排队）先定语义再实施 |
| 放开 TEXT UNIQUE | 键编码解决前，长字符串会静默不入唯一索引 → 唯一性静默失效 |
| 放开 CHECK（操作版） | 操作体本身出错时的归类与提交影响；操作是 per-open 的，库文件本身不携带该约束 |
| 声明式 CHECK | 约束表达式解析或绑定失败时拒绝该表写入并点名，库可打开；不能静默不生效 |
| 注册名与内建操作名相同 | 替换通道的形式、是否需要显式声明、调用时如何区分 |
| 注册名与既有用户操作名相同 | 报错点名（不静默覆盖）；T11 已列为交付要求 |
| 两个附加库定义同名操作 | 报错点名并列出候选；非限定名调用时不按 attach 顺序静默挑选 |
| 操作在 A 库注册、在 B 库执行 | 写路径归属哪个库、算进哪次提交、崩溃后结果如何 |
| 操作在提交中被取消 | 与内建操作的取消合同对齐（T13 要求"取消联动"） |
| 操作体本身出错 | 错误归类：数据库错误 vs 用户操作错误；是否影响本次提交 |
| 跨文件 `CALL` 中部分库无该操作 | 全有全无；点名指出哪些库缺失 |
| 加密库中的操作体 | per-open 方案下不入库，无泄漏面；若将来持久化则需重新评估 |

### 测试、验证入口与影响面

**本次实际执行**：只读清点、`cargo tree`、依赖 license 读取、源码读取（键编码、planner 拒绝面、事务与 WAL 路径）、一次 `cargo bench --bench pipeline_stages_bench`（release，结果见"依赖本地化"节）、写入后的文档检查。没有运行产品测试、fmt 或 clippy，没有产生新的故障恢复结论。第二次修订只执行了 `grep`、`git log` 和源码片段读取，没有运行测试、基准、fmt 或 clippy。

下表是后续调查入口，不是实施计划或完成判据：

| 方向 | 可复用入口 | 仍需补齐 |
|---|---|---|
| 备份与恢复 | `tests/recovery_wal_convergence_test.rs`、`tests/recovery_replay_convergence_test.rs`、`tests/checkpoint_skip_test.rs`、`tests/write_failure_state_test.rs`；`src/storage/integrity.rs` `check_integrity` | 停写窗口的持有与释放、加密库伴生文件、备份副本独立打开；拷贝竞态与撕裂 WAL 只在不停写的在线备份下存在 |
| 事务与写 | `tests/explicit_tx_test.rs`、`tests/mvcc_commit_test.rs`、`tests/statement_cancellation_test.rs`、`tests/concurrent_test.rs` | 并发 `begin` 的复现测试（守卫的第一步）、版本链双未提交头、取消时闸释放 |
| 解析与计划 | `tests/param_binding_test.rs`（28 例，MS60 Iteration 002 后全绿）、`tests/sql_differential_test.rs`、`tests/explain_test.rs` | sqlparser 升级演练（语料：被拒语句的能力名与 SQLSTATE、视图定义）；IR 转换层的拒绝面覆盖只在决定做隔离层时需要 |
| 单写者守卫 | `tests/explicit_tx_test.rs::explicit_tx_survives_failed_statement`（既有合同：失败语句报错、事务保持活跃） | 守卫拒绝文案、事务活跃集不变量 |
| 键编码 | `src/executor/value.rs` `to_key` / `secondary_index_key`、`src/storage/btree/index_manager.rs`（`MAX_KEY_LEN` 与字符串键用例） | 变长键方案、哈希键碰撞检测 |
| `CALL` 语句面 | `tests/param_binding_test.rs`、sqlparser 自带 `CALL` 解析用例 | 实参形态拒绝（列引用 / 子查询）、未注册名 42883、空注册表 |
| 操作上下文与写路径 | `tests/explicit_tx_test.rs`、`tests/mvcc_commit_test.rs`、`tests/cross_db_dml_test.rs` | 操作内写入经引擎约束门、UNIQUE / NOT NULL 上抛 |
| 提交归属与取消 | `tests/statement_cancellation_test.rs`、`tests/group_commit_protocol_test.rs`、`tests/group_recovery_test.rs` | 显式事务内 `CALL` 全有全无、auto-commit 跨文件建组、取消联动 |
| 跨库路由 | `tests/cross_db_dml_test.rs`、`tests/cross_db_query_test.rs`（既有 21 例为见证面） | 限定名路由、非限定名同名冲突点名 |
| 生命周期 | `tests/in_process_reopen_test.rs` | 关闭再重开后注册表为空（MS60 T11 要求） |
| 阶段耗时 | `benches/pipeline_stages_bench.rs` | 已取得 parse / plan / execute 分布；优化后需重测 |

后续复用 Cargo 测试与基准，不新增框架外判定脚本。高开销全量回归遵循公共规则与所属计划预算（M19 分批配方见 [m19-batched-full-regression.md](../runbooks/m19-batched-full-regression.md)）。

### 推断与未确认项

| 项 | 状态 |
|---|---|
| "sqlparser 改源码无必要" | **推断**，依据是当前需求清单与本次基准。出现 IR 层无法表达的语义需求时该结论失效 |
| "planner 是优化重点" | **推断**。本次只测了一个简单 SELECT 样本，真实负载下分布可能不同 |
| "停写备份不改存储格式" | **推断**，基于恢复入口与位点文件的现状；停写窗口如何持有和释放尚未设计 |
| `serve` 的停写备份入口 | **未设计**。外部进程被独占锁挡住，SQL 层无 `CHECKPOINT` 语句；进程内入口的形态未定 |
| 在线备份（不停写） | **未评估**。需要备份模式、起点标记和稳定的 WAL 段；WAL 分段化是它的前置 |
| 多写 L2 的闸语义 | **未确认**。闸的粒度（按库 / 按事务 / 按语句）与取消路径释放时机需在 Plan 阶段调查 |
| 并发 `Database::begin()` 的实际后果 | **未验证**。没有复现测试；`Database::begin()` 无检查已核实（`src/database.rs:938-940`） |
| `RowLockTable` 的历史意图 | **未确认**。MS53 只留下"测量后保留"的结论，未记录测量的具体争用数据；删除前需确认是否还需保留作参考 |
| 备份期间活跃事务对 checkpoint 的影响 | **未确认**。`checkpoint_under_session_gate` 的闸门持有期需实际核对 |
| "Level B 可在不改 sqlparser 源码的前提下实现" | **推断**，依据是 `Parser::with_tokens` 为公开 API；未实际构造 token 级改写原型验证 |
| "Level A 覆盖了组合语义诉求" | **推断**。T12 的操作上下文给出两项原语，"由原语组装"的表达力上限未验证 |
| 操作在 A 库注册、B 库执行的提交归属 | **未核对**。MS60 T13 已交付，交付设计里是否已明确未查 |
| "同名冲突应报错而非静默选择" | **工程判断**。与 RTsql 既有错误面一致；用户可能偏好自动解析，两者都可行 |
| 内建操作名的替换粒度 | **未确认**。I099 写"按需求批准时点名的项交付"，具体可替换哪几项尚未定 |
| Level B 的安全面影响 | **未评估**。本次未做威胁建模；加密、注入拒绝面与 SQLSTATE 分类的相互影响未查 |
| 功能面清点的完整性 | **静态核对**。基于 planner 的 `Statement::` 匹配臂与拒绝点，不排除 sqlparser 还能解析但 RTsql 走了非预期路径的语句形态；未穷举 sqlparser 全部 AST 变体 |
| 触发器 DDL 的解析形态 | **已实测**（2026-11-29）。通用方言下 `CREATE TRIGGER` 报 Parse error（Expected an object type after CREATE），走不到 planner 的拒绝面；三个触发器相关的 `ALTER` 变体在 planner 被点名拒绝 |
| 操作版 CHECK（应用级断言）的可行性 | **推断**。引擎在哪一时刻调用它与操作上下文的快照语义如何对齐未设计；声明式 CHECK 不依赖这条 |
| 可查询系统表的成本 | **未评估**。把 `__tables` / `__columns` 放出来可查看似只改守护，实际涉及列定义与类型的外部表示，以及与用户表同名时的解析优先级 |
| 键编码的实现路线 | **未评估**。变长键 B-Tree 与哈希键 + 碰撞检测两条路线都未做工作量估算；非 INT 主键、非 INT 列 UNIQUE、组合 UNIQUE 三条拒绝共用这个前提 |
| `NON-INTEGER PRIMARY KEY` 放行 Decimal / Blob 的意图 | **来历已确认，意图未确认**。例外由 2026-11-14 的提交 `415f0b5` 引入，`tests/decimal_blob_test.rs:453-476` 固定了「声明 BLOB 主键、值不产生键」；提交标题之外的理由未记录。按 `to_key()` 的实际能力，两者与 Text 同样不产生键 |
| 视图 SQL 文本的格式耦合风险 | **已确认存在，未量化**。视图定义存 sqlparser `Display` 输出并在查询时重解析（`ddl_dml.rs:1938`、`query.rs:1449`），当前降级是查询级失败。sqlparser 升级实际打破多少旧视图未测过 |
| 视图 SQL 文本的跨版本字节稳定性 | **未确认**。`to_string()` 输出进入目录行，同一张表在不同 sqlparser 版本下的目录行字节是否相同未测 |
| IR 隔离层的工作量 | **未估算**。只统计了规模：七个模块里六个引用 sqlparser AST，共 11,806 行 |
| 窗口函数与键编码的档位 | **未评估**。总览表原先漏列；补入时档位与「本轮做不做」都没有依据，标为未定 |
| MS60 Iteration 004 七条完成定义与实际交付的差异 | **未逐条核对**。交付面以 MS60 条目 Status 为准 |

### 关键文件

- [Cargo.toml](../../Cargo.toml)、[ast.rs](../../src/parser/ast.rs)、[planner/](../../src/parser/planner/)、[placeholder.rs](../../src/parser/placeholder.rs)：解析层与依赖声明
- [planner/mod.rs](../../src/parser/planner/mod.rs)、[planner/ddl_dml.rs](../../src/parser/planner/ddl_dml.rs)、[planner/expression.rs](../../src/parser/planner/expression.rs)、[parser/error.rs](../../src/parser/error.rs)：语句分派、点名拒绝面与错误通道
- [executor/function.rs](../../src/executor/function.rs)、[executor/value.rs](../../src/executor/value.rs)、[executor/insert.rs](../../src/executor/insert.rs)：标量函数注册表、键编码、键位类型门
- [storage/data/table_manager.rs](../../src/storage/data/table_manager.rs)、[storage/btree/index_manager.rs](../../src/storage/btree/index_manager.rs)：二级索引键派生、定长键约束、系统表守护
- [storage/integrity.rs](../../src/storage/integrity.rs)、[cli/lifecycle.rs](../../src/cli/lifecycle.rs)、[cli/mod.rs](../../src/cli/mod.rs)：校验、目录自省入口、CLI 子命令
- [manager.rs](../../src/transaction/manager.rs)、[row_lock.rs](../../src/transaction/row_lock.rs)、[session.rs](../../src/transaction/session.rs)、[database.rs](../../src/database.rs)：事务生命周期、行锁现状、句柄生命周期
- [recovery.rs](../../src/wal/recovery.rs)、[writer.rs](../../src/wal/writer.rs)、[checkpoint.rs](../../src/wal/checkpoint.rs)、[buffer.rs](../../src/wal/buffer.rs)：WAL 与恢复
- [pipeline.rs](../../src/pipeline.rs)：两段限定名路由、事务内执行臂、附加写拒绝面
- [MS53-copy-allocation-row-lock.md](../docs/milestones/MS53-copy-allocation-row-lock.md)、[MS60-cross-file-commit.md](../docs/milestones/MS60-cross-file-commit.md)：行锁与调用方操作的现状、交付范围与 Non-goals
- [I098-multi-file-single-commit.md](../memory/improvements/I098-multi-file-single-commit.md)、[I099-caller-defined-operations.md](../memory/improvements/I099-caller-defined-operations.md)：改进条目的现行表述与未决项
- [file-pair-backup-boundary.md](../runbooks/file-pair-backup-boundary.md)：备份边界实测矩阵，也是静默失败形态的同类问题参照
- [m19-batched-full-regression.md](../runbooks/m19-batched-full-regression.md)：分批全量回归配方

后续制定路线时可使用本排序与判据，重新确认触发条件后再承诺工作。实施计划仍须补齐目标模块调查、场景与验收条件。

**与既有分析的关系**：[后续工作的优先级与依赖分析](future-work-priority-and-dependencies.md) 采集于 2026-10-27，覆盖改进条目清单的排序；本文覆盖 2026-11-29 会话讨论出的方向与新发现的前置问题，不重复其条目清单。该文引用的 `../memory/improvements.md` 在 2026-11-28 拆分为 `../memory/improvements/Ixx-*.md` 后已不存在，引用需按条目文件路径改。

## 修订记录

### 2026-11-29 第二次修订（复核 revision `8d4474d`）

只读核对后修改。没有运行测试或基准，没有改产品代码、路线或条目状态。逐项依据见正文对应小节。

| 位置 | 原文 | 改为 | 依据 |
|---|---|---|---|
| 增量热备（决策汇总、总览、本节） | pg_basebackup 式：checkpoint → 拷 `.db` → 拷 `.wal` → 校验 lsn 连续；短暂停；代码量小 | 停写备份：停写覆盖到拷贝结束，`.wal` 没有新增记录，不需要拷 WAL 和校验 lsn | WAL 是单个原地改写的文件（`src/wal/writer.rs:207`）；pg_basebackup 的不停写依赖 WAL 段保留或流式传输（[PostgreSQL 文档](https://www.postgresql.org/docs/current/app-pgbasebackup.html)） |
| 增量热备（新增「触发入口」） | 只有「备份子命令」一个入口 | 按嵌入式、命令行、`serve` 三种打开者分别定义；`serve` 没有入口 | 读写打开持独占锁（`src/storage/file_storage.rs:254`、`:429`）；SQL 层无 `CHECKPOINT` 语句 |
| 单写者守卫（决策汇总、总览、本节） | 守卫缺失是 correctness 隐患，越早越好；`begin()` 加显式互斥 | 先写并发 `begin` 的复现测试，按后果定形态；守卫与 L2 先定语义 | 后果没有复现；会话状态机已拒绝第二次 `begin`（`src/transaction/session.rs:50`） |
| sqlparser 与 IR 隔离层（决策汇总、总览、依赖本地化、约束表达式存什么、候选清单） | 自有 IR 序列化是正解；IR 隔离层是持久化解析器产物的前置；A 档「做」 | 约束表达式存 SQL 文本，解析失败时拒绝该表写入并点名；IR 隔离层改为触发式；「本轮做不做」标为待确认 | SQLite 的表、视图、触发器存 SQL 文本（[SQLite 文档](https://www.sqlite.org/schematab.html)）；视图先例（`src/parser/planner/query.rs:1451-1454`） |
| 用户定义语义 Level A+ | 下一步先做 CHECK 约束（操作版） | 第一位是触发器；CHECK 走声明式版 | 与「CHECK 约束的两版取舍」的结论对齐 |
| 总览表 | 没有键编码与窗口函数两行 | 补入两行，档位与「本轮做不做」标为未定 | 原文称窗口函数「价值最高」；四条拒绝都以键编码为前提 |
| 状态表述 | MS60 迭代 003「正在解除」、004「正在做」；L2「排在 MS60 收尾之后」 | 已交付；L2 的前置已满足；附加库写拒绝只剩 DDL；`CALL` 有专用臂 | MS60 条目 Status；`reject_attached_write` 五处调用全在 DDL（`src/parser/planner/ddl_dml.rs:1268` 等）；`src/pipeline.rs:329` |
| Decimal / Blob 主键 | 一段「待修的不一致」，未入清单，意图未确认 | 补来历（提交 `415f0b5`、`tests/decimal_blob_test.rs:453-476`），列入候选清单 | `git log -S`；`src/parser/planner/ddl_dml.rs:1382-1394` |
| 行号锚点 | 采集于 `9ae2a73` | 按 `8d4474d` 更新：`database.rs:794→938-940`、`transaction/mod.rs:34→36`、`planner/mod.rs:442、444→461、461-464`、`452、456→473、473-476`、`609→634`、`ddl_dml.rs:1436、1449→1437、1450`、`1391-1393→1390-1394`、`cli/mod.rs:453-480→143-245`、`query.rs:1449→1451-1454`；`MAX_KEY_LEN` 改指定义处 `src/storage/page_format/key.rs:4` | 逐个 `grep -n` 复核；sqlparser 的四个外部行号未变 |

未改动：基准数字、依赖许可清单、用户定义语义的差异化判断、点名拒绝各条的成本评估。

同日补充（登记 I101–I113 时用命令行实测；所用 release 二进制构建于 MS60 迭代 004 的提交之前，被测行为所在的文件此后未变）：缺口表的窗口函数、临时表、序列三行由「未实现」改为实测结果；Decimal / Blob 主键补重复插入实测；触发器 DDL 的解析形态由未确认改为已实测。

待确认一项：IR 隔离层本轮做还是不做。原文是「做」，它的前置（约束表达式持久化）已不成立，本文按「建议不做，待确认」记录，没有直接改成「不做」。
