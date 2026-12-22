# Iteration 004 / Cycle 000: close 文件锁合同文档对齐与最终树 M19 分批全量（T9/T10）

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T9, T10
- Inherited scope: proposal R6（ISS94 `close` 文件锁合同与文档一致；S9）、R8（验证、兼容与交付；S14）、R1–R5/R7/R9 已落地合同；design D7（`close` 锁合同选择文档对齐）、D9（兼容、模块边界与收尾同步清单）、D3（M19 验证分级）；前序 accepted Iterations 000（T1/T2）、001（T3）、002（T4–T6）、003（T7/T8/ISS113）、005（T11/ISS109）的实现与验证结论。
- Excluded scope: 任何新功能或行为变更（T9/T10 只做文档对齐、既有锁测试回归与验证收尾）；显式 `File::unlock`/closed 状态/`close(self)`（D7 已拒绝，留 MS75 owned shutdown 候选）；项目级产物（milestones、`tasks.md`、`SNAPSHOT.md`、模块条目、M/I/R、Issue、Runbook）与主仓库工作区/`formal/`/Lean worktree；页/WAL/文件/checkpoint 位点格式与恢复协议；隔离/快照/毒化语义；写闸门分派/`DatabaseLocked` 错误面；新依赖/feature/身份证明机制/判定层/专用脚本/`evidence/`；Issue 条目修改（由 Recorder 合入 master 后按用户指令执行）。
- Applicable M:
  - M13（异步执行原则）：async 路径不持 `std::sync::Mutex` 跨 `.await`；闭包内禁止 `.await`（FnOnce 非 async 编译期强制）；BufferPool 闭包内禁止递归调用其他 BufferPool 方法；BTree 写操作通过 `BTree::from_root()` + `spawn_blocking` 隔离。
  - M19（全量测试分批执行约束）：全量回归验证 SHALL 分批执行：测试目标（`--lib`/`--bins` 与各集成测试文件）按确定性顺序分组，每组一次独立的 `cargo test … --test … -- --test-threads=1` 调用，批间顺序执行、同一时刻只有一批在跑；SHALL NOT 用一次无目标过滤的全量调用跑完（无论串行还是默认并行度），SHALL NOT 用默认并行度跑任何全量批次。批大小按机器能力调整（经验值 8–12 个目标/批）；分组顺序固定（如目标名字典序），保证覆盖可核对、不重不漏。单次目标验证（`--test <name>`、单独 `--lib` 等非分批运行）同样使用 `--test-threads=1` 串行执行；SHALL NOT 用默认并行度跑任何测试调用（含单元测试与定向运行）。新增测试 SHALL 保持「单用例自带独立 TempDir 现场」形态，不依赖并行度，也不得引入对执行顺序、并发度或批次边界的假设。验证记录中的全量结论 SHALL 注明分批执行方式并保留各批的 passed/failed 计数；全量 Gate 等价于「全部批次各自 0 failed」，缺一批不得声明全量通过。
  - M20（范围外缺陷的承载闭环约束）：实施或探索中发现的、当前 change 范围外的实质缺陷，SHALL 走完整承载闭环——登记 Issue（`experience-recorder`）→ 建 change（`plan`）→ 实施修复（`act`）→ 收尾（`docs-maintainer`）；SHALL NOT 只做等级分类（严重度、优先级）后搁置。等级分类只决定承载顺序与排期，不构成处置结论；缺陷不因等级低而免于承载。承载落点按缺陷所在层确定：落在存储/索引层的由存储域后续 change 承载，落在 DDL 目录面的由 DDL 目录面的后续 change 承载；与哪一里程碑相邻排期由 `milestone-planner` 统一裁定。发现方只报告与移交，不在当前 change 内扩范围修复；当前 change 的验收面只覆盖本 change 范围内的行为。适用边界：本条为人工/常规流程的基线；autopilot goal 驱动自动调度下同一批实施产出的实质缺陷改由当前 change 追加 Iteration 就地承载，见 M23。
  - M22（模块向统一诊断报告信息的接口约定）：统一门面：诊断经单一门面模块（`rtsql::diagnostics`）收发；各模块不得新增 `eprintln!`/`println!` 直写出口。数据模型：`Record` / `StageSample` / `StageStat` / `TraceSample` / `Summary` / `WaitTotals`，分事件记录与性能统计两类；`Severity`（Info / Warn / Error）与 `Category`（Compute / Lock / Queue / Io / Schedule）。采集接线：语句阶段树走 task-local 阶段栈（`with_statement_stages` / `open_stage` / `close_stage` / `record_stage`），等待走等待槽（`WaitSlot` / `FlushWait` / `record_wait` / `record_page_read`，文件页读经 `PageReadTimer` 的 Drop 记账）；会话槽 `Diagnostics` 独占配置下发与摘要环形保留，`StatementScope` 在语句结束时按成功 / 失败 / 取消三种结局收口；渲染单点 `render(summary, detail)`。职责边界：模块产生自身事件与统计（模块自己持有阶段语义）；门面独占配置（详细程度 / 观察类别 / 采集内容三项独立配置）、跨异步上下文关联与输出限量；诊断只观察，不改变 SQL 结果、错误文本与 SQLSTATE。「用户可见 stderr 告警」的有无变化属行为变化，SHALL 由承载 change 的 proposal 与 design 明示，不得借诊断名义静默吸收。错误继续走既有错误面；本 Cycle 不改诊断面、不新增直写出口。
  - M23（自动调度中途缺陷的就地承载约束）：适用边界与 M20 互补：人工/常规流程的缺陷承载按 M20 闭环，默认直接执行与最小成本进入路径按公共规则 › 默认工作模式；本条只覆盖 `autopilot` 接收 goal 指令推进 change 规划与实施期间中途发现的实质缺陷（Act/Plan 记录的 Issue 候选；实质缺陷界定沿用公共规则 › 实质问题，与 M20 同一口径）。goal 注入的授权（公共规则 › 路由）覆盖「登记 Issue」的用户指令环节：此类缺陷由 `experience-recorder` 直接登记，不等用户单独指令。登记后不为该缺陷另建 change、不推回路线重排；由 `plan` 在当前 change 的 Iteration Map 追加一轮新 Iteration 承载修复——发现后追加，不预建；`autopilot` 按正常状态路由推进该 Iteration 至 Review accepted，随后进入正常收尾。缺陷超出该承载方式（需新需求裁定、修改已批准 Acceptance 或扩大 goal 范围）时，子代理停止并回报用户决定，不自动扩权。
  - M24（领域判断分叉的专家决策路径）：遇到需要领域判断的分叉（语义选择、契约形式、模型结构、验证策略、对齐方式、工具取舍等）时不上问用户，改为按 `plan` 技能的 `references/expert-consultation.md` 咨询对应只读专家，采用专家建议作为决策依据；调用方（规划、实施、评审角色）负责核实建议、作出决定，并把所选方案、理由与被替代方案记录进其既有产物（design、Task Definition、Review Findings 或 Act Response）。专家映射沿用该引用文件的默认表与项目覆盖规则，模块级形式化验证用 `lean` 专家。专家只返回建议，不修改项目文件、不推进流程；专家未返回有效结果时按对应技能正文自行判断，并在产物中标注未咨询及原因。仍然停下回报用户的只有四类：扩大 goal 范围、不可逆操作或数据迁移、修改已批准 Acceptance、触及跨模块公共面且确需用户拍板。本条把公共规则 › 行为约束「多种解释会改变结果时请求用户决定」在领域判断类场景中具体化为转交专家，而不是上问用户。

**Objective**

T9 将 `Database::close()` 的文件锁合同与中英文 README、RustDoc、锁回归测试对齐为选定合同（design D7）：advisory 文件锁由打开的存储句柄（`Arc<File>`）持有，随最后一个 `Database` 句柄（含克隆）释放或进程退出而释放；`close()` 执行 flush/checkpoint 与 WAL shutdown（按既有错误合同返回），不单独释放文件锁。T10 在 T9、README 文档同步与全部前置 Iteration（000–003、005）完成、最终树冻结后，持仓库级排他锁 `<git-common-dir>/full-test.lock` 按 M19 对执行时实际全部测试目标完成分批全量（各批退出 0 / 0 failed、覆盖对账 missing/extra/duplicate 全 0），并产出收尾同步清单（模块条目边界变化、MS70 milestone 状态建议、README 同步项、Issue 关闭指针）交 docs-maintainer / Recorder 执行。

**Investigation Facts**

- Starting point: 本 worktree `/home/daivy/projects/RTsql-changes/2026-12-21-ms70-transaction-durability-cancellation`，分支 `changes/2026-12-21-ms70-transaction-durability-cancellation`，HEAD `63930b5`（Iteration 003 accepted 提交，含 Iteration 003 的 Plan Review 与 Iteration 004 展开产物），`ls tests/*.rs | wc -l` 实测 **206**，工作区干净。前序已 accepted：Iteration 000（T1/T2）、Iteration 001（T3）、Iteration 002（T4/T5/T6）、Iteration 003（T7/T8，ISS113 三类确定性复现与修复）、Iteration 005（T11/ISS109）；T10 最终树必须包含上述全部实现。
- Current-State Evidence（HEAD `63930b5` 实读源码/README/测试；revision 仅用于定位现场和判断适用性）：
  - **`close` 锁合同现状**：`README.md:383` 写 `- Database::close() — flush, checkpoint, and release the file lock.`；`README.zh-CN.md:383` 写 `- Database::close()：刷写、执行 checkpoint 并释放文件锁。`。`src/database.rs:2092` `pub async fn close(&self) -> Result<()>` 只调用 `checkpoint_under_session_gate()` 与 `wal.shutdown()`（两者均 Err 时组合 `CloseFailed`），无任何解锁动作；其 RustDoc（`src/database.rs:2063-2091`）描述 checkpoint/shutdown/只读 no-op 语义，未说明文件锁归属。
  - **锁实现**：`src/storage/file_storage.rs:263-266` 在 `open_with_lock` 对打开的 `File` 取 advisory 独占锁，注释明确「held for the fd's lifetime and released on drop/process exit」；只读打开在 `:366-368` 取共享锁；`Database` 为 `#[derive(Clone)]`（`src/database.rs:334-335`），克隆共享同一 `FileStorage`/`Arc<File>`，因此锁随最后一个 `Database` 句柄 drop 或进程退出释放。design D7 已裁定采用**文档对齐**（不实现显式 unlock）：`close(&self)` 若显式解锁会让仍可写的克隆在无锁状态下继续写，另一进程可同时打开同一文件造成数据损坏；显式 unlock 需新增 closed 状态、全入口拒绝/排空并发读、owned shutdown 与引用计数，超出 MS70 最小范围（留 MS75）。
  - **既有锁测试**：`tests/database_file_lock_test.rs` 现有 8 个用例（同进程二次 `Database::open` 拒绝、drop 后重开成功、`FileStorage` 二次打开拒绝、锁错误消息含 `database is locked` 与路径、坏文件锁优先于格式校验、读写/只读重试耗尽仍拒、close→reopen 300 轮无假锁）；均使用独立 `TempDir` 与 `ZERO_WAIT = Some(Duration::from_millis(0))` 显式短预算；尚未覆盖克隆句柄场景（持有克隆时第二打开者仍 `DatabaseLocked`、全部句柄 drop 后可重开、close 后持克隆锁仍持有）。
  - **既有注释**：`tests/full_table_dml_test.rs:166`（「flock 随 FileStorage drop 释放（close() 仅 checkpoint）」）与 `tests/recovery_tail_persistence_test.rs:139`（「close() 只做 checkpoint；flock 随 Database drop 才释放」）已符合选定合同，T9 仅核对/必要时保持，不改语义。
  - **README 其余 MS70 用户可见合同**：`README.md`/`README.zh-CN.md` 当前未记录 MS70 引入的显式 `checkpoint`/`close` 遇未决组 `PendingTransactionGroups` 错误、`CommitOutcome::CommittedLocalPending` 的提交结果/错误呈现、`WALBuffer::shutdown` 返回 `Result` 与 WAL 粘性失败 fail-stop 写拒绝、`Transaction` 句柄不可伪造/公开面变化；design D9 要求 T9/T10 同步 README。T10 在取全量锁前对照 D9 清单核对/补齐中英文 README（只改文档，不改行为/错误文案/测试断言）。
  - **M19 全量配方与锁**：`.agents/runbooks/m19-batched-full-regression.md`；仓库级锁 `<git-common-dir>/full-test.lock`，本 worktree 实测 `git rev-parse --git-common-dir` = `/home/daivy/projects/RTsql/.git`；取锁命令 `exec 9>"$(git rev-parse --git-common-dir)/full-test.lock"; flock 9`（阻塞等待至锁释放或用户取消；记录直接获得/等待后获得；从第一批前持有到末批结束，成功/失败/取消/中断释放；锁不写入工作区/版本库/Evidence；锁文件存在不代表被持有）。等分批次规则：N = 执行时 `ls tests/*.rs | sort` 条数，文件批数 `B=ceil(N/12)`，前 `B×12−N` 批各 11 个目标、其余各 12 个；`--lib --bins` 单独成第 `B+1` 批。当前 N=206 ⇒ B=18（前 10 批各 11、后 8 批各 12）+ 1 批 `--lib --bins` = **19 批**；若 T9/文档同步新增测试文件则按执行时实际 N 重算并记录覆盖对账。
  - **沿用验证结论**：Iteration 003 Review accepted（HEAD `63930b5`）：`cargo check --all-targets` 退出 0（`src/` 零告警，仅既有测试告警）；B00 lib 666/0/1 + bins 0/0/0、B01 12 目标 91/0/0、B02 9 目标 117/0/0、B03 补充 10 目标 131/0/0；生产 `nm` 无 `transaction::commit_window`/暂停点符号；两个既有时间敏感用例经基线 `b96aa85` 与当前树各 10 次对比均 10/0（归属 ISS106 / MS72，本 change 不修）；Iteration 000/001/002/005 的 accepted 结论与恢复/隔离/组协议合同沿用。

**Implementation Guidance**

1. **顺序与冻结**：先完成 T9（文档 + 锁回归测试 + 受影响目标验证），再完成 T10 的 README 文档核对/补齐（若有），把全部改动提交并使工作区干净后进入 T10 全量取锁与执行；全量一旦开始不得再修改任何仓库文件（代码/测试/文档），否则全量作废重跑。T10 不新增产品代码。
2. **T9 范围**：只改 `README.md`、`README.zh-CN.md`、`src/database.rs` 的 `close` RustDoc、`tests/database_file_lock_test.rs`（新增克隆锁回归用例）；`tests/full_table_dml_test.rs:166`/`tests/recovery_tail_persistence_test.rs:139` 仅在表述与选定合同不一致时做注释级同步。不改变 `Database::close` 实现行为、签名与错误面；新用例沿用独立 `TempDir` 与 `ZERO_WAIT` 短预算形态，不依赖墙钟轮询；文档变更无先行测试，新增锁回归用例在现实现上预期直接 GREEN（现有 `Arc<File>` 语义即目标合同；若新用例失败，说明实现与 D7 合同不符，停止回报 Plan，不改产品行为）。
3. **T10 文档同步（取锁前）**：对照 design D9 的 README 清单（`close` 锁合同、显式 `checkpoint`/`close` 未决组 `PendingTransactionGroups`、`CommitOutcome::CommittedLocalPending` 的提交结果/错误呈现、`WALBuffer::shutdown` 返回 `Result` 与 WAL 粘性失败 fail-stop 写拒绝、`Transaction` 不可伪造/公开面变化）逐项核对中英文 README 与实现，仅补文档，不改行为/错误文案/测试断言；完成后提交并确认 `git status --short` 为空。
4. **T10 全量执行**：按 M19 Runbook 与 `tasks.md` Iteration 004 的取锁策略执行；每批一次独立 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test … -- --test-threads=1 < /dev/null` 调用（`--lib --bins` 批同型），批间严格串行；逐批记录退出码与 `^test result: ` 摘要行计数；覆盖对账以执行时实际 `ls tests/*.rs | sort` 为基准（missing/extra/duplicate 全 0）；某批失败按 Runbook 先单独复核该用例再整批复核一次并注明首跑失败，不得跳过批次或用复核替代失败批次；若暴露范围外产品缺陷，按 M20/M23 报告并停止，不扩范围修补。
5. **收尾清单（T10 产出，写入 Act Response）**：(a) 模块条目边界变化（design D9：MOD01/MOD02/MOD05/MOD06/MOD07/MOD08）；(b) MS70 milestone Status 建议（含各 Iteration 完成证据与最终全量计数）；(c) README 同步项（T9 锁合同 + T10 核对的 MS70 合同项）；(d) Issue 关闭/处置指针（ISS88、ISS89、ISS90、ISS92、ISS93、ISS94、ISS102、ISS113、ISS109），说明关闭由 Recorder 在合入 master 后按用户指令执行。本分支不修改项目级产物与 Issue 条目。

**Task Definitions**

### T9: `close` 文件锁合同与中英文 README、RustDoc、锁回归测试一致（ISS94）

- Requirement/Scenario: R6（S9）；design D7；ISS94。
- Depends on: None（本 Iteration 首个任务；T10 依赖 T9）。
- Targets:
  - `README.md`（Library API `Database::close()` 条目，约 :383）
  - `README.zh-CN.md`（同位置 :383）
  - `src/database.rs::close` RustDoc（约 :2063-2092）
  - `tests/database_file_lock_test.rs`（新增克隆锁回归用例）
  - 可选注释同步：`tests/full_table_dml_test.rs:166`、`tests/recovery_tail_persistence_test.rs:139`（仅当表述与选定合同不一致）
- Current behavior: 中英文 README 均写 `Database::close()` "release the file lock / 释放文件锁"；`close(&self)` 实际只执行 checkpoint（`checkpoint_under_session_gate`）与 `WALBuffer::shutdown`（两者均 Err 时返回 `CloseFailed`），不解锁；advisory 锁由 `FileStorage` 打开的 `File` fd 持有，`Database` 克隆共享同一 `FileStorage`，锁随最后一个 `Database` 句柄 drop 或进程退出释放。RustDoc 未说明该锁语义；`database_file_lock_test` 无克隆句柄场景。
- Required behavior:
  - 中英文 README 的 `Database::close()` 条目改为与实现一致的合同：`close()` 执行 flush/checkpoint 与 WAL shutdown（按既有错误合同返回未决组/刷盘失败），文件锁由打开的存储句柄持有，随最后一个 `Database` 句柄（含克隆）释放或进程退出而释放；需要释放锁须丢弃全部克隆/句柄或退出进程。两语言表述一致、与既有 `DatabaseLocked` 文案/语义不冲突。
  - `src/database.rs::close` RustDoc 写明同一锁语义（`&self` 不显式解锁；克隆共享存储句柄；锁随最后一个句柄 drop/进程退出释放）及需要释放锁的操作边界。
  - `tests/database_file_lock_test.rs` 新增确定性回归（沿用既有 `TempDir`、`ZERO_WAIT` 短预算与 `expect_locked`/`assert_locked` 形态）：(a) 打开库并 `close()` 后仍持有克隆句柄时，第二打开者（`ZERO_WAIT`）得 `DatabaseLocked`；(b) 全部句柄（原句柄与克隆）drop 后重开成功；(c) close 后持克隆仍可读写（佐证 `close()` 不置 closed 状态，可选但优先覆盖）。断言指向可观察的打开结果与错误族，不依赖墙钟等待。
- Preserve: `Database::close(&self)` 签名与行为（checkpoint + WAL shutdown + `CloseFailed` 组合、未决组错误、只读/内存 no-op 结构语义）；`DatabaseLocked` 文案、`sqlstate: None`、锁等待预算/重试可见性窗口；`Database` 克隆共享存储语义；`FileStorage` 锁由 fd 持有；既有 8 个锁测试与其它测试断言不弱化；M13/M19/M22。
- Forbidden: 显式 `File::unlock`/closed 状态/`close(self)` 签名变更或任何产品行为改动；新增公开 API/配置/依赖；修改 `FileStorage` 锁实现；新增墙钟 sleep 判据；修改项目级 docs/milestones/modules/M/I/R/SNAPSHOT/Issue/Runbook、`formal/`、主仓库工作区；身份证明机制/判定层/脚本/`evidence/`。
- Test: TDD 说明——文档变更无先行测试；新增锁回归测试在当前实现上预期 GREEN（现行为即 D7 合同；若失败停止回报 Plan，不改产品行为）。命令（`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`、`-- --test-threads=1 < /dev/null`、逐目标独立串行）：`cargo test --test database_file_lock_test -- --test-threads=1 < /dev/null`（退出 0、0 failed，记录 passed 计数，含新增用例）；受影响目标（tasks.md Iteration 004 Verification boundary，逐目标独立）：`readonly_session_test`、`session_lifecycle_test`、`cli_test`、`cli_session_test`、`backup_test`、`backup_cli_test`、`checkpoint_command_test`、`checkpoint_skip_test`；`cargo check --all-targets` 退出 0 无新增告警。失败含义：文档与实现/测试合同不一致、锁回归未达预期、既有锁语义回归或新增告警。
- Additional verification: `git diff --name-only` 核对仅 T9 文档/测试/注释文件（+ 必要 Cycle 产物）；中英文 README 条目逐句对照一致；`ls tests/*.rs | wc -l` 实测（新增测试用例不新增文件时保持 N=206；若新增文件按 M19 重算并记录）。

### T10: 最终树仓库级锁下 M19 分批全量与收尾同步清单

- Requirement/Scenario: R8（S14）、R6 交付闭合；design D9、D7；Iterations 000–003、005 accepted 结论；ISS88/89/90/92/93/94/102/109/113 收尾指针。
- Depends on: T9（文档/测试改动完成）；Iteration 000、001、002、003、005 全部 accepted 且实现已入树；T10 开始前确认工作区干净、无待提交改动。
- Targets:
  - 最终冻结树（T9 与 README 文档同步完成后不再修改任何代码/测试/文档）
  - `README.md`、`README.zh-CN.md`（仅 T10 文档核对/补齐 MS70 用户可见合同条目，须在取全量锁前完成）
  - 本 Cycle 文件 `iterations/004-close-lock-and-delivery/000-initial.md` 的 Act Response（批次表、覆盖对账、取锁记录、同步清单）
  - 不修改项目级产物（模块条目、milestones、tasks、SNAPSHOT、M/I/R、Issue、Runbook）
- Current behavior: README 仅含旧的 close 锁表述且缺 MS70 其它用户可见合同条目；最终树尚未在仓库级排他锁下完成 M19 分批全量；无收尾同步清单。
- Required behavior:
  - 在取全量锁前完成中英文 README 与实现一致性核对/补齐（对照 design D9：`close` 锁合同、显式 `checkpoint`/`close` 遇未决组 `PendingTransactionGroups`、`CommitOutcome::CommittedLocalPending` 的提交结果/错误呈现、`WALBuffer::shutdown` 返回 `Result` 与 WAL 粘性失败 fail-stop 写拒绝、`Transaction` 句柄不可伪造/公开面变化），只改文档、不改行为/错误文案/测试断言；完成后提交并确认工作区干净，冻结最终树。
  - 全量验证：最终树冻结后执行 `exec 9>"$(git rev-parse --git-common-dir)/full-test.lock"; flock 9` 获取仓库级排他锁（阻塞等待至锁释放或用户取消；在 Act Response 记录「全量验证：直接获得锁 / 等待后获得锁；结果……」；从第一批前持有至末批结束，成功/失败/取消/中断释放；无法加锁或用户取消按停止条件停止，不启动第二个全量）；锁持有期间按 M19 对执行时实际 `ls tests/*.rs | sort` 的全部测试目标分批：`--lib --bins` 单独一批 + 文件批按等分规则 `B=ceil(N/12)`（前 `B×12−N` 批各 11 个、其余各 12 个）；当前 N=206 ⇒ 18 文件批（前 10 批各 11、后 8 批各 12）+ 1 批 `--lib --bins` = 19 批，若 T9/文档同步改变测试文件数按实际重算；每批一次独立 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test … -- --test-threads=1 < /dev/null` 调用，批间严格串行、同一时刻只有一批在跑；不得用无目标过滤的全量调用、不得默认并行度、不得跳过批次。
  - 判定与记录：每批退出码 0 且 `^test result: ` 摘要行 failed 0；记录逐批退出码与 passed/failed/ignored 计数；覆盖对账以执行时实际 `ls tests/*.rs | sort` 为基准给出 missing/extra/duplicate 全 0；目标数与 `test result:` 行数分别写明（N 个文件目标各一条 + lib + bin）；某批失败按 M19 Runbook 先单独复核该用例再整批复核一次并注明首跑失败，复核通过按通过处理，不跳过批次；若暴露范围外产品缺陷，按 M20/M23 报告并停止，不扩范围修补；全量开始后任何仓库改动作废重跑。
  - 收尾同步清单（写入 Act Response，交 docs-maintainer / Recorder）：(a) 模块条目边界变化清单（design D9：MOD01/MOD02/MOD05/MOD06/MOD07/MOD08 各自变化点）；(b) MS70 milestone Status 建议（含各 Iteration 完成证据摘要与最终全量计数）；(c) README 同步项清单（T9 锁合同 + T10 核对的 MS70 合同条目）；(d) Issue 关闭/处置指针（ISS88、ISS89、ISS90、ISS92、ISS93、ISS94、ISS102、ISS113、ISS109 对应 Iteration/验证证据），说明关闭由 Recorder 在合入 master 后按用户指令执行；本分支不改 Issue 条目。
- Preserve: 前序 accepted Iterations 的全部行为/错误/恢复/隔离/写闸门/公开 API 合同与测试断言；T9 文档/测试改动；`tests/*.rs` 既有断言；M19/M13/M22；页/WAL/文件/格式/恢复协议不变。
- Forbidden: 在全量开始后修改任何仓库文件（代码/测试/文档）；跳过批次、并行批次、无过滤全量调用或默认并行度；用「复核通过」替代失败批次结论；扩范围修复范围外缺陷；修改项目级产物（milestones、tasks、SNAPSHOT、模块条目、M/I/R、Issue、Runbook）、`formal/`/Lean worktree、主仓库工作区；新增依赖/feature/身份证明机制/判定层/专用脚本/`evidence/`；改变产品行为或公开 API（T9/T10 仅文档与锁回归测试）。
- Test: T10 全量档：按上述 19 批（执行时按实际 N 重算）逐批执行并记录退出码与 `^test result: ` 计数；全量通过条件 = 全部批次退出 0 且 failed 0 + 覆盖对账 missing/extra/duplicate 全 0 + 锁持有记录；`cargo check --all-targets` 若 T10 改动文档/测试后需复核（文档无编译影响时沿用 T9 结论并注明来源）。失败含义：任一目标失败（按 Runbook 复核一次后仍失败）、覆盖缺口/重复、锁未获取或全量期间树被修改。
- Additional verification: 全量开始前 `git status --short` 为空与 `git rev-parse HEAD` 记录；全量期间不修改树；全量结束后核对 `git status --short` 仍为空；中英文 README 条目逐项与 design D9 清单对照。

**Invariants**

- T9/T10 只改文档/注释/既有锁测试文件（T10 仅 README 文档同步），不改产品行为、公开 API、错误文案、SQLSTATE、WAL/页/文件/格式/恢复协议、隔离/快照/毒化语义、写闸门分派/`DatabaseLocked` 错误面。
- 全量验证严格遵守 M19 与 Runbook：最终树冻结后取仓库级排他锁、单批独立调用 `--test-threads=1 < /dev/null`、批间严格串行、覆盖对账全 0、每批 0 failed；全量开始后不改代码/测试/文档；失败按 Runbook 复核一次并记录，不跳过批次、不以复核替代失败结论。
- 项目级产物与 Issue 条目不在本分支修改；收尾清单只给建议；`formal/`/Lean/主仓库工作区不触碰；无身份证明机制/判定层/脚本/`evidence/`/新依赖。

**Acceptance**

- A1（R6；S9；ISS94）：中英文 README、`Database::close` RustDoc 与实现一致（锁由打开的存储句柄持有，随最后一个 `Database` 句柄/进程退出释放；`close()` 执行 flush/checkpoint/WAL shutdown 而不单独解锁）；`database_file_lock_test` 新增克隆锁回归（持克隆时第二打开者 `DatabaseLocked`、全部 drop 后可重开、close 后持克隆锁仍持有）通过；T9 受影响目标（9 目标）逐目标独立 `--test-threads=1` 退出 0 / 0 failed；无行为/公开 API/错误文案变化。
- A2（R8；S14）：最终树（含 Iterations 000–003、005 与 T9/T10 文档同步）在仓库级排他锁 `<git-common-dir>/full-test.lock` 持有下完成 M19 分批全量：执行时实际 `tests/*.rs` 全部目标分批（N=206 ⇒ 19 批；若变化按 `B=ceil(N/12)` 重算），逐批退出 0 且 0 failed，覆盖对账 missing/extra/duplicate 全 0，记录取锁方式与逐批计数；无过滤全量/默认并行度/跳批；全量期间树未修改；README 中英文与实现（close 锁、checkpoint/close 未决组错误、提交结果/失败语义、WAL fail-stop）一致；收尾同步清单齐备（模块条目、MS70 状态建议、README、Issue 指针），未改项目级产物/Issue 条目。

**Verification**

- T9 受影响回归（默认档，不取仓库级全量锁；M19 逐目标独立、`--test-threads=1 < /dev/null`、批间严格串行）：`database_file_lock_test`、`readonly_session_test`、`session_lifecycle_test`、`cli_test`、`cli_session_test`、`backup_test`、`backup_cli_test`、`checkpoint_command_test`、`checkpoint_skip_test`；每目标退出 0 / 0 failed 并记录计数；`cargo check --all-targets` 退出 0 无新增告警。
- T10 收尾全量档（仓库级排他锁）：最终树冻结后 `exec 9>"$(git rev-parse --git-common-dir)/full-test.lock"; flock 9`；按执行时实际 `ls tests/*.rs | sort` 分批（`B=ceil(N/12)`、前 `B×12−N` 批 11、其余 12、`--lib --bins` 单独批；当前 N=206 ⇒ 19 批）；每批一次独立 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test … -- --test-threads=1 < /dev/null`，批间严格串行；逐批退出码 0 且 `^test result: ` failed 0；覆盖对账 missing/extra/duplicate 全 0；记录取锁方式与逐批计数；失败按 Runbook 单用例复核一次 + 整批复核一次并记录；范围外缺陷按 M20/M23 报告不扩范围。
- Persisted Evidence：省略（none；批次表、计数、覆盖对账与同步清单写入 Act Response）。

**Gate 2 Readiness**

PASS（无 BLOCKED，无 SKIPPED）。审批来源：派发 goal 注入声明本次 goal 指令构成用户批准检查点的批准；本 Cycle 为 Iteration 003 accepted 后按既有 Iteration Map 展开的 Iteration 004（T9/T10 已在 `tasks.md`/design 规划）；范围与 proposal R6/R8、design D7/D9 一致，未扩大 goal 范围；D7 已选定文档对齐（不新增实现行为），T10 为既有 M19 全量验证与文档/清单收尾，无新的需 M24 咨询领域分叉。Step 7 自检：无 TBD/TODO；无未批准需求裁剪；tasks/design/当前 Cycle 一致；Current-State Evidence 来自 HEAD 源码与 README/测试实读及前序 accepted Review；T9/T10 含 Targets/Current/Required/Preserve/Forbidden/Test/Additional verification；调用者、影响范围、测试入口、全量锁与批次边界已定位；Iteration Plan 覆盖 T9/T10 且平衡审计已记录；Plan Context 自包含，Act 无需回读前序 Cycle/全局 M；无调整类两案待选；非实质未知项留在 Risks and Notes；验证直接观察目标状态/输出/错误结果，无身份证明机制/判定层/脚本/evidence。

**Requirements Traceability Matrix**

| Requirement | Task | Test |
|---|---|---|
| R6（ISS94 `close` 文件锁合同与文档一致） | T9 | `database_file_lock_test`（含克隆锁回归）+ T9 受影响 9 目标（`--test-threads=1 < /dev/null` 逐目标独立）；README/RustDoc 与实现核对 |
| R8（兼容/最终树 M19 全量/交付清单） | T9, T10（T10 依赖 T9 与全部前序 Iteration） | T9 受影响目标；T10 仓库级锁下 M19 分批全量（当前 N=206 ⇒ 19 批；覆盖对账全 0；逐批 0 failed）；README/同步清单核对；无格式/恢复/隔离/公开 API/依赖越界、无身份证明机制/判定层/脚本/`evidence/` |

**Risks and Notes**

- 全量可能命中既有时间敏感用例（`transaction::row_lock::tests::test_row_lock_concurrent_same_row`、`tests/statement_cancellation_test.rs::timeout_in_explicit_tx_is_not_a_rollback`，属 ISS106 / MS72 范围）：按 M19 Runbook 先单独复核该用例再整批复核一次并注明首跑失败；不得跳过批次或以复核替代失败批次；不得为此改测试或产品代码（范围外）。若复核仍失败，按停止条件停止并报告，不开始第二轮全量。
- 全量期间树必须冻结：任何代码/测试/文档改动都会使已跑批次失效；T9 与 README 同步必须在取锁前完成并提交，`git status --short` 为空后才取锁。
- 锁等待：`flock 9` 阻塞等待至锁释放或用户取消；无法加锁或用户取消按停止条件报告，不启动第二个全量；锁文件存在不代表被持有；锁不写入仓库/Evidence。
- N 与批次基数：当前 `ls tests/*.rs | wc -l` = 206 ⇒ `B=ceil(206/12)=18`（前 10 批各 11、后 8 批各 12）+ 1 批 `--lib --bins` = 19 批；若 T9 新增测试文件，按执行时实际 N 重算并记录覆盖对账；不预建/不删减批次。
- 全量中若暴露范围外实质缺陷：按 M20/M23 报告（goal 授权下由 Recorder 登记、Plan 裁定承载），不在 T10 扩范围修补；本 Cycle 不修改 Issue 条目，关闭指针只在清单中给出。
- 非实质未知项（留给 Act）：README 具体措辞与排版、新增克隆锁回归用例的命名/组织、T10 清单的呈现格式；不得引入新行为/新依赖/身份证明机制，不得改变错误文案或测试断言。

## Act Response

- Status: blocked

### 实际改动

完成 T9（ISS94 `close` 文件锁合同文档对齐与克隆锁回归测试）与 T10 前置的 README 中英文 MS70 合同同步；最终树已冻结并在仓库级锁下开始 M19 分批全量，B00–B05 通过，B06 因 `diagnostics_wait_test::commit_wait_classes_present` 失败（本 change 引入的诊断等待记账回归）按停止条件停止；B06 剩余 7 目标与 B07–B18 未运行，A2 未满足。

- 提交 `82780b2`（T9，4 文件）：
  - `README.md` / `README.zh-CN.md`：`Database::close()` 条目改为选定合同（flush/checkpoint/WAL shutdown；未决组与失败错误合同；不释放 advisory 文件锁；锁由打开存储句柄持有、被每个克隆共享，仅在最后一个 `Database` 句柄（含克隆）被丢弃或进程退出时释放；需要释放锁须丢弃全部克隆与句柄或退出进程），中英文逐句一致。
  - `src/database.rs` `Database::close` RustDoc：新增 File-lock contract（MS70 T9 / ISS94，design D7）段落，写明 `&self` 不显式解锁、克隆共享存储句柄、锁随最后一个句柄 drop 或进程退出释放及需要释放锁的操作边界；未改实现、签名或错误面。
  - `tests/database_file_lock_test.rs`：新增 `test_clone_keeps_lock_after_close_until_last_handle_drops`（close 后仍持克隆时 `ZERO_WAIT` 第二打开者得 `DatabaseLocked`；drop 原句柄后持克隆仍被拒；全部 drop 后可重开）与 `test_clone_remains_usable_after_close`（close 后克隆仍可读写，全部 drop 后重开可见两行）；沿用独立 `TempDir` + `ZERO_WAIT` 短预算，无墙钟等待；既有 8 用例保留，文件合计 10 用例。
  - `tests/full_table_dml_test.rs:166`、`tests/recovery_tail_persistence_test.rs:139` 注释经核对已符合选定合同，未改。
- 提交 `b92e4b2`（T10 前置 README 同步，2 文件）：在 `README.md` / `README.zh-CN.md` 的 Library API 下新增「Transaction and durability contracts / 事务与持久化合同」小节，对照 design D9 补齐：`Transaction` 句柄不可伪造/私有构造/`TransactionState` 与 `state()` 移除/`id()` 与 `snapshot()`/Drop 回收触发；`CommitOutcome`（`Committed`、`CommittedLocalPending { unresolved_tx_ids }` 及 SQL/CLI 固定错误前缀与退出码 `3`）与提交失败分类（已知失败本地清理、`commit outcome unknown`、`commit persisted but local finalization failed`）；显式 checkpoint/close 未决组 `PendingTransactionGroups` 与 `backup_to` 拒绝、自动 checkpoint 顺延、`CloseFailed`；`WALBuffer::shutdown` 返回 `Result` 与 WAL 粘性失败 fail-stop 写拒绝及 checkpoint/close/backup 拒绝截断。只改文档，未改行为/错误文案/测试断言。
- 本 Cycle 文件（Act Response）为全量开始后唯一改动；全量期间未修改任何代码/测试/文档。
- 未改项目级产物（modules/milestones/tasks/SNAPSHOT/M/I/R/Issue/Runbook）、`formal/`/Lean/主仓库工作区；未新增依赖/feature/`println!`/`eprintln!`/脚本/身份证明机制/判定层/`evidence/`；`ls tests/*.rs | wc -l` 保持 **206**。

### 与计划的偏差

- T9 与 T10 前置按计划与既有依据完成；无行为/公开 API/错误文案变化；未新增测试文件，N=206，批次分配维持 19 批（B00 `--lib --bins` + B01–B18 文件批，前 10 批各 11、后 8 批各 12）。
- T10 全量在 B06 第 4 个目标 `diagnostics_wait_test` 失败后停止：首跑退出 101；按 M19 Runbook 单独复核失败用例退出 101，整批复核一次仍退出 101；同一验证点连续失败 3 次，按停止条件不再启动第 4 次或后续批次，未在冻结后修补。全量覆盖对账未闭合，A2 未满足。
- 原因定位（只读排查，未改代码）：`diagnostics_wait_test::commit_wait_classes_present` 断言 `commit` 阶段 `Category::Queue > 0`，实测 `Queue=0ns`；该测试与 `src/diagnostics.rs` 相对 master 零改动（`git diff master...HEAD -- tests/diagnostics_wait_test.rs src/diagnostics.rs` 为空）。MS70 Iteration 002（提交 `85bb14e`）在 `commit_terminal_owned` 中以 `tokio::spawn` 启动终局任务（`src/transaction/manager.rs:480-482`），`PreparedCommit::wait` 的 Queue 计时在该子任务内调用 `wait_timing_start()`（`src/wal/buffer.rs:578-589`）；`STATEMENT_STAGES` 为 tokio task-local（`src/diagnostics.rs:666,920`），不传播到 `tokio::spawn` 新任务，`wait_timing_start()` 返回 `None`，导致 `Category::Queue` 不记录（恒 0ns）。B06 首跑/复核日志中 Lock/Io/Schedule 均正常记录（`WaitTotals { by_category: [Compute=157µs, Lock=1.78µs, Queue=0ns, Io=1.97ms, Schedule=22.7µs], pages: 0 }`），与上述定位一致。属本 change 引入的确定性诊断等待记账回归；修复需改产品代码（把语句阶段绑定带入终局任务或等价归属），超出 T9/T10 文档与测试范围且违反冻结后不改代码红线，交回 Plan（M23 路线由 Recorder 登记 Issue 候选并由 Plan 裁定承载）。

### 自检

- Gate 3 任务级 Review：T9 与 T10 README 同步均符合 requirement（R6/S9/design D7；D9 合同清单）、Targets/Required behavior/Preserve/Forbidden；diff 仅涉及计划内文件（README 两语言、`src/database.rs` close RustDoc、`tests/database_file_lock_test.rs`、本 Cycle 文件）；无行为/公开 API/错误文案改动；无新增告警、无身份证明机制或判定层、无新增直出打印/依赖；M13/M19/M22 遵守。
- T9 新用例在现实现上直接 GREEN（现行为即 D7 合同，未改锁语义）；未发现实现与 D7 不一致。
- 全量 B06 失败为 Critical 阻塞项，未隐藏、未以复核通过替代；冻结后未改代码/测试/文档；当前工作区干净。

### 验证

环境：Linux x86_64；所有 cargo 调用均 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`，测试均 `-- --test-threads=1 < /dev/null`，逐目标独立、批间严格串行；未使用默认并行度、未使用无目标过滤全量调用。

- T9 受影响 9 目标（逐目标独立串行，均退出 0）：`database_file_lock_test` **10 passed/0 failed/0 ignored**；`readonly_session_test` **20/0/0**；`session_lifecycle_test` **7/0/0**；`cli_test` **162/0/2**；`cli_session_test` **47/0/0**；`backup_test` **7/0/0**；`backup_cli_test` **6/0/0**；`checkpoint_command_test` **6/0/0**；`checkpoint_skip_test` **6/0/0**；合计 **271 passed / 0 failed / 2 ignored**（2 ignored 为 `cli_test` 既有长期 `#[ignore]` 用例）。
- `cargo check --all-targets` 退出 **0**：仅既有告警（`.cargo/config` 弃用提示、未修改的 `tests/caller_operation_test.rs` 的 `Write`/`Child` 未使用导入、未修改的 `tests/wal_pair_integrity_test.rs::open_ok` dead_code）；`src/` 零告警、无新增告警。
- T10 最终树冻结与取锁：提交 `b92e4b2` 后 `git status --short` 为空，`git rev-parse HEAD` = `b92e4b28d399c6367dfa1937f907218cadcb4e44`；实际 `ls tests/*.rs | wc -l` = **206** ⇒ `N=206`、`B=ceil(206/12)=18`、`FIRST11=10`（B01–B10 各 11 目标、B11–B18 各 12 目标）+ B00 `--lib --bins` = 19 批。
- 全量验证：直接获得锁（`exec 9>"$(git rev-parse --git-common-dir)/full-test.lock"; flock 9`，路径 `/home/daivy/projects/RTsql/.git/full-test.lock`；`flock -n` 首次成功）；从 B00 前持有至 B06 失败停止退出时自动释放；停止后复核锁空闲、`git status --short` 为空；结果：B00–B05 通过，B06 失败，未完成全量。
- 批次表（每批一次独立调用 `cargo test <args> -- --test-threads=1 < /dev/null`；`test result:` 摘要行以 `^test result: ` 读取）：

| 批 | 目标 | 退出码 | passed/failed/ignored | 摘要行 |
|---|---|---:|---|---:|
| B00 | `--lib --bins` | 0 | lib 666/0/1 + bins 0/0/0 | 2 |
| B01 | `add_column_constraint_test`, `aggregate_extension_test`, `aggregate_output_shape_test`, `aggregate_test`, `alter_constraint_evolution_test`, `alter_table_test`, `attach_session_test`, `auto_increment_test`, `backup_cli_test`, `backup_test`, `btree_merge_test` | 0 | 146/0/0 | 11 |
| B02 | `btree_scale_test`, `btree_split_test`, `btree_test`, `busy_timeout_test`, `cache_perf_test`, `caller_operation_test`, `caller_operation_tx_test`, `catalog_bounded_read_test`, `catalog_durability_test`, `chain_join_test`, `check_command_test` | 0 | 97/0/0 | 11 |
| B03 | `checkpoint_command_test`, `checkpoint_redo_reduction_test`, `checkpoint_skip_test`, `checkpoint_test`, `cli_main_profiling_test`, `cli_session_test`, `cli_test`, `commit_cancellation_test`, `commit_failure_test`, `composite_index_lifecycle_test`, `composite_index_runtime_test` | 0 | 265/0/2 | 11 |
| B04 | `concurrent_test`, `connection_limit_test`, `constraint_enforcement_test`, `cross_db_dml_test`, `cross_db_query_test`, `crypto_off_build_test`, `ctas_test`, `cte_test`, `data_page_bounded_read_test`, `database_file_lock_test`, `datetime_function_test` | 0 | 149/0/0 | 11 |
| B05 | `datetime_type_test`, `ddl_catalog_transactional_test`, `ddl_crash_recovery_test`, `ddl_layout_publication_test`, `ddl_rewrite_consistency_test`, `decimal_blob_test`, `default_concurrency_test`, `default_declaration_test`, `default_isolation_test`, `default_precheck_test`, `derived_scan_alias_test` | 0 | 130/0/0 | 11 |
| B06 | `diagnostics_comparison_test`, `diagnostics_facade_test`, `diagnostics_statement_test`, `diagnostics_wait_test`, `dml_tombstone_abandon_window_test`, `dml_tx_id_test`, `drop_persistence_test`, `drop_table_free_test`, `e2e_test`, `encryption_test`, `executor_test` | **101** | 首跑已执行 4 目标：8/0/0 + 10/0/0 + 14/0/0 + `diagnostics_wait_test` 5 passed / 1 failed / 0 ignored（37/1/0）；后续 7 目标未执行 | 4 |
| B07–B18 | 未执行（B06 停止） | — | — | — |

- B06 失败原文与复核：`tests/diagnostics_wait_test.rs:93` 断言失败 `the commit stage waits for the flush to release it: WaitTotals { by_category: [157.005µs, 1.778µs, 0ns, 1.966291ms, 22.673µs], pages: 0 }`（首跑为 `[156.556µs, 1.736µs, 0ns, 1.734979ms, 17.695µs]`），失败用例 `commit_wait_classes_present`。单用例复核命令 `cargo test --test diagnostics_wait_test commit_wait_classes_present -- --exact --test-threads=1 < /dev/null` 退出 **101**（`0 passed; 1 failed; 0 ignored; 5 filtered out`）；整批复核同一 B06 命令退出 **101**（同 4 条摘要：8/0/0 + 10/0/0 + 14/0/0 + 5/1/0）。
- 合计（已执行部分，不含未跑批）：B00–B05 共 57 条 `test result:` 行、**1453 passed / 0 failed / 3 ignored**；B06 首跑 37 passed / 1 failed（4 条摘要行）。**全量未通过**：未达「19 批逐批退出 0 且 failed 0」。
- 覆盖对账：执行时基准 `ls tests/*.rs | sort` = 206 文件；已触及文件目标 59/206（B01–B05 55 个 + B06 前 4 个），均在基准集合内且无重复；其余 147 个文件目标未运行（B06 余 7 + B07–B18 140）；因 B06 中止，完整 missing/extra/duplicate 对账**未完成、未闭合**，不能声明全量覆盖通过。
- Persisted Evidence：None（本 Cycle 未设 required，未创建 `evidence/`；批次表、失败原文与定位已写入本 Act Response）。

### 收尾同步清单（T10 产出草案，待 A2 全量门通过后交 docs-maintainer / Recorder；当前未生效）

- 模块条目边界变化（design D9）：`MOD01-database.md`（提交/回滚/回收终局与写闸门释放绑定、WAL 粘性失败 fail-stop、checkpoint/close 未决组错误合同、`close` 文件锁语义由打开存储句柄持有随全部句柄 drop 释放、事务句柄 owner 校验与 Drop 回收触发、组提交等待结果与主库未决组保留）；`MOD02-pipeline.md`（auto-commit 隐式事务提交终局/取消一致性与写闸门所有权、SQL/CLI 对 `CommittedLocalPending` 的显式结果、WAL fail-stop 写语句拒绝）；`MOD05-storage.md`（BufferPool 取消安全写盘状态恢复、`evict_one` 不跨 await 持 `clock_hand`、写失败/取消统一恢复、文件锁契约说明）；`MOD06-transaction.md`（`Transaction` 私有构造/不可伪造/Drop 回收、`TransactionState` 清理、提交点与终局状态机、取消与恢复一致性、组提交等待结果/主库决议保护、恢复仍按 WAL committed 回填、ISS109 回滚索引确定性还原）；`MOD07-wal.md`（checked 等待统一与结果传播、`write_batch` 失败分类/批回滚/粘性失败、`shutdown` Result、checkpoint/heartbeat 门控与 `session_gate` 覆盖、未决组跳过结果）；`MOD08-diagnostics.md`（无新增直写出口/诊断字段；既有等待/阶段采集保持——注意本次全量发现的 Queue 等待归属回归需由修复 Iteration 恢复后再同步）。
- MS70 milestone Status 建议：当前**不建议**置完成/accepted（Exit criteria 要求受影响回归按 M19 通过且 close 锁合同与 README 一致；诊断等待回归使 A2 未闭合）；待修复回归并在新最终树重跑仓库级锁下 M19 全量 19 批全部 0 failed 后，再建议置 completed/accepted 并附各 Iteration accepted 与最终全量计数。
- README 同步项：已落地提交 `82780b2`（close 锁合同，中英文）与 `b92e4b2`（事务与持久化合同：句柄/提交结果与失败语义/checkpoint-close 未决组/WAL shutdown Result 与 fail-stop，中英文）。
- Issue 关闭指针（合入 master 后由 Recorder 按用户指令执行；本分支未改 Issue 条目）：ISS88（Iteration 002 T6，提交 `85bb14e`/`49bcc8e`，Review accepted）；ISS89（Iteration 001 T3，提交 `40500a1`，Review accepted）；ISS90（Iteration 000 T1，提交 `68d4662`，Review accepted）；ISS92（Iteration 002 T4，提交 `85bb14e`，Review accepted）；ISS93（Iteration 000 T2，提交 `68d4662`，Review accepted）；ISS94（Iteration 004 T9，提交 `82780b2`，本 Cycle 9 目标与文档验证通过；须待 A2 全量门闭合后再关闭）；ISS102（Iteration 002 T5，提交 `85bb14e`，Review accepted）；ISS113（Iteration 003 T7/T8，提交 `63930b5`，Review accepted）；ISS109（Iteration 005 T11，提交 `4d57bf9`，Review accepted，B02 12 目标 154/0/0）。

### Experience Candidates

- Issue 候选（M23；本 change 引入的实质缺陷）：`diagnostics_wait_test::commit_wait_classes_present` 在最终树确定性失败——MS70 Iteration 002 T5/T6（提交 `85bb14e`）将提交终局移入 `commit_terminal_owned` 的 `tokio::spawn` 子任务，`PreparedCommit::wait` 在子任务内记录的 `Category::Queue` 依赖 tokio task-local `STATEMENT_STAGES`，该绑定不传播到子任务导致 `wait_timing_start()` 返回 `None`、Queue 恒 0ns；`tests/diagnostics_wait_test.rs` 与 `src/diagnostics.rs` 相对 master 未改。证据：本 Act Response 验证节（B06 首跑/单用例/整批复核三次退出 101，`WaitTotals.by_category` Queue 0ns，Lock/Io/Schedule 正常；`git log -S 'let (result_tx, result_rx)'` = `85bb14e`）。建议 Recorder 登记 Issue，Plan 裁定修复承载（需改产品代码，超出 T9/T10 范围）。
- Runbook 候选：None（M19 Runbook 已覆盖本次执行；无新增可复用操作）。

### 阻塞交接

- 位置：T10 仓库级锁下 M19 分批全量验证阶段，B06 批第 4 目标 `diagnostics_wait_test::commit_wait_classes_present`，Gate 4；同一验证点连续失败 3 次（B06 首跑、单用例复核、整批复核均退出 101），命中停止条件「同一验证点连续失败 3 次」，未开始第 4 次同类尝试。
- Plan 预期 vs 实际：A2 要求最终树（HEAD `b92e4b2`）在仓库级排他锁下按执行时实际 N=206 完成 19 批，逐批退出 0 且 `^test result: ` failed 0，覆盖对账 missing/extra/duplicate 全 0。实际：取锁直接获得；B00–B05 全部通过（1453 passed / 0 failed / 3 ignored）；B06 首跑退出 101 并停在 `diagnostics_wait_test`（已执行 37 passed / 1 failed，后续 7 目标未执行）；单用例复核退出 101；整批复核退出 101 且同点失败；B07–B18 与覆盖对账未执行/未闭合；全量未通过，A2 未满足。
- 影响：T9（A1）完成并验证通过；T10 未完成、Iteration 004 不能标记完成；最终树未在失败后修改（全量前后 `git status --short` 均为空，HEAD 保持 `b92e4b2`），锁已释放；收尾同步清单仅为草案，未能交 docs-maintainer/Recorder。
- 已完成 / 部分完成 / 未开始：T9 完成（文档/RustDoc/克隆锁回归 + 9 目标 271/0/2 + `cargo check` 0）；T10 前置 README 同步提交 `b92e4b2` 完成；T10 全量 B00–B05 完成、B06 部分（4/11 目标执行，1 失败）、B07–B18 未开始；收尾同步清单已梳理但依赖 A2 闭合。
- 修改文件与工作区：`82780b2`（`README.md`、`README.zh-CN.md`、`src/database.rs`、`tests/database_file_lock_test.rs`）；`b92e4b2`（`README.md`、`README.zh-CN.md`）；本次阻塞提交仅本 Cycle 文件 Act Response；无 `evidence/`、无其他未提交改动。
- 已通过 Gate：Gate 3 任务级 Review 自检通过（T9 与 T10 文档同步）；Gate 4 T9 通过；T10/Iteration 004 因 B06 与 A2 阻塞。
- 阻塞原因与恢复条件：`diagnostics_wait_test::commit_wait_classes_present` 的诊断等待记账回归为确定性失败（详见偏差与 Experience Candidates），根因在 MS70 Iteration 002 T5/T6 的子任务提交终局路径；需 Plan 按 M23 裁定承载（Recorder 登记 Issue 候选 + 修复诊断等待归属，保持 M22 诊断观察语义、不改 SQL 结果/错误/格式），修复落地并合入当前分支后，在新最终树冻结并重新取仓库级锁完整重跑 M19 全量（19 批，按执行时实际 N 重算，不得沿用本次部分结果）；若由用户/Plan 明确豁免该回归并接受当前证据，亦须按流程记录决定，但该失败为本 change 引入的回归，默认不应豁免。

## Plan Review

- Review Result: replan-required

**Findings**

- F1（T9 独立核对通过，非阻塞；判定保留）：`git show --stat 82780b2` 仅 4 文件（`README.md`、`README.zh-CN.md`、`src/database.rs`、`tests/database_file_lock_test.rs`，+100/−2），`b92e4b2` 仅 2 个 README（+14），`9a9341b` 仅本 Cycle 文件 Act Response（+77）；与 Act 声明一致，无计划外改动。
  - **close 锁合同三处一致**：`README.md:383` 与 `README.zh-CN.md:383` 均写明 `close()` 刷写缓冲池、执行 checkpoint（未决组返回错误）、关闭 WAL（失败返回错误；两侧失败合并报告）、**不**释放 advisory 文件锁；锁由打开的存储句柄持有、被每个 `Database` 克隆共享、仅在最后一个 `Database` 句柄（含克隆）被丢弃或进程退出时释放，释放锁须丢弃全部克隆/句柄或退出进程；中英文逐句一致。对照实现 `src/database.rs:2100-2115`（仅 `checkpoint_under_session_gate` + `wal.shutdown`，Err 组合 `CloseFailed`，无解锁动作）、`src/storage/file_storage.rs:263-266`（`try_lock` 独占锁 held for fd's lifetime）与 `Database` `Clone` 共享存储，合同与实现一致。`src/database.rs:2093-2098` RustDoc 明确 `&self` 不显式解锁、克隆共享句柄与释放边界，与 README 不矛盾。
  - **锁回归**：`tests/database_file_lock_test.rs` 由 8 个用例增至 10 个（+`test_clone_keeps_lock_after_close_until_last_handle_drops`、`test_clone_remains_usable_after_close`），沿用独立 `TempDir` + `ZERO_WAIT`（无墙钟 sleep/轮询），断言可观察 `DatabaseLocked`/重开成功/clone 读写可见；既有 8 用例与断言未改；`tests/full_table_dml_test.rs:166`、`tests/recovery_tail_persistence_test.rs:139` 既有注释与选定合同一致，未改。
  - **独立复跑**（`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`，逐目标独立、`-- --test-threads=1 < /dev/null`、批间串行；全部退出码 0）：`database_file_lock_test` 10/0/0、`readonly_session_test` 20/0/0、`session_lifecycle_test` 7/0/0、`cli_test` 162/0/2、`cli_session_test` 47/0/0、`backup_test` 7/0/0、`backup_cli_test` 6/0/0、`checkpoint_command_test` 6/0/0、`checkpoint_skip_test` 6/0/0 ⇒ 合计 **271 passed / 0 failed / 2 ignored**，与 Act 一致；`cargo check --all-targets` 退出 0，仅既有告警（`.cargo/config` 弃用、未修改的 `caller_operation_test.rs` 未用导入、未修改的 `wal_pair_integrity_test.rs::open_ok` dead_code），无新增告警。
  - **README 同步（b92e4b2）**：核对 `Transaction` 私有构造（`src/transaction/manager.rs:47`）、公开 `TransactionState`/`state()` 已移除、`Database::commit -> Result<CommitOutcome>` 与 `TransactionSession::commit`、`PendingTransactionGroups`（`src/storage/error.rs:226` `checkpoint refused: pending transaction groups remain: {group_ids:?}`）、`CloseFailed`（`:229`）、`CommittedLocalPending` 前缀 `commit committed; local convergence pending: {:?}` 且无 SQLSTATE/CLI 退出码 3（`src/cli/mod.rs:89,1317-1327`）、`WALBuffer::shutdown -> Result` 与粘性 fail-stop 写拒绝，均与实现/错误文案一致；提交仅改 README，未改行为/断言。`ls tests/*.rs | wc -l`=206，无 `evidence/`，工作区干净（HEAD `9a9341b`）。
- F2（阻塞 — T10 A2 未满足；本 change 自引入的诊断等待归属回归，非既有问题）：Act 阻塞交接与独立核对一致。
  - **基线复现**：本 Review 在 HEAD `9a9341b` 实跑 `cargo test --test diagnostics_wait_test -- --test-threads=1 < /dev/null` 退出 **101**：`test result: FAILED. 5 passed; 1 failed; 0 ignored`，失败 `tests/diagnostics_wait_test.rs::commit_wait_classes_present` 于 `:93:5`，输出 `WaitTotals { by_category: [221.45µs, 2.261µs, 0ns, 1.735392ms, 25.438µs], pages: 0 }`（Compute/Lock/Queue/Io/Schedule；Queue=0ns，其余等待为正），与 Act 记录（首跑/单用例复核/整批复核均退出 101）一致。
  - **归因核对**：`85bb14e` 将单文件提交终局移入 `TransactionManager::commit_terminal_owned`（`src/transaction/manager.rs:400-505`）的 `tokio::spawn` 子任务（`:481`）；`PreparedCommit::wait`（`src/wal/buffer.rs:573-596`）在子任务内取 `wait_timing_start()`（`src/diagnostics.rs:920-922`）并调 `record_wait(Category::Queue, ...)`（`:926-933`），而 `STATEMENT_STAGES` 为 tokio task-local（`src/diagnostics.rs:663-666`，`with_statement_stages` 于 `:853-858` 建立），不传播到 `tokio::spawn` 新任务，故 `wait_timing_start()` 得 `None`、Queue 不记录；Lock 在 spawn 前调用方任务记录（`manager.rs:438-445`、`wal/buffer.rs:220-227`），Io/Schedule 由刷盘任务经捕获 `WaitSlot::record_flush` 回写（`wal/buffer.rs:541-549`、`diagnostics.rs:824-832`），故正常。`git diff 8b587c4...HEAD --stat -- tests/diagnostics_wait_test.rs src/diagnostics.rs` 为空；`git log --oneline -S 'let (result_tx, result_rx)' -- src/transaction/manager.rs` = `85bb14e` → 本 change 引入，非既有。
  - **敏感性核对**：临时将 `commit_terminal_owned` 的 spawn+oneshot 替换为调用方任务内同步 `prepared.wait(&wal).await` + `finish_commit_terminal(...)` + 释放 `session_guard`（不改测试/断言）→ `cargo test --test diagnostics_wait_test commit_wait_classes_present -- --exact --test-threads=1 < /dev/null` 退出 **0**（1 passed / 0 failed / 5 filtered out）；随后精确还原，`git diff --exit-code -- src/transaction/manager.rs` 退出 0 且 `git status --short` 为空。因果确认：spawn 跨任务丢失 `STATEMENT_STAGES` 是唯一失败原因，确定性非偶发。
  - **B00–B05 计数与锁**：算术核对 Act 批次表 B00–B05 = 666+146+97+265+149+130 = **1453 passed / 0 failed / 3 ignored**（ignored = lib 1 + `cli_test` 2），N=206、`B=ceil(206/12)=18`、`FIRST11=10`（前 10 批 11、后 8 批 12）+ `--lib --bins` = 19 批；按 `ls tests/*.rs | sort` 复算的 B01–B06 目标列表与 Act 表逐项一致。本 Review 独立复跑：B00 `--lib --bins` 退出 0（lib 666/0/1 + bins 0/0/0）；B01 整批 11 目标退出 0（11 条摘要、合计 146/0/0）；T9 9 目标中 B01/B03/B04 的 `backup_test`/`backup_cli_test`/`cli_test`/`cli_session_test`/`checkpoint_command_test`/`checkpoint_skip_test`/`database_file_lock_test` 计数与批次归属一致；另抽验 `caller_operation_test` 15/0/0、`cross_db_dml_test` 19/0/0、`default_isolation_test` 14/0/0、`decimal_blob_test` 8/0/0（均退出 0，分属 B02/B04/B05）。B02–B05 未整批复跑（仅抽验），但与 B00/B01 全量及 T9 交叉目标无矛盾，Act 计数可信；B06 首跑后 7 目标与 B07–B18 未运行，覆盖对账仅触及 59/206 文件目标、147 个未运行，missing/extra/duplicate 未闭合 → **A2 未满足**，修复前 B00–B05 结果不得用于 T10 通过。
  - **锁描述与规则**：`.agents/runbooks/m19-batched-full-regression.md` 未声明仓库级锁命令（grep `full-test.lock`/`flock` 无命中）；`AGENTS.md:145` 规定锁位于 `<git-common-dir>/full-test.lock`、使用 OS 排他锁、进程退出自动释放、锁文件存在不代表被持有，未声明时用平台原生排他锁。Act 的 `exec 9>"$(git rev-parse --git-common-dir)/full-test.lock"; flock 9`、`flock -n` 首次成功（直接获得）、B00 前持有至 B06 失败停止退出自动释放、停止后复核空闲，与规则一致；本次实测 `git-common-dir`=`/home/daivy/projects/RTsql/.git`、`full-test.lock` 存在但 `flock -n` 可取得（未被持有）。无矛盾；历史持有区间按 Act 记录采信，全量未完成不构成通过。
- F3（判定与 M23 承载 — 阻塞项处置）：T9 合格并保留；T10 因本 change 自引入的确定性回归阻塞，**不判 accepted**；该缺陷修复需改产品代码（`src/diagnostics.rs`/`src/transaction/{manager,group}.rs`/`src/wal/buffer.rs`）与新增测试，而 Iteration 004 Task Definition/Forbidden 明确 T9/T10 只改文档/注释/既有锁测试、T10 不新增产品代码，且需要新的 Current-State Evidence、design D11、Task Definition 与 Gate 2，故不属当前 Cycle 有限修复。按 iteration-planning 归类 **`replan-required`（需返工）**，并按 M23 在当前 change 追加 **Iteration 006 / T12**（不另建 change、不推回路线重排）：修复诊断等待归属回归（M22 门面捕获/恢复语句阶段作用域覆盖 `commit_terminal_owned` 与同根因 `group.rs` 决议后 spawn、Queue 起点在提交点入队时捕获）、新增确定性回归（修复前 RED、修复后 GREEN，既有断言不改）、修复后最终树冻结并持 `<git-common-dir>/full-test.lock` 重跑 M19 分批全量（当前 N=206 ⇒ 19 批；不得沿用修复前 B00–B05）与收尾同步清单。**T10 的完成以 Iteration 006 的最终全量结果为准**；不创建 Iteration 004 同目录 replan Cycle（T9 已交付保留，后继执行产物为按 M23 追加的 Iteration 006 ready Cycle，同 Iteration 000/005 先例）。不改写本 Cycle Plan Context 与 Act Response，不改项目级产物/Issue 条目（本次回归 Issue 由 Recorder 按 M23 登记，关闭由 Recorder 在最终全量通过后按用户指令执行）。
- F4（M24 专家咨询结论，非阻塞）：为诊断归属形态/跨任务作用域传递/是否改 `record_wait` 容错/确定性回归设计，按 M24 咨询两位只读专家并核对报告：`backend`（dispatch `ctx_e7d2337a2091` / task `task_78ff0283f101`）与 `testing`（dispatch `ctx_5fd039a9dedb` / task `task_85a1d5dd001f`），均 `--agent omp`、只读源码/测试、未运行 cargo/构建、未改项目文件或 worktree；临时 spec/报告交付前删除，worker 已 release。采纳结论写入 design D11 与 Iteration 006 Plan Context：**方案 A**——诊断门面新增 crate 可见的不透明语句作用域捕获/恢复 helper（`STATEMENT_STAGES`/`StageStack` 保持私有，M22 门面独占跨异步关联），在 `commit_terminal_owned` 与同根因 `commit_group` 的 spawn 前由调用方任务捕获并在子任务 future 以 `STATEMENT_STAGES.scope(arc, …)` 恢复；**不改** `record_wait`/`wait_timing_start`/`current_wait_slot` 的 `try_with` 容错策略，不弱化/删改既有断言；**Queue 计时起点**按 testing 专家意见前移到调用方任务提交点捕获（如 `PreparedCommit` 携带 `Option<Instant>`）避免 spawn 后起点导致 `elapsed≈0` 的偶发 0ns。被替代方案 B（`PreparedCommit::wait` 直写捕获 `WaitSlot`）只修 Queue、遗漏子任务内页读/失败清理与 group spawn（`slot=None`）；C（子任务回传时长由调用方记录）遇父 future 丢弃/组无回传通道；D（退回调用方同步等待）破坏 T5/T6/ISS102 取消安全；改容错兜底/输出/panic 掩盖缺陷——均拒绝并记入 design D11。testing 专家建议在现有 `tests/diagnostics_wait_test.rs` 新增 `stats_config()` 相邻用例 `commit_queue_wait_attributed_to_issuing_statement`（断言 `Wal` `commit` 阶段 `Queue>0`、仅该阶段有 Queue、随后查询无 `commit` 阶段且 `wait_total()==0`、行可见且摘要数 2），既有 6 用例断言不改，N=206/19 批不变；组路径不以 `Queue>0` 作 RED/GREEN 判据（修复前 prepare/decision 等待已使 Queue>0，无法区分成员等待），组修复由同一 helper 代码路径 + 既有组协议/取消回归 + Review 核对覆盖。过滤分类写入 design D11：`alter_table.rs` 4 处 detached spawn 与 `data_scan.rs` 预取 spawn 为既有观察项、不在本次范围；`file_storage.rs` `PageReadTimer`/buffer_pool 写盘/WAL flush loop/`spawn_blocking`/测试 spawn 不适用。
- F5（非阻塞 Minor/说明）：`tests/diagnostics_wait_test.rs:8-9` 文件头“按已批准 Iteration Plan 以默认并行度执行”与 M19 `--test-threads=1` 规则不一致，属相对基点未改的既有陈旧注释（既有 open ISS104 范围），不阻塞、本次迭代不改（T12 执行仍按 M19 串行）；T9/T10 提交与 Act 声明无其它偏差，无身份证明机制/判定层/专用脚本/`evidence/`/新依赖/新增直写出口。

**Acceptance Gaps**

- A2（R8 / S14，T10）：最终树仓库级排他锁下 M19 分批全量未完成——B00–B05 通过（1453 passed / 0 failed / 3 ignored，部分结果）、B06 首跑/复核 3 次均退出 101（`diagnostics_wait_test::commit_wait_classes_present`，Queue=0ns，B06 仅执行 4/11 目标）、B07–B18 未运行、覆盖对账未闭合（59/206 文件目标触及、147 未运行，missing/extra/duplicate 未完成），且修复后最终树尚未产生。关闭条件：Iteration 006 / T12 修复与确定性回归落地并提交后冻结最终树，在仓库级排他锁下完成全部 19 批（或按实际 N 重算）逐批退出 0 / 0 failed、覆盖对账全 0，并产出以最终全量通过的树为准的收尾同步清单；T10 的完成以该全量结果为准，不得沿用修复前 B00–B05 结果。
- A1（R6 / S9，T9）：已满足，无 Acceptance Gap；T9 交付、9 目标 271/0/2 与 `cargo check --all-targets` 0 独立核对通过并保留。

**Evidence**

- 现场：worktree `/home/daivy/projects/RTsql-changes/2026-12-21-ms70-transaction-durability-cancellation`，分支 `changes/2026-12-21-ms70-transaction-durability-cancellation`，HEAD `9a9341b`，change 基点 `8b587c4`；本 Review 写入前/后 `git status --short` 干净（临时敏感性改动已精确还原，`git diff --exit-code -- src/transaction/manager.rs` 0）；`ls tests/*.rs | wc -l` = 206；`git rev-parse --git-common-dir` = `/home/daivy/projects/RTsql/.git`。
- 提交与源码：`git show --stat 82780b2`（4 文件，+100/−2）、`b92e4b2`（2 文件，+14）、`9a9341b`（本 Cycle 文件 +77）；`git diff 8b587c4...HEAD --stat -- tests/diagnostics_wait_test.rs src/diagnostics.rs` 为空；`git log --oneline -S 'let (result_tx, result_rx)' -- src/transaction/manager.rs` = `85bb14e`；源码/RustDoc/README 核对点见 F1–F2（`README.md:383,387-390`、`README.zh-CN.md:383,387-390`、`src/database.rs:2093-2115`、`src/storage/file_storage.rs:263-266`、`tests/database_file_lock_test.rs`、`src/diagnostics.rs:663-666,853-858,920-933,975-987`、`src/wal/buffer.rs:213-284,541-549,573-596`、`src/transaction/manager.rs:400-505,438-445`、`src/transaction/group.rs:213-291,404-414`、`tests/diagnostics_wait_test.rs:66-130`）。
- 独立运行（本 Review 实跑；cargo 均 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`、测试 `--test-threads=1 < /dev/null`、逐目标/整批串行）：`cargo check --all-targets` 退出 0（既有 3 类告警）；T9 9 目标全部退出 0 合计 271/0/2（逐目标计数见 F1）；B00 `--lib --bins` 退出 0（666/0/1 + bins 0/0/0）；B01 整批 11 目标退出 0（11 条摘要、146/0/0）；抽验 `aggregate_test` 21/0/0、`caller_operation_test` 15/0/0、`cross_db_dml_test` 19/0/0、`default_isolation_test` 14/0/0、`decimal_blob_test` 8/0/0（均退出 0）；`diagnostics_wait_test` 基线退出 101（5/1/0，Queue=0ns）；敏感性同步等待后 `commit_wait_classes_present --exact` 退出 0（1/0/0）；锁定/锁空闲检查见 F2；覆盖对账与批次表复算见 F2。
- 专家咨询：`backend` dispatch `ctx_e7d2337a2091` / task `task_78ff0283f101`；`testing` dispatch `ctx_5fd039a9dedb` / task `task_85a1d5dd001f`；报告 `/tmp/ms70-expert-backend-report.md`、`/tmp/ms70-expert-testing-report.md` 已核对；临时 spec/报告交付前删除，worker 已 release；采纳/替代方案见 design D11。
- 计划产物随本次 Review 更新：`tasks.md`（新增 T12、Iteration 006 与 T10 口径/依赖前沿/平衡审计）、`design.md`（新增 D11、实现顺序第 5/6/7 项）、`proposal.md`（新增 R10、S16、可观察输出变化与 Gate 1 记录）、新建 `iterations/006-diagnostics-wait-attribution/000-initial.md`（Plan Context ready）；未改项目级产物/Issue/Runbook/`formal/`，未创建 `evidence/`（本 Cycle Persisted Evidence: None）。

**Follow-up Decision**

判 **`replan-required`**（非 accepted、非当前 Cycle 有限修复、非「既有问题」结案）：T9 交付与 A1 独立核对通过并保留；T10 因本 change（`85bb14e`）引入的诊断等待归属回归在 B06 确定性失败、A2 未满足，且回归修复需要产品代码、确定性回归、新 Current-State Evidence/design D11/Task Definition 与 Gate 2，超出 Iteration 004 的 Forbidden 与当前执行依据。按 M23 在当前 change 追加 Iteration 006 / T12 就地承载，不另建 change、不推回路线重排；其新最终树全量结果作为 T10 完成的依据（不得沿用修复前 B00–B05）。按同 Iteration 000/005 先例不创建 Iteration 004 同目录 replan Cycle；本 Cycle Plan Context 与 Act Response 不改写，T9/README 已冻结提交不改写，项目级产物与 Issue 条目不改；无扩大 goal 范围/不可逆/修改已批准 Acceptance/跨模块公共面需用户拍板事项（M24 专家咨询结论已采纳并记录）。

**Iteration Plan Update**

- Iteration 004：T9、T10 不变；T9 已交付并验收保留；T10 在 B06 阻塞，**T10 的完成以按 M23 追加的 Iteration 006 / T12 最终树全量结果为准**（不得沿用修复前 B00–B05 结果）。
- 追加 Iteration 006 `diagnostics-wait-attribution`（`tasks.md`）：Tasks T12（提交终局跨任务诊断等待归属回归修复、确定性回归与最终树 M19 全量/收尾清单）；Depends on Iteration 002/003 的实现与 Iteration 004 T9/README 同步（已落地）并包含 Iteration 005 accepted 实现；Stable result/Verification boundary/Diagnostic boundary/Non-goals 见 `tasks.md` 与 `iterations/006-diagnostics-wait-attribution/000-initial.md`（ready）。
- design.md 新增 D11（根因、M23 承载、M24 专家结论/替代方案、修复方向与同根因分类、确定性回归、前提/风险/验证/收尾清单）；proposal.md 新增 R10/S16 及 Gate 1 记录；平衡审计与依赖前沿已同步。

**Next Cycle**

`.agents/changes/2026-12-21-ms70-transaction-durability-cancellation/iterations/006-diagnostics-wait-attribution/000-initial.md`（按 M23 追加的 Iteration 006 / Cycle 000，Gate 2 PASS 后置 ready；本 change 不创建 Iteration 004 同目录 replan Cycle——T9 已交付保留，后继执行产物即此 Cycle）

**Next Iteration**

None（Iteration 004 未 accepted；承载回归修复与最终全量的新 Iteration 006 已按 M23 追加并由 Next Cycle 指向）
