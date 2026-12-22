//! MS66 Iteration 004 — 库模式 dump/restore 入口（T16、T17）
//!
//! change: 2026-12-04-ms66-non-int-key-encoding
//!
//! R11/S18/S19/S23：`Database::dump_sql` 库导出与 `rtsql dump` 标准输出逐字
//! 节一致；空库返回空文本；断链告警随返回值交付且与 CLI stderr 同文本；
//! dump→restore 往返后非 INT 主键、列级与组合 UNIQUE、CHECK、DEFAULT 语义
//! 保持，`check_integrity` 无 error 级 finding。
//! R12/S20/S21/S22：`Database::restore_sql` 按 CLI 语义恢复空库——非空目标
//! 拒绝（只有视图视为空）、解析失败零执行、逐条 auto-commit 失败即停且前序
//! 语句保持已提交、只读句柄在首条写语句失败。
//! S24：纯库面用例不加 feature 门；CLI 对照用例按既有惯例加 `cli` 门
//! （`CARGO_BIN_EXE_rtsql` 依赖 `cli` feature 构建产物）。

use rtsql::database::Database;
use rtsql::result::value_to_json;
use rtsql::result::SqlOutcome;
use rtsql::storage::integrity::{check_integrity, FindingSeverity};
use tempfile::{tempdir, TempDir};

fn db_path(dir: &TempDir) -> std::path::PathBuf {
    dir.path().join("test.db")
}

/// 建库语句断言成功（错误面直接消费 `SqlError`，不经网络协议词表）。
async fn exec_ok(db: &Database, sql: &str) {
    if let Err(e) = db.execute_sql(sql).await {
        panic!("setup statement failed: {sql:?} -> {}", e.message);
    }
}

/// 查询行集转 JSON（与 CLI 消费面同源的 `value_to_json`）。
async fn query_json(db: &Database, sql: &str) -> Vec<Vec<serde_json::Value>> {
    match db.execute_sql(sql).await {
        Ok(SqlOutcome::Rows { rows, .. }) => rows
            .into_iter()
            .map(|row| row.into_iter().map(value_to_json).collect())
            .collect(),
        other => panic!("query {sql:?} expected rows, got {other:?}"),
    }
}

/// 断言查询恰好返回单值。
async fn query_scalar_json(db: &Database, sql: &str) -> serde_json::Value {
    let rows = query_json(db, sql).await;
    assert_eq!(rows.len(), 1, "query {sql:?} must return one row");
    assert_eq!(rows[0].len(), 1, "query {sql:?} must return one column");
    rows[0][0].clone()
}

/// 预期语句失败且错误文本含 needle。
async fn expect_error(db: &Database, sql: &str, needle: &str) {
    match db.execute_sql(sql).await {
        Err(e) => assert!(
            e.message.contains(needle),
            "expected error containing {needle:?}, got: {}",
            e.message
        ),
        other => panic!("expected error containing {needle:?}, got {other:?}"),
    }
}

/// 往返夹具：非 INT（TEXT）主键 + 列级 TEXT UNIQUE + 组合 UNIQUE + CHECK +
/// DEFAULT（数值与日期族类型化字面量）+ BLOB 列；行含 NULL、DEFAULT 填充、
/// 日期族与 BLOB 值。
async fn seed_products(path: &std::path::Path) {
    let db = Database::open(path).await.unwrap();
    exec_ok(
        &db,
        "CREATE TABLE products (sku TEXT PRIMARY KEY, label TEXT UNIQUE, qty INT, \
         reserved INT, price FLOAT DEFAULT 0.5, made DATE DEFAULT DATE '2024-01-02', \
         payload BLOB, UNIQUE (qty, reserved), CHECK (price >= 0))",
    )
    .await;
    exec_ok(
        &db,
        "INSERT INTO products VALUES ('A1', 'alpha', 1, 10, 2.5, DATE '2024-06-15', X'6869')",
    )
    .await;
    exec_ok(
        &db,
        "INSERT INTO products (sku, label, qty, reserved, payload) VALUES ('B2', NULL, 1, 11, NULL)",
    )
    .await;
    exec_ok(
        &db,
        "INSERT INTO products VALUES ('C3', 'gamma', NULL, NULL, NULL, NULL, X'00')",
    )
    .await;
    db.close().await.unwrap();
    drop(db); // close(&self) 不释放 advisory 锁，显式 drop 后才能重开
}

/// R11/S19（T16 First test）：库导出 → 库导入往返——非 INT 主键、列级与组合
/// UNIQUE、CHECK、DEFAULT（含日期族类型化字面量）、BLOB 语义在重开后保持；
/// `check_integrity` 无 error 级 finding。
#[tokio::test]
async fn library_dump_restore_roundtrip_keeps_non_int_keys() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("source.db");
    seed_products(&source).await;

    // 库导出：DDL 渲染非 INT 主键、列级 UNIQUE、组合 UNIQUE、CHECK、DEFAULT。
    let source_db = Database::open(&source).await.unwrap();
    let dump = source_db.dump_sql().await.expect("dump_sql failed");
    assert!(
        dump.warnings.is_empty(),
        "clean db must not warn: {:?}",
        dump.warnings
    );
    assert!(
        dump.sql.contains("\"sku\" TEXT PRIMARY KEY"),
        "explicit non-INT PK must render: {:?}",
        dump.sql
    );
    assert!(
        dump.sql.contains("\"label\" TEXT UNIQUE"),
        "column-level TEXT UNIQUE must render: {:?}",
        dump.sql
    );
    assert!(
        dump.sql.contains("UNIQUE (\"qty\", \"reserved\")"),
        "composite UNIQUE must render: {:?}",
        dump.sql
    );
    assert!(
        dump.sql.contains("CHECK (price >= 0)"),
        "CHECK must render: {:?}",
        dump.sql
    );
    assert!(
        dump.sql.contains("DEFAULT DATE '2024-01-02'"),
        "date-family DEFAULT must render as typed literal: {:?}",
        dump.sql
    );
    source_db.close().await.unwrap();
    drop(source_db);

    // 库导入：新空库恢复导出文本。
    let restored = dir.path().join("restored.db");
    let restored_db = Database::open(&restored).await.unwrap();
    restored_db
        .restore_sql(&dump.sql)
        .await
        .expect("restore_sql failed");
    restored_db.close().await.unwrap();
    drop(restored_db);

    // 重开后语义保持：非 INT 主键重复拒绝、等值命中。
    let db = Database::open(&restored).await.unwrap();
    expect_error(&db, "INSERT INTO products VALUES ('A1', 'dup', 9, 9, 1, NULL, NULL)", "Duplicate").await;
    expect_error(
        &db,
        "INSERT INTO products VALUES ('X9', 'alpha', 9, 9, 1, NULL, NULL)",
        "Duplicate",
    )
    .await;
    // 组合 UNIQUE：(1, 10) 已被 A1 占用。
    expect_error(
        &db,
        "INSERT INTO products VALUES ('Y9', 'y', 1, 10, 1, NULL, NULL)",
        "Duplicate",
    )
    .await;
    assert_eq!(
        query_json(&db, "SELECT label FROM products WHERE sku = 'B2'").await,
        vec![vec![serde_json::Value::Null]],
        "equality hit on non-INT pk"
    );
    // DEFAULT 字面量随 dump→restore 往返：B2 行的 price/made 由建表 DEFAULT 填充，
    // 类型化日期字面量恢复后等值命中。
    assert_eq!(
        query_scalar_json(&db, "SELECT price FROM products WHERE sku = 'B2'").await,
        serde_json::json!(0.5),
        "numeric DEFAULT round-trips"
    );
    assert_eq!(
        query_scalar_json(&db, "SELECT COUNT(*) FROM products WHERE made = DATE '2024-01-02'")
            .await,
        serde_json::json!(1),
        "date-family DEFAULT round-trips as typed literal"
    );
    // CHECK 在恢复后的库继续强制。
    expect_error(
        &db,
        "INSERT INTO products VALUES ('Z9', 'z', 5, 5, -1, NULL, NULL)",
        "CHECK",
    )
    .await;
    // BLOB 往返保真（查询面 value_to_json 渲染裸 hex；dump 面由
    // blob_sql_literal 包 X''——两通道各按既有词表）。
    assert_eq!(
        query_scalar_json(&db, "SELECT payload FROM products WHERE sku = 'C3'").await,
        serde_json::json!("00"),
        "blob value round-trips"
    );
    // 往返后结构完整：无 error 级 finding。
    let report = check_integrity(&db.buffer_pool, &db.table_manager).await.unwrap();
    assert!(
        report
            .findings
            .iter()
            .all(|f| f.severity != FindingSeverity::Error),
        "restored db must have no error-level findings: {:?}",
        report.findings
    );
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// S18/R13（T16 First test，`cli` 门控）：同一库文件经真实 `rtsql dump` 与
/// `dump_sql` 导出文本逐字节相等；空库两侧均为空文本、零告警；库入口不写
/// stderr。
#[cfg(feature = "cli")]
#[tokio::test]
async fn library_dump_matches_cli_dump_byte_for_byte() {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    fn run_cli(dir: &std::path::Path, args: &[&str]) -> (Option<i32>, String, String) {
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
                    return (status.code(), stdout, stderr);
                }
                None => {
                    if Instant::now() > deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        panic!("rtsql did not exit within 60s");
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
    }

    let dir = tempdir().unwrap();

    // 有表库：库导出与 CLI stdout 逐字节相等；库入口零告警。
    let populated = dir.path().join("populated.db");
    seed_products(&populated).await;
    let (code, stdout, stderr) = run_cli(dir.path(), &["dump", populated.to_str().unwrap()]);
    assert_eq!(code, Some(0), "cli dump failed: {stderr}");
    let db = Database::open(&populated).await.unwrap();
    let dump = db.dump_sql().await.expect("dump_sql failed");
    assert!(
        dump.warnings.is_empty(),
        "library export must not warn: {:?}",
        dump.warnings
    );
    db.close().await.unwrap();
    assert_eq!(
        stdout, dump.sql,
        "library export must equal `rtsql dump` stdout byte for byte"
    );

    // 空库：两侧均为空文本、零告警。
    let empty = dir.path().join("empty.db");
    {
        let db = Database::open(&empty).await.unwrap();
        db.close().await.unwrap();
        drop(db);
    }
    let (code, stdout, stderr) = run_cli(dir.path(), &["dump", empty.to_str().unwrap()]);
    assert_eq!(code, Some(0), "cli dump failed: {stderr}");
    assert_eq!(stdout, "", "cli dump of empty db must print nothing");
    let db = Database::open(&empty).await.unwrap();
    let dump = db.dump_sql().await.expect("dump_sql failed");
    assert_eq!(dump.sql, "", "empty db must dump empty sql");
    assert!(
        dump.warnings.is_empty(),
        "empty db must produce no warnings"
    );
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// S23（T16 断链对照，`cli` 门控）：`break_chain_at_head` 构造断链后，
/// `dump_sql` 的 `warnings` 与 CLI stderr 同文本、`sql` 不含告警且可达部分
/// 继续导出、CLI 退出码 0。
#[cfg(feature = "cli")]
#[tokio::test]
async fn library_dump_broken_chain_warning_matches_cli_stderr() {
    use rtsql::storage::HEADER_SIZE;
    use std::io::{Read, Seek, SeekFrom, Write};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    async fn seed_multi_page_db(path: &std::path::Path) -> (u64, u64) {
        let db = Database::open(path).await.unwrap();
        db.execute_sql("CREATE TABLE items (id INT PRIMARY KEY, val STRING)")
            .await
            .expect("create items");
        // 大行值 × 多行使数据链跨页（head ≠ catalog tail）。
        let mut insert = String::with_capacity(300 * 48);
        insert.push_str("INSERT INTO items (id, val) VALUES ");
        for i in 1..=300 {
            if i > 1 {
                insert.push(',');
            }
            insert.push_str(&format!("({i}, 'v{i:0>32}')"));
        }
        db.execute_sql(&insert).await.expect("bulk insert");
        db.close().await.unwrap();
        drop(db);
        let reopened = Database::open(path).await.unwrap();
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
    /// 「链终止 = head ≠ catalog tail」断链形态（cli_test 同款夹具）。
    fn break_chain_at_head(path: &std::path::Path, head: u64) {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .expect("open db file for patching");
        f.seek(SeekFrom::Start(HEADER_SIZE as u64 + head * 4096 + 5))
            .expect("seek to head page header");
        f.write_all(&0u32.to_le_bytes())
            .expect("patch next_page_id to 0");
    }

    fn run_cli(dir: &std::path::Path, args: &[&str]) -> (Option<i32>, String, String) {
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
                    return (status.code(), stdout, stderr);
                }
                None => {
                    if Instant::now() > deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        panic!("rtsql did not exit within 60s");
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
    }

    let dir = tempdir().unwrap();
    let path = dir.path().join("chain.db");
    let (head, tail) = seed_multi_page_db(&path).await;
    break_chain_at_head(&path, head);

    let (code, stdout, stderr) = run_cli(dir.path(), &["dump", path.to_str().unwrap()]);
    assert_eq!(code, Some(0), "cli dump rc stays 0: {stderr}");
    assert_eq!(
        stderr.lines().count(),
        1,
        "exactly one warning line: {stderr:?}"
    );
    assert!(stdout.contains("INSERT INTO"), "reachable part exported");

    let db = Database::open(&path).await.unwrap();
    let dump = db.dump_sql().await.expect("dump_sql failed");
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
    assert_eq!(dump.warnings.len(), 1, "one library warning");
    assert_eq!(
        dump.warnings[0],
        stderr.trim_end(),
        "library warning must match CLI stderr text"
    );
    assert!(
        dump.warnings[0].contains(&format!("tail page {tail}")),
        "names catalog tail page: {:?}",
        dump.warnings[0]
    );
    assert!(
        dump.warnings[0].contains(&format!("ends at page {head}")),
        "names chain terminal page: {:?}",
        dump.warnings[0]
    );
    assert!(
        !dump.sql.contains("warning"),
        "sql stays pure SQL: {:?}",
        dump.sql
    );
    assert!(
        dump.sql.contains("CREATE TABLE") && dump.sql.contains("INSERT INTO"),
        "reachable part still exported"
    );
    let cli_inserts = stdout.matches("INSERT INTO").count();
    let lib_inserts = dump.sql.matches("INSERT INTO").count();
    assert_eq!(
        cli_inserts, lib_inserts,
        "both channels export the same reachable rows"
    );
    assert!(
        (1..300).contains(&cli_inserts),
        "chain truncated to head-page rows, got {cli_inserts}"
    );
}

/// S20/R12（T17 First test）：含基表的库导入任意文本报错点名非空（message
/// 与 CLI 文案同一构造、sqlstate None）、目标库无变化；只有视图的库视为空、
/// 可正常导入。
#[tokio::test]
async fn library_restore_rejects_nonempty_target() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("nonempty.db");
    {
        let db = Database::open(&path).await.unwrap();
        exec_ok(&db, "CREATE TABLE keep (id INT PRIMARY KEY)").await;
        exec_ok(&db, "INSERT INTO keep VALUES (7)").await;
        db.close().await.unwrap();
        drop(db);
    }
    let db = Database::open(&path).await.unwrap();
    let err = db
        .restore_sql("CREATE TABLE t (id INT);\nINSERT INTO t VALUES (1);\n")
        .await
        .expect_err("non-empty target must be rejected");
    assert_eq!(
        err.message,
        format!(
            "{} is not empty; restore requires an empty database",
            path.display()
        ),
        "message must match the CLI wording with the db path"
    );
    assert_eq!(err.sqlstate, None, "non-empty rejection carries no sqlstate");
    // 目标库无变化：keep 仍在且只有种子一行；t 未创建。
    assert_eq!(
        query_scalar_json(&db, "SELECT COUNT(*) FROM keep").await,
        serde_json::json!(1)
    );
    expect_error(&db, "SELECT COUNT(*) FROM t", "not found").await;
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
    drop(db);

    // 只有视图的库视为空：建表 → 建视图 → 删基表，catalog 只剩视图行。
    let vpath = dir.path().join("viewonly.db");
    {
        let db = Database::open(&vpath).await.unwrap();
        exec_ok(&db, "CREATE TABLE base (id INT)").await;
        exec_ok(&db, "INSERT INTO base VALUES (1)").await;
        exec_ok(&db, "CREATE VIEW vy AS SELECT id FROM base").await;
        exec_ok(&db, "DROP TABLE base").await;
        // 视图行在 catalog，基表已无。
        let tables = db
            .table_manager
            .catalog()
            .scan_tables()
            .await
            .unwrap();
        assert!(
            tables.iter().all(|t| t.kind != rtsql::storage::catalog::CatalogKind::Table),
            "fixture must leave view rows only: {:?}",
            tables
        );
        db.close().await.unwrap();
        drop(db);
    }
    let db = Database::open(&vpath).await.unwrap();
    db.restore_sql("CREATE TABLE t (id INT);\nINSERT INTO t VALUES (5);\n")
        .await
        .expect("view-only db counts as empty");
    assert_eq!(
        query_scalar_json(&db, "SELECT COUNT(*) FROM t").await,
        serde_json::json!(1),
        "import into view-only db succeeds"
    );
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// S21（T17）：解析失败返回解析错误（sqlstate None）、零执行、库仍空。
#[tokio::test]
async fn library_restore_parse_failure_executes_nothing() {
    let dir = tempdir().unwrap();
    let path = db_path(&dir);
    let db = Database::open(&path).await.unwrap();
    // 第二条语法错误：parse_stage 全串解析，零执行。
    let err = db
        .restore_sql("CREATE TABLE a (id INT);\nCREATE TABLE b (id INT;")
        .await
        .expect_err("parse failure must reject the whole batch");
    assert!(
        err.message.starts_with("Parse error: "),
        "parse failure message must carry the single `Parse error:` prefix: {}",
        err.message
    );
    assert_eq!(err.sqlstate, None, "parse failure carries no sqlstate");
    // 库仍空：两条语句都未执行。
    let tables = db.table_manager.catalog().scan_tables().await.unwrap();
    assert!(
        tables.iter().all(|t| t.kind != rtsql::storage::catalog::CatalogKind::Table),
        "no table may exist after a failed parse: {:?}",
        tables
    );
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// S22（T17）：第 k 条失败文案 `"statement k of n failed …"` 形状（含前缀
/// 注记与 ≤200 字符语句文本），前序已提交、后继未执行、重开可见；sqlstate
/// 如实转发——主键重复在既有执行面无分类（None），CHECK 违反带 23514。
#[tokio::test]
async fn library_restore_statement_failure_stops_and_keeps_prefix() {
    let dir = tempdir().unwrap();

    // 主键重复臂：第 2 条（多行 INSERT 第二元组重复）失败。
    let path = dir.path().join("midfail.db");
    {
        let db = Database::open(&path).await.unwrap();
        let err = db
            .restore_sql(
                "CREATE TABLE t (id INT PRIMARY KEY);\n\
                 INSERT INTO t VALUES (1), (1);\n\
                 INSERT INTO t VALUES (3);",
            )
            .await
            .expect_err("duplicate key must fail statement 2");
        assert!(
            err.message.contains("statement 2 of 3 failed"),
            "error must locate the failing statement: {}",
            err.message
        );
        assert!(
            err.message.contains("previous statement(s) were committed"),
            "auto-commit context must note prior statements took effect: {}",
            err.message
        );
        assert!(
            err.message.contains("statement: INSERT INTO t VALUES (1), (1)"),
            "error must quote the failing statement text: {}",
            err.message
        );
        assert!(
            err.message.contains("Duplicate key"),
            "error must carry the engine failure text: {}",
            err.message
        );
        assert_eq!(
            err.sqlstate, None,
            "duplicate-key failures carry no classification in the existing execute face"
        );
        // 第 1 条已提交、第 3 条未执行：表存在且为空（语句 2 整体中止）。
        assert_eq!(
            query_scalar_json(&db, "SELECT COUNT(*) FROM t").await,
            serde_json::json!(0)
        );
        db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
        drop(db);
    }
    // 重开可见：表 t 存在（前缀已提交），行 3 不存在（后继未执行）。
    let db = Database::open(&path).await.unwrap();
    assert_eq!(
        query_scalar_json(&db, "SELECT COUNT(*) FROM t").await,
        serde_json::json!(0),
        "statement 1 (CREATE) committed and visible after reopen"
    );
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
    drop(db);

    // sqlstate 如实转发臂：CHECK 违反带既有 23514 分类。
    let cpath = dir.path().join("checkfail.db");
    let db = Database::open(&cpath).await.unwrap();
    let err = db
        .restore_sql(
            "CREATE TABLE c (v INT CHECK (v > 0));\nINSERT INTO c VALUES (-1);",
        )
        .await
        .expect_err("check violation must fail statement 2");
    assert!(
        err.message.contains("statement 2 of 2 failed"),
        "error must locate the failing statement: {}",
        err.message
    );
    assert_eq!(
        err.sqlstate.as_deref(),
        Some("23514"),
        "check violation forwards the existing classification"
    );
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// S19/S22（T17）：只读句柄导入在首条写语句失败，错误定位到该语句，库无
/// 变化（只读门在既有 execute 面生效，不新增前置检查）。
#[tokio::test]
async fn library_restore_readonly_handle_fails_at_first_write() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("ro.db");
    {
        let db = Database::open(&path).await.unwrap();
        db.close().await.unwrap();
        drop(db);
    }
    let db = Database::open_readonly(&path).await.unwrap();
    let err = db
        .restore_sql("CREATE TABLE t (id INT);\nINSERT INTO t VALUES (1);\n")
        .await
        .expect_err("readonly handle must reject the first write statement");
    assert!(
        err.message.contains("statement 1 of 2 failed"),
        "error must locate the first (write) statement: {}",
        err.message
    );
    // 库无变化：catalog 仍无基表。
    let tables = db.table_manager.catalog().scan_tables().await.unwrap();
    assert!(
        tables.iter().all(|t| t.kind != rtsql::storage::catalog::CatalogKind::Table),
        "readonly target must stay unchanged: {:?}",
        tables
    );
    // 只读会话无 wal_buffer（`None`），drop 即释放句柄。
    drop(db);
}
