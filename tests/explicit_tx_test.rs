//! Integration tests for MS07-T04: explicit transactions (R1/S1.1–S1.6)
//!
//! Covers the `Database::begin/commit/rollback/execute_in_tx` public API:
//! atomic multi-statement commit, rollback residue-freeness (including
//! full-table DataScan), tx usability after failed statements, observable
//! double-commit/rollback errors, implicit auto-commit compatibility, and
//! tx-id reuse across every statement inside one transaction.

#![cfg(feature = "network")]
use rtsql::database::Database;
use rtsql::network::protocol::{to_response, Response};
use rtsql::parser::parse_sql;
use rtsql::pipeline::{
    execute_stage_in_tx_routed, plan_stage_routed, AttachRoute, RoutedTables,
};
use rtsql::storage::{RowId, StorageError};
use rtsql::transaction::IsolationLevel;
use rtsql::Value;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tempfile::tempdir;

async fn open_db() -> (Database, tempfile::TempDir) {
    let dir = tempdir().unwrap();
    let db = Database::open(&dir.path().join("explicit_tx.db"))
        .await
        .unwrap();
    (db, dir)
}

fn expect_ok(resp: &Response, what: &str) {
    assert!(
        !matches!(resp, Response::Error { .. }),
        "{what} failed: {:?}",
        resp
    );
}

fn expect_rows(resp: Response, what: &str) -> Vec<Vec<serde_json::Value>> {
    match resp {
        Response::QueryResult { rows } => rows,
        other => panic!("{what}: expected QueryResult, got {:?}", other),
    }
}

fn expect_affected(resp: Response, what: &str) -> u64 {
    match resp {
        Response::AffectedRows { count } => count,
        other => panic!("{what}: expected AffectedRows, got {:?}", other),
    }
}

fn int_key(value: i64) -> Vec<u8> {
    Value::Int(value)
        .to_key()
        .expect("INT key must derive")
        .as_bytes()
        .to_vec()
}

fn secondary_key(meta: &rtsql::storage::TableMeta, value: i64) -> Vec<u8> {
    let index = &meta.secondary_indexes[0];
    let column_type = meta.columns[index.column_index].1.clone();
    Value::derive_secondary_index_key(
        std::slice::from_ref(&column_type),
        std::slice::from_ref(&Value::Int(value)),
        index.generation,
    )
    .expect("secondary INT key must derive")
    .as_bytes()
    .to_vec()
}

fn row3(id: i64, code: i64, tag: i64) -> Vec<serde_json::Value> {
    vec![
        serde_json::json!(id),
        serde_json::json!(code),
        serde_json::json!(tag),
    ]
}

async fn setup_pk_unique_secondary_table(db: &Database, table: &str) {
    expect_ok(
        &to_response(
            db.execute_sql(&format!(
                "CREATE TABLE {table} (id INT PRIMARY KEY, code INT UNIQUE, tag INT)"
            ))
            .await,
        ),
        "create table with primary key and unique column",
    );
    expect_ok(
        &to_response(
            db.execute_sql(&format!("CREATE INDEX it_{table} ON {table}(tag)"))
                .await,
        ),
        "create secondary index on tag",
    );
}

/// Assert that PK, UNIQUE and secondary index trees each hold exactly one
/// entry pointing at the same surviving version for `(pk, unique, secondary)`.
async fn assert_single_index_entries(
    db: &Database,
    table: &str,
    pk_value: i64,
    unique_value: i64,
    secondary_value: i64,
    what: &str,
) -> RowId {
    let meta = db.table_manager.get_table(table).await.unwrap();
    let pk_key = int_key(pk_value);
    let unique_key = int_key(unique_value);
    let secondary_key = secondary_key(&meta, secondary_value);

    let pk_entries = meta.index_manager.search_all(&pk_key).await.unwrap();
    assert_eq!(
        pk_entries.len(),
        1,
        "{what}: PK search_all must contain exactly one entry, got {pk_entries:?}"
    );
    let unique_entries = meta.unique_indexes[0]
        .index
        .search_all(&unique_key)
        .await
        .unwrap();
    assert_eq!(
        unique_entries.len(),
        1,
        "{what}: UNIQUE search_all must contain exactly one entry, got {unique_entries:?}"
    );
    let secondary_entries = meta.secondary_indexes[0]
        .index
        .search_all(&secondary_key)
        .await
        .unwrap();
    assert_eq!(
        secondary_entries.len(),
        1,
        "{what}: secondary search_all must contain exactly one entry, got {secondary_entries:?}"
    );

    let rid = pk_entries[0];
    assert_eq!(
        unique_entries,
        vec![rid],
        "{what}: UNIQUE entry must point at the surviving version"
    );
    assert_eq!(
        secondary_entries,
        vec![rid],
        "{what}: secondary entry must point at the surviving version"
    );

    assert_eq!(
        meta.index_manager.scan_all().await.unwrap(),
        vec![(pk_key, rid)],
        "{what}: PK tree must contain only the surviving entry"
    );
    assert_eq!(
        meta.unique_indexes[0].index.scan_all().await.unwrap(),
        vec![(unique_key, rid)],
        "{what}: UNIQUE tree must contain only the surviving entry"
    );
    assert_eq!(
        meta.secondary_indexes[0].index.scan_all().await.unwrap(),
        vec![(secondary_key, rid)],
        "{what}: secondary tree must contain only the surviving entry"
    );
    rid
}

async fn assert_all_index_trees_empty(db: &Database, table: &str, what: &str) {
    let meta = db.table_manager.get_table(table).await.unwrap();
    let pk_scan = meta.index_manager.scan_all().await.unwrap();
    assert!(
        pk_scan.is_empty(),
        "{what}: PK tree must be empty, got {pk_scan:?}"
    );
    let unique_scan = meta.unique_indexes[0].index.scan_all().await.unwrap();
    assert!(
        unique_scan.is_empty(),
        "{what}: UNIQUE tree must be empty, got {unique_scan:?}"
    );
    let secondary_scan = meta.secondary_indexes[0].index.scan_all().await.unwrap();
    assert!(
        secondary_scan.is_empty(),
        "{what}: secondary tree must be empty, got {secondary_scan:?}"
    );
}

/// R1/S1.1: two in-tx INSERTs (different tables) become visible only through
/// one commit; no implicit begin/commit happens in between.
#[tokio::test]
async fn explicit_tx_commit_makes_multi_table_writes_visible() {
    let (db, _dir) = open_db().await;
    expect_ok(
        &to_response(
            db.execute_sql("CREATE TABLE t1 (id INT PRIMARY KEY, name VARCHAR)")
                .await,
        ),
        "create t1",
    );
    expect_ok(
        &to_response(
            db.execute_sql("CREATE TABLE t2 (id INT PRIMARY KEY, name VARCHAR)")
                .await,
        ),
        "create t2",
    );

    let tx = db.begin().await.unwrap();
    let tx_id = tx.id();

    expect_affected(
        to_response(
            db.execute_in_tx("INSERT INTO t1 (id, name) VALUES (1, 'a')", &tx)
                .await,
        ),
        "in-tx insert t1",
    );
    expect_affected(
        to_response(
            db.execute_in_tx("INSERT INTO t2 (id, name) VALUES (2, 'b')", &tx)
                .await,
        ),
        "in-tx insert t2",
    );

    // No implicit begin between statements: the allocator never advanced.
    assert_eq!(
        db.transaction_manager.current_tx_id(),
        tx_id,
        "in-tx DML must not allocate new transaction ids"
    );

    // No implicit commit: versions still carry UNSET commit_tx_id.
    let t1 = db.get_table("t1").await.unwrap();
    let rid = t1
        .index_manager
        .search(&1i64.to_be_bytes())
        .await
        .unwrap()
        .expect("uncommitted row must be in the index");
    let vh = db.buffer_pool.read_version_header(rid).await.unwrap();
    assert_eq!(vh.create_tx_id(), tx_id);
    assert!(
        vh.commit_tx_id().is_none(),
        "in-tx DML must not auto-commit"
    );

    db.commit(tx).await.unwrap();

    let rows = expect_rows(
        to_response(db.execute_sql("SELECT * FROM t1").await),
        "select t1 after commit",
    );
    assert_eq!(rows.len(), 1);
    let rows = expect_rows(
        to_response(db.execute_sql("SELECT * FROM t2").await),
        "select t2 after commit",
    );
    assert_eq!(rows.len(), 1);
}

/// R1/S1.1: DDL and DML may share one explicit transaction (DDL executes
/// immediately; its artifacts are visible after the tx commits).
#[tokio::test]
async fn explicit_tx_allows_ddl_and_dml_together() {
    let (db, _dir) = open_db().await;

    let tx = db.begin().await.unwrap();
    expect_ok(
        &to_response(
            db.execute_in_tx("CREATE TABLE t2 (id INT PRIMARY KEY, name VARCHAR)", &tx)
                .await,
        ),
        "in-tx create table",
    );
    expect_affected(
        to_response(
            db.execute_in_tx("INSERT INTO t2 (id, name) VALUES (1, 'a')", &tx)
                .await,
        ),
        "in-tx insert into fresh table",
    );
    db.commit(tx).await.unwrap();

    let rows = expect_rows(
        to_response(db.execute_sql("SELECT * FROM t2").await),
        "select t2 after commit",
    );
    assert_eq!(rows.len(), 1);
}

/// R1/S1.2: rollback removes every uncommitted write — no residue for
/// full-table DataScan (`SELECT *`), PK lookup, or the index.
#[tokio::test]
async fn explicit_tx_rollback_leaves_no_insert_residue() {
    let (db, _dir) = open_db().await;
    expect_ok(
        &to_response(
            db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)")
                .await,
        ),
        "create t",
    );

    let tx = db.begin().await.unwrap();
    expect_affected(
        to_response(
            db.execute_in_tx("INSERT INTO t (id, name) VALUES (1, 'a')", &tx)
                .await,
        ),
        "in-tx insert",
    );
    db.rollback(tx).await.unwrap();

    let rows = expect_rows(
        to_response(db.execute_sql("SELECT * FROM t").await),
        "select after rollback",
    );
    assert!(
        rows.is_empty(),
        "rolled-back insert must not be visible, got {:?}",
        rows
    );

    let rows = expect_rows(
        to_response(db.execute_sql("SELECT * FROM t WHERE id = 1").await),
        "pk select after rollback",
    );
    assert!(rows.is_empty(), "rolled-back PK must not resolve");

    let t = db.get_table("t").await.unwrap();
    assert_eq!(
        t.index_manager.search(&1i64.to_be_bytes()).await.unwrap(),
        None,
        "index must not retain the rolled-back row"
    );
}

/// R1/S1.2: rollback of an UPDATE restores the previous version without
/// duplicating rows in scans.
#[tokio::test]
async fn explicit_tx_rollback_restores_updated_value() {
    let (db, _dir) = open_db().await;
    expect_ok(
        &to_response(
            db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)")
                .await,
        ),
        "create t",
    );
    expect_ok(
        &to_response(
            db.execute_sql("INSERT INTO t (id, name) VALUES (1, 'a')")
                .await,
        ),
        "seed insert",
    );

    let tx = db.begin().await.unwrap();
    expect_affected(
        to_response(
            db.execute_in_tx("UPDATE t SET name = 'b' WHERE id = 1", &tx)
                .await,
        ),
        "in-tx update",
    );
    db.rollback(tx).await.unwrap();

    let rows = expect_rows(
        to_response(db.execute_sql("SELECT * FROM t").await),
        "select after update rollback",
    );
    assert_eq!(
        rows.len(),
        1,
        "aborted update version must not duplicate rows"
    );
    assert_eq!(
        rows[0][1],
        serde_json::json!("a"),
        "value must revert to previous version"
    );
}

/// R1/S1.3: a failed statement returns an error but keeps the transaction
/// Active and usable (no auto-rollback).
#[tokio::test]
async fn explicit_tx_survives_failed_statement() {
    let (db, _dir) = open_db().await;
    expect_ok(
        &to_response(
            db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)")
                .await,
        ),
        "create t",
    );

    let tx = db.begin().await.unwrap();

    // Parse error inside the tx.
    let resp = to_response(db.execute_in_tx("INSERT INTO no such table", &tx).await);
    assert!(
        matches!(resp, Response::Error { .. }),
        "bad SQL must error: {:?}",
        resp
    );

    // Constraint failure inside the tx (duplicate PK).
    expect_affected(
        to_response(
            db.execute_in_tx("INSERT INTO t (id, name) VALUES (1, 'a')", &tx)
                .await,
        ),
        "first insert",
    );
    let resp = to_response(
        db.execute_in_tx("INSERT INTO t (id, name) VALUES (1, 'dup')", &tx)
            .await,
    );
    assert!(
        matches!(resp, Response::Error { .. }),
        "dup PK must error: {:?}",
        resp
    );

    // The tx still accepts and commits further work.
    expect_affected(
        to_response(
            db.execute_in_tx("INSERT INTO t (id, name) VALUES (2, 'b')", &tx)
                .await,
        ),
        "post-error insert",
    );
    db.commit(tx).await.unwrap();

    let rows = expect_rows(
        to_response(db.execute_sql("SELECT * FROM t").await),
        "select after commit",
    );
    assert_eq!(rows.len(), 2, "only the two successful inserts commit");
}

/// R1/S1.4（MS70 T4/ISS92 更新）：跨库句柄在另一库的公开入口被明确拒绝且
/// 零副作用；A 的合法事务仍可继续使用并在 A 正常提交；B 的活跃集/版本/写
/// 闸门/WAL 字节不变；B 自身事务仍可提交。
#[tokio::test]
async fn foreign_and_cross_db_handle_rejected_without_side_effects() {
    let dir = tempdir().unwrap();
    let db_a = Database::open(&dir.path().join("a.db")).await.unwrap();
    let db_b = Database::open(&dir.path().join("b.db")).await.unwrap();
    expect_ok(
        &to_response(db_a.execute_sql("CREATE TABLE ta (id INT PRIMARY KEY)").await),
        "create ta",
    );
    expect_ok(
        &to_response(db_b.execute_sql("CREATE TABLE tb (id INT PRIMARY KEY)").await),
        "create tb",
    );

    let tx_a = db_a.begin().await.unwrap();
    let tx_b = db_b.begin().await.unwrap();
    assert_eq!(
        tx_a.id(),
        tx_b.id(),
        "two fresh databases allocate the same tx id (cross-db collision shape)"
    );
    expect_affected(
        to_response(db_a.execute_in_tx("INSERT INTO ta VALUES (1)", &tx_a).await),
        "A insert",
    );
    expect_affected(
        to_response(db_b.execute_in_tx("INSERT INTO tb VALUES (10)", &tx_b).await),
        "B insert",
    );

    // 让 B 的 WAL 文件长度可观察。
    db_b.wal_buffer.as_ref().unwrap().do_flush().await;
    let wal_b_path = db_b.path().with_extension("wal");
    let wal_b_len = std::fs::metadata(&wal_b_path).map(|m| m.len()).unwrap_or(0);
    let b_versions_before = db_b.transaction_manager.tx_versions().await;
    let b_active_before = db_b.transaction_manager.active_transactions().await;
    assert!(b_active_before.contains(&tx_b.id()));

    // 借用入口：A 句柄在 B 上全部被拒绝（零副作用）。
    let err = db_b
        .execute_in_tx("INSERT INTO tb VALUES (11)", &tx_a)
        .await
        .unwrap_err();
    assert_eq!(err.sqlstate, None);
    assert!(
        err.message.contains("another database"),
        "expected ForeignTransaction, got: {}",
        err.message
    );
    let err = db_b
        .execute_in_tx_with_params("INSERT INTO tb VALUES (?)", &[Value::Int(12)], &tx_a)
        .await
        .unwrap_err();
    assert_eq!(err.sqlstate, None);
    assert!(err.message.contains("another database"));
    let err = match db_b.open_rows_in_tx("SELECT id FROM tb", &tx_a).await {
        Ok(_) => panic!("foreign open_rows_in_tx must be rejected"),
        Err(e) => e,
    };
    assert_eq!(err.sqlstate, None);
    assert!(err.message.contains("another database"));
    let err = match db_b
        .open_rows_in_tx_with_params("SELECT id FROM tb WHERE id = ?", &[Value::Int(1)], &tx_a)
        .await
    {
        Ok(_) => panic!("foreign open_rows_in_tx_with_params must be rejected"),
        Err(e) => e,
    };
    assert_eq!(err.sqlstate, None);
    assert!(err.message.contains("another database"));
    let prepared_b = db_b.prepare("SELECT id FROM tb").await.unwrap();
    let err = prepared_b.execute_in_tx(&[], &tx_a).await.unwrap_err();
    assert_eq!(err.sqlstate, None);
    assert!(err.message.contains("another database"));

    // 消费入口：B 拒绝 A 的句柄（ForeignTransaction）且零副作用。
    let tx_a_commit = db_a.begin().await.unwrap();
    let err = db_b.commit(tx_a_commit).await.unwrap_err();
    assert!(
        matches!(&err, StorageError::Transaction(_)),
        "expected a Transaction handle rejection, got {err:?}"
    );
    assert!(
        err.to_string().contains("another database"),
        "expected ForeignTransaction, got {err}"
    );
    assert_eq!(err.sqlstate(), None);
    let tx_a_rollback = db_a.begin().await.unwrap();
    let err = db_b.rollback(tx_a_rollback).await.unwrap_err();
    assert!(
        matches!(&err, StorageError::Transaction(_)),
        "expected a Transaction handle rejection, got {err:?}"
    );
    assert!(
        err.to_string().contains("another database"),
        "expected ForeignTransaction, got {err}"
    );
    assert_eq!(err.sqlstate(), None);

    // B 零变化：活跃集、版本、WAL 字节、行数据（11/12 未写入）。
    let b_active_after = db_b.transaction_manager.active_transactions().await;
    assert_eq!(b_active_after, b_active_before);
    assert_eq!(
        db_b.transaction_manager.tx_versions().await,
        b_versions_before
    );
    assert_eq!(
        std::fs::metadata(&wal_b_path).map(|m| m.len()).unwrap_or(0),
        wal_b_len,
        "rejected foreign handles must not append B WAL records"
    );

    // A 事务仍可用并正常提交（两次 insert）。
    expect_affected(
        to_response(db_a.execute_in_tx("INSERT INTO ta VALUES (2)", &tx_a).await),
        "A insert after foreign rejections",
    );
    db_a.commit(tx_a).await.unwrap();
    assert_eq!(
        expect_rows(
            to_response(db_a.execute_sql("SELECT id FROM ta ORDER BY id").await),
            "A rows"
        ),
        vec![vec![serde_json::json!(1)], vec![serde_json::json!(2)]]
    );

    // B 自身事务仍可提交；被拒绝的 11/12 行不存在。
    db_b.commit(tx_b).await.unwrap();
    assert_eq!(
        expect_rows(
            to_response(db_b.execute_sql("SELECT id FROM tb ORDER BY id").await),
            "B rows"
        ),
        vec![vec![serde_json::json!(10)]]
    );
    db_a.close().await.unwrap();
    db_b.close().await.unwrap();
}

/// R4/S4（MS70 T4/ISS92）：显式事务写入后直接 drop 句柄（不提交/不滚回）→
/// 下一个写语句在取得写闸门之前触发回收；活跃集/`tx_versions`/写闸门清空，
/// 运行期与崩溃重开均不可见；零预算下一写成功即证明闸门已释放。
#[tokio::test]
async fn dropped_explicit_tx_is_reclaimed_at_next_trigger() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("drop.db");
    let db = Database::open_with_lock_wait(
        &path,
        IsolationLevel::RepeatableRead,
        None,
        Some(Duration::ZERO),
    )
    .await
    .unwrap();
    expect_ok(
        &to_response(db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY)").await),
        "create t",
    );
    db.checkpoint().await.unwrap();

    let tx = db.begin().await.unwrap();
    let tx_id = tx.id();
    expect_affected(
        to_response(db.execute_in_tx("INSERT INTO t VALUES (1)", &tx).await),
        "in-tx insert",
    );
    assert!(db
        .transaction_manager
        .active_transactions()
        .await
        .contains(&tx_id));
    assert!(!db.transaction_manager.get_tx_versions(tx_id).await.is_empty());
    drop(tx);

    // 下一个写语句：回收必须在取得零预算写闸门之前完成（否则登记残闸会
    // 立即 DatabaseLocked）。
    expect_affected(
        to_response(db.execute_sql("INSERT INTO t VALUES (2)").await),
        "next auto-commit write after dropped explicit tx",
    );
    assert!(!db
        .transaction_manager
        .active_transactions()
        .await
        .contains(&tx_id));
    assert!(db.transaction_manager.get_tx_versions(tx_id).await.is_empty());
    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT id FROM t ORDER BY id").await),
            "runtime rows"
        ),
        vec![vec![serde_json::json!(2)]],
        "dropped transaction row must be invisible at runtime"
    );

    // 崩溃式重开（shutdown + drop，不 close）：丢弃的行不可见，后续提交保留。
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
    drop(db);
    let reopened = Database::open(&path).await.unwrap();
    assert_eq!(
        expect_rows(
            to_response(reopened.execute_sql("SELECT id FROM t ORDER BY id").await),
            "reopened rows"
        ),
        vec![vec![serde_json::json!(2)]],
        "dropped transaction row must stay absent after reopen"
    );
    reopened.close().await.unwrap();
}

/// R4/S4（MS70 T4/ISS92）：:memory: 库的显式 Drop 回收（checkpoint/close 触发）——
/// 活跃集与版本清空、行不可见、后续写入正常。
#[tokio::test]
async fn dropped_in_memory_explicit_tx_is_reclaimed_at_next_trigger() {
    let db = Database::open_in_memory().await.unwrap();
    expect_ok(
        &to_response(db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY)").await),
        "create t",
    );
    let tx = db.begin().await.unwrap();
    let tx_id = tx.id();
    expect_affected(
        to_response(db.execute_in_tx("INSERT INTO t VALUES (1)", &tx).await),
        "in-tx insert",
    );
    drop(tx);
    db.checkpoint().await.unwrap();
    assert!(!db
        .transaction_manager
        .active_transactions()
        .await
        .contains(&tx_id));
    assert!(db.transaction_manager.get_tx_versions(tx_id).await.is_empty());
    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT id FROM t").await),
            "memory runtime rows"
        ),
        Vec::<Vec<serde_json::Value>>::new()
    );
    expect_affected(
        to_response(db.execute_sql("INSERT INTO t VALUES (2)").await),
        "later write",
    );

    // 第二个放弃句柄由 close 触发回收。
    let tx2 = db.begin().await.unwrap();
    let tx2_id = tx2.id();
    expect_affected(
        to_response(db.execute_in_tx("INSERT INTO t VALUES (3)", &tx2).await),
        "second in-tx insert",
    );
    drop(tx2);
    db.close().await.unwrap();
    assert!(!db
        .transaction_manager
        .active_transactions()
        .await
        .contains(&tx2_id));
    assert!(db.transaction_manager.get_tx_versions(tx2_id).await.is_empty());
}

/// R4/S4（MS70 T4/ISS92）：多文件显式事务丢弃主句柄 → 主库触发回收同时
/// 回收参与库的参与事务/版本/写闸门与参与登记；运行期与崩溃重开均不生效。
#[tokio::test]
async fn dropped_explicit_multi_file_tx_reclaims_participants() {
    let dir = tempdir().unwrap();
    let main_path = dir.path().join("main.db");
    let other_path = dir.path().join("other.db");
    let main = Database::open_with_lock_wait(
        &main_path,
        IsolationLevel::RepeatableRead,
        None,
        Some(Duration::ZERO),
    )
    .await
    .unwrap();
    let other = Arc::new(
        Database::open_with_lock_wait(
            &other_path,
            IsolationLevel::RepeatableRead,
            None,
            Some(Duration::ZERO),
        )
        .await
        .unwrap(),
    );
    expect_ok(
        &to_response(main.execute_sql("CREATE TABLE t (id INT PRIMARY KEY)").await),
        "create main t",
    );
    expect_ok(
        &to_response(other.execute_sql("CREATE TABLE u (id INT PRIMARY KEY)").await),
        "create other u",
    );
    main.checkpoint().await.unwrap();
    other.checkpoint().await.unwrap();

    let mut dbs = HashMap::new();
    dbs.insert("o".to_string(), other.clone());
    let route = AttachRoute::new(dbs);

    let tx = main.begin().await.unwrap();
    let main_tx_id = tx.id();
    expect_affected(
        to_response(main.execute_in_tx("INSERT INTO t VALUES (1)", &tx).await),
        "main in-tx insert",
    );
    let sql = "INSERT INTO o.u VALUES (5)";
    let stmts = parse_sql(sql).unwrap();
    let mut routed = RoutedTables::new();
    let plan = plan_stage_routed(&main, sql, stmts.first().unwrap(), Some(&route), &mut routed)
        .await
        .unwrap();
    expect_affected(
        to_response(execute_stage_in_tx_routed(&main, plan, main_tx_id, &routed).await),
        "attached in-tx insert",
    );
    let participant_ids = other.transaction_manager.active_transactions().await;
    assert_eq!(participant_ids.len(), 1, "participant tx must be active");
    let part_tx_id = participant_ids[0];
    drop(tx);

    // 主库 begin 触发回收：主库与参与库的参与事务/版本一并清理。
    let tx2 = main.begin().await.unwrap();
    assert!(!main
        .transaction_manager
        .active_transactions()
        .await
        .contains(&main_tx_id));
    assert!(
        other.transaction_manager.active_transactions().await.is_empty(),
        "participant tx must be reclaimed with the dropped main handle"
    );
    assert!(main
        .transaction_manager
        .get_tx_versions(main_tx_id)
        .await
        .is_empty());
    assert!(other
        .transaction_manager
        .get_tx_versions(part_tx_id)
        .await
        .is_empty());

    // 零预算下一写：主库与参与库写闸门均已释放。
    expect_affected(
        to_response(main.execute_in_tx("INSERT INTO t VALUES (2)", &tx2).await),
        "main write after reclaim",
    );
    main.commit(tx2).await.unwrap();
    let txo = other.begin().await.unwrap();
    expect_affected(
        to_response(other.execute_in_tx("INSERT INTO u VALUES (6)", &txo).await),
        "participant write after reclaim",
    );
    other.commit(txo).await.unwrap();

    assert_eq!(
        expect_rows(
            to_response(main.execute_sql("SELECT id FROM t").await),
            "main runtime rows"
        ),
        vec![vec![serde_json::json!(2)]]
    );
    assert_eq!(
        expect_rows(
            to_response(other.execute_sql("SELECT id FROM u").await),
            "other runtime rows"
        ),
        vec![vec![serde_json::json!(6)]]
    );

    // 崩溃式重开：丢弃的两侧行均不生效，新提交保留。
    main.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
    other.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
    drop(route);
    drop(routed);
    drop(other);
    drop(main);
    let main_reopened = Database::open(&main_path).await.unwrap();
    let other_reopened = Database::open(&other_path).await.unwrap();
    assert_eq!(
        expect_rows(
            to_response(main_reopened.execute_sql("SELECT id FROM t").await),
            "reopened main rows"
        ),
        vec![vec![serde_json::json!(2)]]
    );
    assert_eq!(
        expect_rows(
            to_response(other_reopened.execute_sql("SELECT id FROM u").await),
            "reopened other rows"
        ),
        vec![vec![serde_json::json!(6)]]
    );
    main_reopened.close().await.unwrap();
    other_reopened.close().await.unwrap();
}

/// R1/S1.5: without an explicit transaction, `execute_sql` still auto-commits.
#[tokio::test]
async fn implicit_execute_sql_autocommits_unchanged() {
    let (db, _dir) = open_db().await;
    expect_ok(
        &to_response(
            db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)")
                .await,
        ),
        "create t",
    );

    expect_affected(
        to_response(
            db.execute_sql("INSERT INTO t (id, name) VALUES (1, 'a')")
                .await,
        ),
        "implicit insert",
    );

    // Auto-committed: visible immediately through a fresh statement.
    let rows = expect_rows(
        to_response(db.execute_sql("SELECT * FROM t").await),
        "select",
    );
    assert_eq!(rows.len(), 1);

    // And no transaction lingers in the active set.
    assert!(db
        .transaction_manager
        .active_transactions()
        .await
        .is_empty());
}

/// R1/S1.6: every version written inside one explicit tx carries
/// `create_tx_id == tx.id()` (never 0, never another tx), before and after
/// the commit.
#[tokio::test]
async fn explicit_tx_reuses_tx_id_across_statements() {
    let (db, _dir) = open_db().await;
    expect_ok(
        &to_response(
            db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)")
                .await,
        ),
        "create t",
    );

    let tx = db.begin().await.unwrap();
    let tx_id = tx.id();

    for (id, name) in [(1, "a"), (2, "b"), (3, "c")] {
        expect_affected(
            to_response(
                db.execute_in_tx(
                    &format!("INSERT INTO t (id, name) VALUES ({}, '{}')", id, name),
                    &tx,
                )
                .await,
            ),
            &format!("in-tx insert {}", id),
        );
    }

    let t = db.get_table("t").await.unwrap();
    for id in 1i64..=3 {
        let rid = t
            .index_manager
            .search(&id.to_be_bytes())
            .await
            .unwrap()
            .unwrap_or_else(|| panic!("row {} missing before commit", id));
        let vh = db.buffer_pool.read_version_header(rid).await.unwrap();
        assert_eq!(
            vh.create_tx_id(),
            tx_id,
            "row {} must reuse the explicit tx id",
            id
        );
        assert_ne!(vh.create_tx_id(), 0);
    }

    db.commit(tx).await.unwrap();

    for id in 1i64..=3 {
        let rid = t
            .index_manager
            .search(&id.to_be_bytes())
            .await
            .unwrap()
            .unwrap_or_else(|| panic!("row {} missing after commit", id));
        let vh = db.buffer_pool.read_version_header(rid).await.unwrap();
        assert_eq!(
            vh.create_tx_id(),
            tx_id,
            "commit must not rewrite create_tx_id"
        );
        assert_eq!(
            vh.commit_tx_id(),
            Some(tx_id),
            "commit must stamp commit_tx_id with the explicit tx id"
        );
    }
}

// ===========================================================================
// MS24 Iteration 001 replan 2.9 — 回滚后墓碑行的索引条目还原
// （`mvcc-tombstone-visibility` ADDED R6 S1-S7 / `sql-constraint-enforcement`
// MODIFIED R3 新增场景）
//
// 删除者事务回滚时，墓碑行在删除前最新存活版本的 PK 与唯一索引条目 SHALL
// 全部还原：修复前条目在删除时已被清理、回滚时因墓碑 slot 无条目而无法定位
// 而整体跳过，产生两类可观察错误结果——PK 等值点查漏行（行在全表扫描可见）
// 与唯一值被释放后可再次插入（`UNIQUE` 静默失效）。
// ===========================================================================

/// R6/S1：DELETE 回滚后原行经 PK 等值点查可达（修复前点查为空）。
#[tokio::test]
async fn rollback_of_delete_restores_pk_point_lookup() {
    let (db, _dir) = open_db().await;
    expect_ok(
        &to_response(
            db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)")
                .await,
        ),
        "create t",
    );
    expect_ok(
        &to_response(
            db.execute_sql("INSERT INTO t (id, name) VALUES (1, 'a')")
                .await,
        ),
        "seed insert",
    );

    let tx = db.begin().await.unwrap();
    expect_affected(
        to_response(db.execute_in_tx("DELETE FROM t WHERE id = 1", &tx).await),
        "in-tx delete",
    );
    db.rollback(tx).await.unwrap();

    let rows = expect_rows(
        to_response(db.execute_sql("SELECT * FROM t WHERE id = 1").await),
        "pk point lookup after delete rollback",
    );
    assert_eq!(
        rows,
        vec![vec![serde_json::json!(1), serde_json::json!("a")]],
        "回滚后 PK 等值点查必须可达"
    );
}

/// R6/S2：DELETE 回滚后原唯一值仍被复现行占用（修复后可再次插入同值）。
#[tokio::test]
async fn rollback_of_delete_keeps_unique_value_occupied() {
    let (db, _dir) = open_db().await;
    expect_ok(
        &to_response(
            db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, code INT UNIQUE)")
                .await,
        ),
        "create t",
    );
    expect_ok(
        &to_response(
            db.execute_sql("INSERT INTO t (id, code) VALUES (1, 100)")
                .await,
        ),
        "seed insert",
    );

    let tx = db.begin().await.unwrap();
    expect_affected(
        to_response(db.execute_in_tx("DELETE FROM t WHERE id = 1", &tx).await),
        "in-tx delete",
    );
    db.rollback(tx).await.unwrap();

    let resp = to_response(
        db.execute_sql("INSERT INTO t (id, code) VALUES (2, 100)")
            .await,
    );
    assert!(
        matches!(resp, Response::Error { .. }),
        "回滚后原唯一值必须仍被占用（UNIQUE 不得静默失效），got: {:?}",
        resp
    );
}

/// R6/S3：REPLACE 回滚后原行完整复现（PK 点查可达 + 原唯一值仍占用）。
#[tokio::test]
async fn rollback_of_replace_restores_row_fully() {
    let (db, _dir) = open_db().await;
    expect_ok(
        &to_response(
            db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, code INT UNIQUE)")
                .await,
        ),
        "create t",
    );
    expect_ok(
        &to_response(
            db.execute_sql("INSERT INTO t (id, code) VALUES (1, 100)")
                .await,
        ),
        "seed insert",
    );

    let tx = db.begin().await.unwrap();
    assert_eq!(
        expect_affected(
            to_response(
                db.execute_in_tx("REPLACE INTO t (id, code) VALUES (1, 300)", &tx)
                    .await
            ),
            "in-tx replace",
        ),
        1
    );
    db.rollback(tx).await.unwrap();

    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t WHERE id = 1").await),
            "pk point lookup after replace rollback",
        ),
        vec![vec![serde_json::json!(1), serde_json::json!(100)]],
        "回滚后原行必须经点查完整复现"
    );
    let resp = to_response(
        db.execute_sql("INSERT INTO t (id, code) VALUES (2, 100)")
            .await,
    );
    assert!(
        matches!(resp, Response::Error { .. }),
        "回滚后原唯一值必须仍被占用，got: {:?}",
        resp
    );
}

/// R6/S4：同事务 update→delete 回滚后点查指向更新前版本（非本事务创建的
/// 首个前驱版本）。
#[tokio::test]
async fn rollback_of_update_then_delete_restores_pre_update_version() {
    let (db, _dir) = open_db().await;
    expect_ok(
        &to_response(
            db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)")
                .await,
        ),
        "create t",
    );
    expect_ok(
        &to_response(
            db.execute_sql("INSERT INTO t (id, name) VALUES (1, 'a')")
                .await,
        ),
        "seed insert",
    );

    let tx = db.begin().await.unwrap();
    expect_affected(
        to_response(
            db.execute_in_tx("UPDATE t SET name = 'b' WHERE id = 1", &tx)
                .await,
        ),
        "in-tx update",
    );
    expect_affected(
        to_response(db.execute_in_tx("DELETE FROM t WHERE id = 1", &tx).await),
        "in-tx delete",
    );
    db.rollback(tx).await.unwrap();

    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t WHERE id = 1").await),
            "pk point lookup after update+delete rollback",
        ),
        vec![vec![serde_json::json!(1), serde_json::json!("a")]],
        "回滚必须跳过本事务的 update 版本、指向更新前的存活版本"
    );
    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t").await),
            "full scan after update+delete rollback",
        )
        .len(),
        1,
        "回滚后不得残留重复行"
    );
}

/// R6/S5：单条 auto-commit 的失败 REPLACE（先删后校验）经语句级 abort 后
/// 原行点查可达、扫描单行——修复前扫描可见但点查漏行。
///
/// 输入取非键 VARCHAR 列收 Int：仲裁（PK + 唯一列）通过 → 冲突行已删 →
/// `insert_row` 一般类型门拒绝（design D5 步骤 6 顺序）。唯一列收非法类型
/// 值会在 `arbitrate` 的 F1 守卫处提前拒绝，删除尚未发生，不覆盖本路径。
#[tokio::test]
async fn failed_replace_statement_leaves_no_index_residue() {
    let (db, _dir) = open_db().await;
    expect_ok(
        &to_response(
            db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, code INT UNIQUE, note VARCHAR)")
                .await,
        ),
        "create t",
    );
    expect_ok(
        &to_response(
            db.execute_sql("INSERT INTO t (id, code, note) VALUES (1, 10, 'keep')")
                .await,
        ),
        "seed insert",
    );

    let resp = to_response(
        db.execute_sql("REPLACE INTO t (id, code, note) VALUES (1, 10, 123)")
            .await,
    );
    assert!(
        matches!(resp, Response::Error { .. }),
        "note 列收 Int 必须被类型门拒绝，got: {:?}",
        resp
    );

    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t WHERE id = 1").await),
            "pk point lookup after failed replace",
        ),
        vec![vec![
            serde_json::json!(1),
            serde_json::json!(10),
            serde_json::json!("keep")
        ]],
        "失败 REPLACE 回滚后原行点查必须可达"
    );
    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t").await),
            "full scan after failed replace",
        )
        .len(),
        1,
        "失败 REPLACE 回滚后扫描必须单行"
    );
    let resp = to_response(
        db.execute_sql("INSERT INTO t (id, code, note) VALUES (2, 10, 'other')")
            .await,
    );
    assert!(
        matches!(resp, Response::Error { .. }),
        "失败 REPLACE 回滚后原唯一值必须仍被占用，got: {:?}",
        resp
    );
}

/// R6/S6：回滚还原的索引条目经 checkpoint 持久化，干净重开两态一致。
#[tokio::test]
async fn rollback_index_restore_survives_clean_reopen() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("explicit_tx.db");

    {
        let db = Database::open(&path).await.unwrap();
        expect_ok(
            &to_response(
                db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, code INT UNIQUE)")
                    .await,
            ),
            "create t",
        );
        expect_ok(
            &to_response(
                db.execute_sql("INSERT INTO t (id, code) VALUES (1, 100)")
                    .await,
            ),
            "seed insert",
        );

        let tx = db.begin().await.unwrap();
        expect_affected(
            to_response(db.execute_in_tx("DELETE FROM t WHERE id = 1", &tx).await),
            "in-tx delete",
        );
        db.rollback(tx).await.unwrap();
        db.close().await.unwrap();
    }

    let db2 = Database::open(&path).await.unwrap();
    assert_eq!(
        expect_rows(
            to_response(db2.execute_sql("SELECT * FROM t WHERE id = 1").await),
            "pk point lookup after clean reopen",
        ),
        vec![vec![serde_json::json!(1), serde_json::json!(100)]],
        "干净重开后 PK 等值点查必须仍可达"
    );
    let resp = to_response(
        db2.execute_sql("INSERT INTO t (id, code) VALUES (2, 100)")
            .await,
    );
    assert!(
        matches!(resp, Response::Error { .. }),
        "干净重开后原唯一值必须仍被占用，got: {:?}",
        resp
    );
    db2.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

// ===========================================================================
// MS21 Iter000（change 2026-09-29-ms21-ddl-evolution）：rekey UPDATE 回滚后
// 索引条目一致——修复前 A 趟以反查键（rekey 后为新键）执行 `update`，把新
// 键条目指向 prev 版本而旧键条目缺失，产生旧键点查漏行、新键残留误拒、
// 唯一列 UNIQUE 静默失效三类可观察错误结果。
// ===========================================================================

/// 场景 1：PK rekey 回滚后旧键点查可达（修复前旧键条目缺失、点查漏行）。
#[tokio::test]
async fn rollback_of_pk_rekey_restores_old_key_lookup() {
    let (db, _dir) = open_db().await;
    expect_ok(
        &to_response(
            db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, v INT)")
                .await,
        ),
        "create t",
    );
    expect_ok(
        &to_response(db.execute_sql("INSERT INTO t VALUES (5, 100)").await),
        "seed insert",
    );

    let tx = db.begin().await.unwrap();
    expect_affected(
        to_response(
            db.execute_in_tx("UPDATE t SET id = 7 WHERE id = 5", &tx)
                .await,
        ),
        "in-tx rekey update",
    );
    db.rollback(tx).await.unwrap();

    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t WHERE id = 5").await),
            "old key point lookup after rekey rollback"
        ),
        vec![vec![serde_json::json!(5), serde_json::json!(100)]],
        "rekey 回滚后旧键 5 点查必须可达"
    );
}

/// 场景 2：PK rekey 回滚后新键无残留——点查空集，新键 INSERT 不被误拒。
#[tokio::test]
async fn rollback_of_pk_rekey_leaves_no_new_key_residue() {
    let (db, _dir) = open_db().await;
    expect_ok(
        &to_response(
            db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, v INT)")
                .await,
        ),
        "create t",
    );
    expect_ok(
        &to_response(db.execute_sql("INSERT INTO t VALUES (5, 100)").await),
        "seed insert",
    );

    let tx = db.begin().await.unwrap();
    expect_affected(
        to_response(
            db.execute_in_tx("UPDATE t SET id = 7 WHERE id = 5", &tx)
                .await,
        ),
        "in-tx rekey update",
    );
    db.rollback(tx).await.unwrap();

    let rows = expect_rows(
        to_response(db.execute_sql("SELECT * FROM t WHERE id = 7").await),
        "new key point lookup after rekey rollback",
    );
    assert!(
        rows.is_empty(),
        "rekey 回滚后新键 7 点查必须为空集，got: {:?}",
        rows
    );
    let resp = to_response(db.execute_sql("INSERT INTO t VALUES (7, 200)").await);
    assert!(
        !matches!(resp, Response::Error { .. }),
        "回滚后新键 7 的 INSERT 不得被残留条目误拒，got: {:?}",
        resp
    );
}

/// 场景 3：唯一列 rekey 回滚后条目与存活版本一致——原值 5 仍占用（同值
/// 重插被 UNIQUE 拒绝）、新值 9 释放（重插可达）。唯一列无索引路由，占用
/// 与释放经 INSERT 的唯一预检观察。
#[tokio::test]
async fn rollback_of_unique_rekey_keeps_entries_consistent() {
    let (db, _dir) = open_db().await;
    expect_ok(
        &to_response(
            db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, code INT UNIQUE)")
                .await,
        ),
        "create t",
    );
    expect_ok(
        &to_response(db.execute_sql("INSERT INTO t VALUES (1, 5)").await),
        "seed insert",
    );

    let tx = db.begin().await.unwrap();
    expect_affected(
        to_response(
            db.execute_in_tx("UPDATE t SET code = 9 WHERE id = 1", &tx)
                .await,
        ),
        "in-tx unique rekey update",
    );
    db.rollback(tx).await.unwrap();

    let rows = expect_rows(
        to_response(db.execute_sql("SELECT * FROM t WHERE code = 5").await),
        "unique old value scan after rollback",
    );
    assert_eq!(
        rows,
        vec![vec![serde_json::json!(1), serde_json::json!(5)]],
        "回滚后原行 (1, 5) 必须经扫描可达"
    );

    let resp = to_response(db.execute_sql("INSERT INTO t VALUES (2, 5)").await);
    assert!(
        matches!(resp, Response::Error { .. }),
        "回滚后原唯一值 5 必须仍被占用（UNIQUE 不得静默失效），got: {:?}",
        resp
    );

    let resp = to_response(db.execute_sql("INSERT INTO t VALUES (2, 9)").await);
    assert!(
        !matches!(resp, Response::Error { .. }),
        "回滚后新唯一值 9 必须被释放（不得被残留条目误拒），got: {:?}",
        resp
    );
}

/// 场景 4：rekey UPDATE 回滚后干净重开与崩溃恢复两态一致——运行期断言与
/// 重开断言同型（恢复面以数据页重建索引，天然收敛；运行期行为必须一致）。
#[tokio::test]
async fn rollback_of_pk_rekey_consistent_across_crash_reopen() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("explicit_tx.db");

    {
        let db = Database::open(&path).await.unwrap();
        expect_ok(
            &to_response(
                db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, v INT)")
                    .await,
            ),
            "create t",
        );
        // DDL 无 WAL 记录：catalog 经 buffer_pool 落盘（夹具先例），否则
        // 重开 redo 必 table not found。
        db.buffer_pool.flush_all().await.unwrap();
        expect_ok(
            &to_response(db.execute_sql("INSERT INTO t VALUES (5, 100)").await),
            "seed insert",
        );

        let tx = db.begin().await.unwrap();
        expect_affected(
            to_response(
                db.execute_in_tx("UPDATE t SET id = 7 WHERE id = 5", &tx)
                    .await,
            ),
            "in-tx rekey update",
        );
        db.rollback(tx).await.unwrap();

        // 运行期两态比较面（修复前：旧键空集 + 新键返回 (5, 100)，RED）
        assert_eq!(
            expect_rows(
                to_response(db.execute_sql("SELECT * FROM t WHERE id = 5").await),
                "runtime old key lookup"
            ),
            vec![vec![serde_json::json!(5), serde_json::json!(100)]],
            "运行期旧键 5 点查必须可达"
        );
        let rows = expect_rows(
            to_response(db.execute_sql("SELECT * FROM t WHERE id = 7").await),
            "runtime new key lookup",
        );
        assert!(
            rows.is_empty(),
            "运行期新键 7 点查必须为空集，got: {:?}",
            rows
        );

        db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
        drop(db); // 崩溃模拟：不 close（不 checkpoint、不刷数据页）
    }

    let db2 = Database::open(&path).await.unwrap();
    assert_eq!(
        expect_rows(
            to_response(db2.execute_sql("SELECT * FROM t WHERE id = 5").await),
            "recovered old key lookup"
        ),
        vec![vec![serde_json::json!(5), serde_json::json!(100)]],
        "恢复后旧键 5 点查必须可达"
    );
    let rows = expect_rows(
        to_response(db2.execute_sql("SELECT * FROM t WHERE id = 7").await),
        "recovered new key lookup",
    );
    assert!(
        rows.is_empty(),
        "恢复后新键 7 点查必须为空集，got: {:?}",
        rows
    );
    let resp = to_response(db2.execute_sql("INSERT INTO t VALUES (7, 200)").await);
    assert!(
        !matches!(resp, Response::Error { .. }),
        "恢复后新键 7 的 INSERT 必须可用，got: {:?}",
        resp
    );
    db2.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// 附加形态：SET 唯一列从 NULL 改值的回滚——prev 该列为 NULL（派生键
/// None），修复前把新值键条目 update 指向 prev，新值 9 残留占用；修复后
/// 仅删除不回插，9 释放。
#[tokio::test]
async fn rollback_of_unique_set_from_null_releases_new_value() {
    let (db, _dir) = open_db().await;
    expect_ok(
        &to_response(
            db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, code INT UNIQUE)")
                .await,
        ),
        "create t",
    );
    expect_ok(
        &to_response(db.execute_sql("INSERT INTO t (id) VALUES (1)").await),
        "seed insert (code NULL)",
    );

    let tx = db.begin().await.unwrap();
    expect_affected(
        to_response(
            db.execute_in_tx("UPDATE t SET code = 9 WHERE id = 1", &tx)
                .await,
        ),
        "in-tx set unique from null",
    );
    db.rollback(tx).await.unwrap();

    let rows = expect_rows(
        to_response(db.execute_sql("SELECT * FROM t WHERE code = 9").await),
        "scan for new value after rollback",
    );
    assert!(
        rows.is_empty(),
        "回滚后新值 9 不得经扫描可达，got: {:?}",
        rows
    );
    let resp = to_response(db.execute_sql("INSERT INTO t VALUES (2, 9)").await);
    assert!(
        !matches!(resp, Response::Error { .. }),
        "回滚后新唯一值 9 必须被释放（不得被残留条目误拒），got: {:?}",
        resp
    );
}

// ===========================================================================
// MS21 Iter001（change 2026-09-29-ms21-ddl-evolution / design D17）：SET 唯一
// 列为 NULL 的回滚还原——修复前 A 趟唯一臂以唯一反查为门，值→NULL 的
// UPDATE 已在写入期删除旧条目且 NULL 不入索引，反查 None 整臂跳过：旧唯
// 一键条目缺失，同值重插不再被 UNIQUE 拒绝（静默失效）。
// ===========================================================================

/// T7-①：值→NULL 回滚后旧值占用还原——同值 INSERT 被 DuplicateKey 拒绝、
/// 原行经唯一列扫描可达。
///
/// RED（修复前实测）：INSERT (2, 5) 成功（UNIQUE 静默失效）。
#[tokio::test]
async fn rollback_of_unique_set_to_null_restores_old_value_occupation() {
    let (db, _dir) = open_db().await;
    expect_ok(
        &to_response(
            db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, code INT UNIQUE)")
                .await,
        ),
        "create t",
    );
    expect_ok(
        &to_response(db.execute_sql("INSERT INTO t VALUES (1, 5)").await),
        "seed insert",
    );

    let tx = db.begin().await.unwrap();
    expect_affected(
        to_response(
            db.execute_in_tx("UPDATE t SET code = NULL WHERE id = 1", &tx)
                .await,
        ),
        "in-tx set unique to null",
    );
    db.rollback(tx).await.unwrap();

    // 修复前：旧值 5 条目缺失 → INSERT 成功（RED）
    let resp = to_response(db.execute_sql("INSERT INTO t VALUES (2, 5)").await);
    assert!(
        matches!(resp, Response::Error { .. }),
        "回滚后旧唯一值 5 必须仍被占用（UNIQUE 不得静默失效），got: {:?}",
        resp
    );

    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t WHERE code = 5").await),
            "old value scan after rollback"
        ),
        vec![vec![serde_json::json!(1), serde_json::json!(5)]],
        "回滚后原行 (1, 5) 必须经唯一列扫描可达"
    );
}

/// T7-②：值→NULL 回滚还原跨崩溃重开两态一致（`:437` 模式——运行期断言
/// 与重开断言同型，恢复面以数据页重建索引）。
#[tokio::test]
async fn rollback_of_unique_set_to_null_consistent_across_crash_reopen() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("explicit_tx.db");

    {
        let db = Database::open(&path).await.unwrap();
        expect_ok(
            &to_response(
                db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, code INT UNIQUE)")
                    .await,
            ),
            "create t",
        );
        // DDL 无 WAL 记录：catalog 经 buffer_pool 落盘（夹具先例），否则
        // 重开 redo 必 table not found。
        db.buffer_pool.flush_all().await.unwrap();
        expect_ok(
            &to_response(db.execute_sql("INSERT INTO t VALUES (1, 5)").await),
            "seed insert",
        );

        let tx = db.begin().await.unwrap();
        expect_affected(
            to_response(
                db.execute_in_tx("UPDATE t SET code = NULL WHERE id = 1", &tx)
                    .await,
            ),
            "in-tx set unique to null",
        );
        db.rollback(tx).await.unwrap();

        // 运行期两态比较面（修复前：INSERT 成功，RED）
        let resp = to_response(db.execute_sql("INSERT INTO t VALUES (2, 5)").await);
        assert!(
            matches!(resp, Response::Error { .. }),
            "运行期旧唯一值 5 必须仍被占用，got: {:?}",
            resp
        );

        db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
        drop(db); // 崩溃模拟：不 close（不 checkpoint、不刷数据页）
    }

    let db2 = Database::open(&path).await.unwrap();
    let resp = to_response(db2.execute_sql("INSERT INTO t VALUES (2, 5)").await);
    assert!(
        matches!(resp, Response::Error { .. }),
        "恢复后旧唯一值 5 必须仍被占用（两态一致），got: {:?}",
        resp
    );
    assert_eq!(
        expect_rows(
            to_response(db2.execute_sql("SELECT * FROM t WHERE code = 5").await),
            "old value scan after crash reopen"
        ),
        vec![vec![serde_json::json!(1), serde_json::json!(5)]],
        "恢复后原行 (1, 5) 必须经唯一列扫描可达"
    );
    db2.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

// ===========================================================================
// ISS109（R9）：回滚索引还原确定性——PK / 唯一 / 二级三索引在版本链多形态
// 下的回滚终态恰一条指向存活版本，无重复/无悬空/无指向已中止或中间版本。
// ===========================================================================

/// ISS109 真实入口：UPDATE→DELETE 同一行回滚后三索引各恰一条指向更新前版本。
#[tokio::test]
async fn rollback_of_update_then_delete_restores_single_index_entries() {
    let (db, _dir) = open_db().await;
    setup_pk_unique_secondary_table(&db, "t").await;
    expect_ok(
        &to_response(
            db.execute_sql("INSERT INTO t (id, code, tag) VALUES (1, 10, 100)")
                .await,
        ),
        "seed insert",
    );

    let tx = db.begin().await.unwrap();
    expect_affected(
        to_response(
            db.execute_in_tx("UPDATE t SET code = 20, tag = 200 WHERE id = 1", &tx)
                .await,
        ),
        "in-tx update",
    );
    expect_affected(
        to_response(db.execute_in_tx("DELETE FROM t WHERE id = 1", &tx).await),
        "in-tx delete",
    );
    db.rollback(tx).await.unwrap();

    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t WHERE id = 1").await),
            "pk point lookup after update+delete rollback",
        ),
        vec![row3(1, 10, 100)],
        "回滚后主键点查必须只返回更新前版本"
    );
    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t").await),
            "full scan after update+delete rollback",
        ),
        vec![row3(1, 10, 100)],
        "回滚后全表扫描必须恰一行且为更新前版本"
    );
    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t WHERE code = 10").await),
            "unique lookup after update+delete rollback",
        ),
        vec![row3(1, 10, 100)],
        "回滚后原唯一值查询必须恰一行"
    );
    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t WHERE tag = 100").await),
            "secondary lookup after update+delete rollback",
        ),
        vec![row3(1, 10, 100)],
        "回滚后原二级索引值查询必须恰一行"
    );
    assert_single_index_entries(&db, "t", 1, 10, 100, "update then delete rollback").await;

    let resp = to_response(db.execute_sql("INSERT INTO t VALUES (1, 10, 300)").await);
    assert!(
        matches!(resp, Response::Error { .. }),
        "回滚后原主键 1 必须仍被占用，got: {:?}",
        resp
    );
    let resp = to_response(db.execute_sql("INSERT INTO t VALUES (2, 10, 300)").await);
    assert!(
        matches!(resp, Response::Error { .. }),
        "回滚后原唯一值 10 必须仍被占用，got: {:?}",
        resp
    );
    let resp = to_response(db.execute_sql("INSERT INTO t VALUES (2, 20, 200)").await);
    assert!(
        !matches!(resp, Response::Error { .. }),
        "回滚后新唯一值 20 与新二级值 200 必须已释放，got: {:?}",
        resp
    );
}

/// UPDATE→UPDATE→DELETE 同事务链回滚后三索引各恰一条指向 S。
#[tokio::test]
async fn rollback_of_update_update_then_delete_restores_single_index_entries() {
    let (db, _dir) = open_db().await;
    setup_pk_unique_secondary_table(&db, "t").await;
    expect_ok(
        &to_response(
            db.execute_sql("INSERT INTO t (id, code, tag) VALUES (1, 10, 100)")
                .await,
        ),
        "seed insert",
    );

    let tx = db.begin().await.unwrap();
    expect_affected(
        to_response(
            db.execute_in_tx("UPDATE t SET code = 20, tag = 200 WHERE id = 1", &tx)
                .await,
        ),
        "first in-tx update",
    );
    expect_affected(
        to_response(
            db.execute_in_tx("UPDATE t SET code = 30, tag = 300 WHERE id = 1", &tx)
                .await,
        ),
        "second in-tx update",
    );
    expect_affected(
        to_response(db.execute_in_tx("DELETE FROM t WHERE id = 1", &tx).await),
        "in-tx delete",
    );
    db.rollback(tx).await.unwrap();

    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t WHERE id = 1").await),
            "pk point lookup after update+update+delete rollback",
        ),
        vec![row3(1, 10, 100)],
        "回滚后主键点查必须只返回更新前版本"
    );
    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t").await),
            "full scan after update+update+delete rollback",
        ),
        vec![row3(1, 10, 100)],
        "回滚后全表扫描必须恰一行"
    );
    assert_single_index_entries(
        &db,
        "t",
        1,
        10,
        100,
        "update update delete rollback",
    )
    .await;
}

/// UPDATE→UPDATE 无 DELETE 时回滚后不得残留指向本事务中间版本的条目。
#[tokio::test]
async fn rollback_of_update_update_restores_single_index_entries() {
    let (db, _dir) = open_db().await;
    setup_pk_unique_secondary_table(&db, "t").await;
    expect_ok(
        &to_response(
            db.execute_sql("INSERT INTO t (id, code, tag) VALUES (1, 10, 100)")
                .await,
        ),
        "seed insert",
    );

    let tx = db.begin().await.unwrap();
    expect_affected(
        to_response(
            db.execute_in_tx("UPDATE t SET code = 20, tag = 200 WHERE id = 1", &tx)
                .await,
        ),
        "first in-tx update",
    );
    expect_affected(
        to_response(
            db.execute_in_tx("UPDATE t SET code = 30, tag = 300 WHERE id = 1", &tx)
                .await,
        ),
        "second in-tx update",
    );
    db.rollback(tx).await.unwrap();

    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t WHERE id = 1").await),
            "pk point lookup after update+update rollback",
        ),
        vec![row3(1, 10, 100)],
        "回滚后主键点查必须只返回更新前版本"
    );
    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t").await),
            "full scan after update+update rollback",
        ),
        vec![row3(1, 10, 100)],
        "回滚后全表扫描必须恰一行"
    );
    assert_single_index_entries(&db, "t", 1, 10, 100, "update update rollback").await;
}

/// INSERT→UPDATE（无存活前驱）回滚后三索引为空且同键可重插。
#[tokio::test]
async fn rollback_of_insert_update_removes_index_entries() {
    let (db, _dir) = open_db().await;
    setup_pk_unique_secondary_table(&db, "t").await;

    let tx = db.begin().await.unwrap();
    expect_affected(
        to_response(
            db.execute_in_tx("INSERT INTO t (id, code, tag) VALUES (5, 50, 500)", &tx)
                .await,
        ),
        "in-tx insert",
    );
    expect_affected(
        to_response(
            db.execute_in_tx("UPDATE t SET code = 60, tag = 600 WHERE id = 5", &tx)
                .await,
        ),
        "in-tx update of own insert",
    );
    db.rollback(tx).await.unwrap();

    assert_all_index_trees_empty(&db, "t", "insert then update rollback").await;
    assert!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t").await),
            "full scan after insert+update rollback",
        )
        .is_empty(),
        "回滚后不得残留本事务新建行"
    );
    assert!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t WHERE id = 5").await),
            "pk lookup after insert+update rollback",
        )
        .is_empty(),
        "回滚后无存活前驱的行不得经主键点查可见"
    );
    expect_affected(
        to_response(db.execute_sql("INSERT INTO t VALUES (5, 50, 500)").await),
        "reinsert same keys after insert+update rollback",
    );
}

/// INSERT→DELETE（无存活前驱）回滚后三索引为空且同键可重插。
#[tokio::test]
async fn rollback_of_insert_delete_removes_index_entries() {
    let (db, _dir) = open_db().await;
    setup_pk_unique_secondary_table(&db, "t").await;

    let tx = db.begin().await.unwrap();
    expect_affected(
        to_response(
            db.execute_in_tx("INSERT INTO t (id, code, tag) VALUES (5, 50, 500)", &tx)
                .await,
        ),
        "in-tx insert",
    );
    expect_affected(
        to_response(db.execute_in_tx("DELETE FROM t WHERE id = 5", &tx).await),
        "in-tx delete of own insert",
    );
    db.rollback(tx).await.unwrap();

    assert_all_index_trees_empty(&db, "t", "insert then delete rollback").await;
    assert!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t").await),
            "full scan after insert+delete rollback",
        )
        .is_empty(),
        "回滚后不得残留本事务新建后删除的行"
    );
    expect_affected(
        to_response(db.execute_sql("INSERT INTO t VALUES (5, 50, 500)").await),
        "reinsert same keys after insert+delete rollback",
    );
}

/// INSERT→UPDATE→DELETE 同事务建删形态回滚后三索引为空且同键可重插。
#[tokio::test]
async fn rollback_of_insert_update_delete_removes_index_entries() {
    let (db, _dir) = open_db().await;
    setup_pk_unique_secondary_table(&db, "t").await;

    let tx = db.begin().await.unwrap();
    expect_affected(
        to_response(
            db.execute_in_tx("INSERT INTO t (id, code, tag) VALUES (5, 50, 500)", &tx)
                .await,
        ),
        "in-tx insert",
    );
    expect_affected(
        to_response(
            db.execute_in_tx("UPDATE t SET code = 60, tag = 600 WHERE id = 5", &tx)
                .await,
        ),
        "in-tx update",
    );
    expect_affected(
        to_response(db.execute_in_tx("DELETE FROM t WHERE id = 5", &tx).await),
        "in-tx delete",
    );
    db.rollback(tx).await.unwrap();

    assert_all_index_trees_empty(&db, "t", "insert update delete rollback").await;
    assert!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t").await),
            "full scan after insert+update+delete rollback",
        )
        .is_empty(),
        "回滚后不得残留本事务新建并删除的行"
    );
    expect_affected(
        to_response(db.execute_sql("INSERT INTO t VALUES (5, 50, 500)").await),
        "reinsert same keys after insert+update+delete rollback",
    );
}

/// UPDATE SET PK = NULL 回滚后 PK/唯一/二级三索引皆还原为存活版本。
#[tokio::test]
async fn rollback_of_pk_set_null_clears_unique_and_secondary_entries() {
    let (db, _dir) = open_db().await;
    setup_pk_unique_secondary_table(&db, "t").await;
    expect_ok(
        &to_response(
            db.execute_sql("INSERT INTO t (id, code, tag) VALUES (1, 10, 100)")
                .await,
        ),
        "seed insert",
    );

    let tx = db.begin().await.unwrap();
    expect_affected(
        to_response(db.execute_in_tx("UPDATE t SET id = NULL WHERE id = 1", &tx).await),
        "in-tx pk to null",
    );
    db.rollback(tx).await.unwrap();

    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t WHERE id = 1").await),
            "pk lookup after pk-to-null rollback",
        ),
        vec![row3(1, 10, 100)],
        "回滚后原主键点查必须返回存活版本"
    );
    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t").await),
            "full scan after pk-to-null rollback",
        ),
        vec![row3(1, 10, 100)],
        "回滚后全表扫描必须恰一行存活版本"
    );
    assert_single_index_entries(&db, "t", 1, 10, 100, "pk-to-null rollback").await;

    let resp = to_response(db.execute_sql("INSERT INTO t VALUES (2, 10, 300)").await);
    assert!(
        matches!(resp, Response::Error { .. }),
        "回滚后原唯一值 10 必须仍被占用，got: {:?}",
        resp
    );
}

/// keyless 行（首列 String 隐式键不可键控）INSERT 与 UPDATE 回滚后唯一/二级
/// 索引还原正确：插入回滚无残留可重插，更新回滚旧值占用、新值释放。
#[tokio::test]
async fn rollback_of_keyless_row_insert_and_update_cleans_unique_and_secondary() {
    let (db, _dir) = open_db().await;
    expect_ok(
        &to_response(
            db.execute_sql("CREATE TABLE k (s VARCHAR, name VARCHAR UNIQUE, v INT)")
                .await,
        ),
        "create keyless table with unique and secondary",
    );
    expect_ok(
        &to_response(db.execute_sql("CREATE INDEX ik ON k(v)").await),
        "create secondary index on keyless table",
    );

    let tx = db.begin().await.unwrap();
    expect_affected(
        to_response(
            db.execute_in_tx("INSERT INTO k VALUES ('a', 'n1', 11)", &tx)
                .await,
        ),
        "in-tx keyless insert",
    );
    db.rollback(tx).await.unwrap();

    let meta = db.table_manager.get_table("k").await.unwrap();
    assert!(
        meta.unique_indexes[0].index.scan_all().await.unwrap().is_empty(),
        "keyless insert rollback must clear unique index entries"
    );
    assert!(
        meta.secondary_indexes[0].index.scan_all().await.unwrap().is_empty(),
        "keyless insert rollback must clear secondary index entries"
    );
    expect_affected(
        to_response(db.execute_sql("INSERT INTO k VALUES ('a', 'n1', 11)").await),
        "reinsert keyless row with same unique value",
    );
    let meta = db.table_manager.get_table("k").await.unwrap();
    let seed_unique = meta.unique_indexes[0].index.scan_all().await.unwrap();
    assert_eq!(seed_unique.len(), 1, "keyless seed row must have one unique entry");
    let seed_rid = seed_unique[0].1;
    assert_eq!(
        meta.secondary_indexes[0].index.scan_all().await.unwrap(),
        vec![(secondary_key(&meta, 11), seed_rid)],
        "keyless seed row must have one secondary entry"
    );

    let tx = db.begin().await.unwrap();
    expect_affected(
        to_response(
            db.execute_in_tx("UPDATE k SET name = 'n2', v = 22", &tx)
                .await,
        ),
        "in-tx keyless update",
    );
    db.rollback(tx).await.unwrap();

    let meta = db.table_manager.get_table("k").await.unwrap();
    let unique_scan = meta.unique_indexes[0].index.scan_all().await.unwrap();
    assert_eq!(
        unique_scan,
        vec![(seed_unique[0].0.clone(), seed_rid)],
        "keyless update rollback must leave exactly the old unique entry, got {unique_scan:?}"
    );
    let secondary_scan = meta.secondary_indexes[0].index.scan_all().await.unwrap();
    assert_eq!(
        secondary_scan,
        vec![(secondary_key(&meta, 11), seed_rid)],
        "keyless update rollback must restore only the old secondary key 11"
    );
    assert!(
        meta.secondary_indexes[0]
            .index
            .search_all(&secondary_key(&meta, 22))
            .await
            .unwrap()
            .is_empty(),
        "keyless update rollback must remove the new secondary key 22"
    );
    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT s, name, v FROM k").await),
            "full scan after keyless update rollback",
        ),
        vec![vec![
            serde_json::json!("a"),
            serde_json::json!("n1"),
            serde_json::json!(11)
        ]],
        "回滚后 keyless 行必须恢复原值"
    );

    let resp = to_response(db.execute_sql("INSERT INTO k VALUES ('b', 'n1', 12)").await);
    assert!(
        matches!(resp, Response::Error { .. }),
        "回滚后原唯一值 n1 必须仍被占用，got: {:?}",
        resp
    );
    let resp = to_response(db.execute_sql("INSERT INTO k VALUES ('b', 'n2', 22)").await);
    assert!(
        !matches!(resp, Response::Error { .. }),
        "回滚后新唯一值 n2 与新二级值 22 必须已释放，got: {:?}",
        resp
    );
}

/// rekey UPDATE→DELETE 回滚后旧键三索引各一条、新键无残留且可复用。
#[tokio::test]
async fn rollback_of_rekey_update_then_delete_restores_old_key_entries() {
    let (db, _dir) = open_db().await;
    setup_pk_unique_secondary_table(&db, "t").await;
    expect_ok(
        &to_response(
            db.execute_sql("INSERT INTO t (id, code, tag) VALUES (1, 10, 100)")
                .await,
        ),
        "seed insert",
    );

    let tx = db.begin().await.unwrap();
    expect_affected(
        to_response(
            db.execute_in_tx(
                "UPDATE t SET id = 3, code = 30, tag = 300 WHERE id = 1",
                &tx,
            )
            .await,
        ),
        "in-tx rekey update",
    );
    expect_affected(
        to_response(db.execute_in_tx("DELETE FROM t WHERE id = 3", &tx).await),
        "in-tx delete of rekeyed row",
    );
    db.rollback(tx).await.unwrap();

    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t WHERE id = 1").await),
            "old key point lookup after rekey+delete rollback",
        ),
        vec![row3(1, 10, 100)],
        "回滚后旧主键 1 点查必须可达"
    );
    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t").await),
            "full scan after rekey+delete rollback",
        ),
        vec![row3(1, 10, 100)],
        "回滚后全表扫描必须恰一行旧版本"
    );
    assert_single_index_entries(&db, "t", 1, 10, 100, "rekey update then delete rollback").await;
    let meta = db.table_manager.get_table("t").await.unwrap();
    assert!(meta.index_manager.search_all(&int_key(3)).await.unwrap().is_empty());
    assert!(meta.unique_indexes[0]
        .index
        .search_all(&int_key(30))
        .await
        .unwrap()
        .is_empty());
    assert!(meta.secondary_indexes[0]
        .index
        .search_all(&secondary_key(&meta, 300))
        .await
        .unwrap()
        .is_empty());
    expect_affected(
        to_response(db.execute_sql("INSERT INTO t VALUES (3, 30, 300)").await),
        "reuse new keys after rekey+delete rollback",
    );
}

/// 同事务多行 rekey 交换键后回滚：两行旧键各恰一条、无歧义删除误删。
#[tokio::test]
async fn rollback_of_multi_row_rekey_swap_restores_both_rows() {
    let (db, _dir) = open_db().await;
    setup_pk_unique_secondary_table(&db, "t").await;
    expect_affected(
        to_response(
            db.execute_sql("INSERT INTO t (id, code, tag) VALUES (1, 10, 100)")
                .await,
        ),
        "seed row 1",
    );
    expect_affected(
        to_response(
            db.execute_sql("INSERT INTO t (id, code, tag) VALUES (2, 20, 200)")
                .await,
        ),
        "seed row 2",
    );
    let meta = db.table_manager.get_table("t").await.unwrap();
    let s1 = meta.index_manager.search(&int_key(1)).await.unwrap().unwrap();
    let s2 = meta.index_manager.search(&int_key(2)).await.unwrap().unwrap();

    let tx = db.begin().await.unwrap();
    expect_affected(
        to_response(db.execute_in_tx("UPDATE t SET id = 3 WHERE id = 1", &tx).await),
        "rekey row 1 to 3",
    );
    expect_affected(
        to_response(db.execute_in_tx("UPDATE t SET id = 1 WHERE id = 2", &tx).await),
        "rekey row 2 to 1",
    );
    db.rollback(tx).await.unwrap();

    let mut rows = expect_rows(
        to_response(db.execute_sql("SELECT * FROM t").await),
        "full scan after rekey swap rollback",
    );
    rows.sort_by_key(|row| row[0].as_i64().unwrap());
    assert_eq!(
        rows,
        vec![row3(1, 10, 100), row3(2, 20, 200)],
        "回滚后两行旧值必须完整还原"
    );
    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t WHERE id = 1").await),
            "point lookup id=1",
        ),
        vec![row3(1, 10, 100)],
        "回滚后 id=1 必须指向原第一行"
    );
    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t WHERE id = 2").await),
            "point lookup id=2",
        ),
        vec![row3(2, 20, 200)],
        "回滚后 id=2 必须指向原第二行"
    );
    assert!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t WHERE id = 3").await),
            "point lookup id=3",
        )
        .is_empty(),
        "回滚后 rekey 新键 3 必须无残留"
    );
    let meta = db.table_manager.get_table("t").await.unwrap();
    assert_eq!(
        meta.index_manager.scan_all().await.unwrap(),
        vec![(int_key(1), s1), (int_key(2), s2)],
        "PK 索引必须恰含两行存活条目"
    );
    assert_eq!(
        meta.unique_indexes[0].index.scan_all().await.unwrap(),
        vec![(int_key(10), s1), (int_key(20), s2)],
        "唯一索引必须恰含两行存活条目"
    );
    assert_eq!(
        meta.secondary_indexes[0].index.scan_all().await.unwrap(),
        vec![(secondary_key(&meta, 100), s1), (secondary_key(&meta, 200), s2)],
        "二级索引必须恰含两行存活条目"
    );
}

/// UPSERT ON CONFLICT DO UPDATE 两次回滚后三索引皆指向存活版本。
#[tokio::test]
async fn rollback_of_upsert_do_update_twice_restores_single_index_entries() {
    let (db, _dir) = open_db().await;
    setup_pk_unique_secondary_table(&db, "t").await;
    expect_ok(
        &to_response(
            db.execute_sql("INSERT INTO t (id, code, tag) VALUES (1, 10, 100)")
                .await,
        ),
        "seed insert",
    );

    let tx = db.begin().await.unwrap();
    expect_ok(
        &to_response(
            db.execute_in_tx(
                "INSERT INTO t (id, code, tag) VALUES (1, 20, 200) ON CONFLICT (id) DO UPDATE SET code = excluded.code, tag = excluded.tag",
                &tx,
            )
            .await,
        ),
        "first in-tx upsert do update",
    );
    expect_ok(
        &to_response(
            db.execute_in_tx(
                "INSERT INTO t (id, code, tag) VALUES (1, 30, 300) ON CONFLICT (id) DO UPDATE SET code = excluded.code, tag = excluded.tag",
                &tx,
            )
            .await,
        ),
        "second in-tx upsert do update",
    );
    db.rollback(tx).await.unwrap();

    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t WHERE id = 1").await),
            "point lookup after double upsert rollback",
        ),
        vec![row3(1, 10, 100)],
        "回滚后主键点查必须返回原版本"
    );
    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t").await),
            "full scan after double upsert rollback",
        ),
        vec![row3(1, 10, 100)],
        "回滚后全表扫描必须恰一行"
    );
    assert_single_index_entries(&db, "t", 1, 10, 100, "double upsert do update rollback").await;
    let resp = to_response(db.execute_sql("INSERT INTO t VALUES (2, 10, 400)").await);
    assert!(matches!(resp, Response::Error { .. }));
    expect_affected(
        to_response(db.execute_sql("INSERT INTO t VALUES (2, 20, 200)").await),
        "reuse released upsert values after rollback",
    );
}

/// 同事务多行 UPDATE→DELETE 回滚：共享二级值的合法多行条目按存活版本各一条。
#[tokio::test]
async fn rollback_of_update_delete_multi_row_single_tx_single_index_entries() {
    let (db, _dir) = open_db().await;
    setup_pk_unique_secondary_table(&db, "t").await;
    expect_affected(
        to_response(
            db.execute_sql("INSERT INTO t (id, code, tag) VALUES (1, 10, 100)")
                .await,
        ),
        "seed row 1",
    );
    expect_affected(
        to_response(
            db.execute_sql("INSERT INTO t (id, code, tag) VALUES (2, 20, 100)")
                .await,
        ),
        "seed row 2 sharing secondary value",
    );
    let meta = db.table_manager.get_table("t").await.unwrap();
    let s1 = meta.index_manager.search(&int_key(1)).await.unwrap().unwrap();
    let s2 = meta.index_manager.search(&int_key(2)).await.unwrap().unwrap();

    let tx = db.begin().await.unwrap();
    expect_affected(
        to_response(
            db.execute_in_tx("UPDATE t SET code = 11, tag = 200 WHERE id = 1", &tx)
                .await,
        ),
        "update row 1",
    );
    expect_affected(
        to_response(
            db.execute_in_tx("UPDATE t SET code = 22, tag = 200 WHERE id = 2", &tx)
                .await,
        ),
        "update row 2",
    );
    expect_affected(
        to_response(db.execute_in_tx("DELETE FROM t WHERE id = 1", &tx).await),
        "delete row 1",
    );
    expect_affected(
        to_response(db.execute_in_tx("DELETE FROM t WHERE id = 2", &tx).await),
        "delete row 2",
    );
    db.rollback(tx).await.unwrap();

    let mut rows = expect_rows(
        to_response(db.execute_sql("SELECT * FROM t").await),
        "full scan after multi-row update+delete rollback",
    );
    rows.sort_by_key(|row| row[0].as_i64().unwrap());
    assert_eq!(
        rows,
        vec![row3(1, 10, 100), row3(2, 20, 100)],
        "回滚后两行必须为更新前版本"
    );
    let meta = db.table_manager.get_table("t").await.unwrap();
    assert_eq!(
        meta.index_manager.scan_all().await.unwrap(),
        vec![(int_key(1), s1), (int_key(2), s2)],
        "PK 索引必须恰含两行存活条目"
    );
    assert_eq!(
        meta.unique_indexes[0].index.scan_all().await.unwrap(),
        vec![(int_key(10), s1), (int_key(20), s2)],
        "唯一索引必须恰含两行存活条目"
    );
    let mut shared = meta.secondary_indexes[0]
        .index
        .search_all(&secondary_key(&meta, 100))
        .await
        .unwrap();
    shared.sort_by_key(|rid| (rid.page_id, rid.slot_id));
    let mut expected = vec![s1, s2];
    expected.sort_by_key(|rid| (rid.page_id, rid.slot_id));
    assert_eq!(shared, expected, "同二级值两行存活条目必须各一条且不互相误删");
    assert_eq!(
        meta.secondary_indexes[0].index.scan_all().await.unwrap().len(),
        2,
        "二级索引必须恰含两条存活条目"
    );
    assert!(meta.secondary_indexes[0]
        .index
        .search_all(&secondary_key(&meta, 200))
        .await
        .unwrap()
        .is_empty());
}

/// 同事务跨两表 UPDATE→DELETE 回滚后各表三索引皆恰一条存活条目。
#[tokio::test]
async fn rollback_of_update_delete_across_tables_restores_single_index_entries() {
    let (db, _dir) = open_db().await;
    setup_pk_unique_secondary_table(&db, "t").await;
    setup_pk_unique_secondary_table(&db, "u").await;
    expect_ok(
        &to_response(
            db.execute_sql("INSERT INTO t (id, code, tag) VALUES (1, 10, 100)")
                .await,
        ),
        "seed t",
    );
    expect_ok(
        &to_response(
            db.execute_sql("INSERT INTO u (id, code, tag) VALUES (2, 20, 200)")
                .await,
        ),
        "seed u",
    );

    let tx = db.begin().await.unwrap();
    expect_affected(
        to_response(
            db.execute_in_tx("UPDATE t SET code = 11, tag = 101 WHERE id = 1", &tx)
                .await,
        ),
        "update t",
    );
    expect_affected(
        to_response(db.execute_in_tx("DELETE FROM t WHERE id = 1", &tx).await),
        "delete t",
    );
    expect_affected(
        to_response(
            db.execute_in_tx("UPDATE u SET code = 21, tag = 201 WHERE id = 2", &tx)
                .await,
        ),
        "update u",
    );
    expect_affected(
        to_response(db.execute_in_tx("DELETE FROM u WHERE id = 2", &tx).await),
        "delete u",
    );
    db.rollback(tx).await.unwrap();

    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t").await),
            "full scan t after cross-table rollback",
        ),
        vec![row3(1, 10, 100)],
        "表 t 回滚后必须恰一行"
    );
    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM u").await),
            "full scan u after cross-table rollback",
        ),
        vec![row3(2, 20, 200)],
        "表 u 回滚后必须恰一行"
    );
    assert_single_index_entries(&db, "t", 1, 10, 100, "cross-table rollback t").await;
    assert_single_index_entries(&db, "u", 2, 20, 200, "cross-table rollback u").await;
}

/// 失败 REPLACE 经语句级 abort 回滚后三索引各恰一条且旧唯一值仍占用。
#[tokio::test]
async fn failed_replace_statement_leaves_single_three_index_entries() {
    let (db, _dir) = open_db().await;
    expect_ok(
        &to_response(
            db.execute_sql("CREATE TABLE f (id INT PRIMARY KEY, code INT UNIQUE, note VARCHAR)")
                .await,
        ),
        "create table f",
    );
    expect_ok(
        &to_response(db.execute_sql("CREATE INDEX if_note ON f(note)").await),
        "create secondary index on note",
    );
    expect_ok(
        &to_response(
            db.execute_sql("INSERT INTO f (id, code, note) VALUES (1, 10, 'keep')")
                .await,
        ),
        "seed insert",
    );
    let meta = db.table_manager.get_table("f").await.unwrap();
    let seed_pk_scan = meta.index_manager.scan_all().await.unwrap();
    let seed_unique_scan = meta.unique_indexes[0].index.scan_all().await.unwrap();
    let seed_secondary_scan = meta.secondary_indexes[0].index.scan_all().await.unwrap();
    assert_eq!(seed_pk_scan.len(), 1);
    assert_eq!(seed_unique_scan.len(), 1);
    assert_eq!(seed_secondary_scan.len(), 1);

    let resp = to_response(
        db.execute_sql("REPLACE INTO f (id, code, note) VALUES (1, 10, 123)")
            .await,
    );
    assert!(
        matches!(resp, Response::Error { .. }),
        "REPLACE with an Int into the VARCHAR note column must be rejected, got: {:?}",
        resp
    );
    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM f WHERE id = 1").await),
            "point lookup after failed replace",
        ),
        vec![vec![
            serde_json::json!(1),
            serde_json::json!(10),
            serde_json::json!("keep")
        ]],
        "失败 REPLACE 回滚后原行必须经主键点查可达"
    );
    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM f").await),
            "full scan after failed replace",
        ),
        vec![vec![
            serde_json::json!(1),
            serde_json::json!(10),
            serde_json::json!("keep")
        ]],
        "失败 REPLACE 回滚后全表扫描必须恰一行"
    );
    let meta = db.table_manager.get_table("f").await.unwrap();
    assert_eq!(
        meta.index_manager.scan_all().await.unwrap(),
        seed_pk_scan,
        "PK 索引必须恢复原存活条目"
    );
    assert_eq!(
        meta.unique_indexes[0].index.scan_all().await.unwrap(),
        seed_unique_scan,
        "唯一索引必须恢复原存活条目"
    );
    assert_eq!(
        meta.secondary_indexes[0].index.scan_all().await.unwrap(),
        seed_secondary_scan,
        "二级索引必须恢复原存活条目"
    );
    let resp = to_response(db.execute_sql("INSERT INTO f VALUES (2, 10, 'other')").await);
    assert!(
        matches!(resp, Response::Error { .. }),
        "失败 REPLACE 回滚后原唯一值 10 必须仍被占用，got: {:?}",
        resp
    );
    expect_affected(
        to_response(db.execute_sql("INSERT INTO f VALUES (2, 20, 'other')").await),
        "insert new keys after failed replace rollback",
    );
}

/// REPLACE 回滚后旧行三索引恰一条、新键值无残留且可复用。
#[tokio::test]
async fn rollback_of_replace_restores_single_three_index_entries() {
    let (db, _dir) = open_db().await;
    setup_pk_unique_secondary_table(&db, "t").await;
    expect_ok(
        &to_response(
            db.execute_sql("INSERT INTO t (id, code, tag) VALUES (1, 10, 100)")
                .await,
        ),
        "seed insert",
    );

    let tx = db.begin().await.unwrap();
    expect_ok(
        &to_response(
            db.execute_in_tx("REPLACE INTO t (id, code, tag) VALUES (1, 20, 200)", &tx)
                .await,
        ),
        "in-tx replace",
    );
    db.rollback(tx).await.unwrap();

    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t WHERE id = 1").await),
            "point lookup after replace rollback",
        ),
        vec![row3(1, 10, 100)],
        "REPLACE 回滚后原行必须经主键点查可达"
    );
    assert_eq!(
        expect_rows(
            to_response(db.execute_sql("SELECT * FROM t").await),
            "full scan after replace rollback",
        ),
        vec![row3(1, 10, 100)],
        "REPLACE 回滚后全表扫描必须恰一行"
    );
    assert_single_index_entries(&db, "t", 1, 10, 100, "replace rollback").await;
    let meta = db.table_manager.get_table("t").await.unwrap();
    assert!(meta.unique_indexes[0]
        .index
        .search_all(&int_key(20))
        .await
        .unwrap()
        .is_empty());
    assert!(meta.secondary_indexes[0]
        .index
        .search_all(&secondary_key(&meta, 200))
        .await
        .unwrap()
        .is_empty());
    expect_affected(
        to_response(db.execute_sql("INSERT INTO t VALUES (2, 20, 200)").await),
        "reuse replaced values after rollback",
    );
}
