# 跨文件一次提交

> Snapshot: [SNAPSHOT](../docs/SNAPSHOT.md)
> Captured revision: 6824b3a6e77fbf980b2636f5d6de6cde3398273d
> Captured at: 2026-11-24

状态：2026-11-24 的讨论记录。路线和任务未改。本次没有运行测试。

## 讨论摘要

一个所有者打开多个数据库文件。一次提交覆盖这些文件。崩溃之后，每个文件都留下这次修改，或者每个文件都没有。

调用方停止驱动这次提交时，还停得下来的操作一起停。页读写和索引结构变更一旦进入 `spawn_blocking`，现有代码停不掉。

语义保留五项：

1. 按一次快照读。
2. 写行。
3. 按条件留下或去掉行。
4. 把这些文件放进同一次查询做连接。
5. 唯一和非空由引擎拒绝违反的写入。

窗口函数、整套 PostgreSQL 方言、另一种查询语言，不在这五项里。

用户可以增加或替换上面五项里的操作。增加的操作要能在等待点让出，并和内建操作属于同一次提交。用户不能更换日志、文件锁和崩溃结果。写进目录、下次打开仍然生效的操作，只能点名已经属于这次提交的文件。视图、触发器和 CHECK 不默认调用这些操作。

未定：用户操作只对这一次调用有效，还是写入目录后对下一个打开者也有效。

## 已确认事实

一次命令行调用打开主库，执行语句，关闭全部附加库，再 `Database::close`。`close` 做 checkpoint，然后停止 WAL 刷盘（`execute_command_inner_mode`，`src/cli/mod.rs`；`Database::close`，`src/database.rs`）。

读写打开把排他 `flock` 持有到句柄结束。再次打开默认等待 5 秒，然后返回数据库已锁（`DEFAULT_LOCK_WAIT`，`src/storage/file_storage.rs`）。

附加库在命令行的 `AttachSession` 里，不在 `Database` 上。库接口上的 `ATTACH` 会被拒绝（`PlanBuilder::build_plan`，`src/parser/planner/mod.rs`）。带别名的 INSERT、UPDATE、DELETE 在目标文件里单独提交。`openspec/specs/cross-db-dml/spec.md` 写明不承诺跨文件原子提交。附加库上的 DDL 被拒绝。要落盘的视图不能引用附加表（`register_view_definition_tables`，`src/pipeline.rs`）。

`RowLockTable` 让同一进程里不同行的写同时进行（`src/transaction/row_lock.rs`）。页读写和索引结构变更走 `spawn_blocking`（`src/storage/file_storage.rs`，`src/storage/btree/index_manager.rs`）。隐式语句的 future 被丢弃时，`ImplicitTxGuard` 登记该事务，留到后面的触发点回收（`src/database.rs`）。

`Server` 只持有一个 `Database`，`SqlHandler::execute` 只调用 `execute_sql`（`src/network/server.rs`，`src/network/handler.rs`）。标量函数是编译期常量表 `REGISTRY`，没有调用方注册入口（`src/executor/function.rs`）。

外部文档的查询日期都是 2026-11-24。

| 来源 | 和本文有关的内容 |
|---|---|
| [SQLite ATTACH](https://sqlite.org/lang_attach.html) | 主库为 `:memory:` 或日志模式为 WAL 时，附加库事务不跨文件原子。提交中途崩溃可以只改到一部分文件。 |
| [SQLite 论坛，2020-12-10](https://sqlite.org/forum/info/76c7d7cc43c22ba9) | 提问者要求两个库的同一次修改能度过崩溃。回复写明只有回滚日志才做两阶段提交。 |
| [FoundationDB 层](https://apple.github.io/foundationdb/layer-concept.html)、[事务说明](https://apple.github.io/foundationdb/transaction-manifesto.html) | 核心是有序键值和可串行化事务。索引放在层里，靠同一次事务保持一致。 |
| [H2 自动混合模式](https://h2database.com/html/features.html) | 第一个连接留下服务器地址，后续进程通过该地址连接。先打开的连接关闭时，其他连接上未提交的事务会回滚。 |
| [SQLite 自定义函数](https://sqlite.org/appfunc.html) | 函数按连接注册。视图、触发器或 CHECK 若能调用它们，打开库时的普通查询可能执行模式里藏入的代码。 |
| [PostgreSQL 扩展](https://www.postgresql.org/docs/current/extend-extensions.html) | `CREATE EXTENSION` 把类型、函数和操作符装进服务器，之后的连接都能看见。 |
| [Tokio 任务](https://docs.rs/tokio/latest/tokio/task/) | 已经在 `spawn_blocking` 中运行的任务，`abort` 不能停止它。 |
| [Turso](https://turso.tech/what-is-turso) | 公开差异是 SQLite 兼容、MVCC 并发写，以及数据库是文件而不是长期服务器。 |

## 推断

跨文件刷盘时的等待，以及用户操作在等待点让出，是和摘要里那次提交有关的性能。已经进入 `spawn_blocking` 的用户代码，调用方停止驱动之后仍会跑完。

## 调用链

命令行从 `execute_command_inner_mode` 打开主库，经 `AttachSession` 把语句送到目标 `Database`。每个文件自己提交。退出时关闭附加库并 checkpoint。

`Server::run` 对每个连接调用 `execute_sql`。这条路径没有 `AttachSession`。

## 边界与失败路径

锁还在时，另一个进程自己打开文件，等满 5 秒后得到数据库已锁，进不了已经打开的缓冲池。

显式主库事务进行中时，附加库写入被拒绝。今天的跨文件语句没有共同的崩溃结果。

## 测试与影响面

现有行为在 `openspec/specs/cross-db-dml/spec.md` 和 `openspec/specs/sql-attach-session/spec.md`。本次未运行 `cargo test`，也未重跑基准。会影响的是打开与关闭、附加库路由、各文件的 WAL 提交，以及语句 future 被放弃后的回收。

## 关键文件

| 文件 | 符号 |
|---|---|
| `src/cli/mod.rs` | `execute_command_inner_mode`，`AttachSession` |
| `src/database.rs` | `close`，`ImplicitTxGuard` |
| `src/storage/file_storage.rs` | `DEFAULT_LOCK_WAIT` |
| `src/pipeline.rs` | `routed_db`，`register_view_definition_tables` |
| `src/transaction/row_lock.rs` | `RowLockTable` |
| `src/executor/function.rs` | `REGISTRY` |
| `src/network/server.rs` | `Server` |
| `openspec/specs/cross-db-dml/spec.md` | 每文件独立提交 |
