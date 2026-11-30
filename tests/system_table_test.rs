//! MS61 Iteration 002 — 系统表 `__tables` / `__columns` 可查询
//!
//! change: ms61-sql-declarations-and-system-tables（Iteration 002 T6）
//!
//! Scenario mapping (requirement → scenario → test):
//!   R10-S18/S20  select_from_system_tables_lists_catalog_rows / read_combinations_and_freshness
//!   R11-S19      select_from_columns_lists_declared_columns
//!   R12-S21/S22  system_names_resolve_to_system_tables_and_stay_read_only
//!   R12-S21 写路径计划期拒绝面  write_targets_keep_plan_time_rejection

use rtsql::database::Database;
use rtsql::executor::PhysicalPlan;
use rtsql::parse_sql;
use rtsql::pipeline::plan_stage;
use rtsql::{SqlOutcome, Value};
use tempfile::{tempdir, TempDir};

async fn open_db() -> (Database, TempDir) {
    let dir = tempdir().unwrap();
    let db = Database::open(&dir.path().join("test.db")).await.unwrap();
    (db, dir)
}

async fn query_rows(db: &Database, sql: &str) -> Vec<Vec<Value>> {
    match db.execute_sql(sql).await {
        Ok(SqlOutcome::Rows { rows, .. }) => rows,
        Ok(other) => panic!("{sql}: expected Rows, got {other:?}"),
        Err(e) => panic!("{sql}: unexpected error {}", e.message),
    }
}

async fn expect_affected(db: &Database, sql: &str, count: u64) {
    match db.execute_sql(sql).await {
        Ok(SqlOutcome::AffectedRows(n)) => assert_eq!(n, count, "{sql}"),
        Ok(other) => panic!("{sql}: expected AffectedRows({count}), got {other:?}"),
        Err(e) => panic!("{sql}: unexpected error {}", e.message),
    }
}

/// 断言计划树中不存在 DataScan / IndexScan 族节点（D8 修正注：系统名不换
/// DataScan 臂；IndexScan 需注册 pk，系统表恒不注册）。
fn assert_no_data_or_index_scan(plan: &PhysicalPlan, what: &str) {
    let debug = format!("{:?}", plan);
    assert!(
        !debug.contains("DataScan"),
        "{what}: arm guard must keep Scan base, got {}",
        debug
    );
    assert!(
        !debug.contains("IndexScan"),
        "{what}: system table has no pk/secondary registration, got {}",
        debug
    );
}

/// T6-b（R10/R11/R12 计划面）：`SELECT * FROM __tables` 经虚拟注册计划成功，
/// 基座为 `Scan("__tables")`；`SELECT * FROM __columns WHERE …` 计划为
/// `Filter(Scan)`（谓词留在 FilterExecutor）。两形态计划树中扫描族节点只有
/// `PhysicalPlan::Scan`。
#[tokio::test]
async fn system_tables_plan_as_virtual_scan() {
    let (db, _dir) = open_db().await;

    let sql = "SELECT * FROM __tables";
    let stmts = parse_sql(sql).unwrap();
    let plan = plan_stage(&db, sql, &stmts[0])
        .await
        .expect("system name read source must plan via virtual registration");
    match &plan {
        PhysicalPlan::Scan(scan) => assert_eq!(scan.table_name, "__tables"),
        other => panic!("expected Scan base plan for __tables, got {:?}", other),
    }
    assert_no_data_or_index_scan(&plan, "__tables no-WHERE");

    let sql = "SELECT * FROM __columns WHERE table_name = 't'";
    let stmts = parse_sql(sql).unwrap();
    let plan = plan_stage(&db, sql, &stmts[0])
        .await
        .expect("__columns read source must plan via virtual registration");
    match &plan {
        PhysicalPlan::Filter(node) => match node.input.as_ref() {
            PhysicalPlan::Scan(scan) => assert_eq!(scan.table_name, "__columns"),
            other => panic!("expected Filter(Scan) for __columns, got {:?}", other),
        },
        other => panic!("expected Filter(Scan) for __columns, got {:?}", other),
    }
    assert_no_data_or_index_scan(&plan, "__columns WHERE");
}

/// T6-b（R12/S21 写路径面锁定）：对系统名的写目标维持计划期 TableNotFound
/// （42P01，文案逐字节同现状）；CREATE TABLE 保留名拒绝保持。写目标豁免
/// （T6-b 拦截只对读源 ref 生效）不得改变该可观察面。F1 修复（Review
/// Follow-up Decision）：`extract_all_table_names` 的 CreateIndex/AlterTable/
/// Truncate 三臂产物是写目标 ref，同样豁免拦截——三形态的计划期拒绝面
/// 一并锁定。
#[tokio::test]
async fn write_targets_keep_plan_time_rejection() {
    let (db, _dir) = open_db().await;

    for (sql, what) in [
        (
            "INSERT INTO __tables VALUES ('x', 'table', NULL, 1, FALSE, FALSE, NULL)",
            "INSERT",
        ),
        ("UPDATE __tables SET kind = 'view'", "UPDATE"),
        ("DELETE FROM __tables", "DELETE"),
        ("ALTER TABLE __tables ADD COLUMN x INT", "ALTER TABLE"),
        ("TRUNCATE __tables", "TRUNCATE"),
        ("CREATE INDEX idx1 ON __tables(name)", "CREATE INDEX"),
    ] {
        let stmts = parse_sql(sql).unwrap();
        let err = match plan_stage(&db, sql, &stmts[0]).await {
            Err(e) => e,
            Ok(_) => panic!("{what} on __tables must stay plan-time TableNotFound"),
        };
        assert_eq!(err.sqlstate, "42P01", "{what}: {}", err.message);
        assert!(
            err.message.starts_with("Table '__tables' not found"),
            "{what}: {}",
            err.message
        );
    }

    match db.execute_sql("CREATE TABLE __tables (x INT)").await {
        Err(e) => assert!(
            e.message.contains("reserved table name"),
            "CREATE TABLE __tables must hit the reserved-name guard, got: {}",
            e.message
        ),
        Ok(_) => panic!("CREATE TABLE __tables must be rejected"),
    }
}

/// MS62 Iteration 003 (T11, R12/S23, A18)：`EXPLAIN` 包裹的写语句在计划期
/// 对系统名写目标与未包裹逐字节同面——`write_target_refs` 透过顶层
/// `Explain` 改判内层写语句（F10 同面对齐，design D9）后，六族系统名写
/// 目标 ref 跳过虚拟注册，直落 `get_table` 42P01。包裹形态不得经 planner
/// 0A000 守卫改写错误面。`EXPLAIN CREATE TABLE __tables` 两层文案差异按
/// D9 记录维持不改，不在断言内。
#[tokio::test]
async fn explain_wrapped_write_targets_match_unwrapped_surface() {
    let (db, _dir) = open_db().await;

    for sql in [
        "INSERT INTO __tables VALUES ('x', 'table', NULL, 1, FALSE, FALSE, NULL)",
        "UPDATE __tables SET kind = 'view'",
        "DELETE FROM __tables",
        "ALTER TABLE __tables ADD COLUMN x INT",
        "TRUNCATE __tables",
        "CREATE INDEX idx1 ON __tables(name)",
    ] {
        // 对照基准：未包裹同语句（计划期失败零副作用，对照安全）
        let unwrapped = parse_sql(sql).unwrap();
        let unwrapped_err = match plan_stage(&db, sql, &unwrapped[0]).await {
            Err(e) => e,
            Ok(_) => panic!("{sql}: unwrapped write target must stay plan-time TableNotFound"),
        };

        let wrapped_sql = format!("EXPLAIN {sql}");
        let wrapped = parse_sql(&wrapped_sql).unwrap();
        let wrapped_err = match plan_stage(&db, &wrapped_sql, &wrapped[0]).await {
            Err(e) => e,
            Ok(_) => panic!("{wrapped_sql}: wrapped write target must be rejected at plan time"),
        };

        assert_eq!(
            wrapped_err.sqlstate, unwrapped_err.sqlstate,
            "{sql}: wrapped/unwrapped sqlstate must match byte-for-byte"
        );
        assert_eq!(
            wrapped_err.message, unwrapped_err.message,
            "{sql}: wrapped/unwrapped message must match byte-for-byte"
        );
    }
}

/// T6-c（R10/S18，A1）：`__tables` 每目录表/视图行返回一行——kind=`table`/
/// `view`；空库 COUNT=0；自增表 `auto_increment`=true。
#[tokio::test]
async fn select_from_system_tables_lists_catalog_rows() {
    // 空库：COUNT(*) = 0
    {
        let (db, _dir) = open_db().await;
        let rows = query_rows(&db, "SELECT COUNT(*) FROM __tables").await;
        assert_eq!(rows, vec![vec![Value::Int(0)]], "empty catalog scans zero rows");
    }

    let (db, _dir) = open_db().await;
    expect_affected(&db, "CREATE TABLE t (id INTEGER PRIMARY KEY, b TEXT)", 0).await;
    expect_affected(&db, "CREATE VIEW v AS SELECT id FROM t", 0).await;

    // 1 基表 + 1 视图 → 两行，kind 区分（视图并集、同名去重沿用 scan_tables）
    let rows = query_rows(&db, "SELECT name, kind FROM __tables ORDER BY name").await;
    assert_eq!(
        rows,
        vec![
            vec![Value::String("t".into()), Value::String("table".into())],
            vec![Value::String("v".into()), Value::String("view".into())],
        ],
        "each catalog table/view row returns one system row"
    );

    // 视图行的 NULL 语义：pk_column/column_count 为 NULL（视图无列行）
    let rows =
        query_rows(&db, "SELECT pk_column, column_count FROM __tables WHERE name = 'v'").await;
    assert_eq!(
        rows,
        vec![vec![Value::Null, Value::Null]],
        "view rows carry NULL pk_column/column_count"
    );

    // 自增表 → auto_increment=true 行（Iteration 001 落地的持久声明）
    expect_affected(&db, "CREATE TABLE ai (id INTEGER PRIMARY KEY AUTOINCREMENT)", 0).await;
    let rows = query_rows(&db, "SELECT auto_increment FROM __tables WHERE name = 'ai'").await;
    assert_eq!(rows, vec![vec![Value::Bool(true)]], "AUTOINCREMENT table row");
}

/// T6-c（R11/S19，A2）：`__columns` 每基表列行按声明序返回；类型名与
/// `rtsql schema` 渲染一致（T6-a 单源）；DEFAULT 字面量文本 / 无 DEFAULT
/// 为 NULL。
#[tokio::test]
async fn select_from_columns_lists_declared_columns() {
    let (db, _dir) = open_db().await;
    expect_affected(&db, "CREATE TABLE t (a INT, b TEXT)", 0).await;
    expect_affected(&db, "CREATE TABLE d (k INTEGER PRIMARY KEY, s TEXT DEFAULT 'x')", 0).await;

    // 声明序 + 类型名（INTEGER/TEXT——column_type_sql 单源词表）
    let rows = query_rows(
        &db,
        "SELECT table_name, column_index, column_name, column_type FROM __columns \
         WHERE table_name = 't' ORDER BY column_index",
    )
    .await;
    assert_eq!(
        rows,
        vec![
            vec![
                Value::String("t".into()),
                Value::Int(0),
                Value::String("a".into()),
                Value::String("INTEGER".into()),
            ],
            vec![
                Value::String("t".into()),
                Value::Int(1),
                Value::String("b".into()),
                Value::String("TEXT".into()),
            ],
        ],
        "declared-order column rows with single-source type names"
    );

    // DEFAULT 字面量文本 / 无 DEFAULT NULL
    let rows = query_rows(
        &db,
        "SELECT column_name, default_value FROM __columns \
         WHERE table_name = 'd' ORDER BY column_index",
    )
    .await;
    assert_eq!(
        rows,
        vec![
            vec![Value::String("k".into()), Value::Null],
            vec![Value::String("s".into()), Value::String("'x'".into())],
        ],
        "DEFAULT literal renders as SQL literal text; absent DEFAULT is NULL"
    );
}

/// T6-c（R12/S21/S22，A3/A5）：SELECT 恒走系统表；INSERT 目标计划期
/// TableNotFound 保持；`att.__tables` 维持 42P01 点名；CREATE VIEW 保留名
/// 拒绝保持。
#[tokio::test]
async fn system_names_resolve_to_system_tables_and_stay_read_only() {
    let (db, _dir) = open_db().await;
    expect_affected(&db, "CREATE TABLE t (a INT)", 0).await;

    // SELECT 恒走系统表：返回目录行而非 TableNotFound（同名用户对象被
    // 保留名守卫阻断，不存在遮蔽）
    let rows = query_rows(&db, "SELECT name, kind FROM __tables").await;
    assert_eq!(
        rows,
        vec![vec![Value::String("t".into()), Value::String("table".into())]]
    );

    // INSERT 目标 → 计划期 TableNotFound（42P01，文案不变）
    match db
        .execute_sql("INSERT INTO __tables VALUES ('x', 'table', NULL, 1, FALSE, FALSE, NULL)")
        .await
    {
        Err(e) => {
            assert_eq!(e.sqlstate.as_deref(), Some("42P01"), "INSERT: {}", e.message);
            assert!(
                e.message.starts_with("Table '__tables' not found"),
                "INSERT: {}",
                e.message
            );
        }
        Ok(_) => panic!("INSERT INTO __tables must be rejected"),
    }

    // att.__tables（无别名注册的附加限定名）→ 42P01 点名保持
    match db.execute_sql("SELECT * FROM att.__tables").await {
        Err(e) => assert_eq!(
            e.sqlstate.as_deref(),
            Some("42P01"),
            "att.__tables: {}",
            e.message
        ),
        Ok(_) => panic!("att.__tables must stay 42P01"),
    }

    // CREATE VIEW 保留名拒绝保持
    match db.execute_sql("CREATE VIEW __tables AS SELECT 1").await {
        Err(e) => assert!(
            e.message.contains("reserved system table name"),
            "CREATE VIEW __tables: {}",
            e.message
        ),
        Ok(_) => panic!("CREATE VIEW __tables must be rejected"),
    }
}

/// T6-c（R10/S20，A4）：WHERE/ORDER BY/LIMIT/JOIN 用户表/派生表/CTAS/
/// INSERT SELECT 七形态组合可用；两次相同查询之间建表 → 第二次看到新表行
/// （计划缓存命中或失效两路径都不冻结行集）。
#[tokio::test]
async fn read_combinations_and_freshness() {
    let (db, _dir) = open_db().await;
    expect_affected(&db, "CREATE TABLE t (a INT, b TEXT)", 0).await;
    expect_affected(&db, "INSERT INTO t VALUES (1, 'x')", 1).await;
    expect_affected(&db, "INSERT INTO t VALUES (2, 'y')", 1).await;

    // WHERE
    let rows = query_rows(&db, "SELECT name FROM __tables WHERE name = 't'").await;
    assert_eq!(rows, vec![vec![Value::String("t".into())]], "WHERE");

    // ORDER BY
    let rows = query_rows(&db, "SELECT name FROM __tables ORDER BY name DESC").await;
    assert_eq!(rows.len(), 1, "ORDER BY");

    // LIMIT
    let rows = query_rows(
        &db,
        "SELECT column_name FROM __columns ORDER BY column_index LIMIT 1",
    )
    .await;
    assert_eq!(rows, vec![vec![Value::String("a".into())]], "LIMIT");

    // JOIN 用户表
    let rows = query_rows(
        &db,
        "SELECT t.a FROM t JOIN __tables ON __tables.name = 't' WHERE t.a = 1",
    )
    .await;
    assert_eq!(rows, vec![vec![Value::Int(1)]], "JOIN user table");

    // 派生表
    let rows = query_rows(
        &db,
        "SELECT kind FROM (SELECT name, kind FROM __tables) s WHERE name = 't'",
    )
    .await;
    assert_eq!(rows, vec![vec![Value::String("table".into())]], "derived table");

    // CTAS（物化 1 行 → 受影响计数 1）
    expect_affected(&db, "CREATE TABLE cp AS SELECT name, kind FROM __tables", 1).await;
    let rows = query_rows(&db, "SELECT COUNT(*) FROM cp").await;
    assert_eq!(rows, vec![vec![Value::Int(1)]], "CTAS materialized system rows");

    // INSERT SELECT（此时目录含 t/cp/i2 三表 → 物化 3 行）
    expect_affected(&db, "CREATE TABLE i2 (n TEXT)", 0).await;
    expect_affected(&db, "INSERT INTO i2 SELECT name FROM __tables", 3).await;
    let rows = query_rows(&db, "SELECT COUNT(*) FROM i2").await;
    assert_eq!(rows, vec![vec![Value::Int(3)]], "INSERT SELECT consumed system rows");

    // 新鲜度：同一文本查询两次（第二次命中计划缓存）——缓存命中路径行集
    // 仍取执行期 catalog（本路径行集无变化源，一致即新鲜）；建表后缓存已清
    // （bump_schema_version → plan_cache.clear()）→ 重建计划看到新表行。
    let q = "SELECT name FROM __tables ORDER BY name";
    let rows = query_rows(&db, q).await;
    assert_eq!(
        rows,
        vec![
            vec![Value::String("cp".into())],
            vec![Value::String("i2".into())],
            vec![Value::String("t".into())],
        ],
        "freshness baseline: three catalog tables"
    );
    let rows = query_rows(&db, q).await;
    assert_eq!(rows.len(), 3, "cache-hit path keeps the live row set");

    expect_affected(&db, "CREATE TABLE fresh (x INT)", 0).await;
    let rows = query_rows(&db, q).await;
    assert_eq!(
        rows,
        vec![
            vec![Value::String("cp".into())],
            vec![Value::String("fresh".into())],
            vec![Value::String("i2".into())],
            vec![Value::String("t".into())],
        ],
        "post-DDL rebuild sees the new table row"
    );
}
