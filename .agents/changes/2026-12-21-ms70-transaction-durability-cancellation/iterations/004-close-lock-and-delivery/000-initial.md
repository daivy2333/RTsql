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

## Plan Review

- Review Result: pending

**Findings**

None（待 Act 完成后 Review）。

**Acceptance Gaps**

None（待 Act 完成后 Review）。

**Evidence**

None（待 Act 完成后 Review）。

**Follow-up Decision**

待 Act 完成后由 Plan Review 判定。

**Next Cycle**

None

**Next Iteration**

None
