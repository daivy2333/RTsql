//! MS70 Iteration 000（T1 / ISS90）：WAL 写盘失败分类、粘性 fail-stop 与
//! 单文件提交确认合同。
//!
//! 断言只观察真实入口：`Database::commit`/`execute_sql`/`begin` 的返回
//! 错误分类与文案片段、运行期查询结果、活跃集/`tx_versions` 账面、WAL
//! 记录、崩溃重开与完整性检查。

use rtsql::database::{CommitOutcome, Database, OperationContext, OperationHandler};
use rtsql::parser::parse_sql;
use rtsql::pipeline::{
    execute_stage_in_tx_routed, execute_stage_routed, plan_stage_routed, AttachRoute, RoutedTables,
};
use rtsql::storage::integrity::check_integrity;
use rtsql::storage::{IoFailPoint, StorageError};
use rtsql::transaction::group_window::{arm_group_prepare_window, GroupWindowGate};
use rtsql::transaction::{Transaction, TransactionSession};
use rtsql::wal::{WalReader, WalRecord};
use rtsql::{PhysicalPlan, SqlOutcome, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;

async fn ok(db: &Database, sql: &str) {
    if let Err(e) = db.execute_sql(sql).await {
        panic!("{sql} must succeed: {}", e.message);
    }
}

async fn exec_tx_ok(db: &Database, sql: &str, tx: &Transaction) {
    if let Err(e) = db.execute_in_tx(sql, tx).await {
        panic!("{sql} in tx must succeed: {}", e.message);
    }
}

async fn rows(db: &Database, sql: &str) -> Vec<Vec<Value>> {
    match db.execute_sql(sql).await {
        Ok(SqlOutcome::Rows { rows, .. }) => rows,
        other => panic!("{sql} must return rows: {other:?}"),
    }
}

fn wal_records(db_path: &Path) -> Vec<WalRecord> {
    let wal_path = db_path.with_extension("wal");
    if !wal_path.exists() {
        return Vec::new();
    }
    let mut reader = WalReader::open(&wal_path).unwrap();
    reader.read_all().unwrap()
}

async fn crash(db: Database) {
    let error = db
        .wal_buffer
        .as_ref()
        .expect("read-write session has a WAL buffer")
        .shutdown()
        .await
        .expect_err("shutdown after an injected WAL failure must report the sticky error");
    assert!(
        error.to_string().contains("injected"),
        "crash shutdown must surface the injected failure, got {error}"
    );
    drop(db);
}

async fn assert_check_clean(db: &Database) {
    let report = check_integrity(&db.buffer_pool, &db.table_manager)
        .await
        .expect("check_integrity must complete");
    assert_eq!(
        report.error_count(),
        0,
        "no error-level findings after recovery: {report:?}"
    );
}

fn fixture() -> (TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("commit_failure.db");
    (dir, path)
}

async fn group_fixture() -> (TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let main_path = dir.path().join("main.db");
    let other_path = dir.path().join("other.db");
    {
        let main = Database::open(&main_path).await.unwrap();
        ok(&main, "CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)").await;
        ok(&main, "CREATE TABLE seed (id INT PRIMARY KEY)").await;
        ok(&main, "INSERT INTO seed VALUES (1)").await;
        main.checkpoint().await.unwrap();
        main.close().await.unwrap();
        let other = Database::open(&other_path).await.unwrap();
        ok(&other, "CREATE TABLE u (id INT PRIMARY KEY, tag VARCHAR)").await;
        ok(&other, "CREATE TABLE seed (id INT PRIMARY KEY)").await;
        ok(&other, "INSERT INTO seed VALUES (1)").await;
        other.checkpoint().await.unwrap();
        other.close().await.unwrap();
    }
    (dir, main_path, other_path)
}

fn route_for(other: &Arc<Database>) -> AttachRoute {
    let mut dbs = HashMap::new();
    dbs.insert("o".to_string(), other.clone());
    AttachRoute::new(dbs)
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

async fn wait_reached(gate: &GroupWindowGate) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !gate.reached() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("window must be reached within 5 seconds");
}

fn write_handler(table: &'static str) -> OperationHandler {
    Arc::new(move |ctx: OperationContext, args: Vec<Value>| {
        Box::pin(async move {
            ctx.write_row(table, vec![args[0].clone(), args[1].clone()])
                .await
        })
    })
}

/// 单文件显式提交：WAL fsync 失败返回错误，不标 committed，运行期不可见，
/// 活跃集/`tx_versions` 无残留，WAL 无 `CommitTxn`；崩溃重开后不存在且完整。
#[tokio::test]
async fn single_file_commit_wal_fsync_failure_reports_error_and_not_committed() {
    let (_dir, path) = fixture();
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
        ok(&db, "INSERT INTO t VALUES (1, 10)").await;
        db.checkpoint().await.unwrap();

        let tx = db.begin().await.unwrap();
        let tx_id = tx.id();
        exec_tx_ok(&db, "INSERT INTO t VALUES (2, 20)", &tx).await;

        db.arm_io_failure(IoFailPoint::WalFsync);
        let err = db
            .commit(tx)
            .await
            .expect_err("a WAL fsync failure must fail single-file commit");
        assert!(
            err.to_string().contains("injected io failure (wal fsync)"),
            "commit error must surface the injected WAL failure: {err}"
        );

        assert_eq!(
            rows(&db, "SELECT id FROM t ORDER BY id").await,
            vec![vec![Value::Int(1)]],
            "the failed transaction row must not be visible in-session"
        );
        assert!(
            db.transaction_manager.active_transactions().await.is_empty(),
            "known failure cleanup must remove the tx from the active set"
        );
        assert!(
            db.transaction_manager.get_tx_versions(tx_id).await.is_empty(),
            "known failure cleanup must clear tx_versions"
        );
        let records = wal_records(&path);
        assert!(
            !records.iter().any(|record| matches!(
                record,
                WalRecord::CommitTxn { tx_id: id, .. } | WalRecord::Commit { tx_id: id, .. }
                    if *id == tx_id
            )),
            "failed commit must not append CommitTxn for tx {tx_id}: {records:?}"
        );
        assert!(
            !records.iter().any(|record| matches!(
                record,
                WalRecord::AbortTxn { tx_id: id } if *id == tx_id
            )),
            "known failure cleanup must not rely on writing AbortTxn: {records:?}"
        );

        crash(db).await;
    }

    let db = Database::open(&path).await.unwrap();
    assert_eq!(
        rows(&db, "SELECT id FROM t ORDER BY id").await,
        vec![vec![Value::Int(1)]],
        "the failed row must stay absent after crash recovery"
    );
    assert_check_clean(&db).await;
    db.close().await.unwrap();
}

/// auto-commit 写语句：WAL fsync 失败返回 Err（含注入片段），后续写/提交
/// 按 fail-stop 拒绝，崩溃重开后无该行且完整性干净。
#[tokio::test]
async fn auto_commit_write_wal_fsync_failure_reports_error_and_not_committed() {
    let (_dir, path) = fixture();
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
        db.checkpoint().await.unwrap();

        db.arm_io_failure(IoFailPoint::WalFsync);
        let err = db
            .execute_sql("INSERT INTO t VALUES (2, 20)")
            .await
            .expect_err("auto-commit write must fail on WAL fsync failure");
        assert!(
            err.message.contains("injected io failure (wal fsync)"),
            "auto-commit error must surface the injected failure: {}",
            err.message
        );
        assert_eq!(err.sqlstate, None);

        let later = db
            .execute_sql("INSERT INTO t VALUES (3, 30)")
            .await
            .expect_err("fail-stop must reject later write statements");
        assert!(
            later
                .message
                .contains("injected io failure (wal fsync)"),
            "later write must report the sticky WAL failure: {}",
            later.message
        );
        assert_eq!(
            rows(&db, "SELECT id FROM t ORDER BY id").await,
            Vec::<Vec<Value>>::new(),
            "no failed row may be visible in-session"
        );
        assert!(
            db.transaction_manager.active_transactions().await.is_empty(),
            "failed auto-commit must not leave an active transaction"
        );

        crash(db).await;
    }

    let db = Database::open(&path).await.unwrap();
    assert_eq!(
        rows(&db, "SELECT id FROM t ORDER BY id").await,
        Vec::<Vec<Value>>::new(),
        "the failed auto-commit row must stay absent after crash recovery"
    );
    assert_check_clean(&db).await;
    db.close().await.unwrap();
}

/// WAL 失败粘性：第二次提交与后续写语句都返回粘性错误且不标 committed。
#[tokio::test]
async fn wal_failure_is_sticky_and_fail_stops_later_commits() {
    let (_dir, path) = fixture();
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
        db.checkpoint().await.unwrap();

        let tx1 = db.begin().await.unwrap();
        exec_tx_ok(&db, "INSERT INTO t VALUES (1, 10)", &tx1).await;
        // 第二个事务（尚未写入——不取写闸门）用于验证首次失败后第二次
        // `commit` 仍返回粘性错误且不标 committed。
        let tx2 = db.begin().await.unwrap();
        let tx2_id = tx2.id();

        db.arm_io_failure(IoFailPoint::WalFsync);
        let first = db
            .commit(tx1)
            .await
            .expect_err("first commit must fail on the injected WAL fsync");
        assert!(
            first.to_string().contains("injected io failure (wal fsync)"),
            "first commit error must surface the injected failure: {first}"
        );

        let second = db
            .commit(tx2)
            .await
            .expect_err("second commit must fail under the sticky WAL failure");
        assert!(
            second.to_string().contains("injected io failure (wal fsync)"),
            "second commit must observe the sticky first error: {second}"
        );
        assert!(
            !db.transaction_manager
                .active_transactions()
                .await
                .contains(&tx2_id),
            "a failed commit must not leave tx2 active or mark it committed"
        );
        assert!(
            db.transaction_manager.active_transactions().await.is_empty(),
            "known-failure cleanup must clear both transactions"
        );

        let begin_err = match db.begin().await {
            Ok(_) => panic!("begin must reject after WAL sticky failure"),
            Err(e) => e,
        };
        assert!(
            begin_err
                .to_string()
                .contains("injected io failure (wal fsync)"),
            "begin must report the sticky WAL failure: {begin_err}"
        );
        let write_err = db
            .execute_sql("INSERT INTO t VALUES (3, 30)")
            .await
            .expect_err("writes must reject after WAL sticky failure");
        assert!(
            write_err
                .message
                .contains("injected io failure (wal fsync)"),
            "write entry must report the sticky WAL failure: {}",
            write_err.message
        );

        assert_eq!(
            rows(&db, "SELECT id FROM t ORDER BY id").await,
            Vec::<Vec<Value>>::new(),
            "neither failed transaction may be visible"
        );

        crash(db).await;
    }

    let db = Database::open(&path).await.unwrap();
    assert_eq!(
        rows(&db, "SELECT id FROM t ORDER BY id").await,
        Vec::<Vec<Value>>::new(),
        "recovered state must not contain the failed transactions"
    );
    assert_check_clean(&db).await;
    db.close().await.unwrap();
}

/// 未知写盘结果：`Database::commit` 返回 `StorageError::CommitOutcomeUnknown`，
/// 不 abort/不写 `AbortTxn`/不清理版本/不截断 WAL；重开按既有恢复分类判定。
#[tokio::test]
async fn commit_outcome_unknown_classification_does_not_abort() {
    let (_dir, path) = fixture();
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
        db.checkpoint().await.unwrap();

        let tx = db.begin().await.unwrap();
        let tx_id = tx.id();
        exec_tx_ok(&db, "INSERT INTO t VALUES (1, 10)", &tx).await;

        db.arm_io_failure(IoFailPoint::WalOutcomeUnknown);
        let err = db
            .commit(tx)
            .await
            .expect_err("an unknown WAL outcome must fail the commit");
        match &err {
            StorageError::CommitOutcomeUnknown {
                tx_id: id,
                detail,
            } => {
                assert_eq!(*id, tx_id, "error must name the committing transaction");
                assert!(
                    detail.contains("unknown") || detail.contains("injected"),
                    "detail must name the unknown result: {detail}"
                );
            }
            other => panic!("expected StorageError::CommitOutcomeUnknown, got {other:?}"),
        }
        assert!(
            err.to_string().starts_with("commit outcome unknown:"),
            "Display prefix must be `commit outcome unknown:`: {err}"
        );
        assert_eq!(err.sqlstate(), None);

        assert!(
            db.transaction_manager
                .active_transactions()
                .await
                .contains(&tx_id),
            "unknown outcome must not abort or remove the transaction"
        );
        assert!(
            !db.transaction_manager.get_tx_versions(tx_id).await.is_empty(),
            "unknown outcome must not clean the transaction versions"
        );
        let records = wal_records(&path);
        assert!(
            !records.iter().any(|record| matches!(
                record,
                WalRecord::AbortTxn { tx_id: id } if *id == tx_id
            )),
            "unknown outcome must not write AbortTxn: {records:?}"
        );
        assert!(
            !records.iter().any(|record| matches!(
                record,
                WalRecord::CommitTxn { tx_id: id, .. } if *id == tx_id
            )),
            "the injected unknown batch must not persist CommitTxn: {records:?}"
        );

        let wal_path = path.with_extension("wal");
        let wal_len_before = std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);
        let checkpoint_err = db
            .checkpoint()
            .await
            .expect_err("checkpoint must refuse while commit outcome is unknown");
        assert!(
            checkpoint_err.to_string().contains("checkpoint refused"),
            "checkpoint refusal must name the unresolved commit state: {checkpoint_err}"
        );
        assert_eq!(
            std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0),
            wal_len_before,
            "refused checkpoint must not truncate or rewrite the WAL"
        );

        crash(db).await;
    }

    let db = Database::open(&path).await.unwrap();
    assert_eq!(
        rows(&db, "SELECT id FROM t ORDER BY id").await,
        Vec::<Vec<Value>>::new(),
        "no CommitTxn persisted means recovery must not promote the row"
    );
    assert_check_clean(&db).await;
    db.close().await.unwrap();
}

/// 粘性 WAL 失败后 `Database::begin` 拒绝；读语句仍可继续。
#[tokio::test]
async fn database_begin_rejects_when_wal_failed() {
    let (_dir, path) = fixture();
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
        ok(&db, "INSERT INTO t VALUES (0, 0)").await;
        db.checkpoint().await.unwrap();

        db.arm_io_failure(IoFailPoint::WalFsync);
        let write_err = db
            .execute_sql("INSERT INTO t VALUES (1, 10)")
            .await
            .expect_err("write must fail on the injected WAL fsync");
        assert!(
            write_err
                .message
                .contains("injected io failure (wal fsync)"),
            "write error must surface the injected failure: {}",
            write_err.message
        );

        assert_eq!(
            rows(&db, "SELECT id FROM t ORDER BY id").await,
            vec![vec![Value::Int(0)]],
            "read statements must keep working after a WAL failure"
        );
        let begin_err = match db.begin().await {
            Ok(_) => panic!("begin must reject after WAL sticky failure"),
            Err(e) => e,
        };
        assert!(
            begin_err
                .to_string()
                .contains("injected io failure (wal fsync)"),
            "begin must report the sticky WAL failure: {begin_err}"
        );

        crash(db).await;
    }

    let db = Database::open(&path).await.unwrap();
    assert_eq!(
        rows(&db, "SELECT id FROM t ORDER BY id").await,
        vec![vec![Value::Int(0)]],
        "only the committed seed row may survive"
    );
    assert_check_clean(&db).await;
    db.close().await.unwrap();
}

/// 组提交决议已持久、参与者本地提交批失败：`main.commit` 返回
/// `Ok(CommittedLocalPending)`（不误报未提交），失败成员 `close` 返回错误
/// 且不截断 WAL/位点，重开失败成员经主库决议补提交行可见。
#[tokio::test]
async fn group_commit_participant_wal_failure_reports_local_pending() {
    let (_dir, main_path, other_path) = group_fixture().await;
    let main_tx;
    let part_tx;
    {
        let main = Database::open(&main_path).await.unwrap();
        let other = Arc::new(Database::open(&other_path).await.unwrap());
        let route = route_for(&other);
        let tx = main.begin().await.unwrap();
        main_tx = tx.id();
        let (plan, routed) = routed_plan(&main, &route, "INSERT INTO t VALUES (3, 'c')").await;
        execute_stage_in_tx_routed(&main, plan, main_tx, &routed)
            .await
            .expect("main insert in tx");
        let (plan, routed) = routed_plan(&main, &route, "INSERT INTO o.u VALUES (5, 'z')").await;
        execute_stage_in_tx_routed(&main, plan, main_tx, &routed)
            .await
            .expect("attached insert in tx");
        part_tx = other
            .transaction_manager
            .active_transactions()
            .await
            .into_iter()
            .next()
            .expect("participant tx active");

        let gate = arm_group_prepare_window(&main_path);
        let commit_db = Arc::new(main.clone());
        let handle = tokio::spawn(async move { commit_db.commit(tx).await });
        wait_reached(&gate).await;
        other.arm_io_failure(IoFailPoint::WalFsync);
        gate.release();

        let outcome = handle
            .await
            .unwrap()
            .expect("group decision persisted must yield a structured outcome");
        match outcome {
            CommitOutcome::CommittedLocalPending { unresolved_tx_ids } => {
                assert!(
                    unresolved_tx_ids.contains(&part_tx),
                    "pending outcome must list failed participant tx {part_tx}: {unresolved_tx_ids:?}"
                );
                assert_eq!(
                    unresolved_tx_ids,
                    vec![part_tx],
                    "only the failed participant may remain unresolved: {unresolved_tx_ids:?}"
                );
            }
            other => panic!("expected CommittedLocalPending, got {other:?}"),
        }
        assert!(
            !main
                .transaction_manager
                .active_transactions()
                .await
                .contains(&main_tx),
            "the primary transaction must have converged locally"
        );
        assert!(
            !wal_records(&other_path).iter().any(|record| matches!(
                record,
                WalRecord::CommitTxn { tx_id, .. } if *tx_id == part_tx
            )),
            "the failed member's commit batch must be absent from its WAL"
        );

        let wal_path = other_path.with_extension("wal");
        let site_path = other_path.with_extension("checkpoint");
        let wal_len_before = std::fs::metadata(&wal_path).unwrap().len();
        let site_before = std::fs::read(&site_path).unwrap();
        let close_err = other
            .close()
            .await
            .expect_err("failed participant close must report the pending group");
        assert!(
            matches!(
                close_err,
                StorageError::PendingTransactionGroups { .. } | StorageError::CloseFailed { .. }
            ),
            "unexpected close error: {close_err:?}"
        );
        assert_eq!(
            std::fs::metadata(&wal_path).unwrap().len(),
            wal_len_before,
            "close with a pending group must not truncate the participant WAL"
        );
        assert_eq!(
            std::fs::read(&site_path).unwrap(),
            site_before,
            "close with a pending group must not move the checkpoint site"
        );
        drop(route);
        drop(other);
        main.wal_buffer
            .as_ref()
            .unwrap()
            .shutdown()
            .await
            .expect("healthy main WAL shutdown must succeed");
        drop(main);
    }

    // 重开失败参与者：主库决议在 WAL 中，恢复补提交行可见。
    let other = Database::open(&other_path).await.unwrap();
    assert_eq!(
        rows(&other, "SELECT id, tag FROM u ORDER BY id").await,
        vec![vec![Value::Int(5), Value::String("z".to_string())]],
        "participant-only reopen must promote the row via the primary decision"
    );
    assert_check_clean(&other).await;
    other.close().await.unwrap();
}

/// 主库 `GroupDecision` 写盘结果未知：不 unwind/不中止任何成员、保留未决
/// 组登记，commit 返回 `StorageError::CommitOutcomeUnknown`；重开按 WAL 判定。
#[tokio::test]
async fn group_decision_unknown_does_not_unwind_members() {
    let (_dir, main_path, other_path) = group_fixture().await;
    let main_tx;
    let part_tx;
    {
        let main = Database::open(&main_path).await.unwrap();
        let other = Arc::new(Database::open(&other_path).await.unwrap());
        let route = route_for(&other);
        let tx = main.begin().await.unwrap();
        main_tx = tx.id();
        let (plan, routed) = routed_plan(&main, &route, "INSERT INTO t VALUES (3, 'c')").await;
        execute_stage_in_tx_routed(&main, plan, main_tx, &routed)
            .await
            .expect("main insert in tx");
        let (plan, routed) = routed_plan(&main, &route, "INSERT INTO o.u VALUES (5, 'z')").await;
        execute_stage_in_tx_routed(&main, plan, main_tx, &routed)
            .await
            .expect("attached insert in tx");
        part_tx = other
            .transaction_manager
            .active_transactions()
            .await
            .into_iter()
            .next()
            .expect("participant tx active");

        let gate = arm_group_prepare_window(&main_path);
        let commit_db = Arc::new(main.clone());
        let handle = tokio::spawn(async move { commit_db.commit(tx).await });
        wait_reached(&gate).await;
        main.arm_io_failure(IoFailPoint::WalOutcomeUnknown);
        gate.release();

        let err = handle
            .await
            .unwrap()
            .expect_err("unknown decision outcome must fail the commit");
        match &err {
            StorageError::CommitOutcomeUnknown { tx_id, .. } => {
                assert_eq!(*tx_id, main_tx, "error must name the primary transaction");
            }
            other => panic!("expected CommitOutcomeUnknown, got {other:?}"),
        }
        assert_eq!(err.sqlstate(), None);
        assert!(
            err.to_string().starts_with("commit outcome unknown:"),
            "Display prefix must be `commit outcome unknown:`: {err}"
        );

        // 成员不被中止：活跃集/版本保留、无 AbortTxn、无持久化决议。
        assert!(main
            .transaction_manager
            .active_transactions()
            .await
            .contains(&main_tx));
        assert!(other
            .transaction_manager
            .active_transactions()
            .await
            .contains(&part_tx));
        assert!(!main
            .transaction_manager
            .get_tx_versions(main_tx)
            .await
            .is_empty());
        assert!(!other
            .transaction_manager
            .get_tx_versions(part_tx)
            .await
            .is_empty());
        for path in [&main_path, &other_path] {
            let records = wal_records(path);
            assert!(
                !records.iter().any(|record| matches!(
                    record,
                    WalRecord::AbortTxn { tx_id } if *tx_id == main_tx || *tx_id == part_tx
                )),
                "unknown decision must not write AbortTxn: {records:?}"
            );
            assert!(
                !records
                    .iter()
                    .any(|record| matches!(record, WalRecord::GroupDecision { .. })),
                "unknown decision batch must not persist a decision: {records:?}"
            );
        }

        let wal_path = main_path.with_extension("wal");
        let wal_len_before = std::fs::metadata(&wal_path).unwrap().len();
        let cp_err = main
            .checkpoint()
            .await
            .expect_err("a retained pending group must block checkpoint");
        assert!(
            matches!(cp_err, StorageError::PendingTransactionGroups { .. }),
            "expected PendingTransactionGroups, got {cp_err:?}"
        );
        assert_eq!(
            std::fs::metadata(&wal_path).unwrap().len(),
            wal_len_before,
            "refused checkpoint must leave the primary WAL unchanged"
        );

        let main_shutdown = main
            .wal_buffer
            .as_ref()
            .unwrap()
            .shutdown()
            .await
            .expect_err("sticky unknown decision outcome must surface through shutdown");
        assert!(
            main_shutdown.to_string().contains("injected"),
            "main shutdown must report the injected unknown outcome: {main_shutdown}"
        );
        other
            .wal_buffer
            .as_ref()
            .unwrap()
            .shutdown()
            .await
            .expect("healthy primary-side participant WAL shutdown must succeed");
        drop(route);
        drop(other);
        drop(main);
    }

    // 无决议持久化：重开恢复按未提交处理，不把未知写成确定成功。
    let main = Database::open(&main_path).await.unwrap();
    assert_eq!(
        rows(&main, "SELECT id FROM t").await,
        Vec::<Vec<Value>>::new(),
        "main row must not be promoted without a durable decision"
    );
    assert_check_clean(&main).await;
    let other = Database::open(&other_path).await.unwrap();
    assert_eq!(
        rows(&other, "SELECT id, tag FROM u ORDER BY id").await,
        Vec::<Vec<Value>>::new(),
        "participant row must not be promoted without a durable decision"
    );
    assert_check_clean(&other).await;
    main.close().await.unwrap();
    other.close().await.unwrap();
}

/// 会话与 SQL/CLI 消费端对 `CommittedLocalPending` 的显式结果：
/// `TransactionSession::commit` 返回 `Ok(CommittedLocalPending)`；pipeline
/// 提交调用点返回 `SqlError` 前缀 `commit committed; local convergence pending:`
/// 且无 SQLSTATE（CLI 事务提交错误经同一 `StatementFailure::Sql` 路径）。
#[tokio::test]
async fn session_and_cli_report_local_pending_error() {
    // 会话面：显式事务组提交，参与者 CommitTxn 批失败。
    {
        let (_dir, main_path, other_path) = group_fixture().await;
        let main = Database::open(&main_path).await.unwrap();
        let other = Arc::new(Database::open(&other_path).await.unwrap());
        let route = route_for(&other);
        let mut session = TransactionSession::new();
        session.begin(&main).await.expect("session begin");
        let tx_id = session.tx().expect("session tx").id();
        let (plan, routed) = routed_plan(&main, &route, "INSERT INTO o.u VALUES (5, 'z')").await;
        execute_stage_in_tx_routed(&main, plan, tx_id, &routed)
            .await
            .expect("attached insert in session tx");
        let part_tx = other
            .transaction_manager
            .active_transactions()
            .await
            .into_iter()
            .next()
            .expect("participant tx active");

        let gate = arm_group_prepare_window(&main_path);
        let main_clone = main.clone();
        let handle = tokio::spawn(async move {
            let mut session = session;
            session.commit(&main_clone).await
        });
        wait_reached(&gate).await;
        other.arm_io_failure(IoFailPoint::WalFsync);
        gate.release();

        let outcome = handle
            .await
            .unwrap()
            .expect("session commit must return a structured outcome");
        match outcome {
            CommitOutcome::CommittedLocalPending { unresolved_tx_ids } => assert!(
                unresolved_tx_ids.contains(&part_tx),
                "session pending outcome must list the failed participant: {unresolved_tx_ids:?}"
            ),
            other => panic!("expected CommittedLocalPending, got {other:?}"),
        }
        drop(route);
        let other_shutdown = other
            .wal_buffer
            .as_ref()
            .unwrap()
            .shutdown()
            .await
            .expect_err("failed participant WAL shutdown must report the injected failure");
        assert!(
            other_shutdown.to_string().contains("injected"),
            "participant shutdown must surface its sticky failure: {other_shutdown}"
        );
        main.wal_buffer
            .as_ref()
            .unwrap()
            .shutdown()
            .await
            .expect("healthy main shutdown must succeed");
    }

    // SQL/CLI 消费面：auto-commit CALL 组提交参与者失败 → 固定前缀的 SqlError。
    {
        let (_dir, main_path, other_path) = group_fixture().await;
        let main = Database::open(&main_path).await.unwrap();
        let other = Arc::new(Database::open(&other_path).await.unwrap());
        let route = route_for(&other);
        main.register_operation("write_o", 2, write_handler("o.u"))
            .expect("register operation");
        let (call_plan, call_routed) = routed_plan(&main, &route, "CALL write_o(5, 'z')").await;

        let gate = arm_group_prepare_window(&main_path);
        let main_clone = main.clone();
        let handle = tokio::spawn(async move {
            execute_stage_routed(&main_clone, call_plan, &call_routed).await
        });
        wait_reached(&gate).await;
        other.arm_io_failure(IoFailPoint::WalFsync);
        gate.release();

        let err = handle
            .await
            .unwrap()
            .expect_err("pipeline must report local convergence pending as SqlError");
        assert!(
            err.message
                .starts_with("commit committed; local convergence pending:"),
            "message must carry the fixed prefix: {}",
            err.message
        );
        assert_eq!(err.sqlstate, None);
        drop(route);
        let other_shutdown = other
            .wal_buffer
            .as_ref()
            .unwrap()
            .shutdown()
            .await
            .expect_err("failed participant WAL shutdown must report the injected failure");
        assert!(
            other_shutdown.to_string().contains("injected"),
            "participant shutdown must surface its sticky failure: {other_shutdown}"
        );
        main.wal_buffer
            .as_ref()
            .unwrap()
            .shutdown()
            .await
            .expect("healthy main shutdown must succeed");
    }
}

/// MS70 Iteration 005（T11 / ISS109）：已知提交失败本地清理（`abort_local_cleanup`
/// → `abort_cleanup_versions`）对 UPDATE→DELETE 事务回滚后三索引各恰一条存活
/// 条目，无重复/无悬空；崩溃重开原行仍在且完整性干净。
#[tokio::test]
async fn commit_failure_local_cleanup_restores_single_update_delete_index_entries() {
    let (_dir, path) = fixture();
    let seed_row = vec![Value::Int(1), Value::Int(10), Value::Int(100)];
    {
        let db = Database::open(&path).await.unwrap();
        ok(
            &db,
            "CREATE TABLE t (id INT PRIMARY KEY, code INT UNIQUE, tag INT)",
        )
        .await;
        ok(&db, "CREATE INDEX it ON t(tag)").await;
        ok(&db, "INSERT INTO t VALUES (1, 10, 100)").await;
        db.checkpoint().await.unwrap();

        let tx = db.begin().await.unwrap();
        let tx_id = tx.id();
        exec_tx_ok(&db, "UPDATE t SET code = 20, tag = 200 WHERE id = 1", &tx).await;
        exec_tx_ok(&db, "DELETE FROM t WHERE id = 1", &tx).await;

        db.arm_io_failure(IoFailPoint::WalFsync);
        let err = db
            .commit(tx)
            .await
            .expect_err("a WAL fsync failure must fail single-file commit");
        assert!(
            err.to_string().contains("injected io failure (wal fsync)"),
            "commit error must surface the injected WAL failure: {err}"
        );
        assert!(
            db.transaction_manager.active_transactions().await.is_empty(),
            "known failure cleanup must remove the tx from the active set"
        );
        assert!(
            db.transaction_manager.get_tx_versions(tx_id).await.is_empty(),
            "known failure cleanup must clear tx_versions"
        );
        assert_eq!(
            rows(&db, "SELECT * FROM t").await,
            vec![seed_row.clone()],
            "failed update+delete transaction must leave exactly the pre-update row"
        );

        let meta = db.table_manager.get_table("t").await.unwrap();
        let pk_key = Value::Int(1).to_key().unwrap().as_bytes().to_vec();
        let unique_key = Value::Int(10).to_key().unwrap().as_bytes().to_vec();
        let secondary_column = meta.columns[meta.secondary_indexes[0].column_index].1.clone();
        let secondary_generation = meta.secondary_indexes[0].generation;
        let secondary_key = Value::derive_secondary_index_key(
            std::slice::from_ref(&secondary_column),
            std::slice::from_ref(&Value::Int(100)),
            secondary_generation,
        )
        .unwrap()
        .as_bytes()
        .to_vec();
        let pk_entries = meta.index_manager.search_all(&pk_key).await.unwrap();
        let unique_entries = meta.unique_indexes[0]
            .index
            .search_all(&unique_key)
            .await
            .unwrap();
        let secondary_entries = meta.secondary_indexes[0]
            .index
            .search_all(&secondary_key)
            .await
            .unwrap();
        assert_eq!(
            pk_entries.len(),
            1,
            "PK index must hold exactly one surviving entry: {pk_entries:?}"
        );
        assert_eq!(
            unique_entries,
            pk_entries,
            "UNIQUE index must point at the same surviving version"
        );
        assert_eq!(
            secondary_entries,
            pk_entries,
            "secondary index must point at the same surviving version"
        );
        let rid = pk_entries[0];
        assert_eq!(
            meta.index_manager.scan_all().await.unwrap(),
            vec![(pk_key, rid)],
            "PK tree must contain only the surviving entry"
        );
        assert_eq!(
            meta.unique_indexes[0].index.scan_all().await.unwrap(),
            vec![(unique_key, rid)],
            "UNIQUE tree must contain only the surviving entry"
        );
        assert_eq!(
            meta.secondary_indexes[0].index.scan_all().await.unwrap(),
            vec![(secondary_key, rid)],
            "secondary tree must contain only the surviving entry"
        );
        assert!(
            meta.unique_indexes[0]
                .index
                .search_all(&Value::Int(20).to_key().unwrap().as_bytes())
                .await
                .unwrap()
                .is_empty(),
            "new unique value 20 must have no residue"
        );
        assert!(
            meta.secondary_indexes[0]
                .index
                .search_all(
                    Value::derive_secondary_index_key(
                        std::slice::from_ref(&secondary_column),
                        std::slice::from_ref(&Value::Int(200)),
                        secondary_generation,
                    )
                    .unwrap()
                    .as_bytes()
                )
                .await
                .unwrap()
                .is_empty(),
            "new secondary value 200 must have no residue"
        );

        crash(db).await;
    }

    let db = Database::open(&path).await.unwrap();
    assert_eq!(
        rows(&db, "SELECT * FROM t").await,
        vec![seed_row],
        "after crash recovery only the committed seed row may remain"
    );
    assert_check_clean(&db).await;
    db.close().await.unwrap();
}
