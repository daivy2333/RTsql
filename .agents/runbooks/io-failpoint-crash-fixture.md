# IoFailPoint 真实 I/O 失败注入的崩溃夹具用法

- Status: active
- Last validated: 2026-12-06
- Environment: Linux x86_64（WSL2 6.18.40.1）、cargo 1.99.1 / rustc 1.99.1、RTsql `Database::open` + lib API（文件库）、tokio 多线程 test runtime、单用例自带 `tempfile::tempdir()`、M19 串行纪律（`--test-threads=1`）
- Source: change `2026-12-05-ms65-table-definition-evolution` Iteration 004 Act Response「与计划的偏差 1」与 Plan Review F-2（`git show 7e8563e:.agents/changes/2026-12-05-ms65-table-definition-evolution/iterations/004-torn-flush-fix/000-initial.md`）；机制定义 `src/storage/file_storage.rs`（`IoFailPoint` enum 与 `consume_io_failpoint`）与 `src/database.rs::arm_io_failure` doc（MS33 Iteration 001 T2.1 引入）；既有使用面 `tests/ddl_layout_publication_test.rs`（T7/W2/ISS63/两相中点）等 8 个测试文件（grep 2026-12-06）

## 适用范围

- 需要真实 I/O 失败（非替身断言）的测试：验证语句失败补偿、崩溃窗口磁盘现场、「先落盘后失败」窗、checkpoint/fsync 失败面。
- 两种注入点：`IoFailPoint::DataWrite`——下一次数据文件页写入在任何字节落盘之前失败（错误 `injected io failure (write_page)`）；`IoFailPoint::WalFsync`——下一次 WAL fsync 在 `sync_all` 之前失败（错误 `injected io failure (wal fsync)`）。同型独立判定、互不干扰。
- 不适用：`:memory:` 库（无文件通道，arm 不波及）；`ATTACH` 附加库（各持独立单元，主库 arm 不波及）；需要「第 N 次页写失败」的确定性多写序窗（用 `data_page_write_failpoint` 既有注入点，非本配方）；纯内存语义断言。

## 前置条件

- 文件库 + TempDir。
- 一次性语义：arm 后**下一次同型写**失败并自清除（`consume_io_failpoint` 取出即清）——失败落在哪一次写上由语句内部的写序决定，不由 arm 时刻决定；需要失败命中特定页/特定步时，配合受控暂停点把执行停在该步之前再 arm（见 `.agents/runbooks/catalog-commit-flush-midpoint-crash.md` 的两相中点形态）。
- 失败后语句经**既有错误补偿路径**收尾（缓冲池回退、零存储 IO）并释放 advisory 锁——夹具依赖这一行为做锁释放与磁盘现场固定。

## 操作步骤

按目标窗口选三种已验证形态之一：

1. **语句失败补偿形态**（验证「真实写盘失败 ⇒ 目录面恢复语句前状态」）：arm → 发起 DDL → 断言语句 `Err`（失败于提交点写）→ `close()`（其后一次成功 checkpoint/flush——未补偿的目录面变更此刻就会落盘，此步是判别点）→ drop → 重开 → 断言目录面与语句前一致。先例：`tests/ddl_layout_publication_test.rs::failed_add_column_is_compensated`。
2. **先落盘后失败窗形态**（失败落在语句中段某次写、语句报成功，验证 checkpoint 重跑收敛）：会话 1 建现场并 close 落盘 → 会话 2 arm 后发起语句（失败命中目标写、语句按设计路径收尾——先例中 DROP COLUMN 约束节 append 分配页写失败但语句返回成功）→ `checkpoint()` 重跑 → crash → 会话 3 重开断言收敛（列行/列数/约束节一致，无陈旧约束砖化）。先例：同文件 W2（`IoFailPoint::DataWrite`）；W3b 同窗形态用 `arm_data_page_write_failpoint`（第 N 次数据页写失败，N 为固定夹具实测常量）。
3. **fsync 窗形态**（构造「刷脏完成、fsync 未完成」）：会话 1 落盘基线 → 会话 2 完成 DDL 与目录删除（目录变更只在池内）→ arm `IoFailPoint::WalFsync` → `checkpoint()` 断言 `Err` 且消息含 `injected io failure (wal fsync)` → crash → 会话 3 重开断言收敛与 integrity clean。先例：同文件 ISS63 用例。

**中点崩溃形态**（两相刷盘之间）：暂停点停住 → arm → 放行 + drop future → crash → 重试重开——完整配方见 `.agents/runbooks/catalog-commit-flush-midpoint-crash.md`，本文件不重复。

## 验证

- 成功判据：目标测试命令退出码 0；失败注入处的断言对象是**真实错误消息**（`injected io failure (…)`）与重开后的磁盘收敛态，无替身断言、无判定层。
- 2026-12-06 实例（全量档沿用）：M19 全量 18 批 0 failed（`3052/0/3`，含全部 IoFailPoint 使用文件各自批次）；形态 3 断言面（fsync 失败消息 + 重开收敛）在 `ddl_layout_publication_test` 批内真实运行在案。

## 失败处理

- **失败没落在目标写上**：一次性语义下 arm 时刻决定不了命中点——用暂停点把执行停在目标步之前再 arm（形态 4 / 中点配方），或改用 `data_page_write_failpoint` 按次数命中。
- **语句没报错**：arm 与目标写之间被其他写消费（同型先到先得）——检查语句写序，缩小 arm 窗口或前移暂停点。
- **重开 `DatabaseLocked`**：语句停在暂停点上未走完补偿路径（锁未释放）——确认放行 + drop future + IoFailPoint 三步序完整（见中点配方的不可达路径）。
- **补偿后状态不符**：真实缺陷（补偿缺口），按 change 纪律登记 Issue 候选，不在夹具内绕过。

## 回滚

不适用（测试配方，无产品状态变更）。IoFailPoint 为一次性自清除单元，arm 未被消费时不改变任何产品行为；tempdir 残留随测试清理。

## 证据

- 机制定义：`src/storage/file_storage.rs`（`IoFailPoint`/`IoFailPointSlot`/`consume_io_failpoint` doc——「armed 值由同型注入点消费……一次性消费（自清除）」）；`src/database.rs::arm_io_failure` doc（共享单元 `Arc` 克隆共享、只接线主库 FileStorage/WalWriter、`:memory:` 与 ATTACH 边界）。
- 形态先例：`tests/ddl_layout_publication_test.rs`（T7 `failed_add_column_is_compensated`：508 行区 arm + 语句 Err + close 判别；W2：约 :1245 arm + checkpoint 重跑；ISS63：约 :1387 `WalFsync` + `expect_err` 消息断言；两相中点：约 :1570）；`tests/write_failure_state_test.rs`、`tests/drop_persistence_test.rs`、`tests/free_page_lifecycle_test.rs`、`tests/release_durability_precondition_test.rs`、`tests/group_tx_session_test.rs`、`tests/group_statement_matrix_test.rs`、`tests/group_commit_protocol_test.rs`（同机制其他使用面，grep 2026-12-06 在案）。
- 中点配方与两条不可达路径：`.agents/runbooks/catalog-commit-flush-midpoint-crash.md`；change 产物取回指针见该 runbook。
- 适用限制：三种形态的错误面/收敛断言为对应测试现场实测；换目标写序时命中点须重标定。
