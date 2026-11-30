# Proposal — ms62-quiesced-backup-and-single-writer-guard

来源：MS62 停写备份与单写者守卫（`.agents/docs/milestones/MS62-quiesced-backup-and-single-writer-guard.md`，Consumes: I101）。用户 goal（2026-11-29 派发原文）：「继续规划实施下一个ms吧，遗留的几个问题全部在这轮工作进行解决，别的要求不变，开始吧」——三项遗留（ISS44、F10 文案族、SNAPSHOT 刷新）并入本 change；无 PK 表重复值疑似缺陷经并行 explorer 定性为非缺陷不登记（R14 注记，增补路径关闭）。用户 goal（2026-11-30 续派原文）：「继续规划实施下一个ms吧，遗留的几个问题全部在这轮工作进行解决，别的要求不变，开始吧」——已登记 ISS58（CALL write_row 参与库写闸门缺失）按「登记 → 本 Map 追增一轮增补 Iteration」路径并入为 Iteration 005（R15）；已登记 ISS59（auto-commit 路由 DML 附加目标写闸门缺失）按同路径并入为 Iteration 006（R16，005 Review accepted 后展开、004 收尾轮之前）。

## 需求清单

### A. 打开时残缺与孤立 WAL 检测（I101 后半 + runbook file-pair-backup-boundary 实测矩阵）

- **R1 残缺 WAL 打开点名**：读写打开时 WAL 尾部残缺（撕裂帧/不完整记录）→ 显式错误点名 WAL 路径与残缺位置，不静默忽略。现状（代码调查）：`WalReader::read_all_with_lsn` 对撕裂尾部经 `IncompleteRecord`/CRC 失败显式报错、恢复失败即开库失败——本条以刻画测试锁定现状并补足错误消息的路径点名；若实测发现仍静默的形态，按同机制补检测。
- **R2 孤立 WAL 打开点名**：同基名 `.wal` 与 `.db` 配对身份不一致（换库遗留/复制错位）→ 打开点名拒绝，不静默重放外来记录。机制见 design D1–D4（v2 格式头随机盐为配对锚 + WAL 身份帧）。新建空 `.db` 落在陈旧 `.wal` 旁（runbook 孤立场景）同面拒绝。
- **R3 陈旧位点打开点名**：`.checkpoint` 与 `.db` 配对身份不一致 → 打开点名拒绝。现状危害：陈旧位点 lsn ≤ 当前 WAL 文件长度时按位点过滤重放，静默丢弃位段记录（`recovery.rs:748` `redo_from`）。
- **R4 v1 旧格式库兼容面不变**：v1 头（明文盐恒零）继续按既有规则打开/查询/写入，不参与配对身份检查（无锚即无检查）；MS62 不承担旧库文件兼容（用户 2026-11-29：当前没有在用的库）。新增绑定只对 v2 新库生效。

### B. 停写备份与备份验证（I101 前半 + MS62 Scope）

- **R5 嵌入式停写备份入口**：库接口 `Database::backup_to(dest)`——写闸门 + 会话闸门停写覆盖强制 checkpoint 与拷贝全程（停写 → checkpoint → 拷 `.db` → 恢复写）；副本为单一 `.db` 完整字节；返回停写窗口内取样的逐表行数。只读会话与 `:memory:` 点名拒绝。
- **R6 CLI 备份入口**：`rtsql backup <db> <dest>`——库没有被其他进程打开时完成备份；源被占用（含 `rtsql serve` 运行期间）沿既有 advisory 独占锁面 `DatabaseLocked` → exit 4 点名拒绝。目标已存在 → 点名拒绝（不覆盖）。
- **R7 备份验证入口**：备份后在副本上打开（只读）、跑 `check_integrity`（无 error 级 finding）、逐表行数与窗口取样比对；任一不成立 → 非零退出并点名差异。备份与验证同批交付（I101 依据：单独交付备份只会让残缺备份更容易被信任）。
- **R8 README 备份说明修订**（双语）：备份入口用法、验证语义、文件族配对规则（含新检测行为）、手工恢复路径（副本 `.db` 放回原位后随源 `.wal` 重放仍自洽——备份窗口强制 checkpoint 保证副本即位点态）。

### C. 单写者守卫（MS62 Outcome 后半）

- **R9 单写者确定结论**：同一库句柄上并发开始写事务有确定结论——复现测试先行（观测现状），守卫落地（形态见 design D8 预裁定：排队 + 既有锁等待预算 → 点名错误）或复现证明不需要守卫则确立合同并记录。条目 Split signals 的拆出判断随复现结果在 Iteration 002 内裁定并记录。（修订注记 2026-11-30：守卫形态经 Iteration 004 / Cycle 002-rework 阻塞裁定精化为持有类别语义——显式事务登记持有独占、语句级持有共享、备份窗口独占，排队/预算/点名合同不变；裁定理由与被替代方案见 change design D15，验收面不变。）
- **R10 未接线行锁机制处置**：`src/transaction/row_lock.rs`（`RowLockTable`，仅 `transaction/mod.rs` 导出、无生产调用点）的处置在设计记录（design D8：保持不接线，归 I103 进程内多写者方向），不改行为。

### D. 遗留收口（用户 goal 指令并入）

- **R11 ISS44 残留验证与闭环依据**：`RTSQL_PROFILING` 已设置与未设置时主命令/import 的 stdout、stderr、退出码逐字节一致（旧三段计时表无残留）。代码事实：缺陷本体已由 MS58 T1（`0887ee3`，master 基点 `fd6bb7b` 的祖先）修复——`src/profiling.rs` 整文件删除、调用点全部去参、`cli_main_profiling_test.rs` 与 `diagnostics_statement_test.rs` 已翻转为无影响断言；ISS44 条目指向的两份 openspec 规格文件已随 2026-11-28 init 升级（`768c0f9`）退出工作区，闭环不再涉及规格改写。本轮交付：受影响回归集验证 + 真实 CLI 探针，闭环依据写入 Act Response，条目状态翻转归 experience-recorder。
- **R12 F10 文案族对齐**：`EXPLAIN` 包裹的写语句引用系统表名（`__tables`/`__columns`）时，计划期拒绝与未包裹的同面写语句一致（42P01 `Table '<系统名>' not found`），不再先行落入 `EXPLAIN of non-SELECT statements` 0A000。包裹与未包裹的写目标均为既有真实表时 0A000 守卫面不变；`EXPLAIN CREATE TABLE __tables` 包裹形态维持 0A000 守卫（与未包裹的 MS61 保留名守卫文案分属两层，差异记录于 design D9 不改）。
- **R13 收尾验证与状态同步**：收尾验证分级写入最后 Iteration（全量分批 M19 + 受影响回归集，论证见 design D11）；SNAPSHOT 刷新在 tasks.md 收尾 Iteration 清单登记，归收尾时 docs-maintainer 执行（用户本轮已要求）。
- **R14 ISS58 增补路径注记**：无 PK 表 INSERT 首列重复值 `Duplicate key` 疑似缺陷经并行 explorer 定性——无 PK 表为在档预期语义、非缺陷、不登记，本条注记职责完成（Iteration 000 Cycle 000 Plan Review 核对注记与定性一致）。
- **R15 CALL 写附加库取得参与库写闸门**（ISS58，2026-11-30 登记，增补轮 Iteration 005）：CALL 操作处理器经 `OperationContext::write_row` 写附加库（参与事务路径）时，在参与库自身写闸门上预算等待取得并按参与事务 id 登记持至事务终结——与路由语句的参与库写入（`execute_stage_in_tx_routed_gated` 附加写目标点）同型互斥；单写者不变量覆盖附加库参与事务路径。释放面沿 002 四族终结路径（组提交/回滚 roster 遍历、放弃回收、注册表随实例析构）；CALL 放弃场景的参与库回收触发点随本条补齐（同文件下一次写触发点自愈，不自锁）。路由语句写路径既有闸门行为、CALL 主库写路径（语句叶主库闸门）不变。
- **R16 auto-commit 路由 DML 写附加目标取得目标库写闸门**（ISS59，2026-11-30 登记，增补轮 Iteration 006）：auto-commit 语句的 DML 臂（`execute_stage_routed_gated` 的 Insert/Upsert/Update/Delete 臂，含 InsertSelect 归一递归形态）路由到附加目标库时，在目标库自身写闸门上预算等待取得——排队 + busy-timeout 预算 + `DatabaseLocked` 族超时，与 002/005 已落地合同同源；主库目标（`Arc::ptr_eq` 命中）零改动（语句叶已持主库闸门）。闸门持至本语句事务终结——auto-commit 语句即完整事务（begin/commit/abort 全在 DML 臂内完成），持至语句收口与语句叶主库闸门纪律同源；既有回收纪律适用：DML 臂既有回收触发点（目标库 `reclaim_abandoned_implicit_transactions`）先于新闸门获取（残闸自愈后再排队，不自锁）。单写者不变量覆盖附加库 auto-commit 路由路径：与持参与库闸门的显式事务路由写者（002）、CALL 参与写（005）及其他主句柄同路径写者互斥；语句终结即释放、注册表零残留；主库目标行为逐字节不变；附加库读路径不受闸门影响。可达面如实：仅 lib 跨主句柄共享附加 `Arc<Database>` 构造可达（`AttachRoute` 公开 API）；CLI/serve 单句柄单进程不可达——非裁剪，不可达面不虚构测试。

## BDD 场景草图

格式：前置状态 → 动作 → 可观察结果（→ 失败边界）。

### 备份（R5–R8）

- S1 Happy（CLI）：干净关闭的库（close 即 checkpoint，WAL 近空）→ `rtsql backup src.db /tmp/b.db` → 退出 0；副本 `b.db` 存在；验证行：integrity 无 error + 逐表行数一致。
- S2 未 checkpoint 尾部态（CLI）：源库被写入方 `kill -9`，`.wal` 有未决尾部（runbook 形态）→ `rtsql backup` → 打开即恢复重放 + 窗口内强制 checkpoint → 副本行数 = 含尾部事务的真值；源库重开行数一致。
- S3 拷贝中途失败：备份进行中进程被杀 → 目标留下部分 `.db` → 重跑 `backup` 因目标已存在被点名拒绝；单独打开该部分文件按既有损坏面（开库/完整性错误）点名，不被静默信任。
- S4 取消：调用方丢弃 `backup_to` future → `ResumeOnDrop` 先例保证 WAL 刷盘循环恢复；部分副本文件残留，重跑因目标存在拒绝（S3 同面）。
- S5 并发备份与写（嵌入式，同句柄）：备份窗口内另一任务发起写语句 → 写语句在入口等待（不产生脏页）→ 备份返回后写语句落地；副本行数 = 窗口态；源库后续写入全部可见。
- S6 并发备份与提交等待（嵌入式）：窗口开始时已在执行中的 auto-commit DML 先完成提交（写闸门顺序），backup 排其后；无死锁（锁序 write_gate → session_gate 与语句路径一致）。
- S7 加密库：`--key` 打开的加密源 → backup 副本字节同密文；带同钥验证通过；错钥验证按既有 InvalidKey 面失败。
- S8 源被占用（多进程）：`rtsql serve` 或任一进程持有源库 → `rtsql backup` 打开失败 `DatabaseLocked` → exit 4 点名（既有锁面）。
- S9 边界拒绝：`:memory:` 与只读会话调 `backup_to` → 点名拒绝零文件副作用；未决跨文件组存在（`has_pending_groups`）→ 点名拒绝，不产出不完整副本。
- S10 目标已存在：`dest` 存在（含上次失败残留）→ 点名拒绝，不覆盖。
- S11 手工恢复组合：副本 `.db` 放回原位（同基名）→ 打开成功；源 `.wal` 为备份后追加 → 重放自洽（副本即位点态）；源 `.wal` 为外来谱系 → R2 点名。
- S12 副本遇陈旧伴生：副本目录恰有其他谱系 `.wal`/`.checkpoint` → 打开按 R2/R3 点名（检测保护恢复件）。

### 打开时 WAL 检测（R1–R4）

- S13 残缺 WAL（刻画）：合法库 + 尾部被截断半帧的 `.wal` → 读写打开显式失败，错误点名 WAL 路径（现状已显式失败则锁定消息面；发现静默形态则补检测）。
- S14 孤立 WAL（runbook 矩阵第 7 行形态）：只重命名主文件遗留 98KB 孤立 `.wal`，原位新建/放入不同谱系 `.db` → 打开点名拒绝，不静默忽略。
- S15 同谱系伴生正常：v2 库自身 close/checkpoint 后的 `.wal`（含身份帧）→ 打开成功，行为与现状逐字节一致。
- S16 陈旧位点：库 A 的 `.checkpoint` 留在原地，`.db` 被替换为其他谱系文件 → 打开点名拒绝（否则位点 lsn ≤ wal_len 时静默过滤记录段）。
- S17 v1 旧格式库：v1 头旧库 + 任意伴生 → 打开/查询/写入行为与现状一致（legacy_compat 既有测试锁定），无配对检查。

### 单写者（R9–R10）

- S18 复现（观测，先行）：同一 `Database` 句柄两个任务各自 `begin()` → 写同一行 → 先后 `commit()` → 观测并锁定当前行为（代码调查预期：双方 begin 均成功、后提交者胜、先提交者更新被静默覆盖——复现以实际运行为准）。
- S19 守卫落地（按 D8 预裁定，复现成立时）：第二个写事务的第一个写语句在写闸门等待 → 预算内第一个事务提交后它继续（排队形态）；超过既有锁等待预算 → 点名错误（DatabaseLocked 族）。
- S20 复现证明不需要守卫的分支：若实测并发写事务已有确定且安全的结论（例如既有面已串行化/报错），守卫不落地，合同写入 Act Response 与 README（S19 相应作废，Acceptance 以「确定结论」为判据）。
- S21 读不受阻：守卫/写闸门持有期间读语句与只读打开不受影响（MVCC 读路径无闸门）。

### 遗留收口（R11–R12）

- S22 ISS44 探针：`RTSQL_PROFILING=1` 与未设置两态跑同一组主命令与 import → stdout、stderr、退出码逐字节一致；既有翻转测试（`cli_main_profiling_test.rs`、`diagnostics_statement_test.rs`）受影响批 GREEN。
- S23 F10 同面：`EXPLAIN INSERT INTO __tables VALUES …`（及 UPDATE/DELETE/CREATE INDEX/ALTER/TRUNCATE 六族）→ 计划期 42P01 `Table '__tables' not found`，与未包裹逐字节同面；`EXPLAIN INSERT INTO real_t …` 维持 0A000 `EXPLAIN of non-SELECT statements`（`explain_test.rs` 既有锁定不变）；未包裹六族 42P01 面不变（`system_table_test.rs::write_targets_keep_plan_time_rejection` 不变）。

### ISS58（R15；并发场景经 lib 双主句柄共享附加 Arc 构造——附加文件互斥只在跨主句柄面可达，同句柄全部语句经主库闸门串行）

- S24a 排队互斥（Happy）：主句柄 M1 的 CALL 写附加文件 F 行中（F 闸门未取，现状缺口），主句柄 M2 显式事务路由写 F 已持 F 参与库闸门 → 现状两者并发写 F（RED 观测：M2 写语句在 CALL 行中即成功落地）；修复后 CALL 参与写取得 F 闸门 → M2 的后续写语句排队至 CALL 语句收口后落地，两写者先后完整落地、终值一致（零丢失更新）。
- S24b 预算超时（Sad）：CALL 行中持有 F 闸门 → 另一主句柄零预算写 F → 即时 `DatabaseLocked` 族点名（与跨进程占用同一合同）；CALL 收口（提交/回滚）释放后重试成功。
- S24c 放弃自愈（Edge）：CALL 中途被放弃（future 于 await 点丢弃）→ 主库与参与库守卫析构登记 → 同一附加文件的下一次写触发点（CALL 参与路径与路由 DML 目标路径同纪律）回收释放 → 后续 CALL 正常执行，不自锁（现状无闸门不构成 RED，RED 于闸门落地后、触发点补齐前观测）。
- S24d 读不受阻：F 闸门持有期间对 F 的读语句与只读打开不受影响（MVCC 读路径无闸门——S21 同面）。
- S24e 主库面不变（组合回归）：CALL 主库写仍经语句叶主库闸门（显式事务持主库闸门时 auto-commit CALL 零预算即时 `DatabaseLocked`）；显式事务内 CALL 与同事务路由语句共享参与事务 id——闸门防重入命中即直进，无双取；组提交/组回滚 roster 遍历释放 CALL 登记的参与闸门（002 `group_*_releases_participant_gates` 同族扩展到 CALL 登记形态）。

### ISS59（R16；并发场景经 lib 双主句柄共享附加 Arc 构造——同 005 可达面口径，同句柄全部语句经主库闸门串行）

- S25a 显式事务写者互斥（Happy/排队）：M1 显式事务路由写附加文件 F 首写成功（002 参与闸门点登记持至终结，语句返回闸门仍在）→ M2 auto-commit 路由 DML 写 F 零预算即时 `DatabaseLocked`（现状成功 = RED，互斥缺失实证）→ M1 提交释放 → M2 重试成功，两写者先后完整落地、终值一致（零丢失更新）。
- S25b CALL 参与写互斥（组合路径）：M1 CALL 写 F 行中（005 参与闸门 + handler Notify 控点）→ M2 auto-commit 路由 DML 写 F 零预算即时 `DatabaseLocked`（现状成功 = RED）→ CALL 收口（提交）释放 → M2 重试成功。
- S25c 释放零残留（Edge）：M2 auto-commit 路由 DML 完成后，M1 侧显式事务路由首写与 CALL `write_row` 零预算即时成功——闸门随语句事务终结释放、注册表零残留；终值断言锁定全部写者落地、回滚行不落地（既有纪律不变）。反方向（auto-commit DML 行中持闸门观测）无确定性控点（DML 臂无 handler 挂点）——以本场景的完成态零残留断言 + S25a/S25b 的行中方向合成互斥证明，如实注明非对称。
- S25d 读不受阻：F 闸门持有期间对 F 的 SELECT（直读与路由读）正常返回（S24d/S21 同面）。
- S25e 主库面不变（组合回归）：主库目标 auto-commit DML 行为逐字节不变（DML 臂 ptr_eq 分支不取目标闸门——语句叶已持主库闸门，无条件获取将与非重入 Mutex 自锁）；同句柄显式事务持主库闸门时 auto-commit 写零预算 `DatabaseLocked` 既有面（002 `auto_commit_write_times_out_while_tx_holds_gate` 族）不变；InsertSelect 归一递归恰一次进入 DML 臂、附加目标单次获取无双取自锁。

## 明确不做（Non-goals）

- `rtsql serve` 运行期间的备份入口（MS62 Non-goals：两条候选路径需设计决定，与「CLI 与 serve 没有操作注册通道」现行决定冲突）。serve 持库时 `rtsql backup` 按占用拒绝（S8），这是占用面不是备份入口。
- 不停写的在线备份与 WAL 分段化（I102）、进程内多写者（I103）、跨进程多写。
- 行级写锁接线（`RowLockTable` 保持不接线，归 I103）。
- 旧库文件兼容（v1 库不参与配对身份；当前没有在用的库——用户 2026-11-29）。
- 无 PK 表 INSERT 首列重复值——explorer 定性为非缺陷不登记（R14 注记关闭，2026-11-30）；已登记 ISS58（write_row 参与库闸门）经 R15/Iteration 005 承载，不再是 Non-goal；已登记 ISS59（auto-commit 路由 DML 附加目标闸门）经 R16/Iteration 006 承载，不再是 Non-goal（2026-11-30 goal 续派并入）。
- ISS44 条目状态翻转（recorder 职责）、ISS58/ISS59 条目关闭（recorder 职责）与 SNAPSHOT 刷新正文（docs-maintainer 收尾职责）——本轮只交付验证、修复与登记。
- 增量备份、备份调度、远程目标、备份并发多副本管理。

## 场景缺口声明

按公共规则 › BDD 扫描后的默认假设（goal 派发授权下按全局最优条款采用，记录于此供否决）：

1. 备份目标为单一 `.db` 文件路径（不自动携带 `.wal`/`.checkpoint`）；目标解析沿 `resolve_db_path` 裸名语义（裸名 → `$RTSQL_HOME/db/<名>.db`）。
2. `rtsql backup` 默认执行验证（R7 同入口），不设 `--no-verify` 开关。
3. 单写者守卫形态预裁定为「排队 + 既有锁等待预算 → 点名错误」（design D8），复现结果可推翻：推翻时守卫不落地或形态改判，均在本 Iteration 内记录并调整 Acceptance 表述。（形态改判记录 2026-11-30：Iteration 004 / Cycle 002-rework 阻塞裁定按本条授权将持有结构改判为持有类别语义〔design D15〕——「排队 vs 拒绝」的取舍不变，S19/S21 场景表述不因此变化。）
4. 备份验证的行数比对源为停写窗口内取样（backup_to 返回值），不是验证时刻的源库实时行数。
5. （Iteration 005 / R15）CALL 参与库写闸门形态与 `execute_stage_in_tx_routed_gated` 附加写目标点同型：预算等待取得、按参与事务 id 登记进参与库持有注册表、持至事务终结、`tx_write_gate_held` 防重入；auto-commit CALL 的语句即完整事务，持至语句收口（组提交/组回滚/放弃回收三终结路径释放）。锁序沿「自身主库闸门 → 参与库闸门」既有全局单向序。
6. （Iteration 005 / R15）同文件多写者跨多附加文件理论上可构造获取序环（两主句柄各以相反次序写两个附加文件）——与 002 既有形态同源（闸门按语句次序取得、持至事务终结），预算上限兜底为 `DatabaseLocked`，不新增环检测机制（002 Risks 已接受边界，005 不扩大）。
7. （Iteration 006 / R16）auto-commit 路由 DML 附加目标闸门形态与语句叶主库闸门的 auto-commit 纪律同源：DML 臂内目标库 `acquire_write_gate()` 预算等待取得、语句级作用域持至本语句事务终结（auto-commit 语句即完整事务——begin/commit/abort 全在臂内；不进持有注册表：注册表服务跨语句存续的事务（显式事务、CALL 参与事务），本路径事务不跨语句，登记形态反而要求在两条 `transaction_manager.abort` 直连路径新增显式释放调用、漏一即永久残闸，而语句级作用域可观察行为逐点等价且放弃零残留）。主库目标（`Arc::ptr_eq` 命中）零改动。锁序沿「自身主库闸门 → 参与库闸门」既有全局单向序。
