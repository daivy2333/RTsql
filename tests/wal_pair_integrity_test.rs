//! MS62 Iteration 000 / Cycle 000（change
//! ms62-quiesced-backup-and-single-writer-guard）：WAL/位点配对身份与打开时
//! 残缺孤立检测（R1/R2/R3；S12–S16）。
//!
//! 目标语义（Iteration 000 Task Definitions）：
//! - v2 库 `.db`/`.wal` 以 32B 配对锚（头盐）绑定；WAL 空初态写身份帧
//!   （type 0x0D），`rewrite_truncate` 头部前置身份帧；
//! - 打开期校验：外来/孤立 WAL、外来/陈旧位点、残缺 WAL 尾部 → 点名拒绝，
//!   错误含路径；
//! - v1 旧格式库行为面逐字节不变（不写帧、不校验）。

use std::path::{Path, PathBuf};
use tempfile::TempDir;

use rtsql::database::Database;
use rtsql::executor::Value;

fn db_path(dir: &TempDir) -> PathBuf {
    dir.path().join("pair.db")
}

async fn open_ok(path: &Path) -> Database {
    Database::open(path)
        .await
        .unwrap_or_else(|e| panic!("open {:?} failed: {e}", path.display()))
}

async fn exec_ok(db: &Database, sql: &str) {
    db.execute_sql(sql)
        .await
        .unwrap_or_else(|e| panic!("statement failed: {sql:?} -> {e}"));
}

/// close 只停恢复循环并做 checkpoint；文件锁随 `Database` drop 释放——
/// 重开前必须先让句柄离场（夹具纪律）。
async fn close_and_release(db: Database) {
    db.close()
        .await
        .unwrap_or_else(|e| panic!("close failed: {e}"));
    drop(db);
}

fn header_salt(path: &Path) -> [u8; 32] {
    let buf = std::fs::read(path).unwrap();
    assert!(buf.len() >= 64, "database file must carry the 64B header");
    let mut salt = [0u8; 32];
    salt.copy_from_slice(&buf[20..52]);
    salt
}

/// S14/A2：外来谱系 `.wal` 拼入 v2 库 → 打开点名拒绝，错误含 `.wal` 与
/// `.db` 两路径与「外来/孤立」语义。
#[tokio::test]
async fn foreign_wal_rejected_at_open() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();
    let path_a = dir_a.path().join("a.db");
    let path_b = dir_b.path().join("b.db");

    let a = Database::open(&path_a).await.unwrap();
    exec_ok(&a, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    exec_ok(&a, "INSERT INTO t VALUES (1, 10)").await;
    close_and_release(a).await;
    let wal_a = std::fs::read(path_a.with_extension("wal")).unwrap();
    assert!(!wal_a.is_empty(), "fixture: database A must leave a WAL");

    let b = Database::open(&path_b).await.unwrap();
    close_and_release(b).await;

    // 拼同目录：c.db（库 B 谱系）+ c.wal（库 A 的 WAL）。
    let dir_c = TempDir::new().unwrap();
    let path_c = dir_c.path().join("c.db");
    std::fs::copy(&path_b, &path_c).unwrap();
    std::fs::write(path_c.with_extension("wal"), &wal_a).unwrap();

    let err = match Database::open(&path_c).await {
        Ok(_) => panic!("open of a mismatched db/wal pair must fail"),
        Err(e) => e,
    };
    let msg = err.to_string();
    assert!(
        msg.contains("c.wal"),
        "message must name the WAL path: {msg}"
    );
    assert!(
        msg.contains("c.db"),
        "message must name the database path: {msg}"
    );
    assert!(
        msg.contains("foreign or orphan"),
        "message must carry foreign/orphan semantics: {msg}"
    );
}

/// S15 前置：v2 新库读写打开时 WAL 空初态追加身份帧——首字节为
/// `[lsn=0][type=0x0D][len=32][锚=头盐][crc]`，锚与 `.db` 头盐逐字节相等。
#[tokio::test]
async fn fresh_wal_identity_frame_written_on_open() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    let db = Database::open(&path).await.unwrap();
    close_and_release(db).await;

    let wal = std::fs::read(path.with_extension("wal")).unwrap();
    assert_eq!(
        wal.len(),
        49,
        "fresh plaintext v2 WAL must be exactly one identity frame"
    );
    assert_eq!(
        u64::from_le_bytes(wal[0..8].try_into().unwrap()),
        0,
        "identity frame sits at offset 0"
    );
    assert_eq!(wal[8], 0x0D, "identity frame type byte");
    assert_eq!(
        u32::from_le_bytes(wal[9..13].try_into().unwrap()),
        32,
        "identity body is the 32B pair anchor"
    );
    assert_eq!(
        &wal[13..45],
        &header_salt(&path)[..],
        "identity anchor must equal the header salt"
    );
    assert_eq!(
        u32::from_le_bytes(wal[45..49].try_into().unwrap()),
        crc32fast::hash(&wal[..45]),
        "identity frame CRC32 over [lsn+type+len+body]"
    );
}

/// S15 主线：同谱系伴生（正常 close/reopen）零误拒，数据完好。
#[tokio::test]
async fn same_pair_wal_opens_clean() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);

    let db = Database::open(&path).await.unwrap();
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    exec_ok(&db, "INSERT INTO t VALUES (1, 10)").await;
    close_and_release(db).await;

    let db = Database::open(&path).await.unwrap();
    let outcome = db.execute_sql("SELECT n FROM t WHERE id = 1").await.unwrap();
    match outcome {
        rtsql::result::SqlOutcome::Rows { rows, .. } => {
            assert_eq!(rows, vec![vec![Value::Int(10)]]);
        }
        other => panic!("expected rows, got {other:?}"),
    }
    close_and_release(db).await;
}

/// S16/A3：外来位点拼入 v2 库 → 打开点名拒绝，错误含位点路径与 `.db`
/// 路径。
#[tokio::test]
async fn foreign_checkpoint_site_rejected_at_open() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();
    let path_a = dir_a.path().join("a.db");
    let path_b = dir_b.path().join("b.db");

    let a = Database::open(&path_a).await.unwrap();
    exec_ok(&a, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    exec_ok(&a, "INSERT INTO t VALUES (1, 10)").await;
    a.checkpoint().await.unwrap();
    close_and_release(a).await;
    let site_a = std::fs::read(path_a.with_extension("checkpoint")).unwrap();
    assert!(!site_a.is_empty(), "fixture: database A must leave a site");

    let b = Database::open(&path_b).await.unwrap();
    close_and_release(b).await;

    // 拼同目录：c.db（库 B 谱系）+ c.checkpoint（库 A 的位点）。
    let dir_c = TempDir::new().unwrap();
    let path_c = dir_c.path().join("c.db");
    std::fs::copy(&path_b, &path_c).unwrap();
    std::fs::write(path_c.with_extension("checkpoint"), &site_a).unwrap();

    let err = match Database::open(&path_c).await {
        Ok(_) => panic!("open with a foreign checkpoint site must fail"),
        Err(e) => e,
    };
    let msg = err.to_string();
    assert!(
        msg.contains("c.checkpoint"),
        "message must name the site path: {msg}"
    );
    assert!(
        msg.contains("c.db"),
        "message must name the database path: {msg}"
    );
}

/// S16 另一半：本库位点 roundtrip 的过滤语义不变——位点之后的记录在
/// reopen 时正确重放（位点之前的由刷脏页覆盖），无丢无重。位点是 56B
/// 含盐 v2 格式且前缀 == 头盐。
#[tokio::test]
async fn v2_site_roundtrip_preserves_filter_semantics() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);

    let db = Database::open(&path).await.unwrap();
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    exec_ok(&db, "INSERT INTO t VALUES (1, 10)").await;
    db.checkpoint().await.unwrap();

    // 位点字节面：56B 明文 v2 = [盐 32][lsn 8][ts 8][watermark 8]。
    let site = std::fs::read(path.with_extension("checkpoint")).unwrap();
    assert_eq!(site.len(), 56, "v2 plaintext site is 56B anchored");
    assert_eq!(&site[..32], &header_salt(&path)[..], "site anchor == header salt");

    // 位点之后的事务走 WAL，崩溃模拟（不经 close/checkpoint）。
    exec_ok(&db, "INSERT INTO t VALUES (2, 20)").await;
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
    drop(db);

    let db = Database::open(&path).await.unwrap();
    let outcome = db.execute_sql("SELECT n FROM t ORDER BY id").await.unwrap();
    match outcome {
        rtsql::result::SqlOutcome::Rows { rows, .. } => {
            assert_eq!(
                rows,
                vec![vec![Value::Int(10)], vec![Value::Int(20)]],
                "site-filtered replay must recover post-site records exactly"
            );
        }
        other => panic!("expected rows, got {other:?}"),
    }
    close_and_release(db).await;
}

/// T3 Verification：加密库位点面——`--key` 形态开库 + checkpoint + reopen。
/// 密封 v2 位点 88B（`RTs1` + nonce + 密文 56B + tag），锚在密文内，
/// 同钥 reopen 零误拒、数据完好。
#[cfg(feature = "crypto")]
#[tokio::test]
async fn encrypted_pair_site_roundtrip() {
    use rtsql::transaction::IsolationLevel;

    let dir = TempDir::new().unwrap();
    let path = dir.path().join("enc.db");
    let key = "pair-key";

    let db = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(key))
        .await
        .unwrap();
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    exec_ok(&db, "INSERT INTO t VALUES (1, 10)").await;
    db.checkpoint().await.unwrap();
    let site = std::fs::read(path.with_extension("checkpoint")).unwrap();
    assert_eq!(site.len(), 88, "sealed v2 site is 88B");
    assert_eq!(&site[..4], b"RTs1", "sealed site magic");
    close_and_release(db).await;

    let db = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(key))
        .await
        .unwrap();
    let outcome = db.execute_sql("SELECT n FROM t WHERE id = 1").await.unwrap();
    match outcome {
        rtsql::result::SqlOutcome::Rows { rows, .. } => {
            assert_eq!(rows, vec![vec![Value::Int(10)]]);
        }
        other => panic!("expected rows, got {other:?}"),
    }
    close_and_release(db).await;
}

/// S13/A1：残缺 WAL 尾部 → 读写打开显式失败，消息点名 `.wal` 路径并含
/// 「残缺/损坏」语义。检测点名，不自动救治（无截断修复语义）。
#[tokio::test]
async fn torn_wal_tail_names_wal_at_open() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);

    let db = Database::open(&path).await.unwrap();
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    exec_ok(&db, "INSERT INTO t VALUES (1, 10)").await;
    close_and_release(db).await;

    // 干净关闭后 WAL = 身份帧 + Checkpoint 标记（均完整）；截掉末尾 10 字节
    // 制造撕裂尾部（标记帧半截）。身份帧完整——打开期首帧配对校验通过，
    // 撕裂点在恢复读取段。
    let wal_path = path.with_extension("wal");
    let len = std::fs::metadata(&wal_path).unwrap().len();
    assert!(len > 10, "fixture: WAL must have a tail to tear");
    let torn = std::fs::OpenOptions::new()
        .write(true)
        .open(&wal_path)
        .unwrap();
    torn.set_len(len - 10).unwrap();
    drop(torn);

    let err = match Database::open(&path).await {
        Ok(_) => panic!("open with a torn WAL tail must fail"),
        Err(e) => e,
    };
    let msg = err.to_string();
    assert!(
        msg.contains("pair.wal"),
        "message must name the WAL path: {msg}"
    );
    assert!(
        msg.contains("incomplete") || msg.contains("corrupt"),
        "message must carry torn/incomplete semantics: {msg}"
    );
}
