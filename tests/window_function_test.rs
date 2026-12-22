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

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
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

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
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

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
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

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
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

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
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

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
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

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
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

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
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

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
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

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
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

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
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

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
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

    // E5 聚合/标量 OVER：MS64 Iteration 001 翻转后聚合名 OVER 走窗口通道
    //（正面语义见 aggregate_over_cumulative_default_frame）；「OVER + aggregate
    // function」42601 文案由聚合查询 ORDER BY 键内的聚合 OVER 调用保持
    //（聚合行编译器既有通道，文案逐字节不变——回归锁换仍拒形态）。
    reject(
        &db,
        "SELECT SUM(v) FROM t ORDER BY SUM(v) OVER ()",
        &["OVER", "aggregate function"],
        Some("42601"),
        "aggregate-over-orderby",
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

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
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

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

// ===========================================================================
// MS64 Iteration 001：聚合 OVER 与偏移函数（R2/R3/R7）
// ===========================================================================

/// 聚合/偏移窗口夹具（proposal S3–S6 四行形态）：t(id, g, v)——v 按 id 序
/// = 10,20,30,30（g=1: id1,id2；g=2: id3,id4；v=30 两行构成 peer 组）。
async fn seed_agg_t(db: &Database) {
    exec_ok(db, "CREATE TABLE t (id INT PRIMARY KEY, g INT, v INT)").await;
    exec_ok(db, "INSERT INTO t VALUES (1, 1, 10)").await;
    exec_ok(db, "INSERT INTO t VALUES (2, 1, 20)").await;
    exec_ok(db, "INSERT INTO t VALUES (3, 2, 30)").await;
    exec_ok(db, "INSERT INTO t VALUES (4, 2, 30)").await;
}

/// T7 先行测试（R2 S3/S4/S5）：聚合带 OVER 默认帧端到端生效——
/// 改前 RED（42601 OVER + aggregate）。有 ORDER BY = RANGE UNBOUNDED
/// PRECEDING 到 CURRENT ROW 含 peer 组累计（帧尾 = peer 组末行）；无
/// ORDER BY = 整分区同值；表达式项内聚合 OVER 引用扩展列；DISTINCT 聚合
/// OVER 与 GROUP_CONCAT 分隔符形态计划期点名拒绝。
#[tokio::test]
async fn aggregate_over_cumulative_default_frame() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_agg_t(&db).await;

    // S3：累计含裸排序——SUM(v) OVER (ORDER BY id) → 10,30,60,90。
    let rows = query_rows(to_response(
        db.execute_sql("SELECT id, SUM(v) OVER (ORDER BY id) FROM t ORDER BY id")
            .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!(10)],
            vec![json!(2), json!(30)],
            vec![json!(3), json!(60)],
            vec![json!(4), json!(90)],
        ],
        "S3 累计默认帧: {rows:?}"
    );

    // S4：peer 组共享帧值——SUM(v) OVER (ORDER BY v)：v=10 → 10；
    // v=20 → 30；v=30 两行（peer 组）帧尾 = 组末行 → 同得 90。
    let rows = query_rows(to_response(
        db.execute_sql("SELECT id, SUM(v) OVER (ORDER BY v) FROM t ORDER BY id")
            .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!(10)],
            vec![json!(2), json!(30)],
            vec![json!(3), json!(90)],
            vec![json!(4), json!(90)],
        ],
        "S4 peer 组帧值共享: {rows:?}"
    );

    // S5：无 ORDER BY 整分区同值——COUNT(*) OVER (PARTITION BY g) 每行 2。
    let rows = query_rows(to_response(
        db.execute_sql("SELECT id, COUNT(*) OVER (PARTITION BY g) FROM t ORDER BY id")
            .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!(2)],
            vec![json!(2), json!(2)],
            vec![json!(3), json!(2)],
            vec![json!(4), json!(2)],
        ],
        "S5 整分区同值: {rows:?}"
    );

    // 全聚合族整分区：COUNT(*) 计全行、COUNT/AVG/MIN/MAX/GROUP_CONCAT 按
    // AggregateState NULL/空集语义（v 全非 NULL → 计数 2、均值、拼接）。
    let rows = query_rows(to_response(
        db.execute_sql(
            "SELECT id, COUNT(*) OVER (PARTITION BY g), COUNT(v) OVER (PARTITION BY g), \
             AVG(v) OVER (PARTITION BY g), MIN(v) OVER (PARTITION BY g), \
             MAX(v) OVER (PARTITION BY g), GROUP_CONCAT(v) OVER (PARTITION BY g) \
             FROM t ORDER BY id",
        )
        .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!(2), json!(2), json!(15.0), json!(10), json!(20), json!("10,20")],
            vec![json!(2), json!(2), json!(2), json!(15.0), json!(10), json!(20), json!("10,20")],
            vec![json!(3), json!(2), json!(2), json!(30.0), json!(30), json!(30), json!("30,30")],
            vec![json!(4), json!(2), json!(2), json!(30.0), json!(30), json!(30), json!("30,30")],
        ],
        "全聚合族整分区帧: {rows:?}"
    );

    // NULL/空集语义：v 含 NULL → COUNT(v) 跳过、SUM/AVG/MIN/MAX/GROUP_CONCAT
    // 对全 NULL 帧返回 NULL；COUNT(*) 计全行。
    exec_ok(&db, "CREATE TABLE n (id INT PRIMARY KEY, v INT)").await;
    exec_ok(&db, "INSERT INTO n VALUES (1, NULL)").await;
    exec_ok(&db, "INSERT INTO n VALUES (2, 5)").await;
    let rows = query_rows(to_response(
        db.execute_sql(
            "SELECT id, COUNT(*) OVER (), COUNT(v) OVER (), SUM(v) OVER (), \
             AVG(v) OVER (), MIN(v) OVER (), MAX(v) OVER (), GROUP_CONCAT(v) OVER () \
             FROM n ORDER BY id",
        )
        .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!(2), json!(1), json!(5), json!(5.0), json!(5), json!(5), json!("5")],
            vec![json!(2), json!(2), json!(1), json!(5), json!(5.0), json!(5), json!(5), json!("5")],
        ],
        "NULL 跳过与全 NULL 帧 NULL 语义: {rows:?}"
    );

    // 表达式项内聚合 OVER：扩展列参与算术求值。
    let rows = query_rows(to_response(
        db.execute_sql("SELECT id, SUM(v) OVER (ORDER BY id) + 0 AS x FROM t ORDER BY id")
            .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!(10)],
            vec![json!(2), json!(30)],
            vec![json!(3), json!(60)],
            vec![json!(4), json!(90)],
        ],
        "表达式项内聚合 OVER: {rows:?}"
    );

    // EXPLAIN：窗口函数项确定性直出（聚合名 + 实参 Debug 形态）。
    let rows = query_rows(to_response(
        db.execute_sql("EXPLAIN SELECT SUM(v) OVER (ORDER BY id) FROM t").await,
    ));
    let joined = rows
        .iter()
        .map(|r| r.iter().map(|c| c.as_str().unwrap_or("").to_string()).collect::<Vec<_>>().join(""))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(joined.contains("Window"), "EXPLAIN 须含 Window 行: {joined}");
    assert!(joined.contains("sum("), "EXPLAIN 须含聚合函数项 sum(: {joined}");

    // R7 拒绝面：DISTINCT 聚合 OVER（42601，点名函数与 DISTINCT）。
    let (msg, state) = error_resp(to_response(
        db.execute_sql("SELECT COUNT(DISTINCT v) OVER () FROM t").await,
    ));
    assert!(
        msg.contains("DISTINCT") && msg.contains("COUNT"),
        "DISTINCT 聚合 OVER 必须点名拒绝，实际: {msg}"
    );
    assert_eq!(state.as_deref(), Some("42601"), "DISTINCT 聚合 OVER 42601");
    let (msg, _) = error_resp(to_response(
        db.execute_sql("SELECT SUM(DISTINCT v) OVER () FROM t").await,
    ));
    assert!(
        msg.contains("DISTINCT") && msg.contains("SUM"),
        "SUM DISTINCT OVER 必须点名拒绝，实际: {msg}"
    );

    // R7 拒绝面：GROUP_CONCAT 分隔符形态（42601，点名函数）。
    let (msg, state) = error_resp(to_response(
        db.execute_sql("SELECT GROUP_CONCAT(v, '-') OVER () FROM t").await,
    ));
    assert!(
        msg.contains("GROUP_CONCAT"),
        "GROUP_CONCAT 分隔符形态必须点名拒绝，实际: {msg}"
    );
    assert_eq!(state.as_deref(), Some("42601"), "GROUP_CONCAT 分隔符 42601");

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// T8 先行测试（R2 显式 RANGE / R7 E4-001）：显式 `RANGE BETWEEN UNBOUNDED
/// PRECEDING AND CURRENT ROW` 与默认帧同语义（逐值相等）；002 起 ROWS 帧生
/// 效（翻转断言见下）；聚合名带矩阵外帧形态（GROUPS/带偏移 RANGE/FOLLOWING
/// 尾/RANGE 简写）计划期点名拒绝（文案点名帧单位与 not supported）；排名
/// 名带帧保持既有文案。RED 与 T7 共享（聚合 OVER 当前 42601）。
#[tokio::test]
async fn explicit_range_default_frame_equivalence() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_agg_t(&db).await;

    // 显式 RANGE = 默认帧（同查询两种写法逐值相等，含 peer 组）。
    let default_frame = query_rows(to_response(
        db.execute_sql("SELECT id, SUM(v) OVER (ORDER BY v) FROM t ORDER BY id")
            .await,
    ));
    let explicit_range = query_rows(to_response(
        db.execute_sql(
            "SELECT id, SUM(v) OVER (ORDER BY v RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) FROM t ORDER BY id",
        )
        .await,
    ));
    assert_eq!(
        explicit_range, default_frame,
        "显式 RANGE 与默认帧逐值相等: explicit={explicit_range:?} default={default_frame:?}"
    );
    assert_eq!(
        default_frame,
        vec![
            vec![json!(1), json!(10)],
            vec![json!(2), json!(30)],
            vec![json!(3), json!(90)],
            vec![json!(4), json!(90)],
        ],
        "默认帧累计值: {default_frame:?}"
    );

    // 聚合名 × 其余帧形态：计划期点名拒绝（帧单位 + not supported）。
    async fn reject_frame(db: &Database, frame_sql: &str, unit: &str, label: &str) {
        let sql = format!(
            "SELECT SUM(v) OVER (ORDER BY id {frame_sql}) FROM t"
        );
        let (msg, state) = error_resp(to_response(db.execute_sql(&sql).await));
        assert!(
            msg.contains(unit) && msg.contains("not supported"),
            "[{label}] 文案须含 {unit:?} 与 not supported，实际: {msg}"
        );
        assert_eq!(state.as_deref(), Some("42601"), "[{label}] SQLSTATE 42601");
    }
    // 002 翻转（000→001 E5 换面先例）：ROWS 接受面生效——显式
    // UP..CURRENT ROW 与 ROWS UNBOUNDED PRECEDING 简写 = 累计帧
    //（ORDER BY id 物理行累计 → 10,30,60,90）。
    for frame_sql in [
        "ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW",
        "ROWS UNBOUNDED PRECEDING",
    ] {
        let sql = format!("SELECT id, SUM(v) OVER (ORDER BY id {frame_sql}) FROM t ORDER BY id");
        let rows = query_rows(to_response(db.execute_sql(&sql).await));
        assert_eq!(
            rows,
            vec![
                vec![json!(1), json!(10)],
                vec![json!(2), json!(30)],
                vec![json!(3), json!(60)],
                vec![json!(4), json!(90)],
            ],
            "[{frame_sql}] ROWS 累计帧生效: {rows:?}"
        );
    }
    reject_frame(
        &db,
        "GROUPS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW",
        "GROUPS",
        "groups",
    )
    .await;
    reject_frame(&db, "RANGE BETWEEN 1 PRECEDING AND CURRENT ROW", "RANGE", "range-offset").await;
    reject_frame(
        &db,
        "RANGE BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING",
        "RANGE",
        "range-following",
    )
    .await;
    // RANGE 简写维持点名拒绝（002 拒绝面断言锁定）。
    reject_frame(&db, "RANGE UNBOUNDED PRECEDING", "RANGE", "range-shorthand").await;

    // 排名名 × 显式 RANGE：既有文案逐字节（frame clause + 函数名）。
    let (msg, state) = error_resp(to_response(
        db.execute_sql(
            "SELECT ROW_NUMBER() OVER (ORDER BY id RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) FROM t",
        )
        .await,
    ));
    assert!(
        msg.contains("frame clause") && msg.contains("ROW_NUMBER"),
        "排名帧文案逐字节保持，实际: {msg}"
    );
    assert_eq!(state.as_deref(), Some("42601"), "排名帧 42601");

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// T9 先行测试（R3 S6 / R7 E9）：LAG/LEAD 偏移函数端到端生效——改前 RED
///（0A000 UnsupportedExpression）。offset 非负整数字面量（缺省 1、0 = 当前行），
/// 越界 default 在当前输入行求值（缺省 NULL）；无 ORDER BY 按输入行序；表达式
/// 项内可用；非法 offset / 裸 LAG-LEAD / 帧形态各自点名拒绝。
#[tokio::test]
async fn lag_lead_offset_and_default() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_agg_t(&db).await;

    // S6：LAG(v, 1, 0) OVER (ORDER BY id) → 0,10,20,30。
    let rows = query_rows(to_response(
        db.execute_sql("SELECT id, LAG(v, 1, 0) OVER (ORDER BY id) FROM t ORDER BY id")
            .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!(0)],
            vec![json!(2), json!(10)],
            vec![json!(3), json!(20)],
            vec![json!(4), json!(30)],
        ],
        "S6 LAG offset+default: {rows:?}"
    );

    // S6：LEAD(v) OVER (ORDER BY id) → 20,30,30,NULL（缺省 default = NULL）。
    let rows = query_rows(to_response(
        db.execute_sql("SELECT id, LEAD(v) OVER (ORDER BY id) FROM t ORDER BY id")
            .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!(20)],
            vec![json!(2), json!(30)],
            vec![json!(3), json!(30)],
            vec![json!(4), json!(null)],
        ],
        "S6 LEAD 缺省 NULL: {rows:?}"
    );

    // offset 0 = 当前行。
    let rows = query_rows(to_response(
        db.execute_sql("SELECT id, LAG(v, 0) OVER (ORDER BY id) FROM t ORDER BY id")
            .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!(10)],
            vec![json!(2), json!(20)],
            vec![json!(3), json!(30)],
            vec![json!(4), json!(30)],
        ],
        "LAG offset 0 当前行: {rows:?}"
    );

    // 越界 default 表达式（负数字面量）在当前输入行求值。
    let rows = query_rows(to_response(
        db.execute_sql("SELECT id, LAG(v, 2, -1) OVER (ORDER BY id) FROM t ORDER BY id")
            .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!(-1)],
            vec![json!(2), json!(-1)],
            vec![json!(3), json!(10)],
            vec![json!(4), json!(20)],
        ],
        "LAG 越界 default 求值: {rows:?}"
    );
    let rows = query_rows(to_response(
        db.execute_sql("SELECT id, LEAD(v, 2, 99) OVER (ORDER BY id) FROM t ORDER BY id")
            .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!(30)],
            vec![json!(2), json!(30)],
            vec![json!(3), json!(99)],
            vec![json!(4), json!(99)],
        ],
        "LEAD 越界 default 求值: {rows:?}"
    );

    // 无 ORDER BY：按输入行序取偏移。
    let rows = query_rows(to_response(
        db.execute_sql("SELECT id, LAG(v) OVER () FROM t ORDER BY id").await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!(null)],
            vec![json!(2), json!(10)],
            vec![json!(3), json!(20)],
            vec![json!(4), json!(30)],
        ],
        "无 ORDER BY LAG 输入行序: {rows:?}"
    );

    // 表达式项内 LAG/LEAD：扩展列参与算术求值（default 0 消除 NULL）。
    let rows = query_rows(to_response(
        db.execute_sql("SELECT id, LAG(v, 1, 0) OVER (ORDER BY id) + 1 AS x FROM t ORDER BY id")
            .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!(1)],
            vec![json!(2), json!(11)],
            vec![json!(3), json!(21)],
            vec![json!(4), json!(31)],
        ],
        "表达式项内 LAG: {rows:?}"
    );

    // EXPLAIN：偏移函数项直出（lag( + offset= + default=）。
    let rows = query_rows(to_response(
        db.execute_sql("EXPLAIN SELECT LAG(v, 1, 0) OVER (ORDER BY id) FROM t").await,
    ));
    let joined = rows
        .iter()
        .map(|r| r.iter().map(|c| c.as_str().unwrap_or("").to_string()).collect::<Vec<_>>().join(""))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(joined.contains("lag("), "EXPLAIN 须含偏移函数项 lag(: {joined}");
    assert!(joined.contains("offset=1"), "EXPLAIN 须含 offset=1: {joined}");
    assert!(joined.contains("default="), "EXPLAIN 须含 default=: {joined}");

    // E9 拒绝面：offset 非负整数字面量之外的形态（42601，点名函数与 offset）。
    async fn reject_offset(db: &Database, sql: &str, func: &str, label: &str) {
        let (msg, state) = error_resp(to_response(db.execute_sql(sql).await));
        assert!(
            msg.contains(func) && msg.contains("offset"),
            "[{label}] 文案须含 {func:?} 与 offset，实际: {msg}"
        );
        assert_eq!(state.as_deref(), Some("42601"), "[{label}] SQLSTATE 42601");
    }
    reject_offset(&db, "SELECT LAG(v, -1) OVER (ORDER BY id) FROM t", "LAG", "negative").await;
    reject_offset(&db, "SELECT LAG(v, 1.5) OVER (ORDER BY id) FROM t", "LAG", "float").await;
    reject_offset(&db, "SELECT LAG(v, 'x') OVER (ORDER BY id) FROM t", "LAG", "string").await;
    reject_offset(&db, "SELECT LAG(v, id) OVER (ORDER BY id) FROM t", "LAG", "non-literal").await;
    reject_offset(&db, "SELECT LEAD(v, -1) OVER (ORDER BY id) FROM t", "LEAD", "lead-negative").await;

    // 实参数越界形态点名（文案点名函数）。
    for (sql, func) in [
        ("SELECT LAG() OVER (ORDER BY id) FROM t", "LAG"),
        ("SELECT LAG(v, 1, 0, 5) OVER (ORDER BY id) FROM t", "LAG"),
        ("SELECT LEAD(v, 1, 0, 5) OVER (ORDER BY id) FROM t", "LEAD"),
    ] {
        let (msg, state) = error_resp(to_response(db.execute_sql(sql).await));
        assert!(
            msg.contains(func),
            "[arity {func}] 文案须含 {func:?}，实际: {msg}"
        );
        assert_eq!(state.as_deref(), Some("42601"), "[arity {func}] SQLSTATE 42601");
    }

    // Preserve：LAG/LEAD 不带 OVER → UnsupportedExpression 0A000 逐字节。
    for (sql, func) in [
        ("SELECT LAG(v) FROM t", "LAG"),
        ("SELECT LEAD(v) FROM t", "LEAD"),
    ] {
        let (msg, state) = error_resp(to_response(db.execute_sql(sql).await));
        assert!(
            msg.contains(func),
            "[no-over {func}] 文案须含 {func:?}，实际: {msg}"
        );
        assert_eq!(state.as_deref(), Some("0A000"), "[no-over {func}] SQLSTATE 0A000");
    }

    // Preserve：偏移名带帧 → 既有排名帧文案（frame clause + 函数名）。
    let (msg, state) = error_resp(to_response(
        db.execute_sql(
            "SELECT LAG(v) OVER (ORDER BY id ROWS BETWEEN 1 PRECEDING AND CURRENT ROW) FROM t",
        )
        .await,
    ));
    assert!(
        msg.contains("frame clause") && msg.contains("LAG"),
        "偏移帧文案保持既有，实际: {msg}"
    );
    assert_eq!(state.as_deref(), Some("42601"), "偏移帧 42601");

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

// ===========================================================================
// MS64 Iteration 002：聚合 ROWS 显式帧（R4/R5/R7）
// ===========================================================================

/// T12/T13 先行测试（R4 S7 / R7 E4/E10-002）：聚合带显式 ROWS 帧端到端生效
/// ——改前 RED（42601 单位文案）。滑窗 `1 PRECEDING AND CURRENT ROW`、整分
/// 区 UNBOUNDED 两端、单边界简写三形态、GROUP_CONCAT 帧序拼接；帧参数静态
/// 校验（越序、结构非法、非负整数字面量之外）计划期点名拒绝；矩阵外形态
///（GROUPS/带偏移 RANGE/RANGE FOLLOWING 尾/RANGE 简写）维持单位文案。
#[tokio::test]
async fn rows_frame_sliding_aggregate() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_agg_t(&db).await;

    // S7：滑窗 SUM(v) OVER (ORDER BY id ROWS BETWEEN 1 PRECEDING AND CURRENT
    // ROW) → 10,30,50,60（帧 = 前一行到当前行，物理行偏移）。
    let rows = query_rows(to_response(
        db.execute_sql(
            "SELECT id, SUM(v) OVER (ORDER BY id ROWS BETWEEN 1 PRECEDING AND CURRENT ROW) FROM t ORDER BY id",
        )
        .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!(10)],
            vec![json!(2), json!(30)],
            vec![json!(3), json!(50)],
            vec![json!(4), json!(60)],
        ],
        "S7 ROWS 滑窗 SUM: {rows:?}"
    );

    // 滑窗 COUNT/AVG 同型：COUNT(*) → 1,2,2,2；AVG → 10.0,15.0,25.0,30.0。
    let rows = query_rows(to_response(
        db.execute_sql(
            "SELECT id, COUNT(*) OVER (ORDER BY id ROWS BETWEEN 1 PRECEDING AND CURRENT ROW), \
             AVG(v) OVER (ORDER BY id ROWS BETWEEN 1 PRECEDING AND CURRENT ROW) FROM t ORDER BY id",
        )
        .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!(1), json!(10.0)],
            vec![json!(2), json!(2), json!(15.0)],
            vec![json!(3), json!(2), json!(25.0)],
            vec![json!(4), json!(2), json!(30.0)],
        ],
        "滑窗 COUNT/AVG: {rows:?}"
    );

    // UNBOUNDED 两端：整分区一个帧——SUM 全 90。
    let rows = query_rows(to_response(
        db.execute_sql(
            "SELECT id, SUM(v) OVER (ORDER BY id ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING) FROM t ORDER BY id",
        )
        .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!(90)],
            vec![json!(2), json!(90)],
            vec![json!(3), json!(90)],
            vec![json!(4), json!(90)],
        ],
        "UNBOUNDED 两端整分区同值: {rows:?}"
    );

    // 单边界简写三形态（缺省 AND，end = CURRENT ROW）：ROWS 1 PRECEDING =
    // 滑窗 → 10,30,50,60；ROWS UNBOUNDED PRECEDING = 累计 → 10,30,60,90；
    // ROWS CURRENT ROW = 单行帧 → 10,20,30,30。
    let rows = query_rows(to_response(
        db.execute_sql("SELECT id, SUM(v) OVER (ORDER BY id ROWS 1 PRECEDING) FROM t ORDER BY id")
            .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!(10)],
            vec![json!(2), json!(30)],
            vec![json!(3), json!(50)],
            vec![json!(4), json!(60)],
        ],
        "简写 ROWS 1 PRECEDING: {rows:?}"
    );
    let rows = query_rows(to_response(
        db.execute_sql(
            "SELECT id, SUM(v) OVER (ORDER BY id ROWS UNBOUNDED PRECEDING) FROM t ORDER BY id",
        )
        .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!(10)],
            vec![json!(2), json!(30)],
            vec![json!(3), json!(60)],
            vec![json!(4), json!(90)],
        ],
        "简写 ROWS UNBOUNDED PRECEDING: {rows:?}"
    );
    let rows = query_rows(to_response(
        db.execute_sql("SELECT id, SUM(v) OVER (ORDER BY id ROWS CURRENT ROW) FROM t ORDER BY id")
            .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!(10)],
            vec![json!(2), json!(20)],
            vec![json!(3), json!(30)],
            vec![json!(4), json!(30)],
        ],
        "简写 ROWS CURRENT ROW: {rows:?}"
    );

    // GROUP_CONCAT 帧序拼接：1 PRECEDING..CURRENT ROW → 每帧按帧内行序拼接。
    let rows = query_rows(to_response(
        db.execute_sql(
            "SELECT id, GROUP_CONCAT(v) OVER (ORDER BY id ROWS BETWEEN 1 PRECEDING AND CURRENT ROW) FROM t ORDER BY id",
        )
        .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!("10")],
            vec![json!(2), json!("10,20")],
            vec![json!(3), json!("20,30")],
            vec![json!(4), json!("30,30")],
        ],
        "GROUP_CONCAT ROWS 帧序拼接: {rows:?}"
    );

    // E10 静态校验拒绝（42601 点名）：越序边界。
    async fn reject_rows(db: &Database, frame_sql: &str, want: &str, label: &str) {
        let sql = format!("SELECT SUM(v) OVER (ORDER BY id {frame_sql}) FROM t");
        let (msg, state) = error_resp(to_response(db.execute_sql(&sql).await));
        assert!(
            msg.contains(want),
            "[{label}] 文案须含 {want:?}，实际: {msg}"
        );
        assert_eq!(state.as_deref(), Some("42601"), "[{label}] SQLSTATE 42601");
    }
    reject_rows(
        &db,
        "ROWS BETWEEN 1 PRECEDING AND 2 PRECEDING",
        "frame bounds are invalid or misordered",
        "rows-misordered",
    )
    .await;
    reject_rows(
        &db,
        "ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED PRECEDING",
        "frame bounds are invalid or misordered",
        "rows-end-unbounded-preceding",
    )
    .await;
    reject_rows(
        &db,
        "ROWS BETWEEN UNBOUNDED FOLLOWING AND UNBOUNDED FOLLOWING",
        "frame bounds are invalid or misordered",
        "rows-start-unbounded-following",
    )
    .await;
    // E10 静态校验拒绝：`<n>` 非非负整数字面量（字符串/浮点/负数/列引用）。
    reject_rows(
        &db,
        "ROWS BETWEEN 'x' PRECEDING AND CURRENT ROW",
        "frame bound must be a non-negative integer literal",
        "rows-string-bound",
    )
    .await;
    reject_rows(
        &db,
        "ROWS BETWEEN 1.5 PRECEDING AND CURRENT ROW",
        "frame bound must be a non-negative integer literal",
        "rows-float-bound",
    )
    .await;
    reject_rows(
        &db,
        "ROWS BETWEEN -1 PRECEDING AND CURRENT ROW",
        "frame bound must be a non-negative integer literal",
        "rows-negative-bound",
    )
    .await;
    reject_rows(
        &db,
        "ROWS BETWEEN v PRECEDING AND CURRENT ROW",
        "frame bound must be a non-negative integer literal",
        "rows-column-bound",
    )
    .await;
    // 矩阵外形态维持单位文案（002 语义收窄文本：点名真实支持面）。
    reject_rows(
        &db,
        "GROUPS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW",
        "frame clause GROUPS is not supported",
        "groups-unit",
    )
    .await;
    reject_rows(
        &db,
        "RANGE BETWEEN 1 PRECEDING AND CURRENT ROW",
        "frame clause RANGE is not supported",
        "range-offset-unit",
    )
    .await;
    reject_rows(
        &db,
        "RANGE BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING",
        "frame clause RANGE is not supported",
        "range-following-unit",
    )
    .await;
    reject_rows(
        &db,
        "RANGE UNBOUNDED PRECEDING",
        "frame clause RANGE is not supported",
        "range-shorthand-unit",
    )
    .await;

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// T13 先行测试（R4 S7 边界面 / R5 EXPLAIN 帧直出）：空帧空集语义、
/// `0 PRECEDING` = 当前行、FOLLOWING 越界空帧、大 n 钳制；EXPLAIN 显式
/// ROWS/RANGE 帧直出、缺省帧无后缀、两次渲染逐字节一致。改前 RED（42601
/// 拒绝面）。
#[tokio::test]
async fn rows_frame_empty_and_edge_bounds() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_agg_t(&db).await;

    // 空帧空集语义：`ROWS BETWEEN 2 PRECEDING AND 1 PRECEDING` 首行帧区间
    // 为空 → COUNT(*)/COUNT 0、SUM/AVG/MIN/MAX/GROUP_CONCAT NULL（不退化为
    // 单行帧）。pos0 [-2,-1] 空、pos1 [-1,0]={10}、pos2 [0,1]={10,20}、
    // pos3 [1,2]={20,30}。
    let rows = query_rows(to_response(
        db.execute_sql(
            "SELECT id, COUNT(*) OVER (ORDER BY id ROWS BETWEEN 2 PRECEDING AND 1 PRECEDING), \
             COUNT(v) OVER (ORDER BY id ROWS BETWEEN 2 PRECEDING AND 1 PRECEDING), \
             SUM(v) OVER (ORDER BY id ROWS BETWEEN 2 PRECEDING AND 1 PRECEDING), \
             AVG(v) OVER (ORDER BY id ROWS BETWEEN 2 PRECEDING AND 1 PRECEDING), \
             MIN(v) OVER (ORDER BY id ROWS BETWEEN 2 PRECEDING AND 1 PRECEDING), \
             MAX(v) OVER (ORDER BY id ROWS BETWEEN 2 PRECEDING AND 1 PRECEDING), \
             GROUP_CONCAT(v) OVER (ORDER BY id ROWS BETWEEN 2 PRECEDING AND 1 PRECEDING) \
             FROM t ORDER BY id",
        )
        .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![
                json!(1),
                json!(0),
                json!(0),
                json!(null),
                json!(null),
                json!(null),
                json!(null),
                json!(null)
            ],
            vec![
                json!(2),
                json!(1),
                json!(1),
                json!(10),
                json!(10.0),
                json!(10),
                json!(10),
                json!("10")
            ],
            vec![
                json!(3),
                json!(2),
                json!(2),
                json!(30),
                json!(15.0),
                json!(10),
                json!(20),
                json!("10,20")
            ],
            vec![
                json!(4),
                json!(2),
                json!(2),
                json!(50),
                json!(25.0),
                json!(20),
                json!(30),
                json!("20,30")
            ],
        ],
        "空帧空集语义（首行 NULL/0）: {rows:?}"
    );

    // `0 PRECEDING` = 当前行：帧 [当前行, 当前行] → 逐行原值。
    let rows = query_rows(to_response(
        db.execute_sql(
            "SELECT id, SUM(v) OVER (ORDER BY id ROWS BETWEEN 0 PRECEDING AND CURRENT ROW) FROM t ORDER BY id",
        )
        .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!(10)],
            vec![json!(2), json!(20)],
            vec![json!(3), json!(30)],
            vec![json!(4), json!(30)],
        ],
        "0 PRECEDING = 当前行: {rows:?}"
    );

    // FOLLOWING 越界空帧：`ROWS BETWEEN 1 FOLLOWING AND 2 FOLLOWING` 末行帧
    // 区间越过分区末行 → 空帧。pos0 [1,2]→50、pos1 [2,3]→60、pos2 [3,3]→30、
    // pos3 [4,3] 空 → NULL（COUNT(*) 0）。
    let rows = query_rows(to_response(
        db.execute_sql(
            "SELECT id, SUM(v) OVER (ORDER BY id ROWS BETWEEN 1 FOLLOWING AND 2 FOLLOWING), \
             COUNT(*) OVER (ORDER BY id ROWS BETWEEN 1 FOLLOWING AND 2 FOLLOWING) FROM t ORDER BY id",
        )
        .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!(50), json!(2)],
            vec![json!(2), json!(60), json!(2)],
            vec![json!(3), json!(30), json!(1)],
            vec![json!(4), json!(null), json!(0)],
        ],
        "FOLLOWING 越界空帧: {rows:?}"
    );

    // 大 n 钳制：UNBOUNDED PRECEDING AND 100 FOLLOWING = 整分区（90）；
    // 100 PRECEDING AND CURRENT ROW = 累计（10,30,60,90）。
    let rows = query_rows(to_response(
        db.execute_sql(
            "SELECT id, SUM(v) OVER (ORDER BY id ROWS BETWEEN UNBOUNDED PRECEDING AND 100 FOLLOWING), \
             SUM(v) OVER (ORDER BY id ROWS BETWEEN 100 PRECEDING AND CURRENT ROW) FROM t ORDER BY id",
        )
        .await,
    ));
    assert_eq!(
        rows,
        vec![
            vec![json!(1), json!(90), json!(10)],
            vec![json!(2), json!(90), json!(30)],
            vec![json!(3), json!(90), json!(60)],
            vec![json!(4), json!(90), json!(90)],
        ],
        "大 n 自然钳制到分区端: {rows:?}"
    );

    // EXPLAIN 显式帧直出（R5/D9）：ROWS 帧后缀在场。
    let rows = query_rows(to_response(
        db.execute_sql("EXPLAIN SELECT SUM(v) OVER (ORDER BY id ROWS BETWEEN 1 PRECEDING AND CURRENT ROW) FROM t")
            .await,
    ));
    let joined = rows
        .iter()
        .map(|r| {
            r.iter()
                .map(|c| c.as_str().unwrap_or("").to_string())
                .collect::<Vec<_>>()
                .join("")
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        joined.contains("ROWS BETWEEN 1 PRECEDING AND CURRENT ROW"),
        "EXPLAIN 须直出 ROWS 帧: {joined}"
    );
    assert!(
        joined.contains("sum("),
        "EXPLAIN 须含聚合函数项 sum(: {joined}"
    );

    // EXPLAIN 显式 RANGE 默认帧直出。
    let rows = query_rows(to_response(
        db.execute_sql("EXPLAIN SELECT SUM(v) OVER (ORDER BY id RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) FROM t")
            .await,
    ));
    let joined_range = rows
        .iter()
        .map(|r| {
            r.iter()
                .map(|c| c.as_str().unwrap_or("").to_string())
                .collect::<Vec<_>>()
                .join("")
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        joined_range.contains("RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW"),
        "EXPLAIN 须直出显式 RANGE 帧: {joined_range}"
    );

    // 缺省帧（无子句）无帧后缀。
    let rows = query_rows(to_response(
        db.execute_sql("EXPLAIN SELECT SUM(v) OVER (ORDER BY id) FROM t")
            .await,
    ));
    let joined_default = rows
        .iter()
        .map(|r| {
            r.iter()
                .map(|c| c.as_str().unwrap_or("").to_string())
                .collect::<Vec<_>>()
                .join("")
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !joined_default.contains("ROWS BETWEEN") && !joined_default.contains("RANGE BETWEEN"),
        "缺省帧不得带帧后缀: {joined_default}"
    );

    // 确定性直出：同计划两次渲染逐字节一致。
    let rows_again = query_rows(to_response(
        db.execute_sql("EXPLAIN SELECT SUM(v) OVER (ORDER BY id ROWS BETWEEN 1 PRECEDING AND CURRENT ROW) FROM t")
            .await,
    ));
    let joined_again = rows_again
        .iter()
        .map(|r| {
            r.iter()
                .map(|c| c.as_str().unwrap_or("").to_string())
                .collect::<Vec<_>>()
                .join("")
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(joined, joined_again, "同计划两次渲染须逐字节一致");

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

// ===========================================================================
// R9：顶层 ORDER BY NULLS FIRST/LAST 点名拒绝（ISS66 缺陷面闭合）
// ===========================================================================

/// R9 先行测试（T15）：顶层（含复合语句尾）`ORDER BY … NULLS FIRST/LAST`
/// 计划期点名拒绝（42601）——改前 RED（限定词静默忽略、按默认 NULL 位置
/// 排序成功返回）。无限定词对照查询行为零变化；窗口 OVER 内 NULLS 既有
/// 点名拒绝见 out_of_scope_window_forms_are_named_rejected（文案逐字节不变）。
#[tokio::test]
async fn top_level_order_by_nulls_qualifier_is_named_rejected() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_t(&db).await;

    // 普通查询 NULLS FIRST / NULLS LAST：两个装配点守卫（build_query 键闭包）。
    for (sql, label) in [
        (
            "SELECT id FROM t ORDER BY id NULLS FIRST",
            "top-level nulls-first",
        ),
        (
            "SELECT id FROM t ORDER BY id NULLS LAST",
            "top-level nulls-last",
        ),
    ] {
        let resp = to_response(db.execute_sql(sql).await);
        let (msg, sqlstate) = match &resp {
            Response::Error { message, sqlstate } => (message.clone(), sqlstate.clone()),
            other => panic!("[{label}] 须点名拒绝，实际返回 {other:?}"),
        };
        assert!(
            msg.contains("NULLS FIRST/LAST is not supported in ORDER BY"),
            "[{label}] 文案须点名限定词，实际: {msg}"
        );
        assert_eq!(
            sqlstate.as_deref(),
            Some("42601"),
            "[{label}] SQLSTATE 42601，实际: {sqlstate:?}"
        );
    }

    // 复合语句尾 NULLS FIRST（build_set_operation 尾闭包装配点）：同文案同 SQLSTATE。
    let resp = to_response(
        db.execute_sql("SELECT id FROM t UNION SELECT id FROM t ORDER BY id NULLS FIRST")
            .await,
    );
    let (msg, sqlstate) = match &resp {
        Response::Error { message, sqlstate } => (message.clone(), sqlstate.clone()),
        other => panic!("复合语句尾须点名拒绝，实际返回 {other:?}"),
    };
    assert!(
        msg.contains("NULLS FIRST/LAST is not supported in ORDER BY"),
        "复合语句尾文案须点名限定词，实际: {msg}"
    );
    assert_eq!(
        sqlstate.as_deref(),
        Some("42601"),
        "复合语句尾 SQLSTATE 42601，实际: {sqlstate:?}"
    );

    // 无限定词对照：既有 ORDER BY 行为零变化（ASC 升序、DESC 降序）。
    let rows = query_rows(to_response(
        db.execute_sql("SELECT id FROM t ORDER BY id").await,
    ));
    assert_eq!(
        rows.iter().map(|r| r[0].clone()).collect::<Vec<_>>(),
        vec![json!(1), json!(2), json!(3), json!(4), json!(5)],
        "无限定词 ASC 对照: {rows:?}"
    );
    let rows = query_rows(to_response(
        db.execute_sql("SELECT id FROM t ORDER BY id DESC").await,
    ));
    assert_eq!(
        rows.iter().map(|r| r[0].clone()).collect::<Vec<_>>(),
        vec![json!(5), json!(4), json!(3), json!(2), json!(1)],
        "无限定词 DESC 对照: {rows:?}"
    );

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}
