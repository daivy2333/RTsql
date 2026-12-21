//! MS69 Iteration 000 / Cycle 000（默认 RepeatableRead 合同）：
//! 默认 `Database::open` 的显式事务 begin 快照（扫描/索引/DML 读路径）、
//! auto-commit 语句视图、过期快照写 40001/毒化与写闸门终态交接。
//!
//! 判定一律读 lib 真实入口的返回：`Database::execute_sql` /
//! `execute_in_tx` 的 `SqlOutcome` / `SqlError`（含 SQLSTATE）、行集、
//! affected 计数、`RowCursor`、`TransactionSession` 与 `DatabaseLocked`
//! 文案；每个用例自带独立 TempDir 现场。

use std::path::PathBuf;
use std::time::Duration;

use tempfile::TempDir;

use rtsql::database::Database;
use rtsql::result::{SqlError, SqlOutcome};
use rtsql::storage::StorageError;
use rtsql::transaction::{Transaction, TransactionSession};
use rtsql::Value;

fn db_path(dir: &TempDir) -> PathBuf {
    dir.path().join("default_isolation.db")
}

async fn open_default(dir: &TempDir) -> Database {
    Database::open(&db_path(dir)).await.unwrap()
}

async fn exec_ok(db: &Database, sql: &str) {
    db.execute_sql(sql)
        .await
        .unwrap_or_else(|e| panic!("statement failed: {sql:?} -> {e}"));
}

async fn exec_in_tx_ok(db: &Database, tx: &Transaction, sql: &str) {
    db.execute_in_tx(sql, tx)
        .await
        .unwrap_or_else(|e| panic!("in-tx statement failed: {sql:?} -> {e}"));
}

async fn query_rows(db: &Database, sql: &str) -> Vec<Vec<Value>> {
    match db.execute_sql(sql).await {
        Ok(SqlOutcome::Rows { rows, .. }) => rows,
        other => panic!("{sql:?}: expected Rows, got {other:?}"),
    }
}

async fn query_rows_in_tx(db: &Database, tx: &Transaction, sql: &str) -> Vec<Vec<Value>> {
    match db.execute_in_tx(sql, tx).await {
        Ok(SqlOutcome::Rows { rows, .. }) => rows,
        other => panic!("{sql:?}: expected Rows in tx, got {other:?}"),
    }
}

async fn affected_in_tx(db: &Database, tx: &Transaction, sql: &str) -> u64 {
    match db.execute_in_tx(sql, tx).await {
        Ok(SqlOutcome::AffectedRows(n)) => n,
        other => panic!("{sql:?}: expected AffectedRows in tx, got {other:?}"),
    }
}

async fn scalar_int(db: &Database, sql: &str) -> i64 {
    match query_rows(db, sql).await.as_slice() {
        [row] => match row.as_slice() {
            [Value::Int(n)] => *n,
            other => panic!("{sql:?}: expected one INT column, got {other:?}"),
        },
        other => panic!("{sql:?}: expected exactly one row, got {other:?}"),
    }
}

async fn scalar_int_in_tx(db: &Database, tx: &Transaction, sql: &str) -> i64 {
    match query_rows_in_tx(db, tx, sql).await.as_slice() {
        [row] => match row.as_slice() {
            [Value::Int(n)] => *n,
            other => panic!("{sql:?}: expected one INT column, got {other:?}"),
        },
        other => panic!("{sql:?}: expected exactly one row, got {other:?}"),
    }
}

fn sorted_rows(mut rows: Vec<Vec<Value>>) -> Vec<Vec<Value>> {
    rows.sort_by(|a, b| format!("{a:?}").cmp(&format!("{b:?}")));
    rows
}

async fn seed_counter(db: &Database) {
    exec_ok(db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    exec_ok(db, "INSERT INTO t VALUES (1, 0)").await;
}

// ---------------------------------------------------------------------------
// T1：默认 RepeatableRead 快照接入与读路径可见性
// ---------------------------------------------------------------------------

/// R1/S1：默认 RR 显式事务跨提交读取 begin 快照；其他事务未提交与 begin
/// 之后提交的写都不可见；新事务看到已提交结果。
#[tokio::test]
async fn default_tx_reads_begin_snapshot_across_commits() {
    let dir = TempDir::new().unwrap();
    let db = open_default(&dir).await;
    seed_counter(&db).await;

    let tx = db.begin().await.unwrap();
    assert_eq!(
        scalar_int_in_tx(&db, &tx, "SELECT n FROM t WHERE id = 1").await,
        0
    );

    let other = db.begin().await.unwrap();
    exec_in_tx_ok(&db, &other, "UPDATE t SET n = 5 WHERE id = 1").await;
    exec_in_tx_ok(&db, &other, "INSERT INTO t VALUES (2, 20)").await;

    assert_eq!(
        scalar_int_in_tx(&db, &tx, "SELECT n FROM t WHERE id = 1").await,
        0,
        "another transaction's uncommitted update must stay invisible"
    );
    assert!(
        query_rows_in_tx(&db, &tx, "SELECT id FROM t WHERE id = 2")
            .await
            .is_empty(),
        "another transaction's uncommitted insert must stay invisible"
    );

    db.commit(other).await.expect("other commit");

    // 新快照（auto-commit 语句视图）先读一遍已提交结果——页级可见性摘要
    // 不得让旧事务的快照读越界看到该提交。
    assert_eq!(
        sorted_rows(query_rows(&db, "SELECT id, n FROM t").await),
        vec![
            vec![Value::Int(1), Value::Int(5)],
            vec![Value::Int(2), Value::Int(20)],
        ],
        "committed writes must be visible to a later auto-commit statement"
    );

    assert_eq!(
        scalar_int_in_tx(&db, &tx, "SELECT n FROM t WHERE id = 1").await,
        0,
        "begin snapshot must survive a commit that happens after begin"
    );
    assert_eq!(
        sorted_rows(query_rows_in_tx(&db, &tx, "SELECT id, n FROM t").await),
        vec![vec![Value::Int(1), Value::Int(0)]],
        "the explicit transaction must not observe rows committed after its begin"
    );

    db.rollback(tx).await.expect("rollback");
    assert_eq!(scalar_int(&db, "SELECT n FROM t WHERE id = 1").await, 5);
    assert_eq!(scalar_int(&db, "SELECT n FROM t WHERE id = 2").await, 20);
}

/// R1/S2：同事务 UPDATE 后扫描只产出自身新版本（不出现新旧两版）；读己之
/// 写；回滚后恢复原值。
#[tokio::test]
async fn default_tx_reads_own_writes_only_after_update() {
    let dir = TempDir::new().unwrap();
    let db = open_default(&dir).await;
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, name STRING)").await;
    exec_ok(&db, "INSERT INTO t VALUES (1, 'a')").await;

    let tx = db.begin().await.unwrap();
    assert_eq!(
        query_rows_in_tx(&db, &tx, "SELECT name FROM t").await,
        vec![vec![Value::String("a".to_string())]]
    );

    exec_in_tx_ok(&db, &tx, "UPDATE t SET name = 'b' WHERE id = 1").await;
    assert_eq!(
        query_rows_in_tx(&db, &tx, "SELECT name FROM t").await,
        vec![vec![Value::String("b".to_string())]],
        "same-transaction update must yield only the new version"
    );
    assert_eq!(
        query_rows_in_tx(&db, &tx, "SELECT name FROM t WHERE id = 1").await,
        vec![vec![Value::String("b".to_string())]],
        "point lookup must agree with the scan on own write"
    );

    db.rollback(tx).await.expect("rollback");
    assert_eq!(
        query_rows(&db, "SELECT name FROM t").await,
        vec![vec![Value::String("a".to_string())]]
    );
}

/// R1/S1/S7：索引点查与全表扫描对同一快照给出一致结果（含并发更新、
/// 删除与 begin 后插入的行）；新快照先扫描过页面也不得让旧快照看到新行。
#[tokio::test]
async fn default_tx_point_lookup_and_scan_agree_on_snapshot() {
    let dir = TempDir::new().unwrap();
    let db = open_default(&dir).await;
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    exec_ok(&db, "INSERT INTO t VALUES (1, 10)").await;
    exec_ok(&db, "INSERT INTO t VALUES (2, 20)").await;

    let tx = db.begin().await.unwrap();
    assert_eq!(
        scalar_int_in_tx(&db, &tx, "SELECT n FROM t WHERE id = 1").await,
        10
    );

    exec_ok(&db, "UPDATE t SET n = 100 WHERE id = 1").await;
    exec_ok(&db, "DELETE FROM t WHERE id = 2").await;
    exec_ok(&db, "INSERT INTO t VALUES (3, 30)").await;

    // 新快照的 auto-commit 全表扫描（同时验证提交后新行可见）。
    let latest = sorted_rows(query_rows(&db, "SELECT id, n FROM t").await);
    assert_eq!(
        latest,
        vec![
            vec![Value::Int(1), Value::Int(100)],
            vec![Value::Int(3), Value::Int(30)],
        ]
    );

    assert_eq!(
        scalar_int_in_tx(&db, &tx, "SELECT n FROM t WHERE id = 1").await,
        10,
        "index point lookup must resolve the visible begin-snapshot version"
    );
    let scan = sorted_rows(query_rows_in_tx(&db, &tx, "SELECT id, n FROM t").await);
    assert_eq!(
        scan,
        vec![
            vec![Value::Int(1), Value::Int(10)],
            vec![Value::Int(2), Value::Int(20)],
        ],
        "full scan must yield the same begin-snapshot row set as point lookup"
    );

    db.rollback(tx).await.expect("rollback");
}

/// R1/S7 读/缺行：整表 UPDATE/DELETE 跳过 begin 之后插入的行，不触碰、
/// 不计入 affected。
#[tokio::test]
async fn default_tx_update_skips_rows_inserted_after_begin() {
    let dir = TempDir::new().unwrap();
    let db = open_default(&dir).await;
    seed_counter(&db).await;

    let tx = db.begin().await.unwrap();
    assert_eq!(
        scalar_int_in_tx(&db, &tx, "SELECT n FROM t WHERE id = 1").await,
        0
    );
    exec_ok(&db, "INSERT INTO t VALUES (2, 20)").await;

    assert_eq!(
        affected_in_tx(&db, &tx, "UPDATE t SET n = n + 1").await,
        1,
        "full-table UPDATE must skip the row inserted after begin"
    );
    let rows = sorted_rows(query_rows_in_tx(&db, &tx, "SELECT id, n FROM t").await);
    assert_eq!(rows, vec![vec![Value::Int(1), Value::Int(1)]]);

    assert_eq!(
        affected_in_tx(&db, &tx, "DELETE FROM t").await,
        1,
        "full-table DELETE must skip the row inserted after begin"
    );
    assert!(query_rows_in_tx(&db, &tx, "SELECT id FROM t").await.is_empty());

    db.rollback(tx).await.expect("rollback");
    let restored = sorted_rows(query_rows(&db, "SELECT id, n FROM t").await);
    assert_eq!(
        restored,
        vec![
            vec![Value::Int(1), Value::Int(0)],
            vec![Value::Int(2), Value::Int(20)],
        ],
        "rollback must restore the begin-visible row and leave the later insert"
    );
}

/// R2/S3：默认 auto-commit 查询排除其他事务的未提交写。
#[tokio::test]
async fn default_auto_commit_query_excludes_uncommitted_writes() {
    let dir = TempDir::new().unwrap();
    let db = open_default(&dir).await;
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;

    let tx = db.begin().await.unwrap();
    exec_in_tx_ok(&db, &tx, "INSERT INTO t VALUES (7, 70)").await;

    assert!(
        query_rows(&db, "SELECT * FROM t").await.is_empty(),
        "auto-commit full scan must exclude an uncommitted insert"
    );
    assert!(
        query_rows(&db, "SELECT * FROM t WHERE id = 7").await.is_empty(),
        "auto-commit point lookup must exclude an uncommitted insert"
    );

    db.rollback(tx).await.expect("rollback");
}

/// R2/S3：默认 auto-commit 查询看得到语句开始前已提交的行，且看不到语句
/// 之间未提交的更新；提交后的新语句看到新值。
#[tokio::test]
async fn default_auto_commit_query_sees_committed_rows() {
    let dir = TempDir::new().unwrap();
    let db = open_default(&dir).await;
    seed_counter(&db).await;

    let tx = db.begin().await.unwrap();
    exec_in_tx_ok(&db, &tx, "UPDATE t SET n = 9 WHERE id = 1").await;
    assert_eq!(
        scalar_int(&db, "SELECT n FROM t WHERE id = 1").await,
        0,
        "auto-commit must not see the uncommitted update"
    );
    assert_eq!(
        query_rows(&db, "SELECT id, n FROM t").await,
        vec![vec![Value::Int(1), Value::Int(0)]]
    );

    db.commit(tx).await.expect("commit");
    assert_eq!(
        scalar_int(&db, "SELECT n FROM t WHERE id = 1").await,
        9,
        "a committed row must be visible to a later auto-commit statement"
    );
}

// ---------------------------------------------------------------------------
// T2：过期快照写冲突 40001/毒化与写闸门可见性交接
// ---------------------------------------------------------------------------

const SERIALIZATION_FAILURE: &str = "40001";

fn assert_serialization_failure(err: &SqlError, what: &str) {
    assert_eq!(
        err.sqlstate.as_deref(),
        Some(SERIALIZATION_FAILURE),
        "{what}: expected SQLSTATE {SERIALIZATION_FAILURE}, got {err:?}"
    );
    assert!(
        err.message.starts_with("serialization failure: "),
        "{what}: message must carry the fixed prefix, got {:?}",
        err.message
    );
}

async fn expect_serialization_failure(
    result: std::result::Result<SqlOutcome, SqlError>,
    what: &str,
) -> SqlError {
    match result {
        Ok(outcome) => panic!("{what}: expected SQLSTATE 40001, got Ok({outcome:?})"),
        Err(err) => {
            assert_serialization_failure(&err, what);
            err
        }
    }
}

/// R3/S4：RR 丢失更新——过期 begin 快照写已提交变化返回 40001 并毒化整笔；
/// 先提交者效果保留；回滚后新事务重试得到串行等价终值；普通约束失败不毒化
/// 也不转 40001（S15）。
#[tokio::test]
async fn default_tx_lost_update_stale_write_aborts_40001() {
    let dir = TempDir::new().unwrap();
    let db = open_default(&dir).await;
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

    exec_in_tx_ok(&db, &tx1, "UPDATE t SET n = 2 WHERE id = 1").await;
    db.commit(tx1).await.expect("tx1 commit");

    let err = expect_serialization_failure(
        db.execute_in_tx("UPDATE t SET n = 2 WHERE id = 1", &tx2)
            .await,
        "stale snapshot write",
    )
    .await;
    assert!(
        err.message.contains(&format!("transaction {tx2_id}")),
        "conflict error must name the transaction, got {:?}",
        err.message
    );
    assert!(
        db.transaction_manager.is_poisoned(tx2_id).await,
        "the conflicted transaction must be poisoned"
    );
    assert_eq!(
        scalar_int(&db, "SELECT n FROM t WHERE id = 1").await,
        2,
        "first committer's effect is preserved"
    );

    db.rollback(tx2).await.expect("rollback after conflict");
    assert!(
        !db.transaction_manager.is_poisoned(tx2_id).await,
        "rollback clears the poison marker"
    );
    assert!(
        db.transaction_manager.active_transactions().await.is_empty(),
        "rollback leaves no active transaction"
    );

    // Whole-transaction retry: begin after the commit sees 2 and writes 3.
    let retry = db.begin().await.unwrap();
    assert_eq!(
        scalar_int_in_tx(&db, &retry, "SELECT n FROM t WHERE id = 1").await,
        2
    );
    exec_in_tx_ok(&db, &retry, "UPDATE t SET n = n + 1 WHERE id = 1").await;
    db.commit(retry).await.expect("retry commit");
    assert_eq!(scalar_int(&db, "SELECT n FROM t WHERE id = 1").await, 3);

    // S15：ordinary constraint failure keeps its error face, does not poison.
    let tx4 = db.begin().await.unwrap();
    let duplicate = db
        .execute_in_tx("INSERT INTO t VALUES (1, 99)", &tx4)
        .await
        .expect_err("duplicate primary key must be refused");
    assert!(
        duplicate.message.contains("Duplicate key"),
        "duplicate key keeps its existing message, got {:?}",
        duplicate.message
    );
    assert_eq!(
        duplicate.sqlstate, None,
        "a constraint failure is not a 40001"
    );
    assert!(
        !db.transaction_manager.is_poisoned(tx4.id()).await,
        "a constraint failure must not poison the transaction"
    );
    db.rollback(tx4).await.expect("rollback tx4");
}

/// R3/S6：过期快照写遇到 auto-commit 提交——tx 写返回 40001 并毒化，不能
/// 提交部分效果；回滚后新事务读到 auto-commit 写入的 5。
#[tokio::test]
async fn default_tx_stale_row_from_auto_commit_returns_40001() {
    let dir = TempDir::new().unwrap();
    let db = open_default(&dir).await;
    seed_counter(&db).await;

    let tx = db.begin().await.unwrap();
    let tx_id = tx.id();
    assert_eq!(
        scalar_int_in_tx(&db, &tx, "SELECT n FROM t WHERE id = 1").await,
        0
    );

    exec_ok(&db, "UPDATE t SET n = 5 WHERE id = 1").await;

    expect_serialization_failure(
        db.execute_in_tx("UPDATE t SET n = n + 1 WHERE id = 1", &tx)
            .await,
        "stale write against auto-commit commit",
    )
    .await;
    assert!(db.transaction_manager.is_poisoned(tx_id).await);

    // COMMIT of the poisoned transaction rolls back and reports 40001; the
    // auto-commit effect stays intact and the tx left no partial effect.
    let commit_err = db
        .commit(tx)
        .await
        .expect_err("COMMIT of a poisoned RR transaction must fail");
    assert!(
        matches!(commit_err, StorageError::SerializationFailure(_)),
        "commit must report SerializationFailure, got {commit_err:?}"
    );
    assert_eq!(commit_err.sqlstate(), Some(SERIALIZATION_FAILURE));
    assert!(
        commit_err.to_string().starts_with("serialization failure: "),
        "commit failure keeps the fixed prefix, got {commit_err}"
    );
    assert!(!db.transaction_manager.is_poisoned(tx_id).await);
    assert!(db.transaction_manager.active_transactions().await.is_empty());
    assert_eq!(scalar_int(&db, "SELECT n FROM t WHERE id = 1").await, 5);

    let fresh = db.begin().await.unwrap();
    assert_eq!(
        scalar_int_in_tx(&db, &fresh, "SELECT n FROM t WHERE id = 1").await,
        5
    );
    db.rollback(fresh).await.unwrap();
}

/// R3/S8：毒化 RR 事务的后续语句、游标打开与 COMMIT 全部返回 40001 分类；
/// COMMIT 走回滚收尾（主库账面清空）。
#[tokio::test]
async fn default_tx_conflicted_poisons_statements_cursor_and_commit() {
    let dir = TempDir::new().unwrap();
    let db = open_default(&dir).await;
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    exec_ok(&db, "INSERT INTO t VALUES (1, 1)").await;

    let tx1 = db.begin().await.unwrap();
    let tx2 = db.begin().await.unwrap();
    let tx2_id = tx2.id();
    exec_in_tx_ok(&db, &tx1, "UPDATE t SET n = 2 WHERE id = 1").await;
    db.commit(tx1).await.expect("tx1 commit");

    expect_serialization_failure(
        db.execute_in_tx("UPDATE t SET n = 2 WHERE id = 1", &tx2)
            .await,
        "poisoning write",
    )
    .await;

    let select_err = expect_serialization_failure(
        db.execute_in_tx("SELECT n FROM t WHERE id = 1", &tx2)
            .await,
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
        db.execute_in_tx("INSERT INTO t VALUES (2, 0)", &tx2)
            .await,
        "poisoned INSERT",
    )
    .await;

    let cursor_err = match db.open_rows_in_tx("SELECT n FROM t", &tx2).await {
        Ok(_) => panic!("poisoned transaction must refuse to open a cursor"),
        Err(err) => err,
    };
    assert_serialization_failure(&cursor_err, "poisoned cursor open");

    let commit_err = db
        .commit(tx2)
        .await
        .expect_err("COMMIT of a poisoned transaction must fail");
    assert!(
        matches!(commit_err, StorageError::SerializationFailure(_)),
        "commit must report SerializationFailure, got {commit_err:?}"
    );
    assert_eq!(commit_err.sqlstate(), Some(SERIALIZATION_FAILURE));
    assert!(
        commit_err.to_string().starts_with("serialization failure: "),
        "commit failure keeps the fixed prefix, got {commit_err}"
    );
    assert!(!db.transaction_manager.is_poisoned(tx2_id).await);
    assert!(db.transaction_manager.active_transactions().await.is_empty());
    assert_eq!(
        sorted_rows(query_rows(&db, "SELECT id, n FROM t").await),
        vec![vec![Value::Int(1), Value::Int(2)]],
        "the aborted transaction left no side effects"
    );
}

/// R3/S8 + A6：TransactionSession 的 COMMIT/ROLLBACK 透传 40001；回滚成功
/// 清理毒化标记并允许新会话事务继续。
#[tokio::test]
async fn default_tx_poisoned_session_commit_reports_40001() {
    let dir = TempDir::new().unwrap();
    let db = open_default(&dir).await;
    seed_counter(&db).await;

    let mut session = TransactionSession::new();
    session.begin(&db).await.unwrap();
    exec_ok(&db, "UPDATE t SET n = 5 WHERE id = 1").await;
    let write_err = db
        .execute_in_tx(
            "UPDATE t SET n = n + 1 WHERE id = 1",
            session.tx().unwrap(),
        )
        .await
        .expect_err("conflicted session write must fail with 40001");
    assert_serialization_failure(&write_err, "session stale write");

    let commit_err = session
        .commit(&db)
        .await
        .expect_err("COMMIT of a poisoned session transaction must fail");
    assert_eq!(commit_err.sqlstate.as_deref(), Some(SERIALIZATION_FAILURE));
    assert!(
        commit_err.message.starts_with("serialization failure: "),
        "session commit must carry the fixed prefix, got {:?}",
        commit_err.message
    );
    assert!(!session.is_active());
    assert!(db.transaction_manager.active_transactions().await.is_empty());
    assert_eq!(scalar_int(&db, "SELECT n FROM t WHERE id = 1").await, 5);

    // ROLLBACK path for a poisoned session transaction succeeds.
    let mut session2 = TransactionSession::new();
    session2.begin(&db).await.unwrap();
    exec_ok(&db, "UPDATE t SET n = 6 WHERE id = 1").await;
    let write_err = db
        .execute_in_tx("UPDATE t SET n = 7 WHERE id = 1", session2.tx().unwrap())
        .await
        .expect_err("second conflicted session write must fail with 40001");
    assert_serialization_failure(&write_err, "session2 stale write");
    session2
        .rollback(&db)
        .await
        .expect("ROLLBACK of a poisoned transaction must succeed");
    assert!(!session2.is_active());
    assert!(db.transaction_manager.active_transactions().await.is_empty());
    assert_eq!(scalar_int(&db, "SELECT n FROM t WHERE id = 1").await, 6);
}

/// R3/S5：互不相交的写（含写偏斜形态）不因其他行提交被全局中止——RR 不
/// 承诺防写偏斜，两笔都可提交且效果保留。
#[tokio::test]
async fn default_tx_disjoint_writes_both_commit() {
    let dir = TempDir::new().unwrap();
    let db = open_default(&dir).await;
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    exec_ok(&db, "INSERT INTO t VALUES (1, 0), (2, 0)").await;

    let tx1 = db.begin().await.unwrap();
    let tx2 = db.begin().await.unwrap();
    // Both transactions read both rows (write-skew shape).
    assert_eq!(
        scalar_int_in_tx(&db, &tx1, "SELECT n FROM t WHERE id = 1").await,
        0
    );
    assert_eq!(
        scalar_int_in_tx(&db, &tx1, "SELECT n FROM t WHERE id = 2").await,
        0
    );
    assert_eq!(
        scalar_int_in_tx(&db, &tx2, "SELECT n FROM t WHERE id = 1").await,
        0
    );
    assert_eq!(
        scalar_int_in_tx(&db, &tx2, "SELECT n FROM t WHERE id = 2").await,
        0
    );

    exec_in_tx_ok(&db, &tx1, "UPDATE t SET n = 1 WHERE id = 1").await;
    db.commit(tx1).await.expect("tx1 commit");

    exec_in_tx_ok(&db, &tx2, "UPDATE t SET n = 1 WHERE id = 2").await;
    assert!(
        !db.transaction_manager.is_poisoned(tx2.id()).await,
        "a disjoint write must not be poisoned by another row's commit"
    );
    db.commit(tx2).await.expect("tx2 commit");

    assert_eq!(
        sorted_rows(query_rows(&db, "SELECT id, n FROM t").await),
        vec![
            vec![Value::Int(1), Value::Int(1)],
            vec![Value::Int(2), Value::Int(1)],
        ],
        "both disjoint writes must land"
    );
}

/// R1/S7 + A3：begin 之后插入的行对快照不存在——按主键 UPDATE 返回既有
/// Key not found（无 40001、不毒化）、按主键 DELETE 影响 0 行。
#[tokio::test]
async fn default_tx_update_of_row_inserted_after_begin_is_absent() {
    let dir = TempDir::new().unwrap();
    let db = open_default(&dir).await;
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    exec_ok(&db, "INSERT INTO t VALUES (1, 10)").await;

    let tx = db.begin().await.unwrap();
    assert_eq!(
        scalar_int_in_tx(&db, &tx, "SELECT n FROM t WHERE id = 1").await,
        10
    );
    exec_ok(&db, "INSERT INTO t VALUES (2, 20)").await;

    let update_err = db
        .execute_in_tx("UPDATE t SET n = 99 WHERE id = 2", &tx)
        .await
        .expect_err("row inserted after begin must be absent for point UPDATE");
    assert!(
        update_err.message.contains("Key not found"),
        "point UPDATE of an absent row keeps the Key not found message, got {:?}",
        update_err.message
    );
    assert_eq!(
        update_err.sqlstate, None,
        "an absent row is not a serialization failure"
    );
    assert!(
        !db.transaction_manager.is_poisoned(tx.id()).await,
        "a missing snapshot row must not poison the transaction"
    );

    assert_eq!(
        affected_in_tx(&db, &tx, "DELETE FROM t WHERE id = 2").await,
        0,
        "point DELETE of a row inserted after begin must affect 0 rows"
    );
    assert!(!db.transaction_manager.is_poisoned(tx.id()).await);

    db.rollback(tx).await.expect("rollback");
    assert_eq!(
        sorted_rows(query_rows(&db, "SELECT id, n FROM t").await),
        vec![
            vec![Value::Int(1), Value::Int(10)],
            vec![Value::Int(2), Value::Int(20)],
        ]
    );
}

/// R4/S12：tx1 持闸门写入后回滚；排队等待的 tx2 在回滚交接后看到的是已清理
/// 的旧状态（不是 tx1 未提交版本），写入并提交得到串行等价结果。固定轮次
/// 重复（每轮独立 TempDir），不依赖墙钟阈值判定。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn default_queued_write_after_rollback_reads_committed_state() {
    for round in 0..10 {
        queued_rollback_round(round).await;
    }
}

async fn queued_rollback_round(round: usize) {
    let dir = TempDir::new().unwrap();
    let db = open_default(&dir).await;
    seed_counter(&db).await;

    let tx1 = db.begin().await.unwrap();
    exec_in_tx_ok(&db, &tx1, "UPDATE t SET n = n + 10").await;

    let db2 = db.clone();
    let (done_tx, mut done_rx) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        let tx2 = db2.begin().await.unwrap();
        let update = db2.execute_in_tx("UPDATE t SET n = n + 20", &tx2).await;
        let rollback = db2.rollback(tx2).await;
        let _ = done_tx.send((update, rollback));
    });

    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        done_rx.try_recv().is_err(),
        "round {round}: queued write must wait while tx1 holds the write gate"
    );

    db.rollback(tx1).await.expect("tx1 rollback releases the gate");
    let (update2, rollback2) = done_rx
        .await
        .expect("tx2 task must complete after tx1 rollback");
    assert!(
        update2.is_ok(),
        "round {round}: queued write after rollback must succeed, got {update2:?}"
    );
    assert!(
        rollback2.is_ok(),
        "round {round}: cleaning up tx2 must succeed: {rollback2:?}"
    );
    task.await.expect("rollback queue task");

    // The queued transaction's write rolled back; final state is the old 0.
    assert_eq!(
        scalar_int(&db, "SELECT n FROM t WHERE id = 1").await,
        0,
        "round {round}: rolled-back tx1 must not leak into the queued writer's base value"
    );

    // A fresh writer sees the cleaned state and accumulates serially.
    let tx3 = db.begin().await.unwrap();
    exec_in_tx_ok(&db, &tx3, "UPDATE t SET n = n + 20").await;
    db.commit(tx3).await.expect("tx3 commit");
    assert_eq!(
        scalar_int(&db, "SELECT n FROM t WHERE id = 1").await,
        20,
        "round {round}: fresh writer must accumulate from the pre-rollback value"
    );
}
