## Context

见 `proposal.md` 的 Why。这里只记决定所依赖的当前代码。产品代码与 `d825a5cee5691ebe52b6a7c19c46bb85623e0e03` 相同。

口令今天只有一条解析。`CliArgs.key` 带 `env = "RTSQL_KEY"`，所以 `args.key` 分不出旗标和环境变量。`execute_command` 先拒绝空字符串（退出码 2），再把 `args.key.as_deref()` 传给每个开库臂。`list`、`delete`、`completions` 不传。`attach_database` 用同一次命令的同一个 `key`。`:memory:` 的拒绝在 `execute_command` 的主命令臂和 `import` 臂，文案含 `does not support --key`。

派生发生在 `FileStorage::validate_header`（crypto feature）：`derive_key(password, header.salt, m, t, p)`，结果装进 `PageCipher`。`PageCipher` 只留 `Aes256Gcm`，不留原始 32 字节。缺钥消息是 `database is encrypted, supply --key or RTSQL_KEY`。错钥要到页读取的 GCM 失败才变成 `InvalidKey`，消息含 `decryption failed`。锁在头校验之前。`no-crypto` 构建遇到密钥就返回 `encryption is not available in this build`。

`Database::open_internal` 经 `construct_file_storage` 在专用线程里调用上述打开。公开签名是 `open_with_key(..., key: Option<&str>)`。`FileStorage::page_cipher` 在存储收成 trait 对象之前被取走，交给 WAL 和 checkpoint。`Database` 自己不保存这 32 字节。

裸名基目录是 `resolve::rtsql_home()`：`RTSQL_HOME`，否则 `$HOME/.rtsql`。两者都没有时返回 `neither RTSQL_HOME nor HOME is set`。含 `/` 的路径不需要这个基目录就能打开。头布局：盐在偏移 20、32 字节；`FileHeader::decode` 是 `pub(crate)`。`tests/cli_test.rs` 把 `RTSQL_HOME` 指到临时目录并清掉 `RTSQL_KEY`。

## Goals / Non-Goals

**Goals:**

- `--password-file` 与 `--key`、`RTSQL_KEY` 一样能打开加密库，优先级写死。
- CLI 把派生密钥缓存 900 秒。有效期内同一规范路径可以不带口令打开。过期是退出码 5，不是交互提示。
- `key set` / `key remove` / `key status` 管理这条缓存。`status` 不输出秘密。
- 页记录、WAL 帧、checkpoint 位点的字节不变。公开 `open_with_key` 的签名不变。

**Non-Goals:**

- 密钥轮换、改伴生文件密封、换算法、加密性能基线、I057。
- 交互式读密码、操作系统钥匙串、可配置期限、按盐跨路径共享缓存。
- 库 API 或 `network/` 读写 `keys/`。
- 为打开耗时新增阈值或 bench。

## Decisions

### D1：口令优先级和空值

选定：只有函数 `resolve_password` 读取密码文件和 `RTSQL_KEY`，产出 `Result<Option<String>, ExitStatus>`。命令行出现 `--key` 时只用它，不读密码文件。否则出现 `--password-file` 时只用文件。否则 `RTSQL_KEY` 已设置时只用它。都没有则是 `Ok(None)`，留给 D7 的缓存。`--key ""`、文件去掉至多一个末尾换行后为空、`RTSQL_KEY=""` 都是 `ExitStatus::Usage("key must not be empty")`，不落到下一条。

`execute_command` 在分派之前只做不读文件的检查：`--key ""`，以及没有 `--key` 也没有 `--password-file` 时的 `RTSQL_KEY=""`。这保持今天 `list` 遇到空 `--key` 或空环境变量仍是退出码 2。`list`、`delete`、`completions` 不调用 `resolve_password`，因此 `list --password-file` 指向缺失路径仍按 `list` 本身成功，与「`list` 不受口令影响」一致。会打开数据库的命令在进入 `new` 的建目录和任何 `open` 之前调用它。

为了分辨旗标和环境变量，去掉 `CliArgs.key` 的 `env = "RTSQL_KEY"`。字段上的文档注释继续写明该环境变量，`--help` 仍能看到它。

`:memory:` 的判定在空口令检查之后、读密码文件之前。`--key`、`--password-file` 或 `RTSQL_KEY` 任一已提供，就用现有文案并补上 `--password-file`：`:memory: does not support --key / --password-file / RTSQL_KEY (an in-memory database is never encrypted)`。因此内存库加一个不存在的密码文件仍是退出码 2，不去读文件。`import :memory:` 用同一个判定。`schema :memory:` 仍先被现有的生命周期拒绝拦住，不到密码文件。

被替代的做法：两条显式参数冲突就退出码 2。现有 `--key` 与 `RTSQL_KEY` 是覆盖而不是冲突，密码文件沿用同一规则。另一替代是让密码文件低于环境变量。旗标比残留的环境变量更针对这一次命令，所以文件高于环境变量。

### D2：密码文件的字节

选定：读完全部字节。以 `\r\n` 结尾就去掉这 2 字节，否则以 `\n` 结尾就去掉这 1 字节。其他空白、其他换行都留下。路径 `-` 返回用法错误 `password file '-' is not supported; stdin is not a password source`，不读标准输入。文件打不开返回 `ExitStatus::General`，消息含 `failed to read password file` 和路径，退出码 1。

被替代的做法：把 `-` 当成 stdin。`restore` 和 `import` 已经用 `-` 读 SQL 或 CSV，密码再占用标准输入会和它们冲突。另一替代是连末尾换行都算进密码。按行存放的密码文件几乎总会多一个换行，去掉一个才和 `--key pw` 等效。

### D3：过期是非交互拒绝

选定：缓存到期后，无口令打开走现有缺钥路径。若那次打开得到 `InvalidKey`，CLI 把消息换成 `invalid key: key cache expired, supply --key, --password-file, or RTSQL_KEY: <path>`。退出码仍是 5。不读终端。

被替代的做法：TTY 上提示输入密码。CLI 是 one-shot，交互循环不在本里程碑。

锁仍先于这条消息。过期只在打开已经返回 `InvalidKey` 之后才改写消息。打开返回 `DatabaseLocked` 时保持退出码 4。

### D4：缓存位置、权限和身份

选定：目录是 `rtsql_home()?.join("keys")`。文件名是该数据库身份路径的操作系统字节的小写十六进制。身份路径在文件存在时用 `std::fs::canonicalize`，否则用 `resolve_db_path` 的结果。十六进制长度大于 255 时，这条数据库不能使用缓存：普通打开警告并继续，`key set` 退出码 1。

Unix 权限用 `std::os::unix::fs::PermissionsExt`，与 `FileStorage` 已经依赖的 Unix 文件接口一致。创建或写入时把目录设为 `0o700`，文件设为 `0o600`，不依赖 umask。写入是同目录临时文件、`sync_all`、再 `rename` 覆盖。

复制到新路径是新身份，不带口令打不开。符号链接与其规范路径共用一条缓存。移动文件后旧路径的缓存留到到期或 `key remove`，不扫描孤儿文件。

基目录解析失败时：含 `/` 的口令打开仍成功，stderr 含 `key cache`；`key set`、`key status`、`key remove` 返回现有的 home 错误，退出码 1。

被替代的做法：忽略 `RTSQL_HOME`，总写到 `~/.rtsql/keys`。测试和显式 home 会污染用户目录。另一替代是直接依赖 `blake2` 或 `sha2` 做固定长度文件名。路径的十六进制不增加依赖；超过 255 字节的名字有明确失败，而不是截断后撞名。

### D5：缓存文件内容

选定：固定 77 字节，小端。

```text
0..4    b"RTk1"
4       版本 = 1
5..37   盐 32 字节
37..69  AES-256 派生密钥 32 字节
69..77  expires_at，u64 秒
```

没有密码，没有路径。魔数、版本或长度不对就是无法读取：打开时警告并当作没有缓存，`key status` 的状态是 `unreadable`。

被替代的做法：把密码留在文件里以便到期后重新派生。里程碑要求缓存的是派生密钥。另一替代是用 JSON。固定布局让测试可以改最后 8 字节来制造过期，不必等待 900 秒。

### D6：900 秒，命中不顺延

选定：`expires_at = now_unix + 900`，只在口令打开成功或 `key set` 成功时写入。`expires_at > now_unix` 才有效，相等视为过期。只靠缓存打开不改这 8 字节。时钟读不出来时，打开当作没有缓存并警告，`key set` 退出码 1。

被替代的做法：每次命中都把期限往后推。一个循环就会让密钥材料一直留在磁盘上。另一替代是 `--ttl` 或环境变量。本里程碑没有可变期限。

### D7：谁写入，失败怎么算

选定：缓存只存在于 CLI。`network/` 和公开的 `open_with_key` 不读不写。

口令打开成功且 `Database::encryption_key()` 为 `Some` 时，CLI 写入缓存。写入失败不改变该命令的退出码，stderr 含 `key cache`。打开失败不写。明文库（`encryption_key()` 为 `None`）不创建 `keys/`。`:memory:` 不进入这条路径。

无口令时才读缓存。读取顺序：

1. 没有可解析的条目、条目过期或无法读取：用 `None` 打开。过期且结果是 `InvalidKey` 时用 D3 的消息。
2. 盐与头一致：走 D8。`DatabaseLocked` 原样返回。GCM 失败的 `InvalidKey` 原样返回，不改写成过期。
3. 盐不一致：丢弃这次派生密钥，改用 `None` 再打开一次。结果与没有缓存相同。不再重试。

盐的预检可以在锁外读头，但不得在打开之前返回密钥错误。盐不一致的最终判定在 D8 的持锁路径里。`FileHeader::decode` 失败就当作盐未知，用 `None` 打开。

被替代的做法：把缓存放进 `Database::open_with_key`。嵌入调用方会开始往用户目录写密钥。另一替代是盐不一致时直接 `InvalidKey`。规格要求这时的结果与没有缓存相同，明文替换件应能无口令打开，加密替换件应是缺钥而不是 `decryption failed`。

### D8：crate 内的派生密钥打开

选定：`PageCipher` 增加私有字段保存构造时的 `[u8; 32]`，并提供 `key_bytes()`。`encrypt_page` / `decrypt_page` 的记录布局不变。`Database` 在 crypto feature 下增加私有 `encryption_key: Option<[u8; 32]>`，在 cipher 被移交给 WAL 之前从 `page_cipher()` 复制出来，经 `pub(crate)` 方法交出。明文和内存会话是 `None`。

`FileStorage` 与 `Database` 增加 `pub(crate)` 的派生密钥打开，接受密钥和盐，并带现有的 `lock_wait`。公开的 `open_with_key` 仍只接受 `Option<&str>`。内部用一个只在 crypto feature 下区分口令和派生密钥的枚举，把现有口令臂原样留在口令变体里。

持锁并解码头之后：盐不同返回 `DerivedOpenError::SaltMismatch`，不读页。盐相同且已加密时，用这 32 字节构造 `PageCipher`，不调用 `derive_key`。0 字节文件不创建新库，返回 `InvalidKey`。其余错误包在 `DerivedOpenError::Storage` 里。不新增公开的 `StorageError` 变体。

`no-crypto` 构建不编译派生密钥打开和缓存模块。`--password-file` 仍被解析并按 D1 变成密码字符串，存储层返回现有的「当前构建没有加密能力」。

被替代的做法：CLI 再调用一次 `derive_key`。缓存里没有密码，而且 Argon2id 会把打开再做一遍。另一替代是把派生密钥打开加进公开 API。本里程碑的调用方是 CLI。

### D9：三个子命令

选定：

```text
rtsql key set <db>
rtsql key remove <db>
rtsql key status <db>
```

`set` 必须有 D1 的口令，不接受缓存。它打开数据库。退出码 5 时不改缓存。成功时写入 D5，到期时间重新计算，stdout 为空。写入失败是退出码 1。库不存在是退出码 1。

`remove` 不打开库，也不要口令。stdout 一行：`removed <cache path>` 或 `absent <cache path>`。两次都是退出码 0。不删除数据库文件。

`status` 不要口令。名称能解析就退出码 0。用现有 `render`，列是 `database`、`cache`、`state`、`expires_at`、`salt_match`。`state` 取 `active`、`expired`、`absent`、`salt-mismatch`、`unreadable`。`salt_match` 取 `yes`、`no`、`unknown`。`expires_at` 是整数或 JSON null；table、csv、tsv 里 null 沿用现有渲染，显示为空。输出不得含密码或派生密钥。table 的 64 字符截断是 `render` 的既有行为，要完整路径时用 json。数据库文件不存在时仍报告该路径的缓存状态，盐为 `unknown`。

`no-crypto` 构建里这三个子命令退出码 1，消息含 `encryption is not available in this build`，不创建 `keys/`。

被替代的做法：`status` 打印派生密钥。这会把 `0600` 文件的内容送到 stdout 和终端回显。另一替代是缓存不存在时 `remove` 退出码 1。脚本清理需要幂等。

Iteration 002 把上面没有写明的交点定下来：

- `key set` 不走带缓存的打开。它只用口令打开。错误口令在 `Database::open_with_lock_wait` 读目录页时已经是 `InvalidKey`，不会返回已打开的会话，因此退出码 5 发生在写缓存之前。完全不给口令也同样不读缓存；这是退出码 5，不是新的用法错误。空字符串仍由分派前的检查以退出码 2 拒绝。
- 明文库不给口令时打开会成功，且 `encryption_key()` 为 `None`。这时先关闭会话，再以退出码 5 结束，消息沿用 `database is not encrypted`，不写缓存。
- 十六进制名字不能形成时，`set`、`status`、`remove` 都是退出码 1，stderr 含 `cache name is too long`，不创建 `keys/`，不删除数据库。
- `status` 与打开使用同一判定顺序。格式读不出是 `unreadable`，退出码 0。条目能读但时钟读不出是退出码 1，消息含 `system clock is unavailable`，不猜 `active` 或 `expired`。已过期就是 `expired`，即使盐也不同。未过期且盐不同是 `salt-mismatch`。未过期且盐相同，或盐暂时无法读取，是 `active`。`salt_match` 分别是 `yes`、`no`、`unknown`。
- `remove` 和 `status` 不调用 `resolve_password`。已经给出的密码文件缺失不会让它们失败。空口令的分派前检查仍然生效。
- 无 crypto 的构建仍解析这三个子命令。执行时退出码 1，消息含 `encryption is not available in this build`，不创建 `keys/`。`:memory:`、空口令和 `--readonly` 的既有守卫仍在这之前。

### D10：delete 与保持不变的格式

选定：`delete` 在解开主文件之前先取规范路径。主文件已经删除，且对应缓存文件存在时，删掉缓存并在现有逐文件报告里加一行。缓存不存在时不多印一行，因此没有缓存的现有 `delete` 输出不变。`--dry-run` 只在缓存文件存在时报告它，不删除。锁拒绝时不碰缓存，也不碰库文件。

页记录仍是 `12 + 4096 + 16`。加密库新 WAL 帧仍是 `0xE1` 信封，新 checkpoint 仍是 56 字节 `RTs1`。明文库这两份文件仍是现有明文。不第二次做 Argon2id 以外的 KDF，不换 AES-GCM。

被替代的做法：每次 `delete` 都报告缓存 absent。那会改掉所有现有删除输出。

规范路径在解开主文件之前取得。主文件已经不在，且该缓存文件存在时，用现有的 `deleted` 或 `would delete` 句子加一行。缓存文件不存在、名字过长、基目录解析失败或规范路径取不到时不加行，也不因此让 `delete` 失败，也不另写 stderr。锁拒绝仍在进入删除之前返回。缓存路径只向 crypto 构建里的缓存模块查询。无 crypto 的 `delete` 不引用该模块。被替代的做法是在 `lifecycle` 再写一套文件名，或者基目录解析失败时让路径形式的 `delete` 失败。

## 打开顺序

```mermaid
sequenceDiagram
    participant CLI
    participant DB as Database
    participant Cache
    CLI->>CLI: resolve_password
    alt 得到口令
        CLI->>DB: open_with_key
        DB-->>CLI: encryption_key
        CLI->>Cache: 写入 900 秒，失败只警告
    else 没有口令
        CLI->>Cache: 读取条目
        alt 未过期且盐一致
            CLI->>DB: 派生密钥打开
        else 过期、盐不同或没有条目
            CLI->>DB: open_with_key None
        end
    end
```

实现顺序：先做 D1 和 D2，因为它们不依赖缓存文件。再做 D8，让 CLI 拿得到派生密钥。然后做 D4 到 D7，把缓存接上打开和 ATTACH。最后做 D9 和 D10，并改用户文档。D8 依赖的是现有打开路径，不依赖密码文件；把它放在密码文件之后，是为了先有一个可以单独验证的通道。

## Risks / Trade-offs

- [缓存文件被同用户读到] → 权限是 `0600`，内容仍是能解密该库的密钥，直到到期或删除。这是落盘缓存的代价，不把密码放进去。
- [`key_missing_exit_5_names_flag` 在缓存落地后会变成成功] → 该测试在无口令打开前删掉这次运行的 `keys/`。另有测试证明留下缓存时第二次打开成功。
- [锁外读头与替换竞态] → 持锁后再次核对盐。不一致就退回无口令打开，只退一次。
- [table 状态里的长路径被截断] → 与 `list` 相同。json 保留完整路径。
- [路径十六进制超过 255 字节] → 该库不能缓存，口令打开仍然成功。

## Migration Plan

没有数据库迁移。回滚时停用 CLI 的缓存写入和 `--password-file`。已写出的 `keys/` 文件可以被留下，旧程序不读它们。页、WAL 和 checkpoint 不需要改写。不提供从派生密钥还原密码的操作。

## Open Questions

无。上面的选择都已经落到规格场景。
