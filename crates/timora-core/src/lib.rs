//! Shared models, the driver contract and the bridge that runs drivers off the
//! UI thread.
//!
//! This crate must not depend on the UI or on any database client library.

mod bridge;
mod connection;
mod database_kind;
mod driver;
mod error;
mod highlight;
mod output;
mod row_count;
mod value;

pub use bridge::{
    Answer, DriverRuntime, Event, EventKind, Events, RequestHandle, RequestId, Session,
};
pub use connection::{ConnectionOptions, ConnectionString, MongoDbSettings};
pub use database_kind::DatabaseKind;
pub use driver::{
    Capabilities, Connection, DEFAULT_ROW_LIMIT, Driver, QueryLanguage, QueryRequest, Reach, Table,
    TableRowCount,
};
pub use error::{DriverError, ErrorKind};
pub use highlight::{Highlighter, LineState, TokenKind};
pub use output::{
    Interrupted, MESSAGE_LIMIT, MessageKind, QueryEvent, QueryOutput, RESULT_LIMIT, ServerMessage,
};
pub use row_count::RowCount;
pub use value::{Column, Document, Row, Value};
