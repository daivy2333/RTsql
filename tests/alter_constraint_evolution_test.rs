//! MS65 Iteration 000 — ALTER TABLE ADD/DROP CONSTRAINT … CHECK（表定义演进）
//!
//! change: 2026-12-05-ms65-table-definition-evolution
//!
//! 判定全部走 lib API 真实入口（`Database::open` + `execute_sql` →
//! `SqlOutcome` / `SqlError`），断言 SQLSTATE 与错误文案点名约束名；S7 的
//! 持久化往返另含 CLI 真二进制用例（本文件尾部，`cli` feature 门）。
//!
//! Scenario 映射（requirement → scenario → test）：
//!   R1（S1–S4）+ R3/R4 半面 + R15 半面
//!     → alter_add_check_validates_existing_rows_and_enforces_writes
//!   R2（S5、S6）→ alter_drop_constraint_removes_and_names_missing
//!   R3/R4（S7）→ added_check_matches_table_level_check_across_writes_dump_restore
//!   R4 崩溃半面（T3-R1 / D19 语句边界持久）
//!     → alter_add_check_persists_across_crash_before_checkpoint
//!     + alter_drop_check_persists_across_crash_before_checkpoint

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
// T1 — ADD CONSTRAINT … CHECK（R1/S1–S4、R3/R4 写口半面、R15 半面）
// ===========================================================================

/// S1：非空表加具名/自动名 CHECK 成功，违反写被拒（23514 点名约束）、满足写
/// 通过；五写口即时生效（UPDATE 违反同面拒绝）；自动名 `<table>_check`、
/// 占用追加 `_2`。
/// S2：存量行违反 → 23514 报错零副作用（schema 与数据双零变化）、失败可重试；
/// 空表直通。
/// S3：重名 → 计划期点名拒绝零副作用。
/// S4：子查询/NOW/占位符/外表限定列/未知列 → 逐条计划期拒绝；全部拒绝后表
/// 照常可写（零副作用的写入见证）。
/// ADD CONSTRAINT 携带非 CHECK 形态 → UnsupportedConstraint 能力名点名拒绝。
#[tokio::test]
async fn alter_add_check_validates_existing_rows_and_enforces_writes() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    exec_ok(&db, "CREATE TABLE emp (id INT PRIMARY KEY, age INT)").await;
    expect_affected(&db, "INSERT INTO emp VALUES (1, 30)").await;
    expect_affected(&db, "INSERT INTO emp VALUES (2, 40)").await;

    // S1：非空表加具名 CHECK 成功。
    exec_ok(&db, "ALTER TABLE emp ADD CONSTRAINT adult CHECK (age >= 18)").await;

    // 违反写 → 23514 点名约束与违反值；零副作用后满足写通过。
    expect_error_sqlstate(&db, "INSERT INTO emp VALUES (3, 5)", "adult", "23514").await;
    assert_eq!(
        query_json(&db, "SELECT COUNT(*) FROM emp").await,
        vec![vec![serde_json::json!(2)]],
        "rejected insert must leave row count unchanged"
    );
    expect_affected(&db, "INSERT INTO emp VALUES (3, 25)").await;

    // 五写口即时生效：UPDATE 违反 → 23514、原行保持。
    expect_error_sqlstate(&db, "UPDATE emp SET age = 5 WHERE id = 1", "adult", "23514").await;
    assert_eq!(
        query_json(&db, "SELECT age FROM emp WHERE id = 1").await,
        vec![vec![serde_json::json!(30)]],
        "rejected update must leave the row unchanged"
    );

    // S1：未具名自动名 `<table>_check`；已占用追加 `_2`。
    exec_ok(&db, "ALTER TABLE emp ADD CHECK (age < 200)").await;
    expect_error_sqlstate(&db, "INSERT INTO emp VALUES (4, 500)", "emp_check", "23514").await;
    exec_ok(&db, "ALTER TABLE emp ADD CHECK (id < 1000)").await;
    expect_error_sqlstate(&db, "INSERT INTO emp VALUES (1000, 66)", "emp_check_2", "23514").await;

    // S2：存量行违反 → 23514 点名约束与违反值；schema 与数据双零变化（重试
    // 成功即零副作用与可重试性的写入见证）。
    exec_ok(&db, "CREATE TABLE neg (id INT PRIMARY KEY, v INT)").await;
    expect_affected(&db, "INSERT INTO neg VALUES (1, -5)").await;
    expect_error_sqlstate(
        &db,
        "ALTER TABLE neg ADD CONSTRAINT nonneg CHECK (v >= 0)",
        "nonneg",
        "23514",
    )
    .await;
    assert_eq!(
        query_json(&db, "SELECT * FROM neg ORDER BY id").await,
        vec![vec![serde_json::json!(1), serde_json::json!(-5)]],
        "failed ADD CONSTRAINT must leave schema and data unchanged"
    );
    exec_ok(&db, "ALTER TABLE neg ADD CONSTRAINT nonneg CHECK (v >= -100)").await;
    expect_error_sqlstate(&db, "INSERT INTO neg VALUES (2, -200)", "nonneg", "23514").await;

    // S2：空表直通——加约束成功，此后违反写照常被拒。
    exec_ok(&db, "CREATE TABLE empty_t (id INT PRIMARY KEY, v INT)").await;
    exec_ok(&db, "ALTER TABLE empty_t ADD CONSTRAINT nonneg_empty CHECK (v >= 0)").await;
    expect_error_sqlstate(&db, "INSERT INTO empty_t VALUES (1, -1)", "nonneg_empty", "23514").await;

    // S3：与既有约束重名 → 计划期点名拒绝（建表期同文案族）零副作用——拒绝
    // 后 id=0 的写入仍通过，即重复约束未生效的见证。
    expect_error(
        &db,
        "ALTER TABLE emp ADD CONSTRAINT adult CHECK (id > 0)",
        "duplicate CHECK constraint name 'adult'",
    )
    .await;
    expect_affected(&db, "INSERT INTO emp VALUES (0, 99)").await;

    // S4：子查询/NOW/占位符/外表限定列/未知列 → 逐条计划期拒绝（编译单元既有
    // 能力名与错误合同）。
    expect_error(
        &db,
        "ALTER TABLE emp ADD CONSTRAINT sq CHECK (id IN (SELECT id FROM emp))",
        "CHECK SUBQUERY",
    )
    .await;
    expect_error(
        &db,
        "ALTER TABLE emp ADD CONSTRAINT ntw CHECK (NOW() < age)",
        "CHECK NONDETERMINISTIC FUNCTION NOW",
    )
    .await;
    expect_error(
        &db,
        "ALTER TABLE emp ADD CONSTRAINT ph CHECK (? > 0)",
        "CHECK PLACEHOLDER",
    )
    .await;
    expect_error(
        &db,
        "ALTER TABLE emp ADD CONSTRAINT fq CHECK (other.t > 0)",
        "CHECK FOREIGN TABLE REFERENCE",
    )
    .await;
    expect_error_sqlstate(
        &db,
        "ALTER TABLE emp ADD CONSTRAINT uc CHECK (zz > 0)",
        "zz",
        "42703",
    )
    .await;

    // 全部计划期拒绝后表照常可写（零副作用的写入见证）。
    expect_affected(&db, "INSERT INTO emp VALUES (7, 77)").await;

    // ADD CONSTRAINT 携带非 CHECK 形态 → UnsupportedConstraint 能力名点名拒绝
    // 零副作用。
    expect_error(
        &db,
        "ALTER TABLE emp ADD CONSTRAINT uq UNIQUE (age)",
        "UNIQUE in ADD CONSTRAINT",
    )
    .await;
    expect_error(
        &db,
        "ALTER TABLE emp ADD CONSTRAINT pk PRIMARY KEY (id)",
        "PRIMARY KEY in ADD CONSTRAINT",
    )
    .await;
    expect_error(
        &db,
        "ALTER TABLE emp ADD CONSTRAINT fk FOREIGN KEY (age) REFERENCES emp (id)",
        "FOREIGN KEY in ADD CONSTRAINT",
    )
    .await;
    expect_affected(&db, "INSERT INTO emp VALUES (8, 88)").await;

    db.close().await.unwrap();
}

// ===========================================================================
// T2 — DROP CONSTRAINT（R2/S5、S6）
// ===========================================================================

/// S5：按名删除成功，目标约束失效（此前被拒的写通过）、其余约束保留（照常
/// 拒绝违反写）；删除后可重新加入同名约束（声明序尾部）并立即生效。
/// S6：名字不存在 → 点名拒绝零副作用（删除后表照常可写）；IF EXISTS /
/// CASCADE 修饰 → 修饰面诚实化点名拒绝。
#[tokio::test]
async fn alter_drop_constraint_removes_and_names_missing() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    // 建表期表级 CHECK（既有机制，自动名 p_check）+ ALTER 期具名加入 tight。
    exec_ok(&db, "CREATE TABLE p (id INT PRIMARY KEY, v INT, CHECK (v > 0))").await;
    expect_affected(&db, "INSERT INTO p VALUES (1, 50)").await;
    exec_ok(&db, "ALTER TABLE p ADD CONSTRAINT tight CHECK (v < 100)").await;

    // S5：按名删除成功；目标约束失效、其余约束保留。
    exec_ok(&db, "ALTER TABLE p DROP CONSTRAINT tight").await;
    expect_affected(&db, "INSERT INTO p VALUES (2, 500)").await;
    expect_error_sqlstate(&db, "INSERT INTO p VALUES (3, -1)", "p_check", "23514").await;

    // S6：不存在 → 点名拒绝零副作用（拒绝后表照常可写）。
    expect_error(
        &db,
        "ALTER TABLE p DROP CONSTRAINT tight",
        "CHECK constraint 'tight' not found on table 'p'",
    )
    .await;
    expect_affected(&db, "INSERT INTO p VALUES (4, 60)").await;

    // 修饰面诚实化：IF EXISTS / CASCADE 点名拒绝。
    expect_error(
        &db,
        "ALTER TABLE p DROP CONSTRAINT IF EXISTS tight",
        "ALTER TABLE DROP CONSTRAINT IF EXISTS",
    )
    .await;
    expect_error(
        &db,
        "ALTER TABLE p DROP CONSTRAINT p_check CASCADE",
        "ALTER TABLE DROP CONSTRAINT CASCADE",
    )
    .await;

    // 删除后可重新加入同名约束（声明序尾部）——新约束立即生效。
    exec_ok(&db, "ALTER TABLE p ADD CONSTRAINT tight CHECK (v < 1000)").await;
    expect_affected(&db, "INSERT INTO p VALUES (5, 800)").await;
    expect_error_sqlstate(&db, "INSERT INTO p VALUES (6, 2000)", "tight", "23514").await;

    db.close().await.unwrap();
}

// ===========================================================================
// T3 — 建表期等价性与持久化往返闭合（R3/R4/S7）
// ===========================================================================

/// ADD CONSTRAINT 加入的约束与建表期对照约束在以下各面逐项无差别：写口违反
/// 23514、`close()` 重开保持、dump 渲染 `CONSTRAINT "名" CHECK (原文)`、
/// restore 重建后同样生效、二次 dump 幂等；DROP CONSTRAINT 移除后各面同步
/// 消失（restore 重建的库不再执行该约束）。
#[tokio::test]
async fn added_check_matches_table_level_check_across_writes_dump_restore() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("source.db");

    // 对照夹具：ref_t 建表期表级 CHECK（自动名 ref_t_check）；alt_t 同形
    // 约束经 ADD CONSTRAINT 加入（alt_check）。两表同数据。
    {
        let db = Database::open(&source).await.unwrap();
        exec_ok(&db, "CREATE TABLE ref_t (id INT PRIMARY KEY, v INT, CHECK (v > 0))").await;
        exec_ok(&db, "CREATE TABLE alt_t (id INT PRIMARY KEY, v INT)").await;
        expect_affected(&db, "INSERT INTO ref_t VALUES (1, 10)").await;
        expect_affected(&db, "INSERT INTO alt_t VALUES (1, 10)").await;
        exec_ok(&db, "ALTER TABLE alt_t ADD CONSTRAINT alt_check CHECK (v > 0)").await;

        // 写口等价：违反写双双 23514 点名各自约束；满足写通过。
        expect_error_sqlstate(&db, "INSERT INTO ref_t VALUES (2, 0)", "ref_t_check", "23514").await;
        expect_error_sqlstate(&db, "INSERT INTO alt_t VALUES (2, 0)", "alt_check", "23514").await;
        expect_affected(&db, "INSERT INTO ref_t VALUES (3, 7)").await;
        expect_affected(&db, "INSERT INTO alt_t VALUES (3, 7)").await;

        // close() 重开保持：两约束在重开后同样执行。
        db.close().await.unwrap();
    }
    {
        let db = Database::open(&source).await.unwrap();
        expect_error_sqlstate(&db, "INSERT INTO ref_t VALUES (4, -1)", "ref_t_check", "23514").await;
        expect_error_sqlstate(&db, "INSERT INTO alt_t VALUES (4, -1)", "alt_check", "23514").await;

        // dump 渲染：两约束均按 `CONSTRAINT "名" CHECK (原文)` 渲染。
        let dump = db.dump_sql().await.expect("dump_sql failed");
        assert!(
            dump.sql.contains("CONSTRAINT \"ref_t_check\" CHECK (v > 0)"),
            "table-level CHECK must render in dump: {:?}",
            dump.sql
        );
        assert!(
            dump.sql.contains("CONSTRAINT \"alt_check\" CHECK (v > 0)"),
            "ADD CONSTRAINT CHECK must render in dump: {:?}",
            dump.sql
        );

        // restore 重建（S7）：恢复进空库后 ADD CONSTRAINT 约束同样生效；
        // 渲染 → restore 幂等：二次 dump 文本稳定（restore 后未写入即 dump）。
        let restored = dir.path().join("restored.db");
        {
            let target = Database::open(&restored).await.unwrap();
            target.restore_sql(&dump.sql).await.expect("restore_sql failed");
            let dump2 = target.dump_sql().await.expect("second dump failed");
            assert_eq!(
                dump2.sql, dump.sql,
                "second dump must be byte-identical (render → restore idempotent)"
            );
            expect_error_sqlstate(
                &target,
                "INSERT INTO alt_t VALUES (5, 0)",
                "alt_check",
                "23514",
            )
            .await;
            expect_affected(&target, "INSERT INTO alt_t VALUES (5, 9)").await;
            target.close().await.unwrap();
        }

        // 移除半面：DROP CONSTRAINT 后 dump 不再含该约束；restore 重建的库
        // 不再执行它。
        exec_ok(&db, "ALTER TABLE alt_t DROP CONSTRAINT alt_check").await;
        let dump_after = db.dump_sql().await.expect("dump after drop failed");
        assert!(
            !dump_after.sql.contains("alt_check"),
            "dropped constraint must vanish from dump: {:?}",
            dump_after.sql
        );
        assert!(
            dump_after.sql.contains("CONSTRAINT \"ref_t_check\" CHECK (v > 0)"),
            "surviving constraint must keep rendering: {:?}",
            dump_after.sql
        );
        let restored2 = dir.path().join("restored2.db");
        let target = Database::open(&restored2).await.unwrap();
        target
            .restore_sql(&dump_after.sql)
            .await
            .expect("second restore failed");
        expect_affected(&target, "INSERT INTO alt_t VALUES (6, 0)").await;
        expect_error_sqlstate(
            &target,
            "INSERT INTO ref_t VALUES (6, 0)",
            "ref_t_check",
            "23514",
        )
        .await;
        target.close().await.unwrap();
        db.close().await.unwrap();
    }
}

// ===========================================================================
// T3-R1 / D19 — 崩溃边界：语句成功返回后、checkpoint 前崩溃，约束增删保持
// ===========================================================================

/// 崩溃模拟（drop_persistence_test.rs / rename_table_test.rs 先例同型）：WAL
/// shutdown（缓冲记录落盘）后 drop（不 close，脏页丢失）。
async fn crash(db: Database) {
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
    drop(db);
}

/// R4 崩溃半面（ADD 向）：ADD CONSTRAINT 成功返回后、checkpoint 前崩溃
/// （WAL 落盘、脏页丢失）→ 重开：新加约束仍生效（违反 INSERT 23514 点名）、
/// 既有约束与表定义不变（survivor 照常拒绝）、满足写通过——语句边界持久，
/// 与 create_table 的提交点刷盘纪律一致（D19）。
#[tokio::test]
async fn alter_add_check_persists_across_crash_before_checkpoint() {
    let dir = tempdir().unwrap();
    let path = db_path(&dir);

    // 探针：先让基线（表 + 行 + 既有约束）落盘，再让崩溃窗口只覆盖 ADD
    // CONSTRAINT 自身的目录写。
    {
        let db = Database::open(&path).await.unwrap();
        exec_ok(
            &db,
            "CREATE TABLE emp (id INT PRIMARY KEY, age INT, CHECK (age < 200))",
        )
        .await;
        expect_affected(&db, "INSERT INTO emp VALUES (1, 30)").await;
        db.close().await.unwrap();
    }

    let db = Database::open(&path).await.unwrap();
    exec_ok(
        &db,
        "ALTER TABLE emp ADD CONSTRAINT adult CHECK (age >= 18)",
    )
    .await;
    crash(db).await;

    let db = Database::open(&path).await.unwrap();
    // 新加约束跨崩溃保持：违反写 23514 点名 adult。
    expect_error_sqlstate(&db, "INSERT INTO emp VALUES (2, 5)", "adult", "23514").await;
    // 既有约束照常（表定义不变）：违反它的写同样 23514 点名 emp_check。
    expect_error_sqlstate(&db, "INSERT INTO emp VALUES (3, 500)", "emp_check", "23514").await;
    // 满足写通过；被拒写零副作用（行数只含两条满足行）。
    expect_affected(&db, "INSERT INTO emp VALUES (4, 30)").await;
    assert_eq!(
        query_json(&db, "SELECT COUNT(*) FROM emp").await,
        vec![vec![serde_json::json!(2)]],
        "rejected inserts must leave row count unchanged across crash-reopen"
    );
    db.close().await.unwrap();
}

/// R4 崩溃半面（DROP 向）：DROP CONSTRAINT 成功返回后、checkpoint 前崩溃
/// → 重开：移除保持（此前被 tight 拒绝的违反写通过）、其余约束照常（pos
/// 23514 点名）——约束删除不因崩溃回魂。
#[tokio::test]
async fn alter_drop_check_persists_across_crash_before_checkpoint() {
    let dir = tempdir().unwrap();
    let path = db_path(&dir);

    {
        let db = Database::open(&path).await.unwrap();
        exec_ok(&db, "CREATE TABLE p (id INT PRIMARY KEY, v INT)").await;
        expect_affected(&db, "INSERT INTO p VALUES (1, 50)").await;
        exec_ok(&db, "ALTER TABLE p ADD CONSTRAINT tight CHECK (v < 100)").await;
        exec_ok(&db, "ALTER TABLE p ADD CONSTRAINT pos CHECK (v > 0)").await;
        db.close().await.unwrap();
    }

    let db = Database::open(&path).await.unwrap();
    exec_ok(&db, "ALTER TABLE p DROP CONSTRAINT tight").await;
    crash(db).await;

    let db = Database::open(&path).await.unwrap();
    // 移除保持：崩溃前被 tight 拒绝的违反写（v=500）重开通过。
    expect_affected(&db, "INSERT INTO p VALUES (2, 500)").await;
    // 其余约束照常：违反 pos 的写 23514 点名。
    expect_error_sqlstate(&db, "INSERT INTO p VALUES (3, -1)", "pos", "23514").await;
    expect_affected(&db, "INSERT INTO p VALUES (4, 60)").await;
    db.close().await.unwrap();
}

// ===========================================================================
// T18 — CHECK 表达式嵌套深度上限与计划期点名拒绝（R19/S31，D21/A14）
// ===========================================================================

/// S31（R19/D21/A14）：500 子句扁平 OR 链（S31 现场形态）嵌套深度 > 16 →
/// `ALTER TABLE … ADD CONSTRAINT … CHECK` 计划期点名拒绝——SQLSTATE 0A000、
/// 文案点名约束名与表名与上限 16 并指路 IN 改写；语句零副作用（拒绝后表
/// 照常可写、约束未生效），进程存活不因栈溢出 abort。
///
/// 修复前本用例使测试进程在 CHECK 物化/编译递归中栈溢出 abort（SIGABRT，
/// S31 缺陷签名）——RED 形态为进程崩溃非断言失败，一次性观察在案。
#[tokio::test]
async fn deep_check_expression_rejected_by_depth_limit_not_crash() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)").await;

    let expr = std::iter::repeat("v <> 0")
        .take(500)
        .collect::<Vec<_>>()
        .join(" OR ");
    let sql = format!("ALTER TABLE t ADD CONSTRAINT deep CHECK ({expr})");
    match db.execute_sql(&sql).await {
        Err(e) => {
            assert_eq!(
                e.sqlstate.as_deref(),
                Some("0A000"),
                "deep CHECK must be rejected via UnsupportedExpression 0A000"
            );
            for needle in ["deep", "'t'", "depth limit of 16", "IN"] {
                assert!(
                    e.message.contains(needle),
                    "rejection must contain {needle:?}, got: {}",
                    e.message
                );
            }
        }
        other => panic!("expected depth-limit rejection, got {other:?}"),
    }

    // 零副作用：约束未生效——v = 0 违反 `v <> 0`，若约束已存在此写必被拒。
    expect_affected(&db, "INSERT INTO t VALUES (1, 0)").await;

    db.close().await.unwrap();
}

/// S31 建表期通路（R19/D21/A14）：表级 `CONSTRAINT … CHECK` 与列级
/// `… CHECK` 两提取臂的 500 子句超限表达式同面计划期点名拒绝（0A000、
/// 点名约束与表与上限）；语句零副作用——两表都未创建（INSERT 42P01）。
#[tokio::test]
async fn deep_check_expression_create_table_rejected_by_depth_limit_not_crash() {
    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    // 表级 CHECK 提取臂。
    let expr = std::iter::repeat("v <> 0")
        .take(500)
        .collect::<Vec<_>>()
        .join(" OR ");
    let sql = format!(
        "CREATE TABLE deep_t (id INT PRIMARY KEY, v INT, CONSTRAINT deep_ck CHECK ({expr}))"
    );
    match db.execute_sql(&sql).await {
        Err(e) => {
            assert_eq!(e.sqlstate.as_deref(), Some("0A000"), "SQLSTATE of {sql:?}");
            for needle in ["deep_ck", "'deep_t'", "depth limit of 16"] {
                assert!(
                    e.message.contains(needle),
                    "rejection must contain {needle:?}, got: {}",
                    e.message
                );
            }
        }
        other => panic!("expected depth-limit rejection, got {other:?}"),
    }
    // 零副作用：表未创建。
    expect_error_sqlstate(&db, "INSERT INTO deep_t VALUES (1, 0)", "deep_t", "42P01").await;

    // 列级 CHECK 提取臂（自动名 `deep_col_v_check`）。
    let sql = format!("CREATE TABLE deep_col (id INT PRIMARY KEY, v INT CHECK ({expr}))");
    match db.execute_sql(&sql).await {
        Err(e) => {
            assert_eq!(e.sqlstate.as_deref(), Some("0A000"), "SQLSTATE of {sql:?}");
            for needle in ["deep_col_v_check", "'deep_col'", "depth limit of 16"] {
                assert!(
                    e.message.contains(needle),
                    "rejection must contain {needle:?}, got: {}",
                    e.message
                );
            }
        }
        other => panic!("expected depth-limit rejection, got {other:?}"),
    }
    expect_error_sqlstate(&db, "INSERT INTO deep_col VALUES (1, 0)", "deep_col", "42P01").await;

    db.close().await.unwrap();
}

/// 浅链控制组（A14 上限内行为逐字节不变）：8 子句扁平 OR 链（深度 8 ≤ 16）
/// 声明成功；写口求值生效（链外值 23514 点名拒绝、链内值通过）；`close()`
/// 重开保持——约束持久化且写路径再编译在同一守卫上限内照常执行。
#[tokio::test]
async fn shallow_or_chain_check_declares_enforces_and_persists() {
    let dir = tempdir().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open(&path).await.unwrap();
        exec_ok(&db, "CREATE TABLE c (id INT PRIMARY KEY, v INT)").await;
        // CHECK (v = 1 OR … OR v = 8)：8 层容器构造（原子比较计 1 层）。
        let expr = (1..=8)
            .map(|n| format!("v = {n}"))
            .collect::<Vec<_>>()
            .join(" OR ");
        exec_ok(
            &db,
            &format!("ALTER TABLE c ADD CONSTRAINT shallow CHECK ({expr})"),
        )
        .await;
        expect_error_sqlstate(&db, "INSERT INTO c VALUES (1, 9)", "shallow", "23514").await;
        expect_affected(&db, "INSERT INTO c VALUES (2, 3)").await;
        db.close().await.unwrap();
    }
    {
        let db = Database::open(&path).await.unwrap();
        // 重开保持：约束照常执行（写路径 compile_table_checks → compile_check
        // 守卫上限内通行，求值语义不变）。
        expect_error_sqlstate(&db, "INSERT INTO c VALUES (3, 100)", "shallow", "23514").await;
        expect_affected(&db, "INSERT INTO c VALUES (4, 8)").await;
        db.close().await.unwrap();
    }
}

// ===========================================================================
// CLI 真二进制端到端（T1/T2 各一条 + S7 真二进制往返；依赖 `cli` feature）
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

    /// T1 真实 CLI 端到端：`rtsql new` → 建表插数 → ADD CONSTRAINT → 违反
    /// INSERT 报错含 23514 → `rtsql schema` 渲染含 `CONSTRAINT "c1" CHECK`。
    #[test]
    fn cli_add_check_end_to_end() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("db")).unwrap();

        let out = run_cli(dir.path(), &["new", "app"]);
        assert_eq!(out.code, Some(0), "rtsql new failed: {}", out.stderr);

        let out = run_cli(
            dir.path(),
            &["app", "CREATE TABLE t (id INT PRIMARY KEY, v INT); INSERT INTO t VALUES (1, 10)"],
        );
        assert_eq!(out.code, Some(0), "seed failed: {}", out.stderr);

        let out = run_cli(
            dir.path(),
            &["app", "ALTER TABLE t ADD CONSTRAINT c1 CHECK (v > 0)"],
        );
        assert_eq!(out.code, Some(0), "ADD CONSTRAINT failed: {}", out.stderr);

        let out = run_cli(dir.path(), &["app", "INSERT INTO t VALUES (2, -5)"]);
        assert_eq!(out.code, Some(3), "violating insert must fail: {:?}", out.stdout);
        assert!(
            out.stderr.contains("23514") && out.stderr.contains("c1"),
            "stderr must carry SQLSTATE 23514 and the constraint name: {:?}",
            out.stderr
        );

        let out = run_cli(dir.path(), &["schema", "app"]);
        assert_eq!(out.code, Some(0), "schema failed: {}", out.stderr);
        assert!(
            out.stdout.contains("CONSTRAINT \"c1\" CHECK (v > 0)"),
            "schema must render the added constraint: {:?}",
            out.stdout
        );
    }

    /// T2 真实 CLI 端到端：删除 S1 加入的 c1 → 违反 INSERT 通过 → `rtsql
    /// schema` 渲染不含 c1。
    #[test]
    fn cli_drop_check_end_to_end() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("db")).unwrap();

        let out = run_cli(dir.path(), &["new", "app"]);
        assert_eq!(out.code, Some(0), "rtsql new failed: {}", out.stderr);

        let out = run_cli(
            dir.path(),
            &[
                "app",
                "CREATE TABLE t (id INT PRIMARY KEY, v INT); INSERT INTO t VALUES (1, 10); \
                 ALTER TABLE t ADD CONSTRAINT c1 CHECK (v > 0)",
            ],
        );
        assert_eq!(out.code, Some(0), "seed failed: {}", out.stderr);

        let out = run_cli(dir.path(), &["app", "ALTER TABLE t DROP CONSTRAINT c1"]);
        assert_eq!(out.code, Some(0), "DROP CONSTRAINT failed: {}", out.stderr);

        // 此前被拒的违反写现在通过（退出码 0）。
        let out = run_cli(dir.path(), &["app", "INSERT INTO t VALUES (2, -5)"]);
        assert_eq!(out.code, Some(0), "violating insert must pass after drop: {}", out.stderr);

        let out = run_cli(dir.path(), &["schema", "app"]);
        assert_eq!(out.code, Some(0), "schema failed: {}", out.stderr);
        assert!(
            !out.stdout.contains("c1"),
            "schema must no longer render the dropped constraint: {:?}",
            out.stdout
        );
    }

    /// S7 真二进制往返：`rtsql dump` 输出重定向文件 → `rtsql restore` 进新库
    /// → 重放违反写断言 23514。
    #[test]
    fn cli_dump_restore_roundtrip_enforces_added_check() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("db")).unwrap();

        let out = run_cli(dir.path(), &["new", "app"]);
        assert_eq!(out.code, Some(0), "rtsql new failed: {}", out.stderr);

        let out = run_cli(
            dir.path(),
            &[
                "app",
                "CREATE TABLE t (id INT PRIMARY KEY, v INT); INSERT INTO t VALUES (1, 10); \
                 ALTER TABLE t ADD CONSTRAINT c1 CHECK (v > 0)",
            ],
        );
        assert_eq!(out.code, Some(0), "seed failed: {}", out.stderr);

        // dump → 重定向文件（shell 不可用，读 stdout 后落盘——同一真实输出）。
        let out = run_cli(dir.path(), &["dump", "app"]);
        assert_eq!(out.code, Some(0), "dump failed: {}", out.stderr);
        let dump_file = dir.path().join("dump.sql");
        std::fs::write(&dump_file, &out.stdout).unwrap();

        // restore 进新库。
        let out = run_cli(dir.path(), &["new", "back"]);
        assert_eq!(out.code, Some(0), "rtsql new back failed: {}", out.stderr);
        let dump_arg = dump_file.to_str().unwrap().to_string();
        let out = run_cli(dir.path(), &["restore", "back", &dump_arg]);
        assert_eq!(out.code, Some(0), "restore failed: {}", out.stderr);

        // 重放违反写：restore 重建的约束照常 23514。
        let out = run_cli(dir.path(), &["back", "INSERT INTO t VALUES (2, -5)"]);
        assert_eq!(out.code, Some(3), "violating insert must fail after restore");
        assert!(
            out.stderr.contains("23514") && out.stderr.contains("c1"),
            "stderr must carry SQLSTATE 23514 and the constraint name: {:?}",
            out.stderr
        );
    }
}
