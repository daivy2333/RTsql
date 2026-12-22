//! MS70 Iteration 002（T5 / ISS102）：提交点、取消与失败终局状态机——确定性
//! 取消矩阵（BEFORE_DURABLE / AFTER_DURABLE / 组决议前后）与崩溃式重开一致性。
//!
//! 断言只观察真实行为：错误/返回、运行期查询行、活跃集/`tx_versions`、WAL 记录
//! 与崩溃式重开（`wal.shutdown` + drop，不 `close`）后的行。等待只以暂停门
//! `reached()` 或可观察状态为锚点，超时仅作夹具防死锁报错，不作行为判据。

use rtsql::database::{CommitOutcome, Database};
use rtsql::parser::parse_sql;
use rtsql::pipeline::{
    execute_stage_in_tx_routed, plan_stage_routed, AttachRoute, RoutedTables,
};
use rtsql::transaction::commit_window::{
    arm_commit_after_durable, arm_commit_before_durable, CommitWindowGate,
};
use rtsql::transaction::group_window::{arm_group_decision_window, arm_group_prepare_window, GroupWindowGate};
use rtsql::transaction::IsolationLevel;
use rtsql::wal::{WalReader, WalRecord};
use rtsql::{SqlOutcome, Value};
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

async fn crash(db: &Database) {
    db.wal_buffer
        .as_ref()
        .unwrap()
        .shutdown()
        .await
        .expect("healthy WAL shutdown must succeed");
}

async fn wait_commit_gate(gate: &CommitWindowGate, what: &str) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !gate.reached() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}: commit window not reached within 5s"));
}

async fn wait_group_gate(gate: &GroupWindowGate, what: &str) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !gate.reached() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}: group window not reached within 5s"));
}

async fn wait_active_gone(db: &Database, tx_ids: &[u64], what: &str) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let active = db.transaction_manager.active_transactions().await;
            if tx_ids.iter().all(|id| !active.contains(id)) {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}: transactions {tx_ids:?} still active after 5s"));
}

async fn open_zero(dir: &TempDir, name: &str) -> (Database, PathBuf) {
    let path = dir.path().join(name);
    let db = Database::open_with_lock_wait(
        &path,
        IsolationLevel::RepeatableRead,
        None,
        Some(Duration::ZERO),
    )
    .await
    .unwrap();
    (db, path)
}

async fn expect_database_locked(db: &Database, sql: &str, what: &str) {
    let err = match db.execute_sql(sql).await {
        Ok(outcome) => panic!("{what}: expected DatabaseLocked, got {outcome:?}"),
        Err(e) => e,
    };
    assert!(
        err.message.contains("database is locked"),
        "{what}: expected DatabaseLocked, got {}",
        err.message
    );
    assert_eq!(err.sqlstate, None);
}

async fn open_file(dir: &TempDir, name: &str) -> (Database, PathBuf) {
    let path = dir.path().join(name);
    let db = Database::open(&path).await.unwrap();
    ok(&db, "CREATE TABLE t (id INT PRIMARY KEY)").await;
    db.checkpoint().await.unwrap();
    (db, path)
}

async fn routed_plan(
    main: &Database,
    route: &AttachRoute,
    sql: &str,
) -> (rtsql::PhysicalPlan, RoutedTables) {
    let stmts = parse_sql(sql).expect("parse routed sql");
    let stmt = stmts.first().expect("one statement");
    let mut routed = RoutedTables::new();
    let plan = plan_stage_routed(main, sql, stmt, Some(route), &mut routed)
        .await
        .unwrap_or_else(|e| panic!("plan {sql}: {e}"));
    (plan, routed)
}

/// 显式事务在提交点前（`CommitTxn` 入队前）取消：不提交、无 `CommitTxn`；
/// 句柄由 Drop 登记并在下一触发点回收；运行期与崩溃重开均未提交。
#[tokio::test]
async fn explicit_commit_cancel_before_durable_does_not_commit() {
    let dir = TempDir::new().unwrap();
    let (db, path) = open_file(&dir, "before.db").await;

    let tx = db.begin().await.unwrap();
    let tx_id = tx.id();
    db.execute_in_tx("INSERT INTO t VALUES (1)", &tx)
        .await
        .unwrap();
    let gate = arm_commit_before_durable(&path);
    let committer = db.clone();
    let handle = tokio::spawn(async move { committer.commit(tx).await });
    wait_commit_gate(&gate, "BEFORE_DURABLE").await;
    handle.abort();
    let _ = handle.await;

    // 取消发生在入队前：WAL 中不得出现该 tx 的 CommitTxn。
    db.wal_buffer.as_ref().unwrap().do_flush().await;
    assert!(
        !wal_records(&path)
            .iter()
            .any(|r| matches!(r, WalRecord::CommitTxn { tx_id: id, .. } if *id == tx_id)),
        "pre-commit cancellation must not enqueue CommitTxn: {:?}",
        wal_records(&path)
    );

    // 下一触发点（begin）回收被放弃事务；不提交。
    let trigger = db.begin().await.unwrap();
    assert!(
        !db.transaction_manager
            .active_transactions()
            .await
            .contains(&tx_id),
        "abandoned pre-commit tx must be reclaimed at next trigger"
    );
    assert!(db
        .transaction_manager
        .get_tx_versions(tx_id)
        .await
        .is_empty());
    assert!(rows(&db, "SELECT id FROM t").await.is_empty());
    db.rollback(trigger).await.unwrap();

    // 后续写正常且崩溃重开仍不可见旧行。
    ok(&db, "INSERT INTO t VALUES (2)").await;
    db.wal_buffer.as_ref().unwrap().do_flush().await;
    assert!(
        !wal_records(&path)
            .iter()
            .any(|r| matches!(r, WalRecord::CommitTxn { tx_id: id, .. } if *id == tx_id)),
        "reclaim after pre-commit cancel must not produce a CommitTxn"
    );
    crash(&db).await;
    drop(db);
    let reopened = Database::open(&path).await.unwrap();
    assert_eq!(
        rows(&reopened, "SELECT id FROM t ORDER BY id").await,
        vec![vec![Value::Int(2)]],
        "pre-commit cancelled row must stay absent after reopen"
    );
    reopened.close().await.unwrap();
}

/// 显式事务在 `CommitTxn` 已确认持久后取消：不可取消终局任务完成提交；
/// 运行期可见、无 `AbortTxn`、活跃/版本清空，崩溃重开仍可见。
#[tokio::test]
async fn explicit_commit_cancel_after_durable_completes_and_survives_reopen() {
    let dir = TempDir::new().unwrap();
    let (db, path) = open_file(&dir, "after.db").await;

    let tx = db.begin().await.unwrap();
    let tx_id = tx.id();
    db.execute_in_tx("INSERT INTO t VALUES (1)", &tx)
        .await
        .unwrap();
    let gate = arm_commit_after_durable(&path);
    let committer = db.clone();
    let handle = tokio::spawn(async move { committer.commit(tx).await });
    wait_commit_gate(&gate, "AFTER_DURABLE").await;
    handle.abort();
    let _ = handle.await;
    gate.release();

    // 取消后触发一次回收（旧实现会在这里中止已持久事务）。
    let trigger = db.begin().await.unwrap();
    wait_active_gone(&db, &[tx_id], "after-durable terminal commit").await;
    db.rollback(trigger).await.unwrap();

    assert_eq!(
        rows(&db, "SELECT id FROM t").await,
        vec![vec![Value::Int(1)]],
        "post-commit-point cancellation must complete the committed visibility"
    );
    db.wal_buffer.as_ref().unwrap().do_flush().await;
    let records = wal_records(&path);
    assert!(
        records
            .iter()
            .any(|r| matches!(r, WalRecord::CommitTxn { tx_id: id, .. } if *id == tx_id)),
        "CommitTxn must be persisted: {records:?}"
    );
    assert!(
        !records
            .iter()
            .any(|r| matches!(r, WalRecord::AbortTxn { tx_id: id } if *id == tx_id)),
        "post-commit-point cancel must not write AbortTxn: {records:?}"
    );
    assert!(db.transaction_manager.active_transactions().await.is_empty());
    assert!(db
        .transaction_manager
        .get_tx_versions(tx_id)
        .await
        .is_empty());

    crash(&db).await;
    drop(db);
    let reopened = Database::open(&path).await.unwrap();
    assert_eq!(
        rows(&reopened, "SELECT id FROM t").await,
        vec![vec![Value::Int(1)]],
        "durably committed row must survive reopen"
    );
    reopened.close().await.unwrap();
}

/// auto-commit DML 在 `CommitTxn` 确认持久后取消：终局完成、运行期与重开
/// 均可见、无 `AbortTxn`、活跃/版本清空。
#[tokio::test]
async fn auto_commit_dml_cancel_after_durable_completes_and_survives_reopen() {
    let dir = TempDir::new().unwrap();
    let (db, path) = open_file(&dir, "auto_after.db").await;

    let gate = arm_commit_after_durable(&path);
    let runner = db.clone();
    let handle = tokio::spawn(async move { runner.execute_sql("INSERT INTO t VALUES (7)").await });
    wait_commit_gate(&gate, "auto-commit AFTER_DURABLE").await;
    let active = db.transaction_manager.active_transactions().await;
    assert_eq!(active.len(), 1, "auto-commit tx must be active at window");
    let tx_id = active[0];
    handle.abort();
    let _ = handle.await;
    gate.release();

    let trigger = db.begin().await.unwrap();
    wait_active_gone(&db, &[tx_id], "auto-commit after-durable terminal").await;
    db.rollback(trigger).await.unwrap();

    assert_eq!(
        rows(&db, "SELECT id FROM t").await,
        vec![vec![Value::Int(7)]],
        "auto-commit post-commit-point cancel must stay committed"
    );
    db.wal_buffer.as_ref().unwrap().do_flush().await;
    let records = wal_records(&path);
    assert!(
        records
            .iter()
            .any(|r| matches!(r, WalRecord::CommitTxn { tx_id: id, .. } if *id == tx_id)),
        "auto-commit CommitTxn must be persisted: {records:?}"
    );
    assert!(
        !records
            .iter()
            .any(|r| matches!(r, WalRecord::AbortTxn { tx_id: id } if *id == tx_id)),
        "auto-commit post-commit-point cancel must not write AbortTxn: {records:?}"
    );
    assert!(db.transaction_manager.active_transactions().await.is_empty());
    assert!(db
        .transaction_manager
        .get_tx_versions(tx_id)
        .await
        .is_empty());

    crash(&db).await;
    drop(db);
    let reopened = Database::open(&path).await.unwrap();
    assert_eq!(
        rows(&reopened, "SELECT id FROM t").await,
        vec![vec![Value::Int(7)]],
        "auto-committed row must survive reopen"
    );
    reopened.close().await.unwrap();
}

/// 组提交在决议前取消（`arm_group_prepare_window`，走 `Database::commit`）：
/// 不写 `GroupDecision`、全员中止、运行期与重开均不生效。
#[tokio::test]
async fn group_commit_cancel_before_decision_unwinds_without_decision() {
    let dir = TempDir::new().unwrap();
    let main_path = dir.path().join("main.db");
    let other_path = dir.path().join("other.db");
    let main = Database::open(&main_path).await.unwrap();
    let other = Arc::new(Database::open(&other_path).await.unwrap());
    ok(&main, "CREATE TABLE t (id INT PRIMARY KEY)").await;
    ok(&other, "CREATE TABLE u (id INT PRIMARY KEY)").await;
    main.checkpoint().await.unwrap();
    other.checkpoint().await.unwrap();
    let mut dbs = HashMap::new();
    dbs.insert("o".to_string(), other.clone());
    let route = AttachRoute::new(dbs);

    let tx = main.begin().await.unwrap();
    let main_tx = tx.id();
    main.execute_in_tx("INSERT INTO t VALUES (1)", &tx)
        .await
        .unwrap();
    let (plan, routed) = routed_plan(&main, &route, "INSERT INTO o.u VALUES (5)").await;
    execute_stage_in_tx_routed(&main, plan, main_tx, &routed)
        .await
        .unwrap();
    let part_tx = other
        .transaction_manager
        .active_transactions()
        .await
        .into_iter()
        .next()
        .expect("participant active");

    let gate = arm_group_prepare_window(&main_path);
    let committer = main.clone();
    let handle = tokio::spawn(async move { committer.commit(tx).await });
    wait_group_gate(&gate, "group prepare").await;
    handle.abort();
    let _ = handle.await;

    wait_active_gone(&main, &[main_tx], "main pre-decision unwind").await;
    wait_active_gone(&other, &[part_tx], "participant pre-decision unwind").await;
    main.wal_buffer.as_ref().unwrap().do_flush().await;
    other.wal_buffer.as_ref().unwrap().do_flush().await;
    assert!(
        !wal_records(&main_path)
            .iter()
            .any(|r| matches!(r, WalRecord::GroupDecision { .. })),
        "pre-decision cancel must not persist GroupDecision: {:?}",
        wal_records(&main_path)
    );
    assert!(rows(&main, "SELECT id FROM t").await.is_empty());
    assert!(rows(&other, "SELECT id FROM u").await.is_empty());

    // 未决组已注销：checkpoint 可成功；崩溃重开仍未生效。
    main.checkpoint().await.unwrap();
    other.checkpoint().await.unwrap();
    crash(&main).await;
    crash(&other).await;
    drop(routed);
    drop(route);
    drop(other);
    drop(main);
    let main_re = Database::open(&main_path).await.unwrap();
    let other_re = Database::open(&other_path).await.unwrap();
    assert!(rows(&main_re, "SELECT id FROM t").await.is_empty());
    assert!(rows(&other_re, "SELECT id FROM u").await.is_empty());
    main_re.close().await.unwrap();
    other_re.close().await.unwrap();
}

/// 组提交在决议持久后取消（`Database::commit` 路径）：成员由不可取消终局
/// 任务完成，不留 `AbortTxn`、不被回收中止；运行期与重开均可见。
#[tokio::test]
async fn group_commit_cancel_after_decision_completes_without_abort() {
    let dir = TempDir::new().unwrap();
    let main_path = dir.path().join("main.db");
    let other_path = dir.path().join("other.db");
    let main = Database::open(&main_path).await.unwrap();
    let other = Arc::new(Database::open(&other_path).await.unwrap());
    ok(&main, "CREATE TABLE t (id INT PRIMARY KEY)").await;
    ok(&other, "CREATE TABLE u (id INT PRIMARY KEY)").await;
    main.checkpoint().await.unwrap();
    other.checkpoint().await.unwrap();
    let mut dbs = HashMap::new();
    dbs.insert("o".to_string(), other.clone());
    let route = AttachRoute::new(dbs);

    let tx = main.begin().await.unwrap();
    let main_tx = tx.id();
    main.execute_in_tx("INSERT INTO t VALUES (1)", &tx)
        .await
        .unwrap();
    let (plan, routed) = routed_plan(&main, &route, "INSERT INTO o.u VALUES (5)").await;
    execute_stage_in_tx_routed(&main, plan, main_tx, &routed)
        .await
        .unwrap();
    let part_tx = other
        .transaction_manager
        .active_transactions()
        .await
        .into_iter()
        .next()
        .expect("participant active");

    let decision_gate = arm_group_decision_window(&main_path);
    let after_gate = arm_commit_after_durable(&main_path);
    let committer = main.clone();
    let handle = tokio::spawn(async move { committer.commit(tx).await });
    wait_group_gate(&decision_gate, "group decision").await;
    handle.abort();
    let _ = handle.await;
    // 分离终局任务的主成员提交在 CommitTxn 持久后停在 AFTER_DURABLE。
    wait_commit_gate(&after_gate, "group member AFTER_DURABLE").await;

    // 此刻触发回收：已进入提交终局的主成员不得被中止。
    let trigger = main.begin().await.unwrap();
    after_gate.release();

    wait_active_gone(&main, &[main_tx], "group main terminal").await;
    wait_active_gone(&other, &[part_tx], "group participant terminal").await;
    main.rollback(trigger).await.unwrap();

    assert_eq!(
        rows(&main, "SELECT id FROM t").await,
        vec![vec![Value::Int(1)]],
        "group primary row must be visible after post-decision cancel"
    );
    assert_eq!(
        rows(&other, "SELECT id FROM u").await,
        vec![vec![Value::Int(5)]],
        "group participant row must be visible after post-decision cancel"
    );
    main.wal_buffer.as_ref().unwrap().do_flush().await;
    other.wal_buffer.as_ref().unwrap().do_flush().await;
    let main_records = wal_records(&main_path);
    let other_records = wal_records(&other_path);
    assert!(
        !main_records
            .iter()
            .any(|r| matches!(r, WalRecord::AbortTxn { tx_id } if *tx_id == main_tx)),
        "post-decision cancel must not abort the primary: {main_records:?}"
    );
    assert!(
        !other_records
            .iter()
            .any(|r| matches!(r, WalRecord::AbortTxn { tx_id } if *tx_id == part_tx)),
        "post-decision cancel must not abort the participant: {other_records:?}"
    );
    assert!(main.transaction_manager.active_transactions().await.is_empty());
    assert!(other.transaction_manager.active_transactions().await.is_empty());

    crash(&main).await;
    crash(&other).await;
    drop(routed);
    drop(route);
    drop(other);
    drop(main);
    let main_re = Database::open(&main_path).await.unwrap();
    let other_re = Database::open(&other_path).await.unwrap();
    assert_eq!(
        rows(&main_re, "SELECT id FROM t").await,
        vec![vec![Value::Int(1)]]
    );
    assert_eq!(
        rows(&other_re, "SELECT id FROM u").await,
        vec![vec![Value::Int(5)]]
    );
    main_re.close().await.unwrap();
    other_re.close().await.unwrap();
}

/// T6（ISS88）：组提交等待超时（`CommittedLocalPending`）时未收敛成员闸门
/// 保持（零预算新写被拒）；已收敛主成员释放；未收敛成员终局完成后释放且无
/// 残闸。
#[tokio::test]
async fn group_commit_timeout_keeps_unresolved_member_gate_until_terminal() {
    let dir = TempDir::new().unwrap();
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
    ok(&main, "CREATE TABLE t (id INT PRIMARY KEY)").await;
    ok(&other, "CREATE TABLE u (id INT PRIMARY KEY)").await;
    main.checkpoint().await.unwrap();
    other.checkpoint().await.unwrap();
    let mut dbs = HashMap::new();
    dbs.insert("o".to_string(), other.clone());
    let route = AttachRoute::new(dbs);

    let tx = main.begin().await.unwrap();
    let main_tx = tx.id();
    main.execute_in_tx("INSERT INTO t VALUES (1)", &tx)
        .await
        .unwrap();
    let (plan, routed) = routed_plan(&main, &route, "INSERT INTO o.u VALUES (5)").await;
    execute_stage_in_tx_routed(&main, plan, main_tx, &routed)
        .await
        .unwrap();
    let part_tx = other
        .transaction_manager
        .active_transactions()
        .await
        .into_iter()
        .next()
        .expect("participant active");

    // 参与者成员在 CommitTxn 持久后停在 AFTER_DURABLE：主库收敛等待必然
    // 走生产超时，返回 CommittedLocalPending（未收敛成员 = 参与者）。
    let gate = arm_commit_after_durable(&other_path);
    let committer = main.clone();
    let handle = tokio::spawn(async move { committer.commit(tx).await });
    wait_commit_gate(&gate, "participant AFTER_DURABLE").await;
    let outcome = tokio::time::timeout(Duration::from_secs(10), handle)
        .await
        .expect("group convergence wait must finish within production timeout")
        .expect("commit task must not panic")
        .expect("durable group decision must yield a structured outcome");
    match outcome {
        CommitOutcome::CommittedLocalPending { unresolved_tx_ids } => {
            assert_eq!(
                unresolved_tx_ids,
                vec![part_tx],
                "only the paused participant may remain unresolved"
            );
        }
        other_outcome => panic!("expected CommittedLocalPending, got {other_outcome:?}"),
    }

    // 主成员已收敛：主库活跃集空、行可见、闸门释放（零预算新写成功）。
    assert!(!main
        .transaction_manager
        .active_transactions()
        .await
        .contains(&main_tx));
    assert_eq!(
        rows(&main, "SELECT id FROM t").await,
        vec![vec![Value::Int(1)]]
    );
    ok(&main, "INSERT INTO t VALUES (7)").await;

    // 未收敛参与者仍活跃且其写闸门保持：零预算新写即时 DatabaseLocked。
    assert!(other
        .transaction_manager
        .active_transactions()
        .await
        .contains(&part_tx));
    expect_database_locked(
        &other,
        "INSERT INTO u VALUES (99)",
        "unresolved participant must keep its write gate after group timeout",
    )
    .await;

    // 放行未收敛成员：终局完成（提交本地可见）后释放闸门，零预算新写成功。
    gate.release();
    wait_active_gone(&other, &[part_tx], "participant terminal completion").await;
    ok(&other, "INSERT INTO u VALUES (99)").await;
    assert_eq!(
        rows(&other, "SELECT id FROM u ORDER BY id").await,
        vec![vec![Value::Int(5)], vec![Value::Int(99)]]
    );
    // 无残闸：下一次零预算写仍成功。
    ok(&other, "INSERT INTO u VALUES (100)").await;

    drop(routed);
    drop(route);
    drop(other);
    drop(main);
}

/// T6（ISS88）：auto-commit DML 在终局任务运行（AFTER_DURABLE 暂停）期间
/// 被取消时，语句级写闸门不得随调用方 future 提前释放；另一零预算写者被
/// 拒；终局完成后释放且无残闸。
#[tokio::test]
async fn cancelled_auto_commit_dml_keeps_write_gate_until_terminal_completion() {
    let dir = TempDir::new().unwrap();
    let (db, path) = open_zero(&dir, "auto_gate.db").await;
    ok(&db, "CREATE TABLE t (id INT PRIMARY KEY)").await;
    db.checkpoint().await.unwrap();

    let gate = arm_commit_after_durable(&path);
    let runner = db.clone();
    let handle = tokio::spawn(async move { runner.execute_sql("INSERT INTO t VALUES (1)").await });
    wait_commit_gate(&gate, "auto-commit AFTER_DURABLE").await;
    let active = db.transaction_manager.active_transactions().await;
    assert_eq!(active.len(), 1, "auto-commit tx must be active at window");
    let tx_id = active[0];
    handle.abort();
    let _ = handle.await;

    expect_database_locked(
        &db,
        "INSERT INTO t VALUES (2)",
        "cancelled auto-commit DML must keep its statement write gate until terminal",
    )
    .await;
    gate.release();
    wait_active_gone(&db, &[tx_id], "cancelled auto-commit terminal").await;

    ok(&db, "INSERT INTO t VALUES (2)").await;
    ok(&db, "INSERT INTO t VALUES (3)").await;
    assert_eq!(
        rows(&db, "SELECT id FROM t ORDER BY id").await,
        vec![
            vec![Value::Int(1)],
            vec![Value::Int(2)],
            vec![Value::Int(3)]
        ]
    );
    db.close().await.unwrap();
}

/// T6（ISS88）：显式提交在终局任务运行期间被取消：闸门持至终局完成才释放
/// （期间零预算新写 DatabaseLocked；终局后新写成功且无残闸）。
#[tokio::test]
async fn cancelled_explicit_commit_keeps_gate_until_terminal_and_leaves_no_residual_gate() {
    let dir = TempDir::new().unwrap();
    let (db, path) = open_zero(&dir, "explicit_gate.db").await;
    ok(&db, "CREATE TABLE t (id INT PRIMARY KEY)").await;
    ok(&db, "CREATE TABLE u (id INT PRIMARY KEY)").await;
    db.checkpoint().await.unwrap();

    let tx = db.begin().await.unwrap();
    let tx_id = tx.id();
    db.execute_in_tx("INSERT INTO t VALUES (1)", &tx)
        .await
        .unwrap();
    let gate = arm_commit_after_durable(&path);
    let committer = db.clone();
    let handle = tokio::spawn(async move { committer.commit(tx).await });
    wait_commit_gate(&gate, "explicit AFTER_DURABLE").await;
    handle.abort();
    let _ = handle.await;

    expect_database_locked(
        &db,
        "INSERT INTO u VALUES (10)",
        "cancelled explicit commit must keep its write gate until terminal",
    )
    .await;
    gate.release();
    wait_active_gone(&db, &[tx_id], "cancelled explicit commit terminal").await;

    ok(&db, "INSERT INTO u VALUES (10)").await;
    ok(&db, "INSERT INTO u VALUES (11)").await;
    assert_eq!(
        rows(&db, "SELECT id FROM t").await,
        vec![vec![Value::Int(1)]]
    );
    assert_eq!(
        rows(&db, "SELECT id FROM u ORDER BY id").await,
        vec![vec![Value::Int(10)], vec![Value::Int(11)]]
    );
    db.close().await.unwrap();
}
