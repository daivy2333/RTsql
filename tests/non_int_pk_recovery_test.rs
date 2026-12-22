//! MS66 Iteration 001 — 非 INT 主键的崩溃恢复、索引重建与放弃回收（T5）
//!
//! change: 2026-12-04-ms66-non-int-key-encoding
//!
//! S11：进程内崩溃模拟写入显式非 INT 主键行未 close → 重开（WAL redo + PK
//! 索引重建）→ 等值命中、重复拒绝、行数与崩溃前一致。
//! S12（重建臂）：恢复重建后各值可查、按值 DELETE 只删指定行、同值可重插。
//! 放弃回收：显式非 INT 主键行的多版本回收语义成立（R7/T5 稳定结果）。
//!
//! 崩溃模拟配方按 runbook `in-process-crash-simulation.md`：`wal_buffer
//! .shutdown()` 后 drop，不 `close()`（close 会 checkpoint 并截断 WAL）。
//! 判定全部走 lib API（`Database::open` + `execute_sql` → `Response`）。

#![cfg(feature = "network")]
use rtsql::database::Database;
use rtsql::executor::Value;
use rtsql::network::protocol::{to_response, Response};
use rtsql::storage::page_format::ColumnType;
use std::path::PathBuf;
use tempfile::{tempdir, TempDir};

fn db_path(dir: &TempDir) -> PathBuf {
    dir.path().join("test")
}

/// 崩溃：WAL shutdown 后 drop，不 close（runbook 配方）。
async fn crash(db: Database) {
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
    drop(db);
}

async fn exec_ok(db: &Database, sql: &str) {
    let resp = to_response(db.execute_sql(sql).await);
    assert!(
        !matches!(resp, Response::Error { .. }),
        "setup statement failed: {sql:?} -> {resp:?}"
    );
}

async fn expect_affected(db: &Database, sql: &str, count: u64) {
    match to_response(db.execute_sql(sql).await) {
        Response::AffectedRows { count: c } => assert_eq!(c, count, "{sql}"),
        other => panic!("Expected AffectedRows({count}) for {sql}, got {:?}", other),
    }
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

async fn query_scalar(db: &Database, sql: &str) -> serde_json::Value {
    match to_response(db.execute_sql(sql).await) {
        Response::QueryResult { rows } => rows[0][0].clone(),
        other => panic!("Expected QueryResult for {sql}, got {:?}", other),
    }
}

async fn expect_count(db: &Database, table: &str, count: usize) {
    let scalar = query_scalar(db, &format!("SELECT COUNT(*) FROM {table}")).await;
    assert_eq!(scalar, serde_json::json!(count), "row count of {table}");
}

/// S11：显式 TEXT 主键表写入多行未 close → 崩溃 → 重开：等值命中、重复
/// 拒绝、行数与崩溃前一致（恢复链 WAL redo + 重建按统一派生建条目）。
#[tokio::test]
async fn non_int_pk_survives_crash_recovery() {
    let dir = tempdir().unwrap();
    {
        let db = Database::open(&db_path(&dir)).await.unwrap();
        exec_ok(&db, "CREATE TABLE t (code TEXT PRIMARY KEY, v INT)").await;
        exec_ok(&db, "INSERT INTO t VALUES ('A', 1)").await;
        exec_ok(&db, "INSERT INTO t VALUES ('B', 2)").await;
        exec_ok(&db, "INSERT INTO t VALUES ('C', 3)").await;
        crash(db).await;
    }

    let db = Database::open(&db_path(&dir)).await.unwrap();
    // 重开后等值命中（恢复重建的条目按统一派生键可达）。
    for (code, v) in [(&"A", 1), (&"B", 2), (&"C", 3)] {
        let scalar = query_scalar(&db, &format!("SELECT v FROM t WHERE code = '{code}'")).await;
        assert_eq!(
            scalar,
            serde_json::json!(v),
            "recovered row {code} must be equality-reachable"
        );
    }
    // 重复插入拒绝（重建后唯一性裁决与运行期一致）。
    expect_error(&db, "INSERT INTO t VALUES ('A', 9)", "Duplicate key").await;
    expect_error(&db, "INSERT INTO t VALUES ('C', 9)", "Duplicate key").await;
    // 表内行数与崩溃前一致（重复拒绝零副作用）。
    expect_count(&db, "t", 3).await;

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// S12（重建臂）：恢复重建后按值 DELETE 只删指定行、剩余行可查、同值可
/// 重插。崩溃态经条目移植构造（key('A') 指向两行）并落盘，重开会话再写入
/// 触发 redo 重建——判据是重建后两行（连同新行）都在、按值删除不误删。
#[tokio::test]
async fn rebuilt_index_keeps_both_rows_and_value_delete_targets_matching_row() {
    let dir = tempdir().unwrap();

    // 会话 1：建表 + 两行 + close（checkpoint：行与诚实树落盘、WAL 截断）。
    {
        let db = Database::open(&db_path(&dir)).await.unwrap();
        exec_ok(&db, "CREATE TABLE t (code TEXT PRIMARY KEY, v INT)").await;
        exec_ok(&db, "INSERT INTO t VALUES ('A', 1)").await;
        exec_ok(&db, "INSERT INTO t VALUES ('B', 2)").await;
        db.close().await.unwrap();
        drop(db);
    }

    // 会话 2：条目移植构造碰撞态——'B' 行的条目移到 key('A') 下
    //（诚实输入在 FNV-1a 128 下不可构造碰撞，夹具移植是唯一构造通道），
    // 然后落盘（close flush 移植后的树页）。
    {
        let db = Database::open(&db_path(&dir)).await.unwrap();
        let table = db.get_table("t").await.unwrap();
        let string_column = [ColumnType::String(255)];
        let key_a = Value::derive_index_key(
            &string_column,
            &[Value::String("A".to_string())],
        )
        .expect("key('A')");
        let key_b = Value::derive_index_key(
            &string_column,
            &[Value::String("B".to_string())],
        )
        .expect("key('B')");
        let rid_b = table
            .index_manager
            .search(key_b.as_bytes())
            .await
            .unwrap()
            .expect("'B' must be indexed");
        table
            .index_manager
            .delete_exact(key_b.as_bytes(), rid_b)
            .await
            .unwrap();
        table
            .index_manager
            .insert(key_a.as_bytes(), rid_b)
            .await
            .unwrap();
        assert_eq!(
            table
                .index_manager
                .search_all(key_a.as_bytes())
                .await
                .unwrap()
                .len(),
            2,
            "夹具前置：key('A') 必须指向两行（碰撞态）"
        );
        db.close().await.unwrap();
        drop(db);
    }

    // 会话 3：碰撞态活着（树自盘消费），写入 'C' 触发 WAL 记录后崩溃。
    {
        let db = Database::open(&db_path(&dir)).await.unwrap();
        expect_count(&db, "t", 2).await;
        exec_ok(&db, "INSERT INTO t VALUES ('C', 3)").await;
        crash(db).await;
    }

    // 会话 4：redo 重放 'C' + PK 索引重建（按统一派生从数据页元组建条目）。
    let db = Database::open(&db_path(&dir)).await.unwrap();
    // 重建后各值可查——两行（连同崩溃会话写入的 'C'）都在。
    for (code, v) in [(&"A", 1), (&"B", 2), (&"C", 3)] {
        let scalar = query_scalar(&db, &format!("SELECT v FROM t WHERE code = '{code}'")).await;
        assert_eq!(
            scalar,
            serde_json::json!(v),
            "rebuilt index must reach row {code}"
        );
    }
    expect_count(&db, "t", 3).await;
    // 重建后唯一性生效。
    expect_error(&db, "INSERT INTO t VALUES ('A', 9)", "Duplicate key").await;
    expect_error(&db, "INSERT INTO t VALUES ('B', 9)", "Duplicate key").await;

    // 按值 DELETE 只删指定行。
    expect_affected(&db, "DELETE FROM t WHERE code = 'B'", 1).await;
    expect_count(&db, "t", 2).await;
    let scalar = query_scalar(&db, "SELECT v FROM t WHERE code = 'A'").await;
    assert_eq!(scalar, serde_json::json!(1), "剩余行 A 可查");
    let scalar = query_scalar(&db, "SELECT v FROM t WHERE code = 'C'").await;
    assert_eq!(scalar, serde_json::json!(3), "剩余行 C 可查");
    // 同值可重插。
    exec_ok(&db, "INSERT INTO t VALUES ('B', 22)").await;
    expect_count(&db, "t", 3).await;
    let scalar = query_scalar(&db, "SELECT v FROM t WHERE code = 'B'").await;
    assert_eq!(scalar, serde_json::json!(22), "重插的 B 可查");

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// 放弃回收（R7/T5）：显式 TEXT 主键行的多版本回收语义成立——gc_table
/// 回收已提交旧版本、存活行不受扰（本用例同时钉住回收后的等值可达）。
#[tokio::test]
async fn gc_reclaims_old_versions_of_explicit_text_pk_rows() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    exec_ok(&db, "CREATE TABLE t (code TEXT PRIMARY KEY, v INT)").await;
    exec_ok(&db, "INSERT INTO t VALUES ('A', 1)").await;
    expect_affected(&db, "UPDATE t SET v = 2 WHERE code = 'A'", 1).await;
    expect_affected(&db, "UPDATE t SET v = 3 WHERE code = 'A'", 1).await;
    exec_ok(&db, "INSERT INTO t VALUES ('B', 1)").await;
    expect_affected(&db, "UPDATE t SET v = 2 WHERE code = 'B'", 1).await;

    // 回收前：两个键各 3/2 个版本，等值按最新版本命中。
    let scalar = query_scalar(&db, "SELECT v FROM t WHERE code = 'A'").await;
    assert_eq!(scalar, serde_json::json!(3));

    let table = db.get_table("t").await.unwrap();
    let cleaned = table.gc_table(&db.buffer_pool).await.unwrap();
    assert_eq!(
        cleaned, 3,
        "'A' 两个旧版本 + 'B' 一个旧版本必须被回收"
    );

    // 回收后：存活行不受扰，等值命中与唯一性保持。
    let scalar = query_scalar(&db, "SELECT v FROM t WHERE code = 'A'").await;
    assert_eq!(scalar, serde_json::json!(3), "回收后 A 最新版本可查");
    let scalar = query_scalar(&db, "SELECT v FROM t WHERE code = 'B'").await;
    assert_eq!(scalar, serde_json::json!(2), "回收后 B 最新版本可查");
    expect_count(&db, "t", 2).await;
    expect_error(&db, "INSERT INTO t VALUES ('A', 9)", "Duplicate key").await;

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}
