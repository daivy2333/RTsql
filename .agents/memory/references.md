# References

只登记目录树与 SNAPSHOT 之外的外部指针：外部文档、URL、上游依赖、仓库外的产物，以及源码路径速查表。项目内产物（analysis、Runbook、Issue、change、M/I/MS/MOD 条目）不登记 R，用 `ls` 与 `grep` 检索。条目标题即为检索线索，正文不复制目标内容。

<!-- arc: ARC-202609092322 --> 1 条已归档 (2026-09-09) → 归档 change ARC-202609092322 的 proposal（全文在 git 历史中）。

<!-- arc: 2026-11-28-init-upgrade --> R06–R82、R87、R88 共 79 条已删除（2026-11-28；R05 本就不存在）。这些条目登记指向 `.agents/analysis/`、`.agents/runbooks/`、`.agents/issues/` 与归档 change 的项目内产物，按新规范不再作为 R 使用；对应产物改由 `ls` 与 `grep` 检索。编号保留不复用。全文见 `git show 3b2ef53:.agents/memory/references.md`。

## R01 Cargo 运行时依赖

- **类型**：dependency
- **路径或 URL**：`Cargo.toml` [dependencies]
- **版本或日期**：随 `Cargo.lock` 锁定（当前版本以该文件为准）
- **用途**：RTsql 运行时所需的 Rust crate 依赖清单与版本来源
- **状态**：active

## R02 Cargo 开发依赖

- **类型**：dependency
- **路径或 URL**：`Cargo.toml` [dev-dependencies]
- **版本或日期**：随 `Cargo.lock` 锁定（当前版本以该文件为准）
- **用途**：RTsql 测试与基准所需的开发依赖清单与版本来源
- **状态**：active

## R03 sqlparser-rs 关键 AST

- **类型**：external-doc
- **路径或 URL**：`Cargo.toml`（sqlparser-rs 依赖声明）与上游文档 https://docs.rs/sqlparser
- **版本或日期**：sqlparser-rs 0.44（随 `Cargo.lock`）
- **用途**：SQL AST 类型与构造入口的上游参考，供解析、计划与绑定层查证
- **状态**：active

## R04 数据库设计参考来源

- **类型**：external-doc
- **路径或 URL**：上游公开文献（见用途所指主题，仓库内无本地副本）
- **版本或日期**：—
- **用途**：RTsql 架构设计的理论依据：Volcano 迭代器模型 → Goetz Graefe《Volcano—An Extensible and Parallel Query Evaluation System》；Hash Aggregation → 《数据库系统概论》聚合查询章节；MVCC → PostgreSQL MVCC 设计文档；B-Tree 页格式 → SQLite B-Tree 页格式文档；WAL → SQLite WAL 模式文档
- **状态**：active

## R83 公共 API 速查

- **类型**：source-index
- **路径或 URL**：`src/`（符号与文件对照见速查表）
- **版本或日期**：2026-12-06（`dump_sql`/`restore_sql` 两行的路径改为公开方法所在文件，`data_page_head` 与 `scan_all` 两处行号锚点按当前源码重新校准；2026-12-05 补这两行；2026-12-04 自 project-model M11 迁入，planner 模块数同步为九模块）
- **用途**：公共 API 与关键符号的文件定位速查；符号语义以源码为准
- **状态**：active

| 名称 | 路径 | 用途 |
|---|---|---|
| Database::open | src/database.rs | 打开/创建数据库 |
| Database::execute_sql | src/database.rs | 执行 SQL 语句 |
| Database::dump_sql | src/database.rs | 库模式导出（导出文本与 `rtsql dump` 逐字节一致，含断链告警） |
| Database::restore_sql | src/database.rs | 库模式导入（按 CLI 语义恢复进空库，目标非空点名拒绝） |
| BufferPool::get_page | src/storage/buffer_pool.rs | 获取页（DashMap + miss Sem + per-page loading lock） |
| BufferPool::with_page_data | src/storage/buffer_pool.rs | 零拷贝页访问闭包 |
| PageGuard::page_data | src/storage/page_frame.rs | 零拷贝读取页数据 |
| PageGuard::modify_page | src/storage/page_frame.rs | 修改页数据（自动 dirty） |
| IndexManager::search | src/storage/btree/index_manager.rs | Async search |
| BTree::from_root | src/storage/btree/btree.rs | 临时实例（写操作） |
| PlanBuilder::build_plan | src/parser/planner/mod.rs | SQL → PhysicalPlan |
| Pipeline::execute | src/pipeline.rs | 执行管道入口 |
| inject_correlated_values | src/executor/correlated.rs | 向谓词树注入外层列值 |
| BTree::search_all | src/storage/btree/btree.rs | 返回所有匹配 RowId |
| BTree::delete_by_key | src/storage/btree/btree.rs | 删除所有匹配 entries |
| BTree::delete_exact | src/storage/btree/btree.rs | 精确删除 |
| LeafNode::merge_right | src/storage/btree/node.rs | 吸收右兄弟 entries |
| InternalNode::merge_right | src/storage/btree/node.rs | 吸收右兄弟 + 降级 separator |
| FileStorage.free_pages | src/storage/file_storage.rs | Mutex<Vec<u64>> free-list |
| Server::new | src/network/server.rs | 创建服务器（addr, db, max_connections） |
| Server::shutdown_token | src/network/server.rs | 获取 CancellationToken 用于优雅关闭 |
| TableMeta.data_page_head | src/storage/data/table_manager.rs:687 | 数据页链表头 |
| SlottedPageHeader.next_page_id | src/storage/page_format/slotted_page.rs:112 | 数据页链表指针 |
| IndexManager.scan_all | src/storage/btree/index_manager.rs:648 | BTree 全遍历 |
| PageVisibilityInfo | src/storage/page_visibility.rs | 页面级可见性摘要 |
| BufferPool::get_visibility | src/storage/buffer_pool.rs | 查询 visibility map |
| BufferPool::update_visibility_on_insert | src/storage/buffer_pool.rs | INSERT 后更新可见性 |
| BufferPool::clear_all_visible | src/storage/buffer_pool.rs | 写路径清标志 |
| BufferPool::set_all_visible | src/storage/buffer_pool.rs | 惰性设置 |
| DataScanExecutor 快速路径 | src/executor/data_scan.rs | 闭包外查 visibility_map |

## R84 关键文件速查

- **类型**：source-index
- **路径或 URL**：`src/`（文件与职责对照见速查表）
- **版本或日期**：2026-12-03（自 project-model M12 迁入；planner 模块数与 check、binding 同步）
- **用途**：关键源文件与测试支撑模块的职责定位速查；职责描述以源码为准
- **状态**：active

| 名称 | 路径 | 用途 |
|---|---|---|
| database.rs | src/database.rs | Database 协调器 |
| pipeline.rs | src/pipeline.rs | SQL 执行管道 |
| buffer_pool.rs | src/storage/buffer_pool.rs | BufferPool（DashMap + miss Sem） |
| slotted_page.rs | src/storage/page_format/slotted_page.rs | SlottedPage + compacting |
| index_manager.rs | src/storage/btree/index_manager.rs | IndexManager（根页 id 为 `Arc<AtomicU64>`，无锁读） |
| aggregate.rs | src/executor/aggregate.rs | AggregateFunc + AggregateState |
| join.rs | src/executor/join.rs | JoinExecutor（哈希连接） |
| semi_join.rs | src/executor/semi_join.rs | SemiJoinExecutorV2 |
| anti_join.rs | src/executor/anti_join.rs | AntiJoinExecutor |
| subquery_eval.rs | src/executor/subquery_eval.rs | SubqueryEvalExecutor |
| correlated.rs | src/executor/correlated.rs | inject_correlated_values |
| predicate.rs | src/executor/predicate.rs | Predicate/Expression + ParameterExpression |
| planner/ | src/parser/planner/ | PlanBuilder 九模块（mod/query/expression/aggregate/subquery/ddl_dml/check/binding/window） |
| data_page.rs | src/storage/data_page.rs | 数据页读写 + VersionHeader |
| table_manager.rs | src/storage/data/table_manager.rs | TableMeta（data_page_head/tail） |
| page_visibility.rs | src/storage/page_visibility.rs | PageVisibilityInfo（页面级 MVCC 摘要） |
| free_page_rebuild.rs | src/storage/free_page_rebuild.rs | 空闲页重建的受控页读失败注入点（测试支撑，路径限定 + 一次消费 + 默认不生效） |
| ddl_commit_window.rs | src/executor/ddl_commit_window.rs | DDL 提交点窗口的受控暂停点（测试支撑，路径限定 + 一次消费 + 默认不生效） |

## R85 源码与测试目录约定

- **类型**：source-index
- **路径或 URL**：仓库目录布局（对照见速查表）
- **版本或日期**：2026-12-04（自 project-model M14 迁入；planner 模块数同步为九模块）
- **用途**：源码、测试与基准的目录定位速查
- **状态**：active

| 位置 | 内容 |
|---|---|
| `src/` | 源码 |
| `src/storage/` | 存储层（buffer_pool、btree、page_format、file_storage、data） |
| `src/executor/` | 执行器（每个执行器独立文件） |
| `src/parser/` | 解析与计划层（`planner/` 九模块、ast） |
| `tests/` | 集成测试 |
| 各源文件内 `#[cfg(test)]` | 单元测试 |
| `benches/` | 基准测试（criterion） |

## R86 模块依赖关系与调用链

- **类型**：source-index
- **路径或 URL**：`src/`（依赖链见速查图）
- **版本或日期**：2026-11-18（自 project-model M06 迁入；2026-12-06 按源码更正 `AtomicPageId`、`WALFile` 两个代码中不存在的名称）
- **用途**：模块依赖链的定位速查
- **状态**：active

```
Database → Pipeline → Executor Tree
              ↓
       BufferPool → PageGuard
              ↓
         BTree → LeafNode/InternalNode
              ↓
      IndexManager → Arc<AtomicU64>（根页 id，无锁读）
              ↓
       WalWriter → Arc<Mutex<File>>（WALBuffer 经它写盘）
              ↓
  RecoveryManager → TransactionManager
```
