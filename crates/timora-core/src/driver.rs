use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::{
    ConnectionOptions, ConnectionString, DatabaseKind, DbObject, DriverError, EditableRows, Folder,
    FolderParent, Highlighter, MongoDbSettings, QueryOutput, RowChanges, RowCount, RowsRequest,
    Saved, TableDesign, Unconditional, WantedNames,
};

/// The row limit of a query unless the user chooses another.
pub const DEFAULT_ROW_LIMIT: usize = 1_000;

/// The most of one value that a query loads, in bytes as the server sends them. It
/// is as much as a tab can show.
pub const DEFAULT_VALUE_LIMIT: usize = 10 * 1024 * 1024;

/// The most of one value that is loaded to edit it, in bytes. It is more than the
/// interface lets the user edit, so that a value that was cut is never written back.
pub const EDIT_VALUE_LIMIT: usize = 2 * 1024 * 1024;

/// The most memory for all rows of a query. Without it 1,000 rows could still be
/// many gigabytes.
pub const DEFAULT_SIZE_LIMIT: usize = 256 * 1024 * 1024;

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

    /// The statements of a query that change or delete rows without a condition, so that
    /// the interface can ask first. None for a database whose queries only read.
    fn unconditional(&self, _query: &str) -> Vec<Unconditional> {
        Vec::new()
    }

    /// The same query, laid out to be read. What the driver does not know how to lay out
    /// stays as it is. `None`, for any text, if this database has no layout.
    fn format(&self, _query: &str) -> Option<String> {
        None
    }

    /// Which names fit at this byte of a query. `None` if the interface should offer
    /// nothing there.
    fn names_at(&self, _query: &str, _cursor: usize) -> Option<WantedNames> {
        None
    }

    /// The name of a table or column as a query writes it, with quotes if it needs some.
    fn quoted(&self, name: &str) -> String {
        name.to_owned()
    }

    /// Colours for its query language, or `None` to show plain text.
    fn highlighter(&self) -> Option<&'static dyn Highlighter> {
        None
    }

    /// Splits what the user wrote as the server into its name and its port, if
    /// this database has a way to write both. The error is for the user and
    /// must not repeat the text.
    fn server(&self, text: &str) -> Result<(String, Option<u16>), &'static str> {
        Ok((text.trim().to_owned(), None))
    }

    /// Reads a connection string of this database. `None` if the text is
    /// something else. It can contain a password, so the error, which is for
    /// the user, must not repeat any of it.
    fn connection_string(&self, _text: &str) -> Option<Result<ConnectionString, String>> {
        None
    }

    /// Whether these settings are ones it knows. The error is for the user.
    fn check_settings(&self, _settings: &MongoDbSettings) -> Result<(), String> {
        Ok(())
    }

    /// A query that shows what is in a table or collection. `None` if the
    /// interface should not offer that.
    fn browse(&self, _table: &Table) -> Option<String> {
        None
    }

    /// The folders at a place. None in a folder that lists objects, and none below
    /// an object that has nothing to expand.
    fn folders(&self, _parent: FolderParent) -> &'static [Folder] {
        &[]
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

    /// What this connection can see. This does not ask the server.
    fn reach(&self) -> Reach {
        Reach::Server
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

    /// Makes later queries run on this table, for a database whose queries do not name
    /// it ([`Capabilities::queries_one_table`]).
    fn use_table(&mut self, _name: Option<&str>) {}

    /// The databases this user can open. With [`Reach::Database`] it can also
    /// name others, because only opening one shows whether that works.
    async fn list_databases(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, DriverError>;

    /// All tables or collections of a database, without views and row counts, so that
    /// a slow count never delays the list.
    async fn list_tables(
        &mut self,
        database: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<Table>, DriverError>;

    /// The objects of a folder that has no folders and no tables. With an `owner` it is
    /// the folder below this object.
    async fn list_objects(
        &mut self,
        _database: &str,
        _owner: Option<&Table>,
        _folder: Folder,
        _cancel: &CancellationToken,
    ) -> Result<Vec<DbObject>, DriverError> {
        Err(DriverError::unsupported("listing these objects"))
    }

    /// The columns of a table or view.
    async fn describe_table(
        &mut self,
        _database: &str,
        _table: &Table,
        _cancel: &CancellationToken,
    ) -> Result<TableDesign, DriverError> {
        Err(DriverError::unsupported("showing the design of a table"))
    }

    /// Some rows of a table, ready to be edited.
    async fn read_rows(
        &mut self,
        _request: &RowsRequest,
        _cancel: &CancellationToken,
    ) -> Result<EditableRows, DriverError> {
        Err(DriverError::unsupported("editing rows"))
    }

    /// Writes changes, all or none where the database can do that. Each one must
    /// change exactly one row, and only if it still is as it was read.
    async fn save_rows(&mut self, _changes: &RowChanges, _cancel: &CancellationToken) -> Saved {
        Saved {
            count: 0,
            error: Some(DriverError::unsupported("editing rows")),
        }
    }

    /// The server's own estimates. A table without one is left out. Only for
    /// databases with [`Capabilities::estimated_row_counts`].
    async fn estimate_row_counts(
        &mut self,
        _database: &str,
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

/// Which databases one connection can work with. This depends on the server, so
/// it is known only after connecting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reach {
    /// Every database of the server.
    Server,
    /// Only the current one. Each other database needs a connection of its own.
    Database {
        /// The database whose connection can list all others, unless it is the
        /// current one. The user may not be allowed to open it.
        list_from: Option<String>,
    },
}

/// What a database can do, so the interface does not offer the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    /// The schema whose name is left out, because most tables are in it. `None`
    /// for a database without schemas.
    pub default_schema: Option<&'static str>,
    /// The server keeps row counts that are cheap to read.
    pub estimated_row_counts: bool,
    pub query_language: QueryLanguage,
    /// A query does not say which table it is for, so the user chooses one next to the
    /// database.
    pub queries_one_table: bool,
    /// [`Connection::read_rows`] and [`Connection::save_rows`] work.
    pub edits_rows: bool,
    /// Every query costs money, so the interface asks before it runs one again.
    pub charges_for_queries: bool,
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
    /// The most bytes to load of one value. A longer one arrives as
    /// [`Value::Cut`](crate::Value::Cut).
    pub value_limit: usize,
    /// About how many bytes all rows or documents together may take. The first one is
    /// always delivered.
    pub size_limit: usize,
    /// Deliver only this result, counted from 0.
    pub only_result: Option<usize>,
    /// Run on this database, and go back to the current one afterwards.
    pub database: Option<String>,
    /// The table it is for, if queries do not name one
    /// ([`Capabilities::queries_one_table`]).
    pub table: Option<String>,
}

impl QueryRequest {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            row_limit: DEFAULT_ROW_LIMIT,
            value_limit: DEFAULT_VALUE_LIMIT,
            size_limit: DEFAULT_SIZE_LIMIT,
            only_result: None,
            database: None,
            table: None,
        }
    }

    /// Every row of one result of the query, with whole values. The caller has to pass
    /// them on instead of keeping them.
    pub fn complete(text: impl Into<String>, result: usize, database: Option<String>) -> Self {
        Self {
            text: text.into(),
            row_limit: usize::MAX,
            value_limit: usize::MAX,
            size_limit: usize::MAX,
            only_result: Some(result),
            database,
            table: None,
        }
    }
}

/// A table or collection.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Table {
    pub schema: Option<String>,
    pub name: String,
}

impl Table {
    /// The name to show: with its schema, unless that is the default one. Two
    /// tables of a database never have the same schema and name.
    pub fn label(&self, default_schema: Option<&str>) -> String {
        match self.schema.as_deref() {
            Some(schema) if Some(schema) != default_schema => format!("{schema}.{}", self.name),
            _ => self.name.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableRowCount {
    pub table: Table,
    pub rows: RowCount,
}
