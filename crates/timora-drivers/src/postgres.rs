//! PostgreSQL, through `tokio-postgres`. See `docs/decisions/0021-postgresql.md`.

mod address;
mod catalog;
mod connect;
mod edit;
mod highlight;
mod link;
mod objects;
mod reads;
mod scanner;
mod signal;
mod statements;
mod tls;
mod value;

use async_trait::async_trait;
use timora_core::{
    Capabilities, Connection, ConnectionOptions, ConnectionString, DEFAULT_SIZE_LIMIT,
    DatabaseKind, DbObject, Driver, DriverError, EditableRows, ErrorKind, Folder, FolderParent,
    Highlighter, QueryLanguage, QueryOutput, Reach, RowChanges, RowCount, RowsRequest, Saved,
    ServerMessage, Table, TableDesign, TableRowCount, Unconditional, WantedNames,
};
use tokio_util::sync::CancellationToken;

use crate::sql::{self, Dialect};

use link::{End, LimitedRows, Link, Target, TextRow};
use statements::Statement;

/// The driver for PostgreSQL.
pub struct PostgreSql;

#[async_trait]
impl Driver for PostgreSql {
    fn kind(&self) -> DatabaseKind {
        DatabaseKind::PostgreSql
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            default_schema: Some(catalog::DEFAULT_SCHEMA),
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
        Some(&highlight::PostgreSql)
    }

    fn server(&self, text: &str) -> Result<(String, Option<u16>), &'static str> {
        address::server(text)
    }

    fn connection_string(&self, text: &str) -> Option<Result<ConnectionString, String>> {
        address::connection_string(text)
    }

    fn browse(&self, table: &Table) -> Option<String> {
        Some(catalog::select_top(table))
    }

    fn folders(&self, parent: FolderParent) -> &'static [Folder] {
        objects::folders(parent)
    }

    async fn connect(
        &self,
        options: &ConnectionOptions,
    ) -> Result<Box<dyn Connection>, DriverError> {
        let link = connect::connect(options).await?;
        Ok(Box::new(PostgreSqlConnection {
            database: link.database.clone(),
            link: Some(link),
        }))
    }
}

struct PostgreSqlConnection {
    /// Taken out while a request runs and put back only when the connection is in a
    /// known state, so a failure in between closes it.
    link: Option<Link>,
    /// Never changes.
    database: String,
}

/// How long a change waits for others that hold the same row.
const BEGIN: &str = "BEGIN; SET LOCAL lock_timeout = '15s'";

#[async_trait]
impl Connection for PostgreSqlConnection {
    fn is_open(&self) -> bool {
        self.link.is_some()
    }

    fn current_database(&self) -> Option<&str> {
        Some(&self.database)
    }

    /// Each database can list all of them, but look only into itself.
    fn reach(&self) -> Reach {
        Reach::Database { list_from: None }
    }

    async fn use_database(&mut self, name: &str, _: &CancellationToken) -> Result<(), DriverError> {
        self.check(name)
    }

    async fn list_databases(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, DriverError> {
        let rows = self.fetch(catalog::DATABASES, cancel).await?;
        rows.into_iter().map(catalog::database).collect()
    }

    async fn list_tables(
        &mut self,
        database: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<Table>, DriverError> {
        self.check(database)?;
        let rows = self.fetch(&catalog::tables(), cancel).await?;
        rows.into_iter().map(catalog::table).collect()
    }

    async fn list_objects(
        &mut self,
        database: &str,
        owner: Option<&Table>,
        folder: Folder,
        cancel: &CancellationToken,
    ) -> Result<Vec<DbObject>, DriverError> {
        self.check(database)?;
        let sql = objects::list(owner, folder)
            .ok_or_else(|| DriverError::unsupported("listing these objects"))?;
        let rows = self.fetch(&sql, cancel).await?;
        rows.into_iter().map(objects::object).collect()
    }

    async fn describe_table(
        &mut self,
        database: &str,
        table: &Table,
        cancel: &CancellationToken,
    ) -> Result<TableDesign, DriverError> {
        self.check(database)?;
        let rows = self.fetch(&objects::design(table), cancel).await?;
        if rows.is_empty() {
            return Err(gone());
        }
        let columns = rows.into_iter().map(objects::column_design);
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
        self.check(&request.database)?;
        let columns = self.columns(&request.table, cancel).await?;
        let sql = edit::read(request, &columns)?;
        let mut rows = LimitedRows {
            type_ids: edit::type_ids(&columns),
            rows: Vec::new(),
            size: 0,
        };
        let mut link = self.link()?;
        let result = link
            .run(&sql, &mut Target::Limited(&mut rows), cancel)
            .await;
        self.end(link, result).await?;
        if rows.size > DEFAULT_SIZE_LIMIT {
            return Err(DriverError::too_large_to_edit());
        }
        Ok(edit::rows(&columns, rows.rows))
    }

    async fn save_rows(&mut self, changes: &RowChanges, cancel: &CancellationToken) -> Saved {
        match self.save_all(changes, cancel).await {
            Ok(()) => Saved {
                count: changes.changes.len(),
                error: None,
            },
            Err(error) => Saved {
                count: 0,
                error: Some(error),
            },
        }
    }

    async fn estimate_row_counts(
        &mut self,
        database: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<TableRowCount>, DriverError> {
        self.check(database)?;
        let rows = self.fetch(&catalog::row_counts(), cancel).await?;
        rows.into_iter().map(catalog::row_count).collect()
    }

    /// Runs one statement after another. The first error ends the script.
    async fn run_query(
        &mut self,
        text: &str,
        output: &mut QueryOutput,
        cancel: &CancellationToken,
    ) -> Result<(), DriverError> {
        for statement in statements::split(text) {
            if cancel.is_cancelled() {
                return Err(DriverError::cancelled());
            }
            let result = self.run_statement(&statement, output, cancel).await;
            result.map_err(|error| DriverError {
                line: error.line.map(|line| line + statement.lines_above),
                ..error
            })?;
        }
        Ok(())
    }
}

fn gone() -> DriverError {
    DriverError::new(
        ErrorKind::Server,
        "The table is not there any more, or this user may not see it.",
    )
}

impl PostgreSqlConnection {
    fn check(&self, database: &str) -> Result<(), DriverError> {
        match self.database == database {
            true => Ok(()),
            false => Err(DriverError::unsupported(
                "using another database on the same connection",
            )),
        }
    }

    async fn columns(
        &mut self,
        table: &Table,
        cancel: &CancellationToken,
    ) -> Result<Vec<edit::Column>, DriverError> {
        let rows = self.fetch(&edit::columns(table), cancel).await?;
        if rows.is_empty() {
            return Err(gone());
        }
        rows.into_iter().map(edit::column).collect()
    }

    /// All changes or none, in one transaction.
    async fn save_all(
        &mut self,
        changes: &RowChanges,
        cancel: &CancellationToken,
    ) -> Result<(), DriverError> {
        let RowChanges {
            database,
            table,
            changes,
        } = changes;
        self.check(database)?;
        let columns = self.columns(table, cancel).await?;
        let statements = changes
            .iter()
            .map(|change| edit::change(table, &columns, change))
            .collect::<Result<Vec<_>, _>>()?;
        let written = async {
            self.execute(BEGIN, cancel).await?;
            for (statement, changes_one) in &statements {
                let count = self.execute(statement, cancel).await?;
                if *changes_one && count != 1 {
                    return Err(DriverError::new(
                        ErrorKind::Server,
                        "Somebody else changed or deleted this row. Load the rows again to see it.",
                    ));
                }
            }
            Ok(())
        };
        let written: Result<(), DriverError> = written.await;
        let unstoppable = CancellationToken::new();
        if let Err(error) = written {
            if self.is_open() {
                // If this fails the connection is lost, and the server undoes it.
                let _ = self.execute("ROLLBACK", &unstoppable).await;
            }
            return Err(error);
        }
        // Not to be cancelled: nobody would know whether it was in time.
        let committed = self.execute("COMMIT", &unstoppable).await;
        committed.map(|_| ()).map_err(|error| match error.kind {
            ErrorKind::ConnectionLost => DriverError {
                message: "The connection was lost at the end, so the changes may or may not be \
                          saved. Load the rows again to see."
                    .into(),
                ..error
            },
            _ => error,
        })
    }

    /// Runs one of our own queries and returns all of its rows.
    async fn fetch(
        &mut self,
        sql: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<TextRow>, DriverError> {
        let mut rows = Vec::new();
        let mut link = self.link()?;
        let result = link.run(sql, &mut Target::Rows(&mut rows), cancel).await;
        self.end(link, result).await?;
        Ok(rows)
    }

    /// Runs one of our own statements and returns how many rows it changed.
    async fn execute(&mut self, sql: &str, cancel: &CancellationToken) -> Result<u64, DriverError> {
        let mut link = self.link()?;
        let mut rows = Vec::new();
        let result = link.run(sql, &mut Target::Rows(&mut rows), cancel).await;
        self.end(link, result).await
    }

    async fn run_statement(
        &mut self,
        statement: &Statement<'_>,
        output: &mut QueryOutput,
        cancel: &CancellationToken,
    ) -> Result<(), DriverError> {
        if statement.copies_to_client {
            return Err(DriverError::new(
                ErrorKind::Unsupported,
                "COPY with STDIN or STDOUT is not supported. To get rows out, run a SELECT and \
                 export its result.",
            ));
        }
        let mut link = self.link()?;
        let work = async {
            let columns = match statement.may_return_rows() {
                true => link.describe(statement.text, output, cancel).await?,
                false => Vec::new(),
            };
            let mut target = Target::Output { output, columns };
            let rows = link.run(statement.text, &mut target, cancel).await?;
            if let (Some(done), Target::Output { output, .. }) =
                (statement.verb().and_then(|verb| verb.done()), target)
            {
                let unit = if rows == 1 { "row" } else { "rows" };
                let text = format!("{} {unit} {done}", RowCount::Exact(rows));
                output.message(ServerMessage::info(text)).await?;
            }
            Ok(())
        };
        let result = work.await;
        self.end(link, result).await
    }

    fn link(&mut self) -> Result<Link, DriverError> {
        self.link.take().ok_or_else(DriverError::connection_lost)
    }

    /// Keeps the connection if it can be used again.
    async fn end<T>(&mut self, mut link: Link, result: Result<T, End>) -> Result<T, DriverError> {
        let result = match result {
            Ok(value) => Ok(value),
            Err(End::Failed(error)) => Err(error),
            Err(End::Broken(error)) => return Err(error),
            Err(End::Interrupted) => {
                if !link.stop().await {
                    // Dropping it here ends the session on the server.
                    return Err(DriverError::cancelled());
                }
                Err(DriverError::cancelled())
            }
        };
        self.link = Some(link);
        result
    }
}
