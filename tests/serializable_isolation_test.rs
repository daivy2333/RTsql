//! MS68 Serializable isolation —— 单文件可串行化合同（change
//! `2026-12-14-ms68-serializable-isolation` Iteration 000）。
//!
//! 判定一律读 lib 真实入口的返回值：`Database::open_with_isolation` 打开、
//! `execute_sql` / `execute_in_tx` 的 `SqlOutcome` / `SqlError`（含
//! SQLSTATE）、行集与 `DatabaseLocked` 文案。Serializable 合同保持 MS68
//! 行为；默认级别（RepeatableRead）的独立合同自 MS69 起由同一文件与
//! `default_isolation_test.rs` 的用例锁定。

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use tempfile::TempDir;

use rtsql::database::Database;
use rtsql::executor::ddl_commit_window::{arm_ddl_commit_window, CommitWindowGate};
use rtsql::parser::parse_sql;
use rtsql::pipeline::{execute_stage_in_tx_routed, plan_stage_routed, AttachRoute, RoutedTables};
use rtsql::result::{SqlError, SqlOutcome};
use rtsql::storage::StorageError;
use rtsql::transaction::{IsolationLevel, Transaction};
use rtsql::wal::{GroupVerdict, WalReader, WalRecord};
use rtsql::{PhysicalPlan, Value};

fn db_path(dir: &TempDir) -> PathBuf {
    dir.path().join("serializable.db")
}

fn wal_records(db_path: &Path) -> Vec<WalRecord> {
    let mut reader = WalReader::open(&db_path.with_extension("wal")).unwrap();
    reader.read_all().unwrap()
}

async fn open_serializable(dir: &TempDir) -> Database {
    open_serializable_at(&db_path(dir)).await
}

async fn open_serializable_at(path: &Path) -> Database {
    Database::open_with_isolation(path, IsolationLevel::Serializable)
        .await
        .unwrap()
}

async fn routed_plan(
    main: &Database,
    route: &AttachRoute,
    sql: &str,
) -> (PhysicalPlan, RoutedTables) {
    let stmts = parse_sql(sql).expect("parse routed sql");
    let stmt = stmts.first().expect("one statement");
    let mut routed = RoutedTables::new();
    let plan = plan_stage_routed(main, sql, stmt, Some(route), &mut routed)
        .await
        .unwrap_or_else(|e| panic!("plan {sql}: {e}"));
    (plan, routed)
}

async fn execute_routed_in_tx(
    main: &Database,
    route: &AttachRoute,
    tx_id: u64,
    sql: &str,
) -> std::result::Result<SqlOutcome, SqlError> {
    let (plan, routed) = routed_plan(main, route, sql).await;
    execute_stage_in_tx_routed(main, plan, tx_id, &routed).await
}

async fn routed_exec_ok_in_tx(main: &Database, route: &AttachRoute, tx: &Transaction, sql: &str) {
    execute_routed_in_tx(main, route, tx.id(), sql)
        .await
        .unwrap_or_else(|e| panic!("in-tx routed statement failed: {sql:?} -> {e}"));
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

const ANCHOR_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// 把一条 DDL 停在「提交完成 → 目录应用」窗口内（夹具失效即失败）。
async fn park_at_commit_window<F>(statement: &mut Pin<Box<F>>, gate: &CommitWindowGate)
where
    F: Future<Output = Result<SqlOutcome, SqlError>>,
{
    let mut anchor = Box::pin(async {
        tokio::time::timeout(ANCHOR_TIMEOUT, async {
            loop {
                if gate.reached() {
                    return true;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect(
            "the commit-window anchor must be reachable: the fixture statement did not reach it in time",
        )
    });
    tokio::select! {
        biased;
        _ = &mut anchor => {}
        outcome = &mut *statement => panic!(
            "statement finished before the commit window was reached: {outcome:?}"
        ),
    }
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

/// R9/S9：默认 RepeatableRead 显式事务读取 begin 快照——交错提交后第二次
/// 读仍是 begin 时的值（MS69 真实 RR 合同）。
#[tokio::test]
async fn repeatable_read_keeps_begin_snapshot() {
    let dir = TempDir::new().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    assert_eq!(db.isolation, IsolationLevel::RepeatableRead);
    create_counter_table(&db).await;

    let tx = db.begin().await.unwrap();
    assert_eq!(scalar_int_in_tx(&db, &tx, "SELECT n FROM t WHERE id = 1").await, 0);
    exec_ok(&db, "UPDATE t SET n = 5 WHERE id = 1").await;
    assert_eq!(
        scalar_int_in_tx(&db, &tx, "SELECT n FROM t WHERE id = 1").await,
        0,
        "RepeatableRead keeps the transaction's begin snapshot across commits"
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

/// R9/S9（MS69 真实 RR 合同）：RepeatableRead 下同一丢失更新脚本后写者基于
/// 过期 begin 快照写入已提交变化 → 写语句 40001 并毒化；COMMIT 走回滚返回
/// 40001；先提交者效果保留；ROLLBACK 路径与整笔重试得到串行等价终值 3。
#[tokio::test]
async fn repeatable_read_reports_serialization_failure_for_stale_write() {
    use rtsql::storage::StorageError;

    let dir = TempDir::new().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    exec_ok(&db, "INSERT INTO t VALUES (1, 1)").await;

    let tx1 = db.begin().await.unwrap();
    let tx2 = db.begin().await.unwrap();
    let tx2_id = tx2.id();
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

    expect_serialization_failure(
        db.execute_in_tx("UPDATE t SET n = 2 WHERE id = 1", &tx2)
            .await,
        "RepeatableRead stale write",
    )
    .await;
    assert!(
        db.transaction_manager.is_poisoned(tx2_id).await,
        "the stale-write transaction must be poisoned"
    );

    // COMMIT of the poisoned transaction rolls back and returns 40001; the
    // first committer's effect is preserved.
    let commit_err = db
        .commit(tx2)
        .await
        .expect_err("COMMIT of a poisoned RR transaction must fail");
    assert!(
        matches!(commit_err, StorageError::SerializationFailure(_)),
        "commit must report SerializationFailure, got {commit_err:?}"
    );
    assert_eq!(commit_err.sqlstate(), Some("40001"));
    assert!(
        commit_err.to_string().starts_with("serialization failure: "),
        "commit failure keeps the fixed prefix, got {commit_err}"
    );
    assert!(!db.transaction_manager.is_poisoned(tx2_id).await);
    assert!(db.transaction_manager.active_transactions().await.is_empty());
    assert_eq!(scalar_int(&db, "SELECT n FROM t WHERE id = 1").await, 2);

    // Whole-transaction retry after the commit sees 2 and writes 3 (retry
    // final value 3).
    let retry = db.begin().await.unwrap();
    assert_eq!(
        scalar_int_in_tx(&db, &retry, "SELECT n FROM t WHERE id = 1").await,
        2
    );
    exec_ok_in_tx(&db, &retry, "UPDATE t SET n = n + 1 WHERE id = 1").await;
    db.commit(retry).await.expect("retry commit");
    assert_eq!(scalar_int(&db, "SELECT n FROM t WHERE id = 1").await, 3);

    // ROLLBACK path of a poisoned transaction also succeeds and allows a
    // fresh serial-equivalent retry.
    let tx4 = db.begin().await.unwrap();
    let tx5 = db.begin().await.unwrap();
    let tx5_id = tx5.id();
    assert_eq!(
        scalar_int_in_tx(&db, &tx4, "SELECT n FROM t WHERE id = 1").await,
        3
    );
    assert_eq!(
        scalar_int_in_tx(&db, &tx5, "SELECT n FROM t WHERE id = 1").await,
        3
    );
    exec_ok_in_tx(&db, &tx4, "UPDATE t SET n = 4 WHERE id = 1").await;
    db.commit(tx4).await.unwrap();
    expect_serialization_failure(
        db.execute_in_tx("UPDATE t SET n = 5 WHERE id = 1", &tx5)
            .await,
        "second RepeatableRead stale write",
    )
    .await;
    db.rollback(tx5).await.expect("rollback after conflict");
    assert!(!db.transaction_manager.is_poisoned(tx5_id).await);
    assert_eq!(scalar_int(&db, "SELECT n FROM t WHERE id = 1").await, 4);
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

/// R7/S6（MS69 Iteration 003 T9 / D9）：Serializable 下全部 15 个写形状（含
/// DDL）保持独占写闸门——在途 auto-commit DDL 暂停时跨表 auto-commit DDL
/// 零预算返回 `DatabaseLocked`（无 SQLSTATE）；放行后原 DDL 完成且重试成功。
#[tokio::test]
async fn serializable_auto_commit_ddl_stays_exclusive() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    let db = Database::open_with_lock_wait(
        &path,
        IsolationLevel::Serializable,
        None,
        Some(std::time::Duration::ZERO),
    )
    .await
    .unwrap();
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT, w INT)").await;
    exec_ok(&db, "CREATE TABLE u (id INT PRIMARY KEY, w INT)").await;
    exec_ok(&db, "INSERT INTO t VALUES (1, 10, 100)").await;

    let gate = arm_ddl_commit_window(&path);
    let mut drop_statement = Box::pin(db.execute_sql("ALTER TABLE t DROP COLUMN w"));
    park_at_commit_window(&mut drop_statement, &gate).await;

    let blocked = db
        .execute_sql("ALTER TABLE u ADD COLUMN extra INT")
        .await
        .expect_err("Serializable cross-table DDL must wait behind an exclusive DDL holder");
    assert!(
        blocked.message.contains("database is locked"),
        "Serializable gate timeout must keep the DatabaseLocked text, got {blocked:?}"
    );
    assert_eq!(
        blocked.sqlstate, None,
        "DatabaseLocked carries no SQLSTATE, got {blocked:?}"
    );

    gate.release();
    drop_statement
        .await
        .expect("the in-flight DROP COLUMN must complete after release");
    db.execute_sql("ALTER TABLE u ADD COLUMN extra INT")
        .await
        .expect("the retried DDL must succeed once the exclusive holder releases");
}

// ---------------------------------------------------------------------------
// T5：多文件显式事务中止沿 MS60 组合同
// ---------------------------------------------------------------------------

/// R8/S7：多文件显式事务冲突沿 MS60 组中止合同——tx1 写主库与附加库组提交
/// 成功；tx2 首写附加表返回 40001 并毒化且不触碰附加文件；tx2 COMMIT 返回
/// 40001 并回滚清理，两文件无 GroupDecision(abort)；关闭重开只有 tx1 行；
/// 整笔重试成功。
#[tokio::test]
async fn serializable_multifile_conflict_aborts_whole_group() {
    let dir = TempDir::new().unwrap();
    let main_path = dir.path().join("main.db");
    let other_path = dir.path().join("other.db");

    // 种子块：附加库建表并写入基线行，随后释放文件锁。
    {
        let other = Database::open(&other_path).await.unwrap();
        exec_ok(&other, "CREATE TABLE u (id INT PRIMARY KEY, tag INT)").await;
        exec_ok(&other, "INSERT INTO u VALUES (1, 10)").await;
        other.checkpoint().await.unwrap();
        other.close().await.unwrap();
    }

    // tx1/tx2 均在 tx1 提交前 begin；tx1 写两文件并组提交，tx2 首写附加表
    // 被 40001 毒化，COMMIT 走既有组回滚路径。
    {
        let main = open_serializable_at(&main_path).await;
        exec_ok(&main, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
        exec_ok(&main, "INSERT INTO t VALUES (1, 0)").await;
        let other = Arc::new(Database::open(&other_path).await.unwrap());
        let mut dbs = HashMap::new();
        dbs.insert("o".to_string(), other.clone());
        let route = AttachRoute::new(dbs);

        let tx1 = main.begin().await.unwrap();
        let tx2 = main.begin().await.unwrap();
        let tx2_id = tx2.id();

        routed_exec_ok_in_tx(&main, &route, &tx1, "INSERT INTO t VALUES (2, 20)").await;
        routed_exec_ok_in_tx(&main, &route, &tx1, "INSERT INTO o.u VALUES (2, 20)").await;
        main.commit(tx1).await.expect("tx1 group commit must succeed");

        assert!(
            wal_records(&main_path).iter().any(|record| matches!(
                record,
                WalRecord::GroupDecision {
                    verdict: GroupVerdict::Commit,
                    ..
                }
            )),
            "main WAL must carry the commit GroupDecision"
        );
        assert_eq!(
            query_rows(&main, "SELECT id, n FROM t ORDER BY id").await,
            vec![
                vec![Value::Int(1), Value::Int(0)],
                vec![Value::Int(2), Value::Int(20)],
            ]
        );
        assert_eq!(
            query_rows(&other, "SELECT id, tag FROM u ORDER BY id").await,
            vec![
                vec![Value::Int(1), Value::Int(10)],
                vec![Value::Int(2), Value::Int(20)],
            ]
        );
        let other_wal_after_tx1 = wal_records(&other_path).len();

        let err = expect_serialization_failure(
            execute_routed_in_tx(
                &main,
                &route,
                tx2_id,
                "INSERT INTO o.u VALUES (3, 30)",
            )
            .await,
            "tx2 first write to the attached table",
        )
        .await;
        assert!(
            err.message.contains(&format!("transaction {tx2_id}")),
            "conflict error must name the transaction, got {:?}",
            err.message
        );
        assert!(
            main.transaction_manager.is_poisoned(tx2_id).await,
            "the conflicted transaction must be poisoned"
        );
        assert!(
            other.transaction_manager.active_transactions().await.is_empty(),
            "the rejected first write must not open a participant transaction"
        );
        assert_eq!(
            wal_records(&other_path).len(),
            other_wal_after_tx1,
            "the rejected first write must not touch the attached file"
        );

        let commit_err = main
            .commit(tx2)
            .await
            .expect_err("COMMIT of a poisoned transaction must fail");
        assert!(
            matches!(commit_err, StorageError::SerializationFailure(_)),
            "commit must report SerializationFailure, got {commit_err:?}"
        );
        assert_eq!(commit_err.sqlstate(), Some("40001"));
        assert!(
            commit_err.to_string().starts_with("serialization failure: "),
            "commit failure keeps the fixed prefix, got {commit_err}"
        );
        assert!(
            !main.transaction_manager.is_poisoned(tx2_id).await,
            "COMMIT rollback clears the poison marker"
        );
        assert!(
            main.transaction_manager
                .active_transactions()
                .await
                .is_empty(),
            "COMMIT rollback leaves no active transaction in the main database"
        );
        assert!(
            other.transaction_manager.active_transactions().await.is_empty(),
            "COMMIT rollback leaves no active transaction in the attached database"
        );
        for path in [&main_path, &other_path] {
            assert!(
                !wal_records(path).iter().any(|record| matches!(
                    record,
                    WalRecord::GroupDecision {
                        verdict: GroupVerdict::Abort,
                        ..
                    }
                )),
                "{path:?} must have no GroupDecision(abort) record"
            );
        }

        drop(route);
        drop(other);
        main.close().await.unwrap();
    }

    // 重开两文件：只有 tx1 的写入，无 tx2 部分写；随后整笔重试成功。
    {
        let main = open_serializable_at(&main_path).await;
        let other = Arc::new(Database::open(&other_path).await.unwrap());
        assert_eq!(
            query_rows(&main, "SELECT id, n FROM t ORDER BY id").await,
            vec![
                vec![Value::Int(1), Value::Int(0)],
                vec![Value::Int(2), Value::Int(20)],
            ],
            "reopened main must contain only tx1's row"
        );
        assert_eq!(
            query_rows(&other, "SELECT id, tag FROM u ORDER BY id").await,
            vec![
                vec![Value::Int(1), Value::Int(10)],
                vec![Value::Int(2), Value::Int(20)],
            ],
            "reopened attached file must contain only tx1's row"
        );

        let mut dbs = HashMap::new();
        dbs.insert("o".to_string(), other.clone());
        let route = AttachRoute::new(dbs);
        let retry = main.begin().await.unwrap();
        routed_exec_ok_in_tx(&main, &route, &retry, "INSERT INTO t VALUES (3, 30)").await;
        routed_exec_ok_in_tx(&main, &route, &retry, "INSERT INTO o.u VALUES (3, 30)").await;
        main.commit(retry)
            .await
            .expect("whole-transaction retry must commit");

        drop(route);
        drop(other);
        main.close().await.unwrap();
    }

    // 终态重开：tx1 与重试写入同时存在。
    let main = open_serializable_at(&main_path).await;
    assert_eq!(
        query_rows(&main, "SELECT id, n FROM t ORDER BY id").await,
        vec![
            vec![Value::Int(1), Value::Int(0)],
            vec![Value::Int(2), Value::Int(20)],
            vec![Value::Int(3), Value::Int(30)],
        ]
    );
    main.close().await.unwrap();
    let other = Database::open(&other_path).await.unwrap();
    assert_eq!(
        query_rows(&other, "SELECT id, tag FROM u ORDER BY id").await,
        vec![
            vec![Value::Int(1), Value::Int(10)],
            vec![Value::Int(2), Value::Int(20)],
            vec![Value::Int(3), Value::Int(30)],
        ]
    );
    other.close().await.unwrap();
}
