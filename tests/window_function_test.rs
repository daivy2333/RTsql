//! MS64 Iteration 000：窗口基座与排名函数（ROW_NUMBER / RANK / DENSE_RANK）。
//!
//! change: 2026-12-04-ms64-window-functions
//!
//! 目标语义（change proposal R1–R8 的 000 落地面）：
//! - R1 排名函数带 `OVER ([PARTITION BY …] [ORDER BY …])` 经
//!   `Database::execute_sql` 端到端生效：每输入行恰一行输出，分区序列、
//!   RANK 跳跃、DENSE_RANK 无跳跃、空表 0 行。
//! - R5 Window 算子进入 EXPLAIN 输出（确定性渲染）。
//! - R6 Window 算子进入查询内存预算（超限 53200，用例在 query_memory_test）。
//! - R7 范围外形态计划期点名拒绝：QUALIFY、WINDOW 子句、显式帧、窗口
//!   ORDER BY NULLS、嵌套窗口调用、清单外窗口名、真子查询与 no-FROM 上下文、
//!   与聚合混排。
//! - R8 派生表/CTE/CTAS/INSERT SELECT/JOIN 基座通道全量可用。
//!
//! 全部用例独立现场（TempDir），串行运行（`--test-threads=1`）。

#![cfg(all(feature = "network", feature = "cli"))]
use rtsql::database::Database;
use rtsql::network::protocol::{to_response, Response};
use serde_json::json;
use tempfile::{tempdir, TempDir};

fn db_path(dir: &TempDir) -> std::path::PathBuf {
    dir.path().join("test")
}

async fn exec_ok(db: &Database, sql: &str) {
    let resp = to_response(db.execute_sql(sql).await);
    assert!(
        !matches!(resp, Response::Error { .. }),
        "setup statement failed: {sql:?} -> {resp:?}"
    );
}

fn query_rows(resp: Response) -> Vec<Vec<serde_json::Value>> {
    match resp {
        Response::QueryResult { rows } => rows,
        other => panic!("Expected QueryResult, got {other:?}"),
    }
}

fn error_resp(resp: Response) -> (String, Option<String>) {
    match resp {
        Response::Error { message, sqlstate } => (message, sqlstate),
        other => panic!("Expected Error, got {other:?}"),
    }
}

/// 标准夹具：t(id, g, v)——v 含并列（两个 20），g 两分区各含乱序值。
/// 插入序刻意打乱，锁定「输出行序 = 输入行序」与分区内排序语义。
async fn seed_t(db: &Database) {
    exec_ok(db, "CREATE TABLE t (id INT PRIMARY KEY, g INT, v INT)").await;
    exec_ok(db, "INSERT INTO t VALUES (1, 1, 30)").await;
    exec_ok(db, "INSERT INTO t VALUES (2, 2, 20)").await;
    exec_ok(db, "INSERT INTO t VALUES (3, 1, 10)").await;
    exec_ok(db, "INSERT INTO t VALUES (4, 2, 20)").await;
    exec_ok(db, "INSERT INTO t VALUES (5, 2, 40)").await;
}

// ===========================================================================
// R1：排名函数生效面（S1/S2/S13）
// ===========================================================================

/// S1/S2 先行测试（T1/T2/T3 共享）：排名函数带 OVER 端到端生效——
/// 改前 RED（0A000 UnsupportedExpression）；每输入行恰一行输出。
#[tokio::test]
async fn window_ranking_returns_one_row_per_input_row() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_t(&db).await;

    // ROW_NUMBER 全局序：4+1=5 输入行 → 5 输出行，名次恰为 1..=5 各一次。
    let rows = query_rows(to_response(
        db.execute_sql("SELECT ROW_NUMBER() OVER (ORDER BY v) FROM t").await,
    ));
    assert_eq!(rows.len(), 5, "每输入行恰一行输出: {rows:?}");
    let mut nums: Vec<i64> = rows.iter().map(|r| r[0].as_i64().unwrap()).collect();
    nums.sort();
    assert_eq!(nums, vec![1, 2, 3, 4, 5], "ROW_NUMBER 名次恰为 1..=5: {rows:?}");

    db.wal_buffer.as_ref().unwrap().shutdown().await;
}

/// S1 分区内序列：PARTITION BY g ORDER BY v——g=1 分区 v 序 10<30、
/// g=2 分区 v 序 20=20<40（并列由 ROW_NUMBER 仍给连续名次，次序随输入
/// 稳定序）。逐行断言 (id, rn)。
#[tokio::test]
async fn row_number_orders_within_partition() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_t(&db).await;

    let rows = query_rows(to_response(
        db.execute_sql("SELECT id, ROW_NUMBER() OVER (PARTITION BY g ORDER BY v, id) FROM t ORDER BY id")
            .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!(2)], // g=1: v=10 (id=3) 第 1，v=30 (id=1) 第 2
            vec![json!(2), json!(1)], // g=2: v=20 (id=2) 第 1（并列按 id 升序）
            vec![json!(3), json!(1)],
            vec![json!(4), json!(2)], // v=20 (id=4) 第 2
            vec![json!(5), json!(3)], // v=40 第 3
        ],
        "分区内 ROW_NUMBER 序列: {rows:?}"
    );

    db.wal_buffer.as_ref().unwrap().shutdown().await;
}

/// S2 并列名次：RANK 跳跃（1,2,2,4,5）、DENSE_RANK 无跳跃（1,2,2,3,4）、
/// 无 ORDER BY 整分区 peer（RANK 全 1）。两函数共用同一窗口规格
///（000 的窗口节点为单规格——混合规格形态计划期点名拒绝）。
#[tokio::test]
async fn rank_and_dense_rank_with_ties() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_t(&db).await;

    // v 并列（两个 20）：RANK 1,2,2,4,5（跳跃）；DENSE_RANK 1,2,2,3,4（无跳跃）。
    let rows = query_rows(to_response(
        db.execute_sql("SELECT id, RANK() OVER (ORDER BY v) AS rk, DENSE_RANK() OVER (ORDER BY v) AS drk FROM t ORDER BY id")
            .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!(4), json!(3)], // v=30
            vec![json!(2), json!(2), json!(2)], // v=20（并列）
            vec![json!(3), json!(1), json!(1)], // v=10
            vec![json!(4), json!(2), json!(2)], // v=20（并列）
            vec![json!(5), json!(5), json!(4)], // v=40
        ],
        "RANK 跳跃 / DENSE_RANK 无跳跃: {rows:?}"
    );

    // 无 ORDER BY：整分区一个 peer 组——RANK 全 1、ROW_NUMBER 仍 1..=5。
    let rows = query_rows(to_response(
        db.execute_sql("SELECT id, RANK() OVER () AS rk, ROW_NUMBER() OVER () AS rn FROM t ORDER BY id")
            .await,
    ));
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row[1], json!(1), "RANK() OVER () 整分区 peer 全 1: {rows:?}");
        assert_eq!(row[2], json!((i + 1) as i64), "ROW_NUMBER() OVER () 按输入序编号: {rows:?}");
    }

    db.wal_buffer.as_ref().unwrap().shutdown().await;
}

/// S13 空表：窗口查询返回 0 行（不产生幽灵行）。
#[tokio::test]
async fn window_over_empty_table_returns_zero_rows() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)").await;

    let rows = query_rows(to_response(
        db.execute_sql("SELECT ROW_NUMBER() OVER (ORDER BY id) FROM t").await,
    ));
    assert!(rows.is_empty(), "空表窗口查询必须 0 行: {rows:?}");

    db.wal_buffer.as_ref().unwrap().shutdown().await;
}

// ===========================================================================
// R8：组合通道（S8–S11）
// ===========================================================================

/// T3 先行测试（S8）：裸列与别名窗口项混排 + 窗口别名 ORDER BY + LIMIT。
/// 改前 RED（0A000）。
#[tokio::test]
async fn mixed_projection_plain_column_and_aliased_window_item() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_t(&db).await;

    // 窗口别名 rn 作排序键（列名键在窗口 Projection 输出行上解析）+ LIMIT。
    let rows = query_rows(to_response(
        db.execute_sql("SELECT id, ROW_NUMBER() OVER (ORDER BY v, id) AS rn FROM t ORDER BY rn LIMIT 2")
            .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(3), json!(1)],
            vec![json!(2), json!(2)], // v=20 并列按 id 升序
        ],
        "混排投影 + 窗口别名排序 + LIMIT: {rows:?}"
    );

    db.wal_buffer.as_ref().unwrap().shutdown().await;
}

/// T3 先行测试（S9）：派生表包裹的 top-N-per-group。
/// 改前 RED（0A000）。
#[tokio::test]
async fn derived_table_top_n_per_group() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_t(&db).await;

    let rows = query_rows(to_response(
        db.execute_sql(
            "SELECT id, rn FROM (SELECT id, ROW_NUMBER() OVER (PARTITION BY g ORDER BY v, id) AS rn FROM t) d WHERE rn <= 2 ORDER BY id",
        )
        .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!(2)],
            vec![json!(2), json!(1)],
            vec![json!(3), json!(1)],
            vec![json!(4), json!(2)],
        ],
        "派生表 top-N-per-group: {rows:?}"
    );

    db.wal_buffer.as_ref().unwrap().shutdown().await;
}

/// S8 表达式项嵌窗口调用：窗口调用在算术表达式内注册并引用扩展列。
#[tokio::test]
async fn window_call_in_expression_item() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_t(&db).await;

    let rows = query_rows(to_response(
        db.execute_sql("SELECT id, ROW_NUMBER() OVER (ORDER BY v, id) + 100 AS x FROM t ORDER BY id")
            .await,
    ));
    // v,id 全序：id3(10)=1、id2(20)=2、id4(20)=3、id1(30)=4、id5(40)=5。
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!(104)],
            vec![json!(2), json!(102)],
            vec![json!(3), json!(101)],
            vec![json!(4), json!(103)],
            vec![json!(5), json!(105)],
        ],
        "表达式项内窗口调用引用扩展列: {rows:?}"
    );

    db.wal_buffer.as_ref().unwrap().shutdown().await;
}

/// S10 JOIN 基座：窗口子句在组合行布局上编译，每 JOIN 输出行恰一行。
#[tokio::test]
async fn window_over_join_base() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    exec_ok(&db, "CREATE TABLE l (id INT PRIMARY KEY, k INT)").await;
    exec_ok(&db, "CREATE TABLE r (id INT PRIMARY KEY, ref INT, w INT)").await;
    exec_ok(&db, "INSERT INTO l VALUES (1, 10), (2, 20)").await;
    exec_ok(&db, "INSERT INTO r VALUES (100, 1, 5), (101, 1, 3), (102, 2, 9)").await;

    // JOIN 输出 3 行 → ROW_NUMBER 1..=3（按 r.w 排序）。
    let rows = query_rows(to_response(
        db.execute_sql(
            "SELECT l.id, r.id, ROW_NUMBER() OVER (ORDER BY r.w, r.id) AS rn FROM l JOIN r ON l.id = r.ref ORDER BY rn",
        )
        .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!(101), json!(1)],
            vec![json!(1), json!(100), json!(2)],
            vec![json!(2), json!(102), json!(3)],
        ],
        "JOIN 基座窗口: {rows:?}"
    );

    db.wal_buffer.as_ref().unwrap().shutdown().await;
}

/// S11 派生通道全量：CTE / CTAS / INSERT SELECT 源。
#[tokio::test]
async fn window_through_cte_ctas_insert_select() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_t(&db).await;

    // CTE 源。
    let rows = query_rows(to_response(
        db.execute_sql(
            "WITH w AS (SELECT id, ROW_NUMBER() OVER (ORDER BY v, id) AS rn FROM t) SELECT COUNT(*) AS c FROM w WHERE rn = 1",
        )
        .await,
    ));
    assert_eq!(rows, vec![vec![json!(1)]], "CTE 源窗口: {rows:?}");

    // CTAS 源：窗口列物化为普通列。
    exec_ok(
        &db,
        "CREATE TABLE ranked AS SELECT id, ROW_NUMBER() OVER (ORDER BY v, id) AS rn FROM t",
    )
    .await;
    let rows = query_rows(to_response(
        db.execute_sql("SELECT COUNT(*), SUM(rn) FROM ranked").await,
    ));
    assert_eq!(rows, vec![vec![json!(5), json!(15)]], "CTAS 源窗口: {rows:?}");

    // INSERT SELECT 源。
    exec_ok(&db, "CREATE TABLE copy (id INT PRIMARY KEY, rn INT)").await;
    exec_ok(
        &db,
        "INSERT INTO copy SELECT id, ROW_NUMBER() OVER (ORDER BY v, id) FROM t",
    )
    .await;
    let rows = query_rows(to_response(
        db.execute_sql("SELECT COUNT(*) FROM copy WHERE rn = 5").await,
    ));
    assert_eq!(rows, vec![vec![json!(1)]], "INSERT SELECT 源窗口: {rows:?}");

    db.wal_buffer.as_ref().unwrap().shutdown().await;
}

// ===========================================================================
// R5：EXPLAIN（S12）
// ===========================================================================

/// T4 先行测试：EXPLAIN 输出 Window 算子行（分区/排序/函数参数直出），
/// 两次渲染逐字节一致。改前 RED（窗口查询 0A000）。
#[tokio::test]
async fn explain_shows_window_operator() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_t(&db).await;

    let sql = "EXPLAIN SELECT ROW_NUMBER() OVER (PARTITION BY g ORDER BY v, id) FROM t";
    let first = query_rows(to_response(db.execute_sql(sql).await));
    let second = query_rows(to_response(db.execute_sql(sql).await));
    assert_eq!(first, second, "两次渲染逐字节一致");
    let text: Vec<String> = first
        .iter()
        .map(|r| r.iter().map(|c| c.as_str().unwrap_or("").to_string()).collect::<Vec<_>>().join(""))
        .collect();
    let joined = text.join("\n");
    assert!(joined.contains("Window"), "EXPLAIN 须含 Window 行: {joined}");
    assert!(joined.contains("row_number"), "EXPLAIN 须点名窗口函数: {joined}");
    assert!(joined.contains("g"), "EXPLAIN 须含分区键: {joined}");
    assert!(joined.contains("ASC"), "EXPLAIN 须含排序方向: {joined}");

    db.wal_buffer.as_ref().unwrap().shutdown().await;
}

// ===========================================================================
// R7：范围外形态点名拒绝（E1–E8）
// ===========================================================================

/// T5 先行测试（E1 QUALIFY）：QUALIFY 子句计划期点名拒绝——
/// 改前 RED（静默忽略返回行，缺陷面）。
#[tokio::test]
async fn qualify_is_named_rejected() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_t(&db).await;

    let (msg, _) = error_resp(to_response(
        db.execute_sql("SELECT id FROM t QUALIFY ROW_NUMBER() OVER (ORDER BY id) = 1")
            .await,
    ));
    assert!(
        msg.contains("QUALIFY"),
        "QUALIFY 子句必须点名拒绝，实际: {msg}"
    );

    db.wal_buffer.as_ref().unwrap().shutdown().await;
}

/// E3 WINDOW 子句（命名窗口）计划期点名拒绝——改前 RED（静默忽略）。
#[tokio::test]
async fn window_clause_is_named_rejected() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_t(&db).await;

    // WINDOW 子句声明。
    let (msg, _) = error_resp(to_response(
        db.execute_sql("SELECT id FROM t WINDOW w AS (ORDER BY id)").await,
    ));
    assert!(
        msg.contains("WINDOW"),
        "WINDOW 子句必须点名拒绝，实际: {msg}"
    );

    // OVER <命名窗口> 引用。
    let (msg, _) = error_resp(to_response(
        db.execute_sql("SELECT ROW_NUMBER() OVER w FROM t WINDOW w AS (ORDER BY id)").await,
    ));
    assert!(
        msg.contains("named window"),
        "OVER 命名窗口引用必须点名拒绝，实际: {msg}"
    );

    db.wal_buffer.as_ref().unwrap().shutdown().await;
}

/// E1/E3/E4/E5/E6/E7/E8 拒绝矩阵：清单外窗口名保持 0A000 点名（含函数名）；
/// 显式帧、窗口 ORDER BY NULLS、嵌套窗口调用、聚合/标量 OVER、混排与上下文
/// 形态各自点名。改前部分 RED（新文案），既有通道形态为回归锁（改前 GREEN）。
#[tokio::test]
async fn out_of_scope_window_forms_are_named_rejected() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_t(&db).await;

    async fn reject(
        db: &Database,
        sql: &str,
        want: &[&str],
        state: Option<&str>,
        label: &str,
    ) {
        let resp = to_response(db.execute_sql(sql).await);
        let (msg, sqlstate) = match &resp {
            Response::Error { message, sqlstate } => (message.clone(), sqlstate.clone()),
            other => panic!("[{label}] 必须拒绝，实际返回 {other:?}"),
        };
        for kw in want {
            assert!(
                msg.contains(kw),
                "[{label}] 文案须含 {kw:?}，实际: {msg}"
            );
        }
        if let Some(state) = state {
            assert_eq!(
                sqlstate.as_deref(),
                Some(state),
                "[{label}] SQLSTATE {state}，实际: {sqlstate:?}"
            );
        }
    }

    // E1 清单外窗口名：既有 0A000 通道保持（0 行返回、点名函数名）。
    reject(
        &db,
        "SELECT NTILE(1) OVER (ORDER BY id) FROM t",
        &["NTILE"],
        Some("0A000"),
        "NTILE",
    ).await;
    reject(
        &db,
        "SELECT FIRST_VALUE(v) OVER (ORDER BY id) FROM t",
        &["FIRST_VALUE"],
        Some("0A000"),
        "FIRST_VALUE",
    ).await;
    reject(
        &db,
        "SELECT CUME_DIST() OVER (ORDER BY id) FROM t",
        &["CUME_DIST"],
        Some("0A000"),
        "CUME_DIST",
    ).await;

    // E4 帧子句（排名函数）：T1 帧拒绝文案（ParseError → 42601）。
    reject(
        &db,
        "SELECT ROW_NUMBER() OVER (ORDER BY id ROWS BETWEEN 1 PRECEDING AND CURRENT ROW) FROM t",
        &["frame clause", "ROW_NUMBER"],
        Some("42601"),
        "frame",
    ).await;

    // E4 窗口 ORDER BY NULLS FIRST/LAST：点名拒绝。
    reject(
        &db,
        "SELECT RANK() OVER (ORDER BY v NULLS FIRST) FROM t",
        &["NULLS"],
        Some("42601"),
        "nulls-first",
    ).await;
    reject(
        &db,
        "SELECT RANK() OVER (ORDER BY v DESC NULLS LAST) FROM t",
        &["NULLS"],
        Some("42601"),
        "nulls-last",
    ).await;

    // 排名函数带参数：点名拒绝（不静默忽略实参）。
    reject(
        &db,
        "SELECT ROW_NUMBER(v) OVER (ORDER BY id) FROM t",
        &["ROW_NUMBER"],
        Some("42601"),
        "arg",
    ).await;

    // E6 嵌套窗口调用（窗口子句参数内）：点名拒绝。
    reject(
        &db,
        "SELECT ROW_NUMBER() OVER (ORDER BY ROW_NUMBER() OVER ()) FROM t",
        &["nested", "window"],
        Some("42601"),
        "nested",
    ).await;

    // E5 聚合/标量 OVER：既有 42601 文案逐字节保持（回归锁）。
    reject(
        &db,
        "SELECT SUM(v) OVER (ORDER BY id) FROM t",
        &["OVER", "aggregate function"],
        Some("42601"),
        "aggregate-over",
    ).await;
    reject(
        &db,
        "SELECT UPPER(v) OVER (ORDER BY id) FROM t",
        &["OVER", "scalar function"],
        Some("42601"),
        "scalar-over",
    ).await;

    // E8 混排（窗口项 + 聚合项）：点名拒绝。
    reject(
        &db,
        "SELECT ROW_NUMBER() OVER (), COUNT(*) FROM t",
        &["window functions cannot be combined with aggregate functions"],
        Some("42601"),
        "mixed",
    ).await;

    // E8 真子查询上下文：点名拒绝。
    reject(
        &db,
        "SELECT id FROM t WHERE id IN (SELECT ROW_NUMBER() OVER () FROM t)",
        &["window functions are not supported in subqueries of this form"],
        Some("42601"),
        "subquery",
    ).await;

    // E7 上下文拒绝沿既有编译通道保持点名（不静默放行）。
    // WHERE 内窗口调用 → UnsupportedExpression 点名函数。
    reject(
        &db,
        "SELECT id FROM t WHERE ROW_NUMBER() OVER () = 1",
        &["ROW_NUMBER"],
        Some("0A000"),
        "where-context",
    ).await;
    // HAVING 内窗口调用（聚合在场到达编译）→ 点名函数。
    reject(
        &db,
        "SELECT COUNT(*) FROM t HAVING ROW_NUMBER() OVER () > 0",
        &["ROW_NUMBER"],
        Some("0A000"),
        "having-context",
    ).await;
    // GROUP BY 键内窗口调用 → 既有通道保持点名拒绝（无聚合查询的 GROUP BY
    // 键校验由既有守卫先行，点名子句；带聚合形态落入混排守卫点名 window——
    // 两通道均不静默放行）。
    reject(
        &db,
        "SELECT id FROM t GROUP BY ROW_NUMBER() OVER ()",
        &["GROUP BY clause is not supported"],
        Some("42601"),
        "group-by-context",
    ).await;
    // 带聚合形态到达键校验 → NonAggregatedColumn 点名表达式文本（含函数名）。
    reject(
        &db,
        "SELECT COUNT(*) FROM t GROUP BY ROW_NUMBER() OVER ()",
        &["ROW_NUMBER"],
        None,
        "group-by-context-mixed",
    ).await;
    // 顶层 ORDER BY 键内窗口调用 → 键校验拒绝（不静默放行）。
    reject(
        &db,
        "SELECT id FROM t ORDER BY ROW_NUMBER() OVER ()",
        &["ORDER BY"],
        None,
        "order-by-context",
    ).await;

    // E7 守卫次序保持：S25 form 2——HAVING 内聚合 OVER 保持既有文案
    //（聚合名 OVER 落既有通道，has_aggregates=false，HAVING 守卫先行）。
    reject(
        &db,
        "SELECT id FROM t HAVING COUNT(*) OVER () > 0",
        &["HAVING clause is not supported without aggregate functions"],
        Some("42601"),
        "s25-form2",
    ).await;
    // E7 守卫次序保持：GROUP BY + 窗口项——既有 GROUP BY 守卫文案先行。
    reject(
        &db,
        "SELECT ROW_NUMBER() OVER () FROM t GROUP BY id",
        &["GROUP BY clause is not supported without aggregate functions"],
        Some("42601"),
        "group-by-guard",
    ).await;

    db.wal_buffer.as_ref().unwrap().shutdown().await;
}

/// E7 no-FROM 上下文：窗口项经 build_no_from_select 拒绝面点名拒绝。
#[tokio::test]
async fn window_in_no_from_select_is_named_rejected() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    let (msg, _) = error_resp(to_response(
        db.execute_sql("SELECT ROW_NUMBER() OVER ()").await,
    ));
    assert!(
        msg.contains("without FROM") && msg.contains("ROW_NUMBER"),
        "no-FROM 窗口项必须点名拒绝，实际: {msg}"
    );

    db.wal_buffer.as_ref().unwrap().shutdown().await;
}
