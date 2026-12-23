//! MS66 Iteration 001 — 非 INT 主键的关闭重开与 dump/restore 保持（T6）
//!
//! change: 2026-12-04-ms66-non-int-key-encoding
//!
//! S10：close 重开后唯一性与等值保持；`rtsql dump` → `rtsql restore` 往返
//! 后建表成功、唯一性生效、等值命中；`rtsql check` 无 error 级 finding。
//! dump 的 PRIMARY KEY 渲染门按 catalog `explicit_primary_key` 判据：显式
//! 主键列一律渲染（含非 INT 类型）；隐式通道与 INTEGER 形态逐字节不变
//! （既有 `cli_test::test_dump_pk_rendering_matches_enforced_semantics` 锁定）。
//!
//! CLI 用例经真二进制（`CARGO_BIN_EXE_rtsql`）；每个 spawn 以独立 TempDir
//! 为 CWD 并把 `RTSQL_HOME` 指向该 TempDir。

#![cfg(all(feature = "network", feature = "cli"))]
use rtsql::database::Database;
use rtsql::network::protocol::{to_response, Response};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::{tempdir, TempDir};

struct CliOutput {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// 运行 rtsql 二进制并等待退出（与 `cli_test` 同纪律：60s 不退出即 kill）。
fn run_cli(dir: &Path, args: &[&str]) -> CliOutput {
    let mut child = Command::new(env!("CARGO_BIN_EXE_rtsql"))
        .args(args)
        .current_dir(dir)
        .env("RTSQL_HOME", dir)
        .env_remove("RTSQL_KEY")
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

fn db_path(dir: &TempDir) -> PathBuf {
    dir.path().join("test.db")
}

async fn exec_ok(db: &Database, sql: &str) {
    let resp = to_response(db.execute_sql(sql).await);
    assert!(
        !matches!(resp, Response::Error { .. }),
        "setup statement failed: {sql:?} -> {resp:?}"
    );
}

async fn expect_error(db: &Database, sql: &str, needle: &str) {
    match to_response(db.execute_sql(sql).await) {
        Response::Error { message, .. } => assert!(
            message.contains(needle),
            "expected error containing {needle:?}, got: {message}"
        ),
        other => panic!("Expected Error containing {needle:?}, got {:?}", other),
    }
}

/// S10（重开臂）：显式 TEXT 主键表写入 → close → 重开 → 等值命中、重复
/// 拒绝、行数不变。
#[tokio::test]
async fn close_reopen_keeps_non_int_pk() {
    let dir = tempdir().unwrap();
    {
        let db = Database::open(&db_path(&dir)).await.unwrap();
        exec_ok(&db, "CREATE TABLE t (code TEXT PRIMARY KEY, v INT)").await;
        exec_ok(&db, "INSERT INTO t VALUES ('A', 1)").await;
        exec_ok(&db, "INSERT INTO t VALUES ('B', 2)").await;
        db.close().await.unwrap();
        drop(db); // close(&self) 不释放 advisory 锁，显式 drop 后才能重开
    }

    let db = Database::open(&db_path(&dir)).await.unwrap();
    match to_response(db.execute_sql("SELECT v FROM t WHERE code = 'A'").await) {
        Response::QueryResult { rows } => assert_eq!(rows, vec![vec![serde_json::json!(1)]]),
        other => panic!("Expected QueryResult, got {:?}", other),
    }
    expect_error(&db, "INSERT INTO t VALUES ('A', 9)", "Duplicate key").await;
    match to_response(db.execute_sql("SELECT COUNT(*) FROM t").await) {
        Response::QueryResult { rows } => assert_eq!(rows, vec![vec![serde_json::json!(2)]]),
        other => panic!("Expected QueryResult, got {:?}", other),
    }

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// S10（dump/restore 臂）：显式 TEXT 主键表 dump 的 DDL 含 PRIMARY KEY 渲染；
/// restore 新库后重复插入拒绝、等值命中；`rtsql check` 无 error 级 finding。
#[tokio::test]
async fn dump_restore_roundtrip_keeps_non_int_pk() {
    let dir = tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("db")).unwrap();
    let source = dir.path().join("source.db");
    {
        let db = Database::open(&source).await.unwrap();
        exec_ok(&db, "CREATE TABLE t (code TEXT PRIMARY KEY, v INT)").await;
        exec_ok(&db, "INSERT INTO t VALUES ('A', 1)").await;
        exec_ok(&db, "INSERT INTO t VALUES ('B', 2)").await;
        db.close().await.unwrap();
    }

    // dump：显式非 INT 主键列必须渲染 PRIMARY KEY。
    let dump = run_cli(dir.path(), &["dump", source.to_str().unwrap()]);
    assert_eq!(dump.code, Some(0), "stderr: {}", dump.stderr);
    assert!(
        dump.stdout
            .contains("CREATE TABLE \"t\" (\"code\" TEXT PRIMARY KEY, \"v\" INTEGER);"),
        "explicit non-INT PK DDL must carry PRIMARY KEY: {:?}",
        dump.stdout
    );

    // restore 新库。
    let dump_file = dir.path().join("dump.sql");
    std::fs::write(&dump_file, &dump.stdout).unwrap();
    let restored = dir.path().join("restored.db");
    let out = run_cli(dir.path(), &["new", restored.to_str().unwrap()]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &["restore", restored.to_str().unwrap(), dump_file.to_str().unwrap()],
    );
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {}",
        out.stdout,
        out.stderr
    );

    // 往返后唯一性生效：重复插入退出码非零。
    let out = run_cli(
        dir.path(),
        &[restored.to_str().unwrap(), "INSERT INTO t VALUES ('A', 9)"],
    );
    assert_ne!(
        out.code,
        Some(0),
        "duplicate insert must fail after restore: {:?} {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        format!("{}{}", out.stdout, out.stderr).contains("Duplicate"),
        "failure must name the duplicate key: {:?} {:?}",
        out.stdout,
        out.stderr
    );

    // 往返后等值命中。
    let out = run_cli(
        dir.path(),
        &[
            restored.to_str().unwrap(),
            "SELECT v FROM t WHERE code = 'B'",
            "--format",
            "json",
        ],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["rows"],
        serde_json::json!([[2]]),
        "equality must hit after restore: {:?}",
        out.stdout
    );

    // `rtsql check`：无 error 级 finding（exit 0）。
    let out = run_cli(dir.path(), &["check", restored.to_str().unwrap()]);
    assert_eq!(out.code, Some(0), "stdout: {:?} stderr: {}", out.stdout, out.stderr);
}
