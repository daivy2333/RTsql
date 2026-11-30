# Iteration 004 / Cycle 000: 收尾全量回归与状态交接（T12）

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T12
- Inherited scope: R13（proposal › 需求清单 C 节）与 design D11 全部内容；Iteration Map 全部实施轮（000、001、002、003、005、006）已 accepted——本 Iteration 只消费其稳定结果，不修改任何交付面。Starting point 引用 Iteration 006 最终 Act Response 的改动与验证结论及 accepted Review（006 HEAD = `6f45e20`：pipeline.rs DML 臂 +24 单点闸门获取段、single_writer_guard_test +313 纯新增 5 用例；受影响批 5 目标 49/0、lib 566/0/1、零新增警告、rustfmt 洁净；产生后本 Iteration 零代码改动，覆盖不变）。收尾验证分级 = **全量档**（分级论证在档，见 Investigation Facts 5），执行配方沿 `.agents/runbooks/m19-batched-full-regression.md`（要点已内联于 Investigation Facts 1，Act 无需回读 runbook 即可执行）。
- Excluded scope: 不实施、不改 `src/` 与 `tests/`；ISS44/ISS58/ISS59 条目翻转与关闭（experience-recorder 职责）；SNAPSHOT 刷新正文（docs-maintainer 收尾执行——本 Iteration 只写交接登记清单）；benches、交叉构建、macOS（Map Non-goals）；OpenSSL feature 交叉面（在档 Non-goal）。

**Objective**

- 全量分批回归执行完毕且**每一批各自 0 failed**（逐批退出码 + passed/failed/ignored 计数批次表在案；缺一批不得声明全量通过）；覆盖对账 missing 0 / extra 0 / duplicate 0；总数对账与差额归因齐全；收尾场景表/自检清单逐项完成（CLI 真实入口场景的当轮执行与沿用分工明确，沿用项注明来源与覆盖未变化依据）；SNAPSHOT 刷新交接登记清单写入 Act Response（不执行刷新）；change 结构自检四项逐项核对通过。

**Investigation Facts**

- Starting point: 分支 HEAD = `6f45e20`（Iteration 006 accepted 后本 Cycle 展开轮提交；src/ 相对 branch base `fd6bb7b` 的在案改动 = 000 打开路径配对检测、001 backup_to 与 CLI backup、002 写闸门基建、003 pipeline.rs F10 单匹配臂、005 CALL 参与闸门、006 DML 臂目标闸门；tests/ 在案改动见 Investigation Facts 3）。本 Iteration 零产品代码、零测试代码改动预期。

- Current-State Evidence（HEAD=`6f45e20` 当次读取/只读 git 实测）：

  1. **执行配方（runbook m19 要点内联，完整纪律以本条为准执行）**：
     - 第 1 批（B00）单独跑库与二进制目标：`cargo test --lib --bins -- --test-threads=1`（一批覆盖 lib 与 bin 两个测试目标）。
     - 文件批次：`ls tests/*.rs | sort` 取**执行时实际**文件集合的字典序，按**等分批次规则**切分——文件数 = N，文件批数 B = ceil(N / 12)，前 (B × 12 − N) 批各取 11 个目标、其余各取 12 个（校验：11×(B×12−N) + 12×(N−B×12+B) = N，每批规模 ∈ {11, 12} 落在 8–12 区间）；每批一次独立调用 `cargo test --test <f1> ... --test <fk> -- --test-threads=1`；`--lib --bins` 单独成第 B+1 批。
     - 计数读取（单步管道只计数不判定；模式冒号后有一个空格）：`cargo test --test <f1> ... -- --test-threads=1 2>&1 | grep -E "^test result: "`；每批记录退出码与 passed/failed/ignored 三项计数。
     - 批间**严格串行**（同一时刻只有一批在跑）；全量结论 = 每一批各自退出码 0 且摘要行 failed 0；缺一批不得声明全量通过。
     - 失败处理（runbook 在案纪律）：某批 failed → 先单独复核该用例、再一次整批复核（失败后判定偶发的一次复核；通过按通过处理并注明首跑失败）；cargo 在首个失败目标后**中止该批后续目标**——复核必须重跑整批，否则把未执行误记成通过；`^test result:` 无空格会误命中模块名 `result` 的单元测试行（`test result::tests::…`），计数只读冒号后带空格的摘要行、同一批不因此重复启动；判定失败归因不明时不重复整轮全量，只对疑点定向审计；失败测试与本 change 无关时不改其他模块迁就，失败测试名写入 Act Response 并停止。
  2. **规划时参考数（执行时必须重新生成并对账）**：`ls tests/*.rs | wc -l` = 186（HEAD 当次实测）⇒ B = ceil(186/12) = 16，前 16×12−186 = 6 批各 11 + 10 批各 12 = 186（校验 66+120=186），+ B00 共 **17 批**。对账基准 = 执行时实际 `ls tests/*.rs | sort` 输出（执行时重新生成后与批次表 diff 一致才算对齐），不以本条预排为准。
  3. **本 change 对 tests/ 的改动面（branch base `fd6bb7b` → HEAD diff 实测，差额归因的逐文件依据）**：新增 4 文件——`backup_cli_test.rs`（+404）、`backup_test.rs`（+343）、`single_writer_guard_test.rs`（+1155，含 005/006 增补用例）、`wal_pair_integrity_test.rs`（+308）；修改 7 文件——`checkpoint_redo_reduction_test.rs`（+8）、`checkpoint_skip_test.rs`、`checkpoint_test.rs`、`encryption_test.rs`（重构，净删）、`file_header_test.rs`（v2 面更新）、`recovery_test.rs`、`system_table_test.rs`（+43，含 003 F10 同面新用例）。目标数与用例数相对任何既有基线必变——旧全量基线（MS61 收尾）不作通过判据，差额按「新增文件用例数 + 既有文件增量」逐文件归因（runbook 基线失效规则）。
  4. **CLI 真实入口场景分工事实（收尾场景表的沿用项依据）**：①011 交付的 `backup_cli_test.rs` 6 用例全部真实子进程观察（占用 exit 4 点名源路径、S1 一行汇总、S10/S3、S12 外来伴生、S7 加密/错钥 exit 5、`--help` 含 backup）——自动化，随全量批**当轮执行**；②003 的 S22 真实 CLI 两态探针（`RTSQL_PROFILING` 设置/未设置 9 通道 diff 两轮全部 IDENTICAL）已当轮执行在案（`eb88da2` Act Response）；③002 的 README 单写者段人工核对（构建 → 对照 `--help` 与文案）与 001 的 README 备份段人工核对记录在案；④README.md/README.zh-CN.md 自 `1967454`（002）后零变化、`RTSQL_PROFILING` 面代码自 003 后零触碰（本 Cycle 展开轮只读 git 核实：`git diff eb88da2..HEAD -- README.md README.zh-CN.md` 为空；005/006 改动均在附加目标路由路径——单句柄 CLI 无 AttachRoute，ptr_eq 回落分支零获取，不触及探针与 README 文案对应行为）。
  5. **收尾验证分级论证（design D11 在档，两级预算情形同时成立）**：①改动触及跨模块公共面——`.db` 格式头 v2（数据格式）、WAL 帧序列与位点格式（编码与生命周期原语）、打开路径（全模块共享入口）；②到达里程碑门槛（MS62 收尾）。配方沿 runbook m19；并发类判定（backup_test 固定重复 20 次形态、single_writer_guard_test 零预算即时判定）为测试内置的计划声明允许形态，非放宽。
  6. **SNAPSHOT 刷新交接登记项材料（tasks.md 头部与 proposal Non-goals 在档）**：ISS44 闭环依据（003 Act Response）、ISS58/ISS59 修复交付（005/006 Act Response）——三条目翻转/关闭归 experience-recorder；SNAPSHOT 须刷新的事实面 = v2 文件族配对身份与打开拒绝面、`rtsql backup` 入口与自带验证、单写者守卫合同（排队 + 预算 + `DatabaseLocked` 族 + busy-timeout 通道）、附加参与闸门两形态（CALL `write_row` + auto-commit 路由 DML 目标）——正文刷新归 docs-maintainer 收尾执行，本 Iteration 只登记清单。
  7. **change 结构自检四项的材料位置**：tasks.md（任务清单 T1–T14 全部归属 Iteration、Iteration Map 含增补 003/005/006、平衡审计七条）；design.md（D1–D14 决定与实现行为对照）；iterations/ 七目录（000/001/002/003/005/006 实施轮 + 004 本轮，各含 Cycle 文件）；各实施轮 Cycle 的 `Review Result: accepted` 与 Act Response `Status: reported`。

**Task Definitions**

### T12: 收尾全量回归批次执行 + 三项对账 + 收尾场景表/自检清单 + 交接登记

- Requirement/Scenario: R13。
- Depends on: 000–003、005、006 全部 accepted（006 Review accepted 已完成，本 Cycle 展开即满足——Map 顺序的最后一个 Iteration）。
- Targets: 无产品代码/测试修改目标（验证执行与登记轮）；产物 = 本 Cycle Act Response 内的批次表、三项对账、收尾场景表、自检清单、SNAPSHOT 交接登记。
- Current behavior: 本 change 收敛工作区上无当次全量结论——各实施 Iteration 只执行受影响回归集；既有全量结论属 MS61 收尾，对含本 change 改动的工作区已失效（Investigation Facts 3 的改动面未被其覆盖）。
- Required behavior: ①全量分批回归（B00 + 文件批）执行完毕，每批退出码 0、摘要行 failed 0，批次表逐批三项计数在案；②覆盖对账：执行时实际文件集合 vs 批次表逐项比对，missing 0 / extra 0 / duplicate 0；③总数对账：目标数与 `test result:` 行数两个口径都写明（lib+bins 一批产出两条摘要行），与参考基线的差额按「新增 4 文件用例数 + 7 个既有文件增量」逐文件归因（基线数字只作参考、不作判据）；④收尾场景表逐项：自动化锁定面（S1–S21、S23、S24a–e、S25a–e 的测试面 + `backup_cli_test` 真实子进程面 + `cli_main_profiling_test`/`diagnostics_statement_test` 翻转面）随全量批当轮执行覆盖，逐项列出「场景 → 锁定测试目标」；两项沿用——S22 真实 CLI 两态探针（来源：003 Act Response 两轮 9 通道 IDENTICAL）与 R8 README 人工核对（来源：001 备份段 + 002 单写者段 Act Response 记录）——各注明来源与覆盖未变化依据（Investigation Facts 4）；⑤SNAPSHOT 刷新交接登记清单（Investigation Facts 6 的条目翻转三项 + 事实面四项）写入 Act Response；⑥change 结构自检四项（Investigation Facts 7）：tasks 状态与实际完成一致、design 与已实现行为一致、Iteration/Cycle 文件齐全（含增补 003/005/006）、`Review Result` 与流程状态一致——逐项核对并写结论。
- Preserve: `src/` 与 `tests/` 零修改；ISS 条目与 SNAPSHOT 零触碰；串行纪律（批内 `--test-threads=1`、批间顺序）不放宽；不新增判定脚本/封装命令/判定层（计数只用 runbook 的单步管道）；不因无关失败修改其他模块。
- Forbidden: 不为缩短耗时恢复并行或砍批次；不把基线数字匹配当作通过判据；不因批次失败重排/隐藏批次表；不执行 SNAPSHOT 正文刷新或 ISS 条目改写（归 docs-maintainer/recorder）。
- First test: 无——本任务为验证执行与登记轮，无产品变更，不适用「没有先行测试不变更」（无变更即无先行测试对象；Map 既定收尾轮先例 MS61 003-final-regression 同构）。
- GREEN condition: Required behavior ①–⑥ 全部满足并逐项记录于 Act Response。
- Verification: ①–③ 按 Investigation Facts 1 配方执行并按 runbook 失败处理；④⑤⑥ 按 Investigation Facts 4/6/7 逐项核对。失败含义：任一批复核后仍 failed → 停止（Stop when）；对账任一项非 0 → 批次表缺陷，停止修正批次表后重跑缺失面（缺批不得声明全量通过）。
- Stop when: 任一批单用例复核 + 一次整批复核后仍 failed → 写入 Act Response（失败测试名 + 首跑/复核计数）并停止交用户/Plan——无关失败不迁就；覆盖对账 missing/extra/duplicate 任一非 0 → 停止；差额无法逐文件归因 → 停止；发现需要修改 `src/` 或 `tests/` 才能通过的失败 → 停止（超出本 Iteration 范围，返回 Plan）。

**Invariants**

- 全量结论的唯一形态：每一批各自 0 failed；缺一批不得声明全量通过；批次表（批号、目标列表、退出码、passed/failed/ignored）完整保留在 Act Response。
- 串行不放宽：`--test-threads=1`、批间顺序、不并发启动多批。
- 判定只用 cargo 原生退出码与输出 + runbook 单步计数管道；不新增脚本、封装命令、专用参数或判定层。
- `src/`、`tests/`、ISS 条目、SNAPSHOT 零修改；本 Iteration 不创建 Evidence 目录（批次表与计数写入 Act Response 足够，可低成本重跑）。

**Acceptance**

- A25（R13 → T12）：全量分批回归 0 failed（批次表 + 覆盖对账 missing 0 / extra 0 / duplicate 0 + 差额逐文件归因齐全，两个计数口径写明）；收尾场景表/自检清单逐项完成（自动化面当轮执行映射明确，沿用两项注明来源与覆盖未变化依据）；SNAPSHOT 刷新交接登记在案（docs-maintainer 执行、recorder 条目清单在案）；change 结构自检四项逐项通过。
- 映射：R13→T12（A25）；First Test 映射沿 change `tasks.md` RTM（R13 行 = M19 批次表 + 对账，Iteration 004 Act Response）。

**Verification**

- 全量批次（Iteration 004 完成判据，全部串行）：B00 `cargo test --lib --bins -- --test-threads=1`；文件批按执行时实际 `ls tests/*.rs | sort` 等分切分（B = ceil(N/12)，前 B×12−N 批各 11、其余各 12）逐批 `cargo test --test <f1> ... --test <fk> -- --test-threads=1 2>&1 | grep -E "^test result: "`；逐批记录退出码与三项计数。规划时参考 N=186 ⇒ 17 批（Investigation Facts 2）。
- 收尾场景表分工（完成判据组成部分，Act Response 逐项列出）：
  - **当轮执行**：S1/S2/S3/S7/S8/S10/S12（001 交付的 `backup_cli_test` 真实子进程 + `encryption_test`）→ 全量批对应目标；S5/S6（`backup_test` 固定重复形态）；S9（`backup_test` 拒绝面）；S13–S16（`wal_pair_integrity_test`）；S17（`legacy_compat_test`）；S18–S21（`single_writer_guard_test` 002 族 + `explicit_tx_test`/`concurrent_test`）；S22 翻转测试面（`cli_main_profiling_test`/`diagnostics_statement_test`）；S23（`system_table_test` F10 同面新用例 + `explain_test` 0A000 锁定）；S24a–e（`single_writer_guard_test` 005 族）；S25a–e（`single_writer_guard_test` 006 族）——全部随全量批当轮执行，Act Response 按「场景 → 目标 → 批次号」列出映射。
  - **沿用**（两项，注明来源与覆盖未变化依据）：S22 真实 CLI 两态探针——来源 `eb88da2`（003 Act Response，两轮 9 通道 IDENTICAL）；覆盖未变化依据 = 探针覆盖 `RTSQL_PROFILING` 面（`src/profiling.rs` 已删除、grep 零残留），其后该面代码零触碰，005/006 改动均在附加目标路由路径（单句柄 CLI 无 AttachRoute、ptr_eq 回落分支零获取），不进入探针执行路径（006 Review 独立核实在案）。R8 README 人工核对——来源 001 Act Response（备份段样例执行 + `--help` 一致）与 002 Act Response（单写者段 `--help` 对照）记录；覆盖未变化依据 = README 双语文件自 `1967454` 后零变化（只读 git 核实，展开轮已核）。
  - 人工验证规则：两项沿用均为已执行记录的直接沿用（来源在案），本 Cycle 无新增人工步骤；若 Act 执行中发现沿用依据被失效（如 README 再变化——以当次只读 git 检查为准），该项改当轮人工执行，最短步骤 = 构建 `rtsql` → 执行 README 样例命令 → 所见与文案一致（一句话记入 Act Response）。
- SNAPSHOT 交接登记与结构自检：按 Investigation Facts 6/7 清单逐项核对，结论写入 Act Response。

**Gate 2 Readiness**

PASS——Step 5 审查 11 项逐项通过：无 TBD/TODO（批次配方、等分规则、计数管道、对账口径、场景分工、自检清单、停止条件全部单值写明）；无需求裁剪（R13 全覆盖；R8/S22 人工项以「沿用 + 覆盖未变化依据」如实登记，失效即转当轮执行，非放水）；tasks/design/Cycle 一致（004 条目 Verification boundary = 全量档 + runbook 配方 ↔ 本 Cycle Verification 逐项一致；design D11 分级论证在档且两级预算情形同时成立；T12 与 Map 一致）；Current-State Evidence 全部来自当次只读实测（N=186 计数、tests/ 改动面 diff、README/探针面零变化 git 核对、runbook 配方内联）；Task 含完整执行依据与 GREEN/停止条件；影响面与执行入口已定位（批次命令单值、场景映射表齐备）；无关范围零触碰（src/tests/ISS/SNAPSHOT 全部排除且进入 Preserve/Forbidden）；Map 覆盖全部任务且收尾分级明确（004 为最后 Iteration，全量档论证成立）；新 Act 只读公共规则 + 本 Cycle 即可执行第一批（配方、参考批数、失败处理全部内联）；非实质未知项仅执行时实际文件数与批次数（已声明执行时重新生成，属环境事实非设计未知）；验证直接证明目标行为——每批退出码与 failed 计数即判定，无身份证明机制、判定层或自引用验证。goal 派发授权覆盖本 Gate 的用户批准检查点（Gate 2 对 004 Cycle 放行），检查标准未降低。

**Persisted Evidence**

（省略——none：批次表、三项计数、对账与归因写入 Act Response 即可；全量回归可由批次命令低成本重跑，无不可复现结构。）

**Risks and Notes**

- 全量 17 批串行耗时较长——分批本身即为避免长时独占机器的 runbook 设计；批间可分次执行（每批独立调用），已跑批次结论在代码未变时沿用，恢复执行时重新检查最近边界并核对工作区未变化。
- `encryption_test.rs` 在本 change 中重构（净删行），批内计数以当次实际输出为准，不按任何历史计数预判；`cli_test.rs` 两个长期 `#[ignore]` 校准/诊断用例为已知基线形态（runbook 在案），ignored 非 failed。
- 并发类用例判定方式已内置（固定重复 20 次形态 / 零预算即时判定），属计划声明允许形态；若全量中出现疑似偶发失败，按 runbook 失败处理执行一次复核，不重复整轮。
- 差额归因若与 MS61 基线不可直接对齐（基线早已失效），以 Investigation Facts 3 的改动面逐文件计数为准——通过判据只有「每批 0 failed」，基线仅作参考叙述。
