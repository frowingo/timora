//! Shared models and, from phase 1, the driver contract.
//!
//! This crate must not depend on the UI or on any database client library.

mod database_kind;
mod row_count;

pub use database_kind::DatabaseKind;
pub use row_count::RowCount;
