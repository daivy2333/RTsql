//! change ms60-cross-file-commit Iteration 001 / Cycle 000（T4 / R4）：参与者
//! 恢复对已准备未决事务按主库 WAL 决议判定。
//!
//! 矩阵（Plan Context「R4/D8 决议缺席语义裁定」——权威 = proposal 的
//! S2/S3/S4/A12 与 D8 中句）：
//! - 决议 commit → 重放补提交（S2 窗二）；
//! - 决议 abort → 既有中性化；
//! - 干净扫描无本组决议 → 既有中性化（S3 边界 / D8 中句）；
//! - 主库 WAL 缺失 → 打开显式失败，点名组 id 与主库路径（S4 / A12）；
//! - 无准备记录的未提交事务行为不变——主库 WAL 缺席下仍能打开即证明未触发
//!   决议查询（R12 协议级见证）。
//!
//! 崩溃形态沿 `ddl_crash_recovery_test.rs` 先例：WAL shutdown（flush）后
//! drop（不 close，脏页丢弃）→ 重开走恢复。

use rtsql::database::Database;
use rtsql::wal::{GroupVerdict, WalRecord, WalWriter};
use rtsql::{SqlOutcome, Value};
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const GROUP: u64 = 7;

/// 断言单条 SQL 成功。
async fn ok(db: &Database, sql: &str) {
    if let Err(e) = db.execute_sql(sql).await {
        panic!("{sql} must succeed: {}", e.message);
    }
}

/// 查询行集。
async fn rows(db: &Database, sql: &str) -> Vec<Vec<Value>> {
    match db.execute_sql(sql).await {
        Ok(SqlOutcome::Rows { rows, .. }) => rows,
        other => panic!("{sql} must return rows: {other:?}"),
    }
}

/// 崩溃模拟（`ddl_crash_recovery_test.rs` 先例）：WAL 落盘后 drop（不 close，
/// 脏页丢弃）。
async fn crash(db: Database) {
    db.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
    drop(db);
}

/// 参与者库：建表 checkpoint 收口 → 重开 → 显式事务未提交 INSERT → WAL 落盘
/// → 手写组准备记录（LSN = 当前文件长度 = 追加偏移）。
/// 返回（参与者路径, 未决事务 id）。
async fn make_prepared_participant(
    dir: &Path,
    group_id: u64,
    primary_path: &Path,
) -> (PathBuf, u64) {
    let participant = dir.join("participant.db");
    let db = Database::open(&participant).await.unwrap();
    ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    db.close().await.unwrap();
    drop(db);

    let db = Database::open(&participant).await.unwrap();
    let tx = db.begin().await.unwrap();
    let tx_id = tx.id();
    db.execute_in_tx("INSERT INTO t VALUES (1, 10)", &tx)
        .await
        .unwrap();
    crash(db).await;

    let wal_len = std::fs::metadata(participant.with_extension("wal"))
        .unwrap()
        .len();
    let writer = WalWriter::open(&participant).unwrap();
    writer
        .write_batch(vec![(
            wal_len,
            WalRecord::GroupPrepare {
                tx_id,
                group_id,
                primary_path: primary_path.to_string_lossy().into_owned(),
            },
        )])
        .await
        .unwrap();
    (participant, tx_id)
}

/// 手写主库决议 WAL（主库自身不 open——决议查询直读文件）。
async fn write_primary_decision(
    primary_path: &Path,
    group_id: u64,
    verdict: GroupVerdict,
    participants: &[u64],
) {
    let writer = WalWriter::open(primary_path).unwrap();
    writer
        .write_batch(vec![(
            0,
            WalRecord::GroupDecision {
                group_id,
                verdict,
                participants: participants.to_vec(),
                timestamp: 1234,
            },
        )])
        .await
        .unwrap();
}

/// S2 窗二：准备已落、主库决议 commit 已落 → 恢复补提交，行重开可见。
/// pre-fix：分类循环 `_ => {}` 忽略组记录 → 事务未提交中性化 → 行不可见。
#[tokio::test]
async fn decision_commit_promotes_prepared_txn() {
    let dir = TempDir::new().unwrap();
    let primary = dir.path().join("primary.db");
    let (participant, tx_id) = make_prepared_participant(dir.path(), GROUP, &primary).await;
    write_primary_decision(&primary, GROUP, GroupVerdict::Commit, &[tx_id]).await;

    let db = Database::open(&participant).await.unwrap();
    assert_eq!(
        rows(&db, "SELECT n FROM t WHERE id = 1").await,
        vec![vec![Value::Int(10)]],
        "commit decision must promote the prepared txn and replay its insert"
    );
    db.close().await.unwrap();
}

/// 决议 abort → 既有中性化：行不可见，打开成功。
#[tokio::test]
async fn decision_abort_neutralizes_prepared_txn() {
    let dir = TempDir::new().unwrap();
    let primary = dir.path().join("primary.db");
    let (participant, tx_id) = make_prepared_participant(dir.path(), GROUP, &primary).await;
    write_primary_decision(&primary, GROUP, GroupVerdict::Abort, &[tx_id]).await;

    let db = Database::open(&participant).await.unwrap();
    assert_eq!(
        rows(&db, "SELECT n FROM t WHERE id = 1").await,
        Vec::<Vec<Value>>::new(),
        "abort decision must leave the prepared txn neutralized"
    );
    db.close().await.unwrap();
}

/// 干净扫描无本组决议（他组 commit 决议在场，按 group_id 匹配）→ 既有中性化
/// （S3 边界 / D8 中句：主库尚无本组决议 → 中止）。
#[tokio::test]
async fn clean_scan_without_group_decision_neutralizes_prepared_txn() {
    let dir = TempDir::new().unwrap();
    let primary = dir.path().join("primary.db");
    let (participant, _tx_id) = make_prepared_participant(dir.path(), GROUP, &primary).await;
    write_primary_decision(&primary, 99, GroupVerdict::Commit, &[]).await;

    let db = Database::open(&participant).await.unwrap();
    assert_eq!(
        rows(&db, "SELECT n FROM t WHERE id = 1").await,
        Vec::<Vec<Value>>::new(),
        "a clean scan without this group's decision must neutralize the prepared txn"
    );
    db.close().await.unwrap();
}

/// 主库 WAL 文件缺失 → 打开显式失败，错误串点名组 id 与主库路径（S4 / A12）。
/// pre-fix：无决议查询 → 打开成功（RED）。
#[tokio::test]
async fn missing_primary_wal_fails_open_naming_group_and_path() {
    let dir = TempDir::new().unwrap();
    let primary = dir.path().join("primary.db");
    let (participant, _tx_id) = make_prepared_participant(dir.path(), GROUP, &primary).await;
    // 主库 WAL 不创建。

    let msg = match Database::open(&participant).await {
        Ok(_) => panic!("open must fail naming the group id and primary path"),
        Err(e) => e.to_string(),
    };
    assert!(
        msg.contains(&format!("group {GROUP}")),
        "must name the group id: {msg}"
    );
    assert!(
        msg.contains(primary.to_string_lossy().as_ref()),
        "must name the primary path: {msg}"
    );
}

/// 参与者库（事务内 checkpoint 形态）：建表收口 → 重开 → 显式事务未提交
/// INSERT → 事务内 checkpoint（未提交页刷盘、数据记录截断）→ 崩溃 → 手写
/// 组准备记录。
async fn make_prepared_participant_after_midtx_checkpoint(
    dir: &Path,
    group_id: u64,
    primary_path: &Path,
) -> (PathBuf, u64) {
    let participant = dir.join("participant-checkpoint.db");
    {
        let db = Database::open(&participant).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
        db.close().await.unwrap();
        drop(db);
    }

    let db = Database::open(&participant).await.unwrap();
    let tx = db.begin().await.unwrap();
    let tx_id = tx.id();
    db.execute_in_tx("INSERT INTO t VALUES (1, 10)", &tx)
        .await
        .unwrap();
    db.checkpoint().await.unwrap();
    crash(db).await;

    let wal_len = std::fs::metadata(participant.with_extension("wal"))
        .unwrap()
        .len();
    let writer = WalWriter::open(&participant).unwrap();
    writer
        .write_batch(vec![(
            wal_len,
            WalRecord::GroupPrepare {
                tx_id,
                group_id,
                primary_path: primary_path.to_string_lossy().into_owned(),
            },
        )])
        .await
        .unwrap();
    (participant, tx_id)
}

/// 组 promoted 成员：事务内 checkpoint 后崩溃、仅主库 GroupDecision(commit)
/// promoted → 恢复期回填提交标记，成员已提交行可见。
#[tokio::test]
async fn promoted_prepared_txn_after_midtx_checkpoint_backfills_commit_headers() {
    let dir = TempDir::new().unwrap();
    let primary = dir.path().join("primary.db");
    let (participant, tx_id) =
        make_prepared_participant_after_midtx_checkpoint(dir.path(), GROUP, &primary).await;
    write_primary_decision(&primary, GROUP, GroupVerdict::Commit, &[tx_id]).await;

    let db = Database::open(&participant).await.unwrap();
    assert_eq!(
        rows(&db, "SELECT n FROM t WHERE id = 1").await,
        vec![vec![Value::Int(10)]],
        "the promoted member's committed row must be visible after commit-header backfill"
    );
    db.close().await.unwrap();
}

/// R12 协议级见证：无准备记录的普通未提交事务行为不变——主库 WAL 缺席仍打开
/// 成功（证明未触发决议查询），行不可见（既有未提交中性化）。
#[tokio::test]
async fn plain_uncommitted_txn_without_prepare_does_not_query_decision() {
    let dir = TempDir::new().unwrap();
    let participant = dir.path().join("participant.db");
    // 不建主库 WAL。

    let db = Database::open(&participant).await.unwrap();
    ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    db.close().await.unwrap();
    drop(db);

    let db = Database::open(&participant).await.unwrap();
    let tx = db.begin().await.unwrap();
    db.execute_in_tx("INSERT INTO t VALUES (1, 10)", &tx)
        .await
        .unwrap();
    crash(db).await;

    let db = Database::open(&participant).await.unwrap();
    assert_eq!(
        rows(&db, "SELECT n FROM t WHERE id = 1").await,
        Vec::<Vec<Value>>::new(),
        "plain uncommitted txn must stay neutralized without touching the primary WAL"
    );
    db.close().await.unwrap();
}
