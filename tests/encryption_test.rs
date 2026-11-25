//! Integration tests for MS17 Iteration 000 — `database-encryption` lib surface.
//!
//! RED per Plan Context T4: `Database::open_with_key` does not exist yet
//! (compile RED). Scenarios: encrypted CRUD + restart roundtrip, wrong-key /
//! mode-mismatch rejection, tampered ciphertext detection, lock precedence
//! over key errors, plaintext companions, and the dump→restore-encrypted
//! migration path at lib level (CLI end-to-end is witnessed by the T5
//! cli_test group).

#![cfg(feature = "network")]
use rtsql::database::Database;
use rtsql::network::protocol::{to_response, Response};
use rtsql::storage::StorageError;
use rtsql::transaction::IsolationLevel;
use rtsql::wal::{WalReader, WalRecord, WalWriter};
use tempfile::tempdir;

const KEY: &str = "pw";

fn assert_affected(resp: Response, what: &str, expected: u64) {
    match resp {
        Response::AffectedRows { count } => assert_eq!(count, expected, "{what}"),
        Response::Error { message, .. } => panic!("{what} failed: {message}"),
        other => panic!("{what}: unexpected response {other:?}"),
    }
}

fn rows(resp: Response, what: &str) -> Vec<Vec<serde_json::Value>> {
    match resp {
        Response::QueryResult { rows } => rows,
        Response::Error { message, .. } => panic!("{what} failed: {message}"),
        other => panic!("{what}: unexpected response {other:?}"),
    }
}

async fn create_t(db: &Database) {
    let resp = to_response(
        db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, n INT)")
            .await,
    );
    assert!(
        !matches!(resp, Response::Error { .. }),
        "create table failed: {resp:?}"
    );
}

fn row(id: i64, n: i64) -> Vec<serde_json::Value> {
    vec![serde_json::json!(id), serde_json::json!(n)]
}

/// (1) 加密库 CRUD + close → 正确密钥重开数据完整（restart 往返）
#[tokio::test]
async fn encrypted_crud_and_restart_roundtrip() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("enc.db");
    {
        let db = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(KEY))
            .await
            .unwrap();
        create_t(&db).await;
        assert_affected(
            to_response(db.execute_sql("INSERT INTO t VALUES (1, 10)").await),
            "insert 1",
            1,
        );
        assert_affected(
            to_response(db.execute_sql("INSERT INTO t VALUES (2, 20)").await),
            "insert 2",
            1,
        );
        db.close().await.unwrap();
    }
    let db = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(KEY))
        .await
        .unwrap();
    let scan = rows(
        to_response(db.execute_sql("SELECT * FROM t").await),
        "reopen scan",
    );
    assert_eq!(scan, vec![row(1, 10), row(2, 20)]);
}

/// (2) 错误密钥重开：打开期拒绝 `InvalidKey`
#[tokio::test]
async fn wrong_key_reopen_rejected() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("enc.db");
    {
        let db = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(KEY))
            .await
            .unwrap();
        create_t(&db).await;
        assert_affected(
            to_response(db.execute_sql("INSERT INTO t VALUES (1, 10)").await),
            "insert",
            1,
        );
        db.close().await.unwrap();
    }
    let err =
        match Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some("wrong")).await {
            Err(e) => e,
            Ok(_) => panic!("expected InvalidKey for wrong key"),
        };
    assert!(matches!(err, StorageError::InvalidKey(_)), "got: {err:?}");
}

/// (3) 明文带钥 / 加密无钥：打开期显式拒绝（明密互斥）
#[tokio::test]
async fn mode_mismatch_rejected() {
    let dir = tempdir().unwrap();
    let plain = dir.path().join("plain.db");
    {
        let db = Database::open(&plain).await.unwrap();
        create_t(&db).await;
        db.close().await.unwrap();
    }
    let err = match Database::open_with_key(&plain, IsolationLevel::RepeatableRead, Some(KEY)).await
    {
        Err(e) => e,
        Ok(_) => panic!("expected InvalidKey for plaintext opened with key"),
    };
    assert!(matches!(err, StorageError::InvalidKey(_)), "got: {err:?}");

    let enc = dir.path().join("enc.db");
    {
        let db = Database::open_with_key(&enc, IsolationLevel::RepeatableRead, Some(KEY))
            .await
            .unwrap();
        create_t(&db).await;
        db.close().await.unwrap();
    }
    let err = match Database::open_with_key(&enc, IsolationLevel::RepeatableRead, None).await {
        Err(e) => e,
        Ok(_) => panic!("expected InvalidKey for encrypted opened without key"),
    };
    assert!(matches!(err, StorageError::InvalidKey(_)), "got: {err:?}");
}

/// (4) 篡改密文页：reopen 后读触发表时认证失败
#[tokio::test]
async fn tampered_ciphertext_page_detected_on_read() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("enc.db");
    {
        let db = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(KEY))
            .await
            .unwrap();
        create_t(&db).await;
        assert_affected(
            to_response(db.execute_sql("INSERT INTO t VALUES (1, 10)").await),
            "insert",
            1,
        );
        db.close().await.unwrap();
    }
    // 翻转首个用户数据页（页 2——catalog 页 0/1 之后的记录）tag 区的
    // 最后一个字节：catalog 不受影响，打开成功而数据读取失败
    const RECORD_SIZE: usize = 4124; // 12B nonce + 4096B 页 + 16B tag
    let mut raw = std::fs::read(&path).unwrap();
    let data_record = 64 + 2 * RECORD_SIZE + (RECORD_SIZE - 1);
    raw[data_record] ^= 0x01;
    std::fs::write(&path, raw).unwrap();

    let db = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(KEY))
        .await
        .unwrap();
    match to_response(db.execute_sql("SELECT * FROM t").await) {
        Response::Error { message, .. } => {
            assert!(message.contains("invalid key"), "got: {message}");
            assert!(
                message.contains("wrong key or corrupted page"),
                "got: {message}"
            );
        }
        other => panic!("expected error on tampered page, got {other:?}"),
    }
}

/// (5) 锁冲突优先于密钥错误：持锁者占用加密库时第二开报 `DatabaseLocked`
#[tokio::test]
async fn lock_conflict_takes_precedence_over_key_errors() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("enc.db");
    let holder = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(KEY))
        .await
        .unwrap();
    create_t(&holder).await;

    let err = match Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(KEY)).await
    {
        Err(e) => e,
        Ok(_) => panic!("expected DatabaseLocked while holder alive"),
    };
    assert!(
        matches!(err, StorageError::DatabaseLocked(_)),
        "got: {err:?}"
    );
}

/// (6) 加密库 close 后的 `.checkpoint` 是 56 字节密封位点，以 `RTs1` 开头。
#[tokio::test]
async fn companion_files_stay_in_existing_plaintext_format() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("enc.db");
    {
        let db = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(KEY))
            .await
            .unwrap();
        create_t(&db).await;
        assert_affected(
            to_response(db.execute_sql("INSERT INTO t VALUES (1, 10)").await),
            "insert",
            1,
        );
        db.close().await.unwrap();
    }
    let wal_path = path.with_extension("wal");
    let checkpoint_path = path.with_extension("checkpoint");
    assert!(wal_path.exists(), "wal companion must exist");
    assert!(
        checkpoint_path.exists(),
        "checkpoint companion must exist after close()"
    );
    let site = std::fs::read(&checkpoint_path).unwrap();
    assert_eq!(site.len(), 56, "sealed checkpoint site is 56 bytes");
    assert_eq!(&site[..4], b"RTs1", "sealed checkpoint starts with RTs1");
}

/// (7) 迁移路径（lib 级等价）：明文库 dump 文本逐语句执行进
/// `open_with_key` 空目标 → 行集一致（CLI 端到端由 T5 cli_test 见证）
#[tokio::test]
async fn plaintext_dump_to_encrypted_target_migration() {
    let dir = tempdir().unwrap();
    let plain = dir.path().join("plain.db");
    let enc = dir.path().join("enc.db");
    {
        let db = Database::open(&plain).await.unwrap();
        create_t(&db).await;
        assert_affected(
            to_response(db.execute_sql("INSERT INTO t VALUES (1, 10)").await),
            "insert 1",
            1,
        );
        assert_affected(
            to_response(db.execute_sql("INSERT INTO t VALUES (2, 20)").await),
            "insert 2",
            1,
        );
        db.close().await.unwrap();
    }
    // lifecycle dump 同形态语句流（DDL + INSERT；INT 列字面量形态一致）
    let dump_statements = [
        "CREATE TABLE t (id INT PRIMARY KEY, n INT)",
        "INSERT INTO t VALUES (1, 10)",
        "INSERT INTO t VALUES (2, 20)",
    ];
    {
        let target = Database::open_with_key(&enc, IsolationLevel::RepeatableRead, Some(KEY))
            .await
            .unwrap();
        for stmt in dump_statements {
            let resp = to_response(target.execute_sql(stmt).await);
            assert!(
                !matches!(resp, Response::Error { .. }),
                "restore statement '{stmt}' failed: {resp:?}"
            );
        }
        target.close().await.unwrap();
    }
    let src = Database::open(&plain).await.unwrap();
    let dst = Database::open_with_key(&enc, IsolationLevel::RepeatableRead, Some(KEY))
        .await
        .unwrap();
    let src_rows = rows(
        to_response(src.execute_sql("SELECT * FROM t").await),
        "source scan",
    );
    let dst_rows = rows(
        to_response(dst.execute_sql("SELECT * FROM t").await),
        "target scan",
    );
    assert_eq!(src_rows, dst_rows);
}

const SECRET_ROW: &str = "sidecar-secret-row";

fn wal_contains_secret(path: &std::path::Path) -> bool {
    let wal = std::fs::read(path.with_extension("wal")).unwrap();
    let secret = SECRET_ROW.as_bytes();
    wal.windows(secret.len()).any(|window| window == secret)
}

/// 加密库提交后的 `.wal` 不含行文本；close 再重开仍能查到该行，位点是 56 字节且以 `RTs1` 开头。
#[tokio::test]
async fn encrypted_wal_hides_row_and_replays() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("enc.db");
    {
        let db = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(KEY))
            .await
            .unwrap();
        let created = to_response(
            db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, note STRING)")
                .await,
        );
        assert!(
            !matches!(created, Response::Error { .. }),
            "create table failed: {created:?}"
        );
        assert_affected(
            to_response(
                db.execute_sql(&format!("INSERT INTO t VALUES (1, '{SECRET_ROW}')"))
                    .await,
            ),
            "insert",
            1,
        );
        assert!(
            !wal_contains_secret(&path),
            "sealed wal must not contain the row text before close"
        );
        db.close().await.unwrap();
    }
    let site = std::fs::read(path.with_extension("checkpoint")).unwrap();
    assert_eq!(site.len(), 56, "sealed checkpoint site is 56 bytes");
    assert_eq!(&site[..4], b"RTs1", "sealed checkpoint starts with RTs1");
    let db = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(KEY))
        .await
        .unwrap();
    let scan = rows(
        to_response(db.execute_sql("SELECT note FROM t").await),
        "reopen scan",
    );
    assert_eq!(scan, vec![vec![serde_json::json!(SECRET_ROW)]]);
}

/// 干净关闭后的密封 WAL，错误密钥只读打开仍是 `InvalidKey`。
#[tokio::test]
async fn wrong_key_readonly_sealed_wal_is_invalid_key() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("enc.db");
    {
        let db = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(KEY))
            .await
            .unwrap();
        create_t(&db).await;
        assert_affected(
            to_response(db.execute_sql("INSERT INTO t VALUES (1, 10)").await),
            "insert",
            1,
        );
        db.close().await.unwrap();
    }
    let err = match Database::open_readonly_with_key(&path, Some("wrong")).await {
        Err(e) => e,
        Ok(_) => panic!("expected InvalidKey for wrong readonly key"),
    };
    assert!(
        matches!(err, StorageError::InvalidKey(_)),
        "got: {err:?}"
    );
}

/// 正确密钥只读打开干净关闭的加密库，能查到已提交的行。
#[tokio::test]
async fn readonly_sealed_checkpoint_reads_committed_row() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("enc.db");
    {
        let db = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(KEY))
            .await
            .unwrap();
        let created = to_response(
            db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, note STRING)")
                .await,
        );
        assert!(
            !matches!(created, Response::Error { .. }),
            "create table failed: {created:?}"
        );
        assert_affected(
            to_response(
                db.execute_sql(&format!("INSERT INTO t VALUES (1, '{SECRET_ROW}')"))
                    .await,
            ),
            "insert",
            1,
        );
        db.close().await.unwrap();
    }
    let db = Database::open_readonly_with_key(&path, Some(KEY))
        .await
        .unwrap();
    let scan = rows(
        to_response(db.execute_sql("SELECT note FROM t").await),
        "readonly scan",
    );
    assert_eq!(scan, vec![vec![serde_json::json!(SECRET_ROW)]]);
}

/// 翻转密封帧 1 字节后，读写打开失败，且错误不是 `InvalidKey`。
#[tokio::test]
async fn tampered_sealed_wal_open_is_not_invalid_key() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("enc.db");
    {
        let db = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(KEY))
            .await
            .unwrap();
        create_t(&db).await;
        assert_affected(
            to_response(db.execute_sql("INSERT INTO t VALUES (1, 10)").await),
            "insert",
            1,
        );
        db.close().await.unwrap();
    }
    let wal_path = path.with_extension("wal");
    let mut wal = std::fs::read(&wal_path).unwrap();
    assert_eq!(wal.first().copied(), Some(0xE1), "checkpoint marker is sealed");
    let last = wal.len() - 1;
    wal[last] ^= 0x01;
    std::fs::write(&wal_path, wal).unwrap();
    let err = match Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(KEY)).await
    {
        Err(e) => e,
        Ok(_) => panic!("expected sealed-frame authentication failure"),
    };
    assert!(
        !matches!(err, StorageError::InvalidKey(_)),
        "tampered frame must not be InvalidKey, got: {err:?}"
    );
}

/// 把明文库里已提交的 Begin/Insert/Commit 按加密库 WAL 末尾的新偏移追加，重开能查到该行。
#[tokio::test]
async fn plaintext_frames_appended_to_sealed_wal_replay() {
    let dir = tempdir().unwrap();
    let plain = dir.path().join("plain.db");
    let enc = dir.path().join("enc.db");
    let copied = {
        let db = Database::open(&plain).await.unwrap();
        let created = to_response(
            db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, note STRING)")
                .await,
        );
        assert!(
            !matches!(created, Response::Error { .. }),
            "create plaintext table failed: {created:?}"
        );
        assert_affected(
            to_response(
                db.execute_sql(&format!("INSERT INTO t VALUES (1, '{SECRET_ROW}')"))
                    .await,
            ),
            "plaintext insert",
            1,
        );
        let mut reader = WalReader::open(&plain.with_extension("wal")).unwrap();
        let records = reader.read_all().unwrap();
        let secret = SECRET_ROW.as_bytes();
        let tx_id = records
            .iter()
            .find_map(|record| match record {
                WalRecord::Insert { tx_id, tuple_data, .. }
                    if tuple_data.windows(secret.len()).any(|window| window == secret) =>
                {
                    Some(*tx_id)
                }
                _ => None,
            })
            .expect("plaintext wal contains the committed row");
        let copied: Vec<WalRecord> = records
            .into_iter()
            .filter(|record| {
                record.tx_id() == tx_id
                    && matches!(
                        record,
                        WalRecord::BeginTxn { .. }
                            | WalRecord::Insert { .. }
                            | WalRecord::CommitTxn { .. }
                    )
            })
            .collect();
        assert!(
            copied.iter().any(|record| matches!(record, WalRecord::BeginTxn { .. }))
                && copied
                    .iter()
                    .any(|record| matches!(record, WalRecord::CommitTxn { .. })),
            "copied records: {copied:?}"
        );
        db.close().await.unwrap();
        copied
    };

    {
        let db = Database::open_with_key(&enc, IsolationLevel::RepeatableRead, Some(KEY))
            .await
            .unwrap();
        let created = to_response(
            db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, note STRING)")
                .await,
        );
        assert!(
            !matches!(created, Response::Error { .. }),
            "create encrypted table failed: {created:?}"
        );
        db.close().await.unwrap();
    }

    let wal_path = enc.with_extension("wal");
    let mut offset = std::fs::metadata(&wal_path).unwrap().len();
    let writer = WalWriter::open(&enc).unwrap();
    for record in copied {
        let frame_len = record.serialize_with_lsn(offset).len() as u64;
        writer
            .write_batch(vec![(offset, record)])
            .await
            .unwrap();
        offset += frame_len;
    }
    drop(writer);

    let db = Database::open_with_key(&enc, IsolationLevel::RepeatableRead, Some(KEY))
        .await
        .unwrap();
    let scan = rows(
        to_response(db.execute_sql("SELECT note FROM t").await),
        "replayed scan",
    );
    assert_eq!(scan, vec![vec![serde_json::json!(SECRET_ROW)]]);
}

const KEPT_ROW: &str = "kept-row";
const LEGACY_SITE_ROW: &str = "legacy-site-row";

/// 按 `plaintext_frames_appended_to_sealed_wal_replay` 的方式，把一行
/// `legacy-site-row` 的明文 Begin/Insert/Commit 追加到加密库 WAL 末尾。
/// 返回追加后的 WAL 长度，作为位点 LSN。
async fn append_legacy_site_row(enc: &std::path::Path) -> u64 {
    let plain_dir = tempdir().unwrap();
    let plain = plain_dir.path().join("plain.db");
    let copied = {
        let db = Database::open(&plain).await.unwrap();
        let created = to_response(
            db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, note STRING)")
                .await,
        );
        assert!(
            !matches!(created, Response::Error { .. }),
            "create plaintext table failed: {created:?}"
        );
        assert_affected(
            to_response(
                db.execute_sql(&format!(
                    "INSERT INTO t VALUES (1, '{LEGACY_SITE_ROW}')"
                ))
                .await,
            ),
            "plaintext insert",
            1,
        );
        let mut reader = WalReader::open(&plain.with_extension("wal")).unwrap();
        let records = reader.read_all().unwrap();
        let secret = LEGACY_SITE_ROW.as_bytes();
        let tx_id = records
            .iter()
            .find_map(|record| match record {
                WalRecord::Insert {
                    tx_id, tuple_data, ..
                } if tuple_data.windows(secret.len()).any(|window| window == secret) => {
                    Some(*tx_id)
                }
                _ => None,
            })
            .expect("plaintext wal contains the legacy row");
        let copied: Vec<WalRecord> = records
            .into_iter()
            .filter(|record| {
                record.tx_id() == tx_id
                    && matches!(
                        record,
                        WalRecord::BeginTxn { .. }
                            | WalRecord::Insert { .. }
                            | WalRecord::CommitTxn { .. }
                    )
            })
            .collect();
        assert!(
            copied
                .iter()
                .any(|record| matches!(record, WalRecord::BeginTxn { .. }))
                && copied
                    .iter()
                    .any(|record| matches!(record, WalRecord::CommitTxn { .. })),
            "copied records: {copied:?}"
        );
        db.close().await.unwrap();
        copied
    };

    let wal_path = enc.with_extension("wal");
    let mut offset = std::fs::metadata(&wal_path).unwrap().len();
    let writer = WalWriter::open(enc).unwrap();
    for record in copied {
        let frame_len = record.serialize_with_lsn(offset).len() as u64;
        writer.write_batch(vec![(offset, record)]).await.unwrap();
        offset += frame_len;
    }
    drop(writer);
    let wal_len = std::fs::metadata(&wal_path).unwrap().len();
    assert_eq!(wal_len, offset, "appended wal length");
    wal_len
}

async fn reopen_with_legacy_site(site_len: usize) {
    let dir = tempdir().unwrap();
    let path = dir.path().join("enc.db");
    {
        let db = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(KEY))
            .await
            .unwrap();
        let created = to_response(
            db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, note STRING)")
                .await,
        );
        assert!(
            !matches!(created, Response::Error { .. }),
            "create encrypted table failed: {created:?}"
        );
        assert_affected(
            to_response(
                db.execute_sql(&format!("INSERT INTO t VALUES (1, '{KEPT_ROW}')"))
                    .await,
            ),
            "insert kept row",
            1,
        );
        db.close().await.unwrap();
    }

    let wal_len = append_legacy_site_row(&path).await;
    let mut site = vec![0u8; site_len];
    site[..8].copy_from_slice(&wal_len.to_le_bytes());
    site[8..16].copy_from_slice(&1u64.to_le_bytes());
    if site_len == 24 {
        site[16..24].copy_from_slice(&424242u64.to_le_bytes());
    }
    std::fs::write(path.with_extension("checkpoint"), &site).unwrap();

    let db = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(KEY))
        .await
        .unwrap();
    let scan = rows(
        to_response(db.execute_sql("SELECT note FROM t").await),
        "legacy site scan",
    );
    assert_eq!(
        scan,
        vec![vec![serde_json::json!(KEPT_ROW)]],
        "kept-row stays and legacy-site-row is not replayed"
    );
    let tx_id = db.transaction_manager.current_tx_id();
    if site_len == 24 {
        assert!(
            tx_id >= 424242,
            "24-byte site watermark must advance the allocator, got {tx_id}"
        );
    } else {
        assert!(
            tx_id < 424242,
            "16-byte site must not carry the watermark, got {tx_id}"
        );
    }
}

/// 加密库上的 16 字节和 24 字节旧明文位点仍过滤 WAL 前缀；只有 24 字节位点推进事务号。
#[tokio::test]
async fn legacy_plaintext_site_filters_wal_and_carries_watermark() {
    reopen_with_legacy_site(24).await;
    reopen_with_legacy_site(16).await;
}

/// 24 字节且以 `RTs1` 开头的位点不是密封位点：打开成功，已提交行仍在，水位不推进。
#[tokio::test]
async fn torn_magic_site_does_not_advance_watermark() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("enc.db");
    {
        let db = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(KEY))
            .await
            .unwrap();
        let created = to_response(
            db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, note STRING)")
                .await,
        );
        assert!(
            !matches!(created, Response::Error { .. }),
            "create table failed: {created:?}"
        );
        assert_affected(
            to_response(
                db.execute_sql(&format!("INSERT INTO t VALUES (1, '{KEPT_ROW}')"))
                    .await,
            ),
            "insert kept row",
            1,
        );
        db.close().await.unwrap();
    }
    let mut site = vec![0u8; 24];
    site[..4].copy_from_slice(b"RTs1");
    site[16..24].copy_from_slice(&424242u64.to_le_bytes());
    std::fs::write(path.with_extension("checkpoint"), &site).unwrap();

    let db = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(KEY))
        .await
        .unwrap();
    let scan = rows(
        to_response(db.execute_sql("SELECT note FROM t").await),
        "torn magic scan",
    );
    assert_eq!(scan, vec![vec![serde_json::json!(KEPT_ROW)]]);
    let tx_id = db.transaction_manager.current_tx_id();
    assert!(
        tx_id < 424242,
        "torn magic site must not advance the watermark, got {tx_id}"
    );
}

/// 完整密封位点被改 1 字节后打开失败，错误不是 `InvalidKey`，Display 含 `authentication failed`。
#[tokio::test]
async fn tampered_sealed_checkpoint_open_is_not_invalid_key() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("enc.db");
    {
        let db = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(KEY))
            .await
            .unwrap();
        create_t(&db).await;
        assert_affected(
            to_response(db.execute_sql("INSERT INTO t VALUES (1, 10)").await),
            "insert",
            1,
        );
        db.close().await.unwrap();
    }
    let checkpoint_path = path.with_extension("checkpoint");
    let mut site = std::fs::read(&checkpoint_path).unwrap();
    assert_eq!(site.len(), 56, "sealed checkpoint site is 56 bytes");
    assert_eq!(&site[..4], b"RTs1", "sealed checkpoint starts with RTs1");
    let last = site.len() - 1;
    site[last] ^= 0x01;
    std::fs::write(&checkpoint_path, &site).unwrap();

    let err = match Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(KEY)).await
    {
        Err(e) => e,
        Ok(_) => panic!("expected sealed checkpoint authentication failure"),
    };
    assert!(
        !matches!(err, StorageError::InvalidKey(_)),
        "tampered checkpoint must not be InvalidKey, got: {err:?}"
    );
    let shown = err.to_string();
    assert!(
        shown.contains("authentication failed"),
        "display must contain authentication failed, got: {shown}"
    );
}
