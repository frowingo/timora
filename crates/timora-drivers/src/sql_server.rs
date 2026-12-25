//! SQL Server, through `tiberius`.

mod batches;
mod catalog;
mod highlight;
mod messages;
mod reads;
mod scanner;
mod value;

use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use secrecy::ExposeSecret;
use tiberius::{AuthMethod, Client, Config, EncryptionLevel, QueryItem, error::Error};
use timora_core::{
    Capabilities, Connection, ConnectionOptions, DatabaseKind, Driver, DriverError, ErrorKind,
    Highlighter, Interrupted, QueryLanguage, QueryOutput, Row, Scope, ServerMessage, Table,
    TableRowCount,
};
use tokio::{net::TcpStream, time::timeout};
use tokio_util::{
    compat::{Compat, TokioAsyncWriteCompatExt},
    sync::CancellationToken,
};
use tracing::instrument::WithSubscriber;

use batches::Batch;
use messages::Messages;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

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
            schemas: true,
            estimated_row_counts: true,
            query_language: QueryLanguage::Sql,
        }
    }

    fn only_reads(&self, query: &str) -> bool {
        reads::only_reads(query)
    }

    fn highlighter(&self) -> Option<&'static dyn Highlighter> {
        Some(&highlight::TSql)
    }

    async fn connect(
        &self,
        options: &ConnectionOptions,
    ) -> Result<Box<dyn Connection>, DriverError> {
        match timeout(CONNECT_TIMEOUT, connect(options)).await {
            Ok(Ok((client, database))) => Ok(Box::new(SqlServerConnection {
                client: Some(client),
                database,
                checks: 0,
            })),
            Ok(Err(error)) => Err(connect_error(error, options)),
            Err(_) => Err(DriverError::new(
                ErrorKind::Connect,
                format!(
                    "{}:{} did not answer within {} seconds.",
                    options.host,
                    options.port,
                    CONNECT_TIMEOUT.as_secs()
                ),
            )),
        }
    }
}

type SqlClient = Client<Compat<TcpStream>>;

/// Connects and returns the database the server chose.
async fn connect(options: &ConnectionOptions) -> tiberius::Result<(SqlClient, Option<String>)> {
    messages::keep_listening();
    let tcp = TcpStream::connect((options.host.as_str(), options.port)).await?;
    tcp.set_nodelay(true)?;
    let mut client = Client::connect(config(options), tcp.compat_write()).await?;
    let answer = client.simple_query(catalog::CURRENT_DATABASE).await?;
    let database = answer.into_row().await?.and_then(|row| text(&row, 0));
    Ok((client, database))
}

fn text(row: &tiberius::Row, index: usize) -> Option<String> {
    let text = row.try_get::<&str, _>(index).ok().flatten()?;
    Some(text.to_owned())
}

fn config(options: &ConnectionOptions) -> Config {
    let mut config = Config::new();
    config.host(&options.host);
    config.port(options.port);
    if let Some(database) = &options.database {
        config.database(database);
    }
    config.application_name("Timora");
    config.authentication(AuthMethod::sql_server(
        &options.user,
        options.password.expose_secret(),
    ));
    config.encryption(EncryptionLevel::Required);
    if options.trust_server_certificate {
        config.trust_cert();
    }
    // The default ends every query that is silent for 30 seconds. Here the
    // user decides how long to wait.
    config.command_timeout(None);
    config
}

struct SqlServerConnection {
    /// Taken out while a request runs and put back only when the connection is
    /// in a known state, so a failure in between closes it.
    client: Option<SqlClient>,
    database: Option<String>,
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

    async fn use_database(
        &mut self,
        name: &str,
        cancel: &CancellationToken,
    ) -> Result<(), DriverError> {
        self.fetch(&catalog::use_database(name), cancel).await?;
        Ok(())
    }

    async fn list_databases(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, DriverError> {
        let rows = self.fetch(catalog::DATABASES, cancel).await?;
        rows.into_iter().map(catalog::name).collect()
    }

    async fn list_schemas(
        &mut self,
        database: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, DriverError> {
        let rows = self.fetch(&catalog::schemas(database), cancel).await?;
        rows.into_iter().map(catalog::name).collect()
    }

    async fn list_tables(
        &mut self,
        scope: &Scope,
        cancel: &CancellationToken,
    ) -> Result<Vec<Table>, DriverError> {
        let rows = self.fetch(&catalog::tables(scope), cancel).await?;
        rows.into_iter().map(catalog::table).collect()
    }

    async fn estimate_row_counts(
        &mut self,
        scope: &Scope,
        cancel: &CancellationToken,
    ) -> Result<Vec<TableRowCount>, DriverError> {
        let rows = self.fetch(&catalog::row_counts(scope), cancel).await?;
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

impl SqlServerConnection {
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
            _ => Self::Broken(DriverError {
                code: error.code(),
                ..DriverError::new(ErrorKind::ConnectionLost, text_of(&error))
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
}

impl Target<'_> {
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
            Self::Rows(_) => std::future::pending().await,
        }
    }

    async fn flush(&mut self) -> Result<(), Interrupted> {
        match self {
            Self::Output(output) => output.flush().await,
            Self::Rows(_) => Ok(()),
        }
    }
}

fn connect_error(error: Error, options: &ConnectionOptions) -> DriverError {
    match &error {
        Error::Tls(text) if !options.trust_server_certificate && text.contains("certificate") => {
            return DriverError::new(ErrorKind::Certificate, certificate_message(text));
        }
        Error::Io { message, .. } => {
            return DriverError::new(
                ErrorKind::Connect,
                format!("{}:{}: {message}", options.host, options.port),
            );
        }
        _ => {}
    }
    let kind = match error.code() {
        // Login failed; untrusted domain; locked out; password expired; password
        // must be changed.
        Some(18456 | 18452 | 18486 | 18487 | 18488) => ErrorKind::Authentication,
        _ => ErrorKind::Connect,
    };
    DriverError {
        code: error.code(),
        ..DriverError::new(kind, text_of(&error))
    }
}

/// Keeps the reason from `tiberius` and leaves out its advice, which is about
/// calling its functions.
fn certificate_message(text: &str) -> String {
    let reason = text
        .split_once("handshake: ")
        .and_then(|(_, rest)| rest.split_once(" To connect anyway"))
        .map(|(reason, _)| reason.trim_end_matches('.'));
    match reason {
        Some(reason) => format!("The server's certificate could not be verified: {reason}."),
        None => "The server's certificate could not be verified.".into(),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_query_is_not_ended_by_the_library() {
        let options = ConnectionOptions {
            host: "localhost".into(),
            port: 1433,
            database: None,
            user: "reader".into(),
            password: String::new().into(),
            trust_server_certificate: false,
        };
        assert_eq!(config(&options).get_command_timeout(), None);
    }
}
