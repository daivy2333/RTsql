//! ms58 会话集成测试 —— 通过真二进制（`CARGO_BIN_EXE_rtsql`）以管道 stdin
//! 驱动 `rtsql <db>` 会话形态，验证打开选项、存在性检查、口令通道、锁冲突、
//! `:memory:` 会话与 one-shot 同面，以及逐条执行、事务跨语句保持、失败策略、
//! 结束回滚与信号（ms58 Iteration 001 全部任务）。
//!
//! 每个 spawn 都以独立 TempDir 为 CWD，并把 `RTSQL_HOME` 指向该 TempDir；
//! stdin/stdout/stderr 均非 TTY，因此默认格式为 JSON。

#![cfg(feature = "cli")]
use rtsql::database::Database;
use std::io::{BufRead, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

struct CliOutput {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// 启动 rtsql 二进制，stdin 为空设备（会话读到 EOF 即退出）。
fn spawn_cli(dir: &Path, args: &[&str]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_rtsql"))
        .args(args)
        .current_dir(dir)
        .env("RTSQL_HOME", dir)
        .env_remove("RTSQL_KEY")
        .env_remove("RTSQL_BUSY_TIMEOUT")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rtsql binary")
}

/// 等待子进程退出并收集输出；60s 未退出则 kill 并 panic
/// （会话必须自行退出，挂起即为行为错误）。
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

fn run_cli(dir: &Path, args: &[&str]) -> CliOutput {
    wait_cli(spawn_cli(dir, args))
}

/// 启动 rtsql 二进制且 stdin 为管道（会话脚本用例向其写入输入）。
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
        .expect("spawn rtsql binary with piped stdin")
}

/// 向 stdin 管道写入输入后等待退出。子进程若在读 stdin 前退出，写入以
/// EPIPE 失败属预期（退出码断言承载结果），不视为夹具错误。
fn run_cli_stdin(dir: &Path, args: &[&str], input: &str) -> CliOutput {
    run_cli_stdin_bytes(dir, args, input.as_bytes())
}

/// 按字节写入 stdin 的夹具（非法 UTF-8 序列用例无法经 `&str` 表达）。
fn run_cli_stdin_bytes(dir: &Path, args: &[&str], input: &[u8]) -> CliOutput {
    let mut child = spawn_cli_stdin(dir, args);
    let mut stdin = child.stdin.take().unwrap();
    let _ = stdin.write_all(input);
    drop(stdin); // 关闭写端，子进程读到 EOF
    wait_cli(child)
}

/// 行读取线程：逐行发送到通道（管道逐条交互用例按到达顺序取行）。
fn spawn_line_reader(stdout: ChildStdout) -> std::sync::mpsc::Receiver<String> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = std::io::BufReader::new(stdout);
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let line = line
                        .trim_end_matches('\n')
                        .trim_end_matches('\r')
                        .to_string();
                    if sender.send(line).is_err() {
                        break;
                    }
                }
            }
        }
    });
    receiver
}

/// 带 deadline 的取行；超时 panic。
fn recv_line(receiver: &std::sync::mpsc::Receiver<String>, deadline: Duration) -> String {
    let end = Instant::now() + deadline;
    match receiver.recv_timeout(end.saturating_duration_since(Instant::now())) {
        Ok(line) => line,
        Err(_) => panic!("timed out waiting for session output line"),
    }
}

/// 带 deadline 的退出等待；超时 kill 并 panic。
fn wait_exit(child: &mut Child, deadline: Duration) -> i32 {
    let end = Instant::now() + deadline;
    loop {
        match child.try_wait().expect("poll rtsql status") {
            Some(status) => return status.code().unwrap_or(-1),
            None => {
                if Instant::now() > end {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("rtsql session did not exit within deadline");
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

/// 建库 + 建表 `<table> (id INT PRIMARY KEY)` + 插入若干主键行（one-shot 预置）。
fn seed_int_table(dir: &Path, db: &str, table: &str, values: &[i64]) {
    let out = run_cli(dir, &["new", db]);
    assert_eq!(out.code, Some(0), "new {db} failed: {:?}", out.stderr);
    let out = run_cli(
        dir,
        &[db, &format!("CREATE TABLE {table} (id INT PRIMARY KEY)")],
    );
    assert_eq!(out.code, Some(0), "create failed: {:?}", out.stderr);
    for value in values {
        let out = run_cli(dir, &[db, &format!("INSERT INTO {table} VALUES ({value})")]);
        assert_eq!(out.code, Some(0), "insert {value} failed: {:?}", out.stderr);
    }
}

/// 每个测试独立的仓库现场：TempDir + 预建 `db/` 集中存储目录
fn fixture() -> TempDir {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("db")).unwrap();
    dir
}

// ---- T2：会话入口、打开与收尾共用 ----

/// 已存在的库 + 空 stdin：会话读到 EOF 正常退出，无输出。
#[test]
fn existing_db_with_empty_stdin_exits_zero() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(out.code, Some(0), "new failed: {:?}", out.stderr);

    let out = run_cli(dir.path(), &["app"]);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert_eq!(out.stdout, "", "session must not print on empty input");
    assert_eq!(out.stderr, "", "session must not print on empty input");
}

/// 不带任何参数：usage 提到会话形态。
#[test]
fn no_arguments_usage_names_the_session() {
    let dir = fixture();
    let out = run_cli(dir.path(), &[]);
    assert_eq!(
        out.code,
        Some(2),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("rtsql <db> for a session"),
        "stderr: {:?}",
        out.stderr
    );
}

/// 会话形态照常解析口令通道：密码文件缺失 → exit 1。
#[test]
fn session_resolves_password_channel() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["--password-file", "no-such-file", "app"]);
    assert_eq!(
        out.code,
        Some(1),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("failed to read password file"),
        "stderr: {:?}",
        out.stderr
    );
}

/// 库文件被测试进程持锁：会话打开按锁冲突退出 4（与 one-shot 同面）。
#[tokio::test]
async fn session_locked_main_exits_4() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(out.code, Some(0), "new failed: {:?}", out.stderr);

    let holder = Database::open(&dir.path().join("db/app.db")).await.unwrap();
    let out = run_cli(dir.path(), &["--busy-timeout", "0", "app"]);
    assert_eq!(
        out.code,
        Some(4),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("database is locked"),
        "stderr: {:?}",
        out.stderr
    );
    drop(holder);
}

/// `:memory:` 与 `--readonly` 并用：usage 错误 exit 2。
#[test]
fn memory_session_with_readonly_is_usage_error() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["--readonly", ":memory:"]);
    assert_eq!(
        out.code,
        Some(2),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains(":memory: does not support --readonly"),
        "stderr: {:?}",
        out.stderr
    );
}

/// `:memory:` 会话 + 空 stdin：exit 0，不产生名为 `:memory:` 的文件。
#[test]
fn memory_session_with_empty_stdin_exits_without_files() {
    let dir = fixture();
    let out = run_cli(dir.path(), &[":memory:"]);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        !dir.path().join(":memory:").exists(),
        ":memory: session must not create a file"
    );
    assert_eq!(out.stdout, "", "session must not print on empty input");
    assert_eq!(out.stderr, "", "session must not print on empty input");
}

// ---- T3：输入、语句终止与逐条执行 ----

/// S1：脚本逐条执行到 EOF；随后 one-shot 读到已提交的行。
#[test]
fn script_runs_to_eof() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(out.code, Some(0), "new failed: {:?}", out.stderr);

    let input =
        "CREATE TABLE t (id INT PRIMARY KEY);\nINSERT INTO t VALUES (1);\nSELECT * FROM t;\n";
    let out = run_cli_stdin(dir.path(), &["app"], input);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert_eq!(
        out.stdout,
        "{\"affected_rows\":0}\n{\"affected_rows\":1}\n{\"columns\":[\"id\"],\"rows\":[[1]]}\n",
        "stdout: {:?}",
        out.stdout
    );
    assert_eq!(out.stderr, "");

    let out = run_cli(dir.path(), &["app", "SELECT id FROM t"]);
    assert_eq!(out.code, Some(0), "stdout: {:?}", out.stdout);
    assert_eq!(out.stdout, "{\"columns\":[\"id\"],\"rows\":[[1]]}\n");
}

/// S3：多行语句以 `;` 终止，只执行一次。
#[test]
fn multiline_statement() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[7]);
    let input = "SELECT\n  id\nFROM t\n;\n";
    let out = run_cli_stdin(dir.path(), &["app"], input);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert_eq!(out.stdout, "{\"columns\":[\"id\"],\"rows\":[[7]]}\n");
}

/// S4：字符串与注释里的分号不终止语句；注释行不执行。
#[test]
fn semicolons_in_strings_and_comments() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(out.code, Some(0), "new failed: {:?}", out.stderr);
    let input = "CREATE TABLE s (v TEXT);\nINSERT INTO s VALUES ('a;b');\n-- ; 注释\nSELECT v FROM s; /* ; */";
    let out = run_cli_stdin(dir.path(), &["app"], input);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert_eq!(
        out.stdout,
        "{\"affected_rows\":0}\n{\"affected_rows\":1}\n{\"columns\":[\"v\"],\"rows\":[[\"a;b\"]]}\n",
        "stdout: {:?}",
        out.stdout
    );
}

/// S5：空白、孤立分号与注释行都无输出。
#[test]
fn blank_input_produces_no_output() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(out.code, Some(0), "new failed: {:?}", out.stderr);
    let input = "\n;\n   \n-- x\n";
    let out = run_cli_stdin(dir.path(), &["app"], input);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert_eq!(out.stdout, "", "stdout: {:?}", out.stdout);
    assert_eq!(out.stderr, "", "stderr: {:?}", out.stderr);
}

/// S25：stdin 与 stdout 都是保持打开的管道——每条语句到达后即执行并输出。
#[test]
fn pipe_runs_each_statement_on_arrival() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[7]);

    let mut child = spawn_cli_stdin(dir.path(), &["app"]);
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let lines = spawn_line_reader(stdout);

    stdin.write_all(b"SELECT id FROM t;\n").unwrap();
    let line = recv_line(&lines, Duration::from_secs(60));
    assert_eq!(
        line, "{\"columns\":[\"id\"],\"rows\":[[7]]}",
        "line: {line:?}"
    );

    stdin.write_all(b"SELECT id FROM t;\n").unwrap();
    let line = recv_line(&lines, Duration::from_secs(60));
    assert_eq!(
        line, "{\"columns\":[\"id\"],\"rows\":[[7]]}",
        "line: {line:?}"
    );

    drop(stdin);
    let code = wait_exit(&mut child, Duration::from_secs(60));
    assert_eq!(code, 0, "session must exit 0 after EOF");
}

/// S6（提交部分）：显式事务跨语句保持，COMMIT 生效，重开仍可见。
#[test]
fn explicit_transaction_spans_statements() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[1]);
    let input =
        "BEGIN;\nINSERT INTO t VALUES (2);\nSELECT count(*) FROM t;\nCOMMIT;\nSELECT count(*) FROM t;\n";
    let out = run_cli_stdin(dir.path(), &["app"], input);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert_eq!(
        out.stdout.matches("[[2]]").count(),
        2,
        "both counts must be 2: {:?}",
        out.stdout
    );
    let out = run_cli(dir.path(), &["app", "SELECT count(*) FROM t"]);
    assert!(
        out.stdout.contains("\"rows\":[[2]]"),
        "stdout: {:?}",
        out.stdout
    );
}

/// S7：COMMIT 生效、ROLLBACK 撤销，重开后行数仍比原值多 1。
#[test]
fn commit_and_rollback_take_effect() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[1, 2]);
    let input = "BEGIN;\nINSERT INTO t VALUES (3);\nCOMMIT;\nBEGIN;\nINSERT INTO t VALUES (4);\nROLLBACK;\nSELECT count(*) FROM t;\n";
    let out = run_cli_stdin(dir.path(), &["app"], input);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stdout.contains("\"rows\":[[3]]"),
        "stdout: {:?}",
        out.stdout
    );
    let out = run_cli(dir.path(), &["app", "SELECT count(*) FROM t"]);
    assert!(
        out.stdout.contains("\"rows\":[[3]]"),
        "stdout: {:?}",
        out.stdout
    );
}

/// S22：会话内 ATTACH 后跨库读写；会话结束释放锁，one-shot 可读。
#[test]
fn cross_database_read_write_in_session() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[7]);
    seed_int_table(dir.path(), "other", "u", &[9]);
    let input =
        "ATTACH 'other' AS o;\nINSERT INTO o.u VALUES (8);\nSELECT id FROM o.u ORDER BY id;\n";
    let out = run_cli_stdin(dir.path(), &["app"], input);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert_eq!(
        out.stdout,
        "{\"affected_rows\":0}\n{\"affected_rows\":1}\n{\"columns\":[\"id\"],\"rows\":[[8],[9]]}\n",
        "stdout: {:?}",
        out.stdout
    );
    let out = run_cli(dir.path(), &["other", "SELECT count(*) FROM u"]);
    assert_eq!(out.code, Some(0), "stdout: {:?}", out.stdout);
    assert!(
        out.stdout.contains("\"rows\":[[2]]"),
        "stdout: {:?}",
        out.stdout
    );
}

// ---- T5：出错策略与收尾 ----

/// S8：非 TTY 遇错即停——stderr 带语句序号与前序语句说明，exit 3，
/// 第三条语句不执行。
#[test]
fn non_tty_stops_at_first_failure() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[1]);
    let input = "INSERT INTO t VALUES (9);\nINSERT INTO t VALUES (1);\nINSERT INTO t VALUES (8);\n";
    let out = run_cli_stdin(dir.path(), &["app"], input);
    assert_eq!(
        out.code,
        Some(3),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    // stderr 是一行 JSON：错误带序号、语句显示与前序语句说明；重复键
    // 无 SQLSTATE 分类，JSON 对象不带 sqlstate 字段。
    let stderr_lines: Vec<&str> = out.stderr.lines().collect();
    assert_eq!(stderr_lines.len(), 1, "stderr: {:?}", out.stderr);
    let err = stderr_lines[0];
    assert!(
        err.starts_with("{\"error\":\"statement 2 failed: "),
        "stderr: {err:?}"
    );
    assert!(
        err.contains("Execution error: Duplicate key"),
        "stderr: {err:?}"
    );
    assert!(
        err.contains("; statement: INSERT INTO t VALUES (1); previous statement(s) were committed"),
        "stderr: {err:?}"
    );
    assert!(!err.contains("sqlstate"), "stderr: {err:?}");
    assert!(
        out.stdout.contains("\"affected_rows\":1"),
        "stdout: {:?}",
        out.stdout
    );
    // 重开后 9 在、8 不在。
    let out = run_cli(dir.path(), &["app", "SELECT id FROM t ORDER BY id"]);
    assert_eq!(
        out.stdout, "{\"columns\":[\"id\"],\"rows\":[[1],[9]]}\n",
        "stdout: {:?}",
        out.stdout
    );
}

/// S6（EOF 部分）：EOF 时回滚未提交事务并提示，退出码仍为 0。
#[test]
fn eof_rolls_back_open_transaction() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[1]);
    let input = "BEGIN;\nINSERT INTO t VALUES (2);\nSELECT count(*) FROM t;\n";
    let out = run_cli_stdin(dir.path(), &["app"], input);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stdout.contains("\"rows\":[[2]]"),
        "stdout: {:?}",
        out.stdout
    );
    assert!(
        out.stderr
            .contains("uncommitted transaction was rolled back at exit"),
        "stderr: {:?}",
        out.stderr
    );
    let out = run_cli(dir.path(), &["app", "SELECT count(*) FROM t"]);
    assert!(
        out.stdout.contains("\"rows\":[[1]]"),
        "stdout: {:?}",
        out.stdout
    );
}

/// S24：事务语句错误在非 TTY 下停会话——第二个 BEGIN 报
/// `transaction already active`，无事务的 COMMIT 报 `no active transaction`。
#[test]
fn nested_begin_and_commit_without_transaction_stop_the_session() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[]);
    let input = "BEGIN;\nBEGIN;\nINSERT INTO t VALUES (6);\n";
    let out = run_cli_stdin(dir.path(), &["app"], input);
    assert_eq!(
        out.code,
        Some(3),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("statement 2 failed"),
        "stderr: {:?}",
        out.stderr
    );
    assert!(
        out.stderr.contains("transaction already active"),
        "stderr: {:?}",
        out.stderr
    );
    let out = run_cli(dir.path(), &["app", "SELECT count(*) FROM t"]);
    assert!(
        out.stdout.contains("\"rows\":[[0]]"),
        "stdout: {:?}",
        out.stdout
    );

    let out = run_cli_stdin(dir.path(), &["app"], "COMMIT;\n");
    assert_eq!(
        out.code,
        Some(3),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("no active transaction"),
        "stderr: {:?}",
        out.stderr
    );
}

/// S21（打开面）：只读会话拒绝写语句，exit 3 带 SQLSTATE 25006。
#[test]
fn readonly_session_rejects_writes() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[1]);
    let input = "INSERT INTO t VALUES (5);\n";
    let out = run_cli_stdin(dir.path(), &["--readonly", "app"], input);
    assert_eq!(
        out.code,
        Some(3),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(out.stderr.contains("25006"), "stderr: {:?}", out.stderr);
    let out = run_cli(dir.path(), &["app", "SELECT count(*) FROM t"]);
    assert!(
        out.stdout.contains("\"rows\":[[1]]"),
        "stdout: {:?}",
        out.stdout
    );
}

/// S21：加密库会话带口令读写一致（crypto 构建限定）。
#[cfg(feature = "crypto")]
#[test]
fn encrypted_session_with_key() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "--key", "pw", "enc"]);
    assert_eq!(out.code, Some(0), "new failed: {:?}", out.stderr);
    let input = "CREATE TABLE t (id INT PRIMARY KEY);\nINSERT INTO t VALUES (7);\n";
    let out = run_cli_stdin(dir.path(), &["--key", "pw", "enc"], input);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    let out = run_cli(dir.path(), &["--key", "pw", "enc", "SELECT id FROM t"]);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stdout.contains("\"rows\":[[7]]"),
        "stdout: {:?}",
        out.stdout
    );
}

/// S23：附加库打开失败停会话——锁冲突 exit 4；重复别名 exit 3。
#[tokio::test]
async fn attach_failures_stop_the_session() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[7]);
    seed_int_table(dir.path(), "other", "u", &[9]);
    // 附加库被测试进程持锁：ATTACH 按锁冲突退出 4。
    let other_path = dir.path().join("db/other.db");
    let holder = Database::open(&other_path).await.unwrap();
    let input = format!("ATTACH '{}' AS x;\n", other_path.display());
    let out = run_cli_stdin(dir.path(), &["app", "--busy-timeout", "0"], &input);
    assert_eq!(
        out.code,
        Some(4),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("database is locked"),
        "stderr: {:?}",
        out.stderr
    );
    drop(holder);

    // 同一别名二次注册：exit 3。
    let input = "ATTACH 'other' AS o;\nATTACH 'other' AS o;\n";
    let out = run_cli_stdin(dir.path(), &["app", "--busy-timeout", "0"], input);
    assert_eq!(
        out.code,
        Some(3),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr
            .contains("attach alias 'o' is already registered in this session"),
        "stderr: {:?}",
        out.stderr
    );
}

// ---- T6：信号 ----

/// 等待子进程持有库文件锁（try_lock 返回 WouldBlock），10 秒 deadline。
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

/// S12：等待输入期间 SIGINT → exit 130。
#[test]
fn sigint_at_prompt_exits_130() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(out.code, Some(0), "new failed: {:?}", out.stderr);

    let child = spawn_cli_stdin(dir.path(), &["app"]);
    wait_until_lock_held(&dir.path().join("db/app.db"));
    let rc = unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
    assert_eq!(rc, 0, "kill(SIGINT) failed");
    let out = wait_cli(child);
    assert_eq!(
        out.code,
        Some(130),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
}

/// S12：等待输入期间 SIGTERM → exit 143。
#[test]
fn sigterm_at_prompt_exits_143() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(out.code, Some(0), "new failed: {:?}", out.stderr);

    let child = spawn_cli_stdin(dir.path(), &["app"]);
    wait_until_lock_held(&dir.path().join("db/app.db"));
    let rc = unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    assert_eq!(rc, 0, "kill(SIGTERM) failed");
    let out = wait_cli(child);
    assert_eq!(
        out.code,
        Some(143),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
}

/// S11：语句执行期间的 SIGINT——ATTACH 等锁时信号到达，exit 130。
#[tokio::test]
async fn sigint_during_lock_wait_exits_130() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[7]);
    seed_int_table(dir.path(), "other", "u", &[9]);
    let other_path = dir.path().join("db/other.db");
    let holder = Database::open(&other_path).await.unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_rtsql"))
        .args(["app"])
        .current_dir(dir.path())
        .env("RTSQL_HOME", dir.path())
        .env("RTSQL_BUSY_TIMEOUT", "10000")
        .env_remove("RTSQL_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rtsql session");
    let mut stdin = child.stdin.take().unwrap();
    let _ = stdin.write_all(format!("ATTACH '{}' AS x;\n", other_path.display()).as_bytes());
    // 等 500 毫秒让 ATTACH 进入等锁，再发 SIGINT（先例
    // busy_timeout_test 的 500 毫秒锚点）。
    std::thread::sleep(Duration::from_millis(500));
    let rc = unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
    assert_eq!(rc, 0, "kill(SIGINT) failed");
    drop(stdin);
    let out = wait_cli(child);
    assert_eq!(
        out.code,
        Some(130),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    drop(holder);
}

// ---- Review F1：stdin 读失败退出路径的结束回滚 ----

/// stdin 读失败（非法 UTF-8 字节）时回滚未提交事务：exit 1，stderr 含读
/// 失败文案与回滚提示，重开后未提交的行不可见。
#[test]
fn stdin_read_failure_rolls_back_open_transaction() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[1]);

    let out = run_cli_stdin_bytes(
        dir.path(),
        &["app"],
        b"BEGIN;\nINSERT INTO t VALUES (2);\n\xff",
    );
    assert_eq!(
        out.code,
        Some(1),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("failed to read stdin"),
        "stderr: {:?}",
        out.stderr
    );
    assert!(
        out.stderr
            .contains("uncommitted transaction was rolled back at exit"),
        "stderr: {:?}",
        out.stderr
    );
    let out = run_cli(dir.path(), &["app", "SELECT id FROM t ORDER BY id"]);
    assert_eq!(
        out.stdout, "{\"columns\":[\"id\"],\"rows\":[[1]]}\n",
        "stdout: {:?}",
        out.stdout
    );
}

// ---- T10：文档与 --help ----

/// S27：`--help` 反映会话形态。断言用「进入会话」四个字而不是整句，因为
/// clap 会按终端宽度折行，句中的空格可能被换成换行。
#[test]
fn help_mentions_the_session() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["--help"]);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(out.stdout.contains("进入会话"), "stdout: {:?}", out.stdout);
}

// ---- T7：元命令 ----

/// `.help` 的 8 行（design D10）。
const HELP_TEXT: &str = "\
.detach NAME       Detach an attached database
.databases         List the main and attached databases
.help              Show this help
.mode NAME         Set the output format: table, json, csv or tsv
.quit              Leave the session
.schema [NAME]     Show CREATE TABLE statements, for one table if NAME is given
.tables            List tables of the main and attached databases
.timer on|off      Print stage timing of each statement on stderr
";

/// S13：`.mode csv` 影响后续结果与错误的渲染；模式命令本身不输出、不计数。
#[test]
fn mode_csv_renders_rows_and_text_errors() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[7]);
    let input = ".mode csv\nSELECT id FROM t;\nSELECT id FROM nosuch;\n";
    let out = run_cli_stdin(dir.path(), &["app"], input);
    assert_eq!(
        out.code,
        Some(3),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert_eq!(out.stdout, "id\n7\n", "stdout: {:?}", out.stdout);
    // design D6（A3）：非 TTY 且 k > 1 时追加前序语句说明；`.mode csv` 后
    // 文本模式行尾带 ` [SQLSTATE …]`。
    assert_eq!(
        out.stderr,
        "statement 2 failed: Table 'nosuch' not found: table not found: nosuch; statement: SELECT id FROM nosuch; previous statement(s) were committed [SQLSTATE 42P01]\n",
        "stderr: {:?}",
        out.stderr
    );
}

/// S13：`.mode json` 之后错误按 JSON 对象渲染（命令行格式被覆盖）。
#[test]
fn mode_json_renders_error_object() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[7]);
    let input = ".mode json\nSELECT id FROM nosuch;\n";
    let out = run_cli_stdin(dir.path(), &["app", "--format", "csv"], input);
    assert_eq!(
        out.code,
        Some(3),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert_eq!(
        out.stderr,
        "{\"error\":\"statement 1 failed: Table 'nosuch' not found: table not found: nosuch; statement: SELECT id FROM nosuch\",\"sqlstate\":\"42P01\"}\n",
        "stderr: {:?}",
        out.stderr
    );
}

/// S15：`.mode` 参数取值不对按用法错误处理（exit 1）。
#[test]
fn mode_with_unknown_name_is_invalid_arguments() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[7]);
    let out = run_cli_stdin(dir.path(), &["app"], ".mode xml\n");
    assert_eq!(
        out.code,
        Some(1),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr
            .contains("unknown command or invalid arguments: '.mode xml'"),
        "stderr: {:?}",
        out.stderr
    );
}

/// S15：未知元命令按用法错误处理，文案提示 `.help`。
#[test]
fn unknown_meta_command_errors() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[7]);
    let out = run_cli_stdin(dir.path(), &["app"], ".foo\n");
    assert_eq!(
        out.code,
        Some(1),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr
            .contains("unknown command or invalid arguments: '.foo'; enter .help for help"),
        "stderr: {:?}",
        out.stderr
    );
}

/// S26：`.help` 向 stdout 恰好写 8 行命令说明。
#[test]
fn help_lists_commands() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[7]);
    let out = run_cli_stdin(dir.path(), &["app"], ".help\n");
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert_eq!(out.stdout, HELP_TEXT, "stdout: {:?}", out.stdout);
    assert_eq!(out.stderr, "", "stderr: {:?}", out.stderr);
}

/// S26：`.quit` 立即结束会话，缓冲里剩余的输入不执行。
#[test]
fn quit_stops_before_next_statement() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[7]);
    let input = "SELECT id FROM t;\n.quit\nSELECT id FROM t;\n";
    let out = run_cli_stdin(dir.path(), &["app"], input);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert_eq!(
        out.stdout, "{\"columns\":[\"id\"],\"rows\":[[7]]}\n",
        "stdout: {:?}",
        out.stdout
    );
    assert_eq!(out.stderr, "", "stderr: {:?}", out.stderr);
}

/// S26：`.quit` 时未提交事务由统一收口回滚并提示，重开无 8。
#[test]
fn quit_rolls_back_open_transaction() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[7]);
    let input = "BEGIN;\nINSERT INTO t VALUES (8);\n.quit\n";
    let out = run_cli_stdin(dir.path(), &["app"], input);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr
            .contains("uncommitted transaction was rolled back at exit"),
        "stderr: {:?}",
        out.stderr
    );
    let out = run_cli(dir.path(), &["app", "SELECT id FROM t"]);
    assert_eq!(
        out.stdout, "{\"columns\":[\"id\"],\"rows\":[[7]]}\n",
        "stdout: {:?}",
        out.stdout
    );
}

/// S14：`.tables` 列主库与附加库的用户表，附加库写作 `别名.表名`。
#[test]
fn tables_list_main_and_attached() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[7]);
    seed_int_table(dir.path(), "other", "u", &[9]);
    let input = "ATTACH 'other' AS o;\n.tables\n";
    let out = run_cli_stdin(dir.path(), &["app"], input);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert_eq!(
        out.stdout, "{\"affected_rows\":0}\nt\no.u\n",
        "stdout: {:?}",
        out.stdout
    );
    assert_eq!(out.stderr, "", "stderr: {:?}", out.stderr);
}

/// S14：`.schema` 输出主库与附加库全部用户表 DDL；带参数只输出该表
/// （`别名.表名` 取附加库，否则取主库）。
#[test]
fn schema_prints_ddl_for_main_attached_and_one_table() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[7]);
    seed_int_table(dir.path(), "other", "u", &[9]);
    let input = "ATTACH 'other' AS o;\n.schema\n.schema o.u\n.schema t\n";
    let out = run_cli_stdin(dir.path(), &["app"], input);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert_eq!(
        out.stdout,
        "{\"affected_rows\":0}\n\
         CREATE TABLE \"t\" (\"id\" INTEGER PRIMARY KEY);\n\
         CREATE TABLE \"u\" (\"id\" INTEGER PRIMARY KEY);\n\
         CREATE TABLE \"u\" (\"id\" INTEGER PRIMARY KEY);\n\
         CREATE TABLE \"t\" (\"id\" INTEGER PRIMARY KEY);\n",
        "stdout: {:?}",
        out.stdout
    );
    assert_eq!(out.stderr, "", "stderr: {:?}", out.stderr);
}

/// MS63 Iter003（T8 / A16 渲染面）：交互 `.schema` 渲染 CHECK 约束——无参与
/// 带单表参数两形态输出与 `rtsql schema` 同一渲染函数，含
/// `CONSTRAINT "<name>" CHECK (<expr>)` 段。
#[test]
fn schema_dot_command_renders_check_constraints() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(out.code, Some(0), "new failed: {:?}", out.stderr);

    let input = "CREATE TABLE t (id INT PRIMARY KEY, age INT CHECK (age > 0), v INT);\n.schema\n.schema t\n";
    let out = run_cli_stdin(dir.path(), &["app"], input);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    let lines: Vec<String> = out
        .stdout
        .lines()
        .filter(|line| line.starts_with("CREATE TABLE \"t\" "))
        .map(|line| line.to_string())
        .collect();
    assert_eq!(lines.len(), 2, "both .schema forms print the table: {:?}", out.stdout);
    assert_eq!(
        lines[0], lines[1],
        "no-arg and one-table .schema must render the identical DDL line"
    );
    assert!(
        lines[0].contains("CONSTRAINT \"t_age_check\" CHECK (age > 0)"),
        ".schema must render the check constraint: {:?}",
        out.stdout
    );
    assert_eq!(out.stderr, "", "stderr: {:?}", out.stderr);
}

/// S14：`.schema` 表或别名不存在按 General 处理。
#[test]
fn schema_unknown_table_errors() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[7]);
    let out = run_cli_stdin(dir.path(), &["app"], ".schema nosuch\n");
    assert_eq!(
        out.code,
        Some(1),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("no such table: nosuch"),
        "stderr: {:?}",
        out.stderr
    );
}

/// S14：`.databases` 列主库与附加库的名称与路径。
#[test]
fn databases_lists_main_and_attached() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[7]);
    seed_int_table(dir.path(), "other", "u", &[9]);
    let input = "ATTACH 'other' AS o;\n.databases\n";
    let out = run_cli_stdin(dir.path(), &["app"], input);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    let expected = format!(
        "{{\"affected_rows\":0}}\nmain {}\no {}\n",
        dir.path().join("db/app.db").display(),
        dir.path().join("db/other.db").display()
    );
    assert_eq!(out.stdout, expected, "stdout: {:?}", out.stdout);
    assert_eq!(out.stderr, "", "stderr: {:?}", out.stderr);
}

// ---- T8：诊断元命令 `.timer` ----

/// S16：`.timer on` 之后每条经语句管道的语句在 stderr 输出统一诊断的阶段
/// 耗时；stdout 不变。
#[test]
fn timer_prints_stage_timing() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[7]);
    let input = ".timer on\nSELECT id FROM t;\n";
    let out = run_cli_stdin(dir.path(), &["app"], input);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert_eq!(
        out.stdout, "{\"columns\":[\"id\"],\"rows\":[[7]]}\n",
        "stdout: {:?}",
        out.stdout
    );
    let stderr_lines: Vec<&str> = out.stderr.lines().collect();
    assert!(
        !stderr_lines.is_empty(),
        "stderr must have the diagnostics line: {:?}",
        out.stderr
    );
    assert!(
        stderr_lines[0].starts_with("diagnostics sql="),
        "first stderr line: {:?}",
        stderr_lines[0]
    );
    for stage in ["stage parse", "stage plan", "stage execute"] {
        assert!(
            out.stderr.contains(stage),
            "stderr must contain {stage}: {:?}",
            out.stderr
        );
    }
}

/// S16：`.timer off` 恢复静默。
#[test]
fn timer_off_restores_silence() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[7]);
    let input = ".timer on\nSELECT id FROM t;\n.timer off\nSELECT id FROM t;\n";
    let out = run_cli_stdin(dir.path(), &["app"], input);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert_eq!(
        out.stderr.matches("diagnostics sql=").count(),
        1,
        "stderr: {:?}",
        out.stderr
    );
}

/// S16：ATTACH 与事务语句不产生诊断输出。
#[test]
fn timer_skips_attach_and_transaction_statements() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[7]);
    seed_int_table(dir.path(), "other", "u", &[9]);
    let input = "BEGIN;\n.timer on\nATTACH 'other' AS o;\nSELECT id FROM o.u;\nCOMMIT;\n";
    let out = run_cli_stdin(dir.path(), &["app"], input);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert_eq!(
        out.stderr.matches("diagnostics sql=").count(),
        1,
        "stderr: {:?}",
        out.stderr
    );
}

/// S16：解析失败也形成摘要（只含 parse 阶段，Error 级），随 Parse error
/// 一起写 stderr，退出码 3。
#[test]
fn timer_reports_parse_failure() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[7]);
    let input = ".timer on\nSELEC 1;\n";
    let out = run_cli_stdin(dir.path(), &["app"], input);
    assert_eq!(
        out.code,
        Some(3),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert_eq!(
        out.stderr.matches("diagnostics sql=").count(),
        1,
        "stderr: {:?}",
        out.stderr
    );
    assert!(
        out.stderr.contains("Parse error"),
        "stderr: {:?}",
        out.stderr
    );
}

/// S16：`.timer` 参数不是 on/off 时按用法错误处理。
#[test]
fn timer_with_invalid_argument_errors() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[7]);
    let out = run_cli_stdin(dir.path(), &["app"], ".timer maybe\n");
    assert_eq!(
        out.code,
        Some(1),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr
            .contains("unknown command or invalid arguments: '.timer maybe'"),
        "stderr: {:?}",
        out.stderr
    );
}

// ---- T9：卸下附加库 `.detach` ----

/// S17：`.detach` 释放别名与文件锁——另一进程在会话存活时能打开该文件，
/// 同一别名可以再次 ATTACH。
#[test]
fn detach_releases_alias_and_lock() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[7]);
    seed_int_table(dir.path(), "other", "u", &[9]);

    let mut child = spawn_cli_stdin(dir.path(), &["app"]);
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let lines = spawn_line_reader(stdout);

    // 1. ATTACH 后以 `.databases` 的 `o` 行做同步点；另一进程开库按锁冲突
    //    退出 4。
    stdin
        .write_all(b"ATTACH 'other' AS o;\n.databases\n")
        .unwrap();
    let line = recv_line(&lines, Duration::from_secs(60));
    assert!(line.starts_with("{\"affected_rows\":0}"), "line: {line:?}");
    let line = recv_line(&lines, Duration::from_secs(60));
    assert!(line.starts_with("main "), "line: {line:?}");
    let line = recv_line(&lines, Duration::from_secs(60));
    assert!(line.starts_with("o "), "line: {line:?}");
    let probe = run_cli(dir.path(), &["--busy-timeout", "0", "other", "SELECT 1"]);
    assert_eq!(
        probe.code,
        Some(4),
        "stdout: {:?} stderr: {:?}",
        probe.stdout,
        probe.stderr
    );

    // 2. `.detach o` 之后 `.databases` 只有 `main` 一行；同一命令开库成功。
    stdin.write_all(b".detach o\n.databases\n").unwrap();
    let line = recv_line(&lines, Duration::from_secs(60));
    assert!(line.starts_with("main "), "line: {line:?}");
    match lines.recv_timeout(Duration::from_millis(300)) {
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        other => panic!("unexpected output after the main line: {other:?}"),
    }
    let probe = run_cli(dir.path(), &["--busy-timeout", "0", "other", "SELECT 1"]);
    assert_eq!(
        probe.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        probe.stdout,
        probe.stderr
    );

    // 3. 同一别名再次 ATTACH 并跨库查询。
    stdin
        .write_all(b"ATTACH 'other' AS o;\nSELECT count(*) FROM o.u;\n")
        .unwrap();
    let line = recv_line(&lines, Duration::from_secs(60));
    assert!(line.starts_with("{\"affected_rows\":0}"), "line: {line:?}");
    let line = recv_line(&lines, Duration::from_secs(60));
    assert!(line.contains("\"rows\":[[1]]"), "line: {line:?}");
    drop(stdin);
    let code = wait_exit(&mut child, Duration::from_secs(60));
    assert_eq!(code, 0, "session must exit 0 after EOF");
}

/// S17：别名按小写匹配——`.detach O` 卸下注册为 `o` 的附加库。
#[test]
fn detach_alias_is_case_insensitive() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[7]);
    seed_int_table(dir.path(), "other", "u", &[9]);
    let input = "ATTACH 'other' AS o;\n.detach O\n.databases\n";
    let out = run_cli_stdin(dir.path(), &["app"], input);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    let expected = format!(
        "{{\"affected_rows\":0}}\nmain {}\n",
        dir.path().join("db/app.db").display()
    );
    assert_eq!(out.stdout, expected, "stdout: {:?}", out.stdout);
}

/// S18：显式事务进行中拒绝卸下，exit 1。
#[test]
fn detach_in_transaction_rejected() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[7]);
    seed_int_table(dir.path(), "other", "u", &[9]);
    let input = "ATTACH 'other' AS o;\nBEGIN;\n.detach o\n";
    let out = run_cli_stdin(dir.path(), &["app"], input);
    assert_eq!(
        out.code,
        Some(1),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr
            .contains("cannot detach 'o' while a transaction is in progress"),
        "stderr: {:?}",
        out.stderr
    );
}

/// S18：别名未注册时拒绝卸下，exit 1。
#[test]
fn detach_unknown_alias_rejected() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[7]);
    let out = run_cli_stdin(dir.path(), &["app"], ".detach nosuch\n");
    assert_eq!(
        out.code,
        Some(1),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr
            .contains("attach alias 'nosuch' is not registered in this session"),
        "stderr: {:?}",
        out.stderr
    );
}

/// S19：关闭失败（位点路径被目录占据的注入形态，先例
/// `attached_close_failure_preserves_primary_status`）报错 exit 1；修复
/// 现场后重开，已提交的行由 WAL 保全。注入在 ATTACH 与会话内插入之后——
/// 开库路径会写位点文件，目录必须晚于 ATTACH 出现。
#[test]
fn detach_close_failure_is_reported() {
    let dir = fixture();
    seed_int_table(dir.path(), "app", "t", &[7]);
    seed_int_table(dir.path(), "other", "u", &[9]);

    let mut child = spawn_cli_stdin(dir.path(), &["app"]);
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let lines = spawn_line_reader(stdout);

    stdin
        .write_all(b"ATTACH 'other' AS o;\n.databases\n")
        .unwrap();
    let line = recv_line(&lines, Duration::from_secs(60));
    assert!(line.starts_with("{\"affected_rows\":0}"), "line: {line:?}");
    let line = recv_line(&lines, Duration::from_secs(60));
    assert!(line.starts_with("main "), "line: {line:?}");
    let line = recv_line(&lines, Duration::from_secs(60));
    assert!(line.starts_with("o "), "line: {line:?}");

    // 会话内插入一行（待落盘工作），再注入位点目录，然后卸下。
    stdin.write_all(b"INSERT INTO o.u VALUES (8);\n").unwrap();
    let line = recv_line(&lines, Duration::from_secs(60));
    assert!(line.starts_with("{\"affected_rows\":1}"), "line: {line:?}");
    let site = dir.path().join("db/other.checkpoint");
    let _ = std::fs::remove_file(&site);
    std::fs::create_dir(&site).unwrap();

    stdin.write_all(b".detach o\n").unwrap();
    drop(stdin);
    let code = wait_exit(&mut child, Duration::from_secs(60));
    assert_eq!(code, 1, "session must exit 1 after detach close failure");
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert!(
        stderr.contains("close failed: attached database 'o'"),
        "stderr: {stderr:?}"
    );

    // 修复现场后重开：8 与 9 都在。
    std::fs::remove_dir_all(&site).unwrap();
    let out = run_cli(dir.path(), &["other", "SELECT id FROM u ORDER BY id"]);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert_eq!(
        out.stdout, "{\"columns\":[\"id\"],\"rows\":[[8],[9]]}\n",
        "stdout: {:?}",
        out.stdout
    );
}
