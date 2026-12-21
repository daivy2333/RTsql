//! change ms60-cross-file-commit Iteration 003 / Cycle 000（T9 / R1、R3、R9）：
//! 语句级组提交 / 组回滚接线与会话收口——S1 全链（CLI 端到端 + lib 组记录面
//! 与收敛可见性）、S6 ROLLBACK 联动、S7 三退出路径（one-shot 失败、交互
//! EOF、SIGTERM 信号）、S9 准备失败提交错误、R12 单文件见证、组解决先于
//! 各文件 close（干净重开即见证）。
//!
//! 语句级崩溃 / 取消四窗与决议后自愈矩阵见 `group_statement_matrix_test.rs`
//! （T10）；协议级矩阵见 `group_commit_protocol_test.rs`（T7，零改动）。

#![cfg(all(feature = "network", feature = "cli"))]
use rtsql::database::Database;
use rtsql::parser::parse_sql;
use rtsql::pipeline::{execute_stage_in_tx_routed, plan_stage_routed, AttachRoute, RoutedTables};
use rtsql::storage::IoFailPoint;
use rtsql::transaction::IsolationLevel;
use rtsql::wal::{WalReader, WalRecord};
use rtsql::PhysicalPlan;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::{tempdir, TempDir};

struct CliOutput {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// 运行 rtsql 二进制并等待退出（夹具模式与 tests/cross_db_dml_test.rs 一致）。
fn run_cli(dir: &Path, args: &[&str]) -> CliOutput {
    let mut child = Command::new(env!("CARGO_BIN_EXE_rtsql"))
        .args(args)
        .current_dir(dir)
        .env("RTSQL_HOME", dir)
        .env_remove("RTSQL_BUSY_TIMEOUT")
        .env_remove("RTSQL_WAL_CHECKPOINT_BYTES")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rtsql binary");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match child.try_wait().expect("poll rtsql status") {
            Some(status) => {
                let mut stdout = String::new();
                let mut stderr = String::new();
                child
                    .stdout
                    .take()
                    .unwrap()
                    .read_to_string(&mut stdout)
                    .unwrap();
                child
                    .stderr
                    .take()
                    .unwrap()
                    .read_to_string(&mut stderr)
                    .unwrap();
                return CliOutput {
                    code: status.code(),
                    stdout,
                    stderr,
                };
            }
            None => {
                if Instant::now() > deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("rtsql did not exit within 60s (one-shot CLI must terminate)");
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

fn run_cli_ok(dir: &Path, db: &str, sql: &str, what: &str) {
    let out = run_cli(dir, &[db, sql]);
    assert_eq!(out.code, Some(0), "{what} failed: {}", out.stderr);
}

fn assert_rows(out: &CliOutput, rows: &str, what: &str) {
    assert!(
        out.stdout.contains(rows),
        "{what}: expected stdout containing {rows}, got {:?}",
        out.stdout
    );
}

/// 每个测试独立的仓库现场：TempDir + `db/` 集中存储目录 + 两库种子
/// （main `app`：t(id,name) = (1,'a'),(2,'b')；attached `o`：u(id,tag) =
/// (1,'x'),(9,'y')）。
fn session_fixture() -> TempDir {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("db")).unwrap();
    for name in ["app", "o"] {
        let out = run_cli(dir.path(), &["new", name]);
        assert_eq!(out.code, Some(0), "new {name} failed: {}", out.stderr);
    }
    run_cli_ok(
        dir.path(),
        "app",
        "CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR); \
         INSERT INTO t VALUES (1, 'a'); \
         INSERT INTO t VALUES (2, 'b')",
        "seed main db",
    );
    run_cli_ok(
        dir.path(),
        "o",
        "CREATE TABLE u (id INT PRIMARY KEY, tag VARCHAR); \
         INSERT INTO u VALUES (1, 'x'); \
         INSERT INTO u VALUES (9, 'y')",
        "seed attached o",
    );
    dir
}

/// 交互会话 spawn（piped stdin，先例 tests/cli_session_test.rs）。
fn spawn_cli_stdin(dir: &Path, args: &[&str]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_rtsql"))
        .args(args)
        .current_dir(dir)
        .env("RTSQL_HOME", dir)
        .env_remove("RTSQL_KEY")
        .env_remove("RTSQL_BUSY_TIMEOUT")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rtsql session with piped stdin")
}

fn wait_cli(mut child: Child) -> CliOutput {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match child.try_wait().expect("poll rtsql status") {
            Some(status) => {
                let mut stdout = String::new();
                let mut stderr = String::new();
                child
                    .stdout
                    .take()
                    .unwrap()
                    .read_to_string(&mut stdout)
                    .unwrap();
                child
                    .stderr
                    .take()
                    .unwrap()
                    .read_to_string(&mut stderr)
                    .unwrap();
                return CliOutput {
                    code: status.code(),
                    stdout,
                    stderr,
                };
            }
            None => {
                if Instant::now() > deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("rtsql session did not exit within 60s");
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

/// 等待子进程持有库文件锁（try_lock 返回 WouldBlock），10 秒 deadline
/// （先例 tests/cli_session_test.rs）。
fn wait_until_lock_held(db_file: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let held_by_child = matches!(
            std::fs::File::open(db_file).unwrap().try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        );
        if held_by_child {
            return;
        }
        if Instant::now() > deadline {
            panic!("child never acquired the db file lock within 10s");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// 直读某库 WAL 全部记录（先例 tests/group_commit_protocol_test.rs）。
fn wal_records(db_path: &Path) -> Vec<WalRecord> {
    let mut reader = WalReader::open(&db_path.with_extension("wal")).unwrap();
    reader.read_all().unwrap()
}

/// 等待成员各自活跃集不含其 tx id（收敛锚点，先例
/// tests/group_commit_protocol_test.rs `wait_active_empty`）。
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

/// 断言单条 SQL 成功。
async fn ok(db: &Database, sql: &str) {
    if let Err(e) = db.execute_sql(sql).await {
        panic!("{sql} must succeed: {}", e.message);
    }
}

/// 查询行集。
async fn rows(db: &Database, sql: &str) -> Vec<Vec<rtsql::Value>> {
    match db.execute_sql(sql).await {
        Ok(rtsql::SqlOutcome::Rows { rows, .. }) => rows,
        other => panic!("{sql} must return rows: {other:?}"),
    }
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

// ---------------------------------------------------------------------------
// S1 — 组提交全链
// ---------------------------------------------------------------------------

/// S1（CLI 端到端）：BEGIN 内主库与附加库写入 → COMMIT → 两文件行均在。
/// 组状态解决先于各文件 close——进程退出后干净重开即见证（R9）。
#[test]
fn s1_cli_group_commit_persists_both_files() {
    let dir = session_fixture();

    let out = run_cli(
        dir.path(),
        &[
            "app",
            "ATTACH 'o' AS o; BEGIN; INSERT INTO t VALUES (3, 'c'); \
             INSERT INTO o.u VALUES (5, 'z'); COMMIT",
        ],
    );
    assert_eq!(out.code, Some(0), "group commit: {}", out.stderr);
    assert!(
        !out.stderr.contains("rolled back"),
        "committed session must not roll back: {}",
        out.stderr
    );

    let main_t = run_cli(dir.path(), &["app", "SELECT * FROM t ORDER BY id"]);
    assert_rows(
        &main_t,
        r#""rows":[[1,"a"],[2,"b"],[3,"c"]]"#,
        "main committed row",
    );
    let o_u = run_cli(dir.path(), &["o", "SELECT * FROM u ORDER BY id"]);
    assert_rows(
        &o_u,
        r#""rows":[[1,"x"],[5,"z"],[9,"y"]]"#,
        "attached committed row",
    );
}

/// S1（lib 组记录面，RC 两库）：`Database::begin` + 路由写入 + `db.commit` →
/// 两阶段记录面（两文件 `GroupPrepare` + 主库 `GroupDecision(commit)` + 各自
/// `CommitTxn`，`wal_records` 直读）、收敛（commit 返回即两文件活跃集清空）、
/// 同会话立即 SELECT 可见（RC 下可见性正确性依赖收敛）、重开可见。
/// pre-fix RED：COMMIT 不组提交——组记录缺席、参与者未决。
#[tokio::test]
async fn s1_lib_group_commit_wal_surface_and_visibility() {
    let dir = tempdir().unwrap();
    let main_path = dir.path().join("main.db");
    let other_path = dir.path().join("other.db");

    // 种子块作用域：实例 drop 释放文件锁后才能重开。
    {
        let main = Database::open_with_isolation(&main_path, IsolationLevel::ReadCommitted)
            .await
            .unwrap();
        ok(&main, "CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)").await;
        main.checkpoint().await.unwrap();
        main.close().await.unwrap();
        let other = Database::open_with_isolation(&other_path, IsolationLevel::ReadCommitted)
            .await
            .unwrap();
        ok(&other, "CREATE TABLE u (id INT PRIMARY KEY, tag VARCHAR)").await;
        ok(&other, "INSERT INTO u VALUES (1, 'x')").await;
        other.checkpoint().await.unwrap();
        other.close().await.unwrap();
    }

    // 主库（rw）段块作用域（注册表持有附加库 Arc，随块释放文件锁）。
    {
        let main = Database::open_with_isolation(&main_path, IsolationLevel::ReadCommitted)
            .await
            .unwrap();
        // 分配器排序：主库 auto-commit INSERT 预先推进主库水位——注册表清除
        // 后的穿线快照（RC high-water 比较附加文件 tx id）判定确定性。
        ok(&main, "INSERT INTO t VALUES (10, 'pre')").await;
        let other = Arc::new(
            Database::open_with_isolation(&other_path, IsolationLevel::ReadCommitted)
                .await
                .unwrap(),
        );
        let mut dbs = HashMap::new();
        dbs.insert("o".to_string(), other.clone());
        let route = AttachRoute::new(dbs);

        let tx = main.begin().await.unwrap();
        let main_tx = tx.id();
        let (plan, routed) = routed_plan(&main, &route, "INSERT INTO t VALUES (3, 'c')").await;
        assert!(
            execute_stage_in_tx_routed(&main, plan, tx.id(), &routed)
                .await
                .is_ok(),
            "main insert in tx"
        );
        let (plan, routed) = routed_plan(&main, &route, "INSERT INTO o.u VALUES (5, 'z')").await;
        assert!(
            execute_stage_in_tx_routed(&main, plan, tx.id(), &routed)
                .await
                .is_ok(),
            "attached insert in tx"
        );
        // 参与事务 id（附加库自身分配器）。
        let part_tx = other
            .transaction_manager
            .active_transactions()
            .await
            .into_iter()
            .next()
            .expect("participant tx must be active in the attached file");

        main.commit(tx).await.unwrap();

        // 组记录面：主库 GroupPrepare + GroupDecision(commit)（participants 含
        // 两文件 tx id）+ CommitTxn；附加文件 GroupPrepare + 自身 CommitTxn、
        // 无 GroupDecision。commit 返回即全部持久（append_and_wait_checked）。
        let main_wal = wal_records(&main_path);
        assert!(
            main_wal.iter().any(
                |record| matches!(record, WalRecord::GroupPrepare { tx_id, .. } if *tx_id == main_tx)
            ),
            "main WAL must carry its GroupPrepare"
        );
        assert!(
            main_wal.iter().any(|record| matches!(
                record,
                WalRecord::GroupDecision {
                    verdict: rtsql::wal::GroupVerdict::Commit,
                    participants,
                    ..
                } if participants.contains(&main_tx) && participants.contains(&part_tx)
            )),
            "main WAL must carry the commit GroupDecision naming both members"
        );
        assert!(
            main_wal.iter().any(
                |record| matches!(record, WalRecord::CommitTxn { tx_id, .. } if *tx_id == main_tx)
            ),
            "main WAL must carry its CommitTxn"
        );
        let other_wal = wal_records(&other_path);
        assert!(
            other_wal.iter().any(
                |record| matches!(record, WalRecord::GroupPrepare { tx_id, .. } if *tx_id == part_tx)
            ),
            "attached WAL must carry its GroupPrepare"
        );
        assert!(
            other_wal.iter().any(
                |record| matches!(record, WalRecord::CommitTxn { tx_id, .. } if *tx_id == part_tx)
            ),
            "attached WAL must carry its CommitTxn"
        );
        assert!(
            !other_wal
                .iter()
                .any(|record| matches!(record, WalRecord::GroupDecision { .. })),
            "attached file must not carry a GroupDecision"
        );

        // 收敛：commit 返回即两文件活跃集清空（分离段 commit_by_id 完成）。
        wait_members_out_of_active_sets(&[(&main, main_tx), (other.as_ref(), part_tx)]).await;

        // 同会话立即 SELECT 可见（RC 下可见性正确性依赖 commit_mark_versions
        // 收敛——收敛等待保证其在返回前完成）。
        assert_eq!(
            rows(&main, "SELECT id, name FROM t ORDER BY id").await,
            vec![
                vec![rtsql::Value::Int(3), rtsql::Value::String("c".to_string())],
                vec![
                    rtsql::Value::Int(10),
                    rtsql::Value::String("pre".to_string())
                ],
            ],
            "main committed writes visible in same session"
        );
        assert_eq!(
            rows(&other, "SELECT tag FROM u WHERE id = 5").await,
            vec![vec![rtsql::Value::String("z".to_string())]],
            "participant committed write visible in same session"
        );

        drop(route);
        drop(other);
        main.close().await.unwrap();
    }

    // 重开两文件（RC）：行可见。
    let reopened_main = Database::open_with_isolation(&main_path, IsolationLevel::ReadCommitted)
        .await
        .unwrap();
    assert_eq!(
        rows(&reopened_main, "SELECT id FROM t ORDER BY id").await,
        vec![vec![rtsql::Value::Int(3)], vec![rtsql::Value::Int(10)]],
        "main rows visible after reopen"
    );
    reopened_main.close().await.unwrap();
    let reopened_other = Database::open_with_isolation(&other_path, IsolationLevel::ReadCommitted)
        .await
        .unwrap();
    assert_eq!(
        rows(&reopened_other, "SELECT tag FROM u WHERE id = 5").await,
        vec![vec![rtsql::Value::String("z".to_string())]],
        "participant row visible after reopen"
    );
    reopened_other.close().await.unwrap();
}

// ---------------------------------------------------------------------------
// S6 — ROLLBACK 组回滚
// ---------------------------------------------------------------------------

/// S6（CLI）：ROLLBACK 语句联动回滚全部参与文件——重开两文件写入均丢弃
/// （本地 AbortTxn 既有中止路径，无 abort 决议）。
#[test]
fn s6_rollback_statement_discards_all_participants() {
    let dir = session_fixture();

    let out = run_cli(
        dir.path(),
        &[
            "app",
            "ATTACH 'o' AS o; BEGIN; INSERT INTO t VALUES (3, 'c'); \
             INSERT INTO o.u VALUES (5, 'z'); ROLLBACK",
        ],
    );
    assert_eq!(out.code, Some(0), "rollback: {}", out.stderr);

    let main_t = run_cli(dir.path(), &["app", "SELECT * FROM t ORDER BY id"]);
    assert_rows(&main_t, r#""rows":[[1,"a"],[2,"b"]]"#, "main rolled back");
    let o_u = run_cli(dir.path(), &["o", "SELECT * FROM u ORDER BY id"]);
    assert_rows(
        &o_u,
        r#""rows":[[1,"x"],[9,"y"]]"#,
        "participant rolled back",
    );
}

// ---------------------------------------------------------------------------
// S7 — 三退出路径联动
// ---------------------------------------------------------------------------

/// S7（one-shot 语句失败）：失败收口回滚联动参与文件——exit 3、重开两文件
/// 均无未提交写。
#[test]
fn s7_oneshot_statement_failure_rolls_back_participants() {
    let dir = session_fixture();

    let out = run_cli(
        dir.path(),
        &[
            "app",
            "ATTACH 'o' AS o; BEGIN; INSERT INTO t VALUES (3, 'c'); \
             INSERT INTO o.u VALUES (5, 'z'); INSERT INTO missing VALUES (1)",
        ],
    );
    assert_eq!(out.code, Some(3), "statement failure: {}", out.stderr);

    let main_t = run_cli(dir.path(), &["app", "SELECT * FROM t ORDER BY id"]);
    assert_rows(&main_t, r#""rows":[[1,"a"],[2,"b"]]"#, "main rolled back");
    let o_u = run_cli(dir.path(), &["o", "SELECT * FROM u ORDER BY id"]);
    assert_rows(
        &o_u,
        r#""rows":[[1,"x"],[9,"y"]]"#,
        "participant rolled back on failure",
    );
}

/// S7（交互 EOF）：EOF 收口回滚联动参与文件——stderr 既有收尾文案、exit 0、
/// 重开两文件均无未提交写。
#[test]
fn s7_interactive_eof_rolls_back_participants() {
    let dir = session_fixture();

    let mut child = spawn_cli_stdin(dir.path(), &["app"]);
    let mut stdin = child.stdin.take().unwrap();
    let _ = stdin.write_all(
        b"ATTACH 'o' AS o;\nBEGIN;\nINSERT INTO t VALUES (3, 'c');\nINSERT INTO o.u VALUES (5, 'z');\n",
    );
    drop(stdin); // EOF
    let out = wait_cli(child);
    assert_eq!(out.code, Some(0), "eof exit: {}", out.stderr);
    assert!(
        out.stderr
            .contains("uncommitted transaction was rolled back at exit"),
        "exit rollback notice expected, stderr: {}",
        out.stderr
    );

    let main_t = run_cli(dir.path(), &["app", "SELECT * FROM t ORDER BY id"]);
    assert_rows(
        &main_t,
        r#""rows":[[1,"a"],[2,"b"]]"#,
        "main rolled back at eof",
    );
    let o_u = run_cli(dir.path(), &["o", "SELECT * FROM u ORDER BY id"]);
    assert_rows(
        &o_u,
        r#""rows":[[1,"x"],[9,"y"]]"#,
        "participant rolled back at eof",
    );
}

/// S7（SIGTERM 信号）：信号退出路径联动参与文件——exit 143、重开两文件均无
/// 未提交写（信号夹具沿 tests/cli_session_test.rs :760-830 先例）。
#[test]
fn s7_sigterm_rolls_back_participants() {
    let dir = session_fixture();

    let mut child = spawn_cli_stdin(dir.path(), &["app"]);
    let mut stdin = child.stdin.take().unwrap();
    let _ = stdin.write_all(
        b"ATTACH 'o' AS o;\nBEGIN;\nINSERT INTO t VALUES (3, 'c');\nINSERT INTO o.u VALUES (5, 'z');\n",
    );
    let _ = stdin.flush();
    // ATTACH 打开附加库后持锁可观察；其后的 BEGIN/INSERT 已在管道缓冲按序
    // 执行——留出稳定窗口（事务保持打开、stdin 不关）再发信号。
    wait_until_lock_held(&dir.path().join("db/o.db"));
    std::thread::sleep(Duration::from_millis(300));
    let rc = unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    assert_eq!(rc, 0, "kill(SIGTERM) failed");
    // stdin 写端保持打开跨 kill 与 wait_cli（ISS49）：SIGTERM 是唯一退出刺激；
    // 在此 drop 会引入并发 EOF 收尾刺激（exit 0），与信号路径竞态。
    let out = wait_cli(child);
    assert_eq!(
        out.code,
        Some(143),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );

    let main_t = run_cli(dir.path(), &["app", "SELECT * FROM t ORDER BY id"]);
    assert_rows(
        &main_t,
        r#""rows":[[1,"a"],[2,"b"]]"#,
        "main rolled back on sigterm",
    );
    let o_u = run_cli(dir.path(), &["o", "SELECT * FROM u ORDER BY id"]);
    assert_rows(
        &o_u,
        r#""rows":[[1,"x"],[9,"y"]]"#,
        "participant rolled back on sigterm",
    );
}

// ---------------------------------------------------------------------------
// S9 — 准备失败提交错误
// ---------------------------------------------------------------------------

/// S9（lib）：准备阶段成员 WAL fsync 注入 → `commit_group` 返回
/// `PrepareFailed` → 语句级 COMMIT 返回错误；重开两文件该事务均不生效、
/// 无未决组残留（unwind 既有中止路径已清理）。
#[tokio::test]
async fn s9_prepare_failure_commit_returns_error_and_group_aborts() {
    let dir = tempdir().unwrap();
    let main_path = dir.path().join("main.db");
    let other_path = dir.path().join("other.db");

    {
        let main = Database::open(&main_path).await.unwrap();
        ok(&main, "CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)").await;
        main.checkpoint().await.unwrap();
        main.close().await.unwrap();
        let other = Database::open(&other_path).await.unwrap();
        ok(&other, "CREATE TABLE u (id INT PRIMARY KEY, tag VARCHAR)").await;
        ok(&other, "INSERT INTO u VALUES (1, 'x')").await;
        other.checkpoint().await.unwrap();
        other.close().await.unwrap();
    }

    {
        let main = Database::open(&main_path).await.unwrap();
        let other = Arc::new(Database::open(&other_path).await.unwrap());
        let mut dbs = HashMap::new();
        dbs.insert("o".to_string(), other.clone());
        let route = AttachRoute::new(dbs);

        let tx = main.begin().await.unwrap();
        let (plan, routed) = routed_plan(&main, &route, "INSERT INTO t VALUES (3, 'c')").await;
        assert!(
            execute_stage_in_tx_routed(&main, plan, tx.id(), &routed)
                .await
                .is_ok(),
            "main insert in tx"
        );
        let (plan, routed) = routed_plan(&main, &route, "INSERT INTO o.u VALUES (5, 'z')").await;
        assert!(
            execute_stage_in_tx_routed(&main, plan, tx.id(), &routed)
                .await
                .is_ok(),
            "attached insert in tx"
        );
        // 准备窗注入：附加成员的 GroupPrepare 追加 fsync 失败（一次性，
        // 语句写入已消费各自注入窗口）。
        other.arm_io_failure(IoFailPoint::WalFsync);

        let commit_result = main.commit(tx).await;
        assert!(
            commit_result.is_err(),
            "prepare failure must surface as a commit error, got {:?}",
            commit_result
        );

        // unwind 清理：两文件活跃集清空（等待成员中止完成）。
        let main_tx_active = main.transaction_manager.active_transactions().await;
        assert!(
            main_tx_active.is_empty(),
            "main tx must be aborted after prepare failure: {main_tx_active:?}"
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            while !other
                .transaction_manager
                .active_transactions()
                .await
                .is_empty()
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("participant must be aborted after prepare failure");

        // 组已解决（unwind 注销未决组）→ close 照常 checkpoint（无门控跳过）。
        drop(route);
        drop(other);
        main.close().await.unwrap();
    }

    // 重开两文件：该事务不生效。
    let reopened_main = Database::open(&main_path).await.unwrap();
    assert_eq!(
        rows(&reopened_main, "SELECT id FROM t").await,
        Vec::<Vec<rtsql::Value>>::new(),
        "main write must be ineffective after prepare failure"
    );
    reopened_main.close().await.unwrap();
    let reopened_other = Database::open(&other_path).await.unwrap();
    assert_eq!(
        rows(&reopened_other, "SELECT id, tag FROM u ORDER BY id").await,
        vec![vec![
            rtsql::Value::Int(1),
            rtsql::Value::String("x".to_string())
        ]],
        "participant write must be ineffective after prepare failure"
    );
    reopened_other.close().await.unwrap();
}

// ---------------------------------------------------------------------------
// R12 — 单文件见证
// ---------------------------------------------------------------------------

/// R12（lib）：单文件显式事务（注册表空分流）走既有提交路径——主库 WAL 有
/// 自身 CommitTxn、无任何组记录；附加文件 WAL 无任何组记录。
#[tokio::test]
async fn r12_single_file_commit_writes_no_group_records() {
    let dir = tempdir().unwrap();
    let main_path = dir.path().join("main.db");
    let other_path = dir.path().join("other.db");

    {
        let main = Database::open(&main_path).await.unwrap();
        ok(&main, "CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)").await;
        main.checkpoint().await.unwrap();
        main.close().await.unwrap();
        let other = Database::open(&other_path).await.unwrap();
        ok(&other, "CREATE TABLE u (id INT PRIMARY KEY, tag VARCHAR)").await;
        other.checkpoint().await.unwrap();
        other.close().await.unwrap();
    }

    {
        let main = Database::open(&main_path).await.unwrap();
        let other = Arc::new(Database::open(&other_path).await.unwrap());
        let mut dbs = HashMap::new();
        dbs.insert("o".to_string(), other.clone());
        let route = AttachRoute::new(dbs);

        let tx = main.begin().await.unwrap();
        let main_tx = tx.id();
        ok(&main, "INSERT INTO t VALUES (1, 'a')").await;
        // 附加只读源在事务内（不登记参与——A2 写尝试面）。
        let (plan, routed) = routed_plan(&main, &route, "SELECT id FROM o.u").await;
        assert!(
            execute_stage_in_tx_routed(&main, plan, tx.id(), &routed)
                .await
                .is_ok(),
            "attached read in tx"
        );
        main.commit(tx).await.unwrap();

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
// MS69 T3（ISS86）— 组提交成员账目清理
// ---------------------------------------------------------------------------

/// MS69 T3/R6/S13：主库 + 附加库显式事务各写一行并组提交，成员退出活跃集后
/// 两库 `active_transactions()` 与 `tx_versions()` 均为空；连续两轮组提交后
/// 仍为空（无增长）；重开两库行可见、数据一致。
#[tokio::test]
async fn group_commit_cleans_member_tx_versions() {
    let dir = tempdir().unwrap();
    let main_path = dir.path().join("main.db");
    let other_path = dir.path().join("other.db");

    // 种子块：附加库建表 + 种子行后落盘，释放文件锁。
    {
        let other = Database::open(&other_path).await.unwrap();
        ok(&other, "CREATE TABLE u (id INT PRIMARY KEY, tag VARCHAR)").await;
        ok(&other, "INSERT INTO u VALUES (1, 'x')").await;
        other.checkpoint().await.unwrap();
        other.close().await.unwrap();
    }

    {
        let main = Database::open(&main_path).await.unwrap();
        ok(&main, "CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)").await;
        let other = Arc::new(Database::open(&other_path).await.unwrap());
        let mut dbs = HashMap::new();
        dbs.insert("o".to_string(), other.clone());
        let route = AttachRoute::new(dbs);

        for round in 0..2 {
            let tx = main.begin().await.unwrap();
            let main_tx = tx.id();
            let main_sql = format!("INSERT INTO t VALUES ({}, 'n{}')", 10 + round, round);
            let (plan, routed) = routed_plan(&main, &route, &main_sql).await;
            assert!(
                execute_stage_in_tx_routed(&main, plan, tx.id(), &routed)
                    .await
                    .is_ok(),
                "round {round}: main insert in tx"
            );
            let other_sql = format!("INSERT INTO o.u VALUES ({}, 'm{}')", 10 + round, round);
            let (plan, routed) = routed_plan(&main, &route, &other_sql).await;
            assert!(
                execute_stage_in_tx_routed(&main, plan, tx.id(), &routed)
                    .await
                    .is_ok(),
                "round {round}: attached insert in tx"
            );
            let part_tx = other
                .transaction_manager
                .active_transactions()
                .await
                .into_iter()
                .next()
                .expect("participant tx must be active before group commit");

            main.commit(tx).await.expect("group commit");
            wait_members_out_of_active_sets(&[(&main, main_tx), (other.as_ref(), part_tx)]).await;

            assert!(
                main.transaction_manager.active_transactions().await.is_empty(),
                "round {round}: main active set must be empty"
            );
            assert!(
                other.transaction_manager.active_transactions().await.is_empty(),
                "round {round}: participant active set must be empty"
            );
            assert!(
                main.transaction_manager.tx_versions().await.is_empty(),
                "round {round}: main tx_versions must be empty after commit_by_id"
            );
            assert!(
                other.transaction_manager.tx_versions().await.is_empty(),
                "round {round}: participant tx_versions must be empty after commit_by_id"
            );
        }

        drop(route);
        drop(other);
        main.close().await.unwrap();
    }

    // 重开两库：行可见、数据一致。
    let reopened_main = Database::open(&main_path).await.unwrap();
    assert_eq!(
        rows(&reopened_main, "SELECT id FROM t ORDER BY id").await,
        vec![
            vec![rtsql::Value::Int(10)],
            vec![rtsql::Value::Int(11)]
        ],
        "main rows visible after reopen"
    );
    reopened_main.close().await.unwrap();
    let reopened_other = Database::open(&other_path).await.unwrap();
    assert_eq!(
        rows(&reopened_other, "SELECT id, tag FROM u ORDER BY id").await,
        vec![
            vec![
                rtsql::Value::Int(1),
                rtsql::Value::String("x".to_string())
            ],
            vec![
                rtsql::Value::Int(10),
                rtsql::Value::String("m0".to_string())
            ],
            vec![
                rtsql::Value::Int(11),
                rtsql::Value::String("m1".to_string())
            ],
        ],
        "participant rows visible after reopen"
    );
    reopened_other.close().await.unwrap();
}
