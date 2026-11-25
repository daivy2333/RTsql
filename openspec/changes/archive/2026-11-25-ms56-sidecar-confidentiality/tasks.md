# MS56 加密库伴生文件的机密性

来源：`.agents/docs/tasks.md` 的 MS56，承接 I060。决定见 `design.md`。行为见 `specs/database-encryption/spec.md`。

Gate 1：PASS。需求、场景和范围来自 MS56，以及 `proposal.md` 里由本次 goal 授权写入的选择。这是批准，不是跳过。没有需求裁剪，没有 SKIPPED。

Gate 2：PASS。`iterations/000-seal-wal/000-initial.md` 与 `iterations/001-seal-checkpoint/000-initial.md` 的 Plan Context 都为 `ready`。这是批准，不是跳过。没有 SKIPPED。检查项没有 BLOCKED。

## 当前批次状态

- 需求与 BDD：completed。场景草图和缺口处理在 `proposal.md`。
- 规格增量：`specs/database-encryption/spec.md`。
- 000 的 `000-initial.md`：Plan Context 为 `ready`。Act Response 为 `reported`。Review Result 为 `accepted`。
- 001 的 `iterations/001-seal-checkpoint/000-initial.md`：Plan Context 为 `ready`。Act Response 为 `reported`。Review Result 为 `accepted`。
- Persisted Evidence：none。

## 全部任务与归属

### T1：PageCipher 能按调用方 AAD 密封任意字节

归属 Iteration 000。执行依据在 `iterations/000-seal-wal/000-initial.md`。

结果：`seal` / `open_sealed` 可用。页记录仍是 `nonce || 4096 字节密文 || 16 字节 tag`，AAD 仍是 page id。`encrypt_page` 与 `decrypt_page` 的对外结果不变。

### T2：加密库的新 WAL 帧是信封，明文帧解析保持

归属 Iteration 000。依赖 T1。

结果：带 cipher 的 writer 写出 `0xE1 | LSN | nonce | body_len | body`。缓冲按落盘长度推进偏移。带 cipher 的 reader 能读密封帧，也能读现有明文帧。GCM 失败是 `WalError::AuthFailed`，并且不回退成明文解析。不带 cipher 的写入字节与现在相同。`rewrite_truncate` 仍是字节拷贝。

### T3：打开路径把同一把密钥交给 WAL

归属 Iteration 000。依赖 T2。

结果：读写打开在 `open_or_init` 成功之后才用 cipher 读 WAL。只读打开仍不重放；密封认证失败时，页认证的 `InvalidKey` 优先。错钥的 CLI 退出码仍是 5。被改过的密封帧使 CLI 退出码为 1。checkpoint 文件在本任务结束时仍是 24 字节明文。未启用 crypto feature 的测试构建能够通过 `cargo check`。

### T4：加密库的新 checkpoint 位点是 56 字节

归属 Iteration 001。依赖 T3。执行依据在 `iterations/001-seal-checkpoint/000-initial.md`。

结果：带 cipher 的位点写入 56 字节 `RTs1` 文件，读取规则按 `design.md` D5。不带 cipher 的 24 字节往返、16 字节旧位点和短于 16 字节的行为不变。`companion_files_stay_in_existing_plaintext_format` 改为断言 56 字节和魔数。若 `encrypted_wal_hides_row_and_replays` 仍把加密库位点断言成 24 字节，一并改成 56 字节和 `RTs1`。半截魔数文件不产生位点。完整文件认证失败是 `AuthFailed`。

### T5：用户文档不再把伴生文件写成按设计明文

归属 Iteration 001。依赖 T4。执行依据在 `iterations/001-seal-checkpoint/000-initial.md`。

结果：只改下面这些仍宣称伴生文件保持明文的句子。`README.md` 第 109、299、366 行附近，`README.zh-CN.md` 第 109、299、366 行附近，`rtsql-docs/SKILL.md` 第 197 行附近。改完后的句子说明：加密库新写的 WAL 帧和 checkpoint 位点已密封；明文库的这两份文件仍是现有明文；dump 仍是明文。`DROP` 的崩溃窗口句子保留。不改 `.agents/docs/SNAPSHOT.md`、`.agents/docs/tasks.md`、`.agents/memory/improvements.md`。

## Iteration Plan

### Iteration 000: 密封加密库的新 WAL 帧

- Tasks: T1, T2, T3
- Depends on: None
- Stable result: 加密库在 checkpoint 之前的新 `.wal` 不含新提交的行文本；正确密钥能重放这些帧；升级前的明文帧仍能解析；明文库帧字节不变；错钥仍是退出码 5；密封帧认证失败是退出码 1。`.checkpoint` 仍是现有明文位点
- Verification boundary: 受影响回归集，串行，每条都带 `--test-threads=1`。顺序是：`cargo test --lib storage::crypto::tests`，`cargo test --lib wal::`，`cargo test --test encryption_test`，`cargo test --test readonly_session_test`，`cargo test --test cli_test key_wrong_key_exit_5`，`cargo test --test cli_test key_tampered_sealed_wal_exit_1`，然后 `cargo check --offline --tests --no-default-features`。不跑全量。全量留到 001：这一轮还没改 checkpoint 落盘格式，避免同一格式变更付两次全量
- Diagnostic boundary: 失败时只看 `crypto.rs`、`wal/writer.rs`、`wal/reader.rs`、`wal/buffer.rs`、`wal/record.rs` 的 `WalError`、`database.rs` 的打开顺序，以及上列测试。不在这一轮排查位点文件的 56 字节布局
- Non-goals: 密封 checkpoint 文件，改 README，二次 KDF，新文件头 flag，打开时重写旧 WAL，dump 加密，性能基线，密钥缓存与轮换，`--password-file`

### Iteration 001: 密封 checkpoint 位点并改文档

- Tasks: T4, T5
- Depends on: Iteration 000
- Stable result: 加密库新写的 `.checkpoint` 是 56 字节密封位点；16/24 字节旧位点仍可用于恢复；半截魔数文件从头重放；完整密封位点认证失败则打开失败。用户文档与该结果一致。明文库位点仍是 24 字节
- Verification boundary: 先串行跑 `cargo test --lib wal::checkpoint`、`cargo test --test encryption_test` 和密封位点被改 1 字节的 CLI 真实入口，这三条都带 `--test-threads=1`。再跑 `cargo check --offline --tests --no-default-features`。通过后按 `.agents/runbooks/m19-batched-full-regression.md` 做一次分批全量：先 `cargo test --lib --bins -- --test-threads=1`，再把 `tests/*.rs` 按文件名字典序用等分规则切成每批 11 或 12 个目标，批内和批间都顺序进行。全量的理由是 WAL 帧和 checkpoint 位点都属于跨模块落盘格式。不新写跑批脚本。文档句子用阅读核对，不单设测试。CLI 入口和关闭 crypto feature 的检查写在这条边界里，因为退出码 1 只在 CLI 上看得见，默认 feature 的全量也不编译无 cipher 的 checkpoint
- Diagnostic boundary: 位点字节不对时看 `wal/checkpoint.rs` 和 `full_recover` 的位点读取。全量里与加密无关的失败先按 M19 记录批次，不把它当成位点格式本身的通过。文档句子不在 SNAPSHOT、tasks 或 improvements 里找
- Non-goals: 再改 WAL 信封，二次 KDF，性能数字，dump 加密，密钥缓存与轮换

平衡：000 的稳定结果是「新行文本不再进入明文 WAL，且恢复和错钥已经确定」。001 的稳定结果是「位点文件不再公开那 24 字节」。两块的失败面不同，所以不并成一个 Iteration。000 内部的 T1 只是信封的密钥能力，单独拿出来没有数据库可观察结果，因此不单列 Iteration。001 的文档句子依附位点结果，不单列 Iteration。没有第三个 Iteration。

## Requirements Traceability Matrix

| Requirement | Task | First Test |
|---|---|---|
| database-encryption「加密库磁盘格式」 | T1 | `seal_roundtrip_binds_aad`；既有 `page_roundtrip` 在修改前后都通过 |
| database-encryption「明文库伴生文件保持明文」 | T2 | `plaintext_append_frame_bytes_unchanged` |
| database-encryption「加密库 WAL 帧密封」 | T2, T3 | `sealed_frame_hides_payload_and_legacy_frame_still_parses`；`encrypted_wal_hides_row_and_replays` |
| database-encryption「加密库 checkpoint 位点密封」 | T4 | `sealed_site_roundtrip_and_torn_magic_is_none` |
| database-encryption「错钥仍先于伴生文件恢复」 | T3 | `wrong_key_readonly_sealed_wal_is_invalid_key` |

没有 Simplified 行。T5 不单独占要求；它让 T4 的可观察结果和用户文档一致。
