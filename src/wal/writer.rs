//! WAL 写入器
//!
//! 负责将 WAL 记录持久化到磁盘

#[cfg(feature = "crypto")]
use super::record::{wal_frame_aad, SEALED_FRAME_MAGIC, SEALED_FRAME_OVERHEAD};
use super::record::{WalError, WalRecord};
#[cfg(feature = "crypto")]
use crate::storage::crypto::{PageCipher, NONCE_SIZE};
use crate::storage::{consume_io_failpoint, IoFailPoint, IoFailPointSlot};
use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::task::spawn_blocking;

/// WAL 字节水位的默认阈值（MS26 T5，`wal-auto-checkpoint` R2）——16 MiB。
///
/// 提交边界按「自上次 checkpoint 以来的累计追加字节」判定是否触发，故该值
/// 远大于单批写入量即可覆盖常规短会话；长会话按需下调（见
/// [`WalWriter::set_checkpoint_bytes_threshold`]）。`0` 表示禁用自动触发。
pub const DEFAULT_CHECKPOINT_BYTES: u64 = 16 * 1024 * 1024;

/// T1（ISS90）测试支撑：批写盘故障注入（默认未武装、一次性消费，仅
/// `#[cfg(test)]` 内联测试可见）。
#[cfg(test)]
#[derive(Debug, Clone, Copy)]
pub(crate) enum TestBatchFault {
    /// 写完前 `records_before_failure` 条后注入写失败；`rollback_fails` 决定
    /// 回退是否也失败。
    FailAfter {
        records_before_failure: usize,
        rollback_fails: bool,
    },
}

/// WAL 写入器（追加写入 + fsync）
///
/// 持有单一持久文件句柄，全部 IO 操作经 `Arc<Mutex<File>>` 串行完成
pub struct WalWriter {
    // 路径仅用于重写截断时打开非 append 覆写句柄
    wal_path: PathBuf,
    file: Arc<Mutex<File>>,
    write_count: AtomicU64,
    /// MS26 T5：自上次 checkpoint 以来的累计追加字节（内存计数器，追加时
    /// 累加、checkpoint 步骤 9 归零）——`wal-auto-checkpoint` R1 要求不得
    /// 为水位判定引入每语句一次文件 `metadata()` 调用。
    bytes_appended: AtomicU64,
    /// MS26 T5：字节水位阈值；`0` 禁用自动 checkpoint。
    checkpoint_bytes_threshold: AtomicU64,
    /// MS33 Iter001（T2.1）：受控 I/O 失败开关单元——`Database` 打开时分发
    /// 同一单元（`open_with_io_failpoint`），未接线时保持空开关。
    io_failpoint: IoFailPointSlot,
    /// MS62 T2：WAL/位点配对锚（v2 头盐）。`None` = v1 库——不写身份帧、
    /// `rewrite_truncate` 不前置（行为面逐字节不变）。
    pair_id: Option<[u8; 32]>,
    /// 加密库打开时持有的页密钥。`None` 时帧字节与明文库相同。
    #[cfg(feature = "crypto")]
    cipher: Option<Arc<PageCipher>>,
    /// change 2026-12-06-committed-tombstone-recovery（D4）：未结束事务号集合
    /// ——Begin 帧已交给写盘路径、且没有终结帧成功落盘的事务。
    ///
    /// 它描述 WAL 文件自身的内容，与事务管理器的登记进度无关：事务的 Begin
    /// 帧只要在位点之前落盘，就一定在集合里；Begin 帧还在缓冲里的事务不在
    /// 集合里，它的 Begin 落在截断之后，不需要标记。写盘失败时集合只许多
    /// 算——多写的 Begin 标记无害（恢复按「有 Begin 无 Commit」识别未结束事
    /// 务）。
    ///
    /// 锁纪律（M13）：async 路径不持 `std::sync::Mutex` 跨 `.await`——临界
    /// 区只做集合增删，不含等待点。
    unfinished_tx_ids: Mutex<HashSet<u64>>,
    /// T1：测试批故障（`#[cfg(test)]` 一次性）。
    #[cfg(test)]
    test_batch_fault: Mutex<Option<TestBatchFault>>,
}

impl WalWriter {
    /// 本写入器的 WAL 文件路径（测试支撑路径键；仅测试构建的提交暂停点读取）。
    #[cfg(test)]
    pub(crate) fn wal_path(&self) -> &std::path::Path {
        &self.wal_path
    }

    /// 打开或创建 WAL 文件
    pub fn open(db_path: &std::path::Path) -> Result<Self, WalError> {
        Self::open_with_io_failpoint(db_path, Arc::new(Mutex::new(None)), None)
    }

    /// MS33 Iter001（T2.1）：内部构造变体——语义与 [`Self::open`] 逐字节
    /// 一致，仅注入 `Database` 持有的共享失败开关单元。MS62 T2：`pair_id`
    /// 为 v2 库的配对锚（v1 库传 `None`，不写身份帧）。
    pub(crate) fn open_with_io_failpoint(
        db_path: &std::path::Path,
        io_failpoint: IoFailPointSlot,
        pair_id: Option<[u8; 32]>,
    ) -> Result<Self, WalError> {
        Self::open_inner(
            db_path,
            io_failpoint,
            pair_id,
            #[cfg(feature = "crypto")]
            None,
        )
    }

    /// 单元测试用的无失败开关入口。生产路径用 [`Self::open_with_io_failpoint_and_cipher`]。
    #[cfg(all(feature = "crypto", test))]
    pub(crate) fn open_with_cipher(
        db_path: &std::path::Path,
        cipher: Option<Arc<PageCipher>>,
    ) -> Result<Self, WalError> {
        Self::open_with_io_failpoint_and_cipher(db_path, Arc::new(Mutex::new(None)), cipher, None)
    }

    /// 生产读写路径使用的入口：失败开关、页密钥与配对锚一起注入。
    #[cfg(feature = "crypto")]
    pub(crate) fn open_with_io_failpoint_and_cipher(
        db_path: &std::path::Path,
        io_failpoint: IoFailPointSlot,
        cipher: Option<Arc<PageCipher>>,
        pair_id: Option<[u8; 32]>,
    ) -> Result<Self, WalError> {
        Self::open_inner(db_path, io_failpoint, pair_id, cipher)
    }

    fn open_inner(
        db_path: &std::path::Path,
        io_failpoint: IoFailPointSlot,
        pair_id: Option<[u8; 32]>,
        #[cfg(feature = "crypto")] cipher: Option<Arc<PageCipher>>,
    ) -> Result<Self, WalError> {
        let wal_path = db_path.with_extension("wal");

        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .read(true)
            .open(&wal_path)
            .map_err(|e| WalError::IoError(e.to_string()))?;

        // MS62 T2：v2 库的 WAL 空初态追加身份帧（锚 = 头盐）。写入落在
        // 文件偏移 0（append 句柄写向末尾）；LSN = 偏移语义下即 0。不单独
        // fsync——空 WAL 崩溃丢失该帧时下次打开重写；半帧残缺由打开期
        // 残缺点名拒绝（不静默）。v1 锚为 `None` 不加任何字节。
        if let Some(pair_id) = pair_id {
            let wal_len = file
                .metadata()
                .map_err(|e| WalError::IoError(e.to_string()))?
                .len();
            if wal_len == 0 {
                let frame = identity_frame_bytes(
                    pair_id,
                    #[cfg(feature = "crypto")]
                    cipher.as_deref(),
                );
                (&file)
                    .write_all(&frame)
                    .map_err(|e| WalError::IoError(e.to_string()))?;
            }
        }

        Ok(Self {
            file: Arc::new(Mutex::new(file)),
            wal_path,
            write_count: AtomicU64::new(0),
            bytes_appended: AtomicU64::new(0),
            checkpoint_bytes_threshold: AtomicU64::new(DEFAULT_CHECKPOINT_BYTES),
            io_failpoint,
            pair_id,
            #[cfg(feature = "crypto")]
            cipher,
            unfinished_tx_ids: Mutex::new(HashSet::new()),
            #[cfg(test)]
            test_batch_fault: Mutex::new(None),
        })
    }

    /// 一条记录的落盘长度。带密钥时比 `serialize_with_lsn` 多 41 字节。
    pub(crate) fn framed_len(&self, plain_len: u64) -> u64 {
        #[cfg(feature = "crypto")]
        if self.cipher.is_some() {
            return plain_len + SEALED_FRAME_OVERHEAD;
        }
        plain_len
    }

    /// 写入 WAL 记录（异步包装）
    pub async fn write_record(&self, record: WalRecord) -> Result<u64, WalError> {
        // change 2026-12-06-committed-tombstone-recovery（D4）：未结束事务集合
        // 的维护。Begin 帧交给写盘路径时记入——不管这一帧最终是否写成功（集
        // 合只许多算）；终结帧在写成功之后才移出。
        let begin_tx_id = match &record {
            WalRecord::BeginTxn { tx_id } => Some(*tx_id),
            _ => None,
        };
        let finish_tx_id = match &record {
            WalRecord::Commit { tx_id, .. }
            | WalRecord::CommitTxn { tx_id, .. }
            | WalRecord::Abort { tx_id }
            | WalRecord::AbortTxn { tx_id } => Some(*tx_id),
            _ => None,
        };
        if let Some(tx_id) = begin_tx_id {
            self.unfinished_tx_ids.lock().unwrap().insert(tx_id);
        }

        let inner = record.serialize();
        let file = Arc::clone(&self.file);
        #[cfg(feature = "crypto")]
        let cipher = self.cipher.clone();

        let (lsn, frame_len) = spawn_blocking(move || {
            let mut file = file.lock().unwrap();

            // Seek to end to get correct LSN
            file.seek(SeekFrom::End(0))
                .map_err(|e| WalError::IoError(e.to_string()))?;

            let lsn = file
                .stream_position()
                .map_err(|e| WalError::IoError(e.to_string()))?;

            #[cfg(feature = "crypto")]
            let buf = if let Some(cipher) = cipher.as_deref() {
                seal_wal_frame(cipher, lsn, &inner)
            } else {
                inner
            };
            #[cfg(not(feature = "crypto"))]
            let buf = inner;
            let frame_len = buf.len() as u64;

            file.write_all(&buf)
                .map_err(|e| WalError::IoError(e.to_string()))?;

            Ok((lsn, frame_len))
        })
        .await
        .map_err(|e| WalError::IoError(e.to_string()))??;

        // D4：终结帧成功落盘后才把事务号移出「未结束」集合。写失败时提前
        // 返回——事务号留在集合里，集合只许多算，多写的 Begin 标记无害。
        if let Some(tx_id) = finish_tx_id {
            self.unfinished_tx_ids.lock().unwrap().remove(&tx_id);
        }
        self.write_count.fetch_add(1, Ordering::SeqCst);
        self.bytes_appended.fetch_add(frame_len, Ordering::SeqCst);
        Ok(lsn)
    }

    /// 未结束事务号列表（change 2026-12-06-committed-tombstone-recovery，D4）
    ///
    /// 集合内容见字段说明。checkpoint 用它在位点之后补写 Begin 标记，使未结
    /// 束事务在 WAL 截断后仍可被恢复识别（恢复按「有 Begin 无 Commit」把它
    /// 归入已知未提交）。
    pub fn unfinished_tx_ids(&self) -> Vec<u64> {
        let mut ids: Vec<u64> = self
            .unfinished_tx_ids
            .lock()
            .unwrap()
            .iter()
            .copied()
            .collect();
        ids.sort_unstable();
        ids
    }

    /// fsync WAL 文件
    pub async fn fsync(&self) -> Result<(), WalError> {
        // MS33 Iter001（T2.1）：armed 的 WalFsync 在 sync_all 之前消费——
        // 注入失败不触碰 WAL 文件。全库唯一生产调用点是 checkpoint 步骤 3；
        // 组提交走 `write_batch` 内部的 sync_all，不经过本方法。
        if consume_io_failpoint(&self.io_failpoint, IoFailPoint::WalFsync) {
            return Err(WalError::IoError("injected io failure (wal fsync)".into()));
        }
        let file = Arc::clone(&self.file);

        spawn_blocking(move || {
            let file = file.lock().unwrap();

            file.sync_all()
                .map_err(|e| WalError::IoError(e.to_string()))?;
            Ok(())
        })
        .await
        .map_err(|e| WalError::IoError(e.to_string()))?
    }

    /// 截断 WAL 文件到指定 LSN
    pub async fn truncate_to(&self, lsn: u64) -> Result<(), WalError> {
        let file = Arc::clone(&self.file);

        spawn_blocking(move || {
            let file = file.lock().unwrap();

            file.set_len(lsn)
                .map_err(|e| WalError::IoError(e.to_string()))?;

            Ok(())
        })
        .await
        .map_err(|e| WalError::IoError(e.to_string()))?
    }

    /// 重写截断：保留 `[lsn..end)` 后缀并移到文件偏移 0，WAL 物理缩短
    ///
    /// 用于 checkpoint：位点之前的记录已由刷脏页覆盖，可物理丢弃；
    /// 后缀按原字节保留（embedded LSN 语义不变）。
    /// MS62 T2：v2 库在偏移 0 前置身份帧（后缀原样不动），保证重写产物
    /// 首字节仍是身份帧——打开期首帧配对校验在 checkpoint 后依旧成立。
    /// 全程持有 writer 文件互斥（单次临界区），防止与并发追加交错。
    /// 覆写头部必须用独立非 append 句柄——持有句柄以 O_APPEND 打开，
    /// write 恒定落在文件末尾，无法覆写头部；也不得 temp+rename（rename 后
    /// 持有 FD 指向旧 inode，后续 WAL 写全部丢失）。
    pub async fn rewrite_truncate(&self, lsn: u64) -> Result<u64, WalError> {
        let file = Arc::clone(&self.file);
        let wal_path = self.wal_path.clone();
        let identity = self.pair_id.map(|pair_id| {
            identity_frame_bytes(
                pair_id,
                #[cfg(feature = "crypto")]
                self.cipher.as_deref(),
            )
        });

        spawn_blocking(move || {
            let mut file = file.lock().unwrap();

            let end = file
                .seek(SeekFrom::End(0))
                .map_err(|e| WalError::IoError(e.to_string()))?;
            let suffix_len = end.saturating_sub(lsn);

            let mut suffix = vec![0u8; suffix_len as usize];
            file.seek(SeekFrom::Start(lsn))
                .map_err(|e| WalError::IoError(e.to_string()))?;
            file.read_exact(&mut suffix)
                .map_err(|e| WalError::IoError(e.to_string()))?;

            let identity_len = identity.as_ref().map_or(0, |frame| frame.len() as u64);
            let mut rewrite = OpenOptions::new()
                .write(true)
                .open(&wal_path)
                .map_err(|e| WalError::IoError(e.to_string()))?;
            rewrite
                .seek(SeekFrom::Start(0))
                .map_err(|e| WalError::IoError(e.to_string()))?;
            if let Some(frame) = &identity {
                rewrite
                    .write_all(frame)
                    .map_err(|e| WalError::IoError(e.to_string()))?;
            }
            rewrite
                .write_all(&suffix)
                .map_err(|e| WalError::IoError(e.to_string()))?;
            rewrite
                .set_len(identity_len + suffix_len)
                .map_err(|e| WalError::IoError(e.to_string()))?;
            rewrite
                .sync_all()
                .map_err(|e| WalError::IoError(e.to_string()))?;

            Ok(suffix_len)
        })
        .await
        .map_err(|e| WalError::IoError(e.to_string()))?
    }

    pub fn get_write_count(&self) -> u64 {
        self.write_count.load(Ordering::SeqCst)
    }

    /// MS26 T5（`wal-auto-checkpoint` R2）：字节水位阈值；`0` 禁用自动触发。
    pub fn checkpoint_bytes_threshold(&self) -> u64 {
        self.checkpoint_bytes_threshold.load(Ordering::SeqCst)
    }

    /// 设置字节水位阈值（`0` 禁用自动 checkpoint）。`&self` 即可调用——
    /// 阈值经 `Arc<WalWriter>` 共享，库内与 CLI 均在打开后下发。
    pub fn set_checkpoint_bytes_threshold(&self, bytes: u64) {
        self.checkpoint_bytes_threshold
            .store(bytes, Ordering::SeqCst);
    }

    /// 自上次 checkpoint 以来的累计追加字节（MS26 T5）。
    pub fn bytes_appended(&self) -> u64 {
        self.bytes_appended.load(Ordering::SeqCst)
    }

    /// 重置字节水位计数（与 `reset_write_count` 同位由 checkpoint 步骤 9 调用）。
    pub fn reset_bytes_appended(&self) {
        self.bytes_appended.store(0, Ordering::SeqCst);
    }

    /// 重置写入计数（checkpoint 后调用）
    pub fn reset_write_count(&self) {
        self.write_count.store(0, Ordering::SeqCst);
    }

    pub async fn get_current_lsn(&self) -> Result<u64, WalError> {
        let file = Arc::clone(&self.file);

        spawn_blocking(move || {
            let file = file.lock().unwrap();

            let len = file
                .metadata()
                .map_err(|e| WalError::IoError(e.to_string()))?
                .len();

            Ok(len)
        })
        .await
        .map_err(|e| WalError::IoError(e.to_string()))?
    }

    /// T1：测试批故障武装（一次性消费）。
    #[cfg(test)]
    pub(crate) fn arm_test_batch_fault(&self, fault: TestBatchFault) {
        *self.test_batch_fault.lock().unwrap() = Some(fault);
    }

    /// 批量写入 WAL 记录（带 LSN + CRC32）
    ///
    /// 遍历 records，对每条调用 serialize_with_lsn(lsn) → write_all
    /// 最后一次性 fsync
    ///
    /// T1（ISS90）：失败分类与批回退——在文件锁内记录批前偏移；写/同步
    /// 失败时尝试 `set_len(base_offset)` + `sync_all()` 回退到批前。可证明
    /// 批字节未持久（写前失败或回退+同步成功）→ `WalError::IoError` 确定
    /// 失败；无法证明（回退/同步失败、任务异常）→ `WalError::WriteOutcomeUnknown`。
    pub async fn write_batch(&self, records: Vec<(u64, WalRecord)>) -> Result<(), WalError> {
        // change 2026-12-06-committed-tombstone-recovery（D4）：批内的 Begin 帧
        // 在交给写盘路径时记入；终结帧的移除延后到整批成功之后——整批返回错误
        // 时批内的终结记录都不移出（集合只许多算）。
        let mut batch_finish_tx_ids: Vec<u64> = Vec::new();
        {
            let mut unfinished = self.unfinished_tx_ids.lock().unwrap();
            for (_, record) in &records {
                match record {
                    WalRecord::BeginTxn { tx_id } => {
                        unfinished.insert(*tx_id);
                    }
                    WalRecord::Commit { tx_id, .. }
                    | WalRecord::CommitTxn { tx_id, .. }
                    | WalRecord::Abort { tx_id }
                    | WalRecord::AbortTxn { tx_id } => {
                        batch_finish_tx_ids.push(*tx_id);
                    }
                    _ => {}
                }
            }
        }
        let file = Arc::clone(&self.file);
        let count = records.len() as u64;
        // T5（change ms60-cross-file-commit Iteration 001 / Cycle 000）：共享
        // 失败开关单元进入批量写入闭包——armed 的 `WalFsync` 在任何字节写入
        // 之前消费：整批失败、零字节落盘（一次消费语义同
        // `storage::consume_io_failpoint`）。失败记录真缺席是 S10「决议后
        // 参与者刷盘失败 → 恢复补提交」自愈分支可达的前提。生产路径无人
        // arm，注入面默认惰性（MS33 T2.1 先例）。
        let io_failpoint = Arc::clone(&self.io_failpoint);
        #[cfg(test)]
        let test_fault = self.test_batch_fault.lock().unwrap().take();
        #[cfg(feature = "crypto")]
        let cipher = self.cipher.clone();

        let appended = spawn_blocking(move || -> Result<u64, WalError> {
            if consume_io_failpoint(&io_failpoint, IoFailPoint::WalFsync) {
                return Err(WalError::IoError("injected io failure (wal fsync)".into()));
            }
            if consume_io_failpoint(&io_failpoint, IoFailPoint::WalOutcomeUnknown) {
                return Err(WalError::WriteOutcomeUnknown(
                    "injected write outcome unknown (wal batch)".into(),
                ));
            }
            let mut file = file.lock().unwrap();
            let base_offset = file
                .metadata()
                .map_err(|e| WalError::IoError(e.to_string()))?
                .len();
            let mut appended = 0u64;
            let mut failure: Option<String> = None;

            for (_index, (lsn, record)) in records.iter().enumerate() {
                #[cfg(test)]
                if let Some(TestBatchFault::FailAfter {
                    records_before_failure, ..
                }) = test_fault
                {
                    if _index == records_before_failure {
                        failure = Some("injected partial batch write failure".to_string());
                        break;
                    }
                }
                let inner = record.serialize_with_lsn(*lsn);
                #[cfg(feature = "crypto")]
                let buf = if let Some(cipher) = cipher.as_deref() {
                    seal_wal_frame(cipher, *lsn, &inner)
                } else {
                    inner
                };
                #[cfg(not(feature = "crypto"))]
                let buf = inner;
                if let Err(e) = file.write_all(&buf) {
                    failure = Some(e.to_string());
                    break;
                }
                appended += buf.len() as u64;
            }
            if failure.is_none() {
                if let Err(e) = file.sync_all() {
                    failure = Some(e.to_string());
                }
            }

            match failure {
                Some(detail) => {
                    let rollback_fails = {
                        #[cfg(test)]
                        {
                            matches!(
                                test_fault,
                                Some(TestBatchFault::FailAfter {
                                    rollback_fails: true,
                                    ..
                                })
                            )
                        }
                        #[cfg(not(test))]
                        {
                            false
                        }
                    };
                    if rollback_fails {
                        return Err(WalError::WriteOutcomeUnknown(format!(
                            "{detail}; rollback to offset {base_offset} failed: injected rollback failure"
                        )));
                    }
                    match file.set_len(base_offset).and_then(|_| file.sync_all()) {
                        Ok(()) => Err(WalError::IoError(detail)),
                        Err(rollback_err) => Err(WalError::WriteOutcomeUnknown(format!(
                            "{detail}; rollback to offset {base_offset} failed: {rollback_err}"
                        ))),
                    }
                }
                None => Ok(appended),
            }
        })
        .await
        .map_err(|e| {
            WalError::WriteOutcomeUnknown(format!("write_batch task join failed: {e}"))
        })??;

        // D4：整批成功落盘后，批内的终结记录把事务号移出「未结束」集合。
        {
            let mut unfinished = self.unfinished_tx_ids.lock().unwrap();
            for tx_id in &batch_finish_tx_ids {
                unfinished.remove(tx_id);
            }
        }
        self.write_count.fetch_add(count, Ordering::SeqCst);
        // 批内求和后一次原子累加（避免逐帧原子操作）；口径与 `write_record`
        // 同源——该批各帧序列化长度之和。
        self.bytes_appended.fetch_add(appended, Ordering::SeqCst);
        Ok(())
    }
}

/// 信封 `0xE1 | LSN u64 LE | nonce 12 | body_len u32 LE | body`。
/// `body` 是 GCM 输出（密文 + tag），AAD 绑定写入时的文件起始偏移。
#[cfg(feature = "crypto")]
fn seal_wal_frame(cipher: &PageCipher, lsn: u64, inner: &[u8]) -> Vec<u8> {
    let sealed = cipher.seal(&wal_frame_aad(lsn), inner);
    let nonce = &sealed[..NONCE_SIZE];
    let body = &sealed[NONCE_SIZE..];
    let mut frame = Vec::with_capacity(inner.len() + SEALED_FRAME_OVERHEAD as usize);
    frame.push(SEALED_FRAME_MAGIC);
    frame.extend_from_slice(&lsn.to_le_bytes());
    frame.extend_from_slice(nonce);
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(body);
    debug_assert_eq!(
        frame.len() as u64,
        inner.len() as u64 + SEALED_FRAME_OVERHEAD
    );
    frame
}

/// MS62 T2：身份帧字节（明文或密封）。帧格式 `[lsn=0][0x0D][32][锚][crc]`
/// 不变；加密库经同一信封密封（内层 LSN = 信封 LSN = 0，AAD 绑定偏移 0——
/// 身份帧恒居文件首，`rewrite_truncate` 后亦然）。
#[allow(unused_variables)]
fn identity_frame_bytes(
    pair_id: [u8; 32],
    #[cfg(feature = "crypto")] cipher: Option<&PageCipher>,
) -> Vec<u8> {
    let inner = WalRecord::DbIdentity { pair_id }.serialize_with_lsn(0);
    #[cfg(feature = "crypto")]
    if let Some(cipher) = cipher {
        return seal_wal_frame(cipher, 0, &inner);
    }
    inner
}

#[cfg(test)]
mod tests {
    use super::{TestBatchFault, WalWriter};
    use crate::storage::RowId;
    use crate::wal::reader::WalReader;
    use crate::wal::record::{WalError, WalRecord};
    use std::sync::Arc;
    use tempfile::NamedTempFile;

    const SECRET: &[u8] = b"sidecar-secret-row";

    fn secret_insert() -> WalRecord {
        WalRecord::Insert {
            tx_id: 7,
            table_name: "sidecar".into(),
            row_id: RowId::new(1, 0),
            tuple_data: SECRET.to_vec(),
        }
    }

    #[cfg(feature = "crypto")]
    fn contains_secret(bytes: &[u8]) -> bool {
        bytes.windows(SECRET.len()).any(|window| window == SECRET)
    }

    #[cfg(feature = "crypto")]
    #[tokio::test]
    async fn sealed_frame_hides_payload_and_legacy_frame_still_parses() {
        use crate::storage::crypto::PageCipher;

        let cipher = Arc::new(PageCipher::new([9u8; 32]));
        let record = secret_insert();

        let sealed_db = NamedTempFile::new().unwrap();
        let sealed_writer =
            WalWriter::open_with_cipher(sealed_db.path(), Some(Arc::clone(&cipher))).unwrap();
        sealed_writer
            .write_batch(vec![(0, record.clone())])
            .await
            .unwrap();
        drop(sealed_writer);

        let sealed_wal = sealed_db.path().with_extension("wal");
        let sealed_bytes = std::fs::read(&sealed_wal).unwrap();
        assert!(
            !contains_secret(&sealed_bytes),
            "sealed wal must not contain the row text"
        );

        let mut reader =
            WalReader::open_with_cipher(&sealed_wal, Some(Arc::clone(&cipher))).unwrap();
        assert_eq!(
            reader.read_next_with_lsn().unwrap(),
            Some((0, record.clone()))
        );

        let plain_db = NamedTempFile::new().unwrap();
        let plain_writer = WalWriter::open(plain_db.path()).unwrap();
        plain_writer
            .write_batch(vec![(0, record.clone())])
            .await
            .unwrap();
        let plain_wal = plain_db.path().with_extension("wal");
        let plain_bytes = std::fs::read(&plain_wal).unwrap();
        assert!(
            contains_secret(&plain_bytes),
            "plaintext wal must still contain the row text"
        );

        let sealed_len = sealed_bytes.len() as u64;
        let append_writer = WalWriter::open(sealed_db.path()).unwrap();
        append_writer
            .write_batch(vec![(sealed_len, record.clone())])
            .await
            .unwrap();
        let mixed = std::fs::read(&sealed_wal).unwrap();
        assert!(contains_secret(&mixed));

        assert_eq!(
            reader.read_next_with_lsn().unwrap(),
            Some((sealed_len, record))
        );
    }

    #[tokio::test]
    async fn plaintext_append_frame_bytes_unchanged() {
        let db = NamedTempFile::new().unwrap();
        let writer = WalWriter::open(db.path()).unwrap();
        let record = secret_insert();
        let lsn = 0u64;
        writer
            .write_batch(vec![(lsn, record.clone())])
            .await
            .unwrap();
        let bytes = std::fs::read(db.path().with_extension("wal")).unwrap();
        assert_eq!(bytes, record.serialize_with_lsn(lsn));
    }

    /// change ms60-cross-file-commit Iteration 001 / Cycle 000（T3）：组协议
    /// 记录的密封帧 roundtrip——沿
    /// `sealed_frame_hides_payload_and_legacy_frame_still_parses` 夹具形态。
    #[cfg(feature = "crypto")]
    #[tokio::test]
    async fn sealed_group_records_roundtrip_with_cipher() {
        use crate::storage::crypto::PageCipher;
        use crate::wal::record::GroupVerdict;

        let cipher = Arc::new(PageCipher::new([7u8; 32]));
        let prepare = WalRecord::GroupPrepare {
            tx_id: 42,
            group_id: 7,
            primary_path: "/tmp/primary.db".into(),
        };
        let decision = WalRecord::GroupDecision {
            group_id: 7,
            verdict: GroupVerdict::Commit,
            participants: vec![42, 43],
            timestamp: 1234,
        };

        let db = NamedTempFile::new().unwrap();
        let writer = WalWriter::open_with_cipher(db.path(), Some(Arc::clone(&cipher))).unwrap();
        let lsn1 = 0u64;
        let lsn2 = prepare.serialize_with_lsn(lsn1).len() as u64;
        writer
            .write_batch(vec![(lsn1, prepare.clone()), (lsn2, decision.clone())])
            .await
            .unwrap();
        drop(writer);

        let mut reader =
            WalReader::open_with_cipher(&db.path().with_extension("wal"), Some(cipher)).unwrap();
        assert_eq!(
            reader.read_next_with_lsn().unwrap(),
            Some((lsn1, prepare.clone()))
        );
        assert_eq!(
            reader.read_next_with_lsn().unwrap(),
            Some((lsn2, decision.clone()))
        );
        assert_eq!(reader.read_next_with_lsn().unwrap(), None);
    }

    /// T1（ISS90）：`write_batch` 失败分类——写前失败/部分写后回滚成功
    /// 归为确定失败（`WalError::IoError`，文件回到批前偏移），部分写后
    /// 回滚失败与注入未知归为 `WalError::WriteOutcomeUnknown`。
    #[tokio::test]
    async fn write_batch_known_absent_vs_unknown_classification() {
        use crate::storage::IoFailPoint;

        // 1) 写前失败：`WalFsync` 整批零字节失败 → 确定失败，WAL 仍空。
        let db = NamedTempFile::new().unwrap();
        let slot = Arc::new(std::sync::Mutex::new(Some(IoFailPoint::WalFsync)));
        let writer = WalWriter::open_with_io_failpoint(db.path(), slot, None).unwrap();
        let err = writer
            .write_batch(vec![(0, WalRecord::BeginTxn { tx_id: 1 })])
            .await
            .expect_err("armed WalFsync must fail the batch");
        assert!(
            matches!(&err, WalError::IoError(msg) if msg.contains("injected io failure (wal fsync)")),
            "pre-write failure must be a known IoError, got {err:?}"
        );
        let wal_path = db.path().with_extension("wal");
        assert_eq!(
            std::fs::metadata(&wal_path).unwrap().len(),
            0,
            "pre-write failure must leave zero bytes in the WAL"
        );

        // 2) 部分写后回滚成功：批内第二条写失败 → set_len+sync 成功，
        //    确定失败、文件回到批前长度且只保留既有批前记录。
        let db = NamedTempFile::new().unwrap();
        let writer = WalWriter::open(db.path()).unwrap();
        let seed = WalRecord::BeginTxn { tx_id: 9 };
        writer.write_batch(vec![(0, seed.clone())]).await.unwrap();
        let wal_path = db.path().with_extension("wal");
        let base_len = std::fs::metadata(&wal_path).unwrap().len();
        let first = WalRecord::BeginTxn { tx_id: 10 };
        let second = WalRecord::CommitTxn {
            tx_id: 10,
            timestamp: 0,
        };
        let second_lsn = base_len + first.serialize_with_lsn(base_len).len() as u64;
        writer.arm_test_batch_fault(TestBatchFault::FailAfter {
            records_before_failure: 1,
            rollback_fails: false,
        });
        let err = writer
            .write_batch(vec![(base_len, first), (second_lsn, second)])
            .await
            .expect_err("partial write must fail the batch");
        assert!(
            matches!(err, WalError::IoError(_)),
            "rollback+sync success must classify as known IoError, got {err:?}"
        );
        assert_eq!(
            std::fs::metadata(&wal_path).unwrap().len(),
            base_len,
            "rollback must truncate back to the batch-start offset"
        );
        let records = WalReader::open(&wal_path).unwrap().read_all().unwrap();
        assert_eq!(records, vec![seed], "no partial frame may remain readable");

        // 3) 部分写后回滚失败：无法证明批字节缺席 → `WriteOutcomeUnknown`。
        let db = NamedTempFile::new().unwrap();
        let writer = WalWriter::open(db.path()).unwrap();
        let first = WalRecord::BeginTxn { tx_id: 21 };
        let second = WalRecord::CommitTxn {
            tx_id: 21,
            timestamp: 0,
        };
        let second_lsn = first.serialize_with_lsn(0).len() as u64;
        writer.arm_test_batch_fault(TestBatchFault::FailAfter {
            records_before_failure: 1,
            rollback_fails: true,
        });
        let err = writer
            .write_batch(vec![(0, first), (second_lsn, second)])
            .await
            .expect_err("partial write must fail the batch");
        assert!(
            matches!(err, WalError::WriteOutcomeUnknown(_)),
            "failed rollback must classify as WriteOutcomeUnknown, got {err:?}"
        );

        // 4) 注入未知：一次性 `WalOutcomeUnknown` → `WriteOutcomeUnknown`。
        let db = NamedTempFile::new().unwrap();
        let slot = Arc::new(std::sync::Mutex::new(Some(IoFailPoint::WalOutcomeUnknown)));
        let writer = WalWriter::open_with_io_failpoint(db.path(), slot, None).unwrap();
        let err = writer
            .write_batch(vec![(0, WalRecord::BeginTxn { tx_id: 31 })])
            .await
            .expect_err("armed WalOutcomeUnknown must fail the batch");
        assert!(
            matches!(err, WalError::WriteOutcomeUnknown(_)),
            "injected unknown must classify as WriteOutcomeUnknown, got {err:?}"
        );
    }
}
