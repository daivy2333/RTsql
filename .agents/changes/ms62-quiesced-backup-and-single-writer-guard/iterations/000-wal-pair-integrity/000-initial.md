# Iteration 000 / Cycle 000: WAL/位点配对身份与打开时残缺孤立检测

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T1, T2, T3, T4
- Inherited scope: MS62 全部 requirement（R1–R14）与本 Iteration 边界（proposal › A 节；design D1–D4、D11、D12）；v1 旧格式库行为面逐字节不变（R4）。
- Excluded scope: 备份入口与写闸门（Iteration 001）、单写者守卫（002）、遗留收口（003）、收尾全量（004）；`serve` 运行期备份、在线备份、行锁接线。

**Objective**

v2 新库的 `.db`/`.wal`/`.checkpoint` 三件以 32B 配对锚绑定；读写与只读打开对外来 WAL（孤立）、外来位点、残缺 WAL 尾部点名拒绝且错误含路径；v1 库打开/查询/写入行为面逐字节不变。完成后 001（备份）可在本打开语义上构建。

**Investigation Facts**

- Starting point: worktree 分支 `changes/ms62-quiesced-backup-and-single-writer-guard`，基点 master `fd6bb7b`（MS61 已并入：系统表读源虚拟注册、AUTOINCREMENT catalog 尾段、四类声明拒绝面）。变更前验证结论沿用：master 全量最近一次基线为 MS61 收尾（`cf65bc7` Review 记录 17 批 2800/0/3 沿用链），本 Iteration 改动前的受影响目标在 T1–T4 各自 First Test 中以变更前运行观察。
- 文件格式头（`src/storage/file_header.rs`）：64B 布局 `magic 8B "RTSQLDB\0"` + `format_version u32`（`FORMAT_VERSION = 1`，decode 接受 `1..=FORMAT_VERSION`，>当前 = `NewerFileVersion`）+ `flags u32`（`FLAG_ENCRYPTED` bit0；`KNOWN_FLAGS_MASK` 加密构建 = 1、无加密构建 = 0）+ `page_size u32`（4096）+ `salt 32B`（明文必须全零 → `HeaderError::ReservedNonZero("salt")`；加密 = Argon2 盐）+ `reserved 12B`（明文全零；加密 = KDF 参数 m_kib/t/p）。`FileHeader::current()`（明文）/`current_encrypted(salt,m,t,p)`（加密）+ `encode`/`decode`。头外页偏移 = `HEADER_SIZE + N*page_size`（本 Iteration 不改 HEADER_SIZE）。盐生成先例：`src/storage/file_storage.rs:480` 加密初始化用 `rand::rngs::OsRng.fill_bytes`。`initialize_header` 两个变体：`file_storage.rs:473`（加密，生成盐）与 `:508`（明文签名，写 `FileHeader::current()`）；`validate_header` 两个变体：`:524`（加密，含 `OpenSecret::Derived{key,salt}` 盐比对 `:567`——只在加密分支）与 `:595`（明文）。
- WAL 文件面（`src/wal/writer.rs`）：无文件头；`open_inner`（`:82-110`）以 `create+append+read` 打开/创建 `<db>.wal`，空文件不加任何字节。新格式帧 = `[lsn 8B LE][type 1B][len 4B LE][body][crc32 4B LE]`（`record.rs:265-268`，crc 覆盖 lsn+type+len+body）；`write_record`（`writer.rs:122`）LSN = 写入前 `seek(End(0))` 文件偏移。`rewrite_truncate(lsn)`（`writer.rs:207-240`）：读 `[lsn..end)` 后缀 → 非追加句柄在偏移 0 重写后缀 → `set_len(suffix_len)` → `sync_all`；内嵌 LSN 保留原值（物理偏移变化，语义契约「embedded LSN 不变」）。加密帧：`SEALED_FRAME_MAGIC 0xE1`（`record.rs:805`）、`SEALED_FRAME_OVERHEAD 41`，密封分派先于类型嗅探（`reader.rs:84-87`）。
- WAL 记录类型（`src/wal/record.rs:57-95`）：`WalRecordType` 0x01–0x0C（`GroupPrepare 0x0B`、`GroupDecision 0x0C` 为 MS60 组协议先例——新增类型沿同两点登记：enum + `TryFrom<u8>`）；`serialize_with_lsn` 产出帧。读取侧 `WalReader::read_next_with_lsn`（`reader.rs:67-120+`）：byte0 非合法 type → 必为新格式；歧义偏移先按新格式 CRC 判据解析、失败回退旧格式、两败显式报错；撕裂尾部 → `WalError::IncompleteRecord`（`reader.rs:89-91`）或 CRC/结构失败显式错误。`read_all_with_lsn`（`reader.rs`）逐帧读至 EOF，错误直接传播。
- 恢复与位点过滤（`src/wal/recovery.rs:736-761`）：`read_site_file[_with_cipher]` 读位点 → `redo_from = site.lsn（若 site.lsn ≤ 当前 WAL 文件长度，否则 0）` → 只重放内嵌 lsn ≥ redo_from 的记录。**陈旧位点危害事实**：外来的小 lsn 位点落在已增长的 WAL 上会静默过滤前段记录（R3 依据）。`read_all_with_lsn()?` 错误传播 → 恢复失败 → 读写打开失败（R1 现状已显式失败；错误文案现状为 `WalError` Display，不含 WAL 路径）。
- 位点编解码（`src/wal/checkpoint.rs`）：明文位点 24B = `[lsn 8][timestamp 8][tx_watermark 8]` LE（16B 旧格式无水位，`parse_plain_site :72-85` 按前缀长度容忍）；加密位点 56B = `"RTs1" magic 4B + nonce 12B + 密文 24B + tag 16B`（`SITE_MAGIC :16`、`SEALED_SITE_LEN :18`、`SITE_AAD "rtsql.checkpoint.site.v1" :20`）。`load_site :57`：len < 16 → None；读 min(len, 56) 前缀。`decode_loaded :87`：magic 前缀且 len == 56 → 密封路径；否则明文 min(len,24)。写入点唯一：`write_checkpoint_site :225`（九步内、截断前）。九步与零工作守卫：`CheckpointManager::checkpoint` 捕获 LSN → flush_all → fsync → 写位点 → `rewrite_truncate`，零工作三条件早退（无位点写、无截断）。
- 打开路径（`src/database.rs::assemble :628+`）：FileStorage 构造（含头校验）→ 只读臂 `assert_no_pending_wal`（`:643-651`；`:48` 实现——WAL 不存在 → Ok；全部 Checkpoint 记录 → Ok；否则 `WalPendingRecovery` 点名 WAL 路径）→ 表/视图装载 → 读写臂 `WalWriter::open`（`:689-711`）→ 恢复。**配对校验插入点**：只读臂在 `assert_no_pending_wal` 之前、读写臂在 `WalWriter::open` 之前；两臂共享同一校验 helper（输入：头盐/v1 判定、WAL 首帧锚、位点锚；`:memory:` 无文件天然跳过；加密库校验需持 `wal_cipher`——`assemble` 在移动前已持有 `:636-642`）。
- F10 事实（本 Iteration 不改，001–003 背景）：`register_table`（`pipeline.rs:4552`）的 `write_target_refs`（`:4569`）与系统名虚拟注册（`:4628`）。
- 既有测试锚点（变更前 GREEN 沿用 + 本 Iteration 批内重跑）：`tests/legacy_compat_test.rs`（v1 面）、`tests/checkpoint_test.rs`/`tests/checkpoint_command_test.rs`（位点/WAL 字节面——空 WAL 初态字节随身份帧变化，断言更新属计划内，见 D12）、`tests/database_file_lock_test.rs`、`tests/busy_timeout_test.rs`、`tests/recovery_wal_convergence_test.rs`、`tests/ddl_crash_recovery_test.rs`、加密位点面（crypto feature 测试）、`src/wal/` 文件内单测（含 `buffer.rs:604` quiesce 组）、`src/storage/file_header.rs` 文件内单测（盐零规则断言随 v2 规则版本化更新）。测试执行纪律：`--test-threads=1`，分批串行（M19）。

**Task Definitions**

### T1: v2 格式头与配对锚（明文库随机盐）

- Requirement/Scenario: R2/R3 前置锚；R4 兼容面不变；S15/S17。
- Depends on: None
- Targets: `src/storage/file_header.rs::FileHeader`（`FORMAT_VERSION`、`current*`、`decode`）、`src/storage/file_storage.rs::initialize_header` 两变体、`validate_header` 两变体。
- Current behavior: 新库一律 version 1；明文库盐恒 32B 零且 decode 强制全零（`ReservedNonZero`），加密库盐随机。
- Required behavior: `FORMAT_VERSION = 2`；v2 新库（明文与加密）盐均写 32B `OsRng` 随机值（加密库沿用现有盐生成，明文库改为随机——盐兼任配对锚，不进入任何 KDF 路径）；`decode` 版本化：v1 头维持「明文盐必须全零」既有拒绝面，v2 头取消该约束（v2 加密判定仍以 `FLAG_ENCRYPTED` 为准）；`current*` 写 version 2。v1 头文件（version 1）按既有全部规则打开。锚读取通道：`FileStorage` 打开后可取头盐与 v1/v2 判定（现有 `validate_header` 已持头，暴露给 assemble 所需最小访问面即可）。
- Preserve: 头外页偏移公式与 `HEADER_SIZE = 64` 不变；`OpenSecret::Derived` 盐比对只在加密分支（`:567`）不变；`NewerFileVersion` 对 version > 2 的既有拒绝不变；加密库全部现有行为（sealed WAL/site、KDF）不变。
- Forbidden: 不改页格式/目录格式/catalog 布局；不给 v1 库补写锚；不改 `KNOWN_FLAGS_MASK` 语义。
- First test: `src/storage/file_header.rs` 文件内单测新增（RED）：`v2_plaintext_header_carries_random_salt`（current 编码头 version==2 且盐非零）、`v1_plaintext_header_still_requires_zero_salt`（既有规则对 v1 保持）。命令 `cargo test --lib file_header -- --test-threads=1`。
- GREEN condition: 上两测 + 既有 file_header 单测（盐零断言按版本化更新后）全 GREEN。
- Verification: `cargo test --lib -- --test-threads=1` 受影响模块批 + `cargo test --test legacy_compat_test --test database_file_lock_test -- --test-threads=1`；v1 旧库打开行为与变更前一致。
- Stop when: v2 头布局改动需要触碰 `HEADER_SIZE` 或页偏移推导（说明 D1 前提失效，返回 Plan）；明文随机盐被任何加密派生路径消费（返回 Plan）。

### T2: WAL 身份帧与孤立 WAL 打开点名

- Requirement/Scenario: R2；S14/S15/S12。
- Depends on: T1（锚与 v1/v2 判定）。
- Targets: `src/wal/record.rs::WalRecordType`（新增 `DbIdentity = 0x0D` + `TryFrom`）与 `WalRecord::DbIdentity { pair_id: [u8; 32] }` 变体 + 序列化两函数；`src/wal/writer.rs::open_inner`（空 WAL 追加身份帧；v1 锚 None 不写）、`rewrite_truncate`（头部前置身份帧）；`src/wal/reader.rs`（身份帧按普通帧解析返回，记录本体不含数据语义）；`src/database.rs::assemble`（配对校验 helper + 两臂插入点）。
- Current behavior: WAL 无头无身份；外来 `.wal`（同基名不同谱系）在打开时被静默重放（runbook S14 危害面）。
- Required behavior: v2 库读 写打开时 WAL 为空 → 追加身份帧（锚 = 头盐）；`rewrite_truncate` 产出的 WAL 首字节为身份帧 + 后缀原样（后缀帧内嵌 LSN 不变）；打开校验：v2 库 + WAL 非空且首帧非身份帧或锚 ≠ 头盐 → 点名拒绝（错误含 `<db>.wal` 与 `<db>.db` 两路径与「外来/孤立 WAL」语义）；v1 库跳过全部校验（不写帧、不校验）。身份帧不得被恢复重放为数据记录、不得计入 `wal_had_tx_records`/`pending_wal_at_open`（零工作判定不变）、不得影响 `assert_no_pending_wal` 的 Checkpoint-全等判定（该判定把 DbIdentity 与 Checkpoint 同视为非事务记录）。加密库身份帧密封（0xE1 分派），校验 helper 以 assemble 持有的 `wal_cipher` 解析首帧。实现机制二选一（等价控制流，Act 择一记录）：reader 返回身份记录 + 恢复/assert 加 no-op 臂，校验 helper 经 `WalReader` 读首记录；或 reader 跳过身份帧 + 校验 helper 直读首帧。默认取前者。
- Preserve: 帧格式 `[lsn][type][len][body][crc]` 与 LSN=偏移语义不变；`rewrite_truncate` 后缀字节原样保留契约不变；组协议 0x0B/0x0C 记录与恢复决议判定不变；只读打开零写入不变（校验只读文件，不写身份帧）。
- Forbidden: 不引入 WAL 文件固定头/基址偏移；不改 `rewrite_truncate` 后缀搬移算法；不给 v1 WAL 写帧。
- First test: `tests/wal_pair_integrity_test.rs` 新文件（RED）：`foreign_wal_rejected_at_open`（库 A close 后拷走 `.db`，库 B close 后将其 `.db` 与库 A 的 `.wal` 拼同目录 → `Database::open` Err 且消息含两路径）；`fresh_wal_identity_frame_written_on_open`（新库 open 后 WAL 首帧锚 == 头盐）；`same_pair_wal_opens_clean`（正常 close/reopen GREEN）。命令 `cargo test --test wal_pair_integrity_test -- --test-threads=1`。
- GREEN condition: 上三测 + 既有 WAL 恢复/checkpoint/组协议相关目标 GREEN。
- Verification: `cargo test --test wal_pair_integrity_test --test checkpoint_test --test checkpoint_command_test --test recovery_wal_convergence_test --test ddl_crash_recovery_test -- --test-threads=1` + lib 批；S14/S15 CLI 真实入口复核（`rtsql` 子进程 open 面错误渲染一次）。
- Stop when: 身份帧需要改变帧格式或 LSN 语义（返回 Plan）；v2 首帧校验与密封帧解密在 assemble 时序上不可达（返回 Plan）。

### T3: 位点配对锚与陈旧位点打开点名

- Requirement/Scenario: R3；S16。
- Depends on: T1。
- Targets: `src/wal/checkpoint.rs::write_checkpoint_site`（v2 明文 56B = `[盐 32][lsn 8][ts 8][watermark 8]`；v2 加密 sealed body 扩展为 56B 明文 → 总 88B，`SITE_AAD` 升级 `rtsql.checkpoint.site.v2`）、`load_site`/`decode_loaded`/`parse_plain_site`（长度前缀分派：56B 含盐 v2、24B/16B v1 既有容忍面）、`src/database.rs::assemble` 校验 helper（位点锚 ≠ 头盐 → 点名拒绝；v1 位点对 v2 库 = 外来拒绝）。
- Current behavior: 位点无锚；外来位点 lsn ≤ 当前 WAL 长度时恢复按位点过滤静默丢段（`recovery.rs:748`）。
- Required behavior: v2 库位点写入携带锚；打开时位点存在且（含锚 ≠ 头盐 或 v1 位点配 v2 库）→ 点名拒绝（错误含位点与 `.db` 路径）；v1 库位点 16/24B 既有解析与行为逐字节不变（不校验）。九步序与位点先写后截断契约不变。
- Preserve: 位点写入点唯一、fsync 时机不变；加密位点密封与错钥 `AuthFailed` 面不变；16/24B v1 位点读取容忍不变。
- Forbidden: 不改九步顺序；不给 v1 位点补锚。
- First test: `tests/wal_pair_integrity_test.rs`（RED）：`foreign_checkpoint_site_rejected_at_open`（库 A 的位点 + 库 B 的 `.db` 同目录 → open Err 且消息含位点路径）；`v2_site_roundtrip_preserves_filter_semantics`（本库 checkpoint 后 reopen 恢复零重放/重放正确，GREEN 语义）。命令 `cargo test --test wal_pair_integrity_test -- --test-threads=1`。
- GREEN condition: 上两测 + 加密位点面与 `checkpoint_test`/`checkpoint_command_test` GREEN。
- Verification: 与 T2 同批；加密库位点（`--key` 开库 + checkpoint + reopen）经 lib 测试覆盖，CLI 面由 001 验证段复用。
- Stop when: 位点扩展需要破坏 16/24B v1 读取容忍或密封 AAD 兼容判定（返回 Plan）。

### T4: 残缺 WAL 刻画与路径点名

- Requirement/Scenario: R1；S13。
- Depends on: None（与 T2/T3 同文件交付，批次共享）。
- Targets: 恢复错误映射点（`src/wal/recovery.rs` 恢复入口或 `src/database.rs` 的 `WalError → StorageError` 映射处——Act 以最小改动定位单点）；`tests/wal_pair_integrity_test.rs` 刻画测试。
- Current behavior: 撕裂尾部（半帧/不完整记录）经 `IncompleteRecord`/CRC 失败使 `read_all_with_lsn` 出错 → 恢复失败 → 读写打开显式失败；错误文案为 `WalError` Display，不含 WAL 路径。
- Required behavior: 打开失败消息点名 WAL 路径（含路径与「残缺」语义即可，不要求字节偏移）；刻画测试锁定「残缺尾部 → open Err 且消息含 `<db>.wal`」。若刻画发现任何静默忽略残缺尾部的形态（与代码调查结论矛盾），按同校验 helper 机制补检测并返回 Plan 记录调查修正。
- Preserve: 正常 EOF（0 字节读）不报错；`assert_no_pending_wal` 的 `AuthFailed` 定向指因（错钥 vs 篡改）不变。
- Forbidden: 不新增残缺修复/截断工具语义（检测点名，不自动救治）。
- First test: `tests/wal_pair_integrity_test.rs::torn_wal_tail_names_wal_at_open`（RED：合法库写入尾部后截断 `.wal` 末 N 字节 → open Err 且消息含 WAL 路径）。命令 `cargo test --test wal_pair_integrity_test -- --test-threads=1`。
- GREEN condition: 刻画测试 GREEN + 恢复面既有目标 GREEN。
- Verification: 与 T2/T3 同批；错误消息面由测试断言直接锁定。
- Stop when: 刻画发现残缺尾部被静默忽略的形态（返回 Plan 补检测，不静默放过）。

**Invariants**

- v1 库（version 1 头）打开、查询、写入、checkpoint、恢复行为与基点逐字节一致；legacy 既有测试不得需要修改（若发现必须修改的断言，返回 Plan）。
- v2 库正常生命周期（open → 写 → checkpoint → close → reopen）的 SQL 结果、错误文本、SQLSTATE 与基点一致；变化的只有伴生文件字节面（身份帧、位点锚、v2 头盐）与新增拒绝面。
- 打开新增拒绝面只针对「配对不一致/残缺」；同谱系伴生永不误拒（S15 为主线锁定）。
- 恢复决议判定（组协议）、密密封、零工作守卫、自动 checkpoint 水位全部不变。
- 诊断只观察：新增校验不产生诊断事件语义变化。

**Acceptance**

- A1（R1/S13）：撕裂尾部 `.wal` 的读写打开显式失败且消息含 WAL 路径——T4 First Test GREEN。
- A2（R2/S14/S12）：外来谱系 `.wal` 拼入 v2 库 → 打开点名拒绝（含两路径）；新建空 `.db` + 陈旧 `.wal` 同面拒绝——T2 First Test 变体 GREEN + CLI 真实入口复核。
- A3（R3/S16）：外来位点 → 打开点名拒绝（含位点路径）；本库位点 roundtrip 过滤语义不变——T3 First Test GREEN。
- A4（R4/S17）：v1 库全部既有 legacy/兼容目标 GREEN 且零断言修改。
- A5（S15）：v2 正常生命周期 reopen 行为与基点一致（checkpoint/恢复/组协议受影响批 GREEN）。
- 映射：R1→T4；R2→T1+T2；R3→T3；R4→T1（legacy 批）；场景 S12–S17 → 各 Task Verification 列。

**Verification**

- 受影响回归集（本 Iteration 完成判据）：`cargo test --lib -- --test-threads=1`（file_header/wal/checkpoint/storage/database 单测）+ `cargo test --test wal_pair_integrity_test --test legacy_compat_test --test checkpoint_test --test checkpoint_command_test --test recovery_wal_convergence_test --test ddl_crash_recovery_test --test database_file_lock_test -- --test-threads=1`；S14 的 CLI 面用已构建 `rtsql` 二进制跑一次真实 open 拒绝（退出码与 stderr 点名）。全部分批串行，计数用单步管道读取（`2>&1 | grep -E "^test result: "`）。
- 行为类场景优先真实入口：S14 的最终判定经 `rtsql` 真实子进程；lib 测试覆盖组合与负面。

**Gate 2 Readiness**

PASS——Step 5 审查 11 项逐项通过：无 TBD/TODO；无需求裁剪（RTM 无 Missing/Simplified）；tasks/design/Cycle 一致（D1–D4 ↔ T1–T4）；Current-State Evidence 全部来自当次代码读取（文件行号为基点 HEAD 实测）；每 Task 含完整执行依据与停止条件；调用者/影响面/测试入口已定位（错误映射单点定位留给 Act 属非实质局部路径选择）；无关范围零触碰；Iteration Map 覆盖全部任务且收尾分级明确（004 全量档）；新 Act 只读公共规则 + 本 Cycle 即可建立第一个先行测试；非实质未知项仅「身份帧读取机制二选一」（等价控制流，已给默认）与「残缺错误映射单点」（可直接定位）；验证直接观察目标行为，无身份证明机制/判定层。goal 派发授权覆盖 Gate 1（需求/BDD/场景/范围获批）与本 Gate 的用户批准检查点，检查标准未降低。

**Risks and Notes**

- `checkpoint_test`/`checkpoint_command_test` 及位点/WAL 字节面断言可能锁定了空 WAL 初态字节（截断后 0 字节 → 现在为身份帧）——断言更新属计划内（D12 已声明），逐处记录于 Act Response；若发现断言锁的是语义而非字节面则零修改。
- 加密构建（`--all-features`/默认 features 含 crypto）与非加密构建两条编译面都要过（`KNOWN_FLAGS_MASK` 双值、sealed 帧/site 的 cfg 分支）。
- `rand::rngs::OsRng` 在 no-crypto 构建可用（`file_storage.rs:480` 加密路径已在用，crate 依赖已在）。
- 非实质未知项：残缺错误的单点映射位置（recovery 入口 vs database 映射处）——可直接定位，留给 Act。

## Act Response

- Status: reported

### 实际改动

**T1（v2 格式头与配对锚）**
- `src/storage/file_header.rs`：`FORMAT_VERSION` 1→2；`current()` 明文库盐改为 32B `OsRng` 随机值（盐兼任配对锚，不进任何 KDF 路径）；`decode` 盐规则版本门槛——v1 维持「明文盐必须全零」，v2 取消该约束并把盐解码进头；reserved 全零规则两版本不变。新增单测 `v2_plaintext_header_carries_random_salt`/`v1_plaintext_header_still_requires_zero_salt`/`v2_plaintext_header_decodes_arbitrary_salt`；`encode_layout_matches_d1` 断言按版本化更新（计划内）。
- `src/storage/file_storage.rs`：`header_salt`/`header_version` 字段在打开/初始化时定格；两个 `initialize_header` 与两个 `validate_header` 变体返回值扩展（盐+版本）；三处构造点（crypto open_with_secret、no-crypto 读写、no-crypto 只读）接线；新增 `pair_anchor() -> Option<[u8;32]>`（v1 → None）——assemble 与 WalWriter 共用的唯一锚读取通道。单测 `open_none_equivalent_to_open_for_plaintext` 等价性见证改为盐区外逐字节相等（见偏差 4）。

**T2（WAL 身份帧与孤立 WAL 打开点名）**
- `src/wal/record.rs`：`WalRecordType::DbIdentity = 0x0D` + `WalRecord::DbIdentity { pair_id: [u8;32] }` + 序列化/反序列化/`record_type`/`tx_id`（0，Checkpoint 先例）/Display；新增字节级 roundtrip 单测 `db_identity_frame_bytes_roundtrip`；`test_group_record_type_slots` 版本门槛断言 0x0D→0x0E（机械后果）。
- `src/wal/writer.rs`：`pair_id` 字段；`open_inner` 空 WAL 追加身份帧（偏移 0、LSN=0、不单独 fsync——丢失则下次打开重写，半帧由残缺点名拒绝）；`rewrite_truncate` 头部前置身份帧（后缀字节原样、`set_len(identity+suffix)`、返回值仍为 suffix_len）；`identity_frame_bytes` 构建器（crypto 构建经同一 0xE1 信封密封，AAD 绑定偏移 0）；`open_with_io_failpoint`/`open_with_io_failpoint_and_cipher` 签名加 pair 参数（`open`/`open_with_cipher` 传 None）。
- `src/database.rs`：`validate_wal_pair` 校验 helper（WAL 面）；`assemble` 两臂在既有校验前调用；`assert_no_pending_wal` 与恢复 `wal_had_tx_records` 把 `DbIdentity` 与 `Checkpoint` 同视为非事务记录（零工作判定不变）。
- `src/wal/buffer.rs`：三处测试调用点补 `None`（机械，零断言变化）。

**T3（位点配对锚与陈旧位点打开点名）**
- `src/wal/checkpoint.rs`：`AnchoredSite { site, pair_anchor }`；常量 `SEALED_SITE_LEN_V2 = 88`、`PLAIN_SITE_LEN_V2 = 56`、`SITE_AAD_V2`；`decode_loaded` 长度前缀分派（RTs1+56=v1 密封 AAD v1、RTs1+88=v2 密封 AAD v2、RTs1+其他=None、无魔数+56=v2 明文含盐、其余 v1 16/24B 容忍）；`unseal_site(v2, body)`；`read_site_file_anchored(_with_cipher)` + 兼容 wrapper；`CheckpointManager.pair_anchor`（new/new_with_cipher 加参）；`write_checkpoint_site` v2 明文 56B `[盐32][lsn][ts][wm]` / 密封 88B（AAD v2），v1 字节面不变。九步序与位点先写后截断契约未动。
- `src/wal/mod.rs`：`pub(crate)` 重导出两个带锚读取（cfg 门控，见自检）；对外导出面不变。
- `src/database.rs`：helper 位点面（锚 ≠ 头盐或 v1 位点配 v2 库 → 点名位点路径 + `.db` 路径拒绝）；CheckpointManager 两处调用点传锚。
- 外部测试调用点补 `None`（机械）：`tests/checkpoint_test.rs` ×2、`tests/checkpoint_skip_test.rs`、`tests/recovery_test.rs`。

**T4（残缺 WAL 刻画与路径点名）**
- `src/wal/recovery.rs`：`annotate_wal_read_error`（pub(crate)；AuthFailed 原样，其余包装为 `WAL '<path>' incomplete or corrupt: <原错误>`）；`full_recover_inner` 加 `annotate_wal_errors` flag（应用于 `read_all_with_lsn` 消费点）；`full_recover_with_cipher` 改名 `full_recover_for_open` 并加 flag（pub(crate)，唯一调用者 database.rs）；公开 `full_recover` 传 false（外部测试 checkpoint_redo_reduction/recovery_test 的基点行为不变）。
- `src/database.rs`：恢复调用传 `pair_anchor.is_some()`（v1 打开错误文案与基点逐字节一致）。

新增 `tests/wal_pair_integrity_test.rs`（7 测，全部先行建立并观察 RED）。

### 与计划的偏差

1. **身份帧机制二选一**：取 Plan 默认——reader 正常返回 `DbIdentity` 记录，恢复/assert 加 no-op 臂（`matches!` 扩展），校验 helper 经 `WalReader` 读首帧。tasks.md T2 行「reader 跳过」为 Map 摘要短语，以本 Cycle 执行依据默认为准。
2. **T4 映射单点落位**（Plan 声明的非实质未知项）：`annotate_wal_read_error` 定义于 `recovery.rs`，消费点两处——恢复段 `read_all_with_lsn`（v2 flag 门控）与 `validate_wal_pair` 首帧读取（v2 语境天然限定）；公开 `full_recover` 不注释。副作用：包装后 Display 前缀为 `WAL IO error: WAL '<path>' incomplete or corrupt: <原文>`（含路径与残缺语义，满足 A1）。
3. **首帧 `AuthFailed` 放行**：helper 对首帧 AuthFailed 返回 Ok 交给后续臂——只读臂 `sealed_wal_auth_failure` 的错钥/篡改定向判别与读写臂既有「authentication failed」文案保持（T4 Preserve）。位点 AuthFailed（密封位点 + 错钥）原样传播（下游无位点判别面）。
4. **计划内字节面/前提断言更新**（D12 声明类，逐处记录）：
   - `src/storage/file_storage.rs::open_none_equivalent_to_open_for_plaintext`：两库字节等同 → 盐区（20..52）外逐字节相等 + 两库盐互异（每库随机锚按设计不同）。
   - `tests/file_header_test.rs`：新库盐断言版本化（盐非零、reserved 恒零）；`test_newer_version_rejected` 探针 version=2 → `FORMAT_VERSION + 1`（v2 已为当前版本）。
   - `tests/encryption_test.rs`：三处密封位点 56B 断言 → 88B（v2 密封）；`legacy_plaintext_site_filters_wal_and_carries_watermark` 重写为 `legacy_site_on_v2_db_rejected_as_foreign`——原前提「v2 库 + v1 位点 = 过滤 WAL 前缀 + 24B 水位推进」被 A3 的「v1 位点配 v2 库 = 外来拒绝」取代（陈旧位点静默丢段即 R3 危害面本尊）；`append_legacy_site_row` 夹具链与 `LEGACY_SITE_ROW` 常量删除（孤儿清理）。16/24B 解析容忍保留在解码层（checkpoint 单测 `test_legacy_16b_site_reads_without_watermark` 锁定）。
   - `tests/checkpoint_redo_reduction_test.rs::missing_table_during_redo_fails_explicitly` 夹具先 `Database::open/close` 建立配对库再手写 ghost 事务——未配对 WAL 现按 A2/S12 在打开期先被拒绝，redo 缺表显式失败面需要已配对 WAL。
   - Risks 预判的 `checkpoint_test`/`checkpoint_command_test` 空初态字节断言更新**未发生**：其夹具经 pair=None 构造器保持 v1 字节面，零断言修改。
5. **签名 threading**（必要后果，机械）：`WalWriter::open_with_io_failpoint(_and_cipher)` 与 `CheckpointManager::new/new_with_cipher` 加 pair 参数；涉及 buffer.rs 三处、checkpoint.rs 两处内部夹具、tests 四文件五处调用点，全部补 `None`，零行为变化。

### 自检发现（Gate 3）与已修复

- no-crypto 构建两处 dead-code 警告（`read_site_file_anchored` 重导出在 crypto 构建未被消费、`read_site_file` 在 crypto 构建不可达）→ cfg 门控修复；两编译面构建零警告。T1 完成点 `pair_anchor` 曾暂无消费者（中间态警告），T2 接线后消除。
- 完整 diff 自查：无计划外修改、无调试残留、无身份证明机制/判定层（配对校验属 I101 产品 requirement 的完整性校验，按 Task Definition 定位）。
- 遗留 Minor：无。

### 验证命令与实际结果（最终态，全部 `--test-threads=1` 串行）

- `cargo test --lib`：**564 passed / 0 failed / 1 ignored**。首跑 563/1（`open_none_equivalent` 盐区断言，按偏差 4 更新后复跑为完成判据运行；两次运行间仅该断言与两处 cfg 门控变化）。
- 受影响集成批（Iteration 完成判据 + busy_timeout 锚）：wal_pair_integrity 7/7、legacy_compat **16/16（零断言修改，A4）**、checkpoint 2/2、checkpoint_command 6/6、recovery_wal_convergence 5/5、ddl_crash_recovery 6/6、database_file_lock 8/8、busy_timeout 18/18——全 GREEN。
- 定向审计批（WAL/恢复簇 15 目标，含 group 协议、auto-checkpoint、large WAL、readonly/session）：全 GREEN（唯一失败 `checkpoint_redo_reduction::missing_table` 已按偏差 4 修复，复跑 9/9；失败原因=新 A2 拒绝面先于 redo 到达，非缺陷）。
- 加密/头面补查：encryption_test 15/15、file_header_test 14/14、wal_record_test、crypto_off_build_test GREEN。
- no-crypto 编译面：`cargo check --no-default-features` 零警告；`--no-default-features` 下 wal_pair_integrity 6/6（crypto 用例 cfg 跳过）、checkpoint_test 2/2、lib file_header 13/13、lib checkpoint 7/7。
- CLI 真实入口（`target/debug/rtsql` 子进程，退出码与错误消息实测）：外来 `.wal` 拼入 `.db` 读写打开 **exit=1**，消息含两路径与 `foreign or orphan`（A2/S14）；撕裂尾部（截末 10B）读写打开 **exit=1**，消息含 `.wal` 路径与 `incomplete or corrupt`（A1/S13）；`--readonly` 外来 WAL 同面拒绝 **exit=1**。

### Acceptance 对照

- A1 ✓（T4 刻画测试 GREEN + CLI 实测）；A2 ✓（`foreign_wal_rejected_at_open` 即「新建空 .db + 陈旧 .wal」同形态 + CLI 读写/只读实测）；A3 ✓（外来位点拒绝 + 本库位点 roundtrip 过滤语义 + 加密拒绝变体）；A4 ✓（legacy 16/16 零修改 + v1 头规则单测）；A5 ✓（同谱系 reopen 零误拒 + checkpoint/恢复/组协议批 GREEN）。

### Experience Candidates

None（无 change 范围外实质缺陷；无可重复高风险操作路径满足 Runbook 白名单）。

### 未解决问题

None。

## Plan Review

- Review Result: accepted

**Findings**

独立检查（公共规则›验证）：`git show fc16099` 全 17 文件 diff 逐文件阅读，与 Act Response 六节声明逐项核对，全部一致。验证结论沿用 Act Response 验证节（来源注明：产生后工作区 clean、HEAD 未变化，覆盖范围未失效）——lib 564/0/1、受影响集成批 8 目标 68/0、定向审计簇 15 目标 GREEN、加密面 15/15 与 14/14、no-crypto 编译零警告与 6/6+13/13+7/7、CLI 真实入口 exit=1 点名三面实测。不重复运行已通过验证。

按派发重点逐面核对结论：

1. v2 盐锚与配对判定（①）：盐生成源 = `rand::rngs::OsRng`（`FileHeader::current()`，沿 file_storage 加密路径既有先例）；配对比较为开库期一次性 `[u8;32]` 相等（锚本就明文存于头盐区，非机密比较，无时序面）。加密库同一 32B 盐区兼任 Argon2 KDF 盐与配对锚——design D1 明示（「加密库本就随机」），`OpenSecret::Derived` 盐比对仍在加密分支（`:567` 区域）不受影响；明文 v2 盐不进任何 KDF 路径（明文无 KDF，代码证实）。v1 边界闭合：`decode` 按 `version < 2` 维持全零拒绝 + `v1_plaintext_header_still_requires_zero_salt` 单测 + `pair_anchor()` v1→None（不写帧不校验）——三处一致闭合。
2. WAL 身份帧（②）：恰为「记录 + no-op 臂」，无额外行为——`reader.rs` 零改动（机制选择 1 的直接后果）；`assert_no_pending_wal` 与恢复 `wal_had_tx_records` 把 `DbIdentity` 并入非事务记录 matches!；恢复分类循环既有 `_ => {}` 兜底使其天然 no-op，数据重放仅收集 Insert/Update/Delete；`tx_id()=0`（Checkpoint 先例）；字节级 roundtrip 单测以手工拼帧独立见证布局。空 WAL 追加不 fsync（丢失下次重写）、`rewrite_truncate` 头部前置 + `set_len(identity+suffix)` 后缀原样——LSN=偏移语义不变。
3. 位点带锚（③）：明文 56B = `[盐32][lsn][ts][wm]`、密封 88B（AAD `rtsql.checkpoint.site.v2`），与派发询问的数值一致；`decode_loaded` 长度前缀分派保留 16/24B v1 容忍（checkpoint 单测 `test_legacy_16b_site_reads_without_watermark` + 24B 往返锁定）；恢复 `redo_from` 过滤消费面未动（recovery.rs 仅加 annotate flag），v2 过滤/重放语义由 `v2_site_roundtrip_preserves_filter_semantics` 锁定。SNAPSHOT「16/24 字节旧位点仍可读」现状与本 change 共存：容忍在解码层保留，新增的只是「v1 位点配 v2 库 = 外来拒绝」打开面——两者作用于不同库代，无冲突。
4. 撕裂点名（④）：`annotate_wal_read_error` 单点在 recovery.rs，AuthFailed 原样（错钥/篡改定向指因不叠加路径语境）；公开 `full_recover` 传 `false`——v1 打开错误文案与基点逐字节一致；读写打开传 `pair_anchor.is_some()` 门控；`validate_wal_pair` 首帧 AuthFailed 放行交给下游既有判别面（只读臂 `sealed_wal_auth_failure` 定向、读写臂既有 auth 文案），位点 AuthFailed 原样传播。
5. redo_reduction 夹具配对化（⑤）：夹具先 `Database::open/close` 建立配对库再手写 ghost 帧——未配对 WAL 现按 A2 在打开期先被拒绝，夹具前提调整是必要后果；断言本体（redo 缺表显式失败）零修改，未弱化。计划内（D12 声明类）。
6. encryption_test 重写与孤儿清理（⑥）：`legacy_plaintext_site_filters_wal_and_carries_watermark` 原前提（16/24B 位点在**当时 v1** 加密库上过滤 + 24B 推进水位）在 v2 升级后经公共 API 不可构造（`open_with_key` 现建 v2 库），且「v1 位点配 v2 库」被 A3 显式取代为拒绝面——重写为 `legacy_site_on_v2_db_rejected_as_foreign` 分类正确；16B 容忍/24B 往返保留在解码层单测；`append_legacy_site_row`/`LEGACY_SITE_ROW` 为被重写测试的专属夹具链，删除属孤儿清理（`KEPT_ROW` 仍被 sealed-replay 族测试消费，保留正确）。
7. 首跑 563/1 → 更新 → 复跑 564/0（⑦）：失败测为 `open_none_equivalent_to_open_for_plaintext`（随机盐使字节全等见证不再成立），更新属 D12 声明的盐区字节面类；更新后断言未放水（盐区外逐字节相等 + 两库盐互异 + 长度相等），复跑为更新后断言的完成判据运行，非「重试直至通过」——两次运行间仅该断言与两处 cfg 门控变化（Act 已声明）。合规。

偏差分类（Plan Review 五类）：Act 声明的 5 项偏差逐项归类——①机制二选一取默认 = 计划内授权（等价控制流）；②T4 单点落位 = Plan 预留的非实质未知项（落位合理）；③首帧 AuthFailed 放行 = T4 Preserve 的必要实现；④四处断言更新 = D12 计划声明类；⑤签名 threading = 机械必要后果。**无 Act 偏离、无阻塞 finding**。

非阻塞 Minor finding 两项：

- M1（表面注释漂移）：`src/wal/checkpoint.rs::sealed_site_roundtrip_and_torn_magic_is_none` doc 注释「56 字节全 0 仍按明文读前 24 字节」在本 change 后过时——无魔数 56B 现按 v2 含锚位点解析（位点取 `[32..56]`）。断言两态同值（全零）仍 GREEN。属 Plan Review 终审的表面质量范畴，不要求修复。
- M2（覆盖观察，Plan 遗漏类）：v2 含锚位点携带非零水位 → reopen 推进事务号分配器，现无专测锁定（被重写测试原在 v1 库上锁定该面）。代码层往返布局经本次 Review 独立核对一致（写入前置锚、解析取同位）；24B 往返 + 16B 容忍在 checkpoint 单测；`isolation_level_test` S3（站点水位 reopen 语义的既有在档锁定）不在本 Iteration 计划验证批内。不影响 A1–A5 判定；后续 Iteration 受影响批触及位点水位路径时顺带覆盖即可，不创建修复。

ISS58 注记核对（派发确认项）：tasks.md 注记为条件式（「若定性为缺陷并登记」），与 explorer 定性结论（无 PK 表为在档预期语义、非缺陷、不登记）一致——增补路径关闭；本次 Review 同步把 tasks.md 该行「正由并行 explorer 定性」的过时进行时更新为已定性结论，Map 不变。

**Acceptance Gaps**

（无——A1–A5 全部满足：A1 刻画测试 GREEN + CLI 实测；A2 拒绝面读写/只读实测；A3 拒绝 + roundtrip + 加密变体；A4 legacy 16/16 零断言修改；A5 同谱系零误拒 + checkpoint/恢复/组协议批 GREEN。）

**Evidence**

- 独立检查：`git show fc16099`（17 文件，+1063/−247）逐文件阅读；关键符号现读：`file_header.rs::decode`（version<2 盐门槛）、`file_storage.rs::pair_anchor`、`record.rs::DbIdentity`/`deserialize_with_lsn`、`writer.rs::open_inner`/`rewrite_truncate`/`identity_frame_bytes`、`checkpoint.rs::decode_loaded`/`write_checkpoint_site`、`recovery.rs::annotate_wal_read_error`/`full_recover_for_open`/`wal_had_tx_records`、`database.rs::validate_wal_pair`/assemble 插入点、重放分类 `_ => {}` 臂（recovery.rs）。
- 沿用结论（来源 = Act Response 验证节，工作区 clean 未变化）：全部验证数字见 Findings 首段。
- 测试文件核对：`tests/wal_pair_integrity_test.rs` 7 测逐个阅读（no-crypto 6 + crypto cfg 1）；四处断言更新文件（file_header/encryption/checkpoint_redo_reduction/file_storage 等价见证）逐 hunk 阅读。

**Follow-up Decision**

accepted：既有 Acceptance 全部满足且证据齐备；两处 Minor finding（M1 注释漂移、M2 覆盖观察）不阻塞、不要求当前 Cycle 修复；无 change 范围外实质缺陷（Issue 候选 None）。Iteration 000 完成，按 Map 展开下一 Iteration 001（停写备份与备份验证，本次交付中展开并通过 Gate 2）。

**Iteration Plan Update**

（省略——非 replan。）

**Next Cycle**

None

**Next Iteration**

`iterations/001-quiesced-backup/000-initial.md`
