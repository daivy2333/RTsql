//! MS67 Iteration 001 / Cycle 000：`WITH RECURSIVE` 递归查询端到端（Task T4–T7）
//!
//! change: 2026-12-08-recursive-query-match
//!
//! 真实入口：`Database::execute_sql` → `to_response`（断言只锚定用户可见行集 /
//! 错误消息 / SQLSTATE / EXPLAIN 文本）。全部用例独立 TempDir，命令串行
//! `--test-threads=1`（M19）。
//!
//! 裁定基线（proposal 需求阶段裁定 1-7，已批准不重开）：UNION 全局去重集不动
//! 点、UNION ALL 按迭代增量产出、成环 UNION 收敛 / UNION ALL 超查询内存预算
//! 53200、列类型不做计划期推断、递归部分边界面点名拒绝（0A000）、
//! `WITH RECURSIVE` 关键字宽容（逐定义判定）、锚点自引用维持既有拒绝。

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

fn error_detail(resp: Response) -> (String, Option<String>) {
    match resp {
        Response::Error { message, sqlstate } => (message, sqlstate),
        other => panic!("Expected Error, got {other:?}"),
    }
}

/// EXPLAIN 行提取（explain_test.rs `plan_lines` 同型：单列 plan 文本行）。
fn plan_lines(rows: &[Vec<serde_json::Value>]) -> Vec<String> {
    rows.iter()
        .map(|row| {
            assert_eq!(row.len(), 1, "EXPLAIN 输出恒单列 plan: {row:?}");
            row[0].as_str().expect("plan 行为文本").to_string()
        })
        .collect()
}

/// 链式图 1→2→3。
async fn seed_chain(db: &Database) {
    exec_ok(db, "CREATE TABLE edges (src INT, dst INT)").await;
    exec_ok(db, "INSERT INTO edges VALUES (1, 2)").await;
    exec_ok(db, "INSERT INTO edges VALUES (2, 3)").await;
}

/// 成环图 1→2→3→1。
async fn seed_cycle(db: &Database) {
    exec_ok(db, "CREATE TABLE edges (src INT, dst INT)").await;
    exec_ok(db, "INSERT INTO edges VALUES (1, 2)").await;
    exec_ok(db, "INSERT INTO edges VALUES (2, 3)").await;
    exec_ok(db, "INSERT INTO edges VALUES (3, 1)").await;
}

/// S1 链式遍历（T4 First test）。
const CHAIN_WALK: &str = "WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT dst FROM edges JOIN walk ON src = walk.n) SELECT n FROM walk";

/// R1-S1：链式遍历端到端（T4 First test——现代码 RED：语句被 0A000 拒绝）。
#[tokio::test]
async fn linear_chain_union_all_matches_sqlite() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_chain(&db).await;

    let rows = query_rows(to_response(db.execute_sql(CHAIN_WALK).await));
    assert_eq!(rows, vec![vec![json!(1)], vec![json!(2)], vec![json!(3)]]);

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R2-S3：成环输入 UNION 形态不动点收敛、首现序确定结果
///（T6 First test——现代码 RED：语句被拒绝）。
#[tokio::test]
async fn union_cycle_terminates_with_dedup() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_cycle(&db).await;

    let sql = "WITH RECURSIVE walk(n) AS (SELECT 1 UNION SELECT dst FROM edges JOIN walk ON src = walk.n) SELECT n FROM walk";
    let rows = query_rows(to_response(db.execute_sql(sql).await));
    assert_eq!(
        rows,
        vec![vec![json!(1)], vec![json!(2)], vec![json!(3)]],
        "UNION 全局去重集不动点停止，行序 = 首现序"
    );

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R4-S5：EXPLAIN 输出递归算子、同计划两连渲染逐字节一致、执行零副作用
///（T5 行为锁定——现代码 RED：语句被拒绝）。
#[tokio::test]
async fn explain_shows_recursive_operator() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_chain(&db).await;

    let explain = "EXPLAIN WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT dst FROM edges JOIN walk ON src = walk.n) SELECT n FROM walk";
    let first = plan_lines(&query_rows(to_response(db.execute_sql(explain).await)));
    assert_eq!(first[0], "EXPLAIN", "根行标识: {first:?}");
    assert!(
        first.iter().any(|l| l.contains("RecursiveCte")),
        "计划树含递归算子: {first:?}"
    );
    assert!(
        first.iter().any(|l| l.contains("RecurseRef walk")),
        "计划树含递归引用标记（只含 CTE 名，不渲染行集）: {first:?}"
    );
    // EXPLAIN 确定性：同计划两连渲染逐字节一致。
    let second = plan_lines(&query_rows(to_response(db.execute_sql(explain).await)));
    assert_eq!(first, second, "EXPLAIN 同计划两连渲染 SHALL 逐字节一致");

    // 零执行副作用：EXPLAIN 后同查询真实执行结果不变（锚点行未被消耗）。
    let rows = query_rows(to_response(db.execute_sql(CHAIN_WALK).await));
    assert_eq!(rows, vec![vec![json!(1)], vec![json!(2)], vec![json!(3)]]);

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R1-S2：递归部分同时引用基表与 CTE 的小图遍历（行集按手算期望断言；
/// 与 SQLite 的一致性由 recursive_differential_test.rs 承担）。
#[tokio::test]
async fn graph_traversal_join_base() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    exec_ok(&db, "CREATE TABLE nodes (id INT PRIMARY KEY)").await;
    for id in 1..=4 {
        exec_ok(&db, &format!("INSERT INTO nodes VALUES ({id})")).await;
    }
    // edges 带显式主键列（无显式主键表的隐式首列唯一键会拒绝重复 src 入库）。
    exec_ok(
        &db,
        "CREATE TABLE edges (eid INT PRIMARY KEY, src INT, dst INT)",
    )
    .await;
    exec_ok(&db, "INSERT INTO edges VALUES (1, 1, 2)").await;
    exec_ok(&db, "INSERT INTO edges VALUES (2, 1, 3)").await;
    exec_ok(&db, "INSERT INTO edges VALUES (3, 2, 4)").await;

    let sql = "WITH RECURSIVE reach(id) AS (SELECT id FROM nodes WHERE id = 1 UNION ALL SELECT e.dst FROM edges e JOIN reach ON e.src = reach.id) SELECT id FROM reach";
    let mut rows = query_rows(to_response(db.execute_sql(sql).await));
    rows.sort_by_key(|r| r[0].as_i64().unwrap());
    assert_eq!(
        rows,
        vec![
            vec![json!(1)],
            vec![json!(2)],
            vec![json!(3)],
            vec![json!(4)]
        ],
        "递归部分同时引用基表 edges 与 CTE reach（多源行序不锁定，按行集断言）"
    );

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R5-S4：同一递归 CTE 经派生表 / JOIN 基座 / CTAS / INSERT SELECT / IN 子
/// 查询 / 多定义消费，各通道行集一致。
#[tokio::test]
async fn channels_derived_join_ctas_insert_select_subquery() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_chain(&db).await;
    exec_ok(&db, "CREATE TABLE nodes (id INT PRIMARY KEY)").await;
    for id in 0..=4 {
        exec_ok(&db, &format!("INSERT INTO nodes VALUES ({id})")).await;
    }

    // 直接消费（对照基线）。
    let rows = query_rows(to_response(db.execute_sql(CHAIN_WALK).await));
    assert_eq!(rows, vec![vec![json!(1)], vec![json!(2)], vec![json!(3)]]);

    // 派生表包裹。
    let rows = query_rows(to_response(
        db.execute_sql(
            "WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT dst FROM edges JOIN walk ON src = walk.n) \
             SELECT n FROM (SELECT n FROM walk) d",
        )
        .await,
    ));
    assert_eq!(rows, vec![vec![json!(1)], vec![json!(2)], vec![json!(3)]]);

    // JOIN 基座。
    let rows = query_rows(to_response(
        db.execute_sql(
            "WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT dst FROM edges JOIN walk ON src = walk.n) \
             SELECT e.dst FROM walk JOIN edges e ON walk.n = e.src",
        )
        .await,
    ));
    assert_eq!(
        rows,
        vec![vec![json!(2)], vec![json!(3)]],
        "walk 匹配 src 的边"
    );

    // CTAS 物化。
    exec_ok(
        &db,
        "CREATE TABLE ct AS WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT dst FROM edges JOIN walk ON src = walk.n) SELECT n FROM walk",
    )
    .await;
    let rows = query_rows(to_response(
        db.execute_sql("SELECT n FROM ct ORDER BY n").await,
    ));
    assert_eq!(rows, vec![vec![json!(1)], vec![json!(2)], vec![json!(3)]]);

    // INSERT SELECT。
    exec_ok(&db, "CREATE TABLE ins (n INT)").await;
    exec_ok(
        &db,
        "INSERT INTO ins WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT dst FROM edges JOIN walk ON src = walk.n) SELECT n FROM walk",
    )
    .await;
    let rows = query_rows(to_response(
        db.execute_sql("SELECT n FROM ins ORDER BY n").await,
    ));
    assert_eq!(rows, vec![vec![json!(1)], vec![json!(2)], vec![json!(3)]]);

    // IN 子查询。
    let rows = query_rows(to_response(
        db.execute_sql(
            "WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT dst FROM edges JOIN walk ON src = walk.n) \
             SELECT id FROM nodes WHERE id IN (SELECT n FROM walk) ORDER BY id",
        )
        .await,
    ));
    assert_eq!(rows, vec![vec![json!(1)], vec![json!(2)], vec![json!(3)]]);

    // 多定义嵌入（后定义消费先定义的递归结果）。
    let rows = query_rows(to_response(
        db.execute_sql(
            "WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT dst FROM edges JOIN walk ON src = walk.n), \
             later(m) AS (SELECT n + 10 FROM walk) \
             SELECT m FROM later ORDER BY m",
        )
        .await,
    ));
    assert_eq!(
        rows,
        vec![vec![json!(11)], vec![json!(12)], vec![json!(13)]]
    );

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R6-S6/S7 边界面点名拒绝断言：消息含递归 CTE 名 + SQLSTATE 0A000。
async fn assert_recursive_rejected(db: &Database, sql: &str, cte_name: &str) {
    let (msg, sqlstate) = error_detail(to_response(db.execute_sql(sql).await));
    assert!(
        msg.contains(cte_name),
        "{sql}: 拒绝消息须点名递归 CTE 名 {cte_name:?}: {msg}"
    );
    assert_eq!(
        sqlstate.as_deref(),
        Some("0A000"),
        "{sql}: 边界面拒绝 SQLSTATE SHALL 0A000: {msg}"
    );
}

/// R6-S6：递归部分聚合点名拒绝。
#[tokio::test]
async fn recursive_part_rejections_aggregates() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_chain(&db).await;
    assert_recursive_rejected(
        &db,
        "WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT count(*) FROM walk) SELECT n FROM walk",
        "walk",
    )
    .await;
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R6-S6：递归部分 HAVING 点名拒绝。
#[tokio::test]
async fn recursive_part_rejections_having() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_chain(&db).await;
    assert_recursive_rejected(
        &db,
        "WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT dst, count(*) FROM edges JOIN walk ON src = walk.n GROUP BY dst HAVING count(*) > 1) SELECT n FROM walk",
        "walk",
    )
    .await;
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R6-S6：递归部分 DISTINCT 点名拒绝。
#[tokio::test]
async fn recursive_part_rejections_distinct() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_chain(&db).await;
    assert_recursive_rejected(
        &db,
        "WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT DISTINCT dst FROM edges JOIN walk ON src = walk.n) SELECT n FROM walk",
        "walk",
    )
    .await;
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R6-S6：递归部分窗口函数点名拒绝。
#[tokio::test]
async fn recursive_part_rejections_window() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_chain(&db).await;
    assert_recursive_rejected(
        &db,
        "WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT row_number() OVER (ORDER BY dst) FROM edges JOIN walk ON src = walk.n) SELECT n FROM walk",
        "walk",
    )
    .await;
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R6-S6：递归部分嵌套集合操作点名拒绝（INTERSECT 结合强于 UNION——右臂
/// 自带嵌套集合操作节点）。
#[tokio::test]
async fn recursive_part_rejections_nested_set_operations() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_chain(&db).await;
    assert_recursive_rejected(
        &db,
        "WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT dst FROM edges JOIN walk ON src = walk.n INTERSECT SELECT dst FROM edges) SELECT n FROM walk",
        "walk",
    )
    .await;
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R6-S7：递归部分自引用多次（≠1）点名拒绝。
#[tokio::test]
async fn recursive_part_rejections_self_reference_multiple() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_chain(&db).await;
    assert_recursive_rejected(
        &db,
        "WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT w.n FROM walk w JOIN walk ON w.n = walk.n) SELECT n FROM walk",
        "walk",
    )
    .await;
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R6-S7：自引用进入子查询点名拒绝。
#[tokio::test]
async fn recursive_part_rejections_self_reference_in_subquery() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_chain(&db).await;
    assert_recursive_rejected(
        &db,
        "WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT dst FROM edges WHERE src IN (SELECT n FROM walk)) SELECT n FROM walk",
        "walk",
    )
    .await;
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R6-S7：自引用进入派生表点名拒绝。
#[tokio::test]
async fn recursive_part_rejections_self_reference_in_derived() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_chain(&db).await;
    assert_recursive_rejected(
        &db,
        "WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT n FROM (SELECT n FROM walk) d) SELECT n FROM walk",
        "walk",
    )
    .await;
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R6-S7：定义级 ORDER BY 点名拒绝（遍历控制语义 Non-goal）。
#[tokio::test]
async fn recursive_part_rejections_definition_order_by() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_chain(&db).await;
    assert_recursive_rejected(
        &db,
        "WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT dst FROM edges JOIN walk ON src = walk.n ORDER BY dst) SELECT n FROM walk",
        "walk",
    )
    .await;
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R6-S7：定义级 LIMIT 点名拒绝（SQLite 的限深用法不得无声失效）。
#[tokio::test]
async fn recursive_part_rejections_definition_limit() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_chain(&db).await;
    assert_recursive_rejected(
        &db,
        "WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT dst FROM edges JOIN walk ON src = walk.n LIMIT 5) SELECT n FROM walk",
        "walk",
    )
    .await;
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R6-S7：定义级 OFFSET 点名拒绝（001 Review F4 见证——SKILL.md 拒绝清单
/// 已声明面，测试钉死）。
#[tokio::test]
async fn recursive_part_rejections_definition_offset() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_chain(&db).await;
    assert_recursive_rejected(
        &db,
        "WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT dst FROM edges JOIN walk ON src = walk.n OFFSET 1) SELECT n FROM walk",
        "walk",
    )
    .await;
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R6-S7：定义级 FETCH 点名拒绝（001 Review F4 见证——SKILL.md 拒绝清单
/// 已声明面，测试钉死）。
#[tokio::test]
async fn recursive_part_rejections_definition_fetch() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_chain(&db).await;
    assert_recursive_rejected(
        &db,
        "WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT dst FROM edges JOIN walk ON src = walk.n FETCH FIRST 1 ROWS ONLY) SELECT n FROM walk",
        "walk",
    )
    .await;
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R6-S7：递归体顶层 INTERSECT / EXCEPT 点名拒绝。
#[tokio::test]
async fn recursive_part_rejections_top_level_intersect_except() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_chain(&db).await;
    for op in ["INTERSECT", "EXCEPT"] {
        let sql = format!("WITH RECURSIVE walk(n) AS (SELECT 1 {op} SELECT 2) SELECT n FROM walk");
        assert_recursive_rejected(&db, &sql, "walk").await;
    }
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R6-S7：锚点自引用维持既有拒绝（InvalidQuery `cannot reference itself`）。
#[tokio::test]
async fn recursive_part_rejections_anchor_self_reference() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_chain(&db).await;
    for sql in [
        // 锚点臂自引用（递归路径已判定，锚点构建期 pending 命中）。
        "WITH RECURSIVE walk(n) AS (SELECT n FROM walk UNION ALL SELECT dst FROM edges JOIN walk ON src = walk.n) SELECT n FROM walk",
        // 体为单 Select 的自引用（零右臂自引用 → 既有非递归通道 pending 命中）。
        "WITH RECURSIVE walk(n) AS (SELECT n FROM walk) SELECT n FROM walk",
    ] {
        let (msg, sqlstate) = error_detail(to_response(db.execute_sql(sql).await));
        assert!(
            msg.contains("cannot reference itself"),
            "{sql}: 锚点自引用维持既有消息: {msg}"
        );
        assert!(
            msg.contains("walk"),
            "{sql}: 既有消息点名 CTE 名: {msg}"
        );
        assert_eq!(
            sqlstate.as_deref(),
            Some("58000"),
            "{sql}: 既有 InvalidQuery 分类维持 58000: {msg}"
        );
    }
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R6-S8：子查询内 WITH / WITH RECURSIVE 维持既有拒绝。
#[tokio::test]
async fn with_inside_subquery_still_rejected() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_chain(&db).await;
    for sql in [
        "SELECT src FROM edges WHERE src IN (WITH cte AS (SELECT 1 AS x) SELECT x FROM cte)",
        "SELECT src FROM edges WHERE src IN (WITH RECURSIVE cte AS (SELECT 1 AS x) SELECT x FROM cte)",
    ] {
        let (msg, _) = error_detail(to_response(db.execute_sql(sql).await));
        assert!(
            msg.contains("WITH inside a subquery is not supported"),
            "{sql}: 子查询内 WITH 维持既有拒绝: {msg}"
        );
    }
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R7-S10：`WITH RECURSIVE` 关键字宽容——内容非递归的定义走既有非递归
/// 通道（含右臂零自引用的 UNION 形态）。
#[tokio::test]
async fn recursive_keyword_permissive_nonrecursive_content() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_chain(&db).await;

    // 单定义纯 SELECT。
    let rows = query_rows(to_response(
        db.execute_sql("WITH RECURSIVE t AS (SELECT 1 AS v) SELECT v FROM t")
            .await,
    ));
    assert_eq!(rows, vec![vec![json!(1)]]);

    // 多定义全非递归（后定义消费先定义）。
    let rows = query_rows(to_response(
        db.execute_sql(
            "WITH RECURSIVE a AS (SELECT 1 AS v), b AS (SELECT v + 1 AS w FROM a) SELECT w FROM b",
        )
        .await,
    ));
    assert_eq!(rows, vec![vec![json!(2)]]);

    // UNION 形态但右臂零自引用 → 既有非递归通道。
    let rows = query_rows(to_response(
        db.execute_sql(
            "WITH RECURSIVE t AS (SELECT 1 AS v UNION ALL SELECT 2 AS v) SELECT v FROM t",
        )
        .await,
    ));
    assert_eq!(rows, vec![vec![json!(1)], vec![json!(2)]]);

    // 右臂零自引用、引用真实基表的 UNION 形态（S7「自引用零次」走 S10 成功
    // 通道的见证）。
    let rows = query_rows(to_response(
        db.execute_sql(
            "WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT dst FROM edges) SELECT n FROM walk",
        )
        .await,
    ));
    assert_eq!(rows, vec![vec![json!(1)], vec![json!(2)], vec![json!(3)]]);

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R1-S11：列别名列表生效；别名数 / 步进宽度不符走既有计数不符通道。
#[tokio::test]
async fn column_alias_list_and_defaults() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_chain(&db).await;

    // 别名列表生效：锚点 SELECT 1 无显式列名，输出列取别名 k。
    let rows = query_rows(to_response(
        db.execute_sql(
            "WITH RECURSIVE walk(k) AS (SELECT 1 UNION ALL SELECT dst FROM edges JOIN walk ON src = walk.k) SELECT k FROM walk",
        )
        .await,
    ));
    assert_eq!(rows, vec![vec![json!(1)], vec![json!(2)], vec![json!(3)]]);

    // 别名数 ≠ 锚点输出列数 → 既有计数不符点名拒绝（InvalidQuery）。
    let (msg, sqlstate) = error_detail(to_response(
        db.execute_sql(
            "WITH RECURSIVE walk(a, b) AS (SELECT 1 UNION ALL SELECT dst FROM edges JOIN walk ON src = walk.a) SELECT * FROM walk",
        )
        .await,
    ));
    assert!(
        msg.contains("walk") && msg.contains("column aliases"),
        "计数不符点名拒绝: {msg}"
    );
    assert_eq!(sqlstate.as_deref(), Some("58000"), "既有通道分类: {msg}");

    // 步进输出宽度 ≠ 声明列数 → 计数不符通道同型拒绝。
    let (msg, _) = error_detail(to_response(
        db.execute_sql(
            "WITH RECURSIVE walk(n) AS (SELECT 1 UNION ALL SELECT dst, src FROM edges JOIN walk ON src = walk.n) SELECT n FROM walk",
        )
        .await,
    ));
    assert!(msg.contains("walk"), "步进宽度不符点名 CTE 名: {msg}");

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}

/// R1-S12：空锚点 → 0 行、零次迭代。
#[tokio::test]
async fn empty_anchor_zero_rows() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    seed_chain(&db).await;

    let rows = query_rows(to_response(
        db.execute_sql(
            "WITH RECURSIVE walk(n) AS (SELECT src FROM edges WHERE src = 99 UNION ALL SELECT dst FROM edges JOIN walk ON src = walk.n) SELECT n FROM walk",
        )
        .await,
    ));
    assert_eq!(rows, Vec::<Vec<serde_json::Value>>::new(), "空锚点零迭代");

    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
}
