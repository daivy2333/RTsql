//! MS67 Iteration 001（Task T8）：`WITH RECURSIVE` 与 SQLite 的独立差分网。
//!
//! RTsql（lib 真实入口 `execute_sql` → `to_response` 行集）与 rusqlite 内存库
//! 对同一递归语句行集比较。独立于 `sql_differential_test.rs`（该库绑定固定
//! 种子数据集与白名单结构，design D6）——本文件只覆盖递归查询面，白名单机制
//! 同型四元组且初始为空：任何白名单外分歧即失败（预期零分歧）。
//!
//! 无 ORDER BY 的行集按稳定排序归一（消除无序行序差；RTsql 与 SQLite 的
//! 递归产出序各自确定性但不互为承诺）。数据面仅 INT，整数结果远小于 2^53，
//! f64 表示精确。

#![cfg(all(feature = "network", feature = "cli"))]
use rtsql::database::Database;
use rtsql::network::protocol::{to_response, Response};
use rusqlite::types::Value as SqValue;
use rusqlite::Connection;
use serde_json::Value as JsonVal;
use std::cmp::Ordering;
use tempfile::{tempdir, TempDir};

// ---------------------------------------------------------------------------
// 归一化（sql_differential_test.rs NormVal 思路：行间稳定排序）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum NormVal {
    Null,
    Num(f64),
    Text(String),
}

impl Eq for NormVal {}

impl PartialOrd for NormVal {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for NormVal {
    fn cmp(&self, other: &Self) -> Ordering {
        fn rank(v: &NormVal) -> u8 {
            match v {
                NormVal::Null => 0,
                NormVal::Num(_) => 1,
                NormVal::Text(_) => 2,
            }
        }
        rank(self)
            .cmp(&rank(other))
            .then_with(|| match (self, other) {
                (NormVal::Num(a), NormVal::Num(b)) => a.partial_cmp(b).unwrap_or(Ordering::Equal),
                (NormVal::Text(a), NormVal::Text(b)) => a.cmp(b),
                _ => Ordering::Equal,
            })
    }
}

type NormRows = Vec<Vec<NormVal>>;

fn norm_rt(v: &JsonVal) -> NormVal {
    match v {
        JsonVal::Null => NormVal::Null,
        JsonVal::Bool(b) => NormVal::Num(if *b { 1.0 } else { 0.0 }),
        JsonVal::Number(n) => NormVal::Num(
            n.as_f64()
                .unwrap_or_else(|| panic!("non-finite number in result: {n}")),
        ),
        JsonVal::String(s) => NormVal::Text(s.clone()),
        other => panic!("unexpected JSON value in query result: {other}"),
    }
}

fn norm_sq(v: SqValue) -> NormVal {
    match v {
        SqValue::Null => NormVal::Null,
        SqValue::Integer(i) => NormVal::Num(i as f64),
        SqValue::Real(f) => NormVal::Num(f),
        SqValue::Text(s) => NormVal::Text(s),
        SqValue::Blob(b) => panic!("unexpected BLOB in differential result ({} bytes)", b.len()),
    }
}

/// 行间稳定排序（消除无 ORDER BY 查询的输出顺序差异）。
fn normalize(rows: impl Iterator<Item = Vec<NormVal>>) -> NormRows {
    let mut out: NormRows = rows.collect();
    out.sort();
    out
}

// ---------------------------------------------------------------------------
// 白名单（机制同型四元组，初始为空——预期零分歧）
// ---------------------------------------------------------------------------

/// (查询 ID, 分歧描述, 原因分类, 规避方式)
const KNOWN_DIVERGENCES: &[(&str, &str, &str, &str)] = &[];

/// 白名单条目结构自检（sql_differential_test.rs 同型）。
#[test]
fn whitelist_entries_are_fully_classified() {
    for (id, desc, class, workaround) in KNOWN_DIVERGENCES {
        assert!(!id.is_empty(), "whitelist entry has empty id");
        assert!(
            !desc.is_empty(),
            "[{id}] whitelist entry has empty description"
        );
        assert!(
            *class == "known-semantic-difference" || *class == "suspected-product-defect",
            "[{id}] unknown classification: {class}"
        );
        assert!(
            !workaround.is_empty(),
            "[{id}] whitelist entry has empty workaround"
        );
    }
}

fn assert_rows_match(id: &str, rt: &NormRows, sq: &NormRows) {
    if rt == sq {
        return;
    }
    if KNOWN_DIVERGENCES.iter().any(|(wid, _, _, _)| *wid == id) {
        // 白名单登记的已知分歧按条目规避方式容忍。
        return;
    }
    panic!(
        "[{id}] differential divergence outside whitelist (RT={rt:?} | SQLite={sq:?}); \
         register it in KNOWN_DIVERGENCES with (id, description, class, workaround) or fix the semantics"
    );
}

// ---------------------------------------------------------------------------
// 引擎构建与执行
// ---------------------------------------------------------------------------

fn db_path(dir: &TempDir) -> std::path::PathBuf {
    dir.path().join("test")
}

fn sq_execute(conn: &Connection, sql: &str) {
    conn.execute(sql, []).expect("rusqlite setup failed");
}

async fn rt_rows(db: &Database, id: &str, sql: &str) -> NormRows {
    let resp = to_response(db.execute_sql(sql).await);
    match resp {
        Response::QueryResult { rows } => {
            normalize(rows.iter().map(|row| row.iter().map(norm_rt).collect()))
        }
        Response::Error { message, .. } => {
            panic!("[{id}] RTsql side failed: {message} ({sql})")
        }
        other => panic!("[{id}] unexpected response: {other:?} ({sql})"),
    }
}

fn sq_rows(conn: &Connection, _id: &str, sql: &str) -> NormRows {
    let mut stmt = conn.prepare(sql).expect("rusqlite prepare failed");
    let columns = stmt.column_count();
    let mapped = stmt
        .query_map([], |row| {
            let mut values = Vec::with_capacity(columns);
            for idx in 0..columns {
                values.push(norm_sq(row.get_ref(idx)?.into()));
            }
            Ok(values)
        })
        .expect("rusqlite query failed");
    normalize(mapped.map(|r| r.expect("rusqlite row read failed")))
}

/// 双引擎同语句行集差分（归一后比较）。
async fn differential(db: &Database, conn: &Connection, id: &str, sql: &str) {
    let rt = rt_rows(db, id, sql).await;
    let sq = sq_rows(conn, id, sql);
    assert_rows_match(id, &rt, &sq);
}

// ---------------------------------------------------------------------------
// 场景（Task T8：链式遍历、树形遍历、成环 UNION 收敛、多定义、通道包裹）
// ---------------------------------------------------------------------------

/// R8（RTM 首测）：小图（链 + 分叉）UNION ALL 行集差分。
#[tokio::test]
async fn graph_traversal_matches_sqlite() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    let conn = Connection::open_in_memory().unwrap();

    // edges 带显式主键列（无显式主键表的隐式首列唯一键会拒绝重复 src 入库；
    // 两引擎同一 DDL，SQLite INTEGER PRIMARY KEY 为 rowid 别名，显式 id 值合法）。
    let setup = [
        "CREATE TABLE edges (eid INT PRIMARY KEY, src INT, dst INT)",
        "INSERT INTO edges VALUES (1, 1, 2)",
        "INSERT INTO edges VALUES (2, 2, 3)",
        "INSERT INTO edges VALUES (3, 3, 4)",
        "INSERT INTO edges VALUES (4, 10, 20)",
        "INSERT INTO edges VALUES (5, 10, 30)",
        "INSERT INTO edges VALUES (6, 20, 40)",
    ];
    for sql in setup {
        db.execute_sql(sql).await.unwrap();
        sq_execute(&conn, sql);
    }

    let chain = "WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT dst FROM edges JOIN walk ON src = walk.n) SELECT n FROM walk";
    differential(&db, &conn, "R8-chain", chain).await;

    let fork = "WITH RECURSIVE walk(n) AS (SELECT 10 UNION ALL SELECT dst FROM edges JOIN walk ON src = walk.n) SELECT n FROM walk";
    differential(&db, &conn, "R8-fork", fork).await;

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R8：树形遍历（UNION 去重形态）差分。
#[tokio::test]
async fn tree_traversal_matches_sqlite() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    let conn = Connection::open_in_memory().unwrap();

    let setup = [
        "CREATE TABLE edges (eid INT PRIMARY KEY, src INT, dst INT)",
        "INSERT INTO edges VALUES (1, 1, 2)",
        "INSERT INTO edges VALUES (2, 1, 3)",
        "INSERT INTO edges VALUES (3, 2, 4)",
        "INSERT INTO edges VALUES (4, 2, 5)",
        "INSERT INTO edges VALUES (5, 3, 6)",
    ];
    for sql in setup {
        db.execute_sql(sql).await.unwrap();
        sq_execute(&conn, sql);
    }

    let tree = "WITH RECURSIVE reach(n) AS (SELECT 1 UNION SELECT dst FROM edges JOIN reach ON src = reach.n) SELECT n FROM reach";
    differential(&db, &conn, "R8-tree", tree).await;

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R8：成环输入 UNION 收敛差分（不动点结果一致）。
#[tokio::test]
async fn cycle_union_converges_matches_sqlite() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    let conn = Connection::open_in_memory().unwrap();

    let setup = [
        "CREATE TABLE edges (src INT, dst INT)",
        "INSERT INTO edges VALUES (1, 2)",
        "INSERT INTO edges VALUES (2, 3)",
        "INSERT INTO edges VALUES (3, 1)",
    ];
    for sql in setup {
        db.execute_sql(sql).await.unwrap();
        sq_execute(&conn, sql);
    }

    let cycle = "WITH RECURSIVE walk(n) AS (SELECT 1 UNION SELECT dst FROM edges JOIN walk ON src = walk.n) SELECT n FROM walk";
    differential(&db, &conn, "R8-cycle", cycle).await;

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R8：多定义差分（非递归定义消费递归定义结果）。
#[tokio::test]
async fn multi_definition_matches_sqlite() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    let conn = Connection::open_in_memory().unwrap();

    let setup = [
        "CREATE TABLE edges (src INT, dst INT)",
        "INSERT INTO edges VALUES (1, 2)",
        "INSERT INTO edges VALUES (2, 3)",
        "INSERT INTO edges VALUES (3, 4)",
    ];
    for sql in setup {
        db.execute_sql(sql).await.unwrap();
        sq_execute(&conn, sql);
    }

    let multi = "WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT dst FROM edges JOIN walk ON src = walk.n), \
                 total(c) AS (SELECT count(*) FROM walk) \
                 SELECT c FROM total";
    differential(&db, &conn, "R8-multi-definition", multi).await;

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R8：通道包裹（派生表 / JOIN / 子查询消费递归 CTE）差分。
#[tokio::test]
async fn channel_wrappers_match_sqlite() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    let conn = Connection::open_in_memory().unwrap();

    let setup = [
        "CREATE TABLE edges (src INT, dst INT)",
        "INSERT INTO edges VALUES (1, 2)",
        "INSERT INTO edges VALUES (2, 3)",
        "INSERT INTO edges VALUES (3, 4)",
        "CREATE TABLE nodes (id INT PRIMARY KEY)",
        "INSERT INTO nodes VALUES (1)",
        "INSERT INTO nodes VALUES (2)",
        "INSERT INTO nodes VALUES (3)",
        "INSERT INTO nodes VALUES (4)",
        "INSERT INTO nodes VALUES (99)",
    ];
    for sql in setup {
        db.execute_sql(sql).await.unwrap();
        sq_execute(&conn, sql);
    }

    let derived = "WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT dst FROM edges JOIN walk ON src = walk.n) \
                   SELECT n FROM (SELECT n FROM walk) d ORDER BY n";
    differential(&db, &conn, "R8-wrapper-derived", derived).await;

    let join = "WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT dst FROM edges JOIN walk ON src = walk.n) \
                SELECT e.dst FROM walk JOIN edges e ON walk.n = e.src ORDER BY e.dst";
    differential(&db, &conn, "R8-wrapper-join", join).await;

    let subquery = "WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT dst FROM edges JOIN walk ON src = walk.n) \
                    SELECT id FROM nodes WHERE id IN (SELECT n FROM walk) ORDER BY id";
    differential(&db, &conn, "R8-wrapper-subquery", subquery).await;

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}
