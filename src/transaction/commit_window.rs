//! MS70 Iteration 002（T5 / design D3/D6）/ Iteration 003（T7 / ISS113）：
//! 提交窗与故障窗测试支撑——按 WAL 路径限定的受控暂停点（沿用
//! `group_window.rs` 形态：静态 map、一次消费、未布防零行为、`AtomicBool
//! reached` + `Notify release`、无运行身份字段）。
//!
//! 仅测试构建可达（`#[cfg(test)]` 模块，`pub(crate)` 接口）：生产构建不存在
//! 可布防的暂停入口，生产提交/检查点/中止路径也不含暂停调用。
//!
//! - **入队前窗 `BEFORE_DURABLE`**：`CommitTxn` 记录与等待者尚未交给 WAL
//!   缓冲，事务仍归调用方；在此丢弃提交 future 不得产生 `CommitTxn`。
//! - **持久后窗 `AFTER_DURABLE`**：`CommitTxn` 已确认持久、可见性标记未做；
//!   在此丢弃提交 future 不得丢失终局或写成未提交。
//! - **检查点持锁首行 `AFTER_SESSION_GATE`**：`checkpoint_under_session_gate`
//!   取得 `session_gate` 后立即停住；用于确定性判定并发 checkpoint 是否已
//!   进入持锁区（与提交/中止的持锁覆盖分支兼容）。
//! - **中止入队后窗 `ABORT_AFTER_WAL`**：`abort_by_id` 追加 `AbortTxn` 后、
//!   清理版本页/索引前停住；用于确定性构造中止与 checkpoint 的交错。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

/// 暂停点句柄——测试用它观察「窗口已被到达」并放行。
pub(crate) struct CommitWindowGate {
    /// 提交路径是否已停在窗口内（可观察锚点）。
    reached: AtomicBool,
    /// 放行信号。`notify_one` 在无等待者时保留一个许可 ⇒ 放行先于到达也不
    /// 会把提交路径永久卡在窗口里。
    release: Notify,
}

impl CommitWindowGate {
    /// 提交路径是否已停在窗口内。
    pub(crate) fn reached(&self) -> bool {
        self.reached.load(Ordering::SeqCst)
    }

    /// 放行停在窗口内的提交路径。
    pub(crate) fn release(&self) {
        self.release.notify_one();
    }

    async fn park(&self) {
        self.reached.store(true, Ordering::SeqCst);
        self.release.notified().await;
    }
}

type ArmedMap = Mutex<Option<HashMap<PathBuf, Arc<CommitWindowGate>>>>;

static BEFORE_DURABLE_ARMED: ArmedMap = Mutex::new(None);
static AFTER_DURABLE_ARMED: ArmedMap = Mutex::new(None);
static AFTER_SESSION_GATE_ARMED: ArmedMap = Mutex::new(None);
static ABORT_AFTER_WAL_ARMED: ArmedMap = Mutex::new(None);

/// 数据库路径统一转换为 WAL 路径键（与 `WALBuffer::wal_path()` 同源）。
fn wal_key(db_path: &Path) -> PathBuf {
    db_path.with_extension("wal")
}

fn arm(map: &ArmedMap, db_path: &Path) -> Arc<CommitWindowGate> {
    let gate = Arc::new(CommitWindowGate {
        reached: AtomicBool::new(false),
        release: Notify::new(),
    });
    let mut guard = map.lock().unwrap();
    guard
        .get_or_insert_with(HashMap::new)
        .insert(wal_key(db_path), gate.clone());
    gate
}

async fn pause(map: &ArmedMap, wal_path: &Path) {
    let gate = {
        let mut guard = map.lock().unwrap();
        match guard.as_mut() {
            Some(armed) => armed.remove(wal_path),
            None => None,
        }
    };
    if let Some(gate) = gate {
        gate.park().await;
    }
}

/// 布防「`CommitTxn` 入队前」窗口（数据库路径限定、一次消费、默认不生效）。
pub(crate) fn arm_commit_before_durable(db_path: &Path) -> Arc<CommitWindowGate> {
    arm(&BEFORE_DURABLE_ARMED, db_path)
}

/// 消费入队前窗（一次消费；未布防时立即返回）。
pub(crate) async fn pause_before_durable(wal_path: &Path) {
    pause(&BEFORE_DURABLE_ARMED, wal_path).await;
}

/// 布防「`CommitTxn` 确认持久后、可见性标记前」窗口（路径限定、一次消费、
/// 默认不生效）。
pub(crate) fn arm_commit_after_durable(db_path: &Path) -> Arc<CommitWindowGate> {
    arm(&AFTER_DURABLE_ARMED, db_path)
}

/// 消费持久后窗（一次消费；未布防时立即返回）。
pub(crate) async fn pause_after_durable(wal_path: &Path) {
    pause(&AFTER_DURABLE_ARMED, wal_path).await;
}

/// 布防「checkpoint 取得 `session_gate` 后首行」窗口（路径限定、一次消费、
/// 默认不生效）。
pub(crate) fn arm_checkpoint_after_session_gate(db_path: &Path) -> Arc<CommitWindowGate> {
    arm(&AFTER_SESSION_GATE_ARMED, db_path)
}

/// 消费检查点持锁首行窗（一次消费；未布防时立即返回）。
pub(crate) async fn pause_after_session_gate(wal_path: &Path) {
    pause(&AFTER_SESSION_GATE_ARMED, wal_path).await;
}

/// 布防「`AbortTxn` 追加后、清理页/索引前」窗口（路径限定、一次消费、
/// 默认不生效）。
pub(crate) fn arm_abort_after_wal(db_path: &Path) -> Arc<CommitWindowGate> {
    arm(&ABORT_AFTER_WAL_ARMED, db_path)
}

/// 消费中止入队后窗（一次消费；未布防时立即返回）。
pub(crate) async fn pause_abort_after_wal(wal_path: &Path) {
    pause(&ABORT_AFTER_WAL_ARMED, wal_path).await;
}

#[cfg(test)]
mod tests {
    //! MS70 Iteration 002（T5 / ISS102）：提交点、取消与失败终局状态机——确定性
    //! 取消矩阵（BEFORE_DURABLE / AFTER_DURABLE / 组决议前后）与崩溃式重开一致性。
    //!
    //! 断言只观察真实行为：错误/返回、运行期查询行、活跃集/`tx_versions`、WAL 记录
    //! 与崩溃式重开（`wal.shutdown` + drop，不 `close`）后的行。等待只以暂停门
    //! `reached()` 或可观察状态为锚点，超时仅作夹具防死锁报错，不作行为判据。

    use super::{
        arm_abort_after_wal, arm_checkpoint_after_session_gate, arm_commit_after_durable,
        arm_commit_before_durable, CommitWindowGate,
    };
    use crate::database::{CommitOutcome, Database};
    use crate::parser::parse_sql;
    use crate::pipeline::{
        execute_stage_in_tx_routed, plan_stage_routed, AttachRoute, RoutedTables,
    };
    use crate::storage::{IoFailPoint, StorageError};
    use crate::transaction::group_window::{
        arm_group_decision_window, arm_group_prepare_window, GroupWindowGate,
    };
    use crate::transaction::IsolationLevel;
    use crate::wal::{WalReader, WalRecord};
    use crate::{SqlOutcome, Value};
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;
    use tempfile::TempDir;

    async fn ok(db: &Database, sql: &str) {
        if let Err(e) = db.execute_sql(sql).await {
            panic!("{sql} must succeed: {}", e.message);
        }
    }

    async fn rows(db: &Database, sql: &str) -> Vec<Vec<Value>> {
        match db.execute_sql(sql).await {
            Ok(SqlOutcome::Rows { rows, .. }) => rows,
            other => panic!("{sql} must return rows: {other:?}"),
        }
    }

    fn wal_records(db_path: &Path) -> Vec<WalRecord> {
        let wal_path = db_path.with_extension("wal");
        if !wal_path.exists() {
            return Vec::new();
        }
        let mut reader = WalReader::open(&wal_path).unwrap();
        reader.read_all().unwrap()
    }

    async fn crash(db: &Database) {
        db.wal_buffer
            .as_ref()
            .unwrap()
            .shutdown()
            .await
            .expect("healthy WAL shutdown must succeed");
    }

    async fn wait_commit_gate(gate: &CommitWindowGate, what: &str) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !gate.reached() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{what}: commit window not reached within 5s"));
    }

    async fn wait_group_gate(gate: &GroupWindowGate, what: &str) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !gate.reached() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{what}: group window not reached within 5s"));
    }

    async fn wait_active_gone(db: &Database, tx_ids: &[u64], what: &str) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let active = db.transaction_manager.active_transactions().await;
                if tx_ids.iter().all(|id| !active.contains(id)) {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{what}: transactions {tx_ids:?} still active after 5s"));
    }

    async fn open_zero(dir: &TempDir, name: &str) -> (Database, PathBuf) {
        let path = dir.path().join(name);
        let db = Database::open_with_lock_wait(
            &path,
            IsolationLevel::RepeatableRead,
            None,
            Some(Duration::ZERO),
        )
        .await
        .unwrap();
        (db, path)
    }

    async fn expect_database_locked(db: &Database, sql: &str, what: &str) {
        let err = match db.execute_sql(sql).await {
            Ok(outcome) => panic!("{what}: expected DatabaseLocked, got {outcome:?}"),
            Err(e) => e,
        };
        assert!(
            err.message.contains("database is locked"),
            "{what}: expected DatabaseLocked, got {}",
            err.message
        );
        assert_eq!(err.sqlstate, None);
    }

    async fn open_file(dir: &TempDir, name: &str) -> (Database, PathBuf) {
        let path = dir.path().join(name);
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY)").await;
        db.checkpoint().await.unwrap();
        (db, path)
    }

    async fn routed_plan(
        main: &Database,
        route: &AttachRoute,
        sql: &str,
    ) -> (crate::executor::PhysicalPlan, RoutedTables) {
        let stmts = parse_sql(sql).expect("parse routed sql");
        let stmt = stmts.first().expect("one statement");
        let mut routed = RoutedTables::new();
        let plan = plan_stage_routed(main, sql, stmt, Some(route), &mut routed)
            .await
            .unwrap_or_else(|e| panic!("plan {sql}: {e}"));
        (plan, routed)
    }

    /// 显式事务在提交点前（`CommitTxn` 入队前）取消：不提交、无 `CommitTxn`；
    /// 句柄由 Drop 登记并在下一触发点回收；运行期与崩溃重开均未提交。
    #[tokio::test]
    async fn explicit_commit_cancel_before_durable_does_not_commit() {
        let dir = TempDir::new().unwrap();
        let (db, path) = open_file(&dir, "before.db").await;

        let tx = db.begin().await.unwrap();
        let tx_id = tx.id();
        db.execute_in_tx("INSERT INTO t VALUES (1)", &tx)
            .await
            .unwrap();
        let gate = arm_commit_before_durable(&path);
        let committer = db.clone();
        let handle = tokio::spawn(async move { committer.commit(tx).await });
        wait_commit_gate(&gate, "BEFORE_DURABLE").await;
        handle.abort();
        let _ = handle.await;

        // 取消发生在入队前：WAL 中不得出现该 tx 的 CommitTxn。
        db.wal_buffer.as_ref().unwrap().do_flush().await;
        assert!(
            !wal_records(&path)
                .iter()
                .any(|r| matches!(r, WalRecord::CommitTxn { tx_id: id, .. } if *id == tx_id)),
            "pre-commit cancellation must not enqueue CommitTxn: {:?}",
            wal_records(&path)
        );

        // 下一触发点（begin）回收被放弃事务；不提交。
        let trigger = db.begin().await.unwrap();
        assert!(
            !db.transaction_manager
                .active_transactions()
                .await
                .contains(&tx_id),
            "abandoned pre-commit tx must be reclaimed at next trigger"
        );
        assert!(db
            .transaction_manager
            .get_tx_versions(tx_id)
            .await
            .is_empty());
        assert!(rows(&db, "SELECT id FROM t").await.is_empty());
        db.rollback(trigger).await.unwrap();

        // 后续写正常且崩溃重开仍不可见旧行。
        ok(&db, "INSERT INTO t VALUES (2)").await;
        db.wal_buffer.as_ref().unwrap().do_flush().await;
        assert!(
            !wal_records(&path)
                .iter()
                .any(|r| matches!(r, WalRecord::CommitTxn { tx_id: id, .. } if *id == tx_id)),
            "reclaim after pre-commit cancel must not produce a CommitTxn"
        );
        crash(&db).await;
        drop(db);
        let reopened = Database::open(&path).await.unwrap();
        assert_eq!(
            rows(&reopened, "SELECT id FROM t ORDER BY id").await,
            vec![vec![Value::Int(2)]],
            "pre-commit cancelled row must stay absent after reopen"
        );
        reopened.close().await.unwrap();
    }

    /// 显式事务在 `CommitTxn` 已确认持久后取消：不可取消终局任务完成提交；
    /// 运行期可见、无 `AbortTxn`、活跃/版本清空，崩溃重开仍可见。
    #[tokio::test]
    async fn explicit_commit_cancel_after_durable_completes_and_survives_reopen() {
        let dir = TempDir::new().unwrap();
        let (db, path) = open_file(&dir, "after.db").await;

        let tx = db.begin().await.unwrap();
        let tx_id = tx.id();
        db.execute_in_tx("INSERT INTO t VALUES (1)", &tx)
            .await
            .unwrap();
        let gate = arm_commit_after_durable(&path);
        let committer = db.clone();
        let handle = tokio::spawn(async move { committer.commit(tx).await });
        wait_commit_gate(&gate, "AFTER_DURABLE").await;
        handle.abort();
        let _ = handle.await;
        gate.release();

        // 取消后触发一次回收（旧实现会在这里中止已持久事务）。
        let trigger = db.begin().await.unwrap();
        wait_active_gone(&db, &[tx_id], "after-durable terminal commit").await;
        db.rollback(trigger).await.unwrap();

        assert_eq!(
            rows(&db, "SELECT id FROM t").await,
            vec![vec![Value::Int(1)]],
            "post-commit-point cancellation must complete the committed visibility"
        );
        db.wal_buffer.as_ref().unwrap().do_flush().await;
        let records = wal_records(&path);
        assert!(
            records
                .iter()
                .any(|r| matches!(r, WalRecord::CommitTxn { tx_id: id, .. } if *id == tx_id)),
            "CommitTxn must be persisted: {records:?}"
        );
        assert!(
            !records
                .iter()
                .any(|r| matches!(r, WalRecord::AbortTxn { tx_id: id } if *id == tx_id)),
            "post-commit-point cancel must not write AbortTxn: {records:?}"
        );
        assert!(db.transaction_manager.active_transactions().await.is_empty());
        assert!(db
            .transaction_manager
            .get_tx_versions(tx_id)
            .await
            .is_empty());

        crash(&db).await;
        drop(db);
        let reopened = Database::open(&path).await.unwrap();
        assert_eq!(
            rows(&reopened, "SELECT id FROM t").await,
            vec![vec![Value::Int(1)]],
            "durably committed row must survive reopen"
        );
        reopened.close().await.unwrap();
    }

    /// auto-commit DML 在 `CommitTxn` 确认持久后取消：终局完成、运行期与重开
    /// 均可见、无 `AbortTxn`、活跃/版本清空。
    #[tokio::test]
    async fn auto_commit_dml_cancel_after_durable_completes_and_survives_reopen() {
        let dir = TempDir::new().unwrap();
        let (db, path) = open_file(&dir, "auto_after.db").await;

        let gate = arm_commit_after_durable(&path);
        let runner = db.clone();
        let handle = tokio::spawn(async move { runner.execute_sql("INSERT INTO t VALUES (7)").await });
        wait_commit_gate(&gate, "auto-commit AFTER_DURABLE").await;
        let active = db.transaction_manager.active_transactions().await;
        assert_eq!(active.len(), 1, "auto-commit tx must be active at window");
        let tx_id = active[0];
        handle.abort();
        let _ = handle.await;
        gate.release();

        let trigger = db.begin().await.unwrap();
        wait_active_gone(&db, &[tx_id], "auto-commit after-durable terminal").await;
        db.rollback(trigger).await.unwrap();

        assert_eq!(
            rows(&db, "SELECT id FROM t").await,
            vec![vec![Value::Int(7)]],
            "auto-commit post-commit-point cancel must stay committed"
        );
        db.wal_buffer.as_ref().unwrap().do_flush().await;
        let records = wal_records(&path);
        assert!(
            records
                .iter()
                .any(|r| matches!(r, WalRecord::CommitTxn { tx_id: id, .. } if *id == tx_id)),
            "auto-commit CommitTxn must be persisted: {records:?}"
        );
        assert!(
            !records
                .iter()
                .any(|r| matches!(r, WalRecord::AbortTxn { tx_id: id } if *id == tx_id)),
            "auto-commit post-commit-point cancel must not write AbortTxn: {records:?}"
        );
        assert!(db.transaction_manager.active_transactions().await.is_empty());
        assert!(db
            .transaction_manager
            .get_tx_versions(tx_id)
            .await
            .is_empty());

        crash(&db).await;
        drop(db);
        let reopened = Database::open(&path).await.unwrap();
        assert_eq!(
            rows(&reopened, "SELECT id FROM t").await,
            vec![vec![Value::Int(7)]],
            "auto-committed row must survive reopen"
        );
        reopened.close().await.unwrap();
    }

    /// 组提交在决议持久后取消（`Database::commit` 路径）：成员由不可取消终局
    /// 任务完成，不留 `AbortTxn`、不被回收中止；运行期与重开均可见。
    #[tokio::test]
    async fn group_commit_cancel_after_decision_completes_without_abort() {
        let dir = TempDir::new().unwrap();
        let main_path = dir.path().join("main.db");
        let other_path = dir.path().join("other.db");
        let main = Database::open(&main_path).await.unwrap();
        let other = Arc::new(Database::open(&other_path).await.unwrap());
        ok(&main, "CREATE TABLE t (id INT PRIMARY KEY)").await;
        ok(&other, "CREATE TABLE u (id INT PRIMARY KEY)").await;
        main.checkpoint().await.unwrap();
        other.checkpoint().await.unwrap();
        let mut dbs = HashMap::new();
        dbs.insert("o".to_string(), other.clone());
        let route = AttachRoute::new(dbs);

        let tx = main.begin().await.unwrap();
        let main_tx = tx.id();
        main.execute_in_tx("INSERT INTO t VALUES (1)", &tx)
            .await
            .unwrap();
        let (plan, routed) = routed_plan(&main, &route, "INSERT INTO o.u VALUES (5)").await;
        execute_stage_in_tx_routed(&main, plan, main_tx, &routed)
            .await
            .unwrap();
        let part_tx = other
            .transaction_manager
            .active_transactions()
            .await
            .into_iter()
            .next()
            .expect("participant active");

        let decision_gate = arm_group_decision_window(&main_path);
        let after_gate = arm_commit_after_durable(&main_path);
        let committer = main.clone();
        let handle = tokio::spawn(async move { committer.commit(tx).await });
        wait_group_gate(&decision_gate, "group decision").await;
        handle.abort();
        let _ = handle.await;
        // 分离终局任务的主成员提交在 CommitTxn 持久后停在 AFTER_DURABLE。
        wait_commit_gate(&after_gate, "group member AFTER_DURABLE").await;

        // 此刻触发回收：已进入提交终局的主成员不得被中止。
        let trigger = main.begin().await.unwrap();
        after_gate.release();

        wait_active_gone(&main, &[main_tx], "group main terminal").await;
        wait_active_gone(&other, &[part_tx], "group participant terminal").await;
        main.rollback(trigger).await.unwrap();

        assert_eq!(
            rows(&main, "SELECT id FROM t").await,
            vec![vec![Value::Int(1)]],
            "group primary row must be visible after post-decision cancel"
        );
        assert_eq!(
            rows(&other, "SELECT id FROM u").await,
            vec![vec![Value::Int(5)]],
            "group participant row must be visible after post-decision cancel"
        );
        main.wal_buffer.as_ref().unwrap().do_flush().await;
        other.wal_buffer.as_ref().unwrap().do_flush().await;
        let main_records = wal_records(&main_path);
        let other_records = wal_records(&other_path);
        assert!(
            !main_records
                .iter()
                .any(|r| matches!(r, WalRecord::AbortTxn { tx_id } if *tx_id == main_tx)),
            "post-decision cancel must not abort the primary: {main_records:?}"
        );
        assert!(
            !other_records
                .iter()
                .any(|r| matches!(r, WalRecord::AbortTxn { tx_id } if *tx_id == part_tx)),
            "post-decision cancel must not abort the participant: {other_records:?}"
        );
        assert!(main.transaction_manager.active_transactions().await.is_empty());
        assert!(other.transaction_manager.active_transactions().await.is_empty());

        crash(&main).await;
        crash(&other).await;
        drop(routed);
        drop(route);
        drop(other);
        drop(main);
        let main_re = Database::open(&main_path).await.unwrap();
        let other_re = Database::open(&other_path).await.unwrap();
        assert_eq!(
            rows(&main_re, "SELECT id FROM t").await,
            vec![vec![Value::Int(1)]]
        );
        assert_eq!(
            rows(&other_re, "SELECT id FROM u").await,
            vec![vec![Value::Int(5)]]
        );
        main_re.close().await.unwrap();
        other_re.close().await.unwrap();
    }

    /// T6（ISS88）：组提交等待超时（`CommittedLocalPending`）时未收敛成员闸门
    /// 保持（零预算新写被拒）；已收敛主成员释放；未收敛成员终局完成后释放且无
    /// 残闸。
    #[tokio::test]
    async fn group_commit_timeout_keeps_unresolved_member_gate_until_terminal() {
        let dir = TempDir::new().unwrap();
        let main_path = dir.path().join("main.db");
        let other_path = dir.path().join("other.db");
        let main = Database::open_with_lock_wait(
            &main_path,
            IsolationLevel::RepeatableRead,
            None,
            Some(Duration::ZERO),
        )
        .await
        .unwrap();
        let other = Arc::new(
            Database::open_with_lock_wait(
                &other_path,
                IsolationLevel::RepeatableRead,
                None,
                Some(Duration::ZERO),
            )
            .await
            .unwrap(),
        );
        ok(&main, "CREATE TABLE t (id INT PRIMARY KEY)").await;
        ok(&other, "CREATE TABLE u (id INT PRIMARY KEY)").await;
        main.checkpoint().await.unwrap();
        other.checkpoint().await.unwrap();
        let mut dbs = HashMap::new();
        dbs.insert("o".to_string(), other.clone());
        let route = AttachRoute::new(dbs);

        let tx = main.begin().await.unwrap();
        let main_tx = tx.id();
        main.execute_in_tx("INSERT INTO t VALUES (1)", &tx)
            .await
            .unwrap();
        let (plan, routed) = routed_plan(&main, &route, "INSERT INTO o.u VALUES (5)").await;
        execute_stage_in_tx_routed(&main, plan, main_tx, &routed)
            .await
            .unwrap();
        let part_tx = other
            .transaction_manager
            .active_transactions()
            .await
            .into_iter()
            .next()
            .expect("participant active");

        // 参与者成员在 CommitTxn 持久后停在 AFTER_DURABLE：主库收敛等待必然
        // 走生产超时，返回 CommittedLocalPending（未收敛成员 = 参与者）。
        let gate = arm_commit_after_durable(&other_path);
        let committer = main.clone();
        let handle = tokio::spawn(async move { committer.commit(tx).await });
        wait_commit_gate(&gate, "participant AFTER_DURABLE").await;
        let outcome = tokio::time::timeout(Duration::from_secs(10), handle)
            .await
            .expect("group convergence wait must finish within production timeout")
            .expect("commit task must not panic")
            .expect("durable group decision must yield a structured outcome");
        match outcome {
            CommitOutcome::CommittedLocalPending { unresolved_tx_ids } => {
                assert_eq!(
                    unresolved_tx_ids,
                    vec![part_tx],
                    "only the paused participant may remain unresolved"
                );
            }
            other_outcome => panic!("expected CommittedLocalPending, got {other_outcome:?}"),
        }

        // 主成员已收敛：主库活跃集空、行可见、闸门释放（零预算新写成功）。
        assert!(!main
            .transaction_manager
            .active_transactions()
            .await
            .contains(&main_tx));
        assert_eq!(
            rows(&main, "SELECT id FROM t").await,
            vec![vec![Value::Int(1)]]
        );
        ok(&main, "INSERT INTO t VALUES (7)").await;

        // 未收敛参与者仍活跃且其写闸门保持：零预算新写即时 DatabaseLocked。
        assert!(other
            .transaction_manager
            .active_transactions()
            .await
            .contains(&part_tx));
        expect_database_locked(
            &other,
            "INSERT INTO u VALUES (99)",
            "unresolved participant must keep its write gate after group timeout",
        )
        .await;

        // 放行未收敛成员：终局完成（提交本地可见）后释放闸门，零预算新写成功。
        gate.release();
        wait_active_gone(&other, &[part_tx], "participant terminal completion").await;
        ok(&other, "INSERT INTO u VALUES (99)").await;
        assert_eq!(
            rows(&other, "SELECT id FROM u ORDER BY id").await,
            vec![vec![Value::Int(5)], vec![Value::Int(99)]]
        );
        // 无残闸：下一次零预算写仍成功。
        ok(&other, "INSERT INTO u VALUES (100)").await;

        drop(routed);
        drop(route);
        drop(other);
        drop(main);
    }

    /// T6（ISS88）：auto-commit DML 在终局任务运行（AFTER_DURABLE 暂停）期间
    /// 被取消时，语句级写闸门不得随调用方 future 提前释放；另一零预算写者被
    /// 拒；终局完成后释放且无残闸。
    #[tokio::test]
    async fn cancelled_auto_commit_dml_keeps_write_gate_until_terminal_completion() {
        let dir = TempDir::new().unwrap();
        let (db, path) = open_zero(&dir, "auto_gate.db").await;
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY)").await;
        db.checkpoint().await.unwrap();

        let gate = arm_commit_after_durable(&path);
        let runner = db.clone();
        let handle = tokio::spawn(async move { runner.execute_sql("INSERT INTO t VALUES (1)").await });
        wait_commit_gate(&gate, "auto-commit AFTER_DURABLE").await;
        let active = db.transaction_manager.active_transactions().await;
        assert_eq!(active.len(), 1, "auto-commit tx must be active at window");
        let tx_id = active[0];
        handle.abort();
        let _ = handle.await;

        expect_database_locked(
            &db,
            "INSERT INTO t VALUES (2)",
            "cancelled auto-commit DML must keep its statement write gate until terminal",
        )
        .await;
        gate.release();
        wait_active_gone(&db, &[tx_id], "cancelled auto-commit terminal").await;

        ok(&db, "INSERT INTO t VALUES (2)").await;
        ok(&db, "INSERT INTO t VALUES (3)").await;
        assert_eq!(
            rows(&db, "SELECT id FROM t ORDER BY id").await,
            vec![
                vec![Value::Int(1)],
                vec![Value::Int(2)],
                vec![Value::Int(3)]
            ]
        );
        db.close().await.unwrap();
    }

    /// T6（ISS88）：显式提交在终局任务运行期间被取消：闸门持至终局完成才释放
    /// （期间零预算新写 DatabaseLocked；终局后新写成功且无残闸）。
    #[tokio::test]
    async fn cancelled_explicit_commit_keeps_gate_until_terminal_and_leaves_no_residual_gate() {
        let dir = TempDir::new().unwrap();
        let (db, path) = open_zero(&dir, "explicit_gate.db").await;
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY)").await;
        ok(&db, "CREATE TABLE u (id INT PRIMARY KEY)").await;
        db.checkpoint().await.unwrap();

        let tx = db.begin().await.unwrap();
        let tx_id = tx.id();
        db.execute_in_tx("INSERT INTO t VALUES (1)", &tx)
            .await
            .unwrap();
        let gate = arm_commit_after_durable(&path);
        let committer = db.clone();
        let handle = tokio::spawn(async move { committer.commit(tx).await });
        wait_commit_gate(&gate, "explicit AFTER_DURABLE").await;
        handle.abort();
        let _ = handle.await;

        expect_database_locked(
            &db,
            "INSERT INTO u VALUES (10)",
            "cancelled explicit commit must keep its write gate until terminal",
        )
        .await;
        gate.release();
        wait_active_gone(&db, &[tx_id], "cancelled explicit commit terminal").await;

        ok(&db, "INSERT INTO u VALUES (10)").await;
        ok(&db, "INSERT INTO u VALUES (11)").await;
        assert_eq!(
            rows(&db, "SELECT id FROM t").await,
            vec![vec![Value::Int(1)]]
        );
        assert_eq!(
            rows(&db, "SELECT id FROM u ORDER BY id").await,
            vec![vec![Value::Int(10)], vec![Value::Int(11)]]
        );
        db.close().await.unwrap();
    }

    /// ISS113 用例 1（单文件提交-检查点）：`CommitTxn` 持久后与版本提交标记
    /// 之间并发 checkpoint——旧窗口若可达则 checkpoint 先截断 WAL 并刷出
    /// 未标提交的页，崩溃重开后已提交行丢失；修复后提交终局持 `session_gate`
    /// 阻塞 checkpoint 至版本标记/清理完成，重开保留已提交行。
    #[tokio::test]
    async fn commit_checkpoint_window_preserves_committed_row_after_crash() {
        let dir = TempDir::new().unwrap();
        let (db, path) = open_file(&dir, "commit_cp.db").await;

        let tx = db.begin().await.unwrap();
        db.execute_in_tx("INSERT INTO t VALUES (1)", &tx)
            .await
            .unwrap();
        let durable_gate = arm_commit_after_durable(&path);
        let committer = db.clone();
        let commit_handle = tokio::spawn(async move { committer.commit(tx).await });
        wait_commit_gate(&durable_gate, "AFTER_DURABLE").await;

        let cp_gate = arm_checkpoint_after_session_gate(&path);
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let cp_db = db.clone();
        let cp_handle = tokio::spawn(async move {
            let _ = started_tx.send(());
            cp_db.checkpoint().await
        });
        // 闸门在 checkpoint 取得 session_gate 后首行；等该 task 跑到首个
        // 阻塞点再判定它是否进入持锁区（不用墙钟/轮询次数作判据）。
        started_rx.await.expect("checkpoint task must start");
        if cp_gate.reached() {
            // 旧窗口可达：checkpoint 在提交暂停于 AFTER_DURABLE 时进入。
            cp_gate.release();
            cp_handle
                .await
                .unwrap()
                .expect("checkpoint must finish");
            durable_gate.release();
            commit_handle
                .await
                .unwrap()
                .expect("commit must finish");
        } else {
            // 提交终局持有 session_gate：先完成提交，checkpoint 才能进入。
            durable_gate.release();
            commit_handle
                .await
                .unwrap()
                .expect("commit must finish");
            wait_commit_gate(&cp_gate, "AFTER_SESSION_GATE").await;
            cp_gate.release();
            cp_handle
                .await
                .unwrap()
                .expect("checkpoint must finish");
        }

        assert_eq!(
            rows(&db, "SELECT id FROM t ORDER BY id").await,
            vec![vec![Value::Int(1)]],
            "committed row must be visible at runtime"
        );
        crash(&db).await;
        drop(db);
        let reopened = Database::open(&path).await.unwrap();
        assert_eq!(
            rows(&reopened, "SELECT id FROM t ORDER BY id").await,
            vec![vec![Value::Int(1)]],
            "committed row must survive concurrent checkpoint crash reopen"
        );
        reopened.close().await.unwrap();
    }

    /// ISS113 用例 2（组提交主库 checkpoint 截断决议）：参与者 `CommitTxn`
    /// 确定性失败（`WalFsync`），主库本地已收敛；旧实现主库 `commit_member`
    /// 本地完成即注销主库 pending，外部 `checkpoint` 成功截断 `GroupDecision`，
    /// 参与者崩溃重开后按无决议中性化、已提交组写入丢失；修复后主库 pending
    /// 保留至全员收敛，checkpoint 返回 `PendingTransactionGroups` 且不截断
    /// WAL/位点，参与者重开按决议 promote 行可见。
    #[tokio::test]
    async fn group_decision_survives_primary_checkpoint_when_participant_commit_fails() {
        let dir = TempDir::new().unwrap();
        let main_path = dir.path().join("main.db");
        let other_path = dir.path().join("other.db");
        let main = Database::open(&main_path).await.unwrap();
        let other = Arc::new(Database::open(&other_path).await.unwrap());
        ok(&main, "CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR)").await;
        ok(&main, "INSERT INTO t VALUES (1, 'seed')").await;
        ok(&other, "CREATE TABLE u (id INT PRIMARY KEY, tag VARCHAR)").await;
        ok(&other, "INSERT INTO u VALUES (1, 'x')").await;
        main.checkpoint().await.unwrap();
        other.checkpoint().await.unwrap();

        let mut dbs = HashMap::new();
        dbs.insert("o".to_string(), other.clone());
        let route = AttachRoute::new(dbs);
        let tx = main.begin().await.unwrap();
        let main_tx = tx.id();
        main.execute_in_tx("INSERT INTO t VALUES (3, 'c')", &tx)
            .await
            .unwrap();
        let (plan, routed) = routed_plan(&main, &route, "INSERT INTO o.u VALUES (5, 'z')").await;
        execute_stage_in_tx_routed(&main, plan, main_tx, &routed)
            .await
            .unwrap();
        let part_tx = other
            .transaction_manager
            .active_transactions()
            .await
            .into_iter()
            .next()
            .expect("participant tx active");

        let prepare_gate = arm_group_prepare_window(&main_path);
        let committer = main.clone();
        let handle = tokio::spawn(async move { committer.commit(tx).await });
        wait_group_gate(&prepare_gate, "group prepare window").await;
        other.arm_io_failure(IoFailPoint::WalFsync);
        prepare_gate.release();

        let outcome = tokio::time::timeout(Duration::from_secs(10), handle)
            .await
            .expect("group convergence wait must finish within production timeout")
            .expect("commit task must not panic")
            .expect("durable group decision must yield a structured outcome");
        match outcome {
            CommitOutcome::CommittedLocalPending { unresolved_tx_ids } => {
                assert_eq!(
                    unresolved_tx_ids,
                    vec![part_tx],
                    "only the failed participant may remain unresolved: {unresolved_tx_ids:?}"
                );
            }
            other_outcome => panic!("expected CommittedLocalPending, got {other_outcome:?}"),
        }
        assert!(
            !main
                .transaction_manager
                .active_transactions()
                .await
                .contains(&main_tx),
            "primary must have converged locally"
        );

        let wal_path = main_path.with_extension("wal");
        let site_path = main_path.with_extension("checkpoint");
        let wal_len_before = std::fs::metadata(&wal_path).unwrap().len();
        let site_before = std::fs::read(&site_path).unwrap();
        let checkpoint_result = main.checkpoint().await;

        // 崩溃式重开：不 close，丢弃未刷脏页。
        let _ = other.wal_buffer.as_ref().unwrap().shutdown().await;
        crash(&main).await;
        drop(routed);
        drop(route);
        drop(other);
        drop(main);

        let other_re = Database::open(&other_path).await.unwrap();
        let participant_rows = rows(&other_re, "SELECT tag FROM u WHERE id = 5").await;
        assert_eq!(
            participant_rows,
            vec![vec![Value::String("z".to_string())]],
            "participant row must be promoted via persisted GroupDecision after crash reopen; primary checkpoint result was {checkpoint_result:?}"
        );
        assert!(
            matches!(checkpoint_result, Err(StorageError::PendingTransactionGroups { .. })),
            "primary checkpoint must refuse while the group remains pending: {checkpoint_result:?}"
        );
        assert_eq!(
            std::fs::metadata(&wal_path).unwrap().len(),
            wal_len_before,
            "refused checkpoint must not truncate the primary WAL"
        );
        assert_eq!(
            std::fs::read(&site_path).unwrap(),
            site_before,
            "refused checkpoint must not move the checkpoint site"
        );
        let main_re = Database::open(&main_path).await.unwrap();
        assert_eq!(
            rows(&main_re, "SELECT id, name FROM t ORDER BY id").await,
            vec![
                vec![Value::Int(1), Value::String("seed".to_string())],
                vec![Value::Int(3), Value::String("c".to_string())]
            ],
            "primary rows must stay visible after crash reopen"
        );
        main_re.close().await.unwrap();
        other_re.close().await.unwrap();
    }

    /// ISS113 用例 3（中止-检查点）：`AbortTxn` 追加后、清理页/索引前并发
    /// checkpoint——旧实现可在中止暂停期间进入并刷出未中和墓碑/已删索引、
    /// 截断 `AbortTxn`，崩溃重开后中止删除生效且种子行丢失；修复后中止持
    /// `session_gate` 阻塞 checkpoint，重开后中止写入不可见、种子行与索引
    /// 恰一份且后续同键写读正常。
    #[tokio::test]
    async fn abort_checkpoint_window_preserves_seed_row_after_crash() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("abort_cp.db");
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)").await;
        ok(&db, "CREATE INDEX idx_v ON t (v)").await;
        ok(&db, "INSERT INTO t VALUES (1, 10)").await;
        db.checkpoint().await.unwrap();

        let tx = db.begin().await.unwrap();
        db.execute_in_tx("DELETE FROM t WHERE id = 1", &tx)
            .await
            .unwrap();
        db.execute_in_tx("INSERT INTO t VALUES (2, 20)", &tx)
            .await
            .unwrap();
        let abort_gate = arm_abort_after_wal(&path);
        let roller = db.clone();
        let rollback_handle = tokio::spawn(async move { roller.rollback(tx).await });
        wait_commit_gate(&abort_gate, "ABORT_AFTER_WAL").await;

        let cp_gate = arm_checkpoint_after_session_gate(&path);
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let cp_db = db.clone();
        let cp_handle = tokio::spawn(async move {
            let _ = started_tx.send(());
            cp_db.checkpoint().await
        });
        started_rx.await.expect("checkpoint task must start");
        if cp_gate.reached() {
            // 旧窗口可达：checkpoint 在中止暂停于 ABORT_AFTER_WAL 时进入。
            cp_gate.release();
            cp_handle
                .await
                .unwrap()
                .expect("checkpoint must finish");
            abort_gate.release();
            rollback_handle
                .await
                .unwrap()
                .expect("rollback must finish");
        } else {
            // 中止持有 session_gate：先完成回滚，checkpoint 才能进入。
            abort_gate.release();
            rollback_handle
                .await
                .unwrap()
                .expect("rollback must finish");
            wait_commit_gate(&cp_gate, "AFTER_SESSION_GATE").await;
            cp_gate.release();
            cp_handle
                .await
                .unwrap()
                .expect("checkpoint must finish");
        }

        crash(&db).await;
        drop(db);
        let reopened = Database::open(&path).await.unwrap();
        assert_eq!(
            rows(&reopened, "SELECT id, v FROM t ORDER BY id").await,
            vec![vec![Value::Int(1), Value::Int(10)]],
            "aborted writes must not survive: only the committed seed row remains"
        );
        assert_eq!(
            rows(&reopened, "SELECT id FROM t WHERE v = 10").await,
            vec![vec![Value::Int(1)]],
            "secondary index must still resolve the surviving seed row"
        );
        ok(&reopened, "INSERT INTO t VALUES (2, 20)").await;
        assert_eq!(
            rows(&reopened, "SELECT id, v FROM t ORDER BY id").await,
            vec![
                vec![Value::Int(1), Value::Int(10)],
                vec![Value::Int(2), Value::Int(20)]
            ],
            "same-key write after aborted transaction must work without duplicates"
        );
        assert_eq!(
            rows(&reopened, "SELECT id FROM t WHERE v = 20").await,
            vec![vec![Value::Int(2)]],
            "secondary index must resolve the new row exactly once"
        );
        reopened.close().await.unwrap();
    }
}
