//! change ms60-cross-file-commit Iteration 003 / Cycle 000（T10 / R1、R2、R12）：
//! 语句级端到端崩溃 / 取消矩阵——S2 四窗（语句层复验）、S5 取消两态、
//! S10 决议后参与者刷盘失败自愈、R12 单文件见证、CLI SIGKILL 崩溃形态。
//!
//! 语句级 = `Database::commit` 经参与注册表分流 + 路由语句执行（lib 管线
//! 真实文件）；受控定位沿用 T7 已接受的两枚暂停点（按主库 db 路径布防、
//! 一次消费、默认不生效）与 `WalFsync` 注入，句柄 drop 不 close 为崩溃
//! 形态（`ddl_crash_recovery_test.rs` 先例）。暂停点为进程内布防——CLI
//! spawn 形态的取消 / 崩溃经真实信号（SIGKILL / SIGTERM）覆盖，SIGTERM
//! 联动回滚见 `group_tx_session_test.rs`（S7）。
//!
//! 本任务零产品代码改动（`src/**` 不在本任务 diff）。

#![cfg(all(feature = "network", feature = "cli"))]
use rtsql::database::{CommitOutcome, Database};
use rtsql::parser::parse_sql;
use rtsql::pipeline::{execute_stage_in_tx_routed, plan_stage_routed, AttachRoute, RoutedTables};
use rtsql::storage::IoFailPoint;
use rtsql::transaction::group_window::{
    arm_group_decision_window, arm_group_prepare_window, GroupWindowGate,
};
use rtsql::wal::{GroupVerdict, WalReader, WalRecord};
use rtsql::{PhysicalPlan, SqlOutcome, Value};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;
use tempfile::{tempdir, TempDir};

/// 断言单条 SQL 成功。
async fn ok(db: &Database, sql: &str) {
    if let Err(e) = db.execute_sql(sql).await {
        panic!("{sql} must succeed: {}", e.message);
    }
}

/// 查询行集。
async fn rows(db: &Database, sql: &str) -> Vec<Vec<Value>> {
    match db.execute_sql(sql).await {
        Ok(SqlOutcome::Rows { rows, .. }) => rows,
        other => panic!("{sql} must return rows: {other:?}"),
    }
}

/// 直读某库 WAL 全部记录。
fn wal_records(db_path: &Path) -> Vec<WalRecord> {
    let mut reader = WalReader::open(&db_path.with_extension("wal")).unwrap();
    reader.read_all().unwrap()
}

/// 等待暂停点到达（先例 tests/group_commit_protocol_test.rs）。
async fn wait_reached(gate: &GroupWindowGate) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !gate.reached() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("window must be reached within 5 seconds");
}

/// 等待 WAL 出现匹配记录（先例 tests/group_commit_protocol_test.rs）。
async fn wait_wal_has(db_path: &Path, what: &str, mut pred: impl FnMut(&WalRecord) -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if wal_records(db_path).iter().any(&mut pred) {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}"));
}

/// 等待成员各自活跃集不含其 tx id（收敛 / unwind 完成锚点）。
async fn wait_members_out_of_active_sets(members: &[(&Database, u64)]) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let mut all_out = true;
            for (db, tx_id) in members {
                if db
                    .transaction_manager
                    .active_transactions()
                    .await
                    .contains(tx_id)
                {
                    all_out = false;
                }
            }
            if all_out {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("member active sets must empty within 5 seconds");
}

/// 计划期路由判定（先例 tests/cross_db_dml_test.rs `routed_plan`）。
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

/// 双文件语句级现场：建库 + 建表 + 种子（attached `o`：u(id,tag) =
/// (1,'x'),(9,'y')）；返回 (dir, main_path, other_path)。库实例由用例
/// 自行开启（隔离级 / 生命周期各窗不同）。
fn matrix_fixture() -> (TempDir, PathBuf, PathBuf) {
    let dir = tempdir().unwrap();
    let main_path = dir.path().join("main.db");
    let other_path = dir.path().join("other.db");
    (dir, main_path, other_path)
}

/// 语句级写入：显式事务内主库 + 附加库各一条路由 INSERT（参与开启面）。
async fn write_in_tx(main: &Database, route: &AttachRoute, tx_id: u64) {
    let (plan, routed) = routed_plan(main, route, "INSERT INTO t VALUES (3, 'c')").await;
    assert!(
        execute_stage_in_tx_routed(main, plan, tx_id, &routed)
            .await
            .is_ok(),
        "main insert in tx"
    );
    let (plan, routed) = routed_plan(main, route, "INSERT INTO o.u VALUES (5, 'z')").await;
    assert!(
        execute_stage_in_tx_routed(main, plan, tx_id, &routed)
            .await
            .is_ok(),
        "attached insert in tx"
    );
}

// ---------------------------------------------------------------------------
// S2 窗一 — 准备批失败：commit Err、全体不生效
// ---------------------------------------------------------------------------

#[tokio::test]
async fn s2_window1_prepare_batch_failure_commit_err_all_ineffective() {
    let (_dir, main_path, other_path) = matrix_fixture();
    let main_tx;
    let part_tx;
    {
        let main = Database::open(&main_path).await.unwrap();
        ok(&main, "CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)").await;
        main.checkpoint().await.unwrap();
        let other = Arc::new(Database::open(&other_path).await.unwrap());
        ok(&other, "CREATE TABLE u (id INT PRIMARY KEY, tag VARCHAR)").await;
        ok(&other, "INSERT INTO u VALUES (1, 'x')").await;
        other.checkpoint().await.unwrap();

        let mut dbs = HashMap::new();
        dbs.insert("o".to_string(), other.clone());
        let route = AttachRoute::new(dbs);
        let tx = main.begin().await.unwrap();
        main_tx = tx.id();
        write_in_tx(&main, &route, tx.id()).await;
        part_tx = other
            .transaction_manager
            .active_transactions()
            .await
            .into_iter()
            .next()
            .expect("participant tx active");

        // 准备批注入：附加成员的 GroupPrepare fsync 失败（一次性；语句写入
        // 已消费各自窗口）。
        other.arm_io_failure(IoFailPoint::WalFsync);
        let commit_result = main.commit(tx).await;
        assert!(
            commit_result.is_err(),
            "prepare failure must surface as a commit error, got {:?}",
            commit_result
        );

        // unwind 既有中止路径等待完成（显式失败路径 await）→ 活跃集清空。
        wait_members_out_of_active_sets(&[(&main, main_tx), (other.as_ref(), part_tx)]).await;
        main.wal_buffer.as_ref().unwrap().do_flush().await;
        other.wal_buffer.as_ref().unwrap().do_flush().await;
        assert!(
            wal_records(&main_path)
                .iter()
                .any(|record| matches!(record, WalRecord::AbortTxn { tx_id } if *tx_id == main_tx)),
            "main must carry its unwind AbortTxn"
        );
        assert!(
            !wal_records(&other_path)
                .iter()
                .any(|record| matches!(record, WalRecord::AbortTxn { tx_id } if *tx_id == part_tx)),
            "sticky WAL failure must reject the unwind AbortTxn for the failed participant"
        );
        assert!(
            !wal_records(&other_path).iter().any(
                |record| matches!(record, WalRecord::CommitTxn { tx_id, .. } if *tx_id == part_tx)
            ),
            "failed prepare batch must leave no CommitTxn for the participant"
        );
        assert!(
            !wal_records(&main_path)
                .iter()
                .any(|record| matches!(record, WalRecord::GroupDecision { .. })),
            "no decision may exist after a prepare failure"
        );

        let shutdown_err = other
            .wal_buffer
            .as_ref()
            .unwrap()
            .shutdown()
            .await
            .expect_err("sticky WAL failure must surface through participant shutdown");
        assert!(
            shutdown_err
                .to_string()
                .contains("injected io failure (wal fsync)"),
            "shutdown must carry the sticky prepare failure: {shutdown_err}"
        );

        drop(route);
        drop(other);
        main.close().await.unwrap();
    }

    // 重开全体：不生效。
    let main = Database::open(&main_path).await.unwrap();
    assert_eq!(
        rows(&main, "SELECT id FROM t").await,
        Vec::<Vec<Value>>::new(),
        "main write must be ineffective after prepare failure"
    );
    main.close().await.unwrap();
    let other = Database::open(&other_path).await.unwrap();
    assert_eq!(
        rows(&other, "SELECT id, tag FROM u ORDER BY id").await,
        vec![vec![Value::Int(1), Value::String("x".to_string())]],
        "participant write must be ineffective after prepare failure"
    );
    other.close().await.unwrap();
}

// ---------------------------------------------------------------------------
// S2 窗二 / S5 决议前丢弃 — 暂停点取消：unwind 全体 + 引擎可继续
// ---------------------------------------------------------------------------

#[tokio::test]
async fn s2_window2_and_s5_pre_decision_cancel_unwinds_and_engine_continues() {
    let (_dir, main_path, other_path) = matrix_fixture();
    let main_tx;
    let part_tx;
    {
        let main = Database::open(&main_path).await.unwrap();
        ok(&main, "CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)").await;
        main.checkpoint().await.unwrap();
        let other = Arc::new(Database::open(&other_path).await.unwrap());
        ok(&other, "CREATE TABLE u (id INT PRIMARY KEY, tag VARCHAR)").await;
        ok(&other, "INSERT INTO u VALUES (1, 'x')").await;
        other.checkpoint().await.unwrap();

        let mut dbs = HashMap::new();
        dbs.insert("o".to_string(), other.clone());
        let route = AttachRoute::new(dbs);
        let tx = main.begin().await.unwrap();
        main_tx = tx.id();
        write_in_tx(&main, &route, tx.id()).await;
        part_tx = other
            .transaction_manager
            .active_transactions()
            .await
            .into_iter()
            .next()
            .expect("participant tx active");

        // 决议前定位：语句级 commit 经注册表分流进 `commit_group`——暂停点
        // 按主库 db 路径布防（T7 已接受形态）。
        let gate = arm_group_prepare_window(&main_path);
        let commit_db = Arc::new(main.clone());
        let handle = tokio::spawn(async move { commit_db.commit(tx).await });
        wait_reached(&gate).await;
        // 决议前丢弃：future 在暂停点被取消 → 取消守卫 Drop → spawn unwind。
        handle.abort();

        wait_members_out_of_active_sets(&[(&main, main_tx), (other.as_ref(), part_tx)]).await;
        main.wal_buffer.as_ref().unwrap().do_flush().await;
        other.wal_buffer.as_ref().unwrap().do_flush().await;
        assert!(
            wal_records(&main_path)
                .iter()
                .any(|record| matches!(record, WalRecord::AbortTxn { tx_id } if *tx_id == main_tx)),
            "main must carry its unwind AbortTxn"
        );
        assert!(
            wal_records(&other_path)
                .iter()
                .any(|record| matches!(record, WalRecord::AbortTxn { tx_id } if *tx_id == part_tx)),
            "participant must carry its unwind AbortTxn"
        );
        assert!(
            !wal_records(&main_path)
                .iter()
                .any(|record| matches!(record, WalRecord::GroupDecision { .. })),
            "no decision may exist after a pre-decision cancel"
        );

        // S5 决议前丢弃的第二态：同会话补一条独立单文件语句成功。
        ok(&main, "INSERT INTO t VALUES (7, 'after-cancel')").await;

        drop(route);
        drop(other);
        main.close().await.unwrap();
    }

    // 重开全体：取消事务不生效；独立语句持久。
    let main = Database::open(&main_path).await.unwrap();
    assert_eq!(
        rows(&main, "SELECT id, name FROM t ORDER BY id").await,
        vec![vec![
            Value::Int(7),
            Value::String("after-cancel".to_string())
        ]],
        "cancelled writes ineffective; the independent statement persists"
    );
    main.close().await.unwrap();
    let other = Database::open(&other_path).await.unwrap();
    assert_eq!(
        rows(&other, "SELECT id, tag FROM u ORDER BY id").await,
        vec![vec![Value::Int(1), Value::String("x".to_string())]],
        "participant write must be ineffective after pre-decision cancel"
    );
    other.close().await.unwrap();
}

// ---------------------------------------------------------------------------
// S2 窗三 / S10 — 决议持久后参与者提交批失败：Ok 返回、T6 门控见证、
// 重开自愈（含仅重开参与者的 S3 形态）
// ---------------------------------------------------------------------------

#[tokio::test]
async fn s10_post_decision_participant_batch_failure_self_heal() {
    let (_dir, main_path, other_path) = matrix_fixture();
    let main_tx;
    let part_tx;
    {
        let main = Database::open(&main_path).await.unwrap();
        ok(&main, "CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)").await;
        main.checkpoint().await.unwrap();
        let other = Arc::new(Database::open(&other_path).await.unwrap());
        ok(&other, "CREATE TABLE u (id INT PRIMARY KEY, tag VARCHAR)").await;
        ok(&other, "INSERT INTO u VALUES (1, 'x')").await;
        other.checkpoint().await.unwrap();

        let mut dbs = HashMap::new();
        dbs.insert("o".to_string(), other.clone());
        let route = AttachRoute::new(dbs);
        let tx = main.begin().await.unwrap();
        main_tx = tx.id();
        write_in_tx(&main, &route, tx.id()).await;
        part_tx = other
            .transaction_manager
            .active_transactions()
            .await
            .into_iter()
            .next()
            .expect("participant tx active");

        // 准备窗定位：准备已持久、唯一后续成员写就是其 CommitTxn——此时布防
        // 失败注入无竞态（T7 已接受形态）。
        let gate = arm_group_prepare_window(&main_path);
        let commit_db = Arc::new(main.clone());
        let handle = tokio::spawn(async move { commit_db.commit(tx).await });
        wait_reached(&gate).await;
        other.arm_io_failure(IoFailPoint::WalFsync);
        gate.release();

        // 决议已持久即终局：语句级 COMMIT 返回 Ok(CommittedLocalPending)
        // （失败成员未在窗口内收敛），不误报未提交。
        match handle
            .await
            .unwrap()
            .expect("commit must return a structured outcome")
        {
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

        // 分离段完成锚点：主库 CommitTxn 在册。
        wait_wal_has(
            &main_path,
            "main member commit must land",
            |record| matches!(record, WalRecord::CommitTxn { tx_id, .. } if *tx_id == main_tx),
        )
        .await;
        // 失败成员 CommitTxn 缺席、未决登记保留。
        assert!(
            !wal_records(&other_path).iter().any(
                |record| matches!(record, WalRecord::CommitTxn { tx_id, .. } if *tx_id == part_tx)
            ),
            "the failed member's commit batch must be absent from its WAL"
        );

        // T6 门控见证：该文件 close 的 checkpoint 对未决组报错且不截断——
        // WAL 与位点字节不动（准备记录物理保留，恢复决议判定自愈的现场）。
        let wal_len_before = std::fs::metadata(other_path.with_extension("wal"))
            .unwrap()
            .len();
        let site_path = other_path.with_extension("checkpoint");
        let site_before = std::fs::read(&site_path).unwrap();
        let close_err = other
            .close()
            .await
            .expect_err("close with a pending group must report an error");
        assert!(
            matches!(
                close_err,
                rtsql::storage::StorageError::PendingTransactionGroups { .. }
                    | rtsql::storage::StorageError::CloseFailed { .. }
            ),
            "unexpected close error: {close_err:?}"
        );
        assert_eq!(
            std::fs::metadata(other_path.with_extension("wal"))
                .unwrap()
                .len(),
            wal_len_before,
            "close with a pending group must not truncate the WAL"
        );
        assert_eq!(
            std::fs::read(&site_path).unwrap(),
            site_before,
            "close with a pending group must not move the checkpoint site"
        );
        drop(route);
        // 主库句柄 drop 不 close——WAL 文件保留决议记录（S3 形态的查询现场）。
        drop(main);
    }

    // 仅重开参与者（S3 形态）：决议查询直读主库 WAL → 补提交，行可见。
    let other = Database::open(&other_path).await.unwrap();
    assert_eq!(
        rows(&other, "SELECT tag FROM u WHERE id = 5").await,
        vec![vec![Value::String("z".to_string())]],
        "participant-only reopen must promote via the primary WAL decision"
    );
    other.close().await.unwrap();

    // 重开主库：本地提交已持久。
    let main = Database::open(&main_path).await.unwrap();
    assert_eq!(
        rows(&main, "SELECT id, name FROM t ORDER BY id").await,
        vec![vec![Value::Int(3), Value::String("c".to_string())]],
        "main row must be visible (local commit persisted)"
    );
    main.close().await.unwrap();
}

// ---------------------------------------------------------------------------
// S2 窗四 — 全提交后全体生效
// ---------------------------------------------------------------------------

#[tokio::test]
async fn s2_window4_full_commit_all_effective() {
    let (_dir, main_path, other_path) = matrix_fixture();
    let main_tx;
    let part_tx;
    {
        let main = Database::open(&main_path).await.unwrap();
        ok(&main, "CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)").await;
        main.checkpoint().await.unwrap();
        let other = Arc::new(Database::open(&other_path).await.unwrap());
        ok(&other, "CREATE TABLE u (id INT PRIMARY KEY, tag VARCHAR)").await;
        ok(&other, "INSERT INTO u VALUES (1, 'x')").await;
        other.checkpoint().await.unwrap();

        let mut dbs = HashMap::new();
        dbs.insert("o".to_string(), other.clone());
        let route = AttachRoute::new(dbs);
        let tx = main.begin().await.unwrap();
        main_tx = tx.id();
        write_in_tx(&main, &route, tx.id()).await;
        part_tx = other
            .transaction_manager
            .active_transactions()
            .await
            .into_iter()
            .next()
            .expect("participant tx active");

        main.commit(tx).await.unwrap();

        // 两阶段记录面在册（语句级分流进组提交）。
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
        wait_members_out_of_active_sets(&[(&main, main_tx), (other.as_ref(), part_tx)]).await;

        drop(route);
        drop(other);
        main.close().await.unwrap();
    }

    let main = Database::open(&main_path).await.unwrap();
    assert_eq!(
        rows(&main, "SELECT id FROM t ORDER BY id").await,
        vec![vec![Value::Int(3)]],
        "main row effective after full commit"
    );
    main.close().await.unwrap();
    let other = Database::open(&other_path).await.unwrap();
    assert_eq!(
        rows(&other, "SELECT tag FROM u WHERE id = 5").await,
        vec![vec![Value::String("z".to_string())]],
        "participant row effective after full commit"
    );
    other.close().await.unwrap();
}

// ---------------------------------------------------------------------------
// S5 决议后丢弃 — 分离段完成提交
// ---------------------------------------------------------------------------

#[tokio::test]
async fn s5_post_decision_drop_detached_segment_completes() {
    let (_dir, main_path, other_path) = matrix_fixture();
    let main_tx;
    let part_tx;
    {
        let main = Database::open(&main_path).await.unwrap();
        ok(&main, "CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)").await;
        main.checkpoint().await.unwrap();
        let other = Arc::new(Database::open(&other_path).await.unwrap());
        ok(&other, "CREATE TABLE u (id INT PRIMARY KEY, tag VARCHAR)").await;
        ok(&other, "INSERT INTO u VALUES (1, 'x')").await;
        other.checkpoint().await.unwrap();

        let mut dbs = HashMap::new();
        dbs.insert("o".to_string(), other.clone());
        let route = AttachRoute::new(dbs);
        let tx = main.begin().await.unwrap();
        main_tx = tx.id();
        write_in_tx(&main, &route, tx.id()).await;
        part_tx = other
            .transaction_manager
            .active_transactions()
            .await
            .into_iter()
            .next()
            .expect("participant tx active");

        // 决议窗定位：决议持久后 / 参与者提交前——分离段已派出，丢弃提交
        // future 不影响参与者提交（T7 已接受合同）。
        let gate = arm_group_decision_window(&main_path);
        let commit_db = Arc::new(main.clone());
        let handle = tokio::spawn(async move { commit_db.commit(tx).await });
        wait_reached(&gate).await;
        handle.abort();

        // 分离段完成锚点：两文件 CommitTxn 在册、活跃集清空。
        wait_wal_has(
            &main_path,
            "main CommitTxn must land",
            |record| matches!(record, WalRecord::CommitTxn { tx_id, .. } if *tx_id == main_tx),
        )
        .await;
        wait_wal_has(
            &other_path,
            "participant CommitTxn must land",
            |record| matches!(record, WalRecord::CommitTxn { tx_id, .. } if *tx_id == part_tx),
        )
        .await;
        wait_members_out_of_active_sets(&[(&main, main_tx), (other.as_ref(), part_tx)]).await;

        drop(route);
        drop(other);
        main.close().await.unwrap();
    }

    // 重开全体生效。
    let main = Database::open(&main_path).await.unwrap();
    assert_eq!(
        rows(&main, "SELECT id FROM t ORDER BY id").await,
        vec![vec![Value::Int(3)]],
        "main row effective after post-decision drop"
    );
    main.close().await.unwrap();
    let other = Database::open(&other_path).await.unwrap();
    assert_eq!(
        rows(&other, "SELECT tag FROM u WHERE id = 5").await,
        vec![vec![Value::String("z".to_string())]],
        "participant row effective after post-decision drop"
    );
    other.close().await.unwrap();
}

// ---------------------------------------------------------------------------
// R12 — 单文件语句级见证
// ---------------------------------------------------------------------------

#[tokio::test]
async fn r12_statement_level_single_file_writes_no_group_records() {
    let (_dir, main_path, other_path) = matrix_fixture();
    let main_tx;
    {
        let main = Database::open(&main_path).await.unwrap();
        ok(&main, "CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)").await;
        main.checkpoint().await.unwrap();
        let other = Arc::new(Database::open(&other_path).await.unwrap());
        ok(&other, "CREATE TABLE u (id INT PRIMARY KEY, tag VARCHAR)").await;
        other.checkpoint().await.unwrap();

        let mut dbs = HashMap::new();
        dbs.insert("o".to_string(), other.clone());
        let route = AttachRoute::new(dbs);

        // 单文件显式事务（附加只读源——不登记参与，A2 写尝试面）。
        let tx = main.begin().await.unwrap();
        main_tx = tx.id();
        ok(&main, "INSERT INTO t VALUES (1, 'a')").await;
        let (plan, routed) = routed_plan(&main, &route, "SELECT id FROM o.u").await;
        assert!(
            execute_stage_in_tx_routed(&main, plan, tx.id(), &routed)
                .await
                .is_ok(),
            "attached read in tx"
        );
        main.commit(tx).await.unwrap();
        wait_members_out_of_active_sets(&[(&main, main_tx)]).await;

        let main_wal = wal_records(&main_path);
        assert!(
            main_wal.iter().any(
                |record| matches!(record, WalRecord::CommitTxn { tx_id, .. } if *tx_id == main_tx)
            ),
            "single-file commit must carry its CommitTxn"
        );
        assert!(
            !main_wal
                .iter()
                .any(|record| matches!(record, WalRecord::GroupPrepare { .. })),
            "single-file commit must not write GroupPrepare"
        );
        assert!(
            !main_wal
                .iter()
                .any(|record| matches!(record, WalRecord::GroupDecision { .. })),
            "single-file commit must not write GroupDecision"
        );
        let other_wal = wal_records(&other_path);
        assert!(
            !other_wal
                .iter()
                .any(|record| matches!(record, WalRecord::GroupPrepare { .. })),
            "untouched attached file must not carry GroupPrepare"
        );
        assert!(
            !other_wal
                .iter()
                .any(|record| matches!(record, WalRecord::GroupDecision { .. })),
            "untouched attached file must not carry GroupDecision"
        );

        drop(route);
        drop(other);
        main.close().await.unwrap();
    }
}

// ---------------------------------------------------------------------------
// S2 语句级 CLI 崩溃形态 — SIGKILL：未提交参与写由恢复中性化
// ---------------------------------------------------------------------------

/// SIGKILL 于显式事务中段（无回滚、无 close）——重开两文件未提交写均不
/// 生效（恢复中性化；WAL 未截断，未提交事务边界在册）。
#[test]
fn s2_cli_sigkill_leaves_no_effective_writes() {
    let dir = tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("db")).unwrap();
    for name in ["app", "o"] {
        let out = Command::new(env!("CARGO_BIN_EXE_rtsql"))
            .args(["new", name])
            .current_dir(dir.path())
            .env("RTSQL_HOME", dir.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("run rtsql new");
        assert!(out.success(), "new {name} failed");
    }
    let seed = |db: &str, sql: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_rtsql"))
            .args([db, sql])
            .current_dir(dir.path())
            .env("RTSQL_HOME", dir.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("run rtsql seed");
        assert!(out.success(), "seed {db} failed");
    };
    seed("app", "CREATE TABLE t (id INT PRIMARY KEY)");
    seed("o", "CREATE TABLE u (id INT PRIMARY KEY, tag VARCHAR)");

    // 交互会话内 ATTACH + BEGIN + 双文件写入，SIGKILL 于事务中段。
    let mut child = Command::new(env!("CARGO_BIN_EXE_rtsql"))
        .args(["app"])
        .current_dir(dir.path())
        .env("RTSQL_HOME", dir.path())
        .env_remove("RTSQL_BUSY_TIMEOUT")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn rtsql session");
    {
        let mut stdin = child.stdin.take().unwrap();
        let _ = stdin.write_all(
            b"ATTACH 'o' AS o;\nBEGIN;\nINSERT INTO t VALUES (3, 'c');\nINSERT INTO o.u VALUES (5, 'z');\n",
        );
        let _ = stdin.flush();
    }
    // ATTACH 持锁可观察；其后语句已按序执行——留出稳定窗口后 SIGKILL。
    let o_db = dir.path().join("db/o.db");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let held = matches!(
            std::fs::File::open(&o_db).unwrap().try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        );
        if held {
            break;
        }
        if std::time::Instant::now() > deadline {
            panic!("child never acquired the attached db lock within 10s");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(300));
    let rc = unsafe { libc::kill(child.id() as i32, libc::SIGKILL) };
    assert_eq!(rc, 0, "kill(SIGKILL) failed");
    let _ = child.wait();

    // 重开两文件：未提交写均不生效。
    let main_out = Command::new(env!("CARGO_BIN_EXE_rtsql"))
        .args(["app", "SELECT * FROM t"])
        .current_dir(dir.path())
        .env("RTSQL_HOME", dir.path())
        .output()
        .expect("run rtsql select");
    let main_stdout = String::from_utf8_lossy(&main_out.stdout).into_owned();
    assert!(
        !main_stdout.contains("[3,"),
        "main uncommitted write must be neutralized after SIGKILL: {main_stdout}"
    );
    let other_out = Command::new(env!("CARGO_BIN_EXE_rtsql"))
        .args(["o", "SELECT * FROM u"])
        .current_dir(dir.path())
        .env("RTSQL_HOME", dir.path())
        .output()
        .expect("run rtsql select");
    let other_stdout = String::from_utf8_lossy(&other_out.stdout).into_owned();
    assert!(
        !other_stdout.contains("[5,"),
        "participant uncommitted write must be neutralized after SIGKILL: {other_stdout}"
    );
}
