//! MySQL and MariaDB, through `mysql_async`. See `docs/decisions/0022-mysql.md`.

mod address;
mod catalog;
mod connect;
mod edit;
mod highlight;
mod reads;
mod response;
mod scanner;
mod script;
mod value;

use async_trait::async_trait;
use mysql_async::Conn;
use timora_core::{
    Capabilities, Connection, ConnectionOptions, ConnectionString, DEFAULT_SIZE_LIMIT,
    DatabaseKind, DbObject, Driver, DriverError, EditableRows, ErrorKind, Folder, FolderParent,
    Highlighter, QueryLanguage, QueryOutput, Row, RowChanges, RowsRequest, Saved, ServerMessage,
    Table, TableDesign, TableRowCount, Unconditional, WantedNames,
};
use tokio_util::sync::CancellationToken;

use crate::sql::{self, Dialect};

use connect::{Connected, Place};
use response::{End, Failure, LimitedRows, Summary, Target};
use script::Statement;

/// The most warnings to show for one statement.
const WARNING_LIMIT: u16 = 20;

/// The driver for MySQL.
pub struct MySql;

#[async_trait]
impl Driver for MySql {
    fn kind(&self) -> DatabaseKind {
        DatabaseKind::MySql
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            default_schema: None,
            estimated_row_counts: true,
            query_language: QueryLanguage::Sql,
            queries_one_table: false,
            edits_rows: true,
            charges_for_queries: false,
        }
    }

    fn only_reads(&self, query: &str) -> bool {
        reads::only_reads(query)
    }

    fn unconditional(&self, query: &str) -> Vec<Unconditional> {
        sql::unconditional::find(query, &scanner::tokens(query), Dialect::default())
    }

    fn format(&self, query: &str) -> Option<String> {
        Some(sql::format::format(
            query,
            Dialect::default(),
            scanner::tokens,
        ))
    }

    fn names_at(&self, query: &str, cursor: usize) -> Option<WantedNames> {
        sql::complete::wanted(query, cursor, Dialect::default(), scanner::tokens)
    }

    fn quoted(&self, name: &str) -> String {
        highlight::quoted(name)
    }

    fn highlighter(&self) -> Option<&'static dyn Highlighter> {
        Some(&highlight::MySqlSql)
    }

    fn server(&self, text: &str) -> Result<(String, Option<u16>), &'static str> {
        address::server(text)
    }

    fn connection_string(&self, text: &str) -> Option<Result<ConnectionString, String>> {
        address::connection_string(text)
    }

    fn browse(&self, table: &Table) -> Option<String> {
        let name = catalog::identifier(&table.name);
        Some(format!("SELECT *\nFROM {name}\nLIMIT 100"))
    }

    fn folders(&self, parent: FolderParent) -> &'static [Folder] {
        catalog::folders(parent)
    }

    async fn connect(
        &self,
        options: &ConnectionOptions,
    ) -> Result<Box<dyn Connection>, DriverError> {
        let Connected {
            conn,
            database,
            place,
        } = connect::connect(options).await?;
        Ok(Box::new(MySqlConnection {
            conn: Some(conn),
            database,
            place,
        }))
    }
}

struct MySqlConnection {
    /// Taken out while a request runs and put back only when the connection is in a known
    /// state, so a failure in between closes it.
    conn: Option<Conn>,
    database: Option<String>,
    place: Place,
}

#[async_trait]
impl Connection for MySqlConnection {
    fn is_open(&self) -> bool {
        self.conn.is_some()
    }

    fn current_database(&self) -> Option<&str> {
        self.database.as_deref()
    }

    async fn use_database(
        &mut self,
        name: &str,
        cancel: &CancellationToken,
    ) -> Result<(), DriverError> {
        let sql = format!("USE {}", catalog::identifier(name));
        self.fetch(&sql, cancel).await?;
        self.database = Some(name.into());
        Ok(())
    }

    async fn list_databases(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, DriverError> {
        let rows = self.fetch(catalog::DATABASES, cancel).await?;
        rows.into_iter().map(catalog::name).collect()
    }

    async fn list_tables(
        &mut self,
        database: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<Table>, DriverError> {
        let rows = self.fetch(&catalog::tables(database), cancel).await?;
        rows.into_iter().map(catalog::table).collect()
    }

    async fn list_objects(
        &mut self,
        database: &str,
        owner: Option<&Table>,
        folder: Folder,
        cancel: &CancellationToken,
    ) -> Result<Vec<DbObject>, DriverError> {
        let sql = catalog::objects(database, owner, folder)
            .ok_or_else(|| DriverError::unsupported("listing these objects"))?;
        match self.fetch(&sql, cancel).await {
            Ok(rows) => rows.into_iter().map(catalog::object).collect(),
            Err(error) if error.code == Some(catalog::NO_SUCH_VIEW) => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    async fn describe_table(
        &mut self,
        database: &str,
        table: &Table,
        cancel: &CancellationToken,
    ) -> Result<TableDesign, DriverError> {
        let rows = self
            .fetch(&catalog::design(database, table), cancel)
            .await?;
        if rows.is_empty() {
            return Err(catalog::gone());
        }
        let columns = rows.into_iter().map(catalog::column_design);
        Ok(TableDesign {
            columns: columns.collect::<Result<_, _>>()?,
            note: None,
        })
    }

    async fn read_rows(
        &mut self,
        request: &RowsRequest,
        cancel: &CancellationToken,
    ) -> Result<EditableRows, DriverError> {
        let columns = self
            .columns(&request.database, &request.table, cancel)
            .await?;
        let sql = edit::read(request, &columns)?;
        let mut rows = LimitedRows::default();
        let result = self.run(&sql, Target::Limited(&mut rows), cancel).await;
        result.map_err(|failure| failure.error)?;
        if rows.size > DEFAULT_SIZE_LIMIT {
            return Err(DriverError::too_large_to_edit());
        }
        Ok(edit::rows(&columns, rows.rows))
    }

    async fn save_rows(&mut self, changes: &RowChanges, cancel: &CancellationToken) -> Saved {
        let mut count = 0;
        let saved = self.save_all(changes, &mut count, cancel).await;
        Saved {
            count,
            error: saved.err(),
        }
    }

    async fn estimate_row_counts(
        &mut self,
        database: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<TableRowCount>, DriverError> {
        let rows = self.fetch(&catalog::row_counts(database), cancel).await?;
        rows.into_iter().map(catalog::row_count).collect()
    }

    /// Stops at the first statement that fails. What the ones before it did stays, unless
    /// the user began a transaction.
    async fn run_query(
        &mut self,
        text: &str,
        output: &mut QueryOutput,
        cancel: &CancellationToken,
    ) -> Result<(), DriverError> {
        let statements = script::split(text);
        let mut result = Ok(());
        let mut has_moved = false;
        for statement in &statements {
            if cancel.is_cancelled() {
                result = Err(DriverError::cancelled());
                break;
            }
            has_moved |= statement.moves;
            result = self.run_statement(statement, output, cancel).await;
            if result.is_err() {
                break;
            }
        }
        if has_moved && self.is_open() {
            // Only the server knows. Not to be cancelled, or nobody would.
            let current = self
                .fetch(catalog::CURRENT_DATABASE, &CancellationToken::new())
                .await?;
            self.database = current.into_iter().next().and_then(|row| {
                let mut values = row.into_iter();
                values.next().and_then(catalog::text)
            });
        }
        result
    }
}

/// How changes are saved: without the server cutting what is too long, with 0 as a value and not
/// as the next number, and without waiting long for others that hold the same row.
const SAVING: &str = "SET SESSION sql_mode = 'STRICT_ALL_TABLES,NO_AUTO_VALUE_ON_ZERO', \
                      SESSION innodb_lock_wait_timeout = 15";

const OPTIONS: &str = "SELECT @@SESSION.sql_mode, CAST(@@SESSION.innodb_lock_wait_timeout AS CHAR)";

impl MySqlConnection {
    async fn columns(
        &mut self,
        database: &str,
        table: &Table,
        cancel: &CancellationToken,
    ) -> Result<Vec<edit::Column>, DriverError> {
        let rows = self.fetch(&edit::columns(database, table), cancel).await?;
        if rows.is_empty() {
            return Err(catalog::gone());
        }
        rows.into_iter().map(edit::column).collect()
    }

    /// `count` is the number of changes that are in the database.
    async fn save_all(
        &mut self,
        changes: &RowChanges,
        count: &mut usize,
        cancel: &CancellationToken,
    ) -> Result<(), DriverError> {
        let RowChanges {
            database,
            table,
            changes,
        } = changes;
        let columns = self.columns(database, table, cancel).await?;
        let statements = changes
            .iter()
            .map(|change| edit::change(database, table, &columns, change))
            .collect::<Result<Vec<_>, _>>()?;
        let transactional = edit::is_transactional(database, table);
        let transactional = self.fetch(&transactional, cancel).await?;
        let can_undo = transactional == [[timora_core::Value::Int(1)]];

        let options = self.fetch(OPTIONS, cancel).await?;
        let mut options = options.into_iter().flatten().filter_map(catalog::text);
        let (Some(mode), Some(lock_timeout)) = (options.next(), options.next()) else {
            return Err(catalog::unexpected());
        };
        let unstoppable = CancellationToken::new();
        self.fetch(SAVING, &unstoppable).await?;
        let saved = self
            .save_statements(&statements, can_undo, count, cancel)
            .await;
        if self.is_open() {
            let usual = format!(
                "SET SESSION sql_mode = {}, SESSION innodb_lock_wait_timeout = {lock_timeout}",
                catalog::literal(&mode)
            );
            let restored = self.fetch(&usual, &unstoppable).await;
            // The next query must not run with these.
            if restored.is_err() {
                self.conn = None;
            }
        }
        saved
    }

    /// All or none, unless the storage engine of the table cannot undo a change.
    async fn save_statements(
        &mut self,
        statements: &[String],
        can_undo: bool,
        count: &mut usize,
        cancel: &CancellationToken,
    ) -> Result<(), DriverError> {
        let unstoppable = CancellationToken::new();
        let written = async {
            if can_undo {
                self.fetch("START TRANSACTION", cancel).await?;
            }
            for statement in statements {
                let mut none = Vec::new();
                let summary = self.run(statement, Target::Rows(&mut none), cancel).await;
                match summary.map_err(|failure| failure.error)?.affected_rows {
                    1 if can_undo => {}
                    1 => *count += 1,
                    _ => {
                        return Err(DriverError::new(
                            ErrorKind::Server,
                            "Somebody else changed or deleted this row. Load the rows again to \
                             see it.",
                        ));
                    }
                }
            }
            Ok(())
        };
        let written = written.await;
        if !can_undo {
            return written;
        }
        if written.is_err() {
            // If this fails the connection is lost, and the server undoes it.
            if self.is_open() && self.fetch("ROLLBACK", &unstoppable).await.is_err() {
                self.conn = None;
            }
            return written;
        }
        // Not to be cancelled: nobody would know whether it was in time.
        match self.fetch("COMMIT", &unstoppable).await {
            Ok(_) => {
                *count = statements.len();
                Ok(())
            }
            Err(error) if error.kind == ErrorKind::ConnectionLost => Err(DriverError {
                message: "The connection was lost at the end, so the changes may or may not be \
                          saved. Load the rows again to see."
                    .into(),
                ..error
            }),
            Err(error) => {
                self.conn = None;
                Err(error)
            }
        }
    }

    async fn run_statement(
        &mut self,
        statement: &Statement<'_>,
        output: &mut QueryOutput,
        cancel: &CancellationToken,
    ) -> Result<(), DriverError> {
        let target = Target::Output { output, statement };
        let summary = self.run(statement.text, target, cancel).await;
        let summary = summary.map_err(|failure| located(failure, statement))?;
        if summary.warnings > 0 {
            self.show_warnings(summary.warnings, output, cancel).await?;
        }
        Ok(())
    }

    async fn show_warnings(
        &mut self,
        count: u16,
        output: &mut QueryOutput,
        cancel: &CancellationToken,
    ) -> Result<(), DriverError> {
        let sql = format!("SHOW WARNINGS LIMIT {WARNING_LIMIT}");
        for row in self.fetch(&sql, cancel).await? {
            let mut texts = row.into_iter().filter_map(|value| match value {
                timora_core::Value::Int(number) => Some(number.to_string()),
                value => catalog::text(value),
            });
            if let (Some(level), Some(code), Some(text)) =
                (texts.next(), texts.next(), texts.next())
            {
                let message = ServerMessage {
                    code: code.parse().ok(),
                    ..ServerMessage::info(format!("{level}: {text}"))
                };
                output.message(message).await?;
            }
        }
        if count > WARNING_LIMIT {
            let more = format!("There are {} more warnings.", count - WARNING_LIMIT);
            output.message(ServerMessage::info(more)).await?;
        }
        Ok(())
    }

    /// Runs one of our own queries and returns all of its rows.
    async fn fetch(
        &mut self,
        sql: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<Row>, DriverError> {
        let mut rows = Vec::new();
        let result = self.run(sql, Target::Rows(&mut rows), cancel).await;
        result.map_err(|failure| failure.error)?;
        Ok(rows)
    }

    async fn run(
        &mut self,
        sql: &str,
        target: Target<'_>,
        cancel: &CancellationToken,
    ) -> Result<Summary, Failure> {
        let failed = |error| Failure { error, results: 0 };
        let mut conn = self
            .conn
            .take()
            .ok_or_else(|| failed(DriverError::connection_lost()))?;
        match response::read(&mut conn, &self.place, sql, target, cancel).await {
            End::Complete(result) => {
                self.conn = Some(conn);
                result
            }
            // Dropping the client ends the session on the server.
            End::Broken(error) => Err(failed(error)),
        }
    }
}

/// Adds the line. The server names one only for errors in the text itself, counted from the
/// beginning of the statement and at the end of the message.
fn located(failure: Failure, statement: &Statement<'_>) -> DriverError {
    let Failure { error, results } = failure;
    // With several in one text only the first one has a known place.
    if error.kind != ErrorKind::Server || statement.is_open && results > 0 {
        return error;
    }
    let named = error
        .message
        .rsplit_once(" at line ")
        .and_then(|(_, line)| line.parse::<u32>().ok())
        .unwrap_or(1);
    DriverError {
        line: Some(statement.line + named.saturating_sub(1)),
        ..error
    }
}
