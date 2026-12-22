//! change 2026-12-06-committed-tombstone-recovery / Iteration 000（T1）：
//! 位点之前已提交的删除，在崩溃恢复的索引重建中必须被认作「已提交删除」。
//!
//! 重建只凭当前 WAL 里的提交记录判断墓碑是否已提交（`src/wal/recovery.rs` 的
//! `rebuild_pk_indexes` 回溯循环）。checkpoint 截断位点之前的全部 WAL 记录，
//! 于是「checkpoint 之前已提交的删除」被判成未提交删除 → 回溯到旧版本 →
//! 旧版本自带提交戳 → 被建成索引条目。后果：主键点查与二级索引等值查询返回
//! 已删行、同主键与同唯一值重插报 `Duplicate key`、删后重插同一主键的库在
//! 重建判重时报 `duplicate PK across chains` 而打不开。
//!
//! 崩溃模型：`wal_buffer.shutdown()` 后 drop 句柄（不 close）——脏页丢失，
//! 恢复路径被真实触发。「触发重放」= 崩溃前向另一张表做一次自动提交插入，
//! 重开时 WAL 有已提交记录 → 进入重放与索引重建。
//!
//! 夹具纪律：`tests/fixtures/committed-tombstone/` 是修复前二进制留下的受损库
//! （打开即报 `duplicate PK across chains`），用例复制到临时目录再打开，夹具
//! 本体不被改写。

#![cfg(feature = "network")]
use std::path::{Path, PathBuf};

use rtsql::database::Database;
use rtsql::network::protocol::{to_response, Response};
#[cfg(feature = "crypto")]
use rtsql::transaction::IsolationLevel;
use tempfile::TempDir;

const KEY: &str = "pw";

fn db_path(dir: &TempDir) -> PathBuf {
    dir.path().join("t.db")
}

/// 执行一条必须成功的语句。
async fn ok(db: &Database, sql: &str) {
    let resp = to_response(db.execute_sql(sql).await);
    assert!(
        !matches!(resp, Response::Error { .. }),
        "{sql} must succeed: {resp:?}"
    );
}

/// 查询的行集。
async fn rows(db: &Database, sql: &str) -> Vec<Vec<serde_json::Value>> {
    match to_response(db.execute_sql(sql).await) {
        Response::QueryResult { rows } => rows,
        other => panic!("{sql} must return rows: {other:?}"),
    }
}

/// 表的行数。
async fn count(db: &Database, table: &str) -> u64 {
    let got = rows(db, &format!("SELECT COUNT(*) FROM {table}")).await;
    got[0][0].as_u64().expect("COUNT(*) must be a number")
}

/// 崩溃模拟：WAL 落盘后 drop 句柄（不 close）——脏页丢失。
async fn crash(db: Database) {
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
    drop(db);
}

/// 正常关闭后释放句柄（`close` 不释放 advisory 锁）。
async fn close_and_drop(db: Database) {
    db.close().await.expect("close");
    drop(db);
}

/// 页刷盘：WAL 先落盘，再刷脏页——不截断 WAL。
async fn flush_pages(db: &Database) {
    db.wal_buffer
        .as_ref()
        .expect("read-write session has a WAL buffer")
        .do_flush()
        .await;
    db.buffer_pool.flush_all().await.expect("flush_all");
}

/// 触发一次重放：向另一张表自动提交插入一行后崩溃。
async fn trigger_redo(path: &Path) {
    let db = Database::open(path).await.expect("open for redo");
    ok(&db, "INSERT INTO u VALUES (1)").await;
    crash(db).await;
}

/// S1.1 — 位点之前已提交的删除在重放后的索引重建中不产生条目。
#[tokio::test]
async fn deleted_row_absent_from_pk_lookup_after_redo() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)").await;
        ok(&db, "CREATE TABLE u (id INT PRIMARY KEY)").await;
        ok(&db, "INSERT INTO t VALUES (1, 10)").await;
        ok(&db, "INSERT INTO t VALUES (2, 20)").await;
        ok(&db, "INSERT INTO t VALUES (3, 30)").await;
        ok(&db, "DELETE FROM t WHERE id = 2").await;
        close_and_drop(db).await;
    }
    trigger_redo(&path).await;

    let db = Database::open(&path).await.unwrap();
    assert_eq!(
        count(&db, "t").await,
        2,
        "the deleted row must not be scanned"
    );
    assert!(
        rows(&db, "SELECT * FROM t WHERE id = 2").await.is_empty(),
        "the deleted row must be absent from the primary-key lookup"
    );
    assert_eq!(
        rows(&db, "SELECT * FROM t WHERE id = 1").await,
        vec![vec![serde_json::json!(1), serde_json::json!(10)]],
        "the surviving row must still be reachable"
    );
    db.close().await.unwrap();
}

/// S1.2 — 位点之前已提交删除的主键可以重新插入。
#[tokio::test]
async fn deleted_pk_is_reusable_after_redo() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)").await;
        ok(&db, "CREATE TABLE u (id INT PRIMARY KEY)").await;
        ok(&db, "INSERT INTO t VALUES (1, 10)").await;
        ok(&db, "INSERT INTO t VALUES (2, 20)").await;
        ok(&db, "INSERT INTO t VALUES (3, 30)").await;
        ok(&db, "DELETE FROM t WHERE id = 2").await;
        close_and_drop(db).await;
    }
    trigger_redo(&path).await;

    let db = Database::open(&path).await.unwrap();
    ok(&db, "INSERT INTO t VALUES (2, 20)").await;
    assert_eq!(
        rows(&db, "SELECT * FROM t WHERE id = 2").await,
        vec![vec![serde_json::json!(2), serde_json::json!(20)]],
        "the reinserted row must be reachable by its primary key"
    );
    db.close().await.unwrap();
}

/// S1.3 — 位点之前已提交删除的唯一值可以重新插入。
#[tokio::test]
async fn unique_value_of_deleted_row_is_reusable_after_redo() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open(&path).await.unwrap();
        ok(
            &db,
            "CREATE TABLE t_u (id INT PRIMARY KEY, code INT UNIQUE)",
        )
        .await;
        ok(&db, "CREATE TABLE u (id INT PRIMARY KEY)").await;
        ok(&db, "INSERT INTO t_u VALUES (1, 100)").await;
        ok(&db, "DELETE FROM t_u").await;
        close_and_drop(db).await;
    }
    trigger_redo(&path).await;

    let db = Database::open(&path).await.unwrap();
    ok(&db, "INSERT INTO t_u VALUES (2, 100)").await;
    assert_eq!(
        rows(&db, "SELECT * FROM t_u WHERE code = 100").await,
        vec![vec![serde_json::json!(2), serde_json::json!(100)]],
        "the reinserted unique value must be reachable"
    );
    db.close().await.unwrap();
}

/// S1.4 — 位点之前已提交删除的行不出现在二级索引等值查询里。
#[tokio::test]
async fn secondary_index_lookup_omits_deleted_row_after_redo() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t_s (id INT PRIMARY KEY, k INT)").await;
        ok(&db, "CREATE TABLE u (id INT PRIMARY KEY)").await;
        ok(&db, "CREATE INDEX idx_k ON t_s (k)").await;
        ok(&db, "INSERT INTO t_s VALUES (1, 5)").await;
        ok(&db, "DELETE FROM t_s").await;
        close_and_drop(db).await;
    }
    trigger_redo(&path).await;

    let db = Database::open(&path).await.unwrap();
    assert!(
        rows(&db, "SELECT * FROM t_s WHERE k = 5").await.is_empty(),
        "the deleted row must be absent from the secondary-index lookup"
    );
    ok(&db, "INSERT INTO t_s VALUES (2, 5)").await;
    assert_eq!(
        rows(&db, "SELECT * FROM t_s WHERE k = 5").await,
        vec![vec![serde_json::json!(2), serde_json::json!(5)]],
        "only the reinserted row must be returned"
    );
    db.close().await.unwrap();
}

/// S1.5 — 非 INT 主键：位点之前已提交删除的行可以重新插入。
#[tokio::test]
async fn text_pk_deleted_row_absent_and_reusable_after_redo() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t_t (code STRING PRIMARY KEY, v INT)").await;
        ok(&db, "CREATE TABLE u (id INT PRIMARY KEY)").await;
        ok(&db, "INSERT INTO t_t VALUES ('a', 1)").await;
        ok(&db, "DELETE FROM t_t").await;
        close_and_drop(db).await;
    }
    trigger_redo(&path).await;

    let db = Database::open(&path).await.unwrap();
    assert!(
        rows(&db, "SELECT * FROM t_t WHERE code = 'a'")
            .await
            .is_empty(),
        "the deleted row must be absent from the primary-key lookup"
    );
    ok(&db, "INSERT INTO t_t VALUES ('a', 2)").await;
    assert_eq!(
        rows(&db, "SELECT * FROM t_t WHERE code = 'a'").await,
        vec![vec![serde_json::json!("a"), serde_json::json!(2)]],
        "the reinserted row must be reachable by its primary key"
    );
    db.close().await.unwrap();
}

/// S1.6 — 加密库的判定路径与明文库同源。
#[cfg(feature = "crypto")]
#[tokio::test]
async fn encrypted_deleted_row_absent_and_pk_reusable_after_redo() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(KEY))
            .await
            .unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)").await;
        ok(&db, "CREATE TABLE u (id INT PRIMARY KEY)").await;
        ok(&db, "INSERT INTO t VALUES (1, 10)").await;
        ok(&db, "INSERT INTO t VALUES (2, 20)").await;
        ok(&db, "INSERT INTO t VALUES (3, 30)").await;
        ok(&db, "DELETE FROM t WHERE id = 2").await;
        close_and_drop(db).await;
    }
    {
        let db = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(KEY))
            .await
            .unwrap();
        ok(&db, "INSERT INTO u VALUES (1)").await;
        crash(db).await;
    }

    let db = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(KEY))
        .await
        .unwrap();
    assert_eq!(
        count(&db, "t").await,
        2,
        "the deleted row must not be scanned"
    );
    assert!(
        rows(&db, "SELECT * FROM t WHERE id = 2").await.is_empty(),
        "the deleted row must be absent from the primary-key lookup"
    );
    assert_eq!(
        rows(&db, "SELECT * FROM t WHERE id = 1").await,
        vec![vec![serde_json::json!(1), serde_json::json!(10)]],
        "the surviving row must still be reachable"
    );
    ok(&db, "INSERT INTO t VALUES (2, 20)").await;
    db.close().await.unwrap();
}

/// S1.7 — 恢复可重复：再次崩溃后重开，结论不变。
#[tokio::test]
async fn repeated_crash_recovery_stays_consistent() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)").await;
        ok(&db, "CREATE TABLE u (id INT PRIMARY KEY)").await;
        ok(&db, "INSERT INTO t VALUES (1, 10)").await;
        ok(&db, "INSERT INTO t VALUES (2, 20)").await;
        ok(&db, "INSERT INTO t VALUES (3, 30)").await;
        ok(&db, "DELETE FROM t WHERE id = 2").await;
        close_and_drop(db).await;
    }
    trigger_redo(&path).await;
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "INSERT INTO u VALUES (2)").await;
        crash(db).await;
    }

    let db = Database::open(&path).await.unwrap();
    assert_eq!(
        count(&db, "t").await,
        2,
        "the deleted row must not be scanned"
    );
    assert!(
        rows(&db, "SELECT * FROM t WHERE id = 2").await.is_empty(),
        "the deleted row must be absent from the primary-key lookup"
    );
    assert_eq!(
        rows(&db, "SELECT * FROM t WHERE id = 1").await,
        vec![vec![serde_json::json!(1), serde_json::json!(10)]],
        "the surviving row must still be reachable"
    );
    db.close().await.unwrap();
}

/// S1.8 — 恢复后正常关闭再打开，结论不回退。
#[tokio::test]
async fn clean_reopen_after_recovery_stays_consistent() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)").await;
        ok(&db, "CREATE TABLE u (id INT PRIMARY KEY)").await;
        ok(&db, "INSERT INTO t VALUES (1, 10)").await;
        ok(&db, "INSERT INTO t VALUES (2, 20)").await;
        ok(&db, "INSERT INTO t VALUES (3, 30)").await;
        ok(&db, "DELETE FROM t WHERE id = 2").await;
        close_and_drop(db).await;
    }
    trigger_redo(&path).await;
    {
        let db = Database::open(&path).await.unwrap();
        close_and_drop(db).await;
    }

    let db = Database::open(&path).await.unwrap();
    assert_eq!(
        count(&db, "t").await,
        2,
        "the deleted row must not be scanned"
    );
    assert!(
        rows(&db, "SELECT * FROM t WHERE id = 2").await.is_empty(),
        "the deleted row must be absent from the primary-key lookup"
    );
    ok(&db, "INSERT INTO t VALUES (2, 20)").await;
    db.close().await.unwrap();
}

/// S2.1 — 同一事务内删后重插同一主键，重放后库能打开且数据是重插后的行。
#[tokio::test]
async fn delete_reinsert_same_tx_before_checkpoint_opens_after_redo() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)").await;
        ok(&db, "CREATE TABLE u (id INT PRIMARY KEY)").await;
        ok(&db, "INSERT INTO t VALUES (1, 10)").await;
        let tx = db.begin().await.unwrap();
        db.execute_in_tx("DELETE FROM t", &tx).await.unwrap();
        db.execute_in_tx("INSERT INTO t VALUES (1, 20)", &tx)
            .await
            .unwrap();
        db.commit(tx).await.unwrap();
        close_and_drop(db).await;
    }
    trigger_redo(&path).await;

    let db = Database::open(&path)
        .await
        .expect("the library must open after redo");
    assert_eq!(
        rows(&db, "SELECT * FROM t WHERE id = 1").await,
        vec![vec![serde_json::json!(1), serde_json::json!(20)]],
        "the reinserted row must be reachable by its primary key"
    );
    assert_eq!(
        rows(&db, "SELECT * FROM t").await,
        vec![vec![serde_json::json!(1), serde_json::json!(20)]],
        "the table must hold exactly the reinserted row"
    );
    db.close().await.unwrap();
}

/// S2.2 — 删除与重插分处两个自动提交事务，重放后库能打开。
#[tokio::test]
async fn delete_reinsert_separate_tx_before_checkpoint_opens_after_redo() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)").await;
        ok(&db, "CREATE TABLE u (id INT PRIMARY KEY)").await;
        ok(&db, "INSERT INTO t VALUES (1, 10)").await;
        ok(&db, "DELETE FROM t").await;
        ok(&db, "INSERT INTO t VALUES (1, 20)").await;
        close_and_drop(db).await;
    }
    trigger_redo(&path).await;

    let db = Database::open(&path)
        .await
        .expect("the library must open after redo");
    assert_eq!(
        rows(&db, "SELECT * FROM t WHERE id = 1").await,
        vec![vec![serde_json::json!(1), serde_json::json!(20)]],
        "the reinserted row must be reachable by its primary key"
    );
    assert_eq!(
        rows(&db, "SELECT * FROM t").await,
        vec![vec![serde_json::json!(1), serde_json::json!(20)]],
        "the table must hold exactly the reinserted row"
    );
    db.close().await.unwrap();
}

/// S2.3 — 位点之后重插同一主键，重放后库能打开。
#[tokio::test]
async fn reinsert_after_checkpoint_of_deleted_pk_opens_after_redo() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)").await;
        ok(&db, "CREATE TABLE u (id INT PRIMARY KEY)").await;
        ok(&db, "INSERT INTO t VALUES (1, 10)").await;
        ok(&db, "DELETE FROM t").await;
        close_and_drop(db).await;
    }
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "INSERT INTO t VALUES (1, 20)").await;
        ok(&db, "INSERT INTO u VALUES (1)").await;
        crash(db).await;
    }

    let db = Database::open(&path)
        .await
        .expect("the library must open after redo");
    assert_eq!(
        rows(&db, "SELECT * FROM t WHERE id = 1").await,
        vec![vec![serde_json::json!(1), serde_json::json!(20)]],
        "the reinserted row must be reachable by its primary key"
    );
    assert_eq!(
        rows(&db, "SELECT * FROM t").await,
        vec![vec![serde_json::json!(1), serde_json::json!(20)]],
        "the table must hold exactly the reinserted row"
    );
    db.close().await.unwrap();
}

/// S2.4 — 非 INT 主键：同一事务内删后重插，重放后库能打开。
#[tokio::test]
async fn text_pk_delete_reinsert_before_checkpoint_opens_after_redo() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t_t (code STRING PRIMARY KEY, v INT)").await;
        ok(&db, "CREATE TABLE u (id INT PRIMARY KEY)").await;
        ok(&db, "INSERT INTO t_t VALUES ('a', 1)").await;
        let tx = db.begin().await.unwrap();
        db.execute_in_tx("DELETE FROM t_t", &tx).await.unwrap();
        db.execute_in_tx("INSERT INTO t_t VALUES ('a', 2)", &tx)
            .await
            .unwrap();
        db.commit(tx).await.unwrap();
        close_and_drop(db).await;
    }
    trigger_redo(&path).await;

    let db = Database::open(&path)
        .await
        .expect("the library must open after redo");
    assert_eq!(
        rows(&db, "SELECT * FROM t_t WHERE code = 'a'").await,
        vec![vec![serde_json::json!("a"), serde_json::json!(2)]],
        "the reinserted row must be reachable by its primary key"
    );
    db.close().await.unwrap();
}

/// S2.5 — 位点之后重插并更新同一主键，重放后库能打开且数据是更新后的行。
#[tokio::test]
async fn reinsert_and_update_after_checkpoint_opens_after_redo() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)").await;
        ok(&db, "CREATE TABLE u (id INT PRIMARY KEY)").await;
        ok(&db, "INSERT INTO t VALUES (1, 10)").await;
        ok(&db, "DELETE FROM t").await;
        close_and_drop(db).await;
    }
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "INSERT INTO t VALUES (1, 20)").await;
        ok(&db, "UPDATE t SET v = 30 WHERE id = 1").await;
        ok(&db, "INSERT INTO u VALUES (1)").await;
        crash(db).await;
    }

    let db = Database::open(&path)
        .await
        .expect("the library must open after redo");
    assert_eq!(
        rows(&db, "SELECT * FROM t WHERE id = 1").await,
        vec![vec![serde_json::json!(1), serde_json::json!(30)]],
        "the updated row must be reachable by its primary key"
    );
    db.close().await.unwrap();
}

/// S3.1（守卫）— 崩溃时未提交的删除，重开后行仍可见。
#[tokio::test]
async fn uncommitted_delete_at_crash_keeps_row_visible() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)").await;
        ok(&db, "CREATE TABLE u (id INT PRIMARY KEY)").await;
        ok(&db, "INSERT INTO t VALUES (1, 10)").await;
        close_and_drop(db).await;
    }
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "INSERT INTO u VALUES (1)").await;
        let tx = db.begin().await.unwrap();
        db.execute_in_tx("DELETE FROM t WHERE id = 1", &tx)
            .await
            .unwrap();
        crash(db).await;
    }

    let db = Database::open(&path).await.unwrap();
    assert_eq!(count(&db, "t").await, 1, "the row must stay visible");
    assert_eq!(
        rows(&db, "SELECT * FROM t WHERE id = 1").await,
        vec![vec![serde_json::json!(1), serde_json::json!(10)]],
        "the row must stay reachable by its primary key"
    );
    db.close().await.unwrap();
}

/// S3.2（守卫）— 墓碑页未落盘的回滚删除，重开后行仍可见。
#[tokio::test]
async fn rolled_back_delete_without_flush_keeps_row_visible_after_crash() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)").await;
        ok(&db, "CREATE TABLE u (id INT PRIMARY KEY)").await;
        ok(&db, "INSERT INTO t VALUES (1, 10)").await;
        close_and_drop(db).await;
    }
    {
        let db = Database::open(&path).await.unwrap();
        let tx = db.begin().await.unwrap();
        db.execute_in_tx("DELETE FROM t WHERE id = 1", &tx)
            .await
            .unwrap();
        db.rollback(tx).await.unwrap();
        ok(&db, "INSERT INTO u VALUES (1)").await;
        crash(db).await;
    }

    let db = Database::open(&path).await.unwrap();
    assert_eq!(count(&db, "t").await, 1, "the row must stay visible");
    assert_eq!(
        rows(&db, "SELECT * FROM t WHERE id = 1").await,
        vec![vec![serde_json::json!(1), serde_json::json!(10)]],
        "the row must stay reachable by its primary key"
    );
    db.close().await.unwrap();
}

/// S3.3（守卫）— 事务进行中 checkpoint 之后提交再崩溃，结果与提交一致。
#[tokio::test]
async fn commit_after_midtx_checkpoint_survives_crash() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)").await;
        ok(&db, "CREATE TABLE u (id INT PRIMARY KEY)").await;
        ok(&db, "INSERT INTO t VALUES (1, 10)").await;
        close_and_drop(db).await;
    }
    {
        let db = Database::open(&path).await.unwrap();
        let tx = db.begin().await.unwrap();
        db.execute_in_tx("INSERT INTO t VALUES (2, 20)", &tx)
            .await
            .unwrap();
        db.execute_in_tx("DELETE FROM t WHERE id = 1", &tx)
            .await
            .unwrap();
        db.checkpoint().await.unwrap();
        db.commit(tx).await.unwrap();
        crash(db).await;
    }

    let db = Database::open(&path).await.unwrap();
    assert_eq!(count(&db, "t").await, 1, "only the inserted row survives");
    assert!(
        rows(&db, "SELECT * FROM t WHERE id = 1").await.is_empty(),
        "the deleted row must stay deleted"
    );
    assert_eq!(
        rows(&db, "SELECT * FROM t WHERE id = 2").await,
        vec![vec![serde_json::json!(2), serde_json::json!(20)]],
        "the inserted row must stay reachable"
    );
    db.close().await.unwrap();
}

/// S3.4（守卫）— 事务进行中 checkpoint 之后回滚再正常关闭，结果与回滚一致。
#[tokio::test]
async fn rollback_after_midtx_checkpoint_then_clean_close() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)").await;
        ok(&db, "CREATE TABLE u (id INT PRIMARY KEY)").await;
        ok(&db, "INSERT INTO t VALUES (1, 10)").await;
        close_and_drop(db).await;
    }
    {
        let db = Database::open(&path).await.unwrap();
        let tx = db.begin().await.unwrap();
        db.execute_in_tx("INSERT INTO t VALUES (2, 20)", &tx)
            .await
            .unwrap();
        db.execute_in_tx("DELETE FROM t WHERE id = 1", &tx)
            .await
            .unwrap();
        db.checkpoint().await.unwrap();
        db.rollback(tx).await.unwrap();
        close_and_drop(db).await;
    }

    let db = Database::open(&path).await.unwrap();
    assert_eq!(count(&db, "t").await, 1, "only the original row survives");
    assert_eq!(
        rows(&db, "SELECT * FROM t WHERE id = 1").await,
        vec![vec![serde_json::json!(1), serde_json::json!(10)]],
        "the original row must stay reachable"
    );
    assert!(
        rows(&db, "SELECT * FROM t WHERE id = 2").await.is_empty(),
        "the rolled-back insert must stay invisible"
    );
    db.close().await.unwrap();
}

/// S5.1 — 修复前二进制留下的受损库，修复后能打开且数据正确。
#[tokio::test]
async fn database_left_unopenable_by_old_recovery_opens() {
    let dir = TempDir::new().unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/committed-tombstone");
    for name in ["s1.db", "s1.wal", "s1.checkpoint"] {
        std::fs::copy(fixture.join(name), dir.path().join(name)).unwrap();
    }
    let path = dir.path().join("s1.db");

    let db = Database::open(&path)
        .await
        .expect("the damaged library must open after the fix");
    assert_eq!(
        rows(&db, "SELECT * FROM t_map").await,
        vec![vec![
            serde_json::json!(1),
            serde_json::json!("ms"),
            serde_json::json!("t_items_v2"),
        ]],
        "the reinserted row must be intact"
    );
    assert_eq!(
        rows(&db, "SELECT * FROM t_items").await,
        vec![vec![serde_json::json!(1), serde_json::json!("x")]],
        "the row written before the crash must be recovered"
    );
    db.close().await.unwrap();
}

/// S3.5 — 提交前未提交版本已随页刷盘（WAL 数据记录仍在，redo_count>0），
/// 提交后崩溃丢脏页，重开后新插入行存活。
#[tokio::test]
async fn committed_insert_with_flushed_page_survives_crash_after_redo() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)").await;
        ok(&db, "CREATE TABLE u (id INT PRIMARY KEY)").await;
        ok(&db, "INSERT INTO t VALUES (1, 10)").await;
        close_and_drop(db).await;
    }
    {
        let db = Database::open(&path).await.unwrap();
        let tx = db.begin().await.unwrap();
        db.execute_in_tx("INSERT INTO t VALUES (2, 20)", &tx)
            .await
            .unwrap();
        flush_pages(&db).await;
        db.commit(tx).await.unwrap();
        crash(db).await;
    }

    let db = Database::open(&path).await.unwrap();
    assert_eq!(
        count(&db, "t").await,
        2,
        "both the pre-existing and the committed insert must be scanned"
    );
    assert_eq!(
        rows(&db, "SELECT * FROM t WHERE id = 2").await,
        vec![vec![serde_json::json!(2), serde_json::json!(20)]],
        "the flushed-then-committed insert must be reachable by its primary key"
    );
    db.close().await.unwrap();
}

/// S3.6 — 事务内 checkpoint 后 UPDATE 与主键 rekey，提交后崩溃：新值新键可见、
/// 旧键无残留。
#[tokio::test]
async fn update_and_rekey_after_midtx_checkpoint_survive_crash() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)").await;
        ok(&db, "CREATE TABLE u (id INT PRIMARY KEY)").await;
        ok(&db, "INSERT INTO t VALUES (1, 10)").await;
        ok(&db, "INSERT INTO t VALUES (2, 20)").await;
        close_and_drop(db).await;
    }
    {
        let db = Database::open(&path).await.unwrap();
        let tx = db.begin().await.unwrap();
        db.execute_in_tx("UPDATE t SET v = 11 WHERE id = 1", &tx)
            .await
            .unwrap();
        db.execute_in_tx("UPDATE t SET id = 3 WHERE id = 2", &tx)
            .await
            .unwrap();
        db.checkpoint().await.unwrap();
        db.commit(tx).await.unwrap();
        crash(db).await;
    }

    let db = Database::open(&path).await.unwrap();
    assert_eq!(count(&db, "t").await, 2, "both updated rows must be scanned");
    assert_eq!(
        rows(&db, "SELECT * FROM t WHERE id = 1").await,
        vec![vec![serde_json::json!(1), serde_json::json!(11)]],
        "the updated value must be reachable by its primary key"
    );
    assert!(
        rows(&db, "SELECT * FROM t WHERE id = 2").await.is_empty(),
        "the old rekeyed key must be absent from the primary-key lookup"
    );
    assert_eq!(
        rows(&db, "SELECT * FROM t WHERE id = 3").await,
        vec![vec![serde_json::json!(3), serde_json::json!(20)]],
        "the rekeyed row must be reachable by its new primary key"
    );
    db.close().await.unwrap();
}

/// S3.7 — checkpoint 前后各插一行，提交后崩溃：截断前的页槽回填与截断后的
/// WAL 重放都可见。
#[tokio::test]
async fn mixed_redo_and_backfill_after_midtx_checkpoint_survive_crash() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)").await;
        ok(&db, "CREATE TABLE u (id INT PRIMARY KEY)").await;
        ok(&db, "INSERT INTO t VALUES (1, 10)").await;
        close_and_drop(db).await;
    }
    {
        let db = Database::open(&path).await.unwrap();
        let tx = db.begin().await.unwrap();
        db.execute_in_tx("INSERT INTO t VALUES (2, 20)", &tx)
            .await
            .unwrap();
        db.checkpoint().await.unwrap();
        db.execute_in_tx("INSERT INTO t VALUES (3, 30)", &tx)
            .await
            .unwrap();
        db.commit(tx).await.unwrap();
        crash(db).await;
    }

    let db = Database::open(&path).await.unwrap();
    assert_eq!(
        count(&db, "t").await,
        3,
        "rows from both sides of the mid-tx checkpoint must be scanned"
    );
    assert_eq!(
        rows(&db, "SELECT * FROM t WHERE id = 2").await,
        vec![vec![serde_json::json!(2), serde_json::json!(20)]],
        "the pre-checkpoint insert must be reachable by its primary key"
    );
    assert_eq!(
        rows(&db, "SELECT * FROM t WHERE id = 3").await,
        vec![vec![serde_json::json!(3), serde_json::json!(30)]],
        "the post-checkpoint insert must be reachable by its primary key"
    );
    db.close().await.unwrap();
}

/// S3.8 — 事务内 checkpoint 后同一事务多条版本链（UPDATE→DELETE→INSERT→
/// UPDATE），提交后崩溃：最终只见到最新提交版本，旧版本不复活。
#[tokio::test]
async fn multi_version_chain_after_midtx_checkpoint_survives_crash() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)").await;
        ok(&db, "CREATE TABLE u (id INT PRIMARY KEY)").await;
        ok(&db, "INSERT INTO t VALUES (1, 10)").await;
        ok(&db, "INSERT INTO t VALUES (2, 20)").await;
        close_and_drop(db).await;
    }
    {
        let db = Database::open(&path).await.unwrap();
        let tx = db.begin().await.unwrap();
        db.execute_in_tx("UPDATE t SET v = 30 WHERE id = 1", &tx)
            .await
            .unwrap();
        db.execute_in_tx("DELETE FROM t WHERE id = 2", &tx)
            .await
            .unwrap();
        db.execute_in_tx("INSERT INTO t VALUES (2, 40)", &tx)
            .await
            .unwrap();
        db.execute_in_tx("UPDATE t SET v = 50 WHERE id = 2", &tx)
            .await
            .unwrap();
        db.checkpoint().await.unwrap();
        db.commit(tx).await.unwrap();
        crash(db).await;
    }

    let db = Database::open(&path).await.unwrap();
    assert_eq!(
        count(&db, "t").await,
        2,
        "only the latest committed versions may be scanned"
    );
    assert_eq!(
        rows(&db, "SELECT * FROM t WHERE id = 1").await,
        vec![vec![serde_json::json!(1), serde_json::json!(30)]],
        "the updated row must expose only its latest committed value"
    );
    assert_eq!(
        rows(&db, "SELECT * FROM t WHERE id = 2").await,
        vec![vec![serde_json::json!(2), serde_json::json!(50)]],
        "the deleted-and-reinserted row must expose only its latest committed value"
    );
    db.close().await.unwrap();
}

/// S3.9 — 恢复回填后未刷盘再次崩溃，再恢复结果一致；正常关闭再开仍一致。
#[tokio::test]
async fn repeated_crash_recovery_after_midtx_checkpoint_is_idempotent() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)").await;
        ok(&db, "CREATE TABLE u (id INT PRIMARY KEY)").await;
        ok(&db, "INSERT INTO t VALUES (1, 10)").await;
        close_and_drop(db).await;
    }
    {
        let db = Database::open(&path).await.unwrap();
        let tx = db.begin().await.unwrap();
        db.execute_in_tx("INSERT INTO t VALUES (2, 20)", &tx)
            .await
            .unwrap();
        db.execute_in_tx("DELETE FROM t WHERE id = 1", &tx)
            .await
            .unwrap();
        db.checkpoint().await.unwrap();
        db.commit(tx).await.unwrap();
        crash(db).await;
    }

    let db = Database::open(&path).await.unwrap();
    assert_eq!(count(&db, "t").await, 1, "first recovery must expose the row");
    assert_eq!(
        rows(&db, "SELECT * FROM t WHERE id = 2").await,
        vec![vec![serde_json::json!(2), serde_json::json!(20)]],
        "the row must be reachable after the first recovery"
    );
    crash(db).await;

    let db = Database::open(&path).await.unwrap();
    assert_eq!(
        count(&db, "t").await,
        1,
        "second recovery must repeat the backfill identically"
    );
    assert_eq!(
        rows(&db, "SELECT * FROM t WHERE id = 2").await,
        vec![vec![serde_json::json!(2), serde_json::json!(20)]],
        "the row must be reachable after the second recovery"
    );
    close_and_drop(db).await;

    let db = Database::open(&path).await.unwrap();
    assert_eq!(
        count(&db, "t").await,
        1,
        "clean reopen after recovery must keep the committed state"
    );
    assert_eq!(
        rows(&db, "SELECT * FROM t WHERE id = 2").await,
        vec![vec![serde_json::json!(2), serde_json::json!(20)]],
        "the row must stay reachable after the clean reopen"
    );
    db.close().await.unwrap();
}

/// S3.10 — 加密库同一崩溃序列：事务内 checkpoint 后提交崩溃，重开后行存活。
#[cfg(feature = "crypto")]
#[tokio::test]
async fn encrypted_commit_after_midtx_checkpoint_survives_crash() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(KEY))
            .await
            .unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)").await;
        ok(&db, "CREATE TABLE u (id INT PRIMARY KEY)").await;
        ok(&db, "INSERT INTO t VALUES (1, 10)").await;
        close_and_drop(db).await;
    }
    {
        let db = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(KEY))
            .await
            .unwrap();
        let tx = db.begin().await.unwrap();
        db.execute_in_tx("INSERT INTO t VALUES (2, 20)", &tx)
            .await
            .unwrap();
        db.execute_in_tx("DELETE FROM t WHERE id = 1", &tx)
            .await
            .unwrap();
        db.checkpoint().await.unwrap();
        db.commit(tx).await.unwrap();
        crash(db).await;
    }

    let db = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some(KEY))
        .await
        .unwrap();
    assert_eq!(
        count(&db, "t").await,
        1,
        "only the committed insert may be scanned in the encrypted database"
    );
    assert!(
        rows(&db, "SELECT * FROM t WHERE id = 1").await.is_empty(),
        "the committed delete must stay deleted in the encrypted database"
    );
    assert_eq!(
        rows(&db, "SELECT * FROM t WHERE id = 2").await,
        vec![vec![serde_json::json!(2), serde_json::json!(20)]],
        "the committed insert must be reachable in the encrypted database"
    );
    db.close().await.unwrap();
}

/// S3.11 — 多表事务 checkpoint 后提交崩溃：每张表都回填提交标记并可见。
#[tokio::test]
async fn multi_table_commit_after_midtx_checkpoint_survives_crash() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t1 (id INT PRIMARY KEY, v INT)").await;
        ok(&db, "CREATE TABLE t2 (id INT PRIMARY KEY, v INT)").await;
        close_and_drop(db).await;
    }
    {
        let db = Database::open(&path).await.unwrap();
        let tx = db.begin().await.unwrap();
        db.execute_in_tx("INSERT INTO t1 VALUES (1, 10)", &tx)
            .await
            .unwrap();
        db.execute_in_tx("INSERT INTO t2 VALUES (1, 20)", &tx)
            .await
            .unwrap();
        db.checkpoint().await.unwrap();
        db.commit(tx).await.unwrap();
        crash(db).await;
    }

    let db = Database::open(&path).await.unwrap();
    assert_eq!(count(&db, "t1").await, 1, "t1's committed insert must be scanned");
    assert_eq!(count(&db, "t2").await, 1, "t2's committed insert must be scanned");
    assert_eq!(
        rows(&db, "SELECT * FROM t1 WHERE id = 1").await,
        vec![vec![serde_json::json!(1), serde_json::json!(10)]],
        "t1's inserted row must be reachable"
    );
    assert_eq!(
        rows(&db, "SELECT * FROM t2 WHERE id = 1").await,
        vec![vec![serde_json::json!(1), serde_json::json!(20)]],
        "t2's inserted row must be reachable"
    );
    db.close().await.unwrap();
}
