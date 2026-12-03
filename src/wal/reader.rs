//! WAL 读取器
//!
//! 负责从磁盘读取 WAL 记录
//! 支持旧格式 (type+len+data) 和新格式 (lsn+type+len+body+crc32)

#[cfg(feature = "crypto")]
use super::record::{wal_frame_aad, SEALED_FRAME_MAGIC};
use super::record::{WalError, WalRecord, WalRecordType};
#[cfg(feature = "crypto")]
use crate::storage::crypto::{PageCipher, NONCE_SIZE};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
#[cfg(feature = "crypto")]
use std::sync::Arc;

/// WAL 读取器
pub struct WalReader {
    file: File,
    wal_path: PathBuf,
    /// 加密库打开时持有的页密钥。`None` 时只走明文帧解析。
    #[cfg(feature = "crypto")]
    cipher: Option<Arc<PageCipher>>,
}

impl WalReader {
    /// 打开 WAL 文件进行读取
    pub fn open(wal_path: &Path) -> Result<Self, WalError> {
        let file = File::open(wal_path).map_err(|e| WalError::IoError(e.to_string()))?;
        Ok(Self {
            file,
            wal_path: wal_path.to_path_buf(),
            #[cfg(feature = "crypto")]
            cipher: None,
        })
    }

    /// 带页密钥打开。`None` 与 [`Self::open`] 的明文解析相同。
    #[cfg(feature = "crypto")]
    pub(crate) fn open_with_cipher(
        wal_path: &Path,
        cipher: Option<Arc<PageCipher>>,
    ) -> Result<Self, WalError> {
        let mut reader = Self::open(wal_path)?;
        reader.cipher = cipher;
        Ok(reader)
    }

    /// 读取下一条 WAL 记录
    ///
    /// 自动检测旧格式和新格式（带 LSN + CRC32）
    /// 返回 Ok(None) 表示已到达文件末尾
    pub fn read_next(&mut self) -> Result<Option<WalRecord>, WalError> {
        Ok(self.read_next_with_lsn()?.map(|(_lsn, record)| record))
    }

    /// 读取下一条 WAL 记录及其记录起始字节偏移
    ///
    /// 新格式返回记录内嵌的 LSN（即写入时的文件偏移）；
    /// 旧格式无内嵌 LSN，退化为读取时的文件偏移。
    ///
    /// 格式判别（逐帧无歧义）：新格式帧首字节是内嵌 LSN 的最低有效字节，
    /// 当文件偏移低字节落在合法 type 值域 (0x01-0x0E) 时，byte[0] 无法单独
    /// 判别格式——先按新格式解析并以 CRC32 为接受判据，失败则 seek 回帧首
    /// 按旧格式重试；两路皆败显式报错。非歧义偏移（byte[0] 非合法 type）
    /// 必为新格式。fix-batch-call-arg-and-drop-rewrite Iter001：值域注释随
    /// `ColumnNarrowingV2 = 0x0E` 追加同步（0x0D 先例）。
    pub fn read_next_with_lsn(&mut self) -> Result<Option<(u64, WalRecord)>, WalError> {
        let start = self
            .file
            .stream_position()
            .map_err(|e| WalError::IoError(e.to_string()))?;

        // 先尝试读取足够多的字节来判断格式
        let mut peek_buf = [0u8; 13]; // 至少 13 字节: lsn(8) + type(1) + len(4)
        let bytes_read = self
            .file
            .read(&mut peek_buf)
            .map_err(|e| WalError::IoError(e.to_string()))?;

        if bytes_read == 0 {
            return Ok(None); // 正常结束
        }

        #[cfg(feature = "crypto")]
        if self.cipher.is_some() && peek_buf[0] == SEALED_FRAME_MAGIC {
            return self.read_sealed_frame(&peek_buf, bytes_read).map(Some);
        }

        if bytes_read < 5 {
            return Err(WalError::IncompleteRecord);
        }

        let byte0_is_type = WalRecordType::try_from(peek_buf[0]).is_ok();

        if !byte0_is_type {
            // 非歧义偏移：必为新格式
            let (lsn, record) = self.read_new_format_frame(&peek_buf, bytes_read)?;
            return Ok(Some((lsn, record)));
        }

        // 歧义偏移：先按新格式解析（CRC 为接受判据）。
        // 新格式尝试的任何失败（EOF / CRC / 结构）都是回退信号，不向调用者传播
        if bytes_read >= 13 {
            if let Ok(pair) = self.read_new_format_frame(&peek_buf, bytes_read) {
                return Ok(Some(pair));
            }
            // seek 回 peek 之后的位点（peek_buf 仍持有帧首前缀），按旧格式重试
            self.file
                .seek(SeekFrom::Start(start + bytes_read as u64))
                .map_err(|e| WalError::IoError(e.to_string()))?;
        }

        // 旧格式: [type:1B][len:4B][data:variable]
        let len = u32::from_le_bytes([peek_buf[1], peek_buf[2], peek_buf[3], peek_buf[4]]) as usize;

        let total_len = 5 + len;
        let mut record_buf = vec![0u8; total_len];
        record_buf[..bytes_read.min(total_len)]
            .copy_from_slice(&peek_buf[..bytes_read.min(total_len)]);

        if total_len > bytes_read {
            self.file
                .read_exact(&mut record_buf[bytes_read..])
                .map_err(|e| WalError::IoError(e.to_string()))?;
        }

        let (record, _) = WalRecord::deserialize(&record_buf)?;
        Ok(Some((start, record)))
    }

    /// 按新格式 [lsn:8B][type:1B][len:4B][body][crc:4B] 读取一帧（头部已 peek）
    ///
    /// 失败（头部不足 13B / EOF / type 或 CRC 验证不通过）返回 Err；
    /// 由调用者决定传播（非歧义偏移）还是回退旧格式（歧义偏移）。
    fn read_new_format_frame(
        &mut self,
        peek_buf: &[u8; 13],
        bytes_read: usize,
    ) -> Result<(u64, WalRecord), WalError> {
        if bytes_read < 13 {
            return Err(WalError::IncompleteRecord);
        }

        let len =
            u32::from_le_bytes([peek_buf[9], peek_buf[10], peek_buf[11], peek_buf[12]]) as usize;

        let total_len = 8 + 1 + 4 + len + 4;
        let mut record_buf = vec![0u8; total_len];
        record_buf[..bytes_read].copy_from_slice(&peek_buf[..bytes_read]);

        self.file
            .read_exact(&mut record_buf[bytes_read..])
            .map_err(|e| WalError::IoError(e.to_string()))?;

        let (lsn, record, _consumed) = WalRecord::deserialize_with_lsn(&record_buf)?;
        Ok((lsn, record))
    }

    /// 只解 `0xE1` 信封。长度不够是 `IncompleteRecord`；GCM 失败或带 LSN
    /// 内层与信封 LSN 不一致是 `AuthFailed`，不再回退明文解析。
    #[cfg(feature = "crypto")]
    fn read_sealed_frame(
        &mut self,
        peek_buf: &[u8; 13],
        bytes_read: usize,
    ) -> Result<(u64, WalRecord), WalError> {
        const HEADER_LEN: usize = 1 + 8 + NONCE_SIZE + 4;
        let mut header = [0u8; HEADER_LEN];
        let copied = bytes_read.min(HEADER_LEN);
        header[..copied].copy_from_slice(&peek_buf[..copied]);
        if copied < HEADER_LEN {
            self.read_exact_or_incomplete(&mut header[copied..])?;
        }

        let mut lsn_bytes = [0u8; 8];
        lsn_bytes.copy_from_slice(&header[1..9]);
        let lsn = u64::from_le_bytes(lsn_bytes);
        let len_at = 1 + 8 + NONCE_SIZE;
        let mut body_len_bytes = [0u8; 4];
        body_len_bytes.copy_from_slice(&header[len_at..len_at + 4]);
        let body_len = u32::from_le_bytes(body_len_bytes) as usize;

        let mut body = vec![0u8; body_len];
        if body_len > 0 {
            self.read_exact_or_incomplete(&mut body)?;
        }

        let mut sealed = Vec::with_capacity(NONCE_SIZE + body_len);
        sealed.extend_from_slice(&header[9..9 + NONCE_SIZE]);
        sealed.extend_from_slice(&body);
        let cipher = self
            .cipher
            .as_ref()
            .expect("sealed frame is read only when a cipher is installed");
        let inner = cipher
            .unseal(&wal_frame_aad(lsn), &sealed)
            .map_err(|_| WalError::AuthFailed)?;
        decode_unsealed_frame(lsn, &inner)
    }

    #[cfg(feature = "crypto")]
    fn read_exact_or_incomplete(&mut self, buf: &mut [u8]) -> Result<(), WalError> {
        match self.file.read_exact(buf) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => {
                Err(WalError::IncompleteRecord)
            }
            Err(err) => Err(WalError::IoError(err.to_string())),
        }
    }

    /// 读取所有 WAL 记录（带记录起始字节偏移）
    pub fn read_all_with_lsn(&mut self) -> Result<Vec<(u64, WalRecord)>, WalError> {
        let mut records = Vec::new();
        while let Some((lsn, record)) = self.read_next_with_lsn()? {
            records.push((lsn, record));
        }
        Ok(records)
    }

    /// 读取所有 WAL 记录
    pub fn read_all(&mut self) -> Result<Vec<WalRecord>, WalError> {
        Ok(self
            .read_all_with_lsn()?
            .into_iter()
            .map(|(_lsn, record)| record)
            .collect())
    }

    /// 定位到指定 LSN（字节偏移）
    pub fn seek_to(&mut self, lsn: u64) -> Result<(), WalError> {
        self.file
            .seek(SeekFrom::Start(lsn))
            .map_err(|e| WalError::IoError(e.to_string()))?;
        Ok(())
    }

    /// 获取当前位置（字节偏移）
    pub fn current_position(&mut self) -> Result<u64, WalError> {
        self.file
            .stream_position()
            .map_err(|e| WalError::IoError(e.to_string()))
    }

    /// 获取 WAL 文件路径
    pub fn path(&self) -> &Path {
        &self.wal_path
    }
}

impl std::io::Read for WalReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.file.read(buf)
    }
}

impl std::io::Seek for WalReader {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.file.seek(pos)
    }
}

/// 解开后的内层：整段带 LSN 且 CRC 通过时，内层 LSN 必须等于信封 LSN；
/// 否则按旧布局解析，记录 LSN 取信封上的 LSN。
#[cfg(feature = "crypto")]
fn decode_unsealed_frame(envelope_lsn: u64, inner: &[u8]) -> Result<(u64, WalRecord), WalError> {
    if let Ok((inner_lsn, record, consumed)) = WalRecord::deserialize_with_lsn(inner) {
        if consumed == inner.len() {
            if inner_lsn != envelope_lsn {
                return Err(WalError::AuthFailed);
            }
            return Ok((envelope_lsn, record));
        }
    }
    let (record, consumed) = WalRecord::deserialize(inner)?;
    if consumed != inner.len() {
        return Err(WalError::IncompleteRecord);
    }
    Ok((envelope_lsn, record))
}
