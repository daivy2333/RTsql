# Iteration 006 / Cycle 000: 提交终局跨任务诊断等待归属回归修复与最终树 M19 全量（T12）

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T12
- Inherited scope: proposal R10（提交终局跨任务诊断等待归属回归修复，M23 追加）与 R8（兼容、受影响回归与最终树 M19 全量/交付）；Iteration 004 T9/README 同步（`82780b2`/`b92e4b2`）与已 accepted 的 Iteration 000–003、005 实现保留；design D11（M23 承载、M24 backend/testing 专家结论、修复方向与被替代方案、同根因分类、回归测试设计与收尾清单）、D7/D9/D10；M22/M13 约束。
- Excluded scope: 改变 SQL 结果/错误文本/SQLSTATE、隔离/恢复协议/写闸门/ISS113/提交终局取消安全与状态机；改 WAL/页/文件/位点格式或公开 API/诊断公开模型/默认配置；修改 `record_wait`/`wait_timing_start`/`current_wait_slot` 的 `try_with` 静默容错为兜底/掩盖/输出/panic；删改或弱化既有诊断/取消/组/事务断言；扩展 `alter_table` 四处分派 spawn 与 `data_scan` 预取 spawn 等既有同模式观察点；重做 Iteration 004 T9 文档/锁回归或改写已交接 Cycle；新增依赖/feature/身份证明机制/判定层/专用脚本/`evidence/`/`println!`/`eprintln!`；项目级产物（milestones、tasks、SNAPSHOT、模块条目、M/I/R、Issue、Runbook）、README、`formal/`/Lean worktree、主仓库工作区。
- Applicable M:
  - M13（异步执行原则）：async 路径不持 `std::sync::Mutex` 跨 `.await`；闭包内禁止 `.await`（FnOnce 非 async 编译期强制）；BufferPool 闭包内禁止递归调用其他 BufferPool 方法；BTree 写操作通过 `BTree::from_root()` + `spawn_blocking` 隔离。
  - M19（全量测试分批执行约束）：全量回归验证 SHALL 分批执行：测试目标（`--lib`/`--bins` 与各集成测试文件）按确定性顺序分组，每组一次独立的 `cargo test … --test … -- --test-threads=1` 调用，批间顺序执行、同一时刻只有一批在跑；SHALL NOT 用一次无目标过滤的全量调用跑完（无论串行还是默认并行度），SHALL NOT 用默认并行度跑任何全量批次。批大小按机器能力调整（经验值 8–12 个目标/批）；分组顺序固定（如目标名字典序），保证覆盖可核对、不重不漏。单次目标验证（`--test <name>`、单独 `--lib` 等非分批运行）同样使用 `--test-threads=1` 串行执行；SHALL NOT 用默认并行度跑任何测试调用（含单元测试与定向运行）。新增测试 SHALL 保持「单用例自带独立 TempDir 现场」形态，不依赖并行度，也不得引入对执行顺序、并发度或批次边界的假设。验证记录中的全量结论 SHALL 注明分批执行方式并保留各批的 passed/failed 计数；全量 Gate 等价于「全部批次各自 0 failed」，缺一批不得声明全量通过。
  - M20（范围外缺陷的承载闭环约束）：实施或探索中发现的、当前 change 范围外的实质缺陷，SHALL 走完整承载闭环——登记 Issue（`experience-recorder`）→ 建 change（`plan`）→ 实施修复（`act`）→ 收尾（`docs-maintainer`）；SHALL NOT 只做等级分类（严重度、优先级）后搁置。等级分类只决定承载顺序与排期，不构成处置结论；缺陷不因等级低而免于承载。承载落点按缺陷所在层确定：落在存储/索引层的由存储域后续 change 承载，落在 DDL 目录面的由 DDL 目录面的后续 change 承载；与哪一里程碑相邻排期由 `milestone-planner` 统一裁定。发现方只报告与移交，不在当前 change 内扩范围修复；当前 change 的验收面只覆盖本 change 范围内的行为。适用边界：本条为人工/常规流程的基线；autopilot goal 驱动自动调度下同一批实施产出的实质缺陷改由当前 change 追加 Iteration 就地承载，见 M23。
  - M22（模块向统一诊断报告信息的接口约定）：统一门面：诊断经单一门面模块（`rtsql::diagnostics`）收发；各模块不得新增 `eprintln!`/`println!` 直写出口。数据模型：`Record` / `StageSample` / `StageStat` / `TraceSample` / `Summary` / `WaitTotals`，分事件记录与性能统计两类；`Severity`（Info / Warn / Error）与 `Category`（Compute / Lock / Queue / Io / Schedule）。采集接线：语句阶段树走 task-local 阶段栈（`with_statement_stages` / `open_stage` / `close_stage` / `record_stage`），等待走等待槽（`WaitSlot` / `FlushWait` / `record_wait` / `record_page_read`，文件页读经 `PageReadTimer` 的 Drop 记账）；会话槽 `Diagnostics` 独占配置下发与摘要环形保留，`StatementScope` 在语句结束时按成功 / 失败 / 取消三种结局收口；渲染单点 `render(summary, detail)`。职责边界：模块产生自身事件与统计（模块自己持有阶段语义）；门面独占配置（详细程度 / 观察类别 / 采集内容三项独立配置）、跨异步上下文关联与输出限量；诊断只观察，不改变 SQL 结果、错误文本与 SQLSTATE。「用户可见 stderr 告警」的有无变化属行为变化，SHALL 由承载 change 的 proposal 与 design 明示，不得借诊断名义静默吸收。错误继续走既有错误面；本 Cycle 不改诊断面公开模型、不新增直写出口。
  - M23（自动调度中途缺陷的就地承载约束）：适用边界与 M20 互补：人工/常规流程的缺陷承载按 M20 闭环，默认直接执行与最小成本进入路径按公共规则 › 默认工作模式；本条只覆盖 `autopilot` 接收 goal 指令推进 change 规划与实施期间中途发现的实质缺陷（Act/Plan 记录的 Issue 候选；实质缺陷界定沿用公共规则 › 实质问题，与 M20 同一口径）。goal 注入的授权（公共规则 › 路由）覆盖「登记 Issue」的用户指令环节：此类缺陷由 `experience-recorder` 直接登记，不等用户单独指令。登记后不为该缺陷另建 change、不推回路线重排；由 `plan` 在当前 change 的 Iteration Map 追加一轮新 Iteration 承载修复——发现后追加，不预建；`autopilot` 按正常状态路由推进该 Iteration 至 Review accepted，随后进入正常收尾。缺陷超出该承载方式（需新需求裁定、修改已批准 Acceptance 或扩大 goal 范围）时，子代理停止并回报用户决定，不自动扩权。
  - M24（领域判断分叉的专家决策路径）：遇到需要领域判断的分叉（语义选择、契约形式、模型结构、验证策略、对齐方式、工具取舍等）时不上问用户，改为按 `plan` 技能的 `references/expert-consultation.md` 咨询对应只读专家，采用专家建议作为决策依据；调用方（规划、实施、评审角色）负责核实建议、作出决定，并把所选方案、理由与被替代方案记录进其既有产物（design、Task Definition、Review Findings 或 Act Response）。专家映射沿用该引用文件的默认表与项目覆盖规则，模块级形式化验证用 `lean` 专家。专家只返回建议，不修改项目文件、不推进流程；专家未返回有效结果时按对应技能正文自行判断，并在产物中标注未咨询及原因。仍然停下回报用户的只有四类：扩大 goal 范围、不可逆操作或数据迁移、修改已批准 Acceptance、触及跨模块公共面且确需用户拍板。本条把公共规则 › 行为约束「多种解释会改变结果时请求用户决定」在领域判断类场景中具体化为转交专家，而不是上问用户。

**Objective**

修复 MS70 Iteration 002（`85bb14e`）引入的诊断等待归属回归：单文件提交终局在 `tokio::spawn` 子任务中的 WAL flush 等待（`PreparedCommit::wait` 的 `Category::Queue` 及子任务内页读/失败清理等待）恢复计入发起语句的 `Wal` `commit` 阶段摘要，不泄漏到其它语句；以同一 M22 门面机制覆盖同根因既有 `GroupCoordinator::commit_group` 决议后成员提交 spawn；Queue 计时起点在调用方任务提交点捕获，避免 spawn 后起点导致的偶发 0ns。既有 `tests/diagnostics_wait_test.rs::commit_wait_classes_present` 断言不删改并转 GREEN，新增确定性回归用例在修复前 RED（Queue=0ns）、修复后 GREEN；M22 观察语义、SQL 结果、错误文本、SQLSTATE、公开模型与默认配置不变，`record_wait` 容错策略不改。修复提交并使最终树冻结后，在仓库级排他锁 `<git-common-dir>/full-test.lock` 下完成 M19 分批全量（执行时实际 `tests/*.rs` N=206 或按实际重算；当前 ⇒ 19 批，逐批退出 0 / 0 failed、覆盖对账 missing/extra/duplicate 全 0），并以最终全量通过的树产出收尾同步清单（模块条目 MOD01/02/05/06/07/08、MS70 状态建议、README 中英文项、Issue 指针）。**Iteration 004 T10 的完成以本 Iteration 的最终全量结果为准，不得沿用修复前 B00–B05 结果。**

**Investigation Facts**

- Starting point: 本 worktree `/home/daivy/projects/RTsql-changes/2026-12-21-ms70-transaction-durability-cancellation`，分支 `changes/2026-12-21-ms70-transaction-durability-cancellation`，HEAD `9a9341b`（change 基点 `8b587c4`），工作区干净；`ls tests/*.rs | wc -l` = **206**。上游：Iteration 004 / Cycle 000 Review 判 `replan-required`（T9 合格保留，T10 因本 change 自引入的诊断等待归属回归在 B06 失败、A2 未满足），按 M23 追加本 Iteration 006 / T12；本期为新的 Iteration 首 Cycle（initial），非 rework/replan Cycle。既有已 accepted：Iteration 000（T1/T2）、001（T3）、002（T4–T6）、003（T7/T8/ISS113）、005（T11/ISS109）；Iteration 004 T9 与 README 同步（`82780b2`/`b92e4b2`）已落地保留。
- Current-State Evidence（Plan Review 独立读取源码/复现/敏感性验证；revision 仅用于定位现场）：
  - **回归来源与现象**：`tests/diagnostics_wait_test.rs::commit_wait_classes_present`（`:66-130`）断言 `Module::Wal` `"commit"` 阶段 `Category::Queue > Duration::ZERO`（`:93-96`）。在 HEAD `9a9341b` 实跑 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test diagnostics_wait_test -- --test-threads=1 < /dev/null` 退出 **101**，5 passed / 1 failed / 0 ignored，失败输出 `WaitTotals { by_category: [221.45µs, 2.261µs, 0ns, 1.735392ms, 25.438µs], pages: 0 }`（顺序 Compute/Lock/Queue/Io/Schedule；Queue=0ns）。`tests/diagnostics_wait_test.rs` 与 `src/diagnostics.rs` 相对 change 基点零改动（`git diff 8b587c4...HEAD --stat -- tests/diagnostics_wait_test.rs src/diagnostics.rs` 为空）；`85bb14e`（Iteration 002 T5/T6）将单文件提交终局移入 `TransactionManager::commit_terminal_owned`（`src/transaction/manager.rs:400-505`）的 `tokio::spawn`（`:481`）。
  - **失败链**：`PreparedCommit::wait`（`src/wal/buffer.rs:573-596`）在子任务内调用 `diagnostics::wait_timing_start()`（`src/diagnostics.rs:920-922`）与 `record_wait(Category::Queue, queue)`（`:926-933`）；二者经 `STATEMENT_STAGES.try_with`（`:663-666`）读取 tokio task-local 阶段栈，task-local 不传播到 `tokio::spawn` 新任务 → `wait_timing_start()` 返回 `None`，Queue 记账被跳过。Lock 在 spawn 前调用方任务内记录（`manager.rs:438-445` 的 `session_gate` 等待、`buffer.rs:220-227` 的 `flush_gate` 等待）；Io/Schedule 由刷盘任务在 `flush_locked` 中经 waiter 捕获的 `WaitSlot.record_flush(stage_id, io, schedule)` 回写（`buffer.rs:541-549`、`diagnostics.rs:824-832`），不依赖 task-local；Compute 在 `close_stage` 由独占耗时减等待算出（`diagnostics.rs:749-765`），故仅 Queue=0ns。
  - **敏感性证据**：Plan Review 临时把 `commit_terminal_owned` 的 spawn+oneshot 替换为调用方任务内同步 `prepared.wait(&wal).await` + `finish_commit_terminal(...)` + 释放 `session_guard`（不改测试/断言）→ `cargo test --test diagnostics_wait_test commit_wait_classes_present -- --exact --test-threads=1 < /dev/null` 退出 **0**（1 passed / 0 failed / 5 filtered out）；精确还原后 `git diff --exit-code -- src/transaction/manager.rs` 退出 0、`git status --short` 为空。因果确定：spawn 跨任务丢失任务阶段绑定是唯一失败原因，非既有问题。
  - **同根因既有出现点（`group.rs`）**：`GroupCoordinator::commit_group`（`src/transaction/group.rs:400-414`）决议持久后 `tokio::spawn` 驱动 `commit_member`（`:213-291`），子任务内 `wal.enqueue_commit_checked`（`:225`）调用 `current_wait_slot()`（`diagnostics.rs:975-987`）因无 task-local 得 `None`、`wait_timing_start()` 得 `None`，`prepared.wait`（`:243`）Queue 不记，`flush_locked` 因 `slot=None` 不回写 Io/Schedule，`commit_mark_versions`（`:264`）页读 `PageReadTimer` 也不记账。该 spawn 形态在基点 `8b587c4` 已存在（`commit_member` 当时调用 `append_and_wait_checked`），属既有问题、非本次回归引入，但与本次同根因、同修复机制；testing 专家指出组语句 `commit` 阶段在修复前已有 `commit_group` 调用方任务内 prepare/decision 等待产生的正 Queue，公开 `Summary`/`WaitTotals` 无等待计数/来源字段，无法用 `Queue>0` 区分成员等待归属。
  - **修复方向（M24 专家结论，详见 design D11）**：采纳只读 `backend` 专家（dispatch `ctx_e7d2337a2091` / task `task_78ff0283f101`）方案 A——`src/diagnostics.rs` 新增 crate 可见的不透明语句作用域捕获/恢复 helper（捕获 `STATEMENT_STAGES` 的 `Arc<Mutex<StageStack>>` 句柄；采集关闭/无绑定返回 `None`；子任务 future 用 `STATEMENT_STAGES.scope(arc, future)` 恢复同一作用域；`STATEMENT_STAGES`/`StageStack` 保持私有，M22 门面独占跨异步上下文关联）。在 `commit_terminal_owned`（`manager.rs:481` 前，调用方任务）与 `commit_group`（`group.rs:404` 前，调用方任务）捕获并包裹整个子任务 future；保持提交点、`Committing` 切换、`tx.disarm()`、`session_gate` 覆盖、暂停点、终局分类/错误面与 oneshot 协议不变。采纳只读 `testing` 专家（dispatch `ctx_5fd039a9dedb` / task `task_85a1d5dd001f`）计时约束：**Queue 等待起点 MUST 在调用方任务提交点入队/交接处（spawn 前）捕获**并随 `PreparedCommit` 交给子任务（如 `Option<Instant>`，由 `enqueue_commit_checked` 在存在等待槽时取得，采集关闭保持 `None`；子任务以此起点计算 elapsed 再按 `elapsed.saturating_sub(io).saturating_sub(schedule)` 记 Queue），禁止在 spawn 后才以 `wait_timing_start()` 作为起点（刷盘先完成/`Notify` permit 已存时 elapsed≈0 会饱和为 0，导致偶发 0ns）。**不修改** `record_wait`/`wait_timing_start`/`current_wait_slot` 的 `try_with` 静默容错策略（无绑定是采集关闭、非语句任务、显式 API 的合法零成本场景；改全局兜底/输出/panic 会掩盖缺陷或违反 M22/零成本）；不改公开模型/字段/配置/直写出口。被替代方案 B（`PreparedCommit::wait` 直写捕获 `WaitSlot`）只修单文件 Queue、遗漏子任务内页读与失败清理及 group spawn（入队处已 `slot=None`）；C（子任务回传时长由调用方记录）遇父 future 丢弃/组无回传通道；D（退回调用方同步等待）破坏 T5/T6/ISS102 取消安全终局；改容错兜底/掩盖/弱化断言——均拒绝。
  - **同根因出现点分类（T12 Act Response 须逐项记录）**：已复现/本次回归 = `src/transaction/manager.rs:481` `commit_terminal_owned` spawn（修复）；已确认同根因既有 = `src/transaction/group.rs:404-414` `commit_group` spawn 内 `commit_member`（同 helper 一并恢复归属）；待确认既有观察项、不在 T12 范围 = `src/executor/alter_table.rs:277,342,427,488` 四处目录写/改名 detached spawn（子任务页读 `PageReadTimer` 无绑定）、`src/executor/data_scan.rs:191` 预取 spawn（opt-in，默认关闭）；不适用 = `src/storage/file_storage.rs:1171-1188` `read_page` 的 `PageReadTimer`（守卫在调用方任务内、`spawn_blocking` 外创建/析构）、`src/storage/buffer_pool.rs` 写盘 spawn、`src/wal/buffer.rs` flush loop、`src/wal/writer.rs`/`src/storage/btree/index_manager.rs` 的 `spawn_blocking`（不经 task-local 等待记账；Io/Schedule 经捕获 `WaitSlot::record_flush` 回写）、测试内 spawn（`src/database.rs`/`src/cli/session.rs`/`commit_window`/`row_lock` 等）与无语句绑定直接调用（无摘要本来不记）。
  - **测试入口与夹具**：`tests/diagnostics_wait_test.rs`（389 行、6 个 `#[tokio::test]`；辅助 `full_config`/`stats_config`/`stage_stat`/`query_rows`；建表前不设诊断以避免建表摘要）；`tests/commit_cancellation_test.rs`（ISS102 取消/终局合同，`group_window` 组取消用例，迁移后的 commit window 用例在 `src/transaction/commit_window.rs` `#[cfg(test)]` 内联 7 例）；`tests/commit_failure_test.rs`（提交失败/未知/本地最终化/组 pending/粘性失败合同）；`tests/group_commit_protocol_test.rs`/`group_statement_matrix_test.rs`/`group_tx_session_test.rs`（组协议/结果）；`tests/diagnostics_facade_test.rs`/`diagnostics_statement_test.rs`/`diagnostics_comparison_test.rs`（诊断门面/隔离/三配置）。新增测试须保持单用例独立 `TempDir`、`--test-threads=1`，不加 sleep/重复次数/平均/随机种子/产品专用协议。
  - **验证与全量现状**：Plan Review 独立复跑 T9 9 目标 271/0/2、`cargo check --all-targets` 0（仅既有告警）、B00 666/0/1 + bins 0/0/0、B01 整批 146/0/0 与抽验 B02/B04/B05 目标通过；B06 在 `diagnostics_wait_test` 确定性失败（5/1/0），B07–B18 与覆盖对账未完成。M19 全量规则：`ls tests/*.rs | sort` 实际 N=206 ⇒ `B=ceil(206/12)=18`，前 `B×12−N=10` 批各 11 目标、后 8 批各 12 目标，`--lib --bins` 单独一批 = **19 批**；若新增测试文件按 `B=ceil(N/12)` 与等分规则重算。全量锁：`<git-common-dir>/full-test.lock`（本 worktree `git rev-parse --git-common-dir` = `/home/daivy/projects/RTsql/.git`）；项目 Runbook 未声明锁命令，按 `AGENTS.md:145` 使用平台原生排他锁 `exec 9>"$(git rev-parse --git-common-dir)/full-test.lock"; flock 9`（阻塞等待至锁释放或用户取消；记录直接获得/等待后获得；从第一批前持有到末批结束，成功/失败/取消/中断释放；无法加锁或用户取消按停止条件停止，不启动第二个全量；锁不写入仓库/Evidence；锁文件存在不代表被持有）。每批一次独立 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test … -- --test-threads=1 < /dev/null`，批间严格串行；全量开始后不得修改任何代码/测试/文档（否则作废重跑），仅完成后可在本 Cycle 文件写 Act Response。
  - **收尾同步清单草案（沿用 Iteration 004 Act Response 草案，最终以本 Iteration 最终全量通过的树为准）**：模块条目 MOD01-database / MOD02-pipeline / MOD05-storage / MOD06-transaction / MOD07-wal / MOD08-diagnostics（design D9 清单 + D11：MOD08 记等待/阶段采集归属跨提交终局子任务保持、M22 门面作用域恢复、无新增直写出口/字段；MOD01/MOD06/MOD07 记提交终局/组提交成员任务等待与页读归属、Queue 起点提交点捕获；MOD02/MOD05 核对无变化）；MS70 milestone Status 建议仅在最终树 19 批全 0 failed 后置 completed/accepted 并附全部 accepted Iteration 与最终全量计数；README 中英文沿用 `82780b2`（close 锁合同）与 `b92e4b2`（事务与持久化合同）并核对无新增用户可见 SQL/API/错误/格式变化（诊断等待归属恢复属 M22 观察面，已在 proposal R10 明示；按需由 docs-maintainer 在模块条目/文档注明）；Issue 关闭指针含原 ISS88/ISS89/ISS90/ISS92/ISS93/ISS94/ISS102/ISS109/ISS113 与本次回归 Issue（由 Recorder 登记；均在本分支不修改 Issue 条目，最终全量通过后由 Recorder 按用户指令关闭）。

**Implementation Guidance**

1. 顺序：先按 TDD 在 `tests/diagnostics_wait_test.rs` 新增确定性回归用例（不改既有 6 用例/断言），在修复前代码上运行确认真实 RED（目标 `Queue > Duration::ZERO` 失败，`Queue=0ns`，前置夹具通过）；再实施诊断门面捕获/恢复 helper、`commit_terminal_owned` 与 `commit_group` spawn 包裹、`enqueue_commit_checked`/`PreparedCommit` Queue 起点捕获；再转 GREEN 并跑整文件与受影响回归目标；最后提交修复/测试，冻结工作区，持仓库级锁跑 M19 分批全量，写 Act Response 收尾清单。
2. 修复形态与边界（design D11）：方案 A + Queue 起点前置；不改 `record_wait`/`wait_timing_start`/`current_wait_slot` 的 `try_with` 容错，不改 `WaitSlot` 既有 `record_flush` 语义/公开诊断模型；`STATEMENT_STAGES`/`StageStack` 保持私有，facade 提供不透明句柄与 scope 恢复 helper（`None` 时不建作用域、不分配/不计时）；保持 `StageStack` 短同步锁不跨 `.await` 与既有锁序（`StageStack → WaitSlot`），不新增全局锁/配置/依赖/直写出口；不修改提交终局、组协议、取消安全、状态机、WAL/页/文件/恢复格式或公开 API。
3. 同根因出现点：按 design D11 分类在 Act Response 逐项记录；仅修复/覆盖本次回归点（`manager.rs` spawn）与同 helper 的 group spawn；`alter_table`/`data_scan` 既有观察项不改不扩范围；若实施中发现跨模块公共面、格式或范围明显扩大，停止回报 Plan（M20/M23/M24）。
4. 测试纪律：所有测试/定向验证 `--test-threads=1 < /dev/null` 串行（M19），单用例独立 TempDir，不依赖执行顺序/并行度/批次边界；不新增测试文件（扩展 `diagnostics_wait_test.rs`，N=206、19 批不变）；若确需新增文件按 `B=ceil(N/12)` 重算并记录对账。不改写既有 `tests/*.rs` 断言/测试代码。
5. 全量纪律（M19 + 项目验证锁规则）：修复/测试提交并确认 `git status --short` 为空后取锁，按执行时实际 `ls tests/*.rs | sort` 生成批次；逐批独立调用、批间严格串行、`--test-threads=1 < /dev/null`、记录每批退出码与 `^test result: ` passed/failed/ignored 计数（摘要模式冒号后带一个空格）；覆盖对账 missing/extra/duplicate 全 0；某批失败按 Runbook 先单用例复核一次再整批复核一次并注明首跑失败，不跳过/不以复核替代失败;同一验证点连续失败 3 次或范围外缺陷按停止条件/M20/M23 报告；全量期间树冻结（仅全量完成后写本 Cycle Act Response，可提交该文件）。
6. 收尾清单以最终全量通过的树为准：Act Response 写明逐批表、取锁方式与逐批计数、覆盖对账全 0、`cargo check --all-targets` 结果、同根因分类、收尾同步清单；不修改项目级产物/Issue/README/Runbook/`formal/`/主仓库工作区；不创建 `evidence/`（Persisted Evidence: None）。

**Task Definitions**

### T12: 提交终局跨任务诊断等待归属回归修复、确定性回归与最终树 M19 全量（含收尾清单）

- Requirement/Scenario: R10（S16）、R8（S14）；design D11（M24 backend/testing 专家结论）；M22/M13。
- Depends on: Iteration 002/003 实现（`85bb14e` 提交终局 spawn、`63930b5` 终局 `session_gate` 覆盖）与 Iteration 004 T9/README 同步（`82780b2`/`b92e4b2`）已落地保留；包含 Iteration 005 accepted 实现（`4d57bf9`）。
- Targets:
  - `src/diagnostics.rs`：新增 crate 可见的不透明语句作用域捕获/恢复 helper（捕获 `STATEMENT_STAGES` 的 `Arc<Mutex<StageStack>>` 句柄，无绑定/采集关闭返回 `None`；子任务 future 以 `STATEMENT_STAGES.scope(arc, future)` 恢复同一作用域）；保持 `STATEMENT_STAGES`/`StageStack` 私有；不改 `record_wait`/`wait_timing_start`/`current_wait_slot`/`PageReadTimer` 语义与 `try_with` 容错策略；不改公开类型/字段/配置。
  - `src/transaction/manager.rs::commit_terminal_owned`（`:400-505`）：调用方任务在 `tokio::spawn` 前捕获语句作用域，将整个终局子任务 future 包裹在恢复作用域中；保持提交点/阶段/`disarm`/`session_gate`/暂停点/终局分类/oneshot 不变。
  - `src/transaction/group.rs::commit_group`（`:400-414`）：决议持久后、detached spawn 前捕获语句作用域，将整个子任务 future（逐成员 `commit_member` 与主库 pending 注销）包裹；不改组协议/unwind/收敛/终局语义。
  - `src/wal/buffer.rs::{enqueue_commit_checked, PreparedCommit}`（`:210-284,564-596`）：Queue 等待起点在调用方任务提交点入队/交接处捕获（`Option<Instant>`；采集关闭为 `None`），随 `PreparedCommit` 交子任务；`wait` 用捕获起点计算 elapsed 并按既有 `saturating_sub(io).saturating_sub(schedule)` 记 Queue；不改结果槽/等待唤醒协议与 Lock/Schedule 语义。
  - `tests/diagnostics_wait_test.rs`：新增相邻确定性回归 `commit_queue_wait_attributed_to_issuing_statement`（`stats_config()`；建表在诊断关闭时；单用例独立 `tempdir`；`#[tokio::test]` 默认 current_thread 不变）；既有 6 个用例与断言一律不改。
  - 回归核对目标（只读/不改断言）：`tests/commit_cancellation_test.rs`、`tests/commit_failure_test.rs`、`src/transaction/commit_window.rs`、`tests/group_commit_protocol_test.rs`、`tests/group_statement_matrix_test.rs`、`tests/group_tx_session_test.rs`、`tests/diagnostics_facade_test.rs`、`tests/diagnostics_statement_test.rs`、`tests/diagnostics_comparison_test.rs`、`tests/caller_operation_tx_test.rs`、`tests/explicit_tx_test.rs`、`tests/wal_buffer_test.rs`、`tests/checkpoint_command_test.rs`、`tests/checkpoint_skip_test.rs`。
- Current behavior:
  - 采集打开时，单文件提交终局子任务内 `PreparedCommit::wait` 的 `wait_timing_start()` 返回 `None`、`record_wait(Category::Queue, ...)` 不执行，`Wal` `commit` 阶段 `Queue=0ns`（其余 Lock/Io/Schedule/Compute 正常），`tests/diagnostics_wait_test.rs::commit_wait_classes_present` 退出 101（5 passed/1 failed）。
  - `commit_mark_versions`/失败清理在终局子任务内的页读经 `FileStorage::read_page` 的 `PageReadTimer` 同样因无 task-local 而不记 Io/pages。
  - 组提交 `commit_member` 在决议后 detached spawn 中入队等待，`current_wait_slot()`/`wait_timing_start()` 得 `None`，成员提交 Lock/Queue/Io/Schedule 与页读均不记。
  - `PreparedCommit::wait` 现有 Queue 起点在 spawn 后 `wait()` 内取，若刷盘先完成存在 elapsed≈0 饱和为 0 的理论竞态。
- Required behavior:
  - 采集打开时，单文件 auto-commit/经 `commit_terminal_owned` 的语句在提交点入队后，终局子任务内 `PreparedCommit::wait` 的 Queue 等待仍以发起语句 `Wal` `commit` 阶段计时（`Category::Queue > 0`），子任务内页读/失败清理等待（`PageReadTimer`）亦归属发起语句当时 open 阶段；等待只出现在发起语句摘要，不泄漏到随后查询/其它语句摘要；`Schedule <= wait_total` 等既有语义保持。
  - Queue 计时起点在调用方任务提交点入队/交接处（spawn 前）捕获，覆盖真实入队到通知唤醒的等待，不依赖子任务首次被调度时刻（避免 `Notify` permit 先存导致 0ns）。
  - 组提交 `commit_group` 决议后成员终局子任务经同一作用域 helper 恢复同一语句绑定：语句任务内调用时，成员 `session_gate`/`enqueue_commit_checked`/`prepared.wait`/`commit_mark_versions` 的 Lock/Queue/Io/Schedule 与页读归属发起语句 `commit` 阶段（组摘要补齐此前静默丢失的成员终局等待统计）；无语句绑定的显式 API/测试调用保持无摘要/零行为变化。
  - 采集全关或无语句绑定时：捕获返回 `None`，子任务不加作用域、不分配/不计时、不产生摘要；既有零成本路径与 SQL 结果/错误文本/SQLSTATE/事务可见性/恢复/锁行为、公开诊断模型/默认配置不变。
  - 取消/终局合同不变：入队前任意 await 点丢弃调用方 future 与现行为一致（无 `CommitTxn`、abandoned 回收）；入队后丢弃调用方 future，独立终局任务继续等待持久化并按 T1 分类收尾、写闸门零泄漏；`commit_cancellation_test`/`commit_window` 等既有取消测试通过。
  - 新增确定性回归 `commit_queue_wait_attributed_to_issuing_statement`：INSERT 返回 `AffectedRows(1)`；`diagnostic_summaries().len()==1`；`Wal` `commit` 阶段 `count==1` 且 `Category::Queue > Duration::ZERO`；仅 `Wal/commit` 阶段有正 Queue；随后 `SELECT id FROM t` 返回 `[[Value::Int(1)]]`、摘要数 2，查询摘要无 `commit` 阶段且所有阶段 `wait_total()==Duration::ZERO`。
  - 既有 `tests/diagnostics_wait_test.rs` 6 个用例与断言（含 `commit_wait_classes_present`）不删改、不放宽且全部通过（整文件 7 passed / 0 failed / 0 ignored）；不修改 `record_wait` 等 `try_with` 静默容错，不新增诊断字段/配置/直写出口/依赖/身份证明机制/判定层/脚本/`evidence/`。
  - 修复提交并冻结最终树后，在仓库级排他锁 `<git-common-dir>/full-test.lock` 下完成 M19 分批全量：按执行时实际 `ls tests/*.rs | sort` 重算 N 与批次（当前 N=206 ⇒ 18 文件批 + `--lib --bins`=19 批），逐批独立 `--test-threads=1 < /dev/null` 且批间严格串行、每批退出 0 且 failed 0、覆盖对账 missing/extra/duplicate 全 0；**T10 的完成以本次全量结果为准**。
  - 产出以最终全量通过树为准的收尾同步清单（模块条目 MOD01/02/05/06/07/08、MS70 状态建议、README 中英文项、Issue 指针含本次回归 Issue）；不修改项目级产物/Issue 条目。
- Preserve: 提交点定义（`enqueue_commit_checked` 同一 `flush_gate` 临界区入队+等待者登记）、`Committing` 阶段切换、`tx.disarm()`、`session_gate` 覆盖范围、commit window 暂停点、终局分类与错误面（`CommittedLocalPending`/`CommitOutcomeUnknown`/`CommittedLocalFinalizationFailed`/`CloseFailed`/`PendingTransactionGroups`）、组提交协议/主库 pending 注销时机/成员收敛等待；`WaitSlot::record_flush` 只回写 Io/Schedule、`WaitTotals` 类别语义、`StatementScope` 收口；`StageStack`/`WaitSlot` 短同步锁序；MS44 诊断合同与既有断言；M13/M19/M22；WAL/页/文件/恢复/隔离/写闸门/公开 API；已完成 accepted 实现与 T9/README 同步。
- Forbidden: 移除/绕过 `tokio::spawn` 或把 `prepared.wait`/`finish_commit_terminal` 改回调用方同步/阻塞轮询以通过测试；修改 `record_wait`/`wait_timing_start`/`current_wait_slot` 的 `try_with` 静默容错为兜底/告警/panic 或模块自建全局栈；跨 `.await` 持 `std::sync::Mutex` 或新增全局锁/锁序反转；改公开 API/诊断模型/字段/默认配置/依赖/feature/直写出口；删改/弱化既有断言（含既有 6 用例）；扩入 `alter_table`/`data_scan` 等待确认出现点或其它无关修复；改 WAL/页/文件/恢复协议/隔离/写闸门；改写已交接 Cycle/Plan Context/Act Response；修改项目级产物/README/Issue/Runbook/`formal/`/主仓库工作区；新增身份证明机制/判定层/专用脚本/`evidence/`；全量开始后修改树（仅完成后可写本 Cycle Act Response）；为偶发 GREEN 改断言/sleep/重复次数/平均。
- Test:
  - **RED（修复前，仅先加测试）**：`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test diagnostics_wait_test commit_queue_wait_attributed_to_issuing_statement -- --exact --test-threads=1 < /dev/null` 预期退出 **101**、`0 passed; 1 failed; 6 filtered out`，失败点必须为 `Category::Queue > Duration::ZERO` 目标断言（`Queue=0ns`，前置夹具/摘要计数/阶段存在断言通过；不得是夹具/编译/路径错误）。既有 `commit_wait_classes_present` 在修复前也失败（Queue=0ns）。
  - **GREEN（修复后）**：同一单用例命令退出 **0**（`1 passed; 0 failed; 6 filtered out`）；整文件 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test diagnostics_wait_test -- --test-threads=1 < /dev/null` 退出 **0**（`7 passed; 0 failed; 0 ignored`），含既有 `commit_wait_classes_present`（Queue>0、Lock/Io/Schedule 合同与隔离）、`stats_only_reports_wait_totals_without_samples`、`file_page_read_records_io`、`concurrent_inserts_keep_own_sql`、`three_modes_match_rows`。
  - **受影响回归（默认档，不取全量锁；逐目标独立 `--test-threads=1 < /dev/null` 串行）**：`diagnostics_facade_test`、`diagnostics_statement_test`、`diagnostics_comparison_test`、`commit_cancellation_test`、`commit_failure_test`、`group_commit_protocol_test`、`group_statement_matrix_test`、`group_tx_session_test`、`caller_operation_tx_test`、`explicit_tx_test`、`wal_buffer_test`、`checkpoint_command_test`、`checkpoint_skip_test`；`--lib --bins`（含 `transaction::commit_window::tests` 等内联用例）每目标退出 0 / 0 failed；`cargo check --all-targets` 退出 0 且无新增告警（仅既有告警）。
  - **最终树全量（收尾 WHOLE-SUITE 档）**：修复/测试提交后 `git status --short` 为空；取 `exec 9>"$(git rev-parse --git-common-dir)/full-test.lock"; flock 9`（项目 Runbook 未声明锁命令，按 AGENTS.md:145 平台原生排他锁；阻塞等待至释放或用户取消；记录直接/等待获得；从第一批前持有到末批结束，成功/失败/取消/中断释放）；按执行时实际 `ls tests/*.rs | sort` 计算 N 与 `B=ceil(N/12)`、前 `B×12−N` 批 11 目标其余 12、`--lib --bins` 单独批（当前 N=206 ⇒ 19 批；若新增测试文件按实际重算）；每批一次独立 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test … -- --test-threads=1 < /dev/null`，批间严格串行；逐批退出码 0 且 `^test result: ` failed 0；覆盖对账 missing/extra/duplicate 全 0；记录批次表/计数/取锁方式；失败按 M19 Runbook 单用例复核一次 + 整批复核一次并记录，不跳过批次、不以复核替代失败；同一验证点连续失败 3 次/范围外缺陷按停止条件与 M20/M23 报告；**不得沿用修复前 B00–B05 结果**。
  - **失败含义**：修复前新用例未在目标断言 RED；修复后新用例/既有诊断用例失败（含 Queue 仍 0ns、摘要泄漏、行不可见）；取消/终局/组/事务回归失败；`record_wait` 容错/断言/公开面/格式被改；全量任一批非 0 或覆盖对账缺/重/多目标；全量期间树被修改；锁未取得仍启动全量。
- Additional verification: Act Response 记录同根因出现点分类（已复现/已确认既有/待确认不扩范围/不适用，逐点依据）与 group spawn 修复说明；记录修复方案/改动的符号及未修改 `record_wait` 容错说明；最终全量前 `git status --short` 空与执行时 HEAD/`ls tests/*.rs | wc -l`，全量后 `git status --short` 仍为空（仅允许本 Cycle 文件 Act Response 改动）；收尾同步清单按最终全量通过的树更新并列出模块条目/README/Issue/MS70 状态建议；`cargo check --all-targets` 若最后一次改动后需复核则沿用未变化结论并注明来源。Persisted Evidence 省略（none）。

**Invariants**

- 诊断只观察：不改变 SQL 结果、错误文本、SQLSTATE、隔离/恢复/写闸门/提交取消终局语义、WAL/页/文件/位点格式或公开 API/诊断公开模型/默认配置（M22）。
- 任务局部阶段绑定只在采集打开时建立，无绑定/采集关闭保持零成本不会记出伪摘要；不改变 `record_wait`/`wait_timing_start`/`current_wait_slot` 的 `try_with` 静默容错策略。
- 提交点与终局取消安全保持：`CommitTxn` 入队+等待者登记原子；入队后调用方 future 丢弃由独立终局任务继续；组决议后 detached 成员提交、主库 pending 保留与收敛语义不变；不退回同步等待。
- M13：`StageStack`/`WaitSlot` 的 `std::sync::Mutex` 短临界区不跨 `.await`，锁序 `StageStack → WaitSlot` 不变，不新增长期锁/全局静态；父语句结束/取消后子任务迟到记录落入空 open 栈根槽或丢弃，不 panic/不污染已形成摘要/不悬垂。
- 幂等/零成本：捕获无绑定时返回 `None` 不分配不计时；有绑定才在调用方提交点取 Queue 起点；子任务失败/重试不重复记 Queue；不重复记账（不同时采用 A 与 B）。
- 既有 `tests/diagnostics_wait_test.rs` 6 用例与全部受影响测试断言不删改/不放宽；M19 分批串行、`--test-threads=1 < /dev/null`、单用例独立 TempDir、无 sleep/重复平均/随机种子。
- 全量只在修复后最终树冻结且持仓库级排他锁下执行；逐批退出 0 / failed 0、覆盖对账全 0；全量期间不改树（完成后仅可写本 Cycle 文件 Act Response）；不沿用修复前 B00–B05 结果。
- 不改项目级产物/Issue/README/Runbook/`formal/`/主仓库工作区；无新依赖/feature/身份证明机制/判定层/专用脚本/`evidence/`/直写出口。

**Acceptance**

- A1（R10；S16；M22）：回归修复与确定性回归——`diagnostics_wait_test::commit_wait_classes_present` 既有断言不改并转 GREEN；新增 `commit_queue_wait_attributed_to_issuing_statement` 修复前 RED（目标 `Queue > 0` 断言失败、`Queue=0ns`）、修复后 GREEN；`diagnostics_wait_test` 整文件 7/0/0；提交终局子任务内 `Category::Queue`（及页读/失败清理等待）归属发起语句 `commit` 阶段且不泄漏到随后查询摘要；Queue 起点在调用方提交点捕获；同根因 `group.rs` 成员提交 spawn 经同一 helper 恢复归属（无绑定调用仍零变化）；`record_wait` 容错/既有断言/公开模型/SQL 结果/错误文本/SQLSTATE 不变；受影响回归目标与 `cargo check --all-targets` 通过；同根因出现点分类记录完整。
- A2（R8；S14；T10 恢复条件）：修复后最终树（冻结，含本 change 全部 accepted 实现与 T9/README 同步）在仓库级排他锁 `<git-common-dir>/full-test.lock` 持有下完成 M19 分批全量：执行时实际 `tests/*.rs` 全部目标分批（当前 N=206 ⇒ 19 批；若变化按 `B=ceil(N/12)` 重算），逐批退出 0 且 `^test result: ` failed 0，覆盖对账 missing/extra/duplicate 全 0，记录取锁方式与逐批计数；无过滤全量/默认并行度/跳批；全量期间树未修改（全量完成后仅 Act Response 写入可提交）；**T10 的完成与 Iteration 004 的最终接受以本全量结果为准，不沿用修复前 B00–B05 结果**。
- A3（R8/收尾）：以最终全量通过的树产出收尾同步清单——模块条目 MOD01/02/05/06/07/08（含 D11 说明）、MS70 milestone Status 建议（仅在最终全量 19 批全 0 failed 后建议 completed/accepted 并附各 Iteration accepted 与最终计数）、README 中英文项核对（`82780b2`/`b92e4b2` 合同保留、无新增 SQL/错误/格式/API 变化，诊断归属观察面已明示）、Issue 关闭/处置指针（原 ISS88/89/90/92/93/94/102/109/113 + 本次回归 Issue，由 Recorder 登记/关闭）；未修改项目级产物/Issue 条目/README/Runbook。

**Verification**

- 任务内定向：按 T12 Test 的 RED/GREEN 单用例与整文件命令逐条执行并记录；受影响回归目标逐一串行 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test <name> -- --test-threads=1 < /dev/null`（或 `--lib --bins`），每目标退出 0 / 0 failed；`cargo check --all-targets` 退出 0 无新增告警。
- 最终全量（收尾 WHOLE-SUITE 档，必须新最终树）：修复/测试提交并冻结树后按 `exec 9>"$(git rev-parse --git-common-dir)/full-test.lock"; flock 9` 获取仓库级排他锁（阻塞等待释放或用户取消；记录直接/等待获得；无法加锁或取消按停止条件停止，不启动第二个全量），持锁从第一批前至末批结束（成功/失败/取消/中断释放）；按执行时实际 `ls tests/*.rs | sort` 分 19 批（当前 N=206；`--lib --bins` 单独批，前 10 批各 11、后 8 批各 12；变化按 `B=ceil(N/12)` 重算）；每批一次独立 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test … -- --test-threads=1 < /dev/null`，批间严格串行；每批退出 0 且 `^test result: ` failed 0；覆盖对账 missing/extra/duplicate 全 0；记录取锁方式、批次表与计数；批失败按 M19 Runbook 单用例复核一次 + 整批复核一次并注明首跑失败；不跳过批次/不以复核替代失败批次；范围外缺陷按 M20/M23 报告不扩范围；全量期间不改树；完成后写本 Cycle Act Response（仅此文件可改并提交）。
- Persisted Evidence：省略（none；批次表、计数、覆盖对账、同根因分类与收尾清单写入 Act Response，不创建 `evidence/`）。

**Gate 2 Readiness**

PASS（无 BLOCKED，无 SKIPPED）。审批来源：派发 goal 注入声明本次 goal 指令构成用户批准检查点的批准；上游 Iteration 004 / Cycle 000 Review 判 `replan-required`，按 M23 在本 change 追加 Iteration 006 / T12；领域判断分叉（诊断归属修复形态、跨任务作用域传递、`record_wait` 容错策略、确定性回归测试设计）已按 M24 咨询只读 `backend`（dispatch `ctx_e7d2337a2091` / task `task_78ff0283f101`）与 `testing`（dispatch `ctx_5fd039a9dedb` / task `task_85a1d5dd001f`）专家并核对报告，采纳方案与替代方案见 design D11 与本 Cycle；范围与 proposal R10/R8、design D11 一致，未扩大 goal 范围（仅恢复既有 M44/M22 诊断观察归属；组提交摘要补齐成员等待统计已在 proposal/design 明示），无用户拍板项。Step 7 自检：无 TBD/TODO；无未批准需求裁剪；tasks/design/本 Cycle 一致；Investigation Facts 来自实际源码、独立复现与敏感性验证；T12 含 Targets/Current/Required/Preserve/Forbidden/Test/Additional verification；调用者、影响面、测试入口、全量批次与锁边界已定位；未修改无关范围；Iteration Plan 与平衡审计覆盖 T12；本 Plan Context 自包含，Act 无需回读父 Cycle/全局 M；无调整类两案待选；非实质未知项留在 Risks and Notes；验证直接观察目标行为/错误结果，无身份证明机制/判定层/脚本/`evidence/`；Lean 义务 None。

**Requirements Traceability Matrix**

| Requirement | Task | Test |
|---|---|---|
| R10（提交终局跨任务诊断等待归属回归修复） | T12 | 新增 `tests/diagnostics_wait_test.rs::commit_queue_wait_attributed_to_issuing_statement`（stats_config，修复前 RED Queue=0ns→修复后 GREEN）、既有 `commit_wait_classes_present` 等 6 例不改并 GREEN（整文件 7/0/0）；`diagnostics_facade_test`/`diagnostics_statement_test`/`diagnostics_comparison_test`/`commit_cancellation_test`/`commit_failure_test`/`group_commit_protocol_test`/`group_statement_matrix_test`/`group_tx_session_test`/`caller_operation_tx_test`/`explicit_tx_test`/`wal_buffer_test`/`checkpoint_command_test`/`checkpoint_skip_test`/`--lib --bins` |
| R8（兼容、最终树 M19 全量、交付清单；T10 恢复条件） | T12（Iteration 004 T9 保留） | 修复后最终树持 `<git-common-dir>/full-test.lock` 的 M19 分批全量（当前 N=206 ⇒ 19 批；逐批退出 0/0 failed、覆盖对账 missing/extra/duplicate 全 0）；`cargo check --all-targets` 退出 0 无新增告警；收尾同步清单与最终全量通过树一致 |
| M22（诊断只观察、不改 SQL 结果/错误/SQLSTATE/公开模型） | T12 | 新增/既有诊断用例断言行可见与 `Queue>0`；`stats_only`/`three_modes_match_rows` 等既有合同；`record_wait` 容错未改；公开类型/配置/无直写出口检查 |

**Risks and Notes**

- Queue>0 时间断言稳定性：既有合同以 `Queue > Duration::ZERO` 为判据，不得弱化或加 sleep/重试/平均；按 testing 专家约束在调用方提交点捕获等待起点，避免 spawn 后起点与 `Notify` permit 竞态导致偶发 0ns。若修复后仍偶发 0ns，按停止条件/根因排查产品计时，不改断言；`commit_wait_classes_present` 与新增用例均在默认 current_thread runtime + M19 `--test-threads=1` 下运行。
- 组路径验证限制：组提交语句在修复前已有 prepare/decision 的 Queue>0，不能以 `Queue>0` 区分成员等待归属；公开 Summary 无等待计数/来源字段。不新增组 `Queue>0` 用例/仅测接线 helper 单测；组修复由同一 facade helper 代码路径 + 既有组协议/取消回归 + Review 核对覆盖，Act Response 记录该限制与分类依据。
- 同根因既有观察项（`alter_table.rs` 4 处 detached spawn 子任务页读、`data_scan.rs` 预取 spawn 页读）不在 T12 范围；不改不扩；若实施/验证中确认新的范围外实质缺陷，按 M20/M23 报告 Recorder/Plan，不自行扩权。若同根因修复需跨模块公共面/改格式/范围明显扩大，停止回报 Plan。
- 全量锁与并发：同一仓库/worktree 同时只允许一个全量；`<git-common-dir>/full-test.lock` 用平台原生排他锁（Runbook 未声明锁命令；AGENTS.md:145 规则），阻塞等待至释放或用户取消；无法加锁/取消按停止条件报告，不启动第二个全量；锁文件存在不代表持有；锁不写入仓库/Evidence。`flock` 从第一批前持有到末批结束，成功/失败/取消/中断释放。全量记录注明取锁方式（直接/等待后）、逐批退出码/摘要计数/覆盖对账。
- 时间敏感既有用例（`transaction::row_lock::tests::test_row_lock_concurrent_same_row`、`tests/statement_cancellation_test.rs::timeout_in_explicit_tx_is_not_a_rollback`，属既有 ISS106/MS72）按 M19 Runbook 先单用例复核再整批复核一次并注明首跑失败；不得跳过批次/以复核替代失败/为此改产品代码或测试；若仍失败按停止条件停止并回报。
- 全量期间树必须冻结：提交修复/测试/本 Cycle Plan 后 `git status --short` 空；全量开始后不得修改任何代码/测试/文档（否则作废重跑）；全量完成后仅可写入并提交本 Cycle 文件 Act Response（收尾），全量前后 `git status --short` 核对（完成后只应有 Act Response 变更）。
- 批次基数：当前 `ls tests/*.rs | wc -l` = 206 ⇒ 19 批（18 文件批 + `--lib --bins`）；不新增测试文件时不变；若新增文件立即按执行时实际 `B=ceil(N/12)` 重算并记录目标清单与对账。
- 既有陈旧说明：`tests/diagnostics_wait_test.rs:8-9` 文件头“以默认并行度执行”与 M19 冲突，属既有 ISS104，本次不改；执行命令一律 `--test-threads=1`。不改写项目级产物/Issue/README/Runbook/`formal/`/主仓库工作区。
- 非实质选择留给 Act：diagnostics helper 命名与模块内位置、`PreparedCommit` 携带起点的字段名/类型表达、局部注释与测试排版；不得因此改变公开 API/行为/错误语义或引入新依赖/身份机制/判定层/脚本/`evidence/`。
- 停止条件：同一验证点连续失败 3 次、同一问题连续修复 3 次未解决、根因无法确认、改动面明显超出预期、需决定新接口/错误语义、需跨模块公共面/格式变更或扩大范围——停止并回报 Plan/用户（按 M24/M20/M23）。

## Act Response

- Status: reported

### 实际改动

完成 T12（提交终局跨任务诊断等待归属回归修复、确定性回归与最终树 M19 全量）：

- 修复提交 `5131c4e`（`git show 5131c4e --stat`：5 files changed, 130 insertions(+), 28 deletions(-)），方案来源 M24 只读 `backend` 专家方案 A（dispatch `ctx_e7d2337a2091` / task `task_78ff0283f101`，记录于 design D11）：
  - `src/diagnostics.rs`：新增 crate 私有不透明句柄 `StatementStageScope` 与捕获/恢复 helper `capture_statement_scope()`、`with_statement_scope()`；`STATEMENT_STAGES`/`StageStack` 仍保持私有；**未改** `record_wait`/`wait_timing_start`/`current_wait_slot` 的 `try_with` 静默容错。
  - `src/transaction/manager.rs`：`TransactionManager::commit_terminal_owned` 在 spawn 前 `capture_statement_scope()`，整个终局子任务 future 用 `with_statement_scope` 包裹；提交点/阶段/`disarm`/`session_gate`/暂停点/终局分类/oneshot 全部不变。
  - `src/transaction/group.rs`：`GroupCoordinator::commit_group` 在决议持久后 detached spawn 前捕获语句作用域，整个成员提交子任务 future 用同一 helper 包裹；组协议/unwind/收敛/终局语义不变。
  - `src/wal/buffer.rs`：`WALBuffer::enqueue_commit_checked` 与 `PreparedCommit`（新增 `queue_start: Option<Instant>`）把 Queue 等待起点改在调用方提交点入队/交接处捕获并随 `PreparedCommit` 交子任务；`PreparedCommit::wait` 用该起点计算 elapsed 并按既有 `saturating_sub(io).saturating_sub(schedule)` 记 Queue。
  - `tests/diagnostics_wait_test.rs`：新增确定性回归 `commit_queue_wait_attributed_to_issuing_statement`；既有 6 个用例与断言一字未改。
- 未修改 `record_wait`/`wait_timing_start`/`current_wait_slot` 的 `try_with` 容错策略、公开诊断模型/字段/默认配置、SQL 结果/错误文本/SQLSTATE、WAL/页/文件/恢复格式、写闸门/隔离/组协议/提交终局语义；未新增依赖/feature/`println!`/`eprintln!`/身份证明机制/判定层/专用脚本/`evidence/`；`tests/*.rs` 仍为 206 个文件（未新增测试文件）。
- 本 Cycle 文件（本 Act Response）；未修改 Plan Context、同 change 其它文件、项目级产物（milestones、tasks、SNAPSHOT、模块条目、M/I/R、Issue、Runbook）、README、`formal/`/Lean worktree 或主仓库工作区。

### 与计划的偏差

- （现状变化）本 Cycle 的产品代码与测试实现由一个 act worker 完成，该 worker 的终端在提交 `5131c4e` 后、全量回归期间因基础设施中断失联（Agent 进程丢失），其自述与 transcript 不可得。因此编排者在 HEAD `5131c4e` 上独立重新取证：在修复前临时 worktree（`57d6c21`）重跑新增回归 RED、重跑 GREEN、跑 `cargo check --all-targets`，并在冻结树上持仓库级锁完成 19 批全量。影响：代码与测试的实际改动已由 `5131c4e` 固化（5 文件、+130/−28）并被上述取证覆盖；除下列非实质实现选择外未发现范围或验收偏差。
- （非实质实现选择，按 Plan「非实质选择留给 Act」）diagnostics helper 采用 `StatementStageScope`/`capture_statement_scope`/`with_statement_scope` 命名，`PreparedCommit` 携带 `queue_start: Option<Instant>`；新增回归放入既有 `tests/diagnostics_wait_test.rs` 不新增文件；既有 6 个用例与断言未改写。
- （按 Plan 记录的验证限制）组提交语句在修复前已有 prepare/decision 阶段的 `Queue>0`，公开 Summary 无等待计数/来源字段，无法用 `Queue>0` 区分成员等待归属，因此未新增组 `Queue>0` 用例；组修复由同一 facade helper 代码路径 + 既有组协议/取消回归 + Review 核对覆盖。

### 自检

- Gate 3 任务级 Review（`review › 清单` 任务级短表）：
  - 需求符合：T12 Targets 全部落地（diagnostics 捕获/恢复 helper、`commit_terminal_owned`、`commit_group`、`enqueue_commit_checked`/`PreparedCommit` Queue 起点捕获、新增回归）；`record_wait`/`wait_timing_start`/`current_wait_slot` 的 `try_with` 静默容错未改；公开诊断模型/配置/直写出口/持久化格式/事务与取消终局语义未改（M22/M13）；无计划外修改（`5131c4e` 仅 5 个计划 Target 文件）。
  - 测试：先行测试在修复前代码上观察 RED（失败点在行为断言 `Category::Queue > Duration::ZERO`，`Queue=0ns`，前置夹具已通过）；修复后 GREEN（整文件 7/0/0，连续 5 次一致）；既有断言未删改放宽；新增测试沿用既有 `diagnostics_wait_test.rs` 独立 TempDir 形态与 `--test-threads=1`，无 sleep/重试/固定随机种子判定。
  - 计划内/代码：无新增依赖/feature/直写出口/身份证明机制/判定层/专用脚本/`evidence/`；`src/` 无新增编译警告（`cargo check --all-targets` 退出 0，告警仅既有测试告警）；实现与 design D11 方案 A 一致（在调用方任务捕获、子任务 future 恢复作用域、Queue 起点前置捕获）。
- Gate 4 Verified Completion：T12 Test 与 Additional verification 均满足——RED/GREEN/`cargo check --all-targets` 已实跑；最终树在仓库级排他锁下完成 19 批 M19 全量（3252 passed / 0 failed / 3 ignored，覆盖对账 missing/extra/duplicate 全 0）；T12 Additional verification 要求的同根因出现点分类与收尾同步清单见下。
- 同根因出现点分类（T12 Additional verification）：
  - **已复现并修复**：`src/transaction/manager.rs` `commit_terminal_owned` 的 `tokio::spawn`（提交终局子任务）——本 change 自身引入的回归点（修复前 `commit_wait_classes_present` 失败、`Queue=0ns`）。
  - **已确认同根因、同一 helper 一并修复**：`src/transaction/group.rs` `commit_group` 决议后 detached spawn 内的成员提交（`current_wait_slot()`/`wait_timing_start()` 因无 task-local 得 `None`，成员终局等待统计此前静默丢失）。
  - **待确认既有观察项、不在 T12 范围、不改**：`src/executor/alter_table.rs` 四处 detached spawn（目录写/改名，子任务页读 `PageReadTimer` 无绑定）、`src/executor/data_scan.rs` 预取 spawn（opt-in，默认关闭）。
  - **不适用**：其余不涉及跨任务阶段绑定的路径。
- 遗留 Minor：无（未发现需要修复的 Critical/Important 问题，无待处理的 Minor）；验证限制（组路径无独立 `Queue>0` 用例）已记录，不构成 Acceptance gap。
- 最终全量前后 `git status --short` 核对：执行时 HEAD `5131c4e`、树冻结且干净；全量期间未修改树，完成后仅写入并提交本 Cycle 文件 Act Response。

### 验证

环境/约定：所有 cargo 调用 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`（RED 另指定 `CARGO_TARGET_DIR`），`-- --test-threads=1 < /dev/null`，目标/批次严格串行（M19）。

- 先行 RED（在修复前代码上观察；临时 worktree，HEAD `57d6c21` = 修复提交父提交，仅放入新增测试文件，未改产品代码；观察后 `git worktree remove --force` 删除，主 worktree 树未改动）：
  - 命令：`CARGO_TARGET_DIR=<MS70 worktree>/target CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --test diagnostics_wait_test commit_queue_wait_attributed_to_issuing_statement -- --exact --test-threads=1 < /dev/null`
  - 结果：退出 **101**，`test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 6 filtered out`。
  - 失败点：`tests/diagnostics_wait_test.rs:157:5` — `the commit terminal task attributes its flush wait to the issuing statement: WaitTotals { by_category: [162.33µs, 1.936µs, 0ns, 4.643886ms, 19.147µs], pages: 0 }`；`Category::Queue` 为 `0ns`（索引 2 = Queue；Compute/Lock/Io/Schedule 正常）。前置断言（`summaries.len()==1`、`Wal commit count==1`）已通过，失败在 `Queue > Duration::ZERO` 行为断言，不是夹具未命中。
- 修复后 GREEN 与定向验证（HEAD `5131c4e`）：
  - `cargo test --test diagnostics_wait_test -- --test-threads=1 < /dev/null` 退出 0：`ok. 7 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out`（连续 5 次运行结果完全一致，无偶发）。7 个用例含既有 `commit_wait_classes_present`（原失败，现 GREEN）与新增 `commit_queue_wait_attributed_to_issuing_statement`。
  - `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo check --all-targets` 退出 **0**：告警仅既有测试告警（`caller_operation_test` 2 条、`wal_pair_integrity_test` 1 条、`open_ok` 未使用、`Child`/`Write` 未使用导入），`src/` 无告警。
- 最终树 M19 分批全量（收尾 WHOLE-SUITE 档）：
  - 全量验证：直接获得锁；结果 19 批全部退出码 0、failed 全 0（3252 passed / 0 failed / 3 ignored）。
  - 取锁：`exec 9>"$(git rev-parse --git-common-dir)/full-test.lock"; flock 9`；锁路径 `/home/daivy/projects/RTsql/.git/full-test.lock`；**直接获得锁**（`flock -n` 首次成功）；从 B00 前持有到 B18 结束，脚本退出时自动释放；锁未写入工作区/版本库/Evidence。
  - 现场：执行时 HEAD = `5131c4edbeb317a65e345930d31ea4441d8dc50b`，`git status --short` 为空（树已冻结）。
  - 分批：执行时 `ls tests/*.rs | sort` = **206** 个文件 ⇒ `B=ceil(206/12)=18`，前 `B×12−N=10` 批各 11 目标、后 8 批各 12 目标，`--lib --bins` 单独成批 = **19 批**；共 **208 个测试目标**、**208 条 `test result:` 摘要行**（206 文件各 1 条 + lib 1 条 + bin 1 条）。每批一次独立 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test … -- --test-threads=1 < /dev/null`，批间严格串行，无过滤全量调用、无默认并行度、无跳批。

| 批 | 退出码 | passed/failed/ignored | 目标 |
|---|---|---|---|
| B00 | 0 | 666/0/1 | `--lib --bins`（lib 666/0/1 + bin 0/0/0） |
| B01 | 0 | 146/0/0 | add_column_constraint, aggregate_extension, aggregate_output_shape, aggregate, alter_constraint_evolution, alter_table, attach_session, auto_increment, backup_cli, backup, btree_merge |
| B02 | 0 | 97/0/0 | btree_scale, btree_split, btree, busy_timeout, cache_perf, caller_operation, caller_operation_tx, catalog_bounded_read, catalog_durability, chain_join, check_command |
| B03 | 0 | 265/0/2 | checkpoint_command, checkpoint_redo_reduction, checkpoint_skip, checkpoint, cli_main_profiling, cli_session, cli, commit_cancellation, commit_failure, composite_index_lifecycle, composite_index_runtime |
| B04 | 0 | 149/0/0 | concurrent, connection_limit, constraint_enforcement, cross_db_dml, cross_db_query, crypto_off_build, ctas, cte, data_page_bounded_read, database_file_lock, datetime_function |
| B05 | 0 | 130/0/0 | datetime_type, ddl_catalog_transactional, ddl_crash_recovery, ddl_layout_publication, ddl_rewrite_consistency, decimal_blob, default_concurrency, default_declaration, default_isolation, default_precheck, derived_scan_alias |
| B06 | 0 | 146/0/0 | diagnostics_comparison, diagnostics_facade, diagnostics_statement, diagnostics_wait, dml_tombstone_abandon_window, dml_tx_id, drop_persistence, drop_table_free, e2e, encryption, executor |
| B07 | 0 | 161/0/0 | explain, explicit_tx, expression_e2e, file_header, file_storage_io, foreign_key, free_page_lifecycle, full_table_dml, gc, group_by_expr, group_commit_protocol |
| B08 | 0 | 68/0/0 | group_recovery, group_statement_matrix, group_tx_session, hash_join_build_side, import_input_surface, index_key_encoding_evaluation, index_manager, index_page_ownership_stack_overflow, index_page_ownership, index_range_routing, index_read_bounded_read |
| B09 | 0 | 112/0/0 | index_write_atomicity, insert_column_list, insert_select, isolation_level, join_output_resolution, join_reorder, join, key_type_conformance, keyless_eq_routing, keyless_row, legacy_compat |
| B10 | 0 | 66/0/0 | library_dump_restore, limit, memory_db, ms53_allocator_measure, ms53_copy_measure, mvcc_abort, mvcc_commit, mvcc_record, mvcc_tombstone_visibility, nested_loop_join, network_protocol |
| B11 | 0 | 134/0/0 | network_server, no_from_select, non_int_pk_persistence, non_int_pk_recovery, non_int_primary_key, non_int_secondary_index, non_int_unique_constraint, order_by_alias_sort, outer_join, overflow_page, param_binding, parser |
| B12 | 0 | 248/0/0 | pg_extended, pg_integration, pg_messages, pg_protocol, pipeline, plan_cache, plan_exec, planner, predicate, prefetch, prepared_statement, projection_expression |
| B13 | 0 | 116/0/0 | projection, pushdown, query_memory, readonly_session, recovery_bounded_read, recovery_committed_tombstone, recovery_e2e, recovery_error_surface, recovery_replay_convergence, recovery_tail_persistence, recovery, recovery_unfinished_transaction |
| B14 | 0 | 135/0/0 | recovery_wal_convergence, recursive_differential, recursive_query, release_durability_precondition, release_path_bounded_read, rename_table, result_consumption, runtime, scalar_function, scalar_subquery_comparison, schema_persistence, secondary_index_equality |
| B15 | 0 | 174/0/0 | secondary_index, select_distinct, self_join, serializable_isolation, serve, session_lifecycle, set_operations, single_writer_guard, sort_merge_join, sort, sql_differential, statement_cancellation |
| B16 | 0 | 163/0/0 | storage, string_index_runtime, string_index_sql, string_secondary_index, structural_property, subquery_alias_binding, subquery, subset_insert, sync_loader, system_table, table_alias_resolution, table_manager |
| B17 | 0 | 168/0/0 | table_statistics, truncate, tx_statement, typed_api, typed_batch_write, update_expression, update_index_maintenance, upsert, value, version_chain, view, visibility |
| B18 | 0 | 108/0/0 | wal_auto_checkpoint, wal_buffer, wal_handle, wal_integration, wal_pair_integrity, wal_record, wal_recovery_large, wal_writer, window_function, write_failure_state, write_path_slot_bounds, write_type_conformance |

- 合计：19 批全部退出码 0、failed 全 0 ⇒ **3252 passed / 0 failed / 3 ignored**。
- 3 个 ignored 的来源：lib 的 `storage::file_storage::tests::contiguous_dirty_page_write_measure`（长期 `#[ignore]`，五次打印已记在 Iteration 000 执行记录）+ `cli_test` 的 `calibration_recovery_time`、`diagnostic_wal_parse`（长期 `#[ignore]`）。
- 覆盖对账：执行时实际文件集合 206 个，按字典序切分每个文件目标恰好一次 ⇒ **missing 0 / extra 0 / duplicate 0**；执行前后 `ls tests/*.rs | sort` 一致；全量期间树未修改（完成后仅写入本 Cycle Act Response）。
- 与修复前对照（Iteration 004 / Cycle 000 Act Response 的 B00–B05 记录：666/0/1、146/0/0、97/0/0、265/0/2、149/0/0、130/0/0）：逐批计数完全一致 ⇒ 本次修复未改变既有目标的行为。两棵树之间除 Iteration 005 实现（`4d57bf9`）与本修复（`5131c4e`）外内容相同，且这两者均未在 B00–B05 的目标内新增用例。
- B06 差异：修复前 `diagnostics_wait_test` 为 5 passed / 1 failed（`Queue=0ns`、退出 101），修复后 7 passed / 0 failed ⇒ 既有断言转绿 + **+1 个新增回归用例**；本次全量合计与修复前口径的差额即 **+1**。
- 旧基线（2026-12-07 收尾全量 3077/0/3、200 目标）已被 MS69/MS70 新增目标与用例作废，**不作判据**（M19 Runbook「基线失效的处理」）。

### 收尾同步清单

（T12 / T10 收尾草案，基于最终全量通过的树冻结生成；交 docs-maintainer / Recorder，Act 只记录，不执行）

- 模块条目（边界变化）：`MOD01-database`、`MOD02-pipeline`、`MOD05-storage`、`MOD06-transaction`、`MOD07-wal`、`MOD08-diagnostics`（design D9 + D11：MOD08 记「等待/阶段采集归属跨提交终局子任务保持」「M22 门面作用域恢复」「无新增直写出口/字段」；MOD01/MOD06/MOD07 记提交终局/组提交成员任务等待与页读归属、Queue 起点在提交点捕获；MOD02/MOD05 核对无变化）。
- MS70 milestone：建议在本次 19 批全 0 failed 且各 Iteration accepted 后置 `completed`（附最终计数 3252/0/3、19 批）。
- README 中英文：`82780b2`/`b92e4b2` 已同步的 close 锁与提交合同**保持不变**；本次无新增 SQL/错误文本/SQLSTATE/格式/API 变化，诊断归属属观察面，无需新增 README 条目。
- Issue 指针：本次回归已由 Recorder 登记为 **ISS116**（主指针 M23 → 本 change 追加的修复 Iteration = Iteration 006），随本 change 合入 master 后关闭；原 ISS88/89/90/92/93/94/102/109/113 同批处置。

### Experience Candidates

None（未发现新的可复用 Runbook 流程；本次回归已由 Recorder 登记为 ISS116，无新增 Issue 候选）。

### 未解决问题

无阻塞项。`alter_table` 四处 detached spawn 与 `data_scan` 预取 spawn 两处同根因既有观察项不在 T12 范围，保持原分类不改，留待 Plan/Recorder 后续承载；组路径因公开 Summary 无等待计数/来源字段未新增 `Queue>0` 用例（由同一 helper 代码路径 + 既有组协议/取消回归 + Review 核对覆盖）。收尾同步清单待 docs-maintainer / Recorder 按用户指令执行。

## Plan Review

- Review Result: accepted

**Findings**

- F1（T12 实现与 design D11 方案 A / testing 计时约束逐项一致；偏差原因：无实质偏差，helper 命名、字段名与回归落点属 Plan 授权的非实质实现选择，非 Plan 遗漏/错误、非 Act 偏离）：
  - `src/diagnostics.rs:861-885`：新增 crate 私有不透明句柄 `StatementStageScope(Arc<Mutex<StageStack>>)`（tuple 字段私有）与 `capture_statement_scope()`/`with_statement_scope()`；捕获经 `STATEMENT_STAGES.try_with` 克隆句柄，无绑定/采集关闭返回 `None`；恢复分支以 `STATEMENT_STAGES.scope(scope.0, future).await` 绑定同一任务阶段栈，`None` 分支原样 await；`STATEMENT_STAGES`/`StageStack` 仍保持私有；`record_wait`/`wait_timing_start`/`current_wait_slot`/`PageReadTimer` 及 `try_with` 静默容错一字未改；公开诊断类型/字段/默认配置未变。
  - `src/transaction/manager.rs:480-505`：`commit_terminal_owned` 在调用方任务、`tokio::spawn` 前捕获 `statement_scope`，整个终局子任务 future（`prepared.wait` → `finish_commit_terminal` → `release_terminal_if_cleared` → `drop(session_guard)` → `result_tx.send`）以 `with_statement_scope` 包裹；提交点原子段（`enqueue_commit_checked`）、`mark_committing`、`tx.disarm()`、`session_gate` 覆盖、暂停点、终局分类/错误面与 oneshot 协议不变（diff 仅捕获/包裹与缩进）。
  - `src/transaction/group.rs:404-422`：`commit_group` 在决议持久、全员 `mark_group_committed_terminal` 之后、detached spawn 前捕获 scope，整个成员循环（`commit_member` ×N 与主库 pending 注销）在 `with_statement_scope` 内；组协议、unwind、收敛与 pending 保留语义不变。`commit_with_participants` 在 `commit` 阶段仍 open 时等待 `wait_group_members_resolved_for_group`（`src/database.rs:1462`），正常收敛路径下成员终局等待写入发起语句的 `commit` 阶段；迟到/取消路径按 F2 丢弃。
  - `src/wal/buffer.rs:254-276,571-596`：`enqueue_commit_checked` 在 `flush_gate` 临界区内、记录入队后取 `notified_at`，仅当 `slot.is_some()`（采集打开且有语句绑定）时设 `queue_start: Option<Instant>`；`PreparedCommit` 携带该字段；`PreparedCommit::wait` 删除子任务内 `wait_timing_start()` 起点，改用 `self.queue_start` 的 elapsed，并按既有 `saturating_sub(io).saturating_sub(schedule)` 扣减 `slot.last_flush(self.stage_id)` 的 Io/Schedule 后 `record_wait(Category::Queue, queue)`；`slot=None` 时 `queue_start=None`，不取起点、不计时、不产生伪记录。
- F2（作用域恢复时序与迟到记录安全独立核对通过）：语句正常结束或 `StatementScope` 丢弃时，`StageStack::finish`（`src/diagnostics.rs:759-762`）清空 `open` 并取走 `root_children`，已形成摘要的阶段 `StageNode` 在 `close_stage` 时已拷贝 waits。子任务迟到执行时，`record_wait`/`record_page_read` 只见空 `open`，写入 `ROOT_STAGE_ID` 槽（`bucket_mut`）或随 `Arc` 释放丢弃，不进入任何阶段/摘要、不污染已形成摘要；子任务不调用 `open_stage`/`close_stage`（全仓调用点仅 `database.rs`、`pipeline.rs`、`StageTimer` 均在语句任务内），不会触发 `debug_assert_eq!(open.name, name)`；`Arc` 持有保证不悬垂、不 panic。`StatementScope::record` 先释放 `StageStack` 锁再调 `session.record_statement`，无锁序反转。
- F3（Queue 计时语义独立核对通过）：起点为提交点入队/交接处（`notified_at` 位于入队后、waiter 登记与 `pending_tx.send` 前，且与 `CommitWaiter.notified_at` 同值，Schedule 计算沿用同一基准），覆盖真实入队到通知唤醒的等待，避免子任务首次 poll 前 `Notify` permit 已存导致 elapsed≈0；Io/Schedule 通过 `last_flush` 扣减一次，不重复计入 Queue；`elapsed.saturating_sub(io).saturating_sub(schedule)` 与类别语义保持（`Schedule <= wait_total` 不变）。全仓 `record_wait(Category::Queue, …)` 仅此一处（`src/wal/buffer.rs:595`），父任务侧仅在 `commit_with_tables` 路径的 `append_and_wait_checked` 内记 Lock（`record_wait(Category::Lock, …)`），无父子重复记 Queue。`flush_locked` 粘性失败分支无 `record_flush` 时 `last_flush=None` 按 0 扣减（既有失败路径语义，`record_wait` 容错未改）。
- F4（M13/M22 与范围边界核对通过；偏差原因：无）：新增/持有锁仅为 `StageStack`/`WaitSlot` 既有短同步临界区，无 `std::sync::Mutex` 跨 `.await`，锁序 `StageStack → WaitSlot` 不变，无新全局锁；无新增 `println!`/`eprintln!`/直写出口、依赖/feature、身份证明机制、判定层、专用脚本或 `evidence/`；`StatementStageScope` 为 `pub(crate)`，不构成公开 API/诊断模型变化。`git diff --name-only 57d6c21..5131c4e` 恰为 5 个计划 Target 文件（`src/diagnostics.rs`、`src/transaction/{manager,group}.rs`、`src/wal/buffer.rs`、`tests/diagnostics_wait_test.rs`，+130/−28）；`57d6c21..73cc927` 仅追加 `5131c4e` 与本 Cycle 文件（`73cc927`，Act Response +101）；`tests/diagnostics_wait_test.rs` 为 +58/−0（仅新增 `commit_queue_wait_attributed_to_issuing_statement` 与注释，既有 6 用例与断言零删除/零修改）；`ls tests/*.rs | wc -l`=206（未新增测试文件）；未改项目级产物/README/Runbook/Issue/`formal/`/主仓库工作区，写入前工作区干净（HEAD `73cc927`）。
- F5（验证与过程事实核对；偏差原因归类：验证限制属 Plan 既有记录，过程事实属现状变化（基础设施中断），非 Plan 遗漏/错误、非 Act 偏离）：
  - RED/GREEN 沿用 Act Response：编排者在临时 worktree（修复前父提交 `57d6c21` + 仅新增测试文件）独立复跑新增用例退出 **101**、`0 passed; 1 failed; 0 ignored; 6 filtered out`，失败点 `tests/diagnostics_wait_test.rs:157:5` 且 `WaitTotals.by_category[2]`（Queue）=`0ns`，前置夹具/摘要计数断言通过；修复后整文件连续 5 次退出 0、`7 passed; 0 failed; 0 ignored`。本 Review 独立复跑（`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`，逐目标独立、`--test-threads=1 < /dev/null`、批间严格串行）：`diagnostics_wait_test` 7/0/0、`commit_cancellation_test` 1/0/0、`commit_failure_test` 9/0/0、`group_commit_protocol_test` 10/0/0、`group_tx_session_test` 9/0/0、`diagnostics_facade_test` 10/0/0、`diagnostics_statement_test` 14/0/0、`diagnostics_comparison_test` 8/0/0，全部退出 0，合计 **68 passed / 0 failed / 0 ignored**。
  - 新增用例断言强度核对：`AffectedRows(1)`、摘要数 1、`Wal/commit` 阶段 `count==1` 且 `Queue>ZERO`、仅 `Wal/commit` 阶段有正 Queue、随后 `SELECT id FROM t == [[Int(1)]]`、摘要数 2、查询摘要无 `commit` 阶段且全部阶段 `wait_total()==ZERO`；独立 `tempdir`、无 sleep/重复/平均/随机种子，符合 Plan。
  - A2 全量沿用 Act Response：冻结树 HEAD `5131c4e`（`git status --short` 空）下直接获得 `/home/daivy/projects/RTsql/.git/full-test.lock` 排他锁，按 `ls tests/*.rs | sort` N=206 分 19 批（前 10 批 11 目标、后 8 批 12 目标 + `--lib --bins` 单独批），逐批退出 0、failed 0，合计 **3252 passed / 0 failed / 3 ignored**（208 目标 / 208 条 `test result:` 行；覆盖对账 missing/extra/duplicate 全 0；B00–B05 与修复前一致，B06 由 5/1 变 7/0，差额 +1 与新增用例一致）；本次 Review 不重跑 19 批全量，算术/覆盖一致性核对无矛盾。`cargo check --all-targets` 沿用 Act 结论（退出 0，仅既有测试告警，`src/` 无告警；覆盖未变），本 Review 未重跑。
  - 过程事实：实现 worker 在提交 `5131c4e` 后失联，其自述/transcript 不可得；RED/GREEN、`cargo check --all-targets` 与 19 批全量由编排者在 `5131c4e` 上独立重取并写入 Act Response。因代码/测试已固化于可复核提交、本 Review 独立读 diff 并复跑 8 个定向目标全部一致、全量逐批计数可核对，该现状变化不影响本次结论效力；仅无法追溯该 worker 的中间记录，不构成 Acceptance Gap。
  - 已记录的限制（非阻塞）：组路径无独立 `Queue>0` 用例（公开 Summary 无等待计数/来源字段，修复前组语句已有 prep/decision Queue>0；由同一 helper 代码路径 + 上述组协议/取消/提交失败回归 + 静态核对覆盖）；`tests/diagnostics_wait_test.rs:8-9` 既有注释与 M19 串行不一致属既有 ISS104 范围（相对基点未改）；`alter_table.rs` 四处 detached spawn 与 `data_scan.rs` 预取 spawn 属范围外既有观察项（不改、不扩），维持 Plan 分类，不构成 A1–A3 缺口或本次阻塞 finding。
- F6（Acceptance 逐条闭合）：
  - **A1 满足**：既有 `commit_wait_classes_present` 断言未改且 GREEN；新增 `commit_queue_wait_attributed_to_issuing_statement` 修复前 RED（Queue=0ns）/修复后 GREEN；整文件 7/0/0；提交终局子任务内 Queue 与页读/失败清理等待经恢复作用域归属发起语句 `commit` 阶段且不泄漏至随后查询（新增用例完整断言）；Queue 起点在提交点捕获（F3）；group spawn 经同一 helper 恢复归属（F1，无绑定调用返回 `None`）；`record_wait` 容错/既有断言/公开模型/SQL 结果/错误文本/SQLSTATE 不变；受影响回归与 `cargo check --all-targets` 通过；同根因出现点分类记录完整（Act Response 分类与本 Review 核对一致）。
  - **A2 满足**：最终树 `5131c4e` 冻结后在仓库级锁下完成 19 批 M19 全量，逐批退出 0 / failed 0，覆盖对账全 0，无过滤全量/默认并行度/跳批，全量后仅写本 Cycle Act Response（F5）。
  - **A3 满足**：收尾同步清单以最终全量通过树产出（MOD01/02/05/06/07/08、MS70 状态建议含计数 3252/0/3 与 19 批、README 沿用 `82780b2`/`b92e4b2` 合同核对、Issue 指针含原 ISS88/89/90/92/93/94/102/109/113 与 ISS116）；未修改项目级产物/Issue/README/Runbook（Act Response 明确交由 docs-maintainer/Recorder 执行）。

**Acceptance Gaps**

- 无（None）。A1、A2、A3 均满足；F5 记录的验证限制与范围外既有观察项均不阻塞 Acceptance，无需当前 Cycle 修复。

**Evidence**

- 现场：worktree `/home/daivy/projects/RTsql-changes/2026-12-21-ms70-transaction-durability-cancellation`，分支 `changes/2026-12-21-ms70-transaction-durability-cancellation`，HEAD `73cc927`，change 基点 `8b587c4`；本 Review 写入前 `git status --short` 空；`ls tests/*.rs | wc -l` = 206。
- 提交与 diff：`git diff --name-only 57d6c21..5131c4e` = 5 个 Target 文件；`git diff --numstat 57d6c21..5131c4e -- tests/diagnostics_wait_test.rs` = `58 0`；`git show --stat 5131c4e` = 5 files +130/−28；`git diff --name-only 57d6c21..73cc927` = 上述 5 文件 + `iterations/006-diagnostics-wait-attribution/000-initial.md`；`git show --stat 73cc927` = 本 Cycle 文件 +101。
- 源码核对点：`src/diagnostics.rs:861-885,759-762,504-520,1068-1105`；`src/transaction/manager.rs:430-505`；`src/transaction/group.rs:206-291,340-425`；`src/wal/buffer.rs:210-294,465-596`；`src/database.rs:1435-1480`；`tests/diagnostics_wait_test.rs:135-185`。
- 本次 Review 实跑（`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`，逐目标独立、`--test-threads=1 < /dev/null`、串行、未取全量锁）：`diagnostics_wait_test` 7/0/0、`commit_cancellation_test` 1/0/0、`commit_failure_test` 9/0/0、`group_commit_protocol_test` 10/0/0、`group_tx_session_test` 9/0/0、`diagnostics_facade_test` 10/0/0、`diagnostics_statement_test` 14/0/0、`diagnostics_comparison_test` 8/0/0；全部退出 0，合计 68 passed / 0 failed / 0 ignored。
- 沿用 Act Response 未失效结论（编排者在 `5131c4e` 上独立重取）：RED 退出 101（0/1/0，`tests/diagnostics_wait_test.rs:157:5`，Queue=0ns）、GREEN 整文件连续 5 次 7/0/0、`cargo check --all-targets` 退出 0（仅既有测试告警）、冻结树 19 批 M19 全量 3252/0/3（逐批表见 Act Response「验证」节）、覆盖对账 missing/extra/duplicate 全 0。
- 计划产物与规范：本 Cycle Plan Context/Act Response 未改写；`design.md` D11、`proposal.md` R10/S16、`tasks.md` T12/Iteration 006、M13/M19/M22/M23/M24。

**Follow-up Decision**

判 **`accepted`**：T12 实现与 design D11 方案 A/testing 约束一致，A1/A2/A3 均满足且无未关闭 Acceptance Gap，无范围外已复现实质缺陷，无需当前 Cycle 修复、无需 rework/replan、无需新专家咨询（无新的领域判断分叉，沿用 D11 已核对 M24 结论）。当前 Iteration 006 完成；其最终全量结果同时满足 Iteration 004 T10 的恢复条件（T10 的完成以本 Iteration 最终全量结果为准），Iteration 004 A2 缺口据此关闭（不重写已交接的 Iteration 004 Cycle 文件，状态同步交 docs-maintainer）。按命令红线不调用其它技能、不归档 change、不修改项目级产物；本次 Review 仅写入本 Cycle 文件并提交。

**Next Cycle**

None

**Next Iteration**

None

