# dump 隐式键渲染的判断报告

> Snapshot: [SNAPSHOT](../docs/SNAPSHOT.md)
> Captured revision: a3d07de（master，工作区干净，仅本文件未跟踪）
> Captured at: 2026-11-30
> See also: [后续工程方向、用户定义语义与依赖本地化](2026-11-29-engineering-directions-and-user-defined-semantics.md)

2026-11-30 MS62 轮遗留观察项的定向微观调查：dump 对隐式键 INT 首列渲染 `PRIMARY KEY`，restore 后 `__tables.explicit_primary_key` 由 `false` 翻转为 `true`，并使表进入 SMJ 连接资格集。本报告回答五个问题：机制全景、保真链、实际影响定级、处置选项成本/收益、判断与建议。全部行号按 HEAD `a3d07de` 核实；带「实测」标记的结论来自本会话 `/tmp/rtsql-probe` 临时库真实运行（release 二进制由本 revision 构建）。

## 目标与范围

1. `explicit_primary_key` 的全部消费点穷举；隐式键表与显式键表在引擎内的全部可观察行为差异。
2. dump→restore 往返各层面保真/偏差，含幂等性与 schema 输出对比。
3. 旗标翻转与 SMJ 资格变化的真实后果定级（正确性 / 性能 / 元数据真实性）。
4. 处置选项 A/B/C/D 及替代结构的成本/收益评估。
5. 定级判断与推荐处置、各选项对应流程。

范围限于该观察项本身；不评估 SMJ 执行器本身的实现质量，不评估隐式键语义的合理性（既定语义，MS10-T05 与 2026-10-03 用户决策在档）。

## 已确认事实、推断与未确认项

**事实**（代码 + 实测）：

- F1 渲染单点：`create_table_sql`（`src/cli/lifecycle.rs:1212`）PK 渲染条件是 `col.column_name == table.pk_column && ColumnType::Int`（:1229-1234），不读 `explicit_primary_key`。单源服务三消费面：`rtsql schema`（lifecycle.rs:590）、`rtsql dump`（lifecycle.rs:662）、交互会话 `.schema`（`src/cli/session.rs:851`）。
- F2 旗标置 true 唯一路径：DDL 声明主键。`src/executor/create_table.rs:103` 以 `node.primary_key.is_some()` 传入；无声明时执行器取首列为 pk（create_table.rs:74-83）。CTAS 臂恒 false（`src/pipeline.rs:1231`）；CSV import 自动建表走无声明 DDL 通道（`src/cli/lifecycle.rs:1050-1064` 注释明言沿用隐式键语义），同样 false。
- F3 旗标持久化：catalog 行尾段 1 字节（`src/storage/catalog.rs:1353` 写、:1598-1632 读，缺失字节读 false——legacy 兼容）。`TableMeta` 承载并在 ALTER/TRUNCATE 等路径透传（`src/storage/data/table_manager.rs:373,419,1035,1206,1250,1434,2173,2229,2307,2374`）。
- F4 行为消费唯一入口：`src/pipeline.rs:4584-4585`（catalog → `builder.set_explicit_primary_key`）→ planner 集合（`src/parser/planner/mod.rs:172-173,335-336`）→ 唯一判定点 `integer_pk_base_scan_join`（`src/parser/planner/query.rs:3484-3501`，:3495-3496 查集合）。该判定有三个计划消费点：单连接策略（query.rs:909-913，SMJ vs 哈希 `Join`）、重排首步偏好（query.rs:3848）、重排重建（query.rs:3895）。
- F5 元数据消费面：`__tables` 第 5 列（`src/executor/system_scan.rs:68`；虚拟注册列清单 `src/pipeline.rs:4842`）；视图行恒 false（system_scan.rs:85）。
- F6 确认非消费面：GC（`gc_table` 按键性不按旗标）、约束执行（键强制按 pk+INT，两侧实测一致）、backup（`db.backup_to` 文件级复制，`src/cli/lifecycle.rs:398,427`——catalog 字节保真，无此偏差）、catalog 行 kind/ISS52（独立字段，catalog.rs:2646 注释确认两字节并列各自独立）。
- F7 实测翻转：原库建 `t(id INTEGER, name STRING)`（无声明）→ `__tables` 查 `["t","id",false]` → dump 渲染 `"id" INTEGER PRIMARY KEY` → restore 后 `["t","id",true]`；EXPLAIN 由哈希 `Join` 变 `SortMergeJoin`。
- F8 实测保真面：数据行 SELECT 逐值一致；DuplicateKey 两侧一致；NULL 插入 INT 键位两侧都成功（affected_rows 1）且 NULL 键行在两种连接策略下都不入结果集；`rtsql schema` 与 `.schema` 输出原库/副本逐字节相同（渲染面不读旗标，天然自洽）。
- F9 实测幂等性：restore→再 dump 逐字节稳定；再 restore 旗标保持 true。翻转是**单向一次收敛**：`false → true → true → …`。副本之后再 dump/restore 不再有新偏差。
- F10 精确受影响类：仅「INT 首列隐式键表」。非 INT 首列隐式键表保真（不渲染 PRIMARY KEY，restore 后仍 false——实测表 `s(label STRING, num INTEGER)`）；显式键表保真（true→true）。CTAS 与 CSV import 自动建表的 INT 首列产物属同一受影响类。
- F11 SMJ 内存记账：`collect_keyed` 对**两侧全部行**逐行 charge 后内存排序（`src/executor/sort_merge_join.rs:114-133`）；哈希 Join 只对右侧建哈希记账、左侧流式探测（`src/executor/join.rs:1`「INNER JOIN using hash join algorithm」；SNAPSHOT 执行器段同载）。设置 `query_memory_limit` 时，同一 PK 等值大连接在副本上记账约为原库两倍。
- F12 等价性有规格断言：MS40 join change Iteration 001 交付记录明言「多重集合与同一输入上的哈希连接相同」；实测乱序键数据两侧输出序列一致（含 NULL 键行剔除一致）。
- F13 现状即文档化意图：SNAPSHOT:80 记启发式为「**写出的**整数 `PRIMARY KEY` 基表扫描等值内连接走排序合并」；README:336 记「tables without a declared primary key keep the unchanged implicit first-column behavior」。隐式键表不进 SMJ 是既定选择，不是疏漏。
- F14 restore 合同以行为等价为承诺：README:338「an old dump restores into a new database with equivalent rows」——承诺行等价，未承诺 catalog 字节等价；restore 本来就以「重放 DDL 的库」为产物定义。

**推断**（有代码依据、未实测）：

- I1 重排叶序差异：三表以上带 ORDER BY 的连接（重排候选门 query.rs:3733 要求 ORDER BY 非空），原库资格集为空 → `JoinOrder written`，副本资格集非空 → 可能 `JoinOrder estimated` 换叶序。结果多重集合不变（内连接交换律 + 输出列序保持书写装配，query.rs:3664-3666），计划树、性能与中间内存不同。
- I2 行序风险低：扫描对键控表走 PK 索引枚举（键序），两种策略输出序实测一致；无 ORDER BY 的行序本属未指定面。
- I3 选项 A 的注释补偿技术上可行（restore 的 `parse_stage` 全串解析跳过注释，lifecycle.rs:840-848 逐条以 AST Display 重放，注释不影响执行），但会改变「dump 文本 = 纯 DDL+INSERT、空库静默」的现有文本形状契约。

**未确认项**：

- U1 重排路径叶序差异未做三表实测（单/双表探针已覆盖 F7/F8；三表重排只核到代码路径）。
- U2 SMJ 在 `query_memory_limit` 下实际触发超限的临界规模未测（记账双倍由 F11 代码事实推出）。

## 调用链或数据流

翻转链（dump 侧）：

```
catalog 行（explicit_primary_key=false, pk_column=id, INT 首列）
  └─ create_table_sql (lifecycle.rs:1212)        ← 只读 pk_column+类型，不读旗标
       └─ "id" INTEGER PRIMARY KEY                ← dump :662 / schema :590 / .schema session.rs:851
```

翻转链（restore 侧）：

```
restore (lifecycle.rs:800) → parse_stage → 逐条 plan_stage/execute_stage (:847-874)
  └─ CREATE TABLE 含 PRIMARY KEY → build_create_table (ddl_dml.rs:1326, extract_primary_key :1458)
       └─ CreateTableNode.primary_key = Some → CreateTableExecutor (create_table.rs:74-83, :103)
            └─ create_table_with_constraints(..., explicit_primary_key=true) (table_manager.rs:1091-1099)
                 └─ catalog 行尾段字节 1 (catalog.rs:1353)
```

行为链（查询时）：

```
catalog 旗标 → TableMeta (table_manager.rs:373) → register_table (pipeline.rs:4584-4585)
  └─ planner explicit_primary_keys (mod.rs:172-173)
       └─ integer_pk_base_scan_join (query.rs:3484)
            ├─ :909  单连接：SMJ ↔ 哈希 Join
            ├─ :3848 重排首步偏好
            └─ :3895 重排重建
```

隐式与显式 INT 键表的可观察差异**全清单**：上述三个计划点 + `__tables` 第 5 列。键强制、NULL 键位、NOT NULL/UNIQUE/DEFAULT、GC、索引维护、事务、备份、`schema`/`.schema` 文本输出——全部相同（F6/F8）。

## 保真链结论（问题 2）

| 层面 | 往返保真 | 证据 |
|---|---|---|
| DDL 文本面 | 自洽但不保真于创建史：隐式表渲染出 PRIMARY KEY，副本 DDL 与原库 DDL 逐字节相同（渲染不读旗标） | F1、F8 |
| 目录旗标面 | **偏差**：`["t",false]` → `["t",true]` | F7 |
| 计划面 | **偏差**：哈希 Join → SortMergeJoin（单连接）；重排叶序可能不同（推断 I1） | F7、I1 |
| 数据面 | 保真：行、约束执行、NULL 语义全部一致 | F8 |
| 幂等性 | 一次 restore 后收敛，后续 dump/restore 无新偏差 | F9 |
| schema/.schema 输出 | 原库与副本逐字节相同——文本面无用户可见差异 | F8 |
| 受影响类边界 | 仅 INT 首列隐式键表；非 INT 首列、显式键、视图全部保真 | F10 |

## 实际影响定级（问题 3）

**正确性：无影响。** SMJ 与哈希连接在同等值内连接上多重集合相同（F12 规格 + 实测）；NULL 键、重复键、约束执行两侧一致（F8）。不存在「结果集不同」的路径。

**性能/资源：真实但温和。** 副本上 PK 等值连接改走 SMJ：双侧全量物化 + 排序记账约为哈希连接的两倍（F11），排序本身多 O(n log n)。设置 `query_memory_limit` 的部署中，原库可跑的大连接在副本上可能超限拒绝（推断 U2）。方向上这是「副本比原库更保守/更重」，不是正确性回退。

**元数据真实性：真实且可观察。** `__tables.explicit_primary_key` 是产品化可查询表面；「哪些表声明过主键」的查询在往返后给出不同答案。但按 restore 合同（F14），副本定义为「重放 DDL 的库」——旗标如实记录的是**副本**的声明状态，对副本自身并不撒谎；背离的是与原库创建史的可比性。

**实际踩到的工作流推演**：`CREATE TABLE t (id INTEGER, …)` 不声明键（或 CTAS / CSV import 自动建表）→ `rtsql dump` → `rtsql restore` → 副本上 ①EXPLAIN/连接性能与内存特征变化（F7/F11），②三表 ORDER BY 连接可能换计划（I1），③`SELECT … FROM __tables` 旗标列翻转（F7）。需要四个条件同时成立：INT 首列且未声明键、走 dump→restore、之后跑 PK 等值连接或查系统表。

## 处置选项评估（问题 4）

### A：渲染门加旗标（隐式键列不渲染 PRIMARY KEY）

- **改动面**：`lifecycle.rs:1229` 渲染条件追加 `&& table.explicit_primary_key`，单点单行；三消费面经单源同步变化。restore 通道零改动（无声明 DDL → 隐式建表路径已存在且被 CSV import 使用）。
- **保真效果**：完全保真。false 表 restore 后仍 false；显式表渲染不受影响；非 INT 首列现状已保真。
- **可观察行为变化**：隐式 INT 首列键表的 dump/schema 不再显示 PRIMARY KEY。语义信息无损——引擎「未声明 → 首列隐式键」语义使无 PK 的 DDL 重建后**仍是键控表**（duplicate 拒绝照旧）；损失仅是文本读者直观可见性。注释补偿可行（I3）但引入新文本形态，权衡后不建议随 A 一起做；README/SKILL 已有隐式键记载可承接读者教育。
- **额外代价**：CSV import 诚实面回退——`tests/import_input_surface_test.rs:359` 断言「自动建表的 schema 必须把首列渲染成 PRIMARY KEY」，这是 import change 有意的诚实渲染决策；A 把该面改回「看起来没键」。
- **测试影响面**（已逐一核实）：`src/cli/lifecycle.rs:1811,1846` 两处单测断言含 PRIMARY KEY 且夹具旗标 false（:1867 处断言只查 DEFAULT，不受影响）；`tests/cli_test.rs:1724`（legacy 夹具旗标 false 断言 dump 含 PK）、`:1835`/`:1850`（stock 夹具旗标 false 断言 dump+schema 含 PK）需翻转；`tests/import_input_surface_test.rs:359` 需翻转。`cli_test.rs:1101` 为显式声明表，不受影响；`test_dump_restore_roundtrip*` 系列断言数据与 INSERT 文本，不受影响。
- **风险**：低。渲染单点、restore 既有路径、数据面零变化。文档需同步（README:336「renders PRIMARY KEY only when the primary-key column is declared INTEGER」→「only when declared」；rtsql-docs SKILL.md:193 同型表述）。
- **流程**：改变可观察行为 → 必须建 change（plan→act→review），先行测试=翻转上述断言观察 RED。

### B：渲染保留 + restore 侧识别

- **技术可行性**：DDL 文本对显式/隐式完全同形（同一段文本两类库都产出），区分必须带外。可行载体是注释标记，但 restore 逐条执行的是 AST Display 文本（lifecycle.rs:848），注释不随语句走——需要在 restore 编排做文本级预处理、建立语句序→旗标映射、再回写 catalog（restore 现在只有 SQL 执行通道，无直接 catalog 写面）。
- **致命兼容问题**：标记方案下「无标记」二义不可解——旧版 dump（无标记）的显式键表会被按隐式处理，引入新的不保真方向；要解必须版本化 dump 格式。协议面、回写面、版本化三者叠加，成本远超 A 而收益相同。
- **结论**：技术上可做，结构上不收敛。**不推荐**。

### C：维持现状 + 文档化

- **改动面**：零代码。README（:336 附近或 dump→restore 兼容段）与 rtsql-docs SKILL.md 各加一句：「dump 将隐式 INT 首列键渲染为显式 PRIMARY KEY 声明；restore 后 `__tables.explicit_primary_key` 为 true，PK 等值连接计划由哈希改走排序合并（结果多重集合不变，内存记账更重）；一次 restore 后收敛，数据与约束完全保真」。
- **行为变化**：无。**测试影响**：无。**风险**：零实施风险；残余风险是用户对 `__tables` 查询结果的误解，文档降低但不消除。
- **流程**：纯文档修改 → 轻量路径，主分支直接提交，不建 change。

### D：引擎淡化显式/隐式区分

- **D1（SMJ 资格对隐式键开放，删 query.rs:3495-3496 门）**：把偏差「抹平」为两侧都走 SMJ。代价：存量隐式键表**不经 restore** 的计划立即改变（哈希→SMJ），F11 的双倍记账面扩大到所有隐式键表用户的 PK 连接——为消除一个保真瑕疵引入全局性能特征变化。SMJ 门是 MS40 有意交付的保守启发式（F13），SNAPSHOT 已文档化。测试面：`tests/sort_merge_join_test.rs`（633 行）与 `tests/explain_test.rs` 的断言基于显式声明表多数不破坏，但哈希连接侧隐式键表的计划断言需全查。流程：change + 明确动机；当前动机不存在（问题只在往返偏差）。**不推荐**。
- **D2（旗标弃用）**：catalog 格式兼容负担 + `__tables` 列失去语义，无对应收益。**否**。

### E：其他结构（本次调查发现）

- **E1**：仅 dump 加门、schema 保持渲染——需拆散 `create_table_sql` 单源，与 MS61 T6-a 刚完成的类型名单源化方向相逆。否。
- **E2**：restore 回放后按 dump 文本形态反向回写 catalog——同 B 的回写通道与新协议问题。否。
- **E3**：restore 合同重述（把旗标翻转定义为「restore 以 DDL 为准重建」的既定语义）——实质是 C 的一个措辞方向，可并入 C。

## 判断与建议（问题 5）

**定级：保真瑕疵级，非缺陷级。** 依据：正确性零影响（F8/F12）、数据与约束面完全保真（F8）、restore 合同本以行等价而非 catalog 等价为承诺（F14）；偏差限于目录旗标、等价计划族内的策略选择及其派生的性能/内存特征、`__tables` 元数据可比性。也高于纯文档级——`__tables` 是产品化可查询表面，往返后的元数据答案是真实变化的用户可见面，只是变化方向「副本如实记录副本的声明状态」（F14），不构成对副本自身的错误陈述。

**推荐：C（维持现状 + 文档化），A 作为用户在下列场景实际受益时的升级选项。**

理由：观察项的全部实际后果（计划/内存/元数据）都以「dump→restore 往返 + 后续 PK 连接或系统表查询」为前提，且无一触及正确性；C 以零风险消除误解面，与引擎既有「restore 重建当前格式」哲学（F14）一致。A 收益真实（旗标保真 + 计划稳定 + 大连接内存特征不漂移）但代价是 dump/schema 文本面的信息回退，尤其与 CSV import 既有诚实渲染决策（import_input_surface_test.rs:359）相抵——该项当初把「自动建表显示键控」当作正确行为交付。两相权衡，先文档、后按需升级是成本最小路径。B、D 不推荐（B 结构不收敛；D1 动机不足且扩大性能回退面）。

**若采纳 A 需要的流程**：完整 change（可观察行为变化）——plan（Gate 1 需求/BDD：隐式表 dump 不渲染、显式表渲染、import 面语义重决、幂等性不回退）→ act（先行测试=翻转本报告列出的 6 处断言观察 RED → 改 `lifecycle.rs:1229` 单点 → GREEN → 往返回归）→ review。同步文档：README:336、rtsql-docs SKILL.md:193。

**若采纳 C 需要的流程**：轻量文档修改（公共规则 › 轻量工作：不改可观察行为，主分支直接提交）——README 兼容段与 rtsql-docs SKILL.md 各一句；可选在 SNAPSHOT 约束执行条目补半句（旗标仅记录声明状态、dump→restore 后隐式 INT 首列表翻转为 true 属既定语义）。

**边界与失败路径**：本报告只读调查，未改任何代码/测试/记忆；探针库位于 /tmp/rtsql-probe（临时，不涉项目状态）。翻转链与行为链均无并发/错误分支分叉——旗标写入走 CREATE TABLE 提交点，消费点全部只读。

**关键文件**：`src/cli/lifecycle.rs`（create_table_sql :1212、dump :606、restore :800、backup :398）、`src/executor/create_table.rs`（:74-83、:103）、`src/pipeline.rs`（:4584-4585、:4842、CTAS :1214-1231）、`src/parser/planner/mod.rs`（:172-173、:335）、`src/parser/planner/query.rs`（:3484-3501、:909、:3848、:3895、:3733）、`src/parser/planner/ddl_dml.rs`（:1326、:1458-1475）、`src/executor/system_scan.rs`（:50-94）、`src/storage/catalog.rs`（:1353、:1598-1632）、`src/storage/data/table_manager.rs`（:1091-1099）、`src/executor/sort_merge_join.rs`（:114-133）、`src/executor/join.rs`、`tests/cli_test.rs`（:1101、:1724、:1835、:1850）、`tests/import_input_surface_test.rs`（:359）、`README.md`（:336、:338）、`/home/daivy/.agents/skills/rtsql-docs/SKILL.md`（:193）。
