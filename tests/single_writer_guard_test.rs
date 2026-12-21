//! MS62 Iteration 002 / Cycle 000（change
//! ms62-quiesced-backup-and-single-writer-guard）：单写者守卫复现与形态裁定
//! （R9/R10；T8 观测先行，T9 按 T8 实测择 Branch A/B）。

use std::path::PathBuf;

use tempfile::TempDir;

use rtsql::database::Database;
use rtsql::result::SqlOutcome;
use rtsql::Value;

fn db_path(dir: &TempDir) -> PathBuf {
    dir.path().join("src.db")
}

async fn close_and_release(db: Database) {
    db.close()
        .await
        .unwrap_or_else(|e| panic!("close failed: {e}"));
    drop(db);
}

/// 共享 Arc 库收口（`close(&self)`——路由表仍持 Arc 克隆时亦可调用）。
async fn close_and_release_arc(db: Arc<Database>) {
    db.close()
        .await
        .unwrap_or_else(|e| panic!("close failed: {e}"));
    drop(db);
}

async fn exec_ok(db: &Database, sql: &str) {
    db.execute_sql(sql)
        .await
        .unwrap_or_else(|e| panic!("statement failed: {sql:?} -> {e}"));
}

/// 读单行单列 INT 值（auto-commit）。
async fn scalar_int(db: &Database, sql: &str) -> i64 {
    match db.execute_sql(sql).await {
        Ok(SqlOutcome::Rows { rows, .. }) => match rows[0][0] {
            Value::Int(n) => n,
            ref other => panic!("{sql:?}: expected Int, got {other:?}"),
        },
        Ok(other) => panic!("{sql:?}: expected rows, got {other:?}"),
        Err(e) => panic!("{sql:?}: {e}"),
    }
}

/// 显式事务内读单行单列 INT 值（读己之写 / 快照读见证点）。
async fn scalar_int_in_tx(db: &Database, sql: &str, tx: &rtsql::transaction::Transaction) -> i64 {
    match db.execute_in_tx(sql, tx).await {
        Ok(SqlOutcome::Rows { rows, .. }) => match rows[0][0] {
            Value::Int(n) => n,
            ref other => panic!("{sql:?}: expected Int, got {other:?}"),
        },
        Ok(other) => panic!("{sql:?}: expected rows, got {other:?}"),
        Err(e) => panic!("{sql:?}: {e}"),
    }
}

fn assert_serialization_failure(err: &rtsql::SqlError, what: &str) {
    assert_eq!(
        err.sqlstate.as_deref(),
        Some("40001"),
        "{what}: expected SQLSTATE 40001, got {err:?}"
    );
    assert!(
        err.message.starts_with("serialization failure: "),
        "{what}: message must carry the fixed prefix, got {:?}",
        err.message
    );
}

async fn expect_serialization_failure(
    result: std::result::Result<SqlOutcome, rtsql::SqlError>,
    what: &str,
) -> rtsql::SqlError {
    match result {
        Ok(outcome) => panic!("{what}: expected SQLSTATE 40001, got Ok({outcome:?})"),
        Err(err) => {
            assert_serialization_failure(&err, what);
            err
        }
    }
}

/// MS69 更新（守卫 + 真实 RR 合同）：同句柄并发显式写事务在守卫下的确定性
/// 合同——并发 begin 立即成功、首写持闸门至终结、终结可见性更新完成后
/// 交接；先提交者效果全量落地，后者基于过期 begin 快照写同一已修改行得到
/// 40001 并毒化，回滚后新事务整笔重试得到串行等价结果。
///
/// 序（全 await 链）：tx1 begin → tx2 begin → tx1 同行 UPDATE（守卫登记，
/// 持至终结）→ commit tx1（提交可见性完成后释放闸门）→ tx2 同行 UPDATE
/// → 40001 毒化（tx2 的 begin 快照排除 tx1 的提交）→ rollback tx2 →
/// 新事务 tx3 读已提交值并再 +10 → commit tx3 → 终值 20。
#[tokio::test]
async fn concurrent_begin_write_observation() {
    let dir = TempDir::new().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    exec_ok(&db, "INSERT INTO t VALUES (1, 0)").await;

    let tx1 = db.begin().await.unwrap();
    let tx2 = db.begin().await.unwrap();
    let tx2_id = tx2.id();

    // 并发 begin：守卫不互斥 begin（只互斥写语句），两者立即成功。
    let tx1_update = db.execute_in_tx("UPDATE t SET n = n + 10", &tx1).await;
    assert!(
        tx1_update.is_ok(),
        "tx1 (first writer) update must succeed and take the gate: {tx1_update:?}"
    );

    // tx1 终结释放闸门（提交可见性完成后）；tx2 基于 begin 快照首次写同一
    // 已提交修改行 → 过期快照写 40001 毒化整笔。
    db.commit(tx1).await.expect("tx1 commit must succeed");
    expect_serialization_failure(
        db.execute_in_tx("UPDATE t SET n = n + 10", &tx2).await,
        "tx2 stale write after tx1 commit",
    )
    .await;
    assert!(
        db.transaction_manager.is_poisoned(tx2_id).await,
        "tx2 must be poisoned by the stale write"
    );
    db.rollback(tx2).await.expect("tx2 rollback must succeed");
    assert!(!db.transaction_manager.is_poisoned(tx2_id).await);

    // 全新事务整笔重试：读已提交的 10，再累加 10 → 20（串行等价）。
    let tx3 = db.begin().await.unwrap();
    assert_eq!(
        scalar_int_in_tx(&db, "SELECT n FROM t WHERE id = 1", &tx3).await,
        10
    );
    db.execute_in_tx("UPDATE t SET n = n + 10", &tx3)
        .await
        .expect("fresh retry write must succeed");
    db.commit(tx3).await.expect("fresh retry commit must succeed");

    let final_n = scalar_int(&db, "SELECT n FROM t WHERE id = 1").await;
    assert_eq!(
        final_n, 20,
        "first committer's effect is preserved and the fresh retry accumulates on it"
    );

    close_and_release(db).await;
}

// ---------------------------------------------------------------------------
// T9（Branch A，A12）：写闸门守卫——排队 / 超时 / 预算 / 释放面
// ---------------------------------------------------------------------------

use std::time::Duration;

use rtsql::transaction::IsolationLevel;

/// 打开（预算 Some(0) = 进程内即时判定）。
async fn open_zero_budget(dir: &TempDir) -> Database {
    Database::open_with_lock_wait(
        &db_path(dir),
        IsolationLevel::RepeatableRead,
        None,
        Some(Duration::ZERO),
    )
    .await
    .unwrap()
}

/// 单行种子表。
async fn seed_one_row(db: &Database) {
    exec_ok(db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    exec_ok(db, "INSERT INTO t VALUES (1, 0)").await;
}

/// MS69 更新（超时臂 + 真实 RR 合同）：预算 `Some(0)` 下 tx1 首写持闸门至
/// 终结，tx2 首写语句即时判定 → `DatabaseLocked` 族点名（无 SQLSTATE、
/// 不毒化、语句级失败不中止事务）。tx1 提交可见性完成后释放闸门；tx2 原
/// 事务基于过期 begin 快照重试同一已修改行 → 40001 毒化；回滚后新事务整笔
/// 重试与 tx1 串行等价（终值 30）。
#[tokio::test]
async fn second_write_tx_times_out_to_database_locked() {
    let dir = TempDir::new().unwrap();
    let db = open_zero_budget(&dir).await;
    seed_one_row(&db).await;

    let tx1 = db.begin().await.unwrap();
    db.execute_in_tx("UPDATE t SET n = n + 10", &tx1)
        .await
        .expect("tx1 first write must succeed (gate free)");

    let tx2 = db.begin().await.unwrap();
    let tx2_id = tx2.id();
    let tx2_first = db.execute_in_tx("UPDATE t SET n = n + 20", &tx2).await;
    let err = tx2_first.expect_err("tx2 first write must time out to DatabaseLocked under Some(0)");
    assert!(
        err.message.contains("database is locked"),
        "timeout must name the DatabaseLocked family, got: {err:?}"
    );
    assert_eq!(err.sqlstate, None, "a gate timeout carries no SQLSTATE");
    assert!(
        !db.transaction_manager.is_poisoned(tx2_id).await,
        "a gate timeout is not a data conflict"
    );

    // 语句级失败不中止事务；tx1 提交后闸门在提交可见性完成之后释放——tx2
    // 原事务重试同一已修改行得到过期快照写 40001 并毒化。
    db.commit(tx1).await.expect("tx1 commit");
    expect_serialization_failure(
        db.execute_in_tx("UPDATE t SET n = n + 20", &tx2).await,
        "tx2 stale retry after tx1 commit",
    )
    .await;
    assert!(db.transaction_manager.is_poisoned(tx2_id).await);
    db.rollback(tx2).await.expect("tx2 rollback");

    // 全新事务整笔重试：读已提交的 10，再累加 20 → 30（串行等价）。
    let tx3 = db.begin().await.unwrap();
    assert_eq!(
        scalar_int_in_tx(&db, "SELECT n FROM t WHERE id = 1", &tx3).await,
        10
    );
    db.execute_in_tx("UPDATE t SET n = n + 20", &tx3)
        .await
        .expect("fresh retry must succeed after tx1 commit released the gate");
    db.commit(tx3).await.expect("fresh retry commit");

    assert_eq!(
        scalar_int(&db, "SELECT n FROM t WHERE id = 1").await,
        30,
        "tx1 (+10) then a fresh retry (+20) must land in order"
    );

    close_and_release(db).await;
}

/// MS69 更新（排队臂 + 真实 RR 合同，固定重复 20 轮）：默认预算
///（None → 5000ms）下 tx1 首写持闸门；tx2 首写在闸门排队（commit 前写语句
/// 不得返回）。tx1 提交可见性完成后交接闸门；tx2 基于过期 begin 快照写同一
/// 已修改行 → 40001 毒化；回滚后新事务整笔重试与 tx1 串行等价（终值 30）。
#[tokio::test]
async fn second_write_tx_queues_until_first_commits() {
    for round in 0..20 {
        queue_round(round).await;
    }
}

async fn queue_round(round: usize) {
    let dir = TempDir::new().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_one_row(&db).await;

    let tx1 = db.begin().await.unwrap();
    db.execute_in_tx("UPDATE t SET n = n + 10", &tx1)
        .await
        .expect("tx1 first write must succeed");

    // 同句柄克隆（同一次 open——闸门与注册表 Arc 共享）。
    let db2 = db.clone();
    let (done_tx, mut done_rx) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        let tx2 = db2.begin().await.unwrap();
        let tx2_id = tx2.id();
        let update = db2.execute_in_tx("UPDATE t SET n = n + 20", &tx2).await;
        let poisoned = db2.transaction_manager.is_poisoned(tx2_id).await;
        let rollback = db2.rollback(tx2).await;
        let _ = done_tx.send((update, poisoned, rollback));
    });

    // 给排队者到达闸门等待的窗口；此时 tx1 尚未 commit——标记必须为空
    // （tx2 写语句未返回 = 排队证明）。
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        done_rx.try_recv().is_err(),
        "round {round}: tx2 write must still be queued before tx1 commits"
    );

    db.commit(tx1).await.expect("tx1 commit releases the gate");
    let (update2, poisoned2, rollback2) = done_rx
        .await
        .expect("tx2 task must complete after tx1 commit");
    expect_serialization_failure(update2, "tx2 queued stale write").await;
    assert!(
        poisoned2,
        "round {round}: tx2 must be poisoned by the stale queued write"
    );
    assert!(
        rollback2.is_ok(),
        "round {round}: tx2 rollback must succeed: {rollback2:?}"
    );
    task.await.expect("queue task");

    // 全新事务整笔重试：读已提交的 10，再累加 20 → 30（串行等价）。
    let tx3 = db.begin().await.unwrap();
    assert_eq!(
        scalar_int_in_tx(&db, "SELECT n FROM t WHERE id = 1", &tx3).await,
        10,
        "round {round}: fresh retry must see tx1's committed value"
    );
    db.execute_in_tx("UPDATE t SET n = n + 20", &tx3)
        .await
        .expect("fresh retry write must succeed");
    db.commit(tx3).await.expect("fresh retry commit must succeed");
    assert_eq!(
        scalar_int(&db, "SELECT n FROM t WHERE id = 1").await,
        30,
        "round {round}: tx1 (+10) and fresh retry (+20) must land in order"
    );

    close_and_release(db).await;
}

/// T9（A12 auto-commit 同型臂）：tx 持闸门期间，auto-commit 写语句按同一
/// 预算通道即时判定 → `DatabaseLocked` 族点名；rollback 释放后同一语句
/// 成功——auto-commit 叶取闸门持至语句完成 + rollback 释放面。
#[tokio::test]
async fn auto_commit_write_times_out_while_tx_holds_gate() {
    let dir = TempDir::new().unwrap();
    let db = open_zero_budget(&dir).await;
    seed_one_row(&db).await;

    let tx1 = db.begin().await.unwrap();
    db.execute_in_tx("UPDATE t SET n = n + 10", &tx1)
        .await
        .expect("tx1 first write must succeed");

    let blocked = db
        .execute_sql("INSERT INTO t VALUES (2, 5)")
        .await
        .expect_err("auto-commit write must time out while tx1 holds the gate");
    assert!(
        blocked.message.contains("database is locked"),
        "auto-commit timeout must name the DatabaseLocked family, got: {blocked:?}"
    );

    db.rollback(tx1)
        .await
        .expect("tx1 rollback releases the gate");
    db.execute_sql("INSERT INTO t VALUES (2, 5)")
        .await
        .expect("auto-commit write must succeed after rollback released the gate");
    assert_eq!(
        scalar_int(&db, "SELECT n FROM t WHERE id = 1").await,
        0,
        "rolled-back tx1 (+10) must not land"
    );

    close_and_release(db).await;
}

// ---------------------------------------------------------------------------
// T9（Branch A）：组提交 / 组回滚的 roster 全员释放面（跨文件显式事务）
// ---------------------------------------------------------------------------

use std::collections::HashMap;
use std::sync::Arc;

use rtsql::parser::parse_sql;
use rtsql::pipeline::{execute_stage_in_tx_routed, plan_stage_routed, AttachRoute, RoutedTables};

/// 计划期路由判定（先例 tests/group_tx_session_test.rs `routed_plan`）。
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

/// 双库夹具：主库 t(id, n) + 附加库（Some(0) 打开）u(id, n)，route 键 "o"。
async fn two_db_fixture() -> (TempDir, Database, Arc<Database>, AttachRoute) {
    let dir = TempDir::new().unwrap();
    let main = open_zero_budget(&dir).await;
    // 附加库路径：与主库同目录不同名。
    let other_path = dir.path().join("other.db");
    let other = Database::open_with_lock_wait(
        &other_path,
        IsolationLevel::RepeatableRead,
        None,
        Some(Duration::ZERO),
    )
    .await
    .unwrap();
    exec_ok(&main, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    exec_ok(&main, "INSERT INTO t VALUES (1, 0)").await;
    exec_ok(&other, "CREATE TABLE u (id INT PRIMARY KEY, n INT)").await;
    exec_ok(&other, "INSERT INTO u VALUES (1, 0)").await;
    let other = Arc::new(other);
    let mut dbs = HashMap::new();
    dbs.insert("o".to_string(), other.clone());
    let route = AttachRoute::new(dbs);
    (dir, main, other, route)
}

/// T9（roster 释放面——组提交；守卫前真空通过、守卫后承载证明）：显式事务
/// 主库 + 附加库各写一次（参与库闸门按参与 tx id 登记进参与库注册表）→
/// commit 组路径释放全员 → 新显式事务对两文件的首写即时判定成功
/// （Some(0) 下任一成员漏释放即 DatabaseLocked）。
#[tokio::test]
async fn group_commit_releases_participant_gates() {
    let (_dir, main, _other, route) = two_db_fixture().await;

    let tx = main.begin().await.unwrap();
    let (plan, routed) = routed_plan(&main, &route, "INSERT INTO t VALUES (2, 10)").await;
    execute_stage_in_tx_routed(&main, plan, tx.id(), &routed)
        .await
        .expect("main write in tx");
    let (plan, routed) = routed_plan(&main, &route, "INSERT INTO o.u VALUES (2, 20)").await;
    execute_stage_in_tx_routed(&main, plan, tx.id(), &routed)
        .await
        .expect("attached write in tx (participant gate registered)");
    main.commit(tx).await.expect("group commit");

    // 全员释放证明：新显式事务对主库与附加库的首写即时判定成功。
    let tx2 = main.begin().await.unwrap();
    let (plan, routed) = routed_plan(&main, &route, "INSERT INTO t VALUES (3, 1)").await;
    execute_stage_in_tx_routed(&main, plan, tx2.id(), &routed)
        .await
        .expect("primary gate must be released by group commit");
    let (plan, routed) = routed_plan(&main, &route, "INSERT INTO o.u VALUES (3, 2)").await;
    execute_stage_in_tx_routed(&main, plan, tx2.id(), &routed)
        .await
        .expect("participant gate must be released by group commit");
    main.commit(tx2).await.expect("second group commit");

    close_and_release(main).await;
}

/// T9（roster 释放面——组回滚；守卫前真空通过、守卫后承载证明）：显式事务
/// 主库 + 附加库各写一次 → rollback（参与者中止路径）释放全员 → 新显式
/// 事务对两文件的首写即时判定成功。
#[tokio::test]
async fn group_rollback_releases_participant_gates() {
    let (_dir, main, _other, route) = two_db_fixture().await;

    let tx = main.begin().await.unwrap();
    let (plan, routed) = routed_plan(&main, &route, "INSERT INTO t VALUES (2, 10)").await;
    execute_stage_in_tx_routed(&main, plan, tx.id(), &routed)
        .await
        .expect("main write in tx");
    let (plan, routed) = routed_plan(&main, &route, "INSERT INTO o.u VALUES (2, 20)").await;
    execute_stage_in_tx_routed(&main, plan, tx.id(), &routed)
        .await
        .expect("attached write in tx (participant gate registered)");
    main.rollback(tx).await.expect("group rollback");

    // 全员释放证明：新显式事务对主库与附加库的首写即时判定成功。
    let tx2 = main.begin().await.unwrap();
    let (plan, routed) = routed_plan(&main, &route, "INSERT INTO t VALUES (3, 1)").await;
    execute_stage_in_tx_routed(&main, plan, tx2.id(), &routed)
        .await
        .expect("primary gate must be released by group rollback");
    let (plan, routed) = routed_plan(&main, &route, "INSERT INTO o.u VALUES (3, 2)").await;
    execute_stage_in_tx_routed(&main, plan, tx2.id(), &routed)
        .await
        .expect("participant gate must be released by group rollback");
    main.commit(tx2).await.expect("commit after rollback round");

    close_and_release(main).await;
}

/// T9（释放面不变量；守卫前真空通过、守卫后承载证明）：tx1 首写持闸门 →
/// rollback → tx2 首写即时判定成功（Some(0) 下若未释放即 DatabaseLocked）。
#[tokio::test]
async fn rollback_releases_write_gate_for_next_writer() {
    let dir = TempDir::new().unwrap();
    let db = open_zero_budget(&dir).await;
    seed_one_row(&db).await;

    let tx1 = db.begin().await.unwrap();
    db.execute_in_tx("UPDATE t SET n = n + 10", &tx1)
        .await
        .expect("tx1 first write must succeed");
    db.rollback(tx1).await.expect("tx1 rollback");

    let tx2 = db.begin().await.unwrap();
    db.execute_in_tx("UPDATE t SET n = n + 20", &tx2)
        .await
        .expect("tx2 first write must succeed after rollback released the gate");
    db.commit(tx2).await.expect("tx2 commit");
    assert_eq!(
        scalar_int(&db, "SELECT n FROM t WHERE id = 1").await,
        20,
        "only tx2's effect must land"
    );

    close_and_release(db).await;
}

// ---------------------------------------------------------------------------
// Iteration 005（T13 / ISS58）：CALL 参与库写闸门 + 放弃自愈触发点
// ---------------------------------------------------------------------------

use rtsql::database::{OperationContext, OperationHandler};
use rtsql::pipeline::execute_stage_routed;

/// 按目录内文件名打开零预算库（三库夹具用——两主库各自独立文件/闸门）。
async fn open_zero_budget_named(dir: &TempDir, name: &str) -> Database {
    Database::open_with_lock_wait(
        &dir.path().join(name),
        IsolationLevel::RepeatableRead,
        None,
        Some(Duration::ZERO),
    )
    .await
    .unwrap()
}

/// 跨主句柄共享附加 Arc 夹具：main1 / main2（各自独立文件、独立主库闸门）
/// 共享同一附加库 other（Some(0)）——附加文件互斥缺口只在跨主句柄共享附加
/// `Arc<Database>` 的 lib 面可达（AttachRoute 公开 API）。附加库 u(id, n)
/// 空表；两主库各持 route 键 "o"。
#[allow(clippy::type_complexity)]
async fn shared_target_fixture() -> (
    TempDir,
    Database,
    Database,
    Arc<Database>,
    AttachRoute,
    AttachRoute,
) {
    let dir = TempDir::new().unwrap();
    let main1 = open_zero_budget_named(&dir, "main1.db").await;
    let main2 = open_zero_budget_named(&dir, "main2.db").await;
    let other = open_zero_budget_named(&dir, "other.db").await;
    exec_ok(&other, "CREATE TABLE u (id INT PRIMARY KEY, n INT)").await;
    let other = Arc::new(other);
    let route_for = |db: &Arc<Database>| -> AttachRoute {
        let mut dbs = HashMap::new();
        dbs.insert("o".to_string(), db.clone());
        AttachRoute::new(dbs)
    };
    let route1 = route_for(&other);
    let route2 = route_for(&other);
    (dir, main1, main2, other, route1, route2)
}

/// 写行 handler：把两个实参按 (id, n) 写进 `table`（caller_operation_test
/// `write_two_args_handler` 同型）。
fn write_pair_handler(table: &'static str) -> OperationHandler {
    Arc::new(move |ctx: OperationContext, args: Vec<Value>| {
        Box::pin(async move {
            ctx.write_row(table, vec![args[0].clone(), args[1].clone()])
                .await
        })
    })
}

/// 读附加库 (id, n) 行集（auto-commit 直读——附加文件读路径不经闸门）。
async fn attached_rows(other: &Database, sql: &str) -> Vec<(i64, i64)> {
    match other.execute_sql(sql).await {
        Ok(SqlOutcome::Rows { rows, .. }) => rows
            .iter()
            .map(|row| match (&row[0], &row[1]) {
                (Value::Int(id), Value::Int(n)) => (*id, *n),
                (a, b) => panic!("{sql:?}: expected Int pair, got ({a:?}, {b:?})"),
            })
            .collect(),
        other_outcome => panic!("{sql:?} must return rows: {other_outcome:?}"),
    }
}

/// 断言 `DatabaseLocked` 族（`database is locked: ` 文案）。
fn assert_database_locked(err: rtsql::SqlError, context: &str) {
    assert!(
        err.message.contains("database is locked"),
        "{context} must name the DatabaseLocked family, got: {err:?}"
    );
}

/// T13-a 方向 1（A19 / S24a；RED = 现状 CALL 行中 M2 路由写成功落地，互斥
/// 缺失）：CALL（main1，handler 写 o.u 行 (1,10) 后于 oneshot 控点停留）
/// 行中，main2 显式事务路由写 o.u 零预算即时判定 → `DatabaseLocked`
///（参与库闸门被 CALL 登记持有）；oneshot 放行 → CALL 收口提交（roster
/// 释放全员闸门）→ 同事务重试成功；两写者先后完整落地（终值零丢失更新）。
/// main2 侧即 `:1546` 参与闸门持有面的在案复用；CALL 收口后的零预算重试
/// 成功即「CALL 登记的参与闸门经终结路径释放」的直接证明。
#[tokio::test]
async fn call_attached_write_excludes_routed_in_tx_writer() {
    let (_dir, main1, main2, other, route1, route2) = shared_target_fixture().await;

    // handler：写 (1,10) 后等测试放行（Notify 确定性控点——permit 在等待前
    // 到达也成立，无时序窗）。
    let landed = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let landed_for_test = landed.clone();
    let release_for_test = release.clone();
    let hold_handler: OperationHandler =
        Arc::new(move |ctx: OperationContext, args: Vec<Value>| {
            let landed = landed.clone();
            let release = release.clone();
            Box::pin(async move {
                ctx.write_row("o.u", vec![args[0].clone(), args[1].clone()])
                    .await?;
                landed.notify_one();
                release.notified().await;
                Ok(())
            })
        });
    main1
        .register_operation("gate_hold", 2, hold_handler)
        .expect("register");

    let (call_plan, call_routed) = routed_plan(&main1, &route1, "CALL gate_hold(1, 10)").await;
    let caller = main1.clone();
    let call_task =
        tokio::spawn(async move { execute_stage_routed(&caller, call_plan, &call_routed).await });
    landed_for_test.notified().await;

    // CALL 行中：main2 显式事务路由首写零预算即时判定（现状成功 = RED）。
    let tx2 = main2.begin().await.unwrap();
    let (plan, routed) = routed_plan(&main2, &route2, "INSERT INTO o.u VALUES (2, 20)").await;
    let blocked = execute_stage_in_tx_routed(&main2, plan, tx2.id(), &routed).await;
    let err = blocked
        .expect_err("M2 routed write must be excluded while CALL holds the participant gate");
    assert_database_locked(err, "M2 routed write during CALL");

    // 放行 CALL：提交收口释放参与闸门，main2 同事务重试成功（零预算）。
    release_for_test.notify_one();
    let call_outcome = call_task
        .await
        .expect("call task must finish after release")
        .expect("CALL must commit after release");
    assert_eq!(
        call_outcome,
        SqlOutcome::AffectedRows(1),
        "CALL must report its single write_row"
    );
    let (plan, routed) = routed_plan(&main2, &route2, "INSERT INTO o.u VALUES (2, 20)").await;
    execute_stage_in_tx_routed(&main2, plan, tx2.id(), &routed)
        .await
        .expect("M2 retry must succeed after CALL released the participant gate");
    main2.commit(tx2).await.expect("M2 commit");

    // 两写者先后完整落地：终值零丢失更新。
    assert_eq!(
        attached_rows(&other, "SELECT id, n FROM u ORDER BY id").await,
        vec![(1, 10), (2, 20)],
        "both writers must land in order without lost updates"
    );

    close_and_release(main1).await;
    close_and_release(main2).await;
    close_and_release_arc(other).await;
}

/// T13-a 方向 2（A19 / S24b；RED = 现状路由写者持闸门行中 CALL 成功）：
/// main2 显式事务路由写 o.u 先取得参与库闸门（语句返回、注册表持至终结），
/// main1 的 CALL `write_row` 零预算即时 `DatabaseLocked`；main2 提交释放后
/// CALL 重试完成，两写者落地。
#[tokio::test]
async fn routed_in_tx_writer_excludes_call_attached_write() {
    let (_dir, main1, main2, other, route1, route2) = shared_target_fixture().await;

    // main2 先持参与库闸门：显式事务路由首写成功，闸门登记持至终结。
    let tx2 = main2.begin().await.unwrap();
    let (plan, routed) = routed_plan(&main2, &route2, "INSERT INTO o.u VALUES (2, 20)").await;
    execute_stage_in_tx_routed(&main2, plan, tx2.id(), &routed)
        .await
        .expect("M2 routed first write must succeed and take the participant gate");

    // CALL 的 write_row 零预算即时判定（现状成功 = RED）。
    main1
        .register_operation("gate_hold", 2, write_pair_handler("o.u"))
        .expect("register");
    let (call_plan, call_routed) = routed_plan(&main1, &route1, "CALL gate_hold(1, 10)").await;
    let caller = main1.clone();
    let call_result =
        tokio::spawn(async move { execute_stage_routed(&caller, call_plan, &call_routed).await })
            .await
            .expect("call task");
    let err =
        call_result.expect_err("CALL write_row must time out while M2 holds the participant gate");
    assert_database_locked(err, "CALL write_row during M2 tx");

    // main2 提交释放后 CALL 重试完成；两写者先后落地。
    main2
        .commit(tx2)
        .await
        .expect("M2 commit releases the gate");
    let (call_plan, call_routed) = routed_plan(&main1, &route1, "CALL gate_hold(1, 10)").await;
    match execute_stage_routed(&main1, call_plan, &call_routed).await {
        Ok(SqlOutcome::AffectedRows(count)) => assert_eq!(count, 1),
        other_outcome => panic!("CALL retry must run after gate release: {other_outcome:?}"),
    }
    assert_eq!(
        attached_rows(&other, "SELECT id, n FROM u ORDER BY id").await,
        vec![(1, 10), (2, 20)],
        "M2 committed row and retried CALL row must both land"
    );

    close_and_release(main1).await;
    close_and_release(main2).await;
    close_and_release_arc(other).await;
}

/// T13-b（A20 / S24c；两步 RED 的第二步——闸门落地后 RED = 现状重跑
/// `DatabaseLocked`）：CALL 行中放弃（handler 写 (1,10) 后永久挂起，行落
/// 地信号后 abort；await JoinHandle 保证守卫析构登记完成）→ 同文件重跑同
/// CALL（CALL-only 路径，不经路由 DML/checkpoint/backup）：放弃的行零落地
///（重跑同 id 经 PK 门成功即证明回滚）、终值单行一致、参与闸门随后可被
/// 零预算路由首写取得（自愈后释放面完好）。
#[tokio::test]
async fn abandoned_call_participant_gate_self_heals_on_next_call() {
    let (_dir, main1, main2, other, route1, route2) = shared_target_fixture().await;

    let landed = Arc::new(tokio::sync::Notify::new());
    let landed_for_test = landed.clone();
    let hang_handler: OperationHandler =
        Arc::new(move |ctx: OperationContext, args: Vec<Value>| {
            let landed = landed.clone();
            Box::pin(async move {
                ctx.write_row("o.u", vec![args[0].clone(), args[1].clone()])
                    .await?;
                landed.notify_one();
                std::future::pending::<()>().await;
                Ok(())
            })
        });
    main1
        .register_operation("gate_hold", 2, hang_handler)
        .expect("register");
    // 自愈重跑用同写行为的非挂起 handler（放弃形态的挂起点只属于被放弃的
    // CALL——重跑 CALL 必须能收口；同一文件、同一行值、CALL-only 路径不变）。
    main1
        .register_operation("gate_write", 2, write_pair_handler("o.u"))
        .expect("register");

    // CALL 行中放弃：行 1 落地信号（闸门已登记）→ abort → await JoinHandle
    //（future 丢弃完成，守卫析构链同步走完——参与库登记 + 闸门残闸）。
    let (call_plan, call_routed) = routed_plan(&main1, &route1, "CALL gate_hold(1, 10)").await;
    let caller = main1.clone();
    let call_task =
        tokio::spawn(async move { execute_stage_routed(&caller, call_plan, &call_routed).await });
    landed_for_test.notified().await;
    call_task.abort();
    let _ = call_task.await;

    // 自愈重跑：同文件同 CALL（CALL-only 路径；现状残闸 = RED DatabaseLocked）。
    let (retry_plan, retry_routed) = routed_plan(&main1, &route1, "CALL gate_write(1, 10)").await;
    match execute_stage_routed(&main1, retry_plan, &retry_routed).await {
        Ok(SqlOutcome::AffectedRows(count)) => assert_eq!(count, 1),
        other_outcome => panic!(
            "next CALL on the same file must self-heal without any other trigger point: {other_outcome:?}"
        ),
    }

    // 放弃的行零落地：重跑同 id 经 PK 门成功 + 终值单行（重跑行）。
    assert_eq!(
        attached_rows(&other, "SELECT id, n FROM u ORDER BY id").await,
        vec![(1, 10)],
        "only the retried row may land; the abandoned write must be rolled back"
    );

    // 自愈后释放面完好：参与闸门已被重跑 CALL 的提交释放，零预算路由首写
    // 即时成功。
    let tx2 = main2.begin().await.unwrap();
    let (plan, routed) = routed_plan(&main2, &route2, "INSERT INTO o.u VALUES (2, 20)").await;
    execute_stage_in_tx_routed(&main2, plan, tx2.id(), &routed)
        .await
        .expect("participant gate must be released after the self-healed CALL commits");
    main2.commit(tx2).await.expect("M2 commit");

    close_and_release(main1).await;
    close_and_release(main2).await;
    close_and_release_arc(other).await;
}

/// T13-c ①（A21 / S24e；改动前后都 GREEN——002 叶纪律对 CALL 路径的在案
/// 延续）：M 显式事务首写持主库闸门行中，同句柄 auto-commit CALL 经语句叶
/// 主库闸门零预算即时 `DatabaseLocked`（CALL ∈ write_plan_kind，同一叶同一
/// 预算通道）；rollback 释放后 CALL 正常执行。
#[tokio::test]
async fn call_respects_primary_gate_discipline_of_explicit_tx() {
    let (_dir, main1, main2, other, _route1, _route2) = shared_target_fixture().await;
    exec_ok(&main1, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    exec_ok(&main1, "INSERT INTO t VALUES (1, 0)").await;
    main1
        .register_operation("noop", 0, {
            Arc::new(|_ctx: OperationContext, _args: Vec<Value>| Box::pin(async { Ok(()) }))
        })
        .expect("register");

    let tx1 = main1.begin().await.unwrap();
    main1
        .execute_in_tx("UPDATE t SET n = n + 10", &tx1)
        .await
        .expect("tx1 first write must succeed (primary gate held)");

    let blocked = main1
        .execute_sql("CALL noop()")
        .await
        .expect_err("auto-commit CALL must time out on the primary gate held by the explicit tx");
    assert_database_locked(blocked, "CALL during explicit tx");

    main1
        .rollback(tx1)
        .await
        .expect("rollback releases the gate");
    match main1.execute_sql("CALL noop()").await {
        Ok(SqlOutcome::AffectedRows(count)) => assert_eq!(count, 0),
        other_outcome => {
            panic!("CALL must run after rollback released the gate: {other_outcome:?}")
        }
    }

    close_and_release(main1).await;
    close_and_release(main2).await;
    close_and_release_arc(other).await;
}

/// T13-c ②（A21 / S24e；改动前后都 GREEN——组释放面覆盖 CALL 登记点的
/// 显式交互断言）：auto-commit CALL 写 o.u 提交后、显式事务 CALL + 回滚后，
/// main2 对 o.u 的零预算路由首写均成功（CALL 收口经 roster 组释放的直接
/// 证明——任一登记漏释放即 DatabaseLocked）。
#[tokio::test]
async fn call_registered_gates_released_by_commit_and_rollback() {
    let (_dir, main1, main2, other, route1, route2) = shared_target_fixture().await;
    main1
        .register_operation("gate_hold", 2, write_pair_handler("o.u"))
        .expect("register");

    // auto-commit CALL → 提交 → main2 零预算路由首写成功。
    let (call_plan, call_routed) = routed_plan(&main1, &route1, "CALL gate_hold(1, 10)").await;
    match execute_stage_routed(&main1, call_plan, &call_routed).await {
        Ok(SqlOutcome::AffectedRows(count)) => assert_eq!(count, 1),
        other_outcome => panic!("auto-commit CALL must run: {other_outcome:?}"),
    }
    let tx2 = main2.begin().await.unwrap();
    let (plan, routed) = routed_plan(&main2, &route2, "INSERT INTO o.u VALUES (3, 30)").await;
    execute_stage_in_tx_routed(&main2, plan, tx2.id(), &routed)
        .await
        .expect("participant gate must be released by the CALL's commit");
    main2.commit(tx2).await.expect("M2 commit");

    // 显式事务 CALL（会话 tx 键登记）→ 回滚 → main2 零预算路由首写再成功。
    let txm = main1.begin().await.unwrap();
    let (call_plan, call_routed) = routed_plan(&main1, &route1, "CALL gate_hold(2, 20)").await;
    match execute_stage_in_tx_routed(&main1, call_plan, txm.id(), &call_routed).await {
        Ok(SqlOutcome::AffectedRows(count)) => assert_eq!(count, 1),
        other_outcome => panic!("explicit-tx CALL must run: {other_outcome:?}"),
    }
    main1.rollback(txm).await.expect("session rollback");
    let tx3 = main2.begin().await.unwrap();
    let (plan, routed) = routed_plan(&main2, &route2, "INSERT INTO o.u VALUES (4, 40)").await;
    execute_stage_in_tx_routed(&main2, plan, tx3.id(), &routed)
        .await
        .expect("participant gate must be released by the session rollback");
    main2.commit(tx3).await.expect("M2 second commit");

    // 终值：CALL 提交行 + 两个 main2 路由行；回滚的 CALL 行不落地。
    assert_eq!(
        attached_rows(&other, "SELECT id, n FROM u ORDER BY id").await,
        vec![(1, 10), (3, 30), (4, 40)],
        "committed CALL row and routed rows must land; rolled-back CALL row must not"
    );

    close_and_release(main1).await;
    close_and_release(main2).await;
    close_and_release_arc(other).await;
}

/// T13-c ③（A21 / S24d；改动前后都 GREEN）：F 闸门持有期间（main2 显式
/// 事务路由写行中），main1 对 o.u 的 SELECT 正常返回——附加库读路径不受
/// 闸门影响。
#[tokio::test]
async fn attached_read_unaffected_while_participant_gate_held() {
    let (_dir, main1, main2, other, route1, route2) = shared_target_fixture().await;

    let tx2 = main2.begin().await.unwrap();
    let (plan, routed) = routed_plan(&main2, &route2, "INSERT INTO o.u VALUES (2, 20)").await;
    execute_stage_in_tx_routed(&main2, plan, tx2.id(), &routed)
        .await
        .expect("M2 routed write must hold the participant gate");

    // 闸门持有期间读正常返回（不阻塞、不报 DatabaseLocked）；MS69 默认 RR
    // 合同下未提交版本对并发语句视图不可见。
    assert!(
        attached_rows(&other, "SELECT id, n FROM u ORDER BY id")
            .await
            .is_empty(),
        "attached reads must run while the write gate is held and exclude uncommitted writes"
    );
    let (read_plan, read_routed) = routed_plan(&main1, &route1, "SELECT id FROM o.u").await;
    match execute_stage_routed(&main1, read_plan, &read_routed).await {
        Ok(SqlOutcome::Rows { rows, .. }) => {
            assert!(rows.is_empty(), "routed read must exclude the uncommitted row");
        }
        other_outcome => panic!("routed read must run while gate held: {other_outcome:?}"),
    }

    main2.commit(tx2).await.expect("M2 commit");
    assert_eq!(
        attached_rows(&other, "SELECT id, n FROM u ORDER BY id").await,
        vec![(2, 20)],
        "committed row must be visible to later reads"
    );
    close_and_release(main1).await;
    close_and_release(main2).await;
    close_and_release_arc(other).await;
}

// ---------------------------------------------------------------------------
// Iteration 006（T14 / ISS59）：auto-commit 路由 DML 附加目标写闸门
// ---------------------------------------------------------------------------

/// T14-a 方向 A（A22 / S25a；RED = 现状 auto-commit 路由 DML 行中成功落地，
/// 互斥缺失）：main1 显式事务路由写 o.u (1,10) 成功（002 `:1546` 参与闸门
/// 登记、语句返回闸门持至终结）行中，main2 auto-commit 路由
/// `INSERT INTO o.u VALUES (2, 20)`（`execute_stage_routed`）零预算即时判定
/// → `DatabaseLocked`（目标库写闸门被 main1 显式事务持有）；main1 提交释放
/// 后 main2 重试成功、两写者先后完整落地（终值零丢失更新）。main2 重试成功
/// 即「目标闸门可经既有终结路径到达」的直接证明。
#[tokio::test]
async fn auto_commit_routed_dml_excluded_while_participant_gate_held() {
    let (_dir, main1, main2, other, route1, route2) = shared_target_fixture().await;

    // main1 显式事务路由首写：取得参与库闸门（登记持至终结）。
    let tx1 = main1.begin().await.unwrap();
    let (plan, routed) = routed_plan(&main1, &route1, "INSERT INTO o.u VALUES (1, 10)").await;
    execute_stage_in_tx_routed(&main1, plan, tx1.id(), &routed)
        .await
        .expect("M1 routed first write must succeed and hold the participant gate");

    // 行中：main2 auto-commit 路由写零预算即时判定（现状成功 = RED）。
    let (plan, routed) = routed_plan(&main2, &route2, "INSERT INTO o.u VALUES (2, 20)").await;
    let err = execute_stage_routed(&main2, plan, &routed)
        .await
        .expect_err("auto-commit routed DML must be excluded while M1 holds the gate");
    assert_database_locked(err, "auto-commit routed DML during M1 tx");

    // main1 提交释放后 main2 重试成功；两写者先后完整落地。
    main1
        .commit(tx1)
        .await
        .expect("M1 commit releases the gate");
    let (plan, routed) = routed_plan(&main2, &route2, "INSERT INTO o.u VALUES (2, 20)").await;
    match execute_stage_routed(&main2, plan, &routed).await {
        Ok(SqlOutcome::AffectedRows(count)) => assert_eq!(count, 1),
        other_outcome => panic!("retry must succeed after gate release: {other_outcome:?}"),
    }
    assert_eq!(
        attached_rows(&other, "SELECT id, n FROM u ORDER BY id").await,
        vec![(1, 10), (2, 20)],
        "both writers must land in order without lost updates"
    );

    close_and_release(main1).await;
    close_and_release(main2).await;
    close_and_release_arc(other).await;
}

/// T14-a 方向 B（A22 / S25b；RED = 现状 CALL 行中 auto-commit 路由写成功）：
/// main1 CALL（handler 写 o.u (1,10) 后于 Notify 控点停留）行中持参与闸门
///（005 `write_row` 参与面登记），main2 auto-commit 路由写零预算即时判定 →
/// `DatabaseLocked`；放行 CALL 收口提交（roster 释放全员闸门）后 main2 重试
/// 成功、两写者先后完整落地。
#[tokio::test]
async fn auto_commit_routed_dml_excluded_while_call_participant_gate_held() {
    let (_dir, main1, main2, other, route1, route2) = shared_target_fixture().await;

    let landed = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let landed_for_test = landed.clone();
    let release_for_test = release.clone();
    let hold_handler: OperationHandler =
        Arc::new(move |ctx: OperationContext, args: Vec<Value>| {
            let landed = landed.clone();
            let release = release.clone();
            Box::pin(async move {
                ctx.write_row("o.u", vec![args[0].clone(), args[1].clone()])
                    .await?;
                landed.notify_one();
                release.notified().await;
                Ok(())
            })
        });
    main1
        .register_operation("gate_hold", 2, hold_handler)
        .expect("register");

    let (call_plan, call_routed) = routed_plan(&main1, &route1, "CALL gate_hold(1, 10)").await;
    let caller = main1.clone();
    let call_task =
        tokio::spawn(async move { execute_stage_routed(&caller, call_plan, &call_routed).await });
    landed_for_test.notified().await;

    // CALL 行中：main2 auto-commit 路由写零预算即时判定（现状成功 = RED）。
    let (plan, routed) = routed_plan(&main2, &route2, "INSERT INTO o.u VALUES (2, 20)").await;
    let err = execute_stage_routed(&main2, plan, &routed)
        .await
        .expect_err("auto-commit routed DML must be excluded while CALL holds the gate");
    assert_database_locked(err, "auto-commit routed DML during CALL");

    // 放行 CALL：提交收口释放参与闸门，main2 重试成功。
    release_for_test.notify_one();
    let call_outcome = call_task
        .await
        .expect("call task must finish after release")
        .expect("CALL must commit after release");
    assert_eq!(call_outcome, SqlOutcome::AffectedRows(1));
    let (plan, routed) = routed_plan(&main2, &route2, "INSERT INTO o.u VALUES (2, 20)").await;
    match execute_stage_routed(&main2, plan, &routed).await {
        Ok(SqlOutcome::AffectedRows(count)) => assert_eq!(count, 1),
        other_outcome => {
            panic!("retry must succeed after CALL released the gate: {other_outcome:?}")
        }
    }
    assert_eq!(
        attached_rows(&other, "SELECT id, n FROM u ORDER BY id").await,
        vec![(1, 10), (2, 20)],
        "both writers must land in order without lost updates"
    );

    close_and_release(main1).await;
    close_and_release(main2).await;
    close_and_release_arc(other).await;
}

/// T14-b（A23 / S25c；改动前后均 GREEN——完成态零残留合成证明）：main2
/// auto-commit 路由写 o.u 完成后，main1 侧零预算判定即时成功——显式事务
/// 路由首写（002 参与闸门获取不被残闸阻塞）、auto-commit CALL `write_row`
///（005 参与面不被阻塞）、显式事务 CALL + 回滚（回滚行不落地）。
#[tokio::test]
async fn auto_commit_routed_dml_release_leaves_no_residual_gate() {
    let (_dir, main1, main2, other, route1, route2) = shared_target_fixture().await;
    main1
        .register_operation("gate_hold", 2, write_pair_handler("o.u"))
        .expect("register");

    // main2 auto-commit 路由写完成：闸门随语句事务终结释放（零残留前提）。
    let (plan, routed) = routed_plan(&main2, &route2, "INSERT INTO o.u VALUES (2, 20)").await;
    match execute_stage_routed(&main2, plan, &routed).await {
        Ok(SqlOutcome::AffectedRows(count)) => assert_eq!(count, 1),
        other_outcome => panic!("auto-commit routed DML must run: {other_outcome:?}"),
    }

    // main1 显式事务路由首写零预算即时成功（无残闸）。
    let tx1 = main1.begin().await.unwrap();
    let (plan, routed) = routed_plan(&main1, &route1, "INSERT INTO o.u VALUES (1, 10)").await;
    execute_stage_in_tx_routed(&main1, plan, tx1.id(), &routed)
        .await
        .expect("participant gate must be free after auto-commit routed DML finished");
    main1.commit(tx1).await.expect("M1 commit");

    // main1 auto-commit CALL write_row 零预算即时成功（无残闸）。
    let (call_plan, call_routed) = routed_plan(&main1, &route1, "CALL gate_hold(3, 30)").await;
    match execute_stage_routed(&main1, call_plan, &call_routed).await {
        Ok(SqlOutcome::AffectedRows(count)) => assert_eq!(count, 1),
        other_outcome => {
            panic!("CALL must run after auto-commit routed DML finished: {other_outcome:?}")
        }
    }

    // 显式事务 CALL + 回滚：组回滚纪律既有面——回滚行 (4,40) 不落地。
    let txm = main1.begin().await.unwrap();
    let (call_plan, call_routed) = routed_plan(&main1, &route1, "CALL gate_hold(4, 40)").await;
    match execute_stage_in_tx_routed(&main1, call_plan, txm.id(), &call_routed).await {
        Ok(SqlOutcome::AffectedRows(count)) => assert_eq!(count, 1),
        other_outcome => panic!("explicit-tx CALL must run: {other_outcome:?}"),
    }
    main1.rollback(txm).await.expect("session rollback");

    assert_eq!(
        attached_rows(&other, "SELECT id, n FROM u ORDER BY id").await,
        vec![(1, 10), (2, 20), (3, 30)],
        "committed rows must land in order; the rolled-back CALL row must not"
    );

    close_and_release(main1).await;
    close_and_release(main2).await;
    close_and_release_arc(other).await;
}

/// T14-c（A23 / S25d；改动前后均 GREEN）：CALL 行中持闸门（Notify 控点），
/// main2 对附加库的直读与路由读（`SELECT` 经 `execute_stage_routed`）正常
/// 返回——附加库读路径不受闸门影响。
#[tokio::test]
async fn attached_reads_unaffected_while_call_holds_gate() {
    let (_dir, main1, main2, other, route1, route2) = shared_target_fixture().await;

    let landed = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let landed_for_test = landed.clone();
    let release_for_test = release.clone();
    let hold_handler: OperationHandler =
        Arc::new(move |ctx: OperationContext, args: Vec<Value>| {
            let landed = landed.clone();
            let release = release.clone();
            Box::pin(async move {
                ctx.write_row("o.u", vec![args[0].clone(), args[1].clone()])
                    .await?;
                landed.notify_one();
                release.notified().await;
                Ok(())
            })
        });
    main1
        .register_operation("gate_hold", 2, hold_handler)
        .expect("register");

    let (call_plan, call_routed) = routed_plan(&main1, &route1, "CALL gate_hold(1, 10)").await;
    let caller = main1.clone();
    let call_task =
        tokio::spawn(async move { execute_stage_routed(&caller, call_plan, &call_routed).await });
    landed_for_test.notified().await;

    // 闸门持有期间读正常返回（不阻塞、不报 DatabaseLocked）；MS69 默认 RR
    // 合同下 CALL 的未提交写对并发语句视图不可见。
    assert!(
        attached_rows(&other, "SELECT id, n FROM u ORDER BY id")
            .await
            .is_empty(),
        "attached direct reads must run while the write gate is held and exclude uncommitted writes"
    );
    let (read_plan, read_routed) = routed_plan(&main2, &route2, "SELECT id FROM o.u").await;
    match execute_stage_routed(&main2, read_plan, &read_routed).await {
        Ok(SqlOutcome::Rows { rows, .. }) => {
            assert!(rows.is_empty(), "routed read must exclude the uncommitted row");
        }
        other_outcome => {
            panic!("routed read must run while CALL holds the gate: {other_outcome:?}")
        }
    }

    release_for_test.notify_one();
    call_task
        .await
        .expect("call task must finish after release")
        .expect("CALL must commit after release");
    assert_eq!(
        attached_rows(&other, "SELECT id, n FROM u ORDER BY id").await,
        vec![(1, 10)],
        "CALL's committed row must be visible after release"
    );
    close_and_release(main1).await;
    close_and_release(main2).await;
    close_and_release_arc(other).await;
}

/// T14-d（A24 / S25e；GREEN 保持 + 显式交互断言）：①主库目标 ptr_eq 回落
/// 分支零改动——CALL（持附加闸门）行中与空场两态，main2 auto-commit 路由写
/// **主库表**均成功（不取附加闸门、不受其影响）；同句柄显式事务持主库闸门
/// 时 auto-commit 主库写零预算 `DatabaseLocked` 由 002
/// `auto_commit_write_times_out_while_tx_holds_gate` 既有用例锁定（本 Cycle
/// 零断言变化）。②InsertSelect 归一递归——`INSERT INTO o.u SELECT ...`
/// 路由形态空场执行成功、终值正确（目标闸门单次获取；若存在双取自锁即零
/// 预算显形 `DatabaseLocked`）。
#[tokio::test]
async fn main_target_routed_write_and_insert_select_recursion_unaffected() {
    let (_dir, main1, main2, other, route1, route2) = shared_target_fixture().await;
    exec_ok(&main2, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    exec_ok(&main2, "INSERT INTO t VALUES (7, 70)").await;

    // ① 持闸门者行中（CALL 控点持附加闸门）：主库目标路由写成功。
    let landed = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let landed_for_test = landed.clone();
    let release_for_test = release.clone();
    let hold_handler: OperationHandler =
        Arc::new(move |ctx: OperationContext, args: Vec<Value>| {
            let landed = landed.clone();
            let release = release.clone();
            Box::pin(async move {
                ctx.write_row("o.u", vec![args[0].clone(), args[1].clone()])
                    .await?;
                landed.notify_one();
                release.notified().await;
                Ok(())
            })
        });
    main1
        .register_operation("gate_hold", 2, hold_handler)
        .expect("register");
    let (call_plan, call_routed) = routed_plan(&main1, &route1, "CALL gate_hold(1, 10)").await;
    let caller = main1.clone();
    let call_task =
        tokio::spawn(async move { execute_stage_routed(&caller, call_plan, &call_routed).await });
    landed_for_test.notified().await;

    let (plan, routed) = routed_plan(&main2, &route2, "INSERT INTO t VALUES (8, 80)").await;
    match execute_stage_routed(&main2, plan, &routed).await {
        Ok(SqlOutcome::AffectedRows(count)) => assert_eq!(count, 1),
        other_outcome => panic!(
            "main-target routed DML must be unaffected by the attached gate: {other_outcome:?}"
        ),
    }

    // 放行 CALL 收口，附加闸门释放。
    release_for_test.notify_one();
    let call_outcome = call_task
        .await
        .expect("call task must finish after release")
        .expect("CALL must commit after release");
    assert_eq!(call_outcome, SqlOutcome::AffectedRows(1));

    // ② InsertSelect 归一递归：附加目标空场单次获取（GREEN 面）。
    let (plan, routed) = routed_plan(&main2, &route2, "INSERT INTO o.u SELECT id, n FROM t").await;
    match execute_stage_routed(&main2, plan, &routed).await {
        Ok(SqlOutcome::AffectedRows(count)) => assert_eq!(count, 2),
        other_outcome => {
            panic!("routed INSERT SELECT must take the target gate exactly once: {other_outcome:?}")
        }
    }
    assert_eq!(
        attached_rows(&other, "SELECT id, n FROM u ORDER BY id").await,
        vec![(1, 10), (7, 70), (8, 80)],
        "CALL row and normalized INSERT SELECT rows must all land"
    );

    // ① 空场（闸门全释放）主库目标路由写再成功。
    let (plan, routed) = routed_plan(&main2, &route2, "INSERT INTO t VALUES (9, 90)").await;
    match execute_stage_routed(&main2, plan, &routed).await {
        Ok(SqlOutcome::AffectedRows(count)) => assert_eq!(count, 1),
        other_outcome => {
            panic!("main-target routed DML must run in the empty field: {other_outcome:?}")
        }
    }

    close_and_release(main1).await;
    close_and_release(main2).await;
    close_and_release_arc(other).await;
}
