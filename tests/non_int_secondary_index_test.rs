//! MS66 Iteration 003：二级索引面的非 INT 键列行为。
//!
//! T10：CREATE INDEX 接受全部可键控列类型，含非 INT 键列按世代 2（哈希派生）
//! 建树与维护，close→reopen 后等值派生同源；T11：等值回表核验、非 INT 键列
//! 范围回退、超容量值等值命中。语句从 `Database::execute_sql` 进入。

use rtsql::database::Database;
use rtsql::{SqlOutcome, Value};
use std::path::PathBuf;
use tempfile::{tempdir, TempDir};

fn db_path(dir: &TempDir, name: &str) -> PathBuf {
    dir.path().join(name)
}

async fn exec(db: &Database, sql: &str) {
    db.execute_sql(sql)
        .await
        .unwrap_or_else(|error| panic!("{sql} failed: {error}"));
}

async fn query_rows(db: &Database, sql: &str) -> Vec<Vec<Value>> {
    match db.execute_sql(sql).await.expect(sql) {
        SqlOutcome::Rows { rows, .. } => rows,
        other => panic!("{sql}: expected rows, got {other:?}"),
    }
}

async fn explain(db: &Database, sql: &str) -> String {
    query_rows(db, &format!("EXPLAIN {sql}"))
        .await
        .into_iter()
        .map(|row| match &row[0] {
            Value::String(text) => text.clone(),
            other => panic!("plan cell must be a string, got {other:?}"),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

async fn index_generations(db: &Database, table: &str) -> Vec<(String, u8)> {
    let meta = db.get_table(table).await.expect(table);
    let mut entries: Vec<(String, u8)> = meta
        .secondary_indexes
        .iter()
        .map(|index| (index.name.clone(), index.generation))
        .collect();
    entries.sort();
    entries
}

fn sorted_rows(mut rows: Vec<Vec<Value>>) -> Vec<Vec<Value>> {
    rows.sort_by(|left, right| format!("{left:?}").cmp(&format!("{right:?}")));
    rows
}

/// T10 首测（R6/S7 写入面）：全部可键控列类型的 CREATE INDEX 成功登记；
/// 含任一非 INT 键列的索引按世代 2 登记，全 INT 单列与组合保持世代 1。
#[tokio::test]
async fn create_index_accepts_all_keyable_types_and_assigns_generation_two() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir, "gen")).await.unwrap();

    exec(
        &db,
        "CREATE TABLE m (
            id INT PRIMARY KEY,
            i1 INT, i2 INT,
            f FLOAT, b BOOLEAN, d DATE, ts TIMESTAMP,
            dec DECIMAL(10,2), blob BLOB, txt VARCHAR(100)
        )",
    )
    .await;
    exec(
        &db,
        "INSERT INTO m VALUES (
            1, 10, 20,
            1.5, TRUE, '2024-01-15', '2024-01-15 10:00:00',
            1.23, X'ABCD', 'text'
        )",
    )
    .await;

    for (name, columns) in [
        ("idx_i1", "i1"),
        ("idx_ii", "i1, i2"),
        ("idx_f", "f"),
        ("idx_b", "b"),
        ("idx_d", "d"),
        ("idx_ts", "ts"),
        ("idx_dec", "dec"),
        ("idx_blob", "blob"),
        ("idx_txt", "txt"),
        ("idx_mix", "b, txt"),
        ("idx_if", "i1, f"),
    ] {
        exec(&db, &format!("CREATE INDEX {name} ON m ({columns})")).await;
    }

    assert_eq!(
        index_generations(&db, "m").await,
        vec![
            ("idx_b".to_string(), 2),
            ("idx_blob".to_string(), 2),
            ("idx_d".to_string(), 2),
            ("idx_dec".to_string(), 2),
            ("idx_f".to_string(), 2),
            ("idx_i1".to_string(), 1),
            ("idx_if".to_string(), 2),
            ("idx_ii".to_string(), 1),
            ("idx_mix".to_string(), 2),
            ("idx_ts".to_string(), 2),
            ("idx_txt".to_string(), 2),
        ],
        "generation assignment follows the key-column type set: any non-INT key column is generation 2, all-INT stays generation 1"
    );

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// T10 GREEN（持久面）：gen-2 索引 close→reopen 后世代读回、等值派生同源、
/// 条目维护（INSERT/UPDATE/DELETE）正常。
#[tokio::test]
async fn gen2_index_survives_reopen_with_equality_and_maintenance() {
    let dir = tempdir().unwrap();
    let path = db_path(&dir, "persist");
    {
        let db = Database::open(&path).await.unwrap();
        exec(&db, "CREATE TABLE t (id INT PRIMARY KEY, txt VARCHAR(100), f FLOAT)").await;
        exec(&db, "INSERT INTO t VALUES (1, 'alpha', 1.5)").await;
        exec(&db, "INSERT INTO t VALUES (2, 'beta', 2.5)").await;
        exec(&db, "CREATE INDEX idx_txt ON t(txt)").await;
        exec(&db, "CREATE INDEX idx_f ON t(f)").await;
        db.close().await.unwrap();
    }

    let db = Database::open(&path).await.unwrap();
    assert_eq!(
        index_generations(&db, "t").await,
        vec![("idx_f".to_string(), 2), ("idx_txt".to_string(), 2)],
        "generation 2 must round-trip through the catalog tail"
    );

    let equality = "SELECT id, txt, f FROM t WHERE txt = 'alpha'";
    assert_eq!(
        sorted_rows(query_rows(&db, equality).await),
        vec![vec![Value::Int(1), Value::String("alpha".into()), Value::Float(1.5)]],
        "reopen equality must hit through the same derivation"
    );
    let plan = explain(&db, equality).await;
    assert!(
        plan.contains("IndexScanAll") && plan.contains("index=idx_txt"),
        "reopen equality must route to idx_txt, got: {plan}"
    );
    assert_eq!(
        sorted_rows(query_rows(&db, "SELECT id, txt, f FROM t WHERE f = 2.5").await),
        vec![vec![Value::Int(2), Value::String("beta".into()), Value::Float(2.5)]],
        "float equality must return the matching row"
    );

    // 维护面：INSERT / UPDATE / DELETE 后等值与全表一致。
    exec(&db, "INSERT INTO t VALUES (3, 'gamma', 3.5)").await;
    assert_eq!(
        sorted_rows(query_rows(&db, "SELECT id FROM t WHERE txt = 'gamma'").await),
        vec![vec![Value::Int(3)]],
        "post-reopen insert must maintain the gen-2 index"
    );
    exec(&db, "UPDATE t SET txt = 'alpha2' WHERE id = 1").await;
    assert!(query_rows(&db, "SELECT id FROM t WHERE txt = 'alpha'").await.is_empty());
    assert_eq!(
        sorted_rows(query_rows(&db, "SELECT id FROM t WHERE txt = 'alpha2'").await),
        vec![vec![Value::Int(1)]],
        "post-reopen update must migrate the gen-2 entry"
    );
    exec(&db, "DELETE FROM t WHERE id = 2").await;
    assert!(query_rows(&db, "SELECT id FROM t WHERE txt = 'beta'").await.is_empty());
    assert_eq!(
        sorted_rows(query_rows(&db, "SELECT id, txt FROM t").await),
        vec![
            vec![Value::Int(1), Value::String("alpha2".into())],
            vec![Value::Int(3), Value::String("gamma".into())],
        ],
        "post-reopen delete must drop the gen-2 entry"
    );

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// T11 首测（R6/S7 读取面）：超容量长字符串入树且等值走 `IndexScanAll`
/// 命中，键值不截断、列不加长度上限；BLOB 作索引列值入树，等值字面量
/// 不经探针时回退扫描且结果正确；NULL 不入树。
#[tokio::test]
async fn over_capacity_secondary_index_equality_hits() {
    use rtsql::storage::page_format::ColumnType;

    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir, "over")).await.unwrap();

    exec(
        &db,
        "CREATE TABLE t (id INT PRIMARY KEY, txt VARCHAR(200), blob BLOB)",
    )
    .await;
    let prefix = "a".repeat(30);
    let long_a = format!("{prefix}aaa");
    let long_b = format!("{prefix}bbb");
    exec(&db, &format!("INSERT INTO t VALUES (1, '{long_a}', X'0102')")).await;
    exec(&db, &format!("INSERT INTO t VALUES (2, '{long_b}', X'0304')")).await;
    exec(&db, "INSERT INTO t VALUES (3, 'short', X'0506')").await;
    exec(&db, "INSERT INTO t VALUES (4, NULL, NULL)").await;

    exec(&db, "CREATE INDEX idx_txt ON t(txt)").await;
    exec(&db, "CREATE INDEX idx_blob ON t(blob)").await;

    // 写入面：超容量值与 BLOB 值入树（世代 2 哈希键），NULL 不入树。
    let meta = db.get_table("t").await.expect("t table");
    let txt_type = {
        let mut text: Option<ColumnType> = None;
        for (name, column_type) in &meta.columns {
            if name == "txt" {
                text = Some(column_type.clone());
            }
        }
        text.expect("txt column")
    };
    let key_a = Value::derive_secondary_index_key(
        std::slice::from_ref(&txt_type),
        &[Value::String(long_a.clone())],
        2,
    )
    .expect("overlong text must derive under generation 2");
    let key_b = Value::derive_secondary_index_key(
        std::slice::from_ref(&txt_type),
        &[Value::String(long_b.clone())],
        2,
    )
    .expect("overlong text must derive under generation 2");
    assert_ne!(
        key_a.as_bytes(),
        key_b.as_bytes(),
        "values sharing a 30-byte prefix must stay distinct under hashed keys"
    );

    let txt_entries = meta
        .secondary_indexes
        .iter()
        .find(|index| index.name == "idx_txt")
        .expect("idx_txt registered")
        .index
        .scan_all()
        .await
        .expect("scan_all idx_txt");
    assert_eq!(
        txt_entries.len(),
        3,
        "three non-NULL text rows must be in the tree, overlong values included"
    );
    let keys: Vec<_> = txt_entries.iter().map(|(bytes, _)| bytes.as_slice()).collect();
    assert!(keys.contains(&key_a.as_bytes()), "long_a key in tree");
    assert!(keys.contains(&key_b.as_bytes()), "long_b key in tree");
    let blob_entries = meta
        .secondary_indexes
        .iter()
        .find(|index| index.name == "idx_blob")
        .expect("idx_blob registered")
        .index
        .scan_all()
        .await
        .expect("scan_all idx_blob");
    assert_eq!(blob_entries.len(), 3, "three non-NULL blob rows in the tree");

    // 等值命中面：超容量 TEXT 等值走 IndexScanAll，命中且不截断。
    for (value, id) in [(&long_a, 1), (&long_b, 2)] {
        let sql = format!("SELECT id FROM t WHERE txt = '{value}'");
        assert_eq!(
            query_rows(&db, &sql).await,
            vec![vec![Value::Int(id)]],
            "overlong equality must hit exactly its own row"
        );
        let plan = explain(&db, &sql).await;
        assert!(
            plan.contains("IndexScanAll") && plan.contains("index=idx_txt"),
            "overcapacity equality must route to idx_txt on IndexScanAll, got: {plan}"
        );
    }
    assert!(
        query_rows(&db, &format!("SELECT id FROM t WHERE txt = '{prefix}'")).await.is_empty(),
        "the shared 30-byte prefix alone must not match the longer rows (no truncation)"
    );

    // BLOB 等值：字面量不经索引探针，回退扫描且结果正确。
    assert_eq!(
        sorted_rows(query_rows(&db, "SELECT id FROM t WHERE blob = X'0102'").await),
        vec![vec![Value::Int(1)]],
        "blob equality must return only the matching row"
    );

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// T11 首测（R5/S6）：非 INT 键列（单列与混型组合）上的范围谓词不走索引
/// 范围扫描——EXPLAIN 无 `IndexRangeScan`，结果与扫描基线一致；同表全 INT
/// 索引的范围路由保持 `IndexRangeScan`。
#[tokio::test]
async fn non_int_key_column_range_stays_scan() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir, "range")).await.unwrap();

    exec(
        &db,
        "CREATE TABLE t (id INT PRIMARY KEY, txt VARCHAR(200), n INT)",
    )
    .await;
    let overlong = format!("abc{}", "d".repeat(40));
    for (id, txt, n) in [
        (1, "abc".to_string(), -5),
        (2, overlong.clone(), 0),
        (3, "zzz".to_string(), 3),
        (4, "NULL".to_string(), 7),
    ] {
        let value = if txt == "NULL" { "NULL".to_string() } else { format!("'{txt}'") };
        exec(&db, &format!("INSERT INTO t VALUES ({id}, {value}, {n})")).await;
    }

    let txt_ranges = [
        "SELECT id, txt FROM t WHERE txt > 'ab'",
        "SELECT id, txt FROM t WHERE txt BETWEEN 'a' AND 'b'",
    ];
    let mix_ranges = [
        "SELECT id, txt, n FROM t WHERE n > 0",
        "SELECT id, txt, n FROM t WHERE n BETWEEN -1 AND 5",
    ];
    let int_range = "SELECT id, txt, n FROM t WHERE n > 2";

    let mut baselines = Vec::new();
    for sql in txt_ranges
        .iter()
        .copied()
        .chain(mix_ranges.iter().copied())
        .chain(std::iter::once(int_range))
    {
        baselines.push(query_rows(&db, sql).await);
    }

    exec(&db, "CREATE INDEX idx_txt ON t(txt)").await;
    exec(&db, "CREATE INDEX idx_mix ON t(n, txt)").await;
    exec(&db, "CREATE INDEX idx_n ON t(n)").await;

    let mut offset = 0;
    for sql in txt_ranges.iter() {
        assert_eq!(
            sorted_rows(query_rows(&db, sql).await),
            sorted_rows(baselines[offset].clone()),
            "{sql}: rows must match the scan baseline"
        );
        let plan = explain(&db, sql).await;
        assert!(
            !plan.contains("IndexRangeScan") && !plan.contains("IndexScanAll"),
            "{sql}: range on a non-INT key column must stay a scan, got: {plan}"
        );
        offset += 1;
    }
    for sql in mix_ranges.iter() {
        assert_eq!(
            sorted_rows(query_rows(&db, sql).await),
            sorted_rows(baselines[offset].clone()),
            "{sql}: rows must match the scan baseline"
        );
        let plan = explain(&db, sql).await;
        assert!(
            !plan.contains("index=idx_mix"),
            "{sql}: the mixed-type index must not serve a range predicate, got: {plan}"
        );
        offset += 1;
    }
    assert_eq!(
        sorted_rows(query_rows(&db, int_range).await),
        sorted_rows(baselines[offset].clone()),
        "{int_range}: rows must match the scan baseline"
    );
    let plan = explain(&db, int_range).await;
    assert!(
        plan.contains("IndexRangeScan") && plan.contains("index=idx_n"),
        "all-INT index range must still route to IndexRangeScan idx_n, got: {plan}"
    );

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// T11 首测（R4）：二级索引树内的同键异值碰撞态下，两个值各自的等值查询
/// 只返回探针匹配行——无漏行、无误增行。FNV-1a 128 位碰撞输入不可求解
/// 获得，夹具在索引树直接插入同键异值条目构造碰撞态（Iteration 000/001
/// 先例）。
#[tokio::test]
async fn secondary_equality_collision_returns_only_matching_row() {
    use rtsql::storage::page_format::ColumnType;

    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir, "collision")).await.unwrap();

    exec(
        &db,
        "CREATE TABLE t (id INT PRIMARY KEY, txt VARCHAR(100), v INT)",
    )
    .await;
    exec(&db, "INSERT INTO t VALUES (1, 'A', 1)").await;
    exec(&db, "INSERT INTO t VALUES (2, 'B', 2)").await;
    exec(&db, "CREATE INDEX idx_txt ON t(txt)").await;

    // 夹具前置：把 B 行的条目再插到 key('A') 下（保留 B 的原条目）——
    // key('A') 同时指向两行（碰撞态）。
    let meta = db.get_table("t").await.expect("t table");
    let txt_type: ColumnType = meta
        .columns
        .iter()
        .find(|(name, _)| name == "txt")
        .map(|(_, column_type)| column_type.clone())
        .expect("txt column");
    let key_a = Value::derive_secondary_index_key(
        std::slice::from_ref(&txt_type),
        &[Value::String("A".to_string())],
        2,
    )
    .expect("key('A')");
    let key_b = Value::derive_secondary_index_key(
        std::slice::from_ref(&txt_type),
        &[Value::String("B".to_string())],
        2,
    )
    .expect("key('B')");
    let index = meta
        .secondary_indexes
        .iter()
        .find(|index| index.name == "idx_txt")
        .expect("idx_txt registered")
        .index
        .clone();
    let rid_b = index
        .search(key_b.as_bytes())
        .await
        .expect("search key('B')")
        .expect("'B' must be indexed");
    index
        .insert(key_a.as_bytes(), rid_b)
        .await
        .expect("transplant B's entry under key('A')");
    assert_eq!(
        index.search_all(key_a.as_bytes()).await.expect("search_all").len(),
        2,
        "fixture precondition: key('A') must point at two rows (collision state)"
    );

    // 两值各自的等值只返回探针匹配行。
    let rows_a = query_rows(&db, "SELECT id, v FROM t WHERE txt = 'A'").await;
    assert_eq!(
        rows_a,
        vec![vec![Value::Int(1), Value::Int(1)]],
        "collision state: txt = 'A' must return only the matching row"
    );
    let rows_b = query_rows(&db, "SELECT id, v FROM t WHERE txt = 'B'").await;
    assert_eq!(
        rows_b,
        vec![vec![Value::Int(2), Value::Int(2)]],
        "collision state: txt = 'B' must return only the matching row (no missing row)"
    );

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}
