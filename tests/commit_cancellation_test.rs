//! MS70 Iteration 002（T5 / ISS102）：组提交决议前取消矩阵（`group_window`
//! 暂停点）与崩溃式重开一致性。
//!
//! 依赖 `transaction::commit_window`（提交窗）的用例仅测试构建可达，已迁移
//! 至 crate 内联测试 `transaction::commit_window::tests`；本文件只保留依赖
//! `group_window` 暂停点的组协议取消用例。
//!
//! 断言只观察真实行为：错误/返回、运行期查询行、活跃集、WAL 记录与崩溃式
//! 重开（`wal.shutdown` + drop，不 `close`）后的行。等待只以暂停门 `reached()`
//! 为锚点，超时仅作夹具防死锁报错，不作行为判据。

use rtsql::database::Database;
use rtsql::parser::parse_sql;
use rtsql::pipeline::{
    execute_stage_in_tx_routed, plan_stage_routed, AttachRoute, RoutedTables,
};
use rtsql::transaction::group_window::{
    arm_group_prepare_window, GroupWindowGate,
};
use rtsql::wal::{WalReader, WalRecord};
use rtsql::{SqlOutcome, Value};
use std::collections::HashMap;
use std::path::Path;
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
