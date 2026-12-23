//! change ms60-cross-file-commit Iteration 001 / Cycle 000（T7 / R1、R2）：
//! 协议级崩溃/取消矩阵——S1 正常组提交、S2 四崩溃窗、S3 参与者单独重开决议
//! 查询、S4 主库 WAL 不可读显式失败、S5 取消两态、R12 单文件见证。
//!
//! 崩溃形态沿 `ddl_crash_recovery_test.rs` 先例（WAL shutdown / drop 不
//! close）；取消同步用暂停点句柄 + active_transactions/WAL 终局记录锚点
//! （Plan Implementation Guidance 授权形态）。S17 由既有
//! `index_write_atomicity_test` 随全量批见证。

use rtsql::database::Database;
use rtsql::storage::IoFailPoint;
use rtsql::transaction::group::{GroupCommitError, GroupCoordinator, GroupMember};
use rtsql::transaction::group_window::{
    arm_group_decision_window, arm_group_prepare_window, GroupWindowGate,
};
use rtsql::wal::{WalReader, WalRecord};
use rtsql::{SqlOutcome, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;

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

/// 直读某库 WAL 全部记录。
fn wal_records(db_path: &Path) -> Vec<WalRecord> {
    let mut reader = WalReader::open(&db_path.with_extension("wal")).unwrap();
    reader.read_all().unwrap()
}

/// 打开一个成员库并完成建表 + 显式事务未提交 INSERT；记录落 WAL（不落
/// checkpoint，脏页丢弃——崩溃形态）。
async fn open_member(dir: &Path, name: &str) -> GroupMember {
    let db = Arc::new(Database::open(&dir.join(name)).await.unwrap());
    ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    let tx = db.begin().await.unwrap();
    db.execute_in_tx("INSERT INTO t VALUES (1, 10)", &tx)
        .await
        .unwrap();
    db.wal_buffer.as_ref().unwrap().do_flush().await;
    GroupMember { db, tx_id: tx.id() }
}

/// 等待各成员活跃集清空（锚点：commit_by_id 移出活跃集在 CommitTxn 持久化
/// 之后——分离段或 unwind 完成的可观察形态）。
async fn wait_active_empty(members: &[&GroupMember]) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let mut all_done = true;
            for member in members {
                if member
                    .db
                    .transaction_manager
                    .active_transactions()
                    .await
                    .contains(&member.tx_id)
                {
                    all_done = false;
                }
            }
            if all_done {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("member active sets must empty within 5 seconds");
}

/// S1：协议级两文件组提交全链——重开两库行可见；主库 WAL 含
/// GroupDecision(commit)，两文件各含 GroupPrepare 与各自 CommitTxn。
/// pre-fix：脚手架空转 → 行不可见（RED）。
#[tokio::test]
async fn s1_two_file_group_commit_full_chain() {
    let dir = TempDir::new().unwrap();
    let primary_member = open_member(dir.path(), "primary.db").await;
    let participant = open_member(dir.path(), "participant.db").await;
    let primary_path = primary_member.db.path().to_path_buf();
    let participant_path = participant.db.path().to_path_buf();
    let (primary_tx, participant_tx) = (primary_member.tx_id, participant.tx_id);

    let coordinator = GroupCoordinator::new();
    let group_id = coordinator
        .commit_group(primary_member.clone(), vec![participant.clone()])
        .await
        .unwrap();
    wait_active_empty(&[&primary_member, &participant]).await;

    drop(primary_member);
    drop(participant);

    let primary = Database::open(&primary_path).await.unwrap();
    let participant = Database::open(&participant_path).await.unwrap();
    assert_eq!(
        rows(&primary, "SELECT n FROM t WHERE id = 1").await,
        vec![vec![Value::Int(10)]],
        "primary row must be visible after group commit"
    );
    assert_eq!(
        rows(&participant, "SELECT n FROM t WHERE id = 1").await,
        vec![vec![Value::Int(10)]],
        "participant row must be visible after group commit"
    );

    let primary_wal = wal_records(&primary_path);
    assert!(
        primary_wal.iter().any(|record| matches!(
            record,
            WalRecord::GroupDecision {
                group_id: g,
                verdict: rtsql::wal::GroupVerdict::Commit,
                participants,
                ..
            } if *g == group_id
                && participants.contains(&primary_tx)
                && participants.contains(&participant_tx)
        )),
        "primary WAL must carry the commit decision, got {primary_wal:?}"
    );
    assert!(
        primary_wal.iter().any(|record| matches!(
            record,
            WalRecord::GroupPrepare {
                tx_id,
                group_id: g,
                ..
            } if *tx_id == primary_tx && *g == group_id
        )),
        "primary WAL must carry its own prepare record, got {primary_wal:?}"
    );
    assert!(
        primary_wal.iter().any(|record| matches!(
            record,
            WalRecord::CommitTxn { tx_id, .. } if *tx_id == primary_tx
        )),
        "primary WAL must carry its local commit, got {primary_wal:?}"
    );

    let participant_wal = wal_records(&participant_path);
    assert!(
        participant_wal.iter().any(|record| matches!(
            record,
            WalRecord::GroupPrepare {
                tx_id,
                group_id: g,
                primary_path: p,
            } if *tx_id == participant_tx
                && *g == group_id
                && p == &primary_path.to_string_lossy()
        )),
        "participant WAL must carry the prepare with the primary path, got {participant_wal:?}"
    );
    assert!(
        participant_wal.iter().any(|record| matches!(
            record,
            WalRecord::CommitTxn { tx_id, .. } if *tx_id == participant_tx
        )),
        "participant WAL must carry its local commit, got {participant_wal:?}"
    );

    primary.close().await.unwrap();
    participant.close().await.unwrap();
}

/// 等待窗口到达锚点。
async fn wait_reached(gate: &GroupWindowGate) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !gate.reached() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("window must be reached within 5 seconds");
}

/// 轮询某库 WAL 直到出现满足谓词的记录（分离段完成锚点：CommitTxn 经检查
/// 等待持久化，出现在文件即该成员处理完毕）。
async fn wait_wal_has(db_path: &Path, what: &str, mut pred: impl FnMut(&WalRecord) -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if wal_records(db_path).iter().any(&mut pred) {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}"));
}

/// S2 窗一：准备批失败注入 → 原语 Err + 全员既有中止路径 → 重开全体不生效。
#[tokio::test]
async fn s2_window1_prepare_batch_failure_all_ineffective() {
    let dir = TempDir::new().unwrap();
    let primary_member = open_member(dir.path(), "primary.db").await;
    let participant = open_member(dir.path(), "participant.db").await;
    let primary_path = primary_member.db.path().to_path_buf();
    let participant_path = participant.db.path().to_path_buf();
    let (primary_tx, participant_tx) = (primary_member.tx_id, participant.tx_id);

    participant.db.arm_io_failure(IoFailPoint::WalFsync);
    let coordinator = GroupCoordinator::new();
    let err = coordinator
        .commit_group(primary_member.clone(), vec![participant.clone()])
        .await
        .unwrap_err();
    assert!(
        matches!(err, GroupCommitError::PrepareFailed { .. }),
        "prepare batch failure must surface as PrepareFailed: {err}"
    );

    // unwind 已等待完成——活跃集清空；终局记录刷盘后可断言。
    wait_active_empty(&[&primary_member, &participant]).await;
    primary_member
        .db
        .wal_buffer
        .as_ref()
        .unwrap()
        .do_flush()
        .await;
    participant.db.wal_buffer.as_ref().unwrap().do_flush().await;
    assert!(
        wal_records(&primary_path)
            .iter()
            .any(|record| matches!(record, WalRecord::AbortTxn { tx_id } if *tx_id == primary_tx)),
        "primary must carry its unwind AbortTxn"
    );
    assert!(
        !wal_records(&participant_path).iter().any(
            |record| matches!(record, WalRecord::AbortTxn { tx_id } if *tx_id == participant_tx)
        ),
        "sticky WAL failure must reject the unwind AbortTxn for the failed participant"
    );
    assert!(
        !wal_records(&participant_path).iter().any(
            |record| matches!(record, WalRecord::CommitTxn { tx_id, .. } if *tx_id == participant_tx)
        ),
        "failed prepare batch must leave no CommitTxn for the participant"
    );
    assert!(
        !wal_records(&primary_path)
            .iter()
            .any(|record| matches!(record, WalRecord::GroupDecision { .. })),
        "no decision may exist after a failed prepare phase"
    );
    let shutdown_err = participant
        .db
        .wal_buffer
        .as_ref()
        .unwrap()
        .shutdown()
        .await
        .expect_err("sticky WAL failure must surface through participant shutdown");
    assert!(
        shutdown_err
            .to_string()
            .contains("injected io failure (wal fsync)"),
        "shutdown must carry the sticky prepare failure: {shutdown_err}"
    );

    drop(primary_member);
    drop(participant);
    let primary = Database::open(&primary_path).await.unwrap();
    let participant = Database::open(&participant_path).await.unwrap();
    assert_eq!(
        rows(&primary, "SELECT n FROM t WHERE id = 1").await,
        Vec::<Vec<Value>>::new(),
        "primary row must be ineffective after prepare failure"
    );
    assert_eq!(
        rows(&participant, "SELECT n FROM t WHERE id = 1").await,
        Vec::<Vec<Value>>::new(),
        "participant row must be ineffective after prepare failure"
    );
    primary.close().await.unwrap();
    participant.close().await.unwrap();
}

/// S2 窗二 / S5 态一共用形态：准备窗定位 + 丢弃提交 future → 取消守卫
/// unwind 全员 AbortTxn → 丢句柄重开 → 全体不生效。
async fn cancel_before_decision_group_ineffective(dir: &TempDir) -> (PathBuf, PathBuf) {
    let primary_member = open_member(dir.path(), "primary.db").await;
    let participant = open_member(dir.path(), "participant.db").await;
    let primary_path = primary_member.db.path().to_path_buf();
    let participant_path = participant.db.path().to_path_buf();
    let (primary_tx, participant_tx) = (primary_member.tx_id, participant.tx_id);

    let gate = arm_group_prepare_window(&primary_path);
    let primary_arg = primary_member.clone();
    let participant_arg = participant.clone();
    let handle = tokio::spawn({
        let coordinator = GroupCoordinator::new();
        async move {
            coordinator
                .commit_group(primary_arg, vec![participant_arg])
                .await
        }
    });
    wait_reached(&gate).await;
    // 决议前丢弃：future 在暂停点被取消 → 取消守卫 Drop → spawn unwind。
    handle.abort();

    wait_active_empty(&[&primary_member, &participant]).await;
    primary_member
        .db
        .wal_buffer
        .as_ref()
        .unwrap()
        .do_flush()
        .await;
    participant.db.wal_buffer.as_ref().unwrap().do_flush().await;
    assert!(
        wal_records(&primary_path)
            .iter()
            .any(|record| matches!(record, WalRecord::AbortTxn { tx_id } if *tx_id == primary_tx)),
        "primary must carry its unwind AbortTxn"
    );
    assert!(
        wal_records(&participant_path).iter().any(
            |record| matches!(record, WalRecord::AbortTxn { tx_id } if *tx_id == participant_tx)
        ),
        "participant must carry its unwind AbortTxn"
    );
    assert!(
        !wal_records(&primary_path)
            .iter()
            .any(|record| matches!(record, WalRecord::GroupDecision { .. })),
        "no decision may exist after a pre-decision cancel"
    );

    drop(primary_member);
    drop(participant);
    (primary_path, participant_path)
}

/// S2 窗二：决议前取消 → 重开全体不生效。
#[tokio::test]
async fn s2_window2_cancel_at_prepare_window_unwinds_all() {
    let dir = TempDir::new().unwrap();
    let (primary_path, participant_path) = cancel_before_decision_group_ineffective(&dir).await;

    let primary = Database::open(&primary_path).await.unwrap();
    let participant = Database::open(&participant_path).await.unwrap();
    assert_eq!(
        rows(&primary, "SELECT n FROM t WHERE id = 1").await,
        Vec::<Vec<Value>>::new(),
        "primary row must be ineffective after pre-decision cancel"
    );
    assert_eq!(
        rows(&participant, "SELECT n FROM t WHERE id = 1").await,
        Vec::<Vec<Value>>::new(),
        "participant row must be ineffective after pre-decision cancel"
    );
    primary.close().await.unwrap();
    participant.close().await.unwrap();
}

/// S2 窗三（S10 形态）：决议持久后参与者提交批失败注入 → 丢句柄重开 →
/// 全体生效含补提交。A（失败）排在 B（成功）之前——B 的 CommitTxn 出现在
/// WAL 即分离段已处理完 A 的失败批（roster 序确定性锚点）。
async fn post_decision_participant_failure(dir: &TempDir) -> (PathBuf, PathBuf, PathBuf, u64, u64) {
    let primary_member = open_member(dir.path(), "primary.db").await;
    let failing = open_member(dir.path(), "failing.db").await;
    let healthy = open_member(dir.path(), "healthy.db").await;
    let primary_path = primary_member.db.path().to_path_buf();
    let failing_path = failing.db.path().to_path_buf();
    let healthy_path = healthy.db.path().to_path_buf();
    let failing_tx = failing.tx_id;

    // 准备窗定位：准备已持久、唯一后续成员写就是其 CommitTxn——此时布防
    // 无竞态。
    let gate = arm_group_prepare_window(&primary_path);
    let primary_arg = primary_member.clone();
    let failing_arg = failing.clone();
    let healthy_arg = healthy.clone();
    let handle = tokio::spawn({
        let coordinator = GroupCoordinator::new();
        async move {
            coordinator
                .commit_group(primary_arg, vec![failing_arg, healthy_arg])
                .await
        }
    });
    wait_reached(&gate).await;
    failing.db.arm_io_failure(IoFailPoint::WalFsync);
    gate.release();
    let group_id = handle.await.unwrap().unwrap();

    // 分离段完成锚点：healthy 的 CommitTxn 在册（失败成员排在其前）。
    wait_wal_has(&healthy_path, "healthy member commit must land", |record| {
        matches!(record, WalRecord::CommitTxn { .. })
    })
    .await;
    assert!(
        !wal_records(&failing_path).iter().any(
            |record| matches!(record, WalRecord::CommitTxn { tx_id, .. } if *tx_id == failing_tx)
        ),
        "the failed member's commit batch must be absent from its WAL"
    );

    drop(primary_member);
    drop(failing);
    drop(healthy);
    (
        primary_path,
        failing_path,
        healthy_path,
        group_id,
        failing_tx,
    )
}

/// S2 窗三 / S10：丢句柄重开全体 → 全体生效含补提交。
#[tokio::test]
async fn s2_window3_post_decision_participant_batch_failure_self_heal() {
    let dir = TempDir::new().unwrap();
    let (primary_path, failing_path, healthy_path, _group_id, _failing_tx) =
        post_decision_participant_failure(&dir).await;

    let primary = Database::open(&primary_path).await.unwrap();
    let failing = Database::open(&failing_path).await.unwrap();
    let healthy = Database::open(&healthy_path).await.unwrap();
    assert_eq!(
        rows(&primary, "SELECT n FROM t WHERE id = 1").await,
        vec![vec![Value::Int(10)]],
        "primary row must be visible (local commit persisted)"
    );
    assert_eq!(
        rows(&failing, "SELECT n FROM t WHERE id = 1").await,
        vec![vec![Value::Int(10)]],
        "failed member row must be promoted by the recovery decision"
    );
    assert_eq!(
        rows(&healthy, "SELECT n FROM t WHERE id = 1").await,
        vec![vec![Value::Int(10)]],
        "healthy member row must be visible"
    );
    primary.close().await.unwrap();
    failing.close().await.unwrap();
    healthy.close().await.unwrap();
}

/// S3：决议已落后仅重开参与者（主库不 open）→ 补提交行可见、PK 索引重建
/// 完成（`WHERE id = 1` 等值探查走重建后的树）。
#[tokio::test]
async fn s3_decision_persisted_participant_only_reopen_promotes() {
    let dir = TempDir::new().unwrap();
    let (_primary_path, failing_path, _healthy_path, group_id, _failing_tx) =
        post_decision_participant_failure(&dir).await;

    // 主库不 open：决议查询直读主库 WAL 文件（S4 边界）。
    let failing = Database::open(&failing_path).await.unwrap();
    assert_eq!(
        rows(&failing, "SELECT n FROM t WHERE id = 1").await,
        vec![vec![Value::Int(10)]],
        "participant-only reopen must promote via the primary WAL decision (group {group_id})"
    );
    failing.close().await.unwrap();
}

/// S4：主库 WAL 缺失（组准备未决、主库决议不可达）→ 参与者打开显式失败，
/// 点名组 id 与主库路径。
#[tokio::test]
async fn s4_missing_primary_wal_fails_open_naming_group_and_path() {
    let dir = TempDir::new().unwrap();
    let primary_member = open_member(dir.path(), "primary.db").await;
    let failing = open_member(dir.path(), "failing.db").await;
    let healthy = open_member(dir.path(), "healthy.db").await;
    let primary_path = primary_member.db.path().to_path_buf();
    let failing_path = failing.db.path().to_path_buf();
    let healthy_path = healthy.db.path().to_path_buf();

    // 准备窗定位后：主库 WAL 文件删除（决议写入落进已断链 inode——真实丢失）
    // + 失败成员布防（其本地提交批失败 → 保持未决）。
    let gate = arm_group_prepare_window(&primary_path);
    let primary_arg = primary_member.clone();
    let failing_arg = failing.clone();
    let healthy_arg = healthy.clone();
    let handle = tokio::spawn({
        let coordinator = GroupCoordinator::new();
        async move {
            coordinator
                .commit_group(primary_arg, vec![failing_arg, healthy_arg])
                .await
        }
    });
    wait_reached(&gate).await;
    std::fs::remove_file(primary_path.with_extension("wal")).unwrap();
    failing.db.arm_io_failure(IoFailPoint::WalFsync);
    gate.release();
    let group_id = handle.await.unwrap().unwrap();

    wait_wal_has(&healthy_path, "healthy member commit must land", |record| {
        matches!(record, WalRecord::CommitTxn { .. })
    })
    .await;

    drop(primary_member);
    drop(failing);
    drop(healthy);

    let msg = match Database::open(&failing_path).await {
        Ok(_) => panic!("open must fail while the primary WAL is missing"),
        Err(e) => e.to_string(),
    };
    assert!(
        msg.contains(&format!("group {group_id}")),
        "must name the group id: {msg}"
    );
    assert!(
        msg.contains(primary_path.to_string_lossy().as_ref()),
        "must name the primary path: {msg}"
    );
}

/// S2 窗四：全提交后全体生效（会话内即可见）。
#[tokio::test]
async fn s2_window4_full_commit_all_effective_in_session() {
    let dir = TempDir::new().unwrap();
    let primary_member = open_member(dir.path(), "primary.db").await;
    let a = open_member(dir.path(), "a.db").await;
    let b = open_member(dir.path(), "b.db").await;

    let coordinator = GroupCoordinator::new();
    coordinator
        .commit_group(primary_member.clone(), vec![a.clone(), b.clone()])
        .await
        .unwrap();
    wait_active_empty(&[&primary_member, &a, &b]).await;

    for (name, member) in [("primary", &primary_member), ("a", &a), ("b", &b)] {
        assert_eq!(
            rows(&member.db, "SELECT n FROM t WHERE id = 1").await,
            vec![vec![Value::Int(10)]],
            "{name} row must be visible in-session after full group commit"
        );
    }
    primary_member.db.close().await.unwrap();
    a.db.close().await.unwrap();
    b.db.close().await.unwrap();
}

/// S5 态一：决议前取消 → 全体回滚 + 同会话继续可用（独立单文件语句成功，
/// 不引入组面）。
#[tokio::test]
async fn s5_cancel_before_decision_rolls_back_and_session_usable() {
    let dir = TempDir::new().unwrap();
    let primary_member = open_member(dir.path(), "primary.db").await;
    let participant = open_member(dir.path(), "participant.db").await;
    let primary_path = primary_member.db.path().to_path_buf();
    let participant_path = participant.db.path().to_path_buf();

    let gate = arm_group_prepare_window(&primary_path);
    let primary_arg = primary_member.clone();
    let participant_arg = participant.clone();
    let handle = tokio::spawn({
        let coordinator = GroupCoordinator::new();
        async move {
            coordinator
                .commit_group(primary_arg, vec![participant_arg])
                .await
        }
    });
    wait_reached(&gate).await;
    handle.abort();

    wait_active_empty(&[&primary_member, &participant]).await;

    // 会话继续可用：同会话补一条独立单文件语句成功（不引入组面）。
    participant
        .db
        .execute_sql("INSERT INTO t VALUES (2, 20)")
        .await
        .unwrap();
    assert_eq!(
        rows(&participant.db, "SELECT n FROM t WHERE id = 2").await,
        vec![vec![Value::Int(20)]],
        "the session must stay usable after the pre-decision cancel"
    );

    // 组面终局记录刷盘 → 丢句柄重开：组面全体不生效，独立语句生效。
    participant.db.wal_buffer.as_ref().unwrap().do_flush().await;
    primary_member
        .db
        .wal_buffer
        .as_ref()
        .unwrap()
        .do_flush()
        .await;
    drop(primary_member);
    drop(participant);

    let primary = Database::open(&primary_path).await.unwrap();
    let participant = Database::open(&participant_path).await.unwrap();
    assert_eq!(
        rows(&primary, "SELECT n FROM t WHERE id = 1").await,
        Vec::<Vec<Value>>::new(),
        "primary grouped row must be ineffective after pre-decision cancel"
    );
    assert_eq!(
        rows(&participant, "SELECT n FROM t WHERE id = 1").await,
        Vec::<Vec<Value>>::new(),
        "participant grouped row must be ineffective after pre-decision cancel"
    );
    assert_eq!(
        rows(&participant, "SELECT n FROM t WHERE id = 2").await,
        vec![vec![Value::Int(20)]],
        "the independent single-file statement must survive"
    );
    primary.close().await.unwrap();
    participant.close().await.unwrap();
}

/// S5 态二：决议后丢弃 → 分离段完成提交 → 重开全体生效。
#[tokio::test]
async fn s5_cancel_after_decision_detached_completes() {
    let dir = TempDir::new().unwrap();
    let primary_member = open_member(dir.path(), "primary.db").await;
    let participant = open_member(dir.path(), "participant.db").await;
    let primary_path = primary_member.db.path().to_path_buf();
    let participant_path = participant.db.path().to_path_buf();

    // 决议窗定位：分离段已派出——丢弃提交 future 不影响参与者提交。
    let gate = arm_group_decision_window(&primary_path);
    let primary_arg = primary_member.clone();
    let participant_arg = participant.clone();
    let handle = tokio::spawn({
        let coordinator = GroupCoordinator::new();
        async move {
            coordinator
                .commit_group(primary_arg, vec![participant_arg])
                .await
        }
    });
    wait_reached(&gate).await;
    handle.abort();

    wait_wal_has(
        &primary_path,
        "primary commit must land after drop",
        |record| matches!(record, WalRecord::CommitTxn { .. }),
    )
    .await;
    wait_wal_has(
        &participant_path,
        "participant commit must land after drop",
        |record| matches!(record, WalRecord::CommitTxn { .. }),
    )
    .await;

    drop(primary_member);
    drop(participant);
    let primary = Database::open(&primary_path).await.unwrap();
    let participant = Database::open(&participant_path).await.unwrap();
    assert_eq!(
        rows(&primary, "SELECT n FROM t WHERE id = 1").await,
        vec![vec![Value::Int(10)]],
        "primary row must be visible after post-decision drop"
    );
    assert_eq!(
        rows(&participant, "SELECT n FROM t WHERE id = 1").await,
        vec![vec![Value::Int(10)]],
        "participant row must be visible after post-decision drop"
    );
    primary.close().await.unwrap();
    participant.close().await.unwrap();
}

/// R12 协议级见证：单文件事务 commit 不建组、不写组记录（既有提交路径）。
#[tokio::test]
async fn r12_single_file_commit_writes_no_group_records() {
    let dir = TempDir::new().unwrap();
    let db = Arc::new(Database::open(&dir.path().join("solo.db")).await.unwrap());
    ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, n INT)").await;
    let tx = db.begin().await.unwrap();
    db.execute_in_tx("INSERT INTO t VALUES (1, 10)", &tx)
        .await
        .unwrap();
    db.commit(tx).await.unwrap();

    let records = wal_records(db.path());
    assert!(
        !records
            .iter()
            .any(|record| matches!(record, WalRecord::GroupPrepare { .. })),
        "single-file commit must not write group prepare records"
    );
    assert!(
        !records
            .iter()
            .any(|record| matches!(record, WalRecord::GroupDecision { .. })),
        "single-file commit must not write group decision records"
    );
    assert_eq!(
        rows(&db, "SELECT n FROM t WHERE id = 1").await,
        vec![vec![Value::Int(10)]]
    );
    db.close().await.unwrap();
}
