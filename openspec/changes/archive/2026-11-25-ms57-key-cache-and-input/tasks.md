# MS57 加密库的密钥缓存与输入通道

来源：`.agents/docs/tasks.md` 的 MS57，承接 I054、I055、I056。决定见 `design.md`。行为见 `specs/database-encryption/spec.md`。本文件不修改 improvements 的状态。

Gate 1：PASS。需求、场景和范围来自 MS57，以及 `proposal.md` 里由本次 goal 授权写入的选择。这是批准，不是跳过。没有需求裁剪，没有 SKIPPED。

Gate 2：PASS。`iterations/000-password-file/000-initial.md`、`iterations/001-cache-on-open/000-initial.md` 与 `iterations/002-manage-cache/000-initial.md` 的 Plan Context 均为 `ready`。这是批准，不是跳过。没有 SKIPPED。检查项没有 BLOCKED。Persisted Evidence 为 none。

## 当前批次状态

- 需求与 BDD：completed。场景草图和缺口处理在 `proposal.md`。
- 规格增量：`specs/database-encryption/spec.md`。
- 000 的 `000-initial.md`：Plan Context 为 `ready`。Act Response 为 `reported`。Review Result 为 `accepted`。
- 001 的 `iterations/001-cache-on-open/000-initial.md`：Plan Context 为 `ready`。Act Response 为 `reported`。Review Result 为 `accepted`。
- 002 的 `iterations/002-manage-cache/000-initial.md`：Plan Context 为 `ready`。Act Response 为 `reported`。Review Result 为 `accepted`。
- Persisted Evidence：none。

## 全部任务与归属

### T1：`--password-file` 与口令优先级

归属 Iteration 000。执行依据在 `iterations/000-password-file/000-initial.md`。

结果：`--key`、`--password-file`、`RTSQL_KEY` 按 D1、D2 解析，空值退出码 2 且不落到下一条。主命令、ATTACH 和现有开库子命令收到解析后的同一条密码。`:memory:` 与 `import :memory:` 拒绝任一已提供的口令通道。缺钥消息同时点名 `--password-file`。本任务不创建 `keys/`。

### T2：打开路径能交还并接受派生密钥

归属 Iteration 001。依赖 T1。

结果：`PageCipher::key_bytes` 返回构造时的 32 字节。`encrypt_page` 的 4124 字节布局不变。crypto feature 下，`Database` 在口令打开成功后能通过 `encryption_key()` 交出这 32 字节；明文和内存是 `None`。`pub(crate)` 的派生密钥打开在持锁解头之后核对盐：盐不同返回 `SaltMismatch` 且不读页；盐相同则不调用 `derive_key` 直接装上这把密钥。公开 `open_with_key` 的签名和口令行为不变。0 字节文件不因派生密钥而创建新库。`no-crypto` 构建不编译这条路径。

### T3：CLI 在打开和 ATTACH 上使用限期缓存

归属 Iteration 001。依赖 T1、T2。

结果：口令打开加密库成功后按 D4、D5、D6 写入缓存。900 秒内同一规范路径不带口令可以打开，且 `expires_at` 不变。过期后退出码 5，stderr 含 `key cache expired`。盐不一致或复制到新路径时，结果与没有缓存相同。已经给出的错误密码文件不改用缓存，到期时间不变。缓存文件不含密码，Unix 上目录 `0700`、文件 `0600`。写入失败不改变打开结果，stderr 含 `key cache`。明文库和 `:memory:` 不产生缓存。库 API `open_with_key(..., None)` 仍返回 `InvalidKey`。`key_missing_exit_5_names_flag` 在无口令打开前移除本次的 `keys/`。

### T4：`key set`、`key remove`、`key status`

归属 Iteration 002。依赖 T3。

结果：三个子命令按 D9 工作。`set` 成功后可以不带口令打开；错误口令或明文库退出码 5 且不改缓存。`remove` 在缓存已缺失时仍退出码 0，并且不删除数据库。`status` 用 `render` 输出一行，不含密码和派生密钥。`no-crypto` 构建里这三个子命令退出码 1。

### T5：`delete` 移除已有缓存

归属 Iteration 002。依赖 T3。

结果：实删在主文件已经删除且缓存文件存在时删掉缓存。没有缓存文件时输出与现在相同。`--dry-run` 只报告已存在的缓存文件。锁拒绝时缓存和库文件都保留。

### T6：用户文档写上新的口令通道和缓存

归属 Iteration 002。依赖 T4、T5。

结果：只改下面这些仍把新通道写成「没有」或「只有两条」的句子。

- `README.md` 与 `README.zh-CN.md`：约 120 行的 `delete` 说明，约 131 行的通道优先级，约 145 行的中文缺钥说明，约 196 与 203 行的加密库和 `:memory:` 句子，约 368 行「不包含密钥缓存和 `--password-file`」。
- `rtsql-docs/SKILL.md`：约 26、132、143、170、337、368、372、452、502 行的通道说明。

改完后的句子说明：`--password-file` 高于 `RTSQL_KEY`、低于 `--key`；有效缓存可以免口令打开 900 秒；`key set/remove/status` 管理的是派生密钥；`delete` 会去掉已有缓存；页格式和伴生文件格式不变；不包含密钥轮换和加密性能基线。不改 `.agents/docs/SNAPSHOT.md`、`.agents/docs/tasks.md`、`.agents/memory/improvements.md`。

## Iteration Plan

### Iteration 000: 用密码文件打开加密库

- Tasks: T1
- Depends on: None
- Stable result: `--password-file` 可以打开加密库，并按 D1 覆盖或让位于现有两条通道。空通道仍是退出码 2。`:memory:` 拒绝该参数。缓存目录还不存在
- Verification boundary: 受影响回归集，串行，每条都带 `--test-threads=1`。顺序是 `cargo test --test cli_test -- --test-threads=1`，然后 `cargo test --test import_input_surface_test -- --test-threads=1`。不跑 `encryption_test`，也不跑全量。这次只改 CLI 解析和一条缺钥消息的文字；`encryption_test` 只匹配 `InvalidKey` 变体，页格式还没被碰到
- Diagnostic boundary: 失败时先看 `resolve_password`、两处 `:memory:` 拒绝，以及 `FileStorage::validate_header` 里那条缺钥字符串。不在这一轮排查 `keys/` 目录或派生密钥打开
- Non-goals: 写缓存、派生密钥打开、`key` 子命令、`delete` 改动、用户文档

### Iteration 001: 把派生密钥缓存接到打开路径

- Tasks: T2, T3
- Depends on: Iteration 000
- Stable result: 口令打开加密库之后的 900 秒内，同一规范路径可以不带口令打开。缓存里是派生密钥。过期、盐不一致、复制到新路径和库 API 无密钥打开都有确定结果。页记录仍是 4124 字节，伴生文件格式仍是 MS56 的密封结果
- Verification boundary: 受影响回归集，串行，每条都带 `--test-threads=1`。顺序是：`cargo test --lib storage::crypto::tests -- --test-threads=1`，`cargo test --lib storage::file_storage:: -- --test-threads=1`，`cargo test --lib cli::key_cache -- --test-threads=1`，`cargo test --test cli_test key_ -- --test-threads=1`，`cargo test --test encryption_test -- --test-threads=1`，`cargo test --test e2e_test e7_encryption_journey -- --test-threads=1`，然后 `cargo check --offline --tests --no-default-features`。不跑全量。全量的升级条件不成立：不改页记录、WAL 帧和 checkpoint 位点这些跨模块落盘格式，不改锁等待、恢复或 WAL 生命周期，也不到发布或迁移门槛。缓存文件只由 CLI 读写。`encryption_test` 在这里是因为打开路径加了派生密钥分支，要用它证明公开口令路径和页布局仍在。`no-default-features` 是因为新增了 crypto 条件编译
- Diagnostic boundary: 派生密钥打不开时看 `PageCipher`、`validate_header` 的新分支和 `DerivedOpenError`。免口令打开失败时看 `src/cli/key_cache.rs` 与 CLI 的打开编排。`encryption_test` 里与缓存无关的失败先对照公开 `open_with_key`，不把它当成缓存格式通过
- Non-goals: `key` 子命令、`delete` 的缓存行、README

### Iteration 002: 管理缓存并改文档

- Tasks: T4, T5, T6
- Depends on: Iteration 001
- Stable result: `key set`、`key remove`、`key status` 可以写入、删除和查看缓存。`delete` 去掉已有缓存，没有缓存时输出不变。用户文档与这些结果一致
- Verification boundary: 受影响回归集，串行，每条都带 `--test-threads=1`。顺序是 `cargo test --test cli_test key_ -- --test-threads=1`，然后 `cargo test --test cli_test test_delete_ -- --test-threads=1`。文档句子用阅读核对，不单设测试。不跑全量，理由与 001 相同：本轮只增加 CLI 子命令、`delete` 对缓存文件的卸载，以及文档句子，仍然不改页格式、伴生文件格式、锁与恢复生命周期，也不到发布或迁移门槛
- Diagnostic boundary: 子命令结果不对时看 `key` 分派和 D9。`delete` 多出行或该删未删时看 `delete_file_family`。文档句子不在 SNAPSHOT、tasks 或 improvements 里找
- Non-goals: 再改口令优先级、缓存字节布局、派生密钥打开、页格式和伴生文件

平衡：000 的稳定结果是「密码文件这条通道可用，且不依赖缓存」。001 的稳定结果是「同一数据库在 900 秒内可以免口令打开」。002 的稳定结果是「这条缓存能被查看、显式写入、删除，并且文档不再否认它」。三块的失败面分别是参数解析、打开路径与缓存文件、子命令与删除报告，所以不并成一个 Iteration。T2 单独拿出来还没有免口令打开的用户结果，因此放在 001 里，不单列 Iteration。T6 依附子命令和删除的最终句子，不单列 Iteration。`--password-file` 不必先于缓存交付，缓存设计也不挡住该通道，因此不按 MS57 的拆分信号另建里程碑。

## Requirements Traceability Matrix

| Requirement | Task | First Test |
|---|---|---|
| database-encryption「密钥通道与 CLI 映射」 | T1, T3 | `key_password_file_opens_encrypted_database` |
| database-encryption「密钥派生与打开面」 | T1, T3 | `key_missing_exit_5_names_flag`；T3 增补 `key_library_open_ignores_cache` |
| database-encryption「派生密钥限期缓存」 | T2, T3, T5 | `page_cipher_retains_key_bytes`；CLI 首条是 `key_cache_second_open_without_password` |
| database-encryption「密钥缓存子命令」 | T4 | `key_set_status_remove` |

没有 Simplified 行。T6 不单独占要求；它让 T4、T5 的可观察结果和用户文档一致。
