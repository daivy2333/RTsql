//! change ms60-cross-file-commit Iteration 004 / Cycle 000（T13 / R7、R9、
//! S13、S14、S15）：操作并入提交与拒绝面——显式事务、组提交、放弃回收与
//! serve 见证。
//!
//! 覆盖：S13 显式事务（语句写 m.t + CALL 写 o.u → COMMIT 组提交两文件全有
//! ——WAL 直读组记录面；决议前取消 → 全体回滚）；S14 auto-commit（CALL 写
//! 两文件一次组提交、CALL future 丢弃 → 主库与参与文件守卫登记回收、单文件
//! 写入走既有路径字节见证）；S15 serve TCP 42883（空注册表点名拒绝）。
//!
//! 夹具先例：tests/group_statement_matrix_test.rs（matrix_fixture /
//! wal_records / wait_reached / wait_members_out_of_active_sets / routed_plan
//! / 暂停点取消形态）、tests/cross_db_dml_test.rs（routed_plan）、
//! tests/pg_integration_test.rs（serve + 简单查询客户端）。

#![cfg(feature = "network")]
use rtsql::database::{Database, OperationContext, OperationHandler};
use rtsql::network::Server;
use rtsql::parser::parse_sql;
use rtsql::pipeline::{
    execute_stage_in_tx_routed, execute_stage_routed, plan_stage_routed, AttachRoute, RoutedTables,
};
use rtsql::transaction::group_window::{arm_group_prepare_window, GroupWindowGate};
use rtsql::wal::{WalReader, WalRecord};
use rtsql::{PhysicalPlan, SqlOutcome, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tempfile::{tempdir, TempDir};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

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

/// 直读某库 WAL 全部记录（先例 tests/group_commit_protocol_test.rs）。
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

/// 双文件现场（先例 tests/group_statement_matrix_test.rs `matrix_fixture`）：
/// 返回 (dir, main_path, other_path)。建表与种子由用例自行执行。
fn fixture() -> (TempDir, PathBuf, PathBuf) {
    let dir = tempdir().unwrap();
    let main_path = dir.path().join("main.db");
    let other_path = dir.path().join("other.db");
    (dir, main_path, other_path)
}

/// 附加 `o` 别名路由（值 = other 句柄）。
fn route_for(other: &Arc<Database>) -> AttachRoute {
    let mut dbs = HashMap::new();
    dbs.insert("o".to_string(), other.clone());
    AttachRoute::new(dbs)
}

/// 写行 handler：把两个实参写进 `ctx` 解析的表名（字符串由闭包捕获）。
fn write_handler(table: &'static str) -> OperationHandler {
    Arc::new(move |ctx: OperationContext, args: Vec<Value>| {
        Box::pin(async move {
            ctx.write_row(table, vec![args[0].clone(), args[1].clone()])
                .await
        })
    })
}

/// 无参写行 handler：写一行固定值 (9, 'fixed') 进 `ctx` 解析的表名。
fn write_fixed_handler(table: &'static str) -> OperationHandler {
    Arc::new(move |ctx: OperationContext, _args: Vec<Value>| {
        Box::pin(async move {
            ctx.write_row(
                table,
                vec![Value::Int(9), Value::String("fixed".to_string())],
            )
            .await
        })
    })
}

// ---------------------------------------------------------------------------
// S13 — 显式事务：CALL 参与组提交 / 决议前取消
// ---------------------------------------------------------------------------

/// S13 提交态：会话事务内语句写 m.t + CALL 写 o.u（参与开启，会话 tx id
/// 键）→ COMMIT → 两文件全有；主库 WAL 含 GroupDecision(commit)、两文件各含
/// GroupPrepare 与 CommitTxn（`wal_records` 直读）。
#[tokio::test]
async fn operation_in_explicit_tx_commits_with_group() {
    let (_dir, main_path, other_path) = fixture();
    {
        let main = Database::open(&main_path).await.unwrap();
        ok(&main, "CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)").await;
        main.checkpoint().await.unwrap();
        let other = Arc::new(Database::open(&other_path).await.unwrap());
        ok(&other, "CREATE TABLE u (id INT PRIMARY KEY, tag VARCHAR)").await;
        ok(&other, "INSERT INTO u VALUES (1, 'x')").await;
        other.checkpoint().await.unwrap();

        let route = route_for(&other);
        main.register_operation("add_to_u", 2, write_handler("o.u"))
            .expect("register");

        let tx = main.begin().await.unwrap();
        let tx_id = tx.id();
        // 语句写主库（参与开启点前的主库写）。
        let (plan, routed) = routed_plan(&main, &route, "INSERT INTO t VALUES (3, 'c')").await;
        assert!(
            execute_stage_in_tx_routed(&main, plan, tx_id, &routed)
                .await
                .is_ok(),
            "main insert in tx"
        );
        // 显式事务内 CALL：写 o.u（附加目标 → 参与事务，键 = 会话 tx id）。
        let (call_plan, call_routed) = routed_plan(&main, &route, "CALL add_to_u(5, 'op')").await;
        match execute_stage_in_tx_routed(&main, call_plan, tx_id, &call_routed).await {
            Ok(SqlOutcome::AffectedRows(count)) => assert_eq!(count, 1),
            other_outcome => panic!("in-tx CALL must run, got {other_outcome:?}"),
        }
        // COMMIT：参与注册表非空 → 组提交（T9 现状分流）。
        main.commit(tx).await.expect("group commit");

        // 组记录面：主库 GroupDecision + 两文件 GroupPrepare/CommitTxn。
        main.wal_buffer.as_ref().unwrap().do_flush().await;
        other.wal_buffer.as_ref().unwrap().do_flush().await;
        assert!(
            wal_records(&main_path)
                .iter()
                .any(|record| matches!(record, WalRecord::GroupDecision { .. })),
            "main WAL must carry the group decision"
        );
        assert!(
            wal_records(&main_path)
                .iter()
                .any(|record| matches!(record, WalRecord::GroupPrepare { .. })),
            "main WAL must carry its group prepare"
        );
        assert!(
            wal_records(&other_path)
                .iter()
                .any(|record| matches!(record, WalRecord::GroupPrepare { .. })),
            "participant WAL must carry its group prepare"
        );
        assert!(
            wal_records(&main_path)
                .iter()
                .any(|record| matches!(record, WalRecord::CommitTxn { .. })),
            "main WAL must carry its commit"
        );
        assert!(
            wal_records(&other_path)
                .iter()
                .any(|record| matches!(record, WalRecord::CommitTxn { .. })),
            "participant WAL must carry its commit"
        );

        drop(route);
        drop(other);
        main.close().await.unwrap();
    }
    // 重开两文件：两行均在（全有）。
    let main = Database::open(&main_path).await.unwrap();
    assert_eq!(
        rows(&main, "SELECT id, name FROM t").await,
        vec![vec![Value::Int(3), Value::String("c".to_string())]]
    );
    main.close().await.unwrap();
    let other = Database::open(&other_path).await.unwrap();
    assert_eq!(
        rows(&other, "SELECT id, tag FROM u ORDER BY id").await,
        vec![
            vec![Value::Int(1), Value::String("x".to_string())],
            vec![Value::Int(5), Value::String("op".to_string())],
        ],
        "participant row from the operation must be committed"
    );
    other.close().await.unwrap();
}

/// S13 取消态：决议前取消（`arm_group_prepare_window` + spawn commit +
/// abort，group_statement_matrix 先例）→ unwind 全体回滚，重开均无该写；
/// 主库无 GroupDecision。
#[tokio::test]
async fn operation_in_explicit_tx_cancels_before_decision() {
    let (_dir, main_path, other_path) = fixture();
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

        let route = route_for(&other);
        main.register_operation("add_to_u", 2, write_handler("o.u"))
            .expect("register");

        let tx = main.begin().await.unwrap();
        main_tx = tx.id();
        let (plan, routed) = routed_plan(&main, &route, "INSERT INTO t VALUES (3, 'c')").await;
        assert!(
            execute_stage_in_tx_routed(&main, plan, main_tx, &routed)
                .await
                .is_ok(),
            "main insert in tx"
        );
        let (call_plan, call_routed) = routed_plan(&main, &route, "CALL add_to_u(5, 'op')").await;
        assert!(
            execute_stage_in_tx_routed(&main, call_plan, main_tx, &call_routed)
                .await
                .is_ok(),
            "in-tx CALL must run"
        );
        part_tx = other
            .transaction_manager
            .active_transactions()
            .await
            .into_iter()
            .next()
            .expect("participant tx active");

        // 决议前定位：语句级 commit 经注册表分流进 commit_group——暂停点按
        // 主库 db 路径布防（T7 已接受形态）。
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

        drop(route);
        drop(other);
        main.close().await.unwrap();
    }
    // 重开全体：不生效。
    let main = Database::open(&main_path).await.unwrap();
    assert_eq!(
        rows(&main, "SELECT id FROM t").await,
        Vec::<Vec<Value>>::new(),
        "main write must be ineffective after cancel"
    );
    main.close().await.unwrap();
    let other = Database::open(&other_path).await.unwrap();
    assert_eq!(
        rows(&other, "SELECT id, tag FROM u ORDER BY id").await,
        vec![vec![Value::Int(1), Value::String("x".to_string())]],
        "participant write from the operation must be ineffective after cancel"
    );
    other.close().await.unwrap();
}

/// S13 失败态镜像：CALL 内写失败（引擎门拒绝）→ 原错误返回、事务保持活跃
///（S1 语义——参与注册表不清册，随会话 ROLLBACK 收口）。
#[tokio::test]
async fn failed_call_keeps_explicit_tx_alive() {
    let (_dir, main_path, other_path) = fixture();
    {
        let main = Database::open(&main_path).await.unwrap();
        ok(&main, "CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)").await;
        main.checkpoint().await.unwrap();
        let other = Arc::new(Database::open(&other_path).await.unwrap());
        ok(&other, "CREATE TABLE u (id INT PRIMARY KEY, tag VARCHAR)").await;
        other.checkpoint().await.unwrap();

        let route = route_for(&other);
        // 操作：先写 o.u 成功，再写 m.t 主键冲突（第二行主键相同）——第二段
        // write_row 失败上抛。
        let handler: OperationHandler = Arc::new(|ctx: OperationContext, _args: Vec<Value>| {
            Box::pin(async move {
                ctx.write_row("o.u", vec![Value::Int(9), Value::String("op".to_string())])
                    .await?;
                ctx.write_row("t", vec![Value::Int(1), Value::String("first".to_string())])
                    .await?;
                ctx.write_row("t", vec![Value::Int(1), Value::String("dup".to_string())])
                    .await
            })
        });
        main.register_operation("fail_late", 0, handler)
            .expect("register");

        let tx = main.begin().await.unwrap();
        let tx_id = tx.id();
        ok(&main, "INSERT INTO t VALUES (1, 'seed')").await;
        let (call_plan, call_routed) = routed_plan(&main, &route, "CALL fail_late()").await;
        let err = execute_stage_in_tx_routed(&main, call_plan, tx_id, &call_routed)
            .await
            .expect_err("duplicate write inside the operation must fail");
        assert!(
            err.message.contains("Duplicate"),
            "message: {}",
            err.message
        );
        // 事务保持活跃：会话回滚收口（参与注册表仍在——登记条目随 rollback
        // 清册走既有组回滚路径）。
        main.rollback(tx)
            .await
            .expect("session rollback keeps tx alive");

        main.wal_buffer.as_ref().unwrap().do_flush().await;
        other.wal_buffer.as_ref().unwrap().do_flush().await;
        drop(route);
        drop(other);
        main.close().await.unwrap();
    }
    // 重开：操作内的参与写随回滚消失；主库只剩 auto-commit 的种子行
    //（事务内无主库写——CALL 的失败写整句回滚）。
    let main = Database::open(&main_path).await.unwrap();
    assert_eq!(
        rows(&main, "SELECT id, name FROM t").await,
        vec![vec![Value::Int(1), Value::String("seed".to_string())]],
        "only the auto-committed seed row may remain"
    );
    main.close().await.unwrap();
    let other = Database::open(&other_path).await.unwrap();
    assert_eq!(
        rows(&other, "SELECT id FROM u").await,
        Vec::<Vec<Value>>::new(),
        "operation's participant write must roll back with the session tx"
    );
    other.close().await.unwrap();
}

// ---------------------------------------------------------------------------
// S14 — auto-commit：组提交 / 放弃回收 / 单文件见证
// ---------------------------------------------------------------------------

/// S14 组提交：auto-commit CALL 操作写 m.t + o.u → 一次组提交两文件全有
///（同 S13 记录面断言）。
#[tokio::test]
async fn autocommit_call_group_commits_multi_file() {
    let (_dir, main_path, other_path) = fixture();
    {
        let main = Database::open(&main_path).await.unwrap();
        ok(&main, "CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)").await;
        main.checkpoint().await.unwrap();
        let other = Arc::new(Database::open(&other_path).await.unwrap());
        ok(&other, "CREATE TABLE u (id INT PRIMARY KEY, tag VARCHAR)").await;
        other.checkpoint().await.unwrap();

        // auto-commit 路径：execute_sql 不带路由——附加解析面来自 CallNode
        // 携带的 route_dbs。lib 调用方直调 execute_stage_routed 注入路由
        //（ AttachRoute 直构，cross_db_dml_test 先例）。
        let route = route_for(&other);
        main.register_operation("both", 2, write_handler("o.u"))
            .expect("register");
        let (call_plan, call_routed) = routed_plan(&main, &route, "CALL both(7, 'both')").await;
        match execute_stage_routed(&main, call_plan, &call_routed).await {
            Ok(SqlOutcome::AffectedRows(count)) => assert_eq!(count, 1),
            other_outcome => panic!("auto-commit CALL must run, got {other_outcome:?}"),
        }

        main.wal_buffer.as_ref().unwrap().do_flush().await;
        other.wal_buffer.as_ref().unwrap().do_flush().await;
        assert!(
            wal_records(&main_path)
                .iter()
                .any(|record| matches!(record, WalRecord::GroupDecision { .. })),
            "auto-commit multi-file CALL must take the group commit path"
        );
        assert!(
            wal_records(&other_path)
                .iter()
                .any(|record| matches!(record, WalRecord::GroupPrepare { .. })),
            "participant must carry its group prepare"
        );

        drop(route);
        drop(other);
        main.close().await.unwrap();
    }
    let main = Database::open(&main_path).await.unwrap();
    assert_eq!(
        rows(&main, "SELECT id FROM t").await,
        Vec::<Vec<Value>>::new(),
        "main table untouched by this operation"
    );
    main.close().await.unwrap();
    let other = Database::open(&other_path).await.unwrap();
    assert_eq!(
        rows(&other, "SELECT id, tag FROM u").await,
        vec![vec![Value::Int(7), Value::String("both".to_string())]],
        "participant write must be group committed"
    );
    other.close().await.unwrap();
}

/// S14 组提交（execute_sql 直调形态）：route_dbs 缺省（`None`）——附加别名
/// 前缀按主库 flat 名解析（TableNotFound 既有面）+ 主库写入正常提交
///（route-first 解析规则的未路由臂）。
#[tokio::test]
async fn autocommit_call_without_route_resolves_main_flat_names() {
    let (_dir, main_path, _other_path) = fixture();
    {
        let main = Database::open(&main_path).await.unwrap();
        ok(&main, "CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)").await;
        main.checkpoint().await.unwrap();
        // 表名 "o.t" 在主库不存在 → write_row 点名 TableNotFound（42P01）。
        main.register_operation("mis", 0, write_fixed_handler("o.u"))
            .expect("register");
        let err = main.execute_sql("CALL mis()").await.unwrap_err();
        assert_eq!(
            err.sqlstate.as_deref(),
            Some("42P01"),
            "message: {}",
            err.message
        );
        // 主库 flat 名写入正常（对照）。
        main.register_operation("solo", 0, write_fixed_handler("t"))
            .expect("register");
        match main.execute_sql("CALL solo()").await {
            Ok(SqlOutcome::AffectedRows(count)) => assert_eq!(count, 1),
            other_outcome => panic!("main-flat CALL must run, got {other_outcome:?}"),
        }
        // 单文件见证：无组记录（字节级）。
        main.wal_buffer.as_ref().unwrap().do_flush().await;
        assert!(
            !wal_records(&main_path).iter().any(|record| matches!(
                record,
                WalRecord::GroupDecision { .. } | WalRecord::GroupPrepare { .. }
            )),
            "single-file CALL must not write any group record"
        );
        assert!(
            wal_records(&main_path)
                .iter()
                .any(|record| matches!(record, WalRecord::CommitTxn { .. })),
            "single-file CALL must commit through the existing path"
        );
        main.close().await.unwrap();
    }
    let main = Database::open(&main_path).await.unwrap();
    assert_eq!(
        rows(&main, "SELECT id, name FROM t").await,
        vec![vec![Value::Int(9), Value::String("fixed".to_string())]],
        "the fixed-value handler row must be committed"
    );
    main.close().await.unwrap();
}

/// S14 放弃回收（多文件）：CALL future 中途丢弃 → 主库与参与文件 tx id 全部
/// 守卫登记 → 下一触发点回收（重开两文件无该写）。
#[tokio::test]
async fn abandoned_multifile_call_reclaims_all_files() {
    let (_dir, main_path, other_path) = fixture();
    {
        let main = Database::open(&main_path).await.unwrap();
        ok(&main, "CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)").await;
        main.checkpoint().await.unwrap();
        let other = Arc::new(Database::open(&other_path).await.unwrap());
        ok(&other, "CREATE TABLE u (id INT PRIMARY KEY, tag VARCHAR)").await;
        other.checkpoint().await.unwrap();

        let route = route_for(&other);
        // handler：写 o.u（参与开启）后永久挂起——await 让出点（弃点在
        // 参与事务存活、语句未提交的窗口内）。
        let hang_after_write: OperationHandler =
            Arc::new(|ctx: OperationContext, args: Vec<Value>| {
                Box::pin(async move {
                    ctx.write_row("o.u", vec![args[0].clone(), args[1].clone()])
                        .await?;
                    std::future::pending::<()>().await;
                    Ok(())
                })
            });
        main.register_operation("both", 2, hang_after_write)
            .expect("register");
        let (call_plan, call_routed) = routed_plan(&main, &route, "CALL both(7, 'lost')").await;
        let caller = main.clone();
        let handle =
            tokio::spawn(
                async move { execute_stage_routed(&caller, call_plan, &call_routed).await },
            );
        // 等参与事务出现（write_row 已开启参与事务）。
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let active = other.transaction_manager.active_transactions().await;
            if !active.is_empty() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "participant tx never appeared"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let part_tx = other
            .transaction_manager
            .active_transactions()
            .await
            .into_iter()
            .next()
            .expect("participant tx active");
        // await 点丢弃 → 主库守卫与参与守卫析构登记。
        handle.abort();

        // 下一触发点回收：主库写语句回收主库 tx，路由写语句回收参与文件 tx
        //（DML 臂 reclaim 先于 begin，目标库各自触发）。
        let (write_plan, write_routed) =
            routed_plan(&main, &route, "INSERT INTO t VALUES (3, 'after')").await;
        assert!(execute_stage_routed(&main, write_plan, &write_routed)
            .await
            .is_ok());
        let (write_plan, write_routed) =
            routed_plan(&main, &route, "INSERT INTO o.u VALUES (4, 'after')").await;
        assert!(execute_stage_routed(&main, write_plan, &write_routed)
            .await
            .is_ok());
        wait_members_out_of_active_sets(&[(&main, part_tx), (other.as_ref(), part_tx)]).await;

        assert!(
            !main
                .transaction_manager
                .active_transactions()
                .await
                .contains(&part_tx),
            "abandoned statement tx must be reclaimed in main"
        );
        assert!(
            !other
                .transaction_manager
                .active_transactions()
                .await
                .contains(&part_tx),
            "abandoned participant tx must be reclaimed"
        );

        drop(route);
        drop(other);
        main.close().await.unwrap();
    }
    // 重开两文件：CALL 写不存在，回收后的写存在。
    let main = Database::open(&main_path).await.unwrap();
    assert_eq!(
        rows(&main, "SELECT id, name FROM t").await,
        vec![vec![Value::Int(3), Value::String("after".to_string())]],
        "abandoned CALL write must not survive"
    );
    main.close().await.unwrap();
    let other = Database::open(&other_path).await.unwrap();
    assert_eq!(
        rows(&other, "SELECT id, tag FROM u").await,
        vec![vec![Value::Int(4), Value::String("after".to_string())]],
        "abandoned participant write must not survive"
    );
    other.close().await.unwrap();
}

// ---------------------------------------------------------------------------
// S15 — serve：空注册表 CALL 点名拒绝（协议面）
// ---------------------------------------------------------------------------

/// PG 简单查询客户端（tests/pg_integration_test.rs 先例形态）。
struct PgClient {
    stream: TcpStream,
}

#[derive(Default)]
struct ErrorFields {
    code: String,
    message: String,
}

impl PgClient {
    async fn connect(addr: std::net::SocketAddr) -> Self {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let params = b"user\0test_user\0database\0test_db\0";
        let length = 4 + 4 + params.len() + 1;
        let mut startup_msg = Vec::new();
        startup_msg.extend_from_slice(&(length as i32).to_be_bytes());
        startup_msg.extend_from_slice(&196608i32.to_be_bytes());
        startup_msg.extend_from_slice(params);
        startup_msg.push(0);
        stream.write_all(&startup_msg).await.unwrap();
        // 读到 ReadyForQuery。
        let mut buf = [0u8; 1024];
        let _ = stream.read(&mut buf).await.unwrap();
        Self { stream }
    }

    /// 发一条 Query，读到 ReadyForQuery 为止；返回 ErrorResponse 字段。
    async fn query(&mut self, sql: &str) -> ErrorFields {
        let payload = sql.as_bytes();
        let len = 4 + payload.len() + 1;
        let mut msg = Vec::new();
        msg.push(b'Q');
        msg.extend_from_slice(&(len as i32).to_be_bytes());
        msg.extend_from_slice(payload);
        msg.push(0);
        self.stream.write_all(&msg).await.unwrap();
        let mut error_response = None;
        loop {
            let mut header = [0u8; 5];
            self.stream.read_exact(&mut header).await.unwrap();
            let msg_type = header[0];
            let msg_len = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
            let mut payload = vec![0u8; msg_len.saturating_sub(4)];
            if !payload.is_empty() {
                self.stream.read_exact(&mut payload).await.unwrap();
            }
            if msg_type == b'E' {
                error_response = Some(parse_error_fields(&payload));
            }
            if msg_type == b'Z' {
                break;
            }
        }
        error_response.unwrap_or_default()
    }
}

/// ErrorResponse 载荷：field_type + value(NUL) 序列，以 NUL 结束。
fn parse_error_fields(payload: &[u8]) -> ErrorFields {
    let mut code = String::new();
    let mut message = String::new();
    let mut rest = payload;
    while let Some((&field, tail)) = rest.split_first() {
        if field == 0 {
            break;
        }
        let end = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
        let value = String::from_utf8_lossy(&tail[..end]).to_string();
        match field {
            b'C' => code = value,
            b'M' => message = value,
            _ => {}
        }
        rest = &tail[(end + 1).min(tail.len())..];
    }
    ErrorFields { code, message }
}

/// S15：serve 注册表恒空（CLI/serve 无注册通道）——TCP 连接发 `CALL …` →
/// ErrorResponse 42883 点名（Simple 面；prepare 面同管道）。
#[tokio::test]
async fn serve_call_is_named_42883() {
    let temp_file = tempfile::NamedTempFile::new().unwrap();
    let database = Arc::new(Database::open(temp_file.path()).await.unwrap());
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 15480));
    let server = Server::new(addr, database, 64);
    let shutdown = server.shutdown_token();
    tokio::spawn(async move {
        let _ = server.run().await;
    });
    tokio::time::sleep(tokio::time::Duration::from_millis(200)).await;

    let mut client = PgClient::connect(addr).await;
    let resp = client.query("CALL add_row(1, 'x')").await;
    assert_eq!(resp.code, "42883", "message: {}", resp.message);
    assert!(
        resp.message.contains("add_row"),
        "must name the operation: {}",
        resp.message
    );
    shutdown.cancel();
}
