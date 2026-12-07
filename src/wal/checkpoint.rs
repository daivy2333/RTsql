//! Checkpoint 管理器
//!
//! 负责定期创建检查点，截断 WAL

use super::{WalError, WalRecord, WalWriter};
use crate::storage::BufferPool;
#[cfg(feature = "crypto")]
use crate::storage::crypto::PageCipher;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// 密封位点魔数。恰好 56 字节（v1）或 88 字节（v2）且以此开头的文件才走认证。
const SITE_MAGIC: &[u8] = b"RTs1";
/// v1：`RTs1` + nonce(12) + 密文(24) + tag(16)
const SEALED_SITE_LEN: u64 = 56;
/// MS62 T3 v2：`RTs1` + nonce(12) + 密文(56) + tag(16)——明文含盐 32B 锚。
const SEALED_SITE_LEN_V2: u64 = 88;
/// MS62 T3 v2：明文位点 56B = `[盐 32][lsn 8][ts 8][watermark 8]`。
const PLAIN_SITE_LEN_V2: u64 = 56;
#[cfg(feature = "crypto")]
const SITE_AAD: &[u8] = b"rtsql.checkpoint.site.v1";
/// MS62 T3 v2 密封位点的 AAD 代际（v1 位点继续用 `SITE_AAD`）。
#[cfg(feature = "crypto")]
const SITE_AAD_V2: &[u8] = b"rtsql.checkpoint.site.v2";

/// MS62 T3：读取到的位点及其配对锚。v1 位点（16/24B 明文、56B 密封）的
/// 锚为 `None`——对 v2 库构成「外来位点」拒绝依据，对 v1 库无意义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AnchoredSite {
    pub site: CheckpointSite,
    pub pair_anchor: Option<[u8; 32]>,
}

/// Checkpoint 管理器（位点读写 + 刷脏页 + 截断 WAL）
pub struct CheckpointManager {
    checkpoint_path: PathBuf,
    wal_writer: Arc<WalWriter>,
    buffer_pool: Arc<BufferPool>,
    /// T2（change 2026-10-04-external-review-gaps D2）：打开时 WAL 是否曾含
    /// 事务记录（恢复会话收敛标志，来自 `RecoveryResult.wal_had_tx_records`）。
    /// 该形态视同未决工作参与零工作判定——无论恢复重放是否实际发生 redo，
    /// 本会话 close()/checkpoint() SHALL 执行完整 checkpoint 截断 WAL。
    pending_wal_at_open: bool,
    /// 打开主文件时已经派生的那把密钥。`None` 时位点仍是 24 字节明文。
    #[cfg(feature = "crypto")]
    cipher: Option<Arc<PageCipher>>,
    /// MS62 T3：v2 库的位点配对锚（头盐）。`None` = v1 库——位点保持
    /// 24B 明文 / 56B 密封 v1 格式（行为面逐字节不变）。
    pair_anchor: Option<[u8; 32]>,
}

/// Checkpoint 位点（MS17-T02 Iter002，design D8：24B = lsn + timestamp + tx watermark）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckpointSite {
    pub lsn: u64,
    pub timestamp: u64,
    /// 位点写入时（LSN 捕获之后）读取的事务分配器水位；16B 旧格式位点为 `None`
    pub tx_watermark: Option<u64>,
}

struct LoadedSite {
    /// 文件实际长度。分类用这个值，不用读取返回的字节数。
    len: u64,
    prefix: Vec<u8>,
}

fn site_io(err: std::io::Error) -> WalError {
    WalError::IoError(err.to_string())
}

/// 不存在或短于 16 字节返回 `Ok(None)`。否则返回实际长度和最多 88 字节的
/// 前缀（v2 密封位点全长）。
fn load_site(path: &std::path::Path) -> Result<Option<LoadedSite>, WalError> {
    if !path.exists() {
        return Ok(None);
    }
    let mut file = File::open(path).map_err(site_io)?;
    let len = file.metadata().map_err(site_io)?.len();
    if len < 16 {
        return Ok(None);
    }
    let to_read = std::cmp::min(len, SEALED_SITE_LEN_V2) as usize;
    let mut prefix = vec![0u8; to_read];
    file.read_exact(&mut prefix).map_err(site_io)?;
    Ok(Some(LoadedSite { len, prefix }))
}

fn parse_plain_site(bytes: &[u8]) -> CheckpointSite {
    let lsn = u64::from_le_bytes(bytes[..8].try_into().unwrap());
    let timestamp = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
    let tx_watermark = if bytes.len() >= 24 {
        Some(u64::from_le_bytes(bytes[16..24].try_into().unwrap()))
    } else {
        None
    };
    CheckpointSite {
        lsn,
        timestamp,
        tx_watermark,
    }
}

/// MS62 T3：长度前缀分派（不改变 16/24B v1 既有容忍面）——
/// - `RTs1` + 恰好 56：v1 密封位点（AAD v1，明文 24B，锚 None）；
/// - `RTs1` + 恰好 88：v2 密封位点（AAD v2，明文 56B 含锚）；
/// - `RTs1` + 其他长度：撕裂/异物 → `Ok(None)`（既有语义）；
/// - 无魔数 + 恰好 56：v2 明文位点（锚 = 前 32B）；
/// - 其余明文：v1 容忍（16–23B 无水位，≥24B 只用前 24B），锚 None。
fn decode_loaded(
    loaded: LoadedSite,
    unseal: impl FnOnce(bool, &[u8]) -> Result<AnchoredSite, WalError>,
) -> Result<Option<AnchoredSite>, WalError> {
    if loaded.prefix.starts_with(SITE_MAGIC) {
        if loaded.len == SEALED_SITE_LEN {
            return unseal(false, &loaded.prefix[SITE_MAGIC.len()..]).map(Some);
        }
        if loaded.len == SEALED_SITE_LEN_V2 {
            return unseal(true, &loaded.prefix[SITE_MAGIC.len()..]).map(Some);
        }
        return Ok(None);
    }
    if loaded.len == PLAIN_SITE_LEN_V2 {
        let mut pair_anchor = [0u8; 32];
        pair_anchor.copy_from_slice(&loaded.prefix[..32]);
        return Ok(Some(AnchoredSite {
            site: parse_plain_site(&loaded.prefix[32..56]),
            pair_anchor: Some(pair_anchor),
        }));
    }
    let plain_len = std::cmp::min(loaded.prefix.len(), 24);
    Ok(Some(AnchoredSite {
        site: parse_plain_site(&loaded.prefix[..plain_len]),
        pair_anchor: None,
    }))
}

fn reject_sealed_site(_: bool, _: &[u8]) -> Result<AnchoredSite, WalError> {
    Err(WalError::AuthFailed)
}

/// 读取位点文件（带锚）。等价于不带 cipher 的读取。
///
/// 不存在或短于 16 字节：`Ok(None)`。以 `RTs1` 开头、长度不少于 16 且不是
/// 56/88：`Ok(None)`。恰好 56（v1）或 88（v2）字节且以 `RTs1` 开头：
/// `AuthFailed`（这里没有 cipher）。其余不少于 16 字节的文件按明文。
pub(crate) fn read_site_file_anchored(
    path: &std::path::Path,
) -> Result<Option<AnchoredSite>, WalError> {
    match load_site(path)? {
        Some(loaded) => decode_loaded(loaded, reject_sealed_site),
        None => Ok(None),
    }
}

/// 读取位点文件。等价于不带 cipher 的读取（丢弃锚，兼容既有消费面）。
/// crypto 构建的生产消费面走 [`read_site_file_with_cipher`]——本函数只在
/// no-crypto 构建与测试中可达。
#[cfg(any(not(feature = "crypto"), test))]
pub(crate) fn read_site_file(path: &std::path::Path) -> Result<Option<CheckpointSite>, WalError> {
    Ok(read_site_file_anchored(path)?.map(|anchored| anchored.site))
}

/// 带打开时那把密钥的位点读取（带锚）。`cipher` 为 `None` 时与
/// [`read_site_file_anchored`] 相同。`RTs1` 恰好 56/88 字节时：没有 cipher、
/// 认证失败、或明文宽度不符，都是 `AuthFailed`，不是 `Ok(None)`。有密钥时
/// 不回落到不带密钥的明文解析。
#[cfg(feature = "crypto")]
pub(crate) fn read_site_file_anchored_with_cipher(
    path: &std::path::Path,
    cipher: Option<Arc<PageCipher>>,
) -> Result<Option<AnchoredSite>, WalError> {
    let Some(cipher) = cipher else {
        return read_site_file_anchored(path);
    };
    let Some(loaded) = load_site(path)? else {
        return Ok(None);
    };
    decode_loaded(loaded, |v2, body| unseal_site(&cipher, v2, body))
}

/// 带打开时那把密钥的位点读取（丢弃锚，兼容既有消费面）。
#[cfg(feature = "crypto")]
pub(crate) fn read_site_file_with_cipher(
    path: &std::path::Path,
    cipher: Option<Arc<PageCipher>>,
) -> Result<Option<CheckpointSite>, WalError> {
    Ok(read_site_file_anchored_with_cipher(path, cipher)?.map(|anchored| anchored.site))
}

#[cfg(feature = "crypto")]
fn unseal_site(
    cipher: &PageCipher,
    v2: bool,
    body: &[u8],
) -> Result<AnchoredSite, WalError> {
    let aad: &[u8] = if v2 { SITE_AAD_V2 } else { SITE_AAD };
    let plain = cipher
        .unseal(aad, body)
        .map_err(|_| WalError::AuthFailed)?;
    if v2 {
        // 明文 56B = [盐 32][lsn 8][ts 8][watermark 8]
        if plain.len() != 56 {
            return Err(WalError::AuthFailed);
        }
        let mut pair_anchor = [0u8; 32];
        pair_anchor.copy_from_slice(&plain[..32]);
        Ok(AnchoredSite {
            site: parse_plain_site(&plain[32..56]),
            pair_anchor: Some(pair_anchor),
        })
    } else {
        if plain.len() != 24 {
            return Err(WalError::AuthFailed);
        }
        Ok(AnchoredSite {
            site: parse_plain_site(&plain),
            pair_anchor: None,
        })
    }
}

impl CheckpointManager {
    /// 创建 CheckpointManager
    ///
    /// T2（change 2026-10-04-external-review-gaps D2）：`pending_wal_at_open`
    /// 取自恢复结果 `RecoveryResult.wal_had_tx_records`——打开时 WAL 曾含
    /// 事务记录的会话（含零 redo 形态）不触发零工作跳过。无恢复上下文的
    /// 直接构造（单测等）传 `false`，语义与既有一致。
    pub fn new(
        db_path: &std::path::Path,
        wal_writer: Arc<WalWriter>,
        buffer_pool: Arc<BufferPool>,
        pending_wal_at_open: bool,
        pair_anchor: Option<[u8; 32]>,
    ) -> Self {
        #[cfg(feature = "crypto")]
        {
            Self::new_with_cipher(
                db_path,
                wal_writer,
                buffer_pool,
                pending_wal_at_open,
                None,
                pair_anchor,
            )
        }
        #[cfg(not(feature = "crypto"))]
        {
            let checkpoint_path = db_path.with_extension("checkpoint");
            Self {
                checkpoint_path,
                wal_writer,
                buffer_pool,
                pending_wal_at_open,
                pair_anchor,
            }
        }
    }

    /// 与 [`Self::new`] 相同，并保存打开主文件时已经派生的密钥。
    /// `cipher` 为 `None` 时写入仍是明文。MS62 T3：`pair_anchor` 为 v2 库
    /// 的位点配对锚；`None`（v1 库）保持 v1 位点字节面。
    #[cfg(feature = "crypto")]
    pub(crate) fn new_with_cipher(
        db_path: &std::path::Path,
        wal_writer: Arc<WalWriter>,
        buffer_pool: Arc<BufferPool>,
        pending_wal_at_open: bool,
        cipher: Option<Arc<PageCipher>>,
        pair_anchor: Option<[u8; 32]>,
    ) -> Self {
        let checkpoint_path = db_path.with_extension("checkpoint");
        Self {
            checkpoint_path,
            wal_writer,
            buffer_pool,
            pending_wal_at_open,
            cipher,
            pair_anchor,
        }
    }

    /// T2（change 2026-10-04-external-review-gaps D2）：打开时 WAL 是否曾含
    /// 事务记录。CLI checkpoint 命令的消息两形态取样消费该标志——零工作
    /// 取样必须 AND `!pending`，否则恢复后状态误报 "no pending work"。
    pub fn pending_wal_at_open(&self) -> bool {
        self.pending_wal_at_open
    }

    /// 读取 checkpoint 位点
    /// 返回位点或 None（无位点文件）
    pub fn read_checkpoint_site(&self) -> Result<Option<CheckpointSite>, WalError> {
        #[cfg(feature = "crypto")]
        {
            read_site_file_with_cipher(&self.checkpoint_path, self.cipher.clone())
        }
        #[cfg(not(feature = "crypto"))]
        {
            read_site_file(&self.checkpoint_path)
        }
    }

    /// 写入 checkpoint 位点。
    ///
    /// MS62 T3：v2 库（`pair_anchor` 为 `Some`）的位点携带配对锚——明文
    /// 56B = `[盐 32][lsn 8][timestamp 8][tx_watermark 8]`；有 cipher 时
    /// 以这 56B 为明文密封：`RTs1` + seal 输出（AAD
    /// `rtsql.checkpoint.site.v2`），共 88 字节。
    ///
    /// v1 库（`pair_anchor` 为 `None`）保持既有字节面：没有 cipher 时 24
    /// 字节（三个小端 u64）；有 cipher 时 `RTs1` + 24 字节 seal 输出
    /// （AAD `rtsql.checkpoint.site.v1`），共 56 字节。
    ///
    /// 步骤 5 和步骤 8 都调用本函数。
    ///
    /// MS17-T02 Iter002（design D8）：水位 MUST 在 LSN 捕获之后读取
    /// （见 [`CheckpointManager::checkpoint`]），保证位点前缀内一切
    /// Begin 的 tx id ≤ 水位，重开侧 max(WAL 观测, 水位) 不漏观测。
    pub fn write_checkpoint_site(
        &self,
        lsn: u64,
        timestamp: u64,
        tx_watermark: u64,
    ) -> Result<(), WalError> {
        let mut plain = Vec::with_capacity(56);
        if let Some(anchor) = self.pair_anchor {
            plain.extend_from_slice(&anchor);
        }
        plain.extend_from_slice(&lsn.to_le_bytes());
        plain.extend_from_slice(&timestamp.to_le_bytes());
        plain.extend_from_slice(&tx_watermark.to_le_bytes());
        debug_assert_eq!(plain.len(), if self.pair_anchor.is_some() { 56 } else { 24 });

        #[cfg(feature = "crypto")]
        let bytes = if let Some(cipher) = &self.cipher {
            let aad: &[u8] = if self.pair_anchor.is_some() {
                SITE_AAD_V2
            } else {
                SITE_AAD
            };
            let sealed = cipher.seal(aad, &plain);
            let mut out = Vec::with_capacity(SITE_MAGIC.len() + sealed.len());
            out.extend_from_slice(SITE_MAGIC);
            out.extend_from_slice(&sealed);
            out
        } else {
            plain
        };
        #[cfg(not(feature = "crypto"))]
        let bytes = plain;

        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&self.checkpoint_path)
            .map_err(site_io)?;

        file.write_all(&bytes).map_err(site_io)?;
        file.sync_all().map_err(site_io)?;

        Ok(())
    }

    /// 执行 checkpoint（刷脏页 → 写位点 → 重写截断 WAL）
    ///
    /// 崩溃窗口次序保证：
    /// - 位点先于截断写入：截断前崩溃按 `≥ lsn` 过滤重放，无丢无重；
    /// - 截断后位点置 0：此后恢复对已缩短文件全量重放；
    /// - 截断中崩溃留下部分/旧尾部字节 → 解析错误 → 恢复显式失败（不静默丢）。
    ///
    /// change 2026-12-06-committed-tombstone-recovery（D4）：未结束事务的 Begin
    /// 标记。九步的第 2.5 步（第 2 步刷页之后、第 3 步 fsync 之前）在位点之后
    /// 为每个未结束事务补写一条 `BeginTxn` 记录——用途是让恢复按「有
    /// Begin 无 Commit」识别未结束事务，中和它的落盘版本并重建索引。零工作早
    /// 退不写标记。
    ///
    /// MS18-T01: zero-work skip. When nothing is pending — no WAL record
    /// appended since the last checkpoint (`get_write_count() == 0`) and no
    /// dirty buffer-pool page — the whole checkpoint is a no-op: no page
    /// flush, no site write, no WAL rewrite/truncate, return `Ok(0)`. The
    /// disk is already in the checkpoint-clean state this method would
    /// produce, so "close persists everything" is unchanged: pending work
    /// (DML records, DDL dirty pages, crash-recovery replayed pages) always
    /// takes the full nine-step path byte for byte.
    ///
    /// The WAL side reads the in-memory append counter rather than the file
    /// length on purpose: step 6 below appends a Checkpoint marker record
    /// and step 7 keeps it, so a checkpointed WAL is never empty and a
    /// length probe is permanently false. DDL writes no WAL record at all,
    /// which is why the dirty-page probe is a required second condition —
    /// without it a schema-only session would skip and lose its DDL.
    ///
    /// Returns the captured LSN of a full checkpoint, or `0` for a zero-work
    /// skip (no LSN captured, no site written).
    ///
    /// MS17-T02 Iter002（design D8 健全性关键）：`tx_watermark` 闭包在本
    /// 方法内、步骤 1 LSN 捕获**之后**调用——位点前缀内（offset < lsn）落盘
    /// Begin 的事务，其 id 分配先于 Begin 写入、Begin 写入先于 LSN 捕获，
    /// 故 id ≤ 此处读取的水位；水位之后分配的事务其 Begin 必落
    /// offset ≥ lsn → 重放尾部观测覆盖。任意崩溃点
    /// max(WAL 观测, 位点水位) ≥ 一切已分配历史 id。禁止水位经调用前
    /// 捕获的参数传入（LSN 之前读取会漏观测「读取与 LSN 捕获之间分配且
    /// Begin 落前缀」的 id）。
    pub async fn checkpoint(&self, tx_watermark: impl Fn() -> u64) -> Result<u64, WalError> {
        // 0. MS18-T01 零工作跳过：WAL 无追加且池无脏页时整体无操作。
        //    磁盘已处于本方法将产生的 checkpoint-clean 态，九步全为无谓 I/O
        //    （位点 fsync + WAL 重写截断）。任一条件非空 → 全量路径逐字节不变。
        //    T2（change 2026-10-04-external-review-gaps D2）：打开时 WAL 曾含
        //    事务记录的恢复会话（含零 redo 形态）视同未决工作——该形态
        //    SHALL NOT 触发零工作早退，本会话 close()/checkpoint() 执行完整
        //    checkpoint 截断 WAL，check/--readonly 随之收敛。
        if !self.pending_wal_at_open
            && self.wal_writer.get_write_count() == 0
            && !self.buffer_pool.has_dirty_pages()
        {
            // MS35（`free-page-lifecycle` R3）：零工作早退也要提升已完成的
            // 释放——此刻磁盘已处于 checkpoint-clean 态（没有任何未刷出的
            // 页）⇒ 已发出的锚点写都已落盘 ⇒ 该批释放在崩溃边界上成立 ⇒
            // 其页变为可分配。否则它们要等到下一次全量 checkpoint 才可分配，
            // 而释放早已持久化。
            let release_limit = self.buffer_pool.storage().release_completion_limit();
            self.buffer_pool
                .storage()
                .promote_free_releases(release_limit);
            return Ok(0);
        }

        // 1. 获取当前 WAL LSN（文件字节偏移）
        let lsn = self.wal_writer.get_current_lsn().await?;

        // 1b. LSN 捕获之后读取分配器水位（D8，健全性关键——见方法 doc）
        let watermark = tx_watermark();

        // 2. 刷所有脏页：位点前缀的页效果全部落盘
        //
        //    MS35（`free-page-lifecycle` R3）：释放的持久化判定挂在这里。
        //    刷盘**开始前**取样释放完成编号——样本覆盖的释放，其锚点写
        //    必在本次刷盘前发出（否则释放未完成、编号未推进），因此这次
        //    刷盘必然把锚点写落盘 ⇒ 该批释放在崩溃边界上成立 ⇒ 提升。
        //    刷盘失败 ⇒ 锚点写可能永远没有落盘 ⇒ 丢弃（不提升），磁盘上
        //    这些页仍归旧主人，重开时按持久目录重建判成空闲。
        let release_limit = self.buffer_pool.storage().release_completion_limit();
        match self.buffer_pool.flush_all().await {
            Ok(()) => {
                self.buffer_pool
                    .storage()
                    .promote_free_releases(release_limit);
            }
            Err(e) => {
                self.buffer_pool
                    .storage()
                    .discard_free_releases(release_limit);
                return Err(WalError::IoError(e.to_string()));
            }
        }

        // 2.5 (change 2026-12-06-committed-tombstone-recovery，D4)：为未结束
        //     事务在位点之后补写 Begin 标记。位点之前的 WAL 记录会被第 7 步
        //     重写截断丢弃——未结束事务（Begin 已落盘、没有终结记录）的 Begin
        //     因此消失，重开后恢复无从判定它没有结束。标记写在第 1 步捕获的
        //     lsn 之后，偏移不小于位点，截断后保留；恢复按「有 Begin 无
        //     Commit」把它归入已知未提交，中和它的落盘版本并重建索引。
        //     写失败按 `?` 返回，与第 6 步同类。零工作早退不写标记
        //     （早退要求自上次 checkpoint 以来没有 WAL 追加，上次写下的标记
        //     仍在 WAL 里）。
        for tx_id in self.wal_writer.unfinished_tx_ids() {
            self.wal_writer
                .write_record(WalRecord::BeginTxn { tx_id })
                .await?;
        }

        // 3. fsync WAL：位点之前的记录持久
        self.wal_writer.fsync().await?;

        // 4. 获取时间戳
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| WalError::IoError(e.to_string()))?
            .as_secs();

        // 5. 先写有效位点（语义 = 重放 ≥ lsn），携带分配器水位
        self.write_checkpoint_site(lsn, timestamp, watermark)?;

        // 6. 追加 checkpoint WAL 记录
        let record = WalRecord::Checkpoint { lsn, timestamp };
        self.wal_writer.write_record(record).await?;

        // 7. 重写截断：保留 [lsn..end)（含本 Checkpoint 记录），WAL 物理缩短
        self.wal_writer.rewrite_truncate(lsn).await?;

        // 8. 截断后位点置 0（语义 = 重放全部；新写入从文件头重新按偏移编 LSN），
        //    同一水位随位点落盘——截断后残余 WAL 无 id 历史，水位即恢复唯一来源
        let timestamp2 = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| WalError::IoError(e.to_string()))?
            .as_secs();
        self.write_checkpoint_site(0, timestamp2, watermark)?;

        // 9. 重置写入计数
        self.wal_writer.reset_write_count();
        // 9b. 重置字节水位计数（MS26 T5，`wal-auto-checkpoint` R1）——与
        //     9 同位：水位语义是「自上次 checkpoint 以来的累计追加字节」，
        //     故归零点必须与物理回落同处。步骤 6 的 Checkpoint 标记字节随之
        //     一并归零，不会跨 checkpoint 累积放大。
        self.wal_writer.reset_bytes_appended();

        Ok(lsn)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{BufferPool, FileStorage, Page, PageId};
    use tempfile::tempdir;

    fn manager_for(db_path: &std::path::Path) -> CheckpointManager {
        let wal_writer = Arc::new(WalWriter::open(db_path).unwrap());
        let storage = FileStorage::open(db_path).unwrap();
        let buffer_pool = Arc::new(BufferPool::new(10, Arc::new(storage)).unwrap());
        CheckpointManager::new(db_path, wal_writer, buffer_pool, false, None)
    }

    /// ms07-rest-tx-checkpoint-pushdown「Checkpoint 零工作跳过」：WAL 无追加
    /// 且池无脏页时早退——返回 0 且不产生位点文件。
    #[tokio::test]
    async fn zero_work_checkpoint_returns_zero_without_site() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("zero.db");
        let manager = manager_for(&db_path);

        assert_eq!(manager.wal_writer.get_write_count(), 0);
        assert!(!manager.buffer_pool.has_dirty_pages());

        assert_eq!(manager.checkpoint(|| 0).await.unwrap(), 0);
        assert!(
            !manager.checkpoint_path.exists(),
            "零工作跳过不得创建位点文件"
        );

        // 谓词一侧非空（WAL 有追加）→ 全量路径，位点落盘。
        manager
            .wal_writer
            .write_record(WalRecord::Checkpoint {
                lsn: 0,
                timestamp: 0,
            })
            .await
            .unwrap();
        assert!(manager.checkpoint(|| 0).await.unwrap() > 0);
        assert!(manager.checkpoint_path.exists());
    }

    /// ms07-rest-tx-checkpoint-pushdown：谓词的池侧条件——页被置脏时不得跳过
    /// （DDL 不写 WAL，纯 schema 会话依赖刷脏页持久化）。
    #[tokio::test]
    async fn dirty_pool_checkpoint_keeps_full_path() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("dirty.db");
        let manager = manager_for(&db_path);

        assert_eq!(manager.wal_writer.get_write_count(), 0);
        manager
            .buffer_pool
            .storage()
            .write_page(PageId(0), &Page::new(PageId(0)))
            .await
            .unwrap();
        let guard = manager.buffer_pool.get_page(PageId(0)).await.unwrap();
        guard.mark_dirty();
        drop(guard);

        assert!(manager.buffer_pool.has_dirty_pages(), "置脏后探测必须为真");
        assert!(!manager.checkpoint_path.exists());

        manager.checkpoint(|| 0).await.unwrap();

        // 全量路径的可见后果：位点落盘 + 脏页被刷（探测转为假）。
        // 返回值在此夹具下同为 0——新库 WAL 长度为零，全量路径捕获的 LSN
        // 也是 0，故以文件与脏位判定，不以返回值判定。
        assert!(manager.checkpoint_path.exists());
        assert!(!manager.buffer_pool.has_dirty_pages());
    }

    /// transaction-isolation-levels S2（MS17-T02 Iter002）：24B 位点往返——
    /// write 携带水位，read 返回水位且 lsn/timestamp 不变。
    #[test]
    fn test_site_roundtrip_carries_watermark() {
        let dir = tempdir().unwrap();
        let manager = manager_for(&dir.path().join("site.db"));

        manager.write_checkpoint_site(1024, 1234567890, 42).unwrap();
        let site = manager.read_checkpoint_site().unwrap().unwrap();
        assert_eq!(
            site,
            CheckpointSite {
                lsn: 1024,
                timestamp: 1234567890,
                tx_watermark: Some(42),
            }
        );
    }

    /// transaction-isolation-levels S2：16B 旧格式位点按无水位读取
    /// （兼容读，lsn/timestamp 语义不变）。
    #[test]
    fn test_legacy_16b_site_reads_without_watermark() {
        let dir = tempdir().unwrap();
        let path = dir.path().with_extension("checkpoint");

        let mut buf = [0u8; 16];
        buf[..8].copy_from_slice(&777u64.to_le_bytes());
        buf[8..].copy_from_slice(&1234567890u64.to_le_bytes());
        std::fs::write(&path, buf).unwrap();

        let site = read_site_file(&path).unwrap().unwrap();
        assert_eq!(site.lsn, 777);
        assert_eq!(site.timestamp, 1234567890);
        assert_eq!(site.tx_watermark, None);
    }

    /// transaction-isolation-levels S2：不足 16B 位点无效（既有撕裂/短写
    /// 安全退化语义不变）。
    #[test]
    fn test_short_site_is_invalid() {
        let dir = tempdir().unwrap();
        let path = dir.path().with_extension("checkpoint");
        std::fs::write(&path, [0u8; 8]).unwrap();

        assert!(read_site_file(&path).unwrap().is_none());
    }

    #[cfg(feature = "crypto")]
    fn test_cipher() -> Arc<crate::storage::crypto::PageCipher> {
        use crate::storage::crypto::{derive_key, PageCipher};
        Arc::new(PageCipher::new(derive_key(
            b"password",
            &[7u8; 32],
            19456,
            2,
            1,
        )))
    }

    #[cfg(feature = "crypto")]
    fn manager_with_cipher(db_path: &std::path::Path) -> CheckpointManager {
        let wal_writer = Arc::new(WalWriter::open(db_path).unwrap());
        let storage = FileStorage::open(db_path).unwrap();
        let buffer_pool = Arc::new(BufferPool::new(10, Arc::new(storage)).unwrap());
        CheckpointManager::new_with_cipher(db_path, wal_writer, buffer_pool, false, Some(test_cipher()), None)
    }

    /// 带 cipher 的位点是 56 字节且以 `RTs1` 开头；半截魔数和短魔数不是位点；
    /// 56 字节全 0 仍按明文读前 24 字节。
    #[cfg(feature = "crypto")]
    #[test]
    fn sealed_site_roundtrip_and_torn_magic_is_none() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("site.db");
        let manager = manager_with_cipher(&db_path);

        manager
            .write_checkpoint_site(1024, 1234567890, 42)
            .unwrap();
        let bytes = std::fs::read(&manager.checkpoint_path).unwrap();
        assert_eq!(bytes.len(), 56);
        assert_eq!(&bytes[..4], b"RTs1");
        let site = manager.read_checkpoint_site().unwrap().unwrap();
        assert_eq!(
            site,
            CheckpointSite {
                lsn: 1024,
                timestamp: 1234567890,
                tx_watermark: Some(42),
            }
        );

        for len in [16usize, 24, 64] {
            let path = dir.path().join(format!("torn-{len}.checkpoint"));
            let mut buf = vec![0u8; len];
            buf[..4].copy_from_slice(b"RTs1");
            std::fs::write(&path, &buf).unwrap();
            assert!(
                read_site_file(&path).unwrap().is_none(),
                "{len}-byte RTs1 file must not yield a site"
            );
        }

        let short = dir.path().join("short-magic.checkpoint");
        let mut short_buf = vec![0u8; 10];
        short_buf[..4].copy_from_slice(b"RTs1");
        std::fs::write(&short, &short_buf).unwrap();
        assert!(read_site_file(&short).unwrap().is_none());

        let zeros = dir.path().join("zeros.checkpoint");
        std::fs::write(&zeros, [0u8; 56]).unwrap();
        let site = read_site_file(&zeros).unwrap().unwrap();
        assert_eq!(
            site,
            CheckpointSite {
                lsn: 0,
                timestamp: 0,
                tx_watermark: Some(0),
            }
        );
    }

    /// 完整的 56 字节 `RTs1` 文件被改 1 字节后，有 cipher 和无 cipher 的读取都是 `AuthFailed`。
    #[cfg(feature = "crypto")]
    #[test]
    fn sealed_site_auth_failure_is_auth_failed() {
        let cipher = test_cipher();
        let mut plain = [0u8; 24];
        plain[..8].copy_from_slice(&1024u64.to_le_bytes());
        plain[8..16].copy_from_slice(&1234567890u64.to_le_bytes());
        plain[16..].copy_from_slice(&42u64.to_le_bytes());
        let sealed = cipher.seal(b"rtsql.checkpoint.site.v1", &plain);
        let mut file = Vec::with_capacity(4 + sealed.len());
        file.extend_from_slice(b"RTs1");
        file.extend_from_slice(&sealed);
        assert_eq!(file.len(), 56);
        let last = file.len() - 1;
        file[last] ^= 0x01;

        let dir = tempdir().unwrap();
        let path = dir.path().join("tampered.checkpoint");
        std::fs::write(&path, &file).unwrap();

        let err = read_site_file_with_cipher(&path, Some(Arc::clone(&cipher))).unwrap_err();
        assert!(matches!(err, WalError::AuthFailed));
        let err = read_site_file(&path).unwrap_err();
        assert!(
            matches!(err, WalError::AuthFailed),
            "full sealed site without a cipher must be AuthFailed, got {err:?}"
        );
    }
}
