# RTsql

[English](README.md) | [简体中文](README.zh-CN.md) | [Agent 操作手册](rtsql-docs/SKILL.md)

RTsql 是一个用 Rust 编写的嵌入式关系型数据库。它使用 Tokio 任务执行异步 I/O，以单个主文件保存数据库，并通过一次性执行的 CLI 提供 SQL 执行和管理能力。

2026-10-28，在 Linux x86_64 上，`cargo build --locked --offline --release --bin rtsql` 得到 release 二进制。该二进制在路径含 `/` 的临时库上执行了 `CREATE TABLE t (id INT)`、`INSERT INTO t (id) VALUES (1)` 和 `SELECT id FROM t`，查询输出包含 `{"columns":["id"],"rows":[[1]]}`。同一组语句在静态 `x86_64-unknown-linux-musl` 二进制上完成。该二进制由 `CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=/opt/musl/x86_64-linux-musl-cross/bin/x86_64-linux-musl-gcc cargo rustc --locked --offline --release --bin rtsql --target x86_64-unknown-linux-musl -- -C target-feature=+crt-static` 构建，`ldd` 输出为 `statically linked`。macOS 本次未运行。仓库仍可交叉构建静态 RISC-V 64 Linux（musl）二进制，不依赖独立数据库服务。

## 快速开始

### 前置条件

- 安装了带 `cargo` 的稳定版 Rust 工具链
- 安装 `bash` 和常用 Unix 用户工具；`strip` 可选
- 从远程仓库获取源码时需要 Git

### 从源码安装

```bash
git clone git@github.com:daivy2333/RTsql.git
cd RTsql
./install.sh
source ~/.bashrc
rtsql --version
```

`install.sh` 会构建 release 二进制，将它安装到 `~/.local/bin`，在当前 shell 和对应工具可用时安装补全，并在需要时将安装目录写入 `~/.bashrc`。脚本不使用 `sudo`，也不调用单独的下载工具；构建时 Cargo 可能获取已声明的 Rust 依赖。

可指定其他安装前缀，或跳过补全安装：

```bash
./install.sh --prefix "$HOME/.local-rtsql"
./install.sh --prefix "$HOME/.local-rtsql" --no-completions
```

`--prefix` 只控制二进制位置；补全文件仍写入各 shell 的标准用户目录。

### 交叉构建 RISC-V 64 Linux（musl）

在 Linux 构建机上，RTsql 可交叉编译静态 RISC-V 64 二进制并打包待部署——脚本自身不执行 RISC-V 二进制：

```bash
rustup target add riscv64gc-unknown-linux-musl
./build-riscv64-musl.sh
```

目标固定为 `riscv64gc-unknown-linux-musl`；构建使用 `riscv64-linux-musl-gcc` 链接并启用 `+crt-static`，产物是完全静态的 RISC-V ELF，不依赖动态解释器。前置条件（`cargo`、`rustup`、`riscv64-linux-musl-gcc` 和 GNU `tar`）在构建前统一检查：缺失项会连同安装提示一起报告并停止——脚本不会自动安装、不使用 `sudo`、不上传任何产物，也不写全局 Cargo 配置。

成功执行后，产物发布到 `dist/riscv64gc-unknown-linux-musl/`：

- `rtsql`：strip 后的静态二进制
- `rtsql-v<version>-riscv64gc-unknown-linux-musl.tar.gz`：收录二进制与双语 README

`--output-dir DIR` 可指定其他输出根目录，`--help` 查看内置说明。将归档复制到目标设备后部署。交叉构建成功不等于运行验证：版本、CRUD、加密与恢复检查必须在真实 RISC-V 硬件上执行，本仓库不因交叉构建成功而声明这些运行检查通过。

### 建库与查询

```bash
rtsql new demo
rtsql demo "CREATE TABLE people (id INTEGER PRIMARY KEY, name TEXT, age INTEGER)"
rtsql --format table demo "INSERT INTO people VALUES (1, 'Ada', 36), (2, 'Lin', 41)"
rtsql --format table demo "SELECT id, name, age FROM people WHERE age >= 40"
rtsql schema demo
```

裸数据库名解析为 `$RTSQL_HOME/db/<name>.db`；默认基目录是 `$HOME/.rtsql`。参数中包含 `/` 时，RTsql 将其直接作为文件路径。

### 使用 SQL 事务

每次 CLI 调用只执行一次。需要把 `BEGIN`、事务语句和 `COMMIT` 或 `ROLLBACK` 放在同一个 SQL 参数中：

```bash
rtsql --format table demo "BEGIN; INSERT INTO people VALUES (3, 'Kai', 22); COMMIT;"
rtsql --format table demo "BEGIN; INSERT INTO people VALUES (4, 'Mira', 29); ROLLBACK;"
rtsql --format table demo "SELECT id, name FROM people ORDER BY id"
```

没有显式事务时，分号分隔的语句会逐条自动提交。输入结束时若仍有活动事务，RTsql 会回滚该事务，并在 stderr 提示回滚。

### 备份与恢复

```bash
rtsql dump demo > demo.sql
rtsql new demo-restored
rtsql restore demo-restored demo.sql
rtsql --format table demo-restored "SELECT id, name, age FROM people ORDER BY id"
```

`dump` 输出 SQL 文本，不会加密该文件；应按明文数据库导出数据保护。`restore` 要求目标数据库为空；文件参数使用 `-` 时从 stdin 读取 dump。

隐式键表的一条保真说明：未声明主键的表以首列为主键（引擎既定语义），`dump`——同 `rtsql schema` 与会话中的 `.schema`——在该列为 `INTEGER` 时会渲染出 `PRIMARY KEY`（键控真实存在，只是声明来源是隐式的）。`restore` 按渲染出的 DDL 重建，副本目录因此把该键记为已声明：`SELECT ... FROM __tables` 中的 `explicit_primary_key` 由源库的 `false` 变为 `true`，且该表在副本上的主键等值连接可能改走 `SortMergeJoin` 而非哈希连接——结果集相同，内存记账高于哈希连接。偏差仅限该目录旗标与连接计划两层：数据行、约束执行与渲染出的 schema 文本往返保真（`schema` / `.schema` 输出与源库逐字节相同），一次 restore 即收敛，后续 dump / restore 不再产生新偏差。

#### 备份边界与数据库文件族

备份有两条产品路径：`rtsql backup <db> <dest>` 产出自带验证的物理副本（见下），`dump` / `restore` 产出逻辑导出。磁盘上的一个数据库是由同一名字派生的三个文件组成的文件族——`<db>.db`、`<db>.wal`、`<db>.checkpoint`——文件级拷贝是否安全只取决于你拷到的是哪个状态。

`rtsql backup <db> <dest>` 以写入方独占锁打开源库，在停写窗口内（在途语句先完成、新写在闸门入口等待）把 WAL 折入主文件，对单一 `.db` 做字节级拷贝，并在报告成功之前先验证副本。`<dest>` 与数据库名同规则解析：裸名落在集中存储目录（`$RTSQL_HOME/db/<名>.db`），含 `/` 的路径直接使用。目标已存在时拒绝，绝不覆盖。验证默认自带，没有跳过验证的开关：

```bash
rtsql backup demo demo-backup          # 裸名目标 -> $RTSQL_HOME/db/demo-backup.db
rtsql backup ~/data/demo.db ~/backups/demo.db
```

验证在同一条命令内完成：副本写好后，RTsql 以只读方式打开它——经过与任何数据库相同的打开期检查——执行结构完整性扫描（即 `rtsql check` 的检查面），并把每个基表的行数与备份窗口内取样比对（视图仅是 schema 元数据，不参与计数）。成功输出一行——`backup ok: <N> tables, <M> rows, integrity verified`——退出码 `0`。完整性错误或行数不一致以退出码 `1` 结束并点名该 finding 或差异表与两侧行数。验证失败时源库与副本都保持原样：失败的副本留在磁盘上，重跑会因目标已存在被拒（先删除再重试）。源库被其他会话占用（包括正在运行的 `rtsql serve`）在 busy-timeout 预算耗尽后退出码 `4`；密钥错误退出码 `5`；加密源在备份与副本验证两侧都走 `--key` / `--password-file` / `RTSQL_KEY`。

**只在写入方干净关闭之后**（one-shot 命令在 close 时 checkpoint，WAL 已截断），单独拷贝 `<db>.db` 才等价于完整备份。写入进行中或崩溃之后，主文件只含已 checkpoint 的前缀：下表数据来自一个提交了 938 行中 937 行后被 `SIGKILL` 的会话，只拷主文件得到 **938 行中的 1 行**——静默不完整，打开时没有任何报错。

| 形态 | 结果 |
|---|---|
| 干净关闭后只拷 `<db>.db` | 完整（1 行 / 1 行） |
| 干净关闭后拷 `<db>.db` + `<db>.wal` | 完整 |
| 干净关闭后拷 `<db>.db` + `<db>.checkpoint` | 完整 |
| 有未 checkpoint 尾部时只拷 `<db>.db` | **不完整：938 行中的 1 行** |
| 有未 checkpoint 尾部时成对拷 `<db>.db` + `<db>.wal` | 完整（938 行，打开时经 WAL 重放） |
| 成对移动到另一目录（文件名不变） | 完整（938 行） |
| 只重命名主文件（`.wal` 留在原处） | **不完整：938 行中的 1 行**，且孤立的 `<db>.wal` 被忽略 |

伴生文件名由主文件名派生，因此任何重命名或移动都必须让 `<db>.wal` 与 `<db>.checkpoint` 随主文件以同一基名同行。写入进行中的文件级拷贝必须包含 `<db>.wal`；否则先让写入方关闭——或运行 `rtsql checkpoint <db>` 将 WAL 折入主文件——再对副本执行 `rtsql <db> "SELECT count(*) FROM t"` 确认。

这些配对规则不只是文档约定，而是打开期强制执行的：`.db` 与其 `.wal` 携带配对锚（头盐），任何一次打开——源库或备份副本——都会点名拒绝外来谱系的 `.wal`、外来或陈旧谱系的 checkpoint 位点、以及残缺或损坏尾部的 WAL。孤立或拼错名的伴生文件不会被静默信任。`rtsql backup` 产生的副本是单一 `.db`、无伴生依赖：以 checkpoint-clean 数据库的形态直接打开。

手工恢复路径：把副本的 `.db` 放回原名，再以读写方式打开一次——备份之后写入的 WAL 会照常在它之上重放，与在原主文件上重放完全一致。重放自洽的原因是备份窗口在拷贝前强制执行了 checkpoint：副本就是备份时刻的位点态，源库其后提交的内容都在它的 `.wal` 里并从那里重放。恢复后的文件集仍受文件族规则约束：拷回的 `.db` 与留存的 `.wal`/`.checkpoint` 保持同一基名。

由本版本创建或写入过的数据库在文件头携带 v2 配对锚；更早版本的 RTsql 二进制无法打开它们（文件头被按更新的版本拒绝）。这类库的副本是字节级一致的（加密库拷贝的是同一段密文），需要同一把密钥。

Schema 变更在语句边界持久：成功的 `CREATE TABLE`、`CREATE INDEX`、`CREATE VIEW`、`ALTER TABLE`（`ADD COLUMN`——可带 `PRIMARY KEY` / `UNIQUE` / `FOREIGN KEY`——`ADD CONSTRAINT` / `DROP CONSTRAINT ... CHECK`、`RENAME TO`）、`CREATE TABLE AS SELECT` 随语句提交将其 catalog 变更落盘——因此进程在其后任何时刻被杀死，重开仍能找到该 schema，且只处于语句前或语句后两种状态之一，不会半途——数据行由 WAL 重放恢复。剩余的崩溃窗口是 `DROP` 类语句（页释放为 checkpoint 基准）；之后用 `rtsql check <db>` 校验，或重新取一份 `rtsql backup` / `dump` / `restore`。

`rtsql delete <db>` 删除单个数据库文件族；`./install.sh --uninstall --purge-data` 在卸载时清空整个数据目录。两者均不可通过 RTsql 恢复。

### 删除数据库

```bash
rtsql delete demo --dry-run
rtsql delete demo
```

`delete` 删除 `<db>.db` 及其 `.wal`、`.checkpoint` 伴生文件，逐文件报告释放的字节数并以退出码 0 结束。派生密钥缓存文件已存在时，沿用同一逐文件报告：`--dry-run` 只列出它，实删则在主文件之后删掉它；缓存文件不存在时不增加输出行。它是文件级管理操作：不开库、不校验内容，加密库也无需 `--key`。库正被其他会话打开时以退出码 4 显式拒绝且不删除任何文件，缓存文件也不动；库不存在时以退出码 1 拒绝。伴生文件本就不存在时报 `absent`，不算错误。

### 创建加密数据库

```bash
rtsql new secure --key 'replace-with-a-password'
rtsql --key 'replace-with-a-password' secure "CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT)"
rtsql --key 'replace-with-a-password' secure "INSERT INTO notes VALUES (1, 'private')"
rtsql --key 'replace-with-a-password' secure "SELECT id, body FROM notes"
```

`--key` 高于 `--password-file`，`--password-file` 高于 `RTSQL_KEY`：

```bash
RTSQL_KEY='replace-with-a-password' rtsql secure "SELECT id, body FROM notes"
```

通过导出和导入迁移数据库：

```bash
rtsql dump demo > demo.sql
rtsql new secure-copy --key 'replace-with-a-password'
rtsql --key 'replace-with-a-password' restore secure-copy demo.sql
```

未提供 `--key`、`--password-file`、`RTSQL_KEY`，也没有有效的派生密钥缓存时打开加密库，向明文库提供口令，以及使用错误口令，都会返回退出码 5。有效缓存可以让同一规范路径在 900 秒内不带口令打开，命中不顺延到期时间。`rtsql key set`、`key remove` 和 `key status` 写入、删除和查看的是派生密钥，不是密码。空口令会在打开数据库前以退出码 2 拒绝。

### 卸载

在源码检出目录执行：

```bash
./install.sh --uninstall
```

该命令删除已安装的二进制和补全文件，保留 `$RTSQL_HOME`；未设置时默认保留 `$HOME/.rtsql`。

```bash
./install.sh --uninstall --purge-data
```

`--purge-data` 会先打印并删除数据目录。RTsql 无法恢复被该命令删除的数据。

## CLI 命令面

运行 `rtsql --help` 可查看内置帮助。主命令格式为：

```text
rtsql [OPTIONS] [DB] [SQL] [COMMAND]
```

| 命令 | 用途 |
|---|---|
| `rtsql <db> <sql>` | 执行一条 SQL 或分号分隔的 SQL 脚本 |
| `rtsql <db>` | 进入交互会话，从标准输入读语句 |
| `rtsql new <target>` | 创建空的裸名数据库或路径数据库 |
| `rtsql list` | 列出集中存储目录中的数据库 |
| `rtsql schema <db>` | 输出用户表 DDL（列类型渲染标准长名：`INTEGER`、`TEXT`、`FLOAT`、`BOOLEAN`、`DATE`、`TIMESTAMP`、`DECIMAL`、`BLOB`） |
| `rtsql dump <db>` | 将 DDL 和数据导出为 SQL 文本（同样的类型名渲染；`dump` → `restore` 往返可重建 schema 与数据） |
| `rtsql restore <db> <file>` | 将 dump 恢复到空数据库；`-` 表示 stdin |
| `rtsql import <db> <table> <file\|-> --csv` | 按表头列名导入 CSV，或按表头自动建表；`-` 表示 stdin；接受 `:memory:` 目标 |
| `rtsql delete <db> [--dry-run]` | 删除数据库及其 `.wal` / `.checkpoint` 伴生文件；`--dry-run` 只列出 |
| `rtsql checkpoint <db>` | 将已提交数据刷入主文件（截断 WAL、推进 checkpoint 位点）；文件级备份或交接前的干净同步点 |
| `rtsql backup <db> <dest>` | 在停写窗口内把数据库拷贝为单一 `.db` 并默认自带验证（副本只读打开 + 完整性扫描 + 逐表行数比对）；成功输出一行汇总。目标已存在或任一验证不一致退出码 `1`（副本留在磁盘，先删除再重试），源被占用 `4`，密钥错误 `5`；`<dest>` 与数据库名同规则解析（裸名 → 集中存储，含 `/` → 直接使用），绝不覆盖 |
| `rtsql check <db>` | 只读结构完整性扫描（页 census、catalog、数据链/溢出链、索引树）；损坏按行报告页位置与损坏语义，干净库输出单行确认。退出码：干净 `0`、存在 error 级 finding `1`（info 级不改退出码）、锁冲突 `4`、密钥错误 `5`；`:memory:` 与 `--readonly` 组合为用法错误（`2`）。不修复、不修改文件；存在未决 WAL 的库须先以读写会话打开完成恢复后再检查（纯读会话即可——打开即重放，读写关闭会截断曾含事务记录的 WAL） |
| `rtsql stats <db> <table>` | 汇总行数、空值率、去重值、范围和数值分位数 |
| `rtsql sample <db> <table> [n]` | 使用蓄水池抽样；默认 `n` 为 10 |
| `rtsql profile <db> <table> [--top n]` | 输出列画像和 String 高频值；默认 top 为 5，最大 20 |
| `rtsql serve <db> --listen <addr>` | 以 PostgreSQL 3.0 线缆协议向 TCP 客户端提供数据库服务，直到停机信号；见[数据库服务](#数据库服务) |
| `rtsql completions <bash\|zsh\|fish>` | 生成补全脚本；该命令不出现在 `--help` 中 |

### 交互会话

`rtsql <db>` 不带 SQL 时进入交互会话，从标准输入逐条读语句。语句以 `;` 结尾、可以跨行。经管道或文件（`rtsql <db> < script.sql`）输入时逐条执行、遇错即停，退出码与 one-shot 相同。终端里 Ctrl-C 中断当前语句或清空当前输入，EOF 或 `.quit` 退出；未提交的事务在退出时回滚。没有行编辑与历史。

会话里有八个元命令。它们不是 SQL，不需要 `;`，一行一条：

| 命令 | 用途 |
|---|---|
| `.quit` | 结束会话 |
| `.help` | 列出命令 |
| `.mode table\|json\|csv\|tsv` | 设置之后的输出格式 |
| `.tables` | 列出主库与附加库的用户表 |
| `.schema [NAME]` | 输出 CREATE TABLE 语句，带 NAME 时只输出该表 |
| `.databases` | 列出主库与附加库 |
| `.timer on\|off` | 在 stderr 输出每条语句的阶段耗时 |
| `.detach NAME` | 卸下附加库 |

### 只读会话

`rtsql --readonly <db> <sql>` 以 advisory 共享锁打开数据库（默认读写打开为独占锁），因此多个只读会话可以同时观察同一个文件，而写会话仍然独占。

- **多读单写**：只读会话之间共享锁；读写会话排除只读者与其他写者，只读会话也排除读写会话。锁冲突按可配置预算等待——`--busy-timeout <毫秒>` 或 `RTSQL_BUSY_TIMEOUT`，默认 5000 ms；`0` 仅等待内部 ~8 ms 可见性下限窗口——预算耗尽后才以退出码 `4` 拒绝。该预算对全部开库命令生效，独占锁与只读共享锁同侧；`:memory:` 接受并忽略，`delete` 的锁探测永不等待。
- **无未决 WAL**：只读会话不执行恢复，因此 `.wal` 中仍有未重放记录时拒绝打开，错误文案点名需以读写模式完成恢复，退出码为 `1`。
- **零写入**：不运行恢复也不 checkpoint，`INSERT` / `UPDATE` / `DELETE` / `UPSERT` / `REPLACE` 与全部 DDL 在计划期以 SQLSTATE `25006` 拒绝（退出码 `3`）；`SELECT`、`ATTACH` 与事务语句不受限。CLI 输出会点名该代码：文本格式在 stderr 错误行尾附加 ` [SQLSTATE 25006]`，`--format json` 以 stderr 单行 JSON 对象报告错误并携带 `sqlstate` 字段（错误无分类时省略字段）。
- **跨库**：只读会话内的 `ATTACH` 将附加库也以只读模式打开。
- **加密库**：照常传入 `--key`、`--password-file` 或 `RTSQL_KEY`。同一规范路径上的有效派生密钥缓存也可以打开，口令错误仍为退出码 `5`。
- **仅主命令**：`--readonly` 与生命周期或分析子命令组合是用法错误（退出码 `2`）——这些子命令维持读写打开。

### 单写者会话

同一次打开的数据库内（库用途下包括同一次打开的 `Database` 克隆），写语句取进程内写闸门，并发写者得到确定的合同：

- **显式事务持闸门至终结：** 显式事务的首个写语句取得独占写闸门并持有到该事务 commit 或 rollback；同事务后续写语句直接进入、不重取。`BEGIN` 与读语句不取闸门，语句失败不中止事务。
- **第二写者先排队、超时点名：** 另一写事务的首个写语句在同一 busy-timeout 预算内于闸门等待——`--busy-timeout <毫秒>` / `RTSQL_BUSY_TIMEOUT` / `Database::open_with_lock_wait`（默认 5000 ms；`0` 为进程内即时判定）。持有者在预算内终结时，排队写者继续执行、两事务效果按序全量落地（先提交者的更新不再被覆盖）；预算耗尽时该语句以 `database is locked` 错误按语句级失败拒绝（退出码 `3`），事务保持活跃、可在持有者终结后重试。
- **auto-commit DML 与 CALL 写独占：** auto-commit 的 `INSERT`、`UPSERT`、`INSERT ... SELECT`、`UPDATE`、`DELETE` 或 `CALL` 写语句自身即完整事务，在所有隔离级别取独占闸门、持至该语句返回即释放；并发写串行执行（并发同行自增串行等价，同主键并发插入恰一成功一 `Duplicate key`）。
- **auto-commit DDL：** 默认 Repeatable Read 与 Read Committed 下，auto-commit DDL 语句（`CREATE TABLE`、`CREATE TABLE AS SELECT`、`CREATE INDEX`、`ALTER TABLE`、`DROP INDEX`、`TRUNCATE`、`CREATE VIEW`、`DROP VIEW`、`DROP TABLE`）取共享写闸门，因此与独占持有者（auto-commit DML/CALL、显式事务首写、`backup` 停写窗口）互斥；DDL 语句之间按既有按表窄化合同并发（同表在途窄化按既有合同对同表并发 DDL 点名拒绝或等待、拒绝对该表的读，跨表不受影响）。Serializable 下全部 auto-commit 写语句（含 DDL）取独占闸门。
- **跨文件事务：** 路由 DML 写语句（目标表解析到附加库的语句）另以参与事务 id 取该文件的独占闸门；commit / rollback 对 roster 全员（主库与各参与库）逐一释放。注册操作处理器内发出的写入不取附加文件的闸门，仅由 `CALL` 语句对主库闸门的持有覆盖。
- **跨进程竞争不变：** 其他进程仍在打开期遇到 advisory 文件锁——busy-timeout 预算耗尽后 `database is locked`、退出码 `4`。进程内闸门复用同一预算通道与同一错误族，不新增退出码类别。

### 内存数据库

`rtsql :memory: <sql>` 让整个会话在内存中运行。SQL 面完整可用（含 DDL、事务与 `ATTACH`），且不创建任何文件：没有 `.db`、`.wal` 或 `.checkpoint` 伴生文件，`close()` 与 `checkpoint()` 都是无操作，进程退出即丢弃全部数据。

生命周期子命令、`--key`、`--password-file`、`RTSQL_KEY` 与 `--readonly` 对 `:memory:` 都是用法错误（退出码 `2`），并且不创建缓存目录。

### 跨库会话

一个 CLI 会话可用 `ATTACH '<路径>' AS <别名>` 注册其他数据库文件，并用限定名（`别名.表`）访问；裸名始终指向主库。会话在其生命周期内持有每个附加文件的 advisory 锁，`--busy-timeout` 预算对这些锁的等待与对主文件完全一致。

```bash
rtsql app "ATTACH 'orders' AS o; \
  INSERT INTO o.recent SELECT id, name FROM t WHERE id > 100; \
  SELECT COUNT(*) FROM o.recent"
```

- **写入路由到附加文件**：对 `别名.表` 的 `INSERT`、`UPDATE`、`DELETE` 及 upsert 形态在该文件上执行，使用其自身的事务、WAL 与缓冲池。`BEGIN` 之外每个文件独立提交：某条语句失败时，之前的语句保持已提交——包括写到其他文件的那些。
- **显式事务跨文件：** `BEGIN` 内对附加库的写入加入该显式事务。`COMMIT` 与 `ROLLBACK` 覆盖事务写过的每个文件；语句失败时整个事务回滚，附加库上的写入一并回滚。
- **DDL 仅限主库**：附加库只接受查询与 DML——对附加目标的 `CREATE TABLE`、`DROP TABLE`、`CREATE TABLE AS SELECT` 及其他 DDL 在计划期点名拒绝。
- **`INSERT ... SELECT`**：`INSERT INTO <既有表> SELECT ...` 先完整物化源行，再走常规插入路径写入。源可以跨库 JOIN、写回自身目标表（只消费语句开始前读到的行），并支持 `ON CONFLICT DO NOTHING` / `DO UPDATE` 或 `REPLACE INTO`。显式列清单按位置映射，省略列取声明的 `DEFAULT` 或 `NULL`；源失败则目标零变化，空源报告 `affected_rows: 0`。
- **只读会话**以只读模式打开附加库，所有写入照常以 SQLSTATE `25006` 拒绝。
- **会话内查看与卸下**：`.databases` 列出主库与附加库及其路径；`.detach <别名>` 关闭附加库并释放别名与文件锁——显式事务进行中拒绝，之后同一别名可以复用。one-shot 调用中附加库保持注册到调用结束。

### 按 WAL 大小自动 checkpoint

读写会话在「自上次 checkpoint 以来累计追加的字节数」达到水位时自动 checkpoint，使长会话的 `.wal` 保持有界。检查发生在每个提交边界（auto-commit 语句提交后、显式 `COMMIT` 后）；同一会话内仍有其他活跃事务时顺延到后续提交边界。

- **默认值**：16 MiB。常规会话远低于该值，行为与既有语义一致——只有 `close()` 与显式 checkpoint 才截断 WAL。
- **显式命令**：`rtsql checkpoint <db>` 按需执行同样的截断并输出一行确认——干净库报告 `no pending work` 且仍以退出码 `0` 结束。外部备份或文件交接前以它为同步点。
- **环境变量**：`RTSQL_WAL_CHECKPOINT_BYTES=<字节数>` 覆盖水位；库内经 `Database::set_checkpoint_bytes_threshold` 可设置同一值。取 `0` 表示禁用自动 checkpoint——WAL 持续增长，`close()` 仍执行完整 checkpoint。
- **非法值**：非数字、负数与溢出在打开数据库**之前**拒绝，报错文案点名变量名并回显非法值（退出码 `2`），不创建任何文件。
- **失败传播**：自动 checkpoint 失败时，触发该边界的语句收到点名 checkpoint 失败的错误（退出码 `3`）。该语句已提交的数据保持可用——提交先于 checkpoint 完成 fsync，后续提交边界会自然重试。
- **只读与内存会话**：两者都不持有 WAL 通道，该设置对其无效。

### 数据库服务

`rtsql serve <db> --listen <addr>` 以读写模式打开数据库，在 TCP 地址上向 PostgreSQL 3.0 线缆协议客户端提供服务，而不是执行后退出。语句保持与 one-shot 相同的完整 SQL 面，每个连接共用单写者引擎，进程持续运行直到收到停机信号。

```bash
rtsql serve app --listen 127.0.0.1:5432
rtsql serve app --listen 127.0.0.1:5432 --max-connections 32
```

- **监听地址**：`--listen` 默认 `127.0.0.1:5432`。无法按 `ip:port` 解析的值在开库之前以退出码 `2` 拒绝（回显非法值）；无法绑定的地址（如端口已被占用）以退出码 `1` 拒绝，文案点名该地址。
- **连接上限**：`--max-connections`（默认 16）限制同时执行的连接数。超出的连接在 TCP 层被接受但排队：其握手响应等到有空位后才到达，不会被拒绝。`0` 为用法错误（退出码 `2`）。
- **打开选项**：数据库与主命令一样以读写模式打开，`--key` / `--password-file` / `RTSQL_KEY`、`--busy-timeout` / `RTSQL_BUSY_TIMEOUT` 以及 WAL 与查询内存环境变量照常生效。`:memory:` 与 `--readonly` 为用法错误（退出码 `2`）；库不存在退出 `1` 并指引 `rtsql new`；密钥错误退出 `5`；文件被其他写者独占时在 busy-timeout 预算耗尽后退出 `4`。
- **优雅停机**：`SIGINT` 或 `SIGTERM` 停止接受新连接并关闭全部连接——未提交的语句按引擎取消合同被丢弃——随后执行 `close()`（checkpoint）并以退出码 `0` 结束；已提交数据重开完好。数据库仍在打开阶段时，同样的信号以 `130` / `143` 退出且不执行 `close()`，与 one-shot 一致。`SIGKILL` 没有优雅路径。
- **范围**：监听面是 RTsql SQL 面之上的 PostgreSQL 3.0 线缆协议（简单查询与扩展查询）。不执行客户端认证——启动报文中的任意用户名与数据库名都被接受——也不支持 TLS。

### 输出格式

`--format` 接受 `table`、`json`、`csv` 和 `tsv`。未显式指定时，交互式终端默认使用 `table`，其他环境默认使用 `json`。`table` 格式将超过 64 字符的单元格（含表头）截断为前 61 字符加 `...`；`json`、`csv`、`tsv` 始终全值保真。

脚本可以在一次调用中以 `;` 分隔携带多条语句。每条语句按顺序各自 auto-commit 执行，失败时以语句序号定位并停止。`--format json` 下输出为 JSONL——每条语句一行独立 JSON 对象——成功的 DDL 语句与其他零行语句一样输出 `{"affected_rows":0}`。

### 退出码

| 退出码 | 含义 |
|---:|---|
| 0 | 成功 |
| 1 | 一般 I/O、存储或格式错误 |
| 2 | CLI 用法错误 |
| 3 | SQL 解析或执行错误 |
| 4 | 数据库已被其他进程锁定（`--busy-timeout` 预算耗尽后） |
| 5 | 加密密钥错误 |
| 130 / 143 | 被 SIGINT / SIGTERM 终止 |

## SQL 与引擎能力

- **DDL 与 DML：** `CREATE TABLE`、`ALTER TABLE`（`ADD COLUMN`、`DROP COLUMN`、`ADD CONSTRAINT` / `DROP CONSTRAINT ... CHECK`、`RENAME TO`）、`DROP TABLE`、`SELECT`、`INSERT`（含 `ON CONFLICT DO NOTHING` / `DO UPDATE` 与 `REPLACE INTO`）、`UPDATE`、`DELETE`。
- **查询：** `WHERE`、`JOIN`、`GROUP BY`、`HAVING`、`ORDER BY`、`LIMIT`、`OFFSET`。
- **表达式：** `IN`、`BETWEEN`、`LIKE`、`IS NULL`、`NOT`、`CASE`、`COALESCE`、`CAST` 和算术运算符。
- **标量函数：** `upper`、`lower`、`length`、`substr`、`replace`、`trim`、`abs`、`round`、`floor`、`ceil`。
- **日期时间：** `DATE`、`TIMESTAMP`、`now`、`date`、`year`、`month`、`day`、`hour`、`minute`、`second`、`date_trunc`、`datediff` 和 `INTERVAL` 算术。
- **子查询：** 标量子查询——可用于 `WHERE` 比较与选择清单，含关联子查询（相同关联参数复用语句级结果）——以及 `IN`、`EXISTS` 与派生表。标量子查询返回多行时点名拒绝（`Subquery returns multiple rows`）；空结果按 `NULL` 参与三值比较；`JOIN` 基座的 `WHERE` 中仍维持点名拒绝。
- **分组：** 可按列、别名、表达式文本或序号执行 `GROUP BY`。
- **聚合表达式：** 聚合可嵌套于 SELECT 值表达式（`SELECT MAX(id) + 1`）、`HAVING` 条件（`HAVING MAX(id) + 1 > 2`）与聚合查询 `ORDER BY` 键（`ORDER BY MAX(v)`）；选择清单可与纯常量混排（`SELECT MAX(id), 1`）；同一聚合调用多次出现共享一个输出列。`WHERE`/`JOIN ... ON` 内聚合、聚合嵌套、无 `GROUP BY` 的非聚合列引用在计划期点名拒绝。
- **窗口函数：** `ROW_NUMBER`/`RANK`/`DENSE_RANK`、`LAG`/`LEAD`，以及 `COUNT`/`SUM`/`AVG`/`MIN`/`MAX`/`GROUP_CONCAT` 带 `OVER`，支持 `PARTITION BY` 与 `ORDER BY`；默认帧在无 `ORDER BY` 时为整个分区，有 `ORDER BY` 时为 `RANGE UNBOUNDED PRECEDING..CURRENT ROW` 的运行累加，另接受 `ROWS BETWEEN` 各边界形态。窗口算子计入每语句查询内存上限并出现在 `EXPLAIN` 输出中。`QUALIFY`、命名 `WINDOW` 子句、`GROUPS` 帧、带偏移 `RANGE` 帧、排名函数的显式帧以及 `NULLS FIRST`/`NULLS LAST` 排序限定词在计划期点名拒绝。
- **常量查询：** 支持 `SELECT 1 + 1` 等无 `FROM` 表达式。
- **事务：** 显式库 API 事务，以及 CLI `BEGIN` / `COMMIT` / `ROLLBACK` 会话。
- **MVCC：** 默认 Repeatable Read，也可通过 `Database::open_with_isolation` 选择 Read Committed 或 Serializable。默认 Repeatable Read 的显式事务读取 begin 快照（不读未提交写、可读己之写、跨语句不读 begin 之后的新提交、同事务内同一行只返回自身版本）；auto-commit 查询读语句开始时点的视图。Repeatable Read 事务基于过期 begin 快照写入其他事务已提交修改的行时返回 SQLSTATE `40001` 并毒化整笔事务（后续语句、游标打开与 `COMMIT` 均返回 `40001`，`COMMIT` 整笔回滚，`ROLLBACK` 成功后可整笔重试）；互不相交写与写偏斜形态不因其他提交中止（Repeatable Read 不承诺防写偏斜）。所有隔离级别的 auto-commit DML 与 CALL 写语句（`INSERT`、`UPSERT`、`INSERT ... SELECT`、`UPDATE`、`DELETE`、`CALL`）均取独占写闸门串行（并发同行自增串行等价，同主键并发插入恰一成功一 `Duplicate key`）；默认 Repeatable Read 与 Read Committed 下 auto-commit DDL 取共享写闸门——与独占持有者（DML/CALL、显式事务首写与 backup 停写窗口）互斥，DDL 之间按既有按表窄化合同并发；Serializable 下全部 auto-commit 写语句（含 DDL）取独占闸门。锁等待预算耗尽仍为 `DatabaseLocked`。Read Committed 保持语句视图与无 `40001` 分流；Serializable 保持保守全局首写判据、`40001` 毒化与跨文件组中止。不提供并行多写者与跨进程写，DDL 不在 Repeatable Read/Serializable 保证内。
- **存储：** 持久化 schema、B-Tree 主键索引、带帧校验和的 WAL、checkpoint、崩溃恢复和页复用。`CREATE INDEX` 可在全部可键控类型——`INTEGER`、`FLOAT`、`TEXT`、`BOOLEAN`、`DATE`、`TIMESTAMP`、`DECIMAL`、`BLOB`——上建非唯一二级索引，单列或多列组合，并回填存量行。索引列上的等值谓词命中的行集与「存储值逐值比对」严格一致——引擎按存储值核验候选行——且与全表扫描严格一致：同行集、不重复、不漏行，任意表规模成立，重启与崩溃恢复两态一致。键为 32 字节且无值长度上限：超过键宽的值完整入树，不截断，不给列加长度上限。键列全为 `INTEGER` 的索引还按有符号数值序服务范围谓词，范围结果还包含未入树且谓词成立的行，与全表扫描相同。含非 `INTEGER` 键列的索引使用哈希派生键，只做等值——范围谓词回退为带同一过滤条件的扫描，结果相同（`EXPLAIN` 中读索引显示 `IndexScan`/`IndexScanAll`，回退显示 `DataScan`）。本版本之前建的单列 `INTEGER` 索引保持原字节：等值不变，范围仍扫描。
- **长值存储：** 超过单页内联容量（约 4KB）的行值自动经溢出页链存取，无人为长度上限。溢出对 SQL 层透明：`INSERT`/`UPDATE`/`SELECT`、`dump`/`restore`/`import`、崩溃恢复、GC 与 `DROP TABLE`/`TRUNCATE` 释放、加密库、`:memory:` 与只读会话同等可用（此前超过页容量的行以 `No enough space in page` 失败，该失败形态已终止）。
- **运行形态：** 共享锁上的只读会话（多个并发读者、零写入），以及全程驻留内存的 `:memory:` 数据库。

引擎使用显式类型检查和三值谓词逻辑，不会隐式转换不兼容的 SQL 类型。

### 约束

`CREATE TABLE` 接受的每一条约束要么被执行面强制，要么在计划期点名拒绝——声明的约束绝不会被静默忽略。

- **NOT NULL** 在 `INSERT` 与 `UPDATE` 强制。违反的写入以 `NOT NULL constraint violation: column '<列名>'` 失败，零副作用。
- **UNIQUE** 对全部可键控类型——`INTEGER`、`FLOAT`、`TEXT`、`BOOLEAN`、`DATE`、`TIMESTAMP`、`DECIMAL`、`BLOB`——强制，单列与组合（多列）声明皆可，经专属内部唯一索引实现；重复值以 `Duplicate key` 拒绝，`NULL` 豁免（任一约束列为 `NULL` 的行不携带键），且重启与崩溃恢复后强制保持。声明在主键列上的 `UNIQUE` 由主键既有唯一性消费，不建第二索引。未声明显式 `PRIMARY KEY` 的表，声明在其首列上的 `UNIQUE` 对全部可键控类型同样强制：`INTEGER` 首列随隐式首列键走，非 `INTEGER` 首列经其自有唯一索引强制——这样的列也可作 `UPSERT` 显式冲突目标。`NaN` 永远不能作为键值：库 API 会点名拒绝 `NaN` 键值（`invalid key value ...: NaN is not a valid key value`）且零副作用，CLI 无法构造出 `NaN`（`CAST('NaN' AS FLOAT)` 求值为 `NULL`）。
- **PRIMARY KEY** 可声明在全部可键控类型——`INTEGER`、`FLOAT`、`TEXT`、`BOOLEAN`、`DATE`、`TIMESTAMP`、`DECIMAL`、`BLOB`——上，且每一种都被强制：重复值以 `Duplicate key` 拒绝，主键等值查询走主键索引（`EXPLAIN` 显示 `IndexScan`；非 `INTEGER` 类型的键字节为 32 字节哈希派生键，因此这类主键上的范围谓词不走索引有序访问，改为带过滤条件的扫描）。未声明主键的表沿用首列隐式主键既有语义：`INTEGER` 首列的重复首列值按主键唯一性拒绝，`FLOAT`、`TEXT` 或 `NULL` 首列允许重复。
- **CHECK** 在列级或表级声明（可用 `CONSTRAINT <名>` 命名），在 `INSERT`、`UPSERT`、`UPDATE`、`INSERT ... SELECT` 与 `ALTER TABLE ADD COLUMN`（校验存量行）上强制。违反以 `CHECK constraint '<名>' violated for table '<表>': <列> = <值>` 失败，零副作用；`UNKNOWN` 视为满足。定义随目录持久化，重启与崩溃恢复后仍在，由 `rtsql schema` 与 `rtsql dump` 渲染，`rtsql restore` 重建后生效。子查询、`NOW`、占位符与引用其他表列在计划期点名拒绝。`ALTER TABLE ADD CONSTRAINT [<名>] CHECK ...` 先校验存量行——违反以同一消息失败、表保持不变——`ALTER TABLE DROP CONSTRAINT <名>` 移除定义；删除后的约束可以同名重加，重名拒绝，变更在语句提交点持久。嵌套深度超过 16 层的 `CHECK` 表达式在计划期点名拒绝（SQLSTATE `0A000`）——点名约束与表，进程不受影响；长等值析合链应改写为 `IN`。
- **FOREIGN KEY** 在列级（`pid INTEGER REFERENCES parent(id)`）或表级（`FOREIGN KEY (pid) REFERENCES parent(id) ...`）声明，可具名或自动命名（`<表>_<列>_fkey`），被引用键可为任意可键控类型，且在全部写路径强制——`INSERT`、`UPSERT`（含 `REPLACE INTO` 与 `DO UPDATE`）、`UPDATE`、`INSERT ... SELECT` 与 `CALL` 操作。违反以 `FOREIGN KEY constraint '<名>' violated for table '<表>': <列> = <值>` 失败（退出码 3，SQLSTATE `23503`），零副作用；引用列取 `NULL` 豁免。父侧 `ON DELETE` / `ON UPDATE` 处置：`NO ACTION`（默认）与 `RESTRICT` 以同一错误拒绝父行写入；`CASCADE` 将删除或键变更传播到引用行（级联删除沿链继续向下传播）；`SET NULL` 将引用列置空。存在引用时父表不能 `DROP TABLE` / `TRUNCATE`——错误点名引用表并以 SQLSTATE `2BP01` 失败——外键键列的 `DROP COLUMN` 点名拒绝。声明随目录持久化、重启后保持，由 `rtsql schema` 与 `rtsql dump` 渲染，`rtsql restore` 重建后生效。
- **`ALTER TABLE` 可在建表之后演进表定义。** `ALTER TABLE ... RENAME TO <新名>` 一条语句完成重命名、不搬移数据：旧名不复存在（查询得到 `42P01`），新名指向原来的行与索引，目标名已存在时拒绝且零副作用，同名重命名是 no-op，引用随改名同步——视图定义、以表名限定列的 `CHECK` 表达式、子表外键中的父表名。`ALTER TABLE ADD CONSTRAINT [<名>] CHECK ...` 与 `ALTER TABLE DROP CONSTRAINT <名>` 增删 `CHECK` 约束（见上）。`ALTER TABLE ADD COLUMN` 接受 `PRIMARY KEY`、`UNIQUE`、`FOREIGN KEY` 列约束：先校验存量行（回填默认值会撞 `UNIQUE` 时以表不变拒绝；存量行没有可用值时拒绝 `PRIMARY KEY`），唯一索引回填，主键身份迁移（重复拒绝、等值查询走主键索引），声明的外键此后强制。列重命名与列类型变更点名拒绝。显式事务内的 `ALTER TABLE` 以 SQLSTATE `0A000` 拒绝。
- **计划期点名拒绝（表不创建）：** 方言特定列选项、越界外键形态（`ON DELETE` / `ON UPDATE SET DEFAULT`、`DEFERRABLE` 族特性、`MATCH FULL` / `MATCH PARTIAL` / `MATCH SIMPLE` 拼写）、跨附加库外键、嵌套深度超 16 层的 `CHECK` 表达式。非 `INTEGER` 主键、全部可键控类型上的 `UNIQUE`、组合 `UNIQUE` 与单库外键均已放开并强制（见上）。
- **存量兼容：** 旧库与旧 dump 的支持范围按**系统表目录行的布局代际**划分（`G1` 最旧：`__tables` 行止于数据链尾指针；`G3` 当前：行上还带唯一根段、二级索引段与表类型字节），**不按文件格式版本划分**——版本号是产品格式契约，唯一版本 `v1`，只声明产品写出的布局。范围内：旧库可打开、可查询、可写入、可通过完整性扫描、打开时可重建、可导出 dump；带未决写入日志的旧库能恢复出已提交行；旧 dump 可恢复到新库且行数据等价，恢复出的库使用当前格式、可继续写入、可再次导出。写入有一处可见后果：**被写到的**表的目录行被重写为当前布局，未被写到的表保持各自原有代际。声明了非整数 `PRIMARY KEY`、非 `INT` 列 `UNIQUE` 或组合 `UNIQUE` 的旧 dump 原样恢复进当前格式：声明落入 catalog，`dump` / `schema` 照常渲染，并在恢复出的库中强制。范围外：输入被明确拒绝并定位到语句——`NOT NULL` 列含 `NULL`（`NOT NULL constraint violation: column '<列名>'`）以退出码 3 结束 restore，点名拒绝原因并给出失败语句序号；在 `NOT NULL` 强制落地前写入的、「NOT NULL 列含 NULL」的存量行因该原因失败。迁移路径：回填该行的 `NULL` 后重新 restore，或删除该行后重新 restore。格式版本高于当前支持版本的文件被拒绝（`NewerFileVersion`，退出码 1），不含文件头的文件被拒绝（`NotADatabase`，退出码 1）——产品不做旧格式嗅探，也不做猜测性迁移。

### 写面

`INSERT` 与 `UPDATE` 接受 SQLite 子集的写面。被拒绝的写入零副作用：`INSERT`、`UPDATE`、`DO NOTHING` 与 `DO UPDATE` 在触行之前完成全部校验；`REPLACE INTO` 在删除冲突行之后才校验失败时经语句回滚，被删行的主键与唯一索引条目一并还原。

- **列清单：** `INSERT INTO t (col, ...) VALUES ...` 接受表列的任意子集且顺序任意。省略列取声明 `DEFAULT`，无声明则取 `NULL`；NOT NULL 列这样被填入 `NULL` 时点名拒绝。`VALUES` 中的 `DEFAULT` 等价于省略该列。声明默认值经 catalog 持久化、重启后生效，并由 `rtsql dump` 与 `rtsql schema` 渲染。
- **值类型：** 写入值必须与列声明类型一致。`NULL` 豁免，日期列接受其类型化字面量，`FLOAT` 列接受整数值（以等价浮点存储），其余跨类型写入以 `column '<列名>' expects <类型>, got <类型>` 拒绝。`dump` / `restore` / `import` 通道经同一规则。
- **声明默认值：** `CREATE TABLE` 或 `ALTER TABLE ADD COLUMN` 声明的 `DEFAULT` 字面量在计划期按同一规则与列类型校验——`NULL` 豁免，`FLOAT` 列整数字面量升格（以浮点持久化），`DATE`/`TIMESTAMP` 列解析字符串（非法日期拒绝），其余跨类型声明以 `DEFAULT type mismatch: column '<列名>': expected <类型>, got <类型>` 在建表前拒绝、零副作用。类型化日期字面量（如 `DEFAULT DATE '2026-01-02'`）可接受，含日期默认值的表 `dump` → `restore` 往返保真。`DEFAULT` 字面量长度另受 catalog 列行页内容量约束（约 4KB 量级）：超长默认值在计划期以 `DEFAULT type mismatch: column '<列名>': DEFAULT value is too large for the catalog page capacity` 点名拒绝——建表前拒绝、零副作用；写入值本身不受此限制（超页行走溢出页链）。
- **`UPDATE ... SET` 表达式：** 可一次赋值多列，右值接受完整值表达式——列引用按旧行值同快照求值（`SET a = a + 1, b = a` 中 `b` 读旧 `a`），另支持算术、`CAST`、`CASE`、`COALESCE` 与标量函数。写入类型门、`NOT NULL`、键列类型门、碰撞预检、rekey 与唯一/次级索引维护全部作用于求值结果；任一赋值失败整行保持原状。右值为聚合调用或子查询时计划期点名拒绝。
- **全表 `UPDATE`/`DELETE`：** 省略 `WHERE` 时语句作用于全部行。行级语义逐行生效——写入类型门、`NOT NULL`、键列类型门、碰撞预检、rekey 与唯一/次级索引维护——语句中途失败回滚该语句已写入的全部行（隐式事务语义；`BEGIN` 内可用并可随事务 `ROLLBACK`）。`affected_rows` 为实际行数。`TRUNCATE TABLE` 仍是更快的物理释放替代。
- **`ON CONFLICT DO NOTHING`：** 冲突行被跳过，不计入受影响行数。
- **`ON CONFLICT (col) DO UPDATE SET ...`：** 冲突行原位更新。右值接受字面量、`DEFAULT`、`excluded.<列名>`（待插行值）或裸列名（冲突行旧值），可一次赋值多列。仅被赋值列发生变化。
- **冲突目标：** 省略目标时仲裁主键与全部唯一约束（先主键，再按声明序的唯一约束——组合约束包含在内）。显式目标必须是承载唯一性的单列——任意可键控类型的主键列或单列 `UNIQUE` 列；组合 `UNIQUE` 的成员列不能单独作目标。
- **`REPLACE INTO`：** 删除全部冲突行后插入新行；每个插入行计一个受影响行。
- **计划期点名拒绝（CLI exit 3）：** 组合与非唯一冲突目标，报 `ON CONFLICT clause does not match any PRIMARY KEY or UNIQUE constraint`；`ON CONFLICT ON CONSTRAINT`；`DO UPDATE WHERE`；MySQL 的 `ON DUPLICATE KEY UPDATE`；`REPLACE INTO` 与 `ON CONFLICT` 子句并存；赋值右值除字面量、`DEFAULT`、`excluded.<列名>` 与列引用之外的一切形态（含算术与函数表达式）。`INSERT OR ...` 方言在本引擎 SQL 方言下不可达。
- 三个动作都维护主键与唯一索引条目，结果在重启与崩溃恢复后保持。

## 加密模型

加密数据库以 64 字节明文头开始，后续保存加密页记录。文件头包含随机 32 字节 Argon2id 盐和持久化 KDF 参数。每个 4096 字节页写为 4124 字节记录，包含 12 字节 nonce、密文和 16 字节 AES-GCM 认证 tag；page ID 作为附加认证数据绑定到记录。

加密库新写入的 WAL 帧和 checkpoint 位点已密封。明文库的 `.wal` 与 `.checkpoint` 仍是现有明文格式。dump 输出仍是明文。

## 库 API

主要入口如下：

- `Database::open(path)`：以 Repeatable Read 打开或创建数据库。
- `Database::open_with_isolation(path, level)`：选择 Repeatable Read、Read Committed 或 Serializable。
- `Database::open_with_key(path, isolation, key)`：打开明文或加密存储。
- `Database::open_with_lock_wait(path, isolation, key, lock_wait)`：以可配置锁等待预算打开（`None` = 默认 5000 ms）。
- `Database::open_readonly_with_lock_wait(path, key, lock_wait)`：同一预算的只读打开。
- `Database::execute_sql(sql)`：执行 SQL。
- `Database::execute_in_tx(...)`：在显式库事务中执行。
- `Database::dump_sql()`：将数据库导出为 SQL 文本，与 `rtsql dump` 输出逐字节一致（含断链告警）。
- `Database::restore_sql(sql)`：按 CLI `restore` 语义将 dump 文本恢复进空库；CLI 的 `dump` / `restore` / `schema` 复用同一实现。
- `Database::checkpoint()`：刷写 checkpoint。
- `Database::close()`：刷写缓冲池、执行 checkpoint（存在未决事务组时返回未决组错误）、关闭 WAL（失败时返回错误；两阶段均失败时一并报告）；**不**释放 advisory 文件锁。文件锁由打开的存储句柄持有，被 `Database` 的每个克隆共享，仅在最后一个 `Database` 句柄（含克隆）被丢弃或进程退出时释放——需要释放锁须丢弃全部克隆与句柄，或退出进程。

### 事务与持久化合同

- **事务句柄：** `Database::begin()` 返回归调用方所有的 `Transaction` 句柄。句柄不可伪造——构造为 crate 内部私有，属于另一数据库/另一次打开或事务已终结的句柄会被事务入口（`execute_in_tx`、`commit`、`rollback` 及其变体）以事务错误拒绝且零副作用。公开的 `TransactionState` 枚举与 `Transaction::state()` 访问器已移除；句柄只暴露 `id()` 与 `snapshot()`。丢弃活跃句柄即放弃该事务：下一次回收触发点（写语句、`begin`、`commit`、`rollback`、checkpoint、close 或自动 checkpoint 边界）将其版本回滚清理；清理失败保留登记，待后续重试。
- **提交结果：** `Database::commit(tx)` 返回 `Result<CommitOutcome>`，`TransactionSession::commit` 返回同一结果（映射为 `SqlError`）。只有 `CommitTxn` 记录确认持久、版本已标记提交、活跃条目移除且版本账目清理完成后，才报告 `CommitOutcome::Committed`。`CommitOutcome::CommittedLocalPending { unresolved_tx_ids }` 表示组提交决议已持久（事务已提交），但部分成员在等待窗口内尚未本地收敛——这是终局结果，不得重试或回滚。SQL auto-commit/CALL 与 CLI 事务将其报告为错误 `commit committed; local convergence pending: [..]`，无 SQLSTATE（退出码 `3`）。提交期间的 WAL 失败会被报告，不会静默成功：确定写失败在本地清理后返回错误；写盘结果未知返回 `commit outcome unknown: tx ...`，事务进入不可判定态由恢复裁定；持久化后本地最终化失败返回 `commit persisted but local finalization failed: tx ...`，提交保持已持久终局并阻止 checkpoint 截断。
- **显式 checkpoint 与 close：** 存在未决跨文件事务组时，`Database::checkpoint()` 与 `Database::close()` 返回 `StorageError::PendingTransactionGroups { group_ids }`（`checkpoint refused: pending transaction groups remain: [...]`），WAL 与 checkpoint 位点字节不动；`Database::backup_to` 以未决组错误拒绝。提交边界的自动 checkpoint 改为顺延，不把已提交事务改为错误。`Database::close()` 无论 checkpoint 结果如何都执行 WAL shutdown，单侧失败直接返回该错误，两侧都失败时组合为 `StorageError::CloseFailed`；`Database::close()` 不释放文件锁（见上一条）。
- **WAL shutdown 与 fail-stop：** `WALBuffer::shutdown()` 返回 `Result<(), WalError>`——最终刷盘失败或已有的粘性失败；成功关闭后重复调用返回 `Ok(())`。首次 WAL 刷盘/写失败即成为粘性失败（fail-stop）：后续批次不再入队也不再写盘，写语句、`Database::begin()` 与 `commit` 返回首个 WAL 错误（读语句仍可继续），`checkpoint`、`close` 与 `backup` 拒绝截断 WAL。

## 架构

SQL 文本由 `sqlparser-rs` 解析，转换为物理计划，再由 Volcano 风格执行器树运行。执行管道通过基于 DashMap 的缓冲池和 B-Tree 主键索引读取符合 MVCC 可见性的行。固定大小的 slotted page 保存序列化行和版本链。WAL 记录提供 redo 恢复，checkpoint 持久化安全重放位置并限制 WAL 增长。页加密封装在 `FileStorage` 中；缓冲池和执行器只处理普通 4096 字节页镜像。

## 构建与测试

```bash
cargo build --release
cargo test --no-fail-fast
cargo clippy --all-targets -- -D warnings
cargo fmt --check
cargo bench
```

`cargo test --test e2e_test -- --test-threads=1` 运行端到端旅程套件：以真实 CLI 子进程走完整用户旅程（生命周期、导入、崩溃恢复、索引、锁、跨库、加密、大值、分析子命令、输出形态、错误面）。它是验证数据库整体功能正常最快的入口。

仓库的 `benches/` 目录还包含 Criterion 基准和 SQLite 对比基准。RISC-V 64 Linux（musl）产物由 `build-riscv64-musl.sh` 生成，见上文「交叉构建 RISC-V 64 Linux（musl）」章节。

2026-10-28，在 Linux x86_64 上，`cargo build --locked --offline --release --bin rtsql` 得到 release 二进制。该二进制在路径含 `/` 的临时库上执行了 `CREATE TABLE t (id INT)`、`INSERT INTO t (id) VALUES (1)` 和 `SELECT id FROM t`，查询输出包含 `{"columns":["id"],"rows":[[1]]}`。同一组语句在静态 `x86_64-unknown-linux-musl` 二进制上完成。该二进制由 `CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=/opt/musl/x86_64-linux-musl-cross/bin/x86_64-linux-musl-gcc cargo rustc --locked --offline --release --bin rtsql --target x86_64-unknown-linux-musl -- -C target-feature=+crt-static` 构建，`ldd` 输出为 `statically linked`。macOS 本次未运行。

## 性能与资源对比

2026-09-24 在 Intel i9-13900HX（32 线程）Linux 机器上实测：RTsql 0.1.0（release 构建）对比 SQLite 3.37.2（`rusqlite` 链接的系统 `libsqlite3`，以及 `sqlite3` CLI）。两个引擎均使用默认配置，作用于同一张合成表 `bench (id INTEGER PRIMARY KEY, name TEXT, value INTEGER)`；RTsql 每条语句经 WAL 自动提交，SQLite 使用默认回滚日志。以下为单机现场观察，不是基准保证。

追加一帧、提交等待返回、以及 checkpoint，是三件不同的事。提交等待在该批次的 `sync_all` 返回之后才返回。并发提交可以共用一个批次，所以上表逐条 INSERT 的数字不是每条语句一次 fsync 的计数。两边都使用各自的默认日志和同步配置。只看到 `sync_all` 被调用，或者用 `SIGKILL` 杀掉进程再打开，都不能说明已经验证过断电安全。

引擎级操作（Criterion 进程内基准、直接调用引擎 API，20 样本均值；复现命令 `cargo bench --bench sqlite_compare`）：

| 操作 | RTsql | SQLite | 更快 |
|---|---|---|---|
| INSERT 100 行（逐条提交） | 4.8 ms（约 20,800 行/秒） | 251.3 ms（约 400 行/秒） | RTsql ~52x |
| 主键点查（1k 行表） | 1.57 µs | 6.80 µs | RTsql ~4.3x |
| 1k 行全表扫描 | 297 µs | 98 µs | SQLite ~3x |

CLI 级资源占用（一次性进程，加载 2,000 行后执行 `SELECT COUNT(*)`）：

| 指标 | RTsql | sqlite3 |
|---|---|---|
| 加载耗时（2,000 条 INSERT） | 3.2 s | 5.3 s |
| 峰值内存（RSS） | ~16.4 MiB | ~4.1 MiB |
| 关闭后主数据库文件 | 300 KiB | 48 KiB |
| 单次 `SELECT 1` 时延（50 次均值） | 6.5 ms | 1.2 ms |
| 二进制体积 | 6.7 MB | 1.6 MB |

单次时延与峰值内存为 2026-09-26 重测值（零工作关闭跳过落地后：只读会话关闭不再执行 checkpoint；经实测评估保留默认多线程运行时）。加载耗时行保留 2026-09-24 数值，写入路径未变化。

解读：RTsql 的逐条写入路径与索引点查较快，但全表扫描目前慢于 SQLite，一次性调用还承载异步运行时的固定开销，只读关闭不再叠加 checkpoint 开销（零工作关闭整体跳过）。SQLite 成熟三十余年，以上仅为 RTsql 当前位置的快照；下结论前请在自己的硬件上复跑基准。

## 已知限制

- 2026-10-28，在 Linux x86_64 上，`cargo build --locked --offline --release --bin rtsql` 得到 release 二进制。该二进制在路径含 `/` 的临时库上执行了 `CREATE TABLE t (id INT)`、`INSERT INTO t (id) VALUES (1)` 和 `SELECT id FROM t`，查询输出包含 `{"columns":["id"],"rows":[[1]]}`。同一组语句在静态 `x86_64-unknown-linux-musl` 二进制上完成。该二进制由 `CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=/opt/musl/x86_64-linux-musl-cross/bin/x86_64-linux-musl-gcc cargo rustc --locked --offline --release --bin rtsql --target x86_64-unknown-linux-musl -- -C target-feature=+crt-static` 构建，`ldd` 输出为 `statically linked`。macOS 本次未运行。尚未实现 Windows 文件 I/O。RISC-V 64 Linux 以静态 musl 交叉构建产物交付，尚未在真实 RISC-V 硬件上验证。
- 加密库新写入的 WAL 帧和 checkpoint 位点已密封。明文库的 `.wal` 与 `.checkpoint` 仍是现有明文格式，dump 输出仍是明文。
- 不支持原地切换明文/加密状态；请使用 `dump` 和 `restore`。
- 不包含密钥轮换和加密性能基线。页格式和伴生文件格式不变。
- 打开加密数据库时会执行 Argon2id。2026-09-24 记录的一次小库 dev profile 样本约为 0.35–0.39 秒，明文打开低于 1 毫秒；该数字仅是现场观察，不是基准保证。
- 默认隔离级别 Repeatable Read 是真实的快照合同：显式事务读取 begin 快照（不读未提交写、可读己之写、跨语句不读 begin 之后的新提交、同事务内同一行只返回自身版本）；auto-commit 查询读语句开始时点的视图。基于过期 begin 快照写入其他事务已提交修改的行时返回 SQLSTATE `40001` 并毒化整笔事务（后续语句、游标打开与 `COMMIT` 均返回 `40001`，`COMMIT` 整笔回滚，`ROLLBACK` 成功后可整笔重试）；互不相交写与写偏斜形态不因其他提交中止（Repeatable Read 不承诺防写偏斜）。所有隔离级别的 auto-commit DML 与 CALL 写语句取独占写闸门串行（并发同行自增串行等价，同主键并发插入恰一成功一 `Duplicate key`）；默认 Repeatable Read 与 Read Committed 下 auto-commit DDL 取共享写闸门，与独占持有者（DML/CALL、显式事务首写与 backup 停写窗口）互斥，DDL 之间按既有按表窄化合同并发；Serializable 下全部 auto-commit 写语句（含 DDL）取独占闸门。锁等待预算耗尽仍为 `DatabaseLocked`，读语句不取闸门。Read Committed 经同一 API 选择，保持语句视图与无 `40001`；Serializable 经 `Database::open_with_isolation` 选择，保持保守全局首写判据（`40001`、整笔毒化与跨文件组中止）。不提供并行多写者与跨进程写，DDL 不在 Repeatable Read 或 Serializable 保证内。页、WAL 与文件格式不变，无需迁移。
- 不包含自定义函数、时区类型、`TIMESTAMPTZ` 和 `INTERVAL` 存储列。
- 不提供多用户角色模型或远程访问控制。
- 当前交付面不包含 CI、预编译 Release、`cargo install` 发布和生成的 man page。

## 文档

- [English README](README.md)
- [Agent 操作手册](rtsql-docs/SKILL.md)
- [项目快照](.agents/docs/SNAPSHOT.md)
- [项目路线](.agents/docs/tasks.md)
- [里程碑条目](.agents/docs/milestones/)

Cargo 包元数据声明的许可为 `MIT OR Apache-2.0`。
