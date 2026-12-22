# 提案：MS70 事务终局、持久化与取消合同

## 目标重述

让 RTsql 的事务提交、回滚、取消、组提交、checkpoint 与关闭路径具有明确且可依赖的终局：提交成功只在 WAL 已确认持久、版本提交标记完成且活跃事务移除之后报告；WAL 写盘、关闭刷盘与事务失败不再伪装成功，无法判定时明确给出结果未知；取消不会丢失脏页，也不会让运行期结论与重开恢复结论相反；事务句柄不可伪造、丢弃或失败后可回收；写闸门与事务账目在成功、失败、取消和超时路径都不泄漏；`close` 文件锁合同与文档一致；ISS88、ISS89、ISS90、ISS92、ISS93、ISS94、ISS102 逐一处置，ISS113 按 design 明确处置，受影响回归集与 M19 分批全量通过。

请求类别：**延续**（MS70 是 2026-12-18 已批准路线中的既定里程碑，消费已登记缺陷与已验证基线；不改变产品方向。实现层面的领域分叉按 M24 咨询只读专家并在 design 记录所选方案、理由与被替代方案）。

## 需求

| 编号 | 需求 |
|---|---|
| R1 | 单文件提交终局与 WAL 写盘失败传播（ISS90）：`Database::commit` / `TransactionManager::commit` 只有在 WAL `CommitTxn` 已确认持久、版本提交标记完成且活跃集移除后才返回成功；WAL 写盘/fsync 失败向调用方传播且不得把事务标为已提交；普通等待者与检查等待者对同一刷盘批次取得一致且真实的结果；失败时按 design 合同区分明确未提交与结果未知，且内存事务账目、版本与写闸门不残留矛盾状态。 |
| R2 | 写闸门终局交接与零泄漏（ISS88）：显式事务写闸门持至持久化与可见性更新/中止清理真正完成；MS69 已覆盖的正常成功路径保持；组提交等待超时、成员失败、提交失败、回滚/回收失败与取消路径不再在事务仍活跃时提前释放闸门，也不遗留残闸；锁序 `write_gate → session_gate` 与 `DatabaseLocked` 错误面不变。 |
| R3 | BufferPool 取消安全（ISS89）：`flush_all`、`flush_pages`、`flush_all_except`、`evict_one` 等路径的写盘 future 被丢弃（取消）时，不丢失脏状态、不让旧在途写与后续新写并发覆盖最新字节、驱逐候选不丢失且不卡死；在途写完成或失败后页状态落到正确终态（成功清在途、期间再脏保持脏；失败恢复脏）；后续 flush 能写出最新字节；`evict_one` 不持 `clock_hand` 锁跨存储写 await；写盘失败与取消路径状态恢复一致。 |
| R4 | 事务句柄不可伪造、回收与取消一致性（ISS92、ISS102）：事务句柄只能由当前库的活动事务持有，伪造、跨库或已终结句柄被拒绝；丢弃（Drop/RAII）、失败或取消的事务有明确回收路径，活跃集、`tx_versions` 与写闸门无残留，死状态被清理；auto-commit 提交取消按提交点划分终局——提交点前取消不提交，提交点后取消不得被回收路径回滚，运行期结论与崩溃重开恢复结论一致；ISS102 先补确定性复现再修复。 |
| R5 | 未决组等待超时、checkpoint 跳过与 shutdown 刷盘失败的可观察结果（ISS93）：组提交决议已持久但本地成员未收敛以 `CommitOutcome::CommittedLocalPending` 暴露；显式 `checkpoint`/`close` 遇未决组返回明确错误且不截断；WAL `shutdown` 刷盘失败传播到 `close()`；自动 checkpoint 遇未决组按顺延处理不伪报九步完成；`TRUNCATE`/CLI 等可达消费点不再静默掩盖跳过或失败（按 design 合同）；既有锁定旧行为的测试随合同更新。 |
| R6 | `close` 文件锁合同与文档一致（ISS94）：按 design 选定「显式释放文件锁」或「README 合同对齐」之一，使中英文 README、实现与测试对 `Database::close()` 的文件锁语义一致，并说明 `Database` 克隆句柄与重开锁等待的边界。 |
| R7 | ISS113 提交-检查点并发窗口处置：对已登记但未复现的静态交错（`CommitTxn` 持久化后释放 `session_gate` 再 `commit_mark_versions` 的提交-检查点窗口，以及组提交主库 `GroupDecision` 截断、中止/checkpoint 并发的同根因静态路径）在 MS70 内先用受控暂停点做确定性复现；RED 成立后在本 change 内修复并验证提交写入在并发 checkpoint 与崩溃重开后保留，运行期/恢复结论一致；不得把未复现写成已确认，也不得静默略过（若复现不成立则停止回报 Plan，不虚构修复）。 |
| R8 | 验证、兼容与交付：既有 RR/RC/Serializable 隔离语义、组提交协议与恢复结论、页/WAL/文件格式与数据不迁移保持；受影响回归集按 M19 分批通过，最终树在仓库级排他锁下完整通过 M19 分批全量；中英文 README 与用户可观察合同同步，模块边界变化形成同步清单；不引入身份证明机制、判定层、专用审计工具或新依赖；Lean 形式化义务为 None。 |
| R9 | ISS109 回滚索引还原确定性（按 M23 在 MS70 change 追加 Iteration 005 / T11 承载）：显式事务对同一行执行 UPDATE→DELETE（及 UPDATE→UPDATE、INSERT→UPDATE→DELETE、rekey UPDATE→DELETE、已知提交失败本地清理等版本链形态）后回滚时，PK、唯一与二级索引按版本链确定性还原为恰好一个存活版本条目，不依赖 `HashSet` 迭代顺序、不重复插入、不残留指向已中止版本的条目；回滚后 `search_all(key)` 恰 1 条，点查与全表扫描各 1 行；覆盖 U→T 与 T→U 两种清理顺序的确定性回归（不依赖进程级 `HashSet` 随机种子）；完成同根因出现点排查与处置；既有 `explicit_tx_test::rollback_of_update_then_delete_restores_pre_update_version` 断言不弱化，修复后在最终代码重跑 MS70 Iteration 000 的 B02 整批确认退出 0 / 0 failed。 |
| R10 | 提交终局跨任务诊断等待归属回归修复（按 M23 在 MS70 change 追加 Iteration 006 / T12 承载）：修复 MS70 Iteration 002（`85bb14e`）将单文件提交终局移入 `tokio::spawn` 后，`PreparedCommit::wait` 因 task-local 语句阶段绑定不跨任务传播而丢失 `Category::Queue` 等待归属的回归；单文件提交终局子任务及同根因组提交成员终局子任务中的 WAL flush 等待（及页读/清理等待）仍计入发起该语句的摘要（`Module::Wal` `commit` 阶段 `Category::Queue > 0`），且等待只出现在该语句摘要、不泄漏到其它语句；既有 `tests/diagnostics_wait_test.rs::commit_wait_classes_present` 断言不删改、不放宽，新增确定性回归在修复前 RED（Queue=0ns）、修复后 GREEN；M22 诊断观察语义、SQL 结果/错误文本/SQLSTATE 不变，不改 `record_wait` 的 `try_with` 容错策略掩盖丢失；修复后最终树冻结并在仓库级排他锁下完成 M19 分批全量，T10 的完成以本 Iteration 的最终全量结果为准。 |

## 场景草图

| 场景 | 前置状态 | 触发动作 | 可观察结果 / 边界条件 |
|---|---|---|---|
| S1 单文件提交写盘失败 | 新建文件库；表已有初值；arm `IoFailPoint::WalFsync`（或阻塞写盘失败） | 执行单文件显式事务 `COMMIT` 或 auto-commit 写语句 | 提交返回错误而非成功；WAL 无完整提交记录（failpoint 时整批缺席）；版本不标 committed/活跃集不残留矛盾；后续同库可用或按合同给出结果未知；重开恢复与返回结论一致（不把未持久写显示为已提交）。 |
| S2 提交点前取消 | auto-commit 语句执行中，或 `commit` future 在 `CommitTxn` 进入 WAL 之前被丢弃 | 丢弃语句/提交 future，随后触发回收并查询/重开 | 事务未提交；回收写中止并清理版本与写闸门；运行期与重开均看不到该写；无活跃事务残留。 |
| S3 提交点后取消 | auto-commit 或显式 `commit` 在 `CommitTxn` 已提交给 WAL/持久化后、版本标记或活跃集移除前被丢弃 future | 丢弃 future，触发回收/下一次写，查询运行期结果并崩溃重开 | 提交点后取消不产生 `AbortTxn` 回滚；提交完成（标记与活跃集移除/回收一致）；运行期与重开均视为已提交；写闸门释放且无重复回收。 |
| S4 事务句柄伪造/误用/丢弃 | 库 A、库 B 均打开 | 用库 A 句柄在库 B 执行/提交/回滚；用内部构造的无效/不活跃句柄操作；把未终结句柄直接丢弃；同 id 重复终结 | 伪造/跨库/失效句柄被明确拒绝且零副作用；丢弃句柄在后续触发点回收（活跃集、`tx_versions`、写闸门清空）；显式多文件句柄丢弃时参与者同回收；合法事务行为不变。 |
| S5 BufferPool 写盘取消 | 池内有脏页；注入阻塞写存储（`GatedWriteStorage` 形态） | 在 `flush_all`/`flush_pages`/`flush_all_except`/`evict_one` 的写盘 await 中丢弃 future | 被取消不丢失脏状态/驱逐候选；在途写不会被后续新写并发覆盖，完成后成功清在途（期间再脏保持脏）或失败恢复脏；后续 flush 写出最新字节、驱逐不卡死；写失败与取消均不把页误作已落盘，数据不丢。 |
| S6 组提交等待超时/成员失败 | 主库 + 附加库显式事务，组提交已持久决议但成员本地提交失败或迟迟不收敛 | `commit` 遇到成员失败/等待超时；随后 `checkpoint`/`close`/重开 | `commit` 返回 `CommittedLocalPending` 并列明未收敛成员（已提交终局，不误报可回滚/未知）；成员失败/未收敛时不在活跃成员仍持版本时误放写闸门；主库/参与者 checkpoint 因未决组返回错误且不截断恢复所需决议记录；重开后组结果一致。 |
| S7 未决组存在时 checkpoint | 库存在未决组登记 | 调用 `Database::checkpoint()`、`close()`、自动 checkpoint、CLI `rtsql checkpoint` 或 `TRUNCATE` | 显式 `checkpoint`/`close` 返回明确 `PendingTransactionGroups` 错误且 WAL/位点字节不动；`close` 仍执行 WAL shutdown；自动 checkpoint 顺延不截断；CLI/TRUNCATE 不静默掩盖；未决组清除后再次 checkpoint 正常截断。 |
| S8 shutdown 刷盘失败 | WAL 缓冲有未刷记录且 `write_batch` 失败注入 | 调用 `close()`/`WALBuffer::shutdown` | 刷盘失败传播到 `close()` 返回错误（按 design 合同）；缓冲/磁盘状态可诊断，不返回成功掩盖失败；随后重开按既有恢复语义处理。 |
| S9 close 锁合同 | 文件库打开；另一打开者/重开路径 | 调用 `close()` 后按选定的文件锁合同操作（显式释放时直接重开；文档对齐时按文档描述 drop 句柄后重开） | 中英文 README、实现与测试断言一致；跨进程/同进程锁行为、错误文案与既有 `DatabaseLocked` 语义不被破坏。 |
| S10 提交-检查点并发窗口（ISS113） | 可暂停的提交路径：`CommitTxn` 已持久化并释放 `session_gate`、`commit_mark_versions` 未完成；或组提交主库决议/成员提交窗口；或中止清理窗口 | 用确定性暂停点驱动并发 `checkpoint()`/`close()`，随后释放/崩溃蓄意丢弃脏页并重开 | 复现前结论为待确认/已复现如实记录；若修复，并发 checkpoint 不得截断恢复所需终局记录或必须先刷出对应页头，崩溃重开后已提交写入保留、未提交/中止语义正确。 |
| S11 写闸门终局交接与失败路径 | 高预算/零预算写闸门；提交、回滚、组提交、回收失败/超时/取消 | 等待写者竞争；在提交/回滚各阶段注入失败/取消 | 等待写者仅在终态完成后获得闸门，不观察半提交/半中止状态；失败/取消后事务被清理或保持独占直至清理成功，无残闸导致永久 `DatabaseLocked`；锁序与错误面不变。 |
| S12 取消与重开一致性 | 显式/auto-commit 写入后各阶段取消或失败 | 依次崩溃重开、`close` 重开、新会话读取 | 提交点前取消/失败均不复活或泄漏；提交点后取消/成功重开均可见；无“运行期未提交、重开已提交”或相反；索引与行数据一致。 |
| S13 兼容与旧合同保持 | RR/RC/Serializable、跨文件组提交、WAL/恢复/加密/只读/内存会话 | 运行既有合同与回归测试（含更新后的旧语义断言） | 隔离、错误、锁等待、只读 25006、组协议 WAL 记录与恢复、页/文件/WAL 格式不变；被本次新合同替换的旧断言更新且其余不弱化。 |
| S14 交付与全量验证 | 全部实现完成、工作区冻结 | 受影响回归按 M19 分批；最终树持 `<git-common-dir>/full-test.lock` 跑完整 M19 分批全量；核对文档/模块边界清单 | 受影响回归与全量各批退出码 0 且 failed 0、覆盖对账 0；README/模块同步清单与实现一致；无身份证明机制/判定层/专用脚本/`evidence/`。 |
| S15 事务回滚索引还原（ISS109） | 表有种子行（PK/唯一/二级索引条目在位）；显式事务对同一行执行 UPDATE→DELETE（含多次 UPDATE、rekey、INSERT→UPDATE→DELETE、多行/跨表与已知 WAL 提交失败本地清理等形态） | 回滚（或提交失败本地清理）后按版本链清理事务创建的版本 | 每个存活键在 PK、唯一、二级索引各恰 1 条且指向存活版本；`search_all` 恰 1 条、点查与全表扫描各 1 行；无重复条目、无指向已中止版本的条目；结果不随版本清理顺序（U→T 与 T→U）变化；既有失败用例断言保持并通过。 |
| S16 提交终局跨任务等待归属 | 诊断采集开启，库/表就绪；单文件 auto-commit 写语句（或同根因组提交成员终局）经 `Database::commit` 打开 `Wal` `commit` 阶段并在 `tokio::spawn` 终局任务中等待 `CommitTxn` 刷盘确认 | 执行 `INSERT` 后读取诊断摘要，再执行查询；修复前同场景 `commit` 阶段 `Category::Queue=0ns`，修复后经诊断门面捕获并在子任务恢复同一语句阶段作用域 | 发起插入语句的 `commit` 阶段 `Category::Queue > 0`（Lock/Io/Schedule 语义与既有 MS44 合同一致），行可见且诊断不改变 SQL 结果；等待只出现在该语句的 `commit` 阶段，不泄漏到随后查询摘要；既有 `commit_wait_classes_present` 与新增确定性回归在修复前 RED、修复后 GREEN。 |

## 用户可观察接口与输出变化（M22 明示）

- `WALBuffer::shutdown` 由无返回值改为 `Result<(), WalError>`，直接调用方必须处理结果。
- `Database::commit` 返回 `Result<CommitOutcome, StorageError>`；`TransactionSession::commit` 同步返回 `CommitOutcome`；组提交决议已持久但本地成员未收敛时产生 `commit committed; local convergence pending: <tx ids>` 错误结果（`sqlstate: None`，不静默当完整成功，也不让调用方误以为可回滚）。
- 显式 `Database::checkpoint` / `close` 遇未决组由静默成功改为返回 `StorageError::PendingTransactionGroups`（`sqlstate: None`）；CLI `rtsql checkpoint` 经既有错误分支输出 `checkpoint failed: ...`，`TRUNCATE` 因前置 checkpoint 失败而拒绝；`close` 仍执行 WAL shutdown，若 checkpoint 与 shutdown 均失败返回组合错误 `CloseFailed`。
- WAL 写盘/fsync 失败后进入粘性失败（fail-stop）：当前会话后续写/提交、checkpoint、close 返回明确错误且不截断 WAL；写盘结果无法判定时返回 `commit outcome unknown:` 错误；已持久提交但本地最终化失败返回 `commit persisted but local finalization failed:` 错误（均无新增 SQLSTATE；MS71 再分类）。
- `Transaction::new` 不再公开（伪造/跨库/失效句柄被拒绝），公开死枚举 `TransactionState` 移除；`Database::commit`/`TransactionSession::commit` 的 `CommittedLocalPending` 在 CLI 输出中表现为明确错误消息。
- README 中英文与 RustDoc 对 `Database::close()` 的文件锁合同改为与实现一致（锁由打开的存储句柄持有，随最后一个 `Database` 句柄 drop 或进程退出释放）。
- 诊断等待归属（M22 观察面，R10）：修复 MS70 回归后，单文件提交终局 `tokio::spawn` 子任务（及同根因组提交成员终局子任务）中发生的 WAL flush 等待与子任务内页读/清理等待恢复计入发起语句的 `commit` 阶段（组提交语句摘要补齐此前因 task-local 不跨 spawn 而静默丢失的成员终局等待统计）；不改变 SQL 结果、错误文本、SQLSTATE、诊断公开模型或默认配置。

## 明确不做

- 显式事务内 DDL 合同与 SQLSTATE 分类（MS71）；公开 API 门面收窄（MS72）；server 会话 TTL、幂等与旧协议退役（MS75）；并行多写者/跨进程多写者；性能基准套件（MS78）。
- 改写页格式、文件头、WAL 帧/记录格式、checkpoint 位点格式或数据迁移；除非 design 中 ISS113 的独立验证证明必须且经用户另行批准，否则不在本 change 改格式。
- 放宽或改变 MS68/MS69 已交付的 RR/RC/Serializable 隔离语义、毒化/SQLSTATE `40001`、auto-commit 写闸门按形状与隔离级别分派（D9）与 `backup_to` 停写窗口。
- 把未复现的 ISS113 静态推导写成已确认缺陷；也不在无验证的情况下静默丢弃。
- 引入身份证明/判定层/专用审计工具、新依赖、以测试专用协议替代真实行为断言。
- 不为 ISS109 重设计索引多版本化，也不改变索引树「同键多条目」对合法多行（二级索引同值、哈希派生键碰撞）的允许语义或索引页/树格式。
- 修改项目级产物（milestones、`tasks.md`、`SNAPSHOT.md`、模块条目、M/I/R、Issue）——由主分支上的 docs-maintainer / experience-recorder 单元处理；不触碰 Lean change worktree 与其分支；不触碰主仓库工作区。
- 不改变诊断观察语义与默认配置，不为消除本回归而修改 `record_wait`/`wait_timing_start`/`current_wait_slot` 的 `try_with` 容错策略、删除或弱化既有诊断断言；不扩展提交终局取消安全/状态机/写闸门/ISS113 合同；不改 WAL/页/文件/恢复协议或公开 API；`alter_table` 四处分派 spawn 与 `data_scan` 预取 spawn 等既有同模式观察项不在本次扩范围（见 design D11 分类）。

## 依赖与已批准方向

- 硬前置 MS69 已合并 master（合并提交 `1bcb203`，当前基点 `8b587c4`）；MS69 的默认 RR 快照/40001、写闸门按形状分派、组账目清理、ISS112 恢复回填是本计划的当前基线。
- 消费 Issue：ISS88、ISS89、ISS90、ISS92、ISS93、ISS94、ISS102、ISS113；追加承载 ISS109（既有 open 实质缺陷，Act Iteration 000 阻塞暴露，按 M23 在 MS70 change 追加 Iteration 005 / T11 修复，承载落点与理由见 design D10）。各 Issue 在 `8b587c4` 上的逐项核对结论见首个 Iteration 的 Plan Context「Investigation Facts」与 design。
- 路线：MS70 是 MS70 → MS71 → MS72 → MS75 与 Lean 路线 MS90/MS91/MS95/MS96 相关基线的链头；本 change 不改动 Lean 路线或 `formal/`。

- 本次回归 Issue 候选：Iteration 004 T10 B06 暴露的 `diagnostics_wait_test::commit_wait_classes_present` 失败由本 change 提交 `85bb14e` 引入，按 M23 由 experience-recorder 登记 Issue，按 M23 追加 Iteration 006 / T12 落地修复与最终全量；关闭与指针更新由 Recorder 在最终全量通过后按用户指令执行，本分支不改 Issue 条目。

## Gate 1 记录

- 场景缺口扫描已完成：覆盖 Happy Path、Sad Path、Edge Case、组合（多文件组提交、checkpoint/提交并发、取消与恢复）、错误/超时/取消（WAL 写盘失败、shutdown 失败、等待超时、future 丢弃）与兼容性（既有隔离/恢复/格式/文档）。

- 实现层面的领域分叉（终局与结果未知表达、取消/恢复判定、ISS113 处置、close 锁方向）按 M24 咨询只读专家，结论、理由与被替代方案写入 design；不新增用户问卷分叉。
- ISS113 未列入原 MS70 Exit criteria，本提案按 `Consumes` 与派发要求将确定性复现纳入本阶段；若复现成立则修复属于 MS70 提交持久化/恢复一致合同的必要条件，不新增产品功能面，不静默把未复现写成已确认。
- Gate 1 批准：派发 goal 注入声明本次 goal 指令构成用户批准检查点的批准；未扩大 goal 范围，无跳过项。
- ISS109（R9）为 Act Iteration 000 阻塞暴露的既有实质缺陷，按 M23 追加 Iteration 005/T11 承载；属同一 goal 授权范围（未扩大范围：缺陷位于 `src/transaction/manager.rs` 同事务域，且本 change 新增的提交失败本地清理路径 `abort_local_cleanup` 使 `abort_cleanup_versions` 新增可达性）。
- R10 为 MS70 change 自身引入的诊断等待归属回归修复（恢复既有 MS44/M22 诊断观察归属，不新增产品功能面或用户可见 SQL/错误合同），按 M23 追加 Iteration 006 / T12 承载；M24 领域分叉（修复形态、跨任务作用域传递、`record_wait` 容错与回归测试设计）已咨询只读 `backend`/`testing` 专家并将采纳结论/替代方案记入 design D11 与 Iteration 006 Plan Context；属同一 goal 授权范围，无跳过项/无用户拍板项。
