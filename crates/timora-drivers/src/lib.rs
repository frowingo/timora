//! Database drivers. Each one implements the `timora-core` contract in its own
//! module.
//!
//! See `docs/architecture.md` for the rules every driver must follow.

mod mongo;
mod postgres;
mod sql_server;

pub use mongo::MongoDb;
pub use postgres::PostgreSql;
pub use sql_server::SqlServer;
