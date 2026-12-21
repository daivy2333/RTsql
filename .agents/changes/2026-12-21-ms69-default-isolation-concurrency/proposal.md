# 提案：MS69 默认隔离与并发写正确性

## 目标重述

让默认可用的数据库会话具有明确且真实的 RepeatableRead 隔离合同：显式事务从 begin 快照读取，并在过期快照上写已提交变化时以 SQLSTATE `40001` 中止整笔重试；默认 auto-commit 写语句按独占写闸门串行，不再丢失更新或产生同一主键两条可见行；组提交成员账目在事务终结时清理；基线测试、中英文 README 与并发写/冲突率基准与合同一致。

请求类别：**调整**（默认 RepeatableRead 的可见性与写冲突语义从历史无快照路径切换为真实快照隔离，属于功能语义变化）。用户 2026-12-18 已裁定采用方案 C（真实 RepeatableRead）；本提案记录该已批准方向，不重开方案选择，design 记录方案 C 与被替代方案及成立前提。

## 需求

| 编号 | 需求 |
|---|---|
| R1 | 默认 `Database::open` 打开的 RepeatableRead 显式事务读取 begin 快照并贯穿扫描、索引与 DML 读路径：不读其他事务未提交写，读己之写，跨语句不读 begin 之后的新提交；同事务 UPDATE 后只出现自身新版本，不出现同一行新旧两版。ISS87 关闭。 |
| R2 | 默认 RepeatableRead 的 auto-commit 查询语句以语句开始时点的视图执行：排除未提交写，读得到语句开始前已提交的行；ReadCommitted 语句视图与 Serializable 快照分流保持既有语义。 |
| R3 | 默认 RepeatableRead 显式事务基于过期 begin 快照写已被其他事务提交修改的行时，语句返回 SQLSTATE `40001` 并毒化整笔事务：后续语句与游标打开返回 `40001`，`COMMIT` 走回滚收尾并返回 `40001` 分类，`ROLLBACK` 成功，先提交者效果保留，重试新事务得到串行等价结果；互不相交的写（含写偏斜形态）不因其他提交被中止（RR 不承诺防写偏斜）；普通约束失败保持既有错误面且不转 `40001`。 |
| R4 | 写闸门占有与可见性交接明确：显式事务首写取得的独占写闸门持至事务终结，且提交/中止的可见性状态（版本提交标记、活跃集移除、epoch 更新、中止清理）完成后才释放；等待写者不会观察到半提交/半中止状态；锁等待预算耗尽仍为 `DatabaseLocked`（无 SQLSTATE），锁序 `write_gate → session_gate` 保持。 |
| R5 | 默认 RepeatableRead（及 ReadCommitted）的 auto-commit 写语句取独占写闸门并持至语句事务提交完成：并发同行自增两条都成功且终值串行等价，`SELECT` 恰一行；并发同主键 INSERT 一成一败（`Duplicate key`）且恰一行；不出现 `Key not found`、丢失更新或同一主键两条可见行；路由附加目标与 `CALL` 写形态同判；读语句不取闸门。ISS85 关闭。 |
| R6 | 组提交成员路径 `TransactionManager::commit_by_id` 成功移出活跃集后清理该事务的 `tx_versions` 条目；多文件组提交终结后主库与参与库的活跃集和 `tx_versions` 均为空，重复提交无残留增长；版本标记顺序、WAL 记录与恢复结论不变。ISS86 关闭。 |
| R7 | 兼容与交付面闭合：ReadCommitted 语句视图、Serializable 既有保守全局判据/毒化/跨文件组中止保持；锁定旧默认语义的基线测试改写并通过；并发写/冲突率基准更新；中英文 README 描述与实际合同一致；受影响回归集与 M19 分批全量通过；页格式、WAL、恢复协议与数据文件无需迁移。 |

## 场景草图

| 场景 | 前置状态 | 触发动作 | 可观察结果 / 边界条件 |
|---|---|---|---|
| S1 显式 RR 快照与无脏读 | 默认库；`t(1,0)` | tx begin 读 `n=0`；另一事务插入/更新未提交；tx 再读；另一事务提交后 tx 再读 | 未提交写不可见；两次读均为 begin 值 `0`；tx 读得到自身写；提交后新事务读到新值。 |
| S2 同事务更新单版本 | `t(1,'a')` | tx 内 `UPDATE t SET name='b' WHERE id=1` 后 `SELECT name`，再 `ROLLBACK` | 查询只返回 `['b']`（不返回旧值 `a`）；回滚后重开/新读为 `['a']`。 |
| S3 默认 auto-commit 读一致 | tx 插入未提交行 | 同库执行 auto-commit `SELECT *`；tx 提交后再 SELECT | 第一次为空；提交后出现该行；未提交 insert 不出现在默认查询。 |
| S4 RR 丢失更新冲突 | `t(1,1)`；tx1、tx2 均 begin 并读 `1` | tx1 `UPDATE n=2` 并提交；tx2 `UPDATE n=2` | tx2 写语句返回 `Err` 且 SQLSTATE `40001`；tx2 被毒化；tx1 效果保留 `2`；tx2 回滚后重试新事务得到 `3`。 |
| S5 RR 互不相交写/写偏斜形态 | `t(1,0)`、`t(2,0)`；tx1/tx2 各自读对方为 0 | tx1 写 `id=1`；tx1 提交后 tx2 写 `id=2` | 两笔都成功提交（不因另一行提交被中止），两行效果都落地；RR 不承诺防写偏斜。 |
| S6 过期快照遇 auto-commit 提交 | `t(1,0)` | tx begin 读 `0`；auto-commit `UPDATE n=5` 提交；tx `UPDATE n=n+1 WHERE id=1` | tx 写返回 `40001` 并毒化；回滚后新事务读到 `5`；tx 不能提交部分效果。 |
| S7 快照外新行 | 空表 `t` | tx begin；auto-commit `INSERT id=1` 提交；tx 查询与按主键 UPDATE/DELETE | tx 查询为空；按主键 UPDATE 返回既有缺行错误（`Key not found`）且无 `40001`，DELETE 影响 0 行；整表 UPDATE/DELETE 跳过该行。 |
| S8 毒化合同（语句/游标/会话） | RR tx 因过期写被毒化 | 再发 SELECT；打开 `open_rows_in_tx`；调用 `COMMIT`；调用 `ROLLBACK` | SELECT 与游标打开返回 `40001`；`COMMIT` 回滚整笔并返回 SQLSTATE `40001` 分类；`ROLLBACK` 成功；会话 `commit` 同样透传 `40001`。 |
| S9 并发 auto-commit 同行自增 | 默认库 `t(1,0)` | `tokio::join!` 两条 auto-commit `UPDATE t SET n=n+1 WHERE id=1`，多轮 | 两条均成功，终值 `2`，`SELECT id,n FROM t` 恰一行；无 `Key not found`、无同主键两行。 |
| S10 并发 auto-commit 同主键插入 | 默认库空表 | `tokio::join!` 两条 `INSERT INTO t VALUES (1, ...)` | 一条成功、一条 `Duplicate key`（无 SQLSTATE）；恰一行可见；无重复可见行。 |
| S11 路由附加目标/CALL 并发写 | 主库 + 附加库；显式事务或 auto-commit | 显式事务持闸门时另一句柄对附加表/主库执行 auto-commit 路由 DML 或 `CALL write_row`；预算 0 | 目标库独占闸门冲突返回 `DatabaseLocked`（无 SQLSTATE）；释放后重试成功；路由 DML/CALL 写不交错破坏。 |
| S12 写闸门排队、超时与终态交接 | 预算 `Some(0)` 或默认预算；`t(1,0)` | tx1 首写持闸门；tx2 auto-commit/显式写竞争；tx1 commit 或 rollback 后重试/排队者继续 | 预算耗尽返回 `DatabaseLocked`；排队者在 tx1 终结释放后观察到最终提交或回滚状态（提交后值可见，或过期快照写 `40001`）；回滚后新写读到未改动旧值；不会读到半提交/未清理版本。 |
| S13 多文件组提交账目 | 主库与附加库各有表 | 显式事务同时写两库并 `commit`（组提交）；随后再提交一轮；重开 | commit 返回后两库活跃集与 `tx_versions` 为空；重复提交无条目增长；重开数据一致、WAL 记录不变。 |
| S14 既有隔离级别兼容 | 打开 ReadCommitted 或 Serializable | RC 显式事务跨语句读到新提交、自身写可见；Serializable 丢失更新/写偏斜/毒化/跨文件组中止基线脚本 | RC 无 `40001` 且语句视图跨语句可见新提交（auto-commit 写独占串行的并发正确性变化不改变其结果）；Serializable 保守全局 40001 判据、毒化与跨文件组中止保持。 |
| S15 普通语句失败 | 显式事务内 | 执行重复键、CHECK 违反、类型门等失败语句；随后继续事务 | 返回既有错误文案与 SQLSTATE（`Duplicate key` 等无 SQLSTATE），不毒化、不走 `40001`；事务仍可继续或回滚。 |
| S16 基线与文档/基准 | 仓库当前测试与 README/基准 | 改写旧默认语义断言；更新中英文 README 与并发写/冲突率基准；运行受影响回归与 M19 分批全量 | 旧语义测试改为新合同断言后绿灯；README 两版描述一致；基准编译并完成冒烟；M19 各批 0 failed。 |
| S17 持久化与恢复兼容 | 提交/回滚/删除后的库文件 | 关闭并重开、既有崩溃恢复/回滚/删除基线 | 已提交效果可见、回滚与删除不复活；WAL/页/文件格式无变化、无迁移。 |

## 明确不做

- 进程内并行多写者（I103 并行写部分）与跨进程多写者；维持库级写闸门与文件锁既有边界。
- 自研 server 协议与旧协议退役（MS75+）、事务终局/持久化/取消合同（MS70）、显式事务 DDL 可回滚（MS71）、完整性能基准套件（MS78）。
- 把 Serializable 改为行级/SSI 判据或弱化其既有保守全局判据；RR 改为 Serializable 判据；DDL 纳入冲突判据。
- 索引条目多版本化或墓碑索引保留：删除/改键后旧快照行的索引点查可达性不在本次范围（沿用既有索引映射边界，整表扫描按版本链/数据页给出快照行）。
- ReadCommitted 语句视图语义变更（仅随 ISS85 根因让 auto-commit 写独占串行）。
- 页格式、文件头、WAL 记录、恢复协议、checkpoint 行为变更或数据迁移；语句级隔离级别入口或 CLI 打开参数；Lean 形式化验证（None，独立 Lean 路线 change 不动）。
- 身份证明/判定层或专用校验工具（公共规则禁止）；修改里程碑、全局 tasks、SNAPSHOT、模块条目、M/I/R 与 Issue（由后续收尾单元按同步清单处理）。

## Gate 1 记录

- 场景缺口扫描已完成：覆盖正常路径、失败路径、边界（快照外新行、缺行、约束失败）、组合（路由/`CALL`、多文件组提交、显式事务与 auto-commit 交错）、错误/超时（`DatabaseLocked`、毒化 `40001`）、取消/回滚与兼容性（RC/Serializable/恢复）。
- 需求与范围与已批准 MS69 条目 Scope/Exit criteria 一致；方案 C 由用户 2026-12-18 选定，无需新增用户选择。实现层面的默认假设已在 design 标注，供用户否决：行级版本校验作为 RR 过期写判据、写闸门在终结可见性后交接、auto-commit 独占闸门同时覆盖 RR/RC（ISS85 根因一致）、索引删除/改键旧条目不复原。
- Gate 1 批准：派发 goal 注入第 1 条声明本次 goal 指令构成用户批准检查点的批准；未扩大 goal 范围，无跳过项。
