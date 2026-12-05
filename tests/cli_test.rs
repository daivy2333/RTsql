//! MS10-T01 CLI 集成测试 —— 通过真二进制（`CARGO_BIN_EXE_rtsql`）验证
//! one-shot 执行、名称解析、渲染格式、退出码分类与 close 落盘语义。
//!
//! 每个 spawn 都以独立 TempDir 为 CWD，并把 `RTSQL_HOME` 指向该 TempDir
//! （并行安全，同时覆盖 R2 的 RTSQL_HOME 解析场景）；fixture 预建 `db/`
//! 子目录（CLI 不建目录，父目录缺失按契约报错退出 1）。stdout/stderr 始终
//! 为管道（非 TTY），因此默认格式为 JSON。

#![cfg(all(feature = "network", feature = "cli"))]
use rtsql::database::Database;
use rtsql::network::protocol::{to_response, Response};
use rtsql::storage::page_format::ColumnType;
use rtsql::storage::HEADER_SIZE;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

struct CliOutput {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// 运行 rtsql 二进制并等待退出；60s 未退出则 kill 并 panic
/// （one-shot CLI 必须自行退出，挂起即为行为错误）。
fn run_cli(dir: &Path, args: &[&str]) -> CliOutput {
    wait_cli(spawn_cli(dir, args))
}

/// 启动 rtsql 二进制但不等待退出（信号用例需要向存活进程发信号）。
fn spawn_cli(dir: &Path, args: &[&str]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_rtsql"))
        .args(args)
        .current_dir(dir)
        .env("RTSQL_HOME", dir)
        .env_remove("RTSQL_KEY")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rtsql binary")
}

/// 启动 rtsql 二进制且 stdin 为管道（`restore <db> -` 用例向其写入输入）。
fn spawn_cli_stdin(dir: &Path, args: &[&str]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_rtsql"))
        .args(args)
        .current_dir(dir)
        .env("RTSQL_HOME", dir)
        .env_remove("RTSQL_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rtsql binary with piped stdin")
}

/// 向 stdin 管道写入输入后等待退出。子进程若在读 stdin 前退出，写入以
/// EPIPE 失败属预期（退出码断言承载结果），不视为夹具错误。
fn run_cli_stdin(dir: &Path, args: &[&str], input: &str) -> CliOutput {
    let mut child = spawn_cli_stdin(dir, args);
    let mut stdin = child.stdin.take().unwrap();
    let _ = stdin.write_all(input.as_bytes());
    drop(stdin); // 关闭写端，子进程 read_to_string 见 EOF
    wait_cli(child)
}

/// 等待子进程退出并收集输出；60s 未退出则 kill 并 panic。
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
                    panic!("rtsql did not exit within 60s (one-shot CLI must terminate)");
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

/// 每个测试独立的仓库现场：TempDir + 预建 `db/` 集中存储目录
fn fixture() -> TempDir {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("db")).unwrap();
    dir
}

/// 建表 + 插入一行种子数据（裸名 `app` → `$RTSQL_HOME/db/app.db`）；
/// 任何一步失败即 panic。T10 机械校准：主命令不再隐式建库，先经 `new` 创建。
fn seed_users(dir: &Path) {
    let out = run_cli(dir, &["new", "app"]);
    assert_eq!(out.code, Some(0), "new app failed: {}", out.stderr);

    let out = run_cli(
        dir,
        &[
            "app",
            "CREATE TABLE users (id INT PRIMARY KEY, name STRING)",
        ],
    );
    assert_eq!(out.code, Some(0), "create users failed: {}", out.stderr);

    let out = run_cli(dir, &["app", "INSERT INTO users VALUES (1, 'Alice')"]);
    assert_eq!(out.code, Some(0), "insert alice failed: {}", out.stderr);
}

/// ① 成功 SELECT：退出 0，table 格式输出含列名表头与数据
#[test]
fn test_select_success_table_header() {
    let dir = fixture();
    seed_users(dir.path());

    let out = run_cli(
        dir.path(),
        &["app", "SELECT id, name FROM users", "--format", "table"],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("id") && out.stdout.contains("name"),
        "missing column headers in table output: {:?}",
        out.stdout
    );
    assert!(
        out.stdout.contains("Alice"),
        "missing row data in table output: {:?}",
        out.stdout
    );
}

/// ①（RTM R3/A6）别名与聚合表头：别名优先，无别名聚合用引擎 result_column_name 文本
#[test]
fn test_alias_and_aggregate_headers() {
    let dir = fixture();
    seed_users(dir.path());

    let out = run_cli(
        dir.path(),
        &["app", "SELECT COUNT(*) AS cnt, AVG(id) FROM users"],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["columns"], serde_json::json!(["cnt", "avg_id"]));
    assert_eq!(parsed["rows"], serde_json::json!([[1, 1.0]]));
}

/// ①（RTM R3）JOIN 查询表头：两个投影列名都出现在 table 输出中
#[test]
fn test_join_select_header() {
    let dir = fixture();
    seed_users(dir.path());

    let out = run_cli(
        dir.path(),
        &["app", "CREATE TABLE orders (user_id INT, total INT)"],
    );
    assert_eq!(out.code, Some(0), "create orders failed: {}", out.stderr);

    let out = run_cli(dir.path(), &["app", "INSERT INTO orders VALUES (1, 42)"]);
    assert_eq!(out.code, Some(0), "insert order failed: {}", out.stderr);

    let out = run_cli(
        dir.path(),
        &[
            "app",
            "SELECT users.id, orders.total FROM users JOIN orders ON users.id = orders.user_id",
            "--format",
            "table",
        ],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("id") && out.stdout.contains("total"),
        "missing JOIN column headers: {:?}",
        out.stdout
    );
}

/// ② 用法错误：无参数退出 2
#[test]
fn test_usage_error_exit_2() {
    let dir = fixture();
    let out = run_cli(dir.path(), &[]);
    assert_eq!(
        out.code,
        Some(2),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
}

/// ③ SQL 错误（parse / plan）：退出 3 且 stderr 有错误信息
#[test]
fn test_sql_error_exit_3() {
    let dir = fixture();
    seed_users(dir.path());

    let out = run_cli(dir.path(), &["app", "SELEC id FROM users"]);
    assert_eq!(
        out.code,
        Some(3),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(!out.stderr.is_empty(), "parse error must go to stderr");

    let out = run_cli(dir.path(), &["app", "SELECT id FROM missing_table"]);
    assert_eq!(
        out.code,
        Some(3),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(!out.stderr.is_empty(), "plan error must go to stderr");
}

/// ④ 多语句分片执行（MS10-T04 替换原护栏语义）：`;` 分隔的双 INSERT 逐条
/// 生效、顺序输出两段受影响行数、退出 0；重开可见两行（独立事务均已提交）。
#[test]
fn test_multi_statement_executes() {
    let dir = fixture();
    seed_users(dir.path());

    let out = run_cli(
        dir.path(),
        &[
            "app",
            "INSERT INTO users VALUES (2, 'Bob'); INSERT INTO users VALUES (3, 'Carol')",
        ],
    );
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );

    // 顺序两段受影响行数输出（非 TTY 默认 json）
    let mut docs = out.stdout.trim().lines();
    let first: serde_json::Value = serde_json::from_str(docs.next().expect("first doc")).unwrap();
    let second: serde_json::Value = serde_json::from_str(docs.next().expect("second doc")).unwrap();
    assert_eq!(first["affected_rows"], serde_json::json!(1));
    assert_eq!(second["affected_rows"], serde_json::json!(1));

    // 重开：两条独立事务均已提交（行序无关断言）
    let out = run_cli(dir.path(), &["app", "SELECT name FROM users"]);
    assert_eq!(out.code, Some(0));
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    let mut names: Vec<String> = parsed["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r[0].as_str().unwrap().to_string())
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec!["Alice", "Bob", "Carol"],
        "both inserts must be committed"
    );
}

/// ④（S2）顺序渲染：INSERT 的受影响行文档在前，SELECT 的 rows 文档在后，
/// json 格式下为两个独立 JSON 文档（逐行 JSONL 风格）。
/// （SELECT id, name 恰为 users 全 schema；I034 修复后 scan 路径表头 =
/// 投影列名（与 test_piped_default_json 同契约），断言在投影语义下成立，
/// 避免在多语句用例中锁死子集投影形状。）
#[test]
fn test_multi_statement_sequential_render() {
    let dir = fixture();
    seed_users(dir.path());

    let out = run_cli(
        dir.path(),
        &[
            "app",
            "INSERT INTO users VALUES (9, 'Zed'); SELECT id, name FROM users",
            "--format",
            "json",
        ],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);

    let lines: Vec<&str> = out.stdout.trim().lines().collect();
    assert_eq!(
        lines.len(),
        2,
        "expected two independent JSON documents: {:?}",
        out.stdout
    );
    let insert_doc: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    let select_doc: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
    assert_eq!(insert_doc["affected_rows"], serde_json::json!(1));
    assert_eq!(select_doc["columns"], serde_json::json!(["id", "name"]));
    let mut rows: Vec<(i64, String)> = select_doc["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r[0].as_i64().unwrap(), r[1].as_str().unwrap().to_string()))
        .collect();
    rows.sort();
    assert_eq!(rows, vec![(1, "Alice".to_string()), (9, "Zed".to_string())]);
}

/// ④（S5，2026-09-08 用户批准修订：no-FROM SELECT 引擎不可达，见 Act Response
/// Blocker Resolution）分号边界：连续分号（空语句跳过）、字符串字面量内分号
/// （不分片）、尾随分号（合法）——按两条语句执行且退出 0。
#[test]
fn test_multi_statement_semicolon_boundaries() {
    let dir = fixture();
    seed_users(dir.path());

    let out = run_cli(
        dir.path(),
        &[
            "app",
            "SELECT id FROM users;; SELECT name FROM users WHERE name = 'a;b';",
        ],
    );
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );

    let lines: Vec<&str> = out.stdout.trim().lines().collect();
    assert_eq!(
        lines.len(),
        2,
        "expected exactly two statements' outputs: {:?}",
        out.stdout
    );
    let first: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    let second: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
    assert_eq!(first["rows"], serde_json::json!([[1]]));
    assert_eq!(
        second["rows"],
        serde_json::json!([]),
        "string literal 'a;b' matches no row (and must not be split)"
    );
}

/// ④（S3）fail-fast：中间语句失败 → 退出 3，错误含失败语句序号（第 2 条/共 3 条）
/// 与语句文本，并注明前序语句已生效；失败后语句未执行。
#[test]
fn test_multi_statement_fail_fast() {
    let dir = fixture();
    seed_users(dir.path());

    let out = run_cli(
        dir.path(),
        &[
            "app",
            "INSERT INTO users VALUES (2, 'Bob'); INSERT INTO missing_table VALUES (3); INSERT INTO users VALUES (4, 'Dan')",
        ],
    );
    assert_eq!(
        out.code,
        Some(3),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("statement 2 of 3"),
        "error must locate the failing statement: {:?}",
        out.stderr
    );
    assert!(
        out.stderr.contains("missing_table"),
        "error must contain the failing statement text: {:?}",
        out.stderr
    );
    assert!(
        out.stderr.contains("previous statement(s) were committed"),
        "error must note prior statements took effect: {:?}",
        out.stderr
    );

    // 部分生效：仅第 1 条 INSERT 落库（fail-fast 阻止第 3 条）
    let out = run_cli(dir.path(), &["app", "SELECT id FROM users"]);
    assert_eq!(out.code, Some(0));
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    let mut ids: Vec<i64> = parsed["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r[0].as_i64().unwrap())
        .collect();
    ids.sort();
    assert_eq!(ids, vec![1, 2], "only the first statement may take effect");
}

/// ④（S4）语法错误整体拒绝：parse 在任何语句执行前失败（零执行），
/// 错误保留解析器行/列定位文本（不套语句序号模板）。
#[test]
fn test_multi_statement_parse_error_zero_exec() {
    let dir = fixture();
    seed_users(dir.path());

    let out = run_cli(
        dir.path(),
        &["app", "INSERT INTO users VALUES (2, 'Bob'); SELEC typo"],
    );
    assert_eq!(
        out.code,
        Some(3),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("Line:"),
        "parse error must keep parser line/column location: {:?}",
        out.stderr
    );

    // 零执行：parse 失败前的 INSERT 也未生效
    let out = run_cli(dir.path(), &["app", "SELECT id FROM users"]);
    assert_eq!(out.code, Some(0));
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["rows"],
        serde_json::json!([[1]]),
        "no statement may execute when parse fails"
    );
}

/// ⑤ 非 TTY（管道）默认 JSON：columns + rows 自描述形状
#[test]
fn test_piped_default_json() {
    let dir = fixture();
    seed_users(dir.path());

    let out = run_cli(dir.path(), &["app", "SELECT id, name FROM users"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["columns"], serde_json::json!(["id", "name"]));
    assert_eq!(parsed["rows"], serde_json::json!([[1, "Alice"]]));
}

/// ⑥ `--format csv`：RFC 4180 转义（引号翻倍 + 引号包裹）。
/// MS10-T01 Iter001（T9 校准）：子集投影 + PK 点查（IndexScan 路径）——
/// 正是真投影修复的表头错位场景，行与表头一致地只含投影列。
#[test]
fn test_csv_format_escaping() {
    let dir = fixture();
    seed_users(dir.path());

    let out = run_cli(
        dir.path(),
        &["app", "INSERT INTO users VALUES (2, 'a\"b,c')"],
    );
    assert_eq!(out.code, Some(0), "insert special failed: {}", out.stderr);

    let out = run_cli(
        dir.path(),
        &[
            "app",
            "SELECT name FROM users WHERE id = 2",
            "--format",
            "csv",
        ],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "name\n\"a\"\"b,c\"\n");
}

/// ⑦ DML 输出 affected_rows，退出 0
#[test]
fn test_insert_affected_rows() {
    let dir = fixture();
    seed_users(dir.path());

    let out = run_cli(dir.path(), &["app", "INSERT INTO users VALUES (9, 'Zed')"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["affected_rows"], serde_json::json!(1));
}

/// ⑧ close 语义：进程退出后数据可见（checkpoint 落盘），WAL 被截断为最小长度
#[test]
fn test_close_persists_and_truncates_wal() {
    let dir = fixture();
    seed_users(dir.path());

    // 新进程重开：上一进程 close() 后数据可见
    let out = run_cli(dir.path(), &["app", "SELECT id, name FROM users"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["rows"], serde_json::json!([[1, "Alice"]]));

    // WAL 截断的等价可观察断言：checkpoint 后 WAL 不再累积
    let wal = dir.path().join("db/app.wal");
    let wal_len = std::fs::metadata(&wal).expect("wal file must exist").len();
    assert!(
        wal_len < 1024,
        "WAL should be truncated by close(), got {} bytes",
        wal_len
    );
}

/// T10 语义更新（原「T5: 不存在的裸名库沿用 open 语义静默创建，建表后往返
/// 可查」）：主命令对缺失库显式拒绝（exit 1 + `rtsql new` 指引、零文件创建），
/// 经 `new` 创建后建表与查询往返可查。lib `Database::open` 建库语义不变
/// （由 lib 侧既有用例锁定）。
#[test]
fn test_fresh_db_requires_new_then_selects_empty() {
    let dir = fixture();
    assert!(!dir.path().join("db/fresh.db").exists());

    let out = run_cli(dir.path(), &["fresh", "CREATE TABLE t (id INT)"]);
    assert_eq!(out.code, Some(1), "stderr: {}", out.stderr);
    assert!(
        !dir.path().join("db/fresh.db").exists(),
        "missing db must not be created by the main command"
    );

    let out = run_cli(dir.path(), &["new", "fresh"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let out = run_cli(dir.path(), &["fresh", "CREATE TABLE t (id INT)"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);

    let out = run_cli(dir.path(), &["fresh", "SELECT id FROM t"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["rows"], serde_json::json!([]));
}

/// T5: 页不对齐的垃圾文件打开失败 → stderr 报错，退出 1
#[test]
fn test_corrupt_file_open_fails_exit_1() {
    let dir = fixture();
    let junk = dir.path().join("junk.db");
    std::fs::write(&junk, vec![0u8; 100]).unwrap();

    let out = run_cli(dir.path(), &[junk.to_str().unwrap(), "SELECT 1"]);
    assert_eq!(
        out.code,
        Some(1),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(!out.stderr.is_empty(), "open failure must go to stderr");
}

// ---- T03：文件格式头（database-file-format-header spec） ----

/// R2-S1：8KiB 垃圾文件干净拒绝——exit 1 + stderr 报 not an RTsql database
/// 与路径，文件内容未被修改。（RED 基线：catalog 解析 panic → abort，code=None）
#[test]
fn test_garbage_file_clean_rejection_exit_1() {
    let dir = fixture();
    let junk = dir.path().join("garbage.db");
    let bytes: Vec<u8> = (0..8192usize).map(|i| (i % 251) as u8).collect();
    std::fs::write(&junk, &bytes).unwrap();

    let out = run_cli(dir.path(), &[junk.to_str().unwrap(), "SELECT 1"]);
    assert_eq!(
        out.code,
        Some(1),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("not an RTsql database"),
        "stderr must name the format problem: {:?}",
        out.stderr
    );
    assert!(
        out.stderr.contains(junk.to_str().unwrap()),
        "stderr must contain the db path: {:?}",
        out.stderr
    );
    assert_eq!(
        std::fs::read(&junk).unwrap(),
        bytes,
        "rejection must not modify the file"
    );
}

/// R2-S2：文件由新版创建 → exit 1 + "newer version" 文案。
#[test]
fn test_newer_version_file_exit_1() {
    let dir = fixture();
    let db = dir.path().join("future.db");
    let mut bytes = vec![0u8; 64 + 4096];
    bytes[..8].copy_from_slice(b"RTSQLDB\0");
    bytes[8..12].copy_from_slice(&3u32.to_le_bytes());
    bytes[16..20].copy_from_slice(&4096u32.to_le_bytes());
    std::fs::write(&db, &bytes).unwrap();

    let out = run_cli(dir.path(), &[db.to_str().unwrap(), "SELECT 1"]);
    assert_eq!(
        out.code,
        Some(1),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("newer version"),
        "stderr must say the file is from a newer version: {:?}",
        out.stderr
    );
}

/// R3-S2：头拒绝不触碰伴生文件——失败后同目录无 `.wal` / `.checkpoint`。
#[test]
fn test_header_rejection_leaves_no_companion_files() {
    let dir = fixture();
    let db = dir.path().join("bad.db");
    std::fs::write(&db, vec![0u8; 8192]).unwrap();

    let out = run_cli(dir.path(), &[db.to_str().unwrap(), "SELECT 1"]);
    assert_eq!(
        out.code,
        Some(1),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        !dir.path().join("bad.wal").exists(),
        "wal must not be created on rejection"
    );
    assert!(
        !dir.path().join("bad.checkpoint").exists(),
        "checkpoint must not be created on rejection"
    );
}

/// R3-S1：锁先于头校验——垃圾文件被持锁 → exit 4 而非格式错 1。（GREEN 守卫）
#[test]
fn test_lock_precedes_header_validation_exit_4() {
    let dir = fixture();
    let db = dir.path().join("locked-garbage.db");
    std::fs::write(&db, vec![0u8; 8192]).unwrap();

    let holder = std::fs::File::open(&db).unwrap();
    holder.try_lock().expect("test process acquires flock");

    let out = run_cli_env(
        dir.path(),
        &[("RTSQL_BUSY_TIMEOUT", "0")],
        &[db.to_str().unwrap(), "SELECT 1"],
    );
    assert_eq!(
        out.code,
        Some(4),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        // T7 定稿：JSON 模式（默认非 TTY）stderr 为单行 JSON 错误对象，
        // 消息文本保留在 error 值内——断言意图（锁错误面出现于 stderr）不变。
        out.stderr.contains("database is locked"),
        "stderr must carry 'database is locked', got: {:?}",
        out.stderr
    );
}

/// T02（file-lock R1-S2 / cli R1 锁冲突场景）：测试进程持有目标库的
/// advisory 独占锁 → rtsql 打开被拒 → 退出 4 + stderr `database is locked`
/// 前缀 + stdout 为空（SQL 未执行）；释放锁后同一命令退出 0。
/// （SQL 取 `SELECT id FROM users`：契约草拟的 `SELECT 1` 无 FROM 子句
/// 在 plan 阶段即报错，无法作为"释放后可正常执行"的见证。）
#[test]
fn test_lock_conflict_exit_4() {
    let dir = fixture();
    seed_users(dir.path());
    let db_file = dir.path().join("db/app.db");

    let holder = std::fs::File::open(&db_file).unwrap();
    holder.try_lock().expect("test process acquires flock");

    let out = run_cli_env(
        dir.path(),
        &[("RTSQL_BUSY_TIMEOUT", "0")],
        &["app", "SELECT id FROM users"],
    );
    assert_eq!(
        out.code,
        Some(4),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        // T7 定稿：JSON 模式（默认非 TTY）stderr 为单行 JSON 错误对象，
        // 消息文本保留在 error 值内——断言意图（锁错误面出现于 stderr）不变。
        out.stderr.contains("database is locked"),
        "stderr must carry 'database is locked', got: {:?}",
        out.stderr
    );
    assert!(out.stdout.is_empty(), "no SQL output on lock conflict");

    drop(holder);
    let out = run_cli(dir.path(), &["app", "SELECT id FROM users"]);
    assert_eq!(out.code, Some(0), "after release: {}", out.stderr);
}

// ---- T3：优雅停机（信号接线 close，D4/D5） ----

/// D5 标定结果（2026-09-08 本机 WSL2 实测，D10 恢复重建落地后重标，见 Act Response）：
/// N 行单会话 WAL 的恢复（open）耗时 T——40k→8.86s、160k→40.7s（驱逐规模下
/// 重放后重建 B-Tree 在 100 页池上的随机访存主导，小库无驱逐档 T 为毫秒级，
/// 200ms ∈ [T/4, T/2] 的窗口恰在耗时悬崖内、不可稳健命中）。T ≥ 500ms 以
/// 17 倍余量满足；D=200ms 低于 T/4 → 信号确定落在打开阶段（两条 e2e 用例
/// 注释均容忍该落点，执行+close 阶段见证由 D5-⑤ 库级结构测试确定性承担）。
/// 40k 档兼顾夹具驱逐阈值（>100 页，catalog 随驱逐落盘）与套件耗时。
const WAL_ROWS: i64 = 40_000;
const SIGNAL_DELAY_MS: u64 = 200;

/// D5 构造：单会话分块事务批量插入 N 行（50 行/事务，缓冲记录数恒低于
/// capacity=100 阈值，避开 WALBuffer appender-threshold 与 flush loop 的
/// 并发 do_flush 偏移竞争——见 Act Response Remaining Issues）→
/// drop 不 close（无 checkpoint，`.wal` 保留全部 redo，重开需完整恢复）。
async fn build_big_wal(dir: &Path, n: i64) {
    const CHUNK: i64 = 50;
    let path = dir.join("db/app.db");
    let db = Database::open(&path).await.unwrap();
    db.create_table("t", vec![("id".to_string(), ColumnType::Int)], "id")
        .await
        .unwrap();
    let mut done = 0;
    while done < n {
        let tx = db.begin().await.unwrap();
        for i in done..(done + CHUNK).min(n) {
            let resp = to_response(
                db.execute_in_tx(&format!("INSERT INTO t VALUES ({})", i), &tx)
                    .await,
            );
            if let Response::Error { message, .. } = resp {
                panic!("insert {} failed: {}", i, message);
            }
        }
        db.commit(tx).await.unwrap();
        done += CHUNK;
    }
    drop(db);
}

/// 信号落地后重开，行数必须完整。
fn assert_row_count_intact(dir: &Path, n: i64) {
    let out = run_cli(dir, &["app", "SELECT COUNT(*) FROM t"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["rows"],
        serde_json::json!([[n]]),
        "committed rows must survive the signal shutdown"
    );
}

/// ① 执行阶段 SIGINT：D ∈ [T/4, T/2] 处发信号 → 130，重开数据完整
/// （信号落在打开或执行阶段均可：两条路径的退出码与数据完整性一致）。
#[tokio::test]
async fn test_sigint_during_run_graceful_130() {
    let dir = fixture();
    build_big_wal(dir.path(), WAL_ROWS).await;

    let child = spawn_cli(dir.path(), &["app", "SELECT COUNT(*) FROM t"]);
    std::thread::sleep(Duration::from_millis(SIGNAL_DELAY_MS));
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

    assert_row_count_intact(dir.path(), WAL_ROWS);
}

/// ② 打开阶段 SIGINT：以「子进程已持有主文件锁」为确定性锚点（信号
/// 处理器已安装、仍在恢复中）立即发信号 → 130，无挂起。
#[tokio::test]
async fn test_sigint_during_open_130() {
    let dir = fixture();
    build_big_wal(dir.path(), WAL_ROWS).await;
    let db_file = dir.path().join("db/app.db");

    let child = spawn_cli(dir.path(), &["app", "SELECT COUNT(*) FROM t"]);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let held_by_child = matches!(
            std::fs::File::open(&db_file).unwrap().try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        );
        if held_by_child {
            break;
        }
        if Instant::now() > deadline {
            panic!("child never acquired the db file lock within 10s");
        }
        std::thread::sleep(Duration::from_millis(5));
    }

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

    // D5-② 观测物：打开阶段信号走无 close 分支——WAL 保持未截断的大文件。
    let wal_len = std::fs::metadata(dir.path().join("db/app.wal"))
        .expect("wal file must exist")
        .len();
    assert!(
        wal_len > 2048,
        "open-phase signal must not run close(): WAL still large, got {wal_len} bytes"
    );
}

/// ③ SIGTERM 同语义：143。
#[tokio::test]
async fn test_sigterm_during_run_143() {
    let dir = fixture();
    build_big_wal(dir.path(), WAL_ROWS).await;

    let child = spawn_cli(dir.path(), &["app", "SELECT COUNT(*) FROM t"]);
    std::thread::sleep(Duration::from_millis(SIGNAL_DELAY_MS));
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

/// ④ kill -9 守护（file-lock R2 强杀后无死锁 + MS10-T02 稳定基线
/// "kill 后 WAL 恢复 e2e"）：SIGKILL 无优雅路径，重开必须成功且数据完整。
#[tokio::test]
async fn test_sigkill_leaves_recoverable_db() {
    let dir = fixture();
    build_big_wal(dir.path(), WAL_ROWS).await;

    let child = spawn_cli(dir.path(), &["app", "SELECT COUNT(*) FROM t"]);
    std::thread::sleep(Duration::from_millis(SIGNAL_DELAY_MS));
    let rc = unsafe { libc::kill(child.id() as i32, libc::SIGKILL) };
    assert_eq!(rc, 0, "kill(SIGKILL) failed");

    let out = wait_cli(child);
    assert_eq!(
        out.code, None,
        "SIGKILL death must be signal-death (no exit code)"
    );

    assert_row_count_intact(dir.path(), WAL_ROWS);
}

/// D5 标定助手（默认忽略，不进常规套件）：
/// `RTSQL_CALIBRATION_ROWS=20000 cargo test --test cli_test \
///   calibration_recovery_time -- --ignored --nocapture`
/// 输出 build 耗时与恢复耗时 T；T < 500ms 时倍增 N。
#[tokio::test]
#[ignore]
async fn calibration_recovery_time() {
    let n: i64 = std::env::var("RTSQL_CALIBRATION_ROWS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20_000);
    let dir = fixture();

    let build = Instant::now();
    build_big_wal(dir.path(), n).await;
    println!("build N={} wal: {:?}", n, build.elapsed());

    let t0 = Instant::now();
    let db = Database::open(&dir.path().join("db/app.db")).await.unwrap();
    println!("recovery T for N={}: {:?}", n, t0.elapsed());
    drop(db);
}

/// WAL 解析诊断（默认忽略）：构建后用 Reader 逐条解析 `.wal`，
/// 打印解析成功的记录数、出错位置与文件长度，用于定位截断/交叠。
#[tokio::test]
#[ignore]
async fn diagnostic_wal_parse() {
    let n: i64 = std::env::var("RTSQL_CALIBRATION_ROWS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20_000);
    let dir = fixture();
    build_big_wal(dir.path(), n).await;

    let wal_path = dir.path().join("db/app.wal");
    let wal_len = std::fs::metadata(&wal_path).unwrap().len();
    let mut reader = rtsql::wal::WalReader::open(&wal_path).unwrap();
    let mut count: u64 = 0;
    loop {
        match reader.read_next_with_lsn() {
            Ok(Some((_lsn, _rec))) => count += 1,
            Ok(None) => {
                println!("clean EOF after {count} records, wal_len={wal_len}");
                break;
            }
            Err(e) => {
                let pos = reader.current_position().unwrap();
                println!("parse error after {count} records at pos {pos}/{wal_len}: {e}");
                let bytes = std::fs::read(&wal_path).unwrap();
                let start = pos.saturating_sub(60) as usize;
                let end = (pos + 80) as usize;
                for (i, b) in bytes[start..end.min(bytes.len())].iter().enumerate() {
                    print!("{:02x} ", b);
                    if (start + i + 1).is_multiple_of(16) {
                        println!();
                    }
                }
                println!();
                break;
            }
        }
    }
}

// ---- T05 Iteration 000：入口子命令分发（MS10-T05） ----

/// ms58 T2：`rtsql <db>` 不带 SQL 进入会话。库不存在时按打开失败处理：
/// exit 1，stderr 指引 `rtsql new`，不落库文件。stdin 为空设备，会话读
/// 到 EOF 即退出（打开失败发生在读输入之前）。
#[test]
fn db_without_sql_enters_session() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["app"]);
    assert_eq!(
        out.code,
        Some(1),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr
            .contains("database 'app' does not exist; create it first with: rtsql new app"),
        "stderr: {:?}",
        out.stderr
    );
    assert!(
        !dir.path().join("db/app.db").exists(),
        "missing database must not be created"
    );
}

/// 子命令分发：`rtsql list` 分发到 list 子命令执行（T4 实现后收紧为
/// exit 0 + 行集输出），不再落入主命令"缺 SQL"的旧 clap 解析路径。
#[test]
fn test_subcommand_dispatch_list_runs() {
    let dir = fixture();
    std::fs::write(dir.path().join("db/a.db"), vec![0u8; 16]).unwrap();
    let out = run_cli(dir.path(), &["list"]);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        !out.stderr.contains("required arguments were not provided"),
        "must not take the main-command missing-SQL parse path: {:?}",
        out.stderr
    );
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["rows"],
        serde_json::json!([["a.db", 16]]),
        "list must have executed (not the placeholder): {:?}",
        out.stdout
    );
}

/// R-list-S1：枚举集中区 `*.db` 常规文件（名称排序、字节数），非 `.db` 不出现。
#[test]
fn test_list_enumerates_db_files() {
    let dir = fixture();
    std::fs::write(dir.path().join("db/a.db"), vec![0u8; 100]).unwrap();
    std::fs::write(dir.path().join("db/b.db"), vec![0u8; 200]).unwrap();
    std::fs::write(dir.path().join("db/notes.txt"), b"notes").unwrap();

    let out = run_cli(dir.path(), &["list"]);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["columns"], serde_json::json!(["name", "size_bytes"]));
    assert_eq!(
        parsed["rows"],
        serde_json::json!([["a.db", 100], ["b.db", 200]]),
        "sorted by name; non-.db files excluded: {:?}",
        out.stdout
    );
}

/// R-list-S2：`db/` 目录不存在或不含任何 `*.db` → 空行集，exit 0。
#[test]
fn test_list_empty_or_missing_dir() {
    let dir = TempDir::new().unwrap(); // 无 db/ 目录
    let out = run_cli(dir.path(), &["list"]);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["rows"], serde_json::json!([]));

    // 空目录变体
    let dir = fixture();
    let out = run_cli(dir.path(), &["list"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["rows"], serde_json::json!([]));
}

/// R-schema-S1：表结构 DDL 输出（列、类型、PRIMARY KEY、NOT NULL）。
#[test]
fn test_schema_outputs_ddl() {
    let dir = fixture();
    // T10 机械校准：主命令不再隐式建库，先经 new 通道创建（断言语义不变）。
    run_cli(dir.path(), &["new", "app"]);
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "CREATE TABLE items (id INT PRIMARY KEY, label STRING NOT NULL)",
        ],
    );
    assert_eq!(out.code, Some(0), "create table failed: {}", out.stderr);

    let out = run_cli(dir.path(), &["schema", "app"]);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stdout.contains("CREATE TABLE \"items\""),
        "table ident must be quoted: {:?}",
        out.stdout
    );
    assert!(
        out.stdout.contains("\"id\" INTEGER PRIMARY KEY"),
        "PK column must be rendered: {:?}",
        out.stdout
    );
    assert!(
        out.stdout.contains("\"label\" TEXT NOT NULL"),
        "NOT NULL constraint must be rendered: {:?}",
        out.stdout
    );
}

/// R-schema-S1 补充：UNIQUE 约束经 SQL 建库 → schema 输出往返（catalog 真实值）。
#[test]
fn test_schema_unique_roundtrip() {
    let dir = fixture();
    // MS23 Iter001 校准：原夹具 `name STRING UNIQUE` 依赖旧的静默接受行为；
    // 新契约（R4-S1）对非 INT 列 UNIQUE 点名拒绝，此处改用 INT UNIQUE 列，
    // schema 渲染保真断言等价。
    // T10 机械校准：主命令不再隐式建库，先经 new 通道创建（断言语义不变）。
    run_cli(dir.path(), &["new", "app"]);
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "CREATE TABLE tags (id INT PRIMARY KEY, code INT UNIQUE)",
        ],
    );
    assert_eq!(out.code, Some(0), "create table failed: {}", out.stderr);

    let out = run_cli(dir.path(), &["schema", "app"]);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stdout.contains("\"code\" INTEGER UNIQUE"),
        "UNIQUE constraint must be rendered: {:?}",
        out.stdout
    );
}

/// R-schema-S3：库文件不存在 → exit 1 + stderr 含 `does not exist`，不创建文件。
#[test]
fn test_schema_missing_db_errors() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["schema", "missing"]);
    assert_eq!(
        out.code,
        Some(1),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("does not exist"),
        "stderr must say the db does not exist: {:?}",
        out.stderr
    );
    assert!(
        !dir.path().join("db/missing.db").exists(),
        "schema must not create any file"
    );
}

/// R-schema-S2：空库（无用户表）→ 无输出，exit 0。
#[test]
fn test_schema_empty_db_no_output() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(out.code, Some(0), "new failed: {}", out.stderr);

    let out = run_cli(dir.path(), &["schema", "app"]);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stdout.is_empty(),
        "empty db must produce no output: {:?}",
        out.stdout
    );
}

/// R-new-S1：裸名新建 + 缺失 `db/` 目录自动创建；静默 exit 0；
/// 建库结果紧接主命令立即可用。
#[test]
fn test_new_creates_db_and_dirs() {
    let dir = TempDir::new().unwrap(); // 不预建 db/ 子目录
    assert!(!dir.path().join("db").exists());

    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(out.stdout.is_empty(), "new must be silent on success");
    assert!(
        dir.path().join("db/app.db").exists(),
        "db/ directory and app.db must be created"
    );

    let out = run_cli(dir.path(), &["app", "CREATE TABLE t (id INT)"]);
    assert_eq!(
        out.code,
        Some(0),
        "newly created db must be immediately usable: {}",
        out.stderr
    );
}

/// R-new-S2：含 `/` 路径新建 + 缺失父目录创建。
#[test]
fn test_new_path_creates_parents() {
    let dir = TempDir::new().unwrap();
    let out = run_cli(dir.path(), &["new", "x/y/data.db"]);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        dir.path().join("x/y/data.db").exists(),
        "parent directories and target file must be created"
    );
}

/// R-new-S3：目标已存在（含 0 字节）→ exit 1 + stderr 含 `already exists`，
/// 文件内容不变。
#[test]
fn test_new_existing_file_rejected() {
    let dir = fixture();
    let target = dir.path().join("db/app.db");
    std::fs::write(&target, b"payload").unwrap();

    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(
        out.code,
        Some(1),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("already exists"),
        "stderr must say the target already exists: {:?}",
        out.stderr
    );
    assert_eq!(
        std::fs::read(&target).unwrap(),
        b"payload",
        "existing file must not be modified"
    );

    // 0 字节文件变体：同样拒绝且保持 0 字节
    std::fs::write(&target, b"").unwrap();
    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(out.code, Some(1), "0-byte file must also be rejected");
    assert!(
        out.stderr.contains("already exists"),
        "stderr must say the target already exists: {:?}",
        out.stderr
    );
    assert_eq!(
        std::fs::metadata(&target).unwrap().len(),
        0,
        "0-byte file must stay untouched"
    );
}

// ---- T05 Iteration 001：数据面子命令（dump/restore/import） ----

/// R-dump-restore-S2：空库 dump 无输出，exit 0。
#[test]
fn test_dump_empty_db_no_output() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(out.code, Some(0), "new failed: {}", out.stderr);

    let out = run_cli(dir.path(), &["dump", "app"]);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stdout.is_empty(),
        "empty db dump must produce no output: {:?}",
        out.stdout
    );
}

/// R-dump-restore-S1：dump-restore 往返等价。dump 产物为 SQL 文本
/// （DDL + 逐行 INSERT，字符串单引号加倍、NULL/TRUE/FALSE 字面量）。
/// （T6 交付 dump 产物断言；restore 执行与 SELECT 比对随 T7 扩展转绿。）
#[test]
fn test_dump_restore_roundtrip() {
    let dir = fixture();
    // T10 机械校准：主命令不再隐式建库，先经 new 通道创建（断言语义不变）。
    run_cli(dir.path(), &["new", "app"]);
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "CREATE TABLE items (id INT PRIMARY KEY, label STRING, price FLOAT, in_stock BOOL)",
        ],
    );
    assert_eq!(out.code, Some(0), "create table failed: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &[
            "app",
            // 种子取引擎 INSERT 通道可达值：planner extract_insert_values 只接受
            // Expr::Value/裸 NULL（负数字面量为 UnaryOp → UnsupportedValue，既有限制）
            "INSERT INTO items VALUES (1, 'it''s ok', 3.5, TRUE); INSERT INTO items VALUES (2, NULL, 0.25, FALSE)",
        ],
    );
    assert_eq!(out.code, Some(0), "seed failed: {}", out.stderr);

    let dump_out = run_cli(dir.path(), &["dump", "app"]);
    assert_eq!(
        dump_out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        dump_out.stdout,
        dump_out.stderr
    );
    assert!(
        dump_out.stdout.contains("CREATE TABLE \"items\""),
        "dump must contain DDL: {:?}",
        dump_out.stdout
    );
    assert!(
        dump_out.stdout.contains("INSERT INTO \"items\" VALUES"),
        "dump must contain INSERT statements: {:?}",
        dump_out.stdout
    );
    assert!(
        dump_out.stdout.contains("'it''s ok'"),
        "string literals must escape single quotes: {:?}",
        dump_out.stdout
    );
    assert!(
        dump_out.stdout.contains("NULL"),
        "NULL must render as SQL literal: {:?}",
        dump_out.stdout
    );
    assert!(
        dump_out.stdout.contains("TRUE") && dump_out.stdout.contains("FALSE"),
        "booleans must render as SQL literals: {:?}",
        dump_out.stdout
    );

    // restore 侧（T7）：dump 文本 → new b → restore b → SELECT 比对
    let dump_file = dir.path().join("dump.sql");
    std::fs::write(&dump_file, &dump_out.stdout).unwrap();

    let out = run_cli(dir.path(), &["new", "b"]);
    assert_eq!(out.code, Some(0), "new b failed: {}", out.stderr);
    let out = run_cli(dir.path(), &["restore", "b", dump_file.to_str().unwrap()]);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(out.stdout.is_empty(), "restore must be silent on success");

    // 库 b 数据比对。表名经 dump 的带引号 DDL 重建后为 Display 形式（引擎以
    // ObjectName to_string 为表名，见 lifecycle.rs select_all_rows 注记），
    // 因此比对 SELECT 用带引号形式。
    let out = run_cli(
        dir.path(),
        &[
            "b",
            "SELECT id, label, price, in_stock FROM \"items\"",
            "--format",
            "json",
        ],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["rows"],
        serde_json::json!([[1, "it's ok", 3.5, true], [2, null, 0.25, false]])
    );
}

/// R-dump-restore-S1 全形状 + R-import-S3/S4 上游数据面（001-rework T8-R3）：
/// 含无键行（键位 NULL / String 首列隐式 PK）的库 dump → new → restore →
/// SELECT 比对等价。T8-R1 前：无键行在 INSERT 通道被静默丢弃，restore 后
/// 丢失；T8-R2 前：无键行版本链使重开 RedoFailed。
#[test]
fn test_dump_restore_roundtrip_full_shape() {
    let dir = fixture();
    // T10 机械校准：主命令不再隐式建库，先经 new 通道创建（断言语义不变）。
    run_cli(dir.path(), &["new", "app"]);
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "CREATE TABLE mixed (a INT, b FLOAT, c BOOL, d STRING); CREATE TABLE notes (s STRING, v INT)",
        ],
    );
    assert_eq!(out.code, Some(0), "create tables failed: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &[
            "app",
            // mixed：(NULL,…) 键位 NULL 行 + 键位 Int 行（含 NULL 非键字段、
            // String 空串）；notes：String 首列隐式 PK，全部行无键
            "INSERT INTO mixed VALUES (NULL, 2.5, TRUE, 'keep'); INSERT INTO mixed VALUES (7, NULL, FALSE, ''); INSERT INTO notes VALUES ('x', 1); INSERT INTO notes VALUES ('y', 2)",
        ],
    );
    assert_eq!(out.code, Some(0), "seed failed: {}", out.stderr);

    let dump_out = run_cli(dir.path(), &["dump", "app"]);
    assert_eq!(
        dump_out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        dump_out.stdout,
        dump_out.stderr
    );
    assert!(
        dump_out
            .stdout
            .contains("INSERT INTO \"mixed\" VALUES (NULL, 2.5, TRUE, 'keep')"),
        "keyless row must survive in dump: {:?}",
        dump_out.stdout
    );

    let dump_file = dir.path().join("dump_full.sql");
    std::fs::write(&dump_file, &dump_out.stdout).unwrap();

    let out = run_cli(dir.path(), &["new", "b"]);
    assert_eq!(out.code, Some(0), "new b failed: {}", out.stderr);
    let out = run_cli(dir.path(), &["restore", "b", dump_file.to_str().unwrap()]);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(out.stdout.is_empty(), "restore must be silent on success");

    // 比对 1：mixed 两行全在（无键行 + 键位 Int 行），空字段语义保持
    let out = run_cli(
        dir.path(),
        &["b", "SELECT a, b, c, d FROM \"mixed\"", "--format", "json"],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["rows"],
        serde_json::json!([[null, 2.5, true, "keep"], [7, null, false, ""]]),
        "keyless row and keyed row must round-trip"
    );

    // 比对 2：String 首列表全部行（无键）往返等价
    let out = run_cli(
        dir.path(),
        &["b", "SELECT s, v FROM \"notes\"", "--format", "json"],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["rows"],
        serde_json::json!([["x", 1], ["y", 2]]),
        "String-first-column rows must round-trip"
    );
}

/// R-dump-restore-S4：目标库已含用户表 → exit 1 拒绝，库内容不变。
#[test]
fn test_restore_rejects_nonempty_target() {
    let dir = fixture();
    seed_users(dir.path());

    let dump_file = dir.path().join("dump.sql");
    std::fs::write(&dump_file, "CREATE TABLE t (id INT);\n").unwrap();

    let out = run_cli(dir.path(), &["restore", "app", dump_file.to_str().unwrap()]);
    assert_eq!(
        out.code,
        Some(1),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(!out.stderr.is_empty(), "rejection must go to stderr");

    // 库内容不变：users 仍只有种子一行
    let out = run_cli(dir.path(), &["app", "SELECT COUNT(*) FROM users"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["rows"], serde_json::json!([[1]]));
}

/// R-dump-restore-S5：执行期语句失败 fail-fast → exit 3 + stderr 含失败语句
/// 序号与前序已生效注记；失败前语句重开可见，其后语句未执行。
#[test]
fn test_restore_fail_fast() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "b"]);
    assert_eq!(out.code, Some(0), "new b failed: {}", out.stderr);

    let sql_file = dir.path().join("dup.sql");
    std::fs::write(
        &sql_file,
        "CREATE TABLE t (id INT PRIMARY KEY);\nINSERT INTO t VALUES (1);\nINSERT INTO t VALUES (1);\nINSERT INTO t VALUES (3);\n",
    )
    .unwrap();

    let out = run_cli(dir.path(), &["restore", "b", sql_file.to_str().unwrap()]);
    assert_eq!(
        out.code,
        Some(3),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("statement 3 of 4"),
        "error must locate the failing statement: {:?}",
        out.stderr
    );
    assert!(
        out.stderr.contains("previous statement(s) were committed"),
        "error must note prior statements took effect: {:?}",
        out.stderr
    );

    // 第 1、2 条已生效（表 + 1 行），第 4 条未执行。
    // SQL 文件用裸名 CREATE，故表名无引号（与 dump 带引号 DDL 重建的场景相反）
    let out = run_cli(dir.path(), &["b", "SELECT COUNT(*) FROM t"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["rows"],
        serde_json::json!([[1]]),
        "only the first two statements may take effect"
    );
}

/// 多表 dump 的靠后语句在计划期被拒绝时，restore 以退出码 3 停下，
/// 点名语句序号，并写明此前语句已经生效。已执行的表留在库里。
#[test]
fn multi_table_restore_reports_the_partial_apply() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "b"]);
    assert_eq!(out.code, Some(0), "new b failed: {}", out.stderr);

    let sql_file = dir.path().join("partial.sql");
    // MS66 Iter002：TEXT UNIQUE 不再是计划期拒绝面——夹具改用仍被点名拒绝
    // 的 FOREIGN KEY 形态承载同一语义（靠后语句拒绝、部分生效）。
    std::fs::write(
        &sql_file,
        "CREATE TABLE \"kept\" (\"id\" INTEGER PRIMARY KEY);\n\
         INSERT INTO \"kept\" VALUES (1);\n\
         CREATE TABLE \"later\" (\"id\" INTEGER REFERENCES x(i));\n\
         INSERT INTO \"later\" VALUES (1);\n",
    )
    .unwrap();

    let out = run_cli(dir.path(), &["restore", "b", sql_file.to_str().unwrap()]);
    assert_eq!(
        out.code,
        Some(3),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("statement 3 of 4 failed"),
        "error must locate the failing statement: {:?}",
        out.stderr
    );
    assert!(
        out.stderr.contains("references non-existent table 'x'"),
        "error must name the rejected constraint: {:?}",
        out.stderr
    );
    assert!(
        out.stderr.contains("previous statement(s) were committed"),
        "error must note prior statements took effect: {:?}",
        out.stderr
    );

    let out = run_cli(dir.path(), &["b", "SELECT id FROM \"kept\""]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["rows"],
        serde_json::json!([[1]]),
        "kept row must remain: {:?}",
        out.stdout
    );

    let out = run_cli(dir.path(), &["b", "SELECT id FROM \"later\""]);
    assert_ne!(
        out.code,
        Some(0),
        "later must not exist: stdout {:?} stderr {}",
        out.stdout,
        out.stderr
    );
}

/// R-dump-restore-S3：`dump a | restore b -` stdin 管道往返，数据等价。
#[test]
fn test_restore_stdin_pipe() {
    let dir = fixture();
    seed_users(dir.path());

    let dump_out = run_cli(dir.path(), &["dump", "app"]);
    assert_eq!(dump_out.code, Some(0), "dump failed: {}", dump_out.stderr);

    let out = run_cli(dir.path(), &["new", "b"]);
    assert_eq!(out.code, Some(0), "new b failed: {}", out.stderr);

    let out = run_cli_stdin(dir.path(), &["restore", "b", "-"], &dump_out.stdout);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );

    let out = run_cli(
        dir.path(),
        &["b", "SELECT id, name FROM \"users\"", "--format", "json"],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["rows"],
        serde_json::json!([[1, "Alice"]]),
        "restored db must equal source"
    );
}

// ---- change 2026-10-03-practical-core-gaps T3（R5）：dump PK 渲染适配 ----

/// R5/S20：dump 的 PRIMARY KEY 渲染仅在 PK 列声明类型为 INTEGER 时输出。
/// 存量非 INT 显式 PK 表（修复前遗留 catalog 形态，lib 直建夹具）的 DDL
/// 不含 PRIMARY KEY，dump→new→restore 往返可达；INTEGER PK 渲染逐字节
/// 不变。
#[tokio::test]
async fn test_dump_pk_rendering_matches_enforced_semantics() {
    let dir = fixture();
    // lib 直建绕过 planner 拒绝面——模拟 T2 修复前已存在的 catalog 形态。
    let legacy = dir.path().join("legacy.db");
    {
        let db = Database::open(&legacy).await.unwrap();
        db.table_manager
            .create_table_with_constraints(
                "s",
                vec![
                    (
                        "name".to_string(),
                        ColumnType::String(20),
                        false,
                        false,
                        None,
                    ),
                    ("v".to_string(), ColumnType::Int, false, false, None),
                ],
                "name",
                false,
                false,
                Vec::new(),
                Vec::new(),
                Vec::new(),)
            .await
            .unwrap();
        db.table_manager
            .create_table_with_constraints(
                "ok",
                vec![
                    ("id".to_string(), ColumnType::Int, false, false, None),
                    ("v".to_string(), ColumnType::Int, false, false, None),
                ],
                "id",
                false,
                false,
                Vec::new(),
                Vec::new(),
                Vec::new(),)
            .await
            .unwrap();
        db.close().await.unwrap();
    }
    // 存量行（TEXT PK 列重复值 = keyless 语义，修复前即合法）。
    let out = run_cli(
        dir.path(),
        &[
            legacy.to_str().unwrap(),
            "INSERT INTO s VALUES ('a', 1), ('a', 2)",
        ],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &[legacy.to_str().unwrap(), "INSERT INTO ok VALUES (1, 10)"],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);

    let dump = run_cli(dir.path(), &["dump", legacy.to_str().unwrap()]);
    assert_eq!(dump.code, Some(0), "stderr: {}", dump.stderr);

    // INTEGER PK 渲染规则保持（PK 随列输出）——ISS12 起类型名为标准长名。
    assert!(
        dump.stdout
            .contains("CREATE TABLE \"ok\" (\"id\" INTEGER PRIMARY KEY, \"v\" INTEGER);"),
        "INTEGER PK DDL must keep the PK rendering rule: {:?}",
        dump.stdout
    );
    // 非 INT PK 渲染不含 PRIMARY KEY——声明从未被强制，输出与语义一致
    // （隐式 PK 非 INT 首列表在 catalog 中同型，同断言覆盖）。
    assert!(
        dump.stdout
            .contains("CREATE TABLE \"s\" (\"name\" TEXT, \"v\" INTEGER);"),
        "non-INTEGER PK DDL must not carry PRIMARY KEY: {:?}",
        dump.stdout
    );

    // 往返：dump → new → restore → 行集一致。
    let dump_file = dir.path().join("dump.sql");
    std::fs::write(&dump_file, &dump.stdout).unwrap();
    let r = dir.path().join("r.db");
    let out = run_cli(dir.path(), &["new", r.to_str().unwrap()]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &["restore", r.to_str().unwrap(), dump_file.to_str().unwrap()],
    );
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {}",
        out.stdout,
        out.stderr
    );

    let out = run_cli(
        dir.path(),
        &[
            r.to_str().unwrap(),
            "SELECT COUNT(*) FROM s",
            "--format",
            "json",
        ],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["rows"],
        serde_json::json!([[2]]),
        "s rows: {:?}",
        out.stdout
    );
    let out = run_cli(
        dir.path(),
        &[
            r.to_str().unwrap(),
            "SELECT COUNT(*) FROM ok",
            "--format",
            "json",
        ],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["rows"],
        serde_json::json!([[1]]),
        "ok rows: {:?}",
        out.stdout
    );
}

/// 存量非整数 UNIQUE：MS66 Iter002 起约束声明、持久并在写路径强制——
/// dump / schema 渲染 UNIQUE（D10 翻转），dump → restore 往返后约束生效，
/// 新库再插入相同 email 退出码非零。
#[tokio::test]
async fn non_integer_unique_stock_dump_roundtrips_with_the_constraint() {
    let dir = fixture();
    let stock = dir.path().join("stock.db");
    {
        let db = Database::open(&stock).await.unwrap();
        db.table_manager
            .create_table_with_constraints(
                "s",
                vec![
                    ("id".to_string(), ColumnType::Int, false, false, None),
                    (
                        "email".to_string(),
                        ColumnType::String(20),
                        false,
                        true,
                        None,
                    ),
                ],
                "id",
                false,
                false,
                Vec::new(),
                Vec::new(),
                Vec::new(),)
            .await
            .unwrap();
        db.close().await.unwrap();
    }

    // MS66 Iter002：种子数据改用不同 email——重复种子行现在会被写路径
    // 唯一门拒绝（T8 生效面），约束由随后 restore 往返断言。
    let out = run_cli(
        dir.path(),
        &[
            stock.to_str().unwrap(),
            "INSERT INTO s VALUES (1, 'a@b.c'), (2, 'z@b.c')",
        ],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);

    let dump = run_cli(dir.path(), &["dump", stock.to_str().unwrap()]);
    assert_eq!(dump.code, Some(0), "stderr: {}", dump.stderr);
    assert!(
        dump.stdout
            .contains("CREATE TABLE \"s\" (\"id\" INTEGER PRIMARY KEY, \"email\" TEXT UNIQUE);"),
        "dump must render UNIQUE on the non-integer column: {:?}",
        dump.stdout
    );

    let schema = run_cli(dir.path(), &["schema", stock.to_str().unwrap()]);
    assert_eq!(schema.code, Some(0), "stderr: {}", schema.stderr);
    assert!(
        schema
            .stdout
            .contains("CREATE TABLE \"s\" (\"id\" INTEGER PRIMARY KEY, \"email\" TEXT UNIQUE);"),
        "schema must render UNIQUE on the non-integer column: {:?}",
        schema.stdout
    );

    let dump_file = dir.path().join("dump.sql");
    std::fs::write(&dump_file, &dump.stdout).unwrap();
    let restored = dir.path().join("restored.db");
    let out = run_cli(dir.path(), &["new", restored.to_str().unwrap()]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &[
            "restore",
            restored.to_str().unwrap(),
            dump_file.to_str().unwrap(),
        ],
    );
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {}",
        out.stdout,
        out.stderr
    );

    let out = run_cli(
        dir.path(),
        &[
            restored.to_str().unwrap(),
            "SELECT id, email FROM \"s\" ORDER BY id",
            "--format",
            "json",
        ],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["rows"],
        serde_json::json!([[1, "a@b.c"], [2, "z@b.c"]]),
        "both emails must survive restore: {:?}",
        out.stdout
    );

    let out = run_cli(
        dir.path(),
        &[
            restored.to_str().unwrap(),
            "INSERT INTO \"s\" VALUES (3, 'a@b.c')",
        ],
    );
    assert_ne!(
        out.code,
        Some(0),
        "a further duplicate email must be rejected: stdout {:?} stderr {}",
        out.stdout,
        out.stderr
    );
}

// ---- T05 Iteration 001：import --csv（R-import） ----

/// R-import-S1/S2：基本导入 + 乱序表头按列名映射；成功输出 affected_rows；
/// 缺 `--csv` flag → Usage exit 2（先于一切 IO）。
#[test]
fn test_import_basic_and_header_order() {
    let dir = fixture();
    seed_users(dir.path());

    // 缺 --csv：Usage exit 2
    let out = run_cli(dir.path(), &["import", "app", "users", "data.csv"]);
    assert_eq!(
        out.code,
        Some(2),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );

    // 乱序表头：name,id 与表定义 (id, name) 相反，按列名映射
    std::fs::write(dir.path().join("data.csv"), "name,id\nBob,2\nCarol,3\n").unwrap();
    let out = run_cli(dir.path(), &["import", "app", "users", "data.csv", "--csv"]);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["affected_rows"],
        serde_json::json!(2),
        "import must report affected rows: {:?}",
        out.stdout
    );

    // 按列名正确映射入库
    let out = run_cli(dir.path(), &["app", "SELECT id, name FROM users"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["rows"],
        serde_json::json!([[1, "Alice"], [2, "Bob"], [3, "Carol"]]),
        "values must map by column name, not position: {:?}",
        out.stdout
    );
}

/// R-import-S3：类型转换与空字段语义（Int 空→NULL、Float/Bool 按类型、
/// String 空→空串），SELECT 比对验证。
#[test]
fn test_import_types_and_empty_fields() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(out.code, Some(0), "new failed: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &["app", "CREATE TABLE t (a INT, b FLOAT, c BOOL, d STRING)"],
    );
    assert_eq!(out.code, Some(0), "create failed: {}", out.stderr);

    std::fs::write(
        dir.path().join("data.csv"),
        "a,b,c,d\n,2.5,TRUE,keep\n7,,false,\n",
    )
    .unwrap();
    let out = run_cli(dir.path(), &["import", "app", "t", "data.csv", "--csv"]);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );

    let out = run_cli(dir.path(), &["app", "SELECT a, b, c, d FROM t"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["rows"],
        serde_json::json!([[null, 2.5, true, "keep"], [7, null, false, ""]]),
        "empty fields must map to NULL (non-String) / empty string (String): {:?}",
        out.stdout
    );
}

/// R-import-S5：转换失败 fail-fast → exit 1 + stderr 含数据行定位与原值；
/// 失败前已提交的行保留（重开可见）。
#[test]
fn test_import_conversion_fail_fast() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(out.code, Some(0), "new failed: {}", out.stderr);
    let out = run_cli(dir.path(), &["app", "CREATE TABLE t (a INT)"]);
    assert_eq!(out.code, Some(0), "create failed: {}", out.stderr);

    std::fs::write(dir.path().join("data.csv"), "a\n1\nabc\n").unwrap();
    let out = run_cli(dir.path(), &["import", "app", "t", "data.csv", "--csv"]);
    assert_eq!(
        out.code,
        Some(1),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("row 2") && out.stderr.contains("abc"),
        "error must locate the failing data row and original value: {:?}",
        out.stderr
    );

    // 第 1 行已入库（逐条 auto-commit）
    let out = run_cli(dir.path(), &["app", "SELECT COUNT(*) FROM t"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["rows"], serde_json::json!([[1]]));
}

/// R-import-S6：表头不匹配（缺表列 / 含表外列）→ exit 1，表内无新行。
#[test]
fn test_import_header_mismatch_rejected() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(out.code, Some(0), "new failed: {}", out.stderr);
    let out = run_cli(dir.path(), &["app", "CREATE TABLE t (a INT, b INT)"]);
    assert_eq!(out.code, Some(0), "create failed: {}", out.stderr);

    // 表头缺 b 列
    std::fs::write(dir.path().join("missing.csv"), "a\n1\n").unwrap();
    let out = run_cli(dir.path(), &["import", "app", "t", "missing.csv", "--csv"]);
    assert_eq!(
        out.code,
        Some(1),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains('b'),
        "error must name the missing column: {:?}",
        out.stderr
    );

    // 表头含表外列
    std::fs::write(dir.path().join("extra.csv"), "a,b,c\n1,2,3\n").unwrap();
    let out = run_cli(dir.path(), &["import", "app", "t", "extra.csv", "--csv"]);
    assert_eq!(
        out.code,
        Some(1),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains('c'),
        "error must name the unknown column: {:?}",
        out.stderr
    );

    // 表内无新行
    let out = run_cli(dir.path(), &["app", "SELECT COUNT(*) FROM t"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["rows"], serde_json::json!([[0]]));
}

/// R-import-S7：目标库不存在 → exit 1（文案含 `does not exist`，零文件
/// 创建）。MS29 T2 校准：库存在而目标表缺失的形态不再拒绝——由自动建表
/// 语义承接（矩阵详见 tests/import_input_surface_test.rs）。
#[test]
fn test_import_missing_table_or_db() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(out.code, Some(0), "new failed: {}", out.stderr);

    std::fs::write(dir.path().join("data.csv"), "id\n1\n").unwrap();

    // 表不存在：按表头自动建表导入（MS29 T2）
    let out = run_cli(dir.path(), &["import", "app", "t", "data.csv", "--csv"]);
    assert_eq!(
        out.code,
        Some(0),
        "auto-create import failed: stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["affected_rows"],
        serde_json::json!(1),
        "{:?}",
        out.stdout
    );

    // 库不存在
    let out = run_cli(dir.path(), &["import", "missing", "t", "data.csv", "--csv"]);
    assert_eq!(
        out.code,
        Some(1),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("does not exist"),
        "missing db error must follow the shared wording: {:?}",
        out.stderr
    );
}

/// R-import-S8：RFC4180 引号转义——字段含逗号、双引号、跨行文本完整入库。
#[test]
fn test_import_quoted_fields() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(out.code, Some(0), "new failed: {}", out.stderr);
    let out = run_cli(dir.path(), &["app", "CREATE TABLE t (id INT, note STRING)"]);
    assert_eq!(out.code, Some(0), "create failed: {}", out.stderr);

    std::fs::write(
        dir.path().join("data.csv"),
        "id,note\n1,\"has,comma\"\n2,\"has\"\"quote\"\n3,\"line1\nline2\"\n",
    )
    .unwrap();
    let out = run_cli(dir.path(), &["import", "app", "t", "data.csv", "--csv"]);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );

    let out = run_cli(dir.path(), &["app", "SELECT id, note FROM t"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["rows"],
        serde_json::json!([[1, "has,comma"], [2, "has\"quote"], [3, "line1\nline2"]]),
        "quoted fields must survive RFC4180 unescaping: {:?}",
        out.stdout
    );
}

// ---------------------------------------------------------------------------
// MS11-T01 Iteration 001（R4/S1-S4）：SELECT 派生列表头与渲染兼容。
// 值语义见 tests/projection_expression_test.rs；此处断言 lib Response 不
// 携带的表头（Display 文本命名）与四格式渲染。
// ---------------------------------------------------------------------------

/// R4/S1：AS 别名表头 + 逐行求值（默认非 TTY JSON）
#[test]
fn test_projection_derived_column_alias_header() {
    let dir = fixture();
    seed_users(dir.path());

    let out = run_cli(
        dir.path(),
        &[
            "app",
            "SELECT name, CASE WHEN id >= 1 THEN 'Y' ELSE 'N' END AS passed FROM users",
        ],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["columns"], serde_json::json!(["name", "passed"]));
    assert_eq!(parsed["rows"], serde_json::json!([["Alice", "Y"]]));
}

/// R4/S1（后半）：无别名派生列表头 = CASE 表达式 Display 文本
#[test]
fn test_projection_derived_column_display_header() {
    let dir = fixture();
    seed_users(dir.path());

    let out = run_cli(
        dir.path(),
        &[
            "app",
            "SELECT name, CASE WHEN id >= 1 THEN 'Y' ELSE 'N' END FROM users",
        ],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["columns"],
        serde_json::json!(["name", "CASE WHEN id >= 1 THEN 'Y' ELSE 'N' END"])
    );
}

/// R4/S2：混合列 + COALESCE 表头（Display 原文）与行值
#[test]
fn test_projection_coalesce_header() {
    let dir = fixture();
    seed_users(dir.path());

    let out = run_cli(
        dir.path(),
        &["app", "SELECT id, COALESCE(NULL, id) FROM users"],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["columns"],
        serde_json::json!(["id", "COALESCE(NULL, id)"])
    );
    assert_eq!(parsed["rows"], serde_json::json!([[1, 1]]));
}

/// MS11-T03 R2/S1：函数项默认表头按书写形态回放（`upper(name)`）与行值
#[test]
fn test_scalar_function_display_header() {
    let dir = fixture();
    seed_users(dir.path());

    let out = run_cli(dir.path(), &["app", "SELECT id, upper(name) FROM users"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["columns"], serde_json::json!(["id", "upper(name)"]));
    assert_eq!(parsed["rows"], serde_json::json!([[1, "ALICE"]]));
}

/// MS11-T03 R2/S2：函数项 AS 别名表头
#[test]
fn test_scalar_function_alias_header() {
    let dir = fixture();
    seed_users(dir.path());

    let out = run_cli(dir.path(), &["app", "SELECT upper(name) AS u FROM users"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["columns"], serde_json::json!(["u"]));
    assert_eq!(parsed["rows"], serde_json::json!([["ALICE"]]));
}

/// T1（change 2026-10-04-external-review-gaps R1）：二级索引等值扫描任意
/// 投影组合的 CLI 表头与行逐位对齐（修复前：后位列投影 panic exit 101；
/// 乱序投影表头静默错位 `["id","name"]` vs 行 `["Ada",1]`）。
#[test]
fn test_secondary_index_scan_projection_headers() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "CREATE TABLE q6 (id INT PRIMARY KEY, name STRING, dept_id INT, salary INT)",
        ],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &["app", "INSERT INTO q6 VALUES (1, 'Ada', 1, 90)"],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &["app", "CREATE INDEX idx_q6_sal ON q6 (salary)"],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);

    // 后位单列：表头 ["name"]、行 [["Ada"]]（修复前 panic exit 101）
    let out = run_cli(
        dir.path(),
        &["app", "SELECT name FROM q6 WHERE salary = 90"],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["columns"], serde_json::json!(["name"]));
    assert_eq!(parsed["rows"], serde_json::json!([["Ada"]]));

    // 乱序多列：表头 ["name","id"] 与行逐位对齐（修复前表头 ["id","name"] 错位）
    let out = run_cli(
        dir.path(),
        &["app", "SELECT name, id FROM q6 WHERE salary = 90"],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["columns"], serde_json::json!(["name", "id"]));
    assert_eq!(parsed["rows"], serde_json::json!([["Ada", 1]]));
}

/// T5（change 2026-10-13-e2e-verification-and-defect-closure R5）：IN 子查询
/// 基座全宽承载后的 CLI 表头对照——表头恒 SELECT 清单、行逐位对齐，基表
/// 全宽行不得泄漏到输出（无 ORDER BY 与 ORDER BY 非输出列两形态）。
#[test]
fn test_subquery_semi_join_projection_header() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "CREATE TABLE emp (id INT, name STRING, dept_id INT, salary INT)",
        ],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    for row in [
        "(1, 'Ada', 10, 90)",
        "(2, 'Bob', 20, 70)",
        "(3, 'Cy', 10, 80)",
    ] {
        let out = run_cli(
            dir.path(),
            &["app", &format!("INSERT INTO emp VALUES {row}")],
        );
        assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    }
    let out = run_cli(
        dir.path(),
        &["app", "CREATE TABLE dept (id INT, region STRING)"],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let out = run_cli(dir.path(), &["app", "INSERT INTO dept VALUES (10, 'East')"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);

    // 无 ORDER BY：表头 ["name"]、行宽 1（修复风险面——基座全宽后泄漏多列）
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "SELECT name FROM emp WHERE dept_id IN (SELECT id FROM dept)",
        ],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["columns"], serde_json::json!(["name"]));
    assert_eq!(parsed["rows"], serde_json::json!([["Ada"], ["Cy"]]));
    // ORDER BY 非输出列 salary：表头仍 ["name"]，行按 salary 降序 Ada,Cy
    // （dept 仅含 10：Bob 的 dept_id=20 不命中）
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "SELECT name FROM emp WHERE dept_id IN (SELECT id FROM dept) ORDER BY salary DESC",
        ],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["columns"], serde_json::json!(["name"]));
    assert_eq!(parsed["rows"], serde_json::json!([["Ada"], ["Cy"]]));

    // 多列投影 + ORDER BY 非输出列：表头与行逐位对齐
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "SELECT name, salary FROM emp WHERE dept_id IN (SELECT id FROM dept) ORDER BY salary",
        ],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["columns"], serde_json::json!(["name", "salary"]));
    assert_eq!(parsed["rows"], serde_json::json!([["Cy", 80], ["Ada", 90]]));
}

/// 怪癖修正：`SELECT 42 FROM t` 单列常量（表头 `42`），不再恒等回退全 schema
#[test]
fn test_projection_constant_single_column() {
    let dir = fixture();
    seed_users(dir.path());

    let out = run_cli(dir.path(), &["app", "SELECT 42 FROM users"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["columns"], serde_json::json!(["42"]));
    assert_eq!(parsed["rows"], serde_json::json!([[42]]));
}

/// R4/S4：csv 渲染兼容（派生列值均为既有 Value 变体）
#[test]
fn test_projection_csv_render() {
    let dir = fixture();
    seed_users(dir.path());

    let out = run_cli(
        dir.path(),
        &[
            "app",
            "SELECT name, CASE WHEN id >= 1 THEN 'Y' ELSE 'N' END AS passed FROM users",
            "--format",
            "csv",
        ],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "name,passed\nAlice,Y\n");
}

/// R4/S4：table 渲染兼容（表头 + 行值）
#[test]
fn test_projection_table_render() {
    let dir = fixture();
    seed_users(dir.path());

    let out = run_cli(
        dir.path(),
        &[
            "app",
            "SELECT name, CASE WHEN id >= 1 THEN 'Y' ELSE 'N' END AS passed FROM users",
            "--format",
            "table",
        ],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("name") && out.stdout.contains("passed"),
        "missing derived column headers in table output: {:?}",
        out.stdout
    );
    assert!(
        out.stdout.contains("Alice") && out.stdout.contains("Y"),
        "missing derived column values in table output: {:?}",
        out.stdout
    );
}

// MS15-Rest Iteration 000（I034 / R1）：CLI 表头与投影行形状一致。
// 裸 DataScan 与下推 DataScan 路径的表头必须等于投影列名——修复前
// `get_plan_output_columns` 对 scan 臂返回全 schema 列名，而执行器已按
// 投影裁剪行，json `columns` 与 `rows` 字段数不一致（表头错位）。

/// R1/S2：裸 DataScan 子集投影 CLI 表头按投影裁剪（json 字段数一致）
#[test]
fn test_bare_datascans_projection_header_matches_rows() {
    let dir = fixture();

    // T10 机械校准：主命令不再隐式建库，先经 new 通道创建（断言语义不变）。
    run_cli(dir.path(), &["new", "s"]);
    let out = run_cli(
        dir.path(),
        &["s", "CREATE TABLE s (id INT PRIMARY KEY, name STRING)"],
    );
    assert_eq!(out.code, Some(0), "create s failed: {}", out.stderr);
    let out = run_cli(dir.path(), &["s", "INSERT INTO s VALUES (1, 'Alice')"]);
    assert_eq!(out.code, Some(0), "insert failed: {}", out.stderr);

    let out = run_cli(dir.path(), &["s", "SELECT name FROM s", "--format", "json"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["columns"],
        serde_json::json!(["name"]),
        "header must be the projection columns: {}",
        out.stdout
    );
    let rows = parsed["rows"].as_array().unwrap();
    assert_eq!(rows, &vec![serde_json::json!(["Alice"])]);
    assert_eq!(
        parsed["columns"].as_array().unwrap().len(),
        rows[0].as_array().unwrap().len(),
        "header/row field count mismatch: {}",
        out.stdout
    );
}

/// R1/S3：下推 DataScan 子集投影 CLI 表头按投影裁剪（谓词下推路径同契约）
#[test]
fn test_pushdown_datascans_projection_header_matches_rows() {
    let dir = fixture();

    // T10 机械校准：主命令不再隐式建库，先经 new 通道创建（断言语义不变）。
    run_cli(dir.path(), &["new", "t"]);
    let out = run_cli(
        dir.path(),
        &["t", "CREATE TABLE t (id INT, n INT, s STRING)"],
    );
    assert_eq!(out.code, Some(0), "create t failed: {}", out.stderr);
    let out = run_cli(dir.path(), &["t", "INSERT INTO t VALUES (1, 10, 'a')"]);
    assert_eq!(out.code, Some(0), "insert failed: {}", out.stderr);

    let out = run_cli(
        dir.path(),
        &["t", "SELECT s FROM t WHERE n > 5", "--format", "json"],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["columns"],
        serde_json::json!(["s"]),
        "header must be the projection columns: {}",
        out.stdout
    );
    let rows = parsed["rows"].as_array().unwrap();
    assert_eq!(rows, &vec![serde_json::json!(["a"])]);
    assert_eq!(
        parsed["columns"].as_array().unwrap().len(),
        rows[0].as_array().unwrap().len(),
        "header/row field count mismatch: {}",
        out.stdout
    );
}

/// R1/S4 锚点：聚合与表达式路径表头零回归——聚合表头来自 Aggregate
/// `output_columns`、表达式路径来自顶层 Projection 节点 `columns`；
/// 两条路径的 scan 输入投影恒为空，本 change 的 scan 臂裁剪不触及。
/// （Act 契约内等价调整：Plan 命名的 `n + 1` 形态不在 SELECT 表达式
/// 项支持面（MS11-T01 七变体，二元算术预存不支持），改用同为
/// Projection 定形的 COALESCE 形态锁定同一锚点。）
#[test]
fn test_aggregate_and_expression_header_anchors() {
    let dir = fixture();

    // T10 机械校准：主命令不再隐式建库，先经 new 通道创建（断言语义不变）。
    run_cli(dir.path(), &["new", "t"]);
    let out = run_cli(
        dir.path(),
        &["t", "CREATE TABLE t (id INT, n INT, s STRING)"],
    );
    assert_eq!(out.code, Some(0), "create t failed: {}", out.stderr);
    let out = run_cli(dir.path(), &["t", "INSERT INTO t VALUES (1, 10, 'a')"]);
    assert_eq!(out.code, Some(0), "insert failed: {}", out.stderr);

    let out = run_cli(
        dir.path(),
        &["t", "SELECT COUNT(*) AS cnt FROM t", "--format", "json"],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["columns"], serde_json::json!(["cnt"]));

    let out = run_cli(
        dir.path(),
        &["t", "SELECT COALESCE(n, 0) AS x FROM t", "--format", "json"],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["columns"], serde_json::json!(["x"]));
}

// MS15-Rest Iteration 002（I039 / R3）：表名解析归一化与 dump 保真。
// 引擎以 ObjectName Display（含引号字符）为表名——带引号建表后裸名
// 互访报表不存在，dump→restore→dump 逐代引号膨胀。目标语义：表名取
// 标识符去引号值（小写），带引号与裸名拼写等价，多代 dump 恒等。

/// R1/S「带引号建表后裸名访问命中」：CREATE TABLE "items" 后裸名
/// INSERT/SELECT 命中同一表（修复前报表不存在，exit 3）。
#[test]
fn test_quoted_create_then_bare_name_access() {
    let dir = fixture();

    // T10 机械校准：主命令不再隐式建库，先经 new 通道创建（断言语义不变）。
    run_cli(dir.path(), &["new", "s"]);
    let out = run_cli(
        dir.path(),
        &["s", "CREATE TABLE \"items\" (id INT PRIMARY KEY, n INT)"],
    );
    assert_eq!(out.code, Some(0), "create failed: {}", out.stderr);

    let out = run_cli(dir.path(), &["s", "INSERT INTO items VALUES (1, 10)"]);
    assert_eq!(
        out.code,
        Some(0),
        "bare-name insert must hit the quoted-created table: {}",
        out.stderr
    );

    let out = run_cli(
        dir.path(),
        &["s", "SELECT n FROM items WHERE id = 1", "--format", "json"],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["rows"], serde_json::json!([[10]]));
}

/// R1/S「带引号与裸名拼写等价互访」：裸名建表后 SELECT/INSERT/UPDATE/
/// DELETE/DROP 经带引号拼写逐一命中同一表，行为与裸名拼写一致。
#[test]
fn test_quoted_bare_spelling_equivalence() {
    let dir = fixture();

    // T10 机械校准：主命令不再隐式建库，先经 new 通道创建（断言语义不变）。
    run_cli(dir.path(), &["new", "s"]);
    let out = run_cli(
        dir.path(),
        &["s", "CREATE TABLE items (id INT PRIMARY KEY, n INT)"],
    );
    assert_eq!(out.code, Some(0), "create failed: {}", out.stderr);
    let out = run_cli(dir.path(), &["s", "INSERT INTO items VALUES (1, 10)"]);
    assert_eq!(out.code, Some(0), "seed failed: {}", out.stderr);

    // SELECT 经带引号拼写命中
    let out = run_cli(
        dir.path(),
        &["s", "SELECT * FROM \"items\"", "--format", "json"],
    );
    assert_eq!(out.code, Some(0), "quoted select: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["rows"], serde_json::json!([[1, 10]]));

    // INSERT 经带引号拼写命中
    let out = run_cli(dir.path(), &["s", "INSERT INTO \"items\" VALUES (5, 50)"]);
    assert_eq!(out.code, Some(0), "quoted insert: {}", out.stderr);

    // DELETE 经带引号拼写命中（删未被更新触及的键 5——同键跨进程
    // UPDATE→DELETE 组合存在预存引擎缺陷，本 change 范围外，见证
    // 不得依赖其行级语义）
    let out = run_cli(dir.path(), &["s", "DELETE FROM \"items\" WHERE id = 5"]);
    assert_eq!(out.code, Some(0), "quoted delete: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &["s", "SELECT * FROM items", "--format", "json"],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["rows"], serde_json::json!([[1, 10]]));

    // UPDATE 经带引号拼写命中（非键列 SET——键列 rekey 形态属 I037 邻接
    // 缺陷，同在范围外）
    let out = run_cli(
        dir.path(),
        &["s", "UPDATE \"items\" SET n = 99 WHERE id = 1"],
    );
    assert_eq!(out.code, Some(0), "quoted update: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &["s", "SELECT * FROM items", "--format", "json"],
    );
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["rows"], serde_json::json!([[1, 99]]));

    // DROP 经带引号拼写命中同一表：删后两种拼写均报表不存在
    let out = run_cli(dir.path(), &["s", "DROP TABLE \"items\""]);
    assert_eq!(out.code, Some(0), "quoted drop: {}", out.stderr);
    let out = run_cli(dir.path(), &["s", "SELECT * FROM items"]);
    assert_eq!(
        out.code,
        Some(3),
        "dropped table must be gone: {}",
        out.stderr
    );
    let out = run_cli(dir.path(), &["s", "SELECT * FROM \"items\""]);
    assert_eq!(
        out.code,
        Some(3),
        "dropped table must be gone: {}",
        out.stderr
    );
}

/// R1/S「UPDATE/DELETE 表名解析归一化」：带引号建表 "logs" 后裸名
/// UPDATE/DELETE 命中（修复前报表不存在）。
#[test]
fn test_update_delete_bare_names_on_quoted_created_table() {
    let dir = fixture();

    // T10 机械校准：主命令不再隐式建库，先经 new 通道创建（断言语义不变）。
    run_cli(dir.path(), &["new", "s"]);
    let out = run_cli(
        dir.path(),
        &["s", "CREATE TABLE \"logs\" (id INT PRIMARY KEY, n INT)"],
    );
    assert_eq!(out.code, Some(0), "create failed: {}", out.stderr);
    let out = run_cli(dir.path(), &["s", "INSERT INTO \"logs\" VALUES (1, 100)"]);
    assert_eq!(out.code, Some(0), "seed failed: {}", out.stderr);
    let out = run_cli(dir.path(), &["s", "INSERT INTO \"logs\" VALUES (2, 200)"]);
    assert_eq!(out.code, Some(0), "seed 2 failed: {}", out.stderr);

    // 裸名 DELETE 命中（删键 2——避免同键 UPDATE→DELETE 跨进程预存缺陷，
    // 见证不得依赖其行级语义）
    let out = run_cli(dir.path(), &["s", "DELETE FROM logs WHERE id = 2"]);
    assert_eq!(out.code, Some(0), "bare delete must hit: {}", out.stderr);

    // 裸名 UPDATE 命中（非键列 SET——键列 rekey 形态属 I037 邻接缺陷）
    let out = run_cli(dir.path(), &["s", "UPDATE logs SET n = 101 WHERE id = 1"]);
    assert_eq!(out.code, Some(0), "bare update must hit: {}", out.stderr);

    let out = run_cli(dir.path(), &["s", "SELECT * FROM logs", "--format", "json"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["rows"], serde_json::json!([[1, 101]]));
}

/// R2/S「dump-restore-dump 表名恒等」：裸名建表库两代 dump 的 CREATE
/// TABLE 行文本一致（修复前 restore 把带引号 DDL 存成 Display 名，
/// 二代膨胀为 """mixed"""）；restore 后经两种拼写均可访问。
#[test]
fn test_dump_restore_dump_table_name_stable() {
    let dir = fixture();
    // T10 机械校准：主命令不再隐式建库，先经 new 通道创建（断言语义不变）。
    run_cli(dir.path(), &["new", "a"]);

    let out = run_cli(dir.path(), &["a", "CREATE TABLE mixed (a INT, v STRING)"]);
    assert_eq!(out.code, Some(0), "create failed: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &[
            "a",
            "INSERT INTO mixed VALUES (1, 'x'); INSERT INTO mixed VALUES (2, 'y')",
        ],
    );
    assert_eq!(out.code, Some(0), "seed failed: {}", out.stderr);

    let dump1 = run_cli(dir.path(), &["dump", "a"]);
    assert_eq!(dump1.code, Some(0), "dump a failed: {}", dump1.stderr);
    let create_line_1 = dump1
        .stdout
        .lines()
        .find(|l| l.starts_with("CREATE TABLE"))
        .expect("dump must contain a CREATE TABLE line");

    let out = run_cli(dir.path(), &["new", "b"]);
    assert_eq!(out.code, Some(0), "new b failed: {}", out.stderr);
    let dump_file = dir.path().join("gen1.sql");
    std::fs::write(&dump_file, &dump1.stdout).unwrap();
    let out = run_cli(dir.path(), &["restore", "b", dump_file.to_str().unwrap()]);
    assert_eq!(out.code, Some(0), "restore failed: {}", out.stderr);
    assert!(out.stdout.is_empty(), "restore must be silent on success");

    let dump2 = run_cli(dir.path(), &["dump", "b"]);
    assert_eq!(dump2.code, Some(0), "dump b failed: {}", dump2.stderr);
    let create_line_2 = dump2
        .stdout
        .lines()
        .find(|l| l.starts_with("CREATE TABLE"))
        .expect("second-generation dump must contain a CREATE TABLE line");
    assert_eq!(
        create_line_1, create_line_2,
        "CREATE TABLE line must be identical across dump generations"
    );

    for spelling in ["mixed", "\"mixed\""] {
        let sql = format!("SELECT a FROM {}", spelling);
        let out = run_cli(dir.path(), &["b", sql.as_str(), "--format", "json"]);
        assert_eq!(
            out.code,
            Some(0),
            "select {} failed: {}",
            spelling,
            out.stderr
        );
        let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
        assert_eq!(parsed["rows"], serde_json::json!([[1], [2]]));
    }
}

/// R2/S「schema 输出可重建同名表」：带引号建表库的 schema DDL 在空库
/// 执行后重建出同名表（归一化名），源库与重建库裸名访问一致。
#[test]
fn test_schema_output_rebuilds_same_table_name() {
    let dir = fixture();

    // T10 机械校准：主命令不再隐式建库，先经 new 通道创建（断言语义不变）。
    run_cli(dir.path(), &["new", "a"]);
    let out = run_cli(
        dir.path(),
        &["a", "CREATE TABLE \"items\" (id INT PRIMARY KEY, n INT)"],
    );
    assert_eq!(out.code, Some(0), "create failed: {}", out.stderr);
    let out = run_cli(dir.path(), &["a", "INSERT INTO \"items\" VALUES (1, 10)"]);
    assert_eq!(out.code, Some(0), "seed failed: {}", out.stderr);

    let out = run_cli(dir.path(), &["schema", "a"]);
    assert_eq!(out.code, Some(0), "schema failed: {}", out.stderr);
    let ddl = out.stdout.trim().to_string();
    assert!(
        ddl.starts_with("CREATE TABLE"),
        "schema must emit CREATE TABLE DDL: {:?}",
        ddl
    );

    let out = run_cli(dir.path(), &["new", "b"]);
    assert_eq!(out.code, Some(0), "new b failed: {}", out.stderr);
    let out = run_cli(dir.path(), &["b", ddl.as_str()]);
    assert_eq!(out.code, Some(0), "apply schema ddl failed: {}", out.stderr);

    // 重建库与源库均以裸名访问同一表名（与源库目录名一致）；
    // b 只应用了 DDL 未插数据——断言表可达（空行集），a 断言数据
    for (db, expected) in [
        ("a", serde_json::json!([[10]])),
        ("b", serde_json::json!([])),
    ] {
        let out = run_cli(
            dir.path(),
            &[db, "SELECT n FROM items WHERE id = 1", "--format", "json"],
        );
        assert_eq!(
            out.code,
            Some(0),
            "bare select in {} failed: {}",
            db,
            out.stderr
        );
        let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
        assert_eq!(parsed["rows"], expected, "rows in {}", db);
    }
}

/// R1/S3「引号转义按标识符语义解析」（T9-R1）：catalog 名含引号字符的表
/// （`CREATE TABLE """items"""` → catalog 名 `"items"`，含历史 restore 产物）
/// dump 可用，且 dump→restore→dump 两代 CREATE 行恒等（均 """items"""，不
/// 继续膨胀）；b 库经 """items""" 拼写可见行。修复前 dump 报 Table not
/// found——行扫描 SQL 裸插值经归一化解析为去引号名，与 catalog 名不等。
#[test]
fn test_escaped_name_dump_restore_identity() {
    let dir = fixture();

    // T10 机械校准：主命令不再隐式建库，先经 new 通道创建（断言语义不变）。
    run_cli(dir.path(), &["new", "a"]);
    let out = run_cli(
        dir.path(),
        &[
            "a",
            "CREATE TABLE \"\"\"items\"\"\" (id INT PRIMARY KEY, n INT)",
        ],
    );
    assert_eq!(out.code, Some(0), "create failed: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &["a", "INSERT INTO \"\"\"items\"\"\" VALUES (1, 10)"],
    );
    assert_eq!(out.code, Some(0), "seed failed: {}", out.stderr);

    let dump1 = run_cli(dir.path(), &["dump", "a"]);
    assert_eq!(dump1.code, Some(0), "dump a failed: {}", dump1.stderr);
    let create_line_1 = dump1
        .stdout
        .lines()
        .find(|l| l.starts_with("CREATE TABLE"))
        .expect("dump must contain a CREATE TABLE line");
    assert!(
        create_line_1.contains("\"\"\"items\"\"\""),
        "dump DDL must spell the escaped name: {}",
        create_line_1
    );

    let out = run_cli(dir.path(), &["new", "b"]);
    assert_eq!(out.code, Some(0), "new b failed: {}", out.stderr);
    let dump_file = dir.path().join("gen1.sql");
    std::fs::write(&dump_file, &dump1.stdout).unwrap();
    let out = run_cli(dir.path(), &["restore", "b", dump_file.to_str().unwrap()]);
    assert_eq!(out.code, Some(0), "restore failed: {}", out.stderr);
    assert!(out.stdout.is_empty(), "restore must be silent on success");

    let dump2 = run_cli(dir.path(), &["dump", "b"]);
    assert_eq!(dump2.code, Some(0), "dump b failed: {}", dump2.stderr);
    let create_line_2 = dump2
        .stdout
        .lines()
        .find(|l| l.starts_with("CREATE TABLE"))
        .expect("second-generation dump must contain a CREATE TABLE line");
    assert_eq!(
        create_line_1, create_line_2,
        "CREATE TABLE line must be identical across dump generations"
    );

    let out = run_cli(
        dir.path(),
        &["b", "SELECT * FROM \"\"\"items\"\"\"", "--format", "json"],
    );
    assert_eq!(out.code, Some(0), "escaped select failed: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["rows"], serde_json::json!([[1, 10]]));
}

// ==== MS13 Iteration 002：stats 命令（cli-analytics R1/R4）====

/// 建分布表：id 1..=5（INT 主键）、score 含 1 个 NULL（10/20/30/NULL/50）。
fn seed_stats_db(dir: &Path) {
    // T10 机械校准：先经 new 通道创建库（断言语义不变）。
    run_cli(dir, &["new", "app"]);
    let out = run_cli(
        dir,
        &[
            "app",
            "CREATE TABLE m (id INT PRIMARY KEY, score INT, d DATE, s STRING)",
        ],
    );
    assert_eq!(out.code, Some(0), "create m failed: {}", out.stderr);
    for sql in [
        "INSERT INTO m VALUES (1, 10, DATE '2024-01-15', 'alpha')",
        "INSERT INTO m VALUES (2, 20, DATE '2024-03-01', 'beta')",
        "INSERT INTO m VALUES (3, 30, NULL, 'alpha')",
        "INSERT INTO m VALUES (4, NULL, DATE '2024-02-01', 'gamma')",
        "INSERT INTO m VALUES (5, 50, DATE '2024-01-20', 'alpha')",
    ] {
        let out = run_cli(dir, &["app", sql]);
        assert_eq!(out.code, Some(0), "{sql} failed: {}", out.stderr);
    }
}

/// R1/S1: 数值列全字段断言（行数/null 率/distinct/min/max/三分位数）。
/// score: 5 行 1 NULL → null_rate 20、distinct 4、min 10、max 50；
/// 数值 [10,20,30,50]：p50 = (20+30)/2 = 25（偶数双值平均）、
/// p90 = ceil(0.9×4) = 4 → 50、p99 = 50。
#[test]
fn test_stats_numeric_column_full_fields() {
    let dir = fixture();
    seed_stats_db(dir.path());
    let out = run_cli(dir.path(), &["stats", "app", "m"]);
    assert_eq!(out.code, Some(0), "stats failed: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    let rows = parsed["rows"].as_array().unwrap();
    assert_eq!(
        parsed["columns"],
        serde_json::json!([
            "column",
            "type",
            "row_count",
            "null_rate",
            "distinct",
            "min",
            "max",
            "p50",
            "p90",
            "p99"
        ])
    );

    let find = |name: &str| -> &serde_json::Value {
        rows.iter()
            .find(|r| r[0] == serde_json::json!(name))
            .unwrap_or_else(|| panic!("missing stats row for column {name}: {rows:?}"))
    };
    let id = find("id");
    assert_eq!(id[1], serde_json::json!("INTEGER"));
    assert_eq!(id[2], serde_json::json!(5));
    assert_eq!(id[3], serde_json::json!(0));
    assert_eq!(id[4], serde_json::json!(5));
    assert_eq!(id[5], serde_json::json!(1));
    assert_eq!(id[6], serde_json::json!(5));
    // 奇数 N=5：p50 = 中位 3；p90 = ceil(4.5)=5 → 5；p99 = 5
    assert_eq!(id[7], serde_json::json!(3));
    assert_eq!(id[8], serde_json::json!(5));
    assert_eq!(id[9], serde_json::json!(5));

    let score = find("score");
    assert_eq!(score[2], serde_json::json!(5));
    assert_eq!(score[3], serde_json::json!(20));
    assert_eq!(score[4], serde_json::json!(4));
    assert_eq!(score[5], serde_json::json!(10));
    assert_eq!(score[6], serde_json::json!(50));
    assert_eq!(score[7], serde_json::json!(25));
    assert_eq!(score[8], serde_json::json!(50));
    assert_eq!(score[9], serde_json::json!(50));
}

/// R1/S2: 日期列 min/max 为日期形态（DA5 字符串字典序 = 时间序）、
/// 分位数格 null（非数值列）；String 列同型。
#[test]
fn test_stats_date_column_min_max_and_null_percentiles() {
    let dir = fixture();
    seed_stats_db(dir.path());
    let out = run_cli(dir.path(), &["stats", "app", "m"]);
    assert_eq!(out.code, Some(0), "stats failed: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    let rows = parsed["rows"].as_array().unwrap();
    let find = |name: &str| -> &serde_json::Value {
        rows.iter()
            .find(|r| r[0] == serde_json::json!(name))
            .unwrap_or_else(|| panic!("missing stats row for column {name}: {rows:?}"))
    };
    let d = find("d");
    assert_eq!(d[1], serde_json::json!("DATE"));
    assert_eq!(d[2], serde_json::json!(5));
    assert_eq!(d[3], serde_json::json!(20));
    assert_eq!(d[4], serde_json::json!(4));
    assert_eq!(d[5], serde_json::json!("2024-01-15"));
    assert_eq!(d[6], serde_json::json!("2024-03-01"));
    assert_eq!(d[7], serde_json::json!(null));
    assert_eq!(d[8], serde_json::json!(null));
    assert_eq!(d[9], serde_json::json!(null));

    // String 列 min/max 字典序、distinct 非空精确计数（alpha×3）
    let s = find("s");
    assert_eq!(s[4], serde_json::json!(3));
    assert_eq!(s[5], serde_json::json!("alpha"));
    assert_eq!(s[6], serde_json::json!("gamma"));
    assert_eq!(s[7], serde_json::json!(null));
}

/// R1/S3: 空表零除保护——行数 0、null 率 100%、min/max/分位数 null，不崩溃。
#[test]
fn test_stats_empty_table_zero_division_guard() {
    let dir = fixture();
    // T10 机械校准：主命令不再隐式建库，先经 new 通道创建（断言语义不变）。
    run_cli(dir.path(), &["new", "app"]);
    let out = run_cli(
        dir.path(),
        &["app", "CREATE TABLE empty_t (id INT PRIMARY KEY, v INT)"],
    );
    assert_eq!(out.code, Some(0), "create failed: {}", out.stderr);
    let out = run_cli(dir.path(), &["stats", "app", "empty_t"]);
    assert_eq!(
        out.code,
        Some(0),
        "stats on empty table failed: {}",
        out.stderr
    );
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    let rows = parsed["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "one row per column: {rows:?}");
    for row in rows {
        assert_eq!(row[2], serde_json::json!(0), "row_count: {row:?}");
        assert_eq!(row[3], serde_json::json!(100), "null_rate: {row:?}");
        assert_eq!(row[5], serde_json::json!(null), "min: {row:?}");
        assert_eq!(row[6], serde_json::json!(null), "max: {row:?}");
        assert_eq!(row[7], serde_json::json!(null), "p50: {row:?}");
    }
}

/// R4: 表不存在 → 既有 SQL 错误面 exit 3（非 dump 的 General 语义）。
#[test]
fn test_stats_missing_table_exit_3() {
    let dir = fixture();
    seed_users(dir.path());
    let out = run_cli(dir.path(), &["stats", "app", "no_such_table"]);
    assert_eq!(
        out.code,
        Some(3),
        "missing table must exit 3: code={:?} stderr={}",
        out.code,
        out.stderr
    );
    assert!(
        !out.stderr.is_empty(),
        "missing table must report an error message"
    );
}

/// R4: 库文件缺失沿用 General exit 1；--format csv/json 四态抽检。
#[test]
fn test_stats_format_and_error_surface() {
    let dir = fixture();
    seed_stats_db(dir.path());

    // csv 表头形状与 json 列一致
    let out = run_cli(dir.path(), &["stats", "app", "m", "--format", "csv"]);
    assert_eq!(out.code, Some(0), "stats csv failed: {}", out.stderr);
    let header = out.stdout.lines().next().unwrap();
    assert_eq!(
        header,
        "column,type,row_count,null_rate,distinct,min,max,p50,p90,p99"
    );

    // json 显式格式与默认形态一致
    let out = run_cli(dir.path(), &["stats", "app", "m", "--format", "json"]);
    assert_eq!(out.code, Some(0), "stats json failed: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert!(parsed["columns"].is_array());

    // 库文件缺失 → General exit 1（schema 先例）
    let out = run_cli(dir.path(), &["stats", "ghost_db", "m"]);
    assert_eq!(
        out.code,
        Some(1),
        "missing db must exit 1: code={:?} stderr={}",
        out.code,
        out.stderr
    );
}

// ==== MS13 Iteration 002：sample 命令（cli-analytics R2/R4）====

/// 建 12 行表 `pop`：id 1..=12。
fn seed_sample_db(dir: &Path) {
    // T10 机械校准：先经 new 通道创建库（断言语义不变）。
    run_cli(dir, &["new", "app"]);
    let out = run_cli(
        dir,
        &["app", "CREATE TABLE pop (id INT PRIMARY KEY, label STRING)"],
    );
    assert_eq!(out.code, Some(0), "create pop failed: {}", out.stderr);
    for i in 1..=12 {
        let out = run_cli(
            dir,
            &["app", &format!("INSERT INTO pop VALUES ({i}, 'item{i}')")],
        );
        assert_eq!(out.code, Some(0), "insert {i} failed: {}", out.stderr);
    }
}

/// R2/S1: M > N 恰 N 行 + 列形状 + 行集 ⊆ 全行集（reservoir 随机性合法）。
#[test]
fn test_sample_returns_n_rows_when_table_larger() {
    let dir = fixture();
    seed_sample_db(dir.path());
    let out = run_cli(
        dir.path(),
        &["sample", "app", "pop", "5", "--format", "json"],
    );
    assert_eq!(out.code, Some(0), "sample failed: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["columns"], serde_json::json!(["id", "label"]));
    let rows = parsed["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 5, "sample(5) must yield 5 rows: {rows:?}");
    for row in rows {
        let id = row[0].as_i64().unwrap();
        assert!(
            (1..=12).contains(&id),
            "row id out of full-set range: {row:?}"
        );
    }
}

/// R2: M ≤ N 输出全行；N 缺省 10。
#[test]
fn test_sample_returns_all_rows_when_below_n_and_default() {
    let dir = fixture();
    seed_sample_db(dir.path());
    let out = run_cli(dir.path(), &["sample", "app", "pop", "100"]);
    assert_eq!(out.code, Some(0), "sample 100 failed: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["rows"].as_array().unwrap().len(),
        12,
        "M <= N must return all 12 rows"
    );

    let out = run_cli(dir.path(), &["sample", "app", "pop"]);
    assert_eq!(out.code, Some(0), "default N sample failed: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["rows"].as_array().unwrap().len(),
        10,
        "default N must be 10"
    );
}

/// R2/S2: N=0 用法错 exit 2（手动校验）；非整数由 clap 解析自动 exit 2。
#[test]
fn test_sample_n_zero_and_non_integer_usage_error() {
    let dir = fixture();
    seed_sample_db(dir.path());
    let out = run_cli(dir.path(), &["sample", "app", "pop", "0"]);
    assert_eq!(out.code, Some(2), "N=0 must exit 2: code={:?}", out.code);

    let out = run_cli(dir.path(), &["sample", "app", "pop", "abc"]);
    assert_eq!(
        out.code,
        Some(2),
        "non-integer N must exit 2 (clap parse): code={:?}",
        out.code
    );
}

/// R4: 表不存在 → exit 3（与 stats 一致）。
#[test]
fn test_sample_missing_table_exit_3() {
    let dir = fixture();
    seed_sample_db(dir.path());
    let out = run_cli(dir.path(), &["sample", "app", "no_such"]);
    assert_eq!(
        out.code,
        Some(3),
        "missing table must exit 3: code={:?}",
        out.code
    );
}

// ==== MS13 Iteration 002：profile 命令（cli-analytics R3/R4）====

/// 建混合列画像表 `mix`：id INT（数值无 top-k）、name STRING（top-k 主战场）、
/// d DATE（日期无 top-k）。
fn seed_profile_db(dir: &Path) {
    // T10 机械校准：先经 new 通道创建库（断言语义不变）。
    run_cli(dir, &["new", "app"]);
    let out = run_cli(
        dir,
        &[
            "app",
            "CREATE TABLE mix (id INT PRIMARY KEY, name STRING, d DATE)",
        ],
    );
    assert_eq!(out.code, Some(0), "create mix failed: {}", out.stderr);
    let rows = [
        "INSERT INTO mix VALUES (1, 'alice', DATE '2024-01-15')",
        "INSERT INTO mix VALUES (2, 'bob',   DATE '2024-02-20')",
        "INSERT INTO mix VALUES (3, 'alice', DATE '2024-03-10')",
        "INSERT INTO mix VALUES (4, 'alice', DATE '2024-04-05')",
        "INSERT INTO mix VALUES (5, 'bob',   DATE '2024-05-25')",
        "INSERT INTO mix VALUES (6, 'carol', DATE '2024-06-30')",
        "INSERT INTO mix VALUES (7, 'alice', DATE '2024-07-07')",
    ];
    for sql in rows {
        let out = run_cli(dir, &["app", sql]);
        assert_eq!(out.code, Some(0), "{sql} failed: {}", out.stderr);
    }
}

/// R3/S1: 混合列画像——name top-3 (alice×4, bob×2, carol×1)；id/d 无 top-k。
#[test]
fn test_profile_mixed_columns() {
    let dir = fixture();
    seed_profile_db(dir.path());
    let out = run_cli(dir.path(), &["profile", "app", "mix", "--format", "json"]);
    assert_eq!(out.code, Some(0), "profile failed: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["columns"],
        serde_json::json!(["column", "type", "min", "max", "top_k"])
    );
    let rows = parsed["rows"].as_array().unwrap();
    let find = |name: &str| -> &serde_json::Value {
        rows.iter()
            .find(|r| r[0] == serde_json::json!(name))
            .unwrap_or_else(|| panic!("missing profile row for column {name}: {rows:?}"))
    };

    // 数值列无 top-k（null）
    let id = find("id");
    assert_eq!(id[4], serde_json::json!(null), "id top_k must be null");

    // 日期列无 top-k
    let d = find("d");
    assert_eq!(d[4], serde_json::json!(null), "d top_k must be null");
    assert_eq!(d[1], serde_json::json!("DATE"));
    assert_eq!(d[2], serde_json::json!("2024-01-15"));
    assert_eq!(d[3], serde_json::json!("2024-07-07"));

    // name top-3（默认 k=5，3 个 distinct）
    let name = find("name");
    assert_eq!(name[1], serde_json::json!("TEXT"));
    assert_eq!(name[4], serde_json::json!("alice(4), bob(2), carol(1)"));
}

/// R3/S2: top-k 并列稳定——同频按字典序升序；多次执行一致。
#[test]
fn test_profile_topk_tie_break_is_deterministic() {
    let dir = fixture();
    // T10 机械校准：主命令不再隐式建库，先经 new 通道创建（断言语义不变）。
    run_cli(dir.path(), &["new", "app"]);
    let out = run_cli(
        dir.path(),
        &["app", "CREATE TABLE twotie (id INT PRIMARY KEY, s STRING)"],
    );
    assert_eq!(out.code, Some(0), "create failed: {}", out.stderr);
    for sql in [
        "INSERT INTO twotie VALUES (1, 'zebra')",
        "INSERT INTO twotie VALUES (2, 'apple')",
        "INSERT INTO twotie VALUES (3, 'zebra')",
        "INSERT INTO twotie VALUES (4, 'apple')",
        "INSERT INTO twotie VALUES (5, 'mango')",
    ] {
        let out = run_cli(dir.path(), &["app", sql]);
        assert_eq!(out.code, Some(0), "{sql} failed: {}", out.stderr);
    }
    let out1 = run_cli(
        dir.path(),
        &["profile", "app", "twotie", "--format", "json"],
    );
    let out2 = run_cli(
        dir.path(),
        &["profile", "app", "twotie", "--format", "json"],
    );
    assert_eq!(out1.stdout, out2.stdout, "two runs must be byte-identical");
    let parsed: serde_json::Value = serde_json::from_str(out1.stdout.trim()).unwrap();
    let rows = parsed["rows"].as_array().unwrap();
    let s_row = rows
        .iter()
        .find(|r| r[0] == serde_json::json!("s"))
        .unwrap();
    // apple=2, mango=1, zebra=2 → 同频 apple < zebra 字典序
    assert_eq!(s_row[4], serde_json::json!("apple(2), zebra(2), mango(1)"));
}

/// R3: 默认 k=5（--top 缺省）。
#[test]
fn test_profile_default_top_k_is_5() {
    let dir = fixture();
    // T10 机械校准：主命令不再隐式建库，先经 new 通道创建（断言语义不变）。
    run_cli(dir.path(), &["new", "app"]);
    let out = run_cli(
        dir.path(),
        &["app", "CREATE TABLE many (id INT PRIMARY KEY, s STRING)"],
    );
    assert_eq!(out.code, Some(0), "create failed: {}", out.stderr);
    for i in 0..7 {
        let v = format!("v{:02}", i);
        let out = run_cli(
            dir.path(),
            &[
                "app",
                &format!("INSERT INTO many VALUES ({}, '{}')", i + 1, v),
            ],
        );
        assert_eq!(out.code, Some(0), "insert {v} failed: {}", out.stderr);
    }
    let out = run_cli(dir.path(), &["profile", "app", "many"]);
    assert_eq!(out.code, Some(0), "profile failed: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    let s_row = parsed["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r[0] == serde_json::json!("s"))
        .unwrap();
    let topk = s_row[4].as_str().unwrap();
    // 7 distinct，默认 top-5 → 5 项
    assert_eq!(
        topk.split(", ").count(),
        5,
        "default top-k must be 5: {topk}"
    );
}

/// R4: --top > 20 用法错 exit 2。
#[test]
fn test_profile_top_gt_20_usage_error() {
    let dir = fixture();
    seed_profile_db(dir.path());
    let out = run_cli(dir.path(), &["profile", "app", "mix", "--top", "25"]);
    assert_eq!(out.code, Some(2), "top>20 must exit 2: code={:?}", out.code);
}

// ==== MS17-T02 T3（ISS03）：标量子查询表头在标量位置携带列名 ====

/// emp/dept 关联夹具：dept.rid ↔ emp.id，标量子查询恰返回单行。
fn seed_emp_region(dir: &Path) {
    // T10 机械校准：先经 new 通道创建库（断言语义不变）。
    run_cli(dir, &["new", "app"]);
    let out = run_cli(
        dir,
        &["app", "CREATE TABLE emp (id INT, name STRING, salary INT)"],
    );
    assert_eq!(out.code, Some(0), "create emp failed: {}", out.stderr);
    for (id, name, salary) in [(1, "Alice", 50000), (2, "Bob", 60000)] {
        let out = run_cli(
            dir,
            &[
                "app",
                &format!("INSERT INTO emp VALUES ({}, '{}', {})", id, name, salary),
            ],
        );
        assert_eq!(out.code, Some(0), "insert emp {id} failed: {}", out.stderr);
    }
    let out = run_cli(dir, &["app", "CREATE TABLE dept (rid INT, region STRING)"]);
    assert_eq!(out.code, Some(0), "create dept failed: {}", out.stderr);
    for (rid, region) in [(1, "East"), (2, "West")] {
        let out = run_cli(
            dir,
            &[
                "app",
                &format!("INSERT INTO dept VALUES ({}, '{}')", rid, region),
            ],
        );
        assert_eq!(
            out.code,
            Some(0),
            "insert dept {rid} failed: {}",
            out.stderr
        );
    }
}

/// R-S1：json 下 `columns` 在标量位置（index 1）携带别名，且长度等于行宽。
#[test]
fn test_scalar_subquery_header_carries_alias_json() {
    let dir = fixture();
    seed_emp_region(dir.path());
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "SELECT id, (SELECT region FROM dept WHERE dept.rid = emp.id) AS region FROM emp",
        ],
    );
    assert_eq!(out.code, Some(0), "query failed: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    // T4（change 2026-10-04-external-review-gaps）校准：SELECT 清单解析自身
    // 投影——表头 = [id, region]，未请求列不再泄漏（修前全外层行泄漏 +
    // 标量插 index 1）；相关参数取值列（emp.id ∈ SELECT 投影）经
    // SubqueryEval 在收窄行上取值，列数 == 行宽。
    assert_eq!(parsed["columns"], serde_json::json!(["id", "region"]));
    let ncols = parsed["columns"].as_array().unwrap().len();
    let row_width = parsed["rows"][0].as_array().unwrap().len();
    assert_eq!(ncols, row_width, "columns width must match row width");
    assert_eq!(
        parsed["rows"],
        serde_json::json!([[1, "East"], [2, "West"]])
    );
}

/// R-S2：标量位于末列时 table 表头三列与三值行对齐（修前两列头丢第三值）。
#[test]
fn test_scalar_subquery_last_column_table_header() {
    let dir = fixture();
    seed_emp_region(dir.path());
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "--format",
            "table",
            "SELECT id, name, (SELECT region FROM dept WHERE dept.rid = emp.id) AS region FROM emp",
        ],
    );
    assert_eq!(out.code, Some(0), "query failed: {}", out.stderr);
    let header = out.stdout.lines().next().unwrap();
    for col in ["id", "name", "region"] {
        assert!(header.contains(col), "header missing {col}: {header}");
    }
    let first_row = out.stdout.lines().nth(2).unwrap();
    assert!(
        first_row.contains("East"),
        "row missing region: {first_row}"
    );
}

// ==== MS17-T02 T4（I048）：import 表名实参转义可达 ====

/// R-S1：含引号字符的 catalog 表名（`CREATE TABLE "a""b"` → `a"b`）经
/// import 实参 `a"b` 可达落库（修前 INSERT 原文插值 SQL 解析报错）；
/// 修后行可回读。
#[test]
fn test_import_escaped_quoted_table_name() {
    let dir = fixture();
    // T10 机械校准：主命令不再隐式建库，先经 new 通道创建（断言语义不变）。
    run_cli(dir.path(), &["new", "app"]);
    let out = run_cli(dir.path(), &["app", "CREATE TABLE \"a\"\"b\" (i INT)"]);
    assert_eq!(
        out.code,
        Some(0),
        "create escaped-name table failed: {}",
        out.stderr
    );

    std::fs::write(dir.path().join("data.csv"), "i\n42\n").unwrap();
    let out = run_cli(dir.path(), &["import", "app", "a\"b", "data.csv", "--csv"]);
    assert_eq!(
        out.code,
        Some(0),
        "import must reach escaped name: stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["affected_rows"],
        serde_json::json!(1),
        "{:?}",
        out.stdout
    );

    let out = run_cli(dir.path(), &["app", "SELECT i FROM \"a\"\"b\""]);
    assert_eq!(out.code, Some(0), "readback failed: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["rows"],
        serde_json::json!([[42]]),
        "{:?}",
        out.stdout
    );
}

/// 以显式额外环境变量启动 rtsql（RTSQL_KEY env 等效用例）；RTSQL_KEY
/// 同样不在继承面——env 值只来自显式传入。
fn spawn_cli_env(dir: &Path, envs: &[(&str, &str)], args: &[&str]) -> Child {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rtsql"));
    cmd.args(args)
        .current_dir(dir)
        .env("RTSQL_HOME", dir)
        .env_remove("RTSQL_KEY");
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rtsql binary")
}

fn run_cli_env(dir: &Path, envs: &[(&str, &str)], args: &[&str]) -> CliOutput {
    wait_cli(spawn_cli_env(dir, envs, args))
}

// ---- MS17-T05: CLI 密钥通道（--key / RTSQL_KEY / exit 5）----

use std::fs;

/// (1) `new --key` 建加密库 + `--key` 主命令 CRUD/schema/dump/restore/import/stats
/// 全链路成功；落盘头携带加密位
#[test]
fn key_encrypted_full_chain() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "--key", "pw", "app"]);
    assert_eq!(out.code, Some(0), "new --key failed: {}", out.stderr);

    let raw = fs::read(dir.path().join("db/app.db")).unwrap();
    assert_eq!(
        u32::from_le_bytes(raw[12..16].try_into().unwrap()),
        1,
        "on-disk header must carry the encrypted flag"
    );

    let out = run_cli(
        dir.path(),
        &[
            "--key",
            "pw",
            "app",
            "CREATE TABLE t (id INT PRIMARY KEY, name STRING)",
        ],
    );
    assert_eq!(out.code, Some(0), "encrypted create failed: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &["--key", "pw", "app", "INSERT INTO t VALUES (1, 'Alice')"],
    );
    assert_eq!(out.code, Some(0), "encrypted insert failed: {}", out.stderr);
    let out = run_cli(dir.path(), &["--key", "pw", "app", "SELECT * FROM t"]);
    assert_eq!(out.code, Some(0), "encrypted select failed: {}", out.stderr);
    assert!(
        out.stdout.contains("Alice"),
        "select output: {}",
        out.stdout
    );

    let out = run_cli(dir.path(), &["--key", "pw", "schema", "app"]);
    assert_eq!(out.code, Some(0), "encrypted schema failed: {}", out.stderr);
    assert!(
        out.stdout.contains("CREATE TABLE"),
        "schema output: {}",
        out.stdout
    );

    let out = run_cli(dir.path(), &["--key", "pw", "dump", "app"]);
    assert_eq!(out.code, Some(0), "encrypted dump failed: {}", out.stderr);
    assert!(
        out.stdout.contains("INSERT INTO"),
        "dump output: {}",
        out.stdout
    );
    fs::write(dir.path().join("dump.sql"), &out.stdout).unwrap();

    let out = run_cli(dir.path(), &["new", "--key", "pw", "restored"]);
    assert_eq!(
        out.code,
        Some(0),
        "encrypted target new failed: {}",
        out.stderr
    );
    let out = run_cli(
        dir.path(),
        &["--key", "pw", "restore", "restored", "dump.sql"],
    );
    assert_eq!(out.code, Some(0), "restore --key failed: {}", out.stderr);

    fs::write(dir.path().join("rows.csv"), "id,name\n5,Eve\n").unwrap();
    let out = run_cli(
        dir.path(),
        &["--key", "pw", "import", "app", "t", "rows.csv", "--csv"],
    );
    assert_eq!(out.code, Some(0), "encrypted import failed: {}", out.stderr);

    let out = run_cli(dir.path(), &["--key", "pw", "stats", "app", "t"]);
    assert_eq!(out.code, Some(0), "encrypted stats failed: {}", out.stderr);

    let out = run_cli(dir.path(), &["--key", "pw", "sample", "app", "t"]);
    assert_eq!(out.code, Some(0), "encrypted sample failed: {}", out.stderr);

    let out = run_cli(dir.path(), &["--key", "pw", "profile", "app", "t"]);
    assert_eq!(
        out.code,
        Some(0),
        "encrypted profile failed: {}",
        out.stderr
    );
}

/// (2) `RTSQL_KEY` 环境变量与 `--key` 等效
#[test]
fn key_env_equivalent() {
    let dir = fixture();
    let out = run_cli_env(dir.path(), &[("RTSQL_KEY", "pw")], &["new", "app2"]);
    assert_eq!(out.code, Some(0), "new via env key failed: {}", out.stderr);
    let out = run_cli_env(
        dir.path(),
        &[("RTSQL_KEY", "pw")],
        &["app2", "CREATE TABLE t (id INT PRIMARY KEY)"],
    );
    assert_eq!(
        out.code,
        Some(0),
        "create via env key failed: {}",
        out.stderr
    );
    let out = run_cli_env(
        dir.path(),
        &[("RTSQL_KEY", "pw")],
        &["app2", "INSERT INTO t VALUES (1)"],
    );
    assert_eq!(
        out.code,
        Some(0),
        "insert via env key failed: {}",
        out.stderr
    );
    let out = run_cli_env(
        dir.path(),
        &[("RTSQL_KEY", "pw")],
        &["app2", "SELECT * FROM t"],
    );
    assert_eq!(
        out.code,
        Some(0),
        "select via env key failed: {}",
        out.stderr
    );
}

/// (3) `--key` 显式 flag 覆盖 `RTSQL_KEY`（clap 原生优先级）
#[test]
fn key_flag_overrides_env() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "--key", "pw", "app3"]);
    assert_eq!(out.code, Some(0), "new failed: {}", out.stderr);
    let out = run_cli_env(
        dir.path(),
        &[("RTSQL_KEY", "wrong")],
        &["--key", "pw", "app3", "SELECT 1"],
    );
    assert_eq!(out.code, Some(0), "--key must override env: {}", out.stderr);
}

/// (4) 错误密钥打开加密库：exit 5 且 stderr 含 `invalid key`
#[test]
fn key_wrong_key_exit_5() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "--key", "pw", "app4"]);
    assert_eq!(out.code, Some(0), "new failed: {}", out.stderr);
    let out = run_cli(dir.path(), &["--key", "wrong", "app4", "SELECT 1"]);
    assert_eq!(
        out.code,
        Some(5),
        "wrong key must exit 5: {} / {}",
        out.stdout,
        out.stderr
    );
    assert!(out.stderr.contains("invalid key"), "stderr: {}", out.stderr);
    assert!(
        out.stderr.contains("decryption failed"),
        "stderr: {}",
        out.stderr
    );
}

/// 篡改密封 WAL 帧后查询：退出码 1，stderr 含 `authentication failed`
#[test]
fn key_tampered_sealed_wal_exit_1() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "--key", "pw", "sealed"]);
    assert_eq!(out.code, Some(0), "new failed: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &[
            "--key",
            "pw",
            "sealed",
            "CREATE TABLE t (id INT PRIMARY KEY, note STRING)",
        ],
    );
    assert_eq!(out.code, Some(0), "create failed: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &[
            "--key",
            "pw",
            "sealed",
            "INSERT INTO t VALUES (1, 'sidecar-secret-row')",
        ],
    );
    assert_eq!(out.code, Some(0), "insert failed: {}", out.stderr);

    let wal_path = dir.path().join("db/sealed.wal");
    let mut wal = fs::read(&wal_path).expect("sealed wal exists");
    assert_eq!(
        wal.first().copied(),
        Some(0xE1),
        "expected a sealed frame at the start of the wal"
    );
    let last = wal.len() - 1;
    wal[last] ^= 0x01;
    fs::write(&wal_path, wal).unwrap();

    let out = run_cli(
        dir.path(),
        &["--key", "pw", "sealed", "SELECT note FROM t"],
    );
    assert_eq!(
        out.code,
        Some(1),
        "tampered sealed wal must exit 1: {} / {}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("authentication failed"),
        "stderr: {}",
        out.stderr
    );
}

/// 篡改密封 checkpoint 位点后查询：退出码 1，stderr 含 `authentication failed`
#[test]
fn key_tampered_sealed_checkpoint_exit_1() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "--key", "pw", "site"]);
    assert_eq!(out.code, Some(0), "new failed: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &[
            "--key",
            "pw",
            "site",
            "CREATE TABLE t (id INT PRIMARY KEY, note STRING)",
        ],
    );
    assert_eq!(out.code, Some(0), "create failed: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &[
            "--key",
            "pw",
            "site",
            "INSERT INTO t VALUES (1, 'sidecar-secret-row')",
        ],
    );
    assert_eq!(out.code, Some(0), "insert failed: {}", out.stderr);

    let checkpoint_path = dir.path().join("db/site.checkpoint");
    let mut site = fs::read(&checkpoint_path).expect("sealed checkpoint exists");
    assert_eq!(site.len(), 88, "sealed checkpoint site is 88 bytes");
    assert_eq!(&site[..4], b"RTs1", "do not flip the magic");
    let last = site.len() - 1;
    site[last] ^= 0x01;
    fs::write(&checkpoint_path, site).unwrap();

    let out = run_cli(dir.path(), &["--key", "pw", "site", "SELECT note FROM t"]);
    assert_eq!(
        out.code,
        Some(1),
        "tampered sealed checkpoint must exit 1: {} / {}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("authentication failed"),
        "stderr: {}",
        out.stderr
    );
}

/// (5) 加密库无钥打开：exit 5 且消息点名 `--key`
#[test]
fn key_missing_exit_5_names_flag() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "--key", "pw", "app5"]);
    assert_eq!(out.code, Some(0), "new failed: {}", out.stderr);
    let keys = dir.path().join("keys");
    match fs::remove_dir_all(&keys) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => panic!("remove keys: {err}"),
    }
    let out = run_cli(dir.path(), &["app5", "SELECT 1"]);
    assert_eq!(out.code, Some(5), "missing key must exit 5: {}", out.stderr);
    assert!(
        out.stderr.contains("--key"),
        "stderr must name --key: {}",
        out.stderr
    );
    assert!(
        out.stderr.contains("--password-file"),
        "stderr must name --password-file: {}",
        out.stderr
    );
}

/// 口令打开后，900 秒内同一规范路径可以不带口令打开。缓存不含密码。
#[test]
fn key_cache_second_open_without_password() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{SystemTime, UNIX_EPOCH};

    let dir = fixture();
    let password = "cache-marker-password-0123456789abcdef";
    let out = run_cli(dir.path(), &["new", "--key", password, "app"]);
    assert_eq!(out.code, Some(0), "new failed: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &[
            "--key",
            password,
            "app",
            "CREATE TABLE t (id INT PRIMARY KEY, note STRING)",
        ],
    );
    assert_eq!(out.code, Some(0), "create failed: {}", out.stderr);

    let t0 = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let out = run_cli(
        dir.path(),
        &[
            "--key",
            password,
            "app",
            "INSERT INTO t VALUES (1, 'cache-row-marker')",
        ],
    );
    let t1 = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert_eq!(out.code, Some(0), "insert failed: {}", out.stderr);

    let out = run_cli(dir.path(), &["app", "SELECT note FROM t"]);
    assert_eq!(
        out.code,
        Some(0),
        "passwordless select failed: {}",
        out.stderr
    );
    assert!(
        out.stdout.contains("cache-row-marker"),
        "stdout: {}",
        out.stdout
    );

    let keys = dir.path().join("keys");
    let mut files = fs::read_dir(&keys)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_file())
        .collect::<Vec<_>>();
    files.sort();
    assert_eq!(files.len(), 1, "expected one cache file, got {files:?}");
    let cache = fs::read(&files[0]).unwrap();
    assert_eq!(cache.len(), 77);
    assert_eq!(&cache[..4], b"RTk1");
    assert_eq!(cache[4], 1);
    let db = fs::read(dir.path().join("db/app.db")).unwrap();
    assert_eq!(&cache[5..37], &db[20..52]);
    assert!(
        !cache.windows(password.len()).any(|window| window == password.as_bytes()),
        "cache must not contain the password"
    );
    assert_eq!(
        fs::metadata(&keys).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&files[0]).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let expires_at = u64::from_le_bytes(cache[69..77].try_into().unwrap());
    assert!(
        t0 + 900 <= expires_at && expires_at <= t1 + 900,
        "expires_at {expires_at} not in [{}, {}]",
        t0 + 900,
        t1 + 900
    );
}

fn create_encrypted_note(dir: &Path, name: &str, note: &str) {
    let out = run_cli(dir, &["new", "--key", "pw", name]);
    assert_eq!(out.code, Some(0), "new {name} failed: {}", out.stderr);
    let out = run_cli(
        dir,
        &[
            "--key",
            "pw",
            name,
            "CREATE TABLE t (id INT PRIMARY KEY, note STRING)",
        ],
    );
    assert_eq!(out.code, Some(0), "create {name} failed: {}", out.stderr);
    let sql = format!("INSERT INTO t VALUES (1, '{note}')");
    let out = run_cli(dir, &["--key", "pw", name, &sql]);
    assert_eq!(out.code, Some(0), "insert {name} failed: {}", out.stderr);
}

fn cache_file_paths(dir: &Path) -> Vec<std::path::PathBuf> {
    let keys = dir.join("keys");
    if !keys.is_dir() {
        return Vec::new();
    }
    let mut files = fs::read_dir(&keys)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_file())
        .collect::<Vec<_>>();
    files.sort();
    files
}

fn read_only_cache(dir: &Path) -> (std::path::PathBuf, Vec<u8>) {
    let files = cache_file_paths(dir);
    assert_eq!(files.len(), 1, "expected one cache file, got {files:?}");
    let bytes = fs::read(&files[0]).unwrap();
    (files[0].clone(), bytes)
}

fn cache_name_for(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    fs::canonicalize(path)
        .unwrap()
        .as_os_str()
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn run_cli_without_home(dir: &Path, args: &[&str]) -> CliOutput {
    let child = Command::new(env!("CARGO_BIN_EXE_rtsql"))
        .args(args)
        .current_dir(dir)
        .env_remove("RTSQL_HOME")
        .env_remove("HOME")
        .env_remove("RTSQL_KEY")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rtsql without home");
    wait_cli(child)
}

#[test]
fn key_cache_hit_does_not_extend_expiry() {
    let dir = fixture();
    create_encrypted_note(dir.path(), "app", "kept");
    let (_, before) = read_only_cache(dir.path());
    let out = run_cli(dir.path(), &["app", "SELECT note FROM t"]);
    assert_eq!(out.code, Some(0), "passwordless select failed: {}", out.stderr);
    let (_, after) = read_only_cache(dir.path());
    assert_eq!(&before[69..77], &after[69..77]);
}

#[test]
fn key_cache_expired_exit_5() {
    let dir = fixture();
    create_encrypted_note(dir.path(), "app", "later");
    let (path, mut bytes) = read_only_cache(dir.path());
    bytes[69..77].copy_from_slice(&0u64.to_le_bytes());
    fs::write(&path, &bytes).unwrap();

    let out = run_cli(dir.path(), &["app", "SELECT note FROM t"]);
    assert_eq!(out.code, Some(5), "expired cache must exit 5: {}", out.stderr);
    assert!(out.stderr.contains("key cache expired"), "stderr: {}", out.stderr);
    assert!(out.stderr.contains("--key"), "stderr: {}", out.stderr);
    assert!(
        out.stderr.contains("--password-file"),
        "stderr: {}",
        out.stderr
    );
    assert!(out.stderr.contains("RTSQL_KEY"), "stderr: {}", out.stderr);
    assert_eq!(out.stderr.matches("invalid key:").count(), 1, "stderr: {}", out.stderr);

    let out = run_cli(dir.path(), &["--key", "pw", "app", "SELECT note FROM t"]);
    assert_eq!(out.code, Some(0), "password reopen failed: {}", out.stderr);
    let (_, refreshed) = read_only_cache(dir.path());
    let expires_at = u64::from_le_bytes(refreshed[69..77].try_into().unwrap());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert!(expires_at > now, "expires_at {expires_at} now {now}");
}

#[test]
fn key_cache_copy_is_new_path() {
    let dir = fixture();
    create_encrypted_note(dir.path(), "app", "original-row");
    let src = dir.path().join("db/app.db");
    let dst = dir.path().join("copied.db");
    fs::copy(&src, &dst).unwrap();
    assert!(!dir.path().join("copied.wal").exists());
    assert!(!dir.path().join("copied.checkpoint").exists());

    let copied = run_cli(dir.path(), &[dst.to_str().unwrap(), "SELECT note FROM t"]);
    assert_eq!(copied.code, Some(5), "copied path stderr: {}", copied.stderr);
    assert!(copied.stderr.contains("invalid key"), "stderr: {}", copied.stderr);
    assert!(
        !copied.stderr.contains("decryption failed"),
        "stderr: {}",
        copied.stderr
    );

    let original = run_cli(dir.path(), &["app", "SELECT note FROM t"]);
    assert_eq!(
        original.code,
        Some(0),
        "original path failed: {}",
        original.stderr
    );
}

#[test]
fn key_cache_salt_mismatch_same_as_missing() {
    let dir = fixture();
    create_encrypted_note(dir.path(), "app", "first-salt");
    create_encrypted_note(dir.path(), "other", "second-salt");
    let app = dir.path().join("db/app.db");
    let other = dir.path().join("db/other.db");
    fs::remove_file(app.with_extension("wal")).ok();
    fs::remove_file(app.with_extension("checkpoint")).ok();
    fs::copy(&other, &app).unwrap();

    let out = run_cli(dir.path(), &["app", "SELECT note FROM t"]);
    assert_eq!(out.code, Some(5), "stderr: {}", out.stderr);
    assert!(out.stderr.contains("invalid key"), "stderr: {}", out.stderr);
    assert!(
        out.stderr.contains("database is encrypted"),
        "stderr: {}",
        out.stderr
    );
    assert!(
        !out.stderr.contains("decryption failed"),
        "stderr: {}",
        out.stderr
    );
    assert!(
        !out.stderr.contains("key cache expired"),
        "stderr: {}",
        out.stderr
    );
}

#[test]
fn key_cache_auth_failure_not_rewritten_as_expired() {
    let dir = fixture();
    create_encrypted_note(dir.path(), "app", "sealed");
    let (path, mut bytes) = read_only_cache(dir.path());
    bytes[37] ^= 0xff;
    fs::write(&path, &bytes).unwrap();

    let out = run_cli(dir.path(), &["app", "SELECT note FROM t"]);
    assert_eq!(out.code, Some(5), "stderr: {}", out.stderr);
    assert!(
        out.stderr.contains("decryption failed"),
        "stderr: {}",
        out.stderr
    );
    assert!(
        !out.stderr.contains("key cache expired"),
        "stderr: {}",
        out.stderr
    );
}

#[test]
fn key_cache_wrong_password_file_keeps_expiry() {
    let dir = fixture();
    create_encrypted_note(dir.path(), "app", "kept");
    let (_, before) = read_only_cache(dir.path());
    fs::write(dir.path().join("password.txt"), "wrong").unwrap();
    let out = run_cli(
        dir.path(),
        &[
            "--password-file",
            "password.txt",
            "app",
            "SELECT note FROM t",
        ],
    );
    assert_eq!(out.code, Some(5), "stderr: {}", out.stderr);
    let (_, after) = read_only_cache(dir.path());
    assert_eq!(&before[69..77], &after[69..77]);
}

#[test]
fn key_cache_write_failure_keeps_open() {
    let dir = fixture();
    let keys = dir.path().join("keys");
    fs::write(&keys, b"occupied").unwrap();
    create_encrypted_note(dir.path(), "app", "still-open");
    let out = run_cli(dir.path(), &["--key", "pw", "app", "SELECT note FROM t"]);
    assert_eq!(out.code, Some(0), "select failed: {}", out.stderr);
    assert!(
        out.stdout.contains("still-open"),
        "stdout: {}",
        out.stdout
    );
    assert!(out.stderr.contains("key cache"), "stderr: {}", out.stderr);
    assert!(keys.is_file(), "placeholder file must remain");
    assert_eq!(fs::read(&keys).unwrap(), b"occupied");
}

#[test]
fn key_cache_plaintext_and_memory_create_none() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "plain"]);
    assert_eq!(out.code, Some(0), "plain new failed: {}", out.stderr);
    let out = run_cli(dir.path(), &["plain", "SELECT 1"]);
    assert_eq!(out.code, Some(0), "plain select failed: {}", out.stderr);
    assert!(
        cache_file_paths(dir.path()).is_empty(),
        "plaintext must not create a cache file"
    );

    let out = run_cli(dir.path(), &[":memory:", "SELECT 1"]);
    assert_eq!(out.code, Some(0), "memory select failed: {}", out.stderr);
    assert!(
        !dir.path().join("keys").exists(),
        "memory must not create keys/"
    );
}

#[test]
fn key_cache_lock_is_exit_4() {
    let dir = fixture();
    create_encrypted_note(dir.path(), "app", "locked");
    let db = dir.path().join("db/app.db");
    let holder = fs::File::open(&db).unwrap();
    holder.try_lock().expect("test process acquires flock");

    let out = run_cli_env(
        dir.path(),
        &[("RTSQL_BUSY_TIMEOUT", "0")],
        &["app", "SELECT note FROM t"],
    );
    assert_eq!(out.code, Some(4), "valid cache stderr: {}", out.stderr);
    assert!(
        out.stderr.contains("database is locked"),
        "stderr: {}",
        out.stderr
    );
    assert!(
        !out.stderr.contains("key cache expired"),
        "stderr: {}",
        out.stderr
    );
    let (path, mut bytes) = read_only_cache(dir.path());

    bytes[69..77].copy_from_slice(&0u64.to_le_bytes());
    fs::write(&path, &bytes).unwrap();
    let out = run_cli_env(
        dir.path(),
        &[("RTSQL_BUSY_TIMEOUT", "0")],
        &["app", "SELECT note FROM t"],
    );
    assert_eq!(out.code, Some(4), "expired cache stderr: {}", out.stderr);
    assert!(
        out.stderr.contains("database is locked"),
        "stderr: {}",
        out.stderr
    );
    assert!(
        !out.stderr.contains("key cache expired"),
        "stderr: {}",
        out.stderr
    );
    assert!(path.is_file(), "cache file must remain");
}

#[test]
fn key_cache_readonly_open_without_password() {
    let dir = fixture();
    create_encrypted_note(dir.path(), "app", "readonly-row");
    let out = run_cli(
        dir.path(),
        &["--readonly", "app", "SELECT note FROM t"],
    );
    assert_eq!(out.code, Some(0), "readonly failed: {}", out.stderr);
    assert!(
        out.stdout.contains("readonly-row"),
        "stdout: {}",
        out.stdout
    );
}

#[test]
fn key_cache_attach_uses_own_cache() {
    let dir = fixture();
    create_encrypted_note(dir.path(), "app", "main-note");
    create_encrypted_note(dir.path(), "aux", "aux-note");
    let sql = "SELECT note FROM t; ATTACH 'aux' AS aux; SELECT note FROM aux.t";
    let out = run_cli(dir.path(), &["app", sql]);
    assert_eq!(out.code, Some(0), "attach failed: {}", out.stderr);
    assert!(out.stdout.contains("main-note"), "stdout: {}", out.stdout);
    assert!(out.stdout.contains("aux-note"), "stdout: {}", out.stdout);

    let aux_cache = dir.path().join("keys").join(cache_name_for(&dir.path().join("db/aux.db")));
    fs::remove_file(&aux_cache).unwrap();
    let out = run_cli(dir.path(), &["app", sql]);
    assert_eq!(out.code, Some(5), "missing aux cache stderr: {}", out.stderr);
    assert!(out.stderr.contains("invalid key"), "stderr: {}", out.stderr);
    assert!(
        !out.stderr.contains("decryption failed"),
        "stderr: {}",
        out.stderr
    );
}

#[test]
fn key_cache_symlink_shares_canonical_entry() {
    let dir = fixture();
    create_encrypted_note(dir.path(), "app", "linked-row");
    let db = dir.path().join("db/app.db");
    let link = dir.path().join("via-link.db");
    std::os::unix::fs::symlink(&db, &link).unwrap();
    let out = run_cli(dir.path(), &[link.to_str().unwrap(), "SELECT note FROM t"]);
    assert_eq!(out.code, Some(0), "symlink open failed: {}", out.stderr);
    assert_eq!(cache_file_paths(dir.path()).len(), 1);
}

#[test]
fn key_cache_long_name_warns_and_opens() {
    let dir = fixture();
    let db = dir.path().join("p".repeat(140));
    let path = db.to_str().unwrap();
    let out = run_cli(dir.path(), &["new", "--key", "pw", path]);
    assert_eq!(out.code, Some(0), "new failed: {}", out.stderr);
    let canonical = fs::canonicalize(&db).unwrap();
    assert!(
        canonical.as_os_str().len() > 127,
        "canonical path is only {} bytes",
        canonical.as_os_str().len()
    );
    assert!(out.stderr.contains("key cache"), "stderr: {}", out.stderr);
    assert!(
        cache_file_paths(dir.path()).is_empty(),
        "long name must not create a cache file"
    );
}

#[test]
fn key_cache_home_missing_warns_on_path_open() {
    let dir = fixture();
    create_encrypted_note(dir.path(), "app", "home-row");
    let db = fs::canonicalize(dir.path().join("db/app.db")).unwrap();
    let out = run_cli_without_home(
        dir.path(),
        &["--key", "pw", db.to_str().unwrap(), "SELECT note FROM t"],
    );
    assert_eq!(out.code, Some(0), "path open failed: {}", out.stderr);
    assert!(out.stdout.contains("home-row"), "stdout: {}", out.stdout);
    assert!(out.stderr.contains("key cache"), "stderr: {}", out.stderr);
}

#[test]
fn key_cache_unreadable_warns() {
    let dir = fixture();
    create_encrypted_note(dir.path(), "app", "hidden");
    let (path, _) = read_only_cache(dir.path());
    fs::write(&path, b"not-a-key-cache").unwrap();
    let out = run_cli(dir.path(), &["app", "SELECT note FROM t"]);
    assert_eq!(out.code, Some(5), "stderr: {}", out.stderr);
    assert!(out.stderr.contains("key cache"), "stderr: {}", out.stderr);
    assert!(out.stderr.contains("invalid key"), "stderr: {}", out.stderr);
    assert!(
        !out.stderr.contains("decryption failed"),
        "stderr: {}",
        out.stderr
    );
    assert!(
        !out.stderr.contains("key cache expired"),
        "stderr: {}",
        out.stderr
    );
}

fn status_field(stdout: &str, column: &str) -> serde_json::Value {
    let parsed: serde_json::Value = serde_json::from_str(stdout.trim())
        .unwrap_or_else(|err| panic!("status stdout is not JSON: {err}: {stdout:?}"));
    let columns = parsed["columns"]
        .as_array()
        .unwrap_or_else(|| panic!("status stdout has no columns: {stdout:?}"));
    let index = columns
        .iter()
        .position(|name| name == column)
        .unwrap_or_else(|| panic!("status column {column} missing: {stdout:?}"));
    parsed["rows"][0][index].clone()
}

fn cache_bytes_hidden(stdout: &str, cache: &[u8]) -> bool {
    !stdout.as_bytes().windows(32).any(|window| window == &cache[37..69])
}

/// `key set` 写入可打开的缓存，`status` 不露出秘密，`remove` 两次都是退出码 0。
#[test]
fn key_set_status_remove() {
    let dir = fixture();
    let password = "cache-marker-password-0123456789abcdef";
    let out = run_cli(dir.path(), &["new", "--key", password, "app"]);
    assert_eq!(out.code, Some(0), "new failed: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &[
            "--key",
            password,
            "app",
            "CREATE TABLE t (id INT PRIMARY KEY, note STRING)",
        ],
    );
    assert_eq!(out.code, Some(0), "create failed: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &[
            "--key",
            password,
            "app",
            "INSERT INTO t VALUES (1, 'cache-row-marker')",
        ],
    );
    assert_eq!(out.code, Some(0), "insert failed: {}", out.stderr);

    let (stale_cache, _) = read_only_cache(dir.path());
    fs::remove_file(&stale_cache).unwrap();

    let t0 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let out = run_cli(dir.path(), &["--key", password, "key", "set", "app"]);
    let t1 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert_eq!(out.code, Some(0), "key set failed: {}", out.stderr);
    assert_eq!(out.stdout, "", "key set stdout must be empty: {:?}", out.stdout);

    let (cache_path, cache) = read_only_cache(dir.path());
    let out = run_cli(dir.path(), &["key", "status", "app"]);
    assert_eq!(out.code, Some(0), "key status failed: {}", out.stderr);
    assert_eq!(status_field(&out.stdout, "state").as_str(), Some("active"));
    assert_eq!(status_field(&out.stdout, "salt_match").as_str(), Some("yes"));
    let expires_at = status_field(&out.stdout, "expires_at")
        .as_u64()
        .expect("expires_at number");
    assert!(
        t0 + 900 <= expires_at && expires_at <= t1 + 900,
        "expires_at {expires_at} not in [{}, {}]",
        t0 + 900,
        t1 + 900
    );
    assert!(
        !out.stdout.contains(password),
        "status leaked the password: {}",
        out.stdout
    );
    assert!(
        cache_bytes_hidden(&out.stdout, &cache),
        "status leaked the derived key"
    );

    let out = run_cli(dir.path(), &["app", "SELECT note FROM t"]);
    assert_eq!(
        out.code,
        Some(0),
        "passwordless select failed: {}",
        out.stderr
    );
    assert!(
        out.stdout.contains("cache-row-marker"),
        "stdout: {}",
        out.stdout
    );

    let db = dir.path().join("db/app.db");
    let out = run_cli(dir.path(), &["key", "remove", "app"]);
    assert_eq!(out.code, Some(0), "key remove failed: {}", out.stderr);
    assert!(out.stdout.contains("removed"), "stdout: {}", out.stdout);
    assert!(
        out.stdout.contains(&cache_path.display().to_string()),
        "stdout: {}",
        out.stdout
    );
    assert!(db.exists(), "remove must keep the database file");
    assert!(!cache_path.exists(), "remove must delete the cache file");

    let out = run_cli(dir.path(), &["app", "SELECT note FROM t"]);
    assert_eq!(
        out.code,
        Some(5),
        "select after remove must exit 5: {}",
        out.stderr
    );

    let out = run_cli(dir.path(), &["key", "remove", "app"]);
    assert_eq!(out.code, Some(0), "second remove failed: {}", out.stderr);
    assert!(out.stdout.contains("absent"), "stdout: {}", out.stdout);
    assert!(db.exists(), "second remove must keep the database file");
}

/// 错误口令和明文库都不改缓存。
#[test]
fn key_set_wrong_or_plaintext_leaves_cache() {
    let dir = fixture();
    create_encrypted_note(dir.path(), "app", "kept");
    let (path, before) = read_only_cache(dir.path());

    let out = run_cli(dir.path(), &["--key", "wrong", "key", "set", "app"]);
    assert_eq!(out.code, Some(5), "wrong key stderr: {}", out.stderr);
    assert!(
        out.stderr.contains("decryption failed"),
        "stderr: {}",
        out.stderr
    );
    assert_eq!(fs::read(&path).unwrap(), before);

    let out = run_cli(dir.path(), &["new", "plain"]);
    assert_eq!(out.code, Some(0), "plain new failed: {}", out.stderr);
    let plain = dir.path().join("db/plain.db");
    let plain_cache = dir.path().join("keys").join(cache_name_for(&plain));

    let out = run_cli(dir.path(), &["--key", "pw", "key", "set", "plain"]);
    assert_eq!(out.code, Some(5), "plaintext with key stderr: {}", out.stderr);
    assert!(
        out.stderr.contains("database is not encrypted"),
        "stderr: {}",
        out.stderr
    );
    assert!(!plain_cache.exists(), "plaintext with key must not write a cache");

    let out = run_cli(dir.path(), &["key", "set", "plain"]);
    assert_eq!(out.code, Some(5), "plaintext without key stderr: {}", out.stderr);
    assert!(
        out.stderr.contains("database is not encrypted"),
        "stderr: {}",
        out.stderr
    );
    assert!(
        !plain_cache.exists(),
        "plaintext without key must not write a cache"
    );
}

/// `key set` 不把已有缓存当作口令。
#[test]
fn key_set_ignores_existing_cache() {
    let dir = fixture();
    create_encrypted_note(dir.path(), "app", "kept");
    let (path, before) = read_only_cache(dir.path());

    let out = run_cli(dir.path(), &["key", "set", "app"]);
    assert_eq!(out.code, Some(5), "stderr: {}", out.stderr);
    assert!(
        out.stderr.contains("database is encrypted"),
        "stderr: {}",
        out.stderr
    );
    assert_eq!(&fs::read(&path).unwrap()[69..77], &before[69..77]);
}

/// 过期、缺失，以及库文件不存在时盐为 unknown。
#[test]
fn key_status_expired_absent_and_missing_db() {
    use std::os::unix::ffi::OsStrExt;

    let dir = fixture();
    create_encrypted_note(dir.path(), "app", "row");
    let (path, mut bytes) = read_only_cache(dir.path());
    let expired_at: u64 = 42;
    bytes[69..77].copy_from_slice(&expired_at.to_le_bytes());
    fs::write(&path, &bytes).unwrap();

    let out = run_cli(dir.path(), &["key", "status", "app"]);
    assert_eq!(out.code, Some(0), "expired status stderr: {}", out.stderr);
    assert_eq!(status_field(&out.stdout, "state").as_str(), Some("expired"));
    assert_eq!(
        status_field(&out.stdout, "expires_at"),
        serde_json::json!(expired_at)
    );

    let out = run_cli(dir.path(), &["new", "plain"]);
    assert_eq!(out.code, Some(0), "plain new failed: {}", out.stderr);
    let out = run_cli(dir.path(), &["key", "status", "plain"]);
    assert_eq!(out.code, Some(0), "absent status stderr: {}", out.stderr);
    assert_eq!(status_field(&out.stdout, "state").as_str(), Some("absent"));
    assert!(status_field(&out.stdout, "expires_at").is_null());

    let resolved = dir.path().join("db/notyet.db");
    assert!(!resolved.exists(), "missing db must not be created by setup");
    let name: String = resolved
        .as_os_str()
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let mut record = vec![0u8; 77];
    record[..4].copy_from_slice(b"RTk1");
    record[4] = 1;
    record[5..37].fill(0x11);
    record[37..69].fill(0x22);
    record[69..77].copy_from_slice(&(now + 900).to_le_bytes());
    fs::write(dir.path().join("keys").join(name), &record).unwrap();

    let out = run_cli(dir.path(), &["key", "status", "notyet"]);
    assert_eq!(out.code, Some(0), "missing db status stderr: {}", out.stderr);
    assert_eq!(status_field(&out.stdout, "state").as_str(), Some("active"));
    assert_eq!(
        status_field(&out.stdout, "salt_match").as_str(),
        Some("unknown")
    );
}

/// 盐不同的状态是 salt-mismatch，输出不含密码和派生密钥。
#[test]
fn key_status_salt_mismatch() {
    let dir = fixture();
    create_encrypted_note(dir.path(), "app", "first-salt");
    create_encrypted_note(dir.path(), "other", "second-salt");
    let app = dir.path().join("db/app.db");
    let other = dir.path().join("db/other.db");
    let app_cache = dir.path().join("keys").join(cache_name_for(&app));
    let cache = fs::read(&app_cache).unwrap();
    fs::remove_file(app.with_extension("wal")).ok();
    fs::remove_file(app.with_extension("checkpoint")).ok();
    fs::copy(&other, &app).unwrap();

    let out = run_cli(dir.path(), &["key", "status", "app"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(
        status_field(&out.stdout, "state").as_str(),
        Some("salt-mismatch")
    );
    assert_eq!(status_field(&out.stdout, "salt_match").as_str(), Some("no"));
    assert!(!out.stdout.contains("pw"), "status leaked the password: {}", out.stdout);
    assert!(
        cache_bytes_hidden(&out.stdout, &cache),
        "status leaked the derived key"
    );
}

/// 坏缓存文件的状态是 unreadable，退出码仍是 0。
#[test]
fn key_status_unreadable() {
    let dir = fixture();
    create_encrypted_note(dir.path(), "app", "row");
    let (path, _) = read_only_cache(dir.path());
    fs::write(&path, b"not-a-key-cache").unwrap();

    let out = run_cli(dir.path(), &["key", "status", "app"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(
        status_field(&out.stdout, "state").as_str(),
        Some("unreadable")
    );
}

/// 缓存目录被普通文件占住时，`key set` 退出码 1，库文件和占位字节都留着。
#[test]
fn key_set_write_failure_exit_1() {
    let dir = fixture();
    create_encrypted_note(dir.path(), "app", "row");
    let keys = dir.path().join("keys");
    fs::remove_dir_all(&keys).unwrap();
    fs::write(&keys, b"occupied").unwrap();
    let db = dir.path().join("db/app.db");

    let out = run_cli(dir.path(), &["--key", "pw", "key", "set", "app"]);
    assert_eq!(out.code, Some(1), "stderr: {}", out.stderr);
    assert!(db.exists(), "database file must remain");
    assert_eq!(fs::read(&keys).unwrap(), b"occupied");
}

/// 锁冲突时 `key set` 退出码 4，到期时间不变。
#[test]
fn key_set_lock_is_exit_4() {
    let dir = fixture();
    create_encrypted_note(dir.path(), "app", "locked");
    let (path, before) = read_only_cache(dir.path());
    let db = dir.path().join("db/app.db");
    let holder = fs::File::open(&db).unwrap();
    holder.try_lock().expect("test process acquires flock");

    let out = run_cli_env(
        dir.path(),
        &[("RTSQL_BUSY_TIMEOUT", "0")],
        &["--key", "pw", "key", "set", "app"],
    );
    assert_eq!(out.code, Some(4), "stderr: {}", out.stderr);
    assert!(
        out.stderr.contains("database is locked"),
        "stderr: {}",
        out.stderr
    );
    assert_eq!(&fs::read(&path).unwrap()[69..77], &before[69..77]);
}

/// 含 `/` 的库在没有 HOME 时，三个子命令退出码 1；错误口令仍先是退出码 5。
#[test]
fn key_commands_home_missing_exit_1() {
    let dir = fixture();
    create_encrypted_note(dir.path(), "app", "row");
    let db = fs::canonicalize(dir.path().join("db/app.db")).unwrap();
    let path = db.to_str().unwrap();

    let status = run_cli_without_home(dir.path(), &["key", "status", path]);
    assert_eq!(status.code, Some(1), "status stderr: {}", status.stderr);
    assert!(
        status.stderr.contains("neither RTSQL_HOME nor HOME is set"),
        "stderr: {}",
        status.stderr
    );

    let remove = run_cli_without_home(dir.path(), &["key", "remove", path]);
    assert_eq!(remove.code, Some(1), "remove stderr: {}", remove.stderr);
    assert!(
        remove.stderr.contains("neither RTSQL_HOME nor HOME is set"),
        "stderr: {}",
        remove.stderr
    );

    let set = run_cli_without_home(dir.path(), &["--key", "pw", "key", "set", path]);
    assert_eq!(set.code, Some(1), "set stderr: {}", set.stderr);
    assert!(
        set.stderr.contains("neither RTSQL_HOME nor HOME is set"),
        "stderr: {}",
        set.stderr
    );

    let wrong = run_cli_without_home(dir.path(), &["--key", "wrong", "key", "set", path]);
    assert_eq!(wrong.code, Some(5), "wrong key stderr: {}", wrong.stderr);
}

/// 规范路径超过 127 个操作系统字节时，三个子命令退出码 1，不留下缓存文件。
#[test]
fn key_commands_long_name_exit_1() {
    let dir = fixture();
    let db = dir.path().join("p".repeat(140));
    let path = db.to_str().unwrap();
    let out = run_cli(dir.path(), &["new", "--key", "pw", path]);
    assert_eq!(out.code, Some(0), "new failed: {}", out.stderr);
    let canonical = fs::canonicalize(&db).unwrap();
    assert!(
        canonical.as_os_str().len() > 127,
        "canonical path is only {} bytes",
        canonical.as_os_str().len()
    );

    let set = run_cli(dir.path(), &["--key", "pw", "key", "set", path]);
    assert_eq!(set.code, Some(1), "set stderr: {}", set.stderr);
    assert!(
        set.stderr.contains("cache name is too long"),
        "stderr: {}",
        set.stderr
    );

    let status = run_cli(dir.path(), &["key", "status", path]);
    assert_eq!(status.code, Some(1), "status stderr: {}", status.stderr);
    assert!(
        status.stderr.contains("cache name is too long"),
        "stderr: {}",
        status.stderr
    );

    let remove = run_cli(dir.path(), &["key", "remove", path]);
    assert_eq!(remove.code, Some(1), "remove stderr: {}", remove.stderr);
    assert!(
        remove.stderr.contains("cache name is too long"),
        "stderr: {}",
        remove.stderr
    );

    assert!(
        cache_file_paths(dir.path()).is_empty(),
        "long name must not create a cache file"
    );
    assert!(db.exists(), "database file must remain");
}

/// `:memory:` 仍由生命周期守卫拒绝，三个子命令都不创建 `keys/`。
#[test]
fn key_commands_reject_memory() {
    let dir = fixture();
    for args in [
        &["key", "set", ":memory:"][..],
        &["key", "status", ":memory:"],
        &["key", "remove", ":memory:"],
    ] {
        let out = run_cli(dir.path(), args);
        assert_eq!(
            out.code,
            Some(2),
            "args {args:?} stdout: {:?} stderr: {:?}",
            out.stdout,
            out.stderr
        );
        assert!(
            out.stderr.contains(":memory:"),
            "args {args:?} stderr: {}",
            out.stderr
        );
    }
    assert!(!dir.path().join("keys").exists(), "memory must not create keys/");
}

/// (6) 明文库带钥打开：exit 5（明密互斥）
#[test]
fn key_on_plaintext_exit_5() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "plain"]);
    assert_eq!(out.code, Some(0), "plain new failed: {}", out.stderr);
    let out = run_cli(dir.path(), &["--key", "pw", "plain", "SELECT 1"]);
    assert_eq!(
        out.code,
        Some(5),
        "plaintext with key must exit 5: {}",
        out.stderr
    );
    assert!(out.stderr.contains("invalid key"), "stderr: {}", out.stderr);
}

/// (7) 空密钥（flag 或 env）：exit 2（开库前拒绝）
#[test]
fn key_empty_exit_2() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "--key", "", "app7"]);
    assert_eq!(out.code, Some(2), "empty --key must exit 2: {}", out.stderr);
    let out = run_cli_env(dir.path(), &[("RTSQL_KEY", "")], &["app7", "SELECT 1"]);
    assert_eq!(
        out.code,
        Some(2),
        "empty env key must exit 2: {}",
        out.stderr
    );
}

/// 密码文件打开加密库：SELECT、schema、checkpoint 都成功，且 --help 点名新通道。
#[test]
fn key_password_file_opens_encrypted_database() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "--key", "pw", "app"]);
    assert_eq!(out.code, Some(0), "new --key failed: {}", out.stderr);
    fs::write(dir.path().join("password.txt"), "pw\n").unwrap();

    let out = run_cli(
        dir.path(),
        &["--password-file", "password.txt", "app", "SELECT 1"],
    );
    assert_eq!(
        out.code,
        Some(0),
        "password-file select failed: {}",
        out.stderr
    );
    let out = run_cli(
        dir.path(),
        &["--password-file", "password.txt", "schema", "app"],
    );
    assert_eq!(
        out.code,
        Some(0),
        "password-file schema failed: {}",
        out.stderr
    );
    let out = run_cli(
        dir.path(),
        &["--password-file", "password.txt", "checkpoint", "app"],
    );
    assert_eq!(
        out.code,
        Some(0),
        "password-file checkpoint failed: {}",
        out.stderr
    );

    let out = run_cli(dir.path(), &["--help"]);
    assert_eq!(out.code, Some(0), "help failed: {}", out.stderr);
    assert!(
        out.stdout.contains("--password-file"),
        "help must name --password-file: {}",
        out.stdout
    );
    assert!(
        out.stdout.contains("RTSQL_KEY"),
        "help must name RTSQL_KEY: {}",
        out.stdout
    );
}

/// 密码文件高于 RTSQL_KEY；--key 高于密码文件，且不读取一个不存在的文件。
#[test]
fn key_password_file_precedence() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "--key", "pw", "app"]);
    assert_eq!(out.code, Some(0), "new failed: {}", out.stderr);
    fs::write(dir.path().join("pwfile"), "pw").unwrap();

    let out = run_cli_env(
        dir.path(),
        &[("RTSQL_KEY", "wrong")],
        &["--password-file", "pwfile", "app", "SELECT 1"],
    );
    assert_eq!(
        out.code,
        Some(0),
        "password file must outrank RTSQL_KEY: {}",
        out.stderr
    );

    let out = run_cli(
        dir.path(),
        &[
            "--key",
            "pw",
            "--password-file",
            "missing-pwfile",
            "app",
            "SELECT 1",
        ],
    );
    assert_eq!(
        out.code,
        Some(0),
        "--key must outrank a missing password file: {}",
        out.stderr
    );
}

/// 空文件与只含换行是用法错误；只去掉一处末尾换行；缺失路径是一般错误；`-` 不读 stdin。
#[test]
fn key_password_file_rejects_empty_missing_and_dash() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "--key", "pw", "app"]);
    assert_eq!(out.code, Some(0), "new failed: {}", out.stderr);

    fs::write(dir.path().join("empty.txt"), "").unwrap();
    let out = run_cli(
        dir.path(),
        &["--password-file", "empty.txt", "app", "SELECT 1"],
    );
    assert_eq!(out.code, Some(2), "empty file must exit 2: {}", out.stderr);
    assert!(
        out.stderr.contains("key must not be empty"),
        "stderr: {}",
        out.stderr
    );

    fs::write(dir.path().join("newline.txt"), "\n").unwrap();
    let out = run_cli(
        dir.path(),
        &["--password-file", "newline.txt", "app", "SELECT 1"],
    );
    assert_eq!(
        out.code,
        Some(2),
        "newline-only file must exit 2: {}",
        out.stderr
    );
    assert!(
        out.stderr.contains("key must not be empty"),
        "stderr: {}",
        out.stderr
    );

    fs::write(dir.path().join("crlf.txt"), "pw\r\n").unwrap();
    let out = run_cli(
        dir.path(),
        &["--password-file", "crlf.txt", "app", "SELECT 1"],
    );
    assert_eq!(out.code, Some(0), "crlf password file failed: {}", out.stderr);

    fs::write(dir.path().join("trailing-space.txt"), "pw \n").unwrap();
    let out = run_cli(
        dir.path(),
        &[
            "--password-file",
            "trailing-space.txt",
            "app",
            "SELECT 1",
        ],
    );
    assert_eq!(
        out.code,
        Some(5),
        "trailing space must stay in the password: {}",
        out.stderr
    );

    fs::write(dir.path().join("extra.txt"), "pw\nextra").unwrap();
    let out = run_cli(
        dir.path(),
        &["--password-file", "extra.txt", "app", "SELECT 1"],
    );
    assert_eq!(
        out.code,
        Some(5),
        "bytes after a non-trailing newline must stay: {}",
        out.stderr
    );

    let out = run_cli(
        dir.path(),
        &["--password-file", "missing.txt", "app", "SELECT 1"],
    );
    assert_eq!(out.code, Some(1), "missing file must exit 1: {}", out.stderr);
    assert!(
        out.stderr.contains("failed to read password file"),
        "stderr: {}",
        out.stderr
    );
    assert!(
        out.stderr.contains("missing.txt"),
        "stderr must name the path: {}",
        out.stderr
    );

    // stdin 保持打开且不写入。若实现把 `-` 读成标准输入，进程会停在读上，等待超时。
    let child = spawn_cli_stdin(
        dir.path(),
        &["--password-file", "-", "app", "SELECT 1"],
    );
    let out = wait_cli(child);
    assert_eq!(out.code, Some(2), "dash path must exit 2: {}", out.stderr);
    assert!(
        out.stderr
            .contains("password file '-' is not supported; stdin is not a password source"),
        "stderr: {}",
        out.stderr
    );
}

/// 主命令和 import 的 `:memory:` 在读密码文件之前拒绝，且不创建数据库文件或 keys/。
#[test]
fn key_password_file_memory_rejected() {
    let dir = fixture();
    let out = run_cli(
        dir.path(),
        &[
            "--password-file",
            "no-such-pw",
            ":memory:",
            "SELECT 1",
        ],
    );
    assert_eq!(
        out.code,
        Some(2),
        "main :memory: must exit 2: {}",
        out.stderr
    );
    assert!(
        out.stderr.contains(":memory:"),
        "stderr: {}",
        out.stderr
    );
    assert_no_database_files_or_keys(dir.path());

    let out = run_cli(
        dir.path(),
        &[
            "import",
            ":memory:",
            "t",
            "-",
            "--csv",
            "--password-file",
            "no-such-pw",
        ],
    );
    assert_eq!(
        out.code,
        Some(2),
        "import :memory: must exit 2: {}",
        out.stderr
    );
    assert!(
        out.stderr.contains(":memory:"),
        "stderr: {}",
        out.stderr
    );
    assert_no_database_files_or_keys(dir.path());
}

fn assert_no_database_files_or_keys(dir: &Path) {
    assert!(
        !dir.join("keys").exists(),
        "keys/ must not be created under {}",
        dir.display()
    );
    let mut database_files = Vec::new();
    collect_database_files(dir, &mut database_files);
    assert!(
        database_files.is_empty(),
        "database files must not be created: {database_files:?}"
    );
}

fn collect_database_files(dir: &Path, found: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_database_files(&path, found);
        } else if path.extension().is_some_and(|ext| ext == "db") {
            found.push(path);
        }
    }
}

/// (8) 无钥 `list` 不受密钥通道影响
#[test]
fn list_without_key_unaffected() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "present"]);
    assert_eq!(out.code, Some(0), "new failed: {}", out.stderr);
    let out = run_cli(dir.path(), &["list"]);
    assert_eq!(out.code, Some(0), "list failed: {}", out.stderr);
    assert!(
        out.stdout.contains("present"),
        "list output: {}",
        out.stdout
    );
}

#[test]
fn completions_supported_shells() {
    let dir = fixture();
    for shell in ["bash", "zsh", "fish"] {
        let out = run_cli(dir.path(), &["completions", shell]);
        assert_eq!(
            out.code,
            Some(0),
            "{shell} generation failed: {}",
            out.stderr
        );
        assert!(!out.stdout.is_empty(), "{shell} output must not be empty");
        assert!(
            out.stdout.contains("rtsql"),
            "{shell} output: {}",
            out.stdout
        );
        assert!(
            out.stdout.contains("--key") || out.stdout.contains("-l key"),
            "{shell} output: {}",
            out.stdout
        );
    }
}

#[test]
fn completions_hidden_and_usage_errors() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["--help"]);
    assert_eq!(out.code, Some(0), "help failed: {}", out.stderr);
    assert!(
        !out.stdout.contains("completions"),
        "hidden command appeared in help: {}",
        out.stdout
    );

    for args in [&["completions"][..], &["completions", "powershell"][..]] {
        let out = run_cli(dir.path(), args);
        assert_eq!(out.code, Some(2), "usage error expected: {args:?}");
    }
}

// ===========================================================================
// MS23 Iteration 000（1.6）——NOT NULL 违反的 CLI 错误面与会话接线
// ===========================================================================

/// (a) auto-commit INSERT 违反 NOT NULL → exit 3，错误含点名列名与
/// statement k of n 模板（既有 Sql 失败路径渲染，无专用 CLI 臂）
#[test]
fn not_null_violation_auto_commit_exit3_with_template() {
    let dir = fixture();
    // T10 机械校准：主命令不再隐式建库，先经 new 通道创建（断言语义不变）。
    run_cli(dir.path(), &["new", "app"]);
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "CREATE TABLE users (id INT PRIMARY KEY, email VARCHAR(100) NOT NULL)",
        ],
    );
    assert_eq!(out.code, Some(0), "create failed: {}", out.stderr);

    let out = run_cli(dir.path(), &["app", "INSERT INTO users VALUES (1, NULL)"]);
    assert_eq!(
        out.code,
        Some(3),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr
            .contains("NOT NULL constraint violation: column 'email'"),
        "error must name the column: {:?}",
        out.stderr
    );
    assert!(
        out.stderr.contains("statement 1 of 1 failed"),
        "error must carry the k-of-n template: {:?}",
        out.stderr
    );
}

/// (b) 显式事务内违反 → 自动回滚 + 事务上下文后缀，无残留行，随后可正常
/// 写入。注：既有 MS11-T02 契约下事务内语句失败为 fail-fast exit 3
/// （`sql_failure_status` → Sql；tx_statement_test R3/S4 既有断言锁定），
/// Cycle 契约文本的「exit 0」为笔误——本用例按实际既有机制断言 exit 3，
/// Deviation 记入 Act Response。
#[test]
fn not_null_violation_in_tx_rolls_back_and_reports() {
    let dir = fixture();
    // T10 机械校准：主命令不再隐式建库，先经 new 通道创建（断言语义不变）。
    run_cli(dir.path(), &["new", "app"]);
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "CREATE TABLE users (id INT PRIMARY KEY, email VARCHAR(100) NOT NULL)",
        ],
    );
    assert_eq!(out.code, Some(0), "create failed: {}", out.stderr);

    let out = run_cli(
        dir.path(),
        &["app", "BEGIN; INSERT INTO users VALUES (1, NULL)"],
    );
    assert_eq!(
        out.code,
        Some(3),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr
            .contains("NOT NULL constraint violation: column 'email'"),
        "error must name the column: {:?}",
        out.stderr
    );
    assert!(
        out.stderr.contains("statement 2 of 2 failed"),
        "error must locate the failing statement: {:?}",
        out.stderr
    );
    assert!(
        out.stderr
            .contains("previous statement(s) were not committed"),
        "error must note the transaction-context rollback: {:?}",
        out.stderr
    );

    // 回滚后无残留行
    let out = run_cli(dir.path(), &["app", "SELECT COUNT(*) FROM users"]);
    assert_eq!(out.code, Some(0));
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["rows"],
        serde_json::json!([[0]]),
        "no residue may survive the rollback"
    );

    // 随后可正常写入
    let out = run_cli(
        dir.path(),
        &["app", "INSERT INTO users VALUES (2, 'a@b.c')"],
    );
    assert_eq!(
        out.code,
        Some(0),
        "write after rollback failed: {}",
        out.stderr
    );
}

// ===========================================================================
// MS23 Iteration 001 (2.7) — 回滚唯一修复：回滚后同值可重插（R3-S7）
// ===========================================================================

/// CLI 会话显式 ROLLBACK 后同值可重插——abort 修复须清除残留唯一条目
#[test]
fn unique_insert_rollback_then_reinsert_same_value_succeeds() {
    let dir = fixture();
    // T10 机械校准：主命令不再隐式建库，先经 new 通道创建（断言语义不变）。
    run_cli(dir.path(), &["new", "app"]);
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "CREATE TABLE t (id INT PRIMARY KEY, code INT UNIQUE)",
        ],
    );
    assert_eq!(out.code, Some(0), "create failed: {}", out.stderr);

    let out = run_cli(
        dir.path(),
        &["app", "BEGIN; INSERT INTO t VALUES (1, 100); ROLLBACK"],
    );
    assert_eq!(
        out.code,
        Some(0),
        "explicit rollback session failed: {:?} {:?}",
        out.stdout,
        out.stderr
    );

    // 回滚后同值重插必须成功
    let out = run_cli(dir.path(), &["app", "INSERT INTO t VALUES (1, 100)"]);
    assert_eq!(
        out.code,
        Some(0),
        "reinsert after explicit rollback failed: {:?} {:?}",
        out.stdout,
        out.stderr
    );
}

/// CLI 会话事务内语句失败（唯一冲突）自动回滚后同值可重插
#[test]
fn unique_conflict_auto_rollback_then_reinsert_succeeds() {
    let dir = fixture();
    // T10 机械校准：主命令不再隐式建库，先经 new 通道创建（断言语义不变）。
    run_cli(dir.path(), &["new", "app"]);
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "CREATE TABLE t (id INT PRIMARY KEY, code INT UNIQUE)",
        ],
    );
    assert_eq!(out.code, Some(0), "create failed: {}", out.stderr);

    // 事务内：语句 2 唯一冲突（code=100 与语句 1 重复）→ 自动回滚两条
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "BEGIN; INSERT INTO t VALUES (1, 100); INSERT INTO t VALUES (2, 100)",
        ],
    );
    assert_eq!(
        out.code,
        Some(3),
        "expected fail-fast exit 3, got {:?} {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("Duplicate key"),
        "error must name the unique conflict: {:?}",
        out.stderr
    );

    // 自动回滚后 code=100 已腾出，重插成功
    let out = run_cli(dir.path(), &["app", "INSERT INTO t VALUES (1, 100)"]);
    assert_eq!(
        out.code,
        Some(0),
        "reinsert after auto rollback failed: {:?} {:?}",
        out.stdout,
        out.stderr
    );
}

// ===========================================================================
// MS23 Iteration 001 (2.9) — UNIQUE 收口：dump/restore 往返
// ===========================================================================

/// R4-S4：INT UNIQUE 表 dump→restore 往返恒等——唯一强制在新库生效
#[test]
fn unique_table_dump_restore_enforcement_roundtrip() {
    let dir = fixture();
    // T10 机械校准：主命令不再隐式建库，先经 new 通道创建（断言语义不变）。
    run_cli(dir.path(), &["new", "app"]);
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "CREATE TABLE items (id INT PRIMARY KEY, code INT UNIQUE)",
        ],
    );
    assert_eq!(out.code, Some(0), "create failed: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "INSERT INTO items VALUES (1, 100); INSERT INTO items VALUES (2, 200)",
        ],
    );
    assert_eq!(out.code, Some(0), "seed failed: {}", out.stderr);

    let dump_out = run_cli(dir.path(), &["dump", "app"]);
    assert_eq!(dump_out.code, Some(0), "dump failed: {}", dump_out.stderr);
    assert!(
        dump_out.stdout.contains("UNIQUE"),
        "dump DDL must render UNIQUE: {:?}",
        dump_out.stdout
    );

    let dump_file = dir.path().join("dump.sql");
    std::fs::write(&dump_file, &dump_out.stdout).unwrap();
    let out = run_cli(dir.path(), &["new", "b"]);
    assert_eq!(out.code, Some(0), "new b failed: {}", out.stderr);
    let out = run_cli(dir.path(), &["restore", "b", dump_file.to_str().unwrap()]);
    assert_eq!(out.code, Some(0), "restore failed: {}", out.stderr);

    // 新库唯一强制生效：重复 code 拒绝，不同值成功
    let out = run_cli(dir.path(), &["b", "INSERT INTO \"items\" VALUES (3, 100)"]);
    assert_eq!(
        out.code,
        Some(3),
        "duplicate must be rejected in restored db: {:?} {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("Duplicate key"),
        "error must name the conflict: {:?}",
        out.stderr
    );
    let out = run_cli(dir.path(), &["b", "INSERT INTO \"items\" VALUES (3, 300)"]);
    assert_eq!(out.code, Some(0), "distinct insert failed: {}", out.stderr);
}

/// D6 消费裁定（change 2026-10-03-practical-core-gaps T2/T3 语义校准）：
/// 存量非 INT PK 表——修复前 `pk BOOL PRIMARY KEY NOT NULL UNIQUE` 建出的
/// catalog 形态（UNIQUE 被 PK 消费不落独立标志，lib 直建夹具模拟）——dump
/// 产物不含 PRIMARY KEY（声明从未被强制，输出与语义一致），NOT NULL 渲染
/// 保持，restore 可达。该表的新建 DDL 形态已被 T2 计划期拒绝。
#[tokio::test]
async fn legacy_bool_pk_dump_form_restores() {
    let dir = fixture();
    // lib 直建绕过 planner 拒绝面——模拟 T2 修复前已存在的 catalog 形态。
    // 裸名 `app` → `$RTSQL_HOME/db/app.db`。
    let app = dir.path().join("db/app.db");
    {
        let db = Database::open(&app).await.unwrap();
        db.table_manager
            .create_table_with_constraints(
                "flagged",
                vec![
                    ("pk".to_string(), ColumnType::Bool, true, false, None),
                    ("v".to_string(), ColumnType::Int, false, false, None),
                ],
                "pk",
                false,
                false,
                Vec::new(),
                Vec::new(),
                Vec::new(),)
            .await
            .unwrap();
        db.close().await.unwrap();
    }
    let out = run_cli(dir.path(), &["app", "INSERT INTO flagged VALUES (TRUE, 1)"]);
    assert_eq!(out.code, Some(0), "seed failed: {}", out.stderr);

    let dump_out = run_cli(dir.path(), &["dump", "app"]);
    assert_eq!(dump_out.code, Some(0), "dump failed: {}", dump_out.stderr);
    assert!(
        dump_out
            .stdout
            .contains("CREATE TABLE \"flagged\" (\"pk\" BOOLEAN NOT NULL, \"v\" INTEGER);"),
        "dump must drop the never-enforced PRIMARY KEY marker, keep NOT NULL: {:?}",
        dump_out.stdout
    );

    let dump_file = dir.path().join("dump.sql");
    std::fs::write(&dump_file, &dump_out.stdout).unwrap();
    let out = run_cli(dir.path(), &["new", "b"]);
    assert_eq!(out.code, Some(0), "new b failed: {}", out.stderr);
    let out = run_cli(dir.path(), &["restore", "b", dump_file.to_str().unwrap()]);
    assert_eq!(
        out.code,
        Some(0),
        "restore of legacy bool-pk dump form failed: {} {}",
        out.stdout,
        out.stderr
    );

    let out = run_cli(dir.path(), &["b", "SELECT COUNT(*) FROM \"flagged\""]);
    assert_eq!(out.code, Some(0), "count failed: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["rows"], serde_json::json!([[1]]));
}

// ===========================================================================
// MS24 Iteration 000 (1.6/D7)：DEFAULT 持久化 → dump/schema 渲染 → restore
// 往返保真（R1-S6）
// ===========================================================================

/// R1-S6：声明 DEFAULT 的建表 → dump DDL 含 DEFAULT 子句（日期族 typed
/// 字面量）；new b + restore 后 schema 文本含 DEFAULT 且子集 INSERT 行为
/// 与原库一致；`schema` 子命令渲染含 DEFAULT。
#[test]
fn test_dump_restore_roundtrip_preserves_defaults() {
    let dir = fixture();
    // T10 机械校准：主命令不再隐式建库，先经 new 通道创建（断言语义不变）。
    run_cli(dir.path(), &["new", "app"]);
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "CREATE TABLE cfg (id INT PRIMARY KEY, name STRING DEFAULT 'anon', score INT DEFAULT 0, seen DATE)",
        ],
    );
    assert_eq!(out.code, Some(0), "create table failed: {}", out.stderr);
    // 种子行（含日期列 typed 字面量写入）
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "INSERT INTO cfg VALUES (1, 'seed', 7, DATE '2026-09-25')",
        ],
    );
    assert_eq!(out.code, Some(0), "seed failed: {}", out.stderr);

    // dump DDL 必须含 DEFAULT 渲染
    let dump_out = run_cli(dir.path(), &["dump", "app"]);
    assert_eq!(dump_out.code, Some(0), "dump failed: {}", dump_out.stderr);
    assert!(
        dump_out.stdout.contains("\"name\" TEXT DEFAULT 'anon'"),
        "dump DDL must render TEXT DEFAULT: {:?}",
        dump_out.stdout
    );
    assert!(
        dump_out.stdout.contains("\"score\" INTEGER DEFAULT 0"),
        "dump DDL must render INTEGER DEFAULT: {:?}",
        dump_out.stdout
    );
    assert!(
        dump_out.stdout.contains("INSERT INTO \"cfg\" VALUES"),
        "dump must contain INSERT statements: {:?}",
        dump_out.stdout
    );

    // restore 往返：dump 文本 → new b → restore b
    let dump_file = dir.path().join("dump.sql");
    std::fs::write(&dump_file, &dump_out.stdout).unwrap();
    let out = run_cli(dir.path(), &["new", "b"]);
    assert_eq!(out.code, Some(0), "new b failed: {}", out.stderr);
    let out = run_cli(dir.path(), &["restore", "b", dump_file.to_str().unwrap()]);
    assert_eq!(
        out.code,
        Some(0),
        "restore failed: stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );

    // restore 后 schema 渲染含 DEFAULT
    let out = run_cli(dir.path(), &["schema", "b"]);
    assert_eq!(out.code, Some(0), "schema failed: {}", out.stderr);
    assert!(
        out.stdout.contains("DEFAULT 'anon'") && out.stdout.contains("DEFAULT 0"),
        "schema must render DEFAULT clauses: {:?}",
        out.stdout
    );

    // restore 后子集 INSERT 行为与原库一致（省略列取 DEFAULT）
    let out = run_cli(dir.path(), &["b", "INSERT INTO cfg (id) VALUES (2)"]);
    assert_eq!(out.code, Some(0), "subset insert failed: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &[
            "b",
            "SELECT id, name, score FROM \"cfg\" WHERE id = 2",
            "--format",
            "json",
        ],
    );
    assert_eq!(out.code, Some(0), "select failed: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(
        parsed["rows"],
        serde_json::json!([[2, "anon", 0]]),
        "restored table must apply declared defaults"
    );

    // 原库同形态行为一致（会话内对照）
    let out = run_cli(dir.path(), &["app", "INSERT INTO cfg (id) VALUES (2)"]);
    assert_eq!(out.code, Some(0), "subset insert failed: {}", out.stderr);
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "SELECT id, name, score FROM cfg WHERE id = 2",
            "--format",
            "json",
        ],
    );
    assert_eq!(out.code, Some(0), "select failed: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(parsed["rows"], serde_json::json!([[2, "anon", 0]]));
}

// ===========================================================================
// MS24 Iteration 001 (2.5): UPSERT / REPLACE 计划期拒绝面的 CLI 错误面
// ===========================================================================

/// 计划期点名拒绝一律 exit 3 + stderr 点名文本；合法 upsert 形态 exit 0。
#[test]
fn test_upsert_rejection_error_face_exit_3() {
    let dir = fixture();
    // T10 机械校准：主命令不再隐式建库，先经 new 通道创建（断言语义不变）。
    run_cli(dir.path(), &["new", "app"]);
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "CREATE TABLE users (id INT PRIMARY KEY, name STRING, code INT UNIQUE)",
        ],
    );
    assert_eq!(out.code, Some(0), "create table failed: {}", out.stderr);

    // 组合冲突目标
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "INSERT INTO users VALUES (1, 'a', 1) ON CONFLICT (id, code) DO NOTHING",
        ],
    );
    assert_eq!(
        out.code,
        Some(3),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr
            .contains("does not match any PRIMARY KEY or UNIQUE constraint"),
        "stderr must carry the named conflict-target message: {}",
        out.stderr
    );

    // ON CONSTRAINT
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "INSERT INTO users VALUES (1, 'a', 1) ON CONFLICT ON CONSTRAINT users_pk DO NOTHING",
        ],
    );
    assert_eq!(
        out.code,
        Some(3),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("ON CONSTRAINT"),
        "stderr must name ON CONSTRAINT: {}",
        out.stderr
    );

    // DO UPDATE WHERE
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "INSERT INTO users VALUES (1, 'a', 1) ON CONFLICT (id) DO UPDATE SET name = 'b' WHERE id = 1",
        ],
    );
    assert_eq!(
        out.code,
        Some(3),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("DO UPDATE WHERE is not supported"),
        "stderr must name DO UPDATE WHERE: {}",
        out.stderr
    );

    // ON DUPLICATE KEY UPDATE
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "INSERT INTO users VALUES (1, 'a', 1) ON DUPLICATE KEY UPDATE name = 'b'",
        ],
    );
    assert_eq!(
        out.code,
        Some(3),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr
            .contains("ON DUPLICATE KEY UPDATE is not supported"),
        "stderr must name ON DUPLICATE KEY UPDATE: {}",
        out.stderr
    );

    // 合法形态：DO NOTHING / DO UPDATE / REPLACE 均 exit 0
    for sql in [
        "INSERT INTO users VALUES (1, 'a', 1) ON CONFLICT DO NOTHING",
        "INSERT INTO users VALUES (1, 'b', 2) ON CONFLICT (id) DO UPDATE SET name = excluded.name",
        "REPLACE INTO users VALUES (1, 'c', 3)",
    ] {
        let out = run_cli(dir.path(), &["app", sql]);
        assert_eq!(out.code, Some(0), "{sql} must succeed: {}", out.stderr);
    }
}

// ===========================================================================
// MS19 Iteration 000 (T1): 生命周期子命令 delete
// （cli-noninteractive-shell「生命周期子命令 delete」R1 场景 1-7；
//   场景 8「既有子命令与主命令零回归」由既有用例集 + 全量回归承担）
// ===========================================================================

/// R1-S1 删除裸名库并报告释放：exit 0 + 逐文件报告主文件与 `.wal` 的释放
/// 字节数 + 三个可能路径均不存在 + `list` 不再枚举。
#[test]
fn test_delete_happy_bare_name_reports_freed() {
    let dir = fixture();
    seed_users(dir.path());
    let db = dir.path().join("db/app.db");
    let wal = db.with_extension("wal");
    let ckpt = db.with_extension("checkpoint");
    let db_len = std::fs::metadata(&db).unwrap().len();
    let wal_len = std::fs::metadata(&wal).unwrap().len();

    let out = run_cli(dir.path(), &["delete", "app"]);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stdout
            .contains(&format!("deleted {} ({db_len} bytes)", db.display())),
        "stdout must report the main file with freed bytes: {:?}",
        out.stdout
    );
    assert!(
        out.stdout
            .contains(&format!("deleted {} ({wal_len} bytes)", wal.display())),
        "stdout must report the WAL companion with freed bytes: {:?}",
        out.stdout
    );
    assert!(
        !db.exists() && !wal.exists() && !ckpt.exists(),
        "all three possible paths must be gone"
    );

    let out = run_cli(dir.path(), &["list"]);
    assert_eq!(out.code, Some(0), "list failed: {}", out.stderr);
    assert!(
        !out.stdout.contains("app.db"),
        "list must no longer enumerate the deleted database: {:?}",
        out.stdout
    );
}

/// R1-S2 `--dry-run` 只列出不删除：清单与实删同形（`would delete` 前缀）、
/// 全部文件仍在、库仍可执行查询。
#[test]
fn test_delete_dry_run_keeps_files() {
    let dir = fixture();
    seed_users(dir.path());
    let db = dir.path().join("db/app.db");
    let db_len = std::fs::metadata(&db).unwrap().len();

    let out = run_cli(dir.path(), &["delete", "app", "--dry-run"]);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stdout
            .contains(&format!("would delete {} ({db_len} bytes)", db.display())),
        "stdout must list the main file with its size: {:?}",
        out.stdout
    );
    assert!(
        !out.stdout.contains("deleted "),
        "dry-run must not report any deletion: {:?}",
        out.stdout
    );
    assert!(db.exists(), "main file must survive dry-run");

    let out = run_cli(dir.path(), &["app", "SELECT 1"]);
    assert_eq!(
        out.code,
        Some(0),
        "database must still open after dry-run: {}",
        out.stderr
    );
}

/// R1-S3 库打开中显式拒绝且零删除：测试进程持 advisory 独占锁 → exit 4 +
/// `database is locked` 前缀 + 无任何删除报告 + 主文件与伴生原样保留；
/// 释放锁后同一命令 exit 0（锁探测不残留副作用）。
#[test]
fn test_delete_locked_rejects_without_deletion() {
    let dir = fixture();
    seed_users(dir.path());
    let db = dir.path().join("db/app.db");
    let wal = db.with_extension("wal");

    let holder = std::fs::File::open(&db).unwrap();
    holder.try_lock().expect("test process acquires flock");

    let out = run_cli(dir.path(), &["delete", "app"]);
    assert_eq!(
        out.code,
        Some(4),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        // T7 定稿：JSON 模式（默认非 TTY）stderr 为单行 JSON 错误对象，
        // 消息文本保留在 error 值内——断言意图（锁错误面出现于 stderr）不变。
        out.stderr.contains("database is locked"),
        "stderr must carry 'database is locked', got: {:?}",
        out.stderr
    );
    assert!(
        !out.stdout.contains("deleted"),
        "lock conflict must report no deletion: {:?}",
        out.stdout
    );
    assert!(
        db.exists() && wal.exists(),
        "lock conflict must leave every file intact"
    );

    drop(holder);
    let out = run_cli(dir.path(), &["delete", "app"]);
    assert_eq!(out.code, Some(0), "after release: {}", out.stderr);
    assert!(
        !db.exists(),
        "delete must succeed once the lock is released"
    );
}

/// R1-S4 库不存在：exit 1 + stderr 点名解析后的路径。
#[test]
fn test_delete_missing_db_errors() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["delete", "nosuchdb"]);
    assert_eq!(
        out.code,
        Some(1),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    let resolved = dir.path().join("db/nosuchdb.db");
    assert!(
        out.stderr.contains(&resolved.display().to_string()),
        "stderr must name the resolved path {}, got: {:?}",
        resolved.display(),
        out.stderr
    );
    assert!(
        out.stderr.contains("does not exist"),
        "stderr must use the existing missing-db wording, got: {:?}",
        out.stderr
    );
}

/// R1-S5 路径形态与伴生清理：含 `/` 的路径直开，主文件与 `.wal` /
/// `.checkpoint` 三文件全部删除并逐文件报告。
#[test]
fn test_delete_path_form_with_companions() {
    let dir = fixture();
    let db = dir.path().join("data/x.db");
    let out = run_cli(dir.path(), &["new", db.to_str().unwrap()]);
    assert_eq!(out.code, Some(0), "new failed: {}", out.stderr);

    let wal = db.with_extension("wal");
    let ckpt = db.with_extension("checkpoint");
    // 伴生齐备（new 的 close 已产出；缺失则补写以确保本用例覆盖三文件形态）
    if !wal.exists() {
        std::fs::write(&wal, b"wal-bytes").unwrap();
    }
    if !ckpt.exists() {
        std::fs::write(&ckpt, b"site-bytes").unwrap();
    }
    let db_len = std::fs::metadata(&db).unwrap().len();

    let out = run_cli(dir.path(), &["delete", db.to_str().unwrap()]);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stdout
            .contains(&format!("deleted {} ({db_len} bytes)", db.display())),
        "stdout must report the main file: {:?}",
        out.stdout
    );
    assert!(
        out.stdout.contains(&wal.display().to_string())
            && out.stdout.contains(&ckpt.display().to_string()),
        "stdout must report both companions: {:?}",
        out.stdout
    );
    assert!(
        !db.exists() && !wal.exists() && !ckpt.exists(),
        "path form must delete the whole file family"
    );
}

/// R1-S6 头部无效文件仍可删：delete 是文件级管理操作，不初始化不校验，
/// 随机字节内容同样可删（exit 0）。
#[test]
fn test_delete_corrupt_file_deletable() {
    let dir = fixture();
    let db = dir.path().join("db/corrupt.db");
    std::fs::write(&db, b"definitely not an rtsql header").unwrap();

    let out = run_cli(dir.path(), &["delete", "corrupt"]);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(!db.exists(), "corrupt file must be deletable");
}

/// R1-S7 伴生缺失跳过：只有主文件时报 `absent` 行且 exit 0（不算错误）。
#[test]
fn test_delete_absent_companions_skipped() {
    let dir = fixture();
    let db = dir.path().join("db/solo.db");
    std::fs::write(&db, b"solo").unwrap();
    let db_len = std::fs::metadata(&db).unwrap().len();
    let wal = db.with_extension("wal");
    let ckpt = db.with_extension("checkpoint");

    let out = run_cli(dir.path(), &["delete", "solo"]);
    assert_eq!(
        out.code,
        Some(0),
        "stdout: {:?} stderr: {:?}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stdout
            .contains(&format!("deleted {} ({db_len} bytes)", db.display())),
        "stdout must report the main file: {:?}",
        out.stdout
    );
    assert!(
        out.stdout.contains(&format!("absent {}", wal.display())),
        "missing WAL companion must be reported as absent: {:?}",
        out.stdout
    );
    assert!(
        out.stdout.contains(&format!("absent {}", ckpt.display())),
        "missing checkpoint companion must be reported as absent: {:?}",
        out.stdout
    );
    assert!(!db.exists(), "main file must be deleted");
}

/// dry-run 只报告已有缓存；实删用规范路径把它和主文件一起去掉。
#[test]
fn test_delete_removes_existing_cache() {
    let dir = fixture();
    create_encrypted_note(dir.path(), "app", "gone");
    let (cache_path, _) = read_only_cache(dir.path());
    let db = dir.path().join("db/app.db");
    let indirect = dir.path().join("db").join("..").join("db").join("app.db");
    let indirect = indirect.to_str().unwrap();
    assert!(indirect.contains('/') && indirect.contains(".."));

    let out = run_cli(dir.path(), &["delete", "--dry-run", indirect]);
    assert_eq!(out.code, Some(0), "dry-run stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("would delete"),
        "stdout: {}",
        out.stdout
    );
    assert!(
        out.stdout.contains(&cache_path.display().to_string()),
        "stdout: {}",
        out.stdout
    );
    assert!(cache_path.exists(), "dry-run must keep the cache file");
    assert!(db.exists(), "dry-run must keep the database file");

    let out = run_cli(dir.path(), &["delete", indirect]);
    assert_eq!(out.code, Some(0), "delete stderr: {}", out.stderr);
    assert!(out.stdout.contains("deleted"), "stdout: {}", out.stdout);
    assert!(
        out.stdout.contains(&cache_path.display().to_string()),
        "stdout: {}",
        out.stdout
    );
    assert!(!db.exists(), "main file must be deleted");
    assert!(!db.with_extension("wal").exists(), "wal must be deleted");
    assert!(
        !db.with_extension("checkpoint").exists(),
        "checkpoint must be deleted"
    );
    assert!(!cache_path.exists(), "cache file must be deleted");
}

/// 没有缓存时，stdout 仍只有 wal、checkpoint 和主文件三行。
#[test]
fn test_delete_without_cache_same_lines() {
    let dir = fixture();
    let db = dir.path().join("db/solo.db");
    fs::write(&db, b"solo").unwrap();
    let n = fs::metadata(&db).unwrap().len();
    let wal = db.with_extension("wal");
    let ckpt = db.with_extension("checkpoint");
    let expected = format!(
        "absent {}\nabsent {}\ndeleted {} ({n} bytes)\n",
        wal.display(),
        ckpt.display(),
        db.display()
    );

    let out = run_cli(dir.path(), &["delete", "solo"]);
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(out.stdout, expected, "stdout: {:?}", out.stdout);
    assert!(!out.stdout.contains("keys"), "stdout: {:?}", out.stdout);
}

/// 锁拒绝时缓存和主文件都留着，stdout 没有 deleted。
#[test]
fn test_delete_locked_keeps_cache() {
    let dir = fixture();
    create_encrypted_note(dir.path(), "app", "locked");
    let (cache_path, _) = read_only_cache(dir.path());
    let db = dir.path().join("db/app.db");
    let holder = fs::File::open(&db).unwrap();
    holder.try_lock().expect("test process acquires flock");

    let out = run_cli(dir.path(), &["delete", "app"]);
    assert_eq!(out.code, Some(4), "stderr: {}", out.stderr);
    assert!(
        out.stderr.contains("database is locked"),
        "stderr: {}",
        out.stderr
    );
    assert!(
        !out.stdout.contains("deleted"),
        "stdout: {:?}",
        out.stdout
    );
    assert!(db.exists(), "lock conflict must keep the database file");
    assert!(cache_path.exists(), "lock conflict must keep the cache file");
}

// ===========================================================================
// MS19 Iteration 001 — 错误可操作化（R2-S1 CLI 面：不支持语句点名能力）
// ===========================================================================

/// R2-S1：MERGE 走 CLI 主命令 → 退出码 3，stderr 点名 MERGE。
#[test]
fn test_unsupported_statement_names_capability_cli() {
    let dir = fixture();
    // T10 机械校准：主命令不再隐式建库，先经 new 通道创建（断言语义不变）。
    run_cli(dir.path(), &["new", "app"]);
    let out = run_cli(
        dir.path(),
        &[
            "app",
            "MERGE INTO users USING users ON users.id = users.id \
             WHEN MATCHED THEN UPDATE SET name = 'x'",
        ],
    );
    assert_eq!(out.code, Some(3), "stderr: {:?}", out.stderr);
    assert!(
        out.stderr.contains("MERGE"),
        "错误信息必须点名不支持的能力: {:?}",
        out.stderr
    );
    assert!(
        out.stderr.contains("Unsupported statement type"),
        "既有文案框架必须保持: {:?}",
        out.stderr
    );
}

/// R4-S1（退出码矩阵零回归见证）：不支持表达式的退出码仍为 3。
#[test]
fn test_unsupported_expression_exit_code_unchanged() {
    let dir = fixture();
    seed_users(dir.path());
    let out = run_cli(dir.path(), &["app", "SELECT id % name FROM users"]);
    assert_eq!(out.code, Some(3), "stderr: {:?}", out.stderr);
    assert!(
        out.stderr.contains("Unsupported expression type"),
        "stderr: {:?}",
        out.stderr
    );
}

// ===========================================================================
// MS19 Iteration 002 — 列解析静默面收口（T4：投影严格解析 + 别名表头）
// ===========================================================================

/// R6-S1 CLI 面：未知投影列 → 退出码 3 且点名该列（现状静默返回全列全数据）。
#[test]
fn test_unknown_projection_column_cli() {
    let dir = fixture();
    seed_users(dir.path());
    let out = run_cli(dir.path(), &["app", "SELECT nosuchcol FROM users"]);
    assert_eq!(out.code, Some(3), "stderr: {:?}", out.stderr);
    assert!(
        out.stderr.contains("nosuchcol"),
        "错误信息必须点名未知投影列: {:?}",
        out.stderr
    );
}

/// R7-S1 CLI 面：纯查询 `col AS alias` 表头 = 别名、行 = 该投影列
/// （现状别名被当基列名解析，表头退化为全 schema）。
#[test]
fn test_alias_header_cli() {
    let dir = fixture();
    seed_users(dir.path());
    let out = run_cli(
        dir.path(),
        &["app", "SELECT name AS n FROM users", "--format", "json"],
    );
    assert_eq!(out.code, Some(0), "stderr: {:?}", out.stderr);
    let v: serde_json::Value = serde_json::from_str(&out.stdout).expect("json output");
    assert_eq!(
        v["columns"],
        serde_json::json!(["n"]),
        "表头必须是别名: {}",
        out.stdout
    );
    assert_eq!(
        v["rows"],
        serde_json::json!([["Alice"]]),
        "行必须是别名项对应的投影列: {}",
        out.stdout
    );
}

/// R9-S1 CLI 面：未知排序键 → 退出码 3 且点名该键（现状静默不排序）。
#[test]
fn test_unknown_order_by_key_cli() {
    let dir = fixture();
    seed_users(dir.path());
    let out = run_cli(dir.path(), &["app", "SELECT id FROM users ORDER BY nosuch"]);
    assert_eq!(out.code, Some(3), "stderr: {:?}", out.stderr);
    assert!(
        out.stderr.contains("nosuch"),
        "错误信息必须点名未知排序键: {:?}",
        out.stderr
    );
}

// ===================================================================
// change 2026-09-30-catalog-durability-and-cli-surface / Iteration 002
// T9：dump 数据链完整性预检；T10：主命令打开不存在库显式拒绝
// （delta spec cli-noninteractive-shell 两个 ADDED Requirement）
// ===================================================================

/// T9 夹具：lib 侧单语句 INSERT 500 行构造多页表 → close 落盘 → 重开读
/// catalog 持久 head/tail（Iteration 000 保证其跨进程持久）。
async fn seed_multi_page_db(path: &Path) -> (u64, u64) {
    {
        let db = Database::open(path).await.expect("open fixture db");
        let resp = to_response(
            db.execute_sql("CREATE TABLE items (id INT PRIMARY KEY, val STRING)")
                .await,
        );
        assert!(
            !matches!(resp, Response::Error { .. }),
            "create items failed: {:?}",
            resp
        );
        let mut insert = String::with_capacity(500 * 48);
        insert.push_str("INSERT INTO items (id, val) VALUES ");
        for i in 1..=500 {
            if i > 1 {
                insert.push(',');
            }
            insert.push_str(&format!("({i}, 'v{i:0>32}')"));
        }
        let resp = to_response(db.execute_sql(&insert).await);
        assert!(
            !matches!(resp, Response::Error { .. }),
            "bulk insert failed: {:?}",
            resp
        );
        db.close().await.expect("close fixture db");
    } // drop 释放 advisory 锁后才能重开
    let reopened = Database::open(path).await.expect("reopen fixture db");
    let meta = reopened
        .table_manager
        .get_table("items")
        .await
        .expect("items meta");
    let head = meta.data_page_head;
    let tail = *meta.data_page_tail.lock().unwrap();
    drop(reopened);
    assert!(
        tail.0 > head.0,
        "fixture must span multiple pages (head={head}, tail={tail})"
    );
    (head.0, tail.0)
}

/// 修补 head 页头 `next_page_id`（页内 bytes [5..9] LE）为 0，构造
/// 「链终止 = head ≠ catalog tail」断链形态。偏移锚定
/// `src/storage/file_header.rs`（页 N 偏移 = HEADER_SIZE + N×4096）与
/// `src/storage/page_format/slotted_page.rs`（SlottedPageHeader 字段布局）——
/// 布局变化时夹具先行失败，属计划风险段认可的维护面。
fn break_chain_at_head(path: &Path, head: u64) {
    use std::io::Seek;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .expect("open db file for patching");
    f.seek(std::io::SeekFrom::Start(
        HEADER_SIZE as u64 + head * 4096 + 5,
    ))
    .expect("seek to head page header");
    f.write_all(&0u32.to_le_bytes())
        .expect("patch next_page_id to 0");
}

/// R-dump S1：干净库 dump 零告警、全行导出、exit 0。
#[tokio::test]
async fn test_dump_clean_db_no_warning() {
    let dir = fixture();
    let path = dir.path().join("db").join("app.db");
    seed_multi_page_db(&path).await;
    let out = run_cli(dir.path(), &["dump", "app"]);
    assert_eq!(out.code, Some(0), "stderr: {:?}", out.stderr);
    assert_eq!(out.stderr, "", "clean db must not warn");
    assert_eq!(
        out.stdout.matches("INSERT INTO").count(),
        500,
        "all rows exported"
    );
}

/// R-dump S2/S3：断链库 dump —— stderr 恰一行告警（表名 + catalog 尾页 +
/// 链终止页 + 「备份可能不完整/已损坏」语义）、继续导出可达行、rc 0；
/// stdout 纯 SQL 不含告警；对照：修补前同库 dump stderr 空。
#[tokio::test]
async fn test_dump_broken_chain_warns_and_continues() {
    let dir = fixture();
    let path = dir.path().join("db").join("app.db");
    let (head, tail) = seed_multi_page_db(&path).await;
    let clean = run_cli(dir.path(), &["dump", "app"]);
    assert_eq!(clean.code, Some(0));
    assert_eq!(clean.stderr, "", "pre-patch dump must be silent");
    assert_eq!(clean.stdout.matches("INSERT INTO").count(), 500);
    break_chain_at_head(&path, head);

    let out = run_cli(dir.path(), &["dump", "app"]);
    assert_eq!(out.code, Some(0), "rc stays 0: {:?}", out.stderr);
    assert!(
        out.stdout.contains("CREATE TABLE") && out.stdout.contains("INSERT INTO"),
        "reachable part still exported"
    );
    let inserts = out.stdout.matches("INSERT INTO").count();
    assert!(
        (1..500).contains(&inserts),
        "chain truncated to head-page rows, got {inserts}"
    );
    assert_eq!(
        out.stderr.lines().count(),
        1,
        "exactly one warning line: {:?}",
        out.stderr
    );
    assert!(
        out.stderr.contains("items"),
        "names table: {:?}",
        out.stderr
    );
    assert!(
        out.stderr.contains(&format!("tail page {tail}")),
        "names catalog tail page: {:?}",
        out.stderr
    );
    assert!(
        out.stderr.contains(&format!("ends at page {head}")),
        "names chain terminal page: {:?}",
        out.stderr
    );
    assert!(
        out.stderr.contains("incomplete") || out.stderr.contains("damaged"),
        "states backup may be incomplete / damaged: {:?}",
        out.stderr
    );
    assert!(
        !out.stdout.contains("warning")
            && !out.stdout.contains("incomplete")
            && !out.stdout.contains("damaged"),
        "stdout stays pure SQL"
    );
}

/// R-open S1：裸名缺失库拒绝 —— exit 1、点名库与 `rtsql new` 指引、零文件创建。
#[test]
fn test_main_command_missing_db_bare_name_rejected() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["typo", "SELECT 1"]);
    assert_eq!(out.code, Some(1), "output: {:?}", out.stderr);
    assert!(
        out.stderr.contains("typo") && out.stderr.contains("rtsql new typo"),
        "names db and guides `rtsql new`: {:?}",
        out.stderr
    );
    assert!(
        !dir.path().join("db").join("typo.db").exists(),
        "no file created"
    );
}

/// R-open S2：路径模式缺失拒绝 —— exit 1、零创建（父目录已存在，RED 态
/// 该形态会静默建库）。
#[test]
fn test_main_command_missing_db_path_mode_rejected() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["./db/nope.db", "SELECT 1"]);
    assert_eq!(out.code, Some(1), "output: {:?}", out.stderr);
    assert!(
        !dir.path().join("db").join("nope.db").exists(),
        "no file created"
    );
    // 父目录缺失形态：同样 exit 1 且不创建目录（守卫面，两态均不得创建）。
    let out = run_cli(dir.path(), &["./db/nested/x.db", "SELECT 1"]);
    assert_eq!(out.code, Some(1), "output: {:?}", out.stderr);
    assert!(!dir.path().join("db").join("nested").exists());
}

/// R-open：`--key` 组合缺失 → exit 1 且不得走加密建库路径，零文件。
#[test]
fn test_main_command_missing_db_with_key_rejected() {
    let dir = fixture();
    let out = run_cli(
        dir.path(),
        &["enc_typo", "SELECT 1", "--key", "test-key-123"],
    );
    assert_eq!(out.code, Some(1), "output: {:?}", out.stderr);
    assert!(
        !dir.path().join("db").join("enc_typo.db").exists(),
        "no file created (encrypted-create path must not run)"
    );
}

/// R-open S3：`new` 创建后主命令可用（new 通道不受影响；零回归护栏）。
#[test]
fn test_new_then_main_command_works() {
    let dir = fixture();
    let out = run_cli(dir.path(), &["new", "typo"]);
    assert_eq!(out.code, Some(0), "new still creates: {:?}", out.stderr);
    let out = run_cli(dir.path(), &["typo", "SELECT 1"]);
    assert_eq!(
        out.code,
        Some(0),
        "main command after new: {:?}",
        out.stderr
    );
}

/// T7（change 2026-10-04-external-review-gaps R7/S28）：无 sqlstate 的
/// General/Usage 错误——`--format json` 下单行 JSON 错误对象**省略**
/// `sqlstate` 字段；文本模式不加 suffix；退出码矩阵零变化。
#[test]
fn cli_error_without_sqlstate_omits_field_and_suffix() {
    let dir = TempDir::new().unwrap();

    // General（缺库显式拒绝，exit 1）：JSON 对象无 sqlstate 字段。
    let json = run_cli(dir.path(), &["--format", "json", "missing.db", "SELECT 1"]);
    assert_eq!(json.code, Some(1), "missing db: {}", json.stderr);
    assert!(
        json.stderr.contains(r#""error""#),
        "json error object emitted: {}",
        json.stderr
    );
    assert!(
        !json.stderr.contains("sqlstate"),
        "sqlstate must be omitted when absent: {}",
        json.stderr
    );

    // 文本模式（显式 table）：无 suffix，指引文案保持。
    let text = run_cli(dir.path(), &["--format", "table", "missing.db", "SELECT 1"]);
    assert_eq!(text.code, Some(1), "missing db: {}", text.stderr);
    assert!(
        text.stderr.contains("rtsql new"),
        "guidance preserved: {}",
        text.stderr
    );
    assert!(
        !text.stderr.contains("SQLSTATE"),
        "no suffix without sqlstate: {}",
        text.stderr
    );

    // Usage（--readonly × 生命周期子命令，exit 2）：JSON 对象省略字段。
    let usage = run_cli(
        dir.path(),
        &["--format", "json", "--readonly", "new", "x.db"],
    );
    assert_eq!(usage.code, Some(2), "usage: {}", usage.stderr);
    assert!(
        usage.stderr.contains(r#""error""#) && !usage.stderr.contains("sqlstate"),
        "usage json omits sqlstate: {}",
        usage.stderr
    );
}

// ===========================================================================
// Iteration 004 T6（ISS10–13）：文案四点——help 无内部标记、错误前缀单层、
// busy-timeout env 代码侧校验（沿 RTSQL_WAL_CHECKPOINT_BYTES 先例；
// RTSQL_KEY 空值族由 key_empty_exit_2 既有覆盖）。
// ===========================================================================

/// ISS10：--help 与子命令帮助均为用户视角，无内部任务编号/提案标记。
#[test]
fn help_text_has_no_internal_markers() {
    let dir = fixture();
    for args in [
        &["--help"][..],
        &["new", "--help"][..],
        &["dump", "--help"][..],
    ] {
        let out = run_cli(dir.path(), args);
        assert_eq!(
            out.code,
            Some(0),
            "help failed for {args:?}: {}",
            out.stderr
        );
        for marker in ["MS28", "MS26", "proposal", "ISS", "T1：", "Iteration"] {
            assert!(
                !out.stdout.contains(marker),
                "{args:?} help must not leak internal marker {marker:?}: {}",
                out.stdout
            );
        }
    }
}

/// ISS11：解析类错误恰一层 `Parse error:`——文本级漏斗（裸 SQL）与
/// 计划级漏斗（ParseError 变体经 PlanFailure）两条路径均无双层嵌套。
#[test]
fn parse_error_prefix_is_single_layer_all_paths() {
    let dir = fixture();
    run_cli(dir.path(), &["new", "app"]);
    run_cli(
        dir.path(),
        &["app", "CREATE TABLE t (id INT PRIMARY KEY, v INT)"],
    );

    // 文本级漏斗：sqlparser 裸错误 → 单层前缀（默认 JSON 错误对象）。
    let out = run_cli(dir.path(), &["app", "SELEC id FROM t"]);
    assert_eq!(out.code, Some(3), "parse must fail: {}", out.stderr);
    let parsed = parse_json_stderr(&out.stderr);
    let msg = parsed["error"].as_str().unwrap_or("");
    assert!(
        !msg.contains("Parse error: Parse error:"),
        "double parse prefix: {msg}"
    );
    assert!(
        !msg.contains("Plan error:"),
        "plan prefix must not wrap parse errors: {msg}"
    );
    assert!(msg.contains("Parse error"), "single prefix kept: {msg}");

    // 计划级漏斗：ParseError 变体（第二重门）不再叠加 `Plan error:`。
    let out = run_cli(dir.path(), &["app", "UPDATE t SET v = 1 WHERE v = 2"]);
    assert_eq!(out.code, Some(3), "plan must fail: {}", out.stderr);
    let parsed = parse_json_stderr(&out.stderr);
    let msg = parsed["error"].as_str().unwrap_or("");
    assert!(
        !msg.contains("Plan error: Parse error:"),
        "double layer via PlanFailure: {msg}"
    );
    assert!(
        msg.contains("Parse error: UPDATE requires primary key equality in WHERE clause"),
        "single-layer plan parse error: {msg}"
    );
}

/// ISS13：RTSQL_BUSY_TIMEOUT 代码侧校验——非法值在开库前 exit 2 且点名
/// 变量名与回显值；显式 flag 优先于 env；合法值（含 0）正常生效。
#[test]
fn busy_timeout_env_code_side_validation() {
    let dir = fixture();
    run_cli(dir.path(), &["new", "app"]);

    // 非法值：exit 2 + 点名环境变量与非法值（零副作用——库未打开）。
    let out = run_cli_env(
        dir.path(),
        &[("RTSQL_BUSY_TIMEOUT", "abc")],
        &["app", "SELECT 1"],
    );
    assert_eq!(
        out.code,
        Some(2),
        "invalid env must exit 2: {} {}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("RTSQL_BUSY_TIMEOUT") && out.stderr.contains("abc"),
        "error must name the env var and echo the value: {}",
        out.stderr
    );

    // flag 显式值优先：env 非法但 flag 合法 → 命令正常执行。
    let out = run_cli_env(
        dir.path(),
        &[("RTSQL_BUSY_TIMEOUT", "abc")],
        &["app", "--busy-timeout", "50", "SELECT 1"],
    );
    assert_eq!(
        out.code,
        Some(0),
        "explicit flag must win over env: {} {}",
        out.stdout,
        out.stderr
    );

    // 合法值（0 = 不额外等待）正常生效。
    let out = run_cli_env(
        dir.path(),
        &[("RTSQL_BUSY_TIMEOUT", "0")],
        &["app", "SELECT 1"],
    );
    assert_eq!(
        out.code,
        Some(0),
        "valid env must apply: {} {}",
        out.stdout,
        out.stderr
    );
}

/// 从 stderr 解析单行 JSON 错误对象（CLI JSON 渲染契约）。
fn parse_json_stderr(stderr: &str) -> serde_json::Value {
    serde_json::from_str(stderr.trim())
        .unwrap_or_else(|e| panic!("stderr is not JSON: {e}: {stderr}"))
}
