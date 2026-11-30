# Iteration 004 / Cycle 001: rework——哨兵携锚修复与全量回归续跑（T12-R1）

## Plan Context

- Status: ready
- Cycle Type: rework

**Cycle Scope**

- Change tasks: T12
- Acceptance gaps: 父 Cycle A25 判据①（每批各自 0 failed——B03 `checkpoint_skip_test` 4 用例确定性失败 + B04–B16 未启动）、判据②（覆盖对账未开始）、判据③（总数对账与差额归因未开始）、判据④（收尾场景表当轮面仅 `backup_cli_test` 6/0 与 `backup_test` 5/0 可主张，其余映射目标未执行到）。判据⑤（SNAPSHOT 交接登记）与判据⑥（结构自检四项）已在父 Cycle 在案，不构成 gap，本 Cycle 保留完整登记。
- Repair items: T12-R1（哨兵携 v2 锚——`checkpoint_skip_test` 4 用例 RED→GREEN）
- Inherited scope: R13 全部与 design D11（收尾验证分级 = 全量档，两级预算情形论证在档仍成立）；父 Cycle `000-initial.md` 的执行依据（批次配方、失败处理纪律、对账口径、场景表分工、登记清单、自检四项）全部继续有效，要点已内联于本文件，Act 无需回读父 Cycle；B00–B02 已 GREEN 沿用（依据见 Starting point）；Iteration Map（tasks.md 七 Iteration）不变——本 rework 只完成既有 Acceptance；000/001/002/003/005/006 accepted 稳定结果只消费不修改。
- Excluded scope: `src/` 产品代码零修改；其余测试文件零修改（`checkpoint_test.rs`/`recovery_test.rs` 的 `None` 调用无打开校验消费，不修复）；ISS 条目翻转/关闭与 SNAPSHOT 正文刷新（experience-recorder / docs-maintainer 职责）；benches、交叉构建、macOS（Map Non-goals）。

**Objective**

T12-R1 修复落地（`checkpoint_skip_test` 单目标 6/0 GREEN）→ B03 整批从头重跑 GREEN → B04–B16 依序 GREEN → 覆盖对账（missing 0 / extra 0 / duplicate 0）、总数对账与差额逐文件归因齐全 → 收尾场景表全量当轮映射 + 两项沿用注明 → SNAPSHOT 交接登记保留完整、change 结构自检四项逐项通过 → 本 Cycle Act Response 覆盖为包含修复与全量续跑的完整当前状态后改 `reported`。完成后 A25 全部判据满足。

**Background**

需求来源：R13 收尾轮（MS62 收尾全量回归与状态交接，Consumes I101）。父 Cycle：`000-initial.md`（Act Response `Status: blocked`，Gate 4 BLOCK 于 B03）。历史问题：000 轮交付打开路径配对检测时对既有测试调用点做机械补参，`stamp_sentinel_site` 的 `CheckpointManager::new` 第 5 参传 `None`（v1 位点语义）；该目标此后从未进入任何已接受轮的受影响回归集（六轮 Cycle 产物 grep 仅命中 000 轮机械补参登记行）。本 Cycle 原因：收尾全量 B03 首目标 `checkpoint_skip_test` 三轮同点同数确定性失败——v2 库上写出 24B v1 明文位点，`Database::open` 打开校验按 design D4「v1 位点对 v2 库 = 外来」点名拒绝；产品行为即设计面，缺陷在测试哨兵未随 v2 携锚（偏差分类：Plan 遗漏，见父 Cycle Plan Review）。本 Cycle 以 repair item 修复哨兵携锚后按父 Cycle 既有验证计划续跑全量。

**Investigation Facts**

- Starting point: 分支 HEAD = `d7da375`（父 Cycle 阻塞交接提交；src/tests 相对 `fd6bb7b` 的在案改动不变，工作区 git 洁净）。已跑 GREEN 并沿用：B00（`--lib --bins`：lib 566/0/1 + bins 0/0/0）、B01（141/0）、B02（91/0），合计 798/0/1——沿用依据：T12-R1 仅触及 `tests/checkpoint_skip_test.rs`（执行时清单字典序行 23 ∈ B03），不属 B00、B01（行 1–11）、B02（行 12–22）任何目标；除该文件外 src/tests 零改动，已跑批次覆盖不变。RED 现场沿用父 Cycle Act Response 三轮失败记录（首跑 → 单目标复核 → 整批一次复核，同点同数，exit 101；`d7da375` 后代码零变化，覆盖未失效）——变更前合法观察，无需重跑。

- Current-State Evidence（HEAD=`d7da375` 当次只读实测）：

  1. **失败机制链（归因闭合）**：`tests/checkpoint_skip_test.rs:39–46` `stamp_sentinel_site` → `CheckpointManager::new(db_path, wal_writer, buffer_pool, false, None)`，第 5 参 `pair_anchor: Option<[u8; 32]>` = `None`（`src/wal/checkpoint.rs:50–52` 字段注释：「`None` = v1 库——位点保持 24B 明文」）→ `write_checkpoint_site(0, 1, 0)` 在 v2 库写出 24B v1 明文位点（锚 `None`）→ 打开路径 `src/database.rs:113` `validate_wal_pair` 于 :164 判 `loaded.pair_anchor != Some(anchor)`、:166 报 `"foreign or stale checkpoint site '<tmp>/test.checkpoint': its pairing anchor does not match database '<tmp>/test.db'"` 点名拒绝。锚来源：`FileStorage::pair_anchor()`（`src/storage/file_storage.rs:660–667`）对 v2 库返回 `header_salt`，v1 返回 `None` 直接放行。四个失败用例 = 恰好四个哨兵调用点（:97/:174/:242/:323），失败点 = 哨兵写入后首次 `Database::open`（:102/:178/:245/:327）；两个不调哨兵用例（S2 `fresh_db_zero_work_close_creates_no_site`、S5 `crash_dirty_db_close_keeps_full_checkpoint`）GREEN。
  2. **修复途径（最小改法，API 现行核实）**：测试侧读 `.db` 头字节 `20..52` 得 32B 盐，作 `Some(anchor)` 传入 `CheckpointManager::new` 第 5 参。头布局权威面：`src/storage/file_header.rs:21` `HEADER_SIZE = 64`、`20..52 = salt`（:5–13 布局表）；`current()`（:71–84）明文 v2 盐 = 32B `OsRng` 随机值，兼任 WAL/位点配对锚；`decode`（:168–179）按版本门槛——仅 v1 头要求明文盐全零，v2 头取消该约束并取回盐。同面先例：`tests/wal_pair_integrity_test.rs:43–49` `header_salt` 助手（`fs::read` → `buf[20..52]`），其 :212 断言「site anchor == header salt」即产品语义对照。携锚后 `write_checkpoint_site` 写 v2 明文 56B `[盐 32][lsn 8][ts 8][watermark 8]`（`checkpoint.rs:308–335`），锚与库头一致 → 打开放行。哨兵语义不变：`lsn=0/ts=1/watermark=0` 仍使「位点被重写 vs 原样保留」字节可分辨——skip 判定谓词（`get_write_count() == 0 && !has_dirty_pages()`）与全部断言不依赖位点格式版本；模块头 witness 注释中「24B site」表述随本修复同步为 v2 携锚面（见 T12-R1 Targets）。
  3. **同面排查（不扩修复面）**：`tests/checkpoint_test.rs:15/:50` 与 `tests/recovery_test.rs:78` 同样传 `None`，但两文件均无 `Database::open` 调用——`None` 位点不被任何打开校验消费（`checkpoint_test` 于 000 轮受影响批已跑 GREEN）。非缺陷，零触碰（Forbidden 载明）。
  4. **批次构成与续跑面（当次复核）**：`ls tests/*.rs | sort | wc -l` = 186；行 23 = `checkpoint_skip_test.rs`；B03 = 行 23–33 共 11 目标（`checkpoint_skip_test`、`checkpoint_test`、`cli_main_profiling_test`、`cli_session_test`、`cli_test`、`composite_index_lifecycle_test`、`composite_index_runtime_test`、`concurrent_test`、`connection_limit_test`、`constraint_enforcement_test`、`cross_db_dml_test`）；B04–B16 = 行 34–186 等分 10 批各 12；+B00 共 17 批。cargo 于首个失败目标后中止该批后续目标——B03 其余 10 目标从未执行，整批重跑时属首跑非复核。
  5. **父 Cycle 已完成登记项**：SNAPSHOT 刷新交接登记清单（条目三项：ISS44 翻转 closed / ISS58 关闭 / ISS59 关闭；事实面四项：v2 文件族配对身份与打开拒绝面、`rtsql backup` 入口与自带验证、单写者守卫合同、附加库写闸门两形态）与 change 结构自检四项材料核对已在父 Cycle Act Response 在案；两项沿用核查当次成立（R8 README：`git diff 1967454..HEAD -- README.md README.zh-CN.md` 为空；S22 探针面：profiling 面零残留、`eb88da2..HEAD` src 仅 `pipeline.rs` +46 不在探针执行路径）。本 Cycle 修复只触 `checkpoint_skip_test.rs`，两项沿用依据预期仍成立——Act 执行时各以一次只读核查复核（见 Verification 6）。

- Code and Critical Path: 修改面仅 `tests/checkpoint_skip_test.rs::stamp_sentinel_site`（单文件单符号 + 同文件模块头注释同步）。消费链：哨兵位点写入 `.checkpoint` 文件 → 下次 `Database::open` → `validate_wal_pair` 位点配对校验（放行/拒绝）。零产品代码路径；`CheckpointManager::new` 5 参签名为现行 API（`write_checkpoint_site` 按第 5 参分派 v1/v2 字节面）。

**Task Definitions**

### T12-R1: 哨兵携 v2 锚——checkpoint_skip_test 4 用例 RED→GREEN

- Requirement/Scenario: R13（A25 判据①「每一批各自 0 failed」的前置修复；目标面 = B03 `checkpoint_skip_test`）。
- Depends on: None
- Targets: `tests/checkpoint_skip_test.rs::stamp_sentinel_site`（唯一修改符号）；同文件模块头 witness 注释中「rewrites the 24B site」表述同步为 v2 56B 携锚位点面（本次修复使其过时，属就地清理，非行为面）。
- Current behavior: 哨兵经第 5 参 `None` 写出 24B v1 明文位点；四个用例（`zero_work_close_skips_site_and_wal`、`dml_session_close_keeps_full_checkpoint`、`ddl_only_close_is_zero_work_and_schema_survives`、`explicit_checkpoint_zero_work_is_noop`）在哨兵写入后首次 `Database::open` 处确定性失败：`WalError("foreign or stale checkpoint site '<tmp>/test.checkpoint': its pairing anchor does not match database '<tmp>/test.db'")`（三轮同点同数，父 Cycle Act Response 在案）。
- Required behavior: `stamp_sentinel_site` 读 `.db` 头 `buf[20..52]` 32B 盐并以 `Some(salt)` 作第 5 参（等价最小改法以现行 API 为准：`CheckpointManager::new` 第 5 参即锚入口）；`write_checkpoint_site(0, 1, 0)` 写出 v2 携锚位点；四个用例 GREEN，单目标 `6 passed; 0 failed; 0 ignored`。
- Preserve: 断言语义零弱化（位点/WAL 字节不变断言、`assert_ne!` 位点重写断言、WAL 截断断言、恢复等价断言、`get_write_count` 前置断言全部保持）；哨兵三元组 lsn=0/ts=1/watermark=0 不变；`FileStorage::open`/`BufferPool` 构造与调用时机（无 `Database` 持锁时调用）不变；产品代码零改动。
- Forbidden: 不改 `src/` 任何文件；不改其他测试文件（`checkpoint_test.rs`/`recovery_test.rs` 的 `None` 不修，B01/B02 及其余批次目标零触碰）；不删减、放宽或重排任何断言；不引入新依赖、共享 helper 基建或判定层。
- First test: Bug 分支——RED 已当次观察并在案（父 Cycle Act Response：首跑、单目标复核、整批一次复核三轮同点同数失败；覆盖未变化依据 = `d7da375` 后 src/tests 零改动、工作区洁净），按公共规则 › 验证 沿用规则直接沿用，无需重跑 RED；修复落地后 GREEN = `cargo test --test checkpoint_skip_test -- --test-threads=1` → 退出码 0、摘要行 `test result: 6 passed; 0 failed; 0 ignored`。
- GREEN condition: 上述单目标命令退出码 0 且摘要行 failed 0。
- Verification: 修复后先跑本条 GREEN 命令（单目标）；GREEN 后执行 Cycle 级续跑验证（本文件 Verification 节 2–9）。失败含义：单目标仍失败或出现新失败点 → Stop when。
- Stop when: 修复后单目标仍失败（归因失效或出现新失败面）→ 停止返回 Plan；GREEN 需以触碰 `src/` 或其他测试文件、或弱化断言为代价 → 停止返回 Plan；实际 diff 超出 Targets → 停止返回 Plan。

**Invariants**

- 修复后继续遵守父 Cycle 既有不变量，变更范围按本 Cycle 收窄：`src/` 零修改；`tests/` 仅 `checkpoint_skip_test.rs`（限 T12-R1 Targets）可修改；ISS 条目、SNAPSHOT 零触碰。
- 全量结论唯一形态：每一批各自退出码 0 且摘要行 failed 0；缺一批不得声明全量通过；批次表（批号、目标列表、退出码、passed/failed/ignored）完整保留在本 Cycle Act Response，B00–B02 沿用注明来源与理由。
- 串行不放宽：批内 `--test-threads=1`、批间顺序、不并发启动多批。
- 判定只用 cargo 原生退出码与输出 + 单步计数管道 `2>&1 | grep -E "^test result: "`（退出码取管道首段 `PIPESTATUS[0]`；只读冒号后带空格的摘要行）；不新增脚本、封装命令、专用参数或判定层。
- 不创建 Evidence 目录（批次表与计数写入 Act Response 即可，全部验证可低成本重跑）。

**Acceptance**

- A25（R13 → T12，含 repair item T12-R1；验收边界与父 Cycle 一致，不扩大不收窄）：①全量分批回归 0 failed——B00–B02 沿用（注明依据）+ B03–B16 当轮 GREEN，批次表 + 覆盖对账 missing 0 / extra 0 / duplicate 0 + 差额逐文件归因齐全，两个计数口径（目标数、`test result:` 摘要行数——`--lib --bins` 一批产出两条摘要行）写明；②收尾场景表/自检清单逐项完成（自动化面当轮执行「场景 → 目标 → 批次号」映射明确，沿用两项注明来源与覆盖未变化依据）；③SNAPSHOT 刷新交接登记在案（保留父 Cycle 完整清单）；④change 结构自检四项逐项通过。
- 映射：R13→T12（T12-R1 → A25 判据①前置）；First Test 映射沿 change `tasks.md` RTM（R13 行 = M19 批次表 + 对账，Iteration 004 Act Response——本 Iteration 最终以本 rework Cycle 的 Act Response 承载）。

**Verification**

1. T12-R1 GREEN：`cargo test --test checkpoint_skip_test -- --test-threads=1` → exit 0、`6 passed; 0 failed; 0 ignored`（RED 依据见 First test，不重跑）。
2. B03 整批从头重跑（cargo 中止语义：不得只跑部分目标）：`cargo test --test checkpoint_skip_test --test checkpoint_test --test cli_main_profiling_test --test cli_session_test --test cli_test --test composite_index_lifecycle_test --test composite_index_runtime_test --test concurrent_test --test connection_limit_test --test constraint_enforcement_test --test cross_db_dml_test -- --test-threads=1` → exit 0、摘要行 failed 0。
3. B04–B16 依序：按执行时实际 `ls tests/*.rs | sort` 行 34–186 等分切分（B = ceil(N/12) = 16，前 6 批各 11 + 后 10 批各 12；N 变化时按等分规则重新切分并在对账中体现），每批 `cargo test --test <f1> ... --test <fk> -- --test-threads=1 2>&1 | grep -E "^test result: "`，逐批记录退出码与 passed/failed/ignored；批间严格串行。
4. 批次表补全：B00–B02 沿用（依据见 Starting point，来源 = 父 Cycle Act Response 批次表）+ B03–B16 当轮结果，合计核对。
5. 三项对账：①覆盖对账——执行时实际文件集合 vs 批次表逐项比对，missing 0 / extra 0 / duplicate 0；②总数对账——目标数与 `test result:` 行数两个口径写明；③差额归因——相对 MS61 旧基线按「新增 4 文件（`backup_cli_test` +404、`backup_test` +343、`single_writer_guard_test` +1155、`wal_pair_integrity_test` +308）+ 7 个既有文件增量（`checkpoint_redo_reduction_test` +8、`checkpoint_skip_test` 本轮携锚修复、`checkpoint_test`、`encryption_test` 重构净删、`file_header_test`、`recovery_test`、`system_table_test` +43）」逐文件归因（基线数字只作参考，通过判据只有每批 0 failed）。
6. 收尾场景表全量当轮映射（Act Response 按「场景 → 目标 → 批次号」列出）：S1/S2/S3/S7/S8/S10/S12（`backup_cli_test` 真实子进程 + `encryption_test`）；S5/S6（`backup_test` 固定重复形态）；S9（`backup_test` 拒绝面）；S13–S16（`wal_pair_integrity_test`）；S17（`legacy_compat_test`）；S18–S21（`single_writer_guard_test` 002 族 + `explicit_tx_test`/`concurrent_test`）；S22 翻转面（`cli_main_profiling_test`/`diagnostics_statement_test`）；S23（`system_table_test` F10 同面 + `explain_test` 0A000 锁定）；S24a–e（`single_writer_guard_test` 005 族）；S25a–e（`single_writer_guard_test` 006 族）。沿用两项注明来源与覆盖未变化依据：S22 真实 CLI 两态探针（来源 = `eb88da2` 003 Act Response 两轮 9 通道 IDENTICAL；依据 = profiling 面零残留且其后零触碰，005/006 改动均在附加目标路由路径不进入探针执行路径）；R8 README 人工核对（来源 = 001/002 Act Response 记录；依据 = README 双语文件自 `1967454` 零变化——本 Cycle 修复只触 `checkpoint_skip_test.rs`，Act 以一次只读 `git diff 1967454..HEAD -- README.md README.zh-CN.md` 复核仍为空）。任一沿用依据被失效 → 该项转当轮人工执行：构建 `rtsql` → 执行 README 样例命令 → 所见与文案一致（一句话记入 Act Response）。
7. SNAPSHOT 刷新交接登记清单保留完整登记（父 Cycle Act Response 清单：条目三项 + 事实面四项；若修复期间事实面有变如实更新——预期无）。
8. change 结构自检四项逐项核对写结论：tasks 状态与实际完成一致（T12 于本 Cycle 完成后如实登记）；design 与已实现行为一致；Iteration/Cycle 文件齐全（七 Iteration 目录 + 004 目录两个 Cycle 文件）；`Review Result` 与流程状态一致。
9. 全部通过后，本 Cycle Act Response 覆盖为包含 T12-R1 修复 + 全量续跑 + 三项对账 + 场景表映射 + 登记与自检的完整当前状态，`Status: reported`。
- 失败处理纪律（父 Cycle 配方内联，规则不变）：任一批 failed → 先单独复核该用例 → 再一次整批复核（通过按通过处理并注明首跑失败）；复核后仍 failed → 写 Act Response（失败测试名 + 首跑/复核计数）并停止交 Plan；cargo 在首个失败目标后中止该批——复核必须重跑整批；判定失败归因不明时不重复整轮全量，只对疑点定向审计；无关失败不迁就、不改其他模块。

**Gate 2 Readiness**

PASS——Step 5 审查 11 项逐项通过：无 TBD/TODO（修复读法单值：`buf[20..52]` 32B 盐 → `Some(anchor)`，现行 API 与哨兵构造点已核实；续跑配方、对账口径、场景映射、自检清单、失败处理全部单值写明）；无需求裁剪（A25 边界与父 Cycle 一致，零扩大零收窄）；tasks/design/Cycle 一致（Iteration 004 Map 条目与收尾分级不变，rework 不修改 Map——目标/范围/依赖/验证方式/验收边界均未变化，修复服务于既有 A25）；Current-State Evidence 全部来自 HEAD=`d7da375` 当次只读实测（失败链逐环源码定位、v2 头盐规则与同面先例、批次行号复核、同面排查、登记项在案确认）；repair item 含完整执行依据与 GREEN/停止条件；影响面与执行入口已定位（单文件单符号 + 整批命令单值）；无关范围零触碰（`src/` 与其余 `tests/`、ISS、SNAPSHOT 全部进入 Preserve/Forbidden）；Map 覆盖不变且收尾分级明确（全量档论证在档仍成立）；新 Act 只读公共规则 + 本 Cycle 即可从 T12-R1 开始（修复读法、RED 沿用依据、续跑配方、登记与自检材料全部内联，无需回读父 Cycle）；非实质未知项仅执行时环境事实（文件数是否仍 186——已声明执行时重新生成并对账，属环境事实非设计未知）；验证直接证明目标行为（单目标 GREEN + 每批退出码与 failed 计数即判定），无身份证明机制、判定层或自引用验证。goal 派发授权覆盖本 Gate 的用户批准检查点（goal 注入授权声明：Review 后继 Cycle 的 Gate 2 放行视为已获批准），检查标准未降低。

**Persisted Evidence**

（省略——none：批次表、三项计数、对账与归因写入 Act Response 即可；全部验证可由批次命令低成本重跑，无不可复现结构。）

**Risks and Notes**

- 全量续跑 B03–B16（14 批）串行耗时较长；批间可分次执行（每批独立调用），已跑批次结论在代码未变时沿用，恢复执行时重新检查最近边界并核对工作区未变化（`git status` 洁净 + 修复 diff 仅 Targets）。
- B03 其余 10 目标属首跑（父 Cycle 因 cargo 中止未执行到）；若出现新失败按失败处理纪律处置。`checkpoint_test` 预期 GREEN（000 轮已跑 + 无 `Database::open` 消费 `None` 位点），若意外失败 → 停止交 Plan，不预先扩修复面。
- 若 T12-R1 实际 diff 超出 Targets（例如编译失败显示携锚需触碰产品 API）→ Stop when 返回 Plan（当前证据：5 参 `new` 即锚入口，无需产品改动）。
- `cli_test.rs` 两个长期 `#[ignore]` 校准/诊断用例为已知基线形态，ignored 非 failed；`encryption_test.rs` 批内计数以当次实际输出为准。
- 非阻塞 Minor finding（父 Cycle Plan Review 记录，不处置）：`src/storage/file_header.rs:10/:47/:112` 残留 v1「明文库盐全 0」注释表述，与 v2 规则（:23–24/:71–84/:168–179 及 :207–210 测试断言非零）不一致——纯注释过时，行为面由 `decode` 与既有测试权威承载；修复归后续产品文档轻量路径，本 Cycle Preserve 产品代码零改动。

---

## Act Response

- Status: blocked

**实际改动（T12-R1，已完成）**

- `tests/checkpoint_skip_test.rs`（唯一修改文件，+10/−2）：`stamp_sentinel_site` 读 `.db` 头 `buf[20..52]` 32B 盐作 `Some(anchor)` 传 `CheckpointManager::new` 第 5 参（同面先例 `wal_pair_integrity_test.rs::header_salt`，附 64B 头长度断言）；模块头 witness 注释「rewrites the 24B site」同步为 v2 56B 携锚位点面。`src/` 零改动，其余测试文件零改动，断言零触碰，哨兵三元组 `(0,1,0)` 不变，`FileStorage::open`/`BufferPool` 构造与调用时机不变。

**与计划的偏差**

- 无实质偏差。执行时事实两则：①Investigation Fact 4 简写「B04–B16 = 行 34–186 等分 10 批各 12」与 Verification 3 等分公式（全局前 6 批各 11 + 后 10 批各 12）不一致——按 Verification 3 公式执行（执行时清单 N=186 与计划一致：B04–B06 行 34–66 各 11、B07–B16 行 67–186 各 12），非实质，随阻塞一并失效待新 Cycle 重新切分；②RED 按 First test 沿用规则未重跑，依据当次核实：`git diff d7da375..HEAD -- src/ tests/` 为空、工作区洁净。

**自检（Gate 3，T12-R1）**

- diff 严格限于 Targets（单文件单符号 + 模块头注释）；无计划外修改；无新增警告（仅既有 cargo config 弃用提示，与本改动无关）；GREEN 由 6 用例全过证明目标行为（四个哨兵调用点携锚后均通过打开配对校验）。无 Critical/Important；无遗留 Minor。

**验证命令与实际结果**

1. T12-R1 GREEN：`cargo test --test checkpoint_skip_test -- --test-threads=1` → exit 0，`test result: ok. 6 passed; 0 failed; 0 ignored`（GREEN condition 满足）。
2. B03 首跑（整批 11 目标，cargo 中止语义）：前 4 目标 GREEN——checkpoint_skip_test 6/0/0、checkpoint_test 2/0/0、cli_main_profiling_test 10/0/0、cli_session_test 46/0/0；第 5 目标 cli_test `test result: FAILED. 160 passed; 2 failed; 2 ignored`（exit 101），其后 6 目标（composite_index_lifecycle/runtime、concurrent、connection_limit、constraint_enforcement、cross_db_dml）未执行。
3. 失败处置（按本文件失败处理纪律）：单目标复核 `cargo test --test cli_test -- --test-threads=1` → 159 passed; 3 failed; 2 ignored（较首跑多现 `key_set_status_remove`）；再一次整批复核 → 160 passed; 2 failed; 2 ignored（exit 101），失败名捕获：`key_tampered_sealed_checkpoint_exit_1`、`test_newer_version_file_exit_1`。`key_set_status_remove`（:4345）两次批跑均通过、仅隔离重跑失败一次（`expires_at 1796044102 not in [1796044103, 1796044102]`，秒边界窗口竞态）——复核通过按通过处理，注明隔离重跑首跑失败。

**阻塞交接（Gate 4 Cycle 级 → Gate 5）**

- 发现位置：Iteration 004 / Cycle 001-rework / Verification step 2（B03 整批）/ Gate 4。
- Plan 预期 vs 实际：Plan 预期 B03 各目标 0 failed（Risk 仅提示 cli_test 两个长期 `#[ignore]` 用例为已知基线，ignored 非 failed——当次实际 2 ignored 与此吻合）；实际 cli_test 另有两个确定性失败且复核后仍 failed。影响：A25 判据①不可达——B03 后 6 目标未执行，B04–B16 未启动，判据②③（对账）与判据④前提（全量续跑）不能继续。
- 失败归因（当次只读核实；两用例均为 master 既有，本分支零触碰 `cli_test.rs`——`git diff master..HEAD --stat -- tests/cli_test.rs` 为空、无相关提交）：
  1. `key_tampered_sealed_checkpoint_exit_1`（tests/cli_test.rs:3715，断言 :3742）：加密库 DDL+DML 后断言密封位点恰 56B（v1 时代密封格式面，`RTs1` magic + 密封 24B 载荷）；现行产品写 88B v2 密封位点，`assert_eq!(site.len(), 56)` 失败（left: 88, right: 56）。属本 change v2 位点格式演进后未同步的既有断言面。
  2. `test_newer_version_file_exit_1`（tests/cli_test.rs:617，断言 :635）：fixture 手写 64B 头 version=2 充当「更新版本」；本 change 后 v2 即现行版本，打开路径按 v2 头解码（零盐）继续读页面，报 `IO error: failed to fill whole buffer` 而非 `newer version` 文案。属 fixture 版本号过时（version=2 不再是 future；修复候选 = fixture 升至现行版本的下一版本号，或产品侧 newer-version 判定面核查）。
  3. 观察项（非阻塞）：`key_set_status_remove` 秒边界窗口竞态，3 次运行 2 过 1 败——既有用例边界设计，普通时序失败不构成 Issue。
- 修复面判定：两失败的修复候选均在 `tests/cli_test.rs`（fixture/断言面）或涉 `src/` 打开路径语义，均超出本 Cycle T12-R1 Targets（Forbidden：不改其他测试文件；`src/` 零修改）。goal 授权边界内扩大修复视为未批准 → 按 Gate 5 阻塞交 Plan 决策。
- 任务状态：已完成 = T12-R1（Gate 3 PASS、Gate 4 单目标档 PASS）；部分完成 = Verification step 2（B03：4/11 目标 GREEN，cli_test 阻塞，6 目标未执行）；未开始 = step 3–9（B04–B16、三项对账、场景表当轮映射、登记保留核对、结构自检、Response 转 reported）。
- 已通过且恢复时可沿用的独立核查（代码不变前提）：B00–B02 沿用依据复核成立（修复前 `d7da375..HEAD` src/tests 零改动，修复仅触 checkpoint_skip_test.rs ∈ B03）；R8 README——`git diff 1967454..HEAD -- README.md README.zh-CN.md` 为空（当次运行）；S22 探针面——`eb88da2..HEAD` src 仅 pipeline.rs +46 且 `grep -ril profiling src/` 零命中（当次运行）。SNAPSHOT 交接登记清单保留完整（父 Cycle 000-initial.md Act Response：条目三项 + 事实面四项），修复期间事实面无变化。
- 修改文件与工作区：`tests/checkpoint_skip_test.rs`（+10/−2），其余洁净。
- 已通过 Gate：Gate 2（Plan Context ready）；Gate 3（T12-R1）；Gate 4（T12-R1 单目标档）。BLOCK：Gate 4 Cycle 级（B03 cli_test）→ Gate 5。
- 恢复条件：Plan 对两项 cli_test 确定性失败给出新执行依据（扩展 repair item 或 replan）并获批后恢复；恢复时 B03 整批从头重跑（已 GREEN 的 4 目标按届时执行依据决定沿用或重跑），继以 B04–B16 与 step 3–9；清单切分按届时实际 `ls tests/*.rs | sort` 依 Verification 3 等分公式重新生成。

**Persisted Evidence**

（省略——none：Plan Context 既定不创建 Evidence 目录；阻塞现场全部可由上述命令低成本复现，无 `act-added / BLOCKED` 保存需要。）

**Experience Candidates**

None——两项确定性失败属本 change 全量回归域内，将由 Plan 纳入执行依据处置，不另立 Issue；`key_set_status_remove` 为既有用例时序边界普通失败（公共规则 › 记录边界：不构成 Issue）。

**未解决问题**

如阻塞交接所列：cli_test 两项确定性失败等待 Plan 决策修复路径；B03 其余 6 目标与 B04–B16 冻结待恢复。

## Plan Review

- Review Result: rework-required

**Findings**

独立检查（代码、diff、产物当次核实，检查时 HEAD=`9a182fd`，工作区洁净；不以上方 Act Response 自检代替）：

1. **提交一致性 ✓**：`git show --stat 9a182fd` = 本 Cycle 文件（Act Response 区 +145）+ `tests/checkpoint_skip_test.rs` 12（+10/−2）；`git status --short` 洁净；`git diff master..HEAD --stat -- tests/cli_test.rs` 为空（cli_test.rs 本分支零触碰属实）。
2. **T12-R1 修复核实成立 ✓**：diff 严格限于 `stamp_sentinel_site` 单符号 + 模块头注释——读 `.db` 头 `buf[20..52]` 32B 盐 → `Some(anchor)` 第 5 参；哨兵三元组 `write_checkpoint_site(0, 1, 0)` 不变；全部断言零触碰；与 Required behavior/Preserve/Forbidden 逐项一致。单目标 GREEN（6 passed; 0 failed）为当次真实运行（Act Response 验证 1），代码其后零变化，结论沿用成立。
3. **B03 cli_test 两处确定性失败归因核实成立（阻塞 Acceptance）**：
   - (a) `key_tampered_sealed_checkpoint_exit_1`（tests/cli_test.rs:3715，断言 :3742）：`assert_eq!(site.len(), 56, "sealed checkpoint site is 56 bytes")` 为 v1 密封位点字节面——`src/wal/checkpoint.rs:16–19` v1 = `RTs1` + nonce 12 + 密文 24 + tag 16 = 56B，v2 = `RTs1` + nonce 12 + 密文 56 + tag 16 = 88B；:107–109/:146–147 `read_site_file` 恰好 56/88 字节且 `RTs1` 开头才按密封位点解码。现行产品对加密库写 88B v2 密封位点（Act 观测 `left: 88, right: 56` 吻合）。篡改语义与长度无关（末字节 ^= 0x01 = tag 篡改 → `authentication failed` + exit 1）——意图保留、仅断言数字与消息过时，修复候选成立。
   - (b) `test_newer_version_file_exit_1`（tests/cli_test.rs:618，fixture :621–625）：手写 64B 头 version=2 充当「更新版本」；`src/storage/file_header.rs:24` `FORMAT_VERSION = 2`、:135–136 `decode` 仅对 `version > FORMAT_VERSION` 报 `NewerVersion`（"newer version" 文案，`src/storage/error.rs:23`）——v2 已是现行版本，fixture 按 v2 解码（零盐对 v2 明文头合法，:177–179）继续走页面读取 → `IO error: failed to fill whole buffer`。fixture 版本号过时，修复候选成立。同仓权威先例：`tests/file_header_test.rs:175–189` 曾以 version=2 作探针、000 轮改为 `FORMAT_VERSION + 1` 相对探针（:172–173 注释在案）——R3 等价改法有在先形态。
4. **`key_set_status_remove` flaky 定性核实成立（非阻塞）**：窗口断言 `t0 + 900 <= expires_at <= t1 + 900` 为秒粒度（:4328–4345），失败消息 `expires_at 1796044102 not in [1796044103, 1796044102]` 为秒边界窗口判失（子进程内部 now 与两次采样跨秒）；两次批跑均过、隔离重跑失败一次、复核通过——按公共规则›验证 一次复核通过按通过处理成立；既有用例时序边界，普通失败不构成 Issue（Act 定性正确）。处置以后继 Cycle flaky 判定方式承载（计划声明的固定重复次数形态），不改该用例。
5. **B00–B02 与 checkpoint_skip 沿用论证核实成立**：`9a182fd` 相对 `d7da375` 的 src/tests 改动仅 `checkpoint_skip_test.rs`（行 23 ∈ B03）；B00（`--lib --bins`）、B01（行 1–11）、B02（行 12–22）不含该文件，且 `src/` 自 `d7da375` 起零变化——798/0/1 沿用成立。后继修复（T12-R2/R3）将仅触 `cli_test.rs`（行 27 ∈ B03），不触及任何已 GREEN 批次目标，沿用依据在修复后继续成立。
6. **偏差分类复核：Plan 遗漏成立**——两处陈旧断言均为 master 既有用例中的 000 轮演进面（v1 密封位点字节面、「version=2 充当 future」假设），本 change 对 `cli_test.rs` 零改动（不在任何受影响回归集）；父 Cycle Investigation Facts 3 的改动面清单以本 change 修改文件为准，未覆盖「演进面波及的未修改既有测试」的静态清查——遗漏在 Plan，非 Act 偏离（Act 按失败处理纪律单目标复核 + 整批一次复核、注明首跑失败、冻结下游并停止，处置合规）、非现状变化、非新证据。与前次阻塞（checkpoint_skip 哨兵）同根因类——两次零碎暴露；本 Review 以全量静态清查闭合（六类演进面 × 186 文件，适配面收敛为 cli_test.rs 两处，台账与「核不需适配」正面清单全文内联于后继 Cycle），防第三次同类阻塞。
7. **Act Response 其余声明核对一致**：失败处置纪律合规（单目标复核 159/3 → 整批复核 160/2 并注明 `key_set_status_remove` 隔离首跑失败）；偏差①（B04–B16 切分简写与等分公式不一致、按公式执行）非实质且随阻塞失效待新 Cycle 重切；沿用项三项只读核查（B00–B02 依据、R8 README diff 为空、S22 探针面零命中）当次成立；Experience Candidates `None` 合理；Gate 4 BLOCK 记载属实（T12-R1 单目标档 PASS、Cycle 级 BLOCK → Gate 5）。
8. **收敛判断**：A25 gap 较父 Cycle 已缩小（checkpoint_skip 4 失败闭合 → cli_test 2 失败；B03 4/11 目标 GREEN 在案）；连续两个 rework 未缩小同一 gap 的重检条件未触发。本 Review 完成系统性静态清查（B03 剩余 7 目标 + B04–B16 全部 153 未跑目标，及全部 186 文件兜底），无第三处同类面存留——若后继仍出现同类阻塞即触发公共规则›三次失败，须返回设计/需求阶段反思。

**Acceptance Gaps**

- A25 判据①：B03 `cli_test` 2 failed（两处确定性失败复核仍败）+ B03 其余 6 目标未执行（cargo 中止语义）+ B04–B16 未启动——「每一批各自 0 failed」不满足。
- A25 判据②：覆盖对账（missing/extra/duplicate）未开始。
- A25 判据③：总数对账与差额逐文件归因未开始。
- A25 判据④：收尾场景表当轮面仅 `backup_cli_test`（6/0，B01）、`backup_test`（5/0，B01）与 B03 已 GREEN 四目标（checkpoint_skip_test 6/0、checkpoint_test 2/0、cli_main_profiling_test 10/0、cli_session_test 46/0）可主张，其余映射目标未执行到。
- 判据⑤（SNAPSHOT 交接登记）与判据⑥（结构自检四项）已在案成立，不构成 gap，继续保留。

**Evidence**

- `git show --stat 9a182fd`；`git show 9a182fd -- tests/checkpoint_skip_test.rs`（+10/−2 逐行核对）；`git diff master..HEAD --stat -- tests/cli_test.rs`（空）；`git status --short`（洁净）。
- `tests/cli_test.rs` :616–641（R3 fixture 与断言）、:3713–3757（R2 用例体）、:4328–4345（flaky 窗口）当次读取；`src/wal/checkpoint.rs` :16–19/:107–109/:146–147；`src/storage/file_header.rs` :21–24/:125–181（:135–136 NewerVersion 门槛、:171–179 v1/v2 盐规则）；`src/storage/error.rs:23`；`src/database.rs` :100–170（validate_wal_pair：WAL 身份帧配对 + 位点配对）。
- 系统性清查执行记录（当次只读 grep/读核，全部 186 文件）：`RTs1`/`write_checkpoint_site`/`read_site`/`.checkpoint`、`CheckpointManager::new` 全调用点、`Database::open` 调用文件集（150）、`RTSQLDB` 手写头、`to_le_bytes`/`from_le_bytes` 字节面、`salt`/`20..52`/`pairing`/`foreign`、`len()` 字面量（24/56/64/88）、`newer version` 文案、`DbIdentity`/`pair_id`、`set_len`/`truncate`/`rewrite_truncate`、WAL 字节写、`HEADER_SIZE` 偏移算术、整文件字节相等/文件大小相等、版本字样断言——命中逐条读核归类，台账全文内联于后继 Cycle Investigation Facts 2。
- 失败计数与命令：沿用本 Cycle Act Response（HEAD 未变，覆盖未失效）。

**Follow-up Decision**

创建 rework Cycle 而非当前 Cycle 修复：R2/R3 修复落点 `tests/cli_test.rs` 超出 T12-R1 Targets（Forbidden：不改其他测试文件；本 Cycle 变更范围 = `checkpoint_skip_test.rs` 单文件），Act 需要新的 repair item（T12-R2/T12-R3）、新的 Current-State Evidence（88B v2 密封位点写出路径、`FORMAT_VERSION` 现行版本面、清查台账）与重新通过的 Gate 2——符合 iteration-planning › Review 分类「Plan 遗漏需要新的 repair item 或 Gate 2 → rework-required」。目标、范围、依赖、验证方式与验收边界相对 Iteration 004 均不变（修复与清查服务于既有 A25），Iteration Map 不修改、不产生新 Iteration。`replan-required` 不适用（验收边界与验证方式无变化）；「保持 `pending` 当前 Cycle 修复」不适用（Act Response 已 `blocked`，且修复超出当前执行依据变更范围）。已创建 `iterations/004-final-regression/002-rework.md`（Plan Context `Status: ready`，Gate 2 PASS；T12-R2/T12-R3 + 系统性清查台账 + 全量续跑 + 三项对账 + 场景表全量映射 + 结构自检四项，完成形态 = 其 Act Response `Status: reported`）。

**Next Cycle**

`iterations/004-final-regression/002-rework.md`（同 Iteration 目录 rework 本地编号；Gate 2 已通过，`Status: ready`，可交 act 执行 T12-R2/T12-R3 与全量续跑）。

**Next Iteration**

None——Iteration 004 未完成（后继 Cycle 待执行），且 004 为 Map 最后一个 Iteration；本 Iteration 的完成判定随其 Cycle `Review Result: accepted` 作出。
