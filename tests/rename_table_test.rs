//! Integration tests for MS65 Iteration 002: `ALTER TABLE … RENAME TO`
//! （change 2026-12-05-ms65-table-definition-evolution R9–R11 / S18–S24）。
//!
//! Scenario mapping (requirement → scenario → test):
//!   R9-S18 rename 成功零数据搬移 + 新名全语义 + 旧名 42P01
//!                                          alter_rename_table_switches_names_zero_data_movement
//!   R9-S19 目标冲突两道拒绝 + 同名 no-op     rename_conflicts_and_noop
//!   R9-S19 附加库限定目标计划期点名拒绝      cli: rename_into_attached_qualified_target_rejected
//!   R10-S20 视图定义同步                    rename_updates_views_checks_and_child_fk
//!   R10-S21 CHECK 限定引用同步              rename_updates_views_checks_and_child_fk
//!   R10-S22 子表 FK 父名同步                rename_updates_views_checks_and_child_fk
//!   R11-S23 崩溃两态恰有一个名字            rename_crash_boundary_leaves_exactly_one_name
//!   R11-S24 关闭重开/渲染/restore            （S18/S20 用例内承载）
//!   R11-S23-补充 pending 名守卫三入口+checkpoint 释放
//!                                          rename_pending_name_guard_blocks_reuse_until_checkpoint
//!   R11-S23-补充 跨重开守卫连续性+崩溃角落  rename_guard_survives_crash_reopen_until_checkpoint

#![cfg(feature = "network")]
use rtsql::database::Database;
use rtsql::network::protocol::{to_response, Response};
use std::path::PathBuf;
use tempfile::{tempdir, TempDir};

fn db_path(dir: &TempDir) -> PathBuf {
    dir.path().join("test")
}

async fn open_db() -> (Database, TempDir) {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();
    (db, dir)
}

async fn exec_ok(db: &Database, sql: &str, what: &str) {
    let resp = to_response(db.execute_sql(sql).await);
    assert!(
        !matches!(resp, Response::Error { .. }),
        "{what} failed: {sql:?} -> {resp:?}"
    );
}

async fn query_rows(db: &Database, sql: &str, what: &str) -> Vec<Vec<serde_json::Value>> {
    match to_response(db.execute_sql(sql).await) {
        Response::QueryResult { rows } => rows,
        other => panic!("{what}: expected QueryResult, got {other:?}"),
    }
}

fn expect_error(resp: Response, what: &str, needle: &str) {
    match resp {
        Response::Error { message, .. } => assert!(
            message.contains(needle),
            "{what}: error must name {needle:?}, got: {message}"
        ),
        other => panic!("{what}: expected Error naming {needle:?}, got {other:?}"),
    }
}

/// 旧名任何语句 42P01 面（register_table 计划通道自然拒绝）。
async fn expect_table_not_found(db: &Database, sql: &str, what: &str, table: &str) {
    let resp = to_response(db.execute_sql(sql).await);
    match resp {
        Response::Error { message, sqlstate } => {
            assert!(
                message.contains("not found") && message.contains(table),
                "{what}: error must name missing table {table:?}, got: {message}"
            );
            assert_eq!(
                sqlstate.as_deref(),
                Some("42P01"),
                "{what}: expected SQLSTATE 42P01, got: {message}"
            );
        }
        other => panic!("{what}: expected Error, got {other:?}"),
    }
}

// ===========================================================================
// R9/S18：rename 成功零数据搬移、新名全语义、旧名 42P01
// ===========================================================================

/// S18：rename 成功——零数据搬移（行数行内容不变）、新名全语义（PK/唯一/
/// 二级索引查询与写入不变）、旧名 42P01、`dump` 渲染新名、关闭重开保持。
#[tokio::test]
async fn alter_rename_table_switches_names_zero_data_movement() {
    let (db, _dir) = open_db().await;
    exec_ok(
        &db,
        "CREATE TABLE t (id INT PRIMARY KEY, u INT UNIQUE, v INT)",
        "create t",
    )
    .await;
    exec_ok(&db, "CREATE INDEX idx_v ON t (v)", "create index").await;
    for (id, u, v) in [(1, 10, 100), (2, 20, 200), (3, 30, 300)] {
        exec_ok(
            &db,
            &format!("INSERT INTO t VALUES ({id}, {u}, {v})"),
            "insert",
        )
        .await;
    }

    exec_ok(&db, "ALTER TABLE t RENAME TO t2", "rename").await;

    // 零数据搬移见证：行数与行内容不变（经新名）。
    let rows = query_rows(&db, "SELECT id, u, v FROM t2 ORDER BY id", "select new").await;
    assert_eq!(
        rows,
        vec![
            vec![serde_json::json!(1), serde_json::json!(10), serde_json::json!(100)],
            vec![serde_json::json!(2), serde_json::json!(20), serde_json::json!(200)],
            vec![serde_json::json!(3), serde_json::json!(30), serde_json::json!(300)],
        ],
        "renamed table must keep every row byte-for-byte"
    );

    // 新名写入全语义：普通 INSERT；二级索引查询；PK 重复拒绝；UNIQUE 重复拒绝。
    exec_ok(&db, "INSERT INTO t2 VALUES (4, 40, 400)", "insert new").await;
    let rows = query_rows(&db, "SELECT id FROM t2 WHERE v = 400", "index query").await;
    assert_eq!(rows, vec![vec![serde_json::json!(4)]]);
    expect_error(
        to_response(db.execute_sql("INSERT INTO t2 VALUES (1, 99, 999)").await),
        "pk duplicate via new name",
        "Duplicate key",
    );
    expect_error(
        to_response(db.execute_sql("INSERT INTO t2 VALUES (5, 10, 5)").await),
        "unique duplicate via new name",
        "Duplicate key",
    );

    // 旧名任何语句 42P01 面。
    expect_table_not_found(&db, "SELECT * FROM t", "select old", "t").await;
    expect_table_not_found(&db, "INSERT INTO t VALUES (9, 90, 900)", "insert old", "t").await;

    // dump 渲染新名（catalog 行已改自动生效）。
    let dump = db.dump_sql().await.expect("dump_sql failed");
    assert!(
        dump.sql.contains("CREATE TABLE \"t2\""),
        "dump must render the new table name: {:?}",
        dump.sql
    );
    assert!(
        !dump.sql.contains("CREATE TABLE \"t\""),
        "dump must not render the old table name: {:?}",
        dump.sql
    );

    // 关闭重开保持（T10 意图接入前的重开保持由 catalog 行提交点承载）。
    // catalog_durability_test.rs 先例：close(&self) 不释放 advisory 锁，
    // 显式 drop 后方可重开。
    db.close().await.unwrap();
    drop(db);
    let db2 = Database::open(&db_path(&_dir)).await.unwrap();
    let rows = query_rows(&db2, "SELECT COUNT(*) FROM t2", "reopen count").await;
    assert_eq!(rows, vec![vec![serde_json::json!(4)]]);
    expect_table_not_found(&db2, "SELECT * FROM t", "reopen old name", "t").await;
    db2.close().await.unwrap();
}

// ===========================================================================
// R9/S19：冲突两道拒绝 + 同名 no-op
// ===========================================================================

/// S19：目标名与基表/视图冲突 → 计划期点名拒绝零副作用；同名 no-op 成功
/// （零目录触碰，语义保持）；目标缺失 42P01 不变。
#[tokio::test]
async fn rename_conflicts_and_noop() {
    let (db, _dir) = open_db().await;
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)", "create t").await;
    exec_ok(&db, "CREATE TABLE other (id INT PRIMARY KEY)", "create other").await;
    exec_ok(&db, "INSERT INTO t VALUES (1, 10)", "insert").await;
    exec_ok(&db, "CREATE VIEW vw AS SELECT id, v FROM t", "create view").await;

    // 目标与基表冲突：计划期点名拒绝，零副作用（t 照常可用）。
    expect_error(
        to_response(db.execute_sql("ALTER TABLE t RENAME TO other").await),
        "conflict with base table",
        "already exists",
    );
    let rows = query_rows(&db, "SELECT COUNT(*) FROM t", "t intact").await;
    assert_eq!(rows, vec![vec![serde_json::json!(1)]]);
    let rows = query_rows(&db, "SELECT COUNT(*) FROM other", "other intact").await;
    assert_eq!(rows, vec![vec![serde_json::json!(0)]]);

    // 目标与视图冲突（名称空间共享 A8）。
    expect_error(
        to_response(db.execute_sql("ALTER TABLE t RENAME TO vw").await),
        "conflict with view",
        "already exists",
    );
    let rows = query_rows(&db, "SELECT COUNT(*) FROM vw", "view intact").await;
    assert_eq!(rows, vec![vec![serde_json::json!(1)]]);

    // 同名 no-op：成功返回，零目录触碰（数据与 schema 语义保持）。
    exec_ok(&db, "ALTER TABLE t RENAME TO t", "self rename noop").await;
    let rows = query_rows(&db, "SELECT id, v FROM t", "noop select").await;
    assert_eq!(rows, vec![vec![serde_json::json!(1), serde_json::json!(10)]]);
    let dump = db.dump_sql().await.expect("dump_sql failed");
    assert!(
        dump.sql.contains("CREATE TABLE \"t\""),
        "noop must keep the table under its own name: {:?}",
        dump.sql
    );

    // 旧表缺失拒绝面不变（42P01）。
    expect_table_not_found(&db, "ALTER TABLE missing RENAME TO x", "missing old", "missing").await;
    db.close().await.unwrap();
}

// ===========================================================================
// R10/S20–S22：引用同步三面（视图定义、CHECK 限定引用、子表 FK 父名）
// ===========================================================================

/// S20/S21/S22：rename 后引用面照常工作——视图定义同步（查询 + 文本 + 重开；
/// 不引用旧名的视图字节不变）、CHECK 限定引用同步（约束仍生效 23514 + 不引
/// 用旧名的 CHECK 字节不变）、子表 FK 父名同步（INSERT 引用存在成功 / 违反
/// 23503 / RESTRICT 拒绝 / CASCADE 处置）、dump 渲染新名与更新后文本。
#[tokio::test]
async fn rename_updates_views_checks_and_child_fk() {
    let (db, _dir) = open_db().await;
    // 父表 t：CHECK 一条含限定引用（t.v > 0），一条不含（裸列，字节不变）。
    exec_ok(
        &db,
        "CREATE TABLE t (id INT PRIMARY KEY, v INT)",
        "create parent",
    )
    .await;
    exec_ok(
        &db,
        "ALTER TABLE t ADD CONSTRAINT pos CHECK (t.v > 0)",
        "add qualified check",
    )
    .await;
    exec_ok(
        &db,
        "ALTER TABLE t ADD CONSTRAINT nonneg CHECK (id >= 0)",
        "add bare check",
    )
    .await;
    for (id, v) in [(1, 10), (2, 20)] {
        exec_ok(&db, &format!("INSERT INTO t VALUES ({id}, {v})"), "insert").await;
    }
    // 无关表（视图字节不变断言的引用目标）。
    exec_ok(&db, "CREATE TABLE other (id INT PRIMARY KEY)", "create other").await;
    exec_ok(&db, "INSERT INTO other VALUES (7)", "insert other").await;
    // 视图两个：v1 引用旧名（同步面），v2 不引用（字节不变面）。
    exec_ok(&db, "CREATE VIEW v1 AS SELECT id, v FROM t WHERE v > 5", "create v1").await;
    exec_ok(&db, "CREATE VIEW v2 AS SELECT id FROM other", "create v2").await;
    let v2_sql_before = db.views.read().await.get("v2").unwrap().sql.clone();
    // 子表两个：c_cascade（CASCADE 处置面）、c_restrict（RESTRICT 拒绝面）。
    exec_ok(
        &db,
        "CREATE TABLE c_cascade (id INT PRIMARY KEY, pid INT REFERENCES t(id) ON DELETE CASCADE)",
        "create cascade child",
    )
    .await;
    exec_ok(
        &db,
        "CREATE TABLE c_restrict (id INT PRIMARY KEY, pid INT REFERENCES t(id) ON DELETE RESTRICT)",
        "create restrict child",
    )
    .await;
    exec_ok(&db, "INSERT INTO c_cascade VALUES (1, 1)", "insert cascade child").await;
    exec_ok(&db, "INSERT INTO c_restrict VALUES (1, 1)", "insert restrict child").await;

    exec_ok(&db, "ALTER TABLE t RENAME TO t2", "rename").await;

    // S20 视图定义同步：查询走新名 + 内存定义文本已新名。
    let rows = query_rows(&db, "SELECT id, v FROM v1 ORDER BY id", "view via new name").await;
    assert_eq!(
        rows,
        vec![
            vec![serde_json::json!(1), serde_json::json!(10)],
            vec![serde_json::json!(2), serde_json::json!(20)],
        ],
        "view must keep working through the renamed table"
    );
    {
        let views = db.views.read().await;
        let v1_sql = &views.get("v1").unwrap().sql;
        assert!(
            v1_sql.contains("t2") && !v1_sql.contains(" t ") && !v1_sql.contains("FROM t "),
            "v1 definition must reference the new name: {v1_sql:?}"
        );
        // 不引用旧名的视图字节不变。
        assert_eq!(
            &views.get("v2").unwrap().sql,
            &v2_sql_before,
            "v2 definition bytes must be unchanged"
        );
    }

    // S21 CHECK 限定引用同步：约束仍生效（违反写 23514 点名约束）。
    expect_check_violation_named(
        &db,
        "INSERT INTO t2 VALUES (3, -5)",
        "qualified check still enforced",
        "pos",
    )
    .await;
    expect_check_violation_named(
        &db,
        "INSERT INTO t2 VALUES (-3, 5)",
        "bare check still enforced",
        "nonneg",
    )
    .await;
    // dump 渲染更新后的 CHECK 文本（限定引用已新名；裸列文本不变）。
    let dump = db.dump_sql().await.expect("dump_sql failed");
    assert!(
        dump.sql.contains("CONSTRAINT \"pos\" CHECK (t2.v > 0)"),
        "dump must render the rewritten qualified check: {:?}",
        dump.sql
    );
    assert!(
        dump.sql.contains("CONSTRAINT \"nonneg\" CHECK (id >= 0)"),
        "dump must keep the bare check text unchanged: {:?}",
        dump.sql
    );

    // S22 子表 FK 父名同步：门照常工作。
    // 引用存在 → 成功；引用不存在 → 23503（父解析走新名）。
    exec_ok(&db, "INSERT INTO c_cascade VALUES (2, 2)", "fk satisfied via new name").await;
    expect_fk_violation(
        &db,
        "INSERT INTO c_cascade VALUES (3, 99)",
        "fk violated via new name",
    )
    .await;
    // RESTRICT 拒绝（23503 零副作用）。
    expect_fk_violation(
        &db,
        "DELETE FROM t2 WHERE id = 1",
        "restrict rejects parent delete via new name",
    )
    .await;
    // CASCADE 处置照常：删 t2 id=2 → c_cascade pid=2 的行同步删除。
    exec_ok(&db, "DELETE FROM t2 WHERE id = 2", "cascade parent delete").await;
    let rows = query_rows(&db, "SELECT COUNT(*) FROM c_cascade", "cascade disposed").await;
    assert_eq!(
        rows,
        vec![vec![serde_json::json!(1)]],
        "CASCADE must have removed the child row referencing id=2"
    );

    // 子表目录尾段新名：dump 渲染 REFERENCES "t2"。
    let dump = db.dump_sql().await.expect("dump_sql failed");
    assert!(
        dump.sql.contains("REFERENCES \"t2\""),
        "dump must render the rewritten FK parent: {:?}",
        dump.sql
    );

    // 关闭重开：视图文本与 CHECK/FK 同步面持久。
    db.close().await.unwrap();
    drop(db);
    let db2 = Database::open(&db_path(&_dir)).await.unwrap();
    {
        let views = db2.views.read().await;
        assert!(
            views.get("v1").unwrap().sql.contains("t2"),
            "view text must survive reopen: {:?}",
            views.get("v1").unwrap().sql
        );
    }
    // CASCADE 处置后 t2 只剩 id=1——视图经重开仍返回该行。
    let rows = query_rows(&db2, "SELECT id, v FROM v1 ORDER BY id", "reopen view").await;
    assert_eq!(
        rows,
        vec![vec![serde_json::json!(1), serde_json::json!(10)]]
    );
    expect_check_violation_named(
        &db2,
        "INSERT INTO t2 VALUES (9, -1)",
        "reopen qualified check",
        "pos",
    )
    .await;
    expect_fk_violation(
        &db2,
        "INSERT INTO c_cascade VALUES (9, 99)",
        "reopen fk gate",
    )
    .await;
    db2.close().await.unwrap();
}

/// CHECK 违反断言：错误点名约束、SQLSTATE 23514。
async fn expect_check_violation_named(db: &Database, sql: &str, what: &str, constraint: &str) {
    let resp = to_response(db.execute_sql(sql).await);
    match resp {
        Response::Error { message, sqlstate } => {
            assert!(
                message.contains(constraint),
                "{what}: error must name constraint {constraint:?}, got: {message}"
            );
            assert_eq!(
                sqlstate.as_deref(),
                Some("23514"),
                "{what}: expected SQLSTATE 23514, got: {message}"
            );
        }
        other => panic!("{what}: expected Error, got {other:?}"),
    }
}

/// FK 违反断言：SQLSTATE 23503。
async fn expect_fk_violation(db: &Database, sql: &str, what: &str) {
    let resp = to_response(db.execute_sql(sql).await);
    match resp {
        Response::Error { message, sqlstate } => {
            assert_eq!(
                sqlstate.as_deref(),
                Some("23503"),
                "{what}: expected SQLSTATE 23503, got: {message}"
            );
        }
        other => panic!("{what}: expected Error, got {other:?}"),
    }
}

// ===========================================================================
// R11/S23–S24：崩溃边界两态、恢复收敛、checkpoint 门控
// ===========================================================================

/// 崩溃模拟：WAL shutdown（缓冲记录落盘）后 drop（不 close，脏页丢失）→
/// 重开走恢复（ddl_crash_recovery_test.rs 先例同型）。
async fn crash(db: Database) {
    db.wal_buffer.as_ref().unwrap().shutdown().await;
    drop(db);
}

/// S23 态 A（表行提交点前中断）：意图窗口布防后 rename 停在「意图已持久、
/// 目录改写未开始」，语句被放弃（接收端关闭）后按崩溃语义丢弃进程现场 →
/// 重开：旧名在且全语义，新名不存在——恰有一个名字（提交点未达的意图随
/// 事务未决自然失效，不发布）。重试打开 = 与内层目录写任务收尾（放弃路径
/// 补偿 + advisory 锁释放）的确定性同步信号。
#[tokio::test]
async fn rename_crash_before_commit_point_keeps_old_name() {
    let (db, dir) = open_db().await;
    let path = db_path(&dir);
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)", "create t").await;
    exec_ok(&db, "INSERT INTO t VALUES (1, 10)", "insert").await;

    let gate = rtsql::executor::ddl_commit_window::arm_rename_intent_window(&path);
    let rename_task = tokio::spawn({
        let db = db.clone();
        async move { db.execute_sql("ALTER TABLE t RENAME TO t2").await }
    });
    // 等语句真实停在意图窗口内（可观察锚点）。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !gate.reached() {
        assert!(
            std::time::Instant::now() < deadline,
            "rename statement never reached the intent window"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    // 放弃语句（语句 future 析构 ⇒ 结果接收端关闭——目录写任务的放弃路径
    // 由既有纪律承载）。
    rename_task.abort();
    let _ = rename_task.await;
    // 崩溃：WAL（含意图与已提交插入）落盘，脏页丢失。
    crash(db).await;
    // 放行窗口：内层任务走放弃路径收尾（补偿 + Arc 释放），释放 advisory
    // 锁——重试打开首次成功即为恢复运行现场。
    gate.release();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let db2 = loop {
        assert!(
            std::time::Instant::now() < deadline,
            "reopen never succeeded (inner catalog task did not release the lock)"
        );
        match Database::open(&path).await {
            Ok(db2) => break db2,
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
        }
    };

    // 旧名在且全语义。
    let rows = query_rows(&db2, "SELECT id, v FROM t", "old name intact").await;
    assert_eq!(rows, vec![vec![serde_json::json!(1), serde_json::json!(10)]]);
    // 新名不存在——恰有一个名字。
    expect_table_not_found(&db2, "SELECT * FROM t2", "new name absent", "t2").await;
    db2.close().await.unwrap();
}

/// S23 态 B（提交点后中断）：rename 语句完成（意图 + CommitTxn 已随 WAL
/// 落盘），六步目录改写仅存脏页——崩溃后重开：恢复按已提交意图幂等收敛
/// （目录重做改名 + 引用面同步 + redo 名翻译），恰有一个名字且全语义。
#[tokio::test]
async fn rename_crash_after_commit_point_converges_to_new_name() {
    let (db, dir) = open_db().await;
    let path = db_path(&dir);
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)", "create t").await;
    // 引用面：CHECK（限定引用）。ADD CONSTRAINT 的目录写无语句级刷盘（
    // Iter000 交付面：约束节持久依赖 close/checkpoint）——先干净重开落盘，
    // 再让崩溃窗口只覆盖 rename 自身的目录改写。
    exec_ok(&db, "ALTER TABLE t ADD CONSTRAINT pos CHECK (t.v > 0)", "add check").await;
    db.close().await.unwrap();
    drop(db);
    let db = Database::open(&path).await.unwrap();
    // 改名前提交的插入——重放记录携带旧名，收敛 + 名翻译后必须落在 t2。
    exec_ok(&db, "INSERT INTO t VALUES (1, 10)", "insert 1").await;
    exec_ok(&db, "INSERT INTO t VALUES (2, 20)", "insert 2").await;
    // 视图（insert_table 通道语句级刷盘，崩溃面安全）。
    exec_ok(&db, "CREATE VIEW v AS SELECT id, v FROM t WHERE v > 5", "create view").await;

    exec_ok(&db, "ALTER TABLE t RENAME TO t2", "rename completes").await;
    // 崩溃：WAL（含已提交意图）落盘，六步目录改写的脏页全部丢失。
    crash(db).await;

    let db2 = Database::open(&path).await.unwrap();
    // 新名在且全语义（改名前提交的行经收敛 + redo 名翻译落位）。
    let rows = query_rows(&db2, "SELECT id, v FROM t2 ORDER BY id", "new name rows").await;
    assert_eq!(
        rows,
        vec![
            vec![serde_json::json!(1), serde_json::json!(10)],
            vec![serde_json::json!(2), serde_json::json!(20)],
        ],
        "committed rows must land under the converged new name"
    );
    // 旧名不存在——恰有一个名字。
    expect_table_not_found(&db2, "SELECT * FROM t", "old name absent", "t").await;
    // 引用面随收敛同步：视图查询走新名、CHECK 仍生效。
    let rows = query_rows(&db2, "SELECT id FROM v ORDER BY id", "view via converged name").await;
    assert_eq!(rows.len(), 2);
    expect_check_violation_named(
        &db2,
        "INSERT INTO t2 VALUES (3, -1)",
        "check enforced after convergence",
        "pos",
    )
    .await;
    // 视图定义文本已新名（收敛后的 catalog 行）。
    assert!(
        db2.views.read().await.get("v").unwrap().sql.contains("t2"),
        "view definition must reference the converged name after recovery"
    );
    db2.close().await.unwrap();
}

// ===========================================================================
// D18 rework（T10-R1/R2/R3/R4）：pending 改名名守卫——同名重建角落
// ===========================================================================

/// 已提交改名意图存续期内（checkpoint 截断前），旧名不可被 CREATE TABLE /
/// CREATE VIEW / RENAME TO 复用——三入口诚实化拒绝（错误点名 pending 状态）
/// 零副作用（t2 照常可用）；显式 checkpoint 收敛撤回登记后名字释放、同名
/// 重建放行且数据完好（GREEN ①②）。
#[tokio::test]
async fn rename_pending_name_guard_blocks_reuse_until_checkpoint() {
    let (db, _dir) = open_db().await;
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)", "create t").await;
    exec_ok(&db, "INSERT INTO t VALUES (1, 10)", "insert").await;
    exec_ok(&db, "ALTER TABLE t RENAME TO t2", "rename").await;

    // ① 建表入口拒绝：错误点名 pending 状态；零副作用——t 未被建出（仍
    // 42P01 缺席），t2 照常可用。
    expect_error(
        to_response(db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY)").await),
        "create table pending name",
        "awaiting rename convergence",
    );
    expect_table_not_found(&db, "SELECT * FROM t", "t absent after guard", "t").await;
    let rows = query_rows(&db, "SELECT COUNT(*) FROM t2", "t2 intact after table guard").await;
    assert_eq!(rows, vec![vec![serde_json::json!(1)]]);

    // ① 视图入口拒绝（A8 名称空间共享）：零副作用。
    expect_error(
        to_response(db.execute_sql("CREATE VIEW t AS SELECT id FROM t2").await),
        "create view pending name",
        "awaiting rename convergence",
    );
    let rows = query_rows(&db, "SELECT COUNT(*) FROM t2", "t2 intact after view guard").await;
    assert_eq!(rows, vec![vec![serde_json::json!(1)]]);

    // ① RENAME 目标入口拒绝：目标名命中 pending 旧名集合；零副作用。
    expect_error(
        to_response(db.execute_sql("ALTER TABLE t2 RENAME TO t").await),
        "rename target pending name",
        "awaiting rename convergence",
    );
    let rows = query_rows(&db, "SELECT id, v FROM t2", "t2 rows after rename guard").await;
    assert_eq!(rows, vec![vec![serde_json::json!(1), serde_json::json!(10)]]);

    // ② 显式 checkpoint：收敛撤回登记，名字释放、同名重建放行且数据完好。
    db.checkpoint().await.expect("checkpoint failed");
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY)", "rebuild after checkpoint").await;
    let rows = query_rows(&db, "SELECT id, v FROM t2", "t2 rows after rebuild").await;
    assert_eq!(rows, vec![vec![serde_json::json!(1), serde_json::json!(10)]]);
    let rows = query_rows(&db, "SELECT COUNT(*) FROM t", "rebuilt t empty").await;
    assert_eq!(rows, vec![vec![serde_json::json!(0)]]);
    db.close().await.unwrap();
}

/// 跨重开守卫连续性（T10-R3）+ 崩溃角落（GREEN ③）：rename → 崩溃 → 重开
/// （恢复 Step 1.5b 收敛后重登记，守卫经新会话登记继续生效）→ 同名重建
/// 拒绝、t2 全语义（写入照常）→ 再崩溃 → 再重开仍全语义；checkpoint 后
/// 名字释放、重建放行且重开保持。
#[tokio::test]
async fn rename_guard_survives_crash_reopen_until_checkpoint() {
    let (db, dir) = open_db().await;
    let path = db_path(&dir);
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)", "create t").await;
    exec_ok(&db, "INSERT INTO t VALUES (1, 10)", "insert").await;
    exec_ok(&db, "ALTER TABLE t RENAME TO t2", "rename").await;
    crash(db).await;

    // 重开：恢复收敛 → t2 全语义、t 缺席（S23 态 B 语义）。
    let db2 = Database::open(&path).await.unwrap();
    let rows = query_rows(&db2, "SELECT id, v FROM t2", "converged rows").await;
    assert_eq!(rows, vec![vec![serde_json::json!(1), serde_json::json!(10)]]);
    expect_table_not_found(&db2, "SELECT * FROM t", "old name absent", "t").await;

    // T10-R3：重登记让守卫跨重开继续生效——同名重建拒绝、零副作用。
    expect_error(
        to_response(db2.execute_sql("CREATE TABLE t (id INT PRIMARY KEY)").await),
        "create pending name after reopen",
        "awaiting rename convergence",
    );
    let rows = query_rows(&db2, "SELECT COUNT(*) FROM t2", "t2 intact after reopen guard").await;
    assert_eq!(rows, vec![vec![serde_json::json!(1)]]);
    // t2 全语义：写入照常。
    exec_ok(&db2, "INSERT INTO t2 VALUES (2, 20)", "insert via t2").await;

    // 再崩溃 → 再重开仍全语义（收敛幂等：目录已新名零写确认）。
    crash(db2).await;
    let db3 = Database::open(&path).await.unwrap();
    let rows = query_rows(&db3, "SELECT id, v FROM t2 ORDER BY id", "second reopen rows").await;
    assert_eq!(
        rows,
        vec![
            vec![serde_json::json!(1), serde_json::json!(10)],
            vec![serde_json::json!(2), serde_json::json!(20)],
        ]
    );
    expect_table_not_found(&db3, "SELECT * FROM t", "second reopen old absent", "t").await;

    // checkpoint 后名字释放、同名重建放行且重开保持。
    db3.checkpoint().await.expect("checkpoint failed");
    exec_ok(&db3, "CREATE TABLE t (id INT PRIMARY KEY)", "rebuild after checkpoint").await;
    db3.close().await.unwrap();
    drop(db3);
    let db4 = Database::open(&path).await.unwrap();
    let rows = query_rows(&db4, "SELECT id, v FROM t2 ORDER BY id", "final t2 rows").await;
    assert_eq!(
        rows,
        vec![
            vec![serde_json::json!(1), serde_json::json!(10)],
            vec![serde_json::json!(2), serde_json::json!(20)],
        ]
    );
    let rows = query_rows(&db4, "SELECT COUNT(*) FROM t", "final rebuilt t").await;
    assert_eq!(rows, vec![vec![serde_json::json!(0)]]);
    db4.close().await.unwrap();
}

/// S24：checkpoint 门控——rename 后显式 checkpoint 在截断 WAL 前收敛（登记
/// 的「已提交未收敛」意图零写确认 + 目录刷盘），重开改名保持；dump → restore
/// 往返不受意图记录影响（意图只活在 WAL，restore 重放 DDL）。
#[tokio::test]
async fn rename_persists_through_checkpoint_and_restore() {
    let (db, dir) = open_db().await;
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)", "create t").await;
    exec_ok(&db, "INSERT INTO t VALUES (1, 10)", "insert").await;
    exec_ok(&db, "ALTER TABLE t RENAME TO t2", "rename").await;

    // 显式 checkpoint：收敛 + 截断 WAL（意图消失后改名必须仍在——目录已刷盘）。
    db.checkpoint().await.expect("checkpoint failed");

    db.close().await.unwrap();
    drop(db);
    let db2 = Database::open(&db_path(&dir)).await.unwrap();
    let rows = query_rows(&db2, "SELECT id, v FROM t2", "post-checkpoint query").await;
    assert_eq!(rows, vec![vec![serde_json::json!(1), serde_json::json!(10)]]);
    expect_table_not_found(&db2, "SELECT * FROM t", "post-checkpoint old name", "t").await;

    // dump → restore 往返：新名 + 行内容保持（restore 重放 DDL 不依赖意图）。
    let dump = db2.dump_sql().await.expect("dump_sql failed");
    let target_dir = tempdir().unwrap();
    let target = Database::open(&target_dir.path().join("restore")).await.unwrap();
    target.restore_sql(&dump.sql).await.expect("restore failed");
    let rows = query_rows(&target, "SELECT id, v FROM t2", "restored query").await;
    assert_eq!(rows, vec![vec![serde_json::json!(1), serde_json::json!(10)]]);
    let dump2 = target.dump_sql().await.expect("second dump failed");
    assert!(
        dump2.sql.contains("CREATE TABLE \"t2\""),
        "restored dump must render the new name: {:?}",
        dump2.sql
    );
    target.close().await.unwrap();
    db2.close().await.unwrap();
}

// ===========================================================================
// CLI 真二进制端到端（R9/S19 附加库限定目标拒绝；依赖 `cli` feature）
// ===========================================================================

#[cfg(feature = "cli")]
mod cli {
    use super::*;
    use std::io::Read;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    struct CliOutput {
        code: Option<i32>,
        stdout: String,
        stderr: String,
    }

    /// 运行 rtsql 二进制并等待退出；60s 未退出则 kill 并 panic（one-shot CLI
    /// 必须终止）。
    fn run_cli(dir: &Path, args: &[&str]) -> CliOutput {
        let mut child = Command::new(env!("CARGO_BIN_EXE_rtsql"))
            .args(args)
            .current_dir(dir)
            .env("RTSQL_HOME", dir)
            .env_remove("RTSQL_BUSY_TIMEOUT")
            .env_remove("RTSQL_WAL_CHECKPOINT_BYTES")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn rtsql binary");
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            match child.try_wait().expect("poll rtsql status") {
                Some(status) => {
                    let mut stdout = String::new();
                    let mut stderr = String::new();
                    child
                        .stdout
                        .take()
                        .unwrap()
                        .read_to_string(&mut stdout)
                        .unwrap();
                    child
                        .stderr
                        .take()
                        .unwrap()
                        .read_to_string(&mut stderr)
                        .unwrap();
                    return CliOutput {
                        code: status.code(),
                        stdout,
                        stderr,
                    };
                }
                None => {
                    if Instant::now() > deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        panic!("rtsql did not exit within 60s (one-shot CLI must terminate)");
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
    }

    /// S19：附加库限定目标计划期点名拒绝（附加库一期只读，A8 名称空间）——
    /// `ALTER TABLE t RENAME TO o.t2` 拒绝零副作用：t 仍在、other 仍是原表。
    #[test]
    fn rename_into_attached_qualified_target_rejected() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("db")).unwrap();

        for name in ["app", "other"] {
            let out = run_cli(dir.path(), &["new", name]);
            assert_eq!(out.code, Some(0), "new {name} failed: {}", out.stderr);
        }
        let out = run_cli(
            dir.path(),
            &["app", "CREATE TABLE t (id INT PRIMARY KEY, v INT); INSERT INTO t VALUES (1, 10)"],
        );
        assert_eq!(out.code, Some(0), "seed app failed: {}", out.stderr);
        let out = run_cli(
            dir.path(),
            &["other", "CREATE TABLE u (id INT PRIMARY KEY); INSERT INTO u VALUES (9)"],
        );
        assert_eq!(out.code, Some(0), "seed other failed: {}", out.stderr);

        let out = run_cli(
            dir.path(),
            &["app", "ATTACH 'other' AS o; ALTER TABLE t RENAME TO o.t2"],
        );
        assert_eq!(
            out.code,
            Some(3),
            "attached-qualified rename target must fail: {:?}",
            out.stdout
        );
        assert!(
            out.stderr.contains("attached databases are read-only"),
            "stderr must name the attached-write rejection: {:?}",
            out.stderr
        );

        // 零副作用：t 仍在（后续调用可查），other 未被触碰。
        let out = run_cli(dir.path(), &["app", "SELECT COUNT(*) FROM t"]);
        assert_eq!(out.code, Some(0), "t must be intact: {}", out.stderr);
        assert!(
            out.stdout.contains(r#""rows":[[1]]"#),
            "t must keep its row: {:?}",
            out.stdout
        );
        let out = run_cli(dir.path(), &["other", "SELECT COUNT(*) FROM u"]);
        assert_eq!(out.code, Some(0), "other must be intact: {}", out.stderr);
    }

    /// T10 真实 CLI 端到端：`rtsql new` → 建表插行 → `ALTER TABLE … RENAME
    /// TO` → 旧名查询报错（42P01 面）→ 新名查询行数不变 → `rtsql schema`
    /// 渲染新名 → 关闭重开保持（one-shot 调用天然跨越 close/reopen）。
    #[test]
    fn cli_rename_end_to_end() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("db")).unwrap();

        let out = run_cli(dir.path(), &["new", "app"]);
        assert_eq!(out.code, Some(0), "rtsql new failed: {}", out.stderr);

        let out = run_cli(
            dir.path(),
            &["app", "CREATE TABLE t (id INT PRIMARY KEY, v INT); INSERT INTO t VALUES (1, 10); INSERT INTO t VALUES (2, 20)"],
        );
        assert_eq!(out.code, Some(0), "seed failed: {}", out.stderr);

        let out = run_cli(dir.path(), &["app", "ALTER TABLE t RENAME TO t2"]);
        assert_eq!(out.code, Some(0), "rename failed: {}", out.stderr);

        // 旧名查询报错（42P01 面）；exit 3。
        let out = run_cli(dir.path(), &["app", "SELECT * FROM t"]);
        assert_eq!(out.code, Some(3), "old-name query must fail: {:?}", out.stdout);
        assert!(
            out.stderr.contains("not found") && out.stderr.contains("t'"),
            "stderr must name the missing old table: {:?}",
            out.stderr
        );

        // 新名查询行数不变。
        let out = run_cli(dir.path(), &["app", "SELECT COUNT(*) FROM t2"]);
        assert_eq!(out.code, Some(0), "new-name query failed: {}", out.stderr);
        assert!(
            out.stdout.contains(r#""rows":[[2]]"#),
            "row count must be unchanged: {:?}",
            out.stdout
        );

        // `rtsql schema` 渲染新名。
        let out = run_cli(dir.path(), &["schema", "app"]);
        assert_eq!(out.code, Some(0), "schema failed: {}", out.stderr);
        assert!(
            out.stdout.contains("CREATE TABLE \"t2\""),
            "schema must render the new name: {:?}",
            out.stdout
        );

        // 关闭重开保持（下一次 one-shot 调用）。
        let out = run_cli(dir.path(), &["app", "SELECT COUNT(*) FROM t2"]);
        assert_eq!(out.code, Some(0), "post-reopen query failed: {}", out.stderr);
        assert!(
            out.stdout.contains(r#""rows":[[2]]"#),
            "rename must survive reopen: {:?}",
            out.stdout
        );
    }
}
