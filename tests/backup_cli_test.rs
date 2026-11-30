//! MS62 Iteration 001 / Cycle 000（change
//! ms62-quiesced-backup-and-single-writer-guard）：`rtsql backup <db> <dest>`
//! CLI 真实子进程面（R6/R7；S1/S2/S3/S7/S8/S10/S12）。
//!
//! 目标语义（Iteration 001 Task Definition T6）：
//! - 源被占用 → 既有 `DatabaseLocked` 通道 exit 4 点名源路径（S8）；
//! - 干净库备份自带验证（副本只读打开 + integrity + 逐表行数比对），
//!   成功 exit 0 + stdout 一行汇总（S1）；
//! - dest 已存在 / 验证失败 → General 1 点名；副本残留后重跑被拒（S3/S10）；
//! - 副本目录外来伴生 `.wal` 走 000 打开检测面点名拒绝（S12）；
//! - 加密源同钥备份成功、错钥既有 InvalidKey 面 exit 5（S7）。

#![cfg(feature = "cli")]
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use rtsql::database::Database;
use rtsql::transaction::IsolationLevel;
use tempfile::TempDir;

fn db_path(dir: &TempDir) -> PathBuf {
    dir.path().join("src.db")
}

fn copy_path(dir: &TempDir) -> PathBuf {
    dir.path().join("copy.db")
}

async fn exec_ok(db: &Database, sql: &str) {
    db.execute_sql(sql)
        .await
        .unwrap_or_else(|e| panic!("statement failed: {sql:?} -> {e}"));
}

/// 双表种子（S1 的比对面：2 表、3+5=8 行）并干净落盘（close 即 checkpoint
/// 截断；文件锁随 drop 释放——夹具纪律，`wal_pair_integrity_test` 先例）。
async fn seed_two_tables(path: &Path) {
    let db = Database::open(path).await.unwrap();
    exec_ok(&db, "CREATE TABLE t1 (id INT PRIMARY KEY, v STRING(20))").await;
    exec_ok(&db, "CREATE TABLE t2 (id INT PRIMARY KEY, n INT)").await;
    for i in 0..3 {
        exec_ok(&db, &format!("INSERT INTO t1 VALUES ({i}, 'row-{i}')")).await;
    }
    for i in 0..5 {
        exec_ok(&db, &format!("INSERT INTO t2 VALUES ({i}, {i})")).await;
    }
    db.close().await.unwrap();
    drop(db);
}

struct CliOutput {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// 启动 rtsql 二进制（RTSQL_HOME 指向临时目录，隔离宿主环境变量；
/// 显式移除 RTSQL_KEY/RTSQL_BUSY_TIMEOUT 防宿主环境污染；
/// `check_command_test` 先例夹具）。
fn spawn_cli(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Child {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rtsql"));
    cmd.args(args)
        .current_dir(dir)
        .env("RTSQL_HOME", dir)
        .env_remove("RTSQL_KEY")
        .env_remove("RTSQL_BUSY_TIMEOUT")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.spawn().expect("spawn rtsql binary")
}

/// 等待子进程退出并收集输出；60s 未退出则 kill 并 panic
/// （one-shot CLI 必须自行退出，挂起即为行为错误）。
fn wait_cli(mut child: Child) -> CliOutput {
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    match child.wait_timeout(Duration::from_secs(60)).unwrap() {
        Some(status) => {
            let mut out = String::new();
            let mut err = String::new();
            stdout.read_to_string(&mut out).unwrap();
            stderr.read_to_string(&mut err).unwrap();
            CliOutput {
                code: status.code(),
                stdout: out,
                stderr: err,
            }
        }
        None => {
            let _ = child.kill();
            panic!("rtsql did not exit within 60s (hung)");
        }
    }
}

trait WaitTimeout {
    fn wait_timeout(&mut self, dur: Duration) -> std::io::Result<Option<std::process::ExitStatus>>;
}

impl WaitTimeout for Child {
    fn wait_timeout(&mut self, dur: Duration) -> std::io::Result<Option<std::process::ExitStatus>> {
        // 轮询等待：测试夹具层最小实现（不引新依赖）。
        let start = Instant::now();
        loop {
            if let Some(status) = self.try_wait()? {
                return Ok(Some(status));
            }
            if start.elapsed() >= dur {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn run_cli(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> CliOutput {
    wait_cli(spawn_cli(dir, args, envs))
}

/// T6 First test（S8/A9）：源被占用（in-process 持锁 = 另一会话占用，
/// 含 `rtsql serve` 运行期间同面）→ 既有 `DatabaseLocked` 通道 exit 4，
/// stderr 点名源路径；副本零产生。
#[tokio::test]
async fn backup_locked_source_exits_4() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    seed_two_tables(&path).await;
    let holder = Database::open(&path).await.unwrap();
    let dest = copy_path(&dir);

    let out = run_cli(
        dir.path(),
        &["backup", path.to_str().unwrap(), dest.to_str().unwrap()],
        &[("RTSQL_BUSY_TIMEOUT", "0")],
    );
    drop(holder);

    assert_eq!(out.code, Some(4), "stdout: {:?}", out.stdout);
    assert!(
        out.stderr.contains("database is locked"),
        "stderr must name the lock failure: {:?}",
        out.stderr
    );
    assert!(
        out.stderr.contains(path.to_str().unwrap()),
        "stderr must name the locked source: {:?}",
        out.stderr
    );
    assert!(
        !dest.exists(),
        "a refused backup must not create the copy"
    );
}

/// T6 First test（S1/A10 全链路）：干净双表库 → `rtsql backup` exit 0，
/// stdout 一行汇总（表数/总行数/完整性确认）；副本落盘且可经 CLI 独立
/// 只读检查确认合法（备份产物是「打开即合法」的单一 `.db`）。
#[tokio::test]
async fn backup_verifies_integrity_and_row_counts() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    seed_two_tables(&path).await;
    let dest = copy_path(&dir);

    let out = run_cli(
        dir.path(),
        &["backup", path.to_str().unwrap(), dest.to_str().unwrap()],
        &[],
    );

    assert_eq!(out.code, Some(0), "stderr: {:?}", out.stderr);
    assert!(
        dest.exists(),
        "the verified copy must be on disk after success"
    );
    assert_eq!(
        out.stdout.lines().count(),
        1,
        "success must print exactly one summary line: {:?}",
        out.stdout
    );
    assert!(
        out.stdout.contains("2 tables"),
        "summary must carry the table count: {:?}",
        out.stdout
    );
    assert!(
        out.stdout.contains("8 rows"),
        "summary must carry the total row count: {:?}",
        out.stdout
    );
    assert!(
        out.stdout.contains("integrity"),
        "summary must carry the integrity confirmation: {:?}",
        out.stdout
    );

    // 副本独立复核：CLI 只读 check 干净单行（产物「打开即合法」 witness）。
    let recheck = run_cli(dir.path(), &["check", dest.to_str().unwrap()], &[]);
    assert_eq!(
        recheck.code,
        Some(0),
        "copy must pass an independent read-only check: {:?}",
        recheck.stderr
    );
}

/// S10/S3（A7/A10）：dest 已存在 → exit 1 点名、零覆盖；真实备份成功后的
/// 残留目标重跑同面被拒（S3——备份中途被杀的残留目标同属此拒绝面）。
#[tokio::test]
async fn backup_dest_exists_exits_1_and_rerun_is_refused() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    seed_two_tables(&path).await;
    let dest = copy_path(&dir);

    // S10：预置 dest → 点名拒绝、零覆盖。
    std::fs::write(&dest, b"sentinel").unwrap();
    let out = run_cli(
        dir.path(),
        &["backup", path.to_str().unwrap(), dest.to_str().unwrap()],
        &[],
    );
    assert_eq!(out.code, Some(1), "stdout: {:?}", out.stdout);
    assert!(
        out.stderr.contains("already exists"),
        "stderr must name the existing destination: {:?}",
        out.stderr
    );
    assert!(
        out.stderr.contains(dest.to_str().unwrap()),
        "stderr must name the destination path: {:?}",
        out.stderr
    );
    assert_eq!(
        std::fs::read(&dest).unwrap(),
        b"sentinel",
        "refusal must not overwrite the existing destination"
    );

    // S3：清掉占位文件 → 真实备份成功 → 残留目标（上一次产物）重跑被拒。
    std::fs::remove_file(&dest).unwrap();
    let first = run_cli(
        dir.path(),
        &["backup", path.to_str().unwrap(), dest.to_str().unwrap()],
        &[],
    );
    assert_eq!(first.code, Some(0), "first backup: {:?}", first.stderr);
    let rerun = run_cli(
        dir.path(),
        &["backup", path.to_str().unwrap(), dest.to_str().unwrap()],
        &[],
    );
    assert_eq!(
        rerun.code,
        Some(1),
        "rerun onto the leftover target must be refused: {:?}",
        rerun.stdout
    );
    assert!(
        rerun.stderr.contains("already exists"),
        "rerun refusal names the leftover destination: {:?}",
        rerun.stderr
    );
}

/// S12（A10）：副本目录恰有外来伴生 `.wal` → 验证段副本只读打开走 000
/// 检测面点名拒绝（General 1）；源库不动、副本残留磁盘、重跑因目标存在
/// 被拒（S3 同面）。
#[tokio::test]
async fn backup_verification_rejects_foreign_companion_next_to_copy() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    seed_two_tables(&path).await;
    let dest = copy_path(&dir);

    // 外来谱系 WAL：另一数据库关闭后遗留的 `.wal` 拼到副本名下。
    let other_dir = TempDir::new().unwrap();
    let other = other_dir.path().join("other.db");
    seed_two_tables(&other).await;
    let foreign_wal = std::fs::read(other.with_extension("wal")).unwrap();
    assert!(
        !foreign_wal.is_empty(),
        "fixture: closed v2 database leaves a WAL"
    );
    std::fs::write(dest.with_extension("wal"), &foreign_wal).unwrap();

    let out = run_cli(
        dir.path(),
        &["backup", path.to_str().unwrap(), dest.to_str().unwrap()],
        &[],
    );

    assert_eq!(
        out.code,
        Some(1),
        "foreign companion must fail verification: {:?}",
        out.stdout
    );
    assert!(
        out.stderr.contains("foreign or orphan"),
        "rejection must carry the foreign/orphan semantics: {:?}",
        out.stderr
    );
    assert!(
        out.stderr.contains(dest.to_str().unwrap()),
        "rejection must name the copy path: {:?}",
        out.stderr
    );
    // 源库不动（备份段早已完成且源会话只读）；副本残留磁盘。
    assert!(dest.exists(), "the failed-verification copy stays on disk");
    // 重跑：目标存在 → S3 同面拒绝。
    let rerun = run_cli(
        dir.path(),
        &["backup", path.to_str().unwrap(), dest.to_str().unwrap()],
        &[],
    );
    assert_eq!(rerun.code, Some(1), "rerun must be refused: {:?}", rerun.stdout);
}

/// S7（A10）：加密源同钥备份自带验证成功（副本同密文、同钥验证）；错钥
/// 沿既有 InvalidKey 面 exit 5。
#[cfg(feature = "crypto")]
#[tokio::test]
async fn backup_encrypted_source_and_wrong_key_matrix() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open_with_key(&path, IsolationLevel::RepeatableRead, Some("secret"))
            .await
            .unwrap();
        exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
        for i in 0..4 {
            exec_ok(&db, &format!("INSERT INTO t VALUES ({i}, {i})")).await;
        }
        db.close().await.unwrap();
        drop(db);
    }
    let dest = copy_path(&dir);

    let ok = run_cli(
        dir.path(),
        &[
            "--key",
            "secret",
            "backup",
            path.to_str().unwrap(),
            dest.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(
        ok.code,
        Some(0),
        "same-key backup must pass its own verification: {:?}",
        ok.stderr
    );
    assert!(ok.stdout.contains("1 tables"), "summary: {:?}", ok.stdout);
    assert!(ok.stdout.contains("4 rows"), "summary: {:?}", ok.stdout);

    // 错钥：源打开失败 → 既有 InvalidKey 面 exit 5（副本不被触碰——上一次
    // 成功产物在位，本命令在源打开段拒绝）。
    let other_dest = dir.path().join("wrong-key-copy.db");
    let bad = run_cli(
        dir.path(),
        &[
            "--key",
            "wrong",
            "backup",
            path.to_str().unwrap(),
            other_dest.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(
        bad.code,
        Some(5),
        "wrong key must keep the invalid-key face: {:?}",
        bad.stderr
    );
    assert!(
        !other_dest.exists(),
        "a refused backup must not create the copy"
    );
}

/// Preserve：`--help` 输出含 backup 用法。
#[tokio::test]
async fn help_lists_backup_usage() {
    let dir = TempDir::new().unwrap();
    let out = run_cli(dir.path(), &["--help"], &[]);
    assert_eq!(out.code, Some(0), "stderr: {:?}", out.stderr);
    assert!(
        out.stdout.contains("backup"),
        "--help must list the backup subcommand: {:?}",
        out.stdout
    );
}
