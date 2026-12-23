//! MS66 Iteration 000 — 非 INT 单列主键运行期可用（T2/T3/T4）
//!
//! change: 2026-12-04-ms66-non-int-key-encoding
//!
//! T2（本文件初始范围）：显式主键声明类型为可键控类型（Int、String、Date、
//! Timestamp、Bool、Float、Decimal、Blob）时建表成功；AUTOINCREMENT 仍要求
//! INTEGER 主键；FOREIGN KEY、`ADD COLUMN` 带约束、`ALTER TABLE ADD
//! CONSTRAINT` 的拒绝面不变。
//!
//! T3/T4 追加写口与计划面用例（重复拒绝、rekey、路由核验）。
//!
//! 判定全部走 lib API（`Database::open` + `execute_sql` → `Response`）。

#![cfg(feature = "network")]
use rtsql::database::Database;
use rtsql::network::protocol::{to_response, Response};
use std::path::PathBuf;
use tempfile::{tempdir, TempDir};

fn db_path(dir: &TempDir) -> PathBuf {
    dir.path().join("test")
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

async fn expect_affected(db: &Database, sql: &str, count: u64) {
    match to_response(db.execute_sql(sql).await) {
        Response::AffectedRows { count: c } => assert_eq!(c, count, "{sql}"),
        other => panic!("Expected AffectedRows({count}) for {sql}, got {:?}", other),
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

// ===========================================================================
// T2：计划期放开非 INT 显式主键并建树
// ===========================================================================

/// R1/S1（T2）：TEXT 主键建表成功、插入可达。
#[tokio::test]
async fn create_table_text_primary_key_accepted() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    to_response(
        db.execute_sql("CREATE TABLE t (code TEXT PRIMARY KEY, v INT)")
            .await,
    );
    expect_affected(&db, "INSERT INTO t VALUES ('A', 1)", 1).await;
    expect_count(&db, "t", 1).await;
    // 表级 PRIMARY KEY 形态同面。
    to_response(
        db.execute_sql("CREATE TABLE t2 (code TEXT, v INT, PRIMARY KEY(code))")
            .await,
    );
    expect_affected(&db, "INSERT INTO t2 VALUES ('B', 2)", 1).await;

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R9/S15（T2）：八种可键控类型的显式主键建表 + 插入成功；外键、
/// `ADD COLUMN` 带约束、`ALTER TABLE ADD CONSTRAINT` 拒绝面不变。
#[tokio::test]
async fn create_table_all_keyable_types_accepted() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    let cases: [(&str, &str, &str); 8] = [
        ("k_int", "CREATE TABLE k_int (k INT PRIMARY KEY, v INT)", "1"),
        (
            "k_text",
            "CREATE TABLE k_text (k VARCHAR(100) PRIMARY KEY, v INT)",
            "'s'",
        ),
        (
            "k_float",
            "CREATE TABLE k_float (k FLOAT PRIMARY KEY, v INT)",
            "1.5",
        ),
        (
            "k_bool",
            "CREATE TABLE k_bool (k BOOLEAN PRIMARY KEY, v INT)",
            "TRUE",
        ),
        (
            "k_date",
            "CREATE TABLE k_date (k DATE PRIMARY KEY, v INT)",
            "'2024-01-15'",
        ),
        (
            "k_ts",
            "CREATE TABLE k_ts (k TIMESTAMP PRIMARY KEY, v INT)",
            "'2024-01-15 10:00:00'",
        ),
        (
            "k_dec",
            "CREATE TABLE k_dec (k DECIMAL(10,2) PRIMARY KEY, v INT)",
            "1.23",
        ),
        ("k_blob", "CREATE TABLE k_blob (k BLOB PRIMARY KEY, v INT)", "X'ABCD'"),
    ];
    for (table, ddl, literal) in cases {
        to_response(db.execute_sql(ddl).await);
        expect_affected(&db, &format!("INSERT INTO {table} VALUES ({literal}, 1)"), 1)
            .await;
        expect_count(&db, table, 1).await;
    }

    // 拒绝面保持（S15）→ MS65 Iter001（D5）翻转后的拒绝形态：FK 声明矩阵
    // 越界面仍计划期点名拒绝（父表缺失——合法声明 `REFERENCES k_int(k)` 已
    // 随 D5 放开）；ALTER TABLE ADD CONSTRAINT CHECK 已随 MS65 Iter000（T1）
    // 放开，成功与门面断言见下方 T14 翻正块。MS65 Iter003（T11/R12）翻转后
    // 的 ADD COLUMN 形态：存量 NULL PK
    // 校验拒绝（非空表无 DEFAULT → 初值 NULL 违反主键，零副作用）、UNIQUE
    // NULL 初值豁免放行。
    expect_error(
        &db,
        "CREATE TABLE fk_t (a INT, b INT, FOREIGN KEY (b) REFERENCES k_missing(k))",
        "references non-existent table 'k_missing'",
    )
    .await;
    expect_error(
        &db,
        "ALTER TABLE k_int ADD COLUMN c TEXT PRIMARY KEY",
        "NOT NULL",
    )
    .await;
    expect_affected(&db, "ALTER TABLE k_int ADD COLUMN c TEXT UNIQUE", 0).await;
    // MS65 Iter000（T1）放开的 ADD CONSTRAINT CHECK 门面（收口 T14 翻正，
    // 替换陈旧拒绝断言）：语句成功零数据面；违反写 23514 点名 ck；满足写通过。
    expect_affected(&db, "ALTER TABLE k_int ADD CONSTRAINT ck CHECK (v > 0)", 0).await;
    match to_response(db.execute_sql("INSERT INTO k_int VALUES (2, -1, NULL)").await) {
        Response::Error { message, sqlstate } => {
            assert!(
                message.contains("'ck'"),
                "violating insert must name constraint 'ck', got: {message}"
            );
            assert_eq!(
                sqlstate.as_deref(),
                Some("23514"),
                "violating insert must classify 23514, got: {message}"
            );
        }
        other => panic!("Expected 23514 error for violating insert, got {other:?}"),
    }
    expect_affected(&db, "INSERT INTO k_int VALUES (3, 2, NULL)", 1).await;

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// S15（T2）：AUTOINCREMENT 在非 INT 主键上仍点名拒绝；INTEGER 主键
/// AUTOINCREMENT 保持可用；`id INT AUTOINCREMENT`（未声明 PK）仍拒绝。
#[tokio::test]
async fn autoincrement_on_non_int_pk_still_rejected() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    expect_error(
        &db,
        "CREATE TABLE t (id TEXT PRIMARY KEY AUTOINCREMENT, v INT)",
        "AUTOINCREMENT (INTEGER PRIMARY KEY columns only)",
    )
    .await;
    expect_error(
        &db,
        "CREATE TABLE t (id VARCHAR(20) PRIMARY KEY AUTOINCREMENT, v INT)",
        "AUTOINCREMENT",
    )
    .await;
    // 零副作用：被拒表不存在。
    expect_error(&db, "SELECT COUNT(*) FROM t", "not found").await;

    // INTEGER 主键 AUTOINCREMENT 保持可用（门序翻转不伤既有形态）。
    to_response(
        db.execute_sql("CREATE TABLE ok (id INTEGER PRIMARY KEY AUTOINCREMENT, b TEXT)")
            .await,
    );
    expect_affected(&db, "INSERT INTO ok (b) VALUES ('x')", 1).await;
    // `id INT AUTOINCREMENT`（未声明 PK）保持拒绝。
    expect_error(
        &db,
        "CREATE TABLE bad (id INT AUTOINCREMENT, v INT)",
        "AUTOINCREMENT (INTEGER PRIMARY KEY columns only)",
    )
    .await;

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

// ===========================================================================
// T3：六个写口的键位门、重复预检与索引维护
// ===========================================================================

async fn exec_ok(db: &Database, sql: &str) {
    let resp = to_response(db.execute_sql(sql).await);
    assert!(
        !matches!(resp, Response::Error { .. }),
        "setup statement failed: {sql:?} -> {resp:?}"
    );
}

/// R1/S1/S5（T3）：TEXT 主键重复插入拒绝且零副作用（行数不变、他值可写）。
#[tokio::test]
async fn text_pk_duplicate_insert_rejected_zero_side_effect() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    exec_ok(&db, "CREATE TABLE t (code TEXT PRIMARY KEY, v INT)").await;
    expect_affected(&db, "INSERT INTO t VALUES ('A', 1)", 1).await;
    expect_error(&db, "INSERT INTO t VALUES ('A', 2)", "Duplicate key").await;
    expect_count(&db, "t", 1).await;
    expect_affected(&db, "INSERT INTO t VALUES ('B', 3)", 1).await;
    expect_count(&db, "t", 2).await;

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R8/S8（T3）：全部可键控类型的主键唯一性与相等语义——同值重复拒绝、
/// 异值共存；DECIMAL 1.0 与 1.00 同值；Float -0.0 与 0.0 同值。
#[tokio::test]
async fn all_keyable_pk_types_enforce_uniqueness_and_equality() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    let cases: [(&str, &str, &str, &str); 8] = [
        ("u_int", "CREATE TABLE u_int (k INT PRIMARY KEY, v INT)", "7", "8"),
        (
            "u_text",
            "CREATE TABLE u_text (k TEXT PRIMARY KEY, v INT)",
            "'a'",
            "'b'",
        ),
        (
            "u_float",
            "CREATE TABLE u_float (k FLOAT PRIMARY KEY, v INT)",
            "1.5",
            "2.5",
        ),
        (
            "u_bool",
            "CREATE TABLE u_bool (k BOOLEAN PRIMARY KEY, v INT)",
            "TRUE",
            "FALSE",
        ),
        (
            "u_date",
            "CREATE TABLE u_date (k DATE PRIMARY KEY, v INT)",
            "'2024-01-15'",
            "'2024-01-16'",
        ),
        (
            "u_ts",
            "CREATE TABLE u_ts (k TIMESTAMP PRIMARY KEY, v INT)",
            "'2024-01-15 10:00:00'",
            "'2024-01-15 10:00:01'",
        ),
        (
            "u_dec",
            "CREATE TABLE u_dec (k DECIMAL(10,2) PRIMARY KEY, v INT)",
            "1.23",
            "4.56",
        ),
        (
            "u_blob",
            "CREATE TABLE u_blob (k BLOB PRIMARY KEY, v INT)",
            "X'ABCD'",
            "X'ABCE'",
        ),
    ];
    for (table, ddl, same, other) in cases {
        exec_ok(&db, ddl).await;
        expect_affected(&db, &format!("INSERT INTO {table} VALUES ({same}, 1)"), 1).await;
        // 同值重复拒绝且零副作用。
        expect_error(
            &db,
            &format!("INSERT INTO {table} VALUES ({same}, 2)"),
            "Duplicate key",
        )
        .await;
        expect_count(&db, table, 1).await;
        // 异值共存。
        expect_affected(&db, &format!("INSERT INTO {table} VALUES ({other}, 3)"), 1).await;
        expect_count(&db, table, 2).await;
    }

    // DECIMAL 1.0 与 1.00 规范相等：同键同值（S8）。
    expect_affected(&db, "INSERT INTO u_dec VALUES (1.0, 4)", 1).await;
    expect_error(&db, "INSERT INTO u_dec VALUES (1.00, 5)", "Duplicate key").await;

    // Float -0.0 与 0.0 归一相等（S8）。
    expect_affected(&db, "INSERT INTO u_float VALUES (0.0, 4)", 1).await;
    expect_error(&db, "INSERT INTO u_float VALUES (-0.0, 5)", "Duplicate key").await;

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R8（T3）：NaN 键值以 InvalidKeyValue 点名拒绝（SQL 无 NaN 字面量通道，
/// 经执行器直建注入——T1 派生对 NaN 返回 None，写路径负责错误面）。
#[tokio::test]
async fn nan_key_value_rejected() {
    use rtsql::executor::{Executor, InsertExecutor, Value};
    use rtsql::storage::data::TableManager;
    use rtsql::storage::{BufferPool, FileStorage, StorageError};
    use std::sync::Arc;
    use tempfile::TempDir;

    let dir = TempDir::new().unwrap();
    let storage = Arc::new(FileStorage::open(&dir.path().join("nan.db")).unwrap());
    let buffer_pool = Arc::new(BufferPool::new(10, storage.clone()).unwrap());
    let table_mgr = TableManager::new(buffer_pool.clone(), storage).await.unwrap();
    // 显式声明主键（MS66 键位门仅作用于显式主键通道；隐式首列通道保持
    // 无键行语义，A1/S17）。
    table_mgr
        .create_table_with_constraints(
            "f",
            vec![
                (
                    "k".to_string(),
                    rtsql::storage::page_format::ColumnType::Float,
                    false,
                    false,
                    None,
                ),
                (
                    "v".to_string(),
                    rtsql::storage::page_format::ColumnType::Int,
                    false,
                    false,
                    None,
                ),
            ],
            "k",
            true,
            false,
            Vec::new(),
            Vec::new(),
            Vec::new(),)
        .await
        .unwrap();
    let table_meta = table_mgr.get_table("f").await.unwrap();
    let tx_manager = Arc::new(rtsql::transaction::TransactionManager::new());

    let mut executor = InsertExecutor::new(
        table_meta.clone(),
        buffer_pool.clone(),
        tx_manager,
        vec![vec![Value::Float(f64::NAN), Value::Int(1)]],
        0,
        None,
    );
    let err = executor
        .next()
        .await
        .expect_err("NaN key value must be rejected");
    match err {
        StorageError::InvalidKeyValue { column, reason } => {
            assert_eq!(column, "k");
            assert!(reason.contains("NaN"), "reason must name NaN: {reason}");
        }
        other => panic!("Expected InvalidKeyValue, got {other:?}"),
    }
    // 零副作用：表内无索引条目。
    let entries = table_meta.index_manager.scan_all().await.unwrap();
    assert!(entries.is_empty(), "rejected row must not enter the index");
}

/// R8/S9（T3）：键位值变体与列声明类型不符时以 KeyTypeMismatch 点名拒绝，
/// `expected` 为列声明类型名（TEXT/FLOAT）；INT 主键既有面保持。
#[tokio::test]
async fn key_position_type_mismatch_rejected_by_declared_type() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    exec_ok(&db, "CREATE TABLE t (code TEXT PRIMARY KEY, v INT)").await;
    expect_error(
        &db,
        "INSERT INTO t VALUES (5, 1)",
        "key column 'code' expects STRING, got Int",
    )
    .await;
    expect_error(
        &db,
        "INSERT INTO t VALUES (1.5, 1)",
        "key column 'code' expects STRING, got Float",
    )
    .await;
    expect_count(&db, "t", 0).await;

    exec_ok(&db, "CREATE TABLE f (k FLOAT PRIMARY KEY, v INT)").await;
    expect_error(
        &db,
        "INSERT INTO f VALUES ('x', 1)",
        "key column 'k' expects FLOAT, got String",
    )
    .await;
    expect_count(&db, "f", 0).await;

    // INT 主键既有面保持（既有文案逐字节）。
    exec_ok(&db, "CREATE TABLE i (id INT PRIMARY KEY, v INT)").await;
    expect_error(
        &db,
        "INSERT INTO i VALUES ('1', 1)",
        "key column 'id' expects INT, got String",
    )
    .await;

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// A2（T3）：NULL 键位保持无键行——落库、不入索引、NULL 互不冲突（可重插）。
#[tokio::test]
async fn null_key_position_is_keyless_row() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    exec_ok(&db, "CREATE TABLE t (code TEXT PRIMARY KEY, v INT)").await;
    expect_affected(&db, "INSERT INTO t VALUES (NULL, 1)", 1).await;
    // 无键行不入索引。
    let table = db.get_table("t").await.unwrap();
    let entries = table.index_manager.scan_all().await.unwrap();
    assert!(
        entries.is_empty(),
        "NULL key row must not enter the PK index"
    );
    // NULL 豁免：第二个 NULL 行可插。
    expect_affected(&db, "INSERT INTO t VALUES (NULL, 2)", 1).await;
    expect_affected(&db, "INSERT INTO t VALUES ('A', 3)", 1).await;

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// S13（T3）：UPDATE 改键成功后旧值可重插；改键碰撞零副作用（整语句回滚、
/// 原行保持）。UPDATE 无 WHERE 全表形态在 T4 前即可达执行器。
#[tokio::test]
async fn text_pk_update_rekey_success_and_collision_zero_side_effect() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    // 改键成功：'A' → 'B'，旧值 'A' 释放可重插。
    exec_ok(&db, "CREATE TABLE t (code TEXT PRIMARY KEY, v INT)").await;
    expect_affected(&db, "INSERT INTO t VALUES ('A', 1)", 1).await;
    expect_affected(&db, "UPDATE t SET code = 'B'", 1).await;
    expect_affected(&db, "INSERT INTO t VALUES ('A', 2)", 1).await;
    expect_count(&db, "t", 2).await;

    // 碰撞：两行改键到同一值 → 第二行预检拒绝，整语句回滚（零副作用）。
    exec_ok(&db, "CREATE TABLE c (code TEXT PRIMARY KEY, v INT)").await;
    expect_affected(&db, "INSERT INTO c VALUES ('A', 1)", 1).await;
    expect_affected(&db, "INSERT INTO c VALUES ('B', 2)", 1).await;
    expect_error(&db, "UPDATE c SET code = 'X'", "Duplicate key").await;
    // 原行保持：v=1 的 code 仍为 'A'，v=2 仍为 'B'，行数不变。
    expect_count(&db, "c", 2).await;
    match to_response(db.execute_sql("SELECT code FROM c WHERE v = 1").await) {
        Response::QueryResult { rows } => assert_eq!(rows[0][0], serde_json::json!("A")),
        other => panic!("Expected QueryResult, got {:?}", other),
    }
    match to_response(db.execute_sql("SELECT code FROM c WHERE v = 2").await) {
        Response::QueryResult { rows } => assert_eq!(rows[0][0], serde_json::json!("B")),
        other => panic!("Expected QueryResult, got {:?}", other),
    }

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// S14（T3）：DELETE 后同值可重插（键条目随删除释放）。
#[tokio::test]
async fn text_pk_delete_then_reinsert() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    exec_ok(&db, "CREATE TABLE t (code TEXT PRIMARY KEY, v INT)").await;
    expect_affected(&db, "INSERT INTO t VALUES ('A', 1)", 1).await;
    expect_affected(&db, "DELETE FROM t", 1).await;
    expect_count(&db, "t", 0).await;
    expect_affected(&db, "INSERT INTO t VALUES ('A', 2)", 1).await;
    expect_count(&db, "t", 1).await;

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// S16（T3）：UPSERT 三形态与 REPLACE 对 TEXT 主键的冲突仲裁按值核验。
#[tokio::test]
async fn text_pk_upsert_and_replace_enforce_uniqueness() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    exec_ok(&db, "CREATE TABLE t (code TEXT PRIMARY KEY, v INT)").await;
    expect_affected(&db, "INSERT INTO t VALUES ('A', 1)", 1).await;

    // DO NOTHING：命中冲突行（值核验）→ affected 0。
    expect_affected(&db, "INSERT INTO t VALUES ('A', 2) ON CONFLICT DO NOTHING", 0).await;
    expect_count(&db, "t", 1).await;
    // DO UPDATE：命中冲突行 → 合并 v=9。
    expect_affected(
        &db,
        "INSERT INTO t VALUES ('A', 2) ON CONFLICT (code) DO UPDATE SET v = 9",
        1,
    )
    .await;
    match to_response(db.execute_sql("SELECT v FROM t WHERE code = 'A'").await) {
        Response::QueryResult { rows } => assert_eq!(rows[0][0], serde_json::json!(9)),
        other => panic!("Expected QueryResult, got {:?}", other),
    }
    // REPLACE：冲突行删除后插入新行（count 仍 1，v=4）。
    expect_affected(&db, "REPLACE INTO t VALUES ('A', 4)", 1).await;
    expect_count(&db, "t", 1).await;
    match to_response(db.execute_sql("SELECT v FROM t WHERE code = 'A'").await) {
        Response::QueryResult { rows } => assert_eq!(rows[0][0], serde_json::json!(4)),
        other => panic!("Expected QueryResult, got {:?}", other),
    }

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// S13/S14 邻面（T3）：TEXT 主键表经 `ALTER TABLE DROP COLUMN` 窄化重写后，
/// PK 条目必须跟随重写迁移（派生键删除旧条目、派生键插入新条目）——修复前
/// 重写腿按 `to_key` 派生（TEXT 为 None），旧条目悬空在墓碑槽上、新行无条目，
/// 全表 DML 枚举与后续唯一性裁决全部失真。
#[tokio::test]
async fn text_pk_table_rewritable_after_drop_column() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    exec_ok(&db, "CREATE TABLE t (code TEXT PRIMARY KEY, v INT)").await;
    expect_affected(&db, "INSERT INTO t VALUES ('A', 1)", 1).await;
    expect_affected(&db, "INSERT INTO t VALUES ('B', 2)", 1).await;

    exec_ok(&db, "ALTER TABLE t DROP COLUMN v").await;

    // 索引枚举面：条目必须指向存活行（全表 UPDATE/DELETE 的枚举通道）。
    // 修复前：条目仍指向墓碑化的旧 rid——DELETE 逐行读取即失败。
    expect_affected(&db, "DELETE FROM t", 2).await;
    expect_count(&db, "t", 0).await;
    // 删除释放后同值可重插（窄化后单列宽度）。
    expect_affected(&db, "INSERT INTO t VALUES ('A')", 1).await;
    expect_count(&db, "t", 1).await;

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

// ===========================================================================
// T4：计划面等值路由与索引执行器核验
// ===========================================================================

fn plan_lines(rows: &[Vec<serde_json::Value>]) -> Vec<String> {
    rows.iter()
        .map(|row| {
            assert_eq!(row.len(), 1, "EXPLAIN 输出恒单列 plan: {row:?}");
            row[0].as_str().expect("plan 行为文本").to_string()
        })
        .collect()
}

async fn query_rows(db: &Database, sql: &str) -> Vec<Vec<serde_json::Value>> {
    match to_response(db.execute_sql(sql).await) {
        Response::QueryResult { rows } => rows,
        other => panic!("Expected QueryResult for {sql}, got {other:?}"),
    }
}

/// R1/S1（T4）：TEXT 主键等值查询路由 IndexScan（EXPLAIN 可见）且结果正确；
/// WHERE 形态的 UPDATE/DELETE 借同一计划期派生定位。
#[tokio::test]
async fn text_pk_equality_uses_index_scan() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    exec_ok(&db, "CREATE TABLE t (code TEXT PRIMARY KEY, v INT)").await;
    expect_affected(&db, "INSERT INTO t VALUES ('A', 1)", 1).await;
    expect_affected(&db, "INSERT INTO t VALUES ('B', 2)", 1).await;

    // EXPLAIN 反映实际计划：主键等值路由 IndexScan。
    let lines = plan_lines(&query_rows(&db, "EXPLAIN SELECT v FROM t WHERE code = 'A'").await);
    assert!(
        lines.iter().any(|l| l.contains("IndexScan t") && l.contains("key=")),
        "TEXT 主键等值必须路由 IndexScan: {lines:?}"
    );

    // 等值查询结果正确（执行器回表核验）。
    let rows = query_rows(&db, "SELECT v FROM t WHERE code = 'A'").await;
    assert_eq!(rows, vec![vec![serde_json::json!(1)]]);

    // WHERE 形态 UPDATE / DELETE 借计划期派生定位（S13/S14 全形态）。
    expect_affected(&db, "UPDATE t SET v = 9 WHERE code = 'A'", 1).await;
    let rows = query_rows(&db, "SELECT v FROM t WHERE code = 'A'").await;
    assert_eq!(rows, vec![vec![serde_json::json!(9)]]);
    expect_affected(&db, "DELETE FROM t WHERE code = 'B'", 1).await;
    expect_count(&db, "t", 1).await;
    let rows = query_rows(&db, "SELECT code FROM t").await;
    assert_eq!(rows, vec![vec![serde_json::json!("A")]]);

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R4/S2（T4）：构造哈希碰撞输入——两个不同值共享同一派生键——等值查询
/// 只返回匹配行，唯一性不误判。夹具经 lib 级索引条目移植构造碰撞态
/// （诚实输入在 FNV-1a 128 下不可构造碰撞）。
#[tokio::test]
async fn hashed_key_collision_equality_returns_only_matching_row() {
    use rtsql::executor::Value;
    use rtsql::storage::page_format::ColumnType;

    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    exec_ok(&db, "CREATE TABLE t (code TEXT PRIMARY KEY, v INT)").await;
    expect_affected(&db, "INSERT INTO t VALUES ('A', 1)", 1).await;
    expect_affected(&db, "INSERT INTO t VALUES ('B', 2)", 1).await;

    // 构造碰撞：'B' 行的条目移植到 'A' 的派生键下——key('A') 同时指向两行。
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
        table.index_manager.search_all(key_a.as_bytes()).await.unwrap().len(),
        2,
        "夹具前置：key('A') 必须指向两行（碰撞态）"
    );

    // 等值查询核验：只返回值匹配的行。
    let rows = query_rows(&db, "SELECT code, v FROM t WHERE code = 'A'").await;
    assert_eq!(
        rows,
        vec![vec![serde_json::json!("A"), serde_json::json!(1)]],
        "碰撞态下等值查询必须只返回匹配行"
    );
    // 'B' 的原键条目已移走——按值等值仍经回表核验命中其行（条目在 key('A') 下）。
    // 唯一性不误判：'A' 重复仍拒绝（值核验命中），第三值可插。
    expect_error(&db, "INSERT INTO t VALUES ('A', 3)", "Duplicate key").await;
    expect_affected(&db, "INSERT INTO t VALUES ('C', 4)", 1).await;
    expect_count(&db, "t", 3).await;

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// S16（T3）：并发同键插入——一方成功一方重复，表内恰一行。
#[tokio::test]
async fn concurrent_same_key_inserts_one_success_one_duplicate() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    exec_ok(&db, "CREATE TABLE t (code TEXT PRIMARY KEY, v INT)").await;

    let (a, b) = tokio::join!(
        db.execute_sql("INSERT INTO t VALUES ('A', 1)"),
        db.execute_sql("INSERT INTO t VALUES ('A', 2)"),
    );
    let a_ok = a.is_ok();
    let b_ok = b.is_ok();
    assert!(
        a_ok ^ b_ok,
        "exactly one concurrent same-key insert must succeed: a={a:?} b={b:?}"
    );
    expect_count(&db, "t", 1).await;

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R4/S2/S12（T15）：碰撞态下单行与全表 UPDATE/DELETE 按探测值定位核验。
/// 夹具经条目移植构造 key('B') 指向两行（'A' 行条目移植到 key('B') 下，
/// 再把 'B' 原条目重插到等值块首位——`search` 的二分等值命中因此落在
/// 'A' 行，首候选定位与 WHERE 值无关的缺陷由此确定性可达）：
/// UPDATE/DELETE WHERE code='B' 只作用值匹配的 B 行；全表形态每行恰处理
/// 一次；条目维护只作用本行条目。
#[tokio::test]
async fn collision_state_update_delete_locate_by_probe_value() {
    use rtsql::executor::Value;
    use rtsql::storage::page_format::ColumnType;

    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    exec_ok(&db, "CREATE TABLE t (code TEXT PRIMARY KEY, v INT)").await;
    expect_affected(&db, "INSERT INTO t VALUES ('A', 1)", 1).await;
    expect_affected(&db, "INSERT INTO t VALUES ('B', 2)", 1).await;

    // 构造碰撞：'A' 行条目移植到 key('B') 下——移植条目按树插入位次落在
    // 既有等值条目之后，等值块序变 [rb, ra]（`search` 的二分等值命中落在
    // 位置 1 = 'A' 行，首候选定位与 WHERE 值无关的缺陷由此确定性可达）。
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
    let rid_a = table
        .index_manager
        .search(key_a.as_bytes())
        .await
        .unwrap()
        .expect("'A' must be indexed");
    let rid_b = table
        .index_manager
        .search(key_b.as_bytes())
        .await
        .unwrap()
        .expect("'B' must be indexed");
    table
        .index_manager
        .delete_exact(key_a.as_bytes(), rid_a)
        .await
        .unwrap();
    table
        .index_manager
        .insert(key_b.as_bytes(), rid_a)
        .await
        .unwrap();
    // 夹具前置：key('B') 等值块 = [rid_b, rid_a]，search 首候选 = 'A' 行。
    assert_eq!(
        table
            .index_manager
            .search_all(key_b.as_bytes())
            .await
            .unwrap(),
        vec![rid_b, rid_a],
        "夹具前置：key('B') 必须指向两行且 rid_b 在首位"
    );
    assert_eq!(
        table.index_manager.search(key_b.as_bytes()).await.unwrap(),
        Some(rid_a),
        "夹具前置：search 首候选必须是 'A' 行（定位核验缺陷的确定性形态）"
    );

    // 全行读（不经等值路由，避开定位面）：碰撞态基线 {A:1, B:2}。
    async fn rows_by_code(db: &Database) -> Vec<(String, i64)> {
        let mut rows = match to_response(db.execute_sql("SELECT code, v FROM t").await) {
            Response::QueryResult { rows } => rows
                .into_iter()
                .map(|r| {
                    (
                        r[0].as_str().expect("code").to_string(),
                        r[1].as_i64().expect("v"),
                    )
                })
                .collect::<Vec<_>>(),
            other => panic!("Expected QueryResult, got {other:?}"),
        };
        rows.sort();
        rows
    }

    // 单行 UPDATE 只更新值匹配的 B 行（A 行 v 不变）。
    expect_affected(&db, "UPDATE t SET v = 9 WHERE code = 'B'", 1).await;
    assert_eq!(
        rows_by_code(&db).await,
        vec![("A".to_string(), 1), ("B".to_string(), 9)],
        "UPDATE WHERE code='B' 必须只更新 B 行"
    );

    // 单行 DELETE 只删 B 行（A 行可查、A 行条目在位）。
    expect_affected(&db, "DELETE FROM t WHERE code = 'B'", 1).await;
    assert_eq!(
        rows_by_code(&db).await,
        vec![("A".to_string(), 1)],
        "DELETE WHERE code='B' 必须只删 B 行"
    );
    assert_eq!(
        table
            .index_manager
            .search_all(key_b.as_bytes())
            .await
            .unwrap(),
        vec![rid_a],
        "A 行条目必须在位（条目不误删）"
    );

    // 同值可重插：key('B') 下候选行值为 'A'，值核验不判重复。
    expect_affected(&db, "INSERT INTO t VALUES ('B', 5)", 1).await;

    // 全表 UPDATE（无 WHERE）：两行各恰一次。
    expect_affected(&db, "UPDATE t SET v = 0", 2).await;
    assert_eq!(
        rows_by_code(&db).await,
        vec![("A".to_string(), 0), ("B".to_string(), 0)],
        "全表 UPDATE 必须每行恰处理一次"
    );

    // 全表 DELETE（无 WHERE）：清两行。
    expect_affected(&db, "DELETE FROM t", 2).await;
    expect_count(&db, "t", 0).await;

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// S16（T3）：取消 TEXT 键写入后索引自洽——既有键可查、被取消键可重插、
/// 完整性无 Error（夹具镜像 index_write_atomicity_test 先例）。
#[tokio::test]
async fn cancelled_text_key_write_keeps_index_consistent() {
    use rtsql::storage::integrity::check_integrity;
    use rtsql::storage::{WritePauseHandle, WritePausePosition};
    use std::future::Future;
    use std::pin::Pin;
    use std::time::Duration;

    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    exec_ok(&db, "CREATE TABLE t (code TEXT PRIMARY KEY, v INT)").await;
    for id in 1..=92 {
        exec_ok(&db, &format!("INSERT INTO t VALUES ('r{id}', {id})")).await;
    }

    let table = db.get_table("t").await.unwrap();
    let pause: WritePauseHandle = table
        .index_manager
        .arm_write_pause(WritePausePosition::AfterStructureChangeBeforeRootPublish);

    // 后台语句：第 93 个键触发叶分裂与换根；到达暂停点即取消。
    let mut statement: Pin<Box<dyn Future<Output = _>>> =
        Box::pin(db.execute_sql("INSERT INTO t VALUES ('r93', 93)"));
    let mut anchor = Box::pin(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if pause.arrivals() >= 1 {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("write-pause arrival must be reachable")
    });
    tokio::select! {
        biased;
        _ = &mut anchor => {},
        outcome = &mut statement => panic!(
            "statement finished before write-pause arrival: {outcome:?}"
        ),
    }
    drop(statement);
    pause.release();
    pause.disarm();

    // 下一条写语句触发隐式事务回收。
    exec_ok(&db, "CREATE TABLE t2 (id INT PRIMARY KEY)").await;
    expect_affected(&db, "INSERT INTO t2 VALUES (1)", 1).await;

    // 既有键抽样可查。
    for id in [1, 46, 92] {
        match to_response(
            db.execute_sql(&format!("SELECT v FROM t WHERE code = 'r{id}'"))
                .await,
        ) {
            Response::QueryResult { rows } => assert_eq!(rows.len(), 1, "r{id}"),
            other => panic!("Expected QueryResult, got {other:?}"),
        }
    }
    // 被取消键可重插。
    expect_affected(&db, "INSERT INTO t VALUES ('r93', 93)", 1).await;
    expect_count(&db, "t", 93).await;

    let report = check_integrity(&db.buffer_pool, &db.table_manager)
        .await
        .expect("check_integrity must complete");
    assert_eq!(
        report.error_count(),
        0,
        "no error-level integrity findings: {:?}",
        report.findings
    );

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}
