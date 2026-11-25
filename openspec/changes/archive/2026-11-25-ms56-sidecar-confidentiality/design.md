## Context

见 `proposal.md` 的 Why。这里只记决定所依赖的当前代码。

主文件加密已经在 `FileStorage` 里完成。`validate_header` 在 crypto feature 下用头里的盐和 Argon2id 参数调用 `derive_key`，得到 `Option<Arc<PageCipher>>`。错误口令不会在这一步被发现：GCM 认证发生在 `read_page_blocking`，失败映射为 `StorageError::InvalidKey`，消息含 `decryption failed`。缺钥和明文库带钥在头校验时就返回 `InvalidKey`。锁在头校验之前。

`PageCipher` 只提供固定 4096 字节页的 `encrypt_page` / `decrypt_page`，AAD 是 `page_id` 的小端 u64，nonce 来自 `OsRng`。`crypto` 模块是 `storage` 的私有模块，WAL 目前拿不到这个类型。

WAL 帧有两种，都是明文：

- `WALBuffer::flush_locked` 按文件长度给每条记录排 LSN，长度取 `serialize_with_lsn(offset).len()`，再由 `WalWriter::write_batch` 把 `[lsn:8][type:1][len:4][body][crc32:4]` 写下去。`Insert` / `Update` 的 body 含 `tuple_data`。
- `CheckpointManager::checkpoint` 的步骤 6 调用 `WalWriter::write_record`。它写的是没有 LSN 和 CRC 的 `serialize()` 字节。步骤 7 `rewrite_truncate` 把 `[lsn, end)` 原样拷回文件头，不重新编码。注释写明后缀里的 embedded LSN 保持不动。

`WalReader::read_next_with_lsn` 用 CRC 区分新旧明文帧。首字节不是合法记录类型时，只走新格式。`0xE1` 不是 `WalRecordType`（`0x01`–`0x0A`）。

`read_site_file` 最多读 24 字节。短于 16 字节当作没有位点；16–23 字节没有事务水位；不少于 24 字节就取前 24 字节当 LSN、时间戳、事务水位。`write_checkpoint_site` 以截断方式写这 24 字节。

`Database::open_internal` 的读写路径先 `open_or_init` 读页，之后才 `WalWriter::open_with_io_failpoint` 和 `RecoveryManager::full_recover`。只读路径在 `assert_no_pending_wal` 里用无密钥的 `WalReader::open` 看 WAL，这一步早于 `open_or_init`。只读打开不重放。

`tests/encryption_test.rs` 的 `companion_files_stay_in_existing_plaintext_format` 只断言 checkpoint 文件长度为 24。它不检查 WAL 里有没有行文本。

## Goals / Non-Goals

**Goals:**

- 加密库新写下的 WAL 帧，解密前不含行文本；新写下的 checkpoint 文件不是 24 字节明文位点。
- 同一把已经派生的 AES-256 密钥同时保护页、WAL 帧和位点。明文库字节不变。
- 升级前的明文 WAL 帧和 16/24 字节位点仍能恢复。`rewrite_truncate` 之后密封帧仍能认证。
- 错钥仍是 `InvalidKey`、CLI 退出码 5。密封认证失败是另一条恢复失败，CLI 退出码 1。

**Non-Goals:**

- 第二次 Argon2id、新的文件头 flag、密钥缓存、密钥轮换、`--password-file`。
- 打开时把旧明文 WAL 重写成密文。
- 加密 dump、加密进程内存、加密性能基线、跨文件一次提交。
- 改变明文帧的两种现有布局，或改变页记录的 4124 字节布局。

## Decisions

### D1：实施密封

威胁模型按「能读到数据库目录、没有口令、不能读进程内存」来定。这和主文件加密面对的是同一类读取者。`WalRecord::Insert` 和 `Update` 的明文帧里有行字节；checkpoint 文件的 24 字节里有 LSN、时间戳和事务水位。I060 要求优先扩大现有 AES-GCM / Argon2id 的覆盖，而不是换算法。

所选方案：加密库的新 WAL 帧和新 checkpoint 位点都密封。

被替代的方案：确认缺口后仍保持伴生文件明文。那样 MS56 也能结束，但同一读取者继续可以从 `.wal` 取出已经从主文件里去掉的行。现有密钥和算法足够覆盖这两份文件，兼容规则也能留在本里程碑的验收边界内，所以不采用保持明文。

WAL 和 checkpoint 共用一次打开、一次恢复和一次错钥结果，不拆 change。

### D2：复用 PageCipher，不新增密钥

所选方案：`PageCipher` 增加按调用方 AAD 密封任意字节的能力。页的 `encrypt_page` / `decrypt_page` 保持现在的记录布局。`storage` 在 crypto feature 下以 `pub(crate)` 导出 `PageCipher`。`FileStorage` 增加读取现有 `cipher` 的方法。没有 cipher 时（明文库，或未启用 crypto feature）写入路径与现在逐字节相同。

被替代的方案：为 WAL 再用盐做一次 Argon2id。那是另一条密钥派生，而且要决定盐放在哪里。被替代的方案：在主文件头增加新 flag。`KNOWN_FLAGS_MASK` 目前只接受加密位，新 flag 会让旧程序拒绝打开主文件；伴生文件用魔数和长度就能区分。

### D3：WAL 信封把写入时的 LSN 放在明文里

信封是：

```text
0xE1 | LSN u64 LE | nonce 12 | body_len u32 LE | body
```

`body_len` 是 AES-GCM 输出的长度，含 16 字节 tag。内层明文是这条记录今天会写入的字节：`write_batch` 用 `serialize_with_lsn(LSN)`，`write_record` 仍用 `serialize()`。落盘长度比内层明文多 41 字节。nonce 每帧来自 `OsRng`。AAD 是 `rtsql.wal.frame.v1` 接这 8 字节 LSN。

这个 LSN 是信封写入时的文件偏移，也是 `write_batch` 放进内层帧的那个 LSN。`rewrite_truncate` 把后缀原样搬到文件头之后，这 8 字节仍在信封里，认证照旧成立。内层若是带 LSN 的帧，两个 LSN 必须相同，否则恢复失败。内层若是 `write_record` 的旧布局，记录 LSN 就取信封上的这份。

`WALBuffer` 预计算下一条偏移时必须加上这 41 字节。`bytes_appended` 也累加落盘长度，自动 checkpoint 的字节水位才仍然约束 `.wal` 文件本身。

被替代的方案：AAD 绑定读取时的文件偏移。步骤 7 把帧从原偏移搬到文件头后，AAD 对不上，正常 `close` 之后无法再读 WAL。被替代的方案：搬移时解密再加密。这破坏「后缀原样保留」，并在截断窗口里多一次加密写入。被替代的方案：只密封 `tuple_data`，类型和表名仍是明文。行内容的边界会留在调用方，而且现有两套帧编码都要改。把今天会落盘的整段帧字节封进信封，明文库路径可以不改编码。

### D4：按帧分派，认证失败不回退成明文

带 cipher 的读取器看每一帧的开头。首字节是 `0xE1` 时只走密封：长度不够是不完整记录；GCM 失败是 `WalError::AuthFailed`，Display 含 `authentication failed`。失败后不再把这段字节交给明文帧解析。首字节不是 `0xE1` 时走现有的 CRC / 旧格式解析，这样升级前的明文帧还能读。

不带 cipher 的 `WalReader::open` 保持现有解析。它不会写出 `0xE1`。若文件里真有这个字节，现有「非类型字节只走新格式」会因 CRC 失败而报错。

被替代的方案：密封帧认证失败时再试明文解析。损坏的密文有机会被当成一条旧帧。

### D5：checkpoint 用魔数和长度分派

新位点是 56 字节：`RTs1 | nonce 12 | 24 字节密文 | tag 16`。这 24 字节仍是现在的 LSN、时间戳、事务水位。AAD 是常量 `rtsql.checkpoint.site.v1`，与 WAL 的 AAD 不同。每次写入用新的 nonce，并仍是截断后整文件重写，不存在 WAL 那种搬移。

读取先看文件长度，再看魔数：

- 不存在或短于 16 字节：没有位点。这保留 `ms07-rest-tx-checkpoint-pushdown` 的短文件规则。
- 以 `RTs1` 开头、长度大于或等于 16、且不是 56：没有位点，不读取前 24 字节。
- 恰好 56 字节且以 `RTs1` 开头：解密。没有 cipher，或 GCM 失败，都是 `WalError::AuthFailed`，不退化为从头重放。
- 其余不少于 16 字节的文件：保持现在的明文规则。

没有 cipher 的 `write_checkpoint_site` 仍写 24 字节。现有 `test_site_roundtrip_carries_watermark`、`test_legacy_16b_site_reads_without_watermark`、`test_short_site_is_invalid` 继续描述明文路径。

被替代的方案：凡是认证失败都当成没有位点。完整文件被篡改时会静默从头重放，规格要求这种失败被看见。被替代的方案：用「长度等于 56」单独决定，不看魔数。56 字节的其他文件会进入解密。

### D6：错钥和认证失败分开

`WalError::AuthFailed` 经现有 `StorageError::WalError` 传到 CLI，落在 `ExitStatus::General`，退出码 1。它不转换成 `InvalidKey`。

读写打开保持现在的顺序：`open_or_init` 成功之后才读 WAL。错钥在页认证处返回退出码 5，到不了密封帧。

只读打开仍在页写入和重放之前检查 WAL。密封帧认证失败时，用已经构造好的 `FileStorage` 读一页，且不把页标脏、不写回。页返回 `InvalidKey` 时，打开结果就是 `InvalidKey`。页读成功时，结果才是 `AuthFailed`。没有页可读时，结果是 `AuthFailed`。只读打开不重放。

被替代的方案：只读路径上密封失败一律退出码 1。带错钥的只读打开会不再是退出码 5。被替代的方案：把所有 `AuthFailed` 都改成 `InvalidKey`。篡改和错钥就分不开。

### D7：现有明文入口保持原签名

`WalWriter::open`、`WalWriter::open_with_io_failpoint`、`WalReader::open`、`RecoveryManager::full_recover`、`CheckpointManager::new`、`read_site_file` 对现在的明文调用方保持原行为。生产打开从 `FileStorage` 取出 cipher，交给本次读写要使用的 writer、reader 和位点函数。测试里那些不带 cipher 的调用不用改签名。

未启用 crypto feature 时，WAL 和 checkpoint 没有 cipher 字段，`cargo check --offline --tests --no-default-features` 必须通过。

### D8：两个 Iteration

Iteration 000 密封 WAL，并把 cipher 接到读写恢复和只读检查。checkpoint 文件在这一轮仍是 24 字节明文。Iteration 001 再密封位点，并改用户文档里仍写「伴生文件按设计为明文」的句子。收尾全量只放在 001：WAL 和 checkpoint 的落盘格式都是跨模块数据格式，按公共规则只在最后一个 Iteration 预算一次 M19 分批全量。

被替代的方案：一个 Iteration 同时改帧和位点。只读检查、帧偏移和位点长度是两块不同的失败面，拆开才能单独看。被替代的方案：拆成两个 change。同一次打开就能看到帧重放、位点过滤和错钥，MS56 的拆分信号没有触发。

```mermaid
sequenceDiagram
  participant Open as open_internal
  participant FS as FileStorage
  participant Cat as open_or_init
  participant Wal as WAL 与位点
  Open->>FS: 锁、头校验、派生密钥
  alt 读写
    Open->>Cat: 读页
    Cat-->>Open: 错钥则 InvalidKey，此时尚未读 WAL
    Open->>Wal: 用同一把密钥读密封帧；001 起也读密封位点
  else 只读
    Open->>Wal: 只判断标记，不重放
    Wal-->>Open: 密封失败时再读一页；页失败则 InvalidKey
  end
```

## Risks / Trade-offs

- 信封上的 LSN 仍是明文。它是文件偏移，不是行文本，也不是 checkpoint 里的事务水位。绑在 AAD 上才能让原样搬移后的帧继续通过认证。
- 升级前已经写在磁盘上的明文 WAL，会一直留到下一次会截断 WAL 的 checkpoint。打开时不重写它，避免在恢复完成前先改日志。
- 56 字节密封位点被改 1 字节时，库打不开，而不是从头重放。数据还在页和 WAL 里，但要用未损坏的位点或从备份恢复打开路径。半截魔数文件仍从头重放。
- 旧程序不能读本变更写出的密封伴生文件。回滚见 Migration Plan。
- 密封帧更长，加密库会更早碰到字节水位。水位计数的是落盘字节，阈值的配置方式不变。

## Migration Plan

新代码直接读旧的明文 WAL 帧和 16/24 字节位点。不写迁移工具，也不在打开时重写旧文件。`close` 或 checkpoint 按现有步骤截断 WAL，并在 Iteration 001 之后写出 56 字节位点。

回滚本变更的程序时，已经密封的加密库不能再交给旧程序直接打开。先用本变更的程序 `dump`，再用旧程序 `restore`。明文库不需要这一步。

## 依赖

- D2 的 `PageCipher` 先于 D3、D5 的信封。
- D3 的读取和偏移先于 D6 的打开顺序。D6 依赖页认证仍先于读写恢复。
- D5 依赖 D2，不依赖 D3 的帧布局。
- D7 的无 cipher 入口在 000 和 001 都保持。
- 001 的位点密封依赖 000 已经把 cipher 交到 `open_internal`。
