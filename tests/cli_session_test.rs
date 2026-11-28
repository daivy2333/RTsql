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
