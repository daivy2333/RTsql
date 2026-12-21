//! MS68 Serializable isolation —— 单文件可串行化合同（change
//! `2026-12-14-ms68-serializable-isolation` Iteration 000）。
//!
//! 判定一律读 lib 真实入口的返回值：`Database::open_with_isolation` 打开、
//! `execute_sql` / `execute_in_tx` 的 `SqlOutcome` / `SqlError`（含
//! SQLSTATE）、行集与 `DatabaseLocked` 文案。默认级别（RepeatableRead）的
//! 行为不变由同一文件的反向用例锁定。

use std::path::PathBuf;

use tempfile::TempDir;

use rtsql::database::Database;
use rtsql::result::{SqlError, SqlOutcome};
use rtsql::transaction::{IsolationLevel, Transaction};
use rtsql::Value;

fn db_path(dir: &TempDir) -> PathBuf {
    dir.path().join("serializable.db")
}

async fn open_serializable(dir: &TempDir) -> Database {
    Database::open_with_isolation(&db_path(dir), IsolationLevel::Serializable)
        .await
        .unwrap()
}

async fn exec_ok(db: &Database, sql: &str) {
    db.execute_sql(sql)
        .await
        .unwrap_or_else(|e| panic!("statement failed: {sql:?} -> {e}"));
}

async fn query_rows(db: &Database, sql: &str) -> Vec<Vec<Value>> {
    match db.execute_sql(sql).await {
        Ok(SqlOutcome::Rows { rows, .. }) => rows,
        other => panic!("{sql:?}: expected Rows, got {other:?}"),
    }
}

async fn scalar_int(db: &Database, sql: &str) -> i64 {
    let rows = query_rows(db, sql).await;
    match &rows[..] {
        [row] => match row[..] {
            [Value::Int(n)] => n,
            ref other => panic!("{sql:?}: expected one INT column, got {other:?}"),
        },
        other => panic!("{sql:?}: expected exactly one row, got {other:?}"),
    }
}

async fn scalar_int_in_tx(db: &Database, tx: &Transaction, sql: &str) -> i64 {
    match db.execute_in_tx(sql, tx).await {
        Ok(SqlOutcome::Rows { rows, .. }) => match &rows[..] {
            [row] => match row[..] {
                [Value::Int(n)] => n,
                ref other => panic!("{sql:?}: expected one INT column, got {other:?}"),
            },
            other => panic!("{sql:?}: expected exactly one row, got {other:?}"),
        },
        other => panic!("{sql:?}: expected Rows, got {other:?}"),
    }
}

fn assert_sqlstate(err: &SqlError, expected: &str, what: &str) {
    assert_eq!(
        err.sqlstate.as_deref(),
        Some(expected),
        "{what}: expected SQLSTATE {expected}, got {err:?}"
    );
}

async fn create_counter_table(db: &Database) {
    exec_ok(db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    exec_ok(db, "INSERT INTO t VALUES (1, 0)").await;
}

// ---------------------------------------------------------------------------
// T1：Serializable 级别、begin 快照与事务账面
// ---------------------------------------------------------------------------

/// R1/S1/S13：Serializable 库可打开、级别被记录，auto-commit 与显式事务
/// 都能读写提交；begin 之前提交的数据可见。
#[tokio::test]
async fn serializable_level_opens_and_commits() {
    let dir = TempDir::new().unwrap();
    let db = open_serializable(&dir).await;
    assert_eq!(db.isolation, IsolationLevel::Serializable);

    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    exec_ok(&db, "INSERT INTO t VALUES (1, 10)").await;
    assert_eq!(scalar_int(&db, "SELECT n FROM t WHERE id = 1").await, 10);

    let tx = db.begin().await.unwrap();
    exec_ok_in_tx(&db, &tx, "INSERT INTO t VALUES (2, 20)").await;
    db.commit(tx).await.expect("explicit commit must succeed");

    assert_eq!(
        query_rows(&db, "SELECT id, n FROM t ORDER BY id").await,
        vec![
            vec![Value::Int(1), Value::Int(10)],
            vec![Value::Int(2), Value::Int(20)],
        ]
    );
}

async fn exec_ok_in_tx(db: &Database, tx: &Transaction, sql: &str) {
    db.execute_in_tx(sql, tx)
        .await
        .unwrap_or_else(|e| panic!("in-tx statement failed: {sql:?} -> {e}"));
}

/// R2/S4：Serializable 显式事务的两次读之间其他事务提交，第二次读仍得到
/// begin 快照的值（无不可重复读）。
#[tokio::test]
async fn serializable_tx_reads_its_begin_snapshot() {
    let dir = TempDir::new().unwrap();
    let db = open_serializable(&dir).await;
    create_counter_table(&db).await;

    let tx = db.begin().await.unwrap();
    assert_eq!(
        scalar_int_in_tx(&db, &tx, "SELECT n FROM t WHERE id = 1").await,
        0,
        "begin snapshot sees the committed value at begin"
    );

    exec_ok(&db, "UPDATE t SET n = 5 WHERE id = 1").await;

    assert_eq!(
        scalar_int_in_tx(&db, &tx, "SELECT n FROM t WHERE id = 1").await,
        0,
        "later statement must still read the begin snapshot"
    );
    db.commit(tx).await.expect("read-only commit must succeed");
}

/// R2/S1：事务读得到自己的未提交写；回滚后不可见。
#[tokio::test]
async fn serializable_tx_reads_its_own_writes() {
    let dir = TempDir::new().unwrap();
    let db = open_serializable(&dir).await;
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;

    let tx = db.begin().await.unwrap();
    exec_ok_in_tx(&db, &tx, "INSERT INTO t VALUES (1, 10)").await;
    assert_eq!(
        scalar_int_in_tx(&db, &tx, "SELECT COUNT(*) FROM t").await,
        1,
        "own uncommitted write is visible inside the transaction"
    );
    db.rollback(tx).await.expect("rollback must succeed");
    assert_eq!(
        scalar_int(&db, "SELECT COUNT(*) FROM t").await,
        0,
        "rolled-back write is invisible afterwards"
    );

    let tx = db.begin().await.unwrap();
    exec_ok_in_tx(&db, &tx, "INSERT INTO t VALUES (2, 20)").await;
    db.commit(tx).await.expect("commit must succeed");
    assert_eq!(scalar_int(&db, "SELECT COUNT(*) FROM t").await, 1);
}

/// R1/S13：begin 之前已提交的数据对新事务可见（快照包含既有提交）。
#[tokio::test]
async fn serializable_commits_before_begin_are_visible() {
    let dir = TempDir::new().unwrap();
    let db = open_serializable(&dir).await;
    create_counter_table(&db).await;

    let tx = db.begin().await.unwrap();
    assert_eq!(
        scalar_int_in_tx(&db, &tx, "SELECT n FROM t WHERE id = 1").await,
        0
    );
    db.commit(tx).await.unwrap();

    exec_ok(&db, "UPDATE t SET n = 7 WHERE id = 1").await;

    let tx = db.begin().await.unwrap();
    assert_eq!(
        scalar_int_in_tx(&db, &tx, "SELECT n FROM t WHERE id = 1").await,
        7,
        "a transaction begun after the commit must see it"
    );
    db.commit(tx).await.unwrap();
}

/// R9/S9：默认 RepeatableRead 的跨语句可见性逐字节不变（不是新增的 40001
/// 合同的一部分，但锁定默认级别未被改动）。
#[tokio::test]
async fn repeatable_read_keeps_latest_commit_visibility() {
    let dir = TempDir::new().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    assert_eq!(db.isolation, IsolationLevel::RepeatableRead);
    create_counter_table(&db).await;

    let tx = db.begin().await.unwrap();
    assert_eq!(scalar_int_in_tx(&db, &tx, "SELECT n FROM t WHERE id = 1").await, 0);
    exec_ok(&db, "UPDATE t SET n = 5 WHERE id = 1").await;
    assert_eq!(
        scalar_int_in_tx(&db, &tx, "SELECT n FROM t WHERE id = 1").await,
        5,
        "RepeatableRead keeps the historical no-snapshot scan behavior"
    );
    db.rollback(tx).await.unwrap();
}

/// R2/S10：空事务正常收尾、不泄漏活跃账面；之后仍可正常开启事务。
#[tokio::test]
async fn serializable_empty_transactions_clean_up() {
    let dir = TempDir::new().unwrap();
    let db = open_serializable(&dir).await;
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;

    let tx = db.begin().await.unwrap();
    db.commit(tx).await.expect("empty commit must succeed");
    assert!(
        db.transaction_manager.active_transactions().await.is_empty(),
        "committed transaction must leave the active set"
    );

    let tx = db.begin().await.unwrap();
    db.rollback(tx).await.expect("empty rollback must succeed");
    assert!(
        db.transaction_manager.active_transactions().await.is_empty(),
        "rolled-back transaction must leave the active set"
    );

    let tx = db.begin().await.unwrap();
    exec_ok_in_tx(&db, &tx, "INSERT INTO t VALUES (1, 1)").await;
    db.commit(tx).await.unwrap();
    assert_eq!(scalar_int(&db, "SELECT COUNT(*) FROM t").await, 1);
}

// ---------------------------------------------------------------------------
// T2：首写冲突校验、40001 中止与毒化合同
// ---------------------------------------------------------------------------

const SERIALIZATION_FAILURE: &str = "40001";

async fn expect_serialization_failure(
    result: std::result::Result<SqlOutcome, SqlError>,
    what: &str,
) -> SqlError {
    let err = match result {
        Ok(outcome) => panic!("{what}: expected SQLSTATE 40001, got Ok({outcome:?})"),
        Err(e) => e,
    };
    assert_sqlstate(&err, SERIALIZATION_FAILURE, what);
    assert!(
        err.message.starts_with("serialization failure: "),
        "{what}: message must carry the fixed prefix, got {:?}",
        err.message
    );
    err
}

fn expect_cursor_serialization_failure(
    result: std::result::Result<rtsql::RowCursor, SqlError>,
    what: &str,
) -> SqlError {
    let err = match result {
        Ok(_) => panic!("{what}: expected SQLSTATE 40001, got Ok(cursor)"),
        Err(e) => e,
    };
    assert_sqlstate(&err, SERIALIZATION_FAILURE, what);
    assert!(
        err.message.starts_with("serialization failure: "),
        "{what}: message must carry the fixed prefix, got {:?}",
        err.message
    );
    err
}

/// R3/S2：丢失更新——tx1 提交后，tx2 的首写以 40001 中止；tx1 的效果保留
/// （终值 2），tx2 回滚后整笔重试得到串行等价终值 3。
#[tokio::test]
async fn serializable_lost_update_aborts_later_writer() {
    let dir = TempDir::new().unwrap();
    let db = open_serializable(&dir).await;
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    exec_ok(&db, "INSERT INTO t VALUES (1, 1)").await;

    let tx1 = db.begin().await.unwrap();
    let tx2 = db.begin().await.unwrap();
    assert_eq!(
        scalar_int_in_tx(&db, &tx1, "SELECT n FROM t WHERE id = 1").await,
        1
    );
    assert_eq!(
        scalar_int_in_tx(&db, &tx2, "SELECT n FROM t WHERE id = 1").await,
        1
    );

    exec_ok_in_tx(&db, &tx1, "UPDATE t SET n = 2 WHERE id = 1").await;
    db.commit(tx1).await.expect("first writer must commit");

    let err = expect_serialization_failure(
        db.execute_in_tx("UPDATE t SET n = 2 WHERE id = 1", &tx2)
            .await,
        "second writer first write",
    )
    .await;
    assert!(
        err.message.contains(&format!("transaction {}", tx2.id())),
        "conflict error must name the transaction, got {:?}",
        err.message
    );
    assert_eq!(
        scalar_int(&db, "SELECT n FROM t WHERE id = 1").await,
        2,
        "first writer's committed effect is preserved"
    );
    db.rollback(tx2)
        .await
        .expect("rollback after a serialization conflict must succeed");

    // Whole-transaction retry: begin after the commit sees 2 and writes 3.
    let retry = db.begin().await.unwrap();
    assert_eq!(
        scalar_int_in_tx(&db, &retry, "SELECT n FROM t WHERE id = 1").await,
        2
    );
    exec_ok_in_tx(&db, &retry, "UPDATE t SET n = 3 WHERE id = 1").await;
    db.commit(retry).await.expect("retry must commit");
    assert_eq!(scalar_int(&db, "SELECT n FROM t WHERE id = 1").await, 3);
}

/// R3/S3：写偏斜——两事务各读对方后写自己，tx1 先提交；tx2 首写 40001，
/// 不变量 `n1 + n2 <= 1` 保持（终态 `[1, 0]`）。
#[tokio::test]
async fn serializable_write_skew_aborts_later_writer() {
    let dir = TempDir::new().unwrap();
    let db = open_serializable(&dir).await;
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    exec_ok(&db, "INSERT INTO t VALUES (1, 0)").await;
    exec_ok(&db, "INSERT INTO t VALUES (2, 0)").await;

    let tx1 = db.begin().await.unwrap();
    let tx2 = db.begin().await.unwrap();
    assert_eq!(
        scalar_int_in_tx(&db, &tx1, "SELECT n FROM t WHERE id = 2").await,
        0
    );
    assert_eq!(
        scalar_int_in_tx(&db, &tx2, "SELECT n FROM t WHERE id = 1").await,
        0
    );

    exec_ok_in_tx(&db, &tx1, "UPDATE t SET n = 1 WHERE id = 1").await;
    db.commit(tx1).await.expect("first writer must commit");

    expect_serialization_failure(
        db.execute_in_tx("UPDATE t SET n = 1 WHERE id = 2", &tx2)
            .await,
        "write-skew second writer",
    ).await;
    db.rollback(tx2).await.expect("rollback must succeed");

    assert_eq!(
        query_rows(&db, "SELECT id, n FROM t ORDER BY id").await,
        vec![
            vec![Value::Int(1), Value::Int(1)],
            vec![Value::Int(2), Value::Int(0)],
        ],
        "the invariant n1 + n2 <= 1 survives the aborted second writer"
    );

    // Retry reads the committed state and abandons its own write.
    let retry = db.begin().await.unwrap();
    assert_eq!(
        scalar_int_in_tx(&db, &retry, "SELECT n FROM t WHERE id = 1").await,
        1
    );
    db.rollback(retry).await.unwrap();
}

/// R3/S1：串行写者（第二笔在第一次提交后 begin）都成功、无 40001。
#[tokio::test]
async fn serializable_sequential_writers_both_commit() {
    let dir = TempDir::new().unwrap();
    let db = open_serializable(&dir).await;
    create_counter_table(&db).await;

    let tx1 = db.begin().await.unwrap();
    exec_ok_in_tx(&db, &tx1, "UPDATE t SET n = n + 1 WHERE id = 1").await;
    db.commit(tx1).await.expect("tx1 must commit");

    let tx2 = db.begin().await.unwrap();
    exec_ok_in_tx(&db, &tx2, "UPDATE t SET n = n + 1 WHERE id = 1").await;
    db.commit(tx2).await.expect("tx2 must commit");

    assert_eq!(scalar_int(&db, "SELECT n FROM t WHERE id = 1").await, 2);
}

/// R5/S4：只读 Serializable 事务不因并发提交中止，读到 begin 快照。
#[tokio::test]
async fn serializable_read_only_tx_survives_concurrent_commit() {
    let dir = TempDir::new().unwrap();
    let db = open_serializable(&dir).await;
    create_counter_table(&db).await;

    let tx = db.begin().await.unwrap();
    assert_eq!(
        scalar_int_in_tx(&db, &tx, "SELECT n FROM t WHERE id = 1").await,
        0
    );
    exec_ok(&db, "UPDATE t SET n = 5 WHERE id = 1").await;
    assert_eq!(
        scalar_int_in_tx(&db, &tx, "SELECT n FROM t WHERE id = 1").await,
        0,
        "read-only transaction keeps reading its begin snapshot"
    );
    db.commit(tx)
        .await
        .expect("read-only commit must not report a serialization failure");
    assert_eq!(scalar_int(&db, "SELECT n FROM t WHERE id = 1").await, 5);
}

/// R4/S8：毒化合同——首写 40001 后，SELECT / INSERT 都 40001，COMMIT 走
/// 回滚并返回 `SerializationFailure`（SQLSTATE 40001），整笔零副作用；
/// 重试成功。ROLLBACK 另一循环成功并清理毒化标记。
#[tokio::test]
async fn serializable_conflicted_tx_poisons_until_rollback() {
    use rtsql::storage::StorageError;

    let dir = TempDir::new().unwrap();
    let db = open_serializable(&dir).await;
    create_counter_table(&db).await;

    let tx1 = db.begin().await.unwrap();
    let tx2 = db.begin().await.unwrap();
    let tx2_id = tx2.id();
    exec_ok_in_tx(&db, &tx1, "UPDATE t SET n = 1 WHERE id = 1").await;
    db.commit(tx1).await.expect("tx1 must commit");

    expect_serialization_failure(
        db.execute_in_tx("UPDATE t SET n = 2 WHERE id = 1", &tx2)
            .await,
        "poisoning first write",
    ).await;
    assert!(
        db.transaction_manager.is_poisoned(tx2_id).await,
        "the conflicted transaction must be poisoned"
    );

    let select_err = expect_serialization_failure(
        db.execute_in_tx("SELECT n FROM t WHERE id = 1", &tx2).await,
        "poisoned SELECT",
    )
    .await;
    assert!(
        select_err
            .message
            .contains("was aborted by a serialization conflict"),
        "poisoned statement must name the abort, got {:?}",
        select_err.message
    );
    expect_serialization_failure(
        db.execute_in_tx("INSERT INTO t VALUES (2, 0)", &tx2).await,
        "poisoned INSERT",
    )
    .await;

    let commit_err = db
        .commit(tx2)
        .await
        .expect_err("COMMIT of a poisoned transaction must fail");
    assert!(
        matches!(commit_err, StorageError::SerializationFailure(_)),
        "commit must report SerializationFailure, got {commit_err:?}"
    );
    assert_eq!(
        commit_err.sqlstate(),
        Some("40001"),
        "commit failure carries SQLSTATE 40001"
    );
    assert!(
        commit_err.to_string().starts_with("serialization failure: "),
        "commit failure keeps the fixed prefix, got {commit_err}"
    );
    assert!(
        !db.transaction_manager.is_poisoned(tx2_id).await,
        "the rollback inside COMMIT clears the poison marker"
    );
    assert!(
        db.transaction_manager.active_transactions().await.is_empty(),
        "COMMIT of a poisoned transaction leaves no active transaction"
    );
    assert_eq!(
        query_rows(&db, "SELECT id, n FROM t ORDER BY id").await,
        vec![vec![Value::Int(1), Value::Int(1)]],
        "the aborted transaction left no side effects"
    );

    // Whole-transaction retry succeeds on the committed state.
    let retry = db.begin().await.unwrap();
    exec_ok_in_tx(&db, &retry, "UPDATE t SET n = n + 1 WHERE id = 1").await;
    db.commit(retry).await.expect("retry must commit");
    assert_eq!(scalar_int(&db, "SELECT n FROM t WHERE id = 1").await, 2);

    // ROLLBACK after a conflict succeeds and clears the poison marker.
    let tx3 = db.begin().await.unwrap();
    let tx3_id = tx3.id();
    exec_ok(&db, "UPDATE t SET n = 5 WHERE id = 1").await;
    expect_serialization_failure(
        db.execute_in_tx("UPDATE t SET n = 6 WHERE id = 1", &tx3)
            .await,
        "second poisoning first write",
    ).await;
    db.rollback(tx3)
        .await
        .expect("ROLLBACK of a poisoned transaction must succeed");
    assert!(!db.transaction_manager.is_poisoned(tx3_id).await);
    assert_eq!(scalar_int(&db, "SELECT n FROM t WHERE id = 1").await, 5);
}

/// R4/S8：毒化事务的游标打开入口闭合——`open_rows_in_tx` 与
/// `open_rows_in_tx_with_params` 均返回 40001，不返回游标或行；ROLLBACK
/// 清理毒化后整笔重试成功，非毒化 Serializable 事务游标仍读 begin 快照。
#[tokio::test]
async fn serializable_conflicted_tx_poisoned_open_rows_returns_40001() {
    let dir = TempDir::new().unwrap();
    let db = open_serializable(&dir).await;
    create_counter_table(&db).await;

    let tx1 = db.begin().await.unwrap();
    let tx2 = db.begin().await.unwrap();
    let tx2_id = tx2.id();
    exec_ok_in_tx(&db, &tx1, "UPDATE t SET n = 1 WHERE id = 1").await;
    db.commit(tx1).await.expect("tx1 must commit");

    expect_serialization_failure(
        db.execute_in_tx("UPDATE t SET n = 2 WHERE id = 1", &tx2)
            .await,
        "poisoning first write",
    )
    .await;
    assert!(db.transaction_manager.is_poisoned(tx2_id).await);

    let err = expect_cursor_serialization_failure(
        db.open_rows_in_tx("SELECT n FROM t WHERE id = 1", &tx2)
            .await,
        "poisoned open_rows_in_tx",
    );
    assert!(
        err.message.contains(&format!("transaction {tx2_id}")),
        "cursor error must name the poisoned transaction, got {:?}",
        err.message
    );

    let err = expect_cursor_serialization_failure(
        db.open_rows_in_tx_with_params(
            "SELECT n FROM t WHERE id = ?",
            &[Value::Int(1)],
            &tx2,
        )
        .await,
        "poisoned open_rows_in_tx_with_params",
    );
    assert!(
        err.message.contains(&format!("transaction {tx2_id}")),
        "parameterized cursor error must name the poisoned transaction, got {:?}",
        err.message
    );
    assert_eq!(
        scalar_int(&db, "SELECT n FROM t WHERE id = 1").await,
        1,
        "poisoned cursor attempts leave no side effects"
    );

    db.rollback(tx2)
        .await
        .expect("ROLLBACK of a poisoned transaction must succeed");
    assert!(
        !db.transaction_manager.is_poisoned(tx2_id).await,
        "ROLLBACK clears the poison marker"
    );

    // Whole-transaction retry after ROLLBACK succeeds.
    let retry = db.begin().await.unwrap();
    exec_ok_in_tx(&db, &retry, "UPDATE t SET n = 2 WHERE id = 1").await;
    db.commit(retry).await.expect("retry must commit");
    assert_eq!(scalar_int(&db, "SELECT n FROM t WHERE id = 1").await, 2);

    // A non-poisoned Serializable transaction still reads its begin snapshot
    // through the cursor entry after a concurrent auto-commit write.
    let tx3 = db.begin().await.unwrap();
    let mut cursor = db
        .open_rows_in_tx("SELECT n FROM t WHERE id = 1", &tx3)
        .await
        .expect("non-poisoned transaction must open a cursor");
    assert_eq!(
        cursor.next_batch(10).await.unwrap(),
        vec![vec![Value::Int(2)]]
    );
    drop(cursor);

    exec_ok(&db, "UPDATE t SET n = 5 WHERE id = 1").await;
    let mut cursor = db
        .open_rows_in_tx("SELECT n FROM t WHERE id = 1", &tx3)
        .await
        .expect("non-poisoned transaction must still open a cursor after a concurrent commit");
    assert_eq!(
        cursor.next_batch(10).await.unwrap(),
        vec![vec![Value::Int(2)]],
        "cursor reads the transaction's begin snapshot"
    );
    drop(cursor);
    db.commit(tx3)
        .await
        .expect("read-only commit must succeed");
    assert_eq!(scalar_int(&db, "SELECT n FROM t WHERE id = 1").await, 5);
}

/// R7/S6：闸门排队超时仍是 `DatabaseLocked`（无 SQLSTATE）；tx1 提交后原
/// 事务重试得到 40001（快照已过期），回滚后新事务成功。
#[tokio::test]
async fn serializable_gate_timeout_stays_database_locked_then_conflict() {
    use std::time::Duration;

    let dir = TempDir::new().unwrap();
    let db = Database::open_with_lock_wait(
        &db_path(&dir),
        IsolationLevel::Serializable,
        None,
        Some(Duration::ZERO),
    )
    .await
    .unwrap();
    create_counter_table(&db).await;

    let tx1 = db.begin().await.unwrap();
    let tx2 = db.begin().await.unwrap();
    exec_ok_in_tx(&db, &tx1, "UPDATE t SET n = 1 WHERE id = 1").await;

    let err = db
        .execute_in_tx("UPDATE t SET n = 2 WHERE id = 1", &tx2)
        .await
        .expect_err("the second writer must time out on the gate with a zero budget");
    assert!(
        err.message.contains("database is locked"),
        "gate timeout keeps the DatabaseLocked family text, got {:?}",
        err.message
    );
    assert_eq!(
        err.sqlstate, None,
        "gate timeout carries no SQLSTATE (R7)"
    );
    assert!(
        !db.transaction_manager.is_poisoned(tx2.id()).await,
        "a gate timeout is not a data conflict"
    );

    db.commit(tx1).await.expect("tx1 must commit");

    expect_serialization_failure(
        db.execute_in_tx("UPDATE t SET n = 2 WHERE id = 1", &tx2)
            .await,
        "retried statement after the gate was released",
    ).await;
    db.rollback(tx2).await.expect("rollback must succeed");

    let tx3 = db.begin().await.unwrap();
    exec_ok_in_tx(&db, &tx3, "UPDATE t SET n = n + 1 WHERE id = 1").await;
    db.commit(tx3).await.expect("fresh transaction must commit");
    assert_eq!(scalar_int(&db, "SELECT n FROM t WHERE id = 1").await, 2);
}

/// R9/S9：RepeatableRead 下同一丢失更新脚本两笔都提交、无 40001。
#[tokio::test]
async fn repeatable_read_never_reports_serialization_failure() {
    let dir = TempDir::new().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    exec_ok(&db, "INSERT INTO t VALUES (1, 1)").await;

    let tx1 = db.begin().await.unwrap();
    let tx2 = db.begin().await.unwrap();
    assert_eq!(
        scalar_int_in_tx(&db, &tx1, "SELECT n FROM t WHERE id = 1").await,
        1
    );
    assert_eq!(
        scalar_int_in_tx(&db, &tx2, "SELECT n FROM t WHERE id = 1").await,
        1
    );

    exec_ok_in_tx(&db, &tx1, "UPDATE t SET n = 2 WHERE id = 1").await;
    db.commit(tx1).await.unwrap();

    let update = db
        .execute_in_tx("UPDATE t SET n = 2 WHERE id = 1", &tx2)
        .await;
    assert!(
        update.is_ok(),
        "RepeatableRead keeps the historical permissive path, got {update:?}"
    );
    db.commit(tx2)
        .await
        .expect("RepeatableRead commit must not report a serialization failure");
    assert_eq!(scalar_int(&db, "SELECT n FROM t WHERE id = 1").await, 2);
}

/// S11：Serializable 事务内的普通语句失败（重复键）保持既有错误面（无
/// 40001），事务保持活跃并可继续提交。
#[tokio::test]
async fn serializable_duplicate_key_keeps_transaction_alive() {
    let dir = TempDir::new().unwrap();
    let db = open_serializable(&dir).await;
    create_counter_table(&db).await;

    let tx = db.begin().await.unwrap();
    let err = db
        .execute_in_tx("INSERT INTO t VALUES (1, 5)", &tx)
        .await
        .expect_err("duplicate primary key must be refused");
    assert!(
        err.message.contains("Duplicate key"),
        "duplicate key keeps its existing message, got {:?}",
        err.message
    );
    assert_eq!(err.sqlstate, None, "a constraint failure is not a 40001");
    assert_eq!(
        scalar_int_in_tx(&db, &tx, "SELECT n FROM t WHERE id = 1").await,
        0
    );

    exec_ok_in_tx(&db, &tx, "UPDATE t SET n = 2 WHERE id = 1").await;
    db.commit(tx)
        .await
        .expect("the transaction stays usable after a failed statement");
    assert_eq!(
        query_rows(&db, "SELECT id, n FROM t ORDER BY id").await,
        vec![vec![Value::Int(1), Value::Int(2)]]
    );
}

// ---------------------------------------------------------------------------
// T3：auto-commit 形态的串行化
// ---------------------------------------------------------------------------

/// R6/S5：Serializable 下并发 auto-commit 自增串行等价——10 轮重置后
/// `tokio::join!` 两条自增，每轮两条都成功、终值 2、`SELECT` 恰一行。
#[tokio::test]
async fn serializable_auto_commit_increments_are_serial() {
    let dir = TempDir::new().unwrap();
    let db = open_serializable(&dir).await;
    create_counter_table(&db).await;

    for round in 0..10 {
        exec_ok(&db, "UPDATE t SET n = 0 WHERE id = 1").await;
        let (first, second) = tokio::join!(
            db.execute_sql("UPDATE t SET n = n + 1 WHERE id = 1"),
            db.execute_sql("UPDATE t SET n = n + 1 WHERE id = 1"),
        );
        assert!(
            first.is_ok(),
            "round {round}: first auto-commit increment failed: {first:?}"
        );
        assert!(
            second.is_ok(),
            "round {round}: second auto-commit increment failed: {second:?}"
        );
        assert_eq!(
            query_rows(&db, "SELECT id, n FROM t").await,
            vec![vec![Value::Int(1), Value::Int(2)]],
            "round {round}: both increments must land in serial order, one row"
        );
    }
}

/// R7/S6：预算 0 下 Serializable auto-commit 写语句与显式事务的独占闸门
/// 竞争时仍是 `DatabaseLocked`（无 SQLSTATE）；tx1 提交后同一语句成功。
#[tokio::test]
async fn serializable_auto_commit_write_times_out_to_database_locked() {
    use std::time::Duration;

    let dir = TempDir::new().unwrap();
    let db = Database::open_with_lock_wait(
        &db_path(&dir),
        IsolationLevel::Serializable,
        None,
        Some(Duration::ZERO),
    )
    .await
    .unwrap();
    create_counter_table(&db).await;

    let tx1 = db.begin().await.unwrap();
    exec_ok_in_tx(&db, &tx1, "UPDATE t SET n = 1 WHERE id = 1").await;

    let err = db
        .execute_sql("UPDATE t SET n = 2 WHERE id = 1")
        .await
        .expect_err("auto-commit write must time out behind the exclusive gate");
    assert!(
        err.message.contains("database is locked"),
        "auto-commit gate timeout keeps the DatabaseLocked text, got {:?}",
        err.message
    );
    assert_eq!(err.sqlstate, None);

    db.commit(tx1).await.expect("tx1 must commit");
    exec_ok(&db, "UPDATE t SET n = 2 WHERE id = 1").await;
    assert_eq!(scalar_int(&db, "SELECT n FROM t WHERE id = 1").await, 2);
}
