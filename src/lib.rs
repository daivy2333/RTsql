//! RTsql library - Async embedded database components

#[cfg(feature = "cli")]
pub mod cli;
pub mod database;
pub mod diagnostics;
pub mod dump_restore;
pub mod executor;
#[cfg(feature = "network")]
pub mod network;
pub mod parser;
pub mod pipeline;
pub mod plan_cache;
pub mod result;
pub mod storage;
pub(crate) mod table_stats;
pub mod transaction;
pub mod wal;

// Re-export common types for convenience
pub use dump_restore::DumpOutput;
pub use executor::{ColumnConstraint, ColumnDef, ColumnType, PhysicalPlan, Value};
pub use parser::{parse_sql, PlanBuilder, PlanError};
pub use result::{ColumnMeta, RowCursor, SqlError, SqlOutcome};
