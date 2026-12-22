use std::collections::HashSet;
use std::fs::OpenOptions;
use std::os::unix::fs::FileExt;
#[cfg(not(feature = "io-uring"))]
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
#[cfg(feature = "crypto")]
use rand::RngCore;
use tokio::task::spawn_blocking;

#[cfg(feature = "crypto")]
use super::crypto::{
    derive_key, PageCipher, DEFAULT_KDF_M_KIB, DEFAULT_KDF_P, DEFAULT_KDF_T,
    ENCRYPTED_PAGE_RECORD_SIZE,
};
#[cfg(feature = "crypto")]
use super::file_header::FLAG_ENCRYPTED;
use super::file_header::{FileHeader, HeaderError, HEADER_SIZE};
use crate::storage::{AsyncStorage, Page, PageId, Result, StorageError};

/// 一次已释放、尚未提升的页。锚点页号在释放完成时写入；空列表表示这次
/// 释放没有锚点写，提升时不看失败集合。
struct PendingRelease {
    page: u64,
    completion: Option<u64>,
    anchors: Vec<u64>,
}

/// Map a module-private header classification to a `StorageError` with the
/// path attached (MS10-T03 design D5).
fn header_rejection(err: HeaderError, path: &Path) -> StorageError {
    let p = path.display().to_string();
    match err {
        HeaderError::BadMagic | HeaderError::ZeroVersion => StorageError::NotADatabase(p),
        HeaderError::NewerVersion(found) => {
            StorageError::NewerFileVersion(format!("file version {found}: {p}"))
        }
        HeaderError::UnknownFlags(bits) => {
            StorageError::IncompatibleHeader(format!("unknown feature flags: {bits:#x} ({p})"))
        }
        HeaderError::PageMismatch(found) => StorageError::IncompatibleHeader(format!(
            "header page size {found}, expected {} ({p})",
            Page::PAGE_SIZE
        )),
        HeaderError::ReservedNonZero(region) => {
            StorageError::IncompatibleHeader(format!("{region} region must be zero ({p})"))
        }
    }
}

pub struct FileStorage {
    file: Arc<std::fs::File>,
    /// fix-batch-call-arg-and-drop-rewrite Iter001（T3，R3）：自身打开路径
    /// ——路径限定的写序注入（`data_page_write_failpoint`）的消费键。打开期
    /// 定格，不携带任何运行身份。
    path: PathBuf,
    /// 逻辑页大小（恒 4096，加密不改变页格式）
    page_size: usize,
    /// 单页磁盘记录长度：明文库 = page_size，加密库 = 4124
    record_size: usize,
    /// MS62 T1：打开/初始化时定格的头盐——v2 库兼任 WAL/位点配对锚。
    header_salt: [u8; 32],
    /// MS62 T1：打开/初始化时定格的头格式版本（1 = v1 旧库，2 = v2）。
    header_version: u32,
    /// 加密库持有的页加密器；明文库恒 None（模式在 open 期一次定型）。
    /// no-crypto 构建不存在该字段——加密路径在打开期即被拒绝。
    #[cfg(feature = "crypto")]
    cipher: Option<Arc<PageCipher>>,
    file_len: AtomicU64,
    free_pages: Mutex<Vec<u64>>,
    /// MS35（`free-page-lifecycle` R3）：待释放集合——已释放但尚未在崩溃
    /// 边界上成立的页。完成编号为 `None` 时锚点写尚未发出，任何时刻都不得
    /// 被提升。完成时记下这次调用的锚点页号。
    ///
    /// 释放完成编号单调递增（`release_id`）；checkpoint 在刷盘前取样该
    /// 编号，刷盘成功才把完成编号小于样本的项提升进 `free_pages`，刷盘失败
    /// 则丢弃（不提升）。
    pending_frees: Mutex<Vec<PendingRelease>>,
    /// MS35（`free-page-lifecycle` R3）：已完成的释放计数（单调递增）。
    /// checkpoint 在刷盘前取样它。写盘失败不再消耗这个编号。
    release_id: AtomicU64,
    /// 写盘失败的页号。失败的 `write_page` 放入该页，该页其后一次成功写入
    /// 后移出。只在内存，不进页字节，也不进文件头。
    failed_pages: Mutex<HashSet<u64>>,
    /// MS26 T1：只读实例（`open_readonly*`）——写方法显式点名拒绝，
    /// `sync` 为 no-op。只读打开的正常路径不可达这些守卫（写语句在
    /// pipeline 层先被拒，见 `pipeline::readonly_rejection`），此处为
    /// 结构性兜底。
    readonly: bool,
    /// MS33 Iter001（T2.1）：受控 I/O 失败开关单元——`Database` 打开时分发
    /// 同一单元（`open_with_lock_io_failpoint`），未接线时保持空开关。
    io_failpoint: IoFailPointSlot,
}

/// 只读实例写方法的统一拒绝文案（`readonly-open-mode` R3）。
fn read_only_violation(op: &str) -> StorageError {
    StorageError::Internal(format!("cannot {op} on a read-only storage instance"))
}

/// MS28 design D1：锁等待预算常量。
///
/// `LOCK_VISIBILITY_FLOOR` 是平台 flock 释放可见性窗口的吸收机制
/// （Cycle 001 replan design D10 的既有正确性机制，恒存、非用户等待
/// 策略的一部分）；`DEFAULT_LOCK_WAIT` 是 busy-timeout 通道的默认预算
/// （proposal 默认假设 1）。
const LOCK_VISIBILITY_FLOOR: Duration = Duration::from_millis(8);
/// MS62 T9：改为 `pub(crate)`——`Database` 打开时把解析后的预算存入
/// `lock_wait_budget` 字段，进程内写闸门等待与文件锁等待共用同一通道。
pub(crate) const DEFAULT_LOCK_WAIT: Duration = Duration::from_millis(5000);

/// MS33 Iteration 001（T2.1）：受控 I/O 失败注入点。armed 值由同型注入点
/// 消费——数据页写入与 WAL fsync 各自独立判定，互不干扰。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IoFailPoint {
    /// 下一次数据文件页写入在任何字节落盘之前失败。
    DataWrite,
    /// 下一次 WAL fsync 在 `sync_all` 之前失败。
    WalFsync,
    /// 下一次 WAL 批写盘在写入前返回结果未知（MS70 T1 测试支撑）。
    WalOutcomeUnknown,
}

/// 共享失败开关单元：`Database` 持有并分发给主库 `FileStorage` 与
/// `WalWriter`，armed 值被同型注入点一次性消费（自清除）。
pub(crate) type IoFailPointSlot = Arc<Mutex<Option<IoFailPoint>>>;

/// 注入点消费：仅当 armed 值与 `point` 同型时取出并返回 true，否则保持
/// 原样返回 false。
pub(crate) fn consume_io_failpoint(slot: &IoFailPointSlot, point: IoFailPoint) -> bool {
    let mut guard = slot.lock().unwrap();
    if *guard == Some(point) {
        *guard = None;
        true
    } else {
        false
    }
}

/// 派生密钥打开的失败：盐不一致，或打开过程中的存储错误。
#[cfg(feature = "crypto")]
#[derive(Debug)]
pub(crate) enum DerivedOpenError {
    SaltMismatch,
    Storage(StorageError),
}

#[cfg(feature = "crypto")]
impl From<StorageError> for DerivedOpenError {
    fn from(err: StorageError) -> Self {
        Self::Storage(err)
    }
}

/// 打开时的密钥材料。口令变体继续派生；派生变体直接使用调用方给出的 32 字节。
#[cfg(feature = "crypto")]
enum OpenSecret<'a> {
    Password(Option<&'a str>),
    Derived {
        key: &'a [u8; 32],
        salt: &'a [u8; 32],
    },
}

#[cfg(feature = "crypto")]
fn password_storage<T>(result: std::result::Result<T, DerivedOpenError>) -> Result<T> {
    match result {
        Ok(value) => Ok(value),
        Err(DerivedOpenError::Storage(err)) => Err(err),
        Err(DerivedOpenError::SaltMismatch) => Err(StorageError::Internal(
            "password open produced a salt mismatch".into(),
        )),
    }
}

/// MS28 T1（`database-file-lock` R1 MODIFIED）：advisory 锁获取的 deadline
/// 循环——首次尝试失败后以 2ms 间隔重试，直至 `Instant::now()` 越过
/// `now + max(wait, LOCK_VISIBILITY_FLOOR)`。`wait` 为用户等待预算
/// （`None` 由调用方解析为 `DEFAULT_LOCK_WAIT`）；`Some(0)` 经 `max` 自然
/// 落到 ~8ms 下限窗口（MS28 前语义的显式表达）。预算耗尽后仍按
/// `DatabaseLocked` 拒绝，错误面不变；`Error(e)` 为真实 I/O 失败，不重试
/// 直传。
fn try_lock_with_backoff(
    file: &std::fs::File,
    path: &Path,
    lock: impl Fn(&std::fs::File) -> std::result::Result<(), std::fs::TryLockError>,
    wait: Duration,
) -> Result<()> {
    let deadline = Instant::now() + wait.max(LOCK_VISIBILITY_FLOOR);
    loop {
        match lock(file) {
            Ok(()) => return Ok(()),
            Err(std::fs::TryLockError::WouldBlock) => {
                if Instant::now() >= deadline {
                    return Err(StorageError::DatabaseLocked(path.display().to_string()));
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(StorageError::Io(e)),
        }
    }
}

impl FileStorage {
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with_key(path, None)
    }

    /// 打开数据库文件；`key` 为 `Some` 时按加密库打开（0 字节文件则创建
    /// 加密新库）。打开顺序守卫：锁 → 头校验 → 密钥检查/KDF → 页长度校验
    /// （加密无密钥 / 明文带密钥在页解析与 WAL 触碰前拒绝）。
    pub fn open_with_key(path: &Path, key: Option<&str>) -> Result<Self> {
        Self::open_with_lock(path, key, None)
    }

    /// MS28 T1：锁等待预算可配置的读写打开核心（`database-file-lock` R1
    /// MODIFIED）。`lock_wait` 为等待预算——`None` → `DEFAULT_LOCK_WAIT`
    /// （5000ms，MS28 目标默认语义）；`Some(0)` ＝ 不额外等待，仅
    /// `LOCK_VISIBILITY_FLOOR`（~8ms）下限窗口生效（MS28 前语义的显式
    /// 表达）；预算耗尽维持 `DatabaseLocked` 既有错误面。构造语义与打开
    /// 顺序守卫（锁 → 头校验 → 密钥/KDF → 页长度校验）同 `open_with_key`
    /// 逐字节一致，仅锁窗口参数化；既有 open 家族委托本函数传 `None`。
    pub fn open_with_lock(
        path: &Path,
        key: Option<&str>,
        lock_wait: Option<Duration>,
    ) -> Result<Self> {
        Self::open_with_lock_io_failpoint(path, key, lock_wait, Arc::new(Mutex::new(None)))
    }

    /// MS33 Iter001（T2.1）：内部构造变体——语义与 [`Self::open_with_lock`]
    /// 逐字节一致，仅注入 `Database` 持有的共享失败开关单元。
    pub(crate) fn open_with_lock_io_failpoint(
        path: &Path,
        key: Option<&str>,
        lock_wait: Option<Duration>,
        io_failpoint: IoFailPointSlot,
    ) -> Result<Self> {
        #[cfg(feature = "crypto")]
        {
            return password_storage(Self::open_with_secret(
                path,
                OpenSecret::Password(key),
                lock_wait,
                Some(io_failpoint),
                false,
            ));
        }
        #[cfg(not(feature = "crypto"))]
        {
            let wait = lock_wait.unwrap_or(DEFAULT_LOCK_WAIT);
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)?;

            // MS10-T02: advisory exclusive lock, held for the fd's lifetime and
            // released on drop/process exit. Taken before WAL open and recovery
            // so a rejected second opener never touches companion files.
            try_lock_with_backoff(&file, path, |f| f.try_lock(), wait)?;

            let file_len = file.metadata()?.len();
            let page_size = Page::PAGE_SIZE;

            // MS10-T03: format header — initialize (new database) or validate
            // before any page is parsed and before WAL or companion files are
            // touched (design D4). No fsync (D7): a torn header on a database
            // that has no pages yet is rejected as NotADatabase on next open.
            let (record_size, page_count, header_salt, header_version) = if file_len == 0 {
                let (record_size, header_salt, header_version) =
                    Self::initialize_header(&file, path, key)?;
                (record_size, 0, header_salt, header_version)
            } else {
                Self::validate_header(&file, path, key, file_len)?
            };

            Ok(Self {
                file: Arc::new(file),
                path: path.to_path_buf(),
                page_size,
                record_size,
                header_salt,
                header_version,
                file_len: AtomicU64::new(page_count),
                free_pages: Mutex::new(Vec::new()),
                pending_frees: Mutex::new(Vec::new()),
                release_id: AtomicU64::new(0),
                failed_pages: Mutex::new(HashSet::new()),
                readonly: false,
                io_failpoint,
            })
        }
    }

    /// 用已经派生的 32 字节和期望的盐打开。不接收密码，不调用 `derive_key`。
    /// 0 字节文件不写头。盐不同或头未加密时返回 [`DerivedOpenError::SaltMismatch`]。
    #[cfg(feature = "crypto")]
    pub(crate) fn open_derived_with_lock_io_failpoint(
        path: &Path,
        key: [u8; 32],
        salt: [u8; 32],
        lock_wait: Option<Duration>,
        io_failpoint: IoFailPointSlot,
    ) -> std::result::Result<Self, DerivedOpenError> {
        Self::open_with_secret(
            path,
            OpenSecret::Derived {
                key: &key,
                salt: &salt,
            },
            lock_wait,
            Some(io_failpoint),
            false,
        )
    }

    /// MS26 T1：只读打开（`readonly-open-mode` R1）——advisory 共享锁，
    /// 文件句柄只读且不创建，缺失文件诚实报错。锁冲突与独占构造同型
    /// （`WouldBlock` 经有界重试后仍 `DatabaseLocked`，design D10）。头校验 /
    /// 密钥 / KDF / 页长度语义与读写构造共用同一实现，逐字节一致。
    pub fn open_readonly(path: &Path) -> Result<Self> {
        Self::open_readonly_with_key(path, None)
    }

    /// MS26 T1：只读打开的加密库变体（`key` 为 `Some` 时按加密库解密读取，
    /// 错误密钥沿既有 `InvalidKey` 拒绝）。
    pub fn open_readonly_with_key(path: &Path, key: Option<&str>) -> Result<Self> {
        Self::open_readonly_with_lock(path, key, None)
    }

    /// MS28 T1：锁等待预算可配置的只读打开核心——advisory 共享锁，预算
    /// 语义与错误面同 `open_with_lock` 逐字节一致（`database-file-lock` R1
    /// MODIFIED 共享锁同款；既有 `open_readonly*` 委托本函数传 `None`）。
    pub fn open_readonly_with_lock(
        path: &Path,
        key: Option<&str>,
        lock_wait: Option<Duration>,
    ) -> Result<Self> {
        #[cfg(feature = "crypto")]
        {
            return password_storage(Self::open_with_secret(
                path,
                OpenSecret::Password(key),
                lock_wait,
                None,
                true,
            ));
        }
        #[cfg(not(feature = "crypto"))]
        {
            let wait = lock_wait.unwrap_or(DEFAULT_LOCK_WAIT);
            // 只读句柄：无 `write`、无 `create` —— 缺失文件由 open 直接报错
            // （点名路径，语义同「该路径尚不是 RTsql 数据库」）。
            let file = match OpenOptions::new().read(true).open(path) {
                Ok(file) => file,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    return Err(StorageError::NotADatabase(path.display().to_string()));
                }
                Err(e) => return Err(StorageError::Io(e)),
            };

            try_lock_with_backoff(&file, path, |f| f.try_lock_shared(), wait)?;

            let file_len = file.metadata()?.len();
            // 0 字节文件尚不是数据库（读写构造此时会写头创建新库，只读构造
            // 无写权限）→ 与截断头同类诚实拒绝。
            let (record_size, page_count, header_salt, header_version) = if file_len == 0 {
                return Err(StorageError::NotADatabase(path.display().to_string()));
            } else {
                Self::validate_header(&file, path, key, file_len)?
            };

            Ok(Self {
                file: Arc::new(file),
                path: path.to_path_buf(),
                page_size: Page::PAGE_SIZE,
                record_size,
                header_salt,
                header_version,
                file_len: AtomicU64::new(page_count),
                free_pages: Mutex::new(Vec::new()),
                pending_frees: Mutex::new(Vec::new()),
                release_id: AtomicU64::new(0),
                failed_pages: Mutex::new(HashSet::new()),
                readonly: true,
                io_failpoint: Arc::new(Mutex::new(None)),
            })
        }
    }

    /// 只读派生密钥打开。不接收 failpoint，也不创建文件。
    #[cfg(feature = "crypto")]
    pub(crate) fn open_readonly_derived_with_lock(
        path: &Path,
        key: [u8; 32],
        salt: [u8; 32],
        lock_wait: Option<Duration>,
    ) -> std::result::Result<Self, DerivedOpenError> {
        Self::open_with_secret(
            path,
            OpenSecret::Derived {
                key: &key,
                salt: &salt,
            },
            lock_wait,
            None,
            true,
        )
    }

    /// crypto 打开核心。口令与派生密钥共用锁和头解码；密钥材料只在对应变体里使用。
    #[cfg(feature = "crypto")]
    fn open_with_secret(
        path: &Path,
        secret: OpenSecret<'_>,
        lock_wait: Option<Duration>,
        io_failpoint: Option<IoFailPointSlot>,
        readonly: bool,
    ) -> std::result::Result<Self, DerivedOpenError> {
        let wait = lock_wait.unwrap_or(DEFAULT_LOCK_WAIT);
        let file = if readonly {
            match OpenOptions::new().read(true).open(path) {
                Ok(file) => file,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    return Err(StorageError::NotADatabase(path.display().to_string()).into());
                }
                Err(e) => return Err(StorageError::Io(e).into()),
            }
        } else {
            OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)
                .map_err(StorageError::from)?
        };

        if readonly {
            try_lock_with_backoff(&file, path, |f| f.try_lock_shared(), wait)?;
        } else {
            try_lock_with_backoff(&file, path, |f| f.try_lock(), wait)?;
        }

        let file_len = file.metadata().map_err(StorageError::from)?.len();
        let page_size = Page::PAGE_SIZE;
        let (cipher, record_size, page_count, header_salt, header_version) = if file_len == 0 {
            match secret {
                OpenSecret::Derived { .. } => {
                    return Err(StorageError::InvalidKey(format!(
                        "cannot open a zero-length file with a derived key: {}",
                        path.display()
                    ))
                    .into());
                }
                OpenSecret::Password(key) => {
                    if readonly {
                        return Err(StorageError::NotADatabase(path.display().to_string()).into());
                    }
                    let (cipher, record_size, header_salt, header_version) =
                        Self::initialize_header(&file, key)?;
                    (cipher, record_size, 0, header_salt, header_version)
                }
            }
        } else {
            Self::validate_header(&file, path, secret, file_len)?
        };

        Ok(Self {
            file: Arc::new(file),
            path: path.to_path_buf(),
            page_size,
            record_size,
            header_salt,
            header_version,
            cipher,
            file_len: AtomicU64::new(page_count),
            free_pages: Mutex::new(Vec::new()),
            pending_frees: Mutex::new(Vec::new()),
            release_id: AtomicU64::new(0),
            failed_pages: Mutex::new(HashSet::new()),
            readonly,
            io_failpoint: io_failpoint.unwrap_or_else(|| Arc::new(Mutex::new(None))),
        })
    }

    /// MS10-T03：0 字节新库的格式头初始化（明文/加密两态），返回
    /// （页加密器, 单页磁盘记录长度, 头盐, 头版本）。无 fsync（D7）。仅
    /// crypto 构建。MS62 T1：头盐/版本随头定格，供配对锚通道使用。
    #[cfg(feature = "crypto")]
    fn initialize_header(
        file: &std::fs::File,
        key: Option<&str>,
    ) -> Result<(Option<Arc<PageCipher>>, usize, [u8; 32], u32)> {
        let page_size = Page::PAGE_SIZE;
        let header = match key {
            Some(_) => {
                let mut salt = [0u8; 32];
                rand::rngs::OsRng.fill_bytes(&mut salt);
                FileHeader::current_encrypted(salt, DEFAULT_KDF_M_KIB, DEFAULT_KDF_T, DEFAULT_KDF_P)
            }
            None => FileHeader::current(),
        };
        file.write_all_at(&header.encode(), 0)?;
        let cipher = key.map(|password| {
            Arc::new(PageCipher::new(derive_key(
                password.as_bytes(),
                &header.salt,
                DEFAULT_KDF_M_KIB,
                DEFAULT_KDF_T,
                DEFAULT_KDF_P,
            )))
        });
        let record_size = if cipher.is_some() {
            ENCRYPTED_PAGE_RECORD_SIZE
        } else {
            page_size
        };
        Ok((cipher, record_size, header.salt, header.version))
    }

    /// no-crypto 构建的 0 字节新库初始化：携带密钥的新建在本构建没有
    /// 加密能力——持锁之后、写任何头字节之前拒绝（可能残留 0 字节空文件，
    /// 与既有打开失败路径同类）；明文新建与默认组合逐字节一致。
    #[cfg(not(feature = "crypto"))]
    fn initialize_header(
        file: &std::fs::File,
        path: &Path,
        key: Option<&str>,
    ) -> Result<(usize, [u8; 32], u32)> {
        if key.is_some() {
            return Err(StorageError::InvalidKey(format!(
                "encryption is not available in this build: {}",
                path.display()
            )));
        }
        // MS62 T1：v2 明文新库的头盐为随机配对锚（见 `FileHeader::current`）。
        let header = FileHeader::current();
        file.write_all_at(&header.encode(), 0)?;
        Ok((Page::PAGE_SIZE, header.salt, header.version))
    }

    /// MS10-T03：既有库的格式头校验（明文/加密两态分类、KDF 参数读取、
    /// 密钥一致性、页长度整除），返回（页加密器, 单页磁盘记录长度, 页数,
    /// 头盐, 头版本）。读写与只读构造共用（MS26 T1）——两条构造的头校验
    /// 行为逐字节一致。仅 crypto 构建。MS62 T1：头盐/版本随头带出。
    #[cfg(feature = "crypto")]
    fn validate_header(
        file: &std::fs::File,
        path: &Path,
        secret: OpenSecret<'_>,
        file_len: u64,
    ) -> std::result::Result<(Option<Arc<PageCipher>>, usize, u64, [u8; 32], u32), DerivedOpenError>
    {
        let page_size = Page::PAGE_SIZE;
        if file_len < HEADER_SIZE as u64 {
            return Err(StorageError::NotADatabase(path.display().to_string()).into());
        }
        let mut buf = [0u8; HEADER_SIZE];
        file.read_exact_at(&mut buf, 0)
            .map_err(StorageError::from)?;
        let header = FileHeader::decode(&buf).map_err(|e| header_rejection(e, path))?;
        let encrypted = header.flags & FLAG_ENCRYPTED != 0;
        let cipher = match secret {
            OpenSecret::Password(key) => match (encrypted, key) {
                (true, None) => {
                    return Err(StorageError::InvalidKey(format!(
                        "database is encrypted, supply --key, --password-file, or RTSQL_KEY: {}",
                        path.display()
                    ))
                    .into());
                }
                (false, Some(_)) => {
                    return Err(StorageError::InvalidKey(format!(
                        "database is not encrypted: {}",
                        path.display()
                    ))
                    .into());
                }
                (true, Some(password)) => {
                    let (m_kib, t, p) = header.kdf_params();
                    Some(Arc::new(PageCipher::new(derive_key(
                        password.as_bytes(),
                        &header.salt,
                        m_kib,
                        t,
                        p,
                    ))))
                }
                (false, None) => None,
            },
            OpenSecret::Derived { key, salt } => {
                if !encrypted || header.salt != *salt {
                    return Err(DerivedOpenError::SaltMismatch);
                }
                Some(Arc::new(PageCipher::new(*key)))
            }
        };
        let record_size = if encrypted {
            ENCRYPTED_PAGE_RECORD_SIZE
        } else {
            page_size
        };
        let data_len = file_len - HEADER_SIZE as u64;
        if !data_len.is_multiple_of(record_size as u64) {
            return Err(StorageError::PageSizeMismatch {
                expected: record_size,
                actual: (data_len % record_size as u64) as usize,
            }
            .into());
        }
        Ok((
            cipher,
            record_size,
            data_len / record_size as u64,
            header.salt,
            header.version,
        ))
    }

    /// no-crypto 构建的头校验：加密位文件已在 `decode` 按未知 flag 拒绝
    /// （`KNOWN_FLAGS_MASK = 0`），到达此处的一定是明文头。携带密钥的
    /// 打开在持锁之后、页解析与 WAL 触碰之前拒绝；明文路径与默认组合
    /// 逐字节一致。
    #[cfg(not(feature = "crypto"))]
    fn validate_header(
        file: &std::fs::File,
        path: &Path,
        key: Option<&str>,
        file_len: u64,
    ) -> Result<(usize, u64, [u8; 32], u32)> {
        let page_size = Page::PAGE_SIZE;
        if file_len < HEADER_SIZE as u64 {
            return Err(StorageError::NotADatabase(path.display().to_string()));
        }
        let mut buf = [0u8; HEADER_SIZE];
        file.read_exact_at(&mut buf, 0)?;
        let header = FileHeader::decode(&buf).map_err(|e| header_rejection(e, path))?;
        if key.is_some() {
            return Err(StorageError::InvalidKey(format!(
                "encryption is not available in this build: {}",
                path.display()
            )));
        }
        let record_size = page_size;
        let data_len = file_len - HEADER_SIZE as u64;
        if !data_len.is_multiple_of(record_size as u64) {
            return Err(StorageError::PageSizeMismatch {
                expected: record_size,
                actual: (data_len % record_size as u64) as usize,
            });
        }
        Ok((record_size, data_len / record_size as u64, header.salt, header.version))
    }

    pub fn page_count(&self) -> u64 {
        self.file_len.load(Ordering::SeqCst)
    }

    /// MS62 T1：v2 库的配对锚（头盐）。v1 旧库返回 `None`——不写身份帧、
    /// 不做打开期配对校验（行为面逐字节不变）。这是 `assemble` 打开期
    /// 校验与 `WalWriter` 身份帧写入共用的唯一锚读取通道。
    pub(crate) fn pair_anchor(&self) -> Option<[u8; 32]> {
        if self.header_version >= 2 {
            Some(self.header_salt)
        } else {
            None
        }
    }

    /// 打开期已经派生的页密钥。调用方必须在把存储收成 trait 对象之前取走。
    #[cfg(feature = "crypto")]
    pub(crate) fn page_cipher(&self) -> Option<Arc<PageCipher>> {
        self.cipher.clone()
    }

    fn read_page_blocking(
        file: Arc<std::fs::File>,
        page_id: PageId,
        page_size: usize,
        record_size: usize,
        #[cfg(feature = "crypto")] cipher: Option<Arc<PageCipher>>,
    ) -> Result<Page> {
        let offset = HEADER_SIZE as u64 + page_id.to_offset(record_size);
        #[cfg(feature = "crypto")]
        if let Some(cipher) = cipher {
            let mut buf = vec![0u8; record_size];
            file.as_ref().read_exact_at(&mut buf, offset)?;
            let record: &[u8; ENCRYPTED_PAGE_RECORD_SIZE] =
                (&buf[..]).try_into().expect("record length is record_size");
            let plain = cipher.decrypt_page(page_id, record).map_err(|_| {
                StorageError::InvalidKey(format!(
                    "decryption failed (wrong key or corrupted page): page {}",
                    page_id.0
                ))
            })?;
            return Page::from_bytes(page_id, &plain);
        }
        let mut buf = vec![0u8; page_size];
        file.as_ref().read_exact_at(&mut buf, offset)?;
        Page::from_bytes(page_id, &buf)
    }

    fn write_page_blocking(
        file: Arc<std::fs::File>,
        page_id: PageId,
        record_size: usize,
        data: Box<[u8; Page::PAGE_SIZE]>,
        #[cfg(feature = "crypto")] cipher: Option<Arc<PageCipher>>,
    ) -> Result<()> {
        let offset = HEADER_SIZE as u64 + page_id.to_offset(record_size);
        #[cfg(feature = "crypto")]
        if let Some(cipher) = cipher {
            let record = cipher.encrypt_page(page_id, data.as_ref());
            #[cfg(feature = "io-uring")]
            io_uring_write::write_all(file.as_ref(), &record, offset)?;
            #[cfg(not(feature = "io-uring"))]
            {
                file.as_ref().write_all_at(&record, offset)?;
                #[cfg(test)]
                record_page_write();
            }
            return Ok(());
        }
        #[cfg(feature = "io-uring")]
        io_uring_write::write_all(file.as_ref(), &*data, offset)?;
        #[cfg(not(feature = "io-uring"))]
        {
            file.as_ref().write_all_at(&*data, offset)?;
            #[cfg(test)]
            record_page_write();
        }
        Ok(())
    }

    fn mark_write_failed(&self, page_id: PageId) {
        self.failed_pages.lock().unwrap().insert(page_id.0);
    }

    fn mark_write_succeeded(&self, page_id: PageId) {
        self.failed_pages.lock().unwrap().remove(&page_id.0);
    }
}

/// 一次阻塞写自己建环、提交 `IORING_OP_WRITE`、取完完成项后拆环。
#[cfg(feature = "io-uring")]
mod io_uring_write {
    use std::os::unix::io::AsRawFd;
    use std::sync::atomic::{AtomicU32, Ordering};

    const IORING_OP_WRITE: u8 = 23;
    const IORING_ENTER_GETEVENTS: u32 = 1;

    #[repr(C)]
    #[allow(dead_code)]
    struct IoUringSqe {
        opcode: u8,
        flags: u8,
        ioprio: u16,
        fd: i32,
        off: u64,
        addr: u64,
        len: u32,
        rw_flags: u32,
        user_data: u64,
        buf_index: u16,
        personality: u16,
        splice_fd_in: i32,
        pad: [u64; 2],
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct IoUringCqe {
        user_data: u64,
        res: i32,
        flags: u32,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct IoSqringOffsets {
        head: u32,
        tail: u32,
        ring_mask: u32,
        ring_entries: u32,
        flags: u32,
        dropped: u32,
        array: u32,
        resv1: u32,
        resv2: u64,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct IoCqringOffsets {
        head: u32,
        tail: u32,
        ring_mask: u32,
        ring_entries: u32,
        overflow: u32,
        cqes: u32,
        flags: u32,
        resv1: u32,
        resv2: u64,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct IoUringParams {
        sq_entries: u32,
        cq_entries: u32,
        flags: u32,
        sq_thread_cpu: u32,
        sq_thread_idle: u32,
        features: u32,
        wq_fd: u32,
        resv: [u32; 3],
        sq_off: IoSqringOffsets,
        cq_off: IoCqringOffsets,
    }

    const _: () = assert!(std::mem::size_of::<IoUringSqe>() == 64);
    const _: () = assert!(std::mem::size_of::<IoUringCqe>() == 16);
    const _: () = assert!(std::mem::size_of::<IoUringParams>() == 120);

    struct MappedRing {
        fd: i32,
        sq: *mut libc::c_void,
        sq_len: usize,
        cq: *mut libc::c_void,
        cq_len: usize,
        sqes: *mut libc::c_void,
        sqes_len: usize,
        sq_entries: u32,
        cq_entries: u32,
        sq_tail_off: u32,
        sq_ring_mask_off: u32,
        sq_array_off: u32,
        cq_head_off: u32,
        cq_tail_off: u32,
        cq_ring_mask_off: u32,
        cq_cqes_off: u32,
    }

    impl Drop for MappedRing {
        fn drop(&mut self) {
            unsafe {
                if !self.sq.is_null() {
                    libc::munmap(self.sq, self.sq_len);
                    self.sq = std::ptr::null_mut();
                }
                if !self.cq.is_null() {
                    libc::munmap(self.cq, self.cq_len);
                    self.cq = std::ptr::null_mut();
                }
                if !self.sqes.is_null() {
                    libc::munmap(self.sqes, self.sqes_len);
                    self.sqes = std::ptr::null_mut();
                }
                if self.fd >= 0 {
                    libc::close(self.fd);
                    self.fd = -1;
                }
            }
        }
    }

    fn map_bytes(start: u32, count: u32, stride: usize) -> std::io::Result<usize> {
        let extra = (count as usize).checked_mul(stride).ok_or_else(|| {
            std::io::Error::other("io_uring map length overflow")
        })?;
        (start as usize).checked_add(extra).ok_or_else(|| {
            std::io::Error::other("io_uring map length overflow")
        })
    }

    fn mmap_shared(fd: i32, len: usize, offset: libc::off_t) -> *mut libc::c_void {
        // SAFETY: 长度覆盖内核填回的环区域，偏移是 io_uring 的固定映射偏移。
        unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                offset,
            )
        }
    }

    fn atomic_at(base: *mut libc::c_void, offset: usize) -> *const AtomicU32 {
        (base as usize + offset) as *const AtomicU32
    }

    fn ring_load(base: *mut libc::c_void, offset: u32) -> u32 {
        // SAFETY: `offset` 是 io_uring_setup 填回的 4 字节对齐字段，映射活过这次读取。
        unsafe { (*atomic_at(base, offset as usize)).load(Ordering::Acquire) }
    }

    fn ring_store(base: *mut libc::c_void, offset: u32, value: u32) {
        // SAFETY: 与 `ring_load` 同一字段。Release 把此前写入的 SQE 或完成消费发布给内核。
        unsafe { (*atomic_at(base, offset as usize)).store(value, Ordering::Release) }
    }

    fn setup_ring() -> std::io::Result<MappedRing> {
        let mut params: IoUringParams = unsafe { std::mem::zeroed() };
        let setup = unsafe {
            libc::syscall(
                libc::SYS_io_uring_setup,
                8u32,
                &mut params as *mut IoUringParams,
            )
        };
        if setup < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let fd = i32::try_from(setup).map_err(|_| {
            std::io::Error::other("io_uring ring descriptor does not fit i32")
        })?;
        let mut ring = MappedRing {
            fd,
            sq: std::ptr::null_mut(),
            sq_len: 0,
            cq: std::ptr::null_mut(),
            cq_len: 0,
            sqes: std::ptr::null_mut(),
            sqes_len: 0,
            sq_entries: params.sq_entries,
            cq_entries: params.cq_entries,
            sq_tail_off: params.sq_off.tail,
            sq_ring_mask_off: params.sq_off.ring_mask,
            sq_array_off: params.sq_off.array,
            cq_head_off: params.cq_off.head,
            cq_tail_off: params.cq_off.tail,
            cq_ring_mask_off: params.cq_off.ring_mask,
            cq_cqes_off: params.cq_off.cqes,
        };
        ring.sq_len = map_bytes(params.sq_off.array, params.sq_entries, 4)?;
        ring.cq_len = map_bytes(params.cq_off.cqes, params.cq_entries, 16)?;
        ring.sqes_len = map_bytes(0, params.sq_entries, 64)?;

        let sq = mmap_shared(ring.fd, ring.sq_len, 0);
        if sq == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error());
        }
        ring.sq = sq;
        let cq = mmap_shared(ring.fd, ring.cq_len, 0x8000000);
        if cq == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error());
        }
        ring.cq = cq;
        let sqes = mmap_shared(ring.fd, ring.sqes_len, 0x10000000);
        if sqes == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error());
        }
        ring.sqes = sqes;
        Ok(ring)
    }

    pub(super) fn write_all(
        file: &std::fs::File,
        buf: &[u8],
        mut offset: u64,
    ) -> std::io::Result<()> {
        let ring = setup_ring()?;
        let sq_mask = ring_load(ring.sq, ring.sq_ring_mask_off);
        let cq_mask = ring_load(ring.cq, ring.cq_ring_mask_off);
        let fd = file.as_raw_fd();
        let mut done = 0usize;
        let mut user_data = 1u64;
        while done < buf.len() {
            let tail = ring_load(ring.sq, ring.sq_tail_off);
            let index = tail & sq_mask;
            if ring.sq_entries == 0 || index >= ring.sq_entries {
                return Err(std::io::Error::other(
                    "io_uring submission index is outside the queue",
                ));
            }
            let remaining = buf.len() - done;
            let len = u32::try_from(remaining).map_err(|_| {
                std::io::Error::other("io_uring write length does not fit u32")
            })?;
            let sqe = IoUringSqe {
                opcode: IORING_OP_WRITE,
                flags: 0,
                ioprio: 0,
                fd,
                off: offset,
                addr: buf[done..].as_ptr() as u64,
                len,
                rw_flags: 0,
                user_data,
                buf_index: 0,
                personality: 0,
                splice_fd_in: 0,
                pad: [0; 2],
            };
            let slot_off = (ring.sq_array_off as usize)
                .checked_add(index as usize * 4)
                .ok_or_else(|| {
                    std::io::Error::other("io_uring submission array offset overflow")
                })?;
            // SAFETY: SQE 槽和 array 槽都落在本次映射里。这两次写入发生在 SQ tail 的 Release 之前。
            // `buf` 活到对应完成项被取走。
            unsafe {
                let sqe_ptr = (ring.sqes as *mut IoUringSqe).add(index as usize);
                sqe_ptr.write(sqe);
                (*atomic_at(ring.sq, slot_off)).store(index, Ordering::Relaxed);
            }
            ring_store(ring.sq, ring.sq_tail_off, tail.wrapping_add(1));

            let cq_tail_before = ring_load(ring.cq, ring.cq_tail_off);
            let entered = unsafe {
                libc::syscall(
                    libc::SYS_io_uring_enter,
                    ring.fd,
                    1u32,
                    1u32,
                    IORING_ENTER_GETEVENTS,
                    0usize,
                )
            };
            if entered < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let cq_tail = ring_load(ring.cq, ring.cq_tail_off);
            if cq_tail == cq_tail_before {
                return Err(std::io::Error::other(
                    "io_uring completion queue did not advance",
                ));
            }
            let cq_head = ring_load(ring.cq, ring.cq_head_off);
            let cq_index = cq_head & cq_mask;
            if ring.cq_entries == 0 || cq_index >= ring.cq_entries {
                return Err(std::io::Error::other(
                    "io_uring completion index is outside the queue",
                ));
            }
            let cqe_off = (ring.cq_cqes_off as usize)
                .checked_add(cq_index as usize * std::mem::size_of::<IoUringCqe>())
                .ok_or_else(|| {
                    std::io::Error::other("io_uring completion offset overflow")
                })?;
            // SAFETY: 完成项落在 CQ 映射内。Acquire 读到 tail 前进之后，内核已经写完这个完成项。
            let cqe = unsafe {
                let cqe_ptr = (ring.cq as *const u8).add(cqe_off) as *const IoUringCqe;
                cqe_ptr.read()
            };
            if cqe.user_data != user_data {
                return Err(std::io::Error::other(
                    "io_uring completion user_data does not match the submission",
                ));
            }
            ring_store(ring.cq, ring.cq_head_off, cq_head.wrapping_add(1));
            if cqe.res < 0 {
                return Err(match cqe.res.checked_neg() {
                    Some(code) => std::io::Error::from_raw_os_error(code),
                    None => std::io::Error::other(
                        "io_uring completion error code cannot be negated",
                    ),
                });
            }
            if cqe.res == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "io_uring write returned 0 before the buffer was fully written",
                ));
            }
            let written = cqe.res as usize;
            if written > remaining {
                return Err(std::io::Error::other(
                    "io_uring write reported more bytes than the remaining buffer",
                ));
            }
            done += written;
            offset += written as u64;
            user_data = user_data.wrapping_add(1);
            if user_data == 0 {
                user_data = 1;
            }
        }
        #[cfg(test)]
        super::record_uring_write();
        Ok(())
    }
}

fn contiguous_page_run(pages: &[Page]) -> bool {
    if pages.len() < 2 {
        return false;
    }
    pages
        .windows(2)
        .all(|pair| pair[0].id.0.checked_add(1) == Some(pair[1].id.0))
}

fn write_page_run_blocking(
    file: &std::fs::File,
    record_size: usize,
    pages: &[Page],
    #[cfg(feature = "crypto")] cipher: Option<Arc<PageCipher>>,
) -> Result<()> {
    let offset = HEADER_SIZE as u64 + pages[0].id.to_offset(record_size);
    let mut buf = Vec::with_capacity(pages.len() * record_size);
    #[cfg(feature = "crypto")]
    if let Some(cipher) = cipher.as_ref() {
        for page in pages {
            let record = cipher.encrypt_page(page.id, page.data.as_ref());
            buf.extend_from_slice(&record);
        }
        #[cfg(feature = "io-uring")]
        io_uring_write::write_all(file, &buf, offset)?;
        #[cfg(not(feature = "io-uring"))]
        pwritev_fully(file, &buf, offset)?;
        return Ok(());
    }
    for page in pages {
        buf.extend_from_slice(&page.data[..]);
    }
    #[cfg(feature = "io-uring")]
    io_uring_write::write_all(file, &buf, offset)?;
    #[cfg(not(feature = "io-uring"))]
    pwritev_fully(file, &buf, offset)?;
    Ok(())
}

/// 短写则前进偏移继续 `pwritev`。负值、未写完就返回 0，或报告的字节数大于剩余缓冲时失败。
#[cfg(not(feature = "io-uring"))]
fn pwritev_fully(file: &std::fs::File, buf: &[u8], mut offset: u64) -> std::io::Result<()> {
    let mut done = 0usize;
    while done < buf.len() {
        let iov = libc::iovec {
            iov_base: buf[done..].as_ptr() as *mut libc::c_void,
            iov_len: buf.len() - done,
        };
        let off = libc::off_t::try_from(offset)
            .map_err(|_| std::io::Error::other("pwritev offset does not fit off_t"))?;
        // SAFETY: `iov` 指向 `buf` 里尚未写出的字节，缓冲活过这次调用。
        // `pwritev` 只读取这些字节。
        let n = unsafe { libc::pwritev(file.as_raw_fd(), &iov, 1, off) };
        if n < 0 {
            return Err(std::io::Error::last_os_error());
        }
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "pwritev returned 0 before the buffer was fully written",
            ));
        }
        let written = usize::try_from(n).unwrap_or(usize::MAX);
        if written > buf.len() - done {
            return Err(std::io::Error::other(
                "pwritev reported more bytes than the remaining buffer",
            ));
        }
        done += written;
        offset += written as u64;
    }
    Ok(())
}

#[async_trait]
impl AsyncStorage for FileStorage {
    async fn read_page(&self, page_id: PageId) -> Result<Page> {
        // MS44 Iter002（T3）：整次调用记为 Io 并把页数加 1——计时包在
        // `crypto` 分支之外，不需要复制读取函数体（守卫析构时落账）。
        let _io_timer = crate::diagnostics::PageReadTimer::start();
        let file = self.file.clone();
        let page_size = self.page_size;
        let record_size = self.record_size;
        #[cfg(feature = "crypto")]
        {
            let cipher = self.cipher.clone();
            spawn_blocking(move || {
                Self::read_page_blocking(file, page_id, page_size, record_size, cipher)
            })
            .await?
        }
        #[cfg(not(feature = "crypto"))]
        {
            spawn_blocking(move || Self::read_page_blocking(file, page_id, page_size, record_size))
                .await?
        }
    }

    async fn write_page(&self, page_id: PageId, page: &Page) -> Result<()> {
        if self.readonly {
            return Err(read_only_violation("write a page"));
        }
        // MS33 Iter001（T2.1）：armed 的 DataWrite 在任何字节落盘（含
        // spawn_blocking 内的 write_all_at）之前消费——注入失败不产生半页、
        // 不触碰文件。
        if consume_io_failpoint(&self.io_failpoint, IoFailPoint::DataWrite) {
            self.mark_write_failed(page_id);
            return Err(StorageError::Io(std::io::Error::other(
                "injected io failure (write_page)",
            )));
        }
        // fix-batch-call-arg-and-drop-rewrite Iter001（T3，R3）：路径限定的
        // 第 N 次写序注入——同样在任何字节落盘之前失败，一次消费自清除。
        if super::data_page_write_failpoint::consume_data_page_write_failpoint(&self.path) {
            self.mark_write_failed(page_id);
            return Err(StorageError::Io(std::io::Error::other(
                super::data_page_write_failpoint::INJECTED_DATA_PAGE_WRITE_MARKER,
            )));
        }
        let file = self.file.clone();
        let record_size = self.record_size;
        let data = page.data.clone();
        #[cfg(feature = "crypto")]
        {
            let cipher = self.cipher.clone();
            #[cfg(test)]
            record_page_submit();
            match spawn_blocking(move || {
                Self::write_page_blocking(file, page_id, record_size, data, cipher)
            })
            .await?
            {
                Ok(()) => {
                    self.mark_write_succeeded(page_id);
                    Ok(())
                }
                Err(e) => {
                    self.mark_write_failed(page_id);
                    Err(e)
                }
            }
        }
        #[cfg(not(feature = "crypto"))]
        {
            #[cfg(test)]
            record_page_submit();
            match spawn_blocking(move || {
                Self::write_page_blocking(file, page_id, record_size, data)
            })
            .await?
            {
                Ok(()) => {
                    self.mark_write_succeeded(page_id);
                    Ok(())
                }
                Err(e) => {
                    self.mark_write_failed(page_id);
                    Err(e)
                }
            }
        }
    }

    async fn write_page_run(&self, pages: Vec<Page>) -> Result<()> {
        if self.readonly {
            return Err(read_only_violation("write a page"));
        }
        if !contiguous_page_run(&pages) {
            return Err(StorageError::Internal(
                "non-contiguous page run".to_string(),
            ));
        }
        if consume_io_failpoint(&self.io_failpoint, IoFailPoint::DataWrite) {
            for page in &pages {
                self.mark_write_failed(page.id);
            }
            return Err(StorageError::Io(std::io::Error::other(
                "injected io failure (write_page)",
            )));
        }
        // fix-batch-call-arg-and-drop-rewrite Iter001（T3，R3）：写序注入的
        // run 消费点——一次 run 调用计 1，失败时整段失败、脏位按既有
        // `flush_claimed` 段纪律交还（不引入部分段成功语义）。
        if super::data_page_write_failpoint::consume_data_page_write_failpoint(&self.path) {
            for page in &pages {
                self.mark_write_failed(page.id);
            }
            return Err(StorageError::Io(std::io::Error::other(
                super::data_page_write_failpoint::INJECTED_DATA_PAGE_WRITE_MARKER,
            )));
        }

        let file = self.file.clone();
        let record_size = self.record_size;
        let ids: Vec<PageId> = pages.iter().map(|page| page.id).collect();
        #[cfg(feature = "crypto")]
        let cipher = self.cipher.clone();
        let written = {
            #[cfg(feature = "crypto")]
            {
                spawn_blocking(move || {
                    write_page_run_blocking(file.as_ref(), record_size, &pages, cipher)
                })
                .await?
            }
            #[cfg(not(feature = "crypto"))]
            {
                spawn_blocking(move || {
                    write_page_run_blocking(file.as_ref(), record_size, &pages)
                })
                .await?
            }
        };
        match written {
            Ok(()) => {
                for id in ids {
                    self.mark_write_succeeded(id);
                }
                Ok(())
            }
            Err(error) => {
                for id in ids {
                    self.mark_write_failed(id);
                }
                Err(error)
            }
        }
    }

    async fn allocate_page(&self) -> Result<PageId> {
        if self.readonly {
            return Err(read_only_violation("allocate a page"));
        }
        // Try free list first.
        //
        // MS33 D1：清零发生在「弹出空闲页」这一刻，不在释放时。释放后若
        // 进程在 checkpoint 前结束，磁盘页仍留着原内容——catalog 仍登记
        // 该对象时重开可读回；同会话再次分配到该页号时先写零页，读不到
        // 已释放页上的旧行。
        //
        // 弹栈与写零分两步：空闲列表的锁在 await 之前释放，不跨 await
        // 持有 std MutexGuard。
        let freed_id = self.free_pages.lock().unwrap().pop();
        if let Some(freed_id) = freed_id {
            let page_id = PageId(freed_id);
            let zero_page = Page::new(page_id);
            if let Err(e) = self.write_page(page_id, &zero_page).await {
                // 写零失败：页号回到空闲列表，不把未清零的页交给调用者。
                self.free_pages.lock().unwrap().push(freed_id);
                return Err(e);
            }
            return Ok(page_id);
        }
        // Otherwise allocate new
        let page_id = self.file_len.fetch_add(1, Ordering::SeqCst);
        let file = self.file.clone();
        let record_size = self.record_size;
        #[cfg(feature = "crypto")]
        if let Some(cipher) = self.cipher.clone() {
            // 加密库：直接写加密零页。set_len 只留裸零字节，无法通过
            // GCM 认证——明文语义"新分配页读到全零空页"由密文零页承载
            // （allocate→首读先于首写的路径依赖该语义）。
            let offset = HEADER_SIZE as u64 + PageId(page_id).to_offset(self.record_size);
            spawn_blocking(move || {
                let zero_page = [0u8; Page::PAGE_SIZE];
                let record = cipher.encrypt_page(PageId(page_id), &zero_page);
                file.as_ref().write_all_at(&record, offset)?;
                Ok::<(), std::io::Error>(())
            })
            .await??;
            return Ok(PageId(page_id));
        }
        let offset = PageId(page_id).to_offset(record_size);
        spawn_blocking(move || {
            file.as_ref()
                .set_len(HEADER_SIZE as u64 + offset + record_size as u64)?;
            Ok::<(), std::io::Error>(())
        })
        .await??;
        Ok(PageId(page_id))
    }

    async fn free_page(&self, page_id: PageId) -> Result<()> {
        if self.readonly {
            return Err(read_only_violation("free a page"));
        }
        // MS35（`free-page-lifecycle` R3）：释放先进入待释放集合，**不**直接
        // 进可分配集合——该页在「释放在崩溃边界上成立」之前不得被发放。
        // 释放完成的标记（`complete_free_release`）只覆盖本次释放的页。
        //
        // MS33 D1：释放时不写零页。checkpoint 前崩溃时磁盘页保留原内容，
        // 清零移到 `allocate_page` 弹出该页号时。
        self.pending_frees.lock().unwrap().push(PendingRelease {
            page: page_id.0,
            completion: None,
            anchors: Vec::new(),
        });
        Ok(())
    }

    async fn sync(&self) -> Result<()> {
        if self.readonly {
            return Ok(());
        }
        let file = self.file.clone();
        spawn_blocking(move || {
            file.as_ref().sync_all()?;
            #[cfg(test)]
            record_page_sync();
            Ok::<(), StorageError>(())
        })
        .await?
    }

    fn page_count(&self) -> u64 {
        self.file_len.load(Ordering::SeqCst)
    }

    /// MS35 (`free-page-lifecycle` R2): install the rebuilt allocatable page
    /// set. The set replaces the current free list (rebuild semantics): the
    /// session's allocatable pages are derived from the persisted directory,
    /// so the pages released while opening (e.g. the old index tree pages a
    /// recovery re-rooted away) do not become allocatable while the
    /// persisted directory still registers them.
    fn inject_free_pages(&self, pages: Vec<u64>) {
        let mut free = self.free_pages.lock().unwrap();
        free.clear();
        free.extend(pages);
    }

    /// MS35（`free-page-lifecycle` R3）：取样释放完成编号——checkpoint 在
    /// 刷盘**之前**调用它，随后按样本提升或丢弃待释放项。
    fn release_completion_limit(&self) -> u64 {
        self.release_id.load(Ordering::SeqCst)
    }

    /// MS35（`free-page-lifecycle` R3）：释放操作完成——本次释放的锚点写
    /// 已经发出。只有 `pages` 里的页被标记为完成：未完成的释放任何时刻都
    /// 不得被提升（并发释放互不覆盖）。
    fn complete_free_release(&self, pages: &[PageId], anchors: &[PageId]) {
        if pages.is_empty() {
            return;
        }
        let id = self.release_id.fetch_add(1, Ordering::SeqCst);
        let anchor_ids: Vec<u64> = anchors.iter().map(|page| page.0).collect();
        let mut pending = self.pending_frees.lock().unwrap();
        for entry in pending.iter_mut() {
            if entry.completion.is_none() && pages.iter().any(|page| page.0 == entry.page) {
                entry.completion = Some(id);
                entry.anchors = anchor_ids.clone();
            }
        }
    }

    /// MS35（`free-page-lifecycle` R3）：覆盖样本的刷盘成功 ⇒ 该批释放在
    /// 崩溃边界上成立 ⇒ 其页进入可分配集合。
    ///
    /// 释放的可分配判定以锚点页是否仍在失败集合内为准。完成编号仍须
    /// `id < limit`。锚点列表为空时，不因失败集合拒绝。任一锚点仍失败则
    /// 该项留在待释放集合，等该页成功写入后再判。
    fn promote_free_releases(&self, limit: u64) {
        let failed = self.failed_pages.lock().unwrap();
        let mut pending = self.pending_frees.lock().unwrap();
        let mut free = self.free_pages.lock().unwrap();
        let mut remaining = Vec::with_capacity(pending.len());
        for entry in pending.drain(..) {
            match entry.completion {
                Some(id) if id < limit => {
                    let anchor_failed = entry.anchors.iter().any(|page| failed.contains(page));
                    if anchor_failed {
                        remaining.push(entry);
                    } else {
                        free.push(entry.page);
                    }
                }
                _ => remaining.push(entry),
            }
        }
        *pending = remaining;
    }

    /// MS35（`free-page-lifecycle` R3）：覆盖样本的刷盘失败 ⇒ 该批释放被
    /// 丢弃（不提升）——锚点写可能永远没有落盘，磁盘上这些页仍归旧主人，
    /// 重开时按持久目录重建会把它们判成空闲。
    fn discard_free_releases(&self, limit: u64) {
        let mut pending = self.pending_frees.lock().unwrap();
        pending.retain(|entry| match entry.completion {
            Some(id) => id >= limit,
            None => true,
        });
    }
}

#[cfg(test)]
static PAGE_SUBMIT_COUNT: AtomicU64 = AtomicU64::new(0);
#[cfg(test)]
static PAGE_WRITE_COUNT: AtomicU64 = AtomicU64::new(0);
#[cfg(test)]
static PAGE_SYNC_COUNT: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
fn record_page_submit() {
    let _ = PAGE_SUBMIT_COUNT.fetch_add(1, Ordering::SeqCst);
}

#[cfg(all(test, not(feature = "io-uring")))]
fn record_page_write() {
    let _ = PAGE_WRITE_COUNT.fetch_add(1, Ordering::SeqCst);
}

#[cfg(test)]
fn record_page_sync() {
    let _ = PAGE_SYNC_COUNT.fetch_add(1, Ordering::SeqCst);
}

#[cfg(test)]
fn reset_page_io_counts() {
    PAGE_SUBMIT_COUNT.store(0, Ordering::SeqCst);
    PAGE_WRITE_COUNT.store(0, Ordering::SeqCst);
    PAGE_SYNC_COUNT.store(0, Ordering::SeqCst);
}

#[cfg(test)]
fn page_submit_count() -> u64 {
    PAGE_SUBMIT_COUNT.load(Ordering::SeqCst)
}

#[cfg(test)]
fn page_write_count() -> u64 {
    PAGE_WRITE_COUNT.load(Ordering::SeqCst)
}

#[cfg(all(test, feature = "io-uring"))]
static URING_WRITE_COUNT: AtomicU64 = AtomicU64::new(0);

#[cfg(all(test, feature = "io-uring"))]
fn reset_uring_write_count() {
    URING_WRITE_COUNT.store(0, Ordering::SeqCst);
}

#[cfg(all(test, feature = "io-uring"))]
fn uring_write_count() -> u64 {
    URING_WRITE_COUNT.load(Ordering::SeqCst)
}

#[cfg(all(test, feature = "io-uring"))]
fn record_uring_write() {
    let _ = URING_WRITE_COUNT.fetch_add(1, Ordering::SeqCst);
}

#[cfg(test)]
fn sync_count() -> u64 {
    PAGE_SYNC_COUNT.load(Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "crypto")]
    use crate::storage::FLAG_ENCRYPTED;
    use crate::storage::BufferPool;
    use tempfile::tempdir;

    fn page_with(fill: u8) -> Page {
        let mut page = Page::new(PageId(0));
        page.data.fill(fill);
        page
    }

    /// (7) 明文库 `open` 与 `open_with_key(None)` 行为等价：字节级一致 + 往返。
    /// MS62 T1：明文新库盐为每库随机配对锚——两个独立新库在头盐区
    /// （20..52）按设计不同；等价性见证改为「盐区外逐字节相等」，入口
    /// 等价（open ≡ open_with_key(None)）语义不变。
    #[tokio::test]
    async fn open_none_equivalent_to_open_for_plaintext() {
        let dir = tempdir().unwrap();
        let a = dir.path().join("a.db");
        let b = dir.path().join("b.db");
        for path in [&a, &b] {
            let storage = if path == &a {
                FileStorage::open(path).unwrap()
            } else {
                FileStorage::open_with_key(path, None).unwrap()
            };
            let page = page_with(0xAB);
            storage.write_page(PageId(0), &page).await.unwrap();
            let read_back = storage.read_page(PageId(0)).await.unwrap();
            assert_eq!(read_back.data.as_ref(), page.data.as_ref());
            drop(storage);
        }
        let (raw_a, raw_b) = (std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
        assert_eq!(raw_a.len(), raw_b.len());
        assert_eq!(&raw_a[..20], &raw_b[..20], "header pre-salt region must match");
        assert_ne!(
            raw_a[20..52],
            raw_b[20..52],
            "per-database random salts must differ"
        );
        assert_eq!(&raw_a[52..], &raw_b[52..], "post-salt bytes must match");
    }

    /// (1) 加密库落盘形态：记录步长 4124、首记录非明文、头 flags 为加密位
    #[cfg(feature = "crypto")]
    #[tokio::test]
    async fn encrypted_db_on_disk_shape() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("enc.db");
        {
            let storage = FileStorage::open_with_key(&path, Some("pw")).unwrap();
            let page = page_with(0xA5);
            storage.write_page(PageId(0), &page).await.unwrap();
            storage.sync().await.unwrap();
        }
        let raw = std::fs::read(&path).unwrap();
        assert_eq!(
            raw.len() as u64,
            HEADER_SIZE as u64 + ENCRYPTED_PAGE_RECORD_SIZE as u64
        );
        assert_ne!(
            &raw[HEADER_SIZE..HEADER_SIZE + Page::PAGE_SIZE],
            page_with(0xA5).data.as_ref()
        );
        assert_eq!(
            u32::from_le_bytes(raw[12..16].try_into().unwrap()),
            FLAG_ENCRYPTED
        );
    }

    /// (2) 错误密钥：open 结构成功，首读页解密认证失败 `InvalidKey`
    #[cfg(feature = "crypto")]
    #[tokio::test]
    async fn wrong_key_fails_on_first_read() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("enc.db");
        {
            let storage = FileStorage::open_with_key(&path, Some("right")).unwrap();
            storage.write_page(PageId(0), &page_with(1)).await.unwrap();
        }
        let storage = FileStorage::open_with_key(&path, Some("wrong")).unwrap();
        let err = storage.read_page(PageId(0)).await.unwrap_err();
        assert!(matches!(err, StorageError::InvalidKey(_)), "got: {err:?}");
    }

    /// (3) 明文库带钥：open 期拒绝
    #[tokio::test]
    async fn plaintext_with_key_rejected() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("plain.db");
        {
            let storage = FileStorage::open(&path).unwrap();
            storage.write_page(PageId(0), &page_with(2)).await.unwrap();
        }
        let err = match FileStorage::open_with_key(&path, Some("pw")) {
            Err(e) => e,
            Ok(_) => panic!("expected InvalidKey for plaintext opened with key"),
        };
        assert!(matches!(err, StorageError::InvalidKey(_)), "got: {err:?}");
    }

    /// (4) 加密库无钥：open 期拒绝
    #[cfg(feature = "crypto")]
    #[tokio::test]
    async fn encrypted_without_key_rejected() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("enc.db");
        {
            let storage = FileStorage::open_with_key(&path, Some("pw")).unwrap();
            storage.write_page(PageId(0), &page_with(3)).await.unwrap();
        }
        let err = match FileStorage::open_with_key(&path, None) {
            Err(e) => e,
            Ok(_) => panic!("expected InvalidKey for encrypted opened without key"),
        };
        assert!(matches!(err, StorageError::InvalidKey(_)), "got: {err:?}");
    }

    #[cfg(feature = "crypto")]
    fn header_salt(path: &Path) -> [u8; 32] {
        let raw = std::fs::read(path).unwrap();
        let mut salt = [0u8; 32];
        salt.copy_from_slice(&raw[20..52]);
        salt
    }

    #[cfg(feature = "crypto")]
    fn empty_failpoint() -> IoFailPointSlot {
        Arc::new(Mutex::new(None))
    }

    /// 盐相同的派生密钥打开不接收密码，读回的页与口令打开时写入的相同。
    #[cfg(feature = "crypto")]
    #[tokio::test]
    async fn derived_open_same_salt_reads_without_password() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("enc.db");
        let page = page_with(0x5A);
        let key = {
            let storage = FileStorage::open_with_key(&path, Some("pw")).unwrap();
            storage.write_page(PageId(0), &page).await.unwrap();
            let key = storage.page_cipher().unwrap().key_bytes();
            drop(storage);
            key
        };
        let storage = FileStorage::open_derived_with_lock_io_failpoint(
            &path,
            key,
            header_salt(&path),
            None,
            empty_failpoint(),
        )
        .unwrap();
        let read_back = storage.read_page(PageId(0)).await.unwrap();
        assert_eq!(read_back.data.as_ref(), page.data.as_ref());
    }

    /// 盐不同时返回 SaltMismatch，不把被篡改的页读成 InvalidKey。
    #[cfg(feature = "crypto")]
    #[tokio::test]
    async fn derived_open_wrong_salt_skips_tampered_page() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("enc.db");
        let key = {
            let storage = FileStorage::open_with_key(&path, Some("pw")).unwrap();
            storage
                .write_page(PageId(0), &page_with(0x11))
                .await
                .unwrap();
            let key = storage.page_cipher().unwrap().key_bytes();
            drop(storage);
            key
        };
        let mut raw = std::fs::read(&path).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0x01;
        std::fs::write(&path, &raw).unwrap();
        let mut salt = [0u8; 32];
        salt.copy_from_slice(&raw[20..52]);
        salt[0] ^= 0x01;
        let err = match FileStorage::open_derived_with_lock_io_failpoint(
            &path,
            key,
            salt,
            None,
            empty_failpoint(),
        ) {
            Err(err) => err,
            Ok(_) => panic!("expected SaltMismatch for a derived open with the wrong salt"),
        };
        assert!(
            matches!(err, DerivedOpenError::SaltMismatch),
            "got: {err:?}"
        );
    }

    /// 0 字节文件的派生打开不写头，返回 InvalidKey。
    #[cfg(feature = "crypto")]
    #[test]
    fn derived_open_zero_length_does_not_write_header() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("empty.db");
        std::fs::write(&path, b"").unwrap();
        let err = match FileStorage::open_derived_with_lock_io_failpoint(
            &path,
            [9u8; 32],
            [8u8; 32],
            None,
            empty_failpoint(),
        ) {
            Err(err) => err,
            Ok(_) => panic!("expected InvalidKey for a zero-length derived open"),
        };
        assert!(
            matches!(err, DerivedOpenError::Storage(StorageError::InvalidKey(_))),
            "got: {err:?}"
        );
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
    }

    /// 明文库配全零盐做派生打开是 SaltMismatch，头仍是明文。
    #[cfg(feature = "crypto")]
    #[test]
    fn derived_open_plaintext_is_salt_mismatch() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("plain.db");
        drop(FileStorage::open(&path).unwrap());
        let before = std::fs::read(&path).unwrap();
        let err = match FileStorage::open_derived_with_lock_io_failpoint(
            &path,
            [1u8; 32],
            [0u8; 32],
            None,
            empty_failpoint(),
        ) {
            Err(err) => err,
            Ok(_) => panic!("expected SaltMismatch for a plaintext derived open"),
        };
        assert!(
            matches!(err, DerivedOpenError::SaltMismatch),
            "got: {err:?}"
        );
        let after = std::fs::read(&path).unwrap();
        assert_eq!(&after[..HEADER_SIZE], &before[..HEADER_SIZE]);
        assert_eq!(u32::from_le_bytes(after[12..16].try_into().unwrap()), 0);
    }

    /// 口令打开后的会话交得出构造时的密钥；明文和内存是 None。
    #[cfg(feature = "crypto")]
    #[tokio::test]
    async fn database_encryption_key_matches_page_cipher() {
        use crate::database::Database;
        use crate::transaction::IsolationLevel;

        let dir = tempdir().unwrap();
        let path = dir.path().join("enc.db");
        let from_db = {
            let db = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some("pw"))
                .await
                .unwrap();
            let key = db.encryption_key();
            drop(db);
            key
        };
        let storage = FileStorage::open_with_key(&path, Some("pw")).unwrap();
        let from_cipher = storage.page_cipher().unwrap().key_bytes();
        drop(storage);
        assert_eq!(from_db, Some(from_cipher));

        let salt = header_salt(&path);
        let db = Database::open_with_derived_key(
            &path,
            IsolationLevel::RepeatableRead,
            from_cipher,
            salt,
            None,
        )
        .await
        .unwrap();
        assert_eq!(db.encryption_key(), Some(from_cipher));
        db.close().await.unwrap();
        drop(db);
        let db = Database::open_readonly_with_derived_key(&path, from_cipher, salt, None)
            .await
            .unwrap();
        assert_eq!(db.encryption_key(), Some(from_cipher));
        drop(db);

        let plain = dir.path().join("plain.db");
        let db = Database::open_with_key(&plain, IsolationLevel::RepeatableRead, None)
            .await
            .unwrap();
        assert_eq!(db.encryption_key(), None);
        drop(db);

        let mem = Database::open_in_memory().await.unwrap();
        assert_eq!(mem.encryption_key(), None);
    }

    /// 同一把密钥和盐的只读派生打开能读回已提交页。
    #[cfg(feature = "crypto")]
    #[tokio::test]
    async fn derived_readonly_open_reads_existing_page() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("enc.db");
        let page = page_with(0x42);
        let key = {
            let storage = FileStorage::open_with_key(&path, Some("pw")).unwrap();
            storage.write_page(PageId(0), &page).await.unwrap();
            let key = storage.page_cipher().unwrap().key_bytes();
            drop(storage);
            key
        };
        let storage =
            FileStorage::open_readonly_derived_with_lock(&path, key, header_salt(&path), None)
                .unwrap();
        let read_back = storage.read_page(PageId(0)).await.unwrap();
        assert_eq!(read_back.data.as_ref(), page.data.as_ref());
    }

    /// ISS110：派生密钥只读打开也建立打开期水位，SELECT 看到全部存量已提交行。
    #[cfg(feature = "crypto")]
    #[tokio::test]
    async fn derived_readonly_open_sees_committed_rows() {
        use crate::database::Database;
        use crate::result::SqlOutcome;
        use crate::transaction::IsolationLevel;
        use crate::Value;

        let dir = tempdir().unwrap();
        let path = dir.path().join("enc.db");
        {
            let db = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some("pw"))
                .await
                .unwrap();
            db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, n INT)")
                .await
                .unwrap();
            db.execute_sql("INSERT INTO t VALUES (1, 10)")
                .await
                .unwrap();
            db.execute_sql("INSERT INTO t VALUES (2, 20)")
                .await
                .unwrap();
            db.close().await.unwrap();
        }
        let key = {
            let storage = FileStorage::open_with_key(&path, Some("pw")).unwrap();
            let key = storage.page_cipher().unwrap().key_bytes();
            drop(storage);
            key
        };
        let salt = header_salt(&path);
        let db = Database::open_readonly_with_derived_key(&path, key, salt, None)
            .await
            .unwrap();
        match db
            .execute_sql("SELECT id, n FROM t ORDER BY id")
            .await
            .unwrap()
        {
            SqlOutcome::Rows { rows, .. } => assert_eq!(
                rows,
                vec![
                    vec![Value::Int(1), Value::Int(10)],
                    vec![Value::Int(2), Value::Int(20)],
                ],
                "derived readonly open must see committed rows"
            ),
            other => panic!("expected rows, got {other:?}"),
        }
        drop(db);
    }

    /// (5) 密文单字节篡改：首读认证失败
    #[cfg(feature = "crypto")]
    #[tokio::test]
    async fn tampered_ciphertext_detected_on_read() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("enc.db");
        {
            let storage = FileStorage::open_with_key(&path, Some("pw")).unwrap();
            storage.write_page(PageId(0), &page_with(4)).await.unwrap();
        }
        let mut raw = std::fs::read(&path).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0x01;
        std::fs::write(&path, raw).unwrap();
        let storage = FileStorage::open_with_key(&path, Some("pw")).unwrap();
        let err = storage.read_page(PageId(0)).await.unwrap_err();
        assert!(matches!(err, StorageError::InvalidKey(_)), "got: {err:?}");
    }

    /// (6) 加密库 allocate/页数按 4124 步长
    #[cfg(feature = "crypto")]
    #[tokio::test]
    async fn encrypted_allocate_uses_4124_stride() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("enc.db");
        let storage = FileStorage::open_with_key(&path, Some("pw")).unwrap();
        let id = storage.allocate_page().await.unwrap();
        assert_eq!(id, PageId(0));
        assert_eq!(storage.page_count(), 1);
        let len = std::fs::metadata(&path).unwrap().len();
        assert_eq!(len, HEADER_SIZE as u64 + ENCRYPTED_PAGE_RECORD_SIZE as u64);
    }

    /// (8) 加密库页长度校验：数据区长度非 4124 整除 → PageSizeMismatch
    /// （expected 携带 4124；weak KDF 参数仅为测试速度，语义不受影响）
    #[cfg(feature = "crypto")]
    #[test]
    fn encrypted_db_rejects_non_record_aligned_length() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("enc.db");
        let header = FileHeader::current_encrypted([7u8; 32], 1024, 1, 1);
        let mut raw = header.encode().to_vec();
        raw.extend_from_slice(&vec![0u8; ENCRYPTED_PAGE_RECORD_SIZE + 100]);
        std::fs::write(&path, raw).unwrap();
        let err = match FileStorage::open_with_key(&path, Some("pw")) {
            Err(e) => e,
            Ok(_) => panic!("expected PageSizeMismatch for non-4124-aligned data region"),
        };
        assert!(
            matches!(
                err,
                StorageError::PageSizeMismatch {
                    expected: ENCRYPTED_PAGE_RECORD_SIZE,
                    ..
                }
            ),
            "got: {err:?}"
        );
    }

    fn page_pattern(page_num: u64, fill: u8) -> [u8; Page::PAGE_SIZE] {
        let mut data = [fill; Page::PAGE_SIZE];
        data[0] = page_num as u8;
        data
    }

    /// 短写则前进偏移继续；负值或未写完的 0 都失败。返回 `pwritev` 调用次数。
    fn pwritev_all(file: &std::fs::File, buf: &mut [u8], mut offset: u64) -> std::io::Result<u32> {
        use std::os::unix::io::AsRawFd;
        let mut calls = 0u32;
        let mut done = 0usize;
        while done < buf.len() {
            let iov = libc::iovec {
                iov_base: buf[done..].as_mut_ptr() as *mut libc::c_void,
                iov_len: buf.len() - done,
            };
            let off = libc::off_t::try_from(offset).expect("offset fits off_t");
            let n = unsafe { libc::pwritev(file.as_raw_fd(), &iov, 1, off) };
            calls += 1;
            if n < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if n == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "pwritev returned 0 before the buffer was fully written",
                ));
            }
            let n = usize::try_from(n).expect("positive pwritev length");
            if done + n > buf.len() {
                return Err(std::io::Error::other(
                    "pwritev reported more bytes than the remaining buffer",
                ));
            }
            done += n;
            offset += n as u64;
        }
        Ok(calls)
    }

    /// 连续脏页合并成一次写出；空洞页、哨兵页和排除页保持原字节。
    #[tokio::test]
    async fn contiguous_flush_coalesces_a_run_and_keeps_the_gap() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("coalesce.db");
        let storage = Arc::new(FileStorage::open(&path).unwrap());
        for expected in 0..71u64 {
            let id = storage.allocate_page().await.unwrap();
            assert_eq!(id, PageId(expected));
        }

        let original_3 = page_pattern(3, 0x31);
        let original_4 = page_pattern(4, 0x34);
        let mut page3 = Page::new(PageId(3));
        page3.data.copy_from_slice(&original_3);
        storage.write_page(PageId(3), &page3).await.unwrap();
        let mut page4 = Page::new(PageId(4));
        page4.data.copy_from_slice(&original_4);
        storage.write_page(PageId(4), &page4).await.unwrap();

        let mut sentinel = Page::new(PageId(70));
        sentinel.data.fill(0x5A);
        storage.write_page(PageId(70), &sentinel).await.unwrap();

        let pooled = Arc::clone(&storage);
        let pool = BufferPool::new(128, pooled).unwrap();
        for id in [0u64, 1, 2, 3, 4, 5] {
            pool.get_page(PageId(id)).await.unwrap();
        }
        for id in [0u64, 1, 2, 5] {
            let guard = pool.get_page(PageId(id)).await.unwrap();
            let pattern = page_pattern(id, 0xA1);
            guard.modify_page(|page| page.data.copy_from_slice(&pattern));
        }

        super::reset_page_io_counts();
        pool.flush_all().await.unwrap();
        let writes = super::page_write_count();
        assert!(
            writes < 4,
            "flush of four dirty pages wrote {writes} times"
        );

        let kept3 = storage.read_page(PageId(3)).await.unwrap();
        assert_eq!(&kept3.data[..], &original_3[..]);
        let kept4 = storage.read_page(PageId(4)).await.unwrap();
        assert_eq!(&kept4.data[..], &original_4[..]);
        for id in [0u64, 1, 2, 5] {
            let page = storage.read_page(PageId(id)).await.unwrap();
            assert_eq!(&page.data[..], &page_pattern(id, 0xA1)[..]);
        }
        let kept70 = storage.read_page(PageId(70)).await.unwrap();
        assert_eq!(&kept70.data[..], &[0x5A; Page::PAGE_SIZE][..]);

        for id in 0..64u64 {
            let guard = pool.get_page(PageId(id)).await.unwrap();
            let pattern = page_pattern(id, 0x3C);
            guard.modify_page(|page| page.data.copy_from_slice(&pattern));
        }
        super::reset_page_io_counts();
        pool.flush_all().await.unwrap();
        let writes = super::page_write_count();
        assert!(
            writes < 64,
            "flush of 64 dirty pages wrote {writes} times"
        );
        for id in 0..64u64 {
            let page = storage.read_page(PageId(id)).await.unwrap();
            assert_eq!(&page.data[..], &page_pattern(id, 0x3C)[..]);
        }

        let except_dir = tempdir().unwrap();
        let except_path = except_dir.path().join("except.db");
        let except_storage = Arc::new(FileStorage::open(&except_path).unwrap());
        for expected in 0..6u64 {
            let id = except_storage.allocate_page().await.unwrap();
            assert_eq!(id, PageId(expected));
        }
        let old_5 = page_pattern(5, 0x51);
        let mut page5 = Page::new(PageId(5));
        page5.data.copy_from_slice(&old_5);
        except_storage.write_page(PageId(5), &page5).await.unwrap();

        let except_pooled = Arc::clone(&except_storage);
        let except_pool = BufferPool::new(16, except_pooled).unwrap();
        for id in [0u64, 1, 2, 5] {
            let guard = except_pool.get_page(PageId(id)).await.unwrap();
            let fill = if id == 5 { 0xE5 } else { 0x21 };
            let pattern = page_pattern(id, fill);
            guard.modify_page(|page| page.data.copy_from_slice(&pattern));
        }
        let mut exclude = std::collections::HashSet::new();
        exclude.insert(PageId(5));
        super::reset_page_io_counts();
        except_pool.flush_all_except(&exclude).await.unwrap();
        let writes = super::page_write_count();
        assert!(
            writes < 3,
            "flush of three dirty pages wrote {writes} times"
        );
        for id in [0u64, 1, 2] {
            let page = except_storage.read_page(PageId(id)).await.unwrap();
            assert_eq!(&page.data[..], &page_pattern(id, 0x21)[..]);
        }
        let kept5 = except_storage.read_page(PageId(5)).await.unwrap();
        assert_eq!(&kept5.data[..], &old_5[..]);

        let fail_dir = tempdir().unwrap();
        let fail_path = fail_dir.path().join("failset.db");
        let fail_storage = Arc::new(FileStorage::open(&fail_path).unwrap());
        for expected in 0..5u64 {
            let id = fail_storage.allocate_page().await.unwrap();
            assert_eq!(id, PageId(expected));
        }
        let mut written_run = Vec::new();
        for id in [0u64, 1] {
            let mut page = Page::new(PageId(id));
            page.data.copy_from_slice(&page_pattern(id, 0x71));
            written_run.push(page);
        }
        fail_storage.write_page_run(written_run).await.unwrap();

        let before_3 = fail_storage.read_page(PageId(3)).await.unwrap();
        let before_4 = fail_storage.read_page(PageId(4)).await.unwrap();
        let mut failed_run = Vec::new();
        for id in [3u64, 4] {
            let mut page = Page::new(PageId(id));
            page.data.copy_from_slice(&page_pattern(id, 0xF3));
            failed_run.push(page);
        }
        *fail_storage.io_failpoint.lock().unwrap() = Some(IoFailPoint::DataWrite);
        let err = fail_storage.write_page_run(failed_run).await.unwrap_err();
        assert!(
            err.to_string().contains("injected io failure (write_page)"),
            "got: {err}"
        );
        {
            let failed = fail_storage.failed_pages.lock().unwrap();
            assert!(failed.contains(&3), "page 3 must be in the failed set");
            assert!(failed.contains(&4), "page 4 must be in the failed set");
            assert!(
                !failed.contains(&0),
                "page 0 already succeeded and must stay out of the failed set"
            );
            assert!(
                !failed.contains(&1),
                "page 1 already succeeded and must stay out of the failed set"
            );
        }
        for id in [0u64, 1] {
            let page = fail_storage.read_page(PageId(id)).await.unwrap();
            assert_eq!(&page.data[..], &page_pattern(id, 0x71)[..]);
        }
        let after_3 = fail_storage.read_page(PageId(3)).await.unwrap();
        assert_eq!(&after_3.data[..], &before_3.data[..]);
        let after_4 = fail_storage.read_page(PageId(4)).await.unwrap();
        assert_eq!(&after_4.data[..], &before_4.data[..]);
    }

    /// ISS84：进程级 `PAGE_WRITE_COUNT` 由整个测试二进制的单页写共享，
    /// 默认并行执行下会统计进同时段其他用例的写入。合并写形态改用
    /// 自带包装存储的实例内计数断言——单用例自带独立现场，不依赖
    /// 并行度，也不引入对执行顺序或并发度的假设。
    #[cfg(feature = "crypto")]
    struct RunCountingStorage {
        inner: Arc<FileStorage>,
        write_page_calls: AtomicU64,
        write_page_run_calls: AtomicU64,
    }

    #[cfg(feature = "crypto")]
    #[async_trait]
    impl AsyncStorage for RunCountingStorage {
        async fn read_page(&self, page_id: PageId) -> Result<Page> {
            self.inner.read_page(page_id).await
        }

        async fn write_page(&self, page_id: PageId, page: &Page) -> Result<()> {
            self.write_page_calls.fetch_add(1, Ordering::SeqCst);
            self.inner.write_page(page_id, page).await
        }

        async fn write_page_run(&self, pages: Vec<Page>) -> Result<()> {
            self.write_page_run_calls.fetch_add(1, Ordering::SeqCst);
            self.inner.write_page_run(pages).await
        }

        async fn allocate_page(&self) -> Result<PageId> {
            self.inner.allocate_page().await
        }

        async fn free_page(&self, page_id: PageId) -> Result<()> {
            self.inner.free_page(page_id).await
        }

        async fn sync(&self) -> Result<()> {
            self.inner.sync().await
        }

        fn page_count(&self) -> u64 {
            self.inner.page_count()
        }
    }

    /// 加密库连续两页一次刷出，同一密钥读回明文。
    #[cfg(feature = "crypto")]
    #[tokio::test]
    async fn contiguous_flush_encrypted_pages_roundtrip() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("enc-run.db");
        let storage = Arc::new(FileStorage::open_with_key(&path, Some("pw")).unwrap());
        for expected in 0..2u64 {
            let id = storage.allocate_page().await.unwrap();
            assert_eq!(id, PageId(expected));
        }
        let counted = Arc::new(RunCountingStorage {
            inner: Arc::clone(&storage),
            write_page_calls: AtomicU64::new(0),
            write_page_run_calls: AtomicU64::new(0),
        });
        let pool = BufferPool::new(8, Arc::clone(&counted) as Arc<dyn AsyncStorage>).unwrap();
        for id in 0..2u64 {
            let guard = pool.get_page(PageId(id)).await.unwrap();
            let fill = 0x11 + id as u8;
            guard.modify_page(|page| page.data.fill(fill));
        }
        pool.flush_all().await.unwrap();
        assert_eq!(
            counted.write_page_run_calls.load(Ordering::SeqCst),
            1,
            "two contiguous encrypted pages must leave in one coalesced run"
        );
        assert_eq!(
            counted.write_page_calls.load(Ordering::SeqCst),
            0,
            "coalesced flush must not fall back to per-page writes"
        );
        for id in 0..2u64 {
            let page = storage.read_page(PageId(id)).await.unwrap();
            let fill = 0x11 + id as u8;
            assert!(
                page.data.iter().all(|byte| *byte == fill),
                "page {id} did not round-trip"
            );
        }
    }

    /// 默认构建仍把连续两页交给一次合并写，并且没有启用 io_uring。
    #[tokio::test]
    async fn io_uring_feature_off_keeps_the_decided_write_path() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("feature-off.db");
        let storage = Arc::new(FileStorage::open(&path).unwrap());
        for expected in 0..2u64 {
            let id = storage.allocate_page().await.unwrap();
            assert_eq!(id, PageId(expected));
        }
        let pool = BufferPool::new(8, Arc::clone(&storage) as Arc<dyn AsyncStorage>).unwrap();
        for (id, fill) in [(0u64, 0x21u8), (1, 0x22)] {
            let guard = pool.get_page(PageId(id)).await.unwrap();
            let pattern = page_pattern(id, fill);
            guard.modify_page(|page| page.data.copy_from_slice(&pattern));
        }
        super::reset_page_io_counts();
        pool.flush_all().await.unwrap();
        let writes = super::page_write_count();
        assert!(
            writes < 2,
            "flush of two dirty pages wrote {writes} times"
        );
        for (id, fill) in [(0u64, 0x21u8), (1, 0x22)] {
            let page = storage.read_page(PageId(id)).await.unwrap();
            assert_eq!(&page.data[..], &page_pattern(id, fill)[..]);
        }
        assert!(!cfg!(feature = "io-uring"));
    }

    /// 启用 io_uring 后，合并写和单页写各完成一次，注入仍在落盘前失败。
    #[cfg(feature = "io-uring")]
    #[tokio::test]
    async fn io_uring_feature_on_write_roundtrip() {
        let plain_flush_dir = tempdir().unwrap();
        let plain_flush_path = plain_flush_dir.path().join("uring-plain-flush.db");
        let plain_flush = Arc::new(FileStorage::open(&plain_flush_path).unwrap());
        for expected in 0..2u64 {
            let id = plain_flush.allocate_page().await.unwrap();
            assert_eq!(id, PageId(expected));
        }
        let plain_flush_pool =
            BufferPool::new(8, Arc::clone(&plain_flush) as Arc<dyn AsyncStorage>).unwrap();
        for (id, fill) in [(0u64, 0x21u8), (1, 0x22)] {
            let guard = plain_flush_pool.get_page(PageId(id)).await.unwrap();
            let pattern = page_pattern(id, fill);
            guard.modify_page(|page| page.data.copy_from_slice(&pattern));
        }
        super::reset_uring_write_count();
        super::reset_page_io_counts();
        plain_flush_pool.flush_all().await.unwrap();
        assert_eq!(super::uring_write_count(), 1);
        assert_eq!(super::page_write_count(), 0);
        for (id, fill) in [(0u64, 0x21u8), (1, 0x22)] {
            let page = plain_flush.read_page(PageId(id)).await.unwrap();
            assert_eq!(&page.data[..], &page_pattern(id, fill)[..]);
        }

        let plain_page_dir = tempdir().unwrap();
        let plain_page_path = plain_page_dir.path().join("uring-plain-page.db");
        let plain_page = FileStorage::open(&plain_page_path).unwrap();
        let plain_page_id = plain_page.allocate_page().await.unwrap();
        assert_eq!(plain_page_id, PageId(0));
        let mut plain_written = Page::new(PageId(0));
        plain_written.data.copy_from_slice(&page_pattern(0, 0x41));
        super::reset_uring_write_count();
        super::reset_page_io_counts();
        plain_page
            .write_page(PageId(0), &plain_written)
            .await
            .unwrap();
        assert_eq!(super::uring_write_count(), 1);
        assert_eq!(super::page_write_count(), 0);
        let plain_read = plain_page.read_page(PageId(0)).await.unwrap();
        assert_eq!(&plain_read.data[..], &page_pattern(0, 0x41)[..]);

        let enc_flush_dir = tempdir().unwrap();
        let enc_flush_path = enc_flush_dir.path().join("uring-enc-flush.db");
        let enc_flush = Arc::new(FileStorage::open_with_key(&enc_flush_path, Some("pw")).unwrap());
        for expected in 0..2u64 {
            let id = enc_flush.allocate_page().await.unwrap();
            assert_eq!(id, PageId(expected));
        }
        let enc_flush_pool =
            BufferPool::new(8, Arc::clone(&enc_flush) as Arc<dyn AsyncStorage>).unwrap();
        for (id, fill) in [(0u64, 0x31u8), (1, 0x32)] {
            let guard = enc_flush_pool.get_page(PageId(id)).await.unwrap();
            let pattern = page_pattern(id, fill);
            guard.modify_page(|page| page.data.copy_from_slice(&pattern));
        }
        super::reset_uring_write_count();
        super::reset_page_io_counts();
        enc_flush_pool.flush_all().await.unwrap();
        assert_eq!(super::uring_write_count(), 1);
        assert_eq!(super::page_write_count(), 0);
        for (id, fill) in [(0u64, 0x31u8), (1, 0x32)] {
            let page = enc_flush.read_page(PageId(id)).await.unwrap();
            assert_eq!(&page.data[..], &page_pattern(id, fill)[..]);
        }

        let enc_page_dir = tempdir().unwrap();
        let enc_page_path = enc_page_dir.path().join("uring-enc-page.db");
        let enc_page = FileStorage::open_with_key(&enc_page_path, Some("pw")).unwrap();
        let enc_page_id = enc_page.allocate_page().await.unwrap();
        assert_eq!(enc_page_id, PageId(0));
        let mut enc_written = Page::new(PageId(0));
        enc_written.data.copy_from_slice(&page_pattern(0, 0x51));
        super::reset_uring_write_count();
        super::reset_page_io_counts();
        enc_page.write_page(PageId(0), &enc_written).await.unwrap();
        assert_eq!(super::uring_write_count(), 1);
        assert_eq!(super::page_write_count(), 0);
        let enc_read = enc_page.read_page(PageId(0)).await.unwrap();
        assert_eq!(&enc_read.data[..], &page_pattern(0, 0x51)[..]);

        let run_dir = tempdir().unwrap();
        let run_path = run_dir.path().join("uring-inject-run.db");
        let run_storage = Arc::new(FileStorage::open(&run_path).unwrap());
        for expected in 0..2u64 {
            let id = run_storage.allocate_page().await.unwrap();
            assert_eq!(id, PageId(expected));
        }
        let mut old_run = Vec::new();
        for (id, fill) in [(0u64, 0x71u8), (1, 0x72)] {
            let mut page = Page::new(PageId(id));
            page.data.copy_from_slice(&page_pattern(id, fill));
            old_run.push(page);
        }
        run_storage.write_page_run(old_run).await.unwrap();
        let mut new_run = Vec::new();
        for (id, fill) in [(0u64, 0xF1u8), (1, 0xF2)] {
            let mut page = Page::new(PageId(id));
            page.data.copy_from_slice(&page_pattern(id, fill));
            new_run.push(page);
        }
        super::reset_uring_write_count();
        super::reset_page_io_counts();
        *run_storage.io_failpoint.lock().unwrap() = Some(IoFailPoint::DataWrite);
        let run_err = run_storage.write_page_run(new_run).await.unwrap_err();
        assert!(
            run_err
                .to_string()
                .contains("injected io failure (write_page)"),
            "got: {run_err}"
        );
        assert_eq!(super::uring_write_count(), 0);
        for (id, fill) in [(0u64, 0x71u8), (1, 0x72)] {
            let page = run_storage.read_page(PageId(id)).await.unwrap();
            assert_eq!(&page.data[..], &page_pattern(id, fill)[..]);
        }
        {
            let failed = run_storage.failed_pages.lock().unwrap();
            assert!(failed.contains(&0));
            assert!(failed.contains(&1));
        }

        let page_dir = tempdir().unwrap();
        let page_path = page_dir.path().join("uring-inject-page.db");
        let page_storage = FileStorage::open(&page_path).unwrap();
        let page_id = page_storage.allocate_page().await.unwrap();
        assert_eq!(page_id, PageId(0));
        let mut old_page = Page::new(PageId(0));
        old_page.data.copy_from_slice(&page_pattern(0, 0x81));
        page_storage.write_page(PageId(0), &old_page).await.unwrap();
        let mut new_page = Page::new(PageId(0));
        new_page.data.copy_from_slice(&page_pattern(0, 0xEE));
        super::reset_uring_write_count();
        super::reset_page_io_counts();
        *page_storage.io_failpoint.lock().unwrap() = Some(IoFailPoint::DataWrite);
        let page_err = page_storage
            .write_page(PageId(0), &new_page)
            .await
            .unwrap_err();
        assert!(
            page_err
                .to_string()
                .contains("injected io failure (write_page)"),
            "got: {page_err}"
        );
        assert_eq!(super::uring_write_count(), 0);
        let kept = page_storage.read_page(PageId(0)).await.unwrap();
        assert_eq!(&kept.data[..], &page_pattern(0, 0x81)[..]);
        let failed = page_storage.failed_pages.lock().unwrap();
        assert!(failed.contains(&0));
    }

    /// 连续 64 个脏页：五次逐页刷盘和五次测试内 `pwritev` 的提交次数、写次数和耗时。
    #[ignore = "五次打印已记在 Iteration 000 的执行记录"]
    #[tokio::test]
    async fn contiguous_dirty_page_write_measure() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("measure.db");
        let storage: Arc<dyn AsyncStorage> = Arc::new(FileStorage::open(&path).unwrap());
        for expected in 0..71u64 {
            let id = storage.allocate_page().await.unwrap();
            assert_eq!(id, PageId(expected));
        }

        let mut sentinel = Page::new(PageId(70));
        sentinel.data.fill(0x5A);
        storage.write_page(PageId(70), &sentinel).await.unwrap();

        let pool = BufferPool::new(128, Arc::clone(&storage)).unwrap();
        for id in 0..64u64 {
            pool.get_page(PageId(id)).await.unwrap();
        }

        for id in 0..64u64 {
            let guard = pool.get_page(PageId(id)).await.unwrap();
            guard.mark_dirty();
        }
        super::reset_page_io_counts();
        pool.flush_all().await.unwrap();
        assert_eq!(super::page_write_count(), 64);
        super::reset_page_io_counts();

        let merged_file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        let mut rows = Vec::with_capacity(5);
        for repeat in 0..5u32 {
            let baseline_fill = (repeat + 1) as u8;
            for id in 0..64u64 {
                let guard = pool.get_page(PageId(id)).await.unwrap();
                guard.modify_page(|page| {
                    page.data[0] = id as u8;
                    page.data[1..].fill(baseline_fill);
                });
            }

            let started = std::time::Instant::now();
            pool.flush_all().await.unwrap();
            let baseline_ns = started.elapsed().as_nanos();
            let baseline_submissions = super::page_submit_count();
            let baseline_writes = super::page_write_count();
            for id in 0..64u64 {
                let page = storage.read_page(PageId(id)).await.unwrap();
                assert_eq!(&page.data[..], &page_pattern(id, baseline_fill)[..]);
            }

            let merged_fill = (repeat + 101) as u8;
            for id in 0..64u64 {
                let guard = pool.get_page(PageId(id)).await.unwrap();
                guard.modify_page(|page| {
                    page.data[0] = id as u8;
                    page.data[1..].fill(merged_fill);
                });
            }

            super::reset_page_io_counts();
            let started = std::time::Instant::now();
            let mut buf = Vec::with_capacity(64 * Page::PAGE_SIZE);
            for id in 0..64u64 {
                let guard = pool.get_page(PageId(id)).await.unwrap();
                buf.extend_from_slice(&guard.page().data[..]);
            }
            let file = merged_file.try_clone().unwrap();
            let merged_writes = tokio::task::spawn_blocking(move || {
                pwritev_all(&file, &mut buf, HEADER_SIZE as u64)
            })
            .await
            .unwrap()
            .unwrap();
            let merged_ns = started.elapsed().as_nanos();
            assert_eq!(super::page_submit_count(), 0);
            assert_eq!(super::page_write_count(), 0);

            for id in 0..64u64 {
                let page = storage.read_page(PageId(id)).await.unwrap();
                assert_eq!(&page.data[..], &page_pattern(id, merged_fill)[..]);
            }
            let gap = storage.read_page(PageId(64)).await.unwrap();
            assert_eq!(&gap.data[..], &[0u8; Page::PAGE_SIZE][..]);
            let kept = storage.read_page(PageId(70)).await.unwrap();
            assert_eq!(&kept.data[..], &[0x5A; Page::PAGE_SIZE][..]);

            let merged_submissions = 1u32;
            println!(
                "repeat={repeat} baseline_submissions={baseline_submissions} baseline_writes={baseline_writes} baseline_ns={baseline_ns} merged_submissions={merged_submissions} merged_writes={merged_writes} merged_ns={merged_ns}"
            );
            rows.push((
                baseline_submissions,
                baseline_writes,
                baseline_ns,
                merged_submissions,
                merged_writes,
                merged_ns,
            ));
        }

        super::reset_page_io_counts();
        let started = std::time::Instant::now();
        storage.sync().await.unwrap();
        let sync_ns = started.elapsed().as_nanos();
        let sync_calls = super::sync_count();
        println!("sync_calls={sync_calls} sync_ns={sync_ns}");
        assert_eq!(sync_calls, 1);
        assert!(sync_ns > 0);

        assert_eq!(rows.len(), 5);
        for (
            baseline_submissions,
            baseline_writes,
            baseline_ns,
            merged_submissions,
            merged_writes,
            merged_ns,
        ) in rows
        {
            assert_eq!(baseline_submissions, 64);
            assert_eq!(baseline_writes, 64);
            assert!(baseline_ns > 0);
            assert_eq!(merged_submissions, 1);
            assert!(merged_writes >= 1);
            assert!(merged_ns > 0);
        }
    }

    const IORING_OP_WRITE: u8 = 23;
    const IORING_ENTER_GETEVENTS: u32 = 1;

    #[repr(C)]
    #[allow(dead_code)]
    struct IoUringSqe {
        opcode: u8,
        flags: u8,
        ioprio: u16,
        fd: i32,
        off: u64,
        addr: u64,
        len: u32,
        rw_flags: u32,
        user_data: u64,
        buf_index: u16,
        personality: u16,
        splice_fd_in: i32,
        pad: [u64; 2],
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct IoUringCqe {
        user_data: u64,
        res: i32,
        flags: u32,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct IoSqringOffsets {
        head: u32,
        tail: u32,
        ring_mask: u32,
        ring_entries: u32,
        flags: u32,
        dropped: u32,
        array: u32,
        resv1: u32,
        resv2: u64,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct IoCqringOffsets {
        head: u32,
        tail: u32,
        ring_mask: u32,
        ring_entries: u32,
        overflow: u32,
        cqes: u32,
        flags: u32,
        resv1: u32,
        resv2: u64,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct IoUringParams {
        sq_entries: u32,
        cq_entries: u32,
        flags: u32,
        sq_thread_cpu: u32,
        sq_thread_idle: u32,
        features: u32,
        wq_fd: u32,
        resv: [u32; 3],
        sq_off: IoSqringOffsets,
        cq_off: IoCqringOffsets,
    }

    struct UringMaps {
        ring_fd: i32,
        sq: usize,
        sq_len: usize,
        cq: usize,
        cq_len: usize,
        sqes: usize,
        sqes_len: usize,
        sq_head_off: u32,
        sq_tail_off: u32,
        sq_ring_mask_off: u32,
        sq_array_off: u32,
        sq_entries: u32,
        cq_head_off: u32,
        cq_tail_off: u32,
        cq_ring_mask_off: u32,
        cq_cqes_off: u32,
    }

    impl Drop for UringMaps {
        fn drop(&mut self) {
            unsafe {
                if self.sq != 0 {
                    libc::munmap(self.sq as *mut libc::c_void, self.sq_len);
                    self.sq = 0;
                }
                if self.cq != 0 {
                    libc::munmap(self.cq as *mut libc::c_void, self.cq_len);
                    self.cq = 0;
                }
                if self.sqes != 0 {
                    libc::munmap(self.sqes as *mut libc::c_void, self.sqes_len);
                    self.sqes = 0;
                }
                if self.ring_fd >= 0 {
                    libc::close(self.ring_fd);
                    self.ring_fd = -1;
                }
            }
        }
    }

    fn atomic_at(base: usize, offset: u32) -> *const std::sync::atomic::AtomicU32 {
        (base + offset as usize) as *const std::sync::atomic::AtomicU32
    }

    fn ring_load(base: usize, offset: u32) -> u32 {
        unsafe { (*atomic_at(base, offset)).load(Ordering::Acquire) }
    }

    fn ring_store(base: usize, offset: u32, value: u32) {
        unsafe { (*atomic_at(base, offset)).store(value, Ordering::Release) }
    }

    fn mmap_shared(fd: i32, len: usize, offset: libc::off_t) -> *mut libc::c_void {
        unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                offset,
            )
        }
    }

    fn map_uring(fd: i32, params: &IoUringParams) -> UringMaps {
        let sq_len = params.sq_off.array as usize + params.sq_entries as usize * 4;
        let cq_len = params.cq_off.cqes as usize + params.cq_entries as usize * 16;
        let sqes_len = params.sq_entries as usize * 64;
        if params.sq_entries == 0 || params.cq_entries == 0 || sq_len == 0 || cq_len == 0 || sqes_len == 0
        {
            unsafe {
                libc::close(fd);
            }
            panic!(
                "ring map is empty: sq_entries {} cq_entries {} sq_len {sq_len} cq_len {cq_len} sqes_len {sqes_len}",
                params.sq_entries, params.cq_entries
            );
        }

        let sq = mmap_shared(fd, sq_len, 0);
        if sq == libc::MAP_FAILED {
            let err = std::io::Error::last_os_error();
            unsafe {
                libc::close(fd);
            }
            panic!("mmap sq ring failed: {err}");
        }
        let cq = mmap_shared(fd, cq_len, 0x8000000);
        if cq == libc::MAP_FAILED {
            let err = std::io::Error::last_os_error();
            unsafe {
                libc::munmap(sq, sq_len);
                libc::close(fd);
            }
            panic!("mmap cq ring failed: {err}");
        }
        let sqes = mmap_shared(fd, sqes_len, 0x10000000);
        if sqes == libc::MAP_FAILED {
            let err = std::io::Error::last_os_error();
            unsafe {
                libc::munmap(sq, sq_len);
                libc::munmap(cq, cq_len);
                libc::close(fd);
            }
            panic!("mmap sqes failed: {err}");
        }

        UringMaps {
            ring_fd: fd,
            sq: sq as usize,
            sq_len,
            cq: cq as usize,
            cq_len,
            sqes: sqes as usize,
            sqes_len,
            sq_head_off: params.sq_off.head,
            sq_tail_off: params.sq_off.tail,
            sq_ring_mask_off: params.sq_off.ring_mask,
            sq_array_off: params.sq_off.array,
            sq_entries: params.sq_entries,
            cq_head_off: params.cq_off.head,
            cq_tail_off: params.cq_off.tail,
            cq_ring_mask_off: params.cq_off.ring_mask,
            cq_cqes_off: params.cq_off.cqes,
        }
    }

    fn uring_write_all(ring: &UringMaps, fd: i32, buf: &[u8], mut offset: u64) {
        let sq_mask = ring_load(ring.sq, ring.sq_ring_mask_off);
        let cq_mask = ring_load(ring.cq, ring.cq_ring_mask_off);
        let mut done = 0usize;
        let mut user_data = 1u64;
        while done < buf.len() {
            let head = ring_load(ring.sq, ring.sq_head_off);
            let tail = ring_load(ring.sq, ring.sq_tail_off);
            assert!(
                tail.wrapping_sub(head) < ring.sq_entries,
                "submission queue is full"
            );
            let index = tail & sq_mask;
            let remaining = buf.len() - done;
            let sqe = IoUringSqe {
                opcode: IORING_OP_WRITE,
                flags: 0,
                ioprio: 0,
                fd,
                off: offset,
                addr: buf[done..].as_ptr() as u64,
                len: u32::try_from(remaining).expect("write length fits u32"),
                rw_flags: 0,
                user_data,
                buf_index: 0,
                personality: 0,
                splice_fd_in: 0,
                pad: [0; 2],
            };
            unsafe {
                let sqe_ptr = (ring.sqes + (index as usize) * std::mem::size_of::<IoUringSqe>())
                    as *mut IoUringSqe;
                sqe_ptr.write(sqe);
                let slot = atomic_at(ring.sq, ring.sq_array_off + index * 4);
                (*slot).store(index, Ordering::Relaxed);
            }
            ring_store(ring.sq, ring.sq_tail_off, tail.wrapping_add(1));

            let cq_tail_before = ring_load(ring.cq, ring.cq_tail_off);
            let entered = unsafe {
                libc::syscall(
                    libc::SYS_io_uring_enter,
                    ring.ring_fd,
                    1u32,
                    1u32,
                    IORING_ENTER_GETEVENTS,
                    0usize,
                )
            };
            assert!(
                entered >= 0,
                "io_uring_enter failed: {}",
                std::io::Error::last_os_error()
            );
            let cq_tail = ring_load(ring.cq, ring.cq_tail_off);
            assert_ne!(
                cq_tail, cq_tail_before,
                "completion queue did not advance"
            );
            let cq_head = ring_load(ring.cq, ring.cq_head_off);
            let cq_index = cq_head & cq_mask;
            let cqe = unsafe {
                let cqe_ptr = (ring.cq
                    + ring.cq_cqes_off as usize
                    + (cq_index as usize) * std::mem::size_of::<IoUringCqe>())
                    as *const IoUringCqe;
                cqe_ptr.read()
            };
            assert_eq!(cqe.user_data, user_data, "completion user_data");
            assert!(
                cqe.res > 0 && (cqe.res as usize) <= remaining,
                "completion res {} remaining {remaining}",
                cqe.res
            );
            let n = cqe.res as usize;
            done += n;
            offset += n as u64;
            ring_store(ring.cq, ring.cq_head_off, cq_head.wrapping_add(1));
            user_data = user_data.wrapping_add(1);
            if user_data == 0 {
                user_data = 1;
            }
        }
    }

    async fn assert_uring_compare_bytes(storage: &FileStorage, fill: u8) {
        for id in 0..64u64 {
            let page = storage.read_page(PageId(id)).await.unwrap();
            assert_eq!(
                &page.data[..],
                &page_pattern(id, fill)[..],
                "page {id} fill {fill}"
            );
        }
        let gap = storage.read_page(PageId(64)).await.unwrap();
        assert_eq!(&gap.data[..], &[0u8; Page::PAGE_SIZE][..]);
        let kept = storage.read_page(PageId(70)).await.unwrap();
        assert_eq!(&kept.data[..], &[0x5A; Page::PAGE_SIZE][..]);
    }

    /// 明文库页 0 到 63：五次 `flush_all` 与五次测试内 io_uring 写入的耗时。
    #[tokio::test]
    async fn io_uring_flush_compare() {
        use std::os::unix::io::AsRawFd;

        assert_eq!(std::mem::size_of::<IoUringSqe>(), 64);
        assert_eq!(std::mem::size_of::<IoUringCqe>(), 16);
        assert_eq!(std::mem::size_of::<IoUringParams>(), 120);

        let dir = tempdir().unwrap();
        let path = dir.path().join("uring-compare.db");
        let storage = Arc::new(FileStorage::open(&path).unwrap());
        for expected in 0..71u64 {
            let id = storage.allocate_page().await.unwrap();
            assert_eq!(id, PageId(expected));
        }
        let mut sentinel = Page::new(PageId(70));
        sentinel.data.fill(0x5A);
        storage.write_page(PageId(70), &sentinel).await.unwrap();

        let pooled = Arc::clone(&storage);
        let pooled: Arc<dyn AsyncStorage> = pooled;
        let pool = BufferPool::new(128, pooled).unwrap();
        for id in 0..64u64 {
            pool.get_page(PageId(id)).await.unwrap();
        }
        for id in 0..64u64 {
            let guard = pool.get_page(PageId(id)).await.unwrap();
            let pattern = page_pattern(id, 0x11);
            guard.modify_page(|page| page.data.copy_from_slice(&pattern));
        }
        pool.flush_all().await.unwrap();

        let mut params: IoUringParams = unsafe { std::mem::zeroed() };
        let setup = unsafe {
            libc::syscall(
                libc::SYS_io_uring_setup,
                8u32,
                &mut params as *mut IoUringParams,
            )
        };
        if setup < 0 {
            let code = std::io::Error::last_os_error()
                .raw_os_error()
                .expect("io_uring_setup error has no raw os error");
            println!("setup={code}");
            return;
        }
        println!("setup=ok");
        let ring_fd = i32::try_from(setup).expect("ring fd fits i32");
        let ring = map_uring(ring_fd, &params);
        let data_file = Arc::clone(&storage.file);
        let data_fd = data_file.as_raw_fd();

        for repeat in 0..5u32 {
            let flush_fill = (repeat + 1) as u8;
            for id in 0..64u64 {
                let guard = pool.get_page(PageId(id)).await.unwrap();
                let pattern = page_pattern(id, flush_fill);
                guard.modify_page(|page| page.data.copy_from_slice(&pattern));
            }
            let started = Instant::now();
            pool.flush_all().await.unwrap();
            let flush_ns = started.elapsed().as_nanos();
            assert_uring_compare_bytes(&storage, flush_fill).await;

            let uring_fill = (repeat + 101) as u8;
            for id in 0..64u64 {
                let guard = pool.get_page(PageId(id)).await.unwrap();
                let pattern = page_pattern(id, uring_fill);
                guard.modify_page(|page| page.data.copy_from_slice(&pattern));
            }
            let started = Instant::now();
            let mut buf = Vec::with_capacity(64 * Page::PAGE_SIZE);
            for id in 0..64u64 {
                let guard = pool.get_page(PageId(id)).await.unwrap();
                buf.extend_from_slice(&guard.page_data());
            }
            assert_eq!(buf.len(), 64 * Page::PAGE_SIZE);
            uring_write_all(&ring, data_fd, &buf, HEADER_SIZE as u64);
            let uring_ns = started.elapsed().as_nanos();
            assert_uring_compare_bytes(&storage, uring_fill).await;
            assert!(flush_ns > 0, "flush_ns is 0");
            assert!(uring_ns > 0, "uring_ns is 0");
            println!("repeat={repeat} flush_ns={flush_ns} uring_ns={uring_ns}");
        }
    }
}
