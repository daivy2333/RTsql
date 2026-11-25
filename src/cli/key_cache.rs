//! CLI 派生密钥限期缓存。只在 `cli` 与 `crypto` 同时启用时编译。
//!
//! 缓存文件固定 77 字节，小端：`RTk1`、版本 1、32 字节盐、32 字节密钥、
//! `expires_at`。文件里没有密码。

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::database::Database;
use crate::storage::{DerivedOpenError, FileHeader, StorageError, HEADER_SIZE};
use crate::transaction::IsolationLevel;

use super::emit_stderr;
use super::render::{render, QueryPayload};
use super::resolve::rtsql_home;
use super::{emit_stdout, kind, ExitStatus, FormatArg};

const MAGIC: &[u8; 4] = b"RTk1";
const VERSION: u8 = 1;
const RECORD_LEN: usize = 77;
const TTL_SECS: u64 = 900;
const MAX_NAME_LEN: usize = 255;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CacheRecord {
    pub salt: [u8; 32],
    pub key: [u8; 32],
    pub expires_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Expiry {
    Valid,
    Expired,
    NoClock,
}

pub(crate) fn encode_record(record: &CacheRecord) -> [u8; RECORD_LEN] {
    let mut bytes = [0u8; RECORD_LEN];
    bytes[..4].copy_from_slice(MAGIC);
    bytes[4] = VERSION;
    bytes[5..37].copy_from_slice(&record.salt);
    bytes[37..69].copy_from_slice(&record.key);
    bytes[69..77].copy_from_slice(&record.expires_at.to_le_bytes());
    bytes
}

pub(crate) fn decode_record(bytes: &[u8]) -> Result<CacheRecord, ()> {
    if bytes.len() != RECORD_LEN || &bytes[..4] != MAGIC || bytes[4] != VERSION {
        return Err(());
    }
    let mut salt = [0u8; 32];
    let mut key = [0u8; 32];
    salt.copy_from_slice(&bytes[5..37]);
    key.copy_from_slice(&bytes[37..69]);
    let expires_at = u64::from_le_bytes(bytes[69..77].try_into().expect("8 byte expiry"));
    Ok(CacheRecord {
        salt,
        key,
        expires_at,
    })
}

/// `expires_at == now` 过期，`now + 1` 有效。时钟 `Err` 不当作过期。
pub(crate) fn classify_expiry(expires_at: u64, now: Result<u64, ()>) -> Expiry {
    match now {
        Err(()) => Expiry::NoClock,
        Ok(now) if expires_at > now => Expiry::Valid,
        Ok(_) => Expiry::Expired,
    }
}

/// 身份路径操作系统字节的小写十六进制。长度大于 255 时不能作为缓存文件名。
pub(crate) fn cache_file_name(identity: &[u8]) -> Option<String> {
    if identity.len().saturating_mul(2) > MAX_NAME_LEN {
        return None;
    }
    Some(identity.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub(crate) fn now_unix() -> Result<u64, ()> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .map_err(|_| ())
}

enum Load {
    Fresh { key: [u8; 32], salt: [u8; 32] },
    Expired,
    Miss,
}

fn warn(detail: &str) {
    emit_stderr(&format!("key cache: {detail}"));
}

fn identity_path(path: &Path) -> Result<PathBuf, String> {
    if path.exists() {
        fs::canonicalize(path).map_err(|err| err.to_string())
    } else {
        Ok(path.to_path_buf())
    }
}

fn cache_path_for(identity: &Path) -> Result<Option<PathBuf>, String> {
    let name = match cache_file_name(identity.as_os_str().as_bytes()) {
        Some(name) => name,
        None => return Ok(None),
    };
    Ok(Some(rtsql_home()?.join("keys").join(name)))
}

fn read_header(path: &Path) -> Result<FileHeader, ()> {
    let mut file = File::open(path).map_err(|_| ())?;
    let mut buf = [0u8; HEADER_SIZE];
    file.read_exact(&mut buf).map_err(|_| ())?;
    FileHeader::decode(&buf).map_err(|_| ())
}

fn load_cache(path: &Path) -> Load {
    let identity = match identity_path(path) {
        Ok(identity) => identity,
        Err(message) => {
            warn(&message);
            return Load::Miss;
        }
    };
    let cache_path = match cache_path_for(&identity) {
        Ok(Some(path)) => path,
        Ok(None) => {
            warn("cache name is too long");
            return Load::Miss;
        }
        Err(message) => {
            warn(&message);
            return Load::Miss;
        }
    };
    let bytes = match fs::read(&cache_path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Load::Miss,
        Err(err) => {
            warn(&err.to_string());
            return Load::Miss;
        }
    };
    let record = match decode_record(&bytes) {
        Ok(record) => record,
        Err(()) => {
            warn("cache file is unreadable");
            return Load::Miss;
        }
    };
    match classify_expiry(record.expires_at, now_unix()) {
        Expiry::Valid => Load::Fresh {
            key: record.key,
            salt: record.salt,
        },
        Expiry::Expired => Load::Expired,
        Expiry::NoClock => {
            warn("system clock is unavailable");
            Load::Miss
        }
    }
}

fn write_atomic(dir: &Path, final_path: &Path, bytes: &[u8]) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|err| err.to_string())?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|err| err.to_string())?;
    let tmp = dir.join(format!(".tmp-{}", std::process::id()));
    let result = (|| -> Result<(), String> {
        {
            let mut file = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&tmp)
                .map_err(|err| err.to_string())?;
            file.set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(|err| err.to_string())?;
            file.write_all(bytes).map_err(|err| err.to_string())?;
            file.sync_all().map_err(|err| err.to_string())?;
        }
        fs::rename(&tmp, final_path).map_err(|err| err.to_string())?;
        fs::set_permissions(final_path, fs::Permissions::from_mode(0o600))
            .map_err(|err| err.to_string())?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn store_derived_key(path: &Path, key: [u8; 32]) -> Result<(), String> {
    let identity = identity_path(path)?;
    let cache_path = match cache_path_for(&identity)? {
        Some(path) => path,
        None => return Err("cache name is too long".to_string()),
    };
    let header = read_header(path).map_err(|_| "cannot read database header".to_string())?;
    let now = now_unix().map_err(|_| "system clock is unavailable".to_string())?;
    let expires_at = now
        .checked_add(TTL_SECS)
        .ok_or_else(|| "cache expiry overflow".to_string())?;
    let bytes = encode_record(&CacheRecord {
        salt: header.salt,
        key,
        expires_at,
    });
    let dir = cache_path
        .parent()
        .ok_or_else(|| "cache path has no parent".to_string())?;
    write_atomic(dir, &cache_path, &bytes)
}

async fn password_open(
    path: &Path,
    password: Option<&str>,
    readonly: bool,
    lock_wait: Option<Duration>,
) -> Result<Database, StorageError> {
    if readonly {
        Database::open_readonly_with_lock_wait(path, password, lock_wait).await
    } else {
        Database::open_with_lock_wait(path, IsolationLevel::RepeatableRead, password, lock_wait)
            .await
    }
}

async fn derived_open(
    path: &Path,
    key: [u8; 32],
    salt: [u8; 32],
    readonly: bool,
    lock_wait: Option<Duration>,
) -> Result<Database, DerivedOpenError> {
    if readonly {
        Database::open_readonly_with_derived_key(path, key, salt, lock_wait).await
    } else {
        Database::open_with_derived_key(path, IsolationLevel::RepeatableRead, key, salt, lock_wait)
            .await
    }
}

/// 主库和 ATTACH 共用的打开。`:memory:` 不进入这里。
/// 已提供口令时不读缓存；成功且会话持有派生密钥时才写缓存。
pub(crate) async fn open_database(
    path: &Path,
    password: Option<&str>,
    readonly: bool,
    lock_wait: Option<Duration>,
) -> Result<Database, StorageError> {
    if password.is_some() {
        let db = password_open(path, password, readonly, lock_wait).await?;
        if let Some(key) = db.encryption_key() {
            if let Err(message) = store_derived_key(path, key) {
                warn(&message);
            }
        }
        return Ok(db);
    }

    match load_cache(path) {
        Load::Fresh { key, salt } => open_from_fresh(path, key, salt, readonly, lock_wait).await,
        Load::Expired => match password_open(path, None, readonly, lock_wait).await {
            Err(StorageError::InvalidKey(_)) => Err(StorageError::InvalidKey(format!(
                "key cache expired, supply --key, --password-file, or RTSQL_KEY: {}",
                path.display()
            ))),
            other => other,
        },
        Load::Miss => password_open(path, None, readonly, lock_wait).await,
    }
}

/// `key set`、`key remove`、`key status`。`set` 使用调用方已经解析的口令，
/// 直接口令打开，不读缓存。
pub(crate) async fn run_key_command(
    action: &super::KeyCommand,
    format: Option<FormatArg>,
    password: Option<&str>,
    lock_wait: Option<Duration>,
) -> ExitStatus {
    match action {
        super::KeyCommand::Set { db } => key_set(db, password, lock_wait).await,
        super::KeyCommand::Remove { db } => key_remove(db),
        super::KeyCommand::Status { db } => key_status(db, format),
    }
}

fn resolved_db(db: &str) -> Result<PathBuf, ExitStatus> {
    super::resolve::resolve_db_path(db).map_err(ExitStatus::General)
}

/// `delete` 查询缓存文件。名字过长、基目录解析失败或规范路径取不到时返回
/// `None`，不写 stderr。身份和文件名与打开路径相同。
pub(super) fn cache_path_for_delete(db_path: &Path) -> Option<PathBuf> {
    let identity = identity_path(db_path).ok()?;
    cache_path_for(&identity).ok().flatten()
}

fn cache_file_of(db_path: &Path) -> Result<PathBuf, ExitStatus> {
    let identity = identity_path(db_path).map_err(ExitStatus::General)?;
    match cache_path_for(&identity) {
        Ok(Some(path)) => Ok(path),
        Ok(None) => Err(ExitStatus::General("cache name is too long".to_string())),
        Err(message) => Err(ExitStatus::General(message)),
    }
}

async fn key_set(
    db: &str,
    password: Option<&str>,
    lock_wait: Option<Duration>,
) -> ExitStatus {
    let db_path = match resolved_db(db) {
        Ok(path) => path,
        Err(status) => return status,
    };
    if !db_path.exists() {
        return ExitStatus::General(format!("{} does not exist", db_path.display()));
    }
    let database = match Database::open_with_lock_wait(
        &db_path,
        IsolationLevel::RepeatableRead,
        password,
        lock_wait,
    )
    .await
    {
        Ok(database) => database,
        Err(err) => return super::open_error_status(&db_path, err),
    };
    let Some(key) = database.encryption_key() else {
        let _ = database.close().await;
        return ExitStatus::InvalidKey(format!(
            "database is not encrypted: {}",
            db_path.display()
        ));
    };
    let stored = store_derived_key(&db_path, key);
    let closed = database.close().await;
    if let Err(message) = stored {
        return ExitStatus::General(message);
    }
    if let Err(err) = closed {
        return ExitStatus::General(format!("failed to close {}: {err}", db_path.display()));
    }
    ExitStatus::Success
}

fn key_remove(db: &str) -> ExitStatus {
    let db_path = match resolved_db(db) {
        Ok(path) => path,
        Err(status) => return status,
    };
    let cache_path = match cache_file_of(&db_path) {
        Ok(path) => path,
        Err(status) => return status,
    };
    let shown = cache_path.display().to_string();
    let line = match fs::remove_file(&cache_path) {
        Ok(()) => format!("removed {shown}"),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => format!("absent {shown}"),
        Err(err) => {
            return ExitStatus::General(format!("failed to remove {shown}: {err}"));
        }
    };
    match emit_stdout(&line) {
        Ok(()) => ExitStatus::Success,
        Err(err) => ExitStatus::General(err),
    }
}

fn key_status(db: &str, format: Option<FormatArg>) -> ExitStatus {
    let db_path = match resolved_db(db) {
        Ok(path) => path,
        Err(status) => return status,
    };
    let cache_path = match cache_file_of(&db_path) {
        Ok(path) => path,
        Err(status) => return status,
    };
    let (state, expires_at, salt_match) = match status_row(&db_path, &cache_path) {
        Ok(row) => row,
        Err(status) => return status,
    };
    let columns = ["database", "cache", "state", "expires_at", "salt_match"].map(str::to_string);
    let row = vec![
        serde_json::Value::String(db_path.display().to_string()),
        serde_json::Value::String(cache_path.display().to_string()),
        serde_json::Value::String(state.to_string()),
        expires_at,
        serde_json::Value::String(salt_match.to_string()),
    ];
    let text = render(kind(format), &columns, &QueryPayload::Rows(vec![row]));
    match emit_stdout(&text) {
        Ok(()) => ExitStatus::Success,
        Err(err) => ExitStatus::General(err),
    }
}

fn status_row(
    db_path: &Path,
    cache_path: &Path,
) -> Result<(&'static str, serde_json::Value, &'static str), ExitStatus> {
    let bytes = match fs::read(cache_path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(("absent", serde_json::Value::Null, "unknown"));
        }
        Err(err) => {
            return Err(ExitStatus::General(format!(
                "failed to read cache {}: {err}",
                cache_path.display()
            )));
        }
    };
    let record = match decode_record(&bytes) {
        Ok(record) => record,
        Err(()) => return Ok(("unreadable", serde_json::Value::Null, "unknown")),
    };
    let now = now_unix().map_err(|_| ExitStatus::General("system clock is unavailable".to_string()))?;
    let salt_match = match read_header(db_path) {
        Ok(header) if header.salt == record.salt => "yes",
        Ok(_) => "no",
        Err(()) => "unknown",
    };
    let state = if record.expires_at <= now {
        "expired"
    } else if salt_match == "no" {
        "salt-mismatch"
    } else {
        "active"
    };
    Ok((
        state,
        serde_json::Value::Number(record.expires_at.into()),
        salt_match,
    ))
}

async fn open_from_fresh(
    path: &Path,
    key: [u8; 32],
    salt: [u8; 32],
    readonly: bool,
    lock_wait: Option<Duration>,
) -> Result<Database, StorageError> {
    let header_salt = read_header(path).ok().map(|header| header.salt);
    if header_salt != Some(salt) {
        return password_open(path, None, readonly, lock_wait).await;
    }
    match derived_open(path, key, salt, readonly, lock_wait).await {
        Ok(db) => Ok(db),
        Err(DerivedOpenError::SaltMismatch) => password_open(path, None, readonly, lock_wait).await,
        Err(DerivedOpenError::Storage(err)) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transaction::IsolationLevel;

    fn sample() -> CacheRecord {
        CacheRecord {
            salt: [0x11; 32],
            key: [0x22; 32],
            expires_at: 1_700_000_000,
        }
    }

    #[test]
    fn cache_record_roundtrip() {
        let record = sample();
        let bytes = encode_record(&record);
        assert_eq!(bytes.len(), 77);
        assert_eq!(&bytes[..4], b"RTk1");
        assert_eq!(bytes[4], 1);
        assert_eq!(decode_record(&bytes), Ok(record));
    }

    #[test]
    fn bad_magic_version_or_length_is_unreadable() {
        let bytes = encode_record(&sample());
        let mut magic = bytes;
        magic[0] ^= 0x01;
        assert!(decode_record(&magic).is_err());
        let mut version = bytes;
        version[4] = 2;
        assert!(decode_record(&version).is_err());
        assert!(decode_record(&bytes[..76]).is_err());
        let mut longer = bytes.to_vec();
        longer.push(0);
        assert!(decode_record(&longer).is_err());
    }

    #[test]
    fn expiry_equal_now_is_expired_and_next_second_is_valid() {
        let now = 50u64;
        assert_eq!(classify_expiry(now, Ok(now)), Expiry::Expired);
        assert_eq!(classify_expiry(now + 1, Ok(now)), Expiry::Valid);
    }

    #[test]
    fn clock_failure_is_treated_as_no_cache() {
        assert_eq!(classify_expiry(u64::MAX, Err(())), Expiry::NoClock);
    }

    #[test]
    fn cache_name_is_lowercase_hex() {
        let name = cache_file_name(&[0xAB, 0xCD]).unwrap();
        assert_eq!(name, "abcd");
        assert!(name
            .chars()
            .all(|ch| ch.is_ascii_hexdigit() && !ch.is_ascii_uppercase()));
    }

    #[test]
    fn identity_length_limit() {
        assert!(cache_file_name(&[0u8; 128]).is_none());
        let accepted = cache_file_name(&[0u8; 127]).unwrap();
        assert_eq!(accepted.len(), 254);
    }

    #[tokio::test]
    async fn key_library_open_ignores_cache() {
        struct HomeGuard(Option<std::ffi::OsString>);
        impl Drop for HomeGuard {
            fn drop(&mut self) {
                match &self.0 {
                    Some(value) => std::env::set_var("RTSQL_HOME", value),
                    None => std::env::remove_var("RTSQL_HOME"),
                }
            }
        }
        let _home = HomeGuard(std::env::var_os("RTSQL_HOME"));
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("RTSQL_HOME", dir.path());

        let db_path = dir.path().join("enc.db");
        let key = {
            let db = Database::open_with_key(&db_path, IsolationLevel::RepeatableRead, Some("pw"))
                .await
                .unwrap();
            let key = db.encryption_key().unwrap();
            db.close().await.unwrap();
            key
        };
        let header = read_header(&db_path).unwrap();
        let now = now_unix().unwrap();
        let bytes = encode_record(&CacheRecord {
            salt: header.salt,
            key,
            expires_at: now + TTL_SECS,
        });
        let identity = fs::canonicalize(&db_path).unwrap();
        let name = cache_file_name(identity.as_os_str().as_bytes()).unwrap();
        let cache_path = dir.path().join("keys").join(name);
        fs::create_dir_all(cache_path.parent().unwrap()).unwrap();
        fs::write(&cache_path, bytes).unwrap();
        let before = fs::read(&cache_path).unwrap();

        let opened = Database::open_with_key(&db_path, IsolationLevel::RepeatableRead, None).await;
        match opened {
            Err(StorageError::InvalidKey(_)) => {}
            Err(err) => panic!("expected InvalidKey, got {err}"),
            Ok(_) => panic!("library open must ignore the CLI cache"),
        }
        assert_eq!(fs::read(&cache_path).unwrap(), before);
    }
}
