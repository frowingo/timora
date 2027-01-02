//! Shared models, the driver contract and the bridge that runs drivers off the
//! UI thread.
//!
//! This crate must not depend on the UI or on any database client library.

mod bridge;
mod connection;
mod database_kind;
mod driver;
mod edit;
mod error;
mod highlight;
mod objects;
mod output;
mod row_count;
mod script;
mod value;

pub use bridge::{
    Answer, DriverRuntime, Event, EventKind, Events, RequestHandle, RequestId, Session,
};
pub use connection::{ConnectionOptions, ConnectionString, MongoDbSettings};
pub use database_kind::DatabaseKind;
pub use driver::{
    Capabilities, Connection, DEFAULT_ROW_LIMIT, DEFAULT_SIZE_LIMIT, DEFAULT_VALUE_LIMIT, Driver,
    EDIT_VALUE_LIMIT, QueryLanguage, QueryRequest, Reach, Table, TableRowCount,
};
pub use edit::{
    Comparison, EditColumn, EditableRows, FieldChange, Filter, RowChange, RowChanges, RowsRequest,
    Saved,
};
pub use error::{DriverError, ErrorKind};
pub use highlight::{Highlighter, LineState, TokenKind};
pub use objects::{ColumnDesign, DbObject, Folder, FolderParent, TableDesign};
pub use output::{
    Interrupted, MESSAGE_LIMIT, MessageKind, QueryEvent, QueryOutput, RESULT_LIMIT, ServerMessage,
};
pub use row_count::RowCount;
pub use script::{Names, Unconditional, WantedNames};
pub use value::{Column, Document, Row, Value};
