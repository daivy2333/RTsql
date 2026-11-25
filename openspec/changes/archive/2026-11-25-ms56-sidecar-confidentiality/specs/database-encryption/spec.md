## MODIFIED Requirements

### Requirement: 加密库磁盘格式

数据库文件 SHALL 以格式头 flags bit0（`FLAG_ENCRYPTED`）区分明文库与加密库。加密库的页存储 SHALL 采用扩展步长记录：页 N 的文件偏移为 `64 + N × 4124`，每条记录为 `12B nonce | 4096B 密文 | 16B GCM tag`（AES-256-GCM，AAD = page_id u64 LE，nonce 每次写入经 OS 随机源新生成）。明文库偏移公式 `64 + N × 4096` 与记录形态 SHALL 保持逐字节不变。页加密 transform SHALL 仍封装在 `FileStorage` 页读写路径。`AsyncStorage` trait、BufferPool、页格式层与执行器 SHALL NOT 感知页密文或伴生文件密文。WAL 帧和 checkpoint 位点的密封在各自的读写路径完成，不进入执行器，也不改变主文件页记录布局。加密库文件长度扣除头后 SHALL 为 4124 整除，违反复用 `PageSizeMismatch`。`free_page` 的零页写入 SHALL 经同一加密写路径（无明文旁路）。

#### Scenario: 加密库页记录落盘形态

- **GIVEN** `--key pw` 创建的加密库（含 catalog 页与至少一页数据）
- **WHEN** 以 4124 步长裸读任一页记录
- **THEN** 记录长 4124B，内容不与任何明文页镜像匹配（nonce/tag 随机性），页数据以 `64 + N × 4124` 定位可解密读回

#### Scenario: 页加解密往返与 AAD 绑定

- **GIVEN** 任一 4096B 页镜像与派生密钥
- **WHEN** `encrypt_page(page_id, page)` 后以同 page_id `decrypt_page`
- **THEN** 得到逐字节相同页镜像；将密文记录放置到另一 page_id 位置解密 SHALL 认证失败（AAD 换页防护）

#### Scenario: 加密库页数与步长校验

- **GIVEN** 一个加密头 + 非 4124 整除数据区长度的文件
- **WHEN** 带正确密钥打开
- **THEN** 返回 `PageSizeMismatch`（expected 携带 4124）；4124 整除的加密库 `page_count()` 语义与明文库一致

## REMOVED Requirements

### Requirement: 明文库零回归与已知限制

**Reason**: 加密库新写入的 `.wal` 帧和 `.checkpoint` 位点改为密封后，「加密范围仅覆盖主库文件、伴生文件保持明文」不再成立。明文库字节兼容、错钥面和不设打开耗时阈值仍然有效，分别由本增量的新增要求承担。
**Migration**: 明文库行为见「明文库伴生文件保持明文」。加密库伴生文件见「加密库 WAL 帧密封」和「加密库 checkpoint 位点密封」。打开耗时不设阈值、不建 bench。

## ADDED Requirements

### Requirement: 明文库伴生文件保持明文

无密钥打开的明文库，其 `.wal` 帧字节和 `.checkpoint` 位点字节 SHALL 与本变更前一致。明文库 SHALL NOT 写入密封 WAL 帧或 56 字节密封位点。明文库全链路（CRUD、恢复、checkpoint、锁、信号停机）除本变更明确列出的加密库行为外 SHALL 保持。无密钥打开 SHALL 仍委托到带空密钥的打开路径。本变更 SHALL NOT 为打开耗时新增阈值断言或 bench 目标。

#### Scenario: 明文库日志仍含行文本

- **GIVEN** 无密钥创建的明文库
- **WHEN** 插入一行可识别文本，并在 checkpoint 截断 WAL 之前读取 `.wal`
- **THEN** 该文本出现在 `.wal` 字节中
- **AND** 帧布局仍是现有的带 LSN 与 CRC 的帧，或 checkpoint 标记所使用的现有 type+len+data 帧

#### Scenario: 明文库位点仍是 24 字节

- **GIVEN** 无密钥创建并写入过数据的明文库
- **WHEN** `close` 或 checkpoint 写回位点
- **THEN** `.checkpoint` 长度为 24 字节，内容为 LSN、时间戳、事务水位三个小端 u64

#### Scenario: 打开耗时不设阈值

- **GIVEN** 本变更的测试与 bench 目标
- **WHEN** 运行这些测试
- **THEN** 不存在以打开耗时阈值为通过条件的断言，也不新增加密对比 bench

### Requirement: 加密库 WAL 帧密封

加密库新追加的每个 WAL 帧 SHALL 写成密封信封：`0xE1 | 8 字节小端 LSN | 12 字节 nonce | u32 小端 body 长度 | body`。这里的 LSN SHALL 是该信封写入时的文件起始偏移，并随字节一起被 checkpoint 原样搬移。body SHALL 是同一 AES-256 密钥对「该记录在明文库中会追加的那一段帧字节」做 AES-256-GCM 的输出，其中含 16 字节 tag。nonce SHALL 每次写入从操作系统随机源新生成。附加认证数据 SHALL 绑定固定域分隔和信封内这份 LSN，SHALL NOT 绑定搬移之后的新文件偏移。解密后的字节 SHALL 再按现有明文帧规则解析。带 LSN 与 CRC 的内层帧，其 LSN SHALL 与信封 LSN 相同，不同则恢复失败。

加密库已存在的明文 WAL 帧 SHALL 仍按现有规则解析和重放。同一文件中的每一帧按自己的开头分派：`0xE1` 走密封，其他字节走现有明文规则。打开加密库时 SHALL NOT 为了消除旧明文帧而重写整个 `.wal`。checkpoint 既有的按文件偏移截取后缀并原样搬回文件头的行为 SHALL 保持，搬移时不解密再加密；搬移后的密封帧 SHALL 仍能通过认证。

自上次 checkpoint 以来计入自动 checkpoint 水位的字节数 SHALL 使用帧的落盘长度。密封帧按其信封长度计入。

#### Scenario: 新帧不含行文本且能重放

- **GIVEN** 正确密钥创建的加密库
- **WHEN** 插入一行可识别文本，在 `close` 截断 WAL 之前读取 `.wal`，再用同一密钥重开并查询
- **THEN** `.wal` 字节中不包含该文本
- **AND** 重开后该行仍在

#### Scenario: 旧明文帧仍可重放

- **GIVEN** 加密库的 `.wal` 里仍是本变更前写下的明文帧，且这些帧含已提交行
- **WHEN** 用正确密钥打开
- **THEN** 已提交行可查询
- **AND** 打开之后新提交的帧以 `0xE1` 信封追加

#### Scenario: 密封帧认证失败则打开失败

- **GIVEN** 加密库含至少一帧密封 WAL 记录，密钥正确
- **WHEN** 翻转该帧 body 的 1 个字节后打开
- **THEN** 打开失败
- **AND** 错误不是 `InvalidKey`，CLI 退出码为 1
- **AND** 该帧不被当成明文帧重放

### Requirement: 加密库 checkpoint 位点密封

加密库新写入的 `.checkpoint` SHALL 为 56 字节：`RTs1 | 12 字节 nonce | 24 字节密文 | 16 字节 tag`。这 24 字节明文 SHALL 仍是 LSN、时间戳、事务水位三个小端 u64。nonce SHALL 每次写入从操作系统随机源新生成。附加认证数据 SHALL 使用与 WAL 帧不同的固定域分隔。密钥 SHALL 是打开主文件时已经派生的那一个 AES-256 密钥，SHALL NOT 再执行一次 Argon2id。

读取规则 SHALL 为：

- 文件不存在，或长度小于 16 字节：没有可用位点，从头重放。
- 长度大于或等于 16 字节、以 `RTs1` 开头、且长度不是 56：没有可用位点，从头重放；SHALL NOT 把文件前 24 字节解成 LSN。
- 长度恰好 56 且以 `RTs1` 开头：用派生密钥认证并解密。认证失败时恢复失败，SHALL NOT 退化为从头重放，也 SHALL NOT 返回 `InvalidKey`。
- 其他长度大于或等于 16 的文件：保持现有明文位点读取。16 至 23 字节没有事务水位；大于或等于 24 字节时使用前 24 字节。

#### Scenario: 新位点不是 24 字节明文

- **GIVEN** 正确密钥创建并写入过数据的加密库
- **WHEN** `close` 或 checkpoint 写回位点
- **THEN** `.checkpoint` 长度为 56 字节且以 `RTs1` 开头
- **AND** 用同一密钥重开后，已提交行仍在

#### Scenario: 旧 16 字节和 24 字节位点仍可读

- **GIVEN** 加密库的 `.checkpoint` 是 16 字节（LSN 与时间戳）或 24 字节（再加事务水位）的现有明文位点
- **WHEN** 用正确密钥打开
- **THEN** 恢复使用该位点里的 LSN 过滤 WAL 前缀
- **AND** 24 字节位点中的事务水位仍参与恢复后的事务号推进

#### Scenario: 半截密封位点从头重放

- **GIVEN** `.checkpoint` 以 `RTs1` 开头，长度大于或等于 16 且不等于 56，或者文件短于 16 字节
- **WHEN** 用正确密钥恢复
- **THEN** 恢复从 WAL 头重放已提交记录
- **AND** 不把该文件的前 24 字节当作位点

#### Scenario: 完整密封位点认证失败

- **GIVEN** `.checkpoint` 是 56 字节且以 `RTs1` 开头，密钥正确
- **WHEN** 翻转密文或 tag 的 1 个字节后打开
- **THEN** 打开失败，错误不是 `InvalidKey`，CLI 退出码为 1

### Requirement: 错钥仍先于伴生文件恢复

打开加密库时，缺钥、明文库带钥，以及错误密钥导致的页认证失败，SHALL 仍返回 `InvalidKey`。CLI 退出码 SHALL 仍为 5。锁冲突 SHALL 仍先于密钥错误，退出码 4。

读写打开 SHALL 在页认证成功之后才读取 `.wal` 做恢复。因此错误密钥在读写打开上 SHALL 因页认证失败返回，而不是因密封 WAL 认证失败返回。

只读打开仍 SHALL 在任何页写入和重放之前判断 WAL 是否仅含 checkpoint 标记。若此时密封帧认证失败，SHALL 再用主文件页认证区分原因：页认证失败则返回 `InvalidKey`；页认证成功则返回恢复失败，退出码 1。只读打开 SHALL NOT 重放 WAL。

#### Scenario: 读写打开的错钥仍是退出码 5

- **GIVEN** 密钥 `pw` 创建的加密库，伴生文件可以是密封的，也可以仍是变更前的明文
- **WHEN** 以密钥 `wrong` 读写打开并触达页读取
- **THEN** 返回 `InvalidKey`，CLI 退出码 5，stderr 含 `decryption failed`

#### Scenario: 只读打开的错钥不因密封 WAL 变成退出码 1

- **GIVEN** 加密库已经 `close`，`.wal` 中的标记是密封帧，密钥为 `pw`
- **WHEN** 以密钥 `wrong` 只读打开
- **THEN** 返回 `InvalidKey`，CLI 退出码 5

#### Scenario: 只读打开干净的加密库

- **GIVEN** 加密库已 `close`，`.wal` 只含密封的 checkpoint 标记
- **WHEN** 以正确密钥只读打开并查询已提交行
- **THEN** 查询成功
- **AND** 不重放、不改写 `.wal` 和 `.checkpoint`

#### Scenario: 只读打开拒绝未重放的密封数据帧

- **GIVEN** 加密库的 `.wal` 含尚未 checkpoint 的密封数据帧
- **WHEN** 以正确密钥只读打开
- **THEN** 打开被拒绝，且不执行重放

#### Scenario: 锁冲突仍先于密钥错误

- **GIVEN** 另一进程持有该加密库的文件锁
- **WHEN** 本进程带正确密钥或不带密钥打开
- **THEN** 得到 `DatabaseLocked`，CLI 退出码 4
