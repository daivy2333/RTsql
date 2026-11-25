## MODIFIED Requirements

### Requirement: 密钥派生与打开面

加密库 SHALL 以 Argon2id 派生 AES-256 密钥：输入为密码（CLI 口令通道的值或 lib API `key`）+ 头 32B 随机盐 + 头保留区参数三元组（m_kib u32 LE + t u32 LE + p u32 LE，建库默认 m=19456/t=2/p=1）。口令打开 SHALL 在头校验之后、页解析与 WAL 触碰之前完成密钥检查。lib API SHALL NOT 读取或写入密钥缓存；`key` 为 `None` 时，加密库 SHALL 返回 `StorageError::InvalidKey`，即使 CLI 缓存中已有该文件的有效条目。CLI 在没有任何口令通道时，可以使用该数据库仍在有效期内且与头盐一致的派生密钥缓存打开；没有口令通道且没有可用缓存时，加密库 SHALL 返回 `StorageError::InvalidKey`。明文库带密钥 SHALL 返回 `InvalidKey`（明密互斥）。错误密钥或密文损坏导致的 GCM 认证失败 SHALL 返回 `InvalidKey`。锁冲突 SHALL 仍优先于密钥错误（既有顺序守卫，`DatabaseLocked` exit 4 语义不变）；调用方只持有缓存、没有口令时也一样。KDF 参数 SHALL 自头读取（参数持久化），未来默认参数变更 SHALL NOT 破坏既有加密库。

#### Scenario: 错误密钥显式拒绝

- **GIVEN** 密钥 `pw` 创建的加密库含已提交数据，已 `close`
- **WHEN** 以错误密钥（`wrong`）重开并触达任意页读取
- **THEN** 返回 `InvalidKey`（GCM 认证失败语义），CLI 退出码 5，stderr 消息含 `decryption failed`

#### Scenario: 明密互斥双向拒绝

- **GIVEN** 一个明文库与一个加密库，且该加密库没有可用的派生密钥缓存
- **WHEN** 对明文库提供密钥打开；对加密库不提供任何口令通道打开
- **THEN** 两者均返回 `InvalidKey`；加密库错误消息点名 `--key`、`--password-file` 与 `RTSQL_KEY`；两者均在页解析与 WAL 触碰之前拒绝

#### Scenario: 锁冲突优先于密钥错误

- **GIVEN** 进程 A 持有某加密库文件锁
- **WHEN** 进程 B 带正确密钥（或不带密钥）打开
- **THEN** B 得到 `DatabaseLocked`（exit 4），而非密钥错误（exit 5）

#### Scenario: 损坏密文检测

- **GIVEN** 加密库某页记录密文或 tag 被篡改 1 字节
- **WHEN** 带正确密钥重开并读取该页
- **THEN** 认证失败，返回 `InvalidKey`（错误密钥与损坏共用认证失败面，消息含 wrong key or corrupted page 语义）

#### Scenario: 建库与重启往返

- **GIVEN** 0 字节路径 + 密钥（`new --key` 或 lib `open_with_key`）
- **WHEN** 创建加密库、写入数据、`close` 后以正确密钥重开
- **THEN** 全部数据完整可读；头 flags=bit0、盐非全零、参数为建库默认值

#### Scenario: 库 API 不读取 CLI 缓存

- **GIVEN** CLI 已为某加密库写下仍在有效期内的派生密钥缓存
- **WHEN** 对同一路径调用 lib API `open_with_key` 且 `key` 为 `None`
- **THEN** 返回 `InvalidKey`

### Requirement: 密钥通道与 CLI 映射

CLI SHALL 提供全局 `--key <KEY>`、全局 `--password-file <path>`，并读取环境变量 `RTSQL_KEY`。三者是口令通道，提供的是密码，不是派生密钥。优先级 SHALL 为：命令行上出现的 `--key` 高于 `--password-file`，`--password-file` 高于 `RTSQL_KEY`，三者都未提供时才使用「派生密钥限期缓存」。更高优先级的通道已经提供时，SHALL NOT 读取或采用更低优先级的通道。空口令（`--key ""`、去掉至多一个末尾换行后为空的密码文件，或 `RTSQL_KEY=""`）SHALL 以用法错误退出码 2 拒绝，且 SHALL NOT 落到下一条通道。这些通道对主命令（含 ATTACH）以及会打开数据库的子命令生效，包括 `new`、`schema`、`dump`、`restore`、`import`、`stats`、`sample`、`profile`、`checkpoint`、`check`。`new` 与 `restore` 带口令 SHALL 创建加密库。密钥错误 SHALL 映射退出码 5。`list` 不开库、不受口令影响。`delete` 不开库、不要求口令。

`--password-file` 的路径 `-` SHALL 以用法错误退出码 2 拒绝，且 SHALL NOT 把标准输入读成密码。密码文件无法打开时 SHALL 以退出码 1 拒绝，且 SHALL NOT 改用缓存或环境变量。密码文件 SHALL 读取全部字节，并只去掉末尾的一个 `\n` 或一个 `\r\n`；其余空白和其余换行都是密码的一部分。

`:memory:` 与任一已提供的口令通道组合 SHALL 以用法错误退出码 2 拒绝，语义与现有 `--key` / `RTSQL_KEY` 拒绝相同，且不创建数据库文件或缓存目录。`--key ""` 仍先按空口令退出码 2 拒绝。

#### Scenario: 全命令面密钥可用

- **GIVEN** `new --key pw` 创建的加密库含表与数据
- **WHEN** 分别以 `--key pw` 执行主命令 SELECT、`schema`、`dump`、`import`、`stats`、`sample`、`profile`
- **THEN** 全部命令正常完成，行为与明文库同名命令一致

#### Scenario: RTSQL_KEY 与 --key 等效及优先级

- **GIVEN** 加密库（密钥 `pw`）
- **WHEN** 仅设 `RTSQL_KEY=pw` 执行 SELECT；再同时设 `RTSQL_KEY=wrong` 与 `--key pw` 执行 SELECT
- **THEN** 前者成功（env 等效）；后者成功（`--key` 覆盖 env）

#### Scenario: 退出码 5 产生路径

- **GIVEN** CLI 退出码枚举（0/1/2/3/4/5）
- **WHEN** 以错误密钥打开加密库
- **THEN** 退出码 5，stderr 输出 `invalid key` 语义消息；用法错误（空密钥）仍为退出码 2

#### Scenario: dump→restore 静态加密迁移

- **GIVEN** 明文库含数据
- **WHEN** `dump` 明文库 → `restore --key pw` 到新路径
- **THEN** 目标库为加密库（头 flags=bit0），行集与源库一致；反向（加密源 → 明文 restore）同理可用

#### Scenario: 密码文件打开加密库

- **GIVEN** 密码 `pw` 创建的加密库，密码文件的内容是 `pw` 加一个换行
- **WHEN** 以 `--password-file` 执行主命令 SELECT、`schema` 和 `checkpoint`
- **THEN** 三条命令都成功，退出码 0

#### Scenario: 密码文件高于环境变量且 --key 高于密码文件

- **GIVEN** 加密库的密码是 `pw`
- **WHEN** `RTSQL_KEY=wrong` 且密码文件内容为 `pw` 时执行 SELECT；再以 `--key pw` 搭配一个不存在的 `--password-file` 路径执行 SELECT
- **THEN** 前者成功；后者成功，且不因为密码文件不存在而失败

#### Scenario: 空通道不落到缓存或下一条

- **GIVEN** 加密库已有有效派生密钥缓存，且另有一个内容为正确密码的密码文件
- **WHEN** 分别使用 `--key ""`、空密码文件、以及未给上述两个参数时的 `RTSQL_KEY=""`
- **THEN** 三次都是退出码 2，缓存不被采用，命令不打开数据库

#### Scenario: 错误密码文件不改用缓存

- **GIVEN** 加密库已有有效缓存，密码文件的内容是 `wrong`
- **WHEN** 只带该 `--password-file` 执行 SELECT
- **THEN** 退出码 5，缓存文件的到期时间不变

#### Scenario: 密码文件缺失或标准输入

- **GIVEN** 一个加密库
- **WHEN** `--password-file` 指向不存在的路径；再把路径写成 `-` 且标准输入里有密码
- **THEN** 前者退出码 1；后者退出码 2，且标准输入中的字节不被当作密码

#### Scenario: 内存库拒绝密码文件

- **GIVEN** 没有同名数据库文件
- **WHEN** `rtsql :memory: "SELECT 1" --password-file <path>`，该路径可以不存在
- **THEN** 退出码 2，stderr 点名 `:memory:`，不创建数据库文件，也不创建缓存目录

## ADDED Requirements

### Requirement: 派生密钥限期缓存

CLI 在口令打开加密库成功之后 SHALL 把该次派生的 AES-256 密钥写入缓存。缓存文件 SHALL NOT 含有密码字节。缓存 SHALL 放在裸名数据库所用的同一基目录（`RTSQL_HOME`，未设置时为 `$HOME/.rtsql`）下的 `keys/` 中。Unix 上该目录的权限 SHALL 为仅所有者可进入（`0700`），缓存文件的权限 SHALL 为仅所有者可读写（`0600`）。一条缓存只对应数据库文件当时的规范路径；把文件复制到另一路径 SHALL NOT 使新路径免口令打开。

有效期 SHALL 为写入时的 Unix 秒加 900。只使用缓存完成的打开 SHALL NOT 改写该到期时间。到期时间不在未来、文件无法按缓存格式读取，或其中的盐与数据库头盐不一致时，这条缓存 SHALL NOT 用于打开。盐不一致或缓存不存在时，结果与没有缓存相同。缓存已过期且随后的无口令打开得到 `InvalidKey` 时，CLI 退出码 SHALL 为 5，stderr SHALL 含 `key cache expired`，并点名 `--key`、`--password-file` 与 `RTSQL_KEY`。盐一致但页认证失败时，结果仍是 `InvalidKey`，消息含 `decryption failed`，SHALL NOT 改写成过期。

普通口令打开在缓存写入失败时 SHALL 保持该命令原本的退出码，并在 stderr 写出含 `key cache` 的警告。明文库打开 SHALL NOT 创建缓存目录或缓存文件。`:memory:` SHALL NOT 读写缓存。`network` 服务 SHALL NOT 读写这条缓存。

`delete` 不开库。实删已经删掉主文件，且该规范路径存在缓存文件时，SHALL 删除该缓存文件。缓存文件不存在时，`delete` 的输出 SHALL 与没有缓存时相同。`--dry-run` 在缓存文件存在时 SHALL 报告它且 SHALL NOT 删除它。目标库因锁被拒绝时 SHALL NOT 删除缓存。

另一进程持有文件锁时，无论缓存有效还是已经过期，不带口令的打开 SHALL 得到 `DatabaseLocked`（CLI 退出码 4）。

#### Scenario: 有效期内第二次打开不需要口令

- **GIVEN** `--key pw` 已创建加密库并插入一行可识别文本，该次命令已退出
- **WHEN** 在 900 秒内不提供任何口令通道执行 SELECT
- **THEN** 退出码 0，该行仍在
- **AND** 缓存文件的字节中不包含 `pw`

#### Scenario: 命中缓存不顺延期限

- **GIVEN** 一条仍在有效期内的缓存，`key status` 能读到它的到期时间
- **WHEN** 不带口令打开成功后再执行 `key status`
- **THEN** 到期时间与打开前相同

#### Scenario: 过期后必须重新提供口令

- **GIVEN** 缓存文件存在，但其到期时间不是未来的 Unix 秒
- **WHEN** 不带口令打开该加密库
- **THEN** 退出码 5，stderr 含 `key cache expired`，并点名 `--key`
- **AND** 随后用正确 `--key` 打开成功

#### Scenario: 复制到新路径不能沿用缓存

- **GIVEN** 加密库在原路径已有有效缓存
- **WHEN** 把数据库文件复制到另一路径，并对新路径不带口令执行 SELECT；再对原路径不带口令执行 SELECT
- **THEN** 新路径退出码 5；原路径退出码 0

#### Scenario: 盐不一致时不使用缓存

- **GIVEN** 某路径已有有效缓存，随后该路径上的数据库文件被换成另一个盐不同的加密库
- **WHEN** 不带口令打开
- **THEN** 退出码 5，stderr 含 `invalid key`，且不含 `decryption failed`
- **AND** `key status` 的状态表示盐不匹配

#### Scenario: 明文库不产生缓存

- **GIVEN** 无密钥创建的明文库
- **WHEN** 不带口令执行 SELECT
- **THEN** 退出码 0，基目录下不存在该库的缓存文件

#### Scenario: 缓存写失败不改变打开结果

- **GIVEN** 加密库可以用 `--key pw` 打开，且 `keys` 路径被一个普通文件占住
- **WHEN** `--key pw` 执行 SELECT
- **THEN** 退出码 0，查询结果仍在，stderr 含 `key cache`

#### Scenario: 有缓存时锁冲突仍是退出码 4

- **GIVEN** 另一进程持有该加密库的文件锁，缓存有效或已经过期
- **WHEN** 本进程不带口令打开
- **THEN** 退出码 4，缓存文件仍在

#### Scenario: delete 去掉已有缓存

- **GIVEN** 加密库及其缓存文件都存在
- **WHEN** `delete --dry-run`，再执行 `delete`
- **THEN** dry-run 退出码 0，缓存文件仍在，输出提到该缓存文件
- **AND** 实删退出码 0，主文件、`.wal`、`.checkpoint` 和缓存文件都不存在
- **AND** 对一个没有缓存文件的库，`delete` 的输出行与本变更前一样，不额外增加缓存行

### Requirement: 密钥缓存子命令

CLI SHALL 提供 `key set <db>`、`key remove <db>` 和 `key status <db>`。数据库参数的解析与现有裸名、含 `/` 路径的规则相同。

`key set` SHALL 要求一条口令通道，SHALL NOT 把已有缓存当作口令。它 SHALL 打开数据库以核对口令。口令错误或目标是明文库时 SHALL 退出码 5，且不写入、不改写缓存。数据库不存在时 SHALL 退出码 1。成功时 SHALL 写入或覆盖该库的缓存，到期时间从这次成功认证重新计算为 900 秒，退出码 0，stdout 为空。缓存写入失败时 SHALL 退出码 1。

`key remove` SHALL NOT 要求口令，也 SHALL NOT 打开数据库。缓存文件被删除或不存在时都 SHALL 退出码 0。它 SHALL NOT 删除数据库文件。

`key status` SHALL NOT 要求口令。名称能够解析时 SHALL 退出码 0。输出 SHALL 使用与 `list` 相同的格式选择（全局 `--format`；终端上默认 table，非终端默认 json），且只含一行。列 SHALL 为数据库路径、缓存路径、状态、到期时间和盐是否匹配。状态 SHALL 区分有效、过期、不存在、盐不匹配和无法读取。任何格式的输出都 SHALL NOT 含有密码或派生密钥字节。数据库文件不存在时仍可查询该路径的缓存状态。

未启用 crypto feature 的构建中，这三个子命令 SHALL 退出码 1，并说明当前构建没有加密能力，且 SHALL NOT 创建缓存目录。

#### Scenario: set 之后可以免口令打开

- **GIVEN** 密码 `pw` 创建的加密库，其缓存已被删除
- **WHEN** `key set --key pw`，再不带口令执行 SELECT
- **THEN** 两次退出码都是 0
- **AND** `key status` 的状态为有效，到期时间在未来，输出中不包含 `pw`，也不包含 32 字节派生密钥的连续字节

#### Scenario: 错误口令或明文库不写缓存

- **GIVEN** 一个密码为 `pw` 的加密库，以及一个明文库
- **WHEN** 对加密库 `key set --key wrong`；对明文库 `key set --key pw`
- **THEN** 两次都是退出码 5
- **AND** 加密库原有缓存的到期时间不变；明文库没有缓存文件

#### Scenario: remove 之后必须重新提供口令

- **GIVEN** 加密库有有效缓存
- **WHEN** `key remove`，再不带口令执行 SELECT；对一个没有缓存的路径再次 `key remove`
- **THEN** `key remove` 两次都是退出码 0；不带口令的 SELECT 退出码 5
- **AND** 数据库文件仍在

#### Scenario: status 报告过期与缺失

- **GIVEN** 一条到期时间已不是未来的缓存，以及另一个没有缓存文件的数据库路径
- **WHEN** 分别执行 `key status`
- **THEN** 两次都是退出码 0；前者状态为过期，后者状态为不存在
