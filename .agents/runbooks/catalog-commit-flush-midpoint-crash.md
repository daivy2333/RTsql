# 目录提交点两相刷盘中途崩溃的夹具配方

- Status: active
- Last validated: 2026-12-06
- Environment: Linux x86_64（WSL2 6.18.40.1）、cargo 1.99.1 / rustc 1.99.1、RTsql `Database::open` + lib API、tokio 多线程 test runtime、单用例自带 `tempfile::tempdir()`、M19 串行纪律（`--test-threads=1`）
- Source: change `2026-12-05-ms65-table-definition-evolution` Iteration 004 / Cycle 000 Act Response（「与计划的偏差 1」与 First test 用例 doc）与 Plan Review F-2/F-6；目录已退出主分支，全文取回 `git show 7e8563e:.agents/changes/2026-12-05-ms65-table-definition-evolution/iterations/004-torn-flush-fix/000-initial.md`（2026-12-06）

## 适用范围

- 需要让一条 DDL 的**目录提交点两相刷盘**停在两相之间、构造「相 1 已写穿、相 2 零落盘」磁盘现场的崩溃窗口测试——目录变长更新（torn-flush）家族缺陷的 RED/GREEN 见证与「表定义丢失」类持久化缺口的判别。
- 不适用：普通 checkpoint 前崩溃（用 `.agents/runbooks/in-process-crash-simulation.md` 的 `crash()` 模型——本配方的中点现场比它更精确，两者判据不同）；数据页（非目录页）写序窗口；其他目录窗口（DROP COLUMN 提交窗、列数刷盘窗、改名意图窗）——各有既有门（`ddl_commit_window` / `add_column_count_flush_window` / rename intent window）。

## 前置条件

- 文件库（`:memory:` 无文件通道，IoFailPoint 不可达）；TempDir 现场。
- 受控暂停点 `CatalogCommitFlushGate`（`src/storage/catalog_commit_flush_window.rs`）：布防 `arm_catalog_commit_flush_window()`，`reached` 锚点 + `release()`；纪律 = 默认不生效 + 一次消费 + 不携带运行身份 + **全局单槽门**（`Catalog` 结构不持库路径，`flush_commit_point` 无路径可限定——M19 串行纪律下全局门一次消费已消除抢占）。
- **跨页构造前提**（窗口成立的物理前提）：目标表行旧副本页 ≠ `__tables` 链尾页，且链尾页放不下该行的变长副本——否则变长 append 不分配新页，删除页本就在既有提交集 `{新副本页, prev_tail}` 内，两相窗不暴露（首轮 RED 夹具构造同页不触发，恰为该前提的反面见证）。
- 一次性 I/O 失败注入点 `Database::arm_io_failure`（机制详见 `.agents/runbooks/io-failpoint-crash-fixture.md`）。

## 操作步骤

1. **会话 1——跨页构造**：建目标表 t（长 PK 名抬高其变长副本所需字节，先例 `W2_PK` 同款）+ 短名填充表灌 `__tables` 链（张数为固定夹具下的实测常量，先例 `MIDPOINT_FILLER_TABLES = 177`；重标定时重新实测，不照抄）。
2. **夹具锚断言**：`tables_chain_tail_free` 读 `(尾页, free)`，断言尾页 > `TABLES_PAGE_ID` 且 `free < 64`——**只钉判据，不钉页号字面值**（每张填充表各带一个数据页、`__columns` 链页交错分配，页号不连续）。
3. **布防 + 发起**：`arm_catalog_commit_flush_window()` 后以 `Box::pin` 发起变长 DDL（先例：`ALTER TABLE t ADD CONSTRAINT big CHECK (v <> 0 OR v <> 1 OR v <> 2)`，长表达式使行变长）→ `park_at_catalog_commit_flush` 等待 `reached` 锚点真实停住。语句在停住前跑完 ⇒ 夹具不成立，显式 panic，不得当成已停住。
4. **中点崩溃**（关键序——两条已验证不可达路径见下）：停住后布防一次性 `db.arm_io_failure(IoFailPoint::DataWrite)` → drop 语句 future → `crash(db)`（wal shutdown + drop 不 close）→ `gate.release()`。相 2 首次页写**真实失败**（真实 I/O 失败非替身断言），语句经既有错误补偿路径收尾（缓冲池回退、零存储 IO）并释放 advisory 锁——磁盘现场恰为「相 1 已落盘、相 2 零落盘」= 中点崩溃。
5. **重试重开**：deadline 循环（先例 30s）内反复 `Database::open`——首次打开成功 = 内层目录写任务收尾 + Arc/锁释放的**恢复同步信号**（`rename_crash_before_commit_point` 先例同型），不是可有可无的重试。
6. **断言存续**：目标表行必须存在且自洽——可查询、列形状不变、约束面为语句前（空）或语句后（恰新约束）自洽态。**判据不依赖折叠方向**（跨页落新分配页时双副本中途态 `collapse_newest_same_name` 取旧态——旧态即安全态；不得把「折叠取新态」设为判据）。

### 两条已验证不可达路径（不要走）

- **直接 drop 不 close**（不停住后布防 IoFailPoint）：语句的目录写任务停在门上持有库文件 Arc，advisory 锁不释放 ⇒ 重开被 `DatabaseLocked` 拒（完整 5000ms 锁预算耗尽实测）。
- **仅放行、不布防 IoFailPoint**：相 2 经仍存活的缓冲池写穿 ⇒ 磁盘变全提交态，不再是中点。

## 验证

- 成功判据：`cargo test --test ddl_layout_publication_test variably_sized -- --test-threads=1` 退出码 0。
- 2026-12-06 实例（`03af043` 现场）：RED（修复前运行同命令）FAILED 于重开存续断言 `table 't' vanished from the catalog (the stale-copy deletion reached disk while the new copy did not)`——RED 本身自证跨页构造成立；GREEN（D20 修复后）1 passed，整文件 19 passed / 0 failed（含就地形态与 `insert_table` 纯追加控制断言）。
- 判定用测试自身退出码与断言输出，无判定层。

## 失败处理

- **RED 不触发（构造落同页）**：调整填充规模 / 表达式长度重标定——锚断言（尾页 ≠ 页 0 ∧ free < 64）验证前提是否成立；先例纪律：两次标定不成按计划 Stop when 返回，不盲试第三次。
- **重开持续 `DatabaseLocked`**：内层目录写任务未收尾——检查是否走了「仅放行」不可达路径（相 2 写穿后磁盘已是全提交态）或未 drop 语句 future。
- **锚点未命中即 panic（语句先跑完）**：构造退化（同页/有提交集覆盖），不得放宽判据，回第 1 步重标定。
- **重开后断言失败**：缺陷真实复现（RED 形态）——按 change 纪律回报，不在测试内绕过。

## 回滚

不适用（测试配方，无产品状态变更；误用产生的只有 tempdir 残留，随测试结束清理）。暂停点/IoFailPoint 为默认不生效的一次性测试支撑，不改变产品行为。

## 证据

- 配方来源与两条不可达路径论证：change `iterations/004-torn-flush-fix/000-initial.md` Act Response「与计划的偏差 1」+ Plan Review F-2（逐项核实）与 F-6（Runbook 候选核实）。取回：`git show 7e8563e:.agents/changes/2026-12-05-ms65-table-definition-evolution/iterations/004-torn-flush-fix/000-initial.md`。
- 见证代码：`tests/ddl_layout_publication_test.rs::variably_sized_catalog_update_crash_midpoint_keeps_table_row`（配方全流程，含用例 doc 内嵌的两不可达路径说明）、`park_at_catalog_commit_flush`、`src/storage/catalog_commit_flush_window.rs`、`src/database.rs::arm_io_failure`。
- 适用限制：跨页构造常量（177 张、`free < 64`、`W2_PK` 长度）为该夹具现场实测值，换夹具须重测；配方不适用于非目录两相刷盘窗口。
