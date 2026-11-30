# Iteration 004 / Cycle 002: rework——cli_test 陈旧断言适配（系统性清查收口）与全量回归续跑（T12-R2/R3）

## Plan Context

- Status: ready
- Cycle Type: rework

**Cycle Scope**

- Change tasks: T12
- Acceptance gaps: 父 Cycle A25 判据①（每批各自 0 failed——B03 `cli_test` 两用例确定性失败 + B03 其余 6 目标未执行〔cargo 中止语义〕+ B04–B16 未启动）、判据②（覆盖对账未开始）、判据③（总数对账与差额归因未开始）、判据④（收尾场景表当轮面仅 `backup_cli_test` 6/0、`backup_test` 5/0（B01）与 B03 已 GREEN 四目标 `checkpoint_skip_test` 6/0、`checkpoint_test` 2/0、`cli_main_profiling_test` 10/0、`cli_session_test` 46/0 可主张，其余映射目标未执行到）。判据⑤（SNAPSHOT 交接登记）与判据⑥（结构自检四项）已在案成立，不构成 gap，本 Cycle 保留完整登记。
- Repair items: T12-R2（`cli_test.rs::key_tampered_sealed_checkpoint_exit_1` 密封位点断言 56B→88B v2 面）、T12-R3（`cli_test.rs::test_newer_version_file_exit_1` fixture 版本号 2→真正未来版本）——来源 = 父 Cycle 001-rework Act Response 阻塞交接两处归因 + 本 Cycle Investigation Facts 清查台账 A；清查台账确认无第三处同类适配面。
- Inherited scope: R13 全部与 design D11（收尾验证分级 = 全量档，两级预算情形论证在档仍成立）；Iteration Map（tasks.md 七 Iteration）不变——本 rework 只完成既有 Acceptance；000/001/002/003/005/006 accepted 稳定结果只消费不修改；父 Cycle 执行依据的批次配方、失败处理纪律、对账口径、场景表分工、登记清单、自检四项全部继续有效，要点已内联于本文件，Act 无需回读父 Cycle；已 GREEN 结论沿用面与依据见 Starting point（B00–B02 798/0/1、checkpoint_skip_test 单目标 6/0、B03 首四目标、两项沿用核查）。
- Excluded scope: `src/` 产品代码零修改；`tests/` 仅 `tests/cli_test.rs` 可修改（限 T12-R2/R3 Targets；`checkpoint_skip_test.rs` 修复已收敛、`checkpoint_test.rs`/`recovery_test.rs` 的 `None` 调用无打开校验消费不修复——清查台账 B1）；`key_set_status_remove`（cli_test.rs:4296）不改为本 Cycle 修复面（flaky 判定方式见 Verification 2 附注）；ISS 条目翻转/关闭与 SNAPSHOT 正文刷新（experience-recorder / docs-maintainer 职责）；benches、交叉构建、macOS（Map Non-goals）。

**Objective**

T12-R2/T12-R3 修复落地（`cargo test --test cli_test -- --test-threads=1` 单目标 GREEN，2 failed 清零）→ B03 整批从头重跑 GREEN（11 目标）→ B04–B16 依序 GREEN → 覆盖对账（missing 0 / extra 0 / duplicate 0）、总数对账与差额逐文件归因齐全 → 收尾场景表全量当轮映射 + 两项沿用注明 → SNAPSHOT 交接登记保留完整、change 结构自检四项逐项通过 → 本 Cycle Act Response 覆盖为包含修复与全量续跑的完整当前状态后改 `reported`。完成后 A25 全部判据满足。

**Background**

需求来源：R13 收尾轮（MS62 收尾全量回归与状态交接，Consumes I101）。父 Cycle：`001-rework.md`（Act Response `Status: blocked`，Gate 4 BLOCK 于 B03 `cli_test`）。历史问题：000 轮位点/格式演进（v2 头、配对锚、位点字节面）交付时对既有测试的同步适配按「本 change 修改文件」清点，未对「演进面波及的未修改既有测试」做静态清查——`checkpoint_skip_test` 哨兵（第一轮阻塞）与本轮 `cli_test` 两用例（第二轮阻塞）同根因类先后暴露：两用例均为 master 既有、本分支零触碰（`git diff master..HEAD --stat -- tests/cli_test.rs` 为空），其断言分别编码 v1 时代的密封位点字节面与「version=2 充当未来版本」假设，000 轮演进后过时。本 Cycle 原因：以全量静态清查一次性闭合该根因类（台账见 Investigation Facts，适配面收敛为两处），修复后按既有验证计划续跑全量，避免第三次零碎阻塞（公共规则›三次失败；连续两个 rework 未缩小同一 gap 的重检条件未触发——gap 已从「4 用例失败 + 全量未跑」缩小为「2 处陈旧断言 + 全量未跑」）。

**Investigation Facts**

- Starting point: 分支 HEAD = `9a182fd`（父 Cycle 阻塞交接提交；src/tests 相对 `fd6bb7b` 的在案改动不变，工作区 git 洁净当次复核）。已跑 GREEN 并沿用：①B00–B02（`--lib --bins` lib 566/0/1 + bins 0/0/0、B01 141/0、B02 91/0，合计 798/0/1，父 Cycle Act Response 批次表）——沿用依据：其运行于 `d7da375` 工作区，此后 src/tests 变化仅 `tests/checkpoint_skip_test.rs`（行 23 ∈ B03）与即将发生的 `tests/cli_test.rs`（行 27 ∈ B03），均不属 B00（lib+bins）、B01（行 1–11）、B02（行 12–22）任何目标，且 `src/` 自 `d7da375` 起零变化；②T12-R1 单目标 GREEN（checkpoint_skip_test 6/0，`9a182fd` 当次运行，代码其后零变化）；③B03 首四目标（checkpoint_skip_test 6/0、checkpoint_test 2/0、cli_main_profiling_test 10/0、cli_session_test 46/0，父 Cycle Act Response 验证 2）——本 Cycle B03 整批从头重跑将当轮重新覆盖。RED 现场沿用父 Cycle Act Response（cli_test 首跑 160/2 + 整批复核 160/2 同点同数，exit 101；`9a182fd` 后代码零变化、工作区洁净）——变更前合法观察，无需重跑 RED。

- Current-State Evidence（HEAD=`9a182fd` 当次只读实测）：

  1. **失败机制链（归因闭合）**：
     - **T12-R2**：`tests/cli_test.rs:3715` `key_tampered_sealed_checkpoint_exit_1` 于 :3740 读 `db/site.checkpoint`、:3742 断言 `assert_eq!(site.len(), 56, "sealed checkpoint site is 56 bytes")`——56B 是 v1 密封位点字节面（`src/wal/checkpoint.rs:16–19`：v1 = `RTs1`(4) + nonce(12) + 密文(24) + tag(16) = 56B；v2 = `RTs1`(4) + nonce(12) + 密文(56) + tag(16) = 88B，明文 56B 含 32B 盐锚）；`src/wal/checkpoint.rs:107–109/:146–147` `read_site_file` 恰好 56/88 字节且 `RTs1` 开头才按密封位点解码。现行产品对加密库写 88B v2 密封位点（Act 观测 `left: 88, right: 56` 吻合）。篡改语义与长度无关：`site[last] ^= 0x01` 翻转末字节 = tag 篡改 → `authentication failed` + exit 1——意图保留、仅断言数字与消息过时。
     - **T12-R3**：`tests/cli_test.rs:618` `test_newer_version_file_exit_1` fixture :621–625 手写 64B 头 `bytes[8..12] = 2u32` 充当「更新版本」；`src/storage/file_header.rs:24` `FORMAT_VERSION: u32 = 2`，:135–136 `decode` 仅对 `version > FORMAT_VERSION` 报 `HeaderError::NewerVersion`（Display 文案 "newer version"，`src/storage/error.rs:23`）；version=2 已是现行版本 → fixture 按 v2 解码（零盐对 v2 明文头合法，:177–179）继续走页面读取，报 `IO error: failed to fill whole buffer` 而非 newer version。fixture 版本号过时。同仓权威先例：`tests/file_header_test.rs:175–189` `test_newer_version_rejected` 在 v1 基线曾以 version=2 作探针，000 轮改为 `FORMAT_VERSION + 1` 相对探针（:172–173 注释在案：「该测试在 v1 基线曾以 version=2 作为『更新版本』探针——改为相对当前版本的探针，意图不变」）——R3 改法有在先形态。
  2. **系统性陈旧断言清查台账（本 Cycle 核心，当次对全部 186 个 tests/*.rs 执行；六类演进面模式：位点字节长度字面量、手写头版本充当 future/现行、盐区期待、`CheckpointManager::new` 第 5 参 `None` 伴随打开消费、WAL 身份帧/配对面、头偏移算术；另兜底整文件字节相等/文件大小相等/版本字样断言）**：
     - **台账 A（适配项，2 项，全部落 `tests/cli_test.rs`）**：
       | # | 位置 | 现状 | 目标行为 | 改法 |
       |---|---|---|---|---|
       | A1 = T12-R2 | `tests/cli_test.rs:3742`（`key_tampered_sealed_checkpoint_exit_1`） | `assert_eq!(site.len(), 56, "sealed checkpoint site is 56 bytes")`——v1 密封位点字节面 | 断言 88B v2 密封位点；tamper→exit 1 + `authentication failed` 意图保留 | :3742 改 `assert_eq!(site.len(), 88, "sealed checkpoint site is 88 bytes")`（断言消息同步）；同用例其余断言（`RTs1` magic :3743、末字节翻转 :3744–3745、exit 1 :3748–3752、stderr 文案 :3753–3757）零触碰 |
       | A2 = T12-R3 | `tests/cli_test.rs:623`（`test_newer_version_file_exit_1`） | fixture 头 `bytes[8..12] = 2u32` 充当 future | fixture 携带真正的未来版本 → 打开报 `newer version` + exit 1 | :623 改 `&3u32.to_le_bytes()`（与 :624 页大小字面量风格一致、单行最小 diff；等价替代：改引相对常量 `&(rtsql::storage::FORMAT_VERSION + 1).to_le_bytes()`（常量随行内全路径引用即可，或并入 :13 的 `use rtsql::storage::{FORMAT_VERSION, HEADER_SIZE};`——file_header_test.rs:178 同面先例，可防再次过时））；:616 注释与断言（exit 1 + "newer version" :635–641）零触碰 |
     - **台账 B（经核不需适配，Act 执行前对照、禁止触碰；防第三次遗漏的完整正面清单）**：
       - **B1 `CheckpointManager::new` 第 5 参 `None` 全部剩余调用点**：`checkpoint_test.rs:15/:50`（本分支 B03 当轮 GREEN 2/0；文件内零 `Database::open`，位点仅经 `read_checkpoint_site` 直接解码消费，无锚校验）；`recovery_test.rs:78`（全文核实零 `Database::open`；位点由 `RecoveryManager` 直接解码消费，恢复路径无锚校验；与 checkpoint_test 同构——NamedTempFile + `WalWriter::open` + `FileStorage::open` 先例本轮 GREEN 在案）。两文件零触碰（父 Cycle Forbidden 延续）。
       - **B2 位点长度断言全集（其余均已是 v2 面）**：`wal_pair_integrity_test.rs:211`（56B = v2 **明文**位点 `[盐 32][lsn 8][ts 8][watermark 8]`，正确）、:253（88B 密封 v2，正确）；`encryption_test.rs:226/:326/:656`（88B 密封 v2，MS62 T3 已更新）。
       - **B3 v1 形态故意 fixture（演进面行为测试本体，非陈旧）**：`encryption_test.rs:545` `legacy_site_on_v2_db_rejected_as_foreign`（手拼 24B v1 明文位点到 v2 加密库 → "foreign or stale" 拒绝，D4 面锁定）；`:590` `torn_magic_site_does_not_advance_watermark`（`RTs1` + 24B 非密封形态 → 打开成功、水位不推进——`read_site_file` 非 56/88 即非密封语义 `checkpoint.rs:146–147`）。
       - **B4 手写头 fixture 全集（均版本无关或 v2 已更新）**：`file_header_test.rs`（v2 已更新：`FORMAT_VERSION` 相对断言 :61、非零盐 :66–69、newer 探针 = `FORMAT_VERSION + 1` :175–189；version=1 fixture 仅用于版本无关拒绝面——未知 flag :224、页大小 :238、截断 :252——及 v1 重开 :86，版本门槛 1..=2 下全部有效）；`crypto_off_build_test.rs:24–27`（version=1 + 加密位 → no-crypto 构建按未知 flag 拒绝；判定序 version→flags 先于盐规则 `file_header.rs:132–144`，版本无关；`#![cfg(not(feature = "crypto"))]` 默认批 0 用例）。
       - **B5 盐/配对相对面**：`cli_test.rs:3855`（`cache[5..37] == db[20..52]`——两真实文件相对比较，字段位置 v1/v2 不变）；`cli_test.rs:4013–4536` 盐不匹配族（真实库间相对）；加密链正例（真库真钥）。
       - **B6 WAL 身份帧/配对面**：`wal_pair_integrity_test.rs`（v2 本体测试，000 轮交付；:111–127 帧字节读与现行格式一致）；`checkpoint_redo_reduction_test.rs:172–174`（v2 感知，B02 GREEN）；其余 WAL 族（`wal_writer_test`/`wal_record_test`/`wal_buffer_test`/`wal_handle_test`/`wal_integration_test`/`group_commit_protocol_test`）经产品 API 读写，身份帧由产品在 v2 空初态自动前置（`src/database.rs:100–104` 注释面）；`wal_handle_test.rs:113` 首记录 LSN 0 断言在无锚/身份帧两形态下均成立（身份帧 LSN 0）。
       - **B7 WAL 文件手术面**：`set_len`/`truncate` 仅 `connection_limit_test.rs:61`、`serve_test.rs:288`（内存缓冲，非文件）；WAL 文件写入仅 `wal_pair_integrity_test.rs:74`（v2 本体）与 `backup_cli_test.rs:292`（外来伴生注入，B01 GREEN）。
       - **B8 头偏移算术面**：`HEADER_SIZE + N×4096` 用户（`drop_table_free`/`free_page_lifecycle`/`release_path_bounded`/`write_path_slot_bounds`/`check_command`/`data_page_bounded`/`recovery_bounded`/`catalog_bounded`/`index_read_bounded`/`gc`/`cli_test.rs:6142`）——头大小 64B v1/v2 不变，全部有效。
       - **B9 故障注入面**：位点路径目录占据（`drop_persistence_test.rs:428–450`、`wal_auto_checkpoint_test.rs:112–120`）——格式无关注入。
       - **B10 legacy 面**：`legacy_compat_test.rs` + `tests/fixtures/legacy/`（v1 夹具；v1 打开路径按版本门槛保留 `file_header.rs:171–173`；000 轮 GREEN 于 v2 打开路径生效后，001–006 改动均不在打开/格式校验路径——backup 入口、写闸门基建、pipeline F10 臂、CALL/DML 目标闸门）。
       - **B11 只读自比较与度量面**：`readonly_session_test.rs:9`（`.wal`/`.checkpoint` checksum 前后自比较）；`ms53_allocator_measure.rs`/`ms53_copy_measure.rs`（零格式面引用）；`memory_db_test`（`:memory:` 无文件）。
       - **B12 已 GREEN 批次目标（B00–B02 全部、B03 行 23–26）**：当轮真实运行覆盖强于静态清查（798/0/1 + 四目标 GREEN 在案）；静态复扫未见额外陈旧面（`checkpoint_redo_reduction_test` v2 感知、`checkpoint_command_test`/`check_command_test` B02 GREEN）。
       - **B13 整文件字节相等/大小相等兜底**：`decimal_blob_test.rs:341`、`cli_test.rs:4414`（同测试内前后自比较）；`cli_test.rs:4100/:4573`（键文件字面量）；无跨进程整 `.db` 字节相等断言（v2 盐随机性面清白）；文件大小相等断言仅拒绝夹具（8192 垃圾文件等）。
       - **B14 版本字样断言兜底**：`schema_version`/MVCC row version/view 名 `v1`/`v2` 等命中均属行版本/模式版本域，非格式版本面。
  3. **批次构成与续跑面（当次复核）**：`ls tests/*.rs | sort | wc -l` = 186；行 27 = `cli_test.rs`；B03 = 行 23–33 共 11 目标（`checkpoint_skip_test`、`checkpoint_test`、`cli_main_profiling_test`、`cli_session_test`、`cli_test`、`composite_index_lifecycle_test`、`composite_index_runtime_test`、`concurrent_test`、`connection_limit_test`、`constraint_enforcement_test`、`cross_db_dml_test`）；B04–B16 = 行 34–186 按全局等分公式（前 6 批各 11 + 后 10 批各 12）切分；+B00 共 17 批。cargo 于首个失败目标后中止该批后续目标——B03 其余目标与 B04–B16 从未执行，整批重跑属首跑非复核。
  4. **父 Cycle 已完成登记项**：SNAPSHOT 刷新交接登记清单（条目三项：ISS44 翻转 closed / ISS58 关闭 / ISS59 关闭；事实面四项：v2 文件族配对身份与打开拒绝面、`rtsql backup` 入口与自带验证、单写者守卫合同、附加库写闸门两形态）与 change 结构自检四项材料核对在父 Cycle Act Response 在案；两项沿用核查当次成立（R8 README：`git diff 1967454..HEAD -- README.md README.zh-CN.md` 为空；S22 探针面：profiling 面零残留、`eb88da2..HEAD` src 仅 `pipeline.rs` +46 不在探针执行路径）。本 Cycle 修复只触 `cli_test.rs`，两项沿用依据预期仍成立——Act 执行时各以一次只读核查复核（见 Verification 7）。

- Code and Critical Path: 修改面仅 `tests/cli_test.rs` 两处（:3742 断言行；:623 fixture 行——如选常量替代则连同 :13 导入行扩展 `FORMAT_VERSION`）。消费链：R2——加密库 close 落盘 88B v2 密封位点 → 测试读文件断言长度 → 末字节翻转 → CLI 打开按密封位点解码 → tag 篡改 → `authentication failed` + exit 1；R3——CLI 以手写头文件启动 → `FileStorage::open` 头解码 `version > 2` → `NewerFileVersion` → CLI 映射 exit 1 + "newer version"。零产品代码路径。

**Implementation Guidance**

- 清查台账 B 为「经核不需适配」的正面清单：Act 修复与续跑中不得以任何理由触碰其条目；执行中出现疑似陈旧面失败时，先对照台账 B 判类，再按 Risks 的 RED 即适配条款处置。
- RED 沿用不重跑：两用例的 RED = 父 Cycle Act Response 两轮失败记录（`9a182fd` 现场同点同数），按公共规则›验证 沿用规则直接作为变更前合法观察；修复落地后先单目标 GREEN，再进入批级续跑。

**Task Definitions**

### T12-R2: 密封位点断言 56B→88B v2 面——key_tampered_sealed_checkpoint_exit_1 RED→GREEN

- Requirement/Scenario: R13（A25 判据①「每一批各自 0 failed」的修复项；目标面 = B03 `cli_test`）；台账 A1。
- Depends on: None
- Targets: `tests/cli_test.rs::key_tampered_sealed_checkpoint_exit_1` 的 :3742 断言行（唯一修改行）。
- Current behavior: 加密库 DDL+DML close 后 `db/site.checkpoint` 为 88B v2 密封位点，:3742 断言恰 56B 失败（`left: 88, right: 56`，父 Cycle 两轮同点同数在案）。
- Required behavior: :3742 断言 `assert_eq!(site.len(), 88, "sealed checkpoint site is 88 bytes")`；用例全过——tamper（末字节翻转）→ CLI 查询 exit 1 + stderr 含 `authentication failed` 意图完整保留。
- Preserve: 断言零弱化（`RTs1` magic 断言 :3743、末字节翻转写入 :3744–3746、exit 1 断言、`authentication failed` 文案断言全部保持）；同文件其他用例零触碰；产品代码零改动。
- Forbidden: 不改 `src/`；不改 `cli_test.rs` 其他行（含 :623 fixture 行——归 T12-R3）；不引入共享 helper/判定层。
- First test: Bug 分支——RED 已当次观察并在案（父 Cycle Act Response：首跑 160/2 + 整批复核 160/2 同点同数；覆盖未变化依据 = `9a182fd` 后 src/tests 零改动、工作区洁净），直接沿用无需重跑；修复落地后 GREEN = `cargo test --test cli_test -- --test-threads=1` → 退出码 0、摘要行 `test result: ok. <N> passed; 0 failed; 2 ignored`（N 以当次实际输出为准——本轮基线 160 passed + 修复 2 用例转绿 = 162 预期，参考值非判据；2 ignored = 两个长期 `#[ignore]` 校准/诊断用例，已知基线形态）。
- GREEN condition: 上述单目标命令退出码 0 且摘要行 failed 0。
- Verification: T12-R2 与 T12-R3 同文件，两修复落地后联合执行一次单目标 GREEN（见 T12-R3 Verification），不重复运行；随后进入 Cycle 级续跑（本文件 Verification 节）。失败含义：单目标仍失败或出现新失败点 → 对照台账与 RED 即适配条款处置。
- Stop when: 修复后单目标仍失败（归因失效或出现新失败面）→ 停止返回 Plan；GREEN 需以触碰 `src/` 或其他测试文件、或弱化断言为代价 → 停止返回 Plan；实际 diff 超出 Targets → 停止返回 Plan。

### T12-R3: fixture 版本号 2→真正未来版本——test_newer_version_file_exit_1 RED→GREEN

- Requirement/Scenario: R13（A25 判据①修复项；目标面 = B03 `cli_test`）；台账 A2。
- Depends on: None（与 T12-R2 同文件、互不重叠，可同批实施）
- Targets: `tests/cli_test.rs::test_newer_version_file_exit_1` 的 :623 fixture 行（唯一修改行；如选 `FORMAT_VERSION + 1` 常量替代，连同 :13 导入行扩展，共两行）。
- Current behavior: fixture 手写 64B 头 version=2（现行版本）→ 打开按 v2 解码继续读页面 → `IO error: failed to fill whole buffer`，不报 `newer version`，:635–641 断言失败（父 Cycle 两轮在案）。
- Required behavior: :623 改 `&3u32.to_le_bytes()`（主选——与 :624 页大小字面量风格一致、单行最小 diff；等价替代 = 相对常量 `&(rtsql::storage::FORMAT_VERSION + 1).to_le_bytes()`，file_header_test.rs:178 同面先例；两法均保留「文件由新版创建 → exit 1 + newer version」意图，act 择一实施并在 Act Response 记录所选项）→ `decode` 于 `file_header.rs:135–136` 报 `NewerVersion(3)` → CLI exit 1 + stderr 含 `newer version`。
- Preserve: 断言零弱化（exit 1 断言 :635–638、"newer version" 文案断言 :639–641、:616 注释意图全部保持）；magic :622 与页大小 :624 两行零触碰；同文件其他用例零触碰；产品代码零改动。
- Forbidden: 不改 `src/`（产品侧 newer-version 判定面为正确设计面，不核查不改）；不改 `cli_test.rs` 其他行（含 :3742——归 T12-R2）；不引入共享 helper/判定层。
- First test: Bug 分支——RED 沿用同 T12-R2（同一轮两轮失败记录在案）；修复落地后 GREEN = 与 T12-R2 联合执行 `cargo test --test cli_test -- --test-threads=1` → 退出码 0、摘要行 failed 0。
- GREEN condition: 同 T12-R2 联合单目标命令退出码 0 且摘要行 failed 0。
- Verification: 同 T12-R2（联合单目标 GREEN 一次）；随后 Cycle 级续跑。失败含义同 T12-R2。
- Stop when: 同 T12-R2；另——若发现 version=3 仍不触发 `newer version`（意味着存在未知版本门槛逻辑）→ 停止返回 Plan，不得改产品代码迁就。

**Invariants**

- 修复后继续遵守父 Cycle 既有不变量，变更范围按本 Cycle 收窄：`src/` 零修改；`tests/` 仅 `cli_test.rs`（限 T12-R2/R3 Targets 两处）可修改；`checkpoint_skip_test.rs`/`checkpoint_test.rs`/`recovery_test.rs` 及台账 B 全部条目零触碰；ISS 条目、SNAPSHOT 零触碰。
- 全量结论唯一形态：每一批各自退出码 0 且摘要行 failed 0；缺一批不得声明全量通过；批次表（批号、目标列表、退出码、passed/failed/ignored）完整保留在本 Cycle Act Response，B00–B02 与 B03 首四目标沿用注明来源与理由。
- 串行不放宽：批内 `--test-threads=1`、批间顺序、不并发启动多批。
- 判定只用 cargo 原生退出码与输出 + 单步计数管道 `2>&1 | grep -E "^test result: "`（退出码取管道首段 `PIPESTATUS[0]`；只读冒号后带空格的摘要行）；不新增脚本、封装命令、专用参数或判定层。
- 不创建 Evidence 目录（批次表与计数写入 Act Response 即可，全部验证可低成本重跑）。

**Acceptance**

- A25（R13 → T12，含 repair items T12-R2/T12-R3；验收边界与父 Cycle 一致，不扩大不收窄）：①全量分批回归 0 failed——B00–B02 沿用（注明依据）+ B03–B16 当轮 GREEN，批次表 + 覆盖对账 missing 0 / extra 0 / duplicate 0 + 差额逐文件归因齐全，两个计数口径（目标数、`test result:` 摘要行数——`--lib --bins` 一批产出两条摘要行）写明；②收尾场景表/自检清单逐项完成（自动化面当轮执行「场景 → 目标 → 批次号」映射明确，沿用两项注明来源与覆盖未变化依据）；③SNAPSHOT 刷新交接登记在案（保留父 Cycle 完整清单）；④change 结构自检四项逐项通过。
- 映射：R13→T12（T12-R2/T12-R3 → A25 判据①前置）；First Test 映射沿 change `tasks.md` RTM（R13 行 = M19 批次表 + 对账，Iteration 004 Act Response——本 Iteration 最终以本 rework Cycle 的 Act Response 承载）。

**Verification**

1. T12-R2/R3 联合 GREEN：两修复落地后 `cargo test --test cli_test -- --test-threads=1` → exit 0、摘要行 failed 0（RED 依据见 First test，不重跑）。
2. B03 整批从头重跑（cargo 中止语义：不得只跑部分目标）：`cargo test --test checkpoint_skip_test --test checkpoint_test --test cli_main_profiling_test --test cli_session_test --test cli_test --test composite_index_lifecycle_test --test composite_index_runtime_test --test concurrent_test --test connection_limit_test --test constraint_enforcement_test --test cross_db_dml_test -- --test-threads=1` → exit 0、摘要行 failed 0。
3. B04–B16 依序：按执行时实际 `ls tests/*.rs | sort` 行 34–186 按全局等分公式切分（B = ceil(N/12) = 16，前 6 批各 11 + 后 10 批各 12；N 变化时按等分规则重新切分并在对账中体现），每批 `cargo test --test <f1> ... --test <fk> -- --test-threads=1 2>&1 | grep -E "^test result: "`，逐批记录退出码与 passed/failed/ignored；批间严格串行。
4. 批次表补全：B00–B02 沿用（依据见 Starting point，来源 = 父 Cycle Act Response 批次表）+ B03–B16 当轮结果，合计核对。
5. 三项对账：①覆盖对账——执行时实际文件集合 vs 批次表逐项比对，missing 0 / extra 0 / duplicate 0；②总数对账——目标数与 `test result:` 行数两个口径写明；③差额归因——相对 MS61 旧基线按「新增 4 文件（`backup_cli_test` +404、`backup_test` +343、`single_writer_guard_test` +1155、`wal_pair_integrity_test` +308）+ 7 个既有文件增量（`checkpoint_redo_reduction_test` +8、`checkpoint_skip_test` 001-rework 携锚修复、`checkpoint_test`、`encryption_test` 重构净删、`file_header_test`、`recovery_test`、`system_table_test` +43；本 Cycle 另有 `cli_test.rs` 两处断言/fixture 行适配——相对基线用例数不变）」逐文件归因（基线数字只作参考，通过判据只有每批 0 failed）。
6. 失败处理纪律（父 Cycle 配方内联，规则不变）：任一批 failed → 先单独复核该用例 → 再一次整批复核（通过按通过处理并注明首跑失败）；复核后仍 failed → 对照台账 B 判类并按 Risks RED 即适配条款处置，不满足条款时写 Act Response（失败测试名 + 首跑/复核计数）并停止交 Plan；cargo 在首个失败目标后中止该批——复核必须重跑整批；判定失败归因不明时不重复整轮全量，只对疑点定向审计；无关失败不迁就、不改其他模块。
7. 收尾场景表全量当轮映射（Act Response 按「场景 → 目标 → 批次号」列出）：S1/S2/S3/S7/S8/S10/S12（`backup_cli_test` 真实子进程 + `encryption_test`）；S5/S6（`backup_test` 固定重复形态）；S9（`backup_test` 拒绝面）；S13–S16（`wal_pair_integrity_test`）；S17（`legacy_compat_test`）；S18–S21（`single_writer_guard_test` 002 族 + `explicit_tx_test`/`concurrent_test`）；S22 翻转面（`cli_main_profiling_test`/`diagnostics_statement_test`）；S23（`system_table_test` F10 同面 + `explain_test` 0A000 锁定）；S24a–e（`single_writer_guard_test` 005 族）；S25a–e（`single_writer_guard_test` 006 族）。沿用两项注明来源与覆盖未变化依据：S22 真实 CLI 两态探针（来源 = `eb88da2` 003 Act Response 两轮 9 通道 IDENTICAL；依据 = profiling 面零残留且其后零触碰，005/006 改动均在附加目标路由路径不进入探针执行路径）；R8 README 人工核对（来源 = 001/002 Act Response 记录；依据 = README 双语文件自 `1967454` 零变化——本 Cycle 修复只触 `cli_test.rs`，Act 以一次只读 `git diff 1967454..HEAD -- README.md README.zh-CN.md` 复核仍为空）。任一沿用依据被失效 → 该项转当轮人工执行：构建 `rtsql` → 执行 README 样例命令 → 所见与文案一致（一句话记入 Act Response）。
8. SNAPSHOT 刷新交接登记清单保留完整登记（父 Cycle Act Response 清单：条目三项 + 事实面四项；若修复期间事实面有变如实更新——预期无）。
9. change 结构自检四项逐项核对写结论：tasks 状态与实际完成一致（T12 于本 Cycle 完成后如实登记）；design 与已实现行为一致；Iteration/Cycle 文件齐全（七 Iteration 目录 + 004 目录三个 Cycle 文件）；`Review Result` 与流程状态一致。
10. 全部通过后，本 Cycle Act Response 覆盖为包含 T12-R2/R3 修复 + 全量续跑 + 三项对账 + 场景表映射 + 登记与自检的完整当前状态，`Status: reported`。

- **flaky 判定方式（计划声明的不稳定验证形态，公共规则›验证）**：`key_set_status_remove`（`tests/cli_test.rs:4296`）为既有秒边界时序用例（窗口断言 `t0 + 900 <= expires_at <= t1 + 900` 秒粒度，:4328–4345；本轮隔离重跑一次判失、复核通过在案）——该用例任一批内失败时，单用例 `cargo test --test cli_test key_set_status_remove -- --test-threads=1` 重复执行，固定次数上限 = 总执行 3 次（含批内首跑），任一次通过即按通过处理并在 Act Response 注明首跑失败与执行次数；三次均失败方按确定性失败进入本节 6 的纪律（静态清查判定其窗口为秒粒度时序面、不属 000 轮演进面六类——RED 即适配条款 (b) 不满足，停止交 Plan 由 Plan 按届时证据决策）。不修改该用例、不纳入修复面。

**Gate 2 Readiness**

PASS——Step 5 审查 11 项逐项通过：无 TBD/TODO（R2/R3 修复读法单值：:3742 逐字给出、:623 主选字面量 3 + 等价常量替代二选一并要求记录；续跑配方、对账口径、场景映射、自检清单、flaky 判定方式、失败处理全部单值写明）；无需求裁剪（A25 边界与父 Cycle 一致，零扩大零收窄）；tasks/design/Cycle 一致（Iteration 004 Map 条目与收尾分级不变，rework 不修改 Map——目标/范围/依赖/验证方式/验收边界均未变化，修复服务于既有 A25）；Current-State Evidence 全部来自 HEAD=`9a182fd` 当次只读实测（两失败链逐环源码定位、六类演进面 × 186 文件清查台账、批次行号复核、登记项在案确认）；repair item 含完整执行依据与 GREEN/停止条件；影响面与执行入口已定位（两处单行修改 + 整批命令单值）；无关范围零触碰（`src/`、台账 B 全部条目、ISS、SNAPSHOT 进入 Preserve/Forbidden）；Map 覆盖不变且收尾分级明确（全量档论证在档仍成立）；新 Act 只读公共规则 + 本 Cycle 即可从 T12-R2 开始（修复读法、RED 沿用依据、台账 B 正面清单、续跑配方、flaky 政策、登记与自检材料全部内联，无需回读父 Cycle）；非实质未知项仅执行时环境事实（文件数是否仍 186——已声明执行时重新生成并对账；单目标 passed 计数以实际输出为准——均属环境事实非设计未知）；验证直接证明目标行为（联合单目标 GREEN + 每批退出码与 failed 计数即判定），无身份证明机制、判定层或自引用验证。goal 派发授权覆盖本 Gate 的用户批准检查点（goal 注入授权声明：Review 后继 Cycle 的 Gate 2 放行视为已获批准），检查标准未降低。

**Persisted Evidence**

（省略——none：批次表、三项计数、对账与归因写入 Act Response 即可；全部验证可由批次命令低成本重跑，无不可复现结构。）

**Risks and Notes**

- 全量续跑 B03–B16（14 批）串行耗时较长；批间可分次执行（每批独立调用），已跑批次结论在代码未变时沿用，恢复执行时重新检查最近边界并核对工作区未变化（`git status` 洁净 + 修复 diff 仅 Targets 两处）。
- B03 其余目标与 B04–B16 属首跑（cargo 中止语义未执行到）；若出现新失败按失败处理纪律处置，先对照台账 B 判类。
- **RED 即适配条款（静态清查兜底，防第三次同类阻塞；goal 授权范围内）**：执行中若出现清查台账未收录的确定性失败，且**同时满足**以下三项，act 就地适配并在 Act Response 逐项登记（文件:行:失败签名:改法），无需返回 Plan：(a) 失败测试属 master 既有且本分支对其零触碰或仅 000 轮机械补参/登记面（当次 `git diff fd6bb7b..HEAD --stat -- <该文件>` 核实）；(b) 失败签名属本文件 Investigation Facts 2 枚举的六类 000 轮演进面之一；(c) 修复形态与 T12-R2/R3 同类——仅该测试文件内断言/fixture 行的机制形态更新，测试意图与断言强度零弱化，`src/` 零触碰。任一项不满足（涉产品行为、非演进面失败、需弱化断言）→ 按失败处理纪律停止交 Plan，不得引用本条款扩面。
- 若 T12-R2/R3 实际 diff 超出 Targets → Stop when 返回 Plan（当前证据：两处均为单行断言/fixture 面，无需产品改动）。
- `cli_test.rs` 两个长期 `#[ignore]` 校准/诊断用例为已知基线形态，ignored 非 failed；`encryption_test.rs` 批内计数以当次实际输出为准。
- 非阻塞 Minor finding（父 Cycle Plan Review 记录，不处置）：`src/storage/file_header.rs:10/:47/:112` 残留 v1「明文库盐全 0」注释表述，与 v2 规则不一致——纯注释过时，修复归后续产品文档轻量路径，本 Cycle Preserve 产品代码零改动。
- 收敛判断在案：A25 gap 连续两轮缩小（checkpoint_skip 4 失败 → cli_test 2 失败 → 预期清零）；本 Cycle 清查台账已对六类演进面做全量静态收口，若仍出现同类第三次阻塞，按公共规则›三次失败 停止并返回设计/需求阶段反思，不得创建第四次同类 Cycle。

## Act Response

- Status: blocked

**实际改动（T12-R2 + T12-R3，已完成）**

- `tests/cli_test.rs`（唯一修改文件，2 行）：①:3742 `key_tampered_sealed_checkpoint_exit_1` 断言 `site.len()` 56→88、消息同步 "sealed checkpoint site is 88 bytes"（v2 密封位点字节面：`RTs1`(4) + nonce(12) + 密文(56) + tag(16)；台账 A1）；②:623 `test_newer_version_file_exit_1` fixture 头 `bytes[8..12]` 由 `2u32` 改 `3u32.to_le_bytes()`（**选用主选字面量方案**——与 :624 页大小字面量风格一致、单行最小 diff；未选 `FORMAT_VERSION + 1` 常量替代，:13 导入行零改动；台账 A2）。`git diff` 核实恰 2 处各 1 行；两用例其余断言（`RTs1` magic、末字节翻转、exit 1、`authentication failed`/`newer version` 文案）与同文件其他用例零触碰；`src/` 零改动；无共享 helper/判定层。

**与计划的偏差**

- 无实质偏差。执行事实四则如实记录：①R3 方案选择如上（计划要求记录所选项）；②B04 失败定性后，按失败处理纪律本应立即停止，因 B05–B16 与中止批余目标属首跑未执行面、且行为冲突面无静态台账可预判数量，改为**只读清点续跑**（未做任何修复、未触碰台账 B 与任何 Forbidden 文件），使本 Response 一次给出完整失败清单供 Plan 决策；③B07 批中止后余目标补跑分两段完成——首段行 74–78，第二段补漏行 71–73（group_recovery/group_statement_matrix/group_tx_session），12 目标最终全部恰一次完整执行；④RED 按沿用规则未重跑（父 Cycle 两轮失败记录，`9a182fd` 后代码零变化、工作区洁净，当次复核成立）。

**自检（Gate 3，T12-R2/R3）**

- diff 严格限于两处 Targets；断言零弱化（R2 仅数字与消息同步到 v2 面、R3 保留 future-version 探针意图与全部文案断言）；无新增警告（仅既有 cargo config 弃用提示，与本改动无关）；GREEN 由 162 passed（含两修复用例）证明。无 Critical/Important；无遗留 Minor。

**验证命令与实际结果**

1. T12-R2/R3 联合单目标 GREEN：`cargo test --test cli_test -- --test-threads=1` → exit 0，`test result: ok. 162 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 131.26s`（与 First test 预期形态一致：160 基线 + 2 转绿 = 162，2 ignored 已知形态）。RED 未重跑（沿用）。
2. B03 整批从头重跑（11 目标，`--test-threads=1`）→ exit 0：checkpoint_skip_test 6/0/0、checkpoint_test 2/0/0、cli_main_profiling_test 10/0/0、cli_session_test 46/0/0、cli_test 162/0/2、composite_index_lifecycle_test 7/0/0、composite_index_runtime_test 6/0/0、concurrent_test 10/0/0、connection_limit_test 3/0/0、constraint_enforcement_test 26/0/0、cross_db_dml_test 19/0/0——合计 297 passed / 0 failed / 2 ignored。父 Cycle GREEN 的首四目标当轮重新覆盖。
3. B04–B16 当轮首跑（执行时 `ls tests/*.rs | sort | wc -l` = 186 与计划一致，切分按全局等分公式：B04–B06 行 34–66 各 11、B07–B16 行 67–186 各 12）：

   | 批 | 目标数 | exit | passed | failed | ignored | 备注 |
   |---|---|---|---|---|---|---|
   | B04 | 11 | 101 | 121 | **2** | 0 | ddl_layout_publication_test 9/2/0（首跑 + 整批复核两轮同数，另单用例复核一轮） |
   | B05 | 11 | 0 | 109 | 0 | 0 | |
   | B06 | 11 | 0 | 183 | 0 | 0 | encryption_test 15/0、explicit_tx_test 21/0、explain_test 10/0 |
   | B07 | 12 | 101（批中止） | 91 | **1** | 0 | group_commit_protocol_test 9/1/0；复核同败；余 8 目标分两段补跑全 GREEN（含行 71–73 补漏段） |
   | B08 | 12 | 0 | 108 | 0 | 0 | |
   | B09 | 12 | 0 | 79 | 0 | 0 | legacy_compat_test 16/0 |
   | B10 | 12 | 0 | 131 | 0 | 0 | network_server_test 0/0/0（cfg 门控零用例基线形态） |
   | B11 | 12 | 0 | 235 | 0 | 0 | |
   | B12 | 12 | 0 | 102 | 0 | 0 | |
   | B13 | 12 | 0 | 152 | 0 | 0 | single_writer_guard_test 18/0（002/005/006 三族 GREEN） |
   | B14 | 12 | 101（批中止） | 165 | **1** | 0 | statement_cancellation_test 8/1/0；复核同败；余 11 目标补跑全 GREEN |
   | B15 | 12 | 0 | 163 | 0 | 0 | |
   | B16 | 12 | 0 | 86 | 0 | 0 | wal_pair_integrity_test 7/0 |

   当轮合计（B03–B16，164 目标）：2022 passed / 4 failed / 2 ignored。
4. B00–B02 沿用（依据见 Plan Context Starting point，来源 = 父 Cycle Act Response 批次表）：`--lib --bins` lib 566/0/1 + bins 0/0/0（2 摘要行）、B01 行 1–11 共 141/0/0、B02 行 12–22 共 91/0/0——合计 798 passed / 0 failed / 1 ignored。沿用依据当次复核仍成立：本 Cycle 修复仅触 `tests/cli_test.rs`（行 27 ∈ B03），不涉 B00（lib+bins）、B01、B02 任何目标。
5. 三项对账：①覆盖对账——186 目标全部恰一次完整执行（164 当轮 + 22 沿用）+ lib/bins 沿用 2 内部目标；B07/B14 中止批余目标经补跑恰好补齐无重漏（group_commit_protocol_test 与 statement_cancellation_test 各执行两次属失败复核纪律既定形态，覆盖按目标计）→ missing 0 / extra 0 / duplicate 0。②总数对账——目标数口径 = 186 文件目标 + 2 内部目标；`test result:` 摘要行口径 = 当轮 164 行 + 沿用 24 行 = 188 行。passed 2820 / failed 4 / ignored 3 → 判据①「每批 0 failed」不满足（B04/B07/B14 三批）。③差额归因——相对 MS61 基线：新增 4 文件（backup_cli_test +404、backup_test +343、single_writer_guard_test +1155、wal_pair_integrity_test +308）+ 7 既有文件增量（checkpoint_redo_reduction_test +8、checkpoint_skip_test 001-rework 携锚修复、checkpoint_test、encryption_test 重构净删、file_header_test、recovery_test、system_table_test +43）；本 Cycle cli_test 两行适配不改用例数；当轮 4 failed 为新增行为冲突面（见阻塞交接），非计数口径差错。基线数字仅作参考，判据仍为每批 0 failed。
6. 收尾场景表当轮映射（全部 GREEN，无场景缺口）：S1/S2/S3/S7/S8/S10/S12 → `backup_cli_test`（B01 沿用 6/0）+ `encryption_test`（B06 当轮 15/0）；S5/S6 → `backup_test` 固定重复形态（B01 沿用 5/0）；S9 → `backup_test` 拒绝面（B01 沿用）；S13–S16 → `wal_pair_integrity_test`（B16 当轮 7/0）；S17 → `legacy_compat_test`（B09 当轮 16/0）；S18–S21 → `single_writer_guard_test` 002 族（B13 当轮 18/0）+ `explicit_tx_test`（B06 当轮 21/0）+ `concurrent_test`（B03 当轮 10/0）；S22 → `cli_main_profiling_test`（B03 当轮 10/0）+ `diagnostics_statement_test`（B05 当轮 14/0），翻转面探针沿用；S23 → `system_table_test` F10 同面（B14 余目标当轮 7/0）+ `explain_test` 0A000 锁定（B06 当轮 10/0）；S24a–e → `single_writer_guard_test` 005 族（B13 当轮）；S25a–e → `single_writer_guard_test` 006 族（B13 当轮）。两项沿用当次只读复核成立：R8 README——`git diff 1967454..HEAD -- README.md README.zh-CN.md` 为空（当次运行）；S22 探针面——`git diff eb88da2..HEAD --stat -- src/` 仅 `src/pipeline.rs` +46（当次运行，与父 Cycle 核查一致，profiling 面零变化）。
7. flaky 判定：`key_set_status_remove` 条款未触发——单目标 GREEN 与 B03 重跑两轮均通过（无一次失败），无需 3 次执行政策，未修改该用例。
8. SNAPSHOT 交接登记：父 Cycle 000-initial.md Act Response 清单（条目三项 + 事实面四项）保留完整；本 Cycle 修复只触 cli_test.rs 两行断言/fixture，事实面无变化，无需更新。
9. change 结构自检四项：①tasks 状态与实际完成一致——T12 仍在进行（本 Cycle blocked），全局 tasks.md 未被 rework Cycle 触碰（公共规则：rework 只记录本地 repair item）；②design 与已实现行为一致——design 未变，已实现行为与 design 一致，4 failed 为新写闸门面与既有进程内并发协议的适配缺口（设计层决策待 Plan），非 design-实现不符；③Iteration 与 Cycle 文件齐全——七 Iteration 目录（000-wal-pair-integrity、001-quiesced-backup、002-single-writer-guard、003-legacy-closure、004-final-regression、005-iss58-call-participant-write-gate、006-iss59-autocommit-routed-dml-target-gate）在案，004 目录 000-initial.md / 001-rework.md / 002-rework.md 三文件齐全；④`Review Result` 与流程状态一致——本 Cycle Plan Context ready、Review 未写（Plan 职责）、Act Response blocked，一致。

**阻塞交接（Gate 4 Cycle 级 → Gate 5）**

- 发现位置：Iteration 004 / Cycle 002-rework / Verification step 3（B04 首批）/ Gate 4。
- Plan 预期 vs 实际：Plan 预期 B04–B16 首跑要么 GREEN、要么落入台账 B 已核面或 RED 即适配条款（六类 000 轮演进面的断言/fixture 机制形态更新）；实际出现 4 处确定性失败（3 文件），全部为**本 change 新增写闸门/写路径行为与 master 既有进程内并发协议的冲突**，条款 (b)(c) 均不满足。影响：A25 判据①「每批各自 0 failed」不可达（B04/B07/B14 三批），判据②③总数口径含 4 failed；判据④⑤⑥当轮已成立（场景映射全 GREEN、登记完整、自检四项通过）。
- 失败清单（各 3 次执行——首跑 + 单用例复核 + 整批复核——全部失败，确定性成立；涉及文件均为 master 既有且本分支零触碰，`git diff fd6bb7b..HEAD --stat -- <文件>` 当次核实为空）：
  1. `tests/ddl_layout_publication_test.rs::add_column_waits_out_inflight_narrowing_and_reopen_matches`（panic :687）：fixture 语句（ALTER TABLE t ADD COLUMN）在到达加列窄化等待锚点前以 `Err(SqlError { message: "database is locked: write gate held by another writer: <tmp>/ddl_layout_publication.db" })` 结束——先行停于 DDL 提交窗口的 DROP 语句持有写闸门，ADD COLUMN 预算等待超时，MS40 窄化等待协议不可达。
  2. `tests/ddl_layout_publication_test.rs::concurrent_same_table_ddl_is_refused`（:522）：同表第二条窄化 DDL 期望 ISS29 显式拒绝（错误点名 `'t'` + 含 `refused`/`in-flight`），实际得 `database is locked: write gate held by another writer`——写闸门先行于 ISS29 拒绝面。
  3. `tests/group_commit_protocol_test.rs::s5_cancel_before_decision_rolls_back_and_session_usable`（:568 unwrap）：participant.db 语句得同一 `DatabaseLocked` 签名，cancel-before-decision 参与者流程被闸门拒绝终结。
  4. `tests/statement_cancellation_test.rs::concurrent_statement_does_not_abort_other_statement_tx`（:320）：同一 `Arc<Database>` 句柄上并发语句 A（2000 行 INSERT 经受控锚点）执行中，语句 B 完成后断言 A 事务仍活跃失败（`active transactions are []`）——并发语句事务生命周期面，与前三处同域（同句柄/同库并发写语句 × 写闸门串行化）。
- 根因类归纳（供 Plan 决策，非修复）：写闸门实现于 `src/database.rs:1809–1830`（`acquire_write_gate`——tokio Mutex 预算等待，超预算报 `DatabaseLocked` 族；显式事务有 `tx_write_gate_held` 注册表防重入，**同句柄并发非显式事务语句无豁免路径**）。`src/database.rs:1829` 即错误文案源。前三处携带同一闸门文案为同根因；第 4 处为相邻并发事务生命周期面。修复候选两方向——产品语义（同句柄豁免/重入设计，动 `src/`）或测试面适配（改写 3 个 master 既有文件的并发行为断言，弱化或改写既有协议合同）——均超出本 Cycle 授权（Forbidden：`src/` 零修改；`tests/` 仅 `tests/cli_test.rs`），goal 授权范围内扩大修复视为未批准。
- RED 即适配条款判类（逐项，条款不成立、未触发任何就地适配）：4 处均 (a) 满足；(b) 全部不满足——`write gate held by another writer` / `active transactions are []` 均非 Investigation Facts 2 六类 000 轮演进面（位点字节长度字面量 / 手写头版本 / 盐区期待 / `CheckpointManager::new` None 伴随打开消费 / WAL 身份帧配对 / 头偏移算术）；(c) 全部不满足——适配即放弃 ISS29 合同、窄化等待可达性、cancel-before-decision 流程或并发事务隔离的测试本体行为，属行为含义变更非机制形态更新。
- 任务状态：已完成 = T12-R2、T12-R3（Gate 3 各自 PASS、Gate 4 联合单目标档 PASS）、B03 整批重跑（批级 PASS）、B05/B06/B08–B13/B15/B16 首跑 GREEN、场景表映射与两项沿用复核、结构自检；部分完成 = B04（11/11 目标执行、9 passed + 2 failed）、B07（12/12 目标执行、91 passed + 1 failed）、B14（12/12 目标执行、165 passed + 1 failed）——目标执行覆盖完整但三批未达 0 failed；未完成 = A25 判据①（三批 0 failed）与判据②③的通过态收口。
- 已通过 Gate：Gate 2（Plan Context ready，goal 授权覆盖批准检查点）；Gate 3（T12-R2、T12-R3）；Gate 4（联合单目标档、B03 批级）。BLOCK：Gate 4 Cycle 级（B04/B07/B14）→ Gate 5。
- 修改文件与工作区：`tests/cli_test.rs`（2 行，Targets 内），其余洁净（`git status --short` 当次核实仅此一项）。
- 恢复条件：Plan 对写闸门 × 既有进程内并发协议的 4 处确定性失败给出新执行依据（产品语义决策或测试适配策略——两者均需新执行依据与范围授权）并获批后恢复。恢复时：T12-R2/R3、B03、B05/B06/B08–B13/B15/B16 及场景表 GREEN 结论在代码不变前提下可按届时执行依据沿用或重跑；B04/B07/B14 三批待修复后重跑；三项对账与总数口径按届时结果收口。若 Plan 选择产品语义修复，4 处失败现即转 GREEN 候选、无需触碰任何 master 既有测试文件。

**Experience Candidates**

- None（4 处失败属本 change 写闸门特性与既有测试的适配缺口，非 change 范围外实质缺陷，不构成 Issue 候选；处置归 Plan 新执行依据）。

**Persisted Evidence**

（省略——none：Plan Context 既定不创建 Evidence 目录；批次表、失败清单与全部命令可由本 Response 记录低成本重跑，无 `act-added / BLOCKED` 保存需要。）

## Plan Review

- Review Result: rework-required

**Findings**

独立检查（不以 Act 自检代替；本节证据全部为 HEAD=`cb77b58` 当次只读实测或对该提交 diff 的核对）：

1. **diff 核对一致**：`cb77b58` 与本 Cycle Act Response 逐行一致——`tests/cli_test.rs` 恰 2 行（:3742 断言 56→88 + 消息同步；:623 fixture `2u32`→`3u32.to_le_bytes()`，选用主选字面量方案与记录吻合），另 Cycle 文件本身；工作区洁净。T12-R2/R3 的 RED 沿用、断言零弱化、Forbidden 零触碰均经 diff 独立确认。
2. **四流归因独立抽验**（读现行 `src/database.rs` 闸门原语与获取点全集、四个测试编排流）：
   - flow1 `add_column_waits_out_inflight_narrowing_and_reopen_matches`（:687 经夹具 `park_until_add_column_narrowing_wait`）与 flow2 `concurrent_same_table_ddl_is_refused`（:522）：**归因成立**。两条 auto-commit DDL 经叶 :504-505 语句级持闸至语句结束；停锚夹具令先发 DROP 停于提交窗口（闸门滞留）→ 后发 DDL 在 :504 预算超时 `DatabaseLocked`（默认 5000ms）→ MS40 窄化等待锚（flow1）与 ISS29 在途令牌拒绝面（flow2，位于 ALTER 执行路径深处、晚于闸门获取）不可达。守卫签名先行机制确认。
   - flow3 `s5_cancel_before_decision_rolls_back_and_session_usable`（:568）：**归因成立，机制精化**——失败签名（participant 语句 `DatabaseLocked` 同文案）确认，但根因比阻塞交接的「同一闸门签名」归纳更精确：组取消 unwind 路径（`src/transaction/group.rs:93-128` `PreparePhaseGuard::drop` spawn `unwind_members` :168-173 → `abort_member` :145-165 → `abort_by_id` 直连）不在 002 释放面（commit_dispatch :1139 / rollback :1388 / reclaim_implicit_tx :1260〔仅隐式登记簿〕/注册表随实例析构）之内——成员显式事务经 in-tx 叶 :1571-1572 登记的 guard 泄漏，参与库写闸门滞锁至实例析构；`wait_active_empty` 先行通过（`abort_by_id` 出活跃集）与失败时序吻合。属终结释放纪律缺口，非语句并发冲突。
   - flow4 `concurrent_statement_does_not_abort_other_statement_tx`（:320）：**归因成立**。A（auto-commit 2000 行 INSERT SELECT）持语句级闸门执行中 → B（auto-commit INSERT）叶排队 → A 提交释放后 B 才完成 → `active.contains(a_tx)` 断言失败。`ImplicitTxGuard` 仅放弃时登记（drop-armed，`src/database.rs:405-413`）→ B 的回收不触及执行中 A——失败纯由串行化改变交错，非回收误伤；若 A 超出 B 预算则 B 在 `expect_affected` 失败，同根因。
   - 阻塞交接的失败清单、三轮复核计数、涉及文件零触碰核实（`git diff fd6bb7b..HEAD --stat` 为空面）与本 Review 独立读码一致；RED 即适配条款 (b)(c) 判类正确。
3. **R2/R3 与 GREEN 沿用论证核实**：沿用面结构成立——`cli_test.rs` 行 27、`checkpoint_skip_test.rs` 行 23 均 ∈ B03（行 23–33），不属 B00（lib+bins）/B01（行 1–11）/B02（行 12–22）；B03 首四目标与其余批 GREEN 结论的代码不变前提在 `cb77b58` 成立（工作区洁净）。

**偏差分类**：**Plan 遗漏**（实质，阻塞 A25 判据①）——D8/D6 裁定时未排查写闸门与既有进程内协议的交互面：①语句级持有 × MS40 停锚协议（flow1/2）、②终结释放面漏列组取消 unwind 路径（flow3）、③语句级持有 × MS33/34 并发语句形状（flow4）。flow3 的机制精化属同一遗漏的子类修正（释放缺失，而非「同句柄并发非显式语句无豁免」）。**Act 无偏离**：修复、续跑、判类、停止位置、只读清点续跑（未做修复未触 Forbidden，如实记录）全部在执行依据内。

Minor finding（不阻塞）：阻塞交接「根因类归纳」将 flow3 归入无豁免根因类，机制描述欠精确（实为释放缺失）——本 Review 已修正；不影响其「待 Plan 新执行依据」交接结论的有效性。

**Acceptance Gaps**

- A25 判据①：B04/B07/B14 三批共 4 处确定性失败（守卫语句级互斥 × 既有协议），「每一批各自 0 failed」不可达；判据②③的通过态收口随之未达。证据 = 本 Cycle Act Response 验证 3 批次表（4 failed，各三轮同签名）+ 本 Review 四流机制核验。判据④⑤⑥当轮已成立（场景映射全 GREEN、登记完整、自检四项通过），后继 Cycle 修复 src 后全部当轮重验。

**Evidence**

- 沿用（来源 = 本 Cycle Act Response，`cb77b58` 后代码零变化）：T12-R2/R3 联合 GREEN 162/0/2、B03 整批 297/0/2、B05/B06/B08–B13/B15/B16 首跑 GREEN、场景表映射、两项只读核查、4 处失败三轮同签名 RED。
- 本 Review 当次独立实测：`cb77b58` diff；`src/database.rs` :355/:405-413/:1137-1139/:1255-1260/:1381-1388/:1666/:1814-1878；`src/pipeline.rs` :467-508/:931-966/:1539-1544/:1570-1572/:2971-2973；`src/transaction/group.rs` :89-128/:141-173；四测试编排流全文；`tests/single_writer_guard_test.rs` :82-293/:349-447 守卫危害合同面；`tests/backup_test.rs` S5/S6。

**Follow-up Decision**

四流均为守卫机制面 × 既有协议面的适配缺口，守卫危害合同与协议合同两侧**可兼得**（裁定见 design D15：闸门持有类别精化 Mutex → RwLock 双类 + 组取消 unwind 释放补全），不构成用户级分叉。修复需改动 `src/database.rs`、`src/pipeline.rs`、`src/transaction/group.rs` 并全量重跑收口——超出本 Cycle 执行依据（Forbidden：`src/` 零修改），属「需要新执行依据」的 rework 边界 → 创建后继 Cycle `003-rework.md`（T12-R4/R5）。goal 派发授权覆盖本 Review 与后继 Cycle 的用户批准检查点（调度器授权声明：Review/裁定完成后的等待用户审计视为已获批准），检查标准未降低。

**Iteration Plan Update**

无——Iteration Map（七 Iteration）与 A25 验收边界不变；rework 只完成既有 Acceptance。design.md 增 D15 与 D8/D13/D14 修订注记、proposal R9 与场景缺口声明第 3 条增修订注记，属 change 设计产物更新（D13/D14 增补先例同型），不改动 Iteration Plan。

**Next Cycle**

`iterations/004-final-regression/003-rework.md`（T12-R4 闸门持有类别精化 + T12-R5 组取消 unwind 释放补全 + 全量回归重跑）

**Next Iteration**

None（Iteration 004 未完成，无后继 Iteration 展开）
