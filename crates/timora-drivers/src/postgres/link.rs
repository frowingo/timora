//! One connection to the server: sends a statement, reads the answer in order, and
//! stops a statement on the server.

use std::{collections::VecDeque, future::poll_fn, pin::Pin, pin::pin, task::Poll, time::Duration};

use futures_util::StreamExt as _;
use timora_core::{
    DEFAULT_SIZE_LIMIT, DriverError, EDIT_VALUE_LIMIT, ErrorKind, Interrupted, QueryOutput, Row,
    ServerMessage, Value,
};
use tokio::time::{sleep, timeout};
use tokio_postgres::{
    AsyncMessage, Client, Connection, Error, SimpleQueryMessage, SimpleQueryRow, Socket,
    error::{DbError, ErrorPosition, Severity, SqlState},
};
use tokio_util::sync::CancellationToken;

use super::{signal::Server, tls::Stream, value};

/// How long the server may take to confirm that it stopped a statement.
const CANCEL_TIMEOUT: Duration = Duration::from_secs(5);

/// How long to wait for the end of one signal. Something between Timora and the server
/// may never close its connection.
const SIGNAL_TIMEOUT: Duration = Duration::from_secs(2);

/// When to ask again. The first signal does nothing if it arrives before the
/// statement does.
const CANCEL_AGAIN: Duration = Duration::from_millis(500);

/// Makes the server write values so that they can be read again, whatever its own
/// settings are, and asks where this is.
const START: &str = "SET datestyle TO ISO; SET intervalstyle TO postgres; \
     SET bytea_output TO hex; SET extra_float_digits TO 3; SELECT current_database()";

pub(super) type TextRow = Vec<Option<String>>;

pub(super) struct Link {
    client: Client,
    wire: Wire,
    server: Server,
    pub database: String,
}

/// How a request ended early.
pub(super) enum End {
    /// The server answered with an error; the connection can be used again.
    Failed(DriverError),
    /// The connection failed.
    Broken(DriverError),
    /// The rest is not wanted; the server may still be working.
    Interrupted,
}

impl From<Interrupted> for End {
    fn from(_: Interrupted) -> Self {
        Self::Interrupted
    }
}

/// The type of a column in the result of a statement.
pub(super) struct ColumnType {
    pub name: String,
    pub type_id: u32,
}

/// Where the answer to a statement goes.
pub(super) enum Target<'a> {
    Output {
        output: &'a mut QueryOutput,
        /// Empty if they are not known.
        columns: Vec<ColumnType>,
    },
    Rows(&'a mut Vec<TextRow>),
    /// Rows of the user, to edit them.
    Limited(&'a mut LimitedRows),
}

/// Rows up to [`DEFAULT_SIZE_LIMIT`]. If they take more, they are not complete.
pub(super) struct LimitedRows {
    /// The type of each column.
    pub type_ids: Vec<u32>,
    pub rows: Vec<Row>,
    pub size: usize,
}

impl Link {
    pub async fn start(
        client: Client,
        connection: Connection<Socket, Stream<Socket>>,
        server: Server,
    ) -> Result<Self, Error> {
        let mut wire = Wire {
            connection,
            waiting: VecDeque::new(),
        };
        let answer = {
            let mut starting = pin!(client.simple_query(START));
            loop {
                match wire.next(starting.as_mut()).await {
                    Step::Done(answer) => break answer?,
                    Step::Message(_) => {}
                    Step::Closed(error) => return Err(error),
                }
            }
        };
        let database = answer.iter().find_map(|message| match message {
            SimpleQueryMessage::Row(row) => row.try_get(0).ok().flatten(),
            _ => None,
        });
        Ok(Self {
            wire,
            server,
            database: database.unwrap_or_default().to_owned(),
            client,
        })
    }

    /// Asks for the columns of a statement without running it.
    pub async fn describe(
        &mut self,
        sql: &str,
        output: &mut QueryOutput,
        cancel: &CancellationToken,
    ) -> Result<Vec<ColumnType>, End> {
        let mut target = Target::Output {
            output,
            columns: Vec::new(),
        };
        let asking = pin!(self.client.prepare(sql));
        let statement = self
            .wire
            .wait(asking, &mut target, cancel)
            .await?
            .map_err(|error| failed(&error, sql))?;
        let columns = statement.columns().iter().map(|column| ColumnType {
            name: value::type_name(column.type_()),
            type_id: value::base(column.type_()).oid(),
        });
        Ok(columns.collect())
    }

    /// Runs one statement and returns how many rows it returned or changed.
    pub async fn run(
        &mut self,
        sql: &str,
        target: &mut Target<'_>,
        cancel: &CancellationToken,
    ) -> Result<u64, End> {
        let sending = pin!(self.client.simple_query_raw(sql));
        let answer = self
            .wire
            .wait(sending, target, cancel)
            .await?
            .map_err(|error| failed(&error, sql))?;
        let mut answer = pin!(answer);
        let (mut rows, mut failure) = (0, None);
        loop {
            let item = self.wire.wait(pin!(answer.next()), target, cancel).await;
            let item = match (item, &failure) {
                // The server says why before it hangs up.
                (Err(End::Broken(_)), Some(error)) => {
                    let error: &DriverError = error;
                    return Err(End::Broken(DriverError {
                        kind: ErrorKind::ConnectionLost,
                        ..error.clone()
                    }));
                }
                (item, _) => item?,
            };
            match item {
                Some(Ok(SimpleQueryMessage::RowDescription(columns))) => {
                    let names = columns.iter().map(|column| column.name());
                    target.start(names.collect()).await?;
                }
                Some(Ok(SimpleQueryMessage::Row(row))) => target.row(&row).await?,
                Some(Ok(SimpleQueryMessage::CommandComplete(count))) => rows = count,
                Some(Ok(_)) => {}
                // The answer goes on after an error, until the server is ready again.
                Some(Err(error)) => match failed(&error, sql) {
                    End::Failed(error) => failure = Some(error),
                    end => return Err(end),
                },
                None => break,
            }
        }
        match failure {
            Some(error) => Err(End::Failed(error)),
            None => Ok(rows),
        }
    }

    /// Stops what is running and says whether the connection can be used again.
    pub async fn stop(&mut self) -> bool {
        let stopping = async {
            loop {
                let token = self.client.cancel_token();
                if let Ok(false) = timeout(SIGNAL_TIMEOUT, self.server.stop(&token)).await {
                    return false;
                }
                // The answer to another question proves that the old one is over. It
                // must not be stopped by an earlier signal either.
                let mut asking = pin!(self.client.simple_query("SELECT 1"));
                let answer = loop {
                    let step = tokio::select! {
                        step = self.wire.next(asking.as_mut()) => step,
                        () = sleep(CANCEL_AGAIN) => break None,
                    };
                    match step {
                        Step::Done(answer) => break Some(answer),
                        Step::Message(_) => {}
                        Step::Closed(_) => return false,
                    }
                };
                match answer {
                    Some(Ok(_)) => return true,
                    Some(Err(error)) => match error.code() {
                        Some(code) if *code == SqlState::QUERY_CANCELED => {}
                        // Such as in a transaction that has failed.
                        code => return code.is_some(),
                    },
                    None => {}
                }
            }
        };
        timeout(CANCEL_TIMEOUT, stopping).await.unwrap_or(false)
    }
}

/// Reads from the server.
///
/// The library sends rows and messages on separate ways. So this reads only when all
/// rows it has read before are taken, and the order of the server stays. It also means
/// that nothing is read while no request runs.
struct Wire {
    connection: Connection<Socket, Stream<Socket>>,
    /// Came after whatever the current request has not taken yet.
    waiting: VecDeque<Result<ServerMessage, Error>>,
}

enum Step<T> {
    Done(T),
    Message(ServerMessage),
    Closed(Error),
}

impl Wire {
    /// The next thing that happens: the end of this work, or a message.
    async fn next<T>(&mut self, mut work: Pin<&mut impl Future<Output = T>>) -> Step<T> {
        poll_fn(|cx| {
            loop {
                if let Poll::Ready(result) = work.as_mut().poll(cx) {
                    return Poll::Ready(Step::Done(result));
                }
                match self.waiting.pop_front() {
                    Some(Ok(message)) => return Poll::Ready(Step::Message(message)),
                    Some(Err(error)) => return Poll::Ready(Step::Closed(error)),
                    None => {}
                }
                match self.connection.poll_message(cx) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(Some(Ok(message))) => {
                        self.waiting.extend(message_of(message).map(Ok));
                    }
                    Poll::Ready(Some(Err(error))) => self.waiting.push_back(Err(error)),
                    // Only after the client is gone, which lives as long as this.
                    Poll::Ready(None) => return Poll::Pending,
                }
            }
        })
        .await
    }

    /// Waits for this work and passes on the messages that come first.
    async fn wait<T>(
        &mut self,
        mut work: Pin<&mut impl Future<Output = T>>,
        target: &mut Target<'_>,
        cancel: &CancellationToken,
    ) -> Result<T, End> {
        loop {
            let step = tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(End::Interrupted),
                () = target.batch_due() => {
                    target.flush().await?;
                    continue;
                }
                step = self.next(work.as_mut()) => step,
            };
            match step {
                Step::Done(result) => return Ok(result),
                Step::Message(message) => target.message(message).await?,
                Step::Closed(error) => return Err(End::Broken(lost(&error))),
            }
        }
    }
}

impl Target<'_> {
    async fn start(&mut self, names: Vec<&str>) -> Result<(), Interrupted> {
        let Self::Output { output, columns } = self else {
            return Ok(());
        };
        // The table can have changed after it was asked for its columns.
        if columns.len() != names.len() {
            columns.clear();
        }
        if output.row_limit_reached() {
            return Ok(());
        }
        let columns = names.iter().enumerate().map(|(index, name)| {
            let known = columns.get(index).map(|column| column.name.clone());
            timora_core::Column {
                name: (*name).to_owned(),
                type_name: known.unwrap_or_else(|| "text".into()),
            }
        });
        output.start_table(columns.collect()).await
    }

    async fn row(&mut self, row: &SimpleQueryRow) -> Result<(), Interrupted> {
        // Text that is not what the server promised, from a database without an
        // encoding.
        let text = |index| row.try_get(index).unwrap_or(Some("(unreadable text)"));
        match self {
            // As for SQL Server: stopping would undo the changes of a transaction.
            Self::Output { output, .. } if output.row_limit_reached() => Ok(()),
            Self::Output { output, columns } => {
                let values = (0..row.len()).map(|index| match text(index) {
                    None => Value::Null,
                    // The library has loaded all of it, but only for this row.
                    Some(text) => match columns.get(index) {
                        Some(column) => value::value(column.type_id, text),
                        None => Value::Text(text.into()),
                    }
                    .cut_to(output.value_limit()),
                });
                let values = values.collect();
                output.row(values).await
            }
            Self::Limited(limited) if limited.size > DEFAULT_SIZE_LIMIT => Ok(()),
            Self::Limited(limited) => {
                let types = limited.type_ids.iter().enumerate();
                let row: Row = types
                    .map(|(index, type_id)| match text(index) {
                        None => Value::Null,
                        Some(text) => value::value(*type_id, text).cut_to(EDIT_VALUE_LIMIT),
                    })
                    .collect();
                limited.size += row.iter().map(Value::size).sum::<usize>();
                limited.rows.push(row);
                Ok(())
            }
            Self::Rows(rows) => {
                rows.push(
                    (0..row.len())
                        .map(|index| text(index).map(Into::into))
                        .collect(),
                );
                Ok(())
            }
        }
    }

    async fn message(&mut self, message: ServerMessage) -> Result<(), Interrupted> {
        match self {
            Self::Output { output, .. } => output.message(message).await,
            Self::Rows(_) | Self::Limited(_) => Ok(()),
        }
    }

    async fn batch_due(&self) {
        match self {
            Self::Output { output, .. } => output.batch_due().await,
            Self::Rows(_) | Self::Limited(_) => std::future::pending().await,
        }
    }

    async fn flush(&mut self) -> Result<(), Interrupted> {
        match self {
            Self::Output { output, .. } => output.flush().await,
            Self::Rows(_) | Self::Limited(_) => Ok(()),
        }
    }
}

fn message_of(message: AsyncMessage) -> Option<ServerMessage> {
    Some(ServerMessage::info(match message {
        AsyncMessage::Notice(notice) => match notice.parsed_severity() {
            Some(Severity::Warning) => format!("Warning: {}", text_of(&notice)),
            _ => text_of(&notice),
        },
        AsyncMessage::Notification(notification) => format!(
            "Notification on {}: {}",
            notification.channel(),
            notification.payload()
        ),
        _ => return None,
    }))
}

/// The message with everything the server says to help.
pub(super) fn text_of(error: &DbError) -> String {
    let mut text = error.message().to_owned();
    for more in [error.detail(), error.hint()].into_iter().flatten() {
        if !text.ends_with(['.', '!', '?']) {
            text.push('.');
        }
        text.push(' ');
        text.push_str(more);
    }
    text
}

fn failed(error: &Error, sql: &str) -> End {
    let Some(answer) = error.as_db_error() else {
        // It cannot be sent, and nothing was.
        if sql.contains('\0') {
            return End::Failed(DriverError::new(
                ErrorKind::Server,
                "PostgreSQL does not allow the character with the code 0 in a query.",
            ));
        }
        return End::Broken(lost(error));
    };
    if matches!(
        answer.parsed_severity(),
        Some(Severity::Fatal | Severity::Panic)
    ) {
        return End::Broken(lost(error));
    }
    let line = match answer.position() {
        // Counted in characters, from 1.
        Some(ErrorPosition::Original(position)) => {
            let before = sql.chars().take(position.saturating_sub(1) as usize);
            let lines = before.filter(|character| *character == '\n').count();
            u32::try_from(lines + 1).ok()
        }
        _ => None,
    };
    End::Failed(DriverError {
        line,
        ..DriverError::new(ErrorKind::Server, text_of(answer))
    })
}

fn lost(error: &Error) -> DriverError {
    if let Some(answer) = error.as_db_error() {
        return DriverError::lost(&text_of(answer));
    }
    if error.is_closed() {
        return DriverError::connection_lost();
    }
    match std::error::Error::source(error) {
        Some(cause) => match cause.downcast_ref::<std::io::Error>() {
            Some(system) => DriverError::lost_by(system.kind(), &system.to_string()),
            None => DriverError::lost(&cause.to_string()),
        },
        None => DriverError::lost(&error.to_string()),
    }
}
