//! change 2026-12-06-committed-tombstone-recovery / Iteration 001（T3）：
//! 未结束与已回滚事务在重开后不得生效。
//!
//! 四类既有缺陷（design「背景」）：
//!
//! 1. 恢复只中和「有 Begin、无 Commit」的事务，不处理「已有 Abort 记录」的
//!    事务——回滚标记在内存里，崩溃前可能没有落盘，落盘的墓碑带原事务号，
//!    重开后按「删除者不在活跃集合」抑制整条链，已提交的行消失（S4.1–S4.3）。
//! 2. 索引重建只在发生过重放时执行——未结束事务对索引的改动可能已随页驱逐
//!    落盘，重开时没有重放，索引不被修复，扫描与点查不一致（S6.4）。
//! 3. 显式事务进行中的 `checkpoint()` 与 `close()` 截断该事务的 WAL 记录，
//!    重开后无从判定它没有结束——它的插入可见、它的删除生效（S6.1–S6.3）。
//!
//! 崩溃模型：`wal_buffer.shutdown()` 后 drop 句柄（不 close）——脏页丢失，
//! 恢复路径被真实触发。正常关闭：`close()` 后 drop。
//!
//! 页刷盘：先 `do_flush()`（WAL 落盘），再 `buffer_pool.flush_all()`（脏页落
//! 盘），不截断 WAL。

use std::path::{Path, PathBuf};

use rtsql::database::Database;
use rtsql::SqlOutcome;
use rtsql::Value;
use tempfile::TempDir;

fn db_path(dir: &TempDir) -> PathBuf {
    dir.path().join("t.db")
}

/// 执行一条必须成功的语句。
async fn ok(db: &Database, sql: &str) {
    if let Err(e) = db.execute_sql(sql).await {
        panic!("{sql} must succeed: {e}");
    }
}

/// 查询的行集。
async fn rows(db: &Database, sql: &str) -> Vec<Vec<Value>> {
    match db.execute_sql(sql).await {
        Ok(SqlOutcome::Rows { rows, .. }) => rows,
        Ok(other) => panic!("{sql} must return rows: {other:?}"),
        Err(e) => panic!("{sql} must succeed: {e}"),
    }
}

/// 表的行数。
async fn count(db: &Database, table: &str) -> u64 {
    let got = rows(db, &format!("SELECT COUNT(*) FROM {table}")).await;
    match &got[0][0] {
        Value::Int(n) => *n as u64,
        other => panic!("COUNT(*) must be an integer, got {other:?}"),
    }
}

/// 崩溃模拟：WAL 落盘后 drop 句柄（不 close）——脏页丢失。
async fn crash(db: Database) {
    db.wal_buffer
        .as_ref()
        .expect("read-write session has a WAL buffer")
        .shutdown()
        .await
        .expect("WAL shutdown must succeed in crash helper");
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

/// 会话 1 的布置：建 `t` 与 `u`，`t` 有一行 id=1，正常关闭。
async fn setup(path: &Path) {
    let db = Database::open(path).await.expect("open for setup");
    ok(&db, "CREATE TABLE t (id INT PRIMARY KEY)").await;
    ok(&db, "CREATE TABLE u (id INT PRIMARY KEY)").await;
    ok(&db, "INSERT INTO t VALUES (1)").await;
    close_and_drop(db).await;
}

/// 断言「id=1 的行仍在、可点查、可再删除」。
async fn assert_row_one_survives(db: &Database) {
    assert_eq!(
        count(db, "t").await,
        1,
        "the aborted delete must not remove the committed row"
    );
    assert_eq!(
        rows(db, "SELECT * FROM t WHERE id = 1").await,
        vec![vec![Value::Int(1)]],
        "the committed row must be found by the primary-key lookup"
    );
    ok(db, "DELETE FROM t WHERE id = 1").await;
    assert_eq!(
        count(db, "t").await,
        0,
        "the row must be deletable after the reopen"
    );
}

/// 断言「id=1 可见、id=2 不可见、可重插 id=2、删除 id=1 后只剩 id=2」。
async fn assert_only_row_one_survives(db: &Database) {
    assert_eq!(
        rows(db, "SELECT * FROM t").await,
        vec![vec![Value::Int(1)]],
        "only the committed row may be scanned"
    );
    assert_eq!(
        rows(db, "SELECT * FROM t WHERE id = 1").await,
        vec![vec![Value::Int(1)]],
        "the committed row must be found by the primary-key lookup"
    );
    assert!(
        rows(db, "SELECT * FROM t WHERE id = 2").await.is_empty(),
        "the uncommitted insert must be absent from the primary-key lookup"
    );
    ok(db, "INSERT INTO t VALUES (2)").await;
    assert_eq!(
        rows(db, "SELECT * FROM t WHERE id = 2").await,
        vec![vec![Value::Int(2)]],
        "the freed primary key must be reusable"
    );
    ok(db, "DELETE FROM t WHERE id = 1").await;
    assert_eq!(
        rows(db, "SELECT * FROM t").await,
        vec![vec![Value::Int(2)]],
        "only the newly inserted row may remain"
    );
}

/// S4.1 — 已回滚删除的墓碑页落盘后崩溃，重开时该行仍可见、可再删除。
#[tokio::test]
async fn aborted_delete_with_flushed_tombstone_keeps_row_visible_without_redo() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    setup(&path).await;

    let db = Database::open(&path).await.unwrap();
    let tx = db.begin().await.unwrap();
    db.execute_in_tx("DELETE FROM t WHERE id = 1", &tx)
        .await
        .unwrap();
    flush_pages(&db).await;
    db.rollback(tx).await.unwrap();
    crash(db).await;

    let db = Database::open(&path).await.unwrap();
    assert_row_one_survives(&db).await;
    db.close().await.unwrap();
}

/// S4.2 — 同 S4.1，但回滚后有一次已提交写入，重开时有重放。
#[tokio::test]
async fn aborted_delete_with_flushed_tombstone_consistent_with_redo() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    setup(&path).await;

    let db = Database::open(&path).await.unwrap();
    let tx = db.begin().await.unwrap();
    db.execute_in_tx("DELETE FROM t WHERE id = 1", &tx)
        .await
        .unwrap();
    flush_pages(&db).await;
    db.rollback(tx).await.unwrap();
    ok(&db, "INSERT INTO u VALUES (1)").await;
    crash(db).await;

    let db = Database::open(&path).await.unwrap();
    assert_row_one_survives(&db).await;
    db.close().await.unwrap();
}

/// S4.3 — 已回滚删除经过一次事务进行中的 checkpoint，重开时该行仍可见。
#[tokio::test]
async fn aborted_delete_after_midtx_checkpoint_keeps_row_visible() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    setup(&path).await;

    let db = Database::open(&path).await.unwrap();
    let tx = db.begin().await.unwrap();
    db.execute_in_tx("DELETE FROM t WHERE id = 1", &tx)
        .await
        .unwrap();
    db.checkpoint().await.unwrap();
    db.rollback(tx).await.unwrap();
    crash(db).await;

    let db = Database::open(&path).await.unwrap();
    assert_row_one_survives(&db).await;
    db.close().await.unwrap();
}

/// S6.1 — 显式事务未结束时正常关闭，重开后该插入不可见、主键可重插。
#[tokio::test]
async fn inflight_insert_then_close_is_invisible_after_reopen() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    setup(&path).await;

    let db = Database::open(&path).await.unwrap();
    let tx = db.begin().await.unwrap();
    db.execute_in_tx("INSERT INTO t VALUES (2)", &tx)
        .await
        .unwrap();
    close_and_drop(db).await;

    let db = Database::open(&path).await.unwrap();
    assert_eq!(
        count(&db, "t").await,
        1,
        "the uncommitted insert must not be scanned after the reopen"
    );
    assert!(
        rows(&db, "SELECT * FROM t WHERE id = 2").await.is_empty(),
        "the uncommitted insert must be absent from the primary-key lookup"
    );
    ok(&db, "INSERT INTO t VALUES (2)").await;
    assert_eq!(
        rows(&db, "SELECT * FROM t WHERE id = 2").await,
        vec![vec![Value::Int(2)]],
        "the freed primary key must be reusable"
    );
    db.close().await.unwrap();
}

/// S6.2 — 显式事务未结束时正常关闭，重开后该删除被撤销。
#[tokio::test]
async fn inflight_delete_then_close_is_undone_after_reopen() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    setup(&path).await;

    let db = Database::open(&path).await.unwrap();
    let tx = db.begin().await.unwrap();
    db.execute_in_tx("DELETE FROM t WHERE id = 1", &tx)
        .await
        .unwrap();
    close_and_drop(db).await;

    let db = Database::open(&path).await.unwrap();
    assert_row_one_survives(&db).await;
    db.close().await.unwrap();
}

/// S6.3 — 显式事务未结束时发生 checkpoint，随后崩溃，重开后该事务无效果。
#[tokio::test]
async fn inflight_transaction_at_midtx_checkpoint_has_no_effect_after_crash() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    setup(&path).await;

    let db = Database::open(&path).await.unwrap();
    let tx = db.begin().await.unwrap();
    db.execute_in_tx("INSERT INTO t VALUES (2)", &tx)
        .await
        .unwrap();
    db.execute_in_tx("DELETE FROM t WHERE id = 1", &tx)
        .await
        .unwrap();
    db.checkpoint().await.unwrap();
    crash(db).await;

    let db = Database::open(&path).await.unwrap();
    assert_only_row_one_survives(&db).await;
    db.close().await.unwrap();
}

/// S6.4 — 同 S6.3，但页已刷盘（WAL 未截断），重开后索引与扫描一致。
#[tokio::test]
async fn inflight_transaction_with_flushed_pages_has_no_effect_and_index_matches() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    setup(&path).await;

    let db = Database::open(&path).await.unwrap();
    let tx = db.begin().await.unwrap();
    db.execute_in_tx("INSERT INTO t VALUES (2)", &tx)
        .await
        .unwrap();
    db.execute_in_tx("DELETE FROM t WHERE id = 1", &tx)
        .await
        .unwrap();
    flush_pages(&db).await;
    crash(db).await;

    let db = Database::open(&path).await.unwrap();
    assert_only_row_one_survives(&db).await;
    db.close().await.unwrap();
}

/// S6.5 — 已提交事务（tx1）触发恢复回填时，未提交（tx2）与已回滚（tx3）
/// 事务不得被误标为已提交：tx1 的新行与删除生效，tx2 插入不可见，tx3 的
/// 回滚删除不生效，扫描与主键点查一致。
///
/// 夹具落盘要求：崩溃前把 tx2 的未提交插入槽（独立表页 u）与 tx3 的回滚
/// 墓碑（独立表页 v，creator=tx3 且带墓碑哨兵）刷到磁盘，使恢复回填扫描
/// 实际接触它们的版本头；同时不刷 tx1 提交后的 t 数据页，保留 tx1 的待
/// 回填槽（commit_tx_id=None）。
#[tokio::test]
async fn committed_tx_backfill_does_not_mark_uncommitted_or_aborted_txs() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    setup(&path).await;

    let db = Database::open(&path).await.unwrap();
    // v 承载 tx3 回滚删除的墓碑：先自动提交一行，使 tx3 的删除针对已提交行。
    ok(&db, "CREATE TABLE v (id INT PRIMARY KEY)").await;
    ok(&db, "INSERT INTO v VALUES (1)").await;

    let tx1 = db.begin().await.unwrap();
    db.execute_in_tx("INSERT INTO t VALUES (2)", &tx1)
        .await
        .unwrap();
    db.execute_in_tx("DELETE FROM t WHERE id = 1", &tx1)
        .await
        .unwrap();
    db.checkpoint().await.unwrap();
    db.commit(tx1).await.unwrap();

    // tx3：删除 v 中已提交行，在回滚改写内存版本头之前只刷 v 的数据页，
    // 使磁盘保留 creator=tx3 的回滚墓碑。
    let tx3 = db.begin().await.unwrap();
    db.execute_in_tx("DELETE FROM v WHERE id = 1", &tx3)
        .await
        .unwrap();
    db.wal_buffer
        .as_ref()
        .expect("read-write session has a WAL buffer")
        .do_flush()
        .await;
    let v_data_page = db.get_table("v").await.unwrap().data_page_head;
    db.buffer_pool
        .flush_pages(&[v_data_page])
        .await
        .expect("flush v data page");
    db.rollback(tx3).await.unwrap();

    // tx2：向空表 u 插入未提交行，只刷 u 的数据页，使磁盘保留 creator=tx2
    // 且 commit_tx_id=None 的非删除槽；不刷 t 的数据页，保留 tx1 的待回填槽。
    let tx2 = db.begin().await.unwrap();
    db.execute_in_tx("INSERT INTO u VALUES (1)", &tx2)
        .await
        .unwrap();
    db.wal_buffer
        .as_ref()
        .expect("read-write session has a WAL buffer")
        .do_flush()
        .await;
    let u_data_page = db.get_table("u").await.unwrap().data_page_head;
    db.buffer_pool
        .flush_pages(&[u_data_page])
        .await
        .expect("flush u data page");
    crash(db).await;

    let db = Database::open(&path).await.unwrap();
    assert_eq!(
        rows(&db, "SELECT * FROM t").await,
        vec![vec![Value::Int(2)]],
        "only the committed insert may be scanned"
    );
    assert!(
        rows(&db, "SELECT * FROM t WHERE id = 1").await.is_empty(),
        "the committed delete must stay deleted"
    );
    assert_eq!(
        rows(&db, "SELECT * FROM t WHERE id = 2").await,
        vec![vec![Value::Int(2)]],
        "the committed insert must be reachable by its primary key"
    );
    assert!(
        rows(&db, "SELECT * FROM u").await.is_empty(),
        "the uncommitted insert must stay absent from the scan"
    );
    assert!(
        rows(&db, "SELECT * FROM u WHERE id = 1").await.is_empty(),
        "the uncommitted insert must stay absent from the primary-key lookup"
    );
    ok(&db, "INSERT INTO u VALUES (1)").await;
    assert_eq!(
        rows(&db, "SELECT * FROM u WHERE id = 1").await,
        vec![vec![Value::Int(1)]],
        "the uncommitted insert's primary key must be reusable"
    );
    assert_eq!(
        rows(&db, "SELECT * FROM v").await,
        vec![vec![Value::Int(1)]],
        "the aborted delete must not remove the committed row"
    );
    assert_eq!(
        rows(&db, "SELECT * FROM v WHERE id = 1").await,
        vec![vec![Value::Int(1)]],
        "the committed row must be found by its primary key after the aborted delete"
    );
    db.close().await.unwrap();
}
