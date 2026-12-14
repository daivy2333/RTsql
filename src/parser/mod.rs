//! SQL parser - Parse SQL to internal representation
//!
//! M4: Integrate sqlparser-rs

pub mod ast;
pub mod error;
pub mod fk_match;
pub mod placeholder;
pub mod planner;
pub mod rewrite;
pub mod value;

pub use ast::parse_sql;
pub use error::PlanError;
pub use placeholder::{assign_placeholder_indices, count_placeholders};
pub use planner::PlanBuilder;
pub use value::value_from_sqlparser;
