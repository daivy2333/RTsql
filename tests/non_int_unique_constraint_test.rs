//! MS66 Iteration 002 — 非 INT 单列 UNIQUE 与组合 UNIQUE（T7/T8/T9）
//!
//! change: 2026-12-04-ms66-non-int-key-encoding
//!
//! T7：计划期放开（列级非 INT UNIQUE、组合 UNIQUE 建表成功）、catalog 扩展
//! 唯一约束节持久化、重开承载在位、旧行 INT positional 行为不变。
//!
//! T8 追加六写口用例；T9 追加恢复与 dump/restore 用例。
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
// T7：计划期放开与承载
// ===========================================================================

/// R2/R3（T7 First test）：列级非 INT UNIQUE 与组合 UNIQUE 建表成功；catalog
/// 行扩展节读回与声明一致；close 重开后 TableMeta 唯一索引在位；旧行对照：
/// 仅 INT positional UNIQUE 表的打开行为不变。
#[tokio::test]
async fn create_table_non_int_and_composite_unique_declared_and_persisted() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    // 列级非 INT UNIQUE：建表成功（RED 现状：UNIQUE (INT columns only)）。
    to_response(
        db.execute_sql("CREATE TABLE u (id INTEGER PRIMARY KEY, email TEXT UNIQUE)")
            .await,
    );
    // 组合 UNIQUE：建表成功（RED 现状：composite UNIQUE 拒绝）。
    to_response(
        db.execute_sql("CREATE TABLE c (a INTEGER, b TEXT, UNIQUE(a, b))")
            .await,
    );
    // INT positional 唯一对照表：旧行为不变。
    to_response(
        db.execute_sql("CREATE TABLE p (id INTEGER PRIMARY KEY, code INT UNIQUE)")
            .await,
    );

    // 扩展节读回：u 一项 [1]，c 一项 [0, 1]，根页非零；positional 表走
    // unique_roots 旧段、无扩展节。
    let rows = db
        .table_manager
        .catalog()
        .scan_tables()
        .await
        .unwrap();
    let u = rows.iter().find(|r| r.table_name == "u").unwrap();
    assert_eq!(u.unique_constraints.len(), 1, "u: one extended entry");
    assert_eq!(u.unique_constraints[0].columns, vec![1], "u: email ordinal");
    assert_ne!(u.unique_constraints[0].root, 0, "u: tree allocated");
    assert!(u.unique_roots.is_empty(), "u: no positional roots");

    let c = rows.iter().find(|r| r.table_name == "c").unwrap();
    assert_eq!(c.unique_constraints.len(), 1, "c: one extended entry");
    assert_eq!(
        c.unique_constraints[0].columns,
        vec![0, 1],
        "c: (a, b) ordinals ascending"
    );
    assert_ne!(c.unique_constraints[0].root, 0, "c: tree allocated");
    assert!(c.unique_roots.is_empty(), "c: no positional roots");

    let p = rows.iter().find(|r| r.table_name == "p").unwrap();
    assert_eq!(p.unique_roots.len(), 1, "p: legacy positional section");
    assert!(
        p.unique_constraints.is_empty(),
        "p: no extended section (byte face unchanged)"
    );

    // close 重开：TableMeta 唯一索引在位（lib API 检查承载）。
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
    drop(db);
    let db2 = Database::open(&db_path(&dir)).await.unwrap();

    let meta_u = db2.table_manager.get_table("u").await.unwrap();
    assert_eq!(meta_u.unique_indexes.len(), 1, "u reopened: one entry");
    assert_eq!(
        meta_u.unique_indexes[0].columns,
        vec![1],
        "u reopened: email ordinal"
    );
    let meta_c = db2.table_manager.get_table("c").await.unwrap();
    assert_eq!(meta_c.unique_indexes.len(), 1, "c reopened: one entry");
    assert_eq!(
        meta_c.unique_indexes[0].columns,
        vec![0, 1],
        "c reopened: composite ordinals"
    );

    let meta_p = db2.table_manager.get_table("p").await.unwrap();
    assert_eq!(meta_p.unique_indexes.len(), 1, "p reopened: positional");
    assert_eq!(
        meta_p.unique_indexes[0].columns,
        vec![1],
        "p reopened: code ordinal"
    );
    let p_root_before = rows.iter().find(|r| r.table_name == "p").unwrap().unique_roots[0];
    let p_rows = db2
        .table_manager
        .catalog()
        .scan_tables()
        .await
        .unwrap();
    assert_eq!(
        p_rows.iter().find(|r| r.table_name == "p").unwrap().unique_roots[0],
        p_root_before,
        "p reopened: positional root loaded from catalog"
    );

    db2.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// S15（T7）→ MS65 Iter001（D5）翻转后的拒绝形态：FK 声明矩阵越界面（父表
/// 缺失）仍计划期点名拒绝，合法声明随 D5 放开；具名表级单列 UNIQUE 放开后
/// 同样成功，且折叠进列标志既有通道（INT 唯一列落 positional 根段，不进
/// 扩展节——显式 rid 主键使 `a` 的折叠可观测）。
#[tokio::test]
async fn rejection_surface_unchanged_and_named_unique_folds() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    expect_error(
        &db,
        "CREATE TABLE t (a INT REFERENCES x(i))",
        "references non-existent table 'x'",
    )
    .await;
    to_response(
        db.execute_sql("CREATE TABLE n (rid INTEGER PRIMARY KEY, a INT, CONSTRAINT k UNIQUE (a))")
            .await,
    );

    // 折叠断言：具名表级单列 UNIQUE 走列标志 → positional 根段；扩展节为空
    //（扩展节只登记非 INT 单列与组合登记项）。
    let rows = db
        .table_manager
        .catalog()
        .scan_tables()
        .await
        .unwrap();
    let n = rows.iter().find(|r| r.table_name == "n").unwrap();
    assert_eq!(n.unique_roots.len(), 1, "n: folded named UNIQUE takes the positional channel");
    assert!(
        n.unique_constraints.is_empty(),
        "n: folded named UNIQUE must not register in the extended section"
    );

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

// ===========================================================================
// T8：六写口唯一约束生效
// ===========================================================================

/// R2/S3（T8 First test）：TEXT UNIQUE 表 `'a@x'`、NULL、NULL、`'a@x'` →
/// 前三成功第四拒绝；两 NULL 共存；拒绝零副作用（行数不变）。
#[tokio::test]
async fn non_int_unique_duplicate_rejected_side_effect_free() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    to_response(
        db.execute_sql("CREATE TABLE u (id INTEGER PRIMARY KEY, email TEXT UNIQUE)")
            .await,
    );
    expect_affected(&db, "INSERT INTO u VALUES (1, 'a@x')", 1).await;
    expect_affected(&db, "INSERT INTO u VALUES (2, NULL)", 1).await;
    expect_affected(&db, "INSERT INTO u VALUES (3, NULL)", 1).await;
    expect_count(&db, "u", 3).await;

    // 同值第四次：点名拒绝、零副作用。
    expect_error(&db, "INSERT INTO u VALUES (4, 'a@x')", "Duplicate key").await;
    expect_count(&db, "u", 3).await;

    // NULL 共存不受影响。
    expect_affected(&db, "INSERT INTO u VALUES (4, NULL)", 1).await;
    expect_count(&db, "u", 4).await;

    // D7：非 NULL 不可键控值按声明类型点名（expected = STRING，不再硬编码
    // INT——BLOB 直呼数值变体即触发键位门）。
    expect_error(
        &db,
        "INSERT INTO u VALUES (5, 123)",
        "expects STRING",
    )
    .await;
    expect_count(&db, "u", 4).await;

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R3/S4（T8 First test）：组合 UNIQUE(a,b)——(1,'x')、(2,'x')、(1,NULL)、
/// (1,NULL) 成功，(1,'x') 拒绝。
#[tokio::test]
async fn composite_unique_duplicate_and_null_semantics() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    // 显式 rid 主键——a 非隐式首列主键，组合唯一语义按 S4 独立成立。
    to_response(
        db.execute_sql("CREATE TABLE c (rid INTEGER PRIMARY KEY, a INTEGER, b TEXT, UNIQUE(a, b))")
            .await,
    );
    expect_affected(&db, "INSERT INTO c VALUES (1, 1, 'x')", 1).await;
    expect_affected(&db, "INSERT INTO c VALUES (2, 2, 'x')", 1).await;
    expect_affected(&db, "INSERT INTO c VALUES (3, 1, NULL)", 1).await;
    expect_affected(&db, "INSERT INTO c VALUES (4, 1, NULL)", 1).await;
    expect_count(&db, "c", 4).await;

    expect_error(&db, "INSERT INTO c VALUES (5, 1, 'x')", "Duplicate key").await;
    expect_count(&db, "c", 4).await;

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// T7 承载面与 DROP COLUMN 的交互（Gate 3 自检发现）：扩展唯一约束节的键列
/// 序号必须随目录窄化平移——否则重开库按陈旧序号装载约束（列序号越界直接
/// 打不开库，或约束落到别的列上）。
#[tokio::test]
async fn extended_unique_ordinals_shift_with_dropped_column() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    to_response(
        db.execute_sql("CREATE TABLE u (rid INTEGER PRIMARY KEY, x INTEGER, email TEXT UNIQUE)")
            .await,
    );
    to_response(
        db.execute_sql(
            "CREATE TABLE c (rid INTEGER PRIMARY KEY, x INTEGER, a TEXT, b TEXT, UNIQUE(a, b))",
        )
        .await,
    );
    expect_affected(&db, "INSERT INTO u VALUES (1, 9, 'a@x')", 1).await;
    expect_affected(&db, "INSERT INTO c VALUES (1, 9, 'a', 'b')", 1).await;

    // 删掉键列之前的列——键列序号应平移（email: 2 → 1；(a, b): 2,3 → 1,2）。
    to_response(db.execute_sql("ALTER TABLE u DROP COLUMN x").await);
    to_response(db.execute_sql("ALTER TABLE c DROP COLUMN x").await);

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
    drop(db);

    // 重开：库可打开，约束仍指向正确列。
    let db2 = Database::open(&db_path(&dir)).await.unwrap();
    let meta_u = db2.table_manager.get_table("u").await.unwrap();
    assert_eq!(
        meta_u.unique_indexes[0].columns,
        vec![1],
        "u: email ordinal must shift to 1"
    );
    let meta_c = db2.table_manager.get_table("c").await.unwrap();
    assert_eq!(
        meta_c.unique_indexes[0].columns,
        vec![1, 2],
        "c: composite ordinals must shift to 1,2"
    );

    // 删列后行宽收窄——重复键仍须被拒。
    expect_error(&db2, "INSERT INTO u VALUES (2, 'a@x')", "Duplicate key").await;
    expect_error(&db2, "INSERT INTO c VALUES (2, 'a', 'b')", "Duplicate key").await;

    db2.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R3/S4 延伸（Gate 3 自检发现）：全 INT 组合键走有序形态时每列 8 字节，
/// 32 字节键容量只放得下 4 列——5 列及以上的组合 UNIQUE 不得因键派生
/// 越容量而静默失效（静默跳过等于「声明了却不生效」）。
#[tokio::test]
async fn composite_unique_beyond_int_key_capacity_still_enforced() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    to_response(
        db.execute_sql(
            "CREATE TABLE k (rid INTEGER PRIMARY KEY, a INTEGER, b INTEGER, c INTEGER, d INTEGER, e INTEGER, UNIQUE(a,b,c,d,e))",
        )
        .await,
    );
    expect_affected(&db, "INSERT INTO k VALUES (1, 1, 2, 3, 4, 5)", 1).await;
    expect_affected(&db, "INSERT INTO k VALUES (2, 1, 2, 3, 4, 6)", 1).await;
    expect_error(&db, "INSERT INTO k VALUES (3, 1, 2, 3, 4, 5)", "Duplicate key").await;
    expect_count(&db, "k", 2).await;

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R8（NaN 键值面）：FLOAT 唯一列 NaN → InvalidKeyValue 点名唯一列、
/// 零副作用（SQL 无 NaN 字面量通道，执行器直建注入——non_int_primary_key
/// 先例同型）。
#[tokio::test]
async fn nan_unique_value_rejected_with_invalid_key_value() {
    use rtsql::executor::{Executor, InsertExecutor, Value};
    use rtsql::storage::data::TableManager;
    use rtsql::storage::{BufferPool, FileStorage, StorageError};
    use std::sync::Arc;
    use tempfile::TempDir;

    let dir = TempDir::new().unwrap();
    let storage = Arc::new(FileStorage::open(&dir.path().join("nan.db")).unwrap());
    let buffer_pool = Arc::new(BufferPool::new(10, storage.clone()).unwrap());
    let table_mgr = TableManager::new(buffer_pool.clone(), storage).await.unwrap();
    table_mgr
        .create_table_with_constraints(
            "f",
            vec![
                (
                    "id".to_string(),
                    rtsql::storage::page_format::ColumnType::Int,
                    false,
                    false,
                    None,
                ),
                (
                    "ratio".to_string(),
                    rtsql::storage::page_format::ColumnType::Float,
                    false,
                    true,
                    None,
                ),
            ],
            "id",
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
        vec![vec![Value::Int(1), Value::Float(f64::NAN)]],
        0,
        None,
    );
    let err = executor
        .next()
        .await
        .expect_err("NaN unique value must be rejected");
    match err {
        StorageError::InvalidKeyValue { column, reason } => {
            assert_eq!(column, "ratio", "the unique column must be named");
            assert!(reason.contains("NaN"), "reason must name NaN: {reason}");
        }
        other => panic!("Expected InvalidKeyValue, got {other:?}"),
    }
    // 零副作用：唯一索引无条目。
    let entries = table_meta.unique_indexes[0].index.scan_all().await.unwrap();
    assert!(entries.is_empty(), "rejected row must not enter the unique index");
}

/// R2/R3/S5（六写口）：INSERT、UPSERT DO NOTHING / DO UPDATE / REPLACE、
/// UPDATE 改唯一列、INSERT…SELECT、CALL write_row 各自对非 INT/组合唯一
/// 约束重复拒绝或按语义处理。
#[tokio::test]
async fn six_write_ports_enforce_non_int_and_composite_unique() {
    use rtsql::executor::Value as ExecValue;
    use std::sync::Arc;

    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    // ---- INSERT（上方两例已覆盖单列与组合；此处补 FLOAT 单列） ----
    to_response(
        db.execute_sql("CREATE TABLE f (id INTEGER PRIMARY KEY, ratio FLOAT UNIQUE)")
            .await,
    );
    expect_affected(&db, "INSERT INTO f VALUES (1, 1.5)", 1).await;
    expect_error(&db, "INSERT INTO f VALUES (2, 1.5)", "Duplicate key").await;
    expect_count(&db, "f", 1).await;

    // ---- UPSERT DO NOTHING：命中唯一键 → 仲裁命中 → 零写入 ----
    to_response(
        db.execute_sql("CREATE TABLE un (id INTEGER PRIMARY KEY, email TEXT UNIQUE, v INT)")
            .await,
    );
    expect_affected(&db, "INSERT INTO un VALUES (1, 'a@x', 10)", 1).await;
    expect_affected(
        &db,
        "INSERT INTO un VALUES (2, 'a@x', 20) ON CONFLICT (email) DO NOTHING",
        0,
    )
    .await;
    expect_count(&db, "un", 1).await;

    // ---- UPSERT DO UPDATE：命中唯一键 → 按目标行更新 ----
    expect_affected(
        &db,
        "INSERT INTO un VALUES (2, 'a@x', 20) ON CONFLICT (email) DO UPDATE SET v = 30",
        1,
    )
    .await;
    let scalar = query_scalar(&db, "SELECT v FROM un WHERE id = 1").await;
    assert_eq!(scalar, serde_json::json!(30), "DO UPDATE must hit row id=1 via unique target");
    expect_count(&db, "un", 1).await;

    // ---- REPLACE INTO：命中唯一键 → 删旧行插新行 ----
    expect_affected(&db, "REPLACE INTO un VALUES (9, 'a@x', 99)", 1).await;
    expect_count(&db, "un", 1).await;
    let scalar = query_scalar(&db, "SELECT id FROM un WHERE email = 'a@x'").await;
    assert_eq!(scalar, serde_json::json!(9), "REPLACE must replace the conflicting row");
    // REPLACE 亦尊重组合唯一。
    to_response(
        db.execute_sql("CREATE TABLE comp (a INTEGER, b TEXT, UNIQUE(a, b))")
            .await,
    );
    expect_affected(&db, "INSERT INTO comp VALUES (1, 'x')", 1).await;
    expect_affected(&db, "REPLACE INTO comp VALUES (1, 'x')", 1).await;
    expect_count(&db, "comp", 1).await;

    // ---- UPDATE 改唯一列：改到已占用值拒绝、零副作用；NULL 化合法 ----
    expect_affected(&db, "INSERT INTO un VALUES (5, 'e5', 50)", 1).await;
    expect_error(&db, "UPDATE un SET email = 'a@x' WHERE id = 5", "Duplicate key").await;
    let scalar = query_scalar(&db, "SELECT email FROM un WHERE id = 5").await;
    assert_eq!(scalar, serde_json::json!("e5"), "rejected UPDATE must leave the row intact");
    expect_affected(&db, "UPDATE un SET email = NULL WHERE id = 5", 1).await;
    let scalar = query_scalar(&db, "SELECT COUNT(*) FROM un WHERE email IS NULL").await;
    assert_eq!(scalar, serde_json::json!(1), "NULL-ed unique value must leave the index");

    // ---- INSERT…SELECT：源行复制进唯一列 → 重复拒绝、整语句零新增 ----
    expect_error(
        &db,
        "INSERT INTO un (id, email, v) SELECT 6, email, v FROM un WHERE id = 9",
        "Duplicate key",
    )
    .await;
    expect_count(&db, "un", 2).await;

    // ---- CALL write_row：经共享行写门，重复拒绝 ----
    to_response(db.execute_sql("CREATE TABLE wr (id INTEGER PRIMARY KEY, tag TEXT UNIQUE)").await);
    expect_affected(&db, "INSERT INTO wr VALUES (1, 't')", 1).await;
    let handler: rtsql::database::OperationHandler = Arc::new(
        |ctx: rtsql::database::OperationContext, args: Vec<ExecValue>| {
            Box::pin(async move { ctx.write_row("wr", args).await })
        },
    );
    db.register_operation("wr_call", 2, handler)
        .expect("register");
    match db.execute_sql("CALL wr_call(2, 't')").await {
        Err(err) => assert!(
            err.message.contains("Duplicate key"),
            "CALL write duplicate must name UNIQUE, got: {err:?}"
        ),
        other => panic!("CALL write duplicate must fail, got {other:?}"),
    }
    expect_count(&db, "wr", 1).await;

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// Review F1（AG1/S5×S8）：FLOAT 声明的唯一键列在 DO UPDATE 臂按既有
/// 「FLOAT 列整数值无损升格」规则就地升格——单列唯一：整数写入成功且值
/// 为浮点；改到已占用值点名 `Duplicate key` 且零副作用。
#[tokio::test]
async fn float_unique_column_int_literal_promoted_in_do_update() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    to_response(
        db.execute_sql("CREATE TABLE f (id INTEGER PRIMARY KEY, ratio FLOAT UNIQUE)")
            .await,
    );
    // 占位值：普通 INSERT 通道已有升格（1 → 1.0，既有行为）。
    expect_affected(&db, "INSERT INTO f VALUES (1, 1)", 1).await;
    expect_affected(&db, "INSERT INTO f VALUES (2, NULL)", 1).await;

    // DO UPDATE 以整数字面量写 FLOAT 唯一列：升格后过键位门 → 成功且值为浮点。
    expect_affected(
        &db,
        "INSERT INTO f VALUES (2, 9.9) ON CONFLICT (id) DO UPDATE SET ratio = 2",
        1,
    )
    .await;
    let scalar = query_scalar(&db, "SELECT ratio FROM f WHERE id = 2").await;
    assert_eq!(scalar, serde_json::json!(2.0), "promoted int must store as Float");

    // 改到已占用值（1 → 1.0 与行 1 碰撞）：点名拒绝、零副作用。
    expect_error(
        &db,
        "INSERT INTO f VALUES (2, 9.9) ON CONFLICT (id) DO UPDATE SET ratio = 1",
        "Duplicate key",
    )
    .await;
    expect_count(&db, "f", 2).await;
    let scalar = query_scalar(&db, "SELECT ratio FROM f WHERE id = 2").await;
    assert_eq!(scalar, serde_json::json!(2.0), "rejected DO UPDATE must leave the row intact");

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// Review F1（AG1/S5×S8）：含 FLOAT 分量的组合 UNIQUE 同面——整数写入组合
/// 分量成功且值为浮点；改到已占用组合点名 `Duplicate key` 且零副作用。
#[tokio::test]
async fn composite_float_component_int_literal_promoted_in_do_update() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    to_response(
        db.execute_sql("CREATE TABLE c (rid INTEGER PRIMARY KEY, a INT, b FLOAT, UNIQUE(a, b))")
            .await,
    );
    expect_affected(&db, "INSERT INTO c VALUES (1, 10, 1)", 1).await;
    expect_affected(&db, "INSERT INTO c VALUES (2, 20, NULL)", 1).await;

    // DO UPDATE 以整数字面量写 FLOAT 分量：升格后 (20, 2.0) 不碰撞 → 成功。
    expect_affected(
        &db,
        "INSERT INTO c VALUES (2, 30, 9.9) ON CONFLICT (rid) DO UPDATE SET b = 2",
        1,
    )
    .await;
    let scalar = query_scalar(&db, "SELECT b FROM c WHERE rid = 2").await;
    assert_eq!(scalar, serde_json::json!(2.0), "promoted int component must store as Float");

    // 改到已占用组合 (10, 1.0)：点名拒绝、零副作用。
    expect_error(
        &db,
        "INSERT INTO c VALUES (2, 30, 9.9) ON CONFLICT (rid) DO UPDATE SET a = 10, b = 1",
        "Duplicate key",
    )
    .await;
    expect_count(&db, "c", 2).await;
    let scalar = query_scalar(&db, "SELECT a FROM c WHERE rid = 2").await;
    assert_eq!(
        scalar,
        serde_json::json!(20),
        "rejected DO UPDATE must leave column a intact"
    );
    let scalar = query_scalar(&db, "SELECT b FROM c WHERE rid = 2").await;
    assert_eq!(
        scalar,
        serde_json::json!(2.0),
        "rejected DO UPDATE must leave column b intact"
    );

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// S5（批量中途违反）：批量 INSERT 第二行违反唯一 → 整语句回滚，零副作用。
#[tokio::test]
async fn batch_insert_mid_row_violation_rolls_back_whole_statement() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    to_response(
        db.execute_sql("CREATE TABLE u (id INTEGER PRIMARY KEY, email TEXT UNIQUE)")
            .await,
    );
    expect_affected(&db, "INSERT INTO u VALUES (1, 'a@x')", 1).await;
    expect_error(
        &db,
        "INSERT INTO u VALUES (2, 'b@x'), (3, 'a@x')",
        "Duplicate key",
    )
    .await;
    expect_count(&db, "u", 1).await;

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

// ===========================================================================
// T9：恢复重建与 dump/restore 渲染
// ===========================================================================

/// R7/S10（T9 First test）：TEXT UNIQUE 与 UNIQUE(a,b) 表写入未 close →
/// 崩溃（runbook 配方：shutdown + drop）→ 重开：重复拒绝、NULL 共存、
/// 等值命中、行数与崩溃前一致。
#[tokio::test]
async fn non_int_unique_survives_crash_recovery() {
    let dir = tempdir().unwrap();
    {
        let db = Database::open(&db_path(&dir)).await.unwrap();
        to_response(
            db.execute_sql("CREATE TABLE u (id INTEGER PRIMARY KEY, email TEXT UNIQUE)")
                .await,
        );
        to_response(
            db.execute_sql(
                "CREATE TABLE c (rid INTEGER PRIMARY KEY, a INTEGER, b TEXT, UNIQUE(a, b))",
            )
            .await,
        );
        expect_affected(&db, "INSERT INTO u VALUES (1, 'a@x')", 1).await;
        expect_affected(&db, "INSERT INTO u VALUES (2, NULL)", 1).await;
        expect_affected(&db, "INSERT INTO u VALUES (3, 'b@x')", 1).await;
        expect_affected(&db, "INSERT INTO c VALUES (1, 1, 'x')", 1).await;
        expect_affected(&db, "INSERT INTO c VALUES (2, 1, NULL)", 1).await;
        expect_affected(&db, "INSERT INTO c VALUES (3, 2, 'x')", 1).await;
        // 崩溃：shutdown 后 drop，不 close。
        db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
        drop(db);
    }

    let db = Database::open(&db_path(&dir)).await.unwrap();
    expect_count(&db, "u", 3).await;
    expect_count(&db, "c", 3).await;

    // 重复拒绝。
    expect_error(&db, "INSERT INTO u VALUES (4, 'a@x')", "Duplicate key").await;
    expect_error(&db, "INSERT INTO c VALUES (4, 2, 'x')", "Duplicate key").await;
    expect_count(&db, "u", 3).await;
    expect_count(&db, "c", 3).await;

    // NULL 共存。
    expect_affected(&db, "INSERT INTO u VALUES (4, NULL)", 1).await;
    expect_affected(&db, "INSERT INTO c VALUES (4, 1, NULL)", 1).await;
    expect_count(&db, "u", 4).await;
    expect_count(&db, "c", 4).await;

    // 等值命中。
    let scalar = query_scalar(&db, "SELECT id FROM u WHERE email = 'b@x'").await;
    assert_eq!(scalar, serde_json::json!(3), "equality hit after recovery");

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R7/S11（T9 First test）：真二进制 dump 断言 DDL 含列级与表级 UNIQUE →
/// new → restore → 重复插入退出码非零、NULL 共存、`rtsql check` exit 0。
#[tokio::test]
async fn dump_renders_non_int_unique_and_roundtrips() {
    use std::process::{Command, Stdio};

    let dir = tempdir().unwrap();
    let run_cli = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_rtsql"))
            .args(args)
            .current_dir(dir.path())
            .env("RTSQL_HOME", dir.path())
            .env_remove("RTSQL_KEY")
            .stdin(Stdio::null())
            .output()
            .expect("spawn rtsql");
        (
            out.status.code().expect("rtsql exit code"),
            String::from_utf8_lossy(&out.stdout).to_string(),
            String::from_utf8_lossy(&out.stderr).to_string(),
        )
    };

    let stock = dir.path().join("stock.db");
    {
        let db = Database::open(&stock).await.unwrap();
        to_response(
            db.execute_sql("CREATE TABLE u (id INTEGER PRIMARY KEY, email TEXT UNIQUE)")
                .await,
        );
        to_response(
            db.execute_sql(
                "CREATE TABLE c (rid INTEGER PRIMARY KEY, a INTEGER, b TEXT, UNIQUE(a, b))",
            )
            .await,
        );
        expect_affected(&db, "INSERT INTO u VALUES (1, 'a@x')", 1).await;
        expect_affected(&db, "INSERT INTO u VALUES (2, NULL)", 1).await;
        expect_affected(&db, "INSERT INTO c VALUES (1, 1, 'x')", 1).await;
        expect_affected(&db, "INSERT INTO c VALUES (2, 1, NULL)", 1).await;
        db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
        drop(db);
    }

    let stock_str = stock.to_str().unwrap();
    let dump = run_cli(&["dump", stock_str]);
    assert_eq!(dump.0, 0, "dump failed: {}", dump.2);
    assert!(
        dump.1.contains("\"email\" TEXT UNIQUE"),
        "dump must render the non-INT column-level UNIQUE: {:?}",
        dump.1
    );
    assert!(
        dump.1.contains("UNIQUE (\"a\", \"b\")"),
        "dump must render the composite UNIQUE: {:?}",
        dump.1
    );

    let restored = dir.path().join("restored.db");
    let dump_file = dir.path().join("dump.sql");
    std::fs::write(&dump_file, &dump.1).unwrap();
    let (code, _, stderr) = run_cli(&["new", restored.to_str().unwrap()]);
    assert_eq!(code, 0, "new failed: {stderr}");
    let (code, stdout, stderr) = run_cli(&[
        "restore",
        restored.to_str().unwrap(),
        dump_file.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "restore failed: {stdout} {stderr}");

    let restored_str = restored.to_str().unwrap();
    // 重复插入退出码非零。
    let (code, _, stderr) = run_cli(&[
        restored_str,
        "INSERT INTO \"u\" VALUES (3, 'a@x')",
    ]);
    assert_ne!(code, 0, "duplicate email must be rejected: {stderr}");
    let (code, _, stderr) = run_cli(&[
        restored_str,
        "INSERT INTO \"c\" VALUES (3, 1, 'x')",
    ]);
    assert_ne!(code, 0, "duplicate composite key must be rejected: {stderr}");

    // NULL 共存。
    let (code, _, stderr) = run_cli(&[restored_str, "INSERT INTO \"u\" VALUES (3, NULL)"]);
    assert_eq!(code, 0, "NULL email must be accepted: {stderr}");
    let (code, _, stderr) = run_cli(&[restored_str, "INSERT INTO \"c\" VALUES (3, 1, NULL)"]);
    assert_eq!(code, 0, "NULL composite component must be accepted: {stderr}");

    // check 无新 finding。
    let (code, stdout, stderr) = run_cli(&["check", restored_str]);
    assert_eq!(code, 0, "check failed: {stdout} {stderr}");

    // 行数与崩溃（close）前一致。
    let (code, stdout, _) = run_cli(&[
        restored_str,
        "SELECT COUNT(*) FROM \"u\"",
        "--format",
        "json",
    ]);
    assert_eq!(code, 0);
    let parsed: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(parsed["rows"], serde_json::json!([[3]]), "u row count after restore");
}

// ===========================================================================
// MS65 Iteration 003 / T16（R17/S29/D17）：无显式主键表首列 UNIQUE 全链强制
// ===========================================================================

/// R17/S29（T16 First test）：无显式主键表非 INT 首列声明的单列 UNIQUE
///（列级与表级折叠同面）全链强制——重复 INSERT/UPDATE 拒绝零副作用、NULL
/// 豁免、UPSERT 冲突目标 DO NOTHING affected 0、close 重开保持、
/// dump→restore 保持。控制面：显式主键首列 UNIQUE 仍免冗余树（双段皆空、
/// PK 通道强制）、INT 首列隐式主键走 PK 通道不变（positional 段不动）。
#[tokio::test]
async fn first_column_unique_without_explicit_pk_enforced() {
    use std::process::{Command, Stdio};

    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    // ---- 主面：列级首列 UNIQUE（无显式主键，keyless 行） ----
    to_response(
        db.execute_sql("CREATE TABLE tu (name TEXT UNIQUE, v INT)")
            .await,
    );
    expect_affected(&db, "INSERT INTO tu VALUES ('a', 1)", 1).await;
    // 重复值第二次：点名拒绝、零副作用（RED 缺陷态：插入成功）。
    expect_error(&db, "INSERT INTO tu VALUES ('a', 2)", "Duplicate key").await;
    expect_count(&db, "tu", 1).await;

    // NULL 豁免：多个 NULL 共存；另一可定位行（keyless 行 UPDATE 要求
    // WHERE 主键等值，name 即隐式首列 PK）。
    expect_affected(&db, "INSERT INTO tu VALUES (NULL, 3)", 1).await;
    expect_affected(&db, "INSERT INTO tu VALUES (NULL, 4)", 1).await;
    expect_affected(&db, "INSERT INTO tu VALUES ('b', 5)", 1).await;
    expect_count(&db, "tu", 4).await;

    // UPSERT 无目标形态（All 臂）：唯一条目仲裁命中 → DO NOTHING affected 0。
    expect_affected(
        &db,
        "INSERT INTO tu VALUES ('a', 9) ON CONFLICT DO NOTHING",
        0,
    )
    .await;
    expect_count(&db, "tu", 4).await;
    // UPSERT 冲突目标：命中首列唯一键 → DO NOTHING affected 0。
    expect_affected(
        &db,
        "INSERT INTO tu VALUES ('a', 9) ON CONFLICT (name) DO NOTHING",
        0,
    )
    .await;
    expect_count(&db, "tu", 4).await;
    // DO UPDATE：经唯一目标定位行 → affected 1 且命中 name='a' 行。
    expect_affected(
        &db,
        "INSERT INTO tu VALUES ('a', 9) ON CONFLICT (name) DO UPDATE SET v = 30",
        1,
    )
    .await;
    let scalar = query_scalar(&db, "SELECT v FROM tu WHERE name = 'a'").await;
    assert_eq!(scalar, serde_json::json!(30), "DO UPDATE must hit the row via the unique target");
    // REPLACE：经唯一目标定位冲突行 → 删旧插新，行数不变。
    expect_affected(&db, "REPLACE INTO tu VALUES ('a', 7)", 1).await;
    expect_count(&db, "tu", 4).await;
    let scalar = query_scalar(&db, "SELECT v FROM tu WHERE name = 'a'").await;
    assert_eq!(scalar, serde_json::json!(7), "REPLACE must replace the conflicting row");

    // ---- 同面：表级具名单列 UNIQUE 折叠为列标志后同通路 ----
    to_response(
        db.execute_sql("CREATE TABLE tf (a TEXT, v INT, CONSTRAINT k UNIQUE (a))")
            .await,
    );
    expect_affected(&db, "INSERT INTO tf VALUES ('x', 1)", 1).await;
    expect_error(&db, "INSERT INTO tf VALUES ('x', 2)", "Duplicate key").await;
    expect_count(&db, "tf", 1).await;

    // ---- 登记面：tu/tf 各一条扩展登记 [0]，无 positional 根 ----
    let rows = db
        .table_manager
        .catalog()
        .scan_tables()
        .await
        .unwrap();
    let tu = rows.iter().find(|r| r.table_name == "tu").unwrap();
    assert_eq!(tu.unique_constraints.len(), 1, "tu: one extended entry");
    assert_eq!(tu.unique_constraints[0].columns, vec![0], "tu: first column ordinal");
    assert_ne!(tu.unique_constraints[0].root, 0, "tu: tree allocated");
    assert!(tu.unique_roots.is_empty(), "tu: no positional roots");
    let tf = rows.iter().find(|r| r.table_name == "tf").unwrap();
    assert_eq!(tf.unique_constraints.len(), 1, "tf: folded named UNIQUE registers extended");
    assert_eq!(tf.unique_constraints[0].columns, vec![0], "tf: first column ordinal");

    // ---- 控制面 1：显式主键首列 UNIQUE 仍免冗余树（PK 通道强制） ----
    to_response(
        db.execute_sql("CREATE TABLE tx (id INT PRIMARY KEY UNIQUE, v INT)")
            .await,
    );
    expect_affected(&db, "INSERT INTO tx VALUES (1, 10)", 1).await;
    expect_error(&db, "INSERT INTO tx VALUES (1, 20)", "Duplicate key").await;
    expect_count(&db, "tx", 1).await;
    let rows = db
        .table_manager
        .catalog()
        .scan_tables()
        .await
        .unwrap();
    let tx = rows.iter().find(|r| r.table_name == "tx").unwrap();
    assert!(
        tx.unique_constraints.is_empty() && tx.unique_roots.is_empty(),
        "tx: PK-declared first-column UNIQUE consumes the PK index (no second tree)"
    );

    // ---- 控制面 2：INT 首列隐式主键 UNIQUE 走 PK 通道不变 ----
    to_response(
        db.execute_sql("CREATE TABLE ti (id INT UNIQUE, v INT)").await,
    );
    expect_affected(&db, "INSERT INTO ti VALUES (1, 10)", 1).await;
    expect_error(&db, "INSERT INTO ti VALUES (1, 20)", "Duplicate key").await;
    expect_count(&db, "ti", 1).await;
    let rows = db.table_manager.catalog().scan_tables().await.unwrap();
    let ti = rows.iter().find(|r| r.table_name == "ti").unwrap();
    assert!(
        ti.unique_constraints.is_empty() && ti.unique_roots.is_empty(),
        "ti: implicit INT first column keeps the legacy PK channel (positional guard untouched)"
    );

    // ---- close 重开：首列 UNIQUE 强制保持 ----
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
    drop(db);
    let db2 = Database::open(&db_path(&dir)).await.unwrap();
    expect_error(&db2, "INSERT INTO tu VALUES ('a', 5)", "Duplicate key").await;
    expect_error(&db2, "INSERT INTO tf VALUES ('x', 3)", "Duplicate key").await;
    expect_count(&db2, "tu", 4).await;
    expect_count(&db2, "tf", 1).await;

    // ---- dump → restore：真二进制往返保持强制 ----
    let stock = dir.path().join("stock");
    {
        let db3 = Database::open(&stock).await.unwrap();
        to_response(
            db3.execute_sql("CREATE TABLE fs (name TEXT UNIQUE, v INT)")
                .await,
        );
        expect_affected(&db3, "INSERT INTO fs VALUES ('a', 1)", 1).await;
        db3.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
        drop(db3);
    }
    let run_cli = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_rtsql"))
            .args(args)
            .current_dir(dir.path())
            .env("RTSQL_HOME", dir.path())
            .env_remove("RTSQL_KEY")
            .stdin(Stdio::null())
            .output()
            .expect("spawn rtsql");
        (
            out.status.code().expect("rtsql exit code"),
            String::from_utf8_lossy(&out.stdout).to_string(),
            String::from_utf8_lossy(&out.stderr).to_string(),
        )
    };
    let stock_str = stock.to_str().unwrap();
    let dump = run_cli(&["dump", stock_str]);
    assert_eq!(dump.0, 0, "dump failed: {}", dump.2);
    assert!(
        dump.1.contains("\"name\" TEXT UNIQUE"),
        "dump must render the first-column UNIQUE flag: {:?}",
        dump.1
    );
    let restored = dir.path().join("restored");
    let dump_file = dir.path().join("dump.sql");
    std::fs::write(&dump_file, &dump.1).unwrap();
    let (code, _, stderr) = run_cli(&["new", restored.to_str().unwrap()]);
    assert_eq!(code, 0, "new failed: {stderr}");
    let (code, stdout, stderr) = run_cli(&[
        "restore",
        restored.to_str().unwrap(),
        dump_file.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "restore failed: {stdout} {stderr}");
    let restored_str = restored.to_str().unwrap();
    let (code, _, stderr) = run_cli(&[
        restored_str,
        "INSERT INTO \"fs\" VALUES ('a', 2)",
    ]);
    assert_ne!(code, 0, "duplicate first-column UNIQUE must be rejected after restore: {stderr}");
    let (code, _, stderr) = run_cli(&[
        restored_str,
        "INSERT INTO \"fs\" VALUES (NULL, 2)",
    ]);
    assert_eq!(code, 0, "NULL must stay exempt after restore: {stderr}");
    let (code, stdout, stderr) = run_cli(&["check", restored_str]);
    assert_eq!(code, 0, "check failed: {stdout} {stderr}");

    db2.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}
