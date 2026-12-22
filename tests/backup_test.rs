//! MS62 Iteration 001 / Cycle 000（change
//! ms62-quiesced-backup-and-single-writer-guard）：`Database::backup_to`
//! 停写备份 lib 面（R5；S2/S4/S5/S6/S9/S10）。
//!
//! 目标语义（Iteration 001 Task Definition T5）：
//! - 停写窗口（write_gate → session_gate → quiesce → 九步）内产出单一
//!   `.db` 完整字节副本并返回窗口内逐基表行数取样；
//! - 并发写：备份持锁期间写语句在入口等待（S5）、在途 auto-commit DML
//!   先提交 backup 排其后（S6）、future 被丢弃后刷盘循环恢复（S4）；
//! - 守卫：readonly / `:memory:` / 未决组 / dest 已存在四类点名拒绝，
//!   零文件副作用（S9/S10）；
//! - kill -9 尾部态备份行数 = 重开源库观测真值（S2）。

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::time::Duration;

use tempfile::TempDir;

use rtsql::database::Database;
use rtsql::executor::ddl_commit_window::{arm_ddl_commit_window, CommitWindowGate};
use rtsql::result::SqlOutcome;
use rtsql::Value;

fn db_path(dir: &TempDir) -> PathBuf {
    dir.path().join("src.db")
}

fn copy_path(dir: &TempDir) -> PathBuf {
    dir.path().join("copy.db")
}

async fn exec_ok(db: &Database, sql: &str) {
    db.execute_sql(sql)
        .await
        .unwrap_or_else(|e| panic!("statement failed: {sql:?} -> {e}"));
}

async fn count_rows(db: &Database, table: &str) -> u64 {
    match db.execute_sql(&format!("SELECT COUNT(*) FROM \"{table}\"")).await {
        Ok(SqlOutcome::Rows { rows, .. }) => {
            assert_eq!(rows.len(), 1, "COUNT(*) must yield exactly one row");
            match rows[0][0] {
                Value::Int(n) => n.max(0) as u64,
                ref other => panic!("COUNT(*) must return Int, got {other:?}"),
            }
        }
        Ok(other) => panic!("expected rows, got {other:?}"),
        Err(e) => panic!("count failed for {table}: {e}"),
    }
}

/// close 只停恢复循环并做 checkpoint；文件锁随 `Database` drop 释放——
/// 重开前必须先让句柄离场（夹具纪律，`wal_pair_integrity_test` 先例）。
async fn close_and_release(db: Database) {
    db.close()
        .await
        .unwrap_or_else(|e| panic!("close failed: {e}"));
    drop(db);
}

async fn seed_baseline(db: &Database, rows: i64) {
    exec_ok(db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    for i in 0..rows {
        exec_ok(db, &format!("INSERT INTO t VALUES ({i}, {i})")).await;
    }
}

const ANCHOR_TIMEOUT: Duration = Duration::from_secs(10);

/// 把一条 DDL 停在「提交完成 → 目录应用」窗口内（夹具失效即失败）。
async fn park_at_commit_window<F>(statement: &mut Pin<Box<F>>, gate: &CommitWindowGate)
where
    F: Future<Output = Result<SqlOutcome, rtsql::result::SqlError>>,
{
    let mut anchor = Box::pin(async {
        tokio::time::timeout(ANCHOR_TIMEOUT, async {
            loop {
                if gate.reached() {
                    return true;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect(
            "the commit-window anchor must be reachable: the fixture statement did not reach it in time",
        )
    });
    tokio::select! {
        biased;
        _ = &mut anchor => {}
        outcome = &mut *statement => panic!(
            "statement finished before the commit window was reached: {outcome:?}"
        ),
    }
}

/// T5 First test（S5/A6 核心，时序敏感类固定重复 20 次取结果）：并发写下
/// backup_to 产出完整副本——副本（open_readonly 打开，走 000 检测面）含
/// 窗口态基线行、不含窗口内并发行；Summary 行数 = 窗口态；备份返回后该
/// INSERT 落地、源库可见。
#[tokio::test]
async fn backup_to_produces_complete_copy_under_concurrent_write() {
    for _ in 0..20 {
        let dir = TempDir::new().unwrap();
        let dest = copy_path(&dir);
        let db = Database::open(&db_path(&dir)).await.unwrap();
        seed_baseline(&db, 5).await;

        let backup_task = {
            let db = db.clone();
            let dest = dest.clone();
            tokio::spawn(async move { db.backup_to(&dest).await })
        };
        let write_task = {
            let db = db.clone();
            tokio::spawn(async move {
                db.execute_sql("INSERT INTO t VALUES (100, 100)").await
            })
        };

        let summary = backup_task
            .await
            .unwrap()
            .expect("backup_to must succeed");
        write_task
            .await
            .expect("join")
            .expect("concurrent insert must land after backup");

        assert_eq!(
            summary.table_rows.get("t"),
            Some(&5),
            "summary must sample the window state (baseline rows only)"
        );

        let copy = Database::open_readonly(&dest)
            .await
            .expect("copy must open through the open-time detection face");
        assert_eq!(count_rows(&copy, "t").await, 5, "copy holds baseline rows");
        assert!(
            !copy_has_id(&copy, 100).await,
            "copy must not contain the in-window concurrent row"
        );
        close_and_release(copy).await;

        assert_eq!(
            count_rows(&db, "t").await,
            6,
            "the concurrent insert lands after backup returns"
        );
        close_and_release(db).await;
    }
}

async fn copy_has_id(copy: &Database, id: i64) -> bool {
    match copy
        .execute_sql(&format!("SELECT COUNT(*) FROM t WHERE id = {id}"))
        .await
        .expect("probe query")
    {
        SqlOutcome::Rows { rows, .. } => matches!(rows[0][0], Value::Int(n) if n > 0),
        other => panic!("expected rows, got {other:?}"),
    }
}

/// S2/A6（kill -9 尾部态）：崩溃尾部库备份行数 = 重开源库观测行数真值
/// （真值取自重开后的恢复会话，副本比对同一真值，不引入第二真值源）。
#[tokio::test]
async fn backup_after_crash_tail_matches_reopened_truth() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    let dest = copy_path(&dir);

    // kill -9 尾部夹具（check_command_test seed_pending_wal 纪律）：写 WAL、
    // 停刷盘循环、drop 不 close——库携带未 checkpoint 尾部存活。
    let db = Database::open(&path).await.unwrap();
    exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    for i in 0..10 {
        exec_ok(&db, &format!("INSERT INTO t VALUES ({i}, {i})")).await;
    }
    db.checkpoint().await.unwrap();
    for i in 10..15 {
        exec_ok(&db, &format!("INSERT INTO t VALUES ({i}, {i})")).await;
    }
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
    drop(db);

    // 真值基准：重开源库（恢复重放后）观测行数。
    let truth_db = Database::open(&path).await.unwrap();
    let truth = count_rows(&truth_db, "t").await;
    assert_eq!(truth, 15, "fixture: recovery must replay the tail");

    // 同一真值：备份副本行数比对（备份窗口强制 checkpoint 折叠尾部）。
    let summary = truth_db.backup_to(&dest).await.expect("backup_to");
    assert_eq!(
        summary.table_rows.get("t"),
        Some(&truth),
        "summary rows must equal the reopened-source truth"
    );
    let copy = Database::open_readonly(&dest).await.expect("copy opens");
    assert_eq!(count_rows(&copy, "t").await, truth);
    close_and_release(copy).await;
    close_and_release(truth_db).await;
}

/// S9（三类）+ S10（dest 已存在）：点名拒绝、零覆盖、零部分产物、零文件
/// 副作用。（S9 未决组臂为会话内内存态，由 database.rs 箱内单测覆盖。）
#[tokio::test]
async fn backup_to_rejects_readonly_memory_and_existing_dest_without_side_effects() {
    // 只读会话：点名拒绝，副本不产生。
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    {
        let db = Database::open(&path).await.unwrap();
        exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY)").await;
        close_and_release(db).await;
    }
    let readonly = Database::open_readonly(&path).await.unwrap();
    let dest = copy_path(&dir);
    let err = readonly
        .backup_to(&dest)
        .await
        .expect_err("readonly session must refuse backup");
    assert!(
        err.to_string().contains("read-write"),
        "refusal must name the read-write requirement: {err}"
    );
    assert!(
        !dest.exists(),
        "refusal must not create any file (zero side effects)"
    );
    close_and_release(readonly).await;

    // `:memory:` 会话：点名拒绝，副本不产生。
    let mem = Database::open_in_memory().await.unwrap();
    exec_ok(&mem, "CREATE TABLE t (id INT PRIMARY KEY)").await;
    let mem_dest = copy_path(&dir).with_extension("mem.db");
    let err = mem
        .backup_to(&mem_dest)
        .await
        .expect_err("in-memory session must refuse backup");
    assert!(
        err.to_string().contains(":memory:"),
        "refusal must name the in-memory limitation: {err}"
    );
    assert!(!mem_dest.exists(), "refusal must not create any file");

    // dest 已存在：点名拒绝不覆盖，既有字节不变（S10）。
    let dir2 = TempDir::new().unwrap();
    let db2 = Database::open(&db_path(&dir2)).await.unwrap();
    seed_baseline(&db2, 3).await;
    let dest2 = copy_path(&dir2);
    std::fs::write(&dest2, b"sentinel").unwrap();
    let err = db2
        .backup_to(&dest2)
        .await
        .expect_err("existing destination must be refused");
    assert!(
        err.to_string().contains("already exists"),
        "refusal must name the existing destination: {err}"
    );
    assert_eq!(
        std::fs::read(&dest2).unwrap(),
        b"sentinel",
        "refusal must not overwrite the existing destination"
    );
    close_and_release(db2).await;
}

/// S4/A8（时序敏感类固定重复 20 次取结果）：备份 future 被丢弃 → 刷盘循环
/// 恢复、源库后续写可见（丢弃点在拷贝已开始之后——副本残留不被信任）。
#[tokio::test]
async fn backup_to_future_drop_recovers_flush_loop() {
    for _ in 0..20 {
        let dir = TempDir::new().unwrap();
        let dest = copy_path(&dir);
        let db = Database::open(&db_path(&dir)).await.unwrap();
        exec_ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
        // 批量种子：让拷贝阶段有真实体量，abort 落在窗口内。
        for batch in 0..10_i64 {
            let values: Vec<String> = (0..200)
                .map(|i| {
                    let id = batch * 200 + i;
                    format!("({id}, {id})")
                })
                .collect();
            exec_ok(&db, &format!("INSERT INTO t VALUES {}", values.join(", "))).await;
        }

        let backup_task = {
            let db = db.clone();
            let dest = dest.clone();
            tokio::spawn(async move { db.backup_to(&dest).await })
        };
        // 等到拷贝已开始（副本文件出现）再丢弃——丢弃点在窗口内。
        let mut started = false;
        for _ in 0..100_000 {
            if dest.exists() {
                started = true;
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(started, "backup must reach the copy phase");
        backup_task.abort();
        let _ = backup_task.await;

        // 刷盘循环必须恢复：后续写真实落地（超时 = 循环停摆）。
        let write = tokio::time::timeout(
            Duration::from_secs(20),
            db.execute_sql("INSERT INTO t VALUES (999999, 999999)"),
        )
        .await
        .expect("flush loop must recover after a dropped backup future");
        write.expect("post-drop insert must succeed");
        assert_eq!(count_rows(&db, "t").await, 2001);

        close_and_release(db).await;
    }
}

/// S6/A8（时序敏感类固定重复 20 次取结果）：窗口开始时已在执行中的
/// auto-commit DML 先完成提交、backup 排其后（语句路径锁序 write_gate →
/// commit 内 session_gate 与 backup_to 一致），无死锁。
#[tokio::test]
async fn backup_yields_to_inflight_autocommit_dml_without_deadlock() {
    for _ in 0..20 {
        let dir = TempDir::new().unwrap();
        let dest = copy_path(&dir);
        let db = Database::open(&db_path(&dir)).await.unwrap();
        seed_baseline(&db, 3).await;

        let write_task = {
            let db = db.clone();
            tokio::spawn(async move {
                db.execute_sql("INSERT INTO t VALUES (50, 50)").await
            })
        };
        // 让写语句先取得写闸门并进入执行（当前线程运行时，数个 yield 即足够）。
        for _ in 0..64 {
            tokio::task::yield_now().await;
        }
        let backup_task = {
            let db = db.clone();
            let dest = dest.clone();
            tokio::spawn(async move { db.backup_to(&dest).await })
        };

        let (summary, written) = tokio::time::timeout(
            Duration::from_secs(20),
            async move { (backup_task.await, write_task.await) },
        )
        .await
        .expect("backup and in-flight DML must not deadlock");

        let summary = summary.unwrap().expect("backup_to");
        written
            .unwrap()
            .expect("in-flight insert must commit before the backup window");

        assert_eq!(
            summary.table_rows.get("t"),
            Some(&4),
            "in-flight auto-commit DML completes first; the backup follows it"
        );
        assert_eq!(count_rows(&db, "t").await, 4);

        let copy = Database::open_readonly(&dest).await.expect("copy opens");
        assert_eq!(count_rows(&copy, "t").await, 4);
        close_and_release(copy).await;
        close_and_release(db).await;
    }
}

/// ISS110：`backup_to` 产出仅单 `.db` 副本（无站点/WAL 伴生）；副本以读写
/// 打开看到存量行并建立水位，插入的新事务 id 高于存量最大 id，关闭重开后
/// 存量与新行都在。
#[tokio::test]
async fn backup_copy_reopens_read_write_with_watermark() {
    let dir = TempDir::new().unwrap();
    let src = db_path(&dir);
    let backup_dir = dir.path().join("backup");
    std::fs::create_dir(&backup_dir).unwrap();
    let dest = backup_dir.join("copy.db");

    let db = Database::open(&src).await.unwrap();
    seed_baseline(&db, 3).await;
    let summary = db.backup_to(&dest).await.expect("backup_to");
    assert_eq!(summary.table_rows.get("t"), Some(&3));

    let mut entries: Vec<String> = std::fs::read_dir(&backup_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    assert_eq!(
        entries,
        vec!["copy.db".to_string()],
        "backup output must be a single .db file"
    );
    assert!(!dest.with_extension("checkpoint").exists());
    assert!(!dest.with_extension("wal").exists());
    close_and_release(db).await;

    {
        let copy = Database::open(&dest).await.expect("copy opens read-write");
        assert_eq!(
            count_rows(&copy, "t").await,
            3,
            "existing rows must be visible after read-write open"
        );
        let opened = copy.transaction_manager.current_tx_id();
        assert!(
            opened > 0,
            "page scan must establish a watermark on read-write open"
        );
        exec_ok(&copy, "INSERT INTO t VALUES (99, 99)").await;
        let after = copy.transaction_manager.current_tx_id();
        assert!(
            after > opened,
            "new tx id must be strictly above the observed watermark"
        );
        close_and_release(copy).await;
    }

    let copy = Database::open_readonly(&dest)
        .await
        .expect("reopen copy read-only");
    assert_eq!(
        count_rows(&copy, "t").await,
        4,
        "reopen must see existing and newly inserted rows"
    );
    assert!(
        copy_has_id(&copy, 99).await,
        "the inserted row must survive reopen"
    );
    close_and_release(copy).await;
}

/// MS69 Iteration 003（T9/D9）：在途 auto-commit DDL 持写闸门期间，`backup_to`
/// 停写窗口必须等待（不产出副本）；DDL 完成后备份成功，副本只读行数等于
/// 在途窗口基线、源库行数不变。
#[tokio::test]
async fn backup_waits_for_inflight_auto_commit_ddl() {
    let dir = TempDir::new().unwrap();
    let src = db_path(&dir);
    let dest = copy_path(&dir);
    let db = Database::open(&src).await.unwrap();
    seed_baseline(&db, 5).await;

    let gate = arm_ddl_commit_window(&src);
    let mut ddl = Box::pin(db.execute_sql("ALTER TABLE t DROP COLUMN n"));
    park_at_commit_window(&mut ddl, &gate).await;

    let backup_task = {
        let db = db.clone();
        let dest = dest.clone();
        tokio::spawn(async move { db.backup_to(&dest).await })
    };
    for _ in 0..1000 {
        if backup_task.is_finished() {
            panic!("backup_to must wait for the in-flight auto-commit DDL");
        }
        tokio::task::yield_now().await;
    }
    assert!(
        !dest.exists(),
        "waiting backup must not produce the destination file"
    );

    gate.release();
    ddl.await
        .expect("the in-flight DDL must complete after release");
    let summary = backup_task
        .await
        .expect("backup task join")
        .expect("backup_to must succeed after the DDL releases");
    assert_eq!(
        summary.table_rows.get("t"),
        Some(&5),
        "backup window row count must match the baseline"
    );

    let copy = Database::open_readonly(&dest)
        .await
        .expect("backup copy must open read-only");
    assert_eq!(
        count_rows(&copy, "t").await,
        5,
        "copy must hold the baseline rows"
    );
    close_and_release(copy).await;
    assert_eq!(
        count_rows(&db, "t").await,
        5,
        "source rows must be unchanged"
    );
    close_and_release(db).await;
}
