//! Transaction management - MVCC, concurrency control
//!
//! M3: Implement transaction ID allocation and MVCC snapshot read

mod error;
#[cfg(test)]
pub(crate) mod commit_window;
pub mod group;
pub mod group_window;
mod manager;
mod row_lock;
mod session;
mod snapshot;
mod tx_id;
mod version_chain;

/// Isolation level of a database (MS09 Iter000 D4).
///
/// Configured at open time via `Database::open_with_isolation` and fixed for
/// the lifetime of the database; there is no runtime switching.
///
/// - `RepeatableRead` (default): explicit transactions read their begin
///   snapshot across scans, indexes and DML read paths; a write based on a
///   stale begin snapshot aborts with SQLSTATE `40001` and poisons the
///   transaction (MS69).
/// - `ReadCommitted`: every statement evaluates against a snapshot taken at
///   statement start, so only transactions already committed at that point
///   are visible (dirty reads excluded); a transaction still sees its own
///   uncommitted writes.
/// - `Serializable`: explicit transactions read their begin snapshot; a
///   transaction whose begin snapshot is stale at its first write aborts
///   with SQLSTATE `40001` and must be retried as a whole (MS68).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IsolationLevel {
    #[default]
    RepeatableRead,
    ReadCommitted,
    Serializable,
}

pub use error::{Result, TransactionError};
pub use manager::{Transaction, TransactionManager};
pub use row_lock::RowLockTable;
pub use session::TransactionSession;
pub use snapshot::Snapshot;
pub use tx_id::TransactionId;
pub use version_chain::VersionHeader;
