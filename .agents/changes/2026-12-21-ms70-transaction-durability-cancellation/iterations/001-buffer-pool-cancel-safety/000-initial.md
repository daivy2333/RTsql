# Iteration 001 / Cycle 000: BufferPool 写盘取消安全（ISS89）

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T3
- Inherited scope: proposal R3（ISS89 BufferPool 取消安全）、R8 中兼容/受影响回归/无格式与依赖变更部分；design D4（采纳 backend 方向 + testing 取消夹具的既有设计结论，已记录前提与被替代方案）；ISS89 静态路径核对；Iteration 000（T1/T2 已最终 accepted，A3 由 Iteration 005 关闭）与 Iteration 005（T11/ISS109 已 accepted）交付结果作为当前起点；当前 `tests/*.rs` N=205。
- Excluded scope: 事务/WAL/提交/失败/取消终局（Iteration 000/002/003 及已接受 Iteration 005）；BufferPool 接口重设计、页格式/文件格式/WAL 格式变更或 `AsyncStorage` trait 必需语义变更；驱逐策略与性能优化；`close` 文件锁文档/最终 M19 全量（Iteration 004）；`formal/`、Lean change worktree、主仓库工作区、项目级产物（milestones、全局 tasks、模块条目、M/I/R/SNAPSHOT、Issue、README、Runbook）；新增依赖、身份证明机制、判定层、专用脚本、`evidence/`。

**Applicable M**

- M13（异步执行原则）：async 路径不持 `std::sync::Mutex` 跨 `.await`；闭包内禁止 `.await`（FnOnce 非 async 编译期强制）；BufferPool 闭包内禁止递归调用其他 BufferPool 方法；BTree 写操作通过 `BTree::from_root()` + `spawn_blocking` 隔离。
- M19（全量测试分批执行约束）：全量回归验证 SHALL 分批执行：测试目标（`--lib`/`--bins` 与各集成测试文件）按确定性顺序分组，每组一次独立的 `cargo test … --test … -- --test-threads=1` 调用，批间顺序执行、同一时刻只有一批在跑；SHALL NOT 用一次无目标过滤的全量调用跑完（无论串行还是默认并行度），SHALL NOT 用默认并行度跑任何全量批次。批大小按机器能力调整（经验值 8–12 个目标/批）；分组顺序固定（如目标名字典序），保证覆盖可核对、不重不漏。单次目标验证（`--test <name>`、单独 `--lib` 等非分批运行）同样使用 `--test-threads=1` 串行执行；SHALL NOT 用默认并行度跑任何测试调用（含单元测试与定向运行）。新增测试 SHALL 保持「单用例自带独立 TempDir 现场」形态，不依赖并行度，也不得引入对执行顺序、并发度或批次边界的假设。验证记录中的全量结论 SHALL 注明分批执行方式并保留各批的 passed/failed 计数；全量 Gate 等价于「全部批次各自 0 failed」，缺一批不得声明全量通过。
- M20（范围外缺陷的承载闭环约束）：实施或探索中发现的、当前 change 范围外的实质缺陷，SHALL 走完整承载闭环——登记 Issue（`experience-recorder`）→ 建 change（`plan`）→ 实施修复（`act`）→ 收尾（`docs-maintainer`）；SHALL NOT 只做等级分类（严重度、优先级）后搁置。等级分类只决定承载顺序与排期，不构成处置结论；缺陷不因等级低而免于承载。承载落点按缺陷所在层确定：落在存储/索引层的由存储域后续 change 承载，落在 DDL 目录面的由 DDL 目录面的后续 change 承载；与哪一里程碑相邻排期由 `milestone-planner` 统一裁定。发现方只报告与移交，不在当前 change 内扩范围修复；当前 change 的验收面只覆盖本 change 范围内的行为。适用边界：本条为人工/常规流程的基线；autopilot goal 驱动自动调度下同一批实施产出的实质缺陷改由当前 change 追加 Iteration 就地承载，见 M23。
- M22（模块向统一诊断报告信息的接口约定）：统一门面：诊断经单一门面模块（`rtsql::diagnostics`）收发；各模块不得新增 `eprintln!`/`println!` 直写出口。数据模型：`Record` / `StageSample` / `StageStat` / `TraceSample` / `Summary` / `WaitTotals`，分事件记录与性能统计两类；`Severity`（Info / Warn / Error）与 `Category`（Compute / Lock / Queue / Io / Schedule）。采集接线：语句阶段树走 task-local 阶段栈（`with_statement_stages` / `open_stage` / `close_stage` / `record_stage`），等待走等待槽（`WaitSlot` / `FlushWait` / `record_wait` / `record_page_read`，文件页读经 `PageReadTimer` 的 Drop 记账）；会话槽 `Diagnostics` 独占配置下发与摘要环形保留，`StatementScope` 在语句结束时按成功 / 失败 / 取消三种结局收口；渲染单点 `render(summary, detail)`。职责边界：模块产生自身事件与统计（模块自己持有阶段语义）；门面独占配置（详细程度 / 观察类别 / 采集内容三项独立配置）、跨异步上下文关联与输出限量；诊断只观察，不改变 SQL 结果、错误文本与 SQLSTATE。「用户可见 stderr 告警」的有无变化属行为变化，SHALL 由承载 change 的 proposal 与 design 明示，不得借诊断名义静默吸收。错误继续走 `Result` 返回值（错误不是诊断事件）；SQLSTATE 三源分类不变。
- M23（自动调度中途缺陷的就地承载约束）：适用边界与 M20 互补：人工/常规流程的缺陷承载按 M20 闭环，默认直接执行与最小成本进入路径按公共规则 › 默认工作模式；本条只覆盖 `autopilot` 接收 goal 指令推进 change 规划与实施期间中途发现的实质缺陷（Act/Plan 记录的 Issue 候选；实质缺陷界定沿用公共规则 › 实质问题，与 M20 同一口径）。goal 注入的授权（公共规则 › 路由）覆盖「登记 Issue」的用户指令环节：此类缺陷由 `experience-recorder` 直接登记，不等用户单独指令。登记后不为该缺陷另建 change、不推回路线重排；由 `plan` 在当前 change 的 Iteration Map 追加一轮新 Iteration 承载修复——发现后追加，不预建；`autopilot` 按正常状态路由推进该 Iteration 至 Review accepted，随后进入正常收尾。缺陷超出该承载方式（需新需求裁定、修改已批准 Acceptance 或扩大 goal 范围）时，子代理停止并回报用户决定，不自动扩权。
- M24（领域判断分叉的专家决策路径）：遇到需要领域判断的分叉（语义选择、契约形式、模型结构、验证策略、对齐方式、工具取舍等）时不上问用户，改为按 `plan` 技能的 `references/expert-consultation.md` 咨询对应只读专家，采用专家建议作为决策依据；调用方（规划、实施、评审角色）负责核实建议、作出决定，并把所选方案、理由与被替代方案记录进其既有产物（design、Task Definition、Review Findings 或 Act Response）。专家映射沿用该引用文件的默认表与项目覆盖规则，模块级形式化验证用 `lean` 专家。专家只返回建议，不修改项目文件、不推进流程；专家未返回有效结果时按对应技能正文自行判断，并在产物中标注未咨询及原因。仍然停下回报用户的只有四类：扩大 goal 范围、不可逆操作或数据迁移、修改已批准 Acceptance、触及跨模块公共面且确需用户拍板。本条把公共规则 › 行为约束「多种解释会改变结果时请求用户决定」在领域判断类场景中具体化为转交专家，而不是上问用户。

**Objective**

实现 ISS89（R3/S5）：`BufferPool` 的 `flush_all`、`flush_pages`、`flush_all_except`、`evict_one` 及 `get_page` 写回路径的写盘 future 被取消（drop/abort）时，不丢失脏状态与驱逐候选、不让在途旧写与后续新写并发覆盖最新页字节、不卡驱逐；`clock_hand` 同步化且不在 `.await` 期间持有；写失败与取消的页状态恢复一致；取消完成后后续 flush 能写出最新字节；`AsyncStorage` trait 必需语义、页/WAL/文件格式与既有 BufferPool 行为保持，受影响回归按 M19 分批通过。

**Investigation Facts**

- Starting point: 本 worktree `/home/daivy/projects/RTsql-changes/2026-12-21-ms70-transaction-durability-cancellation`，分支 `changes/2026-12-21-ms70-transaction-durability-cancellation`，HEAD `4d57bf9`（Iteration 005 T11 accepted；`ls tests/*.rs` = 205；工作区干净）。Iteration 000（T1/T2）最终接受与 A3 关闭记录见 `iterations/000-durable-outcome-contract/000-initial.md` Plan Review 追加项；Iteration 005 Plan Review 判 accepted；Iteration 001 与 Iteration 000/005 无实现依赖（D4 故障域独立，按计划顺序最后展开），其启动无需等待其它代码改动。
- Current-State Evidence（HEAD `4d57bf9` 实读源码；revision 仅定位现场）：
  - `src/storage/buffer_pool.rs:45`：`clock_hand: RwLock<Vec<PageId>>`（tokio RwLock）。`get_page`（`:96-140`）容量满时调 `evict_one`（`:126`），插入后 `self.clock_hand.write().await.push(page_id)`（`:135`）；`free_page`（`:556-563`）删除映射后 `clock_hand.write().await.retain(...)` 再 await `storage.free_page`；`evict_one`（`:169-250`）入口 `let mut clock_hand = self.clock_hand.write().await;`（`:170`）并在写盘 await 期间一直持有该锁——当前违反「不跨 await 持锁」的取消安全目标且写盘阻塞会阻塞 `get_page`/`free_page` 的 clock 操作。
  - `src/storage/buffer_pool.rs:51-59` `claim_dirty_for_write(frame)`：帧锁内若 `write_in_flight || !dirty` 返回 `None`；否则克隆页、置 `write_in_flight = true`、`dirty = false`，无完成归属。`PageFrame`（`src/storage/page_frame.rs:7-25`）字段 `page`/`dirty`/`ref_count`/`clock_bit`/`write_in_flight` 均 `pub`；`PageGuard::new`（`:53-60`）`ref_count += 1`、`clock_bit = true`，`PageGuard::modify_page`（`:92-98`）置 `dirty = true`，`Drop`（`:103-105`）`ref_count -= 1`（短同步锁，无 await）。
  - `flush_all`（`:259-286`）：遍历 `pages` 用 `claim_dirty_for_write` 收集 `Vec<(PageId, Page)>` 后调 `flush_claimed`。`flush_pages`（`:297-315`）：逐页 claim → await `storage.write_page(page_id, &page)`，`Err` 时 `restore_dirty_from(&[(page_id, page)], 0)` 并返回，`Ok` 后 `finish_write_in_flight(page_id, true)`。`flush_all_except`（`:321-338`）：过滤 exclude 后同 `flush_all` 两阶段。`flush_claimed`（`:341-385`）：按 PageId 排序、切相邻页号差 1 的最大连续段，段长 ≥2 调 `storage.write_page_run(pages)`、否则 `storage.write_page`；`Err` 时 `restore_dirty_from(&claimed, start)`（失败段含未单独返回页及后续未尝试页统一恢复），否则对段内页 `finish_write_in_flight(true)`。`restore_dirty_from`（`:284-290`）与 `finish_write_in_flight`（`:292-299`）只在正常返回路径调用：调用方 future 在等待 `write_page`/`write_page_run` 时被 drop/abort，已认领页永久停在 `write_in_flight = true, dirty = false`，后续 flush/claim 全部跳过它；被取消的写盘后续即使完成也没有路径清除 in-flight 或恢复失败脏位。
  - `evict_one` 当前流程（`:169-250`）：持 `clock_hand.write().await` 循环移除候选，帧锁内依据 `ref_count > 0 || write_in_flight`、`clock_bit`、`dirty` 决定 `Defer`/`RemoveClean`/`Write(page)`；`Write` 分支在 `await storage.write_page(candidate_id, &page_copy)` 返回后重锁帧清 `write_in_flight`、失败置回 `dirty` 并 push 回 `clock_hand`/返回 Err，成功且仍脏 push 回继续，成功且干净才 `pages.remove`。在 await 期间取消时：`clock_hand` 锁释出但候选已 `remove(0)` 且未回队；帧保持 `write_in_flight = true, dirty = false`；成功/失败收尾丢失，候选页既不在 clock 列表又不可再写，驱逐可能空转/丢更新。
  - `AsyncStorage`（`src/storage/async_storage.rs:6-24`）：`read_page`、`write_page(&self, PageId, &Page)`、默认 `write_page_run(Vec<Page>)`（逐页 `write_page`，遇错立即返）、`allocate_page`、`free_page`、`sync`。`FileStorage::write_page`（`src/storage/file_storage.rs:1193-1255`）与 `write_page_run`（`:1258-1325`）经 `spawn_blocking` 执行实际阻塞写并 `.await?` JoinHandle：调用方 future 被 drop 时阻塞写仍会在后台线程完成，结果被丢弃；因此 BufferPool 不能靠调用方 future 的 Err 分支或 Drop 守卫单独完成已发出写的收尾（未发出写可用同步 Drop 守卫恢复）。
  - 调用者：`src/wal/checkpoint.rs:447` `buffer_pool.flush_all().await`；`src/storage/catalog.rs:298,399,403,1047-1049`（`flush_all`/`flush_all_except`/`flush_pages`）；`src/storage/data/table_manager.rs:5096` 与 `src/pipeline.rs:1560` `flush_all`；`get_page`/`with_page_data` 全仓读页路径。`has_dirty_pages`（`:388`）只读探测不改状态，须保持只读语义。
  - 既有测试与夹具（`src/storage/buffer_pool.rs:682-1016`）：`GatedWriteStorage`（`:692-739`，写盘进入后发 entered、放行后返回 `Io` 不改持久化字节）；`failed_flush_then_evict_keeps_the_new_bytes`（`:784-837`，只覆盖 Err 返回后新字节留在池内）；`PrefixThenFail`（`:839-888`，首次 write_page 成功第二次失败）；`RunThenFail`（`:890-941`，首次 write_page_run 成功第二次失败）；`frame_state`（`:943-949`）返回 `(dirty, write_in_flight)`；`failed_run_restores_every_page_in_the_run`（`:953-1016`，只覆盖 Err 返回）。无任何取消（drop/abort future）测试；测试夹具使用 `std::sync::Mutex` 与 oneshot，无 sleep/墙钟判定，可扩展为可控暂停/成功/失败存储。
  - 测试入口与文件数：T3 测试内联在 `src/storage/buffer_pool.rs` 的 `#[cfg(test)]`，经 `--lib` 运行；不建议新增 `tests/*.rs`（保持 N=205 与 M19 批数）。受影响回归目标 11 个见 Verification。当前无代码证据表明页/WAL/文件格式、`AsyncStorage` trait 必需语义或其它模块需变更。
- 既有验证结论沿用：Iteration 000 最终 accepted 与 Iteration 005 accepted 记录（`tests/*.rs` = 205、`cargo check --all-targets` 退出 0 仅既有告警、B00 lib 642/0/1 + bins 0/0/0、B01/B02/B03 通过）；本 Iteration 独立受影响回归边界与最终全量边界见 `tasks.md`，本轮不取仓库级全量锁。
- 领域决策沿用：design D4 已记录初始规划的只读专家结论（backend 方向 + testing 取消夹具）及被替代方案（仅 Drop 恢复 dirty/清 in-flight 会在旧阻塞写仍在运行时让后续写覆盖最新字节，拒绝；保持 `clock_hand` 异步锁跨 await 并在 Drop 中 `try_write` 恢复会丢候选/死锁风险，拒绝；要求取消阻塞写 OS 层无法承诺，拒绝）。本展开未发现新的领域判断分叉，不触发新的 M24 咨询；若 Act 实施中发现需改变 `AsyncStorage` trait 必需语义或页格式，按停止条件停止回报 Plan。

**Implementation Guidance**

1. `clock_hand` 改为同步互斥锁（`std::sync::Mutex` 或等价短临界区），短临界区内只做 Vec/候选操作与帧状态查询，不在持锁期间 `.await`（M13）；统一锁序（`miss_sem → loading_lock → pages → clock_hand`，避免与页帧锁嵌套死锁：需要读帧状态时先短锁帧/释放再操作 clock 或明确固定顺序且临界区无 await）。`get_page` 插入后 push、`free_page` retain、`evict_one` 候选选取与回队均迁移。
2. `evict_one` 不得持 `clock_hand` 锁跨 `storage.write_page().await`；在短临界区选出 Write 候选并置 `write_in_flight = true`/`dirty = false` 后释放锁，再发起取消安全写；完成/失败/取消后按终态把候选页留在或回 `clock_hand`（保持既有轮转/候选不丢失语义），只有成功且仍干净才 `pages.remove`。若在写盘期间被引用（ref_count>0）或再改脏，按既有规则保留在池/clock，后续可再驱逐。
3. 取消安全写盘归属（D4）：已发出的存储写（`write_page`/`write_page_run`，含默认 run 实现逐页写）的终态收尾不能依赖调用方 future 的返回分支。可采用在池内用独立 task（`tokio::spawn`）执行存储写并由该 task 在成功/失败后统一更新帧状态（`write_in_flight=false`，失败 `dirty=true`；成功若期间被 `modify_page` 再次改脏则保持 `dirty=true` 否则 `dirty=false`；成功且干净才允许驱逐移除；失败/取消候选页回到 clock），调用方 future 只等待结果/放弃等待而不放弃终态；对已认领但**尚未发出写**的页（例如 flush_claimed 多段之间、flush_pages 已认领但未进入写、取消发生在 await 之前）使用同步 Drop 守卫恢复 `dirty=true`/`write_in_flight=false` 并保留 clock/候选顺序。不得在取消时提前清 `write_in_flight` 而让在途旧写与后续新写并发覆盖同一页；在途写完成前 `claim_dirty_for_write` 必须跳过该页；`finish_write_in_flight`/`restore_dirty_from` 的既有错误返回路径语义保持或统一到同一收尾逻辑。
4. 并发与安全：`tokio::spawn` 的写任务需拥有必要 `Arc` 句柄（`storage`、`pages` DashMap 引用不能在 `&self` 存活期外悬空——如需 `'static` 可调整页帧/池结构为 `Arc` 内部状态，但不得改公开 API 签名；若运行时不可用，检查项目既有调用均处于 tokio runtime；测试内同样使用 `#[tokio::test]`）。若实现选择 `Arc<BufferPool>` 内部共享状态，保持所有公开方法签名与行为不变；不得引入新依赖或身份/判定机制。
5. 测试设计：在 `src/storage/buffer_pool.rs` `#[cfg(test)]` 扩展现有可控存储（`GatedWriteStorage` 增加可放行成功/失败、多页/run 暂停与持久化字节记录；`PrefixThenFail`/`RunThenFail` 保留）与 `frame_state`/带独立 TempDir 的 `FileStorage` 或内存 mock。取消用丢弃 future 或 `JoinHandle::abort` 并 await 任务结束确认析构；只用 oneshot/Notify 门与 `yield_now` 做确定性调度，不用 `sleep`/重试/固定哈希种子作行为判据（超时仅作夹具防死锁错误消息）。每用例独立 `BufferPool`/存储实例，保留既有 `failed_flush_then_evict_keeps_the_new_bytes` 与 `failed_run_restores_every_page_in_the_run` 断言。
6. 停止条件：若实现需要改变 `AsyncStorage` trait 必需语义（例如取消阻塞写协议）、页/文件/WAL 格式、隔离/事务协议，或需要触碰 Iteration 005/其它模块公开语义，停止并回报 Plan（M24/M20/M23）；同一验证点连续失败 3 次按公共规则 › 停止条件复盘回报；范围外实质缺陷按 M20/M23 报告给 Recorder/Plan，不自行扩范围。

**Task Definitions**

### T3: BufferPool 写盘取消安全与 `clock_hand` 同步化

- Requirement/Scenario: R3（S5 取消路径、S13 兼容易用性约束）、R8（兼容/受影响回归/无格式与依赖变更）；design D4；ISS89。
- Depends on: None（与 Iteration 000/005 实现无依赖；按计划顺序作为下一可执行 Iteration）。
- Targets:
  - `src/storage/buffer_pool.rs::BufferPool`（`clock_hand` 类型/锁纪律、`get_page`、`evict_one`、`flush_all`、`flush_pages`、`flush_all_except`、`flush_claimed`、`claim_dirty_for_write`、`restore_dirty_from`、`finish_write_in_flight`、`free_page`、`has_dirty_pages` 及新增私有取消安全写状态/守卫/任务 helper）；
  - `src/storage/page_frame.rs`（只读核对/仅在必要且不改变页字节/公开语义时调整页帧状态；不改变 `Page` 格式或 `PageGuard` 公开行为）；
  - `src/storage/async_storage.rs`（只读核对；**不修改** trait 必需语义或默认 `write_page_run` 语义）；
  - `src/storage/file_storage.rs`（只读核对 `write_page`/`write_page_run` 的 `spawn_blocking` 持续运行行为；不改实现，除非发现与本任务直接相关的测试夹具缺口且不改变产品行为，先按范围检查）；
  - 测试：`src/storage/buffer_pool.rs` `#[cfg(test)]`（扩展夹具与新增取消安全内联测试；保留既有 `failed_flush_then_evict_keeps_the_new_bytes`、`failed_run_restores_every_page_in_the_run` 断言）。不新增 `tests/*.rs` 文件。
- Current behavior:
  - `clock_hand` 为 `tokio::sync::RwLock<Vec<PageId>>`，`evict_one` 在 `storage.write_page().await` 期间持续持有写锁；`get_page`/`free_page` 也要 await 写锁。
  - `claim_dirty_for_write` 清 `dirty` 置 `write_in_flight`；`flush_all`/`flush_pages`/`flush_all_except`/`flush_claimed` 与 `evict_one` 只在写盘返回 `Ok`/`Err` 后清理或恢复状态；调用方 future 在写盘 await 中被 drop/abort 时不运行任何恢复，页停在 `write_in_flight=true, dirty=false`，`evict_one` 候选已从 clock 移除且未回队，后续 flush 跳过该页、驱逐无法选择它；在途写后续完成也无收尾，可能丢失最新脏数据或永久占位。
  - 既有测试只覆盖写盘返回错误（`failed_flush_then_evict_keeps_the_new_bytes`、`failed_run_restores_every_page_in_the_run`），无取消测试。
- Required behavior:
  - `clock_hand` 同步化为短临界区同步锁且任何 `.await` 期间不持有；`get_page` 插入 push、`free_page` retain、`evict_one` 候选选择/时钟位更新/回队/移除均在短同步临界区完成，`evict_one` 的 `storage.write_page` await 在锁外。
  - `flush_all`、`flush_pages`、`flush_all_except`、`evict_one` 在等待存储写（`write_page` / `write_page_run` / 默认 run 逐页写）期间调用方 future 被 drop 或 task 被 abort 时：已认领未发出的页恢复 `dirty=true`/`write_in_flight=false` 并保留/恢复其在 pool/clock 中可被后续写入与驱逐的状态；已发出的在途写由不随调用方 future 丢弃而丢失的路径完成收尾——完成前页保持 `write_in_flight=true`（不得放行第二次并发写/覆盖新字节），成功完成后清除 `write_in_flight`（若期间被改脏则保持 `dirty=true`，否则 `dirty=false`；`evict_one` 成功且干净才移出池，仍脏留池回 clock），失败完成后清除 `write_in_flight` 并恢复 `dirty=true`（`evict_one` 候选留/回 clock 并传播错误语义）。
  - 取消后后续 `flush_all`/`flush_pages`/`flush_all_except` 能写出最新字节（含取消期间重新 `modify_page` 的内容），后续驱逐能继续选择并成功驱逐干净页；不得出现永久 `write_in_flight=true`、待驱逐页从 clock 丢失或旧在途写与后续新写并发覆盖同一页。
  - 保持既有写失败路径语义（失败段及其后未尝试页恢复脏位、成功段保持清洁、Err 上浮）、`flush_claimed` 页号升序连续段（≥2 用 `write_page_run`、单页用 `write_page`）语义、`has_dirty_pages` 只读探针、`get_page`/`free_page`/重入引用与 clock 轮转语义、`PageGuard`/`PageFrame` 现有公开行为与页字节格式。
  - 既有测试与新增确定性取消测试全部通过；无新增编译告警、无 sleep/重试/固定种子判定、无新依赖/身份证明机制/判定层/专用脚本/`evidence/`；不改 `AsyncStorage` trait 必需语义或页/WAL/文件格式。
- Preserve: `AsyncStorage` trait 方法签名与必需语义（含默认 `write_page_run` 逐页、遇错即停）；`Page` 页格式、页大小、WAL/文件/站点格式与恢复协议；BufferPool 容量、`miss_sem`、`loading_locks`、DashMap 页表、可见性映射 `vis_map` 语义；`has_dirty_pages` 只读；`flush_claimed` 排序/连续段策略与现有错误返回恢复语义；现有 `buffer_pool.rs` 内联测试与 `tests/` 受影响回归；M13/M19/M22；Iteration 000/005 已交付行为及公开 API。
- Forbidden: 修改 `AsyncStorage` trait 必需语义或页面/文件/WAL 格式；重设计驱逐策略/替换 clock 算法做性能优化；引入新依赖/身份证明机制/判定层/专用脚本/`evidence/`；修改事务/WAL/恢复/隔离代码或本 change 其它 Cycle/任务；修改或弱化既有测试断言；用 `sleep`/重复轮次/固定哈希种子掩盖取消竞态；在 async 路径持 `std::sync::Mutex` 跨 `.await`；在闭包内 `.await` 或递归调用 BufferPool 方法；改项目级 docs/milestones/modules/M/I/R/SNAPSHOT/Issue/README/`formal/` 或 Lean worktree/主仓库工作区。
- Test:
  - 在 `src/storage/buffer_pool.rs` `#[cfg(test)]` 扩展可控 `AsyncStorage` 夹具（如 `GatedWriteStorage` 增加消费 entered/release 后返回成功或失败并可记录持久化字节；多页/run 暂停用 oneshot/Notify；保留 `PrefixThenFail`/`RunThenFail`）与 `frame_state`（dirty, write_in_flight）检查，新增确定性内联测试（每用例独立 `BufferPool`/存储实例，`#[tokio::test]`，初始化按需用独立 TempDir，`--test-threads=1`）：
    - `flush_all_cancel_during_inflight_write_restores_dirty_and_rewrites_latest`：脏页 1；开始 `flush_all`（或 spawn 后 abort）在 `write_page` 阻塞时丢弃/取消 future；断言页仍在池内且处于在途终态前不被并发重写（`write_in_flight` 语义正确、期间 `modify_page` 新字节保留 dirty）；分别放行成功与失败：成功后 dirty 保持/清除路径正确、失败后 `dirty=true, write_in_flight=false`；后续 `flush_all` 退出 0 且持久化字节为最新内容。
    - `flush_pages_cancel_restores_unwritten_and_inflight_pages`：多页脏 `[1,2]`；在页 1 写盘阻塞时取消 `flush_pages([1,2])`；断言页 1 在途完成/失败后 `write_in_flight=false` 且按结果恢复 dirty，页 2 未被错误标为已写且保持 dirty；再次 `flush_pages` 后两页最新字节落盘；既有「成功前缀页保持 clean」行为在无取消时保持。
    - `flush_all_except_run_cancel_restores_claimed_run_pages`：脏页构成连续段 `[0,1]` 及后续段（如 3,4）；使 `write_page_run` 阻塞并取消 `flush_all_except`（排除无关页）；断言被认领段所有页（含尚未单独返回的页）及未尝试后续页均按取消/失败语义恢复 dirty 且 `write_in_flight=false`，成功已完成段保持 clean；后续 `flush_all_except`/`flush_all` 写出最新字节；`RunThenFail` 既有错误路径断言保持。
    - `evict_one_cancel_requeues_candidate_and_releases_clock`：容量 1，resident 脏页，阻塞 `evict_one`（直接或经 `get_page(intruder)` 触发）中的 `write_page`；在阻塞期间确认 clock 锁不被持有（`get_page`/`free_page` 或其他池操作可推进/等待不卡死），取消写 future/task；断言候选页仍在池中且恢复/完成 dirty+in_flight 正确，候选在 clock 中可再次被选，后续驱逐成功并持久化最新字节（成功干净才移出池）；失败注入时候选回 clock 并返回错误。
    - `redirty_during_inflight_write_blocks_concurrent_write_and_preserves_latest`：页 1 写盘阻塞且已发出旧副本；期间 `modify_page` 改脏新字节；验证在该写完成前再次 `flush_all`/`claim_dirty_for_write` 不会对页 1 并发写新副本（`write_in_flight` 阻止），旧写成功后页仍 `dirty=true`、`write_in_flight=false`，下一次 flush 写出新字节；未开始写的已认领页在取消前无写调用。
    - 可按实现补充 `cancel_before_dispatch_restores_dirty_without_write_call` 覆盖已认领未发出守卫（Drop 恢复）与 `clock_hand` 同步锁不跨 await。
  - RED 命令与预期：`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --lib storage::buffer_pool::tests::<new_test> -- --test-threads=1 < /dev/null`（逐用例或本模块过滤）在实现前因旧行为断言失败（future 取消后 `write_in_flight` 仍 true/dirty false、候选丢失或 20xx 超时/页未再写出等行为断言；失败点必须是取消安全行为断言，不是夹具编译错或未命中门）；每个新增取消测试应覆盖 RED（如某形态实际不代表缺陷则记录并说明，不删弱断言）。
  - GREEN 命令与通过条件：上述新增测试与 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --lib storage::buffer_pool -- --test-threads=1 < /dev/null` 退出 0 / 0 failed；既有 `storage::buffer_pool` 全部用例通过（含 `failed_flush_then_evict_keeps_the_new_bytes`、`failed_run_restores_every_page_in_the_run`）；`cargo check --all-targets` 退出 0 且无新增告警。
  - 失败含义：取消后页仍 `write_in_flight=true`/不再被 flush 写；候选页从 clock 丢失或驱逐卡死；旧写与后续新写并发覆盖或最新字节丢失；成功/失败终态与错误返回语义回归；`clock_hand` 异步锁仍跨 await；既有夹具/测试回归或新增编译告警。
- Additional verification: 无额外人工项；受影响回归按 Verification 执行（`--lib` 含 BufferPool 内联测试，B01 存储/检查点/并发/持久化目标）。

**Invariants**

- 取消安全与状态机：页在途期间保持 `write_in_flight` 与旧字节保护，不允许同页并发第二次写；成功/失败/取消终态与错误返回路径一致（成功清 in-flight，失败恢复 dirty 并清 in-flight；在途期间再改脏保持 dirty，成功且干净才可移出池）；取消不丢已认领页的 dirty 状态、不丢 `evict_one` 候选且不永久占满池；后续 flush 写出最新字节。
- 并发与锁：`clock_hand` 不跨 `.await` 持有；`std::sync::Mutex` 短临界区不跨 `.await`（M13）；闭包内无 `.await`、BufferPool 闭包不递归调用 BufferPool 方法；锁序/页帧锁与 clock 锁无死锁；BufPool 内部状态所有权不悬空；`has_dirty_pages` 保持只读。
- 兼容：`AsyncStorage` trait 必需语义与默认 `write_page_run` 不变；`Page`/WAL/文件/站点格式、恢复协议、事务/隔离/写闸门不变；BufferPool 公开 API/容量/加载双检/DashMap 并发/可见性映射语义不变；既有测试断言不弱化；M13/M19/M22；无身份证明机制/判定层/专用脚本/`evidence/`/新依赖。
- 测试纪律：所有 cargo 调用 `--test-threads=1 < /dev/null`、每目标/批独立调用、批间串行；每用例独立 BufferPool/存储实例（需文件时独立 TempDir）；无 sleep/重试/固定哈希种子；不运行无过滤全量、不取仓库级全量锁；`tests/*.rs` 保持 N=205（若新增测试文件必须按 M19 重算批次并记录，优先内联避免）。

**Acceptance**

- A1（R3；S5）：ISS89 修复——`flush_all`、`flush_pages`、`flush_all_except`、`evict_one` 取消安全：future 被 drop/abort 时不丢脏状态/驱逐候选、不卡驱逐、不让在途旧写与后续新写并发覆盖最新页字节；成功/失败/取消终态一致；取消后后续 flush 可写出最新字节；`clock_hand` 不跨 `.await` 持有。
- A2（R3/R8）：受影响回归集通过——B00 `--lib --bins`（含新增确定性 BufferPool 取消内联测试，RED→GREEN）与 B01 11 目标各自退出 0 / 0 failed；既有 BufferPool 组件测试与存储/检查点/并发/持久化回归保持；无新增编译告警、无格式/协议/公开 API/依赖/身份证明机制/判定层/脚本/`evidence/` 变化；失败返回与 `has_dirty_pages` 等既有行为保持。

**Verification**

- 任务内判定：按 T3 Test 的定向内联测试命令执行（均 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2` 且 `-- --test-threads=1 < /dev/null`）；断言只看真实 BufferPool 可观察状态（`frame_state` 的 `dirty`/`write_in_flight`、`pages` 是否存在、`page_data` 最新字节、mock storage 持久化字节与实际 write 调用序列、下次 flush/evict 的结果），不用 sleep 或额外判定脚本。
- 受影响回归集（本 Iteration 收尾，默认档，不取仓库级全量锁；M19 每批 8–12 目标、一次独立 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test … -- --test-threads=1 < /dev/null` 调用、批间严格串行；按执行时实际 `ls tests/*.rs` 核对覆盖，当前 N=205）：
  - B00（1 目标）：`cargo test --lib --bins -- --test-threads=1 < /dev/null`（BufferPool 内联取消测试在 `--lib` 内）；
  - B01（11 目标）：`storage_test`、`file_storage_io_test`、`write_failure_state_test`、`concurrent_test`、`checkpoint_test`、`checkpoint_redo_reduction_test`、`drop_persistence_test`、`free_page_lifecycle_test`、`backup_test`、`btree_test`、`release_durability_precondition_test`；
  - 每批退出码 0 且摘要行 failed 0 才通过；若 T3 修改影响其它目标或新增测试文件，按 M19 规则重算批次并记录覆盖对账（不重复/不遗漏）；不运行无过滤全量、不取仓库级全量锁（全量档留 Iteration 004 / T10 在最终树冻结后执行）。
- Persisted Evidence：省略（none；命令、实际结果、修改文件与符号写入 Act Response，无需创建 `evidence/`）。

**Gate 2 Readiness**

PASS（无 BLOCKED，无 SKIPPED）。审批来源：派发 goal 注入声明本次 goal 指令构成用户批准检查点的批准；本 Cycle 为 Iteration 005 accepted 后按既有 Iteration Map 展开的下一可执行 Iteration 001（T3 已在 tasks/设计实现顺序中规划；未扩大 goal 范围）；范围与 proposal R3/R8、design D4 一致；领域判断已由 design D4 记录（初始规划 backend/testing 专家结论与被替代方案），本轮展开无新的领域判断分叉，无需新专家咨询；未触及跨模块公共面/不可逆/数据迁移/已批准 Acceptance。Step 7 自检：无 TBD/TODO；无未批准需求裁剪；tasks/design/当前 Cycle 一致；Current-State Evidence 来自 HEAD `4d57bf9` 源码实读；Task Definition 含 Targets/Current/Required/Preserve/Forbidden/Test；调用者、影响面与测试入口已定位；未修改无关范围；Iteration Plan 覆盖 T3 且平衡审计已记录；本 Plan Context 自包含，Act 无需回读父 Cycle；无调整类两案待选；非实质未知项留在 Risks and Notes；验证直接观察目标行为且无身份证明机制/判定层；Lean 义务 None。

**Requirements Traceability Matrix**

| Requirement | Task | Test |
|---|---|---|
| R3（ISS89 BufferPool 写盘取消安全） | T3 | 新增 `src/storage/buffer_pool.rs` `#[cfg(test)]` 确定性取消内联测试（`flush_all`/`flush_pages`/`flush_all_except`/`evict_one`/在途再脏/未发出守卫/`clock_hand` 不跨 await）；既有 `failed_flush_then_evict_keeps_the_new_bytes`、`failed_run_restores_every_page_in_the_run` 保持；B00/B01 受影响回归 |
| R8（兼容/受影响回归/无格式与依赖变更） | T3（Iteration 004 T10 承接最终全量） | `cargo check --all-targets`；B00 `--lib --bins` 与 B01 11 目标回归各 0 failed；`tests/*.rs` N=205 或按规则重算；无格式/协议/公开 API/依赖/身份证明机制/判定层变化；最终 M19 全量留 T10 |

**Risks and Notes**

- `clock_hand` 同步锁与页帧锁/`pages` DashMap 的锁序：先在设计中固定短临界区边界与锁序（如先 clock 短锁取候选并释放，再帧短锁读/改状态；避免持有 frame Mutex 时 await 或反向嵌套）；所有 `std::sync::Mutex` 临界区必须无 `.await`（M13）。
- 取消安全实现的所有权：`tokio::spawn` 写任务需要 `'static` 捕获；若当前 `&self` 与 DashMap 引用不便共享，可在 `BufferPool` 内部用 `Arc<Inner>` 形态重构私有字段而不改变公开 API/方法签名/字段语义；不要用 unsafe 或引入新依赖。Drop 守卫只负责尚未发出的写盘认领；已发出的存储写必须由独立终态路径收尾，不得在调用方取消时提前清 `write_in_flight`。
- `write_page_run` 语义：默认逐页写遇错即停，成功段之后的页未尝试；取消发生在 run await 中时，在途 run 可能部分页已持久化但调用方丢弃结果；恢复语义须与现有「失败段及其后未尝试页恢复 dirty、成功段清洁」一致，重写可重复（页写幂等）且最终写出最新字节（检查 `Page` 内容/版本号不影响幂等）。
- `evict_one` 与引用计数：`get_page` 返回 `PageGuard` 持有 `ref_count`；驱逐候选在写盘后若 `ref_count>0` 仍需保留在池/clock（现有逻辑在候选选择前检查 ref_count，写盘期间新引用可能产生，完成/取消回队时继续保持既有不误驱逐语义）；不要因取消路径移除仍有引用的页。
- 测试夹具确定性：用 oneshot/Notify 控制进入写盘与放行，不用 sleep/轮询次数作为判据；`JoinHandle::abort` 后要 await JoinError/结束确认析构；对可能阻塞的测试用有界超时只作夹具防死锁错误消息，不放宽行为断言；每用例独立实例/TempDir，不依赖执行顺序或并发度。
- 范围与停止：若实现中需要改 `AsyncStorage` trait 必需语义、页/文件/WAL 格式、事务/恢复协议或公开 API，停止并回报 Plan；范围外实质缺陷按 M20/M23 报告（Recorder 登记、Plan 追加 Iteration），不自行扩权修复；同一验证点连续失败 3 次或同一问题连续修复 3 次未解决按公共规则 › 停止条件复盘回报。
- 既有结果沿用：Iteration 000/005 的验证结论覆盖未变可沿用（来源 Act Response 与两 Iteration accepted Plan Review）；本 Iteration 不重跑其测试批，仅跑自身 B00/B01 与所需定向检查。

## Act Response

- Status: reported

### 实际改动

完成 T3（ISS89 BufferPool 写盘取消安全与 `clock_hand` 同步化）：

- `src/storage/buffer_pool.rs`
  - 私有状态共享：`pages` 改为 `Arc<PageTable>`（`PageTable = DashMap<PageId, Arc<std::sync::Mutex<PageFrame>>>`），`clock_hand` 改为 `Arc<std::sync::Mutex<Vec<PageId>>>`；`BufferPool::new` 对应调整，公开字段不暴露、公开 API/方法签名与行为不变。
  - `clock_hand` 同步化并保证任何 `.await` 期间不持有：`get_page` 插入后短锁 push；`free_page` 在块内短锁 retain 后释放再 await `storage.free_page`；`evict_one` 的候选选取、延迟回队与终态回队均在短同步临界区完成，`storage.write_page` 的 await 在锁外（锁序注释说明 `clock_hand` 短同步临界区）。
  - 新增私有取消安全 helper：`finish_write_in_flight` / `finish_pages_in_flight`（成功清 `write_in_flight` 且保留在途期间再改脏的 `dirty=true`；失败清在途并恢复 `dirty=true`）；`PendingClaims`（Drop 将已认领未发出的页恢复为 `dirty=true`、`write_in_flight=false`，并提供升序连续段前缀切分 `contiguous_prefix_len` / `take_prefix`）；`spawn_flush_write` / `await_flush_write`（以独立 `tokio::spawn` task 执行 `write_page` / `write_page_run` 并由写盘 task 自身完成终态收尾；调用方 future 被 drop/abort 只放弃等待、不放弃终态，JoinError 恢复失败态并上浮 `StorageError::JoinError`）。
  - `flush_claimed` 改为 `PendingClaims` 持有未发出认领页：按页号升序切相邻连续段，段长 ≥2 调 `write_page_run`、单页调 `write_page`；失败时失败段页由写盘 task 恢复、其后未尝试页由 Drop 守卫恢复脏位并清在途，更早成功段保持清洁、Err 上浮；取消时当前已发出段由写盘 task 独立收尾、未发出段由守卫恢复。`flush_pages` 逐页认领后经写盘 task 收尾；`flush_all` / `flush_all_except` 认领阶段保持。
  - 新增 `finalize_evicted_page` / `spawn_evict_write` / `await_evict_write`：`evict_one` 选中 Write 候选后释放同步锁并在独立 task 写盘；终态清在途，失败恢复 `dirty=true`、候选留在池内并回 `clock_hand`、错误上浮；成功且仍脏或 `ref_count > 0` 时保留在池并回 `clock_hand`，成功且干净且无引用才 `pages.remove`；取消时不丢候选、不卡 clock 锁、不产生永久在途。
  - 移除旧的 `BufferPool::restore_dirty_from` / `BufferPool::finish_write_in_flight` 方法，由上述自由函数统一收尾；`has_dirty_pages` 只读探针、容量/加载双检/可见性映射/`PageGuard`/`PageFrame` 与页格式未改。
  - `#[cfg(test)]`：新增可控夹具 `ControlledWriteStorage`（`write_page`/`write_page_run` 共用调用序号，按 `outcomes` 队列返还成功/失败，`gate_call` 指定第 N 次调用先发 entered 等 release，成功才记录持久化字节，记录两类调用序列）与 `dirty_page_with_byte` / `yield_background_finalize` / `persisted_has` helper；新增 6 个确定性内联测试：`flush_all_cancel_during_inflight_write_restores_dirty_and_rewrites_latest`、`flush_pages_cancel_restores_unwritten_and_inflight_pages`、`flush_all_except_run_cancel_restores_claimed_run_pages`、`evict_one_cancel_requeues_candidate_and_releases_clock`、`redirty_during_inflight_write_blocks_concurrent_write_and_preserves_latest`、`cancel_before_dispatch_restores_dirty_without_write_call`。既有 `GatedWriteStorage`、`PrefixThenFail`、`RunThenFail`、`frame_state` 与既有断言未改写（仅测试模块 import 增 `VecDeque` 与 `Future`）。
- 本 Cycle 文件（Act Response）。未创建 `evidence/`（Persisted Evidence: none）；未修改 `src/storage/page_frame.rs`、`src/storage/async_storage.rs`、`src/storage/file_storage.rs`、`tests/*.rs`（仍 N=205）、项目级产物、`formal/`、Lean worktree、主仓库工作区或 Issue 条目。

### 与计划的偏差

- 测试夹具选择新增独立 `ControlledWriteStorage` 而非修改既有 `GatedWriteStorage` 字段，以保持既有夹具与既有断言逐字不动；满足 Task Test 对「消费 entered/release 后返回成功或失败并可记录持久化字节、多页/run 暂停」的要求。
- 按 Cycle 允许补充 `cancel_before_dispatch_restores_dirty_without_write_call`，覆盖已认领未发出页的 Drop 守卫恢复与无写调用。
- `evict_one` 写盘终态增加 `ref_count == 0` 才移除的条件，落实 Risks 中「写盘期间新引用不得误驱逐」的既有不变量；其余驱逐与失败返回语义保持。
- `redirty_during_inflight_write_blocks_concurrent_write_and_preserves_latest` 在旧代码基线即通过：旧 `claim_dirty_for_write` + 成功 `finish_write_in_flight` 已保留在途期间再改脏的 dirty 位且 `write_in_flight` 阻止并发写，该形态不代表 ISS89 缺陷；保留该用例作为防回归护栏，未删弱断言（按 Cycle 要求记录说明）。
- 未遇到新的领域判断分叉，未触发 M24 专家咨询；沿用 design D4 已记录的 backend 方向与 testing 取消夹具结论，未改 `AsyncStorage` trait 必需语义或页/文件/WAL 格式。

### 自检

- Gate 3 任务级 Review：需求符合 R3/S5 与 R8；文件/符号/调用者/错误路径逐项覆盖；既有夹具与断言未改写；新增测试均为行为断言驱动（取消由 oneshot 门 + `JoinHandle::abort` + future 析构触发，无 sleep/墙钟/超时/重试/固定哈希种子）；无计划外修改、无新增告警、无身份证明机制或判定层；无 Critical/Important 发现，无遗留 Minor。
- Gate 4：T3 的 Test、Additional verification、Invariants 与 Forbidden 逐项核对通过；A1/A2 满足。
- M13：`clock_hand` 改为 `std::sync::Mutex` 短临界区，所有 `.await` 期间不持锁；写盘 task 的终态收尾在 await 之后同步执行，无 `std::sync::MutexGuard` 跨 `.await`；未新增闭包内 `.await` 或 BufferPool 闭包递归调用；存储/BTree 写仍走既有 `spawn_blocking`。
- M19：所有 cargo 调用均为独立目标/批次、`CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`、`-- --test-threads=1 < /dev/null`、批间串行；无默认并行度、无无目标过滤全量调用、未取仓库级全量锁（最终全量留 Iteration 004 / T10）。
- M22：未新增 `eprintln!`/`println!` 直写；无新依赖、专用脚本、`evidence/`、身份证明机制或判定层；未触碰 `formal/`、Lean worktree、主仓库工作区、项目级产物与 Issue 条目。

### 验证

环境：Linux x86_64；全部 cargo 调用均 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2` 且 `-- --test-threads=1 < /dev/null`，批间严格串行；本 Cycle 不取仓库级全量锁。

- 先行 RED（实现前旧代码，新增测试已加入 `src/storage/buffer_pool.rs`）：`cargo test --lib storage::buffer_pool -- --test-threads=1 < /dev/null` 退出 **101**：`test result: FAILED. 5 passed; 5 failed; 0 ignored; 0 measured; 639 filtered out`。失败断言原文：
  - `flush_all_cancel_during_inflight_write_restores_dirty_and_rewrites_latest`：`assertion left == right failed: completed success clears in-flight and keeps the page dirty when re-dirtied`（`left: (true, true)` / `right: (true, false)`）。
  - `flush_pages_cancel_restores_unwritten_and_inflight_pages`：`assertion left == right failed: cancelled in-flight page completes clean after success`（`left: (false, true)` / `right: (false, false)`）。
  - `flush_all_except_run_cancel_restores_claimed_run_pages`：`assertion left == right failed: claimed-but-unsent page is restored by the drop guard`（`left: (false, true)` / `right: (true, false)`）。
  - `evict_one_cancel_requeues_candidate_and_releases_clock`：`clock_hand must not be held across await (free_page must progress)`。
  - `cancel_before_dispatch_restores_dirty_without_write_call`：`assertion left == right failed: claimed-but-unsent page is restored without a write call`（`left: (false, true)` / `right: (true, false)`）。
  - 基线通过的 2 个新形态：`redirty_during_inflight_write_blocks_concurrent_write_and_preserves_latest`（旧代码非取消再改脏路径已满足，见偏差说明）与 4 个既有 `storage::buffer_pool` 用例；无 FAILED 来自夹具编译/未命中门。
- 修复后 GREEN（定向）：`cargo test --lib storage::buffer_pool -- --test-threads=1 < /dev/null` 退出 **0**：`10 passed; 0 failed; 0 ignored`（随后仅更新 `flush_claimed` 注释，最终代码由下方 B00 实跑覆盖）。
- `cargo check --all-targets` 退出 **0**；仅既有告警（`.cargo/config` 弃用提示、未修改 `tests/caller_operation_test.rs` 的 `Write`/`Child` 未用导入、未修改 `tests/wal_pair_integrity_test.rs` 的 `open_ok` dead_code），`src/` 与 `src/storage/buffer_pool.rs` 无告警，无新增告警。
- M19 受影响回归（执行时 `ls tests/*.rs | wc -l` = 205；无新增测试文件，B01 11 目标与 Cycle 清单逐一对应、无重复无遗漏）：
  - B00（1 目标，最终代码）：`cargo test --lib --bins -- --test-threads=1 < /dev/null` 退出 **0**：lib **648 passed; 0 failed; 1 ignored**（基线 642/0/1 + 新增 6 用例；含 `storage::buffer_pool` 全部 10 用例），bins **0 passed; 0 failed; 0 ignored**。
  - B01（11 目标，最终代码）：`cargo test --test storage_test --test file_storage_io_test --test write_failure_state_test --test concurrent_test --test checkpoint_test --test checkpoint_redo_reduction_test --test drop_persistence_test --test free_page_lifecycle_test --test backup_test --test btree_test --test release_durability_precondition_test -- --test-threads=1 < /dev/null` 退出 **0**：backup 7 + btree 10 + checkpoint_redo_reduction 9 + checkpoint 2 + concurrent 10 + drop_persistence 11 + file_storage_io 4 + free_page_lifecycle 12 + release_durability_precondition 2 + storage 21 + write_failure_state 3 = **91 passed; 0 failed; 0 ignored**。
  - 既有 `storage::buffer_pool` 用例保持通过：`failed_flush_then_evict_keeps_the_new_bytes`、`failed_run_restores_every_page_in_the_run`（B00）。

### Experience Candidates

None（未发现新的可复用 Runbook 流程；未发现当前 change 范围外的实质缺陷候选）。

### 未解决问题

无阻塞项、无未决用户决定；未命中停止条件。`redirty_during_inflight_write_blocks_concurrent_write_and_preserves_latest` 旧基线即通过的事实已记录为回归护栏，不构成 Acceptance gap。

## Plan Review

- Review Result: accepted

**Findings**

- F1（T3 实现与 design D4 / Task Definition 逐 hunk 核对通过）：独立阅读 `git show 40500a1 -- src/storage/buffer_pool.rs` 全部 14 个 hunk 与当前 `src/storage/buffer_pool.rs` 源码，核对结果与 Act Response 一致：
  - 私有状态共享：`PageTable = DashMap<PageId, Arc<std::sync::Mutex<PageFrame>>>`，`pages: Arc<PageTable>`、`clock_hand: Arc<std::sync::Mutex<Vec<PageId>>>`；`BufferPool` 字段均私有，公开方法签名与 `BufferPool::new` 行为不变（`Arc` 只为 `tokio::spawn` 终态任务提供 `'static` 所有权，符合 D4 前提与 Risks 指引，不是对外 API 变化）。
  - 取消安全写盘：`finish_write_in_flight`/`finish_pages_in_flight` 成功清 `write_in_flight` 并保留在途期间再改脏的 `dirty=true`，失败清在途并恢复 `dirty=true`；`PendingClaims` 仅在 `take_prefix` 后持有尚未发出的认领页，`Drop` 逐页恢复 `dirty=true`/`write_in_flight=false`，已移出交给写盘 task 的段不受守卫影响；`spawn_flush_write` 在独立 task 内完成 `write_page`/`write_page_run` 后自行调用 `finish_pages_in_flight`，调用方 `await_flush_write` 的 `JoinHandle` 被 drop 只 detach 等待、不中止终态；`JoinError` 恢复失败态并返回 `StorageError::JoinError`。
  - `flush_claimed` 保持页号升序、相邻页号差 1 的最大段与「段长 ≥2 用 `write_page_run`、单页用 `write_page`」语义：失败段由写盘 task 恢复、其后未尝试段由 `PendingClaims::drop` 恢复、更早成功段保持清洁；`flush_pages` 逐页认领并立即交写盘 task，故被取消时已认领页由独立 task/守卫收尾，后续页从未认领保持脏位。
  - `evict_one` 终态：候选在帧锁内判 `ref_count`/`write_in_flight`/`clock_bit`/`dirty` 后置 `write_in_flight=true`/`dirty=false`，写盘 task 经 `finalize_evicted_page` 统一收尾——清在途，失败恢复 `dirty=true` 并回 `clock_hand`，成功且仍脏或 `ref_count > 0` 保留在池并回 `clock_hand`，成功且干净且 `ref_count == 0` 才 `pages.remove`；`await_evict_write` 对 `JoinError` 同样恢复失败态并上浮 `StorageError::JoinError`。取消不丢候选，clock 锁不跨写盘 await。
- F2（取消安全四类语义逐项判定）：
  1. **已认领未发出的页**：`flush_all`/`flush_all_except` 同步阶段认领完毕后立即构造 `PendingClaims` 并进入首个 await；`flush_claimed` 在取段前无 await，`take_prefix` 之后段内页不再受守卫、未取段由 Drop 恢复。`flush_pages` 每次只认领一页且在认领与调用 `spawn_flush_write` 之间无 await。`finish_write_in_flight(..., false)` 确定写入 `dirty=true`、`write_in_flight=false`，不会误清已在途页（在途页已从 `PendingClaims::entries` drain 出去，且由写盘 task 收尾）。
  2. **已发出的在途写**：`tokio::spawn` 任务脱离调用方 future 生命周期；调用方 future 在 `handle.await` 处被 drop/abort 时 `JoinHandle` drop 是 detach 而非 abort，写盘 task 完成后仍执行终态收尾（成功清在途、保留再改脏；失败恢复脏；`evict` 按终态移除或回队）。调用方仍在等待时遇到 `JoinError`（panic/abort）会恢复失败态并上浮 `StorageError::JoinError`。
  3. **永久在途/永久脏泄漏排查**：正常成功、`Err`、取消（发送前/发送后）、`JoinError`（调用方仍在等待）路径均已闭环；生产代码没有任何对写盘 task 的 `JoinHandle::abort()`，drop 不 abort；storage 返回 `Err` 走失败终态。残余理论路径（非阻塞 Minor，见 F8）：若写盘 task 自身 panic 且调用方此时已取消（JoinError 无观察者），或运行时被整体关闭，页会停在 `write_in_flight=true`；`AsyncStorage` 生产实现（`FileStorage::write_page`/`write_page_run`）只返回 `Result` 不 panic，属异常运行时假设，不在 ISS89/R3 可观察合同内。
  4. **并发写互斥与最新字节**：`claim_dirty_for_write` 跳过 `write_in_flight`，`evict_one` 也因 `write_in_flight` 走 `Defer`；在途期间 `modify_page` 置 `dirty=true`，成功后 `finish_write_in_flight(true)` 不清 dirty，下一次 flush/evict 写出最新字节；旧写只持久化认领时的副本，不会与新写并发覆盖。新增用例 `redirty_during_inflight_write_blocks_concurrent_write_and_preserves_latest` 与 `flush_all_cancel...`、`flush_pages_cancel...`、`flush_all_except_run_cancel...`、`evict_one_cancel...`、`cancel_before_dispatch...` 均以帧状态、写调用序列与持久化字节直接断言。
- F3（驱逐终态与引用保护）：`evict_one` 候选选取/延迟回队/终态回队均在短同步临界区，`storage.write_page` await 在锁外；`evict_one_cancel_requeues_candidate_and_releases_clock` 用同步 `poll` 证明阻塞写盘期间 `free_page` 可推进（clock 锁未被持有），并覆盖成功后移除、成功后期间再脏保留回队再驱逐写出最新字节、失败回队再驱逐成功、取消后失败回队再驱逐成功。`evict_one` 写盘期间新增引用（`ref_count > 0`）不再被移除（旧实现会在成功且干净时直接 remove，忽略新引用），符合 Risks 既有不变量。
- F4（M13 锁纪律逐处核对）：`clock_hand: Arc<std::sync::Mutex<Vec<PageId>>>` 的所有锁点（`get_page` push、`evict_one` 取长度/取候选/Defer 回队、`free_page` retain、`finalize_evicted_page` 回队）都是同步语句/块或同步函数，锁守卫在 `.await` 前 drop；页帧 `std::sync::Mutex` 锁点（`claim_dirty_for_write`、`finish_write_in_flight`、`finalize_evicted_page`、`evict_one` 选择块、`has_dirty_pages`、`PageGuard` 方法）均无 `.await`；`free_page` 在块内 `retain` 后释放再 await `storage.free_page`；`spawn_flush_write`/`spawn_evict_write` 的写盘 task 在 `.await` 之后才做同步终态锁操作；未新增闭包内 `.await` 或 BufferPool 闭包递归调用；BTree 写 `spawn_blocking` 路径未触碰。锁序上不存在 clock 锁与帧锁嵌套（帧锁在取 clock 锁前已 drop；`finalize_evicted_page` 先取帧锁、drop 后再取 clock 锁；`get_page`/`free_page` 分别先 pages 后 clock），无新增死锁路径。
- F5（公开面/格式/既有测试零变更）：`git show --numstat 40500a1` 仅 2 个文件：`src/storage/buffer_pool.rs`（+876/-100）与本 Cycle 文件（+60）；`src/storage/page_frame.rs`、`src/storage/async_storage.rs`、`src/storage/file_storage.rs`、`tests/*.rs` 零改动（`tests/*.rs` 仍 N=205）；`*_base` 与当前公开签名逐项比对一致（`new`/`capacity`/`storage`/`get_page`/`with_page_data`/`flush_all`/`flush_pages`/`flush_all_except`/`has_dirty_pages`/`read_version_header`/`write_commit_tx_id`/`find_visible_version`/`free_page`/`complete_free_release`/`get_visibility`/`set_all_visible`/`clear_all_visible`/`update_visibility_on_insert`/`check_page_all_visible`）；`AsyncStorage` trait、`Page`/WAL/文件格式、容量/加载双检/可见性映射/`PageGuard`/`PageFrame` 未改；无新依赖、无身份证明机制/判定层/脚本/`evidence/`、diff 无新增 `println!`/`eprintln!`。既有测试与夹具：diff 在测试模块仅新增 `HashMap`→`{HashMap, VecDeque}` 与 `Future` 导入及末尾追加 `ControlledWriteStorage` + 6 个新用例，既有 `GatedWriteStorage`/`PrefixThenFail`/`RunThenFail`/`frame_state` 与既有断言（`failed_flush_then_evict_keeps_the_new_bytes`、`failed_run_restores_every_page_in_the_run`、`cleared_page_after...`、`insert_after_first_build...`）逐字未改；B00 与定向运行确认既有两失败恢复用例通过。
- F6（RED 真实性与基线敏感性复核 — 本 Review 独立复现）：将 `4d57bf9` 基线版 `src/storage/buffer_pool.rs` 与当前新增测试块（仅补测试模块导入 `VecDeque`/`Future`）合成临时工作树文件运行 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2 cargo test --lib storage::buffer_pool -- --test-threads=1 < /dev/null`，退出 **101**：`test result: FAILED. 5 passed; 5 failed; 0 ignored; 0 measured; 639 filtered out`。5 个取消/取消守卫用例失败断言原文与 Act 报告一致：`flush_all_cancel...`（`(true, true)` vs `(true, false)`，未清在途）、`flush_pages_cancel...`（`(false, true)` vs `(false, false)`，取消后页永久在途）、`flush_all_except_run_cancel...`（`(false, true)` vs `(true, false)`，已认领未发出页未恢复）、`evict_one_cancel...`（`clock_hand must not be held across await (free_page must progress)`）、`cancel_before_dispatch...`（`(false, true)` vs `(true, false)`，守卫缺失）。基线通过的是 4 个既有用例 + `redirty_during_inflight_write_blocks_concurrent_write_and_preserves_latest`。还原后 `git status --porcelain` 为空、`git diff --exit-code` 为空（敏感性证据式核对通过）；未删改弱任何测试断言。
- F7（第 6 个用例定性）：`redirty_during_inflight_write_blocks_concurrent_write_and_preserves_latest` 在旧基线即通过属实（旧 `claim_dirty_for_write` 的 `write_in_flight` 阻止并发认领、旧成功路径的 `finish_write_in_flight(true)` 保留 dirty）。Act 在 Act Response 明确披露其非缺陷复现形态、按防回归护栏保留且未删弱断言，符合 T3 Test「若某形态实际不代表缺陷则记录并说明，不删弱断言」；不存在用已通过用例冒充缺陷已复现的风险（RED 结论列明 5 失败/1 基线通过，未混淆）。
- F8（非阻塞 Minor，记录不改）：
  1. 写盘 task 在调用方已取消后发生 panic 时 JoinError 无观察者，页会停在 `write_in_flight=true`/未回队（仅异常运行时/存储 panic 路径；`AsyncStorage` 合同为 `Result`，生产存储实现无 panic 路径；不构成 R3/S5 取消合同缺口）。
  2. `finalize_evicted_page` 在 `ref_count == 0` 判定与 `pages.remove` 之间存在既有架构级 TOCTOU 窗口（`get_page` 缓存命中可在其间取得 `PageGuard`）；该窗口已比旧实现（写盘全程后不复查引用即 remove）显著收窄，属既有 `get_page` 无驱逐协调的遗留竞态，不在本任务扩大修复范围。
  3. 候选在写盘期间被并发 `free_page` 时 `finalize_evicted_page` 返回 `removed=false`，`evict_one` 继续循环可能以 `BufferPoolFull` 结束（旧实现会 `remove` no-op 后返回 Ok）；属窄并发边角行为差异，未影响任何既有测试/验收场景，记录观察。
- F9（偏差原因与过度实现核对）：Act Response「与计划的偏差」核对属实且均为非实质等价选择——新增独立 `ControlledWriteStorage` 而非改既有 `GatedWriteStorage`（保留既有夹具逐字不动，由导出 `entered`/`release` 门、`outcomes` 与持久化字节满足 Test 要求）；追加 Cycle 明示允许的 `cancel_before_dispatch...` 用例；`evict_one` 增加 `ref_count == 0` 移除条件落实 Risks 既有不变量；`redirty...` 记为护栏。全部新增 helper（`finish_write_in_flight`/`finish_pages_in_flight`/`PendingClaims::{new,is_empty,contiguous_prefix_len,take_prefix}`/`spawn_flush_write`/`await_flush_write`/`finalize_evicted_page`/`spawn_evict_write`/`await_evict_write`）均有调用点，无死代码、无任务外抽象或防御分支；实现复杂度与 936 行 diff 中 651 行为测试支撑相称，不构成过度实现。偏差原因：测试夹具等价选择（Act 合理实现选择），无 Plan 遗漏/错误或破坏 Acceptance 的 Act 偏离。
- F10（独立复跑验证 — 本 Review 实跑，均 `CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2`，单目标/批内一次独立调用、`-- --test-threads=1 < /dev/null`、批间串行、未取仓库级全量锁）：
  - 定向：`cargo test --lib storage::buffer_pool -- --test-threads=1 < /dev/null` 退出 **0**，`10 passed; 0 failed; 0 ignored; 639 filtered out`（2026-12-22 14:20 实跑；含新增 6 用例与既有 4 用例）。
  - `cargo check --all-targets` 退出 **0**；仅既有告警：`.cargo/config` 弃用提示、未修改的 `tests/caller_operation_test.rs` `Write`/`Child` 未用导入、未修改的 `tests/wal_pair_integrity_test.rs::open_ok` dead_code；`src/` 与 `src/storage/buffer_pool.rs` 零告警，无新增告警。
  - B00（1 目标）：`cargo test --lib --bins -- --test-threads=1 < /dev/null` 退出 **0**：lib **648 passed; 0 failed; 1 ignored**，bins **0 passed; 0 failed; 0 ignored**。
  - B01（11 目标，与 Cycle 清单逐一对应、无重复无遗漏）：`cargo test --test storage_test --test file_storage_io_test --test write_failure_state_test --test concurrent_test --test checkpoint_test --test checkpoint_redo_reduction_test --test drop_persistence_test --test free_page_lifecycle_test --test backup_test --test btree_test --test release_durability_precondition_test -- --test-threads=1 < /dev/null` 退出 **0**：backup 7 + btree 10 + checkpoint_redo_reduction 9 + checkpoint 2 + concurrent 10 + drop_persistence 11 + file_storage_io 4 + free_page_lifecycle 12 + release_durability_precondition 2 + storage 21 + write_failure_state 3 = **91 passed; 0 failed; 0 ignored**。
  - 基线敏感性：见 F6（5 failed / 5 passed，退出 101；还原后 `git status --porcelain` 空、`git diff` 空）。
  - 沿用 Act Response 未失效结论：GREEN 后仅更新 `flush_claimed` 注释、最终代码由本 Review B00/B01 实跑覆盖；`ls tests/*.rs | wc -l` = 205。
- F11（规范与范围）：M13（见 F4）；M19（本 Review 全部 cargo 调用遵守 `--test-threads=1 < /dev/null`、独立调用、批间串行、无无过滤全量、未取全量锁）；M22（无新增直写出口、错误经既有 `Result`/`StorageError` 面）；M20/M23（未发现范围外实质缺陷，Experience Candidates None 核对无不符）；未改项目级 docs/milestones/modules/M/I/R/SNAPSHOT/Runbook/README/Issue，未触碰 `formal/`、Lean worktree、主仓库工作区；本 Review 仅在 change 分支追加本 Review 与后续 Iteration 产物（不改产品代码）。

**Evidence**

- 提交与现场：worktree `/home/daivy/projects/RTsql-changes/2026-12-21-ms70-transaction-durability-cancellation`，分支 `changes/2026-12-21-ms70-transaction-durability-cancellation`，HEAD `40500a1`（`git show --numstat 40500a1`：`src/storage/buffer_pool.rs` +876/-100、本 Cycle 文件 +60；2 文件）；工作区干净（Review 前）；`ls tests/*.rs | wc -l` = 205。
- 源码与 diff：`git show 40500a1 -- src/storage/buffer_pool.rs` 逐 hunk（14 hunks）；当前 `src/storage/buffer_pool.rs:1-809`（非测试实现）、`:810-1792`（测试模块，其中 `:1146-1792` 为新增 `ControlledWriteStorage` 与 6 个取消用例）；只读核对 `src/storage/page_frame.rs`、`src/storage/async_storage.rs`、`src/storage/file_storage.rs`、`src/storage/error.rs`（`JoinError`）、`src/transaction/manager.rs` 等调用面。
- 独立运行（本 Review 实跑，按 F6/F10 命令）：基线+新测试 RED 5 failed/5 passed 退出 101（断言原文见 F6）；还原后 `git status --porcelain`/`git diff --exit-code` 空；定向 GREEN 10 passed/0 failed/0 ignored 退出 0；`cargo check --all-targets` 退出 0（仅既有告警）；B00 lib 648/0/1 + bins 0/0/0 退出 0；B01 11 目标 91/0/0 退出 0。
- 沿用 Act Response 未失效结论：`cargo test --lib storage::buffer_pool` 修复后 GREEN 10/0/0、B00/B01 计数、`cargo check` 既有告警清单、既有测试夹具未改写、RED 5 失败/1 护栏披露；均经本 Review 独立复核或源码 diff 核对一致。
- 文档与规范：design D4、tasks T3/Iteration 001、本 Cycle Plan Context（`ready`，Gate 2 PASS）与 Act Response；proposal R3/R8；M13/M19/M20/M22/M23/M24。

**Follow-up Decision**

判 `accepted`：T3 实现与 design D4、Task Definition Required behavior/Invariants 逐项一致，ISS89 的四个写盘取消路径（`flush_all`/`flush_pages`/`flush_all_except`/`evict_one`）取消安全状态机、`PendingClaims` Drop 守卫、独立 task 终态收尾与 `clock_hand` 同步化均成立；A1（R3/S5）与 A2（R3/R8 受影响回归、无格式/API/依赖/身份证明/判定层变化）满足；无阻塞 Finding、无 Acceptance Gap（`redirty...` 基线通过已如实披露为护栏，不构成 Gap）。Minor 项 F8 不阻塞 Acceptance，记录不改。无需当前 Cycle 修复、无需 rework/replan、无需新专家咨询（沿用 design D4 已记录的 M24 backend/testing 结论，未出现新的领域判断分叉）。Iteration 001 完成，按 Iteration Map 展开 Iteration 002。

**Next Cycle**

None

**Next Iteration**

`.agents/changes/2026-12-21-ms70-transaction-durability-cancellation/iterations/002-tx-handle-and-cancel-terminality/000-initial.md`（Iteration 001 accepted 后按 Iteration Map 展开，Gate 2 PASS / ready）
