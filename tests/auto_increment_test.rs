//! MS61 Iteration 001 — INTEGER PRIMARY KEY AUTOINCREMENT 全链路生效
//!
//! change: ms61-sql-declarations-and-system-tables（Iteration 001 T5）
//!
//! Scenario mapping (requirement → scenario → test):
//!   R7-S11 省略主键列插入分配 1、2            autoincrement_pk_allocates_distinct_values
//!   R7-R9-S12/S13 显式值推进/NULL 主键位分配  explicit_values_advance_counter
//!   R8-S15/S16 reopen 推导已提交最大          counter_derives_from_table_max_after_reopen
//!   R8-S23 i64::MAX 溢出点名、零副作用        autoincrement_counter_overflow_is_named_error
//!   R16-S23 显式 i64::MAX 首插耗尽（ISS57）   explicit_max_first_insert_exhausts_counter
//!   （S27 断言随 T5-d 落入本文件）

#![cfg(all(feature = "network", feature = "cli"))]
use rtsql::database::Database;
use rtsql::network::protocol::{to_response, Response};
use std::path::PathBuf;
use tempfile::{tempdir, TempDir};

fn db_path(dir: &TempDir) -> PathBuf {
    dir.path().join("test")
}

async fn expect_affected(db: &Database, sql: &str, count: u64) {
    match to_response(db.execute_sql(sql).await) {
        Response::AffectedRows { count: c } => assert_eq!(c, count, "{sql}"),
        other => panic!("Expected AffectedRows({count}) for {sql}, got {:?}", other),
    }
}

fn query_rows(resp: Response, what: &str) -> Vec<Vec<serde_json::Value>> {
    match resp {
        Response::QueryResult { rows } => rows,
        other => panic!("{what}: expected QueryResult, got {other:?}"),
    }
}

/// S11（R7）：INTEGER PRIMARY KEY AUTOINCREMENT 建表成功；两行省略主键列
/// 插入各分配互不相同的递增值 1、2。
#[tokio::test]
async fn autoincrement_pk_allocates_distinct_values() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    expect_affected(
        &db,
        "CREATE TABLE t (id INTEGER PRIMARY KEY AUTOINCREMENT, b TEXT)",
        0,
    )
    .await;
    expect_affected(&db, "INSERT INTO t (b) VALUES ('first')", 1).await;
    expect_affected(&db, "INSERT INTO t (b) VALUES ('second')", 1).await;

    let rows = query_rows(
        to_response(db.execute_sql("SELECT id FROM t ORDER BY id").await),
        "select ids",
    );
    assert_eq!(
        rows,
        vec![vec![serde_json::json!(1)], vec![serde_json::json!(2)]],
        "omitted AUTOINCREMENT pk must allocate 1 then 2"
    );
    db.close().await.unwrap();
}

/// S12/S13（R7–R9）：显式 Int 值被接受且其后自动分配严格大于它；显式 NULL
/// 主键位被分配（不再落无键行）。
#[tokio::test]
async fn explicit_values_advance_counter() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    expect_affected(
        &db,
        "CREATE TABLE t (id INTEGER PRIMARY KEY AUTOINCREMENT, b TEXT)",
        0,
    )
    .await;

    // S12：显式 10 被接受
    expect_affected(&db, "INSERT INTO t (id, b) VALUES (10, 'explicit')", 1).await;
    // S12：随后省略列分配 11（严格大于显式值）
    expect_affected(&db, "INSERT INTO t (b) VALUES ('auto')", 1).await;
    let rows = query_rows(
        to_response(db.execute_sql("SELECT id FROM t WHERE b = 'auto'").await),
        "auto after explicit 10",
    );
    assert_eq!(
        rows[0][0],
        serde_json::json!(11),
        "auto allocation must exceed the explicit value"
    );

    // S13：显式 NULL 主键位被分配
    expect_affected(&db, "INSERT INTO t (id, b) VALUES (NULL, 'null-slot')", 1).await;
    let rows = query_rows(
        to_response(db.execute_sql("SELECT id FROM t WHERE b = 'null-slot'").await),
        "null pk slot",
    );
    assert_eq!(rows[0][0], serde_json::json!(12), "NULL pk slot must allocate");
    db.close().await.unwrap();
}

/// S15/S16（R8）：close→reopen 后计数器从已提交表内容推导——已提交最大值
/// 不再分配（下一分配 = 已提交最大 + 1）；显式值同样参与推导（变体：显式
/// 10 后 reopen，下一分配 11）。
#[tokio::test]
async fn counter_derives_from_table_max_after_reopen() {
    let dir = tempdir().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open(&path).await.unwrap();
        expect_affected(
            &db,
            "CREATE TABLE t (id INTEGER PRIMARY KEY AUTOINCREMENT, b TEXT)",
            0,
        )
        .await;
        expect_affected(&db, "INSERT INTO t (b) VALUES ('a')", 1).await;
        expect_affected(&db, "INSERT INTO t (b) VALUES ('b')", 1).await;
        db.close().await.unwrap();
    }
    {
        let db = Database::open(&path).await.unwrap();
        expect_affected(&db, "INSERT INTO t (b) VALUES ('c')", 1).await;
        let rows = query_rows(
            to_response(db.execute_sql("SELECT id FROM t WHERE b = 'c'").await),
            "reopen allocation",
        );
        assert_eq!(
            rows[0][0],
            serde_json::json!(3),
            "reopen must derive from committed max: next = 3"
        );
        db.close().await.unwrap();
    }
    // 变体：显式 10 参与重启推导
    {
        let db = Database::open(&path).await.unwrap();
        expect_affected(&db, "INSERT INTO t (id, b) VALUES (10, 'd')", 1).await;
        db.close().await.unwrap();
    }
    {
        let db = Database::open(&path).await.unwrap();
        expect_affected(&db, "INSERT INTO t (b) VALUES ('e')", 1).await;
        let rows = query_rows(
            to_response(db.execute_sql("SELECT id FROM t WHERE b = 'e'").await),
            "allocation after explicit 10 reopen",
        );
        assert_eq!(
            rows[0][0],
            serde_json::json!(11),
            "explicit 10 must lift the derived counter: next = 11"
        );
        db.close().await.unwrap();
    }
}

/// S23（R8/A6）：计数器越过 i64::MAX 点名错误、语句零副作用、不回绕为负。
/// 边界值 i64::MAX 本身可分配；其后分配尝试报
/// `AUTOINCREMENT counter overflow for table '<表名>'`，溢出语句未写入。
#[tokio::test]
async fn autoincrement_counter_overflow_is_named_error() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    expect_affected(
        &db,
        "CREATE TABLE t (id INTEGER PRIMARY KEY AUTOINCREMENT, b TEXT)",
        0,
    )
    .await;

    // 显式 MAX-1 使下一分配恰为 i64::MAX（边界值可分配）
    expect_affected(
        &db,
        "INSERT INTO t (id, b) VALUES (9223372036854775806, 'max-1')",
        1,
    )
    .await;
    expect_affected(&db, "INSERT INTO t (b) VALUES ('max')", 1).await;
    let rows = query_rows(
        to_response(db.execute_sql("SELECT id FROM t WHERE b = 'max'").await),
        "boundary allocation",
    );
    assert_eq!(
        rows[0][0],
        serde_json::json!(9223372036854775807i64),
        "i64::MAX itself is allocatable"
    );

    // 越过 i64::MAX：点名错误（含表名），不回绕为负
    match to_response(db.execute_sql("INSERT INTO t (b) VALUES ('never')").await) {
        Response::Error { message, .. } => assert!(
            message.contains("AUTOINCREMENT counter overflow for table 't'"),
            "overflow must be named with the table, got: {message}"
        ),
        other => panic!("Expected named overflow error, got {other:?}"),
    }

    // 语句零副作用：溢出行未写入，已有行完好
    let rows = query_rows(
        to_response(db.execute_sql("SELECT COUNT(*) FROM t").await),
        "count after overflow",
    );
    assert_eq!(rows[0][0], serde_json::json!(2), "overflowed insert must leave no row");
    db.close().await.unwrap();
}

/// S27（R7）：dump→restore 往返标记保持——dump DDL 渲染 `AUTOINCREMENT`，
/// restore 重放该 DDL 重建标记，向第二库再插入分配接续已提交最大值 + 1。
#[tokio::test]
async fn dump_restore_preserves_autoincrement_marker() {
    let dir = tempdir().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open(&path).await.unwrap();
        expect_affected(
            &db,
            "CREATE TABLE t (id INTEGER PRIMARY KEY AUTOINCREMENT, b TEXT)",
            0,
        )
        .await;
        expect_affected(&db, "INSERT INTO t (b) VALUES ('a')", 1).await;
        expect_affected(&db, "INSERT INTO t (b) VALUES ('b')", 1).await;
        db.close().await.unwrap();
    }

    // dump 产物 DDL 必须携带声明（否则 restore 重放后标记丢失）
    let dump_out = std::process::Command::new(env!("CARGO_BIN_EXE_rtsql"))
        .args(["dump", path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        dump_out.status.success(),
        "dump must succeed: {}",
        String::from_utf8_lossy(&dump_out.stderr)
    );
    let dump_sql = String::from_utf8_lossy(&dump_out.stdout).to_string();
    assert!(
        dump_sql.contains("AUTOINCREMENT"),
        "dumped DDL must carry the declaration: {dump_sql}"
    );

    // restore 到第二库（`-` 读 stdin，与 CLI 端到端同通道）
    let dir2 = tempdir().unwrap();
    let restore_path = db_path(&dir2);
    std::process::Command::new(env!("CARGO_BIN_EXE_rtsql"))
        .args(["new", restore_path.to_str().unwrap()])
        .output()
        .unwrap();
    use std::io::Write;
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_rtsql"))
        .args(["restore", restore_path.to_str().unwrap(), "-"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(dump_sql.as_bytes())
        .unwrap();
    let restore_out = child.wait_with_output().unwrap();
    assert!(
        restore_out.status.success(),
        "restore must succeed: {}",
        String::from_utf8_lossy(&restore_out.stderr)
    );

    // 再插入断言分配接续已提交最大值 + 1
    let db2 = Database::open(&restore_path).await.unwrap();
    expect_affected(&db2, "INSERT INTO t (b) VALUES ('c')", 1).await;
    let rows = query_rows(
        to_response(db2.execute_sql("SELECT id FROM t WHERE b = 'c'").await),
        "restored allocation",
    );
    assert_eq!(
        rows[0][0],
        serde_json::json!(3),
        "restored marker must continue allocation from committed max + 1"
    );
    db2.close().await.unwrap();
}

/// A4/S16 回滚硬约束：显式事务内分配后回滚——回滚后的分配值大于全部已
/// 提交值且表内两行不重复（D7 许可语义只约束下界，不断言必然复用 n）。
#[tokio::test]
async fn rollback_allocation_stays_above_committed() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    expect_affected(
        &db,
        "CREATE TABLE t (id INTEGER PRIMARY KEY AUTOINCREMENT, b TEXT)",
        0,
    )
    .await;
    expect_affected(&db, "INSERT INTO t (b) VALUES ('kept')", 1).await;

    // 事务内分配后回滚：该行不落库。lib API 无 BEGIN/ROLLBACK SQL 语句
    // （仅 CLI 会话支持），进程内走 Database::begin/execute_in_tx/rollback
    // （explicit_tx_test 同通道）。
    let tx = db.begin().await.unwrap();
    match to_response(db.execute_in_tx("INSERT INTO t (b) VALUES ('tx')", &tx).await) {
        Response::AffectedRows { count: 1 } => {}
        other => panic!("Expected AffectedRows(1) for in-tx insert, got {other:?}"),
    }
    db.rollback(tx).await.unwrap();
    let rows = query_rows(
        to_response(db.execute_sql("SELECT COUNT(*) FROM t").await),
        "count after rollback",
    );
    assert_eq!(rows[0][0], serde_json::json!(1), "rolled-back row must be gone");

    // 回滚后的分配：硬约束 = 大于全部已提交值（已提交只有 1）且表内不重复
    expect_affected(&db, "INSERT INTO t (b) VALUES ('after')", 1).await;
    let rows = query_rows(
        to_response(db.execute_sql("SELECT id FROM t WHERE b = 'after'").await),
        "allocation after rollback",
    );
    let allocated = rows[0][0].as_i64().expect("allocated id must be numeric");
    assert!(
        allocated >= 2,
        "post-rollback allocation must be >= n: got {allocated}"
    );
    let rows = query_rows(
        to_response(db.execute_sql("SELECT id FROM t").await),
        "all ids",
    );
    let ids: Vec<i64> = rows.iter().map(|r| r[0].as_i64().unwrap()).collect();
    let unique: std::collections::HashSet<_> = ids.iter().collect();
    assert_eq!(ids.len(), unique.len(), "no duplicate pk in table: {ids:?}");
    assert!(ids.contains(&allocated));
    db.close().await.unwrap();
}

/// S23（R16/ISS57）：显式 i64::MAX 为该表首个显式插入——语句本身成功（显式
/// 值可插入），计数器置耗尽；其后自动分配点名
/// `AUTOINCREMENT counter overflow for table '<表名>'` 且零副作用、不回绕
/// 为负；close→reopen 后分配同样点名溢出（重启前后一致）。
#[tokio::test]
async fn explicit_max_first_insert_exhausts_counter() {
    let dir = tempdir().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open(&path).await.unwrap();
        expect_affected(
            &db,
            "CREATE TABLE t (id INTEGER PRIMARY KEY AUTOINCREMENT, b TEXT)",
            0,
        )
        .await;

        // 显式 i64::MAX 首插：语句本身成功（显式值可插入）
        expect_affected(
            &db,
            "INSERT INTO t (id, b) VALUES (9223372036854775807, 'max')",
            1,
        )
        .await;

        // 其后自动分配点名溢出（含表名），不回绕为负
        match to_response(db.execute_sql("INSERT INTO t (b) VALUES ('never')").await) {
            Response::Error { message, .. } => assert!(
                message.contains("AUTOINCREMENT counter overflow for table 't'"),
                "overflow must be named with the table, got: {message}"
            ),
            other => panic!("Expected named overflow error, got {other:?}"),
        }

        // 语句零副作用：溢出行未写入，表内仅显式 MAX 一行
        let rows = query_rows(
            to_response(db.execute_sql("SELECT COUNT(*) FROM t").await),
            "count after overflow",
        );
        assert_eq!(rows[0][0], serde_json::json!(1), "overflowed insert must leave no row");
        db.close().await.unwrap();
    }
    // 重启一致：close→reopen 后分配同样点名溢出
    {
        let db = Database::open(&path).await.unwrap();
        match to_response(db.execute_sql("INSERT INTO t (b) VALUES ('never-2')").await) {
            Response::Error { message, .. } => assert!(
                message.contains("AUTOINCREMENT counter overflow for table 't'"),
                "overflow must be named with the table after reopen, got: {message}"
            ),
            other => panic!("Expected named overflow error after reopen, got {other:?}"),
        }
        db.close().await.unwrap();
    }
}
