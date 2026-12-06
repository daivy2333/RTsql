# Iteration 000 / Cycle 001: ADD/DROP CONSTRAINT 语句提交点刷盘（rework）

## Plan Context

- Status: ready
- Cycle Type: rework

**Cycle Scope**

- Change tasks: T1, T2, T3（rework 属本 Iteration 既有范围；repair item 映射 T3 的 R4/持久化域）
- Acceptance gaps: R4「约束增删在语句边界持久」的崩溃半面——语句成功返回后、close/checkpoint 前崩溃 ⇒ 已提交约束静默丢失（design D19；来源：Iteration 002 Cycle 000 Act Response Issue 候选 + 2026-12-06 Plan Review 代码核实与定性）。
- Repair items: T3-R1（`alter_add_check`/`alter_drop_check` 补语句提交点有序刷盘 + 崩溃边界先行测试）
- Inherited scope: Iteration 000 Cycle 000 交付的全部行为面（S1–S7 全部既有断言保持绿）；`alter_add_column` 骨架同型的窄化等待/catalog-first/补偿回退纪律；MS63 `update_table_checks` 通道及其余消费面；写闸门与语句边界纪律；M19 测试纪律。
- Excluded scope: FK、RENAME、ADD COLUMN 带约束、差分与全量收口；`update_table_checks` 既有签名与其余消费面（ADD COLUMN 带 CHECK / DROP COLUMN 连带删约束——由同语句列数提交点刷盘覆盖，零改动）；WAL 意图通道（D19 备选否决在案）。

**Objective**

`ALTER TABLE ADD/DROP CONSTRAINT … CHECK` 语句成功返回后即崩溃持久：checkpoint 前（close 前崩溃、WAL 落盘脏页丢失）重开，约束增删保持生效——与 create_table / ADD COLUMN / CREATE INDEX 的既有 DDL 提交点刷盘纪律一致（D19）；既有 S1–S7 全部断言与回归集保持绿。

**Background**

来源：Iteration 002 Cycle 000 Act Response Experience Candidates 报告的 Issue 候选（态 B 夹具首版实测：ADD CONSTRAINT 成功 + 崩溃重开后 CHECK 不生效）。2026-12-06 Plan Review 定性：**Iter000 既有 Acceptance（R4/design 背景「走既有 DDL 语句边界持久纪律」）的未满足项**，非超出验收边界的新缺陷——依据：① 先例族四入口（create_table、`update_table_column_count_ddl`、`publish_narrowed_table_row`、`append_secondary_index`）全部提交点刷盘，`alter_add_check`/`alter_drop_check` 是唯一无提交点的目录 DDL；② D2 明载「catalog-first + 失败补偿沿 `alter_add_column` 纪律」，该纪律含提交点刷盘；③ 丢失的是**已提交语句的完整效果**，超出「失败零副作用」「不留半状态」任何可接受语义。落位 (a)（本 rework Cycle）而非并入 Iteration 003：故障域属 Iter000 诊断边界（`update_table_checks` 通道），与 003 的回填/迁移/登记守卫不同域、验证边界（崩溃窗口往返）不重合；004 Non-goals 排除功能改动。Iter000 Cycle 000 Review Result 已 `accepted`（冻结，不可恢复当前 Cycle 修复）→ rework Cycle 是唯一承载路径（MS66 Iter005 先例同型）。

**Investigation Facts**

- Starting point: 本 Iteration Cycle 000 `accepted` 现场（`254a4e6`）+ Iteration 001（`5b02a76`）+ Iteration 002（`12362e7`，HEAD，工作区干净）。Cycle 000 交付的行为面与验证结论沿用（来源：本文件 Cycle 000 Act Response「验证」节 + 2026-12-06 Plan Review 沿用记录——工作区自 Act 运行后无变化）。
- Current-State Evidence（全部经 2026-12-06 Plan Review 在 `12362e7` 现场读码确认）：
  - **缺口现场**：`alter_add_check`（`table_manager.rs:2018`）在 `:2049` 调 `Catalog::update_table_checks`，`alter_drop_check`（`:2111`）在 `:2151` 同型——两处返回值丢弃、无任何刷盘；语句提交 = 内存 `TableMeta` 换入 + outcome `Ok`。`Catalog::update_table_checks`（`catalog.rs:967`）返回 `Option<PageId>`（变更页），无刷盘。
  - **刷盘先例族（全部提交点刷盘）**：`create_table` 路径 `catalog.rs:360-381`——「The table row last: its existence on disk is the commit point」ordered flush：先刷其余脏页、最后刷提交页；新副本落新页时**前尾页链接字节属提交点**（`commit_pages` 含 prev tail）。`update_table_column_count_ddl`（`catalog.rs:553`，ADD/DROP COLUMN 提交点）、`publish_narrowed_table_row`（`:626`）、`append_secondary_index`（`:955`，CREATE INDEX 提交点，doc 明载「a reopen either sees the registration with a durable tree or no registration at all」）。`flush_commit_point` 定义 `catalog.rs:390`（`flush_all_except` → `flush_pages`，私有）。
  - **`update_field_in_chain` 两种更新形态**（`catalog.rs` 私有，`update_field_in_chain` 定义区）：同长就地更新（返回变更单页）；变长更新 = `append_to_chain` 落链尾新副本 + 删旧槽（旧槽页与新副本页均变更；新副本落新页时前尾页链接亦变更）。
  - **既有消费面零改动依据**：ADD COLUMN 带 CHECK 与 DROP COLUMN 连带删约束经 `update_table_checks` 的写入由同语句的 `update_table_column_count_ddl` / `publish_narrowed_table_row` 提交点刷盘覆盖（最终行副本含约束节），本修复不触碰。
  - **测试现场**：`tests/alter_constraint_evolution_test.rs`（6 用例：3 lib + 3 CLI）；崩溃夹具先例：`tests/rename_table_test.rs:426-429` `crash()`（`wal_buffer.shutdown()` + drop 不 close ⇒ 脏页丢失、WAL 落盘）与 `tests/drop_persistence_test.rs:72-77` 同型。
- Code and Critical Path: `Catalog` 新公共包装（更新 + 提交点有序刷盘一体——`update_table_column_count_ddl` 形态同型）→ `alter_add_check`/`alter_drop_check` 改调包装（骨架、补偿、outcome 回退、换入逐字节不变）→ 崩溃边界先行测试（RED → GREEN）→ 回归。状态所有权不变：目录约束节唯一权威在 `__tables` 行尾段，本修复只让提交点页在语句边界落盘。

**Implementation Guidance**

- 提交页集合按 `update_field_in_chain` 实际变更面组装：就地形态 = 变更页；变长形态 = 新副本页 + 旧槽页 +（新副本落新页时的）前尾页链接页——create_table ordered-flush 先例（`catalog.rs:368-381`）同型，提交页最后刷。
- 包装属 catalog 层（`flush_commit_point` 私有，TableManager 不可直呼）；`update_table_checks` 既有签名与返回值零改动（其余消费面不迁移）。
- 刷盘失败 ⇒ 语句失败路径（outcome `Err`）：此时约束节脏页已部分落盘的可能形态沿既有补偿臂处理——补偿恢复旧清单 + 回退不换入（既有纪律，不新增协议）；失败语义在 Response 记录实际观察。
- 非实质裁量留给 Act：包装命名、提交页集合的内部枚举辅助拆分、测试用例组织。

**Task Definitions**

### T3-R1: ADD/DROP CONSTRAINT 语句提交点刷盘（崩溃边界持久）

- Requirement/Scenario: R4（S7 的崩溃半面——「语句边界持久」按 D19 定义的既有 DDL 纪律语义）
- Depends on: None（Cycle 000 交付面直接在场）
- Targets: `src/storage/catalog.rs`（新公共包装：`update_table_checks` 更新 + `flush_commit_point` 有序刷盘一体）；`src/storage/data/table_manager.rs::alter_add_check`（`:2049` 改调包装）、`::alter_drop_check`（`:2151` 改调包装）；`tests/alter_constraint_evolution_test.rs`（崩溃边界用例）。错误面零新增（刷盘失败沿既有 StorageError 通道上抛，无需触碰执行器与 `error.rs`）。
- Current behavior: ADD/DROP CONSTRAINT 成功返回后仅存脏页；checkpoint 前崩溃 ⇒ 已提交约束静默丢失（违反 INSERT 重开通过——D19 现象）。
- Required behavior: 语句成功返回时提交点页已有序落盘（其余脏页先、提交页后）；此后 checkpoint 前崩溃（`wal_buffer.shutdown()` + drop 不 close）重开：ADD 后约束仍生效（违反 INSERT 23514）、DROP 后约束仍消失（违反 INSERT 通过）、其余约束与表定义不变；既有补偿回退与窄化等待纪律逐字节不变；`update_table_checks` 签名与其余消费面零改动。
- Preserve: Cycle 000 全部行为面（S1–S7 断言逐字节保持绿——含干净 close 重开、dump/restore 渲染往返）；`alter_add_column` 骨架同型的锁序/补偿/outcome 纪律；错误面无新增 SQLSTATE（刷盘失败沿既有 StorageError 通道）；无 CHECK 表字节面不变；M19 串行纪律。
- Forbidden: 不触碰 `update_table_checks` 既有签名与其余消费面；不引入 WAL 记录或意图通道；不改窄化令牌与组提交协议；不改 `flush_commit_point` 既有语义；不动 FK/RENAME 面（含 `rename_table` 步 3 的 `update_table_checks` 调用——其崩溃持久由意图通道承载，D10）。
- First test: `tests/alter_constraint_evolution_test.rs` 新增 `alter_add_check_persists_across_crash_before_checkpoint`（lib API 真实入口）。RED 观察点：改前运行——ADD CONSTRAINT 成功 → `crash()`（WAL 落盘、脏页丢失）→ 重开 → 违反 INSERT 通过（约束丢失）→「违反写被拒」断言失败，即 RED 成立。命令：`cargo test --test alter_constraint_evolution_test -- --test-threads=1`。
- GREEN condition: 上述用例 GREEN + DROP CONSTRAINT 同型崩溃用例（约束删除保持消失）GREEN + 既有 6 用例全绿。
- Verification: 同命令退出码 0；受影响回归集（本 Iteration Cycle 000 批次）：`alter_table_test` + `ddl_layout_publication_test`；`constraint_enforcement_test` + `schema_persistence_test`；`cli_test` + `legacy_compat_test`；`rename_table_test`（态 B 用例前置段消费本通道——绿即可，其 clean-reopen 绕开仍有效）；lib 全量串行，全部 0 failed。
- Stop when: 提交页集合无法安全枚举（`update_field_in_chain` 变更面超出两形态）；或刷盘失败路径出现不可收敛目录态——任一出现返回 Plan。

**Invariants**

- 语句边界持久纪律（D19 语义）：ADD/DROP CONSTRAINT 成功返回 ⇒ 提交点页已落盘；崩溃重开保持。
- catalog-first + 失败补偿 + outcome 关闭回退 + 窄化等待四纪律逐字节不变（只增刷盘，不改骨架）。
- `update_table_checks` 既有消费面零改动；无新增 SQLSTATE 映射；无新 WAL 记录类型。
- M19 测试纪律：全部串行，单用例自带 TempDir。

**Acceptance**

- R4 崩溃半面：ADD CONSTRAINT 成功 → checkpoint 前崩溃 → 重开违反写 23514（约束保持）；DROP CONSTRAINT 成功 → 同型崩溃 → 重开违反写通过（移除保持）、其余约束照常（T3-R1）。
- 既有 S1–S7 全部断言保持绿（干净路径零行为变化——只增 IO 时序）。
- 映射：R4（崩溃半面）→ T3-R1；S7 干净半面由 Cycle 000 既有用例承载不变。

**Verification**

- 逐 scenario 最简直接判定（真实入口——lib API + 真实崩溃语义夹具）：
  - 崩溃两用例 + 既有 6 用例：`cargo test --test alter_constraint_evolution_test -- --test-threads=1`（退出码 0；断言 SQLSTATE 与错误文案——无判定层）。
  - 受影响回归集（串行、每批一次独立调用、`--test-threads=1`，全部 0 failed）：
    - `cargo test --test alter_table_test --test ddl_layout_publication_test -- --test-threads=1`
    - `cargo test --test constraint_enforcement_test --test schema_persistence_test -- --test-threads=1`
    - `cargo test --test cli_test --test legacy_compat_test -- --test-threads=1`
    - `cargo test --test rename_table_test -- --test-threads=1`
    - `cargo test --lib -- --test-threads=1`
- 失败含义：任一批 failed → 按 Diagnostic boundary（`update_table_checks` 通道 / 两 alter 方法 / 新包装）定向排查，不扩大。

**Gate 2 Readiness**

PASS——Step 5 十一项审查逐项通过：无 TBD/TODO；无未批准需求裁剪（本 Cycle 只完成 R4 既有 Acceptance 的崩溃半面，不引入新成果——rework 纪律）；tasks/design 一致（D19 ↔ T3-R1；Iteration Map 不变）；Current-State Evidence 全部来自 `12362e7` 现场读码（缺口两处调用点、刷盘先例族四入口、两种更新形态、崩溃夹具先例——行号在手）；任务执行依据完整（Targets/行为边界/First test/Stop when）；调用者、影响范围与测试入口已定位（两 alter 方法 → 新包装 → 提交页集合；既有消费面零改动由签名不变承载）；无无关范围（意图通道、其余消费面、窄化、组提交显式排除）；Iteration Map 不变、本 repair item 属 Iter000 既有 Acceptance（平衡审计依据在 Background）；只读本 Cycle 即可建立先行测试并执行（全部事实在 Investigation Facts 正文，Starting point 引用仅供验证沿用）；非实质未知项已入 Implementation Guidance/Risks（包装命名、提交页集合枚举拆分、刷盘失败路径的实际观察记录），不迫使 Act 决定接口或错误语义（刷盘时机、提交页有序性、零改动边界均为已定接口语义）；验证直接证明目标行为（崩溃语义夹具 = 真实入口），无身份证明机制与判定层。批准来源：autopilot 按用户 goal 指令派发，Gate 2 批准随派发注入（检查标准不降低）。Persisted Evidence：none（默认省略——Act Response 承载）。

**Risks and Notes**

- 刷盘失败路径（存储 IO 错误）：补偿恢复旧清单后**旧清单页本身也可能刷盘失败**——既有补偿「不把补偿失败变成新的失败源」纪律承载；实际行为在 Act Response 记录，若出现不可收敛目录态按 Stop when 返回 Plan。
- 变长更新的前尾页链接：新副本落新页时前尾页链接字节必须先于（或同批）新副本页落盘（create_table 先例 doc 明载）——漏掉会让链走停在旧尾、新副本不可见（约束再次静默丢失）。Implementation Guidance 已编码。
- `tests/rename_table_test.rs` 态 B 用例前置段的 clean-reopen 绕开与注释（「ADD CONSTRAINT 的目录写无语句级刷盘」）在本修复后事实过时——T3-R1 GREEN 后允许同文件注释同步修订（一字不改行为断言；属本次改动产生的过时注释，非扩范围）。
- 已知不阻塞边界：本修复不改变 checkpoint/close 的任何行为；崩溃夹具的「脏页丢失」模型沿 `drop_persistence_test.rs` 既有语义。

## Act Response

- Status: reported

**实际改动**（4 文件 +148/−11，全加性 src 面，两处调用点各换一行方法名）

- `src/storage/catalog.rs`：新增公共方法 `Catalog::update_table_checks_ddl`（紧跟 `update_table_checks`）——`update_field_in_chain` 通道同型更新 + 语句提交点有序刷盘一体：先取 `prev_tail`（`chain_head` 自 `PageId(TABLES_PAGE_ID)`），提交页集合 = 更新返回页（就地形态=变更页；变长形态=新副本页），当 `page != prev_tail`（新副本落新分配页）时把前尾页链接字节追加进提交集（`insert_table` :376-379 同判据），`flush_commit_point`（其余脏页先、提交页最后）。`update_table_checks` 本体（签名、返回值、闭包体）零改动，其余消费面零迁移。
- `src/storage/data/table_manager.rs`：`alter_add_check` 主路径目录写改调 `update_table_checks_ddl`（:2061）、`alter_drop_check` 同型（:2165）；失败补偿臂、outcome-closed 回退臂、窄化等待与换入面逐字节不变（补偿/回退仍走非刷盘 `update_table_checks`，ISS28「补偿不成为新失败源」纪律原样承载）。两方法 doc 注释同步新持久语义（旧文「成功后页为脏页，随既有 checkpoint/close 通道持久」被本修复事实过时，属本次改动产生的注释修订）。
- `tests/alter_constraint_evolution_test.rs`：新增崩溃夹具 `crash()`（`wal_buffer.shutdown()` + drop 不 close，`drop_persistence_test`/`rename_table_test` 先例同型）与两崩溃边界用例：ADD 向 `alter_add_check_persists_across_crash_before_checkpoint`（基线探针 close 落盘 → ADD 成功 → 崩溃 → 重开违反 INSERT 23514 点名 `adult` + survivor `emp_check` 照常拒绝 + 满足写通过 + 行数零副作用）；DROP 向 `alter_drop_check_persists_across_crash_before_checkpoint`（双约束基线 close 落盘 → DROP 成功 → 崩溃 → 重开违反写通过 + survivor `pos` 照常 23514）；文件头 scenario 映射补 2 行。
- `tests/rename_table_test.rs`：态 B 用例前置段注释同步（自 T3-R1 起 ADD CONSTRAINT 目录写带语句提交点刷盘；clean-reopen 代码与行为断言一字未改——保留它使崩溃窗口只覆盖 rename 自身目录改写）。

**与计划的偏差**：0 实质偏差。裁量 2 项（Implementation Guidance 预留）：① 包装命名 `update_table_checks_ddl`（`update_table_column_count_ddl` 同型后缀）；② 提交页集合采用 create_table 的 `page != prev_tail` 判据——就地更新命中非尾页时 `prev_tail` 也进提交集，此刻其无链接字节变化、落提交相仅是无害刷盘，不改变任何页的最终落盘事实。旧槽页（变长形态 `delete_named_copies_except` 变更面）归 ordered flush「其余脏页先」相（先于新副本页落盘；同名副本折叠语义使任意中断形态收敛，Plan Investigation Facts 既有结论）。

**自检发现与修复**：修复 2 项纯格式（新增包装签名行 101 字符超宽折行；新增两行 `exec_ok` 超宽折行）——折行后重跑目标命令 EXIT=0 / 8 passed（断言零改动）。Gate 3 核对：diff 无计划外修改（补偿臂/回退臂/换入面/`update_table_checks` 本体零触碰经 diff 逐行核对）；fmt 独立复核——本 Cycle 全部新增/触碰行 0 差异（catalog :988-1035、table_manager :2018-2170、alter test :381-470 三范围 grep 均空），四文件既有非 fmt-clean 区域与 HEAD 基线一致（catalog 22=22、alter 16=16、rename 29=29，table_manager 触碰范围 0）按 Preserve 不整理；崩溃夹具诚实（RED 在改前真实失败于断言点，无注入点、无判定层）；无新增警告（各批编译输出零 rustc warning，仅环境级 `~/.cargo/config` deprecated 既有提示）。

**验证命令与实际结果**（全部串行 `--test-threads=1`）

- 先行测试 RED（实现前）：`cargo test --test alter_constraint_evolution_test -- --test-threads=1` → `6 passed; 2 failed`——ADD 用例 FAILED 于 `expected error containing "adult", got Ok(AffectedRows(1))`（崩溃重开后违反 INSERT 通过=约束丢失）；DROP 用例 FAILED 于 `INSERT INTO p VALUES (2, 500)` got `Err 23514 'tight' violated`（移除丢失约束回魂）。两失败点与 Plan Context 预测的 RED 观察点逐字一致。
- GREEN（fmt 终态）：同命令 → EXIT=0，`8 passed; 0 failed`（既有 3 lib + 2 新增 + 3 CLI 真二进制）。
- 回归五批（Plan Verification 原命令）：`alter_table_test+ddl_layout_publication_test` → EXIT=0（22+18 passed）；`constraint_enforcement_test+schema_persistence_test` → EXIT=0（28+10）；`cli_test+legacy_compat_test` → EXIT=0（162 passed 2 ignored + 16）；`rename_table_test` → EXIT=0（10 passed，态 B 用例前置段消费本通道绿）；`--lib` 全量 → EXIT=0（617 passed 1 ignored）。

**刷盘失败路径说明**（Plan Risks 预留的记录项）：代码路径沿既有失败臂语义（`update_table_checks_ddl` 刷盘 IO 失败 → `Err` 上抛 → 补偿恢复旧清单（非刷盘）→ outcome `Err` + 回退不换入），与 catalog 写失败臂完全同构；实际 IO 失败形态未注入观察（计划未设注入夹具，Forbidden 不引入新协议/工具），无不可收敛目录态证据缺口——收敛性由「补偿不把补偿失败变成新失败源」既有纪律与同名副本折叠语义承载。

**Experience Candidates**：None。

**遗留问题**：None。Stop when 未触发（提交页集合两形态枚举成立；刷盘路径无不可收敛目录态）。Issue 候选 None（本 Cycle 即在闭合 Iter000 既有 Acceptance 缺口，范围外无新缺陷发现）。

## Plan Review

- Review Result: accepted

**独立检查范围与来源**：增量 `aa90572..7b605ee`（4 代码文件 +148/−11 + 本 Cycle 文件 Status 占位替换）全文逐行阅读；上下文代码——catalog.rs `insert_table` :347-383、`flush_commit_point` :390-395、`update_table_column_count_ddl` :553-574、`publish_narrowed_table_row` :580、`append_secondary_index` :933-958、`update_table_checks` :967-988（本体零改动核实）、新包装 `update_table_checks_ddl` :1002-1032、`chain_head` :1268、`append_to_chain` :1299-1354、`update_field_in_chain` :1541-1629、`delete_named_copies_except` :1634；table_manager.rs `alter_add_check` :2030-2114、`alter_drop_check` :2125-2216 及其余 7 处 `update_table_checks` 调用点归属逐一解析（:1910 alter_add_column、:2360/:2418 rename_table、:2613 compensate_column_add、:3111 apply_column_drop、:3208 publish_column_narrowing、:3429 converge_rename）；两测试文件全文与崩溃夹具先例（drop_persistence_test.rs:73、rename_table_test.rs:429）。工作区 HEAD=7b605ee（即 Act 提交）且干净——被覆盖代码自 Act 运行后未变化，重跑情形不命中。

**五项重点核对结论（全部成立）**

① 提交集构成与刷盘序：`update_table_checks_ddl` 在 catalog 锁内先取 `prev_tail`（:1008），提交集 = 更新返回页 +（`page != prev_tail` 时的前尾页）（:1024-1028），判据与 `insert_table` :376-379 逐字同型；`flush_commit_point`（:390-395）其余脏页先、提交页按序最后。提交页序 [新副本页, prev_tail] 使崩溃中途形态收敛于「新副本已落盘但链不可达 = 语句视同未发生」的安全方向；就地命中非尾页时 prev_tail 入提交相为无害刷盘（无链接字节变化）——Act 裁量 ② 定性成立。包装与 `update_table_column_count_ddl`/`append_secondary_index` 同壳（update_field_in_chain + flush_commit_point），并按 insert_table 先例补 prev_tail 精化；闭包体与 `update_table_checks` 逐字一致。

② 主路径/补偿臂分流：主路径 :2061/:2165 改调 `_ddl`；失败补偿臂 :2068/:2172 与 outcome-closed 回退臂 :2080/:2184 仍走非刷盘 `update_table_checks`（`let _ =` 保留语句原始失败——「补偿不成为新失败源」纪律原样）；骨架（窄化等待/重查/防御臂/换入/outcome 语义）经 diff 逐行核实零触碰。补偿走非刷盘通道语义成立：补偿是缓冲页恢复（无存储 IO），若经刷盘通道反而在补偿路径引入新 IO 失败源；与 Implementation Guidance 逐字一致。

③ 崩溃夹具与 RED/GREEN 证据链：`crash()`（`wal_buffer.shutdown()` + drop 不 close）与两先例逐字同型；两用例经 lib API 真实入口——ADD 向断言 23514 点名 adult + survivor `emp_check` 照常 23514 + 满足写通过 + COUNT 零副作用；DROP 向断言移除保持（v=500 通过）+ survivor `pos` 照常 23514。`expect_error_sqlstate` 同时断言文案 needle 与 SQLSTATE（无判定层）。RED 两失败点与助手 panic 格式逐字吻合、与 Plan Context 预测观察点一致（ADD：`expected error containing "adult", got Ok(AffectedRows(1))` = 约束丢失；DROP：v=500 got Err 23514 tight = 移除回魂）。GREEN 8 passed + 回归五批 0 failed + lib 617 按来源沿用（覆盖未失效）。

④ 既有消费面零改动：`update_table_checks` 本体（签名/返回值/闭包体）零改动；其余 7 调用点零触碰且各有承载——ADD COLUMN 带 CHECK（:1910）由同语句 `update_table_column_count_ddl` 列数提交点覆盖；rename_table/converge_rename（:2360/:2418/:3429）由意图通道承载（D10，Forbidden 明文不动）；compensate_column_add（:2613）/apply_column_drop（:3111）/publish_column_narrowing（:3208）属补偿与窄化发布面（publish 自带提交点）。Forbidden 清单逐项核实：无 WAL 记录新增、无 error.rs 触碰、无窄化/组提交改动、`flush_commit_point` 语义零改动。

⑤ 刷盘失败路径处置：结构语义读码核实——`update_table_checks_ddl` 任一 IO 失败经 `?` 上抛 → Err → 补偿恢复旧清单（非刷盘）→ outcome Err + 回退不换入，与 catalog 写失败臂同构。Task Definition 对该面只要求「错误面零新增、沿既有 StorageError 通道」，Acceptance/Verification 未设注入观察项——未注入不构成覆盖缺口。Act 如实记录而非虚报注入，符合验证纪律（Forbidden 不引入新协议/工具）。非 gap。

**偏差分类**：Plan 遗漏 0；Plan 错误 0；Act 偏离（实质）0；现状变化 0；新证据 1（见 Issue 候选，范围外、非阻塞）。裁量 2 项均在 Implementation Guidance 预留范围（包装命名 `_ddl` 后缀与 `update_table_column_count_ddl` 同型；`page != prev_tail` 判据含就地非尾页无害形态）。自检修复 2 项纯格式核实成立（超宽折行，断言零改动）。

**Acceptance Gaps**：无。R4 崩溃半面两向 GREEN 在案（ADD 保持 23514 / DROP 移除保持）；S1–S7 既有断言零触碰保持绿（目标命令 8 passed 含既有 6）；无新增 SQLSTATE 映射、无新 WAL 记录类型；update_table_checks 消费面零改动。Iteration 000 rework 完成。

**Minor findings（非阻塞，留档）**

- M-a：Act Response「同名副本折叠语义使任意中断形态收敛」措辞过强——折叠语义闭合的是内存两步窗（append 之后、delete 之前崩溃，重开扫双副本取最新，`scan_tables` doc 语义），不覆盖下述 Issue 候选的 torn-flush 形态（删除页已落盘、提交页未落盘时零副本存续，无折叠对象）。属 Response 措辞精度问题，不涉代码与验证结论有效性（该结论承载的「崩溃在成功返回后」场景不受影响）。

**Issue 候选（只报告不登记——当前 change 范围外实质缺陷，本轮 Plan Review 新发现）**：`update_field_in_chain` 变长形态 + `flush_commit_point` 组合存在家族性 torn-flush 暴露——变长更新时旧槽删除页（`delete_named_copies_except` 变更面）归 ordered flush「其余脏页先」相，进程恰在 `flush_all_except` 完成后、`flush_pages`（提交页）完成前崩溃 ⇒ 旧副本已持久删除、新副本页与前尾链接字节均未落盘，重开扫描该表行消失（表定义整体丢失），与 `flush_commit_point` doc「the commit row is either absent (statement视同未发生) or fully consistent」在 update 形态下不符（absent ≠ 未发生）。影响家族全部变长更新入口（`append_secondary_index` MS21 既有、`publish_narrowed_table_row` 既有、本 Cycle `update_table_checks_ddl` 跨页形态）；就地形态与「崩溃发生于语句成功返回后」（本 Cycle Acceptance 面）无暴露；旧无刷盘行为经 eviction/checkpoint 任意序落盘暴露更差，本修复严格改进该路径排序，非回归。属 MS63/MS21 既有交付面，非 T3-R1 引入；修复方向需独立调查（如删除页并入提交相之后、或删除滞后序），建议由 experience-recorder 登记，fix-batch 或后续 Iteration 承载。

**收敛判断**：Iteration Plan 不变；本 Cycle 在既有执行依据内完成 R4 崩溃半面，无后继 Cycle。

- Next Cycle: None
- Next Iteration: 003-add-column-constraints（已展开且 ready，待执行——非本 Review 产物，本 Review 不触碰）
- 验证沿用声明：Act 的 RED/GREEN 与回归五批、lib 617 结论按来源沿用（HEAD=Act 提交 7b605ee、工作区干净、覆盖未变化）；本 Review 未重跑任何已通过验证。
