//! MS69 Iteration 001 / Cycle 000（T4 / R5、R4 等待面）：默认 RepeatableRead
//! 与 ReadCommitted 的 auto-commit 写语句独占写闸门串行，并发写结果串行
//! 等价（ISS85）；CALL / 显式事务持闸门时零预算写返回 `DatabaseLocked`。
//!
//! 判定一律读 lib 真实入口的返回：`Database::execute_sql` / `execute_in_tx`
//! 的 `SqlOutcome` / `SqlError`（含 SQLSTATE）、行集与 `DatabaseLocked` 文案；
//! 每个用例自带独立 TempDir 现场，固定 10 轮，不以墙钟时间判定。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tempfile::TempDir;
use tokio::sync::Notify;

use rtsql::database::{Database, OperationContext, OperationHandler};
use rtsql::parser::parse_sql;
use rtsql::pipeline::{execute_stage_routed, plan_stage_routed, AttachRoute, RoutedTables};
use rtsql::result::SqlOutcome;
use rtsql::transaction::{IsolationLevel, Transaction};
use rtsql::PhysicalPlan;
use rtsql::Value;

fn db_path(dir: &TempDir, name: &str) -> PathBuf {
    dir.path().join(name)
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
    match query_rows(db, sql).await.as_slice() {
        [row] => match row.as_slice() {
            [Value::Int(n)] => *n,
            other => panic!("{sql:?}: expected one INT column, got {other:?}"),
        },
        other => panic!("{sql:?}: expected exactly one row, got {other:?}"),
    }
}

async fn scalar_int_in_tx(db: &Database, tx: &Transaction, sql: &str) -> i64 {
    match db.execute_in_tx(sql, tx).await {
        Ok(SqlOutcome::Rows { rows, .. }) => match rows.as_slice() {
            [row] => match row.as_slice() {
                [Value::Int(n)] => *n,
                other => panic!("{sql:?}: expected one INT column in tx, got {other:?}"),
            },
            other => panic!("{sql:?}: expected exactly one row in tx, got {other:?}"),
        },
        other => panic!("{sql:?}: expected Rows in tx, got {other:?}"),
    }
}

async fn create_counter(db: &Database) {
    exec_ok(db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    exec_ok(db, "INSERT INTO t VALUES (1, 0)").await;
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

/// R5/S9：默认 RepeatableRead 并发 auto-commit 同行自增串行等价——10 轮重置
/// 后 `tokio::join!` 两条自增，每轮两条都成功、终值 2、`SELECT` 恰一行。
#[tokio::test]
async fn default_auto_commit_increments_are_serial() {
    let dir = TempDir::new().unwrap();
    let db = Database::open(&db_path(&dir, "increments.db"))
        .await
        .unwrap();
    create_counter(&db).await;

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
            "round {round}: both increments must land in serial order, one visible row"
        );
    }
}

/// R5/S10：默认 RepeatableRead 并发同主键 INSERT——10 轮每轮恰一条成功、
/// 另一条 `Duplicate key`（无 SQLSTATE），每键恰一行、无重复可见行。
#[tokio::test]
async fn default_auto_commit_duplicate_insert_keeps_one_row() {
    let dir = TempDir::new().unwrap();
    let db = Database::open(&db_path(&dir, "duplicates.db"))
        .await
        .unwrap();
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;

    for round in 0..10 {
        let key = round + 1;
        let sql = format!("INSERT INTO t VALUES ({key}, {round})");
        let (first, second) = tokio::join!(db.execute_sql(&sql), db.execute_sql(&sql));
        let results = [first, second];
        let successes = results.iter().filter(|result| result.is_ok()).count();
        assert_eq!(
            successes, 1,
            "round {round}: exactly one concurrent same-key insert must succeed, got {results:?}"
        );
        let error = results
            .into_iter()
            .find_map(|result| result.err())
            .expect("the losing insert must return an error");
        assert!(
            error.message.contains("Duplicate key"),
            "round {round}: duplicate key must keep its existing message, got {error:?}"
        );
        assert_eq!(
            error.sqlstate, None,
            "round {round}: Duplicate key carries no SQLSTATE, got {error:?}"
        );
        let count = query_rows(&db, "SELECT id FROM t").await.len();
        assert_eq!(
            count,
            (round + 1) as usize,
            "round {round}: each committed key must yield exactly one visible row"
        );
    }

    let all = query_rows(&db, "SELECT id FROM t ORDER BY id").await;
    assert_eq!(
        all,
        (1..=10)
            .map(|key| vec![Value::Int(key)])
            .collect::<Vec<_>>(),
        "all ten keys must be visible exactly once each"
    );
    for key in 1..=10 {
        let rows = query_rows(&db, &format!("SELECT id FROM t WHERE id = {key}")).await;
        assert_eq!(
            rows.len(),
            1,
            "key {key} must have exactly one visible row, got {rows:?}"
        );
    }
}

/// R5/R7/S14：ReadCommitted 并发 auto-commit 同行自增同样串行等价（无
/// 40001），且既有语句视图跨语句可见新提交、不受影响。
#[tokio::test]
async fn read_committed_auto_commit_writes_are_serial() {
    let dir = TempDir::new().unwrap();
    let db = Database::open_with_isolation(
        &db_path(&dir, "read_committed.db"),
        IsolationLevel::ReadCommitted,
    )
    .await
    .unwrap();
    create_counter(&db).await;

    for round in 0..10 {
        exec_ok(&db, "UPDATE t SET n = 0 WHERE id = 1").await;
        let (first, second) = tokio::join!(
            db.execute_sql("UPDATE t SET n = n + 1 WHERE id = 1"),
            db.execute_sql("UPDATE t SET n = n + 1 WHERE id = 1"),
        );
        assert!(
            first.is_ok(),
            "round {round}: first RC auto-commit increment failed: {first:?}"
        );
        assert!(
            second.is_ok(),
            "round {round}: second RC auto-commit increment failed: {second:?}"
        );
        assert_eq!(
            query_rows(&db, "SELECT id, n FROM t").await,
            vec![vec![Value::Int(1), Value::Int(2)]],
            "round {round}: RC increments must land in serial order, one visible row"
        );
    }

    // 既有 RC 合同：显式事务与 auto-commit 语句视图跨语句可见新提交。
    let reader = db.begin().await.unwrap();
    assert_eq!(
        scalar_int_in_tx(&db, &reader, "SELECT n FROM t WHERE id = 1").await,
        2
    );
    exec_ok(&db, "UPDATE t SET n = 7 WHERE id = 1").await;
    assert_eq!(
        scalar_int_in_tx(&db, &reader, "SELECT n FROM t WHERE id = 1").await,
        7,
        "ReadCommitted explicit transaction must see a commit after its previous statement"
    );
    assert_eq!(
        scalar_int(&db, "SELECT n FROM t WHERE id = 1").await,
        7,
        "ReadCommitted auto-commit statement view must see the committed value"
    );
    db.rollback(reader).await.unwrap();

    exec_ok(&db, "UPDATE t SET n = 8 WHERE id = 1").await;
    assert_eq!(
        scalar_int(&db, "SELECT n FROM t WHERE id = 1").await,
        8,
        "ReadCommitted auto-commit statement view must see each new commit"
    );
}

/// R5/S11：两个独立主库（默认 RR）共享同一附加库时，经真实路由入口并发
/// auto-commit 更新附加表 10 轮串行等价（终值 2、恰一行、无残闸）。
#[tokio::test]
async fn routed_auto_commit_writes_are_serial() {
    let dir = TempDir::new().unwrap();
    let main1 = Database::open(&db_path(&dir, "main1.db")).await.unwrap();
    let main2 = Database::open(&db_path(&dir, "main2.db")).await.unwrap();
    let attached = Arc::new(Database::open(&db_path(&dir, "attached.db")).await.unwrap());
    exec_ok(&main1, "CREATE TABLE m (id INT PRIMARY KEY)").await;
    exec_ok(&main2, "CREATE TABLE m (id INT PRIMARY KEY)").await;
    exec_ok(&attached, "CREATE TABLE u (id INT PRIMARY KEY, n INT)").await;
    exec_ok(&attached, "INSERT INTO u VALUES (1, 0)").await;

    let mut dbs1 = HashMap::new();
    dbs1.insert("o".to_string(), attached.clone());
    let route1 = AttachRoute::new(dbs1);
    let mut dbs2 = HashMap::new();
    dbs2.insert("o".to_string(), attached.clone());
    let route2 = AttachRoute::new(dbs2);

    for round in 0..10 {
        exec_ok(&attached, "UPDATE u SET n = 0 WHERE id = 1").await;
        let (first, second) = tokio::join!(
            async {
                let (plan, routed) =
                    routed_plan(&main1, &route1, "UPDATE o.u SET n = n + 1 WHERE id = 1").await;
                execute_stage_routed(&main1, plan, &routed).await
            },
            async {
                let (plan, routed) =
                    routed_plan(&main2, &route2, "UPDATE o.u SET n = n + 1 WHERE id = 1").await;
                execute_stage_routed(&main2, plan, &routed).await
            },
        );
        assert!(
            first.is_ok(),
            "round {round}: first routed auto-commit write failed: {first:?}"
        );
        assert!(
            second.is_ok(),
            "round {round}: second routed auto-commit write failed: {second:?}"
        );
        assert_eq!(
            query_rows(&attached, "SELECT id, n FROM u").await,
            vec![vec![Value::Int(1), Value::Int(2)]],
            "round {round}: routed increments must land in serial order, one visible row"
        );
    }

    // 语句完成后两库与附加库均无残闸。
    exec_ok(&main1, "INSERT INTO m VALUES (1)").await;
    exec_ok(&main2, "INSERT INTO m VALUES (1)").await;
    exec_ok(&attached, "INSERT INTO u VALUES (2, 20)").await;
}

/// R4/R5/S11、S12：默认 RR 零预算库中，auto-commit CALL 写语句持闸门期间，
/// 同句柄第二条 auto-commit 写立即 `DatabaseLocked`（无 SQLSTATE）；放行后
/// 重试成功且两写都落地。
#[tokio::test]
async fn default_auto_commit_writes_exclude_each_other() {
    let dir = TempDir::new().unwrap();
    let db = Database::open_with_lock_wait(
        &db_path(&dir, "call_gate.db"),
        IsolationLevel::RepeatableRead,
        None,
        Some(Duration::ZERO),
    )
    .await
    .unwrap();
    create_counter(&db).await;

    let landed = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let handler: OperationHandler = {
        let landed = landed.clone();
        let release = release.clone();
        Arc::new(move |ctx: OperationContext, _args: Vec<Value>| {
            let landed = landed.clone();
            let release = release.clone();
            Box::pin(async move {
                ctx.write_row("t", vec![Value::Int(2), Value::Int(20)])
                    .await?;
                landed.notify_one();
                release.notified().await;
                Ok(())
            })
        })
    };
    db.register_operation("hold_gate", 0, handler)
        .expect("register");

    let call_db = db.clone();
    let call_handle = tokio::spawn(async move { call_db.execute_sql("CALL hold_gate()").await });
    tokio::time::timeout(Duration::from_secs(10), landed.notified())
        .await
        .expect("CALL handler must reach the post-write control point in time");

    let blocked = db
        .execute_sql("INSERT INTO t VALUES (3, 30)")
        .await
        .expect_err("a second auto-commit write must time out while CALL holds the gate");
    assert!(
        blocked.message.contains("database is locked"),
        "gate timeout must keep the DatabaseLocked text, got {blocked:?}"
    );
    assert_eq!(
        blocked.sqlstate, None,
        "DatabaseLocked carries no SQLSTATE, got {blocked:?}"
    );

    release.notify_one();
    let call_outcome = tokio::time::timeout(Duration::from_secs(10), call_handle)
        .await
        .expect("CALL task must complete after release")
        .expect("CALL task must not panic")
        .unwrap_or_else(|error| panic!("CALL must succeed after release: {error:?}"));
    match call_outcome {
        SqlOutcome::AffectedRows(count) => assert_eq!(count, 1, "CALL must write one row"),
        other => panic!("CALL must return AffectedRows, got {other:?}"),
    }

    exec_ok(&db, "INSERT INTO t VALUES (3, 30)").await;
    assert_eq!(
        query_rows(&db, "SELECT id, n FROM t ORDER BY id").await,
        vec![
            vec![Value::Int(1), Value::Int(0)],
            vec![Value::Int(2), Value::Int(20)],
            vec![Value::Int(3), Value::Int(30)],
        ],
        "both the CALL write and the retried insert must land"
    );
}

/// R4/R5/S12：默认 RR 零预算库中显式事务持写闸门时 auto-commit 写返回
/// `DatabaseLocked`（无 SQLSTATE），tx 提交释放后可重试并读回提交值。
#[tokio::test]
async fn default_auto_commit_write_times_out_behind_explicit_tx() {
    let dir = TempDir::new().unwrap();
    let db = Database::open_with_lock_wait(
        &db_path(&dir, "explicit_gate.db"),
        IsolationLevel::RepeatableRead,
        None,
        Some(Duration::ZERO),
    )
    .await
    .unwrap();
    create_counter(&db).await;

    let tx1 = db.begin().await.unwrap();
    db.execute_in_tx("UPDATE t SET n = 10 WHERE id = 1", &tx1)
        .await
        .expect("tx1 first write must succeed and hold the gate");

    let blocked = db
        .execute_sql("INSERT INTO t VALUES (2, 20)")
        .await
        .expect_err("auto-commit write must time out while the explicit tx holds the gate");
    assert!(
        blocked.message.contains("database is locked"),
        "gate timeout must keep the DatabaseLocked text, got {blocked:?}"
    );
    assert_eq!(
        blocked.sqlstate, None,
        "DatabaseLocked carries no SQLSTATE, got {blocked:?}"
    );

    db.commit(tx1)
        .await
        .expect("tx1 commit must release the gate");
    exec_ok(&db, "INSERT INTO t VALUES (2, 20)").await;
    assert_eq!(
        scalar_int(&db, "SELECT n FROM t WHERE id = 1").await,
        10,
        "the committed tx1 value must be readable after release"
    );
    assert_eq!(
        query_rows(&db, "SELECT id, n FROM t ORDER BY id").await,
        vec![
            vec![Value::Int(1), Value::Int(10)],
            vec![Value::Int(2), Value::Int(20)],
        ]
    );
}
