//! Session-scoped explicit transaction state (MS11-T02 design D1).
//!
//! The CLI one-shot call creates one `TransactionSession` per `run_sql`
//! invocation; transaction statements (BEGIN/COMMIT/ROLLBACK) drive it and
//! ordinary statements execute through [`Database::execute_in_tx`] with the
//! session's transaction. Errors are [`SqlError`] values: the message keeps
//! the design D3 contract text byte for byte, and `sqlstate` is `Some("40001")`
//! only for serialization failures (MS68 design D11).

use crate::database::{CommitOutcome, Database};
use crate::result::SqlError;
use crate::transaction::Transaction;

/// Session-scoped explicit transaction state (MS11-T02 design D1).
///
/// One instance per statement loop (CLI `run_sql` in Iteration 001);
/// transaction statements drive it and ordinary statements execute through
/// [`Database::execute_in_tx`] with [`TransactionSession::tx`]. Methods
/// return [`SqlError`] carrying the design D3 contract text as the message —
/// the message string is the contract; `sqlstate` classifies serialization
/// failures only.
pub struct TransactionSession {
    tx: Option<Transaction>,
}

/// Fixed session contract messages (design D3): text unchanged, no SQLSTATE.
fn session_contract_error(message: &str) -> SqlError {
    SqlError {
        message: message.to_string(),
        sqlstate: None,
    }
}

/// Database transaction errors keep their Display text and forward the
/// `StorageError::sqlstate` classification (40001 for serialization failures).
fn session_storage_error(error: crate::storage::StorageError) -> SqlError {
    SqlError {
        message: error.to_string(),
        sqlstate: error.sqlstate().map(str::to_string),
    }
}

impl TransactionSession {
    pub fn new() -> Self {
        Self { tx: None }
    }

    /// Whether a transaction is currently open in this session.
    pub fn is_active(&self) -> bool {
        self.tx.is_some()
    }

    /// Id of the open transaction, or `None` when idle.
    pub fn tx_id(&self) -> Option<u64> {
        self.tx.as_ref().map(Transaction::id)
    }

    /// Borrow the open transaction for in-transaction statement execution
    /// (`Database::execute_in_tx`).
    pub fn tx(&self) -> Option<&Transaction> {
        self.tx.as_ref()
    }

    /// Open the session transaction.
    ///
    /// Errors with `transaction already active` when a transaction is already
    /// open (no nesting); the open transaction is left untouched.
    pub async fn begin(&mut self, db: &Database) -> Result<(), SqlError> {
        if self.tx.is_some() {
            return Err(session_contract_error("transaction already active"));
        }
        match db.begin().await {
            Ok(tx) => {
                self.tx = Some(tx);
                Ok(())
            }
            Err(e) => Err(session_storage_error(e)),
        }
    }

    /// Commit and close the session transaction.
    ///
    /// Errors with `no active transaction` when idle. The returned outcome
    /// distinguishes a fully committed transaction from one whose group
    /// decision is durable while local member convergence is still pending.
    pub async fn commit(&mut self, db: &Database) -> Result<CommitOutcome, SqlError> {
        match self.tx.take() {
            None => Err(session_contract_error("no active transaction")),
            Some(tx) => db.commit(tx).await.map_err(session_storage_error),
        }
    }

    /// Roll back and close the session transaction.
    ///
    /// Errors with `no active transaction` when idle.
    pub async fn rollback(&mut self, db: &Database) -> Result<(), SqlError> {
        match self.tx.take() {
            None => Err(session_contract_error("no active transaction")),
            Some(tx) => db.rollback(tx).await.map_err(session_storage_error),
        }
    }
}

impl Default for TransactionSession {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::Value;
    use crate::result::{SqlError, SqlOutcome};

    async fn open_db() -> (Database, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("session_test.db"))
            .await
            .unwrap();
        (db, dir)
    }

    fn expect_ok(resp: &std::result::Result<SqlOutcome, SqlError>, what: &str) {
        assert!(resp.is_ok(), "{what} failed: {:?}", resp);
    }

    fn query_rows(resp: std::result::Result<SqlOutcome, SqlError>, what: &str) -> Vec<Vec<Value>> {
        match resp {
            Ok(SqlOutcome::Rows { rows, .. }) => rows,
            other => panic!("{what}: expected Rows, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn begin_commit_roundtrip_persists_writes() {
        let (db, _dir) = open_db().await;
        expect_ok(&db.execute_sql("CREATE TABLE t (id INT)").await, "create t");

        let mut session = TransactionSession::new();
        assert!(!session.is_active());
        assert_eq!(session.tx_id(), None);

        session.begin(&db).await.unwrap();
        assert!(session.is_active());
        assert!(session.tx_id().is_some());

        expect_ok(
            &db.execute_in_tx("INSERT INTO t VALUES (1)", session.tx().unwrap())
                .await,
            "in-session insert",
        );
        session.commit(&db).await.unwrap();
        assert!(!session.is_active());
        assert_eq!(session.tx_id(), None);

        let rows = query_rows(
            db.execute_sql("SELECT id FROM t").await,
            "post-commit select",
        );
        assert_eq!(rows.len(), 1, "committed write must be visible");
        assert_eq!(rows[0][0], Value::Int(1));
    }

    #[tokio::test]
    async fn begin_rollback_discards_writes() {
        let (db, _dir) = open_db().await;
        expect_ok(&db.execute_sql("CREATE TABLE t (id INT)").await, "create t");

        let mut session = TransactionSession::new();
        session.begin(&db).await.unwrap();
        expect_ok(
            &db.execute_in_tx("INSERT INTO t VALUES (1)", session.tx().unwrap())
                .await,
            "in-session insert",
        );
        session.rollback(&db).await.unwrap();
        assert!(!session.is_active());

        let rows = query_rows(
            db.execute_sql("SELECT id FROM t").await,
            "post-rollback select",
        );
        assert_eq!(rows.len(), 0, "rolled-back write must be invisible");
    }

    #[tokio::test]
    async fn begin_twice_errors_and_keeps_first_transaction() {
        let (db, _dir) = open_db().await;
        let mut session = TransactionSession::new();
        session.begin(&db).await.unwrap();
        let tx_id = session.tx_id().unwrap();

        let err = session.begin(&db).await.unwrap_err();
        assert_eq!(err.message, "transaction already active");
        assert_eq!(err.sqlstate, None);
        assert!(session.is_active(), "original transaction must stay open");
        assert_eq!(session.tx_id(), Some(tx_id));
    }

    #[tokio::test]
    async fn commit_and_rollback_without_begin_error() {
        let (db, _dir) = open_db().await;
        let mut session = TransactionSession::new();

        let err = session.commit(&db).await.unwrap_err();
        assert_eq!(err.message, "no active transaction");
        assert_eq!(err.sqlstate, None);
        let err = session.rollback(&db).await.unwrap_err();
        assert_eq!(err.message, "no active transaction");
        assert_eq!(err.sqlstate, None);
    }

    #[tokio::test]
    async fn session_errors_keep_existing_messages() {
        let (db, _dir) = open_db().await;
        let mut session = TransactionSession::new();
        session.begin(&db).await.unwrap();

        let err = session.begin(&db).await.unwrap_err();
        assert_eq!(err.message, "transaction already active");
        assert_eq!(err.sqlstate, None);
        assert!(session.is_active(), "original transaction must stay open");
        session.rollback(&db).await.unwrap();

        let err = session.commit(&db).await.unwrap_err();
        assert_eq!(err.message, "no active transaction");
        assert_eq!(err.sqlstate, None);
        let err = session.rollback(&db).await.unwrap_err();
        assert_eq!(err.message, "no active transaction");
        assert_eq!(err.sqlstate, None);
    }

    #[tokio::test]
    async fn commit_of_conflicted_tx_reports_sqlstate_40001() {
        use crate::transaction::IsolationLevel;

        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_with_isolation(
            &dir.path().join("session_serializable_test.db"),
            IsolationLevel::Serializable,
        )
        .await
        .unwrap();
        expect_ok(
            &db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, n INT)")
                .await,
            "create t",
        );
        expect_ok(
            &db.execute_sql("INSERT INTO t VALUES (1, 0)").await,
            "seed",
        );

        let mut session = TransactionSession::new();
        session.begin(&db).await.unwrap();
        expect_ok(
            &db.execute_sql("UPDATE t SET n = 1 WHERE id = 1").await,
            "concurrent commit",
        );

        let write_err = db
            .execute_in_tx("UPDATE t SET n = 2 WHERE id = 1", session.tx().unwrap())
            .await
            .expect_err("conflicted write must fail with 40001");
        assert_eq!(write_err.sqlstate.as_deref(), Some("40001"));

        let commit_err = session
            .commit(&db)
            .await
            .expect_err("COMMIT of a poisoned session transaction must fail");
        assert_eq!(commit_err.sqlstate.as_deref(), Some("40001"));
        assert!(
            commit_err.message.starts_with("serialization failure: "),
            "commit message must be the StorageError Display text, got {:?}",
            commit_err.message
        );
        assert!(
            !session.is_active(),
            "the failed COMMIT must close the session transaction"
        );
        assert!(db.transaction_manager.active_transactions().await.is_empty());
    }

    #[tokio::test]
    async fn session_tx_id_consistent_with_database_allocation() {
        let (db, _dir) = open_db().await;
        let pre = db.begin().await.unwrap();
        let mut session = TransactionSession::new();
        session.begin(&db).await.unwrap();

        let session_id = session.tx_id().unwrap();
        assert!(
            session_id > pre.id(),
            "session tx_id must come from the same allocator as db.begin()"
        );

        // Terminate both transactions so the manager state stays clean.
        session.rollback(&db).await.unwrap();
        db.rollback(pre).await.unwrap();
    }
}
