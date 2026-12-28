//! Database drivers. Each one implements the `timora-core` contract in its own
//! module.
//!
//! See `docs/architecture.md` for the rules every driver must follow.

mod cosmos;
mod mongo;
mod postgres;
mod sql_server;
mod sqlite;

pub use cosmos::CosmosDb;
pub use mongo::MongoDb;
pub use postgres::PostgreSql;
pub use sql_server::SqlServer;
pub use sqlite::Sqlite;
