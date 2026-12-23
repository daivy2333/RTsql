//! MS65 Iteration 003 — ADD COLUMN 带 PRIMARY KEY / UNIQUE（T11，R12/S25）
//!
//! change: 2026-12-05-ms65-table-definition-evolution
//!
//! T11：计划矩阵放开（列级 UNIQUE / PRIMARY KEY）、存量行校验（违反零副作用
//! 点名拒绝；新列初值 = 声明 DEFAULT 或 NULL）、唯一树全量回填与登记（INT
//! positional 双轨 / 非 INT 扩展节）、PK 身份迁移、持久化往返（close 重开、
//! dump→restore 真二进制）。
//!
//! 判定全部走真实入口（lib API `Database::open` + `execute_sql` → `Response`；
//! dump→restore 走 `rtsql` 真二进制）。全部串行 `--test-threads=1`。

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

/// R12/S25（T11 First test）：ADD COLUMN 带 UNIQUE 全链——空表加列成功、
/// 写口唯一性生效（重复拒绝零副作用、NULL 豁免、UPSERT 冲突目标拾取）、
/// INT 新列落 positional 段 + TEXT 新列落扩展节（同表双轨登记面）、存量行
/// 校验（非空 DEFAULT 单值 × 多行必然违反 → 拒绝表不变零副作用；单行
/// DEFAULT 通过）、NULL PK 存量校验拒绝、close 重开与 dump→restore 保持。
#[tokio::test]
async fn add_column_pk_unique_existing_rows_checked_and_backfilled() {
    use std::process::{Command, Stdio};

    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    // ---- 主面：空表 INT 新列 UNIQUE（positional 双轨） ----
    to_response(db.execute_sql("CREATE TABLE tu (a INT)").await);
    // （RED 观察点：实现前计划期 "UNIQUE in ADD COLUMN" 点名拒绝）
    expect_affected(&db, "ALTER TABLE tu ADD COLUMN b INT UNIQUE", 0).await;
    expect_affected(&db, "INSERT INTO tu VALUES (1, 1)", 1).await;
    expect_affected(&db, "INSERT INTO tu VALUES (2, 2)", 1).await;
    // 重复值：点名拒绝、零副作用（b=1 与存量行冲突；a 取新值免隐式首列
    // 主键通道干扰）。
    expect_error(&db, "INSERT INTO tu VALUES (10, 1)", "Duplicate key").await;
    expect_count(&db, "tu", 2).await;
    // NULL 豁免：多个 NULL 共存。
    expect_affected(&db, "INSERT INTO tu VALUES (3, NULL)", 1).await;
    expect_affected(&db, "INSERT INTO tu VALUES (4, NULL)", 1).await;
    expect_count(&db, "tu", 4).await;
    // UPSERT 冲突目标（登记面自动拾取；Column 臂单列条目优先——T16 修订
    // 执行依据同面在 ADD COLUMN 登记上的见证）：b=1 冲突命中 → DO NOTHING。
    expect_affected(
        &db,
        "INSERT INTO tu VALUES (11, 1) ON CONFLICT (b) DO NOTHING",
        0,
    )
    .await;
    expect_count(&db, "tu", 4).await;

    // ---- 同表 TEXT 新列 UNIQUE（扩展节双轨）：非 INT 新列追加扩展登记 ----
    expect_affected(&db, "ALTER TABLE tu ADD COLUMN e TEXT UNIQUE", 0).await;
    expect_affected(&db, "INSERT INTO tu VALUES (5, NULL, 'x')", 1).await;
    expect_error(&db, "INSERT INTO tu VALUES (6, NULL, 'x')", "Duplicate key").await;
    expect_count(&db, "tu", 5).await;
    expect_affected(&db, "INSERT INTO tu VALUES (7, NULL, NULL)", 1).await;
    expect_affected(&db, "INSERT INTO tu VALUES (8, NULL, NULL)", 1).await;
    expect_count(&db, "tu", 7).await;

    // ---- 登记面：tu 一条 positional 根（b，序号 1）+ 一条扩展条目（e，序号 2） ----
    let rows = db.table_manager.catalog().scan_tables().await.unwrap();
    let tu = rows.iter().find(|r| r.table_name == "tu").unwrap();
    assert_eq!(
        tu.unique_roots.len(),
        1,
        "tu: one positional root for INT column b"
    );
    assert_eq!(
        tu.unique_constraints.len(),
        1,
        "tu: one extended entry for TEXT column e"
    );
    assert_eq!(tu.unique_constraints[0].columns, vec![2], "tu: e ordinal");

    // ---- 存量行校验：非空 DEFAULT 单值 × 多行必然违反 → 拒绝表不变 ----
    to_response(db.execute_sql("CREATE TABLE tg (x INT)").await);
    expect_affected(&db, "INSERT INTO tg VALUES (1)", 1).await;
    expect_affected(&db, "INSERT INTO tg VALUES (2)", 1).await;
    expect_error(
        &db,
        "ALTER TABLE tg ADD COLUMN d INT DEFAULT 7 UNIQUE",
        "Duplicate key",
    )
    .await;
    expect_count(&db, "tg", 2).await;
    // 零副作用证明：拒绝后同表可继续加列（NULL 初值豁免 → 成功）。
    expect_affected(&db, "ALTER TABLE tg ADD COLUMN d INT UNIQUE", 0).await;
    expect_count(&db, "tg", 2).await;

    // ---- 存量行校验：单行 DEFAULT 通过（A11 按校验判定） ----
    to_response(db.execute_sql("CREATE TABLE ts (x INT)").await);
    expect_affected(&db, "INSERT INTO ts VALUES (1)", 1).await;
    expect_affected(&db, "ALTER TABLE ts ADD COLUMN d INT DEFAULT 5 UNIQUE", 0).await;
    // 存量行 d=5 入树 → 新写同值拒绝。
    expect_error(&db, "INSERT INTO ts VALUES (2, 5)", "Duplicate key").await;
    expect_affected(&db, "INSERT INTO ts VALUES (3, 6)", 1).await;
    expect_count(&db, "ts", 2).await;

    // ---- 存量行校验：NULL PK 拒绝（非空表无 DEFAULT → 初值 NULL 违反主键） ----
    to_response(db.execute_sql("CREATE TABLE tn (x INT)").await);
    expect_affected(&db, "INSERT INTO tn VALUES (1)", 1).await;
    expect_error(
        &db,
        "ALTER TABLE tn ADD COLUMN k INT PRIMARY KEY",
        "NOT NULL",
    )
    .await;
    expect_count(&db, "tn", 1).await;
    // 零副作用证明：拒绝后同表可继续加 UNIQUE 列（NULL 初值豁免 → 成功）。
    expect_affected(&db, "ALTER TABLE tn ADD COLUMN k2 INT UNIQUE", 0).await;

    // ---- close 重开：加列唯一性保持（positional + 扩展双轨读回） ----
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
    drop(db);
    let db2 = Database::open(&db_path(&dir)).await.unwrap();
    expect_error(&db2, "INSERT INTO tu VALUES (9, 1, 'z')", "Duplicate key").await;
    expect_error(
        &db2,
        "INSERT INTO tu VALUES (9, NULL, 'x')",
        "Duplicate key",
    )
    .await;
    expect_count(&db2, "tu", 7).await;
    expect_count(&db2, "ts", 2).await;
    db2.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
    drop(db2);

    // ---- dump → restore：真二进制往返保持强制 ----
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
    let db_str = dir.path().join("test").to_str().unwrap().to_string();
    let dump = run_cli(&["dump", &db_str]);
    assert_eq!(dump.0, 0, "dump failed: {}", dump.2);
    assert!(
        dump.1.contains("\"b\" INTEGER UNIQUE"),
        "dump must render the added INT UNIQUE column: {:?}",
        dump.1
    );
    assert!(
        dump.1.contains("\"e\" TEXT UNIQUE"),
        "dump must render the added TEXT UNIQUE column: {:?}",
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
    let (code, _, stderr) = run_cli(&[restored_str, "INSERT INTO \"tu\" VALUES (9, 1, 'z')"]);
    assert_ne!(
        code, 0,
        "duplicate added-column UNIQUE must be rejected after restore: {stderr}"
    );
    let (code, _, stderr) = run_cli(&[restored_str, "INSERT INTO \"tu\" VALUES (9, NULL, 'x')"]);
    assert_ne!(
        code, 0,
        "duplicate extended UNIQUE must be rejected after restore: {stderr}"
    );
    let (code, stdout, stderr) = run_cli(&["check", restored_str]);
    assert_eq!(code, 0, "check failed: {stdout} {stderr}");
}

/// R12/S25（T11 变体）：ADD COLUMN 带 PRIMARY KEY——PK 身份迁移（空表主
/// 路径；写口 PK 门在新列生效、旧隐式首列主键身份随迁移让位）、单行
/// DEFAULT TEXT PK 通过（存量校验判定）、close 重开保持、dump 渲染主键与
/// restore 重建生效。
#[tokio::test]
async fn add_column_pk_migrates_identity_and_enforced() {
    use std::process::{Command, Stdio};

    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    // ---- 空表带 PK 加列成功（隐式 INT 首列 → 新显式列身份迁移） ----
    to_response(db.execute_sql("CREATE TABLE tp (a INT)").await);
    // （RED 观察点：实现前计划期 "PRIMARY KEY in ADD COLUMN" 点名拒绝）
    expect_affected(&db, "ALTER TABLE tp ADD COLUMN id INT PRIMARY KEY", 0).await;
    expect_affected(&db, "INSERT INTO tp VALUES (10, 1)", 1).await;
    expect_affected(&db, "INSERT INTO tp VALUES (20, 2)", 1).await;
    // PK 门在新列生效：重复 id 拒绝零副作用。
    expect_error(&db, "INSERT INTO tp VALUES (30, 1)", "Duplicate key").await;
    expect_count(&db, "tp", 2).await;
    // 身份已迁移：旧隐式首列不再是主键（同值合法）。
    expect_affected(&db, "INSERT INTO tp VALUES (10, 3)", 1).await;
    expect_count(&db, "tp", 3).await;

    // ---- 登记面：catalog 表行 pk 身份指向新列 ----
    let rows = db.table_manager.catalog().scan_tables().await.unwrap();
    let tp = rows.iter().find(|r| r.table_name == "tp").unwrap();
    assert_eq!(
        tp.pk_column, "id",
        "tp: pk identity migrated to the added column"
    );

    // ---- 单行 DEFAULT TEXT PK 通过（非空表存量校验判定；非 INT 主键派生键） ----
    to_response(db.execute_sql("CREATE TABLE tq (a INT)").await);
    expect_affected(&db, "INSERT INTO tq VALUES (1)", 1).await;
    expect_affected(
        &db,
        "ALTER TABLE tq ADD COLUMN k TEXT DEFAULT 'v' PRIMARY KEY",
        0,
    )
    .await;
    expect_error(&db, "INSERT INTO tq VALUES (2, 'v')", "Duplicate key").await;
    expect_affected(&db, "INSERT INTO tq VALUES (3, 'w')", 1).await;
    expect_count(&db, "tq", 2).await;

    // ---- close 重开：迁移后的 PK 门保持 ----
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
    drop(db);
    let db2 = Database::open(&db_path(&dir)).await.unwrap();
    expect_error(&db2, "INSERT INTO tp VALUES (40, 1)", "Duplicate key").await;
    expect_count(&db2, "tp", 3).await;
    expect_error(&db2, "INSERT INTO tq VALUES (4, 'v')", "Duplicate key").await;
    expect_count(&db2, "tq", 2).await;
    db2.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
    drop(db2);

    // ---- dump → restore：主键渲染与重建生效 ----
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
    let db_str = dir.path().join("test").to_str().unwrap().to_string();
    let dump = run_cli(&["dump", &db_str]);
    assert_eq!(dump.0, 0, "dump failed: {}", dump.2);
    assert!(
        dump.1.contains("PRIMARY KEY"),
        "dump must render the migrated primary key: {:?}",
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
    let (code, _, stderr) = run_cli(&[restored_str, "INSERT INTO \"tp\" VALUES (40, 1)"]);
    assert_ne!(
        code, 0,
        "migrated primary key must be rejected after restore: {stderr}"
    );
    let (code, stdout, stderr) = run_cli(&["check", restored_str]);
    assert_eq!(code, 0, "check failed: {stdout} {stderr}");
}

/// R13/S26（T12 First test）：ADD COLUMN 带 FOREIGN KEY——空子表加列成功、
/// 存量行引用存在性校验（NULL 初值豁免放行 / DEFAULT 引用缺失拒绝表不变
/// 零副作用）、声明矩阵复用（父表缺失 / 被引用列无 PK/UNIQUE / 类型失配
/// 计划期点名）、写口 23503 生效、close 重开保持、dump→restore 重建生效。
#[tokio::test]
async fn add_column_fk_existing_rows_checked_and_enforced() {
    use std::process::{Command, Stdio};

    let dir = tempdir().unwrap();
    let db = Database::open(&db_path(&dir)).await.unwrap();

    // 父表：被引用列 = 显式单列 PK。
    to_response(
        db.execute_sql("CREATE TABLE p (id INT PRIMARY KEY, v INT)")
            .await,
    );
    expect_affected(&db, "INSERT INTO p VALUES (1, 10)", 1).await;
    expect_affected(&db, "INSERT INTO p VALUES (2, 20)", 1).await;

    // ---- 主面：空子表加列成功（RED 观察点：实现前计划期
    //      "FOREIGN KEY in ADD COLUMN" 点名拒绝） ----
    to_response(db.execute_sql("CREATE TABLE c (x INT)").await);
    expect_affected(&db, "ALTER TABLE c ADD COLUMN pid INT REFERENCES p(id)", 0).await;
    expect_affected(&db, "INSERT INTO c VALUES (10, 1)", 1).await;
    expect_affected(&db, "INSERT INTO c VALUES (20, 2)", 1).await;
    // 写口门：引用缺失 23503 点名拒绝零副作用。
    expect_error(&db, "INSERT INTO c VALUES (30, 3)", "FOREIGN KEY").await;
    expect_count(&db, "c", 2).await;
    // NULL 豁免沿 FK 门既有语义。
    expect_affected(&db, "INSERT INTO c VALUES (40, NULL)", 1).await;
    expect_count(&db, "c", 3).await;

    // ---- 存量行校验：DEFAULT 引用缺失 → 拒绝表不变零副作用 ----
    to_response(db.execute_sql("CREATE TABLE c2 (x INT)").await);
    expect_affected(&db, "INSERT INTO c2 VALUES (1)", 1).await;
    expect_error(
        &db,
        "ALTER TABLE c2 ADD COLUMN pid INT DEFAULT 9 REFERENCES p(id)",
        "FOREIGN KEY",
    )
    .await;
    expect_count(&db, "c2", 1).await;
    // 零副作用证明：拒绝后同表可继续加 FK 列（NULL 初值豁免 → 成功）。
    expect_affected(&db, "ALTER TABLE c2 ADD COLUMN pid INT REFERENCES p(id)", 0).await;
    expect_count(&db, "c2", 1).await;

    // ---- 声明矩阵复用（计划期点名拒绝） ----
    to_response(db.execute_sql("CREATE TABLE c3 (x INT)").await);
    // 矩阵 (1)：父表缺失。
    expect_error(
        &db,
        "ALTER TABLE c3 ADD COLUMN pid INT REFERENCES k_missing(m)",
        "non-existent",
    )
    .await;
    // 矩阵 (2)：被引用列组合非父表 PK/登记 UNIQUE。
    to_response(db.execute_sql("CREATE TABLE p2 (a INT, b INT)").await);
    expect_error(
        &db,
        "ALTER TABLE c3 ADD COLUMN pid INT REFERENCES p2(a)",
        "no PRIMARY KEY or UNIQUE",
    )
    .await;
    // 矩阵 (3)：类型族失配。
    expect_error(
        &db,
        "ALTER TABLE c3 ADD COLUMN pid TEXT REFERENCES p(id)",
        "type does not match",
    )
    .await;
    // 拒绝零副作用：c3 未被污染，合法加列仍可用。
    expect_affected(&db, "ALTER TABLE c3 ADD COLUMN pid INT REFERENCES p(id)", 0).await;

    // ---- close 重开：FK 门保持 ----
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
    drop(db);
    let db2 = Database::open(&db_path(&dir)).await.unwrap();
    expect_error(&db2, "INSERT INTO c VALUES (50, 3)", "FOREIGN KEY").await;
    expect_count(&db2, "c", 3).await;
    db2.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
    drop(db2);

    // ---- dump → restore：FK 渲染与重建生效（真二进制） ----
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
    let db_str = dir.path().join("test").to_str().unwrap().to_string();
    let dump = run_cli(&["dump", &db_str]);
    assert_eq!(dump.0, 0, "dump failed: {}", dump.2);
    assert!(
        dump.1.contains("REFERENCES \"p\""),
        "dump must render the added foreign key: {:?}",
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
    let (code, _, stderr) = run_cli(&[restored_str, "INSERT INTO \"c\" VALUES (60, 3)"]);
    assert_ne!(
        code, 0,
        "added foreign key must be enforced after restore: {stderr}"
    );
    let (code, stdout, stderr) = run_cli(&["check", restored_str]);
    assert_eq!(code, 0, "check failed: {stdout} {stderr}");
}
