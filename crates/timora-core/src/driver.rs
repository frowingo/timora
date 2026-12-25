use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::{ConnectionOptions, DatabaseKind, DriverError, Highlighter, QueryOutput, RowCount};

/// The row limit of a query unless the user chooses another.
pub const DEFAULT_ROW_LIMIT: usize = 1_000;

/// One database product.
#[async_trait]
pub trait Driver: Send + Sync {
    fn kind(&self) -> DatabaseKind;

    fn capabilities(&self) -> Capabilities;

    /// Whether running this query a second time is certain to change nothing. If
    /// in doubt the answer is no, and the interface asks the user.
    fn only_reads(&self, _query: &str) -> bool {
        false
    }

    /// Colours for its query language, or `None` to show plain text.
    fn highlighter(&self) -> Option<&'static dyn Highlighter> {
        None
    }

    /// Opens a connection. Dropping the future abandons the attempt.
    async fn connect(
        &self,
        options: &ConnectionOptions,
    ) -> Result<Box<dyn Connection>, DriverError>;
}

/// An open connection, which runs one request at a time.
///
/// When `cancel` fires, a method must stop the work on the server, not only
/// stop waiting for it, and then return [`ErrorKind::Cancelled`]. If it cannot
/// leave the connection in a known state it must close it, which
/// [`Connection::is_open`] then reports and which ends the session.
///
/// [`ErrorKind::Cancelled`]: crate::ErrorKind::Cancelled
#[async_trait]
pub trait Connection: Send {
    /// Whether another request can be sent. This does not ask the server.
    fn is_open(&self) -> bool;

    /// The database that queries run on, as far as the server has said. A query
    /// can change it. This does not ask the server.
    fn current_database(&self) -> Option<&str> {
        None
    }

    /// Makes later queries run on another database and keeps the state of the
    /// session, such as temporary tables. A database that cannot do this
    /// returns the default, and the interface has to open another session.
    async fn use_database(
        &mut self,
        _name: &str,
        _cancel: &CancellationToken,
    ) -> Result<(), DriverError> {
        Err(DriverError::unsupported("changing the database"))
    }

    /// The databases this user can open.
    async fn list_databases(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, DriverError>;

    /// Only for databases with [`Capabilities::schemas`].
    async fn list_schemas(
        &mut self,
        _database: &str,
        _cancel: &CancellationToken,
    ) -> Result<Vec<String>, DriverError> {
        Err(DriverError::unsupported("schemas"))
    }

    /// Tables or collections, without row counts, so that a slow count never
    /// delays the list.
    async fn list_tables(
        &mut self,
        scope: &Scope,
        cancel: &CancellationToken,
    ) -> Result<Vec<Table>, DriverError>;

    /// The server's own estimates. A table without one is left out. Only for
    /// databases with [`Capabilities::estimated_row_counts`].
    async fn estimate_row_counts(
        &mut self,
        _scope: &Scope,
        _cancel: &CancellationToken,
    ) -> Result<Vec<TableRowCount>, DriverError> {
        Err(DriverError::unsupported("estimated row counts"))
    }

    /// Runs the text the user wrote and writes the results to `output`.
    async fn run_query(
        &mut self,
        text: &str,
        output: &mut QueryOutput,
        cancel: &CancellationToken,
    ) -> Result<(), DriverError>;
}

/// What a database can do, so the interface does not offer the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    /// Tables are grouped in schemas inside a database.
    pub schemas: bool,
    /// The server keeps row counts that are cheap to read.
    pub estimated_row_counts: bool,
    pub query_language: QueryLanguage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueryLanguage {
    Sql,
    /// `find`, `aggregate` and `count` on a collection.
    MongoDb,
}

/// A query and how much of its result to deliver.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryRequest {
    pub text: String,
    /// The most rows or documents to deliver, over all results of the query.
    pub row_limit: usize,
    /// Deliver only this result, counted from 0.
    pub only_result: Option<usize>,
    /// Run on this database, and go back to the current one afterwards.
    pub database: Option<String>,
}

impl QueryRequest {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            row_limit: DEFAULT_ROW_LIMIT,
            only_result: None,
            database: None,
        }
    }

    /// Every row of one result of the query.
    pub fn complete(text: impl Into<String>, result: usize, database: Option<String>) -> Self {
        Self {
            text: text.into(),
            row_limit: usize::MAX,
            only_result: Some(result),
            database,
        }
    }
}

/// Where to look for tables.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    pub database: String,
    /// `None` means every schema, or a database without schemas.
    pub schema: Option<String>,
}

/// A table or collection.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Table {
    pub schema: Option<String>,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableRowCount {
    pub table: Table,
    pub rows: RowCount,
}
