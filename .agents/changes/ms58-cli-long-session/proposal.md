# 命令行长会话：需求、场景与不做的事

- 状态：Gate 1 已通过（2026-11-28 用户批准）
- 来源：`.agents/docs/milestones/MS58-cli-long-session.md`（Scope 含 I067、I076、ISS44）
- 相关条目：`.agents/memory/improvements/I067-repl-and-meta-commands.md`、`.agents/memory/improvements/I076-detach-attached-database.md`、`.agents/issues/ISS44-legacy-three-stage-profiling-exit.md`
- 基点：`master` @ `6c83ac7`，分支 `changes/ms58-cli-long-session`
- 采集日期：2026-11-28

## 目标

`rtsql <db>` 不带 SQL 进入进程内会话。库句柄、显式事务和附加库注册在语句之间保持；首批元命令与诊断元命令可用；附加库可以在会话内卸下；`RTSQL_PROFILING` 的旧三段计时表去掉，统一诊断是会话里唯一的性能观察出口。

## 需求

| ID | 需求 |
|---|---|
| R1 | `rtsql <db>`（有库、无 SQL、无子命令）进入会话。`rtsql` 不带参数仍是用法错误 exit 2。 |
| R2 | 打开选项与 one-shot 主命令相同：裸名解析、库不存在 exit 1 并提示 `rtsql new`（不创建文件）、`:memory:`、`--readonly`、`--key` / `--password-file` / `RTSQL_KEY`、`--busy-timeout`。打开失败的退出码与消息不变。 |
| R3 | stdin 是终端时输出提示符 `rtsql> ` 与续行 `   -> `，不是终端时不输出提示符。语句以引号和注释之外的 `;` 终止后执行，可以跨多行。EOF 结束会话。只含空白或注释的输入忽略。一行多条语句逐条按序执行。EOF 时残留的非空内容也执行。非 TTY 下逐条到达逐条执行，不等 EOF。 |
| R4 | 库句柄、显式事务、附加库注册跨语句保持。显式事务内读得到自己未提交的写入。 |
| R5 | 语句执行复用 one-shot 的逐条路径：计划、事务内执行、ATTACH 路由、渲染、错误分类与 SQLSTATE。初始输出格式同 one-shot。 |
| R6 | 语句或元命令失败时：TTY 写 stderr 后会话继续，显式事务保持打开；非 TTY 遇错即停，返回失败的退出码（SQL 3、锁 4、密钥 5、其余 1）。失败定位文案沿用 one-shot 的形状，不带总数。 |
| R7 | 会话结束时：未提交的显式事务先回滚（沿用 one-shot 的 stderr 提示），附加库全部关闭，主库 `close()`。退出码规则与 one-shot 相同：成功 0；关闭失败在原本成功时变为 1，已有失败码保留并在 stderr 报告。 |
| R8 | 信号。TTY 的 SIGINT 中断当前语句或清空当前输入，然后回到提示符；被打断的语句在显式事务内时回滚该事务并提示。SIGTERM 结束会话，exit 143。非 TTY 的 SIGINT / SIGTERM 与 one-shot 相同（130 / 143）。 |
| R9 | 元命令：`.quit`、`.help`、`.mode table\|json\|csv\|tsv`、`.tables`、`.schema [表]`、`.databases`。未知命令或参数错误写 stderr 并提示 `.help`。 |
| R10 | `.timer on\|off`。on 之后每条经语句管道的语句在 stderr 输出统一诊断的现有渲染，off 恢复默认。 |
| R11 | `.detach <别名>`：关闭并注销附加库，释放注册、句柄和文件锁。别名可以复用。显式事务进行中或别名不存在时拒绝，其余不动。 |
| R12 | 去掉旧三段表。设置 `RTSQL_PROFILING` 时主命令、import 与会话都不再输出它，也不提示；未设置时行为不变；旧出口的代码删除。 |
| R13 | 用户文档与 `--help` 反映会话入口，去掉「没有交互式 REPL」和「没有 DETACH」的表述。 |

## 场景缺口决策

### 用户裁定（2026-11-28）

| ID | 缺口 | 裁定 | 依据 |
|---|---|---|---|
| D1 | 行编辑与历史层如何交付 | 拆为里程碑内的后续变更。本变更的 TTY 输入按终端规范模式逐行读取，没有历史。 | `tests/` 没有伪终端夹具，该层无法经现有测试入口验收，命中里程碑的拆分信号。 |
| D2 | 非 TTY 下语句失败后的策略 | 遇错即停，与 one-shot 一致。 | 脚本与 agent 场景需要可预测的停止点。 |
| D3 | 诊断元命令的名称 | `.timer on\|off` | 沿用 sqlite3 的计时命令名；`stats` 与 `profile` 已被两个数据分析子命令占用。 |

### 默认假设（Gate 1 逐条供否决）

| ID | 假设 |
|---|---|
| A1 | 提示符写 stdout；是否交互只看 stdin 是否为终端。 |
| A2 | 续行判定用 sqlparser 的分词器找第一个 `;`，不写文本级分片器（I076 记录的「无自研分片器」不变量）。分词出错时把缓冲交给解析器，报它给出的解析错误。 |
| A3 | 语句失败文案为 `statement k failed: <错误>; statement: <文本>`；非 TTY 且 k > 1 时追加 one-shot 的前序语句状态说明。解析错误保持 `Parse error: …`。 |
| A4 | 元命令错误按 General（exit 1）计入非 TTY 的遇错即停；TTY 下不影响退出码。 |
| A5 | `.mode` 同时改变后续的结果渲染与错误渲染。`.mode` 与 `.timer` 不输出确认。 |
| A6 | `.tables` 每行一个表名，主库用户表在前，附加库的表写成 `别名.表名`。`.schema` 不带参数输出全部用户表的 DDL（复用 `rtsql schema` 的生成器）；带参数只输出该表，可写 `别名.表名`，表不存在报错。`.databases` 每行 `<名称> <路径>`，主库为 `main`，内存库的路径写 `:memory:`。 |
| A7 | `.detach` 的别名按小写匹配，与 ATTACH 注册一致。关闭失败时报错，别名保持注册。 |
| A8 | `.timer` 只配置主库的诊断。事务语句、ATTACH 与元命令不产生阶段耗时输出。 |
| A9 | `.quit` 立即结束会话，缓冲里的剩余输入不执行。 |
| A10 | 信号退出路径同样先回滚未提交的显式事务。 |
| A11 | SIGINT 只包围 SQL 语句执行和提示符等待。元命令执行期间到达的 SIGINT 在下一条提示符处被消费。 |
| A12 | 旧出口的删除范围：`src/profiling.rs` 整个模块（含 lib 公共模块 `rtsql::profiling`）、只为它存在的 `profiling: bool` 公共形参、`RTSQL_PROFILING` 的读取。tests 与 benches 的调用随签名调整。 |
| A13 | one-shot 与 import 不获得替代的诊断开关。 |
| A14 | 验证边界：两种模式共有的行为经真实入口验证（管道 stdin 的 `rtsql` 二进制）。TTY 专属行为（提示符、出错继续、SIGINT 中断）在本变更由会话核心的单元级测试覆盖：真实库、脚本化输入输出、注入信号源。真实终端的端到端验证留给行编辑与历史层那个变更的伪终端夹具。 |

## 场景草图

「已建库」指 `rtsql new app` 成功。「非 TTY」指 stdin 是管道或文件、stdout 被捕获。

### 会话入口与输入

**S1 非 TTY 脚本跑完**（Happy；R1 R3 R5 R7）
- 前置：已建库 `app`。
- 动作：stdin 送入 `CREATE TABLE t (id INT PRIMARY KEY);\nINSERT INTO t VALUES (1);\nSELECT * FROM t;\n` 后关闭。
- 结果：stdout 依次是三条语句的渲染（JSON：affected 0、affected 1、rows）；stderr 空；exit 0；输出中没有提示符。重开后 `SELECT` 读得到该行。

**S2 入口拒绝**（Sad；R1 R2）
- 前置：库 `missing` 不存在。
- 动作：`rtsql missing`，stdin 给 `SELECT 1;`。
- 结果：exit 1，stderr 为 `database 'missing' does not exist; create it first with: rtsql new missing`；不产生文件；stdin 不执行。
- 边界：`rtsql` 不带参数 exit 2，文案不变。

**S3 多行语句**（Edge；R3）
- 动作：stdin 送入 `SELECT\n  id\nFROM t\n;`。
- 结果：一条结果，语句只执行一次。

**S4 分号在字符串和注释里**（Edge；R3）
- 动作：stdin 送入 `CREATE TABLE s (v TEXT);\nINSERT INTO s VALUES ('a;b');\n-- ; 注释\nSELECT v FROM s; /* ; */`。
- 结果：三条语句各执行一次，注释行不执行。最后一段没有 `;`，EOF 时执行，读回 `a;b`。

**S5 空输入**（Edge；R3）
- 动作：stdin 送入 `\n;\n   \n-- x\n`。
- 结果：无输出，exit 0。

**S25 管道逐条交互**（Edge；R3）
- 动作：stdin 是保持打开的管道。写入一条语句，读到它的结果后再写下一条。
- 结果：每条语句到达后即执行并输出，不等 EOF。

### 事务与状态保持

**S6 显式事务跨语句，EOF 回滚**（组合；R4 R7）
- 前置：`t` 有 1 行。
- 动作：stdin 送入 `BEGIN;\nINSERT INTO t VALUES (2);\nSELECT count(*) FROM t;\n` 后 EOF。
- 结果：`count` 为 2；stderr 含 `uncommitted transaction was rolled back at exit`；exit 0；重开后 `count` 为 1。

**S7 提交与回滚生效**（Happy；R4）
- 动作：`BEGIN; INSERT INTO t VALUES (3); COMMIT; BEGIN; INSERT INTO t VALUES (4); ROLLBACK; SELECT count(*) FROM t;`
- 结果：`count` 比原值多 1。

**S24 事务语句错误**（Sad；R4 R6）
- 动作：`BEGIN; BEGIN;`，然后 `INSERT INTO t VALUES (6); COMMIT; SELECT count(*) FROM t;`。
- 结果：第二个 BEGIN 报 `transaction already active`，TTY 下会话继续且第一个事务仍在，INSERT 与 COMMIT 生效。
- 边界：没有事务时 `COMMIT` 报 `no active transaction`；非 TTY 下遇到这两个错误都会停。

**S22 跨库读写**（组合；R4 R5）
- 前置：`app` 有表 `t`，`other` 有表 `u`。
- 动作：会话内 `ATTACH 'other' AS o;`，然后对 `o.u` 执行 INSERT，再做跨库 JOIN。
- 结果：与会话外 one-shot 执行同一脚本的结果一致；`.detach` 之前 `o` 一直注册。

### 出错策略与收尾

**S8 非 TTY 遇错即停**（Sad；R6 R7）
- 前置：`t` 的主键 1 已存在。
- 动作：stdin 送入 `INSERT INTO t VALUES (9);\nINSERT INTO t VALUES (1);\nINSERT INTO t VALUES (8);\n`。
- 结果：第一条提交。第二条的 stderr 为 `statement 2 failed: Execution error: Duplicate key …; statement: INSERT INTO t VALUES (1); previous statement(s) were committed`；JSON 格式下是带 `sqlstate` 字段的单行对象。第三条不执行。exit 3。重开后 9 在，8 不在。

**S9 TTY 出错继续，事务保持**（组合；R4 R6）
- 动作：`BEGIN;`，`INSERT INTO t VALUES (1);`（重复键），`INSERT INTO t VALUES (5);`，`COMMIT;`，`SELECT count(*) FROM t;`。
- 结果：重复键的错误写 stderr 后回到提示符，会话继续。COMMIT 成功，`count` 比原值多 1。
- 边界：一条引用不存在表的 SELECT 失败后，后续语句仍可执行。

**S10 关闭失败**（Sad；R7）
- 前置：附加库 `close()` 失败。
- 结果：会话原本成功时 exit 1 并点名别名；已有失败码时保留并在 stderr 报告。
- 说明：会话与 one-shot 共用同一个收尾函数，该语义由既有单测 `attached_close_failure_preserves_primary_status` 继续覆盖。

### 信号

**S11 SIGINT**（取消；R8）
- TTY，语句执行中：显式事务内执行一条等锁的语句（另一句柄持有目标文件的独占锁）时按 Ctrl-C。语句被打断，显式事务回滚并提示，回到提示符，会话没有结束。
- TTY，等待输入：输入 `SELECT` 后按 Ctrl-C。当前行作废，缓冲清空，出现新提示符，会话没有结束。
- 非 TTY：阻塞在读 stdin 时收到 SIGINT，exit 130。

**S12 SIGTERM**（R8）
- 动作：TTY 或非 TTY 下，执行中或等待输入时收到 SIGTERM。
- 结果：未提交的显式事务回滚，附加库与主库关闭，exit 143。

### 元命令

**S13 `.mode`**（组合；R9 R5 R6）
- 动作：`.mode csv` 后执行 SELECT；再执行一条失败语句；`.mode json` 后再执行一条失败语句；`.mode xml`。
- 结果：SELECT 输出 CSV。文本模式下失败语句的错误在行尾带 ` [SQLSTATE …]`；JSON 模式下是单行 JSON 对象。`.mode xml` 报错。

**S14 `.tables` `.schema` `.databases`**（组合；R9 R4）
- 前置：`app` 有表 `t`，`other` 有表 `u`。
- 动作：`ATTACH 'other' AS o;` 后依次执行三个元命令。
- 结果：`.databases` 两行（`main` 与 `o`）。`.tables` 含 `t` 与 `o.u`。`.schema` 输出两张表的 DDL。`.schema o.u` 只输出 `u` 的 DDL。
- 边界：`.schema nosuch` 报错。

**S15 未知元命令**（Sad；R9）
- 动作：`.foo`。
- 结果：stderr 为 `unknown command or invalid arguments: '.foo'; enter .help for help`。TTY 下会话继续，非 TTY 下 exit 1。

**S26 `.help` 与 `.quit`**（R9 R7）
- 动作：`.help`；然后 `SELECT 1; .quit; SELECT 2;`。
- 结果：`.help` 列出全部元命令。`.quit` 后第二条 SELECT 不执行，库正常关闭，exit 0。

**S16 `.timer`**（R10）
- 动作：`.timer on` 后执行 SELECT；`.timer off` 后再执行一条；`.timer maybe`。
- 结果：打开时 stdout 只有结果，stderr 含 `diagnostics sql=…` 以及 `stage parse`、`stage plan`、`stage execute` 行。关闭后下一条语句不再输出。`.timer maybe` 报错。

### 卸下附加库

**S17 卸下后别名可复用，锁释放**（组合；R11 R4）
- 动作：`ATTACH 'other' AS o; INSERT INTO o.u VALUES (1); .detach o; ATTACH 'other' AS o; SELECT count(*) FROM o.u;`
- 结果：最后读到 1。
- 锁的观察：`.detach o` 之后、会话仍存活时，另一个进程能立即打开 `other`。

**S18 拒绝卸下**（Sad；R11）
- 动作：`ATTACH 'other' AS o; BEGIN; .detach o;`。
- 结果：报错点名事务进行中，`o` 仍注册（`.databases` 仍两行），事务仍在。
- 边界：`.detach nosuch` 报错点名别名不存在。非 TTY 下两种情况都停。

**S19 卸下时关闭失败**（Sad；R11）
- 结果：报错，别名保持注册，会话按 A4 继续。

### 打开选项

**S21 只读、内存库、加密库、锁等待**（组合；R2 R6）
- `--readonly` 会话：INSERT 被拒，SQLSTATE 25006，非 TTY exit 3。
- `:memory:` 会话：语句可用，不留文件。
- 加密库带 `--key`：会话可用。
- `--busy-timeout 0` 打开被锁的库：exit 4。

**S23 ATTACH 失败**（错误；R2 R6）
- 动作：ATTACH 一个被其他进程独占的库；ATTACH 一个已注册的别名。
- 结果：exit 4；exit 3。非 TTY 下会话停止。

### 旧三段表

**S20 旧表不再输出**（R12）
- 动作：设置 `RTSQL_PROFILING=1` 跑主命令（主键扫描、二级索引扫描、COUNT、事务内扫描、重复键失败）与 import。
- 结果：stderr 没有 `Time (µs)`；结果与错误文案和未设置时相同。
- 边界：未设置时输出逐字节不变，既有测试继续通过。

### 文档与帮助

**S27 文档与 `--help`**（R13）
- 结果：`README.md`、`README.zh-CN.md`、`rtsql-docs/SKILL.md` 有会话用法，不再含「没有交互式 REPL」和「没有 DETACH」。只读会话一节不再把 `DETACH` 列为 SQL 语句。`rtsql --help` 说明省略 SQL 进入会话。

## 明确不做

- 行编辑与历史层（D1，拆为后续变更）。
- PG Extended Query 与 `rtsql serve`（里程碑 `MS59-network-service-session.md`）。
- 跨文件一次提交（里程碑 `MS60-cross-file-commit.md`）。
- `.import`、`.dump`、`.open` 等其余元命令。
- one-shot 主命令的诊断开关；未设置 `RTSQL_PROFILING` 时 one-shot 与子命令的行为变化。
- 非 TTY 的「出错继续」开关。
- 新的 SQL 语义，包括 SQL 层的 DETACH 语句。
- 服务形态、认证与多用户。
- ISS44 文件与里程碑条目之间的处置表述、项目模型条目里对 `profiling` 的描述：由 docs-maintainer 与 experience-recorder 在收尾时处理，本变更只在交接里报告。

## 验证边界

见 A14。收尾验证的分级在各 Iteration Plan 里写明。

## Gate 记录

- Gate 1：PASS（2026-11-28）。用户批准需求 R1–R13、裁定 D1–D3 与默认假设 A1–A14。用户另裁定不加「出错继续」开关元命令，已列入「明确不做」。BDD 缺口扫描、场景缺口处理和场景草图均已完成，无跳过项。
- Gate 2：PASS（2026-11-28）。用户批准计划（`design.md`、`tasks.md` 与 `iterations/000-initial/000-initial.md`），并明确接受一项 SKIPPED：仓库级的 `cargo fmt --check` 与 deny clippy 在基点上为红，改用 `design.md` D14 的可归因质量门，仓库范围的清理另行安排。
- Gate 2（Iteration 001 的 Cycle）：PASS（2026-11-28）。用户批准 `iterations/001-session-core/000-initial.md` 的计划，并同意随之修正的 `design.md` D3、D7 与 `tasks.md` 的任务依赖。用户同时裁定不对 Iteration 000 审计里那例未捕获用例名的 `cli_test` 偶发失败做独立复现。
- Iteration 001 的 Review：首轮 `pending`（两条退出路径没有回滚未提交事务，重开后未提交的行可见），修复轮 `accepted`（2026-11-28）。
- Gate 2（Iteration 002 的 Cycle）：PASS（2026-11-28）。用户批准 `iterations/002-meta-commands-and-docs/000-initial.md` 的计划，并同意随之更正的 `design.md` D10（`.schema` 的 DDL 末尾带分号）。
