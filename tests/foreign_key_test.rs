//! MS65 Iteration 001 — 单库外键（声明、五写口引用检查、父侧处置、持久化与边界）
//!
//! change: 2026-12-05-ms65-table-definition-evolution
//!
//! 判定全部走 lib API 真实入口（`Database::open` + `execute_sql` →
//! `SqlOutcome` / `SqlError`），断言 SQLSTATE 与错误文案点名约束名；持久化与
//! 渲染面另含 CLI 真二进制用例（本文件尾部，`cli` feature 门）。
//!
//! Scenario 映射（requirement → scenario → test）：
//!   R5（S8）+ R15 声明半面 → create_table_foreign_key_declaration_matrix
//!   R6（S9、S10）+ R15 执行半面 → fk_child_write_missing_parent_rejected_23503_side_effect_free
//!   R7（S11–S15）+ R15 父侧半面 → fk_parent_delete_and_update_action_matrix
//!   R8（S16、S17）→ fk_persists_reopen_crash_restore_and_blocks_parent_drop

use rtsql::database::Database;
use rtsql::result::{value_to_json, SqlOutcome};
use tempfile::{tempdir, TempDir};

fn db_path(dir: &TempDir) -> std::path::PathBuf {
    dir.path().join("test.db")
}

/// 建库语句断言成功（错误面直接消费 `SqlError`，不经网络协议词表）。
async fn exec_ok(db: &Database, sql: &str) {
    if let Err(e) = db.execute_sql(sql).await {
        panic!("statement failed: {sql:?} -> {}", e.message);
    }
}

async fn query_json(db: &Database, sql: &str) -> Vec<Vec<serde_json::Value>> {
    match db.execute_sql(sql).await {
        Ok(SqlOutcome::Rows { rows, .. }) => rows
            .into_iter()
            .map(|row| row.into_iter().map(value_to_json).collect())
            .collect(),
        other => panic!("query {sql:?} expected rows, got {other:?}"),
    }
}

async fn expect_affected(db: &Database, sql: &str) {
    match db.execute_sql(sql).await {
        Ok(SqlOutcome::AffectedRows(_)) => {}
        other => panic!("statement {sql:?} expected AffectedRows, got {other:?}"),
    }
}

/// 预期语句失败：错误文本含 `needle` 且 SQLSTATE 为 `sqlstate`。
async fn expect_error_sqlstate(db: &Database, sql: &str, needle: &str, sqlstate: &str) {
    match db.execute_sql(sql).await {
        Err(e) => {
            assert!(
                e.message.contains(needle),
                "expected error containing {needle:?}, got: {}",
                e.message
            );
            assert_eq!(
                e.sqlstate.as_deref(),
                Some(sqlstate),
                "SQLSTATE of {sql:?}"
            );
        }
        other => panic!("expected error containing {needle:?}, got {other:?}"),
    }
}

/// 预期语句失败：只断言错误文本含 `needle`（分类由编译单元既有面承载）。
async fn expect_error(db: &Database, sql: &str, needle: &str) {
    match db.execute_sql(sql).await {
        Err(e) => assert!(
            e.message.contains(needle),
            "expected error containing {needle:?}, got: {}",
            e.message
        ),
        other => panic!("expected error containing {needle:?}, got {other:?}"),
    }
}

// ===========================================================================
// T5 — 子表写口引用检查（R6/S9、S10、R15 执行半面）
// ===========================================================================


/// S9：引用存在成功；缺失 23503 点名约束与违反值、零副作用（子表行数与
/// 父表数据不变，失败可重试）；NULL 豁免；复合部分 NULL 豁免；TEXT 键同
/// 语义。
/// S10：五写口同一检查语义——INSERT / UPSERT DO NOTHING 臂 / UPSERT DO
/// UPDATE 臂 / UPDATE 改 FK 列 / INSERT … SELECT 引入缺失值 / CALL
/// `write_row`（23503 经 `write_row_execution_error` 漏斗携带）；违反零副
/// 作用整语句回滚。
#[tokio::test]
async fn fk_child_write_missing_parent_rejected_23503_side_effect_free() {
    use rtsql::database::{OperationContext, OperationHandler};
    use rtsql::Value;
    use std::sync::Arc;

    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    exec_ok(&db, "CREATE TABLE p (id INT PRIMARY KEY, name STRING)").await;
    exec_ok(&db, "INSERT INTO p VALUES (1, 'a'), (2, 'b')").await;
    exec_ok(
        &db,
        "CREATE TABLE c (pid INT REFERENCES p (id) ON DELETE RESTRICT, tag STRING)",
    )
    .await;

    // S9：引用存在成功。
    expect_affected(&db, "INSERT INTO c VALUES (1, 'x')").await;

    // S9：缺失 → 23503 点名约束与违反值；零副作用（行数与父表数据不变）；
    // 失败可重试（同语句改值后成功）。
    expect_error_sqlstate(
        &db,
        "INSERT INTO c VALUES (999, 'y')",
        "c_pid_fkey",
        "23503",
    )
    .await;
    assert_eq!(
        query_json(&db, "SELECT COUNT(*) FROM c").await,
        vec![vec![serde_json::json!(1)]],
        "rejected insert must leave child row count unchanged"
    );
    assert_eq!(
        query_json(&db, "SELECT COUNT(*) FROM p WHERE name = 'b'").await,
        vec![vec![serde_json::json!(1)]],
        "rejected insert must leave parent data unchanged"
    );
    expect_affected(&db, "INSERT INTO c VALUES (2, 'z')").await;

    // S9：NULL 豁免（整键 NULL → 不查父存在性）。
    expect_affected(&db, "INSERT INTO c VALUES (NULL, 'null-key')").await;

    // S9：复合 FK 部分列 NULL 同豁免。
    exec_ok(
        &db,
        "CREATE TABLE pm (a INT, b INT, UNIQUE (a, b))",
    )
    .await;
    exec_ok(&db, "INSERT INTO pm VALUES (1, 1)").await;
    exec_ok(
        &db,
        "CREATE TABLE cm (a INT, b INT, FOREIGN KEY (a, b) REFERENCES pm (a, b))",
    )
    .await;
    expect_affected(&db, "INSERT INTO cm VALUES (1, NULL)").await;
    expect_affected(&db, "INSERT INTO cm VALUES (NULL, 1)").await;
    // 复合全非 NULL 缺失 → 23503。
    expect_error_sqlstate(&db, "INSERT INTO cm VALUES (2, 1)", "cm_fkey", "23503").await;

    // S9：TEXT 键同语义。
    exec_ok(&db, "CREATE TABLE tp (code STRING PRIMARY KEY)").await;
    exec_ok(&db, "INSERT INTO tp VALUES ('CN')").await;
    exec_ok(&db, "CREATE TABLE tc (code STRING REFERENCES tp (code))").await;
    expect_affected(&db, "INSERT INTO tc VALUES ('CN')").await;
    expect_error_sqlstate(&db, "INSERT INTO tc VALUES ('US')", "tc_code_fkey", "23503").await;

    // --- S10：五写口 ---

    // UPSERT DO NOTHING 臂：无冲突走 insert 臂（新行）→ 违反 23503。
    expect_error_sqlstate(
        &db,
        "INSERT INTO c VALUES (999, 'w') ON CONFLICT (pid) DO NOTHING",
        "c_pid_fkey",
        "23503",
    )
    .await;
    // UPSERT DO NOTHING 臂：冲突行存在时不写新行、不触发 FK 门（DO NOTHING
    // 不产生新值）。
    expect_affected(&db, "INSERT INTO c VALUES (1, 'dup') ON CONFLICT (pid) DO NOTHING").await;

    // UPSERT DO UPDATE 臂：SET 清单触及 FK 列 → 对合并行门（缺失值拒绝、
    // 原行保持）；不触及 FK 列的 SET 正常。
    expect_error_sqlstate(
        &db,
        "INSERT INTO c VALUES (1, 'old') ON CONFLICT (pid) DO UPDATE SET pid = 999",
        "c_pid_fkey",
        "23503",
    )
    .await;
    assert_eq!(
        query_json(&db, "SELECT tag FROM c WHERE pid = 1").await,
        vec![vec![serde_json::json!("x")]],
        "rejected DO UPDATE must leave the conflict row unchanged"
    );
    expect_affected(
        &db,
        "INSERT INTO c VALUES (1, 'old') ON CONFLICT (pid) DO UPDATE SET tag = 'upd'",
    )
    .await;

    // UPDATE 改 FK 列：新值缺失 → 23503、原行保持；FK 列未赋值时行不重查
    //（NULL FK 值行改 tag 正常）。
    expect_error_sqlstate(&db, "UPDATE c SET pid = 42 WHERE pid = 2", "c_pid_fkey", "23503").await;
    assert_eq!(
        query_json(&db, "SELECT pid FROM c WHERE tag = 'z'").await,
        vec![vec![serde_json::json!(2)]],
        "rejected update must leave the row unchanged"
    );
    expect_affected(&db, "UPDATE c SET tag = 'z2' WHERE pid = 2").await;

    // INSERT … SELECT 引入缺失值 → 整语句回滚零副作用（合法行 3 先行写入，
    // 违反行 777 随事务臂回滚——批量中途违反整语句全无）。
    exec_ok(&db, "INSERT INTO p VALUES (3, 'c')").await;
    exec_ok(&db, "CREATE TABLE src (v INT)").await;
    exec_ok(&db, "INSERT INTO src VALUES (3), (777)").await;
    expect_error_sqlstate(
        &db,
        "INSERT INTO c SELECT v, 'sel' FROM src",
        "c_pid_fkey",
        "23503",
    )
    .await;
    assert_eq!(
        query_json(&db, "SELECT COUNT(*) FROM c").await,
        vec![vec![serde_json::json!(3)]],
        "INSERT SELECT partial batch must roll back entirely"
    );

    // CALL `write_row`：违反 23503 经 `write_row_execution_error` 扩臂携带。
    let handler: OperationHandler = Arc::new(move |ctx: OperationContext, args: Vec<Value>| {
        Box::pin(async move { ctx.write_row("c", vec![args[0].clone(), args[1].clone()]).await })
    });
    db.register_operation("fk_write", 2, handler)
        .expect("register fk_write operation");
    let err = db
        .execute_sql("CALL fk_write(888, 'call')")
        .await
        .err()
        .expect("CALL write_row with missing parent must fail");
    assert_eq!(
        err.sqlstate.as_deref(),
        Some("23503"),
        "CALL write_row violation must carry 23503: {}",
        err.message
    );
    assert!(
        err.message.contains("c_pid_fkey"),
        "CALL write_row violation must name the constraint: {}",
        err.message
    );
    assert_eq!(
        query_json(&db, "SELECT COUNT(*) FROM c").await,
        vec![vec![serde_json::json!(3)]],
        "CALL write_row must be side-effect free on violation"
    );
}

// ===========================================================================
// T6 — 父行 DELETE/UPDATE 引用检查与处置（R7/S11–S15、R15 父侧半面）
// ===========================================================================

/// S11：RESTRICT / NO ACTION（显式与默认）有引用拒绝（23503 点名、零副作用）
/// 与无引用成功，两者行为一致。
/// S12：CASCADE 逐层级联（单级 + 三级链 + 自引用树 + 循环安全），子行走与
/// 显式 DELETE 相同写路径（级联后子行消失、可再插入）；同事务语句内未提交
/// 子写同样被检查段看到（S15 快照可见性——本事务自身未提交写可见）。
/// S13：SET NULL 置 NULL；子列 NOT NULL → 整语句回滚零副作用。
#[tokio::test]
async fn fk_parent_delete_action_matrix() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    // RESTRICT：有引用拒绝（23503 点名约束、零副作用）、无引用成功。
    exec_ok(&db, "CREATE TABLE p (id INT PRIMARY KEY, tag STRING)").await;
    exec_ok(&db, "INSERT INTO p VALUES (1, 'a'), (2, 'b')").await;
    exec_ok(
        &db,
        "CREATE TABLE c (pid INT REFERENCES p (id) ON DELETE RESTRICT, tag STRING)",
    )
    .await;
    exec_ok(&db, "INSERT INTO c VALUES (1, 'x')").await;
    expect_error_sqlstate(&db, "DELETE FROM p WHERE id = 1", "c_pid_fkey", "23503").await;
    assert_eq!(
        query_json(&db, "SELECT COUNT(*) FROM p").await,
        vec![vec![serde_json::json!(2)]],
        "rejected delete must leave parent rows unchanged"
    );
    assert_eq!(
        query_json(&db, "SELECT COUNT(*) FROM c").await,
        vec![vec![serde_json::json!(1)]],
        "rejected delete must leave child rows unchanged"
    );
    exec_ok(&db, "DELETE FROM c WHERE pid = 1").await;
    expect_affected(&db, "DELETE FROM p WHERE id = 1").await;
    expect_affected(&db, "INSERT INTO c VALUES (2, 'y')").await;

    // NO ACTION 默认（未声明 ON DELETE）与显式同面。先清掉 c 中引用 id=2
    // 的行（RESTRICT 消费者按子表名序先裁——此处隔离 NO ACTION 断言面）。
    exec_ok(&db, "DELETE FROM c WHERE pid = 2").await;
    exec_ok(&db, "CREATE TABLE d (pid INT REFERENCES p (id))").await;
    exec_ok(&db, "INSERT INTO d VALUES (2)").await;
    expect_error_sqlstate(&db, "DELETE FROM p WHERE id = 2", "d_pid_fkey", "23503").await;
    exec_ok(
        &db,
        "CREATE TABLE d2 (pid INT, FOREIGN KEY (pid) REFERENCES p (id) ON DELETE NO ACTION)",
    )
    .await;
    exec_ok(&db, "INSERT INTO d2 VALUES (2)").await;
    // 隔离断言面：先清 d 的引用行，让 d2 的 NO ACTION 自己裁决。
    exec_ok(&db, "DELETE FROM d WHERE pid = 2").await;
    expect_error_sqlstate(&db, "DELETE FROM p WHERE id = 2", "d2_fkey", "23503").await;

    // CASCADE 单级：父删 → 子行消失（与显式 DELETE 同写路径——墓碑面）。
    exec_ok(
        &db,
        "CREATE TABLE pc (id INT PRIMARY KEY, tag STRING)",
    )
    .await;
    exec_ok(&db, "INSERT INTO pc VALUES (10, 'p10')").await;
    exec_ok(
        &db,
        "CREATE TABLE cc (pid INT REFERENCES pc (id) ON DELETE CASCADE, tag STRING)",
    )
    .await;
    exec_ok(&db, "INSERT INTO cc VALUES (10, 'c10')").await;
    expect_affected(&db, "DELETE FROM pc WHERE id = 10").await;
    assert_eq!(
        query_json(&db, "SELECT COUNT(*) FROM cc").await,
        vec![vec![serde_json::json!(0)]],
        "cascade must remove referencing child rows"
    );
    assert_eq!(
        query_json(&db, "SELECT COUNT(*) FROM pc").await,
        vec![vec![serde_json::json!(0)]],
        "parent row must be gone"
    );
    // 级联后可照常写入（墓碑/索引清理序与显式 DELETE 同面的写入见证）。
    exec_ok(&db, "INSERT INTO pc VALUES (11, 'p11')").await;
    exec_ok(&db, "INSERT INTO cc VALUES (11, 'c11')").await;

    // CASCADE 三级链：g1 → g2 → g3（各级引用父表显式 PK），删根全链消失。
    exec_ok(&db, "CREATE TABLE g1 (id INT PRIMARY KEY)").await;
    exec_ok(
        &db,
        "CREATE TABLE g2 (id INT PRIMARY KEY, pid INT REFERENCES g1 (id) ON DELETE CASCADE)",
    )
    .await;
    exec_ok(
        &db,
        "CREATE TABLE g3 (id INT PRIMARY KEY, pid INT REFERENCES g2 (id) ON DELETE CASCADE)",
    )
    .await;
    exec_ok(&db, "INSERT INTO g1 VALUES (1)").await;
    exec_ok(&db, "INSERT INTO g2 VALUES (10, 1)").await;
    exec_ok(&db, "INSERT INTO g3 VALUES (100, 10)").await;
    expect_affected(&db, "DELETE FROM g1 WHERE id = 1").await;
    assert_eq!(query_json(&db, "SELECT COUNT(*) FROM g2").await, vec![vec![serde_json::json!(0)]]);
    assert_eq!(query_json(&db, "SELECT COUNT(*) FROM g3").await, vec![vec![serde_json::json!(0)]]);
    // 级联后可照常写入（全链墓碑/索引清理序的写入见证）。
    expect_affected(&db, "INSERT INTO g1 VALUES (2)").await;
    expect_affected(&db, "INSERT INTO g2 VALUES (20, 2)").await;
    expect_affected(&db, "INSERT INTO g3 VALUES (200, 20)").await;

    // CASCADE 自引用树：mgr 链级联（下属整树消失，根行删除）。
    exec_ok(
        &db,
        "CREATE TABLE emp (id INT PRIMARY KEY, mgr INT REFERENCES emp (id) ON DELETE CASCADE)",
    )
    .await;
    exec_ok(&db, "INSERT INTO emp VALUES (1, NULL), (2, 1), (3, 2), (4, 1)").await;
    expect_affected(&db, "DELETE FROM emp WHERE id = 1").await;
    assert_eq!(
        query_json(&db, "SELECT COUNT(*) FROM emp").await,
        vec![vec![serde_json::json!(0)]],
        "self-referencing cascade must clear the whole subtree"
    );

    // 循环安全：两行互相引用（级联环 1 → 2 → 1）——删除任一行清空环且
    // 不挂死（RowId 去重集合终止）。
    exec_ok(
        &db,
        "CREATE TABLE r1 (id INT PRIMARY KEY, other INT REFERENCES r1 (id) ON DELETE CASCADE)",
    )
    .await;
    exec_ok(&db, "INSERT INTO r1 VALUES (1, NULL)").await;
    exec_ok(&db, "INSERT INTO r1 VALUES (2, 1)").await;
    exec_ok(&db, "UPDATE r1 SET other = 2 WHERE id = 1").await;
    expect_affected(&db, "DELETE FROM r1 WHERE id = 1").await;
    assert_eq!(
        query_json(&db, "SELECT COUNT(*) FROM r1").await,
        vec![vec![serde_json::json!(0)]],
        "cyclic cascade must terminate with all ring rows gone"
    );

    // SET NULL：父删 → 子 FK 列置 NULL；子列 NOT NULL → 整语句回滚零副作用。
    exec_ok(&db, "CREATE TABLE sp (id INT PRIMARY KEY)").await;
    exec_ok(&db, "CREATE TABLE sc (pid INT REFERENCES sp (id) ON DELETE SET NULL, v INT)").await;
    exec_ok(&db, "INSERT INTO sp VALUES (5)").await;
    exec_ok(&db, "INSERT INTO sc VALUES (5, 1)").await;
    expect_affected(&db, "DELETE FROM sp WHERE id = 5").await;
    assert_eq!(
        query_json(&db, "SELECT pid FROM sc").await,
        vec![vec![serde_json::Value::Null]],
        "set null must clear the child FK column"
    );
    // NOT NULL 子列 → NullConstraintViolation → 回滚（S13）。
    exec_ok(&db, "CREATE TABLE sp2 (id INT PRIMARY KEY)").await;
    exec_ok(
        &db,
        "CREATE TABLE sc2 (pid INT NOT NULL REFERENCES sp2 (id) ON DELETE SET NULL)",
    )
    .await;
    exec_ok(&db, "INSERT INTO sp2 VALUES (5)").await;
    exec_ok(&db, "INSERT INTO sc2 VALUES (5)").await;
    let err = db.execute_sql("DELETE FROM sp2 WHERE id = 5").await.unwrap_err();
    assert!(
        err.message.contains("NOT NULL"),
        "set null on NOT NULL child column must name NOT NULL violation: {}",
        err.message
    );
    assert_eq!(
        query_json(&db, "SELECT COUNT(*) FROM sp2").await,
        vec![vec![serde_json::json!(1)]],
        "failed set-null delete must leave parent row"
    );
    assert_eq!(
        query_json(&db, "SELECT COUNT(*) FROM sc2").await,
        vec![vec![serde_json::json!(1)]],
        "failed set-null delete must leave child row"
    );

    // S15（同句柄事务形态）：语句快照判定——本事务未提交的子写在检查段
    // 可见（插入引用行后同事务删父 → 拒绝；回滚后零残留）。
    exec_ok(&db, "CREATE TABLE vp (id INT PRIMARY KEY)").await;
    exec_ok(&db, "CREATE TABLE vc (pid INT REFERENCES vp (id))").await;
    exec_ok(&db, "INSERT INTO vp VALUES (1)").await;
    let tx = db.begin().await.unwrap();
    db.execute_in_tx("INSERT INTO vp VALUES (2)", &tx).await.unwrap();
    db.execute_in_tx("INSERT INTO vc VALUES (2)", &tx).await.unwrap();
    let err = db
        .execute_in_tx("DELETE FROM vp WHERE id = 2", &tx)
        .await
        .err()
        .expect("in-tx delete of referenced parent must fail against own uncommitted child write");
    assert_eq!(err.sqlstate.as_deref(), Some("23503"), "{}", err.message);
    db.rollback(tx).await.unwrap();
    assert_eq!(
        query_json(&db, "SELECT COUNT(*) FROM vp").await,
        vec![vec![serde_json::json!(1)]],
        "rollback must leave only the committed parent row"
    );
    assert_eq!(query_json(&db, "SELECT COUNT(*) FROM vc").await, vec![vec![serde_json::json!(0)]]);
}

/// S14：父 UPDATE 四策略——RESTRICT 拒（23503）/ CASCADE 同步改子值 /
/// SET NULL / 不改键正常；未声明 ON UPDATE 默认 NO ACTION；UPSERT DO
/// UPDATE 改被引用键同 UPDATE 四策略（第四父突变入口同面）。
#[tokio::test]
async fn fk_parent_update_action_matrix() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    // RESTRICT：改被引用键有引用拒绝、零副作用；无引用正常。
    exec_ok(&db, "CREATE TABLE p (id INT PRIMARY KEY, tag STRING)").await;
    exec_ok(&db, "INSERT INTO p VALUES (1, 'a'), (2, 'b')").await;
    exec_ok(
        &db,
        "CREATE TABLE c (pid INT REFERENCES p (id) ON UPDATE RESTRICT, tag STRING)",
    )
    .await;
    exec_ok(&db, "INSERT INTO c VALUES (1, 'x')").await;
    expect_error_sqlstate(&db, "UPDATE p SET id = 9 WHERE id = 1", "c_pid_fkey", "23503").await;
    assert_eq!(
        query_json(&db, "SELECT id FROM p WHERE tag = 'a'").await,
        vec![vec![serde_json::json!(1)]],
        "rejected rekey must leave parent row unchanged"
    );
    expect_affected(&db, "UPDATE p SET tag = 'a2' WHERE id = 1").await;
    exec_ok(&db, "DELETE FROM c WHERE pid = 1").await;
    expect_affected(&db, "UPDATE p SET id = 9 WHERE id = 1").await;

    // CASCADE：改键同步改子值（子行新值过 D8 门——父新值在位后过闸）。
    exec_ok(&db, "CREATE TABLE pc (id INT PRIMARY KEY)").await;
    exec_ok(
        &db,
        "CREATE TABLE cc (pid INT REFERENCES pc (id) ON UPDATE CASCADE, v INT)",
    )
    .await;
    exec_ok(&db, "INSERT INTO pc VALUES (1), (2)").await;
    exec_ok(&db, "INSERT INTO cc VALUES (1, 10)").await;
    expect_affected(&db, "UPDATE pc SET id = 7 WHERE id = 1").await;
    assert_eq!(
        query_json(&db, "SELECT pid FROM cc WHERE v = 10").await,
        vec![vec![serde_json::json!(7)]],
        "on update cascade must rewrite child FK values"
    );
    assert_eq!(
        query_json(&db, "SELECT id FROM pc").await,
        vec![vec![serde_json::json!(2)], vec![vec![serde_json::json!(7)]].remove(0)],
        "parent rekey must be visible"
    );

    // SET NULL：改键 → 子 FK 列置 NULL；NOT NULL 子列 → 回滚零副作用。
    exec_ok(&db, "CREATE TABLE sp (id INT PRIMARY KEY)").await;
    exec_ok(
        &db,
        "CREATE TABLE sc (pid INT REFERENCES sp (id) ON UPDATE SET NULL, v INT)",
    )
    .await;
    exec_ok(&db, "INSERT INTO sp VALUES (3)").await;
    exec_ok(&db, "INSERT INTO sc VALUES (3, 1)").await;
    expect_affected(&db, "UPDATE sp SET id = 4 WHERE id = 3").await;
    assert_eq!(
        query_json(&db, "SELECT pid FROM sc WHERE v = 1").await,
        vec![vec![serde_json::Value::Null]],
        "on update set null must clear child FK column"
    );
    exec_ok(&db, "CREATE TABLE sn (id INT PRIMARY KEY)").await;
    exec_ok(
        &db,
        "CREATE TABLE sn2 (pid INT NOT NULL REFERENCES sn (id) ON UPDATE SET NULL)",
    )
    .await;
    exec_ok(&db, "INSERT INTO sn VALUES (1)").await;
    exec_ok(&db, "INSERT INTO sn2 VALUES (1)").await;
    let err = db.execute_sql("UPDATE sn SET id = 2 WHERE id = 1").await.unwrap_err();
    assert!(err.message.contains("NOT NULL"), "{}", err.message);
    assert_eq!(query_json(&db, "SELECT COUNT(*) FROM sn").await, vec![vec![serde_json::json!(1)]]);
    assert_eq!(query_json(&db, "SELECT COUNT(*) FROM sn2").await, vec![vec![serde_json::json!(1)]]);

    // 默认 NO ACTION（未声明 ON UPDATE）：改被引用键有引用拒绝。
    exec_ok(&db, "CREATE TABLE np (id INT PRIMARY KEY)").await;
    exec_ok(&db, "CREATE TABLE nc (pid INT REFERENCES np (id))").await;
    exec_ok(&db, "INSERT INTO np VALUES (1)").await;
    exec_ok(&db, "INSERT INTO nc VALUES (1)").await;
    expect_error_sqlstate(&db, "UPDATE np SET id = 5 WHERE id = 1", "nc_pid_fkey", "23503").await;

    // UPSERT DO UPDATE 改被引用键（第四入口）：RESTRICT 拒零副作用。
    exec_ok(&db, "CREATE TABLE dp (id INT PRIMARY KEY, tag STRING)").await;
    exec_ok(&db, "INSERT INTO dp VALUES (1, 'a')").await;
    exec_ok(
        &db,
        "CREATE TABLE dc (pid INT REFERENCES dp (id) ON UPDATE RESTRICT, v INT)",
    )
    .await;
    exec_ok(&db, "INSERT INTO dc VALUES (1, 1)").await;
    expect_error_sqlstate(
        &db,
        "INSERT INTO dp VALUES (1, 'dup') ON CONFLICT (id) DO UPDATE SET id = 8",
        "dc_pid_fkey",
        "23503",
    )
    .await;
    assert_eq!(
        query_json(&db, "SELECT id, tag FROM dp WHERE id = 1").await,
        vec![vec![serde_json::json!(1), serde_json::json!("a")]],
        "rejected DO UPDATE rekey must leave the conflict row unchanged"
    );
    assert_eq!(query_json(&db, "SELECT COUNT(*) FROM dc").await, vec![vec![serde_json::json!(1)]]);
    // DO UPDATE CASCADE：改键同步改子值。
    exec_ok(&db, "CREATE TABLE ep (id INT PRIMARY KEY)").await;
    exec_ok(
        &db,
        "CREATE TABLE ec (pid INT REFERENCES ep (id) ON UPDATE CASCADE, v INT)",
    )
    .await;
    exec_ok(&db, "INSERT INTO ep VALUES (1)").await;
    exec_ok(&db, "INSERT INTO ec VALUES (1, 5)").await;
    expect_affected(
        &db,
        "INSERT INTO ep VALUES (1) ON CONFLICT (id) DO UPDATE SET id = 6",
    )
    .await;
    assert_eq!(
        query_json(&db, "SELECT pid FROM ec WHERE v = 5").await,
        vec![vec![serde_json::json!(6)]],
        "DO UPDATE rekey cascade must rewrite child FK values"
    );
}

/// REPLACE 冲突删除入口（第三父突变入口）：RESTRICT 拒零副作用 / CASCADE
/// 处置后新行插入 / SET NULL / 无引用照常替换。
#[tokio::test]
async fn fk_replace_parent_mutation_matrix() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    // RESTRICT：REPLACE 冲突行被引用 → 整语句拒绝零副作用（冲突行保持、
    // 新行不插入）。
    exec_ok(&db, "CREATE TABLE p (id INT PRIMARY KEY, tag STRING)").await;
    exec_ok(&db, "INSERT INTO p VALUES (1, 'a')").await;
    exec_ok(
        &db,
        "CREATE TABLE c (pid INT REFERENCES p (id) ON DELETE RESTRICT, v INT)",
    )
    .await;
    exec_ok(&db, "INSERT INTO c VALUES (1, 1)").await;
    expect_error_sqlstate(
        &db,
        "REPLACE INTO p VALUES (1, 'replaced')",
        "c_pid_fkey",
        "23503",
    )
    .await;
    assert_eq!(
        query_json(&db, "SELECT tag FROM p WHERE id = 1").await,
        vec![vec![serde_json::json!("a")]],
        "rejected replace must keep the conflict row"
    );
    assert_eq!(query_json(&db, "SELECT COUNT(*) FROM c").await, vec![vec![serde_json::json!(1)]]);

    // CASCADE：冲突行删除 + 引用子行级联消失 + 新行插入。
    exec_ok(&db, "CREATE TABLE rp (id INT PRIMARY KEY, tag STRING)").await;
    exec_ok(&db, "INSERT INTO rp VALUES (1, 'a')").await;
    exec_ok(
        &db,
        "CREATE TABLE rc (pid INT REFERENCES rp (id) ON DELETE CASCADE, v INT)",
    )
    .await;
    exec_ok(&db, "INSERT INTO rc VALUES (1, 1)").await;
    expect_affected(&db, "REPLACE INTO rp VALUES (1, 'replaced')").await;
    assert_eq!(
        query_json(&db, "SELECT tag FROM rp WHERE id = 1").await,
        vec![vec![serde_json::json!("replaced")]],
        "replace must insert the new row"
    );
    assert_eq!(
        query_json(&db, "SELECT COUNT(*) FROM rc").await,
        vec![vec![serde_json::json!(0)]],
        "cascade must remove children of the deleted conflict row"
    );

    // SET NULL：引用子行 FK 列置 NULL，新行插入。
    exec_ok(&db, "CREATE TABLE sp (id INT PRIMARY KEY, tag STRING)").await;
    exec_ok(&db, "INSERT INTO sp VALUES (1, 'a')").await;
    exec_ok(
        &db,
        "CREATE TABLE sc (pid INT REFERENCES sp (id) ON DELETE SET NULL, v INT)",
    )
    .await;
    exec_ok(&db, "INSERT INTO sc VALUES (1, 1)").await;
    expect_affected(&db, "REPLACE INTO sp VALUES (1, 'replaced')").await;
    assert_eq!(
        query_json(&db, "SELECT pid FROM sc WHERE v = 1").await,
        vec![vec![serde_json::Value::Null]],
        "replace set-null must clear child FK column"
    );
    assert_eq!(
        query_json(&db, "SELECT tag FROM sp WHERE id = 1").await,
        vec![vec![serde_json::json!("replaced")]]
    );

    // 无引用冲突行：既有 REPLACE 面逐字节（冲突行删除 + 新行插入）。
    expect_affected(&db, "REPLACE INTO sp VALUES (1, 'again')").await;
    assert_eq!(
        query_json(&db, "SELECT tag FROM sp WHERE id = 1").await,
        vec![vec![serde_json::json!("again")]]
    );
}

// ===========================================================================
// T7 — FK 持久化与边界面（R8/S16、S17）
// ===========================================================================

/// S16：`close()` 重开、崩溃夹具（WAL 落盘后不 close 重开——恢复通道）、
/// dump→restore 往返后声明与执行面一致；`dump_sql` 渲染 CONSTRAINT …
/// FOREIGN KEY（含非默认 ON DELETE/UPDATE 子句、默认省略）。
/// S17：被引用父表 DROP/TRUNCATE 依赖拒绝（2BP01、零副作用）；FK 键列
/// DROP COLUMN 计划期点名拒绝；删子表允许且父表不受影响、无引用残留
///（A7——父表随后可正常 DROP）。
#[tokio::test]
async fn fk_persists_reopen_crash_restore_and_blocks_parent_drop() {
    let dir = tempdir().unwrap();
    let path = db_path(&dir);

    // 基面：父表 + 两个子表（RESTRICT / CASCADE），合法行。
    {
        let db = Database::open(&path).await.unwrap();
        // （块内操作见下；块尾 `close()` 干净落盘——crash 夹具单独成块。）
        exec_ok(&db, "CREATE TABLE p (id INT PRIMARY KEY, tag STRING)").await;
        exec_ok(&db, "INSERT INTO p VALUES (1, 'a'), (2, 'b')").await;
        exec_ok(
            &db,
            "CREATE TABLE c1 (pid INT REFERENCES p (id) ON DELETE RESTRICT ON UPDATE CASCADE, v INT)",
        )
        .await;
        exec_ok(
            &db,
            "CREATE TABLE c2 (pid INT, FOREIGN KEY (pid) REFERENCES p (id) ON DELETE SET NULL)",
        )
        .await;
        exec_ok(&db, "INSERT INTO c1 VALUES (1, 10)").await;
        exec_ok(&db, "INSERT INTO c2 VALUES (2)").await;

        // S16：dump 渲染 FK 段——声明序、非默认子句显式、默认（NO ACTION）
        // 省略；无 FK 面的列定义不变。
        let dump = db.dump_sql().await.unwrap().sql;
        assert!(
            dump.contains("CONSTRAINT \"c1_pid_fkey\" FOREIGN KEY (\"pid\") REFERENCES \"p\" (\"id\") ON DELETE RESTRICT ON UPDATE CASCADE"),
            "dump must render named FK with non-default actions: {dump}"
        );
        assert!(
            dump.contains("FOREIGN KEY (\"pid\") REFERENCES \"p\" (\"id\") ON DELETE SET NULL"),
            "dump must render table-level FK with SET NULL: {dump}"
        );
        // c2 的未具名自动名不携带 ON UPDATE（默认省略）。
        assert!(
            !dump.contains("ON UPDATE SET NULL") && !dump.contains("ON DELETE NO ACTION"),
            "default NO ACTION must be omitted: {dump}"
        );
        db.close().await.unwrap();
    }

    // S16：close() 重开后门与声明一致（干净关闭路径）。
    {
        let db = Database::open(&path).await.unwrap();
        expect_error_sqlstate(&db, "INSERT INTO c1 VALUES (999, 1)", "c1_pid_fkey", "23503").await;
        expect_error_sqlstate(&db, "DELETE FROM p WHERE id = 1", "c1_pid_fkey", "23503").await;

        // S17：被引用父表 DROP 依赖拒绝（2BP01、零副作用——父表与子表数据
        // 原样，拒绝后语句可重试其它面）。
        expect_error_sqlstate(&db, "DROP TABLE p", "referenced by foreign key", "2BP01").await;
        assert_eq!(
            query_json(&db, "SELECT COUNT(*) FROM p").await,
            vec![vec![serde_json::json!(2)]],
            "rejected drop must leave parent table intact"
        );
        // TRUNCATE 同面。
        expect_error_sqlstate(&db, "TRUNCATE TABLE p", "referenced by foreign key", "2BP01").await;
        assert_eq!(
            query_json(&db, "SELECT COUNT(*) FROM p").await,
            vec![vec![serde_json::json!(2)]],
            "rejected truncate must leave parent table intact"
        );

        // S17：FK 键列 DROP COLUMN 计划期点名拒绝（子列面 + 父列面）。
        expect_error(&db, "ALTER TABLE c1 DROP COLUMN pid", "constrained by foreign key").await;
        expect_error(&db, "ALTER TABLE p DROP COLUMN id", "constrained by foreign key").await;
        // 非键列不受影响（窄化通道既有面零改动）。
        expect_affected(&db, "ALTER TABLE c1 DROP COLUMN v").await;

        // S17：删子表允许且父表不受影响（A7）——删 c2 后 p 对 c2 的依赖
        // 消失，但 c1 仍在（DROP p 仍拒绝）；再删 c1 后 DROP p 放行。
        exec_ok(&db, "DROP TABLE c2").await;
        expect_error_sqlstate(&db, "DROP TABLE p", "referenced by foreign key", "2BP01").await;
        exec_ok(&db, "DROP TABLE c1").await;
        exec_ok(&db, "DROP TABLE p").await;
        assert!(
            db.execute_sql("SELECT COUNT(*) FROM c1").await.is_err(),
            "dropped child table must be gone"
        );
        db.close().await.unwrap();
        drop(db);

        // S16：崩溃夹具——建父/子/行，WAL 落盘（不 checkpoint）后 drop（不
        // close）→ 重开走恢复：声明与门一致。
        let db = Database::open(&path).await.unwrap();
        exec_ok(&db, "CREATE TABLE cp (id INT PRIMARY KEY)").await;
        exec_ok(
            &db,
            "CREATE TABLE ck (pid INT REFERENCES cp (id) ON DELETE RESTRICT, v INT)",
        )
        .await;
        exec_ok(&db, "INSERT INTO cp VALUES (1)").await;
        exec_ok(&db, "INSERT INTO ck VALUES (1, 1)").await;
        db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
        drop(db);
        let db = Database::open(&path).await.unwrap();
        // （重开句柄在本块尾 dump 后同样显式落盘关闭。）
        expect_error_sqlstate(&db, "DELETE FROM cp WHERE id = 1", "ck_pid_fkey", "23503").await;
        expect_error_sqlstate(&db, "INSERT INTO ck VALUES (9, 2)", "ck_pid_fkey", "23503").await;

        // S16：dump → restore 往返（restore 到同库须先清空——另开新库路径）。
        let dump = db.dump_sql().await.unwrap().sql;
        drop(db);
        let restore_path = dir.path().join("restored.db");
        let restored = Database::open(&restore_path).await.unwrap();
        restored.restore_sql(&dump).await.unwrap();
        // 门与渲染一致：违反写 23503、级联面照常、schema 渲染含 FK。
        expect_error_sqlstate(&restored, "INSERT INTO ck VALUES (9, 2)", "ck_pid_fkey", "23503").await;
        expect_error_sqlstate(&restored, "DELETE FROM cp WHERE id = 1", "ck_pid_fkey", "23503").await;
        let schema_dump = restored.dump_sql().await.unwrap().sql;
        assert!(
            schema_dump.contains("FOREIGN KEY (\"pid\") REFERENCES \"cp\" (\"id\")"),
            "restored dump must render FK: {schema_dump}"
        );
        restored.close().await.unwrap();
    }
}

// ===========================================================================
// T4 — FK 声明计划面与目录承载（R5/S8、R15 声明半面）
// ===========================================================================

/// S8：列级/表级/自引用声明成功；四策略声明（RESTRICT / NO ACTION / CASCADE /
/// SET NULL）接受；声明矩阵各越界形态逐条计划期点名拒绝零副作用（拒绝后父表
/// 照常可写）；MATCH 经解析层报错；`ADD CONSTRAINT` 携带 FK 与 `ADD COLUMN`
/// 带 FK 维持既有拒绝；关闭重开后再建子表引用同一父表成功（FK 节读回不破坏
/// catalog）。
#[tokio::test]
async fn create_table_foreign_key_declaration_matrix() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    // 成功路径：列级声明（自动命名通道）。
    exec_ok(&db, "CREATE TABLE p (id INT PRIMARY KEY, name STRING)").await;
    exec_ok(&db, "INSERT INTO p VALUES (1, 'a'), (2, 'b')").await;
    exec_ok(&db, "CREATE TABLE c (pid INT REFERENCES p (id), tag STRING)").await;

    // 表级具名 + 组合策略声明（CASCADE / SET NULL）。
    exec_ok(
        &db,
        "CREATE TABLE c2 (pid INT, tag STRING, \
         CONSTRAINT fk_c2 FOREIGN KEY (pid) REFERENCES p (id) \
         ON DELETE CASCADE ON UPDATE SET NULL)",
    )
    .await;

    // 表级未具名（自动命名通道）+ RESTRICT。
    exec_ok(
        &db,
        "CREATE TABLE c3 (pid INT, FOREIGN KEY (pid) REFERENCES p (id) ON DELETE RESTRICT)",
    )
    .await;

    // NO ACTION 显式声明。
    exec_ok(
        &db,
        "CREATE TABLE c4 (pid INT, FOREIGN KEY (pid) REFERENCES p (id) ON DELETE NO ACTION)",
    )
    .await;

    // 自引用（引用本新表的显式 PK）。
    exec_ok(&db, "CREATE TABLE s (id INT PRIMARY KEY, mgr INT REFERENCES s (id))").await;

    // 非 INT（TEXT）键声明。
    exec_ok(&db, "CREATE TABLE tp (code STRING PRIMARY KEY)").await;
    exec_ok(&db, "CREATE TABLE tc (code STRING REFERENCES tp (code))").await;

    // --- 拒绝矩阵（逐条计划期点名拒绝，零副作用） ---

    // (1) 父表不存在。
    expect_error(
        &db,
        "CREATE TABLE x1 (pid INT REFERENCES missing (id))",
        "missing",
    )
    .await;

    // (2) 被引用目标不是父表显式 PK 或登记 UNIQUE。
    expect_error(
        &db,
        "CREATE TABLE x2 (name2 STRING REFERENCES p (name))",
        "no PRIMARY KEY or UNIQUE declaration",
    )
    .await;

    // (3) 子引用列数 ≠ 父列数（组合 UNIQUE 两列 vs 单列引用）。
    exec_ok(&db, "CREATE TABLE pm (a INT, b INT, UNIQUE (a, b))").await;
    expect_error(
        &db,
        "CREATE TABLE x3 (pid INT REFERENCES pm (a, b))",
        "column count",
    )
    .await;

    // (4) 类型逐一不一致（INT 父键 vs STRING 子列）。
    expect_error(
        &db,
        "CREATE TABLE x4 (pid STRING REFERENCES p (id))",
        "type",
    )
    .await;

    // (5) ON DELETE / ON UPDATE SET DEFAULT → 能力名拒绝。
    expect_error(
        &db,
        "CREATE TABLE x5 (pid INT, FOREIGN KEY (pid) REFERENCES p (id) ON DELETE SET DEFAULT)",
        "SET DEFAULT",
    )
    .await;
    expect_error(
        &db,
        "CREATE TABLE x5b (pid INT, FOREIGN KEY (pid) REFERENCES p (id) ON UPDATE SET DEFAULT)",
        "SET DEFAULT",
    )
    .await;

    // (6) characteristics 非空（DEFERRABLE）→ 能力名拒绝。
    expect_error(
        &db,
        "CREATE TABLE x6 (pid INT, FOREIGN KEY (pid) REFERENCES p (id) DEFERRABLE INITIALLY DEFERRED)",
        "DEFERRABLE",
    )
    .await;

    // (7) 附加库前缀父表 → 点名拒绝。
    expect_error(
        &db,
        "CREATE TABLE x7 (pid INT REFERENCES o.p (id))",
        "attached",
    )
    .await;

    // (8) 重名（约束名空间 CHECK 与 FK 共享）。
    expect_error(
        &db,
        "CREATE TABLE x8 (pid INT, CONSTRAINT dup CHECK (pid > 0), \
         CONSTRAINT dup FOREIGN KEY (pid) REFERENCES p (id))",
        "duplicate constraint name 'dup'",
    )
    .await;

    // 零副作用见证：全部拒绝后父表照常可写。
    expect_affected(&db, "INSERT INTO p VALUES (3, 'c')").await;

    // (9) MATCH 子句由解析层报错承载（错误形态为 parse error 而非 PlanError）。
    assert!(
        db.execute_sql("CREATE TABLE x9 (pid INT, FOREIGN KEY (pid) REFERENCES p (id) MATCH FULL)")
            .await
            .is_err(),
        "MATCH clause must be rejected at parse layer"
    );

    // 关闭重开后再建子表引用同一父表成功（FK 节读回不破坏 catalog）。
    drop(db);
    let db = Database::open(&db_path(&dir)).await.unwrap();
    exec_ok(&db, "CREATE TABLE c5 (pid INT REFERENCES p (id))").await;

    // `ADD CONSTRAINT` 携带 FK 维持拒绝（D5.5）。
    expect_error(
        &db,
        "ALTER TABLE c ADD CONSTRAINT fkx FOREIGN KEY (pid) REFERENCES p (id)",
        "FOREIGN KEY",
    )
    .await;

    // `ADD COLUMN` 带 FK 已随 Iteration 003（T12/R13）放开——空表 NULL 初值
    // 豁免直接成功（存量校验拒绝面与写口 23503 生效面见
    // add_column_constraint_test::add_column_fk_existing_rows_checked_and_enforced）。
    expect_affected(&db, "ALTER TABLE c ADD COLUMN ref INT REFERENCES p (id)").await;
}

// ===========================================================================
// MS67 Iteration 000 — FK MATCH 族声明计划期点名拒绝（R9/S14、R10/S15）
// ===========================================================================

/// S14：`FOREIGN KEY … REFERENCES … MATCH FULL` 表级声明以 0A000 点名拒绝
/// （消息含 `FOREIGN KEY MATCH FULL`），表不创建；拒绝后同名表（无 MATCH）
/// 可建、FK 写入门照常（零副作用）。
#[tokio::test]
async fn fk_match_full_named_rejection_zero_side_effect() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    exec_ok(&db, "CREATE TABLE p (id INT PRIMARY KEY, v INT)").await;

    expect_error_sqlstate(
        &db,
        "CREATE TABLE c (id INT PRIMARY KEY, p_id INT, \
         FOREIGN KEY (p_id) REFERENCES p (id) MATCH FULL)",
        "FOREIGN KEY MATCH FULL",
        "0A000",
    )
    .await;

    // 零副作用：拒绝后同名表（无 MATCH）可建，父写与子写通过 FK 门。
    exec_ok(
        &db,
        "CREATE TABLE c (id INT PRIMARY KEY, p_id INT, \
         FOREIGN KEY (p_id) REFERENCES p (id))",
    )
    .await;
    exec_ok(&db, "INSERT INTO p VALUES (1, 10)").await;
    exec_ok(&db, "INSERT INTO c VALUES (1, 1)").await;
}

/// S14 全形态：FULL / PARTIAL / SIMPLE × 表级、列级内联、`ON DELETE CASCADE`
/// 前置组合九形态各自 0A000 点名拒绝（消息含 `FOREIGN KEY MATCH <拼写>`），
/// 父表照常可写、同名表（无 MATCH）可建（表未创建见证）。
#[tokio::test]
async fn fk_match_spelling_declaration_matrix() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    exec_ok(&db, "CREATE TABLE p (id INT PRIMARY KEY, v INT)").await;

    // 表级。
    expect_error_sqlstate(
        &db,
        "CREATE TABLE m_t_full (id INT PRIMARY KEY, p_id INT, \
         FOREIGN KEY (p_id) REFERENCES p (id) MATCH FULL)",
        "FOREIGN KEY MATCH FULL",
        "0A000",
    )
    .await;
    expect_error_sqlstate(
        &db,
        "CREATE TABLE m_t_partial (id INT PRIMARY KEY, p_id INT, \
         FOREIGN KEY (p_id) REFERENCES p (id) MATCH PARTIAL)",
        "FOREIGN KEY MATCH PARTIAL",
        "0A000",
    )
    .await;
    expect_error_sqlstate(
        &db,
        "CREATE TABLE m_t_simple (id INT PRIMARY KEY, p_id INT, \
         FOREIGN KEY (p_id) REFERENCES p (id) MATCH SIMPLE)",
        "FOREIGN KEY MATCH SIMPLE",
        "0A000",
    )
    .await;

    // 列级内联。
    expect_error_sqlstate(
        &db,
        "CREATE TABLE m_c_full (id INT PRIMARY KEY, p_id INT REFERENCES p (id) MATCH FULL)",
        "FOREIGN KEY MATCH FULL",
        "0A000",
    )
    .await;
    expect_error_sqlstate(
        &db,
        "CREATE TABLE m_c_partial (id INT PRIMARY KEY, p_id INT REFERENCES p (id) MATCH PARTIAL)",
        "FOREIGN KEY MATCH PARTIAL",
        "0A000",
    )
    .await;
    expect_error_sqlstate(
        &db,
        "CREATE TABLE m_c_simple (id INT PRIMARY KEY, p_id INT REFERENCES p (id) MATCH SIMPLE)",
        "FOREIGN KEY MATCH SIMPLE",
        "0A000",
    )
    .await;

    // `ON DELETE CASCADE` 前置组合。
    expect_error_sqlstate(
        &db,
        "CREATE TABLE m_o_full (id INT PRIMARY KEY, p_id INT, \
         FOREIGN KEY (p_id) REFERENCES p (id) ON DELETE CASCADE MATCH FULL)",
        "FOREIGN KEY MATCH FULL",
        "0A000",
    )
    .await;
    expect_error_sqlstate(
        &db,
        "CREATE TABLE m_o_partial (id INT PRIMARY KEY, p_id INT, \
         FOREIGN KEY (p_id) REFERENCES p (id) ON DELETE CASCADE MATCH PARTIAL)",
        "FOREIGN KEY MATCH PARTIAL",
        "0A000",
    )
    .await;
    expect_error_sqlstate(
        &db,
        "CREATE TABLE m_o_simple (id INT PRIMARY KEY, p_id INT, \
         FOREIGN KEY (p_id) REFERENCES p (id) ON DELETE CASCADE MATCH SIMPLE)",
        "FOREIGN KEY MATCH SIMPLE",
        "0A000",
    )
    .await;

    // 九次拒绝零副作用见证：父表照常可写，同名表（无 MATCH）可建。
    expect_affected(&db, "INSERT INTO p VALUES (1, 10)").await;
    exec_ok(
        &db,
        "CREATE TABLE m_t_full (id INT PRIMARY KEY, p_id INT, \
         FOREIGN KEY (p_id) REFERENCES p (id))",
    )
    .await;
}

/// S15 控制组：非 FK 上下文的 `MATCH` 维持通用 Parse error（消息不点名
/// `FOREIGN KEY MATCH`——扫描不得在解析失败之外触发）。
#[tokio::test]
async fn non_fk_match_keeps_generic_parse_error() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, body STRING)").await;
    exec_ok(&db, "INSERT INTO t VALUES (1, 'x')").await;

    match db.execute_sql("SELECT * FROM t WHERE body MATCH 'x'").await {
        Err(e) => {
            assert!(
                e.message.contains("Parse error"),
                "generic parse error expected, got: {}",
                e.message
            );
            assert!(
                !e.message.contains("FOREIGN KEY MATCH"),
                "control must not name FK MATCH, got: {}",
                e.message
            );
        }
        other => panic!("expected error for MATCH outside FK, got {other:?}"),
    }
}

/// S15 控制组：无 MATCH 拼写的同构 FK 声明成功（扫描不误伤既有声明面）。
#[tokio::test]
async fn fk_match_control_without_spelling_succeeds() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    exec_ok(&db, "CREATE TABLE p (id INT PRIMARY KEY, v INT)").await;
    exec_ok(
        &db,
        "CREATE TABLE c (id INT PRIMARY KEY, p_id INT, \
         FOREIGN KEY (p_id) REFERENCES p (id))",
    )
    .await;
    exec_ok(&db, "INSERT INTO p VALUES (1, 10)").await;
    exec_ok(&db, "INSERT INTO c VALUES (1, 1)").await;
}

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
    /// 必须终止）。形态沿 `alter_constraint_evolution_test.rs` 先例。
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

    /// T7 真实 CLI 端到端：`rtsql new` → 建父/子表 + 行 → 违反 INSERT exit 3
    /// 含 23503 → 级联删除端到端（父删后子行消失）→ `rtsql schema` 渲染含
    /// FOREIGN KEY。
    #[test]
    fn cli_foreign_key_end_to_end() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("db")).unwrap();

        let out = run_cli(dir.path(), &["new", "app"]);
        assert_eq!(out.code, Some(0), "rtsql new failed: {}", out.stderr);

        let out = run_cli(
            dir.path(),
            &[
                "app",
                "CREATE TABLE p (id INT PRIMARY KEY, tag STRING); \
                 CREATE TABLE c (pid INT REFERENCES p (id) ON DELETE CASCADE, v INT); \
                 INSERT INTO p VALUES (1, 'a'), (2, 'b'); \
                 INSERT INTO c VALUES (1, 10), (2, 20)",
            ],
        );
        assert_eq!(out.code, Some(0), "seed failed: {}", out.stderr);

        // 违反插入：exit 3 + 23503。
        let out = run_cli(dir.path(), &["app", "INSERT INTO c VALUES (999, 30)"]);
        assert_eq!(out.code, Some(3), "violating insert must exit 3: {}", out.stderr);
        assert!(out.stderr.contains("23503"), "must carry 23503: {}", out.stderr);
        assert!(
            out.stderr.contains("c_pid_fkey"),
            "must name the constraint: {}",
            out.stderr
        );

        // 级联删除端到端：父删后子行消失。
        let out = run_cli(dir.path(), &["app", "DELETE FROM p WHERE id = 1"]);
        assert_eq!(out.code, Some(0), "cascade delete failed: {}", out.stderr);
        let out = run_cli(dir.path(), &["app", "SELECT COUNT(*) FROM c"]);
        assert_eq!(out.code, Some(0));
        assert!(
            out.stdout.contains("\"rows\":[[1]]"),
            "cascade must have removed exactly the child row of the deleted parent: {}",
            out.stdout
        );
        let out = run_cli(dir.path(), &["app", "SELECT v FROM c"]);
        assert!(
            out.stdout.contains("[[20]]"),
            "the surviving child row must be pid=2's: {}",
            out.stdout
        );

        // schema 渲染含 FOREIGN KEY。
        let out = run_cli(dir.path(), &["schema", "app"]);
        assert_eq!(out.code, Some(0), "schema failed: {}", out.stderr);
        assert!(
            out.stdout
                .contains("CONSTRAINT \"c_pid_fkey\" FOREIGN KEY (\"pid\") REFERENCES \"p\" (\"id\")"),
            "schema must render the FK declaration: {}",
            out.stdout
        );
        assert!(
            out.stdout.contains("ON DELETE CASCADE"),
            "schema must render the non-default action: {}",
            out.stdout
        );
    }
}
