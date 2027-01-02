//! SQL Server, through `tiberius`.

mod address;
mod batches;
mod catalog;
mod connect;
mod edit;
mod highlight;
mod messages;
mod objects;
mod reads;
mod scanner;
mod value;

use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use tiberius::{Client, QueryItem, error::Error};
use timora_core::{
    Capabilities, Connection, ConnectionOptions, ConnectionString, DEFAULT_SIZE_LIMIT,
    DatabaseKind, DbObject, Driver, DriverError, EDIT_VALUE_LIMIT, EditableRows, ErrorKind, Folder,
    FolderParent, Highlighter, Interrupted, QueryLanguage, QueryOutput, Reach, Row, RowChanges,
    RowsRequest, Saved, ServerMessage, Table, TableDesign, TableRowCount, Unconditional, Value,
    WantedNames,
};
use tokio::{net::TcpStream, time::timeout};
use tokio_util::{compat::Compat, sync::CancellationToken};
use tracing::instrument::WithSubscriber;

use crate::sql::{self, Dialect};

use batches::Batch;
use connect::Connected;
use messages::Messages;

/// T-SQL needs no semicolons.
const DIALECT: Dialect = Dialect { loose: true };

/// How long the server may take to confirm that it stopped a query. Undoing a
/// large change can take much longer. It then goes on without us.
const CANCEL_TIMEOUT: Duration = Duration::from_secs(5);

/// The driver for SQL Server.
pub struct SqlServer;

#[async_trait]
impl Driver for SqlServer {
    fn kind(&self) -> DatabaseKind {
        DatabaseKind::SqlServer
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            default_schema: Some("dbo"),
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
        sql::unconditional::find(query, &scanner::tokens(query), DIALECT)
    }

    fn format(&self, query: &str) -> Option<String> {
        Some(sql::format::format(query, DIALECT, scanner::tokens))
    }

    fn names_at(&self, query: &str, cursor: usize) -> Option<WantedNames> {
        sql::complete::wanted(query, cursor, DIALECT, scanner::tokens)
    }

    fn quoted(&self, name: &str) -> String {
        highlight::quoted(name)
    }

    fn highlighter(&self) -> Option<&'static dyn Highlighter> {
        Some(&highlight::TSql)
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
        let Connected {
            client,
            database,
            one_database,
        } = connect::connect(options).await?;
        Ok(Box::new(SqlServerConnection {
            client: Some(client),
            database,
            one_database,
            checks: 0,
        }))
    }
}

type SqlClient = Client<Compat<TcpStream>>;

fn text(row: &tiberius::Row, index: usize) -> Option<String> {
    let text = row.try_get::<&str, _>(index).ok().flatten()?;
    Some(text.to_owned())
}

struct SqlServerConnection {
    /// Taken out while a request runs and put back only when the connection is
    /// in a known state, so a failure in between closes it.
    client: Option<SqlClient>,
    database: Option<String>,
    /// On Azure SQL Database, no statement can use another database.
    one_database: bool,
    /// Numbers the checks after a cancelled request.
    checks: u64,
}

#[async_trait]
impl Connection for SqlServerConnection {
    fn is_open(&self) -> bool {
        self.client.is_some()
    }

    fn current_database(&self) -> Option<&str> {
        self.database.as_deref()
    }

    fn reach(&self) -> Reach {
        if !self.one_database {
            return Reach::Server;
        }
        let lists_all = |name: &str| name.eq_ignore_ascii_case(catalog::MASTER);
        Reach::Database {
            list_from: match self.current_database() {
                Some(current) if lists_all(current) => None,
                _ => Some(catalog::MASTER.into()),
            },
        }
    }

    async fn use_database(
        &mut self,
        name: &str,
        cancel: &CancellationToken,
    ) -> Result<(), DriverError> {
        if self.one_database {
            // This also refuses if it is another one.
            return self.path(name).map(|_| ());
        }
        self.fetch(&catalog::use_database(name), cancel).await?;
        Ok(())
    }

    async fn list_databases(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, DriverError> {
        let rows = self
            .fetch(catalog::databases(self.one_database), cancel)
            .await?;
        rows.into_iter().map(catalog::name).collect()
    }

    async fn list_tables(
        &mut self,
        database: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<Table>, DriverError> {
        let path = self.path(database)?;
        let sql = catalog::tables(&path);
        let rows = self.fetch(&sql, cancel).await?;
        rows.into_iter().map(catalog::table).collect()
    }

    async fn list_objects(
        &mut self,
        database: &str,
        owner: Option<&Table>,
        folder: Folder,
        cancel: &CancellationToken,
    ) -> Result<Vec<DbObject>, DriverError> {
        let path = self.path(database)?;
        let sql = objects::list(&path, owner, folder)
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
        let sql = objects::design(&self.path(database)?, table);
        let rows = self.fetch(&sql, cancel).await?;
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
        let path = self.path(&request.database)?;
        let columns = self.columns(&path, &request.table, cancel).await?;
        let sql = edit::read(&path, request, &columns)?;
        let mut rows = LimitedRows::default();
        self.run(&sql, Target::Limited(&mut rows), cancel).await?;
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
        let path = self.path(database)?;
        let sql = catalog::row_counts(&path);
        let rows = self.fetch(&sql, cancel).await?;
        rows.into_iter().map(catalog::row_count).collect()
    }

    async fn run_query(
        &mut self,
        text: &str,
        output: &mut QueryOutput,
        cancel: &CancellationToken,
    ) -> Result<(), DriverError> {
        let batches = batches::split(text);
        if let [batch] = batches.as_slice()
            && batch.repeat == 1
        {
            return self.run_batch(batch, output, cancel).await;
        }

        // Like Microsoft's tools, go on after a batch that failed. Its error is
        // a message, so that it stands between the messages of the others.
        let (mut failed, mut total) = (0_u64, 0_u64);
        for batch in &batches {
            for _ in 0..batch.repeat {
                if cancel.is_cancelled() {
                    return Err(DriverError::cancelled());
                }
                total += 1;
                match self.run_batch(batch, output, cancel).await {
                    Err(error) if error.kind == ErrorKind::Server => {
                        failed += 1;
                        output.message(ServerMessage::from(error)).await?;
                    }
                    result => result?,
                }
            }
        }
        if failed == 0 {
            return Ok(());
        }
        Err(DriverError::new(
            ErrorKind::Server,
            format!("{failed} of {total} batches failed."),
        ))
    }
}

/// How long a change waits for others that hold the same row.
const LOCK_TIMEOUT: &str = "SET LOCK_TIMEOUT 15000";

/// What a session starts with.
const USUAL_OPTIONS: &str = "SET XACT_ABORT OFF; SET LOCK_TIMEOUT -1";

fn gone() -> DriverError {
    DriverError::new(
        ErrorKind::Server,
        "The table is not there any more, or this user may not see it.",
    )
}

impl SqlServerConnection {
    async fn columns(
        &mut self,
        path: &str,
        table: &Table,
        cancel: &CancellationToken,
    ) -> Result<Vec<edit::Column>, DriverError> {
        let rows = self.fetch(&edit::columns(path, table), cancel).await?;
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
        let path = self.path(database)?;
        let columns = self.columns(&path, table, cancel).await?;
        let statements = changes
            .iter()
            .map(|change| edit::change(&path, table, &columns, change))
            .collect::<Result<Vec<_>, _>>()?;
        // With this option the server also undoes everything after an error.
        let begin = format!("{LOCK_TIMEOUT}; SET XACT_ABORT ON; BEGIN TRANSACTION");
        let written = async {
            self.fetch(&begin, cancel).await?;
            for statement in &statements {
                self.fetch(statement, cancel).await?;
            }
            Ok(())
        };
        let written = written.await;
        let unstoppable = CancellationToken::new();
        if let Err(error) = written {
            if self.is_open() {
                // If this fails the connection is lost, and the server undoes it.
                let undo = format!("IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION; {USUAL_OPTIONS}");
                let _ = self.fetch(&undo, &unstoppable).await;
            }
            return Err(error);
        }
        // Not to be cancelled: nobody would know whether it was in time.
        let commit = format!("COMMIT TRANSACTION; {USUAL_OPTIONS}");
        let committed = self.fetch(&commit, &unstoppable).await;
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

    /// What to write before the name of a view in this database.
    fn path(&self, database: &str) -> Result<String, DriverError> {
        if !self.one_database {
            return Ok(catalog::path(database));
        }
        let current = self.database.as_deref().unwrap_or_default();
        if current.to_lowercase() == database.to_lowercase() {
            return Ok(String::new());
        }
        Err(DriverError::unsupported(
            "using another database on the same connection",
        ))
    }

    async fn run_batch(
        &mut self,
        batch: &Batch<'_>,
        output: &mut QueryOutput,
        cancel: &CancellationToken,
    ) -> Result<(), DriverError> {
        let result = self.run(batch.text, Target::Output(output), cancel).await;
        result.map_err(|error| DriverError {
            line: error.line.map(|line| line + batch.lines_above),
            ..error
        })
    }

    /// Runs one of our own queries and returns all of its rows.
    async fn fetch(
        &mut self,
        sql: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<Row>, DriverError> {
        let mut rows = Vec::new();
        self.run(sql, Target::Rows(&mut rows), cancel).await?;
        Ok(rows)
    }

    async fn run(
        &mut self,
        sql: &str,
        mut target: Target<'_>,
        cancel: &CancellationToken,
    ) -> Result<(), DriverError> {
        let mut client = self
            .client
            .take()
            .ok_or_else(DriverError::connection_lost)?;
        client.set_value_limit(target.value_limit());
        let messages = Messages::new(self.database.take());
        let end = read_response(&mut client, sql, &mut target, &messages, cancel).await;
        self.database = messages.database();
        match end {
            End::Complete(result) => {
                self.client = Some(client);
                result
            }
            End::Broken(error) => Err(error),
            End::Interrupted => {
                self.checks += 1;
                let stopped = timeout(CANCEL_TIMEOUT, stop_request(&mut client, self.checks)).await;
                if let Ok(Some(database)) = stopped {
                    self.client = Some(client);
                    self.database = Some(database);
                }
                // Otherwise the client is dropped here. That ends the session
                // on the server, and with it whatever was still running.
                Err(DriverError::cancelled())
            }
        }
    }
}

/// How reading a response ended.
enum End {
    /// The whole response was read; the connection can be used again.
    Complete(Result<(), DriverError>),
    /// The connection failed.
    Broken(DriverError),
    /// The rest of the response is not wanted; the server may still be working.
    Interrupted,
}

impl From<Error> for End {
    fn from(error: Error) -> Self {
        // An error the server reports comes at the end of its response, except
        // for severity 20 and up, after which the server hangs up.
        match &error {
            Error::Server(server) if server.class() < 20 => Self::Complete(Err(DriverError {
                kind: ErrorKind::Server,
                message: server.message().into(),
                code: Some(server.code()),
                line: Some(server.line()).filter(|line| *line > 0),
            })),
            Error::Io { kind, message } => Self::Broken(DriverError::lost_by(*kind, message)),
            _ => Self::Broken(DriverError {
                code: error.code(),
                ..DriverError::lost(&text_of(&error))
            }),
        }
    }
}

impl From<Interrupted> for End {
    fn from(_: Interrupted) -> Self {
        Self::Interrupted
    }
}

async fn read_response(
    client: &mut SqlClient,
    sql: &str,
    target: &mut Target<'_>,
    messages: &Messages,
    cancel: &CancellationToken,
) -> End {
    match try_read_response(client, sql, target, messages, cancel).await {
        Ok(()) => End::Complete(Ok(())),
        Err(end) => end,
    }
}

async fn try_read_response(
    client: &mut SqlClient,
    sql: &str,
    target: &mut Target<'_>,
    messages: &Messages,
    cancel: &CancellationToken,
) -> Result<(), End> {
    // This waits for the first result, so a query that only prints never gets
    // past it until it is done.
    let starting = client
        .simple_query(sql)
        .with_subscriber(messages.subscriber());
    tokio::pin!(starting);
    let started = loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(End::Interrupted),
            () = messages.arrived() => target.messages(messages).await?,
            started = &mut starting => break started,
        }
    };
    target.messages(messages).await?;
    let mut stream = started?;

    loop {
        let item = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(End::Interrupted),
            () = messages.arrived() => {
                target.messages(messages).await?;
                continue;
            }
            () = target.batch_due() => {
                target.flush().await?;
                continue;
            }
            item = stream.next().with_subscriber(messages.subscriber()) => item,
        };
        // They came before the item.
        target.messages(messages).await?;
        match item.transpose()? {
            Some(QueryItem::Metadata(metadata)) => target.start(metadata.columns()).await?,
            Some(QueryItem::Row(row)) => target.row(row).await?,
            None => return Ok(()),
        }
    }
}

/// Tells the server to stop the current request and waits until it has. Returns
/// the current database if the connection can be used again.
async fn stop_request(client: &mut SqlClient, check: u64) -> Option<String> {
    // Sends an attention signal, SQL Server's own way to cancel.
    client.cancel_query().await.ok()?;
    // A leftover of the old response would be shown as the result of the next
    // query. The right answer to a new question proves that there is none.
    let expected = check.to_string();
    let answer = client
        .simple_query(format!("SELECT '{expected}', DB_NAME()"))
        .await
        .ok()?;
    let row = answer.into_row().await.ok()??;
    if text(&row, 0)? != expected {
        return None;
    }
    text(&row, 1)
}

/// Where a response goes.
enum Target<'a> {
    Output(&'a mut QueryOutput),
    Rows(&'a mut Vec<Row>),
    /// Rows of the user, to edit them.
    Limited(&'a mut LimitedRows),
}

/// Rows up to [`DEFAULT_SIZE_LIMIT`]. If they take more, they are not complete.
#[derive(Default)]
struct LimitedRows {
    rows: Vec<Row>,
    size: usize,
}

impl Target<'_> {
    fn value_limit(&self) -> usize {
        match self {
            Self::Output(output) => output.value_limit(),
            Self::Rows(_) => usize::MAX,
            Self::Limited(_) => EDIT_VALUE_LIMIT,
        }
    }

    async fn start(&mut self, columns: &[tiberius::Column]) -> Result<(), Interrupted> {
        match self {
            Self::Output(output) if !output.row_limit_reached() => {
                output.start_table(value::columns(columns)).await
            }
            _ => Ok(()),
        }
    }

    async fn row(&mut self, row: tiberius::Row) -> Result<(), Interrupted> {
        match self {
            // Stopping here would also stop, or undo, the statements that
            // follow. See "Row limit" in `docs/architecture.md`.
            Self::Output(output) if output.row_limit_reached() => Ok(()),
            Self::Output(output) => output.row(value::row(row)).await,
            Self::Rows(rows) => {
                rows.push(value::row(row));
                Ok(())
            }
            Self::Limited(limited) if limited.size > DEFAULT_SIZE_LIMIT => Ok(()),
            Self::Limited(limited) => {
                let row = value::row(row);
                limited.size += row.iter().map(Value::size).sum::<usize>();
                limited.rows.push(row);
                Ok(())
            }
        }
    }

    async fn messages(&mut self, messages: &Messages) -> Result<(), Interrupted> {
        for message in messages.take() {
            if let Self::Output(output) = self {
                output.message(message).await?;
            }
        }
        Ok(())
    }

    async fn batch_due(&self) {
        match self {
            Self::Output(output) => output.batch_due().await,
            Self::Rows(_) | Self::Limited(_) => std::future::pending().await,
        }
    }

    async fn flush(&mut self) -> Result<(), Interrupted> {
        match self {
            Self::Output(output) => output.flush().await,
            Self::Rows(_) | Self::Limited(_) => Ok(()),
        }
    }
}

/// The part of an error that means something to the user.
fn text_of(error: &Error) -> String {
    match error {
        Error::Server(server) => server.message().into(),
        Error::Io { message, .. } => message.clone(),
        other => other.to_string(),
    }
}
