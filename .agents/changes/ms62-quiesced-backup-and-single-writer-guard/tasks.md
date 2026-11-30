# tasks — ms62-quiesced-backup-and-single-writer-guard

Requirement 与场景正文见 `proposal.md`，技术决定见 `design.md`。Milestone：MS62（Consumes I101）。增补来源：用户 goal「遗留的几个问题全部在这轮工作进行解决」——ISS44 与 F10 并入 Iteration 003（增补轮），SNAPSHOT 刷新登记于 Iteration 004 收尾清单（归 docs-maintainer）；已登记 ISS58 并入 Iteration 005（增补轮，2026-11-30 goal 续派）；已登记 ISS59 并入 Iteration 006（增补轮，005 Review accepted 后展开、004 收尾轮之前）。

**增补路径注记**：无 PK 表 INSERT 首列重复值 `Duplicate key` 疑似缺陷经并行 explorer 只读定性——无 PK 表为在档预期语义、非缺陷、不登记，该增补路径关闭（Iteration 000 Cycle 000 Plan Review 核对注记与定性一致，R14 注记职责完成）。已登记 ISS58（CALL write_row 参与库写闸门缺失，主仓库 `.agents/issues/ISS58-call-write-row-missing-participant-write-gate.md`，处置 scheduled → 本 change）按「登记 → 本 Map 追增一轮增补 Iteration」路径并入为 Iteration 005（M23 同构）；ISS58 条目关闭归 experience-recorder。已登记 ISS59（auto-commit 路由 DML 附加目标写闸门缺失，主仓库 `.agents/issues/ISS59-autocommit-routed-dml-attached-target-missing-write-gate.md`，处置 scheduled → 本 change）按同路径并入为 Iteration 006（M23 同构）；ISS59 条目关闭归 experience-recorder。

## 任务清单

| Task | 内容 | Requirement | Iteration |
|---|---|---|---|
| T1 | 格式头 v2 与配对锚：`FORMAT_VERSION` 2、明文库随机盐、decode 版本化规则、initialize/validate 更新 | R2/R3/R4 | 000 |
| T2 | WAL 身份帧：`DbIdentity 0x0D` 记录类型、空 WAL 追加、`rewrite_truncate` 头部前置、reader 跳过、孤立 WAL 打开点名 | R2 | 000 |
| T3 | 位点配对锚：v2 位点扩展（明文 56B/加密 sealed body）、读取长度容错、陈旧位点打开点名 | R3 | 000 |
| T4 | 残缺 WAL 刻画与点名：撕裂尾部打开行为刻画测试 + 错误消息补 WAL 路径点名 | R1 | 000 |
| T5 | `Database::backup_to`：写闸门（D6 两入口 + 分类谓词单源）+ 停写窗口（D5 序）+ 逐表行数取样 + 取消恢复 | R5 | 001 |
| T6 | CLI `rtsql backup`：子命令装配、占用拒绝面、验证段（副本只读打开 + check_integrity + 行数比对）、退出码 | R6/R7 | 001 |
| T7 | README 备份段修订（双语：备份入口、验证、文件族配对规则、手工恢复路径、v2 兼容注记） | R8 | 001 |
| T8 | 单写者复现（观测先行）：同句柄并发 begin + 同行写当前行为锁定测试 | R9 | 002 |
| T9 | 守卫形态落地（D8 预裁定：显式写事务首个写语句持写闸门至终结 + busy-timeout 预算点名）或复现证明不需要守卫的合同确立；`RowLockTable` 处置记录 | R9/R10 | 002 |
| T10 | ISS44 残留验证：受影响批 + 真实 CLI 两态探针，闭环依据入 Act Response | R11 | 003 |
| T11 | F10 对齐：`write_target_refs` 透过顶层 EXPLAIN + 六族 42P01 同面测试 + real_t 0A000 不变锁定 | R12 | 003 |
| T13 | ISS58：`write_row` 参与库写闸门（D13 同型登记）+ CALL 放弃自愈触发点 + 单写者守卫测试族扩展 | R15 | 005 |
| T14 | ISS59：auto-commit 路由 DML 附加目标写闸门（D14 语句级作用域）+ 单写者守卫测试族扩展 | R16 | 006 |
| T12 | 收尾全量：M19 分批（等分规则）+ 批次对账 + 差额归因；SNAPSHOT 刷新交接清单 | R13 | 004 |

## Iteration Plan

### Iteration 000: WAL/位点配对身份与打开时残缺孤立检测

- Tasks: T1, T2, T3, T4
- Depends on: None
- Stable result: v2 库的 `.db`/`.wal`/`.checkpoint` 三件以 32B 配对锚绑定；读写与只读打开对外来 WAL、外来位点、残缺 WAL 尾部点名拒绝；v1 库行为面逐字节不变（legacy 既有测试 GREEN）。
- Verification boundary: 受影响回归集——新增配对检测测试文件 + `file_header`/`wal`/`checkpoint`/`recovery`/`database` 单测 + 既有 `legacy_compat`/`checkpoint`/`database_file_lock`/`busy_timeout` 相关目标 + WAL 恢复面 e2e；`cargo test --test <受影响目标> -- --test-threads=1`。收尾分级在 Iteration 004。
- Diagnostic boundary: 打开路径（`database.rs::assemble`）、WAL 读写两侧、位点编解码、头编解码；失败先分类到「锚生成/帧写入/校验判定/错误面」四段。
- Non-goals: 备份入口（001）；只读打开语义变化（沿用 `assert_no_pending_wal` 既有拒绝面，仅加配对校验）。

### Iteration 001: 停写备份与备份验证

- Tasks: T5, T6, T7
- Depends on: 000（打开副本走 000 后的打开语义；身份帧/位点锚已生效）
- Stable result: `Database::backup_to` 与 `rtsql backup` 两入口可用；备份自带验证（integrity + 行数）；README 双语备份段与实现一致；并发备份与写、占用拒绝、边界拒绝场景全部有测试锁定。
- Verification boundary: 受影响回归集——新增 backup 测试文件（lib + CLI 子进程两形态，含 S1–S12 可自动化面）+ `database.rs`/`cli` 单测 + `checkpoint_command_test`/`database_file_lock_test`/`check_command_test` 既有目标；并发场景按计划声明固定重复次数取结果。CLI 真实子进程入口为完成判据的一部分（跨进程锁、退出码、stdout/stderr 面只能经真实入口观察）。
- Diagnostic boundary: backup_to 窗口序（守卫 → 闸门 → checkpoint → 拷贝 → resume）、CLI 装配与验证段、README 文案；并发失败先复跑一次判定偶发（公共规则允许的一次复核）。
- Non-goals: serve 运行期备份、增量/在线备份、目标已存在覆盖、多文件（ATTACH 附加库）备份。

### Iteration 002: 单写者守卫复现与形态裁定

- Tasks: T8, T9
- Depends on: 001（复用写闸门基建与两入口获取点）
- Stable result: 同句柄并发写事务有确定合同：守卫落地（排队 + busy-timeout 预算 → 点名错误）并有 RED→GREEN 测试锁定，或复现证明不需要守卫的合同经观测测试确立并记录；`RowLockTable` 处置记录在案（design D8）。
- Verification boundary: 受影响回归集——新增并发写事务测试（tokio::join/spawn 同句柄）+ 既有 `concurrent_test`/`prepared_statement_test`/`caller_operation_tx_test`/显式事务相关目标；时序判定按计划声明固定重复次数。若复现推翻守卫需求，观测测试本身即交付物。
- Diagnostic boundary: `TransactionManager::begin/commit`、写闸门获取点、`DatabaseLocked` 错误映射；三次失败按公共规则 › 三次失败 反思形态预裁定本身。
- Non-goals: 行级锁接线、进程内多写者（I103）、跨进程多写；独立语义裁定（拒绝 vs 排队之外的新形态）按 Split signals 报告拆出建议，不在本 Iteration 内实施。
- 备注（条目 Split signals 落点）：复现若表明需要独立语义裁定，本 Iteration 保持「复现优先」——T8 的观测结果与拆出建议写入 Act Response 交调度器裁定，T9 仅在预裁定形态内执行。

### Iteration 003: 遗留收口（ISS44 验证闭环 + F10 文案族对齐）【增补轮】

- Tasks: T10, T11
- Depends on: None（与 000–002 无代码交集；按序排在收尾前）
- Stable result: `RTSQL_PROFILING` 两态行为一致有当次运行证据，ISS44 闭环依据写入 Act Response（条目翻转交 recorder）；`EXPLAIN` 包裹写语句系统名同面 42P01 落地，包裹/未包裹/真实表三面测试锁定。
- Verification boundary: 受影响回归集——`system_table_test`/`explain_test` + 新增同面测试 + `cli_main_profiling_test`/`diagnostics_statement_test` + 一次真实 CLI 两态探针（S22/S23 的 CLI 面）。
- Diagnostic boundary: `pipeline.rs::register_table` 单点（F10）；探针差异归因（ISS44 只允许「无差异」结论，出现差异即返回 Plan 重新调查）。
- Non-goals: ISS44 条目文件改写（recorder 职责）；`EXPLAIN CREATE TABLE` 系统名两层文案对齐（design D9 记录不改）；openspec 规格改写（文件已退出工作区）。

### Iteration 005: CALL 参与库写闸门与放弃自愈（ISS58）【增补轮】

- Tasks: T13
- Depends on: 002（D6 写闸门基建、持有注册表、`reclaim_implicit_tx` F1 释放点——005 只消费不新增释放机制）
- Stable result: CALL 经 `write_row` 写附加库时取得参与库写闸门（与路由参与路径同型：预算等待 + 按 tx id 登记持至事务终结 + 防重入）；CALL 放弃场景参与库自愈触发点补齐；单写者守卫测试族覆盖 CALL 形态（互斥两方向 + 零预算 DatabaseLocked + 放弃自愈 + 主库面/组释放回归）。
- Verification boundary: 受影响回归集——`single_writer_guard_test`（新增 CALL 形态用例）+ `caller_operation_test`/`caller_operation_tx_test`/`group_tx_session_test`（CALL 与组路径既有面）+ `backup_test`（窗口交互面）+ `database.rs`/`pipeline.rs` 内嵌单测（lib）；`cargo test --test <受影响目标> -- --test-threads=1` + `cargo test --lib -- --test-threads=1`。并发判定沿计划声明的零预算即时判定技术（非时序敏感）。收尾分级在 Iteration 004。
- Diagnostic boundary: `pipeline.rs::write_row` 附加分支与参与回收触发点、`database.rs` 注册表/释放面消费正确性；失败先分类到「闸门获取/登记持有/终结释放/放弃自愈」四段。
- Non-goals: auto-commit 路由 DML 附加目标的跨主句柄闸门面（design D13 报告不并入，Issue 候选）；CALL 生命周期语义变化（begin/commit/守卫武装结构）；行级锁接线（I103）；ISS58 条目文件改写（recorder 职责）。

### Iteration 006: auto-commit 路由 DML 附加目标写闸门（ISS59）【增补轮】

- Tasks: T14
- Depends on: 002（D6 写闸门基建——`acquire_write_gate`/注册表原语只消费）；005（CALL 参与闸门交付面为本 Iteration 的互斥对象与测试基线，`shared_target_fixture` 先例）
- Stable result: auto-commit 路由 DML 写附加目标时取得目标库写闸门（排队 + busy-timeout 预算 + `DatabaseLocked` 族；主库目标 `Arc::ptr_eq` 分支零改动——语句叶主库闸门覆盖）；单写者不变量覆盖附加库 auto-commit 路由路径：与显式事务路由写者（002）、CALL 参与写（005）互斥两向锁定，语句事务终结即释放、注册表零残留，附加库读路径不受阻，InsertSelect 归一递归单次获取；单写者守卫测试族覆盖该形态。
- Verification boundary: 受影响回归集——`single_writer_guard_test`（新增 auto-commit 路由形态用例）+ `caller_operation_test`/`caller_operation_tx_test`/`group_tx_session_test`（共享叶与组路径既有面）+ `backup_test`（窗口交互面）+ `database.rs`/`pipeline.rs` 内嵌单测（lib）；`cargo test --test <受影响目标> -- --test-threads=1` + `cargo test --lib -- --test-threads=1`。并发判定沿计划声明的零预算即时判定技术（非时序敏感）。收尾分级在 Iteration 004。
- Diagnostic boundary: `pipeline.rs` DML 臂闸门获取点与终结释放序、`database.rs` 闸门原语消费正确性；失败先分类到「获取/持有/释放/自愈」四段。
- Non-goals: CALL/`write_row` 参与面（005 已交付，只作互斥对象）；`AttachRoute` 公开语义与路由生命周期结构改动（Stop 条件）；行级锁接线（I103）；ISS59 条目文件改写（recorder 职责）；收尾全量（Iteration 004）。

### Iteration 004: 收尾全量回归与状态交接

- Tasks: T12
- Depends on: 000–003、005、006 全部 accepted
- Stable result: 全量分批回归 0 failed（批次表 + 覆盖对账 + 差额归因齐全）；SNAPSHOT 刷新项交接 docs-maintainer。
- Verification boundary: **收尾验证分级 = 全量档**。论证（公共规则 › 验证）：①改动触及跨模块公共面——`.db` 格式头 v2（数据格式）、WAL 帧序列与位点格式（编码与生命周期原语）、打开路径（全模块共享入口）；②到达里程碑门槛（MS62 收尾）。配方沿 `.agents/runbooks/m19-batched-full-regression.md`：`--lib --bins` 单独成批 + `tests/*.rs` 字典序等分批（B = ceil(N/12)，每批 11/12 个）+ 批内 `--test-threads=1` + 批间串行 + 单步管道读计数 + 覆盖对账（missing/extra/duplicate = 0）+ 与前基线的差额归因。
- Diagnostic boundary: 失败批先单用例复核再一次整批复核（首跑失败注记）；无关失败不迁就，按 change 纪律写入 Act Response 停止交用户/Plan。
- Non-goals: benches、交叉构建、macOS。

### 平衡审计

- 000：单一内聚结果（文件族配对完整性），四任务共享验证面（打开路径），工作量适中；不与 001 合并——000 可独立验收（对既有库打开行为的守护），001 依赖其稳定面。
- 001：备份入口 + 验证 + 文档是一个可交付面（I101 依据：备份与验证必须同批）；lib 与 CLI 共享同一窗口机制，不拆。
- 002：复现 + 形态 = 一个「确定结论」结果，工作量小但验收边界自足（守卫落地或合同确立二选一）；不与 001 合并（故障域不同：并发事务合同 vs 文件族完整性）。
- 003：增补轮独立（用户点名遗留项），两任务共享「遗留缺陷闭合」验收形态；ISS44 仅验证、F10 单点代码修改，合并满足工作量下限。
- 005：增补轮独立（已登记 ISS58），单一内聚结果（附加库参与事务路径的单写者不变量闭合：闸门 + 自愈触发点 + 测试族扩展）；不与 003 合并（故障域不同：遗留文案/验证收口 vs 并发互斥）；工作量满足下限（单点机制修改 + 双方向并发测试 + 放弃自愈测试 + 回归面）。
- 006：增补轮独立（已登记 ISS59），单一内聚结果（附加库 auto-commit 路由路径的单写者不变量闭合：闸门获取点 + 互斥/释放/读路径/递归测试族）；不与 005 合并（故障域不同：auto-commit DML 臂 vs CALL `write_row` 参与面，且 005 已 accepted 冻结）；不与 004 合并（并发合同 vs 收尾全量验证）；工作量满足下限（单点获取 + 双向互斥 RED→GREEN + 释放/回归断言 + 回归面）。
- 004：收尾轮先例（MS61 003-final-regression 同构），只承载全量验证与交接。

## Requirements Traceability Matrix

| Requirement | Task | First Test |
|---|---|---|
| R1 残缺 WAL 点名 | T4 | `wal_pair_integrity_test::torn_wal_tail_names_wal_at_open` |
| R2 孤立 WAL 点名 | T1, T2 | `wal_pair_integrity_test::foreign_wal_rejected_at_open` |
| R3 陈旧位点点名 | T3 | `wal_pair_integrity_test::foreign_checkpoint_site_rejected_at_open` |
| R4 v1 兼容面不变 | T1 | 既有 `legacy_compat_test` 全目标（变更前 GREEN 沿用 + 000 批重跑） |
| R5 嵌入式停写备份 | T5 | `backup_test::backup_to_produces_complete_copy_under_concurrent_write` |
| R6 CLI 备份入口 | T6 | `backup_cli_test::backup_locked_source_exits_4` |
| R7 备份验证入口 | T5, T6 | `backup_cli_test::backup_verifies_integrity_and_row_counts` |
| R8 README 修订 | T7 | 人工核对步骤（README 与 `--help`/行为一致性； Iteration 001 验证记录一句话） |
| R9 单写者确定结论 | T8, T9 | `single_writer_guard_test::concurrent_begin_write_observation`（复现）→ 守卫 RED→GREEN |
| R10 行锁处置记录 | T9 | design D8 记录（无行为测试；Review 核对） |
| R11 ISS44 残留验证 | T10 | 既有 `cli_main_profiling_test` 全目标 + `diagnostics_statement_test` legacy 组 + S22 探针 |
| R12 F10 同面 | T11 | `system_table_test::explain_wrapped_write_targets_match_unwrapped_surface` |
| R13 收尾验证与交接 | T12 | M19 批次表 + 对账（Iteration 004 Act Response） |
| R14 ISS58 注记 | — | tasks.md 增补路径注记（本文件顶部；无测试） |
| R15 CALL 参与库写闸门 | T13 | `single_writer_guard_test::call_attached_write_excludes_routed_in_tx_writer`（名以 Act 实际落点为准） |
| R16 auto-commit 路由 DML 附加目标闸门 | T14 | `single_writer_guard_test::auto_commit_routed_dml_excluded_while_participant_gate_held`（名以 Act 实际落点为准） |

Simplified/裁剪：无（未裁剪任何用户点名需求；S8 手工恢复与 S4 取消等场景由 lib 测试 + 计划声明的人工核对步骤覆盖，不设独立 requirement 行）。
