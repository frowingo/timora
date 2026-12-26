//! Reads the response to one request, and stops the request on the server.
//!
//! MySQL has no signal for that on the connection itself. `KILL QUERY` on a second one ends the
//! statement, and the first gets its response as usual. So the response is always read to its
//! end, also after the user cancelled. Dropping a future of the library halfway would leave
//! the rest of a response for the next request.

use std::{
    future::{pending, poll_fn},
    pin::Pin,
    task::Poll,
    time::Duration,
};

use mysql_async::{Conn, DriverError as ClientError, Error, IoError, prelude::Queryable as _};
use timora_core::{
    DEFAULT_SIZE_LIMIT, DriverError, EDIT_VALUE_LIMIT, ErrorKind, Interrupted, QueryOutput, Row,
    RowCount, ServerMessage, Value,
};
use tokio::{
    pin, select,
    time::{Instant, sleep, sleep_until, timeout},
};
use tokio_util::sync::CancellationToken;

use super::{connect::Place, script::Statement, value};

/// How long the server may take to stop a query.
const CANCEL_TIMEOUT: Duration = Duration::from_secs(5);

/// How long to wait before telling the server again. It could have got the first one before
/// the query.
const AGAIN: Duration = Duration::from_secs(1);

/// The same if that is not possible and only the row limit was reached.
const MUCH_LATER: Duration = Duration::from_secs(60);

/// How long rows after the limit may take before the query is stopped. Reading a few is
/// faster than opening another connection.
const REST_TIMEOUT: Duration = Duration::from_millis(200);

/// How often to look whether the server has ended a session.
const LOOK_AGAIN: Duration = Duration::from_millis(20);

/// The statement was stopped.
const INTERRUPTED: u16 = 1317;

/// Where a response goes.
pub(super) enum Target<'a> {
    Output {
        output: &'a mut QueryOutput,
        statement: &'a Statement<'a>,
    },
    Rows(&'a mut Vec<Row>),
    /// Rows of the user, to edit them.
    Limited(&'a mut LimitedRows),
}

/// Rows up to [`DEFAULT_SIZE_LIMIT`]. If they take more, they are not complete.
#[derive(Default)]
pub(super) struct LimitedRows {
    pub rows: Vec<Row>,
    pub size: usize,
}

/// How reading a response ended.
pub(super) enum End {
    /// The whole response was read, and nothing is on its way to the server; the connection can
    /// be used again.
    Complete(Result<Summary, Failure>),
    /// The connection failed or is in an unknown state.
    Broken(DriverError),
}

#[derive(Debug, Default)]
pub(super) struct Summary {
    pub affected_rows: u64,
    pub warnings: u16,
}

#[derive(Debug)]
pub(super) struct Failure {
    pub error: DriverError,
    /// The results that came before it.
    pub results: usize,
}

pub(super) async fn read(
    conn: &mut Conn,
    place: &Place,
    sql: &str,
    target: Target<'_>,
    cancel: &CancellationToken,
) -> End {
    let mut wait = Wait {
        target,
        cancel,
        place,
        cancelled: false,
        deadline: None,
        kill_at: None,
        kill: None,
        killed: false,
        results: 0,
        parts: 0,
    };
    let result = wait.read(conn, sql).await;
    // One that is still on its way would stop the next request, unless there is none.
    let kill = match wait.kill.take() {
        Some(kill) if !matches!(result, Err(Stop::GaveUp)) => kill.await,
        _ => Kill::NotSent,
    };
    wait.killed |= kill == Kill::Sent;
    let (cancelled, killed, results) = (wait.cancelled, wait.killed, wait.results);

    let ended = match result {
        Ok(summary) => Ok(summary),
        Err(Stop::GaveUp) => {
            // Also ends a query that does not react. The server does not notice by itself
            // that nobody waits for it any more.
            let told = end_on_server(place).await;
            return End::Broken(match told {
                true => DriverError::cancelled(),
                false => not_told(),
            });
        }
        Err(Stop::Failed(error)) => Err(error),
    };
    if kill == Kill::Unknown {
        return End::Broken(match cancelled {
            true => DriverError::cancelled(),
            false => DriverError::connection_lost(),
        });
    }
    let result = match ended {
        Err(Error::Server(error)) if ends_connection(error.code) => {
            return End::Broken(DriverError {
                code: Some(error.code.into()),
                ..DriverError::lost(&error.message)
            });
        }
        // Stopped at the row limit.
        Err(Error::Server(error)) if error.code == INTERRUPTED && killed && !cancelled => {
            Ok(Summary::default())
        }
        Err(Error::Server(error)) => Err(DriverError {
            code: Some(error.code.into()),
            ..DriverError::new(ErrorKind::Server, error.message)
        }),
        Err(error) => {
            return End::Broken(match cancelled {
                true => DriverError::cancelled(),
                false => lost(&error),
            });
        }
        Ok(summary) => Ok(summary),
    };
    if killed && !is_ready(conn).await {
        return End::Broken(match cancelled {
            true => DriverError::cancelled(),
            false => DriverError::connection_lost(),
        });
    }
    End::Complete(match (cancelled, result) {
        (true, _) => Err(Failure {
            error: DriverError::cancelled(),
            results,
        }),
        (false, result) => result.map_err(|error| Failure { error, results }),
    })
}

/// `KILL QUERY` can also come after the end of the statement. The server then stops the next one,
/// so this sends some until one gets its answer.
async fn is_ready(conn: &mut Conn) -> bool {
    let check = async {
        for number in 1..=3_u8 {
            match conn.query_first::<u8, _>(format!("SELECT {number}")).await {
                Ok(answer) => return answer == Some(number),
                Err(Error::Server(error)) if error.code == INTERRUPTED => {}
                Err(_) => return false,
            }
        }
        false
    };
    timeout(CANCEL_TIMEOUT, check).await.unwrap_or(false)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kill {
    Sent,
    NotSent,
    /// The server may still get it.
    Unknown,
}

async fn kill_query(place: &Place) -> Kill {
    match connect_to_server(place).await {
        Some(mut conn) => kill(&mut conn, "QUERY", place.id).await,
        None => Kill::NotSent,
    }
}

/// Ends the whole session, and says whether the server was told.
async fn end_on_server(place: &Place) -> bool {
    let Some(mut conn) = connect_to_server(place).await else {
        return false;
    };
    if kill(&mut conn, "CONNECTION", place.id).await != Kill::Sent {
        return false;
    }
    // The server answers before the session is over. Until then its last statement can still
    // change something.
    let id = place.id;
    let is_there = format!("SELECT COUNT(*) FROM information_schema.processlist WHERE id = {id}");
    let ending = async {
        while let Ok(Some(1_u8)) = conn.query_first(&is_there).await {
            sleep(LOOK_AGAIN).await;
        }
    };
    // Undoing much can take longer, but nothing new begins.
    let _ = timeout(CANCEL_TIMEOUT, ending).await;
    true
}

/// A second connection to the server that has the session.
async fn connect_to_server(place: &Place) -> Option<Conn> {
    let connecting = async {
        let mut conn = Conn::new(place.opts.clone()).await?;
        // Behind one address there can be several servers, and there the number is somebody
        // else's.
        let server = "SELECT CONCAT(@@hostname, ':', @@port)";
        let server: Option<String> = conn.query_first(server).await?;
        Ok::<_, Error>((conn, server))
    };
    let (conn, server) = timeout(CANCEL_TIMEOUT, connecting).await.ok()?.ok()?;
    (server.as_ref() == Some(&place.server)).then_some(conn)
}

async fn kill(conn: &mut Conn, what: &str, id: u64) -> Kill {
    let killing = conn.query_drop(format!("KILL {what} {id}"));
    match timeout(CANCEL_TIMEOUT, killing).await {
        Ok(Ok(())) => Kill::Sent,
        // It says that the connection is not there, or not allowed.
        Ok(Err(Error::Server(_))) => Kill::NotSent,
        _ => Kill::Unknown,
    }
}

fn not_told() -> DriverError {
    DriverError::new(
        ErrorKind::Cancelled,
        "Timora stopped waiting, but the server could not be told to stop. The query may still be \
         running.",
    )
}

/// The server is shutting down, or ended the connection because it was idle or killed.
fn ends_connection(code: u16) -> bool {
    matches!(code, 1053 | 1927 | 3169 | 4031)
}

fn lost(error: &Error) -> DriverError {
    match error {
        Error::Io(IoError::Io(error)) => DriverError::lost_by(error.kind(), &error.to_string()),
        Error::Driver(ClientError::ConnectionClosed) => DriverError::connection_lost(),
        Error::Driver(error) => DriverError::lost(&error.to_string()),
        other => DriverError::lost(&other.to_string()),
    }
}

enum Stop {
    Failed(Error),
    /// The server did not stop in time.
    GaveUp,
}

struct Wait<'a> {
    target: Target<'a>,
    cancel: &'a CancellationToken,
    place: &'a Place,
    /// Nobody wants the rest of the response.
    cancelled: bool,
    /// When to give up.
    deadline: Option<Instant>,
    /// When to tell the server to stop.
    kill_at: Option<Instant>,
    kill: Option<Pin<Box<dyn Future<Output = Kill> + Send + 'a>>>,
    /// The server was told at least once.
    killed: bool,
    results: usize,
    /// How many parts of the response were waited for.
    parts: u32,
}

impl Wait<'_> {
    async fn read(&mut self, conn: &mut Conn, sql: &str) -> Result<Summary, Stop> {
        let mut result = self.wait(conn.query_iter(sql)).await?;
        let mut summary = Summary::default();
        while let Some(columns) = result.columns() {
            if columns.is_empty() {
                let rows = result.affected_rows();
                summary.affected_rows += rows;
                self.changed(rows).await;
            } else {
                self.start(&columns).await;
            }
            while let Some(row) = self.wait(result.next()).await? {
                self.row(row, &columns).await;
            }
            summary.warnings = result.warnings();
            self.results += 1;
        }
        Ok(summary)
    }

    /// Waits for the next part of the response. Meanwhile it shows rows that arrived, and
    /// tells the server to stop.
    async fn wait<T>(&mut self, part: impl Future<Output = Result<T, Error>>) -> Result<T, Stop> {
        pin!(part);
        // Rows often arrive much faster than all of this can be asked for each of them.
        self.parts = self.parts.wrapping_add(1);
        if !self.parts.is_multiple_of(64)
            && let Poll::Ready(part) = poll_fn(|cx| Poll::Ready(part.as_mut().poll(cx))).await
        {
            return part.map_err(Stop::Failed);
        }
        loop {
            select! {
                biased;
                () = self.cancel.cancelled(), if !self.cancelled => self.stop(),
                () = batch_due(&self.target), if !self.cancelled => {
                    if let Target::Output { output, .. } = &mut self.target
                        && output.flush().await.is_err()
                    {
                        self.stop();
                    }
                }
                kill = finished(&mut self.kill) => {
                    self.kill = None;
                    if kill == Kill::Sent && !self.killed {
                        self.killed = true;
                        // What it sent before is still on the way, which can be many rows.
                        self.deadline = self.deadline.map(|_| Instant::now() + CANCEL_TIMEOUT);
                    }
                    let again = match kill == Kill::Sent || self.cancelled {
                        true => AGAIN,
                        // Reading on works as well.
                        false => MUCH_LATER,
                    };
                    self.kill_at = Some(Instant::now() + again);
                }
                () = reached(self.kill_at), if self.kill.is_none() => {
                    self.kill = Some(Box::pin(kill_query(self.place)));
                }
                () = reached(self.deadline) => return Err(Stop::GaveUp),
                part = &mut part => return part.map_err(Stop::Failed),
            }
        }
    }

    /// The user cancelled, or nobody is listening any more.
    fn stop(&mut self) {
        if !self.cancelled {
            self.cancelled = true;
            self.kill_at = Some(Instant::now());
            self.deadline = Some(Instant::now() + CANCEL_TIMEOUT);
        }
    }

    fn check(&mut self, delivered: Result<(), Interrupted>) {
        if delivered.is_err() {
            self.stop();
        }
    }

    async fn start(&mut self, columns: &[mysql_async::Column]) {
        if let Target::Output { output, .. } = &mut self.target
            && !self.cancelled
            && !output.row_limit_reached()
        {
            let started = output.start_table(value::columns(columns)).await;
            self.check(started);
        }
    }

    async fn row(&mut self, row: mysql_async::Row, columns: &[mysql_async::Column]) {
        if self.cancelled {
            return;
        }
        match &mut self.target {
            Target::Output { output, statement } if output.row_limit_reached() => {
                // Stopping one that changes something could undo it.
                if statement.only_reads && self.kill_at.is_none() && self.kill.is_none() {
                    self.kill_at = Some(Instant::now() + REST_TIMEOUT);
                }
            }
            Target::Output { output, .. } => {
                // The library has loaded each value whole, but only for this row.
                let row = value::row(row, columns, output.value_limit());
                let delivered = output.row(row).await;
                self.check(delivered);
            }
            Target::Rows(rows) => rows.push(value::row(row, columns, usize::MAX)),
            Target::Limited(limited) if limited.size > DEFAULT_SIZE_LIMIT => {
                if self.kill_at.is_none() && self.kill.is_none() {
                    self.kill_at = Some(Instant::now() + REST_TIMEOUT);
                }
            }
            Target::Limited(limited) => {
                let row = value::row(row, columns, EDIT_VALUE_LIMIT);
                limited.size += row.iter().map(Value::size).sum::<usize>();
                limited.rows.push(row);
            }
        }
    }

    /// A statement without a result ended.
    async fn changed(&mut self, rows: u64) {
        let Target::Output { output, statement } = &mut self.target else {
            return;
        };
        if self.cancelled || statement.verb.is_none() && (rows == 0 || !statement.counts_rows) {
            return;
        }
        let unit = if rows == 1 { "row" } else { "rows" };
        let verb = statement.verb.unwrap_or("affected");
        let text = format!("{} {unit} {verb}", RowCount::Exact(rows));
        let delivered = output.message(ServerMessage::info(text)).await;
        self.check(delivered);
    }
}

async fn batch_due(target: &Target<'_>) {
    match target {
        Target::Output { output, .. } => output.batch_due().await,
        Target::Rows(_) | Target::Limited(_) => pending().await,
    }
}

async fn finished(kill: &mut Option<Pin<Box<dyn Future<Output = Kill> + Send + '_>>>) -> Kill {
    match kill {
        Some(kill) => kill.await,
        None => pending().await,
    }
}

async fn reached(time: Option<Instant>) {
    match time {
        Some(time) => sleep_until(time).await,
        None => pending().await,
    }
}
